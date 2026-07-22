//! Python app host (plans.md §3.8).
//!
//! Python comes from RustPython, a pure-Rust interpreter compiled into the engine. That
//! is the point: no system Python, no virtualenv, nothing for a user to install before
//! `cargo run` works.
//!
//! One interpreter serves every Python app, with each app getting its own scope. The
//! `retros` module is registered natively at startup and figures out which app is calling
//! from the thread-local context set around each call (see `api/python_bindings.rs`).
//!
//! Like Lua, this is a *soft* sandbox (§10): the app cannot reach the OS because nothing
//! in its scope exposes it, not because the interpreter is isolated in hardware.

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use rustpython_vm as vm;
use rustpython_vm::scope::Scope;
use rustpython_vm::{Interpreter, PyObjectRef};

use crate::api::python_bindings::{self, CallContext};

use super::{AppHost, AppId, AppInstance, KernelRef};

pub struct PythonApp {
    pub id: AppId,
    scope: Scope,
    has_tick: bool,
    has_on_event: bool,
}

pub struct PythonHost {
    interpreter: Interpreter,
}

impl PythonHost {
    pub fn new() -> Result<Self> {
        let mut settings = vm::Settings::default();
        // Apps must not be able to import from the host filesystem; everything they are
        // allowed to touch arrives through the `retros` module.
        settings.path_list.clear();
        settings.isolated = true;

        let builder = Interpreter::builder(settings);
        let module = python_bindings::module_def(&builder.ctx);
        let interpreter = builder.add_native_module(module).build();

        Ok(Self { interpreter })
    }
}

/// `AppInstance` has one variant per enabled feature, so this pattern is only refutable
/// in some build configurations.
#[allow(irrefutable_let_patterns)]
fn as_python(instance: &mut AppInstance) -> Result<&mut PythonApp> {
    if let AppInstance::Python(app) = instance {
        Ok(app)
    } else {
        Err(anyhow!("the Python host was handed a non-Python app"))
    }
}

/// Render a Python exception as a readable message instead of an opaque object.
fn format_exception(vm: &vm::VirtualMachine, e: vm::builtins::PyBaseExceptionRef) -> String {
    let mut text = String::new();
    if vm.write_exception(&mut text, &e).is_err() {
        return "an unformattable Python exception".to_owned();
    }
    text.trim_end().to_owned()
}

/// Look a callable up in the app's scope.
fn callable(vm: &vm::VirtualMachine, scope: &Scope, name: &str) -> Option<PyObjectRef> {
    let found = scope.globals.get_item(name, vm).ok()?;
    found.is_callable().then_some(found)
}

impl AppHost for PythonHost {
    fn load(
        &mut self,
        app: AppId,
        _package_root: &Path,
        entry: &Path,
        kernel: &KernelRef,
    ) -> Result<AppInstance> {
        let source = std::fs::read_to_string(entry)
            .with_context(|| format!("reading Python entry point {}", entry.display()))?;
        let name = entry.display().to_string();

        let _ctx = CallContext::enter(kernel, app);

        self.interpreter.enter(|vm| {
            let scope = vm.new_scope_with_builtins();

            let code = vm
                .compile(&source, vm::compiler::Mode::Exec, name.clone())
                .map_err(|e| anyhow!("{name}: {e}"))?;

            vm.run_code_obj(code, scope.clone())
                .map_err(|e| anyhow!("running {name}:\n{}", format_exception(vm, e)))?;

            let has_tick = callable(vm, &scope, "tick").is_some();
            let has_on_event = callable(vm, &scope, "on_event").is_some();

            if let Some(init) = callable(vm, &scope, "init") {
                init.call((), vm)
                    .map_err(|e| anyhow!("in init():\n{}", format_exception(vm, e)))?;
            }

            if !has_tick {
                eprintln!("retros: {name} defines no tick(dt); it will draw once and then idle");
            }

            Ok(AppInstance::Python(PythonApp { id: app, scope, has_tick, has_on_event }))
        })
    }

    fn tick(&mut self, instance: &mut AppInstance, dt: f64, kernel: &KernelRef) -> Result<()> {
        let app = as_python(instance)?;
        if !app.has_tick {
            return Ok(());
        }
        let (id, scope) = (app.id, app.scope.clone());
        let _ctx = CallContext::enter(kernel, id);

        self.interpreter.enter(|vm| {
            let Some(tick) = callable(vm, &scope, "tick") else { return Ok(()) };
            tick.call((dt,), vm)
                .map(|_| ())
                .map_err(|e| anyhow!("in tick(dt):\n{}", format_exception(vm, e)))
        })
    }

    fn handle_event(
        &mut self,
        instance: &mut AppInstance,
        event: &str,
        arg: &str,
        kernel: &KernelRef,
    ) -> Result<()> {
        let app = as_python(instance)?;
        if !app.has_on_event {
            return Ok(());
        }
        let (id, scope) = (app.id, app.scope.clone());
        let _ctx = CallContext::enter(kernel, id);

        self.interpreter.enter(|vm| {
            let Some(handler) = callable(vm, &scope, "on_event") else { return Ok(()) };
            handler
                .call((event.to_owned(), arg.to_owned()), vm)
                .map(|_| ())
                .map_err(|e| anyhow!("in on_event({event:?}):\n{}", format_exception(vm, e)))
        })
    }

    fn shutdown(&mut self, instance: &mut AppInstance, kernel: &KernelRef) -> Result<()> {
        let app = as_python(instance)?;
        let (id, scope) = (app.id, app.scope.clone());
        let _ctx = CallContext::enter(kernel, id);

        self.interpreter.enter(|vm| {
            let Some(handler) = callable(vm, &scope, "shutdown") else { return Ok(()) };
            handler
                .call((), vm)
                .map(|_| ())
                .map_err(|e| anyhow!("in shutdown():\n{}", format_exception(vm, e)))
        })
    }
}
