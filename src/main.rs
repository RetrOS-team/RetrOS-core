//! RetrOS core: window, frame loop and presentation (plans.md §3.9, §7).

use retros::{api, boot, config, display, kernel, registry, system};
#[cfg(feature = "mixins")]
use retros::mixin;

use std::num::NonZeroU32;
use std::rc::Rc;

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};

use crate::boot::Paths;
use crate::config::{SystemConfig, ThemeConfig};
use crate::display::{FrameBuffer, Resolution, ScaleMode};
use crate::kernel::Kernel;
use crate::registry::Registry;
use crate::system::System;

fn main() -> Result<()> {
    let paths = Paths::from_root(boot::locate_root());

    match boot::bootstrap(&paths)? {
        boot::Bootstrap::Created => {
            println!("retros: first run, created {}", paths.user.display());
        }
        boot::Bootstrap::AlreadyPresent => {}
    }

    let config = SystemConfig::load_or_default(&paths.system_toml());
    let theme = ThemeConfig::resolve(&paths.user_config, &config.theme);


    let registry = Registry::scan(&paths.packages, &paths.user_packages);
    registry.report_problems();
    if registry.is_empty() {
        eprintln!(
            "retros: no packages found in {} or {}",
            paths.packages.display(),
            paths.user_packages.display()
        );
    }

    // Mixins load before anything else: `on_boot` and `configure_display` both run
    // before the host window exists (§4.5).
    #[cfg(feature = "mixins")]
    let mixins = mixin::load_all(&config.mixins, &registry);
    #[cfg(feature = "mixins")]
    mixins.on_boot();

    let mut display = retros::resolve_display_config(&config, &registry, &paths);
    #[cfg(feature = "mixins")]
    mixins.configure_display(&mut display);

    let font = retros::load_font(&display);
    let cursors = display::CursorTheme::load_named(&paths.ui, &theme.cursor_theme);
    let (fb_w, fb_h) = match display.resolution {
        Resolution::Fixed { width, height } => (width, height),
        Resolution::Native => (config.window_width, config.window_height),
    };

    let kernel = Kernel::new(
        paths,
        config.clone(),
        theme,
        registry,
        display,
        font,
        cursors,
        (fb_w, fb_h),
    );
    let mut system = System::new(kernel)?;
    start_everything(&mut system);

    let event_loop = EventLoop::new().context("creating the event loop")?;
    event_loop.set_control_flow(ControlFlow::Poll);

    let mut app = RetrOsApp {
        system,
        config,
        window: None,
        surface: None,
        _context: None,
        framebuffer: FrameBuffer::new(fb_w, fb_h),
        present: FrameBuffer::new(fb_w, fb_h),
        transform: PresentTransform { scale: 1.0, offset_x: 0, offset_y: 0 },
        #[cfg(feature = "mixins")]
        mixins,
    };

    event_loop.run_app(&mut app).context("running the event loop")?;
    app.system.shutdown_all();
    Ok(())
}

/// Launch the shell, then the services, then whatever `RETROS_LAUNCH` names.
///
/// Split out of `main` because `reboot` runs exactly this again against a freshly built
/// system -- if the two paths were separate they would drift, and a reboot would come
/// back subtly unlike a cold start.
fn start_everything(system: &mut System) {
    let boot_package = system.kernel.borrow().config.boot_package.clone();
    if !boot_package.is_empty() {
        if let Err(e) = system.launch(&boot_package, "") {
            eprintln!("retros: could not launch the boot package {boot_package:?}: {e:#}");
            eprintln!("retros: continuing with an empty desktop");
        }
    }

    // Services come up after the shell, in dependency order, so anything declaring
    // `after = ["desktop-interface"]` can already see the shell's published state.
    system.start_services();

    // Developer aid: `RETROS_LAUNCH=console,file-manager cargo run` opens packages at
    // boot without clicking through the launcher.
    if let Ok(extra) = std::env::var("RETROS_LAUNCH") {
        for id in extra.split(',').map(str::trim).filter(|id| !id.is_empty()) {
            if let Err(e) = system.launch(id, "") {
                eprintln!("retros: RETROS_LAUNCH could not start {id}: {e:#}");
            }
        }
    }
}

/// How the logical framebuffer maps onto the host window.
#[derive(Debug, Clone, Copy)]
struct PresentTransform {
    scale: f32,
    offset_x: i32,
    offset_y: i32,
}

impl PresentTransform {
    /// Host window pixel -> logical framebuffer pixel.
    fn to_logical(&self, x: f64, y: f64) -> (i32, i32) {
        let lx = (x as f32 - self.offset_x as f32) / self.scale;
        let ly = (y as f32 - self.offset_y as f32) / self.scale;
        (lx.floor() as i32, ly.floor() as i32)
    }
}

struct RetrOsApp {
    system: System,
    config: SystemConfig,
    window: Option<Rc<Window>>,
    surface: Option<softbuffer::Surface<Rc<Window>, Rc<Window>>>,
    _context: Option<softbuffer::Context<Rc<Window>>>,
    /// The logical framebuffer everything is composited into.
    framebuffer: FrameBuffer,
    /// The physical, upscaled buffer that is handed to the window.
    present: FrameBuffer,
    transform: PresentTransform,
    #[cfg(feature = "mixins")]
    mixins: mixin::MixinSet,
}

impl RetrOsApp {
    fn initial_window_size(&self) -> LogicalSize<u32> {
        let kernel = self.system.kernel.borrow();
        match kernel.display.resolution {
            Resolution::Fixed { width, height } => {
                let scale = self.config.window_scale.clamp(1, 8);
                LogicalSize::new(width * scale, height * scale)
            }
            Resolution::Native => {
                LogicalSize::new(self.config.window_width, self.config.window_height)
            }
        }
    }

    /// Recompute the framebuffer size and present transform for a new window size.
    fn resize(&mut self, win_w: u32, win_h: u32) {
        let (win_w, win_h) = (win_w.max(1), win_h.max(1));
        let (resolution, integer_scale) = {
            let kernel = self.system.kernel.borrow();
            (kernel.display.resolution, kernel.display.integer_scale)
        };

        let (fb_w, fb_h) = match resolution {
            Resolution::Native => (win_w, win_h),
            Resolution::Fixed { width, height } => (width, height),
        };

        self.framebuffer.resize(fb_w, fb_h);
        self.present.resize(win_w, win_h);

        let mut scale = (win_w as f32 / fb_w as f32).min(win_h as f32 / fb_h as f32);
        if integer_scale && scale >= 1.0 {
            scale = scale.floor();
        }
        let scaled_w = (fb_w as f32 * scale).round() as i32;
        let scaled_h = (fb_h as f32 * scale).round() as i32;

        self.transform = PresentTransform {
            scale,
            offset_x: (win_w as i32 - scaled_w) / 2,
            offset_y: (win_h as i32 - scaled_h) / 2,
        };

        let mut kernel = self.system.kernel.borrow_mut();
        kernel.set_screen_size(fb_w, fb_h);
    }

    fn frame(&mut self) {
        let dt = {
            let mut kernel = self.system.kernel.borrow_mut();
            kernel.clock.tick()
        };

        let focus_before = self.system.kernel.borrow().compositor.focused_owner();

        self.system.tick_all(dt);

        let focus_after = self.system.kernel.borrow().compositor.focused_owner();
        self.system.notify_focus_change(focus_before, focus_after);

        // Compose: windows, then the cursor, then palette quantization.
        {
            let kernel = self.system.kernel.borrow();
            let font = kernel.font.clone();
            kernel.compositor.composite(&mut self.framebuffer, &font);
        }
        {
            let mut kernel = self.system.kernel.borrow_mut();
            api::apply_screen_commands(&mut kernel, &mut self.framebuffer);
            api::draw_system_cursor(&kernel, &mut self.framebuffer);
            kernel.display.palette.apply(self.framebuffer.pixels_mut());
            // The shell re-asks for a shape every frame it wants one, so a crashed or
            // closed shell cannot leave a resize cursor stuck on the screen.
            kernel.cursor_shape.clear();
            kernel.cursor_shape.push_str("default");
        }

        self.present_frame();

        // Input edges are consumed by this frame; clear them before the next batch of
        // events arrives.
        self.system.kernel.borrow_mut().input.begin_frame();

        if self.system.kernel.borrow().reboot {
            self.reboot();
        } else if self.system.kernel.borrow().quit {
            self.system.shutdown_all();
        }
    }

    /// Restart the whole system in place.
    ///
    /// Everything is rebuilt from disk -- config, theme, registry, display profile, font,
    /// cursors -- so a reboot picks up exactly the changes a cold start would. The host
    /// window and the event loop survive, which is the entire point: the user gets the
    /// new theme without going back to a terminal.
    fn reboot(&mut self) {
        println!("retros: rebooting");
        self.system.shutdown_all();

        let paths = Paths::from_root(boot::locate_root());
        if let Err(e) = boot::bootstrap(&paths) {
            eprintln!("retros: reboot could not prepare {}: {e:#}", paths.user.display());
            return;
        }

        let config = SystemConfig::load_or_default(&paths.system_toml());
        let theme = ThemeConfig::resolve(&paths.user_config, &config.theme);
        let registry = Registry::scan(&paths.packages, &paths.user_packages);
        registry.report_problems();

        let display = retros::resolve_display_config(&config, &registry, &paths);
        let font = retros::load_font(&display);
        let cursors = display::CursorTheme::load_named(&paths.ui, &theme.cursor_theme);
        let screen = match display.resolution {
            Resolution::Fixed { width, height } => (width, height),
            Resolution::Native => (self.framebuffer.width(), self.framebuffer.height()),
        };

        let kernel =
            Kernel::new(paths, config.clone(), theme, registry, display, font, cursors, screen);
        match System::new(kernel) {
            Ok(system) => {
                self.system = system;
                self.config = config;
            }
            Err(e) => {
                // The old system is already shut down, so there is nothing to fall back
                // to; say so plainly rather than leaving a frozen desktop.
                eprintln!("retros: reboot failed and the system is now empty: {e:#}");
                return;
            }
        }

        start_everything(&mut self.system);

        // The framebuffer may need a different size for the new profile, and the window
        // has not changed size, so nothing else would recompute it.
        if let Some(window) = &self.window {
            let size = window.inner_size();
            self.resize(size.width, size.height);
        }
    }

    fn present_frame(&mut self) {
        let (overlay, intensity, smooth) = {
            let kernel = self.system.kernel.borrow();
            (
                kernel.display.overlay,
                kernel.display.overlay_intensity,
                kernel.display.scale_mode == ScaleMode::Smooth,
            )
        };

        self.present.clear(0xFF00_0000);
        self.present.blit_scaled(
            &self.framebuffer,
            self.transform.offset_x,
            self.transform.offset_y,
            (self.framebuffer.width() as f32 * self.transform.scale).round() as u32,
            (self.framebuffer.height() as f32 * self.transform.scale).round() as u32,
            smooth,
        );

        // Overlays run at physical resolution so a scanline stays one pixel thin however
        // far the picture was scaled up.
        let (pw, ph) = (self.present.width(), self.present.height());
        overlay.apply(self.present.pixels_mut(), pw, ph, intensity);

        #[cfg(feature = "mixins")]
        self.mixins.post_process_frame(&mut self.present);

        let Some(surface) = self.surface.as_mut() else { return };
        let (Some(w), Some(h)) = (NonZeroU32::new(pw), NonZeroU32::new(ph)) else { return };
        if surface.resize(w, h).is_err() {
            return;
        }
        let Ok(mut buffer) = surface.buffer_mut() else { return };
        buffer.copy_from_slice(self.present.pixels());
        let _ = buffer.present();
    }
}

impl ApplicationHandler for RetrOsApp {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }

        let attributes = Window::default_attributes()
            .with_title("RetrOS")
            .with_inner_size(self.initial_window_size());
        let hide_cursor = self.system.kernel.borrow().theme.hide_system_cursor;

        let window = match event_loop.create_window(attributes) {
            Ok(w) => Rc::new(w),
            Err(e) => {
                eprintln!("retros: could not create a window: {e}");
                event_loop.exit();
                return;
            }
        };

        match softbuffer::Context::new(window.clone())
            .and_then(|ctx| softbuffer::Surface::new(&ctx, window.clone()).map(|s| (ctx, s)))
        {
            Ok((ctx, surface)) => {
                self._context = Some(ctx);
                self.surface = Some(surface);
            }
            Err(e) => {
                eprintln!("retros: could not create a drawing surface: {e}");
                event_loop.exit();
                return;
            }
        }

        // RetrOS draws its own pointer, so the host one is turned off over the window.
        // Two pointers a few pixels apart is worse than either alone -- and the drawn one
        // is the one that matches the desktop's scale and theme.
        window.set_cursor_visible(!hide_cursor);

        let size = window.inner_size();
        self.window = Some(window);
        self.resize(size.width, size.height);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),

            WindowEvent::Resized(size) => self.resize(size.width, size.height),

            WindowEvent::Focused(false) => {
                // Drop held keys so nothing stays stuck down while we are in the
                // background.
                self.system.kernel.borrow_mut().input.clear_all();
            }

            WindowEvent::KeyboardInput { event, .. } => {
                let mut kernel = self.system.kernel.borrow_mut();
                kernel.input.on_key(event.physical_key, &event.logical_key, event.state, event.repeat);
                if let Some(text) = &event.text {
                    if event.state.is_pressed() {
                        kernel.input.on_text(text);
                    }
                }
            }

            WindowEvent::CursorMoved { position, .. } => {
                let (x, y) = self.transform.to_logical(position.x, position.y);
                self.system.kernel.borrow_mut().input.on_mouse_move(x, y);
            }

            WindowEvent::MouseInput { state, button, .. } => {
                self.system.kernel.borrow_mut().input.on_mouse_button(button, state);
            }

            WindowEvent::MouseWheel { delta, .. } => {
                let amount = match delta {
                    winit::event::MouseScrollDelta::LineDelta(_, y) => y,
                    winit::event::MouseScrollDelta::PixelDelta(p) => p.y as f32 / 20.0,
                };
                self.system.kernel.borrow_mut().input.on_wheel(amount);
            }

            WindowEvent::RedrawRequested => {
                self.frame();
                if self.system.kernel.borrow().quit {
                    event_loop.exit();
                }
            }

            _ => {}
        }
    }

    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        if let Some(window) = &self.window {
            window.request_redraw();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_present_transform_centres_and_scales() {
        // A 100x100 framebuffer in a 300x400 window: scale 3, letterboxed vertically.
        let t = PresentTransform { scale: 3.0, offset_x: 0, offset_y: 50 };
        assert_eq!(t.to_logical(0.0, 50.0), (0, 0));
        assert_eq!(t.to_logical(299.0, 349.0), (99, 99));
        assert_eq!(t.to_logical(3.0, 53.0), (1, 1));
    }

    #[test]
    fn points_in_the_letterbox_map_outside_the_framebuffer() {
        let t = PresentTransform { scale: 2.0, offset_x: 10, offset_y: 0 };
        let (x, _) = t.to_logical(2.0, 0.0);
        assert!(x < 0, "left of the picture must be negative, got {x}");
    }
}
