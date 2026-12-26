# The `.torchmod` package

A converted mod, as `torch-convert` (a separate tool, not in this repo) writes it and
the client loads it from `<storage>/mods/`. One package per mod. It holds
only what the client reads, never the mod's Java, so a package converted
once works on any client and in any modpack that has that mod, and can be
handed to someone else.

The client never converts: it reads no jars and runs no mod code. Every
step that needs the mod's code happens in `torch-convert`.

## Layout

A zip archive, `<modid>-<version>.torchmod`:

| Path | Holds |
|---|---|
| `torchmod.json` | the manifest (below) |
| `assets/<namespace>/blockstates/`, `models/`, `items/`, `textures/`, `lang/`, `sounds/`, `geo/`, `animations/` | the mod's own assets, from its jar |
| `assets/<namespace>/sounds.json` | its sound events |
| `data/<namespace>/recipe/**.json`, `data/<namespace>/tags/item/**.json` | its recipes and item tags, from its jar, any namespace (below) |
| `assets/<namespace>/items/<item>.json` (written) | for each item a 1.21.1 jar gives only `models/item/<item>.json`: a 1.21.4 item definition pointing at that model (below) |
| `blocks.json` | the mod's blocks: properties, states, shapes, behaviour |
| `entities.json` | the mod's entity types and sizes, and GeckoLib models (below) |
| `client.json` | what the mod's client code draws: entity models and motion, chests, render types (below) |
| `items.json` | the mod's items (below) |
| `connected.json` | Create-style connected textures whose sheets the mod ships |
| `components.json` | the wire shapes of the mod's item data components (below) |
| `fluids.json` | how the mod's fluids move an entity: their `FluidType`s (below) |
| `creative_tabs.json` | the mod's creative tabs as its server built them (below) |
| `report.json` | what the conversion gave and what falls back (below); the client ignores it |
| `plugin.wasm` | ported client code against the mod API (`MOD_API.md`), built by `torch-convert --ports` |
| `PORTED.md` | what was ported, skipped and why (with `plugin.wasm`) |

Only the namespaces the manifest lists may appear under `assets/`, and
never `minecraft`: a mod package can't restyle vanilla. A namespace that
is only an asset folder (a bundled library's textures) carries assets but
no blocks, items or entities: those go to the package whose mod id owns
the namespace. At most 65535 entries: the client reads no zip64.

Models are plain block models: `torch-convert` rewrites those that need a
NeoForge loader. A `neoforge:composite` model becomes one with every
child's elements. A mod's own loader (Java that builds the model at
runtime, Sophisticated Backpacks' `backpack`) needs a recipe
(`crates/torch-convert/loaders/`, or a port's `loaders.json`): its model
becomes the default parts merged, and a blockstate using it a multipart
with a case per part and property. A loader with no recipe is left as it
is (it draws nothing) and reported. A `neoforge:obj` model becomes `torch_quads`, a list of
free quads beside (or instead of) `elements`:

```json
"torch_quads": [{"texture": "#side", "vertices": [[x, y, z, u, v], ...4]}]
```

Positions are in sixteenths of a block, UVs in sixteenths of the texture;
a triangle repeats its last corner. The variant's rotation turns them; they
cull against nothing.

Other NeoForge loaders become plain models too:

- `separate_transforms`: its `base` model. An item's `perspectives`
  (its look in one display context) are written as `<model>__<context>`
  models and become a `minecraft:display_context` select in its item
  definition.
- `item_layers`: an `item/generated` model with the same layers; a layer
  `render_types` makes translucent makes the model `render_type`
  translucent.
- `fluid_container` (a bucket showing its fluid): `item/generated` layers
  base, fluid, cover, the fluid layer tinted with the fluid's colour. A
  vanilla fluid in NeoForge's own bucket (`neoforge:item/bucket`, whose
  masks the client lacks) takes vanilla's filled bucket texture. A mod's
  fluid there gets the layer texture `torch:bucket_fluid/<ns>/<path>` (the
  fluid's id), which the client makes: the fluid's still sprite, tinted
  (its look, as in the world), where vanilla's `item/water_bucket` differs
  from `item/bucket`. A mod's own mask with a fluid whose colour isn't
  known draws without its fluid layer, and is reported.
- `empty`: a model with nothing in it.

What only an item definition can say is left in the model as
`"torch_item": {"perspectives": {"gui": "<model id>"}, "tints": [-1, rgb]}`
for the converter's item definitions; the client ignores it.

Emissive light stays NeoForge's: `"neoforge_data": {"block_light": 0-15,
"sky_light": 0-15, "ambient_occlusion": bool, "color": ARGB}` on an element
or a face (from the jar as written; a face's replaces its element's), on an
`item_layers` model (`"layers": {"<index>": {...}}`), and on a `torch_quads`
quad whose OBJ material's ambient colour (`Ka`) lights it (NeoForge's
`emissive_ambient`, on unless `false`): light = the colour's average x 15.
The client draws the face at that light or the world's, whichever is more,
times `color` (an int, or a hex string; its alpha is ignored), and without
smooth shading when `ambient_occlusion` is `false`. Under a shader pack this
works on blocks; items, entities and plugin parts take the world's light.

## Item definitions

Written for items with only a 1.21.1 item model. The model's `overrides`
(last match wins) become 1.21.4 nodes: `pull` a `use_duration`
`range_dispatch` (scale 0.05); `pulling`, `blocking`, `throwing` and
`tooting` a `using_item` condition; `charged` and `firework` a
`charge_type` select; `damage`, `custom_model_data`, `cooldown`, `time`
(daytime), `angle` (compass to spawn), `filled` (bundle) and `brushing`
range dispatches; `damaged`, `broken`, `cast` conditions; `lefthanded` a
`main_hand` select; `trim_type` a `trim_material` select by 1.21.1's
material index. A run of overrides on one predicate is one node. An
override needing a mod's own predicate (registered in its client code) is
left out, so the base model shows, and the converter reports it. Dumped
tints (spawn eggs) or `torch_item.tints` go on every model node.

## `torchmod.json`

```json
{
  "format": 1,
  "mod": {"id": "create", "version": "6.0.6", "name": "Create", "license": "MIT"},
  "namespaces": ["create"],
  "mods": [{"id": "create", "version": "6.0.6"}, {"id": "ponder", "version": "1.0.82"}],
  "source": {"file": "create-1.21.1-6.0.6.jar", "sha256": "..."},
  "game": {"minecraft": "1.21.1", "loader": "neoforge", "loader_version": "21.1.264"},
  "dependencies": ["flywheel", "ponder"],
  "converter": "torch-convert 0.1.0",
  "api": 0
}
```

- `format`: this document's version. The client refuses formats it
  doesn't know.
- `mods`: every mod in the jar, its own and nested (jar-in-jar) ones.
- `source.sha256`: the jar it came from, so a package can be matched to a
  mod download.
- `game`: the NeoForge the dump ran on, and the Minecraft version it is
  for (derived from it). Its blocks' state order is that version's; the
  client warns when the server's version differs.
- `dependencies`: mod ids that had to load for the dump. They need their
  own packages only if they add blocks.
- `mods[].version`: the version the running mod reported, else its toml's.
- `api`: the mod API version `plugin.wasm` was built for (`MOD_API.md`);
  `0` means no plugin. Informational: the client loads a plugin only when
  its `torch_api` export equals its own `API_VERSION`.

A newer package of the same mod id replaces the old one: `torch-convert`
deletes others in its output folder, and the converter app in the client's
mods folder.

## `blocks.json`

The dumper's format 1 (`crates/torch-convert/dumper/TorchDump.java`), cut
down to the mod's own blocks: those in its `namespaces`, and `minecraft:`
blocks past vanilla's that it ships a blockstate for (a backport's
`minecraft:pale_oak_log`). The client draws a `minecraft:` block its own
game version has as that vanilla block; it carries no assets for them.

- `blocks`: in the mod's registry order. Each has `name`, `properties`
  (`[name, [values in declared order]]`), `friction`, `speed_factor`,
  `jump_factor`, `explosion_resistance`, `sound`, `default` (the default
  state's index), `block_entity` (its block entity type, if it has one)
  and `states` in `getPossibleStates` order, each `[fact, value index per
  property]`.
- `facts`: shared per-state behaviour rows: `collision` and `outline`
  (indices into `shapes`, or `null` where the mod's shape needed a real
  level), `light`, `light_block`, `occludes`, `solid_render`, `render`
  (`MODEL`, `INVISIBLE`, `ENTITYBLOCK_ANIMATED`), `destroy_time`,
  `needs_tool`, `air`, `replaceable`, `block_entity`, `push`,
  `random_ticks`, `offset`, `fluid`.
- `shapes`: box lists, `[x0, y0, z0, x1, y1, z1]` in block units. Index 0
  is empty, 1 the full cube.

`fluid` is `{type, amount, source}`: the fluid's id, 1 to 8, and whether
it's a source. Amount 8 that isn't a source is the falling fluid
(`LiquidBlock` levels 8 to 15).

## `fluids.json`

Each of the mod's fluids by id, from its `FluidType` (`FluidFacts.java`):

```json
{"create:flowing_honey": {"source": "create:honey", "type": "create:honey",
  "motion_scale": 0.014, "can_push": true, "can_swim": true, "can_drown": true,
  "can_extinguish": false, "fall_distance_modifier": 0.5, "viscosity": 2000,
  "density": 1400, "temperature": 300, "light": 0, "custom_move": false, "sounds": {}}}
```

- `source`: its still form. `type`: its `FluidType`; heights and flow add
  up by type, and `minecraft:water` makes it water.
- `custom_move`: the mod overrides `move`, so its movement is Java code;
  the client warns and moves the player as in water.
- `sounds`: by `SoundAction` (`bucket_fill`, `bucket_empty`,
  `fluid_vaporize`, `cauldron_drip`). NeoForge has no splash, swim or
  ambient action, and plays none in a modded fluid.
- The client reads the movement facts (`source` to `can_swim`,
  `can_extinguish`, `fall_distance_modifier`, `custom_move`); the server
  handles drowning. A package without the file gets `FluidType.Properties`'
  defaults.

Fog isn't here: it's client code (`IClientFluidTypeExtensions`'
`modifyFogColor`, `modifyFogRender`, `getRenderOverlayTexture`). The client
fogs a modded fluid like water, in its still sprite's average colour times
its tint.

## `items.json`

The dump's items in the mod's namespaces, each with `name` and what the
client reads: `max_stack` (1..=99, default 64), `max_damage`,
`use_animation` (`eat`, `drink`, `block`, `bow`, `spear`, `crossbow`,
`spyglass`, `toot_horn`, `brush`), `use_ticks`, `food`
(`{"can_always_eat": bool}`). `block` and `tints` (spawn egg colours,
turned into item definitions) are for `torch-convert`; the client ignores
them.

- `components`: the default stack's data components, keyed by type id,
  each as its 1.21.1 codec writes it (so `generic.`-prefixed attribute
  names, and tool rules naming `#tags`). Those every item has unchanged
  (`DataComponents.COMMON_ITEM_COMPONENTS`: stack size 64, common rarity,
  no lore, enchantments or modifiers) are left out, as are components
  with no codec. `attribute_modifiers` is NeoForge's
  `getAttributeModifiers()`, so code overrides count. The client reads
  `minecraft:tool` (mining speed, correct tool for drops; tags through
  the server's), `attribute_modifiers` (tooltips), `rarity`,
  `enchantment_glint_override`, `food`, `max_stack_size`, `max_damage`.
  ```json
  "components": {"minecraft:rarity": "uncommon",
    "minecraft:tool": {"rules": [{"blocks": "#minecraft:incorrect_for_iron_tool", "correct_for_drops": false},
                                 {"blocks": "#farmersdelight:mineable/knife", "speed": 6.0, "correct_for_drops": true}]},
    "minecraft:attribute_modifiers": {"modifiers": [{"type": "minecraft:generic.attack_damage",
      "id": "minecraft:base_attack_damage", "amount": 2.5, "operation": "add_value", "slot": "mainhand"}]}}
  ```
- `armor`: a worn `ArmorItem` (not animal armour): `material`, `slot`
  (`head`, `chest`, `legs`, `feet`), `layers` (`[{"texture":
  "ns:textures/models/armor/x_layer_1.png", "dyeable": bool}]`, the
  texture that slot draws, after NeoForge's `getArmorTexture`), and
  `asset`, the equipment asset `torch-convert` wrote for it. An item drawn
  by code (GeckoLib) has empty `layers` and no `asset`; the client draws
  no layer for it.

`torch-convert` writes each material's layers as a 1.21.4 equipment asset,
`assets/<ns>/equipment/<material>.json` (`humanoid` from the outer
pieces, `humanoid_leggings` from leggings; dyeable layers undyed
`-6265536`), with the textures copied to
`textures/entity/equipment/humanoid[_leggings]/<material>[_<layer>].png`;
a vanilla texture is named, not copied (`minecraft:iron`). A piece whose
textures differ from its material's gets an asset named after itself.

## `entities.json`

The dump's entity types in the mod's namespaces: `name`, `width`,
`height`, `eye_height` (sizing the placeholder box, hitbox and name tag).
In a jar that ships GeckoLib models (`*.geo.json`), each type also gets
`geo`, or `geo_miss` (why not, also in the converter's output):

```json
{"name": "bugs:beetle", "width": 0.8, "height": 0.6,
 "geo": {"model": "bugs:geo/entity/beetle.geo.json",
         "texture": "bugs:textures/entity/beetle.png",
         "animation": "bugs:animations/entity/beetle.animation.json"}}
```

Found as GeckoLib's `DefaultedEntityGeoModel` names them
(`geo/entity/<path>.geo.json`, `animations/entity/<path>.animation.json`,
`textures/entity/<path>.png`), else without `entity/`, else the only file
of that name under the folder. `animation` may be `null` (drawn still); no
model or texture is a miss (stays a box). The client
(`entities::geckolib`) draws the model in place of the box, unless a
plugin draws the type: `idle`, `walk`/`move`/`run`, `attack`, `death`
animations by name, a `head` bone following the look. Locations with `..`
or characters outside `[a-z0-9_.-/]` are ignored.

`client.json`'s `geo` (the mod's own `GeoModel` answers) wins over these
names, for entities, items and armour. An item whose model ends at
`builtin/entity` draws its GeckoLib model (`client.json`'s, else
`geo/item/<path>.geo.json` with `textures/item/<path>.png`) in its idle
pose, placed as `GeoItemRenderer` does, through the model's `display`
transforms. With no GeckoLib model it draws `textures/<model path>.png` as a
flat sprite, as its icon does. An armour piece (`client.json`'s, else `geo/armor/<path>` with
`textures/armor/` or `textures/models/armor/<path>.png`) hangs its
`armorHead`, `armorBody`, ... bones on the wearer's humanoid parts, one
slot each. Players wear them too, in place of the vanilla layer. Per-face UV
cubes show on players only (mobs log them once). A missing animation file leaves a model still.

## `client.json`

What the mod's own client code knows, read off a running client. The client
reads these keys (`entities::dumped`); it ignores the others. Every one is
optional, and an entry that doesn't read, or passes the client's caps, is
left out alone.

```json
{"layers": {"pets:otter#main": {"tex": [64, 32], "root": PART}},
 "entities": {"pets:otter": {"renderer": ["...", "...LivingEntityRenderer"],
   "model": ["..."], "layer": "pets:otter#main",
   "texture": "pets:textures/entity/otter.png",
   "scale": 1.0, "shadow": 0.5, "motion": MOTION}},
 "block_entities": {"wood:chest": {"base": "chest",
   "textures": {"single": "wood:entity/chest/ash", "left": "...", "right": "..."}}},
 "item_renderers": ["wood:ash_chest"],
 "render_types": {"wood:pane": "translucent"}}
```

- `PART`: `pose` (`[x, y, z, rx, ry, rz]`), `cubes` (`o`, `size`, `uv`,
  `grow`, `mirror`, `faces`, all of them when absent) and `children` by
  name, in `ModelPart`'s units (1/16 block, y down, radians).
- `renderer`, `model`: the class and its superclasses. A
  `LivingEntityRenderer` stands its model at 1.501 and gets health, hurt and
  death; any other has its lowest point put on the ground, a
  `BoatRenderer` as vanilla's boats.
- `ageable`, `baby_data`, `baby`: how it draws a baby (their fields are
  below). Without `baby` it halves; without `ageable`, an `Ageable` model
  counts, by synced index 16.
- `variants`: up to 256 looks. One with a `layer` of another shape draws
  that model. A look whose picture is missing, or not `tex`'s shape,
  keeps the entity's own.
- `MOTION`: `setupAnim` sampled. Paths are part names joined by `/`, a
  sample is `[x, y, z, rx, ry, rz, sx, sy, sz]`. `rest`: one sample per part;
  `walk`: `period` and `parts`, each a list of samples over the period at
  full speed; `head_yaw`, `head_pitch`: at +30 degrees; `idle`: `ticks` and
  `parts`. Each adds its difference from `rest`.
- An entity type a plugin or a GeckoLib model draws ignores its entry here.
- `render_types` counts for a block whose model names no `render_type`; only
  `translucent` changes anything.
- `block_entities`: `base` `chest` draws as a chest, `sign` and
  `hanging_sign` as a board from the first of its `layers`. A renderer with
  no `base` over `minecraft:chest#main` is a chest with vanilla's textures.
  `textures.blocks` gives a texture per block id; `single` serves the rest.
  Packages' `blocks` for one type add up; `minecraft:sign` and
  `minecraft:hanging_sign` take only those, for mods' own blocks.
  A sign type's text is read as vanilla's, from the block entity's data.
- Vanilla textures go by their 1.21.1 names; the client finds the ones that
  moved since, and lays out signs as 1.21.1 did (`platform/moved.rs`).
- An item in `item_renderers` whose block is a chest draws as that chest.
- `geo`: `{"entities": {id: GEO}, "items": ..., "armor": ..., "blocks": ...}`,
  the GeckoLib files the mod's own `GeoModel` names, `blocks` by block
  entity type (not drawn yet). `GEO` is `entities.json`'s `geo`, whose
  entry it beats, with `head`: whether the model turns its head.

`torch-convert` writes it from a second dump (`client.rs`,
`dumper/client/`): NeoForge's client with the same jars, no window or GL,
under a launch target of its own that runs the dumper in place of datagen.
A mod that breaks that start is left out and it runs again (four starts at
most); if it still fails, packages have no `client.json`. How it fills the
file:

- `layers`: the mod's own, and every layer its renderers draw, whoever's
  (`minecraft:wolf#main` for a wolf reskin, with 1.21.1's geometry). A
  cube's `tex_scale` `[u, v]`, when not 1, multiplies `tex` for its UVs (a
  cape's). A picture of another size than `tex` stretches over it.
- `layer` is the baked layer whose parts the model holds. `texture` and
  `motion` come from a fresh adult entity standing still (in the air if it
  flies); a texture that is no file (an atlas) is left out, as is anything
  that needed a real client. `scale` is `LivingEntityRenderer.scale`'s.
- Samples are 32 a cycle. `period` and `ticks` are the motion's own when it
  repeats sooner than 18.8628 and 64; one that never repeats has its start
  blended out of its end. A part the model hides or never
  draws (a boat's `water_patch`) has scale 0. Path `""` is
  the layer's root. Models that ease toward a pose are sampled settled. The
  age argument is the renderer's `getBob`, so a wolf's tail stays put.
- A boat's `layer` is the one of the wood a fresh boat has.
- `ageable`: the entity has a baby form; `baby_data`: the synced boolean
  that says it is one (1.21.1's index), absent when none does.
- `baby`: `parts` `{path: [s, x, y, z]}`, where the same model puts a baby's
  part: `s * p + (x, y, z)`, `p` as the adult draws it, in model space (1/16
  block), so on the left of the part's whole matrix. Measured from the
  points drawn, so any model's way counts. An entry covers the children
  until one has its own; a part under none isn't drawn; `""` is the root.
  `scale`, `texture` and `rest` (absolute samples) only where they differ.
- `variants`: `[{"data": 17, "values": {"morpho": {"texture": ..., "layer":
  ...}}}]`, a synced field the look comes from, by its value: a string, a
  number, `true`/`false`, an enum's ordinal. With `bit`, `true` is that bit
  of a byte. `layer` only when it differs; an unlisted value looks like the
  entity itself. Found by trying values one field at a time, numbers up to
  31: a look that needs two fields, or a registry entry, is missed.
- `block_entities.textures` are files (`wood:textures/entity/chest/ash.png`).
  Signs, beds and shulker boxes: `single` when all the type's blocks share
  it, else `blocks`. A vanilla type (`minecraft:sign`) is written when the
  mod's blocks use it, with their `blocks` alone. `base`: `chest`, `sign`, `hanging_sign`, `bed`, `skull`,
  `banner`, `shulker`, by the vanilla renderer it extends.
- `geo` asks GeckoLib's renderers by reflection, each with a fresh entity,
  stack or block entity; a model that needs more than that has no entry.
- Also written, unused by the client so far: `extra_layers` (an entity's
  render layer classes), a block entity's `renderer` and `layers`,
  `item_properties` (an item's predicates), `particles` (`sprite` or
  `special`), `menus` (its screen's class), `keys` (`name`, `default`,
  `category`) and `animations` (`<class>.<field>`: `length`, `loop`,
  `bones`, whose keys are vanilla `Keyframe`s: seconds, then an offset to
  position, rotation or scale - 1, then `linear` or `catmullrom`).

## `report.json`

For people and tools, never read by the client: `name`, `version`, `file`,
`license`, `all_rights_reserved`, `ported_code`; `missing_mods` (required,
not given); `not_read` (`server`, `client`: why that dump ran without the
mod, so its blocks or looks are missing); `converted` (counts); and
`fallbacks`, each `{id: name}` and there only when not empty:

- `creatures_as_boxes`, `other_entities_as_boxes`: no model to draw.
- `items_drawn_by_code`, `block_renderers`: the mod's code draws them; the
  plain model shows. An id the port's `plugin.wasm` names isn't listed.
- `model_loaders`: `{loader: [models]}` with no recipe, drawn as nothing;
  `models_in_part`: `{model: why}`.
- `item_predicates`: `{item: {name, predicates}}`, overrides never chosen.

The same in a player's words, for all packages of a run, is the output
folder's `Conversion summary.txt`.

## `connected.json`

Create's connected textures (its addons' too), as `CTSpriteShifter` made
them:

```json
[{"original": "create:block/andesite_casing",
  "connected": "create:block/andesite_casing_connected",
  "type": "create:omnidirectional", "sheet": 8}]
```

A face showing `original` takes a tile of the `connected` sheet
(`sheet` x `sheet` tiles, row by row), picked by `type` from which
neighbours are the same block: Create's `AllCTTypes` (`horizontal`,
`horizontal_kryppers`, `vertical`, `omnidirectional`, `roof`, `roof_stair`,
`cross`, `rectangle`). A package lists the ones whose sheet it ships.

## `components.json`

Each of the mod's item data components, by id, with the shape its
network `StreamCodec` writes (`dumper/ComponentShapes.java`):

```json
{"sophisticatedcore:storage_uuid": {"record": ["long", "long"]},
 "sophisticatedcore:fluid_filters": {"list": "fluid"},
 "sophisticatedbackpacks:target_slots": {"map": ["int", "varint"], "count": "int"},
 "create:attribute_filter_matched_attributes": "unknown"}
```

Leaves: `unit` (no bytes), `bool`, `byte`, `short`, `int`, `float`,
`long`, `double` (big-endian), `varint`, `varlong`, `string` and `bytes`
(a varint length, then that many bytes), `nbt` (a network tag),
`stack` (an optional item stack), `fluid` (NeoForge's optional fluid
stack), `patch` (a component patch), `holder_set` (vanilla's
`HolderSet` codec) and `unknown`.
Wrappers, one key each: `{"fixed": n}` (n bytes), `{"optional": s}` (a
flag, then `s` when it's set), `{"list": s}` (a count, then that many),
`{"map": [k, v]}` (a count, then pairs), `{"either": [l, r]}` (a flag:
`l` when set, else `r`), `{"holder": s}` (a varint id + 1, or 0 and an
inline `s`) and `{"record": [s, ...]}` (each in order). A list or map
with `"count": "int"` has a 4-byte count, not a varint.

The dumper knows vanilla's and NeoForge's codec constants and factories
(`ByteBufCodecs`, `StreamCodec.composite`, `NeoForgeStreamCodecs`, the
stack codecs) by identity. A codec built some other way (a mod's own
helper) is decoded over test bytes, its parts swapped for markers, to
see which of these layouts it reads; a decoder fitting none, or with any
part unknown, is `unknown`. Torch's connection is NeoForge's, so a
`connectionAware` codec is its NeoForge side. Enums read as `varlong`
(their varint ordinal, read leniently).

The client reads each modded component by its shape and hands its value
to plugins as JSON under its id (`ItemView::components`; records and
pairs are arrays, stacks `{"item", "count"}`, fixed bytes hex). An `unknown` one
(or one no package names) is guessed from the bytes, and each guess is
logged once: a wrong guess misreads the stacks after it.

## `creative_tabs.json`

The mod's creative tabs as the dump server built them (`displayItems` and
`BuildCreativeModeTabContentsEvent` run server-side), in NeoForge's tab
order:

```json
[{"id": "createdeco:bricks_tab", "title": "itemGroup.createdeco.bricks_tab",
  "icon": "createdeco:blue_bricks", "items": ["createdeco:blue_bricks", "..."]}]
```

`title` is the name's translation key, or its text when it isn't one.
`items` are item ids in the tab's order, once each (stacks that differ
only in components collapse). A tab whose contents need client code is
left out and reported. The client shows each tab cut to the items the
server has; items no package tab holds go in one tab per namespace.

## Recipes and item tags

`torch-convert` keeps every `data/<namespace>/recipe/**.json` and
`data/<namespace>/tags/item/**.json` in the jar, as the jar has them
(1.21.1 shapes: `{"item": ...}`, `{"tag": ...}`, `"result": {"id", "count"}`).
Any namespace: a mod adds to `c:` and `minecraft:` tags, and its
`data/minecraft/recipe/` files replace vanilla's. Nothing else under
`data/` is kept, and `data/` claims no namespace.

The client's recipe viewer (`items::recipe_index`) reads them after
vanilla's: a recipe replaces one of the same id (`minecraft:` ids bare,
others `<ns>:<path>`), a tag adds to one of the same name unless it says
`"replace": true`. The server's item tags win over both (its datapacks,
and NeoForge's own `c:` tags, which no mod jar ships). A recipe whose
`neoforge:conditions` name a mod or item the server doesn't have is left out.

Vanilla types (`crafting_shaped`, `crafting_shapeless`, `smelting`,
`blasting`, `smoking`, `campfire_cooking`, `stonecutting`,
`smithing_transform`, `smithing_trim`) show as vanilla's; one with an
ingredient no known item fits is left out. A mod's own type
(`create:mixing`) shows as an "inputs -> outputs" card: inputs from
`pattern`/`key`, or `ingredients`, `ingredient`, `inputs`, `input`, `tool`,
`container`; outputs from `results`, `result`, `outputs` or `output`
(`id` or `item`, `count`, Farmer's Delight's `{"item": {...}}`). Fluids
(an `amount` or `fluid`) are left out. Its tab is named by the first
translation of `<ns>.recipe.<path>`, `jei.<ns>.<path>`,
`recipe_type.<ns>.<path>`, `emi.category.<ns>.<path>` or
`gui.jei.category.<ns>.<path>`, else the type's id, and shows its first
recipe's output.

A 1.21.1 server's `update_recipes` isn't read: a mod's type writes itself
with no length, so the list stops at the first one. A recipe only a
server datapack adds doesn't show.

## How the client uses it

A server's registry sync names every block in its own id order. Vanilla's
come first; each modded block's states follow the ones before it. The
client adds up each modded block's state count from the packages, in the
server's order, which gives every modded state its id. A server block no
package has ends the count there: its states and every block's after it
stay stand-ins, and the log names the missing block.
