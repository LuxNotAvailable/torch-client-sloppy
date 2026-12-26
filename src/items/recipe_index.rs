//! The recipe viewer's recipes (as Just Enough Items shows them): vanilla's
//! own, read from the game data's `recipe/` folder, with item tags from
//! `tags/item/`; then converted mods' (`data/<ns>/recipe/**` and
//! `data/<ns>/tags/item/**` in their packages), and the server's item tags,
//! which win (its datapacks, NeoForge's `c:` tags). Since 1.21.2 a server
//! sends a client only the recipes it has unlocked, and 1.21.1's full list
//! can't be read past a mod's own recipe type, so these are what the client
//! can know for itself.
//!
//! Recipes are indexed by what they make (an item's recipes, R) and by what
//! goes into them (its uses, U). A tag ingredient is resolved to its items,
//! and every slot keeps its alternatives for the viewer to cycle through.
//! Special crafting (fireworks, banner copying, dyeing and the like) has no
//! fixed ingredients and is left out. A mod's own recipe type (`create:mixing`)
//! shows as a plain "inputs -> outputs" card read from the common JSON shapes.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, OnceLock};

use parking_lot::{Mutex, RwLock};
use serde_json::Value;

use crate::generated_items::item;

/// A recipe viewer category, in the order the viewer lists them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Category {
    Crafting,
    Smelting,
    Blasting,
    Smoking,
    Campfire,
    Stonecutting,
    Smithing,
    /// A mod's recipe type, by its id (`create:mixing`).
    Other(&'static str),
}

impl Category {
    /// The category's title, as its workstation's name; a mod's type by its
    /// translation (JEI-style keys), else its id.
    pub fn title(self) -> String {
        match self {
            Category::Crafting => "Crafting",
            Category::Smelting => "Smelting",
            Category::Blasting => "Blasting",
            Category::Smoking => "Smoking",
            Category::Campfire => "Campfire Cooking",
            Category::Stonecutting => "Stonecutting",
            Category::Smithing => "Smithing",
            Category::Other(id) => {
                let (ns, path) = id.split_once(':').unwrap_or(("minecraft", id));
                let path = path.replace('/', ".");
                return [
                    format!("{ns}.recipe.{path}"),
                    format!("jei.{ns}.{path}"),
                    format!("recipe_type.{ns}.{path}"),
                    format!("emi.category.{ns}.{path}"),
                    format!("gui.jei.category.{ns}.{path}"),
                ]
                .into_iter()
                .find(|key| crate::gui::tooltip::has_translation(key))
                .map_or_else(
                    || id.to_owned(),
                    |key| crate::gui::tooltip::translate(&key, &[]),
                );
            }
        }
        .to_owned()
    }

    /// The block whose item stands for a vanilla category on its tab; a
    /// mod's type's is [`RecipeIndex::icon`].
    pub fn icon(self) -> &'static str {
        match self {
            Category::Crafting => "crafting_table",
            Category::Smelting => "furnace",
            Category::Blasting => "blast_furnace",
            Category::Smoking => "smoker",
            Category::Campfire => "campfire",
            Category::Stonecutting => "stonecutter",
            Category::Smithing => "smithing_table",
            Category::Other(_) => "crafting_table",
        }
    }
}

/// One slot's ingredient: the items that fit it (empty for an empty slot).
pub type Slot = Vec<&'static str>;

#[derive(Clone, Debug)]
pub struct Recipe {
    /// The recipe's name, `oak_planks` for `minecraft:oak_planks`, a mod's
    /// namespaced (`create:mixing/brass_ingot`).
    pub id: String,
    pub category: Category,
    /// For crafting: the grid's width, 1 to 3, and `inputs` row by row; 0
    /// for shapeless, its ingredients in order.
    pub width: u8,
    /// Crafting: the grid (or the shapeless ingredients). Cooking and
    /// stonecutting: the one input. Smithing: template, base, addition. A
    /// mod's type: its item ingredients (fluids left out).
    pub inputs: Vec<Slot>,
    pub output: &'static str,
    pub count: u8,
    /// A mod's type's outputs after the first (byproducts, chance outputs).
    pub more: Vec<(&'static str, u8)>,
    /// Cooking time in ticks, and the experience it gives.
    pub cooking: Option<(u32, f32)>,
}

impl Recipe {
    pub fn shapeless(&self) -> bool {
        self.category == Category::Crafting && self.width == 0
    }
}

/// Recipe and item tag files as read: `(id, json)` and `(tag, json)`.
#[derive(Default)]
pub struct Data {
    recipes: BTreeMap<String, Value>,
    tags: Vec<(String, Value)>,
}

impl Data {
    /// A datapack's namespace folder (the one holding `recipe/` and `tags/`).
    pub fn read_namespace(data: &Path) -> Data {
        let mut out = Data::default();
        for path in crate::platform::assets::read_dir(data.join("recipe")) {
            if let Some((stem, json)) = read_json(&path) {
                out.recipes.insert(stem, json);
            }
        }
        let tags = data.join("tags").join("item");
        for path in crate::platform::assets::walk(&tags) {
            let Ok(rel) = path.strip_prefix(&tags) else {
                continue;
            };
            let name = rel.with_extension("").to_string_lossy().replace('\\', "/");
            if let Some((_, json)) = read_json(&path) {
                out.tags.push((format!("minecraft:{name}"), json));
            }
        }
        out.tags.sort_by(|a, b| a.0.cmp(&b.0));
        out
    }

    /// Packages' files, `(data/<ns>/recipe/<path>.json, text)` and
    /// `data/<ns>/tags/item/<path>.json`; others are skipped.
    pub fn from_files(files: &[(String, String)]) -> Data {
        let mut out = Data::default();
        for (key, text) in files {
            let Some((ns, rest)) = key
                .strip_prefix("data/")
                .and_then(|k| k.strip_suffix(".json"))
                .and_then(|k| k.split_once('/'))
            else {
                continue;
            };
            let Ok(json) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            if let Some(path) = rest.strip_prefix("recipe/") {
                let id = if ns == "minecraft" {
                    path.to_owned()
                } else {
                    format!("{ns}:{path}")
                };
                out.recipes.insert(id, json);
            } else if let Some(path) = rest.strip_prefix("tags/item/") {
                out.tags.push((format!("{ns}:{path}"), json));
            }
        }
        out
    }
}

fn read_json(path: &Path) -> Option<(String, Value)> {
    if path.extension().and_then(|e| e.to_str()) != Some("json") {
        return None;
    }
    let text = crate::platform::assets::read_to_string(path)?;
    let json = serde_json::from_str::<Value>(&text).ok()?;
    let stem = path.file_stem()?.to_str()?.to_owned();
    Some((stem, json))
}

#[derive(Default)]
pub struct RecipeIndex {
    pub recipes: Vec<Recipe>,
    by_output: HashMap<&'static str, Vec<usize>>,
    by_input: HashMap<&'static str, Vec<usize>>,
    /// Item tags, `minecraft:logs`, resolved to their items.
    tags: HashMap<String, Vec<&'static str>>,
    /// A mod recipe type's icon: its first recipe's output.
    icons: HashMap<&'static str, &'static str>,
}

/// What reading a recipe needs: the tags and the modded items by name.
struct Ctx {
    tags: HashMap<String, Vec<&'static str>>,
    items: HashMap<&'static str, &'static str>,
    namespaces: HashSet<&'static str>,
}

impl RecipeIndex {
    /// Reads recipes and item tags from a datapack's namespace folder.
    #[cfg(test)]
    pub fn load(data: &Path) -> RecipeIndex {
        RecipeIndex::build(&[&Data::read_namespace(data)], &[], &[])
    }

    /// The index of `layers` (vanilla's, then packages': a later recipe of
    /// the same id replaces one), with `server_tags` over their tags and
    /// `modded` the item names (`create:shaft`) recipes may use.
    pub fn build(
        layers: &[&Data],
        server_tags: &[(String, Vec<&'static str>)],
        modded: &[&'static str],
    ) -> RecipeIndex {
        let items: HashMap<&'static str, &'static str> = modded.iter().map(|&n| (n, n)).collect();
        let namespaces = modded
            .iter()
            .filter_map(|n| Some(n.split_once(':')?.0))
            .collect();
        let mut ctx = Ctx {
            tags: HashMap::new(),
            items,
            namespaces,
        };
        let mut raw: HashMap<String, Vec<String>> = HashMap::new();
        for data in layers {
            for (name, json) in &data.tags {
                let entry = raw.entry(name.clone()).or_default();
                if json["replace"].as_bool() == Some(true) {
                    entry.clear();
                }
                entry.extend(
                    json["values"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str().or_else(|| v.get("id")?.as_str()))
                        .map(str::to_owned),
                );
            }
        }
        for (name, items) in server_tags {
            raw.insert(
                name.clone(),
                items.iter().map(|s| (*s).to_owned()).collect(),
            );
        }
        ctx.tags = raw
            .keys()
            .map(|name| {
                let mut items = Vec::new();
                resolve_tag(name, &raw, 0, &ctx, &mut items);
                (name.clone(), items)
            })
            .collect();

        let mut recipes: BTreeMap<&str, &Value> = BTreeMap::new();
        for data in layers {
            for (id, json) in &data.recipes {
                recipes.insert(id, json);
            }
        }
        let mut index = RecipeIndex::default();
        for (id, json) in recipes {
            if let Some(recipe) = parse_recipe(id.to_owned(), json, &ctx) {
                index.add(recipe);
            }
        }
        index.tags = ctx.tags;
        index
    }

    fn add(&mut self, recipe: Recipe) {
        let at = self.recipes.len();
        if let Category::Other(kind) = recipe.category {
            self.icons.entry(kind).or_insert(recipe.output);
        }
        let mut outputs: BTreeSet<&'static str> = BTreeSet::from([recipe.output]);
        outputs.extend(recipe.more.iter().map(|m| m.0));
        for output in outputs {
            self.by_output.entry(output).or_default().push(at);
        }
        let mut inputs: BTreeSet<&'static str> = BTreeSet::new();
        for slot in &recipe.inputs {
            inputs.extend(slot.iter().copied());
        }
        for input in inputs {
            self.by_input.entry(input).or_default().push(at);
        }
        self.recipes.push(recipe);
    }

    /// The item that stands for `category` on its tab.
    pub fn icon(&self, category: Category) -> &'static str {
        match category {
            Category::Other(kind) => self.icons.get(kind).copied().unwrap_or("crafting_table"),
            _ => category.icon(),
        }
    }

    /// The recipes that make `item`, by category then file name.
    pub fn recipes_for(&self, item: &str) -> Vec<&Recipe> {
        self.sorted(self.by_output.get(item))
    }

    /// The recipes `item` goes into, by category then file name.
    pub fn uses_of(&self, item: &str) -> Vec<&Recipe> {
        self.sorted(self.by_input.get(item))
    }

    #[cfg(test)]
    pub fn tag(&self, name: &str) -> &[&'static str] {
        self.tags.get(name).map_or(&[], Vec::as_slice)
    }

    /// The item tags `item` is in, for searching by tag.
    pub fn tags_of(&self, item: &str) -> Vec<&str> {
        let mut out: Vec<&str> = self
            .tags
            .iter()
            .filter(|(_, items)| items.contains(&item))
            .map(|(name, _)| name.as_str())
            .collect();
        out.sort_unstable();
        out
    }

    fn sorted(&self, at: Option<&Vec<usize>>) -> Vec<&Recipe> {
        let mut out: Vec<&Recipe> = at
            .map(|at| at.iter().map(|&i| &self.recipes[i]).collect())
            .unwrap_or_default();
        out.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.id.cmp(&b.id)));
        out
    }
}

/// The current index, built on first use after any source changed (in the
/// background from startup and each change: `warm`).
static INDEX: RwLock<Option<Arc<RecipeIndex>>> = RwLock::new(None);
static PACKAGES: RwLock<Option<Arc<Data>>> = RwLock::new(None);
static SERVER_TAGS: RwLock<Vec<(String, Vec<&'static str>)>> = RwLock::new(Vec::new());
/// Held while building, so two first looks don't both build.
static BUILDING: Mutex<()> = Mutex::new(());

fn vanilla() -> &'static Data {
    static VANILLA: OnceLock<Data> = OnceLock::new();
    VANILLA.get_or_init(|| Data::read_namespace(crate::datapack_root()))
}

/// The recipes as they stand: vanilla's, the packages', the server's tags.
pub fn index() -> Arc<RecipeIndex> {
    if let Some(index) = INDEX.read().as_ref() {
        return index.clone();
    }
    let _building = BUILDING.lock();
    if let Some(index) = INDEX.read().as_ref() {
        return index.clone();
    }
    let packages = PACKAGES.read().clone().unwrap_or_default();
    let tags = SERVER_TAGS.read().clone();
    let modded: Vec<&'static str> = crate::protocol::modded_items()
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    let index = Arc::new(RecipeIndex::build(&[vanilla(), &packages], &tags, &modded));
    *INDEX.write() = Some(index.clone());
    index
}

/// The packages' `data/` files (`resourcepacks::mods`), replacing the last.
pub fn set_packages(files: &[(String, String)]) {
    *PACKAGES.write() = Some(Arc::new(Data::from_files(files)));
    *INDEX.write() = None;
}

/// The server's `minecraft:item` tags (`ClientboundUpdateTags`), by native
/// item id; a new server's replace the last's.
pub fn set_server_tags(tags: impl IntoIterator<Item = (String, Vec<i32>)>) {
    let name_of = |id: i32| {
        let id = u32::try_from(id).ok()?;
        crate::protocol::modded_item(id).or_else(|| {
            <azalea_registry::builtin::ItemKind as azalea_registry::Registry>::from_u32(id)
                .map(|k| strip(k.to_str()))
        })
    };
    *SERVER_TAGS.write() = tags
        .into_iter()
        .map(|(name, ids)| (name, ids.into_iter().filter_map(name_of).collect()))
        .collect();
    *INDEX.write() = None;
    warm();
}

/// Starts building the index on a thread, so the first look is instant.
pub fn warm() {
    std::thread::Builder::new()
        .name("recipe-index".into())
        .spawn(|| {
            let _ = index();
        })
        .ok();
}

fn strip(id: &str) -> &str {
    id.strip_prefix("minecraft:").unwrap_or(id)
}

/// `id` as a vanilla item's or a modded item's static id, if either knows it.
pub fn item_id(id: &str) -> Option<&'static str> {
    item(strip(id)).map(|d| d.id).or_else(|| {
        crate::protocol::modded_item(crate::protocol::modded_item_id(id)?)
            .filter(|n| n.contains(':'))
    })
}

impl Ctx {
    /// The item an id names, if it is a known item.
    fn known(&self, id: &str) -> Option<&'static str> {
        let id = strip(id);
        item(id)
            .map(|d| d.id)
            .or_else(|| self.items.get(id).copied())
    }

    fn tag(&self, name: &str) -> &[&'static str] {
        let name = if name.contains(':') {
            name.to_owned()
        } else {
            format!("minecraft:{name}")
        };
        self.tags.get(&name).map_or(&[], Vec::as_slice)
    }

    /// One ingredient in any shape recipes write it: `id`, `#tag`,
    /// `{"item"}`, `{"tag"}`, NeoForge's compound and sized ones, or a list.
    /// A fluid (`amount` or `fluid`) gives no items.
    fn ingredient(&self, value: &Value) -> Slot {
        let mut out = Vec::new();
        self.ingredient_into(value, 0, &mut out);
        out
    }

    fn ingredient_into(&self, value: &Value, depth: u32, out: &mut Slot) {
        let mut push = |id: &'static str| {
            if !out.contains(&id) {
                out.push(id);
            }
        };
        match value {
            Value::String(id) => match id.strip_prefix('#') {
                Some(tag) => self.tag(tag).iter().for_each(|&i| push(i)),
                None => {
                    if let Some(i) = self.known(id) {
                        push(i);
                    }
                }
            },
            Value::Array(list) if depth < 8 => {
                for v in list {
                    self.ingredient_into(v, depth + 1, out);
                }
            }
            Value::Object(o) if depth < 8 => {
                if o.contains_key("amount") || o.contains_key("fluid") {
                    return;
                }
                if let Some(tag) = o.get("tag").and_then(Value::as_str) {
                    self.tag(tag).iter().for_each(|&i| push(i));
                }
                for key in ["item", "id", "items", "children", "ingredient", "base"] {
                    if let Some(v) = o.get(key) {
                        self.ingredient_into(v, depth + 1, out);
                    }
                }
            }
            _ => {}
        }
    }

    /// A slot that must hold something: `None` when it names no known item
    /// (a missing mod's, an empty tag).
    fn required(&self, value: &Value) -> Option<Slot> {
        Some(self.ingredient(value)).filter(|s| !s.is_empty())
    }

    /// Outputs in any shape: `id`, `{"id"|"item", "count"}`, Farmer's
    /// Delight's `{"item": {"id", "count"}}`, or a list. Fluids are skipped.
    fn outputs(&self, value: &Value, depth: u32, out: &mut Vec<(&'static str, u8)>) {
        match value {
            Value::String(id) => out.extend(self.known(id).map(|i| (i, 1))),
            Value::Array(list) if depth < 4 => {
                for v in list {
                    self.outputs(v, depth + 1, out);
                }
            }
            Value::Object(o) if depth < 4 => {
                if o.contains_key("fluid") || o.contains_key("amount") {
                    return;
                }
                let id = o.get("id").or_else(|| o.get("item"));
                match id {
                    Some(Value::String(id)) => {
                        let count = o.get("count").and_then(Value::as_u64).unwrap_or(1);
                        out.extend(self.known(id).map(|i| (i, count.clamp(1, 99) as u8)));
                    }
                    Some(inner @ Value::Object(_)) => self.outputs(inner, depth + 1, out),
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn result(&self, json: &Value) -> Option<(&'static str, u8)> {
        let mut out = Vec::new();
        self.outputs(json.get("result")?, 0, &mut out);
        out.first().copied()
    }

    /// NeoForge's load conditions that name mods (`mod_loaded`, `not`,
    /// `item_exists`): false when one fails here. Others pass.
    fn conditions_hold(&self, json: &Value) -> bool {
        fn holds(ctx: &Ctx, c: &Value) -> bool {
            match c["type"].as_str().map(strip) {
                Some("neoforge:mod_loaded") => c["modid"].as_str().is_none_or(|m| {
                    ["minecraft", "neoforge", "c"].contains(&m) || ctx.namespaces.contains(m)
                }),
                Some("neoforge:item_exists") => {
                    c["item"].as_str().is_none_or(|i| ctx.known(i).is_some())
                }
                Some("neoforge:not") => !holds(ctx, &c["value"]),
                Some("neoforge:and") => c["values"]
                    .as_array()
                    .is_none_or(|v| v.iter().all(|c| holds(ctx, c))),
                Some("neoforge:or") => c["values"]
                    .as_array()
                    .is_none_or(|v| v.iter().any(|c| holds(ctx, c))),
                _ => true,
            }
        }
        json["neoforge:conditions"]
            .as_array()
            .is_none_or(|all| all.iter().all(|c| holds(self, c)))
    }
}

/// `name`'s items, through the tags it includes.
fn resolve_tag(
    name: &str,
    raw: &HashMap<String, Vec<String>>,
    depth: u32,
    ctx: &Ctx,
    out: &mut Vec<&'static str>,
) {
    let Some(values) = raw.get(name) else {
        return;
    };
    for value in values {
        match value.strip_prefix('#') {
            Some(tag) if depth < 16 => {
                let tag = if tag.contains(':') {
                    tag.to_owned()
                } else {
                    format!("minecraft:{tag}")
                };
                resolve_tag(&tag, raw, depth + 1, ctx, out);
            }
            Some(_) => {}
            None => {
                if let Some(id) = ctx.known(value)
                    && !out.contains(&id)
                {
                    out.push(id);
                }
            }
        }
    }
}

/// `id` as a `&'static str`, leaked once per distinct id.
fn intern(id: &str) -> &'static str {
    static IDS: Mutex<BTreeSet<&'static str>> = Mutex::new(BTreeSet::new());
    let mut ids = IDS.lock();
    if let Some(&found) = ids.get(id) {
        return found;
    }
    let leaked: &'static str = Box::leak(id.to_owned().into_boxed_str());
    ids.insert(leaked);
    leaked
}

fn parse_recipe(id: String, json: &Value, ctx: &Ctx) -> Option<Recipe> {
    if !ctx.conditions_hold(json) {
        return None;
    }
    let full = json.get("type")?.as_str()?;
    let kind = strip(full);
    let one = |key: &str| json.get(key).and_then(|v| ctx.required(v));
    let recipe = |category: Category,
                  width: u8,
                  inputs: Vec<Slot>,
                  (output, count): (&'static str, u8)| Recipe {
        id: id.clone(),
        category,
        width,
        inputs,
        output,
        count,
        more: Vec::new(),
        cooking: None,
    };
    let cooking = |category: Category, default_ticks: u32| -> Option<Recipe> {
        let ticks = json
            .get("cookingtime")
            .and_then(Value::as_u64)
            .map_or(default_ticks, |t| t as u32);
        let xp = json
            .get("experience")
            .and_then(Value::as_f64)
            .unwrap_or(0.0) as f32;
        Some(Recipe {
            cooking: Some((ticks, xp)),
            ..recipe(category, 1, vec![one("ingredient")?], ctx.result(json)?)
        })
    };
    match kind {
        "crafting_shaped" => {
            let pattern: Vec<&str> = json
                .get("pattern")?
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect();
            let width = pattern
                .iter()
                .map(|row| row.chars().count())
                .max()?
                .clamp(1, 3);
            let key = json.get("key")?.as_object()?;
            let mut inputs = Vec::with_capacity(width * pattern.len());
            for row in &pattern {
                let mut chars: Vec<char> = row.chars().collect();
                chars.resize(width, ' ');
                for c in chars {
                    inputs.push(match key.get(&c.to_string()) {
                        Some(v) => ctx.required(v)?,
                        None => Vec::new(),
                    });
                }
            }
            Some(recipe(
                Category::Crafting,
                width as u8,
                inputs,
                ctx.result(json)?,
            ))
        }
        "crafting_shapeless" => {
            let inputs = json
                .get("ingredients")?
                .as_array()?
                .iter()
                .map(|v| ctx.required(v))
                .collect::<Option<Vec<_>>>()?;
            Some(recipe(Category::Crafting, 0, inputs, ctx.result(json)?))
        }
        // A dyed or recoloured copy: the item to change, then the material.
        "crafting_transmute" => Some(recipe(
            Category::Crafting,
            0,
            vec![one("input")?, one("material")?],
            ctx.result(json)?,
        )),
        "smelting" => cooking(Category::Smelting, 200),
        "blasting" => cooking(Category::Blasting, 100),
        "smoking" => cooking(Category::Smoking, 100),
        "campfire_cooking" => cooking(Category::Campfire, 100),
        "stonecutting" => Some(recipe(
            Category::Stonecutting,
            1,
            vec![one("ingredient")?],
            ctx.result(json)?,
        )),
        "smithing_transform" => Some(recipe(
            Category::Smithing,
            3,
            vec![one("template")?, one("base")?, one("addition")?],
            ctx.result(json)?,
        )),
        // A trim keeps the base item; the viewer shows the first one.
        "smithing_trim" => {
            let inputs = vec![one("template")?, one("base")?, one("addition")?];
            let output = *inputs[1].first()?;
            Some(recipe(Category::Smithing, 3, inputs, (output, 1)))
        }
        // Vanilla's special crafting has no fixed ingredients.
        _ if full.split_once(':').is_none_or(|(ns, _)| ns == "minecraft") => None,
        _ => other(id.clone(), intern(full), json, ctx),
    }
}

/// A mod's recipe type as "inputs -> outputs": a `pattern` and `key`, or
/// the usual ingredient keys; outputs from the usual result keys.
fn other(id: String, kind: &'static str, json: &Value, ctx: &Ctx) -> Option<Recipe> {
    let mut inputs: Vec<Slot> = Vec::new();
    if let (Some(pattern), Some(key)) = (json["pattern"].as_array(), json["key"].as_object()) {
        for c in pattern
            .iter()
            .filter_map(Value::as_str)
            .flat_map(str::chars)
        {
            inputs.extend(key.get(&c.to_string()).map(|v| ctx.ingredient(v)));
        }
    } else {
        for key in [
            "ingredients",
            "ingredient",
            "inputs",
            "input",
            "tool",
            "container",
        ] {
            match json.get(key) {
                // An ingredient list; one ingredient's alternatives are an
                // object's own list (`tool`'s), so only a list of lists or
                // of objects at `ingredients`/`inputs` splits into slots.
                Some(Value::Array(list)) if matches!(key, "ingredients" | "inputs") => {
                    inputs.extend(list.iter().map(|v| ctx.ingredient(v)));
                }
                Some(v) => inputs.push(ctx.ingredient(v)),
                None => {}
            }
        }
    }
    inputs.retain(|s| !s.is_empty());
    let mut outputs = Vec::new();
    for key in ["results", "result", "outputs", "output"] {
        if let Some(v) = json.get(key) {
            ctx.outputs(v, 0, &mut outputs);
            break;
        }
    }
    let (&(output, count), more) = outputs.split_first()?;
    if inputs.is_empty() {
        return None;
    }
    Some(Recipe {
        id,
        category: Category::Other(kind),
        width: 0,
        inputs,
        output,
        count,
        more: more.to_vec(),
        cooking: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vanilla() -> RecipeIndex {
        RecipeIndex::load(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("reference/minecraft-26.3/data/minecraft"),
        )
    }

    #[test]
    fn vanilla_recipes_index_by_output_and_input() {
        let index = vanilla();
        assert!(index.recipes.len() > 1600, "only {}", index.recipes.len());

        let planks = index.recipes_for("oak_planks");
        let shapeless = planks
            .iter()
            .find(|r| r.id == "oak_planks")
            .expect("oak_planks");
        assert!(shapeless.shapeless());
        assert_eq!(shapeless.count, 4);
        assert!(
            shapeless.inputs[0].contains(&"oak_log"),
            "{:?}",
            shapeless.inputs
        );

        let boat = &index.recipes_for("acacia_boat")[0];
        assert_eq!(boat.width, 3);
        assert_eq!(boat.inputs.len(), 6);
        assert!(boat.inputs[1].is_empty(), "the gap in the boat's top row");

        let iron = index.recipes_for("iron_ingot");
        assert!(iron.iter().any(|r| r.category == Category::Smelting
            && r.inputs[0].contains(&"raw_iron")
            && r.cooking == Some((200, 0.7))));

        let uses = index.uses_of("raw_iron");
        assert!(uses.iter().any(|r| r.output == "iron_ingot"));
        assert!(uses.windows(2).all(|w| w[0].category <= w[1].category));
    }

    #[test]
    fn tags_resolve_through_the_tags_they_include() {
        let index = vanilla();
        let logs = index.tag("minecraft:logs");
        assert!(logs.contains(&"oak_log") && logs.contains(&"crimson_stem"));
        assert!(index.tags_of("oak_log").contains(&"minecraft:logs"));
    }

    #[test]
    fn smithing_keeps_template_base_and_addition() {
        let index = vanilla();
        let sword = index
            .recipes_for("netherite_sword")
            .into_iter()
            .find(|r| r.category == Category::Smithing)
            .expect("netherite sword smithing");
        assert_eq!(sword.inputs[0], vec!["netherite_upgrade_smithing_template"]);
        assert_eq!(sword.inputs[1], vec!["diamond_sword"]);
        assert!(sword.inputs[2].contains(&"netherite_ingot"));
    }

    fn package(files: &[(&str, &str)]) -> Data {
        let files: Vec<(String, String)> = files
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect();
        Data::from_files(&files)
    }

    #[test]
    fn package_recipes_read_1_21_1_shapes_mod_types_and_tags() {
        let vanilla = Data::read_namespace(
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("reference/minecraft-26.3/data/minecraft"),
        );
        let pkg = package(&[
            (
                "data/c/tags/item/ingots/zinc.json",
                r#"{"values": ["create:zinc_ingot"]}"#,
            ),
            (
                "data/c/tags/item/ingots/copper.json",
                r#"{"values": ["minecraft:copper_ingot"]}"#,
            ),
            (
                "data/create/recipe/crafting/shaft.json",
                r#"{"type": "minecraft:crafting_shaped", "key": {"A": {"item": "create:andesite_alloy"}},
                    "pattern": ["A", "A"], "result": {"count": 8, "id": "create:shaft"}}"#,
            ),
            (
                "data/create/recipe/crafting/zinc_nugget.json",
                r#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"tag": "c:ingots/zinc"}],
                    "result": {"count": 9, "id": "create:zinc_nugget"}}"#,
            ),
            (
                "data/create/recipe/smelting/zinc.json",
                r#"{"type": "minecraft:smelting", "ingredient": {"item": "create:raw_zinc"},
                    "result": {"id": "create:zinc_ingot"}, "experience": 0.7, "cookingtime": 200}"#,
            ),
            (
                "data/create/recipe/mixing/brass_ingot.json",
                r#"{"type": "create:mixing", "ingredients": [{"tag": "c:ingots/copper"}, {"tag": "c:ingots/zinc"},
                    {"type": "fluid_stack", "amount": 250, "fluid": "minecraft:lava"}],
                    "results": [{"count": 2, "id": "create:brass_ingot"}, {"chance": 0.5, "id": "create:zinc_nugget"}]}"#,
            ),
            (
                "data/farmersdelight/recipe/cutting/cabbage.json",
                r#"{"type": "farmersdelight:cutting", "ingredients": [{"item": "farmersdelight:cabbage"}],
                    "result": [{"item": {"count": 2, "id": "farmersdelight:cabbage_leaf"}}],
                    "tool": [{"type": "farmersdelight:item_ability", "action": "knife_dig"}, {"tag": "c:tools/knife"}]}"#,
            ),
            (
                "data/farmersdelight/recipe/integration/absent.json",
                r#"{"neoforge:conditions": [{"type": "neoforge:mod_loaded", "modid": "absent"}],
                    "type": "minecraft:crafting_shapeless", "ingredients": [{"item": "minecraft:stick"}],
                    "result": {"id": "minecraft:diamond"}}"#,
            ),
            (
                "data/minecraft/recipe/stick.json",
                r#"{"type": "minecraft:crafting_shapeless", "ingredients": [{"item": "create:shaft"}],
                    "result": {"id": "minecraft:stick"}}"#,
            ),
        ]);
        let modded = [
            "create:andesite_alloy",
            "create:shaft",
            "create:zinc_ingot",
            "create:zinc_nugget",
            "create:raw_zinc",
            "create:brass_ingot",
            "farmersdelight:cabbage",
            "farmersdelight:cabbage_leaf",
            "farmersdelight:flint_knife",
        ];
        let server = [(
            "c:tools/knife".to_owned(),
            vec!["farmersdelight:flint_knife"],
        )];
        let index = RecipeIndex::build(&[&vanilla, &pkg], &server, &modded);

        let shaft = &index.recipes_for("create:shaft")[0];
        assert_eq!((shaft.width, shaft.count), (1, 8));
        assert_eq!(
            shaft.inputs,
            [vec!["create:andesite_alloy"], vec!["create:andesite_alloy"]]
        );

        let nugget = index.recipes_for("create:zinc_nugget");
        let shapeless = nugget.iter().find(|r| r.shapeless()).expect("shapeless");
        assert_eq!(shapeless.inputs, [vec!["create:zinc_ingot"]]);

        let smelt = index
            .recipes_for("create:zinc_ingot")
            .into_iter()
            .find(|r| r.category == Category::Smelting)
            .expect("smelting");
        assert_eq!(smelt.cooking, Some((200, 0.7)));

        let brass = &index.recipes_for("create:brass_ingot")[0];
        assert_eq!(brass.category, Category::Other("create:mixing"));
        assert_eq!(brass.id, "create:mixing/brass_ingot");
        assert_eq!(
            brass.inputs,
            [vec!["copper_ingot"], vec!["create:zinc_ingot"]]
        );
        assert_eq!((brass.output, brass.count), ("create:brass_ingot", 2));
        assert_eq!(brass.more, [("create:zinc_nugget", 1)]);
        assert!(
            nugget.iter().any(|r| r.id == brass.id),
            "a byproduct's recipes"
        );
        assert_eq!(index.icon(brass.category), "create:brass_ingot");
        assert!(
            index
                .uses_of("copper_ingot")
                .iter()
                .any(|r| r.id == brass.id)
        );

        let leaf = &index.recipes_for("farmersdelight:cabbage_leaf")[0];
        assert_eq!(leaf.count, 2);
        assert_eq!(
            leaf.inputs,
            [
                vec!["farmersdelight:cabbage"],
                vec!["farmersdelight:flint_knife"]
            ]
        );

        assert!(
            index
                .recipes_for("diamond")
                .iter()
                .all(|r| !r.id.contains("absent"))
        );
        let stick: Vec<_> = index
            .recipes_for("stick")
            .into_iter()
            .filter(|r| r.id == "stick")
            .collect();
        assert_eq!(
            stick[0].inputs,
            [vec!["create:shaft"]],
            "a package's override"
        );
        assert!(
            index
                .tags_of("create:zinc_ingot")
                .contains(&"c:ingots/zinc")
        );
    }
}
