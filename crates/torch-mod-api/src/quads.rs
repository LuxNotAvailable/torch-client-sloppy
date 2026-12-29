//! Block models as quads, for blocks whose look is cut from another
//! block's model (Java's `BakedModel.getQuads` building on a material's
//! quads: a copycat). Read the material's with [`crate::host::block_quads`],
//! cut and move them, and answer them from [`crate::Plugin::block_model`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Value;
use crate::mc::direction::Direction;
use crate::mc::vec::AABB;

/// A block entity's block as its model depends on it: no position, so the
/// client asks once per distinct view and keeps the answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockModelView {
    /// Its block entity's type id.
    #[serde(rename = "type")]
    pub kind: String,
    /// Its block's id.
    pub block: String,
    #[serde(default)]
    pub props: BTreeMap<String, String>,
    /// The block entity's data ([`crate::BlockEntityView::nbt`]).
    #[serde(default)]
    pub nbt: Value,
}

impl BlockModelView {
    /// A property of its block state.
    pub fn prop(&self, name: &str) -> Option<&str> {
        self.props.get(name).map(String::as_str)
    }
}

/// A face of a block's model, or a piece cut from one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelQuad {
    /// Which of the block's quads it is, or was cut from: it keeps that
    /// one's sprite, tint and shading.
    pub from: u32,
    /// Its corners in blocks, in the order of Java's `BakedQuad` vertices.
    pub pos: [[f32; 3]; 4],
    /// Each corner's texel in the sprite, 0 to 16.
    pub uv: [[f32; 2]; 4],
    /// The side it faces most.
    pub face: Direction,
    /// Left out where the neighbour on this side covers it.
    #[serde(default)]
    pub cull: Option<Direction>,
}

/// Quads cut from one block's model.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BlockPart {
    /// The block they come from (`minecraft:stone`), its layer and tint.
    pub block: String,
    #[serde(default)]
    pub props: BTreeMap<String, String>,
    pub quads: Vec<ModelQuad>,
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    std::array::from_fn(|i| a[i] - b[i])
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn length(a: [f32; 3]) -> f32 {
    dot(a, a).sqrt()
}

impl ModelQuad {
    /// Create's `BakedModelHelper.cropAndMove`: every corner clamped into
    /// `crop` (blocks) with its texel following, then moved by `by`.
    pub fn crop_and_move(&mut self, crop: &AABB, by: [f64; 3]) {
        let before = self.pos;
        let lo = [crop.min_x, crop.min_y, crop.min_z].map(|v| v as f32);
        let hi = [crop.max_x, crop.max_y, crop.max_z].map(|v| v as f32);
        for p in &mut self.pos {
            *p = std::array::from_fn(|i| p[i].max(lo[i]).min(hi[i]));
        }
        self.follow(&before);
        for p in &mut self.pos {
            *p = std::array::from_fn(|i| p[i] + by[i] as f32);
        }
    }

    /// Slides each corner's texel by as much as the corner moved along the
    /// face since `before`, at the face's own texel scale.
    pub fn follow(&mut self, before: &[[f32; 3]; 4]) {
        let [p0, p1, _, p3] = *before;
        let uv = self.uv;
        // Java rounds the scale to whole texels a block.
        let rate = |axis: usize, to: usize, edge: [f32; 3]| {
            let d = length(edge);
            if d == 0.0 {
                0.0
            } else {
                ((uv[to][axis] - uv[0][axis]) / d + 0.5).floor()
            }
        };
        let unit = |edge: [f32; 3]| {
            let d = length(edge).max(1e-6);
            edge.map(|c| c / d)
        };
        let (along3, along1) = (sub(p3, p0), sub(p1, p0));
        let (mut u_axis, mut v_axis) = (unit(along3), unit(along1));
        let (mut u_rate, mut v_rate) = (rate(0, 3, along3), rate(1, 1, along1));
        // The sprite lies turned a quarter on this face.
        if u_rate == 0.0 {
            (u_axis, v_axis) = (v_axis, u_axis);
            (u_rate, v_rate) = (rate(0, 1, along1), rate(1, 3, along3));
        }
        for i in 0..4 {
            let moved = sub(self.pos[i], before[i]);
            self.uv[i][0] += dot(u_axis, moved) * u_rate;
            self.uv[i][1] += dot(v_axis, moved) * v_rate;
        }
    }

    /// Its unit normal (zero for a quad with no area).
    pub fn normal(&self) -> [f32; 3] {
        let [p0, p1, p2, p3] = self.pos;
        let (a, b) = (sub(p2, p0), sub(p3, p1));
        let n = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        let len = length(n);
        if len < 1e-9 {
            [0.0; 3]
        } else {
            n.map(|c| c / len)
        }
    }

    /// Cut to nothing: no area left to draw.
    pub fn is_empty(&self) -> bool {
        self.normal() == [0.0; 3]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A block's top face, its texels as a full cube's.
    fn top() -> ModelQuad {
        ModelQuad {
            from: 0,
            pos: [
                [0.0, 1.0, 0.0],
                [0.0, 1.0, 1.0],
                [1.0, 1.0, 1.0],
                [1.0, 1.0, 0.0],
            ],
            uv: [[0.0, 0.0], [0.0, 16.0], [16.0, 16.0], [16.0, 0.0]],
            face: Direction::Up,
            cull: Some(Direction::Up),
        }
    }

    #[test]
    fn a_cropped_face_keeps_the_texels_under_it() {
        let mut q = top();
        assert!(q.normal()[1] > 0.99);
        q.crop_and_move(&AABB::new(0.5, 0.0, 0.0, 1.0, 1.0, 0.25), [0.0, -0.5, 0.0]);
        assert_eq!(q.pos[0], [0.5, 0.5, 0.0]);
        assert_eq!(q.pos[2], [1.0, 0.5, 0.25]);
        assert_eq!(q.uv, [[8.0, 0.0], [8.0, 4.0], [16.0, 4.0], [16.0, 0.0]]);
    }

    #[test]
    fn a_turned_sprite_is_cropped_along_its_own_axes() {
        let mut q = top();
        q.uv = [[0.0, 16.0], [16.0, 16.0], [16.0, 0.0], [0.0, 0.0]];
        q.crop_and_move(&AABB::new(0.0, 0.0, 0.0, 0.25, 1.0, 1.0), [0.0; 3]);
        assert_eq!(q.uv, [[0.0, 16.0], [16.0, 16.0], [16.0, 12.0], [0.0, 12.0]]);
    }

    #[test]
    fn a_face_outside_the_crop_is_empty() {
        let mut q = top();
        q.crop_and_move(&AABB::new(0.0, 0.0, 0.0, 0.0, 1.0, 1.0), [0.0; 3]);
        assert!(q.is_empty());
    }
}
