//! Bedrock geometry (`*.geo.json`, format 1.12+ and the 1.8 `geometry.*`
//! keys) baked the way GeckoLib does: into its model space, which is
//! Blockbench's view of the file. X is mirrored (`-x`), rotations about X
//! and Y flip sign, units are blocks (file sixteenths / 16), and a bone
//! turns about its absolute pivot as `Rz * Ry * Rx`. The front faces -Z.

use bevy::math::{Affine3A, Quat, Vec3};
use serde_json::Value;

use super::animation::BonePose;

#[derive(Clone, Debug)]
pub struct Model {
    /// Parents before children.
    pub bones: Vec<Bone>,
}

#[derive(Clone, Debug)]
pub struct Bone {
    pub name: String,
    pub parent: Option<usize>,
    /// Model space, blocks.
    pub pivot: Vec3,
    /// Rest rotation, model space radians (X, Y, Z).
    pub rotation: Vec3,
    /// Its cubes' faces, model space.
    pub quads: Vec<Quad>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub pos: [[f32; 3]; 4],
    /// 0..1 across the texture.
    pub uv: [[f32; 2]; 4],
    pub normal: [f32; 3],
}

/// A file point (sixteenths) in model space (blocks).
fn point(v: [f32; 3]) -> Vec3 {
    Vec3::new(-v[0], v[1], v[2]) / 16.0
}

/// A file rotation (degrees) in model space (radians).
fn angles(v: [f32; 3]) -> Vec3 {
    Vec3::new(-v[0].to_radians(), -v[1].to_radians(), v[2].to_radians())
}

/// `Rz * Ry * Rx`: X applies first.
fn turn(r: Vec3) -> Quat {
    Quat::from_rotation_z(r.z) * Quat::from_rotation_y(r.y) * Quat::from_rotation_x(r.x)
}

fn vec3(v: &Value) -> Option<[f32; 3]> {
    let a = v.as_array()?;
    let n = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    Some([n(0), n(1), n(2)])
}

fn vec2(v: &Value) -> Option<[f32; 2]> {
    let a = v.as_array()?;
    let n = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.0) as f32;
    Some([n(0), n(1)])
}

/// The file's first geometry.
pub fn parse(text: &str) -> Result<Model, String> {
    let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let (geo, tex) = match root["minecraft:geometry"]
        .as_array()
        .and_then(|a| a.first())
    {
        Some(g) => {
            let d = &g["description"];
            (g, [&d["texture_width"], &d["texture_height"]])
        }
        // 1.8: `"geometry.<name>": {"texturewidth": .., "bones": ..}`.
        None => {
            let g = root
                .as_object()
                .and_then(|o| o.iter().find(|(k, _)| k.starts_with("geometry.")))
                .map(|(_, g)| g)
                .ok_or("no geometry")?;
            (g, [&g["texturewidth"], &g["textureheight"]])
        }
    };
    let size = tex.map(|v| v.as_f64().filter(|v| *v > 0.0).unwrap_or(64.0) as f32);
    let raw = geo["bones"].as_array().ok_or("no bones")?;
    // Parents first, so each bone's frame is ready before its children's.
    let mut order: Vec<&Value> = Vec::with_capacity(raw.len());
    let mut placed = std::collections::HashSet::new();
    while order.len() < raw.len() {
        let before = order.len();
        for b in raw {
            let name = b["name"].as_str().unwrap_or("");
            if placed.contains(name) {
                continue;
            }
            let parent = b["parent"].as_str();
            let known = |p: &str| raw.iter().any(|o| o["name"].as_str() == Some(p));
            if parent.is_none_or(|p| placed.contains(p) || !known(p)) {
                placed.insert(name);
                order.push(b);
            }
        }
        // A parent cycle: the rest hang from nothing.
        if order.len() == before {
            for b in raw {
                if placed.insert(b["name"].as_str().unwrap_or("")) {
                    order.push(b);
                }
            }
        }
    }
    let mut bones: Vec<Bone> = Vec::with_capacity(order.len());
    for b in order {
        let name = b["name"].as_str().unwrap_or("").to_owned();
        let parent = b["parent"]
            .as_str()
            .and_then(|p| bones.iter().position(|o| o.name == p));
        let mirror = b["mirror"].as_bool().unwrap_or(false);
        let mut quads = Vec::new();
        for c in b["cubes"].as_array().into_iter().flatten() {
            cube(c, mirror, size, &mut quads);
        }
        bones.push(Bone {
            name,
            parent,
            pivot: point(vec3(&b["pivot"]).unwrap_or([0.0; 3])),
            rotation: angles(vec3(&b["rotation"]).unwrap_or([0.0; 3])),
            quads,
        });
    }
    Ok(Model { bones })
}

/// A face: its four corners from the texture's top-left, going round.
struct Face {
    name: &'static str,
    normal: [f32; 3],
    /// Corner indices into the box's eight (bit 0 x, 1 y, 2 z: 1 = max).
    corners: [usize; 4],
}

/// Each face's corners at its texture's top-left, bottom-left, bottom-right,
/// top-right, as Java's `ModelPart.Cube` lays a box out (Bedrock's box UV
/// is the same): sides upright from outside, up with +Z at the top, down
/// with +Z at the top seen from above (so mirrored from below).
const FACES: [Face; 6] = [
    Face {
        name: "north",
        normal: [0.0, 0.0, -1.0],
        corners: [0b011, 0b001, 0b000, 0b010],
    },
    Face {
        name: "south",
        normal: [0.0, 0.0, 1.0],
        corners: [0b110, 0b100, 0b101, 0b111],
    },
    Face {
        name: "east",
        normal: [1.0, 0.0, 0.0],
        corners: [0b111, 0b101, 0b001, 0b011],
    },
    Face {
        name: "west",
        normal: [-1.0, 0.0, 0.0],
        corners: [0b010, 0b000, 0b100, 0b110],
    },
    Face {
        name: "up",
        normal: [0.0, 1.0, 0.0],
        corners: [0b111, 0b011, 0b010, 0b110],
    },
    Face {
        name: "down",
        normal: [0.0, -1.0, 0.0],
        corners: [0b101, 0b001, 0b000, 0b100],
    },
];

/// GeckoLib's box UV: each face's texture rect `[u, v, w, h]` (pixels).
fn box_uv(uv: [f32; 2], size: [f32; 3], mirror: bool) -> [[f32; 4]; 6] {
    let [u, v] = uv;
    let [w, h, d] = size;
    let east = [u, v + d, d, h];
    let west = [u + d + w, v + d, d, h];
    let mut rects = [
        [u + d, v + d, w, h],
        [u + d + w + d, v + d, w, h],
        if mirror { west } else { east },
        if mirror { east } else { west },
        [u + d, v, w, d],
        [u + d + w, v, w, d],
    ];
    if mirror {
        // Mirrored: each face flipped left to right.
        for r in &mut rects {
            r[0] += r[2];
            r[2] = -r[2];
        }
    }
    rects
}

fn cube(c: &Value, bone_mirror: bool, tex: [f32; 2], out: &mut Vec<Quad>) {
    let origin = vec3(&c["origin"]).unwrap_or([0.0; 3]);
    let size = vec3(&c["size"]).unwrap_or([0.0; 3]);
    let inflate = c["inflate"].as_f64().unwrap_or(0.0) as f32;
    let mirror = c["mirror"].as_bool().unwrap_or(bone_mirror);
    // In model space X runs the other way: the box spans -(o + s)..-o.
    let lo = Vec3::new(-(origin[0] + size[0]), origin[1], origin[2]) - inflate;
    let hi = Vec3::new(-origin[0], origin[1] + size[1], origin[2] + size[2]) + inflate;
    let lo = lo / 16.0;
    let hi = hi / 16.0;
    let corner = |i: usize| {
        Vec3::new(
            if i & 1 != 0 { hi.x } else { lo.x },
            if i & 2 != 0 { hi.y } else { lo.y },
            if i & 4 != 0 { hi.z } else { lo.z },
        )
    };
    let pivot = point(vec3(&c["pivot"]).unwrap_or([0.0; 3]));
    let spin = turn(angles(vec3(&c["rotation"]).unwrap_or([0.0; 3])));
    let place = |p: Vec3| pivot + spin * (p - pivot);
    let rects: [Option<[f32; 4]>; 6] = match &c["uv"] {
        Value::Object(per_face) => FACES.each_ref().map(|f| {
            let face = per_face.get(f.name)?;
            let uv = vec2(&face["uv"])?;
            let s = vec2(&face["uv_size"]).unwrap_or([0.0; 2]);
            Some([uv[0], uv[1], s[0], s[1]])
        }),
        other => {
            let uv = vec2(other).unwrap_or([0.0; 2]);
            box_uv(uv, size, mirror).map(Some)
        }
    };
    for (face, rect) in FACES.iter().zip(rects) {
        let Some([u, v, w, h]) = rect else {
            continue;
        };
        let pos = face.corners.map(|i| place(corner(i)).to_array());
        // A flat cube's sides have no area.
        let edge = |a: usize, b: usize| Vec3::from(pos[a]).distance(Vec3::from(pos[b]));
        if edge(0, 1) < 1e-6 || edge(1, 2) < 1e-6 {
            continue;
        }
        let at = |du: f32, dv: f32| [(u + du * w) / tex[0], (v + dv * h) / tex[1]];
        let mut uv = [at(0.0, 0.0), at(0.0, 1.0), at(1.0, 1.0), at(1.0, 0.0)];
        let mut pos = pos;
        let normal = spin * Vec3::from(face.normal);
        // Counter-clockwise from outside, whichever way the texture runs.
        let [a, b, c] = [0, 1, 2].map(|i| Vec3::from(pos[i]));
        if (b - a).cross(c - b).dot(normal) < 0.0 {
            pos.reverse();
            uv.reverse();
        }
        out.push(Quad {
            pos,
            uv,
            normal: normal.to_array(),
        });
    }
}

impl Model {
    pub fn bone(&self, name: &str) -> Option<usize> {
        self.bones.iter().position(|b| b.name == name)
    }

    /// Each bone's transform in model space, `pose(i)` its animated values
    /// (file convention) plus `extra` model-space radians (a head's look).
    pub fn matrices(&self, pose: impl Fn(usize) -> (BonePose, Vec3)) -> Vec<Affine3A> {
        let mut out: Vec<Affine3A> = Vec::with_capacity(self.bones.len());
        for (i, b) in self.bones.iter().enumerate() {
            let (p, extra) = pose(i);
            let local = Affine3A::from_translation(point(p.position) + b.pivot)
                * Affine3A::from_quat(turn(b.rotation + angles(p.rotation) + extra))
                * Affine3A::from_scale(Vec3::from(p.scale))
                * Affine3A::from_translation(-b.pivot);
            let parent = b.parent.map_or(Affine3A::IDENTITY, |j| out[j]);
            out.push(parent * local);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CUBE: &str = r#"{"format_version": "1.12.0", "minecraft:geometry": [{
        "description": {"identifier": "geometry.t", "texture_width": 64, "texture_height": 32},
        "bones": [
            {"name": "arm", "parent": "body", "pivot": [4, 8, 0], "rotation": [0, 0, 90],
             "cubes": [{"origin": [4, 0, 0], "size": [2, 8, 2], "uv": [0, 16]}]},
            {"name": "body", "pivot": [0, 0, 0],
             "cubes": [{"origin": [-4, 0, -2], "size": [8, 12, 4], "uv": [16, 0], "inflate": 0.5},
                       {"origin": [0, 0, 0], "size": [0, 4, 4], "uv": {"east": {"uv": [1, 2], "uv_size": [4, 4]}}}]}
        ]}]}"#;

    fn approx(a: Vec3, b: Vec3) {
        assert!(a.distance(b) < 1e-5, "{a} != {b}");
    }

    #[test]
    fn bones_bake_in_geckolib_space() {
        let m = parse(CUBE).unwrap();
        // Parents first.
        assert_eq!(m.bones[0].name, "body");
        assert_eq!(m.bones[1].parent, Some(0));
        let body = &m.bones[0];
        // Six faces of the box and one face of the flat plane.
        assert_eq!(body.quads.len(), 7);
        // Inflate grows every side; X mirrors: -4..4 stays, z -2..2.
        let xs: Vec<f32> = body.quads[0].pos.iter().map(|p| p[0]).collect();
        assert!(xs.iter().any(|&x| (x - 4.5 / 16.0).abs() < 1e-6));
        // The box's north face: top-left from outside is +X (mirrored -x).
        let north = body.quads[0];
        assert_eq!(north.normal, [0.0, 0.0, -1.0]);
        approx(Vec3::from(north.pos[0]), Vec3::new(4.5, 12.5, -2.5) / 16.0);
        assert_eq!(north.uv[0], [(16.0 + 4.0) / 64.0, 4.0 / 32.0]);
        assert_eq!(north.uv[2], [(16.0 + 4.0 + 8.0) / 64.0, 16.0 / 32.0]);
        // Per-face UV on the plane.
        assert_eq!(body.quads[6].uv[0], [1.0 / 64.0, 2.0 / 32.0]);
        // The arm sits at file x 4..6: model -6..-4.
        let arm = &m.bones[1];
        assert!(
            arm.quads
                .iter()
                .all(|q| q.pos.iter().all(|p| p[0] <= -4.0 / 16.0 + 1e-6))
        );
    }

    #[test]
    fn pivots_and_rotation_order_match_bedrock() {
        let m = parse(CUBE).unwrap();
        let rest = m.matrices(|_| (BonePose::default(), Vec3::ZERO));
        // The pivot stays put under its own rotation.
        let pivot = m.bones[1].pivot;
        approx(rest[1].transform_point3(pivot), pivot);
        // File Z +90 about (4, 8, 0): model pivot (-4, 8, 0)/16; the arm's
        // foot (file (5, 0, 1) → model (-5, 0, 1)/16) swings round +Z.
        let foot = Vec3::new(-5.0, 0.0, 1.0) / 16.0;
        let turned = Quat::from_rotation_z(90f32.to_radians()) * (foot - pivot) + pivot;
        approx(rest[1].transform_point3(foot), turned);
        // An animated X turn negates (file +X is model -X), applies after Z
        // in the product: Rz * Ry * Rx.
        let pose = BonePose {
            rotation: [30.0, 20.0, 0.0],
            position: [16.0, 0.0, 0.0],
            ..BonePose::default()
        };
        let moved = m.matrices(|i| (if i == 0 { pose } else { BonePose::default() }, Vec3::ZERO));
        let q = Quat::from_rotation_z(0.0)
            * Quat::from_rotation_y(-20f32.to_radians())
            * Quat::from_rotation_x(-30f32.to_radians());
        let p = Vec3::new(0.1, 0.2, 0.3);
        // Body pivot 0: turned, then slid 1 block along model -X.
        approx(
            moved[0].transform_point3(p),
            q * p + Vec3::new(-1.0, 0.0, 0.0),
        );
        // Children ride their parent.
        approx(
            moved[1].transform_point3(pivot),
            moved[0].transform_point3(rest[1].transform_point3(pivot)),
        );
    }

    #[test]
    fn mirrored_box_uv_swaps_and_flips() {
        let plain = box_uv([0.0, 0.0], [2.0, 3.0, 4.0], false);
        let mirrored = box_uv([0.0, 0.0], [2.0, 3.0, 4.0], true);
        assert_eq!(plain[2], [0.0, 4.0, 4.0, 3.0]);
        // Mirrored east takes west's rect, right to left.
        assert_eq!(mirrored[2], [10.0, 4.0, -4.0, 3.0]);
    }

    #[test]
    fn legacy_format_reads() {
        let m = parse(
            r#"{"format_version": "1.8.0", "geometry.old": {"texturewidth": 32, "textureheight": 32,
            "bones": [{"name": "b", "pivot": [0, 0, 0], "cubes": [{"origin": [0, 0, 0], "size": [1, 1, 1], "uv": [0, 0]}]}]}}"#,
        )
        .unwrap();
        assert_eq!(m.bones[0].quads.len(), 6);
        assert_eq!(m.bones[0].quads[0].uv[0], [1.0 / 32.0, 1.0 / 32.0]);
    }
}
