//! Cached client-world queries used by the Baritone port's pathfinder and tools.
//! (Port of the block-reading parts of Baritone's `BlockStateInterface` / `WorldScanner`.)

use mod_api::{BlockState, ClientHost, Heightmap, HostBlockStates, LevelRef};
use std::collections::{HashMap, HashSet};

pub type Pos = [i32; 3];

pub const UP: Pos = [0, 1, 0];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FluidKind {
    None,
    Water,
    Lava,
    Other,
}

pub fn add(a: Pos, b: Pos) -> Pos {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub fn offset(a: Pos, dx: i32, dy: i32, dz: i32) -> Pos {
    [a[0] + dx, a[1] + dy, a[2] + dz]
}

pub fn center(p: Pos) -> [f64; 3] {
    [p[0] as f64 + 0.5, p[1] as f64 + 0.5, p[2] as f64 + 0.5]
}

pub fn dist3(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    (dx * dx + dy * dy + dz * dz).sqrt()
}

pub struct World<'a> {
    pub host: &'a dyn ClientHost,
    pub level: LevelRef,
    stand_free: HashMap<Pos, bool>,
    space_free: HashMap<Pos, bool>,
    floor: HashMap<Pos, bool>,
    fluid: HashMap<Pos, FluidKind>,
    names: HashMap<Pos, Option<String>>,
    states: HashMap<Pos, Option<BlockState>>,
    placeable: HashMap<Pos, bool>,
    pub allow_place: bool,
}

impl<'a> World<'a> {
    pub fn new(host: &'a dyn ClientHost, level: LevelRef) -> Self {
        Self {
            host,
            level,
            stand_free: HashMap::new(),
            space_free: HashMap::new(),
            floor: HashMap::new(),
            fluid: HashMap::new(),
            names: HashMap::new(),
            states: HashMap::new(),
            placeable: HashMap::new(),
            allow_place: true,
        }
    }

    /// Player AABB `0.6 x 1.8 x 0.6` centred in the block column, with feet at `pos.y`.
    fn stand_free(&mut self, pos: Pos) -> bool {
        if let Some(v) = self.stand_free.get(&pos) {
            return *v;
        }
        let [x, y, z] = pos;
        let aabb = [
            x as f64 + 0.3,
            y as f64,
            z as f64 + 0.3,
            x as f64 + 0.7,
            y as f64 + 1.8,
            z as f64 + 0.7,
        ];
        // `None` means the walk reached a column this client does not hold.
        let free = matches!(self.level.has_collisions(self.host, aabb), Some(false));
        self.stand_free.insert(pos, free);
        free
    }

    /// Full block-cell space fit for a player-width column (used while falling / for clearance).
    pub fn space_free_cell(&mut self, pos: Pos) -> bool {
        if let Some(v) = self.space_free.get(&pos) {
            return *v;
        }
        let [x, y, z] = pos;
        let aabb = [
            x as f64 + 0.3,
            y as f64,
            z as f64 + 0.3,
            x as f64 + 0.7,
            y as f64 + 1.0,
            z as f64 + 0.7,
        ];
        let free = matches!(self.level.has_collisions(self.host, aabb), Some(false));
        self.space_free.insert(pos, free);
        free
    }

    /// Whether there is a solid support directly under feet at `pos.y` (a top surface at `pos.y`).
    pub fn has_floor(&mut self, pos: Pos) -> bool {
        if let Some(v) = self.floor.get(&pos) {
            return *v;
        }
        let [x, y, z] = pos;
        let aabb = [
            x as f64 + 0.32,
            y as f64 - 0.12,
            z as f64 + 0.32,
            x as f64 + 0.68,
            y as f64,
            z as f64 + 0.68,
        ];
        let supported = matches!(self.level.has_collisions(self.host, aabb), Some(true));
        self.floor.insert(pos, supported);
        supported
    }

    /// Feet can stand at the centre of `pos`: no collision in the player box and a support below.
    pub fn can_stand(&mut self, pos: Pos) -> bool {
        self.stand_free(pos) && self.has_floor(pos)
    }

    /// Feet/head column is clear, ignoring whether there is a floor (for side clearance).
    pub fn column_clear(&mut self, pos: Pos) -> bool {
        self.stand_free(pos)
    }

    pub fn fluid_kind(&mut self, pos: Pos) -> FluidKind {
        if let Some(v) = self.fluid.get(&pos) {
            return *v;
        }
        let kind = match self.level.fluid_state(self.host, pos) {
            None => FluidKind::None,
            Some(f) if f.is_empty() => FluidKind::None,
            Some(f) => {
                let id = f.fluid.id(self.host);
                if id == "minecraft:water" {
                    FluidKind::Water
                } else if id == "minecraft:lava" {
                    FluidKind::Lava
                } else {
                    FluidKind::Other
                }
            }
        };
        self.fluid.insert(pos, kind);
        kind
    }

    pub fn is_lava(&mut self, pos: Pos) -> bool {
        self.fluid_kind(pos) == FluidKind::Lava
    }

    /// Candidate feet/head cells are not lava (the avoidable hazard for the basic move set).
    pub fn hazard_free(&mut self, pos: Pos) -> bool {
        !self.is_lava(pos) && !self.is_lava(add(pos, UP))
    }

    pub fn block_state(&mut self, pos: Pos) -> Option<BlockState> {
        if let Some(v) = self.states.get(&pos) {
            return *v;
        }
        let state = self.level.block_state(self.host, pos);
        self.states.insert(pos, state);
        state
    }

    /// Whether the block cell is air or replaceable, so a new block may be placed there.
    pub fn can_place_at(&mut self, pos: Pos) -> bool {
        if let Some(v) = self.placeable.get(&pos) {
            return *v;
        }
        let ok = if !self.allow_place || self.is_lava(pos) {
            false
        } else if let Some(state) = self.block_state(pos) {
            let states = self.host.block_states();
            states.is_air(state) == Some(true) || states.replaceable(state) == Some(true)
        } else {
            false
        };
        self.placeable.insert(pos, ok);
        ok
    }

    /// Break time estimate in path cost units, or None for air/replaceable/unbreakable cells.
    pub fn break_cost(&mut self, pos: Pos) -> Option<f64> {
        let state = self.block_state(pos)?;
        let states = self.host.block_states();
        if states.is_air(state) == Some(true) || states.replaceable(state) == Some(true) {
            return None;
        }
        let speed = states.destroy_speed(state)?;
        if speed < 0.0 {
            return None;
        }
        Some(5.0 + speed.min(16.0) as f64 * 18.0)
    }

    /// Cost of making this cell traversable for the player: 0 when already clear, otherwise
    /// the cost of breaking the blocking block. None when the obstacle cannot be broken.
    pub fn cell_clear_cost(&mut self, pos: Pos) -> Option<f64> {
        if self.space_free_cell(pos) {
            Some(0.0)
        } else {
            self.break_cost(pos)
        }
    }

    pub fn column_loaded(&self, columns: &[(i32, i32)]) -> Option<HashSet<(i32, i32)>> {
        let heights = self
            .host
            .client_surface_heights(columns, Heightmap::MotionBlocking)
            .ok()?;
        let mut loaded = HashSet::new();
        for ((x, z), h) in columns.iter().zip(heights.into_iter()) {
            if h.is_some() {
                loaded.insert((*x, *z));
            }
        }
        Some(loaded)
    }

    pub fn name_at(&mut self, pos: Pos) -> Option<String> {
        if let Some(v) = self.names.get(&pos) {
            return v.clone();
        }
        let name = self.level.block(self.host, pos).map(|k| k.id(self.host));
        self.names.insert(pos, name.clone());
        name
    }


    pub fn adjacent_standable(&mut self, pos: Pos) -> bool {
        for (dx, dy, dz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 0, 1),
            (0, 0, -1),
            (0, 1, 0),
            (0, -1, 0),
        ] {
            if self.can_stand(offset(pos, dx, dy, dz)) {
                return true;
            }
        }
        false
    }

    /// Baritone-style `WorldScanner` subset: outward Chebyshev ring search for blocks whose state
    /// name matches a target (`stone` matches `minecraft:stone`; namespaced names match exactly).
    /// Uses Horizon's bulk `client_block_states` read (one boundary crossing per batch) and returns
    /// the nearest matching block that has a standable neighbour in this ring.
    pub fn find_block(
        &mut self,
        center: Pos,
        targets: &[String],
        radius_xz: i32,
        radius_y: i32,
        blacklist: &HashSet<Pos>,
        budget: &mut usize,
    ) -> Option<(Pos, f64)> {
        if targets.is_empty() {
            return None;
        }
        let cx = center[0];
        let cy = center[1];
        let cz = center[2];
        let mut state_names: HashMap<u32, Option<String>> = HashMap::new();

        // Restrict the radius to chunks the client currently holds. `client_surface_heights`
        // answers None for unloaded columns and never loads a chunk.
        let mut all_columns: Vec<(i32, i32)> =
            Vec::with_capacity(((radius_xz * 2 + 1) * (radius_xz * 2 + 1)) as usize);
        for dx in -radius_xz..=radius_xz {
            for dz in -radius_xz..=radius_xz {
                all_columns.push((cx + dx, cz + dz));
            }
        }
        let loaded = self
            .column_loaded(&all_columns)
            .unwrap_or_else(|| all_columns.iter().copied().collect());

        for r in 0..=radius_xz {
            let mut cols: Vec<(i32, i32)> = Vec::new();
            if r == 0 {
                cols.push((cx, cz));
            } else {
                let x0 = cx - r;
                let x1 = cx + r;
                let z0 = cz - r;
                let z1 = cz + r;
                for x in x0..=x1 {
                    cols.push((x, z0));
                    if z1 != z0 {
                        cols.push((x, z1));
                    }
                }
                for z in (z0 + 1)..z1 {
                    cols.push((x0, z));
                    if x1 != x0 {
                        cols.push((x1, z));
                    }
                }
            }

            // y scan order: level, +1, -1, +2, -2 ... (nearby vertical levels first)
            let mut ys: Vec<i32> = Vec::with_capacity((radius_y * 2 + 1) as usize);
            ys.push(0);
            for d in 1..=radius_y {
                ys.push(d);
                ys.push(-d);
            }

            let mut best: Option<(Pos, f64)> = None;
            let mut batch: Vec<Pos> = Vec::with_capacity(4096);
            for &(x, z) in &cols {
                if !loaded.contains(&(x, z)) {
                    continue;
                }
                for &dy in &ys {
                    batch.push([x, cy + dy, z]);
                    if batch.len() >= 4096 {
                        self.process_block_batch(
                            &batch,
                            targets,
                            center,
                            blacklist,
                            budget,
                            &mut state_names,
                            &mut best,
                        );
                        batch.clear();
                    }
                    if *budget == 0 {
                        break;
                    }
                }
                if *budget == 0 {
                    break;
                }
            }
            if !batch.is_empty() && *budget > 0 {
                self.process_block_batch(
                    &batch,
                    targets,
                    center,
                    blacklist,
                    budget,
                    &mut state_names,
                    &mut best,
                );
            }
            if let Some(found) = best {
                return Some(found);
            }
            if *budget == 0 {
                return None;
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    fn process_block_batch(
        &mut self,
        positions: &[Pos],
        targets: &[String],
        center: Pos,
        blacklist: &HashSet<Pos>,
        budget: &mut usize,
        state_names: &mut HashMap<u32, Option<String>>,
        best: &mut Option<(Pos, f64)>,
    ) {
        let Some(ids) = self.host.client_block_states(positions) else {
            *budget = 0;
            return;
        };
        for (p, id) in positions.iter().zip(ids.into_iter()) {
            if *budget == 0 {
                break;
            }
            let Some(id) = id else { continue };
            *budget = budget.saturating_sub(1);
            let name = if let Some(cached) = state_names.get(&id) {
                cached.clone()
            } else {
                let n = self
                    .host
                    .block_state_from_id(id)
                    .and_then(|state| self.host.block_state_string(state));
                state_names.insert(id, n.clone());
                n
            };
            let Some(name) = name else { continue };
            if !matches_target(&name, targets) || blacklist.contains(p) {
                continue;
            }
            if !self.adjacent_standable(*p) {
                continue;
            }
            let dx = (p[0] - center[0]) as f64;
            let dy = (p[1] - center[1]) as f64;
            let dz = (p[2] - center[2]) as f64;
            let d = dx * dx + dy * dy + dz * dz;
            if best.map_or(true, |(_, bd)| d < bd) {
                *best = Some((*p, d));
            }
        }
    }

}

pub fn matches_target(id: &str, targets: &[String]) -> bool {
    let id = id.to_ascii_lowercase();
    let short = id.rsplit(':').next().unwrap_or(&id);
    targets.iter().any(|t| {
        let t = t.trim().to_ascii_lowercase();
        if t.is_empty() {
            false
        } else if t.contains(':') {
            id == t
        } else {
            short == t
        }
    })
}