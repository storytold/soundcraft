use super::layout::{GUTTER, gutters, rect, track_height, x_of};
use super::tracks::in_edit_window;
use super::universe::content_end;
use super::{Gesture, Pos2, Rect, Samples, Sense, SoundApp, Tokens, Track, TrackId, Ui, json, pos2, vec2};

/// The tracks the Edit window shows, each with its top in the content and the gutter below it,
/// and the content's height: the layout the next frame will draw, worked out from the session
/// rather than from the rows the last frame drew.
pub(super) fn content_rows(e: &soundcraft_engine::Engine, folder_spacing: bool) -> (Vec<(&Track, f32, f32)>, f32) {
    let s = e.session();
    let shown: Vec<&Track> = s.tracks.iter().filter(|t| in_edit_window(s, t)).collect();
    let (above, below) = gutters(s, &shown, folder_spacing);
    let mut y = above;
    let rows = shown
        .into_iter()
        .zip(below)
        .map(|(t, gutter)| {
            let top = y;
            y += track_height(e, t) + gutter;
            (t, top, gutter)
        })
        .collect();
    (rows, y)
}

/// Scroll Into View: track `id` to the top, as far as the scroll bar reaches. A track the Edit
/// window doesn't show (hidden, or in a closed folder) leaves the view where it is.
pub(super) fn scroll_into_view(app: &mut SoundApp, id: TrackId, view_h: f32) {
    let (rows, total) = content_rows(&app.engine, app.ui.theme_adjustments.folder_indentation_and_spacing);
    if let Some(top) = rows.iter().find(|(t, ..)| t.id == id).map(|(_, top, _)| *top) {
        let l = &mut app.edit_layout;
        l.content_h = total;
        l.scroll_by(top - l.scroll_y, view_h);
    }
}

/// Middle-button navigation owns the press until release, even outside the timeline.
/// Keep the last position rather than the original scroll offset so reversing at a
/// clamp responds immediately.
fn middle_pan(app: &mut SoundApp, ui: &Ui, tl: Rect) {
    let (focused, primary, events) = ui.input(|i| {
        let events = i
            .events
            .iter()
            .filter(|event| {
                matches!(
                    event,
                    egui::Event::PointerMoved(_)
                        | egui::Event::PointerButton { button: egui::PointerButton::Middle, .. }
                        | egui::Event::PointerGone
                        | egui::Event::WindowFocused(_)
                )
            })
            .cloned()
            .collect::<Vec<_>>();
        (i.focused, i.pointer.primary_down() || i.pointer.primary_pressed(), events)
    });
    app.edit_layout.middle_pan_frame = app.edit_layout.middle_pan.is_some();
    if !focused {
        app.edit_layout.middle_pan = None;
        return;
    }
    let mut window_focused = focused;
    for event in events {
        match event {
            egui::Event::WindowFocused(value) => {
                window_focused = value;
                if !value {
                    app.edit_layout.middle_pan = None;
                }
            }
            egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed: true, .. } => {
                // Check the press itself, even if motion is queued in this frame.
                let start = window_focused
                    && app.gesture.is_none()
                    && !primary
                    && tl.contains(pos)
                    && ui.clip_rect().contains(pos)
                    && ui.ctx().layer_id_at(pos).is_none_or(|layer| layer == ui.layer_id());
                if start {
                    app.edit_layout.middle_pan = Some(pos);
                    app.edit_layout.middle_pan_frame = true;
                }
            }
            egui::Event::PointerMoved(pos) | egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed: false, .. } => {
                if let Some(last) = app.edit_layout.middle_pan {
                    let delta = pos - last;
                    if delta.x != 0.0 {
                        pan(app, -f64::from(delta.x));
                    }
                    pan_vertical(app, -delta.y, tl.height());
                    app.edit_layout.middle_pan = Some(pos);
                }
                if matches!(event, egui::Event::PointerButton { .. }) {
                    app.edit_layout.middle_pan = None;
                }
            }
            egui::Event::PointerGone => app.edit_layout.middle_pan = None,
            _ => {}
        }
    }
}

/// Where and when a finger went down on the timeline, where it is, and whether it drags something there.
#[derive(Debug, Clone)]
pub(super) struct Finger {
    from: Pos2,
    since: f64,
    at: Pos2,
    drags: bool,
}

pub(super) type Fingers = std::collections::BTreeMap<egui::TouchId, Finger>;

/// The middle between the fingers, and how far they are from it.
fn spread(fingers: &Fingers) -> (Pos2, f32) {
    let share = 1.0 / fingers.len().max(1) as f32;
    let middle = fingers.values().fold(Pos2::ZERO, |sum, finger| sum + finger.at.to_vec2() * share);
    (middle, fingers.values().map(|finger| finger.at.distance(middle) * share).sum::<f32>().max(1.0))
}

/// What is selected, as the calls of `edit.select` that bring it back.
fn selected(s: &soundcraft_model::Session) -> Vec<serde_json::Value> {
    let edit = &s.edit;
    let (range, played) = (edit.selection, edit.timeline_selection);
    let (tracks, clips, sources) = (&edit.selected_tracks, &edit.selected_clips, &edit.selected_sources);
    let mut calls = vec![json!({"tracks": tracks, "start": range.start, "end": range.end, "clips": clips, "sources": sources, "exact": true})];
    if !edit.link_timeline_edit {
        calls.push(json!({"start": played.start, "end": played.end, "timeline": true}));
    }
    calls
}

/// Undoes what a press on the timeline did that a pinch took back, now that egui has let go of it.
pub(crate) fn undo_pinched_press(app: &mut SoundApp, ctx: &egui::Context) {
    let taken = app.edit_layout.selected_before.as_ref().is_some_and(|(_, taken)| *taken);
    let (down, pressed, released) = ctx.input(|i| (i.pointer.any_down(), i.pointer.any_pressed(), i.pointer.any_released()));
    // The next press, in this pass, has done nothing yet. The pass of a release can bring the whole pinch.
    if if taken { down && !pressed } else { down || released } {
        return;
    }
    if let Some((before, true)) = app.edit_layout.selected_before.take() {
        if let Some(edit) = app.engine.merge_key().map(str::to_owned) {
            app.engine.cancel_merge(&edit);
        }
        if before != selected(app.engine.session()) {
            before.iter().for_each(|call| _ = app.engine.execute("edit.select", call));
        }
    }
}

/// Runs the commands of agents. A pinch that takes back the press that goes on keeps what they selected, and not what the
/// press did: the tracks and the range count each for itself. A new range lets go of the clips.
pub(crate) fn drain(app: &mut SoundApp, ctx: &egui::Context) {
    let before = app.edit_layout.selected_before.is_some().then(|| selected(app.engine.session()));
    crate::control::drain(app, ctx);
    let Some(before) = before else { return };
    let now = selected(app.engine.session());
    let Some((kept, _)) = app.edit_layout.selected_before.as_mut().filter(|_| now != before) else { return };
    if kept.len() != now.len() || before.len() != now.len() {
        *kept = now;
        return;
    }
    for ((kept, before), now) in kept.iter_mut().zip(&before).zip(&now) {
        for keys in [&["tracks"][..], &["start", "end", "clips", "sources"]] {
            if keys.iter().any(|key| before.get(key) != now.get(key)) {
                keys.iter().filter_map(|key| Some((key, now.get(key)?))).for_each(|(key, value)| kept[*key] = value.clone());
            }
        }
    }
}

/// Fingers on a touch screen either drag or zoom. Two or more on the timeline zoom it, around the middle between them, and
/// what the press of one of them did is taken back. One that comes while another one drags does nothing.
fn pinch(app: &mut SoundApp, ui: &Ui, area: Rect, tl: Rect) {
    use egui::TouchPhase::{Cancel, End, Move, Start};
    let (now, down, press, touches) = ui.input(|i| {
        let touch = |event: &egui::Event| match *event {
            egui::Event::Touch { id, phase, pos, .. } => Some((id, phase, pos)),
            _ => None,
        };
        let press = i.pointer.press_origin().filter(|_| i.pointer.any_pressed());
        (i.time, i.pointer.any_down(), press, i.events.iter().filter_map(touch).collect::<Vec<_>>())
    });
    let on_top = |p| ui.clip_rect().contains(p) && ui.ctx().layer_id_at(p).is_none_or(|layer| layer == ui.layer_id());
    let here = |p| area.contains(p) && on_top(p);
    let dragged = ui.ctx().dragged_id().is_some();
    // A browser reports a press for the next finger too, while the first one drags.
    let first = !dragged || ui.ctx().drag_started_id().is_some();
    if down && first && press.is_some_and(here) {
        app.edit_layout.selected_before.get_or_insert_with(|| (selected(app.engine.session()), false));
    }
    let dragged = dragged && app.edit_layout.selected_before.is_some();
    // What the mouse holds stays in the hand, wherever a palm comes down.
    let by_finger = app.held_press.press.is_none_or(|(_, finger)| finger.is_some());
    let fingers = &mut app.edit_layout.fingers;
    let (near, soon) = ui.ctx().options(|o| (o.input_options.max_click_dist, o.input_options.max_double_click_delay));
    let (mut joined, mut factor, mut middle) = (false, 1.0, 0.0);
    for (id, phase, pos) in touches {
        let before = spread(fingers).1;
        match phase {
            Start if by_finger => {
                // A tap after the pinch, in the same input, is its own press.
                joined &= !fingers.is_empty();
                if here(pos) && !fingers.values().any(|finger| finger.drags && now - finger.since > soon) {
                    fingers.insert(id, Finger { from: pos, since: now, at: pos, drags: false });
                }
                joined |= fingers.len() > 1;
            }
            Start => {}
            Move => {
                let Some(finger) = fingers.get_mut(&id) else { continue };
                finger.at = pos;
                finger.drags |= dragged && finger.from.distance(pos) > near;
                if fingers.len() > 1 {
                    let (at, wide) = spread(fingers);
                    (factor, middle) = (factor * wide / before, at.x);
                }
            }
            End | Cancel => {
                fingers.remove(&id);
            }
        }
    }
    if !down {
        fingers.values_mut().for_each(|finger| finger.drags = false);
    }
    let pinched = joined && (fingers.len() > 1 || factor != 1.0);
    if !pinched && !down {
        app.edit_layout.selected_before.take_if(|(_, taken)| !*taken);
    }
    if let Some((_, taken)) = app.edit_layout.selected_before.as_mut().filter(|_| pinched) {
        *taken = true;
        app.held_press.waiting.get_or_insert_default();
    }
    if factor != 1.0 && by_finger {
        let x = middle.clamp(tl.min.x, tl.max.x) - tl.min.x;
        let _ = app.execute_with_zoom_granularity("view.zoom_by", &json!({"factor": factor, "x": x}));
    }
}

/// Which Edit-window zoom axis an Option/Alt scroll-wheel or trackpad gesture owns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum WheelZoom {
    #[default]
    None,
    /// Option / Alt + scroll: horizontal timeline zoom.
    Horizontal,
    /// Option+Shift / Alt+Shift + scroll: vertical audio waveform zoom.
    Waveform,
    /// Option+Control (macOS) / Alt+Ctrl (Windows/Linux) + scroll: vertical MIDI note zoom.
    Midi,
}

/// What the frame's wheel events say about the scroll gesture.
#[derive(Default)]
struct WheelFrame {
    /// The frame has a wheel event.
    any: bool,
    /// The zoom axis selected at the latest `Start`.
    start_zoom: Option<WheelZoom>,
    zoom: WheelZoom,
    has_shift: bool,
    has_other_mod: bool,
    /// An event comes from the OS's inertia after the fingers lifted.
    momentum: bool,
    started: bool,
    ended: bool,
    /// Between a `Start` and its `End`, as of the end of the frame.
    in_touch: bool,
    /// The frame belongs to a gesture that has a `Start`, its `End` frame included.
    in_gesture: bool,
    /// The real, normalized wheel deltas, in order, without the OS momentum or egui smoothing.
    coarse_events: Vec<(egui::TouchPhase, egui::Vec2)>,
}

/// Input for stepped zoom before egui spreads a wheel notch across several frames.
enum ZoomInput {
    Begin,
    End,
    Playhead(f64),
    Pointer(f64),
}

fn wheel_points(unit: egui::MouseWheelUnit, source: egui::MouseWheelSource, delta: egui::Vec2, line_speed: f32, page: egui::Vec2) -> egui::Vec2 {
    match unit {
        egui::MouseWheelUnit::Point => delta,
        egui::MouseWheelUnit::Line if source == egui::MouseWheelSource::Wheel => (delta * line_speed).clamp(-page, page),
        egui::MouseWheelUnit::Line => delta * line_speed,
        egui::MouseWheelUnit::Page => delta * page.y,
    }
}

fn wheel_zoom_mods(m: egui::Modifiers) -> WheelZoom {
    if !m.alt {
        return WheelZoom::None;
    }
    if m.shift && !m.ctrl && !m.command {
        WheelZoom::Waveform
    } else if m.ctrl && !m.shift && !m.mac_cmd {
        WheelZoom::Midi
    } else if !m.shift && !m.ctrl && !m.command {
        WheelZoom::Horizontal
    } else {
        WheelZoom::None
    }
}

pub(super) fn scroll_and_zoom(app: &mut SoundApp, ui: &Ui, area: Rect, tl: Rect) {
    middle_pan(app, ui, tl);
    pinch(app, ui, Rect::from_min_max(pos2(tl.min.x, area.min.y), tl.max), tl);
    let (zoom_speed, line_speed, zoom_modifier) =
        ui.ctx().options(|o| (o.input_options.scroll_zoom_speed, o.input_options.line_scroll_speed, o.input_options.zoom_modifier));
    let coarse = app.stepped_scrolling();
    let coarse_zoom = app.stepped_zooming();
    let exp_factor = |axis: f32| f64::from(zoom_speed * axis).clamp(-50.0, 50.0).exp();
    let page = ui.ctx().viewport_rect().size();
    let was_in_touch = app.edit_layout.in_touch;
    let (mut delta, zoom, pointer, scrolling, wheel, zoom_events, command_gesture) = ui.input(|i| {
        let multi_touch = i.multi_touch().is_some();
        let zoom = if multi_touch { 1.0 } else { i.zoom_delta() };
        let mut wheel = WheelFrame::default();
        let mut zoom_events = Vec::new();
        let mut in_touch = was_in_touch;
        let mut raw_in_touch = was_in_touch;
        let mut wheel_axis = app.edit_layout.wheel_zoom;
        let mut command_gesture = raw_in_touch && app.edit_layout.coarse_zoom_command;
        for e in &i.events {
            if let egui::Event::MouseWheel { phase, modifiers, source, unit, delta, .. } = e {
                if coarse && *source != egui::MouseWheelSource::Momentum {
                    let points = if modifiers.alt || modifiers.ctrl || modifiers.command {
                        egui::Vec2::ZERO
                    } else {
                        wheel_points(*unit, *source, *delta, line_speed, page)
                    };
                    wheel.coarse_events.push((*phase, points));
                }
                let mode = wheel_zoom_mods(*modifiers);
                if coarse_zoom && *source != egui::MouseWheelSource::Momentum {
                    if *phase == egui::TouchPhase::Start {
                        zoom_events.push(ZoomInput::Begin);
                        raw_in_touch = true;
                        wheel_axis = WheelZoom::None;
                        command_gesture = false;
                    }
                    let command = modifiers.matches_any(zoom_modifier) && mode != WheelZoom::Midi;
                    let other = mode == WheelZoom::None && (modifiers.command || modifiers.ctrl || modifiers.shift);
                    if mode != WheelZoom::None || other {
                        wheel_axis = mode;
                    }
                    command_gesture |= raw_in_touch && command;
                    let mode = if raw_in_touch { wheel_axis } else { mode };
                    if *phase != egui::TouchPhase::Cancel && matches!(mode, WheelZoom::Horizontal | WheelZoom::None) {
                        let points = wheel_points(*unit, *source, *delta, line_speed, page);
                        if (command || command_gesture) && !multi_touch {
                            let axis = points.x + points.y;
                            if axis.is_finite() && axis != 0.0 {
                                zoom_events.push(ZoomInput::Pointer(exp_factor(axis)));
                            }
                        } else if mode == WheelZoom::Horizontal && points.y.is_finite() && points.y != 0.0 {
                            zoom_events.push(ZoomInput::Playhead(exp_factor(points.y)));
                        }
                    }
                    if matches!(phase, egui::TouchPhase::End | egui::TouchPhase::Cancel) {
                        zoom_events.push(ZoomInput::End);
                        raw_in_touch = false;
                        command_gesture = false;
                    }
                }
                match phase {
                    egui::TouchPhase::Start => {
                        wheel.start_zoom = Some(mode);
                        wheel.started = true;
                        in_touch = true;
                    }
                    egui::TouchPhase::End | egui::TouchPhase::Cancel => {
                        wheel.ended = true;
                        in_touch = false;
                    }
                    egui::TouchPhase::Move => {}
                }
                wheel.any = true;
                wheel.momentum |= *source == egui::MouseWheelSource::Momentum;
                if mode != WheelZoom::None {
                    wheel.zoom = mode;
                }
                wheel.has_shift |= modifiers.shift && !modifiers.alt && !modifiers.command && !modifiers.ctrl;
                wheel.has_other_mod |= mode == WheelZoom::None && (modifiers.command || modifiers.ctrl || modifiers.shift);
            } else if coarse_zoom
                && !multi_touch
                && let egui::Event::Zoom(factor) = e
                && factor.is_finite()
                && *factor > 0.0
                && *factor != 1.0
            {
                zoom_events.push(ZoomInput::Pointer(f64::from(*factor)));
            }
        }
        let scrolling = i.is_scrolling();
        wheel.in_touch = in_touch && scrolling;
        // A finger gesture is live through its own End frame, which egui no longer counts as scrolling.
        wheel.in_gesture = wheel.started || (was_in_touch && (scrolling || wheel.ended));
        (i.smooth_scroll_delta, zoom, i.pointer.hover_pos(), scrolling, wheel, zoom_events, command_gesture)
    });
    app.edit_layout.coarse_zoom_command = command_gesture;
    let WheelFrame {
        start_zoom: wheel_start_zoom,
        zoom: wheel_frame_zoom,
        has_shift: wheel_has_shift,
        has_other_mod: wheel_has_other_mod,
        momentum,
        ..
    } = wheel;
    app.edit_layout.in_touch = wheel.in_touch;
    // Latch Option/Alt-zoom (horizontal, waveform, or MIDI) for the active finger gesture so releasing
    // modifiers before lifting fingers cannot leak deltas into track scrolling or panning; explicit
    // non-zoom Command/Ctrl or Shift overrides the latch, and a new Start event or gesture end resets it.
    // The Shift pan latch below follows the same rule. A mouse wheel sends no Start or End: its latch
    // holds only through the frames without a wheel event (the smoothing tail of the last notch), and
    // a frame with wheel events takes its own modifiers. Inertia keeps what the swipe itself decided.
    let prev_zoom = app.edit_layout.wheel_zoom;
    // Control is one of egui's zoom keys, so a MIDI notch comes as zoom, also in the frames after it, which have no wheel
    // event and only smooth the notch out.
    let midi_wheel = wheel_frame_zoom == WheelZoom::Midi
        || (momentum && app.edit_layout.wheel_zoom_swipe == WheelZoom::Midi)
        || (scrolling && !wheel.any && prev_zoom == WheelZoom::Midi);
    let pinch_or_cmd_zoom = zoom != 1.0 && !midi_wheel;
    let wheel_zoom = if wheel_has_other_mod || pinch_or_cmd_zoom {
        WheelZoom::None
    } else if momentum {
        app.edit_layout.wheel_zoom_swipe
    } else {
        match wheel_start_zoom {
            Some(mode) => mode,
            None if wheel_frame_zoom != WheelZoom::None => wheel_frame_zoom,
            None if wheel.in_gesture || (scrolling && !wheel.any) => prev_zoom,
            None => WheelZoom::None,
        }
    };
    if wheel.any && !momentum {
        app.edit_layout.wheel_zoom_swipe = wheel_zoom;
    }
    app.edit_layout.wheel_zoom = wheel_zoom;
    let alt_zoom = wheel_zoom != WheelZoom::None;
    // Like the Option latch: held through a finger gesture and through the frames without a wheel event, while a
    // frame with a mouse wheel's events (no Start) takes its own modifiers.
    let latched = wheel_start_zoom.is_none() && !alt_zoom && scrolling && (wheel.in_gesture || !wheel.any);
    let shift_pan = if latched { app.edit_layout.shift_pan || wheel_has_shift } else { wheel_has_shift };
    app.edit_layout.shift_pan = shift_pan;
    if !alt_zoom && shift_pan && delta.x == 0.0 && delta.y != 0.0 {
        delta = egui::vec2(delta.y, 0.0);
    }
    let mut swipe = if scrolling && !alt_zoom { app.edit_layout.swipe } else { egui::Vec2::ZERO };
    if !alt_zoom && swipe.max_elem() < 6.0 {
        let raw = wheel.coarse_events.iter().fold(egui::Vec2::ZERO, |total, (_, delta)| total + delta.abs());
        swipe += if coarse && raw.x > 0.0 { raw } else { delta.abs() };
    }
    app.edit_layout.swipe = swipe;
    // Asked in every pass, so a swipe that began on the tracks is known to be theirs.
    let list_takes = crate::mix_window::list_takes_wheel(ui);
    // The view stands still in the frame of a press, so what was seen under the pointer is what gets pressed.
    let still = ui.input(|i| i.pointer.any_pressed());
    let Some(p) = pointer.filter(|_| !still && tl.is_positive() && ui.rect_contains_pointer(area)) else {
        if coarse && (wheel.started || wheel.ended) {
            app.finish_horizontal_scroll();
        }
        if coarse_zoom && zoom_events.iter().any(|event| matches!(event, ZoomInput::Begin | ZoomInput::End)) {
            app.finish_stepped_zoom();
        }
        return;
    };
    if !zoom_events.is_empty() {
        let id = ui.scope_id().with("coarse_zoom_frame");
        let frame = ui.ctx().cumulative_frame_nr();
        let first_pass = ui.data_mut(|data| {
            let previous = data.get_temp::<u64>(id);
            data.insert_temp(id, frame);
            previous != Some(frame)
        });
        if first_pass {
            let x = p.x.clamp(tl.min.x, tl.max.x) - tl.min.x;
            for event in zoom_events {
                let params = match event {
                    ZoomInput::Begin | ZoomInput::End => {
                        app.finish_stepped_zoom();
                        continue;
                    }
                    ZoomInput::Playhead(factor) => json!({"factor": factor, "width_px": tl.width(), "locator_at": app.centred_locator()}),
                    ZoomInput::Pointer(factor) => json!({"factor": factor, "x": x}),
                };
                let _ = app.execute_with_zoom_granularity("view.zoom_by", &params);
            }
        }
    }
    if wheel_zoom != WheelZoom::None {
        if coarse && (wheel.started || wheel.ended) {
            app.finish_horizontal_scroll();
        }
        // The zoom owns this frame's wheel movement: the insert list under the pointer, drawn after this, moves with
        // every key-less wheel event, and so would scroll once Option is let go mid-swipe or during the inertia.
        ui.input_mut(|i| {
            i.events.retain(|e| !matches!(e, egui::Event::MouseWheel { .. }));
            i.smooth_scroll_delta = egui::Vec2::ZERO;
        });
        match wheel_zoom {
            WheelZoom::Horizontal if !coarse_zoom && delta.y != 0.0 => {
                let factor = exp_factor(delta.y);
                let locator_at = app.centred_locator();
                let _ =
                    app.execute_with_zoom_granularity("view.zoom_by", &json!({"factor": factor, "width_px": tl.width(), "locator_at": locator_at}));
            }
            WheelZoom::Waveform => {
                // macOS transposes physical Shift+wheel Y deltas into X; fall back to X when Y is zero.
                let axis = if delta.y != 0.0 { delta.y } else { delta.x };
                if axis != 0.0 {
                    let _ = app.engine.execute("view.waveform_zoom", &json!({"factor": exp_factor(axis)}));
                }
            }
            WheelZoom::Midi => {
                // On Windows/Linux Ctrl+Alt+wheel sets `command`, which egui turns into `zoom_delta()`.
                let factor = if delta.y != 0.0 {
                    Some(exp_factor(delta.y))
                } else if zoom != 1.0 {
                    Some(f64::from(zoom))
                } else {
                    None
                };
                if let Some(factor) = factor {
                    let _ = app.engine.execute("view.midi_zoom", &json!({"factor": factor}));
                }
            }
            _ => {}
        }
        return;
    }
    if !coarse_zoom && zoom != 1.0 {
        let _ = app.execute_with_zoom_granularity("view.zoom_by", &json!({"factor": zoom, "x": p.x.clamp(tl.min.x, tl.max.x) - tl.min.x}));
    }
    // A Shift pan latched mid-gesture turns the movement sideways, whatever axis the swipe settled on.
    let horizontal = shift_pan || swipe.x > swipe.y;
    if coarse {
        if !wheel.coarse_events.is_empty() {
            let id = ui.scope_id().with("coarse_scroll_frame");
            let frame = ui.ctx().cumulative_frame_nr();
            let first_pass = ui.data_mut(|data| {
                let previous = data.get_temp::<u64>(id);
                data.insert_temp(id, frame);
                previous != Some(frame)
            });
            if first_pass {
                for (phase, delta) in wheel.coarse_events {
                    if phase == egui::TouchPhase::Start {
                        app.finish_horizontal_scroll();
                    }
                    if horizontal && zoom == 1.0 && phase != egui::TouchPhase::Cancel {
                        let x = if shift_pan { delta.x + delta.y } else { delta.x };
                        if x.is_finite() && x != 0.0 {
                            pan(app, -f64::from(x));
                        }
                    }
                    if matches!(phase, egui::TouchPhase::End | egui::TouchPhase::Cancel) {
                        app.finish_horizontal_scroll();
                    }
                }
            }
        }
    } else if horizontal && delta.x != 0.0 {
        pan(app, -f64::from(delta.x));
    }
    if !horizontal && delta.y != 0.0 {
        if list_takes {
            // Nor does the scroll area around a low window scroll.
            ui.input_mut(|i| i.smooth_scroll_delta.y = 0.0);
        } else {
            pan_vertical(app, -delta.y, tl.height());
        }
    }
}

pub(super) fn pan_vertical(app: &mut SoundApp, dy: f32, height: f32) {
    let dy = app.manual_scroll_delta(true, f64::from(dy)) as f32;
    if dy != 0.0 {
        app.edit_layout.scroll_by(dy, height);
    }
}

fn pan(app: &mut SoundApp, px: f64) {
    let px = app.manual_scroll_delta(false, px);
    if px == 0.0 {
        return;
    }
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

/// How far this pass drags a scroll bar. The pass of a press can bring the pointer's way to the bar too, which is no drag.
pub(super) fn bar_drag(resp: &egui::Response) -> egui::Vec2 {
    if resp.drag_started() { egui::Vec2::ZERO } else { resp.drag_delta() }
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
    // The pointer only: a key did nothing on it, so Tab goes past it, as past the vertical one.
    let resp = ui.interact(sb, ui.scope_id().with("hscroll"), Sense::DRAG);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ScrollBar, true, crate::localization::text("Scroll the timeline")));
    ui.painter().rect_filled(thumb, 3.0, t.scroll_thumb(t.panel_bg, resp.hovered() || resp.dragged()));
    if resp.dragged() {
        let dx = bar_drag(&resp).x / sb.width();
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
    zoom_toggle_to_track_area(app);
}

/// Zoom Toggle sized to the track area on screen, whatever modifiers are held (the menu item). The track area is
/// placed from the session as it is now, so rulers or columns a command changed since the last frame count. Before
/// the Edit window has ever been laid out there is no track area to size to, so the engine's default size applies.
pub fn zoom_toggle_to_track_area(app: &mut SoundApp) {
    let l = &app.edit_layout;
    let [x0, y0, x1, y1] = if l.body != [0.0; 4] {
        let tl = super::track_area(app, rect(l.body));
        [tl.min.x, tl.min.y, tl.max.x, tl.max.y]
    } else if l.timeline != [0.0; 4] {
        l.timeline
    } else {
        let _ = app.run("view.zoom_toggle", json!({}));
        return;
    };
    let _ = app.run("view.zoom_toggle", json!({"width_px": x1 - x0, "height_px": y1 - y0}));
}

/// The engine fits the tracks Zoom Toggle selects with a one-point gap below each of them. What
/// the Edit window draws from the first selected row to the last beyond that (wider folder
/// gutters, rows left out of the selection with their gutters, and the alternate playlist lanes
/// of selected tracks in Playlists view, and their marker lanes) comes out of a supplied
/// `height_px` first, so every caller of [`SoundApp::run`] (shortcut, toolbar, menu, control
/// channel) gets the selection inside the height it asked for, as long as that height leaves each
/// selected track at least the engine's smallest fitted height: below that the engine still fits
/// each track at its minimum, and the selection runs past the height asked for.
pub(crate) fn leave_room_for_gutters(e: &soundcraft_engine::Engine, folder_spacing: bool, params: &mut serde_json::Value) {
    let Some(height) = params.get("height_px").and_then(serde_json::Value::as_f64) else { return };
    let s = e.session();
    let (rows, _) = content_rows(e, folder_spacing);
    let selected = |t: &Track| s.edit.selected_tracks.contains(&t.id);
    let (Some(first), Some(last)) = (rows.iter().position(|(t, ..)| selected(t)), rows.iter().rposition(|(t, ..)| selected(t))) else { return };
    let between = &rows[first..last];
    let picked = between.iter().filter(|(t, ..)| selected(t)).count();
    let drawn: f32 = between.iter().map(|(t, _, gutter)| gutter + if selected(t) { 0.0 } else { track_height(e, t) }).sum();
    // A fitted track's row also holds what it draws beyond the height the engine fits: its marker lane and alternate
    // playlist lanes.
    let lanes: f32 = rows[first..=last].iter().filter(|(t, ..)| selected(t)).map(|(t, ..)| track_height(e, t) - e.shown_height(t).points()).sum();
    let wider = drawn + lanes - picked as f32 * GUTTER;
    params["height_px"] = json!(height - f64::from(wider));
}

/// Zoom Toggle scrolls the first track it fitted to the top, and back when it turns off.
pub(super) fn follow_zoom_toggle(app: &mut SoundApp) {
    let l = &mut app.edit_layout;
    match (&app.engine.session().edit.zoom_toggle, l.zoom_back) {
        (Some(z), None) => {
            l.zoom_back = Some(l.scroll_y);
            // Measured from the session, as the next frame lays it out, not from the rows the
            // last frame drew under rulers a queued command may since have changed. A toggle set on
            // the document directly may list the fitted tracks in `heights`.
            let fitted = |id: TrackId| app.engine.zoom_toggle_tracks().iter().chain(z.heights.iter().map(|(t, _)| t)).any(|t| *t == id);
            let (rows, _) = content_rows(&app.engine, app.ui.theme_adjustments.folder_indentation_and_spacing);
            if let Some((_, top, _)) = rows.iter().find(|(t, ..)| fitted(t.id)) {
                l.scroll_y = *top;
            }
        }
        (None, Some(y)) => {
            // The tracks may have changed since (another session opened), so stay within them.
            let (_, content) = content_rows(&app.engine, app.ui.theme_adjustments.folder_indentation_and_spacing);
            let view_h = l.timeline[3] - l.timeline[1];
            (l.scroll_y, l.zoom_back) = (y.clamp(0.0, (content - view_h + 40.0).max(0.0)), None);
        }
        _ => {}
    }
}

/// After Playback never scrolls while playing: once stopped, this brings the playhead into view (only if it is off-screen),
/// when no button is held on the timeline and unless you have scrolled along it or located elsewhere meanwhile.
/// Every other mode keeps its view.
pub(crate) fn show_stopped(app: &mut SoundApp, ui: &Ui) {
    let (s, at) = (app.engine.session(), app.engine.transport.position);
    let due = app.edit_layout.stopped == Some((s.edit.zoom.scroll, at)) && s.edit.scrolling == "after_playback" && !app.is_playing();
    if due && (app.edit_layout.press_view.is_some() || ui.input(|i| i.pointer.any_released())) {
        return;
    }
    app.edit_layout.stopped = None;
    let (tl, at) = (rect(app.edit_layout.timeline), at.max(0));
    if due && !tl.x_range().contains(x_of(s, tl, at)) {
        let _ = app.engine.execute("view.scroll", &json!({"to": at}));
        // The Universe has been drawn with the old view.
        ui.request_repaint();
    }
}

/// Edit-window auto-scroll mode for [`follow_mode_update`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollFollowMode {
    None,
    Page,
    Continuous,
}

impl ScrollFollowMode {
    /// `center` pages like `page` here: Center Playhead has no behaviour of its own yet.
    pub(crate) fn parse(mode: &str) -> Self {
        match mode {
            "page" | "center" => Self::Page,
            "continuous" => Self::Continuous,
            _ => Self::None,
        }
    }
}

/// Scroll target that places `pos` at the horizontal centre of a timeline of `width_px`
/// at `samples_per_px`, clamped to the non-negative timeline range.
pub(super) fn centered_scroll(pos: Samples, width_px: f32, samples_per_px: f64) -> Samples {
    let half = soundcraft_time::to_samples(f64::from(width_px.max(0.0)) * 0.5 * samples_per_px.max(0.01));
    pos.saturating_sub(half).clamp(0, soundcraft_engine::cmd::MAX_POSITION)
}

/// Next follow state for any Edit Window Scrolling mode: `(hold, follow_to)`.
///
/// - `None` (`none` / `after_playback`): never scrolls while playing (stopping in `after_playback`
///   banks to the stopped position in `stop_play`).
/// - `Page`: delegates to [`follow_update`], banking when the playhead leaves the window.
/// - `Continuous`: while playing, scrolls continuously so the timeline glides right-to-left past
///   the centred playhead; any other move of the view (a pan, the scrollbar, a jump) pauses follow
///   until playback restarts or the mode is re-selected, or until the playhead catches up with the
///   middle of the window (the caller clears `hold` then). A zoom is no pan: the caller reports it
///   by passing the scroll it left as `last_scroll`, and the view is centred again.
pub(crate) fn follow_mode_update(mode: ScrollFollowMode, frame: FollowFrame, width_px: f32, samples_per_px: f64) -> (bool, Option<Samples>) {
    match mode {
        ScrollFollowMode::None => (false, None),
        ScrollFollowMode::Page => follow_update(FollowFrame { mode_follow: true, ..frame }),
        ScrollFollowMode::Continuous => {
            if !frame.playing {
                return (false, None);
            }
            let target = centered_scroll(frame.pos, width_px, samples_per_px);
            let moved_outside = frame.cur != frame.last_scroll && Some(frame.cur) != frame.last_follow_to;
            if moved_outside {
                return (true, None);
            }
            if frame.hold {
                return (true, None);
            }
            (false, (target != frame.cur).then_some(target))
        }
    }
}

/// Apply Edit Window Scrolling before rulers and tracks are drawn so the waveforms, rulers,
/// and playhead render against the exact same scroll position on every frame.
pub(super) fn follow_playhead(app: &mut SoundApp, tl: Rect) {
    if !tl.is_positive() || matches!(app.gesture, Some(Gesture::Scrub { .. })) {
        return;
    }
    let playing = app.is_playing();
    if !playing {
        return;
    }
    let pos = app.position().max(0);
    let (mode, cur, spp, visible) = {
        let s = app.engine.session();
        let x = x_of(s, tl, pos);
        (ScrollFollowMode::parse(&s.edit.scrolling), s.edit.zoom.scroll, s.edit.zoom.samples_per_px, x >= tl.min.x && x <= tl.max.x)
    };
    let layout = &mut app.edit_layout;
    // A zoom moves the scroll (it keeps the spot under the pointer, or the insertion point, in place),
    // which Continuous scrolling must not take for a pan: it centres the playhead again.
    let zoomed = layout.followed_spp.is_some_and(|before| before != spp);
    layout.followed_spp = Some(spp);
    let last_scroll = if zoomed && mode == ScrollFollowMode::Continuous { cur } else { layout.last_scroll };
    // A Continuous follow paused by a pan resumes when the playhead, left of the window's middle on the
    // frame before, has caught up with the middle (and is in view): the view then takes over without a jump.
    // A pan back in time leaves the playhead right of the middle, so it stays paused until the view passes it again.
    let behind = centered_scroll(pos, tl.width(), spp) < cur;
    let resumes = mode == ScrollFollowMode::Continuous && !zoomed && visible && layout.followed_behind && !behind;
    layout.followed_behind = behind;
    let hold_before = layout.follow_hold && !resumes;
    let (hold, follow_to) = follow_mode_update(
        mode,
        FollowFrame {
            playing,
            mode_follow: mode != ScrollFollowMode::None,
            playhead_visible: visible,
            cur,
            last_scroll,
            last_follow_to: layout.last_follow_to,
            hold: hold_before,
            pos,
        },
        tl.width(),
        spp,
    );
    // Not under a held button: what it drags would land a page further on. The deferred target is no
    // follow: the view stays as it is, so once the button is let go the next frame follows as usual.
    let follow_to = follow_to.filter(|_| layout.press_view.is_none());
    layout.follow_hold = hold;
    layout.last_scroll = follow_to.unwrap_or(cur);
    layout.last_follow_to = follow_to;
    if let Some(at) = follow_to {
        let _ = app.engine.execute("view.scroll", &json!({"to": at}));
    }
}

/// One frame's inputs to [`follow_update`].
#[derive(Clone, Copy)]
pub(crate) struct FollowFrame {
    pub(crate) playing: bool,
    pub(crate) mode_follow: bool,
    pub(crate) playhead_visible: bool,
    pub(crate) cur: Samples,
    pub(crate) last_scroll: Samples,
    pub(crate) last_follow_to: Option<Samples>,
    pub(crate) hold: bool,
    pub(crate) pos: Samples,
}

/// Next follow state after observing one frame: `(hold, follow_to)`.
///
/// The view is ours to move only while nothing else moved it: when the
/// session scroll differs from both the last seen value and our own last
/// follow target, something else (a manual pan, scrollbar, universe jump,
/// or programmatic scroll) took over, so the follow pauses (`hold`) and no
/// jump is issued. Stopping, or scrolling back to the playhead, clears the
/// hold. This is the Page follow (also used for `center`); Continuous has its own in
/// [`follow_mode_update`], and `none`/`after_playback` leave the view alone.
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
