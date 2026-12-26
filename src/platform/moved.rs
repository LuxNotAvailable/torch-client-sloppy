//! Vanilla textures under their 1.21.1 names, for mods built against that
//! version: most only moved, the sign sheets were also laid out anew.

use std::borrow::Cow;
use std::collections::HashMap;
use std::path::Path;
use std::sync::LazyLock;

use image::{RgbaImage, imageops};

/// `old new` per line; `half`: 1.21.1's sheet is the top half of today's.
static MOVED: LazyLock<HashMap<&str, (&str, bool)>> = LazyLock::new(|| {
    include_str!("moved_textures.txt")
        .lines()
        .filter_map(|line| {
            let mut words = line.split(' ');
            Some((words.next()?, (words.next()?, words.next().is_some())))
        })
        .collect()
});

/// The vanilla texture `path` names: `entity/bat`.
fn name(path: &Path) -> Option<String> {
    let relative = path.strip_prefix(crate::assets_root()).ok()?;
    let relative = relative.to_string_lossy().replace('\\', "/");
    let name = relative.strip_prefix("textures/")?.strip_suffix(".png")?;
    Some(name.to_owned())
}

fn file(name: &str) -> std::path::PathBuf {
    crate::assets_root().join(format!("textures/{name}.png"))
}

/// The bytes of a texture that only changed its name.
pub(super) fn read(path: &Path) -> Option<Cow<'static, [u8]>> {
    match MOVED.get(name(path)?.as_str())? {
        (new, false) => super::assets::read(file(new)),
        _ => None,
    }
}

/// A texture whose layout changed too, back in 1.21.1's.
pub(super) fn redrawn(path: &Path) -> Option<RgbaImage> {
    let name = name(path)?;
    let open = |new: &str| Some(super::assets::open_image(file(new)).ok()?.to_rgba8());
    if let Some((new, true)) = MOVED.get(name.as_str()) {
        let sheet = open(new)?;
        let (w, h) = sheet.dimensions();
        return Some(imageops::crop_imm(&sheet, 0, 0, w, h / 2).to_image());
    }
    let sign = name.strip_prefix("entity/signs/")?;
    match sign.strip_prefix("hanging/") {
        Some(wood) => old_sign(&open(&format!("block/{wood}_hanging_sign"))?, HANGING_SIGN),
        None => old_sign(&open(&format!("block/{sign}_sign"))?, SIGN),
    }
}

/// A face's place on a 32x32 sheet of today's, its size, its place on
/// 1.21.1's 64x32 one, and whether it is mirrored in x and in y.
type Face = ([u32; 2], [u32; 2], [u32; 2], [bool; 2]);

const SAME: [bool; 2] = [false, false];

const SIGN: &[Face] = &[
    ([0, 0], [24, 2], [2, 0], SAME),
    ([0, 28], [24, 2], [26, 0], [false, true]),
    ([24, 16], [2, 12], [0, 2], SAME),
    ([0, 2], [24, 12], [2, 2], SAME),
    ([24, 2], [2, 12], [26, 2], SAME),
    ([0, 16], [24, 12], [28, 2], SAME),
    // The stick; today's sheet has no top for it.
    ([28, 30], [2, 2], [2, 14], SAME),
    ([28, 30], [2, 2], [4, 14], SAME),
    ([30, 16], [2, 14], [0, 16], SAME),
    ([28, 0], [2, 14], [2, 16], SAME),
    ([30, 0], [2, 14], [4, 16], SAME),
    ([28, 16], [2, 14], [6, 16], SAME),
];

const HANGING_SIGN: &[Face] = &[
    ([2, 14], [14, 2], [2, 12], SAME),
    ([2, 26], [14, 2], [16, 12], [false, true]),
    ([0, 16], [2, 10], [0, 14], SAME),
    ([2, 16], [14, 10], [2, 14], SAME),
    ([16, 16], [2, 10], [16, 14], SAME),
    ([18, 16], [14, 10], [18, 14], SAME),
    // The plank.
    ([0, 0], [16, 4], [4, 0], SAME),
    ([0, 9], [16, 4], [20, 0], [true, true]),
    ([16, 7], [4, 2], [0, 4], SAME),
    ([0, 4], [16, 2], [4, 4], SAME),
    ([16, 4], [4, 2], [20, 4], SAME),
    ([0, 7], [16, 2], [24, 4], SAME),
    // The chains.
    ([22, 7], [3, 6], [0, 6], SAME),
    ([28, 7], [3, 6], [6, 6], SAME),
    ([20, 0], [12, 6], [14, 6], SAME),
];

fn old_sign(new: &RgbaImage, faces: &[Face]) -> Option<RgbaImage> {
    // A resource pack's may be larger.
    let scale = new.width() / 32;
    if scale == 0 || new.dimensions() != (32 * scale, 32 * scale) {
        return None;
    }
    let mut old = RgbaImage::new(64 * scale, 32 * scale);
    for (from, size, to, [mirror_x, mirror_y]) in faces {
        let [x, y, w, h] = [from[0], from[1], size[0], size[1]].map(|n| n * scale);
        let mut face = imageops::crop_imm(new, x, y, w, h).to_image();
        if *mirror_x {
            imageops::flip_horizontal_in_place(&mut face);
        }
        if *mirror_y {
            imageops::flip_vertical_in_place(&mut face);
        }
        imageops::replace(
            &mut old,
            &face,
            i64::from(to[0] * scale),
            i64::from(to[1] * scale),
        );
    }
    Some(old)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::assets::{open_image, read};

    #[test]
    fn every_moved_texture_is_where_the_table_says() {
        assert!(MOVED.len() > 150);
        for (old, (new, _)) in MOVED.iter() {
            assert!(!MOVED.contains_key(new), "{old} leads to another old name");
            assert!(read(file(new)).is_some(), "{old} -> {new}");
            assert!(open_image(file(old)).is_ok(), "{old}");
        }
        assert_eq!(read(file("entity/bat")), read(file("entity/bat/bat")));
        assert!(read(file("entity/no_such")).is_none());
        let pig = open_image(file("entity/pig/pig")).unwrap();
        assert_eq!((pig.width(), pig.height()), (64, 32));
    }

    #[test]
    fn signs_go_back_to_their_old_layout() {
        let new = open_image(file("block/spruce_sign")).unwrap().to_rgba8();
        let old = open_image(file("entity/signs/spruce")).unwrap().to_rgba8();
        assert_eq!(old.dimensions(), (64, 32));
        // The board's front, its underside mirrored, the stick's front.
        assert_eq!(old.get_pixel(2, 2), new.get_pixel(0, 2));
        assert_eq!(old.get_pixel(26, 0), new.get_pixel(0, 29));
        assert_eq!(old.get_pixel(3, 29), new.get_pixel(29, 13));
        assert!(open_image(file("entity/signs/hanging/oak")).is_ok());

        let large = imageops::resize(&new, 64, 64, imageops::FilterType::Nearest);
        let large = old_sign(&large, SIGN).unwrap();
        assert_eq!(large.dimensions(), (128, 64));
        assert_eq!(large.get_pixel(5, 5), old.get_pixel(2, 2));
        assert!(old_sign(&RgbaImage::new(64, 32), SIGN).is_none());
    }
}
