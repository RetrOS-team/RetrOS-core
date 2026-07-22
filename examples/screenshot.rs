//! Render the desktop headlessly and write it out as a PPM.
//!
//! `cargo run --example screenshot -- out.ppm console file-manager`
//!
//! There is no window and no event loop: the system is booted through `boot_system`,
//! ticked a few times so apps have drawn, composited, and dumped. That makes it possible
//! to see what the desktop actually looks like from a terminal, in CI, or over ssh --
//! and, unlike a screen grab, it captures only RetrOS.
//!
//! PPM rather than PNG because the `image` crate is a dependency of the library, not of
//! its examples, and a six-line encoder is cheaper than restructuring the manifest.

use std::io::Write;

use retros::display::{Font, FrameBuffer};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let out = args.next().unwrap_or_else(|| "screenshot.ppm".to_owned());
    let extra: Vec<String> = args.collect();

    let root = retros::boot::locate_root();
    let mut system = retros::boot_system(&root)?;

    let boot_package = system.kernel.borrow().config.boot_package.clone();
    if !boot_package.is_empty() {
        system.launch(&boot_package, "")?;
    }
    let defaults = system.kernel.borrow().config.default_packages.clone();
    for id in defaults.iter().chain(extra.iter()) {
        if let Err(e) = system.launch(id, "") {
            eprintln!("screenshot: could not launch {id}: {e:#}");
        }
    }

    // Several frames: an immediate-mode UI needs one to sample input and at least one
    // more before anything that depends on a previous frame's state is right.
    for _ in 0..8 {
        system.tick_all(1.0 / 60.0);
    }

    // `RETROS_SHOT_KEYS=super` presses keys for exactly one frame before the capture, so
    // states that only exist while something is open -- a menu, a dialog -- can be
    // photographed at all. Without it they are unreachable from a headless run.
    if let Ok(keys) = std::env::var("RETROS_SHOT_KEYS") {
        let names: Vec<&'static str> = keys
            .split(',')
            .map(str::trim)
            .filter_map(|name| retros::input::KEY_NAMES.iter().copied().find(|k| *k == name))
            .collect();
        {
            let mut kernel = system.kernel.borrow_mut();
            for name in &names {
                kernel.input.press_key(name, false);
            }
        }
        system.tick_all(1.0 / 60.0);
        {
            let mut kernel = system.kernel.borrow_mut();
            kernel.input.begin_frame();
            for name in &names {
                kernel.input.release_key(name);
            }
        }
        // A second tick with the key released: the menu opened on the press edge, and
        // this is the frame that actually draws it.
        system.tick_all(1.0 / 60.0);
    }

    let (w, h) = system.kernel.borrow().screen;
    let mut fb = FrameBuffer::new(w, h);
    {
        let kernel = system.kernel.borrow();
        let font: Font = kernel.font.clone();
        kernel.compositor.composite(&mut fb, &font);
    }
    {
        let mut kernel = system.kernel.borrow_mut();
        retros::api::apply_screen_commands(&mut kernel, &mut fb);
        retros::api::draw_system_cursor(&kernel, &mut fb);
        kernel.display.palette.apply(fb.pixels_mut());
    }

    let mut file = std::io::BufWriter::new(std::fs::File::create(&out)?);
    write!(file, "P6\n{w} {h}\n255\n")?;
    for px in fb.pixels() {
        file.write_all(&[(px >> 16) as u8, (px >> 8) as u8, *px as u8])?;
    }
    file.flush()?;

    println!("wrote {out} ({w}x{h})");
    system.shutdown_all();
    Ok(())
}
