//! Modded block entities: what the last protocol hop took out of chunk and
//! `block_entity_data` packets (azalea can't hold a modded type), kept by
//! position. Each tick, `tick` asks the owning plugin for a rig wherever
//! something changed (its NBT, its block state, or a face neighbour's
//! state), ticks the types a plugin simulates client-side (`Plugin::tick`)
//! near the player, and publishes every rig for the renderer.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use parking_lot::Mutex;
use serde_json::Value;

/// A modded block entity as the server sent it.
struct Entry {
    kind: String,
    nbt: Arc<Value>,
    /// The game time its NBT arrived (the first tick after it did).
    nbt_time: Option<i64>,
    /// The `nbt_time` of the data this replaced.
    last_nbt_time: Option<i64>,
    /// The block state it had when its rig was last made; a change re-asks.
    state: Option<u16>,
    /// Its six face neighbours' states then (`FACES` order); a change
    /// re-asks, for connection logic.
    around: Option<[u16; 6]>,
    dirty: bool,
}

/// Face neighbour offsets: down, up, north, south, west, east.
const FACES: [[i32; 3]; 6] = [
    [0, -1, 0],
    [0, 1, 0],
    [0, 0, -1],
    [0, 0, 1],
    [-1, 0, 0],
    [1, 0, 0],
];

/// A rig for the renderer, with the revision it was made at.
#[derive(Clone)]
pub struct Placed {
    pub rig: Arc<torch_mod_api::Rig>,
    pub rev: u64,
    /// Bumped each tick a ticking rig's transforms move (same parts).
    pub frame: u64,
    /// The parts' transforms at the last few game times they moved at,
    /// oldest first; the last is `rig`'s. The renderer blends the two
    /// either side of the time it shows, which trails the newest.
    pub frames: Arc<[Frame]>,
    /// Its type doesn't tick: the parts stay where they're drawn.
    pub still: bool,
    /// Its block is solid, so dark inside: lit by the block above.
    pub solid: bool,
}

/// A rig's parts' poses at a game time.
pub type Frame = (u64, Arc<[Pose]>);

/// Where a part is: its transform, and an item's as a flat sprite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pose {
    pub transform: torch_mod_api::Transform,
    pub flat: Option<torch_mod_api::Transform>,
}

/// Frames kept: the shown time trails the newest by up to two ticks.
const FRAMES: usize = 3;

fn transforms(rig: &torch_mod_api::Rig) -> Arc<[Pose]> {
    rig.parts.iter().map(pose).collect()
}

fn pose(p: &torch_mod_api::Part) -> Pose {
    let flat = match &p.geometry {
        torch_mod_api::Geometry::Item { flat, .. } => *flat,
        _ => None,
    };
    Pose {
        transform: p.transform,
        flat,
    }
}

/// What a part draws, where aside: an item's flat transform is its pose.
fn look(g: &torch_mod_api::Geometry) -> std::borrow::Cow<'_, torch_mod_api::Geometry> {
    match g {
        torch_mod_api::Geometry::Item {
            item,
            flat: Some(_),
        } => std::borrow::Cow::Owned(torch_mod_api::Geometry::Item {
            item: item.clone(),
            flat: None,
        }),
        _ => std::borrow::Cow::Borrowed(g),
    }
}

/// A redrawn rig's frames. Each new part takes the history of the old part
/// it most likely is (the same look, nearest, within a block), so an item
/// arriving on a belt doesn't restart every other item's motion.
fn carried_frames(old: Option<&Placed>, rig: &torch_mod_api::Rig, game_time: u64) -> Arc<[Frame]> {
    let now = transforms(rig);
    let Some(old) = old else {
        return Arc::new([(game_time, now)]);
    };
    let mut used = vec![false; old.rig.parts.len()];
    let from: Vec<Option<usize>> = rig
        .parts
        .iter()
        .map(|p| {
            let near = old
                .rig
                .parts
                .iter()
                .enumerate()
                .filter(|(j, o)| {
                    !used[*j]
                        && look(&o.geometry) == look(&p.geometry)
                        && o.animation == p.animation
                })
                .map(|(j, o)| {
                    let d = [0, 1, 2].map(|k| o.transform.translate[k] - p.transform.translate[k]);
                    (j, d[0] * d[0] + d[1] * d[1] + d[2] * d[2])
                })
                .filter(|(_, d)| *d <= 16.0 * 16.0)
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map(|(j, _)| j);
            if let Some(j) = near {
                used[j] = true;
            }
            near
        })
        .collect();
    let mut frames: Vec<Frame> = old
        .frames
        .iter()
        .filter(|f| f.0 < game_time)
        .map(|(t, was)| {
            let carried = from
                .iter()
                .zip(now.iter())
                .map(|(j, n)| j.and_then(|j| was.get(j).copied()).unwrap_or(*n))
                .collect();
            (*t, carried)
        })
        .collect();
    frames.push((game_time, now));
    let skip = frames.len().saturating_sub(FRAMES);
    frames.into_iter().skip(skip).collect()
}

/// `MC_MODAPI_TRACE=<file>`: every view made from the server's data goes
/// to `file` as a JSON line, so `torch-port-check --trace` can replay a
/// session against a port's client-side simulation.
static TRACE: std::sync::LazyLock<Mutex<Option<std::io::BufWriter<std::fs::File>>>> =
    std::sync::LazyLock::new(|| {
        let file = crate::platform::env::var("MC_MODAPI_TRACE")
            .ok()
            .and_then(|path| {
                std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .inspect_err(|e| crate::log_warn!("modapi", "trace {path}: {e}"))
                    .ok()
            });
        Mutex::new(file.map(std::io::BufWriter::new))
    });

fn trace(view: &torch_mod_api::BlockEntityView) {
    use std::io::Write;
    let mut trace = TRACE.lock();
    if let Some(out) = trace.as_mut() {
        if let Ok(line) = serde_json::to_string(view) {
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    }
}

/// Ticking types are simulated this close to the player, in blocks.
const TICK_DISTANCE: f64 = 96.0;

/// Whether two rigs have the same parts, transforms aside: a ticking rig
/// whose parts only moved blends instead of drawing afresh.
pub(super) fn same_parts(a: &torch_mod_api::Rig, b: &torch_mod_api::Rig) -> bool {
    a.parts.len() == b.parts.len()
        && a.parts.iter().zip(&b.parts).all(|(x, y)| {
            look(&x.geometry) == look(&y.geometry)
                && x.animation == y.animation
                && x.scroll.as_ref().map(strip) == y.scroll.as_ref().map(strip)
                && x.retexture == y.retexture
                && x.parent == y.parent
                && x.tint == y.tint
                && (x.glowing, x.layer) == (y.glowing, y.layer)
        })
}

/// A scroll without its phase: a texture moved along (a pulley's coil) is
/// still the same part.
fn strip(s: &torch_mod_api::Scroll) -> (&str, &str, f32, f32) {
    (&s.from, &s.to, s.per_tick, s.span)
}

#[derive(Default)]
struct Store {
    entries: HashMap<[i32; 3], Entry>,
    rigs: HashMap<[i32; 3], Placed>,
    next_rev: u64,
    /// Types no loaded plugin handles, logged once each.
    unhandled: HashSet<String>,
    /// Rigs logged so far, by type: the first few of each go to the log.
    logged: HashMap<String, u32>,
    /// The game time ticking types were last ticked at.
    ticked: Option<u64>,
    /// The time of day clock at the last `tick`.
    day_time: i64,
    /// Where the player stood at the last `tick`.
    player: Option<[f64; 3]>,
}

/// How far a menu's block can be from the player (vanilla closes it past
/// 8 or so).
const MENU_REACH: f64 = 12.0;

impl Store {
    fn in_reach(&self, pos: [i32; 3]) -> bool {
        self.player
            .is_some_and(|p| (0..3).all(|i| (f64::from(pos[i]) + 0.5 - p[i]).abs() <= MENU_REACH))
    }
}

/// The modded block entities a screen may ask about: those the player
/// could have opened it from, and the blocks touching them.
pub(super) fn near_player() -> super::runtime::Near {
    let store = STORE.lock();
    let mut near = super::runtime::Near::default();
    for (&pos, e) in store
        .entries
        .iter()
        .filter(|(pos, _)| store.in_reach(**pos))
    {
        near.entities.insert(pos, (e.kind.clone(), e.nbt.clone()));
        if let Some(state) = e.state {
            near.blocks.insert(pos, state);
        }
        for ([dx, dy, dz], &state) in FACES.iter().zip(e.around.iter().flatten()) {
            if state != u16::MAX {
                let at = [pos[0] + dx, pos[1] + dy, pos[2] + dz];
                near.blocks.insert(at, state);
            }
        }
    }
    near
}

static STORE: std::sync::LazyLock<Mutex<Store>> = std::sync::LazyLock::new(Default::default);

/// Every rig, by block position; replaced each tick something changes.
static PUBLISHED: std::sync::LazyLock<parking_lot::RwLock<Arc<HashMap<[i32; 3], Placed>>>> =
    std::sync::LazyLock::new(Default::default);

/// The rigs to draw, by block position.
pub fn rigs() -> Arc<HashMap<[i32; 3], Placed>> {
    PUBLISHED.read().clone()
}

/// A modded block entity arrived (from a chunk or `block_entity_data`):
/// its type id and its network NBT.
pub fn on_block_entity(pos: [i32; 3], kind: String, nbt: &[u8]) {
    let nbt = read_network_nbt(nbt).unwrap_or(Value::Null);
    let mut store = STORE.lock();
    let last_nbt_time = store
        .entries
        .get(&pos)
        .and_then(|e| e.nbt_time.or(e.last_nbt_time));
    let new = store
        .entries
        .insert(
            pos,
            Entry {
                kind,
                nbt: Arc::new(nbt),
                nbt_time: None,
                last_nbt_time,
                state: None,
                around: None,
                dirty: true,
            },
        )
        .is_none();
    // An open screen may show what it holds.
    if store.in_reach(pos) {
        super::screens::refresh();
    }
    // A neighbour's connection logic may care what block entity is here.
    if new {
        for [dx, dy, dz] in FACES {
            if let Some(e) = store
                .entries
                .get_mut(&[pos[0] + dx, pos[1] + dy, pos[2] + dz])
            {
                e.dirty = true;
            }
        }
    }
}

/// The `nbt_time` of data first seen at `now`. Plugins tell new data by its
/// time, so a second update within one tick gets the next.
fn arrival(now: i64, last: Option<i64>) -> i64 {
    if last == Some(now) { now + 1 } else { now }
}

/// Asks again for the rigs of the block entities at `positions` (a mod
/// packet changed what the plugin knows about them).
pub fn redraw(positions: &[[i32; 3]]) {
    if positions.is_empty() {
        return;
    }
    let mut store = STORE.lock();
    for pos in positions {
        if let Some(entry) = store.entries.get_mut(pos) {
            entry.dirty = true;
        }
    }
}

/// A chunk left: its block entities go with it.
pub fn on_forget_chunk(chunk_x: i32, chunk_z: i32) {
    let mut store = STORE.lock();
    let inside = |pos: &[i32; 3]| pos[0] >> 4 == chunk_x && pos[2] >> 4 == chunk_z;
    store.entries.retain(|pos, _| !inside(pos));
    super::block_models::remove(inside);
    let before = store.rigs.len();
    store.rigs.retain(|pos, _| !inside(pos));
    // `tick` publishes only on change, and not at all once nothing's left.
    if store.rigs.len() != before {
        publish(&store);
    }
}

fn publish(store: &Store) {
    *PUBLISHED.write() = Arc::new(
        store
            .rigs
            .iter()
            .map(|(pos, placed)| (*pos, placed.clone()))
            .collect(),
    );
}

/// The first `max` bytes of `s` or fewer, cut at a char boundary.
fn clip(s: &str, max: usize) -> &str {
    &s[..s.floor_char_boundary(max)]
}

/// The type a captured block entity has, for tests.
#[cfg(test)]
pub fn kind_at(pos: [i32; 3]) -> Option<String> {
    STORE.lock().entries.get(&pos).map(|e| e.kind.clone())
}

/// A new connection: nothing from the last one stays.
pub fn reset() {
    *STORE.lock() = Store::default();
    super::ENTITY_DATA.lock().clear();
    super::block_models::reset();
    super::screens::reset();
    *PUBLISHED.write() = Arc::default();
}

/// Asks plugins for the rigs of block entities that changed, ticks the
/// client-simulated ones near `player`, then publishes. `world` answers
/// which block stands where; `day_time` is the time of day clock.
pub fn tick(world: &azalea_world::World, game_time: u64, day_time: i64, player: Option<[f64; 3]>) {
    let mut store = STORE.lock();
    let store = &mut *store;
    if store.entries.is_empty() && store.rigs.is_empty() {
        return;
    }
    store.day_time = day_time;
    store.player = player;
    let mut changed = false;
    // What the plugin may see: the blocks and block entities within `NEAR`,
    // and those its NBT names (`Registration::sees`).
    let near = |entries: &HashMap<[i32; 3], Entry>, pos: [i32; 3]| -> super::runtime::Near {
        let r = super::runtime::NEAR;
        let mut out = super::runtime::Near::default();
        let mut see = |at: [i32; 3]| {
            let block = azalea_core::position::BlockPos::new(at[0], at[1], at[2]);
            if let Some(state) = world.get_block_state(block) {
                out.blocks.insert(at, state.id());
            }
            if let Some(e) = entries.get(&at) {
                out.entities.insert(at, (e.kind.clone(), e.nbt.clone()));
            }
        };
        for dx in -r..=r {
            for dy in -r..=r {
                for dz in -r..=r {
                    see([pos[0] + dx, pos[1] + dy, pos[2] + dz]);
                }
            }
        }
        if let Some(e) = entries.get(&pos) {
            super::seen_from(&e.kind, pos, &e.nbt)
                .into_iter()
                .for_each(see);
        }
        out
    };
    let state_at = |at: [i32; 3]| {
        world.get_block_state(azalea_core::position::BlockPos::new(at[0], at[1], at[2]))
    };
    let mut gone = Vec::new();
    let mut todo = Vec::new();
    let mut turned = Vec::new();
    // Ticking types advance once per game tick, however often this runs.
    let new_tick = store.ticked != Some(game_time);
    store.ticked = Some(game_time);
    for (pos, entry) in store.entries.iter_mut() {
        let Some(state) = state_at(*pos) else {
            gone.push(*pos);
            continue;
        };
        let around = FACES.map(|[dx, dy, dz]| {
            state_at([pos[0] + dx, pos[1] + dy, pos[2] + dz]).map_or(u16::MAX, |s| s.id())
        });
        // Its block was broken or replaced: the entity went with it.
        if entry.state != Some(state.id())
            && crate::blocks::modded::with_state(state.id(), |s| s.block_entity)
                != Some(Some(entry.kind.as_str()))
        {
            gone.push(*pos);
            continue;
        }
        if entry.state != Some(state.id()) || entry.around != Some(around) {
            entry.state = Some(state.id());
            entry.around = Some(around);
            entry.dirty = true;
            turned.push(*pos);
        }
        let nbt_time = *entry
            .nbt_time
            .get_or_insert(arrival(game_time as i64, entry.last_nbt_time));
        if entry.dirty {
            entry.dirty = false;
            todo.push((*pos, state, nbt_time, false));
        }
        // Data arriving doesn't cost a tick: Java reads the packet, then
        // ticks. Skipping it stutters what syncs every few ticks (bearings).
        if new_tick
            && super::ticks(&entry.kind)
            && player.is_some_and(|p| {
                let d = [0, 1, 2].map(|i| f64::from(pos[i]) + 0.5 - p[i]);
                d[0] * d[0] + d[1] * d[1] + d[2] * d[2] < TICK_DISTANCE * TICK_DISTANCE
            })
        {
            todo.push((*pos, state, nbt_time, true));
        }
    }
    // An open screen may show a block it reads (the fire under a pot).
    if turned.iter().any(|pos| store.in_reach(*pos)) {
        super::screens::refresh();
    }
    let mut remesh = HashMap::new();
    for (pos, state, nbt_time, ticking) in todo {
        let pos = &pos;
        let entry = &store.entries[pos];
        if !ticking && super::models_block(&entry.kind) {
            if super::block_models::place(*pos, state, &entry.kind, &entry.nbt) {
                remesh.insert(pos.map(|c| c >> 4), *pos);
            }
            if !super::draws_block_entity(&entry.kind) {
                continue;
            }
        }
        let info = crate::blocks::info::info(state);
        let view = torch_mod_api::BlockEntityView {
            kind: entry.kind.clone(),
            pos: *pos,
            block: full_id(info.id),
            props: info
                .props()
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            nbt: (*entry.nbt).clone(),
            time: game_time as i64,
            nbt_time,
            day_time,
        };
        let answer = if ticking {
            super::tick_block_entity(&view, near(&store.entries, *pos))
        } else {
            trace(&view);
            super::block_entity(&view, near(&store.entries, *pos))
        };
        let rig = match answer {
            Some(Some(rig)) => Some(rig),
            // Failed (logged): the last rig stays rather than vanishing.
            Some(None) => continue,
            None => {
                if store.unhandled.insert(entry.kind.clone()) {
                    crate::log_info!("modapi", "no plugin draws {}", entry.kind);
                }
                None
            }
        };
        changed = true;
        let solid = crate::util::block_model::is_solid(state);
        match rig {
            Some(rig) if !rig.parts.is_empty() => {
                let seen = store.logged.entry(entry.kind.clone()).or_insert(0);
                if *seen < 3 {
                    *seen += 1;
                    let nbt = entry.nbt.to_string();
                    let nbt = clip(&nbt, 240);
                    let parts: Vec<String> = rig
                        .parts
                        .iter()
                        .map(|p| serde_json::to_string(p).unwrap_or_default())
                        .map(|p| clip(&p, 200).to_owned())
                        .collect();
                    crate::log_info!(
                        "modapi",
                        "{} at {pos:?} ({}): nbt {nbt}; parts {}",
                        entry.kind,
                        view.block,
                        parts.join(" | ")
                    );
                }
                // Only transforms moved: keep the parts and blend.
                if let Some(old) = store.rigs.get_mut(pos)
                    && same_parts(&old.rig, &rig)
                {
                    old.solid = solid;
                    if old.rig.parts != rig.parts {
                        let mut frames: Vec<Frame> = old
                            .frames
                            .iter()
                            .filter(|f| f.0 < game_time)
                            .cloned()
                            .collect();
                        frames.push((game_time, transforms(&rig)));
                        let skip = frames.len().saturating_sub(FRAMES);
                        old.frames = frames.into_iter().skip(skip).collect();
                        old.rig = Arc::new(rig);
                        old.frame += 1;
                    }
                    continue;
                }
                store.next_rev += 1;
                let frames = carried_frames(store.rigs.get(pos), &rig, game_time);
                store.rigs.insert(
                    *pos,
                    Placed {
                        rig: Arc::new(rig),
                        rev: store.next_rev,
                        frame: 0,
                        frames,
                        still: !super::ticks(&entry.kind),
                        solid,
                    },
                );
            }
            _ => {
                store.rigs.remove(pos);
            }
        }
    }
    if !gone.is_empty() {
        super::block_models::remove(|pos| gone.contains(pos));
    }
    // Once a section, however many of its blocks changed.
    for pos in remesh.into_values() {
        crate::client::worldsync::remesh_block(pos);
    }
    for pos in gone {
        store.entries.remove(&pos);
        store.rigs.remove(&pos);
        changed = true;
    }
    if changed {
        publish(store);
    }
}

/// The plugin's view of the block entity at `pos`, if one was captured
/// and its block is loaded.
fn view_at(
    store: &Store,
    world: &azalea_world::World,
    pos: [i32; 3],
) -> Option<torch_mod_api::BlockEntityView> {
    let entry = store.entries.get(&pos)?;
    let state =
        world.get_block_state(azalea_core::position::BlockPos::new(pos[0], pos[1], pos[2]))?;
    let info = crate::blocks::info::info(state);
    let time = store.ticked.unwrap_or(0) as i64;
    Some(torch_mod_api::BlockEntityView {
        kind: entry.kind.clone(),
        pos,
        block: full_id(info.id),
        props: info
            .props()
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
        nbt: (*entry.nbt).clone(),
        time,
        nbt_time: entry.nbt_time.unwrap_or(time),
        day_time: store.day_time,
    })
}

/// Asks the plugin of a block entity that moves entities (a belt) under or
/// around the local player's feet what it does to the player this tick,
/// and hands that to physics (`azalea_physics::ExternalPush`).
pub fn push_local(world: &azalea_world::World, entity: torch_mod_api::MovingEntity) {
    let [x, y, z] = entity.pos;
    let feet = [x.floor() as i32, y.floor() as i32, z.floor() as i32];
    let below = [feet[0], (y - 0.25).floor() as i32, feet[2]];
    let view = {
        let store = STORE.lock();
        [feet, below].into_iter().find_map(|at| {
            let kind = &store.entries.get(&at)?.kind;
            super::moves_entities(kind)
                .then(|| view_at(&store, world, at))
                .flatten()
        })
    };
    let push = view
        .and_then(|block_entity| {
            super::entity_motion(&torch_mod_api::EntityMotionView {
                block_entity,
                entity,
            })
        })
        .map(|m| azalea_physics::ExternalPush {
            steps: push_steps(&m),
        })
        .filter(|p| !p.steps.is_empty());
    azalea_physics::ExternalPush::set(push);
}

/// A plugin's `Motion` as physics steps, in Java's order.
fn push_steps(m: &torch_mod_api::Motion) -> Vec<azalea_physics::PushStep> {
    use azalea_physics::PushStep;
    use torch_mod_api::Step;
    // Plugin numbers go straight to physics: no NaN, no teleports.
    let vec = |v: [f64; 3]| {
        let v = v.map(|c| {
            if c.is_finite() {
                c.clamp(-4.0, 4.0)
            } else {
                0.0
            }
        });
        azalea_core::position::Vec3::new(v[0], v[1], v[2])
    };
    let mut out: Vec<PushStep> = m
        .move_by
        .map(|v| PushStep::Move(vec(v)))
        .into_iter()
        .collect();
    out.extend(m.steps.iter().map(|s| match *s {
        Step::Move(v) => PushStep::Move(vec(v)),
        Step::Offset(v) => PushStep::Offset(vec(v)),
        Step::Velocity(v) => PushStep::Velocity(vec(v)),
        Step::OnGround(b) => PushStep::OnGround(b),
        Step::ResetFall => PushStep::ResetFall,
    }));
    out.extend(m.velocity.map(|v| PushStep::Velocity(vec(v))));
    out
}

/// A block id with its namespace (`stone` as `minecraft:stone`).
fn full_id(id: &str) -> String {
    if id.contains(':') {
        id.to_owned()
    } else {
        format!("minecraft:{id}")
    }
}

/// Network NBT (a nameless root tag) as JSON: compounds as objects, lists
/// and arrays as arrays, numbers as numbers.
pub(crate) fn read_network_nbt(bytes: &[u8]) -> Option<Value> {
    torch_mod_api::buf::Reader::new(bytes).nbt()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_updates_in_a_tick_arrive_at_different_times() {
        assert_eq!(arrival(100, None), 100);
        assert_eq!(arrival(100, Some(99)), 100);
        assert_eq!(arrival(100, Some(100)), 101);
    }

    #[test]
    fn a_screen_sees_what_the_player_can_reach() {
        let mut store = Store::default();
        assert!(!store.in_reach([0, 64, 0]));
        store.player = Some([0.5, 64.0, 0.5]);
        assert!(store.in_reach([8, 66, -8]));
        assert!(!store.in_reach([20, 64, 0]));
    }

    #[test]
    fn log_text_is_cut_at_a_char_boundary() {
        assert_eq!(clip("aé", 2), "a");
        assert_eq!(clip("abc", 10), "abc");
    }

    #[test]
    fn a_flat_item_moving_keeps_its_parts() {
        let at = |x: f32| {
            let mut p = torch_mod_api::Part::item("iron_ingot");
            p.transform.translate = [x, 0.0, 0.0];
            if let torch_mod_api::Geometry::Item { flat, .. } = &mut p.geometry {
                let mut f = torch_mod_api::Transform::default();
                f.translate = [x, -1.5, 0.0];
                *flat = Some(f);
            }
            torch_mod_api::Rig { parts: vec![p] }
        };
        let (a, b) = (at(0.0), at(2.0));
        assert!(same_parts(&a, &b), "only its pose moved");
        let mut c = at(2.0);
        c.parts[0].tint = Some(0xFF0000);
        assert!(!same_parts(&b, &c), "a new colour is a new mesh");
        let scrolled = |phase: f32| torch_mod_api::Rig {
            parts: vec![
                torch_mod_api::Part::model("m:x").with_scroll(torch_mod_api::Scroll {
                    from: "m:a".into(),
                    to: "m:b".into(),
                    per_tick: 0.0,
                    phase,
                    span: 0.5,
                }),
            ],
        };
        assert!(
            same_parts(&scrolled(0.1), &scrolled(0.2)),
            "a texture moved on keeps its part"
        );
        let glowing = torch_mod_api::Rig {
            parts: scrolled(0.1)
                .parts
                .into_iter()
                .map(|p| p.with_glow())
                .collect(),
        };
        assert!(!same_parts(&scrolled(0.1), &glowing));
        assert_eq!(transforms(&b)[0].flat.unwrap().translate, [2.0, -1.5, 0.0]);
    }

    #[test]
    fn an_item_arriving_keeps_the_others_gliding() {
        let item = |id: &str, x: f32| {
            let mut p = torch_mod_api::Part::item(id);
            p.transform.translate = [x, 0.0, 0.0];
            p
        };
        let rig = |parts| torch_mod_api::Rig { parts };
        let old = Placed {
            rig: Arc::new(rig(vec![item("stone", 4.0), item("stone", 20.0)])),
            rev: 1,
            frame: 2,
            frames: [(10, [0.0, 16.0]), (11, [2.0, 18.0]), (12, [4.0, 20.0])]
                .map(|(t, xs)| (t, xs.map(|x| pose(&item("stone", x))).into()))
                .into(),
            still: false,
            solid: false,
        };
        // An iron ingot joins at the front; the stones moved on.
        let new = rig(vec![
            item("iron_ingot", 0.0),
            item("stone", 22.0),
            item("stone", 6.0),
        ]);
        let frames = carried_frames(Some(&old), &new, 13);
        let x = |f: &Frame, i: usize| f.1[i].transform.translate[0];
        assert_eq!(frames.iter().map(|f| f.0).collect::<Vec<_>>(), [11, 12, 13]);
        // The stones keep their own pasts; the ingot has none.
        assert_eq!(
            [x(&frames[0], 1), x(&frames[1], 1), x(&frames[2], 1)],
            [18.0, 20.0, 22.0]
        );
        assert_eq!(
            [x(&frames[0], 2), x(&frames[1], 2), x(&frames[2], 2)],
            [2.0, 4.0, 6.0]
        );
        assert_eq!([x(&frames[0], 0), x(&frames[2], 0)], [0.0, 0.0]);
    }

    #[test]
    fn a_motion_becomes_steps_in_java_s_order() {
        use azalea_physics::PushStep;
        let m = torch_mod_api::Motion {
            move_by: Some([0.0, 0.5, 0.0]),
            steps: vec![
                torch_mod_api::Step::Move([0.1, 0.0, 0.0]),
                torch_mod_api::Step::OnGround(true),
            ],
            velocity: Some([0.1, 0.0, 0.0]),
        };
        let steps = push_steps(&m);
        assert_eq!(steps.len(), 4);
        assert!(matches!(steps[0], PushStep::Move(v) if v.y == 0.5));
        assert!(matches!(steps[2], PushStep::OnGround(true)));
        assert!(matches!(steps[3], PushStep::Velocity(v) if v.x == 0.1));
    }

    #[test]
    fn network_nbt_reads_as_json() {
        // {Speed: 32.0f, Network: {Id: 12L}, Name: "x", Ids: [1, 2]}
        let mut b = vec![10u8];
        let named = |b: &mut Vec<u8>, tag: u8, name: &str| {
            b.push(tag);
            b.extend_from_slice(&(name.len() as u16).to_be_bytes());
            b.extend_from_slice(name.as_bytes());
        };
        named(&mut b, 5, "Speed");
        b.extend_from_slice(&32.0f32.to_be_bytes());
        named(&mut b, 10, "Network");
        named(&mut b, 4, "Id");
        b.extend_from_slice(&12i64.to_be_bytes());
        b.push(0);
        named(&mut b, 8, "Name");
        b.extend_from_slice(&1u16.to_be_bytes());
        b.push(b'x');
        named(&mut b, 11, "Ids");
        b.extend_from_slice(&2i32.to_be_bytes());
        b.extend_from_slice(&1i32.to_be_bytes());
        b.extend_from_slice(&2i32.to_be_bytes());
        b.push(0);
        let v = read_network_nbt(&b).unwrap();
        assert_eq!(v["Speed"], 32.0);
        assert_eq!(v["Network"]["Id"], 12);
        assert_eq!(v["Name"], "x");
        assert_eq!(v["Ids"], serde_json::json!([1, 2]));
        assert!(read_network_nbt(&b[..b.len() - 3]).is_none());
    }
}
