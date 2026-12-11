use super::automation::draw_automation;
use super::clips::{ClipLane, GridLines, clip_cuts, draw_clip, draw_live_take, draw_strip_silence, trim_lane_preview};
use super::header::{header_column, track_header};
use super::input::lane_interaction;
use super::layout::{Column, LANE_H, STRIP_W, lane_rect, sample_at, x_of};
use super::{
    Align2, AutoParam, Clip, ClipContent, Pos2, Range, Rect, Samples, Sense, Session, SoundApp, Stroke, Tokens, Track, TrackHeight, TrackId,
    TrackKind, Ui, json, ops, pos2, regular, rgb, vec2,
};

pub(super) fn in_edit_window(s: &Session, t: &Track) -> bool {
    ops::shown(s, t)
}

/// Pro Tools' rule for track height: Alt reaches every shown track, Alt+Shift the selected ones too.
pub(crate) fn height_targets(s: &Session, m: egui::Modifiers, own: &[TrackId]) -> Vec<u64> {
    let extra = |t: &Track| if m.shift { s.edit.selected_tracks.contains(&t.id) } else { in_edit_window(s, t) };
    s.tracks.iter().filter(|t| own.contains(&t.id) || (m.alt && extra(t))).map(|t| t.id.0).collect()
}

/// How many folders this track sits in, for the name's indent (at most 6 shown).
pub(super) fn folder_depth(s: &Session, track: &Track) -> usize {
    let mut current = track.folder;
    let mut depth = 0;
    while let Some(folder) = current.and_then(|folder| s.track(folder))
        && depth < 6
    {
        depth += 1;
        current = folder.folder;
    }
    depth
}

/// Width of the band each enclosing folder adds left of a nested track's colour strip.
const NEST_BAND_W: f32 = 3.0;

/// Folder levels that shift the colour strip; deeper tracks keep that shift, so the strip's
/// buttons stay clear of the record key, and their names keep indenting.
const NEST_BANDS: usize = 3;

/// The colours of the outermost folders a track sits in, outermost first, at most [`NEST_BANDS`]:
/// one band each, left of the track's colour strip. Each band lines up with that folder's own
/// strip, so a folder's colour runs down beside everything inside it.
pub(super) fn nest_bands(s: &Session, track: &Track) -> Vec<[u8; 3]> {
    let mut colors = Vec::new();
    let mut current = track.folder;
    // Bounded by the track count, so a folder chain that loops cannot hang the frame.
    while let Some(folder) = current.and_then(|folder| s.track(folder))
        && colors.len() < s.tracks.len()
    {
        colors.push(folder.color);
        current = folder.folder;
    }
    colors.reverse();
    colors.truncate(NEST_BANDS);
    colors
}

/// Where a track header's colour strip sits: shifted right past its folder bands.
pub(super) fn strip_rect(s: &Session, track: &Track, head: Rect) -> Rect {
    let bands = nest_bands(s, track).len() as f32;
    Rect::from_min_size(pos2(head.min.x + bands * NEST_BAND_W, head.min.y), vec2(STRIP_W, head.height()))
}

/// Paint a track header's folder bands and colour strip.
fn paint_strip(ui: &Ui, s: &Session, track: &Track, head: Rect) {
    let t = Tokens::current();
    for (i, color) in nest_bands(s, track).into_iter().enumerate() {
        let band = Rect::from_min_size(pos2(head.min.x + i as f32 * NEST_BAND_W, head.min.y), vec2(NEST_BAND_W, head.height()));
        ui.painter().rect_filled(band, 0.0, rgb(color));
        // An edge keeps neighbouring bands apart, and a band beside a strip of the same colour.
        ui.painter().vline(band.max.x - 0.5, head.y_range(), Stroke::new(1.0, t.border));
    }
    ui.painter().rect_filled(strip_rect(s, track, head), 0.0, rgb(track.color));
}

/// Pro Tools' track-name click: Shift adds the tracks up to the nearest selected one, Cmd/Ctrl adds or removes one.
pub(crate) fn click_track(app: &mut SoundApp, id: TrackId, mods: egui::Modifiers, shown: impl Fn(&Session, &Track) -> bool) {
    let s = app.engine.session();
    let order: Vec<TrackId> = s.tracks.iter().filter(|t| shown(s, t)).map(|t| t.id).collect();
    let row = |t: &TrackId| order.iter().position(|o| o == t);
    let mut tracks = s.edit.selected_tracks.clone();
    if mods.command {
        if tracks.contains(&id) {
            tracks.retain(|t| *t != id);
        } else {
            tracks.push(id);
        }
    } else if mods.shift
        && let Some(a) = row(&id)
        && let Some(b) = tracks.iter().filter_map(row).min_by_key(|b| b.abs_diff(a))
    {
        let span = order.get(a.min(b)..=a.max(b)).unwrap_or_default();
        tracks.extend(span.iter().filter(|t| !tracks.contains(t)).copied().collect::<Vec<_>>());
    } else {
        tracks = vec![id];
    }
    let ids: Vec<u64> = tracks.iter().map(|t| t.0).collect();
    let _ = app.run("edit.select", json!({"tracks": ids}));
}

// ---- track rows ------------------------------------------------------------------------------

type FolderSpans = std::collections::HashMap<TrackId, Vec<Range>>;

/// Only the outermost collapsed ancestor can show a clip's span. Walk each track's parent
/// chain once, regardless of order or disclosure inside that folder.
fn folder_spans(s: &Session) -> FolderSpans {
    let folders: std::collections::HashMap<_, _> = s.tracks.iter().filter(|t| t.is_folder()).map(|t| (t.id, t)).collect();
    let mut spans = FolderSpans::new();
    for track in s.tracks.iter().filter(|t| t.folder.is_some() && !t.clips().is_empty()) {
        let mut parent = track.folder;
        let mut collapsed = None;
        // Bound malformed parent chains just as the session's visibility check does.
        for _ in 0..64 {
            let Some(folder) = parent.and_then(|id| folders.get(&id)) else {
                parent = None;
                break;
            };
            if !folder.folder_open {
                collapsed = Some(folder.id);
            }
            parent = folder.folder;
        }
        if parent.is_none()
            && let Some(folder) = collapsed
        {
            spans.entry(folder).or_default().extend(track.clips().iter().map(|c| c.range()).filter(|r| !r.is_empty()));
        }
    }
    for ranges in spans.values_mut() {
        ranges.sort_unstable_by_key(|r| r.start);
        ranges.dedup_by(|next, prev| {
            if next.start < prev.end {
                prev.end = prev.end.max(next.end);
                true
            } else {
                false
            }
        });
    }
    spans
}

fn cached_folder_spans(app: &SoundApp, ctx: &egui::Context, s: &Session) -> std::sync::Arc<FolderSpans> {
    use std::sync::Arc;

    let key = egui::Id::unique("folder_clip_spans");
    let revision = app.engine.revision;
    let cached = ctx.data(|d| d.get_temp::<(u64, Arc<FolderSpans>)>(key));
    if let Some((_, spans)) = cached.filter(|(at, _)| *at == revision) {
        spans
    } else {
        let spans = Arc::new(folder_spans(s));
        ctx.data_mut(|d| d.insert_temp(key, (revision, Arc::clone(&spans))));
        spans
    }
}

fn visible_folder_spans(ranges: &[Range], view: Range) -> &[Range] {
    let first = ranges.partition_point(|r| r.end <= view.start);
    let remaining = &ranges[first..];
    &remaining[..remaining.partition_point(|r| r.start < view.end)]
}

fn draw_folder_preview(painter: &egui::Painter, s: &Session, spans: &[Range], tl: Rect, lane: Rect) {
    let band = lane.shrink2(vec2(0.0, lane.height() * 0.3));
    let color = Tokens::current().accent;
    for span in spans {
        let x0 = x_of(s, tl, span.start).max(lane.min.x);
        let x1 = x_of(s, tl, span.end).max(x0 + 1.0).min(lane.max.x);
        if x0 < x1 {
            painter.rect_filled(Rect::from_min_max(pos2(x0, band.min.y), pos2(x1, band.max.y)), 1.0, color);
        }
    }
}

/// Expose one read-only graphic per folder lane without registering a pointer widget.
fn describe_folder_preview(ui: &Ui, s: &Session, track: &Track, ranges: &[Range], tl: Rect, bounds: Rect) {
    if !ui.is_visible() || !bounds.is_positive() {
        return;
    }
    let id = ui.scope_id().with(("folder_clip_preview", track.id.0));
    let ctx = ui.ctx();
    ctx.register_accesskit_parent(id, ui.unique_id());
    let _ = ctx.accesskit_node_builder(id, |node| {
        let view = Range::new(sample_at(s, tl, bounds.left()), sample_at(s, tl, bounds.right()));
        let visible = visible_folder_spans(ranges, view);
        let description = if track.folder_open {
            crate::localization::text("Expanded folder. Clips are shown on their tracks.").to_owned()
        } else if ranges.is_empty() {
            crate::localization::text("Collapsed folder. No clips on the active playlists.").to_owned()
        } else if visible.is_empty() {
            crate::localization::text("Collapsed folder. No clips in view.").to_owned()
        } else {
            let times = visible
                .iter()
                .map(|span| {
                    let start = s.format_position(span.start.max(view.start), s.edit.main_counter);
                    let end = s.format_position(span.end.min(view.end), s.edit.main_counter);
                    crate::localized_format!("From {start} to {end}.", start = start, end = end)
                })
                .collect::<Vec<_>>()
                .join(" ");
            crate::localized_format!("Collapsed folder. Clips play at these times. {times}", times = times)
        };
        node.set_role(egui::accesskit::Role::Image);
        node.set_label(crate::localized_format!("{name} clip preview", name = track.name));
        node.set_description(description);
        node.set_bounds(egui::accesskit::Rect::new(bounds.min.x as f64, bounds.min.y as f64, bounds.max.x as f64, bounds.max.y as f64));
    });
}

/// Draw one track: its header, optional columns and lane, with grid positions shared by all lanes
/// in the current frame. The header is the same width for every track (the widest meter shown):
/// what the row leaves of the header column `tl` starts after, once the columns take theirs.
pub(super) fn track_row(app: &mut SoundApp, ui: &mut Ui, id: TrackId, row: Rect, tl: Rect, cols: &[Column], grid: &GridLines) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let Some(track) = s.track(id) else { return };
    let selected = s.edit.selected_tracks.contains(&id);
    let head_w = tl.min.x - row.min.x - cols.iter().map(|c| c.3).sum::<f32>();
    let head = Rect::from_min_max(row.min, pos2(row.min.x + head_w, row.max.y));
    let (head_bg, lane_bg) = crate::theme::track_backgrounds(track.color, selected, app.ui.track_tint);
    let mut x = head.max.x;
    for &(col, _, _, w) in cols {
        header_column(app, ui, track, col, Rect::from_min_size(pos2(x, row.min.y), vec2(w, row.height())), head_bg);
        x += w;
    }
    let main_h = track.height.points();
    let lane = lane_rect(track, row, tl);
    ui.painter().rect_filled(head, 0.0, head_bg);
    paint_strip(ui, &s, track, head);
    ui.painter().line_segment([pos2(head.min.x, row.max.y + 0.5), pos2(tl.max.x, row.max.y + 0.5)], Stroke::new(1.0, t.border));
    ui.painter().hline(strip_rect(&s, track, head).max.x..=head.max.x, head.min.y + 0.5, Stroke::new(1.0, t.edge_light));
    track_header(app, ui, track, head, selected, head_bg);
    // Lane.
    ui.painter().vline(tl.min.x - 0.5, row.y_range(), Stroke::new(1.0, t.border));
    let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
    painter.rect_filled(lane, 0.0, lane_bg);
    let s = app.engine.session_arc();
    // Shown grid lines go over the clips; otherwise the bar lines stay behind them.
    if !s.edit.grid_lines {
        grid.draw(&painter, lane);
    }
    let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
    if track.is_folder() {
        let spans = (!track.folder_open).then(|| cached_folder_spans(app, ui.ctx(), &s));
        let ranges = spans.as_ref().and_then(|spans| spans.get(&id)).map_or(&[][..], Vec::as_slice);
        draw_folder_preview(&painter, &s, visible_folder_spans(ranges, view), tl, lane);
        describe_folder_preview(ui, &s, track, ranges, tl, painter.clip_rect());
    }
    let auto_view = AutoParam::parse(&track.view)
        .or_else(|| matches!(track.kind, TrackKind::Master | TrackKind::Aux | TrackKind::Vca).then_some(AutoParam::Volume));
    // A trim drag draws the lane as the release would leave it: the trimmed clip's preview in
    // place, and in Shuffle an extended clip over the neighbours the release will push along.
    let preview = trim_lane_preview(app, &s, track);
    let mut clips: Vec<&Clip> = track.clips().iter().collect();
    let mut on_top = None;
    if let Some((p, top)) = &preview {
        if let Some(slot) = clips.iter_mut().find(|c| c.id == p.id) {
            *slot = p;
        }
        // As the playlist sorts on release, so clips that come to share a start keep their order.
        clips.sort_by_key(|c| (c.start, c.id.0));
        on_top = top.then_some(p.id);
    }
    let sorted = clips.is_sorted_by_key(|c| c.start);
    let cut_of = clip_cuts(&clips);
    // Stacking order: the lane's order, with a promoted clip moved to the end.
    let mut drawn: Vec<&Clip> = clips.iter().copied().filter(|c| c.range().overlaps(&view)).collect();
    if let Some(top) = on_top
        && let Some(i) = drawn.iter().position(|c| c.id == top)
    {
        let c = drawn.remove(i);
        drawn.push(c);
    }
    if let Some(point) = ui.ctx().pointer_hover_pos().filter(|point| cursor_is_in_lane(*point, lane, tl)) {
        let at = sample_at(&s, tl, point.x).max(0);
        let cursor_lane = CursorLane {
            clip: drawn.iter().rev().copied().find(|clip| clip.range().contains(at)),
            rect: lane,
            pixels_per_point: ui.ctx().pixels_per_point(),
        };
        app.cursor_readout = Some((at, cursor_value(&s, track, auto_view.as_ref(), at, point.y, cursor_lane)));
    }
    let lane_clips = ClipLane { app, painter: &painter, s: &s, track, clips: &clips, on_top, sorted, tl, lane };
    for clip in &drawn {
        draw_clip(&lane_clips, clip, cut_of(clip), auto_view.is_some());
    }
    draw_live_take(app, &painter, &s, track, tl, lane);
    crate::video_track::draw_lane(app, &painter, &s, &drawn, tl, lane);
    if s.edit.grid_lines {
        grid.draw(&painter, lane);
    }
    if let Some(p) = &auto_view {
        draw_automation(&painter, &s, track, p, tl, lane);
    }
    // Selection highlight on this track.
    let sel = s.edit.selection;
    if selected && !sel.is_empty() {
        let x0 = x_of(&s, tl, sel.start).max(lane.min.x);
        let x1 = x_of(&s, tl, sel.end).min(lane.max.x);
        if x1 > x0 {
            painter.rect_filled(Rect::from_min_max(pos2(x0, lane.min.y), pos2(x1, lane.max.y)), 0.0, t.selection);
        }
    }
    let strip = crate::dialogs::strip_silence_rectangles(app, ui.ctx());
    if let Some((_, ranges)) = strip.iter().find(|(t, _)| *t == id) {
        draw_strip_silence(&painter, &s, tl, lane, ranges);
    }
    lane_interaction(app, ui, track, lane, tl);
    if track.view == "playlists" {
        playlist_lanes(app, ui, track, row, main_h, tl);
    }
}

/// True when a pointer is both over the lane and inside the timeline viewport.
fn cursor_is_in_lane(point: Pos2, lane: Rect, timeline: Rect) -> bool {
    lane.contains(point) && timeline.contains(point)
}

/// The visible clip and geometry beneath the cursor, including a provisional trim.
struct CursorLane<'a> {
    clip: Option<&'a Clip>,
    rect: Rect,
    pixels_per_point: f32,
}

/// Formats the value beneath the edit cursor for the current track lane.
fn cursor_value(s: &Session, track: &Track, automation: Option<&AutoParam>, at: Samples, pointer_y: f32, lane: CursorLane<'_>) -> String {
    let CursorLane { clip, rect: lane_rect, pixels_per_point } = lane;
    if let Some(param) = automation {
        let default = automation_base(track, param);
        let value = track.lane(param).map_or(default, |lane| lane.value_at(at, default));
        return match param {
            AutoParam::Volume | AutoParam::SendLevel(_) => format!("{value:.1} dB"),
            AutoParam::Mute | AutoParam::SendMute(_) => {
                if value >= 0.5 {
                    "muted".into()
                } else {
                    "open".into()
                }
            }
            _ => format!("{value:.3}"),
        };
    }
    if track.kind == TrackKind::Audio {
        let Some(clip) = clip else { return "—".into() };
        let ClipContent::Audio { source, offset } = clip.content else { return "—".into() };
        let Some(audio) = s.pool.get(source) else { return "—".into() };
        let body_top = lane_rect.min.y + 1.0;
        let body_bottom = lane_rect.max.y - 1.0;
        let channels = track.channels().min(crate::waveform::lanes(audio));
        let source_at = offset as f64 + at.saturating_sub(clip.start) as f64 / clip.stretch;
        if channels == 0
            || !clip.stretch.is_finite()
            || clip.stretch <= 0.0
            || track.view == "blocks"
            || pointer_y < body_top
            || pointer_y > body_bottom
            || !source_at.is_finite()
            || source_at < 0.0
            || source_at >= soundcraft_mix::source_frames(audio) as f64
        {
            return "—".into();
        }
        let rectified = s.edit.flag("waveform.rectified")
            && (soundcraft_mix::streamed(audio).is_some() || s.edit.zoom.samples_per_px / f64::from(pixels_per_point.max(f32::EPSILON)) > 1.0);
        let amplitude = cursor_audio_amplitude(pointer_y, body_top, body_bottom, channels, s.edit.zoom.waveform_zoom, rectified, pixels_per_point);
        return match s.bit_depth {
            soundcraft_model::BitDepthSetting::Int16 => format!("{:.0}", amplitude * f32::from(i16::MAX)),
            soundcraft_model::BitDepthSetting::Int24 => format!("{:.0}", amplitude * 8_388_607.0),
            soundcraft_model::BitDepthSetting::Float32 => format!("{amplitude:.6}"),
        };
    }
    let Some(clip) = clip else { return "—".into() };
    match &clip.content {
        ClipContent::Audio { .. } => "—".into(),
        ClipContent::Midi { sequence } => {
            let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
            let tick = s.tempo.samples_to_ticks(at, s.sample_rate).saturating_sub(base);
            let body = Rect::from_min_max(pos2(lane_rect.min.x, lane_rect.min.y + 1.0), pos2(lane_rect.max.x, lane_rect.max.y - 1.0));
            let (lo, hi) = sequence.notes.iter().fold((127u8, 0u8), |(lo, hi), note| (lo.min(note.pitch), hi.max(note.pitch)));
            let (lo, hi) = if lo > hi { (48, 72) } else { (lo.saturating_sub(2), hi.saturating_add(2)) };
            let span = f32::from(hi.saturating_sub(lo).max(1));
            sequence
                .notes
                .iter()
                .rev()
                .find(|note| {
                    let y = body.max.y - 3.0 - (f32::from(note.pitch.saturating_sub(lo)) / span) * (body.height() - 6.0);
                    let height = ((body.height() - 6.0) / span).clamp(1.5, 6.0);
                    note.start <= tick && note.start.saturating_add(note.length) > tick && (pointer_y - y).abs() <= height * 0.5
                })
                .map_or_else(|| "—".into(), |note| midi_note_name(note.pitch))
        }
        ClipContent::Video { .. } => "picture".into(),
    }
}

/// Maps a vertical pointer position to the audio amplitude shown by the waveform.
fn cursor_audio_amplitude(
    pointer_y: f32,
    body_top: f32,
    body_bottom: f32,
    channels: usize,
    waveform_zoom: f32,
    rectified: bool,
    pixels_per_point: f32,
) -> f32 {
    let channels = channels.max(1);
    let channel_height = (body_bottom - body_top).max(1.0) / channels as f32;
    let channel = ((pointer_y - body_top) / channel_height).floor().clamp(0.0, channels.saturating_sub(1) as f32);
    let center = body_top + (channel + 0.5) * channel_height;
    let pixels = pixels_per_point.max(f32::EPSILON);
    let weight = pixels.round().max(1.0) / pixels;
    let center = ((center - weight * 0.5) * pixels).round() / pixels + weight * 0.5;
    let half = channel_height * 0.46;
    let value = if rectified { (center + half - pointer_y) / (2.0 * half) } else { (center - pointer_y) / half };
    (value / waveform_zoom.max(f32::EPSILON)).clamp(if rectified { 0.0 } else { -1.0 }, 1.0)
}

/// Returns the static mixer value used when an automation lane has no point.
fn automation_base(track: &Track, param: &AutoParam) -> f32 {
    match param {
        AutoParam::Volume => track.mixer.volume_db,
        AutoParam::Pan(index) => track.mixer.pan.get(usize::from(*index)).copied().unwrap_or(0.0),
        AutoParam::Mute => {
            if track.mixer.mute {
                1.0
            } else {
                0.0
            }
        }
        AutoParam::SendLevel(index) => track.mixer.sends.get(usize::from(*index)).and_then(Option::as_ref).map_or(-144.0, |send| send.level_db),
        AutoParam::SendPan(index) => track.mixer.sends.get(usize::from(*index)).and_then(Option::as_ref).map_or(0.0, |send| send.pan),
        AutoParam::SendMute(index) => {
            track.mixer.sends.get(usize::from(*index)).and_then(Option::as_ref).map_or(0.0, |send| if send.mute { 1.0 } else { 0.0 })
        }
        AutoParam::Plugin { slot, param } => track
            .mixer
            .inserts
            .get(usize::from(*slot))
            .and_then(Option::as_ref)
            .and_then(|insert| {
                insert
                    .params
                    .get(param)
                    .copied()
                    .or_else(|| soundcraft_dsp::plugin_info(&insert.plugin).and_then(|info| info.param(param)).map(|info| info.default))
            })
            .unwrap_or(0.0),
    }
}

/// Formats a MIDI pitch as a note name and octave.
fn midi_note_name(pitch: u8) -> String {
    const NAMES: [&str; 12] = ["C", "C♯", "D", "D♯", "E", "F", "F♯", "G", "G♯", "A", "A♯", "B"];
    let name = NAMES.get(usize::from(pitch % 12)).copied().unwrap_or("C");
    format!("{name}{} ({pitch})", i16::from(pitch) / 12 - 1)
}

/// Alternate playlists as lanes under the main one; clicking a clip promotes it (comping).
fn playlist_lanes(app: &mut SoundApp, ui: &mut Ui, track: &Track, row: Rect, main_h: f32, tl: Rect) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let mut y = row.min.y + main_h;
    for (i, pl) in track.playlists.iter().enumerate() {
        if i == track.active_playlist {
            continue;
        }
        let lane = Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + LANE_H));
        let head = Rect::from_min_max(pos2(row.min.x + 12.0, y), pos2(tl.min.x, y + LANE_H));
        ui.painter().rect_filled(lane, 0.0, t.playlist_lane);
        ui.painter().text(pos2(head.min.x + 4.0, head.center().y), Align2::LEFT_CENTER, &pl.name, regular(10.5), t.text_dim);
        let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
        let sorted = pl.clips.is_sorted_by_key(|c| c.start);
        let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
        let cut_of = clip_cuts(&pl.clips);
        let clips: Vec<&Clip> = pl.clips.iter().collect();
        for c in pl.clips.iter().filter(|c| c.range().overlaps(&view)) {
            draw_clip(&ClipLane { app, painter: &painter, s: &s, track, clips: &clips, on_top: None, sorted, tl, lane }, c, cut_of(c), false);
        }
        let resp = ui.interact(lane, ui.scope_id().with(("pl_lane", track.id.0, i)), Sense::click());
        if resp.clicked()
            && let Some(p) = resp.interact_pointer_pos()
        {
            let at = sample_at(&s, tl, p.x);
            let sel = s.edit.selection;
            let range = if !sel.is_empty() && sel.contains(at) {
                Some((sel.start, sel.end))
            } else {
                pl.clips.iter().find(|c| c.range().contains(at)).map(|c| (c.start, c.end()))
            };
            if let Some((a, b)) = range {
                let _ = app.run("track.playlist_promote", json!({"track": track.id.0, "playlist": i, "start": a, "end": b}));
            }
        }
        resp.on_hover_text(crate::localization::text("Click a take (or the selection) to promote it to the main playlist"));
        y += LANE_H;
    }
}

pub(super) fn view_label(v: &str) -> String {
    match AutoParam::parse(v) {
        Some(p) => p.label(),
        None => v.to_string(),
    }
}

pub(super) fn view_menu(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    let id = track.id.0;
    let mut opts: Vec<&str> = Vec::new();
    if track.kind.is_midi() {
        opts.extend(["notes", "regions", "blocks"]);
    } else if track.kind.has_playlist() {
        opts.extend(["waveform", "blocks", "clip_gain", "playlists"]);
    }
    opts.extend(["volume", "pan", "mute"]);
    for o in opts {
        if ui.selectable_label(track.view == o, crate::localization::text(&view_label(o))).clicked() {
            let _ = app.run("track.view", json!({"track": id, "view": o}));
        }
    }
    for (slot, ins) in track.mixer.inserts.iter().enumerate() {
        let Some(ins) = ins else { continue };
        let Some(info) = soundcraft_dsp::plugin_info(&ins.plugin) else { continue };
        ui.menu_button(info.name, |ui| {
            for p in info.params {
                let v = format!("plugin:{}:{}", (b'a' + slot as u8) as char, p.id);
                if ui.button(p.name).clicked() {
                    let _ = app.run("track.view", json!({"track": id, "view": v}));
                }
            }
        });
    }
}

pub(crate) fn track_context_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId) {
    let tid = id.0;
    let items: [(&str, &str); 10] = [
        ("Rename...", "ui.rename_track"),
        ("Duplicate...", "track.duplicate"),
        ("Make Inactive", "track.make_inactive"),
        ("Hide", "track.hide"),
        ("Delete", "track.delete"),
        ("Split into Mono", "track.split_into_mono"),
        ("Commit...", "track.commit"),
        ("Freeze", "track.freeze"),
        ("Move to New Folder...", "track.move_to_new_folder"),
        ("Group...", "track.group"),
    ];
    let selection: Vec<u64> = {
        let selected = &app.engine.session().edit.selected_tracks;
        if selected.contains(&id) { selected.iter().map(|track| track.0).collect() } else { vec![tid] }
    };
    for (label, cmd) in items {
        if ui.button(label).clicked() {
            if cmd == "ui.rename_track" {
                let name = app.engine.session().track(id).map(|t| t.name.clone()).unwrap_or_default();
                app.dialogs.open_rename_track(id, &name);
            } else {
                let _ = app.run(cmd, json!({"tracks": selection}));
            }
        }
    }
    let folders: Vec<(u64, String)> = app
        .engine
        .session()
        .tracks
        .iter()
        .filter(|track| track.is_folder() && !selection.contains(&track.id.0))
        .map(|track| (track.id.0, track.name.clone()))
        .collect();
    if !folders.is_empty() {
        ui.menu_button(crate::localization::text("Move to Folder"), |ui| {
            for (folder, name) in &folders {
                if ui.button(name).clicked() {
                    let _ = app.run("track.move_to_folder", json!({"tracks": selection, "folder": folder}));
                }
            }
        });
    }
    if app.engine.session().track(id).is_some_and(|track| track.folder.is_some())
        && ui.button(crate::localization::text("Remove from Folder")).clicked()
    {
        let _ = app.run("track.remove_from_folder", json!({"tracks": selection}));
    }
    // Only the track clicked: the command has one target, and the selection stays as it is.
    if ui.button(crate::localization::text("Scroll Into View")).clicked() {
        let _ = app.run("view.scroll_into_view", json!({"track": id.0}));
    }
    ui.separator();
    ui.menu_button(crate::localization::text("Track Height"), |ui| {
        for h in TrackHeight::ALL {
            if ui.button(crate::localization::text(h.label())).clicked() {
                let own: Vec<TrackId> = selection.iter().map(|&t| TrackId(t)).collect();
                let tracks = height_targets(app.engine.session(), ui.input(|i| i.modifiers), &own);
                let _ = app.run("track.height", json!({"tracks": tracks, "height": h.label()}));
            }
        }
    });
    ui.menu_button(crate::localization::text("Track Color"), |ui| {
        for (i, c) in soundcraft_model::TRACK_COLORS.iter().enumerate() {
            let (r, resp) = ui.allocate_exact_size(vec2(120.0, 14.0), Sense::click());
            ui.painter().rect_filled(r, 2.0, rgb(*c));
            if resp.clicked() {
                let _ = app.run("track.color", json!({"tracks": selection, "color": i}));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A clipped row cannot claim the ruler or header area outside the timeline.
    #[test]
    fn cursor_readout_requires_the_timeline_and_lane_intersection() {
        let lane = Rect::from_min_max(pos2(0.0, 20.0), pos2(300.0, 80.0));
        let timeline = Rect::from_min_max(pos2(100.0, 0.0), pos2(300.0, 200.0));
        assert!(!cursor_is_in_lane(pos2(50.0, 40.0), lane, timeline));
        assert!(cursor_is_in_lane(pos2(150.0, 40.0), lane, timeline));
        assert!(!cursor_is_in_lane(pos2(150.0, 10.0), lane, timeline));
    }

    /// Stereo waveform values use the center of the channel beneath the pointer.
    #[test]
    fn audio_cursor_value_follows_the_vertical_position_in_each_channel() {
        assert_eq!(cursor_audio_amplitude(35.0, 10.0, 110.0, 2, 1.0, false, 2.0), 0.0);
        assert_eq!(cursor_audio_amplitude(85.0, 10.0, 110.0, 2, 1.0, false, 2.0), 0.0);
        assert_eq!(cursor_audio_amplitude(12.0, 10.0, 110.0, 2, 1.0, false, 2.0), 1.0);
        assert_eq!(cursor_audio_amplitude(58.0, 10.0, 110.0, 2, 1.0, false, 2.0), -1.0);
        assert!((cursor_audio_amplitude(23.5, 10.0, 110.0, 2, 2.0, false, 2.0) - 0.25).abs() < f32::EPSILON);
    }

    /// Streamed waveforms expose their real bands and retain rectified mapping at every zoom.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn streamed_audio_readout_follows_the_visible_waveform_and_trim() -> Result<(), Box<dyn std::error::Error>> {
        use soundcraft_model::{ChannelFormat, ClipId, SourceId};
        let mut session = Session::default();
        let id = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let source = SourceId(1);
        let audio = craft_audio::AudioBuffer::new(session.sample_rate.hz(), 1, 100);
        let path = std::env::temp_dir().join(format!("soundcraft-cursor-stream-{}.wav", std::process::id()));
        std::fs::write(&path, craft_audio::encode(&audio, &craft_audio::EncodeOptions::default())?)?;
        let streamed = soundcraft_mix::open_streamed(&path, session.sample_rate.hz(), 0)?.ok_or("PCM file did not stream")?;
        assert!(streamed.peaks.is_empty(), "the overview lives in the stream");
        session.pool.insert(source, streamed);
        let clip = Clip::audio(ClipId(1), "Streamed", source, 0, 0, 100);
        session.track_mut(id).ok_or("missing track")?.playlist_mut().ok_or("missing playlist")?.clips.push(clip.clone());
        let lane = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 120.0));
        let read = |s: &Session, visible: &Clip, at| {
            let track = s.track(id).ok_or("missing track")?;
            let value =
                cursor_value(s, track, None, at, lane.center().y + 0.5, CursorLane { clip: Some(visible), rect: lane, pixels_per_point: 1.0 });
            value.parse::<f32>().map_err(|_| "no waveform value")
        };
        assert_eq!(read(&session, &clip, 50)?, 0.0, "a mono file fills one band on a stereo track");
        session.edit.set_flag("waveform.rectified", true);
        session.edit.zoom.samples_per_px = 0.5;
        assert!(read(&session, &clip, 50)? > 0.0, "streamed audio always draws an overview, including sample-level zoom");
        let mut preview = clip.clone();
        preview.start = 1000;
        assert!(read(&session, &preview, 1050)? > 0.0, "the value uses the drawn preview rather than the stored playlist");
        assert!(read(&session, &preview, 1100).is_err(), "the source end has no waveform value");
        drop(session);
        std::fs::remove_file(path)?;
        Ok(())
    }

    /// The value follows the loaded source bands and waveform mode, and disappears with the media.
    #[test]
    fn audio_readout_uses_source_channels_and_requires_visible_loaded_audio() -> Result<(), Box<dyn std::error::Error>> {
        use soundcraft_model::{ChannelFormat, Clip, ClipId, SourceAudio, SourceId};
        let mut session = Session::default();
        let id = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let source = SourceId(1);
        let lane = Rect::from_min_max(pos2(0.0, 0.0), pos2(100.0, 120.0));
        let track = session.track_mut(id).ok_or("missing track")?;
        track.playlist_mut().ok_or("missing playlist")?.clips.push(Clip::audio(ClipId(1), "Mono", source, 0, 0, 100));
        let read = |s: &Session, y| {
            s.track(id).map(|track| {
                let clip = track.clips().iter().rev().find(|clip| clip.range().contains(50));
                cursor_value(s, track, None, 50, y, CursorLane { clip, rect: lane, pixels_per_point: 1.0 })
            })
        };
        let center = lane.center().y + 0.5;
        assert_eq!(read(&session, center).as_deref(), Some("—"));
        session.pool.insert(source, std::sync::Arc::new(SourceAudio::new(craft_audio::AudioBuffer::new(session.sample_rate.hz(), 1, 100))));
        assert_eq!(read(&session, center).and_then(|value| value.parse::<f32>().ok()), Some(0.0), "mono source fills one band on a stereo track");
        session.edit.set_flag("waveform.rectified", true);
        assert!(
            read(&session, center).and_then(|value| value.parse::<f32>().ok()).is_some_and(|value| value > 0.0),
            "rectified zero is below the center"
        );
        assert_eq!(read(&session, lane.min.y).as_deref(), Some("—"), "the clip header has no waveform value");
        session.pool.remove(source);
        assert_eq!(read(&session, center).as_deref(), Some("—"));
        Ok(())
    }
}
