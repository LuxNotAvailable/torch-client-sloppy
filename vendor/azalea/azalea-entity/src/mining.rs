use azalea_block::{BlockBehavior, BlockState, BlockTrait, fluid_state::FluidKind};
use azalea_inventory::{ItemStack, components::Tool};
use azalea_registry::{
    HolderSet,
    builtin::{BlockKind, MobEffect},
    identifier::Identifier,
};

use crate::{ActiveEffects, Attributes, FluidOnEyes, Physics};

pub fn get_mine_progress(
    block: &dyn BlockTrait,
    held_item: &ItemStack,
    fluid_on_eyes: &FluidOnEyes,
    physics: &Physics,
    attributes: &Attributes,
    active_effects: &ActiveEffects,
    has_aqua_affinity: bool,
) -> f32 {
    let block_behavior: BlockBehavior = block.behavior();

    let destroy_time = block_behavior.destroy_time;
    if destroy_time == -1. {
        return 0.;
    }
    let divisor = if has_correct_tool_for_drops(block, held_item) {
        30
    } else {
        100
    };

    let base_destroy_speed = destroy_speed(
        block.as_block_kind(),
        held_item,
        fluid_on_eyes,
        physics,
        attributes,
        active_effects,
        has_aqua_affinity,
    );
    (base_destroy_speed / destroy_time) / (divisor as f32)
}

/// A modded state's mining facts, which azalea's tables lack: the client
/// answers from its packages and the server's block tags.
pub struct ModdedDig {
    /// Its destroy time and whether it needs the correct tool for drops.
    pub block: fn(BlockState) -> Option<(f32, bool)>,
    /// Whether a tool rule's block set holds the state.
    pub rule_has: fn(BlockState, &HolderSet<BlockKind, Identifier>) -> bool,
}

pub static MODDED_DIG: std::sync::OnceLock<ModdedDig> = std::sync::OnceLock::new();

/// [`get_mine_progress`] for a state, a modded one through [`MODDED_DIG`]
/// (vanilla 1.21.1 `getDestroyProgress`).
pub fn get_mine_progress_of(
    state: BlockState,
    held_item: &ItemStack,
    fluid_on_eyes: &FluidOnEyes,
    physics: &Physics,
    attributes: &Attributes,
    active_effects: &ActiveEffects,
    has_aqua_affinity: bool,
) -> f32 {
    let modded = (!state.is_vanilla())
        .then(|| MODDED_DIG.get())
        .flatten()
        .and_then(|hooks| Some((hooks, (hooks.block)(state)?)));
    let Some((hooks, (destroy_time, requires_tool))) = modded else {
        let block = Box::<dyn BlockTrait>::from(state);
        return get_mine_progress(
            block.as_ref(),
            held_item,
            fluid_on_eyes,
            physics,
            attributes,
            active_effects,
            has_aqua_affinity,
        );
    };
    if destroy_time == -1. {
        return 0.;
    }
    let tool = held_item.get_component::<Tool>();
    let rules = tool.as_ref().map_or(&[][..], |t| t.rules.as_slice());
    let has =
        |rule: &&azalea_inventory::components::ToolRule| (hooks.rule_has)(state, &rule.blocks);
    let correct = !requires_tool
        || rules
            .iter()
            .filter(|r| r.correct_for_drops.is_some())
            .find(has)
            .and_then(|r| r.correct_for_drops)
            .unwrap_or(false);
    let base = match &tool {
        None => 1.,
        Some(t) => rules
            .iter()
            .filter(|r| r.speed.is_some())
            .find(has)
            .and_then(|r| r.speed)
            .unwrap_or(t.default_mining_speed),
    };
    let speed = modified_speed(
        base,
        fluid_on_eyes,
        physics,
        attributes,
        active_effects,
        has_aqua_affinity,
    );
    speed / destroy_time / if correct { 30. } else { 100. }
}

pub fn has_correct_tool_for_drops(block: &dyn BlockTrait, item: &ItemStack) -> bool {
    if !block.behavior().requires_correct_tool_for_drops {
        return true;
    }
    let Some(tool) = item.get_component::<Tool>() else {
        return false;
    };
    let registry_block = block.as_block_kind();
    for rule in &tool.rules {
        if let Some(correct) = rule.correct_for_drops
            && rule.blocks.contains(registry_block)
        {
            return correct;
        }
    }

    false
}

fn destroy_speed(
    block: BlockKind,
    tool: &ItemStack,
    fluid_on_eyes: &FluidOnEyes,
    physics: &Physics,
    attributes: &Attributes,
    active_effects: &ActiveEffects,
    has_aqua_affinity: bool,
) -> f32 {
    modified_speed(
        base_destroy_speed(block, tool),
        fluid_on_eyes,
        physics,
        attributes,
        active_effects,
        has_aqua_affinity,
    )
}

/// The player's effects, attributes, water and footing on a tool's speed.
fn modified_speed(
    mut speed: f32,
    fluid_on_eyes: &FluidOnEyes,
    physics: &Physics,
    attributes: &Attributes,
    active_effects: &ActiveEffects,
    has_aqua_affinity: bool,
) -> f32 {
    if speed > 1. {
        speed += attributes.mining_efficiency.calculate() as f32;
    }

    if let Some(dig_speed_amplifier) = active_effects.get_dig_speed_amplifier() {
        speed *= 1. + (dig_speed_amplifier + 1) as f32 * 0.2;
    }

    if let Some(dig_slowdown) = active_effects.get_level(MobEffect::MiningFatigue) {
        let multiplier = match dig_slowdown {
            0 => 0.3,
            1 => 0.09,
            2 => 0.0027,
            _ => 8.1E-4,
        };
        speed *= multiplier;
    }

    speed *= attributes.block_break_speed.calculate() as f32;

    if **fluid_on_eyes == FluidKind::Water && !has_aqua_affinity {
        speed /= 5.;
    }

    if !physics.on_ground {
        speed /= 5.;
    }

    speed
}

fn base_destroy_speed(block: BlockKind, item: &ItemStack) -> f32 {
    let tool = item.get_component::<Tool>();
    let Some(tool) = tool else { return 1. };
    for rule in &tool.rules {
        if let Some(speed) = rule.speed
            && rule.blocks.contains(block)
        {
            return speed;
        }
    }
    tool.default_mining_speed
}
