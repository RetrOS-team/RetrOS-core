//! Framebuffer, virtual windows and the software compositor (plans.md §3.1).

pub mod compositor;
pub mod cursor;
pub mod draw;
pub mod font;
pub mod framebuffer;
pub mod overlay;
pub mod palette;
pub mod window;

use std::path::PathBuf;

use retros_mixin_api::DisplayConfigC;

pub use compositor::{draw_cursor, ChromeTheme, Compositor};
pub use cursor::{Cursor, CursorTheme};
pub use draw::{DrawOp, RecordedOp};
pub use font::Font;
pub use framebuffer::FrameBuffer;
pub use overlay::Overlay;
pub use palette::Palette;
pub use window::{Rect, VirtualWindow, WindowFlags};

/// How large the internal framebuffer is.
///
/// The core itself has no opinion about resolution. Without a display profile the
/// framebuffer simply *is* the host window, pixel for pixel — a modern, unrestricted
/// surface. A profile package (plans.md §4.4) is what opts into a small fixed
/// resolution that gets scaled up, which is where the chunky retro look comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Framebuffer tracks the host window's size and re-allocates on resize.
    Native,
    /// Fixed internal size, scaled and letterboxed on present.
    Fixed { width: u32, height: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScaleMode {
    #[default]
    Nearest,
    Smooth,
}

impl ScaleMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "nearest" => Some(Self::Nearest),
            "smooth" => Some(Self::Smooth),
            _ => None,
        }
    }
}

/// Everything the compositor needs to know about how to render and present.
#[derive(Debug, Clone)]
pub struct DisplayConfig {
    pub resolution: Resolution,
    pub scale_mode: ScaleMode,
    pub palette: Palette,
    pub overlay: Overlay,
    pub overlay_intensity: f32,
    /// Only scale by whole numbers, so every logical pixel stays square.
    pub integer_scale: bool,
    /// Font atlas to load, relative to the install root. `None` uses the built-in font.
    pub font: Option<PathBuf>,
}

impl Default for DisplayConfig {
    /// The no-profile default: native resolution, true color, no effects.
    fn default() -> Self {
        Self {
            resolution: Resolution::Native,
            scale_mode: ScaleMode::Nearest,
            palette: Palette::TrueColor,
            overlay: Overlay::None,
            overlay_intensity: 0.0,
            integer_scale: false,
            font: None,
        }
    }
}

impl DisplayConfig {
    /// The size the framebuffer should have for a given host window size.
    pub fn framebuffer_size(&self, window_w: u32, window_h: u32) -> (u32, u32) {
        match self.resolution {
            Resolution::Native => (window_w.max(1), window_h.max(1)),
            Resolution::Fixed { width, height } => (width.max(1), height.max(1)),
        }
    }

    /// Project into the C-ABI subset handed to mixins.
    pub fn to_c(&self) -> DisplayConfigC {
        let (fixed, w, h) = match self.resolution {
            Resolution::Native => (0, 0, 0),
            Resolution::Fixed { width, height } => (1, width, height),
        };
        DisplayConfigC {
            fixed_resolution: fixed,
            width: w,
            height: h,
            scale_mode: match self.scale_mode {
                ScaleMode::Nearest => retros_mixin_api::scale_mode::NEAREST,
                ScaleMode::Smooth => retros_mixin_api::scale_mode::SMOOTH,
            },
            overlay: self.overlay.to_c(),
            overlay_intensity: self.overlay_intensity,
            integer_scale: self.integer_scale as u32,
        }
    }

    /// Absorb the numeric fields a mixin rewrote, leaving string-valued fields alone.
    pub fn apply_c(&mut self, c: DisplayConfigC) {
        self.resolution = if c.fixed_resolution == 0 {
            Resolution::Native
        } else {
            Resolution::Fixed { width: c.width.max(1), height: c.height.max(1) }
        };
        self.scale_mode = match c.scale_mode {
            retros_mixin_api::scale_mode::SMOOTH => ScaleMode::Smooth,
            _ => ScaleMode::Nearest,
        };
        self.overlay = Overlay::from_c(c.overlay);
        self.overlay_intensity = c.overlay_intensity.clamp(0.0, 1.0);
        self.integer_scale = c.integer_scale != 0;
    }
}

/// Pack 8-bit channels into the `0xAARRGGBB` word used throughout the engine.
pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

pub const fn rgb(r: u8, g: u8, b: u8) -> u32 {
    rgba(r, g, b, 0xFF)
}

pub const fn alpha_of(c: u32) -> u8 {
    (c >> 24) as u8
}

/// Source-over blend of `src` onto `dst`, both `0xAARRGGBB`. Result is opaque.
pub fn blend(dst: u32, src: u32) -> u32 {
    let a = alpha_of(src) as u32;
    match a {
        0 => dst,
        255 => src | 0xFF00_0000,
        _ => {
            let inv = 255 - a;
            let mix = |shift: u32| {
                let s = (src >> shift) & 0xFF;
                let d = (dst >> shift) & 0xFF;
                ((s * a + d * inv) / 255) & 0xFF
            };
            0xFF00_0000 | (mix(16) << 16) | (mix(8) << 8) | mix(0)
        }
    }
}

/// Multiply a color's channels by a tint, used to color monochrome font glyphs.
pub fn tint(color: u32, glyph_alpha: u8) -> u32 {
    (color & 0x00FF_FFFF) | ((glyph_alpha as u32) << 24)
}
