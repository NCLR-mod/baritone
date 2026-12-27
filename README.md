# Baritone (Horizon / NCLR port)

Port of [cabaletta/baritone](https://github.com/cabaletta/baritone) to the Horizon wasm mod API.
Original Java source is kept beside this project in `../baritone-src` for reference.

- Mod id: `baritone`
- Side: client
- Built with the new NCLR/Horizon API (`2da1c007d805b4090fc10812762944a3d1a59667`)
- License: LGPL-3.0-or-later (see `LICENSE`; original Baritone by cabaletta and contributors)

## Chat commands

Prefix with `#` (or `@` to force; common command words also work without a prefix, as in Baritone's chat control):

| Command | Behaviour |
| --- | --- |
| `#goto <x> <y> <z>` / `#goto <x> <z>` / `#goto <y>` | Go to a coordinate (supports `~` relative coordinates and `k`/`m` suffixes) |
| `#goto <block>` | Find the nearest loaded block (e.g. `diamond_ore`, `minecraft:oak_log`) and path to it |
| `#mine [count] <blocks...>` | Find nearby matching blocks, walk within reach, look at them and hold attack until broken |
| `#follow <player>` | Follow an online player by name |
| `#path` | Re-plan/start pathing to the current goal |
| `#stop` / `#cancel` / `#c` | Stop the current task |
| `#pause` / `#resume` / `#paused` | Pause/resume pathing |
| `#goal` / `#goal reset` / `#goal <y>` / `#goal <x> <z>` / `#goal <x> <y> <z>` | Set, clear or show a goal without pathing |
| `#thisway <distance>` | Set a goal in the current look direction |
| `#come` | Go to the camera entity position |
| `#surface` / `#top` | Climb to the highest standable surface above the player |
| `#version`, `#help` | Version / command list |

## Implementation

- `src/path.rs`: Baritone-style `GoalBlock`, `GoalXZ`, `GoalYLevel`, `GoalNear`, movement costs
  from `ActionCosts` (`WALK_ONE_BLOCK_COST`, `JUMP_ONE_BLOCK_COST`, fall costs, heuristic costs)
  and a binary-heap A* search with node/time limits and best-effort partial paths. Moves include:
  - flat/diagonal walking, 1-block jump/ascend, falls up to 3 blocks, straight down;
  - bridging: place a full block under the next cell to cross a missing floor;
  - pillar-up: jump and place a block under the feet to ascend vertically;
  - parkour jumps: sprint-jump across 1- or 2-block gaps onto a supported landing;
  - break-to-clear: mine blocks occupying the next feet/head cells (and ceilings for pillar-up).
- `src/world.rs`: client-level collision/floor/fluid queries via Horizon's
  `level.has_collisions`, block-state breakability/placeability via `host.block_states()`,
  bulk `client_block_states` block scanner, and target matching. Block scans are limited to
  columns in chunks the client currently holds (`client_surface_heights`).
- `src/lib.rs`: chat control, `#mine` / `#follow` processes, and path execution through
  `movement_input`, `set_local_rotation`, `set_mapping_down("key.attack")`,
  `select_hotbar_slot` and `send_use_item_on` for precise block placement.

## Current limits

- Block placement needs a full-cube placeable block (cobblestone, dirt, planks, ...) in the
  hotbar; partial blocks such as torches, slabs and flowers are skipped. Breaking uses the
  currently held item; it does not auto-select the best pickaxe/tool.
- World scans cover loaded chunks only, within 40 blocks horizontally and 24 blocks vertically
  (`#mine`; `#goto <block>`: 64 / 32).
- Lava is avoided; water is traversed with a cost penalty.
- Like Baritone's basic processes, the path executor drives movement input rather than teleporting.
