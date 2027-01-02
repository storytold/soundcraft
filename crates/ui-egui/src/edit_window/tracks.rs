use super::automation::draw_automation;
use super::clips::{
    ClipCut, ClipLane, GridLines, clip_cuts, clip_rect, draw_clip_background, draw_live_midi_take, draw_live_take, draw_strip_silence,
    trim_lane_preview,
};
use super::drag::move_lane_preview;
use super::header::{header_column, insert_list_columns, playlist_items, timebase_items, track_header};
use super::input::{lane_interaction, snap};
use super::layout::{Column, GUTTER, LANE_H, STRIP_W, is_insert_column, lane_rect, sample_at, x_of};
use super::track_markers::{marker_lane, marker_lane_height};
use super::{
    Align2, AutoParam, Clip, Gesture, Pos2, Range, Rect, Sense, Session, SoundApp, Stroke, Tokens, Tool, Track, TrackHeight, TrackId, TrackKind, Ui,
    json, ops, pos2, regular, rgb, vec2,
};
use crate::controls::EditorUi as _;
use soundcraft_model::TrackPlugins;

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

/// How far each enclosing folder moves a nested track's header in: the width of the folder's own strip.
const NEST_STEP: f32 = STRIP_W;
const LEGACY_NEST_BAND_W: f32 = 3.0;
const LEGACY_NEST_BANDS: usize = 3;

pub(super) fn timeline_folder_color(s: &Session, track: &Track) -> Option<[u8; 3]> {
    if track.is_folder() {
        Some(track.color)
    } else {
        track.folder.and_then(|id| s.track(id)).filter(|folder| folder.is_folder()).map(|folder| folder.color)
    }
}

/// Width of the line in each enclosing folder's colour, running down from its strip beside everything inside it.
const NEST_LINE_W: f32 = 2.0;

/// Folder levels that move a header in; deeper tracks stay at that step.
const NEST_BANDS: usize = 6;

/// The colours of the outermost folders a track sits in, outermost first, at most [`NEST_BANDS`]:
/// one line each, left of the track's colour strip, where that folder's own strip starts.
fn nest_bands(s: &Session, track: &Track, folder_spacing: bool) -> Vec<[u8; 3]> {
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
    colors.truncate(if folder_spacing { NEST_BANDS } else { LEGACY_NEST_BANDS });
    colors
}

/// How far a track's header moves in for the folders it sits in.
pub(super) fn nest_inset(s: &Session, track: &Track, folder_spacing: bool) -> f32 {
    if folder_spacing { nest_bands(s, track, true).len() as f32 * NEST_STEP } else { 0.0 }
}

/// The former layout stepped the name separately from the narrower colour bands.
pub(super) fn legacy_name_inset(s: &Session, track: &Track) -> f32 {
    let mut current = track.folder;
    let mut depth = 0;
    while let Some(folder) = current.and_then(|id| s.track(id))
        && depth < 6
    {
        depth += 1;
        current = folder.folder;
    }
    depth as f32 * 10.0
}

/// The part of the header `head` that is the track's own: right of its folder lines.
pub(super) fn own_head(s: &Session, track: &Track, head: Rect, folder_spacing: bool) -> Rect {
    head.with_min_x(head.min.x + nest_inset(s, track, folder_spacing))
}

/// Where a track header's colour strip sits: at the left of its own part.
pub(super) fn strip_rect(s: &Session, track: &Track, head: Rect, folder_spacing: bool) -> Rect {
    let x = if folder_spacing {
        own_head(s, track, head, true).min.x
    } else {
        head.min.x + nest_bands(s, track, false).len() as f32 * LEGACY_NEST_BAND_W
    };
    Rect::from_min_size(pos2(x, head.min.y), vec2(STRIP_W, head.height()))
}

/// Paint the space left of a nested track's header with a line for each of its folders, over the gutter below too so the
/// lines run on unbroken.
fn paint_nesting(ui: &Ui, s: &Session, track: &Track, head: Rect, folder_spacing: bool) {
    let bands = nest_bands(s, track, folder_spacing);
    if !folder_spacing {
        for (i, color) in bands.into_iter().enumerate() {
            let band = Rect::from_min_size(pos2(head.min.x + i as f32 * LEGACY_NEST_BAND_W, head.min.y), vec2(LEGACY_NEST_BAND_W, head.height()));
            ui.painter().rect_filled(band, 0.0, rgb(color));
            ui.painter().vline(band.max.x - 0.5, head.y_range(), Stroke::new(1.0, Tokens::current().border));
        }
        return;
    }
    if bands.is_empty() {
        return;
    }
    let space = head.with_max_x(head.min.x + bands.len() as f32 * NEST_STEP).with_max_y(head.max.y + GUTTER);
    ui.painter().rect_filled(space, 0.0, Tokens::current().window_bg);
    for (i, color) in bands.into_iter().enumerate() {
        let line = Rect::from_min_size(pos2(head.min.x + i as f32 * NEST_STEP, space.min.y), vec2(NEST_LINE_W, space.height()));
        ui.painter().rect_filled(line, 0.0, rgb(color));
    }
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

/// How much darker than its lane the line between two channels is.
const CHANNEL_DIVIDER_SHADE: f32 = -0.4;
/// The least height of a channel's part of the lane that still gets lines around it.
const MIN_DIVIDED_CHANNEL_H: f32 = 6.0;

/// Where an audio track's lane has a line between two channels: where its clips' waveforms divide, in the views that
/// show them. None in a lane too low to tell the channels apart.
fn channel_dividers(track: &Track, lane: Rect) -> impl Iterator<Item = f32> {
    let waveforms = track.kind == TrackKind::Audio && matches!(track.view.as_str(), "waveform" | "clip_gain" | "playlists");
    let n = if waveforms { track.channels().max(1) } else { 1 };
    // A clip's body is a point inside the lane at the top and bottom.
    let body = lane.shrink2(vec2(0.0, 1.0));
    let h = body.height() / n as f32;
    (1..n).filter(move |_| h >= MIN_DIVIDED_CHANNEL_H).map(move |k| body.min.y + h * k as f32)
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
    let head_bg = crate::theme::track_header_background(track.color, selected, app.ui.track_tint);
    let head_bg = crate::look::shade_surface(head_bg, app.surface_brightness().tcp);
    let appearance = &app.ui.waveform_appearance;
    let values = appearance.appearance();
    let lane_bg = appearance.track_timeline_background(t.playlist_bg, Some(track.color), timeline_folder_color(&s, track));
    let grid_style = values.map(|values| values.grid(crate::look::uses_preset_grid(app)));
    let mut x = head.max.x;
    let list = app.ui.insert_slots == crate::mix_window::InsertLayout::List;
    let mut inserts = cols.iter().filter(|c| list && is_insert_column(c.0)).count();
    for &(col, _, _, w) in cols {
        if list && is_insert_column(col) {
            // One list over all the insert columns, drawn with the first.
            if inserts > 0 {
                let columns = Rect::from_min_size(pos2(x, row.min.y), vec2(w * inserts as f32, row.height()));
                insert_list_columns(app, ui, track, inserts, columns);
            }
            inserts = 0;
            x += w;
            continue;
        }
        header_column(app, ui, track, col, Rect::from_min_size(pos2(x, row.min.y), vec2(w, row.height())));
        x += w;
    }
    // A line at the left of each column, under its title's.
    let mut x = head.max.x;
    for (i, &(col, _, _, w)) in cols.iter().enumerate() {
        // One insert list spans its columns, with no lines inside it.
        let in_list = list && is_insert_column(col) && i > 0 && is_insert_column(cols[i - 1].0);
        if !in_list {
            ui.painter().vline(x + 0.5, row.y_range(), Stroke::new(1.0, t.column_line));
        }
        x += w;
    }
    let main_h = app.engine.shown_height(track).points();
    let lane = lane_rect(&s, track, row, tl);
    let bounds = lane.intersect(ui.clip_rect());
    let spans = (track.is_folder() && !track.folder_open).then(|| cached_folder_spans(app, ui.ctx(), &s));
    let members = spans.as_ref().and_then(|spans| spans.get(&id)).map_or(&[][..], Vec::as_slice);
    let folder = track.is_folder().then(|| {
        let view = Range::new(sample_at(&s, tl, bounds.left()), sample_at(&s, tl, bounds.right()));
        (fit_folder_preview(&s, members, view, lane, bounds), view)
    });

    let folder_spacing = app.ui.theme_adjustments.folder_indentation_and_spacing;
    let strip = strip_rect(&s, track, head, folder_spacing);
    ui.painter().rect_filled(head, 0.0, head_bg);
    ui.painter().rect_filled(strip, 0.0, rgb(track.color));
    if folder_spacing {
        ui.painter().hline(head.min.x..=tl.min.x, row.max.y + 0.5, Stroke::new(1.0, t.column_line));
        paint_nesting(ui, &s, track, head, true);
        ui.painter().hline(tl.min.x..=tl.max.x, row.max.y + 0.5, Stroke::new(1.0, t.border));
    } else {
        paint_nesting(ui, &s, track, head, false);
        ui.painter().hline(head.min.x..=tl.max.x, row.max.y + 0.5, Stroke::new(1.0, t.border));
    }
    ui.painter().hline(strip.max.x..=head.max.x, head.min.y + 0.5, Stroke::new(1.0, t.edge_light));
    if track.is_folder() {
        paint_folder_shape(ui, own_head(&s, track, head, folder_spacing), strip.max.x, head_bg);
    }
    let omitted_rows = folder.as_ref().map_or(0, |(preview, _)| preview.omitted.len());
    track_header(app, ui, track, head, selected, head_bg, omitted_rows);
    // Lane.
    ui.painter().vline(tl.min.x - 0.5, row.y_range(), Stroke::new(1.0, t.border));
    let painter = ui.painter().with_clip_rect(bounds);
    painter.rect_filled(lane, 0.0, lane_bg);
    let s = app.engine.session_arc();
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
    let clip_spans = || {
        clips.iter().map(|c| {
            let r = clip_rect(&s, tl, lane, c);
            (r.min.x, r.max.x)
        })
    };
    // Beside the clips only: a see-through clip may have fewer channels than its track.
    let divider = Stroke::new(1.0, crate::widgets::shade(lane_bg, CHANNEL_DIVIDER_SHADE));
    for y in channel_dividers(track, lane) {
        for (x0, x1) in spans_beside((lane.min.x, lane.max.x), clip_spans()) {
            painter.hline(x0..=x1, y, divider);
        }
    }
    if track.is_folder() {
        grid.draw(&painter, lane, &[], grid_style, lane_bg, 1.0);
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
    let cut_of = clip_cuts(&clips);
    // Empty lane inside the time selection gets a neutral veil; clips draw over it in their own
    // selected colours.
    if let Some(span) = selection_span(app, &s, track, tl, lane) {
        draw_selection_veil(&painter, &t, lane, span, clip_spans());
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
    let show_playlists = track.view == "playlists";
    let playlist_name = if show_playlists { track.playlist().map(|playlist| playlist.name.as_str()) } else { None };
    let drawings: Vec<_> = drawn.iter().map(|clip| draw_clip_background(&lane_clips, clip, cut_of(clip), auto_view.is_some())).collect();
    let promoted = usize::from(drawn.last().is_some_and(|clip| Some(clip.id) == on_top));
    let ordered = drawings.len() - promoted;
    if !track.is_folder() {
        let opacity = app.ui.waveform_appearance.clip_grid_opacity();
        let coverage: Vec<_> = drawings.iter().filter(|_| opacity < 1.0).map(|drawing| drawing.span()).collect();
        grid.draw(&painter, lane, &coverage, grid_style, lane_bg, opacity);
    }
    for (i, (clip, drawing)) in drawn.iter().zip(&drawings).enumerate() {
        let start = i + 1;
        let ordered_end = ordered.max(start);
        let nearby = drawings[start..ordered_end].iter().take_while(|next| !sorted || next.span().0 < drawing.span().1);
        drawing.draw_content_below(&lane_clips, clip, nearby.chain(&drawings[ordered_end..]));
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
            draw_clip_background(&ghost_lane, clip, ClipCut::default(), auto_view.is_some()).draw_content(&ghost_lane, clip);
        }
    }
    if let Some(p) = super::automation::shown_automation(track) {
        let preview = match &app.gesture {
            Some(crate::Gesture::Pencil { track: id, points }) if *id == track.id && !points.is_empty() => {
                Some(super::automation::preview_stroke(track, &p, points))
            }
            Some(crate::Gesture::TrimAutomation { track: id, param, range, delta, .. }) if *id == track.id && *param == p => {
                soundcraft_engine::cmd::trimmed_automation(track, param, *range, *delta)
            }
            _ => None,
        };
        draw_automation(&painter, &s, track, &p, tl, lane, preview.as_ref());
    }
    // The time selection's edge on this track, over the clips (see `draw_clip` for their colours).
    if let Some(span) = selection_span(app, &s, track, tl, lane) {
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
        marker_lane(app, ui, track, Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + marker_h)), tl, grid);
    }
    if show_playlists {
        playlist_lanes(app, ui, track, row, main_h + marker_h, tl, grid);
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

/// The parts of the x range `a..b` that `clips` (x ranges, in any order) leave empty.
pub(super) fn spans_beside((a, b): (f32, f32), clips: impl Iterator<Item = (f32, f32)>) -> Vec<(f32, f32)> {
    let mut spans: Vec<(f32, f32)> = clips.filter(|&(c0, c1)| c1 > a && c0 < b).collect();
    spans.sort_by(|p, q| p.0.total_cmp(&q.0));
    let mut empty = Vec::new();
    let mut x = a;
    for (c0, c1) in spans.into_iter().chain(std::iter::once((b, b))) {
        let end = c0.min(b);
        if end > x {
            empty.push((x, end));
        }
        x = x.max(c1);
    }
    empty
}

/// The neutral veil over the empty lane inside the selection. It leaves out the clips' spans
/// (`clips`, as x ranges), so it never tints a clip drawn with transparency.
fn draw_selection_veil(painter: &egui::Painter, t: &Tokens, lane: Rect, (x0, x1): (f32, f32), clips: impl Iterator<Item = (f32, f32)>) {
    for (a, b) in spans_beside((x0.max(lane.min.x), x1.min(lane.max.x)), clips) {
        painter.rect_filled(Rect::from_x_y_ranges(a..=b, lane.y_range()), 0.0, t.selection_veil);
    }
}

/// Alternate playlists as lanes under the main one; dragging across one, or clicking a clip, promotes that part (comping).
fn playlist_lanes(app: &mut SoundApp, ui: &mut Ui, track: &Track, row: Rect, main_h: f32, tl: Rect, grid: &GridLines) {
    let t = Tokens::current();
    let s = app.engine.session_arc();
    let mut y = row.min.y + main_h;
    let drags = matches!(s.edit.tool, Tool::Smart | Tool::Selector | Tool::Grabber) && !app.edit_layout.middle_pan_frame;
    let source = match app.gesture {
        Some(Gesture::Comp { track: from, playlist, to: Some(_), .. }) if from == track.id => Some(playlist),
        _ => None,
    };
    for (i, pl) in track.playlists.iter().enumerate() {
        if i == track.active_playlist {
            continue;
        }
        let lane = Rect::from_min_max(pos2(tl.min.x, y), pos2(tl.max.x, y + LANE_H));
        let appearance = &app.ui.waveform_appearance;
        let values = appearance.appearance();
        let backdrop = appearance.track_timeline_background(t.playlist_lane, Some(track.color), timeline_folder_color(&s, track));
        let grid_style = values.map(|values| values.grid(crate::look::uses_preset_grid(app)));
        ui.painter().rect_filled(lane, 0.0, backdrop);
        // A file dragged in from outside and released on an alternate lane lands on its track's active playlist.
        app.file_drops.alternate_lane(track, lane);
        let (name_x, name_ink) = if app.ui.theme_adjustments.folder_indentation_and_spacing {
            (strip_rect(&s, track, row, true).max.x + 2.0, t.text)
        } else {
            (row.min.x + 16.0, t.text_dim)
        };
        ui.painter().text(pos2(name_x, lane.center().y), Align2::LEFT_CENTER, &pl.name, regular(10.5), name_ink);
        let painter = ui.painter().with_clip_rect(lane.intersect(ui.clip_rect()));
        app.edit_layout.marker_lines.draw(&painter, lane);
        let sorted = pl.clips.is_sorted_by_key(|c| c.start);
        let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
        let cut_of = clip_cuts(&pl.clips);
        // The selection shows on every lane of a selected track: clicking inside it here promotes
        // that range of this take. During a drag, the other takes are greyed out.
        let other = source.is_some_and(|from| from != i);
        let span = selection_span(app, &s, track, tl, lane).filter(|_| !other);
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
        let clip_lane = ClipLane { app, painter: &painter, s: &s, track, clips: &clips, on_top: None, sorted, tl, lane, backdrop };
        // Alternate lanes use their existing playlist slots; the main lane keeps its track ID.
        let clip_list = ui.scope_id().with(("timeline_clips", track.id.0, i));
        let drawings: Vec<_> = clips
            .iter()
            .copied()
            .filter(|c| c.range().overlaps(&view))
            .map(|clip| (clip, draw_clip_background(&clip_lane, clip, cut_of(clip), other)))
            .collect();
        if s.edit.grid_lines {
            let opacity = app.ui.waveform_appearance.clip_grid_opacity();
            let coverage: Vec<_> = drawings.iter().filter(|_| opacity < 1.0).map(|(_, drawing)| drawing.span()).collect();
            grid.draw(&painter, lane, &coverage, grid_style, backdrop, opacity);
        }
        for (i, (clip, drawing)) in drawings.iter().enumerate() {
            let nearby = drawings[i + 1..].iter().map(|(_, drawing)| drawing).take_while(|next| !sorted || next.span().0 < drawing.span().1);
            drawing.draw_content_below(&clip_lane, clip, nearby);
            super::clips::describe_settled_clip(&clip_lane, ui, clip_list, Some(&pl.name), clip);
        }
        if let Some(span) = span {
            draw_selection_edge(&painter, &t, lane, span);
        }
        let resp = ui.interact(lane, ui.scope_id().with(("pl_lane", track.id.0, i)), Sense::click_and_drag());
        resp.widget_info(|| {
            let name = crate::localized_format!("{playlist}, alternate playlist of {track}", playlist = pl.name, track = track.name);
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name)
        });
        if resp.has_focus() {
            crate::widgets::focus_ring(&painter, lane.shrink(3.0));
        }
        if drags && resp.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
        }
        if drags
            && resp.drag_started_by(egui::PointerButton::Primary)
            && let Some(p) = ui.input(|i| i.pointer.press_origin())
        {
            let from = sample_at(&app.edit_layout.at_press(&app.engine).0, tl, p.x).max(0);
            let (main, clips, anchor) = (track.active_playlist, pl.clips.iter().map(|c| c.id).collect(), snap(&s, from));
            app.gesture = Some(Gesture::Comp { track: track.id, main, playlist: i, clips, from_x: Some(p.x), from, anchor, to: None });
        }
        if resp.clicked() {
            let sel = s.edit.selection;
            // Pressed from the keyboard, the lane acts at the edit selection.
            let at = resp.interact_pointer_pos().map_or(sel.start, |p| sample_at(&s, tl, p.x));
            let (start, end) = if !sel.is_empty() && sel.contains(at) {
                (sel.start, sel.end)
            } else {
                // With no clip there, the command changes nothing and says so.
                pl.clips.iter().find(|c| c.range().contains(at)).map_or((at, at.saturating_add(1)), |c| (c.start, c.end()))
            };
            let _ = app.run("track.playlist_promote", json!({"track": track.id.0, "playlist": i, "start": start, "end": end}));
        }
        let mut hints = vec![crate::localization::text("Click a take (or the selection) to promote it to the main playlist")];
        if drags {
            hints.insert(0, crate::localization::text("Drag across a take to use that part in the main playlist"));
        }
        resp.ctx.accesskit_node_builder(resp.id, |node| node.set_description(hints.join(". ")));
        resp.on_hover_ui(|ui| {
            for hint in hints {
                ui.label(hint);
            }
        });
        y += LANE_H;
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
        if ui.choice(track.view == o, crate::localization::text(&view_label(track, o))).clicked() {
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
                    if ui.action(p.name).clicked() {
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
                if followed && ui.choice(track.view == view, crate::localization::text(name)).clicked() {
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
        super::track_area(app, super::layout::rect(l.body)).height()
    } else if l.timeline != [0.0; 4] {
        l.timeline[3] - l.timeline[1]
    } else {
        600.0
    };
    let shown: Vec<&Track> = s.tracks.iter().filter(|t| in_edit_window(s, t)).collect();
    let (above, below) = super::layout::gutters(s, &shown, app.ui.theme_adjustments.folder_indentation_and_spacing);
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
        if ui.choice(current == Some(h), crate::localization::text(h.label())).clicked() {
            let tracks = height_targets(app.engine.session(), ui.input(|i| i.modifiers), &own);
            let _ = app.run("track.height", json!({"tracks": tracks, "height": h.label()}));
            ui.close();
        }
    }
    ui.rule();
    if ui.choice(matches!(current, Some(TrackHeight::Fit(_))), crate::localization::text("Fit to Window")).clicked() {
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
            if ui.choice(followers.iter().all(|(_, current)| *current == vca), name).clicked() {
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
        ui.add_enabled(false, crate::controls::Action::new(label))
            .on_disabled_hover_text(crate::localization::text("Make an output path for the headphones first, in Setup > I/O"));
        return;
    }
    let menu = ui.menu_button(label, |ui| {
        egui::ScrollArea::vertical().id_salt("headphone-mix-outputs").max_height(420.0).show(ui, |ui| {
            for output in &outputs {
                let shown = crate::mix_window::output_name(app, &soundcraft_model::Route::Hardware(output.clone()));
                if ui.action(shown).clicked() {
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
        if ui.add_enabled(on, crate::controls::Action::new(label)).clicked() {
            if cmd == "track.duplicate" {
                if app.dialogs.open_duplicate_tracks(&app.engine, selection.iter().copied().map(TrackId).collect()) {
                    app.dialogs.return_focus_to(opener);
                }
                continue;
            }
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
            } else if cmd == "track.commit" && app.dialogs.open_commit(&app.engine, cmd, selection.iter().map(|&t| TrackId(t)).collect()) {
                app.dialogs.return_focus_to(opener);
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
                if ui.action(name).clicked() {
                    let _ = app.run("track.move_to_folder", json!({"tracks": selection, "folder": folder}));
                }
            }
        });
    }
    if app.engine.session().track(id).is_some_and(|track| track.folder.is_some())
        && ui.action(crate::localization::text("Remove from Folder")).clicked()
    {
        let _ = app.run("track.remove_from_folder", json!({"tracks": selection}));
    }
    vca_menu(app, ui, &selection);
    headphone_mix_menu(app, ui, &selection);
    crate::track_presets::name_menu(app, ui, id, opener, &selection);
    // Only the track clicked: the command has one target, and the selection stays as it is.
    if ui.action(crate::localization::text("Scroll Into View")).clicked() {
        let _ = app.run("view.scroll_into_view", json!({"track": id.0}));
    }
    ui.rule();
    ui.menu_button(crate::localization::text("Track Height"), |ui| height_menu(app, ui, id, selected));
    // What a short header has no room for, for the track clicked, as in its header.
    let s = app.engine.session_arc();
    if let Some(track) = s.track(id) {
        if !track.is_folder() {
            ui.menu_button(crate::localization::text("Playlists"), |ui| playlist_items(app, ui, track));
        }
        if track.kind != TrackKind::BasicFolder {
            ui.menu_button(crate::localization::text("Track View"), |ui| view_menu(app, ui, track));
        }
        if track.kind.has_playlist() {
            ui.menu_button(crate::localization::text("Timebase"), |ui| timebase_items(app, ui, track));
        }
    }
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
mod duplicate_tracks_tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn track_context_duplicate_preserves_the_clicked_track_or_multiselection() {
        for (clicked, expected) in [("Kick", vec!["Kick", "Snare"]), ("Bass", vec!["Bass"])] {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
            app.run("edit.select", json!({"tracks": ["Kick", "Snare"]})).unwrap();
            let id = app.engine.session().track_by_name(clicked).unwrap().id;
            let before = app.engine.session_arc();
            let expected: Vec<_> = expected.into_iter().map(|name| before.track_by_name(name).unwrap().id).collect();
            let opener = egui::Id::unique("context-menu-duplicate");
            let mut h = Harness::builder()
                .with_context_setup(|ctx| {
                    crate::framework::install_headless(ctx);
                    crate::fonts::install(ctx, false);
                })
                .build_ui_state(
                    move |ui, app| {
                        let (_, rect) = ui.allocate_space(vec2(80.0, 20.0));
                        ui.interact(rect, opener, Sense::click());
                        track_context_menu(app, ui, id, opener);
                        crate::dialogs::show(app, ui);
                    },
                    app,
                );
            h.run_steps(3);
            h.get_by_role_and_label(Role::Button, "Duplicate...").click();
            h.run_steps(2);
            let Some(crate::dialogs::Dialog::DuplicateTracks { tracks, .. }) = h.state().dialogs.open.as_ref() else {
                panic!("expected the Duplicate Tracks dialog");
            };
            assert_eq!(tracks, &expected);
            assert!(!h.ctx.memory(|m| m.has_focus(opener)));
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open_name(), None);
            assert!(h.ctx.memory(|m| m.has_focus(opener)));
            assert_eq!(h.state().engine.session(), before.as_ref());
        }
    }
}
