//! Baritone port for Horizon / NCLR.
//!
//! Ported from cabaletta/baritone (LGPL-3.0-or-later). The original is a client-side Minecraft
//! pathfinder and automation mod. This port keeps Baritone's chat control (`#goto`, `#mine`,
//! `#follow`, `#path`, `#stop`, `#pause`/`#resume`, `#goal`, `#thisway`, `#come`, `#surface`),
//! its goals and A*-style movement costs, and drives the local player through Horizon's client
//! movement input / rotation hooks.

use mod_api::{
    ClientChatEvent, ClientHost, ClientTickPreEvent, EntityRef, Flow, HostBlockStates, Hooks,
    LevelRef, MovementInputEvent, PlayerRef, Registrar, RegistrationContext, Text,
};
use std::collections::HashSet;
use std::sync::Mutex;

mod path;
mod world;

use path::{
    feet_pos, find_path, goal_from_direction, pos_from_feet, Goal, PathResult,
};
use world::{center, dist3, Pos, World};

const CHAT_PREFIX: &str = "[Baritone]";
const VERSION: &str = "1.13.1+horizon.2";
const SEARCH_MAX_NODES: usize = 55_000;
const SEARCH_DEADLINE_MS: u64 = 1_500;

#[derive(Default)]
pub struct Baritone {
    state: Mutex<State>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Idle,
    Custom,
    Mine,
    Follow,
}

#[derive(Clone, Copy, Debug)]
struct InputCmd {
    forward: f32,
    jump: bool,
    sneak: bool,
    sprint: bool,
}

impl InputCmd {
    fn hold() -> Self {
        Self {
            forward: 0.0,
            jump: false,
            sneak: false,
            sprint: false,
        }
    }

    fn walk(jump: bool) -> Self {
        Self {
            forward: 1.0,
            jump,
            sneak: false,
            sprint: true,
        }
    }
}

struct State {
    tick: u64,
    mode: Mode,
    goal: Option<Goal>,
    paused: bool,
    path: Vec<Pos>,
    path_idx: usize,
    input: Option<InputCmd>,

    attack_held: bool,
    mining_ticks: u32,

    mine_targets: Vec<String>,
    mine_quota: u32, // 0 = unlimited
    mine_done: u32,
    mine_target: Option<Pos>,
    mine_blacklist: HashSet<Pos>,

    follow_name: String,
    follow_target_pos: Option<Pos>,
    follow_last_check: u64,
    follow_no_path_ticks: u32,

    last_pos: Option<[f64; 3]>,
    stuck_ticks: u32,
    repaths: u32,
    force_jump_ticks: u32,

    // Path execution extras: breaking obstacles, placing bridge/pillar blocks, parkour.
    break_target: Option<Pos>,
    break_ticks: u32,
    place_target: Option<Pos>,
    place_click: Option<(Pos, u8)>,
    place_wait: u32,
    place_attempts: u8,
    edge_ticks: u32,
    pillar_used: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            tick: 0,
            mode: Mode::Idle,
            goal: None,
            paused: false,
            path: Vec::new(),
            path_idx: 0,
            input: None,
            attack_held: false,
            mining_ticks: 0,
            mine_targets: Vec::new(),
            mine_quota: 0,
            mine_done: 0,
            mine_target: None,
            mine_blacklist: HashSet::new(),
            follow_name: String::new(),
            follow_target_pos: None,
            follow_last_check: 0,
            follow_no_path_ticks: 0,
            last_pos: None,
            stuck_ticks: 0,
            repaths: 0,
            force_jump_ticks: 0,
            break_target: None,
            break_ticks: 0,
            place_target: None,
            place_click: None,
            place_wait: 0,
            place_attempts: 0,
            edge_ticks: 0,
            pillar_used: false,
        }
    }
}

#[mod_api::horizon_mod]
impl Hooks for Baritone {
    fn register(&self, _registrar: &mut dyn Registrar, _cx: &RegistrationContext) {}

    /// Baritone's chat control (`prefixControl` + the common `chatControl` forms).
    fn client_chat(&self, host: &mut dyn ClientHost, event: &mut ClientChatEvent<'_>) -> Flow {
        let raw = event.message.trim().to_string();
        let command = if let Some(rest) = raw.strip_prefix('#') {
            Some(rest.trim().to_string())
        } else if let Some(rest) = raw.strip_prefix('@') {
            Some(rest.trim().to_string())
        } else if starts_with_known_command(&raw) {
            Some(raw.clone())
        } else {
            None
        };
        let Some(command) = command else {
            return Flow::Continue;
        };
        event.cancelled = true;
        let mut st = self.state.lock().unwrap();
        run_command(host, &mut st, &command);
        Flow::Cancel
    }

    /// Drives the active path/mine/follow task once per client tick, before vanilla movement.
    fn client_tick_pre(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPreEvent) {
        let mut st = self.state.lock().unwrap();
        st.tick = st.tick.wrapping_add(1);
        if st.force_jump_ticks > 0 {
            st.force_jump_ticks -= 1;
        }

        let Some(level) = host.client_session().client_level() else {
            reset_for_no_world(host, &mut st);
            return;
        };
        let Some(player) = host.local_player() else {
            reset_for_no_world(host, &mut st);
            return;
        };
        let Some(pos) = player.entity().position(host) else {
            st.input = None;
            return;
        };
        if player.entity().is_alive(host) == Some(false) || player.is_spectator(host) == Some(true)
        {
            if st.mode != Mode::Idle {
                say(host, "Player is dead or spectator; stopping.");
                cancel_all(host, &mut st);
            }
            return;
        }

        if st.paused {
            st.input = None;
            return;
        }

        match st.mode {
            Mode::Idle => {
                st.input = None;
            }
            Mode::Custom => tick_custom(host, &mut st, level, player, pos),
            Mode::Mine => tick_mine(host, &mut st, level, player, pos),
            Mode::Follow => tick_follow(host, &mut st, level, player, pos),
        }
    }

    /// Baritone's `InputOverrideHandler`: when a path is active, feed movement through the
    /// game's own movement-input pipeline instead of modifying velocity.
    fn movement_input(&self, _host: &dyn ClientHost, event: &mut MovementInputEvent) {
        let Ok(st) = self.state.try_lock() else {
            return;
        };
        let Some(cmd) = st.input else {
            return;
        };
        event.forward = cmd.forward;
        event.strafe = 0.0;
        event.jump = cmd.jump;
        event.sneak = cmd.sneak;
        event.forward_key = cmd.forward > 0.0;
        event.backward_key = cmd.forward < 0.0;
        event.left_key = false;
        event.right_key = false;
        event.sprint = cmd.sprint;
    }
}

// ---------------------------------------------------------------------------
// Messaging / player helpers
// ---------------------------------------------------------------------------

fn say(host: &mut dyn ClientHost, msg: impl AsRef<str>) {
    for line in msg.as_ref().split('\n') {
        let _ = host.chat_line(Text::literal(format!("{CHAT_PREFIX} {line}")));
    }
}

fn release_attack(host: &mut dyn ClientHost, st: &mut State) {
    if st.attack_held {
        let _ = host.set_mapping_down("key.attack", false);
        st.attack_held = false;
    }
}

fn reset_exec(host: &mut dyn ClientHost, st: &mut State) {
    release_attack(host, st);
    st.break_target = None;
    st.break_ticks = 0;
    st.place_target = None;
    st.place_click = None;
    st.place_wait = 0;
    st.place_attempts = 0;
    st.edge_ticks = 0;
    st.pillar_used = false;
}

fn clear_exec_fields(st: &mut State) {
    st.break_target = None;
    st.break_ticks = 0;
    st.place_target = None;
    st.place_click = None;
    st.place_wait = 0;
    st.place_attempts = 0;
    st.edge_ticks = 0;
    st.pillar_used = false;
}

fn reset_for_no_world(host: &mut dyn ClientHost, st: &mut State) {
    if st.attack_held {
        let _ = host.set_mapping_down("key.attack", false);
        st.attack_held = false;
    }
    clear_exec_fields(st);
    st.input = None;
    if st.mode != Mode::Idle {
        st.mode = Mode::Idle;
        st.path.clear();
        st.path_idx = 0;
        st.mine_target = None;
    }
}

fn cancel_all(host: &mut dyn ClientHost, st: &mut State) {
    release_attack(host, st);
    clear_exec_fields(st);
    st.mode = Mode::Idle;
    st.paused = false;
    st.goal = None;
    st.path.clear();
    st.path_idx = 0;
    st.input = None;
    st.mine_target = None;
    st.mine_blacklist.clear();
    st.follow_name.clear();
    st.follow_target_pos = None;
    st.stuck_ticks = 0;
    st.repaths = 0;
    st.force_jump_ticks = 0;
}

fn local_feet(host: &dyn ClientHost) -> Option<(LevelRef, PlayerRef, [f64; 3], Pos)> {
    let level = host.client_session().client_level()?;
    let player = host.local_player()?;
    let pos = player.entity().position(host)?;
    Some((level, player, pos, pos_from_feet(pos)))
}

fn look_at(host: &mut dyn ClientHost, eye: [f64; 3], target: [f64; 3]) {
    let dx = target[0] - eye[0];
    let dy = target[1] - eye[1];
    let dz = target[2] - eye[2];
    let horiz = (dx * dx + dz * dz).sqrt();
    if !horiz.is_finite() || !dy.is_finite() {
        return;
    }
    let yaw = dz.atan2(dx).to_degrees() - 90.0;
    let pitch = -dy.atan2(horiz).to_degrees();
    let _ = host.set_local_rotation(yaw as f32, pitch.clamp(-90.0, 90.0) as f32);
}

fn eye_of(host: &dyn ClientHost, player: PlayerRef, feet: [f64; 3]) -> [f64; 3] {
    player
        .entity()
        .eye_position(host)
        .unwrap_or([feet[0], feet[1] + 1.62, feet[2]])
}

fn player_by_name(
    host: &dyn ClientHost,
    level: LevelRef,
    origin: [f64; 3],
    name: &str,
) -> Option<EntityRef> {
    // Client-side equivalent of Baritone's player/entity lookup: the entities the server
    // tracks to this window, filtered to players and matched by scoreboard/profile name.
    let nearby = host.client_entities_in_range(level, origin, 128.0, 256);
    for e in nearby {
        if e.kind != "minecraft:player" {
            continue;
        }
        let Some(entity) = host.entity(e.id) else {
            continue;
        };
        if let Some(n) = entity.name(host) {
            if n.eq_ignore_ascii_case(name) {
                return Some(entity);
            }
        }
    }
    None
}



// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

fn plan_path(host: &mut dyn ClientHost, st: &mut State, goal: &Goal, announce_failure: bool) -> bool {
    let Some((level, _player, _pos, feet)) = local_feet(host) else {
        if announce_failure {
            say(host, "No local player / client world.");
        }
        return false;
    };
    let can_place = find_place_slot(host).is_some();
    let result: Option<PathResult> = {
        let mut world = World::new(host, level);
        world.allow_place = can_place;
        find_path(
            &mut world,
            feet,
            goal,
            SEARCH_MAX_NODES,
            SEARCH_DEADLINE_MS,
        )
    };
    match result {
        Some(res) if !res.nodes.is_empty() => {
            reset_exec(host, st);
            st.path = res.nodes;
            st.path_idx = if st.path.len() > 1 { 1 } else { 0 };
            st.stuck_ticks = 0;
            st.repaths = 0;
            st.force_jump_ticks = 0;
            st.last_pos = None;
            if !res.complete {
                say(
                    host,
                    format!(
                        "Path incomplete (best effort, {} nodes considered).",
                        res.considered
                    ),
                );
            }
            true
        }
        _ => {
            st.path.clear();
            st.path_idx = 0;
            if announce_failure {
                say(host, "No path found.");
            }
            false
        }
    }
}

fn start_custom_goal(host: &mut dyn ClientHost, st: &mut State, goal: Goal) {
    release_attack(host, st);
    clear_exec_fields(st);
    st.mode = Mode::Custom;
    st.goal = Some(goal.clone());
    st.path.clear();
    st.path_idx = 0;
    st.mine_target = None;
    st.follow_name.clear();
    st.follow_target_pos = None;
    st.stuck_ticks = 0;
    st.repaths = 0;
    if !plan_path(host, st, &goal, true) {
        st.mode = Mode::Idle;
    }
}

// ---------------------------------------------------------------------------
// Path driving
// ---------------------------------------------------------------------------

enum DriveResult {
    Moving,
    Arrived,
    Failed,
}

/// Pick a hotbar slot holding a full-cube placeable block (cobblestone, dirt, planks, ...).
/// Torches, flowers, slabs and other non-solid placeables are skipped because they cannot
/// act as bridge/pillar support.
fn find_place_slot(host: &dyn ClientHost) -> Option<u8> {
    let inv = host.local_inventory()?;
    let states = host.block_states();
    for i in 0..9usize {
        let Some(Some(stack)) = inv.get(i) else {
            continue;
        };
        let Some(block) = host.item_block(stack.item()) else {
            continue;
        };
        let Some(state) = host.block_state_default(block) else {
            continue;
        };
        let full = match states.collision(state) {
            Some(mod_api::StateCollision::Fixed(boxes))
            | Some(mod_api::StateCollision::Contextual(boxes)) => boxes.iter().any(|b| {
                b[3] - b[0] >= 0.99
                    && b[4] - b[1] >= 0.99
                    && b[5] - b[2] >= 0.99
            }),
            _ => false,
        };
        if full {
            return Some(i as u8);
        }
    }
    None
}

fn select_place_slot(host: &mut dyn ClientHost, slot: u8) {
    if host.local_selected_slot() != Some(slot) {
        let _ = host.select_hotbar_slot(slot);
    }
}

/// Direction id (0 down, 1 up, 2 north/-Z, 3 south/+Z, 4 west/-X, 5 east/+X) from
/// `from` to an adjacent `to`.
fn face_between(from: Pos, to: Pos) -> Option<u8> {
    match (to[0] - from[0], to[1] - from[1], to[2] - from[2]) {
        (1, 0, 0) => Some(5),
        (-1, 0, 0) => Some(4),
        (0, 0, 1) => Some(3),
        (0, 0, -1) => Some(2),
        (0, 1, 0) => Some(1),
        (0, -1, 0) => Some(0),
        _ => None,
    }
}

fn face_center(pos: Pos, face: u8) -> [f64; 3] {
    let mut c = center(pos);
    match face {
        0 => c[1] -= 0.5,
        1 => c[1] += 0.5,
        2 => c[2] -= 0.5,
        3 => c[2] += 0.5,
        4 => c[0] -= 0.5,
        5 => c[0] += 0.5,
        _ => {}
    }
    c
}

fn fail_path(host: &mut dyn ClientHost, st: &mut State, msg: &str) -> DriveResult {
    say(host, msg);
    release_attack(host, st);
    clear_exec_fields(st);
    st.path.clear();
    st.path_idx = 0;
    st.input = None;
    DriveResult::Failed
}

fn drive_pillar(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
    feet_block: Pos,
    on_ground: bool,
) -> DriveResult {
    let cur = feet_block;
    let click = [cur[0], cur[1] - 1, cur[2]];
    st.edge_ticks += 1;
    if st.edge_ticks > 160 {
        return fail_path(host, st, "Pillar up timed out.");
    }
    if pos[1] < cur[1] as f64 - 0.8 {
        return fail_path(host, st, "Pillar up missed the block.");
    }

    let (placed, click_solid) = {
        let mut w = World::new(host, level);
        (!w.space_free_cell(cur), !w.space_free_cell(click))
    };
    let eye = eye_of(host, player, pos);
    // Look at the top face of the block below the feet.
    look_at(
        host,
        eye,
        [click[0] as f64 + 0.5, cur[1] as f64, click[2] as f64 + 0.5],
    );

    if placed {
        st.input = Some(InputCmd::hold());
        return DriveResult::Moving;
    }
    if !click_solid {
        return fail_path(host, st, "No solid support under feet for pillaring.");
    }
    let Some(slot) = find_place_slot(host) else {
        return fail_path(host, st, "No full block in hotbar for pillaring.");
    };

    if on_ground && !st.pillar_used {
        select_place_slot(host, slot);
        st.input = Some(InputCmd {
            forward: 0.0,
            jump: true,
            sneak: false,
            sprint: false,
        });
        return DriveResult::Moving;
    }

    if !on_ground && pos[1] > cur[1] as f64 + 1.02 && !st.pillar_used {
        select_place_slot(host, slot);
        let _ = host.send_use_item_on(click, 1, false);
        st.pillar_used = true;
        st.place_wait = 4;
        st.input = Some(InputCmd::hold());
        return DriveResult::Moving;
    }

    st.input = Some(InputCmd::hold());
    if on_ground && st.pillar_used {
        // We landed again without the block appearing; try the jump again.
        st.pillar_used = false;
    }
    DriveResult::Moving
}

fn drive_parkour(
    host: &mut dyn ClientHost,
    st: &mut State,
    player: PlayerRef,
    pos: [f64; 3],
    node: Pos,
    on_ground: bool,
) -> DriveResult {
    st.edge_ticks += 1;
    if st.edge_ticks > 90 {
        return fail_path(host, st, "Parkour jump timed out.");
    }
    if pos[1] < node[1] as f64 - 1.8 {
        return fail_path(host, st, "Parkour jump missed the landing.");
    }
    let tx = node[0] as f64 + 0.5;
    let tz = node[2] as f64 + 0.5;
    let dx = tx - pos[0];
    let dz = tz - pos[2];
    let horiz = (dx * dx + dz * dz).sqrt();
    let eye = eye_of(host, player, pos);
    look_at(
        host,
        eye,
        [tx, node[1] as f64 + 0.8, tz],
    );
    // Give one tick of run-up so the sprint jump reaches a 2-block gap, then jump.
    let need_jump = on_ground && st.edge_ticks >= 2 && horiz > 0.5;
    let forward = if horiz > 0.5 {
        1.0
    } else if horiz < 0.22 {
        -0.35
    } else {
        0.0
    };
    st.input = Some(InputCmd {
        forward,
        jump: need_jump,
        sneak: false,
        sprint: forward > 0.0,
    });
    DriveResult::Moving
}

fn drive_path(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
    feet_block: Pos,
    on_ground: bool,
    swimming: bool,
) -> DriveResult {
    if st.path.is_empty() {
        st.input = None;
        return DriveResult::Arrived;
    }

    // Advance through every node we are already on.
    loop {
        if st.path_idx >= st.path.len() {
            st.input = None;
            return DriveResult::Arrived;
        }
        let node = st.path[st.path_idx];
        let nx = node[0] as f64 + 0.5;
        let nz = node[2] as f64 + 0.5;
        let dx = pos[0] - nx;
        let dz = pos[2] - nz;
        let horiz = (dx * dx + dz * dz).sqrt();
        let dy = (pos[1] - node[1] as f64).abs();
        let reached = if st.path_idx == 0 {
            horiz < 0.7 && dy < 0.7
        } else {
            horiz < 0.58 && dy < 0.42 && (on_ground || swimming)
        };
        if !reached {
            break;
        }
        st.path_idx += 1;
        st.stuck_ticks = 0;
        st.last_pos = Some(pos);
        clear_exec_fields(st);
    }
    if st.path_idx >= st.path.len() {
        st.input = None;
        return DriveResult::Arrived;
    }

    let node = st.path[st.path_idx];

    // Finish breaking the obstacle we are currently working on before moving.
    if let Some(bp) = st.break_target {
        let still_blocked = {
            let mut w = World::new(host, level);
            !w.space_free_cell(bp)
        };
        if !still_blocked {
            release_attack(host, st);
            st.break_target = None;
            st.break_ticks = 0;
        } else {
            let eye = eye_of(host, player, pos);
            let target_center = center(bp);
            if dist3(eye, target_center) > 5.0 {
                return fail_path(host, st, "Path obstacle is out of reach.");
            }
            look_at(host, eye, target_center);
            st.input = Some(InputCmd::hold());
            if !st.attack_held && host.set_mapping_down("key.attack", true).is_ok() {
                st.attack_held = true;
            }
            st.break_ticks += 1;
            if st.break_ticks > 900 {
                return fail_path(host, st, "Path obstacle is taking too long to break.");
            }
            return DriveResult::Moving;
        }
    }

    let horiz_off = (node[0] - feet_block[0])
        .abs()
        .max((node[2] - feet_block[2]).abs());
    let is_parkour = horiz_off > 1;
    let is_pillar = node[0] == feet_block[0]
        && node[2] == feet_block[2]
        && node[1] == feet_block[1] + 1;

    // Break any blocks occupying the next column (feet/head), unless this is a parkour jump
    // whose gap was already verified clear.
    if !is_parkour {
        let top = node[1].max(feet_block[1]) + 1;
        let mut blocker: Option<Pos> = None;
        let mut unbreakable = false;
        {
            let mut w = World::new(host, level);
            for yy in node[1]..=top {
                let c = [node[0], yy, node[2]];
                if !w.space_free_cell(c) {
                    if w.break_cost(c).is_some() {
                        if blocker.is_none() {
                            blocker = Some(c);
                        }
                    } else {
                        unbreakable = true;
                        break;
                    }
                }
            }
        }
        if unbreakable {
            return fail_path(host, st, "Path is blocked by an unbreakable block.");
        }
        if let Some(bp) = blocker {
            release_attack(host, st);
            st.break_target = Some(bp);
            st.break_ticks = 0;
            st.place_wait = 0;
            st.input = Some(InputCmd::hold());
            return DriveResult::Moving;
        }
    }

    if is_pillar {
        return drive_pillar(host, st, level, player, pos, feet_block, on_ground);
    }
    if is_parkour {
        return drive_parkour(host, st, player, pos, node, on_ground);
    }

    // Same-level step onto a cell with no floor: bridge by placing a block under the target,
    // clicking the side face of the block under the current feet.
    if node[1] == feet_block[1] {
        let need_floor = {
            let mut w = World::new(host, level);
            !w.has_floor(node)
        };
        if need_floor {
            let support = [node[0], node[1] - 1, node[2]];
            let click = [feet_block[0], feet_block[1] - 1, feet_block[2]];
            if st.place_target != Some(support) {
                st.place_target = Some(support);
                st.place_attempts = 0;
                st.place_wait = 0;
            }
            if st.place_wait > 0 {
                st.place_wait -= 1;
                st.input = Some(InputCmd::hold());
                return DriveResult::Moving;
            }
            let click_solid = {
                let mut w = World::new(host, level);
                !w.space_free_cell(click)
            };
            if !click_solid {
                return fail_path(host, st, "No support block to bridge from.");
            }
            let Some(face) = face_between(click, support) else {
                return fail_path(host, st, "Cannot bridge diagonally without support.");
            };
            let Some(slot) = find_place_slot(host) else {
                return fail_path(host, st, "No full block in hotbar for bridging.");
            };
            if st.place_attempts >= 4 {
                return fail_path(host, st, "Could not place the bridge block.");
            }
            select_place_slot(host, slot);
            let eye = eye_of(host, player, pos);
            look_at(host, eye, face_center(click, face));
            let _ = host.send_use_item_on(click, face, false);
            st.place_click = Some((click, face));
            st.place_wait = 5;
            st.place_attempts += 1;
            st.input = Some(InputCmd::hold());
            return DriveResult::Moving;
        }
        st.place_target = None;
        st.place_click = None;
        st.place_wait = 0;
        st.place_attempts = 0;
    }

    let target_aim = [node[0] as f64 + 0.5, node[1] as f64 + 0.8, node[2] as f64 + 0.5];
    let eye = eye_of(host, player, pos);
    look_at(host, eye, target_aim);

    // Jump when the next node is one block higher; also nudge with jumps when wedged.
    let need_jump = (node[1] > feet_block[1] && on_ground) || (st.force_jump_ticks > 0 && on_ground);
    st.input = Some(InputCmd::walk(need_jump));

    // Stuck handling.
    let moved = match st.last_pos {
        Some(prev) => dist3(prev, pos),
        None => 1.0,
    };
    if moved < 0.02 {
        st.stuck_ticks += 1;
    } else {
        st.stuck_ticks = 0;
    }
    st.last_pos = Some(pos);

    if st.stuck_ticks == 20 {
        st.force_jump_ticks = 6;
    }
    if st.stuck_ticks > 110 {
        st.stuck_ticks = 0;
        st.repaths += 1;
        if st.repaths <= 2 {
            if let Some(goal) = st.goal.clone() {
                say(host, "Stuck, repathing.");
                st.input = None;
                if plan_path(host, st, &goal, false) {
                    return DriveResult::Moving;
                }
            }
            say(host, "Path stuck, cancelled.");
            st.path.clear();
            st.path_idx = 0;
            st.input = None;
            return DriveResult::Failed;
        }
        say(host, "Path stuck, cancelled.");
        st.path.clear();
        st.path_idx = 0;
        st.input = None;
        return DriveResult::Failed;
    }
    DriveResult::Moving
}

fn tick_custom(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
) {
    let Some(goal) = st.goal.clone() else {
        st.input = None;
        st.mode = Mode::Idle;
        return;
    };
    let feet_block = pos_from_feet(pos);
    let on_ground = host.local_is_on_ground();
    let swimming = host.local_is_swimming();

    if st.path.is_empty() && !goal.is_in_goal(feet_block) {
        if !plan_path(host, st, &goal, true) {
            st.mode = Mode::Idle;
            st.input = None;
            return;
        }
    }

    match drive_path(host, st, level, player, pos, feet_block, on_ground, swimming) {
        DriveResult::Moving => {}
        DriveResult::Arrived => {
            st.input = None;
            if goal.is_in_goal(feet_block) {
                say(host, "Reached goal.");
            } else {
                say(host, "Path ended before the goal was reached.");
            }
            st.mode = Mode::Idle;
            st.path.clear();
            st.path_idx = 0;
        }
        DriveResult::Failed => {
            st.mode = Mode::Idle;
            st.input = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Mining process (#mine)
// ---------------------------------------------------------------------------

fn find_next_mine_target(host: &mut dyn ClientHost, st: &mut State) -> bool {
    let Some((_level, _player, _pos, feet)) = local_feet(host) else {
        return false;
    };
    for _attempt in 0..4 {
        let candidate: Option<Pos> = {
            let Some((level, ..)) = local_feet(host) else {
                return false;
            };
            let can_place = find_place_slot(host).is_some();
            let mut world = World::new(host, level);
            world.allow_place = can_place;
            let mut budget = 450_000usize;
            world
                .find_block(
                    feet,
                    &st.mine_targets,
                    40,
                    24,
                    &st.mine_blacklist,
                    &mut budget,
                )
                .map(|(p, _)| p)
        };
        let Some(target) = candidate else {
            say(host, "No blocks found nearby.");
            return false;
        };
        let goal = Goal::near(target, 1.65);
        if plan_path(host, st, &goal, false) {
            st.goal = Some(goal);
            st.mine_target = Some(target);
            st.mining_ticks = 0;
            return true;
        }
        st.mine_blacklist.insert(target);
    }
    say(host, "No reachable matching block found.");
    false
}

fn block_still_matches(host: &dyn ClientHost, level: LevelRef, target: Pos, names: &[String]) -> bool {
    let mut world = World::new(host, level);
    match world.name_at(target) {
        Some(name) => world::matches_target(&name, names),
        None => false,
    }
}

fn tick_mine(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
) {
    let feet_block = pos_from_feet(pos);
    let on_ground = host.local_is_on_ground();
    let swimming = host.local_is_swimming();

    // Replenish the target when needed.
    if st.mine_target.is_none() {
        release_attack(host, st);
        st.path.clear();
        st.path_idx = 0;
        if !find_next_mine_target(host, st) {
            st.mode = Mode::Idle;
            st.input = None;
            return;
        }
        return;
    }

    let target = st.mine_target.unwrap();

    if !block_still_matches(host, level, target, &st.mine_targets) {
        // The block was broken (or replaced): count it and pick the next one.
        release_attack(host, st);
        st.mine_done += 1;
        st.mine_target = None;
        st.mining_ticks = 0;
        st.path.clear();
        st.path_idx = 0;
        st.input = None;
        if st.mine_quota > 0 && st.mine_done >= st.mine_quota {
            say(
                host,
                format!("Mining finished: {} block(s) mined.", st.mine_done),
            );
            st.mode = Mode::Idle;
            st.goal = None;
            st.mine_blacklist.clear();
            return;
        }
        if !find_next_mine_target(host, st) {
            st.mode = Mode::Idle;
            st.goal = None;
        }
        return;
    }

    let eye = eye_of(host, player, pos);
    let target_center = center(target);
    let distance = dist3(eye, target_center);
    if st.attack_held {
        if distance > 5.0 {
            release_attack(host, st);
            st.input = None;
        } else {
            look_at(host, eye, target_center);
            st.input = Some(InputCmd::hold());
            st.mining_ticks += 1;
            if st.mining_ticks > 600 {
                // Something is preventing the block from breaking (e.g. hidden or unbreakable).
                release_attack(host, st);
                st.mine_blacklist.insert(target);
                st.mine_target = None;
                st.path.clear();
                st.path_idx = 0;
                st.input = None;
            }
            return;
        }
    }

    if distance <= 4.2 {
        // In reach and exposed: stop walking, look at the block, hold attack.
        st.path.clear();
        st.path_idx = 0;
        st.input = Some(InputCmd::hold());
        look_at(host, eye, target_center);
        if host.set_mapping_down("key.attack", true).is_ok() {
            st.attack_held = true;
            st.mining_ticks = 0;
        }
        return;
    }

    // Otherwise keep walking along the path planned to the target's neighbourhood.
    if st.path.is_empty() || st.path_idx >= st.path.len() {
        let goal = Goal::near(target, 1.65);
        if !plan_path(host, st, &goal, false) {
            say(host, "No path to target block.");
            st.mine_blacklist.insert(target);
            st.mine_target = None;
            st.goal = None;
            st.mode = Mode::Idle;
            st.input = None;
            return;
        }
    }
    match drive_path(host, st, level, player, pos, feet_block, on_ground, swimming) {
        DriveResult::Moving => {}
        DriveResult::Arrived => {
            st.input = None;
            // The next tick checks reach and starts mining; if we are still too far, retry planning.
            if dist3(eye_of(host, player, pos), target_center) > 4.2 {
                st.path.clear();
                st.path_idx = 0;
            }
        }
        DriveResult::Failed => {
            st.mine_blacklist.insert(target);
            st.mine_target = None;
            st.goal = None;
            st.mode = Mode::Idle;
            st.input = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Follow process (#follow)
// ---------------------------------------------------------------------------

fn follow_find_target(
    host: &dyn ClientHost,
    level: LevelRef,
    origin: [f64; 3],
    name: &str,
) -> Option<EntityRef> {
    player_by_name(host, level, origin, name)
}

fn tick_follow(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
) {
    let feet_block = pos_from_feet(pos);
    let on_ground = host.local_is_on_ground();
    let swimming = host.local_is_swimming();

    let check_now = st.follow_last_check == 0
        || st.tick.saturating_sub(st.follow_last_check) >= 10;

    if check_now {
        st.follow_last_check = st.tick;
        let Some(target) = follow_find_target(host, level, pos, &st.follow_name) else {
            say(
                host,
                format!("No player found to follow: {}", st.follow_name),
            );
            cancel_all(host, st);
            return;
        };
        let Some(tpos) = target.position(host) else {
            return;
        };
        let tfeet = pos_from_feet(tpos);
        let close = dist3(
            [feet_block[0] as f64, feet_block[1] as f64, feet_block[2] as f64],
            [tfeet[0] as f64, tfeet[1] as f64, tfeet[2] as f64],
        ) <= 2.0;

        let moved = st
            .follow_target_pos
            .map(|old| dist3(center(old), center(tfeet)) > 2.0)
            .unwrap_or(true);
        let need_plan = !close && (st.path.is_empty() || moved);
        if close {
            st.path.clear();
            st.path_idx = 0;
            st.input = None;
            st.follow_target_pos = Some(tfeet);
            st.follow_no_path_ticks = 0;
            return;
        }
        if need_plan {
            let goal = Goal::near(tfeet, 1.8);
            if plan_path(host, st, &goal, false) {
                st.goal = Some(goal);
                st.follow_target_pos = Some(tfeet);
                st.follow_no_path_ticks = 0;
                st.path_idx = if st.path.len() > 1 { 1 } else { 0 };
            } else {
                st.follow_target_pos = Some(tfeet);
                st.follow_no_path_ticks += 1;
                if st.follow_no_path_ticks == 1 || st.follow_no_path_ticks % 20 == 0 {
                    say(host, "No path to followed player.");
                }
                st.input = None;
                return;
            }
        }
    }

    match drive_path(host, st, level, player, pos, feet_block, on_ground, swimming) {
        DriveResult::Moving => {}
        DriveResult::Arrived => {
            st.input = None;
            st.path.clear();
            st.path_idx = 0;
            st.follow_last_check = 0;
        }
        DriveResult::Failed => {
            st.input = None;
        }
    }
}

// ---------------------------------------------------------------------------
// Command parsing
// ---------------------------------------------------------------------------

fn starts_with_known_command(msg: &str) -> bool {
    let Some(first) = msg.split_whitespace().next() else {
        return false;
    };
    matches!(
        first.to_ascii_lowercase().as_str(),
        "goto"
            | "mine"
            | "follow"
            | "path"
            | "stop"
            | "cancel"
            | "c"
            | "pause"
            | "p"
            | "paws"
            | "resume"
            | "r"
            | "unpause"
            | "unpaws"
            | "paused"
            | "goal"
            | "thisway"
            | "come"
            | "surface"
            | "top"
            | "help"
            | "version"
    )
}

fn parse_num_scaled(s: &str) -> Option<f64> {
    let lower = s.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return None;
    }
    let (body, mult) = if let Some(b) = lower.strip_suffix('k') {
        (b, 1000.0)
    } else if let Some(b) = lower.strip_suffix('m') {
        (b, 1_000_000.0)
    } else {
        (lower.as_str(), 1.0)
    };
    body.parse::<f64>().ok().map(|v| v * mult)
}

fn parse_coord(s: &str, base: i32) -> Option<i32> {
    let t = s.trim();
    if let Some(rest) = t.strip_prefix('~') {
        let off = if rest.is_empty() {
            0.0
        } else {
            parse_num_scaled(rest)?
        };
        Some(base + off.floor() as i32)
    } else {
        Some(parse_num_scaled(t)?.floor() as i32)
    }
}

fn parse_relative_goal(args: &[&str], feet: Pos) -> Option<Goal> {
    match args.len() {
        1 => {
            let y = parse_coord(args[0], feet[1])?;
            Some(Goal::y_level(y))
        }
        2 => {
            let x = parse_coord(args[0], feet[0])?;
            let z = parse_coord(args[1], feet[2])?;
            Some(Goal::xz(x, z))
        }
        3 => {
            let x = parse_coord(args[0], feet[0])?;
            let y = parse_coord(args[1], feet[1])?;
            let z = parse_coord(args[2], feet[2])?;
            Some(Goal::block([x, y, z]))
        }
        _ => None,
    }
}

fn run_command(host: &mut dyn ClientHost, st: &mut State, raw: &str) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        print_help(host);
        return;
    }
    say(host, format!("> {trimmed}"));

    let parts: Vec<&str> = trimmed.split_whitespace().collect();
    let cmd = parts[0].to_ascii_lowercase();
    let args = &parts[1..];

    match cmd.as_str() {
        "goto" => cmd_goto(host, st, args),
        "mine" => cmd_mine(host, st, args),
        "follow" => cmd_follow(host, st, args),
        "path" => cmd_path(host, st),
        "cancel" | "stop" | "c" => {
            cancel_all(host, st);
            say(host, "ok canceled");
        }
        "pause" | "p" | "paws" => {
            if st.paused {
                say(host, "Already paused");
            } else {
                st.paused = true;
                st.input = None;
                release_attack(host, st);
                say(host, "Paused");
            }
        }
        "resume" | "r" | "unpause" | "unpaws" => {
            if !st.paused {
                say(host, "Not paused");
            } else {
                st.paused = false;
                say(host, "Resumed");
            }
        }
        "paused" => {
            say(
                host,
                format!("Baritone is {}paused", if st.paused { "" } else { "not " }),
            );
        }
        "goal" => cmd_goal(host, st, args),
        "thisway" => cmd_thisway(host, st, args),
        "come" => cmd_come(host, st),
        "surface" | "top" => cmd_surface(host, st),
        "version" => say(host, format!("Baritone {VERSION}")),
        "help" | "?" => print_help(host),
        other => say(host, format!("Unknown command: {other}")),
    }
}

fn cmd_goto(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let Some((_level, _player, _pos, feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    if args.is_empty() || args.len() > 3 {
        say(host, "usage: goto <x> <y> <z> | goto <x> <z> | goto <y> | goto <block>");
        return;
    }
    if args.len() == 1 && parse_relative_goal(args, feet).is_none() {
        goto_block(host, st, args[0]);
        return;
    }
    let Some(goal) = parse_relative_goal(args, feet) else {
        say(host, "Invalid coordinates.");
        return;
    };
    say(host, format!("Going to: {}", goal.describe()));
    start_custom_goal(host, st, goal);
}

fn goto_block(host: &mut dyn ClientHost, st: &mut State, block: &str) {
    let Some((_level, _player, _pos, feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    let targets = vec![block.to_string()];
    let mut blacklist: HashSet<Pos> = HashSet::new();
    for _attempt in 0..4 {
        let candidate = {
            let Some((level, ..)) = local_feet(host) else {
                return;
            };
            let can_place = find_place_slot(host).is_some();
            let mut world = World::new(host, level);
            world.allow_place = can_place;
            let mut budget = 1_250_000usize;
            world
                .find_block(feet, &targets, 64, 32, &blacklist, &mut budget)
                .map(|(p, _)| p)
        };
        let Some(target) = candidate else {
            say(host, format!("No block found: {block}"));
            return;
        };
        let goal = Goal::near(target, 2.4);
        say(
            host,
            format!(
                "Found {block} at {} {} {}; going to: {}",
                target[0],
                target[1],
                target[2],
                goal.describe()
            ),
        );
        st.mode = Mode::Custom;
        st.goal = Some(goal.clone());
        st.path.clear();
        st.path_idx = 0;
        st.mine_target = None;
        st.follow_name.clear();
        if plan_path(host, st, &goal, false) {
            return;
        }
        blacklist.insert(target);
    }
    st.mode = Mode::Idle;
    st.goal = None;
    say(host, format!("No reachable block found: {block}"));
}

fn cmd_path(host: &mut dyn ClientHost, st: &mut State) {
    let Some(goal) = st.goal.clone() else {
        say(host, "No goal set");
        return;
    };
    release_attack(host, st);
    clear_exec_fields(st);
    st.mode = Mode::Custom;
    st.mine_target = None;
    st.follow_name.clear();
    st.path.clear();
    st.path_idx = 0;
    if plan_path(host, st, &goal, true) {
        say(host, "Now pathing");
    } else {
        st.mode = Mode::Idle;
    }
}

fn cmd_goal(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    if !args.is_empty()
        && matches!(
            args[0].to_ascii_lowercase().as_str(),
            "reset" | "clear" | "none"
        )
    {
        if st.goal.take().is_some() {
            say(host, "Cleared goal");
        } else {
            say(host, "There was no goal to clear");
        }
        return;
    }
    let Some((_level, _player, _pos, feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    let Some(goal) = parse_relative_goal(args, feet) else {
        say(host, "usage: goal [reset|clear|none] | goal <y> | goal <x> <z> | goal <x> <y> <z>");
        return;
    };
    say(host, format!("Goal: {}", goal.describe()));
    st.goal = Some(goal);
}

fn cmd_thisway(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    if args.len() != 1 {
        say(host, "usage: thisway <distance>");
        return;
    }
    let Some(distance) = parse_num_scaled(args[0]) else {
        say(host, "Invalid distance.");
        return;
    };
    let Some((_level, _player, _pos, feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    let yaw = host
        .local_rotation()
        .map(|r| r[0])
        .unwrap_or_else(|| {
            host.local_player()
                .and_then(|p| p.entity().rotation(host))
                .map(|r| r[0])
                .unwrap_or(0.0)
        });
    let goal = goal_from_direction(feet_pos(feet), yaw, distance);
    say(host, format!("Goal: {}", goal.describe()));
    st.goal = Some(goal);
}

fn cmd_come(host: &mut dyn ClientHost, st: &mut State) {
    let target = host
        .camera_entity()
        .and_then(|e| e.block_position(host))
        .or_else(|| local_feet(host).map(|(.., feet)| feet));
    let Some(target) = target else {
        say(host, "No camera position available.");
        return;
    };
    let goal = Goal::block(target);
    say(host, "Coming");
    start_custom_goal(host, st, goal);
}

fn cmd_surface(host: &mut dyn ClientHost, st: &mut State) {
    let Some((level, _player, _pos, feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    let mut world = World::new(host, level);
    let mut found: Option<Pos> = None;
    // Search upward for the highest standable open cell within 128 blocks above the player.
    for dy in 1..=128 {
        let candidate = [feet[0], feet[1] + dy, feet[2]];
        if world.can_stand(candidate) && world.space_free_cell([candidate[0], candidate[1] + 1, candidate[2]]) {
            found = Some(candidate);
        }
    }
    match found {
        Some(pos) => {
            let goal = Goal::block(pos);
            say(host, format!("Going to: {}", goal.describe()));
            start_custom_goal(host, st, goal);
        }
        None => say(host, "No higher location found"),
    }
}

fn cmd_mine(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    if args.is_empty() {
        say(host, "usage: mine [count] <blocks...>");
        return;
    }
    let mut quota = 0u32;
    let mut idx = 0usize;
    if let Ok(n) = args[0].parse::<u32>() {
        quota = n;
        idx = 1;
    }
    if idx >= args.len() {
        say(host, "usage: mine [count] <blocks...>");
        return;
    }
    let targets: Vec<String> = args[idx..]
        .iter()
        .map(|s| s.to_ascii_lowercase())
        .collect();

    release_attack(host, st);
    clear_exec_fields(st);
    st.mode = Mode::Mine;
    st.goal = None;
    st.path.clear();
    st.path_idx = 0;
    st.input = None;
    st.mine_targets = targets;
    st.mine_quota = quota;
    st.mine_done = 0;
    st.mine_target = None;
    st.mine_blacklist.clear();
    st.follow_name.clear();
    st.mining_ticks = 0;
    st.stuck_ticks = 0;
    st.repaths = 0;

    say(
        host,
        format!("Mining {}", st.mine_targets.join(", ")),
    );
    if !find_next_mine_target(host, st) {
        st.mode = Mode::Idle;
        st.goal = None;
    }
}

fn cmd_follow(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let Some(name) = args.first() else {
        say(host, "usage: follow <player>");
        return;
    };
    let Some((level, _player, pos, _feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    if follow_find_target(host, level, pos, name).is_none() {
        say(host, format!("No player found: {name}"));
        return;
    }
    release_attack(host, st);
    clear_exec_fields(st);
    st.mode = Mode::Follow;
    st.goal = None;
    st.path.clear();
    st.path_idx = 0;
    st.input = None;
    st.mine_target = None;
    st.follow_name = name.to_string();
    st.follow_target_pos = None;
    st.follow_last_check = 0;
    st.follow_no_path_ticks = 0;
    st.stuck_ticks = 0;
    st.repaths = 0;
    say(host, format!("Following {name}"));
}

fn print_help(host: &mut dyn ClientHost) {
    let lines = [
        "goto <x> <y> <z> | goto <x> <z> | goto <y> | goto <block> - Go to a coordinate or block",
        "mine [count] <blocks...> - Mine matching blocks nearby",
        "follow <player> - Follow a player",
        "path - Start heading towards the current goal",
        "stop | cancel - Stop everything",
        "pause | resume | paused - Pause/resume pathing",
        "goal [reset|clear] | goal <y> | goal <x> <z> | goal <x> <y> <z> - Set/clear a goal",
        "thisway <distance> - Travel in your current direction",
        "come - Head towards the camera position",
        "surface | top - Climb to the surface",
        "version - Show version",
        "Prefix commands with # (or @ to force).",
    ];
    for line in lines {
        say(host, line);
    }
}