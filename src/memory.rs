//! The in-RAM key/value store (plans.md §3.6).
//!
//! Nothing here is persisted. An app that wants its state to survive a reboot writes it
//! with `fs_write`; keeping that explicit means there is never a question about when or
//! whether something hit the disk.
//!
//! The shared namespace is the only channel apps have for talking to each other — it is
//! how the shell broadcasts the current theme, and how the file manager hands a path to
//! the text editor. It is world-readable by design, write-gated by `shared_mem_write`.

use std::collections::HashMap;

/// A soft cap so a runaway app cannot exhaust memory through the store alone.
const MAX_VALUE_BYTES: usize = 1 << 20;

#[derive(Debug, Default)]
pub struct MemoryStore {
    /// Keyed by package id so an app's private data survives a relaunch within a session.
    private: HashMap<String, HashMap<String, String>>,
    shared: HashMap<String, String>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn get(&self, package_id: &str, key: &str) -> Option<&str> {
        self.private.get(package_id)?.get(key).map(String::as_str)
    }

    pub fn set(&mut self, package_id: &str, key: &str, value: &str) -> bool {
        if value.len() > MAX_VALUE_BYTES {
            return false;
        }
        self.private
            .entry(package_id.to_owned())
            .or_default()
            .insert(key.to_owned(), value.to_owned());
        true
    }

    pub fn remove(&mut self, package_id: &str, key: &str) {
        if let Some(map) = self.private.get_mut(package_id) {
            map.remove(key);
        }
    }

    pub fn keys(&self, package_id: &str) -> Vec<String> {
        let mut keys: Vec<String> =
            self.private.get(package_id).map(|m| m.keys().cloned().collect()).unwrap_or_default();
        keys.sort();
        keys
    }

    pub fn get_shared(&self, key: &str) -> Option<&str> {
        self.shared.get(key).map(String::as_str)
    }

    /// Callers are responsible for checking `shared_mem_write` before calling this; the
    /// permission check lives with the manifest in `api`, not here.
    pub fn set_shared(&mut self, key: &str, value: &str) -> bool {
        if value.len() > MAX_VALUE_BYTES {
            return false;
        }
        self.shared.insert(key.to_owned(), value.to_owned());
        true
    }

    pub fn remove_shared(&mut self, key: &str) {
        self.shared.remove(key);
    }

    pub fn shared_keys(&self) -> Vec<String> {
        let mut keys: Vec<String> = self.shared.keys().cloned().collect();
        keys.sort();
        keys
    }

    /// Drop an app's private namespace when it exits. Shared entries deliberately
    /// outlive the app that wrote them — a theme broadcast should not vanish because the
    /// settings app was closed.
    pub fn clear_private(&mut self, package_id: &str) {
        self.private.remove(package_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_namespaces_are_isolated_per_package() {
        let mut m = MemoryStore::new();
        m.set("editor", "cursor", "10");
        m.set("browser", "cursor", "99");
        assert_eq!(m.get("editor", "cursor"), Some("10"));
        assert_eq!(m.get("browser", "cursor"), Some("99"));
        assert_eq!(m.get("console", "cursor"), None);
    }

    #[test]
    fn shared_values_are_visible_to_every_package() {
        let mut m = MemoryStore::new();
        m.set_shared("theme", "retro-crt");
        assert_eq!(m.get_shared("theme"), Some("retro-crt"));
    }

    #[test]
    fn clearing_a_package_leaves_shared_state_alone() {
        let mut m = MemoryStore::new();
        m.set("shell", "x", "1");
        m.set_shared("theme", "dark");
        m.clear_private("shell");
        assert_eq!(m.get("shell", "x"), None);
        assert_eq!(m.get_shared("theme"), Some("dark"));
    }

    #[test]
    fn oversized_values_are_refused_rather_than_stored() {
        let mut m = MemoryStore::new();
        let huge = "x".repeat(MAX_VALUE_BYTES + 1);
        assert!(!m.set("app", "k", &huge));
        assert!(!m.set_shared("k", &huge));
        assert_eq!(m.get("app", "k"), None);
    }

    #[test]
    fn keys_are_returned_sorted() {
        let mut m = MemoryStore::new();
        m.set("app", "c", "3");
        m.set("app", "a", "1");
        m.set("app", "b", "2");
        assert_eq!(m.keys("app"), vec!["a", "b", "c"]);
    }
}
