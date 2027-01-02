use super::automation::{auto_value, automation_id, dragged_value, lane_range, trim_delta};
use super::gain_line::SLIDE;
use super::input::{new_midi_clip, snap};
use super::layout::{lane_rect, rect, sample_at, x_of};
use super::{
    Arc, Clip, ClipId, Dialog, EditMode, Gesture, HashSet, Pos2, Range, Rect, Samples, Session, SoundApp, Spot, Tool, Track, TrackId, json, ops, pos2,
};
use soundcraft_model::{AutoParam, INSTRUMENT_AUTO_SLOT, TrackPlugins};
use std::borrow::Cow;
use std::collections::BTreeMap;

/// A Grabber gesture and the resolved move shown by its latest preview.
#[derive(Clone, Debug)]
pub struct ClipDrag {
    clips: Vec<ClipId>,
    group_companions: bool,
    grab_at: Samples,
    pub(super) delta: Samples,
    from: TrackId,
    to: TrackId,
    pub(super) plan: Arc<DragPlan>,
    /// The document revision `plan` was built against.
    plan_rev: u64,
    /// Alt (Option) is held: the drop leaves the clips and lands copies. Read every frame, so
    /// pressing or releasing it mid-drag switches, and what it is at the release decides.
    pub(super) copy: bool,
    /// Shift is held: the clips keep their time. Read as Alt is.
    vertical: bool,
    /// Alt changed in the release frame after the document did, and copying or not would land
    /// the clips somewhere the ghost wasn't drawn: the drop is cancelled.
    stale_turn: bool,
    /// The timeline position the pointer was last seen at, for a release that reports none.
    at: Samples,
}

impl ClipDrag {
    pub(super) fn new(ctx: &egui::Context, s: &Session, revision: u64, clip: ClipId, from: TrackId, grab_at: Samples) -> Self {
        let selected = s.edit.selected_clips.contains(&clip);
        let clips = if selected { s.edit.selected_clips.clone() } else { vec![clip] };
        // Also of a clip selected alone, as a click before the drag leaves it.
        let group_companions = clips.len() == 1;
        let plan = drag_plan(ctx, s, revision, &clips, group_companions, (from, from), grab_at);
        Self {
            clips,
            group_companions,
            grab_at,
            delta: 0,
            from,
            to: from,
            plan,
            plan_rev: revision,
            copy: false,
            vertical: false,
            stale_turn: false,
            at: grab_at,
        }
    }
}

/// The same bounded range drives the preview and the committed fade.
pub(super) fn fade_drag_range(clip: &Clip, fade_in: bool, to: Samples) -> Option<Range> {
    let end = clip.end();
    if clip.length <= 0 || end <= clip.start {
        return None;
    }
    Some(if fade_in {
        Range::new(clip.start, to.clamp(clip.start.saturating_add(1), end))
    } else {
        Range::new(to.clamp(clip.start, end.saturating_sub(1)), end)
    })
}

/// The range a crossfade pulled to `to` from the boundary between `clips` is asked for over: as far on both sides, and
/// clear of the clips' other fades and of the clips around them, whose fades it would change.
pub(super) fn crossfade_drag_range(track: &Track, clips: (ClipId, ClipId), to: Samples) -> Option<Range> {
    let find = |id| track.clips().iter().find(|c| c.id == id);
    let (a, b) = (find(clips.0)?, find(clips.1)?);
    let boundary = a.end();
    // A clip may be edit-locked while the drag is held.
    if b.start != boundary || a.edit_locked || b.edit_locked {
        return None;
    }
    let half = to.saturating_sub(boundary).saturating_abs();
    let (mut lo, mut hi) = (a.start.saturating_add(a.fade_in.len.max(1)), b.end().saturating_sub(b.fade_out.len.max(1)));
    for c in track.clips().iter().filter(|c| c.id != a.id && c.id != b.id) {
        // Create Fades crossfades neighbours in start order: with a clip between the two it would make plain fades.
        if (c.start, c.id.0) > (a.start, a.id.0) && (c.start, c.id.0) < (b.start, b.id.0) {
            return None;
        }
        if c.start < boundary {
            lo = lo.max(c.end());
        } else {
            hi = hi.min(c.start);
        }
    }
    let range = Range::new(boundary.saturating_sub(half).max(lo), boundary.saturating_add(half).min(hi));
    (range.start < boundary && boundary < range.end).then_some(range)
}

/// The overlap a crossfade drag would leave if released now, from the calculation the release runs.
pub(super) fn crossfade_drag_span(s: &Session, track: TrackId, clips: (ClipId, ClipId), to: Samples) -> Option<Range> {
    let range = crossfade_drag_range(s.track(track)?, clips, to)?;
    soundcraft_engine::edit::crossfade_span(s, s.find_clip(clips.0)?.1, s.find_clip(clips.1)?.1, range)
}

pub(super) fn fade_drag_preview(clip: &Clip, fade_in: bool, to: Samples) -> Option<soundcraft_model::Fade> {
    let range = fade_drag_range(clip, fade_in, to)?;
    let original = if fade_in { clip.fade_in } else { clip.fade_out };
    Some(soundcraft_model::Fade {
        len: range.end.saturating_sub(range.start),
        shape: if original.len > 0 { original.shape } else { soundcraft_model::FadeShape::SCurve },
        curvature: if original.len > 0 { original.curvature } else { 0.0 },
    })
}

pub(super) fn fade_curve_drag_value(fade: soundcraft_model::Fade, anchor: (f32, f32), height: f32, y: f32) -> f32 {
    fade.curvature_for_midpoint_gain(anchor.1 + (anchor.0 - y) / height.max(1.0))
}

/// The track row nearest `p`, held inside the timeline `tl`.
fn track_under(rows: &[(u64, [f32; 4])], tl: Rect, p: Pos2) -> Option<TrackId> {
    let inside = pos2(p.x.max(tl.min.x).min(tl.max.x), p.y.max(tl.min.y).min(tl.max.y));
    let gap = |r: &[f32; 4]| (r[1] - inside.y).max(inside.y - r[3]).max(0.0);
    rows.iter().min_by(|a, b| gap(&a.1).total_cmp(&gap(&b.1))).map(|(i, _)| TrackId(*i))
}

/// The clips' shift for a drag to `at`. Shift held keeps the drag vertical: no shift in time, and no
/// Grid snap either (Shuffle still takes the nearest slot, as its clips have no free position).
fn steered_delta(drag: &ClipDrag, s: &Session, at: Samples, m: egui::Modifiers) -> Samples {
    if m.shift && s.edit.edit_mode != EditMode::Shuffle {
        return 0;
    }
    move_delta(&drag.plan, s, drag.from, if m.shift { 0 } else { at - drag.grab_at }, m.command, m.alt)
}

/// Points a clip drag at `to_track` and the time `at`, as a copy while Alt is held and straight up
/// or down while Shift is.
fn steer_clips(drag: &mut ClipDrag, ctx: &egui::Context, s: &Session, revision: u64, to_track: Option<TrackId>, at: Samples) {
    if let Some(t) = to_track {
        drag.to = t;
    }
    drag.plan = drag_plan(ctx, s, revision, &drag.clips, drag.group_companions, (drag.from, drag.to), drag.grab_at);
    drag.plan_rev = revision;
    drag.at = at;
    let mods = ctx.input(|i| i.modifiers);
    (drag.copy, drag.vertical) = (mods.alt, mods.shift);
    drag.delta = steered_delta(drag, s, at, mods);
}

/// A clip move's last steer on release: see `drive_drag`.
fn steer_released_clips(drag: &mut ClipDrag, ctx: &egui::Context, s: &Session, revision: u64, to_track: Option<TrackId>, tl: Rect, p: Option<Pos2>) {
    let at = p.map_or(drag.at, |p| sample_at(s, tl, p.x).max(0));
    if drag.plan_rev == revision {
        steer_clips(drag, ctx, s, revision, to_track, at);
    } else {
        let mods = ctx.input(|i| i.modifiers);
        let alt = mods.alt;
        if (drag.copy, drag.vertical) != (alt, mods.shift) {
            let delta = steered_delta(drag, s, at, mods);
            drag.stale_turn = move_landings(&drag.plan, delta, alt) != move_landings(&drag.plan, drag.delta, drag.copy);
            (drag.copy, drag.vertical, drag.delta) = (alt, mods.shift, delta);
        }
    }
}

/// Continuous shuttle speed from horizontal pixel offset relative to the click origin.
/// A ±6 pt dead zone pauses cleanly; ~80 pt right/left runs at ±1× speed, scaling up to ±4×.
fn shuttle_speed(dx: f32) -> f32 {
    let mag = (dx.abs() - 6.0).max(0.0);
    (mag / 80.0).min(4.0) * dx.signum()
}

/// Drive an active Scrub or Shuttle gesture for this frame; returns true if handled.
fn drive_scrub(app: &mut SoundApp, ctx: &egui::Context, p: Pos2, at: Samples) -> bool {
    let Some(Gesture::Scrub { track, last, shuttle_origin_x }) = &app.gesture else {
        return false;
    };
    let (track, last, shuttle_origin_x) = (*track, *last, *shuttle_origin_x);
    let pos = if let Some(ox) = shuttle_origin_x {
        let speed = shuttle_speed(p.x - ox);
        let dt = if ctx.current_pass_index() == 0 { ctx.input(|i| i.stable_dt) } else { 0.0 };
        app.shuttle(track, last, speed, dt)
    } else {
        app.scrub(track, at);
        at
    };
    if let Some(Gesture::Scrub { last, .. }) = &mut app.gesture {
        *last = pos;
    }
    let _ = app.engine.execute("transport.locate", &json!({"at": pos}));
    ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    ctx.request_repaint();
    true
}

/// What an automation trim was begun on: the lane as it is, in its document, and what it drives.
#[derive(Debug, Clone, PartialEq)]
pub struct TrimSource {
    document: u64,
    lane: Option<soundcraft_model::AutomationLane>,
    /// Which send the slot holds and where it plays, or which plugin instance a parameter is of: one set alike that
    /// takes its place is another.
    drives: Option<(u64, String)>,
    /// What the control is set to, which is the line as long as it has no breakpoints.
    set_to: Option<f32>,
}

/// The [`TrimSource`] of `param` on `track` now, or `None` without the track.
pub(super) fn trim_source(app: &SoundApp, track: TrackId, param: &AutoParam) -> Option<TrimSource> {
    let t = app.engine.session().track(track)?;
    let drives = match param {
        AutoParam::SendLevel(slot) | AutoParam::SendPan(slot) | AutoParam::SendMute(slot) => {
            let slot = usize::from(*slot);
            t.mixer.sends.get(slot).and_then(Option::as_ref).map(|send| (app.engine.send_generation(track, slot), format!("{:?}", send.target)))
        }
        AutoParam::Plugin { slot, .. } => t.plugin_at(*slot).map(|insert| {
            let at = if *slot == INSTRUMENT_AUTO_SLOT { soundcraft_mix::INSTRUMENT_SLOT } else { usize::from(*slot) };
            (app.engine.state_generation(track, at), insert.plugin.clone())
        }),
        AutoParam::Volume | AutoParam::Pan(_) | AutoParam::Mute => None,
    };
    let lane = t.lane(param).filter(|lane| !lane.points.is_empty()).cloned();
    let set_to = lane.is_none().then(|| soundcraft_engine::cmd::current_value(t, param));
    Some(TrimSource { document: app.doc_epoch, lane, drives, set_to })
}

/// Runs before anything is painted, against the last frame's layout.
pub(super) fn drive_drag(app: &mut SoundApp, ctx: &egui::Context) {
    if app.gesture.is_none() || matches!(app.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. } | Gesture::Pan { .. })) {
        return;
    }
    // Escape reaches a Zoom drag as an egui key or, with a framework control focused, as the window's cancel.
    if matches!(app.gesture, Some(Gesture::ZoomBox { .. })) && (crate::framework::take_escape(ctx) || app.engine.session().edit.tool != Tool::Zoom) {
        app.gesture = None;
        return;
    }
    let (s, tl) = (app.engine.session_arc(), rect(app.edit_layout.timeline));
    if let Some(Gesture::Comp { track, main, playlist, clips, .. }) = &app.gesture {
        let take = s.track(*track).filter(|t| t.active_playlist == *main).and_then(|t| t.playlists.get(*playlist));
        if take.is_none_or(|p| !p.clips.iter().map(|c| &c.id).eq(clips)) || crate::framework::take_escape(ctx) {
            app.gesture = None;
            return;
        }
    }
    // An undo, a command or another document may put something else in the place of the lane that was pressed. Other
    // tracks change all the time while they write automation.
    // The line may also be gone from the window, with another view on the track or the track itself hidden.
    if let Some(Gesture::TrimAutomation { track, param, was, .. }) = &app.gesture
        && (was.is_none()
            || trim_source(app, *track, param) != *was
            || s.track(*track).and_then(super::automation::shown_automation).as_ref() != Some(param)
            || !app.edit_layout.rows.iter().any(|(id, _)| *id == track.0))
    {
        app.gesture = None;
        ctx.stop_dragging();
        return;
    }
    let p = ctx.pointer_latest_pos();
    // A macOS Control+drag scrub keeps going while the physical primary button is held, even when
    // the Control+click remapping has already delivered its synthesized secondary release.
    let scrub_held = matches!(app.gesture, Some(Gesture::Scrub { .. })) && app.mac_ctrl_primary_down;
    // A button may be down again since the release, pressed in the same input.
    let released = if scrub_held { None } else { released_at(ctx) };
    if super::folder_block::drive(app, ctx, &s, tl, released.or(p)) {
        return;
    }
    let held = ctx.input(|i| i.pointer.any_down());
    // A Pencil stroke or an automation trim is only a preview until a real release. Escape, even
    // alongside that release, and losing the gesture without a release discard it.
    if matches!(app.gesture, Some(Gesture::Pencil { .. } | Gesture::TrimAutomation { .. }))
        && (crate::framework::take_escape(ctx) || released.is_none() && !held)
    {
        app.gesture = None;
        ctx.stop_dragging();
        ctx.request_repaint();
        return;
    }
    if !scrub_held && (released.is_some() || !held) {
        // The pointer may have moved in the same input as the release: before it, and on after it.
        let p = released.or(p);
        // A move, or an Alt press or let-go, in the same input as the release still decides the
        // drop: where it lands, on which track, and whether it copies. If the document changed
        // since the last frame, the painted plan stands, so the drop commits what was shown or
        // is cancelled, never rebuilt against clips the ghost didn't show. An Alt change then
        // stands only if copying or not lands the clips where the ghost was drawn. A release with
        // no pointer position keeps the last one, and still reads Alt.
        if let Some(Gesture::MoveClips(drag)) = &mut app.gesture {
            let to_track = p.and_then(|p| track_under(&app.edit_layout.rows, tl, p));
            steer_released_clips(drag, ctx, &s, app.engine.revision, to_track, tl, p);
        } else if let Some(p) = released {
            // Every other drag ends where the button was let go too, in the same undo step.
            follow_pointer(app, ctx, p, false);
        }
        finish_drag(app, &s, tl, p);
        // What a press in the same input begins is an undo step of its own.
        app.end_idle_merge();
        return;
    }
    if let Some(p) = p {
        follow_pointer(app, ctx, p, true);
    }
}

/// Where the first release that left no button down was, if that is in this input. A drag goes on while any button is down,
/// so another one may have been clicked before, and any of them pressed after.
pub(super) fn released_at(ctx: &egui::Context) -> Option<Pos2> {
    use egui::PointerButton::{Extra1, Extra2, Middle, Primary, Secondary};
    ctx.input(|i| {
        // Back from the end of the input, with how many buttons are down there.
        let mut down = [Primary, Secondary, Middle, Extra1, Extra2].into_iter().filter(|b| i.pointer.button_down(*b)).count();
        let mut at = None;
        for event in i.events.iter().rev() {
            match event {
                egui::Event::PointerButton { pressed: true, .. } => down = down.saturating_sub(1),
                egui::Event::PointerButton { pos, .. } => {
                    if down == 0 {
                        at = Some(*pos);
                    }
                    down += 1;
                }
                _ => {}
            }
        }
        at
    })
}

/// Take the gesture to where the pointer is, or was let go: `p`. Held past the edge of the timeline, it scrolls.
fn follow_pointer(app: &mut SoundApp, ctx: &egui::Context, p: Pos2, held: bool) {
    let (s, tl) = (app.engine.session_arc(), rect(app.edit_layout.timeline));
    let at = sample_at(&s, tl, p.x).max(0);
    if super::gain_line::drive(app, &s, tl, p, at) || super::input::drive_clip_gain(app, ctx, &s, p) || drive_scrub(app, ctx, p, at) {
        return;
    }
    let inside = pos2(p.x.max(tl.min.x).min(tl.max.x), p.y.max(tl.min.y).min(tl.max.y));
    let rows = &app.edit_layout.rows;
    let to_track = track_under(rows, tl, p);
    let mut invalid_fade = false;
    match &mut app.gesture {
        Some(Gesture::Select { track, tracks, kept, .. }) => {
            let row_of = |t: TrackId| rows.iter().position(|(i, _)| *i == t.0);
            if let (Some(a), Some(b)) = (row_of(*track), to_track.and_then(row_of)) {
                let spanned = a.min(b)..=a.max(b);
                // Session order, as edit.select stores it; a kept track without a row (hidden) stays selected.
                // One set per update, so a long session is not searched once per track.
                let mut wanted: std::collections::HashSet<u64> = rows.get(spanned).into_iter().flatten().map(|(i, _)| *i).collect();
                wanted.extend(edit_group_members(&s, &wanted).into_iter().chain(kept.iter().map(|t| t.0)));
                *tracks = s.tracks.iter().map(|t| t.id).filter(|t| wanted.contains(&t.0)).collect();
            }
        }
        Some(Gesture::Comp { from_x, from, to, .. }) => {
            let away = |x: f32| (p.x - x).abs() > ctx.options(|o| o.input_options.max_click_dist);
            *from_x = from_x.filter(|x| !away(*x));
            // The view may have scrolled or zoomed since the press.
            *to = (from_x.is_none() && away(x_of(&s, tl, *from))).then(|| snap(&s, at));
        }
        Some(Gesture::MoveClips(drag)) => steer_clips(drag, ctx, &s, app.engine.revision, to_track, at),
        Some(Gesture::Block(_)) => {}
        Some(Gesture::TrimStart { clip, to, .. }) => *to = trim_drag_snap(&s, *clip, at, true, ctx.input(|i| i.modifiers.command)),
        Some(Gesture::TrimEnd { clip, to, .. }) => *to = trim_drag_snap(&s, *clip, at, false, ctx.input(|i| i.modifiers.command)),
        Some(Gesture::MidiClip { to, .. }) => *to = at,
        Some(Gesture::Fade { clip, fade_in, to, .. }) => {
            if let Some(range) = s.find_clip(*clip).and_then(|(_, c)| fade_drag_range(c, *fade_in, at)) {
                *to = if *fade_in { range.end } else { range.start };
            } else {
                invalid_fade = true;
            }
        }
        Some(Gesture::Crossfade { to, .. }) => *to = at,
        Some(Gesture::FadeCurve { clip, fade_in, curvature, anchor, height }) => {
            if let Some((_, c)) = s.find_clip(*clip).filter(|(_, c)| c.length > 0) {
                let fade = if *fade_in { c.fade_in } else { c.fade_out };
                if fade.len > 0 {
                    *curvature = fade_curve_drag_value(fade, *anchor, *height, p.y);
                } else {
                    invalid_fade = true;
                }
            } else {
                invalid_fade = true;
            }
        }
        Some(Gesture::Breakpoint { track, param, at: from, start, anchor, slid }) => {
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
                && let Some(points) = t.lane(param).map(|l| l.points.as_slice())
                && let Some(i) = points.iter().position(|pt| pt.at == *from)
            {
                let lane = lane_rect(&s, t, rect(*row), tl);
                let after = i.checked_sub(1).and_then(|j| points.get(j)).map_or(0, |pt| pt.at.saturating_add(1));
                // The last point stops one sample short of the end of the timeline: past it the engine
                // would clamp the point and the drag would lose track of it, and at the very end it
                // could no longer move (see below).
                let before = points.get(i + 1).map_or(soundcraft_time::MAX_POSITION - 1, |pt| pt.at.saturating_sub(1));
                // `automation.clear` can't name a point at the last possible position on its own: the
                // range would be empty, and an empty range clears the whole lane. Such a point keeps
                // its place, and only its value follows the drag. So does one that is dragged straight up or down.
                *slid |= (p.x - anchor.x).abs() >= SLIDE;
                let fixed = !*slid || from.saturating_add(1) > soundcraft_time::MAX_POSITION;
                let to = if fixed { *from } else { snap(&s, at).clamp(after, before.max(after)) };
                let value = dragged_value(lane, lane_range(t, param), *start, anchor.y - p.y);
                if to != *from || points.get(i).is_some_and(|pt| (pt.value - value).abs() > 1e-6) {
                    let (key, pid) = (format!("breakpoint:{}", track.0), automation_id(param));
                    // The new point first: if the engine refuses it, the old one stays and the user is told.
                    match app.engine.execute_merged("automation.set_point", &json!({"track": track.0, "param": pid, "at": to, "value": value}), &key)
                    {
                        Ok(_) => {
                            if to != *from {
                                let clear = json!({"track": track.0, "param": pid, "start": *from, "end": from.saturating_add(1)});
                                let _ = app.engine.execute_merged("automation.clear", &clear, &key);
                            }
                            *from = to;
                        }
                        Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
                    }
                }
            }
        }
        Some(Gesture::TrimAutomation { track, param, from, delta, .. }) => {
            if let Some(t) = s.track(*track)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
            {
                *delta = trim_delta(lane_rect(&s, t, rect(*row), tl), lane_range(t, param), *from - p.y);
            }
        }
        Some(Gesture::Pencil { track, points }) => {
            if let Some(t) = s.track(*track)
                && let Some(param) = super::automation::shown_automation(t)
                && let Some((_, row)) = rows.iter().find(|(i, _)| *i == t.id.0)
            {
                let lane = lane_rect(&s, t, rect(*row), tl);
                let at = at.min(soundcraft_time::MAX_POSITION - 1);
                let value = auto_value(lane, lane_range(t, &param), p.y);
                // Preserve vertical motion and close pointer samples; a horizontal
                // distance threshold discards the latest point when drawing slowly.
                if points.last().is_none_or(|&(a, v)| a != at || v != value) {
                    points.push((at, value));
                    ctx.request_repaint();
                }
            }
        }
        Some(Gesture::ZoomBox { .. }) => {
            app.zoom_drag.current = inside.x;
            ctx.request_repaint();
        }
        _ => {}
    }
    if invalid_fade {
        app.gesture = None;
    }
    if let Some(Gesture::Select { anchor, tracks, hold, .. }) = &app.gesture {
        let to = snap(&s, at);
        let (lo, hi) = hold.map_or((to.min(*anchor), to.max(*anchor)), |h| (h.start.min(to), h.end.max(to)));
        let r = Range::new(lo, hi);
        if *tracks != s.edit.selected_tracks || r != s.edit.selection {
            let ids: Vec<u64> = tracks.iter().map(|x| x.0).collect();
            let _ = app.run("edit.select", json!({"tracks": ids, "start": r.start, "end": r.end, "exact": true}));
        }
    }
    let out = match app.gesture {
        Some(Gesture::Select { .. } | Gesture::MoveClips(_) | Gesture::Block(_)) => p - inside,
        // A take's range stays on its lane.
        Some(Gesture::Comp { from_x: None, .. }) => egui::vec2(p.x - inside.x, 0.0),
        _ => egui::Vec2::ZERO,
    };
    if held && out != egui::Vec2::ZERO {
        let k = 12.0 * ctx.input(|i| i.stable_dt).min(0.1);
        if out.x != 0.0 {
            let _ = app.engine.execute("view.scroll", &json!({"by_px": out.x * k}));
        }
        app.edit_layout.scroll_by(out.y * k, tl.height());
        // Drawn where it is after the scroll: a release without another move then drops it there.
        let scrolled = app.engine.session_arc();
        super::folder_block::drive(app, ctx, &scrolled, tl, Some(p));
        ctx.request_repaint();
    }
}

/// Members of the active edit groups that touch `of`. A Shift selection adds them only for the tracks the press or drag
/// reaches and is sent exact: `edit.select` would otherwise expand the groups of every kept track, hidden ones too.
pub(super) fn edit_group_members(s: &Session, of: &std::collections::HashSet<u64>) -> Vec<u64> {
    s.groups
        .iter()
        .filter(|g| g.active && g.edit && g.members.iter().any(|m| of.contains(&m.0)))
        .flat_map(|g| g.members.iter().map(|m| m.0))
        .collect()
}

fn finish_drag(app: &mut SoundApp, s: &Session, tl: Rect, p: Option<Pos2>) {
    match app.gesture.take() {
        Some(Gesture::MoveClips(drag)) => drop_clips(app, &drag),
        Some(Gesture::Comp { track, playlist, anchor, to: Some(to), .. }) if to != anchor => {
            let (start, end) = (anchor.min(to), anchor.max(to));
            let _ = app.run("edit.select", json!({"tracks": [track.0], "start": start, "end": end, "exact": true}));
            let _ = app.run("track.playlist_promote", json!({"track": track.0, "playlist": playlist, "start": start, "end": end}));
        }
        Some(Gesture::Block(drag)) => super::folder_block::release(app, &drag),
        Some(Gesture::Fade { clip, fade_in, to, .. }) => {
            let to = p.map_or(to, |p| sample_at(s, tl, p.x).max(0));
            if let Some(fade) = s.find_clip(clip).and_then(|(_, c)| fade_drag_preview(c, fade_in, to)) {
                let _ = app.run(
                    "edit.fades_create",
                    json!({"clip": clip.0, "side": if fade_in { "in" } else { "out" }, "length": fade.len, "shape": fade.shape.label(), "curvature": fade.curvature}),
                );
            }
        }
        Some(Gesture::Crossfade { track, clips, to }) => {
            let to = p.map_or(to, |p| sample_at(s, tl, p.x).max(0));
            if let Some(r) = s.track(track).and_then(|t| crossfade_drag_range(t, clips, to)) {
                let _ = app.run("edit.fades_create", json!({"tracks": [track.0], "start": r.start, "end": r.end}));
            }
        }
        Some(Gesture::FadeCurve { clip, fade_in, curvature, anchor, height }) => {
            if let Some((_, c)) = s.find_clip(clip).filter(|(_, c)| c.length > 0) {
                let fade = if fade_in { c.fade_in } else { c.fade_out };
                let curvature = p.map_or(curvature, |p| fade_curve_drag_value(fade, anchor, height, p.y));
                if fade.len > 0 && (fade.curvature - curvature).abs() > 1e-6 {
                    let _ = app.run(
                        "edit.fades_create",
                        json!({"clip": clip.0, "side": if fade_in { "in" } else { "out" }, "length": fade.len, "shape": fade.shape.label(), "curvature": curvature}),
                    );
                }
            }
        }
        Some(Gesture::TrimStart { clip, to, .. }) => trim_clip(app, clip, to, true),
        Some(Gesture::TrimEnd { clip, to, .. }) => trim_clip(app, clip, to, false),
        Some(Gesture::MidiClip { track, from, to }) => new_midi_clip(app, s, track, from, to),
        Some(Gesture::TrimAutomation { track, param, range, delta, .. }) if delta != 0.0 => {
            let mut p = json!({"track": track.0, "param": automation_id(&param), "delta": delta});
            if let Some(r) = range {
                (p["start"], p["end"]) = (json!(r.start), json!(r.end));
            }
            let _ = app.run("automation.trim", p);
        }
        Some(Gesture::Pencil { track, points }) => {
            if let Some(param) = s.track(track).and_then(super::automation::shown_automation) {
                write_stroke(app, track, &automation_id(&param), &points);
            }
        }
        Some(Gesture::ZoomBox { start }) => {
            let crate::ZoomDrag { out, current, .. } = std::mem::take(&mut app.zoom_drag);
            if out {
                // The pressed spot stays under the pointer, as for an Alt-click.
                let x = start.clamp(tl.min.x, tl.max.x) - tl.min.x;
                let _ = app.run("view.zoom_by", json!({"factor": 0.5, "x": x}));
            } else {
                let release_x = p.map_or(current, |point| point.x.clamp(tl.min.x, tl.max.x));
                let (a, b) = zoom_drag_samples(s, tl, start, release_x);
                if b > a {
                    let spp = ((b - a) as f64 / f64::from(tl.width())).max(0.25);
                    let _ = app.run("view.zoom_set", json!({"samples_per_px": spp}));
                    let _ = app.run("view.scroll", json!({"to": a}));
                }
            }
            // A box that covers no samples still ends the gesture, as a click does.
            let _ = app.run("edit.zoom_complete", json!({}));
        }
        Some(Gesture::Scrub { .. }) => {
            app.end_scrub();
        }
        _ => {}
    }
}

/// Converts the clamped drag rectangle used by the preview into its committed sample range.
pub(super) fn zoom_drag_samples(s: &Session, timeline: Rect, start_x: f32, release_x: f32) -> (Samples, Samples) {
    let start_x = start_x.clamp(timeline.min.x, timeline.max.x);
    let x = release_x.clamp(timeline.min.x, timeline.max.x);
    (sample_at(s, timeline, start_x.min(x)), sample_at(s, timeline, start_x.max(x)))
}

/// The curve that a Pencil stroke leaves: where it went back over itself, only its later part.
pub(super) fn stroke_curve(points: &[(Samples, f32)]) -> BTreeMap<Samples, f32> {
    let mut curve = BTreeMap::new();
    let mut last = None;
    for &(at, value) in points {
        let from = last.replace(at).unwrap_or(at);
        // Monotone samples usually cross no earlier points. Look only in the
        // traversed interval rather than rescanning the accumulated curve on
        // each sample (the held Pencil also needs this function each frame).
        if from != at {
            use std::ops::Bound::Excluded;
            let overwritten: Vec<_> = curve.range((Excluded(from.min(at)), Excluded(from.max(at)))).map(|(&t, _)| t).collect();
            for t in overwritten {
                curve.remove(&t);
            }
        }
        curve.insert(at, value);
    }
    curve
}

/// Puts a Pencil stroke in the place of the breakpoints under it, in one undo step.
fn write_stroke(app: &mut SoundApp, track: TrackId, param: &str, points: &[(Samples, f32)]) {
    let key = format!("pencil:{}", track.0);
    let mut last = None;
    for (at, value) in stroke_curve(points) {
        // Nothing lies between a point and itself, so the first one takes no others away.
        let from = last.replace(at).unwrap_or(at);
        let point = json!({"track": track.0, "param": param, "at": at, "value": value, "from": from});
        if let Err(e) = app.engine.execute_merged("automation.set_point", &point, &key) {
            app.ui.say(crate::localization::error_text(&e.to_string()));
            return;
        }
    }
}

/// Grid snapping while dragging; holding Cmd/Ctrl swaps Grid and Slip.
pub(super) fn drag_snap(s: &Session, at: Samples, flip: bool) -> Samples {
    drag_snap_excluding(s, at, flip, &[])
}

/// Grid snapping that ignores boundaries belonging to clips changed by the gesture.
pub(super) fn drag_snap_excluding(s: &Session, at: Samples, flip: bool, excluded: &[ClipId]) -> Samples {
    if s.edit.edit_mode.is_grid() != flip { s.snap_to_grid_excluding(at, excluded) } else { at }
}

/// Snap a trim while preserving the clip edge when the pointer returns to its origin.
pub(super) fn trim_drag_snap(s: &Session, clip: ClipId, at: Samples, start: bool, flip: bool) -> Samples {
    let origin = s.find_clip(clip).map(|(_, clip)| if start { clip.start } else { clip.end() });
    if origin == Some(at) { at } else { drag_snap_excluding(s, at, flip, &[clip]) }
}

/// The resolved clip move shared by the held gesture, its ghost and the drop.
#[derive(Debug)]
pub(super) struct DragPlan {
    pub(super) dest: Option<Vec<(TrackId, TrackId)>>,
    /// Why there is no `dest` when a track is too narrow for one of the clips.
    refusal: Option<String>,
    pub(super) groups: Vec<(TrackId, Samples, Vec<Samples>)>,
    /// The Shuffle slots for a copy, which leaves the clips (and so their slots) in place.
    copy_groups: Vec<(TrackId, Samples, Vec<Samples>)>,
    pub(super) moving: Vec<MovingClip>,
    clips: Vec<ClipId>,
    mode: EditMode,
    moving_ids: Vec<ClipId>,
    grabbed: Option<Clip>,
    /// The clip a drag places when that is not the earliest: the one that was grabbed, except in Shuffle, where the
    /// earliest takes a slot, and in Spot, where the dialog asks for its place.
    anchor: Option<ClipId>,
    /// Outside Shuffle, how the drop places the clips.
    time: Option<LandingTime>,
}

/// What a drop outside Shuffle places the moving clips by, as `edit.move_clips` does: MIDI clips fit the tempo where
/// they land.
#[derive(Debug)]
struct LandingTime {
    tempo: soundcraft_time::TempoMap,
    sr: soundcraft_time::SampleRate,
    /// Where the clip that goes exactly as far as the drag starts.
    origin: Samples,
    /// The moving clips, in the order of [`DragPlan::moving`].
    clips: Vec<ops::Moving>,
}

impl LandingTime {
    fn new(s: &Session, moving: &[MovingClip], anchor: Option<ClipId>, dest: &[(TrackId, TrackId)]) -> LandingTime {
        let clips = moving.iter().map(|c| {
            let midi = s.track(c.track).is_some_and(|t| t.kind.is_midi());
            let on_bars = s.track(ops::lands(dest, c.track)).is_some_and(|t| t.ticks_timebase);
            ops::Moving { range: Range::new(c.start, c.start.saturating_add(c.length)), midi, on_bars }
        });
        let origin = moving.iter().filter(|c| anchor.is_none_or(|a| a == c.id)).map(|c| c.start).min().unwrap_or(0);
        LandingTime { tempo: s.tempo.clone(), sr: s.sample_rate, origin, clips: clips.collect() }
    }

    fn landings(&self, delta: Samples) -> Vec<Range> {
        let t = ops::TimeCtx { tempo: &self.tempo, sr: self.sr };
        let delta = ops::limited_together(t, &self.clips, self.origin, delta);
        self.clips.iter().map(|c| ops::landing(t, *c, self.origin, delta)).collect()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct MovingClip {
    id: ClipId,
    pub(super) track: TrackId,
    pub(super) start: Samples,
    pub(super) length: Samples,
    visible: bool,
}

impl MovingClip {
    /// Its range when it starts at `start`, as long as it is.
    fn at(&self, start: Samples) -> Range {
        Range::new(start, start.saturating_add(self.length))
    }
}

fn movable_clips<'a>(s: &'a Session, ids: &'a HashSet<ClipId>) -> impl Iterator<Item = MovingClip> + 'a {
    s.tracks.iter().flat_map(move |t| {
        t.clips().iter().filter(move |c| ids.contains(&c.id) && !ops::locked(c)).map(move |c| MovingClip {
            id: c.id,
            track: t.id,
            start: c.start,
            length: c.length,
            visible: super::tracks::in_edit_window(s, t),
        })
    })
}

/// A horizontal Slip or Grid drag of one clip carries whole clips in the grabbed time span
/// on other visible tracks in its active edit groups.
fn horizontal_move_clips<'a>(s: &Session, clips: &'a [ClipId], group_companions: bool, from: TrackId, to: TrackId) -> Cow<'a, [ClipId]> {
    let [anchor] = clips else { return Cow::Borrowed(clips) };
    if !group_companions || from != to || !matches!(s.edit.edit_mode, EditMode::Slip | EditMode::Grid | EditMode::GridRelative) {
        return Cow::Borrowed(clips);
    }
    let Some((_, grabbed)) = s.find_clip(*anchor).filter(|(t, c)| *t == from && !ops::locked(c)) else { return Cow::Borrowed(clips) };
    let members: HashSet<TrackId> =
        s.groups.iter().filter(|g| g.active && g.edit && g.members.contains(&from)).flat_map(|g| g.members.iter().copied()).collect();
    if members.is_empty() {
        return Cow::Borrowed(clips);
    }
    let mut companions = s
        .tracks
        .iter()
        .filter(|t| t.id != from && members.contains(&t.id) && super::tracks::in_edit_window(s, t))
        .flat_map(|t| t.clips())
        .filter(|c| c.start >= grabbed.start && c.end() <= grabbed.end() && !ops::locked(c))
        .map(|c| c.id);
    let Some(first) = companions.next() else { return Cow::Borrowed(clips) };
    let mut moved = vec![*anchor, first];
    moved.extend(companions);
    Cow::Owned(moved)
}

/// The [`DragPlan`] for `clips` grabbed at `grab_at` on track `from` and dragged onto `to`, kept
/// until the document, the Edit mode or the target changes.
fn drag_plan(
    ctx: &egui::Context,
    s: &Session,
    revision: u64,
    clips: &[ClipId],
    group_companions: bool,
    (from, to): (TrackId, TrackId),
    grab_at: Samples,
) -> Arc<DragPlan> {
    type Key = (u64, EditMode, Vec<ClipId>, bool, TrackId, TrackId, Samples);
    let id = egui::Id::unique("clip_drag_plan");
    let key: Key = (revision, s.edit.edit_mode, clips.to_vec(), group_companions, from, to, grab_at);
    if let Some((k, plan)) = ctx.data(|d| d.get_temp::<(Key, Arc<DragPlan>)>(id))
        && k == key
    {
        return plan;
    }
    let plan = Arc::new(build_plan(s, clips, group_companions, (from, to), grab_at));
    ctx.data_mut(|d| d.insert_temp(id, (key, Arc::clone(&plan))));
    plan
}

/// The plan of a clip drag on `s` as it is now (see [`drag_plan`], which keeps it per frame).
fn build_plan(s: &Session, clips: &[ClipId], group_companions: bool, (from, to): (TrackId, TrackId), grab_at: Samples) -> DragPlan {
    let clips = horizontal_move_clips(s, clips, group_companions, from, to);
    let clips = clips.as_ref();
    let dest = if to == from { Some(Vec::new()) } else { ops::destinations(s, clips, from, to) };
    let refusal = dest.as_ref().and_then(|dest| ops::move_refusal(s, clips, dest));
    let dest = dest.filter(|_| refusal.is_none());
    let slots = |lifted: &[ClipId]| match &dest {
        Some(d) if s.edit.edit_mode == EditMode::Shuffle => {
            ops::shuffle_groups(s, clips, d).into_iter().map(|(t, first)| (t, first, ops::shuffle_slots(s, t, lifted))).collect()
        }
        _ => Vec::new(),
    };
    let (groups, copy_groups) = (slots(clips), slots(&[]));
    let ids: HashSet<ClipId> = clips.iter().copied().collect();
    let movable = |c: &&Clip| ids.contains(&c.id) && !ops::locked(c);
    let moving: Vec<_> = movable_clips(s, &ids).collect();
    let moving_ids = moving.iter().map(|c| c.id).collect();
    let mine: Vec<&Clip> = s.track(from).map(|t| t.clips().iter().filter(movable).collect()).unwrap_or_default();
    let grabbed = mine.iter().rev().find(|c| c.range().contains(grab_at)).or_else(|| mine.iter().min_by_key(|c| c.start)).map(|c| (*c).clone());
    let first = moving.iter().map(|c| c.start).min();
    let anchor = grabbed.as_ref().filter(|c| Some(c.start) != first && !matches!(s.edit.edit_mode, EditMode::Shuffle | EditMode::Spot)).map(|c| c.id);
    let time = (s.edit.edit_mode != EditMode::Shuffle).then(|| LandingTime::new(s, &moving, anchor, dest.as_deref().unwrap_or_default()));
    DragPlan { dest, refusal, groups, copy_groups, moving, clips: clips.to_vec(), mode: s.edit.edit_mode, moving_ids, grabbed, anchor, time }
}

impl DragPlan {
    /// The Shuffle groups and slots a move, or a `copy`, lands on.
    fn slots(&self, copy: bool) -> &[(TrackId, Samples, Vec<Samples>)] {
        if copy { &self.copy_groups } else { &self.groups }
    }
}

/// Where each moving clip of `plan` lands when dragged by `delta`: its id, the track it goes to
/// and its new place, as `edit.move_clips` puts it, or its copy with `copy` (in Shuffle, on the
/// target track's nearest slot; elsewhere no further left than takes the earliest clip to zero, and straight up or down no change in time).
/// Empty when the clips cannot land on the target.
pub(super) fn move_landings(plan: &DragPlan, delta: Samples, copy: bool) -> Vec<(ClipId, TrackId, Range)> {
    let Some(dest) = &plan.dest else { return Vec::new() };
    // No move on the same track is no edit at all: the drop runs nothing, even in Shuffle where
    // a clip off a slot would otherwise be drawn on the nearest one.
    if delta == 0 && dest.is_empty() {
        return plan.moving.iter().map(|clip| (clip.id, clip.track, clip.at(clip.start))).collect();
    }
    if let Some(time) = &plan.time {
        return plan.moving.iter().zip(time.landings(delta)).map(|(clip, there)| (clip.id, ops::lands(dest, clip.track), there)).collect();
    }
    plan.moving
        .iter()
        .map(|clip| {
            let (id, start) = (clip.id, clip.start);
            let d = ops::lands(dest, clip.track);
            let start = plan.slots(copy).iter().find(|g| g.0 == d).map_or(start.saturating_add(delta), |(_, first, slots)| {
                ops::nearest_slot(slots, first.saturating_add(delta)).saturating_add(start - first)
            });
            (id, d, clip.at(start))
        })
        .collect()
}

/// What the ghost of a clip drag draws: each moving clip with the track and place it lands on
/// (see [`move_landings`]), leaving out a copy that would land on its own clip, which the drop
/// doesn't make (see `ops::shuffle_copy`). The lanes and the landing outlines both use it.
pub(super) fn ghost_landings(drag: &ClipDrag) -> impl Iterator<Item = (MovingClip, TrackId, Range)> + '_ {
    drag.plan
        .moving
        .iter()
        .zip(move_landings(&drag.plan, drag.delta, drag.copy))
        .filter(|(clip, (_, d, there))| !(drag.copy && *d == clip.track && there.start == clip.start))
        .map(|(clip, (_, d, there))| (*clip, d, there))
}

/// The moving clips of a clip drag that land on `track`, each a copy placed where the drop will
/// leave it, so the lane can draw them (waveform included) before release. The plan is cached per
/// target, and only the clips that land on this track inside `view` are looked up and copied.
pub(super) fn move_lane_preview(app: &SoundApp, s: &Session, track: TrackId, view: Range) -> Vec<Clip> {
    let Some(Gesture::MoveClips(drag)) = &app.gesture else { return Vec::new() };
    let mut out = Vec::new();
    for (clip, d, there) in ghost_landings(drag) {
        let (id, from) = (clip.id, clip.track);
        if d != track || !there.overlaps(&view) {
            continue;
        }
        let Some(c) = s.track(from).and_then(|t| t.clips().iter().find(|c| c.id == id)) else { continue };
        let mut c = c.clone();
        (c.start, c.length) = (there.start, there.len());
        out.push(c);
    }
    // In the order the playlist sorts them on release.
    out.sort_by_key(|c| (c.start, c.id.0));
    out
}

/// How far a Grabber drag by `raw` from track `from` takes the clips, or their copies with
/// `copy`, in the current Edit mode. Shuffle lands the earliest clip bound for the target track
/// on a slot there, as `edit.move_clips` does; Grid snaps the grabbed clip.
fn move_delta(plan: &DragPlan, s: &Session, from: TrackId, raw: Samples, flip: bool, copy: bool) -> Samples {
    let track_changed = plan.dest.as_ref().is_some_and(|dest| ops::lands(dest, from) != from);
    if raw == 0 && !track_changed {
        return 0;
    }
    let mode = s.edit.edit_mode;
    if mode == EditMode::Shuffle {
        let to = plan.dest.as_ref().map_or(from, |d| ops::lands(d, from));
        plan.slots(copy)
            .iter()
            .find(|g| g.0 == to)
            .map_or(raw, |(_, first, slots)| ops::nearest_slot(slots, first.saturating_add(raw)).saturating_sub(*first))
    } else if mode.is_grid() != flip
        && let Some(c) = &plan.grabbed
    {
        // A copy leaves the clips, so their edges stay grid points it can snap to.
        ops::grid_delta(s, c, raw, mode == EditMode::GridRelative, if copy { &[] } else { &plan.moving_ids })
    } else {
        raw
    }
}

/// The dragged clips with one from the grabbed track first: `edit.move_clips` sends that track to
/// the target and the others along with it.
fn grabbed_first(s: &Session, clips: &[ClipId], from: TrackId) -> Vec<ClipId> {
    let mut v = clips.to_vec();
    v.sort_by_key(|c| s.find_clip(*c).is_none_or(|(t, _)| t != from));
    v
}

fn drop_clips(app: &mut SoundApp, drag: &ClipDrag) {
    // Before the drop is checked: a take placed as the clips land could change where they fit, or
    // lie where they land, where the ghost never showed it.
    let landings: Vec<_> = ghost_landings(drag).map(|(_, track, there)| (track, there)).collect();
    let covers_unshown = app.would_cover_unshown_take(&landings);
    let (plan, delta, from, to) = (&drag.plan, drag.delta, drag.from, drag.to);
    let s = app.engine.session();
    // Treat a structural change as a cancelled drag. The engine skips missing or locked
    // clips, so letting this command run on an invalid plan could move only part of it.
    // Group membership does not matter here: the ghost already showed the resolved IDs.
    let Some(dest) = &plan.dest else {
        // A track the clips can't land on: say so in the command's own words, so it reads (and
        // is translated) the same as when the command refuses it.
        let why = plan.refusal.as_deref().unwrap_or("the clips can't land there: past the last track, or on a track that can't hold them");
        refuse_drop(app, crate::localization::error_text(why));
        return;
    };
    let ids = plan.clips.iter().copied().collect();
    if drag.stale_turn
        || plan.mode != s.edit.edit_mode
        || !movable_clips(s, &ids).eq(plan.moving.iter().copied())
        || (from != to && ops::destinations(s, &plan.clips, from, to).as_ref() != Some(dest))
        // The clips around the landing may have changed too (a Shuffle slot moves with them):
        // the drop has to land where the ghost was drawn, or not at all.
        || move_landings(plan, delta, drag.copy) != move_landings(&build_plan(s, &plan.clips, false, (from, to), drag.grab_at), delta, drag.copy)
        || covers_unshown
    {
        refuse_changed_drop(app);
        return;
    }
    let spot = Spot::clips(s, grabbed_first(s, &plan.clips, from), (to != from).then_some(to), delta)
        .map(|spot| spot.copying(drag.copy).around(plan.anchor));
    spot_or_run(app, spot);
}

/// Ends a drag or drop that would no longer do what was shown.
pub(super) fn refuse_changed_drop(app: &mut SoundApp) {
    refuse_drop(app, crate::localization::text("The drop was cancelled: the clips changed while you dragged them.").to_owned());
}

/// Ends a clip drop that makes no edit, saying why on the status line and to screen readers.
pub(super) fn refuse_drop(app: &mut SoundApp, why: String) {
    app.ui.status = why;
    app.ui.announce_status();
}

fn trim_clip(app: &mut SoundApp, clip: ClipId, to: Samples, start: bool) {
    let spot = Spot::trim(app.engine.session(), clip, start, to);
    spot_or_run(app, spot);
}

/// Spot mode asks for exact positions first; the other modes make the edit straight away.
pub(super) fn spot_or_run(app: &mut SoundApp, spot: Option<Spot>) {
    let Some(spot) = spot else { return };
    if app.engine.session().edit.edit_mode == EditMode::Spot {
        app.dialogs.set(Dialog::Spot(spot));
    } else if let Some((id, params)) = spot.command(app.engine.session()) {
        let _ = app.run(&id, params);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use soundcraft_model::{Clip, SourceId};

    /// The outline of a clip dragged straight down shows it where the drop puts it, also when it starts before 0.
    #[test]
    fn a_straight_drag_down_is_drawn_at_the_same_time() {
        let mut e = soundcraft_engine::Engine::default();
        for _ in 0..2 {
            e.execute("track.new", &json!({})).unwrap();
        }
        let s = e.session_mut();
        let (from, to, id) = (s.tracks[0].id, s.tracks[1].id, s.new_clip_id());
        s.edit.edit_mode = super::EditMode::Slip;
        s.tracks[0].playlist_mut().unwrap().clips.push(Clip::audio(id, "early", SourceId(7), 100, -100, 1000));
        let plan = super::build_plan(s, &[id], false, (from, to), 50);
        for copy in [false, true] {
            assert_eq!(super::move_landings(&plan, 0, copy), [(id, to, super::Range::new(-100, 900))], "copy: {copy}");
        }
    }
}
