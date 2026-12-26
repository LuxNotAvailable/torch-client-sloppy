//! Vanilla water and lava by `LiquidBlock` level, against 26.3's Java.

use std::sync::Arc;

use azalea_block::{
    BlockState,
    block_state::BlockStateIntegerRepr,
    blocks,
    fluid_state::{FluidKind, FluidState},
    properties::{LavaLevel, WaterLevel},
};
use azalea_core::{
    entity_id::MinecraftEntityId,
    position::{BlockPos, ChunkPos, Vec3},
    registry_holder::RegistryHolder,
    tick::GameTick,
};
use azalea_entity::{
    ActiveEffects, EntityBundle, EntityPlugin, FluidOnEyes, HasClientLoaded, Jumping, LocalEntity,
    Physics, Position,
    metadata::{AbstractLiving, Sprinting, Swimming},
};
use azalea_physics::{
    PhysicsPlugin,
    client_movement::ClientMovementState,
    clip::{BlockShapeType, ClipContext, FluidPickType, clip},
    fluids::is_eye_in_fluid,
};
use azalea_registry::builtin::EntityKind;
use azalea_world::{Chunk, PartialWorld, World, WorldName, Worlds};
use bevy_app::App;
use bevy_ecs::entity::Entity;
use parking_lot::RwLock;
use uuid::Uuid;

fn water(level: u8) -> BlockState {
    blocks::Water {
        level: WaterLevel::from(level as BlockStateIntegerRepr),
    }
    .into()
}

fn lava(level: u8) -> BlockState {
    blocks::Lava {
        level: LavaLevel::from(level as BlockStateIntegerRepr),
    }
    .into()
}

#[test]
fn levels_read_as_liquid_block_s_state_cache() {
    for (kind, block) in [
        (FluidKind::Water, water as fn(u8) -> BlockState),
        (FluidKind::Lava, lava),
    ] {
        for (level, amount, falling) in [
            (0, 8, false),
            (1, 7, false),
            (7, 1, false),
            (8, 8, true),
            (15, 8, true),
        ] {
            let fluid = FluidState::from(block(level));
            assert_eq!(
                (fluid.kind, fluid.amount, fluid.falling),
                (kind, amount, falling),
                "level {level}"
            );
            assert_eq!(fluid.height(), f32::from(amount) / 9.);
            // `createLegacyBlock`: every falling level is 8.
            assert_eq!(
                BlockState::from(fluid),
                block(level.min(8)),
                "level {level}"
            );
        }
    }
}

#[test]
fn a_waterlogged_block_leaves_a_source() {
    let sign = BlockState::from(blocks::OakSign {
        rotation: azalea_block::properties::Rotation::_0,
        waterlogged: true,
    });
    assert_eq!(BlockState::from(FluidState::from(sign)), water(0));
}

/// A player in a one-block shaft from y 60 to 80 with stone walls.
struct Shaft {
    app: App,
    player: Entity,
    /// `Worlds` and the world hold these weakly.
    world: Arc<RwLock<World>>,
    _chunks: PartialWorld,
}

impl Shaft {
    fn new(fluid: BlockState, y: f64) -> Shaft {
        let mut app = App::new();
        app.add_plugins((PhysicsPlugin, EntityPlugin))
            .init_resource::<Worlds>();
        let name = WorldName::new("minecraft:overworld");
        let world = app.world_mut().resource_mut::<Worlds>().get_or_insert(
            name.clone(),
            384,
            -64,
            &RegistryHolder::default(),
        );
        let mut chunks = PartialWorld::default();
        chunks.chunks.set(
            &ChunkPos { x: 0, z: 0 },
            Some(Chunk::default()),
            &mut world.write().chunks,
        );
        for x in 1..=3 {
            for z in 1..=3 {
                for y in 60..80 {
                    let inside = x == 2 && z == 2;
                    let state = if inside {
                        fluid
                    } else {
                        blocks::Stone {}.into()
                    };
                    let at = BlockPos::new(x, y, z);
                    world.write().chunks.set_block_state(at, state);
                }
            }
        }
        let player = app
            .world_mut()
            .spawn((
                EntityBundle::new(
                    Uuid::nil(),
                    Vec3::new(2.5, y, 2.5),
                    EntityKind::Player,
                    name,
                ),
                MinecraftEntityId(0),
                LocalEntity,
                HasClientLoaded,
            ))
            .insert((
                Sprinting(false),
                Swimming(false),
                AbstractLiving,
                ActiveEffects::default(),
                ClientMovementState::default(),
            ))
            .id();
        app.update();
        Shaft {
            app,
            player,
            world,
            _chunks: chunks,
        }
    }

    fn jump(&mut self) {
        let mut player = self.app.world_mut().entity_mut(self.player);
        player.insert(Jumping(true));
    }

    fn tick(&mut self) -> f64 {
        self.app.world_mut().run_schedule(GameTick);
        self.app.update();
        self.app.world().get::<Position>(self.player).unwrap().y
    }

    fn physics(&self) -> &Physics {
        self.app.world().get(self.player).unwrap()
    }
}

fn close(got: f64, want: f64, what: &str) {
    assert!((got - want).abs() < 1e-6, "{what}: {got}, Java {want}");
}

/// The mean flow down a shaft: straight down in each cell for the walls
/// (`getFlow`'s -6), scaled where the height so far is under 0.4 (1.21.1's
/// `updateFluidHeightAndDoFluidPushing`).
fn pull(y: f64) -> f64 {
    let bottom = y + 0.001;
    let cells = bottom.floor() as i32..(y + 1.8 - 0.001).ceil() as i32;
    let flows = cells.map(|cell| {
        let height = f64::from(cell + 1) - bottom;
        if height < 0.4 { height } else { 1. }
    });
    let flows: Vec<f64> = flows.collect();
    flows.iter().sum::<f64>() / flows.len() as f64
}

#[test]
fn falling_water_pulls_down_and_can_be_swum_up() {
    for jumping in [false, true] {
        let mut shaft = Shaft::new(water(8), 70.);
        if jumping {
            shaft.jump();
        }
        let (mut y, mut v) = (70., 0.);
        for tick in 0..15 {
            v -= 0.014 * pull(y);
            // `aiStep` drops a crawl before the jump.
            if v.abs() < 0.003 {
                v = 0.;
            }
            if jumping {
                v += f64::from(0.04f32);
            }
            y += v;
            // `travelInWater`, then `getFluidFallingAdjustedMovement`.
            v = v * f64::from(0.8f32) - 0.08 / 16.;
            close(shaft.tick(), y, &format!("jumping {jumping}, tick {tick}"));
        }
        assert_eq!(y > 70., jumping);
        assert!(shaft.physics().is_in_water());
    }
}

#[test]
fn falling_lava_is_as_high_as_it_stands() {
    let mut shaft = Shaft::new(lava(8), 70.);
    let (mut y, mut v) = (70., 0.);
    for tick in 0..10 {
        let start = y;
        // 0.0023 down is raised to the least push.
        v -= 0.0045000000000000005;
        y += v;
        // `travelInLava`, deeper than 0.4.
        v = v * 0.5 - 0.08 / 4.;
        close(shaft.tick(), y, &format!("tick {tick}"));
        // The box's top cell is full: more lava is above it.
        let top = (start + 1.8 - 0.001).ceil();
        close(
            shaft.physics().lava_fluid_height,
            top - start - 0.001,
            &format!("height at tick {tick}"),
        );
    }
}

#[test]
fn eyes_and_rays_see_falling_water() {
    let mut shaft = Shaft::new(water(8), 70.35);
    shaft.tick();
    let world = shaft.app.world();
    let eyes = world.get::<FluidOnEyes>(shaft.player).unwrap();
    assert_eq!(**eyes, FluidKind::Water);
    let level = shaft.world.read();
    let at = Position::new(Vec3::new(2.5, 70., 2.5));
    assert!(is_eye_in_fluid(FluidKind::Water, 71.95, at, &level));
    // The top cell has air above: 8/9 high.
    assert!(is_eye_in_fluid(FluidKind::Water, 79.85, at, &level));
    assert!(!is_eye_in_fluid(FluidKind::Water, 79.95, at, &level));
    let hits = |fluid_pick_type| {
        let hit = clip(
            &level.chunks,
            ClipContext {
                from: Vec3::new(2.5, 82., 2.5),
                to: Vec3::new(2.5, 75., 2.5),
                block_shape_type: BlockShapeType::Outline,
                fluid_pick_type,
            },
        );
        !hit.miss
    };
    // A bucket takes only sources.
    assert!(!hits(FluidPickType::SourceOnly));
    assert!(hits(FluidPickType::Any));
}
