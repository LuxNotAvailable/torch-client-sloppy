//! Draws plugins' rigs: each part a mesh (a block model, a whole block's
//! model, a cuboid, or an item's model) lit like a block entity at its
//! position, moved every frame by its animation. Parts are ordinary `EntityMaterial` meshes, so
//! both renderers draw them (`scene::entity_draw`). A scrolling texture
//! swaps between meshes built per quarter texel of its offset.

use std::collections::HashMap;

use bevy::math::Affine3A;
use bevy::prelude::*;
use torch_mod_api::{Animation, Geometry, Part, Scroll};

use crate::blocks::BakedQuad;
use crate::scene::entity_material::{EntityMaterial, LightMode, Lit, diffuse_lights};

/// Rigs farther than this from the player aren't drawn.
const DRAW_DISTANCE: f32 = 96.0;
/// Scroll offsets a tile: a quarter texel of a 16 px sprite.
const SCROLL_STEPS: f32 = 64.0;

pub fn plugin(app: &mut App) {
    app.init_resource::<Live>().add_systems(
        Update,
        (sync_rigs, sync_entity_rigs)
            .chain()
            .after(crate::app::FrameViewSystems)
            .run_if(in_state(crate::app::AppState::InGame)),
    );
}

/// An entity's rig: parts are its children, in its own frame.
#[derive(Component)]
struct ModEntityRoot;

struct LiveEntity {
    root: Entity,
    parts: Vec<LivePart>,
    joints: Vec<Joint>,
    /// Its rig's parts' names and transforms, before any pose.
    rest: Vec<(Option<String>, torch_mod_api::Transform)>,
    /// Last tick's pose and this tick's, blended each frame
    /// (`Plugin::animate_entity`).
    poses: Option<(torch_mod_api::EntityPose, torch_mod_api::EntityPose)>,
}

/// An entity as a plugin sees it, at `partial` of the tick.
fn entity_view(
    anim: &crate::entities::feed::EntityAnim,
    kind: &str,
    size: crate::entities::modded::Size,
    partial: f32,
    game_time: u64,
) -> torch_mod_api::EntityView {
    let state = anim.sample(partial);
    let (old, now, _) = anim.pose_pair();
    torch_mod_api::EntityView {
        kind: kind.to_owned(),
        id: anim.id,
        width: size.width,
        height: size.height,
        time: game_time as i64,
        data: super::entity_data(anim.id),
        limb_swing: state.walk_pos,
        limb_swing_amount: state.walk_speed,
        head_yaw: state.y_rot,
        head_pitch: state.x_rot,
        body_yaw: if anim.is_living() {
            state.body_rot
        } else {
            anim.look(partial).0
        },
        age: state.age_ticks,
        partial_tick: partial,
        hurt_time: anim.hurt_time(),
        death_time: state.death_time,
        velocity: [0, 1, 2].map(|i| now[i] - old[i]),
        on_ground: anim.on_ground(),
        baby: anim.is_baby(),
    }
}

/// What a rig is turned by: `yBodyRot` for a living entity (Java's
/// `LivingEntityRenderer`), else its yaw.
fn body_yaw(anim: &crate::entities::feed::EntityAnim, partial: f32) -> f32 {
    if anim.is_living() {
        anim.sample(partial).body_rot
    } else {
        anim.look(partial).0
    }
}

/// A rig part as its children see it ([`Part::parent`]): where it is, how
/// it moves, what it hangs from. Kept for every part, drawn or not.
#[derive(Clone)]
struct Joint {
    transform: torch_mod_api::Transform,
    animation: Animation,
    parent: Option<usize>,
}

fn joints(parts: &[Part]) -> Vec<Joint> {
    parts
        .iter()
        .enumerate()
        .map(|(i, p)| Joint {
            transform: p.transform,
            animation: p.animation.clone(),
            // Only an earlier part: no cycles.
            parent: p.parent.filter(|&j| j < i),
        })
        .collect()
}

/// Part `i`'s ancestors, nearest first.
fn ancestors(joints: &[Joint], i: usize) -> impl Iterator<Item = usize> + '_ {
    std::iter::successors(joints.get(i).and_then(|j| j.parent), |&j| {
        joints.get(j).and_then(|p| p.parent)
    })
}

/// Whether part `i` moves by itself or through an ancestor.
fn chain_moves(joints: &[Joint], i: usize) -> bool {
    std::iter::once(i).chain(ancestors(joints, i)).any(|j| {
        joints
            .get(j)
            .is_some_and(|j| j.animation != Animation::None)
    })
}

/// Part `i`'s frame in the rig: each ancestor's motion and transform,
/// outermost first, then its own motion.
fn frame_of(joints: &[Joint], i: usize, ticks: f64) -> Affine3A {
    let own = joints
        .get(i)
        .map_or(Affine3A::IDENTITY, |j| motion(&j.animation, ticks));
    ancestors(joints, i).fold(own, |inner, j| {
        let j = &joints[j];
        motion(&j.animation, ticks) * local(j.transform) * inner
    })
}

#[derive(Component)]
struct ModPart;

struct LivePart {
    entity: Entity,
    /// Its part's index in the rig (parts that can't draw are skipped).
    index: usize,
    /// An item drawn as a flat sprite: its pose's `flat` places it.
    flat: bool,
    transform: torch_mod_api::Transform,
    /// An item's display transform, after the part's; identity otherwise.
    display: Transform,
    /// The part, while its texture scrolls, and the step its mesh shows.
    scroll: Option<(Part, u32)>,
}

struct LiveRig {
    rev: u64,
    /// Its still parts are one mesh: moved ones need it drawn again.
    merged: bool,
    /// The ticking frame its parts' transforms are from.
    frame: u64,
    /// The rig's recent transforms, blended across (Java's partial-tick
    /// lerp).
    frames: std::sync::Arc<[super::store::Frame]>,
    levels: (u8, u8),
    parts: Vec<LivePart>,
    joints: Vec<Joint>,
}

/// The game time rigs are shown at, in ticks: the shown tick's, less two.
/// A ticking rig's frame lands up to a tick before the pacer shows its
/// tick, so the two frames either side of this have always landed.
fn shown_time(view: &crate::app::FrameView) -> f64 {
    view.game_time as f64 + f64::from(view.partial) - 2.0
}

/// Part `i`'s transform at `x` (game ticks): blended between the frames
/// either side, held past either end.
fn transform_at(frames: &[super::store::Frame], i: usize, x: f64) -> Option<super::store::Pose> {
    let (first, last) = (frames.first()?, frames.last()?);
    if x <= first.0 as f64 {
        return first.1.get(i).copied();
    }
    for w in frames.windows(2) {
        let ((ta, a), (tb, b)) = (&w[0], &w[1]);
        if x < *tb as f64 {
            let t = ((x - *ta as f64) / (tb - ta) as f64) as f32;
            let (a, b) = (a.get(i)?, b.get(i)?);
            return Some(super::store::Pose {
                transform: blend(a.transform, b.transform, t),
                flat: match (a.flat, b.flat) {
                    (Some(fa), Some(fb)) => Some(blend(fa, fb, t)),
                    (_, fb) => fb,
                },
            });
        }
    }
    last.1.get(i).copied()
}

#[derive(Resource, Default)]
struct Live {
    rigs: HashMap<[i32; 3], LiveRig>,
    meshes: HashMap<String, Option<Handle<Mesh>>>,
    /// Model parts' materials, by light levels, layer and glow.
    materials: HashMap<((u8, u8), torch_mod_api::Layer, bool), Handle<EntityMaterial>>,
    /// Item parts' materials, by light levels and the item's texture.
    item_materials: HashMap<(u8, u8, AssetId<Image>), Handle<EntityMaterial>>,
    /// Mods' fonts (`Geometry::Characters`), by file, with their heights
    /// ([`load_font`]); `None` for one that doesn't load.
    fonts: HashMap<String, Option<(Handle<Image>, u32)>>,
    atlas: Option<Handle<Image>>,
    lights: crate::lighting::lightmap::LightCells,
    /// Entities a plugin draws, by entity id.
    entities: HashMap<i32, LiveEntity>,
    /// The game tick entities were last posed for.
    posed_tick: u64,
}

#[allow(clippy::too_many_arguments)]
fn sync_rigs(
    mut commands: Commands,
    view: Res<crate::app::FrameView>,
    mut live: ResMut<Live>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<EntityMaterial>>,
    lightmap: Res<crate::app::systems::LightmapState>,
    chunk_material: Option<Res<crate::app::systems::ChunkMaterial>>,
    mut standard: ResMut<Assets<crate::draw::SimpleMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut item_assets: Option<ResMut<crate::scene::item_assets::ItemAssets>>,
    gui: Option<Res<crate::gui::render::GuiAssets>>,
    mut transforms: Query<(&mut Transform, &mut Mesh3d), With<ModPart>>,
) {
    let live = &mut *live;
    let rigs = super::store::rigs();
    let player = Vec3::from(view.player_pos);
    let in_reach = |pos: &[i32; 3]| {
        Vec3::new(
            pos[0] as f32 + 0.5,
            pos[1] as f32 + 0.5,
            pos[2] as f32 + 0.5,
        )
        .distance(player)
            < DRAW_DISTANCE
    };
    // Drop what's gone, changed, or out of reach.
    live.rigs.retain(|pos, rig| {
        let keep = in_reach(pos)
            && rigs
                .get(pos)
                .is_some_and(|p| p.rev == rig.rev && !(rig.merged && p.frame != rig.frame));
        if !keep {
            for part in &rig.parts {
                commands.entity(part.entity).despawn();
            }
        }
        keep
    });
    if rigs.is_empty() {
        return;
    }
    if live.atlas.is_none() {
        live.atlas = chunk_material
            .as_ref()
            .and_then(|m| standard.get(&m.0))
            .and_then(|m| m.base_color_texture.clone());
    }
    let Some(atlas) = live.atlas.clone() else {
        return;
    };
    let light_map = crate::client::worldsync::light_map().read();
    live.lights.begin(&lightmap.current);
    let dirs = diffuse_lights(crate::client::dimension::current());
    let ticks = shown_time(&view);

    for (pos, placed) in rigs.iter() {
        let (rig, rev) = (&placed.rig, &placed.rev);
        if !in_reach(pos) {
            continue;
        }
        let y = pos[1] + i32::from(placed.solid);
        let levels = crate::lighting::lightmap::resolved_levels(light_map.at(pos[0], y, pos[2]));
        let relight = live.rigs.get(pos).is_some_and(|r| r.levels != levels);
        if !live.rigs.contains_key(pos) || relight {
            if let Some(old) = live.rigs.remove(pos) {
                for part in &old.parts {
                    commands.entity(part.entity).despawn();
                }
            }
            let cell = live.lights.get(&lightmap.current, levels.0, levels.1);
            let bright = live.lights.get(&lightmap.current, 15, 15);
            // Parts carrying history start where it puts them now.
            let mut shown = rig.parts.clone();
            let merge = placed.still && mergeable(&shown).len() >= MERGE_FROM;
            if !merge && placed.frames.len() > 1 {
                for (i, part) in shown.iter_mut().enumerate() {
                    if let Some(at) = transform_at(&placed.frames, i, ticks) {
                        part.transform = at.transform;
                        if let Geometry::Item { flat, .. } = &mut part.geometry {
                            *flat = at.flat;
                        }
                    }
                }
            }
            let parts = spawn_parts(
                &mut commands,
                live,
                Assets3 {
                    gui: gui.as_deref(),
                    meshes: &mut meshes,
                    materials: &mut materials,
                    standard: &mut standard,
                    images: &mut images,
                    items: item_assets.as_deref_mut(),
                },
                &atlas,
                (levels, cell, bright, dirs),
                &shown,
                (*pos, None),
                ticks,
                merge,
            );
            live.rigs.insert(
                *pos,
                LiveRig {
                    rev: *rev,
                    merged: merge,
                    frame: placed.frame,
                    frames: if merge {
                        Default::default()
                    } else {
                        placed.frames.clone()
                    },
                    levels,
                    parts,
                    joints: joints(&shown),
                },
            );
            continue;
        }
        // Moving parts: placed again this frame; scrolling ones re-meshed.
        let Some(live_rig) = live.rigs.get_mut(pos) else {
            continue;
        };
        // A ticking rig moved on: its parts blend across its frames.
        if live_rig.frame != placed.frame {
            live_rig.frame = placed.frame;
            live_rig.frames = placed.frames.clone();
            for part in &mut live_rig.parts {
                if let (Some((source, _)), Some(new)) =
                    (&mut part.scroll, rig.parts.get(part.index))
                {
                    source.scroll.clone_from(&new.scroll);
                }
            }
        }
        // Until the shown time passes the newest frame (one more tick, to
        // land on it).
        let blending = live_rig.frames.len() > 1
            && live_rig
                .frames
                .last()
                .is_some_and(|f| ticks < f.0 as f64 + 1.0);
        if blending {
            for (i, joint) in live_rig.joints.iter_mut().enumerate() {
                if let Some(at) = transform_at(&live_rig.frames, i, ticks) {
                    joint.transform = at.transform;
                }
            }
        }
        for part in live_rig.parts.iter_mut() {
            let moving = blending || chain_moves(&live_rig.joints, part.index);
            if !moving && part.scroll.is_none() {
                continue;
            }
            let Ok((mut t, mut mesh)) = transforms.get_mut(part.entity) else {
                continue;
            };
            if moving {
                if blending && let Some(at) = transform_at(&live_rig.frames, part.index, ticks) {
                    part.transform = match at.flat {
                        Some(flat) if part.flat => flat,
                        _ => at.transform,
                    };
                }
                let frame = frame_of(&live_rig.joints, part.index, ticks);
                *t = place(*pos, frame, part.transform).mul_transform(part.display);
            }
            if let Some((source, shown)) = &mut part.scroll {
                let step = source.scroll.as_ref().and_then(|s| scroll_step(s, ticks));
                if let Some(step) = step.filter(|s| s != shown)
                    && let Some(next) = part_mesh(&mut live.meshes, &mut meshes, source, Some(step))
                {
                    *shown = step;
                    mesh.0 = next;
                }
            }
        }
    }
    // Materials hold their light; a stale level set is rebuilt next time.
    if live.materials.len() > 256 {
        live.materials.clear();
    }
    if live.item_materials.len() > 1024 {
        live.item_materials.clear();
    }
    // Rigs that change shape (fill levels) add meshes forever otherwise;
    // drawn parts hold their own handles.
    if live.meshes.len() > 4096 {
        live.meshes.clear();
    }
}

/// Entities of a type a plugin draws (`Plugin::entity`): each rig asked for
/// when the entity appears, placed at it and turned by its yaw each frame.
#[allow(clippy::too_many_arguments)]
fn sync_entity_rigs(
    mut commands: Commands,
    view: Res<crate::app::FrameView>,
    mut live: ResMut<Live>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<EntityMaterial>>,
    lightmap: Res<crate::app::systems::LightmapState>,
    chunk_material: Option<Res<crate::app::systems::ChunkMaterial>>,
    mut standard: ResMut<Assets<crate::draw::SimpleMaterial>>,
    mut images: ResMut<Assets<Image>>,
    mut item_assets: Option<ResMut<crate::scene::item_assets::ItemAssets>>,
    gui: Option<Res<crate::gui::render::GuiAssets>>,
    mut roots: Query<&mut Transform, (With<ModEntityRoot>, Without<ModPart>)>,
    mut part_transforms: Query<&mut Transform, (With<ModPart>, Without<ModEntityRoot>)>,
) {
    let live = &mut *live;
    let modded = crate::client::tracking::modded_entity_types()
        .lock()
        .unwrap()
        .clone();
    // Modded entities in view whose type a plugin draws.
    let drawn: HashMap<i32, (usize, &'static str)> = view
        .entities
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let name = crate::protocol::modded_entity(*modded.get(&a.id)?)?;
            super::draws_entity(name).then_some((a.id, (i, name)))
        })
        .collect();
    super::keep_entity_data(|id| modded.contains_key(&id));
    // Rigs a mod packet or new entity data changed: dropped here, asked for
    // again below.
    let redraw = super::take_entity_redraws();
    live.entities.retain(|id, e| {
        let keep = drawn.contains_key(id) && !redraw.contains(id);
        if !keep {
            commands.entity(e.root).despawn();
            if !drawn.contains_key(id) {
                super::forget_entity(*id);
            }
        }
        keep
    });
    if drawn.is_empty() {
        return;
    }
    if live.atlas.is_none() {
        live.atlas = chunk_material
            .as_ref()
            .and_then(|m| standard.get(&m.0))
            .and_then(|m| m.base_color_texture.clone());
    }
    let Some(atlas) = live.atlas.clone() else {
        return;
    };
    let ticks = shown_time(&view);
    let light_map = crate::client::worldsync::light_map().read();
    live.lights.begin(&lightmap.current);
    let dirs = diffuse_lights(crate::client::dimension::current());
    // Poses are asked once a tick, as each tick ends (partial 1).
    let new_tick = live.posed_tick != view.game_time;
    live.posed_tick = view.game_time;
    let player = Vec3::from(view.player_pos);
    for (id, (index, name)) in &drawn {
        let anim = &view.entities[*index];
        let pos = anim.position(view.partial);
        // +Z (the rig's front) turned to where the entity faces.
        let root_at = Transform::from_translation(Vec3::from(pos)).with_rotation(
            Quat::from_rotation_y((-body_yaw(anim, view.partial)).to_radians()),
        );
        let size = crate::entities::modded::size(name).unwrap_or(crate::entities::modded::FALLBACK);
        let posed =
            super::animates_entity(name) && Vec3::from(pos).distance(player) < DRAW_DISTANCE;
        let pose_now =
            || super::animate_entity(&entity_view(anim, name, size, 1.0, view.game_time));
        if let Some(e) = live.entities.get_mut(id) {
            if let Ok(mut t) = roots.get_mut(e.root) {
                *t = root_at;
            }
            if posed && (new_tick || e.poses.is_none()) {
                let pose = pose_now().unwrap_or_default();
                let last = e.poses.take().map_or_else(|| pose.clone(), |(_, cur)| cur);
                e.poses = Some((last, pose));
            }
            if let Some((last, cur)) = e.poses.take() {
                pose_parts(e, &last, &cur, view.partial);
                e.poses = Some((last, cur));
            }
            let all = e.poses.is_some();
            for part in e
                .parts
                .iter()
                .filter(|p| all || chain_moves(&e.joints, p.index))
            {
                if let Ok(mut t) = part_transforms.get_mut(part.entity) {
                    let frame = frame_of(&e.joints, part.index, ticks);
                    *t = place([0; 3], frame, part.transform).mul_transform(part.display);
                }
            }
            continue;
        }
        let entity_view = entity_view(anim, name, size, view.partial, view.game_time);
        let rig = match super::entity(&entity_view) {
            Some(rig) => rig.unwrap_or_default(),
            None => continue,
        };
        let root = commands
            .spawn((root_at, Visibility::Inherited, ModEntityRoot))
            .id();
        let block = pos.map(|v| v.floor() as i32);
        let levels =
            crate::lighting::lightmap::resolved_levels(light_map.at(block[0], block[1], block[2]));
        let cell = live.lights.get(&lightmap.current, levels.0, levels.1);
        let bright = live.lights.get(&lightmap.current, 15, 15);
        let parts = spawn_parts(
            &mut commands,
            live,
            Assets3 {
                gui: gui.as_deref(),
                meshes: &mut meshes,
                materials: &mut materials,
                standard: &mut standard,
                images: &mut images,
                items: item_assets.as_deref_mut(),
            },
            &atlas,
            (levels, cell, bright, dirs),
            &rig.parts,
            ([0; 3], Some(root)),
            ticks,
            false,
        );
        let mut e = LiveEntity {
            root,
            parts,
            joints: joints(&rig.parts),
            rest: rig
                .parts
                .iter()
                .map(|p| (p.name.clone(), p.transform))
                .collect(),
            poses: None,
        };
        // Posed from its first frame, not a tick later.
        if posed && let Some(pose) = pose_now() {
            pose_parts(&mut e, &pose, &pose, view.partial);
            for part in &e.parts {
                commands.entity(part.entity).insert(
                    place(
                        [0; 3],
                        frame_of(&e.joints, part.index, ticks),
                        part.transform,
                    )
                    .mul_transform(part.display),
                );
            }
            e.poses = Some((pose.clone(), pose));
        }
        live.entities.insert(*id, e);
    }
}

/// An entity's named parts at `t` of the way from pose `last` to `cur`;
/// a part a pose leaves out is at its rig transform.
fn pose_parts(
    e: &mut LiveEntity,
    last: &torch_mod_api::EntityPose,
    cur: &torch_mod_api::EntityPose,
    t: f32,
) {
    for (i, (name, rest)) in e.rest.iter().enumerate() {
        let Some(name) = name else { continue };
        let at = |p: &torch_mod_api::EntityPose| p.parts.get(name).copied().unwrap_or(*rest);
        let shown = blend(at(last), at(cur), t);
        if let Some(j) = e.joints.get_mut(i) {
            j.transform = shown;
        }
        for part in e.parts.iter_mut().filter(|p| p.index == i) {
            part.transform = shown;
        }
    }
}

/// A part layer's shading, alpha mode and cutoff.
fn layer_modes(layer: torch_mod_api::Layer) -> (LightMode, crate::draw::Alpha, f32) {
    use crate::draw::Alpha;
    match layer {
        torch_mod_api::Layer::Cutout => (LightMode::Cardinal, Alpha::Mask(0.1), 0.1),
        torch_mod_api::Layer::Translucent => (LightMode::Cardinal, Alpha::Blend, 0.1),
        torch_mod_api::Layer::Additive => (LightMode::Flat, Alpha::Add, 0.0),
    }
}

/// The assets parts are built from.
struct Assets3<'a> {
    /// The font, for text parts.
    gui: Option<&'a crate::gui::render::GuiAssets>,
    meshes: &'a mut Assets<Mesh>,
    materials: &'a mut Assets<EntityMaterial>,
    standard: &'a mut Assets<crate::draw::SimpleMaterial>,
    images: &'a mut Assets<Image>,
    items: Option<&'a mut crate::scene::item_assets::ItemAssets>,
}

/// Light levels, the light there, full bright, and the light directions.
type PartLight = (
    (u8, u8),
    crate::lighting::lightmap::CellLight,
    crate::lighting::lightmap::CellLight,
    [Vec3; 2],
);

/// The block atlas's material for a layer at a light.
fn block_material(
    live: &mut Live,
    a: &mut Assets3,
    atlas: &Handle<Image>,
    (levels, cell, bright, dirs): PartLight,
    layer: torch_mod_api::Layer,
    glowing: bool,
) -> Handle<EntityMaterial> {
    let (levels, light) = if glowing {
        ((15, 15), bright)
    } else {
        (levels, cell)
    };
    live.materials
        .entry((levels, layer, glowing))
        .or_insert_with(|| {
            let (mode, alpha, cutoff) = layer_modes(layer);
            let lit = Lit {
                tint: [1.0; 4],
                light,
                dirs,
                overlay_alpha: 1.0,
                overlay_white: false,
                glint: false,
            };
            a.materials.add(EntityMaterial::new(
                Some(atlas.clone()),
                mode,
                alpha,
                cutoff,
                lit,
                0,
            ))
        })
        .clone()
}

/// A still rig with this many still parts (a curve's rails) draws them as
/// one mesh a layer.
const MERGE_FROM: usize = 16;

/// The parts that can share a mesh: solid block geometry that never moves.
fn mergeable(parts: &[Part]) -> Vec<usize> {
    let skeleton = joints(parts);
    let solid = |p: &Part| {
        p.scroll.is_none()
            && p.layer == torch_mod_api::Layer::Cutout
            && !matches!(
                p.geometry,
                Geometry::Item { .. }
                    | Geometry::Text { .. }
                    | Geometry::Characters(_)
                    | Geometry::Joint
            )
    };
    (0..parts.len())
        .filter(|&i| solid(&parts[i]) && !chain_moves(&skeleton, i))
        .collect()
}

/// `quads` placed by `at`.
fn placed_quads(quads: &[BakedQuad], at: Affine3A) -> impl Iterator<Item = BakedQuad> + '_ {
    let normals = at.matrix3.inverse().transpose();
    quads.iter().map(move |q| {
        let mut q = q.clone();
        q.pos = q.pos.map(|p| at.transform_point3(Vec3::from(p)).into());
        q.normal = (normals * Vec3::from(q.normal)).normalize_or_zero().into();
        q
    })
}

/// Font pixels to sixteenths, y up as a sign's.
const TEXT_DISPLAY: Transform =
    Transform::from_scale(Vec3::new(1.0 / 16.0, -1.0 / 16.0, 1.0 / 16.0));

/// A character grid as one mesh, its text just before its backgrounds. The
/// font is `texels` high, over a row of white ([`load_font`]).
fn characters_mesh(grid: &torch_mod_api::CharGrid, texels: u32) -> Option<Mesh> {
    /// In sixteenths: enough for the depth buffer, too little to see.
    const LIFT: f32 = 0.02;
    let texels = texels as f32;
    let white = [0.5, (texels + 0.5) / (texels + 1.0)];
    let white = [white[0], white[1], white[0], white[1]];
    let (w, h) = (grid.width as f32, grid.height as f32);
    let (tw, th) = (
        grid.texture_width.max(1) as f32,
        grid.texture_height.max(1) as f32 * (texels + 1.0) / texels,
    );
    let backgrounds = grid.backgrounds().into_iter();
    let characters = grid.characters().into_iter();
    crate::blockentities::text::flat_mesh(
        backgrounds
            .map(|(rect, argb)| (rect, 0.0, white, argb))
            .chain(characters.map(|([x, y, u, v], argb)| {
                let uv = [u / tw, v / th, (u + w) / tw, (v + h) / th];
                ([x, y, w, h], LIFT, uv, argb)
            })),
    )
}

/// A mod's font with a row of white added under it, for backgrounds in the
/// same mesh, and its own height.
fn load_font(texture: &str) -> Option<(Image, u32)> {
    use wgpu_types::{Extent3d, TextureDimension, TextureFormat};
    let Some(font) = crate::gui::screen_textures::read(texture) else {
        crate::log_warn!("mods", "font {texture} doesn't load");
        return None;
    };
    let (width, height) = font.dimensions();
    let mut texels = font.into_raw();
    texels.resize(texels.len() + width as usize * 4, 255);
    let size = Extent3d {
        width,
        height: height + 1,
        depth_or_array_layers: 1,
    };
    let mut image = Image::new(
        size,
        TextureDimension::D2,
        texels,
        TextureFormat::Rgba8UnormSrgb,
        crate::entities::entity_image_usage(),
    );
    image.sampler = bevy::image::ImageSampler::nearest();
    Some((image, height))
}

/// The merged parts' meshes, by whether they glow.
fn merged_meshes(parts: &[Part], which: &[usize]) -> Vec<(bool, Mesh)> {
    let skeleton = joints(parts);
    // Each distinct look baked once.
    let mut baked: HashMap<String, Option<(Vec<BakedQuad>, [f32; 4])>> = HashMap::new();
    // Quads by glow and colour: a mesh has one colour.
    let mut groups: Vec<((bool, [f32; 4]), Vec<BakedQuad>)> = Vec::new();
    for &i in which {
        let part = &parts[i];
        let Some(key) = mesh_key(part, None) else {
            continue;
        };
        let Some((quads, tint)) = baked.entry(key).or_insert_with(|| part_quads(part, None)) else {
            continue;
        };
        let group = (part.glowing, *tint);
        let at = frame_of(&skeleton, i, 0.0) * local(part.transform);
        let g = groups.iter().position(|(g, _)| *g == group);
        let g = g.unwrap_or_else(|| {
            groups.push((group, Vec::new()));
            groups.len() - 1
        });
        groups[g].1.extend(placed_quads(quads, at));
    }
    groups
        .into_iter()
        .filter_map(|((glowing, tint), quads)| {
            Some((glowing, crate::entities::blockmodel::mesh_of(&quads, tint)?))
        })
        .collect()
}

/// Spawns a rig's parts, lit at `light` (levels, cell, directions), at
/// `origin` (a block's corner) or, with a parent, in the parent's frame.
fn spawn_parts(
    commands: &mut Commands,
    live: &mut Live,
    mut a: Assets3,
    atlas: &Handle<Image>,
    light: PartLight,
    rig_parts: &[Part],
    (origin, parent): ([i32; 3], Option<Entity>),
    ticks: f64,
    merge: bool,
) -> Vec<LivePart> {
    // The light at the part, and full bright (glowing text).
    let (levels, cell, bright, dirs) = light;
    let lit = Lit {
        tint: [1.0; 4],
        light: cell,
        dirs,
        overlay_alpha: 1.0,
        overlay_white: false,
        glint: false,
    };
    let mut parts = Vec::with_capacity(rig_parts.len());
    let skeleton = joints(rig_parts);
    let merged = if merge {
        mergeable(rig_parts)
    } else {
        Vec::new()
    };
    for (glowing, mesh) in merged_meshes(rig_parts, &merged) {
        let material = block_material(live, &mut a, atlas, light, Default::default(), glowing);
        let entity = commands
            .spawn((
                Mesh3d(a.meshes.add(mesh)),
                crate::draw::Material3d(material),
                place(origin, Affine3A::IDENTITY, Default::default()),
                Visibility::Inherited,
                ModPart,
            ))
            .id();
        parts.push(LivePart {
            entity,
            index: merged[0],
            flat: false,
            transform: Default::default(),
            display: Transform::IDENTITY,
            scroll: None,
        });
    }
    for (index, part) in rig_parts.iter().enumerate() {
        if merged.binary_search(&index).is_ok() {
            continue;
        }
        let mut flat_sprite = false;
        let step = part.scroll.as_ref().and_then(|s| scroll_step(s, ticks));
        let (mesh, material, transform, display) = match &part.geometry {
            Geometry::Text {
                lines,
                color,
                shadow,
                glowing,
            } => {
                let Some(gui) = a.gui else {
                    continue;
                };
                let spans: Vec<_> = lines
                    .iter()
                    .map(|l| crate::text::parse_formatted(l))
                    .collect();
                let Some(mesh) =
                    crate::blockentities::text::text_mesh(&gui.atlas, &spans, *color, *shadow)
                else {
                    continue;
                };
                // Glowing text is lit as full bright.
                let text_levels = if *glowing { (15, 15) } else { levels };
                let text_lit = if *glowing {
                    Lit {
                        light: bright,
                        ..lit
                    }
                } else {
                    lit
                };
                let texture = gui.image.clone();
                let material = live
                    .item_materials
                    .entry((text_levels.0, text_levels.1, texture.id()))
                    .or_insert_with(|| {
                        a.materials.add(EntityMaterial::new(
                            Some(texture),
                            LightMode::Cardinal,
                            crate::draw::Alpha::Mask(0.1),
                            0.1,
                            text_lit,
                            0,
                        ))
                    })
                    .clone();
                (a.meshes.add(mesh), material, part.transform, TEXT_DISPLAY)
            }
            Geometry::Characters(grid) => {
                let font = live.fonts.entry(grid.texture.clone()).or_insert_with(|| {
                    let (font, height) = load_font(&grid.texture)?;
                    Some((a.images.add(font), height))
                });
                let Some((font, height)) = font.clone() else {
                    continue;
                };
                let Some(mesh) = characters_mesh(grid, height) else {
                    continue;
                };
                let (levels, light) = if part.glowing {
                    ((15, 15), bright)
                } else {
                    (levels, cell)
                };
                let material = live
                    .item_materials
                    .entry((levels.0, levels.1, font.id()))
                    .or_insert_with(|| {
                        a.materials.add(EntityMaterial::new(
                            Some(font),
                            LightMode::Flat,
                            crate::draw::Alpha::Mask(0.1),
                            0.1,
                            Lit { light, ..lit },
                            0,
                        ))
                    })
                    .clone();
                (a.meshes.add(mesh), material, part.transform, TEXT_DISPLAY)
            }
            Geometry::Item { item, flat } => {
                let Some(items) = a.items.as_deref_mut() else {
                    continue;
                };
                let id = item.strip_prefix("minecraft:").unwrap_or(item);
                let Some(gpu) = items.get(id, "fixed", false, a.meshes, a.images, a.standard)
                else {
                    continue;
                };
                let texture = gpu.texture.clone();
                let material = live
                    .item_materials
                    .entry((levels.0, levels.1, texture.id()))
                    .or_insert_with(|| {
                        a.materials.add(EntityMaterial::new(
                            Some(texture),
                            LightMode::Cardinal,
                            crate::draw::Alpha::Mask(0.1),
                            0.1,
                            lit,
                            0,
                        ))
                    })
                    .clone();
                flat_sprite = gpu.flat;
                let transform = match flat {
                    Some(flat) if gpu.flat => *flat,
                    _ => part.transform,
                };
                let display = crate::entities::item_display_transform(&gpu.transform("fixed"));
                (gpu.mesh.clone(), material, transform, display)
            }
            _ => {
                let Some(mesh) = part_mesh(&mut live.meshes, a.meshes, part, step) else {
                    continue;
                };
                let material = block_material(live, &mut a, atlas, light, part.layer, part.glowing);
                (mesh, material, part.transform, Transform::IDENTITY)
            }
        };
        let entity = commands
            .spawn((
                Mesh3d(mesh),
                crate::draw::Material3d(material),
                place(origin, frame_of(&skeleton, index, ticks), transform).mul_transform(display),
                Visibility::Inherited,
                ModPart,
            ))
            .id();
        if let Some(parent) = parent {
            commands.entity(parent).add_child(entity);
        }
        parts.push(LivePart {
            entity,
            index,
            flat: flat_sprite,
            transform,
            display,
            scroll: step.map(|step| (part.clone(), step)),
        });
    }
    parts
}

/// A sixteenths point as blocks.
/// A transform `t` of the way from `a` to `b`. The motion between them is
/// taken as a screw (a turn about a fixed axis plus a slide along it), so a
/// part turning about any point (a shaft about its centre) keeps its axis
/// and takes the short way round, even when its angles wrap past 180.
fn blend(
    a: torch_mod_api::Transform,
    b: torch_mod_api::Transform,
    t: f32,
) -> torch_mod_api::Transform {
    let mix = |x: [f32; 3], y: [f32; 3]| [0, 1, 2].map(|i| x[i] + (y[i] - x[i]) * t);
    if a.rotate == b.rotate && a.pivot == b.pivot {
        return torch_mod_api::Transform {
            pivot: a.pivot,
            rotate: a.rotate,
            translate: mix(a.translate, b.translate),
            scale: mix(a.scale, b.scale),
        };
    }
    let rot = |r: [f32; 3]| {
        Quat::from_rotation_z(r[2].to_radians())
            * Quat::from_rotation_y(r[1].to_radians())
            * Quat::from_rotation_x(r[0].to_radians())
    };
    // Each as x -> R (S x) + o, in sixteenths.
    let origin = |tr: &torch_mod_api::Transform, q: Quat| {
        let pivot = Vec3::from(tr.pivot);
        Vec3::from(tr.translate) + pivot - q * (Vec3::from(tr.scale) * pivot)
    };
    let (qa, qb) = (rot(a.rotate), rot(b.rotate));
    let (oa, ob) = (origin(&a, qa), origin(&b, qb));
    // The relative motion: x -> Rd x + td.
    let mut qd = qb * qa.inverse();
    if qd.w < 0.0 {
        qd = -qd;
    }
    let td = ob - qd * oa;
    let (axis, angle) = qd.to_axis_angle();
    let (q, o) = if angle.abs() < 1e-5 {
        (qa.slerp(qb, t), oa.lerp(ob, t))
    } else {
        // The axis's point: the fixed point of the turn, in its plane.
        let slide = axis * td.dot(axis);
        let flat = td - slide;
        let p = 0.5 * (flat + axis.cross(flat) / (angle * 0.5).tan());
        let qt = Quat::from_axis_angle(axis, angle * t);
        (qt * qa, qt * (oa - p) + p + slide * t)
    };
    let (z, y, x) = q.to_euler(EulerRot::ZYX);
    torch_mod_api::Transform {
        pivot: [0.0; 3],
        rotate: [x.to_degrees(), y.to_degrees(), z.to_degrees()],
        translate: o.into(),
        scale: mix(a.scale, b.scale),
    }
}

fn blocks(v: [f32; 3]) -> Vec3 {
    Vec3::from(v) / 16.0
}

/// About `pivot` (blocks): `inner` applied there.
fn about(pivot: Vec3, inner: Affine3A) -> Affine3A {
    Affine3A::from_translation(pivot) * inner * Affine3A::from_translation(-pivot)
}

/// The animation's motion at `ticks`.
fn motion(animation: &Animation, ticks: f64) -> Affine3A {
    let turn = |axis: [f32; 3], pivot: [f32; 3], degrees: f32| {
        let axis = Vec3::from(axis).try_normalize().unwrap_or(Vec3::Y);
        about(
            blocks(pivot),
            Affine3A::from_axis_angle(axis, degrees.to_radians()),
        )
    };
    match animation {
        Animation::None => Affine3A::IDENTITY,
        Animation::Spin {
            axis,
            pivot,
            degrees_per_tick,
            phase,
        } => turn(
            *axis,
            *pivot,
            (f64::from(*phase) + f64::from(*degrees_per_tick) * ticks).rem_euclid(360.0) as f32,
        ),
        Animation::Swing {
            axis,
            pivot,
            amplitude,
            period_ticks,
            phase,
        } => {
            let t = std::f32::consts::TAU * cycle(ticks, *period_ticks) + phase;
            turn(*axis, *pivot, amplitude * t.sin())
        }
        Animation::Slide {
            offset,
            period_ticks,
            phase,
        } => {
            let t = std::f32::consts::TAU * cycle(ticks, *period_ticks) + phase;
            Affine3A::from_translation(blocks(*offset) * (0.5 - 0.5 * t.cos()))
        }
        Animation::Path { points } => Affine3A::from_translation(blocks(path_at(points, ticks))),
        Animation::Turn { axis, pivot, keys } => turn(*axis, *pivot, keyed(keys, ticks)),
    }
}

/// A keyed angle at `ticks`: straight between keys, held past either end.
fn keyed(keys: &[[f64; 2]], ticks: f64) -> f32 {
    let (Some(first), Some(last)) = (keys.first(), keys.last()) else {
        return 0.0;
    };
    if ticks <= first[0] {
        return first[1] as f32;
    }
    for w in keys.windows(2) {
        let (a, b) = (w[0], w[1]);
        if ticks < b[0] {
            let t = ((ticks - a[0]) / (b[0] - a[0]).max(1e-6)).clamp(0.0, 1.0);
            return (a[1] + (b[1] - a[1]) * t) as f32;
        }
    }
    last[1] as f32
}

/// How far through its period `ticks` is, 0 to 1.
fn cycle(ticks: f64, period: f32) -> f32 {
    (ticks / f64::from(period.max(1e-3))).rem_euclid(1.0) as f32
}

/// Where a path is at `ticks`: straight between its points, held past
/// either end.
fn path_at(points: &[[f64; 4]], ticks: f64) -> [f32; 3] {
    let at = |p: &[f64; 4]| [p[1] as f32, p[2] as f32, p[3] as f32];
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return [0.0; 3];
    };
    if ticks <= first[0] {
        return at(first);
    }
    for leg in points.windows(2) {
        let (a, b) = (&leg[0], &leg[1]);
        if ticks < b[0] {
            let t = ((ticks - a[0]) / (b[0] - a[0]).max(1e-6)).clamp(0.0, 1.0);
            return std::array::from_fn(|i| (a[i + 1] + (b[i + 1] - a[i + 1]) * t) as f32);
        }
    }
    at(last)
}

/// A static transform: scale and rotate about the pivot, then translate.
fn local(t: torch_mod_api::Transform) -> Affine3A {
    let pivot = blocks(t.pivot);
    let rotation = Quat::from_rotation_z(t.rotate[2].to_radians())
        * Quat::from_rotation_y(t.rotate[1].to_radians())
        * Quat::from_rotation_x(t.rotate[0].to_radians());
    Affine3A::from_translation(blocks(t.translate))
        * about(
            pivot,
            Affine3A::from_rotation_translation(rotation, Vec3::ZERO)
                * Affine3A::from_scale(Vec3::from(t.scale)),
        )
}

/// A part's world transform: the block's corner, then its frame (its
/// ancestors and its own animation, `frame_of`), then its static transform.
fn place(pos: [i32; 3], frame: Affine3A, t: torch_mod_api::Transform) -> Transform {
    let corner = Affine3A::from_translation(Vec3::new(pos[0] as f32, pos[1] as f32, pos[2] as f32));
    Transform::from_matrix(Mat4::from(corner * frame * local(t)))
}

/// A `0xRRGGBB` colour as the linear factors vertex colours take.
fn linear_rgb(rgb: u32) -> [f32; 3] {
    [16, 8, 0].map(|s| crate::util::mth::srgb_to_linear(((rgb >> s) & 0xFF) as f32 / 255.0))
}

/// What a part's mesh depends on (at a scroll step).
fn mesh_key(part: &Part, step: Option<u32>) -> Option<String> {
    let mut key = serde_json::to_string(&part.geometry).ok()?;
    if let Some((s, step)) = part.scroll.as_ref().zip(step) {
        key.push_str(&format!("|{}>{}@{step}", s.from, s.to));
    }
    for (from, to) in &part.retexture {
        key.push_str(&format!("|{from}={to}"));
    }
    if let Some(rgb) = part.tint {
        key.push_str(&format!("|#{rgb:06x}"));
    }
    Some(key)
}

/// A part's quads (at a scroll step) and the colour they're multiplied by.
fn part_quads(part: &Part, step: Option<u32>) -> Option<(Vec<BakedQuad>, [f32; 4])> {
    let (quads, tint) = geometry_quads(&part.geometry)?;
    let mut quads = retextured(quads, &part.retexture);
    if let Some((s, step)) = part.scroll.as_ref().zip(step) {
        quads = scrolled(&quads, s, step).unwrap_or(quads);
    }
    let [r, g, b] = part.tint.map_or([1.0; 3], linear_rgb);
    Some((quads, [tint[0] * r, tint[1] * g, tint[2] * b, tint[3]]))
}

/// The mesh for a part's geometry (at a scroll step), built once per
/// distinct one.
fn part_mesh(
    cache: &mut HashMap<String, Option<Handle<Mesh>>>,
    meshes: &mut Assets<Mesh>,
    part: &Part,
    step: Option<u32>,
) -> Option<Handle<Mesh>> {
    let key = mesh_key(part, step)?;
    if let Some(hit) = cache.get(&key) {
        return hit.clone();
    }
    let built = part_quads(part, step)
        .and_then(|(quads, tint)| crate::entities::blockmodel::mesh_of(&quads, tint))
        .map(|mesh| meshes.add(mesh));
    cache.insert(key, built.clone());
    built
}

/// A sprite's atlas rect, by its id.
fn sprite_rect(id: &str) -> Option<[f32; 4]> {
    let rows = crate::ATLAS_ROWS.get().copied()?;
    let sprite = crate::items::model::strip_namespace(id);
    let tile = crate::TEXTURE_MAP
        .get()?
        .get(crate::blocks::bake::sprite_key(sprite))
        .copied()?;
    Some(crate::blocks::bake::tile_uv_rect(tile, rows))
}

/// A scroll target's tiles, top first: the sprite, then the squares the
/// atlas keeps under it (`<id>@<k>`, `scene::atlas::tall_pieces`).
fn scroll_tiles(to: &str) -> Vec<[f32; 4]> {
    let mut tiles: Vec<[f32; 4]> = sprite_rect(to).into_iter().collect();
    while let Some(rect) = sprite_rect(&format!("{to}@{}", tiles.len())) {
        tiles.push(rect);
    }
    tiles
}

/// The scroll's offset at `ticks`, in steps down its target; `None` when
/// the target isn't in the atlas.
fn scroll_step(scroll: &Scroll, ticks: f64) -> Option<u32> {
    let tiles = scroll_tiles(&scroll.to).len() as f32;
    if tiles == 0.0 {
        return None;
    }
    let cycle =
        (f64::from(scroll.per_tick) * ticks + f64::from(scroll.phase)).rem_euclid(1.0) as f32;
    let steps = tiles * SCROLL_STEPS;
    Some(((cycle * scroll.span * steps).round() as u32) % steps as u32)
}

/// `quads` with each `from` sprite's texels drawn from its `to` instead.
fn retextured(
    mut quads: Vec<BakedQuad>,
    swaps: &std::collections::BTreeMap<String, String>,
) -> Vec<BakedQuad> {
    for (from, to) in swaps {
        if let (Some(from), Some(to)) = (sprite_rect(from), sprite_rect(to)) {
            quads = shift_quads(&quads, from, &[to], 0.0);
        }
    }
    quads
}

/// `quads` with the texels of `scroll.from` moved `step` down `scroll.to`.
fn scrolled(quads: &[BakedQuad], scroll: &Scroll, step: u32) -> Option<Vec<BakedQuad>> {
    let from = sprite_rect(&scroll.from)?;
    let tiles = scroll_tiles(&scroll.to);
    (!tiles.is_empty()).then(|| shift_quads(quads, from, &tiles, step as f32 / SCROLL_STEPS))
}

/// Each quad on `from` mapped `shift` tiles down `tiles` (top first), cut
/// where it crosses a tile's edge; past the last tile it wraps.
fn shift_quads(
    quads: &[BakedQuad],
    from: [f32; 4],
    tiles: &[[f32; 4]],
    shift: f32,
) -> Vec<BakedQuad> {
    const EPS: f32 = 1e-4;
    let n = tiles.len() as f32;
    // A corner's place in `from`, 0..1 each way.
    let inside = |uv: [f32; 2]| {
        let s = (uv[0] - from[0]) / (from[2] - from[0]);
        let t = (uv[1] - from[1]) / (from[3] - from[1]);
        let fits = |x: f32| (-EPS..=1.0 + EPS).contains(&x);
        (fits(s) && fits(t)).then_some([s, t])
    };
    let mut out = Vec::with_capacity(quads.len());
    for q in quads {
        let st: Option<Vec<[f32; 2]>> = q.uv.iter().map(|uv| inside(*uv)).collect();
        let Some(st) = st else {
            out.push(q.clone());
            continue;
        };
        let st = [st[0], st[1], st[2], st[3]];
        // `t` runs along a (corner 0 to 3) or b (corner 0 to 1).
        let (da, db) = (st[3][1] - st[0][1], st[1][1] - st[0][1]);
        let along_a = da.abs() >= db.abs();
        let dt = if along_a { da } else { db };
        let flat = dt.abs() < EPS;
        let (lo, hi) = (
            st[0][1].min(st[0][1] + dt) + shift,
            st[0][1].max(st[0][1] + dt) + shift,
        );
        let mut cuts = vec![lo];
        let mut edge = lo.floor() + 1.0;
        while edge < hi - EPS {
            cuts.push(edge);
            edge += 1.0;
        }
        cuts.push(hi);
        for w in cuts.windows(2) {
            let tile = ((w[0] + w[1]) * 0.5).floor();
            let rect = tiles[tile.rem_euclid(n) as usize];
            let corners: [[f32; 2]; 4] = if flat {
                [[0.0, 0.0], [0.0, 1.0], [1.0, 1.0], [1.0, 0.0]]
            } else {
                let at = |t: f32| (t - shift - st[0][1]) / dt;
                let (p0, p1) = (at(w[0]).min(at(w[1])), at(w[0]).max(at(w[1])));
                if along_a {
                    [[p0, 0.0], [p0, 1.0], [p1, 1.0], [p1, 0.0]]
                } else {
                    [[0.0, p0], [0.0, p1], [1.0, p1], [1.0, p0]]
                }
            };
            let mut piece = q.clone();
            for (i, [a, b]) in corners.into_iter().enumerate() {
                piece.pos[i] = bilerp(&q.pos, a, b);
                let [s, t] = bilerp(&st, a, b);
                let local = (t + shift - tile).clamp(0.0, 1.0);
                piece.uv[i] = [
                    rect[0] + s * (rect[2] - rect[0]),
                    rect[1] + local * (rect[3] - rect[1]),
                ];
            }
            out.push(piece);
        }
    }
    out
}

/// A point on a quad, corners 0..3 at (a, b) = (0,0) (0,1) (1,1) (1,0).
fn bilerp<const N: usize>(c: &[[f32; N]; 4], a: f32, b: f32) -> [f32; N] {
    std::array::from_fn(|i| {
        let near = c[0][i] + (c[3][i] - c[0][i]) * a;
        let far = c[1][i] + (c[2][i] - c[1][i]) * a;
        near + (far - near) * b
    })
}

/// A cuboid's pieces (sixteenths, `[from, to]`): itself, or with `tile`
/// cut where it crosses a block's edge.
fn cuboid_pieces(from: [f32; 3], to: [f32; 3], tile: bool) -> Vec<[[f32; 3]; 2]> {
    let cuts = |a: f32, b: f32| -> Vec<f32> {
        let mut at = vec![a];
        if tile {
            let mut edge = (a / 16.0).floor() * 16.0 + 16.0;
            while edge < b - 1e-4 {
                at.push(edge);
                edge += 16.0;
            }
        }
        at.push(b);
        at
    };
    let (xs, ys, zs) = (
        cuts(from[0], to[0]),
        cuts(from[1], to[1]),
        cuts(from[2], to[2]),
    );
    let mut out = Vec::new();
    for x in xs.windows(2) {
        for y in ys.windows(2) {
            for z in zs.windows(2) {
                out.push([[x[0], y[0], z[0]], [x[1], y[1], z[1]]]);
            }
        }
    }
    out
}

/// Vanilla's default UVs for a model element's face (`FaceBakery`), from
/// the element's place in its block: the sprite's texels under it.
fn default_face_uv(dir: usize, lo: [f32; 3], hi: [f32; 3]) -> [f32; 4] {
    // Within the block the piece sits in.
    let base = lo.map(|v| (v / 16.0).floor() * 16.0);
    let (f, t): ([f32; 3], [f32; 3]) = (
        std::array::from_fn(|i| lo[i] - base[i]),
        std::array::from_fn(|i| hi[i] - base[i]),
    );
    match dir {
        0 => [f[0], 16.0 - t[2], t[0], 16.0 - f[2]],
        1 => [f[0], f[2], t[0], t[2]],
        2 => [16.0 - t[0], 16.0 - t[1], 16.0 - f[0], 16.0 - f[1]],
        3 => [f[0], 16.0 - t[1], t[0], 16.0 - f[1]],
        4 => [f[2], 16.0 - t[1], t[2], 16.0 - f[1]],
        _ => [16.0 - t[2], 16.0 - t[1], 16.0 - f[2], 16.0 - f[1]],
    }
}

/// A geometry's quads (in blocks, 0..1 inside its cell) and the colour
/// they're multiplied by.
fn geometry_quads(geometry: &Geometry) -> Option<(Vec<BakedQuad>, [f32; 4])> {
    let rows = crate::ATLAS_ROWS.get().copied()?;
    let white = [1.0; 4];
    match geometry {
        Geometry::Model {
            model,
            x,
            y,
            uvlock,
        } => {
            let rot = crate::blocks::state::Rot {
                x: x % 4,
                y: y % 4,
                z: 0,
                uvlock: *uvlock,
            };
            let path = crate::items::model::strip_namespace(model);
            let baked =
                crate::blocks::bake::bake_model(crate::items::model::shared(), path, rot, rows);
            (!baked.quads.is_empty()).then(|| (baked.quads.clone(), white))
        }
        Geometry::Block { block, props } => {
            let name = crate::items::model::strip_namespace(block);
            let props: HashMap<&str, &str> = props
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let baked = crate::blocks::registry().baked_by_name(name, &props);
            let quads: Vec<BakedQuad> = baked
                .parts
                .iter()
                .filter_map(|slot| slot.choices.first())
                .flat_map(|m| m.quads.iter().cloned())
                .collect();
            (!quads.is_empty()).then_some((quads, white))
        }
        Geometry::Quads(part) => {
            let quads = super::block_models::part_quads(part);
            (!quads.is_empty()).then_some((quads, white))
        }
        Geometry::Cuboid {
            from,
            to,
            texture,
            faces,
            tint,
            uv,
            tile,
        } => {
            let sprite = crate::items::model::strip_namespace(texture);
            let cell = crate::TEXTURE_MAP
                .get()?
                .get(crate::blocks::bake::sprite_key(sprite))
                .copied()?;
            let [u0, v0, u1, v1] = crate::blocks::bake::tile_uv_rect(cell, rows);
            let lerp = |a: f32, b: f32, t: f32| a + (b - a) * (t / 16.0);
            let mut quads = Vec::new();
            for piece in cuboid_pieces(*from, *to, *tile) {
                let (lo, hi) = (piece[0], piece[1]);
                for dir in 0..6 {
                    // Inner faces between pieces aren't drawn.
                    let outer = [
                        lo[1] == from[1],
                        hi[1] == to[1],
                        lo[2] == from[2],
                        hi[2] == to[2],
                        lo[0] == from[0],
                        hi[0] == to[0],
                    ];
                    if faces & (1 << dir) == 0 || !outer[dir] {
                        continue;
                    }
                    let rect = if *tile {
                        default_face_uv(dir, lo, hi)
                    } else {
                        uv.unwrap_or([0.0, 0.0, 16.0, 16.0])
                    };
                    let (fu0, fv0, fu1, fv1) = (
                        lerp(u0, u1, rect[0]),
                        lerp(v0, v1, rect[1]),
                        lerp(u0, u1, rect[2]),
                        lerp(v0, v1, rect[3]),
                    );
                    let pos = crate::items::model::face_positions(
                        blocks(lo).to_array(),
                        blocks(hi).to_array(),
                        dir,
                    );
                    let d = crate::blocks::rotation::DIR_VEC[dir];
                    quads.push(BakedQuad {
                        pos,
                        uv: [[fu0, fv0], [fu0, fv1], [fu1, fv1], [fu1, fv0]],
                        normal: [d[0] as f32, d[1] as f32, d[2] as f32],
                        face: dir as u8,
                        cull: None,
                        shaded: true,
                        tint: -1,
                        opaque: false,
                    });
                }
            }
            let [r, g, b] = linear_rgb(*tint);
            Some((quads, [r, g, b, (*tint >> 24) as f32 / 255.0]))
        }
        // Drawn from the item's own mesh, the font or a mod's
        // own, not block quads.
        Geometry::Item { .. }
        | Geometry::Text { .. }
        | Geometry::Characters(_)
        | Geometry::Joint => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grid_s_text_stands_before_its_backgrounds() {
        let grid = torch_mod_api::CharGrid {
            texture: "minecraft:textures/font/ascii.png".into(),
            texture_width: 128,
            texture_height: 128,
            width: 8,
            height: 8,
            step: [8, 8],
            per_row: 16,
            columns: 1,
            cells: vec![[17, 0, 1]],
            palette: vec![0xFFFF_FFFF, 0xFF00_0000],
            ..Default::default()
        };
        let (font, texels) = load_font(&grid.texture).unwrap();
        // The white row under the font.
        assert_eq!(font.size().y, texels + 1);
        assert_eq!(font.data.as_ref().unwrap().last(), Some(&255));
        let mesh = characters_mesh(&grid, texels).unwrap();
        let Some(bevy::mesh::VertexAttributeValues::Float32x2(uvs)) =
            mesh.attribute(Mesh::ATTRIBUTE_UV_0)
        else {
            panic!("no texels");
        };
        assert_eq!(uvs.len(), 8);
        let row = |uv: [f32; 2]| uv[1] * (texels + 1) as f32;
        assert!(row(uvs[0]) > texels as f32);
        // Character 17 is the second of the second row, an eighth down.
        assert_eq!(uvs[4][0], 1.0 / 16.0);
        assert!((row(uvs[4]) - texels as f32 / 16.0).abs() < 1e-3);
        let positions = mesh.attribute(Mesh::ATTRIBUTE_POSITION).unwrap();
        let positions = positions.as_float3().unwrap();
        assert!(positions[4][2] > positions[0][2]);
        assert!(load_font("m:textures/none.png").is_none());
    }

    /// Where a transform puts a point (sixteenths).
    fn apply(t: &torch_mod_api::Transform, p: Vec3) -> Vec3 {
        let q = Quat::from_rotation_z(t.rotate[2].to_radians())
            * Quat::from_rotation_y(t.rotate[1].to_radians())
            * Quat::from_rotation_x(t.rotate[0].to_radians());
        let pivot = Vec3::from(t.pivot);
        Vec3::from(t.translate) + pivot + q * (Vec3::from(t.scale) * (p - pivot))
    }

    /// A turn of `deg` about the block's centre on Y, as a pose replay
    /// writes it (pivot 0, the centre's offset in the translation).
    fn spun(deg: f32) -> torch_mod_api::Transform {
        let c = Vec3::splat(8.0);
        let q = Quat::from_rotation_y(deg.to_radians());
        torch_mod_api::Transform {
            pivot: [0.0; 3],
            rotate: [0.0, deg, 0.0],
            translate: (c - q * c).into(),
            scale: [1.0; 3],
        }
    }

    #[test]
    fn a_blended_spin_keeps_its_axis_and_takes_the_short_way() {
        // 170 -> -170 (190): halfway is 180, not 0.
        let mid = blend(spun(170.0), spun(-170.0), 0.5);
        let rim = apply(&mid, Vec3::new(16.0, 8.0, 8.0));
        assert!((rim - Vec3::new(0.0, 8.0, 8.0)).length() < 1e-3, "{rim}");
        let centre = apply(&mid, Vec3::splat(8.0));
        assert!((centre - Vec3::splat(8.0)).length() < 1e-3, "{centre}");
        // Every step stays on the circle.
        for i in 0..=4 {
            let p = apply(
                &blend(spun(10.0), spun(80.0), i as f32 / 4.0),
                Vec3::new(16.0, 8.0, 8.0),
            );
            assert!(((p - Vec3::splat(8.0)).length() - 8.0).abs() < 1e-3, "{p}");
        }
    }

    #[test]
    fn a_ticked_part_blends_across_its_frames_and_holds_past_them() {
        let at = |x: f32| torch_mod_api::Transform {
            translate: [x, 0.0, 0.0],
            ..Default::default()
        };
        let pose = |x: f32| super::super::store::Pose {
            transform: at(x),
            flat: Some(at(x * 2.0)),
        };
        let frames: Vec<super::super::store::Frame> = [(10, 0.0), (11, 4.0), (12, 6.0)]
            .map(|(t, x)| (t, std::sync::Arc::from([pose(x)])))
            .into();
        let x = |time: f64| transform_at(&frames, 0, time).unwrap().transform.translate[0];
        // A flat sprite's transform blends alongside.
        assert_eq!(
            transform_at(&frames, 0, 10.5)
                .unwrap()
                .flat
                .unwrap()
                .translate[0],
            4.0
        );
        assert_eq!(x(9.0), 0.0);
        assert_eq!(x(10.5), 2.0);
        assert_eq!(x(11.5), 5.0);
        assert_eq!(x(13.0), 6.0);
    }

    #[test]
    fn a_spin_keeps_its_precision_late_in_a_session() {
        let spin = Animation::Spin {
            axis: [0.0, 1.0, 0.0],
            pivot: [8.0, 8.0, 8.0],
            degrees_per_tick: 76.8,
            phase: 0.0,
        };
        // Ten hours in, a twentieth of a tick still turns the part.
        let t = 720_000.0;
        let a = motion(&spin, t);
        let b = motion(&spin, t + 0.05);
        let rim = |m: Affine3A| m.transform_point3(Vec3::new(1.0, 0.5, 0.5));
        let moved = (rim(a) - rim(b)).length();
        let want = 2.0 * 0.5 * (76.8f32 * 0.05 / 2.0).to_radians().sin();
        assert!((moved - want).abs() < 1e-3, "{moved} vs {want}");
    }

    #[test]
    fn a_blended_slide_is_a_straight_line() {
        let a = torch_mod_api::Transform {
            translate: [0.0, 0.0, 0.0],
            ..Default::default()
        };
        let b = torch_mod_api::Transform {
            translate: [4.0, 0.0, 2.0],
            ..Default::default()
        };
        assert_eq!(blend(a, b, 0.5).translate, [2.0, 0.0, 1.0]);
    }

    #[test]
    fn a_path_runs_its_legs_and_holds_at_the_ends() {
        let points = [
            [100.0, 0.0, 0.0, 0.0],
            [110.0, 16.0, 0.0, 0.0],
            [120.0, 16.0, 8.0, 0.0],
        ];
        assert_eq!(path_at(&points, 50.0), [0.0, 0.0, 0.0]);
        assert_eq!(path_at(&points, 105.0), [8.0, 0.0, 0.0]);
        assert_eq!(path_at(&points, 115.0), [16.0, 4.0, 0.0]);
        assert_eq!(path_at(&points, 500.0), [16.0, 8.0, 0.0]);
        assert_eq!(path_at(&[], 1.0), [0.0; 3]);
    }

    #[test]
    fn a_spin_turns_about_its_pivot() {
        let spin = Animation::Spin {
            axis: [0.0, 1.0, 0.0],
            pivot: [8.0, 8.0, 8.0],
            degrees_per_tick: 9.0,
            phase: 0.0,
        };
        // 10 ticks: a quarter turn about the block's centre line.
        let t = place(
            [10, 64, 0],
            motion(&spin, 10.0),
            torch_mod_api::Transform::default(),
        );
        let corner = t.transform_point(Vec3::ZERO);
        assert!(
            (corner - Vec3::new(10.0, 64.0, 1.0)).length() < 1e-4,
            "{corner}"
        );
        let centre = t.transform_point(Vec3::splat(0.5));
        assert!((centre - Vec3::new(10.5, 64.5, 0.5)).length() < 1e-4);
    }

    #[test]
    fn a_static_part_sits_in_its_block() {
        let t = place(
            [1, 2, 3],
            motion(&Animation::None, 50.0),
            torch_mod_api::Transform::default(),
        );
        assert!((t.transform_point(Vec3::ZERO) - Vec3::new(1.0, 2.0, 3.0)).length() < 1e-5);
    }

    #[test]
    fn a_turn_runs_between_its_keys_and_holds_at_the_ends() {
        let keys = [[100.0, 0.0], [110.0, 90.0], [130.0, 45.0]];
        assert_eq!(keyed(&keys, 50.0), 0.0);
        assert_eq!(keyed(&keys, 105.0), 45.0);
        assert_eq!(keyed(&keys, 120.0), 67.5);
        assert_eq!(keyed(&keys, 900.0), 45.0);
        assert_eq!(keyed(&[], 1.0), 0.0);
        // Past f32's 2^24 ticks (ten days) a half-tick still counts.
        let late = 40_000_000.0;
        assert_eq!(keyed(&[[late, 0.0], [late + 1.0, 90.0]], late + 0.5), 45.0);
    }

    #[test]
    fn a_pose_blends_named_parts_and_leaves_the_rest() {
        use torch_mod_api::{EntityPose, Transform};
        let turned = |deg: f32| Transform {
            rotate: [deg, 0.0, 0.0],
            ..Default::default()
        };
        let part = |index| LivePart {
            entity: Entity::PLACEHOLDER,
            index,
            flat: false,
            transform: Transform::default(),
            display: bevy::prelude::Transform::IDENTITY,
            scroll: None,
        };
        let mut e = LiveEntity {
            root: Entity::PLACEHOLDER,
            parts: vec![part(0), part(1)],
            joints: joints(&[
                torch_mod_api::Part::joint(Transform::default()),
                torch_mod_api::Part::joint(Transform::default()),
            ]),
            rest: vec![
                (Some("head".into()), Transform::default()),
                (None, turned(5.0)),
            ],
            poses: None,
        };
        let (mut last, mut cur) = (EntityPose::default(), EntityPose::default());
        last.set("head", turned(0.0));
        cur.set("head", turned(40.0));
        cur.set("missing", turned(90.0));
        pose_parts(&mut e, &last, &cur, 0.25);
        assert!((e.parts[0].transform.rotate[0] - 10.0).abs() < 1e-3);
        assert!((e.joints[0].transform.rotate[0] - 10.0).abs() < 1e-3);
        // The unnamed part keeps what it had.
        assert_eq!(e.parts[1].transform, Transform::default());
    }

    #[test]
    fn a_child_part_follows_its_parent_s_turn() {
        use torch_mod_api::{Geometry, Part};
        let turn = |pivot: [f32; 3], degrees: f32| Animation::Turn {
            axis: [0.0, 1.0, 0.0],
            pivot,
            keys: vec![[0.0, f64::from(degrees)]],
        };
        let cube = || {
            Part::of(Geometry::Block {
                block: "minecraft:stone".into(),
                props: Default::default(),
            })
        };
        // An arm turned a quarter about the block's centre; its hand, a
        // block out along +X, turned a quarter more about the arm's end.
        let arm = cube().with_animation(turn([8.0, 8.0, 8.0], 90.0));
        let mut hand = cube()
            .with_parent(0)
            .with_animation(turn([24.0, 8.0, 8.0], 90.0));
        hand.transform.translate = [16.0, 0.0, 0.0];
        let skeleton = joints(&[arm, hand.clone()]);
        assert!(chain_moves(&skeleton, 1));
        let t = place([0; 3], frame_of(&skeleton, 1, 0.0), hand.transform);
        // The hand's centre (1.5, 0.5, 0.5) unturned: its own quarter turn
        // keeps it on the pivot line; the arm's carries it to (0.5, _, -0.5).
        let centre = t.transform_point(Vec3::splat(0.5));
        assert!(
            (centre - Vec3::new(0.5, 0.5, -0.5)).length() < 1e-4,
            "{centre}"
        );
        // A parent later in the rig is ignored (no cycles).
        let looped = joints(&[cube().with_parent(1), cube()]);
        assert_eq!(looped[0].parent, None);
    }

    #[test]
    fn only_still_solid_parts_share_a_mesh() {
        let cube = || {
            Part::of(Geometry::Block {
                block: "minecraft:stone".into(),
                props: Default::default(),
            })
        };
        let spin = Animation::Spin {
            axis: [0.0, 1.0, 0.0],
            pivot: [8.0; 3],
            degrees_per_tick: 1.0,
            phase: 0.0,
        };
        let parts = [
            cube(),
            cube().with_animation(spin),
            // Hangs from the spinning one.
            cube().with_parent(1),
            Part::item("minecraft:stone"),
            cube().with_parent(0),
        ];
        assert_eq!(mergeable(&parts), [0, 4]);
    }

    #[test]
    fn a_merged_quad_takes_its_parts_place_and_its_normal_stays_upright() {
        let at = local(torch_mod_api::Transform {
            pivot: [0.0; 3],
            translate: [16.0, 0.0, 0.0],
            rotate: [45.0, 0.0, 0.0],
            scale: [1.0, 1.0, 3.0],
        });
        let q = placed_quads(&[quad([0.0, 1.0])], at).next().unwrap();
        assert_eq!(q.pos[0], [1.0, 0.0, 0.0]);
        // +Z turned 45 degrees about X, whatever the stretch.
        let n = Vec3::from(q.normal);
        let half = std::f32::consts::FRAC_1_SQRT_2;
        assert!((n - Vec3::new(0.0, -half, half)).length() < 1e-5, "{n}");
    }

    #[test]
    fn a_tiled_cuboid_is_cut_at_block_edges_with_each_piece_s_texels() {
        // A tank's fluid: 2 blocks tall, a 12-wide column.
        let pieces = cuboid_pieces([2.0, 1.0, 2.0], [14.0, 31.0, 14.0], true);
        assert_eq!(pieces.len(), 2);
        assert_eq!(pieces[0], [[2.0, 1.0, 2.0], [14.0, 16.0, 14.0]]);
        assert_eq!(pieces[1], [[2.0, 16.0, 2.0], [14.0, 31.0, 14.0]]);
        // The upper piece's north face: y 0 to 15 in its block.
        assert_eq!(
            default_face_uv(2, pieces[1][0], pieces[1][1]),
            [2.0, 1.0, 14.0, 16.0]
        );
        // Untiled, it stays whole.
        assert_eq!(cuboid_pieces([0.0; 3], [16.0, 40.0, 16.0], false).len(), 1);
    }

    /// A unit quad whose `t` runs with b (corner 0 to 1), `v[0]` to `v[1]`.
    fn quad(v: [f32; 2]) -> BakedQuad {
        BakedQuad {
            pos: [
                [0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0],
                [1.0, 1.0, 0.0],
                [1.0, 0.0, 0.0],
            ],
            uv: [[0.0, v[0]], [0.0, v[1]], [1.0, v[1]], [1.0, v[0]]],
            normal: [0.0, 0.0, 1.0],
            face: 3,
            cull: None,
            shaded: true,
            tint: -1,
            opaque: false,
        }
    }

    #[test]
    fn a_scroll_cuts_a_quad_at_the_tile_edge() {
        let from = [0.0, 0.0, 1.0, 1.0];
        let tiles = [[10.0, 0.0, 11.0, 1.0], [10.0, 1.0, 11.0, 2.0]];
        // A quarter down a two-tile target: three quarters in tile 0, a
        // quarter in tile 1.
        let out = shift_quads(&[quad([0.0, 1.0])], from, &tiles, 0.25);
        assert_eq!(out.len(), 2);
        let near = |a: f32, b: f32| (a - b).abs() < 1e-5;
        assert!(near(out[0].uv[0][1], 0.25) && near(out[0].uv[1][1], 1.0));
        assert!(near(out[0].pos[1][1], 0.75));
        assert!(near(out[1].uv[0][1], 1.0) && near(out[1].uv[1][1], 1.25));
        assert!(near(out[1].pos[0][1], 0.75) && near(out[1].pos[1][1], 1.0));
        assert!(out.iter().all(|q| q.uv.iter().all(|uv| uv[0] >= 10.0)));
        // A quad on another sprite stays.
        let other = BakedQuad {
            uv: [[5.0, 5.0]; 4],
            ..quad([0.0, 1.0])
        };
        assert_eq!(
            shift_quads(&[other], from, &tiles, 0.25)[0].uv,
            [[5.0, 5.0]; 4]
        );
    }

    #[test]
    fn a_scroll_past_the_end_wraps_to_the_top() {
        let from = [0.0, 0.0, 1.0, 1.0];
        let tiles = [[0.0, 0.0, 1.0, 1.0], [0.0, 1.0, 1.0, 2.0]];
        // `t` flipped, a tile and a half down: half in tile 1, half back in
        // tile 0.
        let out = shift_quads(&[quad([1.0, 0.0])], from, &tiles, 1.5);
        assert_eq!(out.len(), 2);
        let v: Vec<f32> = out.iter().flat_map(|q| q.uv.map(|uv| uv[1])).collect();
        assert!(v.iter().all(|v| (0.0..=2.0).contains(v)), "{v:?}");
        // Corner 0 (t = 1, so 2.5 down) sits in tile 0 at half.
        let first = out.iter().find(|q| q.pos[0][1] == 0.0).unwrap();
        assert!((first.uv[0][1] - 0.5).abs() < 1e-5, "{:?}", first.uv);
    }

    #[test]
    fn a_slide_goes_out_and_back() {
        let slide = Animation::Slide {
            offset: [0.0, 16.0, 0.0],
            period_ticks: 20.0,
            phase: 0.0,
        };
        assert!(motion(&slide, 0.0).translation.length() < 1e-5);
        assert!((motion(&slide, 10.0).translation.y - 1.0).abs() < 1e-5);
    }
}
