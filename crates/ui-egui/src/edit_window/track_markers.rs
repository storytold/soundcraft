//! Track markers: memory locations that belong to one track, drawn in a thin lane under that
//! track's main playlist while View > Marker Displays > Track Lane is on.
use super::layout::{sample_at, x_of};
use super::{Align2, Color32, Rect, Sense, Session, SoundApp, Stroke, Tokens, Track, TrackKind, Ui, json, pos2, regular, rgb};
use soundcraft_model::MemoryLocation;

/// Height of a track's marker lane.
pub const MARKER_LANE_H: f32 = 18.0;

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

/// `track`'s own markers, in time order.
fn track_markers<'a>(s: &'a Session, track: &Track) -> Vec<&'a MemoryLocation> {
    let mut ms: Vec<_> = s.markers.iter().filter(|m| m.track == Some(track.id)).collect();
    ms.sort_by_key(|m| (m.start, m.number));
    ms
}

fn marker_colour(m: &MemoryLocation) -> Color32 {
    m.color.map_or(Color32::from_rgb(232, 200, 64), rgb)
}

/// Draw `track`'s marker lane in `lane` and handle its clicks: each marker is a band to the next
/// marker in the lane, in its colour, with a start line and its name. A click on a marker recalls
/// it (Alt deletes it), a double-click edits it, and a double-click elsewhere adds a marker on this
/// track at that time.
pub(super) fn marker_lane(app: &mut SoundApp, ui: &mut Ui, track: &Track, lane: Rect, tl: Rect) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
    let mut bg = t.marker_ruler;
    if s.edit.flag("view.marker.track_lane_color") {
        bg = bg.lerp_to_gamma(rgb(track.color), 0.3);
    }
    painter.rect_filled(lane, 0.0, bg);
    painter.hline(lane.x_range(), lane.min.y + 0.5, Stroke::new(1.0, t.border));
    let markers = track_markers(&s, track);
    let mut hits: Vec<(Rect, &MemoryLocation)> = Vec::with_capacity(markers.len());
    for (i, m) in markers.iter().enumerate() {
        let x0 = x_of(&s, tl, m.start);
        let x1 = markers.get(i + 1).map_or(lane.max.x, |next| x_of(&s, tl, next.start));
        if x1 < lane.min.x || x0 > lane.max.x {
            continue;
        }
        let col = marker_colour(m);
        let band = Rect::from_min_max(pos2(x0.max(lane.min.x - 1.0), lane.min.y + 2.0), pos2(x1.min(lane.max.x + 1.0), lane.max.y - 1.0));
        painter.rect_filled(band, 0.0, col.gamma_multiply(0.35));
        // The start line and the name mark where a marker begins without relying on its colour.
        painter.vline(x0, band.y_range(), Stroke::new(2.0, col));
        let name = painter.text(pos2(x0 + 4.0, lane.center().y + 0.5), Align2::LEFT_CENTER, &m.name, regular(10.5), t.marker_text);
        hits.push((Rect::from_min_max(pos2(x0 - 6.0, lane.min.y), pos2(name.max.x.max(x0 + 6.0), lane.max.y)), m));
    }
    describe_marker_lane(ui, &s, track, &markers, painter.clip_rect());
    let resp = ui.interact(lane, ui.scope_id().with(("track_marker_lane", track.id.0)), Sense::click());
    let Some(p) = resp.interact_pointer_pos() else { return };
    // The rightmost hit wins, so a later marker's label is reachable over an earlier band.
    let hit = hits.iter().rev().find(|(r, _)| r.contains(p)).map(|(_, m)| *m);
    if resp.double_clicked() {
        match hit {
            Some(m) => app.dialogs.open_rename_marker(m.id, &m.name),
            None => {
                let _ = app.run("markers.add", json!({"at": sample_at(&s, tl, p.x).max(0), "track": track.id.0}));
            }
        }
    } else if resp.clicked()
        && let Some(m) = hit
    {
        let command = if ui.input(|i| i.modifiers.alt) { "markers.delete" } else { "markers.recall" };
        let _ = app.run(command, json!({"number": m.number}));
    }
}

/// Expose the lane as one read-only graphic that lists its markers, without a pointer widget of its own.
fn describe_marker_lane(ui: &Ui, s: &Session, track: &Track, markers: &[&MemoryLocation], bounds: Rect) {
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
            markers
                .iter()
                .map(|m| {
                    let at = s.format_position(m.start, s.edit.main_counter);
                    crate::localized_format!("{name} at {at}.", name = m.name, at = at)
                })
                .collect::<Vec<_>>()
                .join(" ")
        };
        node.set_role(egui::accesskit::Role::Image);
        node.set_label(crate::localized_format!("{name} markers", name = track.name));
        node.set_description(description);
        node.set_bounds(egui::accesskit::Rect::new(bounds.min.x as f64, bounds.min.y as f64, bounds.max.x as f64, bounds.max.y as f64));
    });
}
