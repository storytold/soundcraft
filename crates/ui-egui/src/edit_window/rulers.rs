use super::input::snap;
use super::layout::{COLUMN_TITLES_H, COLUMNS, Column, RULER_H, edit_columns, sample_at, track_header_width, x_of};
use super::{
    Align2, Color32, GridValue, NoteValue, Range, Rect, Samples, Sense, Session, Shape, SoundApp, Stroke, TimeFormat, Tokens, Ui, bold,
    format_position, json, pos2, regular, rgb, vec2,
};
use soundcraft_model::{MarkerKind, MemoryLocation};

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

/// The tempo editor: a graph of tempo over time. Click adds a change, Alt-click removes the nearest.
fn tempo_editor(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, tl: Rect, row: Rect) {
    let sr = s.sample_rate;
    painter.rect_filled(row, 0.0, Color32::from_rgb(24, 40, 32));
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
        painter.circle_filled(pos2(x, y_of(e.bpm)), 3.0, Color32::from_rgb(140, 230, 160));
    }
    painter.add(Shape::line(pts, Stroke::new(1.5, Color32::from_rgb(140, 230, 160))));
    painter.text(pos2(tl.min.x + 4.0, row.min.y + 8.0), Align2::LEFT_CENTER, format!("{hi:.0}"), regular(9.0), Color32::from_rgb(120, 160, 130));
    painter.text(pos2(tl.min.x + 4.0, row.max.y - 8.0), Align2::LEFT_CENTER, format!("{lo:.0}"), regular(9.0), Color32::from_rgb(120, 160, 130));
    let resp = ui.interact(row, ui.scope_id().with("tempo_editor"), Sense::click());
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

/// How far the pointer moves sideways before a dragged marker follows it in time.
const MARKER_SLIDE: f32 = 3.0;

/// Dragging a marker on its ruler: a line shows where it lands (snapped to the grid), and the
/// release moves it there with `markers.edit`. The marker keeps its offset from the pointer, so
/// grabbing it off-centre does not jump it. The press picks the marker a click there would, the
/// nearest one in reach. Only the primary button drags a marker.
fn marker_drag(app: &mut SoundApp, ui: &mut Ui, s: &Session, stops: &[MarkerStop<'_>], place: &RulerRow, lane: u8, resp: &egui::Response) {
    let RulerRow { tl, row, .. } = *place;
    let key = ui.scope_id().with(("marker_drag", lane));
    if resp.drag_started_by(egui::PointerButton::Primary)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(m) = marker_hit(stops, |at| x_of(s, tl, at), origin, row.min.y + 2.0, row.max.y - 2.0)
    {
        let grab = MarkerGrab { id: m.id.0, start: m.start, from: sample_at(s, tl, origin.x), origin_x: origin.x, slid: false, at: m.start };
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
        let released = ui.input(|i| i.pointer.any_released() && !i.key_pressed(egui::Key::Escape));
        if resp.drag_stopped() && released && at != start {
            let _ = app.run("markers.edit", json!({"id": id, "at": at}));
        }
        return;
    }
    ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, grab));
    let x = x_of(s, tl, at);
    ui.painter().with_clip_rect(row).line_segment([pos2(x, row.min.y + 1.0), pos2(x, row.max.y - 1.0)], Stroke::new(2.0, Tokens::current().accent));
}

/// The timeline selection, which is the edit selection while the two are linked.
fn timeline_selection(s: &Session) -> Range {
    if s.edit.link_timeline_edit { s.edit.selection } else { s.edit.timeline_selection }
}

/// A primary-button drag along a timebase ruler: the sample under the press, where that was, and whether the pointer has
/// moved sideways enough to select a range.
#[derive(Clone, Copy)]
struct RulerDrag {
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
        let drag = RulerDrag { from: sample_at(s, tl, origin.x).max(0), origin_x: origin.x, slid: false };
        ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, drag));
    }
    let drag = ui.ctx().memory(|mem| mem.data.get_temp::<RulerDrag>(key));
    // Escape stops a drag too, but is not a release, not even in the frame of one: the range stays as it was last shown.
    let released = resp.drag_stopped_by(primary) && !ui.input(|i| i.key_pressed(egui::Key::Escape));
    if resp.drag_stopped() {
        ui.ctx().memory_mut(|mem| mem.data.remove::<RulerDrag>(key));
    }
    let Some(p) = resp.interact_pointer_pos() else { return };
    let at = sample_at(s, tl, p.x).max(0);
    let mut click = resp.clicked();
    if let Some(mut drag) = drag
        && (released || resp.dragged_by(primary))
    {
        drag.slid |= (p.x - drag.origin_x).abs() >= MARKER_SLIDE;
        if drag.slid {
            let (from, to) = (snap(s, drag.from), snap(s, at));
            let range = Range::new(from.min(to), from.max(to));
            // While linked, the stored timeline range can lag behind the edit selection that the ruler shows (a command that
            // moves the edit selection alone), so the range shown is not proof that both hold it.
            let held = range == timeline_selection(s) && s.edit.timeline_selection == timeline_selection(s);
            if !held {
                let _ = app.run("edit.select", json!({"start": range.start, "end": range.end, "timeline": true}));
            }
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
/// or after it (it then draws [`MIN_BAND_W`] wide). Markers on other lanes and track markers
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

/// The narrowest the last band draws when it starts at or after the session's end.
pub(super) const MIN_BAND_W: f32 = 6.0;

/// The least room before the next pin that a band's name held at the view's edge keeps; with less,
/// it moves on past that pin.
const MIN_NAME_ROOM: f32 = 16.0;

/// How far from a marker's start a press still reaches it.
const MARKER_REACH: f32 = 8.0;

/// Stripe `k` of `n` between `top` and `bottom`.
pub(super) fn stripe(top: f32, bottom: f32, k: usize, n: usize) -> (f32, f32) {
    let h = (bottom - top) / n as f32;
    (top + h * k as f32, top + h * (k + 1) as f32)
}

/// Half a pin's width: a pin spans this far either side of its marker's start.
const PIN_HALF_W: f32 = 5.0;

/// The location a press at `p` reaches on a marker ruler: on the stop whose start is nearest,
/// within [`MARKER_REACH`] (a tie goes to the earlier one), the stripe under `p.y`. On the pin
/// every location at that start has a stripe; beside it, within reach, only the band's point
/// markers do, so a press there picks among those.
pub(super) fn marker_hit<'a>(
    stops: &[MarkerStop<'a>],
    x_at: impl Fn(Samples) -> f32,
    p: egui::Pos2,
    top: f32,
    bottom: f32,
) -> Option<&'a MemoryLocation> {
    let (d, stop) = stops
        .iter()
        .map(|stop| ((x_at(stop.markers[0].start) - p.x).abs(), stop))
        .filter(|(d, _)| *d < MARKER_REACH)
        .min_by(|(a, _), (b, _)| a.total_cmp(b))?;
    let points = stop.markers.iter().filter(|m| m.kind == MarkerKind::Marker).count();
    let beside_pin = d > PIN_HALF_W && points > 0;
    let n = if beside_pin { points } else { stop.markers.len() };
    let k = (((p.y - top) / (bottom - top).max(1.0)) * n as f32).floor().clamp(0.0, (n - 1) as f32) as usize;
    if beside_pin { stop.markers.iter().copied().filter(|m| m.kind == MarkerKind::Marker).nth(k) } else { Some(stop.markers[k]) }
}

/// The pin at a marker's start.
fn pin(x: f32, row: Rect) -> Vec<egui::Pos2> {
    vec![
        pos2(x - PIN_HALF_W, row.min.y + 2.0),
        pos2(x + PIN_HALF_W, row.min.y + 2.0),
        pos2(x + PIN_HALF_W, row.max.y - 6.0),
        pos2(x, row.max.y - 2.0),
        pos2(x - PIN_HALF_W, row.max.y - 6.0),
    ]
}

/// Expose a marker ruler as one read-only graphic, named like its visible label, whose
/// description lists `shown` (the locations it painted in view) and where each starts.
fn describe_marker_ruler(ui: &Ui, s: &Session, label: &str, shown: &[&MemoryLocation], row: Rect) {
    if !ui.is_visible() || !row.is_positive() {
        return;
    }
    let id = ui.scope_id().with(("marker_ruler_description", label));
    let ctx = ui.ctx();
    ctx.register_accesskit_parent(id, ui.unique_id());
    let _ = ctx.accesskit_node_builder(id, |node| {
        let description = if shown.is_empty() {
            crate::localization::text("No markers in view.").to_owned()
        } else {
            shown
                .iter()
                .map(|m| {
                    let start = s.format_position(m.start, s.edit.main_counter);
                    crate::localized_format!("{name} starts at {start}.", name = m.name, start = start)
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        node.set_role(egui::accesskit::Role::Image);
        node.set_label(label);
        node.set_description(description);
        node.set_bounds(egui::accesskit::Rect::new(row.min.x as f64, row.min.y as f64, row.max.x as f64, row.max.y as f64));
    });
}

/// Draw each enabled ruler and handle its clicks and double-clicks against the visible sample range.
pub(super) fn draw_rulers(app: &mut SoundApp, ui: &mut Ui, area: Rect, tl: Rect, rulers: &[String]) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    ui.painter().rect_filled(area, 0.0, t.ruler_bg);
    let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
    let sr = s.sample_rate;
    let head_w = track_header_width(&s);
    // The selection is marked in the main timebase ruler, or in the top one when that is hidden.
    let main = rulers.iter().position(|id| TimeFormat::from_id(id) == Some(s.edit.main_counter)).unwrap_or(0);
    let marker = selection_marker_colour(&t, s.tracks.iter().any(|track| track.mixer.record_arm));
    let mut y0 = area.min.y + 3.0;
    for (i, id) in rulers.iter().enumerate() {
        let h = ruler_height(id);
        let row = Rect::from_min_max(pos2(tl.min.x, y0), pos2(tl.max.x, y0 + h));
        let lab = Rect::from_min_max(pos2(area.min.x, y0), pos2(area.min.x + head_w, y0 + h));
        y0 += h;
        let painter = ui.painter().with_clip_rect(row);
        ui.painter().text(
            pos2(lab.max.x - 12.0, lab.center().y),
            Align2::RIGHT_CENTER,
            crate::localization::text(ruler_label(id)),
            bold(11.0),
            t.ruler_text,
        );
        let fmt = TimeFormat::from_id(id);
        match id.as_str() {
            "tempo" => {
                painter.rect_filled(row.shrink2(vec2(0.0, 1.0)), 0.0, t.tempo_ruler);
                let tresp = ui.interact(row, ui.scope_id().with("tempo_ruler"), Sense::click());
                if tresp.double_clicked()
                    && let Some(p) = tresp.interact_pointer_pos()
                {
                    let at = snap(&s, sample_at(&s, tl, p.x).max(0));
                    let bpm = s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(at, sr));
                    app.dialogs.set(crate::dialogs::Dialog::TempoChange { at, bpm });
                }
                let mut last_label = f32::MIN;
                for ev in s.tempo.tempos() {
                    let x = x_of(&s, tl, s.tempo.tick_to_samples(ev.tick, sr));
                    painter.add(Shape::convex_polygon(
                        vec![pos2(x, row.min.y + 3.0), pos2(x + 7.0, row.center().y), pos2(x, row.max.y - 3.0)],
                        Color32::from_rgb(220, 60, 50),
                        Stroke::NONE,
                    ));
                    if x - last_label > 46.0 {
                        last_label = x;
                        painter.text(
                            pos2(x + 10.0, row.center().y),
                            Align2::LEFT_CENTER,
                            format!("{}", (ev.bpm * 100.0).round() / 100.0),
                            bold(11.0),
                            Color32::from_rgb(230, 240, 230),
                        );
                    }
                }
            }
            "meter" => {
                painter.rect_filled(row.shrink2(vec2(0.0, 1.0)), 0.0, t.meter_ruler);
                for ev in s.tempo.meters() {
                    let x = x_of(&s, tl, s.tempo.tick_to_samples(ev.tick, sr));
                    painter.text(
                        pos2(x + 6.0, row.center().y),
                        Align2::LEFT_CENTER,
                        format!("{}/{}", ev.numerator, ev.denominator),
                        bold(11.0),
                        Color32::from_rgb(230, 236, 240),
                    );
                }
            }
            "tempo_editor" => {
                tempo_editor(app, ui, &painter, &s, tl, row);
            }
            "key" => {
                painter.rect_filled(row, 0.0, Color32::from_rgb(64, 52, 88));
                if s.key_signatures.is_empty() {
                    painter.text(
                        pos2(tl.min.x + 6.0, row.center().y),
                        Align2::LEFT_CENTER,
                        crate::localization::text("C major"),
                        bold(11.0),
                        Color32::from_rgb(220, 214, 236),
                    );
                }
                for (at, k) in &s.key_signatures {
                    let x = x_of(&s, tl, *at);
                    painter.line_segment([pos2(x, row.min.y + 2.0), pos2(x, row.max.y - 2.0)], Stroke::new(2.0, Color32::from_rgb(200, 180, 240)));
                    painter.text(pos2(x + 5.0, row.center().y), Align2::LEFT_CENTER, k, bold(11.0), Color32::from_rgb(236, 230, 250));
                }
                let resp = ui.interact(row, ui.scope_id().with("key_ruler"), Sense::click());
                if resp.double_clicked()
                    && let Some(p) = resp.interact_pointer_pos()
                {
                    let at = snap(&s, sample_at(&s, tl, p.x).max(0));
                    let _ = app.run("event.add_key_change", json!({"at": at, "key": "G major"}));
                }
            }
            "timecode2" => {
                // A second timecode ruler at 25 fps when the session runs at another rate (or 30 otherwise).
                let alt = if s.frame_rate == soundcraft_time::FrameRate::Fps25 {
                    soundcraft_time::FrameRate::Fps30
                } else {
                    soundcraft_time::FrameRate::Fps25
                };
                timebase_ruler(&painter, &s, &RulerRow { tl, row, view, bottom: i + 1 == rulers.len() }, TimeFormat::Timecode, alt);
                let resp = ui.interact(row, ui.scope_id().with(("ruler", id.as_str())), Sense::click_and_drag());
                locate_or_select(app, ui, &s, tl, &resp);
            }
            "markers" | "markers2" | "markers3" | "markers4" | "markers5" | "chords" => {
                marker_ruler(app, ui, &painter, &s, id, &RulerRow { tl, row, view, bottom: false });
            }
            _ => {
                if let Some(f) = fmt {
                    timebase_ruler(&painter, &s, &RulerRow { tl, row, view, bottom: i + 1 == rulers.len() }, f, s.frame_rate);
                    let resp = ui.interact(row, ui.scope_id().with(("ruler", id.as_str())), Sense::click_and_drag());
                    locate_or_select(app, ui, &s, tl, &resp);
                }
            }
        }
        if i == main {
            let sel = timeline_selection(&s);
            let (x0, x1) = (x_of(&s, tl, sel.start), x_of(&s, tl, sel.end));
            // The start's left half reaches out to the left of the timeline when the start is at its
            // edge (a new session: insertion at 0, scroll 0), so the clip widens by that much, over
            // the empty strip next to the ruler row only (never into the track headers below). A start
            // scrolled out of view keeps the plain clip, so its half does not show in that strip.
            let reach = if x0 >= tl.min.x { ARROW_REACH } else { 0.0 };
            let markers = ui.painter().with_clip_rect(row.with_min_x(row.min.x - reach));
            markers.extend(selection_markers(x0, x1, row, marker, t.text_dark));
        }
        if id == "min_secs" || id == "bars_beats" || id == "timecode" || id == "samples" || id == "feet_frames" {
            // Main timebase marker (blue tick like a selected ruler).
            if Some(s.edit.main_counter) == fmt {
                ui.painter().rect_filled(Rect::from_min_size(pos2(lab.min.x + 6.0, lab.center().y - 3.0), vec2(6.0, 6.0)), 1.0, t.accent);
            }
        }
    }
    ui.painter().line_segment([pos2(area.min.x, area.max.y - 1.0), pos2(area.max.x, area.max.y - 1.0)], Stroke::new(1.0, t.border));
}

/// The pins of `stops` (starting at `xs`), each cut off halfway to its neighbours' starts, as a
/// press goes to the nearest start. A drawn pin marks every location of its stop as `seen`.
fn draw_pins(painter: &egui::Painter, stops: &[MarkerStop], xs: &[f32], row: Rect, seen: &mut [Vec<bool>]) {
    let (top, bottom) = (row.min.y + 2.0, row.max.y - 2.0);
    for (i, stop) in stops.iter().enumerate() {
        let x = xs[i];
        // A pin stops halfway to its neighbours' starts, as a press goes to the nearest start.
        let left = i.checked_sub(1).map_or(x - 5.0, |p| (x - 5.0).max((xs[p] + x) / 2.0));
        let right = xs.get(i + 1).map_or(x + 5.0, |next| (x + 5.0).min((x + next) / 2.0));
        if right <= row.min.x || left >= row.max.x || right <= left {
            continue;
        }
        seen[i].fill(true);
        let pinned = painter.with_clip_rect(Rect::from_min_max(pos2(left, row.min.y), pos2(right, row.max.y)).intersect(row));
        let n = stop.markers.len();
        if n == 1 {
            let col = marker_colour(stop.markers[0]);
            let outline = if stop.band.is_some() { Stroke::new(1.0, ink_on(col)) } else { Stroke::NONE };
            pinned.add(Shape::convex_polygon(pin(x, row), col, outline));
        } else {
            // Locations at one sample split their pin into stripes, so the colour under a press
            // is the location it reaches.
            for (k, m) in stop.markers.iter().enumerate() {
                let (y0, y1) = stripe(top, bottom, k, n);
                pinned.rect_filled(Rect::from_min_max(pos2(x - 5.0, y0), pos2(x + 5.0, y1)), 0.0, marker_colour(m));
            }
        }
    }
}

/// Each end of a stored selection gets a two-tone tick, dark outside and light inside, so it
/// reads on any band, stripe, other selection or name chip: ticks go on last, after every fill,
/// pin and name, so a name running across a selection's end leaves that end showing.
fn draw_ticks(painter: &egui::Painter, selections: &[(Rect, Color32)]) {
    for (rect, _) in selections {
        for x in [rect.min.x, rect.max.x] {
            let ends = [pos2(x, rect.min.y), pos2(x, rect.max.y)];
            painter.line_segment(ends, Stroke::new(3.0, Color32::BLACK));
            painter.line_segment(ends, Stroke::new(1.0, Color32::WHITE));
        }
    }
}

/// A name on a marker ruler: the stop it names, where its chip starts, how far right it may
/// reach, the text, and the chip colour its ink is chosen for.
struct RulerName {
    stop: usize,
    x: f32,
    limit: f32,
    text: String,
    chip: Color32,
}

/// One marker ruler: its bands, stored selections, pins, names and selection ends, painted in that order, and
/// its clicks: recall a marker, Alt-click deletes it, double-click renames it or adds one.
fn marker_ruler(app: &mut SoundApp, ui: &mut Ui, painter: &egui::Painter, s: &Session, id: &str, place: &RulerRow) {
    let RulerRow { tl, row, .. } = *place;
    let t = Tokens::current();
    let lane = marker_lane(id).unwrap_or(1);
    painter.rect_filled(row, 0.0, if id == "chords" { Color32::from_rgb(40, 56, 60) } else { t.marker_ruler });
    let session_end = super::universe::content_end(app, ui.ctx());
    let stops = marker_stops(&s.markers, lane, session_end);
    let xs: Vec<f32> = stops.iter().map(|stop| x_of(s, tl, stop.markers[0].start)).collect();
    let (top, bottom) = (row.min.y + 2.0, row.max.y - 2.0);
    let font = bold(11.0);
    // A band counts as in view only when some of it shows, not when it just touches the view's
    // edge; a selection that touches it still shows half its end tick there, so it counts.
    let in_row = |x0: f32, x1: f32| x1 > row.min.x && x0 < row.max.x;
    let touches_row = |x0: f32, x1: f32| x1 >= row.min.x && x0 <= row.max.x;
    // Painted in layers whatever order the markers are stored in: bands, then stored selections,
    // then pins, then names, then the selections' end ticks, so a selection always shows over a
    // band, every name over both, and a selection's ends over everything.
    // `seen` marks each location that painted something in view, for the description: a band
    // its point markers, a selection itself, and a pin or a name every location of its stop.
    let mut seen: Vec<Vec<bool>> = stops.iter().map(|stop| vec![false; stop.markers.len()]).collect();
    // A stored selection's range and its fill.
    let mut selections: Vec<(Rect, Color32)> = Vec::new();
    // The stop whose band holds the view's left edge, if one does: its name wins there.
    let mut held: Option<usize> = None;
    let mut names: Vec<RulerName> = Vec::new();
    for (i, stop) in stops.iter().enumerate() {
        let x = xs[i];
        if x - 5.0 > row.max.x {
            break;
        }
        let mut limit = row.max.x;
        let mut name_x = x + 8.0;
        if let Some(band) = stop.band {
            let x1 = if band.end > band.start { x_of(s, tl, band.end) } else { x + MIN_BAND_W };
            if in_row(x, x1) {
                for (k, m) in stop.markers.iter().enumerate() {
                    seen[i][k] |= m.kind == MarkerKind::Marker;
                }
                // Only point markers stripe the band; every member stripes the pin.
                let points: Vec<&MemoryLocation> = stop.markers.iter().copied().filter(|m| m.kind == MarkerKind::Marker).collect();
                for (k, m) in points.iter().enumerate() {
                    let (y0, y1) = stripe(top, bottom, k, points.len());
                    painter.rect_filled(Rect::from_min_max(pos2(x, y0), pos2(x1, y1)), if points.len() > 1 { 0.0 } else { 2.0 }, marker_colour(m));
                }
                // While its band is in view, a band's name stays in view.
                name_x = name_x.max(row.min.x + 4.0);
                if x <= row.min.x {
                    held = Some(i);
                }
            }
            // A name is cut off at its band's end, the last band's at the session end. A marker at
            // or past the session end has only a stub, so its name may run on past it while the
            // stub or its pin shows.
            if band.end > band.start {
                limit = limit.min(x1);
            } else if x1 <= row.min.x {
                // Its stub and pin have both scrolled out to the left, so its name goes with them.
                limit = row.min.x;
            }
        }
        for (k, m) in stop.markers.iter().enumerate().filter(|(_, m)| m.kind == MarkerKind::Selection) {
            let x1 = x_of(s, tl, m.end);
            if touches_row(x, x1) {
                seen[i][k] = true;
                selections.push((Rect::from_min_max(pos2(x, row.min.y + 3.0), pos2(x1, row.max.y - 3.0)), marker_colour(m).gamma_multiply(0.5)));
            }
        }
        // A name stops at the first pin it would reach, so it never hides one; pins left of
        // where it starts are behind it already.
        let mut next = i + 1 + xs[i + 1..].partition_point(|nx| nx + 5.0 <= name_x);
        // The name of the band held at the view's edge moves on to just after a pin that leaves it
        // no room there (a stored selection's, inside the band), while the band goes on past it.
        if held == Some(i) {
            while let Some(&nx) = xs.get(next)
                && nx - 5.0 - name_x < MIN_NAME_ROOM
                && nx + 8.0 < limit
            {
                name_x = nx + 8.0;
                next += 1 + xs[next + 1..].partition_point(|nx| nx + 5.0 <= name_x);
            }
        }
        limit = limit.min(xs.get(next).map_or(row.max.x, |nx| nx - 5.0));
        // A name that cannot reach the view keeps no text, so stops scrolled past cost no allocation.
        let text = if limit > row.min.x { stop.markers.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(" / ") } else { String::new() };
        names.push(RulerName { stop: i, x: name_x, limit, text, chip: marker_colour(stop.markers[0]) });
    }
    for (rect, fill) in &selections {
        painter.rect_filled(*rect, 2.0, *fill);
    }
    // The name of the band at the view's edge wins over the names of stops before it, which would
    // otherwise run in from the left over it.
    if let Some(held) = held {
        for name in names.iter_mut().filter(|name| name.stop < held) {
            name.limit = name.limit.min(row.min.x);
        }
    }
    draw_pins(painter, &stops[..names.len()], &xs, row, &mut seen);
    // Every name sits on a chip of the colour its ink was chosen for, so it keeps its contrast
    // whatever is under it. Names go left to right, and one that would start under a name
    // already drawn (a stop scrolled off to the left, under a band's name kept in view) is left
    // out rather than drawn over it.
    let mut drawn_to = f32::NEG_INFINITY;
    for name in names {
        let clip = Rect::from_min_max(pos2(name.x - 1.0, row.min.y), pos2(name.limit, row.max.y)).intersect(row);
        if !clip.is_positive() {
            continue;
        }
        let ink = ink_on(name.chip);
        let clipped = painter.with_clip_rect(clip);
        let galley = clipped.layout_no_wrap(name.text, font.clone(), ink);
        let at = Align2::LEFT_CENTER.anchor_size(pos2(name.x, row.center().y), galley.size());
        if !at.intersect(clip).is_positive() || at.min.x - 1.0 < drawn_to {
            continue;
        }
        drawn_to = (at.max.x + 1.0).min(clip.max.x);
        seen[name.stop].fill(true);
        clipped.rect_filled(at.expand(1.0), 2.0, name.chip);
        clipped.galley(at.min, galley, ink);
    }
    draw_ticks(painter, &selections);
    let shown: Vec<&MemoryLocation> =
        stops.iter().zip(&seen).flat_map(|(stop, seen)| stop.markers.iter().zip(seen).filter(|(_, seen)| **seen).map(|(m, _)| *m)).collect();
    describe_marker_ruler(ui, s, crate::localization::text(ruler_label(id)), &shown, row);
    // Click on the marker ruler: recall a marker; double-click renames it, or adds one;
    // dragging a marker moves it along the ruler.
    let resp = ui.interact(row, ui.scope_id().with(("marker_ruler", lane)), Sense::click_and_drag());
    marker_drag(app, ui, s, &stops, place, lane, &resp);
    if let Some(p) = resp.interact_pointer_pos() {
        let hit = marker_hit(&stops, |at| x_of(s, tl, at), p, top, bottom);
        if resp.double_clicked() {
            match hit {
                Some(m) => {
                    let _ = app.dialogs.open_edit_marker(&app.engine, m.id);
                }
                None => app.dialogs.open_new_marker(&app.engine, MarkerKind::Marker, Some(sample_at(s, tl, p.x).max(0)), lane),
            }
        } else if resp.clicked()
            && let Some(m) = hit
        {
            if ui.input(|i| i.modifiers.alt) {
                let _ = app.run("markers.delete", json!({"number": m.number}));
            } else {
                // Only a recall picks the marker for the palette; a deleted one is nothing to colour.
                let _ = app.run("markers.recall", json!({"number": m.number}));
                crate::panels::palette_retarget(app, crate::panels::PaletteTarget::Markers, m.id.0);
            }
        }
    }
}

/// Where a timebase ruler sits: the timeline, its row and the visible range, and whether it is the bottom ruler.
#[derive(Clone, Copy)]
struct RulerRow {
    tl: Rect,
    row: Rect,
    view: Range,
    bottom: bool,
}

fn timebase_ruler(painter: &egui::Painter, s: &Session, place: &RulerRow, f: TimeFormat, rate: soundcraft_time::FrameRate) {
    let RulerRow { tl, row, view, bottom } = *place;
    let t = Tokens::current();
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
            let mut bar = first - (first - 1).rem_euclid(every);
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
                bar += every;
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
    for (at, major) in marks {
        let x = x_of(s, tl, at);
        if major {
            painter.line_segment([pos2(x, row.min.y + 2.0), pos2(x, row.max.y)], Stroke::new(1.0, t.ruler_tick));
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
            painter.text(pos2(x + 3.0, row.center().y), Align2::LEFT_CENTER, label, regular(11.0), t.ruler_text);
        } else {
            painter.line_segment([pos2(x, row.max.y - 4.0), pos2(x, row.max.y)], Stroke::new(1.0, t.ruler_tick));
        }
    }
    if bottom {
        painter.line_segment([pos2(tl.min.x, row.max.y), pos2(tl.max.x, row.max.y)], Stroke::new(1.0, t.border));
    }
}

/// Captions over the header columns, boxed in their own row under the rulers.
pub(super) fn column_titles(ui: &Ui, s: &Session, rulers: Rect, cols: &[Column]) {
    if cols.is_empty() {
        return;
    }
    let t = Tokens::current();
    let line = Stroke::new(1.0, t.border);
    let mut x = rulers.min.x + track_header_width(s);
    let end = x + cols.iter().map(|c| c.3).sum::<f32>();
    let row = Rect::from_min_max(pos2(x, rulers.max.y - COLUMN_TITLES_H - 3.0), pos2(end, rulers.max.y));
    ui.painter().rect_filled(row, 0.0, t.panel_bg2);
    ui.painter().hline(rulers.min.x..=end, row.min.y + 0.5, line);
    ui.painter().hline(rulers.min.x..=end, row.max.y - 0.5, line);
    ui.painter().vline(end - 0.5, row.y_range(), line);
    for &(_, _, title, w) in cols {
        ui.painter().vline(x + 0.5, row.y_range(), line);
        ui.painter().text(pos2(x + w / 2.0, row.center().y), Align2::CENTER_CENTER, crate::localization::text(title), bold(10.0), t.section_label);
        x += w;
    }
}

/// The Edit window view selector: which columns sit beside the track headers.
pub(super) fn views_button(app: &mut SoundApp, ui: &mut Ui, rulers: Rect) {
    let r = Rect::from_min_size(rulers.min + vec2(6.0, 5.0), vec2(50.0, 18.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r));
    let resp = crate::widgets::selector_box(&mut child, r.width(), r.height(), crate::localization::text("Views"), Tokens::current().text);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, child.is_enabled(), crate::localization::text("Views")));
    let resp = resp.on_hover_text(crate::localization::text("Columns beside the track headers: inserts, sends, I/O…"));
    egui::Popup::menu(&resp).close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside).show(|ui| {
        let shown = edit_columns(app.engine.session());
        for (id, label, _, _) in COLUMNS {
            if ui.add(egui::Button::new(label).selected(shown.iter().any(|c| c.0 == id))).clicked() {
                let _ = app.run(&format!("view.edit_{id}"), json!({}));
            }
        }
        ui.separator();
        if ui.button(crate::localization::text("All")).clicked() {
            let _ = app.run("view.edit_all", json!({}));
        }
        if ui.button(crate::localization::text("Minimal")).clicked() {
            let _ = app.run("view.edit_minimal", json!({}));
        }
    });
}
