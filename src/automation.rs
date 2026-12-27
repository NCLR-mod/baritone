//! High-level Baritone automations built on top of the path driver:
//! Builder, Farm, Explore, Elytra, Tunnel and Inventory processes.

use mod_api::*;
use crate::processes::Proc;
use crate::world::{center, dist3, Pos, World};
use crate::{inventory, physics, settings, State};

const CROPS: &[&str] = &[
    "minecraft:wheat", "minecraft:carrots", "minecraft:potatoes", "minecraft:beetroots",
    "minecraft:nether_wart", "minecraft:pumpkin_stem", "minecraft:melon_stem",
    "minecraft:torchflower_crop", "minecraft:pitcher_crop",
];
const SEEDS: &[&str] = &[
    "wheat_seeds", "carrot", "potato", "beetroot_seeds", "nether_wart", "pumpkin_seeds",
    "melon_seeds", "torchflower_seeds", "pitcher_pod",
];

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
        Proc::Farm { center: farm_center, radius, cursor, mut tick_wait } => {
            let cfg = settings::get();
            let radius = if radius > 0 { radius } else { cfg.farm_radius.max(4) };
            let feet = crate::pos_from_feet(pos);
            let eye = crate::eye_of(host, player, pos);
            // Find the next crop block within radius of the farm centre.
            let target: Option<Pos> = {
                let mut world = World::new_with_cache(host, level, Some(&mut st.chunk_cache));
                let targets: Vec<String> = CROPS.iter().map(|s| s.to_string()).collect();
                let mut budget = 200_000usize;
                world
                    .find_block(farm_center, &targets, radius.min(24), 4, &Default::default(), &mut budget)
                    .map(|(p, _)| p)
            };
            if tick_wait > 0 {
                tick_wait -= 1;
                return (Proc::Farm { center: farm_center, radius, cursor, tick_wait }, false);
            }
            let Some(target) = target else {
                crate::say(host, "Farm: no crops left in range.");
                return (Proc::Farm { center: farm_center, radius, cursor, tick_wait }, true);
            };
            let tc = center(target);
            if !reachable(eye, tc, 4.2) {
                let goal = crate::path::Goal::near(target, 2.2);
                crate::walk_to_goal(host, st, level, player, pos, goal);
                return (Proc::Farm { center: farm_center, radius, cursor, tick_wait: 2 }, false);
            }
            // In reach: stop walking and harvest (crops break instantly), then replant.
            st.path.clear();
            st.path_idx = 0;
            st.goal = None;
            st.mode = crate::Mode::Idle;
            crate::look_at(host, eye, tc);
            st.input = Some(crate::InputCmd::hold());
            let _ = host.set_mapping_down("key.attack", true);
            st.mining_ticks = st.mining_ticks.wrapping_add(1);
            if st.mining_ticks >= 4 {
                let _ = host.set_mapping_down("key.attack", false);
                st.mining_ticks = 0;
                // Replant: find seeds in the hotbar and click the farmland block below the crop.
                if let Some(slot) = inventory::find_hotbar_suffix(host, SEEDS) {
                    inventory::select_slot(host, slot);
                    crate::look_at(host, eye, tc);
                    let _ = host.click_mapping("key.use");
                }
                tick_wait = 4;
            }
            (Proc::Farm { center: farm_center, radius, cursor: cursor + 1, tick_wait }, false)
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
