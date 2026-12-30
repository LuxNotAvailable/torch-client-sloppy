# The mod API

How a converted mod's behaviour runs in this client. A mod's client code
(renderers, animations, payload handlers, screens) is ported to
Rust against this API, compiled to WebAssembly, and shipped inside its
`.torchmod` package as `plugin.wasm` (`TORCHMOD_FORMAT.md`). The client
loads it at run time in a sandbox. Nothing is compiled into the client, so
a package works for anyone whose client has the API version it targets.

The API is mod-neutral: it describes what any mod's client code needs (a
block entity's moving parts, its data, its neighbours), not one mod's
features. `docs/porting/` tells an agent how to port Java to it.

## Pieces

| Piece | Where | Role |
|---|---|---|
| Guest SDK | `crates/torch-mod-api` | The types and the `export_plugin!` macro a port is written against. Builds for `wasm32-unknown-unknown`. |
| Host | `src/modapi/` | Loads each package's `plugin.wasm` (wasmi, an interpreter: it runs on every platform the client does), feeds it data, draws what it returns. |
| Ports | `ports/<modid>/`, kept outside the repo (git-ignored) | One crate per mod; `torch-convert` builds it into the package. |
| Porting docs | `docs/porting/`, kept outside the repo | For the agent: the workflow, Java-to-API mappings, checks. |

## Design: describe once, animate natively

A plugin is never called per frame. It's called when something it draws
changes (a block entity appears, its data or block state changes, a
neighbour changes), and it answers with a description: the parts to draw,
each with a transform and an animation the client plays every frame in
native code (a spin at so many degrees per tick, a swing, a slide). A
spinning shaft costs one call when its speed changes, not one per frame.
This keeps the interpreter off the hot path and makes the API declarative,
which is also easier to port to and to check.

## Version 3

`api: 3` in a package manifest. The host loads only plugins whose
`torch_api()` is its own version: each version may reshape the views, so a
mod is re-converted for a new client. 2 added `host::player` and the slot
under the mouse in `KeyView`. 3 adds what Java's entity models read
(`EntityView`'s walk, head, age, hurt and death fields) and the
`animate_entity` hook that poses named parts each tick; stacks'
components (`ItemView::components`); a menu's items (`ScreenView::items`);
modifier keys in `KeyView`; and `f64` times in `path` and `turn`.

Plugins live for a connection: on a join or a server switch (a `login`
packet, which a proxy's switch also sends; not a respawn) each one that
was called is started afresh from its wasm, and the answers kept from the
last server (block and item tints) are dropped. A plugin turned off for
failing gets another chance there.

### Handlers

A plugin registers handlers in `init`:

| Handler | Registered for | Called | Returns |
|---|---|---|---|
| `block_entity` | block entity type ids (`create:kinetic`) | when one appears, its data (NBT) or its block state changes, a face neighbour's block state changes, or a modded block entity appears beside it | a `Rig` |
| `tick` | of those, the types in `ticking` | every client tick (20 a second) while the player is within 96 blocks | a `Rig`, after advancing the plugin's own state for that block entity |
| `entity_motion` | block entity types in `moves_entities` (`mymod:belt`) | every tick the local player stands on or in one | a `Motion`: `move_by` (moved with collision), then `steps` in order (`move`, `offset` (`setPos` relative, no collision), `velocity`, `on_ground`, `reset_fall`), then `velocity` |
| `entity` | entity type ids in `entities` (`mymod:biplane`) | when an entity of the type appears, and when its data or a `payload` changes it | a `Rig`, in the entity's own frame |
| `animate_entity` | of those, the types in `animated_entities` | every client tick while one is drawn within 96 blocks, as the tick ends | an `EntityPose`: transforms by part name (`Part::name`), Java's `setupAnim` |
| `payload` | the mod's packet channels in `channels` (`mymod:sync_state`) | each play-phase packet the server sends on one | a `Redraw`: entity ids and block entity positions whose rigs to ask for again |
| `block_tint` | block ids in `tinted_blocks` (`mymod:maple_leaves`) | once per block state, then kept | a `Tint`: `none`, `grass`, `foliage`, `dry_foliage`, `water` (the biome's colour, blended by position) or `color` (`0xRRGGBB`) |
| `block_model` | block entity types in `block_models` (`mymod:copycat`) | once per block state and data, then kept | the block's model as `BlockPart`s, quads cut from other blocks' models (below); an empty list draws nothing |
| `fluid` | source fluid ids in `fluids` (`mymod:honey`; its flowing form asks as it) | once per fluid, then kept | a `FluidLook` (`still`, `flowing`: block atlas sprites; `tint`: `0xRRGGBB`), or `null` to leave it to the client |
| `item_tints` | item ids in `tinted_items` (`mymod:custom_egg`) | once per item with no components (baked into its models), and once per distinct stack with components (kept, up to 512 stacks; cleared with the plugins) | the colours of its tint indices (`tintindex`), `0xRRGGBB` each |
| `screen` | menu type ids in `screens` (`mymod:press`) | when the menu opens, and when its data slots or slot count change | a `Screen`, or `null` for the client's plain grid |
| `screen_input` | its screens' input | a button pressed, a text field edited or submitted, a scroll bar moved, a key pressed | a `ScreenAnswer`: the `screen` from then on (or `null`), `consumed`, `close` |
| `key` | key bindings in `keys` (Java's `KeyMapping`s) | each press, in the world or in a modded menu | nothing; it tells the server with `host::send_to_server` |

The registration also lists:

- `replaces_block_model`: of those types, the ones whose block's own
  model the plugin draws instead (a spinning shaft). The client leaves
  those blocks' static models out of the terrain. A type not listed keeps
  its block model, and the plugin's parts draw over it (a tank's fluid).
  States the mod renders as `ENTITYBLOCK_ANIMATED` (a sliding door while it
  moves) never draw their block model once a plugin draws their type.
- `sees`: by type, NBT keys holding a block's position relative to the
  block entity (`{"mymod:signal": ["TargetTrack"]}`), or a list of
  compounds with `x`, `y` and `z` (a connector's wires; the first 64).
  `block_at` and `block_entity_at` answer for those blocks too, however
  far they are.
- `sprites`: textures the plugin's cuboids use that no block model does
  (a fluid's still sprite), so the client puts them in its atlas.
- `tinted_blocks`: blocks whose tinted model faces (`tintindex`) the
  plugin colours: Java's `BlockColor`. Without one, a modded block with
  tinted faces gets foliage, grass or water by its name.
- `fluids`: fluids whose looks the plugin gives: NeoForge's
  `IClientFluidTypeExtensions`. The client draws a modded fluid block
  (one the dump says renders invisible and holds a fluid) as vanilla draws
  water: heights, flow and faces, joining only the same fluid, in the
  translucent layer, tinted. Without a plugin it looks for the mod's
  textures by name (`fluid/<name>_still`, `block/<name>_flow`,
  `block/fluid/<name>/still`, ...), and a fluid with none doesn't draw.
- `tinted_items`: items whose tinted layers the plugin colours: Java's
  `ItemColor`, for its default stack. The colours become constant tints
  on every model in the item's definition that names none (icons, held
  items). Spawn eggs need no plugin: the converter writes their colours.

`tick` is Java's client-side `tick()`. A plugin keeps its own state per
block entity (keyed by `pos`) and advances it each tick: items gliding
along a belt, an arm reaching for its target, a handle turning. The client
blends each part between the ticks either side of the time it shows, as
Java's renderers lerp `prevX` to `x`, so motion is smooth between ticks.
That time trails the newest tick by two, the same for animations, so a
ticked part and a spinning one stay in step. Keep the
same parts in the same order while only their transforms change; a
different part list (an item arriving) draws afresh. `block_entity` is still
called when the server's data arrives: treat it as Java's `read`, and let
the next ticks carry on from it, as Java's client does between syncs.

To check a port's simulation against a real server, run the client with
`MC_MODAPI_TRACE=<file>`: each modded block entity view made from the
server's data (a `BlockEntityView`, with `time`) is appended to `file`, one
JSON line each. `torch-port-check --trace <file>` replays it: for each
ticking type it reads one update, ticks to the next, and reports how far
the parts drifted from what the next update draws.

`entity_motion` is a mod's movement handler for the local player
(Create's `BeltMovementHandler`). Players move themselves on the client, so
without it a belt carries everything but the player. It gets an
`EntityMotionView` (`block_entity`, plus `entity`: `pos`, `velocity`,
`width`, `height`, `on_ground`, `sneaking`); the client applies the answer
before the player's next move. Other entities need nothing: the server
moves them.

`payload` gets the channel and the raw bytes the mod's server side wrote;
`torch_mod_api::buf::Reader` reads them as Java's `FriendlyByteBuf` does
(VarInts, strings, block positions, UUIDs, network NBT as JSON). A plugin
keeps what a packet says in its own state (the plugin value lives for the
session, until a failed call restarts it) and reads it when the client asks
for the rigs the `Redraw` names. Payloads reach every plugin listing the
channel, in load order, then arrival order, on the network thread.

`entity` gets an `EntityView` (`{"type": ..., "id": ..., "width": ...,
"height": ..., "time": ..., "data": {...}, ...}`; the size is the type's
own), with what Java's models read: `limb_swing` and `limb_swing_amount`
(`WalkAnimationState`), `head_yaw` (relative to the body, `netHeadYaw`) and
`head_pitch`, `body_yaw`, `age` (`ageInTicks`: ticks tracked plus
`partial_tick`), `hurt_time`, `death_time`, `velocity` (blocks moved this
tick), `on_ground` and `baby`; angles in degrees. Its parts are in
the entity's frame: the origin at its feet, `+Z` the way it faces,
sixteenths of a block. The client places the rig at the entity every frame
and turns it by `body_yaw` (a living entity's `yBodyRot`, else its yaw);
animations play as on block entities.

`animate_entity` is the cheap path for a model that moves with its
entity: the rig is built once, and each tick the plugin answers only the
named parts' transforms (each replaces that part's `transform`; parts it
leaves out keep the rig's), from an `EntityView` as the tick ends
(`partial_tick` 1). The client blends each part between the last two
answers by the frame's partial tick, as Java lerps, so the pose stays in
step with the entity's interpolated position. Children (`parent`) follow
a posed part. An
entity a plugin draws loses the placeholder box. `data` holds the synced
entity data the client could read, by data index (numbers, booleans,
strings, positions, vectors, UUIDs, poses, NBT; item stacks, text and
particles are left out); a change asks for the rig again. State a mod
sends in its own packets comes through `payload`.

`block_tint` gets a `BlockStateView` (`{"block": ..., "props": {...}}`); it
can't depend on position or time, since the answer is kept per state.

`screen` is Java's `MenuScreens.register` plus the screen class. It gets a
`ScreenView` (`{"menu": ..., "title": ..., "extra": [...], "data": [...],
"slots": 38, "window": [427, 240], "player_start": 2, "items": [...],
"container_id": 7}`; the last is Java's `menu.containerId`):
`items` is what each slot holds (`ItemView`s, `null` empty), `extra` is the data NeoForge opened
the menu with (the buffer the mod's `IContainerFactory` reads, often a
block position; read it with `buf::Reader`), `data` the menu's
`ContainerData` slots by index (32; unsent ones read 0), `slots` how many
slots the server sent, `window` the GUI's size in GUI pixels (Java's
`getGuiScaledWidth`/`Height`, for screens that fit themselves to it),
`player_start` where the client found the player's 36 slots by matching
the inventory (`null` until it has; a menu may have slots after them, as
Sophisticated's upgrades, so lay out from it, not `slots - 36`). It
is asked again when any of those (items included) change, when a block entity
near the player or one touching it changes, or when a payload's `Redraw` says `screen` (state the
server sent). In `screen` and `screen_input`, `host::block_entity` answers for
the modded block entities within 12 blocks of the player (Java's
`menu.contentHolder`), `host::block` for them and the blocks touching them
(the fire under a pot) and `host::player` for the held item. It answers a
`Screen`, an `AbstractContainerScreen` in GUI pixels from its top left:

- `width`, `height`: `imageWidth`, `imageHeight`; the client centres it.
- `background`: `renderBg`'s blits in order, each `{"texture":
  "mymod:textures/gui/press.png", "x", "y", "u", "v", "width", "height",
  "texture_width": 256, "texture_height": 256}`. A GUI sprite is its file
  (`mymod:textures/gui/sprites/arrow.png`). Progress bars are blits sized
  from `data`, as `renderBg` computes them.
- `slots`: each menu slot's `x`, `y` (`Slot.x`/`y`) by slot index; `null`
  hides one. Player slots left off the end sit where vanilla puts them:
  the main rows from `x` 8, `y` `height - 82`, the hotbar 58 lower.
  `player_start`: where the player's 36 start, used only when the client
  found none (its match wins: a wrong start would sync the wrong slots
  into the inventory).
- `buttons`: `addRenderableWidget`'s buttons, drawn over the background
  and under the slots: `id` (the plugin's), `x`, `y`, `width`, `height`,
  and a `look` (blits; with none, vanilla's button showing `label`),
  `hover` (blits under the cursor), `label`, `tooltip` (lines) and
  `menu_button` (an id the client sends as vanilla's container button
  click, Java's `clickMenuButton`). A press first sends `menu_button`,
  then calls `screen_input`; a packet the mod's screen sends goes out
  with `host::send_to_server`. Toggles and tabs are buttons whose look the
  plugin changes in its answer.
- `text_fields`: `EditBox`es (`id`, `x`, `y`, `width`, `height`, `text`,
  `max_length`, `hint`, `bordered`). The client edits them; each change is
  a `text` input and Enter a `submit`. A different `text` in a later
  answer replaces what was typed (a cleared search).
- `scrolls`: scroll bars (`id`, the track's `x`, `y`, `width`, `height`,
  `value` of `0..=max`, `area` the wheel works over, `thumb` blits and
  `thumb_height`; vanilla's creative scroller when no `thumb`). The wheel
  or a drag moves it and reports a `scroll` input; the plugin answers the
  screen scrolled (its slots moved), as Java's panels lay themselves out.
- `overlay`: drawn over the slots and their items, in order: `blit`s,
  `fill`s (`x`, `y`, `width`, `height`, ARGB `color`) and `item`s (`item`,
  `count`, `x`, `y`, drawn as a slot would): `renderSlotOverlays`, ghost
  items, a tab's contents. `characters` (`x`, `y`, `grid`) is a mod's
  own fixed-width text, the `grid` as the `characters` geometry below.
- `plugin_slots`: menu slots whose clicks are the plugin's (Java handles
  them on the client: a filter's ghost slots). A click on one moves
  nothing and is a `slot_click` input.
- `raw_input`: the screen takes the keyboard whole, as a terminal does. Its
  value is the area (`x`, `y`, `width`, `height`) the mouse is reported
  over, all 0 for none. No bind but Escape acts there, and the inputs
  below marked "raw" come in place of `key`.
- `title_at`, `inventory_label_at` (default `[8, 6]` and
  `[8, height - 94]`), `hide_title`, `hide_inventory_label`, and `texts`
  (`renderLabels`'s other strings: `text`, `x`, `y`, `color`, `shadow`,
  `center` for `x` as the middle, `max_width` to cut a long one with `...`). Texts, tooltips, labels and hints that are
  language keys (after any `§` codes) are translated.

`screen_input` gets a `ScreenEvent` (`screen`, the `ScreenView`, and
`input`: `{"kind": "button", "id", "right", "shift", "ctrl"}`, `{"kind": "text",
"id", "text"}`, `{"kind": "submit", ...}`, `{"kind": "scroll", "id",
"value"}`, `{"kind": "slot_click", "slot", "right", "shift", "ctrl"}`,
`{"kind": "key", "key": "key.keyboard.escape", "shift", "ctrl"}` or
`{"kind": "closed"}`, Java's `removed`: sent once, whoever closed the screen;
send the packets `removed` sends and forget the screen's state there). Keys come while no text field has focus, before the client
acts on them: Java's `keyPressed`. Answer `consumed` to keep the client
from acting (Escape won't close), `close` to close the screen.

The raw inputs, only on a screen with `raw_input`: `{"kind": "raw_key",
"key", "down", "repeat", "shift", "ctrl", "alt"}` (`glfw_key` gives Java's
number), `{"kind": "char", "text"}` (`charTyped`), `{"kind": "paste",
"text"}` (the clipboard, for Ctrl+V), `{"kind": "mouse", "action", "button",
"x", "y"}` (`down`, `up`, `drag` or `{"wheel": 1.0}`; a drag follows its
button off the area) and `{"kind": "tick"}`, 20 times a second.

The client draws the background, the buttons, text fields and scroll
bars, then the slots and items, the overlay, then the labels, and
handles clicks as on vanilla menus. Shift-click isn't predicted (the mod's
`quickMoveStack` runs on the server; its answer moves the items). A menu
type no plugin registers opens as a plain grid: its slots nine to a row
over the inventory. Textures load on demand, up to 8 at once per screen, each
squeezed into a 256-pixel cell.

`keys` lists `KeyBinding`s: `name` (Java's, `keybind.mymod.open`; the
language names it and the options save it), `default` (`key.keyboard.b`,
`key.mouse.middle`, empty for none) and `category` (a translation key).
They show in Controls after vanilla's, rebindable. `key` gets a `KeyView`:
`name`; `shift`, `ctrl`, `alt` (held); `screen`, the open menu's type id
(`minecraft:inventory` for the player's own, `minecraft:generic_9x3`, a
mod's) or `null` in the world; in a menu, `slot`, the slot under the mouse
(`index`, its `item` as an `ItemView`, and `inventory_slot`, Java's
`Slot.getSlotIndex` when it's one of the player's).

An `ItemView` is `{"item", "count", "components"}`: `components` the
stack's data components by id as the client decoded them
(`{"minecraft:dyed_color": 3949738, "minecraft:custom_name": ...}`, left
out when none). A mod's own components are there too, read by
the shapes its package dumped (`TORCHMOD_FORMAT.md`, `components.json`):
records and pairs as arrays, stacks as `{"item", "count"}`, fixed bytes
as hex. One without a known shape is left out. `item_tints` is asked with the item alone, no
components, and that answer is baked into the item's models; a stack with
components (a dyed backpack's `sophisticatedcore:main_color`) is asked again
with them, and a different answer draws that stack (GUI, hands, dropped,
frames) with its own colours. What the crosshair is on, and the held items,
come from `host::player()`.
Keys reach plugins in the world and on menu screens (Java's
`AbstractContainerScreen`), not in other screens or while typing. A press
is Java's `while (KEY.consumeClick())` body: what Java
sends with `PacketDistributor.sendToServer` a plugin sends with
`host::send_to_server(channel, body)`, writing the body with
`torch_mod_api::buf::Writer` as the payload's `StreamCodec` writes it
(a `CompoundTag` with `w.nbt(&buf::Tag::compound([("action", "sort".into())]))`).
A plugin may send on its own namespace's channels and on its `channels`;
a library mod's channel (`sophisticatedcore:transfer_items` from the
backpacks plugin) goes in `channels`. Packets go out on the next client
tick, in order. A channel must be a valid resource location (lowercase), a
body at most 32767 bytes, and at most 1024 packets wait at once; others are
dropped and logged, since the server would kick the player.

Planned for later versions: HUD elements, item renderers.

### What a plugin gets: `BlockEntityView`

```json
{"type": "create:simple_kinetic", "pos": [10, 64, -3],
 "block": "create:shaft", "props": {"axis": "y", "waterlogged": "false"},
 "nbt": {"Speed": 32.0, "Network": {"Id": 12}}, "time": 120345}
```

- `nbt`: the block entity's data as the server sent it, NBT as JSON:
  compounds are objects, lists and arrays are arrays, numbers are numbers
  (their NBT type is dropped), strings are strings.
- `props`: the block state's properties; `block` its id.
- `time`: the game time, in ticks, when the view was made.
- `nbt_time`: the game time its `nbt` arrived. A view is made again with
  the same NBT when a neighbour changes, so time-based state in the NBT
  (an angle, an item's position) is as of `nbt_time`, not `time`.
- `day_time`: the time of day clock in ticks (Java's `getDayTime()`), which
  runs on past 24000. It moving doesn't ask for the rig again: a clock
  registers in `ticking`.

### A block's model cut from another's: `BlockPart`

Java's `BakedModel` over a material (a copycat). The view is the block
entity's type, block state and data, with no position: equal views share
one answer. Ask `host::block_quads` for the material's quads, cut and move
them (`ModelQuad::crop_and_move`), and answer them:

| Type | Fields |
|---|---|
| `BlockPart` | `block`, `props` (the block they're cut from: it gives the layer and tint), `quads` |
| `ModelQuad` | `from` (the index of the source quad, which gives sprite, tint and shading), `pos` (4 corners, in blocks), `uv` (4 texels, 0 to 16), `face`, `cull` (left out when the neighbour on this side covers it) |

The terrain mesher draws the parts in place of the block's own model.
Not done: a material's random variants (the first is used), textures that
connect between neighbours, hiding faces between two such blocks, and the
shader packs' voxel reflections. Pieces that move go in a rig as `quads`.

### What a plugin answers: `Rig`

```json
{"parts": [
  {"geometry": {"model": {"model": "create:block/shaft"}},
   "transform": {"pivot": [8, 8, 8], "rotate": [0, 0, 0]},
   "animation": {"spin": {"axis": [0, 1, 0], "pivot": [8, 8, 8],
                          "degrees_per_tick": 9.6, "phase": 0}}}
]}
```

A `Part` is geometry, a static transform, and an animation. Units are
sixteenths of a block (model units) from the block's corner; angles are
degrees.

Geometry:

| Kind | Fields | Use |
|---|---|---|
| `model` | `model` (a block model id), `x`, `y` (quarter turns, as a blockstate variant), `uvlock` | the mod's partial models: shafts, cogs, lids, arms |
| `block` | `block`, `props` | a whole block state's model (a carried block, a display) |
| `cuboid` | `from`, `to`, `texture` (a sprite id), `faces` (which of down, up, north, south, west, east), `tint` (ARGB), `uv` (optional rect in sixteenths), `tile` (the sprite a block at a time: the box cut at block edges, each piece showing the texels under it, as a model element would) | simple boxes: a tank's fluid (tiled), a gauge needle |
| `text` | `lines` (with `§` codes), `color` (ARGB), `shadow`, `glowing` | text as a sign draws it, readable from `+Z`, one font pixel a sixteenth: displays, nixie tubes, labels |
| `item` | `item` (an item id), `flat` (optional transform) | an item as Java's `ItemDisplayContext.FIXED` draws it: items on belts, depots, displays |
| `quads` | a `BlockPart` | quads cut from a block's model that move: a copycat shaft, a door. Corners in blocks, unlike the rest |
| `characters` | `texture` (the font's file), `texture_width`, `texture_height`, `width` and `height` of a character, `first`, `step`, `per_row` (where characters are in it), `columns`, `cells`, `palette`, `margin` | a mod's fixed-width text on coloured cells: a terminal in the world. Laid out as `text`, from the first cell's top left, unshaded. `cells` is a string, six hex digits a cell, row by row: the character, its colour and the one behind it, places in `palette` (ARGB; no alpha draws nothing). `margin` stretches the outer cells |
| `joint` | | nothing drawn: a frame for other parts to hang from |

An `item` is the item's model with its `fixed` display transform, centred
on the part's origin: the block's corner before the transform, so give
the transform a pivot of 0. `flat`, when given, replaces the transform
for an item whose model is a flat sprite (`item/generated`): Java's
renderers check `BakedModel.isGui3d()` and lay sprites down, and the
plugin can't see the model. A modded item draws from its package's
assets.

Transform, applied to the geometry in this order: scale about `pivot`,
rotate about `pivot` (X, then Y, then Z), translate.

Animation, played after the transform:

| Kind | Fields | Motion |
|---|---|---|
| `none` | | static |
| `spin` | `axis`, `pivot`, `degrees_per_tick`, `phase` | angle = `phase` + `degrees_per_tick` x ticks |
| `swing` | `axis`, `pivot`, `amplitude`, `period_ticks`, `phase` | angle = `amplitude` x sin(2 pi (ticks / `period_ticks`) + `phase`) |
| `slide` | `offset`, `period_ticks`, `phase` | moves to `offset` and back, a smooth (cosine) ping-pong |
| `path` | `points` (`[tick, x, y, z]`, game ticks and an offset) | straight legs between the points; held at the first before it and at the last after (an item gliding to a belt's end) |
| `turn` | `axis`, `pivot`, `keys` (`[tick, degrees]`) | an angle straight between keys, held past either end: a one-off turn (two keys), an eased one (a key a tick), a joint of an arm |

`path` and `turn` times are `f64` game ticks: `f32` can't tell ticks
apart past 2^24 (ten days of game time), so build them from
`view.nbt_time as f64`.

Parents (optional, `parent`: an earlier part's index): the part is placed
in that part's frame, after its animation and transform, so it follows
the parent's motion with its own on top. A jointed arm is a chain of
`joint` parts, each a static offset part and a turning one, with the
models hung from them; the client multiplies the chain each frame, so
the plugin keys each joint's angle (from Java's own angle maths) and is
called again only when the target changes.
The index counts from the rig's first part: a helper that returns its own
`Vec` for a rig that already has parts must add their number.

Retexture (optional, `retexture`: `{from: to}` sprite ids): quads drawn
from sprite `from` draw the same texels of `to` (Java's `Material` swaps:
a water wheel's wood).

Tint (optional, `tint`: `0xRRGGBB`): the whole part multiplied by a colour
(Java's `SuperByteBuffer.color`), for models, blocks and cuboids.

Ticks are the client's game time with the partial tick, so motion is
smooth between server updates.

Glow and layer (optional; models, blocks and cuboids): `glowing: true` draws
the part at full light, `layer` is `cutout` (the default), `translucent` or
`additive` (added to what's behind it). A client older than these draws the
part cut out and lit; the API version didn't change for them.

Scroll (optional, `scroll`): a texture moving across the part, Java's
`SpriteShiftEntry` with `shiftUVScrolling` (a belt's surface). Quads drawn
with sprite `from` draw from sprite `to` instead, at the same texel offset,
moved down `to` by `fract(per_tick x ticks + phase) x span` of its height.

| Field | Meaning |
|---|---|
| `from`, `to` | sprite ids; `to` is usually a taller strip, so the moved rect stays in it (past its end the host wraps to its top) |
| `per_tick` | cycles a tick; negative runs up |
| `phase` | cycles at tick 0 |
| `span` | the share of `to`'s height one cycle moves through |

No model names a scroll target, so declare `to` in `sprites`. The atlas
keeps a mod sprite taller than wide (and not animated) as stacked squares;
the host cuts quads at their edges and rebuilds the mesh per quarter texel
of offset.

### Helpers: vanilla's and Catnip's code in Rust

`use torch_mod_api::prelude::*;` brings in the API types and Rust copies
of the Java a client renderer or tick calls, with Java's behaviour (the
sine table, `Math.round`, `Direction` tie-breaks, `java.util.Random`), so
a port renames calls instead of rewriting them:

| Module | Java |
|---|---|
| `mc::mth` | `Mth` (`Mth::lerp`, `Mth::sin`, `Mth::wrap_degrees`, ...) |
| `mc::java` | `Math.round`/`signum`/`floorMod` where Rust differs (`JMath`), `Math.min`/`max` on floats, `java.util.Random` (`JavaRandom`), `RandomSource.create(seed)` and `forkPositional` (`RandomSource`), `String.hashCode` |
| `mc::direction` | `Direction`, `Direction.Axis`/`AxisDirection`/`Plane`, `Rotation`, `Mirror` |
| `mc::vec` | `Vec3`, `BlockPos`, `AABB` |
| `mc::pose` | `PoseStack`, JOML's `Quaternionf`, `com.mojang.math.Axis` (`MathAxis`), Flywheel's `TransformStack`, Catnip's `SuperByteBuffer`/`CachedBuffers`; ends in a `Part` |
| `mc::nbt` | `CompoundTag`/`ListTag` getters over `view.nbt` with Java's defaults, `NbtUtils`, Catnip's `NBTHelper`, `ItemStack` |
| `mc::color` | `FastColor.ARGB32`/`ABGR32`, Catnip's `Color` |
| `catnip` | `LerpedFloat` and `Chaser`, `PhysicalFloat`, `AngleHelper`, `VecHelper`, `DirectionHelper`, `Pointing`, `Iterate`, `AnimationFunctions`, `AnimationTickHolder` |

Names: `Class.methodName(a)` is `Class::method_name(a)`, `v.methodName(a)`
is `v.method_name(a)`. Java overloads by argument type get one name per
form: `translate(x, y, z)`/`translate_vec(v)`, `add(v)`/`add_xyz(x, y, z)`,
`rotate(q)`/`rotate_by(radians, axis)`/`rotate_degrees(degrees, axis)`,
`scale(f)`/`scale_xyz(x, y, z)`, `wrap_degrees` (float, double) and
`wrap_degrees_i` (int). `move` is a keyword: `AABB::move_by`,
`Motion::move_entity`.

Views read like Java's objects: `view.block_pos()`,
`view.direction("facing")` (`getValue(FACING)`), `view.axis("axis")`,
`view.flag("powered")`, `view.nbt.get_float("Speed")`,
`entity.get_bounding_box()`. A movement handler builds its `Motion` with
`m.move_entity(v)`, `m.set_delta_movement(v)`, `m.offset_pos(v)`,
`m.set_on_ground(b)` and `m.reset_fall_distance()`, in Java's order.

### Host functions (imports, module `torch`)

| Function | Does |
|---|---|
| `log(ptr, len)` | writes a UTF-8 line to the client log, tagged with the mod |
| `send(channel_ptr, channel_len, data_ptr, data_len)` | queues a packet to the server on `channel` (the mod's namespace or one of its `channels`; others are refused and logged), sent next tick |
| `block_at(x, y, z, out_ptr, out_cap) -> len` | the block at a position as JSON (`{"block": ..., "props": {...}}`), for connection logic; writes nothing and returns the needed length if `out_cap` is too small. It sees the blocks within 2 of the block entity (a copy made before the call); farther ones return 0 |
| `block_entity_at(x, y, z, out_ptr, out_cap) -> len` | the modded block entity at a position as JSON (`{"type": ..., "nbt": {...}}`), within the same 2 blocks or named by `sees`. Sized as `block_at` |
| `player(out_ptr, out_cap) -> len` | the local player as JSON (`PlayerView`: `pos`, `yaw`, `pitch`, `selected`, `main_hand`, `off_hand`, `sneaking`, and `hit`, Java's `hitResult`: `{"kind": "block", "pos", "face", "at"}` or `{"kind": "entity", "id", "at"}`), as this game tick began; 0 out of a world. Sized as `block_at` |
| `block_quads(state_ptr, state_len, out_ptr, out_cap) -> len` | the quads of a block state's model (`BlockStateView` in, `ModelQuad`s out), all sides; empty for an unknown block. Sized as `block_at` |

### ABI

Data crosses as UTF-8 JSON in the plugin's memory.

| Export | Signature | Does |
|---|---|---|
| `torch_api` | `() -> i32` | the API version the plugin was built for |
| `torch_alloc` | `(len: i32) -> i32` | a buffer the host writes input into |
| `torch_free` | `(ptr: i32, len: i32)` | frees a buffer from `torch_alloc` or a result |
| `torch_init` | `() -> i64` | the `Registration` JSON, as `ptr << 32 \| len` |
| `torch_block_entity` | `(ptr: i32, len: i32) -> i64` | a `BlockEntityView` in, a `Rig` out (same packing) |
| `torch_entity` | `(ptr: i32, len: i32) -> i64` | an `EntityView` in, a `Rig` out |
| `torch_animate_entity` | `(ptr: i32, len: i32) -> i64` | an `EntityView` in, an `EntityPose` out |
| `torch_payload` | `(ptr: i32, len: i32) -> i64` | the channel's length (u16, big-endian), the channel, then the data in; a `Redraw` out |
| `torch_block_tint` | `(ptr: i32, len: i32) -> i64` | a `BlockStateView` in, a `Tint` out |
| `torch_block_model` | `(ptr: i32, len: i32) -> i64` | a `BlockModelView` in, an array of `BlockPart` out |
| `torch_tick` | `(ptr: i32, len: i32) -> i64` | a `BlockEntityView` in, the `Rig` after one tick out |
| `torch_entity_motion` | `(ptr: i32, len: i32) -> i64` | an `EntityMotionView` in, a `Motion` out |
| `torch_fluid` | `(ptr: i32, len: i32) -> i64` | a `FluidView` (`{"fluid": ...}`) in, a `FluidLook` or `null` out |
| `torch_item_tints` | `(ptr: i32, len: i32) -> i64` | an `ItemView` (`{"item": ...}`) in, an array of colours out |
| `torch_screen` | `(ptr: i32, len: i32) -> i64` | a `ScreenView` in, a `Screen` or `null` out |
| `torch_key` | `(ptr: i32, len: i32) -> i64` | a `KeyView` in, `null` out |
| `torch_screen_input` | `(ptr: i32, len: i32) -> i64` | a `ScreenEvent` in, a `ScreenAnswer` out |

All but `torch_api`, `torch_alloc`, `torch_free` and `torch_init` are
optional: a plugin built before a hook existed lacks its export.

The SDK writes all of these; a port only implements the `Plugin` trait.

### Limits

- A call that runs past its fuel (a step budget) or traps is abandoned and
  logged, and the plugin restarts (`torch_init` again, its state lost): a
  trap leaves the guest's state broken. A block entity keeps its last rig.
  After 5 failed calls the plugin is off for the session.
- Memory is capped at 128 MiB; `log` keeps 64 lines a call.
- `ticking` and `replaces_block_model` only count for types the plugin owns
  (the first to list a type in `block_entities`).
- A plugin can't reach the file system or the network. Other plugins it
  reaches only through shared channels: each listing one reads its payloads.

## Where the data comes from

A modded block entity's type and data reach the client in chunk packets
and `block_entity_data`. azalea can't hold a modded block entity type, so
the last protocol hop takes modded ones out of those packets before azalea
reads them and hands them to `modapi` with the server's type id
(`protocol/v775.rs`).

A modded menu opens through NeoForge's `neoforge:advanced_open_screen`
payload; the 1.21.1 hop turns it into a plain `open_screen` and keeps its
extra data for the screen (`protocol/v767.rs`). azalea holds a modded menu
as `Menu::Modded`, sized by the first full content packet. Native-protocol (26.3) NeoForge servers don't go
through a hop yet; their modded block entities aren't captured.
