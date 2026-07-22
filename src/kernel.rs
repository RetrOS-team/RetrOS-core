//! The kernel: the single owner of every piece of engine state an app can observe.
//!
//! Apps never touch these subsystems directly. Every path in and out goes through the
//! methods in `api`, which take the calling [`AppId`] and enforce the manifest's
//! permissions. Keeping all of that state in one struct is what lets the three language
//! bindings be thin adapters over one implementation instead of three parallel ones.

use std::collections::BTreeMap;

use crate::boot::Paths;
use crate::config::{SystemConfig, ThemeConfig};
use crate::desktop::DesktopEntries;
use crate::display::window::WindowId;
use crate::display::{Compositor, CursorTheme, DisplayConfig, Font};
use crate::fs::Sandbox;
use crate::input::InputState;
use crate::manifest::Manifest;
use crate::memory::MemoryStore;
use crate::random::AppRandom;
use crate::registry::Registry;
use crate::runtime::{AppId, AppInfo};
use crate::service::ServiceManager;
use crate::settings::SettingsStore;
use crate::time::Clock;

/// One deferred drawing operation against the composited screen.
///
/// Direct screen drawing cannot happen while an app is ticking: the compositor has not
/// run yet, so anything written then would be painted over. Apps therefore *record* what
/// they want, and the frame loop replays it after compositing, in the order recorded.
#[derive(Debug, Clone)]
pub enum ScreenCmd {
    Pixel { x: i32, y: i32, color: u32 },
    Rect { x: i32, y: i32, w: i32, h: i32, color: u32, filled: bool },
    Line { x0: i32, y0: i32, x1: i32, y1: i32, color: u32 },
    Text { x: i32, y: i32, text: String, color: u32 },
    Sprite { owner: AppId, sprite: crate::runtime::SpriteId, x: i32, y: i32 },
}

/// A launch requested by an app, carried out by the frame loop between ticks so that an
/// app is never loaded while its launcher is still on the stack.
#[derive(Debug, Clone)]
pub struct PendingLaunch {
    pub package_id: String,
    pub args: String,
    /// Who asked, for logging.
    pub requested_by: AppId,
}

pub struct Kernel {
    pub paths: Paths,
    pub config: SystemConfig,
    pub theme: ThemeConfig,
    pub registry: Registry,
    /// Start-menu entries, rescanned when packages change rather than every frame.
    pub entries: DesktopEntries,
    pub settings: SettingsStore,
    pub services: ServiceManager,
    pub compositor: Compositor,
    pub input: InputState,
    pub clock: Clock,
    pub memory: MemoryStore,
    pub font: Font,
    /// Pointer shapes, from the `.pointer` archive named by the theme.
    pub cursors: CursorTheme,
    pub display: DisplayConfig,
    /// Current framebuffer size in logical pixels.
    pub screen: (u32, u32),
    /// Set by `exit()`; the frame loop shuts down at the end of the frame.
    pub quit: bool,
    /// Set by `reboot()`. The frame loop tears every app down and brings the system back
    /// up in place, without leaving the process -- which is what makes a config change
    /// that needs a restart cost a second rather than a relaunch.
    pub reboot: bool,
    /// Direct-to-screen drawing recorded this frame, replayed after compositing.
    pub screen_cmds: Vec<ScreenCmd>,
    /// The system clipboard: one plain-text buffer shared by every package.
    ///
    /// System-wide rather than per-app, because a clipboard that does not cross app
    /// boundaries is not a clipboard. It is readable without a permission for the same
    /// reason shared memory is: that is what it is *for*. Nothing secret belongs in it.
    pub clipboard: String,
    /// Name of the cursor the shell wants shown, e.g. `"default"` or `"resize-se"`.
    /// Reset to `"default"` every frame so a shell that stops asking stops getting it.
    pub cursor_shape: String,

    apps: BTreeMap<AppId, AppInfo>,
    next_app_id: AppId,
    pending_launches: Vec<PendingLaunch>,
    /// Apps that asked to close, retired between frames like launches.
    pending_closes: Vec<AppId>,
    /// Events queued for delivery between ticks, for the same reason launches are: an
    /// app must never be re-entered while it is already on the stack.
    pending_events: Vec<(AppId, String, String)>,
}

impl Kernel {
    pub fn new(
        paths: Paths,
        config: SystemConfig,
        theme: ThemeConfig,
        registry: Registry,
        display: DisplayConfig,
        font: Font,
        cursors: CursorTheme,
        screen: (u32, u32),
    ) -> Self {
        let compositor = Compositor::new(theme.chrome());
        let entries = DesktopEntries::scan(&paths.user_applications(), &registry);
        let settings = SettingsStore::new(&paths.user_config);
        let services = ServiceManager::new(&config.services_disabled);
        let mut kernel = Self {
            paths,
            config,
            theme,
            registry,
            entries,
            settings,
            services,
            compositor,
            input: InputState::new(),
            clock: Clock::new(),
            memory: MemoryStore::new(),
            font,
            cursors,
            display,
            screen,
            quit: false,
            reboot: false,
            screen_cmds: Vec::new(),
            clipboard: String::new(),
            cursor_shape: "default".to_owned(),
            apps: BTreeMap::new(),
            next_app_id: 1,
            pending_launches: Vec::new(),
            pending_closes: Vec::new(),
            pending_events: Vec::new(),
        };
        kernel.publish_theme();
        kernel.publish_system();
        kernel.compositor.set_screen(screen.0, screen.1);
        kernel
    }

    /// Queue an event for one app, delivered by the frame loop between ticks.
    pub fn post_event(&mut self, target: AppId, event: &str, arg: &str) {
        self.pending_events.push((target, event.to_owned(), arg.to_owned()));
    }

    pub fn take_pending_events(&mut self) -> Vec<(AppId, String, String)> {
        std::mem::take(&mut self.pending_events)
    }

    /// Re-read `.desktop` files. Called after a package is installed or removed, since
    /// nothing else can change what the menu should contain.
    pub fn rescan_entries(&mut self) {
        self.entries = DesktopEntries::scan(&self.paths.user_applications(), &self.registry);
    }

    /// Push the theme into shared memory so `desktop-interface` can read it without a
    /// filesystem permission (plans.md §3.6, §4.3).
    pub fn publish_theme(&mut self) {
        for (key, value) in self.theme.as_shared_entries() {
            self.memory.set_shared(&format!("theme.{key}"), &value);
        }
    }

    /// Publish the parts of `system.toml` that packages have a legitimate reason to read.
    ///
    /// A monitor needs the frame budget to turn a tick time into a percentage, and has no
    /// other way to learn it: system.toml is in no package's sandbox and the value is not
    /// a package setting. Only these few keys, not the whole file -- the mixin list and
    /// the boot package are the core's business.
    pub fn publish_system(&mut self) {
        let entries = [
            ("target_fps", self.config.target_fps.to_string()),
            ("language", self.config.language.clone()),
            ("theme", self.config.theme.clone()),
            ("display_profile", self.config.display_profile.clone()),
            ("version", env!("CARGO_PKG_VERSION").to_string()),
        ];
        for (key, value) in entries {
            self.memory.set_shared(&format!("system.{key}"), &value);
        }
    }

    pub fn app(&self, id: AppId) -> Option<&AppInfo> {
        self.apps.get(&id)
    }

    pub fn app_mut(&mut self, id: AppId) -> Option<&mut AppInfo> {
        self.apps.get_mut(&id)
    }

    pub fn app_by_package(&self, package_id: &str) -> Option<&AppInfo> {
        self.apps.values().find(|a| a.package_id == package_id)
    }

    pub fn apps(&self) -> impl Iterator<Item = &AppInfo> {
        self.apps.values()
    }

    pub fn app_ids(&self) -> Vec<AppId> {
        self.apps.keys().copied().collect()
    }

    /// Register a newly loaded app and hand back its id.
    pub fn register_app(
        &mut self,
        package_id: String,
        manifest: Manifest,
        root: std::path::PathBuf,
        args: String,
    ) -> AppId {
        let id = self.next_app_id;
        self.next_app_id += 1;

        let frame = self.clock.frame();
        let sandbox =
            Sandbox::new(&self.paths.user_data, &package_id, manifest.permissions.shared_fs);
        if let Err(e) = sandbox.ensure_root() {
            eprintln!("retros: could not create the data directory for {package_id}: {e}");
        }

        self.apps.insert(
            id,
            AppInfo {
                id,
                package_id,
                manifest,
                root,
                window: None,
                sandbox,
                rng: AppRandom::new(),
                wake_at_frame: 0,
                alive: true,
                crashed: false,
                args,
                sprites: Vec::new(),
                clip_stack: Vec::new(),
                layer: 0,
                layers: BTreeMap::new(),
                started_frame: frame,
                ticks: 0,
                tick_ms: 0.0,
                tick_ms_peak: 0.0,
            },
        );
        id
    }

    /// Forget an app and everything belonging to it.
    pub fn remove_app(&mut self, id: AppId) -> Option<AppInfo> {
        let info = self.apps.remove(&id)?;
        self.compositor.destroy_windows_of(id);
        self.memory.clear_private(&info.package_id);
        Some(info)
    }

    /// Whether this app should be ticked this frame.
    ///
    /// Unfocused apps still tick — a clock that froze whenever you clicked elsewhere
    /// would be useless. What focus gates is *input*, not execution. Sleeping apps
    /// (`sleep_frames`) and hidden apps without `background_tick` are skipped.
    pub fn should_tick(&self, id: AppId) -> bool {
        let Some(app) = self.app(id) else { return false };
        if !app.alive || app.is_sleeping(self.clock.frame()) {
            return false;
        }
        let visible = app
            .window
            .and_then(|w| self.compositor.get(w))
            .is_some_and(|w| w.flags.visible);
        visible || app.manifest.permissions.background_tick
    }

    /// Whether this app may read input right now: it owns the focused window, or it holds
    /// `global_input` (plans.md §3.2).
    pub fn can_read_input(&self, id: AppId) -> bool {
        let Some(app) = self.app(id) else { return false };
        if app.manifest.permissions.global_input {
            return true;
        }
        self.compositor.focused_owner() == Some(id)
    }

    pub fn window_of(&self, id: AppId) -> Option<WindowId> {
        self.app(id).and_then(|a| a.window)
    }

    pub fn request_launch(&mut self, package_id: String, args: String, requested_by: AppId) {
        self.pending_launches.push(PendingLaunch { package_id, args, requested_by });
    }

    pub fn take_pending_launches(&mut self) -> Vec<PendingLaunch> {
        std::mem::take(&mut self.pending_launches)
    }

    pub fn request_close(&mut self, id: AppId) {
        if let Some(app) = self.app_mut(id) {
            app.alive = false;
        }
        self.pending_closes.push(id);
    }

    pub fn take_pending_closes(&mut self) -> Vec<AppId> {
        std::mem::take(&mut self.pending_closes)
    }

    /// Resize the framebuffer and let any fullscreen window follow it.
    pub fn set_screen_size(&mut self, width: u32, height: u32) {
        self.screen = (width.max(1), height.max(1));
        self.compositor.set_screen(self.screen.0, self.screen.1);
        let fullscreen: Vec<(WindowId, bool)> = self
            .apps
            .values()
            .filter_map(|a| Some((a.window?, a.manifest.window.fullscreen)))
            .filter(|(_, fs)| *fs)
            .collect();
        for (id, _) in fullscreen {
            if let Some(window) = self.compositor.get_mut(id) {
                window.x = 0;
                window.y = 0;
                window.resize(width, height);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::{CursorTheme, DisplayConfig, Font, WindowFlags};
    use std::path::PathBuf;

    fn kernel() -> Kernel {
        let root = std::env::temp_dir().join(format!("retros-kernel-{}", std::process::id()));
        let paths = Paths::from_root(root);
        std::fs::create_dir_all(&paths.user_data).ok();
        Kernel::new(
            paths,
            SystemConfig::default(),
            ThemeConfig::default(),
            Registry::new(),
            DisplayConfig::default(),
            Font::builtin(),
            CursorTheme::builtin(),
            (320, 200),
        )
    }

    fn manifest(id: &str, extra: &str) -> Manifest {
        Manifest::parse(&format!(
            "[package]\nid = \"{id}\"\nkind = \"lua\"\nentry = \"m.lua\"\n{extra}"
        ))
        .unwrap()
    }

    #[test]
    fn registering_apps_hands_out_distinct_ids() {
        let mut k = kernel();
        let a = k.register_app("a".into(), manifest("a", ""), PathBuf::from("/a"), String::new());
        let b = k.register_app("b".into(), manifest("b", ""), PathBuf::from("/b"), String::new());
        assert_ne!(a, b);
        assert_eq!(k.app(a).unwrap().package_id, "a");
        assert_eq!(k.app_ids().len(), 2);
    }

    #[test]
    fn removing_an_app_drops_its_windows_and_private_memory() {
        let mut k = kernel();
        let id = k.register_app("a".into(), manifest("a", ""), PathBuf::from("/a"), String::new());
        let win = k.compositor.create_window(id, "a", 40, 30, WindowFlags::default(), (320, 200));
        k.app_mut(id).unwrap().window = Some(win);
        k.memory.set("a", "k", "v");

        k.remove_app(id);
        assert!(k.app(id).is_none());
        assert!(k.compositor.get(win).is_none());
        assert_eq!(k.memory.get("a", "k"), None);
    }

    #[test]
    fn the_theme_is_published_into_shared_memory_at_startup() {
        let k = kernel();
        assert!(k.memory.get_shared("theme.accent").is_some());
        assert_eq!(k.memory.get_shared("theme.name"), Some("classic"));
    }

    #[test]
    fn input_is_gated_on_focus_unless_global_input_is_granted() {
        let mut k = kernel();
        let shell = k.register_app(
            "shell".into(),
            manifest("shell", "[permissions]\nglobal_input = true"),
            PathBuf::from("/shell"),
            String::new(),
        );
        let app = k.register_app("app".into(), manifest("app", ""), PathBuf::from("/app"), String::new());

        let w = k.compositor.create_window(app, "app", 40, 30, WindowFlags::default(), (320, 200));
        k.app_mut(app).unwrap().window = Some(w);
        k.compositor.set_focus(w);

        assert!(k.can_read_input(app), "focused app reads input");
        assert!(k.can_read_input(shell), "global_input bypasses focus");

        let other = k.compositor.create_window(shell, "s", 40, 30, WindowFlags::default(), (320, 200));
        k.compositor.set_focus(other);
        assert!(!k.can_read_input(app), "unfocused app is cut off from input");
    }

    #[test]
    fn sleeping_apps_are_skipped_until_their_wake_frame() {
        let mut k = kernel();
        let id = k.register_app("a".into(), manifest("a", "[permissions]\nbackground_tick = true"), PathBuf::from("/a"), String::new());
        assert!(k.should_tick(id));
        k.app_mut(id).unwrap().wake_at_frame = 5;
        assert!(!k.should_tick(id));
        for _ in 0..5 {
            k.clock.tick();
        }
        assert!(k.should_tick(id));
    }

    #[test]
    fn hidden_apps_only_tick_with_the_background_permission() {
        let mut k = kernel();
        let plain = k.register_app("a".into(), manifest("a", ""), PathBuf::from("/a"), String::new());
        let w = k.compositor.create_window(plain, "a", 40, 30, WindowFlags::default(), (320, 200));
        k.app_mut(plain).unwrap().window = Some(w);
        assert!(k.should_tick(plain));
        k.compositor.get_mut(w).unwrap().flags.visible = false;
        assert!(!k.should_tick(plain));

        let bg = k.register_app(
            "b".into(),
            manifest("b", "[permissions]\nbackground_tick = true"),
            PathBuf::from("/b"),
            String::new(),
        );
        assert!(k.should_tick(bg), "background_tick keeps a windowless app running");
    }

    #[test]
    fn dead_apps_stop_ticking() {
        let mut k = kernel();
        let id = k.register_app("a".into(), manifest("a", "[permissions]\nbackground_tick = true"), PathBuf::from("/a"), String::new());
        assert!(k.should_tick(id));
        k.request_close(id);
        assert!(!k.should_tick(id));
        assert_eq!(k.take_pending_closes(), vec![id]);
        assert!(k.take_pending_closes().is_empty(), "the queue drains");
    }

    #[test]
    fn launch_requests_queue_until_the_frame_loop_drains_them() {
        let mut k = kernel();
        k.request_launch("text-editor".into(), "notes.txt".into(), 0);
        let pending = k.take_pending_launches();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].package_id, "text-editor");
        assert_eq!(pending[0].args, "notes.txt");
        assert!(k.take_pending_launches().is_empty());
    }

    #[test]
    fn resizing_the_screen_resizes_fullscreen_windows_only() {
        let mut k = kernel();
        let shell = k.register_app(
            "shell".into(),
            manifest("shell", "[window]\nfullscreen = true"),
            PathBuf::from("/s"),
            String::new(),
        );
        let app = k.register_app("app".into(), manifest("app", ""), PathBuf::from("/a"), String::new());

        let mut flags = WindowFlags::default();
        flags.decorated = false;
        let sw = k.compositor.create_window(shell, "s", 320, 200, flags, (320, 200));
        let aw = k.compositor.create_window(app, "a", 100, 80, WindowFlags::default(), (320, 200));
        k.app_mut(shell).unwrap().window = Some(sw);
        k.app_mut(app).unwrap().window = Some(aw);

        k.set_screen_size(640, 480);
        assert_eq!(k.screen, (640, 480));
        let s = k.compositor.get(sw).unwrap();
        assert_eq!((s.width(), s.height()), (640, 480));
        let a = k.compositor.get(aw).unwrap();
        assert_eq!((a.width(), a.height()), (100, 80), "normal windows keep their size");
    }
}
