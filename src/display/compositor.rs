//! The software compositor: a z-ordered list of virtual windows blitted into one shared
//! framebuffer, with chrome and cursor drawn on top (plans.md §3.1).
//!
//! This module deliberately implements *mechanism only*. Where a window sits, which one is
//! focused, and how dragging feels are decided by the `desktop-interface` package through
//! the window-management API; the compositor just moves, raises and draws.

use crate::runtime::AppId;

use super::window::{HitZone, Rect, WindowId, WindowState};
use super::{rgb, Font, FrameBuffer, VirtualWindow, WindowFlags};

/// Colors and metrics for window chrome, supplied by `theme.toml`.
///
/// The palette is deliberately shaped like a Windows 95 / Motif one -- a face color plus
/// four bevel shades -- because that is the look the default theme reproduces, and a
/// beveled frame cannot be drawn from a single border color.
#[derive(Debug, Clone)]
pub struct ChromeTheme {
    pub title_bar_height: u32,
    pub border_width: u32,
    pub title_active: u32,
    /// Second stop of the title bar gradient. Set it equal to `title_active` for the
    /// flat original look; the default theme uses the later Plus!-style fade.
    pub title_active_2: u32,
    pub title_inactive: u32,
    pub title_inactive_2: u32,
    pub title_text_active: u32,
    pub title_text_inactive: u32,
    /// The gray of buttons, frames and panels.
    pub face: u32,
    /// Bevel shades, outermost first: white highlight, light, shadow, dark outline.
    pub highlight: u32,
    pub light: u32,
    pub shadow_edge: u32,
    pub dark: u32,
    pub button_glyph: u32,
    pub desktop_background: u32,
    /// Drop shadow under windows. Fully transparent disables it, which is what a strict
    /// Windows 95 reproduction wants.
    pub shadow: u32,
}

impl Default for ChromeTheme {
    fn default() -> Self {
        Self {
            title_bar_height: 18,
            border_width: 3,
            title_active: rgb(0x00, 0x00, 0x80),
            title_active_2: rgb(0x10, 0x60, 0xA8),
            title_inactive: rgb(0x80, 0x80, 0x80),
            title_inactive_2: rgb(0xB0, 0xB0, 0xB0),
            title_text_active: rgb(0xFF, 0xFF, 0xFF),
            title_text_inactive: rgb(0xD8, 0xD8, 0xD8),
            face: rgb(0xC0, 0xC0, 0xC0),
            highlight: rgb(0xFF, 0xFF, 0xFF),
            light: rgb(0xDF, 0xDF, 0xDF),
            shadow_edge: rgb(0x80, 0x80, 0x80),
            dark: rgb(0x00, 0x00, 0x00),
            button_glyph: rgb(0x00, 0x00, 0x00),
            desktop_background: rgb(0x00, 0x80, 0x80),
            shadow: 0x0000_0000,
        }
    }
}

/// Draw the classic two-tone raised or sunken bevel around a rectangle.
///
/// `out` is drawn as: outer top-left `a`, outer bottom-right `d`, inner top-left `b`,
/// inner bottom-right `c`. Swapping the pairs is what turns "raised" into "pressed",
/// which is the entire visual language of this style of interface.
pub fn draw_bevel(fb: &mut FrameBuffer, r: Rect, a: u32, b: u32, c: u32, d: u32) {
    let (x, y, w, h) = (r.x, r.y, r.w as i32, r.h as i32);
    if w < 2 || h < 2 {
        return;
    }
    // Outer.
    fb.draw_line(x, y, x + w - 1, y, a);
    fb.draw_line(x, y, x, y + h - 1, a);
    fb.draw_line(x, y + h - 1, x + w - 1, y + h - 1, d);
    fb.draw_line(x + w - 1, y, x + w - 1, y + h - 1, d);
    if w < 4 || h < 4 {
        return;
    }
    // Inner.
    fb.draw_line(x + 1, y + 1, x + w - 2, y + 1, b);
    fb.draw_line(x + 1, y + 1, x + 1, y + h - 2, b);
    fb.draw_line(x + 1, y + h - 2, x + w - 2, y + h - 2, c);
    fb.draw_line(x + w - 2, y + 1, x + w - 2, y + h - 2, c);
}

pub struct Compositor {
    /// Bottom to top. The last entry is the topmost window.
    windows: Vec<VirtualWindow>,
    next_id: WindowId,
    focused: Option<WindowId>,
    pub theme: ChromeTheme,
    /// Where the next window without an explicit position is placed.
    cascade: i32,
    /// The rectangle a maximized window fills. The shell narrows it to keep its taskbar
    /// uncovered; the core only defaults it to the whole screen.
    work_area: Rect,
    screen: (u32, u32),
}

impl Compositor {
    pub fn new(theme: ChromeTheme) -> Self {
        Self {
            windows: Vec::new(),
            next_id: 1,
            focused: None,
            theme,
            cascade: 0,
            work_area: Rect { x: 0, y: 0, w: 1, h: 1 },
            screen: (1, 1),
        }
    }

    pub fn create_window(
        &mut self,
        owner: AppId,
        title: impl Into<String>,
        w: u32,
        h: u32,
        flags: WindowFlags,
        screen: (u32, u32),
    ) -> WindowId {
        let id = self.next_id;
        self.next_id += 1;

        let mut window = VirtualWindow::new(id, owner, title.into(), w, h);
        window.flags = flags;

        if flags.decorated {
            // Cascade so a second window never lands exactly on top of the first.
            let step = 16;
            let margin = self.theme.title_bar_height as i32 + 4;
            let max_x = (screen.0 as i32 - w as i32 - 8).max(margin);
            let max_y = (screen.1 as i32 - h as i32 - 8).max(margin);
            window.x = (margin + self.cascade * step).min(max_x);
            window.y = (margin + self.cascade * step).min(max_y);
            self.cascade = (self.cascade + 1) % 8;
        }

        self.windows.push(window);
        self.enforce_layers();
        // An always-on-top overlay is chrome, not something the user switched to, so it
        // must not steal focus from whatever they were working in.
        if !flags.always_on_top {
            self.focused = Some(id);
        }
        id
    }

    /// Keep the three layers -- bottom (wallpaper), ordinary, top (panels) -- in order,
    /// preserving the relative order within each. Called after anything that reorders.
    fn enforce_layers(&mut self) {
        // `sort_by_key` is stable, so this only moves windows between layers.
        self.windows.sort_by_key(|w| {
            if w.flags.always_on_bottom {
                0
            } else if w.flags.always_on_top {
                2
            } else {
                1
            }
        });
    }

    /// Tell the compositor how big the screen is and how much of it is free for
    /// maximized windows. Called by the frame loop on every resolution change.
    pub fn set_screen(&mut self, w: u32, h: u32) {
        let old = self.screen;
        let (w, h) = (w.max(1), h.max(1));

        // Keep the shell's insets rather than its absolute rectangle: a taskbar that
        // reserved 28px at the bottom still wants 28px at the bottom of a taller screen.
        let right_inset = (old.0 as i32 - (self.work_area.x + self.work_area.w as i32)).max(0);
        let bottom_inset = (old.1 as i32 - (self.work_area.y + self.work_area.h as i32)).max(0);
        let left = self.work_area.x.clamp(0, w as i32);
        let top = self.work_area.y.clamp(0, h as i32);

        self.screen = (w, h);
        self.work_area = Rect {
            x: left,
            y: top,
            w: (w as i32 - left - right_inset).max(1) as u32,
            h: (h as i32 - top - bottom_inset).max(1) as u32,
        };
        self.reflow_maximized();
    }

    pub fn work_area(&self) -> Rect {
        self.work_area
    }

    pub fn screen(&self) -> (u32, u32) {
        self.screen
    }

    pub fn set_work_area(&mut self, rect: Rect) {
        self.work_area = Rect { w: rect.w.max(1), h: rect.h.max(1), ..rect };
        self.reflow_maximized();
    }

    /// Re-fit every maximized window after the work area moved. Without this a taskbar
    /// that appears after a window was maximized would cover it permanently.
    fn reflow_maximized(&mut self) {
        let (bar, border) = (self.theme.title_bar_height, self.theme.border_width);
        let area = self.work_area;
        for w in self.windows.iter_mut().filter(|w| w.state == WindowState::Maximized) {
            // Re-entering the state it is already in is a no-op, so drop to Normal first
            // without touching `restore`.
            w.state = WindowState::Normal;
            let saved = w.restore;
            w.set_state(WindowState::Maximized, area, bar, border);
            w.restore = saved;
        }
    }

    /// Put a window into a geometry state, using the current work area.
    pub fn set_state(&mut self, id: WindowId, state: WindowState) -> bool {
        let (bar, border, area) = (self.theme.title_bar_height, self.theme.border_width, self.work_area);
        let Some(w) = self.get_mut(id) else { return false };
        let changed = w.set_state(state, area, bar, border);
        if changed && state == WindowState::Minimized && self.focused == Some(id) {
            // Focus has to go somewhere the user can still see.
            self.focused = self
                .windows
                .iter()
                .rev()
                .find(|w| w.is_on_screen() && !w.flags.always_on_top)
                .map(|w| w.id);
        }
        changed
    }

    /// Which part of which window a screen point lands on, skipping one owner's windows
    /// the same way `window_at_excluding` does.
    pub fn hit_test(
        &self,
        x: i32,
        y: i32,
        skip_owner: Option<AppId>,
    ) -> Option<(WindowId, HitZone)> {
        let (bar, border) = (self.theme.title_bar_height, self.theme.border_width);
        self.windows
            .iter()
            .rev()
            .filter(|w| w.is_on_screen() && Some(w.owner) != skip_owner)
            .find_map(|w| w.hit_zone(x, y, bar, border).map(|zone| (w.id, zone)))
    }

    pub fn destroy_window(&mut self, id: WindowId) -> bool {
        let Some(pos) = self.windows.iter().position(|w| w.id == id) else {
            return false;
        };
        self.windows.remove(pos);
        if self.focused == Some(id) {
            self.focused = self.windows.last().map(|w| w.id);
        }
        true
    }

    pub fn destroy_windows_of(&mut self, owner: AppId) {
        self.windows.retain(|w| w.owner != owner);
        if self.focused.is_some_and(|id| self.get(id).is_none()) {
            self.focused = self.windows.last().map(|w| w.id);
        }
    }

    pub fn get(&self, id: WindowId) -> Option<&VirtualWindow> {
        self.windows.iter().find(|w| w.id == id)
    }

    pub fn get_mut(&mut self, id: WindowId) -> Option<&mut VirtualWindow> {
        self.windows.iter_mut().find(|w| w.id == id)
    }

    /// The first window belonging to an app. One app owns one window in practice, but the
    /// data model does not forbid more.
    pub fn window_of(&self, owner: AppId) -> Option<WindowId> {
        self.windows.iter().find(|w| w.owner == owner).map(|w| w.id)
    }

    pub fn windows(&self) -> &[VirtualWindow] {
        &self.windows
    }

    pub fn ids_bottom_to_top(&self) -> Vec<WindowId> {
        self.windows.iter().map(|w| w.id).collect()
    }

    pub fn focused(&self) -> Option<WindowId> {
        self.focused
    }

    pub fn focused_owner(&self) -> Option<AppId> {
        self.focused.and_then(|id| self.get(id)).map(|w| w.owner)
    }

    pub fn set_focus(&mut self, id: WindowId) -> bool {
        if self.get(id).is_some() {
            self.focused = Some(id);
            true
        } else {
            false
        }
    }

    /// Move a window to the top of the z-order.
    pub fn raise(&mut self, id: WindowId) -> bool {
        let Some(pos) = self.windows.iter().position(|w| w.id == id) else {
            return false;
        };
        let window = self.windows.remove(pos);
        self.windows.push(window);
        self.enforce_layers();
        true
    }

    pub fn lower(&mut self, id: WindowId) -> bool {
        let Some(pos) = self.windows.iter().position(|w| w.id == id) else {
            return false;
        };
        let window = self.windows.remove(pos);
        self.windows.insert(0, window);
        self.enforce_layers();
        true
    }

    /// Topmost visible window whose chrome-inclusive rect contains the point.
    ///
    /// `skip_owner` excludes one app's own windows. The shell passes itself: its taskbar
    /// surface covers the whole screen, so without this every hit test would answer
    /// "the shell" and it could never find the window the user actually clicked.
    pub fn window_at_excluding(
        &self,
        x: i32,
        y: i32,
        skip_owner: Option<AppId>,
    ) -> Option<WindowId> {
        let (bar, border) = (self.theme.title_bar_height, self.theme.border_width);
        self.windows
            .iter()
            .rev()
            .find(|w| {
                w.is_on_screen()
                    && Some(w.owner) != skip_owner
                    && w.outer_rect(bar, border).contains(x, y)
            })
            .map(|w| w.id)
    }

    pub fn window_at(&self, x: i32, y: i32) -> Option<WindowId> {
        self.window_at_excluding(x, y, None)
    }

    /// Draw every visible window, bottom to top, into `fb`.
    pub fn composite(&self, fb: &mut FrameBuffer, font: &Font) {
        fb.clear(self.theme.desktop_background);

        for window in self.windows.iter().filter(|w| w.is_on_screen()) {
            if window.flags.decorated {
                self.draw_chrome(fb, window, font, self.focused == Some(window.id));
            }
            fb.blit(&window.buffer, window.x, window.y);
        }
    }

    fn draw_chrome(&self, fb: &mut FrameBuffer, w: &VirtualWindow, font: &Font, active: bool) {
        let t = &self.theme;
        let (bar_h, border) = (t.title_bar_height, t.border_width);
        let outer = w.outer_rect(bar_h, border);

        // A drop shadow sells the stacking order in a flat theme. The Windows 95 theme
        // sets it fully transparent, which skips this entirely.
        if super::alpha_of(t.shadow) != 0 {
            fb.draw_rect(outer.x + 2, outer.y + 2, outer.w as i32, outer.h as i32, t.shadow, true);
        }

        // The frame: face-colored, raised.
        fb.draw_rect(outer.x, outer.y, outer.w as i32, outer.h as i32, t.face, true);
        draw_bevel(fb, outer, t.highlight, t.light, t.shadow_edge, t.dark);

        let bar = w.title_bar_rect(bar_h, border).expect("decorated window has a title bar");
        // Inset the bar so the frame's bevel stays visible around it.
        let bar = Rect {
            x: bar.x + border as i32,
            y: bar.y + border as i32,
            w: bar.w.saturating_sub(border * 2),
            h: bar.h.saturating_sub(1),
        };
        let (from, to) = if active {
            (t.title_active, t.title_active_2)
        } else {
            (t.title_inactive, t.title_inactive_2)
        };
        draw_h_gradient(fb, bar, from, to);

        let text_color = if active { t.title_text_active } else { t.title_text_inactive };
        let text_y = bar.y + (bar.h as i32 - font.cell_height() as i32) / 2;
        let (close, maximize, minimize) = w.button_rects(bar_h, border);
        let leftmost = minimize.or(maximize).or(close);

        // Clip the title so it can never run into the buttons.
        let available = leftmost
            .map(|c| (c.x - bar.x - 4).max(0) as u32)
            .unwrap_or(bar.w)
            .saturating_sub(2);
        let max_chars = (available / font.cell_width().max(1)) as usize;
        let title: String = w.title.chars().take(max_chars).collect();
        fb.draw_text(bar.x + 3, text_y, &title, text_color, font);

        if let Some(r) = minimize {
            self.draw_button(fb, r);
            // A short bar sitting on the button's floor.
            let y = r.y + r.h as i32 - 5;
            fb.draw_rect(r.x + 3, y, r.w as i32 - 7, 2, t.button_glyph, true);
        }
        if let Some(r) = maximize {
            self.draw_button(fb, r);
            if w.state == WindowState::Maximized {
                // "Restore" is two overlapping little windows.
                self.draw_mini_window(fb, Rect { x: r.x + 4, y: r.y + 2, w: r.w - 7, h: r.h - 7 });
                self.draw_mini_window(fb, Rect { x: r.x + 2, y: r.y + 5, w: r.w - 7, h: r.h - 7 });
            } else {
                self.draw_mini_window(fb, Rect { x: r.x + 2, y: r.y + 2, w: r.w - 5, h: r.h - 5 });
            }
        }
        if let Some(r) = close {
            self.draw_button(fb, r);
            // A hand-drawn X: the font's glyph is the wrong weight at this size.
            let (cx, cy) = (r.x + r.w as i32 / 2, r.y + r.h as i32 / 2);
            let arm = (r.w as i32 / 2 - 2).max(2);
            for d in 0..2 {
                fb.draw_line(cx - arm + d, cy - arm, cx + arm - 1 + d, cy + arm - 1, t.button_glyph);
                fb.draw_line(cx + arm - 1 + d, cy - arm, cx - arm + d, cy + arm - 1, t.button_glyph);
            }
        }
    }

    /// A raised face-colored square, the unit every button in this style is built from.
    fn draw_button(&self, fb: &mut FrameBuffer, r: Rect) {
        let t = &self.theme;
        fb.draw_rect(r.x, r.y, r.w as i32, r.h as i32, t.face, true);
        draw_bevel(fb, r, t.highlight, t.light, t.shadow_edge, t.dark);
    }

    /// The little title-barred rectangle inside the maximize button.
    fn draw_mini_window(&self, fb: &mut FrameBuffer, r: Rect) {
        if r.w < 3 || r.h < 3 {
            return;
        }
        let t = &self.theme;
        fb.draw_rect(r.x, r.y, r.w as i32, r.h as i32, t.face, true);
        fb.draw_rect(r.x, r.y, r.w as i32, r.h as i32, t.button_glyph, false);
        fb.draw_rect(r.x, r.y, r.w as i32, 2, t.button_glyph, true);
    }
}

/// Fill a rectangle with a left-to-right fade. Used for title bars; a single call with
/// `from == to` is the flat case and costs the same.
pub fn draw_h_gradient(fb: &mut FrameBuffer, r: Rect, from: u32, to: u32) {
    if r.w == 0 || r.h == 0 {
        return;
    }
    if from == to {
        fb.draw_rect(r.x, r.y, r.w as i32, r.h as i32, from, true);
        return;
    }
    let span = (r.w - 1).max(1) as f32;
    for col in 0..r.w {
        let f = col as f32 / span;
        let ch = |shift: u32| {
            let a = ((from >> shift) & 0xFF) as f32;
            let b = ((to >> shift) & 0xFF) as f32;
            ((a + (b - a) * f).round() as u32).min(255) << shift
        };
        let color = 0xFF00_0000 | ch(16) | ch(8) | ch(0);
        fb.draw_rect(r.x + col as i32, r.y, 1, r.h as i32, color, true);
    }
}

/// The built-in arrow cursor, drawn last so it is always on top.
///
/// `#` is the fill, `.` the outline; anything else is transparent.
const CURSOR: [&str; 16] = [
    "#...............",
    "##..............",
    "#.#.............",
    "#..#............",
    "#...#...........",
    "#....#..........",
    "#.....#.........",
    "#......#........",
    "#.......#.......",
    "#........#......",
    "#.....#####.....",
    "#..#..#.........",
    "#.#.#..#........",
    "##..#..#........",
    "#....#..#.......",
    ".....#..#.......",
];

pub fn draw_cursor(fb: &mut FrameBuffer, x: i32, y: i32, fill: u32, outline: u32) {
    for (row, line) in CURSOR.iter().enumerate() {
        for (col, ch) in line.chars().enumerate() {
            let color = match ch {
                '#' => outline,
                '.' => fill,
                _ => continue,
            };
            fb.draw_pixel(x + col as i32, y + row as i32, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comp() -> Compositor {
        Compositor::new(ChromeTheme::default())
    }

    #[test]
    fn raise_puts_a_window_on_top_of_the_z_order() {
        let mut c = comp();
        let a = c.create_window(0, "a", 40, 30, WindowFlags::default(), (320, 200));
        let b = c.create_window(1, "b", 40, 30, WindowFlags::default(), (320, 200));
        assert_eq!(c.ids_bottom_to_top(), vec![a, b]);
        c.raise(a);
        assert_eq!(c.ids_bottom_to_top(), vec![b, a]);
        c.lower(a);
        assert_eq!(c.ids_bottom_to_top(), vec![a, b]);
    }

    #[test]
    fn hit_testing_prefers_the_topmost_window() {
        let mut c = comp();
        let a = c.create_window(0, "a", 100, 100, WindowFlags::default(), (320, 200));
        let b = c.create_window(1, "b", 100, 100, WindowFlags::default(), (320, 200));
        let (bx, by) = {
            let w = c.get(b).unwrap();
            (w.x + 5, w.y + 5)
        };
        assert_eq!(c.window_at(bx, by), Some(b));
        c.raise(a);
        // `a` cascades to a different spot, so only test the shared region.
        let overlap = c.get(a).unwrap();
        let (ox, oy) = (overlap.x + 5, overlap.y + 5);
        assert_eq!(c.window_at(ox, oy), Some(a));
    }

    #[test]
    fn destroying_the_focused_window_moves_focus_to_the_new_top() {
        let mut c = comp();
        let a = c.create_window(0, "a", 40, 30, WindowFlags::default(), (320, 200));
        let b = c.create_window(1, "b", 40, 30, WindowFlags::default(), (320, 200));
        assert_eq!(c.focused(), Some(b));
        assert!(c.destroy_window(b));
        assert_eq!(c.focused(), Some(a));
    }

    #[test]
    fn destroying_an_app_removes_all_its_windows() {
        let mut c = comp();
        c.create_window(7, "a", 40, 30, WindowFlags::default(), (320, 200));
        c.create_window(7, "b", 40, 30, WindowFlags::default(), (320, 200));
        c.create_window(9, "c", 40, 30, WindowFlags::default(), (320, 200));
        c.destroy_windows_of(7);
        assert_eq!(c.windows().len(), 1);
        assert_eq!(c.focused_owner(), Some(9));
    }

    #[test]
    fn invisible_windows_are_not_hit_tested() {
        let mut c = comp();
        let a = c.create_window(0, "a", 100, 100, WindowFlags::default(), (320, 200));
        let (x, y) = {
            let w = c.get(a).unwrap();
            (w.x + 5, w.y + 5)
        };
        assert_eq!(c.window_at(x, y), Some(a));
        c.get_mut(a).unwrap().flags.visible = false;
        assert_eq!(c.window_at(x, y), None);
    }

    #[test]
    fn compositing_draws_window_content_at_its_screen_position() {
        let mut c = comp();
        let mut flags = WindowFlags::default();
        flags.decorated = false;
        let id = c.create_window(0, "a", 10, 10, flags, (320, 200));
        {
            let w = c.get_mut(id).unwrap();
            w.x = 20;
            w.y = 30;
            w.buffer.clear(rgb(0xFF, 0x00, 0x00));
        }
        let mut fb = FrameBuffer::new(320, 200);
        c.composite(&mut fb, &Font::builtin());
        assert_eq!(fb.get_pixel(20, 30), rgb(0xFF, 0x00, 0x00));
        assert_eq!(fb.get_pixel(19, 30), c.theme.desktop_background);
    }
}
