//! Track markers: memory locations that belong to one track, drawn in a thin lane under that
//! track's main playlist while View > Marker Displays > Track Lane is on. The lane is for the
//! pointer; Memory Locations lists every track marker with its track for the keyboard.
use super::layout::{sample_at, x_of};
use super::{Color32, Rect, Sense, Session, SoundApp, Stroke, Tokens, Track, TrackKind, Ui, json, pos2, regular, rgb};
use egui::Pos2;
use soundcraft_model::{MarkerId, MemoryLocation, TrackId};
use std::collections::HashMap;
use std::sync::Arc;

/// Height of a track's marker lane.
pub const MARKER_LANE_H: f32 = 18.0;
/// Markers whose start lines are closer than this share one band, so neither hides the other.
const SHARE_PX: f32 = 4.0;
/// A band can be grabbed this far left of its start line, where the line is drawn.
const GRAB_PX: f32 = 3.0;

/// Whether `track` shows a marker lane. With Track Lane on, every track that holds clips gets one,
/// so its first marker can be added by double-clicking there; any other track gets one only while
/// it has markers of its own.
pub fn marker_lane_shown(s: &Session, track: &Track) -> bool {
    s.edit.flag("view.marker.track_lane")
        && (matches!(track.kind, TrackKind::Audio | TrackKind::Midi | TrackKind::Instrument) || s.markers.iter().any(|m| m.track == Some(track.id)))
}

/// The marker lane's height for `track`: nothing when it has none.
pub fn marker_lane_height(s: &Session, track: &Track) -> f32 {
    if marker_lane_shown(s, track) { MARKER_LANE_H } else { 0.0 }
}

type MarkerIndex = Arc<HashMap<TrackId, Vec<MemoryLocation>>>;

/// Every track's own markers in time order, grouped once per session change rather than per lane
/// and frame.
fn marker_index(app: &SoundApp, ui: &Ui) -> MarkerIndex {
    let s = app.engine.session_arc();
    let key = (Arc::as_ptr(&s) as usize, app.engine.revision);
    let id = egui::Id::unique("track_marker_index");
    if let Some((k, index)) = ui.ctx().memory(|m| m.data.get_temp::<((usize, u64), MarkerIndex)>(id))
        && k == key
    {
        return index;
    }
    let mut by_track: HashMap<TrackId, Vec<MemoryLocation>> = HashMap::new();
    for m in &s.markers {
        if let Some(t) = m.track {
            by_track.entry(t).or_default().push(m.clone());
        }
    }
    for ms in by_track.values_mut() {
        ms.sort_by_key(|m| (m.start, m.number));
    }
    let index = Arc::new(by_track);
    ui.ctx().memory_mut(|m| m.data.insert_temp(id, (key, Arc::clone(&index))));
    index
}

/// Markers that start within a few pixels of each other at this zoom, drawn and picked as one band.
struct Band<'a> {
    x: f32,
    markers: Vec<&'a MemoryLocation>,
}

fn bands<'a>(s: &Session, tl: Rect, markers: &'a [MemoryLocation]) -> Vec<Band<'a>> {
    let mut out: Vec<Band<'a>> = Vec::new();
    for m in markers {
        let x = x_of(s, tl, m.start);
        match out.last_mut() {
            Some(b) if x - b.x < SHARE_PX => b.markers.push(m),
            _ => out.push(Band { x, markers: vec![m] }),
        }
    }
    out
}

fn marker_colour(m: &MemoryLocation) -> Color32 {
    m.color.map_or(Color32::from_rgb(232, 200, 64), rgb)
}

/// Draw `track`'s marker lane in `lane` and handle its clicks. Each marker is a band to the next
/// marker in the lane, in its colour, with a start line and its name, and the whole band is that
/// marker's: a click recalls it (Alt deletes it) and a double-click edits it. Markers that share a
/// spot share a band, and a click there offers a menu to pick one. A double-click before the first
/// marker, or anywhere with Shift, adds a marker on this track at that time.
pub(super) fn marker_lane(app: &mut SoundApp, ui: &mut Ui, track: &Track, lane: Rect, tl: Rect) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let index = marker_index(app, ui);
    let markers: &[MemoryLocation] = index.get(&track.id).map_or(&[], Vec::as_slice);
    let visible = lane.intersect(ui.clip_rect());
    let painter = ui.painter().with_clip_rect(visible);
    let mut bg = t.marker_ruler;
    if s.edit.flag("view.marker.track_lane_color") {
        bg = bg.lerp_to_gamma(rgb(track.color), 0.3);
    }
    painter.rect_filled(lane, 0.0, bg);
    painter.hline(lane.x_range(), lane.min.y + 0.5, Stroke::new(1.0, t.border));
    let bands = bands(&s, tl, markers);
    for (i, b) in bands.iter().enumerate() {
        let x0 = b.x;
        let x1 = bands.get(i + 1).map_or(lane.max.x, |next| next.x);
        if x1 < lane.min.x || x0 > lane.max.x {
            continue;
        }
        let first = b.markers[0];
        let col = marker_colour(first);
        let band = Rect::from_min_max(pos2(x0.max(lane.min.x - 1.0), lane.min.y + 2.0), pos2(x1.min(lane.max.x + 1.0), lane.max.y - 1.0));
        painter.rect_filled(band, 0.0, col.gamma_multiply(0.35));
        // Start lines and names mark where markers begin without relying on colour.
        for m in &b.markers {
            painter.vline(x_of(&s, tl, m.start), band.y_range(), Stroke::new(2.0, marker_colour(m)));
        }
        // The name sits at the band's visible left edge, so a band scrolled in from the left still
        // says whose it is, and is cut short with an ellipsis where the band ends.
        let left = x0.max(lane.min.x) + 4.0;
        let right = x1.min(lane.max.x) - 2.0;
        if right - left > 6.0 {
            let name = if b.markers.len() > 1 { format!("{} +{}", first.name, b.markers.len() - 1) } else { first.name.clone() };
            let mut job = egui::text::LayoutJob::simple_singleline(name, regular(10.5), t.marker_text);
            job.wrap = egui::text::TextWrapping { max_width: right - left, max_rows: 1, break_anywhere: true, overflow_character: Some('…') };
            let galley = painter.layout_job(job);
            let y = lane.center().y + 0.5 - galley.size().y / 2.0;
            painter.with_clip_rect(band.intersect(visible)).galley(pos2(left, y), galley, t.marker_text);
        }
    }
    describe_marker_lane(ui, &s, track, markers, visible);
    let resp = ui.interact(lane, ui.scope_id().with(("track_marker_lane", track.id.0)), Sense::click());
    let band_at = |x: f32| bands.iter().rposition(|b| x >= b.x - GRAB_PX).map(|i| &bands[i]);
    let pick_id = ui.scope_id().with(("track_marker_pick", track.id.0));
    if let Some(p) = resp.hover_pos()
        && let Some(b) = band_at(p.x)
    {
        let lines: Vec<String> = b.markers.iter().map(|m| position_line(&s, m)).collect();
        resp.clone().on_hover_ui_at_pointer(|ui| {
            for line in &lines {
                ui.label(line);
            }
        });
    }
    if let Some(p) = resp.interact_pointer_pos() {
        let modifiers = ui.input(|i| i.modifiers);
        let hit = band_at(p.x);
        if resp.double_clicked() {
            match hit {
                Some(b) if !modifiers.shift && b.markers.len() > 1 => open_picker(ui, pick_id, b, lane),
                Some(b) if !modifiers.shift => app.dialogs.open_rename_marker(b.markers[0].id, &b.markers[0].name),
                _ => {
                    let _ = app.run("markers.add", json!({"at": sample_at(&s, tl, p.x).max(0), "track": track.id.0}));
                }
            }
        } else if resp.clicked()
            && let Some(b) = hit
        {
            if b.markers.len() > 1 {
                open_picker(ui, pick_id, b, lane);
            } else {
                let command = if modifiers.alt { "markers.delete" } else { "markers.recall" };
                let _ = app.run(command, json!({"number": b.markers[0].number}));
            }
        }
    }
    show_picker(app, ui, &s, pick_id);
}

fn position_line(s: &Session, m: &MemoryLocation) -> String {
    let at = s.format_position(m.start, s.edit.main_counter);
    crate::localized_format!("{name} at {at}.", name = m.name, at = at)
}

/// Offer the markers that share band `b` in a small menu under the band's start.
fn open_picker(ui: &Ui, id: egui::Id, b: &Band, lane: Rect) {
    let ids: Vec<MarkerId> = b.markers.iter().map(|m| m.id).collect();
    let at = pos2(b.x.max(lane.min.x), lane.max.y);
    ui.ctx().memory_mut(|m| m.data.insert_temp(id, (ids, at)));
    egui::Popup::open_id(ui.ctx(), id);
}

fn show_picker(app: &mut SoundApp, ui: &Ui, s: &Session, id: egui::Id) {
    if !egui::Popup::is_id_open(ui.ctx(), id) {
        return;
    }
    let Some((ids, at)) = ui.ctx().memory(|m| m.data.get_temp::<(Vec<MarkerId>, Pos2)>(id)) else { return };
    egui::Popup::new(id, ui.ctx().clone(), egui::PopupAnchor::Position(at), ui.layer_id())
        .kind(egui::PopupKind::Menu)
        .open_memory(None)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            egui::Grid::new(id.with("grid")).num_columns(4).show(ui, |ui| {
                for m in ids.iter().filter_map(|id| s.markers.iter().find(|m| m.id == *id)) {
                    ui.label(position_line(s, m));
                    if ui.button(crate::localization::text("Recall")).clicked() {
                        let _ = app.run("markers.recall", json!({"number": m.number}));
                        ui.close();
                    }
                    if ui.button(crate::localization::text("Edit")).clicked() {
                        app.dialogs.open_rename_marker(m.id, &m.name);
                        ui.close();
                    }
                    if ui.button(crate::localization::text("Delete")).clicked() {
                        let _ = app.run("markers.delete", json!({"number": m.number}));
                        ui.close();
                    }
                    ui.end_row();
                }
            });
        });
}

/// Expose the lane as one read-only graphic that lists its markers, without a pointer widget of its
/// own. The description is only built while an assistive technology is listening.
fn describe_marker_lane(ui: &Ui, s: &Session, track: &Track, markers: &[MemoryLocation], bounds: Rect) {
    if !ui.is_visible() || !bounds.is_positive() {
        return;
    }
    let id = ui.scope_id().with(("track_marker_lane_a11y", track.id.0));
    let ctx = ui.ctx();
    ctx.register_accesskit_parent(id, ui.unique_id());
    let _ = ctx.accesskit_node_builder(id, |node| {
        let description = if markers.is_empty() {
            crate::localization::text("No markers on this track.").to_owned()
        } else {
            markers.iter().map(|m| position_line(s, m)).collect::<Vec<_>>().join(" ")
        };
        node.set_role(egui::accesskit::Role::Image);
        node.set_label(crate::localized_format!("{name} markers", name = track.name));
        node.set_description(description);
        node.set_bounds(egui::accesskit::Rect::new(bounds.min.x as f64, bounds.min.y as f64, bounds.max.x as f64, bounds.max.y as f64));
    });
}
