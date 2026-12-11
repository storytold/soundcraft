use crate::{MainWindow, SoundApp, theme::Tokens};
use egui::{Context, DragAndDrop, LayerId, Order, PointerButton, Rect, Response, Stroke, ViewportId, pos2};
use serde_json::json;
use soundcraft_model::TrackId;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Tracks(MainWindow),
    Edit,
}

struct TrackDrag {
    track: TrackId,
    view: View,
    viewport_id: ViewportId,
    document: u64,
}

pub(crate) fn begin(app: &SoundApp, response: &Response, track: TrackId, view: View) {
    response.dnd_set_drag_payload(TrackDrag { track, view, viewport_id: response.ctx.viewport_id(), document: app.doc_epoch });
}

/// The view owns the drag after its source row scrolls away. Use the same gap for the
/// marker and the drop, and leave the document untouched until the primary button releases.
pub(crate) fn update(
    app: &mut SoundApp,
    ctx: &Context,
    view: View,
    viewport: Rect,
    rows: impl Iterator<Item = (TrackId, f32, f32)>,
    scroll: (f32, f32),
) -> Option<f32> {
    let drag = DragAndDrop::payload::<TrackDrag>(ctx)?;
    // An embedded Mix window shares the root viewport with Edit but owns its own Tracks pane.
    if drag.view != view || drag.viewport_id != ctx.viewport_id() {
        return None;
    }
    let (focused, held, released, dt) =
        ctx.input(|i| (i.focused, i.pointer.primary_down(), i.pointer.button_released(PointerButton::Primary), i.stable_dt));
    if drag.document != app.doc_epoch || !focused || (!held && !released) {
        DragAndDrop::clear_payload(ctx);
        return None;
    }
    let p = ctx.pointer_latest_pos()?;
    if viewport.height() <= 2.0 {
        return None;
    }

    let y = p.y.clamp(viewport.min.y, viewport.max.y);
    let mut marker = viewport.min.y;
    let mut previous = None;
    let mut rows = rows.peekable();
    rows.peek()?;
    let before = rows.find_map(|(id, top, bottom)| {
        if y < (top + bottom) * 0.5 {
            marker = top;
            Some(id)
        } else {
            marker = bottom;
            previous = Some(id);
            None
        }
    });
    let s = app.engine.session();
    let from = s.track_index(drag.track)?;
    let gap = before.and_then(|track| s.track_index(track)).unwrap_or(s.tracks.len());

    if released {
        DragAndDrop::clear_payload(ctx);
        let to = if gap > from { gap - 1 } else { gap };
        // A listed gap just after the source is still adjacent, even if it hides folder members.
        let stays_in_list = matches!(view, View::Tracks(_)) && previous == Some(drag.track);
        if to != from && !stays_in_list {
            let _ = app.run("track.move", json!({"track": drag.track.0, "to": to}));
        }
        return None;
    }

    let line = marker.clamp(viewport.min.y + 1.0, viewport.max.y - 1.0);
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("track_reorder_marker")))
        .with_clip_rect(viewport)
        .line_segment([pos2(viewport.min.x, line), pos2(viewport.max.x, line)], Stroke::new(2.0, Tokens::current().accent));

    let edge = 24.0_f32.min(viewport.height() * 0.25);
    let up = ((viewport.min.y + edge - p.y) / edge).clamp(0.0, 1.0);
    let down = ((p.y - viewport.max.y + edge) / edge).clamp(0.0, 1.0);
    let delta = 720.0 * (down - up) * dt.clamp(0.0, 0.05);
    let (offset, max) = scroll;
    let next = (offset + delta).clamp(0.0, max);
    if delta == 0.0 || next == offset {
        return None;
    }
    ctx.request_repaint();
    Some(next)
}
