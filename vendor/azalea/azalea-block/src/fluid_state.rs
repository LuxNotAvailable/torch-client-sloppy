use azalea_registry::builtin::BlockKind;

use crate::block_state::{BlockState, BlockStateIntegerRepr};

#[derive(Clone, Debug)]
pub struct FluidState {
    pub kind: FluidKind,
    pub amount: u8,

    pub falling: bool,
}
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum FluidKind {
    #[default]
    Empty,
    Water,
    Lava,
    /// A mod's fluid, by the client's id for its source fluid
    /// ([`MODDED_FLUIDS`]).
    Modded(u16),
}

/// What NeoForge's `FluidType` says about moving in a mod's fluid.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModdedFluid {
    /// Its `FluidType`: heights and flow add up by type, not by fluid.
    pub type_id: u16,
    pub motion_scale: f64,
    pub can_push: bool,
    pub can_swim: bool,
    pub can_extinguish: bool,
    pub fall_distance_modifier: f32,
}

/// The client's answers about modded fluids, from its packages.
pub struct ModdedFluids {
    /// The fluid a modded state holds, a waterlogged one's water included.
    pub state: fn(BlockState) -> FluidState,
    /// By [`FluidKind::Modded`]'s id.
    pub facts: fn(u16) -> Option<ModdedFluid>,
}

pub static MODDED_FLUIDS: std::sync::OnceLock<ModdedFluids> = std::sync::OnceLock::new();

impl FluidKind {
    pub fn modded(self) -> Option<ModdedFluid> {
        match self {
            Self::Modded(id) => (MODDED_FLUIDS.get()?.facts)(id),
            _ => None,
        }
    }
}

impl FluidState {
    pub fn new_source_block(kind: FluidKind, falling: bool) -> Self {
        Self {
            kind,
            amount: 8,
            falling,
        }
    }

    /// `LiquidBlock.stateCache`: 0 is the source, 1 to 7 flow, 8 and up fall.
    fn from_block_level(kind: FluidKind, level: u8) -> Self {
        let falling = level >= 8;
        Self {
            kind,
            amount: if falling { 8 } else { 8 - level },
            falling,
        }
    }

    /// `FlowingFluid.getLegacyLevel`: the fluid block's `level`.
    fn block_level(&self) -> BlockStateIntegerRepr {
        let level = to_or_from_legacy_fluid_level(self.amount) + if self.falling { 8 } else { 0 };
        level as BlockStateIntegerRepr
    }

    pub fn height(&self) -> f32 {
        self.amount as f32 / 9.
    }
    pub fn is_empty(&self) -> bool {
        self.amount == 0
    }

    pub fn affects_flow(&self, other: &FluidState) -> bool {
        other.amount == 0 || self.is_same_kind(other)
    }

    pub fn is_same_kind(&self, other: &FluidState) -> bool {
        (other.kind == self.kind) || (self.amount == 0 && other.amount == 0)
    }
}

impl Default for FluidState {
    fn default() -> Self {
        Self {
            kind: FluidKind::Empty,
            amount: 0,
            falling: false,
        }
    }
}

impl From<BlockState> for FluidState {
    fn from(state: BlockState) -> Self {
        if !state.is_vanilla() {
            return MODDED_FLUIDS
                .get()
                .map(|m| (m.state)(state))
                .unwrap_or_default();
        }

        if state
            .property::<crate::properties::Waterlogged>()
            .unwrap_or_default()
        {
            return Self {
                kind: FluidKind::Water,
                amount: 8,
                falling: false,
            };
        }

        let registry_block = BlockKind::from(state);
        match registry_block {
            BlockKind::Water => {
                let level = state
                    .property::<crate::properties::WaterLevel>()
                    .expect("water block should always have WaterLevel");
                return Self::from_block_level(FluidKind::Water, level as u8);
            }
            BlockKind::Lava => {
                let level = state
                    .property::<crate::properties::LavaLevel>()
                    .expect("lava block should always have LavaLevel");
                return Self::from_block_level(FluidKind::Lava, level as u8);
            }
            BlockKind::BubbleColumn
            | BlockKind::Seagrass
            | BlockKind::TallSeagrass
            | BlockKind::Kelp
            | BlockKind::KelpPlant => {
                return Self::new_source_block(FluidKind::Water, false);
            }
            _ => {}
        }

        Self::default()
    }
}

pub fn to_or_from_legacy_fluid_level(level: u8) -> u8 {
    8_u8.saturating_sub(level)
}

impl From<FluidState> for BlockState {
    fn from(state: FluidState) -> Self {
        match state.kind {
            // A mod's fluid block isn't known here; the server sends it.
            FluidKind::Empty | FluidKind::Modded(_) => BlockState::AIR,
            FluidKind::Water => BlockState::from(crate::blocks::Water {
                level: crate::properties::WaterLevel::from(state.block_level()),
            }),
            FluidKind::Lava => BlockState::from(crate::blocks::Lava {
                level: crate::properties::LavaLevel::from(state.block_level()),
            }),
        }
    }
}
