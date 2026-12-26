//! Converted mods' items (`items.json` in `.torchmod` packages): how each
//! is used. A server sends a stack's changes to its item's defaults, never
//! the defaults, and a modded item's are in no table the client has: its
//! use animation, ticks in use, food and default components (tool,
//! attributes, rarity, glint; azalea reads them through
//! `MODDED_DEFAULTS`) come from here instead, and its armour's equipment
//! asset.

use std::collections::HashMap;
use std::sync::Arc;

use azalea_inventory::components as comp;
use azalea_inventory::{DataComponentPatch, ItemStack, ItemStackData};
use azalea_registry::builtin::{BlockKind, ItemKind};
use azalea_registry::identifier::Identifier;
use parking_lot::RwLock;
use serde_json::Value;

use crate::generated_items::Rarity;

/// How an item is used (Java's `UseAnim`), as far as the client cares.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Use {
    Eat,
    Drink,
    Block,
    Bow,
    Spear,
    Crossbow,
    Spyglass,
    TootHorn,
    Brush,
}

impl Use {
    fn parse(s: &str) -> Option<Use> {
        Some(match s {
            "eat" => Use::Eat,
            "drink" => Use::Drink,
            "block" => Use::Block,
            "bow" => Use::Bow,
            "spear" => Use::Spear,
            "crossbow" => Use::Crossbow,
            "spyglass" => Use::Spyglass,
            "toot_horn" => Use::TootHorn,
            "brush" => Use::Brush,
            _ => return None,
        })
    }
}

/// One modded item's use.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemUse {
    pub animation: Option<Use>,
    /// Ticks in use before it finishes; 0 for an item with no use.
    pub ticks: i32,
    /// `Some(can_always_eat)` for food.
    pub food: Option<bool>,
    /// Its default `max_damage` (0: not damageable) and stack size.
    pub max_damage: u32,
    pub max_stack: u32,
    pub rarity: Rarity,
}

/// What an item has beyond [`ItemUse`]: its dumped default components
/// (1.21.1 codec JSON) and its armour's equipment asset (`ns:name`).
struct Extra {
    components: Value,
    equipment: Option<&'static str>,
}

static ITEMS: RwLock<Option<HashMap<String, ItemUse>>> = RwLock::new(None);
static EXTRAS: RwLock<Option<HashMap<String, Extra>>> = RwLock::new(None);
/// Built patches by item id; tool rules name the server's tags, so a new
/// server's tags clear it ([`forget_defaults`]).
static DEFAULTS: RwLock<Option<HashMap<String, Option<Arc<DataComponentPatch>>>>> =
    RwLock::new(None);

/// The packages' `items.json` files, as `(package, text)`. An item two
/// packages both have keeps the first.
pub fn load_packages(packages: &[(String, String)]) {
    let _ = azalea_inventory::MODDED_DEFAULTS.set(defaults_by_raw);
    let _ = azalea::entity::mining::MODDED_DIG.set(azalea::entity::mining::ModdedDig {
        block: dig_block,
        rule_has,
    });
    let mut out = HashMap::new();
    let mut extras = HashMap::new();
    for (package, text) in packages {
        let Ok(Value::Array(items)) = serde_json::from_str::<Value>(text) else {
            crate::log_warn!("mods", "{package}: its items.json doesn't read");
            continue;
        };
        for item in &items {
            let Some(name) = item["name"].as_str() else {
                continue;
            };
            let food = item
                .get("food")
                .map(|f| f["can_always_eat"].as_bool().unwrap_or(false));
            let entry = ItemUse {
                animation: item["use_animation"].as_str().and_then(Use::parse),
                // Clamped, never cast: vanilla's bounds (`max_stack_size` 1..=99).
                ticks: item["use_ticks"]
                    .as_i64()
                    .unwrap_or(0)
                    .clamp(0, i64::from(i32::MAX)) as i32,
                food,
                max_damage: item["max_damage"]
                    .as_u64()
                    .unwrap_or(0)
                    .min(i32::MAX as u64) as u32,
                max_stack: item["max_stack"].as_u64().unwrap_or(64).clamp(1, 99) as u32,
                rarity: rarity(&item["components"]["minecraft:rarity"]),
            };
            if out.contains_key(name) {
                continue;
            }
            out.insert(name.to_owned(), entry);
            // Leaked: drawn every frame by id, and packages load once a session.
            let equipment = item["armor"]["asset"]
                .as_str()
                .map(|a| &*Box::leak(a.to_owned().into_boxed_str()));
            if item["components"].is_object() || equipment.is_some() {
                let components = item["components"].clone();
                extras.insert(
                    name.to_owned(),
                    Extra {
                        components,
                        equipment,
                    },
                );
            }
        }
    }
    *ITEMS.write() = Some(out);
    *EXTRAS.write() = Some(extras);
    forget_defaults();
}

/// Drops built default patches: the server's tags changed (a new server).
pub fn forget_defaults() {
    *DEFAULTS.write() = None;
}

fn rarity(v: &Value) -> Rarity {
    match v.as_str() {
        Some("uncommon") => Rarity::Uncommon,
        Some("rare") => Rarity::Rare,
        Some("epic") => Rarity::Epic,
        _ => Rarity::Common,
    }
}

/// A modded item's rarity, by id.
pub fn item_rarity(id: &str) -> Option<Rarity> {
    get(id).map(|u| u.rarity)
}

/// The equipment asset a modded armour piece is drawn with (`ns:name`).
pub fn equipment(id: &str) -> Option<&'static str> {
    EXTRAS.read().as_ref()?.get(id)?.equipment
}

/// `MODDED_DEFAULTS`: a server's raw item id to its item's default patch.
fn defaults_by_raw(raw: u32) -> Option<Arc<DataComponentPatch>> {
    defaults(crate::protocol::modded_item(raw)?)
}

/// A modded item's default components, built once per server.
pub fn defaults(id: &str) -> Option<Arc<DataComponentPatch>> {
    if let Some(built) = DEFAULTS.read().as_ref().and_then(|d| d.get(id)) {
        return built.clone();
    }
    let built = {
        let extras = EXTRAS.read();
        let use_ = get(id);
        use_.map(|u| {
            let none = Value::Null;
            let c = extras
                .as_ref()
                .and_then(|e| e.get(id))
                .map_or(&none, |e| &e.components);
            Arc::new(patch(c, &u))
        })
    };
    DEFAULTS
        .write()
        .get_or_insert_with(HashMap::new)
        .insert(id.to_owned(), built.clone());
    built
}

/// The components the client reads, from the dump's 1.21.1 codec JSON.
/// Stack size and rarity always: the stand-in's (barrier: epic) mustn't show.
fn patch(c: &Value, u: &ItemUse) -> DataComponentPatch {
    let mut stack = ItemStack::Present(ItemStackData::new(ItemKind::Barrier, 1))
        .with_component(comp::MaxStackSize {
            count: u.max_stack as i32,
        })
        .with_component(match u.rarity {
            Rarity::Common => comp::Rarity::Common,
            Rarity::Uncommon => comp::Rarity::Uncommon,
            Rarity::Rare => comp::Rarity::Rare,
            Rarity::Epic => comp::Rarity::Epic,
        });
    if u.max_damage > 0 {
        stack = stack.with_component(comp::MaxDamage {
            amount: u.max_damage as i32,
        });
    }
    if let Some(glint) = c["minecraft:enchantment_glint_override"].as_bool() {
        stack = stack.with_component(comp::EnchantmentGlintOverride { show_glint: glint });
    }
    if let Some(food) = c["minecraft:food"].as_object() {
        stack = stack.with_component(comp::Food {
            nutrition: food.get("nutrition").and_then(Value::as_i64).unwrap_or(0) as i32,
            saturation: food.get("saturation").and_then(Value::as_f64).unwrap_or(0.) as f32,
            can_always_eat: food
                .get("can_always_eat")
                .and_then(Value::as_bool)
                .unwrap_or(false),
        });
    }
    if let Some(tool) = c.get("minecraft:tool").and_then(tool) {
        stack = stack.with_component(tool);
    }
    if let Some(modifiers) = c.get("minecraft:attribute_modifiers").and_then(modifiers) {
        stack = stack.with_component(modifiers);
    }
    match stack {
        ItemStack::Present(data) => data.component_patch,
        ItemStack::Empty => DataComponentPatch::default(),
    }
}

/// 1.21.1's `tool`: rules name blocks, a list or a tag (`#ns:path`).
fn tool(v: &Value) -> Option<comp::Tool> {
    let rules = v["rules"]
        .as_array()?
        .iter()
        .map(|rule| comp::ToolRule {
            blocks: blocks(&rule["blocks"]),
            speed: rule["speed"].as_f64().map(|s| s as f32),
            correct_for_drops: rule["correct_for_drops"].as_bool(),
        })
        .collect();
    Some(comp::Tool {
        rules,
        default_mining_speed: v["default_mining_speed"].as_f64().unwrap_or(1.) as f32,
        damage_per_block: v["damage_per_block"].as_i64().unwrap_or(1) as i32,
        ..comp::Tool::new()
    })
}

/// A rule's blocks (ids, or a `#tag` resolved through the server's tags)
/// as a named set listing them all by id, modded ones too, which azalea's
/// `BlockKind` can't hold ([`rule_has`] reads them).
fn blocks(v: &Value) -> azalea_registry::HolderSet<BlockKind, Identifier> {
    use azalea_registry::Registry;
    let one = |id: &str| -> Vec<Identifier> {
        match id.strip_prefix('#') {
            Some(tag) => {
                let tag = tag.trim_start_matches("minecraft:");
                let vanilla = crate::blocks::tags::members(tag)
                    .into_iter()
                    .filter_map(BlockKind::from_u32)
                    .map(Identifier::from);
                let modded = crate::blocks::tags::modded_members(tag);
                vanilla
                    .chain(modded.iter().map(|n| Identifier::new(n)))
                    .collect()
            }
            None => vec![Identifier::new(id)],
        }
    };
    let contents = match v {
        Value::String(id) => one(id),
        Value::Array(ids) => ids.iter().filter_map(Value::as_str).flat_map(one).collect(),
        _ => Vec::new(),
    };
    let key = Identifier::new(
        v.as_str()
            .map_or("torch:list", |t| t.trim_start_matches('#')),
    );
    azalea_registry::HolderSet::Named { key, contents }
}

/// `MODDED_DIG`: a modded state's destroy time and needs-tool, from its package.
fn dig_block(state: azalea::block::BlockState) -> Option<(f32, bool)> {
    crate::blocks::modded::with_state(state.id(), |s| (s.fact.destroy_time, s.fact.needs_tool))
}

/// Vanilla tools' rules come as plain lists of azalea's tags: these, which
/// [`rule_has`] matches back to the server's tag by name.
fn vanilla_tag_of(list: &[BlockKind]) -> Option<&'static str> {
    use azalea_registry::tags::blocks as t;
    let tags: [(&str, &[BlockKind]); 16] = [
        ("mineable/pickaxe", &t::MINEABLE_PICKAXE),
        ("mineable/axe", &t::MINEABLE_AXE),
        ("mineable/shovel", &t::MINEABLE_SHOVEL),
        ("mineable/hoe", &t::MINEABLE_HOE),
        ("incorrect_for_wooden_tool", &t::INCORRECT_FOR_WOODEN_TOOL),
        ("incorrect_for_stone_tool", &t::INCORRECT_FOR_STONE_TOOL),
        ("incorrect_for_iron_tool", &t::INCORRECT_FOR_IRON_TOOL),
        ("incorrect_for_gold_tool", &t::INCORRECT_FOR_GOLD_TOOL),
        ("incorrect_for_diamond_tool", &t::INCORRECT_FOR_DIAMOND_TOOL),
        (
            "incorrect_for_netherite_tool",
            &t::INCORRECT_FOR_NETHERITE_TOOL,
        ),
        ("incorrect_for_copper_tool", &t::INCORRECT_FOR_COPPER_TOOL),
        ("sword_efficient", &t::SWORD_EFFICIENT),
        ("sword_instantly_mines", &t::SWORD_INSTANTLY_MINES),
        (
            "shears_extreme_breaking_speed",
            &t::SHEARS_EXTREME_BREAKING_SPEED,
        ),
        (
            "shears_major_breaking_speed",
            &t::SHEARS_MAJOR_BREAKING_SPEED,
        ),
        (
            "shears_minor_breaking_speed",
            &t::SHEARS_MINOR_BREAKING_SPEED,
        ),
    ];
    tags.iter()
        .find(|(_, tag)| *tag == list)
        .map(|(name, _)| *name)
}

/// `MODDED_DIG`: whether a tool rule's blocks hold a modded state: by id in
/// a listed set, else by its tag in the server's tags.
fn rule_has(
    state: azalea::block::BlockState,
    set: &azalea_registry::HolderSet<BlockKind, Identifier>,
) -> bool {
    use azalea_registry::HolderSet;
    let Some(name) = crate::blocks::modded::with_state(state.id(), |s| s.name) else {
        return false;
    };
    match set {
        HolderSet::Named { contents, .. } if !contents.is_empty() => {
            let id = Identifier::new(name);
            contents.contains(&id)
        }
        // A tag as the server sent it, unresolved.
        HolderSet::Named { key, .. } => {
            let key = key.to_string();
            crate::blocks::tags::has_modded(name, key.trim_start_matches("minecraft:"))
        }
        HolderSet::Direct { contents } => {
            vanilla_tag_of(contents).is_some_and(|tag| crate::blocks::tags::has_modded(name, tag))
        }
    }
}

/// 1.21.1's `attribute_modifiers` (a list, or `{modifiers, show_in_tooltip}`);
/// its `generic.`/`player.` attribute names lose the prefix 1.21.2 dropped.
fn modifiers(v: &Value) -> Option<comp::AttributeModifiers> {
    let (list, shown) = match v {
        Value::Array(list) => (list, true),
        _ => (
            v["modifiers"].as_array()?,
            v["show_in_tooltip"].as_bool().unwrap_or(true),
        ),
    };
    let modifiers = list
        .iter()
        .filter_map(|m| {
            let (ns, path) = m["type"].as_str()?.split_once(':')?;
            let path = path.split_once('.').map_or(path, |(_, rest)| rest);
            Some(comp::AttributeModifiersEntry {
                kind: format!("{ns}:{path}").parse().ok()?,
                modifier: comp::AttributeModifier {
                    id: Identifier::new(m["id"].as_str()?),
                    amount: m["amount"].as_f64()?,
                    operation: m["operation"].as_str()?.parse().ok()?,
                },
                slot: slot_group(m["slot"].as_str().unwrap_or("any")),
                display: if shown {
                    comp::AttributeModifierDisplay::Default
                } else {
                    comp::AttributeModifierDisplay::Hidden
                },
            })
        })
        .collect();
    Some(comp::AttributeModifiers { modifiers })
}

fn slot_group(name: &str) -> comp::EquipmentSlotGroup {
    use comp::EquipmentSlotGroup as G;
    match name {
        "mainhand" => G::Mainhand,
        "offhand" => G::Offhand,
        "hand" => G::Hand,
        "feet" => G::Feet,
        "legs" => G::Legs,
        "chest" => G::Chest,
        "head" => G::Head,
        "armor" => G::Armor,
        "body" => G::Body,
        _ => G::Any,
    }
}

/// A modded item's use, by its id (`farmersdelight:tomato`).
pub fn get(id: &str) -> Option<ItemUse> {
    ITEMS.read().as_ref()?.get(id).copied()
}

/// The use of a stack that's a modded item, by its server-synced name.
pub fn of_stack(stack: &azalea_inventory::ItemStack) -> Option<ItemUse> {
    let azalea_inventory::ItemStack::Present(data) = stack else {
        return None;
    };
    data.modded_kind?;
    get(super::stack_id(data))
}

/// A modded stack's default max damage, when it has one (the server only
/// sends it changed).
pub fn max_damage(data: &azalea_inventory::ItemStackData) -> Option<i32> {
    data.modded_kind?;
    let u = get(super::stack_id(data))?;
    (u.max_damage > 0).then_some(u.max_damage as i32)
}

/// A modded stack's default stack size.
pub fn max_stack(data: &azalea_inventory::ItemStackData) -> Option<i32> {
    data.modded_kind?;
    Some(get(super::stack_id(data))?.max_stack as i32)
}

/// The model key of a stack a plugin tints by its own components
/// (`modapi::stack_tints`): `item~rrggbb,rrggbb`. Drawn like a potion's key.
pub fn tints_key(item: &str, tints: &[u32]) -> String {
    let hex: Vec<String> = tints
        .iter()
        .map(|c| format!("{:06x}", c & 0xFF_FFFF))
        .collect();
    format!("{item}~{}", hex.join(","))
}

/// [`tints_key`] undone.
pub fn parse_tints_key(key: &str) -> Option<(&str, Vec<u32>)> {
    let (item, hex) = key.split_once('~')?;
    let tints = hex
        .split(',')
        .map(|h| {
            (h.len() == 6)
                .then(|| u32::from_str_radix(h, 16).ok())
                .flatten()
        })
        .collect::<Option<Vec<u32>>>()?;
    Some((item, tints))
}

/// A key's item, a [`tints_key`]'s or any other's as it is.
pub fn tints_key_item(key: &str) -> &str {
    parse_tints_key(key).map_or(key, |(item, _)| item)
}

// One package for every test: each load replaces the last, and tests run at once.
#[cfg(test)]
const PACKAGE: &str = r##"[{"name": "fd:tomato", "use_animation": "eat", "use_ticks": 32,
     "food": {"can_always_eat": false, "nutrition": 1}},
    {"name": "fd:cocoa", "use_animation": "drink", "use_ticks": 32},
    {"name": "fd:knife", "max_damage": 250, "max_stack": 1, "components": {
        "minecraft:rarity": "rare",
        "minecraft:enchantment_glint_override": true,
        "minecraft:tool": {"rules": [
            {"blocks": "#minecraft:incorrect_for_iron_tool", "correct_for_drops": false},
            {"blocks": "#fd:mineable/knife", "speed": 6.0, "correct_for_drops": true},
            {"blocks": ["minecraft:cobweb", "gizmos:ore"], "speed": 15.0}]},
        "minecraft:attribute_modifiers": {"modifiers": [
            {"type": "minecraft:generic.attack_damage", "id": "minecraft:base_attack_damage",
             "amount": 2.5, "operation": "add_value", "slot": "mainhand"},
            {"type": "minecraft:player.block_interaction_range", "id": "fd:reach",
             "amount": 0.5, "operation": "add_multiplied_base", "slot": "hand"},
            {"type": "othermod:mana", "id": "fd:mana", "amount": 1, "operation": "add_value"}],
         "show_in_tooltip": false}}},
    {"name": "fd:cap", "max_stack": 1, "armor": {"asset": "fd:steel"}},
    {"name": "fd:bad", "use_ticks": 9999999999, "max_damage": 9999999999,
     "max_stack": 4294967297}]"##;

#[cfg(test)]
/// Loads the tests' package (any module's tests may use it).
pub(crate) fn load_test_package() {
    load_packages(&[("fd.torchmod".into(), PACKAGE.into())]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tints_key_round_trips_and_leaves_other_keys_alone() {
        let key = tints_key("ex:pack", &[0xCC613A, 0xFF00_0000 | 0x622E1A]);
        assert_eq!(key, "ex:pack~cc613a,622e1a");
        assert_eq!(
            parse_tints_key(&key),
            Some(("ex:pack", vec![0xCC613A, 0x622E1A]))
        );
        assert_eq!(tints_key_item(&key), "ex:pack");
        for other in ["potion#ff0000", "ex:pack", "ex:pack~zz", "shield!x.1"] {
            assert!(parse_tints_key(other).is_none(), "{other}");
        }
    }

    #[test]
    fn a_package_s_foods_and_drinks_read() {
        load_test_package();
        let tomato = get("fd:tomato").unwrap();
        assert_eq!(
            (tomato.animation, tomato.ticks, tomato.food),
            (Some(Use::Eat), 32, Some(false))
        );
        assert_eq!(get("fd:cocoa").unwrap().animation, Some(Use::Drink));
        assert_eq!(get("fd:knife").unwrap().ticks, 0);
        assert_eq!(
            (
                get("fd:knife").unwrap().max_damage,
                get("fd:knife").unwrap().max_stack
            ),
            (250, 1)
        );
        assert_eq!(get("fd:tomato").unwrap().max_stack, 64);
        assert!(get("fd:nothing").is_none());
        // Hostile numbers clamp, never wrap.
        let bad = get("fd:bad").unwrap();
        assert_eq!((bad.ticks, bad.max_stack), (i32::MAX, 99));
        assert_eq!(bad.max_damage, i32::MAX as u32);
    }

    #[test]
    fn a_modded_tool_s_defaults_read_as_its_components() {
        use azalea::block::BlockState;
        use azalea_registry::Registry;
        let id = |b: BlockKind| b.to_u32() as i32;
        crate::blocks::tags::set([
            (
                "minecraft:incorrect_for_iron_tool".to_owned(),
                vec![id(BlockKind::Obsidian)],
            ),
            (
                "fd:mineable/knife".to_owned(),
                vec![id(BlockKind::HayBlock)],
            ),
        ]);
        load_test_package();
        let knife = defaults("fd:knife").unwrap();
        assert_eq!(knife.get::<comp::Rarity>(), Some(&comp::Rarity::Rare));
        assert_eq!(knife.get::<comp::MaxStackSize>().map(|m| m.count), Some(1));
        assert_eq!(knife.get::<comp::MaxDamage>().map(|m| m.amount), Some(250));
        assert!(
            knife
                .get::<comp::EnchantmentGlintOverride>()
                .unwrap()
                .show_glint
        );
        let tool = knife.get::<comp::Tool>().unwrap();
        assert!(tool.rules[1].blocks.contains(BlockKind::HayBlock));
        assert!(tool.rules[2].blocks.contains(BlockKind::Cobweb));
        assert_eq!(tool.default_mining_speed, 1.0);
        // Prefixes gone; an attribute this client lacks is dropped; hidden kept hidden.
        let modifiers = &knife.get::<comp::AttributeModifiers>().unwrap().modifiers;
        assert_eq!(modifiers.len(), 2);
        assert_eq!(
            modifiers[0].kind,
            azalea_registry::builtin::Attribute::AttackDamage
        );
        assert_eq!(
            modifiers[1].kind,
            azalea_registry::builtin::Attribute::BlockInteractionRange
        );
        assert_eq!(modifiers[1].slot, comp::EquipmentSlotGroup::Hand);
        assert_eq!(modifiers[0].display, comp::AttributeModifierDisplay::Hidden);
        // A plain modded item still isn't the barrier's epic.
        let cap = defaults("fd:cap").unwrap();
        assert_eq!(cap.get::<comp::Rarity>(), Some(&comp::Rarity::Common));
        assert!(cap.get::<comp::Tool>().is_none());
        assert_eq!(equipment("fd:cap"), Some("fd:steel"));
        assert_eq!(equipment("fd:knife"), None);
        assert_eq!(item_rarity("fd:knife"), Some(Rarity::Rare));

        // Mining as azalea predicts it, with the knife's defaults.
        let mut data = ItemStackData::new(ItemKind::Barrier, 1);
        data.component_patch = (*knife).clone();
        let knife = ItemStack::Present(data);
        let bare = ItemStack::Present(ItemStackData::new(ItemKind::Barrier, 1));
        let mut physics = azalea::entity::Physics::default();
        physics.set_on_ground(true);
        let progress = |block: BlockKind, item: &ItemStack| {
            let state = BlockState::from(block);
            let block: Box<dyn azalea::block::BlockTrait> = Box::from(state);
            azalea::entity::mining::get_mine_progress(
                &*block,
                item,
                &azalea::entity::FluidOnEyes::new(azalea::block::fluid_state::FluidKind::Empty),
                &physics,
                &azalea::entity::Attributes::new(azalea_registry::builtin::EntityKind::Player),
                &azalea::entity::ActiveEffects::default(),
                false,
            )
        };
        // Hay: destroy time 0.5, the knife's 6x speed, correct tool (/30).
        assert!((progress(BlockKind::HayBlock, &knife) - 6.0 / 0.5 / 30.0).abs() < 1e-6);
        assert!((progress(BlockKind::HayBlock, &bare) - 1.0 / 0.5 / 30.0).abs() < 1e-6);
        // Obsidian is iron-incorrect: no drops, so /100.
        let obsidian: Box<dyn azalea::block::BlockTrait> =
            Box::from(BlockState::from(BlockKind::Obsidian));
        assert!(!azalea::entity::mining::has_correct_tool_for_drops(
            &*obsidian, &knife
        ));
    }

    #[test]
    fn tools_dig_modded_blocks_by_the_server_s_tags() {
        use crate::blocks::modded::{Dump, Table, WireVanilla, install_for_test};
        use azalea::block::BlockState;
        use azalea_registry::Registry;
        // The block table is shared: hold the lock its own tests take.
        let _lock = crate::blocks::modded::tests::IDS_TEST
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let fact = |time: f32| {
            format!(
                r#"{{"collision": 1, "outline": 1, "light": 0, "light_block": 15, "occludes": true,
                   "solid_render": true, "render": "MODEL", "destroy_time": {time},
                   "needs_tool": true, "air": false, "offset": false}}"#
            )
        };
        let block = |name: &str, fact: u32| {
            format!(
                r#"{{"name": "{name}", "properties": [], "friction": 0.6, "speed_factor": 1.0,
                   "jump_factor": 1.0, "states": [[{fact}]]}}"#
            )
        };
        let dump = format!(
            r#"{{"format": 1, "shapes": [[], [[0, 0, 0, 1, 1, 1]]], "facts": [{}, {}],
                "blocks": [{}, {}]}}"#,
            fact(2.0),
            fact(3.0),
            block("gizmos:casing", 0),
            block("gizmos:ore", 1)
        );
        let dump = Dump::parse(&dump).unwrap();
        let wire: HashMap<u32, String> = [
            "minecraft:stone",
            "minecraft:log",
            "gizmos:casing",
            "gizmos:ore",
        ]
        .iter()
        .enumerate()
        .map(|(i, n)| (i as u32, (*n).to_owned()))
        .collect();
        // Far past the ids the block tests use.
        let first = BlockState::MAX_STATE as u32 + 3000;
        let vanilla = WireVanilla {
            blocks: 2,
            states: 3,
        };
        let shift = move |id: u32| Some(if id < 3 { id } else { id - 3 + first });
        install_for_test(Some(
            Table::build(&dump, &wire, vanilla, shift, first).unwrap(),
        ));
        let casing = BlockState::from_network(first);
        let ore = BlockState::from_network(first + 1);

        // The tag packet's ids past vanilla name modded blocks through the registry.
        let (casing_id, ore_id): (i32, i32) = (900_001, 900_002);
        let names: HashMap<u32, String> = [
            (casing_id as u32, "gizmos:casing".to_owned()),
            (ore_id as u32, "gizmos:ore".to_owned()),
        ]
        .into();
        let stone = BlockKind::Stone.to_u32() as i32;
        let tag = |name: &str, ids: &[i32]| (name.to_owned(), ids.to_vec());
        crate::blocks::tags::set_named(
            [
                tag("minecraft:mineable/pickaxe", &[stone, casing_id, ore_id]),
                // 1.21.1 lists `needs_diamond_tool` under the iron and lower tiers.
                tag("minecraft:incorrect_for_wooden_tool", &[ore_id]),
                tag("minecraft:incorrect_for_iron_tool", &[ore_id]),
                tag("fd:mineable/knife", &[casing_id]),
                tag("gizmos:mineable/wrench", &[casing_id]),
            ],
            &names,
        );
        assert!(crate::blocks::tags::has(casing, "mineable/pickaxe"));
        assert!(!crate::blocks::tags::has(casing, "incorrect_for_iron_tool"));
        load_test_package();

        let mut physics = azalea::entity::Physics::default();
        physics.set_on_ground(true);
        let progress = |state: BlockState, item: &ItemStack| {
            azalea::entity::mining::get_mine_progress_of(
                state,
                item,
                &azalea::entity::FluidOnEyes::new(azalea::block::fluid_state::FluidKind::Empty),
                &physics,
                &azalea::entity::Attributes::new(azalea_registry::builtin::EntityKind::Player),
                &azalea::entity::ActiveEffects::default(),
                false,
            )
        };
        let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-6, "{got} != {want}");
        let vanilla = |kind| ItemStack::Present(ItemStackData::new(kind, 1));
        let mut data = ItemStackData::new(ItemKind::Barrier, 1);
        data.component_patch = (*defaults("fd:knife").unwrap()).clone();
        let knife = ItemStack::Present(data);

        // Bare hand: speed 1, needs a tool, so /100.
        near(progress(casing, &vanilla(ItemKind::Air)), 1.0 / 2.0 / 100.0);
        // Vanilla pickaxes (azalea's own tag lists) by the server's tags.
        near(
            progress(casing, &vanilla(ItemKind::DiamondPickaxe)),
            8.0 / 2.0 / 30.0,
        );
        near(
            progress(ore, &vanilla(ItemKind::DiamondPickaxe)),
            8.0 / 3.0 / 30.0,
        );
        near(
            progress(ore, &vanilla(ItemKind::WoodenPickaxe)),
            2.0 / 3.0 / 100.0,
        );
        // A modded tool: its mod's own tag, an incorrect tier, a listed id.
        near(progress(casing, &knife), 6.0 / 2.0 / 30.0);
        near(progress(ore, &knife), 15.0 / 3.0 / 100.0);
        // A tool rule the server sent naming a tag (no members listed).
        let wrench = vanilla(ItemKind::Stick).with_component(comp::Tool {
            rules: vec![comp::ToolRule {
                blocks: azalea_registry::HolderSet::Named {
                    key: Identifier::new("gizmos:mineable/wrench"),
                    contents: Vec::new(),
                },
                speed: Some(4.0),
                correct_for_drops: Some(true),
            }],
            ..comp::Tool::new()
        });
        near(progress(casing, &wrench), 4.0 / 2.0 / 30.0);
        near(progress(ore, &wrench), 1.0 / 3.0 / 100.0);
        install_for_test(None);
    }
}
