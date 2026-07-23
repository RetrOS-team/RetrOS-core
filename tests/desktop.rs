//! End-to-end tests that boot the real system against the repository's own default
//! packages and tick it, with no window involved.
//!
//! Nothing ships pre-installed any more: the engine only ever loads `user/packages/`, and
//! a fresh install fetches its defaults there with `rpkg sync`. The harness stands in for
//! that step by linking each default package straight into the scratch `user/packages/`,
//! so the boot path under test is exactly the real one.
//!
//! These are the tests that answer "does the thing actually work", as opposed to the
//! unit tests, which answer "does this function behave".

use std::path::{Path, PathBuf};

use retros::display::FrameBuffer;
use retros::system::System;

/// The repository root: two levels up from `core/tests`.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// Boot against a scratch `user/` so tests never touch a real installation.
///
/// `configs/` and `ui/` are read-only at runtime, so they are symlinked straight from the
/// repository. The default packages are linked one by one into `user/packages/` — the only
/// directory the engine loads from — which is where `rpkg sync` would put them on a real
/// first boot.
struct Install {
    root: PathBuf,
}

impl Install {
    fn new(tag: &str) -> Self {
        let root = std::env::temp_dir().join(format!("retros-it-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        let repo = repo_root();
        for dir in ["configs", "ui"] {
            let target = repo.join(dir);
            if target.exists() {
                link(&target, &root.join(dir));
            }
        }

        // Stand in for `rpkg sync`: link each default package into user/packages/.
        let user_packages = root.join("user").join("packages");
        std::fs::create_dir_all(&user_packages).unwrap();
        if let Ok(entries) = std::fs::read_dir(repo.join("packages")) {
            for entry in entries.flatten() {
                let src = entry.path();
                // Only real package directories carry a package.toml; skip a README and
                // anything else that lives alongside them in the repo.
                if src.join("package.toml").exists() {
                    link(&src, &user_packages.join(entry.file_name()));
                }
            }
        }
        Self { root }
    }

    fn boot(&self) -> System {
        retros::boot_system(&self.root).expect("the system should boot")
    }
}

impl Drop for Install {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// Link a read-only tree from the repo into the scratch install: a symlink on unix, a
/// recursive copy elsewhere. Either way the runtime only reads it.
fn link(from: &Path, to: &Path) {
    #[cfg(unix)]
    std::os::unix::fs::symlink(from, to).unwrap();
    #[cfg(not(unix))]
    copy_tree(from, to);
}

#[cfg(not(unix))]
fn copy_tree(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copy_tree(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

/// Run a few frames, as the real frame loop would.
fn run_frames(system: &mut System, frames: usize) {
    for _ in 0..frames {
        let dt = {
            let mut kernel = system.kernel.borrow_mut();
            kernel.clock.tick()
        };
        system.tick_all(dt);
        system.kernel.borrow_mut().input.begin_frame();
    }
}

/// Composite the current state, the way `main.rs` does before presenting.
fn composite(system: &System) -> FrameBuffer {
    let kernel = system.kernel.borrow();
    let (w, h) = kernel.screen;
    let mut fb = FrameBuffer::new(w, h);
    let font = kernel.font.clone();
    kernel.compositor.composite(&mut fb, &font);
    fb
}

fn distinct_colors(fb: &FrameBuffer) -> usize {
    let mut seen: Vec<u32> = fb.pixels().to_vec();
    seen.sort_unstable();
    seen.dedup();
    seen.len()
}

#[test]
fn the_bundled_packages_all_parse_and_are_discovered() {
    let install = Install::new("registry");
    let system = install.boot();
    let kernel = system.kernel.borrow();

    for expected in [
        "desktop-interface",
        "file-manager",
        "text-editor",
        "console",
        "profile-retro-crt",
        "profile-modern",
    ] {
        assert!(kernel.registry.contains(expected), "{expected} should be discovered");
    }
}

#[test]
fn the_shell_boots_and_draws_a_taskbar() {
    let install = Install::new("shell");
    let mut system = install.boot();
    system.launch("desktop-interface", "").expect("the shell should launch");

    run_frames(&mut system, 3);

    let kernel = system.kernel.borrow();
    let shell = kernel.app_by_package("desktop-interface").expect("shell should be running");
    let window = kernel.compositor.get(shell.window.unwrap()).unwrap();

    // Full-screen, undecorated, floating above everything.
    assert_eq!((window.width(), window.height()), kernel.screen);
    assert!(window.flags.always_on_top);
    assert!(!window.flags.decorated);

    // The taskbar occupies the bottom strip; the middle of the screen stays transparent
    // so app windows show through.
    let bottom = window.buffer.get_pixel(4, kernel.screen.1 as i32 - 4);
    assert!(bottom >> 24 > 0, "the taskbar should be opaque");
    let middle = window.buffer.get_pixel(kernel.screen.0 as i32 / 2, kernel.screen.1 as i32 / 2);
    assert_eq!(middle >> 24, 0, "the desktop area must stay transparent");
}

#[test]
fn every_default_package_launches_and_draws_something() {
    for package in ["console", "file-manager", "text-editor"] {
        let install = Install::new(&format!("draw-{package}"));
        let mut system = install.boot();
        system.launch(package, "").unwrap_or_else(|e| panic!("{package} failed to launch: {e:#}"));

        run_frames(&mut system, 3);

        let kernel = system.kernel.borrow();
        let app = kernel
            .app_by_package(package)
            .unwrap_or_else(|| panic!("{package} stopped running after a few frames"));
        let window = kernel.compositor.get(app.window.unwrap()).unwrap();
        assert!(
            distinct_colors(&window.buffer) > 1,
            "{package} drew nothing but a flat buffer"
        );
    }
}

#[test]
fn several_packages_run_side_by_side_without_overlapping_exactly() {
    let install = Install::new("multi");
    let mut system = install.boot();
    system.launch("desktop-interface", "").unwrap();
    system.launch("console", "").unwrap();
    system.launch("file-manager", "").unwrap();
    system.launch("text-editor", "").unwrap();

    run_frames(&mut system, 5);

    let kernel = system.kernel.borrow();
    assert_eq!(kernel.apps().count(), 4, "all four packages should still be running");

    // Every decorated window should have been cascaded to its own position.
    let mut positions: Vec<(i32, i32)> = kernel
        .compositor
        .windows()
        .iter()
        .filter(|w| w.flags.decorated)
        .map(|w| (w.x, w.y))
        .collect();
    assert_eq!(positions.len(), 3);
    positions.sort();
    positions.dedup();
    assert_eq!(positions.len(), 3, "cascaded windows must not land on top of each other");

    // The shell must still be the topmost window despite the later launches.
    let top = kernel.compositor.windows().last().unwrap();
    assert_eq!(kernel.app(top.owner).unwrap().package_id, "desktop-interface");
}

#[test]
fn the_composited_frame_contains_each_window() {
    let install = Install::new("composite");
    let mut system = install.boot();
    system.launch("desktop-interface", "").unwrap();
    system.launch("console", "").unwrap();
    run_frames(&mut system, 3);

    let fb = composite(&system);
    assert!(distinct_colors(&fb) > 3, "the composed frame looks empty");

    // The console's content should be visible at its own screen position.
    let kernel = system.kernel.borrow();
    let console = kernel.app_by_package("console").unwrap();
    let window = kernel.compositor.get(console.window.unwrap()).unwrap();
    let sample = fb.get_pixel(window.x + 2, window.y + 2);
    assert_eq!(
        sample,
        window.buffer.get_pixel(2, 2),
        "the console's pixels should appear at its screen position"
    );
}

#[test]
fn the_file_manager_can_hand_a_document_to_the_text_editor() {
    let install = Install::new("handoff");
    let mut system = install.boot();

    // A document in the shared area, as if the user had saved one.
    let shared = install.root.join("user/data/shared");
    std::fs::create_dir_all(&shared).unwrap();
    std::fs::write(shared.join("notes.txt"), b"hello from the file manager").unwrap();

    system.launch("file-manager", "").unwrap();
    run_frames(&mut system, 2);

    // Launching the editor with a path is exactly what the file manager does on click.
    system.launch("text-editor", "shared/notes.txt").unwrap();
    run_frames(&mut system, 2);

    let kernel = system.kernel.borrow();
    let editor = kernel.app_by_package("text-editor").expect("the editor should be running");
    let window = kernel.compositor.get(editor.window.unwrap()).unwrap();
    assert!(
        window.title.contains("notes.txt"),
        "the editor should have opened the handed-over file, title was {:?}",
        window.title
    );
}

#[test]
fn a_package_that_is_already_running_is_focused_rather_than_started_twice() {
    let install = Install::new("singleton");
    let mut system = install.boot();
    system.launch("console", "").unwrap();
    run_frames(&mut system, 1);

    let first = system.kernel.borrow().app_by_package("console").unwrap().id;

    // Ask for it again the way an app would, through the queued API.
    system.kernel.borrow_mut().request_launch("console".into(), String::new(), first);
    run_frames(&mut system, 2);

    let kernel = system.kernel.borrow();
    assert_eq!(kernel.apps().filter(|a| a.package_id == "console").count(), 1);
    assert_eq!(kernel.app_by_package("console").unwrap().id, first, "same instance");
}

#[test]
fn closing_an_app_removes_its_window_and_data_stays_put() {
    let install = Install::new("close");
    let mut system = install.boot();
    let id = system.launch("console", "").unwrap();
    run_frames(&mut system, 1);

    let window = system.kernel.borrow().window_of(id).unwrap();
    system.kernel.borrow_mut().request_close(id);
    run_frames(&mut system, 1);

    let kernel = system.kernel.borrow();
    assert!(kernel.app(id).is_none(), "the app should be gone");
    assert!(kernel.compositor.get(window).is_none(), "its window should be gone");
    // The sandbox directory survives: closing an app is not uninstalling it.
    assert!(install.root.join("user/data/console").is_dir());
}

#[test]
fn a_reboot_brings_the_same_desktop_back_up() {
    let install = Install::new("reboot");
    let mut system = install.boot();
    system.start_everything();
    system.launch("console", "").expect("console should launch");
    run_frames(&mut system, 4);

    let before = system.app_count();
    assert!(before >= 2, "the shell and the console should both be running");

    // Exactly what main.rs does when `reboot()` is called: tear the old system down,
    // build a new one from disk, and start it. The console is *not* relaunched, because a
    // reboot restores the system's own furniture and nothing else.
    system.shutdown_all();
    let mut system = retros::boot_system_with_screen(&install.root, Some((640, 480)))
        .expect("the system should boot again");
    system.start_everything();
    run_frames(&mut system, 4);

    assert!(system.app_count() >= 1, "the shell should be running after a reboot");
    let kernel = system.kernel.borrow();
    assert!(
        kernel.app_by_package("desktop-interface").is_some(),
        "the shell should come back"
    );
    assert!(
        kernel.app_by_package("console").is_none(),
        "an app the user opened should not be resurrected by a reboot"
    );
    assert!(
        !kernel.compositor.windows().is_empty(),
        "the shell's window should exist again"
    );
}

#[test]
fn a_reboot_picks_up_a_changed_config() {
    let install = Install::new("reboot-config");
    let mut system = install.boot();
    system.start_everything();
    run_frames(&mut system, 2);
    assert_eq!(system.kernel.borrow().config.target_fps, 60);

    // Write the config the way the settings app does, then reboot into it. This is the
    // whole reason reboot exists: settings that only apply at boot should not need the
    // process restarted from a terminal.
    {
        let mut kernel = system.kernel.borrow_mut();
        kernel.config.target_fps = 30;
        let path = kernel.paths.system_toml();
        let config = kernel.config.clone();
        retros::config::write_toml(&path, &config).unwrap();
    }
    system.shutdown_all();

    let system = retros::boot_system_with_screen(&install.root, Some((640, 480))).unwrap();
    assert_eq!(
        system.kernel.borrow().config.target_fps,
        30,
        "a reboot should read the config back off disk"
    );
}
