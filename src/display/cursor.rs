//! Mouse pointers, and the `.pointer` theme format.
//!
//! A `.pointer` file is an ordinary zip archive holding one PNG per cursor shape:
//!
//! ```text
//! default.pointer
//!   cursor.png        the plain arrow -- the only required entry
//!   grab.png          open hand, shown while a window can be picked up
//!   grabbing.png      closed hand, shown while one is being dragged
//!   text.png          I-beam
//!   resize-se.png     ... and the other seven resize directions
//!   hotspots.toml     optional; "name = [x, y]" lines
//! ```
//!
//! Zip was chosen over inventing a container: every platform can already make one, so a
//! theme author needs no RetrOS-specific tool, and the format stays inspectable.
//!
//! Pixels keep their alpha all the way to the screen. The old built-in cursor was two
//! flat colors with no transparency, which is why it looked like a sticker on top of the
//! desktop rather than part of it.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use anyhow::{anyhow, bail, Context, Result};

use super::FrameBuffer;

/// One pointer image plus the pixel inside it that is "the point".
#[derive(Debug, Clone)]
pub struct Cursor {
    pub width: u32,
    pub height: u32,
    /// `0xAARRGGBB`, row major.
    pub pixels: Vec<u32>,
    pub hotspot_x: i32,
    pub hotspot_y: i32,
}

impl Cursor {
    /// Draw with the hotspot at `(x, y)`, alpha-blending onto whatever is underneath.
    pub fn draw(&self, fb: &mut FrameBuffer, x: i32, y: i32) {
        let (ox, oy) = (x - self.hotspot_x, y - self.hotspot_y);
        for row in 0..self.height as i32 {
            for col in 0..self.width as i32 {
                let px = self.pixels[(row * self.width as i32 + col) as usize];
                if super::alpha_of(px) == 0 {
                    continue;
                }
                fb.draw_pixel(ox + col, oy + row, px);
            }
        }
    }

    fn from_png_bytes(bytes: &[u8]) -> Result<Self> {
        let image = image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .context("decoding a cursor PNG")?
            .to_rgba8();
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 || width > 256 || height > 256 {
            bail!("cursor image is {width}x{height}; expected something between 1 and 256");
        }
        let pixels = image
            .pixels()
            .map(|p| {
                let [r, g, b, a] = p.0;
                ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
            })
            .collect();
        Ok(Self { width, height, pixels, hotspot_x: 0, hotspot_y: 0 })
    }
}

/// Every pointer shape a theme provides, looked up by name.
#[derive(Debug, Clone)]
pub struct CursorTheme {
    cursors: BTreeMap<String, Cursor>,
    /// Shown for any name the theme does not define. Always present.
    fallback: Cursor,
}

impl CursorTheme {
    /// The theme used when no `.pointer` file loads: one hand-authored arrow, compiled
    /// in. The system must always have a cursor -- a desktop you cannot see the pointer
    /// on is unusable, and that is not an acceptable failure mode for a missing asset.
    pub fn builtin() -> Self {
        Self { cursors: BTreeMap::new(), fallback: builtin_arrow() }
    }

    /// Load a `.pointer` archive.
    pub fn load(path: &Path) -> Result<Self> {
        let file = std::fs::File::open(path)
            .with_context(|| format!("opening {}", path.display()))?;
        let mut archive = zip::ZipArchive::new(file)
            .with_context(|| format!("{} is not a valid .pointer (zip) archive", path.display()))?;

        let mut cursors = BTreeMap::new();
        let mut hotspots = BTreeMap::new();

        for i in 0..archive.len() {
            let mut entry = archive.by_index(i).context("reading a .pointer entry")?;
            if entry.is_dir() {
                continue;
            }
            // Ignore any directory prefix: an archive made by zipping a folder still
            // works, which is what people will actually do.
            let name = entry
                .name()
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();

            let mut bytes = Vec::new();
            entry.read_to_end(&mut bytes).context("reading a .pointer entry")?;

            if name == "hotspots.toml" {
                let text = String::from_utf8_lossy(&bytes).into_owned();
                hotspots = parse_hotspots(&text)?;
            } else if let Some(stem) = name.strip_suffix(".png") {
                match Cursor::from_png_bytes(&bytes) {
                    // `cursor.png` is the conventional name for the plain arrow; accept
                    // `default.png` too rather than making people guess.
                    Ok(c) => {
                        let key = if stem == "cursor" { "default" } else { stem };
                        cursors.insert(key.to_owned(), c);
                    }
                    Err(e) => eprintln!("retros: skipping {name} in {}: {e:#}", path.display()),
                }
            }
        }

        for (name, (hx, hy)) in hotspots {
            if let Some(c) = cursors.get_mut(&name) {
                c.hotspot_x = hx;
                c.hotspot_y = hy;
            }
        }

        let fallback = cursors.get("default").cloned().ok_or_else(|| {
            anyhow!("{} contains no cursor.png or default.png", path.display())
        })?;

        Ok(Self { cursors, fallback })
    }

    /// Load by theme name from `ui/cursors/<name>.pointer`, falling back to the built-in
    /// arrow with a warning. A broken cursor theme must not stop the desktop booting.
    pub fn load_named(ui_dir: &Path, name: &str) -> Self {
        let name = name.trim();
        if name.is_empty() {
            return Self::builtin();
        }
        let path = ui_dir.join("cursors").join(format!("{name}.pointer"));
        match Self::load(&path) {
            Ok(theme) => theme,
            Err(e) => {
                eprintln!("retros: cursor theme {name:?} not loaded ({e:#}); using the built-in arrow");
                Self::builtin()
            }
        }
    }

    /// The named shape, or the arrow when the theme has no such shape. Never fails:
    /// asking for a cursor that does not exist should show *a* cursor.
    pub fn get(&self, name: &str) -> &Cursor {
        self.cursors.get(name).unwrap_or(&self.fallback)
    }

    pub fn names(&self) -> Vec<&str> {
        self.cursors.keys().map(String::as_str).collect()
    }

    pub fn draw(&self, fb: &mut FrameBuffer, name: &str, x: i32, y: i32) {
        self.get(name).draw(fb, x, y);
    }
}

/// `name = [x, y]` per line.
fn parse_hotspots(text: &str) -> Result<BTreeMap<String, (i32, i32)>> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Spot {
        Pair([i32; 2]),
        Table { hotspot: [i32; 2] },
    }
    let raw: BTreeMap<String, Spot> =
        toml::from_str(text).context("parsing hotspots.toml")?;
    Ok(raw
        .into_iter()
        .map(|(k, v)| {
            let [x, y] = match v {
                Spot::Pair(p) => p,
                Spot::Table { hotspot } => hotspot,
            };
            (k.to_ascii_lowercase(), (x, y))
        })
        .collect())
}

/// The compiled-in arrow: outline, fill and a fully transparent surround.
///
/// `#` is the black outline, `.` the white fill, ` ` transparent. Anti-aliasing is
/// deliberately absent -- a hard-edged pointer is what belongs on a pixel desktop.
const ARROW: [&str; 17] = [
    "#                ",
    "##               ",
    "#.#              ",
    "#..#             ",
    "#...#            ",
    "#....#           ",
    "#.....#          ",
    "#......#         ",
    "#.......#        ",
    "#........#       ",
    "#.....#####      ",
    "#..#..#          ",
    "#.#  #..#        ",
    "##   #..#        ",
    "#     #..#       ",
    "      #..#       ",
    "       ##        ",
];

fn builtin_arrow() -> Cursor {
    let height = ARROW.len() as u32;
    let width = ARROW[0].len() as u32;
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for line in ARROW {
        let mut chars: Vec<char> = line.chars().collect();
        chars.resize(width as usize, ' ');
        for c in chars {
            pixels.push(match c {
                '#' => 0xFF00_0000,
                '.' => 0xFFFF_FFFF,
                _ => 0x0000_0000,
            });
        }
    }
    Cursor { width, height, pixels, hotspot_x: 0, hotspot_y: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_builtin_arrow_is_transparent_around_its_edges() {
        let theme = CursorTheme::builtin();
        let arrow = theme.get("default");
        // Top-left is the tip, bottom-left is empty space beside the tail.
        assert_eq!(super::super::alpha_of(arrow.pixels[0]), 255);
        let last_row_start = ((arrow.height - 1) * arrow.width) as usize;
        assert_eq!(super::super::alpha_of(arrow.pixels[last_row_start]), 0);
    }

    #[test]
    fn an_unknown_shape_falls_back_to_the_arrow_instead_of_vanishing() {
        let theme = CursorTheme::builtin();
        let a = theme.get("no-such-cursor");
        let b = theme.get("default");
        assert_eq!(a.width, b.width);
        assert_eq!(a.height, b.height);
    }

    #[test]
    fn drawing_leaves_the_background_visible_through_transparent_pixels() {
        let theme = CursorTheme::builtin();
        let mut fb = FrameBuffer::new(32, 32);
        fb.clear(0xFF00_8080);
        theme.draw(&mut fb, "default", 4, 4);
        // The tip is opaque black; the pixel to its left is untouched teal.
        assert_eq!(fb.get_pixel(4, 4), 0xFF00_0000);
        assert_eq!(fb.get_pixel(3, 4), 0xFF00_8080);
    }

    #[test]
    fn the_hotspot_shifts_where_the_image_lands() {
        let mut theme = CursorTheme::builtin();
        theme.fallback.hotspot_x = 3;
        theme.fallback.hotspot_y = 2;
        let mut fb = FrameBuffer::new(32, 32);
        fb.clear(0xFF00_8080);
        theme.draw(&mut fb, "default", 10, 10);
        assert_eq!(fb.get_pixel(7, 8), 0xFF00_0000, "tip should sit at (x-hx, y-hy)");
    }

    #[test]
    fn hotspots_parse_in_both_spellings() {
        let spots = parse_hotspots(
            r#"
            default = [0, 0]
            "resize-se" = [8, 8]
            [text]
            hotspot = [4, 8]
            "#,
        )
        .unwrap();
        assert_eq!(spots["default"], (0, 0));
        assert_eq!(spots["resize-se"], (8, 8));
        assert_eq!(spots["text"], (4, 8));
    }

    #[test]
    fn a_missing_theme_falls_back_rather_than_failing() {
        let theme = CursorTheme::load_named(Path::new("/definitely/not/here"), "nope");
        assert!(theme.names().is_empty());
        assert!(theme.get("default").width > 0);
    }
}
