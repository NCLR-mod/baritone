//! Waypoint / home storage. Persists for the lifetime of the client process; waypoints are
//! global (dimension-tagged) and shown as beams in the world.

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WaypointKind {
    User,
    Home,
    Death,
}

#[derive(Clone, Debug)]
pub struct Waypoint {
    pub name: String,
    pub pos: [f64; 3],
    pub kind: WaypointKind,
}

static WAYPOINTS: Mutex<Vec<Waypoint>> = Mutex::new(Vec::new());

pub fn all(_host: &dyn mod_api::ClientHost) -> Vec<Waypoint> {
    WAYPOINTS.lock().map(|g| g.clone()).unwrap_or_default()
}

pub fn find(_host: &dyn mod_api::ClientHost, name: &str) -> Option<Waypoint> {
    let g = WAYPOINTS.lock().ok()?;
    g.iter().find(|w| w.name.eq_ignore_ascii_case(name)).cloned()
}

pub fn upsert(wp: Waypoint) {
    if let Ok(mut g) = WAYPOINTS.lock() {
        if let Some(existing) = g.iter_mut().find(|w| w.name.eq_ignore_ascii_case(&wp.name)) {
            *existing = wp;
        } else {
            g.push(wp);
        }
    }
}

pub fn remove(name: &str) -> bool {
    if let Ok(mut g) = WAYPOINTS.lock() {
        let before = g.len();
        g.retain(|w| !w.name.eq_ignore_ascii_case(name));
        return g.len() != before;
    }
    false
}

pub fn clear() {
    if let Ok(mut g) = WAYPOINTS.lock() {
        g.clear();
    }
}

pub fn home(_host: &dyn mod_api::ClientHost) -> Option<Waypoint> {
    WAYPOINTS.lock().ok().and_then(|g| g.iter().find(|w| w.kind == WaypointKind::Home).cloned())
}

pub fn set_home(pos: [f64; 3]) {
    upsert(Waypoint { name: "home".to_string(), pos, kind: WaypointKind::Home });
}
