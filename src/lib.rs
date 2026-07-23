//! The RetrOS engine.
//!
//! Split into a library and a thin binary so the whole system can be driven headlessly
//! from integration tests: the frame loop and window live in `main.rs`, everything else
//! lives here and can be exercised without opening a window.
//!
//! Start with [`kernel::Kernel`] (all engine state), [`api`] (the one implementation of
//! the app-facing API) and [`system::System`] (launching and ticking apps).

pub mod api;
pub mod boot;
pub mod config;
pub mod desktop;
pub mod display;
pub mod fs;
pub mod input;
pub mod kernel;
pub mod manifest;
pub mod memory;
pub mod net;
#[cfg(feature = "mixins")]
pub mod mixin;
pub mod random;
pub mod registry;
pub mod service;
pub mod settings;
pub mod runtime;
pub mod system;
pub mod time;

use std::path::Path;

use anyhow::Result;

use crate::boot::Paths;
use crate::config::{SystemConfig, ThemeConfig};
use crate::display::{DisplayConfig, Font, Overlay, Palette, Resolution, ScaleMode};
use crate::kernel::Kernel;
use crate::manifest::Kind;
use crate::registry::Registry;
use crate::system::System;

/// Build the display configuration from the active profile package, if any.
///
/// With no profile the core has no opinion: the framebuffer follows the host window at
/// native resolution, in true color, with no overlay. Chunky pixels, palettes and CRT
/// effects are things a *package* asks for (plans.md §4.4).
pub fn resolve_display_config(
    config: &SystemConfig,
    registry: &Registry,
    paths: &Paths,
) -> DisplayConfig {
    let Some(profile_id) = config.profile_id() else {
        return DisplayConfig::default();
    };

    let Some(package) = registry.get(profile_id) else {
        eprintln!(
            "retros: display_profile {profile_id:?} is not installed; using native resolution"
        );
        return DisplayConfig::default();
    };
    if package.kind() != Kind::Profile {
        eprintln!("retros: {profile_id:?} is a {} package, not a profile", package.kind());
        return DisplayConfig::default();
    }
    let Some(d) = package.manifest.display.as_ref() else {
        return DisplayConfig::default();
    };

    // The manifest was validated at parse time, so these lookups cannot fail.
    DisplayConfig {
        resolution: Resolution::Fixed { width: d.width, height: d.height },
        scale_mode: ScaleMode::parse(&d.scale_mode).unwrap_or_default(),
        palette: Palette::by_name(&d.palette).unwrap_or(Palette::TrueColor),
        overlay: Overlay::parse(&d.overlay).unwrap_or_default(),
        overlay_intensity: d.overlay_intensity.clamp(0.0, 1.0),
        integer_scale: d.integer_scale,
        // A profile's font path is relative to the install root so it can point at the
        // shared `ui/fonts/` assets instead of shipping its own copy.
        font: d.font.as_ref().map(|f| paths.root.join(f)),
    }
}

pub fn load_font(display: &DisplayConfig) -> Font {
    match &display.font {
        Some(path) => match Font::load(path) {
            Ok(font) => font,
            Err(e) => {
                eprintln!("retros: {e:#}; falling back to the built-in font");
                Font::builtin()
            }
        },
        None => Font::builtin(),
    }
}

/// Everything `main()` does before opening a window, in one call.
///
/// Integration tests use this to bring the whole system up headlessly, which is what
/// makes it possible to assert on what apps actually drew.
pub fn boot_system(root: &Path) -> Result<System> {
    boot_system_with_screen(root, None)
}

/// The same, with the native framebuffer size supplied by the caller.
///
/// A reboot passes the size the host window already has: the window does not change when
/// the system underneath it restarts, and a profile-less system would otherwise snap back
/// to the size in `system.toml` rather than keeping the one the user resized to.
pub fn boot_system_with_screen(root: &Path, native: Option<(u32, u32)>) -> Result<System> {
    let paths = Paths::from_root(root.to_path_buf());
    boot::bootstrap(&paths)?;

    let config = SystemConfig::load_or_default(&paths.system_toml());
    let theme = ThemeConfig::resolve(&paths.user_config, &config.theme);
    let registry = Registry::scan_dirs(&paths.user_packages, &paths.dev_packages);
    registry.report_problems();

    let display = resolve_display_config(&config, &registry, &paths);
    let font = load_font(&display);
    let cursors = display::CursorTheme::load_named(&paths.ui, &theme.cursor_theme);
    let screen = match display.resolution {
        Resolution::Fixed { width, height } => (width, height),
        Resolution::Native => native.unwrap_or((config.window_width, config.window_height)),
    };

    let kernel = Kernel::new(paths, config, theme, registry, display, font, cursors, screen);
    System::new(kernel)
}
