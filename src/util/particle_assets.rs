use std::collections::HashMap;
use std::sync::OnceLock;

pub(crate) const PARTICLE_TILE_PX: u32 = 32;

const PARTICLE_ATLAS_COLS: u32 = 16;

pub(crate) struct ParticleAtlasData {
    pub image: bevy::image::Image,
    pub rows: u32,
    pub sheets: HashMap<String, Vec<u32>>,
}

pub(crate) fn tile_uv(tile: u32, rows: u32) -> [f32; 4] {
    let cols = PARTICLE_ATLAS_COLS as f32;
    let rows = rows.max(1) as f32;
    let col = (tile % PARTICLE_ATLAS_COLS) as f32;
    let row = (tile / PARTICLE_ATLAS_COLS) as f32;
    [
        col / cols,
        row / rows,
        (col + 1.0) / cols,
        (row + 1.0) / rows,
    ]
}

/// Each particle type's sprite names: vanilla's bare (`flame`), mods'
/// namespaced (`create:steam_jet`), as are mods' own sprites.
fn particle_sprites() -> &'static HashMap<String, Vec<String>> {
    static SPRITES: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();
    SPRITES.get_or_init(|| {
        let mut out = HashMap::new();
        sheets_in(&crate::assets_root().join("particles"), "", &mut out);
        if let Some(root) = crate::assets_root().parent() {
            for ns in crate::platform::assets::namespaces() {
                sheets_in(
                    &root.join(&ns).join("particles"),
                    &format!("{ns}:"),
                    &mut out,
                );
            }
        }
        crate::log_info!("particles", "{} particle sprite sheets loaded", out.len());
        out
    })
}

fn sheets_in(dir: &std::path::Path, prefix: &str, out: &mut HashMap<String, Vec<String>>) {
    for path in crate::platform::assets::read_dir(dir) {
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(sprites) =
            crate::platform::assets::read_to_string(&path).and_then(|text| sheet_sprites(&text))
        else {
            continue;
        };
        out.insert(format!("{prefix}{id}"), sprites);
    }
}

/// A particle definition's sprites; `None` for one with none (`{}`), which
/// its mod draws itself.
fn sheet_sprites(text: &str) -> Option<Vec<String>> {
    let json = serde_json::from_str::<serde_json::Value>(text).ok()?;
    let sprites: Vec<String> = json
        .get("textures")?
        .as_array()?
        .iter()
        .filter_map(crate::util::datapack::bare_id)
        .map(str::to_owned)
        .collect();
    (!sprites.is_empty()).then_some(sprites)
}

pub(crate) fn build_atlas() -> ParticleAtlasData {
    let dir = crate::assets_root().join("textures/particle");
    let mut entries: Vec<(String, image::RgbaImage)> = Vec::new();
    for path in crate::platform::assets::read_dir(&dir) {
        if path.extension().is_none_or(|ext| ext != "png") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()).map(str::to_owned) else {
            continue;
        };
        let Some(bytes) = crate::platform::assets::read(&path) else {
            continue;
        };
        let Ok(decoded) = image::load_from_memory(&bytes) else {
            continue;
        };
        entries.push((stem, fit_tile(decoded.to_rgba8())));
    }
    // Mods' sprites, read where their definitions name them (subfolders too).
    if let Some(root) = crate::assets_root().parent() {
        let mut named: Vec<&str> = particle_sprites()
            .values()
            .flatten()
            .map(String::as_str)
            .filter(|s| s.contains(':'))
            .collect();
        named.sort_unstable();
        named.dedup();
        for sprite in named {
            let Some((ns, path)) = sprite.split_once(':').filter(|(_, p)| !p.contains("..")) else {
                continue;
            };
            let file = root.join(ns).join(format!("textures/particle/{path}.png"));
            let Some(bytes) = crate::platform::assets::read(&file) else {
                continue;
            };
            if let Ok(decoded) = image::load_from_memory(&bytes) {
                entries.push((sprite.to_owned(), fit_tile(decoded.to_rgba8())));
            }
        }
    }
    entries.sort_by(|a, b| a.0.cmp(&b.0));

    let rows = (entries.len() as u32).max(1).div_ceil(PARTICLE_ATLAS_COLS);
    let atlas_w = PARTICLE_ATLAS_COLS * PARTICLE_TILE_PX;
    let atlas_h = rows * PARTICLE_TILE_PX;
    let mut data = vec![0u8; (atlas_w * atlas_h * 4) as usize];
    let mut tiles: HashMap<&str, u32> = HashMap::with_capacity(entries.len());
    for (index, (stem, rgba)) in entries.iter().enumerate() {
        let tile = index as u32;
        blit(&mut data, tile, atlas_w, rgba);
        tiles.insert(stem.as_str(), tile);
    }

    let mut sheets: HashMap<String, Vec<u32>> = HashMap::new();
    for (particle_type, sprites) in particle_sprites() {
        let resolved: Vec<u32> = sprites
            .iter()
            .filter_map(|sprite| tiles.get(sprite.as_str()).copied())
            .collect();
        if !resolved.is_empty() {
            sheets.insert(particle_type.clone(), resolved);
        }
    }
    crate::log_info!(
        "particles",
        "particle atlas {atlas_w}x{atlas_h}, {} sprites, {} sheets",
        entries.len(),
        sheets.len()
    );

    ParticleAtlasData {
        image: crate::scene::rgba_image(
            atlas_w,
            atlas_h,
            data,
            bevy::asset::RenderAssetUsages::RENDER_WORLD,
        ),
        rows,
        sheets,
    }
}

fn fit_tile(src: image::RgbaImage) -> image::RgbaImage {
    let (w, h) = (src.width().max(1), src.height().max(1));
    let (w, h) = if h > w && h % w == 0 { (w, w) } else { (w, h) };
    let size = PARTICLE_TILE_PX;
    let mut out = image::RgbaImage::new(size, size);
    for y in 0..size {
        let sy = (y * h / size).min(h - 1);
        for x in 0..size {
            let sx = (x * w / size).min(w - 1);
            out.put_pixel(x, y, *src.get_pixel(sx, sy));
        }
    }
    out
}

fn blit(atlas: &mut [u8], tile: u32, atlas_w: u32, rgba: &image::RgbaImage) {
    let ox = (tile % PARTICLE_ATLAS_COLS) * PARTICLE_TILE_PX;
    let oy = (tile / PARTICLE_ATLAS_COLS) * PARTICLE_TILE_PX;
    for py in 0..PARTICLE_TILE_PX {
        for px in 0..PARTICLE_TILE_PX {
            let p = rgba.get_pixel(px, py);
            let dst = (((oy + py) * atlas_w + (ox + px)) * 4) as usize;
            atlas[dst..dst + 4].copy_from_slice(&p.0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mod_s_particle_definition_keeps_its_namespaced_sprites() {
        let text = r#"{"textures": ["create:steam_jet_0", "minecraft:generic_1", "spark"]}"#;
        assert_eq!(
            sheet_sprites(text),
            Some(vec![
                "create:steam_jet_0".to_owned(),
                "generic_1".to_owned(),
                "spark".to_owned()
            ])
        );
        assert_eq!(sheet_sprites("{}"), None);
        assert_eq!(sheet_sprites(r#"{"textures": []}"#), None);
    }
}
