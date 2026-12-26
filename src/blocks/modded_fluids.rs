//! How modded fluids look: their still and flowing sprites and tint.
//! NeoForge keeps these in client code (`IClientFluidTypeExtensions`), so
//! a plugin's `fluid` hook gives them; without one they're guessed from the
//! mod's texture names (`fluid/honey_still.png`, `block/honey_flow.png`).
//!
//! Also how they move an entity (`FluidType`, the packages' `fluids.json`),
//! for azalea's physics ([`install`]), and their fog's colour.

use std::collections::HashMap;
use std::sync::Arc;

use azalea::block::BlockState;
use azalea::block::fluid_state::{FluidKind, FluidState, MODDED_FLUIDS, ModdedFluid, ModdedFluids};
use parking_lot::RwLock;
use serde_json::Value;

use crate::client::timeline::Argb;

/// A fluid's look; sprites are block atlas ids (`create:fluid/honey_still`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FluidLook {
    pub still: String,
    pub flowing: String,
    /// `0xRRGGBB`.
    pub tint: u32,
}

static LOOKS: RwLock<Option<HashMap<String, Option<Arc<FluidLook>>>>> = RwLock::new(None);

/// Each loaded source fluid's slot ([`slot`]).
static SLOTS: RwLock<Option<HashMap<String, u8>>> = RwLock::new(None);

/// Forgets every look and slot (packages or plugins changed).
pub fn clear() {
    *LOOKS.write() = None;
    *SLOTS.write() = None;
    *KINDS.write() = Kinds::default();
    FOG.write().clear();
}

/// A fluid's entry in `fluids.json`; `FluidType.Properties`' defaults for a
/// package without one.
#[derive(Clone, Debug, PartialEq)]
struct Type {
    source: String,
    /// Its `FluidType`, which several fluids may share.
    name: String,
    motion_scale: f64,
    can_push: bool,
    can_swim: bool,
    can_extinguish: bool,
    fall_distance_modifier: f32,
}

impl Type {
    fn parse(fluid: &str, v: &Value) -> Type {
        let source = v["source"]
            .as_str()
            .map_or_else(|| guess_source(fluid), str::to_owned);
        let number = |key: &str, default: f64| v[key].as_f64().unwrap_or(default);
        let flag = |key: &str, default: bool| v[key].as_bool().unwrap_or(default);
        Type {
            name: v["type"].as_str().unwrap_or(&source).to_owned(),
            source,
            motion_scale: number("motion_scale", 0.014),
            can_push: flag("can_push", true),
            can_swim: flag("can_swim", true),
            can_extinguish: flag("can_extinguish", false),
            fall_distance_modifier: number("fall_distance_modifier", 0.5) as f32,
        }
    }
}

/// The packages' `fluids.json`, by fluid id.
static TYPES: RwLock<Option<HashMap<String, Type>>> = RwLock::new(None);

/// The packages' `fluids.json` files, as `(package, text)`. A fluid two
/// packages both have keeps the first.
pub fn load_packages(packages: &[(String, String)]) {
    let mut types = HashMap::new();
    for (package, text) in packages {
        let Ok(Value::Object(fluids)) = serde_json::from_str::<Value>(text) else {
            crate::log_warn!("mods", "{package}: its fluids.json doesn't read");
            continue;
        };
        for (fluid, v) in fluids {
            if v["custom_move"] == true {
                crate::log_warn!(
                    "mods",
                    "{fluid} moves entities by Java code; here it moves them as water does"
                );
            }
            let parsed = Type::parse(&fluid, &v);
            types.entry(fluid).or_insert(parsed);
        }
    }
    *TYPES.write() = Some(types);
    clear();
}

/// Azalea's kind of each fluid id seen, and what its `Modded` ids name.
#[derive(Default)]
struct Kinds {
    of: HashMap<&'static str, FluidKind>,
    modded: Vec<Modded>,
}

struct Modded {
    source: String,
    type_name: String,
    physics: ModdedFluid,
}

static KINDS: std::sync::LazyLock<RwLock<Kinds>> = std::sync::LazyLock::new(Default::default);

impl Kinds {
    fn add(&mut self, fluid: &'static str, ty: Type) -> FluidKind {
        let kind = match ty.name.as_str() {
            "minecraft:water" => FluidKind::Water,
            "minecraft:lava" => FluidKind::Lava,
            _ => {
                let known = self.modded.iter().position(|m| m.source == ty.source);
                let id = known.unwrap_or_else(|| {
                    let next = self.modded.len();
                    let type_id = self.modded.iter().position(|m| m.type_name == ty.name);
                    self.modded.push(Modded {
                        physics: ModdedFluid {
                            type_id: type_id.unwrap_or(next) as u16,
                            motion_scale: ty.motion_scale,
                            can_push: ty.can_push,
                            can_swim: ty.can_swim,
                            can_extinguish: ty.can_extinguish,
                            fall_distance_modifier: ty.fall_distance_modifier,
                        },
                        source: ty.source,
                        type_name: ty.name,
                    });
                    next
                });
                FluidKind::Modded(id as u16)
            }
        };
        self.of.insert(fluid, kind);
        kind
    }
}

fn kind_of(fluid: &'static str) -> FluidKind {
    match fluid {
        "minecraft:water" | "minecraft:flowing_water" => return FluidKind::Water,
        "minecraft:lava" | "minecraft:flowing_lava" => return FluidKind::Lava,
        _ => {}
    }
    if let Some(&kind) = KINDS.read().of.get(fluid) {
        return kind;
    }
    let ty = TYPES.read().as_ref().and_then(|t| t.get(fluid)).cloned();
    let ty = ty.unwrap_or_else(|| Type::parse(fluid, &Value::Null));
    KINDS.write().add(fluid, ty)
}

/// Gives azalea what modded states hold and how it moves an entity.
pub fn install() {
    fn state(state: BlockState) -> FluidState {
        let fluid = super::modded::with_state(state.id(), |s| s.fact.fluid).flatten();
        fluid.map_or_else(FluidState::default, |f| FluidState {
            kind: kind_of(f.kind),
            amount: f.amount,
            falling: f.falling,
        })
    }
    fn facts(id: u16) -> Option<ModdedFluid> {
        KINDS.read().modded.get(id as usize).map(|m| m.physics)
    }
    let _ = MODDED_FLUIDS.set(ModdedFluids { state, facts });
}

static FOG: std::sync::LazyLock<RwLock<HashMap<u16, Option<Argb>>>> =
    std::sync::LazyLock::new(Default::default);

/// The fog's colour with the eyes in a modded fluid (`FluidKind::Modded`):
/// its still sprite's average, tinted. `None` when it has no look.
pub fn fog_color(id: u16) -> Option<Argb> {
    if let Some(&hit) = FOG.read().get(&id) {
        return hit;
    }
    let source = KINDS.read().modded.get(id as usize)?.source.clone();
    let color = look(&source).map(|look| {
        let sprite = look.still.split_once(':');
        let (ns, path) = sprite.unwrap_or(("minecraft", &look.still));
        let average = texture_file(ns, path)
            .and_then(crate::platform::assets::read)
            .and_then(|bytes| image::load_from_memory(&bytes).ok())
            .and_then(|image| average(&image.to_rgba8()));
        tinted(average.unwrap_or([255; 3]), look.tint)
    });
    FOG.write().insert(id, color);
    color
}

/// A sprite's mean colour by its texels' alpha.
fn average(image: &image::RgbaImage) -> Option<[u8; 3]> {
    let mut sum = [0u64; 4];
    for p in image.pixels() {
        let a = u64::from(p[3]);
        for c in 0..3 {
            sum[c] += u64::from(p[c]) * a;
        }
        sum[3] += a;
    }
    (sum[3] > 0).then(|| [0, 1, 2].map(|c| (sum[c] / sum[3]) as u8))
}

fn tinted(rgb: [u8; 3], tint: u32) -> Argb {
    let [r, g, b] = [(0, 16), (1, 8), (2, 0)]
        .map(|(c, shift)| u32::from(rgb[c]) * ((tint >> shift) & 0xFF) / 255);
    Argb(0xFF00_0000 | r << 16 | g << 8 | b)
}

/// The source fluid of a fluid id: its package's, else [`guess_source`].
pub fn source_of(fluid: &str) -> String {
    let types = TYPES.read();
    let known = types.as_ref().and_then(|t| t.get(fluid));
    known.map_or_else(|| guess_source(fluid), |t| t.source.clone())
}

/// By name: `create:flowing_honey` and `mymod:honey_flowing` are
/// `create:honey` and `mymod:honey`, as is `mymod:honey_still`.
fn guess_source(fluid: &str) -> String {
    let (ns, path) = fluid.split_once(':').unwrap_or(("minecraft", fluid));
    let path = path
        .strip_prefix("flowing_")
        .or_else(|| path.strip_suffix("_flowing"))
        .or_else(|| path.strip_suffix("_still"))
        .unwrap_or(path);
    format!("{ns}:{path}")
}

/// A modded fluid's look, worked out once: its plugin's, else a guess.
pub fn look(fluid: &str) -> Option<Arc<FluidLook>> {
    if let Some(hit) = LOOKS.read().as_ref().and_then(|m| m.get(fluid)) {
        return hit.clone();
    }
    let source = source_of(fluid);
    let found = [fluid, source.as_str()]
        .into_iter()
        .find_map(crate::modapi::fluid)
        .map(|l| FluidLook {
            still: l.still,
            flowing: l.flowing,
            tint: l.tint & 0xFF_FFFF,
        })
        .or_else(|| guess(&source, texture_exists))
        .map(Arc::new);
    if found.is_none() {
        crate::log_info!("mods", "{fluid}: no fluid textures found; it won't draw");
    }
    LOOKS
        .write()
        .get_or_insert_with(HashMap::new)
        .insert(fluid.to_owned(), found.clone());
    found
}

fn texture_file(ns: &str, path: &str) -> Option<std::path::PathBuf> {
    let assets = crate::assets_root();
    let file = format!("{path}.png");
    Some(assets.parent()?.join(ns).join("textures").join(file))
}

fn texture_exists(ns: &str, path: &str) -> bool {
    texture_file(ns, path)
        .and_then(crate::platform::assets::read)
        .is_some()
}

/// The look a mod's texture names suggest for `source` (`ns:name`).
fn guess(source: &str, exists: impl Fn(&str, &str) -> bool) -> Option<FluidLook> {
    let (ns, name) = source.split_once(':')?;
    for dir in [
        "fluid/",
        "block/fluid/",
        "fluids/",
        "block/fluids/",
        "block/",
    ] {
        for (still, flows) in [
            (
                format!("{dir}{name}_still"),
                [format!("{dir}{name}_flow"), format!("{dir}{name}_flowing")],
            ),
            (
                format!("{dir}{name}/still"),
                [format!("{dir}{name}/flow"), format!("{dir}{name}/flowing")],
            ),
        ] {
            if !exists(ns, &still) {
                continue;
            }
            let flowing = flows
                .into_iter()
                .find(|f| exists(ns, f))
                .unwrap_or_else(|| still.clone());
            return Some(FluidLook {
                still: format!("{ns}:{still}"),
                flowing: format!("{ns}:{flowing}"),
                tint: 0xFF_FFFF,
            });
        }
    }
    None
}

/// The block atlas key of a sprite id: vanilla's block sprites by their
/// bare name (`water_still`), others whole.
pub fn atlas_key(sprite: &str) -> &str {
    sprite
        .strip_prefix("minecraft:block/")
        .or_else(|| sprite.strip_prefix("block/"))
        .unwrap_or(sprite)
}

/// Modded slots in the mesher's 4-bit fluid kind, past water and lava
/// (`terrain::occupancy`).
pub const SLOT_COUNT: u8 = 16 - crate::terrain::FLUID_MODDED;

/// Which slot a modded fluid takes in the mesher's fluid grid, so two
/// different fluids side by side don't merge (`terrain::FluidKind`): its
/// source's place among the packages' sorted fluids. Past [`SLOT_COUNT`]
/// fluids, slots repeat (logged once).
pub fn slot(fluid: &str) -> u8 {
    let source = source_of(fluid);
    if let Some(&hit) = SLOTS.read().as_ref().and_then(|m| m.get(&source)) {
        return hit;
    }
    let mut slots = SLOTS.write();
    let map = slots.get_or_insert_with(|| {
        let sources = sources(super::modded::fluid_types());
        if sources.len() > SLOT_COUNT as usize {
            crate::log_warn!(
                "mods",
                "{} modded fluids, {SLOT_COUNT} slots: some that touch merge",
                sources.len()
            );
        }
        slots_of(&sources)
    });
    // A fluid no package lists: past the listed ones, still deterministic.
    let next = (map.len() % SLOT_COUNT as usize) as u8;
    *map.entry(source).or_insert(next)
}

/// Sorted distinct sources of `fluids`.
fn sources(fluids: Vec<&str>) -> Vec<String> {
    let mut out: Vec<String> = fluids.into_iter().map(source_of).collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn slots_of(sources: &[String]) -> HashMap<String, u8> {
    sources
        .iter()
        .enumerate()
        .map(|(i, s)| (s.clone(), (i % SLOT_COUNT as usize) as u8))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flowing_forms_name_their_source() {
        assert_eq!(source_of("create:flowing_honey"), "create:honey");
        assert_eq!(source_of("m:oil_flowing"), "m:oil");
        assert_eq!(source_of("m:oil_still"), "m:oil");
        assert_eq!(source_of("m:oil"), "m:oil");
        assert_eq!(slot("create:flowing_honey"), slot("create:honey"));
    }

    #[test]
    fn each_fluid_gets_its_own_slot_until_they_run_out() {
        let names: Vec<String> = (0..20).map(|i| format!("m:f{i:02}")).collect();
        let mut fluids: Vec<&str> = names.iter().map(String::as_str).collect();
        fluids.push("m:flowing_f00");
        let slots = slots_of(&sources(fluids));
        assert_eq!(slots.len(), 20);
        let first: std::collections::HashSet<u8> = (0..SLOT_COUNT)
            .map(|i| slots[&format!("m:f{i:02}")])
            .collect();
        assert_eq!(first.len(), SLOT_COUNT as usize);
        assert_eq!(slots["m:f14"], slots["m:f00"]);
    }

    #[test]
    fn a_look_is_guessed_from_texture_names() {
        let files = ["fluid/honey_still", "fluid/honey_flow", "block/oil/still"];
        let exists = |_: &str, p: &str| files.contains(&p);
        assert_eq!(
            guess("create:honey", exists),
            Some(FluidLook {
                still: "create:fluid/honey_still".into(),
                flowing: "create:fluid/honey_flow".into(),
                tint: 0xFF_FFFF,
            })
        );
        // No flowing texture: the still one moves.
        let oil = guess("m:oil", exists).unwrap();
        assert_eq!(oil.flowing, "m:block/oil/still");
        assert_eq!(guess("m:tar", exists), None);
        assert_eq!(atlas_key("minecraft:block/water_still"), "water_still");
        assert_eq!(atlas_key("m:fluid/oil"), "m:fluid/oil");
    }

    /// Create 6.0.10's honey and chocolate, cut from a real package
    /// (`blocks.json`, `fluids.json`).
    const CREATE: &str = include_str!("testdata/create_fluids.json");

    /// Create's two fluids in a world with a player, on azalea's physics.
    struct Pool {
        app: bevy::app::App,
        world: Arc<RwLock<azalea_world::World>>,
        player: bevy::ecs::entity::Entity,
        /// The honey block's first state; chocolate's 16 follow.
        first: u32,
        _table: std::sync::MutexGuard<'static, ()>,
    }

    impl Drop for Pool {
        fn drop(&mut self) {
            super::super::modded::install_for_test(None);
        }
    }

    use azalea::entity::{
        ActiveEffects, EntityBundle, EntityPlugin, HasClientLoaded, Jumping, LocalEntity, Physics,
        PlayerAbilities, Position,
        metadata::{Sprinting, Swimming},
    };
    use azalea_core::position::{BlockPos, ChunkPos, Vec3};
    use azalea_physics::client_movement::ClientMovementState;
    use azalea_registry::builtin::{BlockKind, EntityKind};

    impl Pool {
        fn new(at: Vec3) -> Pool {
            use super::super::modded::{Dump, IDS_TEST, Table, WireVanilla, install_for_test};
            let lock = IDS_TEST.lock().unwrap_or_else(|e| e.into_inner());
            let fixture: Value = serde_json::from_str(CREATE).unwrap();
            load_packages(&[("create".into(), fixture["fluids"].to_string())]);
            install();
            let dump = Dump::parse(&fixture["blocks"].to_string()).unwrap();
            // Past the ids other tests use.
            let first = u32::from(BlockState::MAX_STATE) + 3000;
            let names = ["minecraft:stone", "create:honey", "create:chocolate"];
            let wire = (0..).zip(names.map(str::to_owned)).collect();
            let vanilla = WireVanilla {
                blocks: 1,
                states: 1,
            };
            let native = |id: u32| Some(if id == 0 { 0 } else { id - 1 + first });
            install_for_test(Some(
                Table::build(&dump, &wire, vanilla, native, first).unwrap(),
            ));

            let mut app = bevy::app::App::new();
            app.add_plugins((azalea_physics::PhysicsPlugin, EntityPlugin))
                .init_resource::<azalea_world::Worlds>();
            let name = azalea_world::WorldName::new("minecraft:overworld");
            let world = app
                .world_mut()
                .resource_mut::<azalea_world::Worlds>()
                .get_or_insert(name.clone(), 384, -64, &Default::default());
            let mut chunks = azalea_world::PartialWorld::default();
            for (x, z) in [(0, 0), (-1, 0), (0, -1), (-1, -1)] {
                chunks.chunks.set(
                    &ChunkPos { x, z },
                    Some(azalea_world::Chunk::default()),
                    &mut world.write().chunks,
                );
            }
            let player = app
                .world_mut()
                .spawn((
                    EntityBundle::new(uuid::Uuid::nil(), at, EntityKind::Player, name),
                    azalea_core::entity_id::MinecraftEntityId(0),
                    LocalEntity,
                    HasClientLoaded,
                ))
                .insert((
                    Sprinting(false),
                    Swimming(false),
                    ActiveEffects::default(),
                    PlayerAbilities::default(),
                    ClientMovementState::default(),
                ))
                .id();
            // The chunks stay loaded while something holds them.
            Box::leak(Box::new(chunks));
            app.update();
            Pool {
                app,
                world,
                player,
                first,
                _table: lock,
            }
        }

        fn honey(&self, level: u32) -> BlockState {
            BlockState::from_network(self.first + level)
        }

        fn chocolate(&self, level: u32) -> BlockState {
            self.honey(16 + level)
        }

        fn fill(&self, y: std::ops::Range<i32>, state: impl Fn(i32) -> BlockState) {
            let world = self.world.read();
            for x in -8..8 {
                for z in -8..8 {
                    for y in y.clone() {
                        let at = BlockPos::new(x, y, z);
                        world.chunks.set_block_state(at, state(x));
                    }
                }
            }
        }

        fn physics(&mut self) -> bevy::ecs::world::Mut<'_, Physics> {
            self.app.world_mut().get_mut(self.player).unwrap()
        }

        fn set(&mut self, component: impl bevy::ecs::bundle::Bundle) {
            self.app
                .world_mut()
                .entity_mut(self.player)
                .insert(component);
        }

        /// One game tick: the position and velocity after it.
        fn tick(&mut self) -> (Vec3, Vec3) {
            let world = self.app.world_mut();
            world.run_schedule(azalea_core::tick::GameTick);
            self.app.update();
            let velocity = self.physics().velocity;
            let at = **self.app.world().get::<Position>(self.player).unwrap();
            (at, velocity)
        }
    }

    fn close(got: f64, want: f64, what: &str) {
        assert!((got - want).abs() < 1e-7, "{what}: {got}, Java {want}");
    }

    #[test]
    fn a_falling_fluid_state_reads_from_the_dump() {
        let pool = Pool::new(Vec3::new(0.5, 70., 0.5));
        let fluid = |s| FluidState::from(s);
        assert_eq!(
            (fluid(pool.honey(0)).amount, fluid(pool.honey(0)).falling),
            (8, false)
        );
        assert_eq!(
            (fluid(pool.honey(3)).amount, fluid(pool.honey(3)).falling),
            (5, false)
        );
        assert_eq!(
            (fluid(pool.honey(8)).amount, fluid(pool.honey(8)).falling),
            (8, true)
        );
        assert_eq!(fluid(pool.honey(0)).kind, fluid(pool.honey(8)).kind);
        assert_ne!(fluid(pool.honey(0)).kind, fluid(pool.chocolate(0)).kind);
        let facts = fluid(pool.chocolate(0)).kind.modded().unwrap();
        assert_eq!(
            (facts.motion_scale, facts.fall_distance_modifier),
            (0.014, 0.5)
        );
        assert!(facts.can_push && facts.can_swim && !facts.can_extinguish);
    }

    #[test]
    fn still_honey_sinks_a_player_as_neoforge_does() {
        // `LivingEntity.travel`: move, then y * 0.8 - 0.08 / 16 a tick.
        let mut pool = Pool::new(Vec3::new(0.5, 70., 0.5));
        pool.fill(60..80, |_| pool.honey(0));
        let (mut y, mut v) = (70., 0.);
        for tick in 0..20 {
            y += v;
            v = v * f64::from(0.8f32) - 0.08 / 16.;
            let (at, velocity) = pool.tick();
            close(at.y, y, &format!("y at tick {tick}"));
            close(velocity.y, v, &format!("vy at tick {tick}"));
            assert_eq!((at.x, at.z), (0.5, 0.5));
        }
        assert!(!pool.physics().is_in_water());
    }

    #[test]
    fn walking_and_jumping_in_chocolate_match_neoforge() {
        // `moveRelative(0.02)`, slowdown 0.8 (0.9 sprinting), jump 0.04.
        for (sprinting, slow) in [(false, 0.8f32), (true, 0.9)] {
            let mut pool = Pool::new(Vec3::new(0.5, 70., 0.5));
            pool.fill(60..80, |_| pool.chocolate(0));
            pool.physics().z_acceleration = 0.98;
            pool.set((Jumping(true), Sprinting(sprinting)));
            let (mut y, mut vy, mut z, mut vz) = (70., 0., 0.5, 0.);
            for tick in 0..10 {
                vy += f64::from(0.04f32);
                vz += f64::from(0.98f32) * f64::from(0.02f32);
                y += vy;
                z += vz;
                vz *= f64::from(slow);
                // Sprinting has no pull down (`getFluidFallingAdjustedMovement`).
                vy = vy * f64::from(0.8f32) - if sprinting { 0. } else { 0.005 };
                let (at, _) = pool.tick();
                // Sprinting swims, whose pitch moves y too (`Player.travel`).
                if !sprinting {
                    close(at.y, y, &format!("y at tick {tick}"));
                }
                close(at.z, z, &format!("z at tick {tick}"));
            }
        }
    }

    #[test]
    fn flowing_honey_pushes_twice_a_tick() {
        // The flow's 0.014 before the move, and again in it
        // (`LivingEntity.checkFallDamage` out of water).
        let mut pool = Pool::new(Vec3::new(-6., 70., 0.5));
        pool.fill(69..70, |_| BlockState::from(BlockKind::Stone));
        // Falls away towards +x, deep enough (over 0.4) not to scale.
        pool.fill(70..71, |x| match x {
            -8..=-4 => pool.honey((x + 8) as u32),
            _ => BlockState::AIR,
        });
        let (mut x, mut vx) = (-6., 0.);
        for tick in 0..8 {
            vx += 0.014;
            x += vx;
            vx = (vx + 0.014) * f64::from(0.8f32);
            let (at, _) = pool.tick();
            close(at.x, x, &format!("x at tick {tick}"));
        }
    }

    #[test]
    fn honey_halves_a_fall_each_tick_and_flying_ignores_it() {
        let mut pool = Pool::new(Vec3::new(0.5, 70., 0.5));
        pool.fill(60..80, |_| pool.honey(0));
        pool.physics().fall_distance = 8.;
        pool.tick();
        close(pool.physics().fall_distance, 4., "fall distance");
        pool.set(PlayerAbilities {
            flying: true,
            ..Default::default()
        });
        pool.tick();
        assert!(pool.physics().modded_fluid_heights.is_empty());
    }

    #[test]
    fn sprinting_under_honey_swims() {
        let mut pool = Pool::new(Vec3::new(0.5, 70., 0.5));
        pool.fill(60..80, |_| pool.honey(0));
        pool.set(Sprinting(true));
        pool.tick();
        assert!(**pool.app.world().get::<Swimming>(pool.player).unwrap());
        // Out of it, no more.
        pool.fill(60..80, |_| BlockState::AIR);
        pool.tick();
        pool.tick();
        assert!(!**pool.app.world().get::<Swimming>(pool.player).unwrap());
    }

    #[test]
    fn a_ray_passes_a_modded_fluid_and_a_bucket_s_stops_at_its_source() {
        use azalea_physics::clip::{BlockShapeType, ClipContext, FluidPickType, clip};
        let pool = Pool::new(Vec3::new(0.5, 70., 0.5));
        pool.fill(60..61, |_| BlockState::from(BlockKind::Stone));
        let hit = |level: u32, fluid_pick_type| {
            pool.fill(61..63, |_| pool.honey(level));
            let hit = clip(
                &pool.world.read().chunks,
                ClipContext {
                    from: Vec3::new(0.5, 65., 0.5),
                    to: Vec3::new(0.5, 58., 0.5),
                    block_shape_type: BlockShapeType::Outline,
                    fluid_pick_type,
                },
            );
            hit.block_pos.y
        };
        assert_eq!(hit(0, FluidPickType::None), 60);
        assert_eq!(hit(0, FluidPickType::SourceOnly), 62);
        assert_eq!(hit(8, FluidPickType::SourceOnly), 60);
        // Building replaces it, as `canBeReplaced` says.
        let replaceable =
            |s: BlockState| super::super::modded::with_state(s.id(), |s| s.fact.replaceable);
        assert_eq!(replaceable(pool.honey(0)), Some(true));
        assert!(!crate::util::block_model::is_solid(pool.honey(0)));
    }

    #[test]
    fn a_type_s_name_decides_what_a_fluid_is() {
        let mut kinds = Kinds::default();
        let ty = |source: &str, name: &str| {
            Type::parse(source, &serde_json::json!({"source": source, "type": name}))
        };
        assert_eq!(
            kinds.add("m:brine", ty("m:brine", "minecraft:water")),
            FluidKind::Water
        );
        let oil = kinds.add("m:oil", ty("m:oil", "m:oily"));
        assert_eq!(kinds.add("m:flowing_oil", ty("m:oil", "m:oily")), oil);
        // Another fluid of the same type: its own flow, one height.
        let tar = kinds.add("m:tar", ty("m:tar", "m:oily"));
        assert_ne!(tar, oil);
        assert_eq!(
            kinds.modded[0].physics.type_id,
            kinds.modded[1].physics.type_id
        );
    }

    #[test]
    fn a_fog_takes_the_sprites_colour_and_tint() {
        let mut image = image::RgbaImage::from_pixel(2, 1, image::Rgba([200, 100, 0, 255]));
        image.put_pixel(1, 0, image::Rgba([0, 0, 255, 0]));
        assert_eq!(average(&image), Some([200, 100, 0]));
        assert_eq!(tinted([200, 100, 0], 0xFF_80FF), Argb(0xFFC8_3200));
        assert_eq!(average(&image::RgbaImage::new(1, 1)), None);
    }
}
