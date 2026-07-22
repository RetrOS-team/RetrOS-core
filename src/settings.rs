//! Package settings: declared in `package.toml`, stored in `user/config/packages/`.
//!
//! Not in plans.md. The requirement is "packages define their page in the settings app,
//! under what category or other package they should be", and there are two ways to do
//! that:
//!
//!   1. every package ships *code* that draws its own settings page, or
//!   2. every package ships a *schema* and one settings app renders all of them.
//!
//! This is (2). (1) cannot work here: a settings page drawn by the package would need to
//! run inside the settings app's window, which means either loading another package's
//! code into your address space -- exactly the sandbox violation the whole design
//! avoids -- or a nested-window mechanism that does not exist. A schema also gets the
//! three languages to parity for free: there is nothing to implement per language.
//!
//! A page declares where it belongs with either `category` (a menu heading) or `parent`
//! (another package id, which nests it under that package's page).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// What kind of control the settings app should draw, and what values are legal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OptionType {
    Bool,
    Int,
    /// Free text.
    Text,
    /// One of `choices`.
    Enum,
    /// `#RRGGBB`, drawn as a swatch.
    Color,
    /// A path inside the writing package's sandbox.
    Path,
}

impl OptionType {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Bool => "bool",
            Self::Int => "int",
            Self::Text => "text",
            Self::Enum => "enum",
            Self::Color => "color",
            Self::Path => "path",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OptionDef {
    pub key: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(rename = "type")]
    pub kind: OptionType,
    /// Always a string, whatever the type. One representation means one storage format,
    /// one wire format for the three bindings, and no numeric type to disagree about.
    #[serde(default)]
    pub default: String,
    #[serde(default)]
    pub choices: Vec<String>,
    #[serde(default)]
    pub help: String,
    /// Inclusive bounds for `int`. Ignored otherwise.
    #[serde(default)]
    pub min: Option<i64>,
    #[serde(default)]
    pub max: Option<i64>,
}

impl OptionDef {
    pub fn label(&self) -> &str {
        self.label.as_deref().unwrap_or(&self.key)
    }

    /// Coerce a proposed value into a legal one, or say why it is not.
    pub fn validate(&self, value: &str) -> Result<String, String> {
        match self.kind {
            OptionType::Bool => match value.trim().to_ascii_lowercase().as_str() {
                "true" | "1" | "yes" | "on" => Ok("true".into()),
                "false" | "0" | "no" | "off" => Ok("false".into()),
                other => Err(format!("{other:?} is not a yes/no value")),
            },
            OptionType::Int => {
                let n: i64 = value
                    .trim()
                    .parse()
                    .map_err(|_| format!("{value:?} is not a whole number"))?;
                if let Some(min) = self.min {
                    if n < min {
                        return Err(format!("{n} is below the minimum of {min}"));
                    }
                }
                if let Some(max) = self.max {
                    if n > max {
                        return Err(format!("{n} is above the maximum of {max}"));
                    }
                }
                Ok(n.to_string())
            }
            OptionType::Enum => {
                if self.choices.iter().any(|c| c == value) {
                    Ok(value.to_owned())
                } else {
                    Err(format!("{value:?} is not one of: {}", self.choices.join(", ")))
                }
            }
            OptionType::Color => {
                // Empty is legal and means "unset": a package that wants to follow the
                // theme unless the user overrides it has no other way to say so, and the
                // alternative -- a magic sentinel colour -- is worse.
                if value.trim().is_empty() {
                    return Ok(String::new());
                }
                let hex = value.trim().trim_start_matches('#');
                if matches!(hex.len(), 3 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
                    Ok(format!("#{hex}"))
                } else {
                    Err(format!("{value:?} is not a color like #c0c0c0"))
                }
            }
            // A path is validated by the sandbox when it is used, not here: this module
            // has no idea which package will open it.
            OptionType::Text | OptionType::Path => Ok(value.to_owned()),
        }
    }
}

/// The `[settings]` table of a `package.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SettingsSection {
    /// Menu heading this page belongs under, e.g. "Appearance".
    pub category: String,
    /// Another package id to nest this page under. Takes precedence over `category`.
    pub parent: String,
    /// Page title. Falls back to the package's display name.
    pub title: String,
    #[serde(rename = "option")]
    pub options: Vec<OptionDef>,
}

impl SettingsSection {
    pub fn is_empty(&self) -> bool {
        self.options.is_empty()
    }

    pub fn get(&self, key: &str) -> Option<&OptionDef> {
        self.options.iter().find(|o| o.key == key)
    }
}

/// One package's stored values. Absent keys fall back to the schema's defaults, so a
/// settings file only ever records what the user actually changed.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SettingsValues {
    pub values: BTreeMap<String, String>,
}

/// Reads and writes `user/config/packages/<id>.toml`.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    dir: PathBuf,
    /// Loaded files, keyed by package id. Settings are read far more often than they are
    /// written -- an app may poll one every frame -- so they are not re-read from disk.
    cache: BTreeMap<String, SettingsValues>,
}

impl SettingsStore {
    pub fn new(user_config: &Path) -> Self {
        Self { dir: user_config.join("packages"), cache: BTreeMap::new() }
    }

    fn path_of(&self, package_id: &str) -> PathBuf {
        self.dir.join(format!("{package_id}.toml"))
    }

    fn load(&mut self, package_id: &str) -> &SettingsValues {
        if !self.cache.contains_key(package_id) {
            let values = match std::fs::read_to_string(self.path_of(package_id)) {
                Ok(text) => toml::from_str(&text).unwrap_or_else(|e| {
                    eprintln!("retros: settings for {package_id} are invalid ({e}); ignoring them");
                    SettingsValues::default()
                }),
                Err(_) => SettingsValues::default(),
            };
            self.cache.insert(package_id.to_owned(), values);
        }
        &self.cache[package_id]
    }

    /// The stored value, or the schema default, or an empty string.
    pub fn get(&mut self, package_id: &str, schema: &SettingsSection, key: &str) -> String {
        if let Some(v) = self.load(package_id).values.get(key) {
            return v.clone();
        }
        schema.get(key).map(|o| o.default.clone()).unwrap_or_default()
    }

    /// Every effective value: defaults overlaid with whatever the user changed.
    pub fn all(&mut self, package_id: &str, schema: &SettingsSection) -> BTreeMap<String, String> {
        let mut out: BTreeMap<String, String> =
            schema.options.iter().map(|o| (o.key.clone(), o.default.clone())).collect();
        for (k, v) in &self.load(package_id).values {
            out.insert(k.clone(), v.clone());
        }
        out
    }

    /// Validate against the schema and persist. Returns the stored (coerced) value.
    ///
    /// Keys the schema does not declare are refused: a typo that silently writes a key
    /// nobody reads is worse than an error, because the setting simply appears not to work.
    pub fn set(
        &mut self,
        package_id: &str,
        schema: &SettingsSection,
        key: &str,
        value: &str,
    ) -> Result<String> {
        let def = schema
            .get(key)
            .with_context(|| format!("{package_id} has no setting called {key:?}"))?;
        let stored = def
            .validate(value)
            .map_err(|e| anyhow::anyhow!("{key}: {e}"))?;

        self.load(package_id);
        let entry = self.cache.get_mut(package_id).expect("just loaded");
        entry.values.insert(key.to_owned(), stored.clone());

        let text = toml::to_string_pretty(entry).context("serializing settings")?;
        std::fs::create_dir_all(&self.dir)
            .with_context(|| format!("creating {}", self.dir.display()))?;
        let path = self.path_of(package_id);
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        Ok(stored)
    }

    /// Forget a stored value so the schema default applies again.
    pub fn reset(&mut self, package_id: &str, key: &str) -> Result<()> {
        self.load(package_id);
        let entry = self.cache.get_mut(package_id).expect("just loaded");
        entry.values.remove(key);
        let text = toml::to_string_pretty(entry).context("serializing settings")?;
        std::fs::create_dir_all(&self.dir)?;
        std::fs::write(self.path_of(package_id), text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn schema() -> SettingsSection {
        toml::from_str(
            r##"
            category = "Appearance"
            title = "Wallpaper"

            [[option]]
            key = "mode"
            type = "enum"
            choices = ["stretch", "tile", "center"]
            default = "stretch"

            [[option]]
            key = "tint"
            type = "color"
            default = "#008080"

            [[option]]
            key = "opacity"
            type = "int"
            default = "100"
            min = 0
            max = 100

            [[option]]
            key = "animate"
            type = "bool"
            default = "false"
            "##,
        )
        .unwrap()
    }

    fn store(tag: &str) -> (SettingsStore, PathBuf) {
        let dir = std::env::temp_dir()
            .join(format!("retros-settings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        (SettingsStore::new(&dir), dir)
    }

    #[test]
    fn a_schema_parses_with_its_placement() {
        let s = schema();
        assert_eq!(s.category, "Appearance");
        assert_eq!(s.options.len(), 4);
        assert_eq!(s.get("mode").unwrap().kind, OptionType::Enum);
        assert_eq!(s.get("mode").unwrap().label(), "mode");
    }

    #[test]
    fn unset_values_read_back_as_their_defaults() {
        let (mut store, _dir) = store("defaults");
        let s = schema();
        assert_eq!(store.get("background", &s, "mode"), "stretch");
        assert_eq!(store.get("background", &s, "opacity"), "100");
        assert_eq!(store.get("background", &s, "nonexistent"), "");
    }

    #[test]
    fn setting_a_value_persists_it_and_survives_a_reload() {
        let (mut store, dir) = store("persist");
        let s = schema();
        store.set("background", &s, "mode", "tile").unwrap();

        let mut fresh = SettingsStore::new(&dir);
        assert_eq!(fresh.get("background", &s, "mode"), "tile");
        assert_eq!(fresh.get("background", &s, "opacity"), "100", "untouched keys stay default");
    }

    #[test]
    fn values_are_validated_against_the_schema() {
        let (mut store, _dir) = store("validate");
        let s = schema();
        assert!(store.set("background", &s, "mode", "diagonal").is_err());
        assert!(store.set("background", &s, "opacity", "500").is_err());
        assert!(store.set("background", &s, "opacity", "not a number").is_err());
        assert!(store.set("background", &s, "tint", "puce").is_err());
        // ...but an empty color is "unset", not an error.
        assert_eq!(store.set("background", &s, "tint", "").unwrap(), "");
        // Undeclared keys are refused rather than silently stored.
        assert!(store.set("background", &s, "made-up", "x").is_err());
    }

    #[test]
    fn accepted_values_are_normalized_on_the_way_in() {
        let (mut store, _dir) = store("coerce");
        let s = schema();
        assert_eq!(store.set("background", &s, "animate", "YES").unwrap(), "true");
        assert_eq!(store.set("background", &s, "tint", "c0c0c0").unwrap(), "#c0c0c0");
        assert_eq!(store.set("background", &s, "opacity", " 42 ").unwrap(), "42");
    }

    #[test]
    fn resetting_returns_a_key_to_its_default() {
        let (mut store, _dir) = store("reset");
        let s = schema();
        store.set("background", &s, "mode", "center").unwrap();
        store.reset("background", "mode").unwrap();
        assert_eq!(store.get("background", &s, "mode"), "stretch");
    }

    #[test]
    fn all_merges_defaults_with_overrides() {
        let (mut store, _dir) = store("all");
        let s = schema();
        store.set("background", &s, "mode", "tile").unwrap();
        let all = store.all("background", &s);
        assert_eq!(all["mode"], "tile");
        assert_eq!(all["tint"], "#008080");
        assert_eq!(all.len(), 4);
    }
}
