//! Lua app host (plans.md §3.8).
//!
//! Lua comes from `mlua` with the `vendored` feature, so the interpreter is compiled from
//! source as part of our build — no system Lua, nothing for the user to install.
//!
//! The standard library is deliberately trimmed: `io`, `os`, `package` and `debug` are
//! never loaded, so a script has no way to open a file, spawn a process or `require` code
//! off disk. Everything an app is allowed to do arrives through the `retros` table. Note
//! that this is a *soft* sandbox (plans.md §10) — it removes the doors rather than
//! enforcing isolation in hardware the way WASM does.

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

    fn state() -> Result<Lua> {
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

        Ok(lua)
    }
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
        _package_root: &Path,
        entry: &Path,
        kernel: &KernelRef,
    ) -> Result<AppInstance> {
        let source = std::fs::read_to_string(entry)
            .with_context(|| format!("reading Lua entry point {}", entry.display()))?;

        let lua = Self::state()?;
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

    #[test]
    fn dangerous_standard_libraries_are_absent() {
        let lua = LuaHost::state().unwrap();
        for lib in ["io", "os", "package", "require", "debug", "dofile", "loadfile"] {
            let present: bool = lua
                .load(format!("return {lib} ~= nil"))
                .eval()
                .unwrap_or(false);
            assert!(!present, "`{lib}` must not be reachable from app code");
        }
    }

    #[test]
    fn safe_standard_libraries_are_present() {
        let lua = LuaHost::state().unwrap();
        for lib in ["string", "table", "math"] {
            let present: bool = lua.load(format!("return {lib} ~= nil")).eval().unwrap();
            assert!(present, "`{lib}` should be available to apps");
        }
    }
}
