//! Virtual windows.
//!
//! RetrOS owns exactly one real OS window. Everything a user would call "a window" is one
//! of these: a rectangle with its own pixel buffer that the compositor blits into the
//! shared framebuffer (plans.md §3.1). Apps draw in coordinates local to their own buffer
//! and never learn where on screen they actually are.

use crate::runtime::AppId;

use super::FrameBuffer;

pub type WindowId = u32;

/// Which of the three geometry states a window is in.
///
/// The state is core mechanism rather than shell policy because the compositor has to
/// know it anyway: a minimized window is skipped by compositing and hit testing, and a
/// maximized one must be resized again whenever the work area changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowState {
    Normal,
    Minimized,
    Maximized,
}

impl WindowState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Minimized => "minimized",
            Self::Maximized => "maximized",
        }
    }

    pub fn parse(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "normal" | "restore" | "restored" => Some(Self::Normal),
            "minimized" | "minimize" | "min" => Some(Self::Minimized),
            "maximized" | "maximize" | "max" => Some(Self::Maximized),
            _ => None,
        }
    }
}

/// Which part of a window's chrome a point lands on.
///
/// The shell asks for this instead of re-deriving the geometry from `win_rect`, which it
/// cannot do correctly: only the compositor knows the theme metrics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HitZone {
    Content,
    TitleBar,
    Close,
    Maximize,
    Minimize,
    /// A resize edge or corner. The two flags are "which edges", so a corner sets both.
    Edge { left: bool, right: bool, top: bool, bottom: bool },
}

impl HitZone {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Content => "content",
            Self::TitleBar => "title",
            Self::Close => "close",
            Self::Maximize => "maximize",
            Self::Minimize => "minimize",
            Self::Edge { left, right, top, bottom } => match (left, right, top, bottom) {
                (true, _, true, _) => "resize-nw",
                (_, true, true, _) => "resize-ne",
                (true, _, _, true) => "resize-sw",
                (_, true, _, true) => "resize-se",
                (true, _, _, _) => "resize-w",
                (_, true, _, _) => "resize-e",
                (_, _, true, _) => "resize-n",
                _ => "resize-s",
            },
        }
    }
}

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
    /// Offer a minimize button and honour `win_minimize`.
    pub minimizable: bool,
    /// Offer a maximize button. Implied off for non-resizable windows: a window that
    /// cannot change size cannot fill the screen either.
    pub maximizable: bool,
    /// Sit below every ordinary window. The wallpaper package uses it so its full-screen
    /// surface never covers anything, without needing the window-manager permission.
    pub always_on_bottom: bool,
}

impl Default for WindowFlags {
    fn default() -> Self {
        Self {
            resizable: true,
            decorated: true,
            visible: true,
            always_on_top: false,
            minimizable: true,
            maximizable: true,
            always_on_bottom: false,
        }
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

/// How far outside the content a click still counts as "grab this edge".
pub const RESIZE_MARGIN: i32 = 4;

/// Nothing may be resized smaller than this. Below it the chrome stops making sense —
/// the buttons no longer fit — and a window can become impossible to grab back.
pub const MIN_CONTENT_W: u32 = 64;
pub const MIN_CONTENT_H: u32 = 32;

#[derive(Debug)]
pub struct VirtualWindow {
    pub id: WindowId,
    pub owner: AppId,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub flags: WindowFlags,
    pub state: WindowState,
    /// Where a maximized window goes back to. Captured on the way in so the user gets
    /// their old geometry back exactly, which is the whole point of the button.
    pub restore: Option<Rect>,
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
            state: WindowState::Normal,
            restore: None,
            buffer: FrameBuffer::new(w, h),
        }
    }

    pub fn width(&self) -> u32 {
        self.buffer.width()
    }

    pub fn height(&self) -> u32 {
        self.buffer.height()
    }

    /// Visible to the compositor and to hit testing. Minimized windows keep ticking and
    /// keep their buffer; they are simply not on screen.
    pub fn is_on_screen(&self) -> bool {
        self.flags.visible && self.state != WindowState::Minimized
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
            y: self.y - title_bar_h as i32 - border as i32,
            w: self.width() + border * 2,
            h: self.height() + title_bar_h + border * 2,
        }
    }

    /// The draggable strip, in screen coordinates. `None` for undecorated windows.
    pub fn title_bar_rect(&self, title_bar_h: u32, border: u32) -> Option<Rect> {
        if !self.flags.decorated {
            return None;
        }
        Some(Rect {
            x: self.x - border as i32,
            y: self.y - title_bar_h as i32 - border as i32,
            w: self.width() + border * 2,
            h: title_bar_h,
        })
    }

    /// The three title-bar buttons, right to left: close, maximize, minimize.
    ///
    /// Returns `None` for a button this window does not offer, so callers never have to
    /// re-check the flags. Close is always present on a decorated window.
    pub fn button_rects(
        &self,
        title_bar_h: u32,
        border: u32,
    ) -> (Option<Rect>, Option<Rect>, Option<Rect>) {
        let Some(bar) = self.title_bar_rect(title_bar_h, border) else {
            return (None, None, None);
        };
        // The bar rect spans the full frame width; the chrome insets it by the border so
        // the bevel stays visible, and the buttons have to sit inside that same inset.
        let size = title_bar_h.saturating_sub(4).max(1);
        let inset = border as i32 + 2;
        let top = bar.y + inset;
        let mut right = bar.x + bar.w as i32 - inset;

        right -= size as i32;
        let close = Rect { x: right, y: top, w: size, h: size };

        // Windows 95 leaves a gap between close and the other two, and butts those two
        // together. Copying that is most of what makes the title bar read as familiar.
        right -= 2;

        let maximize = if self.flags.maximizable && self.flags.resizable {
            right -= size as i32;
            Some(Rect { x: right, y: top, w: size, h: size })
        } else {
            None
        };

        let minimize = if self.flags.minimizable {
            right -= size as i32;
            Some(Rect { x: right, y: top, w: size, h: size })
        } else {
            None
        };

        (Some(close), maximize, minimize)
    }

    /// The close box at the right end of the title bar.
    pub fn close_button_rect(&self, title_bar_h: u32, border: u32) -> Option<Rect> {
        self.button_rects(title_bar_h, border).0
    }

    /// Which part of the window a screen point lands on, or `None` if it misses.
    ///
    /// Resize edges extend `RESIZE_MARGIN` *outside* the frame as well as inside, because
    /// a 2px border is unhittable otherwise.
    pub fn hit_zone(&self, px: i32, py: i32, title_bar_h: u32, border: u32) -> Option<HitZone> {
        let outer = self.outer_rect(title_bar_h, border);

        // Buttons win over resize edges: they sit near the top-right corner, and a
        // close box you cannot click because the corner grip swallowed it is worse than
        // a corner that is a few pixels smaller.
        let (close, maximize, minimize) = self.button_rects(title_bar_h, border);
        if close.is_some_and(|r| r.contains(px, py)) {
            return Some(HitZone::Close);
        }
        if maximize.is_some_and(|r| r.contains(px, py)) {
            return Some(HitZone::Maximize);
        }
        if minimize.is_some_and(|r| r.contains(px, py)) {
            return Some(HitZone::Minimize);
        }

        if self.flags.resizable && self.state == WindowState::Normal && self.flags.decorated {
            let m = RESIZE_MARGIN;
            let grow = Rect {
                x: outer.x - m,
                y: outer.y - m,
                w: outer.w + 2 * m as u32,
                h: outer.h + 2 * m as u32,
            };
            if grow.contains(px, py) {
                let left = px < outer.x + m;
                let right = px >= outer.x + outer.w as i32 - m;
                let top = py < outer.y + m;
                let bottom = py >= outer.y + outer.h as i32 - m;
                if left || right || top || bottom {
                    return Some(HitZone::Edge { left, right, top, bottom });
                }
            }
        }

        if !outer.contains(px, py) {
            return None;
        }

        if self.title_bar_rect(title_bar_h, border).is_some_and(|r| r.contains(px, py)) {
            return Some(HitZone::TitleBar);
        }
        Some(HitZone::Content)
    }

    /// Translate a screen point into buffer-local coordinates.
    pub fn to_local(&self, sx: i32, sy: i32) -> (i32, i32) {
        (sx - self.x, sy - self.y)
    }

    pub fn resize(&mut self, w: u32, h: u32) {
        self.buffer.resize(w.clamp(MIN_CONTENT_W, 8192), h.clamp(MIN_CONTENT_H, 8192));
    }

    /// Move and resize in one step, so a maximize or an edge-drag cannot briefly leave
    /// the window in a half-applied geometry that an app could observe.
    pub fn set_geometry(&mut self, rect: Rect) {
        self.x = rect.x;
        self.y = rect.y;
        self.resize(rect.w, rect.h);
    }

    /// Apply a state change. `work_area` is the content-space rectangle a maximized
    /// window should fill: the screen minus whatever the shell has reserved for panels.
    ///
    /// Returns false when the window refuses (a non-resizable window cannot maximize).
    pub fn set_state(
        &mut self,
        state: WindowState,
        work_area: Rect,
        title_bar_h: u32,
        border: u32,
    ) -> bool {
        if state == self.state {
            return true;
        }
        match state {
            WindowState::Maximized => {
                if !self.flags.resizable || !self.flags.maximizable {
                    return false;
                }
                if self.state == WindowState::Normal {
                    self.restore = Some(self.content_rect());
                }
                // The work area describes the whole frame; the content sits inside the
                // chrome, so shrink by it.
                let (chrome_w, chrome_h) = if self.flags.decorated {
                    (border * 2, title_bar_h + border * 2)
                } else {
                    (0, 0)
                };
                self.set_geometry(Rect {
                    x: work_area.x + border as i32,
                    y: work_area.y + title_bar_h as i32 + border as i32,
                    w: work_area.w.saturating_sub(chrome_w),
                    h: work_area.h.saturating_sub(chrome_h),
                });
                self.state = WindowState::Maximized;
            }
            WindowState::Minimized => {
                if !self.flags.minimizable {
                    return false;
                }
                if self.state == WindowState::Normal {
                    self.restore = Some(self.content_rect());
                }
                self.state = WindowState::Minimized;
            }
            WindowState::Normal => {
                if let Some(rect) = self.restore.take() {
                    self.set_geometry(rect);
                }
                self.state = WindowState::Normal;
            }
        }
        true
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

    const AREA: Rect = Rect { x: 0, y: 0, w: 320, h: 180 };

    #[test]
    fn chrome_extends_above_and_around_content() {
        let w = win();
        let outer = w.outer_rect(10, 2);
        assert_eq!((outer.x, outer.y), (48, 28));
        assert_eq!((outer.w, outer.h), (104, 74));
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
    fn the_three_buttons_sit_inside_the_title_bar_and_do_not_overlap() {
        let w = win();
        let bar = w.title_bar_rect(16, 2).unwrap();
        let (close, max, min) = w.button_rects(16, 2);
        let (close, max, min) = (close.unwrap(), max.unwrap(), min.unwrap());
        for r in [close, max, min] {
            assert!(r.x >= bar.x && r.x + r.w as i32 <= bar.x + bar.w as i32);
            assert!(r.y >= bar.y && r.y + r.h as i32 <= bar.y + bar.h as i32);
        }
        assert!(min.x + min.w as i32 <= max.x, "minimize must be left of maximize");
        assert!(max.x + max.w as i32 <= close.x, "maximize must be left of close");
    }

    #[test]
    fn a_non_resizable_window_offers_no_maximize_button() {
        let mut w = win();
        w.flags.resizable = false;
        let (close, max, min) = w.button_rects(16, 2);
        assert!(close.is_some());
        assert!(max.is_none());
        assert!(min.is_some());
    }

    #[test]
    fn hit_zones_name_the_part_that_was_clicked() {
        let w = win();
        let (bar_h, border) = (16, 2);
        let bar = w.title_bar_rect(bar_h, border).unwrap();
        let close = w.close_button_rect(bar_h, border).unwrap();

        assert_eq!(w.hit_zone(w.x + 50, w.y + 30, bar_h, border), Some(HitZone::Content));
        assert_eq!(w.hit_zone(bar.x + 20, bar.y + 4, bar_h, border), Some(HitZone::TitleBar));
        assert_eq!(w.hit_zone(close.x + 1, close.y + 1, bar_h, border), Some(HitZone::Close));
        assert_eq!(w.hit_zone(-500, -500, bar_h, border), None);
    }

    #[test]
    fn the_frame_edges_are_grabbable_from_just_outside() {
        let w = win();
        let (bar_h, border) = (16, 2);
        let outer = w.outer_rect(bar_h, border);
        let right = outer.x + outer.w as i32; // one past the frame
        let zone = w.hit_zone(right, outer.y + outer.h as i32 / 2, bar_h, border);
        assert!(matches!(zone, Some(HitZone::Edge { right: true, .. })), "got {zone:?}");

        let corner = w.hit_zone(right, outer.y + outer.h as i32, bar_h, border);
        assert!(
            matches!(corner, Some(HitZone::Edge { right: true, bottom: true, .. })),
            "got {corner:?}"
        );
    }

    #[test]
    fn a_fixed_size_window_has_no_resize_edges() {
        let mut w = win();
        w.flags.resizable = false;
        let outer = w.outer_rect(16, 2);
        let zone = w.hit_zone(outer.x + outer.w as i32, outer.y + 20, 16, 2);
        assert_eq!(zone, None);
    }

    #[test]
    fn maximize_fills_the_work_area_and_restore_puts_it_back() {
        let mut w = win();
        let before = w.content_rect();
        assert!(w.set_state(WindowState::Maximized, AREA, 16, 2));
        assert_eq!(w.state, WindowState::Maximized);
        let outer = w.outer_rect(16, 2);
        assert_eq!((outer.x, outer.y), (AREA.x, AREA.y));
        assert_eq!((outer.w, outer.h), (AREA.w, AREA.h));

        assert!(w.set_state(WindowState::Normal, AREA, 16, 2));
        assert_eq!(w.content_rect(), before);
    }

    #[test]
    fn minimize_keeps_the_geometry_and_takes_the_window_off_screen() {
        let mut w = win();
        let before = w.content_rect();
        assert!(w.set_state(WindowState::Minimized, AREA, 16, 2));
        assert!(!w.is_on_screen());
        assert_eq!(w.content_rect(), before, "minimizing must not move anything");
        assert!(w.set_state(WindowState::Normal, AREA, 16, 2));
        assert!(w.is_on_screen());
    }

    #[test]
    fn a_fixed_size_window_refuses_to_maximize() {
        let mut w = win();
        w.flags.resizable = false;
        assert!(!w.set_state(WindowState::Maximized, AREA, 16, 2));
        assert_eq!(w.state, WindowState::Normal);
    }

    #[test]
    fn windows_cannot_be_resized_into_uselessness() {
        let mut w = win();
        w.resize(1, 1);
        assert_eq!((w.width(), w.height()), (MIN_CONTENT_W, MIN_CONTENT_H));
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
