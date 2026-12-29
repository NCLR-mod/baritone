//! Baritone port for Horizon / NCLR.
//!
//! Ported from cabaletta/baritone (LGPL-3.0-or-later). The original is a client-side Minecraft
//! pathfinder and automation mod. This port keeps Baritone's chat control (`#goto`, `#mine`,
//! `#follow`, `#path`, `#stop`, `#pause`/`#resume`, `#goal`, `#thisway`, `#come`, `#surface`),
//! its goals and A*-style movement costs, and drives the local player through Horizon's client
//! movement input / rotation hooks.

use mod_api::{
    ClientChatEvent, ClientHost, ClientTickPreEvent, Config, ConfigKind, ConfigLoadingEvent,
    ConfigReloadingEvent, EntityRef, Flow, HostBlockStates, HostSide, Hooks,
    KeyConflictContext, KeyRegistration, LevelRef, MovementInputEvent, PlayerRef, Registrar,
    RegistrationContext, RenderGuiPostEvent, RenderLevelStageEvent, RegisterConfigsEvent,
    ScreenMouseButtonPressedPreEvent, ScreenRenderPostEvent, Text,
};
use std::collections::HashSet;
use std::sync::Mutex;

mod automation;
mod inventory;
mod path;
mod physics;
mod processes;
mod render;
mod settings;
mod waypoints;
mod world;

use processes::{Proc, ProcessStack};
use waypoints::WaypointKind;

use path::{
    feet_pos, find_path, goal_from_direction, pos_from_feet, Goal, PathResult,
};
use world::{center, dist3, Pos, World};

const CHAT_PREFIX: &str = "[Baritone]";
const VERSION: &str = "1.13.1+horizon.4";
const KEY_MOD_ID: &str = "baritone";
const SCREEN_ID: &str = "baritone";

#[derive(Default)]
pub struct Baritone {
    state: Mutex<State>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Idle,
    Custom,
    Mine,
    Follow,
}

impl Mode {
    fn label(&self) -> &'static str {
        match self {
            Mode::Idle => "Idle",
            Mode::Custom => "Custom",
            Mode::Mine => "Mine",
            Mode::Follow => "Follow",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct InputCmd {
    forward: f32,
    jump: bool,
    sneak: bool,
    sprint: bool,
}

impl InputCmd {
    pub(crate) fn hold() -> Self {
        Self {
            forward: 0.0,
            jump: false,
            sneak: false,
            sprint: false,
        }
    }

    pub(crate) fn walk(jump: bool) -> Self {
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

    // --- Baritone parity additions ---
    procs: ProcessStack,
    chunk_cache: world::ChunkCache,
    dimension: String,
    settings_page: usize,
    player_pos: Option<[f64; 3]>,
    trail: Vec<[f64; 3]>,
    trail_last: Option<[f64; 3]>,
    distance_travelled: f64,
    speed_bps: f64,
    speed_window: u64,
    speed_samples: [f64; 2],
    speed_last_time: Option<(u64, [f64; 3])>,
    // Selection corners for #sel / #build
    sel_a: Option<Pos>,
    sel_b: Option<Pos>,
    // Auto-collected / protect chests
    protect_chests: Vec<Pos>,
    protect_radius: i32,
    // Fall / physics tracking
    fall_start_y: Option<f64>,
    mlg_cooldown: u32,
    last_water_bucket_use: bool,
    // Elytra / build state helpers (persist across ticks)
    elytra_jump_ticks: u32,
    build_wait: u32,
    last_debug: String,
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
            procs: ProcessStack::default(),
            chunk_cache: world::ChunkCache::default(),
            dimension: "minecraft:overworld".to_string(),
            settings_page: 0,
            player_pos: None,
            trail: Vec::new(),
            trail_last: None,
            distance_travelled: 0.0,
            speed_bps: 0.0,
            speed_window: 0,
            speed_samples: [0.0, 0.0],
            speed_last_time: None,
            sel_a: None,
            sel_b: None,
            protect_chests: Vec::new(),
            protect_radius: 8,
            fall_start_y: None,
            mlg_cooldown: 0,
            last_water_bucket_use: false,
            elytra_jump_ticks: 0,
            build_wait: 0,
            last_debug: String::new(),
        }
    }
}

impl State {
    fn display_speed_bps(&self) -> f64 {
        self.speed_bps
    }
}

#[mod_api::horizon_mod]
impl Hooks for Baritone {
    fn register(&self, registrar: &mut dyn Registrar, _cx: &RegistrationContext) {
        for (id, key, label) in [
            ("path", "key.keyboard.g", "Toggle path rendering"),
            ("pause", "key.keyboard.p", "Pause / resume Baritone"),
            ("stop", "key.keyboard.k", "Cancel all Baritone processes"),
            ("settings", "key.keyboard.o", "Open Baritone settings"),
            ("monitor", "key.keyboard.m", "Toggle HUD monitor"),
            ("waypoint", "key.keyboard.b", "Create waypoint here"),
            ("home", "key.keyboard.h", "Set home here"),
            ("inventory", "key.keyboard.n", "Dump inventory into open container"),
        ] {
            registrar.register_key_mapping(
                KeyRegistration::new(id, key)
                    .label(label)
                    .category("key.categories.movement")
                    .context(KeyConflictContext::InGame),
            );
        }
    }

    fn register_configs(&self, _host: HostSide, event: &mut RegisterConfigsEvent<'_>) {
        event.configs.push(Config::new(
            settings::CONFIG_MOD_ID,
            ConfigKind::Common,
            settings::DEFAULT_TEXT,
        ));
    }

    fn config_loading(&self, _host: HostSide, event: &mut ConfigLoadingEvent<'_>) {
        if event.config.mod_id == settings::CONFIG_MOD_ID {
            settings::apply_text(&event.config.text);
        }
    }

    fn config_reloading(&self, host: HostSide, event: &mut ConfigReloadingEvent<'_>) {
        let config = event.config.clone();
        let mut loading = ConfigLoadingEvent { config: &config };
        self.config_loading(host, &mut loading);
    }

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
        if st.mlg_cooldown > 0 {
            st.mlg_cooldown -= 1;
        }

        // Registered hotkeys (Baritone's keybindings).
        if host.consume_click(KEY_MOD_ID, "stop") {
            cancel_all(host, &mut st);
            say(host, "Cancelled.");
        }
        if host.consume_click(KEY_MOD_ID, "pause") {
            st.paused = !st.paused;
            say(host, if st.paused { "Paused." } else { "Resumed." });
        }
        if host.consume_click(KEY_MOD_ID, "path") {
            let cur = settings::get().render_path;
            settings::update(|s| s.render_path = !cur);
            say(host, format!("render_path: {}", !cur));
        }
        if host.consume_click(KEY_MOD_ID, "monitor") {
            let cur = settings::get().hud_monitor;
            settings::update(|s| s.hud_monitor = !cur);
            say(host, format!("hud_monitor: {}", !cur));
        }
        if host.consume_click(KEY_MOD_ID, "settings") {
            let _ = host.mod_screen_open(SCREEN_ID);
        }
        if host.consume_click(KEY_MOD_ID, "inventory") {
            if host.screen_menu().is_some() {
                st.procs.push(Proc::Inventory { to_container: true, started: false });
            } else {
                say(host, "Open a container first to dump inventory into it.");
            }
        }
        if host.consume_click(KEY_MOD_ID, "waypoint") {
            if let Some(player) = host.local_player() {
                if let Some(pos) = player.entity().position(host) {
                    let name = format!("wp{}", waypoints::all(host).len() + 1);
                    waypoints::upsert(waypoints::Waypoint {
                        name: name.clone(),
                        pos,
                        kind: WaypointKind::User,
                    });
                    say(host, format!("Waypoint '{name}' created at {:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
                }
            }
        }
        if host.consume_click(KEY_MOD_ID, "home") {
            if let Some(player) = host.local_player() {
                if let Some(pos) = player.entity().position(host) {
                    waypoints::set_home(pos);
                    say(host, format!("Home set at {:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
                }
            }
        }
        if st.force_jump_ticks == 0 && host.is_down(KEY_MOD_ID, "path") {
            // handled on click above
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
            if !st.procs.is_empty() || st.mode != Mode::Idle {
                say(host, "Player is dead or spectator; stopping.");
                cancel_all(host, &mut st);
            }
            return;
        }

        // Stats / trail / speed tracking.
        st.player_pos = Some(pos);
        if let Some((t, p)) = st.speed_last_time {
            let dt = st.tick.saturating_sub(t).max(1) as f64;
            let d = dist3(p, pos);
            st.distance_travelled += d;
            st.speed_samples[0] += d;
            st.speed_samples[1] += dt;
            st.speed_window += 1;
            if st.speed_window >= 10 {
                st.speed_bps = (st.speed_samples[0] / st.speed_samples[1]) * 20.0;
                st.speed_samples = [0.0, 0.0];
                st.speed_window = 0;
            }
        }
        st.speed_last_time = Some((st.tick, pos));
        let snap = [pos[0].floor(), pos[1].floor(), pos[2].floor()];
        let last_block = st.trail_last.unwrap_or([-9999.0; 3]);
        if snap != last_block {
            st.trail_last = Some(snap);
            st.trail.push(snap);
            let max_len = settings::get().trail_len.max(4) as usize;
            if st.trail.len() > max_len {
                let drop = st.trail.len() - max_len;
                st.trail.drain(0..drop);
            }
        }

        // Auto junk dropping once every second.
        if st.tick % 20 == 0 {
            inventory::maybe_drop_junk(host);
            st.chunk_cache.maybe_trim();
        }

        // Fall protection state: track fall height and try water-bucket MLG.
        let env = physics::probe(host, level, pos);
        if env.on_ground || env.in_water || env.on_ladder {
            st.fall_start_y = None;
        } else {
            let start = st.fall_start_y.get_or_insert(pos[1]);
            if pos[1] > *start {
                *start = pos[1];
            }
            let drop = (*start - pos[1]) as i32;
            if st.mlg_cooldown == 0 && drop > 3 {
                if physics::try_water_mlg(host, level, pos, &env, drop) {
                    st.mlg_cooldown = 8;
                    st.last_water_bucket_use = true;
                }
            }
        }
        if st.last_water_bucket_use {
            st.last_water_bucket_use = false;
        } else {
            physics::release_use(host);
        }

        if st.paused {
            st.input = None;
            return;
        }

        drive_process(host, &mut st, level, player, pos);
    }

    fn render_level_stage(&self, host: &dyn ClientHost, event: &mut RenderLevelStageEvent<'_>) {
        let Ok(st) = self.state.try_lock() else { return };
        render::draw_world(host, &st, event.draw);
    }

    fn render_gui_post(&self, host: &dyn ClientHost, event: &mut RenderGuiPostEvent<'_>) {
        let Ok(st) = self.state.try_lock() else { return };
        render::draw_hud(host, &st, event.draw);
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        if host.mod_screen() != Some(SCREEN_ID) {
            return;
        }
        let page = self.state.lock().map(|s| s.settings_page).unwrap_or(0);
        render::draw_settings_screen(host, event.draw, event.screen, page);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        if host.mod_screen() != Some(SCREEN_ID) || event.button != 0 {
            return Flow::Continue;
        }
        // A minimal DrawContext is not available in the mouse hook; compute the layout from
        // the same constants the renderer uses (`render::click_settings_screen`).
        let mut page = self.state.lock().map(|s| s.settings_page).unwrap_or(0);
        if render::click_settings_screen_rect(event.screen, &mut page) {
            if let Ok(mut st) = self.state.lock() {
                st.settings_page = page;
            }
            Flow::Cancel
        } else {
            Flow::Continue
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

pub(crate) fn say(host: &mut dyn ClientHost, msg: impl AsRef<str>) {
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
    st.speed_last_time = None;
    if st.mode != Mode::Idle || !st.procs.is_empty() {
        st.mode = Mode::Idle;
        st.path.clear();
        st.path_idx = 0;
        st.mine_target = None;
        st.procs.clear();
    }
}

fn cancel_all(host: &mut dyn ClientHost, st: &mut State) {
    release_attack(host, st);
    let _ = host.set_mapping_down("key.use", false);
    let _ = host.set_mapping_down("key.jump", false);
    clear_exec_fields(st);
    st.procs.clear();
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
    st.mining_ticks = 0;
    st.trail_last = None;
}

pub(crate) fn local_feet(host: &dyn ClientHost) -> Option<(LevelRef, PlayerRef, [f64; 3], Pos)> {
    let level = host.client_session().client_level()?;
    let player = host.local_player()?;
    let pos = player.entity().position(host)?;
    Some((level, player, pos, pos_from_feet(pos)))
}

pub(crate) fn look_at(host: &mut dyn ClientHost, eye: [f64; 3], target: [f64; 3]) {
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

pub(crate) fn eye_of(host: &dyn ClientHost, player: PlayerRef, feet: [f64; 3]) -> [f64; 3] {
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
    let cfg = settings::get();
    let can_place = find_place_slot(host).is_some() && cfg.allow_place;
    let mut cache = std::mem::take(&mut st.chunk_cache);
    let result: Option<PathResult> = {
        let mut world = World::new_with_cache(host, level, Some(&mut cache));
        world.allow_place = can_place;
        world.avoid = cfg.avoid_blocks.iter().cloned().collect();
        find_path(
            &mut world,
            feet,
            goal,
            cfg.path_max_nodes.clamp(1_000, 400_000),
            cfg.path_timeout_ms.clamp(100, 10_000),
        )
    };
    st.chunk_cache = cache;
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

pub(crate) fn goal_label(goal: &Goal) -> &'static str {
    match goal {
        Goal::GetToBlock { .. } => "getToBlock",
        Goal::Inverted(_) => "inverted",
        _ => "goto",
    }
}

pub(crate) fn start_custom_goal(host: &mut dyn ClientHost, st: &mut State, goal: Goal) {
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
    let label = goal_label(&goal);
    let prev = st.procs.push(Proc::Goto { goal: goal.clone(), label });
    if let Some(k) = prev {
        if k != label {
            say(host, format!("Preempting {} with {}", k, label));
        }
    }
    if !plan_path(host, st, &goal, true) {
        // Remove the just-pushed failed process.
        st.procs.remove_kind(label);
        // Restore the previous top process (it will be re-activated next tick).
        st.mode = Mode::Idle;
        st.goal = None;
    }
}

/// Shared movement helper for automation processes: plan/keep a custom goal and drive one tick.
/// Returns true when the player arrived at the goal (the path driver reached it).
pub(crate) fn walk_to_goal(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
    goal: Goal,
) -> bool {
    let need_new = st.mode != Mode::Custom || st.goal.as_ref() != Some(&goal);
    if need_new {
        release_attack(host, st);
        clear_exec_fields(st);
        st.mode = Mode::Custom;
        st.goal = Some(goal.clone());
        st.path.clear();
        st.path_idx = 0;
        st.stuck_ticks = 0;
        st.repaths = 0;
        if !plan_path(host, st, &goal, false) {
            st.mode = Mode::Idle;
            return false;
        }
    }
    let before_empty = st.path.is_empty();
    tick_custom(host, st, level, player, pos);
    st.mode == Mode::Idle && (!before_empty || st.goal.as_ref() == Some(&goal))
}

/// Activate the current process on the stack and tick it once.
fn drive_process(
    host: &mut dyn ClientHost,
    st: &mut State,
    level: LevelRef,
    player: PlayerRef,
    pos: [f64; 3],
) {
    // Loop so that a completing process pops and the next (resumed) process can start
    // immediately in the same tick.
    for _ in 0..8 {
        let Some(proc) = st.procs.current().cloned() else {
            st.mode = Mode::Idle;
            st.input = None;
            return;
        };
        match proc {
            Proc::Goto { goal, label } => {
                let need_activate = st.mode != Mode::Custom || st.goal.as_ref() != Some(&goal);
                if need_activate {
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
                        st.procs.pop_top();
                        st.mode = Mode::Idle;
                        continue;
                    }
                    if label == "goto" {
                        say(host, "Now pathing");
                    }
                }
                tick_custom(host, st, level, player, pos);
                if st.mode == Mode::Idle {
                    st.procs.pop_top();
                    if !st.procs.is_empty() {
                        say(host, format!("Resuming {}", st.procs.current().map(|p| p.kind()).unwrap_or("")));
                    }
                }
                return;
            }
            Proc::Mine { targets, quota, done, .. } => {
                let need_activate = st.mode != Mode::Mine
                    || st.mine_targets != targets
                    || st.mine_quota != quota
                    || st.mine_done != done;
                if need_activate {
                    release_attack(host, st);
                    clear_exec_fields(st);
                    st.mode = Mode::Mine;
                    st.goal = None;
                    st.path.clear();
                    st.path_idx = 0;
                    st.input = None;
                    st.mine_targets = targets;
                    st.mine_quota = quota;
                    st.mine_done = done;
                    st.mine_target = None;
                    st.mine_blacklist.clear();
                    st.mining_ticks = 0;
                }
                tick_mine(host, st, level, player, pos);
                if st.mode == Mode::Idle {
                    st.procs.pop_top();
                    if !st.procs.is_empty() {
                        say(host, format!("Resuming {}", st.procs.current().map(|p| p.kind()).unwrap_or("")));
                    }
                }
                return;
            }
            Proc::Follow { name } => {
                let need_activate = st.mode != Mode::Follow || st.follow_name != name;
                if need_activate {
                    release_attack(host, st);
                    clear_exec_fields(st);
                    st.mode = Mode::Follow;
                    st.goal = None;
                    st.path.clear();
                    st.path_idx = 0;
                    st.input = None;
                    st.mine_target = None;
                    st.follow_name = name;
                    st.follow_target_pos = None;
                    st.follow_last_check = 0;
                    st.follow_no_path_ticks = 0;
                }
                tick_follow(host, st, level, player, pos);
                if st.mode == Mode::Idle {
                    st.procs.pop_top();
                }
                return;
            }
            other => {
                let (updated, done) = automation::tick(host, st, level, player, pos, other);
                if done {
                    st.procs.pop_top();
                    st.mode = Mode::Idle;
                    st.goal = None;
                    st.path.clear();
                    st.path_idx = 0;
                    st.input = None;
                    let _ = host.set_mapping_down("key.attack", false);
                    let _ = host.set_mapping_down("key.use", false);
                    let _ = host.set_mapping_down("key.jump", false);
                    if !st.procs.is_empty() {
                        say(host, format!("Resuming {}", st.procs.current().map(|p| p.kind()).unwrap_or("")));
                    }
                } else if let Some(top) = st.procs.entries.last_mut() {
                    top.proc = updated;
                }
                return;
            }
        }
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
pub(crate) fn find_place_slot(host: &dyn ClientHost) -> Option<u8> {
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

pub(crate) fn select_place_slot(host: &mut dyn ClientHost, slot: u8) {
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

pub(crate) fn drive_parkour(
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

pub(crate) fn drive_path(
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

pub(crate) fn tick_custom(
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
            let cfg = settings::get();
            let can_place = find_place_slot(host).is_some() && cfg.allow_place;
            let mut cache = std::mem::take(&mut st.chunk_cache);
            let found = {
                let mut world = World::new_with_cache(host, level, Some(&mut cache));
                world.allow_place = can_place;
                world.avoid = cfg.avoid_blocks.iter().cloned().collect();
                let mut budget = 450_000usize;
                let r = cfg.mine_radius.clamp(8, 128);
                world
                    .find_block(feet, &st.mine_targets, r, 24, &st.mine_blacklist, &mut budget)
                    .map(|(p, _)| p)
            };
            st.chunk_cache = cache;
            found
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
    world.block_matches(target, names)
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
            | "build"
            | "farm"
            | "elytra"
            | "explore"
            | "spiral"
            | "tunnel"
            | "invert"
            | "click"
            | "sel"
            | "waypoints"
            | "waypoint"
            | "home"
            | "gauge"
            | "proc"
            | "monitor"
            | "repack"
            | "reset"
            | "sprint"
            | "free"
            | "hold"
            | "inventory"
            | "getToBlock"
            | "gettoblock"
            | "blacklist"
            | "avoid"
            | "protection"
            | "settings"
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
        "getToBlock" | "gettoblock" => cmd_get_to_block(host, st, args),
        "invert" => cmd_invert(host, st, args),
        "build" => cmd_build(host, st, args),
        "farm" => cmd_farm(host, st, args),
        "elytra" => cmd_elytra(host, st, args),
        "explore" => cmd_explore(host, st, args, false),
        "spiral" => cmd_explore(host, st, args, true),
        "tunnel" => cmd_tunnel(host, st, args),
        "sel" => cmd_sel(host, st, args),
        "click" => cmd_click(host, st, args),
        "waypoints" | "waypoint" => cmd_waypoints(host, st, args),
        "home" => cmd_home(host, st, args),
        "gauge" => cmd_gauge(host, st),
        "proc" => cmd_proc(host, st, args),
        "monitor" => cmd_monitor(host, st, args),
        "repack" => automation::repack(host, st),
        "reset" => cmd_reset(host, st),
        "sprint" => cmd_sprint(host, st, args),
        "free" => say(host, "free: no forbidden-placement restrictions active."),
        "hold" => cmd_hold(host, st, args),
        "inventory" => cmd_inventory(host, st, args),
        "blacklist" | "avoid" => cmd_blacklist(host, st, args),
        "protection" => cmd_protection(host, st, args),
        "settings" => cmd_settings(host, st, args),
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
        st.procs.push(Proc::Goto { goal: goal.clone(), label: "goto" });
        if plan_path(host, st, &goal, false) {
            return;
        }
        st.procs.remove_kind("goto");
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
    let label = goal_label(&goal);
    st.procs.push(Proc::Goto { goal: goal.clone(), label });
    if plan_path(host, st, &goal, true) {
        say(host, "Now pathing");
    } else {
        st.procs.remove_kind(label);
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
    let prev = st.procs.push(Proc::Mine { targets: targets.clone(), blacklist: Vec::new(), quota, done: 0 });
    if let Some(k) = prev {
        if k != "mine" {
            say(host, format!("Preempting {k} with mine"));
        }
    }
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
        st.procs.remove_kind("mine");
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
    let prev = st.procs.push(Proc::Follow { name: name.to_string() });
    if let Some(k) = prev {
        if k != "follow" {
            say(host, format!("Preempting {k} with follow"));
        }
    }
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
        "getToBlock <block> - Go next to the nearest matching block",
        "invert [goal...] - Invert the current goal",
        "thisway <n> / explore / spiral - Explore outward in cardinal directions",
        "build | build list [count] <block> - Build from #sel corners or a block list",
        "farm [range] [waypoint] - Harvest mature crops, replant, bone meal and pick drops",
        "tunnel [len] [north|south|east|west|up|down] - Dig a tunnel",
        "elytra <seconds> [dx dz] - Glide with elytra + fireworks",
        "inventory [dump|take] - Shift-click items in the open container",
        "repack - Drop configured junk stacks",
        "sel [1|2|clear|<x> <y> <z>] - Set selection corners for build",
        "click <x> <y> <z> [use|attack] - Aim and click at a block",
        "waypoints [add|del|list|clear|goto] <name> - Manage waypoints",
        "home [set|go] - Set home or go to it",
        "gauge - Show pathing/speed statistics",
        "proc [list|current|cancel [kind]] - Manage the process stack",
        "monitor [on|off] - Toggle HUD monitor",
        "sprint [on|off] - Toggle sprint usage",
        "blacklist | avoid [add|del|list|clear] <block> - Avoid blocks while pathing",
        "protection [radius|add|clear|list] - Protect chest areas",
        "settings [key value | reset | list] - View or change settings",
        "hold <item...> - Hold listed items (inventory hint)",
        "reset - Restore default settings and stop",
        "version - Show version",
        "Prefix commands with # (or @ to force).",
    ];
    for line in lines {
        say(host, line);
    }
}

// ---------------------------------------------------------------------------
// Extended commands (Baritone parity)
// ---------------------------------------------------------------------------

fn cmd_get_to_block(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let Some(block) = args.first() else {
        say(host, "usage: getToBlock <block>");
        return;
    };
    let Some((_level, _player, _pos, feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    let targets = vec![block.to_string()];
    let can_place = find_place_slot(host).is_some();
    let candidate = {
        let Some((level, ..)) = local_feet(host) else { return };
        let mut world = World::new(host, level);
        world.allow_place = can_place;
        world.avoid = settings::get().avoid_blocks.iter().cloned().collect();
        let mut budget = 1_250_000usize;
        world.find_block(feet, &targets, 64, 32, &HashSet::new(), &mut budget).map(|(p, _)| p)
    };
    let Some(target) = candidate else {
        say(host, format!("No block found: {block}"));
        return;
    };
    let goal = Goal::get_to_block(target);
    say(host, format!("Going to: {}", goal.describe()));
    start_custom_goal(host, st, goal);
}

fn cmd_invert(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let Some((_level, _player, _pos, feet)) = local_feet(host) else {
        say(host, "No local player / client world.");
        return;
    };
    let inner = if !args.is_empty() {
        parse_relative_goal(args, feet)
    } else if let Some(top) = st.procs.current() {
        match top {
            Proc::Goto { goal, .. } => Some(goal.clone()),
            _ => st.goal.clone(),
        }
    } else {
        st.goal.clone()
    };
    let Some(inner) = inner else {
        say(host, "No goal to invert.");
        return;
    };
    let goal = Goal::Inverted(Box::new(inner));
    say(host, format!("Goal: {}", goal.describe()));
    start_custom_goal(host, st, goal);
}

fn cmd_sel(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    if args.first().map(|s| s.eq_ignore_ascii_case("clear")).unwrap_or(false) {
        st.sel_a = None;
        st.sel_b = None;
        say(host, "Selection cleared.");
        return;
    }
    let feet = match local_feet(host) {
        Some((.., f)) => f,
        None => { say(host, "No local player / client world."); return; }
    };
    let pos = if args.len() >= 3 {
        match (parse_coord(args[0], feet[0]), parse_coord(args[1], feet[1]), parse_coord(args[2], feet[2])) {
            (Some(x), Some(y), Some(z)) => [x, y, z],
            _ => { say(host, "Invalid coordinates."); return; }
        }
    } else {
        feet
    };
    let which = args.first().copied();
    if which == Some("2") || (which.is_none() && st.sel_a.is_some() && st.sel_b.is_none()) {
        st.sel_b = Some(pos);
        say(host, format!("Selection corner 2: {} {} {}", pos[0], pos[1], pos[2]));
    } else {
        st.sel_a = Some(pos);
        st.sel_b = None;
        say(host, format!("Selection corner 1: {} {} {}", pos[0], pos[1], pos[2]));
    }
}

fn cmd_click(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let Some((_player, pos)) = local_feet(host).map(|(_, p, pos, _)| (p, pos)) else {
        say(host, "No local player / client world.");
        return;
    };
    if args.len() < 3 {
        say(host, "usage: click <x> <y> <z> [use|attack]");
        return;
    }
    let feet = pos_from_feet(pos);
    let (Some(x), Some(y), Some(z)) = (parse_coord(args[0], feet[0]), parse_coord(args[1], feet[1]), parse_coord(args[2], feet[2])) else {
        say(host, "Invalid coordinates.");
        return;
    };
    let target = center([x, y, z]);
    look_at(host, [pos[0], pos[1] + 1.62, pos[2]], target);
    if args.get(3).map(|s| s.eq_ignore_ascii_case("attack")).unwrap_or(false) {
        let _ = host.click_mapping("key.attack");
        say(host, format!("Attacked block at {x} {y} {z}"));
    } else {
        let _ = host.click_mapping("key.use");
        say(host, format!("Used block at {x} {y} {z}"));
    }
    st.input = Some(InputCmd::hold());
}

fn cmd_waypoints(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let sub = args.first().map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "list".to_string());
    match sub.as_str() {
        "add" | "create" => {
            let Some(name) = args.get(1) else { say(host, "usage: waypoints add <name>"); return; };
            let Some((_l, _p, pos, _f)) = local_feet(host) else { say(host, "No world."); return; };
            waypoints::upsert(waypoints::Waypoint { name: name.to_string(), pos, kind: WaypointKind::User });
            say(host, format!("Waypoint '{name}' saved at {:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
        }
        "del" | "delete" | "remove" => {
            let Some(name) = args.get(1) else { say(host, "usage: waypoints del <name>"); return; };
            if waypoints::remove(name) { say(host, format!("Removed waypoint '{name}'")); }
            else { say(host, format!("No waypoint named '{name}'")); }
        }
        "clear" => { waypoints::clear(); say(host, "Waypoints cleared."); }
        "goto" | "go" => {
            let Some(name) = args.get(1) else { say(host, "usage: waypoints goto <name>"); return; };
            let Some(wp) = waypoints::find(host, name) else { say(host, format!("No waypoint named '{name}'")); return; };
            let goal = Goal::xz(wp.pos[0].floor() as i32, wp.pos[2].floor() as i32);
            say(host, format!("Going to waypoint '{name}': {}", goal.describe()));
            start_custom_goal(host, st, goal);
        }
        _ => {
            let all = waypoints::all(host);
            if all.is_empty() { say(host, "No waypoints."); }
            for wp in all {
                say(host, format!("{}: {:.1} {:.1} {:.1} ({:?})", wp.name, wp.pos[0], wp.pos[1], wp.pos[2], wp.kind));
            }
        }
    }
}

fn cmd_home(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let sub = args.first().map(|s| s.to_ascii_lowercase());
    match sub.as_deref() {
        None | Some("set") => {
            let Some((_l, _p, pos, _f)) = local_feet(host) else { say(host, "No world."); return; };
            waypoints::set_home(pos);
            say(host, format!("Home set at {:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]));
        }
        Some("go") | Some("goto") => {
            match waypoints::home(host) {
                Some(wp) => {
                    let goal = Goal::xz(wp.pos[0].floor() as i32, wp.pos[2].floor() as i32);
                    say(host, format!("Going home: {}", goal.describe()));
                    start_custom_goal(host, st, goal);
                }
                None => say(host, "No home set."),
            }
        }
        Some("list") => {
            match waypoints::home(host) {
                Some(wp) => say(host, format!("home: {:.1} {:.1} {:.1}", wp.pos[0], wp.pos[1], wp.pos[2])),
                None => say(host, "No home set."),
            }
        }
        other => say(host, format!("Unknown home subcommand: {}", other.unwrap_or(""))),
    }
}

fn cmd_gauge(host: &mut dyn ClientHost, st: &mut State) {
    let pos = st.player_pos.unwrap_or([0.0; 3]);
    say(host, format!("Gauge: ticks={} speed={:.2} m/s dist={:.1} m pos={:.1} {:.1} {:.1}",
        st.tick, st.speed_bps, st.distance_travelled, pos[0], pos[1], pos[2]));
    if !st.path.is_empty() {
        let rem = st.path.len().saturating_sub(st.path_idx);
        say(host, format!("Gauge: path nodes={} remaining={}", st.path.len(), rem));
    }
    say(host, format!("Gauge: trail={} repaths={} stuck_ticks={}", st.trail.len(), st.repaths, st.stuck_ticks));
}

fn cmd_proc(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let sub = args.first().map(|s| s.to_ascii_lowercase()).unwrap_or_else(|| "list".to_string());
    match sub.as_str() {
        "list" | "current" => {
            for line in st.procs.list_lines() { say(host, line); }
        }
        "cancel" => {
            if let Some(kind) = args.get(1) {
                if st.procs.remove_kind(kind) {
                    say(host, format!("Cancelled process '{kind}'"));
                    st.mode = Mode::Idle;
                } else {
                    say(host, format!("No process of kind '{kind}'"));
                }
            } else if let Some(p) = st.procs.pop_top() {
                say(host, format!("Cancelled top process '{}'", p.kind()));
                st.mode = Mode::Idle;
            } else {
                say(host, "No active process.");
            }
        }
        other => say(host, format!("usage: proc [list|cancel [kind]] ({other})")),
    }
}

fn cmd_monitor(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let cur = settings::get().hud_monitor;
    let new = match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("on") | Some("true") | Some("1") => true,
        Some("off") | Some("false") | Some("0") => false,
        _ => !cur,
    };
    settings::update(|s| s.hud_monitor = new);
    let _ = st;
    say(host, format!("monitor: {}", if new { "on" } else { "off" }));
}

fn cmd_reset(host: &mut dyn ClientHost, st: &mut State) {
    settings::apply_text(settings::DEFAULT_TEXT);
    cancel_all(host, st);
    say(host, "Settings reset to defaults; all processes cancelled.");
}

fn cmd_sprint(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let cur = settings::get().allow_sprint;
    let new = match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("on") | Some("true") | Some("1") => true,
        Some("off") | Some("false") | Some("0") => false,
        _ => !cur,
    };
    settings::update(|s| s.allow_sprint = new);
    let _ = st;
    say(host, format!("sprint: {}", if new { "on" } else { "off" }));
}

fn cmd_hold(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    if args.is_empty() {
        say(host, "usage: hold <item...>");
        return;
    }
    let found: Vec<String> = args.iter().filter_map(|a| {
        crate::inventory::find_hotbar_matching(host, &[a.to_string()]).map(|s| format!("{}@{}", a, s))
    }).collect();
    st.last_debug = found.join(",");
    if found.is_empty() { say(host, "None of those items are in the hotbar."); }
    else { say(host, format!("Hold: {}", found.join(", "))); }
}

fn cmd_inventory(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let to_container = !args.first().map(|s| s.eq_ignore_ascii_case("take") || s.eq_ignore_ascii_case("pull")).unwrap_or(false);
    if host.screen_menu().is_none() {
        say(host, "No open container. Open a chest/furnace first, or use #repack.");
        return;
    }
    st.procs.push(Proc::Inventory { to_container, started: false });
    say(host, if to_container { "Moving inventory into container..." } else { "Taking from container..." });
}

fn cmd_blacklist(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let _ = st;
    let sub = args.first().map(|s| s.to_ascii_lowercase());
    match sub.as_deref() {
        Some("list") | None => {
            let cur = settings::get().avoid_blocks;
            say(host, format!("Avoid blocks: {}", if cur.is_empty() { "(none)".to_string() } else { cur.join(", ") }));
        }
        Some("clear") => { settings::update(|s| s.avoid_blocks.clear()); say(host, "Avoid list cleared."); }
        Some("add") | Some("del") | Some("remove") => {
            let Some(block) = args.get(1) else { say(host, "usage: blacklist add|del <block>"); return; };
            let op = sub.unwrap();
            settings::update(|s| {
                if op == "add" {
                    if !s.avoid_blocks.iter().any(|b| b.eq_ignore_ascii_case(block)) {
                        s.avoid_blocks.push(block.to_string());
                    }
                } else {
                    s.avoid_blocks.retain(|b| !b.eq_ignore_ascii_case(block));
                }
            });
            say(host, format!("Avoid list updated: {block}"));
        }
        Some(block) => {
            settings::update(|s| {
                if !s.avoid_blocks.iter().any(|b| b.eq_ignore_ascii_case(block)) {
                    s.avoid_blocks.push(block.to_string());
                }
            });
            say(host, format!("Added {block} to avoid list."));
        }
    }
}

fn cmd_protection(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    match args.first().map(|s| s.to_ascii_lowercase()).as_deref() {
        None | Some("list") => {
            say(host, format!("Protection radius: {}, protected chests: {}", st.protect_radius, st.protect_chests.len()));
            for p in st.protect_chests.iter().take(20) {
                say(host, format!("  chest {} {} {}", p[0], p[1], p[2]));
            }
        }
        Some("clear") => { st.protect_chests.clear(); say(host, "Protected chests cleared."); }
        Some("add") => {
            if let Some((.., feet)) = local_feet(host) {
                st.protect_chests.push(feet);
                let r = st.protect_radius;
                say(host, format!("Protected area added at {} {} {} (radius {r}).", feet[0], feet[1], feet[2]));
            }
        }
        Some(s) => {
            if let Ok(r) = s.parse::<i32>() {
                st.protect_radius = r.clamp(0, 64);
                say(host, format!("Protection radius set to {}.", st.protect_radius));
            } else {
                say(host, "usage: protection [radius|add|clear|list]");
            }
        }
    }
}

fn cmd_settings(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    if args.is_empty() || args[0].eq_ignore_ascii_case("list") {
        for line in settings::describe(&settings::get()) {
            say(host, line);
        }
        say(host, "Open the interactive screen with #settings gui or the settings key.");
        return;
    }
    if args[0].eq_ignore_ascii_case("gui") || args[0].eq_ignore_ascii_case("screen") {
        st.settings_page = 0;
        let _ = host.mod_screen_open(SCREEN_ID);
        return;
    }
    if args[0].eq_ignore_ascii_case("reset") {
        settings::apply_text(settings::DEFAULT_TEXT);
        say(host, "Settings reset to defaults.");
        return;
    }
    let key = args[0].to_ascii_lowercase();
    if args.len() >= 2 {
        let value = args[1..].join(" ");
        if settings::set_key(&key, &value) {
            say(host, format!("{key} = {value}"));
        } else {
            say(host, format!("Unknown setting or invalid value: {key}"));
        }
    } else if settings::toggle_key(&key) {
        say(host, format!("{key} toggled"));
    } else {
        for line in settings::describe(&settings::get()) {
            if line.to_ascii_lowercase().starts_with(&key) {
                say(host, line);
            }
        }
    }
}

fn cmd_elytra(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let secs: f32 = args.first().and_then(|s| s.parse::<f32>().ok()).unwrap_or(10.0).clamp(1.0, 300.0);
    let (dx, dz) = if args.len() >= 3 {
        (args[1].parse::<f64>().unwrap_or(1.0), args[2].parse::<f64>().unwrap_or(0.0))
    } else {
        let yaw = host.local_rotation().map(|r| r[0]).unwrap_or(0.0) as f64;
        let rad = yaw.to_radians();
        ((rad + 90.0f64.to_radians()).sin(), -(rad + 90.0f64.to_radians()).cos())
    };
    let _ = dx; let _ = dz;
    st.procs.push(Proc::Elytra { dx, dz, remaining: (secs * 20.0) as u32, use_ticks: 0 });
    say(host, format!("Elytra: flying for {secs:.0}s (needs elytra equipped + firework rockets in hotbar)."));
}

fn cmd_farm(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let Some((.., feet)) = local_feet(host) else { say(host, "No local player / client world."); return; };
    let default_radius = settings::get().farm_radius;
    let mut range = default_radius;
    let mut center = feet;
    let mut idx = 0usize;
    if let Some(first) = args.first() {
        if let Ok(r) = first.parse::<i32>() {
            if r < 0 {
                say(host, "usage: farm [range] [waypoint] - range must be 0 or greater");
                return;
            }
            range = r;
            idx = 1;
        }
    }
    if let Some(name) = args.get(idx) {
        let Some(wp) = waypoints::find(host, name) else {
            say(host, format!("No waypoint named '{name}'"));
            return;
        };
        center = [wp.pos[0].floor() as i32, wp.pos[1].floor() as i32, wp.pos[2].floor() as i32];
    }
    st.procs.push(Proc::Farm {
        center,
        radius: range,
        tick_wait: 0,
        locations: Vec::new(),
        scanned_tick: 0,
        unreachable: Vec::new(),
        stuck_ticks: 0,
    });
    let shown = if range > 0 { range } else { default_radius };
    say(host, format!("Farming within {shown} blocks of {} {} {}.", center[0], center[1], center[2]));
}

fn cmd_explore(host: &mut dyn ClientHost, st: &mut State, _args: &[&str], spiral: bool) {
    let Some((.., feet)) = local_feet(host) else { say(host, "No local player / client world."); return; };
    st.procs.push(Proc::Explore { origin: feet, cardinal: 0, legs: 0, wait_ticks: 0 });
    say(host, format!("Exploring ({}) from {} {} {}.", if spiral { "spiral" } else { "cardinal" }, feet[0], feet[1], feet[2]));
}

fn cmd_tunnel(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    let len = args.first().and_then(|s| s.parse::<i32>().ok()).unwrap_or(64).clamp(1, 512);
    let dir = match args.get(1).map(|s| s.to_ascii_lowercase()).as_deref() {
        Some("down") => 0,
        Some("up") => 1,
        Some("north") | Some("-z") => 2,
        Some("south") | Some("+z") => 3,
        Some("west") | Some("-x") => 4,
        Some("east") | Some("+x") => 5,
        _ => {
            let yaw = host.local_rotation().map(|r| r[0]).unwrap_or(0.0) as f64;
            let rad = (yaw + 90.0).to_radians();
            let dx = rad.cos();
            let dz = rad.sin();
            if dx.abs() > dz.abs() { if dx > 0.0 { 5 } else { 4 } } else if dz > 0.0 { 3 } else { 2 }
        }
    };
    // Stop any movement so the player faces straight along the tunnel.
    st.procs.push(Proc::Tunnel { dir, len, done: 0, wait: 0 });
    say(host, format!("Tunneling {len} blocks (dir={dir})."));
}

fn cmd_build(host: &mut dyn ClientHost, st: &mut State, args: &[&str]) {
    if args.first().map(|s| s.eq_ignore_ascii_case("list")).unwrap_or(false) {
        // #build list [count] <block>: place a vertical/horizontal line of blocks starting at feet.
        let mut count = 16i32;
        let mut idx = 1usize;
        if let Some(n) = args.get(1).and_then(|s| s.parse::<i32>().ok()) {
            count = n.clamp(1, 512);
            idx = 2;
        }
        let _ = idx;
        let Some((level, _player, _pos, feet)) = local_feet(host) else { say(host, "No world."); return; };
        let mut positions = Vec::new();
        for i in 1..=count {
            let p = [feet[0] + 1, feet[1] + i, feet[2]];
            let mut w = World::new(host, level);
            if w.can_place_at(p) {
                positions.push(p);
            }
        }
        if positions.is_empty() { say(host, "Build list is empty."); return; }
        st.procs.push(Proc::Build { positions, idx: 0, place_wait: 0 });
        say(host, format!("Building {} block(s) (block list).", count));
        return;
    }
    let (Some(a), Some(b)) = (st.sel_a, st.sel_b) else {
        say(host, "No selection. Use #sel to set two corners, or #build list [count].");
        return;
    };
    let (x0, x1) = (a[0].min(b[0]), a[0].max(b[0]));
    let (y0, y1) = (a[1].min(b[1]), a[1].max(b[1]));
    let (z0, z1) = (a[2].min(b[2]), a[2].max(b[2]));
    let Some((level, _player, _pos, feet)) = local_feet(host) else { say(host, "No world."); return; };
    let mut positions = Vec::new();
    for y in y0..=y1 {
        for x in x0..=x1 {
            for z in z0..=z1 {
                if positions.len() >= 4096 { break; }
                let p = [x, y, z];
                let mut w = World::new(host, level);
                if w.can_place_at(p) {
                    positions.push(p);
                }
            }
        }
    }
    positions.sort_by_key(|p| (p[1], (p[0] - feet[0]).abs() + (p[2] - feet[2]).abs()));
    if positions.is_empty() {
        say(host, "Nothing to place in the selection.");
        return;
    }
    st.procs.push(Proc::Build { positions, idx: 0, place_wait: 0 });
    say(host, "Building selection...");
}
