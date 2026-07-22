//! WASM app host (plans.md §3.8).
//!
//! Rust apps compile to `wasm32-unknown-unknown` and run under `wasmtime`. WASM is the
//! choice here rather than a native `cdylib` for two reasons plans.md calls out: an app
//! binary is portable across OS and architecture without recompiling, and a misbehaving
//! app physically cannot reach core memory or the real filesystem — its only way out is
//! the host functions we hand it.
//!
//! This is the one host with *hard* sandboxing. Python and Lua are soft sandboxes (§10).

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use wasmtime::{Engine, Instance, Linker, Module, Store, TypedFunc};

use crate::api::rust_bindings::{self, HostCtx};

use super::{AppHost, AppId, AppInstance, KernelRef};

/// wasmtime has its own error type, which is not a `std::error::Error`, so anyhow's
/// `.context()` does not apply to it. This bridges the two.
fn wt<T, E: std::fmt::Display>(result: std::result::Result<T, E>, what: &str) -> Result<T> {
    result.map_err(|e| anyhow!("{what}: {e}"))
}

pub struct WasmApp {
    pub id: AppId,
    store: Store<HostCtx>,
    instance: Instance,
    tick: Option<TypedFunc<f32, ()>>,
}

pub struct WasmHost {
    engine: Engine,
    linker: Linker<HostCtx>,
}

impl WasmHost {
    pub fn new() -> Result<Self> {
        let mut config = wasmtime::Config::new();
        // Apps are cooperative: they get one `tick` and must return. Epoch interruption
        // gives us a way to cut off a runaway loop rather than hanging the desktop.
        config.epoch_interruption(true);

        let engine = wt(Engine::new(&config), "creating the wasm engine")?;
        let mut linker = Linker::new(&engine);
        rust_bindings::install(&mut linker).context("registering wasm host functions")?;
        Ok(Self { engine, linker })
    }

    /// Advance the epoch clock. Called once per frame by the frame loop so that a wasm
    /// app stuck in an infinite loop is trapped instead of freezing everything.
    pub fn tick_epoch(&self) {
        self.engine.increment_epoch();
    }
}

/// `AppInstance` has one variant per enabled feature, so this pattern is only refutable
/// in some build configurations.
#[allow(irrefutable_let_patterns)]
fn as_wasm(instance: &mut AppInstance) -> Result<&mut WasmApp> {
    if let AppInstance::Wasm(app) = instance {
        Ok(app)
    } else {
        Err(anyhow!("the wasm host was handed a non-wasm app"))
    }
}

impl AppHost for WasmHost {
    fn load(
        &mut self,
        app: AppId,
        _package_root: &Path,
        entry: &Path,
        kernel: &KernelRef,
    ) -> Result<AppInstance> {
        let module = wt(
            Module::from_file(&self.engine, entry),
            &format!("loading wasm module {}", entry.display()),
        )?;

        let mut store = Store::new(&self.engine, HostCtx { kernel: kernel.clone(), app });
        // Allow a generous number of epoch ticks per call: one frame's worth of work is
        // fine, an endless loop is not.
        store.set_epoch_deadline(2);

        let instance = wt(
            self.linker.instantiate(&mut store, &module),
            &format!("instantiating {}", entry.display()),
        )?;

        if instance.get_export(&mut store, "memory").is_none() {
            return Err(anyhow!(
                "{}: the module exports no `memory`, so strings cannot be passed to it",
                entry.display()
            ));
        }

        let tick = instance.get_typed_func::<f32, ()>(&mut store, "tick").ok();
        if tick.is_none() {
            eprintln!(
                "retros: {} exports no tick(f32); it will draw once and then idle",
                entry.display()
            );
        }

        if let Ok(init) = instance.get_typed_func::<(), ()>(&mut store, "init") {
            wt(init.call(&mut store, ()), "calling init()")?;
        }

        Ok(AppInstance::Wasm(WasmApp { id: app, store, instance, tick }))
    }

    fn tick(&mut self, instance: &mut AppInstance, dt: f64, _kernel: &KernelRef) -> Result<()> {
        let app = as_wasm(instance)?;
        let Some(tick) = app.tick.clone() else { return Ok(()) };
        app.store.set_epoch_deadline(2);
        wt(tick.call(&mut app.store, dt as f32), "calling tick(dt)")?;
        Ok(())
    }

    fn handle_event(
        &mut self,
        instance: &mut AppInstance,
        event: &str,
        arg: &str,
        _kernel: &KernelRef,
    ) -> Result<()> {
        let app = as_wasm(instance)?;
        // on_event(event_ptr, event_len, arg_ptr, arg_len) — the app copies the strings
        // out of its own memory, so the host has to place them there first. Apps without
        // the matching exports simply do not receive events.
        let Ok(on_event) = app
            .instance
            .get_typed_func::<(i32, i32, i32, i32), ()>(&mut app.store, "on_event")
        else {
            return Ok(());
        };
        let Some(scratch) = write_scratch(app, event, arg)? else {
            return Ok(());
        };
        app.store.set_epoch_deadline(2);
        wt(on_event.call(&mut app.store, scratch), &format!("calling on_event({event:?})"))?;
        Ok(())
    }

    fn shutdown(&mut self, instance: &mut AppInstance, _kernel: &KernelRef) -> Result<()> {
        let app = as_wasm(instance)?;
        if let Ok(shutdown) = app.instance.get_typed_func::<(), ()>(&mut app.store, "shutdown") {
            app.store.set_epoch_deadline(2);
            wt(shutdown.call(&mut app.store, ()), "calling shutdown()")?;
        }
        Ok(())
    }
}

/// Copy two strings into the app's scratch buffer, returning the `(ptr, len, ptr, len)`
/// argument tuple. Apps opt in by exporting `retros_event_scratch` and
/// `retros_event_scratch_len`; without them events are silently skipped.
fn write_scratch(app: &mut WasmApp, event: &str, arg: &str) -> Result<Option<(i32, i32, i32, i32)>> {
    let Some(memory) = app.instance.get_memory(&mut app.store, "memory") else {
        return Ok(None);
    };
    let (Ok(scratch_fn), Ok(capacity_fn)) = (
        app.instance.get_typed_func::<(), i32>(&mut app.store, "retros_event_scratch"),
        app.instance.get_typed_func::<(), i32>(&mut app.store, "retros_event_scratch_len"),
    ) else {
        return Ok(None);
    };

    let scratch = wt(scratch_fn.call(&mut app.store, ()), "reading the event scratch buffer")?;
    let capacity = wt(capacity_fn.call(&mut app.store, ()), "reading the scratch capacity")?;

    let event_bytes = event.as_bytes();
    let arg_bytes = arg.as_bytes();
    if scratch < 0 || (event_bytes.len() + arg_bytes.len()) as i32 > capacity {
        return Ok(None);
    }

    wt(
        memory.write(&mut app.store, scratch as usize, event_bytes),
        "writing an event name into the app",
    )?;
    wt(
        memory.write(&mut app.store, scratch as usize + event_bytes.len(), arg_bytes),
        "writing an event argument into the app",
    )?;
    Ok(Some((
        scratch,
        event_bytes.len() as i32,
        scratch + event_bytes.len() as i32,
        arg_bytes.len() as i32,
    )))
}
