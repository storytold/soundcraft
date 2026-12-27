use super::clips::fade_curve_points;
use super::drag::{crossfade_drag_span, ghost_landings};
use super::input::midi_clip_span;
use super::layout::{lane_rect, x_of};
use super::rulers::{is_ruler_point_marker, marker_colour, marker_lane, stripe};
use super::scroll::{FollowFrame, follow_update};
use super::{Color32, EditMode, Gesture, Rect, Samples, Session, Shape, SoundApp, Stroke, StrokeKind, Tokens, TrackId, Ui, json, pos2, rgb};
use soundcraft_model::MemoryLocation;

/// The playback cursor is red only while recording; plain playback draws it in its own neutral
/// grey, apart from the insertion colour of the edit cursor that stands beside it.
pub(crate) fn playhead_colour(t: &Tokens, recording: bool) -> Color32 {
    if recording { t.playhead } else { t.playback }
}

/// The plus in the top-left corner of a clip copy's drop outline, or of the part of it the
/// timeline `tl` shows, so it stays in view.
fn copy_badge(painter: &egui::Painter, t: &Tokens, outline: Rect, tl: Rect) {
    let side = 16.0_f32.min(outline.height() - 4.0).max(8.0);
    let left = outline.min.x.max(tl.min.x).min((outline.max.x - side - 3.0).max(outline.min.x));
    let badge = Rect::from_min_size(egui::pos2(left + 3.0, outline.min.y + 3.0), egui::vec2(side, side));
    painter.rect(badge, 3.0, t.accent_dark, Stroke::new(1.0, Color32::WHITE), StrokeKind::Inside);
    let (c, arm) = (badge.center(), side * 0.28);
    let stroke = Stroke::new(2.0, Color32::WHITE);
    painter.line_segment([c - egui::vec2(arm, 0.0), c + egui::vec2(arm, 0.0)], stroke);
    painter.line_segment([c - egui::vec2(0.0, arm), c + egui::vec2(0.0, arm)], stroke);
}

/// The marker lines of one frame, when View > Marker Displays > Ruler Lines is on: the ruler
/// markers in the horizontal view, with their x and colour, worked out once and drawn many times. They
/// are painted with the backgrounds: once over the window behind the tracks, where they show in
/// the gutters and below the last track, and once on each lane (alternate playlist lanes and
/// track marker lanes too) before its clips, so clips cover them and a waveform is never crossed
/// by one.
#[derive(Debug, Clone, Default)]
pub(crate) struct MarkerLines(Vec<(f32, Color32)>);

impl MarkerLines {
    pub(super) fn new(s: &Session, tl: Rect) -> Self {
        if !s.edit.flag("view.marker.ruler_lines") {
            return Self(Vec::new());
        }
        let colour = |c: Option<[u8; 3]>| c.map_or(Color32::from_rgba_unmultiplied(232, 200, 64, 70), |c| rgb(c).gamma_multiply(0.4));
        // A track's own markers show in its marker lane only, so only ruler markers draw a line.
        Self(
            s.markers
                .iter()
                .filter(|m| m.track.is_none())
                .map(|m| (x_of(s, tl, m.start), colour(m.color)))
                .filter(|(x, _)| *x > tl.min.x && *x < tl.max.x)
                .collect(),
        )
    }

    /// Draw the lines down `area`; nothing when `area` is outside the painter's clip, as for a row
    /// scrolled out of view.
    pub(super) fn draw(&self, painter: &egui::Painter, area: Rect) {
        if !painter.clip_rect().intersects(area) {
            return;
        }
        for &(x, colour) in &self.0 {
            painter.line_segment([pos2(x, area.min.y), pos2(x, area.max.y)], Stroke::new(1.0, colour));
        }
    }
}

/// Selection overlay, insertion point and playhead across rulers and tracks.
/// The insertion point stays drawn while playing, beside the moving playhead.
/// While playing, auto-scroll keeps the playhead in view for the follow
/// modes (`page`/`continuous`/`center`) — but any outside view move (a manual
/// pan, scrollbar, universe jump, or programmatic scroll) pauses it, so the
/// timeline can be inspected anywhere during playback. Scrolling back to the
/// playhead, stopping/starting, or re-selecting a scrolling mode resumes the
/// follow. `none` and `after_playback` never scroll during playback.
pub(super) fn overlay(app: &mut SoundApp, ui: &mut Ui, tl: Rect, area: Rect) {
    let t = Tokens::current();
    let mut scroll_to: Option<Samples> = None;
    let s = app.engine.session();
    let painter = ui.painter().with_clip_rect(area);
    marker_notches(&painter.with_clip_rect(tl), s, tl, &app.edit_layout.rows);
    let sel = s.edit.selection;
    // The insertion point blinks while playing too, standing still at its place
    // while the playhead (its own colour) moves on, like the incumbent.
    if sel.is_empty() {
        let x = x_of(s, tl, sel.start);
        let now = ui.input(|i| i.time);
        let (id, key) = (ui.scope_id().with("insertion_blink"), (sel.start, s.edit.selected_tracks.clone()));
        let since = ui.ctx().data_mut(|d| {
            let (last, since) = d.get_temp_mut_or_insert_with(id, || (key.clone(), now));
            if *last != key {
                *last = key;
                *since = now;
            }
            *since
        });
        let phase = (now - since) * 2.0;
        if (phase as i64) % 2 == 0 {
            for (id, r) in &app.edit_layout.rows {
                if s.edit.selected_tracks.contains(&TrackId(*id)) {
                    painter.line_segment([pos2(x, r[1].max(tl.min.y)), pos2(x, r[3])], Stroke::new(1.0, t.insertion));
                }
            }
        }
        ui.ctx().request_repaint_after_secs(((1.0 - phase.fract()) / 2.0) as f32);
    }
    if app.is_playing() {
        let x = x_of(s, tl, app.position());
        painter.line_segment([pos2(x, area.min.y), pos2(x, area.max.y)], Stroke::new(1.5, playhead_colour(&t, app.engine.transport.recording)));
        // Session reads first (owned copies), then the layout mutation: the
        // two borrow disjoint fields.
        let pos = app.position();
        let cur = s.edit.zoom.scroll;
        let mode_follow = matches!(s.edit.scrolling.as_str(), "page" | "continuous" | "center");
        let visible = x >= tl.min.x && x <= tl.max.x;
        let layout = &mut app.edit_layout;
        let (hold, follow_to) = follow_update(FollowFrame {
            playing: true,
            mode_follow,
            playhead_visible: visible,
            cur,
            last_scroll: layout.last_scroll,
            last_follow_to: layout.last_follow_to,
            hold: layout.follow_hold,
            pos,
        });
        // Not under a held button: what it drags would land a page further on.
        let follow_to = follow_to.filter(|_| layout.press_view.is_none());
        layout.follow_hold = hold;
        layout.last_scroll = cur;
        layout.last_follow_to = follow_to;
        scroll_to = follow_to;
    }
    // Outline of where a clip move lands (the lanes draw the clips themselves there). A copy
    // also marks each outline with a plus and shows the copy pointer, so it doesn't rest on colour.
    if let Some(Gesture::MoveClips(drag)) = &app.gesture {
        for (_, d, there) in ghost_landings(drag) {
            if let Some((_, r)) = app.edit_layout.rows.iter().find(|(i, _)| *i == d.0) {
                let x0 = x_of(s, tl, there.start);
                let x1 = x_of(s, tl, there.end);
                let outline = Rect::from_min_max(pos2(x0, r[1] + 1.0), pos2(x1, r[3] - 1.0));
                painter.rect_stroke(outline, 2.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
                if drag.copy {
                    copy_badge(&painter, &t, outline, tl);
                }
            }
        }
        if drag.plan.dest.is_none() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        } else if drag.copy {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
        }
    }
    if let Some(Gesture::MidiClip { track, from, to }) = &app.gesture
        && let Some(r) = midi_clip_span(s, *track, *from, *to)
        && let Some((_, row)) = app.edit_layout.rows.iter().find(|(i, _)| *i == track.0)
    {
        let ghost = Rect::from_min_max(pos2(x_of(s, tl, r.start), row[1] + 1.0), pos2(x_of(s, tl, r.end), row[3] - 1.0));
        painter.rect_stroke(ghost, 2.0, Stroke::new(2.0, Color32::WHITE), StrokeKind::Inside);
    }
    // The trimmed clip shows where the edge will land. Spot mode's dialog opens on the dragged
    // position itself (kept at least a sample from the other edge, as `Spot::trim` does), which
    // the file or a neighbour may stop short of, so mark that too.
    if s.edit.edit_mode == EditMode::Spot
        && let Some(gesture @ (Gesture::TrimStart { to, clip, .. } | Gesture::TrimEnd { to, clip, .. })) = &app.gesture
        && let Some((tid, c)) = s.find_clip(*clip)
        && let Some((_, r)) = app.edit_layout.rows.iter().find(|(i, _)| *i == tid.0)
    {
        let to =
            if matches!(gesture, Gesture::TrimStart { .. }) { (*to).min(c.end().saturating_sub(1)) } else { (*to).max(c.start.saturating_add(1)) };
        let x = x_of(s, tl, to);
        painter.line_segment([pos2(x, r[1]), pos2(x, r[3])], Stroke::new(2.0, Color32::WHITE));
    }
    if let Some(Gesture::Crossfade { track, clips, to }) = &app.gesture
        && let Some((_, row)) = app.edit_layout.rows.iter().find(|(i, _)| *i == track.0)
        && let Some(lane) = s.track(*track).map(|t| lane_rect(s, t, super::rect(*row), tl))
    {
        // A track partly scrolled out at the top begins above the timeline, where the rulers are.
        let painter = painter.with_clip_rect(tl);
        if let Some(r) = crossfade_drag_span(s, *track, *clips, *to) {
            let zone = Rect::from_min_max(pos2(x_of(s, tl, r.start), lane.min.y + 1.0), pos2(x_of(s, tl, r.end), lane.max.y - 1.0));
            painter.rect(zone, 0.0, Color32::from_black_alpha(110), Stroke::new(1.0, Color32::WHITE), StrokeKind::Inside);
            let fade = soundcraft_model::Fade { len: r.end - r.start, shape: soundcraft_model::FadeShape::EqualPower, curvature: 0.0 };
            for fade_in in [true, false] {
                let points = fade_curve_points(fade, fade_in, zone.min.x, zone.max.x, zone, ui.ctx().pixels_per_point());
                painter.add(Shape::line(points, Stroke::new(1.5, Color32::WHITE)));
            }
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
        } else {
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        }
    }
    if let Some(at) = scroll_to {
        let _ = app.engine.execute("view.scroll", &json!({"to": at}));
    }
    if matches!(app.gesture, Some(Gesture::Fade { .. })) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
    } else if matches!(app.gesture, Some(Gesture::FadeCurve { .. })) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
}

/// Each point marker on a shown marker ruler leaves a small notch in its colour in the gap
/// between every two track rows, so where it falls shows on every track without the full-height
/// marker lines. Rows are the shown tracks only: hidden ones and those in closed folders have none.
fn marker_notches(painter: &egui::Painter, s: &Session, tl: Rect, rows: &[(u64, [f32; 4])]) {
    const HALF_W: f32 = 4.0;
    const HALF_H: f32 = 3.0;
    // Each gap with how far a notch may reach into the rows beside it: never past a quarter of
    // the shorter one, so a notch stays a notch on the smallest tracks.
    let gaps: Vec<(f32, f32)> = rows
        .windows(2)
        .map(|w| ((w[0].1[3] + w[1].1[1]) / 2.0, HALF_H.min((w[0].1[3] - w[0].1[1]).min(w[1].1[3] - w[1].1[1]) / 4.0)))
        .filter(|(y, _)| (tl.min.y..=tl.max.y).contains(y))
        .collect();
    if gaps.is_empty() {
        return;
    }
    let lanes: Vec<u8> = s.edit.rulers.iter().filter_map(|id| marker_lane(id)).collect();
    // The shown point markers in pin order (by start, then ruler, then number), so markers at one
    // sample, on one ruler or several, split their notch into stripes as they split their pin.
    let mut points: Vec<(usize, &MemoryLocation)> =
        s.markers.iter().filter_map(|m| lanes.iter().position(|&lane| is_ruler_point_marker(m, lane)).map(|l| (l, m))).collect();
    points.sort_by_key(|(l, m)| (m.start, *l, m.number));
    for group in points.chunk_by(|a, b| a.1.start == b.1.start) {
        let x = x_of(s, tl, group[0].1.start);
        if x < tl.min.x - HALF_W || x > tl.max.x + HALF_W {
            continue;
        }
        let n = group.len();
        for &(y, half_h) in &gaps {
            let diamond = vec![pos2(x, y - half_h), pos2(x + HALF_W, y), pos2(x, y + half_h), pos2(x - HALF_W, y)];
            if n == 1 {
                painter.add(Shape::convex_polygon(diamond, marker_colour(group[0].1), Stroke::NONE));
                continue;
            }
            for (k, (_, m)) in group.iter().enumerate() {
                let (y0, y1) = stripe(y - half_h, y + half_h, k, n);
                let band = painter.with_clip_rect(Rect::from_min_max(pos2(x - HALF_W, y0), pos2(x + HALF_W, y1)));
                band.add(Shape::convex_polygon(diamond.clone(), marker_colour(m), Stroke::NONE));
            }
        }
    }
}
