use super::layout::track_height;
use super::tracks::in_edit_window;
use super::universe::content_end;
use super::{Rect, Samples, Sense, SoundApp, Tokens, TrackId, Ui, json, pos2, vec2};

/// Scroll Into View: track `id` to the top, as far as the scroll bar reaches. A track the Edit
/// window doesn't show (hidden, or in a closed folder) leaves the view where it is.
pub(super) fn scroll_into_view(app: &mut SoundApp, id: TrackId, view_h: f32) {
    let s = app.engine.session();
    let (mut top, mut total, mut found) = (0.0, 0.0, false);
    for t in s.tracks.iter().filter(|t| in_edit_window(s, t)) {
        found |= t.id == id;
        if !found {
            top += track_height(&app.engine, t) + 1.0;
        }
        total += track_height(&app.engine, t) + 1.0;
    }
    if found {
        let l = &mut app.edit_layout;
        l.content_h = total;
        l.scroll_by(top - l.scroll_y, view_h);
    }
}

fn is_alt_zoom_mods(m: egui::Modifiers) -> bool {
    m.alt && !m.shift && !m.ctrl && !m.command
}

pub(super) fn scroll_and_zoom(app: &mut SoundApp, ui: &Ui, area: Rect, tl: Rect) {
    let zoom_speed = ui.ctx().options(|o| o.input_options.scroll_zoom_speed);
    let (mut delta, zoom, pointer, scrolling, wheel_start_alt, wheel_has_alt, wheel_has_shift, wheel_has_other_mod) = ui.input(|i| {
        let (mut start_alt, mut has_alt, mut has_shift, mut has_other_mod) = (None, false, false, false);
        for e in &i.events {
            if let egui::Event::MouseWheel { phase, modifiers, .. } = e {
                let alt = is_alt_zoom_mods(*modifiers);
                if matches!(phase, egui::TouchPhase::Start) {
                    start_alt = Some(alt);
                }
                has_alt |= alt;
                has_shift |= modifiers.shift && !modifiers.command && !modifiers.ctrl;
                has_other_mod |= modifiers.command || modifiers.ctrl || modifiers.shift;
            }
        }
        (i.smooth_scroll_delta, i.zoom_delta(), i.pointer.hover_pos(), i.is_scrolling(), start_alt, has_alt, has_shift, has_other_mod)
    });
    // Latch Option/Alt-zoom for the active scroll gesture so releasing Option before lifting fingers
    // cannot leak vertical deltas into track scrolling; explicit Command/Ctrl or Shift overrides the
    // latch, and a new Start event or gesture end resets it.
    let alt_zoom = if wheel_has_other_mod || zoom != 1.0 {
        false
    } else {
        match wheel_start_alt {
            Some(v) => v,
            None if scrolling => app.edit_layout.alt_zoom || wheel_has_alt,
            None => wheel_has_alt,
        }
    };
    app.edit_layout.alt_zoom = alt_zoom;
    let shift_pan = if wheel_start_alt.is_some() || alt_zoom || !scrolling { wheel_has_shift } else { app.edit_layout.shift_pan || wheel_has_shift };
    app.edit_layout.shift_pan = shift_pan;
    if !alt_zoom && shift_pan && delta.x == 0.0 && delta.y != 0.0 {
        delta = egui::vec2(delta.y, 0.0);
    }
    let mut swipe = if scrolling && !alt_zoom { app.edit_layout.swipe } else { egui::Vec2::ZERO };
    if !alt_zoom && swipe.max_elem() < 6.0 {
        swipe += delta.abs();
    }
    app.edit_layout.swipe = swipe;
    let Some(p) = pointer.filter(|_| tl.is_positive() && ui.rect_contains_pointer(area)) else { return };
    if alt_zoom {
        if delta.y != 0.0 {
            let factor = f64::from((zoom_speed * delta.y).exp());
            let _ = app.engine.execute("view.zoom_by", &json!({"factor": factor, "width_px": tl.width()}));
        }
        return;
    }
    if zoom != 1.0 {
        let _ = app.engine.execute("view.zoom_by", &json!({"factor": zoom, "x": p.x.clamp(tl.min.x, tl.max.x) - tl.min.x}));
    }
    let horizontal = swipe.x > swipe.y;
    if horizontal && delta.x != 0.0 {
        pan(app, -f64::from(delta.x));
    }
    if !horizontal && delta.y != 0.0 {
        app.edit_layout.scroll_by(-delta.y, tl.height());
    }
}

fn pan(app: &mut SoundApp, px: f64) {
    let z = app.engine.session().edit.zoom;
    let want = (z.scroll as f64 + app.edit_layout.scroll_carry + px * z.samples_per_px).clamp(0.0, soundcraft_engine::cmd::MAX_POSITION as f64);
    if want.is_nan() {
        return;
    }
    let to = soundcraft_time::to_samples(want);
    app.edit_layout.scroll_carry = want - to as f64;
    if to != z.scroll {
        let _ = app.engine.execute("view.scroll", &json!({"to": to}));
    }
}

/// Draw and drag the horizontal timeline scrollbar; its thumb reflects the visible sample range plus trailing space.
pub(super) fn hscrollbar(app: &mut SoundApp, ui: &mut Ui, sb: Rect, tl: Rect) {
    let t = Tokens::current();
    ui.painter().rect_filled(sb, 0.0, t.panel_bg);
    let end = content_end(app, ui.ctx());
    let s = app.engine.session();
    let vis = f64::from(tl.width()) * s.edit.zoom.samples_per_px;
    let total = (end.saturating_add(s.sample_rate.samples(30.0)).max(1) as f64).max(s.edit.zoom.scroll as f64 + vis);
    let frac = (vis / total).clamp(0.02, 1.0) as f32;
    let off = (s.edit.zoom.scroll as f64 / total).clamp(0.0, 1.0) as f32;
    let thumb = Rect::from_min_size(pos2(sb.min.x + sb.width() * off, sb.min.y + 3.0), vec2((sb.width() * frac).max(24.0), sb.height() - 6.0));
    ui.painter().rect_filled(thumb, 3.0, t.button_hi);
    let resp = ui.interact(sb, ui.scope_id().with("hscroll"), Sense::drag());
    if resp.dragged() {
        let dx = resp.drag_delta().x / sb.width();
        let by_px = f64::from(dx) * total / s.edit.zoom.samples_per_px;
        pan(app, by_px);
    }
}

/// Zoom Toggle sized to the track area on screen. With Alt held (an Alt-click on the button) it cancels Zoom Toggle
/// instead and keeps the current view.
pub fn zoom_toggle(app: &mut SoundApp) {
    if app.docking_context.as_ref().is_some_and(|c| c.input(|i| i.modifiers.alt)) {
        let _ = app.run("view.zoom_toggle_cancel", json!({}));
        return;
    }
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let _ = app.run("view.zoom_toggle", json!({"width_px": x1 - x0, "height_px": y1 - y0}));
}

/// Zoom Toggle scrolls the first track it fitted to the top, and back when it turns off.
pub(super) fn follow_zoom_toggle(app: &mut SoundApp) {
    let l = &mut app.edit_layout;
    match (&app.engine.session().edit.zoom_toggle, l.zoom_back) {
        (Some(z), None) => {
            l.zoom_back = Some(l.scroll_y);
            let content_top = l.rows.first().map_or(0.0, |(_, r)| r[1]);
            // A toggle set on the document directly may list the fitted tracks in `heights`.
            let fitted = |id: u64| app.engine.zoom_toggle_tracks().iter().chain(z.heights.iter().map(|(t, _)| t)).any(|t| t.0 == id);
            if let Some((_, r)) = l.rows.iter().find(|(id, _)| fitted(*id)) {
                l.scroll_y = r[1] - content_top;
            }
        }
        (None, Some(y)) => {
            // The tracks may have changed since (another session opened), so stay within them.
            let s = app.engine.session();
            let content: f32 = s.tracks.iter().filter(|t| in_edit_window(s, t)).map(|t| track_height(&app.engine, t) + 1.0).sum();
            let view_h = l.timeline[3] - l.timeline[1];
            (l.scroll_y, l.zoom_back) = (y.clamp(0.0, (content - view_h + 40.0).max(0.0)), None);
        }
        _ => {}
    }
}

/// One frame's inputs to [`follow_update`].
pub(super) struct FollowFrame {
    pub(super) playing: bool,
    pub(super) mode_follow: bool,
    pub(super) playhead_visible: bool,
    pub(super) cur: Samples,
    pub(super) last_scroll: Samples,
    pub(super) last_follow_to: Option<Samples>,
    pub(super) hold: bool,
    pub(super) pos: Samples,
}

/// Next follow state after observing one frame: `(hold, follow_to)`.
///
/// The view is ours to move only while nothing else moved it: when the
/// session scroll differs from both the last seen value and our own last
/// follow target, something else (a manual pan, scrollbar, universe jump,
/// or programmatic scroll) took over, so the follow pauses (`hold`) and no
/// jump is issued. Stopping, or scrolling back to the playhead, clears the
/// hold. Only `page`/`continuous`/`center` ever issue follow jumps while
/// playing; `none`/`after_playback` leave the view alone.
pub(super) fn follow_update(frame: FollowFrame) -> (bool, Option<Samples>) {
    let FollowFrame { playing, mode_follow, playhead_visible, cur, last_scroll, last_follow_to, hold, pos } = frame;
    if !playing || playhead_visible {
        return (false, None);
    }
    if cur != last_scroll && Some(cur) != last_follow_to {
        return (mode_follow, None);
    }
    if hold || !mode_follow {
        return (hold, None);
    }
    (false, Some(pos))
}
