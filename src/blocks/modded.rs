//! Modded block states from a modpack dump (`tools/dump_mods.py`,
//! `MOD_TRANSLATOR_PLAN.md` step 3). The dump lists every block with its
//! states in the server's order; the server's synced block registry gives
//! the blocks' order. Together they name each modded state id, so it can
//! draw with the mod's own model instead of the stand-in cube.
//!
//! The table changes with the server: [`generation`] counts the changes, so
//! caches indexed by state id can drop their modded rows.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, OnceLock};

use parking_lot::RwLock;
use serde_json::Value;

/// One modded state: its block id (`create:shaft`), properties sorted by
/// name, and the behaviour the dump measured.
#[derive(Debug)]
pub struct ModdedState {
    pub name: &'static str,
    pub props: Box<[(&'static str, &'static str)]>,
    pub fact: Arc<Fact>,
    /// The row `blocks::info` answers with.
    pub info: &'static super::info::StateInfo,
    /// Its block's kind for connected textures (`terrain::ctm::kind_of`):
    /// past every vanilla kind, one per block.
    pub kind: u32,
    /// Its block entity's type (`create:simple_kinetic`), if it has one.
    pub block_entity: Option<&'static str>,
}

/// How vanilla's renderer draws a state (`RenderShape`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum Render {
    #[default]
    Model,
    /// Nothing at all.
    Invisible,
    /// By a block entity renderer only; its model, if it has one, is the
    /// closest this client can draw.
    Animated,
}

/// A state's behaviour, shared by every state that behaves the same.
#[derive(Debug, Default, PartialEq)]
pub struct Fact {
    /// Collision boxes, in block units; `None` when the mod's shape needed
    /// a real level.
    pub collision: Option<Arc<[[f32; 6]]>>,
    pub outline: Option<Arc<[[f32; 6]]>>,
    pub light: u8,
    /// `getLightBlock`: how much light the state takes from light passing.
    pub light_block: u8,
    pub occludes: bool,
    pub solid_render: bool,
    pub render: Render,
    pub destroy_time: f32,
    pub needs_tool: bool,
    /// Placing puts a block in its place (`canBeReplaced`).
    pub replaceable: bool,
    pub friction: f32,
    /// Its block's speed factor (soul sand 0.4) and jump factor (honey 0.5).
    pub speed_factor: f32,
    pub jump_factor: f32,
    /// The random offset it's drawn at (flowers, grass).
    pub offset: crate::blocks::rand::ShapeOffset,
    /// Its fluid (`FluidState`), if any: a fluid block's own, or the water
    /// a waterlogged block holds.
    pub fluid: Option<FluidFact>,
}

/// A state's fluid: its type (`create:honey`, `minecraft:water`), amount
/// (1 to 8; 8 for a source) and whether it falls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FluidFact {
    pub kind: &'static str,
    pub amount: u8,
    pub falling: bool,
}

fn parse_fluid(v: &Value) -> Option<FluidFact> {
    let amount = v["amount"].as_u64().unwrap_or(8).clamp(1, 8) as u8;
    Some(FluidFact {
        kind: intern(v["type"].as_str()?),
        amount,
        // `LiquidBlock`: a full state that's no source is the falling one.
        falling: amount == 8 && v["source"].as_bool() == Some(false),
    })
}

/// A dumped offset: `false`, or `{vertical, max_horizontal, max_vertical}`.
fn parse_offset(v: &Value) -> crate::blocks::rand::ShapeOffset {
    use crate::blocks::rand::ShapeOffset;
    let Some(o) = v.as_object() else {
        return ShapeOffset::None;
    };
    let max_horizontal = o
        .get("max_horizontal")
        .and_then(Value::as_f64)
        .unwrap_or(0.25) as f32;
    if o.get("vertical").and_then(Value::as_bool).unwrap_or(false) {
        ShapeOffset::Xyz {
            max_horizontal,
            max_vertical: o.get("max_vertical").and_then(Value::as_f64).unwrap_or(0.2) as f32,
        }
    } else {
        ShapeOffset::Xz { max_horizontal }
    }
}

/// A parsed dump: blocks by name, each with its states in order.
pub struct Dump {
    blocks: HashMap<String, Vec<ModdedStateRow>>,
    /// Each block's `SoundType` (break, step, place, hit, fall).
    sounds: HashMap<String, &'static crate::util::block_model::SoundGroup>,
}

/// A dumped `SoundType`: its events (vanilla's without `minecraft:`, as
/// the sound definitions name them), volume and pitch.
fn parse_sound(v: &Value) -> Option<&'static crate::util::block_model::SoundGroup> {
    let event = |key: &str| -> Option<&'static str> {
        let id = v[key].as_str()?;
        Some(intern(id.strip_prefix("minecraft:").unwrap_or(id)))
    };
    let group = crate::util::block_model::SoundGroup {
        volume: v["volume"].as_f64().unwrap_or(1.0) as f32,
        pitch: v["pitch"].as_f64().unwrap_or(1.0) as f32,
        break_event: event("break")?,
        place_event: event("place")?,
        step_event: event("step")?,
        hit_event: event("hit")?,
        fall_event: event("fall")?,
    };
    Some(Box::leak(Box::new(group)))
}

struct ModdedStateRow {
    props: Vec<(String, String)>,
    fact: Arc<Fact>,
    block_entity: Option<&'static str>,
}

impl Dump {
    pub fn parse(text: &str) -> Result<Dump, String> {
        let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
        if root["format"].as_u64() != Some(1) {
            return Err(format!("dump format {} isn't 1", root["format"]));
        }
        let boxes = |v: &Value| -> Option<Arc<[[f32; 6]]>> {
            v.as_array()?
                .iter()
                .map(|b| {
                    let a = b.as_array()?;
                    let mut out = [0.0; 6];
                    for (slot, v) in out.iter_mut().zip(a) {
                        *slot = v.as_f64()? as f32;
                    }
                    (a.len() == 6).then_some(out)
                })
                .collect()
        };
        let shapes: Vec<Option<Arc<[[f32; 6]]>>> = root["shapes"]
            .as_array()
            .ok_or("no shapes")?
            .iter()
            .map(boxes)
            .collect();
        let shape = |v: &Value| -> Option<Arc<[[f32; 6]]>> {
            shapes.get(usize::try_from(v.as_u64()?).ok()?)?.clone()
        };
        let facts: Vec<Value> = root["facts"].as_array().ok_or("no facts")?.clone();
        let mut out = HashMap::new();
        let mut sounds = HashMap::new();
        for block in root["blocks"].as_array().ok_or("no blocks")? {
            let name = block["name"].as_str().ok_or("a block has no name")?;
            if let Some(group) = parse_sound(&block["sound"]) {
                sounds.insert(name.to_owned(), group);
            }
            let properties: Vec<(&str, Vec<&str>)> = block["properties"]
                .as_array()
                .ok_or_else(|| format!("{name} has no properties list"))?
                .iter()
                .filter_map(|p| {
                    let values = p[1].as_array()?.iter().filter_map(Value::as_str).collect();
                    Some((p[0].as_str()?, values))
                })
                .collect();
            let friction = block["friction"].as_f64().unwrap_or(0.6) as f32;
            let speed_factor = block["speed_factor"].as_f64().unwrap_or(1.0) as f32;
            let jump_factor = block["jump_factor"].as_f64().unwrap_or(1.0) as f32;
            let block_entity = block["block_entity"].as_str().map(intern);
            let mut states = Vec::new();
            for row in block["states"]
                .as_array()
                .ok_or_else(|| format!("{name} has no states"))?
            {
                let row = row
                    .as_array()
                    .ok_or_else(|| format!("{name} has a bad state"))?;
                let f = row
                    .first()
                    .and_then(Value::as_u64)
                    .and_then(|i| facts.get(i as usize))
                    .ok_or_else(|| format!("{name} has a state with no facts"))?;
                let mut props: Vec<(String, String)> = properties
                    .iter()
                    .zip(&row[1..])
                    .filter_map(|((prop, values), at)| {
                        let value = values.get(usize::try_from(at.as_u64()?).ok()?)?;
                        Some(((*prop).to_owned(), (*value).to_owned()))
                    })
                    .collect();
                if props.len() != properties.len() {
                    return Err(format!("{name} has a state with bad property values"));
                }
                props.sort_unstable();
                let solid_render = f["solid_render"].as_bool().unwrap_or(false);
                let outline = shape(&f["outline"]);
                let fluid = parse_fluid(&f["fluid"]);
                // Vanilla's `getLightBlock` when the mod's needed a real level:
                // 0 where skylight passes down (`propagatesSkylightDown`).
                let skylight_blocked = fluid.is_some()
                    || outline
                        .as_deref()
                        .is_none_or(|o| o == [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]]);
                let fallback_light_block = match (solid_render, skylight_blocked) {
                    (true, _) => 15,
                    (false, true) => 1,
                    (false, false) => 0,
                };
                let fact = Fact {
                    collision: shape(&f["collision"]),
                    outline,
                    light: f["light"].as_u64().unwrap_or(0).min(15) as u8,
                    light_block: f["light_block"]
                        .as_u64()
                        .map_or(fallback_light_block, |v| v.min(15) as u8),
                    occludes: f["occludes"].as_bool().unwrap_or(true),
                    solid_render,
                    render: match f["render"].as_str() {
                        Some("INVISIBLE") => Render::Invisible,
                        Some("ENTITYBLOCK_ANIMATED") => Render::Animated,
                        _ => Render::Model,
                    },
                    destroy_time: f["destroy_time"].as_f64().unwrap_or(1.0) as f32,
                    needs_tool: f["needs_tool"].as_bool().unwrap_or(false),
                    replaceable: f["replaceable"].as_bool().unwrap_or(false),
                    friction,
                    speed_factor,
                    jump_factor,
                    offset: parse_offset(&f["offset"]),
                    fluid,
                };
                states.push(ModdedStateRow {
                    props,
                    fact: Arc::new(fact),
                    block_entity,
                });
            }
            out.insert(name.to_owned(), states);
        }
        Ok(Dump {
            blocks: out,
            sounds,
        })
    }
}

/// The first modded block's connected-texture kind: past vanilla's
/// (`BlockKind`, a `u16`).
pub const FIRST_KIND: u32 = 0x1_0000;

/// Where vanilla ends in a server's own numbering: its block count and
/// state count. Modded blocks and their states follow.
#[derive(Clone, Copy, Debug)]
pub struct WireVanilla {
    pub blocks: u32,
    pub states: u32,
}

/// The modded states for this server, by the client's state id.
pub struct Table {
    /// By the server's id, past vanilla's.
    states: HashMap<u32, ModdedState>,
    /// The first server block no package had: its states and every later
    /// block's stay stand-ins.
    pub missing: Option<String>,
    /// A mod's `minecraft:` block this client has natively (a backport's
    /// `pale_oak_log`): the server's id to the vanilla state it draws as.
    aliases: HashMap<u32, u16>,
}

impl Table {
    /// Names each modded state: `wire_blocks` is the server's block
    /// registry (its id to name), `vanilla` where its own blocks start,
    /// `to_native` turns its state ids into this client's (the hops' shift
    /// past vanilla), `first_modded` is this client's first id past
    /// vanilla's states. Each modded block's states start where the one
    /// before it ends, so counting stops at the first block no package has.
    pub fn build(
        dump: &Dump,
        wire_blocks: &HashMap<u32, String>,
        vanilla: WireVanilla,
        to_native: impl Fn(u32) -> Option<u32>,
        first_modded: u32,
    ) -> Result<Table, String> {
        let mut ids: Vec<(&u32, &String)> = wire_blocks.iter().collect();
        ids.sort_unstable();
        if ids
            .iter()
            .enumerate()
            .any(|(i, (id, _))| **id as usize != i)
        {
            return Err("the server's block ids have gaps".into());
        }
        let has_modded = ids.len() as u32 > vanilla.blocks;
        if has_modded && to_native(vanilla.states) != Some(first_modded) {
            return Err(format!(
                "its first modded state lands at {:?}, not {first_modded}: \
                 its vanilla states don't match this client's",
                to_native(vanilla.states)
            ));
        }
        let mut states = HashMap::new();
        let mut aliases = HashMap::new();
        let mut missing = None;
        let mut wire_state = vanilla.states;
        for (block, (_, name)) in ids.into_iter().skip(vanilla.blocks as usize).enumerate() {
            let kind = FIRST_KIND + block as u32;
            let Some(rows) = dump.blocks.get(name.as_str()) else {
                missing = Some(name.clone());
                break;
            };
            let natives = name
                .strip_prefix("minecraft:")
                .and_then(|path| vanilla_states().get(path));
            for (i, row) in rows.iter().enumerate() {
                let Some(native) = to_native(wire_state + i as u32) else {
                    continue;
                };
                if let Some(natives) = natives {
                    aliases.insert(native, closest(natives, &row.props));
                    continue;
                }
                let props: Box<[(&'static str, &'static str)]> = row
                    .props
                    .iter()
                    .map(|(k, v)| (intern(k), intern(v)))
                    .collect();
                let name = intern(name);
                states.insert(
                    native,
                    ModdedState {
                        name,
                        info: info_row(name, &props, &row.fact),
                        props,
                        fact: row.fact.clone(),
                        kind,
                        block_entity: row.block_entity,
                    },
                );
            }
            wire_state += rows.len() as u32;
        }
        Ok(Table {
            states,
            missing,
            aliases,
        })
    }

    /// The state by its id in this client's numbering past vanilla (the
    /// hops' shift), before it's made compact.
    pub fn get(&self, id: u32) -> Option<&ModdedState> {
        self.states.get(&id)
    }

    pub fn len(&self) -> usize {
        self.states.len()
    }

    /// The vanilla state a server's id draws as, for a mod's `minecraft:`
    /// block this client has.
    #[cfg(test)]
    pub fn alias(&self, id: u32) -> Option<u16> {
        self.aliases.get(&id).copied()
    }

    pub fn alias_count(&self) -> usize {
        self.aliases.len()
    }
}

/// This client's vanilla states by block name (no namespace), each with
/// its properties.
fn vanilla_states()
-> &'static HashMap<&'static str, Vec<(u16, Box<[(&'static str, &'static str)]>)>> {
    type Index = HashMap<&'static str, Vec<(u16, Box<[(&'static str, &'static str)]>)>>;
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut out: Index = HashMap::new();
        for id in 0..=azalea::block::BlockState::MAX_STATE {
            let Ok(state) = azalea::block::BlockState::try_from(id) else {
                continue;
            };
            let info = super::info::info(state);
            out.entry(info.id)
                .or_default()
                .push((id, info.props().into()));
        }
        out
    })
}

/// The state among `natives` sharing the most of `props`; the first on a
/// tie.
fn closest(
    natives: &[(u16, Box<[(&'static str, &'static str)]>)],
    props: &[(String, String)],
) -> u16 {
    let shared = |have: &[(&str, &str)]| {
        props
            .iter()
            .filter(|(k, v)| have.iter().any(|(hk, hv)| hk == k && hv == v))
            .count()
    };
    natives
        .iter()
        .max_by_key(|(id, have)| (shared(have), std::cmp::Reverse(*id)))
        .map_or(0, |(id, _)| *id)
}

/// Names and values live for the program: the same modpack's strings come
/// back on every reconnect, so this grows only with new mods.
fn intern(s: &str) -> &'static str {
    static SEEN: OnceLock<RwLock<std::collections::HashSet<&'static str>>> = OnceLock::new();
    let seen = SEEN.get_or_init(Default::default);
    if let Some(hit) = seen.read().get(s) {
        return hit;
    }
    let mut write = seen.write();
    if let Some(hit) = write.get(s) {
        return hit;
    }
    let leaked: &'static str = Box::leak(s.to_owned().into_boxed_str());
    write.insert(leaked);
    leaked
}

/// The `blocks::info` row for a modded state, made once per distinct
/// state and kept, like [`intern`]'s strings.
fn info_row(
    name: &'static str,
    props: &[(&'static str, &'static str)],
    fact: &Fact,
) -> &'static super::info::StateInfo {
    type Key = (&'static str, Box<[(&'static str, &'static str)]>);
    static ROWS: OnceLock<RwLock<HashMap<Key, &'static super::info::StateInfo>>> = OnceLock::new();
    let rows = ROWS.get_or_init(Default::default);
    let key: Key = (name, props.into());
    if let Some(hit) = rows.read().get(&key) {
        return hit;
    }
    let row: &'static _ = Box::leak(Box::new(super::info::StateInfo::modded(
        name,
        props.into(),
        fact,
    )));
    rows.write().entry(key).or_insert(row)
}

static TABLE: RwLock<Option<Arc<Table>>> = RwLock::new(None);
static GENERATION: AtomicU32 = AtomicU32::new(0);

/// Bumped whenever the table changes; caches indexed by state id compare it.
pub fn generation() -> u32 {
    GENERATION.load(Ordering::Acquire)
}

/// Runs `f` on modded state `id`, when a dump named it.
pub fn with_state<R>(id: u16, f: impl FnOnce(&ModdedState) -> R) -> Option<R> {
    TABLE.read().as_ref()?.get(to_network(id)).map(f)
}

/// The state of block `id` (`create:shaft`, `minecraft:stone`) closest to
/// the properties `prop` gives by name.
pub fn state_named<'a>(
    id: &str,
    prop: impl Fn(&str) -> Option<&'a str>,
) -> Option<azalea::block::BlockState> {
    let shared = |have: &[(&str, &str)]| have.iter().filter(|(k, v)| prop(k) == Some(v)).count();
    if let Some(natives) = vanilla_states().get(id.strip_prefix("minecraft:").unwrap_or(id)) {
        let (id, _) = natives
            .iter()
            .max_by_key(|(id, have)| (shared(have), std::cmp::Reverse(*id)))?;
        return azalea::block::BlockState::try_from(*id).ok();
    }
    let network = {
        let table = TABLE.read();
        let states = table.as_ref()?.states.iter();
        *states
            .filter(|(_, s)| s.name == id)
            .max_by_key(|(id, s)| (shared(&s.props), std::cmp::Reverse(**id)))?
            .0
    };
    Some(azalea::block::BlockState::from_network(network))
}

/// Installs a table built from `text`, for tests elsewhere.
#[cfg(test)]
pub(crate) fn install_for_test(table: Option<Table>) {
    install(table);
}

fn install(table: Option<Table>) {
    let shapes = table.as_ref().map(|t| {
        Arc::new(
            t.states
                .iter()
                .map(|(id, s)| (*id, physics_shape(&s.fact)))
                .collect(),
        )
    });
    if let Ok(mut hook) = azalea_physics::collision::MODDED_SHAPES.write() {
        *hook = shapes;
    }
    *ALIASES.write() = table
        .as_ref()
        .map(|t| t.aliases.clone())
        .unwrap_or_default();
    *TABLE.write() = table.map(Arc::new);
    GENERATION.fetch_add(1, Ordering::AcqRel);
}

/// The table's aliases, where chunk decoding (`to_local`) reads them.
static ALIASES: std::sync::LazyLock<RwLock<HashMap<u32, u16>>> =
    std::sync::LazyLock::new(Default::default);

/// A state's shapes for azalea's physics and picking. A shape the dump
/// couldn't measure stays a full cube.
fn physics_shape(fact: &Fact) -> azalea_physics::collision::ModdedShape {
    let full = [[0.0, 0.0, 0.0, 1.0, 1.0, 1.0]];
    let collision = fact.collision.as_deref().unwrap_or(&full);
    // Unmeasured outline: the collision's, or a full cube so it stays targetable.
    let outline = match fact.outline.as_deref() {
        Some(outline) => outline,
        None if collision.is_empty() => &full,
        None => collision,
    };
    azalea_physics::collision::ModdedShape {
        collision: voxel_shape(collision),
        outline: voxel_shape(outline),
        empty: collision.is_empty(),
        full: collision == full,
        speed_factor: fact.speed_factor,
        jump_factor: fact.jump_factor,
    }
}

/// Each distinct box list once, kept for the program like [`intern`].
fn voxel_shape(boxes: &[[f32; 6]]) -> &'static azalea_physics::collision::VoxelShape {
    use azalea_physics::collision::{EMPTY_SHAPE, Shapes, VoxelShape, box_shape};
    type Key = Vec<[u32; 6]>;
    static SHAPES: OnceLock<RwLock<HashMap<Key, &'static VoxelShape>>> = OnceLock::new();
    let shapes = SHAPES.get_or_init(Default::default);
    let key: Key = boxes.iter().map(|b| b.map(f32::to_bits)).collect();
    if let Some(hit) = shapes.read().get(&key) {
        return hit;
    }
    let shape = boxes.iter().fold((*EMPTY_SHAPE).clone(), |acc, b| {
        let [x0, y0, z0, x1, y1, z1] = b.map(f64::from);
        Shapes::or(acc, box_shape(x0, y0, z0, x1, y1, z1))
    });
    let leaked: &'static VoxelShape = Box::leak(Box::new(shape));
    shapes.write().entry(key).or_insert(leaked)
}

/// A new connection: no modded states until its registry sync.
pub fn clear() {
    *IDS.write() = Ids::default();
    install(None);
}

/// A modpack has far more states than a `BlockState`'s `u16` holds past
/// vanilla's, but a loaded world shows few of them. Each modded id a chunk
/// names gets the next compact one, both ways, through azalea's
/// `MODDED_IDS`: palettes and packets keep the server's ids.
#[derive(Default)]
struct Ids {
    local_of: HashMap<u32, u16>,
    /// The server's id by `local - FIRST_LOCAL`.
    network_of: Vec<u32>,
    full: bool,
}

static IDS: std::sync::LazyLock<RwLock<Ids>> = std::sync::LazyLock::new(Default::default);

const FIRST_LOCAL: u16 = azalea::block::BlockState::MAX_STATE + 1;

/// The compact id `u16::MAX` stays a stand-in for states past the room.
fn to_local(network: u32) -> u16 {
    if network == UNKNOWN {
        return u16::MAX;
    }
    if let Some(&vanilla) = ALIASES.read().get(&network) {
        return vanilla;
    }
    if let Some(&local) = IDS.read().local_of.get(&network) {
        return local;
    }
    let mut ids = IDS.write();
    if let Some(&local) = ids.local_of.get(&network) {
        return local;
    }
    let next = FIRST_LOCAL as usize + ids.network_of.len();
    if next >= u16::MAX as usize {
        if !ids.full {
            ids.full = true;
            crate::log_warn!(
                "mods",
                "more modded states in view than ids; the rest are stand-ins"
            );
        }
        return u16::MAX;
    }
    ids.network_of.push(network);
    ids.local_of.insert(network, next as u16);
    next as u16
}

/// A server id no state has: a compact id with no server id maps to it,
/// never to a real modded state's.
const UNKNOWN: u32 = u32::MAX;

fn to_network(local: u16) -> u32 {
    // Without the hooks ids stay the server's, as azalea's `network_id`.
    network_of(
        local,
        azalea::block::block_state::MODDED_IDS.get().is_some(),
    )
}

fn network_of(local: u16, hooked: bool) -> u32 {
    match local.checked_sub(FIRST_LOCAL) {
        Some(i) => IDS
            .read()
            .network_of
            .get(i as usize)
            .copied()
            .unwrap_or(if hooked { UNKNOWN } else { local as u32 }),
        None => local as u32,
    }
}

/// Gives azalea the compact ids; before any chunk is read.
pub fn install_ids() {
    super::modded_fluids::install();
    let _ = azalea::block::block_state::MODDED_IDS.set(azalea::block::block_state::ModdedIds {
        to_local,
        to_network,
    });
}

/// Every loaded package's blocks, merged.
static DUMP: RwLock<Option<Arc<Dump>>> = RwLock::new(None);

/// The packages' `blocks.json` files (`resourcepacks::mods`), as
/// `(package, text)`. A block two packages both have keeps the first.
pub fn load_packages(packages: &[(String, String)]) {
    let mut merged = Dump {
        blocks: HashMap::new(),
        sounds: HashMap::new(),
    };
    for (package, text) in packages {
        match Dump::parse(text) {
            Ok(dump) => {
                // Two jars can bundle the same library mod; the first wins.
                let mut repeated = 0;
                for (name, group) in dump.sounds {
                    merged.sounds.entry(name).or_insert(group);
                }
                for (name, rows) in dump.blocks {
                    if merged.blocks.contains_key(&name) {
                        repeated += 1;
                        continue;
                    }
                    merged.blocks.insert(name, rows);
                }
                if repeated > 0 {
                    crate::log_info!(
                        "mods",
                        "{package}: {repeated} block(s) already came from another package"
                    );
                }
            }
            Err(e) => crate::log_warn!("mods", "{package}: its blocks.json doesn't read: {e}"),
        }
    }
    *DUMP.write() = Some(Arc::new(merged));
    super::modded_fluids::clear();
}

/// Blocks their mods' client code puts on the translucent layer
/// (`client.json`'s `render_types`).
static TRANSLUCENT: RwLock<Option<HashSet<String>>> = RwLock::new(None);

pub fn set_translucent(blocks: HashSet<String>) {
    *TRANSLUCENT.write() = Some(blocks);
}

pub fn translucent(name: &str) -> bool {
    TRANSLUCENT
        .read()
        .as_ref()
        .is_some_and(|b| b.contains(name))
}

/// A block's block entity type, by the packages' dumps.
pub fn block_entity_of(block: &str) -> Option<&'static str> {
    let dump = DUMP.read();
    let rows = dump.as_ref()?.blocks.get(block)?;
    rows.iter().find_map(|row| row.block_entity)
}

/// Every modded fluid type the packages' states hold (`create:honey`).
pub fn fluid_types() -> Vec<&'static str> {
    let Some(dump) = DUMP.read().clone() else {
        return Vec::new();
    };
    let mut out: Vec<&'static str> = dump
        .blocks
        .values()
        .flatten()
        .filter_map(|row| row.fact.fluid)
        .map(|f| f.kind)
        .filter(|k| !k.starts_with("minecraft:"))
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// A modded block's sound type, by its name (`create:cogwheel`).
pub fn sound_group(name: &str) -> Option<&'static crate::util::block_model::SoundGroup> {
    DUMP.read().as_ref()?.sounds.get(name).copied()
}

/// The server synced its block registry: name its modded states from the
/// loaded packages.
pub fn on_block_sync(wire_blocks: &HashMap<u32, String>, protocol: i32) {
    #[cfg(resource_packs)]
    crate::resourcepacks::mods::check_game(protocol);
    let Some(dump) = DUMP.read().clone() else {
        return;
    };
    let first_modded = azalea::block::BlockState::MAX_STATE as u32 + 1;
    let vanilla = crate::protocol::wire_vanilla(protocol);
    let to_native = |id: u32| crate::protocol::native_state_id(protocol, id);
    match Table::build(&dump, wire_blocks, vanilla, to_native, first_modded) {
        Ok(table) => {
            crate::log_info!(
                "mods",
                "packages name {} modded block states; {} more draw as vanilla",
                table.len(),
                table.alias_count()
            );
            if let Some(name) = &table.missing {
                crate::log_warn!(
                    "mods",
                    "no package has {name}: it and the server's later blocks stay stand-ins"
                );
            }
            install(Some(table));
        }
        Err(e) => {
            crate::log_warn!("mods", "the packages don't fit this server: {e}");
            install(None);
        }
    }
}

/// Tests elsewhere that install a table hold this too.
#[cfg(test)]
pub(crate) use tests::IDS_TEST;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// One mod's package: a block with an axis and a flag.
    const DUMP: &str = r#"{"format": 1,
        "shapes": [[], [[0, 0, 0, 1, 1, 1]], [[0.375, 0, 0.375, 0.625, 1, 0.625]]],
        "facts": [{"collision": 2, "outline": null, "light": 3, "light_block": 0, "occludes": false,
                   "solid_render": false, "render": "MODEL", "destroy_time": 0.8,
                   "needs_tool": false, "air": false,
                   "offset": {"vertical": true, "max_horizontal": 0.25, "max_vertical": 0.2}}],
        "blocks": [
          {"name": "gizmos:shaft", "properties": [["axis", ["x", "y", "z"]], ["lit", ["true", "false"]]],
           "friction": 0.5, "speed_factor": 0.4, "jump_factor": 0.5,
           "sound": {"volume": 1.0, "pitch": 1.5, "break": "minecraft:block.metal.break",
                     "step": "gizmos:shaft_step", "place": "minecraft:block.metal.place",
                     "hit": "minecraft:block.metal.hit", "fall": "minecraft:block.metal.fall"},
           "states": [[0, 0, 0], [0, 0, 1], [0, 1, 0], [0, 1, 1], [0, 2, 0], [0, 2, 1]]}
        ]}"#;

    /// Two vanilla blocks with 3 states, then the server's own.
    const VANILLA: WireVanilla = WireVanilla {
        blocks: 2,
        states: 3,
    };

    fn wire(modded: &[&str]) -> HashMap<u32, String> {
        ["minecraft:stone", "minecraft:log"]
            .iter()
            .chain(modded)
            .enumerate()
            .map(|(i, n)| (i as u32, (*n).to_owned()))
            .collect()
    }

    fn shift(first: u32) -> impl Fn(u32) -> Option<u32> {
        move |id| Some(if id < 3 { id } else { id - 3 + first })
    }

    #[test]
    fn modded_states_land_past_vanilla_in_the_servers_order() {
        let dump = Dump::parse(DUMP).unwrap();
        let table =
            Table::build(&dump, &wire(&["gizmos:shaft"]), VANILLA, shift(100), 100).unwrap();
        assert_eq!(table.len(), 6);
        assert_eq!(table.missing, None);
        let s = table.get(103).unwrap();
        assert_eq!(s.name, "gizmos:shaft");
        assert_eq!(&*s.props, &[("axis", "y"), ("lit", "false")]);
        assert_eq!(s.fact.light, 3);
        assert_eq!(s.fact.friction, 0.5);
        assert_eq!(
            s.fact.collision.as_deref(),
            Some(&[[0.375, 0.0, 0.375, 0.625, 1.0, 0.625]][..])
        );
        assert_eq!(s.fact.outline, None);
        assert!(table.get(99).is_none());
    }

    /// Tests that reset or fill the shared ids.
    pub(crate) static IDS_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn a_modded_id_of_any_size_gets_a_compact_one_both_ways() {
        let _lock = IDS_TEST.lock().unwrap_or_else(|e| e.into_inner());
        let big = 400_000;
        let local = to_local(big);
        assert!((FIRST_LOCAL..u16::MAX).contains(&local));
        assert_eq!(to_local(big), local);
        assert_eq!(to_network(local), big);
        let other = to_local(big + 1);
        assert_ne!(other, local);
        assert_eq!(to_network(other), big + 1);
        // Vanilla ids aren't touched.
        assert_eq!(to_network(5), 5);
        // The stand-in id and unassigned ones name no server state.
        assert_eq!(network_of(u16::MAX, true), UNKNOWN);
        assert_eq!(to_local(UNKNOWN), u16::MAX);
    }

    #[test]
    fn a_dumped_state_answers_info_with_its_own_row() {
        let _lock = IDS_TEST.lock().unwrap_or_else(|e| e.into_inner());
        use azalea::block::BlockState;
        // Bakes read the atlas: build it before anything bakes.
        super::super::tests::atlas_once();
        let dump = Dump::parse(DUMP).unwrap();
        // Far past the ids other tests use for undumped modded states.
        let first = BlockState::MAX_STATE as u32 + 1000;
        let table = Table::build(
            &dump,
            &wire(&["gizmos:shaft"]),
            VANILLA,
            shift(first),
            first,
        );
        install_for_test(Some(table.unwrap()));
        let state = BlockState::from_network(first + 5);
        let info = super::super::info::info(state);
        assert_eq!(info.id, "gizmos:shaft");
        assert_eq!(info.get("axis"), Some("z"));
        assert!(!info.flag("lit"));
        assert_eq!(info.friction, 0.5);
        assert_eq!(info.destroy_time, 0.8);
        // Its sound type and offset, as dumped.
        let group = dump.sounds.get("gizmos:shaft").copied().unwrap();
        assert_eq!(
            (group.break_event, group.step_event, group.pitch),
            ("block.metal.break", "gizmos:shaft_step", 1.5)
        );
        let offset = with_state(state.id(), |s| s.fact.offset).unwrap();
        assert_eq!(
            offset,
            crate::blocks::rand::ShapeOffset::Xyz {
                max_horizontal: 0.25,
                max_vertical: 0.2
            }
        );
        // Its shape reaches azalea's physics.
        use azalea_physics::collision::BlockWithShape;
        assert!(!state.is_collision_shape_full());
        assert!(!state.is_collision_shape_empty());
        let aabb = state.base_collision_shape().bounds();
        assert!((aabb.min.x - 0.375).abs() < 1e-6 && (aabb.max.x - 0.625).abs() < 1e-6);
        // No model for it here: the stand-in cube, not a panic.
        let visual = crate::util::block_model::block_visual(state);
        assert!(visual.is_solid);
        // It lights and occludes by its fact, not as stone.
        assert!(!crate::util::block_model::is_solid(state));
        let light = crate::lighting::props::of(state);
        assert_eq!((light.emission, light.dampening), (3, 0));
        let before = generation();
        clear();
        assert!(generation() > before);
        assert!(with_state(state.id(), |_| ()).is_none());
        assert!(state.is_collision_shape_full());
        assert!(crate::util::block_model::is_solid(state));
        assert_eq!(crate::lighting::props::of(state).dampening, 15);
    }

    #[test]
    fn counting_stops_at_a_block_no_package_has() {
        let dump = Dump::parse(DUMP).unwrap();
        let before = wire(&["other:thing", "gizmos:shaft"]);
        let table = Table::build(&dump, &before, VANILLA, shift(100), 100).unwrap();
        assert_eq!(table.len(), 0);
        assert_eq!(table.missing.as_deref(), Some("other:thing"));
        let after = wire(&["gizmos:shaft", "other:thing"]);
        let table = Table::build(&dump, &after, VANILLA, shift(100), 100).unwrap();
        assert_eq!(table.len(), 6);
        assert_eq!(table.missing.as_deref(), Some("other:thing"));
    }

    #[test]
    fn a_backports_minecraft_block_draws_as_the_vanilla_one() {
        let dump = Dump::parse(
            r#"{"format": 1, "shapes": [[]], "facts": [{"collision": 0}],
                "blocks": [{"name": "minecraft:oak_log", "properties": [["axis", ["x", "y", "z"]]],
                            "states": [[0, 0], [0, 1], [0, 2]]}]}"#,
        )
        .unwrap();
        let table = Table::build(
            &dump,
            &wire(&["minecraft:oak_log"]),
            VANILLA,
            shift(100),
            100,
        )
        .unwrap();
        assert_eq!(table.len(), 0);
        let z = table.alias(102).unwrap();
        let info = super::super::info::info(azalea::block::BlockState::try_from(z).unwrap());
        assert_eq!(info.id, "oak_log");
        assert_eq!(info.get("axis"), Some("z"));
    }

    #[test]
    fn packages_from_another_game_version_are_refused() {
        let dump = Dump::parse(DUMP).unwrap();
        // The server's vanilla states counted differently from the hops'.
        let off = |id: u32| Some(if id < 3 { id } else { id - 3 + 101 });
        assert!(Table::build(&dump, &wire(&["gizmos:shaft"]), VANILLA, off, 100).is_err());
    }
}
