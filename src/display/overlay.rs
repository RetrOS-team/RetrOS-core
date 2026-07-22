//! Post-process passes a display profile may switch on (plans.md §4.4).
//!
//! Profiles only *parametrize* these — they cannot supply shader code. That is what keeps
//! a profile package fully safe and trust-free, unlike a mixin. Adding a new look means
//! adding a variant here, deliberately.

use retros_mixin_api::overlay as c;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Overlay {
    #[default]
    None,
    Scanlines,
    PhosphorGlow,
}

impl Overlay {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "scanlines" => Some(Self::Scanlines),
            "phosphor-glow" => Some(Self::PhosphorGlow),
            _ => None,
        }
    }

    pub fn names() -> &'static [&'static str] {
        &["none", "scanlines", "phosphor-glow"]
    }

    pub fn to_c(self) -> u32 {
        match self {
            Self::None => c::NONE,
            Self::Scanlines => c::SCANLINES,
            Self::PhosphorGlow => c::PHOSPHOR_GLOW,
        }
    }

    pub fn from_c(v: u32) -> Self {
        match v {
            c::SCANLINES => Self::Scanlines,
            c::PHOSPHOR_GLOW => Self::PhosphorGlow,
            _ => Self::None,
        }
    }

    /// Run the pass over a presented-size buffer. `intensity` is clamped to 0.0..=1.0.
    ///
    /// This runs *after* upscaling, so scanlines land on physical rows and stay one pixel
    /// thin regardless of how far the internal resolution was scaled up.
    pub fn apply(self, pixels: &mut [u32], width: u32, height: u32, intensity: f32) {
        let intensity = intensity.clamp(0.0, 1.0);
        if self == Self::None || intensity <= 0.0 || width == 0 || height == 0 {
            return;
        }
        match self {
            Self::None => {}
            Self::Scanlines => scanlines(pixels, width, height, intensity),
            Self::PhosphorGlow => phosphor_glow(pixels, width, height, intensity),
        }
    }
}

fn scanlines(pixels: &mut [u32], width: u32, height: u32, intensity: f32) {
    let keep = 1.0 - intensity;
    let len = pixels.len();
    for row in (1..height).step_by(2) {
        let start = row as usize * width as usize;
        let end = (start + width as usize).min(len);
        if start >= end {
            break;
        }
        for px in &mut pixels[start..end] {
            *px = scale_rgb(*px, keep);
        }
    }
}

/// A cheap separable blur of the bright parts, added back on top of the original — the
/// bleed a phosphor screen gives to lit pixels.
fn phosphor_glow(pixels: &mut [u32], width: u32, height: u32, intensity: f32) {
    let (w, h) = (width as usize, height as usize);
    if w < 3 || h < 3 {
        return;
    }

    // Extract the highlights above a threshold, so dark areas stay dark.
    let mut glow: Vec<u32> = pixels
        .iter()
        .map(|&p| {
            let (r, g, b) = ((p >> 16) & 0xFF, (p >> 8) & 0xFF, p & 0xFF);
            let luma = (r * 77 + g * 151 + b * 28) >> 8;
            if luma > 96 { p & 0x00FF_FFFF } else { 0 }
        })
        .collect();

    blur_axis(&mut glow, w, h, 1);
    blur_axis(&mut glow, w, h, w);

    for (dst, g) in pixels.iter_mut().zip(glow) {
        *dst = add_rgb(*dst, scale_rgb(g, intensity * 0.75));
    }
}

/// 3-tap [1 2 1] blur along one axis; `stride` of 1 is horizontal, `w` is vertical.
fn blur_axis(buf: &mut [u32], w: usize, h: usize, stride: usize) {
    let src = buf.to_vec();
    let len = w * h;
    let line = if stride == 1 { w } else { h };
    for i in 0..len {
        // Don't wrap across a row/column boundary.
        let pos = if stride == 1 { i % w } else { i / w };
        let prev = if pos == 0 { i } else { i - stride };
        let next = if pos + 1 == line { i } else { i + stride };
        let tap = |idx: usize, shift: u32| ((src[idx] >> shift) & 0xFF) as u32;
        let mix = |shift: u32| {
            ((tap(prev, shift) + 2 * tap(i, shift) + tap(next, shift)) / 4).min(255)
        };
        buf[i] = (mix(16) << 16) | (mix(8) << 8) | mix(0);
    }
}

fn scale_rgb(color: u32, factor: f32) -> u32 {
    let ch = |shift: u32| {
        let v = ((color >> shift) & 0xFF) as f32 * factor;
        (v.round().clamp(0.0, 255.0) as u32) << shift
    };
    (color & 0xFF00_0000) | ch(16) | ch(8) | ch(0)
}

fn add_rgb(a: u32, b: u32) -> u32 {
    let ch = |shift: u32| {
        let v = ((a >> shift) & 0xFF) + ((b >> shift) & 0xFF);
        v.min(255) << shift
    };
    (a & 0xFF00_0000) | ch(16) | ch(8) | ch(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scanlines_darken_odd_rows_only() {
        let mut px = vec![0xFFFF_FFFF; 4 * 2];
        Overlay::Scanlines.apply(&mut px, 4, 2, 0.5);
        assert_eq!(px[0], 0xFFFF_FFFF, "row 0 must be untouched");
        assert!(px[4] < 0xFFFF_FFFF, "row 1 must be darkened");
        assert_eq!(px[4] & 0xFF, 128);
    }

    #[test]
    fn zero_intensity_is_a_no_op() {
        let original = vec![0xFFAB_CDEF; 16];
        let mut px = original.clone();
        Overlay::Scanlines.apply(&mut px, 4, 4, 0.0);
        Overlay::PhosphorGlow.apply(&mut px, 4, 4, 0.0);
        assert_eq!(px, original);
    }

    #[test]
    fn glow_bleeds_light_into_dark_neighbours() {
        let (w, h) = (5u32, 5u32);
        let mut px = vec![0xFF00_0000; (w * h) as usize];
        px[(2 * w + 2) as usize] = 0xFFFF_FFFF;
        Overlay::PhosphorGlow.apply(&mut px, w, h, 1.0);
        let neighbour = px[(2 * w + 1) as usize];
        assert!(neighbour & 0xFF > 0, "light should bleed sideways");
        assert_eq!(px[0] & 0xFF, 0, "far corner should stay dark");
    }

    #[test]
    fn overlay_names_all_parse() {
        for name in Overlay::names() {
            assert!(Overlay::parse(name).is_some(), "{name} should parse");
        }
        assert!(Overlay::parse("crt-curvature").is_none());
    }
}
