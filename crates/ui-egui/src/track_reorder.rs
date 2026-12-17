use crate::{MainWindow, SoundApp, theme::Tokens};
use egui::{Context, DragAndDrop, LayerId, Order, PointerButton, Rect, Response, Stroke, ViewportId, pos2};
use serde_json::json;
use soundcraft_model::TrackId;

/// Stroke width of the line that marks the drop gap.
pub const DROP_MARKER_WIDTH: f32 = 2.0;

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
    /// Whether the window had focus when the drag began. Scripted gestures never have it.
    focused: bool,
}

pub(crate) fn begin(app: &SoundApp, response: &Response, track: TrackId, view: View) {
    let focused = response.ctx.input(|i| i.focused);
    response.dnd_set_drag_payload(TrackDrag { track, view, viewport_id: response.ctx.viewport_id(), document: app.doc_epoch, focused });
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
    // Losing focus during the gesture cancels it; a drag that began unfocused (scripted input) is not cancelled.
    if drag.document != app.doc_epoch || (drag.focused && !focused) || (!held && !released) {
        DragAndDrop::clear_payload(ctx);
        return None;
    }
    let p = ctx.pointer_latest_pos()?;

    let y = p.y.clamp(viewport.min.y, viewport.max.y);
    let mut marker = viewport.min.y;
    let mut rows = rows.peekable();
    rows.peek()?;
    let before = rows.find_map(|(id, top, bottom)| {
        if y < (top + bottom) * 0.5 {
            marker = top;
            Some(id)
        } else {
            marker = bottom;
            None
        }
    });
    let s = app.engine.session();
    s.track_index(drag.track)?;
    let gap = before.and_then(|track| s.track_index(track)).unwrap_or(s.tracks.len());

    if released {
        DragAndDrop::clear_payload(ctx);
        // The engine moves a folder with its members and sets membership from the drop position, and
        // a selected track brings the rest of the selection. `drop_index` leaves the dragged row where
        // it is when dropped in the gap just above it. The one just below lands before the next listed
        // row, which takes a folder's last member out of the folder (a closed folder's hidden members
        // move with it, so it can't land after them).
        let moving = soundcraft_engine::folders::dragged_tracks(s, drag.track);
        if let Some(to) = soundcraft_engine::folders::drop_index(s, &moving, gap) {
            let ids: Vec<u64> = moving.iter().map(|track| track.0).collect();
            let _ = app.run("track.move", json!({"tracks": ids, "to": to}));
        }
        return None;
    }
    // A pane this short has no room for a marker or an edge zone, but a release above still drops.
    if viewport.height() <= 2.0 {
        return None;
    }

    let line = marker.clamp(viewport.min.y + 1.0, viewport.max.y - 1.0);
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("track_reorder_marker")))
        .with_clip_rect(viewport)
        .line_segment([pos2(viewport.min.x, line), pos2(viewport.max.x, line)], Stroke::new(DROP_MARKER_WIDTH, Tokens::current().accent));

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

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Event, Modifiers, RawInput};

    #[test]
    fn same_viewport_release_uses_the_originating_tracks_pane_gap() -> soundcraft_engine::Result<()> {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 6}))?;
        // `track.new` selects the tracks it makes, and a selected track brings the whole selection.
        engine.session_mut().edit.selected_tracks.clear();
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        let order = |app: &SoundApp| app.engine.session().tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let before = order(&app);
        assert_eq!(before.len(), 6);
        let undo_before = app.engine.undo_history().len();
        let source = before[2];
        let ctx = Context::default();
        crate::framework::install_headless(&ctx);
        let drop = pos2(250.0, 35.0);
        let input = |pressed| RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 150.0))),
            events: vec![
                Event::PointerMoved(drop),
                Event::PointerButton { pos: drop, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ],
            focused: false,
            ..Default::default()
        };
        let edit = Rect::from_min_max(pos2(0.0, 0.0), pos2(160.0, 65.0));
        let mix = Rect::from_min_max(pos2(200.0, 0.0), pos2(360.0, 65.0));
        let rows = |first_center| {
            before.iter().copied().enumerate().map(move |(index, id)| {
                let center = first_center + index as f32 * 20.0;
                (id, center - 8.0, center + 8.0)
            })
        };

        ctx.run_ui(input(true), |ui| {
            assert_eq!(ui.ctx().viewport_id(), ViewportId::ROOT);
            DragAndDrop::set_payload(
                ui.ctx(),
                TrackDrag {
                    track: source,
                    view: View::Tracks(MainWindow::Mix),
                    viewport_id: ViewportId::ROOT,
                    document: app.doc_epoch,
                    focused: false,
                },
            );
        })
        .textures_delta
        .clear();

        ctx.run_ui(input(false), |ui| {
            let ctx = ui.ctx();
            assert_eq!(ctx.viewport_id(), ViewportId::ROOT);
            assert!(ctx.input(|i| i.pointer.button_released(PointerButton::Primary)));
            // At this Y, Edit would insert before track 2, while Mix inserts before track 5.
            assert_eq!(update(&mut app, ctx, View::Tracks(MainWindow::Edit), edit, rows(20.0), (0.0, 80.0)), None);
            assert!(DragAndDrop::payload::<TrackDrag>(ctx).is_some());
            assert_eq!(order(&app), before);
            assert_eq!(app.engine.undo_history().len(), undo_before);

            assert_eq!(update(&mut app, ctx, View::Tracks(MainWindow::Mix), mix, rows(-40.0), (60.0, 80.0)), None);
            assert!(DragAndDrop::payload::<TrackDrag>(ctx).is_none());
            assert_eq!(order(&app), [before[0], before[1], before[3], source, before[4], before[5]]);
            assert_eq!(app.engine.undo_history().len(), undo_before + 1);
        })
        .textures_delta
        .clear();

        assert!(app.engine.undo());
        assert_eq!(order(&app), before);
        assert_eq!(app.engine.undo_history().len(), undo_before);
        Ok(())
    }

    #[test]
    fn release_over_a_pane_too_short_for_a_marker_still_drops() -> soundcraft_engine::Result<()> {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 4}))?;
        // `track.new` selects the tracks it makes, and a selected track brings the whole selection.
        engine.session_mut().edit.selected_tracks.clear();
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        let order = |app: &SoundApp| app.engine.session().tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let before = order(&app);
        let ctx = Context::default();
        crate::framework::install_headless(&ctx);
        let at = pos2(50.0, 100.0);
        let input = |pressed| RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 150.0))),
            events: vec![
                Event::PointerMoved(at),
                Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE },
            ],
            focused: false,
            ..Default::default()
        };
        let pane = Rect::from_min_max(pos2(0.0, 60.0), pos2(160.0, 62.0));
        let rows = || before.iter().copied().enumerate().map(|(index, id)| (id, index as f32 * 20.0, index as f32 * 20.0 + 16.0));
        let view = View::Tracks(MainWindow::Mix);

        ctx.run_ui(input(true), |ui| {
            DragAndDrop::set_payload(
                ui.ctx(),
                TrackDrag { track: before[0], view, viewport_id: ViewportId::ROOT, document: app.doc_epoch, focused: false },
            );
        })
        .textures_delta
        .clear();
        ctx.run_ui(input(false), |ui| {
            assert_eq!(update(&mut app, ui.ctx(), view, pane, rows(), (0.0, 0.0)), None);
        })
        .textures_delta
        .clear();

        assert_ne!(order(&app), before, "the release moved no track");
        Ok(())
    }
}
