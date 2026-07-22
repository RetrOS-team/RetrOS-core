//! Ties the kernel to the language hosts: launching, ticking and retiring apps.
//!
//! Everything here obeys one rule that the `Rc<RefCell<Kernel>>` design depends on: the
//! kernel is never borrowed while app code is on the stack. Launches and closes are
//! therefore queued during a tick and drained between ticks.

use std::cell::RefCell;
use std::rc::Rc;

use anyhow::{anyhow, bail, Result};

use crate::display::WindowFlags;
use crate::kernel::Kernel;
use crate::manifest::Kind;
use crate::runtime::{AppHost, AppId, AppInstance, KernelRef, LoadedApp};

pub struct System {
    pub kernel: KernelRef,
    apps: Vec<LoadedApp>,
    #[cfg(feature = "lua")]
    lua: crate::runtime::lua_host::LuaHost,
    #[cfg(feature = "python")]
    python: crate::runtime::python_host::PythonHost,
    #[cfg(feature = "wasm")]
    wasm: crate::runtime::wasm_host::WasmHost,
}

impl System {
    pub fn new(kernel: Kernel) -> Result<Self> {
        Ok(Self {
            kernel: Rc::new(RefCell::new(kernel)),
            apps: Vec::new(),
            #[cfg(feature = "lua")]
            lua: crate::runtime::lua_host::LuaHost::new(),
            #[cfg(feature = "python")]
            python: crate::runtime::python_host::PythonHost::new()?,
            #[cfg(feature = "wasm")]
            wasm: crate::runtime::wasm_host::WasmHost::new()?,
        })
    }

    pub fn app_count(&self) -> usize {
        self.apps.len()
    }

    /// Bring the desktop up: the boot package, then every autostarting service.
    ///
    /// Shared by the cold start and by `reboot`, so the two cannot drift -- a reboot that
    /// came back subtly unlike a fresh boot would be worse than no reboot at all.
    pub fn start_everything(&mut self) {
        let boot_package = self.kernel.borrow().config.boot_package.clone();
        if !boot_package.is_empty() {
            if let Err(e) = self.launch(&boot_package, "") {
                eprintln!("retros: could not launch the boot package {boot_package:?}: {e:#}");
                eprintln!("retros: continuing with an empty desktop");
            }
        }
        // Services come up after the shell, in dependency order, so anything declaring
        // `after = ["desktop-interface"]` can already see the shell's published state.
        self.start_services();
    }

    /// Start every enabled service with `autostart`, in dependency order (`service.rs`).
    pub fn start_services(&mut self) {
        let (order, warnings) = {
            let kernel = self.kernel.borrow();
            crate::service::boot_order(&kernel.registry, &|id| !kernel.services.is_enabled(id))
        };
        for warning in warnings {
            eprintln!("retros: {warning}");
        }
        for id in order {
            self.start_service(&id);
        }
    }

    /// Start one service by package id, recording the outcome.
    pub fn start_service(&mut self, package_id: &str) -> bool {
        self.kernel.borrow_mut().services.reset_restarts(package_id);
        match self.launch(package_id, "") {
            Ok(_) => {
                self.kernel.borrow_mut().services.mark_running(package_id);
                true
            }
            Err(e) => {
                eprintln!("retros: service {package_id} failed to start: {e:#}");
                let policy = self.restart_policy(package_id);
                self.kernel
                    .borrow_mut()
                    .services
                    .mark_stopped(package_id, true, policy, &format!("{e:#}"));
                false
            }
        }
    }

    fn restart_policy(&self, package_id: &str) -> crate::service::RestartPolicy {
        self.kernel
            .borrow()
            .registry
            .get(package_id)
            .and_then(|p| p.manifest.service.as_ref())
            .map(|s| s.restart)
            .unwrap_or_default()
    }

    /// Load and start a package. Returns the new app's id.
    pub fn launch(&mut self, package_id: &str, args: &str) -> Result<AppId> {
        let (manifest, root, entry) = {
            let kernel = self.kernel.borrow();
            let package = kernel
                .registry
                .get(package_id)
                .ok_or_else(|| anyhow!("no such package: {package_id}"))?;
            if !package.kind().is_app() {
                bail!("{package_id} is a {} package and cannot be launched", package.kind());
            }
            let entry = package
                .entry_path()
                .ok_or_else(|| anyhow!("{package_id} declares no entry point"))?;
            if !entry.exists() {
                bail!(
                    "{package_id}: entry point {} does not exist{}",
                    entry.display(),
                    if package.kind() == Kind::Rust {
                        " (has it been built for wasm32-unknown-unknown?)"
                    } else {
                        ""
                    }
                );
            }
            (package.manifest.clone(), package.root.clone(), entry)
        };

        let kind = manifest.kind();
        let window_cfg = manifest.window.clone();

        // Register first: the app's own window and sandbox must exist before its `init`
        // runs, because `init` is allowed to draw and to read files.
        let app_id = {
            let mut kernel = self.kernel.borrow_mut();
            let id = kernel.register_app(
                package_id.to_owned(),
                manifest,
                root.clone(),
                args.to_owned(),
            );

            let screen = kernel.screen;
            let (w, h) = if window_cfg.fullscreen {
                screen
            } else {
                (window_cfg.default_width, window_cfg.default_height)
            };
            let flags = WindowFlags {
                resizable: window_cfg.resizable && !window_cfg.fullscreen,
                decorated: window_cfg.decorated && !window_cfg.fullscreen,
                visible: window_cfg.visible,
                always_on_top: window_cfg.always_on_top,
                always_on_bottom: window_cfg.always_on_bottom,
                // A window nobody can see cannot be un-minimized, and a fullscreen
                // surface is already as big as it gets.
                minimizable: window_cfg.minimizable && window_cfg.decorated,
                maximizable: window_cfg.maximizable && !window_cfg.fullscreen,
            };

            let title = kernel
                .registry
                .get(package_id)
                .map(|p| p.manifest.display_name().to_owned())
                .unwrap_or_else(|| package_id.to_owned());
            let window = kernel.compositor.create_window(id, title, w, h, flags, screen);
            if window_cfg.fullscreen {
                if let Some(win) = kernel.compositor.get_mut(window) {
                    win.x = 0;
                    win.y = 0;
                }
                // A plain fullscreen window sits at the bottom, under everything else;
                // an always-on-top one is an overlay and the compositor keeps it above.
                if !window_cfg.always_on_top {
                    kernel.compositor.lower(window);
                }
            }
            kernel.app_mut(id).unwrap().window = Some(window);
            id
        };

        let result = match kind {
            #[cfg(feature = "lua")]
            Kind::Lua => self.lua.load(app_id, &root, &entry, &self.kernel),
            #[cfg(feature = "python")]
            Kind::Python => self.python.load(app_id, &root, &entry, &self.kernel),
            #[cfg(feature = "wasm")]
            Kind::Rust => self.wasm.load(app_id, &root, &entry, &self.kernel),
            other => Err(anyhow!(
                "no host compiled in for {other} packages; rebuild retros with the matching feature"
            )),
        };

        match result {
            Ok(instance) => {
                // `init` is allowed to draw, and may have used a layer; flush before
                // anyone else can look at the window.
                self.kernel.borrow_mut().flush_layers(app_id);
                self.apps.push(LoadedApp { id: app_id, instance });
                Ok(app_id)
            }
            Err(e) => {
                // Roll back the registration so a failed load leaves no ghost window.
                self.kernel.borrow_mut().remove_app(app_id);
                Err(e)
            }
        }
    }

    /// Tick every app that is due this frame, then drain queued launches and closes.
    pub fn tick_all(&mut self, dt: f64) {
        // Ascending app id, which is launch order. `self.apps` is reordered by the
        // swap_remove below, so without this the relative order of two apps in a frame is
        // arbitrary -- and that matters: the shell is launched first, so ticking in id
        // order means the focus it grants from a click is already in place when the
        // clicked app runs. Otherwise an app saw the click that focused it only on the
        // *next* frame, and only on some frames, which reads as "clicks sometimes do
        // nothing".
        let due: Vec<AppId> = {
            let kernel = self.kernel.borrow();
            let mut ids: Vec<AppId> = self
                .apps
                .iter()
                .map(|a| a.id)
                .filter(|id| kernel.should_tick(*id))
                .collect();
            ids.sort_unstable();
            ids
        };

        for id in due {
            let Some(index) = self.apps.iter().position(|a| a.id == id) else { continue };
            // Take the instance out so `self` is not borrowed while app code runs.
            let mut app = self.apps.swap_remove(index);
            let started = std::time::Instant::now();
            let result = self.tick_one(&mut app.instance, dt);
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            self.apps.push(app);

            {
                let mut kernel = self.kernel.borrow_mut();
                if let Some(info) = kernel.app_mut(id) {
                    info.record_tick(elapsed);
                }
                // Deferred layers land now, before anything else can look at the window,
                // and the app's clip and layer selection are cleared so neither can leak
                // into the next frame.
                kernel.flush_layers(id);
            }

            if let Err(e) = result {
                let package = self
                    .kernel
                    .borrow()
                    .app(id)
                    .map(|a| a.package_id.clone())
                    .unwrap_or_default();
                eprintln!("retros: {package} crashed and was stopped: {e:#}");
                let mut kernel = self.kernel.borrow_mut();
                if let Some(app) = kernel.app_mut(id) {
                    app.crashed = true;
                }
                kernel.request_close(id);
            }
        }

        self.drain_pending();
    }

    fn tick_one(&mut self, instance: &mut AppInstance, dt: f64) -> Result<()> {
        match instance {
            #[cfg(feature = "lua")]
            AppInstance::Lua(_) => self.lua.tick(instance, dt, &self.kernel),
            #[cfg(feature = "python")]
            AppInstance::Python(_) => self.python.tick(instance, dt, &self.kernel),
            #[cfg(feature = "wasm")]
            AppInstance::Wasm(_) => self.wasm.tick(instance, dt, &self.kernel),
            #[cfg(not(any(feature = "lua", feature = "python", feature = "wasm")))]
            AppInstance::Never(never) => match *never {},
        }
    }

    /// Deliver an event to one app, ignoring apps that do not handle events.
    pub fn dispatch_event(&mut self, id: AppId, event: &str, arg: &str) {
        let Some(index) = self.apps.iter().position(|a| a.id == id) else { return };
        let mut app = self.apps.swap_remove(index);
        let result: Result<()> = match &mut app.instance {
            #[cfg(feature = "lua")]
            AppInstance::Lua(_) => self.lua.handle_event(&mut app.instance, event, arg, &self.kernel),
            #[cfg(feature = "python")]
            AppInstance::Python(_) => {
                self.python.handle_event(&mut app.instance, event, arg, &self.kernel)
            }
            #[cfg(feature = "wasm")]
            AppInstance::Wasm(_) => {
                self.wasm.handle_event(&mut app.instance, event, arg, &self.kernel)
            }
            #[cfg(not(any(feature = "lua", feature = "python", feature = "wasm")))]
            AppInstance::Never(never) => match *never {},
        };
        self.apps.push(app);
        // An event handler may draw too, for the same reason and with the same rule.
        self.kernel.borrow_mut().flush_layers(id);
        if let Err(e) = result {
            eprintln!("retros: error delivering {event:?}: {e:#}");
        }
    }

    /// Carry out the launches and closes queued during this frame's ticks.
    pub fn drain_pending(&mut self) {
        let (launches, closes, events) = {
            let mut kernel = self.kernel.borrow_mut();
            (
                kernel.take_pending_launches(),
                kernel.take_pending_closes(),
                kernel.take_pending_events(),
            )
        };

        for id in closes {
            self.stop(id);
        }

        for (target, event, arg) in events {
            self.dispatch_event(target, &event, &arg);
        }

        for launch in launches {
            // Launching an already-running package focuses it instead of starting a
            // second copy — the behaviour a taskbar or a file association wants.
            let running = self.kernel.borrow().app_by_package(&launch.package_id).map(|a| a.id);
            if let Some(existing) = running {
                let mut kernel = self.kernel.borrow_mut();
                if let Some(window) = kernel.window_of(existing) {
                    kernel.compositor.raise(window);
                    kernel.compositor.set_focus(window);
                }
                drop(kernel);
                if !launch.args.is_empty() {
                    if let Some(info) = self.kernel.borrow_mut().app_mut(existing) {
                        info.args = launch.args.clone();
                    }
                    self.dispatch_event(existing, "args", &launch.args);
                }
                continue;
            }

            if let Err(e) = self.launch(&launch.package_id, &launch.args) {
                eprintln!("retros: could not launch {}: {e:#}", launch.package_id);
            }
        }
    }

    /// Stop one app: give it a chance to clean up, then forget it entirely.
    ///
    /// A service that stops here is handed to the restart policy: without that, a
    /// crashed wallpaper would simply stay gone until the next boot.
    pub fn stop(&mut self, id: AppId) {
        let service = {
            let kernel = self.kernel.borrow();
            kernel.app(id).and_then(|a| {
                let package = a.package_id.clone();
                kernel
                    .registry
                    .get(&package)
                    .and_then(|p| p.manifest.service.as_ref())
                    .map(|s| (package, s.restart))
            })
        };
        let crashed = self.kernel.borrow().app(id).is_some_and(|a| a.crashed);

        self.stop_inner(id);

        if let Some((package, policy)) = service {
            let restart = self.kernel.borrow_mut().services.mark_stopped(
                &package,
                crashed,
                policy,
                if crashed { "crashed" } else { "exited" },
            );
            if restart {
                eprintln!("retros: restarting service {package}");
                if self.launch(&package, "").is_ok() {
                    self.kernel.borrow_mut().services.mark_running(&package);
                }
            }
        }
    }

    fn stop_inner(&mut self, id: AppId) {
        let Some(index) = self.apps.iter().position(|a| a.id == id) else { return };
        let mut app = self.apps.swap_remove(index);
        let result: Result<()> = match &mut app.instance {
            #[cfg(feature = "lua")]
            AppInstance::Lua(_) => self.lua.shutdown(&mut app.instance, &self.kernel),
            #[cfg(feature = "python")]
            AppInstance::Python(_) => self.python.shutdown(&mut app.instance, &self.kernel),
            #[cfg(feature = "wasm")]
            AppInstance::Wasm(_) => self.wasm.shutdown(&mut app.instance, &self.kernel),
            #[cfg(not(any(feature = "lua", feature = "python", feature = "wasm")))]
            AppInstance::Never(never) => match *never {},
        };
        if let Err(e) = result {
            eprintln!("retros: error shutting an app down: {e:#}");
        }
        self.kernel.borrow_mut().remove_app(id);
    }

    /// Stop everything, in reverse launch order.
    pub fn shutdown_all(&mut self) {
        while let Some(app) = self.apps.last() {
            let id = app.id;
            self.stop(id);
        }
    }

    /// Tell apps when focus moves, so they can redraw a caret or highlight.
    pub fn notify_focus_change(&mut self, previous: Option<AppId>, current: Option<AppId>) {
        if previous == current {
            return;
        }
        if let Some(p) = previous {
            self.dispatch_event(p, "blur", "");
        }
        if let Some(c) = current {
            self.dispatch_event(c, "focus", "");
        }
    }
}
