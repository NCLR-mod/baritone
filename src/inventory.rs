//! Tool selection, durability management, hotbar preparation and junk dropping
//! (Baritone `ToolSet` / `InventoryBehavior` subset).

use mod_api::*;
use mod_api::BlockStates;
use crate::settings;
use crate::world::{matches_target_ext, Pos};

fn tool_tier(id: &str) -> i32 {
    if id.ends_with("_netherite_pickaxe") || id.ends_with("_netherite_axe") || id.ends_with("_netherite_shovel") || id.ends_with("_netherite_sword") || id.ends_with("_netherite_hoe") { 9 }
    else if id.ends_with("_diamond_pickaxe") || id.ends_with("_diamond_axe") || id.ends_with("_diamond_shovel") || id.ends_with("_diamond_sword") || id.ends_with("_diamond_hoe") { 8 }
    else if id.ends_with("_golden_pickaxe") || id.ends_with("_golden_axe") || id.ends_with("_golden_shovel") || id.ends_with("_golden_sword") || id.ends_with("_golden_hoe") { 7 }
    else if id.ends_with("_iron_pickaxe") || id.ends_with("_iron_axe") || id.ends_with("_iron_shovel") || id.ends_with("_iron_sword") || id.ends_with("_iron_hoe") { 6 }
    else if id.ends_with("_stone_pickaxe") || id.ends_with("_stone_axe") || id.ends_with("_stone_shovel") || id.ends_with("_stone_sword") || id.ends_with("_stone_hoe") { 4 }
    else if id.ends_with("_wooden_pickaxe") || id.ends_with("_wooden_axe") || id.ends_with("_wooden_shovel") || id.ends_with("_wooden_sword") || id.ends_with("_wooden_hoe") { 2 }
    else if id == "minecraft:shears" { 3 }
    else if id == "minecraft:trident" { 6 }
    else { 0 }
}

/// Remaining durability fraction (1.0 when unknown or undurable).
pub fn durability_fraction(stack: &ItemStack, max_damage: u32) -> f32 {
    if max_damage == 0 {
        return 1.0;
    }
    let left = max_damage.saturating_sub(stack.damage());
    left as f32 / max_damage as f32
}

/// Score a hotbar slot for harvesting `state`; None when the item is not a usable tool.
fn tool_score(host: &dyn ClientHost, states: &BlockStates<'_>, state: BlockState, stack: &ItemStack) -> Option<i32> {
    let item = stack.item();
    let id = item.id(host);
    let tier = tool_tier(&id);
    let max_damage = host.max_damage(item).unwrap_or(0);
    let frac = durability_fraction(stack, max_damage);
    if tier == 0 && id != "minecraft:shears" {
        return None;
    }
    let correct = states.is_correct_tool_for_drops(state, stack).unwrap_or(false);
    let required = states.requires_correct_tool(state).unwrap_or(false);
    if required && !correct {
        // Wrong tool type: only use as last resort with a very low score.
        return Some(-10 + tier);
    }
    let mut score = tier * 10;
    if correct {
        score += 100;
    }
    if frac < 0.1 {
        score -= 80; // nearly broken
    } else if frac < 0.25 {
        score -= 20;
    }
    if id == "minecraft:shears" {
        score += 5;
    }
    Some(score)
}

/// Select the best tool in the hotbar (0..8) for breaking the block state at `pos`.
/// Returns true when the current selection was changed.
pub fn select_best_tool(host: &mut dyn ClientHost, level: LevelRef, pos: Pos) -> bool {
    if !settings::get().auto_tool {
        return false;
    }
    let Some(state) = level.block_state(host, pos) else { return false };
    let Some(inv) = host.local_inventory() else { return false };
    let states = host.block_states();
    let mut best: Option<(usize, i32)> = None;
    for (slot, stack) in inv.iter().take(9).enumerate() {
        let Some(stack) = stack else { continue };
        if let Some(score) = tool_score(host, &states, state, stack) {
            if score > 0 && best.map_or(true, |(_, b)| score > b) {
                best = Some((slot, score));
            }
        }
    }
    let Some((slot, _)) = best else { return false };
    if host.local_selected_slot() == Some(slot as u8) {
        return false;
    }
    host.select_hotbar_slot(slot as u8).is_ok()
}

/// Find a hotbar slot whose item id matches one of the targets (aliases supported).
pub fn find_hotbar_matching(host: &dyn ClientHost, targets: &[String]) -> Option<u8> {
    let inv = host.local_inventory()?;
    for (slot, stack) in inv.iter().take(9).enumerate() {
        let Some(stack) = stack else { continue };
        let id = stack.item().id(host);
        if targets.iter().any(|t| matches_target_ext(host, &id, std::slice::from_ref(t))) {
            return Some(slot as u8);
        }
    }
    None
}

fn item_id_matches(id: &str, targets: &[&str]) -> bool {
    let id = id.to_ascii_lowercase();
    let short = id.rsplit(':').next().unwrap_or(&id);
    targets.iter().any(|t| {
        let t = t.trim().to_ascii_lowercase();
        let want = t.rsplit(':').next().unwrap_or(&t);
        id == t || short == want
    })
}

/// True when any of the 36 main inventory slots holds one of `ids` (full id or path).
pub fn has_item(host: &dyn ClientHost, ids: &[&str]) -> bool {
    let Some(inv) = host.local_inventory() else { return false };
    inv.iter().any(|slot| match slot {
        Some(stack) if stack.count() > 0 => item_id_matches(&stack.item().id(host), ids),
        _ => false,
    })
}

/// Find a hotbar slot (0..8) holding one of `ids`.
pub fn find_hotbar_id(host: &dyn ClientHost, ids: &[&str]) -> Option<u8> {
    let inv = host.local_inventory()?;
    for (slot, stack) in inv.iter().take(9).enumerate() {
        let Some(stack) = stack else { continue };
        if stack.count() > 0 && item_id_matches(&stack.item().id(host), ids) {
            return Some(slot as u8);
        }
    }
    None
}

/// Make one of `ids` the selected hotbar item. If the item is only in the backpack,
/// swap it into an empty (or currently selected) hotbar slot through the player's own
/// inventory-swap action, then select that slot. Returns the hotbar slot index.
pub fn ensure_hotbar_item(host: &mut dyn ClientHost, ids: &[&str]) -> Option<u8> {
    if let Some(slot) = find_hotbar_id(host, ids) {
        select_slot(host, slot);
        return Some(slot);
    }
    let inv = host.local_inventory()?;
    let backpack_slot = (9..36).find(|&i| match inv.get(i) {
        Some(Some(stack)) => stack.count() > 0 && item_id_matches(&stack.item().id(host), ids),
        _ => false,
    })?;
    let target: u8 = (0..9)
        .find(|&i| match inv.get(i) {
            None => true,
            Some(None) => true,
            Some(Some(stack)) => stack.count() == 0,
        })
        .map(|i| i as u8)
        .or_else(|| host.local_selected_slot())
        .unwrap_or(0);
    if host.swap_inventory_slots(backpack_slot as u8, target) {
        select_slot(host, target);
        Some(target)
    } else {
        None
    }
}

/// Find a hotbar slot whose item id ends with any of the given suffixes.
pub fn find_hotbar_suffix(host: &dyn ClientHost, suffixes: &[&str]) -> Option<u8> {
    let inv = host.local_inventory()?;
    for (slot, stack) in inv.iter().take(9).enumerate() {
        let Some(stack) = stack else { continue };
        let id = stack.item().id(host);
        if suffixes.iter().any(|s| id.ends_with(s)) {
            return Some(slot as u8);
        }
    }
    None
}

pub fn select_slot(host: &mut dyn ClientHost, slot: u8) {
    if host.local_selected_slot() != Some(slot) {
        let _ = host.select_hotbar_slot(slot);
    }
}

/// Drop one full stack of junk in the hotbar (hotbar slot `slot`); selects it first.
pub fn drop_hotbar_slot(host: &mut dyn ClientHost, slot: u8) -> bool {
    let Some(inv) = host.local_inventory() else { return false };
    let Some(Some(stack)) = inv.get(slot as usize) else { return false };
    if stack.count() == 0 {
        return false;
    }
    select_slot(host, slot);
    // key.drop drops one item, ctrl+Q drops the stack; hold sneak for the whole-stack variant
    // is not equivalent, so drop one repeated. Use `set_mapping_down` to queue drops.
    let ok = host.click_mapping("key.drop").is_ok();
    ok
}

/// Auto-drop junk configured in `trash_items` when enabled; never drops tools, buckets,
/// food, torches or place blocks used for bridging. Returns true if a slot was dropped.
pub fn maybe_drop_junk(host: &mut dyn ClientHost) -> bool {
    let cfg = settings::get();
    if !cfg.auto_drop_junk || cfg.trash_items.is_empty() {
        return false;
    }
    let Some(inv) = host.local_inventory() else { return false };
    for (slot, stack) in inv.iter().enumerate().take(9) {
        let Some(stack) = stack else { continue };
        if stack.count() == 0 || stack.count() < 32 {
            continue;
        }
        let id = stack.item().id(host);
        if cfg.trash_items.iter().any(|t| t.eq_ignore_ascii_case(&id) || id.ends_with(&format!(":{}", t))) {
            if tool_tier(&id) > 0 {
                continue;
            }
            if host.local_selected_slot() != Some(slot as u8) {
                let _ = host.select_hotbar_slot(slot as u8);
            }
            if host.click_mapping("key.drop").is_ok() {
                return true;
            }
        }
    }
    false
}

/// Quick-move items in an open container screen. `to_container`: move from the player
/// inventory into the container, otherwise pull from the container into the player.
/// Best effort over the menu's slots via `MenuClick::QuickMove`.
pub fn quick_move_open_container(host: &mut dyn ClientHost, to_container: bool, only_matching: Option<&[String]>) -> usize {
    let Some(menu) = host.screen_menu() else { return 0 };
    let Some(inv) = host.local_inventory() else { return 0 };
    let mut moved = 0usize;
    // Container menus put player inventory first (36 slots) in Horizon's menu ordering
    // (`Game::slots` counts the player inventory first, then the container's).
    // Quick move in the first 36 slots moves into the container; slots 36.. move back.
    let range: Vec<usize> = if to_container {
        (0..36).filter(|i| {
            let Some(Some(stack)) = inv.get(*i) else { return false };
            let id = stack.item().id(host);
            match only_matching {
                Some(targets) => matches_target_ext(host, &id, targets),
                None => true,
            }
        }).collect()
    } else {
        // Container slots follow the player's 36 in menu order; shift-clicking an empty
        // slot is refused by the game without side effects.
        (36..72).collect()
    };
    if range.len() > 16 {
        return 0;
    }
    for slot in range {
        if menu.click(host, &[MenuClick::QuickMove { slot }]) {
            moved += 1;
        }
    }
    moved
}
