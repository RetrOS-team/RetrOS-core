//! Named palettes.
//!
//! A display profile may pin the whole screen to a fixed set of colors (plans.md §4.4).
//! Quantization happens once per frame on the composited framebuffer, so apps keep
//! drawing in full color and simply *look* like they are running on period hardware.

use super::rgb;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Palette {
    /// No quantization.
    TrueColor,
    Named { name: String, colors: Vec<u32> },
}

impl Palette {
    /// Resolve a palette name from a profile manifest. `"true-color"` disables
    /// quantization; an unknown name is a caller-visible `None` rather than a panic.
    pub fn by_name(name: &str) -> Option<Self> {
        if name == "true-color" {
            return Some(Self::TrueColor);
        }
        let colors: &[u32] = match name {
            "ega-16" => &EGA_16,
            "cga-4" => &CGA_4,
            "c64-16" => &C64_16,
            "gameboy-4" => &GAMEBOY_4,
            "grayscale-4" => &GRAYSCALE_4,
            "monochrome-amber" => &MONO_AMBER,
            "monochrome-green" => &MONO_GREEN,
            _ => return None,
        };
        Some(Self::Named { name: name.to_owned(), colors: colors.to_vec() })
    }

    pub fn names() -> &'static [&'static str] {
        &[
            "true-color",
            "ega-16",
            "cga-4",
            "c64-16",
            "gameboy-4",
            "grayscale-4",
            "monochrome-amber",
            "monochrome-green",
        ]
    }

    pub fn is_true_color(&self) -> bool {
        matches!(self, Self::TrueColor)
    }

    /// Snap one color to the nearest palette entry, by squared distance in RGB.
    pub fn quantize(&self, color: u32) -> u32 {
        let Self::Named { colors, .. } = self else { return color };
        let (r, g, b) = (
            ((color >> 16) & 0xFF) as i32,
            ((color >> 8) & 0xFF) as i32,
            (color & 0xFF) as i32,
        );
        let mut best = color;
        let mut best_dist = i32::MAX;
        for &c in colors {
            let dr = r - ((c >> 16) & 0xFF) as i32;
            let dg = g - ((c >> 8) & 0xFF) as i32;
            let db = b - (c & 0xFF) as i32;
            let dist = dr * dr + dg * dg + db * db;
            if dist < best_dist {
                best_dist = dist;
                best = c;
            }
        }
        (color & 0xFF00_0000) | (best & 0x00FF_FFFF)
    }

    /// Quantize a whole framebuffer in place.
    pub fn apply(&self, pixels: &mut [u32]) {
        if self.is_true_color() {
            return;
        }
        // Palettes are tiny and frames repeat colors heavily, so a one-entry memo saves
        // most of the per-pixel search on flat areas like wallpaper and window fills.
        let mut last_in = 0u32;
        let mut last_out = self.quantize(0);
        for px in pixels.iter_mut() {
            if *px != last_in {
                last_in = *px;
                last_out = self.quantize(*px);
            }
            *px = last_out;
        }
    }
}

/// The classic 16-color EGA/VGA text palette.
const EGA_16: [u32; 16] = [
    rgb(0x00, 0x00, 0x00),
    rgb(0x00, 0x00, 0xAA),
    rgb(0x00, 0xAA, 0x00),
    rgb(0x00, 0xAA, 0xAA),
    rgb(0xAA, 0x00, 0x00),
    rgb(0xAA, 0x00, 0xAA),
    rgb(0xAA, 0x55, 0x00),
    rgb(0xAA, 0xAA, 0xAA),
    rgb(0x55, 0x55, 0x55),
    rgb(0x55, 0x55, 0xFF),
    rgb(0x55, 0xFF, 0x55),
    rgb(0x55, 0xFF, 0xFF),
    rgb(0xFF, 0x55, 0x55),
    rgb(0xFF, 0x55, 0xFF),
    rgb(0xFF, 0xFF, 0x55),
    rgb(0xFF, 0xFF, 0xFF),
];

const CGA_4: [u32; 4] = [
    rgb(0x00, 0x00, 0x00),
    rgb(0x55, 0xFF, 0xFF),
    rgb(0xFF, 0x55, 0xFF),
    rgb(0xFF, 0xFF, 0xFF),
];

const C64_16: [u32; 16] = [
    rgb(0x00, 0x00, 0x00),
    rgb(0xFF, 0xFF, 0xFF),
    rgb(0x88, 0x39, 0x32),
    rgb(0x67, 0xB6, 0xBD),
    rgb(0x8B, 0x3F, 0x96),
    rgb(0x55, 0xA0, 0x49),
    rgb(0x40, 0x31, 0x8D),
    rgb(0xBF, 0xCE, 0x72),
    rgb(0x8B, 0x54, 0x29),
    rgb(0x57, 0x42, 0x00),
    rgb(0xB8, 0x69, 0x62),
    rgb(0x50, 0x50, 0x50),
    rgb(0x78, 0x78, 0x78),
    rgb(0x94, 0xE0, 0x89),
    rgb(0x78, 0x69, 0xC4),
    rgb(0x9F, 0x9F, 0x9F),
];

const GAMEBOY_4: [u32; 4] = [
    rgb(0x0F, 0x38, 0x0F),
    rgb(0x30, 0x62, 0x30),
    rgb(0x8B, 0xAC, 0x0F),
    rgb(0x9B, 0xBC, 0x0F),
];

const GRAYSCALE_4: [u32; 4] = [
    rgb(0x00, 0x00, 0x00),
    rgb(0x55, 0x55, 0x55),
    rgb(0xAA, 0xAA, 0xAA),
    rgb(0xFF, 0xFF, 0xFF),
];

const MONO_AMBER: [u32; 4] = [
    rgb(0x1A, 0x0F, 0x00),
    rgb(0x66, 0x3D, 0x00),
    rgb(0xCC, 0x7A, 0x00),
    rgb(0xFF, 0xB0, 0x33),
];

const MONO_GREEN: [u32; 4] = [
    rgb(0x00, 0x1A, 0x00),
    rgb(0x00, 0x55, 0x11),
    rgb(0x22, 0xAA, 0x33),
    rgb(0x66, 0xFF, 0x77),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn true_color_is_identity() {
        let p = Palette::by_name("true-color").unwrap();
        assert_eq!(p.quantize(0xFF12_3456), 0xFF12_3456);
    }

    #[test]
    fn quantize_snaps_to_nearest_entry() {
        let p = Palette::by_name("ega-16").unwrap();
        // Near-black should land on black, near-white on white.
        assert_eq!(p.quantize(rgb(0x05, 0x02, 0x03)) & 0xFFFFFF, 0x000000);
        assert_eq!(p.quantize(rgb(0xF8, 0xF9, 0xFA)) & 0xFFFFFF, 0xFFFFFF);
    }

    #[test]
    fn quantize_preserves_alpha() {
        let p = Palette::by_name("cga-4").unwrap();
        assert_eq!(p.quantize(0x80FF_FFFF) >> 24, 0x80);
    }

    #[test]
    fn unknown_palette_is_rejected() {
        assert!(Palette::by_name("definitely-not-a-palette").is_none());
    }

    #[test]
    fn apply_memo_matches_per_pixel_quantize() {
        let p = Palette::by_name("c64-16").unwrap();
        let src = [0xFF10_2030u32, 0xFF10_2030, 0xFFAA_BBCC, 0xFF10_2030];
        let mut buf = src;
        p.apply(&mut buf);
        for (i, px) in buf.iter().enumerate() {
            assert_eq!(*px, p.quantize(src[i]));
        }
    }
}
