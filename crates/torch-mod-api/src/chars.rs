//! A mod's own fixed-width text: a terminal's cells and the font they show.

use serde::{Deserialize, Serialize};

/// Rows of cells, each a character of a font's texture on a colour. Drawn
/// from its first cell's top left, `x` right and `y` down, in the font's
/// pixels.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CharGrid {
    /// The font's file (`mymod:textures/gui/font.png`).
    pub texture: String,
    /// The texture's size.
    pub texture_width: i32,
    pub texture_height: i32,
    /// A cell's size, and its character's in the texture.
    pub width: i32,
    pub height: i32,
    /// Where character 0 is in the texture, how far apart its columns and
    /// rows are, and how many characters a row holds.
    pub first: [i32; 2],
    pub step: [i32; 2],
    pub per_row: i32,
    /// Cells to a row.
    pub columns: i32,
    /// Row by row: a character (0 and 32 are blank), then its colour and
    /// the one behind it, as places in `palette`.
    #[serde(with = "hex")]
    pub cells: Vec<[u8; 3]>,
    /// ARGB; a colour with no alpha isn't drawn.
    pub palette: Vec<u32>,
    /// How far the outer cells' backgrounds reach past them, sideways and
    /// up and down.
    #[serde(default)]
    pub margin: [f32; 2],
}

impl CharGrid {
    /// Whole rows of cells.
    pub fn rows(&self) -> i32 {
        let columns = usize::try_from(self.columns).unwrap_or(0);
        self.cells.len().checked_div(columns).unwrap_or(0) as i32
    }

    fn lines(&self) -> impl Iterator<Item = &[[u8; 3]]> {
        self.cells.chunks_exact(self.columns.max(1) as usize)
    }

    fn colour(&self, at: u8) -> Option<u32> {
        let argb = self.palette.get(usize::from(at)).copied()?;
        (argb >> 24 != 0).then_some(argb)
    }

    /// The backgrounds: `[x, y, width, height]` and ARGB, one for each run
    /// of a colour along a row.
    pub fn backgrounds(&self) -> Vec<([f32; 4], u32)> {
        let rows = self.rows();
        let (width, height) = (self.width as f32, self.height as f32);
        let mut out = Vec::new();
        for (row, line) in self.lines().enumerate() {
            let row = row as i32;
            let above = if row == 0 { self.margin[1] } else { 0.0 };
            let below = if row == rows - 1 { self.margin[1] } else { 0.0 };
            let y = row as f32 * height - above;
            let mut from = 0;
            for run in line.chunk_by(|a, b| a[2] == b[2]) {
                let to = from + run.len();
                let left = if from == 0 { self.margin[0] } else { 0.0 };
                let right = if to == line.len() {
                    self.margin[0]
                } else {
                    0.0
                };
                let x = from as f32 * width - left;
                if let Some(argb) = self.colour(run[0][2]) {
                    let w = to as f32 * width + right - x;
                    out.push(([x, y, w, height + above + below], argb));
                }
                from = to;
            }
        }
        out
    }

    /// The characters that show: `[x, y, u, v]` and ARGB, each `width` by
    /// `height`.
    pub fn characters(&self) -> Vec<([f32; 4], u32)> {
        let per_row = self.per_row.max(1);
        let mut out = Vec::new();
        for (row, line) in self.lines().enumerate() {
            for (column, [c, colour, _]) in line.iter().enumerate() {
                let Some(argb) = self.colour(*colour).filter(|_| !matches!(c, 0 | b' ')) else {
                    continue;
                };
                let c = i32::from(*c);
                let place = [
                    column as f32 * self.width as f32,
                    row as f32 * self.height as f32,
                    self.first[0] as f32 + (c % per_row) as f32 * self.step[0] as f32,
                    self.first[1] as f32 + (c / per_row) as f32 * self.step[1] as f32,
                ];
                out.push((place, argb));
            }
        }
        out
    }
}

/// Cells as one string of hex: as lists of numbers, a large screen costs a
/// plugin more steps than a call has.
mod hex {
    use serde::de::Error;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(cells: &[[u8; 3]], s: S) -> Result<S::Ok, S::Error> {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        let mut out = Vec::with_capacity(cells.len() * 6);
        for b in cells.as_flattened() {
            out.push(DIGITS[usize::from(b >> 4)]);
            out.push(DIGITS[usize::from(b & 15)]);
        }
        s.serialize_str(&String::from_utf8(out).map_err(serde::ser::Error::custom)?)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<[u8; 3]>, D::Error> {
        let s = String::deserialize(d)?;
        let digit = |b: u8| char::from(b).to_digit(16).map(|d| d as u8);
        let bytes: Option<Vec<u8>> = s
            .as_bytes()
            .chunks(2)
            .map(|p| Some(digit(p[0])? << 4 | digit(*p.get(1)?)?))
            .collect();
        let cells = bytes.filter(|b| b.len() % 3 == 0);
        let cells = cells.ok_or_else(|| D::Error::custom("cells aren't six hex digits each"))?;
        Ok(cells.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Hi` and a blank, then a row of blanks on another colour.
    fn grid() -> CharGrid {
        CharGrid {
            texture: "m:textures/font.png".into(),
            texture_width: 256,
            texture_height: 256,
            width: 6,
            height: 9,
            first: [1, 1],
            step: [8, 11],
            per_row: 16,
            columns: 3,
            cells: vec![
                [b'H', 0, 1],
                [b'i', 0, 1],
                [b' ', 0, 2],
                [0, 0, 2],
                [0, 0, 2],
                [0, 0, 2],
            ],
            palette: vec![0xFFFF_FFFF, 0xFFFF_0000, 0xFF00_0000],
            margin: [2.0, 1.0],
        }
    }

    #[test]
    fn backgrounds_run_along_rows_and_out_to_the_margin() {
        assert_eq!(
            grid().backgrounds(),
            [
                ([-2.0, -1.0, 14.0, 10.0], 0xFFFF_0000),
                ([12.0, -1.0, 8.0, 10.0], 0xFF00_0000),
                ([-2.0, 9.0, 22.0, 10.0], 0xFF00_0000),
            ]
        );
    }

    #[test]
    fn characters_are_cut_from_the_font_and_blanks_left_out() {
        // `H` is 72: column 8 of row 4.
        let white = 0xFFFF_FFFF;
        assert_eq!(
            grid().characters(),
            [
                ([0.0, 0.0, 65.0, 45.0], white),
                ([6.0, 0.0, 1.0 + 9.0 * 8.0, 1.0 + 6.0 * 11.0], white),
            ]
        );
    }

    #[test]
    fn cells_travel_as_hex_and_bad_ones_are_refused() {
        let json = serde_json::to_string(&grid()).unwrap();
        assert!(json.contains("\"480001690001200002"));
        assert_eq!(serde_json::from_str::<CharGrid>(&json).unwrap(), grid());
        for bad in ["48000", "4800", "48000g"] {
            let json = json.replace("480001690001200002000002000002000002", bad);
            assert!(serde_json::from_str::<CharGrid>(&json).is_err(), "{bad}");
        }
        // No columns, or colours it hasn't: nothing drawn.
        let mut none = grid();
        none.columns = 0;
        none.palette.clear();
        assert_eq!(none.rows(), 0);
        assert_eq!(none.backgrounds(), []);
        assert_eq!(none.characters(), []);
    }
}
