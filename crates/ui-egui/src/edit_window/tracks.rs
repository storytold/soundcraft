use super::automation::draw_automation;
use super::clips::{
    ClipCut, ClipLane, ClipSelection, GridLines, clip_cuts, clip_rect, draw_clip, draw_live_midi_take, draw_live_take, draw_strip_silence,
    trim_lane_preview,
};
use super::drag::{comp_drag_snap, move_lane_preview};
use super::header::{header_column, insert_list_columns, track_header};
use super::input::lane_interaction;
use super::layout::{Column, LANE_H, STRIP_W, is_insert_column, lane_rect, sample_at, x_of};
use super::track_markers::{marker_lane, marker_lane_height};
use super::{
    Align2, AutoParam, Clip, Gesture, Pos2, Range, Rect, Sense, Session, SoundApp, Stroke, Tokens, Tool, Track, TrackHeight, TrackId, TrackKind, Ui,
    json, ops, pos2, regular, rgb, vec2,
};
use soundcraft_model::{ClipId, Playlist, SourceId, TRACK_COLORS, TrackPlugins};
use std::collections::HashMap;

/// How see-through a clip drag draws the clips it carries, so the lane under them still shows.
const MOVE_PREVIEW_OPACITY: f32 = 0.6;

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

/// How far a folder header's body sits below its tab: the height of the name row, so the tab holds
/// the name. A short header keeps the same proportion.
const FOLDER_TAB_H: f32 = 16.0;
/// How much lighter a folder's tab is than its header.
pub(super) const FOLDER_TAB_LIGHTEN: f32 = 0.12;

/// How wide the slanted end of a folder header's tab is.
const FOLDER_TAB_SLANT: f32 = 5.0;

/// Where a folder header's tab ends: at the right end of the name plate, so the name sits on the tab.
const FOLDER_TAB_END: f32 = 113.0;

/// The outline of a folder track's header, clockwise from its bottom-left corner: a raised tab over
/// the colour strip and name, then a body whose top edge sits lower. The shape, not only a colour,
/// tells a folder from other tracks.
pub(super) fn folder_outline(head: Rect) -> [Pos2; 6] {
    let tab_end = (head.min.x + FOLDER_TAB_END).min(head.max.x - 2.0 * FOLDER_TAB_SLANT);
    let (left, right, top, bottom) = (head.min.x + 0.5, head.max.x - 0.5, head.min.y + 0.5, head.max.y - 0.5);
    let body = top + FOLDER_TAB_H.min(head.height() * 0.3);
    [pos2(left, bottom), pos2(left, top), pos2(tab_end, top), pos2(tab_end + FOLDER_TAB_SLANT, body), pos2(right, body), pos2(right, bottom)]
}

/// Draw a folder header's tab shape: the tab, right of the colour strip, a shade lighter than the
/// body; the corner right of the tab in the row border's colour, so the tab stands above the body;
/// and the outline in the name's ink.
fn paint_folder_shape(ui: &Ui, head: Rect, strip_right: f32, head_bg: egui::Color32) {
    let t = Tokens::current();
    let outline = folder_outline(head);
    let (tab_end, body) = (outline[2].x, outline[4].y);
    let tab = vec![pos2(strip_right, head.min.y), pos2(tab_end, head.min.y), outline[3], pos2(strip_right, body)];
    ui.painter().add(egui::Shape::convex_polygon(tab, crate::widgets::shade(head_bg, FOLDER_TAB_LIGHTEN), Stroke::NONE));
    let corner = vec![pos2(tab_end, head.min.y), pos2(head.max.x, head.min.y), pos2(head.max.x, body), outline[3]];
    ui.painter().add(egui::Shape::convex_polygon(corner, t.border, Stroke::NONE));
    let ink = t.text.lerp_to_gamma(t.text_dim, 0.2);
    ui.painter().add(egui::Shape::closed_line(outline.to_vec(), Stroke::new(1.0, ink)));
}

/// Pro Tools' track-name click: Alt selects every shown track, or none when the clicked one is selected; Shift adds
/// the tracks up to the nearest selected one, Cmd/Ctrl adds or removes one.
pub(crate) fn click_track(app: &mut SoundApp, id: TrackId, mods: egui::Modifiers, shown: impl Fn(&Session, &Track) -> bool) {
    let s = app.engine.session();
    let order: Vec<TrackId> = s.tracks.iter().filter(|t| shown(s, t)).map(|t| t.id).collect();
    let row = |t: &TrackId| order.iter().position(|o| o == t);
    let mut tracks = s.edit.selected_tracks.clone();
    if mods.alt {
        tracks = if tracks.contains(&id) { Vec::new() } else { order.clone() };
    } else if mods.command {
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
    // Alt names the shown tracks outright; the other clicks widen through active edit groups.
    let _ = app.run("edit.select", json!({"tracks": ids, "exact": mods.alt}));
}

// ---- track rows ------------------------------------------------------------------------------

struct FolderTrackSpans {
    track: TrackId,
    ranges: Vec<Range>,
}

type FolderSpans = std::collections::HashMap<TrackId, Vec<FolderTrackSpans>>;

/// Only the outermost collapsed ancestor can show a member's clips. Keep the session track order
/// and merge overlaps within each member's active playlist, keeping simultaneous tracks distinct.
fn folder_spans(s: &Session) -> FolderSpans {
    let folders: std::collections::HashMap<_, _> = s.tracks.iter().filter(|t| t.is_folder()).map(|t| (t.id, t)).collect();
    let mut spans = FolderSpans::new();
    for track in s.tracks.iter().filter(|t| t.folder.is_some() && !t.is_folder()) {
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
            let mut ranges: Vec<_> = track.clips().iter().map(|c| c.range()).filter(|r| !r.is_empty()).collect();
            ranges.sort_unstable_by_key(|r| r.start);
            ranges.dedup_by(|next, prev| {
                if next.start < prev.end {
                    prev.end = prev.end.max(next.end);
                    true
                } else {
                    false
                }
            });
            spans.entry(folder).or_default().push(FolderTrackSpans { track: track.id, ranges });
        }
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

pub(super) struct FolderPreviewRow<'a> {
    pub(super) member: &'a Track,
    spans: &'a [Range],
    pub(super) band: Rect,
}

pub(super) struct FolderPreview<'a> {
    pub(super) rows: Vec<FolderPreviewRow<'a>>,
    omitted: &'a [FolderTrackSpans],
}

/// Size from the unclipped lane so scrolling past its edges does not change which members fit.
/// Every fitted row stays in the preview, even one scrolled out of `clip`, so the description names
/// it; its band is the unclipped one, and painting is clipped by the caller's painter.
fn fit_folder_preview<'a>(s: &'a Session, rows: &'a [FolderTrackSpans], view: Range, lane: Rect, clip: Rect) -> FolderPreview<'a> {
    const MIN_ROW: f32 = 4.0;
    const MAX_ROW: f32 = 10.0;
    let space = lane.shrink2(vec2(0.0, 1.0));
    let count = rows.len().min((space.height() / MIN_ROW) as usize);
    let (fitted, omitted) = rows.split_at(count);
    if count == 0 || !clip.is_positive() {
        return FolderPreview { rows: Vec::new(), omitted };
    }
    let height = (space.height() / count as f32).min(MAX_ROW);
    let top = space.center().y - (count as f32 * height) * 0.5;
    let rows = fitted
        .iter()
        .enumerate()
        .filter_map(|(index, row)| {
            let y = top + index as f32 * height;
            let band = Rect::from_min_max(pos2(lane.min.x, y + 0.5), pos2(lane.max.x, y + height - 0.5));
            Some(FolderPreviewRow { member: s.track(row.track)?, spans: visible_folder_spans(&row.ranges, view), band })
        })
        .collect();
    FolderPreview { rows, omitted }
}

fn draw_folder_preview(painter: &egui::Painter, s: &Session, preview: &FolderPreview<'_>, tl: Rect) {
    for row in &preview.rows {
        for span in row.spans {
            let x0 = x_of(s, tl, span.start).max(row.band.min.x);
            let x1 = x_of(s, tl, span.end).max(x0 + 1.0).min(row.band.max.x);
            if x0 < x1 {
                painter.rect_filled(Rect::from_min_max(pos2(x0, row.band.min.y), pos2(x1, row.band.max.y)), 1.0, rgb(row.member.color));
            }
        }
    }
}

/// Expose one read-only graphic per folder lane without registering a pointer widget.
fn describe_folder_preview(
    ui: &Ui,
    s: &Session,
    track: &Track,
    members: &[FolderTrackSpans],
    preview: &FolderPreview<'_>,
    view: Range,
    bounds: Rect,
) {
    if !ui.is_visible() || !bounds.is_positive() {
        return;
    }
    let id = ui.scope_id().with(("folder_clip_preview", track.id.0));
    let ctx = ui.ctx();
    ctx.register_accesskit_parent(id, ui.unique_id());
    let _ = ctx.accesskit_node_builder(id, |node| {
        let mut description = if track.folder_open {
            crate::localization::text("Expanded folder. Clips are shown on their tracks.").to_owned()
        } else {
            let times = preview
                .rows
                .iter()
                .map(|row| {
                    let spans = row
                        .spans
                        .iter()
                        .map(|span| {
                            let start = s.format_position(span.start.max(view.start), s.edit.main_counter);
                            let end = s.format_position(span.end.min(view.end), s.edit.main_counter);
                            crate::localized_format!("From {start} to {end}.", start = start, end = end)
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    let times = if spans.is_empty() { crate::localization::text("None") } else { &spans };
                    format!("{}: {times}", row.member.name)
                })
                .collect::<Vec<_>>()
                .join("\n");
            if preview.rows.iter().any(|row| !row.spans.is_empty()) {
                crate::localized_format!("Collapsed folder. Clips play at these times. {times}", times = times)
            } else {
                let summary = if members.iter().all(|member| member.ranges.is_empty()) {
                    crate::localization::text("Collapsed folder. No clips on the active playlists.")
                } else if members.iter().any(|member| !visible_folder_spans(&member.ranges, view).is_empty()) {
                    crate::localization::text("Collapsed folder. Clips in view are on hidden preview rows.")
                } else {
                    crate::localization::text("Collapsed folder. No clips in view.")
                };
                if times.is_empty() { summary.to_owned() } else { format!("{summary} {times}") }
            }
        };
        if !preview.omitted.is_empty() {
            let names = preview.omitted.iter().filter_map(|row| s.track(row.track)).map(|track| track.name.as_str()).collect::<Vec<_>>().join(", ");
            description.push('\n');
            description.push_str(&crate::localized_format!(
                "Preview rows not shown ({count}): {names}.",
                count = preview.omitted.len(),
                names = names
            ));
        }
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
    // The marker and playlist lanes below the main lane are part of the track: not room for a new one.
    app.file_drops.row(row.max.y);
    let selected = s.edit.selected_tracks.contains(&id);
    let head_w = tl.min.x - row.min.x - cols.iter().map(|c| c.3).sum::<f32>();
    let head = Rect::from_min_max(row.min, pos2(row.min.x + head_w, row.max.y));
    let main_h = app.engine.shown_height(track).points();
    let main_head = Rect::from_min_max(head.min, pos2(head.max.x, (head.min.y + main_h).min(head.max.y)));
    let (head_bg, lane_bg) = crate::theme::track_backgrounds(track.color, selected, app.ui.track_tint);
    let mut x = head.max.x;
    let list = app.ui.insert_slots == crate::mix_window::InsertLayout::List;
    let mut inserts = cols.iter().filter(|c| list && is_insert_column(c.0)).count();
    for &(col, _, _, w) in cols {
        if list && is_insert_column(col) {
            // One list over all the insert columns, drawn with the first.
            if inserts > 0 {
                insert_list_columns(app, ui, track, inserts, Rect::from_min_size(pos2(x, row.min.y), vec2(w * inserts as f32, main_head.height())));
            }
            inserts = 0;
            x += w;
            continue;
        }
        header_column(app, ui, track, col, Rect::from_min_size(pos2(x, row.min.y), vec2(w, main_head.height())), head_bg);
        x += w;
    }
    let lane = lane_rect(&s, track, row, tl);
    let bounds = lane.intersect(ui.clip_rect());
    let spans = (track.is_folder() && !track.folder_open).then(|| cached_folder_spans(app, ui.ctx(), &s));
    let members = spans.as_ref().and_then(|spans| spans.get(&id)).map_or(&[][..], Vec::as_slice);
    let folder = track.is_folder().then(|| {
        let view = Range::new(sample_at(&s, tl, bounds.left()), sample_at(&s, tl, bounds.right()));
        (fit_folder_preview(&s, members, view, lane, bounds), view)
    });

    ui.painter().rect_filled(head, 0.0, head_bg);
    paint_strip(ui, &s, track, head);
    ui.painter().line_segment([pos2(head.min.x, row.max.y + 0.5), pos2(tl.max.x, row.max.y + 0.5)], Stroke::new(1.0, t.border));
    ui.painter().hline(strip_rect(&s, track, head).max.x..=head.max.x, head.min.y + 0.5, Stroke::new(1.0, t.edge_light));
    if track.is_folder() {
        paint_folder_shape(ui, head, strip_rect(&s, track, head).max.x, head_bg);
    }
    let omitted_rows = folder.as_ref().map_or(0, |(preview, _)| preview.omitted.len());
    track_header(app, ui, track, main_head, selected, head_bg, omitted_rows);
    // Lane.
    ui.painter().vline(tl.min.x - 0.5, row.y_range(), Stroke::new(1.0, t.border));
    let painter = ui.painter().with_clip_rect(bounds);
    painter.rect_filled(lane, 0.0, lane_bg);
    let s = app.engine.session_arc();
    // Shown grid lines go over the clips; otherwise the bar lines stay behind them.
    if !s.edit.grid_lines {
        grid.draw(&painter, lane);
    }
    let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
    if let Some((preview, preview_view)) = &folder {
        draw_folder_preview(&painter, &s, preview, tl);
        super::folder_block::draw_drag(app, &painter, &s, track, preview, tl, lane);
        describe_folder_preview(ui, &s, track, members, preview, *preview_view, bounds);
    }
    // Marker lines go over the lane, a folder's preview included, and under the clips.
    app.edit_layout.marker_lines.draw(&painter, lane);
    let auto_view = super::automation::lane_automation(track);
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
    let show_playlists = track.view == "playlists";
    let in_take =
        show_playlists && (selected_take(app, &s, track).is_some() || matches!(app.gesture, Some(Gesture::Comp { track: from, .. }) if from == id));
    let main_selection = (!in_take).then(|| shown_selection(app, &s, track)).flatten();
    let main_span = (!in_take).then(|| selection_span(app, &s, track, tl, lane)).flatten();
    // Empty lane inside the time selection gets a neutral veil; clips draw over it in their own
    // selected colours.
    if let Some(span) = main_span {
        draw_selection_veil(
            &painter,
            &t,
            lane,
            span,
            clips.iter().map(|c| {
                let r = clip_rect(&s, tl, lane, c);
                (r.min.x, r.max.x)
            }),
        );
    }
    // Stacking order: the lane's order, with a promoted clip moved to the end.
    let mut drawn: Vec<&Clip> = clips.iter().copied().filter(|c| c.range().overlaps(&view)).collect();
    if let Some(top) = on_top
        && let Some(i) = drawn.iter().position(|c| c.id == top)
    {
        let c = drawn.remove(i);
        drawn.push(c);
    }
    let lane_clips = ClipLane { app, painter: &painter, s: &s, track, clips: &clips, on_top, sorted, tl, lane, backdrop: lane_bg };
    let clip_list = ui.scope_id().with(("timeline_clips", id.0));
    let playlist_name = if show_playlists { track.playlist().map(|playlist| playlist.name.as_str()) } else { None };
    let origins = CompOrigins::visible(&s, track, &drawn);
    for clip in &drawn {
        let selection = ClipSelection { clips: !in_take, range: main_selection };
        super::clips::draw_clip_with_selection(&lane_clips, clip, cut_of(clip), auto_view.is_some(), selection, None, true);
        if let Some(&donor) = origins.by_clip.get(&clip.id) {
            let playlist = &track.playlists[donor];
            let rect = clip_rect(&s, tl, lane, clip).intersect(lane);
            if rect.width() >= 24.0 && rect.height() >= 14.0 {
                let label = pos2(rect.max.x - 4.0, rect.max.y - 3.0);
                let word = painter.layout_no_wrap(playlist.name.clone(), regular(9.5), t.text);
                let width = word.size().x.min(rect.width() - 8.0);
                let badge = Rect::from_min_max(pos2(label.x - width - 3.0, label.y - word.size().y), pos2(label.x, label.y));
                let painter = painter.with_clip_rect(badge);
                let fill =
                    if app.ui.color_alternate_takes { t.playlist_lane.lerp_to_gamma(rgb(take_color(playlist, donor)), 0.2) } else { t.playlist_lane };
                painter.rect_filled(badge, 2.0, fill);
                painter.galley(badge.min + vec2(2.0, 0.0), word, t.text);
            }
        }
        // The temporary trim preview shares its clip ID with the settled clip.
        if preview.as_ref().is_none_or(|(transient, _)| !std::ptr::eq(*clip, transient)) {
            super::clips::describe_settled_clip(&lane_clips, ui, clip_list, playlist_name, clip);
        }
    }
    draw_live_take(app, &painter, &s, track, tl, lane);
    draw_live_midi_take(app, &painter, &s, track, tl, lane);
    crate::video_track::draw_lane(app, &painter, &s, &drawn, tl, lane);
    // A clip drag draws the clips it carries where the drop will leave them, waveform included,
    // see-through over everything the lane drew for the clips as they are now, video thumbnails
    // too. A video clip's preview is its body only.
    let moving = move_lane_preview(app, &s, id, view);
    if !moving.is_empty() {
        let mut ghost = painter.clone();
        ghost.multiply_opacity(MOVE_PREVIEW_OPACITY);
        let moving_refs: Vec<&Clip> = moving.iter().collect();
        let ghost_lane =
            ClipLane { app, painter: &ghost, s: &s, track, clips: &moving_refs, on_top: None, sorted: true, tl, lane, backdrop: lane_bg };
        for clip in &moving {
            draw_clip(&ghost_lane, clip, ClipCut::default(), auto_view.is_some());
        }
    }
    if s.edit.grid_lines {
        grid.draw(&painter, lane);
    }
    if let Some(p) = super::automation::shown_automation(track) {
        let stroke = match &app.gesture {
            Some(crate::Gesture::Pencil { track: id, points }) if *id == track.id => Some(points.as_slice()),
            _ => None,
        };
        draw_automation(&painter, &s, track, &p, tl, lane, stroke);
    }
    // The time selection's edge on this track, over the clips (see `draw_clip` for their colours).
    if let Some(span) = main_span {
        draw_selection_edge(&painter, &t, lane, span);
    }
    let strip = crate::dialogs::strip_silence_rectangles(app, ui.ctx());
    if let Some((_, ranges)) = strip.iter().find(|(t, _)| *t == id) {
        draw_strip_silence(&painter, &s, tl, lane, ranges);
    }
    lane_interaction(app, ui, track, lane, tl);
    let marker_h = marker_lane_height(&s, track);
    if marker_h > 0.0 {
        let y = row.min.y + main_h;
        marker_lane(app, ui, track, Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + marker_h)), tl);
    }
    if show_playlists {
        playlist_lanes(app, ui, track, head, main_h + marker_h, tl, &origins);
    }
}

/// The time selection as `track` shows it, `None` if empty: while a drag goes across one of its takes, that range.
pub(super) fn shown_selection(app: &SoundApp, s: &Session, track: &Track) -> Option<Range> {
    let range = match app.gesture {
        Some(Gesture::Comp { track: of, anchor, to: Some(to), .. }) if of == track.id => Range::new(anchor.min(to), anchor.max(to)),
        _ if s.edit.selected_tracks.contains(&track.id) => s.edit.selection,
        _ => return None,
    };
    (!range.is_empty()).then_some(range)
}

/// Where the time selection lies on `track`'s lane, as unclipped x positions: `None` unless the
/// track is selected and the selection is not empty and shows on the lane.
pub(super) fn selection_span(app: &SoundApp, s: &Session, track: &Track, tl: Rect, lane: Rect) -> Option<(f32, f32)> {
    let sel = shown_selection(app, s, track)?;
    let (x0, x1) = (x_of(s, tl, sel.start), x_of(s, tl, sel.end));
    (x1.min(lane.max.x) > x0.max(lane.min.x)).then_some((x0, x1))
}

/// A 1 px edge around the selection on one lane, and a 1 px line of the opposite tone just inside
/// it, so it reads against the lane and against the brightest clip body alike. A selection too
/// narrow for both lines on each side gets one line in each tone instead; a side scrolled out of
/// view is left open.
fn draw_selection_edge(painter: &egui::Painter, t: &Tokens, lane: Rect, (x0, x1): (f32, f32)) {
    let (a, b) = (x0.max(lane.min.x), x1.min(lane.max.x));
    let (open_left, open_right) = (x0 < lane.min.x, x1 > lane.max.x);
    if b - a <= 3.0 {
        // Too narrow on screen for an outer and an inner line on each side: a line in each tone
        // side by side, so one of them reads on any clip colour, kept inside the lane at its edges.
        // With one side scrolled out of view, the pair stands where the wider edge's lines do on
        // the side that shows, so it doesn't move as the selection scrolls out; otherwise it is
        // centred, the outer tone on the left.
        let (x, edge_left) = match (open_left, open_right) {
            (true, false) => (x1 - 1.5, false),
            (false, true) => (x0 + 0.5, true),
            _ => ((a + b) / 2.0, true),
        };
        let x = x.clamp(lane.min.x + 0.5, lane.max.x - 1.5);
        let ys = lane.min.y + 0.5..=lane.max.y - 0.5;
        let (left, right) = if edge_left { (t.selection_edge, t.selection_edge_inner) } else { (t.selection_edge_inner, t.selection_edge) };
        painter.vline(x, ys.clone(), Stroke::new(1.0, left));
        painter.vline(x + 1.0, ys, Stroke::new(1.0, right));
        return;
    }
    for (inset, color) in [(0.5, t.selection_edge), (1.5, t.selection_edge_inner)] {
        let (left, right) = (x0 + inset, x1 - inset);
        // The inner line only fits inside a selection wider than both of them.
        if inset > 1.0 && right <= left {
            continue;
        }
        let right = right.max(left);
        let stroke = Stroke::new(1.0, color);
        let (top, bottom) = (lane.min.y + inset, lane.max.y - inset);
        let (ha, hb) = (if open_left { a } else { left }, if open_right { b } else { right });
        if hb > ha {
            painter.hline(ha..=hb, top, stroke);
            painter.hline(ha..=hb, bottom, stroke);
        }
        if !open_left {
            painter.vline(left, top..=bottom, stroke);
        }
        if !open_right && right > left {
            painter.vline(right, top..=bottom, stroke);
        }
    }
}

/// The neutral veil over the empty lane inside the selection. It leaves out the clips' spans
/// (`clips`, as x ranges), so it never tints a clip drawn with transparency.
fn draw_selection_veil(painter: &egui::Painter, t: &Tokens, lane: Rect, (x0, x1): (f32, f32), clips: impl Iterator<Item = (f32, f32)>) {
    let (a, b) = (x0.max(lane.min.x), x1.min(lane.max.x));
    let mut spans: Vec<(f32, f32)> = clips.filter(|&(c0, c1)| c1 > a && c0 < b).collect();
    spans.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut x = a;
    for (c0, c1) in spans.into_iter().chain(std::iter::once((b, b))) {
        let end = c0.min(b);
        if end > x {
            painter.rect_filled(Rect::from_x_y_ranges(x..=end, lane.y_range()), 0.0, t.selection_veil);
        }
        x = x.max(c1);
    }
}

/// Which take and time range have keyboard focus in the expanded playlists.
#[derive(Debug, Clone, Copy)]
pub(crate) struct CompSelection {
    track: TrackId,
    main: usize,
    donor_clip: ClipId,
    range: Range,
    edit_range: Range,
}

struct CompOrigins {
    by_clip: HashMap<ClipId, usize>,
    used: Vec<Vec<Range>>,
}

impl CompOrigins {
    fn visible(s: &Session, track: &Track, drawn: &[&Clip]) -> Self {
        let mut out = Self { by_clip: HashMap::new(), used: vec![Vec::new(); track.playlists.len()] };
        if track.playlists.len() < 2 {
            return out;
        }
        let mut by_source = HashMap::<SourceId, Vec<(usize, &Clip)>>::new();
        for (index, playlist) in track.playlists.iter().enumerate().filter(|(i, _)| *i != track.active_playlist) {
            for clip in &playlist.clips {
                if let Some(source) = clip.source() {
                    by_source.entry(source).or_default().push((index, clip));
                }
            }
        }
        for clip in drawn {
            let Some(candidates) = clip.source().and_then(|source| by_source.get(&source)) else { continue };
            let explicit = ops::comp_source(s, clip.id).and_then(|id| candidates.iter().find(|(_, donor)| donor.id == id));
            let donor = if let Some(&(index, donor)) = explicit {
                ops::comp_source_matches(clip, donor).then_some(index)
            } else {
                let mut matching = candidates.iter().filter(|(_, donor)| ops::comp_source_matches(clip, donor)).map(|(i, _)| *i);
                matching.next().filter(|i| matching.all(|other| other == *i))
            };
            if let Some(i) = donor {
                out.by_clip.insert(clip.id, i);
                out.used[i].push(clip.range());
            }
        }
        out
    }
}

fn take_color(playlist: &Playlist, index: usize) -> [u8; 3] {
    let id = playlist.clips.iter().find_map(Clip::source).map_or(index as u64, |source| source.0);
    TRACK_COLORS[(id % TRACK_COLORS.len() as u64) as usize]
}

pub(super) fn promote_take(app: &mut SoundApp, track: TrackId, playlist: usize, range: Range) -> bool {
    let result = app.run("track.playlist_promote", json!({"track": track.0, "playlist": playlist, "start": range.start, "end": range.end}));
    if !result.is_ok_and(|reply| reply["clips"].as_array().is_some_and(|clips| !clips.is_empty())) {
        return false;
    }
    select_take(app, track, playlist, range);
    true
}

pub(super) fn select_take(app: &mut SoundApp, track: TrackId, playlist: usize, range: Range) {
    let s = app.engine.session();
    app.edit_layout.comp_selection = s.track(track).and_then(|t| {
        let clips = &t.playlists.get(playlist)?.clips;
        let donor_clip = clips.iter().find(|clip| clip.range().overlaps(&range)).or_else(|| clips.first())?.id;
        Some(CompSelection { track, main: t.active_playlist, donor_clip, range, edit_range: s.edit.selection })
    });
}

fn selected_take(app: &SoundApp, s: &Session, track: &Track) -> Option<(usize, Range)> {
    let focus = app.edit_layout.comp_selection?;
    if focus.track != track.id || focus.main != track.active_playlist || focus.edit_range != s.edit.selection {
        return None;
    }
    let index = track.playlists.iter().position(|playlist| playlist.clip(focus.donor_clip).is_some())?;
    (index != track.active_playlist).then_some((index, focus.range))
}

fn focused_take(app: &SoundApp, s: &Session, track: &Track, origins: &CompOrigins) -> Option<(usize, Range)> {
    if let Some(selection) = selected_take(app, s, track) {
        return Some(selection);
    }
    if s.edit.selected_tracks.as_slice() == [track.id] && !s.edit.selection.is_empty() {
        let mut clips = track.clips().iter().filter(|clip| clip.range().overlaps(&s.edit.selection));
        let clip = clips.next()?;
        if clips.next().is_none() {
            return origins.by_clip.get(&clip.id).map(|&index| (index, s.edit.selection));
        }
    }
    None
}

fn neighboring_take(track: &Track, from: usize, range: Range, up: bool) -> Option<usize> {
    let usable = |index: &usize| *index != track.active_playlist && track.playlists[*index].clips.iter().any(|clip| clip.range().overlaps(&range));
    if up { (0..from).rev().find(usable) } else { (from + 1..track.playlists.len()).find(usable) }
}

fn take_lane_id(app: &SoundApp, track: TrackId, index: usize) -> egui::Id {
    egui::Id::unique(("edit_playlist_lane", app.doc_epoch, track.0, index))
}

fn take_focus_slot() -> egui::Id {
    egui::Id::unique("edit_playlist_keyboard_focus")
}

const TAKE_KEYS: egui::EventFilter = egui::EventFilter { vertical_arrows: true, horizontal_arrows: false, tab: false, escape: false };

fn register_take_focus(app: &SoundApp, ctx: &egui::Context, id: egui::Id) {
    ctx.data_mut(|data| data.insert_temp(take_focus_slot(), (app.doc_epoch, id)));
}

fn request_take_focus(app: &SoundApp, ctx: &egui::Context, id: egui::Id) {
    register_take_focus(app, ctx, id);
    ctx.memory_mut(|m| m.request_focus_with_filter(id, TAKE_KEYS));
    ctx.request_repaint();
}

pub(crate) fn take_has_keyboard(app: &SoundApp, ctx: &egui::Context) -> bool {
    if app.ui.window != crate::MainWindow::Edit && !app.ui.mix_separate {
        return false;
    }
    let target = ctx.data(|data| data.get_temp::<(u64, egui::Id)>(take_focus_slot()));
    target.is_some_and(|(document, id)| document == app.doc_epoch && ctx.memory(|m| m.has_focus(id)))
}

/// Route an arrow in the same input pass as the transport and ahead of painting any lanes.
pub(crate) fn step_focused_take(app: &mut SoundApp, ctx: &egui::Context, up: bool) {
    let Some(selection) = app.edit_layout.comp_selection else { return };
    let s = app.engine.session_arc();
    let Some(track) = s.track(selection.track).filter(|t| t.view == "playlists") else { return };
    let Some((index, range)) = selected_take(app, &s, track) else { return };
    if !ctx.memory(|m| m.has_focus(take_lane_id(app, track.id, index))) || app.gesture.is_some() {
        return;
    }
    if let Some(destination) = neighboring_take(track, index, range, up) {
        promote_take(app, track.id, destination, range);
        if selected_take(app, app.engine.session(), track).is_some_and(|(i, _)| i == destination) {
            request_take_focus(app, ctx, take_lane_id(app, track.id, destination));
        }
    } else {
        let message = if up { "No earlier take overlaps the selected range" } else { "No later take overlaps the selected range" };
        app.ui.say(crate::localization::text(message).into());
    }
}

/// Keep the used and selected material clear. Dim the rest against the current lane background.
fn dim_unused_take(painter: &egui::Painter, lane: Rect, background: egui::Color32, clear: impl Iterator<Item = (f32, f32)>) {
    let mut clear: Vec<_> = clear.collect();
    clear.sort_by(|left, right| left.0.total_cmp(&right.0));
    let veil = egui::Color32::from_rgba_unmultiplied(background.r(), background.g(), background.b(), 150);
    let mut left = lane.min.x;
    for (start, end) in clear.into_iter().chain(std::iter::once((lane.max.x, lane.max.x))) {
        let right = start.clamp(lane.min.x, lane.max.x);
        if right > left {
            painter.rect_filled(Rect::from_x_y_ranges(left..=right, lane.y_range()), 0.0, veil);
        }
        left = left.max(end.clamp(lane.min.x, lane.max.x));
    }
}

fn playlist_lanes(app: &mut SoundApp, ui: &mut Ui, track: &Track, header: Rect, main_h: f32, tl: Rect, origins: &CompOrigins) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let mut y = header.min.y + main_h;
    let drags = matches!(s.edit.tool, Tool::Smart | Tool::Selector | Tool::Grabber) && !app.edit_layout.middle_pan_frame;
    let source = match app.gesture {
        Some(Gesture::Comp { track: from, playlist, to: Some(_), .. }) if from == track.id => Some(playlist),
        _ => None,
    };
    let focused = focused_take(app, &s, track, origins);
    let edit_range = (s.edit.selected_tracks.contains(&track.id) && !s.edit.selection.is_empty()).then_some(s.edit.selection);
    let wanted = focused.map(|(_, range)| range).filter(|range| !range.is_empty()).or(edit_range);
    let has_used_takes = !origins.by_clip.is_empty();
    let auditioned = app.auditioned_playlist(track);
    let mut focus_after_click = None;
    for (i, pl) in track.playlists.iter().enumerate() {
        if i == track.active_playlist {
            continue;
        }
        let lane = Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + LANE_H));
        let head = Rect::from_min_max(pos2((header.min.x + 12.0).min(header.max.x), y), pos2(header.max.x, y + LANE_H));
        ui.painter().rect_filled(lane, 0.0, t.playlist_lane);
        // A file dragged in from outside and released on an alternate lane lands on its track's active playlist.
        app.file_drops.alternate_lane(track, lane);
        let color = app.ui.color_alternate_takes.then(|| take_color(pl, i));
        let head_painter = ui.painter().with_clip_rect(head);
        if let Some(color) = color {
            head_painter.rect_filled(head, 0.0, t.playlist_lane.lerp_to_gamma(rgb(color), 0.25));
        }
        let speaker = Rect::from_center_size(pos2(head.max.x - 11.0, head.center().y), vec2(20.0, 20.0));
        let active = auditioned == Some(i);
        let enabled = !app.engine.transport.recording && !pl.clips.is_empty();
        let speaker_id = take_lane_id(app, track.id, i).with("audition");
        let speaker_options = egui::InteractOptions { enabled, activate_on_space: false, ..Default::default() };
        let speaker_response = ui.interact_opt(speaker, speaker_id, Sense::click(), speaker_options);
        if speaker_response.has_focus() {
            register_take_focus(app, ui.ctx(), speaker_id);
        }
        let label = if active { crate::localized_format!("Stop auditioning {}", pl.name) } else { crate::localized_format!("Audition {}", pl.name) };
        speaker_response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, active, &label));
        if active || speaker_response.hovered() {
            head_painter.rect_filled(speaker, 2.0, t.header_selected);
        }
        let ink = if active {
            t.accent
        } else if enabled {
            t.text
        } else {
            t.text_dim
        };
        crate::icons::draw(&head_painter, speaker.shrink(2.0), "speaker", ink);
        crate::widgets::show_focus(&head_painter, speaker, &speaker_response);
        let speaker_response = speaker_response.on_hover_text(label);
        if speaker_response.clicked() {
            let _ = app.run("ui.audition_take", json!({"track": track.id.0, "playlist": i}));
            if speaker_response.clicked_by(egui::PointerButton::Primary)
                && let Some((index, _)) = selected_take(app, &s, track)
            {
                focus_after_click = Some(index);
            }
        }
        let label_right = (speaker.min.x - 2.0).max(head.min.x);
        let label_area = Rect::from_min_max(head.min, pos2(label_right, head.max.y));
        head_painter.with_clip_rect(label_area).text(pos2(head.min.x + 5.0, head.center().y), Align2::LEFT_CENTER, &pl.name, regular(10.5), t.text);
        let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
        app.edit_layout.marker_lines.draw(&painter, lane);
        let sorted = pl.clips.is_sorted_by_key(|c| c.start);
        let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
        let cut_of = clip_cuts(&pl.clips);
        // Only the source being dragged or the focused take shows a local selection.
        let other = source.is_some_and(|from| from != i);
        let selected = if source == Some(i) {
            shown_selection(app, &s, track)
        } else if !other {
            focused.filter(|(from, _)| *from == i).map(|(_, range)| range)
        } else {
            None
        };
        let span = selected.map(|range| (x_of(&s, tl, range.start), x_of(&s, tl, range.end)));
        if let Some(span) = span {
            draw_selection_veil(
                &painter,
                &t,
                lane,
                span,
                pl.clips.iter().map(|c| {
                    let r = clip_rect(&s, tl, lane, c);
                    (r.min.x, r.max.x)
                }),
            );
        }
        let clips: Vec<&Clip> = pl.clips.iter().collect();
        let clip_lane = ClipLane { app, painter: &painter, s: &s, track, clips: &clips, on_top: None, sorted, tl, lane, backdrop: t.playlist_lane };
        // Alternate lanes use their existing playlist slots; the main lane keeps its track ID.
        let clip_list = ui.scope_id().with(("timeline_clips", track.id.0, i));
        for c in pl.clips.iter().filter(|c| c.range().overlaps(&view)) {
            let selection = ClipSelection { clips: false, range: selected };
            super::clips::draw_clip_with_selection(&clip_lane, c, cut_of(c), other, selection, color, false);
            super::clips::describe_settled_clip(&clip_lane, ui, clip_list, Some(&pl.name), c);
        }
        if has_used_takes && !other {
            let visible = origins.used[i].iter().copied().chain(selected).filter_map(|range| range.intersect(&view));
            dim_unused_take(&painter, lane, t.playlist_lane, visible.map(|range| (x_of(&s, tl, range.start), x_of(&s, tl, range.end))));
        }
        if let Some(span) = span {
            draw_selection_edge(&painter, &t, lane, span);
        }
        let id = take_lane_id(app, track.id, i);
        let options = egui::InteractOptions { activate_on_space: false, ..Default::default() };
        let resp = ui.interact_opt(lane, id, Sense::click_and_drag(), options);
        resp.widget_info(|| {
            let name = crate::localized_format!("{playlist}, alternate playlist of {track}", playlist = pl.name, track = track.name);
            let mut info = egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name);
            info.selected = Some(selected.is_some());
            info
        });
        if resp.has_focus() {
            register_take_focus(app, ui.ctx(), id);
            ui.memory_mut(|m| m.set_focus_lock_filter(id, TAKE_KEYS));
            if selected.is_none() {
                crate::widgets::focus_ring(&painter, lane.shrink(3.0));
            }
        }
        if drags && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        let press_modifiers = app.edit_layout.press_view.map_or_else(|| ui.input(|i| i.modifiers), |(_, _, modifiers)| modifiers);
        // macOS may report a Control-primary press as a secondary press.
        let control_click = ui.ctx().os().is_mac() && press_modifiers.ctrl;
        let starts_comp = |response: &egui::Response| {
            response.drag_started_by(egui::PointerButton::Primary) || control_click && response.drag_started_by(egui::PointerButton::Secondary)
        };
        let mut resize = None;
        if let (Some(range), Some((left, right))) = (selected, span) {
            // Keep both handle hit areas usable when the selection is narrower than the handles.
            let middle = (left + right) * 0.5;
            for (name, x, center, edge, anchor) in [
                ("Resize selection start", left, left.min(middle - 6.0), range.start, range.end),
                ("Resize selection end", right, right.max(middle + 6.0), range.end, range.start),
            ] {
                if !lane.x_range().contains(x) {
                    continue;
                }
                let grip = Rect::from_center_size(pos2(center, lane.center().y), vec2(7.0, 16.0));
                let hit = grip.expand2(vec2(2.0, 4.0)).intersect(lane);
                let sense = Sense::click_and_drag().difference(Sense::focusable_noninteractive());
                let handle = ui.interact(hit, id.with(name), sense).on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
                handle.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, ui.is_enabled(), crate::localization::text(name)));
                painter.rect(grip, 2.0, t.selection_edge_inner, Stroke::new(1.0, t.selection_edge), egui::StrokeKind::Inside);
                if starts_comp(&handle) {
                    resize = Some((edge, anchor));
                } else if handle.clicked_by(egui::PointerButton::Primary) {
                    focus_after_click = Some(i);
                }
            }
        }
        if (resize.is_some() || drags && starts_comp(&resp))
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            let from = sample_at(&app.edit_layout.at_press(&app.engine).0, tl, p.x).max(0);
            request_take_focus(app, ui.ctx(), id);
            let main = track.active_playlist;
            let clips = pl.clips.iter().map(|c| c.id).collect();
            let anchor = resize.map_or_else(|| comp_drag_snap(&s, from, None, press_modifiers), |(_, anchor)| anchor);
            let resize_offset = resize.map(|(edge, _)| edge.saturating_sub(from));
            app.gesture = Some(Gesture::Comp {
                track: track.id,
                main,
                playlist: i,
                clips,
                from_x: Some(p.x),
                from,
                anchor,
                to: None,
                previewed: false,
                resize_offset,
            });
        }
        let primary = resp.clicked_by(egui::PointerButton::Primary);
        if primary || resp.clicked() {
            let at = resp.interact_pointer_pos().map_or(s.edit.selection.start, |p| sample_at(&s, tl, p.x)).max(0);
            let double = resp.double_clicked_by(egui::PointerButton::Primary);
            if primary && !double && !wanted.is_some_and(|span| span.contains(at)) {
                let hit = super::input::clip_at(track, at);
                let range = hit.map_or(Range::point(at), Clip::range);
                let origin = hit.and_then(|clip| origins.by_clip.get(&clip.id).copied());
                let _ = app.run("edit.select", json!({"tracks": [track.id.0], "start": range.start, "end": range.end, "exact": true}));
                app.edit_layout.comp_selection = None;
                if let Some(index) = origin {
                    select_take(app, track.id, index, range);
                    focus_after_click = Some(index);
                } else {
                    request_take_focus(app, ui.ctx(), id);
                }
            } else {
                let range = wanted.unwrap_or_else(|| pl.clips.iter().find(|c| c.range().contains(at)).map_or(Range::point(at), Clip::range));
                let ready = if double {
                    pl.clips.iter().map(|clip| clip.start).min().is_some_and(|start| promote_take(app, track.id, i, Range::new(start, pl.end())))
                } else {
                    // A take can have edit focus without providing the comp's material. Only skip
                    // a copy when the main playlist actually plays this take throughout the range.
                    let mut playing = track.clips().iter().filter(|clip| clip.range().overlaps(&range));
                    let already_used = playing.next().is_some_and(|clip| {
                        clip.start <= range.start
                            && clip.end() >= range.end
                            && origins.by_clip.get(&clip.id) == Some(&i)
                            && ops::comp_source(&s, clip.id).is_some_and(|donor| pl.clip(donor).is_some())
                    }) && playing.next().is_none();
                    already_used || promote_take(app, track.id, i, range)
                };
                if ready {
                    select_take(app, track.id, i, range);
                    focus_after_click = Some(i);
                } else {
                    focus_after_click = focused.map(|(index, _)| index);
                }
            }
        }
        let mut hints = vec![
            crate::localization::text("Click within the selection to use this take for the selected range"),
            crate::localization::text("Click outside the selection to select the comp clip at that time"),
            crate::localization::text("Double-click to copy the entire take to the main playlist"),
            crate::localization::text("While this take has focus, press Up or Down to use the same range from another take"),
            crate::localization::text("Drag either selection handle to apply the new range to the main playlist"),
        ];
        if drags {
            hints.insert(0, crate::localization::text("Drag across a take to use that part in the main playlist"));
        }
        resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(hints.join(". ")));
        y += LANE_H;
    }
    // A lane drawn later would otherwise surrender focus because the click was outside it.
    if let Some(index) = focus_after_click {
        request_take_focus(app, ui.ctx(), take_lane_id(app, track.id, index));
    }
}

/// The name of `track`'s view `v`.
pub(super) fn view_label(track: &Track, v: &str) -> String {
    match soundcraft_model::parse_auto_param(v) {
        Some(p) => param_label(track, &p),
        None => v.to_string(),
    }
}

/// What a lane automates. A plugin's knob goes by the name its window gives it (a hosted plugin's id for it is only a
/// number), the name first as the selector cuts off a long one; its id stands in when the plugin isn't there to ask.
pub(super) fn param_label(track: &Track, p: &AutoParam) -> String {
    if let AutoParam::Plugin { slot, param } = p
        && let Some(info) = track.plugin_at(*slot).and_then(|ins| crate::mix_window::plugin_info(&ins.plugin))
        && let Some(knob) = info.param(param)
    {
        let place = if *slot == soundcraft_model::INSTRUMENT_AUTO_SLOT {
            crate::localization::text("Instrument").to_string()
        } else {
            crate::localized_format!("Insert {letter}", letter = char::from(b'A'.saturating_add(*slot)))
        };
        return format!("{} · {place}", knob.name);
    }
    soundcraft_model::auto_param_label(p)
}

pub(super) fn view_menu(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    let id = track.id.0;
    let mut opts: Vec<&str> = Vec::new();
    if track.kind.is_midi() {
        opts.extend(["notes", "regions", "blocks"]);
    } else if track.kind.has_playlist() {
        opts.extend(["waveform", "blocks", "clip_gain", "playlists"]);
    }
    opts.extend(["volume", "pan"]);
    // A stereo track has a panner for each channel: `pan` is the left one's lane, `pan2` the right one's. The mix
    // doesn't pan a master fader or a VCA.
    if track.mixer.pan.len() > 1 && soundcraft_mix::has_pan_and_sends(track.kind) {
        opts.push("pan2");
    }
    opts.push("mute");
    for o in opts {
        if ui.selectable_label(track.view == o, crate::localization::text(&view_label(track, o))).clicked() {
            let _ = app.run("track.view", json!({"track": id, "view": o}));
        }
    }
    send_views(app, ui, track);
    for (slot, ins) in track.mixer.inserts.iter().enumerate() {
        let Some(ins) = ins else { continue };
        let Some(info) = crate::mix_window::plugin_info(&ins.plugin) else { continue };
        ui.menu_button(info.name, |ui| {
            // A hosted plugin can report hundreds of parameters; bound the list to the window.
            let max_h = (ui.ctx().content_rect().height() - 40.0).max(120.0);
            egui::ScrollArea::vertical().id_salt((id, slot)).max_height(max_h).show(ui, |ui| {
                for p in info.params.iter().filter(|p| p.automatable) {
                    let v = format!("plugin:{}:{}", (b'a' + slot as u8) as char, p.id);
                    if ui.button(p.name).clicked() {
                        let _ = app.run("track.view", json!({"track": id, "view": v}));
                    }
                }
            });
        });
    }
}

/// The lanes of the sends in use, each only where playback follows it: a send's pan is automated from mono to stereo,
/// and its mute on all routes but ambisonic ones.
fn send_views(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    if !track.kind.is_audio_path() || track.kind == TrackKind::Master {
        return;
    }
    let s = app.engine.session_arc();
    let from = soundcraft_mix::strip_processing_format(track, soundcraft_mix::main_channels(&s));
    for (letter, send) in ('a'..).zip(&track.mixer.sends) {
        let Some(soundcraft_model::Route::Bus(bus)) = send.as_ref().map(|x| &x.target) else { continue };
        let Some(to) = s.busses.iter().find(|b| b.id == *bus).map(|b| b.format) else { continue };
        let panned = from.channels() == 1 && to == soundcraft_model::ChannelFormat::Stereo;
        let gated = !from.is_ambisonic() && !to.is_ambisonic();
        ui.menu_button(crate::localized_format!("Send {letter}", letter = letter.to_ascii_uppercase()), |ui| {
            for (name, what, followed) in [("Level", "level", true), ("Pan", "pan", panned), ("Mute", "mute", gated)] {
                let view = format!("send_{letter}_{what}");
                if followed && ui.selectable_label(track.view == view, crate::localization::text(name)).clicked() {
                    let _ = app.run("track.view", json!({"track": track.id.0, "view": view}));
                }
            }
        });
    }
}

/// Height in points for each track in `targets` to fill the Edit window's track area, leaving
/// room for gutters, marker lanes, alternate playlists and the rows left out between targets (falling back to Zoom Toggle's default
/// height before the Edit window has been laid out).
fn fit_track_height(app: &SoundApp, targets: &[u64]) -> f32 {
    let e = &app.engine;
    let s = e.session();
    let l = &app.edit_layout;
    let view_h = if l.body != [0.0; 4] {
        super::track_area(s, super::layout::rect(l.body)).height()
    } else if l.timeline != [0.0; 4] {
        l.timeline[3] - l.timeline[1]
    } else {
        600.0
    };
    let shown: Vec<&Track> = s.tracks.iter().filter(|t| in_edit_window(s, t)).collect();
    let (above, below) = super::layout::gutters(s, &shown);
    let rows: Vec<(&Track, f32)> = shown.into_iter().zip(below).collect();
    let targeted = |t: &Track| targets.contains(&t.id.0);
    let (Some(first), Some(last)) = (rows.iter().position(|(t, _)| targeted(t)), rows.iter().rposition(|(t, _)| targeted(t))) else {
        return (view_h - super::layout::GUTTER).floor().clamp(16.0, f32::from(u16::MAX));
    };
    // The fit view starts at the first targeted row (see `height_menu`), so the gutter above the
    // first shown row counts only when that row is targeted. A row left out between two targets
    // keeps its height and its gutter, and the targets share what is left.
    let top = if first == 0 { above } else { 0.0 };
    let span = &rows[first..=last];
    let picked = span.iter().filter(|(t, _)| targeted(t)).count();
    let overhead: f32 = top
        + span
            .iter()
            .map(|(t, g)| {
                if targeted(t) { g + (super::layout::track_height(e, t) - e.shown_height(t).points()) } else { super::layout::track_height(e, t) + g }
            })
            .sum::<f32>();
    ((view_h - overhead) / picked as f32).floor().clamp(16.0, f32::from(u16::MAX))
}

/// The track height presets with the track's shown height marked, plus Fit to Window, for `id`
/// (and the rest of `selected` when `id` is selected); Alt adds every shown track, Alt+Shift
/// every selected one.
pub(crate) fn height_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, selected: &[TrackId]) {
    let current = app.engine.session().track(id).map(|t| app.engine.shown_height(t));
    let own: Vec<TrackId> = if selected.contains(&id) { selected.to_vec() } else { vec![id] };
    for h in TrackHeight::ALL {
        if ui.selectable_label(current == Some(h), crate::localization::text(h.label())).clicked() {
            let tracks = height_targets(app.engine.session(), ui.input(|i| i.modifiers), &own);
            let _ = app.run("track.height", json!({"tracks": tracks, "height": h.label()}));
            ui.close();
        }
    }
    ui.separator();
    if ui.selectable_label(matches!(current, Some(TrackHeight::Fit(_))), crate::localization::text("Fit to Window")).clicked() {
        let tracks = height_targets(app.engine.session(), ui.input(|i| i.modifiers), &own);
        let height = fit_track_height(app, &tracks);
        let s = app.engine.session();
        let first = s.tracks.iter().find(|t| in_edit_window(s, t) && tracks.contains(&t.id.0)).map(|t| t.id);
        // The fitted tracks are brought to the top of the view, which is what the height counts on.
        if app.run("track.height", json!({"tracks": tracks, "height": height, "fit": true})).is_ok() {
            app.edit_scroll_into_view = first.or(app.edit_scroll_into_view);
        }
        ui.close();
    }
}

/// The VCA Master that the tracks in `selection` follow: its fader, mute and solo act on them. The mixer asks no VCA for
/// a Master, a VCA or a Video track, so for those alone, and without a VCA Master, there is no menu.
fn vca_menu(app: &mut SoundApp, ui: &mut Ui, selection: &[u64]) {
    let s = app.engine.session();
    let vcas: Vec<(u64, String)> = s.tracks.iter().filter(|t| t.kind == TrackKind::Vca).map(|t| (t.id.0, t.name.clone())).collect();
    let follows = |t: &&Track| !matches!(t.kind, TrackKind::Master | TrackKind::Vca | TrackKind::Video) && selection.contains(&t.id.0);
    // A track still names the VCA Master it had when that one is deleted, and follows none then.
    let current = |t: &Track| t.mixer.vca.filter(|id| vcas.iter().any(|(vca, _)| vca == id));
    let followers: Vec<(u64, Option<u64>)> = s.tracks.iter().filter(follows).map(|t| (t.id.0, current(t))).collect();
    if followers.is_empty() || vcas.is_empty() {
        return;
    }
    ui.menu_button(crate::localization::text("Assign to VCA"), |ui| {
        let none = (None, crate::localization::text("None").to_owned());
        for (vca, name) in std::iter::once(none).chain(vcas.into_iter().map(|(vca, name)| (Some(vca), name))) {
            if ui.selectable_label(followers.iter().all(|(_, current)| *current == vca), name).clicked() {
                let tracks: Vec<u64> = followers.iter().map(|(track, _)| *track).collect();
                let _ = app.run("track.vca", json!({"tracks": tracks, "vca": vca}));
            }
        }
    });
}

/// Whether the track right-click menu's item for `cmd` is enabled for `selection`: greyed out, as
/// in the Track menu, while it waits for the take being recorded, so Delete asks nothing it can't do.
pub(crate) fn track_menu_item_enabled(app: &SoundApp, cmd: &str, selection: &[u64]) -> bool {
    !app.engine.blocked_while_recording(cmd)
        && (cmd != "track.merge_to_stereo" || soundcraft_engine::cmd::can_merge_to_stereo(app.engine.session(), selection))
}

/// The outputs a headphone mix of the tracks in `selection` can go to: every output path but the main one. Not on a
/// selection of tracks that have no sound of their own.
fn headphone_mix_menu(app: &mut SoundApp, ui: &mut Ui, selection: &[u64]) {
    let s = app.engine.session();
    let has_sound = |t: &Track| match t.kind {
        TrackKind::Midi => t.instrument.is_some(),
        kind => !matches!(kind, TrackKind::Master | TrackKind::Vca | TrackKind::Video | TrackKind::BasicFolder),
    };
    if !s.tracks.iter().any(|t| selection.contains(&t.id.0) && has_sound(t)) {
        return;
    }
    let outputs: Vec<String> = s.outputs.iter().skip(1).map(|path| path.name.clone()).collect();
    let label = crate::localization::text("Headphone Mix");
    if outputs.is_empty() {
        ui.add_enabled(false, egui::Button::new(label))
            .on_disabled_hover_text(crate::localization::text("Make an output path for the headphones first, in Setup > I/O"));
        return;
    }
    let menu = ui.menu_button(label, |ui| {
        egui::ScrollArea::vertical().id_salt("headphone-mix-outputs").max_height(420.0).show(ui, |ui| {
            for output in &outputs {
                let shown = crate::mix_window::output_name(app, &soundcraft_model::Route::Hardware(output.clone()));
                if ui.button(shown).clicked() {
                    let _ = app.run("mix.headphone_mix", json!({"tracks": selection, "output": output}));
                    ui.close();
                }
            }
        });
    });
    ui.ctx().accesskit_node_builder(menu.response.id, |node| node.set_expanded(menu.inner.is_some()));
}

/// A track's right-click menu. `opener` is the control it was opened from, which takes the keyboard focus back when
/// a dialog this menu opens closes.
pub(crate) fn track_context_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, opener: egui::Id) {
    let selected = app.engine.session().edit.selected_tracks.clone();
    track_context_menu_among(app, ui, id, opener, &selected);
}

/// [`track_context_menu`] acting on the tracks `selected` when it is opened on one of them.
pub(crate) fn track_context_menu_among(app: &mut SoundApp, ui: &mut Ui, id: TrackId, opener: egui::Id, selected: &[TrackId]) {
    let items: [(&str, &str); 11] = [
        ("Rename...", "ui.rename_track"),
        ("Duplicate...", "track.duplicate"),
        ("Make Inactive", "track.make_inactive"),
        ("Hide", "track.hide"),
        ("Delete", "track.delete"),
        ("Split into Mono", "track.split_into_mono"),
        ("Merge into Stereo", "track.merge_to_stereo"),
        ("Commit...", "track.commit"),
        ("Freeze", "track.freeze"),
        ("Move to New Folder...", "track.move_to_new_folder"),
        ("Group...", "track.group"),
    ];
    let selection: Vec<u64> = if selected.contains(&id) { selected.iter().map(|track| track.0).collect() } else { vec![id.0] };
    for (label, cmd) in items {
        let label = if cmd == "track.make_inactive" {
            crate::menus::track_activation_label(app.engine.session(), selection.iter().copied().map(TrackId))
        } else if cmd == "track.freeze" && soundcraft_engine::freeze::with_value(&app.engine, json!({"tracks": selection}))["value"] == false {
            "Unfreeze"
        } else {
            label
        };
        let on = track_menu_item_enabled(app, cmd, &selection);
        if ui.add_enabled(on, egui::Button::new(label)).clicked() {
            if cmd == "ui.rename_track" {
                let name = app.engine.session().track(id).map(|t| t.name.clone()).unwrap_or_default();
                app.dialogs.open_rename_track(id, &name);
                app.dialogs.return_focus_to(opener);
            } else if cmd == "track.freeze" {
                crate::freeze::start(app, json!({"tracks": selection}));
            } else if cmd == "track.group" {
                // The "…" promises a dialog, as Cmd+G opens: the group is made only on its OK.
                let tracks: Vec<TrackId> = selection.iter().copied().map(TrackId).collect();
                app.dialogs.open_group(&app.engine, &tracks);
                app.dialogs.return_focus_to(opener);
            } else if cmd == "track.delete" {
                if app.dialogs.open_delete_tracks(&app.engine, selection.iter().map(|&t| TrackId(t)).collect()) {
                    app.dialogs.return_focus_to(opener);
                }
            } else {
                app.run_chosen(cmd, json!({"tracks": selection}));
            }
        }
        // After the single-track Rename, which stays the first item a keyboard-opened menu focuses.
        if cmd == "ui.rename_track" {
            crate::batch_rename::context_menu(app, ui, id, opener, selected);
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
    vca_menu(app, ui, &selection);
    headphone_mix_menu(app, ui, &selection);
    // Only the track clicked: the command has one target, and the selection stays as it is.
    if ui.button(crate::localization::text("Scroll Into View")).clicked() {
        let _ = app.run("view.scroll_into_view", json!({"track": id.0}));
    }
    ui.separator();
    ui.menu_button(crate::localization::text("Track Height"), |ui| height_menu(app, ui, id, selected));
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
mod comp_tests {
    use super::*;

    #[test]
    fn comp_workflow_steps_through_short_and_full_takes() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let (track, original) = engine
            .session()
            .tracks
            .iter()
            .find_map(|track| track.clips().iter().find(|clip| clip.source().is_some() && clip.length > 8).map(|clip| (track.id, clip.clone())))
            .unwrap();
        let range = Range::new(original.start + 1, original.end() - 1);
        let s = engine.session_mut();
        let mut ids = Vec::new();
        for name in ["Take 1", "Incomplete", "Take 3"] {
            let mut donor = original.clone();
            donor.id = s.new_clip_id();
            ids.push(donor.id);
            if name == "Incomplete" {
                donor.trim_start_to(original.start + original.length / 2);
            }
            let mut take = Playlist::new(name);
            take.clips.push(donor);
            s.track_mut(track).unwrap().playlists.push(take);
        }
        engine.execute("edit.select", &json!({"tracks": [track.0], "start": range.start, "end": range.end, "exact": true})).unwrap();
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        promote_take(&mut app, track, 1, range);
        let s = app.engine.session();
        let t = s.track(track).unwrap();
        let clips: Vec<_> = t.clips().iter().collect();
        let first = t.clips().iter().find(|clip| clip.range() == range).unwrap();
        let origins = CompOrigins::visible(s, t, &clips);
        assert_eq!(origins.by_clip.get(&first.id), Some(&1), "the direct donor wins even when another lane uses the same source");
        assert_eq!(focused_take(&app, s, t, &origins), Some((1, range)));
        let next = neighboring_take(t, 1, range, false).unwrap();
        assert_eq!(next, 2);
        promote_take(&mut app, track, next, range);
        let s = app.engine.session();
        let t = s.track(track).unwrap();
        assert_eq!(ops::comp_source(s, t.clips().iter().find(|clip| clip.start == range.start).unwrap().id), Some(ids[0]));
        let next = neighboring_take(t, next, range, false).unwrap();
        assert_eq!(next, 3);
        promote_take(&mut app, track, next, range);
        let s = app.engine.session();
        let track = s.track(track).unwrap();
        let after = track.clips().iter().find(|clip| clip.range() == range).unwrap();
        assert_eq!(ops::comp_source(s, after.id), Some(ids[2]));
        assert_eq!(track.playlists[1].clips[0].id, ids[0]);
        assert_eq!(track.playlists[3].clips[0].id, ids[2]);
    }
}
