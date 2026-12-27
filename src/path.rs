//! Baritone-style goals and A* pathfinder over the client world.
//! Costs and heuristics follow `baritone.api.pathing.ActionCosts`,
//! `GoalBlock` / `GoalXZ` / `GoalYLevel` and `AStarPathFinder`.

use crate::world::{Pos, World};
use std::cmp::Ordering;
use std::collections::{BinaryHeap, HashMap};

// Movement costs measured in ticks, matching Baritone's ActionCosts.
pub const WALK_ONE_BLOCK_COST: f64 = 20.0 / 4.317;
const WALK_OFF_BLOCK_COST: f64 = WALK_ONE_BLOCK_COST * 0.8;
const CENTER_AFTER_FALL_COST: f64 = WALK_ONE_BLOCK_COST - WALK_OFF_BLOCK_COST;
const COST_HEURISTIC: f64 = 3.563;
const SQRT_2: f64 = std::f64::consts::SQRT_2;
const JUMP_ONE_BLOCK_COST: f64 = 4.63284688441047; // max(WALK_ONE, 3.163...) as in MovementAscend
const FALL_ONE: f64 = 5.614724090637819;
const FALL_TWO: f64 = 7.788078404071102;
const FALL_THREE: f64 = 9.468673486383276;
const FALL_TWO_HALF_FOR_HEURISTIC: f64 = FALL_TWO / 2.0;
const COST_INF: f64 = 1_000_000.0;
/// Cost of placing one scaffolding/bridge block (look + hotbar switch + right click).
const PLACE_COST: f64 = 14.0;
/// Extra cost of a sprint-jump across a gap, per distance.
const PARKOUR_BASE: f64 = 7.0;

#[derive(Clone, Debug, PartialEq)]
pub enum Goal {
    Block { x: i32, y: i32, z: i32 },
    Xz { x: i32, z: i32 },
    YLevel { y: i32 },
    /// Reach within `radius` blocks (3D distance between feet block centre and target block centre).
    Near { x: i32, y: i32, z: i32, radius: f64 },
    /// Baritone `GoalTwoBlocks`: stand at the block or the block above it.
    TwoBlocks { x: i32, y: i32, z: i32, upper: bool },
    CompositeAny(Vec<Goal>),
    CompositeAll(Vec<Goal>),
    Inverted(Box<Goal>),
    /// Stay at least `min_dist` blocks away from every target position (Baritone `GoalRunAway`).
    RunAway { targets: Vec<Pos>, min_dist: f64 },
    /// Reach a position adjacent to (or on) the target block (Baritone `GoalGetToBlock`).
    GetToBlock { x: i32, y: i32, z: i32 },
    /// Prefer arriving from `dir` (Baritone `GoalStrictDirection`).
    StrictDirection { x: i32, y: i32, z: i32, dir: i32 },
}

impl Goal {
    pub fn block(p: Pos) -> Self {
        Goal::Block { x: p[0], y: p[1], z: p[2] }
    }

    pub fn xz(x: i32, z: i32) -> Self {
        Goal::Xz { x, z }
    }

    pub fn y_level(y: i32) -> Self {
        Goal::YLevel { y }
    }

    pub fn near(p: Pos, radius: f64) -> Self {
        Goal::Near { x: p[0], y: p[1], z: p[2], radius }
    }

    pub fn two_blocks(p: Pos) -> Self {
        Goal::TwoBlocks { x: p[0], y: p[1], z: p[2], upper: true }
    }

    pub fn get_to_block(p: Pos) -> Self {
        Goal::GetToBlock { x: p[0], y: p[1], z: p[2] }
    }

    pub fn is_in_goal(&self, pos: Pos) -> bool {
        match self {
            Goal::Block { x, y, z } => pos[0] == *x && pos[1] == *y && pos[2] == *z,
            Goal::Xz { x, z } => pos[0] == *x && pos[2] == *z,
            Goal::YLevel { y } => pos[1] == *y,
            Goal::Near { x, y, z, radius } => {
                let dx = pos[0] as f64 - *x as f64;
                let dy = pos[1] as f64 - *y as f64;
                let dz = pos[2] as f64 - *z as f64;
                dx * dx + dy * dy + dz * dz <= radius * radius
            }
            Goal::TwoBlocks { x, y, z, upper } => {
                pos[0] == *x
                    && pos[2] == *z
                    && (pos[1] == *y || (*upper && pos[1] == y + 1))
            }
            Goal::CompositeAny(goals) => goals.iter().any(|g| g.is_in_goal(pos)),
            Goal::CompositeAll(goals) => goals.iter().all(|g| g.is_in_goal(pos)),
            Goal::Inverted(inner) => !inner.is_in_goal(pos),
            Goal::RunAway { targets, min_dist } => targets.iter().all(|t| {
                let dx = pos[0] as f64 - t[0] as f64;
                let dy = pos[1] as f64 - t[1] as f64;
                let dz = pos[2] as f64 - t[2] as f64;
                (dx * dx + dy * dy + dz * dz).sqrt() >= *min_dist
            }),
            Goal::GetToBlock { x, y, z } => {
                let dx = (pos[0] - *x).abs();
                let dy = (pos[1] - *y).abs();
                let dz = (pos[2] - *z).abs();
                (dx + dy + dz) <= 1
            }
            Goal::StrictDirection { x, y, z, .. } => pos[0] == *x && pos[1] == *y && pos[2] == *z,
        }
    }

    pub fn heuristic(&self, pos: Pos) -> f64 {
        match self {
            Goal::Block { x, y, z } => {
                goal_y_level(*y, pos[1]) + goal_xz(pos[0] - *x, pos[2] - *z)
            }
            Goal::Xz { x, z } => goal_xz(pos[0] - *x, pos[2] - *z),
            Goal::YLevel { y } => goal_y_level(*y, pos[1]),
            Goal::Near { x, y, z, radius } => {
                let h = goal_y_level(*y, pos[1]) + goal_xz(pos[0] - *x, pos[2] - *z);
                (h - radius * COST_HEURISTIC).max(0.0)
            }
            Goal::TwoBlocks { x, y, z, upper } => {
                let dy = if pos[1] == *y {
                    0.0
                } else if *upper && pos[1] == y + 1 {
                    0.0
                } else if pos[1] < *y {
                    goal_y_level(*y, pos[1])
                } else {
                    goal_y_level(y + if *upper { 1 } else { 0 }, pos[1])
                };
                dy + goal_xz(pos[0] - *x, pos[2] - *z)
            }
            Goal::CompositeAny(goals) => goals
                .iter()
                .map(|g| g.heuristic(pos))
                .fold(f64::INFINITY, f64::min)
                .max(0.0),
            Goal::CompositeAll(goals) => goals.iter().map(|g| g.heuristic(pos)).sum(),
            Goal::Inverted(inner) => {
                if !inner.is_in_goal(pos) {
                    0.0
                } else {
                    inner.heuristic(pos).max(COST_HEURISTIC)
                }
            }
            Goal::RunAway { targets, min_dist } => {
                let mut need: f64 = 0.0;
                for t in targets {
                    let dx = pos[0] as f64 - t[0] as f64;
                    let dy = pos[1] as f64 - t[1] as f64;
                    let dz = pos[2] as f64 - t[2] as f64;
                    let dist = (dx * dx + dy * dy + dz * dz).sqrt();
                    need = need.max((*min_dist - dist).max(0.0));
                }
                need * COST_HEURISTIC
            }
            Goal::GetToBlock { x, y, z } => {
                let h = goal_y_level(*y, pos[1]) + goal_xz(pos[0] - *x, pos[2] - *z);
                (h - WALK_ONE_BLOCK_COST).max(0.0)
            }
            Goal::StrictDirection { x, y, z, dir } => {
                let base = goal_y_level(*y, pos[1]) + goal_xz(pos[0] - *x, pos[2] - *z);
                // direction ids: 0 down, 1 up, 2 north(-Z), 3 south(+Z), 4 west(-X), 5 east(+X)
                let on_side = match *dir {
                    2 => pos[2] < *z,
                    3 => pos[2] > *z,
                    4 => pos[0] < *x,
                    5 => pos[0] > *x,
                    1 => pos[1] < *y,
                    _ => pos[1] > *y,
                };
                if on_side { base } else { base + 6.0 * COST_HEURISTIC }
            }
        }
    }

    pub fn describe(&self) -> String {
        match self {
            Goal::Block { x, y, z } => format!("GoalBlock{{x={x},y={y},z={z}}}"),
            Goal::Xz { x, z } => format!("GoalXZ{{x={x},z={z}}}"),
            Goal::YLevel { y } => format!("GoalYLevel{{y={y}}}"),
            Goal::Near { x, y, z, radius } => {
                format!("GoalNear{{x={x},y={y},z={z},radius={radius}}}")
            }
            Goal::TwoBlocks { x, y, z, upper } => {
                format!("GoalTwoBlocks{{x={x},y={y},z={z},upper={upper}}}")
            }
            Goal::CompositeAny(goals) => format!(
                "GoalCompositeAny[{}]",
                goals.iter().map(|g| g.describe()).collect::<Vec<_>>().join(", ")
            ),
            Goal::CompositeAll(goals) => format!(
                "GoalCompositeAll[{}]",
                goals.iter().map(|g| g.describe()).collect::<Vec<_>>().join(", ")
            ),
            Goal::Inverted(inner) => format!("GoalInverted[{}]", inner.describe()),
            Goal::RunAway { targets, min_dist } => {
                format!("GoalRunAway{{targets={},minDist={min_dist}}}", targets.len())
            }
            Goal::GetToBlock { x, y, z } => format!("GoalGetToBlock{{x={x},y={y},z={z}}}"),
            Goal::StrictDirection { x, y, z, dir } => {
                format!("GoalStrictDirection{{x={x},y={y},z={z},dir={dir}}}")
            }
        }
    }
}

pub fn goal_xz(dx: i32, dz: i32) -> f64 {
    let x = (dx as f64).abs();
    let z = (dz as f64).abs();
    let (straight, diagonal) = if x < z { (z - x, x) } else { (x - z, z) };
    (diagonal * SQRT_2 + straight) * COST_HEURISTIC
}

pub fn goal_y_level(goal_y: i32, current_y: i32) -> f64 {
    if current_y > goal_y {
        FALL_TWO_HALF_FOR_HEURISTIC * (current_y - goal_y) as f64
    } else if current_y < goal_y {
        (goal_y - current_y) as f64 * JUMP_ONE_BLOCK_COST
    } else {
        0.0
    }
}

pub struct PathResult {
    /// Start included; each next position is one movement step (feet cell coordinates).
    pub nodes: Vec<Pos>,
    pub complete: bool,
    pub considered: usize,
}

struct Node {
    pos: Pos,
    g: f64,
    heuristic: f64,
    parent: Option<usize>,
    closed: bool,
}

#[derive(Clone, Copy)]
struct HeapItem {
    f: f64,
    idx: usize,
}

impl PartialEq for HeapItem {
    fn eq(&self, other: &Self) -> bool {
        self.f.total_cmp(&other.f) == Ordering::Equal && self.idx == other.idx
    }
}
impl Eq for HeapItem {}
impl PartialOrd for HeapItem {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for HeapItem {
    fn cmp(&self, other: &Self) -> Ordering {
        // BinaryHeap is a max-heap: reverse so the lowest f is popped first.
        other
            .f
            .total_cmp(&self.f)
            .then_with(|| other.idx.cmp(&self.idx))
    }
}

fn fall_cost(d: i32) -> f64 {
    match d {
        1 => FALL_ONE,
        2 => FALL_TWO,
        _ => FALL_THREE,
    }
}

pub fn find_path(
    world: &mut World<'_>,
    start: Pos,
    goal: &Goal,
    max_nodes: usize,
    deadline_ms: u64,
) -> Option<PathResult> {
    if goal.is_in_goal(start) {
        return Some(PathResult {
            nodes: vec![start],
            complete: true,
            considered: 0,
        });
    }

    let started = world.host.millis();
    let start_h = goal.heuristic(start);
    let mut nodes: Vec<Node> = vec![Node {
        pos: start,
        g: 0.0,
        heuristic: start_h,
        parent: None,
        closed: false,
    }];
    let mut map: HashMap<Pos, usize> = HashMap::new();
    map.insert(start, 0);
    let mut open: BinaryHeap<HeapItem> = BinaryHeap::new();
    open.push(HeapItem { f: start_h, idx: 0 });

    let mut best_idx = 0usize;
    let mut best_h = start_h;
    let mut considered = 0usize;
    let mut cancelled = false;

    while let Some(item) = open.pop() {
        let idx = item.idx;
        if nodes[idx].closed {
            continue;
        }
        nodes[idx].closed = true;
        considered += 1;

        if considered & 0xff == 0 {
            let now = world.host.millis();
            if now.saturating_sub(started) >= deadline_ms {
                cancelled = true;
                break;
            }
        }
        if considered >= max_nodes {
            break;
        }

        let cur = nodes[idx].pos;
        if goal.is_in_goal(cur) {
            let path = reconstruct(&nodes, idx);
            return Some(PathResult {
                nodes: path,
                complete: true,
                considered,
            });
        }

        let cur_g = nodes[idx].g;
        let steps = expand(world, cur);
        for (next, cost) in steps {
            if cost >= COST_INF || !cost.is_finite() || cost <= 0.0 {
                continue;
            }
            let tentative = cur_g + cost;
            let h = goal.heuristic(next);
            if let Some(&ni) = map.get(&next) {
                if nodes[ni].closed {
                    continue;
                }
                if tentative + 1e-9 < nodes[ni].g {
                    nodes[ni].g = tentative;
                    nodes[ni].heuristic = h;
                    nodes[ni].parent = Some(idx);
                    open.push(HeapItem { f: tentative + h, idx: ni });
                }
            } else {
                let ni = nodes.len();
                nodes.push(Node {
                    pos: next,
                    g: tentative,
                    heuristic: h,
                    parent: Some(idx),
                    closed: false,
                });
                map.insert(next, ni);
                open.push(HeapItem { f: tentative + h, idx: ni });
                if h < best_h {
                    best_h = h;
                    best_idx = ni;
                }
            }
        }
    }

    if cancelled && best_idx == 0 {
        return None;
    }
    if best_idx == 0 {
        return None;
    }
    let path = reconstruct(&nodes, best_idx);
    Some(PathResult {
        nodes: path,
        complete: false,
        considered,
    })
}

fn reconstruct(nodes: &[Node], mut idx: usize) -> Vec<Pos> {
    let mut out = Vec::new();
    loop {
        out.push(nodes[idx].pos);
        match nodes[idx].parent {
            Some(p) => idx = p,
            None => break,
        }
    }
    out.reverse();
    out
}

/// All one-step movements from `pos`, including Baritone-style block placement, pillar-up,
/// parkour jumps and breaking blocks that block the way.
fn expand(world: &mut World<'_>, pos: Pos) -> Vec<(Pos, f64)> {
    let mut out: Vec<(Pos, f64)> = Vec::with_capacity(40);
    let [x, y, z] = pos;
    let cfg = crate::settings::get();
    let here_water = world.fluid_kind(pos) == crate::world::FluidKind::Water;
    let here_ladder = world.is_ladder(pos);

    const HORIZ: [(i32, i32); 4] = [(1, 0), (-1, 0), (0, 1), (0, -1)];
    const DIAG: [(i32, i32); 4] = [(1, 1), (1, -1), (-1, 1), (-1, -1)];

    let current_has_floor = world.has_floor(pos);
    let current_can_bridge = current_has_floor || world.can_place_at([x, y - 1, z]);

    // Flat cardinal, ascend, descend/fall, plus breaking through obstacles, bridging gaps,
    // and parkour jumps.
    for (dx, dz) in HORIZ {
        // ---- same level ----
        let t = [x + dx, y, z + dz];
        if world.space_free_cell(t)
            && world.space_free_cell([t[0], y + 1, t[2]])
            && world.hazard_free(t)
            && world.has_floor(t)
            && !world.is_avoided(t)
            && (cfg.allow_water || world.fluid_kind(t) != crate::world::FluidKind::Water)
        {
            let mut cost = WALK_ONE_BLOCK_COST;
            if here_water || world.fluid_kind(t) == crate::world::FluidKind::Water {
                cost *= 1.8;
            }
            out.push((t, cost));
        }

        // Break a 2-high passage through a wall (or break plants/blocks in the target cell).
        if cfg.allow_break && world.has_floor(t) && !world.is_lava(t) && !world.is_lava([t[0], y + 1, t[2]]) {
            let feet = world.cell_clear_cost(t);
            let head = world.cell_clear_cost([t[0], y + 1, t[2]]);
            if let (Some(a), Some(b)) = (feet, head) {
                if a > 0.0 || b > 0.0 {
                    out.push((t, WALK_ONE_BLOCK_COST + a + b));
                }
            }
        }

        // Bridge to an adjacent cell with no floor: place a block under the target, clicking
        // the side face of the block we are standing on.
        if cfg.allow_place
            && current_can_bridge
            && !world.is_avoided(t)
            && world.space_free_cell(t)
            && world.space_free_cell([t[0], y + 1, t[2]])
            && world.hazard_free(t)
            && !world.has_floor(t)
            && world.can_place_at([t[0], y - 1, t[2]])
            && (current_has_floor || world.can_place_at([x, y - 1, z]))
        {
            out.push((t, WALK_ONE_BLOCK_COST + PLACE_COST));
        }

        // ---- ascend one block (jump) ----
        let up = [x + dx, y + 1, z + dz];
        if world.can_stand(up)
            && world.hazard_free(up)
            && world.space_free_cell([x, y + 2, z])
            && !world.is_avoided(up)
        {
            out.push((up, JUMP_ONE_BLOCK_COST));
        }

        // Water/lava swim or ladder climb upward (physics-assisted movement).
        let up_col = [x, y + 1, z];
        if (here_water || here_ladder) && world.space_free_cell(up_col) && !world.is_lava(up_col) {
            let cost = if here_ladder { 9.0 } else { 14.0 };
            out.push((up_col, cost));
        }

        // Break through and step up into the cleared cell (e.g. a wall two blocks tall).
        if cfg.allow_break && world.has_floor(up) && !world.is_lava(up) && !world.is_lava([up[0], y + 2, up[2]]) {
            let feet = world.cell_clear_cost(up);
            let head = world.cell_clear_cost([up[0], y + 2, up[2]]);
            if let (Some(a), Some(b)) = (feet, head) {
                if a > 0.0 || b > 0.0 {
                    out.push((up, JUMP_ONE_BLOCK_COST + a + b));
                }
            }
        }

        // ---- descend/fall to the first support within 3 blocks down ----
        for d in 1..=3i32 {
            let land = [x + dx, y - d, z + dz];
            if !world.space_free_cell(land) {
                break;
            }
            let mut clear = true;
            for yy in (land[1] + 1)..=(y + 1) {
                let c = [land[0], yy, land[2]];
                if !world.space_free_cell(c) || world.is_lava(c) {
                    clear = false;
                    break;
                }
            }
            if !clear {
                break;
            }
            if world.is_lava(land) {
                break;
            }
            if world.has_floor(land) {
                let mut cost = WALK_OFF_BLOCK_COST + fall_cost(d) + CENTER_AFTER_FALL_COST;
                if world.fluid_kind(land) == crate::world::FluidKind::Water {
                    cost *= 1.15;
                }
                out.push((land, cost));
                break;
            }
        }

        // ---- parkour jump across a gap (sprint jump, up to 4 blocks with momentum) ----
        let max_parkour: i32 = if cfg.allow_parkour { 4 } else { 0 };
        for dist in 2..=max_parkour {
            for dy in [0, -1] {
                let land = [x + dx * dist, y + dy, z + dz * dist];
                if !world.has_floor(land) || !world.can_stand(land) || !world.hazard_free(land) || world.is_avoided(land) {
                    continue;
                }
                if dist >= 4 && !cfg.allow_sprint {
                    continue;
                }
                if dy == 0 && !world.space_free_cell([land[0], y + 2, land[2]]) {
                    continue;
                }
                let mut clear = true;
                for i in 1..dist {
                    let c = [x + dx * i, y, z + dz * i];
                    let h = [x + dx * i, y + 1, z + dz * i];
                    if !world.space_free_cell(c) || !world.space_free_cell(h) || world.is_lava(c) {
                        clear = false;
                        break;
                    }
                }
                if !clear {
                    continue;
                }
                // Need a solid takeoff edge; a bridged floor will exist by the time we jump.
                if !current_can_bridge {
                    continue;
                }
                let jump_cost = if dist >= 4 { 34.0 } else { PARKOUR_BASE + dist as f64 * 4.5 };
                out.push((land, jump_cost));
            }
        }
    }

    // ---- pillar up (jump + place block under feet) ----
    let pillar = [x, y + 1, z];
    if cfg.allow_place && !world.is_lava(pillar)
        && !world.is_lava([x, y + 2, z])
        && world.has_floor(pos)
        && world.can_place_at([x, y, z])
    {
        let feet = world.cell_clear_cost(pillar);
        let head = world.cell_clear_cost([x, y + 2, z]);
        if let (Some(a), Some(b)) = (feet, head) {
            out.push((pillar, JUMP_ONE_BLOCK_COST + PLACE_COST + a + b));
        }
    }

    // Diagonal flat traverse with corner clearance (Baritone MovementDiagonal, same level)
    for (dx, dz) in DIAG {
        let t = [x + dx, y, z + dz];
        if world.can_stand(t)
            && world.hazard_free(t)
            && !world.is_avoided(t)
            && world.column_clear([x + dx, y, z])
            && world.column_clear([x, y, z + dz])
        {
            let mut cost = WALK_ONE_BLOCK_COST * SQRT_2;
            if here_water || world.fluid_kind(t) == crate::world::FluidKind::Water {
                cost *= 1.8;
            }
            out.push((t, cost));
        }
    }

    // Straight down (Baritone DOWNWARD)
    for d in 1..=3i32 {
        let land = [x, y - d, z];
        if !world.space_free_cell(land) {
            break;
        }
        let mut clear = true;
        for yy in (land[1] + 1)..=(y + 1) {
            let c = [x, yy, z];
            if !world.space_free_cell(c) || world.is_lava(c) {
                clear = false;
                break;
            }
        }
        if !clear || world.is_lava(land) {
            break;
        }
        if world.has_floor(land) {
            out.push((land, fall_cost(d)));
            break;
        }
    }

    out
}

/// Used by the `#thisway` command (GoalXZ.fromDirection).
pub fn goal_from_direction(origin: [f64; 3], yaw_deg: f32, distance: f64) -> Goal {
    let theta = (yaw_deg as f64).to_radians();
    let x = origin[0] - theta.sin() * distance;
    let z = origin[2] + theta.cos() * distance;
    Goal::Xz {
        x: x.floor() as i32,
        z: z.floor() as i32,
    }
}

pub fn feet_pos(p: Pos) -> [f64; 3] {
    [p[0] as f64 + 0.5, p[1] as f64, p[2] as f64 + 0.5]
}

pub fn pos_from_feet(feet: [f64; 3]) -> Pos {
    [feet[0].floor() as i32, feet[1].floor() as i32, feet[2].floor() as i32]
}
