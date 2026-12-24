pub mod assets;
pub mod x11;

use std::fs;
use std::path::Path;
use std::thread;
use std::time::Duration;

use anyhow::Result;

use crate::controller::LauncherController;
use crate::service::LauncherBackend;
use crate::state::{WIN_HEIGHT, WIN_WIDTH};
use crate::ui::assets::{Framebuffer, SkinAssets};
use crate::ui::x11::{composite_frame, X11Event, X11LauncherWindow};

/// Runs the native X11 presentation loop, forwarding user events to `LauncherController`.
pub fn run_x11_loop<B: LauncherBackend>(controller: &mut LauncherController<B>) -> Result<(), String> {
    let mut win = X11LauncherWindow::open()?;
    win.draw_frame(controller.state());

    while !controller.state().should_quit {
        let mut dirty = controller.poll_worker();

        let events = win.poll_events(controller.state_mut());
        for ev in events {
            match ev {
                X11Event::Expose | X11Event::NeedsRedraw => dirty = true,
                X11Event::Action(action) => {
                    dirty |= controller.handle_action(action);
                }
            }
        }

        if dirty {
            win.draw_frame(controller.state());
        }
        thread::sleep(Duration::from_millis(16));
    }

    Ok(())
}

/// Renders a headless software framebuffer snapshot to PPM (used for automated visual checks).
pub fn render_ppm_snapshot<B: LauncherBackend>(
    controller: &LauncherController<B>,
    path: &Path,
) -> Result<()> {
    let assets = SkinAssets::load();
    let mut fb = Framebuffer::new(WIN_WIDTH, WIN_HEIGHT);
    composite_frame(&mut fb, &assets, controller.state());

    let mut out = Vec::with_capacity(32 + (fb.width * fb.height * 3) as usize);
    out.extend_from_slice(format!("P6\n{} {}\n255\n", fb.width, fb.height).as_bytes());
    for px in fb.pixels.as_chunks::<4>().0 {
        out.push(px[2]);
        out.push(px[1]);
        out.push(px[0]);
    }
    fs::write(path, out)?;
    Ok(())
}
