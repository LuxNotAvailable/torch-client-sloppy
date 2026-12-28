use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use azalea::block::BlockState;
use azalea_core::direction::Direction;
use azalea_core::position::{BlockPos, ChunkPos, ChunkSectionBlockPos};
use azalea_protocol::packets::game::c_block_entity_data::ClientboundBlockEntityData;
use azalea_protocol::packets::game::c_block_event::ClientboundBlockEvent;
use azalea_protocol::packets::game::c_level_chunk_with_light::BlockEntity as PacketBlockEntity;
use azalea_registry::builtin::BlockEntityKind;
use azalea_world::palette::Palette;
use simdnbt::owned::{NbtCompound, NbtTag};

use super::sim::{self, Anim, TickCtx};
use crate::entities::dumped::{self, BlockLook};
use crate::text::{Span, Style};
use crate::util::dye::{DYES, id_by_name};

#[derive(Debug)]
pub struct BlockStateInfo {
    pub state_id: u16,
    pub block: String,
    pub props: HashMap<String, String>,
    pub facing: Option<Direction>,
    pub rotation: u32,
    pub chest_half: ChestHalf,
    pub powered: bool,
    /// A modded chest's or sign's look (`entities::dumped`).
    pub look: Option<Arc<BlockLook>>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChestHalf {
    Single,
    Left,
    Right,
}

impl BlockStateInfo {
    pub fn new(state_id: u16, block: String, props: HashMap<String, String>) -> Self {
        let prop = |name: &str| props.get(name).map(String::as_str).unwrap_or("");
        let facing = crate::blocks::facing::from_name(prop("facing"));
        let rotation = prop("rotation").parse().unwrap_or(0);
        let chest_half = match prop("type") {
            "left" => ChestHalf::Left,
            "right" => ChestHalf::Right,
            _ => ChestHalf::Single,
        };
        let powered = prop("powered") == "true";
        BlockStateInfo {
            state_id,
            block,
            props,
            facing,
            rotation,
            chest_half,
            powered,
            look: None,
        }
    }

    pub fn prop(&self, name: &str) -> &str {
        self.props.get(name).map(String::as_str).unwrap_or("")
    }

    pub fn rotation_degrees(&self) -> f32 {
        self.rotation as f32 * (360.0 / 16.0)
    }
}

#[derive(Clone, Debug)]
pub struct BlockEntityInfo {
    pub kind: BlockEntityKind,
    pub state: Arc<BlockStateInfo>,
    pub data: Arc<BlockEntityData>,
    pub anim: Anim,
    pub partner: Option<[i32; 3]>,
    pub rev: u64,
}

impl PartialEq for BlockEntityInfo {
    fn eq(&self, other: &Self) -> bool {
        self.kind == other.kind
            && self.state.state_id == other.state.state_id
            && (Arc::ptr_eq(&self.data, &other.data) || self.data == other.data)
            && self.anim == other.anim
            && self.partner == other.partner
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum BlockEntityData {
    #[default]
    None,
    Sign(SignData),
    Banner(super::banner::BannerData),
    #[cfg(feature = "skins")]
    Skull(SkullData),
    Pot(sim::pot::Decorations),
    Conduit(sim::conduit::Data),
    Spawner(sim::spawner::Data),
    Vault(sim::vault::Data),
    Gateway(sim::gateway::Data),
    Campfire(sim::items::Campfire),
    Shelf(sim::items::Shelf),
    Brushable(sim::items::Brushable),
    Piston(sim::piston::Moving),
    Bounds(sim::bounds::Data),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
#[cfg(feature = "skins")]
pub struct SkullData {
    pub skin: Option<std::sync::Arc<str>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct SignData {
    pub front: SignFace,
    pub back: SignFace,
    pub waxed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SignFace {
    pub lines: [Vec<Span>; 4],
    pub color: u32,
    pub glowing: bool,
}

impl Default for SignFace {
    fn default() -> SignFace {
        SignFace {
            lines: [const { Vec::new() }; 4],
            color: dye_text_color("black"),
            glowing: false,
        }
    }
}

fn dye_text_color(name: &str) -> u32 {
    let black = DYES.len() - 1;
    DYES[id_by_name(name).unwrap_or(black)].text_color
}

struct Entry {
    kind: BlockEntityKind,
    data: Arc<BlockEntityData>,
    anim: Anim,
    private: sim::Private,
    /// Ticks a finished piston move keeps drawing after its block
    /// changed, while the terrain remeshes the block it became.
    linger: u8,
}

/// How long a finished piston move lingers (`Entry::linger`).
const PISTON_LINGER_TICKS: u8 = 2;

impl Entry {
    fn moving_piston(&self) -> bool {
        matches!(&*self.data, BlockEntityData::Piston(_))
    }
}

impl Entry {
    fn new(kind: BlockEntityKind, data: Arc<BlockEntityData>) -> Entry {
        Entry {
            kind,
            anim: Anim::new(kind, &data),
            data,
            private: sim::Private::None,
            linger: 0,
        }
    }
}

#[derive(Default)]
struct Store {
    entries: HashMap<[i32; 3], Entry>,
    states: HashMap<u16, Arc<BlockStateInfo>>,
    kinds: HashMap<u16, Option<BlockEntityKind>>,
    published: Arc<HashMap<[i32; 3], BlockEntityInfo>>,
    next_rev: u64,
    game_time: u64,
    /// Chunks that arrived since the last [`publish`], to look for modded
    /// chests and signs in: the packet's block entities leave the mods' out.
    arrived: Vec<ChunkPos>,
    /// Modded signs' text that came before their block was in the world.
    early_signs: HashMap<[i32; 3], BlockEntityData>,
}

/// How many [`Store::early_signs`] wait at most (a server may send text for
/// blocks that never come).
const MAX_EARLY_SIGNS: usize = 4096;

static STORE: OnceLock<Mutex<Store>> = OnceLock::new();

fn store() -> MutexGuard<'static, Store> {
    match STORE.get_or_init(Default::default).lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub fn on_chunk(chunk_x: i32, chunk_z: i32, entities: &[PacketBlockEntity]) {
    let mut store = store();
    if dumped::has_blocks() {
        store.arrived.push(ChunkPos::new(chunk_x, chunk_z));
    }
    let empty = NbtCompound::default();
    for entity in entities {
        let x = chunk_x * 16 + ((entity.packed_xz >> 4) & 15) as i32;
        let z = chunk_z * 16 + (entity.packed_xz & 15) as i32;
        let y = entity.y as i16 as i32;
        store.insert(
            [x, y, z],
            entity.kind,
            entity.tag.0.as_ref().unwrap_or(&empty),
        );
    }
}

pub fn on_block_entity_data(packet: &ClientboundBlockEntityData) {
    let pos = [packet.pos.x, packet.pos.y, packet.pos.z];
    store().insert(pos, packet.block_entity_type, &packet.tag);
}

/// A mod's block entity, by its type id and network NBT, which azalea's
/// packets can't hold: a sign's text is kept, anything else is the mod API's.
pub fn on_modded_block_entity(pos: [i32; 3], name: &str, nbt: &[u8]) {
    if !dumped::block(name).is_some_and(|look| look.sign.is_some()) {
        return;
    }
    if let Some(data) = read_sign(nbt) {
        store().put_sign(pos, data);
    }
}

fn read_sign(nbt: &[u8]) -> Option<BlockEntityData> {
    let tag = simdnbt::owned::read_unnamed(&mut std::io::Cursor::new(nbt)).ok()?;
    let simdnbt::owned::Nbt::Some(tag) = tag else {
        return None;
    };
    Some(BlockEntityData::Sign(sign_data(&tag)))
}

fn is_sign(kind: BlockEntityKind) -> bool {
    matches!(kind, BlockEntityKind::Sign | BlockEntityKind::HangingSign)
}

pub fn on_block_event(packet: &ClientboundBlockEvent, world: &azalea_world::World) {
    let pos = [packet.pos.x, packet.pos.y, packet.pos.z];
    let mut store = store();
    let game_time = store.game_time;
    if let Some(entry) = store.entries.get_mut(&pos) {
        entry
            .anim
            .event(packet.action_id, packet.action_parameter, game_time);
        return;
    }
    let moved = sim::piston::block_event(world, pos, packet.action_id, packet.action_parameter);
    if moved.is_empty() {
        return;
    }
    let writes = sim::piston::world_writes(world, pos, packet.action_id, &moved);
    for (pos, moving) in moved {
        let data = Arc::new(BlockEntityData::Piston(moving));
        store
            .entries
            .insert(pos, Entry::new(BlockEntityKind::Piston, data));
    }
    // The block-change hook takes the store again.
    drop(store);
    for (pos, state) in writes {
        world.set_block_state(BlockPos::new(pos[0], pos[1], pos[2]), state);
    }
}

pub fn on_block_change(pos: BlockPos, new: BlockState) {
    let key = [pos.x, pos.y, pos.z];
    let mut store = store();
    match store.kind_of(new) {
        Some(kind) => match store.entries.get_mut(&key) {
            Some(entry) if entry.kind == kind => {}
            _ => {
                let data = store.early_sign(key, kind);
                store.entries.insert(key, Entry::new(kind, Arc::new(data)));
            }
        },
        // A piston move that just finished lingers (`publish`).
        None => {
            store.early_signs.remove(&key);
            if !store.entries.get(&key).is_some_and(Entry::moving_piston) {
                store.entries.remove(&key);
            }
        }
    }
}

pub fn on_forget_chunk(chunk_x: i32, chunk_z: i32) {
    let mut store = store();
    store
        .entries
        .retain(|pos, _| pos[0] >> 4 != chunk_x || pos[2] >> 4 != chunk_z);
    store.arrived.retain(|c| (c.x, c.z) != (chunk_x, chunk_z));
    store
        .early_signs
        .retain(|pos, _| pos[0] >> 4 != chunk_x || pos[2] >> 4 != chunk_z);
}

pub fn reset() {
    let mut store = store();
    store.entries.clear();
    store.arrived.clear();
    store.early_signs.clear();
    // The next server's modded blocks take the same state ids.
    store.states.clear();
    store.kinds.clear();
    store.published = Default::default();
}

impl Store {
    fn kind_of(&mut self, state: BlockState) -> Option<BlockEntityKind> {
        *self
            .kinds
            .entry(state.id())
            .or_insert_with(|| kind_for_state(state))
    }

    /// Adds the modded chests and signs of the chunks that arrived.
    fn find_modded_looks(&mut self, world: &azalea_world::World) {
        for at in std::mem::take(&mut self.arrived) {
            let Some(chunk) = world.chunks.get(&at) else {
                self.arrived.push(at);
                continue;
            };
            let chunk = chunk.read();
            let mut found = Vec::new();
            for (i, section) in chunk.sections.iter().enumerate() {
                let mut kind = |s: BlockState| {
                    let looks = [
                        BlockEntityKind::Chest,
                        BlockEntityKind::Sign,
                        BlockEntityKind::HangingSign,
                    ];
                    let modded = !s.is_vanilla();
                    let kind = modded.then(|| self.kind_of(s)).flatten();
                    kind.filter(|k| looks.contains(k))
                };
                let any = match &section.states.palette {
                    Palette::SingleValue(s) => kind(*s).is_some(),
                    Palette::Linear(list) | Palette::Hashmap(list) => {
                        list.iter().any(|s| kind(*s).is_some())
                    }
                    Palette::Global => true,
                };
                if !any {
                    continue;
                }
                let base = world.chunks.min_y() + i as i32 * 16;
                for n in 0..4096u32 {
                    let (x, y, z) = (n & 15, n >> 8, (n >> 4) & 15);
                    let at_block = ChunkSectionBlockPos::new(x as u8, y as u8, z as u8);
                    if let Some(kind) = kind(section.get_block_state(at_block)) {
                        let pos = [at.x * 16 + x as i32, base + y as i32, at.z * 16 + z as i32];
                        found.push((pos, kind));
                    }
                }
            }
            for (pos, kind) in found {
                // One of vanilla's type came in the packet, with its text.
                if self.entries.get(&pos).is_none_or(|e| e.kind != kind) {
                    let data = self.early_sign(pos, kind);
                    self.put(pos, kind, data);
                }
            }
        }
    }

    fn put_sign(&mut self, pos: [i32; 3], data: BlockEntityData) {
        match self.entries.get(&pos).map(|e| e.kind) {
            Some(kind) if is_sign(kind) => self.put(pos, kind, data),
            _ if self.early_signs.len() < MAX_EARLY_SIGNS => {
                self.early_signs.insert(pos, data);
            }
            _ => {}
        }
    }

    /// The text that came early for a block of `kind` now in the world.
    fn early_sign(&mut self, pos: [i32; 3], kind: BlockEntityKind) -> BlockEntityData {
        let data = self.early_signs.remove(&pos);
        data.filter(|_| is_sign(kind)).unwrap_or_default()
    }

    fn insert(&mut self, pos: [i32; 3], kind: BlockEntityKind, tag: &NbtCompound) {
        // The game-master blocks' editors read their raw data.
        if matches!(
            kind,
            BlockEntityKind::StructureBlock
                | BlockEntityKind::TestInstanceBlock
                | BlockEntityKind::Jigsaw
                | BlockEntityKind::TestBlock
        ) {
            crate::gui::op_blocks::store_tag(pos, tag);
        }
        self.put(pos, kind, decode(kind, tag));
    }

    fn put(&mut self, pos: [i32; 3], kind: BlockEntityKind, data: BlockEntityData) {
        match self.entries.get_mut(&pos) {
            Some(entry) if entry.kind == kind => {
                if *entry.data != data {
                    entry.anim.on_data(&data);
                    entry.data = Arc::new(data);
                }
            }
            _ => {
                self.entries.insert(pos, Entry::new(kind, Arc::new(data)));
            }
        }
    }
}

/// A modded block's chest or sign look, if its block entity is one.
fn dumped_look(state: BlockState) -> Option<Arc<BlockLook>> {
    if state.is_vanilla() {
        return None;
    }
    crate::blocks::modded::with_state(state.id(), |s| s.block_entity)
        .flatten()
        .and_then(dumped::block)
}

fn kind_for_state(state: BlockState) -> Option<BlockEntityKind> {
    let block = crate::util::block_model::block_id(state);
    match dumped_look(state) {
        Some(look) if look.sign.is_none() => Some(BlockEntityKind::Chest),
        Some(_) if block.contains("hanging") => Some(BlockEntityKind::HangingSign),
        Some(_) => Some(BlockEntityKind::Sign),
        None => kind_for_block(block),
    }
}

pub(crate) fn kind_for_block(id: &str) -> Option<BlockEntityKind> {
    let kind = match id {
        "skeleton_skull"
        | "skeleton_wall_skull"
        | "wither_skeleton_skull"
        | "wither_skeleton_wall_skull"
        | "player_head"
        | "player_wall_head"
        | "zombie_head"
        | "zombie_wall_head"
        | "creeper_head"
        | "creeper_wall_head"
        | "dragon_head"
        | "dragon_wall_head"
        | "piglin_head"
        | "piglin_wall_head" => BlockEntityKind::Skull,
        "ender_chest" => BlockEntityKind::EnderChest,
        "trapped_chest" => BlockEntityKind::TrappedChest,
        "chest" => BlockEntityKind::Chest,
        "lectern" => BlockEntityKind::Lectern,
        "spawner" => BlockEntityKind::MobSpawner,
        "trial_spawner" => BlockEntityKind::TrialSpawner,
        "vault" => BlockEntityKind::Vault,
        "moving_piston" => BlockEntityKind::Piston,
        "enchanting_table" => BlockEntityKind::EnchantingTable,
        "end_portal" => BlockEntityKind::EndPortal,
        "end_gateway" => BlockEntityKind::EndGateway,
        "beacon" => BlockEntityKind::Beacon,
        "structure_block" => BlockEntityKind::StructureBlock,
        "test_instance_block" => BlockEntityKind::TestInstanceBlock,
        "jigsaw" => BlockEntityKind::Jigsaw,
        "test_block" => BlockEntityKind::TestBlock,
        "conduit" => BlockEntityKind::Conduit,
        "bell" => BlockEntityKind::Bell,
        "decorated_pot" => BlockEntityKind::DecoratedPot,
        "suspicious_sand" | "suspicious_gravel" => BlockEntityKind::BrushableBlock,
        _ if id.ends_with("copper_chest") => BlockEntityKind::Chest,
        // A mod may put its material last: `white_hanging_canvas_sign`.
        _ if id.ends_with("_sign") && id.contains("hanging") => BlockEntityKind::HangingSign,
        _ if id.ends_with("_sign") => BlockEntityKind::Sign,
        _ if id.ends_with("_banner") => BlockEntityKind::Banner,
        _ if id.ends_with("shulker_box") => BlockEntityKind::ShulkerBox,
        _ if id.ends_with("campfire") => BlockEntityKind::Campfire,
        _ if id.ends_with("_shelf") => BlockEntityKind::Shelf,
        _ if id.ends_with("copper_golem_statue") => BlockEntityKind::CopperGolemStatue,
        _ => return None,
    };
    Some(kind)
}

fn decode(kind: BlockEntityKind, tag: &NbtCompound) -> BlockEntityData {
    match kind {
        BlockEntityKind::Sign | BlockEntityKind::HangingSign => {
            BlockEntityData::Sign(sign_data(tag))
        }
        BlockEntityKind::Banner => BlockEntityData::Banner(super::banner::BannerData {
            layers: banner_layers(tag),
        }),
        #[cfg(feature = "skins")]
        BlockEntityKind::Skull => BlockEntityData::Skull(skull_data(tag)),
        BlockEntityKind::DecoratedPot => BlockEntityData::Pot(sim::pot::decode(tag)),
        BlockEntityKind::Conduit => BlockEntityData::Conduit(sim::conduit::decode(tag)),
        BlockEntityKind::MobSpawner | BlockEntityKind::TrialSpawner => {
            BlockEntityData::Spawner(sim::spawner::decode(kind, tag))
        }
        BlockEntityKind::Vault => BlockEntityData::Vault(sim::vault::decode(tag)),
        BlockEntityKind::EndGateway => BlockEntityData::Gateway(sim::gateway::decode(tag)),
        BlockEntityKind::Campfire => BlockEntityData::Campfire(sim::items::campfire(tag)),
        BlockEntityKind::Shelf => BlockEntityData::Shelf(sim::items::shelf(tag)),
        BlockEntityKind::BrushableBlock => BlockEntityData::Brushable(sim::items::brushable(tag)),
        BlockEntityKind::StructureBlock | BlockEntityKind::TestInstanceBlock => {
            BlockEntityData::Bounds(sim::bounds::decode(kind, tag))
        }
        _ => BlockEntityData::None,
    }
}

#[cfg(feature = "skins")]
fn skull_data(tag: &NbtCompound) -> SkullData {
    let Some(profile) = tag.compound("profile") else {
        return SkullData::default();
    };
    let Some(properties) = profile.get("properties") else {
        return SkullData::default();
    };

    let packed = match properties {
        NbtTag::Compound(map) => map
            .list("textures")
            .and_then(|list| list.strings())
            .and_then(<[_]>::first)
            .map(|value| value.as_str().to_string()),
        NbtTag::List(list) => list.compounds().and_then(|entries| {
            entries
                .iter()
                .find(|entry| {
                    entry
                        .string("name")
                        .is_some_and(|name| name.to_string() == "textures")
                })
                .and_then(|entry| entry.string("value"))
                .map(|value| value.to_string())
        }),
        _ => None,
    };

    let skin = packed
        .as_deref()
        .map(crate::client::skins::parse_textures)
        .and_then(|refs| refs.body);
    if let Some(url) = &skin {
        crate::client::skins::request(url, crate::client::skins::Kind::Body);
    }
    SkullData { skin }
}

fn sign_data(tag: &NbtCompound) -> SignData {
    SignData {
        front: tag
            .compound("front_text")
            .map(sign_face)
            .unwrap_or_default(),
        back: tag.compound("back_text").map(sign_face).unwrap_or_default(),
        waxed: tag.byte("is_waxed").unwrap_or(0) != 0,
    }
}

fn sign_face(tag: &NbtCompound) -> SignFace {
    // 1.21.1 stores each line as JSON text.
    let json = crate::protocol::session() == 767;
    let mut face = SignFace {
        color: tag
            .string("color")
            .map(|s| dye_text_color(&s.to_string()))
            .unwrap_or_else(|| dye_text_color("black")),
        glowing: tag.byte("has_glowing_text").unwrap_or(0) != 0,
        ..SignFace::default()
    };
    if let Some(messages) = tag.list("messages") {
        for (i, message) in messages.as_nbt_tags().into_iter().take(4).enumerate() {
            face.lines[i] = sign_line(&message, json);
        }
    }
    face
}

fn banner_layers(tag: &NbtCompound) -> Vec<super::banner::BannerLayer> {
    let Some(patterns) = tag.list("patterns") else {
        return Vec::new();
    };
    patterns
        .as_nbt_tags()
        .into_iter()
        .filter_map(|tag| {
            let entry = tag.compound()?;
            let asset = match entry.string("pattern") {
                Some(id) => {
                    let id = id.to_string();
                    super::banner::asset_for(id.strip_prefix("minecraft:").unwrap_or(&id))
                }
                None => {
                    let inline = entry.compound("pattern")?.string("asset_id")?.to_string();
                    Box::from(inline.strip_prefix("minecraft:").unwrap_or(&inline))
                }
            };
            Some(super::banner::BannerLayer {
                asset,
                color: id_by_name(&entry.string("color")?.to_string()).unwrap_or(0) as u8,
            })
        })
        .take(super::banner::MAX_PATTERNS)
        .collect()
}

fn sign_line(tag: &NbtTag, json: bool) -> Vec<Span> {
    let text = match tag.string() {
        Some(line) if json => serde_json::from_str(&line.to_string()).ok(),
        _ => component(tag),
    };
    let Some(text) = text else {
        return Vec::new();
    };
    let mut spans = crate::client::chat_text::to_spans(&text);
    for span in &mut spans {
        if span.style.color == Style::default().color {
            span.style.color = INHERIT_COLOR;
        }
    }
    spans
}

pub const INHERIT_COLOR: u32 = 0x0100_0000;

fn component(tag: &NbtTag) -> Option<azalea_chat::FormattedText> {
    crate::client::chat_text::from_nbt_tag(tag)
}

pub fn publish(
    world: &azalea_world::World,
    game_time: u64,
    players: &[[f64; 3]],
) -> Option<Arc<HashMap<[i32; 3], BlockEntityInfo>>> {
    let mut store = store();
    let store = &mut *store;
    store.game_time = game_time;
    store.find_modded_looks(world);

    let mut snapshot: HashMap<[i32; 3], BlockEntityInfo> =
        HashMap::with_capacity(store.entries.len());
    let mut changed = false;
    let states = &mut store.states;
    let kinds = &mut store.kinds;
    let published = &store.published;
    let next_rev = &mut store.next_rev;
    store.entries.retain(|pos, entry| {
        let block_pos = BlockPos::new(pos[0], pos[1], pos[2]);
        let Some(state) = world.get_block_state(block_pos) else {
            changed = true;
            return false;
        };
        if kinds
            .entry(state.id())
            .or_insert_with(|| kind_for_state(state))
            .is_none()
        {
            // A finished piston move keeps drawing for a moment, so the
            // block doesn't vanish until the terrain shows what it became.
            if !entry.moving_piston() {
                changed = true;
                return false;
            }
            entry.linger = match entry.linger {
                0 => PISTON_LINGER_TICKS,
                1 => {
                    changed = true;
                    return false;
                }
                n => n - 1,
            };
        }
        let resolved_state = resolve(states, state);
        #[cfg(audio)]
        crate::play::entity_sounds::block_entity_tick(state, *pos);
        entry.anim.tick(
            &TickCtx {
                world,
                pos: *pos,
                state: &resolved_state,
                data: &entry.data,
                game_time,
                players,
            },
            &mut entry.private,
        );
        let info = BlockEntityInfo {
            kind: entry.kind,
            state: resolved_state,
            data: entry.data.clone(),
            anim: entry.anim.clone(),
            partner: None,
            rev: 0,
        };
        snapshot.insert(*pos, info);
        true
    });

    let halves: Vec<[i32; 3]> = snapshot
        .iter()
        .filter(|(_, info)| info.state.chest_half != ChestHalf::Single)
        .map(|(pos, _)| *pos)
        .collect();
    for pos in halves {
        let Some(info) = snapshot.get(&pos) else {
            continue;
        };
        let partner = chest_partner(pos, info, &snapshot);
        if let Some(info) = snapshot.get_mut(&pos) {
            info.partner = partner;
        }
    }

    for (pos, info) in snapshot.iter_mut() {
        match published.get(pos) {
            Some(old) if *old == *info => info.rev = old.rev,
            _ => {
                *next_rev = next_rev.wrapping_add(1);
                info.rev = *next_rev;
                changed = true;
            }
        }
    }
    changed |= snapshot.len() != published.len();

    if !changed {
        return None;
    }
    let snapshot = Arc::new(snapshot);
    store.published = snapshot.clone();
    Some(snapshot)
}

fn resolve(
    cache: &mut HashMap<u16, Arc<BlockStateInfo>>,
    state: BlockState,
) -> Arc<BlockStateInfo> {
    cache
        .entry(state.id())
        .or_insert_with(|| {
            let block = crate::blocks::info::info(state);
            let mut info = BlockStateInfo::new(
                state.id(),
                block.id.to_string(),
                block
                    .map()
                    .into_iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            );
            info.look = dumped_look(state);
            Arc::new(info)
        })
        .clone()
}

fn chest_partner(
    pos: [i32; 3],
    info: &BlockEntityInfo,
    all: &HashMap<[i32; 3], BlockEntityInfo>,
) -> Option<[i32; 3]> {
    let left = match info.state.chest_half {
        ChestHalf::Left => true,
        ChestHalf::Right => false,
        ChestHalf::Single => return None,
    };
    let facing = info.state.facing?;
    let toward = if left {
        crate::blocks::facing::clockwise(facing)
    } else {
        crate::blocks::facing::counter_clockwise(facing)
    };
    if matches!(toward, Direction::Up | Direction::Down) {
        return None;
    }
    let step = toward.normal();
    let neighbour = [pos[0] + step.x, pos[1], pos[2] + step.z];
    let other = all.get(&neighbour)?;
    let opposite = if left {
        ChestHalf::Right
    } else {
        ChestHalf::Left
    };
    (other.state.block == info.state.block
        && other.state.chest_half == opposite
        && other.state.facing == Some(facing))
    .then_some(neighbour)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blockentities::sim::test_nbt::{compound, string};

    #[test]
    fn the_two_halves_of_a_double_chest_find_each_other() {
        let left = Arc::new(BlockStateInfo::new(
            1,
            "chest".to_string(),
            HashMap::from([
                ("type".to_string(), "left".to_string()),
                ("facing".to_string(), "south".to_string()),
            ]),
        ));
        let right = Arc::new(BlockStateInfo::new(
            2,
            "chest".to_string(),
            HashMap::from([
                ("type".to_string(), "right".to_string()),
                ("facing".to_string(), "south".to_string()),
            ]),
        ));
        let info = |state: Arc<BlockStateInfo>| BlockEntityInfo {
            kind: BlockEntityKind::Chest,
            state,
            data: Arc::new(BlockEntityData::None),
            anim: Anim::None,
            partner: None,
            rev: 0,
        };
        let all = HashMap::from([([0, 64, 0], info(left)), ([-1, 64, 0], info(right))]);
        assert_eq!(
            chest_partner([0, 64, 0], &all[&[0, 64, 0]], &all),
            Some([-1, 64, 0])
        );
        assert_eq!(
            chest_partner([-1, 64, 0], &all[&[-1, 64, 0]], &all),
            Some([0, 64, 0])
        );
    }

    #[test]
    fn a_modded_chest_in_an_arriving_chunk_is_found() {
        use azalea_world::Chunk;
        let modded = BlockState::from_network(BlockState::MAX_STATE as u32 + 900);
        assert!(!modded.is_vanilla());
        let mut world = azalea_world::World::default();
        let at = ChunkPos::new(-2, 3);
        let mut store = Store::default();
        store.arrived.push(at);
        store
            .kinds
            .insert(modded.id(), Some(BlockEntityKind::Chest));
        store.find_modded_looks(&world);
        assert_eq!(store.arrived.len(), 1, "waits for its chunk");

        let pos = BlockPos::new(-2 * 16 + 5, -40, 3 * 16 + 9);
        let mut chunk = Chunk::default();
        chunk.set_block_state(&(&pos).into(), modded, world.chunks.min_y());
        // The world keeps chunks weakly.
        let _chunk = world.chunks.upsert(at, chunk);
        store.find_modded_looks(&world);
        let found: Vec<_> = store.entries.iter().map(|(p, e)| (*p, e.kind)).collect();
        assert_eq!(found, [([pos.x, pos.y, pos.z], BlockEntityKind::Chest)]);
        assert!(store.arrived.is_empty());

        // A sign the packet did carry keeps its text.
        let key = [pos.x, pos.y, pos.z];
        store.kinds.insert(modded.id(), Some(BlockEntityKind::Sign));
        let text = BlockEntityData::Sign(SignData {
            waxed: true,
            ..SignData::default()
        });
        store.put(key, BlockEntityKind::Sign, text.clone());
        store.arrived.push(at);
        store.find_modded_looks(&world);
        assert_eq!(*store.entries[&key].data, text);

        // A mod's own type: its text comes ahead of the chunk, then on edits.
        store.entries.clear();
        store.put_sign(key, text.clone());
        assert!(store.entries.is_empty(), "no block yet");
        store.arrived.push(at);
        store.find_modded_looks(&world);
        assert_eq!(*store.entries[&key].data, text);
        assert!(store.early_signs.is_empty());
        store.put_sign(key, BlockEntityData::Sign(SignData::default()));
        assert_ne!(*store.entries[&key].data, text);
    }

    #[test]
    fn a_modded_sign_s_network_nbt_reads_and_bad_nbt_is_refused() {
        let face = compound(vec![(
            "messages",
            NbtTag::List(simdnbt::owned::NbtList::String(vec![
                "one".into(),
                "two".into(),
            ])),
        )]);
        let mut bytes = Vec::new();
        simdnbt::owned::Nbt::new(
            "".into(),
            compound(vec![("front_text", NbtTag::Compound(face))]),
        )
        .write_unnamed(&mut bytes);
        let Some(BlockEntityData::Sign(sign)) = read_sign(&bytes) else {
            panic!("reads");
        };
        assert_eq!(sign.front.lines[1][0].text, "two");
        assert_eq!(read_sign(&bytes[..bytes.len() / 2]), None);
        assert_eq!(read_sign(&[]), None);
        // Lists nested past the limit.
        let mut deep = vec![10, 9, 0, 0];
        deep.extend([9, 0, 0, 0, 1].repeat(5000));
        assert_eq!(read_sign(&deep), None);
    }

    #[test]
    fn a_1_21_1_sign_line_is_json() {
        let spans = sign_line(&string(r#"{"text":"hi","color":"red"}"#), true);
        assert_eq!((spans.len(), spans[0].text.as_str()), (1, "hi"));
        assert_eq!(spans[0].style.color, 0xFF_5555);
        assert!(sign_line(&string("\"\""), true).is_empty());
        assert!(sign_line(&string("{bad"), true).is_empty());
    }

    #[test]
    fn a_single_chest_stands_alone() {
        let single = Arc::new(BlockStateInfo::new(
            3,
            "chest".to_string(),
            HashMap::from([
                ("type".to_string(), "single".to_string()),
                ("facing".to_string(), "north".to_string()),
            ]),
        ));
        let info = BlockEntityInfo {
            kind: BlockEntityKind::Chest,
            state: single,
            data: Arc::new(BlockEntityData::None),
            anim: Anim::None,
            partner: None,
            rev: 0,
        };
        let all = HashMap::from([([0, 64, 0], info.clone())]);
        assert_eq!(chest_partner([0, 64, 0], &info, &all), None);
    }

    #[test]
    fn dye_colours_match_the_vanilla_table() {
        assert_eq!(dye_text_color("black"), 0);
        assert_eq!(dye_text_color("white"), 0xFF_FFFF);
        assert_eq!(dye_text_color("blue"), 0x0000_FF);
        assert_eq!(dye_text_color("not a colour"), 0);
    }

    #[test]
    fn a_plain_sign_line_decodes_to_one_span() {
        let tag = string("hello");
        let spans = sign_line(&tag, false);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].text, "hello");
        assert_eq!(spans[0].style.color, INHERIT_COLOR);
    }

    #[test]
    fn a_coloured_sign_line_keeps_its_colour() {
        let tag = NbtTag::Compound(compound(vec![
            ("text", string("hi")),
            ("color", string("red")),
        ]));
        let spans = sign_line(&tag, false);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].style.color, 0xFF_5555);
    }
}
