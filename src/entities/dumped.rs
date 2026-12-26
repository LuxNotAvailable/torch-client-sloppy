//! What a package's `client.json` says a mod's client code draws: entity
//! models, textures and sampled motion, chest renderers, and block render
//! types (`docs/TORCHMOD_FORMAT.md`). An entity here is drawn like a vanilla
//! one ([`super::RenderSpec`]) when no plugin and no GeckoLib model draws it.
//!
//! Packages are files a player adds, so all of it is capped and checked: an
//! entry that doesn't hold up is left out, and its type looks as if the
//! package never had it.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};
use std::f32::consts::FRAC_PI_2;
use std::sync::Arc;

use azalea_registry::builtin::EntityKind;
use bevy::prelude::{Mat4, Quat, Transform, Vec3};
use parking_lot::RwLock;
use serde_json::Value;

use super::geom::{self, CubeDef, Grow, LayerDef, MeshDef, PartDef, PartId, PartPose, PartState};
use super::state::{EntityState, Extras};
use super::{MODEL_Y_OFFSET, RootPose, default_root};
use crate::direction::{Direction, Faces};

const MAX_TEXT: usize = 64 << 20;
const MAX_ENTRIES: usize = 8192;
const MAX_DEPTH: usize = 32;
const MAX_PARTS: usize = 512;
const MAX_CUBES: usize = 4096;
const MAX_SAMPLES: usize = 256;
const MAX_VARIANTS: usize = 32;
const MAX_LOOKS: usize = 256;
const MAX_MODELS: usize = 32;
const MAX_NUMBER: f64 = 1.0e5;
const MAX_TEXTURE: f64 = 16384.0;

/// A modded entity type's looks.
pub struct Entity {
    pub layer: LayerDef,
    /// As `load_entity_image` takes it: `ns:entity/bug`.
    pub texture: String,
    /// `LivingEntityRenderer`'s subclasses: synced health, a head that turns.
    living: bool,
    /// The synced boolean that says it's a baby (1.21.1's index).
    baby_data: Option<String>,
    baby: Option<Baby>,
    variants: Vec<Variant>,
    /// For a variant's own model: the look ([`Entity::look`]) it's for.
    only: Option<usize>,
    pub shadow: f32,
    hook: Transform,
    motion: Motion,
}

/// How the model draws a baby, where that was measured.
struct Baby {
    /// Per part, with its parents': the scale and offset (1/16 block) that
    /// come after its whole matrix. `None` isn't drawn on a baby.
    parts: Vec<Option<[f32; 4]>>,
    parents: Vec<Option<PartId>>,
    rest: Vec<(PartId, Sample)>,
    texture: Option<String>,
    hook: Transform,
}

/// A synced field that picks the look.
struct Variant {
    data: String,
    /// The field is a byte of flags; its value is whether this one is set.
    bit: Option<i64>,
    looks: Vec<Look>,
}

struct Look {
    value: String,
    texture: String,
    /// Its own model, where it isn't the type's.
    model: Option<Arc<Entity>>,
    /// Whether its texture is there; else the type's own look stands in.
    there: bool,
}

/// The model's `setupAnim`, sampled: what each part adds to its rest pose.
#[derive(Default)]
struct Motion {
    rest: Vec<(PartId, Sample)>,
    walk: Cycle,
    idle: Cycle,
    /// At [`HEAD_STEP`] degrees.
    yaw: Vec<(PartId, Sample)>,
    pitch: Vec<(PartId, Sample)>,
}

const HEAD_STEP: f32 = 30.0;

/// Position, rotation, scale.
type Sample = [f32; 9];

#[derive(Default)]
struct Cycle {
    period: f32,
    parts: Vec<(PartId, Vec<Sample>)>,
}

/// How a chest or sign block entity looks. A chest texture the package
/// doesn't name keeps vanilla's.
#[derive(Clone, Debug, Default)]
pub struct BlockLook {
    pub single: Option<String>,
    pub left: Option<String>,
    pub right: Option<String>,
    /// By block, for a type that covers several (a sign per wood).
    pub blocks: HashMap<String, String>,
    /// Its board, for a sign; a chest without.
    pub sign: Option<SignBoard>,
}

#[derive(Clone, Debug)]
pub struct SignBoard {
    pub layer: LayerDef,
    /// Whether it's the hanging sign's, with its chains.
    pub hanging: bool,
}

impl BlockLook {
    /// `block`'s own texture, else the type's.
    pub fn texture(&self, block: &str) -> Option<&str> {
        self.blocks
            .get(block)
            .or(self.single.as_ref())
            .map(String::as_str)
    }
}

#[derive(Default)]
struct Dumped {
    entities: HashMap<String, Arc<Entity>>,
    blocks: HashMap<String, Arc<BlockLook>>,
    /// Items their mod draws in code.
    coded_items: HashSet<String>,
}

static DUMPED: RwLock<Option<Dumped>> = RwLock::new(None);

/// The packages' `client.json` files, as `(package, text)`. An entry two
/// packages both have keeps the first.
pub fn load_packages(packages: &[(String, String)]) {
    let (dumped, translucent) = parse(packages);
    *DUMPED.write() = Some(dumped);
    // Its `geo` section: exact GeckoLib models (`entities::geckolib`).
    super::geckolib::load_client(packages);
    crate::blocks::modded::set_translucent(translucent);
}

fn parse(packages: &[(String, String)]) -> (Dumped, HashSet<String>) {
    let mut out = Dumped::default();
    let mut render_types: HashMap<String, bool> = HashMap::new();
    let mut docs = Vec::new();
    for (package, text) in packages {
        if text.len() > MAX_TEXT {
            crate::log_warn!("mods", "{package}: its client.json is too large");
            continue;
        }
        match serde_json::from_str::<Value>(text) {
            Ok(doc @ Value::Object(_)) => docs.push((package, doc)),
            _ => crate::log_warn!("mods", "{package}: its client.json doesn't read"),
        }
    }
    for (package, doc) in &docs {
        let mut bad = 0;
        for (name, v) in entries(&doc["entities"]) {
            // A renderer that draws something else (an item, a contraption).
            if v["layer"].is_null() {
                continue;
            }
            // Its own package's layer, else a library mod's.
            let layer = v["layer"].as_str().and_then(|key| {
                let own = std::iter::once(&doc["layers"]);
                own.chain(docs.iter().map(|(_, d)| &d["layers"]))
                    .find_map(|layers| layers.get(key))
            });
            match layer.and_then(|layer| entity(v, layer)) {
                Some(mut entity) => {
                    entity.add_variants(v, |key| {
                        let own = std::iter::once(&doc["layers"]);
                        own.chain(docs.iter().map(|(_, d)| &d["layers"]))
                            .find_map(|layers| layers.get(key))
                    });
                    out.entities
                        .entry(name.clone())
                        .or_insert_with(|| Arc::new(entity));
                }
                None => bad += 1,
            }
        }
        if bad > 0 {
            crate::log_info!(
                "mods",
                "{package}: {bad} entity look(s) in client.json are no use"
            );
        }
        for (name, v) in entries(&doc["block_entities"]) {
            let Some(mut look) = block_look(v, &doc["layers"]) else {
                continue;
            };
            if name.starts_with("minecraft:") {
                // Vanilla's type, shared by mods' signs: only textures for
                // the blocks named; the rest stays vanilla's.
                if look.sign.is_none() || look.blocks.is_empty() {
                    continue;
                }
                look.single = None;
                look.blocks.retain(|b, _| !b.starts_with("minecraft:"));
            }
            // Several mods' blocks can share the type; the first keeps the
            // rest of its look.
            match out.blocks.entry(name.clone()) {
                Entry::Vacant(slot) => {
                    slot.insert(Arc::new(look));
                }
                Entry::Occupied(mut held) => {
                    let held = Arc::make_mut(held.get_mut());
                    for (block, texture) in look.blocks {
                        held.blocks.entry(block).or_insert(texture);
                    }
                }
            }
        }
        for (block, v) in entries(&doc["render_types"]) {
            if let Some(layer) = v.as_str() {
                render_types
                    .entry(block.clone())
                    .or_insert(layer == "translucent");
            }
        }
        let items = doc["item_renderers"].as_array().into_iter().flatten();
        out.coded_items.extend(
            items
                .take(MAX_ENTRIES)
                .filter_map(|v| v.as_str().map(str::to_owned)),
        );
    }
    let translucent = render_types
        .into_iter()
        .filter_map(|(block, translucent)| translucent.then_some(block))
        .collect();
    (out, translucent)
}

fn entries(v: &Value) -> impl Iterator<Item = (&String, &Value)> {
    v.as_object().into_iter().flatten().take(MAX_ENTRIES)
}

fn number(v: &Value) -> Option<f32> {
    let n = v.as_f64()?;
    (n.abs() <= MAX_NUMBER).then_some(n as f32)
}

fn numbers<const N: usize>(v: &Value) -> Option<[f32; N]> {
    let list = v.as_array().filter(|l| l.len() == N)?;
    let mut out = [0.0; N];
    for (slot, v) in out.iter_mut().zip(list) {
        *slot = number(v)?;
    }
    Some(out)
}

/// `ns:textures/entity/bug.png` (or the sprite id `ns:entity/bug`) as the
/// texture loaders name it, kept inside the assets.
fn texture_key(loc: &str) -> Option<String> {
    let (ns, path) = loc.split_once(':')?;
    let path = path.strip_prefix("textures/").unwrap_or(path);
    let path = path.strip_suffix(".png").unwrap_or(path);
    let plain = |s: &str| {
        !matches!(s, "" | "." | "..")
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-.".contains(&b))
    };
    if !plain(ns) || !path.split('/').all(plain) {
        return None;
    }
    Some(match ns {
        "minecraft" => path.to_owned(),
        _ => format!("{ns}:{path}"),
    })
}

fn block_look(v: &Value, layers: &Value) -> Option<BlockLook> {
    let baked = || {
        let keys = v["layers"].as_array().into_iter().flatten();
        keys.filter_map(Value::as_str).take(MAX_ENTRIES)
    };
    let texture = |v: &Value| v.as_str().and_then(texture_key);
    let textures = &v["textures"];
    let mut look = BlockLook {
        single: texture(&textures["single"]),
        left: texture(&textures["left"]),
        right: texture(&textures["right"]),
        blocks: entries(&textures["blocks"])
            .filter_map(|(block, v)| Some((block.clone(), texture(v)?)))
            .collect(),
        sign: None,
    };
    match v["base"].as_str() {
        Some("chest") => Some(look),
        Some("sign" | "hanging_sign") => {
            // Every wood's layer has the same shape.
            look.sign = Some(baked().find_map(|key| {
                let mut paths = Vec::new();
                let layer = parse_layer(layers.get(key)?, &mut paths)?;
                let hanging = paths.iter().any(|p| p == "normalChains");
                Some(SignBoard { layer, hanging })
            })?);
            (look.single.is_some() || !look.blocks.is_empty()).then_some(look)
        }
        // A renderer of the mod's own, over vanilla's chest model.
        None if baked().any(|key| key == "minecraft:chest#main") => Some(look),
        _ => None,
    }
}

fn entity(v: &Value, layer: &Value) -> Option<Entity> {
    let mut paths = Vec::new();
    let layer = parse_layer(layer, &mut paths)?;
    let texture = texture_key(v["texture"].as_str()?)?;
    let extends = |list: &str, class: &str| {
        v[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .any(|c| c.rsplit('.').next().is_some_and(|c| c.contains(class)))
    };
    let positive = |k: &str, default: f32| {
        number(&v[k])
            .filter(|n| (0.0..=64.0).contains(n))
            .unwrap_or(default)
    };
    let scale = match positive("scale", 1.0) {
        0.0 => 1.0,
        scale => scale,
    };
    let living = extends("renderer", "LivingEntityRenderer");
    let model = geom::bake(&layer);
    let motion = motion(&v["motion"], &paths, &model.rest_pose());
    let baby_data = match (v["ageable"].as_bool(), &v["baby_data"]) {
        (Some(true), index) => index.as_u64().map(|i| i.to_string()),
        // An older package: `AgeableMob`'s, by the model's class.
        _ => extends("model", "Ageable").then(|| "16".to_owned()),
    };
    let mut hook = Transform::from_scale(Vec3::splat(scale));
    if extends("renderer", "BoatRenderer") {
        // `BoatRenderer`: 0.375 up and side on, not at 1.501.
        hook.rotation = Quat::from_rotation_y(FRAC_PI_2);
        hook.translation.y = -MODEL_Y_OFFSET - 0.375;
    } else if !living {
        // Only living renderers stand their models at 1.501; where another
        // puts its own isn't dumped, so its lowest point goes to the feet.
        let mut parts = model.rest_pose();
        motion.apply(
            &mut parts,
            &EntityState::with_extras(0, EntityKind::Marker, Extras::default()),
            &[],
        );
        if let Some(bottom) = lowest(&model, &parts) {
            hook.translation.y = scale * (-MODEL_Y_OFFSET - bottom);
        }
    }
    Some(Entity {
        baby: baby(&v["baby"], &paths, &model, hook, scale),
        layer,
        texture,
        living,
        baby_data,
        variants: Vec::new(),
        only: None,
        shadow: positive("shadow", 0.0),
        hook,
        motion,
    })
}

fn baby(
    v: &Value,
    paths: &[String],
    model: &geom::BakedModel,
    hook: Transform,
    scale: f32,
) -> Option<Baby> {
    let given = v["parts"].as_object()?;
    let parents: Vec<_> = model.parts.iter().map(|part| part.parent).collect();
    let mut parts: Vec<Option<[f32; 4]>> = Vec::with_capacity(paths.len());
    for (path, parent) in paths.iter().zip(&parents) {
        parts.push(match given.get(path) {
            Some(v) => Some(numbers::<4>(v).filter(|[s, ..]| (0.01..=64.0).contains(s))?),
            None => parent.and_then(|p| parts[p]),
        });
    }
    let baby_scale = number(&v["scale"]).filter(|n| *n > 0.0 && *n <= 64.0);
    let grown = baby_scale.map_or(1.0, |n| n / scale);
    let rest = v["rest"].as_object().into_iter().flatten();
    Some(Baby {
        parts,
        parents,
        rest: rest
            .filter_map(|(path, v)| Some((paths.iter().position(|p| p == path)?, numbers(v)?)))
            .collect(),
        texture: v["texture"].as_str().and_then(texture_key),
        hook: Transform {
            translation: hook.translation * grown,
            scale: hook.scale * grown,
            ..hook
        },
    })
}

/// The model's lowest drawn point: its largest y, as model y points down.
fn lowest(model: &geom::BakedModel, parts: &[PartState]) -> Option<f32> {
    let mut posed = Vec::new();
    model.pose_parts(parts, Mat4::IDENTITY, &mut posed);
    model
        .parts
        .iter()
        .zip(&posed)
        .filter_map(|(part, pose)| Some((part.arrays()?.positions, pose.mat)))
        .flat_map(|(points, mat)| {
            points
                .iter()
                .map(move |p| mat.transform_point3(Vec3::from(*p)).y)
        })
        .reduce(f32::max)
}

/// A `layers` entry; `paths` gets each part's path by its [`PartId`], which
/// `geom::bake` gives in the same parent-first order.
fn parse_layer(v: &Value, paths: &mut Vec<String>) -> Option<LayerDef> {
    let [w, h] = numbers::<2>(&v["tex"])?;
    let size = |n: f32| (1.0..=MAX_TEXTURE as f32).contains(&n).then_some(n as u32);
    let mut cubes = 0;
    let root = parse_part(&v["root"], "", 0, paths, &mut cubes)?;
    (cubes > 0).then_some(())?;
    Some(LayerDef::create(
        MeshDef::from_root(root),
        size(w)?,
        size(h)?,
    ))
}

fn parse_part(
    v: &Value,
    path: &str,
    depth: usize,
    paths: &mut Vec<String>,
    cubes: &mut usize,
) -> Option<PartDef> {
    if depth > MAX_DEPTH || paths.len() >= MAX_PARTS || !v.is_object() {
        return None;
    }
    paths.push(path.to_owned());
    let pose = match &v["pose"] {
        Value::Null => PartPose::ZERO,
        pose => {
            let [x, y, z, x_rot, y_rot, z_rot] = numbers(pose)?;
            PartPose::offset_rotation(x, y, z, x_rot, y_rot, z_rot)
        }
    };
    let mut boxes = Vec::new();
    for cube in v["cubes"].as_array().into_iter().flatten() {
        *cubes += 1;
        if *cubes > MAX_CUBES {
            return None;
        }
        boxes.push(parse_cube(cube)?);
    }
    let mut children = Vec::new();
    for (name, child) in v["children"].as_object().into_iter().flatten() {
        let path = match path {
            "" => name.clone(),
            _ => format!("{path}/{name}"),
        };
        let child = parse_part(child, &path, depth + 1, paths, cubes)?;
        children.push((name.clone(), child));
    }
    Some(PartDef::from_parts(boxes, pose, children))
}

fn parse_cube(v: &Value) -> Option<CubeDef> {
    let grow = match &v["grow"] {
        Value::Null => [0.0; 3],
        grow => numbers(grow)?,
    };
    let faces = match v["faces"].as_array() {
        None => Faces::ALL,
        Some(names) => {
            let mut faces = Faces::of(&[]);
            for name in names {
                faces.insert(match name.as_str()? {
                    "down" => Direction::Down,
                    "up" => Direction::Up,
                    "north" => Direction::North,
                    "south" => Direction::South,
                    "west" => Direction::West,
                    "east" => Direction::East,
                    _ => return None,
                });
            }
            faces
        }
    };
    Some(CubeDef {
        tex: numbers(&v["uv"])?,
        origin: numbers(&v["o"])?,
        size: numbers(&v["size"])?,
        grow: Grow(grow[0], grow[1], grow[2]),
        mirror: v["mirror"].as_bool().unwrap_or(false),
        tex_scale: match &v["tex_scale"] {
            Value::Null => [1.0, 1.0],
            scale => numbers::<2>(scale).filter(|s| s.iter().all(|n| *n >= 0.01))?,
        },
        faces,
    })
}

/// A `motion` entry against the layer's own pose. A part or sample that
/// doesn't read stays still.
fn motion(v: &Value, paths: &[String], initial: &[PartState]) -> Motion {
    let id = |path: &str| paths.iter().position(|p| p == path);
    let samples = |v: &Value| -> Vec<(PartId, Sample)> {
        v.as_object()
            .into_iter()
            .flatten()
            .filter_map(|(path, v)| Some((id(path)?, numbers(v)?)))
            .collect()
    };
    let rest = samples(&v["rest"]);
    let mut from: Vec<Sample> = initial.iter().map(sample_of).collect();
    for (part, sample) in &rest {
        from[*part] = *sample;
    }
    let minus_rest = |part: PartId, s: Sample| std::array::from_fn(|i| s[i] - from[part][i]);
    let turned = |v: &Value| -> Vec<(PartId, Sample)> {
        samples(v)
            .into_iter()
            .map(|(part, s)| (part, minus_rest(part, s)))
            .collect()
    };
    let cycle = |v: &Value, period: &str| -> Cycle {
        let Some(period) = number(&v[period]).filter(|p| *p > 0.0) else {
            return Cycle::default();
        };
        let parts = v["parts"].as_object().into_iter().flatten();
        Cycle {
            period,
            parts: parts
                .filter_map(|(path, v)| {
                    let part = id(path)?;
                    let list = v.as_array()?;
                    if list.is_empty() || list.len() > MAX_SAMPLES {
                        return None;
                    }
                    let steps: Option<Vec<Sample>> = list
                        .iter()
                        .map(|v| Some(minus_rest(part, numbers(v)?)))
                        .collect();
                    Some((part, steps?))
                })
                .collect(),
        }
    };
    Motion {
        walk: cycle(&v["walk"], "period"),
        idle: cycle(&v["idle"], "ticks"),
        yaw: turned(&v["head_yaw"]),
        pitch: turned(&v["head_pitch"]),
        rest,
    }
}

fn sample_of(p: &PartState) -> Sample {
    [
        p.x, p.y, p.z, p.x_rot, p.y_rot, p.z_rot, p.x_scale, p.y_scale, p.z_scale,
    ]
}

fn add(part: &mut PartState, s: &Sample, amount: f32) {
    let s = s.map(|n| n * amount);
    part.offset_pos(s[0], s[1], s[2]);
    part.offset_rotation(s[3], s[4], s[5]);
    part.offset_scale(s[6], s[7], s[8]);
}

impl Cycle {
    fn apply(&self, parts: &mut [PartState], at: f32, amount: f32) {
        if self.parts.is_empty() || amount == 0.0 {
            return;
        }
        let turn = (at / self.period).rem_euclid(1.0);
        for (part, steps) in &self.parts {
            let at = turn * steps.len() as f32;
            let step = at as usize % steps.len();
            let next = (step + 1) % steps.len();
            let mix = at.fract();
            add(&mut parts[*part], &steps[step], amount * (1.0 - mix));
            add(&mut parts[*part], &steps[next], amount * mix);
        }
    }
}

impl Motion {
    fn apply(&self, parts: &mut [PartState], st: &EntityState, baby: &[(PartId, Sample)]) {
        for (part, s) in self.rest.iter().chain(baby) {
            let p = &mut parts[*part];
            p.set_pos(s[0], s[1], s[2]);
            p.set_rotation(s[3], s[4], s[5]);
            [p.x_scale, p.y_scale, p.z_scale] = [s[6], s[7], s[8]];
        }
        self.walk.apply(parts, st.walk_pos, st.walk_speed.min(1.0));
        self.idle.apply(parts, st.age_ticks, 1.0);
        for (part, s) in &self.yaw {
            add(&mut parts[*part], s, st.y_rot / HEAD_STEP);
        }
        for (part, s) in &self.pitch {
            add(&mut parts[*part], s, st.x_rot / HEAD_STEP);
        }
    }
}

impl Baby {
    /// Moves each part as if its scale and offset came after its whole
    /// matrix, by its own pose alone: children go along with their parent.
    fn shrink(&self, parts: &mut [PartState]) {
        let mut adult: Vec<Mat4> = Vec::with_capacity(parts.len());
        for (i, part) in parts.iter_mut().enumerate() {
            let parent = self.parents[i];
            let above = parent.map_or(Mat4::IDENTITY, |p| adult[p]);
            adult.push(above * part.transform().to_matrix());
            let Some([scale, x, y, z]) = self.parts[i] else {
                part.skip_draw = true;
                continue;
            };
            let [up_scale, up_x, up_y, up_z] =
                parent.and_then(|p| self.parts[p]).unwrap_or(FULL_SIZE);
            let scale = scale / up_scale;
            let offset = (Vec3::new(x, y, z) - Vec3::new(up_x, up_y, up_z)) / up_scale;
            // The parent's own offset, scaled about the model's origin.
            let at = above.w_axis.truncate() * 16.0;
            let offset = above
                .inverse()
                .transform_vector3(at * (scale - 1.0) + offset);
            if !offset.is_finite() {
                // Its parent is scaled away, and so is it.
                continue;
            }
            let pos = Vec3::new(part.x, part.y, part.z) * scale + offset;
            part.set_pos(pos.x, pos.y, pos.z);
            part.x_scale *= scale;
            part.y_scale *= scale;
            part.z_scale *= scale;
        }
    }
}

const FULL_SIZE: [f32; 4] = [1.0, 0.0, 0.0, 0.0];

impl Variant {
    fn pick(&self, data: &Value) -> Option<usize> {
        let value = &data[&self.data];
        let value = match (self.bit, value) {
            (Some(bit), v) => (v.as_i64()? & bit != 0).to_string(),
            (None, Value::String(s)) => s.clone(),
            (None, Value::Null) => return None,
            (None, v) => v.to_string(),
        };
        let mut looks = self.looks.iter();
        looks.position(|look| look.there && look.value == value)
    }
}

impl Entity {
    pub fn pose(&self, parts: &mut [PartState], st: &EntityState) {
        let baby = self.baby.as_ref().filter(|_| st.extras.is_baby);
        self.motion
            .apply(parts, st, baby.map_or(&[], |b| b.rest.as_slice()));
        if let Some(baby) = baby {
            baby.shrink(parts);
        }
    }

    /// Which texture its synced data picks: 0 the type's own, then every
    /// variant's in order.
    pub fn look(&self, data: &Value) -> usize {
        let mut before = 1;
        for variant in &self.variants {
            if let Some(i) = variant.pick(data) {
                return before + i;
            }
            before += variant.looks.len();
        }
        0
    }

    pub fn texture(&self, st: &EntityState) -> &str {
        let baby = self.baby.as_ref().filter(|_| st.extras.is_baby);
        if let Some(texture) = baby.and_then(|b| b.texture.as_deref()) {
            return texture;
        }
        let look = self.looks().nth(st.extras.look.modded.wrapping_sub(1));
        look.map_or(&self.texture, |look| &look.texture)
    }

    fn looks(&self) -> impl Iterator<Item = &Look> {
        self.variants.iter().flat_map(|v| &v.looks)
    }

    /// Its variants' own models.
    pub fn models(&self) -> impl Iterator<Item = &Arc<Entity>> {
        self.looks().filter_map(|look| look.model.as_ref())
    }

    /// Whether this model, of the type and its variants', is the one to draw.
    pub fn drawn_for(&self, st: &EntityState) -> bool {
        let look = st.extras.look.modded;
        match self.only {
            Some(only) => only == look,
            None => {
                let look = self.looks().nth(look.wrapping_sub(1));
                look.is_none_or(|look| look.model.is_none())
            }
        }
    }

    fn add_variants<'a>(&mut self, v: &'a Value, layer: impl Fn(&str) -> Option<&'a Value>) {
        let own = v["layer"].as_str().and_then(&layer);
        let (mut looks, mut models) = (0, 0);
        let list = v["variants"].as_array().into_iter().flatten();
        for variant in list.take(MAX_VARIANTS) {
            let Some(data) = variant["data"].as_u64() else {
                continue;
            };
            let mut read = Vec::new();
            for (value, look) in entries(&variant["values"]) {
                let Some(texture) = look["texture"].as_str().and_then(texture_key) else {
                    continue;
                };
                let other = match look["layer"].as_str() {
                    None => None,
                    Some(key) => match layer(key) {
                        None => continue,
                        // A wood's layer, say, shaped like the others'.
                        found if found == own => None,
                        Some(found) => Some(found),
                    },
                };
                if looks == MAX_LOOKS || (other.is_some() && models == MAX_MODELS) {
                    break;
                }
                let model = match other {
                    None => None,
                    Some(other) => {
                        let Some(mut model) = entity(v, other) else {
                            continue;
                        };
                        model.only = Some(looks + 1);
                        model.texture.clone_from(&texture);
                        model.keep_own_pose(self);
                        models += 1;
                        Some(Arc::new(model))
                    }
                };
                looks += 1;
                read.push(Look {
                    value: value.clone(),
                    texture,
                    model,
                    there: true,
                });
            }
            self.variants.push(Variant {
                data: data.to_string(),
                bit: variant["bit"].as_i64(),
                looks: read,
            });
        }
    }

    /// `motion` was sampled on `of`'s model: a part it leaves at rest there
    /// keeps this model's own pose.
    fn keep_own_pose(&mut self, of: &Entity) {
        let (model, theirs) = (geom::bake(&self.layer), geom::bake(&of.layer));
        let moved: HashSet<&str> = of
            .motion
            .rest
            .iter()
            .filter(|(part, sample)| {
                let still = sample_of(&PartState::from(theirs.parts[*part].initial));
                still.iter().zip(sample).any(|(a, b)| (a - b).abs() > 1e-3)
            })
            .map(|(part, _)| theirs.parts[*part].name.as_str())
            .collect();
        self.motion
            .rest
            .retain(|(part, _)| moved.contains(model.parts[*part].name.as_str()));
    }

    /// Leaves out each look and baby texture that `there`, given the sheet's
    /// size too, says isn't.
    fn keep_textures(&mut self, there: &impl Fn(&str, &LayerDef) -> bool) {
        for look in self.variants.iter_mut().flat_map(|v| &mut v.looks) {
            let layer = look.model.as_ref().map_or(&self.layer, |m| &m.layer);
            look.there = there(&look.texture, layer);
            if let Some(model) = look.model.as_mut().and_then(Arc::get_mut) {
                model.keep_textures(there);
            }
        }
        if let Some(baby) = &mut self.baby {
            let texture = baby.texture.take();
            baby.texture = texture.filter(|texture| there(texture, &self.layer));
        }
    }

    pub fn root(&self, st: &EntityState) -> RootPose {
        let mut hook = self.hook;
        if let Some(baby) = self.baby.as_ref().filter(|_| st.extras.is_baby) {
            hook = baby.hook;
        } else if st.extras.is_baby {
            // An older package, or a baby that couldn't be measured.
            hook.translation *= 0.5;
            hook.scale *= 0.5;
        }
        RootPose {
            hook,
            ..default_root(st)
        }
    }

    /// Its synced flag, for a model with a baby form.
    pub fn is_baby(&self, data: &Value) -> bool {
        let flag = self.baby_data.as_ref().map(|index| &data[index]);
        self.living && flag.and_then(Value::as_bool) == Some(true)
    }

    /// `LivingEntity`'s synced health.
    pub fn health(&self, data: &Value) -> f32 {
        let health = data["9"].as_f64().filter(|_| self.living);
        health.map_or(1.0, |v| v as f32)
    }
}

fn find(name: &str) -> Option<Arc<Entity>> {
    DUMPED.read().as_ref()?.entities.get(name).cloned()
}

/// Whether `client.json` draws a modded entity type.
pub fn draws(name: &str) -> bool {
    find(name).is_some()
}

/// A tracked entity's looks, if it's a modded one a package describes.
pub fn of_entity(id: i32) -> Option<Arc<Entity>> {
    let raw = *crate::client::tracking::modded_entity_types()
        .lock()
        .unwrap()
        .get(&id)?;
    find(crate::protocol::modded_entity(raw)?)
}

/// Every described type whose texture is there; the rest go back to their
/// placeholder. Asked once the packages' assets are mounted.
pub fn take_drawable() -> Vec<(String, Arc<Entity>)> {
    let mut guard = DUMPED.write();
    let Some(dumped) = guard.as_mut() else {
        return Vec::new();
    };
    dumped.entities.retain(|name, entity| {
        // Another shape than the model's sheet (a chest boat's texture on a
        // boat's model) would only draw garbled.
        let there = |texture: &str, layer: &LayerDef| {
            crate::platform::assets::open_image(super::texture_file(texture)).is_ok_and(|i| {
                let across = u64::from(i.width()) * u64::from(layer.tex_h);
                across == u64::from(i.height()) * u64::from(layer.tex_w)
            })
        };
        let found = there(&entity.texture, &entity.layer);
        let (w, h) = (entity.layer.tex_w, entity.layer.tex_h);
        // Nothing else holds it this early.
        if let Some(entity) = Arc::get_mut(entity) {
            entity.keep_textures(&there);
        }
        if !found {
            crate::log_warn!("mods", "{name}: no texture {} of {w}x{h}", entity.texture);
        }
        found
    });
    let entities = dumped.entities.iter();
    entities.map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// A block entity type's chest or sign, unless a plugin draws it.
pub fn block(block_entity: &str) -> Option<Arc<BlockLook>> {
    let look = DUMPED.read().as_ref()?.blocks.get(block_entity).cloned()?;
    (!crate::modapi::replaces_block_model(block_entity)).then_some(look)
}

pub fn has_blocks() -> bool {
    DUMPED.read().as_ref().is_some_and(|d| !d.blocks.is_empty())
}

/// The chest texture for a modded item's model (`ns:item/oak_chest`), when
/// its mod draws the item in code and its block is a chest.
pub fn chest_item(model: &str) -> Option<String> {
    let (ns, path) = model.split_once(':')?;
    let item = format!("{ns}:{}", path.strip_prefix("item/")?);
    if !DUMPED.read().as_ref()?.coded_items.contains(&item) {
        return None;
    }
    let look = block(crate::blocks::modded::block_entity_of(&item)?)?;
    let texture = look.texture(&item).unwrap_or("entity/chest/normal");
    look.sign.is_none().then(|| texture.to_owned())
}

/// A sign's look on files the vanilla assets have, for renderer tests.
#[cfg(test)]
pub(crate) fn test_sign() -> BlockLook {
    let board = serde_json::json!({"o": [-12, -14, -1], "size": [24, 12, 2], "uv": [0, 0]});
    let stick = serde_json::json!({"o": [-1, -2, -1], "size": [2, 14, 2], "uv": [0, 14]});
    let layers = serde_json::json!({"wood:sign/ash#main": {"tex": [64, 32], "root": {"children": {
        "sign": {"cubes": [board]}, "stick": {"cubes": [stick]}}}}});
    let entry = serde_json::json!({"base": "sign", "layers": ["wood:sign/ash#main"],
        "textures": {"single": "minecraft:textures/entity/chest/normal.png"}});
    block_look(&entry, &layers).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entities::{Geom, Registry, RenderSpec, RootHook};
    use serde_json::json;

    /// `WolfModel`'s adult layer, as the converter writes it.
    fn wolf() -> Value {
        let leg = |mirror: bool, x: f32, z: f32| {
            json!({"pose": [x, 16, z, 0, 0, 0],
                "cubes": [{"o": [0, 0, -1], "size": [2, 8, 2], "uv": [0, 18], "mirror": mirror}]})
        };
        let up = std::f32::consts::FRAC_PI_2;
        json!({"tex": [64, 32], "root": {"children": {
            "head": {"pose": [-1, 13.5, -7, 0, 0, 0], "children": {"real_head": {"cubes": [
                {"o": [-2, -3, -2], "size": [6, 6, 4], "uv": [0, 0]},
                {"o": [-2, -5, 0], "size": [2, 2, 1], "uv": [16, 14], "grow": [0, 0, 0]},
                {"o": [2, -5, 0], "size": [2, 2, 1], "uv": [16, 14]},
                {"o": [-0.5, -0.001, -5], "size": [3, 3, 4], "uv": [0, 10],
                 "faces": ["down", "up", "north", "south", "west", "east"]}]}}},
            "body": {"pose": [0, 14, 2, up, 0, 0],
                "cubes": [{"o": [-3, -2, -3], "size": [6, 9, 6], "uv": [18, 14]}]},
            "upper_body": {"pose": [-1, 14, -3, up, 0, 0],
                "cubes": [{"o": [-3, -3, -3], "size": [8, 6, 7], "uv": [21, 0]}]},
            "right_hind_leg": leg(true, -2.5, 7.0),
            "left_hind_leg": leg(false, 0.5, 7.0),
            "right_front_leg": leg(true, -2.5, -4.0),
            "left_front_leg": leg(false, 0.5, -4.0),
            "tail": {"pose": [-1, 12, 8, 0.62831855, 0, 0], "children": {"real_tail": {
                "cubes": [{"o": [0, 0, -1], "size": [2, 8, 2], "uv": [9, 18]}]}}}
        }}})
    }

    fn type_entry() -> Value {
        json!({
            "renderer": ["a.b.ZombieWolfRenderer", "net.minecraft.client.renderer.entity.MobRenderer",
                "net.minecraft.client.renderer.entity.LivingEntityRenderer"],
            "model": ["a.b.ZombieWolfModel", "net.minecraft.client.model.ColorableAgeableListModel"],
            "layer": "pets:zombie_wolf#main",
            "texture": "pets:textures/entity/zombie_wolf.png",
            "scale": 2.0, "shadow": 0.5
        })
    }

    fn state() -> EntityState {
        EntityState::with_extras(0, EntityKind::Marker, Extras::default())
    }

    fn package(doc: &Value) -> (Dumped, HashSet<String>) {
        parse(&[("pets.torchmod".to_owned(), doc.to_string())])
    }

    #[test]
    fn a_dumped_wolf_bakes_the_client_s_own_wolf() {
        let doc = json!({"layers": {"pets:zombie_wolf#main": wolf()},
            "entities": {"pets:zombie_wolf": type_entry()}});
        let (dumped, _) = package(&doc);
        let entity = &dumped.entities["pets:zombie_wolf"];
        assert_eq!(entity.texture, "pets:entity/zombie_wolf");
        assert!(entity.living && entity.baby_data.is_some());
        assert_eq!(entity.shadow, 0.5);
        let ours = geom::bake(&crate::entities::models::animals::wolf::layer());
        let theirs = geom::bake(&entity.layer);
        assert_eq!(ours.tex_size, theirs.tex_size);
        assert_eq!(ours.parts.len(), theirs.parts.len());
        for part in &ours.parts {
            let other = &theirs.parts[theirs.id(&part.name)];
            assert_eq!(part.initial, other.initial, "{}", part.name);
            let parent =
                |m: &geom::BakedModel, p: Option<PartId>| p.map(|p| m.parts[p].name.clone());
            assert_eq!(parent(&ours, part.parent), parent(&theirs, other.parent));
            match (part.arrays(), other.arrays()) {
                (Some(a), Some(b)) => {
                    assert_eq!(a.positions, b.positions, "{}", part.name);
                    assert_eq!(a.normals, b.normals, "{}", part.name);
                    assert_eq!(a.uvs, b.uvs, "{}", part.name);
                    assert_eq!(a.indices, b.indices, "{}", part.name);
                }
                (a, b) => assert_eq!(a.is_some(), b.is_some(), "{}", part.name),
            }
        }
    }

    #[test]
    fn motion_adds_walk_idle_and_head_to_the_rest_pose() {
        let mut entry = type_entry();
        let still = [0.0, 16.0, 0.0, 0.1, 0.0, 0.0, 1.0, 1.0, 1.0];
        let with_x_rot = |x_rot: f32| {
            let mut s = still;
            s[3] = x_rot;
            s
        };
        // A quarter turn per step.
        let swing = [with_x_rot(0.5), still, with_x_rot(-0.3), still];
        let head_rest = [-1.0, 13.5, -7.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        let mut turned = head_rest;
        turned[4] = 0.6;
        let mut raised = still;
        raised[1] = 18.0;
        entry["motion"] = json!({
            "rest": {"left_hind_leg": still, "head": head_rest, "no/such/part": still},
            "walk": {"period": 8.0, "parts": {"left_hind_leg": swing, "gone": swing}},
            "head_yaw": {"head": turned},
            "idle": {"ticks": 2, "parts": {"left_hind_leg": [still, raised]}}
        });
        let entity = entity(&entry, &wolf()).unwrap();
        let model = geom::bake(&entity.layer);
        let (leg, head) = (model.id("left_hind_leg"), model.id("head"));
        let pose = |walk_pos: f32, walk_speed: f32, y_rot: f32, age_ticks: f32| {
            let mut parts = model.rest_pose();
            let st = EntityState {
                walk_pos,
                walk_speed,
                y_rot,
                age_ticks,
                ..state()
            };
            entity.pose(&mut parts, &st);
            parts
        };
        let near = |a: f32, b: f32| assert!((a - b).abs() < 1e-5, "{a} is not {b}");
        let parts = pose(0.0, 0.0, 0.0, 0.0);
        assert_eq!(sample_of(&parts[leg]), still);
        assert_eq!(sample_of(&parts[head]), head_rest);
        // Step 0 at half the amount: rest + 0.5 * (0.5 - 0.1).
        near(pose(0.0, 0.5, 0.0, 0.0)[leg].x_rot, 0.3);
        // Halfway from step 2 to step 3, and a whole period on.
        near(pose(5.0, 1.0, 0.0, 0.0)[leg].x_rot, -0.1);
        near(pose(13.0, 1.0, 0.0, 0.0)[leg].x_rot, -0.1);
        near(pose(0.0, 0.0, -15.0, 0.0)[head].y_rot, -0.3);
        near(pose(0.0, 0.0, 0.0, 1.0)[leg].y, 18.0);
        // Together they add up.
        let all = pose(0.0, 1.0, 30.0, 1.5);
        near(all[leg].x_rot, 0.5);
        near(all[leg].y, 17.0);
        near(all[head].y_rot, 0.6);
    }

    #[test]
    fn a_living_model_stands_as_vanilla_s_and_a_baby_is_half_as_large() {
        let mut entry = type_entry();
        let living = entity(&entry, &wolf()).unwrap();
        let mut st = state();
        assert_eq!(
            living.root(&st).hook,
            Transform::from_scale(Vec3::splat(2.0))
        );
        st.extras.shared_mut().is_baby = true;
        assert_eq!(living.root(&st).hook.scale, Vec3::ONE);
        assert!(living.is_baby(&json!({"16": true})));
        assert!(!living.is_baby(&json!({"16": 1})));
        assert_eq!(living.health(&json!({"9": 0.0})), 0.0);
        assert_eq!(living.health(&Value::Null), 1.0);

        // A model no living renderer draws, its feet away from 24: they
        // still touch the ground.
        entry["renderer"] = json!(["a.b.StatueRenderer"]);
        let mut layer = wolf();
        layer["root"]["pose"] = json!([0, 5, 0, 0, 0, 0]);
        let other = entity(&entry, &layer).unwrap();
        let model = geom::bake(&other.layer);
        let bottom = lowest(&model, &model.rest_pose()).unwrap();
        let feet =
            other
                .root(&state())
                .hook
                .transform_point(Vec3::new(0.0, bottom + MODEL_Y_OFFSET, 0.0));
        assert!(feet.y.abs() < 1e-5, "{feet}");
    }

    #[test]
    fn a_measured_baby_shrinks_by_part() {
        let mut entry = type_entry();
        let tail_rest = [-1.0, 11.0, 8.0, 0.4, 0.0, 0.0, 1.0, 1.0, 1.0];
        entry["ageable"] = json!(true);
        entry["baby_data"] = json!(18);
        entry["baby"] = json!({
            "parts": {"": [0.5, 0, 12, 0], "head": [0.75, 0, 4, 1], "head/real_head": [1.5, 1, 2, 3]},
            "scale": 1.0, "texture": "pets:textures/entity/pup.png",
            "rest": {"tail": tail_rest}
        });
        let pup = entity(&entry, &wolf()).unwrap();
        assert!(pup.is_baby(&json!({"18": true})) && !pup.is_baby(&json!({"16": true})));
        let mut st = state();
        assert_eq!(pup.texture(&st), "pets:entity/zombie_wolf");
        st.extras.shared_mut().is_baby = true;
        assert_eq!(pup.texture(&st), "pets:entity/pup");
        assert_eq!(pup.root(&st).hook.scale, Vec3::ONE, "its own scale");

        let model = geom::bake(&pup.layer);
        let posed = |parts: &[PartState]| {
            let mut out = Vec::new();
            model.pose_parts(parts, Mat4::IDENTITY, &mut out);
            out
        };
        let mut adult = model.rest_pose();
        adult[model.id("head")].x_rot = 0.7;
        adult[model.id("body")].y_scale = 2.0;
        let mut baby = adult.clone();
        pup.baby.as_ref().unwrap().shrink(&mut baby);
        let (adult, baby) = (posed(&adult), posed(&baby));
        for (part, [s, x, y, z]) in [
            ("body", [0.5, 0.0, 12.0, 0.0]),
            ("real_tail", [0.5, 0.0, 12.0, 0.0]),
            ("head", [0.75, 0.0, 4.0, 1.0]),
            ("real_head", [1.5, 1.0, 2.0, 3.0]),
        ] {
            let i = model.id(part);
            let after = Mat4::from_translation(Vec3::new(x, y, z) / 16.0)
                * Mat4::from_scale(Vec3::splat(s));
            let want = after * adult[i].mat;
            assert!(baby[i].mat.abs_diff_eq(want, 1e-5), "{part}");
        }
        let mut parts = model.rest_pose();
        pup.pose(&mut parts, &st);
        assert_eq!(parts[model.id("tail")].x_rot, 0.4);

        // Only the head is a baby's: the rest isn't drawn.
        entry["baby"]["parts"] = json!({"head": [1, 0, 0, 0]});
        let pup = entity(&entry, &wolf()).unwrap();
        let mut parts = model.rest_pose();
        pup.pose(&mut parts, &st);
        assert!(parts[model.id("body")].skip_draw);
        assert!(!parts[model.id("real_head")].skip_draw);
        // Parts that don't read: halved, as without any.
        entry["baby"]["parts"] = json!({"head": [0, 0, 0, 0]});
        let pup = entity(&entry, &wolf()).unwrap();
        assert!(pup.baby.is_none());
        assert_eq!(pup.root(&st).hook.scale, Vec3::ONE);
    }

    #[test]
    fn synced_data_picks_the_texture() {
        let look = |texture: &str| json!({"texture": format!("pets:textures/{texture}.png")});
        let mut entry = type_entry();
        let mut same = look("same");
        same["layer"] = json!("pets:copy#main");
        let mut other = look("other");
        other["layer"] = json!("pets:other#main");
        entry["variants"] = json!([
            {"data": 17, "values": {"3": look("three"), "red": look("red"), "4": other, "5": same}},
            {"data": 18, "bit": 2, "values": {"true": look("flag")}},
            {"values": {"1": look("no_field")}}
        ]);
        let mut changed = wolf();
        changed["tex"] = json!([64, 64]);
        let doc = json!({"entities": {"pets:zombie_wolf": entry}, "layers": {
            "pets:zombie_wolf#main": wolf(), "pets:copy#main": wolf(), "pets:other#main": changed}});
        let (mut dumped, _) = package(&doc);
        let mut entity = dumped.entities.remove("pets:zombie_wolf").unwrap();
        let picked = |entity: &Entity, data: Value| {
            let mut st = state();
            st.extras.shared_mut().look.modded = entity.look(&data);
            entity.texture(&st).to_owned()
        };
        assert_eq!(picked(&entity, json!({"17": 3})), "pets:three");
        assert_eq!(picked(&entity, json!({"17": "red", "18": 2})), "pets:red");
        assert_eq!(picked(&entity, json!({"17": 5})), "pets:same");
        assert_eq!(picked(&entity, json!({"17": 0, "18": 6})), "pets:flag");
        // Its own model, drawn in place of the type's.
        let other = entity.models().next().unwrap().clone();
        assert_eq!(entity.models().count(), 1);
        assert_eq!(
            (other.texture.as_str(), other.layer.tex_h),
            ("pets:other", 64)
        );
        let mut st = state();
        for (data, others) in [
            (json!({"17": 4}), true),
            (json!({"17": 3}), false),
            (Value::Null, false),
        ] {
            st.extras.shared_mut().look.modded = entity.look(&data);
            assert_eq!(
                (entity.drawn_for(&st), other.drawn_for(&st)),
                (!others, others)
            );
        }
        for own in [
            json!({"17": 99}),
            json!({"17": [3]}),
            json!({"18": 1}),
            json!({"18": "2"}),
            Value::Null,
        ] {
            assert_eq!(picked(&entity, own), "pets:entity/zombie_wolf");
        }
        let held = Arc::get_mut(&mut entity).unwrap();
        held.keep_textures(&|t: &str, _: &LayerDef| t != "pets:red");
        assert_eq!(
            picked(&entity, json!({"17": "red"})),
            "pets:entity/zombie_wolf"
        );
        assert_eq!(picked(&entity, json!({"18": 2})), "pets:flag");
    }

    #[test]
    fn a_cube_s_texture_scale_reads() {
        let cube = |scale: Value| {
            parse_cube(
                &json!({"o": [0, 0, 0], "size": [1, 1, 1], "uv": [0, 0], "tex_scale": scale}),
            )
        };
        assert_eq!(cube(json!([0.5, 2])).unwrap().tex_scale, [0.5, 2.0]);
        assert_eq!(cube(Value::Null).unwrap().tex_scale, [1.0, 1.0]);
        assert!(cube(json!([0, 1])).is_none());
    }

    #[test]
    fn a_plugin_or_a_geckolib_model_comes_before_client_json() {
        let entity = Arc::new(entity(&type_entry(), &wolf()).unwrap());
        let mut registry = Registry::build();
        assert!(!registry.has_modded());
        let before = registry.specs.len();
        for _ in 0..2 {
            registry.add_modded("pets:zombie_wolf".into(), || {
                vec![RenderSpec::dumped("pets:zombie_wolf", entity.clone())]
            });
        }
        assert_eq!(registry.specs.len(), before + 1, "added once");
        assert_eq!(
            registry.specs_for_modded("pets:zombie_wolf", false),
            Some(&[before][..])
        );
        assert_eq!(registry.specs_for_modded("pets:zombie_wolf", true), None);
        assert_eq!(registry.specs_for_modded("pets:other", false), None);
        let spec = &registry.specs[before];
        assert!(matches!(spec.root, RootHook::Dumped(_)));
        let Geom::Model(model) = &spec.geom else {
            panic!("a model")
        };
        assert_eq!((model.texture)(&state()), "pets:entity/zombie_wolf");
        assert_eq!((model.layer)().tex_w, 64);
    }

    #[test]
    fn hostile_layers_are_refused() {
        let cube = json!({"o": [0, 0, 0], "size": [1, 1, 1], "uv": [0, 0]});
        let layer = |root: Value| json!({"tex": [64, 32], "root": root});
        let reads = |v: &Value| parse_layer(v, &mut Vec::new()).is_some();
        assert!(reads(&layer(json!({"cubes": [cube]}))));
        // Nothing to draw, no such texture size, a flood of cubes or parts.
        assert!(!reads(&layer(json!({}))));
        assert!(!reads(&layer(json!([]))));
        assert!(!reads(&json!({"tex": [0, 32], "root": {"cubes": [cube]}})));
        assert!(!reads(
            &json!({"tex": [1e5, 32], "root": {"cubes": [cube]}})
        ));
        assert!(!reads(&layer(
            json!({"cubes": vec![cube.clone(); MAX_CUBES + 1]})
        )));
        let many: serde_json::Map<String, Value> = (0..MAX_PARTS)
            .map(|i| (i.to_string(), json!({"cubes": [cube]})))
            .collect();
        assert!(!reads(&layer(json!({"children": many}))));
        let mut deep = json!({"cubes": [cube]});
        for _ in 0..=MAX_DEPTH {
            deep = json!({"children": {"a": deep}});
        }
        assert!(!reads(&layer(deep)));
        // Numbers past any model, and what isn't one.
        for (key, bad) in [
            ("o", json!([0, 1e300, 0])),
            ("o", json!([0, 0])),
            ("size", json!([1, null, 1])),
            ("size", json!(["1", 1, 1])),
            ("uv", json!([0, -1e39])),
            ("grow", json!([0, 0, {}])),
            ("faces", json!(["sideways"])),
        ] {
            let mut cube = cube.clone();
            cube[key] = bad;
            assert!(!reads(&layer(json!({"cubes": [cube]}))), "{cube}");
        }
    }

    #[test]
    fn a_bad_entry_only_loses_itself() {
        // JSON has no NaN, and serde refuses what overflows a double.
        for text in ["", "[]", "{\"entities\": 1e999}", "{\"entities\": NaN}"] {
            assert!(parse(&[("x".into(), text.into())]).0.entities.is_empty());
        }
        assert!(
            parse(&[("x".into(), "[".repeat(100_000))])
                .0
                .entities
                .is_empty()
        );
        let mut still = type_entry();
        still["motion"] = json!({
            "rest": [], "head_yaw": {"head": [1, 2]}, "idle": {"ticks": 0, "parts": {}},
            "walk": {"period": 8, "parts": {"head": [], "body": [[1e300, 0, 0, 0, 0, 0, 1, 1, 1]]}}
        });
        still["scale"] = json!(-4);
        let mut no_layer = type_entry();
        no_layer["layer"] = json!("pets:none#main");
        let mut outside = type_entry();
        outside["texture"] = json!("pets:textures/../../secret.png");
        let doc = json!({"layers": {"pets:zombie_wolf#main": wolf()}, "entities": {
            "pets:still": still, "pets:no_layer": no_layer, "pets:outside": outside,
            "pets:null": null}, "block_entities": 3, "render_types": ["x"], "item_renderers": {}});
        let (dumped, translucent) = package(&doc);
        let names: Vec<_> = dumped.entities.keys().collect();
        assert_eq!(names, ["pets:still"]);
        assert!(translucent.is_empty());
        let still = &dumped.entities["pets:still"];
        assert_eq!(still.hook.scale, Vec3::ONE);
        let model = geom::bake(&still.layer);
        let mut parts = model.rest_pose();
        let st = EntityState {
            walk_speed: 1.0,
            walk_pos: 3.0,
            y_rot: 40.0,
            ..state()
        };
        still.pose(&mut parts, &st);
        assert_eq!(parts, model.rest_pose());
    }

    #[test]
    fn a_library_mod_s_layer_serves_another_package() {
        let user = json!({"entities": {"pets:zombie_wolf": type_entry()}}).to_string();
        let library = json!({"layers": {"pets:zombie_wolf#main": wolf()}}).to_string();
        let (dumped, _) = parse(&[("a".into(), user), ("b".into(), library)]);
        assert!(dumped.entities.contains_key("pets:zombie_wolf"));
    }

    #[test]
    fn two_mods_signs_of_vanilla_s_type_both_keep_their_textures() {
        let signs = |ns: &str| {
            let layer = format!("{ns}:sign/wood#main");
            let own = format!("{ns}:wood_sign");
            let texture = format!("{ns}:textures/entity/signs/wood.png");
            let doc = json!({
                "layers": {layer.clone(): wolf()},
                "block_entities": {
                    "minecraft:sign": {"base": "sign", "layers": [layer], "textures": {
                        "single": texture,
                        "blocks": {own: texture, "both:sign": texture, "minecraft:oak_sign": texture}}},
                    "minecraft:chest": {"base": "chest", "textures": {"single": texture}}}
            });
            (format!("{ns}.torchmod"), doc.to_string())
        };
        let (dumped, _) = parse(&[signs("mystic"), signs("beans")]);
        let look = &dumped.blocks["minecraft:sign"];
        let mystic = Some("mystic:entity/signs/wood");
        assert_eq!(look.texture("mystic:wood_sign"), mystic);
        assert_eq!(
            look.texture("beans:wood_sign"),
            Some("beans:entity/signs/wood")
        );
        assert_eq!(look.texture("both:sign"), mystic, "the first wins");
        // Vanilla's own signs and chests stay the client's.
        assert_eq!(look.texture("minecraft:oak_sign"), None);
        assert_eq!(look.texture("oak_sign"), None);
        assert!(!dumped.blocks.contains_key("minecraft:chest"));
    }

    #[test]
    fn chests_and_render_types_read() {
        let doc = json!({
            "block_entities": {
                "wood:chest": {"base": "chest", "textures": {
                    "single": "wood:entity/chest/ash", "left": "wood:textures/entity/chest/ash_left.png",
                    "right": "Wood:Bad"}},
                "wood:sign": {"base": "sign", "layers": ["wood:none#main", "wood:sign/ash#main"],
                    "textures": {"blocks": {"wood:ash_sign": "wood:textures/entity/signs/ash.png"}}},
                "wood:bare": {"base": "sign", "layers": ["wood:sign/ash#main"]},
                "blue:chest": {"layers": ["minecraft:chest#main"]},
                "wood:machine": {"base": null}},
            "layers": {"wood:sign/ash#main": wolf()},
            "render_types": {"wood:pane": "translucent", "wood:leaves": "cutout_mipped", "wood:x": 1},
            "item_renderers": ["wood:ash_chest", 4]
        });
        let (dumped, translucent) = package(&doc);
        let mut names: Vec<_> = dumped.blocks.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["blue:chest", "wood:chest", "wood:sign"]);
        let chest = &dumped.blocks["wood:chest"];
        assert!(chest.sign.is_none());
        assert_eq!(chest.texture("wood:x"), Some("wood:entity/chest/ash"));
        assert_eq!(chest.left.as_deref(), Some("wood:entity/chest/ash_left"));
        assert_eq!(chest.right, None);
        let sign = &dumped.blocks["wood:sign"];
        assert!(!sign.sign.as_ref().unwrap().hanging);
        assert_eq!(sign.texture("wood:ash_sign"), Some("wood:entity/signs/ash"));
        assert_eq!(sign.texture("wood:other_sign"), None);
        assert_eq!(translucent, HashSet::from(["wood:pane".to_owned()]));
        assert_eq!(
            dumped.coded_items,
            HashSet::from(["wood:ash_chest".to_owned()])
        );
        assert_eq!(
            texture_key("minecraft:textures/entity/pig.png").as_deref(),
            Some("entity/pig")
        );
        let file = crate::entities::texture_file("wood:entity/chest/ash");
        assert!(
            file.ends_with("wood/textures/entity/chest/ash.png"),
            "{file:?}"
        );
    }

    /// Every look the packages in `TORCH_PACKAGES` (a folder) hold reads.
    #[test]
    #[ignore = "needs converted packages: TORCH_PACKAGES=<folder>"]
    fn real_packages_read() {
        let dir = std::env::var("TORCH_PACKAGES").expect("TORCH_PACKAGES");
        let mut texts = Vec::new();
        for p in crate::resourcepacks::mods::packages(std::path::Path::new(&dir)) {
            texts.extend(p.client.map(|text| (p.name, text)));
        }
        assert!(!texts.is_empty());
        let (dumped, translucent) = parse(&texts);
        let mut refused = Vec::new();
        for (package, text) in &texts {
            let doc: Value = serde_json::from_str(text).unwrap();
            for (key, layer) in entries(&doc["layers"]) {
                if parse_layer(layer, &mut Vec::new()).is_none() {
                    refused.push(format!("{package}: layer {key}"));
                }
            }
            for (name, v) in entries(&doc["entities"]) {
                if v["layer"].is_null() {
                    continue;
                }
                let Some(entity) = dumped.entities.get(name) else {
                    refused.push(format!("{name}: texture {}", v["texture"]));
                    continue;
                };
                let count = |v: &Value| v.as_object().map_or(0, |m| m.len());
                let (m, raw) = (&entity.motion, &v["motion"]);
                let read = [
                    m.rest.len(),
                    m.walk.parts.len(),
                    m.idle.parts.len(),
                    m.yaw.len(),
                    m.pitch.len(),
                ];
                let held = [
                    count(&raw["rest"]),
                    count(&raw["walk"]["parts"]),
                    count(&raw["idle"]["parts"]),
                    count(&raw["head_yaw"]),
                    count(&raw["head_pitch"]),
                ];
                if read != held {
                    refused.push(format!("{name}: motion {read:?} of {held:?}"));
                }
                let model = geom::bake(&entity.layer);
                let mut parts = model.rest_pose();
                let st = EntityState {
                    walk_pos: 7.3,
                    walk_speed: 1.0,
                    age_ticks: 11.0,
                    ..state()
                };
                entity.pose(&mut parts, &st);
                let bottom = lowest(&model, &parts).unwrap();
                println!(
                    "{name}: {} parts, lowest at {bottom:.2}, {}",
                    parts.len(),
                    entity.texture
                );
                assert!(bottom.is_finite());
            }
        }
        for (name, look) in &dumped.blocks {
            println!(
                "{name}: sign {}, {:?} {:?}",
                look.sign.is_some(),
                look.single,
                look.blocks
            );
        }
        println!(
            "{} translucent, {} coded items",
            translucent.len(),
            dumped.coded_items.len()
        );
        println!("refused:\n{}", refused.join("\n"));
    }

    /// Babies, a second wood's boat and a flag bit, from the same packages.
    #[test]
    #[ignore = "needs converted packages: TORCH_PACKAGES=<folder>"]
    fn real_babies_and_variants_draw() {
        let dir = std::env::var("TORCH_PACKAGES").expect("TORCH_PACKAGES");
        let mut texts = Vec::new();
        for p in crate::resourcepacks::mods::packages(std::path::Path::new(&dir)) {
            texts.extend(p.client.map(|text| (p.name, text)));
        }
        let (dumped, _) = parse(&texts);
        let posed = |entity: &Entity, st: &EntityState| {
            let model = geom::bake(&entity.layer);
            let mut parts = model.rest_pose();
            entity.pose(&mut parts, st);
            let feet = lowest(&model, &parts).unwrap();
            let mut out = Vec::new();
            model.pose_parts(&parts, Mat4::IDENTITY, &mut out);
            (model, out, feet)
        };
        let with = |entity: &Entity, data: Value| {
            let mut st = state();
            let shared = st.extras.shared_mut();
            shared.is_baby = entity.is_baby(&data);
            shared.look.modded = entity.look(&data);
            st
        };
        for (name, head, scale) in [
            (
                "mysticsbiomes:strawberry_cow",
                "head",
                [1.0, 0.0, 10.0, 4.5],
            ),
            ("pet_cemetery:zombie_wolf", "head", [1.0, 0.0, 5.0, 2.0]),
        ] {
            let entity = &dumped.entities[name];
            let baby = with(entity, json!({"16": true}));
            assert!(baby.extras.is_baby, "{name}");
            let (model, adult, feet) = posed(entity, &state());
            let (_, young, young_feet) = posed(entity, &baby);
            assert!(
                (feet - young_feet).abs() < 0.02,
                "{name}: {feet} {young_feet}"
            );
            let head = model.id(head);
            let at = |p: &geom::PosedPart| p.mat.w_axis.truncate() * 16.0;
            let [s, x, y, z] = scale;
            let want = at(&adult[head]) * s + Vec3::new(x, y, z);
            assert!(at(&young[head]).abs_diff_eq(want, 1e-3), "{name}");
            let body = model.id("body");
            let ratio = young[body].mat.x_axis.length() / adult[body].mat.x_axis.length();
            assert!((ratio - 0.5).abs() < 1e-4, "{name}: {ratio}");
        }

        let picked = |name: &str, data: Value| {
            let entity = &dumped.entities[name];
            let st = with(entity, data);
            let drawn: Vec<_> = std::iter::once(entity)
                .chain(entity.models())
                .filter(|m| m.drawn_for(&st))
                .collect();
            assert_eq!(drawn.len(), 1, "{name}: one model");
            let feet = posed(drawn[0], &st).2;
            (drawn[0].texture(&st).to_owned(), drawn[0].layer.tex_h, feet)
        };
        for (name, index, folder, tex_h) in [
            ("mysticsbiomes:boat", "15", "boats", 64),
            ("mysticsbiomes:chest_boat", "11", "boats/chest", 128),
        ] {
            let of = |wood: u32| picked(name, json!({index: wood}));
            let path = |wood: &str| format!("mysticsbiomes:entity/{folder}/{wood}");
            let (texture, h, feet) = of(1);
            assert_eq!((texture, h), (path("black_cherry"), tex_h));
            // A raft: another shape than the boats.
            let (texture, _, raft) = of(5);
            assert_eq!(texture, path("spring"));
            assert!((feet - raft).abs() < 0.3, "{name}: {feet} {raft}");
            assert_eq!(of(99).0, path("strawberry"));
        }
        let otter = |flags: i32| picked("mysticsbiomes:sea_otter", json!({"17": flags})).0;
        assert_eq!(otter(8), "mysticsbiomes:entity/sea_otter/brown_sleep");
        assert_eq!(otter(4 | 8), otter(8));
        assert_eq!(otter(4), "mysticsbiomes:entity/sea_otter/brown");
        let otter = &dumped.entities["mysticsbiomes:sea_otter"];
        let baby = with(otter, json!({"16": true}));
        assert_eq!(
            otter.root(&baby).hook,
            otter.root(&state()).hook,
            "full size"
        );
    }

    #[test]
    fn a_boat_sits_side_on_as_vanilla_s() {
        let mut entry = type_entry();
        entry["renderer"] = json!([
            "a.b.MyBoatRenderer",
            "net.minecraft.client.renderer.entity.BoatRenderer"
        ]);
        entry["scale"] = json!(null);
        let boat = entity(&entry, &wolf()).unwrap();
        // As `sync_entities` places it, against `BoatRenderer`'s own steps.
        let flip = Mat4::from_scale(Vec3::new(-1.0, -1.0, 1.0));
        let ours = flip
            * boat.root(&state()).hook.to_matrix()
            * Mat4::from_translation(Vec3::new(0.0, MODEL_Y_OFFSET, 0.0));
        let vanilla = Mat4::from_translation(Vec3::new(0.0, 0.375, 0.0))
            * flip
            * Mat4::from_rotation_y(FRAC_PI_2);
        assert!(ours.abs_diff_eq(vanilla, 1e-5), "{ours} {vanilla}");
    }
}
