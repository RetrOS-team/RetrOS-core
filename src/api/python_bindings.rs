//! Python binding: the native `retros` module (plans.md §3.8, §5.2).
//!
//! Same rule as the other bindings — pure adaptation, no behaviour.
//!
//! RustPython's `#[pyfunction]`s are plain functions with no user data, so "which app is
//! calling?" cannot be captured in a closure the way it is for Lua and wasm. Instead the
//! host sets a thread-local [`CallContext`] for the duration of every call into Python.
//! Everything is single-threaded, and the context is restored on the way out, so nested
//! calls (an app's `tick` triggering an event dispatch) behave correctly.

use std::cell::RefCell;

use crate::runtime::{AppId, KernelRef};

thread_local! {
    static CURRENT: RefCell<Option<(KernelRef, AppId)>> = const { RefCell::new(None) };
}

/// Sets the calling app for as long as it is alive, then restores the previous one.
pub struct CallContext {
    previous: Option<(KernelRef, AppId)>,
}

impl CallContext {
    pub fn enter(kernel: &KernelRef, app: AppId) -> Self {
        let previous =
            CURRENT.with(|c| c.borrow_mut().replace((kernel.clone(), app)));
        Self { previous }
    }
}

impl Drop for CallContext {
    fn drop(&mut self) {
        CURRENT.with(|c| *c.borrow_mut() = self.previous.take());
    }
}

/// Run `f` with the current kernel and app id. Returns `None` outside a call context,
/// which can only happen if Python code somehow runs outside a host-driven call.
fn with_ctx<T>(f: impl FnOnce(&KernelRef, AppId) -> T) -> Option<T> {
    CURRENT.with(|c| {
        let borrowed = c.borrow();
        let (kernel, app) = borrowed.as_ref()?;
        Some(f(kernel, *app))
    })
}

/// Read-only kernel access.
fn read<T>(f: impl FnOnce(&crate::kernel::Kernel, AppId) -> T) -> Option<T> {
    with_ctx(|kernel, app| f(&kernel.borrow(), app))
}

/// Mutable kernel access.
fn write<T>(f: impl FnOnce(&mut crate::kernel::Kernel, AppId) -> T) -> Option<T> {
    with_ctx(|kernel, app| f(&mut kernel.borrow_mut(), app))
}

/// The `retros` module definition, registered on the interpreter builder before the VM
/// starts. `#[pymodule]` generates `module_def` as `pub(crate)`, so it has to be handed
/// out through a wrapper like this.
pub fn module_def(
    ctx: &rustpython_vm::Context,
) -> &'static rustpython_vm::builtins::PyModuleDef {
    retros_module::module_def(ctx)
}

#[rustpython_vm::pymodule(name = "retros")]
mod retros_module {
    use rustpython_vm::builtins::PyBytes;
    use rustpython_vm::{PyObjectRef, PyResult, VirtualMachine};

    use super::{read, write};

    /// Turn "the call context was missing" into a Python-visible error rather than a
    /// silent wrong answer.
    fn detached(vm: &VirtualMachine) -> rustpython_vm::builtins::PyBaseExceptionRef {
        vm.new_runtime_error("retros API called outside of a RetrOS app context".to_owned())
    }

    fn api_err(vm: &VirtualMachine, e: crate::api::ApiError) -> rustpython_vm::builtins::PyBaseExceptionRef {
        match e {
            crate::api::ApiError::PermissionDenied(p) => {
                vm.new_exception_msg(vm.ctx.exceptions.permission_error.to_owned(), p.into())
            }
            other => vm.new_runtime_error(other.to_string()),
        }
    }

    // ------------------------------------------------------------- input --

    #[pyfunction]
    fn key_down(key: String, vm: &VirtualMachine) -> PyResult<bool> {
        read(|k, app| k.api_key_down(app, &key)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn key_pressed(key: String, vm: &VirtualMachine) -> PyResult<bool> {
        read(|k, app| k.api_key_pressed(app, &key)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn key_released(key: String, vm: &VirtualMachine) -> PyResult<bool> {
        read(|k, app| k.api_key_released(app, &key)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn text_input(vm: &VirtualMachine) -> PyResult<String> {
        read(|k, app| k.api_text_input(app)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn mouse_pos(vm: &VirtualMachine) -> PyResult<(i32, i32)> {
        read(|k, app| k.api_mouse_pos(app)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn mouse_button_down(button: String, vm: &VirtualMachine) -> PyResult<bool> {
        read(|k, app| k.api_mouse_button_down(app, &button)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn mouse_button_pressed(button: String, vm: &VirtualMachine) -> PyResult<bool> {
        read(|k, app| k.api_mouse_button_pressed(app, &button)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn mouse_button_released(button: String, vm: &VirtualMachine) -> PyResult<bool> {
        read(|k, app| k.api_mouse_button_released(app, &button)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn mouse_wheel(vm: &VirtualMachine) -> PyResult<f64> {
        read(|k, app| k.api_mouse_wheel(app)).ok_or_else(|| detached(vm))
    }

    // -------------------------------------------------------------- time --

    #[pyfunction]
    fn now_unix(vm: &VirtualMachine) -> PyResult<u64> {
        read(|k, _| k.api_now_unix()).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn now_iso8601(vm: &VirtualMachine) -> PyResult<String> {
        read(|k, _| k.api_now_iso8601()).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn uptime_ms(vm: &VirtualMachine) -> PyResult<u64> {
        read(|k, _| k.api_uptime_ms()).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn frame_count(vm: &VirtualMachine) -> PyResult<u64> {
        read(|k, _| k.api_frame_count()).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn delta_time(vm: &VirtualMachine) -> PyResult<f64> {
        read(|k, _| k.api_delta_time()).ok_or_else(|| detached(vm))
    }

    /// Skip `frames` ticks. RetrOS has no blocking sleep in any language: it would stall
    /// the single frame loop and freeze the whole desktop, not just this app.
    #[pyfunction]
    fn sleep_frames(frames: u64, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_sleep_frames(app, frames)).ok_or_else(|| detached(vm))
    }

    // ------------------------------------------------------------ random --

    #[pyfunction]
    fn rand_seed(seed: u64, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_rand_seed(app, seed)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn rand_int(min: i64, max: i64, vm: &VirtualMachine) -> PyResult<i64> {
        write(|k, app| k.api_rand_int(app, min, max)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn rand_float(vm: &VirtualMachine) -> PyResult<f64> {
        write(|k, app| k.api_rand_float(app)).ok_or_else(|| detached(vm))
    }

    // ----------------------------------------------------------- display --

    #[pyfunction]
    fn clear(color: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_clear(app, color))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn draw_pixel(x: i32, y: i32, color: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_draw_pixel(app, x, y, color))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn draw_rect(
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        color: u32,
        filled: rustpython_vm::function::OptionalArg<bool>,
        vm: &VirtualMachine,
    ) -> PyResult<()> {
        let filled = filled.unwrap_or(true);
        write(|k, app| k.api_draw_rect(app, x, y, w, h, color, filled))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn draw_line(x0: i32, y0: i32, x1: i32, y1: i32, color: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_draw_line(app, x0, y0, x1, y1, color))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn draw_text(x: i32, y: i32, text: String, color: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_draw_text(app, x, y, &text, color))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn draw_sprite(x: i32, y: i32, sprite: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_draw_sprite(app, x, y, sprite))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn load_sprite(path: String, vm: &VirtualMachine) -> PyResult<u32> {
        write(|k, app| k.api_load_sprite(app, &path))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn sprite_size(sprite: u32, vm: &VirtualMachine) -> PyResult<(u32, u32)> {
        read(|k, app| k.api_sprite_size(app, sprite))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn text_size(text: String, vm: &VirtualMachine) -> PyResult<(u32, u32)> {
        read(|k, _| k.api_text_size(&text)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn screen_size(vm: &VirtualMachine) -> PyResult<(u32, u32)> {
        read(|k, _| k.api_screen_size()).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn window_id(vm: &VirtualMachine) -> PyResult<u32> {
        read(|k, app| k.api_window_id(app)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn window_size(vm: &VirtualMachine) -> PyResult<(u32, u32)> {
        read(|k, app| k.api_window_size(app))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    // ------------------------------------------------------------ window --

    #[pyfunction]
    fn set_title(title: String, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_set_title(app, &title))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn resize(w: u32, h: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_resize(app, w, h))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn request_focus(vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_request_focus(app))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn close(vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_close(app)).ok_or_else(|| detached(vm))
    }

    // -------------------------------------------------------- filesystem --

    #[pyfunction]
    fn fs_read(path: String, vm: &VirtualMachine) -> PyResult<PyObjectRef> {
        let bytes = read(|k, app| k.api_fs_read(app, &path))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))?;
        Ok(vm.ctx.new_bytes(bytes).into())
    }

    /// Accepts `str` or `bytes`, so scripts do not have to think about encoding.
    #[pyfunction]
    fn fs_write(path: String, data: PyObjectRef, vm: &VirtualMachine) -> PyResult<()> {
        let bytes = if let Some(s) = data.downcast_ref::<rustpython_vm::builtins::PyStr>() {
            s.as_bytes().to_vec()
        } else if let Some(b) = data.downcast_ref::<PyBytes>() {
            b.as_bytes().to_vec()
        } else {
            return Err(vm.new_type_error("fs_write expects str or bytes".to_owned()));
        };
        read(|k, app| k.api_fs_write(app, &path, &bytes))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn fs_list(
        dir: rustpython_vm::function::OptionalArg<String>,
        vm: &VirtualMachine,
    ) -> PyResult<Vec<PyObjectRef>> {
        let dir = dir.unwrap_or_default();
        let entries = read(|k, app| k.api_fs_list(app, &dir))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))?;

        entries
            .into_iter()
            .map(|e| {
                let dict = vm.ctx.new_dict();
                dict.set_item("name", vm.ctx.new_str(e.name).into(), vm)?;
                dict.set_item("is_dir", vm.ctx.new_bool(e.is_dir).into(), vm)?;
                dict.set_item("size", vm.ctx.new_int(e.size).into(), vm)?;
                Ok(dict.into())
            })
            .collect()
    }

    #[pyfunction]
    fn fs_delete(path: String, vm: &VirtualMachine) -> PyResult<()> {
        read(|k, app| k.api_fs_delete(app, &path))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn fs_exists(path: String, vm: &VirtualMachine) -> PyResult<bool> {
        read(|k, app| k.api_fs_exists(app, &path)).ok_or_else(|| detached(vm))
    }

    // ------------------------------------------------------------ memory --

    #[pyfunction]
    fn mem_get(key: String, vm: &VirtualMachine) -> PyResult<Option<String>> {
        read(|k, app| k.api_mem_get(app, &key)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn mem_set(key: String, value: String, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_mem_set(app, &key, &value))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn mem_keys(vm: &VirtualMachine) -> PyResult<Vec<PyObjectRef>> {
        let keys = read(|k, app| k.api_mem_keys(app)).ok_or_else(|| detached(vm))?;
        Ok(keys.into_iter().map(|k| vm.ctx.new_str(k).into()).collect())
    }

    #[pyfunction]
    fn mem_get_shared(key: String, vm: &VirtualMachine) -> PyResult<Option<String>> {
        read(|k, _| k.api_mem_get_shared(&key)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn mem_set_shared(key: String, value: String, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_mem_set_shared(app, &key, &value))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn mem_shared_keys(vm: &VirtualMachine) -> PyResult<Vec<PyObjectRef>> {
        let keys = read(|k, _| k.api_mem_shared_keys()).ok_or_else(|| detached(vm))?;
        Ok(keys.into_iter().map(|k| vm.ctx.new_str(k).into()).collect())
    }

    // ------------------------------------------------------------ system --

    #[pyfunction]
    fn list_packages(vm: &VirtualMachine) -> PyResult<Vec<PyObjectRef>> {
        let packages = read(|k, _| k.api_list_packages()).ok_or_else(|| detached(vm))?;
        packages
            .into_iter()
            .map(|p| {
                let dict = vm.ctx.new_dict();
                dict.set_item("id", vm.ctx.new_str(p.id).into(), vm)?;
                dict.set_item("name", vm.ctx.new_str(p.name).into(), vm)?;
                dict.set_item("version", vm.ctx.new_str(p.version).into(), vm)?;
                dict.set_item("kind", vm.ctx.new_str(p.kind).into(), vm)?;
                dict.set_item("core", vm.ctx.new_bool(p.core).into(), vm)?;
                dict.set_item("running", vm.ctx.new_bool(p.running).into(), vm)?;
                Ok(dict.into())
            })
            .collect()
    }

    #[pyfunction]
    fn launch_package(
        id: String,
        args: rustpython_vm::function::OptionalArg<String>,
        vm: &VirtualMachine,
    ) -> PyResult<()> {
        let args = args.unwrap_or_default();
        write(|k, app| k.api_launch_package(app, &id, &args))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn rospm(args: Vec<String>, vm: &VirtualMachine) -> PyResult<String> {
        write(|k, app| k.api_rospm(app, &args))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn args(vm: &VirtualMachine) -> PyResult<String> {
        read(|k, app| k.api_args(app)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn package_id(vm: &VirtualMachine) -> PyResult<String> {
        read(|k, app| k.api_package_id(app)).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn exit(vm: &VirtualMachine) -> PyResult<()> {
        write(|k, _| k.api_exit()).ok_or_else(|| detached(vm))
    }

    #[pyfunction]
    fn log(message: String, vm: &VirtualMachine) -> PyResult<()> {
        read(|k, app| k.api_log(app, &message)).ok_or_else(|| detached(vm))
    }

    // ------------------------------------------- window management (§5) --

    #[pyfunction]
    fn win_list(vm: &VirtualMachine) -> PyResult<Vec<PyObjectRef>> {
        let windows = read(|k, app| k.api_win_list(app))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))?;
        windows
            .into_iter()
            .map(|w| {
                let dict = vm.ctx.new_dict();
                dict.set_item("id", vm.ctx.new_int(w.id).into(), vm)?;
                dict.set_item("x", vm.ctx.new_int(w.x).into(), vm)?;
                dict.set_item("y", vm.ctx.new_int(w.y).into(), vm)?;
                dict.set_item("w", vm.ctx.new_int(w.w).into(), vm)?;
                dict.set_item("h", vm.ctx.new_int(w.h).into(), vm)?;
                dict.set_item("focused", vm.ctx.new_bool(w.focused).into(), vm)?;
                dict.set_item("visible", vm.ctx.new_bool(w.visible).into(), vm)?;
                Ok(dict.into())
            })
            .collect()
    }

    #[pyfunction]
    fn win_title(window: u32, vm: &VirtualMachine) -> PyResult<String> {
        read(|k, app| k.api_win_title(app, window))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_package(window: u32, vm: &VirtualMachine) -> PyResult<String> {
        read(|k, app| k.api_win_package(app, window))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_move(window: u32, x: i32, y: i32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_win_move(app, window, x, y))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_resize(window: u32, w: u32, h: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_win_resize(app, window, w, h))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_raise(window: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_win_raise(app, window))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_lower(window: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_win_lower(app, window))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_focus(window: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_win_focus(app, window))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_set_visible(window: u32, visible: bool, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_win_set_visible(app, window, visible))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_close(window: u32, vm: &VirtualMachine) -> PyResult<()> {
        write(|k, app| k.api_win_close(app, window))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_focused(vm: &VirtualMachine) -> PyResult<u32> {
        read(|k, app| k.api_win_focused(app))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn win_at(x: i32, y: i32, vm: &VirtualMachine) -> PyResult<u32> {
        read(|k, app| k.api_win_at(app, x, y))
            .ok_or_else(|| detached(vm))?
            .map_err(|e| api_err(vm, e))
    }

    #[pyfunction]
    fn chrome_metrics(vm: &VirtualMachine) -> PyResult<(u32, u32)> {
        read(|k, _| k.api_chrome_metrics()).ok_or_else(|| detached(vm))
    }

    // ------------------------------------------------------------ colors --

    #[pyfunction]
    fn rgb(r: u32, g: u32, b: u32) -> u32 {
        0xFF00_0000 | ((r & 0xFF) << 16) | ((g & 0xFF) << 8) | (b & 0xFF)
    }

    #[pyfunction]
    fn rgba(r: u32, g: u32, b: u32, a: u32) -> u32 {
        ((a & 0xFF) << 24) | ((r & 0xFF) << 16) | ((g & 0xFF) << 8) | (b & 0xFF)
    }
}
