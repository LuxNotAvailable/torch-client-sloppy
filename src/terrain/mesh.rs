use std::sync::atomic::{AtomicBool, Ordering};

use super::lighter::{self, QuadLight};
use super::{BlockGeom, Occupancy, RenderedBlock};
use crate::TEXTURE_MAP;
use crate::blocks::bake::tile_uv_rect;
use crate::blocks::rand::position_seed;
use crate::util::javarandom::JavaRandom;
use crate::util::mth::lerp;

static SMOOTH_LIGHTING: AtomicBool = AtomicBool::new(true);

pub fn smooth_lighting_enabled() -> bool {
    SMOOTH_LIGHTING.load(Ordering::Relaxed)
}

pub fn set_smooth_lighting(enabled: bool) {
    SMOOTH_LIGHTING.store(enabled, Ordering::Relaxed);
}

static BIOME_BLEND: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

/// The Biome Blend radius in blocks (vanilla's option, 0 to 7).
pub fn biome_blend() -> i32 {
    i32::from(BIOME_BLEND.load(Ordering::Relaxed))
}

pub fn set_biome_blend(radius: u8) {
    BIOME_BLEND.store(radius.min(7), Ordering::Relaxed);
}

/// Leaf Culling: 0 off (vanilla Fancy, both faces between leaves), 1 smart
/// (one face of a pair, none when buried), 2 full (none between leaves).
static LEAF_CULLING: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(2);

pub fn leaf_culling() -> u8 {
    LEAF_CULLING.load(Ordering::Relaxed)
}

pub fn set_leaf_culling(mode: u8) {
    LEAF_CULLING.store(mode.min(2), Ordering::Relaxed);
}

/// Leaves: 0 fancy (see-through), 1 fast (opaque, culling as solid),
/// 2 hybrid (fast beyond `LEAF_DISTANCE` chunks of the camera's chunk).
static LEAF_MODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
static LEAF_DISTANCE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(4);
/// See-through leaves also draw their faces' inner side.
static LEAF_BACKS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// The camera's chunk, packed (x high, z low), for hybrid leaves.
static CAMERA_CHUNK: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);

/// The leaf options as a tuple: mode, distance, backs, camera chunk.
pub fn leaf_options() -> (u8, u8, bool, (i32, i32)) {
    let c = CAMERA_CHUNK.load(Ordering::Relaxed);
    (
        LEAF_MODE.load(Ordering::Relaxed),
        LEAF_DISTANCE.load(Ordering::Relaxed),
        LEAF_BACKS.load(Ordering::Relaxed),
        ((c >> 32) as i32, c as i32),
    )
}

pub fn set_leaf_options(mode: u8, distance: u8, backs: bool, camera: (i32, i32)) {
    LEAF_MODE.store(mode.min(2), Ordering::Relaxed);
    LEAF_DISTANCE.store(distance, Ordering::Relaxed);
    LEAF_BACKS.store(backs, Ordering::Relaxed);
    CAMERA_CHUNK.store(
        ((camera.0 as i64) << 32) | (camera.1 as u32 as i64),
        Ordering::Relaxed,
    );
}

/// Whether chunk `(cx, cz)` meshes fast leaves, with the camera at `camera`.
pub fn fast_leaves_for(cx: i32, cz: i32, camera: (i32, i32)) -> bool {
    match LEAF_MODE.load(Ordering::Relaxed) {
        1 => true,
        2 => {
            (cx - camera.0).abs().max((cz - camera.1).abs())
                > i32::from(LEAF_DISTANCE.load(Ordering::Relaxed))
        }
        _ => false,
    }
}

thread_local! {
    /// The chunk being meshed on this thread meshes fast leaves.
    static FAST_LEAVES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Set per chunk job (`worker::process_job`).
pub fn set_fast_leaves(fast: bool) {
    FAST_LEAVES.with(|f| f.set(fast));
}

pub fn fast_leaves() -> bool {
    FAST_LEAVES.with(std::cell::Cell::get)
}

static LIGHTING_ENABLED: AtomicBool = AtomicBool::new(true);

pub fn lighting_enabled() -> bool {
    LIGHTING_ENABLED.load(Ordering::Relaxed)
}

pub fn set_lighting_enabled(enabled: bool) {
    LIGHTING_ENABLED.store(enabled, Ordering::Relaxed);
}

fn uv_horizontal(x0: f32, z0: f32, x1: f32, z1: f32, tile: u32, rows: u32) -> [[f32; 2]; 4] {
    let [au0, av0, au1, av1] = tile_uv_rect(tile, rows);
    let u0 = lerp(x0, au0, au1);
    let u1 = lerp(x1, au0, au1);
    let v0 = lerp(z0, av0, av1);
    let v1 = lerp(z1, av0, av1);
    [[u0, v0], [u1, v0], [u1, v1], [u0, v1]]
}

fn uv_ns(x0: f32, x1: f32, y0: f32, y1: f32, tile: u32, rows: u32) -> [[f32; 2]; 4] {
    let [au0, av0, au1, av1] = tile_uv_rect(tile, rows);
    let u0 = lerp(x0, au0, au1);
    let u1 = lerp(x1, au0, au1);
    let fv_top = lerp(1.0 - y1, av0, av1);
    let fv_bot = lerp(1.0 - y0, av0, av1);
    [[u0, fv_bot], [u1, fv_bot], [u1, fv_top], [u0, fv_top]]
}

fn uv_ew(z0: f32, z1: f32, y0: f32, y1: f32, tile: u32, rows: u32) -> [[f32; 2]; 4] {
    let [au0, av0, au1, av1] = tile_uv_rect(tile, rows);
    let u0 = lerp(z0, au0, au1);
    let u1 = lerp(z1, au0, au1);
    let fv_top = lerp(1.0 - y1, av0, av1);
    let fv_bot = lerp(1.0 - y0, av0, av1);
    [[u0, fv_bot], [u1, fv_bot], [u1, fv_top], [u0, fv_top]]
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct PackedVertex {
    pub pos: [i16; 4],
    pub uv: [u16; 2],
    pub light: [u8; 4],
    pub color: [u8; 4],
}

const _: () = assert!(std::mem::size_of::<PackedVertex>() == 20);

#[derive(Default)]
pub struct MeshBuf {
    pub verts: Vec<PackedVertex>,
    pub idx: Vec<u32>,
    /// Cutout indices; the last `torch_count` are torches'.
    pub cutout_idx: Vec<u32>,
    pub torch_count: u32,
    /// The block being meshed is a torch: its cutout quads go to `torch_idx`.
    pub torch: bool,
    torch_idx: Vec<u32>,
    pub min: [i16; 3],
    pub max: [i16; 3],
    /// The block being meshed is randomized (`VERTEX_FREE_ROTATION`).
    pub free_rotation: bool,
    #[cfg(feature = "shader_support")]
    pub pack: Vec<crate::shaderpack::packvertex::PackQuad>,
    #[cfg(feature = "shader_support")]
    pub pack_block: Option<crate::shaderpack::packvertex::PackBlock>,
}

#[cfg(feature = "shader_support")]
fn fluid_face(corners: &[[f32; 3]; 4]) -> usize {
    const DOWN: usize = 0;
    const UP: usize = 1;
    const NORTH: usize = 2;
    const SOUTH: usize = 3;
    const WEST: usize = 4;
    const EAST: usize = 5;
    let e1 = [0, 1, 2].map(|a| corners[1][a] - corners[0][a]);
    let e3 = [0, 1, 2].map(|a| corners[3][a] - corners[0][a]);
    let n = [
        e3[1] * e1[2] - e3[2] * e1[1],
        e3[2] * e1[0] - e3[0] * e1[2],
        e3[0] * e1[1] - e3[1] * e1[0],
    ];
    let (ax, ay, az) = (n[0].abs(), n[1].abs(), n[2].abs());
    if ay >= ax && ay >= az {
        if n[1] >= 0.0 { UP } else { DOWN }
    } else if ax >= az {
        if n[0] >= 0.0 { EAST } else { WEST }
    } else if n[2] >= 0.0 {
        SOUTH
    } else {
        NORTH
    }
}

#[inline]
fn pack_uv(uv: [f32; 2]) -> [u16; 2] {
    [
        (uv[0].clamp(0.0, 1.0) * 65535.0).round() as u16,
        (uv[1].clamp(0.0, 1.0) * 65535.0).round() as u16,
    ]
}

pub const MATERIAL_SOLID: u8 = 0;
pub const MATERIAL_LEAF: u8 = 1;
pub const MATERIAL_PLANT: u8 = 2;
pub const MATERIAL_WATER: u8 = 3;
pub const MATERIAL_LAVA: u8 = 4;
pub const MATERIAL_EMISSIVE_BASE: u8 = 5;

/// Vertex flags (`light[3]`): the face's texture rotation was picked at
/// random (a randomized block), so greedy meshing may change it.
pub const VERTEX_FREE_ROTATION: u8 = 1;

#[inline]
fn pack_light(light: [f32; 2], material: u8, flags: u8) -> [u8; 4] {
    [
        light[0].clamp(0.0, 255.0).round() as u8,
        light[1].clamp(0.0, 255.0).round() as u8,
        material,
        flags,
    ]
}

#[inline]
fn pack_color(c: [f32; 4]) -> [u8; 4] {
    let ch = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
    [ch(c[0]), ch(c[1]), ch(c[2]), ch(c[3])]
}

fn shade_to_linear(shade: f32) -> f32 {
    if shade <= 0.04045 {
        shade / 12.92
    } else {
        ((shade + 0.055) / 1.055).powf(2.4)
    }
}

static SRGB_TO_LINEAR: std::sync::LazyLock<[f32; 256]> = std::sync::LazyLock::new(|| {
    let mut t = [0.0f32; 256];
    for (i, v) in t.iter_mut().enumerate() {
        *v = shade_to_linear(i as f32 / 255.0);
    }
    t
});

#[inline]
fn shade_to_linear_q(shade: f32) -> f32 {
    SRGB_TO_LINEAR[(shade.clamp(0.0, 1.0) * 255.0).round() as usize]
}

impl MeshBuf {
    fn new() -> Self {
        Self {
            min: [i16::MAX; 3],
            max: [i16::MIN; 3],
            ..Default::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.verts.is_empty()
    }

    pub fn index_count(&self) -> usize {
        self.idx.len() + self.cutout_idx.len()
    }

    pub fn bounds(&self) -> ([f32; 3], [f32; 3]) {
        (
            [
                self.min[0] as f32 / 256.0,
                self.min[1] as f32 / 256.0,
                self.min[2] as f32 / 256.0,
            ],
            [
                self.max[0] as f32 / 256.0,
                self.max[1] as f32 / 256.0,
                self.max[2] as f32 / 256.0,
            ],
        )
    }

    fn shrink_to_fit(&mut self) {
        // Torch quads close the cutout range, so a cull can drop them alone.
        self.torch_count = self.torch_idx.len() as u32;
        let torches = std::mem::take(&mut self.torch_idx);
        self.cutout_idx.extend_from_slice(&torches);
        self.verts.shrink_to_fit();
        #[cfg(feature = "shader_support")]
        self.pack.shrink_to_fit();
        self.idx.shrink_to_fit();
        self.cutout_idx.shrink_to_fit();
    }

    fn push_vertex(&mut self, pos: [f32; 3], uv: [u16; 2], light: [u8; 4], color: [u8; 4]) {
        let q = |v: f32| (v * 256.0).round().clamp(i16::MIN as f32, i16::MAX as f32) as i16;
        let p = [q(pos[0]), q(pos[1]), q(pos[2])];
        for axis in 0..3 {
            self.min[axis] = self.min[axis].min(p[axis]);
            self.max[axis] = self.max[axis].max(p[axis]);
        }
        self.verts.push(PackedVertex {
            pos: [p[0], p[1], p[2], 0],
            uv,
            light,
            color,
        });
    }

    fn push_quad(
        &mut self,
        corners: &[[f32; 3]; 4],
        face_uvs: &[[f32; 2]; 4],
        light: [f32; 2],
        tint: [f32; 3],
        material: u8,
    ) {
        let base = self.verts.len() as u32;
        let light = pack_light(light, material, 0);
        let col = pack_color([tint[0], tint[1], tint[2], 1.0]);
        #[cfg(feature = "shader_support")]
        let col = match &self.pack_block {
            Some(block) => pack_color(block.fluid_color(block.tint, fluid_face(corners))),
            None => col,
        };
        for i in 0..4 {
            self.push_vertex(corners[i], pack_uv(face_uvs[i]), light, col);
        }
        #[cfg(feature = "shader_support")]
        if let Some(block) = &self.pack_block {
            let e1 = [
                corners[1][0] - corners[0][0],
                corners[1][1] - corners[0][1],
                corners[1][2] - corners[0][2],
            ];
            let e3 = [
                corners[3][0] - corners[0][0],
                corners[3][1] - corners[0][1],
                corners[3][2] - corners[0][2],
            ];
            let normal = [
                e3[1] * e1[2] - e3[2] * e1[1],
                e3[2] * e1[0] - e3[0] * e1[2],
                e3[0] * e1[1] - e3[1] * e1[0],
            ];
            self.pack.push(crate::shaderpack::packvertex::quad(
                block, corners, face_uvs, normal,
            ));
        }
        self.idx
            .extend_from_slice(&[base + 2, base + 1, base, base + 3, base + 2, base]);
    }

    #[inline]
    fn push_baked(
        &mut self,
        quad: &crate::blocks::BakedQuad,
        wx: f32,
        wy: f32,
        wz: f32,
        lit: &QuadLight,
        tint: [f32; 3],
        material: u8,
    ) {
        let base = self.verts.len() as u32;
        let shade = shade_to_linear_q(lit.face_shade);
        // The face's own colour (`neoforge_data`): sRGB for packs, whose
        // tints are, linear here.
        let own = quad.data().map(|d| d.tinted([1.0; 3]));
        let tint = own.map_or(tint, |own| {
            std::array::from_fn(|k| tint[k] * shade_to_linear_q(own[k]))
        });
        for i in 0..4 {
            let p = quad.pos[i];
            let ao = shade_to_linear_q(lit.shade[i]);
            let color = pack_color([ao * tint[0], ao * tint[1], ao * tint[2], shade]);
            #[cfg(feature = "shader_support")]
            let color = match &self.pack_block {
                Some(block) => {
                    let mut quad_tint = if quad.tint >= 0 { block.tint } else { [1.0; 3] };
                    if let Some(own) = own {
                        quad_tint = std::array::from_fn(|k| quad_tint[k] * own[k]);
                    }
                    pack_color(block.color(quad_tint, lit.face_shade, lit.shade[i]))
                }
                None => color,
            };
            let flags = if self.free_rotation {
                VERTEX_FREE_ROTATION
            } else {
                0
            };
            let light = pack_light(lit.light[i], material, flags);
            self.push_vertex(
                [p[0] + wx, p[1] + wy, p[2] + wz],
                pack_uv(quad.uv[i]),
                light,
                color,
            );
        }
        #[cfg(feature = "shader_support")]
        if let Some(block) = &self.pack_block {
            let corners = quad.pos.map(|p| [p[0] + wx, p[1] + wy, p[2] + wz]);
            self.pack.push(crate::shaderpack::packvertex::quad(
                block,
                &corners,
                &quad.uv,
                quad.normal,
            ));
        }
        let idx = if quad.opaque {
            &mut self.idx
        } else if self.torch {
            &mut self.torch_idx
        } else {
            &mut self.cutout_idx
        };
        idx.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
}

#[allow(clippy::too_many_arguments)]
fn face_geom(
    x0: f32,
    y0: f32,
    z0: f32,
    x1: f32,
    y1: f32,
    z1: f32,
    face: usize,
    tile: u32,
    atlas_rows: u32,
) -> ([[f32; 3]; 4], [f32; 3], [[f32; 2]; 4]) {
    match face {
        0 => (
            [[x0, y1, z0], [x1, y1, z0], [x1, y1, z1], [x0, y1, z1]],
            [0., 1., 0.],
            uv_horizontal(x0, z0, x1, z1, tile, atlas_rows),
        ),
        1 => (
            [[x0, y0, z1], [x1, y0, z1], [x1, y0, z0], [x0, y0, z0]],
            [0., -1., 0.],
            uv_horizontal(x0, z0, x1, z1, tile, atlas_rows),
        ),
        2 => (
            [[x1, y0, z0], [x1, y0, z1], [x1, y1, z1], [x1, y1, z0]],
            [1., 0., 0.],
            uv_ew(z0, z1, y0, y1, tile, atlas_rows),
        ),
        3 => (
            [[x0, y0, z1], [x0, y0, z0], [x0, y1, z0], [x0, y1, z1]],
            [-1., 0., 0.],
            uv_ew(z0, z1, y0, y1, tile, atlas_rows),
        ),
        4 => (
            [[x1, y0, z1], [x0, y0, z1], [x0, y1, z1], [x1, y1, z1]],
            [0., 0., 1.],
            uv_ns(x0, x1, y0, y1, tile, atlas_rows),
        ),
        _ => (
            [[x0, y0, z0], [x1, y0, z0], [x1, y1, z0], [x0, y1, z0]],
            [0., 0., -1.],
            uv_ns(x0, x1, y0, y1, tile, atlas_rows),
        ),
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_face(
    wx: f32,
    wy: f32,
    wz: f32,
    x0: f32,
    y0: f32,
    z0: f32,
    x1: f32,
    y1: f32,
    z1: f32,
    face: usize,
    tile: u32,
    atlas_rows: u32,
    light: [f32; 2],
    tint: [f32; 3],
    material: u8,
    buf: &mut MeshBuf,
) {
    let (mut corners, _normal, face_uvs) =
        face_geom(x0, y0, z0, x1, y1, z1, face, tile, atlas_rows);
    for c in &mut corners {
        c[0] += wx;
        c[1] += wy;
        c[2] += wz;
    }
    buf.push_quad(&corners, &face_uvs, light, tint, material);
}

const CULL_NBR: [(i32, i32, i32); 6] = [
    (0, -1, 0),
    (0, 1, 0),
    (0, 0, -1),
    (0, 0, 1),
    (-1, 0, 0),
    (1, 0, 0),
];

/// Whether a block state is a nether portal, drawn blended.
fn is_portal(state: u16) -> bool {
    azalea::block::BlockState::try_from(u32::from(state)).is_ok_and(|s| {
        azalea_registry::builtin::BlockKind::from(s)
            == azalea_registry::builtin::BlockKind::NetherPortal
    })
}

pub fn build_section_mesh(
    blocks: &[(i32, i32, i32, &RenderedBlock)],
    x_base: i32,
    y_base: i32,
    z_base: i32,
    atlas_rows: u32,
    occ: &Occupancy,
) -> (MeshBuf, MeshBuf) {
    let mut buf = MeshBuf::new();
    let mut water = MeshBuf::new();
    // Lighting off is unlit: every face at full brightness.
    let unshaded = [1.0; 6];
    let cardinal = if lighting_enabled() {
        crate::client::dimension::current().cardinal()
    } else {
        &unshaded
    };
    let (water_still, water_flow) = {
        let m = TEXTURE_MAP.get();
        let still = m.and_then(|m| m.get("water_still").copied()).unwrap_or(0);
        let flow = m.and_then(|m| m.get("water_flow").copied()).unwrap_or(0);
        (still, flow)
    };

    #[cfg(feature = "shader_support")]
    let pack_ids = crate::shaderpack::packvertex::current();
    #[cfg(feature = "shader_support")]
    let water_pack_id = pack_ids.as_ref().map(|ids| {
        ids.of(
            azalea::block::BlockState::from(azalea_registry::builtin::BlockKind::Water).id() as u16,
        )
    });

    for (bx, by, bz, rb) in blocks {
        let (wx, wy, wz) = (
            (*bx - x_base) as f32,
            (*by - y_base) as f32,
            (*bz - z_base) as f32,
        );
        #[cfg(feature = "shader_support")]
        let pack_block = |rb: &RenderedBlock| {
            (pack_ids.as_ref()).map(|ids| crate::shaderpack::packvertex::PackBlock {
                id: ids.of(rb.state),
                emission: rb.emission,
                cell: [wx, wy, wz],
                tint: [1.0; 3],
                shades: *cardinal,
                lighting: ids.lighting(),
            })
        };
        // A model a plugin cuts from other blocks' (a copycat): each part
        // drawn as the block it's cut from.
        if let Some(model) = crate::modapi::block_models::at(rb.state, [*bx, *by, *bz]) {
            for part in &model.parts {
                let BlockGeom::Model(baked) = &part.geom else {
                    continue;
                };
                let target = if part.translucent {
                    &mut water
                } else {
                    &mut buf
                };
                #[cfg(feature = "shader_support")]
                {
                    target.pack_block = pack_block(part);
                }
                emit_baked(
                    wx, wy, wz, part, baked, occ, *bx, *by, *bz, cardinal, target,
                );
            }
        }
        #[cfg(feature = "shader_support")]
        if let Some(block) = pack_block(rb) {
            buf.pack_block = Some(block);
            water.pack_block = Some(block);
        }

        if let Some(quads) = crate::blockentities::bake::quads_at(rb.state, [*bx, *by, *bz]) {
            emit_block_entity(wx, wy, wz, &quads, occ, (*bx, *by, *bz), cardinal, &mut buf);
        }

        match &rb.geom {
            BlockGeom::Model(baked) => {
                // Vanilla's translucent layer (glass, ice, slime, honey, the
                // portal) blends with the water, pack or not.
                let target = if rb.translucent || is_portal(rb.state) {
                    &mut water
                } else {
                    &mut buf
                };
                emit_baked(wx, wy, wz, rb, baked, occ, *bx, *by, *bz, cardinal, target);
            }
            BlockGeom::Fluid {
                amount,
                still,
                flow,
                lava,
                kind,
                tint: rgb,
            } => {
                let is_water = *kind == super::FLUID_WATER;
                let modded = *kind >= super::FLUID_MODDED;
                let rgb = [
                    ((rgb >> 16) & 0xFF) as f32 / 255.0,
                    ((rgb >> 8) & 0xFF) as f32 / 255.0,
                    (rgb & 0xFF) as f32 / 255.0,
                ];
                let tint = if modded {
                    rgb
                } else if is_water {
                    occ.blend(
                        *bx,
                        *by,
                        *bz,
                        biome_blend(),
                        crate::util::biome_color::water_ratio,
                    )
                } else {
                    crate::util::biome_color::NEUTRAL
                };
                // A modded fluid draws in the translucent layer, as NeoForge's
                // fluids usually ask; lava stays solid.
                let dest = if *lava { &mut buf } else { &mut water };
                #[cfg(feature = "shader_support")]
                if let Some(block) = dest.pack_block.as_mut() {
                    block.tint = if is_water {
                        crate::util::biome_color::pack_water(occ.biome(*bx, *by, *bz))
                    } else if modded {
                        rgb
                    } else {
                        [1.0; 3]
                    };
                }
                let material = if is_water {
                    MATERIAL_WATER
                } else if *lava {
                    MATERIAL_LAVA
                } else {
                    MATERIAL_SOLID
                };
                emit_fluid(
                    wx,
                    wy,
                    wz,
                    (material, *kind),
                    *amount,
                    *still,
                    *flow,
                    atlas_rows,
                    occ,
                    *bx,
                    *by,
                    *bz,
                    tint,
                    dest,
                );
            }
        }

        if rb.waterlogged {
            #[cfg(feature = "shader_support")]
            if let (Some(block), Some(id)) = (water.pack_block.as_mut(), water_pack_id) {
                block.id = id;
                block.emission = 0;
                block.tint = crate::util::biome_color::pack_water(occ.biome(*bx, *by, *bz));
            }
            let tint = occ.blend(
                *bx,
                *by,
                *bz,
                biome_blend(),
                crate::util::biome_color::water_ratio,
            );
            emit_fluid(
                wx,
                wy,
                wz,
                (MATERIAL_WATER, super::FLUID_WATER),
                8,
                water_still,
                water_flow,
                atlas_rows,
                occ,
                *bx,
                *by,
                *bz,
                tint,
                &mut water,
            );
        }
    }
    buf.shrink_to_fit();
    water.shrink_to_fit();
    (buf, water)
}

#[allow(clippy::too_many_arguments)]
fn emit_baked(
    wx: f32,
    wy: f32,
    wz: f32,
    rb: &RenderedBlock,
    baked: &crate::blocks::BakedBlock,
    occ: &Occupancy,
    bx: i32,
    by: i32,
    bz: i32,
    cardinal: &[f32; 6],
    buf: &mut MeshBuf,
) {
    let mut random = baked
        .randomized
        .then(|| JavaRandom::new(position_seed(bx, by, bz)));
    buf.free_rotation = baked.randomized;
    buf.torch = rb.torch;

    let [ox, oy, oz] = rb.offset.at(bx, bz);
    let (wx, wy, wz) = (wx + ox, wy + oy, wz + oz);

    // Lighting off is unlit: no ambient occlusion (and no face shading, see
    // `build_section_mesh`).
    let smooth = lighting_enabled()
        && smooth_lighting_enabled()
        && baked.ambient_occlusion
        && rb.emission == 0;
    let collision_full = occ.is_full_cube(bx, by, bz);

    let tint = match rb.tint_kind {
        super::TintKind::None => crate::util::biome_color::NEUTRAL,
        super::TintKind::Grass => occ.blend(
            bx,
            by,
            bz,
            biome_blend(),
            crate::util::biome_color::grass_ratio,
        ),
        super::TintKind::Foliage => occ.blend(
            bx,
            by,
            bz,
            biome_blend(),
            crate::util::biome_color::foliage_ratio,
        ),
        super::TintKind::DryFoliage => occ.blend(
            bx,
            by,
            bz,
            biome_blend(),
            crate::util::biome_color::dry_foliage_ratio,
        ),
        super::TintKind::Redstone(power) => crate::util::biome_color::redstone_ratio(power),
        super::TintKind::Stem(age) => crate::util::biome_color::stem_ratio(age),
        super::TintKind::Water => occ.blend(
            bx,
            by,
            bz,
            biome_blend(),
            crate::util::biome_color::water_ratio,
        ),
        super::TintKind::Modded(id) => crate::util::block_model::modded_tint(id),
        super::TintKind::Color(rgb) => crate::util::block_model::rgb_ratio(rgb),
    };
    #[cfg(feature = "shader_support")]
    if let Some(block) = buf.pack_block.as_mut() {
        use crate::util::biome_color as bc;
        block.tint = match rb.tint_kind {
            super::TintKind::None => [1.0; 3],
            // Blended as the built-in path's (item 40).
            super::TintKind::Grass => occ.blend(bx, by, bz, biome_blend(), bc::pack_grass),
            super::TintKind::Foliage => occ.blend(bx, by, bz, biome_blend(), bc::pack_foliage),
            super::TintKind::DryFoliage => {
                occ.blend(bx, by, bz, biome_blend(), bc::pack_dry_foliage)
            }
            super::TintKind::Redstone(power) => bc::redstone_ratio(power),
            super::TintKind::Stem(age) => bc::stem_ratio(age),
            super::TintKind::Water => occ.blend(bx, by, bz, biome_blend(), bc::pack_water),
            super::TintKind::Modded(id) => crate::util::block_model::modded_tint(id),
            super::TintKind::Color(rgb) => crate::util::block_model::rgb_ratio(rgb),
        };
    }

    let sways = false;
    let material = if rb.emission > 0 {
        MATERIAL_EMISSIVE_BASE + rb.emission.min(15)
    } else if rb.cull_group == crate::util::block_model::LEAVES_CULL_GROUP && !rb.is_solid {
        MATERIAL_LEAF
    } else if sways {
        MATERIAL_PLANT
    } else {
        MATERIAL_SOLID
    };

    for part in &baked.parts {
        let model = match (&mut random, part.choices.len()) {
            (Some(random), 2..) => part.pick(random.next_int(part.total)),
            _ => &part.choices[0],
        };
        for quad in &model.quads {
            // Vanilla panes leave their top and bottom edges without a
            // cullface, so stacked panes show a line between them. A face
            // flush with the block's side hides against its own kind.
            if quad.cull.is_none()
                && rb.cull_group != 0
                && rb.cull_group != crate::util::block_model::LEAVES_CULL_GROUP
                && flush_side(quad).is_some_and(|side| {
                    let (dx, dy, dz) = CULL_NBR[side];
                    occ.same_cull_group(bx + dx, by + dy, bz + dz, rb.cull_group)
                })
            {
                continue;
            }
            if let Some(cull) = quad.cull {
                let (dx, dy, dz) = CULL_NBR[cull as usize];
                let (nx, ny, nz) = (bx + dx, by + dy, bz + dz);
                if occ.is_solid(nx, ny, nz) {
                    continue;
                }
                // Covered by the neighbour's facing side (a stair's back, a
                // slab beside a slab).
                if let Some(face) = crate::blocks::shape::footprint(&quad.pos, cull as usize)
                    && occ.side_covers(nx, ny, nz, cull as usize ^ 1, &face)
                {
                    continue;
                }
                let neighbour_in_group = occ.same_cull_group(nx, ny, nz, rb.cull_group);
                if rb.cull_group == crate::util::block_model::LEAVES_CULL_GROUP {
                    // Smart: one face of a pair is enough, and a face with a
                    // second leaf or solid block behind its neighbour is buried
                    // (MoreCulling's depth 2). Full: none; off: both.
                    let culled = match leaf_culling() {
                        0 => false,
                        1 => cull % 2 == 0 || leaf_buried(occ, (nx, ny, nz), (dx, dy, dz)),
                        _ => true,
                    };
                    if neighbour_in_group && culled {
                        continue;
                    }
                } else if neighbour_in_group {
                    continue;
                }
            }
            let face_shade = quad.shade(cardinal);
            // No ambient occlusion on light sources (vanilla's `useAmbientOcclusion`).
            let data = quad.data();
            let ao = data.is_none_or(|d| d.ambient_occlusion);
            let mut lit = if smooth && ao && rb.emission == 0 {
                lighter::ambient_occlusion(
                    occ,
                    (bx, by, bz),
                    quad.face as usize,
                    &quad.pos,
                    face_shade,
                )
            } else {
                let cubic = lighter::quad_is_cubic(&quad.pos, quad.face as usize, collision_full);
                let light_at = if cubic {
                    lighter::offset((bx, by, bz), quad.face as usize)
                } else {
                    (bx, by, bz)
                };
                QuadLight::flat(face_shade, flat_light_coords(occ, (bx, by, bz), light_at))
            };
            if let Some(d) = data {
                // At least the face's own light (`applyBakedLighting`).
                let least = [d.block_light, d.sky_light].map(|l| f32::from(l) * 16.0);
                for l in &mut lit.light {
                    *l = [l[0].max(least[0]), l[1].max(least[1])];
                }
            }
            let quad_tint = if quad.tint >= 0 {
                tint
            } else {
                crate::util::biome_color::NEUTRAL
            };
            if material == MATERIAL_LEAF && fast_leaves() {
                // Fast leaves cull as solid; the shader fills their holes.
                buf.push_baked(quad, wx, wy, wz, &lit, quad_tint, material);
                #[cfg(feature = "shader_support")]
                if buf.pack_block.is_some() && !quad.opaque {
                    // Packs can't fill holes; their solid pass skips the alpha test.
                    let n = buf.cutout_idx.len() - 6;
                    let moved: Vec<u32> = buf.cutout_idx.drain(n..).collect();
                    buf.idx.extend_from_slice(&moved);
                }
                continue;
            }
            // Connected textures: the quad moved onto the rule's tile.
            let swapped;
            let quad = match ctm_tile(quad, model.particle_uv, rb, occ, (bx, by, bz)) {
                Some(q) => {
                    swapped = q;
                    &swapped
                }
                None => quad,
            };
            buf.push_baked(quad, wx, wy, wz, &lit, quad_tint, material);
            if material == MATERIAL_LEAF && !quad.opaque && LEAF_BACKS.load(Ordering::Relaxed) {
                // The face's inner side: the same corners, wound the other way.
                let n = buf.cutout_idx.len();
                if n >= 6 {
                    let b = buf.cutout_idx[n - 6];
                    buf.cutout_idx
                        .extend_from_slice(&[b, b + 2, b + 1, b, b + 3, b + 2]);
                }
            }
        }
    }
}

/// A baked block entity: flat-lit from its own cell, shaded by facing, like
/// the entity lighting its rig would get.
#[allow(clippy::too_many_arguments)]
fn emit_block_entity(
    wx: f32,
    wy: f32,
    wz: f32,
    quads: &[crate::blocks::BakedQuad],
    occ: &Occupancy,
    at: (i32, i32, i32),
    cardinal: &[f32; 6],
    buf: &mut MeshBuf,
) {
    buf.free_rotation = false;
    buf.torch = false;
    let light = flat_light_coords(occ, at, at);
    for quad in quads {
        let lit = QuadLight::flat(quad.shade(cardinal), light);
        buf.push_baked(
            quad,
            wx,
            wy,
            wz,
            &lit,
            crate::util::biome_color::NEUTRAL,
            MATERIAL_SOLID,
        );
    }
}

/// `quad` on the tile a connected-texture rule picks for it, if any.
fn ctm_tile(
    quad: &crate::blocks::BakedQuad,
    particle_uv: Option<[f32; 4]>,
    rb: &RenderedBlock,
    occ: &Occupancy,
    pos: (i32, i32, i32),
) -> Option<crate::blocks::BakedQuad> {
    if !super::ctm::tracks_kinds() {
        return None;
    }
    let rows = *crate::ATLAS_ROWS.get()? as f32;
    let cols = super::ATLAS_COLS as f32;
    let tile_at =
        |u: f32, v: f32| (v * rows).floor() as u32 * super::ATLAS_COLS + (u * cols).floor() as u32;
    let mid = quad
        .uv
        .iter()
        .fold([0.0f32; 2], |a, u| [a[0] + u[0] / 4.0, a[1] + u[1] / 4.0]);
    let cell = [(mid[0] * cols).floor(), (mid[1] * rows).floor()];
    let tile = tile_at(mid[0], mid[1]);
    let main = particle_uv.map(|r| tile_at((r[0] + r[2]) / 2.0, (r[1] + r[3]) / 2.0));
    let kind = super::ctm::kind_of(rb.state);
    let to = super::ctm::tile_for(
        kind,
        tile,
        main,
        quad.face,
        uv_dirs(quad),
        pos,
        flush_side(quad).is_some(),
        |(x, y, z)| occ.kind_at(x, y, z),
    )?;
    if to == tile {
        return None;
    }
    let shift = [
        ((to % super::ATLAS_COLS) as f32 - cell[0]) / cols,
        ((to / super::ATLAS_COLS) as f32 - cell[1]) / rows,
    ];
    let mut q = quad.clone();
    for uv in &mut q.uv {
        uv[0] += shift[0];
        uv[1] += shift[1];
    }
    // The pane's edge texture: the post's top face shows it.
    let edge = match &rb.geom {
        BlockGeom::Model(baked) => baked
            .parts
            .iter()
            .flat_map(|p| p.choices.iter())
            .flat_map(|m| m.quads.iter())
            .filter(|e| e.face == 1)
            .map(|e| {
                let m =
                    e.uv.iter()
                        .fold([0.0f32; 2], |a, u| [a[0] + u[0] / 4.0, a[1] + u[1] / 4.0]);
                tile_at(m[0], m[1])
            })
            .find(|&t| Some(t) != main && t != tile),
        _ => None,
    };
    pane_end_strip(&mut q, quad, kind, pos, occ, [cols, rows], cell, to, edge);
    Some(q)
}

/// A pane's middle strip (`glass_pane_noside`, texels 7 to 9) at a row's
/// open end samples the frame column on that side instead, so the row ends
/// in an edge; vanilla's half pane never reaches the frame otherwise. A
/// strip open on both sides is the row's end cap, and takes the pane's
/// `edge` texture like its other edges.
#[allow(clippy::too_many_arguments, reason = "the quad's atlas context")]
fn pane_end_strip(
    q: &mut crate::blocks::BakedQuad,
    quad: &crate::blocks::BakedQuad,
    kind: u32,
    pos: (i32, i32, i32),
    occ: &Occupancy,
    [cols, rows]: [f32; 2],
    cell: [f32; 2],
    to: u32,
    edge: Option<u32>,
) {
    let local: Vec<f32> = quad.uv.iter().map(|uv| (uv[0] * cols).fract()).collect();
    let (lo, hi) = local
        .iter()
        .fold((1.0f32, 0.0f32), |(a, b), &u| (a.min(u), b.max(u)));
    let width = hi - lo;
    if width > 2.5 / 16.0 || ((lo + hi) / 2.0 - 0.5).abs() > 0.05 {
        return;
    }
    let Some(dirs) = uv_dirs(quad) else { return };
    let [left, right] = super::ctm::open_sides(kind, dirs, pos, |(x, y, z)| occ.kind_at(x, y, z));
    let start = match (left, right) {
        (true, false) => 0.0,
        (false, true) => 1.0 - width,
        (true, true) => {
            if let Some(edge) = edge {
                let shift = [
                    ((edge % super::ATLAS_COLS) as f32 - cell[0]) / cols,
                    ((edge / super::ATLAS_COLS) as f32 - cell[1]) / rows,
                ];
                for (uv, from) in q.uv.iter_mut().zip(quad.uv) {
                    *uv = [from[0] + shift[0], from[1] + shift[1]];
                }
            }
            return;
        }
        (false, false) => return,
    };
    // Kept off the tile's very edge, as `tile_uv_rect` does.
    let inset = 0.02 / 16.0;
    let col = (to % super::ATLAS_COLS) as f32;
    for (uv, u) in q.uv.iter_mut().zip(local) {
        let moved = (start + (u - lo)).clamp(inset, 1.0 - inset);
        uv[0] = (col + moved) / cols;
    }
}

/// The side (`CULL_NBR` index) `quad` lies flush on, if any.
fn flush_side(quad: &crate::blocks::BakedQuad) -> Option<usize> {
    let face = usize::from(quad.face);
    let (axis, at) = match face {
        0 => (1, 0.0),
        1 => (1, 1.0),
        2 => (2, 0.0),
        3 => (2, 1.0),
        4 => (0, 0.0),
        5 => (0, 1.0),
        _ => return None,
    };
    quad.pos
        .iter()
        .all(|p| (p[axis] - at).abs() < 1e-4)
        .then_some(face)
}

/// The world axes along which `quad`'s texture runs left, down, right and
/// up, from its corner uvs. `None` when an edge is too short to tell.
fn uv_dirs(quad: &crate::blocks::BakedQuad) -> Option<super::ctm::Dirs> {
    // The unit world axis along which uv component `c` grows.
    let axis = |c: usize| -> Option<(i32, i32, i32)> {
        let (dp, du) = (0..4)
            .map(|i| {
                let (a, b) = (quad.pos[i], quad.pos[(i + 1) % 4]);
                (
                    [b[0] - a[0], b[1] - a[1], b[2] - a[2]],
                    quad.uv[(i + 1) % 4][c] - quad.uv[i][c],
                )
            })
            .max_by(|x, y| x.1.abs().total_cmp(&y.1.abs()))?;
        if du.abs() < 1e-6 {
            return None;
        }
        let k = (0..3).max_by(|&x, &y| dp[x].abs().total_cmp(&dp[y].abs()))?;
        let s = if (dp[k] > 0.0) == (du > 0.0) { 1 } else { -1 };
        let mut v = [0; 3];
        v[k] = s;
        Some((v[0], v[1], v[2]))
    };
    let (u, v) = (axis(0)?, axis(1)?);
    let neg = |(x, y, z): (i32, i32, i32)| (-x, -y, -z);
    // Texture v grows downwards.
    Some([neg(u), v, u, neg(v)])
}

fn leaf_buried(occ: &Occupancy, (x, y, z): (i32, i32, i32), (dx, dy, dz): (i32, i32, i32)) -> bool {
    let (x, y, z) = (x + dx, y + dy, z + dz);
    occ.is_solid(x, y, z)
        || occ.same_cull_group(x, y, z, crate::util::block_model::LEAVES_CULL_GROUP)
}

fn flat_light_coords(occ: &Occupancy, state: (i32, i32, i32), pos: (i32, i32, i32)) -> u32 {
    if occ.is_emissive(state.0, state.1, state.2) {
        return lighter::coords::FULL_BRIGHT;
    }
    let packed = lighter::coords::pack(
        occ.block_light(pos.0, pos.1, pos.2),
        occ.sky_light(pos.0, pos.1, pos.2),
    );
    let emission = occ.emission(state.0, state.1, state.2);
    if lighter::coords::block(packed) < emission as u32 {
        lighter::coords::with_block(packed, emission)
    } else {
        packed
    }
}

fn fluid_flow(occ: &Occupancy, bx: i32, by: i32, bz: i32, self_height: f32) -> (f32, f32) {
    const DIRS: [(i32, i32); 4] = [(0, 1), (0, -1), (1, 0), (-1, 0)];
    let mut flow_x = 0.0f32;
    let mut flow_z = 0.0f32;
    for (dx, dz) in DIRS {
        let (nx, nz) = (bx + dx, bz + dz);
        let neighbor_height = occ.fluid_own_height(nx, by, nz);
        let distance = if neighbor_height == 0.0 {
            if occ.is_solid(nx, by, nz) {
                0.0
            } else {
                let below = occ.fluid_own_height(nx, by - 1, nz);
                if below > 0.0 {
                    self_height - (below - super::fluid_surface(8))
                } else {
                    0.0
                }
            }
        } else {
            self_height - neighbor_height
        };
        if distance != 0.0 {
            flow_x += dx as f32 * distance;
            flow_z += dz as f32 * distance;
        }
    }
    (flow_x, flow_z)
}

fn flowing_top_uvs(flow_x: f32, flow_z: f32, tile: u32, ar: u32) -> [[f32; 2]; 4] {
    let [u0, v0, u1, v1] = tile_uv_rect(tile, ar);
    let get_u = |t: f32| lerp(t, u0, u1);
    let get_v = |t: f32| lerp(t, v0, v1);
    let angle = flow_z.atan2(flow_x) - std::f32::consts::FRAC_PI_2;
    let c = angle.cos() * 0.25;
    let s = angle.sin() * 0.25;
    [
        [get_u(0.5 - c - s), get_v(0.5 - c + s)],
        [get_u(0.5 + c - s), get_v(0.5 - c - s)],
        [get_u(0.5 + c + s), get_v(0.5 + c - s)],
        [get_u(0.5 - c + s), get_v(0.5 + c + s)],
    ]
}

fn corner_height_input(occ: &Occupancy, x: i32, y: i32, z: i32, kind: u8) -> f32 {
    if occ.same_fluid(x, y, z, kind) {
        if occ.same_fluid(x, y + 1, z, kind) {
            1.0
        } else {
            occ.fluid_own_height(x, y, z)
        }
    } else if occ.is_solid(x, y, z) {
        -1.0
    } else {
        0.0
    }
}

fn add_weighted(w: &mut [f32; 2], height: f32) {
    if height >= 0.8 {
        w[0] += height * 10.0;
        w[1] += 10.0;
    } else if height >= 0.0 {
        w[0] += height;
        w[1] += 1.0;
    }
}

fn corner_height(self_height: f32, h1: f32, h2: f32, diagonal: f32) -> f32 {
    if h1 >= 1.0 || h2 >= 1.0 {
        return 1.0;
    }
    let mut w = [0.0f32; 2];
    if h1 > 0.0 || h2 > 0.0 {
        if diagonal >= 1.0 {
            return 1.0;
        }
        add_weighted(&mut w, diagonal);
    }
    add_weighted(&mut w, self_height);
    add_weighted(&mut w, h1);
    add_weighted(&mut w, h2);
    w[0] / w[1]
}

#[allow(clippy::too_many_arguments)]
fn emit_fluid_side(
    wx: f32,
    wy: f32,
    wz: f32,
    material: u8,
    fi: usize,
    bottom: f32,
    hh0: f32,
    hh1: f32,
    tile: u32,
    ar: u32,
    light: [f32; 2],
    tint: [f32; 3],
    buf: &mut MeshBuf,
) {
    // Vanilla's 0.001 inset is under one step of the vertex position
    // (1/256 block) and would round away, leaving the fluid's faces on the
    // neighbour's to z-fight; one step is the smallest gap that survives.
    const EPS: f32 = 1.0 / 256.0;
    let corners: [[f32; 3]; 4] = match fi {
        2 => [
            [1. - EPS, bottom, 0.],
            [1. - EPS, bottom, 1.],
            [1. - EPS, hh1, 1.],
            [1. - EPS, hh0, 0.],
        ],
        3 => [
            [EPS, bottom, 1.],
            [EPS, bottom, 0.],
            [EPS, hh1, 0.],
            [EPS, hh0, 1.],
        ],
        4 => [
            [1., bottom, 1. - EPS],
            [0., bottom, 1. - EPS],
            [0., hh1, 1. - EPS],
            [1., hh0, 1. - EPS],
        ],
        _ => [
            [0., bottom, EPS],
            [1., bottom, EPS],
            [1., hh1, EPS],
            [0., hh0, EPS],
        ],
    };
    let corners = corners.map(|[x, y, z]| [x + wx, y + wy, z + wz]);

    let [u0t, v0t, u1t, v1t] = tile_uv_rect(tile, ar);
    let get_u = |t: f32| lerp(t, u0t, u1t);
    let get_v = |t: f32| lerp(t, v0t, v1t);
    let (u_a, u_b) = (get_u(0.0), get_u(0.5));
    let v_bottom = get_v(0.5);
    let face_uvs = [
        [u_a, v_bottom],
        [u_b, v_bottom],
        [u_b, get_v((1.0 - hh1) * 0.5)],
        [u_a, get_v((1.0 - hh0) * 0.5)],
    ];
    buf.push_quad(&corners, &face_uvs, light, tint, material);
    push_back_face(buf, &corners, &face_uvs, light, tint, material);
}

#[allow(clippy::too_many_arguments)]
fn emit_fluid(
    wx: f32,
    wy: f32,
    wz: f32,
    (material, kind): (u8, u8),
    amount: u8,
    still: u32,
    flow: u32,
    ar: u32,
    occ: &Occupancy,
    bx: i32,
    by: i32,
    bz: i32,
    tint: [f32; 3],
    buf: &mut MeshBuf,
) {
    // Vanilla's 0.001 inset is under one step of the vertex position
    // (1/256 block) and would round away, leaving the fluid's faces on the
    // neighbour's to z-fight; one step is the smallest gap that survives.
    const EPS: f32 = 1.0 / 256.0;
    let above_fluid = occ.same_fluid(bx, by + 1, bz, kind);
    let (top_nw, top_ne, top_se, top_sw) = if above_fluid {
        (1.0, 1.0, 1.0, 1.0)
    } else {
        let self_height = super::fluid_surface(amount);
        let north = corner_height_input(occ, bx, by, bz - 1, kind);
        let south = corner_height_input(occ, bx, by, bz + 1, kind);
        let east = corner_height_input(occ, bx + 1, by, bz, kind);
        let west = corner_height_input(occ, bx - 1, by, bz, kind);
        let ne = corner_height(
            self_height,
            north,
            east,
            corner_height_input(occ, bx + 1, by, bz - 1, kind),
        );
        let nw = corner_height(
            self_height,
            north,
            west,
            corner_height_input(occ, bx - 1, by, bz - 1, kind),
        );
        let se = corner_height(
            self_height,
            south,
            east,
            corner_height_input(occ, bx + 1, by, bz + 1, kind),
        );
        let sw = corner_height(
            self_height,
            south,
            west,
            corner_height_input(occ, bx - 1, by, bz + 1, kind),
        );
        (nw - EPS, ne - EPS, se - EPS, sw - EPS)
    };

    let tiles = [still, still, flow, flow, flow, flow];
    let light = {
        let packed = flat_light_coords(occ, (bx, by, bz), (bx, by, bz));
        [
            (lighter::coords::block(packed) * 16) as f32,
            (lighter::coords::sky(packed) * 16) as f32,
        ]
    };
    const NBR: [(i32, i32, i32); 6] = [
        (0, 1, 0),
        (0, -1, 0),
        (1, 0, 0),
        (-1, 0, 0),
        (0, 0, 1),
        (0, 0, -1),
    ];
    let render_down = !occ.same_fluid(bx, by - 1, bz, kind) && !occ.is_solid(bx, by - 1, bz);
    let bottom = if render_down { EPS } else { 0.0 };
    for fi in 0..6usize {
        let (dx, dy, dz) = NBR[fi];
        let (nx, ny, nz) = (bx + dx, by + dy, bz + dz);
        match fi {
            0 => {
                let lowest = top_nw.min(top_ne).min(top_se).min(top_sw) + EPS;
                if above_fluid || (occ.is_solid(nx, ny, nz) && lowest >= 1.0) {
                    continue;
                }
                let (flow_x, flow_z) = fluid_flow(occ, bx, by, bz, super::fluid_surface(amount));
                let corners = [
                    [0., top_nw, 0.],
                    [1., top_ne, 0.],
                    [1., top_se, 1.],
                    [0., top_sw, 1.],
                ];
                let corners = corners.map(|[x, y, z]| [x + wx, y + wy, z + wz]);
                let face_uvs = if flow_x == 0.0 && flow_z == 0.0 {
                    uv_horizontal(0., 0., 1., 1., tiles[0], ar)
                } else {
                    flowing_top_uvs(flow_x, flow_z, flow, ar)
                };
                buf.push_quad(&corners, &face_uvs, light, tint, material);
                if backward_up_face(occ, bx, by + 1, bz, kind) {
                    push_back_face(buf, &corners, &face_uvs, light, tint, material);
                }
            }
            1 => {
                if !render_down {
                    continue;
                }
                emit_face(
                    wx, wy, wz, 0., EPS, 0., 1., 1., 1., 1, tiles[1], ar, light, tint, material,
                    buf,
                );
            }
            _ => {
                if occ.same_fluid(nx, ny, nz, kind) || occ.is_solid(nx, ny, nz) {
                    continue;
                }
                let (hh0, hh1) = match fi {
                    2 => (top_ne, top_se),
                    3 => (top_sw, top_nw),
                    4 => (top_se, top_sw),
                    _ => (top_nw, top_ne),
                };
                emit_fluid_side(
                    wx, wy, wz, material, fi, bottom, hh0, hh1, tiles[fi], ar, light, tint, buf,
                );
            }
        }
    }
}

fn backward_up_face(occ: &Occupancy, x: i32, y: i32, z: i32, kind: u8) -> bool {
    (-1..=1).any(|ox| {
        (-1..=1)
            .any(|oz| !occ.same_fluid(x + ox, y, z + oz, kind) && !occ.is_solid(x + ox, y, z + oz))
    })
}

fn push_back_face(
    buf: &mut MeshBuf,
    corners: &[[f32; 3]; 4],
    face_uvs: &[[f32; 2]; 4],
    light: [f32; 2],
    tint: [f32; 3],
    material: u8,
) {
    let order = [0, 3, 2, 1];
    buf.push_quad(
        &order.map(|i| corners[i]),
        &order.map(|i| face_uvs[i]),
        light,
        tint,
        material,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use azalea::block::BlockState;
    use azalea_registry::builtin::BlockKind;

    #[test]
    fn the_shade_table_matches_the_transfer_function() {
        assert_eq!(SRGB_TO_LINEAR[0], 0.0);
        assert_eq!(SRGB_TO_LINEAR[255], 1.0);
        for (i, got) in SRGB_TO_LINEAR.iter().enumerate() {
            let want = shade_to_linear(i as f32 / 255.0);
            assert!(
                (got - want).abs() <= 1.0 / 255.0,
                "entry {i}: {got} vs {want}"
            );
        }
    }

    #[test]
    fn a_block_in_the_dark_gets_no_light_on_any_vertex() {
        crate::blocks::tests::atlas_once();
        let mut occ = Occupancy::new(0, 0, -2, 20);
        for y in -2..18 {
            for x in -1..17 {
                for z in -1..17 {
                    occ.set_light(x, y, z, 0, 0);
                }
            }
        }
        let rb = crate::util::block_model::block_visual(BlockState::from(BlockKind::Stone));
        occ.set_solid(0, 0, 0);
        occ.set_full_cube(0, 0, 0);
        let blocks = vec![(0, 0, 0, &rb)];
        let (buf, _) = build_section_mesh(&blocks, 0, 0, 0, 1, &occ);
        assert!(!buf.verts.is_empty(), "the block emitted no faces at all");
        for v in &buf.verts {
            assert_eq!(
                v.light[..2],
                [0, 0],
                "a vertex is lit in a cell with no light"
            );
        }
    }

    #[test]
    fn a_leaf_buried_in_a_canopy_draws_nothing() {
        use crate::util::block_model::LEAVES_CULL_GROUP;
        crate::blocks::tests::atlas_once();
        let rb = crate::util::block_model::block_visual(BlockState::from(BlockKind::OakLeaves));
        assert_eq!(rb.cull_group, LEAVES_CULL_GROUP);
        let mut occ = Occupancy::new(0, 0, -2, 20);
        for x in 0..5 {
            for y in 0..5 {
                for z in 0..5 {
                    occ.set_cull_group(x, y, z, LEAVES_CULL_GROUP);
                }
            }
        }
        let (buried, _) = build_section_mesh(&[(2, 2, 2, &rb)], 0, 0, 0, 1, &occ);
        assert!(
            buried.verts.is_empty(),
            "a leaf two deep on every side drew faces"
        );

        let (rim, _) = build_section_mesh(&[(0, 2, 2, &rb)], 0, 0, 0, 1, &occ);
        assert!(
            !rim.verts.is_empty(),
            "the canopy's outer face went missing"
        );
    }
}

#[cfg(test)]
mod ctm_tests {
    use super::*;

    #[test]
    fn a_cube_faces_uvs_give_the_usual_directions() {
        crate::blocks::tests::atlas_once();
        let glass = crate::util::block_model::block_visual(azalea::block::BlockState::from(
            azalea::registry::builtin::BlockKind::Glass,
        ));
        let BlockGeom::Model(baked) = &glass.geom else {
            panic!("glass has a model");
        };
        let quads = &baked.parts[0].choices[0].quads;
        assert_eq!(quads.len(), 6);
        for quad in quads {
            assert_eq!(
                uv_dirs(quad),
                Some(super::super::ctm::DIRS[quad.face as usize]),
                "face {}",
                quad.face
            );
        }
    }
}

#[cfg(test)]
mod pane_tests {
    use super::*;

    fn pane(props: &[(&str, &str)]) -> RenderedBlock {
        let kind = azalea::registry::builtin::BlockKind::GlassPane as u32;
        for id in 0..=azalea::block::BlockState::MAX_STATE {
            let Ok(s) = azalea::block::BlockState::try_from(id) else {
                continue;
            };
            if super::super::ctm::kind_of(s.id()) != kind {
                continue;
            }
            let b: Box<dyn azalea::block::BlockTrait> =
                Box::<dyn azalea::block::BlockTrait>::from(s);
            let map = b.property_map();
            if props
                .iter()
                .all(|(k, v)| map.get(*k).map(|x| x.to_string()).as_deref() == Some(*v))
            {
                return crate::util::block_model::block_visual(s);
            }
        }
        panic!("no pane state");
    }

    #[test]
    fn stacked_panes_hide_the_edges_between_them() {
        crate::blocks::tests::atlas_once();
        let ew = pane(&[
            ("north", "false"),
            ("south", "false"),
            ("east", "true"),
            ("west", "true"),
            ("waterlogged", "false"),
        ]);
        let caps = |stacked: bool| {
            let mut occ = Occupancy::new(0, 0, -1, 18);
            let ys: &[i32] = if stacked { &[3, 4, 5] } else { &[4] };
            for &y in ys {
                occ.set_cull_group(4, y, 4, ew.cull_group);
            }
            let (o, w) = build_section_mesh(&[(4, 4, 4, &ew)], 0, 0, 0, 16, &occ);
            o.verts
                .chunks(4)
                .chain(w.verts.chunks(4))
                .filter(|q| q.iter().all(|v| v.pos[1] == q[0].pos[1]))
                .count()
        };
        assert_eq!(
            caps(false),
            6,
            "a lone row pane shows its top and bottom edges"
        );
        assert_eq!(caps(true), 0, "panes above and below hide them");
    }

    #[test]
    fn stacked_corner_panes_hide_the_edges_between_them() {
        crate::blocks::tests::atlas_once();
        let corner = pane(&[
            ("north", "true"),
            ("south", "false"),
            ("east", "true"),
            ("west", "false"),
            ("waterlogged", "false"),
        ]);
        let mut occ = Occupancy::new(0, 0, -1, 18);
        for y in [3, 4, 5] {
            occ.set_cull_group(4, y, 4, corner.cull_group);
        }
        let (o, w) = build_section_mesh(&[(4, 4, 4, &corner)], 0, 0, 0, 16, &occ);
        for q in o.verts.chunks(4).chain(w.verts.chunks(4)) {
            if q.iter().all(|v| v.pos[1] == q[0].pos[1]) {
                println!("cap {:?}", q.iter().map(|v| v.pos).collect::<Vec<_>>());
            }
        }
        let caps = o
            .verts
            .chunks(4)
            .chain(w.verts.chunks(4))
            .filter(|q| q.iter().all(|v| v.pos[1] == q[0].pos[1]))
            .count();
        assert_eq!(caps, 0);
    }
}

#[cfg(test)]
mod face_data_tests {
    use super::*;
    use crate::items::model::{Resolved, parse_elements};

    /// A block with only a top face, `extra` in its JSON.
    fn top(extra: &str) -> RenderedBlock {
        crate::blocks::tests::atlas_once();
        let json = crate::items::json::Json::parse(&format!(
            r##"[{{"from": [0,0,0], "to": [16,16,16],
                "faces": {{"up": {{"texture": "#t" {extra}}}}}}}]"##
        ))
        .unwrap();
        let model = Resolved {
            textures: [("t".to_owned(), "block/stone".to_owned())].into(),
            elements: parse_elements(&json),
            ..Resolved::default()
        };
        let rows = crate::ATLAS_ROWS.get().copied().unwrap_or(16);
        let baked = crate::blocks::bake::bake_resolved(&model, Default::default(), rows);
        let stone = azalea_registry::builtin::BlockKind::Stone;
        RenderedBlock {
            geom: BlockGeom::Model(std::sync::Arc::new(crate::blocks::BakedBlock {
                parts: vec![crate::blocks::bake::BakedSlot {
                    choices: vec![std::sync::Arc::new(baked)],
                    weights: vec![1],
                    total: 1,
                }],
                ..Default::default()
            })),
            ..crate::util::block_model::block_visual(stone.into())
        }
    }

    fn lit(block: u8, sky: u8) -> Occupancy {
        let mut occ = Occupancy::new(0, 0, -2, 20);
        for y in -2..18 {
            for x in -1..17 {
                for z in -1..17 {
                    occ.set_light(x, y, z, block, sky);
                }
            }
        }
        occ
    }

    fn mesh(rb: &RenderedBlock, occ: &Occupancy) -> Vec<PackedVertex> {
        let verts = build_section_mesh(&[(1, 1, 1, rb)], 0, 0, 0, 16, occ)
            .0
            .verts;
        assert_eq!(verts.len(), 4);
        verts
    }

    const GLOW: &str = r#", "neoforge_data": {"block_light": 12, "sky_light": 3}"#;

    #[test]
    fn a_lit_face_takes_the_brighter_of_its_light_and_the_worlds() {
        let glow = top(GLOW);
        for ((block, sky), want) in [
            ((0, 0), [192, 48]),
            ((15, 15), [240, 240]),
            ((2, 15), [192, 240]),
        ] {
            for v in mesh(&glow, &lit(block, sky)) {
                assert_eq!(v.light[..2], want, "world light {block}, {sky}");
            }
        }
    }

    #[test]
    fn ambient_occlusion_off_keeps_a_corner_bright() {
        let mut occ = lit(8, 8);
        occ.set_solid(2, 2, 1);
        occ.set_full_cube(2, 2, 1);
        let shades = |rb: &RenderedBlock| -> Vec<[u8; 4]> {
            mesh(rb, &occ).iter().map(|v| v.color).collect()
        };
        let plain = shades(&top(""));
        assert!(plain.iter().any(|c| *c != plain[0]), "no AO to turn off");
        let off = shades(&top(r#", "neoforge_data": {"ambient_occlusion": false}"#));
        assert!(off.iter().all(|c| c[..3] == [255; 3]), "{off:?}");
    }

    #[test]
    fn a_faces_colour_multiplies_it() {
        let red = top(r#", "neoforge_data": {"color": "ffff0000"}"#);
        for v in mesh(&red, &lit(15, 15)) {
            assert_eq!(v.color[..3], [255, 0, 0]);
        }
    }

    #[cfg(feature = "vulkan")]
    #[test]
    fn faces_of_different_light_do_not_merge() {
        let (plain, glow) = (top(""), top(GLOW));
        let blocks = [
            (1, 1, 1, &plain),
            (2, 1, 1, &plain),
            (3, 1, 1, &glow),
            (4, 1, 1, &glow),
        ];
        let buf = build_section_mesh(&blocks, 0, 0, 0, 16, &lit(0, 0)).0;
        assert_eq!(buf.idx.len(), 24);
        let mut packed = crate::vk::packed::pack(&buf.verts, &buf.idx, 0, false);
        let mut counts = [24, 0, 0, 0, 0, 0, 0];
        crate::vk::packed::merge(&mut packed, &mut counts, &mut [], 0, false);
        assert_eq!(counts[0], 12, "one rectangle for each light");
    }
}
