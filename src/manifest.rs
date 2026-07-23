//! `package.toml` parsing and validation (plans.md §4.2, §4.4, §4.5).

use std::fmt;
use std::path::Path;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// What kind of thing a package is, which decides how — or whether — it is executed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Rust,
    Python,
    Lua,
    /// Pure data: display configuration only, no code, nothing to sandbox.
    Profile,
    /// Native, unsandboxed code loaded into the core process. See §4.5.
    Mixin,
}

impl Kind {
    pub fn is_app(self) -> bool {
        matches!(self, Self::Rust | Self::Python | Self::Lua)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::Lua => "lua",
            Self::Profile => "profile",
            Self::Mixin => "mixin",
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PackageSection {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_version")]
    pub version: String,
    #[serde(default)]
    pub authors: Vec<String>,
    #[serde(default)]
    pub description: String,
    pub kind: Kind,
    #[serde(default)]
    pub entry: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    /// The essential default packages set this; `rpkg remove` refuses to touch them.
    #[serde(default)]
    pub core: bool,
}

fn default_version() -> String {
    "0.0.0".to_owned()
}

/// Everything a package is allowed to do beyond its own sandbox. All default to `false`:
/// a package that says nothing gets nothing.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Permissions {
    /// May read and write `user/data/shared/` via the `shared/` path prefix.
    pub shared_fs: bool,
    /// May write the shared memory namespace (reading is always allowed).
    pub shared_mem_write: bool,
    /// Receives input even when its window is not focused.
    pub global_input: bool,
    /// May enumerate, move, resize, raise and close *other* packages' windows.
    ///
    /// Not in plans.md §4.2. It has to exist: §3.1 puts window drag/resize/focus policy
    /// in the `desktop-interface` package rather than the core, and there is no way to
    /// implement a shell without it. Treated as highly privileged — `rpkg` prompts for
    /// it exactly like `shared_fs`.
    pub window_manager: bool,
    /// Keeps ticking while unfocused or hidden. Without it an app only ticks when it is
    /// the focused window, which is what keeps idle apps free.
    pub background_tick: bool,
    /// May paint directly onto the composited screen, outside any window.
    ///
    /// Not in plans.md §4.2. Needed by anything that draws outside a window frame: a
    /// wallpaper, an on-screen display, a window manager's drag outline. It cannot read
    /// the screen back, so it leaks nothing; it can however cover the UI, which is why
    /// it is opt-in and shown at install time.
    pub direct_screen: bool,
    /// May read and write *other* packages' settings (plans.md has no settings system;
    /// see `settings.rs`). Exactly one package needs this: the settings app.
    pub settings_write: bool,
    /// May list and stop *other* running apps.
    ///
    /// Not in plans.md. A task manager cannot exist without it. Listing is as revealing
    /// as `ps`; stopping is destructive, and both are covered by the one permission
    /// because a task manager that can only look is not a task manager.
    pub process_manager: bool,
    /// May start, stop and enable background services.
    pub service_manager: bool,
    /// May make network requests.
    ///
    /// The only permission that lets a package reach outside this machine at all. It is
    /// listed last because it is the one to think hardest about before granting.
    pub network: bool,
    /// May restart or shut the system down.
    ///
    /// Separate from `package_manager` because they are different kinds of dangerous: one
    /// installs software, the other discards unsaved work in every running app.
    pub power: bool,
    /// May hand a path to the *host* operating system to open.
    ///
    /// The only permission that acts outside RetrOS's own world at all. It is narrow by
    /// construction -- see `api_host_open`, which resolves the path through the sandbox
    /// first and refuses anything it does not own -- but it is still the one to think
    /// hardest about, since what happens next is the host's business, not ours.
    pub host_open: bool,
    /// May invoke `rpkg`, the package manager (plans.md §4.3).
    ///
    /// Not in plans.md §4.2, but §4.3 requires the `console` package to be able to run
    /// `rpkg` from inside RetrOS, and a sandboxed app cannot spawn processes. This is
    /// the most privileged permission there is: it can install software.
    pub package_manager: bool,
}

impl Permissions {
    /// The ones `rpkg` must warn about at install time (§6.4).
    pub fn sensitive(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.shared_fs {
            out.push("shared_fs");
        }
        if self.shared_mem_write {
            out.push("shared_mem_write");
        }
        if self.global_input {
            out.push("global_input");
        }
        if self.window_manager {
            out.push("window_manager");
        }
        if self.direct_screen {
            out.push("direct_screen");
        }
        if self.settings_write {
            out.push("settings_write");
        }
        if self.process_manager {
            out.push("process_manager");
        }
        if self.service_manager {
            out.push("service_manager");
        }
        if self.network {
            out.push("network");
        }
        if self.power {
            out.push("power");
        }
        if self.host_open {
            out.push("host_open");
        }
        if self.package_manager {
            out.push("package_manager");
        }
        out
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSection {
    pub default_width: u32,
    pub default_height: u32,
    pub resizable: bool,
    /// Title bar and border. The shell turns this off for its full-screen surface.
    pub decorated: bool,
    /// Start hidden; used by background helpers that have no UI of their own.
    pub visible: bool,
    /// Cover the whole screen and track resolution changes. Shell-style packages use it.
    pub fullscreen: bool,
    /// Float above every ordinary window. Combined with `fullscreen` and a transparent
    /// background this is how the desktop shell paints a taskbar over everything else.
    pub always_on_top: bool,
    /// Sink below every ordinary window. The wallpaper package uses it, which is why it
    /// needs no window-manager permission to stay out of the way.
    pub always_on_bottom: bool,
    pub minimizable: bool,
    pub maximizable: bool,
}

impl Default for WindowSection {
    fn default() -> Self {
        Self {
            default_width: 240,
            default_height: 160,
            resizable: true,
            decorated: true,
            visible: true,
            fullscreen: false,
            always_on_top: false,
            always_on_bottom: false,
            minimizable: true,
            maximizable: true,
        }
    }
}

/// The `[display]` table of a `kind = "profile"` package (§4.4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DisplaySection {
    pub width: u32,
    pub height: u32,
    #[serde(default = "default_scale_mode")]
    pub scale_mode: String,
    #[serde(default = "default_palette")]
    pub palette: String,
    #[serde(default = "default_overlay")]
    pub overlay: String,
    #[serde(default)]
    pub overlay_intensity: f32,
    #[serde(default)]
    pub font: Option<String>,
    /// Scale only by whole numbers so pixels stay square. On by default, which is what
    /// a fixed low resolution almost always wants.
    #[serde(default = "default_true")]
    pub integer_scale: bool,
}

fn default_scale_mode() -> String {
    "nearest".to_owned()
}

fn default_palette() -> String {
    "true-color".to_owned()
}

fn default_overlay() -> String {
    "none".to_owned()
}

fn default_true() -> bool {
    true
}

/// The `[mixin]` table of a `kind = "mixin"` package (§4.5).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MixinSection {
    pub hooks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub package: PackageSection,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub window: WindowSection,
    #[serde(default)]
    pub display: Option<DisplaySection>,
    #[serde(default)]
    pub mixin: Option<MixinSection>,
    /// The page this package contributes to the settings app. Empty means it has none.
    #[serde(default)]
    pub settings: crate::settings::SettingsSection,
    /// Present when this package is a background service (see `service.rs`).
    #[serde(default)]
    pub service: Option<crate::service::ServiceSection>,
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Self> {
        let manifest: Manifest = toml::from_str(text).context("invalid package.toml")?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load(path: &Path) -> Result<Self> {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("reading {}", path.display()))?;
        Self::parse(&text).with_context(|| format!("in {}", path.display()))
    }

    pub fn id(&self) -> &str {
        &self.package.id
    }

    pub fn kind(&self) -> Kind {
        self.package.kind
    }

    /// Display name, falling back to the id so the UI always has something to show.
    pub fn display_name(&self) -> &str {
        self.package.name.as_deref().unwrap_or(&self.package.id)
    }

    fn validate(&self) -> Result<()> {
        let id = &self.package.id;
        if id.is_empty() {
            bail!("package.id must not be empty");
        }
        if !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            || id.starts_with('-')
            || id.ends_with('-')
        {
            bail!("package.id {id:?} must be kebab-case: lowercase letters, digits and dashes");
        }

        match self.package.kind {
            Kind::Rust | Kind::Python | Kind::Lua | Kind::Mixin => {
                if self.package.entry.as_deref().unwrap_or("").is_empty() {
                    bail!("package.entry is required for kind = {:?}", self.package.kind.as_str());
                }
                // An entry path is joined onto the package root, so it must not climb out.
                let entry = self.package.entry.as_deref().unwrap();
                if Path::new(entry).is_absolute() || entry.split(['/', '\\']).any(|p| p == "..") {
                    bail!("package.entry {entry:?} must be a relative path inside the package");
                }
            }
            Kind::Profile => {
                if self.display.is_none() {
                    bail!("kind = \"profile\" requires a [display] section");
                }
            }
        }

        if self.package.kind == Kind::Profile {
            let d = self.display.as_ref().unwrap();
            if d.width == 0 || d.height == 0 {
                bail!("[display] width and height must be non-zero");
            }
            if crate::display::ScaleMode::parse(&d.scale_mode).is_none() {
                bail!("unknown [display] scale_mode {:?} (expected nearest or smooth)", d.scale_mode);
            }
            if crate::display::Palette::by_name(&d.palette).is_none() {
                bail!(
                    "unknown [display] palette {:?}; known palettes: {}",
                    d.palette,
                    crate::display::Palette::names().join(", ")
                );
            }
            if crate::display::Overlay::parse(&d.overlay).is_none() {
                bail!(
                    "unknown [display] overlay {:?}; known overlays: {}",
                    d.overlay,
                    crate::display::Overlay::names().join(", ")
                );
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUA_APP: &str = r#"
        [package]
        id = "text-editor"
        name = "Text Editor"
        version = "0.1.0"
        kind = "lua"
        entry = "src/main.lua"
    "#;

    #[test]
    fn a_minimal_app_manifest_parses_with_sane_defaults() {
        let m = Manifest::parse(LUA_APP).unwrap();
        assert_eq!(m.id(), "text-editor");
        assert_eq!(m.display_name(), "Text Editor");
        assert_eq!(m.kind(), Kind::Lua);
        assert!(!m.package.core);
        assert!(!m.permissions.shared_fs);
        assert_eq!(m.window.default_width, 240);
        assert!(m.window.resizable);
    }

    #[test]
    fn name_falls_back_to_the_id() {
        let m = Manifest::parse(
            r#"[package]
               id = "console"
               kind = "lua"
               entry = "src/main.lua""#,
        )
        .unwrap();
        assert_eq!(m.display_name(), "console");
    }

    #[test]
    fn ids_must_be_kebab_case() {
        for bad in ["Text_Editor", "TextEditor", "text editor", "-leading", "trailing-", ""] {
            let toml = format!(
                r#"[package]
                   id = "{bad}"
                   kind = "lua"
                   entry = "src/main.lua""#
            );
            assert!(Manifest::parse(&toml).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn apps_must_declare_an_entry_point() {
        let toml = r#"[package]
                      id = "broken"
                      kind = "lua""#;
        assert!(Manifest::parse(toml).is_err());
    }

    #[test]
    fn entry_paths_may_not_escape_the_package() {
        for bad in ["../../etc/passwd", "/etc/passwd", "src/../../x.lua"] {
            let toml = format!(
                r#"[package]
                   id = "escapee"
                   kind = "lua"
                   entry = "{bad}""#
            );
            assert!(Manifest::parse(&toml).is_err(), "{bad:?} should be rejected");
        }
    }

    #[test]
    fn permissions_are_opt_in() {
        let toml = r#"[package]
                      id = "shell"
                      kind = "lua"
                      entry = "src/main.lua"

                      [permissions]
                      global_input = true
                      window_manager = true"#;
        let m = Manifest::parse(toml).unwrap();
        assert!(m.permissions.global_input);
        assert!(m.permissions.window_manager);
        assert!(!m.permissions.shared_fs);
        assert_eq!(m.permissions.sensitive(), vec!["global_input", "window_manager"]);
    }

    #[test]
    fn a_profile_needs_a_display_section() {
        let toml = r#"[package]
                      id = "profile-broken"
                      kind = "profile""#;
        assert!(Manifest::parse(toml).is_err());
    }

    #[test]
    fn a_valid_profile_parses() {
        let toml = r#"[package]
                      id = "profile-retro-crt"
                      kind = "profile"
                      core = true

                      [display]
                      width = 384
                      height = 216
                      scale_mode = "nearest"
                      palette = "ega-16"
                      overlay = "scanlines"
                      overlay_intensity = 0.25"#;
        let m = Manifest::parse(toml).unwrap();
        let d = m.display.unwrap();
        assert_eq!((d.width, d.height), (384, 216));
        assert_eq!(d.overlay_intensity, 0.25);
        assert!(d.integer_scale, "integer scaling should default on");
    }

    #[test]
    fn profiles_with_unknown_palettes_or_overlays_are_rejected() {
        let base = r#"[package]
                      id = "profile-x"
                      kind = "profile"

                      [display]
                      width = 320
                      height = 200
                      "#;
        assert!(Manifest::parse(&format!("{base}palette = \"nonsense\"")).is_err());
        assert!(Manifest::parse(&format!("{base}overlay = \"nonsense\"")).is_err());
        assert!(Manifest::parse(&format!("{base}scale_mode = \"nonsense\"")).is_err());
        assert!(Manifest::parse(&format!("{base}palette = \"ega-16\"")).is_ok());
    }

    #[test]
    fn a_mixin_manifest_carries_its_hook_list() {
        let toml = r#"[package]
                      id = "crt-curvature-mixin"
                      kind = "mixin"
                      entry = "build/libcrt_curvature.so"

                      [mixin]
                      hooks = ["post_process_frame"]"#;
        let m = Manifest::parse(toml).unwrap();
        assert_eq!(m.kind(), Kind::Mixin);
        assert_eq!(m.mixin.unwrap().hooks, vec!["post_process_frame"]);
    }

    #[test]
    fn unknown_kinds_are_rejected() {
        let toml = r#"[package]
                      id = "weird"
                      kind = "javascript"
                      entry = "main.js""#;
        assert!(Manifest::parse(toml).is_err());
    }
}
