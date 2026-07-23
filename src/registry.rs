//! Package discovery (plans.md §3.7).
//!
//! Every package lives in `user/packages/<id>/` and is loaded by exactly the same rules,
//! whether it is one of the defaults fetched on first boot or something the user installed
//! later. There is no separate "bundled" directory and no special-casing: a package is a
//! package. Ids are unique — the first directory to claim an id wins and any later
//! duplicate is reported and ignored, so two repositories can never both answer to `clock`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::manifest::{Kind, Manifest};

#[derive(Debug, Clone)]
pub struct Package {
    pub manifest: Manifest,
    pub root: PathBuf,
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

    /// Scan a single directory — normally `user/packages/` — for installed packages.
    pub fn scan(dir: &Path) -> Self {
        let mut registry = Self::new();
        registry.scan_dir(dir, false);
        registry
    }

    /// Scan the installed packages in `user_dir`, then let a local development directory
    /// override them. A package in `dev_dir` shadows an installed one with the same id, so
    /// you can iterate on a package in-tree without uninstalling the released copy; the
    /// dev directory is gitignored and never shipped.
    pub fn scan_dirs(user_dir: &Path, dev_dir: &Path) -> Self {
        let mut registry = Self::new();
        registry.scan_dir(user_dir, false);
        registry.scan_dir(dev_dir, true);
        registry
    }

    /// Scan `dir`. When `shadow` is set, a package whose id is already known replaces the
    /// earlier one (the dev-override case); otherwise a duplicate id is a mistake and is
    /// reported and skipped.
    pub fn scan_dir(&mut self, dir: &Path, shadow: bool) {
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
                    // Ids are unique within a directory. A collision is either a genuine
                    // duplicate (skip it and say so) or a deliberate dev override (replace
                    // the installed copy silently).
                    if self.packages.contains_key(&id) && !shadow {
                        self.problems.push(format!(
                            "{}: another package already claims the id {id:?}; ignoring the duplicate",
                            root.display()
                        ));
                        continue;
                    }
                    self.packages.insert(id, Package { manifest, root });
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

        fn package(&self, id: &str, extra: &str) -> PathBuf {
            let root = self.0.join(id);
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
    fn scanning_finds_every_package_in_the_directory() {
        let t = TempDir::new("both");
        t.package("console", "");
        t.package("my-app", "");
        let r = Registry::scan(&t.0);
        assert_eq!(r.len(), 2);
        assert!(r.contains("console"));
        assert!(r.contains("my-app"));
    }

    #[test]
    fn a_dev_package_shadows_the_installed_one_with_the_same_id() {
        let t = TempDir::new("devshadow");
        let user = t.0.join("user");
        let dev = t.0.join("dev");
        std::fs::create_dir_all(&user).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        // Same id "clock" in both; the dev copy carries a distinct version so we can tell
        // which one won.
        for (base, version) in [(&user, "1.0.0"), (&dev, "9.9.9")] {
            let root = base.join("clock");
            std::fs::create_dir_all(&root).unwrap();
            std::fs::write(
                root.join("package.toml"),
                format!("[package]\nid = \"clock\"\nkind = \"lua\"\nentry = \"m.lua\"\nversion = \"{version}\"\n"),
            )
            .unwrap();
        }
        let r = Registry::scan_dirs(&user, &dev);
        assert_eq!(r.len(), 1);
        assert_eq!(r.get("clock").unwrap().manifest.package.version, "9.9.9");
        // A silent override, not a duplicate warning.
        assert!(r.problems().is_empty());
    }

    #[test]
    fn directories_without_a_manifest_are_skipped_with_a_warning() {
        let t = TempDir::new("nomanifest");
        std::fs::create_dir_all(t.0.join("not-a-package")).unwrap();
        t.package("real", "");
        let r = Registry::scan(&t.0);
        assert_eq!(r.len(), 1);
        assert!(r.problems().iter().any(|p| p.contains("no package.toml")));
    }

    #[test]
    fn a_broken_manifest_does_not_stop_the_rest_from_loading() {
        let t = TempDir::new("broken");
        let bad = t.0.join("bad");
        std::fs::create_dir_all(&bad).unwrap();
        std::fs::write(bad.join("package.toml"), "not valid toml {{{").unwrap();
        t.package("good", "");
        let r = Registry::scan(&t.0);
        assert_eq!(r.len(), 1);
        assert!(r.contains("good"));
        assert_eq!(r.problems().len(), 1);
    }

    #[test]
    fn a_mismatched_id_and_directory_name_is_rejected() {
        let t = TempDir::new("mismatch");
        let root = t.0.join("on-disk-name");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("package.toml"),
            "[package]\nid = \"different-id\"\nkind = \"lua\"\nentry = \"m.lua\"\n",
        )
        .unwrap();
        let r = Registry::scan(&t.0);
        assert!(r.is_empty());
        assert!(r.problems()[0].contains("does not match its directory name"));
    }

    #[test]
    fn missing_directories_are_not_an_error() {
        let t = TempDir::new("missing");
        let r = Registry::scan(&t.0.join("nope"));
        assert!(r.is_empty());
        assert!(r.problems().is_empty());
    }

    #[test]
    fn only_app_kinds_are_launchable() {
        let t = TempDir::new("kinds");
        t.package("an-app", "");
        let profile = t.0.join("profile-x");
        std::fs::create_dir_all(&profile).unwrap();
        std::fs::write(
            profile.join("package.toml"),
            "[package]\nid = \"profile-x\"\nkind = \"profile\"\n\n[display]\nwidth = 320\nheight = 200\n",
        )
        .unwrap();

        let r = Registry::scan(&t.0);
        assert_eq!(r.len(), 2);
        assert_eq!(r.app_ids(), vec!["an-app"]);
        assert_eq!(r.by_kind(Kind::Profile).count(), 1);
    }
}
