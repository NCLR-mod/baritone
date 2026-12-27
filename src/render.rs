//! World-path lines, player trail, waypoints, HUD monitor and the interactive settings screen.

use mod_api::*;
use crate::settings;
use crate::waypoints::{self, WaypointKind};
use crate::State;

pub const SETTINGS_TOGGLES: &[&str] = &[
    "allow_break", "allow_place", "allow_sprint", "allow_parkour", "allow_water",
    "allow_lava", "fall_protection", "auto_tool", "auto_drop_junk", "render_path",
    "render_trail", "hud_monitor", "avoid_mobs", "echo_commands", "log_debug",
];
pub const ROWS_PER_PAGE: usize = 8;

fn cfg_get(key: &str) -> String {
    let s = settings::get();
    let t = settings::DEFAULT_TEXT;
    let _ = t;
    match key {
        "allow_break" => s.allow_break.to_string(),
        "allow_place" => s.allow_place.to_string(),
        "allow_sprint" => s.allow_sprint.to_string(),
        "allow_parkour" => s.allow_parkour.to_string(),
        "allow_water" => s.allow_water.to_string(),
        "allow_lava" => s.allow_lava.to_string(),
        "fall_protection" => s.fall_protection.to_string(),
        "auto_tool" => s.auto_tool.to_string(),
        "auto_drop_junk" => s.auto_drop_junk.to_string(),
        "render_path" => s.render_path.to_string(),
        "render_trail" => s.render_trail.to_string(),
        "hud_monitor" => s.hud_monitor.to_string(),
        "avoid_mobs" => s.avoid_mobs.to_string(),
        "echo_commands" => s.echo_commands.to_string(),
        "log_debug" => s.log_debug.to_string(),
        _ => String::new(),
    }
}

pub fn draw_world(host: &dyn ClientHost, st: &State, draw: &mut dyn WorldDrawContext) {
    let cfg = settings::get();
    let mut lines: Vec<WorldLine> = Vec::new();
    let _ = host;
    if cfg.render_path {
        let path = &st.path; // Vec<Pos>
        if st.path_idx < path.len() {
            let color = cfg.color_path;
            let mut prev: Option<[f64; 3]> = None;
            for node in path.iter().skip(st.path_idx).take(96) {
                let c = [node[0] as f64 + 0.5, node[1] as f64 + 0.08, node[2] as f64 + 0.5];
                if let Some(p) = prev {
                    lines.push(WorldLine::new(p, c, color, 3.0, WorldDepth::ThroughWalls));
                }
                prev = Some(c);
            }
        }
        let goal_color = 0xFFFFD54Au32;
        let g = match &st.goal {
            Some(crate::path::Goal::Block { x, y, z }) => Some([*x, *y, *z]),
            Some(crate::path::Goal::TwoBlocks { x, y, z, .. }) => Some([*x, *y, *z]),
            Some(crate::path::Goal::GetToBlock { x, y, z }) => Some([*x, *y, *z]),
            Some(crate::path::Goal::Near { x, y, z, .. }) => Some([*x, *y, *z]),
            _ => None,
        };
        if let Some(g) = g {
            let c = [g[0] as f64 + 0.5, g[1] as f64 + 0.5, g[2] as f64 + 0.5];
            let r = 0.45;
            let pts = [
                [c[0] - r, c[1], c[2] - r], [c[0] + r, c[1], c[2] - r],
                [c[0] + r, c[1], c[2] + r], [c[0] - r, c[1], c[2] + r],
            ];
            for i in 0..4 {
                let a = [pts[i][0], c[1] - r, pts[i][2]];
                let b = [pts[i][0], c[1] + r, pts[i][2]];
                lines.push(WorldLine::new(a, b, goal_color, 2.0, WorldDepth::ThroughWalls));
            }
        }
    }
    if cfg.render_trail && st.trail.len() > 1 {
        let color = cfg.color_trail;
        for w in st.trail.windows(2) {
            lines.push(WorldLine::new(w[0], w[1], color, 2.0, WorldDepth::ThroughWalls));
        }
    }
    for wp in waypoints::all(host) {
        if wp.kind != WaypointKind::User {
            continue;
        }
        let c = [wp.pos[0] + 0.5, wp.pos[1] as f64, wp.pos[2] + 0.5];
        let col: u32 = match wp.kind {
            WaypointKind::Home => 0xFF55FF55,
            WaypointKind::Death => 0xFFFF5555,
            WaypointKind::User => 0xFF55AAFF,
        };
        lines.push(WorldLine::new([c[0], c[1], c[2]], [c[0], c[1] + 3.0, c[2]], col, 4.0, WorldDepth::ThroughWalls));
        let r = 0.25;
        lines.push(WorldLine::new([c[0] - r, c[1], c[2]], [c[0] + r, c[1], c[2]], col, 3.0, WorldDepth::ThroughWalls));
        lines.push(WorldLine::new([c[0], c[1], c[2] - r], [c[0], c[1], c[2] + r], col, 3.0, WorldDepth::ThroughWalls));
    }
    if !lines.is_empty() {
        draw.lines(&lines);
    }
}

pub fn draw_hud(host: &dyn ClientHost, st: &State, draw: &mut dyn DrawContext) {
    if host.local_player().is_none() {
        return;
    }
    // Process stack summary (always shown small in the top-left, like Baritone's proc HUD).
    let proc_line = format!(
        "Baritone: {} | proc={}",
        st.mode.label(),
        st.procs.describe_active()
    );
    draw.text(&proc_line, [4.0, 4.0], 0xFFFFFFFFu32, true);
    if !settings::get().hud_monitor {
        return;
    }
    let mut y = 16.0;
    if let Some(goal) = &st.goal {
        let line = format!("goal: {}", goal.describe());
        draw.text(&line, [4.0, y], 0xFFFFFF55, true);
        y += 10.0;
    }
    let path_line = format!(
        "path: {} nodes, idx {}, repaths {}",
        st.path.len(),
        st.path_idx,
        st.repaths
    );
    draw.text(&path_line, [4.0, y], 0xFFCCCCCC, true);
    y += 10.0;
    let speed = st.display_speed_bps();
    let stats = format!(
        "speed: {:.2} m/s | dist: {:.1} m | ticks: {} | stuck: {}",
        speed, st.distance_travelled, st.tick, st.stuck_ticks
    );
    draw.text(&stats, [4.0, y], 0xFFCCCCCC, true);
    y += 10.0;
    let pos = st.player_pos.unwrap_or([0.0; 3]);
    let pos_line = format!("pos: {:.1} {:.1} {:.1}", pos[0], pos[1], pos[2]);
    draw.text(&pos_line, [4.0, y], 0xFFFFFFFF, true);
    y += 10.0;
    if !st.path.is_empty() {
        let goal_line = format!(
            "remaining: {} nodes",
            st.path.len().saturating_sub(st.path_idx)
        );
        draw.text(&goal_line, [4.0, y], 0xFFCCCCCC, true);
    }
}

fn panel_rect(draw: &mut dyn DrawContext, screen: &ScreenView) -> [f32; 4] {
    let _ = draw;
    let r = screen.rect;
    let w = 240.0f32.max(r[2]);
    let h = 190.0f32.max(r[3]);
    [r[0], r[1], w, h]
}

pub fn draw_settings_screen(host: &dyn ClientHost, draw: &mut dyn DrawContext, screen: &ScreenView, page: usize) {
    let rect = panel_rect(draw, screen);
    let [x, y, w, h] = rect;
    draw.fill([x, y, w, h], 0xC0101018u32);
    draw.fill([x + 1.0, y + 1.0, w - 2.0, 22.0], 0xFF2B3A55u32);
    draw.text("Baritone Settings", [x + 8.0, y + 6.0], 0xFFFFFFFFu32, false);
    let mut ry = y + 30.0;
    let start = page * ROWS_PER_PAGE;
    let total = SETTINGS_TOGGLES.len();
    let pages = (total + ROWS_PER_PAGE - 1) / ROWS_PER_PAGE;
    for (i, key) in SETTINGS_TOGGLES.iter().enumerate().skip(start).take(ROWS_PER_PAGE) {
        let val = cfg_get(key);
        let on = val == "true";
        let row_bg = if on { 0xFF224422u32 } else { 0xFF332222u32 };
        draw.fill([x + 8.0, ry - 2.0, w - 16.0, 16.0], row_bg);
        draw.text(
            &format!("{}: {}", key, if on { "ON" } else { "OFF" }),
            [x + 14.0, ry],
            if on { 0xFF88FF88 } else { 0xFFFF9999 },
            false,
        );
        ry += 18.0;
        let _ = i;
    }
    let _ = host;
    draw.fill([x + 8.0, y + h - 24.0, 60.0, 18.0], 0xFF3A3A5Au32);
    draw.text(&format!("< {}/{}", page + 1, pages.max(1)), [x + 14.0, y + h - 20.0], 0xFFFFFFFF, false);
    draw.fill([x + w - 68.0, y + h - 24.0, 60.0, 18.0], 0xFF3A3A5Au32);
    draw.text("> >>", [x + w - 60.0, y + h - 20.0], 0xFFFFFFFF, false);
}

/// Handle a click in the settings screen (left button only). Returns true when handled.
pub fn click_settings_screen_rect(screen: &ScreenView, page: &mut usize) -> bool {
    let r = screen.rect;
    let w = 240.0f32.max(r[2]);
    let h = 190.0f32.max(r[3]);
    let [x, y, ..] = [r[0], r[1]];
    let mx = screen.mouse[0];
    let my = screen.mouse[1];
    if mx < x || my < y || mx > x + w || my > y + h {
        return false;
    }
    let total = SETTINGS_TOGGLES.len();
    let pages = (total + ROWS_PER_PAGE - 1) / ROWS_PER_PAGE;
    if my >= y + h - 26.0 {
        if mx < x + 76.0 {
            if *page > 0 { *page -= 1; }
            return true;
        }
        if mx > x + w - 76.0 {
            if *page + 1 < pages { *page += 1; }
            return true;
        }
        return true;
    }
    let row = ((my - (y + 28.0)) / 18.0).floor() as isize;
    if row < 0 {
        return false;
    }
    let idx = *page * ROWS_PER_PAGE + row as usize;
    if idx < total {
        settings::toggle_key(SETTINGS_TOGGLES[idx]);
        return true;
    }
    false
}
