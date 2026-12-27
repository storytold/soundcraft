//! The pointer over the waveform: selecting, the clip's fades and the points of its gain line.

use super::Tool;
use crate::SoundApp;
use crate::edit_window::{gain_db_at, gain_y};
use egui::{CursorIcon, PointerButton, Pos2, Rect, Response, Ui, pos2};
use serde_json::json;
use soundcraft_engine::cmd::warp::Warp;
use soundcraft_model::{Clip, Fade, FadeShape, TrackId};
use soundcraft_time::Samples;

/// What the pointer holds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum Drag {
    /// A selection from here.
    Select(Samples),
    /// The end of the fade at the clip's start, or at its end, and where it would be now.
    Fade { fade_in: bool, length: Samples },
    /// What played at `from` in the clip, and where it would be now.
    Warp { from: Samples, to: Samples },
    /// The gain point that was at `from`, or a new one.
    Point { from: Option<Samples>, at: Samples, db: f32 },
}

/// How near a handle has to be, in points.
const NEAR: f32 = 8.0;
/// How near an attack or a warp point has to be to be taken hold of.
const REACH: f32 = 12.0;

/// Where the handles of the fades are: at the top, where each ends.
pub(super) fn fade_handles(app: &SoundApp, clip: &Clip, r: Rect) -> [Pos2; 2] {
    let x = |at| app.audio_editor.view.x(clip, r, at);
    [pos2(x(clip.start + clip.fade_in.len), r.min.y + 6.0), pos2(x(clip.end() - clip.fade_out.len), r.min.y + 6.0)]
}

/// `clip` as it will be once what is held is let go.
pub(super) fn previewed(clip: &Clip, drag: Option<Drag>) -> Clip {
    let mut c = clip.clone();
    match drag {
        Some(Drag::Fade { fade_in: true, length }) => c.fade_in.len = length,
        Some(Drag::Fade { fade_in: false, length }) => c.fade_out.len = length,
        Some(Drag::Point { from, at, db }) => {
            if c.gain_env.is_empty() {
                c.gain_env = vec![(0, 0.0), (c.length, 0.0)];
            }
            c.gain_env.retain(|p| Some(p.0) != from.map(|f| f - c.start) && p.0 != at - c.start);
            c.gain_env.push((at - c.start, db - c.gain_db));
            c.gain_env.sort_by_key(|p| p.0);
        }
        _ => {}
    }
    c
}

/// The gain point under `p`, as its session position.
fn point_at(app: &SoundApp, clip: &Clip, r: Rect, p: Pos2) -> Option<Samples> {
    let near = |(at, db): &(Samples, f32)| {
        let x = app.audio_editor.view.x(clip, r, clip.start + at);
        pos2(x, gain_y(r, clip.gain_db + db)).distance(p)
    };
    let inside = clip.gain_env.iter().filter(|(at, _)| (0..=clip.length).contains(at));
    inside.map(|p| (near(p), p.0)).filter(|n| n.0 <= NEAR).min_by(|a, b| a.0.total_cmp(&b.0)).map(|n| clip.start + n.1)
}

/// The warp point or the attack under `p`, else what is right there, from the clip's start; and whether it is a warp point.
fn place_at(app: &SoundApp, clip: &Clip, r: Rect, p: Pos2) -> (Samples, bool) {
    let ed = &app.audio_editor;
    let near = |at: Samples| (ed.view.x(clip, r, clip.start + at) - p.x).abs();
    let nearest = |places: Vec<Samples>| places.into_iter().filter(|at| near(*at) <= REACH).min_by(|a, b| near(*a).total_cmp(&near(*b)));
    let points = ed.warp.as_ref().map_or(Vec::new(), inner_points);
    if let Some(at) = nearest(points) {
        return (at, true);
    }
    let there = ed.view.at(clip, r, p.x) - clip.start;
    (nearest(ed.attacks_now()).unwrap_or(there.clamp(1, (clip.length - 1).max(1))), false)
}

/// Where the warp points are in the clip, without its ends.
pub(super) fn inner_points(w: &Warp) -> Vec<Samples> {
    w.points.get(1..w.points.len().saturating_sub(1)).unwrap_or_default().iter().map(|p| p.1).collect()
}

/// How far what is at `from` can go: to what holds the sound on both sides of it, attacks included.
fn room(app: &SoundApp, clip: &Clip, from: Samples) -> (Samples, Samples) {
    let ed = &app.audio_editor;
    let mut held = ed.warp.as_ref().map_or(Vec::new(), inner_points);
    held.extend(ed.attacks_now());
    held.extend([0, clip.length]);
    let before = held.iter().copied().filter(|at| *at < from).max().unwrap_or(0);
    let after = held.iter().copied().filter(|at| *at > from).min().unwrap_or(clip.length);
    // Neither side squeezed to less than a third.
    (before + (from - before) / 3 + 1, after - (after - from) / 3 - 1)
}

fn begin(app: &SoundApp, track: TrackId, clip: &Clip, r: Rect, p: Pos2, extend: bool) -> Drag {
    let [a, b] = fade_handles(app, clip, r);
    if a.distance(p) <= NEAR || b.distance(p) <= NEAR {
        let fade_in = a.distance(p) <= b.distance(p);
        return Drag::Fade { fade_in, length: if fade_in { clip.fade_in.len } else { clip.fade_out.len } };
    }
    let at = app.audio_editor.view.at(clip, r, p.x).clamp(clip.start, clip.end());
    if app.audio_editor.tool == Tool::Warp {
        let (from, _) = place_at(app, clip, r, p);
        return Drag::Warp { from, to: from };
    }
    if app.audio_editor.tool == Tool::Volume {
        return Drag::Point { from: point_at(app, clip, r, p), at, db: gain_db_at(r, p.y) };
    }
    match app.selected_sound(track, clip).filter(|_| extend) {
        // From the end that is further away.
        Some((from, to)) => Drag::Select(if (at - from).abs() > (at - to).abs() { from } else { to }),
        None => Drag::Select(app.snapped(clip, at, true)),
    }
}

pub(super) fn handle(app: &mut SoundApp, ui: &Ui, r: Rect, resp: &Response, track: TrackId, clip: &Clip) {
    wheel(app, ui, r, resp, clip);
    if resp.dragged_by(PointerButton::Middle) {
        app.audio_editor.view.pan(clip, -f64::from(resp.drag_delta().x));
        ui.set_cursor_icon(CursorIcon::Grabbing);
        return;
    }
    if let Some(p) = resp.hover_pos() {
        let on_handle = fade_handles(app, clip, r).iter().any(|h| h.distance(p) <= NEAR);
        let icon = match app.audio_editor.tool {
            _ if on_handle => CursorIcon::ResizeHorizontal,
            Tool::Warp => CursorIcon::ResizeHorizontal,
            Tool::Volume => CursorIcon::Crosshair,
            Tool::Select => CursorIcon::Text,
        };
        ui.set_cursor_icon(icon);
    }
    let Some(p) = resp.interact_pointer_pos() else {
        app.audio_editor.drag = None;
        return;
    };
    if resp.double_clicked() && app.audio_editor.tool == Tool::Select {
        app.select_sound(track, clip.start, clip.end());
        return;
    }
    let (extend, alt, primary) = ui.input(|i| (i.modifiers.shift, i.modifiers.alt, i.pointer.primary_down()));
    let started = resp.drag_started_by(PointerButton::Primary);
    if started || (resp.is_pointer_button_down_on() && primary && app.audio_editor.drag.is_none()) {
        let from = ui.input(|i| i.pointer.press_origin()).unwrap_or(p);
        app.audio_editor.drag = Some(begin(app, track, clip, r, from, extend));
    }
    let clicked = resp.clicked_by(PointerButton::Primary);
    let Some(drag) = app.audio_editor.drag else { return };
    let at = app.audio_editor.view.at(clip, r, p.x).clamp(clip.start, clip.end());
    let done = clicked || resp.drag_stopped();
    let drag = match drag {
        Drag::Select(from) => {
            let to = app.snapped(clip, at, done);
            let held = !clicked || extend;
            app.select_sound(track, if held { from } else { to }, to);
            drag
        }
        Drag::Fade { fade_in, .. } => {
            let at = app.snapped(clip, at, false);
            Drag::Fade { fade_in, length: if fade_in { at - clip.start } else { clip.end() - at } }
        }
        Drag::Warp { from, .. } => {
            let (first, last) = room(app, clip, from);
            Drag::Warp { from, to: (app.snapped(clip, at, false) - clip.start).clamp(first.min(last), last.max(first)) }
        }
        Drag::Point { from, .. } => Drag::Point { from, at: app.snapped(clip, at, false), db: gain_db_at(r, p.y) },
    };
    app.audio_editor.drag = Some(drag);
    if done {
        app.audio_editor.drag = None;
        land(app, clip, drag, clicked, alt);
    }
}

/// Lets go of a fade or a gain point: one undo step.
fn land(app: &mut SoundApp, clip: &Clip, drag: Drag, clicked: bool, alt: bool) {
    match drag {
        Drag::Select(_) => {}
        // A click on a handle leaves the fade as it is.
        Drag::Fade { .. } if clicked => {}
        Drag::Fade { fade_in, length } => {
            let was = if fade_in { clip.fade_in } else { clip.fade_out };
            let shape = if was.len > 0 { was.shape } else { app.audio_editor.shape };
            app.set_fade(clip.id, fade_in, length, shape);
        }
        // Without a drag, what was clicked is held where it is: what is moved beside it leaves it there.
        Drag::Warp { from, .. } if clicked && alt => app.free_sound(clip.id, from),
        Drag::Warp { from, .. } if clicked => app.move_sound(clip.id, from, from),
        Drag::Warp { from, to } => app.move_sound(clip.id, from, to),
        Drag::Point { from: Some(at), .. } if clicked && alt => remove_point(app, clip, at),
        Drag::Point { from: Some(_), .. } if clicked => {}
        Drag::Point { from, at, db } => {
            let mut p = json!({"clip": clip.id.0, "at": at, "db": db});
            if let Some(from) = from {
                p["from"] = json!(from);
            }
            let done = app.run("clip.gain_point", p);
            app.tell_audio(done);
        }
    }
}

fn remove_point(app: &mut SoundApp, clip: &Clip, at: Samples) {
    let done = app.run("clip.gain_point_remove", json!({"clip": clip.id.0, "at": at}));
    app.tell_audio(done);
}

/// The wheel moves along the clip; with Ctrl it zooms in time around the pointer, with Alt it raises the waveform.
fn wheel(app: &mut SoundApp, ui: &Ui, r: Rect, resp: &Response, clip: &Clip) {
    let Some(p) = resp.hover_pos() else { return };
    let (zoom, by, alt) = ui.ctx().input_mut(|i| (i.zoom_delta(), std::mem::take(&mut i.smooth_scroll_delta), i.modifiers.alt));
    let view = &mut app.audio_editor.view;
    if (zoom - 1.0).abs() > 1e-4 {
        view.zoom(clip, 1.0 / f64::from(zoom), p.x - r.min.x);
    }
    let by = by.x + by.y;
    if by == 0.0 {
        return;
    }
    if alt {
        view.set_height(view.height() * (by * 0.005).exp());
    } else {
        view.pan(clip, -f64::from(by));
    }
}

/// The right-click menu: what is under the pointer first, then the selection.
pub(super) fn menu(app: &mut SoundApp, resp: &Response, r: Rect, clip: &Clip) {
    use crate::localization::text;
    let key = egui::Id::unique("audio-editor-menu-at");
    if resp.secondary_clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        resp.ctx.data_mut(|d| d.insert_temp(key, p));
    }
    resp.context_menu(|ui| {
        let p: Pos2 = ui.ctx().data(|d| d.get_temp(key)).unwrap_or(r.center());
        let at = app.audio_editor.view.at(clip, r, p.x) - clip.start;
        let fade = |f: Fade, inside: bool| (f.len > 0 && inside).then_some(f.len);
        let sides = [(true, fade(clip.fade_in, at < clip.fade_in.len)), (false, fade(clip.fade_out, at > clip.length - clip.fade_out.len))];
        for (fade_in, length) in sides.into_iter().filter_map(|(side, len)| Some((side, len?))) {
            for shape in FadeShape::ALL {
                if ui.button(text(shape.label())).clicked() {
                    app.set_fade(clip.id, fade_in, length, shape);
                    ui.close();
                }
            }
            if ui.button(text("Remove the Fade")).clicked() {
                app.set_fade(clip.id, fade_in, 0, FadeShape::Linear);
                ui.close();
            }
            ui.separator();
        }
        if let Some(point) = point_at(app, clip, r, p) {
            if ui.button(text("Remove the Volume Point")).clicked() {
                remove_point(app, clip, point);
                ui.close();
            }
            ui.separator();
        }
        let (place, held) = place_at(app, clip, r, p);
        if held {
            if ui.button(text("Remove the Warp Point")).clicked() {
                app.free_sound(clip.id, place);
                ui.close();
            }
            ui.separator();
        }
        super::window::sound_menu(app, ui);
    });
}
