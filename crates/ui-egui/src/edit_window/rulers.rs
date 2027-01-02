use super::input::{snap, snapping};
use super::layout::{COLUMN_TITLES_H, Column, RULER_H, columns, edit_columns, is_insert_column, sample_at, x_of};
use super::{
    Align2, Color32, GridValue, NoteValue, Range, Rect, Samples, Sense, Session, Shape, SoundApp, Stroke, TimeFormat, Tokens, Ui, bold,
    format_position, json, pos2, regular, rgb, vec2,
};
use crate::controls::EditorUi as _;
use soundcraft_model::{MarkerId, MarkerKind, MemoryLocation};

// ---- rulers ----------------------------------------------------------------------------------

fn ruler_label(id: &str) -> &'static str {
    match id {
        "bars_beats" => "Bars|Beats",
        "min_secs" => "Min:Secs",
        "timecode" => "Timecode",
        "feet_frames" => "Feet+Frames",
        "samples" => "Samples",
        "tempo" => "Tempo",
        "meter" => "Meter",
        "markers" => "Markers",
        "key" => "Key",
        "chords" => "Chords",
        "timecode2" => "Timecode 2",
        "markers2" => "Markers 2",
        "markers3" => "Markers 3",
        "markers4" => "Markers 4",
        "markers5" => "Markers 5",
        "tempo_editor" => "",
        _ => "",
    }
}

pub fn ruler_height(id: &str) -> f32 {
    if id == "tempo_editor" { 56.0 } else { RULER_H }
}

pub(super) fn ruler_ink(ink: Color32, fill: Color32, brightness: i8) -> Color32 {
    if brightness == 0 { ink } else { crate::waveform_appearance::ensure_contrast(ink, fill) }
}

/// The tempo editor: a graph of tempo over time. Click adds a change, Alt-click removes the nearest.
fn tempo_editor(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, tl: Rect, row: Rect) {
    let (colours, sr) = (Tokens::current().rulers, s.sample_rate);
    let brightness = app.surface_brightness().ruler;
    let fill = crate::look::shade_surface(colours.tempo_graph, brightness);
    let line = ruler_ink(colours.tempo_graph_line, fill, brightness);
    let ink = ruler_ink(colours.tempo_graph_text, fill, brightness);
    painter.rect_filled(row, 0.0, fill);
    let (lo, hi) = s.tempo.tempos().iter().fold((f64::MAX, f64::MIN), |(a, b), e| (a.min(e.bpm), b.max(e.bpm)));
    let (lo, hi) = ((lo - 20.0).max(20.0), (hi + 20.0).min(400.0));
    let y_of = |bpm: f64| row.max.y - 4.0 - ((bpm - lo) / (hi - lo).max(1.0)) as f32 * (row.height() - 8.0);
    let mut pts = Vec::new();
    let evs = s.tempo.tempos();
    for (k, e) in evs.iter().enumerate() {
        let x = x_of(s, tl, s.tempo.tick_to_samples(e.tick, sr)).max(tl.min.x);
        let x_next = evs.get(k + 1).map_or(tl.max.x, |n| x_of(s, tl, s.tempo.tick_to_samples(n.tick, sr)));
        pts.push(pos2(x, y_of(e.bpm)));
        pts.push(pos2(x_next.min(tl.max.x), y_of(e.bpm)));
        painter.circle_filled(pos2(x, y_of(e.bpm)), 3.0, line);
    }
    painter.add(Shape::line(pts, Stroke::new(1.5, line)));
    painter.text(pos2(tl.min.x + 4.0, row.min.y + 8.0), Align2::LEFT_CENTER, format!("{hi:.0}"), regular(9.0), ink);
    painter.text(pos2(tl.min.x + 4.0, row.max.y - 8.0), Align2::LEFT_CENTER, format!("{lo:.0}"), regular(9.0), ink);
    let resp = ui.interact(row, ui.scope_id().with("tempo_editor"), Sense::CLICK);
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        let at = snap(s, sample_at(s, tl, p.x).max(0));
        if ui.input(|i| i.modifiers.alt) {
            let near = evs
                .iter()
                .filter(|e| e.tick > 0)
                .min_by_key(|e| ((x_of(s, tl, s.tempo.tick_to_samples(e.tick, sr)) - p.x).abs() * 10.0) as i64)
                .map(|e| s.tempo.tick_to_samples(e.tick, sr));
            if let Some(n) = near {
                let _ = app.run("event.tempo_remove", json!({"at": n}));
            }
        } else {
            let bpm = lo + f64::from((row.max.y - 4.0 - p.y) / (row.height() - 8.0)) * (hi - lo);
            let _ = app.run("event.tempo", json!({"bpm": (bpm * 10.0).round() / 10.0, "at": at}));
        }
    }
}

/// The tempo ruler: a flag and its tempo at each change. Double-click opens the Tempo Change
/// dialog, dragging a flag moves its change, Alt-click removes it.
fn tempo_ruler(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, tl: Rect, row: Rect) {
    let t = Tokens::current();
    let brightness = app.surface_brightness().ruler;
    let fill = crate::look::shade_surface(t.tempo_ruler, brightness);
    let ink = ruler_ink(t.text, fill, brightness);
    let sr = s.sample_rate;
    let mut last_label = f32::MIN;
    // Where each change after the first can be grabbed: its flag and its tempo.
    let mut flags: Vec<(Rect, Samples)> = Vec::new();
    let changes = s.tempo.tempos();
    for (k, ev) in changes.iter().enumerate() {
        let at = s.tempo.tick_to_samples(ev.tick, sr);
        let x = x_of(s, tl, at);
        painter.add(Shape::convex_polygon(
            vec![pos2(x, row.min.y + 3.0), pos2(x + 7.0, row.center().y), pos2(x, row.max.y - 3.0)],
            ruler_ink(t.rulers.tempo_flag, fill, brightness),
            Stroke::NONE,
        ));
        let mut right = x + 9.0;
        if x - last_label > 46.0 {
            last_label = x;
            let note = Rect::from_center_size(pos2(x + 14.0, row.center().y), vec2(14.0, 14.0));
            // A change close before another leaves out the note, so the tempo keeps its room.
            let roomy = changes.get(k + 1).is_none_or(|next| x_of(s, tl, s.tempo.tick_to_samples(next.tick, sr)) - x > 70.0);
            if roomy {
                crate::icons::draw(painter, note, "quarter_note", ink);
            }
            let label = painter.text(
                pos2(x + if roomy { 21.0 } else { 10.0 }, row.center().y),
                Align2::LEFT_CENTER,
                format!("{}", (ev.bpm * 100.0).round() / 100.0),
                bold(RULER_FONT),
                ink,
            );
            right = label.max.x;
        }
        if ev.tick > 0 {
            flags.push((Rect::from_x_y_ranges(x - 3.0..=right, row.y_range()), at));
        }
    }
    // The last one drawn is on top.
    let flag_at = |p: egui::Pos2| flags.iter().rev().find(|(r, _)| r.contains(p)).map(|(_, at)| *at);
    let resp = ui.interact(row, ui.scope_id().with("tempo_ruler"), Sense::CLICK | Sense::DRAG);
    tempo_drag(app, ui, s, tl, row, &resp, flag_at);
    let Some(p) = resp.interact_pointer_pos() else { return };
    if resp.clicked() && ui.input(|i| i.modifiers.alt) {
        if let Some(at) = flag_at(p) {
            let _ = app.run("event.tempo_remove", json!({"at": at}));
        }
    } else if resp.double_clicked() {
        let at = snap(s, sample_at(s, tl, p.x).max(0));
        let bpm = s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(at, sr));
        app.dialogs.set(crate::dialogs::Dialog::TempoChange { at, bpm });
    }
}

/// A tempo change held on its ruler: its tempo, where it and the pointer started, where it would land, and
/// whether the pointer has slid far enough sideways for it to follow.
#[derive(Clone, Copy)]
struct TempoGrab {
    bpm: f64,
    start: Samples,
    from: Samples,
    origin_x: f32,
    slid: bool,
    at: Samples,
}

/// What [`SoundApp::drag_origin`] holds while a tempo change is dragged.
const TEMPO_DRAG: &str = "tempo change";

/// The tempo of the tempo change drawn at `at`.
fn tempo_change_at(s: &Session, at: Samples) -> Option<f64> {
    s.tempo.tempos().iter().find(|x| s.tempo.tick_to_samples(x.tick, s.sample_rate) == at).map(|x| x.bpm)
}

/// What `at` finds under the press of a primary drag, looked up at the press: the view may change before the drag begins.
fn pressed_on<T: Clone + Send + Sync + 'static>(ui: &Ui, key: egui::Id, resp: &egui::Response, at: impl Fn(egui::Pos2) -> Option<T>) -> Option<T> {
    if resp.is_pointer_button_down_on()
        && let Some(p) = ui.input(|i| i.pointer.press_origin().filter(|_| i.pointer.primary_pressed()))
    {
        let found = at(p);
        ui.data_mut(|d| d.insert_temp(key, found));
    }
    ui.data(|d| d.get_temp::<Option<T>>(key)).flatten().filter(|_| resp.drag_started_by(egui::PointerButton::Primary))
}

/// Dragging a tempo change on its ruler, as [`marker_drag`] does a marker: a white flag shows where it
/// lands (snapped to the grid), and the release moves it there with `event.tempo_move`.
fn tempo_drag(
    app: &mut SoundApp,
    ui: &mut Ui,
    s: &Session,
    tl: Rect,
    row: Rect,
    resp: &egui::Response,
    flag_at: impl Fn(egui::Pos2) -> Option<Samples>,
) {
    let key = ui.scope_id().with("tempo_drag");
    if let Some(start) = pressed_on(ui, key.with(app.doc_epoch), resp, flag_at)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(bpm) = tempo_change_at(s, start)
    {
        let from = sample_at(&app.edit_layout.at_press(&app.engine).0, tl, origin.x);
        let grab = TempoGrab { bpm, start, from, origin_x: origin.x, slid: false, at: start };
        ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, grab));
        app.drag_origin = Some((app.doc_epoch, TEMPO_DRAG.into()));
    }
    let Some(mut grab) = ui.ctx().memory(|mem| mem.data.get_temp::<TempoGrab>(key)) else { return };
    // An Undo, a Redo or another session since the press: another change may now be where this one was.
    if app.drag_origin.as_ref().is_none_or(|(doc, what)| *doc != app.doc_epoch || what != TEMPO_DRAG) {
        ui.ctx().memory_mut(|mem| mem.data.remove::<TempoGrab>(key));
        return;
    }
    // The release frame may carry no pointer position: the change lands where it was last shown.
    if let Some(p) = resp.interact_pointer_pos() {
        grab.slid |= (p.x - grab.origin_x).abs() >= MARKER_SLIDE;
        grab.at = if grab.slid { snap(s, (grab.start + sample_at(s, tl, p.x) - grab.from).max(0)) } else { grab.start };
    }
    if resp.drag_stopped() || !resp.dragged() {
        ui.ctx().memory_mut(|mem| mem.data.remove::<TempoGrab>(key));
        app.drag_origin = None;
        // Only the primary button's release drops it; Escape cancels.
        let released = !ui.input(|i| i.key_pressed(egui::Key::Escape));
        // A script may have put another tempo there meanwhile: that one isn't the one held.
        let same = tempo_change_at(s, grab.start) == Some(grab.bpm);
        if resp.drag_stopped_by(egui::PointerButton::Primary) && released && same && grab.at != grab.start {
            let _ = app.run("event.tempo_move", json!({"from": grab.start, "to": grab.at}));
        }
        return;
    }
    ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, grab));
    // Light on dark, so it stands out on the ruler's green in every theme.
    let x = x_of(s, tl, grab.at);
    let (top, bottom) = (row.min.y + 1.0, row.max.y - 1.0);
    let painter = ui.painter().with_clip_rect(row);
    painter.line_segment([pos2(x, top), pos2(x, bottom)], Stroke::new(5.0, Color32::BLACK));
    let flag = vec![pos2(x, top + 1.0), pos2(x + 10.0, row.center().y), pos2(x, bottom - 1.0)];
    painter.add(Shape::convex_polygon(flag, Color32::WHITE, Stroke::new(1.5, Color32::BLACK)));
    painter.line_segment([pos2(x, top), pos2(x, bottom)], Stroke::new(2.0, Color32::WHITE));
}

/// A marker held on its ruler: which one, where it and the pointer started, where it would land,
/// and whether the pointer has slid far enough sideways for it to follow.
#[derive(Clone, Copy)]
struct MarkerGrab {
    id: u64,
    start: Samples,
    from: Samples,
    origin_x: f32,
    slid: bool,
    at: Samples,
}

/// How far the pointer moves sideways before a dragged marker or tempo change follows it in time.
const MARKER_SLIDE: f32 = 3.0;

/// Dragging a marker on its ruler: a line shows where it lands (snapped to the grid), and the
/// release moves it there with `markers.edit`. The marker keeps its offset from the pointer, so
/// grabbing it off-centre does not jump it. The press picks the marker a click there would, by its
/// flag or its name, but only a marker whose pin was drawn in view (even in part, or cut short by a
/// neighbour) is grabbed: a name held at the view's edge may stand for one scrolled out of sight. Only the primary button drags a marker.
fn marker_drag(app: &mut SoundApp, ui: &mut Ui, s: &Session, shown: &MarkerRow, place: &RulerRow, ruler: &str, resp: &egui::Response) {
    let RulerRow { tl, row, .. } = *place;
    let key = ui.scope_id().with(("marker_drag", ruler));
    let pinned = |m: &&MemoryLocation| {
        let stop = shown.stops.iter().position(|stop| stop.markers.iter().any(|l| l.id == m.id));
        stop.is_some_and(|i| shown.pins[i].is_some())
    };
    if let Some(id) = pressed_on(ui, key.with(app.doc_epoch), resp, |p| shown.label_at(p).filter(pinned).map(|m| m.id))
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(m) = s.markers.iter().find(|m| m.id == id)
    {
        let from = sample_at(&app.edit_layout.at_press(&app.engine).0, tl, origin.x);
        let grab = MarkerGrab { id: m.id.0, start: m.start, from, origin_x: origin.x, slid: false, at: m.start };
        ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, grab));
    }
    let Some(mut grab) = ui.ctx().memory(|mem| mem.data.get_temp::<MarkerGrab>(key)) else { return };
    // The release frame may carry no pointer position: the marker lands where it was last shown.
    if let Some(p) = resp.interact_pointer_pos() {
        // Until the pointer slides a few px sideways the marker stays put, even off the grid, so a
        // drag that wobbles on its way down does not snap it.
        grab.slid |= (p.x - grab.origin_x).abs() >= MARKER_SLIDE;
        grab.at = if grab.slid { snap(s, (grab.start + sample_at(s, tl, p.x) - grab.from).max(0)) } else { grab.start };
    }
    let MarkerGrab { id, start, at, .. } = grab;
    if resp.drag_stopped() || !resp.dragged() {
        ui.ctx().memory_mut(|mem| mem.data.remove::<MarkerGrab>(key));
        // Escape also stops a drag: only a release drops the marker.
        // Only the primary button's release drops it: another button's, ending the drag, does not.
        let released = !ui.input(|i| i.key_pressed(egui::Key::Escape));
        if resp.drag_stopped_by(egui::PointerButton::Primary) && released && at != start {
            let _ = app.run("markers.edit", json!({"id": id, "at": at}));
        }
        return;
    }
    ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, grab));
    let x = x_of(s, tl, at);
    ui.painter().with_clip_rect(row).line_segment([pos2(x, row.min.y + 1.0), pos2(x, row.max.y - 1.0)], Stroke::new(2.0, Tokens::current().accent));
}

/// A primary-button drag along a timebase ruler: the sample under the press, where that was, and whether the pointer has
/// moved sideways enough to select a range.
#[derive(Clone, Copy)]
struct RulerDrag {
    /// The document the press was on (`SoundApp::doc_epoch`): a drag does not go on in another session.
    document: u64,
    from: Samples,
    origin_x: f32,
    slid: bool,
}

/// A click on a timebase ruler locates. A drag along it selects the range from the press to the pointer, on the grid in
/// Grid mode, as the timeline selection. A press held in one place is a click however long it lasts.
fn locate_or_select(app: &mut SoundApp, ui: &Ui, s: &Session, tl: Rect, resp: &egui::Response) {
    let primary = egui::PointerButton::Primary;
    let key = resp.id.with("ruler_drag");
    if resp.drag_started_by(primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
    {
        let from = sample_at(&app.edit_layout.at_press(&app.engine).0, tl, origin.x).max(0);
        let drag = RulerDrag { document: app.doc_epoch, from, origin_x: origin.x, slid: false };
        ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, drag));
    }
    let drag = ui.ctx().memory(|mem| mem.data.get_temp::<RulerDrag>(key));
    // A session that replaced the one pressed on ends the drag: its anchor is a place in the old one.
    let replaced = drag.is_some_and(|d| d.document != app.doc_epoch);
    if replaced {
        ui.ctx().memory_mut(|mem| mem.data.remove::<RulerDrag>(key));
    }
    let drag = drag.filter(|_| !replaced);
    // Escape stops a drag too, but is not a release, not even in the frame of one: the range stays as it was last shown.
    let released = resp.drag_stopped_by(primary) && !ui.input(|i| i.key_pressed(egui::Key::Escape));
    if resp.drag_stopped() {
        ui.ctx().memory_mut(|mem| mem.data.remove::<RulerDrag>(key));
    }
    // A release, of a drag or of a click, is where the button came up, not where the pointer moved to after it in the same input.
    let up = released || resp.clicked();
    let Some(p) = (if up { super::drag::released_at(ui.ctx()) } else { None }).or_else(|| resp.interact_pointer_pos()) else { return };
    let at = sample_at(s, tl, p.x).max(0);
    let mut click = resp.clicked();
    if let Some(mut drag) = drag
        && (released || resp.dragged_by(primary))
    {
        drag.slid |= (p.x - drag.origin_x).abs() >= MARKER_SLIDE;
        if drag.slid {
            let (from, to) = (snap(s, drag.from), snap(s, at));
            let range = Range::new(from.min(to), from.max(to));
            // Always sent, also for the range shown: the command syncs the stored timeline range with the edit selection while
            // they are linked, clears the selected clips and sources of a range selection, and starts the counters' stopped
            // navigation again. It changes nothing in the document when the range is the same.
            let _ = app.run("edit.select", json!({"start": range.start, "end": range.end, "timeline": true}));
        }
        click = released && !drag.slid;
        if !released {
            ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, drag));
        }
    }
    if click {
        let _ = app.run("transport.locate", json!({"at": at}));
    }
}

/// A "nice" step in samples for ruler labels at the current zoom.
fn nice_step(spp: f64, sr: f64, min_px: f64) -> i64 {
    let min = spp * min_px;
    let steps_s = [0.001, 0.005, 0.01, 0.05, 0.1, 0.25, 0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0];
    for st in steps_s {
        if st * sr >= min {
            return (st * sr) as i64;
        }
    }
    (3600.0 * sr) as i64
}

/// Selection markers are blue, or red while any track is record-armed.
pub(super) fn selection_marker_colour(t: &Tokens, armed: bool) -> Color32 {
    if armed { t.rec } else { t.accent }
}

/// How far a half of the selection arrow reaches out from its cut edge, in px.
const ARROW_REACH: f32 = 10.0;

/// Corner points of one half of the selection arrow, tip first: the whole arrow points down at
/// `x`, a shaft on top and a head below with its tip at the foot of the ruler row, and is cut in
/// two along its vertical axis. `outward` picks the half: -1 for the left one (a start), +1 for the
/// right one (an end). Each half is a bar 4 px wide next to the cut and a wing 6 px further out from
/// mid-height, whose slope runs back to the tip. Mirroring `outward` is the only difference between
/// the halves, so they always fit together.
pub(super) fn arrow_half(x: f32, row: Rect, outward: f32) -> [egui::Pos2; 5] {
    let (top, bottom) = (row.min.y + 0.5, row.max.y - 0.5);
    let (mid, bar, wing) = ((top + bottom) / 2.0, x + outward * 4.0, x + outward * ARROW_REACH);
    [pos2(x, bottom), pos2(wing, mid), pos2(bar, mid), pos2(bar, top), pos2(x, top)]
}

/// The markers for a selection from `x0` to `x1`: the left half of the arrow at the start, the right
/// half at the end, each filled and outlined. An empty selection (`x0 == x1`) joins them into the
/// whole arrow on the insertion point, filled and outlined as one so no seam shows.
pub(super) fn selection_markers(x0: f32, x1: f32, row: Rect, fill: Color32, outline: Color32) -> Vec<Shape> {
    let (left, right) = (arrow_half(x0, row, -1.0), arrow_half(x1, row, 1.0));
    let stroke = Stroke::new(1.0, outline);
    // Each half is concave, so it is filled as the bar down to mid-height plus the wing's triangle.
    if x0 == x1 {
        vec![
            Shape::convex_polygon(vec![left[3], right[3], right[2], left[2]], fill, Stroke::NONE),
            Shape::convex_polygon(vec![left[1], right[1], left[0]], fill, Stroke::NONE),
            Shape::closed_line(vec![right[0], right[1], right[2], right[3], left[3], left[2], left[1]], stroke),
        ]
    } else {
        let mut shapes = Vec::new();
        for half in [left, right] {
            let [tip, wing, mid, top, cut] = half;
            let seam = pos2(cut.x, mid.y);
            shapes.push(Shape::convex_polygon(vec![cut, top, mid, seam], fill, Stroke::NONE));
            shapes.push(Shape::convex_polygon(vec![wing, seam, tip], fill, Stroke::NONE));
            shapes.push(Shape::closed_line(half.to_vec(), stroke));
        }
        shapes
    }
}

/// Where the "L" and "R" boxes go in the ruler `row` for locators at `l` and `r`: each beside its
/// own line, in the top part of the row, 5 px clear of the selection arrow's shaft. L sits on the
/// side away from R and R on the side away from L, so inverted locators (L after R) keep their boxes
/// apart; meeting locators sit back to back. A box that would leave the row flips to the other side
/// of its line, and R's box then steps past L's, on the side with room, if the two would overlap.
/// A locator outside the row has no box, as it has no line there.
pub(super) fn locator_boxes(l: f32, r: f32, row: Rect) -> [Option<Rect>; 2] {
    let shown = |x: f32| (row.min.x..=row.max.x).contains(&x);
    let size = vec2(LOCATOR_FLAG, LOCATOR_FLAG);
    let place = |x: f32, left: bool| {
        let fits = |left: bool| if left { x - 5.0 - LOCATOR_FLAG >= row.min.x } else { x + 5.0 + LOCATOR_FLAG <= row.max.x };
        let left = if fits(left) || !fits(!left) { left } else { !left };
        Rect::from_min_size(pos2(if left { x - 5.0 - LOCATOR_FLAG } else { x + 5.0 }, row.min.y + 1.0), size)
    };
    let inverted = l > r;
    let lb = shown(l).then(|| place(l, !inverted));
    let rb = shown(r).then(|| {
        let rb = place(r, inverted);
        let Some(lb) = lb.filter(|lb| rb.intersects(*lb)) else { return rb };
        let after = lb.max.x + 1.0;
        let x = if after + LOCATOR_FLAG <= row.max.x { after } else { lb.min.x - 1.0 - LOCATOR_FLAG };
        Rect::from_min_size(pos2(x, rb.min.y), size)
    });
    [lb, rb]
}

/// Draws the left and right locators' boxes ([`locator_boxes`]), each tied to its own line.
pub(super) fn draw_locator_flags(painter: &egui::Painter, l: f32, r: f32, row: Rect, t: &Tokens) {
    let flags = [("L", l), ("R", r)].into_iter().zip(locator_boxes(l, r, row)).filter_map(|((label, x), rect)| Some((label, x, rect?)));
    // A short tie from each box to its locator's own line. Both ties go under both boxes, so neither
    // crosses a label.
    for (_, x, rect) in flags.clone() {
        painter.line_segment([pos2(rect.min.x.min(x), rect.center().y), pos2(rect.max.x.max(x), rect.center().y)], Stroke::new(1.0, t.text));
    }
    for (label, _, rect) in flags {
        painter.rect_filled(rect, 1.0, t.text);
        painter.text(rect.center(), Align2::CENTER_CENTER, crate::localization::text(label), bold(9.0), t.window_bg);
    }
}

/// The side of a locator's box, in px.
const LOCATOR_FLAG: f32 = 11.0;

/// Pre- and post-roll flags are green while Pre/Post-Roll is on and grey while it is off.
fn roll_flag_colour(t: &Tokens, on: bool) -> Color32 {
    if on { t.meter_green } else { t.text_dim }
}

/// A roll flag at `x`: a pole down the ruler row and a pennant at its top pointing away from the
/// selection, `outward` -1 for the pre-roll flag and +1 for the post-roll one.
fn roll_flag(x: f32, row: Rect, outward: f32, fill: Color32) -> [Shape; 2] {
    let top = row.min.y + 1.0;
    [
        Shape::line_segment([pos2(x, top), pos2(x, row.max.y)], Stroke::new(1.5, fill)),
        Shape::convex_polygon(vec![pos2(x, top), pos2(x + outward * 7.0, top + 3.5), pos2(x, top + 7.0)], fill, Stroke::NONE),
    ]
}

/// The pre-roll flag where playback starts before the selection (or insertion point) and, with a
/// selection, the post-roll flag where it stops after the end. Dragging a flag sets its length,
/// snapping in Grid mode; Alt-dragging sets both lengths to the dragged one. A flag dragged onto the
/// selection edge sets its length to zero, also with Grid on and the edge off the grid. A focused
/// flag moves by the Nudge value with Left and Right. The flags only set lengths; Options ›
/// Pre/Post-Roll turns them on.
fn roll_flags(app: &mut SoundApp, ui: &mut Ui, s: &Session, tl: Rect, row: Rect) {
    let t = Tokens::current();
    let sel = s.edit.selection;
    let on = s.edit.pre_post_roll;
    let colour = roll_flag_colour(&t, on);
    // Playback never starts before zero, so neither does the pre-roll flag.
    let mut flags = vec![("options.pre_roll", "Pre-roll flag", (sel.start - s.edit.pre_roll).max(0), -1.0)];
    if !sel.is_empty() {
        flags.push(("options.post_roll", "Post-roll flag", sel.end.saturating_add(s.edit.post_roll), 1.0));
    }
    // Close together (a short selection, zero lengths), the flags split the space between them, so
    // each stays draggable by its own pennant.
    let between = (flags.len() == 2).then(|| (x_of(s, tl, flags[0].2) + x_of(s, tl, flags[1].2)) / 2.0);
    let painter = ui.painter().with_clip_rect(row);
    for (command, label, at, outward) in flags {
        let x = x_of(s, tl, at);
        let id = ui.scope_id().with(("roll_flag", command));
        // A flag out of view takes no clicks, unless it is being dragged there or keeps the
        // keyboard focus after the arrow keys moved it out.
        if !tl.x_range().contains(x) && !ui.ctx().is_being_dragged(id) && !ui.memory(|m| m.has_focus(id)) {
            continue;
        }
        painter.extend(roll_flag(x, row, outward, colour));
        let (mut left, mut right) = (x - 5.0, x + 5.0);
        if let Some(mid) = between {
            if outward < 0.0 { right = right.min(mid) } else { left = left.max(mid) }
        }
        // Kept within the timeline: a focused flag out of view keeps its focus but takes no
        // pointer over the header column.
        let (left, right) = (left.max(tl.min.x), right.min(tl.max.x));
        let hit = Rect::from_x_y_ranges(left..=right.max(left), row.y_range());
        let resp = ui.interact(hit, id, Sense::drag());
        // The node says whether Pre/Post-Roll is on, as the flag's colour shows it.
        resp.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Splitter, true, crate::localization::text(label));
            info.selected = Some(on);
            info
        });
        let resp = resp
            .on_hover_text(crate::localization::text("Drag to set the length. Alt-drag sets pre- and post-roll to the same length."))
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        // A focused flag moves by the Nudge value with Left and Right, which egui would otherwise
        // spend on moving the focus.
        if resp.has_focus() {
            ui.memory_mut(|m| m.set_focus_lock_filter(id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
            // Only the plain keys, each press counted (key repeat can bring two in one frame).
            let dir = ui.input_mut(|i| {
                let mut dir = 0i64;
                i.events.retain(|e| match e {
                    egui::Event::Key { key: k @ (egui::Key::ArrowLeft | egui::Key::ArrowRight), pressed: true, modifiers, .. }
                        if modifiers.is_none() =>
                    {
                        dir += if *k == egui::Key::ArrowRight { 1 } else { -1 };
                        false
                    }
                    _ => true,
                });
                dir
            });
            // A pre-roll flag at zero (its length may reach past it) cannot go further left, so
            // Left keeps the length instead of reading it from where the flag is drawn.
            if dir != 0 && !(outward < 0.0 && at == 0 && dir < 0) {
                let step = s.edit.nudge.step_samples(at, s.sample_rate, &s.tempo, s.frame_rate);
                let to = at.saturating_add(step.saturating_mul(dir));
                let length = if outward < 0.0 { sel.start - to.max(0) } else { to - sel.end }.max(0);
                let _ = app.run(command, json!({"length": length}));
            }
        }
        // The release counts too: a quick drag whose last move comes with the release still lands there.
        if (resp.dragged() || resp.drag_stopped())
            && let Some(p) = resp.interact_pointer_pos()
        {
            // While snapping to the grid, a flag dropped on (or within its grab width of) the
            // selection edge lands on the edge even when the edge is off the grid: dragging it to
            // the selection start or end sets zero. Elsewhere it snaps to the grid; without the
            // grid it goes where it is dropped. Playback never starts before zero, so a pre-roll
            // flag dragged past it stops there.
            let edge = if outward < 0.0 { sel.start } else { sel.end };
            let raw = sample_at(s, tl, p.x);
            let to = if snapping(s) && (p.x - x_of(s, tl, edge)).abs() <= 5.0 { edge } else { snap(s, raw) };
            let length = if outward < 0.0 { sel.start - to.max(0) } else { to - sel.end }.max(0);
            // An Alt-drag: Alt held now, or at the press that started the drag (kept for the rest
            // of it). A gesture injected through the control port carries its modifiers on its
            // button events only, so those count as well.
            let alt_now =
                ui.input(|i| i.modifiers.alt || i.events.iter().any(|e| matches!(e, egui::Event::PointerButton { modifiers, .. } if modifiers.alt)));
            let latched = id.with("alt_at_press");
            if resp.drag_started() {
                ui.ctx().data_mut(|d| d.insert_temp(latched, alt_now));
            }
            let alt = alt_now || ui.ctx().memory(|m| m.data.get_temp::<bool>(latched)).unwrap_or(false);
            // A press alone changes nothing: the length follows the pointer once it has moved.
            let (press_x, moved) = (id.with("press_x"), id.with("moved"));
            if resp.drag_started() {
                ui.ctx().data_mut(|d| d.insert_temp(press_x, p.x));
            }
            let has_moved = ui.ctx().data_mut(|d| {
                let now = d.get_temp::<bool>(moved).unwrap_or(false) || d.get_temp::<f32>(press_x).is_some_and(|x| x != p.x);
                d.insert_temp(moved, now);
                now
            });
            if resp.drag_stopped() {
                ui.ctx().data_mut(|d| {
                    d.remove::<bool>(latched);
                    d.remove::<f32>(press_x);
                    d.remove::<bool>(moved);
                });
            }
            if !has_moved {
                continue;
            }
            if alt {
                for both in ["options.pre_roll", "options.post_roll"] {
                    let _ = app.run(both, json!({"length": length}));
                }
            } else {
                let _ = app.run(command, json!({"length": length}));
            }
        }
    }
}

/// The flag colour of a memory location without its own, as the palette reads it.
pub(crate) const DEFAULT_MARKER_COLOR: [u8; 3] = [232, 200, 64];

/// The colour a marker draws in when none was chosen for it.
pub(super) const DEFAULT_MARKER_COLOUR: Color32 = Color32::from_rgb(DEFAULT_MARKER_COLOR[0], DEFAULT_MARKER_COLOR[1], DEFAULT_MARKER_COLOR[2]);

/// A marker's own colour, or the default.
pub(super) fn marker_colour(m: &MemoryLocation) -> Color32 {
    m.color.map_or(DEFAULT_MARKER_COLOUR, rgb)
}

/// The marker ruler lane a ruler id draws, if it draws one (the chord ruler shares lane 2).
pub(super) fn marker_lane(id: &str) -> Option<u8> {
    match id {
        "markers" => Some(1),
        "markers2" | "chords" => Some(2),
        "markers3" => Some(3),
        "markers4" => Some(4),
        "markers5" => Some(5),
        _ => None,
    }
}

/// Whether a session marker sits on marker ruler `lane` (lane 0 is an old name for lane 1).
/// Markers that belong to a track never draw on a ruler.
fn on_lane(m: &MemoryLocation, lane: u8) -> bool {
    m.track.is_none() && (m.ruler == lane || (lane == 1 && m.ruler == 0))
}

/// Whether `m` draws as a band on marker ruler `lane`: a point marker of the session on that lane.
/// The ruler and the notches between tracks both go by this.
pub(super) fn is_ruler_point_marker(m: &MemoryLocation, lane: u8) -> bool {
    m.kind == MarkerKind::Marker && on_lane(m, lane)
}

/// Black or white, whichever reads better on `fill`: one of them always has at least 4.5:1.
pub(super) fn ink_on(fill: Color32) -> Color32 {
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let lum = 0.2126 * lin(fill.r()) + 0.7152 * lin(fill.g()) + 0.0722 * lin(fill.b());
    // Contrast with black is (lum + 0.05) / 0.05, with white 1.05 / (lum + 0.05).
    if (lum + 0.05) * (lum + 0.05) >= 0.05 * 1.05 { Color32::BLACK } else { Color32::WHITE }
}

/// Everything on a marker ruler that starts at one sample: point markers, stored selections and
/// view-only locations, by number. They share the stop's stripes, top to bottom, in that order:
/// on its band, on its pin and for a press.
pub(super) struct MarkerStop<'a> {
    pub markers: Vec<&'a MemoryLocation>,
    /// The band, from here to the next point marker on the lane, when a point marker starts here.
    pub band: Option<Range>,
}

/// The stops of marker ruler `lane`, in time order. A stop with a point marker has a band that
/// runs to the next such stop; the last runs to `session_end`, or is a point when it starts at
/// or after it (the ruler draws the last band at least as wide as its name). Markers on other lanes and track markers
/// are left out; stored selections and view-only locations join a stop but neither start nor
/// end a band.
pub(super) fn marker_stops(markers: &[MemoryLocation], lane: u8, session_end: Samples) -> Vec<MarkerStop<'_>> {
    let mut found: Vec<&MemoryLocation> = markers.iter().filter(|m| on_lane(m, lane)).collect();
    found.sort_by_key(|m| (m.start, m.number));
    let mut stops: Vec<MarkerStop> = Vec::new();
    for m in found {
        match stops.last_mut() {
            Some(stop) if stop.markers[0].start == m.start => stop.markers.push(m),
            _ => stops.push(MarkerStop { markers: vec![m], band: None }),
        }
    }
    let mut end = session_end;
    for stop in stops.iter_mut().rev() {
        let start = stop.markers[0].start;
        if stop.markers.iter().any(|m| m.kind == MarkerKind::Marker) {
            stop.band = Some(Range { start, end: end.max(start) });
            end = start;
        }
    }
    stops
}

/// How far the bands, pins and names of a marker ruler stay from its top and bottom edges, as
/// the tempo and meter strips do.
pub(super) const BAND_INSET: f32 = 1.0;

/// Where a marker's name starts, right of its start, and the room kept after it.
const NAME_INSET: f32 = 8.0;
const NAME_PAD: f32 = 4.0;

/// The least of either that a name in a tight band keeps before it is shortened.
const NAME_TIGHT: f32 = 1.5;

/// The room before the next pin that a band's name held at the view's edge needs to stay there.
const MIN_NAME_ROOM: f32 = 16.0;

/// How far from a marker's start a press still reaches it.
const MARKER_REACH: f32 = 8.0;

/// Stripe `k` of `n` between `top` and `bottom`.
pub(super) fn stripe(top: f32, bottom: f32, k: usize, n: usize) -> (f32, f32) {
    let h = (bottom - top) / n as f32;
    (top + h * k as f32, top + h * (k + 1) as f32)
}

/// Which of `n` stripes `y` is on.
fn stripe_at(y: f32, top: f32, bottom: f32, n: usize) -> usize {
    (((y - top) / (bottom - top).max(1.0)) * n as f32).floor().clamp(0.0, n.saturating_sub(1) as f32) as usize
}

/// Half a pin's width: a pin spans this far either side of its marker's start.
const PIN_HALF_W: f32 = 5.0;

/// What one marker ruler painted, for the presses on it: the same rectangles, so a press reaches
/// the marker whose colour is under it.
struct MarkerRow<'a> {
    stops: Vec<MarkerStop<'a>>,
    /// Where each stop starts.
    xs: Vec<f32>,
    /// The part of each stop's pin, name plate and band that shows, if any.
    pins: Vec<Option<Rect>>,
    plates: Vec<Option<Rect>>,
    bands: Vec<Option<Rect>>,
    /// Each stored selection's range and location, in the order they were painted.
    ranges: Vec<(Rect, &'a MemoryLocation)>,
    /// Whether each location of each stop painted something in view.
    seen: Vec<Vec<bool>>,
    top: f32,
    bottom: f32,
}

impl<'a> MarkerRow<'a> {
    /// The point marker whose stripe of stop `i`'s band is at `y`.
    fn on_band(&self, i: usize, y: f32) -> Option<&'a MemoryLocation> {
        let points: Vec<&MemoryLocation> = self.stops[i].markers.iter().copied().filter(|m| m.kind == MarkerKind::Marker).collect();
        points.get(stripe_at(y, self.top, self.bottom, points.len())).copied()
    }

    /// The location whose flag or name is at `p`: on a pin, the stop whose start is nearest (a tie
    /// goes to the earlier one) and the stripe under `p.y`; on a name, the same stripe of its stop,
    /// as [`Self::bounds`] gives it; else, within [`MARKER_REACH`] of a start, that stop's band there.
    fn label_at(&self, p: egui::Pos2) -> Option<&'a MemoryLocation> {
        let near = self.xs.iter().map(|x| (x - p.x).abs()).enumerate().filter(|(_, d)| *d < MARKER_REACH).min_by(|a, b| a.1.total_cmp(&b.1));
        let on_stop = |i: usize| self.stops[i].markers.get(stripe_at(p.y, self.top, self.bottom, self.stops[i].markers.len())).copied();
        if let Some((i, d)) = near
            && d <= PIN_HALF_W
        {
            return on_stop(i);
        }
        if let Some(i) = self.plates.iter().position(|plate| plate.is_some_and(|r| r.x_range().contains(p.x))) {
            // A name holds a stripe for each location of its stop, as its pin does.
            return on_stop(i);
        }
        near.and_then(|(i, _)| self.on_band(i, p.y).or_else(|| on_stop(i)))
    }

    /// The location painted at `p`: a stored selection's end tick, which is painted over everything,
    /// else its flag or name, else the stored selection (with its ticks) or band there.
    fn painted_at(&self, p: egui::Pos2) -> Option<&'a MemoryLocation> {
        let ticked = |r: &Rect| p.y >= r.min.y && p.y <= r.max.y && [r.min.x, r.max.x].iter().any(|x| (x - p.x).abs() <= TICK_W / 2.0);
        let whole = |r: &Rect| r.expand2(vec2(TICK_W / 2.0, 0.0)).contains(p);
        self.ranges
            .iter()
            .rev()
            .find(|(r, _)| ticked(r))
            .map(|(_, m)| *m)
            .or_else(|| self.label_at(p))
            .or_else(|| self.ranges.iter().rev().find(|(r, _)| whole(r)).map(|(_, m)| *m))
            .or_else(|| {
                let i = self.bands.iter().position(|band| band.is_some_and(|r| r.x_range().contains(p.x)))?;
                self.on_band(i, p.y)
            })
    }

    /// Where location `k` of stop `i` shows, for its keyboard focus and screen readers: its stripe
    /// of the pin and, for the first, the name; else its stripe of the name, or its range or band.
    fn bounds(&self, i: usize, k: usize) -> Option<Rect> {
        let markers = &self.stops[i].markers;
        let (top, bottom) = stripe(self.top, self.bottom, k, markers.len());
        let pin = self.pins[i].map(|r| Rect::from_x_y_ranges(r.x_range(), top..=bottom));
        let plate = self.plates[i]
            .filter(|_| k == 0 || pin.is_none())
            .map(|r| if markers.len() == 1 { r } else { Rect::from_x_y_ranges(r.x_range(), top..=bottom) });
        let range = || self.ranges.iter().find(|(_, m)| m.id == markers[k].id).map(|(r, _)| r.expand2(vec2(TICK_W / 2.0, 0.0)));
        match (pin, plate) {
            (Some(pin), Some(plate)) => Some(pin.union(plate)),
            (pin, plate) => pin.or(plate).or_else(range).or(self.bands[i]),
        }
    }
}

/// How far a pin's point hangs below its sides.
const PIN_TIP: f32 = 4.0;

/// The pin at a marker's start.
fn pin(x: f32, top: f32, bottom: f32) -> Vec<egui::Pos2> {
    vec![
        pos2(x - PIN_HALF_W, top),
        pos2(x + PIN_HALF_W, top),
        pos2(x + PIN_HALF_W, bottom - PIN_TIP),
        pos2(x, bottom),
        pos2(x - PIN_HALF_W, bottom - PIN_TIP),
    ]
}

/// A timebase ruler, for the pointer only: a key did nothing on it, so it is no Tab stop. Screen readers get the name
/// drawn beside it.
fn named_ruler(ui: &Ui, row: Rect, at: egui::Id, id: &str) -> egui::Response {
    let resp = ui.interact(row, at, Sense::CLICK | Sense::DRAG);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, crate::localization::text(ruler_label(id))));
    resp
}

/// Where a ruler's name starts, right of the space for its arrow or icon.
const LABEL_X: f32 = 30.0;

/// The size of the names, numbers and values on the rulers.
pub(super) const RULER_FONT: f32 = 10.0;

/// Paint a ruler's `name` from `at`, its left centre. A bar in it (`Bars|Beats`) is a thin line as tall as the capitals:
/// the font's own reaches well above and below them.
fn ruler_name(painter: &egui::Painter, at: egui::Pos2, name: &str, ink: Color32) {
    let mut x = at.x;
    for (k, part) in name.split('|').enumerate() {
        if k > 0 {
            painter.vline(x + 1.5, at.y - RULER_FONT * 0.38..=at.y + RULER_FONT * 0.38, Stroke::new(1.0, ink));
            x += 3.0;
        }
        x = painter.text(pos2(x, at.y), Align2::LEFT_CENTER, part, bold(RULER_FONT), ink).max.x;
    }
}

/// The width kept at the right of a ruler's name for its + button.
const ADD_W: f32 = 18.0;

/// A small key beside a ruler's name: `icon` in `rest` with no frame, brighter under the pointer, ringed with the keyboard on it.
fn label_key(
    ui: &Ui,
    r: Rect,
    id: &str,
    name: &str,
    rest: Color32,
    info: impl Fn(&str) -> egui::WidgetInfo,
    icon: impl FnOnce(&egui::Painter, Color32),
) -> egui::Response {
    let resp = ui.interact(r, ui.scope_id().with(("ruler_key", id, name)), Sense::click());
    icon(ui.painter(), if resp.hovered() { Tokens::current().text } else { rest });
    if resp.has_focus() {
        crate::widgets::focus_ring(ui.painter(), r);
    }
    resp.widget_info(|| info(name));
    resp
}

/// A timebase ruler's name is a key that makes it the main time scale: the counter, and the grid that follows it.
fn main_key(app: &mut SoundApp, ui: &Ui, id: &str, r: Rect, is_main: bool) {
    let name = crate::localization::text(ruler_label(id));
    let info = |name: &str| egui::WidgetInfo::selected(egui::Role::RadioButton, ui.is_enabled(), is_main, name);
    let resp = label_key(ui, r, id, name, Color32::TRANSPARENT, info, |_, _| {});
    if resp.on_hover_text(crate::localization::text("Make this the main time scale")).clicked() && !is_main {
        let _ = app.run("view.main_counter", json!({"format": id}));
    }
}

/// The keys beside ruler `id`'s name: + adds a change or marker at the insertion point, the arrow opens the tempo
/// editor, and the pin opens the Memory Locations window.
fn label_controls(app: &mut SoundApp, ui: &Ui, s: &Session, id: &str, lab: Rect, taken: bool) {
    let rest = Tokens::current().ruler_text;
    let button = |name: &str| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name);
    let left = Rect::from_min_max(pos2(lab.min.x + 6.0, lab.min.y), pos2(lab.min.x + LABEL_X - 4.0, lab.max.y - 1.0));
    match id {
        // The ruler selector is there.
        _ if taken => {}
        "tempo" => {
            let open = s.edit.flag("view.ruler.tempo_editor");
            let c = left.center();
            let resp = label_key(
                ui,
                left,
                id,
                crate::localization::text("Tempo Editor"),
                rest,
                |name| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), open, name),
                |p, ink| crate::mix_window::disclosure(p, c, open, ink),
            );
            if resp.on_hover_text(crate::localization::text("Tempo Editor")).clicked() {
                let _ = app.run("view.ruler_tempo_editor", json!({}));
            }
        }
        "markers" => {
            let c = left.center();
            let resp = label_key(ui, left, id, crate::localization::text("Memory Locations"), rest, button, |p, ink| {
                p.add(Shape::closed_line(pin(c.x, c.y - 5.0, c.y + 5.0), Stroke::new(1.2, ink)));
            });
            if resp.on_hover_text(crate::localization::text("Memory Locations")).clicked() {
                let _ = app.run("window.memory_locations", json!({}));
            }
        }
        _ => {}
    }
    let lane = marker_lane(id);
    let name = match id {
        "tempo" => "Add Tempo Change",
        "meter" => "Add Meter Change",
        "key" => "Add Key Change",
        _ if lane.is_some() => "Add Marker",
        _ => return,
    };
    // Each marker ruler's key says which ruler it adds to.
    let name = match (crate::localization::text(name), id) {
        (name, "tempo" | "meter" | "key" | "markers") => name.to_owned(),
        (name, _) => format!("{name}: {}", crate::localization::text(ruler_label(id))),
    };
    let r = Rect::from_min_max(pos2(lab.max.x - ADD_W, lab.min.y), pos2(lab.max.x - 2.0, lab.max.y - 1.0));
    let resp =
        label_key(ui, r, id, &name, rest, button, |p, ink| crate::icons::draw(p, Rect::from_center_size(r.center(), vec2(14.0, 14.0)), "plus", ink));
    if !resp.on_hover_text(name).clicked() {
        return;
    }
    let at = s.edit.selection.start.max(0);
    match id {
        "tempo" => {
            let bpm = s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(at, s.sample_rate));
            app.dialogs.set(crate::dialogs::Dialog::TempoChange { at, bpm });
        }
        "meter" => crate::menus::invoke_menu(app, "event.meter", ""),
        "key" => app.dialogs.open_add_key_change(&app.engine, at),
        _ => app.dialogs.open_new_marker(&app.engine, MarkerKind::Marker, Some(at), lane.unwrap_or(1)),
    }
}

/// Draw each enabled ruler and handle its clicks and double-clicks against the visible sample range.
pub(super) fn draw_rulers(app: &mut SoundApp, ui: &mut Ui, area: Rect, tl: Rect, rulers: &[String]) {
    let t = Tokens::current();
    let brightness = app.surface_brightness().ruler;
    let s = app.engine.session_arc();
    ui.painter().rect_filled(area, 0.0, crate::look::shade_surface(t.ruler_bg, brightness));
    let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
    let sr = s.sample_rate;
    // The selection is marked in the main timebase ruler, or in the top one when that is hidden.
    let main = rulers.iter().position(|id| TimeFormat::from_id(id) == Some(s.edit.main_counter)).unwrap_or(0);
    let marker = selection_marker_colour(&t, s.tracks.iter().any(|track| track.mixer.record_arm));
    let selector = selector_row(&s, rulers);
    let mut y0 = area.min.y + 3.0;
    for (i, id) in rulers.iter().enumerate() {
        let h = ruler_height(id);
        let row = Rect::from_min_max(pos2(tl.min.x, y0), pos2(tl.max.x, y0 + h));
        // The names' side runs over the optional columns too, so the + keys stay beside the timeline.
        let lab = Rect::from_min_max(pos2(area.min.x, y0), pos2(tl.min.x, y0 + h));
        y0 += h;
        let painter = ui.painter().with_clip_rect(row);
        let fmt = TimeFormat::from_id(id);
        // The main timebase's whole row is lit, with brighter text.
        let is_main = fmt == Some(s.edit.main_counter);
        ui.painter().rect_filled(lab, 0.0, t.panel_bg);
        if is_main {
            ui.painter().rect_filled(lab.union(row), 0.0, crate::look::shade_surface(t.main_ruler().0, brightness));
        }
        let named = ui.painter().with_clip_rect(lab.with_max_x(lab.max.x - ADD_W));
        let ink =
            if is_main { ruler_ink(t.main_ruler().1, crate::look::shade_surface(t.main_ruler().0, brightness), brightness) } else { t.ruler_text };
        ruler_name(&named, pos2(lab.min.x + LABEL_X, lab.center().y), crate::localization::text(ruler_label(id)), ink);
        // Before the row's other keys, so the keyboard comes to it first.
        if selector == Some(i) {
            rulers_button(app, ui, lab, rulers, ink);
        }
        if fmt.is_some() {
            main_key(app, ui, id, lab.with_min_x(lab.min.x + LABEL_X - 2.0), is_main);
        }
        label_controls(app, ui, &s, id, lab, selector == Some(i));
        match id.as_str() {
            "tempo" => {
                painter.rect_filled(row, 0.0, crate::look::shade_surface(t.tempo_ruler, brightness));
                tempo_ruler(app, ui, &painter, &s, tl, row);
            }
            "meter" => {
                let fill = crate::look::shade_surface(t.meter_ruler, brightness);
                painter.rect_filled(row, 0.0, fill);
                for ev in s.tempo.meters() {
                    let x = x_of(&s, tl, s.tempo.tick_to_samples(ev.tick, sr));
                    painter.text(
                        pos2(x + 6.0, row.center().y),
                        Align2::LEFT_CENTER,
                        format!("{}/{}", ev.numerator, ev.denominator),
                        bold(RULER_FONT),
                        ruler_ink(t.text, fill, brightness),
                    );
                }
            }
            "tempo_editor" => {
                tempo_editor(app, ui, &painter, &s, tl, row);
            }
            "key" => {
                super::key_ruler::key_ruler(app, ui, &painter, &s, &RulerRow { tl, row, view, bottom: false, main: false });
            }
            "timecode2" => {
                // A second timecode ruler at 25 fps when the session runs at another rate (or 30 otherwise).
                let alt = if s.frame_rate == soundcraft_time::FrameRate::Fps25 {
                    soundcraft_time::FrameRate::Fps30
                } else {
                    soundcraft_time::FrameRate::Fps25
                };
                timebase_ruler(
                    &painter,
                    &s,
                    &RulerRow { tl, row, view, bottom: i + 1 == rulers.len(), main: is_main },
                    TimeFormat::Timecode,
                    alt,
                    brightness,
                );
                let resp = named_ruler(ui, row, ui.scope_id().with(("ruler", id.as_str())), id);
                locate_or_select(app, ui, &s, tl, &resp);
            }
            "markers" | "markers2" | "markers3" | "markers4" | "markers5" | "chords" => {
                marker_ruler(app, ui, &painter, &s, id, &RulerRow { tl, row, view, bottom: false, main: false });
            }
            _ => {
                if let Some(f) = fmt {
                    timebase_ruler(
                        &painter,
                        &s,
                        &RulerRow { tl, row, view, bottom: i + 1 == rulers.len(), main: is_main },
                        f,
                        s.frame_rate,
                        brightness,
                    );
                    let resp = named_ruler(ui, row, ui.scope_id().with(("ruler", id.as_str())), id);
                    locate_or_select(app, ui, &s, tl, &resp);
                }
            }
        }
        if i == main {
            let (l, r) = soundcraft_engine::cmd::locators(&s.edit);
            draw_locator_flags(&painter, x_of(&s, tl, l), x_of(&s, tl, r), row, &t);
            let sel = soundcraft_engine::playback_range(&s);
            let (x0, x1) = (x_of(&s, tl, sel.start), x_of(&s, tl, sel.end));
            // The start's left half reaches out to the left of the timeline when the start is at its
            // edge (a new session: insertion at 0, scroll 0), so the clip widens by that much, over
            // the empty strip next to the ruler row only (never into the track headers below). A start
            // scrolled out of view keeps the plain clip, so its half does not show in that strip.
            let reach = if x0 >= tl.min.x { ARROW_REACH } else { 0.0 };
            let markers = ui.painter().with_clip_rect(row.with_min_x(row.min.x - reach));
            markers.extend(selection_markers(x0, x1, row, marker, t.text_dark));
            roll_flags(app, ui, &s, tl, row);
        }
        // A line under every row, across its name and its ruler.
        ui.painter().hline(area.min.x..=tl.max.x, row.max.y - 0.5, Stroke::new(1.0, t.border));
    }
    ui.painter().line_segment([pos2(area.min.x, area.max.y - 1.0), pos2(area.max.x, area.max.y - 1.0)], Stroke::new(1.0, t.border));
}

/// The pins of `row`'s first `n` stops, each cut off halfway to its neighbours' starts, as a
/// press goes to the nearest start. A drawn pin marks every location of its stop as `seen`.
fn draw_pins(painter: &egui::Painter, row: &mut MarkerRow, n: usize, view: Rect) {
    let (top, bottom, xs) = (row.top, row.bottom, &row.xs);
    for (i, stop) in row.stops[..n].iter().enumerate() {
        let x = xs[i];
        // A pin stops halfway to its neighbours' starts, as a press goes to the nearest start.
        let left = i.checked_sub(1).map_or(x - PIN_HALF_W, |p| (x - PIN_HALF_W).max((xs[p] + x) / 2.0));
        let right = xs.get(i + 1).map_or(x + PIN_HALF_W, |next| (x + PIN_HALF_W).min((x + next) / 2.0));
        if right <= view.min.x || left >= view.max.x || right <= left {
            continue;
        }
        row.seen[i].fill(true);
        let clip = Rect::from_min_max(pos2(left, view.min.y), pos2(right, view.max.y)).intersect(view);
        row.pins[i] = Some(Rect::from_x_y_ranges(clip.x_range(), top..=bottom));
        let pinned = painter.with_clip_rect(clip);
        let n = stop.markers.len();
        let first = marker_colour(stop.markers[0]);
        if n == 1 {
            pinned.add(Shape::convex_polygon(pin(x, top, bottom), first, Stroke::NONE));
        } else {
            // Locations at one sample split their pin into stripes, so the colour under a press
            // is the location it reaches.
            for (k, m) in stop.markers.iter().enumerate() {
                let (y0, y1) = stripe(top, bottom, k, n);
                pinned.rect_filled(Rect::from_min_max(pos2(x - PIN_HALF_W, y0), pos2(x + PIN_HALF_W, y1)), 0.0, marker_colour(m));
            }
        }
        // Only the flag's outer edge is outlined, so it stands out from the band before it, even
        // one of its own colour, and runs into its own name and band without a seam.
        if stop.band.is_some() {
            let edge = x - PIN_HALF_W + 0.5;
            let foot = if n == 1 { vec![pos2(edge, bottom - PIN_TIP), pos2(x, bottom)] } else { vec![pos2(edge, bottom)] };
            pinned.add(Shape::line([vec![pos2(edge, top)], foot].concat(), Stroke::new(1.0, ink_on(first))));
        }
    }
}

/// The width of the tick at each end of a stored selection.
const TICK_W: f32 = 3.0;

/// Each end of a stored selection gets a two-tone tick, dark outside and light inside, so it
/// reads on any band, stripe, other selection or name chip: ticks go on last, after every fill,
/// pin and name, so a name running across a selection's end leaves that end showing.
fn draw_ticks(painter: &egui::Painter, selections: &[(Rect, &MemoryLocation)]) {
    for (rect, _) in selections {
        for x in [rect.min.x, rect.max.x] {
            let ends = [pos2(x, rect.min.y), pos2(x, rect.max.y)];
            painter.line_segment(ends, Stroke::new(TICK_W, Color32::BLACK));
            painter.line_segment(ends, Stroke::new(1.0, Color32::WHITE));
        }
    }
}

/// A name on a marker ruler: the stop it names, where its text starts, how far right it may
/// reach, the text, and the colour of the plate its ink is chosen for.
struct RulerName {
    stop: usize,
    x: f32,
    limit: f32,
    text: String,
    chip: Color32,
}

/// `text` in one line, shortened when it is wider than `room`: with an ellipsis, or to the letters
/// that fit when an ellipsis leaves room for none. Nothing when fewer than two would show.
fn fit_name(painter: &egui::Painter, text: String, ink: Color32, room: f32) -> Option<std::sync::Arc<egui::Galley>> {
    let font = bold(RULER_FONT);
    let whole = painter.layout_no_wrap(text.clone(), font.clone(), ink);
    if whole.size().x <= room {
        return Some(whole);
    }
    [Some('…'), None].into_iter().find_map(|overflow_character| {
        let mut job = egui::text::LayoutJob::simple_singleline(text.clone(), font.clone(), ink);
        job.wrap = egui::text::TextWrapping { max_width: room, max_rows: 1, break_anywhere: true, overflow_character };
        let short = painter.layout_job(job);
        let glyphs: usize = short.rows.iter().map(|row| row.glyphs.len()).sum();
        (glyphs > 1 && short.size().x <= room).then_some(short)
    })
}

/// The names of everything at `stop`, joined.
fn stop_name(stop: &MarkerStop) -> String {
    stop.markers.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(" / ")
}

/// Recall marker `m`, and pick it for the Color Palette. The sample it went to, as the engine
/// resolved the marker's id (it may have moved since `m` was read); `None` when the recall was refused.
/// A marker `clicked` in the ruler keeps the view, see [`SoundApp::recall_clicked_marker`].
fn go_to(app: &mut SoundApp, m: &MemoryLocation, clicked: bool) -> Option<Samples> {
    let marker = json!({"id": m.id.0});
    let went = if clicked { app.recall_clicked_marker(marker) } else { app.run("markers.recall", marker) }.ok()?;
    crate::panels::palette_retarget(app, crate::panels::PaletteTarget::Markers, m.id.0);
    Some(went["at"].as_i64().unwrap_or(m.start))
}

/// One marker ruler: its bands, stored selections, pins, names and selection ends, painted in that order, and
/// its clicks: recall a marker, Alt-click deletes it, double-click edits it or adds one, right-click opens its menu. A drag moves a marker.
fn marker_ruler(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, id: &str, place: &RulerRow) {
    let RulerRow { tl, row, .. } = *place;
    let t = Tokens::current();
    let lane = marker_lane(id).unwrap_or(1);
    let fill = if id == "chords" { t.rulers.chords } else { t.marker_ruler };
    painter.rect_filled(row, 0.0, crate::look::shade_surface(fill, app.surface_brightness().ruler));
    let session_end = super::universe::content_end(app, ui.ctx());
    let stops = marker_stops(&s.markers, lane, session_end);
    let xs: Vec<f32> = stops.iter().map(|stop| x_of(s, tl, stop.markers[0].start)).collect();
    let (top, bottom) = (row.min.y + BAND_INSET, row.max.y - BAND_INSET);
    let count = stops.len();
    let mut shown = MarkerRow {
        stops,
        xs,
        pins: vec![None; count],
        plates: vec![None; count],
        bands: vec![None; count],
        ranges: Vec::new(),
        seen: Vec::new(),
        top,
        bottom,
    };
    // A band counts as in view only when some of it shows, not when it just touches the view's
    // edge; a selection that touches it still shows half its end tick there, so it counts.
    let in_row = |x0: f32, x1: f32| x1 > row.min.x && x0 < row.max.x;
    let touches_row = |x0: f32, x1: f32| x1 >= row.min.x && x0 <= row.max.x;
    // Painted in layers whatever order the markers are stored in: bands, then stored selections,
    // then pins, then names, then the selections' end ticks, so a selection always shows over a
    // band, every name over both, and a selection's ends over everything.
    // `seen` marks each location that painted something in view, for the description: a band
    // its point markers, a selection itself, and a pin or a name every location of its stop.
    let mut seen: Vec<Vec<bool>> = shown.stops.iter().map(|stop| vec![false; stop.markers.len()]).collect();
    // The stop whose band holds the view's left edge, if one does: its name wins there.
    let mut held: Option<usize> = None;
    let mut names: Vec<RulerName> = Vec::new();
    let last_band = shown.stops.iter().rposition(|stop| stop.band.is_some());
    for (i, stop) in shown.stops.iter().enumerate() {
        let (x, xs) = (shown.xs[i], &shown.xs);
        if x - PIN_HALF_W > row.max.x {
            break;
        }
        let mut limit = row.max.x;
        let mut name_x = x + NAME_INSET;
        if let Some(band) = stop.band {
            let mut x1 = x_of(s, tl, band.end);
            if last_band == Some(i) {
                // Nothing follows the last band, so it is never narrower than its name, up to the
                // next pin: a marker near or past the session's end is still one flag, name and band.
                let name = painter.layout_no_wrap(stop_name(stop), bold(RULER_FONT), Color32::BLACK).size().x;
                let next = xs.get(i + 1).map_or(f32::INFINITY, |nx| nx - PIN_HALF_W);
                x1 = x1.max((x + NAME_INSET + name + NAME_PAD).min(next)).max(x + PIN_HALF_W);
            }
            if in_row(x, x1) {
                shown.bands[i] = Some(Rect::from_min_max(pos2(x, top), pos2(x1, bottom)).intersect(row));
                for (k, m) in stop.markers.iter().enumerate() {
                    seen[i][k] |= m.kind == MarkerKind::Marker;
                }
                // Only point markers stripe the band; every member stripes the pin.
                let points: Vec<&MemoryLocation> = stop.markers.iter().copied().filter(|m| m.kind == MarkerKind::Marker).collect();
                for (k, m) in points.iter().enumerate() {
                    let (y0, y1) = stripe(top, bottom, k, points.len());
                    painter.rect_filled(Rect::from_min_max(pos2(x, y0), pos2(x1, y1)), 0.0, marker_colour(m));
                }
                // While its band is in view, a band's name stays in view.
                name_x = name_x.max(row.min.x + 4.0);
                if x <= row.min.x {
                    held = Some(i);
                }
            }
            // A name is cut off at its band's end.
            limit = limit.min(x1);
        }
        for (k, m) in stop.markers.iter().enumerate().filter(|(_, m)| m.kind == MarkerKind::Selection) {
            let x1 = x_of(s, tl, m.end);
            if touches_row(x, x1) {
                seen[i][k] = true;
                shown.ranges.push((Rect::from_min_max(pos2(x, row.min.y + 3.0), pos2(x1, row.max.y - 3.0)), m));
            }
        }
        // A name stops at the first pin it would reach, so it never hides one; pins left of
        // where it starts are behind it already.
        let mut next = i + 1 + xs[i + 1..].partition_point(|nx| nx + PIN_HALF_W <= name_x);
        // The name of the band held at the view's edge moves on to just after a pin that leaves it
        // no room there (a stored selection's, inside the band), while the band goes on past it.
        if held == Some(i) {
            while let Some(&nx) = xs.get(next)
                && nx - PIN_HALF_W - name_x < MIN_NAME_ROOM
                && nx + NAME_INSET < limit
            {
                name_x = nx + NAME_INSET;
                next += 1 + xs[next + 1..].partition_point(|nx| nx + PIN_HALF_W <= name_x);
            }
        }
        limit = limit.min(xs.get(next).map_or(row.max.x, |nx| nx - PIN_HALF_W));
        // A name that cannot reach the view keeps no text, so stops scrolled past cost no allocation.
        let text = if limit > row.min.x { stop_name(stop) } else { String::new() };
        names.push(RulerName { stop: i, x: name_x, limit, text, chip: marker_colour(stop.markers[0]) });
    }
    for (rect, m) in &shown.ranges {
        painter.rect_filled(*rect, 2.0, marker_colour(m).gamma_multiply(0.5));
    }
    // The name of the band at the view's edge wins over the names of stops before it, which would
    // otherwise run in from the left over it.
    if let Some(held) = held {
        for name in names.iter_mut().filter(|name| name.stop < held) {
            name.limit = name.limit.min(row.min.x);
        }
    }
    shown.seen = seen;
    draw_pins(painter, &mut shown, names.len(), row);
    // Every name sits on a plate of the colour its ink was chosen for, as tall as the band and
    // running into its flag, so it keeps its contrast over a stored selection and shows no box of
    // its own on its band. Names go left to right, and one that would start under a name already
    // drawn (a stop scrolled off to the left, under a band's name kept in view) is left out
    // rather than drawn over it.
    let mut drawn_to = f32::NEG_INFINITY;
    for name in names {
        let i = name.stop;
        let ink = ink_on(name.chip);
        // Beside its own flag the plate starts under it; the stripes of a shared pin stay clear.
        let own_flag = name.x - shown.xs[i] <= NAME_INSET && shown.stops[i].markers.len() == 1;
        let left = if own_flag { shown.xs[i] } else { name.x - (NAME_INSET - PIN_HALF_W) };
        // In a tight band the space around a name goes before any of its letters do.
        let tight = (left + NAME_TIGHT).min(name.x);
        let Some(galley) = fit_name(painter, name.text, ink, name.limit - NAME_TIGHT - tight) else { continue };
        let text_x = name.x.min(name.limit - NAME_PAD - galley.size().x).max(tight);
        let right = (text_x + galley.size().x + NAME_PAD).min(name.limit);
        let plate = Rect::from_min_max(pos2(left, top), pos2(right, bottom)).intersect(row);
        if galley.size().x <= 0.0 || !plate.is_positive() || left < drawn_to {
            continue;
        }
        drawn_to = right;
        shown.seen[i].fill(true);
        shown.plates[i] = Some(plate);
        let clipped = painter.with_clip_rect(plate);
        clipped.rect_filled(plate, 0.0, name.chip);
        let at = Align2::LEFT_CENTER.anchor_size(pos2(text_x, row.center().y), galley.size());
        clipped.galley(at.min, galley, ink);
    }
    draw_ticks(painter, &shown.ranges);
    // The pointer only: the keyboard stops at each marker below, not at the bare ruler.
    let resp = ui.interact(row, ui.scope_id().with(("marker_ruler", id)), Sense::CLICK | Sense::DRAG);
    marker_drag(app, ui, s, &shown, place, id, &resp);
    if let Some(p) = resp.interact_pointer_pos() {
        let hit = shown.label_at(p);
        if resp.double_clicked() {
            match hit {
                Some(m) => {
                    let _ = app.dialogs.open_edit_marker(&app.engine, m.id);
                }
                None => app.dialogs.open_new_marker(&app.engine, MarkerKind::Marker, Some(snap(s, sample_at(s, tl, p.x).max(0))), lane),
            }
        } else if resp.clicked()
            && let Some(m) = hit
        {
            if ui.input(|i| i.modifiers.alt) {
                let _ = app.run("markers.delete", json!({"id": m.id.0}));
            } else {
                // Only a recall picks the marker for the palette; a deleted one is nothing to colour.
                go_to(app, m, true);
            }
        }
    }
    // A name cut short, or left out, reads in full on hover.
    if let Some(p) = resp.hover_pos()
        && let Some(m) = shown.painted_at(p)
    {
        let line = super::track_markers::position_line(s, m);
        resp.clone().on_hover_text_at_pointer(line);
    }
    marker_controls(app, ui, s, crate::localization::text(ruler_label(id)), &shown, row, &resp);
}

/// [`go_to`] from the keyboard, which leaves the focus where it was: say where the insertion point
/// went (where the engine recalled it, not where `m` was painted), or, when the recall was refused
/// (the marker is gone), the refusal the command put on the status line.
pub(super) fn go_to_and_say(app: &mut SoundApp, s: &Session, m: &MemoryLocation) {
    if let Some(at) = go_to(app, m, false) {
        app.ui.status = super::track_markers::position_line(s, &MemoryLocation { start: at, ..m.clone() });
    }
    app.ui.announce_status();
}

/// Where the markers the last pass drew as controls are kept, with the number of that pass.
fn marker_controls_drawn() -> egui::Id {
    egui::Id::unique("marker_controls_drawn")
}

/// Whether a marker has the keyboard: it runs Undo and Redo itself (see [`MarkerKey::History`]).
pub(crate) fn marker_has_keyboard(ctx: &egui::Context) -> bool {
    // Any marker drawn counts, so one that took the focus (by a request, after a deleted marker's) in
    // the pass that Undo arrives in already has the keys.
    let drawn = ctx.data(|d| d.get_temp::<(u64, Vec<egui::Id>)>(marker_controls_drawn()));
    ctx.memory(|m| m.focused()).is_some_and(|focused| drawn.is_some_and(|(_, ids)| ids.contains(&focused)))
}

/// What a key asks of the focused marker.
enum MarkerKey {
    /// One Nudge step: 1 later, -1 earlier.
    Nudge(i64),
    /// Undo or Redo, by command id: a nudge can be taken back from where it was made.
    History(&'static str),
}

/// What this pass's keys ask of the focused marker, in order: a Nudge step for a press of plus or
/// minus, and Undo and Redo. Shift doesn't matter for a step (on many layouts plus is Shift and
/// equals), and a held key counts once, as it does when it nudges the edit selection. A scripted
/// press (`scripted` holds the positions of those in this pass's events) counts even where egui
/// marks it a repeat because the host holds the same key.
fn marker_keys(ui: &Ui, scripted: &[usize]) -> Vec<MarkerKey> {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    ui.input(|i| {
        i.events
            .iter()
            .enumerate()
            .filter_map(|(index, e)| match e {
                egui::Event::Key { key, pressed: true, repeat, modifiers: m, .. }
                    if (!*repeat || scripted.contains(&index)) && !m.command && !m.ctrl && !m.alt =>
                {
                    match key {
                        egui::Key::Plus | egui::Key::Equals => Some(MarkerKey::Nudge(1)),
                        egui::Key::Minus => Some(MarkerKey::Nudge(-1)),
                        _ => None,
                    }
                }
                egui::Event::Key { key, physical_key, pressed: true, repeat, modifiers } if !*repeat || scripted.contains(&index) => {
                    crate::shortcuts::history_command(*key, *physical_key, *modifiers, mac).map(MarkerKey::History)
                }
                _ => None,
            })
            .collect()
    })
}

/// Moves a marker one Nudge value later, or earlier when `dir` is -1, and says where it is now. The
/// timeline `tl` follows it out of view, so it keeps the keyboard focus.
fn nudge_marker(app: &mut SoundApp, tl: Rect, id: MarkerId, dir: i64) {
    let s = app.engine.session_arc();
    let Some(m) = s.markers.iter().find(|m| m.id == id) else { return };
    let step = s.edit.nudge.step_samples(m.start, s.sample_rate, &s.tempo, s.frame_rate);
    // A selection marker's end moves along, so it has to stay in range too.
    let latest = soundcraft_time::MAX_POSITION.saturating_sub(m.end.saturating_sub(m.start).max(0)).max(0);
    let at = m.start.saturating_add(step.saturating_mul(dir)).clamp(0, latest);
    // At the session's start there is no earlier to go: it says where it is and leaves no undo step.
    // A refused move leaves its own message on the status line.
    if at == m.start || app.run("markers.edit", json!({"id": id.0, "at": at})).is_ok() {
        keep_in_view(app, tl, at);
        app.ui.status = super::track_markers::position_line(&s, &MemoryLocation { start: at, ..m.clone() });
    }
    app.ui.announce_status();
}

/// Centres `at` in the timeline `tl` when it is out of view. The view goes to a position in samples,
/// not by the pixels `x_of` finds, which lose their precision far from the view.
fn keep_in_view(app: &mut SoundApp, tl: Rect, at: Samples) {
    let s = app.engine.session();
    if !tl.x_range().contains(x_of(s, tl, at)) {
        let half = soundcraft_time::to_samples(f64::from(tl.width()) / 2.0 * s.edit.zoom.samples_per_px.max(0.01));
        let _ = app.engine.execute("view.scroll", &json!({"to": at.saturating_sub(half)}));
    }
}

/// The markers `row` shows as controls for the keyboard and screen readers, in time order, in a
/// group named like the ruler's visible label whose description lists them. Each takes the focus
/// at its flag and name: Enter or Space goes to it, and Shift+F10 opens the menu that a right-click
/// anywhere on the marker opens. Plus and minus nudge it. `ruler` is the ruler's own response, which
/// takes the pointer.
fn marker_controls(app: &mut SoundApp, ui: &mut Ui, s: &Session, label: &str, row: &MarkerRow, area: Rect, ruler: &egui::Response) {
    if !ui.is_visible() || !area.is_positive() {
        return;
    }
    // The controls' ids carry the document's epoch, so an action queued for a marker of a replaced
    // session cannot match a marker of the new one that has the same id.
    let group = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("marker_ruler_controls", ruler.id, app.doc_epoch))
            .max_rect(area)
            .accessibility_role(egui::accesskit::Role::Group),
    );
    let mut shown: Vec<(&MemoryLocation, Option<Rect>)> = Vec::new();
    for (i, stop) in row.stops.iter().enumerate() {
        for (k, m) in stop.markers.iter().enumerate().filter(|(k, _)| row.seen[i][*k]) {
            shown.push((m, row.bounds(i, k).map(|r| r.intersect(area)).filter(|r| r.is_positive())));
        }
    }
    let _ = group.ctx().accesskit_node_builder(group.unique_id(), |node| {
        let description = if shown.is_empty() {
            crate::localization::text("No markers in view.").to_owned()
        } else {
            shown
                .iter()
                .map(|(m, _)| {
                    let start = s.format_position(m.start, s.edit.main_counter);
                    crate::localized_format!("{name} starts at {start}.", name = m.name, start = start)
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        node.set_label(label);
        node.set_description(description);
        node.set_bounds(egui::accesskit::Rect::new(area.min.x as f64, area.min.y as f64, area.max.x as f64, area.max.y as f64));
    });
    let control_id = |m: &MemoryLocation| group.unique_id().with(("marker", m.id.0));
    let scripted = app.scripted_key_press_indices();
    let pressed = if ruler.secondary_clicked() { ruler.interact_pointer_pos().and_then(|p| row.painted_at(p)).map(|m| m.id) } else { None };
    // Read before any menu runs: a marker that takes the focus from a deleted one must not also act
    // on the Enter that deleted it.
    let focused = group.memory(|memory| memory.focused());
    // A focused marker that leaves this ruler (moved in its dialog, or scrolled away) hands the
    // focus to the marker nearest to where it was, instead of dropping it.
    let last_focused = group.unique_id().with("last_focused");
    let drawn = || shown.iter().filter(|(_, bounds)| bounds.is_some()).map(|(m, _)| *m);
    if let Some(m) = drawn().find(|m| focused == Some(control_id(m))) {
        group.data_mut(|d| d.insert_temp(last_focused, (control_id(m), m.start)));
    } else if let Some((id, start)) = group.data(|d| d.get_temp::<(egui::Id, Samples)>(last_focused))
        && focused == Some(id)
        && let Some(m) = drawn().min_by_key(|m| m.start.abs_diff(start))
    {
        group.memory_mut(|memory| memory.request_focus(control_id(m)));
    }
    for (n, (m, bounds)) in shown.iter().enumerate() {
        let Some(bounds) = *bounds else { continue };
        let control = group.interact(bounds, control_id(m), Sense::FOCUSABLE);
        control.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, super::track_markers::position_line(s, m)));
        group.ctx().accesskit_node_builder(control.id, |node| node.add_action(egui::accesskit::Action::Click));
        // The key that opens the menu leaves the other keys of its pass to the menu.
        let takes_keys = focused == Some(control.id) && !crate::widgets::context_menu_by_key(&control);
        let keyed = takes_keys && group.input(|i| i.key_pressed(egui::Key::Enter) || i.key_pressed(egui::Key::Space));
        if keyed || group.input(|i| i.has_accesskit_action_request(control.id, egui::accesskit::Action::Click)) {
            go_to_and_say(app, s, m);
        }
        if takes_keys {
            for key in marker_keys(&group, &scripted) {
                match key {
                    MarkerKey::Nudge(dir) => nudge_marker(app, area, m.id, dir),
                    MarkerKey::History(id) => {
                        let ran = app.run(id, json!({})).is_ok();
                        let start = app.engine.session().markers.iter().find(|x| x.id == m.id).map(|x| x.start);
                        // Undo keeps the view, and the marker may be back out of it: it keeps the focus too.
                        if let Some(at) = start.filter(|_| ran) {
                            keep_in_view(app, area, at);
                        }
                    }
                }
            }
        }
        let pass = group.ctx().cumulative_pass_nr();
        group.data_mut(|d| {
            let (at, ids) = d.get_temp_mut_or_insert_with(marker_controls_drawn(), || (pass, Vec::<egui::Id>::new()));
            if *at != pass {
                (*at, *ids) = (pass, Vec::new());
            }
            ids.push(control.id);
        });
        if control.has_focus() {
            // Inside the marker's edges, as the rows above and below leave no room outside them.
            crate::widgets::focus_ring(&group.painter().with_clip_rect(area), bounds.shrink(3.0));
        }
        // A right-click reaches the ruler, so the marker under it takes that press for its menu.
        let opener = if pressed == Some(m.id) { control.union(ruler.clone()) } else { control.clone() };
        let beside = shown.get(n + 1).or_else(|| n.checked_sub(1).and_then(|p| shown.get(p))).map(|(m, _)| control_id(m));
        crate::widgets::context_menu(&opener, app.dialogs.open.is_none(), |ui| marker_menu(app, ui, s, m, control.id, beside));
    }
}

/// A marker's right-click menu. `control` is the marker's own, and `beside` a neighbour's, which
/// takes the keyboard focus when the marker is deleted by keyboard.
fn marker_menu(app: &mut SoundApp, ui: &mut Ui, s: &Session, m: &MemoryLocation, control: egui::Id, beside: Option<egui::Id>) {
    // The focus follows only the keyboard: after a mouse click, Space must still play.
    let by_key = |resp: &egui::Response| !resp.clicked_by(egui::PointerButton::Primary);
    ui.set_max_width(160.0);
    ui.add(crate::controls::Caption::new(egui::RichText::new(&m.name).strong()).truncate());
    let go = ui.action(crate::localization::text("Go To"));
    if go.clicked() {
        if by_key(&go) {
            go_to_and_say(app, s, m);
        } else {
            go_to(app, m, false);
        }
        ui.close();
    }
    let edit = ui.action(crate::localization::text("Edit…"));
    if edit.clicked() {
        if app.dialogs.open_edit_marker(&app.engine, m.id) && by_key(&edit) {
            app.dialogs.return_focus_to(control);
        }
        ui.close();
    }
    let delete = ui.action(crate::localization::text("Delete"));
    if delete.clicked() {
        if app.run("markers.delete", json!({"id": m.id.0})).is_ok() {
            app.ui.status = crate::localized_format!("Deleted {name}.", name = m.name);
            app.ui.announce_status();
            if let Some(beside) = beside.filter(|_| by_key(&delete)) {
                ui.memory_mut(|memory| memory.request_focus(beside));
            }
        }
        ui.close();
    }
}

/// Keeps labels for visible ticks inside the row; off-screen labels scroll out naturally. A label
/// that would have to move onto the one before it, which ends at `prev_right`, stays at its tick
/// and is cut off by the row.
fn ruler_label_left(mark_x: f32, row: Rect, label_width: f32, prev_right: f32) -> f32 {
    let at_tick = mark_x + 4.0;
    if mark_x < row.min.x || mark_x > row.max.x {
        return at_tick;
    }
    let left = row.min.x + 3.0;
    let right = (row.max.x - label_width - 3.0).max(left);
    let inside = at_tick.clamp(left, right);
    if inside < prev_right + 3.0 { at_tick } else { inside }
}

/// Keeps a single readable ruler label inside the row, shortening it when necessary.
fn ruler_label_galley(painter: &egui::Painter, row: Rect, label: String, color: Color32) -> std::sync::Arc<egui::Galley> {
    let mut job = egui::text::LayoutJob::simple(label, bold(RULER_FONT), color, (row.width() - 6.0).max(1.0));
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    painter.layout_job(job)
}

/// Where a timebase ruler sits: the timeline, its row and the visible range, and whether it is the bottom ruler
/// and the main one.
#[derive(Clone, Copy)]
pub(super) struct RulerRow {
    pub(super) tl: Rect,
    pub(super) row: Rect,
    view: Range,
    bottom: bool,
    main: bool,
}

/// The first ruler bar at or before `first` that lies on the grid of bars `1, 1 + every, ...`; at the
/// lowest bar number, where that bar has no number, the first one after it.
pub(super) fn first_ruler_bar(first: i64, every: i64) -> i64 {
    let aligned = i128::from(first) - (i128::from(first) - 1).rem_euclid(i128::from(every));
    let aligned = if aligned < i128::from(i64::MIN) { aligned + i128::from(every) } else { aligned };
    i64::try_from(aligned).unwrap_or(first)
}

fn timebase_ruler(painter: &egui::Painter, s: &Session, place: &RulerRow, f: TimeFormat, rate: soundcraft_time::FrameRate, brightness: i8) {
    let RulerRow { tl, row, view, bottom, main } = *place;
    let t = Tokens::current();
    let (base, text) = if main { t.main_ruler() } else { (t.ruler_bg, t.ruler_text) };
    let fill = crate::look::shade_surface(base, brightness);
    let ink = ruler_ink(text, fill, brightness);
    let tick = ruler_ink(t.ruler_tick, fill, brightness);
    let sr = s.sample_rate;
    let spp = s.edit.zoom.samples_per_px;
    let mut marks: Vec<(Samples, bool)> = Vec::new();
    match f {
        TimeFormat::BarsBeats => {
            // Bars every n so labels are ≥ 60 px apart.
            let bar_px = {
                let b = GridValue::Note { value: NoteValue::Bar, dotted: false, triplet: false };
                b.step_samples(view.start.max(0), sr, &s.tempo, rate) as f64 / spp
            };
            let every = [1i64, 2, 4, 8, 16, 32, 64, 128].into_iter().find(|n| bar_px * *n as f64 >= 60.0).unwrap_or(256);
            let first = s.tempo.bar_beat_at(view.start.max(0), sr).bar;
            // A session can number its first bar anything, up to the ends of the range.
            let mut bar = first_ruler_bar(first, every);
            let mut guard = 0;
            loop {
                let at = s.tempo.samples_at_bar_beat(soundcraft_time::BarBeat { bar, beat: 1, tick: 0 }, sr);
                if at > view.end || guard > 400 {
                    break;
                }
                marks.push((at, true));
                if bar_px * every as f64 >= 240.0 {
                    let m = s.tempo.meter_at_tick(s.tempo.samples_to_ticks(at, sr));
                    for beat in 2..=i64::from(m.numerator) {
                        marks.push((s.tempo.samples_at_bar_beat(soundcraft_time::BarBeat { bar, beat, tick: 0 }, sr), false));
                    }
                }
                let Some(next) = bar.checked_add(every) else { break };
                bar = next;
                guard += 1;
            }
        }
        TimeFormat::Samples => {
            let step = {
                let min = spp * 90.0;
                let mut st = 1i64;
                while (st as f64) < min {
                    st *= if st.to_string().starts_with('1') {
                        2
                    } else if st.to_string().starts_with('2') {
                        5
                    } else {
                        2
                    };
                    if st > 10_000_000_000 {
                        break;
                    }
                }
                st
            };
            let mut at = view.start.max(0).div_euclid(step) * step;
            while at <= view.end && marks.len() < 400 {
                marks.push((at, true));
                at += step;
            }
        }
        _ => {
            let step = nice_step(spp, sr.as_f64(), 70.0).max(1);
            let mut at = view.start.max(0).div_euclid(step) * step;
            while at <= view.end && marks.len() < 400 {
                marks.push((at, true));
                let sub = step / 4;
                if sub > 0 && (sub as f64 / spp) > 8.0 {
                    for k in 1..4 {
                        marks.push((at + sub * k, false));
                    }
                }
                at += step;
            }
        }
    }
    // Where the last label painted ends, so the next one is not moved onto it.
    let mut prev_right = f32::NEG_INFINITY;
    for (at, major) in marks {
        let x = x_of(s, tl, at);
        if major {
            painter.line_segment([pos2(x, row.min.y), pos2(x, row.max.y)], Stroke::new(1.0, tick));
            let label = match f {
                TimeFormat::BarsBeats => s.tempo.bar_beat_at(at, sr).bar.to_string(),
                TimeFormat::MinSecs => {
                    let secs = sr.seconds(at);
                    if secs.fract().abs() < 1e-9 {
                        format!("{}:{:02}", (secs / 60.0) as i64, (secs as i64) % 60)
                    } else {
                        format_position(at, f, sr, &s.tempo, rate, s.timecode_start, s.feet_frames_start())
                    }
                }
                _ => format_position(at, f, sr, &s.tempo, rate, s.timecode_start, s.feet_frames_start()),
            };
            let galley = ruler_label_galley(painter, row, label, ink);
            let left = ruler_label_left(x, row, galley.size().x, prev_right);
            prev_right = left + galley.size().x;
            painter.galley(pos2(left, row.center().y - galley.size().y * 0.5), galley, ink);
        } else {
            painter.line_segment([pos2(x, row.max.y - 4.0), pos2(x, row.max.y)], Stroke::new(1.0, tick));
        }
    }
    if bottom {
        painter.line_segment([pos2(tl.min.x, row.max.y), pos2(tl.max.x, row.max.y)], Stroke::new(1.0, t.border));
    }
}

/// The strip under the rulers: room for the view selector over the track headers, then the titles over the optional
/// columns; with `list` the insert columns hold one scrolling list.
pub(super) fn column_titles(ui: &Ui, rulers: Rect, end: f32, cols: &[Column], list: bool) {
    let t = Tokens::current();
    let line = Stroke::new(1.0, t.border);
    let mut x = end - cols.iter().map(|c| c.3).sum::<f32>();
    let row = strip(rulers).with_max_x(end);
    // The view selector's ink is for a panel; only the titles stand on the columns' ground.
    ui.painter().rect_filled(row, 0.0, t.panel_bg2);
    ui.painter().rect_filled(row.with_min_x(x), 0.0, t.column_title_bg);
    ui.painter().hline(strip(rulers).x_range(), row.min.y + 0.5, line);
    ui.painter().hline(strip(rulers).x_range(), row.max.y - 0.5, line);
    ui.painter().vline(end - 0.5, row.y_range(), line);
    for &(id, _, title, w) in cols {
        // The lists under it scroll per track, so the title can't name their slots.
        let title = if list && is_insert_column(id) { "INSERTS" } else { title };
        ui.painter().vline(x + 0.5, row.y_range(), line);
        ui.painter().text(
            pos2(x + w / 2.0, row.center().y),
            Align2::CENTER_CENTER,
            crate::localization::text(title),
            bold(10.0),
            t.column_title_text,
        );
        x += w;
    }
}

/// The ruler whose row holds the ruler selector: the main timebase's, which the selector can't hide, or while a command
/// has hidden it the first ruler with no key of its own at the left, or else the first one, which then goes without its
/// key. None with every ruler hidden.
fn selector_row(s: &Session, rulers: &[String]) -> Option<usize> {
    let own_key = |id: &String| matches!(id.as_str(), "tempo" | "tempo_editor" | "markers");
    let main = rulers.iter().position(|id| id == s.edit.main_counter.id());
    main.or_else(|| rulers.iter().position(|id| !own_key(id))).or(if rulers.is_empty() { None } else { Some(0) })
}

/// The rulers in the ruler selector, in the groups its lines separate.
const RULER_GROUPS: [&[&str]; 3] = [
    &["bars_beats", "min_secs", "timecode", "timecode2", "feet_frames", "samples"],
    &["tempo", "meter", "key", "chords"],
    &["markers", "markers2", "markers3", "markers4", "markers5"],
];

/// A selector at `r` named `name`: the icon `lines` paints, and the arrow of a menu.
fn selector_key(ui: &Ui, r: Rect, id: &str, name: &str, rest: Color32, lines: impl FnOnce(&egui::Painter, Color32)) -> egui::Response {
    let info = |name: &str| egui::WidgetInfo::labeled(egui::Role::ComboBox, ui.is_enabled(), name);
    label_key(ui, r, id, name, rest, info, |p, ink| {
        lines(p, ink);
        crate::icons::draw(p, Rect::from_center_size(pos2(r.max.x - 5.0, r.center().y), vec2(10.0, 10.0)), "triangle_down", ink);
    })
}

/// The menu of the selector `resp`, which stays open for several choices, where it was opened: a choice that moves the
/// selector's row leaves the items under the pointer. The selector says whether it is open.
fn selector_menu(resp: &egui::Response, items: impl FnOnce(&mut Ui)) {
    let popup = egui::Popup::default_response_id(resp);
    let opened_at = resp.id.with("menu_opened_at");
    let mut anchor = resp.clone();
    if egui::Popup::is_id_open(&resp.ctx, popup) {
        anchor.interact_rect = resp.ctx.data_mut(|d| *d.get_temp_mut_or(opened_at, resp.interact_rect));
    } else {
        resp.ctx.data_mut(|d| d.remove::<Rect>(opened_at));
    }
    crate::widgets::button_menu(&anchor, true, egui::PopupCloseBehavior::CloseOnClickOutside, items);
    let open = egui::Popup::is_id_open(&resp.ctx, popup);
    resp.ctx.accesskit_node_builder(resp.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
}

/// The ruler selector, in `lab` beside the main ruler's name and in its `ink`: which rulers are shown.
fn rulers_button(app: &mut SoundApp, ui: &Ui, lab: Rect, rulers: &[String], ink: Color32) {
    let s = app.engine.session_arc();
    let r = Rect::from_min_size(lab.min + vec2(4.0, 0.0), vec2(LABEL_X - 6.0, RULER_H - 1.0));
    let resp = selector_key(ui, r, "rulers", crate::localization::text("Rulers"), ink, |p, ink| {
        for k in 0..3u8 {
            p.hline(r.min.x + 2.0..=r.min.x + 13.0, r.center().y + (f32::from(k) - 1.0) * 4.0, Stroke::new(1.5, ink));
        }
    });
    let resp = resp.on_hover_text(crate::localization::text("Show or hide rulers"));
    selector_menu(&resp, |ui| {
        for (k, group) in RULER_GROUPS.iter().enumerate() {
            if k > 0 {
                ui.rule();
            }
            for &id in *group {
                let mut on = rulers.iter().any(|shown| shown == id);
                // The main ruler stays, and this selector with it.
                let fixed = on && id == s.edit.main_counter.id();
                if ui.add_enabled(!fixed, egui::Checkbox::new(&mut on, crate::localization::text(ruler_label(id)))).changed() {
                    let _ = match id {
                        "timecode2" | "markers2" | "markers3" | "markers4" | "markers5" => {
                            app.run(&format!("view.ruler_{id}"), json!({"visible": on}))
                        }
                        _ => app.run("view.ruler", json!({"ruler": id, "visible": on})),
                    };
                }
            }
        }
    });
}

/// The strip under the rulers, across the whole Edit window.
fn strip(rulers: Rect) -> Rect {
    rulers.with_min_y(rulers.max.y - COLUMN_TITLES_H - 3.0)
}

/// The Edit window view selector, on the strip above the first track's header: which columns sit beside the headers.
pub(super) fn views_button(app: &mut SoundApp, ui: &Ui, area: Rect) {
    let r = Rect::from_min_size(strip(area).min + vec2(4.0, 1.5), vec2(LABEL_X - 6.0, COLUMN_TITLES_H));
    let resp = selector_key(ui, r, "views", crate::localization::text("Views"), Tokens::current().ruler_text, |p, ink| {
        for k in 0..4u8 {
            p.vline(r.min.x + 3.0 + f32::from(k) * 3.5, r.center().y - 4.5..=r.center().y + 4.5, Stroke::new(1.5, ink));
        }
    });
    let resp = resp.on_hover_text(crate::localization::text("Columns beside the track headers: inserts, sends, I/O…"));
    selector_menu(&resp, |ui| {
        let shown = edit_columns(app.engine.session());
        for (id, label, _, _) in columns() {
            let mut on = shown.iter().any(|c| c.0 == id);
            if ui.checkbox(&mut on, crate::localization::text(label)).changed() {
                let _ = app.run(&format!("view.edit_{id}"), json!({"value": on}));
            }
        }
        ui.rule();
        if ui.action(crate::localization::text("All")).clicked() {
            let _ = app.run("view.edit_all", json!({}));
        }
        if ui.action(crate::localization::text("Minimal")).clicked() {
            let _ = app.run("view.edit_minimal", json!({}));
        }
    });
}

#[cfg(test)]
mod ruler_label_tests {
    use super::*;

    /// A long sample position is elided instead of extending beyond a narrow ruler.
    #[test]
    fn long_labels_are_shortened_to_the_visible_ruler_width() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let row = Rect::from_min_size(pos2(100.0, 0.0), vec2(40.0, RULER_H));
            let galley = ruler_label_galley(ui.painter(), row, "3001976512".into(), Color32::WHITE);
            assert!(galley.elided);
            let bounds = Rect::from_min_size(pos2(ruler_label_left(row.min.x, row, galley.size().x, f32::NEG_INFINITY), row.min.y), galley.size());
            assert!(row.contains_rect(bounds));
        });
        output.textures_delta.clear();
    }

    /// Visible ticks keep their labels inside the row, unless that would put one on the label before
    /// it, while off-screen ticks scroll away.
    #[test]
    fn first_ruler_label_stays_inside_the_visible_row() {
        let row = Rect::from_min_max(pos2(100.0, 0.0), pos2(300.0, 20.0));
        let alone = f32::NEG_INFINITY;
        assert!(ruler_label_left(80.0, row, 70.0, alone) < row.min.x);
        assert!(ruler_label_left(310.0, row, 70.0, alone) > row.max.x);
        assert_eq!(ruler_label_left(290.0, row, 70.0, alone), 227.0);
        assert_eq!(ruler_label_left(150.0, row, 70.0, alone), 154.0);
        // The label of the tick at 220 ends at 293.
        assert!(ruler_label_left(290.0, row, 70.0, 293.0) > 290.0);
    }

    /// Scrolling does not pin a label over its neighbor at either edge in any time format.
    #[test]
    fn scrolled_ruler_labels_do_not_overlap_at_the_left_edge() {
        let ctx = egui::Context::default();
        crate::fonts::install(&ctx, false);
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            let row = Rect::from_min_size(pos2(100.0, 0.0), vec2(400.0, RULER_H));
            for (format, first, second, spacing) in [
                ("BarsBeats", "123456", "123457", 60.0),
                ("Timecode", "01:23:45:12", "01:23:46:12", 70.0),
                ("Samples", "3001976500", "3001976600", 100.0),
                ("MinSecs", "123:45.000", "123:46.000", 70.0),
                ("FeetFrames", "123456+00", "123457+00", 70.0),
            ] {
                let first = ruler_label_galley(ui.painter(), row, first.into(), Color32::WHITE);
                let second = ruler_label_galley(ui.painter(), row, second.into(), Color32::WHITE);
                for position in 0..200 {
                    let scroll = spacing * position as f32 / 200.0;
                    // The first two ticks at the left edge, then the last two visible ones at the right.
                    for (edge, first_x) in [("left", row.min.x - scroll), ("right", row.max.x - spacing - scroll)] {
                        let second_x = first_x + spacing;
                        let first_right = ruler_label_left(first_x, row, first.size().x, f32::NEG_INFINITY) + first.size().x;
                        let second_left = ruler_label_left(second_x, row, second.size().x, first_right);
                        assert!(first_right <= second_left, "{format} labels overlap at the {edge} edge at scroll position {position}");
                    }
                }
            }
        });
        output.textures_delta.clear();
    }
}
