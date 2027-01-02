use crate::{MainWindow, SoundApp, theme::Tokens};
use egui::{Context, DragAndDrop, Event, LayerId, Order, PointerButton, Rect, Response, Stroke, ViewportId};
use serde_json::json;
use soundcraft_model::TrackId;

/// Stroke width of the line that marks the drop gap.
pub const DROP_MARKER_WIDTH: f32 = 2.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Tracks(MainWindow),
    Edit,
    /// The strips of the Mix window, which stand side by side.
    Mix,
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

/// Ends a drag of `view` without moving its track.
pub(crate) fn cancel(ctx: &Context, view: View) {
    if DragAndDrop::payload::<TrackDrag>(ctx).is_some_and(|drag| drag.view == view && drag.viewport_id == ctx.viewport_id()) {
        DragAndDrop::clear_payload(ctx);
    }
}

/// The view owns the drag after its source row scrolls away. Preview folder bodies and gap markers
/// in their respective zones, and leave the document untouched until the primary button releases.
/// `rows` have their top and bottom, or a Mix strip its left and right, and `scroll` is the offset that way and its most.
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
    let (focused, held, release_pos, dt) = ctx.input(|i| {
        let release_pos = i.events.iter().find_map(|event| match event {
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, .. } => Some(*pos),
            _ => None,
        });
        (i.focused, i.pointer.primary_down(), release_pos, i.stable_dt)
    });
    let released = release_pos.is_some();
    // Losing focus during the gesture cancels it; a drag that began unfocused (scripted input) is not cancelled.
    if drag.document != app.doc_epoch || (drag.focused && !focused) || (!held && !released) {
        DragAndDrop::clear_payload(ctx);
        return None;
    }
    // Motion later in the same pass can move the preview but must not retarget a completed drop.
    let p = release_pos.or_else(|| ctx.pointer_latest_pos())?;

    // The way the tracks follow one another: down, or to the right in the Mix.
    let across = view == View::Mix;
    let (along, shown) = if across { (p.x, viewport.x_range()) } else { (p.y, viewport.y_range()) };
    let between = |from: f32, to: f32| {
        if across { viewport.with_min_x(from).with_max_x(to) } else { viewport.with_min_y(from).with_max_y(to) }
    };
    let clamped = along.clamp(shown.min, shown.max);
    let mut marker = shown.min;
    let mut rows = rows.peekable();
    rows.peek()?;
    let (folder_target, moving, end, gap_to, invalid_folder) = {
        let s = app.engine.session();
        s.track_index(drag.track)?;
        let mut folder_target = None;
        let before = rows.find_map(|(id, top, bottom)| {
            let quarter = (bottom - top) * 0.25;
            if along >= top + quarter && along <= bottom - quarter && viewport.contains(p) && s.track(id).is_some_and(|track| track.is_folder()) {
                folder_target = Some((id, between(top + quarter, bottom - quarter)));
            }
            if clamped < (top + bottom) * 0.5 {
                marker = top;
                Some(id)
            } else {
                marker = bottom;
                None
            }
        });
        let needs_moving = folder_target.is_some() || released;
        let moving = needs_moving.then(|| soundcraft_engine::folders::dragged_tracks(s, drag.track));
        let invalid = folder_target.as_ref().is_some_and(|(target, _)| {
            moving.as_ref().is_some_and(|roots| roots.iter().any(|root| *root == *target || soundcraft_engine::folders::is_inside(s, *target, *root)))
        });
        let gap_to = if released && folder_target.is_none() {
            let gap = before.and_then(|track| s.track_index(track)).unwrap_or(s.tracks.len());
            moving.as_ref().and_then(|tracks| soundcraft_engine::folders::drop_index(s, tracks, gap))
        } else {
            None
        };
        let end = s.tracks.len();
        (folder_target, moving, end, gap_to, invalid)
    };

    if released {
        DragAndDrop::clear_payload(ctx);
        // The engine moves a folder with its members and sets membership from the drop position, and
        // a selected track brings the rest of the selection. `drop_index` leaves the dragged row where
        // it is when dropped in the gap just above it. The one just below lands before the next listed
        // row, which takes a folder's last member out of the folder (a closed folder's hidden members
        // move with it, so it can't land after them).
        if let Some((folder, _)) = folder_target {
            if !invalid_folder {
                let ids: Vec<u64> = moving.as_ref().into_iter().flatten().map(|track| track.0).collect();
                let _ = app.run("track.move", json!({"tracks": ids, "to": end, "folder": folder.0}));
            }
        } else if let Some(to) = gap_to {
            let ids: Vec<u64> = moving.as_ref().into_iter().flatten().map(|track| track.0).collect();
            let _ = app.run("track.move", json!({"tracks": ids, "to": to}));
        }
        return None;
    }
    // A pane this short has no room for a marker or an edge zone, but a release above still drops.
    if shown.span() <= 2.0 {
        return None;
    }

    let line = marker.clamp(shown.min + 1.0, shown.max - 1.0);
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("track_reorder_marker"))).with_clip_rect(viewport);
    if !invalid_folder {
        let t = Tokens::current();
        let color = match view {
            View::Edit => crate::edit_window::drop_mark(&t),
            View::Tracks(_) => t.accent,
            View::Mix => crate::widgets::focus_ring_colors(&t)[0],
        };
        let mark = Stroke::new(DROP_MARKER_WIDTH, color);
        // A strip has light and dark parts, so there the mark has an edge that stands out where it doesn't.
        let edge = across.then(|| Stroke::new(DROP_MARKER_WIDTH + 2.0, crate::widgets::focus_ring_colors(&t)[1]));
        for stroke in edge.into_iter().chain([mark]) {
            if let Some((_, rect)) = folder_target {
                painter.rect_stroke(rect, 0.0, stroke, egui::StrokeKind::Inside);
            } else if across {
                painter.vline(line, viewport.y_range(), stroke);
            } else {
                painter.hline(viewport.x_range(), line, stroke);
            }
        }
    }

    let edge = 24.0_f32.min(shown.span() * 0.25);
    let back = ((shown.min + edge - along) / edge).clamp(0.0, 1.0);
    let on = ((along - shown.max + edge) / edge).clamp(0.0, 1.0);
    let delta = 720.0 * (on - back) * dt.clamp(0.0, 0.05);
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
    use egui::{Modifiers, Pos2, RawInput, pos2};

    fn release_then_move(app: &mut SoundApp, track: TrackId, release: Pos2, later: Pos2) {
        let ctx = Context::default();
        crate::framework::install_headless(&ctx);
        let pane = Rect::from_min_max(pos2(0.0, 0.0), pos2(200.0, 120.0));
        let ids: Vec<_> = app.engine.session().tracks.iter().map(|track| track.id).collect();
        let rows = || ids.iter().copied().enumerate().map(|(i, id)| (id, i as f32 * 20.0, i as f32 * 20.0 + 16.0));
        let input = |events| RawInput {
            screen_rect: Some(Rect::from_min_max(pos2(0.0, 0.0), pos2(240.0, 160.0))),
            events,
            focused: false,
            ..Default::default()
        };
        let button = |pressed| Event::PointerButton { pos: release, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        let view = View::Tracks(MainWindow::Edit);
        ctx.run_ui(input(vec![Event::PointerMoved(release), button(true)]), |ui| {
            DragAndDrop::set_payload(ui.ctx(), TrackDrag { track, view, viewport_id: ViewportId::ROOT, document: app.doc_epoch, focused: false });
        })
        .textures_delta
        .clear();
        ctx.run_ui(input(vec![button(false), Event::PointerMoved(later)]), |ui| {
            assert!(ui.input(|i| i.pointer.button_released(PointerButton::Primary)));
            assert_eq!(ui.ctx().pointer_latest_pos(), Some(later), "both events must reach the same pass");
            update(app, ui.ctx(), view, pane, rows(), (0.0, 0.0));
            assert!(DragAndDrop::payload::<TrackDrag>(ui.ctx()).is_none());
        })
        .textures_delta
        .clear();
    }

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

    #[test]
    fn folder_row_drop_moves_the_selection_into_routing_folder_in_one_undo() -> soundcraft_engine::Result<()> {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 4}))?;
        let folder = engine.execute("track.new", &json!({"kind": "folder", "name": "Routing"}))?["tracks"][0].as_u64().expect("folder id");
        let ids: Vec<TrackId> = engine.session().tracks.iter().map(|track| track.id).collect();
        engine.session_mut().edit.selected_tracks = vec![ids[1], ids[2]];
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        let folder_row = app.engine.session().track_index(TrackId(folder)).unwrap() as f32 * 20.0;
        let drop = pos2(80.0, folder_row + 8.0);
        let before_order: Vec<_> = app.engine.session().tracks.iter().map(|track| track.id).collect();
        let undo_before = app.engine.undo_history().len();
        release_then_move(&mut app, ids[1], drop, pos2(80.0, 1.0));
        let s = app.engine.session();
        let destination = soundcraft_model::TrackId(folder);
        assert_eq!(s.track(ids[1]).unwrap().folder, Some(destination));
        assert_eq!(s.track(ids[2]).unwrap().folder, Some(destination));
        assert_eq!(s.track(ids[1]).unwrap().mixer.output, s.track(destination).unwrap().mixer.input);
        assert_eq!(s.track(ids[2]).unwrap().mixer.output, s.track(destination).unwrap().mixer.input);
        assert!(s.track_index(ids[1]).unwrap() < s.track_index(ids[2]).unwrap());
        assert_eq!(app.engine.undo_history().len(), undo_before + 1);
        assert!(app.engine.undo());
        let s = app.engine.session();
        assert_eq!(s.tracks.iter().map(|track| track.id).collect::<Vec<_>>(), before_order);
        assert_eq!(s.track(ids[1]).unwrap().folder, None);
        assert_eq!(s.track(ids[2]).unwrap().folder, None);
        Ok(())
    }

    #[test]
    fn later_motion_neither_retargets_a_gap_drop_nor_rescues_a_self_drop() -> soundcraft_engine::Result<()> {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 3}))?;
        engine.execute("track.new", &json!({"kind": "folder", "name": "Routing"}))?;
        let ids: Vec<TrackId> = engine.session().tracks.iter().map(|track| track.id).collect();
        engine.session_mut().edit.selected_tracks.clear();
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        let order = |app: &SoundApp| app.engine.session().tracks.iter().map(|track| track.id).collect::<Vec<_>>();
        let gap = pos2(80.0, 1.0);
        let body = pos2(80.0, 68.0);
        let undo_before = app.engine.undo_history().len();

        release_then_move(&mut app, ids[2], gap, body);
        let after_gap = [ids[2], ids[0], ids[1], ids[3]];
        assert_eq!(order(&app), after_gap);
        assert_eq!(app.engine.session().track(ids[2]).unwrap().folder, None);
        assert_eq!(app.engine.undo_history().len(), undo_before + 1);

        release_then_move(&mut app, ids[3], body, gap);
        assert_eq!(order(&app), after_gap);
        assert_eq!(app.engine.session().track(ids[3]).unwrap().folder, None);
        assert_eq!(app.engine.undo_history().len(), undo_before + 1);
        Ok(())
    }
}
