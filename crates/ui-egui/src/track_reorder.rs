use crate::{MainWindow, SoundApp, theme::Tokens};
use egui::{Context, DragAndDrop, Event, LayerId, Order, PointerButton, Pos2, Rect, Response, Stroke, Ui, ViewportId, pos2};
use serde_json::json;
use soundcraft_model::TrackId;

/// Stroke width of the line that marks the drop gap.
pub const DROP_MARKER_WIDTH: f32 = 3.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    Tracks(MainWindow),
    Edit,
    /// The mixer's strips, which run across.
    Strips,
}

/// The strips are handled as rows: across becomes down.
fn flip(p: Pos2) -> Pos2 {
    pos2(p.y, p.x)
}

fn flip_rect(r: Rect) -> Rect {
    Rect::from_min_max(flip(r.min), flip(r.max))
}

struct TrackDrag {
    track: TrackId,
    view: View,
    viewport_id: ViewportId,
    document: u64,
    /// Whether the window had focus when the drag began. Scripted gestures never have it.
    focused: bool,
    /// Where the button went down: let go there, the track stays.
    from: Option<Pos2>,
    /// Ctrl was held: the whole selection comes along.
    selection: bool,
}

impl TrackDrag {
    fn new(app: &SoundApp, ctx: &Context, track: TrackId, view: View) -> TrackDrag {
        let (focused, from, selection) = ctx.input(|i| (i.focused, i.pointer.press_origin(), i.modifiers.command));
        TrackDrag { track, view, viewport_id: ctx.viewport_id(), document: app.doc_epoch, focused, from, selection }
    }
}

/// How long the button is held on a track header or strip, without moving, to pick the track up.
pub(crate) const HOLD_SECONDS: f64 = 0.35;
/// The hand's own movement while it holds still.
const STILL: f32 = 6.0;

pub(crate) fn begin(app: &SoundApp, response: &Response, track: TrackId, view: View) {
    if response.drag_started() || response.dragged() {
        response.dnd_set_drag_payload(TrackDrag::new(app, &response.ctx, track, view));
    }
}

/// Picks `track` up when the button is pressed on `head`, its header or strip, and drawn away or held: not on `keys`, nor on
/// a control that is dragged itself. `own` is the name plate, which picks it up as well.
pub(crate) fn begin_held(app: &SoundApp, ui: &Ui, track: TrackId, view: View, head: Rect, keys: Rect, own: egui::Id) {
    let ctx = ui.ctx();
    let Some((from, since, still)) = ui.input(|i| {
        let p = &i.pointer;
        let (from, since) = (p.press_origin()?, p.press_start_time()?);
        let still = p.latest_pos().is_some_and(|at| at.distance(from) <= STILL);
        (p.primary_down() && !p.secondary_down()).then_some((from, i.time - since, still))
    }) else {
        return;
    };
    let on_head = head.intersect(ui.clip_rect()).contains(from) && !keys.contains(from) && ctx.layer_id_at(from) == Some(ui.layer_id());
    // A drag that began in the Edit window goes on over the mixer's strips when the windows change.
    if !on_head || app.gesture.is_some() || DragAndDrop::has_any_payload(ctx) {
        return;
    }
    // By where the button went down: the pointer may be anywhere by now.
    let dragged_itself = ctx.viewport(|v| {
        let mut under = v.prev_pass.widgets.get_layer(ui.layer_id()).filter(|w| w.interact_rect.contains(from) && w.id != own);
        under.any(|w| w.enabled && w.sense.senses_drag() && head.expand(3.0).contains_rect(w.rect))
    });
    if dragged_itself {
        return;
    }
    if !still || since >= HOLD_SECONDS {
        DragAndDrop::set_payload(ctx, TrackDrag::new(app, ctx, track, view));
        ctx.request_repaint();
    } else {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(HOLD_SECONDS - since));
    }
}

/// The tracks in the hand: the one that was taken, or with Ctrl the whole selection when it is part of it. New tracks and
/// the members of a group are selected together, and taking them all along would leave them in the same order.
fn in_hand(app: &SoundApp, drag: &TrackDrag) -> Vec<TrackId> {
    if drag.selection { soundcraft_engine::folders::dragged_tracks(app.engine.session(), drag.track) } else { vec![drag.track] }
}

/// Whether `track` is among those in the hand in `view`.
pub(crate) fn is_held(app: &SoundApp, ctx: &Context, track: TrackId, view: View) -> bool {
    DragAndDrop::payload::<TrackDrag>(ctx).is_some_and(|d| d.view == view && in_hand(app, &d).contains(&track))
}

/// The names of the tracks in the hand, beside the pointer.
fn draw_names(app: &SoundApp, ctx: &Context, drag: &TrackDrag) {
    let Some(at) = ctx.pointer_latest_pos() else { return };
    let t = Tokens::current();
    let s = app.engine.session();
    let names: Vec<&str> = in_hand(app, drag).iter().filter_map(|id| s.track(*id)).map(|t| t.name.as_str()).collect();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, egui::Id::unique("track_reorder_name")));
    let text = painter.layout_no_wrap(format!("\u{2022} {}", names.join(", ")), crate::theme::bold(12.0), t.text);
    let r = Rect::from_min_size(at + egui::vec2(14.0, 12.0), text.size() + egui::vec2(12.0, 6.0));
    painter.rect(r, 3.0, t.panel_bg2, Stroke::new(1.0, t.accent), egui::StrokeKind::Inside);
    painter.galley(r.min + egui::vec2(6.0, 3.0), text, t.text);
}

/// The view owns the drag after its source row scrolls away. Preview folder bodies and gap markers
/// in their respective zones, and leave the document untouched until the primary button releases.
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

    if released && drag.from.is_some_and(|from| from.distance(p) <= STILL) {
        DragAndDrop::clear_payload(ctx);
        return None;
    }

    let across = view == View::Strips;
    let (seen, turned) = (viewport, |r: Rect| if across { flip_rect(r) } else { r });
    let (p, viewport) = (if across { flip(p) } else { p }, turned(viewport));
    let y = p.y.clamp(viewport.min.y, viewport.max.y);
    let mut marker = viewport.min.y;
    let mut rows = rows.peekable();
    rows.peek()?;
    let (folder_target, moving, end, gap_to, invalid_folder) = {
        let s = app.engine.session();
        s.track_index(drag.track)?;
        let mut folder_target = None;
        let before = rows.find_map(|(id, top, bottom)| {
            let quarter = (bottom - top) * 0.25;
            if p.y >= top + quarter && p.y <= bottom - quarter && viewport.contains(p) && s.track(id).is_some_and(|track| track.is_folder()) {
                folder_target = Some((id, Rect::from_min_max(pos2(viewport.min.x, top + quarter), pos2(viewport.max.x, bottom - quarter))));
            }
            if y < (top + bottom) * 0.5 {
                marker = top;
                Some(id)
            } else {
                marker = bottom;
                None
            }
        });
        let needs_moving = folder_target.is_some() || released;
        let moving = needs_moving.then(|| in_hand(app, &drag));
        let invalid = folder_target.as_ref().is_some_and(|(target, _)| {
            moving.as_ref().is_some_and(|roots| roots.iter().any(|root| *root == *target || soundcraft_engine::folders::is_inside(s, *target, *root)))
        });
        let gap_to = if released && folder_target.is_none() {
            // Past the last strip the Master still ends the mixer.
            let main = || s.tracks.iter().rposition(|t| across && t.kind == soundcraft_model::TrackKind::Master && t.folder.is_none());
            let gap = before.and_then(|track| s.track_index(track)).or_else(main).unwrap_or(s.tracks.len());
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
        // the selection comes along with Ctrl. `drop_index` leaves the dragged row where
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
    if viewport.height() <= 2.0 {
        return None;
    }

    let line = marker.clamp(viewport.min.y + 1.0, viewport.max.y - 1.0);
    ctx.set_cursor_icon(egui::CursorIcon::Grabbing);
    draw_names(app, ctx, &drag);
    let painter = ctx.layer_painter(LayerId::new(Order::Foreground, egui::Id::unique("track_reorder_marker"))).with_clip_rect(seen);
    if !invalid_folder {
        if let Some((_, rect)) = folder_target {
            painter.rect_stroke(turned(rect), 0.0, Stroke::new(DROP_MARKER_WIDTH, Tokens::current().accent), egui::StrokeKind::Inside);
        } else {
            let ends = [pos2(viewport.min.x, line), pos2(viewport.max.x, line)];
            painter.line_segment(if across { ends.map(flip) } else { ends }, Stroke::new(DROP_MARKER_WIDTH, Tokens::current().accent));
        }
    }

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
    use egui::{Modifiers, Pos2, RawInput};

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
            DragAndDrop::set_payload(
                ui.ctx(),
                TrackDrag { track, view, viewport_id: ViewportId::ROOT, document: app.doc_epoch, focused: false, from: None, selection: true },
            );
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
                    from: None,
                    selection: false,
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
                TrackDrag {
                    track: before[0],
                    view,
                    viewport_id: ViewportId::ROOT,
                    document: app.doc_epoch,
                    focused: false,
                    from: None,
                    selection: false,
                },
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
