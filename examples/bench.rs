//! Where the frame time goes.
//!
//! `cargo run --release -p retros --example bench -- [frames] [scale]`
//!
//! Boots the real desktop headlessly and times each stage separately, because "it feels
//! slow" is not actionable and the four stages have completely different fixes: app ticks
//! are the packages' problem, compositing is the blitter's, scaling is the presenter's,
//! and the palette/overlay passes are the profile's.

use std::time::Instant;

use retros::display::{Font, FrameBuffer};

fn main() -> anyhow::Result<()> {
    let mut args = std::env::args().skip(1);
    let frames: u32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(120);
    let scale: u32 = args.next().and_then(|v| v.parse().ok()).unwrap_or(2);

    let root = retros::boot::locate_root();
    let mut system = retros::boot_system(&root)?;

    let boot_package = system.kernel.borrow().config.boot_package.clone();
    if !boot_package.is_empty() {
        system.launch(&boot_package, "")?;
    }
    system.start_services();
    for id in ["file-manager", "console"] {
        let _ = system.launch(id, "");
    }

    let (w, h) = system.kernel.borrow().screen;
    let mut fb = FrameBuffer::new(w, h);
    let mut present = FrameBuffer::new(w * scale, h * scale);

    let (mut tick_ms, mut comp_ms, mut scale_ms, mut post_ms) = (0.0, 0.0, 0.0, 0.0);

    for _ in 0..frames {
        let t0 = Instant::now();
        system.tick_all(1.0 / 60.0);
        tick_ms += t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = Instant::now();
        {
            let kernel = system.kernel.borrow();
            let font: Font = kernel.font.clone();
            kernel.compositor.composite(&mut fb, &font);
        }
        comp_ms += t1.elapsed().as_secs_f64() * 1000.0;

        let t2 = Instant::now();
        {
            let mut kernel = system.kernel.borrow_mut();
            retros::api::apply_screen_commands(&mut kernel, &mut fb);
            retros::api::draw_system_cursor(&kernel, &mut fb);
            kernel.display.palette.apply(fb.pixels_mut());
        }
        post_ms += t2.elapsed().as_secs_f64() * 1000.0;

        let t3 = Instant::now();
        present.blit_scaled(&fb, 0, 0, w * scale, h * scale, false);
        scale_ms += t3.elapsed().as_secs_f64() * 1000.0;
    }

    let n = frames as f64;
    let total = (tick_ms + comp_ms + post_ms + scale_ms) / n;
    println!("{frames} frames at {w}x{h}, presented at {}x{}", w * scale, h * scale);
    println!("  app ticks     {:>7.2} ms", tick_ms / n);
    println!("  composite     {:>7.2} ms", comp_ms / n);
    println!("  screen+palette{:>7.2} ms", post_ms / n);
    println!("  scale up      {:>7.2} ms", scale_ms / n);
    println!("  -------------------------");
    println!("  total         {:>7.2} ms  ({:.0} fps ceiling)", total, 1000.0 / total);

    system.shutdown_all();
    Ok(())
}
