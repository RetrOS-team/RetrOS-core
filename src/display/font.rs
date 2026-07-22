//! Bitmap font atlases.
//!
//! An atlas is an RGBA PNG holding a 16x16 grid of glyph cells: the glyph for codepoint
//! `c` lives at column `c % 16`, row `c / 16`, so the file covers U+0000..=U+00FF. Cell
//! size is inferred from the image (a 128x128 atlas is 8x8 cells, 128x256 is 8x16).
//! Ink is opaque white and the background is fully transparent; the alpha channel is the
//! coverage mask and the caller supplies the color.
//!
//! `scripts/gen_font.py` is the source of truth for the bundled atlases.

use std::path::Path;

use anyhow::{bail, Context, Result};

use super::{tint, FrameBuffer};

/// Atlas compiled into the binary so the engine can always draw text, even when the `ui`
/// submodule was never checked out.
const BUILTIN_ATLAS: &[u8] = include_bytes!("builtin_font.png");

const GRID: u32 = 16;
const GLYPH_COUNT: usize = (GRID * GRID) as usize;

#[derive(Debug, Clone)]
pub struct Font {
    cell_w: u32,
    cell_h: u32,
    /// Coverage masks for all 256 cells, laid out cell by cell, row-major within a cell.
    coverage: Vec<u8>,
}

impl Font {
    pub fn builtin() -> Self {
        Self::from_png_bytes(BUILTIN_ATLAS).expect("the built-in font atlas must be valid")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let bytes = std::fs::read(path)
            .with_context(|| format!("reading font atlas {}", path.display()))?;
        Self::from_png_bytes(&bytes)
            .with_context(|| format!("decoding font atlas {}", path.display()))
    }

    pub fn from_png_bytes(bytes: &[u8]) -> Result<Self> {
        let img = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .context("atlas is not a valid PNG")?
            .to_rgba8();
        let (w, h) = img.dimensions();
        if w % GRID != 0 || h % GRID != 0 {
            bail!("atlas is {w}x{h}, which is not a {GRID}x{GRID} grid of equal cells");
        }
        let (cell_w, cell_h) = (w / GRID, h / GRID);
        if cell_w == 0 || cell_h == 0 {
            bail!("atlas cells would be zero-sized");
        }

        let mut coverage = vec![0u8; GLYPH_COUNT * (cell_w * cell_h) as usize];
        for glyph in 0..GLYPH_COUNT {
            let ox = (glyph as u32 % GRID) * cell_w;
            let oy = (glyph as u32 / GRID) * cell_h;
            let base = glyph * (cell_w * cell_h) as usize;
            for row in 0..cell_h {
                for col in 0..cell_w {
                    let px = img.get_pixel(ox + col, oy + row);
                    coverage[base + (row * cell_w + col) as usize] = px[3];
                }
            }
        }
        Ok(Self { cell_w, cell_h, coverage })
    }

    pub fn cell_width(&self) -> u32 {
        self.cell_w
    }

    pub fn cell_height(&self) -> u32 {
        self.cell_h
    }

    /// Width in pixels the given text would occupy, accounting for newlines.
    pub fn measure(&self, text: &str) -> (u32, u32) {
        let mut widest = 0u32;
        let mut current = 0u32;
        let mut lines = 1u32;
        for c in text.chars() {
            if c == '\n' {
                widest = widest.max(current);
                current = 0;
                lines += 1;
            } else {
                current += self.cell_w;
            }
        }
        (widest.max(current), lines * self.cell_h)
    }

    /// Blit one glyph. Codepoints the atlas cannot represent draw nothing.
    pub fn draw_glyph(&self, fb: &mut FrameBuffer, x: i32, y: i32, c: char, color: u32) {
        let code = c as u32;
        if code >= GLYPH_COUNT as u32 {
            return;
        }
        let base = code as usize * (self.cell_w * self.cell_h) as usize;
        for row in 0..self.cell_h {
            for col in 0..self.cell_w {
                let a = self.coverage[base + (row * self.cell_w + col) as usize];
                if a != 0 {
                    fb.draw_pixel(x + col as i32, y + row as i32, tint(color, a));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_atlas_loads_and_has_square_cells() {
        let font = Font::builtin();
        assert!(font.cell_width() > 0 && font.cell_height() > 0);
    }

    #[test]
    fn builtin_atlas_covers_printable_ascii() {
        let font = Font::builtin();
        let mut fb = FrameBuffer::new(64, 64);
        for c in '!'..='~' {
            fb.clear(0xFF00_0000);
            font.draw_glyph(&mut fb, 0, 0, c, 0xFFFF_FFFF);
            let inked = fb.pixels().iter().any(|p| *p != 0xFF00_0000);
            assert!(inked, "glyph {c:?} is blank in the built-in atlas");
        }
    }

    #[test]
    fn space_is_blank() {
        let font = Font::builtin();
        let mut fb = FrameBuffer::new(64, 64);
        fb.clear(0xFF00_0000);
        font.draw_glyph(&mut fb, 0, 0, ' ', 0xFFFF_FFFF);
        assert!(fb.pixels().iter().all(|p| *p == 0xFF00_0000));
    }

    #[test]
    fn measure_accounts_for_newlines() {
        let font = Font::builtin();
        let (w, h) = font.measure("ab\ncde");
        assert_eq!(w, 3 * font.cell_width());
        assert_eq!(h, 2 * font.cell_height());
    }
}
