//! Package discovery (plans.md §3.7).
//!
//! Two directories are scanned in order: bundled `packages/` first, then
//! `user/packages/`. A user package with the same id as a bundled one **wins**, which is
//! how someone replaces a default — installing an alternative shell shadows the stock one
//! without touching anything tracked in git.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::manifest::{Kind, Manifest};

/// Where a package was found. Also drives the `[core]`/`[user]` markers in `rospm list`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// Shipped in `packages/`, tracked in git.
    Bundled,
    /// Installed into `user/packages/` at runtime.
    User,
}

#[derive(Debug, Clone)]
pub struct Package {
    pub manifest: Manifest,
    pub root: PathBuf,
    pub source: Source,
}

impl Package {
    pub fn id(&self) -> &str {
        self.manifest.id()
    }

    pub fn kind(&self) -> Kind {
        self.manifest.kind()
    }

    /// Absolute path to the package's entry point, if it declares one.
    pub fn entry_path(&self) -> Option<PathBuf> {
        self.manifest.package.entry.as_ref().map(|e| self.root.join(e))
    }

    pub fn icon_path(&self) -> Option<PathBuf> {
        self.manifest.package.icon.as_ref().map(|i| self.root.join(i))
    }

    pub fn is_core(&self) -> bool {
        self.manifest.package.core
    }
}

#[derive(Debug, Default)]
pub struct Registry {
    /// Sorted by id so listings are stable across runs and platforms.
    packages: BTreeMap<String, Package>,
    /// Directories that looked like packages but could not be loaded.
    problems: Vec<String>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Scan `bundled_dir` then `user_dir`; later scans shadow earlier ones by id.
    pub fn scan(bundled_dir: &Path, user_dir: &Path) -> Self {
        let mut registry = Self::new();
        registry.scan_dir(bundled_dir, Source::Bundled);
        registry.scan_dir(user_dir, Source::User);
        registry
    }

    pub fn scan_dir(&mut self, dir: &Path, source: Source) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            // A missing directory is normal: `user/packages/` may not exist yet.
            return;
        };

        for entry in entries.flatten() {
            let root = entry.path();
            if !root.is_dir() {
                continue;
            }
            let manifest_path = root.join("package.toml");
            if !manifest_path.exists() {
                // §3.7: anything without a manifest is ignored with a warning.
                self.problems.push(format!("{}: no package.toml, ignoring", root.display()));
                continue;
            }

            match Manifest::load(&manifest_path) {
                Ok(manifest) => {
                    let dir_name = root.file_name().map(|n| n.to_string_lossy().into_owned());
                    if dir_name.as_deref() != Some(manifest.id()) {
                        self.problems.push(format!(
                            "{}: package.id {:?} does not match its directory name; ignoring",
                            root.display(),
                            manifest.id()
                        ));
                        continue;
                    }
                    let id = manifest.id().to_owned();
                    self.packages.insert(id, Package { manifest, root, source });
                }
                Err(e) => {
                    // A single broken package must never stop the system from booting.
                    self.problems.push(format!("{}: {e:#}", manifest_path.display()));
                }
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<&Package> {
        self.packages.get(id)
    }

    pub fn contains(&self, id: &str) -> bool {
        self.packages.contains_key(id)
    }

    pub fn iter(&self) -> impl Iterator<Item = &Package> {
        self.packages.values()
    }

    pub fn len(&self) -> usize {
        self.packages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packages.is_empty()
    }

    /// Ids of everything that can actually be launched — profiles and mixins cannot.
    pub fn app_ids(&self) -> Vec<String> {
        self.packages
            .values()
            .filter(|p| p.kind().is_app())
            .map(|p| p.id().to_owned())
            .collect()
    }

    pub fn by_kind(&self, kind: Kind) -> impl Iterator<Item = &Package> {
        self.packages.values().filter(move |p| p.kind() == kind)
    }

    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    /// Print whatever went wrong during the scan. Called once at boot.
    pub fn report_problems(&self) {
        for problem in &self.problems {
            eprintln!("retros: {problem}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut p = std::env::temp_dir();
            p.push(format!("retros-registry-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }

        fn package(&self, dir: &str, id: &str, extra: &str) -> PathBuf {
            let root = self.0.join(dir).join(id);
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(
                root.join("package.toml"),
                format!(
                    "[package]\nid = \"{id}\"\nkind = \"lua\"\nentry = \"src/main.lua\"\n{extra}"
                ),
            )
            .unwrap();
            root
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scanning_finds_packages_in_both_directories() {
        let t = TempDir::new("both");
        t.package("packages", "console", "");
        t.package("user", "my-app", "");
        let r = Registry::scan(&t.0.join("packages"), &t.0.join("user"));
        assert_eq!(r.len(), 2);
        assert_eq!(r.get("console").unwrap().source, Source::Bundled);
        assert_eq!(r.get("my-app").unwrap().source, Source::User);
    }

    #[test]
    fn a_user_package_shadows_a_bundled_one_with_the_same_id() {
        let t = TempDir::new("shadow");
        t.package("packages", "desktop-interface", "version = \"1.0.0\"\n");
        t.package("user", "desktop-interface", "version = \"2.0.0\"\n");
        let r = Registry::scan(&t.0.join("packages"), &t.0.join("user"));
        assert_eq!(r.len(), 1);
        let p = r.get("desktop-interface").unwrap();
        assert_eq!(p.source, Source::User);
        assert_eq!(p.manifest.package.version, "2.0.0");
    }

    #[test]
    fn directories_without_a_manifest_are_skipped_with_a_warning() {
        let t = TempDir::new("nomanifest");
        std::fs::create_dir_all(t.0.join("packages/not-a-package")).unwrap();
        t.package("packages", "real", "");
        let r = Registry::scan(&t.0.join("packages"), &t.0.join("user"));
        assert_eq!(r.len(), 1);
        assert!(r.problems().iter().any(|p| p.contains("no package.toml")));
    }

    #[test]
    fn a_broken_manifest_does_not_stop_the_rest_from_loading() {
        let t = TempDir::new("broken");
        let bad = t.0.join("packages/bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("package.toml"), "not valid toml {{{").unwrap();
        t.package("packages", "good", "");
        let r = Registry::scan(&t.0.join("packages"), &t.0.join("user"));
        assert_eq!(r.len(), 1);
        assert!(r.contains("good"));
        assert_eq!(r.problems().len(), 1);
    }

    #[test]
    fn a_mismatched_id_and_directory_name_is_rejected() {
        let t = TempDir::new("mismatch");
        let root = t.0.join("packages/on-disk-name");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("package.toml"),
            "[package]\nid = \"different-id\"\nkind = \"lua\"\nentry = \"m.lua\"\n",
        )
        .unwrap();
        let r = Registry::scan(&t.0.join("packages"), &t.0.join("user"));
        assert!(r.is_empty());
        assert!(r.problems()[0].contains("does not match its directory name"));
    }

    #[test]
    fn missing_directories_are_not_an_error() {
        let t = TempDir::new("missing");
        let r = Registry::scan(&t.0.join("nope"), &t.0.join("also-nope"));
        assert!(r.is_empty());
        assert!(r.problems().is_empty());
    }

    #[test]
    fn only_app_kinds_are_launchable() {
        let t = TempDir::new("kinds");
        t.package("packages", "an-app", "");
        let profile = t.0.join("packages/profile-x");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("package.toml"),
            "[package]\nid = \"profile-x\"\nkind = \"profile\"\n\n[display]\nwidth = 320\nheight = 200\n",
        )
        .unwrap();

        let r = Registry::scan(&t.0.join("packages"), &t.0.join("user"));
        assert_eq!(r.len(), 2);
        assert_eq!(r.app_ids(), vec!["an-app"]);
        assert_eq!(r.by_kind(Kind::Profile).count(), 1);
    }
}
