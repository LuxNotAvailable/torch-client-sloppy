//! GeckoLib entities drawn from their data, no port: a package's
//! `entities.json` maps a type to its Bedrock model, texture and animations
//! (`geo`, `docs/TORCHMOD_FORMAT.md`); `geometry` bakes the model in
//! GeckoLib's space, `animation` and `molang` pose it, `render` draws it in
//! place of the modded entity's placeholder box. A plugin drawing the type
//! (`modapi`) wins.
//!
//! Animations play by name: `idle` standing, `walk`/`move`/`run` moving,
//! `attack` while swinging, `death` dying (`pick`). A bone named `head`
//! follows the look, as GeckoLib's `DefaultedEntityGeoModel` turns it.

pub mod animation;
pub mod armor;
pub mod geometry;
mod item;
pub mod molang;
mod render;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};

use parking_lot::RwLock;
use serde_json::Value;

pub use item::item_quads;
pub use render::plugin;

/// Where a type's model, texture and animations are, as resource
/// locations (`ns:geo/entity/bug.geo.json`).
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub model: String,
    pub texture: String,
    pub animation: Option<String>,
    /// A `head` bone follows the look (the mod's model turns it).
    pub head: bool,
}

impl Source {
    /// A `geo` entry (`entities.json`, `client.json`).
    pub fn from_json(v: &Value) -> Option<Source> {
        let loc = |k: &str| v[k].as_str().filter(|s| safe(s)).map(str::to_owned);
        Some(Source {
            model: loc("model")?,
            texture: loc("texture")?,
            animation: loc("animation"),
            // Unknown without the mod's code: most mobs turn their heads.
            head: v["head"].as_bool().unwrap_or(true),
        })
    }
}

/// What a source is for: `client.json`'s `geo` sections.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Entity,
    Item,
    Armor,
}

const SECTIONS: [(&str, Kind); 3] = [
    ("entities", Kind::Entity),
    ("items", Kind::Item),
    ("armor", Kind::Armor),
];

type Map = HashMap<String, Source>;

/// `entities.json`'s conventional finds, and `client.json`'s exact ones
/// (the mod's own `GeoModel` answers) per kind, which win.
static CONVENTION: RwLock<Option<Map>> = RwLock::new(None);
static EXACT: RwLock<Option<[Map; 3]>> = RwLock::new(None);
/// Bumped when the packages change: drawn rigs and caches start over.
static GENERATION: AtomicU32 = AtomicU32::new(0);

pub fn set_sources(sources: Map) {
    *CONVENTION.write() = Some(sources);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// The packages' `client.json` files' `geo` sections, as `(package, text)`;
/// the first package naming an id keeps it.
pub fn load_client(packages: &[(String, String)]) {
    let mut out: [Map; 3] = Default::default();
    for (_, text) in packages {
        // `entities::dumped` warns about these.
        if text.len() > 64 << 20 {
            continue;
        }
        let Ok(doc) = serde_json::from_str::<Value>(text) else {
            continue;
        };
        for (i, (section, _)) in SECTIONS.iter().enumerate() {
            for (id, v) in doc["geo"][section].as_object().into_iter().flatten() {
                if let Some(s) = Source::from_json(v) {
                    out[i].entry(id.clone()).or_insert(s);
                }
            }
        }
    }
    *EXACT.write() = Some(out);
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// The synced names drop `minecraft:`; packages keep it.
fn find<'a>(map: &'a Map, name: &str) -> Option<&'a Source> {
    map.get(name)
        .or_else(|| map.get(&format!("minecraft:{name}")))
}

fn exact(kind: Kind, name: &str) -> Option<Source> {
    let i = SECTIONS.iter().position(|s| s.1 == kind)?;
    find(&EXACT.read().as_ref()?[i], name).cloned()
}

/// `client.json`'s ids of a kind.
fn exact_ids(kind: Kind) -> Vec<String> {
    let Some(i) = SECTIONS.iter().position(|s| s.1 == kind) else {
        return Vec::new();
    };
    EXACT
        .read()
        .as_ref()
        .map_or_else(Vec::new, |m| m[i].keys().cloned().collect())
}

/// Whether a modded entity type draws from a GeckoLib model.
pub fn draws(name: &str) -> bool {
    source(name).is_some()
}

fn source(name: &str) -> Option<Source> {
    exact(Kind::Entity, name).or_else(|| find(CONVENTION.read().as_ref()?, name).cloned())
}

/// A type whose model didn't load goes back to its placeholder box.
fn forget(name: &str) {
    let gone = |map: &mut Map| {
        map.remove(name);
        map.remove(&format!("minecraft:{name}"));
    };
    if let Some(map) = CONVENTION.write().as_mut() {
        gone(map);
    }
    if let Some(maps) = EXACT.write().as_mut() {
        gone(&mut maps[0]);
    }
}

/// An item's or armour piece's model: `client.json`'s, else GeckoLib's
/// `DefaultedItemGeoModel` / `DefaultedGeoArmor` names when the files exist
/// (`geo/item/<path>.geo.json`, `textures/item/<path>.png`, ...).
pub fn item_source(kind: Kind, item: &str) -> Option<Source> {
    if let Some(s) = exact(kind, item) {
        return Some(s);
    }
    let (ns, path) = item.split_once(':')?;
    let (folder, textures): (&str, &[&str]) = match kind {
        Kind::Item => ("item", &["item"]),
        // Mods keep 1.20's `models/armor` folder too.
        Kind::Armor => ("armor", &["armor", "models/armor"]),
        Kind::Entity => return None,
    };
    let exists =
        |loc: &String| path_of(loc).is_some_and(|p| crate::platform::assets::read(p).is_some());
    let model = Some(format!("{ns}:geo/{folder}/{path}.geo.json")).filter(exists)?;
    let texture = textures
        .iter()
        .map(|t| format!("{ns}:textures/{t}/{path}.png"))
        .find(exists)?;
    let animation = Some(format!("{ns}:animations/{folder}/{path}.animation.json")).filter(exists);
    Some(Source {
        model,
        texture,
        animation,
        head: false,
    })
}

/// A package-given location stays inside the assets: no `..`, no odd bytes.
fn safe(loc: &str) -> bool {
    let Some((ns, path)) = loc.split_once(':') else {
        return false;
    };
    let ok = |s: &str, extra: &str| {
        !s.is_empty()
            && s.chars().all(|c| {
                c.is_ascii_lowercase()
                    || c.is_ascii_digit()
                    || "_-.".contains(c)
                    || extra.contains(c)
            })
    };
    ok(ns, "")
        && ok(path, "/")
        && !path
            .split('/')
            .any(|p| p.is_empty() || p == "." || p == "..")
}

/// A location's file path in the mounted assets.
fn path_of(loc: &str) -> Option<std::path::PathBuf> {
    let (ns, path) = loc.split_once(':').filter(|_| safe(loc))?;
    Some(crate::assets_root().parent()?.join(ns).join(path))
}

fn read_text(loc: &str) -> Result<String, String> {
    let path = path_of(loc).ok_or_else(|| format!("{loc} isn't a location"))?;
    crate::platform::assets::read_to_string(&path)
        .map(|t| t.into_owned())
        .ok_or_else(|| format!("{loc} is not in the packages"))
}

/// Which animation plays for each state, by name: per word in order, a
/// last segment equal to it (`animation.bug.walk`), else one containing it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picks {
    pub idle: Option<String>,
    pub walk: Option<String>,
    pub attack: Option<String>,
    pub death: Option<String>,
}

pub fn pick<'a>(names: impl IntoIterator<Item = &'a String>) -> Picks {
    let mut names: Vec<&String> = names.into_iter().collect();
    names.sort();
    let find = |words: &[&str]| {
        let last = |n: &str| {
            n.rsplit(['.', ':', '/'])
                .next()
                .unwrap_or(n)
                .to_ascii_lowercase()
        };
        words
            .iter()
            .find_map(|w| {
                let exact = names.iter().find(|n| last(n) == *w);
                exact.or_else(|| names.iter().find(|n| last(n).contains(w)))
            })
            .map(|n| (*n).clone())
    };
    Picks {
        idle: find(&["idle"]),
        walk: find(&["walk", "move", "run", "fly", "swim"]),
        attack: find(&["attack", "melee", "bite", "swing"]),
        death: find(&["death", "die", "dead"]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locations_stay_inside_the_assets() {
        assert!(safe("bug:geo/entity/bug.geo.json"));
        assert!(!safe("bug:geo/../../../secrets"));
        assert!(!safe("bug:/abs"));
        assert!(!safe("Bug:geo/x"));
        assert!(!safe("nocolon"));
        assert!(!safe("bug:a\\b"));
        let json = serde_json::json!({"model": "bug:geo/entity/bug.geo.json", "texture": "bug:textures/entity/bug.png"});
        let s = Source::from_json(&json).unwrap();
        assert_eq!(s.animation, None);
        assert!(
            Source::from_json(&serde_json::json!({"model": "bug:../x", "texture": "bug:t.png"}))
                .is_none()
        );
    }

    #[test]
    fn animations_pick_by_name() {
        let names: Vec<String> = [
            "animation.bug.idle",
            "animation.bug.walking",
            "animation.bug.run",
            "animation.bug.attack_bite",
            "animation.bug.death",
            "misc.idle_sit",
        ]
        .map(String::from)
        .into();
        let p = pick(&names);
        assert_eq!(p.idle.as_deref(), Some("animation.bug.idle"));
        // `walking` holds `walk`, the first word: it beats an exact `run`.
        assert_eq!(p.walk.as_deref(), Some("animation.bug.walking"));
        assert_eq!(p.attack.as_deref(), Some("animation.bug.attack_bite"));
        assert_eq!(p.death.as_deref(), Some("animation.bug.death"));
        assert_eq!(pick(&[]), Picks::default());
    }

    #[test]
    fn sources_answer_with_or_without_minecraft() {
        let s = Source {
            model: "m:geo/a.geo.json".into(),
            texture: "m:textures/a.png".into(),
            animation: None,
            head: true,
        };
        let map = HashMap::from([("minecraft:thing".to_owned(), s.clone())]);
        assert_eq!(find(&map, "thing"), Some(&s));
        assert_eq!(find(&map, "minecraft:thing"), Some(&s));
        assert!(find(&map, "other").is_none());
    }

    /// Every model and animation in the test pack's GeckoLib jars parses
    /// and poses (`tools/moddump/Mods`, not in the repo).
    #[test]
    #[ignore = "reads mod jars from tools/moddump/Mods"]
    fn the_pack_s_geckolib_files_parse() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tools/moddump/Mods");
        let (mut models, mut anims) = (0, 0);
        for jar in std::fs::read_dir(&dir).unwrap().flatten() {
            if jar.path().extension().is_none_or(|x| x != "jar") {
                continue;
            }
            let bytes = std::fs::read(jar.path()).unwrap();
            let Ok(entries) = crate::util::zip::entries(&bytes) else {
                continue;
            };
            for e in &entries {
                let text =
                    || String::from_utf8(crate::util::zip::read(&bytes, e).unwrap()).unwrap();
                if e.name.ends_with(".geo.json") {
                    let m =
                        geometry::parse(&text()).unwrap_or_else(|err| panic!("{}: {err}", e.name));
                    assert!(m.bones.iter().any(|b| !b.quads.is_empty()), "{}", e.name);
                    let rest =
                        m.matrices(|_| (animation::BonePose::default(), bevy::math::Vec3::ZERO));
                    assert!(rest.iter().all(|a| a.is_finite()), "{}", e.name);
                    models += 1;
                } else if e.name.contains("/animations/") && e.name.ends_with(".json") {
                    let all =
                        animation::parse(&text()).unwrap_or_else(|err| panic!("{}: {err}", e.name));
                    for (name, a) in &all {
                        for t in [0.0, a.length / 2.0, a.length] {
                            let q = molang::Queries {
                                anim_time: t,
                                ..Default::default()
                            };
                            for bone in a.bones.keys() {
                                let p = a.bone(bone, &q).unwrap();
                                let all = p.rotation.iter().chain(&p.position).chain(&p.scale);
                                assert!(
                                    all.into_iter().all(|v| v.is_finite()),
                                    "{}: {name}",
                                    e.name
                                );
                            }
                        }
                    }
                    anims += all.len();
                }
            }
        }
        println!("{models} models, {anims} animations");
        assert!(models > 0 && anims > 0);
    }

    /// A converted package's `client.json` `geo` items and armour all load
    /// (`TORCH_GEO_PACKAGE`: a `.torchmod`, kept out of the repo).
    #[test]
    #[ignore = "reads the package TORCH_GEO_PACKAGE names"]
    fn a_package_s_geo_items_and_armour_load() {
        let path = std::env::var("TORCH_GEO_PACKAGE").expect("TORCH_GEO_PACKAGE");
        let bytes = std::fs::read(path).unwrap();
        let entries = crate::util::zip::entries(&bytes).unwrap();
        let file = |loc: &str| {
            let (ns, p) = loc.split_once(':').unwrap();
            let name = format!("assets/{ns}/{p}");
            let e = entries.iter().find(|e| e.name == name)?;
            Some(String::from_utf8_lossy(&crate::util::zip::read(&bytes, e).unwrap()).into_owned())
        };
        let doc: Value = serde_json::from_str(&file_root(&bytes, &entries)).unwrap();
        let (mut items, mut pieces) = (0, 0);
        for (id, v) in doc["geo"]["items"].as_object().into_iter().flatten() {
            let s = Source::from_json(v).unwrap();
            let model = geometry::parse(&file(&s.model).unwrap()).unwrap();
            assert!(model.bones.iter().any(|b| !b.quads.is_empty()), "{id}");
            assert!(
                entries
                    .iter()
                    .any(|e| e.name.ends_with(s.texture.split_once(':').unwrap().1)),
                "{id}"
            );
            items += 1;
        }
        for (id, v) in doc["geo"]["armor"].as_object().into_iter().flatten() {
            let s = Source::from_json(v).unwrap();
            let text = file(&s.model).unwrap();
            let parts = (0..4)
                .map(|slot| armor::slot_parts_for_test(&text, slot, id).len())
                .sum::<usize>();
            assert!(parts > 0, "{id}");
            pieces += 1;
        }
        println!("{items} items, {pieces} armour pieces");
    }

    fn file_root(bytes: &[u8], entries: &[crate::util::zip::Entry]) -> String {
        let e = entries.iter().find(|e| e.name == "client.json").unwrap();
        String::from_utf8(crate::util::zip::read(bytes, e).unwrap()).unwrap()
    }
}
