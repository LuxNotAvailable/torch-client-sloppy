//! Converted mods: each `.torchmod` package in `<storage>/mods`
//! (`docs/TORCHMOD_FORMAT.md`, written by `crates/torch-convert`) mounts its
//! assets below the resource packs and hands its blocks to
//! `blocks::modded`. The client only loads packages: it reads no jars and
//! runs no mod code.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::platform::assets::archive::Layer;
use crate::util::pack::Source;

pub(crate) fn dir() -> PathBuf {
    crate::platform::storage::dir().join("mods")
}

/// The package format this client reads.
const FORMAT: u64 = 1;

/// The folders under `assets/<namespace>/` a package may hold.
const KEPT: &[&str] = &[
    "blockstates",
    "models",
    "items",
    "textures",
    "lang",
    "sounds",
    "particles",
    // GeckoLib models and animations (`entities::geckolib`).
    "geo",
    "animations",
];

/// What one package gives the client.
pub(crate) struct Package {
    pub(crate) name: String,
    pub(crate) layer: Layer,
    /// `blocks.json`, when it has one.
    pub(crate) blocks: Option<String>,
    /// `items.json`: its items' uses (`items::modded`).
    pub(crate) items: Option<String>,
    /// `entities.json`: its entity types' sizes (`entities::modded`).
    pub(crate) entities: Option<String>,
    /// `client.json`: what its mods' client code draws (`entities::dumped`).
    pub(crate) client: Option<String>,
    /// `connected.json`: Create-style connected textures.
    pub(crate) connected: Option<String>,
    /// `plugin.wasm`: ported client code (`docs/MOD_API.md`).
    pub(crate) plugin: Option<Vec<u8>>,
    /// `creative_tabs.json`: its mods' creative tabs (`gui::creative`).
    pub(crate) tabs: Option<String>,
    /// `components.json`: its item components' wire shapes.
    pub(crate) components: Option<String>,
    /// `fluids.json`: its fluids' `FluidType`s (`blocks::modded_fluids`).
    pub(crate) fluids: Option<String>,
    /// `data/<ns>/recipe/**` and `data/<ns>/tags/item/**`, as `(key, text)`:
    /// the recipe viewer's (`items::recipe_index`).
    pub(crate) data: Vec<(String, String)>,
}

/// Every readable package in `dir`, in name order.
pub(crate) fn packages(dir: &Path) -> Vec<Package> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("torchmod"))
        })
        .collect();
    files.sort();
    let mut out = Vec::new();
    for file in files {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match package(&file, &name) {
            Ok(package) => {
                crate::log_info!(
                    "mods",
                    "{name}: {} asset files{}",
                    package.layer.len(),
                    if package.blocks.is_some() {
                        ", blocks"
                    } else {
                        ""
                    }
                );
                out.push(package);
            }
            Err(e) => crate::log_warn!("mods", "{name} is not loaded: {e}"),
        }
    }
    out
}

/// Whether `key` (`assets/<namespace>/<folder>/...`) is an asset the
/// package may give: one of its own namespaces, never `minecraft`.
fn kept(key: &str, namespaces: &[String]) -> bool {
    // A namespace's sound definitions sit at its top (`audio`).
    if let Some(ns) = key
        .strip_prefix("assets/")
        .and_then(|k| k.strip_suffix("/sounds.json"))
    {
        return ns != "minecraft" && namespaces.iter().any(|n| n == ns);
    }
    let mut parts = key.splitn(4, '/');
    parts.next() == Some("assets")
        && parts
            .next()
            .is_some_and(|ns| ns != "minecraft" && namespaces.iter().any(|n| n == ns))
        && parts.next().is_some_and(|folder| KEPT.contains(&folder))
        && parts.next().is_some_and(|rest| !rest.is_empty())
}

/// Each loaded package's `game.minecraft`, as `(package, version)`.
static GAMES: std::sync::Mutex<Vec<(String, String)>> = std::sync::Mutex::new(Vec::new());

/// Warns for each package dumped on another game version than the
/// server's `protocol`: its block state order may not match.
pub(crate) fn check_game(protocol: i32) {
    use crate::protocol::version::ProtocolVersion;
    let server = ProtocolVersion::from_protocol(protocol).map_or("?", |v| v.name);
    for (package, game) in GAMES.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        if ProtocolVersion::from_name(game).map(|v| v.protocol) != Some(protocol) {
            crate::log_warn!(
                "mods",
                "{package} was made for Minecraft {game}, the server is {server}: its blocks may not line up"
            );
        }
    }
}

type Shapes = std::sync::Arc<std::collections::HashMap<String, Value>>;

/// Mods' item component wire shapes by component (`components.json`).
static COMPONENTS: std::sync::RwLock<Option<Shapes>> = std::sync::RwLock::new(None);

/// The mounted packages' component shapes, for the item walker
/// (`protocol::v767_items`).
pub(crate) fn component_shapes() -> Shapes {
    COMPONENTS
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
        .unwrap_or_default()
}

/// The packages' `components.json`, as `(package, text)`. A component two
/// packages both name keeps the first.
pub(crate) fn set_component_shapes(packages: &[(String, String)]) {
    let mut out = std::collections::HashMap::new();
    for (package, text) in packages {
        let Ok(Value::Object(shapes)) = serde_json::from_str::<Value>(text) else {
            crate::log_warn!("mods", "{package}: its components.json doesn't read");
            continue;
        };
        for (name, shape) in shapes {
            out.entry(name).or_insert(shape);
        }
    }
    *COMPONENTS.write().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(out));
}

fn package(path: &Path, name: &str) -> Result<Package, String> {
    let source = Source::open(path, "")?;
    let manifest: Value = source
        .read_text("/torchmod.json")
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or("it has no readable torchmod.json")?;
    match manifest["format"].as_u64() {
        Some(FORMAT) => {}
        other => return Err(format!("package format {other:?} isn't {FORMAT}")),
    }
    let namespaces: Vec<String> = manifest["namespaces"]
        .as_array()
        .ok_or("its manifest lists no namespaces")?
        .iter()
        .filter_map(|n| n.as_str().map(str::to_owned))
        .collect();
    let mods: Vec<String> = manifest["mods"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|m| {
            format!(
                "{} {}",
                m["id"].as_str().unwrap_or("?"),
                m["version"].as_str().unwrap_or("?")
            )
        })
        .collect();
    let game = manifest["game"]["minecraft"].as_str().map(str::to_owned);
    crate::log_info!(
        "mods",
        "{name}: {} for Minecraft {}",
        mods.join(", "),
        game.as_deref().unwrap_or("?")
    );
    if let Some(game) = game {
        GAMES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push((name.to_owned(), game));
    }
    let mut bytes = Vec::new();
    let mut ranges = Vec::new();
    let mut data = Vec::new();
    for file in source.files() {
        let key = file.trim_start_matches('/');
        if key.starts_with("data/") && key.ends_with(".json") {
            data.extend(source.read_text(&file).map(|text| (key.to_owned(), text)));
            continue;
        }
        if !kept(key, &namespaces) {
            continue;
        }
        let Some(data) = source.read(&file) else {
            continue;
        };
        ranges.push((key.to_owned(), bytes.len()..bytes.len() + data.len()));
        bytes.extend_from_slice(&data);
    }
    let bytes: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    Ok(Package {
        name: name.to_owned(),
        layer: ranges
            .into_iter()
            .map(|(key, range)| (key, &bytes[range]))
            .collect(),
        blocks: source.read_text("/blocks.json"),
        items: source.read_text("/items.json"),
        entities: source.read_text("/entities.json"),
        client: source.read_text("/client.json"),
        connected: source.read_text("/connected.json"),
        plugin: source.read("/plugin.wasm"),
        tabs: source.read_text("/creative_tabs.json"),
        components: source.read_text("/components.json"),
        fluids: source.read_text("/fluids.json"),
        data,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &[u8] = br#"{"format": 1, "mod": {"id": "gizmos", "version": "1.0"},
        "namespaces": ["gizmos"], "api": 0}"#;

    #[test]
    fn only_a_packages_own_namespaces_mount() {
        let own = ["create".to_owned()];
        assert!(kept("assets/create/blockstates/shaft.json", &own));
        assert!(kept("assets/create/textures/block/belt/belt.png", &own));
        assert!(!kept("assets/other/blockstates/shaft.json", &own));
        assert!(!kept(
            "assets/minecraft/textures/block/stone.png",
            &["minecraft".to_owned()]
        ));
        // Its sounds and their definitions (`audio::load_mod_sounds`).
        assert!(kept("assets/create/sounds/cogs.ogg", &own));
        assert!(kept("assets/create/sounds.json", &own));
        assert!(!kept("assets/other/sounds.json", &own));
        // Its particle definitions (`particle_assets`).
        assert!(kept("assets/create/particles/spark.json", &own));
        assert!(!kept("assets/create/shaders/core/x.json", &own));
        assert!(!kept("assets/create/textures", &own));
        assert!(!kept("torchmod.json", &own));
    }

    #[test]
    fn a_package_mounts_its_assets_and_hands_over_its_blocks() {
        let dir = crate::util::pack::fixture("torchmod-packages");
        crate::util::zip::write_test_archive(
            &dir.join("gizmos-1.0.torchmod"),
            &[
                ("torchmod.json", MANIFEST),
                ("assets/gizmos/blockstates/gizmo.json", b"{}".as_slice()),
                ("assets/minecraft/blockstates/stone.json", b"{}".as_slice()),
                ("blocks.json", br#"{"format": 1}"#.as_slice()),
            ],
        );
        crate::util::zip::write_test_archive(
            &dir.join("old.torchmod"),
            &[(
                "torchmod.json",
                br#"{"format": 99, "namespaces": []}"#.as_slice(),
            )],
        );
        // Jars aren't packages: the client never reads them.
        crate::util::zip::write_test_archive(
            &dir.join("gizmos-1.0.jar"),
            &[("assets/gizmos/blockstates/gizmo.json", b"{}".as_slice())],
        );
        let packages = packages(&dir);
        assert_eq!(packages.len(), 1);
        let keys: Vec<&str> = packages[0].layer.keys().map(String::as_str).collect();
        assert_eq!(keys, ["assets/gizmos/blockstates/gizmo.json"]);
        assert_eq!(packages[0].blocks.as_deref(), Some(r#"{"format": 1}"#));
    }
}
