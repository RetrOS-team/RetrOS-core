//! WASM binding: host functions imported by Rust apps (plans.md §3.8, §5.1).
//!
//! Same rule as the other two bindings — every function here is an adapter over the
//! canonical implementation in `api/mod.rs`, never a place for behaviour.
//!
//! # Passing values across the boundary
//!
//! wasm only speaks numbers, so:
//!   * text going *in* is a `(ptr, len)` pair pointing into the app's linear memory;
//!   * values coming *back* are written into a buffer the app supplies as `(out, cap)`.
//!     The return value is the number of bytes written, or — when the buffer was too
//!     small — the number of bytes needed, so the app can retry with a bigger one. This
//!     keeps the host from having to allocate inside the guest.
//!   * `-1` means the call failed.
//!
//! `retros-sdk` wraps all of that; app authors never see it.

use anyhow::Result;
use wasmtime::{Caller, Extern, Linker, Memory};

use crate::runtime::{AppId, KernelRef};

/// What each app's `Store` carries.
pub struct HostCtx {
    pub kernel: KernelRef,
    pub app: AppId,
}

const ERR: i32 = -1;

fn memory_of(caller: &mut Caller<'_, HostCtx>) -> Option<Memory> {
    match caller.get_export("memory") {
        Some(Extern::Memory(m)) => Some(m),
        _ => None,
    }
}

/// Read a UTF-8 string out of the guest. Invalid UTF-8 is replaced rather than fatal.
fn read_str(caller: &mut Caller<'_, HostCtx>, ptr: i32, len: i32) -> Option<String> {
    if len < 0 {
        return None;
    }
    let memory = memory_of(caller)?;
    let mut bytes = vec![0u8; len as usize];
    memory.read(&mut *caller, ptr as usize, &mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

fn read_bytes(caller: &mut Caller<'_, HostCtx>, ptr: i32, len: i32) -> Option<Vec<u8>> {
    if len < 0 {
        return None;
    }
    let memory = memory_of(caller)?;
    let mut bytes = vec![0u8; len as usize];
    memory.read(&mut *caller, ptr as usize, &mut bytes).ok()?;
    Some(bytes)
}

/// Write `data` into the guest buffer, or report how much room it needs.
fn write_out(caller: &mut Caller<'_, HostCtx>, out: i32, cap: i32, data: &[u8]) -> i32 {
    if cap < 0 {
        return ERR;
    }
    if data.len() > cap as usize {
        // Not an error: the app will call again with a buffer this size.
        return data.len() as i32;
    }
    let Some(memory) = memory_of(caller) else { return ERR };
    match memory.write(&mut *caller, out as usize, data) {
        Ok(()) => data.len() as i32,
        Err(_) => ERR,
    }
}

/// Register every host function on a linker shared by all wasm apps.
///
/// The linker is built once; per-app state lives in each `Store`'s [`HostCtx`], which is
/// what lets one set of closures serve every app without re-registration.
pub fn install(linker: &mut Linker<HostCtx>) -> Result<()> {
    // Shorthands. `k!` borrows the kernel for a read, `km!` for a write.
    macro_rules! k {
        ($caller:ident) => {
            $caller.data().kernel.clone()
        };
    }

    // ---------------------------------------------------------------- input --

    macro_rules! key_query {
        ($name:literal, $method:ident) => {
            linker.func_wrap(
                "retros",
                $name,
                |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| -> i32 {
                    let Some(key) = read_str(&mut caller, ptr, len) else { return 0 };
                    let app = caller.data().app;
                    let kernel = k!(caller);
                    let answer = kernel.borrow().$method(app, &key);
                    answer as i32
                },
            )?;
        };
    }
    key_query!("key_down", api_key_down);
    key_query!("key_pressed", api_key_pressed);
    key_query!("key_released", api_key_released);
    key_query!("mouse_button_down", api_mouse_button_down);
    key_query!("mouse_button_pressed", api_mouse_button_pressed);
    key_query!("mouse_button_released", api_mouse_button_released);

    linker.func_wrap(
        "retros",
        "text_input",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let text = k!(caller).borrow().api_text_input(app);
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;

    linker.func_wrap("retros", "mouse_x", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_mouse_pos(app).0
    })?;
    linker.func_wrap("retros", "mouse_y", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_mouse_pos(app).1
    })?;
    linker.func_wrap("retros", "mouse_wheel", |caller: Caller<'_, HostCtx>| -> f64 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_mouse_wheel(app)
    })?;

    // ----------------------------------------------------------------- time --

    linker.func_wrap("retros", "now_unix", |caller: Caller<'_, HostCtx>| -> i64 {
        caller.data().kernel.borrow().api_now_unix() as i64
    })?;
    linker.func_wrap(
        "retros",
        "now_iso8601",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let text = k!(caller).borrow().api_now_iso8601();
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap("retros", "uptime_ms", |caller: Caller<'_, HostCtx>| -> i64 {
        caller.data().kernel.borrow().api_uptime_ms() as i64
    })?;
    linker.func_wrap("retros", "frame_count", |caller: Caller<'_, HostCtx>| -> i64 {
        caller.data().kernel.borrow().api_frame_count() as i64
    })?;
    linker.func_wrap("retros", "delta_time", |caller: Caller<'_, HostCtx>| -> f64 {
        caller.data().kernel.borrow().api_delta_time()
    })?;
    linker.func_wrap(
        "retros",
        "sleep_frames",
        |caller: Caller<'_, HostCtx>, frames: i64| {
            let app = caller.data().app;
            caller.data().kernel.borrow_mut().api_sleep_frames(app, frames.max(0) as u64);
        },
    )?;

    // --------------------------------------------------------------- random --

    linker.func_wrap("retros", "rand_seed", |caller: Caller<'_, HostCtx>, seed: i64| {
        let app = caller.data().app;
        caller.data().kernel.borrow_mut().api_rand_seed(app, seed as u64);
    })?;
    linker.func_wrap(
        "retros",
        "rand_int",
        |caller: Caller<'_, HostCtx>, min: i64, max: i64| -> i64 {
            let app = caller.data().app;
            caller.data().kernel.borrow_mut().api_rand_int(app, min, max)
        },
    )?;
    linker.func_wrap("retros", "rand_float", |caller: Caller<'_, HostCtx>| -> f64 {
        let app = caller.data().app;
        caller.data().kernel.borrow_mut().api_rand_float(app)
    })?;

    // -------------------------------------------------------------- display --

    linker.func_wrap("retros", "clear", |caller: Caller<'_, HostCtx>, color: i32| {
        let app = caller.data().app;
        let _ = caller.data().kernel.borrow_mut().api_clear(app, color as u32);
    })?;
    linker.func_wrap(
        "retros",
        "draw_pixel",
        |caller: Caller<'_, HostCtx>, x: i32, y: i32, color: i32| {
            let app = caller.data().app;
            let _ = caller.data().kernel.borrow_mut().api_draw_pixel(app, x, y, color as u32);
        },
    )?;
    linker.func_wrap(
        "retros",
        "draw_rect",
        |caller: Caller<'_, HostCtx>, x: i32, y: i32, w: i32, h: i32, color: i32, filled: i32| {
            let app = caller.data().app;
            let _ = caller
                .data()
                .kernel
                .borrow_mut()
                .api_draw_rect(app, x, y, w, h, color as u32, filled != 0);
        },
    )?;
    linker.func_wrap(
        "retros",
        "draw_line",
        |caller: Caller<'_, HostCtx>, x0: i32, y0: i32, x1: i32, y1: i32, color: i32| {
            let app = caller.data().app;
            let _ = caller
                .data()
                .kernel
                .borrow_mut()
                .api_draw_line(app, x0, y0, x1, y1, color as u32);
        },
    )?;
    linker.func_wrap(
        "retros",
        "draw_text",
        |mut caller: Caller<'_, HostCtx>, x: i32, y: i32, ptr: i32, len: i32, color: i32| {
            let Some(text) = read_str(&mut caller, ptr, len) else { return };
            let app = caller.data().app;
            let _ = caller.data().kernel.borrow_mut().api_draw_text(app, x, y, &text, color as u32);
        },
    )?;
    linker.func_wrap(
        "retros",
        "draw_sprite",
        |caller: Caller<'_, HostCtx>, x: i32, y: i32, sprite: i32| {
            let app = caller.data().app;
            let _ = caller.data().kernel.borrow_mut().api_draw_sprite(app, x, y, sprite.max(0) as u32);
        },
    )?;
    linker.func_wrap(
        "retros",
        "load_sprite",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| -> i32 {
            let Some(path) = read_str(&mut caller, ptr, len) else { return ERR };
            let app = caller.data().app;
            match caller.data().kernel.borrow_mut().api_load_sprite(app, &path) {
                Ok(id) => id as i32,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap("retros", "sprite_width", |caller: Caller<'_, HostCtx>, s: i32| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_sprite_size(app, s.max(0) as u32).map_or(ERR, |(w, _)| w as i32)
    })?;
    linker.func_wrap("retros", "sprite_height", |caller: Caller<'_, HostCtx>, s: i32| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_sprite_size(app, s.max(0) as u32).map_or(ERR, |(_, h)| h as i32)
    })?;
    linker.func_wrap(
        "retros",
        "text_width",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| -> i32 {
            let Some(text) = read_str(&mut caller, ptr, len) else { return 0 };
            k!(caller).borrow().api_text_size(&text).0 as i32
        },
    )?;
    linker.func_wrap(
        "retros",
        "text_height",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| -> i32 {
            let Some(text) = read_str(&mut caller, ptr, len) else { return 0 };
            k!(caller).borrow().api_text_size(&text).1 as i32
        },
    )?;
    linker.func_wrap("retros", "screen_width", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_screen_size().0 as i32
    })?;
    linker.func_wrap("retros", "screen_height", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_screen_size().1 as i32
    })?;
    linker.func_wrap("retros", "window_width", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_window_size(app).map_or(0, |(w, _)| w as i32)
    })?;
    linker.func_wrap("retros", "window_height", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_window_size(app).map_or(0, |(_, h)| h as i32)
    })?;
    linker.func_wrap("retros", "window_id", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_window_id(app) as i32
    })?;

    // ------------------------------------------------ clipping and layering --
    //
    // These report failure rather than swallowing it like the `draw_*` calls: a clip
    // stack that is too deep and a layer above the ceiling are both mistakes in the app,
    // and an author who is not told will spend the afternoon wondering why nothing drew.

    linker.func_wrap(
        "retros",
        "clip_push",
        |caller: Caller<'_, HostCtx>, x: i32, y: i32, w: i32, h: i32| -> i32 {
            let app = caller.data().app;
            match caller.data().kernel.borrow_mut().api_clip_push(
                app,
                x,
                y,
                w.max(0) as u32,
                h.max(0) as u32,
            ) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap("retros", "clip_pop", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        match caller.data().kernel.borrow_mut().api_clip_pop(app) {
            Ok(()) => 0,
            Err(_) => ERR,
        }
    })?;
    linker.func_wrap("retros", "clip_reset", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        match caller.data().kernel.borrow_mut().api_clip_reset(app) {
            Ok(()) => 0,
            Err(_) => ERR,
        }
    })?;

    // Four accessors rather than one packed return, the same way `work_area` is split
    // and unlike `win_hit_test`: the clip is this app's own state and only this app's own
    // calls move it, so four reads cannot disagree with each other the way a hit test and
    // a second hit test can.
    linker.func_wrap("retros", "clip_x", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_clip_rect(app).0
    })?;
    linker.func_wrap("retros", "clip_y", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_clip_rect(app).1
    })?;
    linker.func_wrap("retros", "clip_w", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_clip_rect(app).2 as i32
    })?;
    linker.func_wrap("retros", "clip_h", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_clip_rect(app).3 as i32
    })?;

    linker.func_wrap("retros", "layer", |caller: Caller<'_, HostCtx>, n: i32| -> i32 {
        let app = caller.data().app;
        match caller.data().kernel.borrow_mut().api_layer(app, n.max(0) as u32) {
            Ok(()) => 0,
            Err(_) => ERR,
        }
    })?;
    linker.func_wrap("retros", "current_layer", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_current_layer(app) as i32
    })?;

    // ---------------------------------------------------------------- power --
    //
    // Both need `permissions.power`, and both only take effect once the tick returns.

    linker.func_wrap("retros", "shutdown", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        match caller.data().kernel.borrow_mut().api_shutdown(app) {
            Ok(()) => 0,
            Err(_) => ERR,
        }
    })?;
    linker.func_wrap("retros", "reboot", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        match caller.data().kernel.borrow_mut().api_reboot(app) {
            Ok(()) => 0,
            Err(_) => ERR,
        }
    })?;

    // --------------------------------------------------------- host handoff --
    //
    // Both need `permissions.host_open`.

    linker.func_wrap(
        "retros",
        "host_open",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| -> i32 {
            let Some(path) = read_str(&mut caller, ptr, len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow().api_host_open(app, &path) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "host_path",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32, out: i32, cap: i32| -> i32 {
            let Some(path) = read_str(&mut caller, ptr, len) else { return ERR };
            let app = caller.data().app;
            let real = match k!(caller).borrow().api_host_path(app, &path) {
                Ok(p) => p,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, real.as_bytes())
        },
    )?;

    // --------------------------------------------------------------- window --

    linker.func_wrap(
        "retros",
        "set_title",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| {
            let Some(title) = read_str(&mut caller, ptr, len) else { return };
            let app = caller.data().app;
            let _ = caller.data().kernel.borrow_mut().api_set_title(app, &title);
        },
    )?;
    linker.func_wrap("retros", "resize", |caller: Caller<'_, HostCtx>, w: i32, h: i32| {
        let app = caller.data().app;
        let _ = caller
            .data()
            .kernel
            .borrow_mut()
            .api_resize(app, w.max(1) as u32, h.max(1) as u32);
    })?;
    linker.func_wrap("retros", "request_focus", |caller: Caller<'_, HostCtx>| {
        let app = caller.data().app;
        let _ = caller.data().kernel.borrow_mut().api_request_focus(app);
    })?;
    linker.func_wrap("retros", "close", |caller: Caller<'_, HostCtx>| {
        let app = caller.data().app;
        caller.data().kernel.borrow_mut().api_close(app);
    })?;
    linker.func_wrap("retros", "move_window", |caller: Caller<'_, HostCtx>, x: i32, y: i32| {
        let app = caller.data().app;
        let _ = caller.data().kernel.borrow_mut().api_move(app, x, y);
    })?;
    linker.func_wrap(
        "retros",
        "set_window_state",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| -> i32 {
            let Some(state) = read_str(&mut caller, ptr, len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_set_window_state(app, &state) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "window_state",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let state = match k!(caller).borrow().api_window_state(app) {
                Ok(s) => s,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, state.as_bytes())
        },
    )?;

    // Four accessors rather than one packed return, the same way `screen_width` and
    // `screen_height` are split: wasm functions return a single scalar.
    linker.func_wrap("retros", "work_area_x", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_work_area().0
    })?;
    linker.func_wrap("retros", "work_area_y", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_work_area().1
    })?;
    linker.func_wrap("retros", "work_area_w", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_work_area().2 as i32
    })?;
    linker.func_wrap("retros", "work_area_h", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_work_area().3 as i32
    })?;

    // ------------------------------------------------------ direct to screen --
    //
    // Unlike the `draw_*` calls these report failure, because the only way they fail is a
    // missing `direct_screen` permission and an app author needs to be told that.

    linker.func_wrap(
        "retros",
        "screen_pixel",
        |caller: Caller<'_, HostCtx>, x: i32, y: i32, color: i32| -> i32 {
            let app = caller.data().app;
            match caller.data().kernel.borrow_mut().api_screen_pixel(app, x, y, color as u32) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "screen_rect",
        |caller: Caller<'_, HostCtx>,
         x: i32,
         y: i32,
         w: i32,
         h: i32,
         color: i32,
         filled: i32|
         -> i32 {
            let app = caller.data().app;
            match caller
                .data()
                .kernel
                .borrow_mut()
                .api_screen_rect(app, x, y, w, h, color as u32, filled != 0)
            {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "screen_line",
        |caller: Caller<'_, HostCtx>, x0: i32, y0: i32, x1: i32, y1: i32, color: i32| -> i32 {
            let app = caller.data().app;
            match caller
                .data()
                .kernel
                .borrow_mut()
                .api_screen_line(app, x0, y0, x1, y1, color as u32)
            {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "screen_text",
        |mut caller: Caller<'_, HostCtx>, x: i32, y: i32, ptr: i32, len: i32, color: i32| -> i32 {
            let Some(text) = read_str(&mut caller, ptr, len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_screen_text(app, x, y, &text, color as u32) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "screen_sprite",
        |caller: Caller<'_, HostCtx>, sprite: i32, x: i32, y: i32| -> i32 {
            let app = caller.data().app;
            match caller
                .data()
                .kernel
                .borrow_mut()
                .api_screen_sprite(app, sprite.max(0) as u32, x, y)
            {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;

    // ----------------------------------------------------------- filesystem --

    linker.func_wrap(
        "retros",
        "fs_read",
        |mut caller: Caller<'_, HostCtx>, path: i32, path_len: i32, out: i32, cap: i32| -> i32 {
            let Some(path) = read_str(&mut caller, path, path_len) else { return ERR };
            let app = caller.data().app;
            let data = match k!(caller).borrow().api_fs_read(app, &path) {
                Ok(d) => d,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, &data)
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_write",
        |mut caller: Caller<'_, HostCtx>, path: i32, path_len: i32, data: i32, data_len: i32| -> i32 {
            let Some(path) = read_str(&mut caller, path, path_len) else { return ERR };
            let Some(bytes) = read_bytes(&mut caller, data, data_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow().api_fs_write(app, &path, &bytes) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_list",
        |mut caller: Caller<'_, HostCtx>, dir: i32, dir_len: i32, out: i32, cap: i32| -> i32 {
            let Some(dir) = read_str(&mut caller, dir, dir_len) else { return ERR };
            let app = caller.data().app;
            let entries = match k!(caller).borrow().api_fs_list(app, &dir) {
                Ok(e) => e,
                Err(_) => return ERR,
            };
            // One entry per line: name \t is_dir \t size.
            let mut text = String::new();
            for e in entries {
                // Same four fields as fs_stat: a file manager showing a date column
                // should not have to stat every row it just listed.
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\n",
                    e.name, e.is_dir as u8, e.size, e.modified
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_delete",
        |mut caller: Caller<'_, HostCtx>, path: i32, path_len: i32| -> i32 {
            let Some(path) = read_str(&mut caller, path, path_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow().api_fs_delete(app, &path) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_exists",
        |mut caller: Caller<'_, HostCtx>, path: i32, path_len: i32| -> i32 {
            let Some(path) = read_str(&mut caller, path, path_len) else { return 0 };
            let app = caller.data().app;
            k!(caller).borrow().api_fs_exists(app, &path) as i32
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_mkdir",
        |mut caller: Caller<'_, HostCtx>, path: i32, path_len: i32| -> i32 {
            let Some(path) = read_str(&mut caller, path, path_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow().api_fs_mkdir(app, &path) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_rename",
        |mut caller: Caller<'_, HostCtx>, from: i32, from_len: i32, to: i32, to_len: i32| -> i32 {
            let Some(from) = read_str(&mut caller, from, from_len) else { return ERR };
            let Some(to) = read_str(&mut caller, to, to_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow().api_fs_rename(app, &from, &to) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_copy",
        |mut caller: Caller<'_, HostCtx>, from: i32, from_len: i32, to: i32, to_len: i32| -> i32 {
            let Some(from) = read_str(&mut caller, from, from_len) else { return ERR };
            let Some(to) = read_str(&mut caller, to, to_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow().api_fs_copy(app, &from, &to) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "fs_stat",
        |mut caller: Caller<'_, HostCtx>, path: i32, path_len: i32, out: i32, cap: i32| -> i32 {
            let Some(path) = read_str(&mut caller, path, path_len) else { return ERR };
            let app = caller.data().app;
            // A missing path is ERR like any other failure; `fs_exists` answers the
            // "is it there" question without one.
            let entry = match k!(caller).borrow().api_fs_stat(app, &path) {
                Ok(Some(e)) => e,
                _ => return ERR,
            };
            let text =
                format!("{}\t{}\t{}\t{}", entry.name, entry.is_dir as u8, entry.size, entry.modified);
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;

    // --------------------------------------------------------------- memory --

    linker.func_wrap(
        "retros",
        "mem_get",
        |mut caller: Caller<'_, HostCtx>, key: i32, key_len: i32, out: i32, cap: i32| -> i32 {
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let app = caller.data().app;
            let Some(value) = k!(caller).borrow().api_mem_get(app, &key) else { return ERR };
            write_out(&mut caller, out, cap, value.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "mem_set",
        |mut caller: Caller<'_, HostCtx>, key: i32, key_len: i32, value: i32, value_len: i32| -> i32 {
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let Some(value) = read_str(&mut caller, value, value_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_mem_set(app, &key, &value) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "mem_get_shared",
        |mut caller: Caller<'_, HostCtx>, key: i32, key_len: i32, out: i32, cap: i32| -> i32 {
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let Some(value) = k!(caller).borrow().api_mem_get_shared(&key) else { return ERR };
            write_out(&mut caller, out, cap, value.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "mem_set_shared",
        |mut caller: Caller<'_, HostCtx>, key: i32, key_len: i32, value: i32, value_len: i32| -> i32 {
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let Some(value) = read_str(&mut caller, value, value_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_mem_set_shared(app, &key, &value) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;

    // --------------------------------------------------------------- system --

    linker.func_wrap(
        "retros",
        "list_packages",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let packages = k!(caller).borrow().api_list_packages();
            let mut text = String::new();
            for p in packages {
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\n",
                    p.id, p.name, p.version, p.kind, p.core as u8, p.running as u8
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "launch_package",
        |mut caller: Caller<'_, HostCtx>, id: i32, id_len: i32, args: i32, args_len: i32| -> i32 {
            let Some(id) = read_str(&mut caller, id, id_len) else { return ERR };
            let Some(args) = read_str(&mut caller, args, args_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_launch_package(app, &id, &args) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "rospm",
        |mut caller: Caller<'_, HostCtx>, argv: i32, argv_len: i32, out: i32, cap: i32| -> i32 {
            // argv arrives as newline-separated arguments; still a real argv on the far
            // side, so no shell is involved.
            let Some(joined) = read_str(&mut caller, argv, argv_len) else { return ERR };
            let args: Vec<String> =
                joined.lines().filter(|a| !a.is_empty()).map(str::to_owned).collect();
            let app = caller.data().app;
            let output = match k!(caller).borrow_mut().api_rospm(app, &args) {
                Ok(text) => text,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, output.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "args",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let args = k!(caller).borrow().api_args(app);
            write_out(&mut caller, out, cap, args.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "package_id",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let id = k!(caller).borrow().api_package_id(app);
            write_out(&mut caller, out, cap, id.as_bytes())
        },
    )?;
    linker.func_wrap("retros", "exit", |caller: Caller<'_, HostCtx>| {
        let app = caller.data().app;
        caller.data().kernel.borrow_mut().api_exit(app);
    })?;
    linker.func_wrap(
        "retros",
        "log",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| {
            let Some(message) = read_str(&mut caller, ptr, len) else { return };
            let app = caller.data().app;
            k!(caller).borrow().api_log(app, &message);
        },
    )?;

    // ------------------------------------------------------------- settings --

    linker.func_wrap(
        "retros",
        "setting",
        |mut caller: Caller<'_, HostCtx>, key: i32, key_len: i32, out: i32, cap: i32| -> i32 {
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let app = caller.data().app;
            let value = match k!(caller).borrow_mut().api_setting(app, &key) {
                Ok(v) => v,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, value.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "setting_set",
        |mut caller: Caller<'_, HostCtx>,
         key: i32,
         key_len: i32,
         value: i32,
         value_len: i32,
         out: i32,
         cap: i32|
         -> i32 {
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let Some(value) = read_str(&mut caller, value, value_len) else { return ERR };
            let app = caller.data().app;
            // The stored value comes back: the schema may have clamped or normalised it.
            let stored = match k!(caller).borrow_mut().api_setting_set(app, &key, &value) {
                Ok(v) => v,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, stored.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "settings_get",
        |mut caller: Caller<'_, HostCtx>,
         package: i32,
         package_len: i32,
         key: i32,
         key_len: i32,
         out: i32,
         cap: i32|
         -> i32 {
            let Some(package) = read_str(&mut caller, package, package_len) else { return ERR };
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let value = match k!(caller).borrow_mut().api_settings_get(&package, &key) {
                Ok(v) => v,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, value.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "settings_set",
        |mut caller: Caller<'_, HostCtx>,
         package: i32,
         package_len: i32,
         key: i32,
         key_len: i32,
         value: i32,
         value_len: i32,
         out: i32,
         cap: i32|
         -> i32 {
            let Some(package) = read_str(&mut caller, package, package_len) else { return ERR };
            let Some(key) = read_str(&mut caller, key, key_len) else { return ERR };
            let Some(value) = read_str(&mut caller, value, value_len) else { return ERR };
            let app = caller.data().app;
            let stored = match k!(caller).borrow_mut().api_settings_set(app, &package, &key, &value)
            {
                Ok(v) => v,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, stored.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "settings_pages",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let pages = k!(caller).borrow().api_settings_pages();
            let mut text = String::new();
            for p in pages {
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\n",
                    p.package, p.title, p.category, p.parent, p.option_count
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "settings_options",
        |mut caller: Caller<'_, HostCtx>, package: i32, package_len: i32, out: i32, cap: i32| -> i32 {
            let Some(package) = read_str(&mut caller, package, package_len) else { return ERR };
            let options = match k!(caller).borrow_mut().api_settings_options(&package) {
                Ok(o) => o,
                Err(_) => return ERR,
            };
            let mut text = String::new();
            for o in options {
                // `choices` is a list inside a row, so it needs a third separator: unit
                // separator, which tab and newline delimited text never contains.
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    o.key,
                    o.label,
                    o.kind,
                    o.value,
                    o.default,
                    o.help,
                    o.min,
                    o.max,
                    o.choices.join("\u{1f}")
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;

    // ----------------------------------------------------------- start menu --

    linker.func_wrap(
        "retros",
        "menu_entries",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let entries = k!(caller).borrow().api_menu_entries();
            let mut text = String::new();
            for e in entries {
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    e.id, e.name, e.comment, e.package, e.args, e.icon, e.category, e.subcategory
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "launch_entry",
        |mut caller: Caller<'_, HostCtx>, id: i32, id_len: i32| -> i32 {
            let Some(id) = read_str(&mut caller, id, id_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_launch_entry(app, &id) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;

    // ------------------------------------------------------------ clipboard --

    linker.func_wrap(
        "retros",
        "clipboard_get",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let text = k!(caller).borrow().api_clipboard_get();
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "clipboard_set",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| {
            let Some(text) = read_str(&mut caller, ptr, len) else { return };
            k!(caller).borrow_mut().api_clipboard_set(&text);
        },
    )?;

    // ------------------------------------------------------------ processes --

    linker.func_wrap(
        "retros",
        "list_apps",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let apps = match k!(caller).borrow().api_list_apps(app) {
                Ok(a) => a,
                Err(_) => return ERR,
            };
            let mut text = String::new();
            for a in apps {
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    a.id,
                    a.package,
                    a.name,
                    a.title,
                    a.language,
                    a.uptime_frames,
                    a.ticks,
                    a.tick_ms,
                    a.tick_ms_peak,
                    a.bytes,
                    a.window,
                    a.is_service as u8
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap("retros", "kill_app", |caller: Caller<'_, HostCtx>, target: i32| -> i32 {
        let app = caller.data().app;
        match caller.data().kernel.borrow_mut().api_kill_app(app, target.max(0) as u32) {
            Ok(()) => 0,
            Err(_) => ERR,
        }
    })?;
    linker.func_wrap(
        "retros",
        "kill_package",
        |mut caller: Caller<'_, HostCtx>, id: i32, id_len: i32| -> i32 {
            let Some(id) = read_str(&mut caller, id, id_len) else { return ERR };
            let app = caller.data().app;
            // The count comes back as the return value, so `pkill` can say how many it hit
            // without a second call to find out.
            match k!(caller).borrow_mut().api_kill_package(app, &id) {
                Ok(count) => count as i32,
                Err(_) => ERR,
            }
        },
    )?;

    // ------------------------------------------------------------- services --

    linker.func_wrap(
        "retros",
        "service_list",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let services = match k!(caller).borrow().api_service_list(app) {
                Ok(s) => s,
                Err(_) => return ERR,
            };
            let mut text = String::new();
            for s in services {
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    s.package,
                    s.description,
                    s.state,
                    s.enabled as u8,
                    s.restart,
                    s.restarts,
                    s.last_error
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "service_start",
        |mut caller: Caller<'_, HostCtx>, id: i32, id_len: i32| -> i32 {
            let Some(id) = read_str(&mut caller, id, id_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_service_start(app, &id) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "service_stop",
        |mut caller: Caller<'_, HostCtx>, id: i32, id_len: i32| -> i32 {
            let Some(id) = read_str(&mut caller, id, id_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_service_stop(app, &id) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "service_enable",
        |mut caller: Caller<'_, HostCtx>, id: i32, id_len: i32, enabled: i32| -> i32 {
            let Some(id) = read_str(&mut caller, id, id_len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_service_enable(app, &id, enabled != 0) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;

    // -------------------------------------------------------------- network --

    linker.func_wrap(
        "retros",
        "http_request",
        |mut caller: Caller<'_, HostCtx>,
         method: i32,
         method_len: i32,
         url: i32,
         url_len: i32,
         body: i32,
         body_len: i32,
         out: i32,
         cap: i32|
         -> i32 {
            let Some(method) = read_str(&mut caller, method, method_len) else { return ERR };
            let Some(url) = read_str(&mut caller, url, url_len) else { return ERR };
            let Some(body) = read_str(&mut caller, body, body_len) else { return ERR };
            let app = caller.data().app;
            let (status, response) =
                match k!(caller).borrow().api_http_request(app, &method, &url, &body) {
                    Ok(pair) => pair,
                    Err(_) => return ERR,
                };
            // Same shape as `win_hit_test`: a wasm function returns one scalar, so the
            // status and the body travel together as "<status>\t<body>" rather than
            // forcing the app to re-issue the request to learn the other half.
            let text = format!("{status}\t{response}");
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;

    // ---------------------------------------------------- window management --

    linker.func_wrap(
        "retros",
        "win_list",
        |mut caller: Caller<'_, HostCtx>, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let windows = match k!(caller).borrow().api_win_list(app) {
                Ok(w) => w,
                Err(_) => return ERR,
            };
            let mut text = String::new();
            for w in windows {
                text.push_str(&format!(
                    "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                    w.id,
                    w.x,
                    w.y,
                    w.w,
                    w.h,
                    w.focused as u8,
                    w.visible as u8,
                    w.state,
                    w.minimizable as u8,
                    w.maximizable as u8,
                    w.always_on_top as u8,
                    w.always_on_bottom as u8
                ));
            }
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "win_title",
        |mut caller: Caller<'_, HostCtx>, window: i32, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let title = match k!(caller).borrow().api_win_title(app, window.max(0) as u32) {
                Ok(t) => t,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, title.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "win_package",
        |mut caller: Caller<'_, HostCtx>, window: i32, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let id = match k!(caller).borrow().api_win_package(app, window.max(0) as u32) {
                Ok(t) => t,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, id.as_bytes())
        },
    )?;

    macro_rules! win_action {
        ($name:literal, |$k:ident, $app:ident, $win:ident $(, $arg:ident : $ty:ty)*| $body:expr) => {
            linker.func_wrap(
                "retros",
                $name,
                |caller: Caller<'_, HostCtx>, $win: i32 $(, $arg: $ty)*| -> i32 {
                    let $app = caller.data().app;
                    let kernel = caller.data().kernel.clone();
                    let mut $k = kernel.borrow_mut();
                    let $win = $win.max(0) as u32;
                    match $body {
                        Ok(()) => 0,
                        Err(_) => ERR,
                    }
                },
            )?;
        };
    }
    win_action!("win_move", |k, app, window, x: i32, y: i32| k.api_win_move(app, window, x, y));
    win_action!("win_resize", |k, app, window, w: i32, h: i32| k.api_win_resize(
        app,
        window,
        w.max(1) as u32,
        h.max(1) as u32
    ));
    win_action!("win_raise", |k, app, window| k.api_win_raise(app, window));
    win_action!("win_lower", |k, app, window| k.api_win_lower(app, window));
    win_action!("win_focus", |k, app, window| k.api_win_focus(app, window));
    win_action!("win_close", |k, app, window| k.api_win_close(app, window));
    win_action!("win_set_visible", |k, app, window, visible: i32| k.api_win_set_visible(
        app,
        window,
        visible != 0
    ));

    linker.func_wrap("retros", "win_focused", |caller: Caller<'_, HostCtx>| -> i32 {
        let app = caller.data().app;
        caller.data().kernel.borrow().api_win_focused(app).map_or(ERR, |id| id as i32)
    })?;
    linker.func_wrap(
        "retros",
        "win_at",
        |caller: Caller<'_, HostCtx>, x: i32, y: i32| -> i32 {
            let app = caller.data().app;
            caller.data().kernel.borrow().api_win_at(app, x, y).map_or(ERR, |id| id as i32)
        },
    )?;
    // Not a `win_action!`: that macro's first argument is a window id, and this one takes
    // a screen coordinate that may legitimately be negative.
    linker.func_wrap(
        "retros",
        "win_set_work_area",
        |caller: Caller<'_, HostCtx>, x: i32, y: i32, w: i32, h: i32| -> i32 {
            let app = caller.data().app;
            match caller.data().kernel.borrow_mut().api_win_set_work_area(
                app,
                x,
                y,
                w.max(1) as u32,
                h.max(1) as u32,
            ) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;

    linker.func_wrap(
        "retros",
        "win_set_state",
        |mut caller: Caller<'_, HostCtx>, window: i32, ptr: i32, len: i32| -> i32 {
            let Some(state) = read_str(&mut caller, ptr, len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_win_set_state(app, window.max(0) as u32, &state) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap(
        "retros",
        "win_state",
        |mut caller: Caller<'_, HostCtx>, window: i32, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let state = match k!(caller).borrow().api_win_state(app, window.max(0) as u32) {
                Ok(s) => s,
                Err(_) => return ERR,
            };
            write_out(&mut caller, out, cap, state.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "win_hit_test",
        |mut caller: Caller<'_, HostCtx>, x: i32, y: i32, out: i32, cap: i32| -> i32 {
            let app = caller.data().app;
            let (window, zone) = match k!(caller).borrow().api_win_hit_test(app, x, y) {
                Ok(hit) => hit,
                Err(_) => return ERR,
            };
            // A wasm function returns one scalar, and the id and the zone must describe the
            // same instant, so both travel in the buffer as "<id>\t<zone>" rather than
            // being split into two calls the way `mouse_x`/`mouse_y` are.
            let text = format!("{window}\t{zone}");
            write_out(&mut caller, out, cap, text.as_bytes())
        },
    )?;
    linker.func_wrap(
        "retros",
        "set_cursor",
        |mut caller: Caller<'_, HostCtx>, ptr: i32, len: i32| -> i32 {
            let Some(name) = read_str(&mut caller, ptr, len) else { return ERR };
            let app = caller.data().app;
            match k!(caller).borrow_mut().api_set_cursor(app, &name) {
                Ok(()) => 0,
                Err(_) => ERR,
            }
        },
    )?;
    linker.func_wrap("retros", "chrome_title_height", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_chrome_metrics().0 as i32
    })?;
    linker.func_wrap("retros", "chrome_border_width", |caller: Caller<'_, HostCtx>| -> i32 {
        caller.data().kernel.borrow().api_chrome_metrics().1 as i32
    })?;

    Ok(())
}
