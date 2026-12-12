//! While files are dragged over the window, winit 0.30 on macOS reports that they hover but not
//! where the pointer is: no pointer event arrives until the drag ends. The Edit window shows
//! where a dragged audio file would land and places it at the release point, so for the length
//! of the drag the pointer position is read from the system and fed to egui.

use objc2::MainThreadMarker;
use objc2_app_kit::{NSEvent, NSScreen};

/// Add the pointer's position to `raw` while files hover over the window or were just dropped
/// on it, and keep the frames coming: nothing else would ask for one during the drag.
pub fn feed(ctx: &egui::Context, raw: &mut egui::RawInput) {
    if raw.hovered_files.is_empty() && raw.dropped_files.is_empty() {
        return;
    }
    let Some(mtm) = MainThreadMarker::new() else { return };
    let Some(inner) = raw.viewports.get(&raw.viewport_id).and_then(|v| v.inner_rect) else { return };
    // AppKit measures from the bottom left of the primary screen, winit and egui from its top left.
    let Some(primary) = NSScreen::screens(mtm).firstObject() else { return };
    let mouse = NSEvent::mouseLocation();
    raw.events.push(egui::Event::PointerMoved(window_point((mouse.x, mouse.y), primary.frame().size.height, ctx.zoom_factor(), inner.min)));
    ctx.request_repaint();
}

/// The egui position of a screen point `mouse` (AppKit points, y up from the bottom of the
/// primary screen, which is `primary_height` high) in a window whose content starts at `inner`
/// (egui points from the top left of the primary screen) at interface scale `zoom`.
fn window_point(mouse: (f64, f64), primary_height: f64, zoom: f32, inner: egui::Pos2) -> egui::Pos2 {
    let zoom = f64::from(if zoom > 0.0 { zoom } else { 1.0 });
    egui::pos2((mouse.0 / zoom) as f32 - inner.x, ((primary_height - mouse.1) / zoom) as f32 - inner.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn screen_points_become_window_points() {
        // A 1440 x 900 primary screen; the window's content starts 100 right and 50 down.
        let inner = egui::pos2(100.0, 50.0);
        assert_eq!(window_point((100.0, 850.0), 900.0, 1.0, inner), egui::pos2(0.0, 0.0));
        assert_eq!(window_point((340.0, 650.0), 900.0, 1.0, inner), egui::pos2(240.0, 200.0));
        // At an interface scale of 1.5, egui's points are larger: the content's origin is given
        // in them, and the same screen point is fewer of them away.
        assert_eq!(window_point((300.0, 600.0), 900.0, 1.5, egui::pos2(100.0, 50.0)), egui::pos2(100.0, 150.0));
    }
}
