//! Native mixin loading (plans.md §4.5).
//!
//! A mixin is unsandboxed native code running inside the core process. It is the escape
//! hatch for the rare thing a display profile cannot express, and nothing more: the hook
//! list is fixed, so a mixin's blast radius is knowable in advance.
//!
//! plans.md §12 worried that Rust's lack of a stable `cdylib` ABI makes this unworkable.
//! It would, if we passed `Box<dyn CoreMixin>` across the boundary. Instead the boundary
//! is a `#[repr(C)]` vtable carrying an explicit ABI version (see the `retros-mixin-api`
//! crate), and a mismatched version is refused at load time rather than miscompiled into
//! a crash.

use std::ffi::CStr;
use std::path::Path;

use anyhow::{bail, Context, Result};
use libloading::{Library, Symbol};
use retros_mixin_api::{
    DisplayConfigC, FrameBufferC, MixinEntry, MixinVTable, ABI_VERSION, ENTRY_SYMBOL,
};

use crate::display::{DisplayConfig, FrameBuffer};

pub struct LoadedMixin {
    pub id: String,
    pub name: String,
    vtable: *mut MixinVTable,
    /// Dropped last: unloading the library while its vtable is still callable would be a
    /// use-after-free, so the `Library` must outlive every call.
    _library: Library,
}

impl LoadedMixin {
    /// Load a `cdylib` and validate its ABI.
    ///
    /// # Safety
    ///
    /// Loading arbitrary native code is inherently unsafe; this is the documented,
    /// user-consented escape hatch. `rospm` warns loudly at install time, and the user
    /// must have listed the mixin in `system.toml` for this to run at all.
    pub fn load(id: &str, path: &Path) -> Result<Self> {
        if !path.exists() {
            bail!("mixin library {} does not exist (has the package been built?)", path.display());
        }

        unsafe {
            let library = Library::new(path)
                .with_context(|| format!("loading mixin library {}", path.display()))?;

            let entry: Symbol<MixinEntry> = library
                .get(ENTRY_SYMBOL)
                .with_context(|| format!("{id}: missing exported symbol `retros_mixin_entry`"))?;

            let vtable = entry();
            if vtable.is_null() {
                bail!("{id}: retros_mixin_entry returned null");
            }

            let abi = (*vtable).abi_version;
            if abi != ABI_VERSION {
                // Free nothing: with a mismatched ABI we cannot trust `drop_instance`
                // either, so we drop the library and let the OS reclaim the allocation.
                bail!(
                    "{id}: built against mixin ABI v{abi}, but this core speaks v{ABI_VERSION}. \
                     Rebuild the mixin against the current retros-mixin-api."
                );
            }

            let name = if (*vtable).name.is_null() {
                id.to_owned()
            } else {
                CStr::from_ptr((*vtable).name).to_string_lossy().into_owned()
            };

            Ok(Self { id: id.to_owned(), name, vtable, _library: library })
        }
    }

    pub fn on_boot(&self) {
        unsafe {
            if let Some(hook) = (*self.vtable).on_boot {
                hook((*self.vtable).instance);
            }
        }
    }

    pub fn configure_display(&self, config: &mut DisplayConfig) {
        unsafe {
            let Some(hook) = (*self.vtable).configure_display else { return };
            let mut c: DisplayConfigC = config.to_c();
            hook((*self.vtable).instance, &mut c);
            config.apply_c(c);
        }
    }

    pub fn post_process_frame(&self, fb: &mut FrameBuffer) {
        unsafe {
            let Some(hook) = (*self.vtable).post_process_frame else { return };
            let (width, height) = (fb.width(), fb.height());
            let mut view =
                FrameBufferC { pixels: fb.pixels_mut().as_mut_ptr(), width, height };
            hook((*self.vtable).instance, &mut view);
        }
    }
}

impl Drop for LoadedMixin {
    fn drop(&mut self) {
        unsafe {
            if let Some(drop_instance) = (*self.vtable).drop_instance {
                drop_instance((*self.vtable).instance);
            }
            drop(Box::from_raw(self.vtable));
        }
    }
}

/// All active mixins, in the order `system.toml` lists them.
#[derive(Default)]
pub struct MixinSet {
    mixins: Vec<LoadedMixin>,
}

impl MixinSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_empty(&self) -> bool {
        self.mixins.is_empty()
    }

    pub fn len(&self) -> usize {
        self.mixins.len()
    }

    pub fn push(&mut self, mixin: LoadedMixin) {
        self.mixins.push(mixin);
    }

    pub fn ids(&self) -> Vec<&str> {
        self.mixins.iter().map(|m| m.id.as_str()).collect()
    }

    pub fn on_boot(&self) {
        for m in &self.mixins {
            m.on_boot();
        }
    }

    /// Each mixin sees the config as the previous one left it, so ordering in
    /// `system.toml` is meaningful and last-listed wins.
    pub fn configure_display(&self, config: &mut DisplayConfig) {
        for m in &self.mixins {
            m.configure_display(config);
        }
    }

    pub fn post_process_frame(&self, fb: &mut FrameBuffer) {
        for m in &self.mixins {
            m.post_process_frame(fb);
        }
    }
}

/// Load every mixin named in `system.toml`, in order.
///
/// A mixin that fails to load is reported and skipped: a broken cosmetic extension must
/// not stop the system from booting.
pub fn load_all(
    ids: &[String],
    registry: &crate::registry::Registry,
) -> MixinSet {
    let mut set = MixinSet::new();
    for id in ids {
        let Some(package) = registry.get(id) else {
            eprintln!("retros: mixin {id:?} is listed in system.toml but is not installed");
            continue;
        };
        if package.kind() != crate::manifest::Kind::Mixin {
            eprintln!("retros: {id:?} is a {} package, not a mixin; skipping", package.kind());
            continue;
        }
        let Some(entry) = package.entry_path() else {
            eprintln!("retros: mixin {id:?} declares no entry point");
            continue;
        };

        match LoadedMixin::load(id, &entry) {
            Ok(mixin) => {
                eprintln!("retros: loaded mixin {} ({})", mixin.name, entry.display());
                set.push(mixin);
            }
            Err(e) => eprintln!("retros: could not load mixin {id}: {e:#}"),
        }
    }
    set
}
