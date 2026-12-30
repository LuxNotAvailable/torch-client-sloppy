//! The mod API's host (`docs/MOD_API.md`): runs the `plugin.wasm` a
//! converted mod's package carries (its ported client code) and draws what
//! it describes. Plugins answer when something changes (`store::tick`);
//! the client plays their animations every frame (`render`).
//!
//! The guest side, and the types both sides share, are
//! `crates/torch-mod-api`. A new connection starts every plugin afresh
//! ([`reset_plugins`]).

pub mod block_models;
mod render;
mod runtime;
pub mod screens;
pub mod store;

use std::collections::HashMap;

use parking_lot::{Mutex, RwLock};

pub use render::plugin;

struct Loaded {
    name: String,
    runtime: runtime::Runtime,
    /// Its `plugin.wasm`, to start it afresh after a failed call.
    wasm: Vec<u8>,
    /// Calls that failed; at `MAX_FAILURES` the plugin is off.
    failures: u32,
    /// Called since it last started: a reset has state to drop.
    used: bool,
}

/// Failed calls after which a plugin is off for the session: a stuck one
/// burns its whole fuel on every call.
const MAX_FAILURES: u32 = 5;

impl Loaded {
    /// Runs `call` unless the plugin is off; a failure is logged as `what`
    /// and restarts the plugin, since a trap leaves its state broken (a
    /// held `RefCell`, a half-done allocation).
    fn run<T>(
        &mut self,
        what: impl FnOnce() -> String,
        call: impl FnOnce(&mut runtime::Runtime) -> Result<T, String>,
    ) -> Option<T> {
        if self.failures >= MAX_FAILURES {
            return None;
        }
        self.used = true;
        match call(&mut self.runtime) {
            Ok(value) => Some(value),
            Err(e) => {
                self.failures += 1;
                crate::log_warn!("modapi", "{}: {}: {e}", self.name, what());
                if self.failures == MAX_FAILURES {
                    crate::log_warn!(
                        "modapi",
                        "{}: turned off after {MAX_FAILURES} failed calls",
                        self.name
                    );
                } else {
                    self.restart();
                }
                None
            }
        }
    }

    /// A fresh instance from its wasm: all its state gone.
    fn restart(&mut self) {
        match runtime::Runtime::load(&self.name, &self.wasm) {
            Ok(fresh) => {
                self.runtime = fresh;
                self.used = false;
            }
            Err(e) => {
                crate::log_warn!("modapi", "{}: restart failed: {e}", self.name);
                self.failures = MAX_FAILURES;
            }
        }
    }
}

/// The loaded plugins and what each registered. The routes are fixed at
/// `load`; each plugin has its own lock, so lookups and other plugins don't
/// wait behind a running one.
#[derive(Default)]
struct Plugins {
    loaded: Vec<Mutex<Loaded>>,
    /// Block entity type id to the plugin that draws it.
    block_entities: HashMap<String, usize>,
    /// Types whose block model their plugin draws instead.
    replaces_block_model: std::collections::HashSet<String>,
    /// Sprites plugins draw that block models don't use.
    sprites: Vec<String>,
    /// Block id to the plugin that tints it.
    tinted: HashMap<String, usize>,
    /// Entity type id to the plugin that draws it.
    entities: HashMap<String, usize>,
    /// Of those, the types their plugin poses every tick.
    animated: std::collections::HashSet<String>,
    /// Mod packet channel to the plugins that list it, in load order.
    channels: HashMap<String, Vec<usize>>,
    /// Menu type id to the plugin that draws its screen.
    screens: HashMap<String, usize>,
    /// Item id to the plugin that tints it.
    tinted_items: HashMap<String, usize>,
    /// Fluid id to the plugin that gives its look.
    fluids: HashMap<String, usize>,
    /// Block entity types their plugin simulates every client tick.
    ticking: std::collections::HashSet<String>,
    /// Block entity type to the plugin that builds its block's model.
    block_models: HashMap<String, usize>,
    /// Block entity type to the NBT keys naming blocks its plugin sees.
    sees: HashMap<String, Vec<String>>,
    /// Block entity type to the plugin that moves entities on it.
    movers: HashMap<String, usize>,
    /// Key binding name to the plugin that bound it, in load order.
    keys: Vec<(torch_mod_api::KeyBinding, usize)>,
    /// Item tints asked so far.
    item_tints: Mutex<HashMap<String, Vec<u32>>>,
    /// Per-stack tints asked so far, by item and its components' JSON.
    stack_tints: Mutex<HashMap<(String, String), Vec<u32>>>,
    /// Tints asked so far, by modded table generation and state id.
    tints: Mutex<HashMap<(u32, u16), torch_mod_api::Tint>>,
}

impl Plugins {
    /// Runs `call` on plugin `index` (see `Loaded::run`).
    fn run<T>(
        &self,
        index: usize,
        what: impl FnOnce() -> String,
        call: impl FnOnce(&mut runtime::Runtime) -> Result<T, String>,
    ) -> Option<T> {
        self.loaded.get(index)?.lock().run(what, call)
    }
}

/// Whether a plugin draws `block_entity`'s block in place of its model.
pub fn replaces_block_model(block_entity: &str) -> bool {
    PLUGINS.read().replaces_block_model.contains(block_entity)
}

/// Whether a plugin builds the model of `block_entity`'s block
/// ([`block_models`]).
pub fn models_block(block_entity: &str) -> bool {
    PLUGINS.read().block_models.contains_key(block_entity)
}

/// The parts of a block's model, from the plugin that builds it.
fn block_model(view: &torch_mod_api::BlockModelView) -> Option<Vec<torch_mod_api::BlockPart>> {
    let plugins = PLUGINS.read();
    let index = *plugins.block_models.get(&view.kind)?;
    let input = serde_json::to_vec(view).ok()?;
    plugins.run(
        index,
        || format!("model of {}", view.block),
        |r| r.block_model(&input),
    )
}

/// Whether a plugin draws `block_entity`.
pub fn draws_block_entity(block_entity: &str) -> bool {
    PLUGINS.read().block_entities.contains_key(block_entity)
}

/// Sprites plugins declared, for the block atlas.
pub fn declared_sprites() -> Vec<String> {
    PLUGINS.read().sprites.clone()
}

static PLUGINS: std::sync::LazyLock<RwLock<Plugins>> = std::sync::LazyLock::new(Default::default);

/// Loads packages' plugins, as `(package, plugin.wasm)`. A plugin that
/// doesn't load is logged and left out; the first to register a type,
/// block, item, fluid, menu or key owns it.
pub fn load(plugins: Vec<(String, Vec<u8>)>) {
    let mut out = Plugins::default();
    for (name, wasm) in plugins {
        match runtime::Runtime::load(&name, &wasm) {
            Ok(runtime) => {
                let index = out.loaded.len();
                let registration = &runtime.registration;
                for kind in &registration.block_entities {
                    out.block_entities.entry(kind.clone()).or_insert(index);
                }
                // Only for types this plugin owns: another's would call
                // hooks the owner may not have.
                let owns = |kind: &String| out.block_entities.get(kind) == Some(&index);
                let replaces: Vec<String> = registration
                    .replaces_block_model
                    .iter()
                    .filter(|k| owns(k))
                    .cloned()
                    .collect();
                let ticking: Vec<String> = registration
                    .ticking
                    .iter()
                    .filter(|k| owns(k))
                    .cloned()
                    .collect();
                let sees = registration.sees.iter().filter(|(k, _)| owns(k));
                let sees: Vec<_> = sees.map(|(k, v)| (k.clone(), v.clone())).collect();
                out.sees.extend(sees);
                out.replaces_block_model.extend(replaces);
                out.ticking.extend(ticking);
                out.sprites.extend(registration.sprites.iter().cloned());
                for block in &registration.tinted_blocks {
                    out.tinted.entry(block.clone()).or_insert(index);
                }
                for kind in &registration.entities {
                    out.entities.entry(kind.clone()).or_insert(index);
                }
                for kind in &registration.animated_entities {
                    if out.entities.get(kind) == Some(&index) {
                        out.animated.insert(kind.clone());
                    }
                }
                for channel in &registration.channels {
                    let readers = out.channels.entry(channel.clone()).or_default();
                    if !readers.contains(&index) {
                        readers.push(index);
                    }
                }
                for menu in &registration.screens {
                    out.screens.entry(menu.clone()).or_insert(index);
                }
                for item in &registration.tinted_items {
                    out.tinted_items.entry(item.clone()).or_insert(index);
                }
                for fluid in &registration.fluids {
                    out.fluids.entry(fluid.clone()).or_insert(index);
                }
                for kind in &registration.moves_entities {
                    out.movers.entry(kind.clone()).or_insert(index);
                }
                for kind in &registration.block_models {
                    out.block_models.entry(kind.clone()).or_insert(index);
                }
                for key in &registration.keys {
                    if !out.keys.iter().any(|(k, _)| k.name == key.name) {
                        out.keys.push((key.clone(), index));
                    }
                }
                crate::log_info!(
                    "modapi",
                    "{name}: plugin loaded, draws {} block entity type(s)",
                    runtime.registration.block_entities.len()
                );
                out.loaded.push(Mutex::new(Loaded {
                    name,
                    runtime,
                    wasm,
                    failures: 0,
                    used: false,
                }));
            }
            Err(e) => crate::log_warn!("modapi", "{name}: plugin not loaded: {e}"),
        }
    }
    *PLUGINS.write() = out;
}

/// A new connection or server switch (not a respawn): every plugin starts
/// afresh from its wasm, as Java's client state is per connection, and the
/// answers kept from the last server are dropped. Turned-off plugins get
/// another chance. Routes stay: the same wasm registers the same.
pub fn reset_plugins() {
    let plugins = PLUGINS.read();
    for loaded in &plugins.loaded {
        let mut loaded = loaded.lock();
        if loaded.used || loaded.failures > 0 {
            loaded.failures = 0;
            loaded.restart();
        }
    }
    plugins.tints.lock().clear();
    plugins.item_tints.lock().clear();
    plugins.stack_tints.lock().clear();
    REDRAW_ENTITIES.lock().clear();
}

/// A stack as plugins see it, its components as the client decoded them.
pub fn item_view(stack: &azalea_inventory::ItemStack) -> Option<torch_mod_api::ItemView> {
    let azalea_inventory::ItemStack::Present(d) = stack else {
        return None;
    };
    let id = crate::items::stack_id(d);
    let mut components = serde_json::to_value(&d.component_patch).unwrap_or_default();
    lift_mod_values(&d.component_patch, &mut components);
    Some(torch_mod_api::ItemView {
        item: if id.contains(':') {
            id.to_owned()
        } else {
            format!("minecraft:{id}")
        },
        count: d.count.max(0) as u32,
        // An empty patch is no components.
        components: match components {
            serde_json::Value::Object(m) if m.is_empty() => serde_json::Value::Null,
            other => other,
        },
    })
}

/// Mods' own component values, which ride in `custom_data` under
/// `protocol::MOD_VALUES` (azalea's stack has no slot for them), back
/// out under their own ids.
fn lift_mod_values(
    patch: &azalea_inventory::DataComponentPatch,
    components: &mut serde_json::Value,
) {
    use azalea_inventory::components::CustomData;
    let key = crate::protocol::MOD_VALUES;
    let Some(text) = patch.get::<CustomData>().and_then(|c| c.nbt.string(key)) else {
        return;
    };
    let Ok(serde_json::Value::Object(mods)) = serde_json::from_str(&text.to_str()) else {
        return;
    };
    let serde_json::Value::Object(map) = components else {
        return;
    };
    if let Some(serde_json::Value::Object(data)) = map.get_mut("minecraft:custom_data") {
        data.remove(key);
        if data.is_empty() {
            map.remove("minecraft:custom_data");
        }
    }
    map.extend(mods);
}

/// Input on a plugin's screen: what the plugin does about it.
fn screen_input(event: &torch_mod_api::ScreenEvent) -> torch_mod_api::ScreenAnswer {
    // Before `PLUGINS`: `store::tick` locks in that order.
    let near = store::near_player();
    let plugins = PLUGINS.read();
    let Some(&index) = plugins.screens.get(&event.screen.menu) else {
        return Default::default();
    };
    let Ok(input) = serde_json::to_vec(event) else {
        return Default::default();
    };
    plugins
        .run(
            index,
            || format!("{:?} on {}", event.input, event.screen.menu),
            |r| r.screen_input(&input, near),
        )
        .unwrap_or_default()
}

/// The local player as plugins see it (`host::player`), JSON, refreshed
/// each game tick.
static PLAYER: Mutex<Option<String>> = Mutex::new(None);

/// This tick's player (`play::looking`), or `None` out of a world.
pub fn set_player(view: Option<torch_mod_api::PlayerView>) {
    *PLAYER.lock() = view.and_then(|v| serde_json::to_string(&v).ok());
}

pub(super) fn player_json() -> Option<String> {
    PLAYER.lock().clone()
}

/// The keys plugins bind, in load order.
pub fn keys() -> Vec<torch_mod_api::KeyBinding> {
    PLUGINS.read().keys.iter().map(|(k, _)| k.clone()).collect()
}

/// A plugin's key pressed: to the plugin that bound it.
pub fn key(view: &torch_mod_api::KeyView) {
    let plugins = PLUGINS.read();
    let Some(index) = plugins
        .keys
        .iter()
        .find(|(k, _)| k.name == view.name)
        .map(|(_, i)| *i)
    else {
        return;
    };
    let Ok(input) = serde_json::to_vec(view) else {
        return;
    };
    plugins.run(index, || format!("key {}", view.name), |r| r.key(&input));
}

/// What plugins sent (`host::send_to_server`) since the last call, for the
/// network thread: each plugin's in order.
pub fn take_outgoing() -> Vec<(String, Vec<u8>)> {
    PLUGINS
        .read()
        .loaded
        .iter()
        .flat_map(|l| l.lock().runtime.take_sent())
        .collect()
}

/// Entity rigs a payload asked to redraw, taken by `render` each frame.
static REDRAW_ENTITIES: Mutex<Vec<i32>> = Mutex::new(Vec::new());

/// A mod packet from the server: to every plugin listing its channel, in
/// load order; the rigs they name are asked for again.
pub fn on_payload(channel: &str, data: &[u8]) {
    let answers: Vec<torch_mod_api::Redraw> = {
        let plugins = PLUGINS.read();
        let Some(readers) = plugins.channels.get(channel) else {
            return;
        };
        readers
            .iter()
            .filter_map(|&index| {
                plugins.run(
                    index,
                    || format!("payload on {channel}"),
                    |r| r.payload(channel, data),
                )
            })
            .collect()
    };
    for redraw in answers {
        store::redraw(&redraw.block_entities);
        REDRAW_ENTITIES.lock().extend(redraw.entities);
        if redraw.screen {
            screens::refresh();
        }
    }
}

/// Modded entities' synced data the client could read, by entity id, then
/// data index (`"8"`): what `EntityView::data` carries.
static ENTITY_DATA: std::sync::LazyLock<
    Mutex<HashMap<i32, serde_json::Map<String, serde_json::Value>>>,
> = std::sync::LazyLock::new(Default::default);

/// A modded entity's data values arrived (the protocol hop reads the plain
/// kinds): kept, and its rig asked for again.
pub fn on_entity_data(id: i32, values: Vec<(u8, serde_json::Value)>) {
    {
        let mut data = ENTITY_DATA.lock();
        let entry = data.entry(id).or_default();
        for (index, value) in values {
            entry.insert(index.to_string(), value);
        }
    }
    REDRAW_ENTITIES.lock().push(id);
}

/// What the client knows of a modded entity's data.
pub(crate) fn entity_data(id: i32) -> serde_json::Value {
    ENTITY_DATA
        .lock()
        .get(&id)
        .map_or(serde_json::Value::Null, |m| {
            serde_json::Value::Object(m.clone())
        })
}

/// Forgets an entity's data (it left).
pub(crate) fn forget_entity(id: i32) {
    ENTITY_DATA.lock().remove(&id);
}

/// Forgets the data of entities the client no longer tracks.
pub(crate) fn keep_entity_data(tracked: impl Fn(i32) -> bool) {
    ENTITY_DATA.lock().retain(|id, _| tracked(*id));
}

/// Entity ids whose rigs a payload changed since the last call.
pub(crate) fn take_entity_redraws() -> Vec<i32> {
    std::mem::take(&mut *REDRAW_ENTITIES.lock())
}

/// Whether a plugin draws entities of type `kind` (`mymod:biplane`).
pub fn draws_entity(kind: &str) -> bool {
    PLUGINS.read().entities.contains_key(kind)
}

/// Whether a plugin poses `kind` entities every tick.
pub fn animates_entity(kind: &str) -> bool {
    PLUGINS.read().animated.contains(kind)
}

/// An entity's pose this tick (`Plugin::animate_entity`); `None` when no
/// plugin poses its type or the call failed.
fn animate_entity(view: &torch_mod_api::EntityView) -> Option<torch_mod_api::EntityPose> {
    let plugins = PLUGINS.read();
    if !plugins.animated.contains(&view.kind) {
        return None;
    }
    let index = *plugins.entities.get(&view.kind)?;
    let input = serde_json::to_vec(view).ok()?;
    plugins.run(
        index,
        || format!("pose of {} #{}", view.kind, view.id),
        |r| r.animate_entity(&input),
    )
}

/// What a drawing hook answers: `None` when no plugin registered the type,
/// `Some(None)` when its plugin failed (logged) or is off.
type Drawn = Option<Option<torch_mod_api::Rig>>;

/// The rig for an entity, from the plugin that registered its type.
fn entity(view: &torch_mod_api::EntityView) -> Drawn {
    let plugins = PLUGINS.read();
    let index = *plugins.entities.get(&view.kind)?;
    let input = serde_json::to_vec(view).ok();
    Some(plugins.run(
        index,
        || format!("{} #{}", view.kind, view.id),
        |r| r.entity(&input.ok_or("its view")?),
    ))
}

/// A modded menu's screen, from the plugin that registered its menu type;
/// `None` when none did or it left it to the client.
fn screen(view: &torch_mod_api::ScreenView) -> Option<torch_mod_api::Screen> {
    // Before `PLUGINS`: `store::tick` locks in that order.
    let near = store::near_player();
    let plugins = PLUGINS.read();
    let index = *plugins.screens.get(&view.menu)?;
    let input = serde_json::to_vec(view).ok()?;
    plugins
        .run(
            index,
            || format!("screen of {}", view.menu),
            |r| r.screen(&input, near),
        )
        .flatten()
}

/// A fluid's look from the plugin that registered it (`Plugin::fluid`);
/// `None` when none did or it left it to the client. Callers keep it.
pub fn fluid(fluid: &str) -> Option<torch_mod_api::FluidLook> {
    let plugins = PLUGINS.read();
    let index = *plugins.fluids.get(fluid)?;
    let view = torch_mod_api::FluidView {
        fluid: fluid.to_owned(),
    };
    let input = serde_json::to_vec(&view).ok()?;
    plugins
        .run(index, || format!("look of {fluid}"), |r| r.fluid(&input))
        .flatten()
}

/// The colours a plugin gives an item's tint indices (`Plugin::item_tints`),
/// or `None` when no plugin tints it. Asked once per item and kept.
pub fn item_tints(item: &str) -> Option<Vec<u32>> {
    let plugins = PLUGINS.read();
    let index = *plugins.tinted_items.get(item)?;
    if let Some(tints) = plugins.item_tints.lock().get(item) {
        return Some(tints.clone());
    }
    let view = torch_mod_api::ItemView {
        item: item.to_owned(),
        count: 1,
        ..Default::default()
    };
    let input = serde_json::to_vec(&view).ok()?;
    let tints = plugins
        .run(
            index,
            || format!("tints of {item}"),
            |r| r.item_tints(&input),
        )
        .unwrap_or_default();
    plugins
        .item_tints
        .lock()
        .insert(item.to_owned(), tints.clone());
    Some(tints)
}

/// Distinct stacks whose tints are kept; past it the cache starts over.
const STACK_TINTS: usize = 512;

/// The colours a plugin gives this stack, asked with its components (a
/// dyed backpack's), when they differ from the item's own
/// ([`item_tints`]): drawn through `modded::tints_key`. A stack with no
/// components, or an item no plugin tints, costs a map lookup.
pub fn stack_tints(stack: &azalea_inventory::ItemStack) -> Option<Box<[u32]>> {
    let azalea_inventory::ItemStack::Present(d) = stack else {
        return None;
    };
    if d.component_patch.iter().next().is_none() {
        return None;
    }
    let id = crate::items::stack_id(d);
    let index = *PLUGINS.read().tinted_items.get(id)?;
    let view = item_view(stack)?;
    let key = (id.to_owned(), view.components.to_string());
    let cached = PLUGINS.read().stack_tints.lock().get(&key).cloned();
    let tints = match cached {
        Some(tints) => tints,
        None => {
            let input = serde_json::to_vec(&view).ok()?;
            let plugins = PLUGINS.read();
            let tints = plugins
                .run(
                    index,
                    || format!("tints of a {id} stack"),
                    |r| r.item_tints(&input),
                )
                .unwrap_or_default();
            let mut cache = plugins.stack_tints.lock();
            if cache.len() >= STACK_TINTS {
                cache.clear();
            }
            cache.insert(key, tints.clone());
            tints
        }
    };
    (!tints.is_empty() && Some(&tints) != item_tints(id).as_ref()).then(|| tints.into())
}

/// The tint a plugin gives a modded block state (`Plugin::block_tint`), or
/// `None` when no plugin tints its block. Asked once per state and kept.
pub fn block_tint(state: u16, block: &str, props: &[(&str, &str)]) -> Option<torch_mod_api::Tint> {
    let plugins = PLUGINS.read();
    let index = *plugins.tinted.get(block)?;
    let key = (crate::blocks::modded::generation(), state);
    if let Some(tint) = plugins.tints.lock().get(&key) {
        return Some(*tint);
    }
    let view = torch_mod_api::BlockStateView {
        block: block.to_owned(),
        props: props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    };
    let input = serde_json::to_vec(&view).ok()?;
    let tint = plugins
        .run(
            index,
            || format!("tint of {block}"),
            |r| r.block_tint(&input),
        )
        .unwrap_or(torch_mod_api::Tint::None);
    let mut tints = plugins.tints.lock();
    // Older generations' tints are never asked again.
    tints.retain(|(generation, _), _| *generation == key.0);
    tints.insert(key, tint);
    Some(tint)
}

/// Whether a plugin simulates `kind` block entities every client tick.
pub fn ticks(kind: &str) -> bool {
    PLUGINS.read().ticking.contains(kind)
}

/// The blocks `kind`'s NBT names that its plugin also sees
/// ([`torch_mod_api::Registration::sees`]).
pub fn seen_from(kind: &str, pos: [i32; 3], nbt: &serde_json::Value) -> Vec<[i32; 3]> {
    let plugins = PLUGINS.read();
    let keys = plugins.sees.get(kind).into_iter().flatten();
    keys.flat_map(|key| positions(nbt, key))
        .filter_map(|at| {
            Some([
                pos[0].checked_add(at.x)?,
                pos[1].checked_add(at.y)?,
                pos[2].checked_add(at.z)?,
            ])
        })
        .collect()
}

/// The positions under `key`: one int array, or a list of compounds with
/// `x`, `y` and `z`. At most [`SEEN_MAX`]: the server writes the list.
fn positions(nbt: &serde_json::Value, key: &str) -> Vec<torch_mod_api::mc::vec::BlockPos> {
    use torch_mod_api::mc::{nbt::*, vec::BlockPos};
    let list = nbt.get_list(key);
    if !list.first().is_some_and(serde_json::Value::is_object) {
        return NbtUtils::read_block_pos(nbt, key).into_iter().collect();
    }
    list.iter()
        .take(SEEN_MAX)
        .map(|c| BlockPos::new(c.get_int("x"), c.get_int("y"), c.get_int("z")))
        .collect()
}

/// Blocks a list in a block entity's data can add to what its plugin sees.
const SEEN_MAX: usize = 64;

/// Whether a plugin moves entities standing on `kind` block entities.
pub fn moves_entities(kind: &str) -> bool {
    PLUGINS.read().movers.contains_key(kind)
}

/// One client tick of a block entity (`Plugin::tick`): its rig after it.
fn tick_block_entity(view: &torch_mod_api::BlockEntityView, near: runtime::Near) -> Drawn {
    let plugins = PLUGINS.read();
    let index = *plugins.block_entities.get(&view.kind)?;
    let input = serde_json::to_vec(view).ok();
    Some(plugins.run(
        index,
        || format!("tick of {} at {:?}", view.kind, view.pos),
        |r| r.tick(&input.ok_or("its view")?, near),
    ))
}

/// What a block entity does to the local player standing on it this tick
/// (`Plugin::entity_motion`); `None` when no plugin moves entities on it.
pub fn entity_motion(view: &torch_mod_api::EntityMotionView) -> Option<torch_mod_api::Motion> {
    let plugins = PLUGINS.read();
    let index = *plugins.movers.get(&view.block_entity.kind)?;
    let input = serde_json::to_vec(view).ok()?;
    plugins.run(
        index,
        || format!("motion on {}", view.block_entity.kind),
        |r| r.entity_motion(&input),
    )
}

/// The rig for a block entity, from the plugin that registered its type.
fn block_entity(view: &torch_mod_api::BlockEntityView, near: runtime::Near) -> Drawn {
    let plugins = PLUGINS.read();
    let index = *plugins.block_entities.get(&view.kind)?;
    let input = serde_json::to_vec(view).ok();
    Some(plugins.run(
        index,
        || format!("{} at {:?}", view.kind, view.pos),
        |r| r.block_entity(&input.ok_or("its view")?, near),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seen_blocks_come_from_an_array_or_a_list() {
        let nbt = serde_json::json!({
            "TargetTrack": [1, -2, 3],
            "nodes": [{"id": 0, "x": 9, "y": 1, "z": 0}, {"id": 2, "x": 0, "y": 0, "z": -20}],
            "far": vec![serde_json::json!({"x": 1}); 1000],
        });
        let at = |key| {
            let all = positions(&nbt, key).into_iter();
            all.map(|p| [p.x, p.y, p.z]).collect::<Vec<_>>()
        };
        assert_eq!(at("TargetTrack"), [[1, -2, 3]]);
        assert_eq!(at("nodes"), [[9, 1, 0], [0, 0, -20]]);
        assert_eq!(at("far").len(), SEEN_MAX);
        assert!(at("missing").is_empty());
    }

    /// The template port (`ports/example`), built for wasm32.
    const EXAMPLE: &[u8] = include_bytes!("testdata/example.wasm");

    #[test]
    fn a_failing_plugin_restarts_then_is_turned_off() {
        let mut loaded = Loaded {
            name: "example".into(),
            runtime: runtime::Runtime::load("example", EXAMPLE).unwrap(),
            wasm: EXAMPLE.to_vec(),
            failures: 0,
            used: false,
        };
        let fail = |_: &mut runtime::Runtime| Err::<(), _>("trap".to_owned());
        loaded.run(|| "a call".into(), fail);
        // Restarted: it still answers.
        assert_eq!(loaded.run(|| "a call".into(), |_| Ok(1)), Some(1));
        for _ in 1..MAX_FAILURES {
            loaded.run(|| "a call".into(), fail);
        }
        assert_eq!(loaded.run(|| "a call".into(), |_| Ok(1)), None);
    }

    #[test]
    fn the_example_plugin_binds_a_key_and_sends_on_its_own_channel_only() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        let key = &runtime.registration.keys[0];
        assert_eq!(
            (key.name.as_str(), key.default.as_str()),
            ("key.example.honk", "key.keyboard.h")
        );
        let view = serde_json::json!({"name": "key.example.honk", "screen": null});
        runtime.key(view.to_string().as_bytes()).unwrap();
        let sent = runtime.take_sent();
        let mut body = torch_mod_api::buf::Writer::new();
        body.string("key.example.honk").bool(false).bool(false);
        assert_eq!(sent, [("example:honk".to_owned(), body.into_bytes())]);
    }

    #[test]
    fn screen_input_tells_the_server_and_changes_the_screen() {
        use torch_mod_api::{ScreenAnswer, ScreenEvent, ScreenInput};
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        let view = torch_mod_api::ScreenView {
            menu: "example:press".into(),
            ..Default::default()
        };
        let screen = runtime
            .screen(&serde_json::to_vec(&view).unwrap(), Default::default())
            .unwrap()
            .unwrap();
        let button = &screen.buttons[0];
        assert_eq!(
            (button.label.as_str(), button.menu_button),
            ("Start", Some(0))
        );
        assert_eq!(screen.text_fields[0].id, "name");
        let mut send = |input: ScreenInput| -> ScreenAnswer {
            let event = ScreenEvent {
                screen: view.clone(),
                input,
            };
            runtime
                .screen_input(&serde_json::to_vec(&event).unwrap(), Default::default())
                .unwrap()
        };
        // The toggle: a new label and the output ringed.
        let after = send(ScreenInput::Button {
            id: "toggle".into(),
            right: false,
            shift: false,
            ctrl: false,
        })
        .screen
        .unwrap();
        assert_eq!(after.buttons[0].label, "Stop");
        assert_eq!(after.overlay.len(), 1);
        // Typing keeps the name; Escape then clears it instead of closing.
        let typed = send(ScreenInput::Text {
            id: "name".into(),
            text: "Mill".into(),
        });
        assert_eq!(typed.screen.unwrap().text_fields[0].text, "Mill");
        let escape = || ScreenInput::Key {
            key: "key.keyboard.escape".into(),
            shift: false,
            ctrl: false,
        };
        let cleared = send(escape());
        assert!(cleared.consumed && !cleared.close);
        assert_eq!(cleared.screen.unwrap().text_fields[0].text, "");
        // With no name, Escape is the client's.
        assert!(!send(escape()).consumed);
        let sent = runtime.take_sent();
        assert_eq!(sent, [("example:press".to_owned(), vec![1])]);
    }

    #[test]
    fn the_example_plugin_registers_and_spins_its_block() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(
            runtime.registration.block_entities,
            ["example:spinner", "example:conveyor"]
        );
        let view = serde_json::json!({"type": "example:spinner", "pos": [0, 64, 0],
            "block": "example:wheel", "props": {"axis": "z"}, "nbt": {"Speed": 60.0}});
        let rig = runtime
            .block_entity(view.to_string().as_bytes(), runtime::Near::default())
            .unwrap();
        assert_eq!(rig.parts.len(), 1);
        assert_eq!(
            rig.parts[0].geometry,
            torch_mod_api::Geometry::Model {
                model: "example:block/wheel".into(),
                x: 0,
                y: 0,
                uvlock: false
            }
        );
        match &rig.parts[0].animation {
            torch_mod_api::Animation::Spin {
                axis,
                degrees_per_tick,
                ..
            } => {
                assert_eq!(*axis, [0.0, 0.0, 1.0]);
                assert_eq!(*degrees_per_tick, 18.0);
            }
            other => panic!("{other:?}"),
        }
        // A broken view doesn't trap: the plugin answers an empty rig.
        let rig = runtime
            .block_entity(b"{not json", runtime::Near::default())
            .unwrap();
        assert!(rig.parts.is_empty());
    }

    #[test]
    fn the_example_plugin_tints_its_leaves() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.tinted_blocks, ["example:leaves"]);
        let mut tint = |props: serde_json::Value| {
            let view = serde_json::json!({"block": "example:leaves", "props": props});
            runtime.block_tint(view.to_string().as_bytes()).unwrap()
        };
        assert_eq!(tint(serde_json::json!({})), torch_mod_api::Tint::Foliage);
        assert_eq!(
            tint(serde_json::json!({"snowy": "true"})),
            torch_mod_api::Tint::Color(0xFF_FFFF)
        );
    }

    #[test]
    fn the_example_plugin_draws_its_drone_entity() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.entities, ["example:drone"]);
        let view =
            serde_json::json!({"type": "example:drone", "id": 7, "width": 1.0, "height": 0.5});
        let rig = runtime.entity(view.to_string().as_bytes()).unwrap();
        assert_eq!(rig.parts.len(), 2);
        assert_eq!(rig.parts[1].name.as_deref(), Some("rotor"));
        let torch_mod_api::Geometry::Cuboid { from, to, .. } = &rig.parts[0].geometry else {
            panic!("{:?}", rig.parts[0].geometry);
        };
        // Its type's size, in sixteenths about its feet.
        assert_eq!((*from, *to), ([-8.0, 0.0, -8.0], [8.0, 8.0, 8.0]));
    }

    #[test]
    fn the_example_conveyor_ticks_its_own_state_and_carries_the_player() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.ticking, ["example:conveyor"]);
        assert_eq!(runtime.registration.moves_entities, ["example:conveyor"]);
        let view = serde_json::json!({"type": "example:conveyor", "pos": [1, 64, 1],
            "block": "example:conveyor", "nbt": {"Crate": 4.0}});
        let input = view.to_string();
        let at = |rig: &torch_mod_api::Rig| rig.parts[0].transform.translate[0];
        // Data arrives (Java's `read`), then two ticks move the crate on.
        let read = runtime
            .block_entity(input.as_bytes(), runtime::Near::default())
            .unwrap();
        assert_eq!(at(&read), 4.0);
        let one = runtime
            .tick(input.as_bytes(), runtime::Near::default())
            .unwrap();
        let two = runtime
            .tick(input.as_bytes(), runtime::Near::default())
            .unwrap();
        assert_eq!((at(&one), at(&two)), (6.0, 8.0));
        // Same parts, moved: the host blends instead of drawing afresh.
        assert!(store::same_parts(&one, &two));
        let motion = serde_json::json!({"block_entity": view,
            "entity": {"pos": [1.5, 65.0, 1.5], "velocity": [0, 0, 0], "width": 0.6, "height": 1.8}});
        let motion = runtime
            .entity_motion(motion.to_string().as_bytes())
            .unwrap();
        assert_eq!(motion.move_by, Some([0.125, 0.0, 0.0]));
    }

    #[test]
    fn the_example_plugin_gives_its_honey_a_look() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.fluids, ["example:honey"]);
        let look = runtime
            .fluid(br#"{"fluid": "example:honey"}"#)
            .unwrap()
            .unwrap();
        assert_eq!(look.still, "minecraft:block/water_still");
        assert_eq!(look.tint, 0xF0_A030);
    }

    #[test]
    fn the_example_plugin_colours_its_egg() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.tinted_items, ["example:drone_egg"]);
        let tints = runtime
            .item_tints(br#"{"item": "example:drone_egg"}"#)
            .unwrap();
        assert_eq!(tints, [0x3C_44AA, 0xF9_801D]);
    }

    #[test]
    fn the_example_plugin_lays_out_its_press_screen() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.screens, ["example:press"]);
        // Half done; opened at the press at (1, 64, -2).
        let packed: i64 = ((1i64 & 0x3FF_FFFF) << 38) | ((-2i64 & 0x3FF_FFFF) << 12) | 64;
        let view = torch_mod_api::ScreenView {
            menu: "example:press".into(),
            title: "Press".into(),
            extra: packed.to_be_bytes().to_vec(),
            data: vec![50, 100],
            slots: 38,
            window: [427, 240],
            player_start: Some(2),
            items: vec![Some(torch_mod_api::ItemView {
                item: "minecraft:iron_ore".into(),
                count: 3,
                ..Default::default()
            })],
            container_id: 1,
        };
        let input = serde_json::to_vec(&view).unwrap();
        let screen = runtime.screen(&input, Default::default()).unwrap().unwrap();
        assert_eq!((screen.width, screen.height), (176, 166));
        assert_eq!(screen.slots, [Some([56, 35]), Some([116, 35])]);
        // The arrow, half full.
        assert_eq!(screen.background[1].width, 12);
        assert_eq!(screen.texts[0].text, "1 64 -2");
        // The input slot's stack reached the plugin.
        assert_eq!(screen.texts[1].text, "minecraft:iron_ore x3");
    }

    #[test]
    fn the_example_drone_is_posed_from_its_walk_and_age() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.animated_entities, ["example:drone"]);
        let view = torch_mod_api::EntityView {
            kind: "example:drone".into(),
            id: 7,
            limb_swing_amount: 0.5,
            head_pitch: 10.0,
            age: 5.0,
            ..Default::default()
        };
        let pose = runtime
            .animate_entity(&serde_json::to_vec(&view).unwrap())
            .unwrap();
        assert_eq!(pose.parts["body"].rotate[0], 20.0);
        assert_eq!(pose.parts["rotor"].rotate[1], 180.0);
    }

    #[test]
    fn a_dyed_stack_reaches_plugins_with_its_components() {
        use azalea_inventory::components::DyedColor;
        let stack =
            azalea_inventory::ItemStack::from(azalea_registry::builtin::ItemKind::LeatherHelmet)
                .with_component(DyedColor { rgb: 0x12_3456 });
        let view = item_view(&stack).unwrap();
        assert_eq!(view.item, "minecraft:leather_helmet");
        assert_eq!(view.components["minecraft:dyed_color"], 0x12_3456);
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        let tints = runtime
            .item_tints(&serde_json::to_vec(&view).unwrap())
            .unwrap();
        assert_eq!(tints[0], 0x12_3456);
        // No patch: no components.
        let plain = azalea_inventory::ItemStack::from(azalea_registry::builtin::ItemKind::Stone);
        assert!(item_view(&plain).unwrap().components.is_null());
    }

    #[test]
    fn a_new_server_starts_plugins_afresh() {
        load(vec![("example".into(), EXAMPLE.to_vec())]);
        let drone = torch_mod_api::EntityView {
            kind: "example:drone".into(),
            id: 7,
            width: 1.0,
            height: 0.5,
            ..Default::default()
        };
        let tint = || {
            let rig = entity(&drone).unwrap().unwrap();
            match &rig.parts[0].geometry {
                torch_mod_api::Geometry::Cuboid { tint, .. } => *tint,
                other => panic!("{other:?}"),
            }
        };
        // Painted red by the last server's packet.
        let mut data = vec![7u8];
        data.extend(0xFFFF_0000u32.to_be_bytes());
        on_payload("example:paint", &data);
        assert_eq!(tint(), 0xFFFF_0000);
        PLUGINS
            .read()
            .item_tints
            .lock()
            .insert("example:drone_egg".into(), vec![1]);
        reset_plugins();
        // The new server's plugin knows nothing of it.
        assert_eq!(tint(), 0xFFFF_FFFF);
        assert!(PLUGINS.read().item_tints.lock().is_empty());
    }

    #[test]
    fn a_payload_reaches_the_plugin_and_names_what_to_redraw() {
        let mut runtime = runtime::Runtime::load("example", EXAMPLE).unwrap();
        assert_eq!(runtime.registration.channels, ["example:paint"]);
        // Entity 7 painted red: VarInt 7, then the int 0xFFFF0000.
        let mut data = vec![7u8];
        data.extend(0xFFFF_0000u32.to_be_bytes());
        let redraw = runtime.payload("example:paint", &data).unwrap();
        assert_eq!(redraw.entities, [7]);
        // The plugin kept it: the drone's rig is red now.
        let view =
            serde_json::json!({"type": "example:drone", "id": 7, "width": 1.0, "height": 0.5});
        let rig = runtime.entity(view.to_string().as_bytes()).unwrap();
        let torch_mod_api::Geometry::Cuboid { tint, .. } = &rig.parts[0].geometry else {
            panic!("{:?}", rig.parts[0].geometry);
        };
        assert_eq!(*tint, 0xFFFF_0000);
    }

    #[test]
    fn a_module_without_the_exports_is_refused() {
        assert!(runtime::Runtime::load("junk", b"\0asm\x01\0\0\0").is_err());
    }
}
