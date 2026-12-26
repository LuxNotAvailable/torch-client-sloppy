//! GeckoLib armour (`GeoArmorRenderer`) as humanoid armour layers: each
//! piece's `armorHead`, `armorBody`, ... bones become children of the
//! wearer's `head`, `body`, ... parts, so the mob's own armour posing moves
//! them. Bedrock bones map to Java `ModelPart`s as `(x, 24 - y, z)` with the
//! same angles. One layer per slot holds every piece; a piece shows only
//! while worn there (`spec`).

use std::sync::Arc;

use bevy::prelude::Mesh;
use parking_lot::RwLock;
use serde_json::Value;

use super::Kind;
use crate::entities::geom::{
    BakedModel, CubeDef, Faces, Grow, LayerDef, PartDef, PartPose, PartState,
};
use crate::entities::state::EntityState;
use crate::entities::{Geom, ModelGeom, RenderSpec, TexturePath};

/// GeckoLib's armour bones: the humanoid part each follows, and the slot
/// (head, chest, legs, feet) that shows it (`GeoArmorRenderer.applySlot`).
const BONES: [(&str, &str, usize); 8] = [
    ("armorHead", "head", 0),
    ("armorBody", "body", 1),
    ("armorRightArm", "right_arm", 1),
    ("armorLeftArm", "left_arm", 1),
    ("armorRightLeg", "right_leg", 2),
    ("armorLeftLeg", "left_leg", 2),
    ("armorRightBoot", "right_leg", 3),
    ("armorLeftBoot", "left_leg", 3),
];

/// A wearable GeckoLib piece.
struct Piece {
    item: String,
    texture: String,
    model: String,
}

/// Items whose per-face UV cubes were reported.
static LOGGED: parking_lot::Mutex<std::collections::BTreeSet<String>> =
    parking_lot::Mutex::new(std::collections::BTreeSet::new());

/// The pieces the packages have, with the generation they're for.
static PIECES: RwLock<Option<(u32, Arc<Vec<Piece>>)>> = RwLock::new(None);

/// Every GeckoLib armour piece: `client.json`'s, and items named after a
/// `geo/armor/<path>.geo.json` with a texture beside it.
fn pieces() -> Arc<Vec<Piece>> {
    let generation = super::generation();
    if let Some((g, p)) = PIECES.read().as_ref()
        && *g == generation
    {
        return p.clone();
    }
    let mut ids: Vec<String> = super::exact_ids(Kind::Armor);
    if let Some(assets) = crate::assets_root().parent() {
        for ns in crate::platform::assets::namespaces() {
            for file in crate::platform::assets::read_dir(assets.join(&ns).join("geo/armor")) {
                let name = file.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if let Some(stem) = name.strip_suffix(".geo.json") {
                    ids.push(format!("{ns}:{stem}"));
                }
            }
        }
    }
    ids.sort();
    ids.dedup();
    let list: Vec<Piece> = ids
        .into_iter()
        .filter_map(|item| {
            let s = super::item_source(Kind::Armor, &item)?;
            let texture = texture_key(&s.texture)?;
            Some(Piece {
                item,
                texture,
                model: s.model,
            })
        })
        .collect();
    let list = Arc::new(list);
    *PIECES.write() = Some((generation, list.clone()));
    list
}

/// `ns:textures/x.png` as entity textures name it: `ns:x`.
fn texture_key(loc: &str) -> Option<String> {
    let (ns, path) = loc.split_once(':')?;
    let path = path.strip_prefix("textures/")?.strip_suffix(".png")?;
    Some(format!("{ns}:{path}"))
}

/// Whether a worn item is a GeckoLib piece (drawn here, not as a layer).
pub fn worn(item: &str) -> bool {
    pieces().iter().any(|p| p.item == item)
}

fn part_name(slot: usize, item: &str, part: &str) -> String {
    format!("geo_{slot}_{item}_{part}")
}

/// A piece's bones for `slot`, as `(humanoid part, its subtree)`, each
/// subtree named by `part_name`. Cubes with per-face UV are left out (Java
/// boxes take box UV only).
fn slot_parts(text: &str, slot: usize, item: &str) -> Result<Vec<(&'static str, PartDef)>, String> {
    let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let geo = root["minecraft:geometry"]
        .as_array()
        .and_then(|a| a.first())
        .or_else(|| {
            root.as_object()?
                .iter()
                .find(|(k, _)| k.starts_with("geometry."))
                .map(|(_, g)| g)
        })
        .ok_or("no geometry")?;
    let d = &geo["description"];
    let tex = [
        d["texture_width"]
            .as_f64()
            .or(geo["texturewidth"].as_f64())
            .unwrap_or(64.0) as f32,
        d["texture_height"]
            .as_f64()
            .or(geo["textureheight"].as_f64())
            .unwrap_or(64.0) as f32,
    ];
    let bones = geo["bones"].as_array().ok_or("no bones")?;
    let per_face = bones
        .iter()
        .flat_map(|b| b["cubes"].as_array().into_iter().flatten())
        .any(|c| c["uv"].is_object());
    if per_face && LOGGED.lock().insert(item.to_owned()) {
        crate::log_warn!(
            "mods",
            "{item}: per-face UV armour cubes show on players only"
        );
    }
    let mut out = Vec::new();
    for (bone, part, s) in BONES {
        if s != slot {
            continue;
        }
        let Some(b) = bones.iter().find(|b| b["name"].as_str() == Some(bone)) else {
            continue;
        };
        // The armour bone turns with its part: its own rotation is dropped.
        let (_, cubes, children) = subtree(b, bones, tex, None, item, 0);
        out.push((part, PartDef::from_parts(cubes, PartPose::ZERO, children)));
    }
    Ok(out)
}

fn v3(v: &Value) -> [f32; 3] {
    let a = |i: usize| v.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    [a(0), a(1), a(2)]
}

/// A Bedrock point in Java model space.
fn java(p: [f32; 3]) -> [f32; 3] {
    [p[0], 24.0 - p[1], p[2]]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn pose(at: [f32; 3], rot: [f32; 3]) -> PartPose {
    let r = rot.map(f32::to_radians);
    PartPose::offset_rotation(at[0], at[1], at[2], r[0], r[1], r[2])
}

type Parts = (PartPose, Vec<CubeDef>, Vec<(String, PartDef)>);

/// Bone `b` and its descendants: its pose relative to `parent`'s pivot
/// (Java space), its cubes about its own pivot. Parts are named
/// `<item>:<bone>`, apart from the humanoid's and other pieces'.
fn subtree(
    b: &Value,
    all: &[Value],
    tex: [f32; 2],
    parent: Option<[f32; 3]>,
    item: &str,
    depth: usize,
) -> Parts {
    let pivot = java(v3(&b["pivot"]));
    let at = parent.map_or([0.0; 3], |p| sub(pivot, p));
    let name = b["name"].as_str().unwrap_or("");
    let mirror = b["mirror"].as_bool().unwrap_or(false);
    let mut cubes = Vec::new();
    let mut children = Vec::new();
    for (i, c) in b["cubes"].as_array().into_iter().flatten().enumerate() {
        let Some(uv) = c["uv"].as_array() else {
            continue;
        };
        let (o, s) = (v3(&c["origin"]), v3(&c["size"]));
        let corner = java([o[0], o[1] + s[1], o[2]]);
        let cube = |origin: [f32; 3]| CubeDef {
            tex: [
                uv.first().and_then(Value::as_f64).unwrap_or(0.0) as f32,
                uv.get(1).and_then(Value::as_f64).unwrap_or(0.0) as f32,
            ],
            origin,
            size: s,
            grow: Grow::all(c["inflate"].as_f64().unwrap_or(0.0) as f32),
            mirror: c["mirror"].as_bool().unwrap_or(mirror),
            // The layer is 1 x 1; each cube scales to its own sheet.
            tex_scale: tex,
            faces: Faces::ALL,
        };
        match c.get("rotation") {
            // A turned cube: its own part about its pivot.
            Some(r) => {
                let cp = java(v3(&c["pivot"]));
                children.push((
                    format!("{item}:{name}#{i}"),
                    PartDef::from_parts(
                        vec![cube(sub(corner, cp))],
                        pose(sub(cp, pivot), v3(r)),
                        Vec::new(),
                    ),
                ));
            }
            None => cubes.push(cube(sub(corner, pivot))),
        }
    }
    if depth < 32 {
        for child in all.iter().filter(|o| o["parent"].as_str() == Some(name)) {
            let (p, c, ch) = subtree(child, all, tex, Some(pivot), item, depth + 1);
            let child_name = format!("{item}:{}", child["name"].as_str().unwrap_or(""));
            children.push((child_name, PartDef::from_parts(c, p, ch)));
        }
    }
    (pose(at, v3(&b["rotation"])), cubes, children)
}

/// Slot `slot`'s layer: the wearer's own armour layer (`base`, posed by
/// part name; its cubes go undrawn) with every piece's bones under the
/// parts they follow.
fn layer(slot: usize, base: fn() -> LayerDef) -> LayerDef {
    let mut mesh = base().mesh;
    for piece in pieces().iter() {
        let parts = super::read_text(&piece.model).and_then(|t| slot_parts(&t, slot, &piece.item));
        match parts {
            Ok(parts) => {
                for (part, def) in parts {
                    mesh.root()
                        .get(part)
                        .child_def(&part_name(slot, &piece.item, part), def);
                }
            }
            Err(e) => crate::log_warn!("mods", "{}: GeckoLib armour not drawn: {e}", piece.item),
        }
    }
    LayerDef::create(mesh, 1, 1)
}

/// The texture (entity texture key) and, per humanoid part, the mesh of
/// `item`'s bones for `slot`, for rigs that pose parts themselves (the
/// player's). Mesh space is the part's (Java, y down), in pixels. Per-face
/// UV cubes are drawn here (`geometry` reads them).
pub fn player_meshes(item: &str, slot: usize) -> Option<(String, Vec<(&'static str, Mesh)>)> {
    let piece = pieces()
        .iter()
        .find(|p| p.item == item)
        .map(|p| (p.texture.clone(), p.model.clone()))?;
    let model = super::read_text(&piece.1)
        .and_then(|t| super::geometry::parse(&t))
        .map_err(|e| crate::log_warn!("mods", "{item}: GeckoLib armour not drawn: {e}"))
        .ok()?;
    Some((piece.0, geo_part_meshes(&model, slot)))
}

fn geo_part_meshes(model: &super::geometry::Model, slot: usize) -> Vec<(&'static str, Mesh)> {
    use bevy::math::{Affine3A, Vec3};
    let armour: Vec<(usize, &'static str)> = BONES
        .iter()
        .filter(|b| b.2 == slot)
        .filter_map(|&(bone, part, _)| Some((model.bone(bone)?, part)))
        .collect();
    // Rest pose, the armour bones' own turn dropped (their part turns them).
    let mats = model.matrices(|i| {
        let undo = if armour.iter().any(|a| a.0 == i) {
            -model.bones[i].rotation
        } else {
            Vec3::ZERO
        };
        (Default::default(), undo)
    });
    let mut out = Vec::new();
    for &(root, part) in &armour {
        // Model space (x mirrored, y up, blocks) to the part's: about the
        // armour pivot, x and y flipped, in pixels.
        let to_part = Affine3A::from_scale(Vec3::new(-16.0, -16.0, 16.0))
            * Affine3A::from_translation(-model.bones[root].pivot);
        let (mut pos, mut nor, mut uvs, mut idx) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for (i, bone) in model.bones.iter().enumerate() {
            let mut b = Some(i);
            while b.is_some_and(|j| j != root) {
                b = b.and_then(|j| model.bones[j].parent);
            }
            if b.is_none() {
                continue;
            }
            let m = to_part * mats[i];
            for q in &bone.quads {
                let base = pos.len() as u32;
                for (p, uv) in q.pos.iter().zip(q.uv) {
                    pos.push(m.transform_point3(Vec3::from(*p)).to_array());
                    nor.push(
                        m.transform_vector3(Vec3::from(q.normal))
                            .normalize_or_zero()
                            .to_array(),
                    );
                    uvs.push(uv);
                }
                idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            }
        }
        if idx.is_empty() {
            continue;
        }
        let mut mesh = Mesh::new(
            bevy::mesh::PrimitiveTopology::TriangleList,
            bevy::asset::RenderAssetUsages::default(),
        );
        let white = vec![[1.0f32; 4]; pos.len()];
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, nor);
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
        mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, white);
        mesh.insert_indices(bevy::mesh::Indices::U32(idx));
        out.push((part, mesh));
    }
    out
}

#[cfg(test)]
pub(super) fn slot_parts_for_test(text: &str, slot: usize, item: &str) -> Vec<&'static str> {
    slot_parts(text, slot, item)
        .unwrap()
        .into_iter()
        .map(|p| p.0)
        .collect()
}

fn worn_in(st: &EntityState, slot: usize) -> Option<&'static str> {
    let e = &st.extras.equipment;
    [e.helmet, e.chestplate, e.leggings, e.boots][slot]
}

const VISIBLE: [fn(&EntityState) -> bool; 4] = [
    |st| worn_in(st, 0).is_some_and(worn),
    |st| worn_in(st, 1).is_some_and(worn),
    |st| worn_in(st, 2).is_some_and(worn),
    |st| worn_in(st, 3).is_some_and(worn),
];

/// Slot `slot`'s spec for a humanoid whose armour layer is `base` and
/// `setup` poses it: the worn piece's bones shown, the rest hidden.
pub fn spec(
    name: &'static str,
    slot: usize,
    base: fn() -> LayerDef,
    setup: fn(&BakedModel, &mut [PartState], &EntityState),
) -> RenderSpec {
    RenderSpec::with_geom(
        name,
        Geom::Model(ModelGeom {
            layer: Box::new(move || layer(slot, base)),
            texture: Box::new(move |st| {
                let item = worn_in(st, slot).unwrap_or("");
                let found = pieces()
                    .iter()
                    .find(|p| p.item == item)
                    .map(|p| p.texture.clone());
                // Unworn: hidden, but the texture must still be a real one.
                TexturePath::Owned(
                    found.unwrap_or_else(|| "entity/equipment/humanoid/iron".to_owned()),
                )
            }),
            setup: Box::new(move |model, parts, st| {
                setup(model, parts, st);
                let item = worn_in(st, slot).unwrap_or("");
                let shown = |name: &str| {
                    BONES
                        .iter()
                        .any(|&(_, p, s)| s == slot && name == part_name(slot, item, p))
                };
                for (part, state) in model.parts.iter().zip(parts.iter_mut()) {
                    if part.name.starts_with("geo_") {
                        state.visible = shown(&part.name);
                    } else if !part.name.contains(':') {
                        // The wearer's own armour cubes.
                        state.skip_draw = true;
                    }
                }
            }),
        }),
    )
    .with_visible(VISIBLE[slot])
}

#[cfg(test)]
mod tests {
    use super::*;

    const HAT: &str = r#"{"format_version": "1.12.0", "minecraft:geometry": [{
        "description": {"texture_width": 32, "texture_height": 16},
        "bones": [
            {"name": "armorHead", "pivot": [0, 24, 0], "rotation": [10, 0, 0],
             "cubes": [{"origin": [-4, 32, -4], "size": [8, 2, 8], "uv": [0, 0], "inflate": 0.5}]},
            {"name": "brim", "parent": "armorHead", "pivot": [0, 32, 0], "rotation": [0, 0, 15],
             "cubes": [{"origin": [-6, 32, -6], "size": [12, 1, 12], "uv": [0, 0]},
                       {"origin": [0, 33, 0], "size": [1, 1, 1], "uv": [0, 0], "pivot": [0, 33, 0], "rotation": [0, 45, 0]},
                       {"origin": [0, 34, 0], "size": [1, 1, 1], "uv": {"north": {"uv": [0, 0], "uv_size": [1, 1]}}}]},
            {"name": "armorBody", "pivot": [0, 24, 0], "cubes": [{"origin": [-4, 12, -2], "size": [8, 12, 4], "uv": [0, 0]}]}
        ]}]}"#;

    #[test]
    fn armour_bones_follow_their_humanoid_parts() {
        let head = slot_parts(HAT, 0, "m:hat").unwrap();
        assert_eq!(head.len(), 1);
        assert_eq!(head[0].0, "head");
        let mut mesh = crate::entities::models::humanoid::humanoid::create_mesh(Grow::NONE, 0.0);
        mesh.root().get("head").child_def("geo", head[0].1.clone());
        let model = crate::entities::geom::bake(&LayerDef::create(mesh, 1, 1));
        let rest = model.rest_pose();
        let geo = &rest[model.id("geo")];
        // The armour bone's own rotation goes: the head part turns it.
        assert_eq!((geo.x, geo.y, geo.z, geo.x_rot), (0.0, 0.0, 0.0, 0.0));
        // A child bone: Bedrock pivot (0, 32, 0) is Java (0, -8, 0), its angle kept.
        let brim = &rest[model.id("m:hat:brim")];
        assert_eq!((brim.x, brim.y, brim.z), (0.0, -8.0, 0.0));
        assert!((brim.z_rot - 15f32.to_radians()).abs() < 1e-6);
        // The turned cube is a part of its own; the per-face one is left out.
        assert!(model.find("m:hat:brim#1").is_some());
        assert!(model.find("m:hat:brim#2").is_none());
        // The body bone shows only in the chest slot.
        let chest = slot_parts(HAT, 1, "m:hat").unwrap();
        assert_eq!(chest.iter().map(|p| p.0).collect::<Vec<_>>(), ["body"]);
        assert!(slot_parts(HAT, 3, "m:hat").unwrap().is_empty());
    }

    #[test]
    fn player_meshes_take_each_slot_s_bones_per_face_cubes_too() {
        let model = super::super::geometry::parse(HAT).unwrap();
        let head = geo_part_meshes(&model, 0);
        assert_eq!(head.iter().map(|m| m.0).collect::<Vec<_>>(), ["head"]);
        let Some(bevy::mesh::VertexAttributeValues::Float32x3(pos)) =
            head[0].1.attribute(Mesh::ATTRIBUTE_POSITION)
        else {
            panic!()
        };
        // Hat 6 faces, brim 6, turned cube 6, the per-face cube's one face.
        assert_eq!(pos.len(), 19 * 4);
        // The hat box, its bone's own 10 degrees dropped: Java y -10.5..-7.5 px.
        let ys: Vec<f32> = pos[..24].iter().map(|p| p[1]).collect();
        let (lo, hi) = ys
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &y| (a.min(y), b.max(y)));
        assert!(
            (lo + 10.5).abs() < 1e-3 && (hi + 7.5).abs() < 1e-3,
            "{lo} {hi}"
        );
        // The chest slot: the body only; no boots.
        let chest = geo_part_meshes(&model, 1);
        assert_eq!(chest.iter().map(|m| m.0).collect::<Vec<_>>(), ["body"]);
        assert!(geo_part_meshes(&model, 3).is_empty());
    }

    #[test]
    fn a_hat_s_box_sits_above_the_head_pivot() {
        let head = slot_parts(HAT, 0, "m:hat").unwrap();
        let (_, def) = &head[0];
        let mut mesh = crate::entities::geom::MeshDef::new();
        mesh.root().child_def("geo", def.clone());
        let model = crate::entities::geom::bake(&LayerDef::create(mesh, 1, 1));
        let part = &model.parts[model.id("geo")];
        let ys: Vec<f32> = part
            .arrays()
            .unwrap()
            .positions
            .iter()
            .map(|p| p[1])
            .collect();
        // Bedrock y 32..34 (inflated 0.5) is Java -10.5..-7.5, in blocks.
        let (lo, hi) = ys
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &y| (a.min(y), b.max(y)));
        assert!(
            (lo * 16.0 + 10.5).abs() < 1e-3 && (hi * 16.0 + 7.5).abs() < 1e-3,
            "{lo} {hi}"
        );
        assert_eq!(
            texture_key("m:textures/armor/hat.png").as_deref(),
            Some("m:armor/hat")
        );
    }

    /// irons_artifice's hats bake onto the head (the jar is in the pack,
    /// not the repo).
    #[test]
    #[ignore = "reads tools/moddump/Mods"]
    fn irons_artifice_hats_sit_on_the_head() {
        let jar = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tools/moddump/Mods/irons_artifice-1.21.1-1.1.1.jar");
        let bytes = std::fs::read(jar).unwrap();
        let entries = crate::util::zip::entries(&bytes).unwrap();
        for hat in ["cowboy_hat", "tricorne"] {
            let name = format!("assets/irons_artifice/geo/armor/{hat}.geo.json");
            let e = entries.iter().find(|e| e.name == name).unwrap();
            let text = String::from_utf8(crate::util::zip::read(&bytes, e).unwrap()).unwrap();
            let parts = slot_parts(&text, 0, hat).unwrap();
            assert_eq!(
                parts.iter().map(|p| p.0).collect::<Vec<_>>(),
                ["head"],
                "{hat}"
            );
            let mut mesh =
                crate::entities::models::humanoid::humanoid::create_mesh(Grow::NONE, 0.0);
            mesh.root().get("head").child_def("geo", parts[0].1.clone());
            let model = crate::entities::geom::bake(&LayerDef::create(mesh, 1, 1));
            let geo = &model.parts[model.id("geo")];
            // Above the neck: Java y below 0 (y points down).
            let top = geo
                .arrays()
                .unwrap()
                .positions
                .iter()
                .map(|p| p[1])
                .fold(f32::MAX, f32::min);
            assert!(top < -0.4, "{hat}: {top}");
        }
    }
}
