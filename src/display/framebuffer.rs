//! A plain CPU pixel buffer plus the drawing primitives exposed by the `display_*` API.
//!
//! Pixels are `0xAARRGGBB`. The alpha byte is meaningful while drawing (sprites, font
//! glyphs) and simply ignored by `softbuffer` at present time.

use super::{blend, Font};

#[derive(Debug, Clone)]
pub struct FrameBuffer {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    /// Half-open `[x0, x1) x [y0, y1)` region drawing is confined to.
    ///
    /// Every primitive respects it, so a caller can hand a scrolling pane's rectangle to
    /// the buffer once instead of clamping every string and rectangle itself -- which is
    /// what apps were doing, badly: the previous answer to "this row is half off the
    /// edge" was to not draw the row at all.
    clip: (i32, i32, i32, i32),
}

impl FrameBuffer {
    pub fn new(width: u32, height: u32) -> Self {
        let (width, height) = (width.max(1), height.max(1));
        Self {
            width,
            height,
            pixels: vec![0xFF00_0000; (width * height) as usize],
            clip: (0, 0, width as i32, height as i32),
        }
    }

    /// Confine drawing to a rectangle, intersected with whatever is already in force so a
    /// nested clip can only ever shrink the region -- a child pane must not be able to
    /// escape its parent by asking for a bigger one.
    pub fn set_clip(&mut self, x: i32, y: i32, w: u32, h: u32) {
        let (cx0, cy0, cx1, cy1) = self.clip;
        self.clip = (
            x.max(cx0),
            y.max(cy0),
            (x + w as i32).min(cx1),
            (y + h as i32).min(cy1),
        );
    }

    /// Replace the clip outright, clamped to the buffer. Used when restoring a saved one.
    pub fn reset_clip_to(&mut self, x: i32, y: i32, w: u32, h: u32) {
        self.clip = (
            x.max(0),
            y.max(0),
            (x + w as i32).min(self.width as i32),
            (y + h as i32).min(self.height as i32),
        );
    }

    pub fn reset_clip(&mut self) {
        self.clip = (0, 0, self.width as i32, self.height as i32);
    }

    /// The clip as `(x, y, w, h)`, clamped to non-negative sizes.
    pub fn clip(&self) -> (i32, i32, u32, u32) {
        let (x0, y0, x1, y1) = self.clip;
        (x0, y0, (x1 - x0).max(0) as u32, (y1 - y0).max(0) as u32)
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub fn pixels_mut(&mut self) -> &mut [u32] {
        &mut self.pixels
    }

    /// Resize, discarding contents. No-op if the size is unchanged.
    pub fn resize(&mut self, width: u32, height: u32) {
        let (width, height) = (width.max(1), height.max(1));
        if width == self.width && height == self.height {
            return;
        }
        self.width = width;
        self.height = height;
        self.pixels.clear();
        self.pixels.resize((width * height) as usize, 0xFF00_0000);
        self.reset_clip();
    }

    /// Fill the *clipped* region. Clearing while a clip is in force fills only that
    /// rectangle, which is what makes a clip usable for a scrolling pane.
    pub fn clear(&mut self, color: u32) {
        let (x, y, w, h) = self.clip();
        if w == self.width && h == self.height {
            self.pixels.fill(color);
        } else {
            self.draw_rect(x, y, w as i32, h as i32, color, true);
        }
    }

    #[inline]
    fn index(&self, x: i32, y: i32) -> Option<usize> {
        let (x0, y0, x1, y1) = self.clip;
        if x < x0 || y < y0 || x >= x1 || y >= y1 {
            return None;
        }
        Some(y as usize * self.width as usize + x as usize)
    }

    /// Write a pixel, alpha-blending it over what is already there.
    #[inline]
    pub fn draw_pixel(&mut self, x: i32, y: i32, color: u32) {
        if let Some(i) = self.index(x, y) {
            self.pixels[i] = blend(self.pixels[i], color);
        }
    }

    /// Write a pixel, replacing whatever is there. Used by fast internal paths.
    #[inline]
    pub fn set_pixel(&mut self, x: i32, y: i32, color: u32) {
        if let Some(i) = self.index(x, y) {
            self.pixels[i] = color;
        }
    }

    /// Read a pixel. Deliberately ignores the clip: clipping restricts *drawing*, and a
    /// sampler that honoured it would make `blit_scaled` read zeroes from its own source.
    #[inline]
    pub fn get_pixel(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return 0;
        }
        self.pixels[y as usize * self.width as usize + x as usize]
    }

    pub fn draw_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u32, filled: bool) {
        if w <= 0 || h <= 0 {
            return;
        }
        if filled {
            // Clip once, then write spans directly instead of per-pixel bounds checks.
            let (cx0, cy0, cx1, cy1) = self.clip;
            let x0 = x.max(cx0);
            let y0 = y.max(cy0);
            let x1 = (x + w).min(cx1);
            let y1 = (y + h).min(cy1);
            if x0 >= x1 || y0 >= y1 {
                return;
            }
            let opaque = super::alpha_of(color) == 255;
            for row in y0..y1 {
                let start = row as usize * self.width as usize;
                let span = &mut self.pixels[start + x0 as usize..start + x1 as usize];
                if opaque {
                    span.fill(color);
                } else {
                    for px in span {
                        *px = blend(*px, color);
                    }
                }
            }
        } else {
            for px in x..x + w {
                self.draw_pixel(px, y, color);
                self.draw_pixel(px, y + h - 1, color);
            }
            for py in y..y + h {
                self.draw_pixel(x, py, color);
                self.draw_pixel(x + w - 1, py, color);
            }
        }
    }

    pub fn draw_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32) {
        // Bresenham.
        let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
        let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
        let (mut x, mut y, mut err) = (x0, y0, dx + dy);
        loop {
            self.draw_pixel(x, y, color);
            if x == x1 && y == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x += sx;
            }
            if e2 <= dx {
                err += dx;
                y += sy;
            }
        }
    }

    /// Draw text with the top-left of the first glyph cell at `(x, y)`.
    ///
    /// `\n` moves down one cell and back to `x`. Characters outside the atlas render as
    /// nothing rather than as a box, so a partial font degrades quietly.
    pub fn draw_text(&mut self, x: i32, y: i32, text: &str, color: u32, font: &Font) {
        let (cw, ch) = (font.cell_width() as i32, font.cell_height() as i32);
        let (mut cx, mut cy) = (x, y);
        for c in text.chars() {
            if c == '\n' {
                cx = x;
                cy += ch;
                continue;
            }
            font.draw_glyph(self, cx, cy, c, color);
            cx += cw;
        }
    }

    /// Copy another buffer in at `(x, y)`, alpha-blending each pixel.
    pub fn blit(&mut self, src: &FrameBuffer, x: i32, y: i32) {
        self.blit_region(src, x, y, 0, 0, src.width, src.height);
    }

    pub fn blit_region(
        &mut self,
        src: &FrameBuffer,
        dst_x: i32,
        dst_y: i32,
        src_x: u32,
        src_y: u32,
        w: u32,
        h: u32,
    ) {
        // Clip once, then work on whole rows. The obvious per-pixel version re-checks
        // bounds for every one of ~300k pixels per full-screen blit, and at 60fps with
        // several stacked windows that alone was most of a frame.
        let (cx0, cy0, cx1, cy1) = self.clip;
        let x0 = dst_x.max(cx0);
        let y0 = dst_y.max(cy0);
        let x1 = (dst_x + w.min(src.width.saturating_sub(src_x)) as i32).min(cx1);
        let y1 = (dst_y + h.min(src.height.saturating_sub(src_y)) as i32).min(cy1);
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let span = (x1 - x0) as usize;

        for dy in y0..y1 {
            let sy = src_y as usize + (dy - dst_y) as usize;
            let sx = src_x as usize + (x0 - dst_x) as usize;
            let s = sy * src.width as usize + sx;
            let d = dy as usize * self.width as usize + x0 as usize;

            let source = &src.pixels[s..s + span];
            let dest = &mut self.pixels[d..d + span];

            // Three cases, cheapest first. A fully opaque row is a memcpy; a fully
            // transparent one is nothing at all -- which is the common case for the
            // shell's full-screen surface, where all but the taskbar is transparent.
            if source.iter().all(|p| p >> 24 == 0xFF) {
                dest.copy_from_slice(source);
            } else if source.iter().all(|p| p >> 24 == 0) {
                continue;
            } else {
                for (d, s) in dest.iter_mut().zip(source) {
                    let alpha = s >> 24;
                    if alpha == 0xFF {
                        *d = *s;
                    } else if alpha != 0 {
                        *d = blend(*d, *s);
                    }
                }
            }
        }
    }

    /// Scale `src` into this buffer's `(dst_x, dst_y, dst_w, dst_h)` rectangle.
    ///
    /// `smooth` picks bilinear sampling; otherwise nearest-neighbour, which is what keeps
    /// a low internal resolution looking like crisp chunky pixels rather than mush.
    pub fn blit_scaled(
        &mut self,
        src: &FrameBuffer,
        dst_x: i32,
        dst_y: i32,
        dst_w: u32,
        dst_h: u32,
        smooth: bool,
    ) {
        if dst_w == 0 || dst_h == 0 {
            return;
        }

        // Integer nearest-neighbour is the case that actually runs: a fixed-resolution
        // profile is integer-scaled into the window on every single frame. Expanding one
        // source row into a scratch row and then copying that row `scale` times replaces
        // ~1.2M float multiplies and per-pixel bounds checks with a handful of memcpys.
        if !smooth
            && self.clip == (0, 0, self.width as i32, self.height as i32)
            && dst_w % src.width == 0
            && dst_h % src.height == 0
            && dst_x >= 0
            && dst_y >= 0
            && dst_x + dst_w as i32 <= self.width as i32
            && dst_y + dst_h as i32 <= self.height as i32
        {
            let sx = (dst_w / src.width) as usize;
            let sy = (dst_h / src.height) as usize;
            let mut row = vec![0u32; dst_w as usize];
            for src_row in 0..src.height as usize {
                let s = src_row * src.width as usize;
                for (col, px) in src.pixels[s..s + src.width as usize].iter().enumerate() {
                    row[col * sx..(col + 1) * sx].fill(*px);
                }
                for rep in 0..sy {
                    let dy = dst_y as usize + src_row * sy + rep;
                    let d = dy * self.width as usize + dst_x as usize;
                    self.pixels[d..d + dst_w as usize].copy_from_slice(&row);
                }
            }
            return;
        }

        let x_ratio = src.width as f32 / dst_w as f32;
        let y_ratio = src.height as f32 / dst_h as f32;

        for row in 0..dst_h {
            let dy = dst_y + row as i32;
            if dy < 0 || dy >= self.height as i32 {
                continue;
            }
            let sy_f = (row as f32 + 0.5) * y_ratio - 0.5;
            for col in 0..dst_w {
                let dx = dst_x + col as i32;
                if dx < 0 || dx >= self.width as i32 {
                    continue;
                }
                let sx_f = (col as f32 + 0.5) * x_ratio - 0.5;
                let Some(index) = self.index(dx, dy) else { continue };
                let color = if smooth {
                    src.sample_bilinear(sx_f, sy_f)
                } else {
                    src.get_pixel(sx_f.round() as i32, sy_f.round() as i32)
                };
                self.pixels[index] = color;
            }
        }
    }

    fn sample_bilinear(&self, x: f32, y: f32) -> u32 {
        let x0 = x.floor() as i32;
        let y0 = y.floor() as i32;
        let (fx, fy) = (x - x0 as f32, y - y0 as f32);
        let clamp_x = |v: i32| v.clamp(0, self.width as i32 - 1);
        let clamp_y = |v: i32| v.clamp(0, self.height as i32 - 1);

        let c00 = self.get_pixel(clamp_x(x0), clamp_y(y0));
        let c10 = self.get_pixel(clamp_x(x0 + 1), clamp_y(y0));
        let c01 = self.get_pixel(clamp_x(x0), clamp_y(y0 + 1));
        let c11 = self.get_pixel(clamp_x(x0 + 1), clamp_y(y0 + 1));

        let lerp_channel = |shift: u32| {
            let ch = |c: u32| ((c >> shift) & 0xFF) as f32;
            let top = ch(c00) * (1.0 - fx) + ch(c10) * fx;
            let bottom = ch(c01) * (1.0 - fx) + ch(c11) * fx;
            (top * (1.0 - fy) + bottom * fy).round().clamp(0.0, 255.0) as u32
        };
        0xFF00_0000 | (lerp_channel(16) << 16) | (lerp_channel(8) << 8) | lerp_channel(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filled_rect_is_clipped_to_bounds() {
        let mut fb = FrameBuffer::new(4, 4);
        fb.clear(0xFF00_0000);
        fb.draw_rect(-2, -2, 4, 4, 0xFFFF_0000, true);
        assert_eq!(fb.get_pixel(0, 0), 0xFFFF_0000);
        assert_eq!(fb.get_pixel(1, 1), 0xFFFF_0000);
        assert_eq!(fb.get_pixel(2, 2), 0xFF00_0000);
    }

    #[test]
    fn transparent_pixels_leave_destination_untouched() {
        let mut fb = FrameBuffer::new(2, 2);
        fb.clear(0xFF00_00FF);
        fb.draw_pixel(0, 0, 0x0000_FF00);
        assert_eq!(fb.get_pixel(0, 0), 0xFF00_00FF);
    }

    #[test]
    fn half_alpha_blends_halfway() {
        let mut fb = FrameBuffer::new(1, 1);
        fb.clear(0xFF00_0000);
        fb.draw_pixel(0, 0, 0x80FF_FFFF);
        let px = fb.get_pixel(0, 0);
        let r = (px >> 16) & 0xFF;
        assert!((126..=130).contains(&r), "expected ~128, got {r}");
    }

    #[test]
    fn a_clip_confines_every_primitive() {
        let mut fb = FrameBuffer::new(10, 10);
        fb.clear(0xFF00_0000);
        fb.set_clip(2, 2, 3, 3);

        fb.draw_rect(0, 0, 10, 10, 0xFFFF_0000, true);
        assert_eq!(fb.get_pixel(1, 1), 0xFF00_0000, "outside the clip is untouched");
        assert_eq!(fb.get_pixel(2, 2), 0xFFFF_0000);
        assert_eq!(fb.get_pixel(4, 4), 0xFFFF_0000);
        assert_eq!(fb.get_pixel(5, 5), 0xFF00_0000, "the far edge is exclusive");

        fb.draw_pixel(0, 0, 0xFF00_FF00);
        assert_eq!(fb.get_pixel(0, 0), 0xFF00_0000);

        fb.draw_line(0, 3, 9, 3, 0xFF00_00FF);
        assert_eq!(fb.get_pixel(0, 3), 0xFF00_0000);
        assert_eq!(fb.get_pixel(3, 3), 0xFF00_00FF);
    }

    #[test]
    fn clips_only_ever_shrink() {
        let mut fb = FrameBuffer::new(10, 10);
        fb.set_clip(2, 2, 4, 4);
        // A nested clip asking for more must not get it: a child pane escaping its
        // parent is the bug clipping exists to prevent.
        fb.set_clip(0, 0, 10, 10);
        assert_eq!(fb.clip(), (2, 2, 4, 4));
        fb.reset_clip();
        assert_eq!(fb.clip(), (0, 0, 10, 10));
    }

    #[test]
    fn clearing_fills_only_the_clipped_region() {
        let mut fb = FrameBuffer::new(6, 6);
        fb.clear(0xFF00_0000);
        fb.set_clip(1, 1, 2, 2);
        fb.clear(0xFFFF_FFFF);
        assert_eq!(fb.get_pixel(1, 1), 0xFFFF_FFFF);
        assert_eq!(fb.get_pixel(3, 3), 0xFF00_0000);
    }

    #[test]
    fn a_clipped_blit_is_cut_to_the_region() {
        let mut src = FrameBuffer::new(4, 4);
        src.clear(0xFFFF_0000);
        let mut fb = FrameBuffer::new(8, 8);
        fb.clear(0xFF00_0000);
        fb.set_clip(0, 0, 2, 2);
        fb.blit(&src, 0, 0);
        assert_eq!(fb.get_pixel(1, 1), 0xFFFF_0000);
        assert_eq!(fb.get_pixel(2, 2), 0xFF00_0000);
    }

    #[test]
    fn nearest_scaling_doubles_each_pixel() {
        let mut src = FrameBuffer::new(2, 1);
        src.set_pixel(0, 0, 0xFFFF_0000);
        src.set_pixel(1, 0, 0xFF00_FF00);
        let mut dst = FrameBuffer::new(4, 2);
        dst.blit_scaled(&src, 0, 0, 4, 2, false);
        assert_eq!(dst.get_pixel(0, 0), 0xFFFF_0000);
        assert_eq!(dst.get_pixel(1, 1), 0xFFFF_0000);
        assert_eq!(dst.get_pixel(2, 0), 0xFF00_FF00);
        assert_eq!(dst.get_pixel(3, 1), 0xFF00_FF00);
    }
}
