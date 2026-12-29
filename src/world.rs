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

/// Cached client-world block/fluid data kept across path searches (Baritone `ChunkCache` subset).
#[derive(Default)]
pub struct ChunkCache {
    pub dimension: String,
    pub blocks: HashMap<Pos, Option<BlockState>>,
    pub names: HashMap<Pos, Option<String>>,
    pub fluids: HashMap<Pos, FluidKind>,
    pub dirty: bool,
}

impl ChunkCache {
    pub fn clear(&mut self, dimension: &str) {
        self.dimension = dimension.to_owned();
        self.blocks.clear();
        self.names.clear();
        self.fluids.clear();
    }

    pub fn maybe_trim(&mut self) {
        if self.blocks.len() > 300_000 {
            self.blocks.clear();
            self.names.clear();
            self.fluids.clear();
        }
    }
}

pub struct World<'a> {
    pub host: &'a dyn ClientHost,
    pub level: LevelRef,
    pub cache: Option<&'a mut ChunkCache>,
    pub avoid: HashSet<String>,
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
        Self::new_with_cache(host, level, None)
    }

    pub fn new_with_cache(host: &'a dyn ClientHost, level: LevelRef, cache: Option<&'a mut ChunkCache>) -> Self {
        Self {
            host,
            level,
            cache,
            avoid: HashSet::new(),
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
        if let Some(cache) = self.cache.as_deref() {
            if let Some(v) = cache.fluids.get(&pos) {
                self.fluid.insert(pos, *v);
                return *v;
            }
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
        if let Some(cache) = self.cache.as_deref_mut() {
            cache.fluids.insert(pos, kind);
        }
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
        let mut state = None;
        let mut hit = false;
        if let Some(cache) = self.cache.as_deref() {
            if let Some(v) = cache.blocks.get(&pos) {
                state = *v;
                hit = true;
            }
        }
        if !hit {
            state = self.level.block_state(self.host, pos);
            if let Some(cache) = self.cache.as_deref_mut() {
                cache.blocks.insert(pos, state);
            }
        }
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
        if let Some(cache) = self.cache.as_deref() {
            if let Some(v) = cache.names.get(&pos) {
                self.names.insert(pos, v.clone());
                return v.clone();
            }
        }
        let name = self.level.block(self.host, pos).map(|k| k.id(self.host));
        self.names.insert(pos, name.clone());
        if let Some(cache) = self.cache.as_deref_mut() {
            cache.names.insert(pos, name.clone());
        }
        name
    }

    pub fn is_ladder(&mut self, pos: Pos) -> bool {
        self.name_at(pos)
            .map(|n| {
                let n = block_id_of(&n);
                n.ends_with("_ladder") || n == "minecraft:vine" || n == "minecraft:scaffolding"
            })
            .unwrap_or(false)
    }

    pub fn is_water(&mut self, pos: Pos) -> bool {
        self.fluid_kind(pos) == FluidKind::Water
    }

    /// Whether the block state string carries a matching block-state property (`[axis=y]`).
    pub fn state_name_with_props(&mut self, pos: Pos) -> Option<String> {
        let state = self.block_state(pos)?;
        self.host.block_state_string(state)
    }

    pub fn block_matches(&mut self, pos: Pos, targets: &[String]) -> bool {
        if let Some(name) = self.state_name_with_props(pos) {
            if matches_target_ext(self.host, &name, targets) {
                return true;
            }
        }
        if let Some(name) = self.name_at(pos) {
            if matches_target_ext(self.host, &name, targets) {
                return true;
            }
        }
        false
    }

    pub fn is_avoided(&mut self, pos: Pos) -> bool {
        if self.avoid.is_empty() {
            return false;
        }
        let avoid: Vec<String> = self.avoid.iter().cloned().collect();
        let Some(name) = self.name_at(pos) else { return false };
        targets_match_any(self.host, &name, &avoid)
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

    /// Baritone-style `WorldScanner` over a farm region: collects every block in the horizontal
    /// circle `radius_xz` around `center` (and `radius_y` vertically) whose block state matches
    /// one of `targets`. Only columns the client already holds are read. Columns are visited
    /// nearest-first, and the result is capped at `max_results` matched blocks (Baritone
    /// `farmMaxScanSize`). `max_cells` bounds the total block-state reads per scan.
    pub fn scan_region(
        &mut self,
        center: Pos,
        targets: &[String],
        radius_xz: i32,
        radius_y: i32,
        max_results: usize,
        max_cells: usize,
    ) -> Vec<Pos> {
        let mut found: Vec<Pos> = Vec::new();
        if targets.is_empty() || max_results == 0 || radius_xz < 0 {
            return found;
        }
        let cx = center[0];
        let cy = center[1];
        let cz = center[2];
        let r2 = (radius_xz as i64) * (radius_xz as i64);

        let mut all_columns: Vec<(i32, i32, i64)> = Vec::new();
        for dx in -radius_xz..=radius_xz {
            for dz in -radius_xz..=radius_xz {
                let d2 = (dx as i64) * (dx as i64) + (dz as i64) * (dz as i64);
                if d2 <= r2 {
                    all_columns.push((cx + dx, cz + dz, d2));
                }
            }
        }
        all_columns.sort_by_key(|c| c.2);
        let columns: Vec<(i32, i32)> = all_columns.iter().map(|c| (c.0, c.1)).collect();
        let loaded = self
            .column_loaded(&columns)
            .unwrap_or_else(|| columns.iter().copied().collect());

        let mut ys: Vec<i32> = Vec::with_capacity((radius_y * 2 + 1) as usize);
        ys.push(0);
        for d in 1..=radius_y {
            ys.push(d);
            ys.push(-d);
        }

        let mut state_names: HashMap<u32, Option<String>> = HashMap::new();
        let mut cells = 0usize;
        let mut batch: Vec<Pos> = Vec::with_capacity(4096);
        let mut batch_done = false;

        for (x, z) in columns {
            if !loaded.contains(&(x, z)) {
                continue;
            }
            for &dy in &ys {
                batch.push([x, cy + dy, z]);
                if batch.len() >= 4096 {
                    Self::scan_batch(self.host, &batch, targets, &mut state_names, &mut found, &mut cells, max_results, max_cells);
                    batch.clear();
                    if found.len() >= max_results || cells >= max_cells {
                        batch_done = true;
                        break;
                    }
                }
            }
            if batch_done {
                break;
            }
        }
        if !batch.is_empty() && found.len() < max_results && cells < max_cells {
            Self::scan_batch(self.host, &batch, targets, &mut state_names, &mut found, &mut cells, max_results, max_cells);
        }
        found
    }

    #[allow(clippy::too_many_arguments)]
    fn scan_batch(
        host: &dyn ClientHost,
        positions: &[Pos],
        targets: &[String],
        state_names: &mut HashMap<u32, Option<String>>,
        found: &mut Vec<Pos>,
        cells: &mut usize,
        max_results: usize,
        max_cells: usize,
    ) {
        let Some(ids) = host.client_block_states(positions) else {
            *cells = max_cells;
            return;
        };
        for (p, id) in positions.iter().zip(ids.into_iter()) {
            if found.len() >= max_results || *cells >= max_cells {
                break;
            }
            let Some(id) = id else { continue };
            *cells += 1;
            let name = if let Some(cached) = state_names.get(&id) {
                cached.clone()
            } else {
                let state = host.block_state_from_id(id);
                let n = state.and_then(|s| host.block_state_string(s));
                state_names.insert(id, n.clone());
                n
            };
            let Some(name) = name else { continue };
            if matches_target_ext(host, &name, targets) {
                found.push(*p);
            }
        }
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
                let state = self.host.block_state_from_id(id);
                let n = state.and_then(|s| self.host.block_state_string(s));
                state_names.insert(id, n.clone());
                n
            };
            let Some(name) = name else { continue };
            if blacklist.contains(p) { continue; }
            if !matches_target_ext(self.host, &name, targets) { continue; }
            if self.is_avoided(*p) { continue; }
            if !self.adjacent_standable(*p) { continue; }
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

pub fn block_id_of(state_or_id: &str) -> String {
    let base = state_or_id.split('[').next().unwrap_or(state_or_id).trim();
    base.to_ascii_lowercase()
}

/// Baritone-style target aliases: short ore/block names expand to common vanilla block ids.
pub fn expand_alias(target: &str) -> Vec<String> {
    let t = target.trim().to_ascii_lowercase();
    if t.starts_with('#') || t.contains(':') || t.contains('[') {
        return vec![t];
    }
    let map: &[(&str, &[&str])] = &[
        ("diamond", &["minecraft:diamond_ore", "minecraft:deepslate_diamond_ore"]),
        ("iron", &["minecraft:iron_ore", "minecraft:deepslate_iron_ore"]),
        ("gold", &["minecraft:gold_ore", "minecraft:deepslate_gold_ore", "minecraft:nether_gold_ore"]),
        ("coal", &["minecraft:coal_ore", "minecraft:deepslate_coal_ore"]),
        ("redstone", &["minecraft:redstone_ore", "minecraft:deepslate_redstone_ore"]),
        ("lapis", &["minecraft:lapis_ore", "minecraft:deepslate_lapis_ore"]),
        ("emerald", &["minecraft:emerald_ore", "minecraft:deepslate_emerald_ore"]),
        ("copper", &["minecraft:copper_ore", "minecraft:deepslate_copper_ore"]),
        ("quartz", &["minecraft:nether_quartz_ore"]),
        ("netherite", &["minecraft:ancient_debris"]),
        ("debris", &["minecraft:ancient_debris"]),
        ("log", &["minecraft:oak_log", "minecraft:spruce_log", "minecraft:birch_log", "minecraft:jungle_log", "minecraft:acacia_log", "minecraft:dark_oak_log", "minecraft:mangrove_log", "minecraft:cherry_log"]),
        ("planks", &["minecraft:oak_planks", "minecraft:spruce_planks", "minecraft:birch_planks", "minecraft:jungle_planks", "minecraft:acacia_planks", "minecraft:dark_oak_planks"]),
        ("crop", &["minecraft:wheat", "minecraft:carrots", "minecraft:potatoes", "minecraft:beetroots"]),
        ("ore", &["#minecraft:ores"]),
    ];
    for (alias, ids) in map {
        if t == *alias {
            return ids.iter().map(|s| s.to_string()).collect();
        }
    }
    vec![t]
}

pub fn normalize_target(target: &str) -> Vec<String> {
    expand_alias(target)
}

/// Extends `matches_target` with tags (`#namespace:tag`), namespaces, aliases and block-state
/// properties (`oak_log[axis=y]`).
pub fn matches_target_ext(host: &dyn ClientHost, state_or_id: &str, targets: &[String]) -> bool {
    let full = state_or_id.to_ascii_lowercase();
    let id = block_id_of(&full);
    let props = full.strip_prefix(&id).unwrap_or("");
    targets.iter().any(|raw| {
        let t = raw.trim().to_ascii_lowercase();
        if t.is_empty() {
            return false;
        }
        for candidate in normalize_target(&t) {
            if let Some(tag) = candidate.strip_prefix('#') {
                if let Some(block) = host.block_key(&id) {
                    if host.block_in_tag(block, tag) == Some(true) {
                        return true;
                    }
                }
                continue;
            }
            let (want_id, want_props) = if let Some(idx) = candidate.find('[') {
                (&candidate[..idx], &candidate[idx..])
            } else {
                (candidate.as_str(), "")
            };
            let want_full = if want_id.contains(':') {
                want_id.to_string()
            } else {
                format!("minecraft:{want_id}")
            };
            if id != want_full && id != want_id {
                continue;
            }
            if !want_props.is_empty() && !props.contains(want_props) && !full.contains(want_props) {
                continue;
            }
            return true;
        }
        false
    })
}

pub fn targets_match_any(host: &dyn ClientHost, state_or_id: &str, targets: &[String]) -> bool {
    matches_target_ext(host, state_or_id, targets)
}
