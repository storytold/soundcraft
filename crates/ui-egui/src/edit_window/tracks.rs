use super::automation::draw_automation;
use super::clips::{ClipLane, GridLines, clip_cuts, clip_rect, draw_clip, draw_live_take, draw_strip_silence};
use super::header::{header_column, track_header};
use super::input::lane_interaction;
use super::layout::{Column, LANE_H, STRIP_W, lane_rect, sample_at, x_of};
use super::{
    Align2, AutoParam, Range, Rect, Sense, Session, SoundApp, Stroke, Tokens, Track, TrackHeight, TrackId, TrackKind, Ui, json, ops, pos2, regular,
    rgb, vec2,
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
    ui.painter().rect_filled(Rect::from_min_size(head.min, vec2(STRIP_W, head.height())), 0.0, rgb(track.color));
    ui.painter().line_segment([pos2(head.min.x, row.max.y + 0.5), pos2(tl.max.x, row.max.y + 0.5)], Stroke::new(1.0, t.border));
    ui.painter().hline(head.min.x + STRIP_W..=head.max.x, head.min.y + 0.5, Stroke::new(1.0, t.edge_light));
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
    let auto_view = AutoParam::parse(&track.view);
    let sorted = track.clips().is_sorted_by_key(|c| c.start);
    let cut_of = clip_cuts(track.clips());
    // Empty lane inside the time selection gets a neutral veil; clips draw over it in their own
    // selected colours.
    if let Some(span) = selection_span(&s, track, tl, lane) {
        draw_selection_veil(
            &painter,
            &t,
            lane,
            span,
            track.clips().iter().map(|c| {
                let r = clip_rect(&s, tl, lane, c);
                (r.min.x, r.max.x)
            }),
        );
    }
    for clip in track.clips() {
        if !clip.range().overlaps(&view) {
            continue;
        }
        draw_clip(&ClipLane { app, painter: &painter, s: &s, track, sorted, tl, lane, backdrop: lane_bg }, clip, cut_of(clip), auto_view.is_some());
    }
    draw_live_take(app, &painter, &s, track, tl, lane);
    crate::video_track::draw_lane(app, &painter, &s, track, tl, lane);
    if s.edit.grid_lines {
        grid.draw(&painter, lane);
    }
    if let Some(p) = &auto_view {
        draw_automation(&painter, &s, track, p, tl, lane);
    }
    if track.kind == TrackKind::Master || track.kind == TrackKind::Aux || track.kind == TrackKind::Vca {
        let p = auto_view.clone().unwrap_or(AutoParam::Volume);
        draw_automation(&painter, &s, track, &p, tl, lane);
    }
    // The time selection's edge on this track, over the clips (see `draw_clip` for their colours).
    if let Some(span) = selection_span(&s, track, tl, lane) {
        draw_selection_edge(&painter, &t, lane, span);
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

/// Where the time selection lies on `track`'s lane, as unclipped x positions: `None` unless the
/// track is selected and the selection is not empty and shows on the lane.
pub(super) fn selection_span(s: &Session, track: &Track, tl: Rect, lane: Rect) -> Option<(f32, f32)> {
    let sel = s.edit.selection;
    if sel.is_empty() || !s.edit.selected_tracks.contains(&track.id) {
        return None;
    }
    let (x0, x1) = (x_of(s, tl, sel.start), x_of(s, tl, sel.end));
    (x1.min(lane.max.x) > x0.max(lane.min.x)).then_some((x0, x1))
}

/// A 1 px edge around the selection on one lane, and a 1 px line of the opposite tone just inside
/// it, so it reads against the lane and against the brightest clip body alike. A selection too
/// narrow for both lines on each side gets one line in each tone instead; a side scrolled out of
/// view is left open.
fn draw_selection_edge(painter: &egui::Painter, t: &Tokens, lane: Rect, (x0, x1): (f32, f32)) {
    let (a, b) = (x0.max(lane.min.x), x1.min(lane.max.x));
    if b - a <= 3.0 {
        // Too narrow on screen for an outer and an inner line on each side: a line in each tone
        // side by side, so one of them reads on any clip colour, kept inside the lane at its edges.
        let x = ((a + b) / 2.0).clamp(lane.min.x + 0.5, lane.max.x - 1.5);
        let ys = lane.min.y + 0.5..=lane.max.y - 0.5;
        painter.vline(x, ys.clone(), Stroke::new(1.0, t.selection_edge));
        painter.vline(x + 1.0, ys, Stroke::new(1.0, t.selection_edge_inner));
        return;
    }
    let (open_left, open_right) = (x0 < lane.min.x, x1 > lane.max.x);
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
        let sorted = track.clips().is_sorted_by_key(|c| c.start);
        let view = Range::new(sample_at(&s, tl, tl.min.x), sample_at(&s, tl, tl.max.x));
        let cut_of = clip_cuts(&pl.clips);
        // The selection shows on every lane of a selected track: clicking inside it here promotes
        // that range of this take.
        let span = selection_span(&s, track, tl, lane);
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
        for c in pl.clips.iter().filter(|c| c.range().overlaps(&view)) {
            draw_clip(&ClipLane { app, painter: &painter, s: &s, track, sorted, tl, lane, backdrop: t.playlist_lane }, c, cut_of(c), false);
        }
        if let Some(span) = span {
            draw_selection_edge(&painter, &t, lane, span);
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
