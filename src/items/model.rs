use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use super::json::Json;
use crate::direction::Direction;

pub const DOWN: usize = Direction::Down.index();
pub const UP: usize = Direction::Up.index();
pub const NORTH: usize = Direction::North.index();
pub const SOUTH: usize = Direction::South.index();
pub const WEST: usize = Direction::West.index();
#[allow(
    dead_code,
    reason = "completes the six; the +X face is never named directly"
)]
pub const EAST: usize = Direction::East.index();

pub const DIR_NAMES: [&str; 6] = ["down", "up", "north", "south", "west", "east"];

pub const DIR_SHADE: [f32; 6] = [0.5, 1.0, 0.8, 0.8, 0.6, 0.6];

pub fn dir_by_name(name: &str) -> Option<usize> {
    DIR_NAMES.iter().position(|n| *n == name)
}

pub(crate) const FACE_CORNERS: [[[bool; 3]; 4]; 6] = [
    [
        [false, false, true],
        [false, false, false],
        [true, false, false],
        [true, false, true],
    ],
    [
        [false, true, false],
        [false, true, true],
        [true, true, true],
        [true, true, false],
    ],
    [
        [true, true, false],
        [true, false, false],
        [false, false, false],
        [false, true, false],
    ],
    [
        [false, true, true],
        [false, false, true],
        [true, false, true],
        [true, true, true],
    ],
    [
        [false, true, false],
        [false, false, false],
        [false, false, true],
        [false, true, true],
    ],
    [
        [true, true, true],
        [true, false, true],
        [true, false, false],
        [true, true, false],
    ],
];

pub fn face_positions(from: [f32; 3], to: [f32; 3], dir: usize) -> [[f32; 3]; 4] {
    let mut out = [[0.0f32; 3]; 4];
    for (v, sel) in out.iter_mut().zip(FACE_CORNERS[dir].iter()) {
        for axis in 0..3 {
            v[axis] = if sel[axis] { to[axis] } else { from[axis] };
        }
    }
    out
}

pub fn default_face_uv(from: [f32; 3], to: [f32; 3], dir: usize) -> [f32; 4] {
    match dir {
        DOWN => [from[0], 16.0 - to[2], to[0], 16.0 - from[2]],
        UP => [from[0], from[2], to[0], to[2]],
        NORTH => [16.0 - to[0], 16.0 - to[1], 16.0 - from[0], 16.0 - from[1]],
        SOUTH => [from[0], 16.0 - to[1], to[0], 16.0 - from[1]],
        WEST => [from[2], 16.0 - to[1], to[2], 16.0 - from[1]],
        _ => [16.0 - to[2], 16.0 - to[1], 16.0 - from[2], 16.0 - from[1]],
    }
}

pub fn corner_uv(uv: [f32; 4], quadrant: u8, index: usize) -> [f32; 2] {
    let i = (index + quadrant as usize) & 3;
    let u = if i == 0 || i == 1 { uv[0] } else { uv[2] };
    let v = if i == 0 || i == 3 { uv[1] } else { uv[3] };
    [u, v]
}

#[derive(Debug, Clone, Copy)]
pub struct ElemRot {
    pub origin: [f32; 3],
    pub axis: usize,
    pub angle: f32,
    pub rescale: bool,
}

/// NeoForge's `ExtraFaceData` (`neoforge_data`): the least light a face is
/// drawn at, its own colour, and whether it takes ambient occlusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FaceData {
    /// ARGB, multiplied in.
    // shortcut: alpha is unused (terrain keeps shade there); needed once a mod fades a face by it
    pub color: u32,
    pub block_light: u8,
    pub sky_light: u8,
    pub ambient_occlusion: bool,
}

impl Default for FaceData {
    fn default() -> Self {
        Self {
            color: u32::MAX,
            block_light: 0,
            sky_light: 0,
            ambient_occlusion: true,
        }
    }
}

impl FaceData {
    /// `node`'s `neoforge_data`; `parent` whole when it has none
    /// (`ExtraFaceData.read`).
    fn of(node: &Json, parent: FaceData) -> FaceData {
        node.get("neoforge_data").map_or(parent, FaceData::parse)
    }

    fn parse(data: &Json) -> FaceData {
        let light = |key| {
            data.get(key)
                .and_then(Json::as_i32)
                .map_or(0, |l| l.clamp(0, 15) as u8)
        };
        let color = match data.get("color") {
            // A Java int: negative with alpha set.
            Some(Json::Num(n)) => *n as i64 as u32,
            Some(Json::Str(hex)) => {
                u32::from_str_radix(hex.trim_start_matches("0x"), 16).unwrap_or(u32::MAX)
            }
            _ => u32::MAX,
        };
        FaceData {
            color,
            block_light: light("block_light"),
            sky_light: light("sky_light"),
            ambient_occlusion: data
                .get("ambient_occlusion")
                .and_then(Json::as_bool)
                .unwrap_or(true),
        }
    }

    /// `rgb` (sRGB) times the face's colour.
    pub fn tinted(self, rgb: [f32; 3]) -> [f32; 3] {
        let own = crate::util::block_model::rgb_ratio(self.color);
        std::array::from_fn(|i| rgb[i] * own[i])
    }

    /// `normal` carrying the face's light in its length, for entity and item
    /// meshes: `GLOW_LENGTH` + block + 16 x sky. Shaders normalize normals
    /// anyway; `entity.slang` reads the light back (`glow_levels`).
    pub fn lit_normal(self, normal: [f32; 3]) -> [f32; 3] {
        const GLOW_LENGTH: f32 = 1024.0;
        match self.block_light | (self.sky_light << 4) {
            0 => normal,
            light => normal.map(|c| c * (GLOW_LENGTH + f32::from(light))),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FaceDef {
    pub dir: usize,
    pub texture: String,
    pub uv: Option<[f32; 4]>,
    pub quadrant: u8,
    pub tint: i32,
    pub cull: Option<usize>,
    pub data: FaceData,
}

#[derive(Debug, Clone)]
pub struct Elem {
    pub from: [f32; 3],
    pub to: [f32; 3],
    pub rotation: Option<ElemRot>,
    pub shade: bool,
    pub faces: Vec<FaceDef>,
}

#[derive(Debug, Clone, Copy)]
pub struct Transform {
    pub rotation: [f32; 3],
    pub translation: [f32; 3],
    pub scale: [f32; 3],
}

impl Transform {
    pub const NONE: Transform = Transform {
        rotation: [0.0; 3],
        translation: [0.0; 3],
        scale: [1.0; 3],
    };

    fn parse(node: &Json) -> Transform {
        let rotation = node
            .get("rotation")
            .and_then(Json::as_vec3)
            .unwrap_or([0.0; 3]);
        let mut translation = node
            .get("translation")
            .and_then(Json::as_vec3)
            .unwrap_or([0.0; 3]);
        for t in translation.iter_mut() {
            *t = (*t * 0.0625).clamp(-5.0, 5.0);
        }
        let mut scale = node
            .get("scale")
            .and_then(Json::as_vec3)
            .unwrap_or([1.0; 3]);
        for s in scale.iter_mut() {
            *s = s.clamp(-4.0, 4.0);
        }
        Transform {
            rotation,
            translation,
            scale,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DisplayContext {
    ThirdPersonLeftHand,
    ThirdPersonRightHand,
    FirstPersonLeftHand,
    FirstPersonRightHand,
    Head,
    Gui,
    Ground,
    Fixed,
    OnShelf,
}

impl DisplayContext {
    pub const ALL: [DisplayContext; 9] = [
        DisplayContext::ThirdPersonLeftHand,
        DisplayContext::ThirdPersonRightHand,
        DisplayContext::FirstPersonLeftHand,
        DisplayContext::FirstPersonRightHand,
        DisplayContext::Head,
        DisplayContext::Gui,
        DisplayContext::Ground,
        DisplayContext::Fixed,
        DisplayContext::OnShelf,
    ];

    pub fn name(self) -> &'static str {
        match self {
            DisplayContext::ThirdPersonLeftHand => "thirdperson_lefthand",
            DisplayContext::ThirdPersonRightHand => "thirdperson_righthand",
            DisplayContext::FirstPersonLeftHand => "firstperson_lefthand",
            DisplayContext::FirstPersonRightHand => "firstperson_righthand",
            DisplayContext::Head => "head",
            DisplayContext::Gui => "gui",
            DisplayContext::Ground => "ground",
            DisplayContext::Fixed => "fixed",
            DisplayContext::OnShelf => "on_shelf",
        }
    }

    pub fn parse(name: &str) -> Option<DisplayContext> {
        DisplayContext::ALL
            .into_iter()
            .find(|ctx| ctx.name() == name)
    }

    pub fn right_hand_of(self) -> Option<DisplayContext> {
        match self {
            DisplayContext::ThirdPersonLeftHand => Some(DisplayContext::ThirdPersonRightHand),
            DisplayContext::FirstPersonLeftHand => Some(DisplayContext::FirstPersonRightHand),
            _ => None,
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct DisplayTransforms([Option<Transform>; 9]);

impl DisplayTransforms {
    pub fn get(&self, ctx: DisplayContext) -> Option<Transform> {
        self.0[ctx.index()]
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Option::is_none)
    }

    pub fn for_context(&self, ctx: DisplayContext) -> Transform {
        self.get(ctx)
            .or_else(|| ctx.right_hand_of().and_then(|right| self.get(right)))
            .unwrap_or(Transform::NONE)
    }

    fn set_if_absent(&mut self, ctx: DisplayContext, transform: impl FnOnce() -> Transform) {
        let slot = &mut self.0[ctx.index()];
        if slot.is_none() {
            *slot = Some(transform());
        }
    }
}

#[derive(Debug)]
pub struct Resolved {
    pub textures: HashMap<String, String>,
    pub elements: Vec<Elem>,
    /// Free quads (`torch_quads`): what `torch-convert` bakes a mod's OBJ
    /// model to.
    pub quads: Vec<FreeQuad>,
    pub gui: Option<Transform>,
    pub display: DisplayTransforms,
    pub generated: bool,
    pub ambient_occlusion: bool,
    /// NeoForge's `render_type` is `translucent` (a mod's glass, ice).
    pub translucent: bool,
    /// `item_layers`' `neoforge_data.layers`, by layer.
    pub layer_data: [FaceData; 5],
}

impl Default for Resolved {
    fn default() -> Self {
        Self {
            textures: HashMap::new(),
            elements: Vec::new(),
            quads: Vec::new(),
            gui: None,
            display: DisplayTransforms::default(),
            generated: false,
            ambient_occlusion: true,
            translucent: false,
            layer_data: Default::default(),
        }
    }
}

impl Resolved {
    pub fn texture_path(&self, reference: &str) -> Option<String> {
        let mut name = reference.strip_prefix('#').unwrap_or(reference).to_string();
        for _ in 0..8 {
            let value = self.textures.get(&name)?;
            match value.strip_prefix('#') {
                Some(next) => name = next.to_string(),
                None => return Some(strip_namespace(value).to_string()),
            }
        }
        None
    }
}

/// `minecraft:stone` as `stone`. Other namespaces are kept (`mymod:gem`),
/// so their files are looked up in their own `assets/<namespace>`.
pub fn strip_namespace(name: &str) -> &str {
    name.strip_prefix("minecraft:").unwrap_or(name)
}

/// Where a `folder/namespace:path` reference lives: under the root for
/// `minecraft`, else beside it in `assets/<namespace>`.
/// A modded item's definition (`items/<ns>:<path>.json`) takes the colours
/// its plugin gives its tint indices (`modapi::item_tints`): Java's
/// `ItemColor`, on every model in it that names none of its own.
fn plugin_tints(relative: &str, json: Json) -> Json {
    let Some(id) = relative
        .strip_prefix("items/")
        .and_then(|r| r.strip_suffix(".json"))
        .filter(|id| id.contains(':') && !id.starts_with("minecraft:"))
    else {
        return json;
    };
    match crate::modapi::item_tints(id) {
        Some(tints) => with_tints(json, &tints),
        None => json,
    }
}

fn with_tints(json: Json, tints: &[u32]) -> Json {
    match json {
        Json::Obj(fields) => {
            let model = fields.iter().any(|(k, v)| {
                k == "type" && v.as_str().is_some_and(|t| strip_namespace(t) == "model")
            });
            let mut fields: Vec<(String, Json)> = fields
                .into_iter()
                .map(|(k, v)| (k, with_tints(v, tints)))
                .collect();
            if model && !fields.iter().any(|(k, _)| k == "tints") {
                let constant = |rgb: &u32| {
                    Json::Obj(vec![
                        ("type".into(), Json::Str("minecraft:constant".into())),
                        ("value".into(), Json::Num(f64::from(rgb & 0xFF_FFFF))),
                    ])
                };
                fields.push((
                    "tints".into(),
                    Json::Arr(tints.iter().map(constant).collect()),
                ));
            }
            Json::Obj(fields)
        }
        Json::Arr(items) => Json::Arr(items.into_iter().map(|j| with_tints(j, tints)).collect()),
        other => other,
    }
}

fn locate(root: &Path, relative: &str) -> PathBuf {
    if let Some((folder, rest)) = relative.split_once('/')
        && let Some((namespace, tail)) = rest.split_once(':')
        && namespace != "minecraft"
        && let Some(assets) = root.parent()
    {
        return assets.join(namespace).join(folder).join(tail);
    }
    if let Some((namespace, tail)) = relative.split_once(':')
        && !namespace.contains('/')
        && namespace != "minecraft"
        && let Some(assets) = root.parent()
    {
        return assets.join(namespace).join(tail);
    }
    root.join(relative.replace("minecraft:", ""))
}

/// `torch-convert`'s name for a mod fluid's bucket layer.
const BUCKET_FLUID: &str = "torch:bucket_fluid/";

pub struct Tex {
    pub w: u32,
    pub h: u32,
    pub px: Vec<[u8; 4]>,
}

impl Tex {
    pub fn get(&self, x: u32, y: u32) -> [u8; 4] {
        let x = x.min(self.w.saturating_sub(1));
        let y = y.min(self.h.saturating_sub(1));
        self.px[(y * self.w + x) as usize]
    }

    pub fn sample(&self, u: f32, v: f32) -> [u8; 4] {
        let x = (u * self.w as f32).floor().clamp(0.0, self.w as f32 - 1.0) as u32;
        let y = (v * self.h as f32).floor().clamp(0.0, self.h as f32 - 1.0) as u32;
        self.get(x, y)
    }
}

pub struct Assets {
    root: PathBuf,
    files: Mutex<HashMap<String, Option<Arc<Json>>>>,
    models: Mutex<HashMap<String, Arc<Resolved>>>,
    textures: Mutex<HashMap<String, Option<Arc<Tex>>>>,
}

pub fn shared() -> &'static Assets {
    static SHARED: OnceLock<Assets> = OnceLock::new();
    SHARED.get_or_init(|| Assets::new(crate::assets_root()))
}

impl Assets {
    pub fn new(root: &Path) -> Assets {
        Assets {
            root: root.to_path_buf(),
            files: Mutex::new(HashMap::new()),
            models: Mutex::new(HashMap::new()),
            textures: Mutex::new(HashMap::new()),
        }
    }

    pub fn json(&self, relative: &str) -> Option<Arc<Json>> {
        if let Some(hit) = self.files.lock().unwrap().get(relative) {
            return hit.clone();
        }
        let parsed = crate::platform::assets::read_to_string(locate(&self.root, relative))
            .and_then(|text| Json::parse(&text))
            .map(|json| plugin_tints(relative, json))
            .map(Arc::new);
        self.files
            .lock()
            .unwrap()
            .insert(relative.to_string(), parsed.clone());
        parsed
    }

    pub fn texture(&self, path: &str) -> Option<Arc<Tex>> {
        if let Some(hit) = self.textures.lock().unwrap().get(path) {
            return hit.clone();
        }
        let loaded = self.decode_texture(path).map(Arc::new);
        self.textures
            .lock()
            .unwrap()
            .insert(path.to_string(), loaded.clone());
        loaded
    }

    /// The items atlas's `paletted_permutations` source: an armour trim's
    /// grey sheet recoloured through a material's palette, as
    /// `trims/items/chestplate_trim_quartz`.
    fn trim_permutation(&self, path: &str) -> Option<image::RgbaImage> {
        let rest = path.strip_prefix("trims/items/")?;
        let (base, material) = [
            "helmet_trim",
            "chestplate_trim",
            "leggings_trim",
            "boots_trim",
        ]
        .iter()
        .find_map(|base| Some((*base, rest.strip_prefix(base)?.strip_prefix('_')?)))?;
        let open = |relative: String| {
            crate::platform::assets::open_image(&self.root.join(relative))
                .ok()
                .map(|img| img.to_rgba8())
        };
        let mut sheet = open(format!("textures/trims/items/{base}.png"))?;
        let keys = open("textures/palettes/trim_base.png".into())?;
        let colours = open(format!("textures/palettes/trim/{material}.png"))?;
        let map: HashMap<[u8; 3], [u8; 3]> = keys
            .pixels()
            .zip(colours.pixels())
            .map(|(k, c)| ([k[0], k[1], k[2]], [c[0], c[1], c[2]]))
            .collect();
        for pixel in sheet.pixels_mut() {
            if let Some(c) = map.get(&[pixel[0], pixel[1], pixel[2]]) {
                pixel[0] = c[0];
                pixel[1] = c[1];
                pixel[2] = c[2];
            }
        }
        Some(sheet)
    }

    /// A mod fluid's layer of NeoForge's bucket (`BUCKET_FLUID` + `ns/path`):
    /// its still sprite, tinted, where vanilla's water bucket differs from the
    /// empty one. NeoForge's own mask textures don't ship with the client.
    fn bucket_fluid(&self, fluid: &str) -> Option<Tex> {
        let look = crate::blocks::modded_fluids::look(&fluid.replacen('/', ":", 1))?;
        let still = self.texture(strip_namespace(&look.still))?;
        self.bucket_mask(&still, look.tint)
    }

    fn bucket_mask(&self, still: &Tex, tint: u32) -> Option<Tex> {
        let full = self.texture("item/water_bucket")?;
        let empty = self.texture("item/bucket")?;
        let tint = [16, 8, 0].map(|s| (tint >> s) & 0xFF);
        // A resource pack may size each texture its own way.
        let at = |t: &Tex, x, y| t.get(x * t.w / full.w, y * t.h / full.h);
        let px = (0..full.w * full.h)
            .map(|i| {
                let (x, y) = (i % full.w, i / full.w);
                if full.get(x, y) == at(&empty, x, y) {
                    return [0; 4];
                }
                let [r, g, b, a] = at(still, x, y);
                let c = |v: u8, t: u32| (u32::from(v) * t / 255) as u8;
                [c(r, tint[0]), c(g, tint[1]), c(b, tint[2]), a]
            })
            .collect();
        Some(Tex {
            w: full.w,
            h: full.h,
            px,
        })
    }

    fn decode_texture(&self, path: &str) -> Option<Tex> {
        if let Some(fluid) = path.strip_prefix(BUCKET_FLUID) {
            return self.bucket_fluid(fluid);
        }
        let file = locate(&self.root, &format!("textures/{path}.png"));
        let img = match crate::platform::assets::open_image(&file) {
            Ok(img) => img.to_rgba8(),
            Err(_) => self.trim_permutation(path)?,
        };
        let (w, mut h) = (img.width(), img.height());
        if w == 0 || h == 0 {
            return None;
        }
        if h > w && h % w == 0 {
            h = w;
        }
        let mut px = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                px.push(img.get_pixel(x, y).0);
            }
        }
        Some(Tex { w, h, px })
    }

    pub fn colormap(&self, name: &str, x: u32, y: u32) -> [f32; 3] {
        match self.texture(&format!("colormap/{}", name)) {
            Some(tex) => {
                let p = tex.get(x, y);
                [
                    p[0] as f32 / 255.0,
                    p[1] as f32 / 255.0,
                    p[2] as f32 / 255.0,
                ]
            }
            None => [1.0, 1.0, 1.0],
        }
    }

    pub fn model(&self, path: &str) -> Arc<Resolved> {
        let key = strip_namespace(path).to_string();
        if let Some(hit) = self.models.lock().unwrap().get(&key) {
            return hit.clone();
        }
        let resolved = Arc::new(self.resolve_chain(&key));
        self.models.lock().unwrap().insert(key, resolved.clone());
        resolved
    }

    fn resolve_chain(&self, path: &str) -> Resolved {
        let mut chain: Vec<Arc<Json>> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        let mut generated = false;
        let mut coded = false;
        let mut current = path.to_string();
        for _ in 0..16 {
            if current.starts_with("builtin/") {
                generated = current == "builtin/generated";
                coded = current == "builtin/entity";
                break;
            }
            if seen.contains(&current) {
                break;
            }
            seen.push(current.clone());
            let Some(node) = self.json(&format!("models/{}.json", current)) else {
                break;
            };
            let parent = node
                .get("parent")
                .and_then(Json::as_str)
                .map(|p| strip_namespace(p).to_string());
            chain.push(node);
            match parent {
                Some(p) => current = p,
                None => break,
            }
        }

        let mut out = Resolved {
            generated,
            ..Resolved::default()
        };
        for node in chain.iter() {
            if let Some(Json::Bool(flag)) = node.get("ambientocclusion") {
                out.ambient_occlusion = *flag;
                break;
            }
        }
        // The nearest `render_type` (NeoForge; vanilla's own blocks set
        // their layer in code).
        if let Some(kind) = chain
            .iter()
            .find_map(|n| n.get("render_type").and_then(Json::as_str))
        {
            out.translucent = strip_namespace(kind) == "translucent";
        }
        if let Some(layers) = chain
            .iter()
            .find_map(|n| n.get("neoforge_data")?.get("layers"))
        {
            for (i, data) in out.layer_data.iter_mut().enumerate() {
                *data = layers.get(&i.to_string()).map_or(*data, FaceData::parse);
            }
        }

        for node in chain.iter().rev() {
            if let Some(Json::Obj(fields)) = node.get("textures") {
                for (k, v) in fields {
                    let value = v
                        .as_str()
                        .or_else(|| v.get("sprite").and_then(Json::as_str));
                    if let Some(s) = value {
                        out.textures.insert(k.clone(), s.to_string());
                    }
                }
            }
        }
        for node in chain.iter() {
            if out.elements.is_empty() {
                if let Some(elements) = node.get("elements") {
                    out.elements = parse_elements(elements);
                }
            }
            if out.quads.is_empty()
                && let Some(quads) = node.get("torch_quads")
            {
                out.quads = parse_free_quads(quads);
            }
            if out.gui.is_none() {
                if let Some(gui) = node.get("display").and_then(|d| d.get("gui")) {
                    out.gui = Some(Transform::parse(gui));
                }
            }
            if let Some(Json::Obj(slots)) = node.get("display") {
                for (name, value) in slots {
                    if let Some(ctx) = DisplayContext::parse(name) {
                        out.display.set_if_absent(ctx, || Transform::parse(value));
                    }
                }
            }
        }
        // Drawn by code (`builtin/entity`): a GeckoLib model, if one fits.
        if coded
            && out.elements.is_empty()
            && out.quads.is_empty()
            && let Some((texture, quads)) = crate::entities::geckolib::item_quads(path)
        {
            out.textures.insert("geckolib".to_owned(), texture);
            out.quads = quads;
        }
        // Else its item texture as a flat sprite, as its icon falls back to.
        if coded
            && out.elements.is_empty()
            && out.quads.is_empty()
            && !out.textures.contains_key("layer0")
            && self.texture(path).is_some()
        {
            out.generated = true;
            out.textures.insert("layer0".to_owned(), path.to_owned());
        }
        out
    }
}

/// One free quad: four corners in sixteenths of a block, each with its UV
/// in sixteenths of its texture.
#[derive(Clone, Debug)]
pub struct FreeQuad {
    pub pos: [[f32; 3]; 4],
    pub uv: [[f32; 2]; 4],
    pub texture: String,
    pub data: FaceData,
}

pub(crate) fn parse_free_quads(node: &Json) -> Vec<FreeQuad> {
    node.arr()
        .iter()
        .filter_map(|q| {
            let texture = q.get("texture")?.as_str()?.to_string();
            let corners = q.get("vertices")?.arr();
            if corners.len() != 4 {
                return None;
            }
            let mut pos = [[0.0; 3]; 4];
            let mut uv = [[0.0; 2]; 4];
            for (i, corner) in corners.iter().enumerate() {
                let n: Vec<f32> = corner.arr().iter().filter_map(Json::as_f32).collect();
                if n.len() != 5 {
                    return None;
                }
                pos[i] = [n[0], n[1], n[2]];
                uv[i] = [n[3], n[4]];
            }
            Some(FreeQuad {
                pos,
                uv,
                texture,
                data: FaceData::of(q, FaceData::default()),
            })
        })
        .collect()
}

pub(crate) fn parse_elements(node: &Json) -> Vec<Elem> {
    let mut out = Vec::new();
    for e in node.arr() {
        let Some(from) = e.get("from").and_then(Json::as_vec3) else {
            continue;
        };
        let Some(to) = e.get("to").and_then(Json::as_vec3) else {
            continue;
        };
        let rotation = e.get("rotation").and_then(|r| {
            let axis = match r.get("axis").and_then(Json::as_str)? {
                "x" => 0,
                "y" => 1,
                _ => 2,
            };
            Some(ElemRot {
                origin: r.get("origin").and_then(Json::as_vec3).unwrap_or([8.0; 3]),
                axis,
                angle: r.get("angle").and_then(Json::as_f32).unwrap_or(0.0),
                rescale: r.get("rescale").and_then(Json::as_bool).unwrap_or(false),
            })
        });
        let shade = e.get("shade").and_then(Json::as_bool).unwrap_or(true);
        let data = FaceData::of(e, FaceData::default());
        let mut faces = Vec::new();
        if let Some(Json::Obj(fields)) = e.get("faces") {
            for (name, face) in fields {
                let Some(dir) = dir_by_name(name) else {
                    continue;
                };
                let Some(texture) = face.get("texture").and_then(Json::as_str) else {
                    continue;
                };
                faces.push(FaceDef {
                    dir,
                    texture: texture.to_string(),
                    uv: face.get("uv").and_then(Json::as_vec4),
                    quadrant: ((face.get("rotation").and_then(Json::as_i32).unwrap_or(0) / 90) & 3)
                        as u8,
                    tint: face.get("tintindex").and_then(Json::as_i32).unwrap_or(-1),
                    cull: face
                        .get("cullface")
                        .and_then(Json::as_str)
                        .and_then(dir_by_name),
                    data: FaceData::of(face, data),
                });
            }
        }
        out.push(Elem {
            from,
            to,
            rotation,
            shade,
            faces,
        });
    }
    out
}

#[cfg(test)]
mod namespace_tests {
    #[test]
    fn plugin_tints_go_on_every_model_without_its_own() {
        let json = Json::parse(
            r#"{"model": {"type": "minecraft:composite", "models": [
                {"type": "minecraft:model", "model": "m:item/egg"},
                {"type": "model", "model": "m:item/x", "tints": []}]}}"#,
        )
        .unwrap();
        let out = super::with_tints(json, &[0x3C_44AA, 0xF9_801D]);
        let models = out.get("model").unwrap().get("models").unwrap();
        let tints = models.idx(0).unwrap().get("tints").unwrap();
        assert_eq!(tints.arr().len(), 2);
        assert_eq!(
            tints.idx(1).unwrap().get("value"),
            Some(&Json::Num(f64::from(0xF9_801Du32)))
        );
        // A model with tints of its own keeps them.
        assert!(
            models
                .idx(1)
                .unwrap()
                .get("tints")
                .unwrap()
                .arr()
                .is_empty()
        );
    }

    use super::*;

    #[test]
    fn references_find_their_namespace() {
        let root = Path::new("/a/assets/minecraft");
        assert_eq!(
            locate(root, "items/stone.json"),
            Path::new("/a/assets/minecraft/items/stone.json")
        );
        assert_eq!(
            locate(root, "items/minecraft:stone.json"),
            Path::new("/a/assets/minecraft/items/stone.json")
        );
        assert_eq!(
            locate(root, "items/mymod:gem.json"),
            Path::new("/a/assets/mymod/items/gem.json")
        );
        assert_eq!(
            locate(root, "textures/mymod:item/gem.png"),
            Path::new("/a/assets/mymod/textures/item/gem.png")
        );
        assert_eq!(strip_namespace("minecraft:stone"), "stone");
        assert_eq!(strip_namespace("mymod:gem"), "mymod:gem");
    }
}

#[cfg(test)]
mod face_data_tests {
    use super::*;

    const GLOW: FaceData = FaceData {
        color: u32::MAX,
        block_light: 15,
        sky_light: 7,
        ambient_occlusion: true,
    };

    #[test]
    fn a_faces_data_replaces_its_elements_whole() {
        let json = Json::parse(
            r##"[{"from": [0,0,0], "to": [16,16,16],
                "neoforge_data": {"block_light": 15, "sky_light": 7},
                "faces": {
                    "up": {"texture": "#t"},
                    "down": {"texture": "#t", "neoforge_data":
                        {"block_light": 99, "color": -65536, "ambient_occlusion": false}}}},
                {"from": [0,0,0], "to": [1,1,1], "faces": {"up": {"texture": "#t"}}}]"##,
        )
        .unwrap();
        let elems = parse_elements(&json);
        assert_eq!(elems[0].faces[0].data, GLOW);
        let own = FaceData {
            color: 0xFFFF_0000,
            block_light: 15,
            sky_light: 0,
            ambient_occlusion: false,
        };
        assert_eq!(elems[0].faces[1].data, own);
        assert_eq!(elems[1].faces[0].data, FaceData::default());
        assert_eq!(own.tinted([0.5; 3]), [0.5, 0.0, 0.0]);
    }

    #[test]
    fn free_quads_and_item_layers_keep_their_light() {
        let quads = Json::parse(
            r##"[{"texture": "#t", "neoforge_data": {"block_light": 15, "sky_light": 7},
                "vertices": [[0,0,0,0,0], [1,0,0,1,0], [1,1,0,1,1], [0,1,0,0,1]]}]"##,
        )
        .unwrap();
        assert_eq!(parse_free_quads(&quads)[0].data, GLOW);

        let root = std::env::temp_dir().join(format!("torch-face-data-{}", std::process::id()));
        std::fs::create_dir_all(root.join("models/item")).unwrap();
        std::fs::write(
            root.join("models/item/gem.json"),
            r#"{"parent": "builtin/generated", "neoforge_data":
                {"layers": {"1": {"block_light": 15, "sky_light": 7}}}}"#,
        )
        .unwrap();
        let model = Assets::new(&root).model("item/gem");
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(model.layer_data[0], FaceData::default());
        assert_eq!(model.layer_data[1], GLOW);
    }

    #[test]
    fn a_normals_length_carries_the_light() {
        assert_eq!(
            FaceData::default().lit_normal([0.0, 1.0, 0.0]),
            [0.0, 1.0, 0.0]
        );
        let s = std::f32::consts::FRAC_1_SQRT_2;
        let [x, y, z] = GLOW.lit_normal([s, -s, 0.0]);
        // As `glow_levels` reads it.
        let code = ((x * x + y * y + z * z).sqrt() - 1023.5) as u32;
        assert_eq!((code & 15, code >> 4), (15, 7));
    }

    #[test]
    fn a_mods_fluid_fills_the_bucket_where_waters_does() {
        let assets = Assets::new(crate::assets_root());
        let still = Tex {
            w: 1,
            h: 1,
            px: vec![[200, 100, 50, 255]],
        };
        let mask = assets.bucket_mask(&still, 0xFF_80FF).unwrap();
        let (full, empty) = (
            assets.texture("item/water_bucket").unwrap(),
            assets.texture("item/bucket").unwrap(),
        );
        let mut filled = 0;
        for (i, px) in mask.px.iter().enumerate() {
            if full.px[i] == empty.px[i] {
                assert_eq!(px[3], 0, "pixel {i} is bucket");
            } else {
                assert_eq!(*px, [200, 50, 50, 255]);
                filled += 1;
            }
        }
        // The bucket's mouth, not its body.
        assert!((10..60).contains(&filled), "{filled} pixels");
        // No look known: no layer, so the empty bucket shows.
        assert!(assets.texture("torch:bucket_fluid/nomod/nofluid").is_none());
    }
}

#[cfg(test)]
mod render_type_tests {
    use super::*;

    #[test]
    fn a_render_type_is_inherited_and_translucent_marks_it() {
        let root = std::env::temp_dir().join(format!("torch-render-type-{}", std::process::id()));
        let models = root.join("models").join("block");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::write(
            models.join("glass_base.json"),
            r#"{"render_type": "minecraft:translucent"}"#,
        )
        .unwrap();
        std::fs::write(
            models.join("glass.json"),
            r#"{"parent": "block/glass_base"}"#,
        )
        .unwrap();
        std::fs::write(
            models.join("leaves.json"),
            r#"{"render_type": "cutout_mipped"}"#,
        )
        .unwrap();
        let assets = Assets::new(&root);
        assert!(assets.model("block/glass").translucent);
        assert!(!assets.model("block/leaves").translucent);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[cfg(test)]
mod coded_tests {
    use super::*;

    #[test]
    fn a_code_drawn_item_without_geometry_falls_back_to_its_sprite() {
        let root = std::env::temp_dir().join(format!("torch-coded-{}", std::process::id()));
        let models = root.join("models").join("item");
        let textures = root.join("textures").join("item");
        std::fs::create_dir_all(&models).unwrap();
        std::fs::create_dir_all(&textures).unwrap();
        for name in ["staff", "orb"] {
            std::fs::write(
                models.join(format!("{name}.json")),
                r#"{"parent": "builtin/entity"}"#,
            )
            .unwrap();
        }
        image::RgbaImage::from_pixel(16, 16, image::Rgba([255, 0, 0, 255]))
            .save(textures.join("staff.png"))
            .unwrap();
        let assets = Assets::new(&root);
        let staff = assets.model("item/staff");
        assert!(staff.generated);
        assert_eq!(
            staff.textures.get("layer0").map(String::as_str),
            Some("item/staff")
        );
        // No texture either: left empty, for the icon's checker.
        assert!(!assets.model("item/orb").generated);
        let _ = std::fs::remove_dir_all(&root);
    }
}
