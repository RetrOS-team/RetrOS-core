//! Lua binding: the `retros` global table (plans.md §3.8, §5.3).
//!
//! Every function here is a one-line adapter over the canonical implementation in
//! `api/mod.rs`. If a function in this file contains logic, that logic is in the wrong
//! place — it belongs on `Kernel`, where all three languages get it at once.

use mlua::{Lua, Result as LuaResult, Table, Value};

use crate::api::ApiError;
use crate::runtime::{AppId, KernelRef};

fn to_lua(e: ApiError) -> mlua::Error {
    mlua::Error::RuntimeError(e.to_string())
}

/// Install the `retros` table into a freshly created Lua state.
pub fn install(lua: &Lua, app: AppId, kernel: &KernelRef) -> LuaResult<()> {
    let t = lua.create_table()?;

    // Borrowing rule for every closure below: take the RefCell borrow, do the call, drop
    // it before returning. Never hold one across another Lua call.
    macro_rules! get {
        ($name:literal, |$k:ident, $($arg:ident : $ty:ty),*| $body:expr) => {{
            let kernel = kernel.clone();
            t.set($name, lua.create_function(move |_, ($($arg,)*): ($($ty,)*)| {
                let $k = kernel.borrow();
                Ok($body)
            })?)?;
        }};
    }
    macro_rules! get_mut {
        ($name:literal, |$k:ident, $($arg:ident : $ty:ty),*| $body:expr) => {{
            let kernel = kernel.clone();
            t.set($name, lua.create_function(move |_, ($($arg,)*): ($($ty,)*)| {
                let mut $k = kernel.borrow_mut();
                Ok($body)
            })?)?;
        }};
    }

    // ---- input
    get!("key_down", |k, key: String| k.api_key_down(app, &key));
    get!("key_pressed", |k, key: String| k.api_key_pressed(app, &key));
    get!("key_released", |k, key: String| k.api_key_released(app, &key));
    get!("text_input", |k, | k.api_text_input(app));
    get!("mouse_pos", |k, | k.api_mouse_pos(app));
    get!("mouse_button_down", |k, b: String| k.api_mouse_button_down(app, &b));
    get!("mouse_button_pressed", |k, b: String| k.api_mouse_button_pressed(app, &b));
    get!("mouse_button_released", |k, b: String| k.api_mouse_button_released(app, &b));
    get!("mouse_wheel", |k, | k.api_mouse_wheel(app));

    // ---- time
    get!("now_unix", |k, | k.api_now_unix());
    get!("now_iso8601", |k, | k.api_now_iso8601());
    get!("uptime_ms", |k, | k.api_uptime_ms());
    get!("frame_count", |k, | k.api_frame_count());
    get!("delta_time", |k, | k.api_delta_time());
    get_mut!("sleep_frames", |k, n: u64| k.api_sleep_frames(app, n));

    // ---- random
    get_mut!("rand_seed", |k, seed: u64| k.api_rand_seed(app, seed));
    get_mut!("rand_int", |k, min: i64, max: i64| k.api_rand_int(app, min, max));
    get_mut!("rand_float", |k, | k.api_rand_float(app));

    // ---- display
    get_mut!("clear", |k, color: u32| k.api_clear(app, color).map_err(to_lua)?);
    get_mut!("draw_pixel", |k, x: i32, y: i32, color: u32| k
        .api_draw_pixel(app, x, y, color)
        .map_err(to_lua)?);
    get_mut!("draw_line", |k, x0: i32, y0: i32, x1: i32, y1: i32, color: u32| k
        .api_draw_line(app, x0, y0, x1, y1, color)
        .map_err(to_lua)?);
    get_mut!("draw_text", |k, x: i32, y: i32, text: String, color: u32| k
        .api_draw_text(app, x, y, &text, color)
        .map_err(to_lua)?);
    get_mut!("draw_sprite", |k, x: i32, y: i32, sprite: u32| k
        .api_draw_sprite(app, x, y, sprite)
        .map_err(to_lua)?);
    get_mut!("load_sprite", |k, path: String| k
        .api_load_sprite(app, &path)
        .map_err(to_lua)?);
    get!("sprite_size", |k, sprite: u32| k.api_sprite_size(app, sprite).map_err(to_lua)?);
    get!("text_size", |k, text: String| k.api_text_size(&text));
    get!("screen_size", |k, | k.api_screen_size());
    get!("window_size", |k, | k.api_window_size(app).map_err(to_lua)?);
    get!("window_id", |k, | k.api_window_id(app));

    {
        // `filled` defaults to true, which is what almost every call site wants.
        let kernel = kernel.clone();
        t.set(
            "draw_rect",
            lua.create_function(
                move |_, (x, y, w, h, color, filled): (i32, i32, i32, i32, u32, Option<bool>)| {
                    kernel
                        .borrow_mut()
                        .api_draw_rect(app, x, y, w, h, color, filled.unwrap_or(true))
                        .map_err(to_lua)
                },
            )?,
        )?;
    }

    // ---- clipping and layering
    get_mut!("clip_push", |k, x: i32, y: i32, w: u32, h: u32| k
        .api_clip_push(app, x, y, w, h)
        .map_err(to_lua)?);
    get_mut!("clip_pop", |k, | k.api_clip_pop(app).map_err(to_lua)?);
    get_mut!("clip_reset", |k, | k.api_clip_reset(app).map_err(to_lua)?);
    get!("clip_rect", |k, | k.api_clip_rect(app));
    get_mut!("layer", |k, n: u32| k.api_layer(app, n).map_err(to_lua)?);
    get!("current_layer", |k, | k.api_current_layer(app));

    // ---- power (requires permissions.power)
    get_mut!("shutdown", |k, | k.api_shutdown(app).map_err(to_lua)?);
    get_mut!("reboot", |k, | k.api_reboot(app).map_err(to_lua)?);

    // ---- host handoff (requires permissions.host_open)
    get!("host_open", |k, path: String| k.api_host_open(app, &path).map_err(to_lua)?);
    get!("host_path", |k, path: String| k.api_host_path(app, &path).map_err(to_lua)?);

    // ---- direct to screen (requires permissions.direct_screen)
    get_mut!("screen_pixel", |k, x: i32, y: i32, color: u32| k
        .api_screen_pixel(app, x, y, color)
        .map_err(to_lua)?);
    get_mut!("screen_line", |k, x0: i32, y0: i32, x1: i32, y1: i32, color: u32| k
        .api_screen_line(app, x0, y0, x1, y1, color)
        .map_err(to_lua)?);
    get_mut!("screen_text", |k, x: i32, y: i32, text: String, color: u32| k
        .api_screen_text(app, x, y, &text, color)
        .map_err(to_lua)?);
    get_mut!("screen_sprite", |k, sprite: u32, x: i32, y: i32| k
        .api_screen_sprite(app, sprite, x, y)
        .map_err(to_lua)?);
    {
        // Same `filled` default as draw_rect, for the same reason.
        let kernel = kernel.clone();
        t.set(
            "screen_rect",
            lua.create_function(
                move |_, (x, y, w, h, color, filled): (i32, i32, i32, i32, u32, Option<bool>)| {
                    kernel
                        .borrow_mut()
                        .api_screen_rect(app, x, y, w, h, color, filled.unwrap_or(true))
                        .map_err(to_lua)
                },
            )?,
        )?;
    }

    // ---- window
    get_mut!("set_title", |k, title: String| k.api_set_title(app, &title).map_err(to_lua)?);
    get_mut!("resize", |k, w: u32, h: u32| k.api_resize(app, w, h).map_err(to_lua)?);
    get_mut!("request_focus", |k, | k.api_request_focus(app).map_err(to_lua)?);
    get_mut!("close", |k, | k.api_close(app));
    get_mut!("move_window", |k, x: i32, y: i32| k.api_move(app, x, y).map_err(to_lua)?);
    get_mut!("set_window_state", |k, state: String| k
        .api_set_window_state(app, &state)
        .map_err(to_lua)?);
    get!("window_state", |k, | k.api_window_state(app).map_err(to_lua)?);
    get_mut!("minimize", |k, | k.api_set_window_state(app, "minimized").map_err(to_lua)?);
    get_mut!("maximize", |k, | k.api_set_window_state(app, "maximized").map_err(to_lua)?);
    get_mut!("restore", |k, | k.api_set_window_state(app, "normal").map_err(to_lua)?);
    get!("work_area", |k, | k.api_work_area());

    // ---- filesystem
    {
        let kernel = kernel.clone();
        t.set(
            "fs_read",
            lua.create_function(move |lua, path: String| {
                let bytes = kernel.borrow().api_fs_read(app, &path).map_err(to_lua)?;
                lua.create_string(&bytes)
            })?,
        )?;
    }
    {
        let kernel = kernel.clone();
        t.set(
            "fs_write",
            lua.create_function(move |_, (path, data): (String, mlua::LuaString)| {
                kernel
                    .borrow()
                    .api_fs_write(app, &path, &data.as_bytes())
                    .map_err(to_lua)
            })?,
        )?;
    }
    {
        let kernel = kernel.clone();
        t.set(
            "fs_list",
            lua.create_function(move |lua, dir: Option<String>| {
                let entries = kernel
                    .borrow()
                    .api_fs_list(app, dir.as_deref().unwrap_or(""))
                    .map_err(to_lua)?;
                let out = lua.create_table()?;
                for (i, e) in entries.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("name", e.name.clone())?;
                    item.set("is_dir", e.is_dir)?;
                    item.set("size", e.size)?;
                    item.set("modified", e.modified)?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }
    get!("fs_delete", |k, path: String| k.api_fs_delete(app, &path).map_err(to_lua)?);
    get!("fs_exists", |k, path: String| k.api_fs_exists(app, &path));
    get!("fs_mkdir", |k, path: String| k.api_fs_mkdir(app, &path).map_err(to_lua)?);
    get!("fs_rename", |k, from: String, to: String| k
        .api_fs_rename(app, &from, &to)
        .map_err(to_lua)?);
    get!("fs_copy", |k, from: String, to: String| k
        .api_fs_copy(app, &from, &to)
        .map_err(to_lua)?);
    {
        // Returns nil rather than erroring when the path is not there: "does it exist,
        // and if so what is it" is one question and should take one call.
        let kernel = kernel.clone();
        t.set(
            "fs_stat",
            lua.create_function(move |lua, path: String| {
                let found = kernel.borrow().api_fs_stat(app, &path).map_err(to_lua)?;
                match found {
                    Some(e) => {
                        let item = lua.create_table()?;
                        item.set("name", e.name)?;
                        item.set("is_dir", e.is_dir)?;
                        item.set("size", e.size)?;
                        item.set("modified", e.modified)?;
                        Ok(Value::Table(item))
                    }
                    None => Ok(Value::Nil),
                }
            })?,
        )?;
    }

    // ---- memory
    get!("mem_get", |k, key: String| k.api_mem_get(app, &key));
    get_mut!("mem_set", |k, key: String, value: String| k
        .api_mem_set(app, &key, &value)
        .map_err(to_lua)?);
    get!("mem_keys", |k, | k.api_mem_keys(app));
    get!("mem_get_shared", |k, key: String| k.api_mem_get_shared(&key));
    get_mut!("mem_set_shared", |k, key: String, value: String| k
        .api_mem_set_shared(app, &key, &value)
        .map_err(to_lua)?);
    get!("mem_shared_keys", |k, | k.api_mem_shared_keys());

    // ---- system
    {
        let kernel = kernel.clone();
        t.set(
            "list_packages",
            lua.create_function(move |lua, ()| {
                let packages = kernel.borrow().api_list_packages();
                let out = lua.create_table()?;
                for (i, p) in packages.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("id", p.id.clone())?;
                    item.set("name", p.name.clone())?;
                    item.set("version", p.version.clone())?;
                    item.set("kind", p.kind.clone())?;
                    item.set("core", p.core)?;
                    item.set("running", p.running)?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }
    {
        let kernel = kernel.clone();
        t.set(
            "launch_package",
            lua.create_function(move |_, (id, args): (String, Option<String>)| {
                kernel
                    .borrow_mut()
                    .api_launch_package(app, &id, args.as_deref().unwrap_or(""))
                    .map_err(to_lua)
            })?,
        )?;
    }
    {
        // rospm takes a real argv, never a shell string, so there is nothing to quote.
        let kernel = kernel.clone();
        t.set(
            "rospm",
            lua.create_function(move |_, args: Vec<String>| {
                kernel.borrow_mut().api_rospm(app, &args).map_err(to_lua)
            })?,
        )?;
    }
    get!("args", |k, | k.api_args(app));
    get!("package_id", |k, | k.api_package_id(app));
    get_mut!("exit", |k, | k.api_exit(app));
    get!("log", |k, message: String| k.api_log(app, &message));

    // ---- settings
    get_mut!("setting", |k, key: String| k.api_setting(app, &key).map_err(to_lua)?);
    get_mut!("setting_set", |k, key: String, value: String| k
        .api_setting_set(app, &key, &value)
        .map_err(to_lua)?);
    get_mut!("settings_get", |k, pkg: String, key: String| k
        .api_settings_get(&pkg, &key)
        .map_err(to_lua)?);
    get_mut!("settings_set", |k, pkg: String, key: String, value: String| k
        .api_settings_set(app, &pkg, &key, &value)
        .map_err(to_lua)?);
    {
        let kernel = kernel.clone();
        t.set(
            "settings_pages",
            lua.create_function(move |lua, ()| {
                let pages = kernel.borrow().api_settings_pages();
                let out = lua.create_table()?;
                for (i, p) in pages.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("package", p.package.clone())?;
                    item.set("title", p.title.clone())?;
                    item.set("category", p.category.clone())?;
                    item.set("parent", p.parent.clone())?;
                    item.set("option_count", p.option_count)?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }
    {
        let kernel = kernel.clone();
        t.set(
            "settings_options",
            lua.create_function(move |lua, pkg: String| {
                let options = kernel.borrow_mut().api_settings_options(&pkg).map_err(to_lua)?;
                let out = lua.create_table()?;
                for (i, o) in options.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("key", o.key.clone())?;
                    item.set("label", o.label.clone())?;
                    item.set("type", o.kind)?;
                    item.set("value", o.value.clone())?;
                    item.set("default", o.default.clone())?;
                    item.set("help", o.help.clone())?;
                    item.set("min", o.min)?;
                    item.set("max", o.max)?;
                    let choices = lua.create_table()?;
                    for (j, c) in o.choices.iter().enumerate() {
                        choices.set(j + 1, c.clone())?;
                    }
                    item.set("choices", choices)?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }

    // ---- start menu
    {
        let kernel = kernel.clone();
        t.set(
            "menu_entries",
            lua.create_function(move |lua, ()| {
                let entries = kernel.borrow().api_menu_entries();
                let out = lua.create_table()?;
                for (i, e) in entries.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("id", e.id.clone())?;
                    item.set("name", e.name.clone())?;
                    item.set("comment", e.comment.clone())?;
                    item.set("package", e.package.clone())?;
                    item.set("args", e.args.clone())?;
                    item.set("icon", e.icon.clone())?;
                    item.set("category", e.category.clone())?;
                    item.set("subcategory", e.subcategory.clone())?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }
    get_mut!("launch_entry", |k, id: String| k.api_launch_entry(app, &id).map_err(to_lua)?);

    // ---- clipboard (system-wide, no permission: crossing apps is the point)
    get!("clipboard_get", |k, | k.api_clipboard_get());
    get_mut!("clipboard_set", |k, text: String| k.api_clipboard_set(&text));

    // ---- processes (requires permissions.process_manager)
    {
        let kernel = kernel.clone();
        t.set(
            "list_apps",
            lua.create_function(move |lua, ()| {
                let apps = kernel.borrow().api_list_apps(app).map_err(to_lua)?;
                let out = lua.create_table()?;
                for (i, a) in apps.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("id", a.id)?;
                    item.set("package", a.package.clone())?;
                    item.set("name", a.name.clone())?;
                    item.set("title", a.title.clone())?;
                    item.set("language", a.language)?;
                    item.set("uptime_frames", a.uptime_frames)?;
                    item.set("ticks", a.ticks)?;
                    item.set("tick_ms", a.tick_ms)?;
                    item.set("tick_ms_peak", a.tick_ms_peak)?;
                    item.set("bytes", a.bytes)?;
                    item.set("window", a.window)?;
                    item.set("is_service", a.is_service)?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }
    get_mut!("kill_app", |k, id: u32| k.api_kill_app(app, id).map_err(to_lua)?);
    get_mut!("kill_package", |k, id: String| k.api_kill_package(app, &id).map_err(to_lua)?);

    // ---- services (requires permissions.service_manager)
    {
        let kernel = kernel.clone();
        t.set(
            "service_list",
            lua.create_function(move |lua, ()| {
                let services = kernel.borrow().api_service_list(app).map_err(to_lua)?;
                let out = lua.create_table()?;
                for (i, s) in services.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("package", s.package.clone())?;
                    item.set("description", s.description.clone())?;
                    item.set("state", s.state)?;
                    item.set("enabled", s.enabled)?;
                    item.set("restart", s.restart)?;
                    item.set("restarts", s.restarts)?;
                    item.set("last_error", s.last_error.clone())?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }
    get_mut!("service_start", |k, id: String| k.api_service_start(app, &id).map_err(to_lua)?);
    get_mut!("service_stop", |k, id: String| k.api_service_stop(app, &id).map_err(to_lua)?);
    get_mut!("service_enable", |k, id: String, on: bool| k
        .api_service_enable(app, &id, on)
        .map_err(to_lua)?);

    // ---- network (requires permissions.network)
    {
        // Returns status and body as two values, so a caller can act on a 404 without
        // parsing an error string.
        let kernel = kernel.clone();
        t.set(
            "http_request",
            lua.create_function(
                move |_, (method, url, body): (String, String, Option<String>)| {
                    kernel
                        .borrow()
                        .api_http_request(app, &method, &url, body.as_deref().unwrap_or(""))
                        .map_err(to_lua)
                },
            )?,
        )?;
    }

    // ---- window management (requires permissions.window_manager)
    {
        let kernel = kernel.clone();
        t.set(
            "win_list",
            lua.create_function(move |lua, ()| {
                let windows = kernel.borrow().api_win_list(app).map_err(to_lua)?;
                let out = lua.create_table()?;
                for (i, w) in windows.iter().enumerate() {
                    let item = lua.create_table()?;
                    item.set("id", w.id)?;
                    item.set("x", w.x)?;
                    item.set("y", w.y)?;
                    item.set("w", w.w)?;
                    item.set("h", w.h)?;
                    item.set("focused", w.focused)?;
                    item.set("visible", w.visible)?;
                    item.set("state", w.state)?;
                    item.set("minimizable", w.minimizable)?;
                    item.set("maximizable", w.maximizable)?;
                    item.set("always_on_top", w.always_on_top)?;
                    item.set("always_on_bottom", w.always_on_bottom)?;
                    out.set(i + 1, item)?;
                }
                Ok(out)
            })?,
        )?;
    }
    get!("win_title", |k, id: u32| k.api_win_title(app, id).map_err(to_lua)?);
    get!("win_package", |k, id: u32| k.api_win_package(app, id).map_err(to_lua)?);
    get_mut!("win_move", |k, id: u32, x: i32, y: i32| k
        .api_win_move(app, id, x, y)
        .map_err(to_lua)?);
    get_mut!("win_resize", |k, id: u32, w: u32, h: u32| k
        .api_win_resize(app, id, w, h)
        .map_err(to_lua)?);
    get_mut!("win_raise", |k, id: u32| k.api_win_raise(app, id).map_err(to_lua)?);
    get_mut!("win_lower", |k, id: u32| k.api_win_lower(app, id).map_err(to_lua)?);
    get_mut!("win_focus", |k, id: u32| k.api_win_focus(app, id).map_err(to_lua)?);
    get_mut!("win_set_visible", |k, id: u32, visible: bool| k
        .api_win_set_visible(app, id, visible)
        .map_err(to_lua)?);
    get_mut!("win_close", |k, id: u32| k.api_win_close(app, id).map_err(to_lua)?);
    get!("win_focused", |k, | k.api_win_focused(app).map_err(to_lua)?);
    get!("win_at", |k, x: i32, y: i32| k.api_win_at(app, x, y).map_err(to_lua)?);
    get_mut!("win_set_state", |k, id: u32, state: String| k
        .api_win_set_state(app, id, &state)
        .map_err(to_lua)?);
    get!("win_state", |k, id: u32| k.api_win_state(app, id).map_err(to_lua)?);
    get!("win_hit_test", |k, x: i32, y: i32| k.api_win_hit_test(app, x, y).map_err(to_lua)?);
    get_mut!("win_set_work_area", |k, x: i32, y: i32, w: u32, h: u32| k
        .api_win_set_work_area(app, x, y, w, h)
        .map_err(to_lua)?);
    get_mut!("set_cursor", |k, name: String| k.api_set_cursor(app, &name).map_err(to_lua)?);
    get!("chrome_metrics", |k, | k.api_chrome_metrics());

    // ---- color helper, identical in all three SDKs
    t.set(
        "rgb",
        lua.create_function(|_, (r, g, b): (u32, u32, u32)| {
            Ok(0xFF00_0000 | ((r & 0xFF) << 16) | ((g & 0xFF) << 8) | (b & 0xFF))
        })?,
    )?;
    t.set(
        "rgba",
        lua.create_function(|_, (r, g, b, a): (u32, u32, u32, u32)| {
            Ok(((a & 0xFF) << 24) | ((r & 0xFF) << 16) | ((g & 0xFF) << 8) | (b & 0xFF))
        })?,
    )?;

    lua.globals().set("retros", t)?;
    Ok(())
}

/// Call a global function if the app defined one. Returns `false` if it does not exist.
pub fn call_optional_global(lua: &Lua, name: &str, args: impl mlua::IntoLuaMulti) -> LuaResult<bool> {
    let globals = lua.globals();
    match globals.get::<Value>(name)? {
        Value::Function(f) => {
            f.call::<()>(args)?;
            Ok(true)
        }
        Value::Nil => Ok(false),
        other => Err(mlua::Error::RuntimeError(format!(
            "global `{name}` must be a function, found {}",
            other.type_name()
        ))),
    }
}

/// Names the engine looks for in an app's global table.
pub fn entry_points(lua: &Lua) -> LuaResult<Vec<String>> {
    let globals: Table = lua.globals();
    let mut found = Vec::new();
    for name in ["init", "tick", "on_event"] {
        if matches!(globals.get::<Value>(name)?, Value::Function(_)) {
            found.push(name.to_owned());
        }
    }
    Ok(found)
}
