//! Draws GeckoLib-mapped modded entities: a root at the entity (turned
//! `180 - body yaw`, tipped over dying, as `GeoEntityRenderer`) with one
//! mesh per bone below it, each bone's transform set every frame from the
//! playing animation. `EntityMaterial` meshes, so both renderers draw them.

use std::collections::HashMap;

use bevy::asset::RenderAssetUsages;
use bevy::mesh::{Indices, PrimitiveTopology};
use bevy::prelude::*;

use super::animation::{Animation, BonePose};
use super::geometry::Model;
use super::molang::Queries;
use crate::scene::entity_material::{EntityMaterial, LightMode, Lit, diffuse_lights};

pub fn plugin(app: &mut App) {
    app.init_resource::<Live>().add_systems(
        Update,
        sync.after(crate::app::FrameViewSystems)
            .run_if(in_state(crate::app::AppState::InGame)),
    );
}

#[derive(Component)]
struct GeoPart;

/// A type's model, ready to spawn.
struct Loaded {
    model: Model,
    anims: HashMap<String, Animation>,
    picks: super::Picks,
    head: Option<usize>,
    texture: Handle<Image>,
    /// Per bone; `None` for a bone with no cubes.
    meshes: Vec<Option<Handle<Mesh>>>,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Idle,
    Walk,
    Attack,
    Death,
}

struct Drawn {
    kind: &'static str,
    root: Entity,
    /// `(bone index, entity)` for bones with cubes.
    bones: Vec<(usize, Entity)>,
    material: Handle<EntityMaterial>,
    /// Light levels and hurt tint the material holds.
    lit: ((u8, u8), bool),
    state: State,
    /// Game ticks the playing animation started at.
    started: f64,
    /// For the speed queries: last position and when.
    last: (Vec3, f64),
    ground_speed: f32,
    limb_swing: f32,
    last_yaw: f32,
    yaw_speed: f32,
}

#[derive(Resource, Default)]
struct Live {
    generation: u32,
    /// By type name; `None` once it failed.
    types: HashMap<&'static str, Option<std::sync::Arc<Loaded>>>,
    drawn: HashMap<i32, Drawn>,
    lights: crate::lighting::lightmap::LightCells,
}

fn load(
    name: &str,
    meshes: &mut Assets<Mesh>,
    images: &mut Assets<Image>,
) -> Result<Loaded, String> {
    let src = super::source(name).ok_or("no source")?;
    let model = super::geometry::parse(&super::read_text(&src.model)?)
        .map_err(|e| format!("{}: {e}", src.model))?;
    // A missing or broken animation file (`empty.animation.json` a jar
    // lacks) leaves the model still, not undrawn.
    let anims = match src.animation.as_deref().map(|a| (a, super::read_text(a))) {
        Some((a, Ok(text))) => super::animation::parse(&text).unwrap_or_else(|e| {
            crate::log_warn!("mods", "{a}: {e}");
            HashMap::new()
        }),
        _ => HashMap::new(),
    };
    let texture = texture(&src.texture, images)?;
    let meshes = model
        .bones
        .iter()
        .map(|b| bone_mesh(&b.quads).map(|m| meshes.add(m)))
        .collect();
    Ok(Loaded {
        picks: super::pick(anims.keys()),
        head: model.bone("head").filter(|_| src.head),
        model,
        anims,
        texture,
        meshes,
    })
}

fn texture(loc: &str, images: &mut Assets<Image>) -> Result<Handle<Image>, String> {
    use bevy::image::ImageSampler;
    use wgpu_types::{Extent3d, TextureDimension, TextureFormat};
    let path = super::path_of(loc).ok_or_else(|| format!("{loc} isn't a location"))?;
    let img = crate::platform::assets::open_image(&path)
        .map_err(|e| format!("{loc}: {e}"))?
        .to_rgba8();
    let (width, height) = img.dimensions();
    let mut image = Image::new(
        Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        img.into_raw(),
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    image.sampler = ImageSampler::nearest();
    Ok(images.add(image))
}

fn bone_mesh(quads: &[super::geometry::Quad]) -> Option<Mesh> {
    if quads.is_empty() {
        return None;
    }
    let n = quads.len() * 4;
    let (mut pos, mut normals, mut uvs) = (
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    );
    let mut indices = Vec::with_capacity(quads.len() * 6);
    for q in quads {
        let base = pos.len() as u32;
        pos.extend(q.pos);
        uvs.extend(q.uv);
        normals.extend([q.normal; 4]);
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    let mut mesh = Mesh::new(
        PrimitiveTopology::TriangleList,
        RenderAssetUsages::RENDER_WORLD,
    );
    mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, pos);
    mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
    mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
    mesh.insert_attribute(Mesh::ATTRIBUTE_COLOR, vec![[1.0f32; 4]; n]);
    mesh.insert_indices(Indices::U32(indices));
    Some(mesh)
}

/// `GeoAnimatable`'s `isMoving`: the walk cycle past 0.15.
const MOVING: f32 = 0.15;

#[allow(clippy::too_many_arguments)]
fn sync(
    mut commands: Commands,
    view: Res<crate::app::FrameView>,
    sampled: Res<crate::app::frame_view::SampledEntities>,
    mut live: ResMut<Live>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<EntityMaterial>>,
    mut images: ResMut<Assets<Image>>,
    lightmap: Res<crate::app::systems::LightmapState>,
    mut parts: Query<(&mut Transform, &mut Visibility), With<GeoPart>>,
) {
    let live = &mut *live;
    if live.generation != super::generation() {
        live.generation = super::generation();
        live.types.clear();
        for d in live.drawn.drain().map(|(_, d)| d) {
            commands.entity(d.root).despawn();
        }
    }
    let modded = crate::client::tracking::modded_entity_types()
        .lock()
        .unwrap()
        .clone();
    let shown: HashMap<i32, (usize, &'static str)> = view
        .entities
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            let name = crate::protocol::modded_entity(*modded.get(&a.id)?)?;
            (!crate::modapi::draws_entity(name) && super::draws(name)).then_some((a.id, (i, name)))
        })
        .collect();
    live.drawn.retain(|id, d| {
        let keep = shown.get(id).is_some_and(|s| s.1 == d.kind);
        if !keep {
            commands.entity(d.root).despawn();
        }
        keep
    });
    if shown.is_empty() {
        return;
    }
    let now = view.game_time as f64 + f64::from(view.partial);
    let light_map = crate::client::worldsync::light_map().read();
    live.lights.begin(&lightmap.current);
    let dirs = diffuse_lights(crate::client::dimension::current());
    for (id, (index, name)) in &shown {
        let Some(st) = sampled.states.get(*index) else {
            continue;
        };
        let loaded = live
            .types
            .entry(*name)
            .or_insert_with(|| match load(name, &mut meshes, &mut images) {
                Ok(l) => Some(std::sync::Arc::new(l)),
                Err(e) => {
                    crate::log_warn!("mods", "{name}: GeckoLib model not drawn: {e}");
                    super::forget(name);
                    None
                }
            })
            .clone();
        let Some(loaded) = loaded else {
            continue;
        };
        let pos = Vec3::from(st.pos);
        let probe = (pos + Vec3::Y * st.eye_height).floor().as_ivec3();
        let levels =
            crate::lighting::lightmap::resolved_levels(light_map.at(probe.x, probe.y, probe.z));
        let lit_key = (levels, st.has_red_overlay);
        let lit = Lit {
            tint: [1.0; 4],
            light: live.lights.get(&lightmap.current, levels.0, levels.1),
            dirs,
            overlay_alpha: if st.has_red_overlay { 0.698 } else { 1.0 },
            overlay_white: false,
            glint: false,
        };
        let drawn = live.drawn.entry(*id).or_insert_with(|| {
            let material = materials.add(EntityMaterial::new(
                Some(loaded.texture.clone()),
                LightMode::Cardinal,
                crate::draw::Alpha::Mask(0.1),
                0.1,
                lit,
                0,
            ));
            let root = commands
                .spawn((Transform::IDENTITY, Visibility::Inherited, GeoPart))
                .id();
            let bones = loaded
                .meshes
                .iter()
                .enumerate()
                .filter_map(|(i, m)| {
                    let part = commands
                        .spawn((
                            Mesh3d(m.clone()?),
                            crate::draw::Material3d(material.clone()),
                            Transform::IDENTITY,
                            Visibility::Inherited,
                            GeoPart,
                        ))
                        .id();
                    commands.entity(root).add_child(part);
                    Some((i, part))
                })
                .collect();
            Drawn {
                kind: name,
                root,
                bones,
                material,
                lit: lit_key,
                state: State::Idle,
                started: now,
                last: (pos, now),
                ground_speed: 0.0,
                limb_swing: 0.0,
                last_yaw: st.body_rot,
                yaw_speed: 0.0,
            }
        });
        if drawn.lit != lit_key {
            drawn.lit = lit_key;
            if let Some(m) = materials.get_mut(&drawn.material) {
                m.params.set(lit);
            }
        }
        // Speeds from how far it moved, smoothed over about a tick.
        let dt = now - drawn.last.1;
        if dt > 1e-3 {
            let step = (pos - drawn.last.0) * Vec3::new(1.0, 0.0, 1.0);
            let k = (dt as f32).min(1.0);
            let speed = step.length() / dt as f32 * 20.0;
            drawn.ground_speed += (speed - drawn.ground_speed) * k;
            // `getYRot() - yRotO`: degrees a tick. Body yaw stands in for
            // a mob's own yaw (they part only briefly); non-living have one.
            let turn = (st.body_rot - drawn.last_yaw + 180.0).rem_euclid(360.0) - 180.0;
            drawn.yaw_speed += (turn / dt as f32 - drawn.yaw_speed) * k;
            drawn.limb_swing += step.length() * 4.0;
            drawn.last = (pos, now);
            drawn.last_yaw = st.body_rot;
        }
        // Living entities have the game's own walk cycle; others ours.
        let (limb_swing, limb_amount) = if st.walk_speed > 0.0 || st.walk_pos != 0.0 {
            (st.walk_pos, st.walk_speed)
        } else {
            (drawn.limb_swing, (drawn.ground_speed / 20.0 * 4.0).min(1.0))
        };
        let wanted = if st.death_time > 0.0 && loaded.picks.death.is_some() {
            State::Death
        } else if st.attack_time > 0.0 && loaded.picks.attack.is_some() {
            State::Attack
        } else if drawn.state == State::Attack
            && loaded
                .picks
                .attack
                .as_ref()
                .and_then(|a| loaded.anims.get(a))
                .is_some_and(|a| ((now - drawn.started) / 20.0) < f64::from(a.length))
        {
            // A swing's animation plays out even after the swing.
            State::Attack
        } else if limb_amount.abs() >= MOVING && loaded.picks.walk.is_some() {
            State::Walk
        } else {
            State::Idle
        };
        if wanted != drawn.state {
            drawn.state = wanted;
            drawn.started = now;
        }
        let playing = match drawn.state {
            State::Idle => &loaded.picks.idle,
            State::Walk => &loaded.picks.walk,
            State::Attack => &loaded.picks.attack,
            State::Death => &loaded.picks.death,
        }
        .as_ref()
        .and_then(|n| loaded.anims.get(n));
        let elapsed = ((now - drawn.started) / 20.0) as f32;
        // Idle and walk loop, as mods ask with `thenLoop`; the rest play once.
        let looped = matches!(drawn.state, State::Idle | State::Walk);
        // `y_rot` is already the head's yaw off the body; non-living
        // entities have body yaw = their yaw and a head yaw of 0.
        let (body, head_yaw) = facing(st);
        let q = Queries {
            anim_time: playing.map_or(elapsed, |a| a.local_time(elapsed, looped)),
            life_time: st.age_ticks / 20.0,
            ground_speed: drawn.ground_speed,
            limb_swing,
            limb_swing_amount: limb_amount,
            head_y_rotation: head_yaw,
            head_x_rotation: st.x_rot,
            yaw_speed: drawn.yaw_speed,
            is_in_water: st.is_in_water,
            is_on_fire: st.display_fire,
        };
        // A once-through animation past its end shows the rest pose; death holds.
        let ended =
            playing.is_some_and(|a| !looped && drawn.state != State::Death && a.done(elapsed));
        // Model space: -pitch about X, -(head yaw) about Y (front is -Z).
        let look = Vec3::new(-st.x_rot.to_radians(), -head_yaw.to_radians(), 0.0);
        let names = &loaded.model.bones;
        let matrices = loaded.model.matrices(|i| {
            let pose = playing
                .filter(|_| !ended)
                .and_then(|a| a.bone(&names[i].name, &q))
                .unwrap_or(BonePose::default());
            (
                pose,
                if Some(i) == loaded.head {
                    look
                } else {
                    Vec3::ZERO
                },
            )
        });
        let fall = if st.death_time > 0.0 && drawn.state != State::Death {
            ((st.death_time - 1.0) / 20.0 * 1.6)
                .max(0.0)
                .sqrt()
                .min(1.0)
        } else {
            0.0
        };
        if let Ok((mut t, mut vis)) = parts.get_mut(drawn.root) {
            *t = Transform::from_translation(pos)
                .with_rotation(
                    Quat::from_rotation_y((180.0 - body).to_radians())
                        * Quat::from_rotation_z((fall * 90.0).to_radians()),
                )
                .with_scale(Vec3::splat(st.scale.max(0.01)));
            let want = if st.is_invisible {
                Visibility::Hidden
            } else {
                Visibility::Inherited
            };
            vis.set_if_neq(want);
        }
        for (bone, entity) in &drawn.bones {
            if let Ok((mut t, _)) = parts.get_mut(*entity) {
                *t = Transform::from_matrix(matrices[*bone].into());
            }
        }
    }
}

/// `(body yaw, head yaw off the body)`, degrees: `y_rot` is already
/// relative (the feed's `head - body`); non-living entities' body yaw is
/// their own yaw and their head offset 0.
fn facing(st: &crate::entities::state::EntityState) -> (f32, f32) {
    (st.body_rot, st.y_rot)
}

#[cfg(test)]
mod tests {
    use super::facing;
    use crate::entities::feed::{EntityAnim, TickInput};
    use azalea_registry::builtin::EntityKind;

    #[test]
    fn a_living_entity_s_head_turns_off_its_turned_body() {
        let mut anim = EntityAnim::new(1, EntityKind::Zombie);
        let mut input = TickInput::new();
        input.y_rot = 90.0;
        input.head_rot = Some(120.0);
        anim.tick(input);
        let (body, head) = facing(&anim.sample(1.0));
        assert!((body - 90.0).abs() < 1e-3, "{body}");
        // The head's own yaw: body + offset, not offset - body.
        assert!((body + head - 120.0).abs() < 1e-3, "{body} {head}");
    }

    #[test]
    fn a_non_living_entity_faces_its_own_yaw() {
        let mut anim = EntityAnim::new(1, EntityKind::ItemFrame);
        let mut input = TickInput::new();
        input.is_living = false;
        input.y_rot = 120.0;
        anim.tick(input.clone());
        anim.tick(input);
        let (body, head) = facing(&anim.sample(1.0));
        assert!((body - 120.0).abs() < 1e-3, "{body}");
        assert_eq!(head, 0.0);
    }
}
