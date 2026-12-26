//! A snapshot of every entity the game draws, for the Vulkan renderer's
//! viewer (VULKAN_REWRITE_CHECKLIST.md phase 4): with
//! `MC_DUMP_TERRAIN=<folder>`, beside the terrain dump, the game rewrites
//! `entities.bin` every few seconds with what it draws through
//! `EntityMaterial`: mobs and players (GPU-posed rigs), block entities,
//! dropped items, and the like. It holds their meshes, textures, part
//! matrices, materials and transforms, and the world camera. `vkview
//! --terrain <folder>` draws them with the new entity path, so it is
//! tested on exactly what the game draws.
//!
//! Most of these meshes and images are main-world assets only until their
//! first upload. So while dumping, a system copies each one the frame it is
//! added or changed.
//!
//! `entities.bin` (`TVKE`, version 1), all little-endian:
//! - camera: world transform (16 × f32, columns), vertical fov (f32)
//! - textures: count, then id, width, height (3 × u32) and RGBA8 pixels
//! - meshes: count, then id, vertex count, index count, rigged (4 × u32),
//!   the vertices (`EntityVertex`, 52 bytes) and u32 indices
//! - part rows: count, then rows (12 × f32, the top three rows of each part
//!   matrix)
//! - instances: count, then `EntityInstance` (184 bytes)
//!
//! Beside it, `env.bin` (`TVKS`, version 1) holds what surrounds the world
//! (VULKAN_REWRITE_CHECKLIST.md phase 5):
//! - the clear colour (4 × f32), and the fog: colour (4 × f32), the
//!   environmental start and end and the render-distance start and end
//!   (4 × f32)
//! - the lightmap: 16 × 16 RGBA8, sRGB, block level across, sky down
//! - textures and meshes as in `entities.bin`
//! - parts: count, then `EnvPart` (112 bytes): the sky parts and the cloud
//!   layer
//!
//! And `particles.bin` (`TVKP`, version 1), the live particles as sprites
//! the vertex shader billboards (VULKAN_REWRITE_CHECKLIST.md 4.6); their
//! batch meshes stay out of `entities.bin`:
//! - textures as in `entities.bin` (the particle sheet, the item atlas)
//! - sprites: count, then `ParticleSprite` (80 bytes), oldest first

use std::collections::HashMap;

use bevy::prelude::*;

use crate::draw::*;

pub const MAGIC: &[u8; 4] = b"TVKE";
pub const VERSION: u32 = 2;

/// Seconds between rewrites; the last one stands when the game stops.
const EVERY: f32 = 3.0;

pub const PARTICLE_MAGIC: &[u8; 4] = b"TVKP";
pub const PARTICLE_VERSION: u32 = 1;

pub const ENV_MAGIC: &[u8; 4] = b"TVKS";
pub const ENV_VERSION: u32 = 2;

/// Snapshots for the live renderer (`vk::live`), by file name, as the dump
/// would write them; each taken once.
static LIVE: std::sync::Mutex<Vec<(&'static str, Vec<u8>)>> = std::sync::Mutex::new(Vec::new());

/// The latest snapshot named `name` (`entities.bin`, `env.bin`,
/// `particles.bin`, `inputs.json`), if a new one came since the last take.
pub fn take_live(name: &str) -> Option<Vec<u8>> {
    let mut live = LIVE.lock().ok()?;
    let at = live.iter().position(|(n, _)| *n == name)?;
    Some(live.swap_remove(at).1)
}

/// Hands a snapshot to the live renderer, or writes it beside the dump
/// (aside then renamed, so a reader never sees half of one).
fn deliver(dir: Option<&std::path::Path>, name: &'static str, bytes: Vec<u8>) {
    if super::live::wanted() {
        if let Ok(mut live) = LIVE.lock() {
            live.retain(|(n, _)| *n != name);
            live.push((name, bytes));
        }
        return;
    }
    let Some(dir) = dir else { return };
    let _ = std::fs::create_dir_all(dir);
    let partial = dir.join(format!("{name}.part"));
    if std::fs::write(&partial, &bytes).is_ok() {
        let _ = std::fs::rename(&partial, dir.join(name));
    }
}

/// Whether a writer runs this frame: every frame live, else every
/// `EVERY` seconds.
fn due(since: &mut f32, dt: f32) -> bool {
    if super::live::wanted() {
        return true;
    }
    *since += dt;
    if *since < EVERY {
        return false;
    }
    *since = 0.0;
    true
}

/// What a layer draws: instances naming meshes and textures by place in
/// the two lists that follow.
type Collected = (
    Vec<EntityInstance>,
    Vec<std::sync::Arc<crate::draw::MeshData>>,
    Vec<AssetId<Image>>,
);

/// A frame's entities for the live renderer (`vk::live`): meshes and
/// textures new since the last frame taken, by stable index, then this
/// frame's instances (naming those indices) and pose rows.
#[derive(Default)]
pub struct LiveEntities {
    pub meshes: Vec<(u32, Vec<EntityVertex>, Vec<u32>, bool)>,
    pub textures: Vec<(u32, u32, u32, Vec<u8>)>,
    pub parts: Vec<[f32; 12]>,
    pub instances: Vec<EntityInstance>,
}

/// Stable indices for what a live channel has sent: meshes by slot, with
/// the data's id so a rebuilt mesh is sent anew; images by asset, with the
/// cached data's address.
#[derive(Default)]
struct Registry {
    /// Index, the mesh data's id, and a hash of its contents.
    meshes: HashMap<u64, (u32, u64, u64)>,
    images: HashMap<AssetId<Image>, (u32, usize, (u32, u32))>,
    /// Indices of images gone from the cache: index, size, frame freed.
    free_images: Vec<(u32, (u32, u32), u64)>,
    next_mesh: u32,
    next_image: u32,
    /// Frames sent, and the frame each mesh slot was last used on.
    frames: u64,
    used: HashMap<u64, u64>,
    /// Indices of slots dropped by `forget_unused`, for new meshes.
    free_meshes: Vec<u32>,
}

/// A mesh slot unused for this many frames gives its index back.
const MESH_KEEP_FRAMES: u64 = 120;

/// Frames a freed image index waits, so no frame in flight still reads it.
const IMAGE_KEEP_FRAMES: u64 = 8;

impl Registry {
    /// Frees the indices of images gone from the cache (dropped armour
    /// stacks: one per dye, so a server can send any number).
    fn forget_images(&mut self, cache: &Cache) {
        let now = self.frames;
        let free = &mut self.free_images;
        self.images.retain(|id, &mut (index, _, size)| {
            let kept = cache.images.contains_key(id);
            if !kept {
                free.push((index, size, now));
            }
            kept
        });
    }

    /// An index for a new `size` image: a long-freed one of that size,
    /// which the renderer rewrites in place, or a fresh one.
    fn image_index(&mut self, size: (u32, u32)) -> u32 {
        let now = self.frames;
        if let Some(at) = self
            .free_images
            .iter()
            .position(|&(_, s, freed)| s == size && now - freed >= IMAGE_KEEP_FRAMES)
        {
            return self.free_images.swap_remove(at).0;
        }
        self.next_image += 1;
        self.next_image - 1
    }

    /// Gives back the indices of slots unused lately. Meshes built anew
    /// each frame (a fresh slot every time) would otherwise take a new
    /// index every frame, and the renderer's mesh table and geometry
    /// would grow without end; reused, a same-sized mesh is rewritten in
    /// place.
    fn forget_unused(&mut self) {
        self.frames += 1;
        if self.frames % 30 != 0 {
            return;
        }
        let now = self.frames;
        let stale: Vec<u64> = self
            .used
            .iter()
            .filter(|&(_, &at)| now - at > MESH_KEEP_FRAMES)
            .map(|(&slot, _)| slot)
            .collect();
        for slot in stale {
            self.used.remove(&slot);
            if let Some((index, ..)) = self.meshes.remove(&slot) {
                self.free_meshes.push(index);
            }
        }
    }
}

/// The live channels: the world, and the inventory figure.
pub const LIVE_WORLD: usize = 0;
pub const LIVE_FIGURE: usize = 1;
static LIVE_ENTITIES: std::sync::Mutex<Vec<(Registry, Option<LiveEntities>)>> =
    std::sync::Mutex::new(Vec::new());

/// The channel's entities since the last take, if a frame came.
pub fn take_live_entities(channel: usize) -> Option<LiveEntities> {
    LIVE_ENTITIES.lock().ok()?.get_mut(channel)?.1.take()
}

/// Forgets what a channel sent (its renderer was remade).
pub fn reset_live_entities(channel: usize) {
    if let Ok(mut live) = LIVE_ENTITIES.lock()
        && let Some(slot) = live.get_mut(channel)
    {
        *slot = Default::default();
    }
}

/// A mesh's contents, hashed: a rebuilt mesh with the same data isn't
/// sent again.
fn content_hash(verts: &[EntityVertex], indices: &[u32], rigged: bool) -> u64 {
    use std::hash::Hasher;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    h.write(bytemuck::cast_slice(verts));
    h.write(bytemuck::cast_slice(indices));
    h.write_u8(u8::from(rigged));
    h.finish()
}

/// A frame's particles for the live renderer: textures new since the last
/// frame taken (stable index, size, texels), then this frame's sprites
/// naming those indices (or `TEXTURE_ATLAS`).
#[derive(Default)]
pub struct LiveParticles {
    pub textures: Vec<(u32, u32, u32, Vec<u8>)>,
    pub sprites: Vec<ParticleSprite>,
}

static LIVE_PARTICLES: std::sync::Mutex<Option<(Registry, Option<LiveParticles>)>> =
    std::sync::Mutex::new(None);

/// The particles since the last take, if a frame came.
pub fn take_live_particles() -> Option<LiveParticles> {
    LIVE_PARTICLES.lock().ok()?.as_mut()?.1.take()
}

fn particles_to_live(
    cache: &Cache,
    mut sprites: Vec<ParticleSprite>,
    used_images: &[AssetId<Image>],
) {
    let Ok(mut live) = LIVE_PARTICLES.lock() else {
        return;
    };
    let (registry, pending) = live.get_or_insert_with(Default::default);
    let mut frame = pending.take().unwrap_or_default();
    let index: Vec<u32> = used_images
        .iter()
        .map(|id| {
            let (w, h, rgba) = &cache.images[id];
            let key = rgba.as_ptr() as usize;
            match registry.images.get(id) {
                Some(&(index, at, _)) if at == key => index,
                _ => {
                    let index = registry.images.get(id).map_or_else(
                        || {
                            registry.next_image += 1;
                            registry.next_image - 1
                        },
                        |&(index, ..)| index,
                    );
                    registry.images.insert(*id, (index, key, (*w, *h)));
                    frame.textures.push((index, *w, *h, rgba.clone()));
                    index
                }
            }
        })
        .collect();
    for s in &mut sprites {
        if s.texture != TEXTURE_ATLAS {
            s.texture = index[s.texture as usize];
        }
    }
    frame.sprites = sprites;
    *pending = Some(frame);
}

/// Meshes sent to the live renderer since the last report, by channel and
/// where they were built: (new slots, rebuilt, vertices).
static SENT: std::sync::Mutex<
    Option<(
        std::time::Instant,
        HashMap<(usize, String), (u32, u32, u64)>,
    )>,
> = std::sync::Mutex::new(None);

/// Counts a mesh sent, and every 2 s logs the busiest origins: meshes sent
/// again and again while nothing changes are wasted uploads.
fn note_sent(
    channel: usize,
    mesh: &crate::draw::MeshData,
    (kind, posed, texture): (u32, bool, u32),
    fresh: bool,
) {
    let Ok(mut sent) = SENT.lock() else {
        return;
    };
    let (since, counts) = sent.get_or_insert_with(|| (std::time::Instant::now(), HashMap::new()));
    let o = mesh.origin;
    let e = counts
        .entry((
            channel,
            format!(
                "{}:{} kind {kind}{} tex {texture} {}v",
                o.file(),
                o.line(),
                if posed { " gpu-posed" } else { "" },
                mesh.verts.len()
            ),
        ))
        .or_default();
    if fresh {
        e.0 += 1;
    } else {
        e.1 += 1;
    }
    e.2 += mesh.verts.len() as u64;
    if since.elapsed().as_secs_f32() < 2.0 {
        return;
    }
    let mut rows: Vec<_> = counts.drain().collect();
    rows.sort_by_key(|r| std::cmp::Reverse(r.1.0 + r.1.1));
    let top: Vec<String> = rows
        .iter()
        .take(8)
        .map(|((ch, at), (new, rebuilt, verts))| {
            let n = (new + rebuilt).max(1);
            format!(
                "ch{ch} {at} new {new} rebuilt {rebuilt} ({} verts)",
                verts / u64::from(n)
            )
        })
        .collect();
    bevy::log::info!("entity meshes sent in 2 s: {}", top.join("; "));
    *since = std::time::Instant::now();
}

fn to_live(
    channel: usize,
    cache: &Cache,
    (mut instances, used_meshes, used_images): Collected,
    rows: &[[f32; 12]],
) {
    let Ok(mut live) = LIVE_ENTITIES.lock() else {
        return;
    };
    while live.len() <= channel {
        live.push(Default::default());
    }
    let (registry, pending) = &mut live[channel];
    registry.forget_unused();
    registry.forget_images(cache);
    let now = registry.frames;
    for mesh in &used_meshes {
        registry.used.insert(mesh.slot, now);
    }
    // What draws each mesh, for the resend report: kind, GPU-posed, texture.
    let mut drawn_as = vec![(u32::MAX, false, u32::MAX); used_meshes.len()];
    for inst in &instances {
        if let Some(d) = drawn_as.get_mut(inst.mesh as usize) {
            *d = (inst.kind & 0xFF, inst.tag != 0, inst.texture);
        }
    }
    // Frames not yet taken keep their new meshes and textures.
    let mut frame = pending.take().unwrap_or_default();
    let mesh_index: Vec<u32> = used_meshes
        .iter()
        .enumerate()
        .map(|(pos, mesh)| {
            let (verts, indices, rigged) = (&mesh.verts, &mesh.indices, &mesh.rigged);
            let key = mesh.id;
            match registry.meshes.get_mut(&mesh.slot) {
                Some((index, at, _)) if *at == key => *index,
                // Rebuilt (the same asset, new data): sent again only when
                // its contents changed, under the same index.
                Some((index, at, hash)) => {
                    *at = key;
                    let new = content_hash(verts, indices, *rigged);
                    if new != *hash {
                        *hash = new;
                        frame
                            .meshes
                            .push((*index, verts.clone(), indices.clone(), *rigged));
                        super::live::count_new(0, verts.len());
                        note_sent(channel, mesh, drawn_as[pos], false);
                    }
                    *index
                }
                None => {
                    let index = registry.free_meshes.pop().unwrap_or_else(|| {
                        registry.next_mesh += 1;
                        registry.next_mesh - 1
                    });
                    registry.meshes.insert(
                        mesh.slot,
                        (index, key, content_hash(verts, indices, *rigged)),
                    );
                    frame
                        .meshes
                        .push((index, verts.clone(), indices.clone(), *rigged));
                    super::live::count_new(0, verts.len());
                    note_sent(channel, mesh, drawn_as[pos], true);
                    index
                }
            }
        })
        .collect();
    let image_index: Vec<u32> = used_images
        .iter()
        .map(|id| {
            let (w, h, rgba) = &cache.images[id];
            let key = rgba.as_ptr() as usize;
            match registry.images.get(id) {
                Some(&(index, at, _)) if at == key => index,
                _ => {
                    // A modified image takes a new index; its old one is freed.
                    if let Some((old, _, size)) = registry.images.remove(id) {
                        registry.free_images.push((old, size, registry.frames));
                    }
                    let index = registry.image_index((*w, *h));
                    registry.images.insert(*id, (index, key, (*w, *h)));
                    frame.textures.push((index, *w, *h, rgba.clone()));
                    super::live::count_new(1, rgba.len());
                    index
                }
            }
        })
        .collect();
    for i in &mut instances {
        i.mesh = mesh_index[i.mesh as usize];
        if i.texture != u32::MAX {
            i.texture = image_index[i.texture as usize];
        }
    }
    frame.instances = instances;
    frame.parts = rows.to_vec();
    *pending = Some(frame);
}

/// Image data copied while it still sits in the main world.
#[derive(Resource, Default)]
struct Cache {
    images: HashMap<AssetId<Image>, (u32, u32, Vec<u8>)>,
    /// Images sampled with repeat (rain, beams); the rest clamp.
    repeat: std::collections::HashSet<AssetId<Image>>,
}

fn repeats(image: &Image) -> bool {
    match &image.sampler {
        bevy::image::ImageSampler::Descriptor(d) => {
            d.address_mode_u == bevy::image::ImageAddressMode::Repeat
        }
        _ => false,
    }
}

/// Adds the dump's systems when `MC_DUMP_TERRAIN` names a folder.
pub fn plugin(app: &mut App) {
    if super::terrain_dump::folder().is_none() && !super::live::wanted() {
        return;
    }
    app.init_resource::<Cache>().add_systems(
        PostUpdate,
        (capture, write, write_particles)
            .chain()
            .after(crate::client::view::ViewSystems)
            .after(crate::draw::DrawSystems),
    );
}

fn image_data(image: &Image) -> Option<(u32, u32, Vec<u8>)> {
    use wgpu_types::TextureFormat as F;
    if !matches!(
        image.texture_descriptor.format,
        F::Rgba8UnormSrgb | F::Rgba8Unorm
    ) {
        return None;
    }
    let size = image.texture_descriptor.size;
    let bytes = (size.width * size.height * 4) as usize;
    let data = image.data.as_ref()?;
    (data.len() >= bytes).then(|| (size.width, size.height, data[..bytes].to_vec()))
}

/// Copies images as they arrive, before the upload drops them.
fn capture(
    mut cache: ResMut<Cache>,
    mut image_events: MessageReader<AssetEvent<Image>>,
    images: Res<Assets<Image>>,
) {
    // Images made before the dump's first frame (weather at the loading
    // screen) sent their events unseen: pick up any still readable.
    let missed: Vec<_> = images
        .iter()
        .filter(|(id, _)| !cache.images.contains_key(id))
        .filter_map(|(id, image)| Some((id, image_data(image)?)))
        .collect();
    cache.images.extend(missed);
    for event in image_events.read() {
        match *event {
            AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                if let Some(image) = images.get(id) {
                    if repeats(image) {
                        cache.repeat.insert(id);
                    } else {
                        cache.repeat.remove(&id);
                    }
                }
                if let Some(data) = images.get(id).and_then(image_data) {
                    cache.images.insert(id, data);
                }
            }
            AssetEvent::Removed { id } | AssetEvent::Unused { id } => {
                cache.images.remove(&id);
            }
            _ => {}
        }
    }
}

/// Writes `env.bin`: fog, clear colour, lightmap, sky parts and clouds.
#[allow(clippy::too_many_arguments, reason = "a system's queries")]
fn write_env(
    dir: Option<&std::path::Path>,
    cache: &Cache,
    env: &crate::draw::Env,
    lightmap: Option<&crate::terrain::textures::LightmapPixels>,
    fog: Option<crate::client::view::Fog>,
    (hand, atlas, warp, water_alpha): (Option<Mat4>, Option<AssetId<Image>>, Mat4, f32),
    hand_view: Option<Mat4>,
) {
    let mut parts = Vec::new();
    let (mut mesh_ids, mut image_ids) = (HashMap::new(), HashMap::new());
    let (mut used_meshes, mut used_images) = (Vec::new(), Vec::new());
    let mut add = |mesh: std::sync::Arc<crate::draw::MeshData>,
                   texture: Option<AssetId<Image>>,
                   tint: Vec4,
                   alpha: u32,
                   bias: f32,
                   kind: u32,
                   uv: [f32; 4],
                   transform: Mat4,
                   piece: f32|
     -> bool {
        let next = mesh_ids.len() as u32;
        let mesh_id = *mesh_ids.entry(mesh.id).or_insert_with(|| {
            used_meshes.push(mesh);
            next
        });
        // The atlas goes by name: vkview has its own copy.
        let texture = texture
            .filter(|t| Some(*t) == atlas || cache.images.contains_key(t))
            .map_or(u32::MAX, |t| {
                if Some(t) == atlas {
                    return TEXTURE_ATLAS;
                }
                let next = image_ids.len() as u32;
                *image_ids.entry(t).or_insert_with(|| {
                    used_images.push(t);
                    next
                })
            });
        parts.push(EnvPart {
            mesh: mesh_id,
            texture,
            alpha,
            kind,
            bias,
            pad: [piece, 0.0, 0.0],
            uv,
            tint: tint.to_array(),
            transform: transform.to_cols_array(),
        });
        true
    };
    let add_draw = |add: &mut dyn FnMut(
        std::sync::Arc<crate::draw::MeshData>,
        Option<AssetId<Image>>,
        Vec4,
        u32,
        f32,
        u32,
        [f32; 4],
        Mat4,
        f32,
    ) -> bool,
                    part: &crate::draw::EnvDraw|
     -> bool {
        add(
            part.mesh.clone(),
            match &part.texture {
                crate::draw::Texture::None => None,
                crate::draw::Texture::Atlas => atlas,
                crate::draw::Texture::Image(h) => Some(h.id()),
            },
            Vec4::from_array(part.tint),
            part.alpha,
            part.bias,
            part.kind,
            part.uv,
            part.transform,
            part.pad[0],
        )
    };
    for part in env.sky.iter().chain(&env.clouds).chain(&env.weather) {
        add_draw(&mut add, part);
    }
    // Screen overlays as the hand camera draws them: their transforms are
    // in its view space.
    if let Some(clip_from_view) = hand {
        for part in &env.screen {
            let part = EnvDraw {
                transform: clip_from_view * part.transform,
                ..part.clone()
            };
            add_draw(&mut add, &part);
        }
    }

    // The first-person hand, in the hand camera's view space.
    if let Some(view) = hand_view {
        for part in &env.hand {
            let part = EnvDraw {
                transform: view * part.transform,
                ..part.clone()
            };
            add_draw(&mut add, &part);
        }
    }
    // The world's overlays: outline, hitboxes and borders as lines, the
    // breaking cracks as faces.
    for part in &env.overlays {
        add_draw(&mut add, part);
    }
    // The held items' glint: their own texture as the mask, added over
    // them (`scene::glint`); the glint texture's place in pad[2].
    let mut glints = 0;
    if let Some(view) = hand_view {
        for part in &env.hand_glints {
            let part = EnvDraw {
                transform: view * part.transform,
                ..part.clone()
            };
            if add_draw(&mut add, &part) {
                glints += 1;
            }
        }
    }
    let glint_id = crate::scene::entity_material::GLINT_ITEM.id();
    if glints > 0 && cache.images.contains_key(&glint_id) {
        let next = image_ids.len() as u32;
        let index = *image_ids.entry(glint_id).or_insert_with(|| {
            used_images.push(glint_id);
            next
        });
        let start = parts.len() - glints;
        for part in &mut parts[start..] {
            part.pad[1] = 1.0;
            part.pad[2] = index as f32;
        }
    }

    let mut out = Vec::new();
    let mut put = |bytes: &[u8]| out.extend_from_slice(bytes);
    put(ENV_MAGIC);
    put(&ENV_VERSION.to_le_bytes());
    let (clear, fog_color, ranges) = match fog {
        Some(fog) => (
            fog.clear,
            fog.color,
            [fog.env[0], fog.env[1], fog.start, fog.end],
        ),
        None => ([0.0; 4], [0.0; 4], [0.0, f32::MAX, 0.0, f32::MAX]),
    };
    put(bytemuck::cast_slice(&clear));
    put(bytemuck::cast_slice(&fog_color));
    put(bytemuck::cast_slice(&ranges));
    // The lightmap is rewritten each frame from these pixels; the image
    // asset itself keeps its first fill.
    let lightmap = lightmap
        .map(|l| l.data.clone())
        .filter(|d| d.len() >= 1024)
        .unwrap_or_else(|| vec![255; 1024]);
    put(&lightmap[..1024]);
    put(&(used_images.len() as u32).to_le_bytes());
    for (i, id) in used_images.iter().enumerate() {
        let (w, h, rgba) = &cache.images[id];
        for n in [i as u32, *w, *h] {
            put(&n.to_le_bytes());
        }
        put(rgba);
    }
    put(&(used_meshes.len() as u32).to_le_bytes());
    for (i, mesh) in used_meshes.iter().enumerate() {
        let (verts, indices, rigged) = (&mesh.verts, &mesh.indices, mesh.rigged);
        for n in [
            i as u32,
            verts.len() as u32,
            indices.len() as u32,
            u32::from(rigged),
        ] {
            put(&n.to_le_bytes());
        }
        put(bytemuck::cast_slice(verts));
        put(bytemuck::cast_slice(indices));
    }
    put(&(parts.len() as u32).to_le_bytes());
    put(bytemuck::cast_slice(&parts));
    // The portal and nausea warp on the world's projection, the server's
    // post effects (`client::post_effects` flags), and the Water Clarity
    // setting's scale on the translucent layer's alpha (in what was
    // padding; older snapshots read it as 0, meaning unscaled).
    put(bytemuck::cast_slice(&warp.to_cols_array()));
    put(bytemuck::cast_slice(&[
        crate::client::post_effects::active(),
        water_alpha.to_bits(),
        0,
        0,
    ]));
    deliver(dir, "env.bin", out);
}

#[allow(clippy::too_many_arguments, reason = "a system's queries")]
fn write(
    mut commands: Commands,
    time: Res<Time>,
    mut since: Local<f32>,
    cache: Res<Cache>,
    entities: Res<crate::draw::Entities>,
    view: Res<crate::client::view::View>,
    (env, images): (
        Res<crate::draw::Env>,
        Option<Res<crate::terrain::textures::LightmapPixels>>,
    ),
    (terrain_textures, terrain_params): (
        Option<Res<crate::terrain::textures::TerrainTextures>>,
        Option<Res<crate::terrain::textures::TerrainParams>>,
    ),
) {
    if !due(&mut since, time.delta_secs()) {
        return;
    }
    let _timed = super::live::Timed::new(0);
    let dir = super::terrain_dump::folder();
    // Out of a world (the title screen after leaving a server) the camera
    // sits at the origin with nothing to draw: keep the last snapshot taken
    // in the world rather than overwrite it.
    let Some(eye) = view.world.filter(|e| e.position() != Vec3::ZERO) else {
        return;
    };
    let world_camera = (eye.world_from_view, eye.fov);
    // One snapshot of a list: meshes and textures numbered by first use.
    let collect = |list: &[crate::draw::EntityDraw]| -> Collected {
        let mut instances = Vec::with_capacity(list.len());
        let mut used_meshes = Vec::new();
        let mut used_images = Vec::new();
        let (mut mesh_ids, mut image_ids) = (HashMap::new(), HashMap::new());
        for draw in list {
            let next = mesh_ids.len() as u32;
            let mesh = *mesh_ids.entry(draw.mesh.id).or_insert_with(|| {
                used_meshes.push(draw.mesh.clone());
                next
            });
            let image = draw
                .texture
                .as_ref()
                .map(|t| t.id())
                .filter(|id| cache.images.contains_key(id));
            let texture = image.map_or(u32::MAX, |id| {
                let next = image_ids.len() as u32;
                *image_ids.entry(id).or_insert_with(|| {
                    used_images.push(id);
                    next
                })
            });
            let repeat = image.is_some_and(|id| cache.repeat.contains(&id));
            instances.push(EntityInstance {
                mesh,
                texture,
                kind: draw.instance.kind | if repeat { KIND_REPEAT } else { 0 },
                ..draw.instance
            });
        }
        (instances, used_meshes, used_images)
    };
    let snapshot =
        |(instances, used_meshes, used_images): Collected, (cam, fov): (Mat4, f32)| -> Vec<u8> {
            let mut out = Vec::new();
            let mut put = |bytes: &[u8]| out.extend_from_slice(bytes);
            put(MAGIC);
            put(&VERSION.to_le_bytes());
            put(bytemuck::cast_slice(&cam.to_cols_array()));
            put(&fov.to_le_bytes());
            put(&(used_images.len() as u32).to_le_bytes());
            for (i, id) in used_images.iter().enumerate() {
                let (w, h, rgba) = &cache.images[id];
                for n in [i as u32, *w, *h] {
                    put(&n.to_le_bytes());
                }
                put(rgba);
            }
            put(&(used_meshes.len() as u32).to_le_bytes());
            for (i, mesh) in used_meshes.iter().enumerate() {
                let (verts, indices, rigged) = (&mesh.verts, &mesh.indices, mesh.rigged);
                for n in [
                    i as u32,
                    verts.len() as u32,
                    indices.len() as u32,
                    u32::from(rigged),
                ] {
                    put(&n.to_le_bytes());
                }
                put(bytemuck::cast_slice(verts));
                put(bytemuck::cast_slice(indices));
            }
            let rows = &entities.rows;
            put(&(rows.len() as u32).to_le_bytes());
            put(bytemuck::cast_slice(rows));
            put(&(instances.len() as u32).to_le_bytes());
            put(bytemuck::cast_slice(&instances));
            out
        };
    // Live, entities go straight across (`LiveEntities`): new meshes and
    // textures once, then each frame's instances and pose rows.
    let live = super::live::wanted();
    let out = if live {
        to_live(LIVE_WORLD, &cache, collect(&entities.world), &entities.rows);
        Vec::new()
    } else {
        snapshot(collect(&entities.world), world_camera)
    };
    // The inventory's player figure, on its own layer, for the native GUI.
    if live && view.figure_ready {
        to_live(
            LIVE_FIGURE,
            &cache,
            collect(&entities.figure),
            &entities.rows,
        );
    }

    // The game's own frame beside it, the ground truth for vkview
    // (`frames/0000.png` is the latest; one frame late, which a still
    // camera doesn't mind).
    if let Some(dir) = &dir
        && !super::live::wanted()
    {
        let _ = std::fs::create_dir_all(dir);
        crate::app::screenshot::request_numbered(&mut commands, dir.join("frames"), 0);
    }
    write_env(
        dir.as_deref(),
        &cache,
        &env,
        images.as_deref(),
        view.fog,
        (
            view.hand_clip_from_view,
            terrain_textures.as_ref().map(|t| t.atlas.id()),
            view.warp,
            terrain_params.as_ref().map_or(1.0, |p| p.water_alpha),
        ),
        view.hand_view_from_world,
    );
    if !live {
        deliver(dir.as_deref(), "entities.bin", out);
    }
}

/// A snapshot read back.
pub struct Snapshot {
    pub camera: Mat4,
    pub fov: f32,
    /// Width, height and RGBA8 pixels, by id.
    pub textures: Vec<(u32, u32, Vec<u8>)>,
    /// Vertices, indices, and whether the mesh is a GPU-posed rig.
    pub meshes: Vec<(Vec<EntityVertex>, Vec<u32>, bool)>,
    pub parts: Vec<[f32; 12]>,
    pub instances: Vec<EntityInstance>,
}

impl Snapshot {
    /// Nothing to draw: a live scene's start, before its first update.
    pub fn empty() -> Snapshot {
        Snapshot {
            camera: Mat4::IDENTITY,
            fov: 1.0,
            textures: Vec::new(),
            meshes: Vec::new(),
            parts: Vec::new(),
            instances: Vec::new(),
        }
    }
}

/// Reads `entities.bin`.
pub fn read(bytes: &[u8]) -> Result<Snapshot, String> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let slice = bytes.get(at..at + n).ok_or("entities.bin ends early")?;
        at += n;
        Ok(slice)
    };
    if take(4)? != MAGIC {
        return Err("not an entity dump".to_owned());
    }
    let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
    let version = u32_at(take(4)?);
    if version != VERSION {
        return Err(format!("entity dump version {version}, expected {VERSION}"));
    }
    let camera = Mat4::from_cols_array(&bytemuck::pod_read_unaligned::<[f32; 16]>(take(64)?));
    let fov = f32::from_le_bytes(take(4)?.try_into().unwrap());
    let mut textures = Vec::new();
    for _ in 0..u32_at(take(4)?) {
        let head = take(12)?;
        let (w, h) = (u32_at(&head[4..8]), u32_at(&head[8..12]));
        textures.push((w, h, take((w * h * 4) as usize)?.to_vec()));
    }
    let mut meshes = Vec::new();
    for _ in 0..u32_at(take(4)?) {
        let head = take(16)?;
        let (v, i) = (u32_at(&head[4..8]) as usize, u32_at(&head[8..12]) as usize);
        let rigged = u32_at(&head[12..16]) != 0;
        let verts = bytemuck::pod_collect_to_vec(take(v * 52)?);
        let indices = bytemuck::pod_collect_to_vec(take(i * 4)?);
        meshes.push((verts, indices, rigged));
    }
    let count = u32_at(take(4)?) as usize;
    let parts = bytemuck::pod_collect_to_vec(take(count * 48)?);
    let count = u32_at(take(4)?) as usize;
    let instances = bytemuck::pod_collect_to_vec(take(count * 184)?);
    Ok(Snapshot {
        camera,
        fov,
        textures,
        meshes,
        parts,
        instances,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_freed_image_index_comes_back_for_its_size_after_a_wait() {
        let mut registry = Registry::default();
        let mut cache = Cache::default();
        let id = AssetId::<Image>::Uuid {
            uuid: bevy::asset::uuid::Uuid::from_u128(7),
        };
        cache.images.insert(id, (64, 32, vec![0; 64 * 32 * 4]));
        let first = registry.image_index((64, 32));
        registry.images.insert(id, (first, 0, (64, 32)));

        // The image goes; its index waits out the frames in flight.
        cache.images.clear();
        registry.forget_images(&cache);
        assert!(registry.images.is_empty());
        assert_ne!(registry.image_index((64, 32)), first);
        registry.frames += IMAGE_KEEP_FRAMES;
        assert_ne!(registry.image_index((128, 64)), first);
        assert_eq!(registry.image_index((64, 32)), first);
    }

    #[test]
    fn a_snapshot_reads_back() {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(bytemuck::cast_slice(&Mat4::IDENTITY.to_cols_array()));
        out.extend_from_slice(&1.5f32.to_le_bytes());
        // One 1×1 texture.
        for n in [1u32, 0, 1, 1] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.extend_from_slice(&[9, 8, 7, 255]);
        // One rigged mesh: three vertices, three indices.
        for n in [1u32, 0, 3, 3, 1] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        let verts = [EntityVertex {
            part: 2,
            ..Default::default()
        }; 3];
        out.extend_from_slice(bytemuck::cast_slice(&verts));
        out.extend_from_slice(bytemuck::cast_slice(&[0u32, 1, 2]));
        // Two part rows, one instance.
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(bytemuck::cast_slice(&[[1.0f32; 12]; 2]));
        out.extend_from_slice(&1u32.to_le_bytes());
        let instance = EntityInstance {
            tag: 5,
            alpha: 2,
            ..Default::default()
        };
        out.extend_from_slice(bytemuck::bytes_of(&instance));

        let s = read(&out).unwrap();
        assert_eq!(s.fov, 1.5);
        assert_eq!(s.textures, vec![(1, 1, vec![9, 8, 7, 255])]);
        assert_eq!(s.meshes.len(), 1);
        assert!(s.meshes[0].2, "the rigged flag survives");
        assert_eq!(s.meshes[0].0[1].part, 2);
        assert_eq!(s.parts.len(), 2);
        assert_eq!((s.instances[0].tag, s.instances[0].alpha), (5, 2));
        assert!(
            read(&out[..out.len() - 1]).is_err(),
            "a cut file is refused"
        );
    }
}

/// `env.bin` read back.
pub struct Environment {
    pub clear: [f32; 4],
    pub fog_color: [f32; 4],
    /// Environmental start and end, render-distance start and end.
    pub fog_ranges: [f32; 4],
    /// 16 × 16 RGBA8 (sRGB): block level across, sky level down.
    pub lightmap: Vec<u8>,
    pub textures: Vec<(u32, u32, Vec<u8>)>,
    pub meshes: Vec<(Vec<EntityVertex>, Vec<u32>, bool)>,
    pub parts: Vec<EnvPart>,
    /// The portal and nausea warp, applied after the projection's view.
    pub warp: [f32; 16],
    /// The server's post effects (`client::post_effects` flags).
    pub post: u32,
    /// The Water Clarity scale on the translucent layer's alpha.
    pub water_alpha: f32,
}

/// Reads `env.bin`.
pub fn read_env(bytes: &[u8]) -> Result<Environment, String> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let slice = bytes.get(at..at + n).ok_or("env.bin ends early")?;
        at += n;
        Ok(slice)
    };
    if take(4)? != ENV_MAGIC {
        return Err("not an environment dump".to_owned());
    }
    let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap());
    let version = u32_at(take(4)?);
    if version != ENV_VERSION {
        return Err(format!(
            "environment dump version {version}, expected {ENV_VERSION}"
        ));
    }
    let clear = bytemuck::pod_read_unaligned::<[f32; 4]>(take(16)?);
    let fog_color = bytemuck::pod_read_unaligned::<[f32; 4]>(take(16)?);
    let fog_ranges = bytemuck::pod_read_unaligned::<[f32; 4]>(take(16)?);
    let lightmap = take(1024)?.to_vec();
    let mut textures = Vec::new();
    for _ in 0..u32_at(take(4)?) {
        let head = take(12)?;
        let (w, h) = (u32_at(&head[4..8]), u32_at(&head[8..12]));
        textures.push((w, h, take((w * h * 4) as usize)?.to_vec()));
    }
    let mut meshes = Vec::new();
    for _ in 0..u32_at(take(4)?) {
        let head = take(16)?;
        let (v, i) = (u32_at(&head[4..8]) as usize, u32_at(&head[8..12]) as usize);
        let rigged = u32_at(&head[12..16]) != 0;
        let verts = bytemuck::pod_collect_to_vec(take(v * 52)?);
        let indices = bytemuck::pod_collect_to_vec(take(i * 4)?);
        meshes.push((verts, indices, rigged));
    }
    let count = u32_at(take(4)?) as usize;
    let parts = bytemuck::pod_collect_to_vec(take(count * std::mem::size_of::<EnvPart>())?);
    let warp = bytemuck::pod_read_unaligned::<[f32; 16]>(take(64)?);
    let tail = take(16)?;
    let post = u32_at(&tail[..4]);
    let water_alpha = match f32::from_bits(u32_at(&tail[4..8])) {
        a if a > 0.0 => a,
        _ => 1.0,
    };
    Ok(Environment {
        clear,
        fog_color,
        fog_ranges,
        lightmap,
        textures,
        meshes,
        parts,
        warp,
        post,
        water_alpha,
    })
}

/// Rewrites `particles.bin` every few seconds, with `entities.bin`.
fn write_particles(
    time: Res<Time>,
    mut since: Local<f32>,
    cache: Res<Cache>,
    particles: Res<crate::draw::Particles>,
    view: Res<crate::client::view::View>,
    inputs: Option<Res<crate::shaderpack::inputs::Inputs>>,
) {
    if !due(&mut since, time.delta_secs()) {
        return;
    }
    let _timed = super::live::Timed::new(1);
    let dir = super::terrain_dump::folder();
    // Out of a world: keep the last snapshot taken in one (see `write`).
    if view.world.is_none_or(|e| e.position() == Vec3::ZERO) {
        return;
    }
    // The frame's pack inputs (time of day, sky, weather), for packs.
    if let Some(inputs) = inputs {
        deliver(
            dir.as_deref(),
            "inputs.json",
            inputs.to_json().to_string().into_bytes(),
        );
    }
    // Textures not readable yet drop their sprites; the rest renumber.
    let mut used_images: Vec<AssetId<Image>> = Vec::new();
    let remap: Vec<Option<u32>> = particles
        .textures
        .iter()
        .map(|h| {
            cache.images.contains_key(&h.id()).then(|| {
                used_images.push(h.id());
                used_images.len() as u32 - 1
            })
        })
        .collect();
    let sprites: Vec<ParticleSprite> = particles
        .sprites
        .iter()
        .filter_map(|s| {
            if s.texture == TEXTURE_ATLAS {
                return Some(*s);
            }
            let texture = remap[s.texture as usize]?;
            Some(ParticleSprite { texture, ..*s })
        })
        .collect();
    if super::live::wanted() {
        particles_to_live(&cache, sprites, &used_images);
        return;
    }
    let mut out = Vec::new();
    out.extend_from_slice(PARTICLE_MAGIC);
    out.extend_from_slice(&PARTICLE_VERSION.to_le_bytes());
    out.extend_from_slice(&(used_images.len() as u32).to_le_bytes());
    for (i, id) in used_images.iter().enumerate() {
        let (w, h, rgba) = &cache.images[id];
        for n in [i as u32, *w, *h] {
            out.extend_from_slice(&n.to_le_bytes());
        }
        out.extend_from_slice(rgba);
    }
    out.extend_from_slice(&(sprites.len() as u32).to_le_bytes());
    out.extend_from_slice(bytemuck::cast_slice(&sprites));
    deliver(dir.as_deref(), "particles.bin", out);
}

/// `particles.bin` as written: textures (id, width, height, RGBA8) and the
/// sprites.
pub struct ParticleSnapshot {
    pub textures: Vec<(u32, u32, Vec<u8>)>,
    pub sprites: Vec<ParticleSprite>,
}

pub fn read_particles(bytes: &[u8]) -> Result<ParticleSnapshot, String> {
    let mut at = 0usize;
    let mut take = |n: usize| -> Result<&[u8], String> {
        let slice = bytes
            .get(at..at + n)
            .ok_or_else(|| "particles.bin ends early".to_owned())?;
        at += n;
        Ok(slice)
    };
    if take(4)? != PARTICLE_MAGIC {
        return Err("not a particle snapshot".to_owned());
    }
    let u32_at = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap_or([0; 4]));
    let version = u32_at(take(4)?);
    if version != PARTICLE_VERSION {
        return Err(format!("particle snapshot version {version}"));
    }
    let count = u32_at(take(4)?) as usize;
    let mut textures = Vec::with_capacity(count);
    for _ in 0..count {
        let _id = u32_at(take(4)?);
        let w = u32_at(take(4)?);
        let h = u32_at(take(4)?);
        let rgba = take((w * h * 4) as usize)?.to_vec();
        textures.push((w, h, rgba));
    }
    let count = u32_at(take(4)?) as usize;
    let size = std::mem::size_of::<ParticleSprite>();
    let raw = take(count * size)?;
    let sprites = raw
        .chunks_exact(size)
        .map(bytemuck::pod_read_unaligned::<ParticleSprite>)
        .collect();
    Ok(ParticleSnapshot { textures, sprites })
}
