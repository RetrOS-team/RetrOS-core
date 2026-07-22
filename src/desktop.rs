//! `.desktop` files: what the start menu is built from.
//!
//! Not in plans.md. A launcher that lists installed packages one-per-row stops being
//! usable at about fifteen packages, and a package may reasonably want more than one
//! menu entry (an editor that also offers "New Document") or none at all (a wallpaper).
//! Decoupling menu entries from packages is what fixes both, and the freedesktop
//! `.desktop` format is the obvious one to borrow: it is already understood, already
//! documented, and already what a Linux user expects to edit.
//!
//! Only the subset that means something here is honoured:
//!
//! ```text
//! [Desktop Entry]
//! Name=Text Editor
//! Comment=Edit documents
//! Exec=text-editor            # a package id, plus optional arguments
//! Icon=icons/editor.png       # relative to the package that owns the entry
//! Categories=Utility;TextEditor;
//! NoDisplay=false
//! ```
//!
//! `Exec` is a package id and arguments, *not* a command line. Nothing here can start a
//! process; the sandbox is the point.
//!
//! Entries are read from `user/applications/`, then from each package's own directory.
//! The user directory wins on a name clash, so a user can override an entry a package
//! shipped without editing files the package manager will overwrite.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::registry::Registry;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopEntry {
    /// Derived from the file name, so a user file and a package file with the same name
    /// are the same entry.
    pub id: String,
    pub name: String,
    pub comment: String,
    /// The package to launch.
    pub package: String,
    /// Arguments handed to it, as one string, exactly like `launch_package`.
    pub args: String,
    /// Icon path relative to the owning package's directory. Empty for none.
    pub icon: String,
    /// In menu order, outermost first: `["Utility", "TextEditor"]`.
    pub categories: Vec<String>,
    /// Hidden from menus but still launchable by id.
    pub no_display: bool,
    /// Which package's directory the entry came from; empty for user entries.
    pub source_package: String,
}

impl DesktopEntry {
    /// The heading this entry sits under, `"Other"` when it declares none.
    pub fn category(&self) -> &str {
        self.categories.first().map(String::as_str).unwrap_or("Other")
    }

    /// The sub-heading, if the entry declared a second category.
    pub fn subcategory(&self) -> Option<&str> {
        self.categories.get(1).map(String::as_str)
    }

    /// Parse one file's text. Returns `None` when there is no `[Desktop Entry]` group or
    /// no `Exec`, which is how a stray text file in the directory is ignored.
    pub fn parse(id: &str, text: &str) -> Option<Self> {
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        let mut in_group = false;

        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                // Any other group (an action, a translation block) is ignored.
                in_group = line.eq_ignore_ascii_case("[Desktop Entry]");
                continue;
            }
            if !in_group {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                // Localized keys like `Name[fr]` are skipped rather than mistaken for
                // the untranslated one.
                let key = key.trim();
                if !key.contains('[') {
                    fields.insert(key.to_ascii_lowercase(), value.trim().to_owned());
                }
            }
        }

        let exec = fields.get("exec")?.trim();
        if exec.is_empty() {
            return None;
        }
        let (package, args) = exec.split_once(char::is_whitespace).unwrap_or((exec, ""));

        Some(Self {
            id: id.to_owned(),
            name: fields.get("name").cloned().unwrap_or_else(|| package.to_owned()),
            comment: fields.get("comment").cloned().unwrap_or_default(),
            package: package.to_owned(),
            args: args.trim().to_owned(),
            icon: fields.get("icon").cloned().unwrap_or_default(),
            categories: fields
                .get("categories")
                .map(|c| {
                    c.split(';')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            no_display: matches!(
                fields.get("nodisplay").map(|v| v.trim().to_ascii_lowercase()).as_deref(),
                Some("true") | Some("1")
            ),
            source_package: String::new(),
        })
    }
}

/// Every menu entry the system can see, in menu order.
#[derive(Debug, Clone, Default)]
pub struct DesktopEntries {
    entries: Vec<DesktopEntry>,
}

impl DesktopEntries {
    /// Scan `user/applications/` and every package directory.
    pub fn scan(user_applications: &Path, registry: &Registry) -> Self {
        let mut by_id: BTreeMap<String, DesktopEntry> = BTreeMap::new();

        // Packages first, so a same-named user entry overwrites rather than loses.
        for package in registry.iter() {
            for mut entry in read_dir(&package.root) {
                entry.source_package = package.manifest.id().to_owned();
                by_id.insert(entry.id.clone(), entry);
            }
        }
        for entry in read_dir(user_applications) {
            by_id.insert(entry.id.clone(), entry);
        }

        let mut entries: Vec<DesktopEntry> = by_id.into_values().collect();
        // Category, then sub-category, then name: the order a menu wants to render in,
        // computed once rather than by each shell.
        entries.sort_by(|a, b| {
            a.category()
                .cmp(b.category())
                .then_with(|| a.subcategory().cmp(&b.subcategory()))
                .then_with(|| a.name.cmp(&b.name))
        });
        Self { entries }
    }

    pub fn all(&self) -> &[DesktopEntry] {
        &self.entries
    }

    /// Entries a menu should show, in menu order.
    pub fn visible(&self) -> impl Iterator<Item = &DesktopEntry> {
        self.entries.iter().filter(|e| !e.no_display)
    }

    pub fn get(&self, id: &str) -> Option<&DesktopEntry> {
        self.entries.iter().find(|e| e.id == id)
    }

    /// Distinct top-level categories, in menu order (alphabetical, same as `all()`).
    pub fn categories(&self) -> Vec<&str> {
        let mut seen: Vec<&str> = self.visible().map(DesktopEntry::category).collect();
        seen.sort_unstable();
        seen.dedup();
        seen
    }

    /// Distinct sub-headings under one category, in menu order.
    pub fn subcategories(&self, category: &str) -> Vec<&str> {
        let mut seen: Vec<&str> = self
            .visible()
            .filter(|e| e.category() == category)
            .filter_map(DesktopEntry::subcategory)
            .collect();
        seen.sort_unstable();
        seen.dedup();
        seen
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

fn read_dir(dir: &Path) -> Vec<DesktopEntry> {
    let Ok(items) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items.flatten() {
        let path: PathBuf = item.path();
        if path.extension().is_none_or(|e| e != "desktop") {
            continue;
        }
        let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        match DesktopEntry::parse(&id, &text) {
            Some(entry) => out.push(entry),
            // A malformed entry is skipped with a warning, never fatal: the menu should
            // degrade by one item, not fail to open.
            None => eprintln!("retros: ignoring {} (no [Desktop Entry] with an Exec)", path.display()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const EDITOR: &str = r#"
        # A comment
        [Desktop Entry]
        Type=Application
        Name=Text Editor
        Name[fr]=Editeur
        Comment=Edit documents
        Exec=text-editor
        Icon=icons/editor.png
        Categories=Utility;TextEditor;
    "#;

    #[test]
    fn a_desktop_file_parses_into_a_menu_entry() {
        let e = DesktopEntry::parse("editor", EDITOR).unwrap();
        assert_eq!(e.name, "Text Editor");
        assert_eq!(e.comment, "Edit documents");
        assert_eq!(e.package, "text-editor");
        assert_eq!(e.icon, "icons/editor.png");
        assert_eq!(e.categories, vec!["Utility", "TextEditor"]);
        assert_eq!(e.category(), "Utility");
        assert_eq!(e.subcategory(), Some("TextEditor"));
        assert!(!e.no_display);
    }

    #[test]
    fn localized_names_do_not_shadow_the_plain_one() {
        let e = DesktopEntry::parse("editor", EDITOR).unwrap();
        assert_eq!(e.name, "Text Editor", "Name[fr] must not win");
    }

    #[test]
    fn exec_splits_into_a_package_and_its_arguments() {
        let e = DesktopEntry::parse(
            "new-doc",
            "[Desktop Entry]\nName=New Document\nExec=text-editor shared/Documents/untitled.txt\n",
        )
        .unwrap();
        assert_eq!(e.package, "text-editor");
        assert_eq!(e.args, "shared/Documents/untitled.txt");
    }

    #[test]
    fn entries_outside_the_desktop_entry_group_are_ignored() {
        let e = DesktopEntry::parse(
            "x",
            "[Desktop Action New]\nExec=something-else\n\n[Desktop Entry]\nExec=console\n",
        )
        .unwrap();
        assert_eq!(e.package, "console");
    }

    #[test]
    fn a_file_without_an_exec_is_not_an_entry() {
        assert!(DesktopEntry::parse("x", "[Desktop Entry]\nName=Nothing\n").is_none());
        assert!(DesktopEntry::parse("x", "not a desktop file at all").is_none());
        assert!(DesktopEntry::parse("x", "[Desktop Entry]\nExec=\n").is_none());
    }

    #[test]
    fn nodisplay_hides_an_entry_from_menus_but_keeps_it_launchable() {
        let e = DesktopEntry::parse("hidden", "[Desktop Entry]\nExec=background\nNoDisplay=true\n")
            .unwrap();
        assert!(e.no_display);

        let entries = DesktopEntries { entries: vec![e] };
        assert_eq!(entries.visible().count(), 0);
        assert!(entries.get("hidden").is_some());
    }

    #[test]
    fn an_entry_with_no_categories_lands_under_other() {
        let e = DesktopEntry::parse("x", "[Desktop Entry]\nExec=console\n").unwrap();
        assert_eq!(e.category(), "Other");
        assert_eq!(e.subcategory(), None);
    }

    #[test]
    fn categories_come_back_in_menu_order_without_duplicates() {
        let mk = |id: &str, cats: &str| {
            DesktopEntry::parse(id, &format!("[Desktop Entry]\nExec=p\nCategories={cats}\n"))
                .unwrap()
        };
        let entries = DesktopEntries {
            entries: vec![mk("a", "Utility;"), mk("b", "Utility;Text;"), mk("c", "System;")],
        };
        assert_eq!(entries.categories(), vec!["System", "Utility"]);
    }
}
