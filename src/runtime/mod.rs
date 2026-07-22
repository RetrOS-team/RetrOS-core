//! App hosts (plans.md §3.8).
//!
//! One module per supported language, all behind the same [`AppHost`] trait. The engine
//! never asks what language an app is written in after loading it — that is the whole
//! point of §5's "the API is the same regardless of host language".

#[cfg(feature = "lua")]
pub mod lua_host;
#[cfg(feature = "python")]
pub mod python_host;
#[cfg(feature = "wasm")]
pub mod wasm_host;

use std::cell::RefCell;
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use anyhow::{bail, Result};

use crate::display::window::WindowId;
use crate::display::FrameBuffer;
use crate::fs::Sandbox;
use crate::kernel::Kernel;
use crate::manifest::Manifest;
use crate::random::AppRandom;

pub type AppId = u32;
pub type SpriteId = u32;

/// Shared handle to the kernel. Every host function closure holds one of these.
///
/// Single-threaded by construction: the frame loop, the compositor and all three
/// interpreters live on one thread, so `Rc<RefCell<_>>` is the honest representation.
/// The one rule is that the frame loop must never hold a borrow across a call into app
/// code, or the app's first API call would panic.
pub type KernelRef = Rc<RefCell<Kernel>>;

/// Per-app bookkeeping the kernel owns, kept separate from the language-specific
/// interpreter state so that host functions can mutate the kernel while their own
/// interpreter is on the stack.
#[derive(Debug)]
pub struct AppInfo {
    pub id: AppId,
    pub package_id: String,
    pub manifest: Manifest,
    pub root: PathBuf,
    pub window: Option<WindowId>,
    pub sandbox: Sandbox,
    pub rng: AppRandom,
    /// Frame number before which `tick` is skipped, implementing `sleep_frames`.
    pub wake_at_frame: u64,
    /// Set when the app calls `close()`/`exit()` or its host errors out.
    pub alive: bool,
    /// Arguments handed over by `launch_package`, readable as `mem_get("args")`.
    pub args: String,
    pub sprites: Vec<FrameBuffer>,
}

impl AppInfo {
    pub fn is_sleeping(&self, frame: u64) -> bool {
        frame < self.wake_at_frame
    }

    /// Resolve a path inside the package's own directory, for read-only assets.
    ///
    /// This is not the `user/data` sandbox: a package's own files are already trusted
    /// content that shipped with it. The traversal check still applies so a package
    /// cannot use an asset path to read the rest of the disk.
    pub fn asset_path(&self, rel: &str) -> Result<PathBuf> {
        let path = Path::new(rel);
        if path.is_absolute() {
            bail!("asset path must be relative: {rel}");
        }
        let mut out = self.root.clone();
        for component in path.components() {
            match component {
                Component::Normal(part) => out.push(part),
                Component::CurDir => {}
                _ => bail!("asset path must not escape the package: {rel}"),
            }
        }
        Ok(out)
    }
}

/// Whatever a language host needs to keep alive for one running app.
pub enum AppInstance {
    #[cfg(feature = "lua")]
    Lua(lua_host::LuaApp),
    #[cfg(feature = "python")]
    Python(python_host::PythonApp),
    #[cfg(feature = "wasm")]
    Wasm(wasm_host::WasmApp),
    /// Keeps the enum well-formed when the engine is built with no language hosts at
    /// all -- which is exactly how `rospm` links it, to parse manifests and nothing
    /// else. `Infallible` is uninhabited, so this variant can never be constructed and
    /// every `match` stays exhaustive without a catch-all that could hide a real gap.
    #[cfg(not(any(feature = "lua", feature = "python", feature = "wasm")))]
    Never(std::convert::Infallible),
}

impl AppInstance {
    pub fn language(&self) -> &'static str {
        match self {
            #[cfg(feature = "lua")]
            Self::Lua(_) => "lua",
            #[cfg(feature = "python")]
            Self::Python(_) => "python",
            #[cfg(feature = "wasm")]
            Self::Wasm(_) => "wasm",
            #[cfg(not(any(feature = "lua", feature = "python", feature = "wasm")))]
            Self::Never(never) => match *never {},
        }
    }
}

/// The contract every language host implements.
pub trait AppHost {
    /// Load an app's code and run its optional `init`.
    fn load(&mut self, app: AppId, package_root: &Path, entry: &Path, kernel: &KernelRef)
        -> Result<AppInstance>;

    /// Run one frame. `dt` is seconds since the previous frame.
    fn tick(&mut self, instance: &mut AppInstance, dt: f64, kernel: &KernelRef) -> Result<()>;

    /// Deliver a named event, e.g. `"focus"`, `"blur"`, `"close"`. Optional for apps.
    fn handle_event(
        &mut self,
        instance: &mut AppInstance,
        event: &str,
        arg: &str,
        kernel: &KernelRef,
    ) -> Result<()>;

    /// Give the app a chance to clean up. Errors here are logged, never fatal.
    fn shutdown(&mut self, instance: &mut AppInstance, kernel: &KernelRef) -> Result<()>;
}

/// A loaded app: its instance plus which host owns it.
pub struct LoadedApp {
    pub id: AppId,
    pub instance: AppInstance,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::Manifest;

    fn app_info() -> AppInfo {
        let manifest = Manifest::parse(
            r#"[package]
               id = "demo"
               kind = "lua"
               entry = "src/main.lua""#,
        )
        .unwrap();
        AppInfo {
            id: 1,
            package_id: "demo".into(),
            manifest,
            root: PathBuf::from("/packages/demo"),
            window: None,
            sandbox: Sandbox::new(Path::new("/user/data"), "demo", false),
            rng: AppRandom::from_seed(0),
            wake_at_frame: 0,
            alive: true,
            args: String::new(),
            sprites: Vec::new(),
        }
    }

    #[test]
    fn asset_paths_resolve_inside_the_package() {
        let info = app_info();
        let p = info.asset_path("assets/icon.png").unwrap();
        assert_eq!(p, PathBuf::from("/packages/demo/assets/icon.png"));
    }

    #[test]
    fn asset_paths_cannot_escape_the_package() {
        let info = app_info();
        for bad in ["../../etc/passwd", "/etc/passwd", "assets/../../x"] {
            assert!(info.asset_path(bad).is_err(), "{bad} should be rejected");
        }
    }

    #[test]
    fn sleeping_is_bounded_by_the_wake_frame() {
        let mut info = app_info();
        info.wake_at_frame = 10;
        assert!(info.is_sleeping(9));
        assert!(!info.is_sleeping(10));
        assert!(!info.is_sleeping(11));
    }
}
