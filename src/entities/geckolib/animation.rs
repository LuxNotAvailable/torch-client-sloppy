//! Bedrock / GeckoLib animation files (`*.animation.json`): per bone
//! rotation, position and scale keyframes, each value a number or Molang.
//! Values stay in the file's convention (degrees, sixteenths, Bedrock axes);
//! `geometry::Pose` turns them into GeckoLib's model space.

use std::collections::HashMap;

use serde_json::Value;

use super::molang::{Program, Queries};

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Loop {
    Once,
    Repeat,
    Hold,
}

#[derive(Clone, Debug)]
pub struct Animation {
    pub length: f32,
    pub looping: Loop,
    pub bones: HashMap<String, BoneAnim>,
}

#[derive(Clone, Debug, Default)]
pub struct BoneAnim {
    pub rotation: Vec<Key>,
    pub position: Vec<Key>,
    pub scale: Vec<Key>,
}

#[derive(Clone, Debug)]
enum Num {
    Const(f32),
    Molang(Program),
}

#[derive(Clone, Debug)]
pub struct Key {
    time: f32,
    pre: [Num; 3],
    post: [Num; 3],
    smooth: bool,
    step: bool,
    /// GeckoLib's: eases the segment that ends at this key.
    easing: Easing,
}

/// One bone's animated values, file convention: degrees, sixteenths, factors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BonePose {
    pub rotation: [f32; 3],
    pub position: [f32; 3],
    pub scale: [f32; 3],
}

impl Default for BonePose {
    fn default() -> Self {
        BonePose {
            rotation: [0.0; 3],
            position: [0.0; 3],
            scale: [1.0; 3],
        }
    }
}

/// Every animation in a file, by name.
pub fn parse(text: &str) -> Result<HashMap<String, Animation>, String> {
    let root: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let anims = root["animations"]
        .as_object()
        .ok_or("no \"animations\" object")?;
    Ok(anims
        .iter()
        .map(|(name, a)| (name.clone(), animation(a)))
        .collect())
}

fn animation(a: &Value) -> Animation {
    let mut bones = HashMap::new();
    for (name, b) in a["bones"].as_object().into_iter().flatten() {
        bones.insert(
            name.clone(),
            BoneAnim {
                rotation: channel(&b["rotation"]),
                position: channel(&b["position"]),
                scale: channel(&b["scale"]),
            },
        );
    }
    let last_key = bones
        .values()
        .flat_map(|b| [&b.rotation, &b.position, &b.scale])
        .filter_map(|c| c.last().map(|k| k.time))
        .fold(0.0f32, f32::max);
    let looping = match &a["loop"] {
        Value::Bool(true) => Loop::Repeat,
        Value::String(s) if s == "hold_on_last_frame" => Loop::Hold,
        Value::String(s) if s == "true" => Loop::Repeat,
        _ => Loop::Once,
    };
    Animation {
        length: a["animation_length"]
            .as_f64()
            .map_or(last_key, |v| v as f32),
        looping,
        bones,
    }
}

fn num(v: &Value) -> Option<Num> {
    match v {
        Value::Number(n) => Some(Num::Const(n.as_f64()? as f32)),
        Value::String(s) => Some(match s.trim().parse::<f32>() {
            Ok(n) => Num::Const(n),
            Err(_) => Num::Molang(Program::parse(s).unwrap_or(Program::parse("0")?)),
        }),
        _ => None,
    }
}

/// `[x, y, z]`, or one value for all three.
fn triple(v: &Value) -> Option<[Num; 3]> {
    match v {
        Value::Array(a) => {
            let n = |i: usize| a.get(i).and_then(num).unwrap_or(Num::Const(0.0));
            Some([n(0), n(1), n(2)])
        }
        Value::Object(o) => o.get("vector").and_then(triple),
        other => {
            let n = num(other)?;
            Some([n.clone(), n.clone(), n])
        }
    }
}

/// A keyframe's value: plain, `{"vector": ..}` (GeckoLib's Blockbench
/// export), or `{"pre": .., "post": ..}`.
fn key(time: f32, v: &Value) -> Option<Key> {
    let pre = v.get("pre").and_then(triple);
    let post = v.get("post").and_then(triple);
    let plain = triple(v);
    let post = post.or_else(|| plain.clone()).or_else(|| pre.clone())?;
    let pre = pre.or(plain).unwrap_or_else(|| post.clone());
    let lerp = v.get("lerp_mode").and_then(Value::as_str).unwrap_or("");
    let easing = v.get("easing").and_then(Value::as_str).unwrap_or("linear");
    Some(Key {
        time,
        pre,
        post,
        smooth: lerp == "catmullrom" || easing == "catmullrom",
        step: lerp == "step" || easing == "step",
        easing: Easing::named(easing),
    })
}

fn channel(v: &Value) -> Vec<Key> {
    if v.is_null() {
        return Vec::new();
    }
    // Keyframes are an object of time strings; anything else is one value.
    let timed = v
        .as_object()
        .filter(|o| !o.contains_key("vector") && !o.contains_key("pre") && !o.contains_key("post"));
    let mut keys: Vec<Key> = match timed {
        Some(o) => o
            .iter()
            .filter_map(|(t, v)| key(t.trim().parse().ok()?, v))
            .collect(),
        None => key(0.0, v).into_iter().collect(),
    };
    keys.sort_by(|a, b| a.time.total_cmp(&b.time));
    keys
}

fn eval(n: &[Num; 3], q: &Queries) -> [f32; 3] {
    n.each_ref().map(|n| match n {
        Num::Const(c) => *c,
        Num::Molang(p) => p.eval(q),
    })
}

/// A channel's value at `q.anim_time`; `None` when it has no keys.
fn sample(keys: &[Key], q: &Queries) -> Option<[f32; 3]> {
    let t = q.anim_time;
    let first = keys.first()?;
    if t <= first.time || keys.len() == 1 {
        return Some(eval(
            if t < first.time {
                &first.pre
            } else {
                &first.post
            },
            q,
        ));
    }
    let i = keys.iter().rposition(|k| k.time <= t)?;
    let a = &keys[i];
    let Some(b) = keys.get(i + 1) else {
        return Some(eval(&a.post, q));
    };
    if a.step || b.step {
        return Some(eval(&a.post, q));
    }
    let u = ((t - a.time) / (b.time - a.time).max(1e-6)).clamp(0.0, 1.0);
    let (p1, p2) = (eval(&a.post, q), eval(&b.pre, q));
    if a.smooth || b.smooth {
        let p0 = i.checked_sub(1).map_or(p1, |j| eval(&keys[j].post, q));
        let p3 = keys.get(i + 2).map_or(p2, |k| eval(&k.pre, q));
        return Some(std::array::from_fn(|c| {
            catmull_rom(p0[c], p1[c], p2[c], p3[c], u)
        }));
    }
    let e = b.easing.apply(u);
    Some(std::array::from_fn(|c| p1[c] + (p2[c] - p1[c]) * e))
}

fn catmull_rom(p0: f32, p1: f32, p2: f32, p3: f32, t: f32) -> f32 {
    let (t2, t3) = (t * t, t * t * t);
    0.5 * (2.0 * p1
        + (p2 - p0) * t
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
        + (3.0 * p1 - p0 - 3.0 * p2 + p3) * t3)
}

impl Animation {
    /// Seconds `elapsed` since it started, as its loop mode plays them.
    pub fn local_time(&self, elapsed: f32, force_loop: bool) -> f32 {
        if (force_loop || self.looping == Loop::Repeat) && self.length > 0.0 {
            elapsed.rem_euclid(self.length)
        } else {
            elapsed.min(self.length)
        }
    }

    /// Whether a once-through play `elapsed` in has ended.
    pub fn done(&self, elapsed: f32) -> bool {
        self.looping == Loop::Once && elapsed >= self.length
    }

    /// One bone's pose at `q.anim_time`; `None` when it doesn't animate it.
    pub fn bone(&self, bone: &str, q: &Queries) -> Option<BonePose> {
        let b = self.bones.get(bone)?;
        let d = BonePose::default();
        Some(BonePose {
            rotation: sample(&b.rotation, q).unwrap_or(d.rotation),
            position: sample(&b.position, q).unwrap_or(d.position),
            scale: sample(&b.scale, q).unwrap_or(d.scale),
        })
    }
}

/// GeckoLib's `EasingType`s (easings.net), at their default arguments.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Easing {
    curve: Curve,
    /// 0 in, 1 out, 2 in-out.
    kind: u8,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Curve {
    Linear,
    Sine,
    Quad,
    Cubic,
    Quart,
    Quint,
    Expo,
    Circ,
    Back,
    Elastic,
    Bounce,
}

impl Easing {
    fn named(name: &str) -> Easing {
        let n = name.to_ascii_lowercase();
        let (kind, rest) = if let Some(r) = n.strip_prefix("easeinout") {
            (2, r)
        } else if let Some(r) = n.strip_prefix("easein") {
            (0, r)
        } else if let Some(r) = n.strip_prefix("easeout") {
            (1, r)
        } else {
            (0, "linear")
        };
        let curve = match rest {
            "sine" => Curve::Sine,
            "quad" => Curve::Quad,
            "cubic" => Curve::Cubic,
            "quart" => Curve::Quart,
            "quint" => Curve::Quint,
            "expo" => Curve::Expo,
            "circ" => Curve::Circ,
            "back" => Curve::Back,
            "elastic" => Curve::Elastic,
            "bounce" => Curve::Bounce,
            _ => Curve::Linear,
        };
        Easing { curve, kind }
    }

    fn apply(self, t: f32) -> f32 {
        let f = |t: f32| ease_in(self.curve, t);
        match self.kind {
            0 => f(t),
            1 => 1.0 - f(1.0 - t),
            _ if t < 0.5 => f(t * 2.0) / 2.0,
            _ => 1.0 - f((1.0 - t) * 2.0) / 2.0,
        }
    }
}

fn ease_in(c: Curve, t: f32) -> f32 {
    use std::f32::consts::PI;
    match c {
        Curve::Linear => t,
        Curve::Sine => 1.0 - (t * PI / 2.0).cos(),
        Curve::Quad => t * t,
        Curve::Cubic => t.powi(3),
        Curve::Quart => t.powi(4),
        Curve::Quint => t.powi(5),
        Curve::Expo if t <= 0.0 => 0.0,
        Curve::Expo => 2f32.powf(10.0 * t - 10.0),
        Curve::Circ => 1.0 - (1.0 - t * t).max(0.0).sqrt(),
        Curve::Back => {
            let s = 1.70158;
            t * t * ((s + 1.0) * t - s)
        }
        Curve::Elastic if t <= 0.0 || t >= 1.0 => t,
        Curve::Elastic => {
            -(2f32.powf(10.0 * t - 10.0)) * ((t * 10.0 - 10.75) * (2.0 * PI / 3.0)).sin()
        }
        Curve::Bounce => 1.0 - bounce_out(1.0 - t),
    }
}

fn bounce_out(t: f32) -> f32 {
    let (n, d) = (7.5625, 2.75);
    if t < 1.0 / d {
        n * t * t
    } else if t < 2.0 / d {
        let t = t - 1.5 / d;
        n * t * t + 0.75
    } else if t < 2.5 / d {
        let t = t - 2.25 / d;
        n * t * t + 0.9375
    } else {
        let t = t - 2.625 / d;
        n * t * t + 0.984375
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = r#"{"format_version": "1.8.0", "animations": {
        "animation.bug.walk": {"loop": true, "animation_length": 2.0, "bones": {
            "leg": {"rotation": {"0.0": [0, 0, 0], "1.0": [90, 0, 0], "2.0": {"vector": [0, 0, 0], "easing": "easeInSine"}},
                    "position": [0, "math.sin(query.anim_time * 90) * 4", 0]}}},
        "idle": {"loop": "hold_on_last_frame", "bones": {
            "head": {"rotation": {"0.0": {"post": [10, 0, 0]}, "0.5": {"pre": [20, 0, 0], "post": [30, 0, 0]}},
                     "scale": 2,
                     "position": {"0": {"post": [0, 0, 0], "lerp_mode": "step"}, "1": [0, 5, 0]}}}}}}"#;

    fn at(t: f32) -> Queries {
        Queries {
            anim_time: t,
            ..Queries::default()
        }
    }

    #[test]
    fn keyframes_lerp_ease_and_step() {
        let all = parse(FILE).unwrap();
        let walk = &all["animation.bug.walk"];
        assert_eq!(walk.looping, Loop::Repeat);
        assert_eq!(walk.local_time(2.5, false), 0.5);
        let leg = |t| walk.bone("leg", &at(t)).unwrap();
        assert_eq!(leg(0.5).rotation, [45.0, 0.0, 0.0]);
        // The segment into an easeInSine key starts slow.
        assert!(leg(1.5).rotation[0] > 45.0);
        assert!((leg(1.0).position[1] - 4.0).abs() < 1e-4);
        let idle = &all["idle"];
        assert_eq!(idle.looping, Loop::Hold);
        assert_eq!(idle.length, 1.0);
        let head = |t| idle.bone("head", &at(t)).unwrap();
        // Between `post` 10 and the next key's `pre` 20; past it, `post` 30.
        assert_eq!(head(0.25).rotation[0], 15.0);
        assert_eq!(head(0.75).rotation[0], 30.0);
        assert_eq!(head(0.0).scale, [2.0; 3]);
        assert_eq!(head(0.9).position, [0.0; 3]);
        assert_eq!(head(1.0).position, [0.0, 5.0, 0.0]);
        assert!(idle.bone("nobody", &at(0.0)).is_none());
    }

    #[test]
    fn easings_end_where_they_start_and_stop() {
        for name in [
            "easeInOutBack",
            "easeOutBounce",
            "easeInElastic",
            "easeInExpo",
            "linear",
        ] {
            let e = Easing::named(name);
            assert!(e.apply(0.0).abs() < 1e-3, "{name}");
            assert!((e.apply(1.0) - 1.0).abs() < 1e-3, "{name}");
        }
        assert!(Easing::named("easeOutQuad").apply(0.5) > 0.5);
    }

    #[test]
    fn catmull_rom_passes_its_points() {
        assert_eq!(catmull_rom(0.0, 1.0, 2.0, 3.0, 0.0), 1.0);
        assert_eq!(catmull_rom(0.0, 1.0, 2.0, 3.0, 1.0), 2.0);
        assert_eq!(catmull_rom(0.0, 1.0, 2.0, 3.0, 0.5), 1.5);
    }
}
