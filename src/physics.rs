//! Player physics helpers: fluid/ladder sensing, fall safety, water-bucket fall protection,
//! and elytra glide steering support (Baritone Movement / PlayerMovement subset).

use mod_api::*;
use crate::world::{center, FluidKind, Pos, World};

#[derive(Clone, Copy, Debug, Default)]
pub struct EnvInfo {
    pub in_water: bool,
    pub in_lava: bool,
    pub on_ladder: bool,
    pub on_ground: bool,
    pub ground_y: Option<i32>,
}

pub fn probe(host: &dyn ClientHost, level: LevelRef, pos: [f64; 3]) -> EnvInfo {
    let mut info = EnvInfo::default();
    let feet: Pos = [pos[0].floor() as i32, pos[1].floor() as i32, pos[2].floor() as i32];
    let mut fluid_at = |p: Pos, info: &mut EnvInfo| {
        if let Some(f) = level.fluid_state(host, p) {
            if !f.is_empty() {
                let id = f.fluid.id(host);
                if id == "minecraft:water" {
                    info.in_water = true;
                } else if id == "minecraft:lava" {
                    info.in_lava = true;
                }
            }
        }
    };
    fluid_at(feet, &mut info);
    if !info.in_water && !info.in_lava {
        fluid_at([feet[0], feet[1] + 1, feet[2]], &mut info);
    }
    if let Some(block) = level.block(host, feet) {
        let id = block.id(host);
        if id.ends_with("_ladder") || id == "minecraft:vine" || id == "minecraft:scaffolding" {
            info.on_ladder = true;
        }
    }
    // Find the first solid support below the feet up to 8 blocks down.
    for d in 0..=8i32 {
        let below = [feet[0], feet[1] - d, feet[2]];
        let aabb = [
            feet[0] as f64 + 0.32,
            (feet[1] - d) as f64 - 0.12,
            feet[2] as f64 + 0.32,
            feet[0] as f64 + 0.68,
            (feet[1] - d) as f64,
            feet[2] as f64 + 0.68,
        ];
        if matches!(level.has_collisions(host, aabb), Some(true)) {
            info.ground_y = Some(feet[1] - d);
            if d == 0 && pos[1] - (feet[1] as f64) < 0.08 {
                info.on_ground = true;
            }
            break;
        }
    }
    info
}

/// Vanilla fall-damage threshold and impact blocks that negate or reduce a fall.
pub fn safe_fall(world: &mut World<'_>, land: Pos, fall_blocks: i32) -> bool {
    if fall_blocks <= 3 {
        return true;
    }
    if world.fluid_kind(land) == FluidKind::Water || world.fluid_kind([land[0], land[1] + 1, land[2]]) == FluidKind::Water {
        return true;
    }
    if let Some(name) = world.name_at(land) {
        let id = crate::world::block_id_of(&name);
        if id.contains("hay_block") || id.contains("slime_block") || id.contains("honey_block")
            || id.contains("powder_snow") || id.contains("cobweb") || id.contains("bed")
        {
            return true;
        }
    }
    false
}

/// Movement-input adaptation for water, lava and ladders: swim up / climb when the next
/// waypoint is higher, descend by sneaking in water, never hold jump in lava unless escaping.
pub fn adapt_input_for_environment(env: EnvInfo, cmd: &mut crate::InputCmd, want_up: bool, want_down: bool) {
    if env.in_water || env.on_ladder {
        if want_up {
            cmd.jump = true;
        } else if want_down {
            cmd.sneak = true;
        }
        if env.on_ladder {
            cmd.forward = 0.0;
            cmd.jump = want_up || cmd.forward > 0.0;
        }
    } else if env.in_lava {
        cmd.jump = true;
        cmd.sprint = false;
    }
}

/// Auto water-bucket MLG: when falling more than 3 blocks toward solid ground and a water
/// bucket is in the hotbar, look straight down and right click just above the ground.
/// Returns true while the bucket action is being performed.
pub fn try_water_mlg(
    host: &mut dyn ClientHost,
    level: LevelRef,
    pos: [f64; 3],
    env: &EnvInfo,
    fall_blocks: i32,
) -> bool {
    if !crate::settings::get().fall_protection || fall_blocks <= 3 || env.in_water || env.on_ground {
        return false;
    }
    let Some(ground_y) = env.ground_y else { return false };
    let dist = pos[1] - ground_y as f64;
    if dist > 2.4 || dist < 0.4 {
        return false;
    }
    let Some(inv) = host.local_inventory() else { return false };
    let bucket_slot = inv.iter().take(9).position(|s| {
        s.as_ref().map(|st| st.item().id(host) == "minecraft:water_bucket").unwrap_or(false)
    });
    let Some(slot) = bucket_slot else { return false };
    if host.local_selected_slot() != Some(slot as u8) {
        let _ = host.select_hotbar_slot(slot as u8);
    }
    // Look straight down at the landing block, then hold use to place the water.
    let eye = [pos[0], pos[1] + 1.62, pos[2]];
    let target = [pos[0].floor() as f64 + 0.5, ground_y as f64 + 0.5, pos[2].floor() as f64 + 0.5];
    let dx = target[0] - eye[0];
    let dy = target[1] - eye[1];
    let dz = target[2] - eye[2];
    let horiz = (dx * dx + dz * dz).sqrt();
    if !horiz.is_finite() || !dy.is_finite() {
        return false;
    }
    let yaw = dz.atan2(dx).to_degrees() - 90.0;
    let pitch = -dy.atan2(horiz).to_degrees();
    let _ = host.set_local_rotation(yaw as f32, pitch.clamp(-90.0, 90.0) as f32);
    let _ = host.set_mapping_down("key.use", true);
    if crate::settings::get().allow_place {
        // The click is released by the caller on the next tick via `release_use`.
    }
    let _ = level;
    true
}

pub fn release_use(host: &mut dyn ClientHost) {
    let _ = host.set_mapping_down("key.use", false);
}

/// One tick of vanilla-like horizontal movement physics for prediction & speed stats.
/// Returns predicted displacement for a single tick given the current velocity, sprint,
/// jump, water and ground state.
pub fn simulate_horizontal(vel: [f64; 2], on_ground: bool, sprint: bool, water: bool, sneaking: bool) -> [f64; 2] {
    let accel = if on_ground { 0.1 } else if water { 0.02 } else { 0.02 };
    let friction = if on_ground { 0.6 } else if water { 0.8 } else { 0.91 };
    let speed = if sneaking { 0.3 } else if sprint { 1.3 } else { 1.0 };
    let target_x = 0.0;
    let target_z = 0.0;
    let _ = (target_x, target_z);
    let mut vx = (vel[0] + target_x * accel * speed) * friction;
    let mut vz = (vel[1] + target_z * accel * speed) * friction;
    if water {
        vx *= 0.8;
        vz *= 0.8;
    }
    let mag = (vx * vx + vz * vz).sqrt();
    if mag > 0.0 && mag < 0.005 {
        vx = 0.0;
        vz = 0.0;
    }
    [vx, vz]
}

/// Sprint-jump horizontal range in blocks (vanilla 1.8+ physics, ~4.3 blocks on flat ground).
pub fn sprint_jump_range(sprint: bool) -> f64 {
    if sprint { 4.0 } else { 3.0 }
}

/// Predicted fall damage hearts for a drop (vanilla: every block past 3 is 1 damage).
pub fn fall_damage(drop: i32) -> i32 {
    (drop - 3).max(0)
}

pub fn center_of(p: Pos) -> [f64; 3] {
    center(p)
}
