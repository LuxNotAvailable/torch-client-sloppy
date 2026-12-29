//! Block models plugins cut from other blocks' (`Plugin::block_model`:
//! copycats). `store::tick` places each by position; the section mesher
//! draws them with the terrain, each part as the block it's cut from
//! (tint, layer, connected textures).

use std::collections::HashMap;
use std::sync::Arc;

use azalea::block::BlockState;
use parking_lot::{Mutex, RwLock};
use torch_mod_api::mc::direction::Direction;
use torch_mod_api::{BlockModelView, BlockPart, BlockStateView, ModelQuad};

use crate::blocks::bake::{BakedBlock, BakedModel, BakedQuad, BakedSlot};
use crate::terrain::{ATLAS_COLS, BlockGeom, RenderedBlock};

/// A block's model, ready for the mesher.
pub struct Model {
    /// The block it stands for: another one in its cell isn't it.
    block: &'static str,
    /// One stand-in per block it's cut from, holding only the cut quads.
    pub parts: Vec<RenderedBlock>,
}

/// Distinct models kept; past it the cache starts over.
const KEPT: usize = 8192;

/// By modded table generation, state id and data.
type Key = (u32, u16, String);

static PLACED: RwLock<Option<HashMap<[i32; 3], Arc<Model>>>> = RwLock::new(None);
static MADE: Mutex<Option<HashMap<Key, Arc<Model>>>> = Mutex::new(None);

/// The model at `pos`, whose block is `state`.
pub fn at(state: u16, pos: [i32; 3]) -> Option<Arc<Model>> {
    if state <= BlockState::MAX_STATE {
        return None;
    }
    let model = PLACED.read().as_ref()?.get(&pos)?.clone();
    (crate::blocks::modded::with_state(state, |s| s.name) == Some(model.block)).then_some(model)
}

/// Asks for the model of the block entity at `pos`; whether it changed, so
/// its section needs a new mesh.
pub(super) fn place(pos: [i32; 3], state: BlockState, kind: &str, nbt: &serde_json::Value) -> bool {
    let key = (
        crate::blocks::modded::generation(),
        state.id(),
        nbt.to_string(),
    );
    let known = MADE.lock().as_ref().and_then(|m| m.get(&key).cloned());
    let model = known.unwrap_or_else(|| {
        let info = crate::blocks::info::info(state);
        let view = BlockModelView {
            kind: kind.to_owned(),
            block: info.id.to_owned(),
            props: (info.props().iter())
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
            nbt: nbt.clone(),
        };
        let parts = super::block_model(&view).unwrap_or_default();
        let model = Arc::new(Model {
            block: info.id,
            parts: parts.iter().filter_map(stand_in).collect(),
        });
        let mut made = MADE.lock();
        let made = made.get_or_insert_default();
        if made.len() >= KEPT {
            made.clear();
        }
        made.insert(key, model.clone());
        model
    });
    let mut placed = PLACED.write();
    let old = placed.get_or_insert_default().insert(pos, model.clone());
    old.is_none_or(|old| !Arc::ptr_eq(&old, &model))
}

/// Forgets the models where `gone` says so.
pub(super) fn remove(gone: impl Fn(&[i32; 3]) -> bool) {
    if let Some(placed) = PLACED.write().as_mut() {
        placed.retain(|pos, _| !gone(pos));
    }
}

/// A new connection: nothing from the last one stays.
pub(super) fn reset() {
    *PLACED.write() = None;
    *MADE.lock() = None;
}

/// A block state's model: every part's first variant.
fn source(block: &str, props: &BlockStateView) -> Option<(BlockState, Arc<BakedBlock>)> {
    let state = crate::blocks::modded::state_named(block, |k| props.prop(k))?;
    let info = crate::blocks::info::info(state);
    let baked = crate::blocks::registry().baked(state.id(), info.id, &info.map());
    Some((state, baked))
}

fn quads_of(baked: &BakedBlock) -> impl Iterator<Item = &BakedQuad> {
    (baked.parts.iter())
        .filter_map(|slot| slot.choices.first())
        .flat_map(|m| &m.quads)
}

/// The atlas cell a quad's sprite is in: its column and row.
fn cell(quad: &BakedQuad, rows: f32) -> [f32; 2] {
    let mid = |axis: usize| quad.uv.iter().map(|uv| uv[axis]).sum::<f32>() / 4.0;
    [
        (mid(0) * ATLAS_COLS as f32).floor(),
        (mid(1) * rows).floor(),
    ]
}

/// What `host::block_quads` answers. No tint is asked for: that can call
/// the plugin this runs inside.
pub(super) fn block_quads(state: &BlockStateView) -> Vec<ModelQuad> {
    let rows = crate::blocks::registry().atlas_rows() as f32;
    let Some((_, baked)) = source(&state.block, state) else {
        return Vec::new();
    };
    quads_of(&baked)
        .enumerate()
        .map(|(i, q)| {
            let [col, row] = cell(q, rows);
            ModelQuad {
                from: i as u32,
                pos: q.pos,
                uv: q.uv.map(|[u, v]| {
                    [
                        (u * ATLAS_COLS as f32 - col) * 16.0,
                        (v * rows - row) * 16.0,
                    ]
                }),
                face: Direction::from_3d_data_value(i32::from(q.face)),
                cull: q.cull.map(|c| Direction::from_3d_data_value(i32::from(c))),
            }
        })
        .collect()
}

/// `part`'s quads back on the atlas, with the look of the ones they're cut
/// from.
fn cut(part: &BlockPart, baked: &BakedBlock) -> Vec<BakedQuad> {
    let rows = crate::blocks::registry().atlas_rows() as f32;
    let source: Vec<&BakedQuad> = quads_of(baked).collect();
    // Just inside the sprite, so a cut on its edge can't show the next one.
    let texel = |t: f32| t.clamp(0.02, 15.98) / 16.0;
    (part.quads.iter())
        .filter(|q| q.pos.iter().flatten().all(|c| c.abs() <= 8.0))
        .filter(|q| q.uv.iter().flatten().all(|c| c.is_finite()))
        .filter(|q| !q.is_empty())
        .filter_map(|q| {
            let from = *source.get(q.from as usize)?;
            let [col, row] = cell(from, rows);
            let normal = q.normal();
            Some(BakedQuad {
                pos: q.pos,
                uv: (q.uv).map(|[u, v]| {
                    [
                        (col + texel(u)) / ATLAS_COLS as f32,
                        (row + texel(v)) / rows,
                    ]
                }),
                normal,
                face: Direction::get_nearest(normal[0], normal[1], normal[2]).get_3d_data_value()
                    as u8,
                cull: q.cull.map(|c| c.get_3d_data_value() as u8),
                shaded: from.shaded,
                tint: from.tint,
                opaque: from.opaque,
            })
        })
        .collect()
}

fn state_view(part: &BlockPart) -> BlockStateView {
    BlockStateView {
        block: part.block.clone(),
        props: part.props.clone(),
    }
}

/// A rig part's quads (`Geometry::Quads`).
pub(super) fn part_quads(part: &BlockPart) -> Vec<BakedQuad> {
    source(&part.block, &state_view(part)).map_or_else(Vec::new, |(_, baked)| cut(part, &baked))
}

/// `part` as a block for the mesher: the look of the block it's cut from,
/// holding only the cut quads. `None` when nothing is left.
fn stand_in(part: &BlockPart) -> Option<RenderedBlock> {
    let (state, baked) = source(&part.block, &state_view(part))?;
    let quads = cut(part, &baked);
    if quads.is_empty() {
        return None;
    }
    let look = crate::util::block_model::block_visual(state);
    let first = baked.parts.first().and_then(|s| s.choices.first());
    let model = BakedModel {
        quads,
        ambient_occlusion: baked.ambient_occlusion,
        translucent: baked.translucent,
        particle_uv: first.and_then(|m| m.particle_uv),
        ..BakedModel::default()
    };
    let geom = BakedBlock {
        parts: vec![BakedSlot {
            choices: vec![Arc::new(model)],
            weights: vec![1],
            total: 1,
        }],
        ambient_occlusion: baked.ambient_occlusion,
        translucent: baked.translucent,
        ..BakedBlock::default()
    };
    Some(RenderedBlock {
        geom: BlockGeom::Model(Arc::new(geom)),
        is_solid: false,
        full_cube: false,
        waterlogged: false,
        // Java lights a copycat as itself: only an `emissiveRendering`
        // material (magma) stays bright.
        emission: if look.emissive { look.emission } else { 0 },
        cull_group: 0,
        offset: Default::default(),
        shape: 0,
        torch: false,
        ..look
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stone() -> BlockStateView {
        crate::blocks::tests::atlas_once();
        BlockStateView {
            block: "minecraft:stone".into(),
            props: Default::default(),
        }
    }

    #[test]
    fn a_block_cut_from_its_own_quads_looks_the_same() {
        let quads = block_quads(&stone());
        assert_eq!(quads.len(), 6);
        let part = BlockPart {
            block: "minecraft:stone".into(),
            props: Default::default(),
            quads,
        };
        let back = part_quads(&part);
        let (_, baked) = source("minecraft:stone", &stone()).unwrap();
        for (a, b) in back.iter().zip(quads_of(&baked)) {
            assert_eq!((a.pos, a.face, a.cull), (b.pos, b.face, b.cull));
            for (x, y) in a.uv.iter().flatten().zip(b.uv.iter().flatten()) {
                assert!((x - y).abs() < 1e-4, "{x} {y}");
            }
        }
    }

    #[test]
    fn a_cut_block_hides_nothing_behind_it() {
        let mut quads = block_quads(&stone());
        let half = torch_mod_api::mc::vec::AABB::new(0.0, 0.0, 0.0, 1.0, 0.5, 1.0);
        for q in &mut quads {
            q.crop_and_move(&half, [0.0; 3]);
        }
        let part = BlockPart {
            block: "minecraft:stone".into(),
            props: Default::default(),
            quads,
        };
        let rb = stand_in(&part).unwrap();
        assert!(!rb.is_solid && !rb.full_cube && rb.shape == 0);
    }

    #[test]
    fn a_plugin_s_bad_quads_are_dropped() {
        let mut quads = block_quads(&stone());
        quads[0].from = 99;
        quads[1].pos[0][0] = f32::NAN;
        quads[2].pos[0][1] = 1e9;
        quads[3].uv[0][0] = f32::INFINITY;
        let part = BlockPart {
            block: "minecraft:stone".into(),
            props: Default::default(),
            quads,
        };
        assert_eq!(part_quads(&part).len(), 2);
    }
}
