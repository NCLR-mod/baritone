//! Baritone settings storage and TOML config integration.

use mod_api::*;
use std::sync::Mutex;

#[derive(Clone, Debug)]
pub struct Settings {
    pub allow_break: bool,
    pub allow_place: bool,
    pub allow_sprint: bool,
    pub allow_parkour: bool,
    pub allow_water: bool,
    pub allow_lava: bool,
    pub fall_protection: bool,
    pub auto_tool: bool,
    pub auto_drop_junk: bool,
    pub protection_radius: f64,
    pub avoid_mobs: bool,
    pub mine_radius: i32,
    pub follow_radius: f64,
    pub path_max_nodes: usize,
    pub path_timeout_ms: u64,
    pub render_path: bool,
    pub render_trail: bool,
    pub hud_monitor: bool,
    pub trail_len: usize,
    pub color_path: u32,
    pub color_trail: u32,
    pub elytra_firework_interval: u32,
    pub build_reach: i32,
    pub farm_radius: i32,
    pub replant_crops: bool,
    pub replant_nether_wart: bool,
    pub farm_max_scan_size: i32,
    pub farm_wait_for_growth: bool,
    pub notification_on_farm_fail: bool,
    pub explore_min: i32,
    pub explore_max: i32,
    pub trash_items: Vec<String>,
    pub avoid_blocks: Vec<String>,
    pub echo_commands: bool,
    pub log_debug: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            allow_break: true,
            allow_place: true,
            allow_sprint: true,
            allow_parkour: true,
            allow_water: true,
            allow_lava: false,
            fall_protection: true,
            auto_tool: true,
            auto_drop_junk: false,
            protection_radius: 0.0,
            avoid_mobs: true,
            mine_radius: 64,
            follow_radius: 128.0,
            path_max_nodes: 55_000,
            path_timeout_ms: 1_500,
            render_path: true,
            render_trail: true,
            hud_monitor: true,
            trail_len: 200,
            color_path: 0xE05A9FFF,
            color_trail: 0xE0FFAA00,
            elytra_firework_interval: 30,
            build_reach: 64,
            farm_radius: 32,
            replant_crops: true,
            replant_nether_wart: false,
            farm_max_scan_size: 256,
            farm_wait_for_growth: false,
            notification_on_farm_fail: true,
            explore_min: 128,
            explore_max: 512,
            trash_items: vec!["minecraft:cobblestone".into(), "minecraft:dirt".into()],
            avoid_blocks: vec!["minecraft:lava".into(), "minecraft:fire".into(), "minecraft:magma_block".into(), "minecraft:cactus".into()],
            echo_commands: true,
            log_debug: false,
        }
    }
}

pub const CONFIG_MOD_ID: &str = "baritone";

pub const DEFAULT_TEXT: &str = r#"# Baritone for Horizon settings
allow_break = true
allow_place = true
allow_sprint = true
allow_parkour = true
allow_water = true
allow_lava = false
fall_protection = true
auto_tool = true
auto_drop_junk = false
protection_radius = 0.0
avoid_mobs = true
mine_radius = 64
follow_radius = 128.0
path_max_nodes = 55000
path_timeout_ms = 1500
render_path = true
render_trail = true
hud_monitor = true
trail_len = 200
color_path = "0xE05A9FFF"
color_trail = "0xE0FFAA00"
elytra_firework_interval = 30
build_reach = 64
farm_radius = 32
replant_crops = true
replant_nether_wart = false
farm_max_scan_size = 256
farm_wait_for_growth = false
notification_on_farm_fail = true
explore_min = 128
explore_max = 512
trash_items = ["minecraft:cobblestone", "minecraft:dirt"]
avoid_blocks = ["minecraft:lava", "minecraft:fire", "minecraft:magma_block", "minecraft:cactus"]
echo_commands = true
log_debug = false
"#;

static SETTINGS: Mutex<Option<Settings>> = Mutex::new(None);

pub fn get() -> Settings {
    let mut guard = SETTINGS.lock().unwrap();
    if guard.is_none() {
        *guard = Some(Settings::default());
    }
    guard.clone().unwrap()
}

pub fn update<F: FnOnce(&mut Settings)>(f: F) -> Settings {
    let mut guard = SETTINGS.lock().unwrap();
    let s = guard.get_or_insert_with(Settings::default);
    f(s);
    s.clone()
}

pub fn apply_text(text: &str) -> Settings {
    let mut s = Settings::default();
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() { continue; }
        let Some((key, value)) = line.split_once('=') else { continue };
        let key = key.trim();
        let v = value.trim();
        match key {
            "allow_break" => s.allow_break = v == "true",
            "allow_place" => s.allow_place = v == "true",
            "allow_sprint" => s.allow_sprint = v == "true",
            "allow_parkour" => s.allow_parkour = v == "true",
            "allow_water" => s.allow_water = v == "true",
            "allow_lava" => s.allow_lava = v == "true",
            "fall_protection" => s.fall_protection = v == "true",
            "auto_tool" => s.auto_tool = v == "true",
            "auto_drop_junk" => s.auto_drop_junk = v == "true",
            "protection_radius" => if let Ok(x) = v.parse() { s.protection_radius = x; },
            "avoid_mobs" => s.avoid_mobs = v == "true",
            "mine_radius" => if let Ok(x) = v.parse() { s.mine_radius = x; },
            "follow_radius" => if let Ok(x) = v.parse() { s.follow_radius = x; },
            "path_max_nodes" => if let Ok(x) = v.parse() { s.path_max_nodes = x; },
            "path_timeout_ms" => if let Ok(x) = v.parse() { s.path_timeout_ms = x; },
            "render_path" => s.render_path = v == "true",
            "render_trail" => s.render_trail = v == "true",
            "hud_monitor" => s.hud_monitor = v == "true",
            "trail_len" => if let Ok(x) = v.parse() { s.trail_len = x; },
            "color_path" => if let Some(c) = parse_color(v) { s.color_path = c; },
            "color_trail" => if let Some(c) = parse_color(v) { s.color_trail = c; },
            "elytra_firework_interval" => if let Ok(x) = v.parse() { s.elytra_firework_interval = x; },
            "build_reach" => if let Ok(x) = v.parse() { s.build_reach = x; },
            "farm_radius" => if let Ok(x) = v.parse() { s.farm_radius = x; },
            "replant_crops" => s.replant_crops = v == "true",
            "replant_nether_wart" => s.replant_nether_wart = v == "true",
            "farm_max_scan_size" => if let Ok(x) = v.parse() { s.farm_max_scan_size = x; },
            "farm_wait_for_growth" => s.farm_wait_for_growth = v == "true",
            "notification_on_farm_fail" => s.notification_on_farm_fail = v == "true",
            "explore_min" => if let Ok(x) = v.parse() { s.explore_min = x; },
            "explore_max" => if let Ok(x) = v.parse() { s.explore_max = x; },
            "trash_items" => if let Some(list) = parse_list(v) { s.trash_items = list; },
            "avoid_blocks" => if let Some(list) = parse_list(v) { s.avoid_blocks = list; },
            "echo_commands" => s.echo_commands = v == "true",
            "log_debug" => s.log_debug = v == "true",
            _ => {}
        }
    }
    update(|cur| *cur = s.clone());
    s
}

pub fn parse_color(v: &str) -> Option<u32> {
    let t = v.trim().trim_matches('"').trim_start_matches("0x").trim_start_matches('#');
    u32::from_str_radix(t, 16).ok()
}

pub fn parse_list(v: &str) -> Option<Vec<String>> {
    let inner = v.trim().trim_start_matches('[').trim_end_matches(']');
    Some(inner.split(',').map(|p| p.trim().trim_matches('"').to_owned()).filter(|s| !s.is_empty()).collect())
}

pub fn describe(s: &Settings) -> Vec<String> {
    vec![
        format!("allow_break={}", s.allow_break),
        format!("allow_place={}", s.allow_place),
        format!("allow_sprint={}", s.allow_sprint),
        format!("allow_parkour={}", s.allow_parkour),
        format!("allow_water={}", s.allow_water),
        format!("allow_lava={}", s.allow_lava),
        format!("fall_protection={}", s.fall_protection),
        format!("auto_tool={}", s.auto_tool),
        format!("auto_drop_junk={}", s.auto_drop_junk),
        format!("protection_radius={}", s.protection_radius),
        format!("avoid_mobs={}", s.avoid_mobs),
        format!("mine_radius={}", s.mine_radius),
        format!("follow_radius={}", s.follow_radius),
        format!("path_max_nodes={}", s.path_max_nodes),
        format!("path_timeout_ms={}", s.path_timeout_ms),
        format!("render_path={}", s.render_path),
        format!("render_trail={}", s.render_trail),
        format!("hud_monitor={}", s.hud_monitor),
        format!("trail_len={}", s.trail_len),
        format!("color_path=0x{:08X}", s.color_path),
        format!("color_trail=0x{:08X}", s.color_trail),
        format!("elytra_firework_interval={}", s.elytra_firework_interval),
        format!("build_reach={}", s.build_reach),
        format!("farm_radius={}", s.farm_radius),
        format!("replant_crops={}", s.replant_crops),
        format!("replant_nether_wart={}", s.replant_nether_wart),
        format!("farm_max_scan_size={}", s.farm_max_scan_size),
        format!("farm_wait_for_growth={}", s.farm_wait_for_growth),
        format!("notification_on_farm_fail={}", s.notification_on_farm_fail),
        format!("explore_min={}", s.explore_min),
        format!("explore_max={}", s.explore_max),
        format!("trash_items={}", s.trash_items.join(",")),
        format!("avoid_blocks={}", s.avoid_blocks.join(",")),
        format!("echo_commands={}", s.echo_commands),
        format!("log_debug={}", s.log_debug),
    ]
}

/// Set one setting from chat; returns true when the key is known.
pub fn set_key(key: &str, value: &str) -> bool {
    let text = format!("{key} = {value}");
    // validate key is known by parsing into a copy and checking our known list
    if !describe(&Settings::default()).iter().any(|line| line.starts_with(&format!("{key}="))) {
        return false;
    }
    let mut cur = get();
    match key {
        "allow_break" => cur.allow_break = value == "true",
        "allow_place" => cur.allow_place = value == "true",
        "allow_sprint" => cur.allow_sprint = value == "true",
        "allow_parkour" => cur.allow_parkour = value == "true",
        "allow_water" => cur.allow_water = value == "true",
        "allow_lava" => cur.allow_lava = value == "true",
        "fall_protection" => cur.fall_protection = value == "true",
        "auto_tool" => cur.auto_tool = value == "true",
        "auto_drop_junk" => cur.auto_drop_junk = value == "true",
        "protection_radius" => if let Ok(x) = value.parse() { cur.protection_radius = x; } else { return true; },
        "avoid_mobs" => cur.avoid_mobs = value == "true",
        "mine_radius" => if let Ok(x) = value.parse() { cur.mine_radius = x; } else { return true; },
        "follow_radius" => if let Ok(x) = value.parse() { cur.follow_radius = x; } else { return true; },
        "path_max_nodes" => if let Ok(x) = value.parse() { cur.path_max_nodes = x; } else { return true; },
        "path_timeout_ms" => if let Ok(x) = value.parse() { cur.path_timeout_ms = x; } else { return true; },
        "render_path" => cur.render_path = value == "true",
        "render_trail" => cur.render_trail = value == "true",
        "hud_monitor" => cur.hud_monitor = value == "true",
        "trail_len" => if let Ok(x) = value.parse() { cur.trail_len = x; } else { return true; },
        "color_path" => if let Some(c) = parse_color(value) { cur.color_path = c; },
        "color_trail" => if let Some(c) = parse_color(value) { cur.color_trail = c; },
        "elytra_firework_interval" => if let Ok(x) = value.parse() { cur.elytra_firework_interval = x; } else { return true; },
        "build_reach" => if let Ok(x) = value.parse() { cur.build_reach = x; } else { return true; },
        "farm_radius" => if let Ok(x) = value.parse() { cur.farm_radius = x; } else { return true; },
        "replant_crops" => cur.replant_crops = value == "true",
        "replant_nether_wart" => cur.replant_nether_wart = value == "true",
        "farm_max_scan_size" => if let Ok(x) = value.parse() { cur.farm_max_scan_size = x; } else { return true; },
        "farm_wait_for_growth" => cur.farm_wait_for_growth = value == "true",
        "notification_on_farm_fail" => cur.notification_on_farm_fail = value == "true",
        "explore_min" => if let Ok(x) = value.parse() { cur.explore_min = x; } else { return true; },
        "explore_max" => if let Ok(x) = value.parse() { cur.explore_max = x; } else { return true; },
        "trash_items" => if let Some(l) = parse_list(value) { cur.trash_items = l; },
        "avoid_blocks" => if let Some(l) = parse_list(value) { cur.avoid_blocks = l; },
        "echo_commands" => cur.echo_commands = value == "true",
        "log_debug" => cur.log_debug = value == "true",
        _ => return false,
    }
    let _ = text;
    update(|cur2| *cur2 = cur);
    true
}

/// Cycle a boolean setting (used by the GUI toggles).
pub fn toggle_key(key: &str) -> bool {
    let cur = get();
    let val = match key {
        "allow_break" => !cur.allow_break,
        "allow_place" => !cur.allow_place,
        "allow_sprint" => !cur.allow_sprint,
        "allow_parkour" => !cur.allow_parkour,
        "allow_water" => !cur.allow_water,
        "allow_lava" => !cur.allow_lava,
        "fall_protection" => !cur.fall_protection,
        "auto_tool" => !cur.auto_tool,
        "auto_drop_junk" => !cur.auto_drop_junk,
        "replant_crops" => !cur.replant_crops,
        "replant_nether_wart" => !cur.replant_nether_wart,
        "farm_wait_for_growth" => !cur.farm_wait_for_growth,
        "notification_on_farm_fail" => !cur.notification_on_farm_fail,
        "avoid_mobs" => !cur.avoid_mobs,
        "render_path" => !cur.render_path,
        "render_trail" => !cur.render_trail,
        "hud_monitor" => !cur.hud_monitor,
        "echo_commands" => !cur.echo_commands,
        "log_debug" => !cur.log_debug,
        _ => return false,
    };
    set_key(key, if val { "true" } else { "false" })
}
