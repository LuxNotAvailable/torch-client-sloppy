# Vendored crates

Patched upstream crates, wired in through `[patch.crates-io]` (or path deps)
in `Cargo.toml`. Read this before opening `vendor/`; read the crate itself only
when debugging it.

| Crate | Upstream | Why vendored | Changed files |
|---|---|---|---|
| `azalea/` | azalea (git) | Real fork. Protocol, physics, inventory and registry changes the client needs. | ~120 files; see below |
| `simdnbt/` | crates.io | Bounds checks: overflow-safe length math, `skip` checks before moving. Malformed NBT can't read past the buffer. | `src/common.rs` (`read_with_u32_length`), `src/reader.rs` (`ensure_can_read`, `skip`) |
| `bevy_camera/` | 0.18.1 | Reason not recorded. Diff against the crates.io 0.18.1 source to find it. | unknown |

## azalea

Treat as our code. History: `git log -- vendor/azalea`. Main areas:

- `azalea-protocol`: packet changes (`c_add_entity` modded types,
  `c_move_entity_pos_rot`, `c_update_advancements`), bitsets.
- `azalea-physics`: scaffolding collision, ladders, crawl
  (`collision/world_collisions.rs`, `collision/blocks.rs`).
- `azalea-inventory`: components (paintings, bundles, trims), click
  prediction (`operations.rs`, `slot.rs`).
- `azalea-block`, `azalea-registry`: modded IDs past `MAX_STATE` (a modded
  state has no properties; `azalea-block-macros`; section
  updates keep one, `c_section_blocks_update`; property and shape-offset
  lookups are bounds-checked, `property/generate.rs`, `shape_offset.rs`;
  `azalea-physics` takes their shapes, speed factor and jump factor from
  `MODDED_SHAPES`, which the client fills from its packages,
  `collision/blocks.rs`, `collision/mod.rs` `block_speed_factor_for`,
  `lib.rs` `block_jump_factor`; `MODDED_IDS` lets
  the client give modded states compact ids while palettes and packets
  keep the server's, `block_state.rs`), regenerated
  tables (`tags/`, `builtin.rs`, `data.rs`).
- `azalea-entity`: metadata, inventory, particles.
- `azalea-client`: a configuration-phase custom payload triggers
  `ConfigCustomPayloadEvent`, so the NeoForge handshake answers before the
  next packet (`plugins/packet/config/`).
- `azalea-client`: `handle_walk` no longer stops a sprint; the vanilla stop
  rules in `local_player_ai_step` do (`plugins/movement.rs`).
- `azalea-client`: `ItemUseSlow`, set by the game each tick, scales input
  and blocks starting a sprint while an item is in use (`plugins/movement.rs`).
- `azalea-client`: closing a container empties the cursor, as the closed
  menu's carried stack goes with it (`plugins/inventory/mod.rs`).
- Modded menus: `c_open_screen` keeps a menu type azalea doesn't know as
  `modded_type` (like `c_add_entity`); `azalea-inventory-macros` add
  `Menu::Modded` (slots sized by the content packet, `fit`; player slots
  last unless `player` says), `MenuLocation::Modded`; quick-move isn't
  predicted for it (`operations.rs`); `MenuOpenedEvent.modded_type`, and
  closing a menu with no player slots yet keeps the inventory
  (`azalea-client/src/plugins/inventory/mod.rs`); the main hand of a
  menu with no slots yet reads from the player's menu
  (`azalea-entity/src/inventory.rs`, `get_equipment`); with no `player`
  given, its content packet places the player slots where they match the
  player's own (`place_modded_player_slots`, called from
  `handle_set_container_content_trigger`).
- Modded entities: a spawn with `modded_type` gets `ModdedEntity(raw)`
  and the size the client's `MODDED_DIMENSIONS` hook gives
  (`EntityBundle::modded`, `azalea-entity/src/plugin/components.rs`;
  `update_dimensions` leaves it); `MaybePickableEntityQuery` picks them
  (`azalea-client/src/plugins/interact/pick.rs`).
- `azalea-physics`: `ExternalPush` (`lib.rs`), set by the game each tick
  from a mod plugin's `entity_motion` (a belt carrying the player): `travel`
  applies its `PushStep`s in order (collision moves, `setPos` offsets,
  velocity, on-ground, fall reset) to the local player.
- Modded fluids: `FluidKind::Modded` and the client's `MODDED_FLUIDS`
  (`azalea-block/src/fluid_state.rs`): a modded state's fluid (a
  waterlogged one's water too) and its `FluidType` facts.
  `Physics::modded_fluid_heights` (`azalea-entity/src/lib.rs`).
  `azalea-physics` moves in one as NeoForge 1.21.1 does: height and push
  (`fluids.rs`, again after a move in `collision/mod.rs`), fall distance,
  swimming, `travel_in_fluid`'s water branch (`travel.rs`), jump and sink
  (`lib.rs`); a bucket's ray stops at its sources, not falling ones
  (`clip.rs`). Sprint rules: `azalea-client/src/plugins/movement.rs`.
- Vanilla water and lava (`azalea-block/src/fluid_state.rs`): levels 8 to
  15 are a full falling fluid, as `LiquidBlock.stateCache`, and a broken
  waterlogged block leaves a source, not falling water. A fluid under more
  of itself is a full block high (`FluidState.getHeight`):
  `azalea-physics/src/fluids.rs`, `azalea-entity/src/plugin/mod.rs`. Tests:
  `azalea-physics/tests/fluids.rs`, run in `vendor/azalea` with the root's
  toolchain (`cargo +nightly-2026-04-11 test -p azalea-physics`).
- Modded items go out under their raw id (`modded_kind`): creative slots
  (`UntrustedItemStack`, `slot.rs`) and click hashes (`HashedActualItem`,
  `s_container_click.rs`).
- `azalea-entity`: `MODDED_DIG` (`mining.rs`): `get_mine_progress_of`
  takes the state, so a modded one's destroy time, needs-tool and tool
  rule matches come from the client (packages, server tags); the mining
  plugin's three calls use it (`azalea-client/src/plugins/mining.rs`).
- `azalea-inventory`: `MODDED_DEFAULTS` (`slot.rs`): a modded stack's
  `get_component` reads the client's package defaults (tool, attributes,
  rarity...) before its stand-in's.
- `azalea-inventory`: `PotDecorations` hashes as Java's codec writes it
  (absent sides left out, `count` 1 left out), `components/mod.rs`.
- `azalea-client`: `queue_held_instant_mine` breaks instant blocks in the
  same tick while the game sets `HOLD_TO_MINE` (`plugins/mining.rs`).
- `azalea-client`: `ON_LOCAL_BREAK` is called with each predicted break
  before the world changes, so every local break plays its effects
  (`plugins/mining.rs`).
- `azalea-client`: the mining speed lookup uses
  `azalea_registry::data::Enchantment`, not the deprecated alias
  (`plugins/mining.rs`).
- `codegen/`: Python generators for the tables above. Edit these, then
  regenerate; never edit generated tables by hand.

Large generated files (skip unless the task is about their data):
`azalea-physics/src/collision/blocks.rs`, `azalea-registry/src/tags/*.rs`,
`azalea-inventory/src/default_components/generated.rs`,
`azalea-block/src/generated.rs`, `azalea-language/src/en_us.json`.
