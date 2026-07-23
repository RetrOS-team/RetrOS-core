//! First-run scaffolding and path discovery (plans.md §7, §8).
//!
//! `user/` is the only directory RetrOS ever writes to. Deleting it resets the system to
//! a first-run state, and creating it is the entirety of "installation" — there is no
//! install script and no separate init step.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::{write_toml, SystemConfig, ThemeConfig};

/// Every directory the engine cares about, resolved once at startup.
#[derive(Debug, Clone)]
pub struct Paths {
    /// The install root: the directory holding `packages/`, `configs/` and `ui/`.
    pub root: PathBuf,
    pub packages: PathBuf,
    pub ui: PathBuf,
    pub configs_default: PathBuf,
    pub user: PathBuf,
    pub user_config: PathBuf,
    pub user_data: PathBuf,
    pub user_packages: PathBuf,
    /// Gitignored `dev-packages/` at the repo root: packages under active development that
    /// shadow their installed copies. Empty (or absent) for a normal install.
    pub dev_packages: PathBuf,
}

impl Paths {
    pub fn from_root(root: PathBuf) -> Self {
        let user = root.join("user");
        Self {
            packages: root.join("packages"),
            ui: root.join("ui"),
            configs_default: root.join("configs").join("default"),
            user_config: user.join("config"),
            user_data: user.join("data"),
            user_packages: user.join("packages"),
            dev_packages: root.join("dev-packages"),
            user,
            root,
        }
    }

    /// Where user-authored `.desktop` menu entries live.
    pub fn user_applications(&self) -> PathBuf {
        self.user.join("applications")
    }

    pub fn system_toml(&self) -> PathBuf {
        self.user_config.join("system.toml")
    }

    pub fn theme_toml(&self) -> PathBuf {
        self.user_config.join("theme.toml")
    }

    pub fn shared_data(&self) -> PathBuf {
        self.user_data.join("shared")
    }
}

/// Find the install root.
///
/// Checked in order: the `RETROS_ROOT` override, the current directory and its ancestors,
/// then the executable's directory and its ancestors — which is what makes
/// `target/debug/retros` work as well as `cargo run`.
pub fn locate_root() -> PathBuf {
    if let Ok(explicit) = std::env::var("RETROS_ROOT") {
        let path = PathBuf::from(explicit);
        if path.is_dir() {
            return path;
        }
        eprintln!("retros: RETROS_ROOT is set but not a directory; ignoring it");
    }

    let candidates = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    for start in candidates.into_iter().flatten() {
        let mut dir = start.as_path();
        loop {
            if looks_like_root(dir) {
                return dir.to_path_buf();
            }
            match dir.parent() {
                Some(parent) => dir = parent,
                None => break,
            }
        }
    }

    // Last resort: run against the current directory and let boot scaffolding create
    // what it can. Better than refusing to start.
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

fn looks_like_root(dir: &Path) -> bool {
    // No `packages/` ships any more, so the install is recognised by the two directories
    // that are always present: the default configs and the shared UI assets.
    dir.join("configs").is_dir() && dir.join("ui").is_dir()
}

/// Fetch the default packages on first run by shelling out to `rpkg sync`.
///
/// The engine cannot install packages itself — that is `rpkg`'s job, and keeping all of
/// the git/network handling in one binary means there is exactly one thing to trust with
/// it. `rpkg` is expected to sit next to the `retros` executable, the same place
/// [`crate::api::Kernel::api_rpkg`] looks for it. A missing binary or a failed fetch is a
/// warning, never fatal: the system still boots, just empty.
pub fn fetch_default_packages(paths: &Paths) {
    let binary = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(rpkg_binary_name())))
        .filter(|p| p.exists());

    let Some(binary) = binary else {
        eprintln!("retros: rpkg was not found next to retros; skipping the first-run package fetch");
        eprintln!("retros: install rpkg and run `rpkg sync` to get the default packages");
        return;
    };

    println!("retros: first run, fetching the default packages with rpkg...");
    let status = std::process::Command::new(binary)
        .arg("sync")
        .arg("--yes")
        .arg("--root")
        .arg(&paths.root)
        .status();
    match status {
        Ok(s) if s.success() => {}
        Ok(_) => eprintln!("retros: `rpkg sync` failed; the system will come up without packages"),
        Err(e) => eprintln!("retros: could not run rpkg: {e}"),
    }
}

const fn rpkg_binary_name() -> &'static str {
    if cfg!(windows) { "rpkg.exe" } else { "rpkg" }
}

/// Result of the first-run check, so the caller can log something useful.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bootstrap {
    /// `user/` already existed; nothing was changed.
    AlreadyPresent,
    /// `user/` was created and seeded from `configs/default/`.
    Created,
}

/// Create `user/` if it is missing and seed it from `configs/default/`.
///
/// Deliberately never overwrites an existing file: once a config is in `user/config/` it
/// belongs to the user, and a core update must leave it alone (§7 step 2).
pub fn bootstrap(paths: &Paths) -> Result<Bootstrap> {
    let first_run = !paths.user.exists();

    for dir in [
        &paths.user,
        &paths.user_config,
        &paths.user_data,
        &paths.user_packages,
        &paths.shared_data(),
        &paths.user_applications(),
    ] {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("creating {}", dir.display()))?;
    }

    // A home directory with nowhere to put anything is not a usable filesystem. These
    // are created empty and never recreated once the user deletes one.
    if first_run {
        for folder in ["Documents", "Pictures", "Downloads", "Desktop"] {
            std::fs::create_dir_all(paths.shared_data().join(folder))
                .with_context(|| format!("creating the {folder} folder"))?;
        }
    }

    copy_defaults(&paths.configs_default, &paths.user_config)?;
    // Themes are a directory rather than one file, so that switching between them is a
    // one-word edit instead of an overwrite the user cannot undo.
    copy_defaults(
        &paths.configs_default.join("themes"),
        &paths.user_config.join("themes"),
    )?;

    // If `configs/default/` was missing or incomplete — a fresh clone without the config
    // files, say — write the built-in defaults so the user always has something to edit.
    let system_toml = paths.system_toml();
    if !system_toml.exists() {
        write_toml(&system_toml, &SystemConfig::default())?;
    }
    // Only needed when the install shipped no themes at all: a bare theme.toml next to a
    // populated themes/ directory is just a second place to look for the same thing.
    let theme_toml = paths.theme_toml();
    let themes_dir = paths.user_config.join("themes");
    let has_themes = std::fs::read_dir(&themes_dir).is_ok_and(|mut d| d.next().is_some());
    if !theme_toml.exists() && !has_themes {
        write_toml(&theme_toml, &ThemeConfig::default())?;
    }

    Ok(if first_run { Bootstrap::Created } else { Bootstrap::AlreadyPresent })
}

/// Copy every file from `configs/default/` that does not already exist in `user/config/`.
fn copy_defaults(from: &Path, to: &Path) -> Result<()> {
    let Ok(entries) = std::fs::read_dir(from) else {
        return Ok(());
    };
    std::fs::create_dir_all(to).with_context(|| format!("creating {}", to.display()))?;
    for entry in entries.flatten() {
        let src = entry.path();
        if !src.is_file() {
            continue;
        }
        let dst = to.join(entry.file_name());
        if dst.exists() {
            continue;
        }
        std::fs::copy(&src, &dst)
            .with_context(|| format!("copying {} to {}", src.display(), dst.display()))?;
    }
    Ok(())
}

/// Create `user/data/<id>/` for a package that is about to run.
pub fn ensure_app_data_dir(paths: &Paths, package_id: &str) -> Result<PathBuf> {
    let dir = paths.user_data.join(package_id);
    std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut p = std::env::temp_dir();
            p.push(format!("retros-boot-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn install_root(tag: &str) -> (TempDir, Paths) {
        let t = TempDir::new(tag);
        std::fs::create_dir_all(t.0.join("packages")).unwrap();
        std::fs::create_dir_all(t.0.join("configs/default")).unwrap();
        let paths = Paths::from_root(t.0.clone());
        (t, paths)
    }

    #[test]
    fn first_run_creates_the_whole_user_tree() {
        let (_t, paths) = install_root("first");
        assert_eq!(bootstrap(&paths).unwrap(), Bootstrap::Created);
        assert!(paths.user_config.is_dir());
        assert!(paths.user_data.is_dir());
        assert!(paths.user_packages.is_dir());
        assert!(paths.shared_data().is_dir());
        assert!(paths.user_applications().is_dir());
        assert!(paths.shared_data().join("Documents").is_dir());
        assert!(paths.system_toml().is_file());
        // With no themes shipped, the fallback single theme file is written instead.
        assert!(paths.theme_toml().is_file());
    }

    #[test]
    fn defaults_are_copied_from_configs_default() {
        let (t, paths) = install_root("copy");
        std::fs::write(
            t.0.join("configs/default/system.toml"),
            "boot_package = \"console\"\n",
        )
        .unwrap();
        bootstrap(&paths).unwrap();
        let text = std::fs::read_to_string(paths.system_toml()).unwrap();
        assert!(text.contains("console"));
    }

    #[test]
    fn a_second_boot_never_overwrites_user_edits() {
        let (_t, paths) = install_root("idempotent");
        bootstrap(&paths).unwrap();
        std::fs::write(paths.system_toml(), "boot_package = \"my-shell\"\n").unwrap();

        assert_eq!(bootstrap(&paths).unwrap(), Bootstrap::AlreadyPresent);
        let text = std::fs::read_to_string(paths.system_toml()).unwrap();
        assert!(text.contains("my-shell"), "user config was clobbered");
    }

    #[test]
    fn bootstrapping_is_repeatable_after_deleting_user() {
        let (_t, paths) = install_root("reset");
        bootstrap(&paths).unwrap();
        std::fs::remove_dir_all(&paths.user).unwrap();
        assert_eq!(bootstrap(&paths).unwrap(), Bootstrap::Created);
        assert!(paths.system_toml().is_file());
    }

    #[test]
    fn missing_configs_default_still_yields_usable_config() {
        let t = TempDir::new("noconfigs");
        std::fs::create_dir_all(t.0.join("packages")).unwrap();
        let paths = Paths::from_root(t.0.clone());
        bootstrap(&paths).unwrap();
        assert!(paths.system_toml().is_file());
        let cfg = SystemConfig::load_or_default(&paths.system_toml());
        assert_eq!(cfg.boot_package, "desktop-interface");
    }

    #[test]
    fn a_directory_with_configs_and_ui_is_recognised_as_a_root() {
        let (t, _paths) = install_root("detect");
        std::fs::create_dir_all(t.0.join("ui")).unwrap();
        assert!(looks_like_root(&t.0));
        assert!(!looks_like_root(&t.0.join("configs")));
    }
}
