use super::automation::{automation_id, breakpoint_at, lane_range, plugin_range, shown_automation, trim_delta};
use super::clips::fade_control_position;
use super::drag::{ClipDrag, crossfade_drag_range, crossfade_drag_span, drag_snap, fade_curve_drag_value, fade_drag_range, refuse_drop, spot_or_run};
use super::gain_line::{self, GainHit, GainLane};
use super::layout::{lane_rect, sample_at, x_of};
use super::{
    Align2, Arc, AutoParam, Clip, ClipContent, ClipId, Dialog, EditMode, Gesture, GridValue, NoteValue, Pos2, Range, Rect, Samples, Sense, Session,
    SoundApp, Spot, Stroke, StrokeKind, Tokens, Tool, Track, TrackId, Ui, json, ops, pos2, regular, vec2,
};
use crate::controls::EditorUi as _;

// ---- interaction -----------------------------------------------------------------------------

/// Apply snapping when the current edit mode or Snap to Grid option enables it.
pub(super) fn snap(s: &Session, at: Samples) -> Samples {
    if snapping(s) { s.snap_to_grid(at) } else { at }
}

/// Whether positions snap to the grid: Grid mode, or Snap to Grid in another mode.
pub(super) fn snapping(s: &Session) -> bool {
    s.edit.edit_mode.is_grid() || s.edit.flag(ops::SNAP_TO_GRID)
}

pub(super) fn clip_at(track: &Track, at: Samples) -> Option<&Clip> {
    track.clips().iter().rev().find(|c| c.range().contains(at))
}

/// The position under the pointer at `p` over the tracks or their rulers, and the clip there with its track.
pub(crate) fn at_pointer(app: &SoundApp, p: Pos2) -> Option<(Samples, Option<(&Track, &Clip)>)> {
    let s = app.engine.session();
    let tl = super::layout::rect(app.edit_layout.timeline);
    let rulers = super::layout::rect(app.edit_layout.body).y_range();
    if !tl.is_positive() || !tl.x_range().contains(p.x) || !(rulers.min..=tl.max.y).contains(&p.y) {
        return None;
    }
    let at = sample_at(s, tl, p.x);
    let track = app.edit_layout.rows.iter().filter(|_| tl.contains(p)).find_map(|&(id, row)| {
        let track = s.track(TrackId(id))?;
        lane_rect(s, track, super::layout::rect(row), tl).contains(p).then_some(track)
    });
    Some((at, track.and_then(|track| Some((track, clip_at(track, at)?)))))
}

/// The unity-gain end of each existing fade, at the top of the clip body.
fn fade_handle_at(s: &Session, tl: Rect, lane: Rect, clip: &Clip, p: Pos2) -> Option<bool> {
    if clip.length <= 0 || clip.end() <= clip.start {
        return None;
    }
    let y = lane.min.y + 1.0;
    [(true, clip.fade_in), (false, clip.fade_out)]
        .into_iter()
        .filter(|(_, fade)| fade.len > 0)
        .filter_map(|(fade_in, fade)| {
            let len = fade.len.min(clip.length);
            let at = if fade_in { clip.start.saturating_add(len).min(clip.end()) } else { clip.end().saturating_sub(len).max(clip.start) };
            let head = pos2(x_of(s, tl, at), y);
            let delta = p - head;
            (lane.contains(head) && delta.x.abs() <= 8.0 && delta.y.abs() <= 8.0).then_some((fade_in, delta.length_sq()))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(fade_in, _)| fade_in)
}

pub(super) fn near_fade_midpoint(p: Pos2, midpoint: Pos2) -> bool {
    let delta = p - midpoint;
    delta.x.abs() <= 8.0 && delta.y.abs() <= 8.0
}

pub(super) fn fade_midpoint(s: &Session, tl: Rect, lane: Rect, clip: &Clip, fade_in: bool) -> Option<Pos2> {
    let fade = if fade_in { clip.fade_in } else { clip.fade_out };
    if fade.len <= 0 || clip.length <= 0 {
        return None;
    }
    let len = fade.len.min(clip.length);
    let (a, b) = if fade_in { (clip.start, clip.start.saturating_add(len)) } else { (clip.end().saturating_sub(len), clip.end()) };
    let (a, b) = (x_of(s, tl, a), x_of(s, tl, b));
    if b - a < 32.0 {
        return None;
    }
    let body = Rect::from_min_max(pos2(a, lane.min.y + 1.0), pos2(b, lane.max.y - 1.0));
    let p = fade_control_position(fade, a, b, body);
    lane.contains(p).then_some(p)
}

fn fade_curve_handle_at(s: &Session, tl: Rect, lane: Rect, clip: &Clip, p: Pos2) -> Option<bool> {
    [true, false].into_iter().find(|side| fade_midpoint(s, tl, lane, clip, *side).is_some_and(|midpoint| near_fade_midpoint(p, midpoint)))
}

pub const CLIP_FADER_TRAVEL: f32 = 200.0;

/// Bottom-left of an audio clip's visible part, when Clip Gain Info is on or the clip has gain, or a bypassed one, and it fits.
pub fn clip_gain_icon(s: &Session, tl: Rect, lane: Rect, clip: &Clip) -> Option<Rect> {
    let x0 = x_of(s, tl, clip.start).max(lane.min.x);
    let x1 = x_of(s, tl, clip.end()).min(lane.max.x);
    let has_gain = || clip.gain_db.abs() > 0.01 || soundcraft_mix::clip_gain_bypassed(s, clip.id);
    let shown = matches!(clip.content, ClipContent::Audio { .. }) && (s.edit.flag("view.clip.gain_info") || has_gain());
    (shown && x1 - x0 >= 48.0 && lane.height() >= 30.0).then(|| Rect::from_min_size(pos2(x0 + 4.0, lane.max.y - 16.0), vec2(9.0, 13.0)))
}

/// Draw the read-only clip-gain fader tooltip at `pos`.
fn clip_gain_popup(ctx: &egui::Context, fader_bottom: Pos2, pos: f32) {
    let t = Tokens::current();
    let c = t.readouts;
    let p = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("clip_gain_fader")));
    let track = Rect::from_min_max(pos2(fader_bottom.x - 2.0, fader_bottom.y - CLIP_FADER_TRAVEL), pos2(fader_bottom.x + 2.0, fader_bottom.y));
    let panel = Rect::from_min_max(pos2(track.min.x - 22.0, track.min.y - 26.0), pos2(track.max.x + 22.0, track.max.y + 8.0));
    p.rect(panel, 3.0, c.fader_panel, Stroke::new(1.0, c.fader_panel_edge), StrokeKind::Inside);
    p.rect_filled(track, 2.0, t.fader_track);
    let zero = track.max.y - CLIP_FADER_TRAVEL * crate::widgets::clip_gain_to_pos(0.0);
    p.line_segment([pos2(track.min.x - 8.0, zero), pos2(track.min.x - 2.0, zero)], Stroke::new(1.0, c.fader_zero));
    let cap = Rect::from_center_size(pos2(track.center().x, track.max.y - CLIP_FADER_TRAVEL * pos), vec2(22.0, 9.0));
    p.rect(cap, 2.0, c.fader_cap, Stroke::new(1.0, c.fader_cap_edge), StrokeKind::Inside);
    let db = crate::widgets::clip_gain_from_pos(pos);
    p.text(pos2(panel.center().x, panel.min.y + 12.0), Align2::CENTER_CENTER, format!("{db:+.1}"), regular(10.5), c.text);
}

/// What a lane interaction knows before it hit-tests: the lane, the session and the press point. When a drag starts,
/// the lane and the session's view are those of the press.
struct LaneInput<'a> {
    track: &'a Track,
    lane: Rect,
    tl: Rect,
    s: &'a Session,
    tool: Tool,
    origin: Pos2,
    at_origin: Samples,
    auto_view: Option<AutoParam>,
}

/// What is under the pointer: a breakpoint, fade handles and the clip body.
struct LaneHits<'a> {
    point_hit: Option<(AutoParam, Samples)>,
    fade_handle: Option<(&'a Clip, bool)>,
    curve_handle: Option<(&'a Clip, bool)>,
    hit: Option<Clip>,
}

/// Everything the lane's gesture, click and cursor handling reads.
struct LaneCtx<'a> {
    inp: LaneInput<'a>,
    hits: LaneHits<'a>,
    mods: egui::Modifiers,
    p: Pos2,
    at: Samples,
    eff: Tool,
    fade_corner: Option<bool>,
    /// The automation a drag from here moves up and down.
    trim: Option<(AutoParam, Option<Range>)>,
    /// The clips a drag from here crossfades.
    crossfade: Option<(ClipId, ClipId)>,
    selector_press: bool,
    command_point: bool,
    /// What the press grabs on the clip gain line, in the Clip Gain view.
    gain: Option<GainHit>,
}

/// The lane's response, with its clip context menu and the drops it accepts.
fn lane_menu_and_drops(app: &mut SoundApp, ui: &mut Ui, track: &Track, lane: Rect, tl: Rect) -> egui::Response {
    let id = ui.scope_id().with(("lane", track.id.0));
    // The pointer only: every gesture starts at a place on the lane, so there is nothing for Tab to stop at.
    let resp = ui.interact(lane, id, Sense::CLICK | Sense::DRAG);
    // Audio files dragged in from outside land on the lane under the pointer.
    app.file_drops.lane(track, lane);
    // The clip menu is attached before the early return below: once the menu is open the pointer
    // is over the popup, the lane has no hover position, and the rest of this function bails out.
    // The clip is remembered at the right-click so the menu keeps its target while it is used.
    let menu_clip_id = id.with("menu_clip");
    let suppress_ctx_id = id.with("suppress_ctx");
    // On macOS, craft-ui normalizes Control + left-click to Secondary; keep that for timeline
    // Control-click actions (Scrub, Snap to Insertion) instead of opening the clip context menu,
    // even if Control is released before the mouse button.
    let mac_ctrl = ui.ctx().os().is_mac() && ui.input(|i| i.modifiers.ctrl);
    if ui.input(|i| i.pointer.secondary_pressed()) {
        ui.ctx().data_mut(|d| d.insert_temp(suppress_ctx_id, mac_ctrl));
    }
    let suppressed = ui.ctx().data(|d| d.get_temp::<bool>(suppress_ctx_id).unwrap_or(false));
    let menu_open = resp.secondary_clicked() && !mac_ctrl && !suppressed;
    if menu_open {
        let clip = resp.interact_pointer_pos().and_then(|p| {
            let s = app.engine.session();
            clip_at(track, sample_at(s, tl, p.x).max(0)).map(|c| c.id)
        });
        ui.ctx().data_mut(|d| d.insert_temp(menu_clip_id, clip));
    }
    // The clip may have been removed or moved since the right-click; only use it if it still exists.
    let menu_clip = ui.ctx().data(|d| d.get_temp::<Option<ClipId>>(menu_clip_id)).flatten().filter(|c| track.clips().iter().any(|x| x.id == *c));
    egui::Popup::menu(&resp)
        .open_memory(if menu_open {
            Some(egui::SetOpenCommand::Bool(true))
        } else if resp.clicked() {
            Some(egui::SetOpenCommand::Bool(false))
        } else {
            None
        })
        .at_pointer_fixed()
        .show(|ui| clip_context_menu(app, ui, menu_clip));
    // Audio files dropped from the Clip List.
    if egui::DragAndDrop::has_payload_of_type::<crate::DragSource>(ui.ctx())
        && let Some(src) = resp.dnd_release_payload::<crate::DragSource>()
        && let Some(p) = ui.ctx().pointer_interact_pos()
    {
        let (s, source) = (app.engine.session(), soundcraft_model::SourceId(src.0));
        if let Some(why) = ops::source_refusal(s, source, track.id) {
            refuse_drop(app, crate::localization::error_text(&why));
        } else {
            let at = drag_snap(s, sample_at(s, tl, p.x).max(0), ui.input(|i| i.modifiers.command));
            let spot = Spot::source(s, source, track.id, at);
            let length = s.source(source).map_or(0, |f| i64::try_from(f.frames).unwrap_or(i64::MAX)).max(1);
            // Shuffle makes room for the file; the other modes put it over what lies there. Spot asks where first, but its
            // dialog says nothing about a take that isn't drawn yet.
            let covers = s.edit.edit_mode != EditMode::Shuffle;
            if covers && app.would_cover_unshown_take(&[(track.id, Range::new(at, at.saturating_add(length)))]) {
                super::drag::refuse_changed_drop(app);
            } else {
                spot_or_run(app, spot);
            }
        }
    }
    // Outlined only where the file can land.
    if let Some(src) = resp.dnd_hover_payload::<crate::DragSource>()
        && ops::source_refusal(app.engine.session(), soundcraft_model::SourceId(src.0), track.id).is_none()
    {
        ui.painter().rect_stroke(lane, 0.0, Stroke::new(2.0, super::drop_mark(&Tokens::current())), StrokeKind::Inside);
    }
    // Audio files dropped from outside onto an instrument track load its sampler.
    if track.kind == soundcraft_model::TrackKind::Instrument {
        crate::sampler_window::drop_target(app, ui.ctx(), ui.layer_id(), lane, track.id);
    }
    resp
}

/// Hit-test the press point against breakpoints, fade handles and clip bodies.
fn hit_test<'a>(inp: &LaneInput<'a>, command: bool) -> LaneHits<'a> {
    let (track, lane, tl, s, tool, origin, at_origin) = (inp.track, inp.lane, inp.tl, inp.s, inp.tool, inp.origin, inp.at_origin);
    let auto_view = &inp.auto_view;
    let point_hit = if command || matches!(tool, Tool::Smart | Tool::Grabber | Tool::Pencil) {
        shown_automation(track).and_then(|param| breakpoint_at(s, tl, lane, track, &param, origin).map(|at| (param, at)))
    } else {
        None
    };
    let body_hit = clip_at(track, at_origin);
    // Check fade endpoints before clip bodies: a full-length fade can end exactly
    // at the next clip's start, where `clip_at` would otherwise choose that neighbour.
    let fade_handle = if tool == Tool::Smart && auto_view.is_none() {
        track
            .clips()
            .iter()
            .rev()
            .filter(|c| body_hit.is_none_or(|front| front.id == c.id || front.start == c.end()))
            .find_map(|c| fade_handle_at(s, tl, lane, c, origin).map(|side| (c, side)))
    } else {
        None
    };
    let curve_handle = if tool == Tool::Smart && auto_view.is_none() && fade_handle.is_none() {
        body_hit.and_then(|c| fade_curve_handle_at(s, tl, lane, c, origin).map(|side| (c, side)))
    } else {
        None
    };
    let hit = fade_handle.or(curve_handle).map(|(c, _)| c).or(body_hit).cloned();
    LaneHits { point_hit, fade_handle, curve_handle, hit }
}

/// Which edge of `c` the press point is within a few points of: `Some(true)` the start, `Some(false)` the end.
fn near_edge(inp: &LaneInput<'_>, c: &Clip) -> Option<bool> {
    let xs = x_of(inp.s, inp.tl, c.start);
    let xe = x_of(inp.s, inp.tl, c.end());
    let from_start = (inp.origin.x - xs).abs();
    let from_end = (inp.origin.x - xe).abs();
    (from_start.min(from_end) < 6.0).then_some(from_start < from_end)
}

fn trim_at_start(inp: &LaneInput<'_>, clip: &Clip) -> bool {
    near_edge(inp, clip).unwrap_or_else(|| inp.at_origin - clip.start < clip.end() - inp.at_origin)
}

pub(super) fn trim_feedback(s: &Session, clip: &Clip, at_start: bool) -> Option<(egui::CursorIcon, &'static str)> {
    use egui::CursorIcon;

    if clip.edit_locked {
        // The trim command refuses an edit-locked clip, so neither edge can move.
        let hint = if at_start { "Cannot trim the start" } else { "Cannot trim the end" };
        return Some((CursorIcon::NotAllowed, hint));
    }
    let (start, end) = ops::trim_extension_bounds(s, clip.id, s.edit.edit_mode == EditMode::Shuffle)?;
    // Both trims keep at least one sample. Even in Shuffle, the pointer stops at sample zero.
    let shorten = clip.length > 1;
    let extend = if at_start { clip.start > start.max(0) } else { clip.end() < end };
    Some(match (at_start, shorten, extend) {
        (true, true, true) => (CursorIcon::ResizeHorizontal, "Trim the start in either direction"),
        (true, true, false) => (CursorIcon::ResizeEast, "Trim the start to the right only"),
        (true, false, true) => (CursorIcon::ResizeWest, "Trim the start to the left only"),
        (true, false, false) => (CursorIcon::NotAllowed, "Cannot trim the start"),
        (false, true, true) => (CursorIcon::ResizeHorizontal, "Trim the end in either direction"),
        (false, true, false) => (CursorIcon::ResizeWest, "Trim the end to the left only"),
        (false, false, true) => (CursorIcon::ResizeEast, "Trim the end to the right only"),
        (false, false, false) => (CursorIcon::NotAllowed, "Cannot trim the end"),
    })
}

fn paint_windows_trim_direction(ui: &Ui, pointer: Pos2) {
    let direction = match ui.ctx().output(|output| output.cursor_icon) {
        egui::CursorIcon::ResizeEast => 1.0,
        egui::CursorIcon::ResizeWest => -1.0,
        _ => return,
    };
    // Windows maps both one-way resize cursors to the same double arrow.
    let center = pointer + egui::vec2(0.0, -10.0);
    let start = center - egui::vec2(direction * 6.0, 0.0);
    let arrow = egui::vec2(direction * 12.0, 0.0);
    let painter = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("trim_direction")));
    painter.arrow(start, arrow, egui::Stroke::new(3.0, ui.visuals().window_fill()));
    painter.arrow(start, arrow, egui::Stroke::new(1.5, ui.visuals().text_color()));
}

/// Effective tool under the Smart tool; on a breakpoint every tool that edits one grabs it.
fn effective_tool(inp: &LaneInput<'_>, hits: &LaneHits<'_>) -> Tool {
    let upper = inp.origin.y < inp.lane.center().y;
    match inp.tool {
        _ if hits.point_hit.is_some() => Tool::Grabber,
        Tool::Smart => {
            if let Some(c) = &hits.hit {
                if near_edge(inp, c).is_some() {
                    Tool::Trim
                } else if upper {
                    Tool::Selector
                } else {
                    Tool::Grabber
                }
            } else {
                Tool::Selector
            }
        }
        other => other,
    }
}

/// The fade corner (`true` for the fade-in) the Smart tool is pressing, if any.
fn fade_corner_at(inp: &LaneInput<'_>, hits: &LaneHits<'_>) -> Option<bool> {
    let (s, tl, lane, origin) = (inp.s, inp.tl, inp.lane, inp.origin);
    let (tool, point_hit, fade_handle, hit) = (inp.tool, &hits.point_hit, hits.fade_handle, &hits.hit);
    if tool == Tool::Smart && point_hit.is_none() {
        fade_handle.map(|(_, side)| side).or_else(|| {
            hit.as_ref().and_then(|c| {
                let xs = x_of(s, tl, c.start);
                let xe = x_of(s, tl, c.end());
                let top = origin.y < lane.min.y + lane.height() * 0.28;
                if !top {
                    None
                } else if (origin.x - xs) > 0.0 && (origin.x - xs) < 14.0 {
                    Some(true)
                } else if (xe - origin.x) > 0.0 && (xe - origin.x) < 14.0 {
                    Some(false)
                } else {
                    None
                }
            })
        })
    } else {
        None
    }
}

/// The automation the Smart tool trims where it points, with the part of it: the top quarter of a lane that shows
/// automation, away from its breakpoints. Inside a selection on the track only that moves, elsewhere the whole line.
fn trim_automation_at(inp: &LaneInput<'_>, hits: &LaneHits<'_>) -> Option<(AutoParam, Option<Range>)> {
    if inp.tool != Tool::Smart || hits.point_hit.is_some() || inp.origin.y > inp.lane.min.y + inp.lane.height() * 0.25 {
        return None;
    }
    let param = shown_automation(inp.track)?;
    let e = &inp.s.edit;
    let within = e.selected_tracks.contains(&inp.track.id) && e.selection.contains(inp.at_origin);
    Some((param, within.then_some(e.selection)))
}

/// The two audio clips that touch where the Smart tool points: at the bottom of the boundary between them, where a drag
/// pulls out a crossfade. Clips too narrow to hold both that and the trim edges have none.
fn crossfade_at(inp: &LaneInput<'_>, hits: &LaneHits<'_>) -> Option<(ClipId, ClipId)> {
    let (s, tl, lane, origin) = (inp.s, inp.tl, inp.lane, inp.origin);
    // Only the lowest fifth: above it the edges still trim.
    let low = origin.y > lane.max.y - lane.height() * 0.2;
    let taken = hits.point_hit.is_some() || hits.fade_handle.is_some() || hits.curve_handle.is_some();
    // In Spot mode an edge asks for exact positions, which a crossfade has no dialog for.
    if inp.tool != Tool::Smart || s.edit.edit_mode == EditMode::Spot || inp.auto_view.is_some() || !low || taken {
        return None;
    }
    let edge = |c: &Clip| near_edge(inp, c);
    // An edit-locked clip isn't trimmed, so it isn't crossfaded either.
    let fits = |c: &Clip| !c.edit_locked && matches!(c.content, ClipContent::Audio { .. }) && x_of(s, tl, c.end()) - x_of(s, tl, c.start) >= 24.0;
    // The pointer is on one clip of the pair, or just past the boundary on the other.
    let front = hits.hit.as_ref().filter(|c| fits(c))?;
    let clips = inp.track.clips();
    let pair = if edge(front)? {
        clips.iter().find(|c| c.id != front.id && c.end() == front.start && fits(c)).map(|a| (a.id, front.id))
    } else {
        clips.iter().find(|c| c.id != front.id && c.start == front.end() && fits(c)).map(|b| (front.id, b.id))
    };
    // Where other fades or clips leave no room for one, the edge trims.
    pair.filter(|pair| crossfade_drag_range(inp.track, *pair, soundcraft_time::MAX_POSITION).is_some())
}

/// The cursor over the boundary a drag crossfades: the longest pull tells whether either clip has audio past the
/// boundary, for on a stretched clip one sample can round to no change in the file.
fn crossfade_cursor(ui: &Ui, s: &Session, track: TrackId, clips: (ClipId, ClipId), p: Pos2) {
    if crossfade_drag_span(s, track, clips, soundcraft_time::MAX_POSITION).is_some() {
        crate::icons::crossfade_cursor(ui.ctx(), p);
    } else {
        ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
    }
}

/// The automation trim a press here starts, if any. Command adds a breakpoint there instead and Shift extends the
/// selection. A clip's fades and edges (`clip_control`) take the drag first. A lane the command would refuse is not offered.
fn offered_trim(
    app: &SoundApp,
    track: TrackId,
    inp: &LaneInput<'_>,
    hits: &LaneHits<'_>,
    mods: egui::Modifiers,
    clip_control: bool,
) -> Option<(AutoParam, Option<Range>)> {
    trim_automation_at(inp, hits)
        .filter(|_| !mods.command && !mods.shift && !clip_control && hits.curve_handle.is_none())
        .filter(|(param, _)| soundcraft_engine::cmd::trimmable(&app.engine, track, param))
}

/// What the press grabs on the clip gain line, unless a fade handle, a Smart-tool trim edge or the clip gain
/// icon wins it (`blocked` covers the last two). Breakpoints answer the tools that grab automation breakpoints;
/// the line answers Smart and Grabber.
fn gain_hit_at(inp: &LaneInput<'_>, hits: &LaneHits<'_>, blocked: bool, command: bool) -> Option<GainHit> {
    if blocked || hits.fade_handle.is_some() || hits.curve_handle.is_some() {
        return None;
    }
    let gl = GainLane { s: inp.s, track: inp.track, tl: inp.tl, lane: inp.lane };
    match gain_line::hit(&gl, inp.origin)? {
        h @ GainHit::Point { .. } if command || matches!(inp.tool, Tool::Smart | Tool::Grabber | Tool::Pencil) => Some(h),
        h @ GainHit::Line { .. } if matches!(inp.tool, Tool::Smart | Tool::Grabber) => Some(h),
        _ => None,
    }
}

/// Start the gesture a press begins: a breakpoint, clip gain, a fade or the tool's own.
fn start_gesture(app: &mut SoundApp, ui: &mut Ui, c: &LaneCtx<'_>, resp: &egui::Response, gain_drag: Option<Clip>) {
    if matches!(app.gesture, Some(Gesture::Scrub { .. })) {
        return;
    }
    let LaneCtx { inp, hits, mods, p, at, eff, fade_corner, crossfade, .. } = c;
    let (track, lane, s, origin, at_origin, auto_view) = (inp.track, inp.lane, inp.s, inp.origin, inp.at_origin, &inp.auto_view);
    let (point_hit, curve_handle, hit) = (&hits.point_hit, hits.curve_handle, &hits.hit);
    let (mods, p, at, eff, fade_corner) = (*mods, *p, *at, *eff, *fade_corner);
    // In Pencil mode a drag over a breakpoint starts a new stroke. Command
    // retains the temporary breakpoint grab, and Alt-click deletion is unchanged.
    let eff = if inp.tool == Tool::Pencil && auto_view.is_some() && !mods.command { Tool::Pencil } else { eff };
    if resp.drag_started()
        && (eff != Tool::Pencil || mods.command)
        && let Some((param, at)) = &point_hit
        && let Some(point) = track.lane(param).and_then(|l| l.points.iter().find(|pt| pt.at == *at))
    {
        app.gesture = Some(Gesture::Breakpoint { track: track.id, param: param.clone(), at: *at, start: point.value, anchor: origin, slid: false });
    } else if let Some(c) = gain_drag {
        // `clip.gain` refuses to run with nothing selected.
        if s.edit.selected_tracks.is_empty() && s.edit.selected_clips.is_empty() {
            let _ = app.engine.execute("edit.select", &json!({"clips": [c.id.0]}));
        }
        let pos = crate::widgets::clip_gain_to_pos(c.gain_db);
        let screen = ui.ctx().content_rect();
        let y = (origin.y + CLIP_FADER_TRAVEL * pos).max(screen.min.y + CLIP_FADER_TRAVEL + 30.0).min(screen.max.y - 10.0);
        let fader_bottom = pos2(origin.x.max(screen.min.x + 26.0), y);
        let fine = mods.command || mods.ctrl;
        app.gesture = Some(Gesture::ClipGain { clip: c.id, track: track.id, pos, anchor: (origin.y, pos), fine, fader_bottom });
    } else if resp.drag_started()
        && let Some((c, fade_in)) = curve_handle
    {
        let fade = if fade_in { c.fade_in } else { c.fade_out };
        let anchor = (origin.y, fade.gain(0.5));
        let height = (lane.height() - 2.0).max(1.0);
        app.gesture = Some(Gesture::FadeCurve { clip: c.id, fade_in, curvature: fade_curve_drag_value(fade, anchor, height, p.y), anchor, height });
        ui.ctx().request_repaint();
    } else if resp.drag_started()
        && let (Some(fade_in), Some(c)) = (fade_corner, hit.as_ref())
    {
        app.gesture = fade_drag_range(c, fade_in, at).map(|range| Gesture::Fade {
            clip: c.id,
            track: track.id,
            fade_in,
            to: if fade_in { range.end } else { range.start },
        });
        ui.ctx().request_repaint();
    } else if resp.drag_started()
        && let Some((param, range)) = &c.trim
    {
        let delta = trim_delta(lane, lane_range(track, param), origin.y - p.y);
        app.gesture = Some(Gesture::TrimAutomation {
            track: track.id,
            param: param.clone(),
            range: *range,
            was: super::drag::trim_source(app, track.id, param),
            from: origin.y,
            delta,
        });
        ui.ctx().request_repaint();
    } else if resp.drag_started()
        && let Some(clips) = *crossfade
    {
        app.gesture = Some(Gesture::Crossfade { track: track.id, clips, to: at });
        ui.ctx().request_repaint();
    } else if resp.drag_started() {
        app.gesture = match eff {
            Tool::Selector | Tool::Smart => {
                // A Shift-press may have moved the selection earlier in this pass, so read it now, not from `s`.
                let live = app.engine.session_arc();
                Some(select_gesture(&live, track.id, snap(&live, at_origin), mods.shift))
            }
            Tool::Grabber => hit.as_ref().map(|c| Gesture::MoveClips(ClipDrag::new(ui.ctx(), s, app.engine.revision, c.id, track.id, at_origin))),
            Tool::Trim => hit.as_ref().map(|c| {
                if trim_at_start(inp, c) {
                    Gesture::TrimStart { clip: c.id, track: track.id, to: c.start }
                } else {
                    Gesture::TrimEnd { clip: c.id, track: track.id, to: c.end() }
                }
            }),
            Tool::Scrubber => (!app.engine.transport.recording && !app.scrub_press_cancelled).then(|| Gesture::Scrub {
                track: track.id,
                last: at,
                shuttle_origin_x: mods.alt.then_some(origin.x),
            }),
            Tool::Pencil if auto_view.is_none() && track.kind.is_midi() => {
                hit.is_none().then_some(Gesture::MidiClip { track: track.id, from: at_origin, to: at_origin })
            }
            Tool::Pencil => shown_automation(track).map(|param| Gesture::Pencil {
                track: track.id,
                points: vec![(
                    at_origin.clamp(0, soundcraft_time::MAX_POSITION - 1),
                    super::automation::auto_value(lane, super::automation::lane_range(track, &param), origin.y),
                )],
            }),
            Tool::Zoom => {
                let start = x_of(app.engine.session(), inp.tl, at_origin);
                app.zoom_drag = crate::ZoomDrag { out: mods.alt, current: start, lane_y: [lane.min.y, lane.max.y] };
                Some(Gesture::ZoomBox { start })
            }
        };
    }
}

/// Follow the pointer at `p` with a clip-gain drag. Returns whether the gesture is one.
pub(super) fn drive_clip_gain(app: &mut SoundApp, ctx: &egui::Context, s: &Session, p: Pos2) -> bool {
    let Some(Gesture::ClipGain { clip, pos, anchor, fine, .. }) = &mut app.gesture else { return false };
    let mods = ctx.input(|i| i.modifiers);
    // The fader follows the pointer from where it was pressed; ⌘ re-anchors for fine moves.
    if *fine != (mods.command || mods.ctrl) {
        *fine = !*fine;
        *anchor = (p.y, *pos);
    }
    let scale = if *fine { 0.1 } else { 1.0 };
    *pos = (anchor.1 + (anchor.0 - p.y) / CLIP_FADER_TRAVEL * scale).clamp(0.0, 1.0);
    let db = crate::widgets::clip_gain_from_pos(*pos);
    if s.find_clip(*clip).is_some_and(|(_, c)| (c.gain_db - db).abs() > 0.001) {
        let _ = app.engine.execute_merged("clip.gain", &json!({"clips": [clip.0], "db": db}), &format!("clip_gain:{}", clip.0));
    }
    true
}

/// While a clip-gain gesture is dragged, the fader is shown. It follows the pointer from the frame that starts the drag.
fn drag_clip_gain(app: &mut SoundApp, ui: &mut Ui, c: &LaneCtx<'_>, resp: &egui::Response) {
    if resp.drag_started() {
        drive_clip_gain(app, ui.ctx(), c.inp.s, c.p);
    }
    if let Some(Gesture::ClipGain { track, pos, fader_bottom, .. }) = &app.gesture
        && *track == c.inp.track.id
        && resp.dragged()
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
        clip_gain_popup(ui.ctx(), *fader_bottom, *pos);
    }
}

/// Click handling for the lane: breakpoints, clip selection, spot dialogs, zoom and pencil points.
fn lane_click(app: &mut SoundApp, ui: &mut Ui, c: &LaneCtx<'_>, resp: &egui::Response) {
    let (track, lane, s) = (c.inp.track, c.inp.lane, c.inp.s);
    let (point_hit, curve_handle, hit) = (&c.hits.point_hit, c.hits.curve_handle, &c.hits.hit);
    let (mods, p, at, eff, selector_press) = (c.mods, c.p, c.at, c.eff, c.selector_press);
    let command_view = if c.command_point { shown_automation(track) } else { None };
    let auto_view = command_view.as_ref().or(c.inp.auto_view.as_ref());
    // Command-click inserts a point like the Pencil without changing the active tool or its drags.
    let eff = if c.command_point { Tool::Pencil } else { eff };
    if resp.clicked()
        && let Some((param, at)) = &point_hit
    {
        // Alt-click deletes a breakpoint, as in Pro Tools.
        if mods.alt {
            let _ = app.run("automation.remove_point", json!({"track": track.id.0, "param": automation_id(param), "at": at}));
        }
    } else if resp.clicked() && curve_handle.is_none() {
        match eff {
            Tool::Grabber => {
                if let Some(c) = &hit {
                    // Shift adds the clip to the selection as it is: only the clicked clip follows its edit groups.
                    let _ = app.run("edit.select", json!({"clips": [c.id.0], "add": mods.shift}));
                    if s.edit.edit_mode == EditMode::Spot {
                        match Spot::clips(s, vec![c.id], None, 0) {
                            Some(spot) => app.dialogs.set(Dialog::Spot(spot)),
                            None => app.dialogs.open = None,
                        }
                    }
                }
            }
            Tool::Trim if s.edit.edit_mode == EditMode::Spot && hit.is_some() => {
                if let Some(clip) = &hit {
                    let start = trim_at_start(&c.inp, clip);
                    match Spot::trim(s, clip.id, start, if start { clip.start } else { clip.end() }) {
                        Some(spot) => app.dialogs.set(Dialog::Spot(spot)),
                        None => app.dialogs.open = None,
                    }
                }
            }
            Tool::Zoom => {
                // The clicked spot stays under the pointer, as with wheel and pinch zoom.
                let x = p.x.clamp(c.inp.tl.min.x, c.inp.tl.max.x) - c.inp.tl.min.x;
                let _ = app.run("view.zoom_by", json!({"factor": if mods.alt { 0.5 } else { 2.0 }, "x": x}));
                let _ = app.run("edit.zoom_complete", json!({}));
            }
            Tool::Pencil => {
                if let Some(param) = auto_view {
                    let (lo, hi, _) = param.range();
                    let (lo, hi) = if matches!(param, AutoParam::Volume | AutoParam::SendLevel(_)) {
                        (-60.0, 12.0)
                    } else if matches!(param, AutoParam::Plugin { .. }) {
                        plugin_range(track, param)
                    } else {
                        (lo, hi)
                    };
                    let k = ((lane.max.y - 4.0 - p.y) / (lane.height() - 8.0)).clamp(0.0, 1.0);
                    let _ = app.run(
                        "automation.set_point",
                        json!({"track": track.id.0, "param": automation_id(param), "at": at, "value": lo + (hi - lo) * k}),
                    );
                } else if track.kind.is_midi() {
                    match &hit {
                        Some(c) => {
                            let _ = app.run("edit.select", json!({"clips": [c.id.0]}));
                        }
                        None => new_midi_clip(app, s, track.id, at, at),
                    }
                }
            }
            Tool::Scrubber => {}
            _ if !selector_press => place_insertion(app, ui, s, track.id, at, mods.shift),
            _ => {}
        }
    }
    if resp.double_clicked()
        && curve_handle.is_none()
        && point_hit.is_none()
        && eff != Tool::Pencil
        && let Some(c) = &hit
    {
        let _ = app.run("edit.select", json!({"clips": [c.id.0]}));
        if eff == Tool::Grabber && matches!(c.content, ClipContent::Midi { .. }) {
            app.ui.show_midi_editor = true;
        }
    }
}

/// Match the exact icon at primary press and release. Egui clears its press origin
/// on release, so retain only the clip identity for this lane and document.
fn gain_reset_release(ui: &Ui, lane_id: egui::Id, epoch: u64, icon_at: impl Fn(Pos2) -> Option<ClipId>) -> Option<ClipId> {
    let key = lane_id.with("clip_gain_reset_press");
    let mut press = ui.data(|d| d.get_temp::<(u64, ClipId)>(key)).filter(|(e, _)| *e == epoch);
    let mut released = None;
    ui.input(|i| {
        if !i.focused {
            press = None;
            return;
        }
        for event in &i.events {
            match event {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. } => {
                    press = icon_at(*pos).map(|id| (epoch, id));
                    released = None;
                }
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, modifiers } => {
                    // A modifier change later in the frame does not change this click.
                    let plain_alt = modifiers.alt && !modifiers.shift && !modifiers.ctrl && !modifiers.command;
                    released = press.take().and_then(|(_, id)| (plain_alt && icon_at(*pos) == Some(id)).then_some(id));
                }
                // A lifted finger is gone right after its release, which still counts.
                egui::Event::PointerGone => press = None,
                egui::Event::WindowFocused(false) => {
                    press = None;
                    released = None;
                }
                _ => {}
            }
        }
        if !i.pointer.primary_down() {
            press = None;
        }
    });
    ui.data_mut(|d| {
        if let Some(press) = press {
            d.insert_temp(key, press);
        } else {
            d.remove::<(u64, ClipId)>(key);
        }
    });
    released
}

/// True when macOS Control + left-click (or Control + Option for Shuttle) should temporarily act as
/// the Scrubber tool on this lane: on the top half of a clip (or empty lane) in Smart tool, or anywhere in Selector tool.
fn is_ctrl_scrub(ctx: &egui::Context, mods: egui::Modifiers, inp: &LaneInput<'_>, hits: &LaneHits<'_>) -> bool {
    ctx.os().is_mac()
        && mods.ctrl
        && !mods.command
        && !mods.shift
        && inp.auto_view.is_none()
        && matches!(inp.tool, Tool::Selector | Tool::Smart)
        && (inp.tool == Tool::Selector || hits.hit.is_none() || inp.origin.y < inp.lane.center().y)
}

struct LaneHover {
    track: TrackId,
    p: Pos2,
    eff: Tool,
    zoom_out: bool,
    trim_icon: Option<egui::CursorIcon>,
    fade_corner: bool,
    vertical_resize: bool,
    crossfade: Option<(ClipId, ClipId)>,
}

fn set_lane_hover_cursor(app: &SoundApp, ui: &Ui, s: &Session, hover: LaneHover) {
    let icon = match hover.eff {
        Tool::Trim => hover.trim_icon.unwrap_or(egui::CursorIcon::ResizeHorizontal),
        Tool::Scrubber => egui::CursorIcon::ResizeHorizontal,
        Tool::Grabber => egui::CursorIcon::Grab,
        Tool::Selector => egui::CursorIcon::Text,
        // A running Zoom gesture keeps the cursor of the gesture chosen when the drag started.
        Tool::Zoom => match app.gesture {
            Some(Gesture::ZoomBox { .. }) if app.zoom_drag.out => egui::CursorIcon::ZoomOut,
            Some(Gesture::ZoomBox { .. }) => egui::CursorIcon::ZoomIn,
            _ if hover.zoom_out => egui::CursorIcon::ZoomOut,
            _ => egui::CursorIcon::ZoomIn,
        },
        Tool::Pencil => egui::CursorIcon::Crosshair,
        _ => egui::CursorIcon::Default,
    };
    ui.ctx().set_cursor_icon(icon);
    if hover.fade_corner {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeNwSe);
    }
    if hover.vertical_resize {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if let Some(clips) = hover.crossfade
        && app.gesture.is_none()
    {
        crossfade_cursor(ui, s, hover.track, clips, hover.p);
    }
}

/// Handle one track lane: clip context menus, drag-and-drop sources, sampler drops, and the active tool's selection,
/// trim, fade, automation and clip editing.
pub(super) fn lane_interaction(app: &mut SoundApp, ui: &mut Ui, track: &Track, lane: Rect, tl: Rect) {
    // Keep the lane registered for context menus and drops during navigation.
    let resp = lane_menu_and_drops(app, ui, track, lane, tl);
    // A middle-button pan must never start or finish an edit gesture.
    if app.edit_layout.middle_pan_frame {
        return;
    }
    // A drag is of what was under its press, so the lane is looked at as it was then.
    let press = ui.input(|i| i.pointer.press_origin()).filter(|_| resp.drag_started());
    let s = app.engine.session_arc();
    let (then, up) = if press.is_some() { app.edit_layout.at_press(&app.engine) } else { (Arc::clone(&s), 0.0) };
    let lane = lane.translate(vec2(0.0, up));
    if track.is_folder() && !track.folder_open && super::folder_block::interaction(app, ui, &resp, track, lane, tl, &then) {
        return;
    }
    let tool = s.edit.tool;
    let auto_view = super::automation::lane_automation(track);
    let gain_icons_visible = auto_view.is_none();
    let gain_icon_at = |q: Pos2| {
        let c = clip_at(track, sample_at(&then, tl, q.x).max(0)).filter(|_| gain_icons_visible)?;
        clip_gain_icon(&then, tl, lane, c).filter(|r| r.contains(q)).map(|_| c.clone())
    };
    let reset_release = gain_reset_release(ui, resp.id, app.doc_epoch, |q| gain_icon_at(q).map(|c| c.id));
    let mods = ui.input(|i| i.modifiers);
    let Some(p) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else { return };
    let at = sample_at(&s, tl, p.x).max(0);
    let origin = press.unwrap_or(p);
    let at_origin = sample_at(&then, tl, origin.x).max(0);
    let inp = LaneInput { track, lane, tl, s: &then, tool, origin, at_origin, auto_view };
    // Command changes a click's target, while a drag retains the active tool's normal hits.
    let command_click = mods.command && !resp.drag_started() && !resp.dragged();
    let hits = hit_test(&inp, command_click);
    let ctrl_scrub = is_ctrl_scrub(ui.ctx(), mods, &inp, &hits);
    let fade_corner = if ctrl_scrub { None } else { fade_corner_at(&inp, &hits) };
    // A Smart-tool trim edge keeps its press too, so neither a drag nor a Ctrl/Cmd-click there edits the gain line.
    let trim_edge = inp.tool == Tool::Smart && hits.hit.as_ref().is_some_and(|c| near_edge(&inp, c).is_some());
    let trim_auto = if ctrl_scrub { None } else { offered_trim(app, track.id, &inp, &hits, mods, trim_edge || fade_corner.is_some()) };
    let crossfade = if ctrl_scrub { None } else { crossfade_at(&inp, &hits).filter(|_| gain_icon_at(origin).is_none()) };
    let gain_blocked = ctrl_scrub || fade_corner.is_some() || trim_edge || gain_icon_at(origin).is_some();
    let gain = gain_hit_at(&inp, &hits, gain_blocked, command_click);
    let eff = if ctrl_scrub {
        Tool::Scrubber
    } else if gain.is_some() {
        Tool::Grabber
    } else {
        effective_tool(&inp, &hits)
    };
    let trim = if resp.hovered() && !resp.dragged() && eff == Tool::Trim {
        hits.hit.as_ref().and_then(|clip| trim_feedback(&s, clip, trim_at_start(&inp, clip)))
    } else {
        None
    };
    let curve_handle = if ctrl_scrub { None } else { hits.curve_handle };
    if resp.hovered() {
        let hover = LaneHover {
            track: track.id,
            p,
            eff,
            zoom_out: mods.alt,
            trim_icon: trim.map(|(icon, _)| icon),
            fade_corner: fade_corner.is_some(),
            vertical_resize: curve_handle.is_some() || matches!(gain, Some(GainHit::Line { .. })) || gain_icon_at(p).is_some() || trim_auto.is_some(),
            crossfade,
        };
        set_lane_hover_cursor(app, ui, &s, hover);
    }
    // Ctrl/Cmd-click on a clip in the Clip Gain view adds a gain breakpoint, unless a clip control is there.
    let gain_lane = GainLane { s: &then, track, tl, lane };
    let gain_add = mods.command && !gain_blocked && curve_handle.is_none() && gain_line::adds_on_click(&gain_lane, p, gain);
    // Existing points and clip controls keep their normal hit priority over modifier insertion.
    let command_point = mods.command
        && shown_automation(track).is_some()
        && hits.point_hit.is_none()
        && fade_corner.is_none()
        && curve_handle.is_none()
        && gain_icon_at(p).is_none();
    // The press leaves the selection alone where a drag trims it; a click still places the insertion point.
    let selector_press =
        trim_auto.is_none() && eff == Tool::Selector && fade_corner.is_none() && curve_handle.is_none() && gain_icon_at(origin).is_none();
    let primary_pressed = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed());
    let scrub_pressed =
        primary_pressed || (ctrl_scrub && (resp.is_pointer_button_down_on() || resp.hovered()) && ui.input(|i| i.pointer.secondary_pressed()));
    if ui.input(|i| i.pointer.any_pressed()) || !ui.input(|i| i.pointer.any_down()) {
        app.scrub_press_cancelled = false;
    }
    if eff == Tool::Scrubber && scrub_pressed && !app.engine.transport.recording {
        let shuttle_origin_x = mods.alt.then_some(p.x);
        app.gesture = Some(Gesture::Scrub { track: track.id, last: at, shuttle_origin_x });
        if shuttle_origin_x.is_some() {
            let _ = app.start_shuttle(track.id, at);
        } else {
            app.scrub(track.id, at);
        }
        let _ = app.engine.execute("transport.locate", &json!({"at": at}));
    }
    // A Command-click keeps the prior selection; real drags still start their normal selection gesture.
    if selector_press && (!mods.command || (shown_automation(track).is_none() && !gain_add)) && primary_pressed {
        place_insertion(app, ui, &s, track.id, at, mods.shift);
    }
    let gain_drag = if resp.drag_started() { gain_icon_at(origin) } else { None };
    let cx = LaneCtx { inp, hits, mods, p, at, eff, fade_corner, trim: trim_auto, crossfade, selector_press, command_point, gain };
    match gain.filter(|_| resp.drag_started() && gain_drag.is_none()) {
        Some(h) => gain_line::start_drag(app, &gain_lane, h, origin),
        None => start_gesture(app, ui, &cx, &resp, gain_drag),
    }
    drag_clip_gain(app, ui, &cx, &resp);
    // Alt-click resets only the on-clip gain control. Keep the click away from the
    // active tool and the gain line, and leave selection and envelope points alone.
    let reset = if resp.clicked_by(egui::PointerButton::Primary) {
        // The pointer may have moved again after the release in this frame.
        reset_release.and_then(|id| track.clips().iter().find(|c| c.id == id))
    } else {
        None
    };
    if let Some(c) = reset {
        if c.gain_db != 0.0 {
            let _ = app.run("clip.gain", json!({"clips": [c.id.0], "db": 0.0}));
        }
        return;
    }
    // A click the gain line uses (adding or deleting a breakpoint) does nothing else.
    if !(resp.clicked() && !gain_blocked && curve_handle.is_none() && gain_line::click(app, &gain_lane, cx.gain, p, mods)) {
        lane_click(app, ui, &cx, &resp);
    }
    let add_hint = if command_point { Some("Click to add an automation point") } else { gain_add.then_some("Click to add a clip gain breakpoint") };
    if resp.dragged() && matches!(app.gesture, Some(Gesture::TrimStart { .. } | Gesture::TrimEnd { .. })) {
        // The pointer can cross the opposite edge while the original edge is still being dragged.
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    } else if let Some(hint) = add_hint
        && resp.hovered()
        && !resp.dragged()
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Crosshair);
        resp.on_hover_text(crate::localization::text(hint));
    } else if matches!(app.gesture, Some(Gesture::Pencil { track: id, .. }) if id == track.id)
        || (resp.hovered()
            && tool == Tool::Pencil
            && !mods.command
            && !mods.alt
            && (eff == Tool::Pencil || cx.inp.auto_view.is_some())
            && fade_corner.is_none()
            && curve_handle.is_none()
            && gain.is_none()
            && gain_icon_at(p).is_none())
    {
        crate::icons::pencil_cursor(ui.ctx(), p);
    } else if let Some((icon, hint)) = trim
        && ui.ctx().output(|output| output.cursor_icon) == icon
    {
        let id = resp.id.with("trim_direction");
        ui.ctx().register_accesskit_parent(id, ui.unique_id());
        ui.ctx().accesskit_node_builder(id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_live(egui::accesskit::Live::Polite);
            node.set_label(crate::localization::text(hint).to_string());
        });
        if cfg!(target_os = "windows") {
            paint_windows_trim_direction(ui, p);
        }
    }
}

/// The selection drag a press starts. With Shift the press has already extended the selection to `at`, so the drag
/// keeps extending it: it anchors at the selection's far end and keeps the tracks already selected. A press inside the
/// selection (adding another track) is no end to anchor at, so the drag keeps the whole range and only grows it.
fn select_gesture(s: &Session, track: TrackId, at: Samples, extend: bool) -> Gesture {
    let (sel, kept) = (s.edit.selection, s.edit.selected_tracks.clone());
    if extend && !kept.is_empty() {
        if sel.start < at && at < sel.end {
            return Gesture::Select { track, anchor: at, tracks: vec![track], kept, hold: Some(sel) };
        }
        let anchor = if (at - sel.start).abs() >= (sel.end - at).abs() { sel.start } else { sel.end };
        return Gesture::Select { track, anchor, tracks: vec![track], kept, hold: None };
    }
    Gesture::Select { track, anchor: at, tracks: vec![track], kept: Vec::new(), hold: None }
}

pub(super) fn place_insertion(app: &mut SoundApp, ui: &Ui, s: &Session, track: TrackId, at: Samples, extend: bool) {
    let at = snap(s, at);
    let sel = s.edit.selection;
    let params = if extend && s.edit.selected_tracks.contains(&track) {
        let r = if at < sel.start { Range::new(at, sel.end) } else { Range::new(sel.start, at) };
        json!({"start": r.start, "end": r.end})
    } else if extend && !s.edit.selected_tracks.is_empty() {
        let mut wanted = std::collections::HashSet::from([track.0]);
        wanted.extend(super::drag::edit_group_members(s, &wanted).into_iter().chain(s.edit.selected_tracks.iter().map(|t| t.0)));
        let tracks: Vec<u64> = s.tracks.iter().map(|t| t.id.0).filter(|t| wanted.contains(t)).collect();
        json!({"tracks": tracks, "start": sel.start.min(at), "end": sel.end.max(at), "exact": true})
    } else {
        json!({"tracks": [track.0], "start": at})
    };
    let rev = app.engine.revision;
    let _ = app.run("edit.select", params);
    if app.engine.revision != rev {
        ui.ctx().request_discard("insertion point moved");
    }
}

/// Whole bars from `from` to `to` (at least one), inside the gap between clips where `from` is.
pub(super) fn midi_clip_span(s: &Session, track: TrackId, from: Samples, to: Samples) -> Option<Range> {
    let clips = s.track(track)?.clips();
    let bar = GridValue::Note { value: NoteValue::Bar, dotted: false, triplet: false };
    let start = bar.line_at_or_before(from.min(to), s.sample_rate, &s.tempo, s.frame_rate);
    let last = from.max(to);
    let mut end = bar.line_at_or_before(last, s.sample_rate, &s.tempo, s.frame_rate);
    if end < last || end <= start {
        end = bar.next_line(end, s.sample_rate, &s.tempo, s.frame_rate);
    }
    let prev = clips.iter().map(Clip::end).filter(|&e| e <= from).max().unwrap_or(start);
    let next = clips.iter().map(|c| c.start).filter(|&b| b > from).min().unwrap_or(end);
    let r = Range::new(start.max(prev), end.min(next));
    (!r.is_empty()).then_some(r)
}

pub(super) fn new_midi_clip(app: &mut SoundApp, s: &Session, track: TrackId, from: Samples, to: Samples) {
    let Some(r) = midi_clip_span(s, track, from, to) else { return };
    // The new clip takes the place of what lies there.
    if app.would_cover_unshown_take(&[(track, r)]) {
        super::drag::refuse_changed_drop(app);
        return;
    }
    if let Ok(v) = app.run("midi.new_clip", json!({"track": track.0, "start": r.start, "end": r.end})) {
        let _ = app.run("edit.select", json!({"clips": [v["clip"]]}));
    }
}

fn clip_context_menu(app: &mut SoundApp, ui: &mut Ui, clip: Option<ClipId>) {
    let Some(c) = clip else {
        if ui.action(crate::localization::text("Paste")).clicked() {
            let _ = app.run("edit.paste", json!({}));
        }
        return;
    };
    if crate::dialogs::audio_clip(app.engine.session(), c).is_some()
        && ui.action(crate::localization::text(crate::menus::CLIP_GAIN_DIALOG_LABEL)).clicked()
    {
        app.dialogs.open_clip_gain(app.engine.session(), c);
        ui.close();
        return;
    }
    // A clip of the edit selection acts on the whole selection (the commands default to it); any other clip acts alone.
    let in_selection = clip_in_selection(app.engine.session(), c);
    let target = if in_selection { json!({}) } else { json!({"clips": [c.0]}) };
    // Each item shows its command's shortcut only when pressing it would do the same as clicking the item. With no
    // clip given, a shortcut acts on the selected clips or else the clips the edit selection touches.
    let shortcut_clips = app.engine.target_clips();
    let same_clips = in_selection || shortcut_clips == [c];
    for (label, cmd) in [
        ("Mute/Unmute", "edit.mute_clips"),
        ("Edit Lock/Unlock", "clip.edit_lock"),
        ("Time Lock/Unlock", "clip.time_lock"),
        ("Quantize to Grid", "clip.quantize_to_grid"),
        ("Render Clip Gain", "clip.gain_render"),
        ("Bring to Front", "clip.bring_to_front"),
        ("Send to Back", "clip.send_to_back"),
    ] {
        if menu_button(ui, label, cmd, same_clips) {
            let _ = crate::work::run(app, cmd, target.clone());
        }
    }
    // Split and join act on the edit selection, as their Edit menu items do; each is offered only
    // when it would change something there.
    let edits = clip_edit_items(app.engine.session(), c);
    if !edits.is_empty() {
        ui.rule();
        for (label, cmd) in edits {
            if menu_button(ui, label, cmd, true) {
                let _ = crate::work::run(app, cmd, json!({}));
            }
        }
    }
    ui.rule();
    // Rename's shortcut renames the first of those clips.
    if menu_button(ui, "Rename...", "clip.rename", shortcut_clips.first() == Some(&c)) {
        let name = app.engine.session().find_clip(c).map(|(_, x)| x.name.clone()).unwrap_or_default();
        app.dialogs.open_rename_clip(c, &name);
    }
    // Delete runs Clear, its shortcut, for a range selection. Selected clips it removes by id, while Clear clears
    // their span, which can take other material.
    let delete_as_shortcut = in_selection && app.engine.session().edit.selected_clips.is_empty();
    if menu_button(ui, "Delete", "edit.clear", delete_as_shortcut) {
        let s = app.engine.session();
        let selected: Vec<u64> = s.edit.selected_clips.iter().map(|id| id.0).collect();
        let track: Vec<u64> = s.find_clip(c).map(|(t, _)| t.0).into_iter().collect();
        if !in_selection {
            // The clicked clip alone: its Edit group's members don't join the selection, so Clear doesn't empty the
            // clip's span on their tracks.
            let _ = app.run("edit.select", json!({"clips": [c.0], "exact": true}));
            let _ = app.run("edit.clear", json!({}));
        } else if selected.is_empty() {
            let _ = app.run("edit.clear", json!({}));
        } else {
            // Selected clips go by id (an empty range), so clips between them that the span covers stay. The clicked
            // clip's track satisfies Clear's track check even when the track selection was emptied meanwhile.
            let _ = app.run("edit.clear", json!({"clips": selected, "tracks": track, "start": 0}));
        }
    }
}

/// A clip menu item with its translated label. When `same_as_shortcut` says clicking it does what the shortcut of
/// `cmd` does, it shows that shortcut as the menu bar does; otherwise it shows none, so the menu promises nothing the
/// keys would not do.
fn menu_button(ui: &mut Ui, label: &str, cmd: &str, same_as_shortcut: bool) -> bool {
    let mut button = crate::controls::Action::new(crate::localization::text(label));
    let mac = ui.ctx().os().is_mac();
    let shortcut = crate::keymap::shortcut_on(cmd, mac).map(|s| crate::shortcuts::display_shortcut(&s, mac));
    // No empty shortcut text (no shortcut, or a Mac Control chord off a Mac): it would leave a trailing space in the
    // item's accessible name.
    if same_as_shortcut && let Some(text) = shortcut.filter(|t| !t.is_empty()) {
        button = button.shortcut_text(text);
    }
    ui.add(button).clicked()
}

/// The split and join commands the clip menu offers for a right-click on `clicked`: (label, command id). They act on
/// the selected tracks and the selection range, so they are offered only when that selection reaches the clicked clip
/// (an insertion point counts when it is inside the clip or on its edge) and, when clips are selected, the clicked
/// clip is one of them; each only when it would act there. Separate needs a cut point strictly inside a clip and no
/// more than one clip in the selection on any track; Heal Separation needs a seam it would join; Consolidate, which
/// skips video tracks, needs a range that covers two or more clips on another track.
pub(super) fn clip_edit_items(s: &Session, clicked: ClipId) -> Vec<(&'static str, &'static str)> {
    let r = s.edit.selection;
    // A selected clip is checked too: clicking a track name moves the track selection but keeps the clip selection.
    let reached = s.find_clip(clicked).is_some_and(|(t, c)| {
        s.edit.selected_tracks.contains(&t) && if r.is_empty() { c.start <= r.start && r.start <= c.end() } else { c.range().overlaps(&r) }
    }) && (s.edit.selected_clips.is_empty() || s.edit.selected_clips.contains(&clicked));
    if !reached {
        return Vec::new();
    }
    let tracks: Vec<&Track> = s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id)).collect();
    let in_range = |t: &Track| t.clips().iter().filter(|c| if r.is_empty() { c.range().contains(r.start) } else { c.range().overlaps(&r) }).count();
    let points: &[Samples] = if r.is_empty() { &[r.start] } else { &[r.start, r.end] };
    // Separate leaves time- and edit-locked clips whole, so they offer no cut.
    let cuts = |t: &Track| t.clips().iter().any(|c| !ops::locked(c) && points.iter().any(|&p| p > c.start && p < c.end()));
    let mut items = Vec::new();
    if tracks.iter().all(|t| in_range(t) <= 1) && tracks.iter().any(|t| cuts(t)) {
        items.push(("Separate", "edit.separate"));
    }
    if ops::can_heal(s, &s.edit.selected_tracks, ops::heal_range(r)) {
        items.push(("Heal Separation", "edit.heal"));
    }
    // Consolidate skips video tracks, and refuses a range that holds a locked clip on any other selected track.
    let mut joined = tracks.iter().filter(|t| t.kind != soundcraft_model::TrackKind::Video);
    if !r.is_empty() && joined.clone().any(|t| in_range(t) >= 2) && !joined.any(|t| ops::holds_locked(s, t.id, r)) {
        items.push(("Consolidate", "edit.consolidate"));
    }
    items
}

/// Whether `c` is part of the edit selection: one of the selected clips or, when no clip is selected, a clip on a
/// selected track that the selected range overlaps. An insertion point selects nothing.
fn clip_in_selection(s: &Session, c: ClipId) -> bool {
    let ed = &s.edit;
    if !ed.selected_clips.is_empty() {
        return ed.selected_clips.contains(&c);
    }
    !ed.selection.is_empty() && s.find_clip(c).is_some_and(|(t, clip)| ed.selected_tracks.contains(&t) && clip.range().overlaps(&ed.selection))
}
