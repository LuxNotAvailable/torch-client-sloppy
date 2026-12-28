use std::collections::hash_map::DefaultHasher;
use std::f32::consts::PI;
use std::hash::{Hash, Hasher};

use azalea_registry::builtin::BlockEntityKind;
use bevy::prelude::*;

use crate::blockentities::feed::{BlockEntityData, SignData, SignFace};
use crate::blockentities::text;
use crate::blockentities::{BeRegistry, BeSpec, BeState, BuiltTexture, GeomKey};
use crate::entities::Blend;
use crate::entities::dumped::SignBoard;
use crate::entities::geom::{BakedModel, LayerDef, MeshDef, PartState};
use crate::gui::atlas::GuiAtlas;

/// The board and post are baked block models since 26.3, so only the text is
/// drawn here, and a modded sign's board (`entities::dumped`), whose mod is
/// older.
pub fn register(registry: &mut BeRegistry) {
    registry.add_many(
        &[BlockEntityKind::Sign, BlockEntityKind::HangingSign],
        BeSpec::built(
            "sign_text_front",
            front_key,
            build_front,
            BuiltTexture::Font,
        )
        .with_transform(front_text_transform)
        .with_blend(Blend::Translucent)
        .with_full_bright(front_full_bright),
    );
    registry.add_many(
        &[BlockEntityKind::Sign, BlockEntityKind::HangingSign],
        BeSpec::built("sign_text_back", back_key, build_back, BuiltTexture::Font)
            .with_transform(back_text_transform)
            .with_blend(Blend::Translucent)
            .with_full_bright(back_full_bright),
    );
    registry.add_many(
        &[BlockEntityKind::Sign, BlockEntityKind::HangingSign],
        BeSpec::model(
            "modded_sign",
            board_key,
            board_layer,
            board_texture,
            board_setup,
        )
        .with_transform(board_transform),
    );
}

/// A modded sign's board and texture; none when the package's layer isn't
/// the kind of sign the block is.
fn board(st: &BeState) -> Option<(&SignBoard, &str)> {
    let look = st.state.look.as_deref()?;
    let sign = look.sign.as_ref()?;
    let texture = look.texture(&st.state.block)?;
    (sign.hanging == (st.kind == BlockEntityKind::HangingSign)).then_some((sign, texture))
}

fn board_key(st: &BeState) -> Option<u64> {
    let (sign, texture) = board(st)?;
    let shape = if sign.hanging { "hanging" } else { "plain" };
    Some(GeomKey::new().str(shape).str(texture).finish())
}

fn board_layer(st: &BeState) -> LayerDef {
    match board(st) {
        Some((sign, _)) => sign.layer.clone(),
        None => LayerDef::create(MeshDef::new(), 64, 32),
    }
}

fn board_texture(st: &BeState) -> String {
    board(st).map_or_else(String::new, |(_, texture)| texture.to_owned())
}

/// `SignRenderer` and `HangingSignRenderer`: a wall sign has no post, a
/// hanging one its chains by what it hangs from.
fn board_setup(model: &BakedModel, parts: &mut [PartState], st: &BeState) {
    let wall = is_wall(&st.state.block);
    let attached = !wall && st.state.prop("attached") == "true";
    for (part, visible) in [
        ("stick", !wall),
        ("plank", wall),
        ("vChains", attached),
        ("normalChains", !attached),
    ] {
        if let Some(id) = model.find(part) {
            parts[id].visible = visible;
        }
    }
}

fn board_transform(st: &BeState) -> Transform {
    let hanging = st.kind == BlockEntityKind::HangingSign;
    let ((translation, rotation), scale) = match hanging {
        true => (hanging_base(st), 1.0),
        false => (plain_base(st), 2.0 / 3.0),
    };
    Transform {
        translation,
        rotation,
        scale: Vec3::new(scale, -scale, -scale),
    }
}

pub const WOODS: &[&str] = &[
    "oak", "spruce", "birch", "acacia", "cherry", "jungle", "dark_oak", "pale_oak", "crimson",
    "warped", "mangrove", "bamboo", "poplar",
];

pub fn known_wood(block: &str) -> Option<&'static str> {
    let wood = wood_type(block);
    WOODS.iter().copied().find(|w| *w == wood)
}

pub fn wood_type(block: &str) -> &str {
    for suffix in ["_wall_hanging_sign", "_hanging_sign", "_wall_sign", "_sign"] {
        if let Some(wood) = block.strip_suffix(suffix) {
            return wood;
        }
    }
    block
}

pub(crate) fn is_wall(block: &str) -> bool {
    // A mod may put its material last: `wall_hanging_canvas_sign`.
    let path = block.rsplit(':').next().unwrap_or(block);
    path.ends_with("_sign") && (path.starts_with("wall_") || path.contains("_wall_"))
}

fn sign_angle(st: &BeState) -> f32 {
    if is_wall(&st.state.block) {
        super::chest::facing_y_rot(st.state.facing)
    } else {
        st.state.rotation_degrees()
    }
}

const PLAIN_TEXT_OFFSET: Vec3 = Vec3::new(0.0, 0.333_333_34, 0.046_666_667);

const PLAIN_TEXT_SCALE: f32 = 0.010_416_667;

const HANGING_TEXT_OFFSET: Vec3 = Vec3::new(0.0, -0.32, 0.073);

const HANGING_TEXT_SCALE: f32 = 0.014_062_5;

fn plain_base(st: &BeState) -> (Vec3, Quat) {
    let rotation = Quat::from_rotation_y(-sign_angle(st).to_radians());
    let mut translation = Vec3::new(0.5, 0.5, 0.5);
    if is_wall(&st.state.block) {
        translation += rotation * Vec3::new(0.0, -0.3125, -0.4375);
    }
    (translation, rotation)
}

fn hanging_base(st: &BeState) -> (Vec3, Quat) {
    let rotation = Quat::from_rotation_y(-sign_angle(st).to_radians());
    let translation = Vec3::new(0.5, 0.9375, 0.5) + rotation * Vec3::new(0.0, -0.3125, 0.0);
    (translation, rotation)
}

fn sign_data(st: &BeState) -> Option<&SignData> {
    match &*st.data {
        BlockEntityData::Sign(sign) => Some(sign),
        _ => None,
    }
}

fn face<'a>(st: &'a BeState, front: bool) -> Option<&'a SignFace> {
    let sign = sign_data(st)?;
    Some(if front { &sign.front } else { &sign.back })
}

fn text_key(st: &BeState, front: bool) -> Option<u64> {
    let face = face(st, front)?;
    if face
        .lines
        .iter()
        .all(|line| line.iter().all(|span| span.text.trim().is_empty()))
    {
        return None;
    }
    let style = text::text_style(face, st.draw_outline);
    let mut hasher = DefaultHasher::new();
    face.hash(&mut hasher);
    style.hash(&mut hasher);
    Some(GeomKey::new().mix(hasher.finish()).finish())
}

fn front_key(st: &BeState) -> Option<u64> {
    text_key(st, true)
}

fn back_key(st: &BeState) -> Option<u64> {
    text_key(st, false)
}

fn build_text(st: &BeState, atlas: &GuiAtlas, front: bool) -> Option<Mesh> {
    let face = face(st, front)?;
    let metrics = text::SignKind::of(st.kind)?.metrics();
    text::sign_text_mesh(
        atlas,
        face,
        text::text_style(face, st.draw_outline),
        metrics,
    )
}

fn build_front(st: &BeState, atlas: &GuiAtlas) -> Option<Mesh> {
    build_text(st, atlas, true)
}

fn build_back(st: &BeState, atlas: &GuiAtlas) -> Option<Mesh> {
    build_text(st, atlas, false)
}

fn full_bright(st: &BeState, front: bool) -> bool {
    face(st, front).map(|face| face.glowing).unwrap_or(false)
}

fn front_full_bright(st: &BeState) -> bool {
    full_bright(st, true)
}

fn back_full_bright(st: &BeState) -> bool {
    full_bright(st, false)
}

fn text_transform(st: &BeState, front: bool) -> Transform {
    let (base, rotation, offset, scale) = match st.kind {
        BlockEntityKind::HangingSign => {
            let (translation, rotation) = hanging_base(st);
            (
                translation,
                rotation,
                HANGING_TEXT_OFFSET,
                HANGING_TEXT_SCALE,
            )
        }
        _ => {
            let (translation, rotation) = plain_base(st);
            (translation, rotation, PLAIN_TEXT_OFFSET, PLAIN_TEXT_SCALE)
        }
    };
    let rotation = if front {
        rotation
    } else {
        rotation * Quat::from_rotation_y(PI)
    };
    Transform {
        translation: base + rotation * offset,
        rotation,
        scale: Vec3::new(scale, -scale, scale),
    }
}

fn front_text_transform(st: &BeState) -> Transform {
    text_transform(st, true)
}

fn back_text_transform(st: &BeState) -> Transform {
    text_transform(st, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_sign_block_names_its_wood() {
        assert_eq!(wood_type("oak_sign"), "oak");
        assert_eq!(wood_type("dark_oak_wall_sign"), "dark_oak");
        assert_eq!(wood_type("pale_oak_hanging_sign"), "pale_oak");
        assert_eq!(wood_type("crimson_wall_hanging_sign"), "crimson");
    }

    #[test]
    fn a_modded_sign_s_board_stands_or_hangs_on_a_wall() {
        let st = |block: &str, props: &[(&str, &str)]| {
            let mut st = super::super::test_state(block, props);
            let state = std::sync::Arc::get_mut(&mut st.state).unwrap();
            state.look = Some(std::sync::Arc::new(crate::entities::dumped::test_sign()));
            st
        };
        let standing = st("wood:ash_sign", &[("rotation", "0")]);
        let wall = st("wood:ash_wall_sign", &[("facing", "south")]);
        assert_eq!(board_texture(&standing), "entity/chest/normal");
        let model = crate::entities::geom::bake(&board_layer(&standing));
        for (st, post) in [(&standing, true), (&wall, false)] {
            let mut parts = model.rest_pose();
            board_setup(&model, &mut parts, st);
            assert_eq!(parts[model.id("stick")].visible, post);
        }
        for wall in [
            "oak_wall_sign",
            "a:canvas_wall_sign",
            "a:wall_hanging_canvas_sign",
        ] {
            assert!(is_wall(wall), "{wall}");
        }
        assert!(!is_wall("a:stonewall_sign") && !is_wall("a:hanging_canvas_sign"));
        // The post's foot, 12 pixels down the model, meets the ground.
        let foot = board_transform(&standing).transform_point(Vec3::new(0.0, 0.75, 0.0));
        assert!(foot.abs_diff_eq(Vec3::new(0.5, 0.0, 0.5), 1e-5), "{foot}");
        // A plain board can't serve a hanging sign, nor vanilla's none.
        assert!(board_key(&st("wood:ash_hanging_sign", &[])).is_none());
        assert!(board_key(&super::super::test_state("oak_sign", &[])).is_none());
    }

    #[test]
    fn rotation_segments_are_sixteenths_of_a_turn() {
        for (rotation, degrees) in [("0", 0.0), ("4", 90.0), ("15", 337.5)] {
            let st = super::super::test_state("oak_sign", &[("rotation", rotation)]);
            assert_eq!(st.state.rotation_degrees(), degrees);
        }
    }

    #[test]
    fn the_back_text_faces_backwards() {
        let st = super::super::test_state("oak_sign", &[("rotation", "0")]);
        let front = text_transform(&st, true);
        let back = text_transform(&st, false);
        assert!(front.translation.z > 0.5);
        assert!(back.translation.z < 0.5);
        let turned = front.rotation * Quat::from_rotation_y(PI);
        assert!(back.rotation.abs_diff_eq(turned, 1e-6));
    }
}
