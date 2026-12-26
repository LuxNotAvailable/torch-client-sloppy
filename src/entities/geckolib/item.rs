//! GeckoLib items (models resolving to `builtin/entity`) as free quads for
//! the item model (`items::model`), so the GUI, hands, frames, drops and
//! other players draw them with the model's `display` transforms.

use bevy::math::Vec3;

use super::Kind;
use super::geometry::Model;
use super::molang::Queries;
use crate::items::model::{FaceData, FreeQuad};

/// `GeoItemRenderer` draws the model this far into the block, in blocks.
const OFFSET: Vec3 = Vec3::new(0.5, 0.51, 0.5);

/// An item model's (`ns:item/<path>`) GeckoLib quads, in sixteenths, and
/// its texture as the item atlas names it (`ns:item/<path>`); `None` when
/// no GeckoLib model draws it.
pub fn item_quads(model_path: &str) -> Option<(String, Vec<FreeQuad>)> {
    let (ns, path) = model_path.split_once(':')?;
    let item = format!("{ns}:{}", path.strip_prefix("item/").unwrap_or(path));
    let src = super::item_source(Kind::Item, &item)?;
    let posed = (|| -> Result<_, String> {
        let model = super::geometry::parse(&super::read_text(&src.model)?)?;
        // A missing or broken animation file leaves the model still.
        let all = src
            .animation
            .as_deref()
            .and_then(|a| super::animation::parse(&super::read_text(a).ok()?).ok())
            .unwrap_or_default();
        let idle = super::pick(all.keys())
            .idle
            .and_then(|n| all.get(&n).cloned());
        Ok(quads(&model, idle.as_ref()))
    })();
    let quads = match posed {
        Ok(q) => q,
        Err(e) => {
            crate::log_warn!("mods", "{item}: GeckoLib model not drawn: {e}");
            return None;
        }
    };
    // `ns:textures/item/x.png` as the texture loader names it: `ns:item/x`.
    let (tns, tpath) = src.texture.split_once(':')?;
    let tpath = tpath.strip_prefix("textures/")?.strip_suffix(".png")?;
    Some((format!("{tns}:{tpath}"), quads))
}

/// The model posed as its idle animation's first frame (the rest pose
/// without one), placed as `GeoItemRenderer` places it.
fn quads(model: &Model, idle: Option<&super::animation::Animation>) -> Vec<FreeQuad> {
    let q = Queries::default();
    let matrices = model.matrices(|i| {
        let pose = idle.and_then(|a| a.bone(&model.bones[i].name, &q));
        (pose.unwrap_or_default(), Vec3::ZERO)
    });
    let mut out = Vec::new();
    for (bone, m) in model.bones.iter().zip(&matrices) {
        for quad in &bone.quads {
            out.push(FreeQuad {
                pos: quad
                    .pos
                    .map(|p| ((m.transform_point3(Vec3::from(p)) + OFFSET) * 16.0).to_array()),
                uv: quad.uv.map(|[u, v]| [u * 16.0, v * 16.0]),
                texture: "#geckolib".to_owned(),
                data: FaceData::default(),
            });
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_sits_where_geo_item_renderer_puts_it() {
        let model = super::super::geometry::parse(
            r#"{"format_version": "1.12.0", "minecraft:geometry": [{"description": {"texture_width": 16, "texture_height": 16},
            "bones": [{"name": "gun", "pivot": [0, 0, 0], "cubes": [{"origin": [-1, 0, -1], "size": [2, 2, 2], "uv": [0, 0]}]},
                      {"name": "hammer", "parent": "gun", "pivot": [0, 2, 0], "cubes": [{"origin": [0, 2, 0], "size": [1, 1, 1], "uv": [0, 0]}]}]}]}"#,
        )
        .unwrap();
        let quads = quads(&model, None);
        assert_eq!(quads.len(), 12);
        // The 2-pixel cube centred on x and z, from 0.51 block up.
        let ys: Vec<f32> = quads[..6]
            .iter()
            .flat_map(|q| q.pos.map(|p| p[1]))
            .collect();
        let lowest = ys.iter().copied().fold(f32::MAX, f32::min);
        assert!((lowest - 8.16).abs() < 1e-4);
        assert!(
            quads[..6]
                .iter()
                .all(|q| q.pos.iter().all(|p| (p[0] - 8.0).abs() <= 1.0 + 1e-4))
        );
        // UVs in sixteenths of the texture: a 16 px sheet keeps pixels.
        assert_eq!(quads[0].uv[0], [2.0, 2.0]);
        // An idle frame turns the hammer.
        let anims = super::super::animation::parse(
            r#"{"animations": {"idle": {"loop": true, "bones": {"hammer": {"rotation": [0, 0, 90]}}}}}"#,
        )
        .unwrap();
        let turned = super::quads(&model, anims.get("idle"));
        assert_ne!(turned[6].pos, quads[6].pos);
        assert_eq!(turned[0].pos, quads[0].pos);
    }
}
