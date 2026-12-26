use std::collections::{HashMap, HashSet};

use azalea::ecs::entity::Entity as AzEntity;
use azalea::prelude::*;
use azalea_core::{
    aabb::Aabb,
    position::{BlockPos as AzBlockPos, Vec3 as AzVec3},
};

use crate::client::tick::held_item;
use crate::client::tracking::{
    add_entity_data, anim_states, entity_anims, equipment, game_time, has_map, head_yaws,
    meta_index_18, on_grounds, passengers, velocities,
};
use crate::entities;

pub(crate) mod entity_event {
    pub const JUMP: u8 = 1;
    pub const START_ATTACKING: u8 = 4;
    pub const USE_ITEM_COMPLETE: u8 = 9;
    pub const SHAKE_WETNESS: u8 = 8;
    pub const EAT_GRASS: u8 = 10;
    pub const OFFER_FLOWER: u8 = 11;
    pub const SQUID_ANIM_SYNCH: u8 = 19;
    pub const PERMISSION_LEVEL_ALL: u8 = 24;
    pub const PERMISSION_LEVEL_OWNERS: u8 = 28;
    pub const ARMORSTAND_WOBBLE: u8 = 32;
    pub const STOP_OFFER_FLOWER: u8 = 34;
    pub const RAVAGER_STUNNED: u8 = 39;
    pub const CANCEL_SHAKE_WETNESS: u8 = 56;
    pub const START_RAM: u8 = 58;
    pub const END_RAM: u8 = 59;
    pub const TENDRILS_SHIVER: u8 = 61;
}

pub(crate) const TICKS_REQUIRED_TO_FREEZE: i32 = 140;

pub(crate) const METADATA_INDEX_18: u8 = 18;

const ENTITY_RANGE: f64 = 64.0;

fn flag<C>(eref: &EntityView) -> bool
where
    C: azalea::ecs::component::Component + std::ops::Deref<Target = bool>,
{
    meta::<C>(eref).unwrap_or(false)
}

fn is_living(kind: azalea_registry::builtin::EntityKind) -> bool {
    use azalea_registry::builtin::EntityKind;
    !matches!(
        kind,
        EntityKind::Tnt
            | EntityKind::FallingBlock
            | EntityKind::Item
            | EntityKind::ItemDisplay
            | EntityKind::BlockDisplay
            | EntityKind::TextDisplay
            | EntityKind::ExperienceOrb
            | EntityKind::Arrow
            | EntityKind::SpectralArrow
            | EntityKind::Trident
            | EntityKind::Snowball
            | EntityKind::Egg
            | EntityKind::EnderPearl
            | EntityKind::ExperienceBottle
            | EntityKind::SplashPotion
            | EntityKind::LingeringPotion
            | EntityKind::WindCharge
            | EntityKind::BreezeWindCharge
            | EntityKind::EyeOfEnder
            | EntityKind::Fireball
            | EntityKind::SmallFireball
            | EntityKind::DragonFireball
            | EntityKind::WitherSkull
            | EntityKind::ShulkerBullet
            | EntityKind::LlamaSpit
            | EntityKind::FireworkRocket
            | EntityKind::AcaciaBoat
            | EntityKind::BambooRaft
            | EntityKind::BirchBoat
            | EntityKind::CherryBoat
            | EntityKind::DarkOakBoat
            | EntityKind::JungleBoat
            | EntityKind::MangroveBoat
            | EntityKind::OakBoat
            | EntityKind::PaleOakBoat
            | EntityKind::PoplarBoat
            | EntityKind::SpruceBoat
            | EntityKind::AcaciaChestBoat
            | EntityKind::BambooChestRaft
            | EntityKind::BirchChestBoat
            | EntityKind::CherryChestBoat
            | EntityKind::DarkOakChestBoat
            | EntityKind::JungleChestBoat
            | EntityKind::MangroveChestBoat
            | EntityKind::OakChestBoat
            | EntityKind::PaleOakChestBoat
            | EntityKind::PoplarChestBoat
            | EntityKind::SpruceChestBoat
            | EntityKind::Minecart
            | EntityKind::ChestMinecart
            | EntityKind::CommandBlockMinecart
            | EntityKind::FurnaceMinecart
            | EntityKind::HopperMinecart
            | EntityKind::SpawnerMinecart
            | EntityKind::TntMinecart
            | EntityKind::ArmorStand
            | EntityKind::ItemFrame
            | EntityKind::GlowItemFrame
            | EntityKind::Painting
            | EntityKind::LeashKnot
            | EntityKind::EndCrystal
            | EntityKind::FishingBobber
            | EntityKind::AreaEffectCloud
            | EntityKind::Marker
            | EntityKind::Interaction
            | EntityKind::LightningBolt
            | EntityKind::EvokerFangs
            | EntityKind::OminousItemSpawner
    )
}

struct EntityView<'w>(azalea::ecs::world::EntityRef<'w>);

impl EntityView<'_> {
    fn get_component<T: azalea::ecs::component::Component>(&self) -> Option<&T> {
        self.0.get::<T>()
    }
}

fn hanging_position(
    kind: azalea_registry::builtin::EntityKind,
    pos: [f64; 3],
    direction: entities::Direction,
) -> [f64; 3] {
    if !matches!(
        kind,
        azalea_registry::builtin::EntityKind::ItemFrame
            | azalea_registry::builtin::EntityKind::GlowItemFrame
    ) {
        return pos;
    }
    const SHIFT_TO_BLOCK_WALL: f64 = 0.46875;
    let normal = direction.normal();
    [
        pos[0].floor() + 0.5 - normal[0] as f64 * SHIFT_TO_BLOCK_WALL,
        pos[1].floor() + 0.5 - normal[1] as f64 * SHIFT_TO_BLOCK_WALL,
        pos[2].floor() + 0.5 - normal[2] as f64 * SHIFT_TO_BLOCK_WALL,
    ]
}

fn instance_of<C: azalea::ecs::component::Component>(eref: &EntityView) -> bool {
    eref.get_component::<C>().is_some()
}

fn meta<C>(eref: &EntityView) -> Option<<C as std::ops::Deref>::Target>
where
    C: azalea::ecs::component::Component + std::ops::Deref,
    <C as std::ops::Deref>::Target: Clone,
{
    eref.get_component::<C>().map(|c| (**c).clone())
}

fn variant_key<C>(eref: &EntityView) -> Option<(&'static str, u32)>
where
    C: azalea::ecs::component::Component + std::ops::Deref,
    <C as std::ops::Deref>::Target: azalea_registry::DataRegistry,
{
    use azalea_registry::DataRegistry;
    type Value<C> = <C as std::ops::Deref>::Target;
    let value = meta::<C>(eref)?;
    Some((<Value<C> as DataRegistry>::NAME, value.protocol_id()))
}

/// A painting's variant when it names a registry entry. Inline variants
/// (`Holder.Direct`) aren't drawn yet.
fn painting_variant_key(eref: &EntityView) -> Option<(&'static str, u32)> {
    use azalea_registry::DataRegistry;
    match &meta::<azalea::entity::metadata::PaintingVariant>(eref)?.variant {
        azalea_registry::Holder::Reference(v) => Some((
            azalea_registry::data::PaintingVariant::NAME,
            v.protocol_id(),
        )),
        azalea_registry::Holder::Direct(_) => None,
    }
}

fn resolve_variant(
    registries: Option<&azalea_core::registry_holder::RegistryHolder>,
    key: Option<(&'static str, u32)>,
) -> Option<String> {
    let (name, id) = key?;
    registries?
        .protocol_id_to_identifier(azalea::Identifier::from(name), id)
        .map(|ident| ident.to_string())
}

fn block_id(state: azalea::block::BlockState) -> Option<String> {
    use azalea::block::BlockTrait;
    let block: Box<dyn BlockTrait> = state.into();
    let id = block.id();
    (id != "air").then(|| id.to_string())
}

fn block_state_id(state: azalea::block::BlockState) -> Option<u32> {
    (!state.is_air()).then(|| state.id() as u32)
}

fn entity_pose(pose: azalea::entity::Pose) -> entities::Pose {
    use azalea::entity::Pose as A;
    use entities::Pose as P;
    match pose {
        A::Standing => P::Standing,
        A::FallFlying => P::FallFlying,
        A::Sleeping => P::Sleeping,
        A::Swimming => P::Swimming,
        A::SpinAttack => P::SpinAttack,
        A::Crouching => P::Crouching,
        A::LongJumping => P::LongJumping,
        A::Dying => P::Dying,
        A::Croaking => P::Croaking,
        A::UsingTongue => P::UsingTongue,
        A::Sitting => P::Sitting,
        A::Roaring => P::Roaring,
        A::Sniffing => P::Sniffing,
        A::Emerging => P::Emerging,
        A::Digging => P::Digging,
        A::Sliding => P::Sliding,
        A::Shooting => P::Shooting,
        A::Inhaling => P::Inhaling,
    }
}

struct MetaCache {
    kind: azalea_registry::builtin::EntityKind,
    input: entities::feed::TickInput,
    variant: Option<(&'static str, u32)>,
    head_target_ids: [i32; 2],
    sleeping_pos: Option<AzBlockPos>,
}

fn meta_cache() -> &'static std::sync::Mutex<HashMap<i32, MetaCache>> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<HashMap<i32, MetaCache>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(Default::default)
}

struct EntityDeferred {
    variant: Option<(&'static str, u32)>,
    head_target_ids: [i32; 2],
    sleeping_pos: Option<AzBlockPos>,
    block_pos: AzBlockPos,
    eye_pos: AzBlockPos,
}

struct Pending {
    id: i32,
    kind: azalea_registry::builtin::EntityKind,
    input: entities::feed::TickInput,
    deferred: EntityDeferred,
    fresh: bool,
}

fn par_map<T: Sync, R: Send + 'static>(items: &[T], f: impl Fn(&T) -> R + Send + Sync) -> Vec<R> {
    let Some((pool, size)) = fan_out(items.len()) else {
        return items.iter().map(f).collect();
    };
    let parts: Vec<Vec<R>> = pool.scope(|scope| {
        for chunk in items.chunks(size) {
            let f = &f;
            scope.spawn(async move {
                let _churn = crate::diag::alloc::scope(crate::diag::alloc::Site::Entities);
                chunk.iter().map(f).collect::<Vec<R>>()
            });
        }
    });
    parts.into_iter().flatten().collect()
}

fn par_width() -> usize {
    static WIDTH: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *WIDTH.get_or_init(|| {
        crate::platform::env::var("MC_PAR")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .unwrap_or(4)
    })
}

fn fan_out(len: usize) -> Option<(&'static bevy::tasks::ComputeTaskPool, usize)> {
    if par_width() <= 1 {
        return None;
    }

    let pool = bevy::tasks::ComputeTaskPool::try_get()?;
    let threads = par_width().min(pool.thread_num()).max(1);
    if len < threads * 2 {
        return None;
    }

    Some((pool, len.div_ceil(threads).max(1)))
}

fn par_for_each_mut<T: Send>(items: &mut [T], f: impl Fn(&mut T) + Send + Sync) {
    let Some((pool, size)) = fan_out(items.len()) else {
        items.iter_mut().for_each(f);
        return;
    };
    pool.scope(|scope| {
        for chunk in items.chunks_mut(size) {
            let f = &f;
            scope.spawn(async move {
                let _churn = crate::diag::alloc::scope(crate::diag::alloc::Site::Entities);
                chunk.iter_mut().for_each(f);
            });
        }
    });
}

fn max_fed_entities() -> usize {
    static MAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MAX.get_or_init(|| {
        crate::platform::env::var("MC_MAX_FED")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(10_000)
    })
}

fn max_simulated_entities() -> usize {
    static MAX: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *MAX.get_or_init(|| {
        crate::platform::env::var("MC_MAX_SIMULATED")
            .ok()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .unwrap_or(12_000)
    })
}

fn nearby_entities(bot: &Client, origin: AzVec3, cap: usize) -> Vec<(AzEntity, AzVec3, i32)> {
    use azalea::ecs::query::{QueryState, Without};
    use azalea::ecs::world::WorldId;
    use azalea::entity::{LocalEntity, Position, metadata};
    use azalea_core::entity_id::MinecraftEntityId;
    use azalea_world::WorldName;

    type NearbyQuery = QueryState<
        (
            AzEntity,
            &'static WorldName,
            &'static Position,
            &'static MinecraftEntityId,
        ),
        (Without<LocalEntity>, Without<metadata::Player>),
    >;
    static CACHE: std::sync::Mutex<Option<(WorldId, NearbyQuery)>> = std::sync::Mutex::new(None);

    let world_name = {
        let Ok(name) = bot.component::<WorldName>() else {
            return Vec::new();
        };
        name.clone()
    };

    let mut cache = CACHE.lock().unwrap();
    {
        let ecs = bot.ecs.read();
        let stale = cache.as_ref().is_none_or(|(id, _)| *id != ecs.id());
        drop(ecs);
        if stale {
            let mut ecs = bot.ecs.write();
            let state = ecs.query_filtered::<
                (AzEntity, &WorldName, &Position, &MinecraftEntityId),
                (Without<LocalEntity>, Without<metadata::Player>),
            >();
            *cache = Some((ecs.id(), state));
        }
    }
    let ecs = bot.ecs.read();
    let (_, query) = cache.as_mut().expect("filled above");
    let mut all: Vec<(AzEntity, AzVec3, i32)> = query
        .iter(&ecs)
        .filter(|(_, name, _, _)| **name == world_name)
        .map(|(entity, _, pos, id)| (entity, **pos, id.0))
        .collect();
    drop(ecs);
    drop(cache);

    if all.len() > cap {
        all.select_nth_unstable_by_key(cap, |(_, pos, _)| {
            pos.distance_squared_to(origin).to_bits()
        });
    }
    all
}

/// Seats of riders that aren't fed entities (other players), by entity
/// id: where `positionRider` puts them this tick (`player_seat`).
static PLAYER_SEATS: std::sync::Mutex<Option<HashMap<i32, [f64; 3]>>> = std::sync::Mutex::new(None);

type PlayerPose = ([f64; 3], [f64; 3], f32);

/// Players' last and current positions and body yaw, by entity id (the
/// local player too), published by the player tick so seating never takes
/// the player animation lock under the entity one.
static PLAYER_POSES: std::sync::Mutex<Option<HashMap<i32, PlayerPose>>> =
    std::sync::Mutex::new(None);

/// `handleTakeItemEntity`s since the last entity tick: item, collector.
static TAKEN: std::sync::Mutex<Vec<(i32, i32)>> = std::sync::Mutex::new(Vec::new());

/// Items flying to whoever picked them up (`ItemPickupParticle`).
static PICKUPS: std::sync::Mutex<Vec<(i32, crate::entities::feed::EntityAnim)>> =
    std::sync::Mutex::new(Vec::new());

/// Player eye height standing (`Player.STANDING_DIMENSIONS`), for targets.
const PLAYER_EYE: f64 = 1.62;

/// `ClientboundTakeItemEntity`: `collector` picked up entity `item`.
pub(crate) fn on_take_item(item: i32, collector: i32) {
    if let Ok(mut taken) = TAKEN.lock() {
        taken.push((item, collector));
    }
}

/// Where a pickup flies to: the collector's middle, this tick.
fn pickup_target(
    anims: &bevy::platform::collections::HashMap<i32, entities::feed::EntityAnim>,
    players: Option<&HashMap<i32, PlayerPose>>,
    collector: i32,
) -> Option<[f64; 3]> {
    if let Some((_, [x, y, z], _)) = players.and_then(|p| p.get(&collector)) {
        return Some([*x, y + PLAYER_EYE / 2.0, *z]);
    }
    anims.get(&collector).map(|a| a.pickup_target())
}

/// Ticks the flying pickups, starts this tick's, and adds them to `out`
/// under ids of their own (below the local player's).
fn tick_pickups(
    anims: &bevy::platform::collections::HashMap<i32, entities::feed::EntityAnim>,
    out: &mut Vec<entities::feed::EntityAnim>,
) {
    static NEXT_ID: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);
    let taken = TAKEN
        .lock()
        .map(|mut t| std::mem::take(&mut *t))
        .unwrap_or_default();
    let Ok(mut pickups) = PICKUPS.lock() else {
        return;
    };
    if taken.is_empty() && pickups.is_empty() {
        return;
    }
    let players = PLAYER_POSES.lock().ok().and_then(|p| p.clone());
    let target = |collector| pickup_target(anims, players.as_ref(), collector);
    pickups.retain_mut(|(collector, anim)| anim.tick_pickup(target(*collector)));
    for (item, collector) in taken {
        let (Some(anim), Some(at)) = (anims.get(&item), target(collector)) else {
            continue;
        };
        let n = NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 1_000_000;
        let id = crate::client::tracking::LOCAL_ANIM_ID - 1 - n;
        pickups.push((collector, anim.clone().into_pickup(id, at)));
    }
    out.extend(pickups.iter().map(|(_, anim)| anim.clone()));
}

pub(crate) fn publish_player_poses(poses: HashMap<i32, PlayerPose>) {
    if let Ok(mut slot) = PLAYER_POSES.lock() {
        *slot = Some(poses);
    }
}

/// Where a mounted player sits, from its vehicle (`seat_riders`).
pub(crate) fn player_seat(id: i32) -> Option<[f64; 3]> {
    PLAYER_SEATS.lock().ok()?.as_ref()?.get(&id).copied()
}

/// `Entity.positionRider` for fed riders on fed vehicles: the vehicle's
/// seat point (turned with it) less the rider's own attachment. Riders on
/// riders go after their vehicle, so jockey stacks line up.
fn seat_riders(
    anims: &mut bevy::platform::collections::HashMap<i32, crate::entities::feed::EntityAnim>,
    mounts: &HashMap<i32, i32>,
    player_vehicle: impl Fn(i32) -> Option<([f64; 3], [f64; 3], f32)>,
) {
    use crate::entities::attachments::{passenger_points, riding_offset};
    let mut player_seats = HashMap::new();
    if mounts.is_empty() {
        if let Ok(mut seats) = PLAYER_SEATS.lock() {
            *seats = None;
        }
        return;
    }
    let passengers = passengers().lock().unwrap();
    let local = crate::client::tracking::local_entity_id();
    let depth = |mut id: i32| {
        let mut d = 0;
        while let Some(v) = mounts.get(&id).filter(|_| d < 8) {
            id = *v;
            d += 1;
        }
        d
    };
    let mut order: Vec<(i32, i32)> = mounts
        .iter()
        .filter(|(rider, _)| **rider != local)
        .map(|(r, v)| (*r, *v))
        .collect();
    order.sort_by_key(|(r, _)| depth(*r));
    for (rider, vehicle) in order {
        // A player carries its riders too (`/ride`).
        let (old, now, yaw, kind, baby) = match anims.get(&vehicle) {
            Some(v) => {
                let (old, now, yaw) = v.pose_pair();
                (old, now, yaw, v.kind, v.is_baby())
            }
            None => match player_vehicle(vehicle) {
                Some((old, now, yaw)) => (
                    old,
                    now,
                    yaw,
                    azalea_registry::builtin::EntityKind::Player,
                    false,
                ),
                None => continue,
            },
        };
        let scale = if baby { 0.5 } else { 1.0 };
        let index = passengers
            .get(&vehicle)
            .and_then(|list| list.iter().position(|id| *id == rider))
            .unwrap_or(0);
        let point = match passenger_points(kind) {
            Some(points) => points[index.min(points.len() - 1)],
            None => [
                0.0,
                azalea::entity::dimensions::EntityDimensions::from(kind).height as f64,
                0.0,
            ],
        };
        // `getClamped`: turned by the vehicle's yaw, scaled with it.
        let (sin, cos) = (
            (-yaw).to_radians().sin() as f64,
            (-yaw).to_radians().cos() as f64,
        );
        let seat = [
            (point[0] * cos + point[2] * sin) * scale,
            point[1] * scale,
            (point[2] * cos - point[0] * sin) * scale,
        ];
        let Some(r) = anims.get_mut(&rider) else {
            // Other players draw from their own state: hand them the seat.
            let lift = -riding_offset(azalea_registry::builtin::EntityKind::Player);
            player_seats.insert(
                rider,
                [now[0] + seat[0], now[1] + seat[1] - lift, now[2] + seat[2]],
            );
            continue;
        };
        let rider_scale = if r.is_baby() { 0.5 } else { 1.0 };
        let lift = -riding_offset(r.kind) * rider_scale;
        r.seat(old, now, [seat[0], seat[1] - lift, seat[2]]);
    }
    if let Ok(mut seats) = PLAYER_SEATS.lock() {
        *seats = Some(player_seats);
    }
}

/// The boat, mount or minecart this player moves, as the client has it.
fn driven_pose(id: i32) -> Option<(AzVec3, f32)> {
    crate::play::boat::driven_pose(id)
        .or_else(|| crate::play::riding::driven_pose(id))
        .or_else(|| crate::play::minecart::predicted_pose(id))
}

fn is_bare_object(kind: azalea_registry::builtin::EntityKind) -> bool {
    use azalea_registry::builtin::EntityKind;
    matches!(
        kind,
        EntityKind::Tnt | EntityKind::FallingBlock | EntityKind::ExperienceOrb
    )
}

pub(crate) fn collect_entities(
    bot: &Client,
    seen_players: &HashSet<i32>,
) -> std::sync::Arc<Vec<entities::feed::EntityAnim>> {
    use azalea::entity::dimensions::EntityDimensions;
    use azalea::entity::{EntityKindComponent, metadata};
    use azalea::entity::{LookDirection, Position};
    use azalea_core::entity_id::MinecraftEntityId;
    use azalea_registry::builtin::EntityKind;
    use entities::Pose;
    use entities::feed::{EntityAnim, TickInput};

    let Ok(origin) = bot.position() else {
        return std::sync::Arc::default();
    };

    let heads_guard = head_yaws().lock().unwrap();
    let equip_guard = equipment().lock().unwrap();
    let meta18_guard = meta_index_18().lock().unwrap();
    let grounded_guard = on_grounds().lock().unwrap();
    let add_entity_data_guard = add_entity_data().lock().unwrap();
    let velocity_guard = velocities().lock().unwrap();
    let heads = &*heads_guard;
    let equip = &*equip_guard;
    let meta18 = &*meta18_guard;
    let grounded = &*grounded_guard;
    let add_entity_data_map = &*add_entity_data_guard;
    let leashes = crate::client::tracking::leash_links()
        .lock()
        .unwrap()
        .clone();
    let velocity_map = &*velocity_guard;
    let (riders, vehicles, mounts): (HashSet<i32>, HashSet<i32>, HashMap<i32, i32>) = {
        let map = passengers().lock().unwrap();
        (
            map.values().flatten().copied().collect(),
            map.iter()
                .filter(|(_, list)| !list.is_empty())
                .map(|(id, _)| *id)
                .collect(),
            map.iter()
                .flat_map(|(vehicle, list)| list.iter().map(move |rider| (*rider, *vehicle)))
                .collect(),
        )
    };
    let now = game_time();

    let feed_cap = max_fed_entities();
    let refs = {
        let _t = crate::diag::timed(crate::diag::Phase::Nearest);
        nearby_entities(bot, origin, feed_cap)
    };

    let mut seen: HashSet<i32> = HashSet::with_capacity(refs.len());
    let mut live_ids: HashSet<i32> = HashSet::with_capacity(refs.len());

    let _meta_timer = crate::diag::timed(crate::diag::Phase::Meta);
    let ecs = bot.ecs.read();
    let mut accepted: Vec<(azalea::ecs::world::EntityRef<'_>, i32, EntityKind, AzVec3)> =
        Vec::with_capacity(refs.len().min(feed_cap));
    for &(entity, pos, id) in refs.iter() {
        let Ok(entity_ref) = ecs.get_entity(entity) else {
            continue;
        };
        let view = EntityView(entity_ref);
        live_ids.insert(id);
        if pos.distance_squared_to(origin) > ENTITY_RANGE * ENTITY_RANGE {
            continue;
        }
        if seen.len() >= feed_cap {
            continue;
        }
        let Some(kind) = view.get_component::<EntityKindComponent>().map(|k| **k) else {
            continue;
        };
        seen.insert(id);
        accepted.push((entity_ref, id, kind, pos));
    }

    // What `play::entity_sounds` reads beyond the tick input.
    #[cfg(audio)]
    let sound_meta: HashMap<i32, crate::play::entity_sounds::Meta> = accepted
        .iter()
        .filter(|(_, _, kind, _)| crate::play::entity_sounds::wants(*kind))
        .map(|&(entity_ref, id, _, _)| {
            let eref = &EntityView(entity_ref);
            let sniffer = meta::<metadata::SnifferState>(eref);
            (
                id,
                crate::play::entity_sounds::Meta {
                    silent: meta::<metadata::Silent>(eref).unwrap_or(false),
                    baby: meta::<metadata::AbstractAgeableBaby>(eref).unwrap_or(false),
                    anger: meta::<metadata::ClientAngerLevel>(eref).unwrap_or(0),
                    creepy: meta::<metadata::Creepy>(eref).unwrap_or(false),
                    stared_at: meta::<metadata::StaredAt>(eref).unwrap_or(false),
                    searching: sniffer == Some(azalea::entity::SnifferStateKind::Searching),
                    digging: sniffer == Some(azalea::entity::SnifferStateKind::Digging),
                    anger_end: meta::<metadata::BeeAngerEndTime>(eref).unwrap_or(-1),
                    attack_target: meta::<metadata::AttackTarget>(eref).unwrap_or(0),
                },
            )
        })
        .collect();

    let mut meta_cache_guard = meta_cache().lock().unwrap();
    let mut meta_dirty_guard = crate::client::tracking::meta_dirty().lock().unwrap();
    let meta_cache_ref = &*meta_cache_guard;
    let dirty_ref = &*meta_dirty_guard;

    let mut pending: Vec<Pending> = par_map(&accepted, |&(entity_ref, id, kind, pos)| {
        let eref = &EntityView(entity_ref);

        let (y_rot, x_rot) = eref
            .get_component::<LookDirection>()
            .map(|l| (l.y_rot(), l.x_rot()))
            .unwrap_or((0.0, 0.0));

        if !dirty_ref.contains_key(&id)
            && let Some(c) = meta_cache_ref.get(&id).filter(|c| c.kind == kind)
        {
            let mut input = c.input.clone();
            input.simulate = true;
            input.pos = hanging_position(
                kind,
                [pos.x, pos.y, pos.z],
                input.shared.object.item_frame_direction,
            );
            input.y_rot = y_rot;
            input.x_rot = x_rot;
            // As below: a driven or predicted vehicle goes where the client has it.
            let driven = driven_pose(id);
            if let Some((p, yaw)) = driven {
                input.pos = [p.x, p.y, p.z];
                input.y_rot = yaw;
            }
            input.local_authority = driven.is_some();
            input.head_rot = heads.get(&id).copied();
            input.velocity = velocity_map.get(&id).copied();
            input.on_ground = grounded.get(&id).copied().unwrap_or(false);
            input.is_passenger = riders.contains(&id);
            input.walk_halted = matches!(kind, EntityKind::Camel | EntityKind::CamelHusk)
                && (input.pose != Pose::Standing || input.shared.dash);
            input.head_targets = [None; 2];
            let deferred = EntityDeferred {
                variant: c.variant,
                head_target_ids: c.head_target_ids,
                sleeping_pos: c.sleeping_pos,
                block_pos: AzBlockPos::from(pos),
                eye_pos: AzBlockPos::from(pos.up(input.eye_height as f64)),
            };
            return Pending {
                id,
                kind,
                input,
                deferred,
                fresh: false,
            };
        }
        // A modded entity: its health, baby flag and variant come through
        // the mod API.
        let dumped = (kind == EntityKind::Marker)
            .then(|| entities::dumped::of_entity(id))
            .flatten()
            .map(|e| (e, crate::modapi::entity_data(id)));
        let living = is_living(kind);
        let pose = eref
            .get_component::<azalea::entity::Pose>()
            .map(|p| entity_pose(*p))
            .unwrap_or_default();
        let worn = equip.get(&id).cloned().unwrap_or_default();

        let mut eating = false;
        let health = if living {
            meta::<metadata::Health>(eref).unwrap_or(1.0)
        } else {
            dumped.as_ref().map_or(1.0, |(e, data)| e.health(data))
        };
        let mut shared = crate::entities::state::ExtrasShared {
            is_baby: dumped.as_ref().is_some_and(|(e, data)| e.is_baby(data)),
            ..Default::default()
        };
        shared.look.modded = dumped.as_ref().map_or(0, |(e, data)| e.look(data));

        if living {
            shared.is_baby = flag::<metadata::AbstractAgeableBaby>(eref)
                || flag::<metadata::ZombieBaby>(eref)
                || flag::<metadata::ZoglinBaby>(eref)
                || flag::<metadata::PiglinBaby>(eref);

            shared.powered = flag::<metadata::IsPowered>(eref);

            shared.look.size = meta::<metadata::AbstractCubeMobSize>(eref)
                .or_else(|| meta::<metadata::PhantomSize>(eref))
                .unwrap_or(1);

            shared.look.sheared =
                flag::<metadata::SheepSheared>(eref) || flag::<metadata::BoggedSheared>(eref);
            if kind == EntityKind::Sheep {
                shared.look.wool_color = meta18
                    .get(&id)
                    .copied()
                    .map(entities::feed::sheep_wool_color)
                    .unwrap_or(0);
            }

            shared.pet.tame = flag::<metadata::Tame>(eref) || flag::<metadata::Tamed>(eref);
            shared.pet.sitting = flag::<metadata::InSittingPose>(eref)
                || flag::<metadata::FoxSitting>(eref)
                || flag::<metadata::PandaSitting>(eref);
            shared.pet.collar_color = meta::<metadata::WolfCollarColor>(eref)
                .or_else(|| meta::<metadata::CatCollarColor>(eref))
                .map(|c| c as u8)
                .unwrap_or(14);

            shared.look.variant_id = meta::<metadata::HorseTypeVariant>(eref)
                .or_else(|| meta::<metadata::LlamaVariant>(eref))
                .or_else(|| meta::<metadata::TropicalFishTypeVariant>(eref))
                .or_else(|| meta::<metadata::RabbitKind>(eref))
                .or_else(|| meta::<metadata::FoxKind>(eref))
                .or_else(|| meta::<metadata::MooshroomKind>(eref))
                .or_else(|| meta::<metadata::AxolotlVariant>(eref))
                .or_else(|| meta::<metadata::SalmonKind>(eref))
                .or_else(|| meta::<metadata::ParrotVariant>(eref))
                .unwrap_or(0);

            shared.object.attach_face = meta::<metadata::AttachFace>(eref)
                .map(entities::Direction::from)
                .unwrap_or(entities::Direction::Down);
            shared.look.color = meta::<metadata::ShulkerColor>(eref)
                .or_else(|| meta::<metadata::CushionColor>(eref).map(|c| c as u8))
                .unwrap_or(16);
        }
        let peek_target = if living {
            meta::<metadata::Peek>(eref).unwrap_or(0) as f32 * 0.01
        } else {
            0.0
        };

        let open_mouth = living
            && eref
                .get_component::<metadata::AbstractHorseStanding>()
                .is_some()
            && meta18
                .get(&id)
                .copied()
                .is_some_and(entities::feed::horse_open_mouth);

        let lying = living && flag::<metadata::IsLying>(eref);
        let relax_state_one = living && flag::<metadata::RelaxStateOne>(eref);

        if !is_bare_object(kind) {
            shared.object.item = meta::<metadata::ItemItem>(eref)
                .or_else(|| meta::<metadata::ItemFrameItem>(eref))
                .or_else(|| meta::<metadata::ItemDisplayItemStack>(eref))
                .or_else(|| meta::<metadata::FireworksItem>(eref))
                .or_else(|| meta::<metadata::AbstractThrownItemProjectileItemStack>(eref))
                .or_else(|| meta::<metadata::EyeOfEnderItemStack>(eref))
                .or_else(|| meta::<metadata::FireballItemStack>(eref))
                .or_else(|| meta::<metadata::SmallFireballItemStack>(eref))
                .or_else(|| meta::<metadata::OminousItemSpawnerItem>(eref))
                .map(|stack| held_item(&stack))
                .unwrap_or_default();
            shared.object.item_rotation = meta::<metadata::Rotation>(eref).unwrap_or(0);
            shared.object.fireworks = meta::<metadata::FireworksItem>(eref).and_then(|stack| {
                use azalea_inventory::components::{FireworkExplosionShape as Shape, Fireworks};
                let fireworks = stack.as_present()?.get_component::<Fireworks>()?;
                let explosions = fireworks
                    .explosions
                    .iter()
                    .map(|e| crate::util::particles::FireworkExplosion {
                        shape: match e.shape {
                            Shape::SmallBall => 0,
                            Shape::LargeBall => 1,
                            Shape::Star => 2,
                            Shape::Creeper => 3,
                            Shape::Burst => 4,
                        },
                        colors: e.colors.clone(),
                        fade_colors: e.fade_colors.clone(),
                        trail: e.has_trail,
                        twinkle: e.has_twinkle,
                    })
                    .collect();
                Some(std::sync::Arc::new(explosions))
            });
        }

        if kind == EntityKind::Painting {
            let spawned = add_entity_data_map
                .get(&id)
                .and_then(|&data| u8::try_from(data).ok())
                .filter(|&data| data < 6)
                .map(entities::Direction::from_index);
            let raw = meta::<metadata::PaintingDirection>(eref);
            shared.object.item_frame_direction = match raw.map(entities::Direction::from) {
                Some(dir) if dir != entities::Direction::South => dir,
                _ => spawned.unwrap_or(entities::Direction::South),
            };
        }
        if matches!(kind, EntityKind::ItemFrame | EntityKind::GlowItemFrame) {
            let raw = meta::<metadata::ItemFrameDirection>(eref);
            let spawned = add_entity_data_map
                .get(&id)
                .and_then(|&data| u8::try_from(data).ok())
                .filter(|&data| data < 6)
                .map(entities::Direction::from_index);
            crate::log_debug!(
                "itemframe",
                "id={id} kind={kind:?} raw_direction={raw:?} spawn_direction={spawned:?} item={:?} item_rotation={:?}",
                meta::<metadata::ItemFrameItem>(eref),
                meta::<metadata::Rotation>(eref)
            );
            shared.object.item_frame_direction = match raw.map(entities::Direction::from) {
                Some(dir) if dir != entities::Direction::South => dir,
                _ => spawned.unwrap_or(entities::Direction::South),
            };
        }

        if let Some(map) = shared.object.item.map_id
            && !has_map(map)
        {
            shared.object.item.map_id = None;
        }

        if living {
            if let Some(data) = meta::<metadata::VillagerVillagerData>(eref)
                .or_else(|| meta::<metadata::ZombieVillagerVillagerData>(eref))
            {
                shared.look.villager_kind = Some(data.kind.to_str());
                shared.look.villager_profession = Some(data.profession.to_str());
                shared.look.villager_level = data.level;
            }

            shared.interested =
                flag::<metadata::WolfInterested>(eref) || flag::<metadata::FoxInterested>(eref);
            shared.anger_ticks = meta::<metadata::WolfAngerEndTime>(eref)
                .or_else(|| meta::<metadata::BeeAngerEndTime>(eref))
                .filter(|end| *end > 0)
                .map(|end| (end - now).clamp(0, i32::MAX as i64) as i32)
                .unwrap_or(0);
        }

        shared.pose.crouching = flag::<metadata::FoxCrouching>(eref)
            || flag::<metadata::AbstractEntityShiftKeyDown>(eref);
        if living {
            shared.pose.sleeping = flag::<metadata::Sleeping>(eref);
            shared.pose.pouncing = flag::<metadata::Pouncing>(eref);
            shared.pose.faceplanted = flag::<metadata::Faceplanted>(eref);

            shared.pose.on_back = flag::<metadata::OnBack>(eref);
            shared.panda_rolling = flag::<metadata::PandaRolling>(eref);
            shared.bee_rolling = flag::<metadata::BeeRolling>(eref);
            shared.unhappy_counter = meta::<metadata::PandaUnhappyCounter>(eref)
                .or_else(|| meta::<metadata::AbstractVillagerUnhappyCounter>(eref))
                .unwrap_or(0);

            shared.left_horn = meta::<metadata::HasLeftHorn>(eref).unwrap_or(true);
            shared.right_horn = meta::<metadata::HasRightHorn>(eref).unwrap_or(true);

            shared.pose.standing = flag::<metadata::PolarBearStanding>(eref);
            shared.anger_level = meta::<metadata::ClientAngerLevel>(eref).unwrap_or(0);

            shared.has_pumpkin = meta::<metadata::HasPumpkin>(eref).unwrap_or(true);

            shared.charged = flag::<metadata::Charged>(eref);
            shared.pose.moving = flag::<metadata::Moving>(eref);

            shared.pose.resting = flag::<metadata::Resting>(eref);
            shared.pose.dancing =
                flag::<metadata::Dancing>(eref) || flag::<metadata::IsDancing>(eref);
        }

        shared.pet.saddled = worn.saddle.is_some();
        let ridden = vehicles.contains(&id);
        shared.ridden = ridden;
        shared.passenger = riders.contains(&id);
        if living {
            shared.pet.has_chest = flag::<metadata::Chest>(eref);
            eating = flag::<metadata::Eating>(eref)
                || meta::<metadata::EatCounter>(eref).is_some_and(|c| c > 0);
            shared.pose.rearing = flag::<metadata::AbstractHorseStanding>(eref);
            shared.dash =
                flag::<metadata::CamelDash>(eref) || flag::<metadata::AbstractNautilusDash>(eref);

            shared.sniffer_state = meta::<metadata::SnifferState>(eref)
                .map(|s| {
                    use azalea::entity::SnifferStateKind as S;
                    match s {
                        S::Idling => 0,
                        S::FeelingHappy => 1,
                        S::Scenting => 2,
                        S::Sniffing => 3,
                        S::Searching => 4,
                        S::Digging => 5,
                        S::Rising => 6,
                    }
                })
                .unwrap_or(0);
            shared.armadillo_state = meta::<metadata::ArmadilloState>(eref)
                .map(|s| {
                    use azalea::entity::ArmadilloStateKind as S;
                    match s {
                        S::Idle => 0,
                        S::Rolling => 1,
                        S::Scared => 2,
                    }
                })
                .unwrap_or(0);
            shared.copper_golem_state = meta::<metadata::CopperGolemState>(eref)
                .map(|s| {
                    use azalea::entity::CopperGolemStateKind as S;
                    match s {
                        S::Idle => 0,
                        S::GettingItem => 1,
                        S::GettingNoItem => 2,
                        S::DroppingItem => 3,
                        S::DroppingNoItem => 4,
                    }
                })
                .unwrap_or(0);
            shared.weather_state = meta::<metadata::WeatherState>(eref)
                .map(|s| {
                    use azalea::entity::WeatheringCopperStateKind as S;
                    match s {
                        S::Unaffected => 0,
                        S::Exposed => 1,
                        S::Weathered => 2,
                        S::Oxidized => 3,
                    }
                })
                .unwrap_or(0);
            shared.has_egg = flag::<metadata::HasEgg>(eref);
            shared.laying_egg = flag::<metadata::LayingEgg>(eref);
            shared.tearing_down = flag::<metadata::IsTearingDown>(eref);
            shared.active = flag::<metadata::IsActive>(eref);

            shared.puff_state = meta::<metadata::PuffState>(eref).unwrap_or(0);

            shared.object.carried_block = meta::<metadata::CarryState>(eref).and_then(block_id);
            shared.creepy = flag::<metadata::Creepy>(eref);

            shared.spell = meta::<metadata::SpellCasting>(eref).unwrap_or(0);
            shared.charging_crossbow = flag::<metadata::PillagerIsChargingCrossbow>(eref)
                || flag::<metadata::PiglinIsChargingCrossbow>(eref);
            shared.celebrating = flag::<metadata::IsCelebrating>(eref);

            shared.dragon_phase = meta::<metadata::Phase>(eref).unwrap_or(0);
        }

        let mut paddling_left = false;
        let mut paddling_right = false;
        if instance_of::<metadata::AbstractVehicle>(eref) {
            paddling_left = flag::<metadata::PaddleLeft>(eref);
            paddling_right = flag::<metadata::PaddleRight>(eref);
            shared.bubble_time = meta::<metadata::BubbleTime>(eref).unwrap_or(0) as f32;
            shared.hurt_time = meta::<metadata::Hurt>(eref).unwrap_or(0) as f32;
            shared.hurt_dir = meta::<metadata::Hurtdir>(eref).unwrap_or(1) as f32;
            shared.damage = meta::<metadata::Damage>(eref).unwrap_or(0.0);
            shared.object.display_block =
                meta::<metadata::CustomDisplayBlock>(eref).and_then(block_state_id);
            shared.object.display_offset = meta::<metadata::DisplayOffset>(eref).unwrap_or(0);
        }

        shared.object.block_state = meta::<metadata::TntBlockState>(eref)
            .and_then(block_state_id)
            .or_else(|| {
                (kind == EntityKind::FallingBlock)
                    .then(|| add_entity_data_map.get(&id).copied())
                    .flatten()
                    .and_then(|data| azalea::block::BlockState::try_from(data).ok())
                    .and_then(block_state_id)
            });
        shared.object.fuse = meta::<metadata::Fuse>(eref).unwrap_or(0);
        match kind {
            EntityKind::ExperienceOrb => {
                shared.object.xp_value = meta::<metadata::Value>(eref).unwrap_or(0);
            }
            EntityKind::EndCrystal => {
                shared.object.beam_target = meta::<metadata::BeamTarget>(eref)
                    .flatten()
                    .map(|p| [p.x, p.y, p.z]);
            }
            EntityKind::Guardian | EntityKind::ElderGuardian => {
                shared.attack_target = meta::<metadata::AttackTarget>(eref).unwrap_or(0);
            }
            EntityKind::FishingBobber => {
                shared.pet.owner_id = add_entity_data_map.get(&id).copied().unwrap_or(0);
            }
            _ => {}
        }
        shared.pet.leash_holder = leashes.get(&id).copied();

        if instance_of::<metadata::AbstractArrow>(eref) {
            shared.object.in_ground = flag::<metadata::InGround>(eref);
            shared.object.arrow_tipped = meta::<metadata::EffectColor>(eref).is_some_and(|c| c > 0);
        }

        if instance_of::<metadata::ArmorStand>(eref) {
            shared.stand.small = flag::<metadata::Small>(eref);
            shared.stand.show_arms = flag::<metadata::ShowArms>(eref);
            shared.stand.show_base_plate = meta::<metadata::ShowBasePlate>(eref).unwrap_or(true);
            let stand_pose = |rot: Option<azalea::entity::Rotations>| {
                rot.map(|r| [r.x.to_radians(), r.y.to_radians(), r.z.to_radians()])
                    .unwrap_or([0.0; 3])
            };
            shared.stand.stand_pose = [
                stand_pose(meta::<metadata::HeadPose>(eref)),
                stand_pose(meta::<metadata::BodyPose>(eref)),
                stand_pose(meta::<metadata::LeftArmPose>(eref)),
                stand_pose(meta::<metadata::RightArmPose>(eref)),
                stand_pose(meta::<metadata::LeftLegPose>(eref)),
                stand_pose(meta::<metadata::RightLegPose>(eref)),
            ];
        }

        shared.equipment.main_hand = worn.main_hand;
        shared.equipment.off_hand = worn.off_hand;
        shared.equipment.helmet = worn.helmet;
        shared.equipment.chestplate = worn.chestplate;
        shared.equipment.leggings = worn.leggings;
        shared.equipment.boots = worn.boots;
        shared.equipment.body_armor = worn.body_armor;
        shared.equipment.body_block = worn.body_block;
        shared.equipment.armor_glint = worn.armor_glint;
        shared.equipment.armor_trims = worn.armor_trims;
        shared.equipment.armor_dyes = worn.armor_dyes;
        if living {
            shared.equipment.left_handed = flag::<metadata::LeftHanded>(eref);
        }

        let custom_name = meta::<metadata::CustomName>(eref).flatten();
        shared.nametag.name_spans = custom_name
            .as_ref()
            .map(|text| crate::client::chat_text::to_spans(text))
            .unwrap_or_default();
        shared.nametag.name = custom_name.map(|text| text.to_string());
        shared.nametag.name_visible = flag::<metadata::CustomNameVisible>(eref);

        shared.sprinting = flag::<metadata::Sprinting>(eref);
        if living {
            shared.sneezing = flag::<metadata::Sneezing>(eref);
            shared.sneeze_time = meta::<metadata::SneezeCounter>(eref).unwrap_or(0);
            shared.suffocating = flag::<metadata::Suffocating>(eref);
            shared.can_move = meta::<metadata::CanMove>(eref).unwrap_or(true);
        }

        if matches!(kind, EntityKind::Wolf) {
            shared.tail_angle = if shared.anger_ticks > 0 {
                1.539_380_4
            } else if shared.pet.tame {
                let damaged = (40.0 - health.min(40.0)) / 40.0;
                (0.55 - damaged * 0.4) * std::f32::consts::PI
            } else {
                std::f32::consts::FRAC_PI_2
            };
        }

        if living {
            shared.has_stinger = !flag::<metadata::HasStung>(eref);
            shared.has_nectar = flag::<metadata::HasNectar>(eref);
        }

        shared.fall_flying = flag::<metadata::FallFlying>(eref);
        if living {
            shared.using_item = flag::<metadata::AbstractLivingUsingItem>(eref);
            shared.use_offhand = flag::<metadata::AbstractLivingUsingOffhand>(eref);
            shared.aggressive = flag::<metadata::Aggressive>(eref);
            shared.charging = meta::<metadata::VexFlags>(eref).is_some_and(|f| f & 0x01 != 0);
        }

        if living {
            shared.invulnerable_ticks = meta::<metadata::Inv>(eref).unwrap_or(0) as f32;
        }
        let head_target_ids = if living {
            [
                meta::<metadata::TargetB>(eref).unwrap_or(0),
                meta::<metadata::TargetC>(eref).unwrap_or(0),
            ]
        } else {
            [0, 0]
        };

        if kind == EntityKind::IronGolem {
            let fraction = health / 100.0;
            shared.object.crackiness = match fraction {
                f if f < 0.25 => 3,
                f if f < 0.5 => 2,
                f if f < 0.75 => 1,
                _ => 0,
            };
        }

        if kind == EntityKind::WitherSkull {
            shared.skull_dangerous = flag::<metadata::Dangerous>(eref);
        }
        if kind == EntityKind::EndCrystal {
            shared.shows_bottom = meta::<metadata::ShowBottom>(eref).unwrap_or(true);
        }
        if instance_of::<metadata::AbstractDisplay>(eref) {
            shared.brightness_override = meta::<metadata::BrightnessOverride>(eref).unwrap_or(-1);
            if let Some(block) =
                meta::<metadata::BlockDisplayBlockState>(eref).and_then(block_state_id)
            {
                shared.object.display_block = Some(block);
            }
            let quat = |q: azalea::entity::Quaternion| [q.x, q.y, q.z, q.w];
            let vec3 = |v: azalea_core::position::Vec3f32| [v.x, v.y, v.z];
            let d = crate::entities::state::Display::default();
            let mut display = crate::entities::state::Display {
                billboard: crate::entities::state::Billboard::from_id(
                    meta::<metadata::BillboardRenderConstraints>(eref).unwrap_or(0),
                ),
                translation: meta::<metadata::Translation>(eref)
                    .map(vec3)
                    .unwrap_or(d.translation),
                scale: meta::<metadata::Scale>(eref).map(vec3).unwrap_or(d.scale),
                left_rotation: meta::<metadata::LeftRotation>(eref)
                    .map(quat)
                    .unwrap_or(d.left_rotation),
                right_rotation: meta::<metadata::RightRotation>(eref)
                    .map(quat)
                    .unwrap_or(d.right_rotation),
                view_range: meta::<metadata::ViewRange>(eref).unwrap_or(d.view_range),
                ..d
            };
            if instance_of::<metadata::TextDisplay>(eref) {
                display.text = meta::<metadata::Text>(eref)
                    .map(|text| crate::client::chat_text::to_spans(&text))
                    .unwrap_or_default();
                display.line_width = meta::<metadata::LineWidth>(eref)
                    .map(|w| w as f32)
                    .unwrap_or(display.line_width);
                display.background = meta::<metadata::BackgroundColor>(eref)
                    .map(|c| c as u32)
                    .unwrap_or(display.background);
                display.opacity = meta::<metadata::TextOpacity>(eref).unwrap_or(display.opacity);
                display.flags = meta::<metadata::StyleFlags>(eref).unwrap_or(display.flags);
            }
            shared.object.display = Some(Box::new(display));
        }
        if living {
            shared.dark_ticks_remaining = meta::<metadata::DarkTicksRemaining>(eref).unwrap_or(0);
        }

        let dimensions = eref
            .get_component::<EntityDimensions>()
            .map(|d| (d.width, d.height, d.eye_height))
            .unwrap_or_else(|| {
                let d = EntityDimensions::from(kind);
                (d.width, d.height, d.eye_height)
            });

        let now_pos = hanging_position(
            kind,
            [pos.x, pos.y, pos.z],
            shared.object.item_frame_direction,
        );
        let halted = matches!(kind, EntityKind::Camel | EntityKind::CamelHusk)
            && (pose != Pose::Standing || shared.dash);

        let is_auto_spin_attack = living && flag::<metadata::AutoSpinAttack>(eref);
        let swell_dir = if living {
            meta::<metadata::SwellDir>(eref).unwrap_or(-1)
        } else {
            -1
        };
        let ignited = living && flag::<metadata::IsIgnited>(eref);
        let playing_dead = living && flag::<metadata::PlayingDead>(eref);

        // The boat or mount this player steers goes where the client moved it.
        let driven = driven_pose(id);
        let (now_pos, y_rot) = match driven {
            Some((pos, yaw)) => ([pos.x, pos.y, pos.z], yaw),
            None => (now_pos, y_rot),
        };
        let input = TickInput {
            simulate: true,
            pos: now_pos,
            y_rot,
            head_rot: heads.get(&id).copied(),
            x_rot,
            is_living: dumped.is_some() || eref.get_component::<metadata::Health>().is_some(),
            pose,
            dead: health <= 0.0,
            is_in_water: false,
            is_in_lava: false,
            velocity: velocity_map.get(&id).copied(),
            is_fully_frozen: meta::<metadata::TicksFrozen>(eref)
                .is_some_and(|t| t >= TICKS_REQUIRED_TO_FREEZE),
            is_auto_spin_attack,
            is_invisible: flag::<metadata::Invisible>(eref),
            display_fire: flag::<metadata::OnFire>(eref),
            scale: 1.0,
            bounding_box_width: dimensions.0,
            bounding_box_height: dimensions.1,
            eye_height: dimensions.2,
            bed_orientation: None,
            walk_factor: crate::entities::facts::facts(kind).walk_factor,
            walk_halted: halted,
            is_passenger: riders.contains(&id),
            swell_dir,
            ignited,
            max_fuse: meta::<metadata::MaxFuse>(eref).unwrap_or(-1),
            peek_target,
            paddling_left,
            paddling_right,
            lying,
            relax_state_one,
            on_ground: grounded.get(&id).copied().unwrap_or(false),
            playing_dead,
            open_mouth,
            head_targets: [None; 2],
            shared: std::sync::Arc::new(shared),
            eating,
            local_authority: driven.is_some(),
        };

        let deferred = EntityDeferred {
            head_target_ids,
            variant: if living {
                variant_key::<metadata::WolfVariant>(eref)
                    .or_else(|| variant_key::<metadata::CatVariant>(eref))
                    .or_else(|| variant_key::<metadata::CowVariant>(eref))
                    .or_else(|| variant_key::<metadata::PigVariant>(eref))
                    .or_else(|| variant_key::<metadata::ChickenVariant>(eref))
                    .or_else(|| variant_key::<metadata::FrogVariant>(eref))
                    .or_else(|| variant_key::<metadata::ZombieNautilusVariant>(eref))
            } else {
                painting_variant_key(eref)
            },
            sleeping_pos: if living {
                meta::<metadata::SleepingPos>(eref).flatten()
            } else {
                None
            },
            block_pos: AzBlockPos::from(pos),
            eye_pos: AzBlockPos::from(pos.up(dimensions.2 as f64)),
        };
        Pending {
            id,
            kind,
            input,
            deferred,
            fresh: true,
        }
    });
    drop(ecs);
    drop(_meta_timer);
    drop(heads_guard);
    drop(equip_guard);
    drop(meta18_guard);
    drop(grounded_guard);
    drop(add_entity_data_guard);
    drop(velocity_guard);

    let cap = max_simulated_entities();
    if pending.len() > cap {
        let eye = origin;
        let key = |e: &Pending| {
            let p = e.input.pos;
            let (dx, dy, dz) = (p[0] - eye.x, p[1] - eye.y, p[2] - eye.z);
            (((dx * dx + dy * dy + dz * dz).sqrt() * 0.5) as i32, e.id)
        };
        pending.select_nth_unstable_by_key(cap, key);
        for entry in pending[cap..].iter_mut() {
            entry.input.simulate = false;
        }
    }

    if pending.iter().any(|p| p.deferred.head_target_ids != [0, 0]) {
        use azalea::ecs::query::With;
        let mut eyes: HashMap<i32, [f64; 3]> = HashMap::with_capacity(pending.len());
        for Pending { id, input, .. } in &pending {
            eyes.insert(
                *id,
                [
                    input.pos[0],
                    input.pos[1] + input.eye_height as f64,
                    input.pos[2],
                ],
            );
        }
        for eref in bot
            .nearest_entities::<With<metadata::Player>>()
            .unwrap_or_default()
            .iter()
        {
            let Some(pos) = eref.get_component::<Position>().map(|p| **p) else {
                continue;
            };
            let Some(pid) = eref.get_component::<MinecraftEntityId>().map(|i| i.0) else {
                continue;
            };
            let eye = eref
                .get_component::<EntityDimensions>()
                .map(|d| d.eye_height)
                .unwrap_or(EntityDimensions::from(EntityKind::Player).eye_height);
            eyes.insert(pid, [pos.x, pos.y + eye as f64, pos.z]);
        }
        for Pending {
            input,
            deferred: extra,
            ..
        } in &mut pending
        {
            for i in 0..2 {
                let target = extra.head_target_ids[i];
                input.head_targets[i] = (target != 0).then(|| eyes.get(&target).copied()).flatten();
            }
        }
    }

    let _world_timer = crate::diag::timed(crate::diag::Phase::World);
    {
        let world = bot.world().ok();
        let guard = world.as_ref().map(|w| w.read());
        let level = guard.as_deref();
        let registries = level.map(|g| &g.registries);
        par_for_each_mut(&mut pending, |entry| {
            let Pending {
                kind,
                input,
                deferred: extra,
                fresh,
                ..
            } = entry;
            use azalea::block::fluid_state::FluidKind;
            use azalea::entity::dimensions::EntityDimensions;
            let bed = extra
                .sleeping_pos
                .and_then(|pos| level.and_then(|g| g.get_block_state(pos)))
                .and_then(|state| {
                    let facts = crate::blocks::info::info(state);
                    if !facts.id.ends_with("_bed") {
                        return None;
                    }
                    bed_orientation(facts.get("facing")?)
                });
            let feet = level
                .and_then(|g| g.get_fluid_state(extra.block_pos))
                .map(|f| f.kind);
            let eyes = level
                .and_then(|g| g.get_fluid_state(extra.eye_pos))
                .map(|f| f.kind);
            let variant = (*fresh
                || (input.shared.look.variant.is_none() && extra.variant.is_some()))
            .then(|| resolve_variant(registries, extra.variant));

            input.bed_orientation = bed;
            if bed.is_some() {
                input.eye_height = EntityDimensions::from(*kind).eye_height;
            }
            input.is_in_water = matches!(feet, Some(FluidKind::Water));
            input.is_in_lava = matches!(feet, Some(FluidKind::Lava));
            let on_land = !matches!(feet, Some(FluidKind::Water));
            let under_water = matches!(eyes, Some(FluidKind::Water));
            let variant_moved = variant
                .as_ref()
                .is_some_and(|v| *v != input.shared.look.variant);
            if variant_moved
                || input.shared.on_land != on_land
                || input.shared.under_water != under_water
            {
                let shared = input.shared_mut();
                if let Some(variant) = variant {
                    shared.look.variant = variant;
                }
                shared.on_land = on_land;
                shared.under_water = under_water;
            }
        });
    }

    let first_seen: Vec<i32> = pending
        .iter()
        .filter(|p| p.fresh && !meta_cache_ref.contains_key(&p.id))
        .map(|p| p.id)
        .collect();

    for Pending {
        id,
        kind,
        input,
        deferred: extra,
        fresh,
    } in &pending
    {
        if *fresh {
            if input.shared.anger_ticks == 0 {
                meta_cache_guard.insert(
                    *id,
                    MetaCache {
                        kind: *kind,
                        input: input.clone(),
                        variant: extra.variant,
                        head_target_ids: extra.head_target_ids,
                        sleeping_pos: extra.sleeping_pos,
                    },
                );
            } else {
                meta_cache_guard.remove(id);
            }
            if let Some(n) = meta_dirty_guard.get_mut(id) {
                *n -= 1;
                if *n == 0 {
                    meta_dirty_guard.remove(id);
                }
            }
        }
    }
    for id in first_seen {
        meta_dirty_guard.entry(id).or_insert(1);
    }
    drop(meta_cache_guard);
    drop(meta_dirty_guard);

    drop(_world_timer);
    let _anim_timer = crate::diag::timed(crate::diag::Phase::Anim);
    let world = bot.world().ok();
    let guard = world.as_ref().map(|w| w.read());
    let chunk_level = guard.as_ref().map(|g| ChunkLevel { world: g });
    let level: &(dyn entities::physics::Level + Sync) = match &chunk_level {
        Some(level) => level,
        None => &entities::physics::Void,
    };
    let mut anims = entity_anims().lock().unwrap();
    let mut ticked: Vec<i32> = Vec::with_capacity(pending.len());
    let _tick_timer = crate::diag::timed(crate::diag::Phase::Tick);

    let mut at: HashMap<i32, u32> = HashMap::with_capacity(pending.len());
    for (i, entry) in pending.iter().enumerate() {
        let (id, kind) = (entry.id, entry.kind);
        let anim = anims.entry(id).or_insert_with(|| EntityAnim::new(id, kind));
        if anim.kind != kind {
            *anim = EntityAnim::new(id, kind);
        }
        ticked.push(id);
        at.insert(id, i as u32);
    }

    let mut work: Vec<(&mut EntityAnim, &TickInput)> = Vec::with_capacity(ticked.len());
    for (id, anim) in anims.iter_mut() {
        if let Some(&i) = at.get(id) {
            work.push((anim, &pending[i as usize].input));
        }
    }
    par_for_each_mut(&mut work, |(anim, input)| {
        anim.tick_in(input, level);
    });
    drop(work);

    #[cfg(audio)]
    {
        let ticked: Vec<crate::play::entity_sounds::Ticked> = pending
            .iter()
            .filter_map(|p| {
                Some(crate::play::entity_sounds::Ticked {
                    id: p.id,
                    kind: p.kind,
                    pos: p.input.pos,
                    eye_height: p.input.eye_height,
                    ticks: anims.get(&p.id)?.ticks(),
                    meta: *sound_meta.get(&p.id)?,
                    invisible: p.input.is_invisible,
                    hurt_time: anims.get(&p.id)?.hurt_time(),
                    flap: anims.get(&p.id)?.flap_times(),
                })
            })
            .collect();
        crate::play::entity_sounds::tick(&ticked);
    }

    drop(_tick_timer);
    let _snap_timer = crate::diag::timed(crate::diag::Phase::Snapshot);
    let pairs: HashMap<i32, (f32, f32)> = if mounts.is_empty() {
        HashMap::new()
    } else {
        let player_anims = anim_states().lock().unwrap();
        mounts
            .iter()
            .filter_map(|(rider, vehicle)| {
                let pair = anims
                    .get(vehicle)
                    .filter(|anim| anim.is_living())
                    .map(|anim| anim.body_rot_pair())
                    .or_else(|| player_anims.get(vehicle).map(|anim| anim.body_yaw_pair()))?;
                Some((*rider, pair))
            })
            .collect()
    };
    for id in &ticked {
        if let Some(anim) = anims.get_mut(id) {
            anim.set_vehicle_body_rot(pairs.get(id).copied());
        }
    }
    // Players as vehicles: the poses the player tick published (cloned,
    // so no other lock is held while seating).
    let player_poses = if mounts.is_empty() {
        None
    } else {
        PLAYER_POSES.lock().ok().and_then(|p| p.clone())
    };
    seat_riders(&mut anims, &mounts, |id| {
        player_poses.as_ref()?.get(&id).copied()
    });
    // The spectated entity isn't drawn: the camera is in it.
    let spectated = crate::client::tracking::spectated_id();
    let live: Vec<&EntityAnim> = ticked
        .iter()
        .filter(|id| Some(**id) != spectated)
        .filter_map(|id| anims.get(id))
        .collect();
    let mut out = par_map(&live, |anim| (*anim).clone());
    tick_pickups(&anims, &mut out);
    let out = std::sync::Arc::new(out);

    drop(_snap_timer);
    anims.retain(|id, _| seen.contains(id));
    drop(anims);
    meta_index_18()
        .lock()
        .unwrap()
        .retain(|id, _| live_ids.contains(id));
    add_entity_data()
        .lock()
        .unwrap()
        .retain(|id, _| live_ids.contains(id));
    meta_cache()
        .lock()
        .unwrap()
        .retain(|id, _| live_ids.contains(id));
    crate::client::tracking::meta_dirty()
        .lock()
        .unwrap()
        .retain(|id, _| live_ids.contains(id));
    velocities()
        .lock()
        .unwrap()
        .retain(|id, _| live_ids.contains(id));
    // Players (and the local player) carry riders too, though they aren't
    // fed entities: their mounts stay (`/ride`).
    {
        let local = crate::client::tracking::local_entity_id();
        passengers()
            .lock()
            .unwrap()
            .retain(|id, _| live_ids.contains(id) || seen_players.contains(id) || *id == local);
    }
    {
        let local = crate::client::tracking::local_entity_id();
        crate::client::tracking::max_healths()
            .lock()
            .unwrap()
            .retain(|id, _| live_ids.contains(id) || seen_players.contains(id) || *id == local);
    }
    crate::client::tracking::mount_attributes()
        .lock()
        .unwrap()
        .retain(|id, _| live_ids.contains(id));
    on_grounds()
        .lock()
        .unwrap()
        .retain(|id, _| live_ids.contains(id) || seen_players.contains(id));
    let live = |id: &i32| live_ids.contains(id) || seen_players.contains(id);
    head_yaws().lock().unwrap().retain(|id, _| live(id));
    equipment().lock().unwrap().retain(|id, _| live(id));

    out
}

struct ChunkLevel<'a> {
    world: &'a azalea_world::World,
}

impl ChunkLevel<'_> {}

const MAX_FAST_CELLS: usize = 64;

fn collide_check() -> bool {
    static CHECK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *CHECK.get_or_init(|| crate::platform::env::var("MC_COLLIDE_CHECK").as_deref() == Ok("1"))
}

fn comp(v: AzVec3, axis: usize) -> f64 {
    match axis {
        0 => v.x,
        1 => v.y,
        _ => v.z,
    }
}

fn cube_collide(axis: usize, entity: &Aabb, cell: AzBlockPos, mut movement: f64) -> f64 {
    use azalea_core::math::EPSILON;

    if movement.abs() < EPSILON {
        return 0.0;
    }
    let corner = [cell.x as f64, cell.y as f64, cell.z as f64];
    let lo = |i: usize| corner[i];
    let hi = |i: usize| corner[i] + 1.0;

    for other in [(axis + 1) % 3, (axis + 2) % 3] {
        if !(comp(entity.min, other) + EPSILON < hi(other)
            && comp(entity.max, other) - EPSILON >= lo(other))
        {
            return movement;
        }
    }

    if movement > 0.0 {
        if comp(entity.max, axis) - EPSILON < lo(axis) {
            let gap = lo(axis) - comp(entity.max, axis);
            if gap >= -EPSILON {
                movement = movement.min(gap);
            }
        }
    } else if comp(entity.min, axis) + EPSILON >= hi(axis) {
        let gap = hi(axis) - comp(entity.min, axis);
        if gap <= EPSILON {
            movement = movement.max(gap);
        }
    }
    movement
}

fn sweep_cubes(axis: usize, entity: &Aabb, cells: &[AzBlockPos], mut movement: f64) -> f64 {
    use azalea_core::math::EPSILON;

    for cell in cells {
        if movement.abs() < EPSILON {
            return 0.0;
        }
        movement = cube_collide(axis, entity, *cell, movement);
    }
    movement
}

impl ChunkLevel<'_> {
    fn full_cube_cells(&self, area: &Aabb, out: &mut [AzBlockPos]) -> Option<usize> {
        use azalea_core::math::EPSILON;
        use azalea_core::position::{ChunkBlockPos, ChunkPos, ChunkSectionPos};
        use azalea_physics::collision::BlockWithShape;

        let min_y = self.world.chunks.min_y();
        let lo = [
            (area.min.x - EPSILON).floor() as i32 - 1,
            (area.min.y - EPSILON).floor() as i32 - 1,
            (area.min.z - EPSILON).floor() as i32 - 1,
        ];
        let hi = [
            (area.max.x + EPSILON).floor() as i32 + 1,
            (area.max.y + EPSILON).floor() as i32 + 1,
            (area.max.z + EPSILON).floor() as i32 + 1,
        ];

        let section = ChunkSectionPos::block_to_section_coord;
        let mut found = 0;
        for chunk_x in section(lo[0])..=section(hi[0]) {
            for chunk_z in section(lo[2])..=section(hi[2]) {
                let chunk = self.world.chunks.get(&ChunkPos::new(chunk_x, chunk_z));
                let Some(chunk) = chunk.as_deref().map(|c| c.read()) else {
                    continue;
                };
                for x in lo[0].max(chunk_x * 16)..=hi[0].min(chunk_x * 16 + 15) {
                    for z in lo[2].max(chunk_z * 16)..=hi[2].min(chunk_z * 16 + 15) {
                        for y in lo[1]..=hi[1] {
                            let pos = AzBlockPos::new(x, y, z);
                            let Some(state) =
                                chunk.get_block_state(&ChunkBlockPos::from(pos), min_y)
                            else {
                                continue;
                            };
                            if state.is_collision_shape_empty() {
                                continue;
                            }
                            if !state.is_collision_shape_full() {
                                return None;
                            }
                            if !area.intersects_aabb(&Aabb {
                                min: pos.to_vec3_floored(),
                                max: (pos + 1).to_vec3_floored(),
                            }) {
                                continue;
                            }
                            if found == out.len() {
                                return None;
                            }
                            out[found] = pos;
                            found += 1;
                        }
                    }
                }
            }
        }
        Some(found)
    }

    fn collide_shapes(&self, mut aabb: Aabb, mut movement: AzVec3) -> [f64; 3] {
        use azalea_core::direction::Axis;
        use azalea_physics::collision::{Shapes, world_collisions::get_block_collisions};

        let shapes = get_block_collisions(self.world, &aabb.expand_towards(movement));
        if shapes.is_empty() {
            return [movement.x, movement.y, movement.z];
        }

        if movement.y != 0.0 {
            movement.y = Shapes::collide(Axis::Y, &aabb, &shapes, movement.y);
            if movement.y != 0.0 {
                aabb = aabb.move_relative(AzVec3::new(0.0, movement.y, 0.0));
            }
        }
        let z_first = movement.x.abs() < movement.z.abs();
        if z_first && movement.z != 0.0 {
            movement.z = Shapes::collide(Axis::Z, &aabb, &shapes, movement.z);
            if movement.z != 0.0 {
                aabb = aabb.move_relative(AzVec3::new(0.0, 0.0, movement.z));
            }
        }
        if movement.x != 0.0 {
            movement.x = Shapes::collide(Axis::X, &aabb, &shapes, movement.x);
            if movement.x != 0.0 {
                aabb = aabb.move_relative(AzVec3::new(movement.x, 0.0, 0.0));
            }
        }
        if !z_first && movement.z != 0.0 {
            movement.z = Shapes::collide(Axis::Z, &aabb, &shapes, movement.z);
        }
        [movement.x, movement.y, movement.z]
    }
}

impl entities::physics::Level for ChunkLevel<'_> {
    fn collide(&self, min: [f64; 3], max: [f64; 3], movement: [f64; 3]) -> [f64; 3] {
        let mut movement = AzVec3::new(movement[0], movement[1], movement[2]);
        let mut aabb = Aabb {
            min: AzVec3::new(min[0], min[1], min[2]),
            max: AzVec3::new(max[0], max[1], max[2]),
        };

        let (entry_box, entry_movement) = (aabb, movement);
        let mut cells = [AzBlockPos::new(0, 0, 0); MAX_FAST_CELLS];
        let Some(found) = self.full_cube_cells(&aabb.expand_towards(movement), &mut cells) else {
            return self.collide_shapes(aabb, movement);
        };
        let cells = &cells[..found];

        if movement.y != 0.0 {
            movement.y = sweep_cubes(1, &aabb, cells, movement.y);
            if movement.y != 0.0 {
                aabb = aabb.move_relative(AzVec3::new(0.0, movement.y, 0.0));
            }
        }
        let z_first = movement.x.abs() < movement.z.abs();
        if z_first && movement.z != 0.0 {
            movement.z = sweep_cubes(2, &aabb, cells, movement.z);
            if movement.z != 0.0 {
                aabb = aabb.move_relative(AzVec3::new(0.0, 0.0, movement.z));
            }
        }
        if movement.x != 0.0 {
            movement.x = sweep_cubes(0, &aabb, cells, movement.x);
            if movement.x != 0.0 {
                aabb = aabb.move_relative(AzVec3::new(movement.x, 0.0, 0.0));
            }
        }
        if !z_first && movement.z != 0.0 {
            movement.z = sweep_cubes(2, &aabb, cells, movement.z);
        }
        let fast = [movement.x, movement.y, movement.z];
        if collide_check() {
            let slow = self.collide_shapes(entry_box, entry_movement);
            for axis in 0..3 {
                if (fast[axis] - slow[axis]).abs() > 1.0e-9 {
                    crate::log_warn!(
                        "phys",
                        "collision disagreement on axis {axis}: fast {:?} against general {:?}, \
                         box {:?}..{:?} moving {:?}",
                        fast,
                        slow,
                        entry_box.min,
                        entry_box.max,
                        entry_movement
                    );
                    break;
                }
            }
        }
        fast
    }

    fn friction(&self, pos: [i32; 3]) -> f32 {
        let pos = AzBlockPos::new(pos[0], pos[1], pos[2]);
        self.world
            .get_block_state(pos)
            .map_or(0.6, |state| crate::blocks::info::info(state).friction)
    }

    fn speed_factor(&self, pos: [i32; 3]) -> (f32, bool) {
        use azalea::registry::builtin::BlockKind;

        let pos = AzBlockPos::new(pos[0], pos[1], pos[2]);
        let Some(kind) = self.world.get_block_state(pos).map(BlockKind::from) else {
            return (1.0, false);
        };
        (
            azalea::physics::block_speed_factor(kind),
            matches!(kind, BlockKind::Water | BlockKind::BubbleColumn),
        )
    }
}

pub(crate) fn bed_orientation_at(bot: &Client, pos: AzBlockPos) -> Option<entities::Direction> {
    let world = bot.world().ok()?;
    let guard = world.read();
    let facts = crate::blocks::info::info(guard.get_block_state(pos)?);
    if !facts.id.ends_with("_bed") {
        return None;
    }
    bed_orientation(facts.get("facing")?)
}

fn bed_orientation(name: &str) -> Option<entities::Direction> {
    match name {
        "north" => Some(entities::Direction::North),
        "south" => Some(entities::Direction::South),
        "west" => Some(entities::Direction::West),
        "east" => Some(entities::Direction::East),
        _ => None,
    }
}
