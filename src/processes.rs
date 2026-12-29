//! Baritone-style `IBaritoneProcess` scheduling: a priority stack of processes where a
//! higher-priority process preempts (pauses) the current one, and the paused process is
//! resumed once the preempting process completes or is cancelled.

use crate::path::Goal;
use crate::world::Pos;

#[derive(Clone, Debug, PartialEq)]
pub enum Proc {
    /// CustomGoalProcess / GetToBlockProcess.
    Goto { goal: Goal, label: &'static str },
    Mine {
        targets: Vec<String>,
        blacklist: Vec<String>,
        quota: u32,
        done: u32,
    },
    Follow {
        name: String,
    },
    Build {
        positions: Vec<Pos>,
        idx: usize,
        // For block-list builds: prefixed by "have:" -> positions already placed.
        place_wait: u32,
    },
    Farm {
        center: Pos,
        radius: i32,
        /// Cooldown ticks after a break/plant/bonemeal action.
        tick_wait: u32,
        /// Candidate blocks from the last region scan (Harvest crops plus farmland,
        /// jungle_log and, when enabled, soul_sand), as in Baritone's FarmProcess.
        locations: Vec<Pos>,
        /// `State::tick` of that scan; 0 means "never scanned yet".
        scanned_tick: u64,
        /// Targets whose path could not be planned in this scan cycle.
        unreachable: Vec<Pos>,
        /// Consecutive ticks spent walking without finishing the target.
        stuck_ticks: u32,
    },
    Explore {
        origin: Pos,
        cardinal: i32,
        legs: u32,
        wait_ticks: u32,
    },
    Elytra {
        dx: f64,
        dz: f64,
        remaining: u32,
        use_ticks: u32,
    },
    Tunnel {
        dir: i32,
        len: i32,
        done: i32,
        wait: u32,
    },
    Inventory {
        to_container: bool,
        started: bool,
    },
}

impl Proc {
    pub fn kind(&self) -> &'static str {
        match self {
            Proc::Goto { label, .. } => label,
            Proc::Mine { .. } => "mine",
            Proc::Follow { .. } => "follow",
            Proc::Build { .. } => "build",
            Proc::Farm { .. } => "farm",
            Proc::Explore { .. } => "explore",
            Proc::Elytra { .. } => "elytra",
            Proc::Tunnel { .. } => "tunnel",
            Proc::Inventory { .. } => "inventory",
        }
    }

    pub fn priority(&self) -> i32 {
        match self {
            Proc::Goto { .. } | Proc::Mine { .. } | Proc::Follow { .. } => 100,
            Proc::Build { .. } | Proc::Tunnel { .. } => 90,
            Proc::Farm { .. } => 85,
            Proc::Elytra { .. } | Proc::Explore { .. } => 80,
            Proc::Inventory { .. } => 70,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Entry {
    pub proc: Proc,
    pub priority: i32,
}

#[derive(Default, Clone, Debug)]
pub struct ProcessStack {
    pub entries: Vec<Entry>,
}

impl ProcessStack {
    pub fn current(&self) -> Option<&Proc> {
        self.entries.last().map(|e| &e.proc)
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Push a new process. Same-kind processes are replaced in place (if the current one is
    /// preempted, the old one stays below). A new process with priority >= the top becomes
    /// active and the old active process is suspended (kept on the stack for later resume).
    /// Returns the previous top `kind` if the new process preempted it.
    pub fn push(&mut self, proc: Proc) -> Option<&'static str> {
        let prio = proc.priority();
        let kind = proc.kind();
        // Replace a matching kind if present anywhere (keep its slot), unless it's the new top refresh.
        if let Some(pos) = self.entries.iter().position(|e| e.proc.kind() == kind) {
            let old_prio = self.entries[pos].priority;
            self.entries.remove(pos);
            // Reinsert only if the new one is at least as high priority as the removed one.
            if prio >= old_prio && pos == self.entries.len() {
                self.entries.push(Entry { proc, priority: prio });
            } else if prio >= old_prio {
                self.entries.insert(pos, Entry { proc, priority: prio });
            }
            return Some(kind);
        }
        let prev = self.current().map(|p| p.kind());
        self.entries.push(Entry { proc, priority: prio });
        // Keep stable order by priority (higher at the back so it's `current`).
        self.entries.sort_by_key(|e| e.priority);
        // Make sure the just-added entry is the active one when it outranks or equals the old top.
        if let Some(last) = self.entries.last() {
            if last.proc.kind() == kind && prio >= self.entries.iter().map(|e| e.priority).min().unwrap_or(0) {
                // already placed according to stable sort order (new entries go after equal priority)
            }
        }
        prev
    }

    pub fn remove_kind(&mut self, kind: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.proc.kind() != kind);
        before != self.entries.len()
    }

    pub fn pop_top(&mut self) -> Option<Proc> {
        self.entries.pop().map(|e| e.proc)
    }

    pub fn clear(&mut self) {
        self.entries.clear();
    }

    pub fn describe_active(&self) -> String {
        if self.entries.is_empty() {
            return "Idle".to_string();
        }
        let mut parts: Vec<String> = Vec::new();
        for (i, e) in self.entries.iter().rev().enumerate() {
            let p = match &e.proc {
                Proc::Goto { goal, .. } => format!("{}({})", e.proc.kind(), goal.describe()),
                Proc::Mine { targets, quota, done, .. } => format!(
                    "mine({}, {}/{})",
                    targets.first().cloned().unwrap_or_default(),
                    done,
                    if *quota == 0 { "∞".to_string() } else { quota.to_string() }
                ),
                Proc::Follow { name } => format!("follow({name})"),
                Proc::Build { positions, idx, .. } => format!("build({}/{})", idx, positions.len()),
                Proc::Farm { tick_wait, locations, stuck_ticks, .. } => {
                    let mut s = format!("farm(locs={}", locations.len());
                    if *tick_wait > 0 { s.push_str(&format!(" wait={tick_wait}")); }
                    if *stuck_ticks > 0 { s.push_str(&format!(" stuck={stuck_ticks}")); }
                    s.push(')');
                    s
                }
                Proc::Explore { legs, .. } => format!("explore(leg {legs})"),
                Proc::Elytra { remaining, .. } => format!("elytra({remaining})"),
                Proc::Tunnel { dir, len, done, .. } => format!("tunnel(dir={dir} {done}/{len})"),
                Proc::Inventory { to_container, .. } => format!("inventory(to_container={to_container})"),
            };
            if i == 0 {
                parts.push(format!("{p} [p={}]", e.priority));
            } else {
                parts.push(format!("({})", p));
            }
        }
        parts.join(" <- ")
    }

    pub fn list_lines(&self) -> Vec<String> {
        if self.entries.is_empty() {
            return vec!["(no active processes)".to_string()];
        }
        self.entries.iter().rev().map(|e| {
            format!(
                "p={} paused={} {}",
                e.priority,
                false,
                e.proc.kind()
            )
        }).collect()
    }
}
