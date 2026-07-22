//! `system.toml` and `theme.toml` (plans.md §8).
//!
//! Both live in `user/config/`, are copied there from `configs/default/` on first boot,
//! and are never overwritten again — a core update must not clobber a user's settings.

use std::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::display::compositor::ChromeTheme;
use crate::settings::SettingsSection;
use crate::display::rgb;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct SystemConfig {
    /// Package launched automatically at boot (§7 step 5).
    pub boot_package: String,
    /// Services turned off by the user. Everything else with `[service] autostart` runs
    /// at boot; see `service.rs`.
    pub services_disabled: Vec<String>,
    /// Active display profile package id. Empty means "no profile": the framebuffer
    /// follows the host window at native resolution, which is the core's own default.
    pub display_profile: String,
    /// Mixin package ids to load at boot, in order (§4.5).
    pub mixins: Vec<String>,
    /// Initial host window size in real pixels. Ignored once the user resizes.
    pub window_width: u32,
    pub window_height: u32,
    /// Multiplier applied to a *profile's* fixed resolution when sizing the initial host
    /// window, so a 384x216 profile can open at a usable size.
    pub window_scale: u32,
    pub target_fps: u32,
    pub language: String,
    /// Active theme, by file name in `user/config/themes/`. Empty means
    /// `user/config/theme.toml`, which is what a system upgraded from before themes
    /// were a directory still has.
    pub theme: String,
    /// Free-form action -> key-name map, read by the shell rather than the core.
    pub keybinds: BTreeMap<String, String>,
}

impl Default for SystemConfig {
    fn default() -> Self {
        Self {
            boot_package: "desktop-interface".to_owned(),
            services_disabled: Vec::new(),
            display_profile: String::new(),
            mixins: Vec::new(),
            window_width: 1152,
            window_height: 648,
            window_scale: 3,
            target_fps: 60,
            language: "en".to_owned(),
            theme: "azure".to_owned(),
            keybinds: BTreeMap::new(),
        }
    }
}

impl SystemConfig {
    /// Load, falling back to defaults with a warning rather than refusing to boot. A
    /// broken config file should never leave the user with no way back in.
    pub fn load_or_default(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str(&text) {
                Ok(cfg) => cfg,
                Err(e) => {
                    eprintln!(
                        "retros: {} is invalid ({e}); falling back to defaults",
                        path.display()
                    );
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    /// The reserved package id under which the engine's own configuration appears in the
    /// settings app.
    ///
    /// The core is not a package and has no manifest, so it cannot declare a `[settings]`
    /// schema the way everything else does. It contributes a synthetic one instead --
    /// which is better than the alternative of a settings app that special-cases the
    /// system, since every other consumer of the settings API gets it for free too.
    pub const SETTINGS_ID: &'static str = "system";

    /// The schema for that page. `themes`, `profiles` and `boot_packages` are the choices
    /// available on this install, so the page offers what exists rather than free text
    /// the user can get wrong.
    pub fn settings_schema(
        themes: &[String],
        profiles: &[String],
        boot_packages: &[String],
    ) -> SettingsSection {
        use crate::settings::{OptionDef, OptionType};

        let option = |key: &str, label: &str, kind: OptionType, default: String, help: &str| {
            OptionDef {
                key: key.to_owned(),
                label: Some(label.to_owned()),
                kind,
                default,
                choices: Vec::new(),
                help: help.to_owned(),
                min: None,
                max: None,
            }
        };
        let d = SystemConfig::default();

        let mut theme_choices = themes.to_vec();
        if theme_choices.is_empty() {
            theme_choices.push(d.theme.clone());
        }
        // An empty profile is a real, meaningful choice -- it means "native resolution,
        // follow the window" -- so it is offered rather than hidden.
        let mut profile_choices = vec![String::new()];
        profile_choices.extend(profiles.iter().cloned());

        let mut options = vec![
            OptionDef {
                choices: theme_choices,
                ..option("theme", "Theme", OptionType::Enum, d.theme.clone(),
                    "Colors and window chrome. Applies at the next boot.")
            },
            OptionDef {
                choices: profile_choices,
                ..option("display_profile", "Display profile", OptionType::Enum,
                    d.display_profile.clone(),
                    "Framebuffer resolution, palette and scaling. Empty means native: the \
                     framebuffer follows the window, in true color. Applies at the next boot.")
            },
            OptionDef {
                min: Some(1),
                max: Some(8),
                ..option("window_scale", "Window scale", OptionType::Int,
                    d.window_scale.to_string(),
                    "How many real pixels one framebuffer pixel occupies when a profile \
                     is active. Applies at the next boot.")
            },
            OptionDef {
                min: Some(160),
                max: Some(7680),
                ..option("window_width", "Window width", OptionType::Int,
                    d.window_width.to_string(),
                    "Initial host window size, in real pixels. Used when no profile is \
                     active. Applies at the next boot.")
            },
            OptionDef {
                min: Some(120),
                max: Some(4320),
                ..option("window_height", "Window height", OptionType::Int,
                    d.window_height.to_string(), "")
            },
            OptionDef {
                min: Some(15),
                max: Some(240),
                ..option("target_fps", "Target frame rate", OptionType::Int,
                    d.target_fps.to_string(),
                    "Frames per second the loop aims for. Takes effect immediately.")
            },
            option("language", "Language", OptionType::Text, d.language.clone(),
                "Read by packages, not by the core."),
        ];

        if !boot_packages.is_empty() {
            options.insert(0, OptionDef {
                choices: boot_packages.to_vec(),
                ..option("boot_package", "Shell", OptionType::Enum, d.boot_package.clone(),
                    "The package launched at boot. Change this only if you have another \
                     desktop shell installed -- the wrong value boots to an empty screen.")
            });
        }

        SettingsSection {
            category: "System".to_owned(),
            parent: String::new(),
            title: "RetrOS".to_owned(),
            options,
        }
    }

    /// Read one field by the key its schema uses.
    pub fn get_field(&self, key: &str) -> Option<String> {
        Some(match key {
            "boot_package" => self.boot_package.clone(),
            "theme" => self.theme.clone(),
            "display_profile" => self.display_profile.clone(),
            "window_scale" => self.window_scale.to_string(),
            "window_width" => self.window_width.to_string(),
            "window_height" => self.window_height.to_string(),
            "target_fps" => self.target_fps.to_string(),
            "language" => self.language.clone(),
            _ => return None,
        })
    }

    /// Write one field. The value has already been validated against the schema, so the
    /// parses here cannot fail in practice -- but an unparseable number is ignored rather
    /// than panicking, because this is reachable from package code.
    pub fn set_field(&mut self, key: &str, value: &str) -> bool {
        match key {
            "boot_package" => self.boot_package = value.to_owned(),
            "theme" => self.theme = value.to_owned(),
            "display_profile" => self.display_profile = value.to_owned(),
            "window_scale" => match value.parse() {
                Ok(v) => self.window_scale = v,
                Err(_) => return false,
            },
            "window_width" => match value.parse() {
                Ok(v) => self.window_width = v,
                Err(_) => return false,
            },
            "window_height" => match value.parse() {
                Ok(v) => self.window_height = v,
                Err(_) => return false,
            },
            "target_fps" => match value.parse() {
                Ok(v) => self.target_fps = v,
                Err(_) => return false,
            },
            "language" => self.language = value.to_owned(),
            _ => return false,
        }
        true
    }

    pub fn profile_id(&self) -> Option<&str> {
        let id = self.display_profile.trim();
        (!id.is_empty()).then_some(id)
    }
}

/// Parse a color written as `#RGB`, `#RRGGBB` or `#AARRGGBB`, falling back on nonsense.
pub fn parse_color(text: &str, fallback: u32) -> u32 {
    let s = text.trim().trim_start_matches('#');
    let parsed = match s.len() {
        3 => u32::from_str_radix(s, 16).ok().map(|v| {
            let (r, g, b) = ((v >> 8) & 0xF, (v >> 4) & 0xF, v & 0xF);
            0xFF00_0000 | (r * 17) << 16 | (g * 17) << 8 | (b * 17)
        }),
        6 => u32::from_str_radix(s, 16).ok().map(|v| 0xFF00_0000 | v),
        8 => u32::from_str_radix(s, 16).ok(),
        _ => None,
    };
    parsed.unwrap_or(fallback)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeConfig {
    pub name: String,
    /// Window chrome, consumed by the compositor.
    pub title_bar_height: u32,
    pub border_width: u32,
    pub title_active: String,
    /// Right-hand stop of the title bar fade. Equal to `title_active` means flat.
    pub title_active_2: String,
    pub title_inactive: String,
    pub title_inactive_2: String,
    pub title_text_active: String,
    pub title_text_inactive: String,
    /// The face gray, and the four bevel shades drawn around it.
    pub face: String,
    pub highlight: String,
    pub light: String,
    pub shadow_edge: String,
    pub dark: String,
    pub button_glyph: String,
    pub desktop_background: String,
    pub shadow: String,
    /// Shell-facing colors. The core does not use these; it republishes the whole theme
    /// into shared memory under `theme.*` so `desktop-interface` can pick them up.
    pub accent: String,
    pub panel: String,
    pub panel_text: String,
    pub text: String,
    pub text_muted: String,
    pub text_disabled: String,
    /// Sunken fields: list boxes, text areas, the console.
    pub field: String,
    pub field_text: String,
    pub selection: String,
    pub selection_text: String,
    pub cursor_fill: String,
    pub cursor_outline: String,
    /// `.pointer` cursor theme, resolved relative to `ui/cursors/`. Empty means the
    /// built-in arrow, which needs no asset and therefore never fails to load.
    pub cursor_theme: String,
    /// Hide the host operating system's pointer over the RetrOS window.
    ///
    /// On by default: RetrOS draws its own cursor, and two pointers a few pixels apart
    /// is worse than either alone. Turn it off if a driver or compositor makes the drawn
    /// one lag behind the real one.
    pub hide_system_cursor: bool,
}

impl Default for ThemeConfig {
    fn default() -> Self {
        // The defaults are the Windows 95 system colors, because that is the look the
        // shipped theme reproduces and a half-themed system reads as broken.
        Self {
            name: "classic".to_owned(),
            title_bar_height: 18,
            border_width: 3,
            title_active: "#000080".to_owned(),
            title_active_2: "#1060a8".to_owned(),
            title_inactive: "#808080".to_owned(),
            title_inactive_2: "#b0b0b0".to_owned(),
            title_text_active: "#ffffff".to_owned(),
            title_text_inactive: "#d8d8d8".to_owned(),
            face: "#c0c0c0".to_owned(),
            highlight: "#ffffff".to_owned(),
            light: "#dfdfdf".to_owned(),
            shadow_edge: "#808080".to_owned(),
            dark: "#000000".to_owned(),
            button_glyph: "#000000".to_owned(),
            desktop_background: "#008080".to_owned(),
            shadow: "#00000000".to_owned(),
            accent: "#000080".to_owned(),
            panel: "#c0c0c0".to_owned(),
            panel_text: "#000000".to_owned(),
            text: "#000000".to_owned(),
            text_muted: "#404040".to_owned(),
            text_disabled: "#808080".to_owned(),
            field: "#ffffff".to_owned(),
            field_text: "#000000".to_owned(),
            selection: "#000080".to_owned(),
            selection_text: "#ffffff".to_owned(),
            cursor_fill: "#ffffff".to_owned(),
            cursor_outline: "#000000".to_owned(),
            cursor_theme: "default".to_owned(),
            hide_system_cursor: true,
        }
    }
}

impl ThemeConfig {
    /// Load the theme named in `system.toml`.
    ///
    /// Falls back down a chain -- named theme, then the single `theme.toml`, then the
    /// built-in colors -- because a missing or broken theme must never be the reason a
    /// desktop will not come up. Each step that had to fall back says so.
    pub fn resolve(user_config: &Path, name: &str) -> Self {
        let name = name.trim();
        if !name.is_empty() {
            let path = user_config.join("themes").join(format!("{name}.toml"));
            if path.exists() {
                return Self::load_or_default(&path);
            }
            eprintln!("retros: no theme called {name:?} in {}/themes; using theme.toml",
                user_config.display());
        }
        Self::load_or_default(&user_config.join("theme.toml"))
    }

    /// Every theme the user could switch to, by name.
    pub fn available(user_config: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(user_config.join("themes"))
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| {
                let path = e.path();
                if path.extension()? != "toml" {
                    return None;
                }
                Some(path.file_stem()?.to_string_lossy().into_owned())
            })
            .collect();
        names.sort();
        names
    }

    pub fn load_or_default(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => match toml::from_str(&text) {
                Ok(cfg) => cfg,
                Err(e) => {
                    eprintln!("retros: {} is invalid ({e}); using the default theme", path.display());
                    Self::default()
                }
            },
            Err(_) => Self::default(),
        }
    }

    pub fn chrome(&self) -> ChromeTheme {
        let d = ChromeTheme::default();
        ChromeTheme {
            title_bar_height: self.title_bar_height.clamp(6, 64),
            border_width: self.border_width.min(8),
            title_active: parse_color(&self.title_active, d.title_active),
            title_active_2: parse_color(&self.title_active_2, d.title_active_2),
            title_inactive: parse_color(&self.title_inactive, d.title_inactive),
            title_inactive_2: parse_color(&self.title_inactive_2, d.title_inactive_2),
            title_text_active: parse_color(&self.title_text_active, d.title_text_active),
            title_text_inactive: parse_color(&self.title_text_inactive, d.title_text_inactive),
            face: parse_color(&self.face, d.face),
            highlight: parse_color(&self.highlight, d.highlight),
            light: parse_color(&self.light, d.light),
            shadow_edge: parse_color(&self.shadow_edge, d.shadow_edge),
            dark: parse_color(&self.dark, d.dark),
            button_glyph: parse_color(&self.button_glyph, d.button_glyph),
            desktop_background: parse_color(&self.desktop_background, d.desktop_background),
            shadow: parse_color(&self.shadow, d.shadow),
        }
    }

    pub fn cursor_colors(&self) -> (u32, u32) {
        (
            parse_color(&self.cursor_fill, rgb(0xFF, 0xFF, 0xFF)),
            parse_color(&self.cursor_outline, rgb(0x00, 0x00, 0x00)),
        )
    }

    /// Flattened `key -> value` pairs published into shared memory as `theme.<key>`.
    ///
    /// Everything a package could reasonably need to look native is here, because the
    /// alternative is each package inventing its own gray and the desktop looking like
    /// five different systems stapled together.
    pub fn as_shared_entries(&self) -> Vec<(String, String)> {
        vec![
            ("name".into(), self.name.clone()),
            ("accent".into(), self.accent.clone()),
            ("panel".into(), self.panel.clone()),
            ("panel_text".into(), self.panel_text.clone()),
            ("text".into(), self.text.clone()),
            ("text_muted".into(), self.text_muted.clone()),
            ("text_disabled".into(), self.text_disabled.clone()),
            ("face".into(), self.face.clone()),
            ("highlight".into(), self.highlight.clone()),
            ("light".into(), self.light.clone()),
            ("shadow_edge".into(), self.shadow_edge.clone()),
            ("dark".into(), self.dark.clone()),
            ("field".into(), self.field.clone()),
            ("field_text".into(), self.field_text.clone()),
            ("selection".into(), self.selection.clone()),
            ("selection_text".into(), self.selection_text.clone()),
            ("desktop_background".into(), self.desktop_background.clone()),
            ("title_active".into(), self.title_active.clone()),
            ("title_active_2".into(), self.title_active_2.clone()),
            ("title_text_active".into(), self.title_text_active.clone()),
            ("title_bar_height".into(), self.title_bar_height.to_string()),
            ("border_width".into(), self.border_width.to_string()),
        ]
    }
}

/// Write a config struct out as TOML, used by `boot.rs` when scaffolding is missing.
pub fn write_toml<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let text = toml::to_string_pretty(value).context("serializing config")?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_parse_in_every_supported_form() {
        assert_eq!(parse_color("#ff0000", 0), 0xFFFF_0000);
        assert_eq!(parse_color("ff0000", 0), 0xFFFF_0000);
        assert_eq!(parse_color("#f00", 0), 0xFFFF_0000);
        assert_eq!(parse_color("#80ff0000", 0), 0x80FF_0000);
        assert_eq!(parse_color("  #00ff00  ", 0), 0xFF00_FF00);
    }

    #[test]
    fn malformed_colors_fall_back_instead_of_panicking() {
        assert_eq!(parse_color("not-a-color", 0xDEAD_BEEF), 0xDEAD_BEEF);
        assert_eq!(parse_color("#12345", 0xDEAD_BEEF), 0xDEAD_BEEF);
        assert_eq!(parse_color("", 0xDEAD_BEEF), 0xDEAD_BEEF);
    }

    #[test]
    fn a_partial_system_config_keeps_defaults_for_everything_else() {
        let cfg: SystemConfig = toml::from_str(r#"boot_package = "console""#).unwrap();
        assert_eq!(cfg.boot_package, "console");
        assert_eq!(cfg.target_fps, 60);
        assert_eq!(cfg.display_profile, "");
        assert!(cfg.profile_id().is_none());
    }

    #[test]
    fn an_empty_profile_id_means_native_resolution() {
        let mut cfg = SystemConfig::default();
        assert!(cfg.profile_id().is_none());
        cfg.display_profile = "   ".into();
        assert!(cfg.profile_id().is_none());
        cfg.display_profile = "profile-retro-crt".into();
        assert_eq!(cfg.profile_id(), Some("profile-retro-crt"));
    }

    #[test]
    fn a_broken_config_file_falls_back_to_defaults() {
        let dir = std::env::temp_dir().join(format!("retros-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("system.toml");
        std::fs::write(&path, "this is not valid toml {{{").unwrap();
        let cfg = SystemConfig::load_or_default(&path);
        assert_eq!(cfg.boot_package, SystemConfig::default().boot_package);
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn theme_colors_reach_the_chrome() {
        let mut theme = ThemeConfig::default();
        theme.title_active = "#123456".into();
        theme.title_bar_height = 20;
        let chrome = theme.chrome();
        assert_eq!(chrome.title_active, 0xFF12_3456);
        assert_eq!(chrome.title_bar_height, 20);
    }

    #[test]
    fn absurd_chrome_metrics_are_clamped() {
        let mut theme = ThemeConfig::default();
        theme.title_bar_height = 9999;
        theme.border_width = 9999;
        let chrome = theme.chrome();
        assert_eq!(chrome.title_bar_height, 64);
        assert_eq!(chrome.border_width, 8);
    }

    #[test]
    fn default_configs_round_trip_through_toml() {
        let sys = SystemConfig::default();
        let text = toml::to_string_pretty(&sys).unwrap();
        let back: SystemConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.boot_package, sys.boot_package);

        let theme = ThemeConfig::default();
        let text = toml::to_string_pretty(&theme).unwrap();
        let back: ThemeConfig = toml::from_str(&text).unwrap();
        assert_eq!(back.accent, theme.accent);
    }
}
