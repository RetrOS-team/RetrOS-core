//! Virtual windows.
//!
//! RetrOS owns exactly one real OS window. Everything a user would call "a window" is one
//! of these: a rectangle with its own pixel buffer that the compositor blits into the
//! shared framebuffer (plans.md §3.1). Apps draw in coordinates local to their own buffer
//! and never learn where on screen they actually are.

use crate::runtime::AppId;

use super::FrameBuffer;

pub type WindowId = u32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowFlags {
    pub resizable: bool,
    /// Draw a title bar and border. The desktop shell turns this off for its own
    /// full-screen taskbar surface.
    pub decorated: bool,
    pub visible: bool,
    /// Stay above every ordinary window regardless of raise/lower.
    ///
    /// This is what lets the shell paint a taskbar over the top of app windows while
    /// leaving the rest of its (transparent) surface for those windows to show through.
    pub always_on_top: bool,
}

impl Default for WindowFlags {
    fn default() -> Self {
        Self { resizable: true, decorated: true, visible: true, always_on_top: false }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Rect {
    pub fn contains(&self, px: i32, py: i32) -> bool {
        px >= self.x && py >= self.y && px < self.x + self.w as i32 && py < self.y + self.h as i32
    }
}

#[derive(Debug)]
pub struct VirtualWindow {
    pub id: WindowId,
    pub owner: AppId,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub flags: WindowFlags,
    /// The app's own drawing surface. Its size is the window's *content* size; chrome is
    /// drawn outside it by the compositor.
    pub buffer: FrameBuffer,
}

impl VirtualWindow {
    pub fn new(id: WindowId, owner: AppId, title: String, w: u32, h: u32) -> Self {
        Self {
            id,
            owner,
            title,
            x: 0,
            y: 0,
            flags: WindowFlags::default(),
            buffer: FrameBuffer::new(w, h),
        }
    }

    pub fn width(&self) -> u32 {
        self.buffer.width()
    }

    pub fn height(&self) -> u32 {
        self.buffer.height()
    }

    /// The content area in screen coordinates.
    pub fn content_rect(&self) -> Rect {
        Rect { x: self.x, y: self.y, w: self.width(), h: self.height() }
    }

    /// Content plus chrome, given the title bar height for the active theme.
    pub fn outer_rect(&self, title_bar_h: u32, border: u32) -> Rect {
        if !self.flags.decorated {
            return self.content_rect();
        }
        Rect {
            x: self.x - border as i32,
            y: self.y - title_bar_h as i32,
            w: self.width() + border * 2,
            h: self.height() + title_bar_h + border,
        }
    }

    /// The draggable strip, in screen coordinates. `None` for undecorated windows.
    pub fn title_bar_rect(&self, title_bar_h: u32, border: u32) -> Option<Rect> {
        if !self.flags.decorated {
            return None;
        }
        Some(Rect {
            x: self.x - border as i32,
            y: self.y - title_bar_h as i32,
            w: self.width() + border * 2,
            h: title_bar_h,
        })
    }

    /// The close box at the right end of the title bar.
    pub fn close_button_rect(&self, title_bar_h: u32, border: u32) -> Option<Rect> {
        let bar = self.title_bar_rect(title_bar_h, border)?;
        let size = title_bar_h.saturating_sub(4).max(1);
        Some(Rect {
            x: bar.x + bar.w as i32 - size as i32 - 2,
            y: bar.y + 2,
            w: size,
            h: size,
        })
    }

    /// The grip in the bottom-right corner, present only on resizable windows.
    pub fn resize_grip_rect(&self, border: u32) -> Option<Rect> {
        if !self.flags.resizable || !self.flags.decorated {
            return None;
        }
        let size = 8u32;
        Some(Rect {
            x: self.x + self.width() as i32 - size as i32,
            y: self.y + self.height() as i32 - size as i32,
            w: size + border,
            h: size + border,
        })
    }

    /// Translate a screen point into buffer-local coordinates.
    pub fn to_local(&self, sx: i32, sy: i32) -> (i32, i32) {
        (sx - self.x, sy - self.y)
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.buffer.resize(w.clamp(1, 8192), h.clamp(1, 8192));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn win() -> VirtualWindow {
        let mut w = VirtualWindow::new(1, 0, "Test".into(), 100, 60);
        w.x = 50;
        w.y = 40;
        w
    }

    #[test]
    fn chrome_extends_above_and_around_content() {
        let w = win();
        let outer = w.outer_rect(10, 2);
        assert_eq!((outer.x, outer.y), (48, 30));
        assert_eq!((outer.w, outer.h), (104, 72));
    }

    #[test]
    fn undecorated_windows_have_no_chrome() {
        let mut w = win();
        w.flags.decorated = false;
        assert_eq!(w.outer_rect(10, 2), w.content_rect());
        assert!(w.title_bar_rect(10, 2).is_none());
        assert!(w.close_button_rect(10, 2).is_none());
    }

    #[test]
    fn close_button_sits_inside_the_title_bar() {
        let w = win();
        let bar = w.title_bar_rect(12, 2).unwrap();
        let btn = w.close_button_rect(12, 2).unwrap();
        assert!(btn.x >= bar.x && btn.x + btn.w as i32 <= bar.x + bar.w as i32);
        assert!(btn.y >= bar.y && btn.y + btn.h as i32 <= bar.y + bar.h as i32);
    }

    #[test]
    fn local_coordinates_are_relative_to_content_origin() {
        let w = win();
        assert_eq!(w.to_local(50, 40), (0, 0));
        assert_eq!(w.to_local(60, 45), (10, 5));
    }

    #[test]
    fn contains_excludes_the_far_edge() {
        let r = Rect { x: 0, y: 0, w: 10, h: 10 };
        assert!(r.contains(9, 9));
        assert!(!r.contains(10, 10));
    }
}
