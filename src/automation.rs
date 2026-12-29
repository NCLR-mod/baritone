//! High-level Baritone automations built on top of the path driver:
//! Builder, Farm, Explore, Elytra, Tunnel and Inventory processes.

use mod_api::*;
use crate::processes::Proc;
use crate::world::{add, center, dist3, Pos, World};
use crate::{inventory, physics, settings, State};

/// Baritone `FarmProcess.Harvest`: every crop the farm process harvests, with its own
/// maturity rule. `SUGAR_CANE`/`BAMBOO`/`CACTUS` only harvest segments that sit above
/// another block of the same type when `replant_crops` is enabled, so the bottom block
/// stays to regrow.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Harvest {
    Wheat,
    Carrots,
    Potatoes,
    Beetroots,
    Pumpkin,
    Melon,
    NetherWart,
    Cocoa,
    SugarCane,
    Bamboo,
    Cactus,
}

impl Harvest {
    fn from_id(id: &str) -> Option<Self> {
        Some(match id {
            "minecraft:wheat" => Harvest::Wheat,
            "minecraft:carrots" => Harvest::Carrots,
            "minecraft:potatoes" => Harvest::Potatoes,
            "minecraft:beetroots" => Harvest::Beetroots,
            "minecraft:pumpkin" => Harvest::Pumpkin,
            "minecraft:melon" => Harvest::Melon,
            "minecraft:nether_wart" => Harvest::NetherWart,
            "minecraft:cocoa" => Harvest::Cocoa,
            "minecraft:sugar_cane" => Harvest::SugarCane,
            "minecraft:bamboo" => Harvest::Bamboo,
            "minecraft:cactus" => Harvest::Cactus,
            _ => return None,
        })
    }

    fn id(&self) -> &'static str {
        match self {
            Harvest::Wheat => "minecraft:wheat",
            Harvest::Carrots => "minecraft:carrots",
            Harvest::Potatoes => "minecraft:potatoes",
            Harvest::Beetroots => "minecraft:beetroots",
            Harvest::Pumpkin => "minecraft:pumpkin",
            Harvest::Melon => "minecraft:melon",
            Harvest::NetherWart => "minecraft:nether_wart",
            Harvest::Cocoa => "minecraft:cocoa",
            Harvest::SugarCane => "minecraft:sugar_cane",
            Harvest::Bamboo => "minecraft:bamboo",
            Harvest::Cactus => "minecraft:cactus",
        }
    }

    /// Max `age` for crops whose growth is driven by the `age` block-state property
    /// (`CropBlock.isMaxAge`, `NetherWartBlock.AGE >= 3`, `CocoaBlock.AGE >= 2`).
    fn max_age(&self) -> Option<i32> {
        match self {
            Harvest::Wheat | Harvest::Carrots | Harvest::Potatoes => Some(7),
            Harvest::Beetroots | Harvest::NetherWart => Some(3),
            Harvest::Cocoa => Some(2),
            _ => None,
        }
    }

    fn ready_to_harvest(&self, world: &mut World, pos: Pos, state_name: &str, cfg: &settings::Settings) -> bool {
        match self {
            Harvest::Wheat | Harvest::Carrots | Harvest::Potatoes => state_age(state_name) >= 7,
            Harvest::Beetroots => state_age(state_name) >= 3,
            Harvest::Pumpkin | Harvest::Melon => true,
            Harvest::NetherWart => state_age(state_name) >= 3,
            Harvest::Cocoa => state_age(state_name) >= 2,
            Harvest::SugarCane | Harvest::Bamboo | Harvest::Cactus => {
                if cfg.replant_crops {
                    block_id_at(world, add(pos, [0, -1, 0])).as_deref() == Some(self.id())
                } else {
                    true
                }
            }
        }
    }

    /// Baritone checks `BonemealableBlock.isValidBonemealTarget` + `isBonemealSuccess`
    /// before spending bone meal on an immature crop. Only the age-driven crops qualify;
    /// the crop must still be on its supporting block (farmland / soul sand / jungle log).
    fn can_bonemeal(&self, world: &mut World, pos: Pos, state_name: &str) -> bool {
        let Some(max) = self.max_age() else { return false };
        if state_age(state_name) >= max {
            return false;
        }
        match self {
            Harvest::Wheat | Harvest::Carrots | Harvest::Potatoes | Harvest::Beetroots => {
                block_id_at(world, add(pos, [0, -1, 0])).as_deref() == Some("minecraft:farmland")
            }
            Harvest::NetherWart => {
                block_id_at(world, add(pos, [0, -1, 0])).as_deref() == Some("minecraft:soul_sand")
            }
            Harvest::Cocoa => HORIZ_DIRS
                .iter()
                .any(|d| block_id_at(world, add(pos, *d)).as_deref() == Some("minecraft:jungle_log")),
            _ => false,
        }
    }
}

const HARVEST_IDS: &[&str] = &[
    "minecraft:wheat",
    "minecraft:carrots",
    "minecraft:potatoes",
    "minecraft:beetroots",
    "minecraft:pumpkin",
    "minecraft:melon",
    "minecraft:nether_wart",
    "minecraft:cocoa",
    "minecraft:sugar_cane",
    "minecraft:bamboo",
    "minecraft:cactus",
];

/// Baritone `FarmProcess.FARMLAND_PLANTABLE`.
const FARMLAND_PLANTABLE: &[&str] = &[
    "minecraft:beetroot_seeds",
    "minecraft:melon_seeds",
    "minecraft:wheat_seeds",
    "minecraft:pumpkin_seeds",
    "minecraft:potato",
    "minecraft:carrot",
];
const NETHER_WART_ITEM: &[&str] = &["minecraft:nether_wart"];
const COCOA_ITEM: &[&str] = &["minecraft:cocoa_beans"];
const BONE_MEAL_ITEM: &[&str] = &["minecraft:bone_meal"];

const HORIZ_DIRS: [Pos; 4] = [[1, 0, 0], [-1, 0, 0], [0, 0, 1], [0, 0, -1]];
/// Player block reach distance (`PlayerController.getBlockReachDistance`).
const FARM_REACH: f64 = 4.5;
/// Rescan the farm region every second (20 tps), as Baritone refreshes `locations`
/// on its `mineGoalUpdateInterval` timer while the candidate list stays cached in between.
const FARM_SCAN_INTERVAL: u64 = 40;
const FARM_SCAN_RADIUS_Y: i32 = 10;
const FARM_MAX_SCAN_CELLS: usize = 400_000;

fn state_age(state_name: &str) -> i32 {
    let Some(idx) = state_name.find("age=") else { return 0 };
    let rest = &state_name[idx + 4..];
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().unwrap_or(0)
}

fn block_id_at(world: &mut World, pos: Pos) -> Option<String> {
    world.name_at(pos).map(|n| crate::world::block_id_of(&n))
}

fn block_is_air(world: &mut World, pos: Pos) -> bool {
    let Some(state) = world.block_state(pos) else { return false };
    world.host.block_states().is_air(state) == Some(true)
}

fn horizontal_air_dir(world: &mut World, pos: Pos) -> Option<Pos> {
    HORIZ_DIRS.iter().copied().find(|d| block_is_air(world, add(pos, *d)))
}

fn farm_release_attack(host: &mut dyn ClientHost, st: &mut State) {
    if st.attack_held {
        let _ = host.set_mapping_down("key.attack", false);
        st.attack_held = false;
    }
}

fn stop_for_farm_action(st: &mut State) {
    st.path.clear();
    st.path_idx = 0;
    st.goal = None;
    st.mode = crate::Mode::Idle;
    st.input = Some(crate::InputCmd::hold());
}

fn nearest_within(eye: [f64; 3], list: &[Pos], reach: f64) -> Option<Pos> {
    list.iter()
        .copied()
        .filter(|p| dist3(eye, center(*p)) <= reach)
        .min_by(|a, b| {
            dist3(eye, center(*a))
                .partial_cmp(&dist3(eye, center(*b)))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
}

#[allow(clippy::too_many_arguments)]
fn farm_proc(
    center_pos: Pos,
    radius: i32,
    tick_wait: u32,
    locations: Vec<Pos>,
    scanned_tick: u64,
    unreachable: Vec<Pos>,
    stuck_ticks: u32,
) -> Proc {
    Proc::Farm { center: center_pos, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks }
}

fn reachable(eye: [f64; 3], target: [f64; 3], reach: f64) -> bool {
    dist3(eye, target) <= reach
}

pub fn tick(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
    proc: Proc,
) -> (Proc, bool) {
    match proc {
        Proc::Build { mut positions, mut idx, mut place_wait } => {
            let cfg = settings::get();
            let eye = crate::eye_of(host, player, pos);
            let feet = crate::pos_from_feet(pos);
            let max_reach = (cfg.build_reach.max(3) as f64).min(4.2);
            loop {
                while idx < positions.len() {
                    let p = positions[idx];
                    let mut world = World::new_with_cache(host, level, Some(&mut st.chunk_cache));
                    if world.name_at(p).map(|n| {
                        !crate::world::block_id_of(&n).ends_with("air")
                    }).unwrap_or(false) {
                        idx += 1;
                    } else {
                        break;
                    }
                }
                if idx >= positions.len() {
                    crate::say(host, "Build finished.");
                    return (Proc::Build { positions, idx, place_wait }, true);
                }
                let target = positions[idx];
                let tc = center(target);
                if reachable(eye, tc, max_reach) {
                    let Some(slot) = crate::find_place_slot(host) else {
                        crate::say(host, "No placeable block in hotbar for building.");
                        return (Proc::Build { positions, idx, place_wait }, true);
                    };
                    crate::look_at(host, eye, tc);
                    crate::select_place_slot(host, slot);
                    place_wait += 1;
                    if place_wait % 3 == 0 {
                        let _ = host.click_mapping("key.use");
                    }
                    // Verify placement on a later tick; the outer walker re-checks solidity.
                    let _ = host.set_mapping_down("key.attack", false);
                    st.input = Some(crate::InputCmd::hold());
                    return (Proc::Build { positions, idx, place_wait }, false);
                }
                // Walk to a nearby standable spot (radii tried outward from the target).
                let mut stand: Option<Pos> = None;
                {
                    let mut world = World::new_with_cache(host, level, Some(&mut st.chunk_cache));
                    for r in 1..=3i32 {
                        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, 1), (1, -1), (-1, -1)] {
                            let c = [target[0] + dx * r, target[1], target[2] + dz * r];
                            if world.can_stand(c) && !world.is_avoided(c) {
                                stand = Some(c);
                                break;
                            }
                        }
                        if stand.is_some() { break; }
                    }
                }
                if let Some(s) = stand {
                    let goal = crate::path::Goal::near(s, 0.8);
                    crate::walk_to_goal(host, st, level, player, pos, goal.clone());
                    let _ = goal;
                } else if feet == target {
                    // Already standing inside the target; place at feet is impossible, skip.
                    idx += 1;
                } else {
                    let goal = crate::path::Goal::near(target, 3.0);
                    crate::walk_to_goal(host, st, level, player, pos, goal);
                }
                return (Proc::Build { positions, idx, place_wait }, false);
            }
        }
        Proc::Farm {
            center: farm_center,
            radius,
            mut tick_wait,
            mut locations,
            mut scanned_tick,
            mut unreachable,
            mut stuck_ticks,
        } => {
            let cfg = settings::get();
            let eff_radius = if radius > 0 { radius } else { cfg.farm_radius.max(4) };
            let feet = crate::pos_from_feet(pos);
            let eye = crate::eye_of(host, player, pos);
            let now = st.tick;

            // --- Scan the farm region (Baritone WorldScanner.scanChunkRadius) ---
            if scanned_tick == 0 || now.saturating_sub(scanned_tick) >= FARM_SCAN_INTERVAL {
                let mut targets: Vec<String> = HARVEST_IDS.iter().map(|s| s.to_string()).collect();
                if cfg.replant_crops {
                    targets.push("minecraft:farmland".to_string());
                    targets.push("minecraft:jungle_log".to_string());
                    if cfg.replant_nether_wart {
                        targets.push("minecraft:soul_sand".to_string());
                    }
                }
                let max_results = cfg.farm_max_scan_size.clamp(8, 4096) as usize;
                let r2 = (eff_radius as f64) * (eff_radius as f64);
                let mut world = World::new_with_cache(host, level, Some(&mut st.chunk_cache));
                let mut found = world.scan_region(
                    farm_center,
                    &targets,
                    eff_radius.clamp(1, 128),
                    FARM_SCAN_RADIUS_Y,
                    max_results,
                    FARM_MAX_SCAN_CELLS,
                );
                // Baritone drops locations outside `range * range` from the centre.
                found.retain(|p| {
                    let dx = (p[0] - farm_center[0]) as f64;
                    let dy = (p[1] - farm_center[1]) as f64;
                    let dz = (p[2] - farm_center[2]) as f64;
                    dx * dx + dy * dy + dz * dz <= r2
                });
                locations = found;
                scanned_tick = now.max(1);
            }

            if tick_wait > 0 {
                tick_wait -= 1;
                st.input = Some(crate::InputCmd::hold());
                return (
                    farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                    false,
                );
            }

            // --- Classify the scanned positions against the live world ---
            let has_seed = inventory::has_item(host, FARMLAND_PLANTABLE);
            let has_wart = inventory::has_item(host, NETHER_WART_ITEM);
            let has_cocoa = inventory::has_item(host, COCOA_ITEM);
            let has_bone_meal = inventory::has_item(host, BONE_MEAL_ITEM);

            let mut to_break: Vec<Pos> = Vec::new();
            let mut open_farmland: Vec<Pos> = Vec::new();
            let mut open_soulsand: Vec<Pos> = Vec::new();
            let mut open_log: Vec<Pos> = Vec::new();
            let mut bonemealable: Vec<Pos> = Vec::new();
            let mut has_immature_crop = false;
            {
                let mut world = World::new_with_cache(host, level, Some(&mut st.chunk_cache));
                for &p in &locations {
                    if unreachable.contains(&p) {
                        continue;
                    }
                    let Some(state_name) = world.state_name_with_props(p) else { continue };
                    let id = crate::world::block_id_of(&state_name);
                    let air_above = block_is_air(&mut world, add(p, [0, 1, 0]));
                    if id == "minecraft:farmland" {
                        if air_above && cfg.replant_crops {
                            open_farmland.push(p);
                        }
                        continue;
                    }
                    if id == "minecraft:soul_sand" {
                        if air_above && cfg.replant_crops && cfg.replant_nether_wart {
                            open_soulsand.push(p);
                        }
                        continue;
                    }
                    if id == "minecraft:jungle_log" {
                        if cfg.replant_crops && horizontal_air_dir(&mut world, p).is_some() {
                            open_log.push(p);
                        }
                        continue;
                    }
                    if let Some(harvest) = Harvest::from_id(&id) {
                        if harvest.ready_to_harvest(&mut world, p, &state_name, &cfg) {
                            to_break.push(p);
                        } else {
                            has_immature_crop = true;
                            if has_bone_meal && harvest.can_bonemeal(&mut world, p, &state_name) {
                                bonemealable.push(p);
                            }
                        }
                    }
                }
            }

            // Dropped items. A client mod only sees nearby entity kinds (not the item stack),
            // so every `minecraft:item` entity inside the farm range is a pickup target, the
            // client-side equivalent of Baritone's PICKUP_DROPPED entity scan.
            let mut dropped_items: Vec<[f64; 3]> = Vec::new();
            {
                let origin = center(farm_center);
                let search_r = (eff_radius as f64).clamp(8.0, 128.0);
                for ne in host.client_entities_in_range(level, origin, search_r, 512) {
                    if ne.kind != "minecraft:item" {
                        continue;
                    }
                    let dx = ne.position[0] - origin[0];
                    let dy = ne.position[1] - origin[1];
                    let dz = ne.position[2] - origin[2];
                    if dx * dx + dy * dy + dz * dz <= search_r * search_r {
                        dropped_items.push(ne.position);
                    }
                }
            }

            // --- Immediate actions inside block reach (Baritone order:
            //     harvest -> plant farmland/soul sand -> plant cocoa -> bonemeal) ---
            if let Some(p) = nearest_within(eye, &to_break, FARM_REACH) {
                inventory::select_best_tool(host, level, p);
                crate::look_at(host, eye, center(p));
                stop_for_farm_action(st);
                if host.set_mapping_down("key.attack", true).is_ok() {
                    st.attack_held = true;
                }
                return (
                    farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                    false,
                );
            }
            farm_release_attack(host, st);

            if let Some(p) = nearest_within(eye, &open_farmland, FARM_REACH) {
                if inventory::ensure_hotbar_item(host, FARMLAND_PLANTABLE).is_some() {
                    crate::look_at(host, eye, [p[0] as f64 + 0.5, p[1] as f64 + 0.99, p[2] as f64 + 0.5]);
                    stop_for_farm_action(st);
                    let _ = host.click_mapping("key.use");
                    tick_wait = 4;
                    return (
                        farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                        false,
                    );
                }
            }
            if let Some(p) = nearest_within(eye, &open_soulsand, FARM_REACH) {
                if inventory::ensure_hotbar_item(host, NETHER_WART_ITEM).is_some() {
                    crate::look_at(host, eye, [p[0] as f64 + 0.5, p[1] as f64 + 0.99, p[2] as f64 + 0.5]);
                    stop_for_farm_action(st);
                    let _ = host.click_mapping("key.use");
                    tick_wait = 4;
                    return (
                        farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                        false,
                    );
                }
            }
            let nearest_log_face: Option<[f64; 3]> = {
                let mut world = World::new(host, level);
                let mut best: Option<[f64; 3]> = None;
                for p in open_log.iter().copied().filter(|p| dist3(eye, center(*p)) <= FARM_REACH) {
                    for dir in HORIZ_DIRS {
                        if !block_is_air(&mut world, add(p, dir)) {
                            continue;
                        }
                        let face = [
                            p[0] as f64 + 0.5 + dir[0] as f64 * 0.5,
                            p[1] as f64 + 0.5,
                            p[2] as f64 + 0.5 + dir[2] as f64 * 0.5,
                        ];
                        if best.map_or(true, |b| dist3(eye, face) < dist3(eye, b)) {
                            best = Some(face);
                        }
                    }
                }
                best
            };
            if let Some(face) = nearest_log_face {
                if inventory::ensure_hotbar_item(host, COCOA_ITEM).is_some() {
                    crate::look_at(host, eye, face);
                    stop_for_farm_action(st);
                    let _ = host.click_mapping("key.use");
                    tick_wait = 4;
                    return (
                        farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                        false,
                    );
                }
            }
            if let Some(p) = nearest_within(eye, &bonemealable, FARM_REACH) {
                if inventory::ensure_hotbar_item(host, BONE_MEAL_ITEM).is_some() {
                    crate::look_at(host, eye, center(p));
                    stop_for_farm_action(st);
                    let _ = host.click_mapping("key.use");
                    tick_wait = 3;
                    return (
                        farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                        false,
                    );
                }
            }

            // --- Nothing in reach: build the GoalComposite the process should path to ---
            let mut goals: Vec<(Pos, crate::path::Goal)> = Vec::new();
            for &p in &to_break {
                goals.push((p, crate::path::Goal::near(p, 2.5)));
            }
            if has_seed {
                for &p in &open_farmland {
                    goals.push((p, crate::path::Goal::near(p, 2.2)));
                }
            }
            if has_wart {
                for &p in &open_soulsand {
                    goals.push((p, crate::path::Goal::near(p, 2.2)));
                }
            }
            if has_cocoa {
                let mut world = World::new(host, level);
                for &p in &open_log {
                    for dir in HORIZ_DIRS {
                        let side = add(p, dir);
                        if block_is_air(&mut world, side) {
                            goals.push((side, crate::path::Goal::near(side, 1.8)));
                        }
                    }
                }
            }
            if has_bone_meal {
                for &p in &bonemealable {
                    goals.push((p, crate::path::Goal::near(p, 2.5)));
                }
            }
            for &item_pos in &dropped_items {
                let p = crate::pos_from_feet(item_pos);
                goals.push((p, crate::path::Goal::near(p, 0.9)));
            }
            let had_any_goal = !goals.is_empty();
            goals.retain(|(p, _)| !unreachable.contains(p));

            if let Some((target_pos, goal)) = goals
                .iter()
                .min_by(|a, b| {
                    dist3(center(feet), center(a.0))
                        .partial_cmp(&dist3(center(feet), center(b.0)))
                        .unwrap_or(std::cmp::Ordering::Equal)
                })
                .cloned()
            {
                crate::walk_to_goal(host, st, level, player, pos, goal.clone());
                // walk_to_goal returned to Idle without being inside the goal: planning failed.
                if st.mode == crate::Mode::Idle && !goal.is_in_goal(crate::pos_from_feet(pos)) {
                    if !unreachable.contains(&target_pos) {
                        unreachable.push(target_pos);
                    }
                    stuck_ticks = stuck_ticks.saturating_add(1);
                }
                return (
                    farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                    false,
                );
            }

            // goalz is empty (or every remaining goal failed to path): wait for crops to
            // grow, or report that farming failed.
            if !had_any_goal && has_immature_crop && cfg.farm_wait_for_growth {
                stop_for_farm_action(st);
                return (
                    farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                    false,
                );
            }
            let _ = cfg.notification_on_farm_fail;
            farm_release_attack(host, st);
            stop_for_farm_action(st);
            crate::say(host, "Farm failed");
            (
                farm_proc(farm_center, radius, tick_wait, locations, scanned_tick, unreachable, stuck_ticks),
                true,
            )
        }
        Proc::Explore { origin, mut cardinal, mut legs, wait_ticks } => {
            let cfg = settings::get();
            let feet = crate::pos_from_feet(pos);
            let dist = (cfg.explore_min.max(16) as f64).clamp(16.0, 64.0) as i32;
            if legs == 0 || (st.mode != crate::Mode::Custom && st.path.is_empty()) {
                let (dx, dz) = match cardinal % 4 {
                    0 => (dist, 0),
                    1 => (0, dist),
                    2 => (-dist, 0),
                    _ => (0, -dist),
                };
                let goal = crate::path::Goal::xz(feet[0] + dx, feet[2] + dz);
                crate::walk_to_goal(host, st, level, player, pos, goal);
                legs = legs.saturating_add(1);
                cardinal = (cardinal + 1) % 4;
                let _ = origin;
                let _ = wait_ticks;
                return (Proc::Explore { origin, cardinal, legs, wait_ticks: 2 }, false);
            }
            crate::tick_custom(host, st, level, player, pos);
            if st.mode == crate::Mode::Idle {
                // Leg finished or failed: start a new direction on the next tick.
                let (dx, dz) = match cardinal % 4 {
                    0 => (dist, 0),
                    1 => (0, dist),
                    2 => (-dist, 0),
                    _ => (0, -dist),
                };
                let goal = crate::path::Goal::xz(feet[0] + dx, feet[2] + dz);
                crate::walk_to_goal(host, st, level, player, pos, goal);
                legs = legs.saturating_add(1);
                cardinal = (cardinal + 1) % 4;
            }
            (Proc::Explore { origin, cardinal, legs, wait_ticks }, false)
        }
        Proc::Elytra { dx, dz, remaining, use_ticks } => {
            if remaining == 0 {
                crate::say(host, "Elytra flight finished.");
                return (Proc::Elytra { dx, dz, remaining, use_ticks }, true);
            }
            let env = physics::probe(host, level, pos);
            let flying = host.local_is_fall_flying();
            if !flying {
                if env.on_ground {
                    let _ = host.set_mapping_down("key.jump", true);
                    st.elytra_jump_ticks = st.elytra_jump_ticks.wrapping_add(1);
                    if st.elytra_jump_ticks % 4 == 0 {
                        let _ = host.click_mapping("key.jump");
                    }
                } else {
                    // Mid-air: press jump to start gliding.
                    if st.elytra_jump_ticks % 3 == 0 {
                        let _ = host.click_mapping("key.jump");
                    }
                    st.elytra_jump_ticks = st.elytra_jump_ticks.wrapping_add(1);
                }
                st.input = Some(crate::InputCmd::hold());
                return (Proc::Elytra { dx, dz, remaining, use_ticks }, false);
            }
            let _ = host.set_mapping_down("key.jump", false);
            // Steer along (dx, dz): yaw towards the direction, slightly pitch up to preserve height.
            let yaw = (dz).atan2(dx).to_degrees() - 90.0;
            let pitch = -8.0f32;
            let _ = host.set_local_rotation(yaw as f32, pitch);
            st.input = Some(crate::InputCmd::hold());
            let mut use_ticks = use_ticks;
            if use_ticks == 0 {
                let cfg = settings::get();
                // Only fire a rocket when we have one and are roughly on course.
                if inventory::find_hotbar_suffix(host, &["firework_rocket"]).is_some() {
                    let _ = host.click_mapping("key.use");
                }
                use_ticks = cfg.elytra_firework_interval.max(5);
            } else {
                use_ticks -= 1;
            }
            (Proc::Elytra { dx, dz, remaining: remaining.saturating_sub(1), use_ticks }, false)
        }
        Proc::Tunnel { dir, len, mut done, mut wait } => {
            let feet = crate::pos_from_feet(pos);
            if done >= len {
                crate::say(host, format!("Tunnel finished: {done} blocks."));
                return (Proc::Tunnel { dir, len, done, wait }, true);
            }
            if wait > 0 {
                wait -= 1;
                st.input = Some(crate::InputCmd::hold());
                return (Proc::Tunnel { dir, len, done, wait }, false);
            }
            let (dx, dy, dz) = match dir {
                0 => (0, -1, 0),
                1 => (0, 1, 0),
                2 => (0, 0, -1),
                3 => (0, 0, 1),
                4 => (-1, 0, 0),
                _ => (1, 0, 0),
            };
            let head = [feet[0] + dx * (done + 1), feet[1] + dy * (done + 1), feet[2] + dz * (done + 1)];
            let upper = [head[0], head[1] + 1, head[2]];
            let mut world = World::new_with_cache(host, level, Some(&mut st.chunk_cache));
            let head_solid = !world.space_free_cell(head);
            let upper_solid = dy == 0 && !world.space_free_cell(upper);
            let break_target = if head_solid { Some(head) } else if upper_solid { Some(upper) } else { None };
            if let Some(t) = break_target {
                if !world.hazard_free(t) {
                    crate::say(host, "Tunnel stopped: hazardous block ahead.");
                    return (Proc::Tunnel { dir, len, done, wait }, true);
                }
                inventory::select_best_tool(host, level, t);
                let eye = crate::eye_of(host, player, pos); crate::look_at(host, eye, center(t));
                st.input = Some(crate::InputCmd::hold());
                let _ = host.set_mapping_down("key.attack", true);
                st.mining_ticks = st.mining_ticks.wrapping_add(1);
                if st.mining_ticks > 400 {
                    crate::say(host, "Tunnel stuck on an unbreakable block.");
                    let _ = host.set_mapping_down("key.attack", false);
                    return (Proc::Tunnel { dir, len, done, wait }, true);
                }
                return (Proc::Tunnel { dir, len, done, wait: 1 }, false);
            }
            let _ = host.set_mapping_down("key.attack", false);
            st.mining_ticks = 0;
            done += 1;
            // Step forward into the cleared cell.
            let yaw = (dz as f64).atan2(dx as f64).to_degrees() - 90.0;
            let _ = host.set_local_rotation(yaw as f32, 0.0);
            st.input = Some(crate::InputCmd::walk(false));
            let next_goal = crate::path::Goal::block([feet[0] + dx, feet[1] + dy, feet[2] + dz]);
            crate::walk_to_goal(host, st, level, player, pos, next_goal);
            (Proc::Tunnel { dir, len, done, wait: 2 }, false)
        }
        Proc::Inventory { to_container, started } => {
            if !started {
                if host.screen_menu().is_some() {
                    let moved = inventory::quick_move_open_container(host, to_container, None);
                    crate::say(host, format!("Inventory: moved {moved} stack(s)."));
                } else {
                    crate::say(host, "Inventory: open a chest/container screen first (or use #repack).");
                }
                return (Proc::Inventory { to_container, started: true }, true);
            }
            (Proc::Inventory { to_container, started }, true)
        }
        other => (other, true),
    }
}

/// Drop configured junk items from the whole hotbar+inventory by selecting and pressing Q.
pub fn repack(host: &mut dyn ClientHost, st: &mut State) {
    let cfg = settings::get();
    if cfg.trash_items.is_empty() {
        crate::say(host, "Repack: trash_items is empty.");
        return;
    }
    let Some(inv) = host.local_inventory() else { return };
    let mut dropped = 0usize;
    for (slot, stack) in inv.iter().enumerate().take(9) {
        let Some(stack) = stack else { continue };
        let id = stack.item().id(host);
        if cfg.trash_items.iter().any(|t| id.eq_ignore_ascii_case(t) || id.ends_with(&format!(":{}", t))) {
            if host.local_selected_slot() != Some(slot as u8) {
                let _ = host.select_hotbar_slot(slot as u8);
            }
            for _ in 0..stack.count().min(64) {
                if host.click_mapping("key.drop").is_ok() {
                    dropped += 1;
                }
                break;
            }
        }
    }
    st.last_debug = format!("repack dropped {dropped} stacks");
    crate::say(host, format!("Repack: dropped {dropped} junk stack(s) from hotbar."));
}
