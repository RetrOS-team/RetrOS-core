//! Lua app host (plans.md §3.8).
//!
//! Lua comes from `mlua` with the `vendored` feature, so the interpreter is compiled from
//! source as part of our build — no system Lua, nothing for the user to install.
//!
//! The standard library is deliberately trimmed: `io`, `os`, `package` and `debug` are
//! never loaded, so a script has no way to open a file, spawn a process or read code off
//! disk. Everything an app is allowed to do arrives through the `retros` table. Note that
//! this is a *soft* sandbox (plans.md §10) — it removes the doors rather than enforcing
//! isolation in hardware the way WASM does.
//!
//! `require` is put back, but reimplemented: it resolves only inside the package's own
//! directory and inside `ui/lua/`, loads source text only (never bytecode, which is a
//! known way to crash a Lua VM), and caches like the real one. Without it a Lua package
//! is stuck in a single file, while a Rust package gets modules and a Python one gets its
//! own imports — so leaving it out would be a parity gap dressed up as a security
//! measure.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use mlua::{Lua, LuaOptions, StdLib};

use crate::api::lua_bindings;

use super::{AppHost, AppId, AppInstance, KernelRef};

pub struct LuaApp {
    pub id: AppId,
    pub lua: Lua,
    /// Whether the script defined `tick`/`on_event`, checked once at load.
    pub has_tick: bool,
    pub has_on_event: bool,
}

#[derive(Default)]
pub struct LuaHost;

impl LuaHost {
    pub fn new() -> Self {
        Self
    }

    fn state(package_root: &Path, ui_lua: &Path) -> Result<Lua> {
        // Coroutine, table, string, math and utf8 are pure computation. Everything with a
        // path to the outside world is left out.
        let libs = StdLib::COROUTINE | StdLib::TABLE | StdLib::STRING | StdLib::MATH | StdLib::UTF8;
        let lua = Lua::new_with(libs, LuaOptions::default())
            .map_err(|e| anyhow!("creating the Lua interpreter: {e}"))?;

        // The base library comes along unconditionally and carries a few functions that
        // reach outside the sandbox: `dofile`/`loadfile` read the real filesystem, and
        // `load`/`loadstring` will happily accept precompiled bytecode, which is a known
        // way to crash or escape a Lua VM. Remove them from the global table.
        let globals = lua.globals();
        for name in ["dofile", "loadfile", "load", "loadstring", "require"] {
            globals
                .set(name, mlua::Value::Nil)
                .map_err(|e| anyhow!("removing `{name}` from the Lua sandbox: {e}"))?;
        }

        install_require(&lua, package_root, ui_lua)?;
        Ok(lua)
    }
}

/// Install a sandboxed `require`.
///
/// `require("widgets")` looks for `<package>/src/widgets.lua`, then `<package>/widgets.lua`,
/// then `<root>/ui/lua/widgets.lua` — the last being first-party code shipped with the
/// engine, at the same trust level as the core itself, which is what lets several
/// packages share one widget toolkit without any of them being able to read each other.
fn install_require(lua: &Lua, package_root: &Path, ui_lua: &Path) -> Result<()> {
    let search: Vec<std::path::PathBuf> =
        vec![package_root.join("src"), package_root.to_path_buf(), ui_lua.to_path_buf()];

    let loaded = lua
        .create_table()
        .map_err(|e| anyhow!("creating the module cache: {e}"))?;

    let require = lua
        .create_function(move |lua, name: String| {
            // Module names address files, so anything that could climb out of the search
            // directories is refused outright rather than normalized and hoped about.
            if name.is_empty()
                || name.contains("..")
                || name.starts_with('/')
                || name.contains(':')
                || name.contains('\\')
            {
                return Err(mlua::Error::RuntimeError(format!(
                    "require({name:?}): module names may not escape the package"
                )));
            }

            let cache: mlua::Table = lua.named_registry_value("retros_loaded")?;
            let cached: mlua::Value = cache.get(name.clone())?;
            if cached != mlua::Value::Nil {
                return Ok(cached);
            }

            // `a.b` addresses `a/b.lua`, matching what every Lua author expects.
            let relative = format!("{}.lua", name.replace('.', "/"));
            let found = search.iter().map(|dir| dir.join(&relative)).find(|p| p.is_file());
            let Some(path) = found else {
                return Err(mlua::Error::RuntimeError(format!(
                    "require({name:?}): no such module"
                )));
            };
            let source = std::fs::read_to_string(&path)
                .map_err(|e| mlua::Error::RuntimeError(format!("require({name:?}): {e}")))?;

            let value: mlua::Value = lua
                .load(&source)
                .set_name(&relative)
                // Text only. This is the whole reason `load` itself stays removed: a
                // module must never be able to arrive as precompiled bytecode.
                .set_mode(mlua::prelude::LuaChunkMode::Text)
                .call(())?;
            // A module returning nothing still counts as loaded, exactly as in stock Lua.
            let value =
                if value == mlua::Value::Nil { mlua::Value::Boolean(true) } else { value };
            cache.set(name, value.clone())?;
            Ok(value)
        })
        .map_err(|e| anyhow!("creating require: {e}"))?;

    lua.set_named_registry_value("retros_loaded", loaded)
        .map_err(|e| anyhow!("storing the module cache: {e}"))?;
    lua.globals()
        .set("require", require)
        .map_err(|e| anyhow!("installing require: {e}"))?;
    Ok(())
}

/// `AppInstance` has one variant per enabled feature, so this pattern is only refutable
/// in some build configurations.
#[allow(irrefutable_let_patterns)]
fn as_lua(instance: &mut AppInstance) -> Result<&mut LuaApp> {
    if let AppInstance::Lua(app) = instance {
        Ok(app)
    } else {
        Err(anyhow!("the Lua host was handed a non-Lua app"))
    }
}

impl AppHost for LuaHost {
    fn load(
        &mut self,
        app: AppId,
        package_root: &Path,
        entry: &Path,
        kernel: &KernelRef,
    ) -> Result<AppInstance> {
        let source = std::fs::read_to_string(entry)
            .with_context(|| format!("reading Lua entry point {}", entry.display()))?;

        let ui_lua = kernel.borrow().paths.ui.join("lua");
        let lua = Self::state(package_root, &ui_lua)?;
        lua_bindings::install(&lua, app, kernel)
            .map_err(|e| anyhow!("installing the retros API: {e}"))?;

        let chunk_name = entry.file_name().map(|n| n.to_string_lossy().into_owned());
        lua.load(&source)
            .set_name(chunk_name.as_deref().unwrap_or("main.lua"))
            .exec()
            .map_err(|e| anyhow!("{e}"))
            .with_context(|| format!("running {}", entry.display()))?;

        let defined = lua_bindings::entry_points(&lua).map_err(|e| anyhow!("{e}"))?;
        let has_tick = defined.iter().any(|n| n == "tick");
        let has_on_event = defined.iter().any(|n| n == "on_event");

        // `init` is optional; `tick` is what makes an app an app.
        lua_bindings::call_optional_global(&lua, "init", ())
            .map_err(|e| anyhow!("{e}"))
            .context("calling init()")?;

        if !has_tick {
            eprintln!(
                "retros: {} defines no tick(dt); it will draw once and then idle",
                entry.display()
            );
        }

        Ok(AppInstance::Lua(LuaApp { id: app, lua, has_tick, has_on_event }))
    }

    fn tick(&mut self, instance: &mut AppInstance, dt: f64, _kernel: &KernelRef) -> Result<()> {
        let app = as_lua(instance)?;
        if !app.has_tick {
            return Ok(());
        }
        lua_bindings::call_optional_global(&app.lua, "tick", dt)
            .map_err(|e| anyhow!("{e}"))
            .context("calling tick(dt)")?;
        Ok(())
    }

    fn handle_event(
        &mut self,
        instance: &mut AppInstance,
        event: &str,
        arg: &str,
        _kernel: &KernelRef,
    ) -> Result<()> {
        let app = as_lua(instance)?;
        if !app.has_on_event {
            return Ok(());
        }
        lua_bindings::call_optional_global(
            &app.lua,
            "on_event",
            (event.to_owned(), arg.to_owned()),
        )
        .map_err(|e| anyhow!("{e}"))
        .with_context(|| format!("calling on_event({event:?})"))?;
        Ok(())
    }

    fn shutdown(&mut self, instance: &mut AppInstance, _kernel: &KernelRef) -> Result<()> {
        let app = as_lua(instance)?;
        lua_bindings::call_optional_global(&app.lua, "shutdown", ())
            .map_err(|e| anyhow!("{e}"))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state() -> Lua {
        LuaHost::state(Path::new("/nonexistent-package"), Path::new("/nonexistent-ui")).unwrap()
    }

    #[test]
    fn dangerous_standard_libraries_are_absent() {
        let lua = state();
        for lib in ["io", "os", "package", "debug", "dofile", "loadfile", "load", "loadstring"] {
            let present: bool = lua
                .load(format!("return {lib} ~= nil"))
                .eval()
                .unwrap_or(false);
            assert!(!present, "`{lib}` must not be reachable from app code");
        }
    }

    #[test]
    fn safe_standard_libraries_are_present() {
        let lua = state();
        for lib in ["string", "table", "math"] {
            let present: bool = lua.load(format!("return {lib} ~= nil")).eval().unwrap();
            assert!(present, "`{lib}` should be available to apps");
        }
    }

    #[test]
    fn require_refuses_to_leave_the_search_directories() {
        let lua = state();
        for bad in ["../secrets", "/etc/passwd", "a/../../b"] {
            let result: mlua::Result<mlua::Value> =
                lua.load(format!("return require({bad:?})")).eval();
            assert!(result.is_err(), "require({bad:?}) should be refused");
        }
    }

    #[test]
    fn require_loads_a_module_from_the_package_and_caches_it() {
        let dir = std::env::temp_dir().join(format!("retros-require-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        // The module counts its own executions, so a second require that re-ran it
        // would be visible.
        std::fs::write(dir.join("src/counter.lua"), "COUNT = (COUNT or 0) + 1\nreturn COUNT")
            .unwrap();

        let lua = LuaHost::state(&dir, Path::new("/nonexistent-ui")).unwrap();
        let first: i64 = lua.load("return require('counter')").eval().unwrap();
        let second: i64 = lua.load("return require('counter')").eval().unwrap();
        assert_eq!((first, second), (1, 1), "a module must be executed exactly once");

        std::fs::remove_dir_all(&dir).ok();
    }
}
