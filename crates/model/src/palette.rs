//! The Color Palette's swatches.
//!
//! The swatches come from a formula, not from a list of picked colours: 23 hues spaced evenly round the
//! colour wheel, starting at blue (240°) and going through purple, magenta, red, orange, yellow, green and
//! cyan, each in three brightness rows. Column `c`, row `r` is the HSV colour
//!
//! - hue `(240° + c · 360° / 23) mod 360°`,
//! - saturation 0.95,
//! - value 0.95 in row 0 (the top, brightest row), 0.58 in row 1 and 0.34 in row 2,
//!
//! with each channel rounded to the nearest of 0..=255. A swatch's palette index counts row by row:
//! `r * PALETTE_COLUMNS + c`.

/// Hue columns in the palette.
pub const PALETTE_COLUMNS: usize = 23;
/// Brightness rows in the palette.
pub const PALETTE_ROWS: usize = 3;
/// Swatches in the palette.
pub const PALETTE_LEN: usize = PALETTE_COLUMNS * PALETTE_ROWS;

/// The hue of column 0, in degrees.
const FIRST_HUE: f64 = 240.0;
/// HSV saturation of every swatch.
const SATURATION: f64 = 0.95;
/// HSV value of each row, top to bottom.
const ROW_VALUES: [f64; PALETTE_ROWS] = [0.95, 0.58, 0.34];

/// The swatch in `row` and `column`, or `None` outside the palette.
#[must_use]
pub fn palette_color(row: usize, column: usize) -> Option<[u8; 3]> {
    let value = *ROW_VALUES.get(row)?;
    if column >= PALETTE_COLUMNS {
        return None;
    }
    let hue = (FIRST_HUE + column as f64 * 360.0 / PALETTE_COLUMNS as f64) % 360.0;
    Some(hsv_to_rgb(hue, SATURATION, value))
}

/// The swatch at palette `index`, counted row by row, or `None` past the last swatch.
#[must_use]
pub fn palette_index_color(index: usize) -> Option<[u8; 3]> {
    palette_color(index / PALETTE_COLUMNS, index % PALETTE_COLUMNS)
}

fn hsv_to_rgb(hue: f64, saturation: f64, value: f64) -> [u8; 3] {
    let chroma = value * saturation;
    let sector = hue / 60.0;
    let x = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let (r, g, b) = match sector as u32 {
        0 => (chroma, x, 0.0),
        1 => (x, chroma, 0.0),
        2 => (0.0, chroma, x),
        3 => (0.0, x, chroma),
        4 => (x, 0.0, chroma),
        _ => (chroma, 0.0, x),
    };
    let m = value - chroma;
    let channel = |c: f64| ((c + m) * 255.0).round().clamp(0.0, 255.0) as u8;
    [channel(r), channel(g), channel(b)]
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hue in degrees and HSV value of an 8-bit colour.
    fn hue_and_value(c: [u8; 3]) -> (f64, f64) {
        let [r, g, b] = c.map(|x| f64::from(x) / 255.0);
        let max = r.max(g).max(b);
        let d = max - r.min(g).min(b);
        let hue = if max == r {
            60.0 * ((g - b) / d).rem_euclid(6.0)
        } else if max == g {
            60.0 * ((b - r) / d + 2.0)
        } else {
            60.0 * ((r - g) / d + 4.0)
        };
        (hue, max)
    }

    fn hue_gap(a: f64, b: f64) -> f64 {
        let d = (a - b).abs() % 360.0;
        d.min(360.0 - d)
    }

    #[test]
    fn rows_share_hues_and_darken_downwards_across_distinct_hues() {
        // Rounding to 8 bits moves a hue by well under a degree; the columns are over 15° apart.
        let near = 2.0;
        for column in 0..PALETTE_COLUMNS {
            let swatches: Vec<(f64, f64)> = (0..PALETTE_ROWS).map(|row| hue_and_value(palette_color(row, column).unwrap_or_default())).collect();
            for pair in swatches.windows(2) {
                assert!(hue_gap(pair[0].0, pair[1].0) < near, "column {column} keeps its hue down the rows: {swatches:?}");
                assert!(pair[1].1 < pair[0].1, "column {column} darkens down the rows: {swatches:?}");
            }
        }
        let hues: Vec<f64> = (0..PALETTE_COLUMNS).map(|c| hue_and_value(palette_color(0, c).unwrap_or_default()).0).collect();
        for (i, a) in hues.iter().enumerate() {
            for b in &hues[i + 1..] {
                assert!(hue_gap(*a, *b) > near * 4.0, "the {PALETTE_COLUMNS} columns are distinct hues: {hues:?}");
            }
        }
        // The approved formula starts the grid at blue.
        let half_column = 360.0 / PALETTE_COLUMNS as f64 / 2.0;
        assert!(hue_gap(hues[0], 240.0) < half_column, "column 0 is blue: hue {:.1}", hues[0]);
        assert_eq!(palette_index_color(PALETTE_COLUMNS + 2), palette_color(1, 2), "indices count row by row");
        assert_eq!(palette_index_color(PALETTE_LEN), None, "no swatch past the last");
    }
}
