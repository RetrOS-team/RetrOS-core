//! The RetrOS API (plans.md §5) — implemented exactly once.
//!
//! Every function in §5's table is an inherent method on [`Kernel`] taking the calling
//! [`AppId`]. The Rust/Python/Lua binding modules do nothing but marshal arguments into
//! these calls, which is the mechanical guarantee behind §5's design rule: a capability
//! cannot exist in one language's SDK and not the others, because there is only one
//! implementation and the bindings are the only other place it appears.
//!
//! Permission checks live here too, not in the bindings, for the same reason.

#[cfg(feature = "lua")]
pub mod lua_bindings;
#[cfg(feature = "python")]
pub mod python_bindings;
#[cfg(feature = "wasm")]
pub mod rust_bindings;

use thiserror::Error;

use crate::display::window::{Rect, WindowId, WindowState};
use crate::display::{DrawOp, RecordedOp};
use crate::display::FrameBuffer;
use crate::fs::{Entry, FsError};
use crate::input::Button;
use crate::config::SystemConfig;
use crate::kernel::{Kernel, ScreenCmd};
use crate::runtime::{AppId, SpriteId};

#[derive(Debug, Error)]
pub enum ApiError {
    #[error("permission denied: this package needs `{0}` in its [permissions] table")]
    PermissionDenied(&'static str),
    #[error("this app has no window")]
    NoWindow,
    #[error("no such window: {0}")]
    NoSuchWindow(WindowId),
    #[error("no such package: {0}")]
    NoSuchPackage(String),
    #[error("no such sprite: {0}")]
    NoSuchSprite(SpriteId),
    #[error("invalid argument: {0}")]
    Invalid(String),
    #[error(transparent)]
    Fs(#[from] FsError),
    #[error("{0}")]
    Other(String),
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Description of a package, returned by `list_packages`.
#[derive(Debug, Clone)]
pub struct PackageInfo {
    pub id: String,
    pub name: String,
    pub version: String,
    pub kind: String,
    pub core: bool,
    pub running: bool,
}

/// A settings page contributed by one package.
#[derive(Debug, Clone)]
pub struct SettingsPage {
    pub package: String,
    pub title: String,
    /// Menu heading, or empty when `parent` places it instead.
    pub category: String,
    /// Package id this page nests under, or empty.
    pub parent: String,
    pub option_count: usize,
}

/// One control on a settings page.
#[derive(Debug, Clone)]
pub struct SettingsOption {
    pub key: String,
    pub label: String,
    pub kind: &'static str,
    pub value: String,
    pub default: String,
    pub choices: Vec<String>,
    pub help: String,
    pub min: i64,
    pub max: i64,
}

/// A start-menu entry, from a `.desktop` file.
#[derive(Debug, Clone)]
pub struct MenuEntry {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub package: String,
    pub args: String,
    pub icon: String,
    pub category: String,
    pub subcategory: String,
}

/// A running app, as seen by a task manager.
#[derive(Debug, Clone)]
pub struct AppStatus {
    pub id: AppId,
    pub package: String,
    pub name: String,
    pub title: String,
    pub language: &'static str,
    /// Frames it has been alive for.
    pub uptime_frames: u64,
    pub ticks: u64,
    /// Rolling average and worst case of one tick, in milliseconds. Everything runs on
    /// one thread, so this *is* the app's share of the frame.
    pub tick_ms: f64,
    pub tick_ms_peak: f64,
    /// A floor on resident size, not a total: interpreter heaps cannot be measured from
    /// here, so this counts only what the kernel holds on the app's behalf.
    pub bytes: u64,
    pub window: WindowId,
    pub is_service: bool,
}

/// A service and what it is doing.
#[derive(Debug, Clone)]
pub struct ServiceInfo {
    pub package: String,
    pub description: String,
    pub state: &'static str,
    pub enabled: bool,
    pub restart: &'static str,
    pub restarts: u32,
    pub last_error: String,
}

/// A window as seen through the window-management API.
#[derive(Debug, Clone, Copy)]
pub struct WindowInfo {
    pub id: WindowId,
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
    pub focused: bool,
    pub visible: bool,
    /// `"normal"`, `"minimized"` or `"maximized"`.
    pub state: &'static str,
    pub minimizable: bool,
    pub maximizable: bool,
    pub always_on_top: bool,
    /// Pinned below every ordinary window: a wallpaper rather than something the user
    /// switches to. A taskbar has no business listing it.
    pub always_on_bottom: bool,
}

impl Kernel {
    // ---------------------------------------------------------------- input --

    fn input_allowed(&self, app: AppId) -> bool {
        self.can_read_input(app)
    }

    pub fn api_key_down(&self, app: AppId, key: &str) -> bool {
        self.input_allowed(app) && self.input.key_down(key)
    }

    pub fn api_key_pressed(&self, app: AppId, key: &str) -> bool {
        self.input_allowed(app) && self.input.key_pressed(key)
    }

    pub fn api_key_released(&self, app: AppId, key: &str) -> bool {
        self.input_allowed(app) && self.input.key_released(key)
    }

    pub fn api_text_input(&self, app: AppId) -> String {
        if self.input_allowed(app) { self.input.text_input().to_owned() } else { String::new() }
    }

    /// Mouse position in the app's own window coordinates.
    ///
    /// Apps never learn where their window sits on screen, so the pointer is translated
    /// into local space — the same coordinate system the drawing calls use. An app with
    /// no window, or one that may not read input, sees `(-1, -1)`.
    pub fn api_mouse_pos(&self, app: AppId) -> (i32, i32) {
        if !self.input_allowed(app) {
            return (-1, -1);
        }
        let (mx, my) = self.input.mouse_pos();
        match self.window_of(app).and_then(|w| self.compositor.get(w)) {
            Some(window) => window.to_local(mx, my),
            // A windowless app with global_input (the shell) gets screen coordinates.
            None => (mx, my),
        }
    }

    pub fn api_mouse_button_down(&self, app: AppId, button: &str) -> bool {
        self.input_allowed(app)
            && Button::parse(button).is_some_and(|b| self.input.mouse_button_down(b))
    }

    pub fn api_mouse_button_pressed(&self, app: AppId, button: &str) -> bool {
        self.input_allowed(app)
            && Button::parse(button).is_some_and(|b| self.input.mouse_button_pressed(b))
    }

    pub fn api_mouse_button_released(&self, app: AppId, button: &str) -> bool {
        self.input_allowed(app)
            && Button::parse(button).is_some_and(|b| self.input.mouse_button_released(b))
    }

    pub fn api_mouse_wheel(&self, app: AppId) -> f64 {
        if self.input_allowed(app) { self.input.wheel() as f64 } else { 0.0 }
    }

    // ----------------------------------------------------------------- time --

    pub fn api_now_unix(&self) -> u64 {
        self.clock.now_unix()
    }

    pub fn api_now_iso8601(&self) -> String {
        self.clock.now_iso8601()
    }

    pub fn api_uptime_ms(&self) -> u64 {
        self.clock.uptime_ms()
    }

    pub fn api_frame_count(&self) -> u64 {
        self.clock.frame()
    }

    pub fn api_delta_time(&self) -> f64 {
        self.clock.delta()
    }

    /// Skip the next `frames` ticks (plans.md §3.3).
    ///
    /// This is the *only* form of sleeping RetrOS offers, in every language. A real
    /// blocking sleep inside an embedded interpreter would stall the single frame loop
    /// and freeze the whole desktop, not just the sleeping app.
    pub fn api_sleep_frames(&mut self, app: AppId, frames: u64) {
        let wake = self.clock.frame().saturating_add(frames.min(60 * 60 * 24));
        if let Some(info) = self.app_mut(app) {
            info.wake_at_frame = wake;
        }
    }

    // --------------------------------------------------------------- random --

    pub fn api_rand_seed(&mut self, app: AppId, seed: u64) {
        if let Some(info) = self.app_mut(app) {
            info.rng.reseed(seed);
        }
    }

    pub fn api_rand_int(&mut self, app: AppId, min: i64, max: i64) -> i64 {
        self.app_mut(app).map_or(0, |info| info.rng.int(min, max))
    }

    pub fn api_rand_float(&mut self, app: AppId) -> f64 {
        self.app_mut(app).map_or(0.0, |info| info.rng.float())
    }

    // -------------------------------------------------------------- display --

    /// Run `f` against this app's window buffer, with the app's current clip applied.
    fn with_buffer<T>(&mut self, app: AppId, f: impl FnOnce(&mut FrameBuffer) -> T) -> ApiResult<T> {
        let window_id = self.window_of(app).ok_or(ApiError::NoWindow)?;
        let clip = self.app(app).and_then(|a| a.clip_stack.last().copied());
        let window = self.compositor.get_mut(window_id).ok_or(ApiError::NoWindow)?;
        match clip {
            Some(r) => window.buffer.reset_clip_to(r.x, r.y, r.w, r.h),
            None => window.buffer.reset_clip(),
        }
        let out = f(&mut window.buffer);
        window.buffer.reset_clip();
        Ok(out)
    }

    /// The clip an operation issued right now would be drawn under.
    fn current_clip(&self, app: AppId) -> Rect {
        if let Some(r) = self.app(app).and_then(|a| a.clip_stack.last().copied()) {
            return r;
        }
        let (w, h) = self
            .window_of(app)
            .and_then(|id| self.compositor.get(id))
            .map(|win| (win.width(), win.height()))
            .unwrap_or((0, 0));
        Rect { x: 0, y: 0, w, h }
    }

    /// Draw now, or record for later if the app has selected a layer.
    ///
    /// This is the single gate every drawing call goes through, which is what makes
    /// layering a property of the engine rather than something each package reimplements.
    fn emit(&mut self, app: AppId, op: DrawOp) -> ApiResult<()> {
        let layer = self.app(app).map(|a| a.layer).unwrap_or(0);
        if layer == 0 {
            let font = self.font.clone();
            let sprites = self.app(app).map(|a| a.sprites.clone()).unwrap_or_default();
            return self.with_buffer(app, |b| op.apply(b, &font, &sprites));
        }

        // A layer that grows without bound is a leaking app, not a drawing: cap it and
        // drop the excess rather than letting one frame exhaust memory.
        const MAX_OPS_PER_LAYER: usize = 100_000;
        let clip = self.current_clip(app);
        let info = self.app_mut(app).ok_or(ApiError::NoWindow)?;
        let ops = info.layers.entry(layer).or_default();
        if ops.len() < MAX_OPS_PER_LAYER {
            ops.push(RecordedOp { clip, op });
        }
        Ok(())
    }

    /// Confine drawing to a rectangle, in window coordinates.
    ///
    /// Nested clips intersect, so a pane can never draw outside its parent. The stack is
    /// emptied at the end of every tick: an app that forgets to pop cannot leave the next
    /// frame drawing into a sliver.
    pub fn api_clip_push(&mut self, app: AppId, x: i32, y: i32, w: u32, h: u32) -> ApiResult<()> {
        const MAX_DEPTH: usize = 64;
        let current = self.current_clip(app);
        let info = self.app_mut(app).ok_or(ApiError::NoWindow)?;
        if info.clip_stack.len() >= MAX_DEPTH {
            return Err(ApiError::Invalid("clip stack is too deep".into()));
        }
        // Intersect with what is already in force.
        let x0 = x.max(current.x);
        let y0 = y.max(current.y);
        let x1 = (x + w as i32).min(current.x + current.w as i32);
        let y1 = (y + h as i32).min(current.y + current.h as i32);
        info.clip_stack.push(Rect {
            x: x0,
            y: y0,
            w: (x1 - x0).max(0) as u32,
            h: (y1 - y0).max(0) as u32,
        });
        Ok(())
    }

    pub fn api_clip_pop(&mut self, app: AppId) -> ApiResult<()> {
        let info = self.app_mut(app).ok_or(ApiError::NoWindow)?;
        info.clip_stack.pop();
        Ok(())
    }

    pub fn api_clip_reset(&mut self, app: AppId) -> ApiResult<()> {
        let info = self.app_mut(app).ok_or(ApiError::NoWindow)?;
        info.clip_stack.clear();
        Ok(())
    }

    /// The clip in force, as `(x, y, w, h)`.
    pub fn api_clip_rect(&self, app: AppId) -> (i32, i32, u32, u32) {
        let r = self.current_clip(app);
        (r.x, r.y, r.w, r.h)
    }

    /// Select the layer subsequent drawing goes to.
    ///
    /// 0 draws immediately, as it always has. Anything higher is recorded and replayed
    /// after the tick, in ascending layer order -- which is how a drop-down or a modal
    /// dialog lands above widgets that are declared after it.
    pub fn api_layer(&mut self, app: AppId, layer: u32) -> ApiResult<()> {
        const MAX_LAYER: u32 = 64;
        if layer > MAX_LAYER {
            return Err(ApiError::Invalid(format!("layer must be 0..={MAX_LAYER}")));
        }
        let info = self.app_mut(app).ok_or(ApiError::NoWindow)?;
        info.layer = layer;
        Ok(())
    }

    pub fn api_current_layer(&self, app: AppId) -> u32 {
        self.app(app).map(|a| a.layer).unwrap_or(0)
    }

    /// Replay this app's deferred layers into its window, then reset its draw state.
    ///
    /// Called by the frame loop the moment a tick returns, so an app cannot see a
    /// half-flushed window and cannot carry a clip or a layer selection into the next
    /// frame.
    pub fn flush_layers(&mut self, app: AppId) {
        let (layers, sprites) = match self.app_mut(app) {
            Some(info) => {
                info.clip_stack.clear();
                info.layer = 0;
                (std::mem::take(&mut info.layers), info.sprites.clone())
            }
            None => return,
        };
        if layers.is_empty() {
            return;
        }
        let font = self.font.clone();
        let Some(window_id) = self.window_of(app) else { return };
        let Some(window) = self.compositor.get_mut(window_id) else { return };
        for (_, ops) in layers {
            crate::display::draw::replay(&ops, &mut window.buffer, &font, &sprites);
        }
    }

    pub fn api_clear(&mut self, app: AppId, color: u32) -> ApiResult<()> {
        self.emit(app, DrawOp::Clear { color })
    }

    pub fn api_draw_pixel(&mut self, app: AppId, x: i32, y: i32, color: u32) -> ApiResult<()> {
        self.emit(app, DrawOp::Pixel { x, y, color })
    }

    pub fn api_draw_rect(
        &mut self,
        app: AppId,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: u32,
        filled: bool,
    ) -> ApiResult<()> {
        self.emit(app, DrawOp::Rect { x, y, w, h, color, filled })
    }

    pub fn api_draw_line(
        &mut self,
        app: AppId,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: u32,
    ) -> ApiResult<()> {
        self.emit(app, DrawOp::Line { x0, y0, x1, y1, color })
    }

    pub fn api_draw_text(
        &mut self,
        app: AppId,
        x: i32,
        y: i32,
        text: &str,
        color: u32,
    ) -> ApiResult<()> {
        self.emit(app, DrawOp::Text { x, y, text: text.to_owned(), color })
    }

    /// Size of a string in pixels, so apps can centre and wrap text themselves.
    pub fn api_text_size(&self, text: &str) -> (u32, u32) {
        self.font.measure(text)
    }

    /// Load a PNG from the package's own directory and return a handle.
    pub fn api_load_sprite(&mut self, app: AppId, path: &str) -> ApiResult<SpriteId> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        let full = info.asset_path(path).map_err(|e| ApiError::Invalid(e.to_string()))?;
        let bytes = std::fs::read(&full)
            .map_err(|e| ApiError::Other(format!("reading {}: {e}", full.display())))?;
        let img = image::load_from_memory(&bytes)
            .map_err(|e| ApiError::Other(format!("decoding {}: {e}", full.display())))?
            .to_rgba8();

        let (w, h) = img.dimensions();
        let mut sprite = FrameBuffer::new(w, h);
        for (x, y, px) in img.enumerate_pixels() {
            let [r, g, b, a] = px.0;
            sprite.set_pixel(
                x as i32,
                y as i32,
                ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
            );
        }

        let info = self.app_mut(app).ok_or(ApiError::NoWindow)?;
        info.sprites.push(sprite);
        Ok((info.sprites.len() - 1) as SpriteId)
    }

    pub fn api_sprite_size(&self, app: AppId, sprite: SpriteId) -> ApiResult<(u32, u32)> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        let s = info
            .sprites
            .get(sprite as usize)
            .ok_or(ApiError::NoSuchSprite(sprite))?;
        Ok((s.width(), s.height()))
    }

    pub fn api_draw_sprite(
        &mut self,
        app: AppId,
        x: i32,
        y: i32,
        sprite: SpriteId,
    ) -> ApiResult<()> {
        // Checked here rather than at replay time: an unknown sprite id is a bug in the
        // caller, and it should hear about it on the call that made it.
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if info.sprites.get(sprite as usize).is_none() {
            return Err(ApiError::NoSuchSprite(sprite));
        }
        self.emit(app, DrawOp::Sprite { sprite, x, y })
    }

    /// The whole screen's size in logical pixels.
    pub fn api_screen_size(&self) -> (u32, u32) {
        self.screen
    }

    /// This app's own window id, or `0` if it has none.
    ///
    /// Needed by any package that also uses the window-management API: without it the
    /// shell cannot tell its own surface apart from the windows it is managing.
    pub fn api_window_id(&self, app: AppId) -> WindowId {
        self.window_of(app).unwrap_or(0)
    }

    /// This app's own drawable area.
    pub fn api_window_size(&self, app: AppId) -> ApiResult<(u32, u32)> {
        let window = self
            .window_of(app)
            .and_then(|w| self.compositor.get(w))
            .ok_or(ApiError::NoWindow)?;
        Ok((window.width(), window.height()))
    }

    // --------------------------------------------------------------- window --

    pub fn api_set_title(&mut self, app: AppId, title: &str) -> ApiResult<()> {
        let window_id = self.window_of(app).ok_or(ApiError::NoWindow)?;
        let window = self.compositor.get_mut(window_id).ok_or(ApiError::NoWindow)?;
        window.title = title.chars().take(128).collect();
        Ok(())
    }

    pub fn api_resize(&mut self, app: AppId, w: u32, h: u32) -> ApiResult<()> {
        let window_id = self.window_of(app).ok_or(ApiError::NoWindow)?;
        let window = self.compositor.get_mut(window_id).ok_or(ApiError::NoWindow)?;
        window.resize(w, h);
        Ok(())
    }

    pub fn api_request_focus(&mut self, app: AppId) -> ApiResult<()> {
        let window_id = self.window_of(app).ok_or(ApiError::NoWindow)?;
        self.compositor.raise(window_id);
        self.compositor.set_focus(window_id);
        Ok(())
    }

    pub fn api_close(&mut self, app: AppId) {
        self.request_close(app);
    }

    /// Move this app's own window. Needs no permission: it is the app's window.
    pub fn api_move(&mut self, app: AppId, x: i32, y: i32) -> ApiResult<()> {
        let window_id = self.window_of(app).ok_or(ApiError::NoWindow)?;
        let window = self.compositor.get_mut(window_id).ok_or(ApiError::NoWindow)?;
        window.x = x;
        window.y = y;
        Ok(())
    }

    /// Minimize, maximize or restore this app's own window.
    ///
    /// Apps get this for free because they can already resize themselves; the shell
    /// needs the `window_manager` version to do it to *someone else's* window.
    pub fn api_set_window_state(&mut self, app: AppId, state: &str) -> ApiResult<()> {
        let want = WindowState::parse(state)
            .ok_or_else(|| ApiError::Invalid(format!("unknown window state {state:?}")))?;
        let window_id = self.window_of(app).ok_or(ApiError::NoWindow)?;
        if self.compositor.set_state(window_id, want) {
            Ok(())
        } else {
            Err(ApiError::Invalid(format!("this window cannot be {}", want.as_str())))
        }
    }

    pub fn api_window_state(&self, app: AppId) -> ApiResult<&'static str> {
        let window = self
            .window_of(app)
            .and_then(|w| self.compositor.get(w))
            .ok_or(ApiError::NoWindow)?;
        Ok(window.state.as_str())
    }

    /// The area free of panels, in screen coordinates. Readable by anyone: an app that
    /// wants to place itself sensibly should not need a privileged permission to do it.
    pub fn api_work_area(&self) -> (i32, i32, u32, u32) {
        let r = self.compositor.work_area();
        (r.x, r.y, r.w, r.h)
    }

    // ------------------------------------------------------- direct to screen --
    //
    // Not in plans.md §5. Some packages -- a wallpaper, an on-screen display, a window
    // manager drawing a drag outline -- need to paint outside any window. Doing it from
    // inside a tick is impossible (the compositor has not run yet), so these calls
    // record commands that the frame loop replays after compositing.

    fn require_screen(&self, app: AppId) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if info.manifest.permissions.direct_screen {
            Ok(())
        } else {
            Err(ApiError::PermissionDenied("direct_screen"))
        }
    }

    /// How many commands one frame may record. A runaway loop should slow the machine
    /// down, not exhaust its memory.
    const MAX_SCREEN_CMDS: usize = 100_000;

    fn record(&mut self, app: AppId, cmd: ScreenCmd) -> ApiResult<()> {
        self.require_screen(app)?;
        if self.screen_cmds.len() < Self::MAX_SCREEN_CMDS {
            self.screen_cmds.push(cmd);
        }
        Ok(())
    }

    pub fn api_screen_pixel(&mut self, app: AppId, x: i32, y: i32, color: u32) -> ApiResult<()> {
        self.record(app, ScreenCmd::Pixel { x, y, color })
    }

    pub fn api_screen_rect(
        &mut self,
        app: AppId,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: u32,
        filled: bool,
    ) -> ApiResult<()> {
        self.record(app, ScreenCmd::Rect { x, y, w, h, color, filled })
    }

    pub fn api_screen_line(
        &mut self,
        app: AppId,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
        color: u32,
    ) -> ApiResult<()> {
        self.record(app, ScreenCmd::Line { x0, y0, x1, y1, color })
    }

    pub fn api_screen_text(
        &mut self,
        app: AppId,
        x: i32,
        y: i32,
        text: &str,
        color: u32,
    ) -> ApiResult<()> {
        self.record(app, ScreenCmd::Text { x, y, text: text.to_owned(), color })
    }

    pub fn api_screen_sprite(
        &mut self,
        app: AppId,
        sprite: SpriteId,
        x: i32,
        y: i32,
    ) -> ApiResult<()> {
        self.record(app, ScreenCmd::Sprite { owner: app, sprite, x, y })
    }

    // ------------------------------------------------------------------- fs --

    pub fn api_fs_read(&self, app: AppId, path: &str) -> ApiResult<Vec<u8>> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.read(path)?)
    }

    pub fn api_fs_write(&self, app: AppId, path: &str, bytes: &[u8]) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.write(path, bytes)?)
    }

    pub fn api_fs_list(&self, app: AppId, dir: &str) -> ApiResult<Vec<Entry>> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.list(dir)?)
    }

    pub fn api_fs_delete(&self, app: AppId, path: &str) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.delete(path)?)
    }

    pub fn api_fs_mkdir(&self, app: AppId, path: &str) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.mkdir(path)?)
    }

    /// Move or rename inside the sandbox. Both ends are resolved, so this can neither
    /// push a file out of the sandbox nor pull one in.
    pub fn api_fs_rename(&self, app: AppId, from: &str, to: &str) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.rename(from, to)?)
    }

    pub fn api_fs_copy(&self, app: AppId, from: &str, to: &str) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.copy(from, to)?)
    }

    /// Metadata for one path, or `None` when nothing is there.
    pub fn api_fs_stat(&self, app: AppId, path: &str) -> ApiResult<Option<Entry>> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        Ok(info.sandbox.stat(path)?)
    }

    pub fn api_fs_exists(&self, app: AppId, path: &str) -> bool {
        self.app(app).is_some_and(|info| info.sandbox.exists(path))
    }

    // --------------------------------------------------------------- memory --

    fn package_id_of(&self, app: AppId) -> ApiResult<String> {
        Ok(self.app(app).ok_or(ApiError::NoWindow)?.package_id.clone())
    }

    pub fn api_mem_get(&self, app: AppId, key: &str) -> Option<String> {
        let info = self.app(app)?;
        self.memory.get(&info.package_id, key).map(str::to_owned)
    }

    pub fn api_mem_set(&mut self, app: AppId, key: &str, value: &str) -> ApiResult<()> {
        let package = self.package_id_of(app)?;
        if self.memory.set(&package, key, value) {
            Ok(())
        } else {
            Err(ApiError::Invalid("value is too large for the memory store".into()))
        }
    }

    pub fn api_mem_keys(&self, app: AppId) -> Vec<String> {
        self.app(app).map(|i| self.memory.keys(&i.package_id)).unwrap_or_default()
    }

    /// Shared memory is readable by everyone (plans.md §3.6).
    pub fn api_mem_get_shared(&self, key: &str) -> Option<String> {
        self.memory.get_shared(key).map(str::to_owned)
    }

    pub fn api_mem_set_shared(&mut self, app: AppId, key: &str, value: &str) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if !info.manifest.permissions.shared_mem_write {
            return Err(ApiError::PermissionDenied("shared_mem_write"));
        }
        if self.memory.set_shared(key, value) {
            Ok(())
        } else {
            Err(ApiError::Invalid("value is too large for the memory store".into()))
        }
    }

    pub fn api_mem_shared_keys(&self) -> Vec<String> {
        self.memory.shared_keys()
    }

    // --------------------------------------------------------------- system --

    pub fn api_list_packages(&self) -> Vec<PackageInfo> {
        self.registry
            .iter()
            .map(|p| PackageInfo {
                id: p.id().to_owned(),
                name: p.manifest.display_name().to_owned(),
                version: p.manifest.package.version.clone(),
                kind: p.kind().as_str().to_owned(),
                core: p.is_core(),
                running: self.app_by_package(p.id()).is_some(),
            })
            .collect()
    }

    /// Ask the engine to start another package (plans.md §5, §4.3).
    ///
    /// Queued rather than immediate: loading an interpreter while the caller's own
    /// interpreter is mid-tick is exactly the kind of re-entrancy that turns into a
    /// borrow panic. The frame loop drains the queue between ticks.
    pub fn api_launch_package(&mut self, app: AppId, package_id: &str, args: &str) -> ApiResult<()> {
        let package = self
            .registry
            .get(package_id)
            .ok_or_else(|| ApiError::NoSuchPackage(package_id.to_owned()))?;
        if !package.kind().is_app() {
            return Err(ApiError::Invalid(format!(
                "{package_id} is a {} package and cannot be launched",
                package.kind()
            )));
        }
        self.request_launch(package_id.to_owned(), args.to_owned(), app);
        Ok(())
    }

    /// The launch arguments this app was started with.
    pub fn api_args(&self, app: AppId) -> String {
        self.app(app).map(|i| i.args.clone()).unwrap_or_default()
    }

    pub fn api_package_id(&self, app: AppId) -> String {
        self.app(app).map(|i| i.package_id.clone()).unwrap_or_default()
    }

    /// Run `rospm` and return its combined output.
    ///
    /// plans.md §4.3 wants the in-RetrOS `console` package to be able to drive the
    /// package manager, and a sandboxed app cannot spawn processes. This is the narrow,
    /// permission-gated hole that allows exactly that and nothing else:
    ///
    ///   * the executable is always the `rospm` binary sitting next to `retros`, never
    ///     something the caller names;
    ///   * arguments are passed as a real argv with no shell involved, so there is no
    ///     quoting or injection surface;
    ///   * it requires `permissions.package_manager`, which only `console` declares.
    ///
    /// It is still a genuine privilege escalation — `rospm` installs software — so it is
    /// listed alongside the other sensitive permissions in `rospm`'s install prompt.
    pub fn api_rospm(&mut self, app: AppId, args: &[String]) -> ApiResult<String> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if !info.manifest.permissions.package_manager {
            return Err(ApiError::PermissionDenied("package_manager"));
        }

        let binary = std::env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(|dir| dir.join(rospm_binary_name())))
            .filter(|p| p.exists())
            .ok_or_else(|| {
                ApiError::Other("the rospm binary was not found next to retros".into())
            })?;

        let output = std::process::Command::new(binary)
            .args(args)
            .arg("--root")
            .arg(&self.paths.root)
            // rospm prompts for confirmation on installs; from inside RetrOS there is no
            // terminal to answer on, so it must never wait for one.
            .arg("--non-interactive")
            .output()
            .map_err(|e| ApiError::Other(format!("running rospm: {e}")))?;

        let mut text = String::from_utf8_lossy(&output.stdout).into_owned();
        let errors = String::from_utf8_lossy(&output.stderr);
        if !errors.trim().is_empty() {
            text.push_str(&errors);
        }

        // rospm may have added or removed a package, so what the launcher and the
        // settings app can see has changed. Nothing else in the process would notice.
        self.registry = crate::registry::Registry::scan(&self.paths.packages, &self.paths.user_packages);
        self.rescan_entries();

        Ok(text)
    }

    /// End this app.
    ///
    /// It used to stop the whole system, with no permission check -- which made the
    /// `power` permission a formality, since any package could shut RetrOS down by
    /// calling the older name. `exit` now means what it means in every other system:
    /// this program is done. `shutdown()`, behind `power`, stops the machine.
    pub fn api_exit(&mut self, app: AppId) {
        self.request_close(app);
    }

    /// Write a line to the host's stderr, tagged with the package id.
    pub fn api_log(&self, app: AppId, message: &str) {
        let id = self.app(app).map(|i| i.package_id.as_str()).unwrap_or("?");
        eprintln!("[{id}] {message}");
    }

    // ------------------------------------------------------------- settings --
    //
    // Not in plans.md; see settings.rs for why packages declare a schema rather than
    // drawing their own page. A package always reads and writes its *own* settings; the
    // settings app needs `settings_write` to touch anyone else's.

    /// The schema for one page, including the synthetic one the engine contributes for
    /// its own configuration (`SystemConfig::SETTINGS_ID`). Owned rather than borrowed,
    /// because that one is built on demand from what this install actually has.
    fn schema_of(&self, package_id: &str) -> ApiResult<crate::settings::SettingsSection> {
        if package_id == SystemConfig::SETTINGS_ID {
            let themes = crate::config::ThemeConfig::available(&self.paths.user_config);
            let profiles: Vec<String> = self
                .registry
                .by_kind(crate::manifest::Kind::Profile)
                .map(|p| p.manifest.id().to_owned())
                .collect();
            // Only packages that could plausibly *be* a shell: anything runnable that
            // asks for the window-manager permission.
            let shells: Vec<String> = self
                .registry
                .iter()
                .filter(|p| p.kind().is_app() && p.manifest.permissions.window_manager)
                .map(|p| p.manifest.id().to_owned())
                .collect();
            return Ok(SystemConfig::settings_schema(&themes, &profiles, &shells));
        }
        self.registry
            .get(package_id)
            .map(|p| p.manifest.settings.clone())
            .ok_or_else(|| ApiError::NoSuchPackage(package_id.to_owned()))
    }

    /// One of this package's own settings.
    pub fn api_setting(&mut self, app: AppId, key: &str) -> ApiResult<String> {
        let id = self.api_package_id(app);
        let schema = self.schema_of(&id)?;
        Ok(self.settings.get(&id, &schema, key))
    }

    pub fn api_setting_set(&mut self, app: AppId, key: &str, value: &str) -> ApiResult<String> {
        let id = self.api_package_id(app);
        self.write_setting(&id, key, value)
    }

    /// Every page the settings app should render, in menu order.
    pub fn api_settings_pages(&self) -> Vec<SettingsPage> {
        let mut pages: Vec<SettingsPage> = std::iter::once(SettingsPage {
            package: SystemConfig::SETTINGS_ID.to_owned(),
            title: "RetrOS".to_owned(),
            category: "System".to_owned(),
            parent: String::new(),
            option_count: 0,
        })
        .chain(
            self.registry
            .iter()
            .filter(|p| !p.manifest.settings.is_empty())
            .map(|p| {
                let s = &p.manifest.settings;
                SettingsPage {
                    package: p.manifest.id().to_owned(),
                    title: if s.title.is_empty() {
                        p.manifest.display_name().to_owned()
                    } else {
                        s.title.clone()
                    },
                    category: s.category.clone(),
                    parent: s.parent.clone(),
                    option_count: s.options.len(),
                }
            }),
        )
        .collect();

        // The engine's own page is built on demand; fill in its option count here rather
        // than constructing the whole schema twice.
        if let Ok(schema) = self.schema_of(SystemConfig::SETTINGS_ID) {
            if let Some(page) = pages.first_mut() {
                page.option_count = schema.options.len();
            }
        }
        pages.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.title.cmp(&b.title)));
        pages
    }

    /// One page's controls, each carrying its current value.
    pub fn api_settings_options(&mut self, package_id: &str) -> ApiResult<Vec<SettingsOption>> {
        let schema = self.schema_of(package_id)?;
        let values = if package_id == SystemConfig::SETTINGS_ID {
            // The engine's values live in system.toml, not in the per-package store.
            schema
                .options
                .iter()
                .filter_map(|o| Some((o.key.clone(), self.config.get_field(&o.key)?)))
                .collect()
        } else {
            self.settings.all(package_id, &schema)
        };
        Ok(schema
            .options
            .iter()
            .map(|o| SettingsOption {
                key: o.key.clone(),
                label: o.label().to_owned(),
                kind: o.kind.as_str(),
                value: values.get(&o.key).cloned().unwrap_or_else(|| o.default.clone()),
                default: o.default.clone(),
                choices: o.choices.clone(),
                help: o.help.clone(),
                min: o.min.unwrap_or(i64::MIN),
                max: o.max.unwrap_or(i64::MAX),
            })
            .collect())
    }

    pub fn api_settings_get(&mut self, package_id: &str, key: &str) -> ApiResult<String> {
        if package_id == SystemConfig::SETTINGS_ID {
            return Ok(self.config.get_field(key).unwrap_or_default());
        }
        let schema = self.schema_of(package_id)?;
        Ok(self.settings.get(package_id, &schema, key))
    }

    /// Change another package's setting. Requires `settings_write`.
    pub fn api_settings_set(
        &mut self,
        app: AppId,
        package_id: &str,
        key: &str,
        value: &str,
    ) -> ApiResult<String> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        // Writing your own settings never needs the permission.
        if info.package_id != package_id && !info.manifest.permissions.settings_write {
            return Err(ApiError::PermissionDenied("settings_write"));
        }
        self.write_setting(package_id, key, value)
    }

    /// Store a value and tell the owning package, if it is running, that it changed.
    /// Without the notification a live setting would only take effect on next launch.
    fn write_setting(&mut self, package_id: &str, key: &str, value: &str) -> ApiResult<String> {
        let schema = self.schema_of(package_id)?;

        // The engine's own settings are validated by the same schema machinery, then
        // written to system.toml rather than to the per-package store -- otherwise the
        // file the user edits by hand and the file the settings app writes would be two
        // different files claiming the same thing.
        if package_id == SystemConfig::SETTINGS_ID {
            let def = schema
                .get(key)
                .ok_or_else(|| ApiError::Invalid(format!("no system setting called {key:?}")))?;
            let stored = def.validate(value).map_err(|e| ApiError::Invalid(format!("{key}: {e}")))?;
            if !self.config.set_field(key, &stored) {
                return Err(ApiError::Invalid(format!("{key} cannot be set")));
            }
            crate::config::write_toml(&self.paths.system_toml(), &self.config)
                .map_err(|e| ApiError::Other(format!("saving system.toml: {e:#}")))?;
            // Frame rate is the one field that means something before the next boot.
            self.publish_system();
            return Ok(stored);
        }

        let stored = self
            .settings
            .set(package_id, &schema, key, value)
            .map_err(|e| ApiError::Invalid(format!("{e:#}")))?;

        if let Some(target) = self.app_by_package(package_id).map(|a| a.id) {
            self.post_event(target, "setting", &format!("{key}\t{stored}"));
        }
        Ok(stored)
    }

    // ----------------------------------------------------------- menu entries --

    pub fn api_menu_entries(&self) -> Vec<MenuEntry> {
        self.entries
            .visible()
            .map(|e| MenuEntry {
                id: e.id.clone(),
                name: e.name.clone(),
                comment: e.comment.clone(),
                package: e.package.clone(),
                args: e.args.clone(),
                icon: e.icon.clone(),
                category: e.category().to_owned(),
                subcategory: e.subcategory().unwrap_or_default().to_owned(),
            })
            .collect()
    }

    /// Launch what a menu entry points at, arguments included.
    pub fn api_launch_entry(&mut self, app: AppId, entry_id: &str) -> ApiResult<()> {
        let Some(entry) = self.entries.get(entry_id) else {
            return Err(ApiError::Invalid(format!("no menu entry called {entry_id:?}")));
        };
        let (package, args) = (entry.package.clone(), entry.args.clone());
        self.api_launch_package(app, &package, &args)
    }

    // ---------------------------------------------------------------- power --

    fn require_power(&self, app: AppId) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if info.manifest.permissions.power {
            Ok(())
        } else {
            Err(ApiError::PermissionDenied("power"))
        }
    }

    /// Shut RetrOS down: every app is given its `shutdown` before the process exits.
    pub fn api_shutdown(&mut self, app: AppId) -> ApiResult<()> {
        self.require_power(app)?;
        self.quit = true;
        Ok(())
    }

    /// Restart in place: tear every app down and boot again without leaving the process.
    ///
    /// In place rather than re-executing the binary, because that is what makes it useful
    /// -- config that only applies at boot (the theme, the display profile, the shell)
    /// costs a second instead of a relaunch from a terminal the user may not have open.
    pub fn api_reboot(&mut self, app: AppId) -> ApiResult<()> {
        self.require_power(app)?;
        self.reboot = true;
        Ok(())
    }

    // ------------------------------------------------------------ host open --

    /// Ask the *host* operating system to open one of this app's paths.
    ///
    /// Deliberately narrow. The path is resolved through the caller's own sandbox first,
    /// so a package can only ever hand over a file or directory it can already read, and
    /// nothing else -- passing `/etc/shadow` fails in the sandbox, not in the shell. What
    /// the host does with it afterwards is the host's policy, which is exactly why this
    /// needs its own permission.
    pub fn api_host_open(&self, app: AppId, path: &str) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if !info.manifest.permissions.host_open {
            return Err(ApiError::PermissionDenied("host_open"));
        }
        let real = info.sandbox.resolve(path)?;
        if !real.exists() {
            return Err(ApiError::Invalid(format!("{path} does not exist")));
        }

        // The opener differs per platform and none of them are guaranteed present, which
        // is why the caller is told which one was tried when it fails.
        let opener = if cfg!(target_os = "macos") {
            "open"
        } else if cfg!(windows) {
            "explorer"
        } else {
            "xdg-open"
        };

        std::process::Command::new(opener)
            .arg(&real)
            .spawn()
            .map(|_| ())
            .map_err(|e| ApiError::Other(format!("running {opener}: {e}")))
    }

    /// The host path behind a sandbox path, so a package can show the user where a file
    /// actually is. Same permission: it is the same disclosure, without the launch.
    pub fn api_host_path(&self, app: AppId, path: &str) -> ApiResult<String> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if !info.manifest.permissions.host_open {
            return Err(ApiError::PermissionDenied("host_open"));
        }
        Ok(info.sandbox.resolve(path)?.display().to_string())
    }

    // ------------------------------------------------------------ clipboard --
    //
    // One plain-text buffer shared by every package: a clipboard that does not cross app
    // boundaries is not a clipboard. Unrestricted for the same reason shared memory
    // reads are -- crossing boundaries is the entire purpose -- so nothing secret
    // belongs in it, which the sandbox documentation says out loud.

    pub fn api_clipboard_get(&self) -> String {
        self.clipboard.clone()
    }

    pub fn api_clipboard_set(&mut self, text: &str) {
        // Bounded so a runaway loop copying its own buffer cannot exhaust memory.
        const MAX: usize = 1 << 20;
        self.clipboard = text.chars().take(MAX).collect();
    }

    // ----------------------------------------------------- process control --

    fn require_processes(&self, app: AppId) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if info.manifest.permissions.process_manager {
            Ok(())
        } else {
            Err(ApiError::PermissionDenied("process_manager"))
        }
    }

    /// Every running app, with what it is costing.
    pub fn api_list_apps(&self, app: AppId) -> ApiResult<Vec<AppStatus>> {
        self.require_processes(app)?;
        let frame = self.clock.frame();
        Ok(self
            .apps()
            .map(|a| AppStatus {
                id: a.id,
                package: a.package_id.clone(),
                name: a.manifest.display_name().to_owned(),
                title: a
                    .window
                    .and_then(|w| self.compositor.get(w))
                    .map(|w| w.title.clone())
                    .unwrap_or_default(),
                language: a.manifest.kind().as_str(),
                uptime_frames: frame.saturating_sub(a.started_frame),
                ticks: a.ticks,
                tick_ms: a.tick_ms,
                tick_ms_peak: a.tick_ms_peak,
                bytes: a.approximate_bytes(),
                window: a.window.unwrap_or(0),
                is_service: a.manifest.service.is_some(),
            })
            .collect())
    }

    /// Stop another running app. Queued like every other close, so the target is never
    /// torn down while its own code is on the stack.
    pub fn api_kill_app(&mut self, app: AppId, target: AppId) -> ApiResult<()> {
        self.require_processes(app)?;
        if target == app {
            // Not forbidden, just pointless to route through here.
            self.request_close(app);
            return Ok(());
        }
        if self.app(target).is_none() {
            return Err(ApiError::Invalid(format!("no running app with id {target}")));
        }
        self.request_close(target);
        Ok(())
    }

    /// Stop every app of one package, addressed by name rather than by id -- what a
    /// `pkill` wants. Returns how many were stopped.
    pub fn api_kill_package(&mut self, app: AppId, package_id: &str) -> ApiResult<u32> {
        self.require_processes(app)?;
        let targets: Vec<AppId> =
            self.apps().filter(|a| a.package_id == package_id).map(|a| a.id).collect();
        let count = targets.len() as u32;
        for id in targets {
            self.request_close(id);
        }
        Ok(count)
    }

    // ------------------------------------------------------------- services --

    fn require_services(&self, app: AppId) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if info.manifest.permissions.service_manager {
            Ok(())
        } else {
            Err(ApiError::PermissionDenied("service_manager"))
        }
    }

    pub fn api_service_list(&self, app: AppId) -> ApiResult<Vec<ServiceInfo>> {
        self.require_services(app)?;
        Ok(self
            .services
            .status(&self.registry)
            .into_iter()
            .map(|s| ServiceInfo {
                package: s.package_id,
                description: s.description,
                state: s.state.as_str(),
                enabled: s.enabled,
                restart: s.restart.as_str(),
                restarts: s.restarts,
                last_error: s.last_error,
            })
            .collect())
    }

    pub fn api_service_start(&mut self, app: AppId, package_id: &str) -> ApiResult<()> {
        self.require_services(app)?;
        if self.registry.get(package_id).is_none() {
            return Err(ApiError::NoSuchPackage(package_id.to_owned()));
        }
        // A manual start clears the restart history, so a service that gave up after a
        // crash loop gets a full budget rather than dying again immediately.
        self.services.reset_restarts(package_id);
        self.request_launch(package_id.to_owned(), String::new(), app);
        Ok(())
    }

    pub fn api_service_stop(&mut self, app: AppId, package_id: &str) -> ApiResult<()> {
        self.require_services(app)?;
        let Some(target) = self.app_by_package(package_id).map(|a| a.id) else {
            return Err(ApiError::Invalid(format!("{package_id} is not running")));
        };
        // Record the intent *before* the close lands, or the restart policy undoes it.
        self.services.request_stop(package_id);
        self.request_close(target);
        Ok(())
    }

    /// Turn a service on or off for future boots. Persisted immediately: a setting that
    /// only survives if the system shuts down cleanly is not a setting.
    pub fn api_service_enable(
        &mut self,
        app: AppId,
        package_id: &str,
        enabled: bool,
    ) -> ApiResult<()> {
        self.require_services(app)?;
        if self.registry.get(package_id).is_none() {
            return Err(ApiError::NoSuchPackage(package_id.to_owned()));
        }
        self.services.set_enabled(package_id, enabled);
        self.config.services_disabled = self.services.disabled();
        if let Err(e) = crate::config::write_toml(&self.paths.system_toml(), &self.config) {
            return Err(ApiError::Other(format!("saving system.toml: {e:#}")));
        }
        Ok(())
    }

    // -------------------------------------------------------------- network --

    /// Make an HTTP request. Requires `network`.
    ///
    /// Synchronous, with a short timeout, and that is a real limitation: the frame loop
    /// stops while the request is in flight. An asynchronous version needs a job system
    /// that does not exist yet, and a blocking call with a visible timeout is more
    /// honest than a fake future that stalls the same amount.
    pub fn api_http_request(
        &self,
        app: AppId,
        method: &str,
        url: &str,
        body: &str,
    ) -> ApiResult<(u16, String)> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if !info.manifest.permissions.network {
            return Err(ApiError::PermissionDenied("network"));
        }
        crate::net::request(method, url, body).map_err(|e| ApiError::Other(format!("{e:#}")))
    }

    // ---------------------------------------------------- window management --
    //
    // Not in plans.md §5. §3.1 requires drag/resize/focus *policy* to live in the
    // `desktop-interface` package rather than the core, and none of that is expressible
    // without a way to see and move other apps' windows. Gated on `window_manager`.

    fn require_wm(&self, app: AppId) -> ApiResult<()> {
        let info = self.app(app).ok_or(ApiError::NoWindow)?;
        if info.manifest.permissions.window_manager {
            Ok(())
        } else {
            Err(ApiError::PermissionDenied("window_manager"))
        }
    }

    pub fn api_win_list(&self, app: AppId) -> ApiResult<Vec<WindowInfo>> {
        self.require_wm(app)?;
        let focused = self.compositor.focused();
        Ok(self
            .compositor
            .windows()
            .iter()
            .map(|w| WindowInfo {
                id: w.id,
                x: w.x,
                y: w.y,
                w: w.width(),
                h: w.height(),
                focused: focused == Some(w.id),
                visible: w.flags.visible,
                state: w.state.as_str(),
                minimizable: w.flags.minimizable,
                maximizable: w.flags.maximizable,
                always_on_top: w.flags.always_on_top,
                always_on_bottom: w.flags.always_on_bottom,
            })
            .collect())
    }

    pub fn api_win_title(&self, app: AppId, window: WindowId) -> ApiResult<String> {
        self.require_wm(app)?;
        Ok(self
            .compositor
            .get(window)
            .ok_or(ApiError::NoSuchWindow(window))?
            .title
            .clone())
    }

    /// The package id owning a window, so the shell can label its taskbar.
    pub fn api_win_package(&self, app: AppId, window: WindowId) -> ApiResult<String> {
        self.require_wm(app)?;
        let owner = self
            .compositor
            .get(window)
            .ok_or(ApiError::NoSuchWindow(window))?
            .owner;
        Ok(self.app(owner).map(|i| i.package_id.clone()).unwrap_or_default())
    }

    pub fn api_win_move(&mut self, app: AppId, window: WindowId, x: i32, y: i32) -> ApiResult<()> {
        self.require_wm(app)?;
        let w = self.compositor.get_mut(window).ok_or(ApiError::NoSuchWindow(window))?;
        w.x = x;
        w.y = y;
        Ok(())
    }

    pub fn api_win_resize(&mut self, app: AppId, window: WindowId, w: u32, h: u32) -> ApiResult<()> {
        self.require_wm(app)?;
        let win = self.compositor.get_mut(window).ok_or(ApiError::NoSuchWindow(window))?;
        if !win.flags.resizable {
            return Err(ApiError::Invalid("window is not resizable".into()));
        }
        win.resize(w, h);
        Ok(())
    }

    pub fn api_win_raise(&mut self, app: AppId, window: WindowId) -> ApiResult<()> {
        self.require_wm(app)?;
        self.compositor.raise(window).then_some(()).ok_or(ApiError::NoSuchWindow(window))
    }

    pub fn api_win_lower(&mut self, app: AppId, window: WindowId) -> ApiResult<()> {
        self.require_wm(app)?;
        self.compositor.lower(window).then_some(()).ok_or(ApiError::NoSuchWindow(window))
    }

    pub fn api_win_focus(&mut self, app: AppId, window: WindowId) -> ApiResult<()> {
        self.require_wm(app)?;
        self.compositor.set_focus(window).then_some(()).ok_or(ApiError::NoSuchWindow(window))
    }

    pub fn api_win_set_visible(
        &mut self,
        app: AppId,
        window: WindowId,
        visible: bool,
    ) -> ApiResult<()> {
        self.require_wm(app)?;
        let w = self.compositor.get_mut(window).ok_or(ApiError::NoSuchWindow(window))?;
        w.flags.visible = visible;
        Ok(())
    }

    /// Close someone else's window, which closes the app that owns it.
    pub fn api_win_close(&mut self, app: AppId, window: WindowId) -> ApiResult<()> {
        self.require_wm(app)?;
        let owner = self
            .compositor
            .get(window)
            .ok_or(ApiError::NoSuchWindow(window))?
            .owner;
        self.request_close(owner);
        Ok(())
    }

    /// The focused window, or `0` when nothing is focused.
    pub fn api_win_focused(&self, app: AppId) -> ApiResult<WindowId> {
        self.require_wm(app)?;
        Ok(self.compositor.focused().unwrap_or(0))
    }

    /// Hit-test the whole screen, so the shell can decide what a click landed on.
    ///
    /// The caller's own windows are skipped: a shell asking "what is under the cursor"
    /// wants the window it should act on, not its own full-screen taskbar surface.
    pub fn api_win_at(&self, app: AppId, x: i32, y: i32) -> ApiResult<WindowId> {
        self.require_wm(app)?;
        Ok(self.compositor.window_at_excluding(x, y, Some(app)).unwrap_or(0))
    }

    /// Minimize, maximize or restore someone else's window.
    pub fn api_win_set_state(
        &mut self,
        app: AppId,
        window: WindowId,
        state: &str,
    ) -> ApiResult<()> {
        self.require_wm(app)?;
        let want = WindowState::parse(state)
            .ok_or_else(|| ApiError::Invalid(format!("unknown window state {state:?}")))?;
        if self.compositor.get(window).is_none() {
            return Err(ApiError::NoSuchWindow(window));
        }
        if self.compositor.set_state(window, want) {
            Ok(())
        } else {
            Err(ApiError::Invalid(format!("window {window} cannot be {}", want.as_str())))
        }
    }

    pub fn api_win_state(&self, app: AppId, window: WindowId) -> ApiResult<&'static str> {
        self.require_wm(app)?;
        Ok(self
            .compositor
            .get(window)
            .ok_or(ApiError::NoSuchWindow(window))?
            .state
            .as_str())
    }

    /// Hit-test the screen and say *which part* of the window was hit.
    ///
    /// Returns `(0, "")` when nothing is under the point. The shell needs the zone as
    /// well as the id: only the compositor knows where the theme puts the buttons and
    /// how wide the resize edges are, so re-deriving it shell-side would drift.
    pub fn api_win_hit_test(
        &self,
        app: AppId,
        x: i32,
        y: i32,
    ) -> ApiResult<(WindowId, &'static str)> {
        self.require_wm(app)?;
        Ok(match self.compositor.hit_test(x, y, Some(app)) {
            Some((id, zone)) => (id, zone.as_str()),
            None => (0, ""),
        })
    }

    /// Reserve part of the screen so maximized windows stop short of the taskbar.
    pub fn api_win_set_work_area(
        &mut self,
        app: AppId,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
    ) -> ApiResult<()> {
        self.require_wm(app)?;
        self.compositor.set_work_area(Rect { x, y, w, h });
        Ok(())
    }

    /// Ask for a different cursor shape, by `.pointer` entry name.
    ///
    /// Reset to `"default"` at the end of every frame, so a shell that stops asking
    /// stops getting it and a crashed shell cannot leave a resize cursor stuck on.
    pub fn api_set_cursor(&mut self, app: AppId, name: &str) -> ApiResult<()> {
        self.require_wm(app)?;
        self.cursor_shape = name.chars().take(64).collect();
        Ok(())
    }

    /// The chrome metrics the compositor is using, so the shell's drag policy can line up
    /// with where the title bar is actually drawn.
    pub fn api_chrome_metrics(&self) -> (u32, u32) {
        (self.compositor.theme.title_bar_height, self.compositor.theme.border_width)
    }
}

const fn rospm_binary_name() -> &'static str {
    if cfg!(windows) { "rospm.exe" } else { "rospm" }
}

/// Draw the cursor on top of the composited frame.
pub fn draw_system_cursor(kernel: &Kernel, fb: &mut FrameBuffer) {
    let (x, y) = kernel.input.mouse_pos();
    kernel.cursors.draw(fb, &kernel.cursor_shape, x, y);
}

/// Replay this frame's direct-to-screen commands over the composited image.
///
/// Runs after compositing so the drawing lands on top of the windows, and before the
/// cursor so nothing can paint over the pointer.
pub fn apply_screen_commands(kernel: &mut Kernel, fb: &mut FrameBuffer) {
    let font = kernel.font.clone();
    let cmds = std::mem::take(&mut kernel.screen_cmds);
    for cmd in &cmds {
        match cmd {
            ScreenCmd::Pixel { x, y, color } => fb.draw_pixel(*x, *y, *color),
            ScreenCmd::Rect { x, y, w, h, color, filled } => {
                fb.draw_rect(*x, *y, *w, *h, *color, *filled)
            }
            ScreenCmd::Line { x0, y0, x1, y1, color } => fb.draw_line(*x0, *y0, *x1, *y1, *color),
            ScreenCmd::Text { x, y, text, color } => fb.draw_text(*x, *y, text, *color, &font),
            ScreenCmd::Sprite { owner, sprite, x, y } => {
                if let Some(src) = kernel.app(*owner).and_then(|a| a.sprites.get(*sprite as usize)) {
                    fb.blit(src, *x, *y);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::boot::Paths;
    use crate::config::{SystemConfig, ThemeConfig};
    use crate::display::{CursorTheme, DisplayConfig, Font, WindowFlags};
    use crate::manifest::Manifest;
    use crate::registry::Registry;
    use std::path::PathBuf;

    struct Fixture {
        kernel: Kernel,
        root: PathBuf,
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn fixture(tag: &str) -> Fixture {
        let root = std::env::temp_dir().join(format!("retros-api-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let paths = Paths::from_root(root.clone());
        std::fs::create_dir_all(&paths.user_data).unwrap();
        let kernel = Kernel::new(
            paths,
            SystemConfig::default(),
            ThemeConfig::default(),
            Registry::new(),
            DisplayConfig::default(),
            Font::builtin(),
            CursorTheme::builtin(),
            (320, 200),
        );
        Fixture { kernel, root }
    }

    fn spawn(k: &mut Kernel, id: &str, perms: &str) -> AppId {
        let manifest = Manifest::parse(&format!(
            "[package]\nid = \"{id}\"\nkind = \"lua\"\nentry = \"m.lua\"\n{perms}"
        ))
        .unwrap();
        let app = k.register_app(id.into(), manifest, PathBuf::from("/pkg"), String::new());
        let win = k.compositor.create_window(app, id, 100, 80, WindowFlags::default(), (320, 200));
        k.app_mut(app).unwrap().window = Some(win);
        app
    }

    #[test]
    fn drawing_lands_in_the_apps_own_buffer() {
        let mut f = fixture("draw");
        let app = spawn(&mut f.kernel, "demo", "");
        f.kernel.api_clear(app, 0xFF00_0000).unwrap();
        f.kernel.api_draw_rect(app, 2, 3, 4, 5, 0xFFFF_0000, true).unwrap();

        let win = f.kernel.window_of(app).unwrap();
        let buf = &f.kernel.compositor.get(win).unwrap().buffer;
        assert_eq!(buf.get_pixel(2, 3), 0xFFFF_0000);
        assert_eq!(buf.get_pixel(1, 3), 0xFF00_0000);
    }

    #[test]
    fn an_app_without_a_window_gets_an_error_not_a_panic() {
        let mut f = fixture("nowindow");
        let manifest = Manifest::parse(
            "[package]\nid = \"headless\"\nkind = \"lua\"\nentry = \"m.lua\"",
        )
        .unwrap();
        let app =
            f.kernel.register_app("headless".into(), manifest, PathBuf::from("/p"), String::new());
        assert!(matches!(f.kernel.api_clear(app, 0), Err(ApiError::NoWindow)));
        assert!(matches!(f.kernel.api_window_size(app), Err(ApiError::NoWindow)));
    }

    #[test]
    fn shared_memory_writes_need_the_permission_but_reads_do_not() {
        let mut f = fixture("sharedmem");
        let writer = spawn(&mut f.kernel, "writer", "[permissions]\nshared_mem_write = true");
        let reader = spawn(&mut f.kernel, "reader", "");

        f.kernel.api_mem_set_shared(writer, "theme", "crt").unwrap();
        assert_eq!(f.kernel.api_mem_get_shared("theme").as_deref(), Some("crt"));

        let denied = f.kernel.api_mem_set_shared(reader, "theme", "hacked");
        assert!(matches!(denied, Err(ApiError::PermissionDenied("shared_mem_write"))));
        assert_eq!(f.kernel.api_mem_get_shared("theme").as_deref(), Some("crt"));
    }

    #[test]
    fn private_memory_does_not_leak_between_apps() {
        let mut f = fixture("privmem");
        let a = spawn(&mut f.kernel, "app-a", "");
        let b = spawn(&mut f.kernel, "app-b", "");
        f.kernel.api_mem_set(a, "secret", "42").unwrap();
        assert_eq!(f.kernel.api_mem_get(a, "secret").as_deref(), Some("42"));
        assert_eq!(f.kernel.api_mem_get(b, "secret"), None);
    }

    #[test]
    fn window_management_requires_the_window_manager_permission() {
        let mut f = fixture("wm");
        let shell = spawn(&mut f.kernel, "shell", "[permissions]\nwindow_manager = true");
        let plain = spawn(&mut f.kernel, "plain", "");
        let target = f.kernel.window_of(plain).unwrap();

        assert!(f.kernel.api_win_list(shell).is_ok());
        assert!(f.kernel.api_win_move(shell, target, 10, 20).is_ok());
        let moved = f.kernel.compositor.get(target).unwrap();
        assert_eq!((moved.x, moved.y), (10, 20));

        assert!(matches!(
            f.kernel.api_win_list(plain),
            Err(ApiError::PermissionDenied("window_manager"))
        ));
        assert!(matches!(
            f.kernel.api_win_move(plain, target, 0, 0),
            Err(ApiError::PermissionDenied("window_manager"))
        ));
    }

    #[test]
    fn input_reads_return_neutral_values_when_unfocused() {
        let mut f = fixture("input");
        let a = spawn(&mut f.kernel, "app-a", "");
        let b = spawn(&mut f.kernel, "app-b", "");
        let wb = f.kernel.window_of(b).unwrap();
        f.kernel.compositor.set_focus(wb);

        assert!(!f.kernel.api_key_down(a, "a"));
        assert_eq!(f.kernel.api_mouse_pos(a), (-1, -1));
        assert_eq!(f.kernel.api_text_input(a), "");
    }

    #[test]
    fn the_mouse_is_reported_in_window_local_coordinates() {
        let mut f = fixture("mouse");
        let app = spawn(&mut f.kernel, "demo", "");
        let win = f.kernel.window_of(app).unwrap();
        {
            let w = f.kernel.compositor.get_mut(win).unwrap();
            w.x = 30;
            w.y = 20;
        }
        f.kernel.compositor.set_focus(win);
        f.kernel.input.on_mouse_move(45, 26);
        assert_eq!(f.kernel.api_mouse_pos(app), (15, 6));
    }

    #[test]
    fn launching_an_unknown_package_is_an_error_and_queues_nothing() {
        let mut f = fixture("launch");
        let app = spawn(&mut f.kernel, "demo", "");
        assert!(matches!(
            f.kernel.api_launch_package(app, "nope", ""),
            Err(ApiError::NoSuchPackage(_))
        ));
        assert!(f.kernel.take_pending_launches().is_empty());
    }

    #[test]
    fn sleep_frames_sets_a_wake_frame_and_is_capped() {
        let mut f = fixture("sleep");
        let app = spawn(&mut f.kernel, "demo", "");
        f.kernel.api_sleep_frames(app, 30);
        assert_eq!(f.kernel.app(app).unwrap().wake_at_frame, 30);
        f.kernel.api_sleep_frames(app, u64::MAX);
        assert!(f.kernel.app(app).unwrap().wake_at_frame < u64::MAX, "must not overflow");
    }

    #[test]
    fn fs_calls_are_confined_to_the_apps_sandbox() {
        let mut f = fixture("fs");
        let app = spawn(&mut f.kernel, "demo", "");
        f.kernel.api_fs_write(app, "notes.txt", b"hello").unwrap();
        assert_eq!(f.kernel.api_fs_read(app, "notes.txt").unwrap(), b"hello");
        assert!(f.kernel.api_fs_read(app, "../../etc/passwd").is_err());
        assert!(!f.kernel.api_fs_exists(app, "../../etc/passwd"));

        // Without shared_fs the shared area is refused outright.
        assert!(matches!(
            f.kernel.api_fs_write(app, "shared/doc.txt", b"x"),
            Err(ApiError::Fs(FsError::SharedDenied))
        ));
    }

    #[test]
    fn rngs_are_per_app_and_seedable() {
        let mut f = fixture("rng");
        let a = spawn(&mut f.kernel, "app-a", "");
        let b = spawn(&mut f.kernel, "app-b", "");
        f.kernel.api_rand_seed(a, 1234);
        f.kernel.api_rand_seed(b, 1234);
        let seq_a: Vec<i64> = (0..5).map(|_| f.kernel.api_rand_int(a, 0, 1_000_000)).collect();
        let seq_b: Vec<i64> = (0..5).map(|_| f.kernel.api_rand_int(b, 0, 1_000_000)).collect();
        assert_eq!(seq_a, seq_b, "same seed, same sequence, independent generators");
    }

    #[test]
    fn titles_are_length_limited() {
        let mut f = fixture("title");
        let app = spawn(&mut f.kernel, "demo", "");
        f.kernel.api_set_title(app, &"x".repeat(1000)).unwrap();
        let win = f.kernel.window_of(app).unwrap();
        assert_eq!(f.kernel.compositor.get(win).unwrap().title.chars().count(), 128);
    }
}
