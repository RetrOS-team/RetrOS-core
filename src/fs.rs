//! Sandboxed filesystem access (plans.md §3.5).
//!
//! No app in any language ever sees or supplies an absolute path. Everything is relative
//! to the app's own directory, `user/data/<package-id>/`. A package holding the
//! `shared_fs` permission may additionally reach `user/data/shared/`, addressed by the
//! reserved `shared/` prefix.
//!
//! Two escapes are blocked here, and both are tested below:
//!   * lexical — `..`, absolute paths, Windows prefixes, root components;
//!   * symbolic — a symlink inside the sandbox pointing anywhere outside it. Lexical
//!     checks alone cannot catch this, so every resolved path is also verified against
//!     the canonicalized sandbox root.

use std::fs;
use std::path::{Component, Path, PathBuf};

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum FsError {
    #[error("path escapes the sandbox: {0}")]
    Escape(String),
    #[error("path is empty")]
    Empty,
    #[error("this package lacks the shared_fs permission")]
    SharedDenied,
    #[error("io error: {0}")]
    Io(String),
}

pub type FsResult<T> = Result<T, FsError>;

/// The reserved prefix that addresses the common `user/data/shared/` area.
pub const SHARED_PREFIX: &str = "shared";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Last modification, seconds since the Unix epoch. Zero when the platform will not
    /// say -- a file manager sorting by date should show "unknown", not refuse to list.
    pub modified: u64,
}

/// One app's view of the filesystem.
#[derive(Debug, Clone)]
pub struct Sandbox {
    /// `user/data/<package-id>`
    private_root: PathBuf,
    /// `user/data/shared`
    shared_root: PathBuf,
    shared_allowed: bool,
}

impl Sandbox {
    pub fn new(data_root: &Path, package_id: &str, shared_allowed: bool) -> Self {
        Self {
            private_root: data_root.join(package_id),
            shared_root: data_root.join(SHARED_PREFIX),
            shared_allowed,
        }
    }

    pub fn private_root(&self) -> &Path {
        &self.private_root
    }

    /// Create the app's own directory. Called when the app is loaded so that a first
    /// `fs_write` does not fail on a missing parent.
    pub fn ensure_root(&self) -> FsResult<()> {
        fs::create_dir_all(&self.private_root).map_err(io)
    }

    /// Turn an app-supplied relative path into a real path inside the sandbox.
    pub fn resolve(&self, rel: &str) -> FsResult<PathBuf> {
        let rel = rel.trim();
        if rel.is_empty() {
            return Err(FsError::Empty);
        }

        let path = Path::new(rel);
        let mut components = path.components().peekable();

        // A `shared/` first component switches roots; everything else stays private.
        let mut root = &self.private_root;
        if let Some(Component::Normal(first)) = components.peek() {
            if first.to_string_lossy() == SHARED_PREFIX {
                if !self.shared_allowed {
                    return Err(FsError::SharedDenied);
                }
                root = &self.shared_root;
                components.next();
            }
        }

        let mut resolved = root.clone();
        for component in components {
            match component {
                Component::Normal(part) => resolved.push(part),
                // `.` is harmless noise from path joining.
                Component::CurDir => {}
                // Everything else is an escape attempt, including `..`, `/` and `C:\`.
                _ => return Err(FsError::Escape(rel.to_owned())),
            }
        }

        self.verify_within(root, &resolved, rel)?;
        Ok(resolved)
    }

    /// Guard against symlinks: canonicalize the deepest existing ancestor and require it
    /// to still sit under the canonicalized root.
    fn verify_within(&self, root: &Path, resolved: &Path, original: &str) -> FsResult<()> {
        let Ok(real_root) = root.canonicalize() else {
            // The root does not exist yet, so nothing inside it can be a symlink either.
            return Ok(());
        };

        let mut probe = resolved;
        let real = loop {
            match probe.canonicalize() {
                Ok(p) => break p,
                Err(_) => match probe.parent() {
                    Some(parent) => probe = parent,
                    None => return Ok(()),
                },
            }
        };

        if real.starts_with(&real_root) {
            Ok(())
        } else {
            Err(FsError::Escape(original.to_owned()))
        }
    }

    pub fn read(&self, rel: &str) -> FsResult<Vec<u8>> {
        fs::read(self.resolve(rel)?).map_err(io)
    }

    pub fn write(&self, rel: &str, bytes: &[u8]) -> FsResult<()> {
        let path = self.resolve(rel)?;
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        fs::write(path, bytes).map_err(io)
    }

    pub fn delete(&self, rel: &str) -> FsResult<()> {
        let path = self.resolve(rel)?;
        if path.is_dir() {
            fs::remove_dir_all(path).map_err(io)
        } else {
            fs::remove_file(path).map_err(io)
        }
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.resolve(rel).map(|p| p.exists()).unwrap_or(false)
    }

    /// Create a directory, and every missing parent.
    pub fn mkdir(&self, rel: &str) -> FsResult<()> {
        fs::create_dir_all(self.resolve(rel)?).map_err(io)
    }

    /// Move or rename. Both sides are resolved, so this can never be used to drag a file
    /// out of the sandbox -- or to pull one in.
    pub fn rename(&self, from: &str, to: &str) -> FsResult<()> {
        let (from, to) = (self.resolve(from)?, self.resolve(to)?);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        fs::rename(from, to).map_err(io)
    }

    /// Copy a file, or a directory and everything under it.
    pub fn copy(&self, from: &str, to: &str) -> FsResult<()> {
        let (from, to) = (self.resolve(from)?, self.resolve(to)?);
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent).map_err(io)?;
        }
        copy_tree(&from, &to)
    }

    /// Metadata for one entry, or `None` when it does not exist.
    ///
    /// `name` is the final component, so a file manager can display the result of a
    /// `stat` without re-parsing the path it passed in.
    pub fn stat(&self, rel: &str) -> FsResult<Option<Entry>> {
        let path = self.resolve(rel)?;
        let Ok(meta) = fs::metadata(&path) else {
            return Ok(None);
        };
        Ok(Some(Entry {
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            is_dir: meta.is_dir(),
            size: meta.len(),
            modified: modified_secs(&meta),
        }))
    }

    /// List a directory. Entries are sorted directories-first then by name, so every app
    /// and every language sees the same order.
    pub fn list(&self, rel: &str) -> FsResult<Vec<Entry>> {
        // Listing the sandbox root itself is spelled "" or "." by apps.
        let dir = if rel.trim().is_empty() || rel.trim() == "." {
            self.private_root.clone()
        } else {
            self.resolve(rel)?
        };

        let mut entries = Vec::new();
        for item in fs::read_dir(&dir).map_err(io)? {
            let item = item.map_err(io)?;
            let meta = item.metadata().map_err(io)?;
            entries.push(Entry {
                name: item.file_name().to_string_lossy().into_owned(),
                is_dir: meta.is_dir(),
                size: meta.len(),
                modified: modified_secs(&meta),
            });
        }
        entries.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| a.name.cmp(&b.name)));
        Ok(entries)
    }
}

fn io(e: std::io::Error) -> FsError {
    FsError::Io(e.to_string())
}

fn modified_secs(meta: &fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Recursive copy. `fs::copy` handles files; directories need walking, and there is no
/// standard-library helper for it.
fn copy_tree(from: &Path, to: &Path) -> FsResult<()> {
    let meta = fs::metadata(from).map_err(io)?;
    if !meta.is_dir() {
        fs::copy(from, to).map_err(io)?;
        return Ok(());
    }
    fs::create_dir_all(to).map_err(io)?;
    for item in fs::read_dir(from).map_err(io)? {
        let item = item.map_err(io)?;
        copy_tree(&item.path(), &to.join(item.file_name()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            let mut p = std::env::temp_dir();
            p.push(format!(
                "retros-fs-test-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            let _ = fs::remove_dir_all(&p);
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn sandbox(tag: &str, shared: bool) -> (TempDir, Sandbox) {
        let tmp = TempDir::new(tag);
        let data_root = tmp.0.join("data");
        fs::create_dir_all(data_root.join("demo")).unwrap();
        fs::create_dir_all(data_root.join("shared")).unwrap();
        let sb = Sandbox::new(&data_root, "demo", shared);
        (tmp, sb)
    }

    #[test]
    fn plain_relative_paths_resolve_inside_the_private_root() {
        let (_t, sb) = sandbox("plain", false);
        let p = sb.resolve("notes/today.txt").unwrap();
        assert!(p.starts_with(sb.private_root()));
        assert!(p.ends_with("demo/notes/today.txt"));
    }

    #[test]
    fn parent_traversal_is_rejected() {
        let (_t, sb) = sandbox("traversal", true);
        for evil in [
            "../secrets",
            "..",
            "a/../../b",
            "./../../etc/passwd",
            "shared/../../demo/x",
            "a/b/../../../..",
        ] {
            assert_eq!(
                sb.resolve(evil),
                Err(FsError::Escape(evil.to_owned())),
                "{evil} must be rejected"
            );
        }
    }

    #[test]
    fn absolute_paths_are_rejected() {
        let (_t, sb) = sandbox("absolute", false);
        for evil in ["/etc/passwd", "/", "//tmp/x"] {
            assert!(matches!(sb.resolve(evil), Err(FsError::Escape(_))), "{evil}");
        }
    }

    #[test]
    fn empty_paths_are_rejected() {
        let (_t, sb) = sandbox("empty", false);
        assert_eq!(sb.resolve(""), Err(FsError::Empty));
        assert_eq!(sb.resolve("   "), Err(FsError::Empty));
    }

    #[test]
    fn shared_access_requires_the_permission() {
        let (_t, denied) = sandbox("shared-denied", false);
        assert_eq!(denied.resolve("shared/doc.txt"), Err(FsError::SharedDenied));

        let (_t2, allowed) = sandbox("shared-ok", true);
        let p = allowed.resolve("shared/doc.txt").unwrap();
        assert!(p.ends_with("data/shared/doc.txt"));
    }

    #[test]
    fn a_file_merely_named_shared_stays_private() {
        let (_t, sb) = sandbox("shared-name", true);
        // Only a leading component switches roots.
        let p = sb.resolve("notes/shared/x.txt").unwrap();
        assert!(p.starts_with(sb.private_root()));
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_pointing_outside_the_sandbox_are_rejected() {
        let (tmp, sb) = sandbox("symlink", false);
        let outside = tmp.0.join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.txt"), b"top secret").unwrap();

        // A lexically-innocent path that leaves the sandbox through a symlink.
        std::os::unix::fs::symlink(&outside, sb.private_root().join("escape")).unwrap();

        assert!(
            matches!(sb.resolve("escape/secret.txt"), Err(FsError::Escape(_))),
            "symlink escape must be caught"
        );
        assert!(sb.read("escape/secret.txt").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_staying_inside_the_sandbox_are_allowed() {
        let (_t, sb) = sandbox("symlink-ok", false);
        fs::create_dir_all(sb.private_root().join("real")).unwrap();
        fs::write(sb.private_root().join("real/data.txt"), b"fine").unwrap();
        std::os::unix::fs::symlink(
            sb.private_root().join("real"),
            sb.private_root().join("link"),
        )
        .unwrap();
        assert_eq!(sb.read("link/data.txt").unwrap(), b"fine");
    }

    #[test]
    fn write_read_delete_round_trip() {
        let (_t, sb) = sandbox("roundtrip", false);
        sb.write("deep/nested/file.txt", b"hello").unwrap();
        assert!(sb.exists("deep/nested/file.txt"));
        assert_eq!(sb.read("deep/nested/file.txt").unwrap(), b"hello");
        sb.delete("deep/nested/file.txt").unwrap();
        assert!(!sb.exists("deep/nested/file.txt"));
    }

    #[test]
    fn exists_is_false_for_escaping_paths_rather_than_erroring() {
        let (_t, sb) = sandbox("exists", false);
        assert!(!sb.exists("../../etc/passwd"));
    }

    #[test]
    fn listing_sorts_directories_first_then_by_name() {
        let (_t, sb) = sandbox("list", false);
        sb.write("b.txt", b"..").unwrap();
        sb.write("a.txt", b".").unwrap();
        sb.write("zdir/inner.txt", b"...").unwrap();

        let entries = sb.list("").unwrap();
        assert_eq!(entries[0].name, "zdir");
        assert!(entries[0].is_dir);
        assert_eq!(entries[1].name, "a.txt");
        assert_eq!(entries[2].name, "b.txt");
        assert_eq!(entries[2].size, 2);
    }
}
