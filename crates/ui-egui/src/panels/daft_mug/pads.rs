//! The 16 pads, and what is done with one as a whole.

use super::style::{self, CYAN, DIM, GREEN, INK, RED, VIOLET};
use super::word as tr;
use super::{Cx, Page, View, choose, library, pad_command, turn_to};
use crate::SoundApp;
use crate::panels::midi_editor::audition;
use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::PADS;

const GAP: f32 = 14.0;
pub(super) const VELOCITY: u8 = 100;

/// A pad dragged onto another.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Dragged {
    track: soundcraft_model::TrackId,
    pad: usize,
}

/// Four rows of four, as large as fits, in the middle of `r`: the first at the top left.
pub(super) fn grid(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let cell = ((r.width().min(r.height()) - 3.0 * GAP) / 4.0).floor();
    let from = r.center() - egui::Vec2::splat(cell * 2.0 + GAP * 1.5);
    let front = crate::sampler_window::front(ui.ctx(), ui.layer_id());
    for pad in 0..PADS {
        let at = Rect::from_min_size(from + vec2((pad % 4) as f32, (pad / 4) as f32) * (cell + GAP), vec2(cell, cell));
        app.daft_mug.targets.push((at, cx.tid, pad, front));
        one(app, ui, cx, view, pad, at);
    }
    hold(app, ui, cx, view);
}

/// The pointer holds the pad's note, and a loop goes on until the next click on it.
pub(super) fn hold(app: &mut SoundApp, ui: &Ui, cx: &Cx<'_>, view: &mut View) {
    if !ui.input(|i| i.pointer.primary_down()) {
        view.held = None;
    }
    if let Some(pad) = view.held.or(view.looping) {
        audition::keep(app, cx.tid, note_of(cx, pad));
        ui.ctx().request_repaint();
    }
}

pub(super) fn note_of(cx: &Cx<'_>, pad: usize) -> u8 {
    cx.value(pad, "note").round().clamp(0.0, 127.0) as u8
}

/// Sounds a pad as the pointer strikes it.
pub(super) fn strike(app: &mut SoundApp, cx: &Cx<'_>, view: &mut View, pad: usize) {
    let note = note_of(cx, pad);
    if cx.value(pad, "mode").round() == 3.0 {
        if view.looping.take() == Some(pad) {
            // Nobody keeps its note from here on, which ends it.
            return;
        }
        view.looping = Some(pad);
    } else {
        view.looping = None;
        view.held = Some(pad);
    }
    audition::press(app, cx.tid, note, VELOCITY);
}

fn one(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, pad: usize, r: Rect) {
    let loaded = cx.loaded(pad);
    let resp = ui.interact(r, ui.scope_id().with(("daft_pad", pad)), Sense::click_and_drag());
    let spoken = if cx.missing(app, pad) {
        crate::localized_format!("Pad {pad}, file not found", pad = pad + 1)
    } else if loaded {
        crate::localized_format!("Pad {pad}, {name}", pad = pad + 1, name = cx.name(pad))
    } else {
        crate::localized_format!("Pad {pad}, empty", pad = pad + 1)
    };
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, view.pad == pad, &spoken));
    let pressed = ui.input(|i| i.pointer.primary_pressed()) && resp.is_pointer_button_down_on();
    if pressed {
        choose_pad(cx, view, pad);
        if loaded {
            strike(app, cx, view, pad);
        }
    } else if resp.clicked() && !ui.input(|i| i.pointer.any_released()) {
        // From the keyboard.
        choose_pad(cx, view, pad);
        if loaded {
            audition::tap(app, cx.tid, note_of(cx, pad), VELOCITY);
        }
    }
    if resp.double_clicked() {
        view.renaming = Some((pad, cx.name(pad).to_owned(), true));
    }
    if swap(app, cx, &resp, pad, loaded) {
        choose_pad(cx, view, pad);
    }
    paint(app, ui, cx, view, pad, r, &resp);
    rename(app, ui, cx, view, pad, r);
    buttons(app, ui, cx, view, pad, r);
    resp.context_menu(|ui| {
        choose_pad(cx, view, pad);
        menu(app, ui, cx, view, pad);
    });
}

pub(super) fn choose_pad(cx: &Cx<'_>, view: &mut View, pad: usize) {
    if view.pad == pad {
        return;
    }
    if let Some(live) = &cx.live {
        live.preview_variant(view.pad, None);
        live.preview_region(view.pad, None);
        live.solo_band(view.pad, None);
    }
    view.pad = pad;
    view.slices.forget();
    view.variants.forget();
    view.wave.fit();
}

/// A pad dropped on another changes places with it; with Alt held it is copied there. Whether something came to `pad`.
fn swap(app: &mut SoundApp, cx: &Cx<'_>, resp: &egui::Response, pad: usize, loaded: bool) -> bool {
    let mut done = false;
    let here = Dragged { track: cx.tid, pad };
    if loaded && resp.dragged() && resp.ctx.input(|i| i.pointer.is_decidedly_dragging()) {
        resp.dnd_set_drag_payload(here);
    }
    if egui::DragAndDrop::has_payload_of_type::<Dragged>(&resp.ctx)
        && let Some(from) = resp.dnd_release_payload::<Dragged>().filter(|d| **d != here && d.track == cx.tid)
    {
        let copy = resp.ctx.input(|i| i.modifiers.alt);
        done |= pad_command(app, cx, "mix.pad_copy", from.pad, json!({"to": pad + 1, "swap": !copy}));
    }
    // A file from the Clip List.
    if egui::DragAndDrop::has_payload_of_type::<crate::DragSource>(&resp.ctx)
        && let Some(source) = resp.dnd_release_payload::<crate::DragSource>()
    {
        done |= pad_command(app, cx, "mix.pad_load", pad, json!({"source": source.0}));
    }
    done
}

fn paint(app: &SoundApp, ui: &Ui, cx: &Cx<'_>, view: &View, pad: usize, r: Rect, resp: &egui::Response) {
    let p = ui.painter();
    let (tint, loaded, missing) = (cx.tint(pad), cx.loaded(pad), cx.missing(app, pad));
    let (voices, place) = cx.live.as_ref().map_or((0, None), |l| l.pad(pad));
    let glow = view.glow[pad].max(if voices > 0 { 0.45 } else { 0.0 });
    let body = r.shrink(2.0);
    style::rubber(ui, body, style::hit_light(tint), glow);
    let strip = Rect::from_center_size(pos2(body.center().x, body.bottom() - 7.5), vec2(44.0, 3.0));
    if loaded {
        p.rect_filled(strip.expand(2.0), 3.0, tint.gamma_multiply(0.22));
    }
    p.rect_filled(strip, 1.5, tint.gamma_multiply(if loaded { 0.95 } else { 0.30 }));
    if view.held == Some(pad) {
        p.rect_filled(body, 11.0, style::black(0.28));
    }
    if view.pad == pad {
        p.rect_stroke(body, 12.0, Stroke::new(2.0, CYAN.gamma_multiply(0.9)), StrokeKind::Outside);
    }
    let over = egui::DragAndDrop::has_any_payload(ui.ctx()) || ui.input(|i| !i.raw.hovered_files.is_empty());
    if over && ui.ctx().pointer_latest_pos().is_some_and(|at| r.contains(at)) {
        p.rect(body, 11.0, VIOLET.gamma_multiply(0.35), Stroke::new(2.0, VIOLET), StrokeKind::Inside);
    }
    p.text(body.min + vec2(14.0, 15.0), Align2::LEFT_CENTER, format!("{:02}", pad + 1), style::strong(13.0), INK.gamma_multiply(0.75));
    let led = if missing {
        RED
    } else if loaded {
        GREEN
    } else {
        Color32::from_gray(0x9a)
    };
    let at = pos2(body.right() - 17.0, body.top() + 17.0);
    p.circle_filled(at, 8.0, led.gamma_multiply(0.35));
    p.circle_filled(at, 5.0, led);
    let middle = Rect::from_min_max(body.min + vec2(10.0, 28.0), body.max - vec2(10.0, 34.0));
    if missing {
        let text = format!("{}\n{}", tr("Error"), tr("File not found"));
        style::fit(p, middle, egui::Align::Center, &text, style::strong(13.0), RED, 3);
    } else if loaded || !cx.name(pad).is_empty() {
        style::fit(p, middle, egui::Align::Center, cx.name(pad), style::strong(16.0), INK, 2);
    } else {
        style::fit(p, middle, egui::Align::Center, tr("Empty\ndrop a file or click\nthe folder icon"), style::font(13.0), DIM, 4);
    }
    let note = soundcraft_midi::note_name(note_of(cx, pad));
    p.text(body.max - vec2(14.0, 15.0), Align2::RIGHT_CENTER, note, style::font(12.0), DIM);
    if let Some(at) = place.filter(|_| voices > 0) {
        let bar = Rect::from_min_max(pos2(body.left() + 14.0, body.bottom() - 7.0), pos2(body.right() - 14.0, body.bottom() - 4.0));
        p.rect_filled(bar, 1.5, style::white(0.15));
        p.rect_filled(bar.with_max_x(egui::lerp(bar.x_range(), at)), 1.5, style::white(0.85));
    }
    crate::widgets::show_focus(p, body, resp);
}

/// The pad's name as it is typed on it, after a double-click.
fn rename(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, pad: usize, r: Rect) {
    let Some((_, text, fresh)) = view.renaming.as_mut().filter(|(of, ..)| *of == pad) else { return };
    let at = Rect::from_center_size(r.center(), vec2(r.width() - 16.0, 28.0));
    let field =
        egui::TextEdit::singleline(text).font(style::strong(15.0)).align(egui::Align2([egui::Align::Center, egui::Align::Center])).char_limit(60);
    let resp = crate::widgets::named_text_field(ui.put(at, field), tr("Pad name"));
    if std::mem::take(fresh) {
        resp.request_focus();
    } else if resp.lost_focus() || !resp.has_focus() {
        let text = text.trim().to_owned();
        view.renaming = None;
        if !ui.input(|i| i.key_pressed(egui::Key::Escape)) && text != cx.name(pad) {
            pad_command(app, cx, "mix.pad_set", pad, json!({"name": text}));
        }
    }
}

/// The gear that opens the pad's editor and the folder that loads a file, at its foot.
fn buttons(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, pad: usize, r: Rect) {
    for (i, folder) in [false, true].into_iter().enumerate() {
        let at = Rect::from_min_size(pos2(r.left() + 8.0 + i as f32 * 32.0, r.bottom() - 34.0), vec2(26.0, 26.0));
        let resp = ui.interact(at, ui.scope_id().with(("daft_pad_key", pad, folder)), Sense::click());
        let name = if folder {
            crate::localized_format!("Load a sample into pad {pad}", pad = pad + 1)
        } else {
            crate::localized_format!("Edit pad {pad}", pad = pad + 1)
        };
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        let p = ui.painter();
        let lit = resp.hovered() || resp.has_focus();
        p.circle(at.center(), 12.0, style::black(if lit { 0.45 } else { 0.30 }), Stroke::new(1.0, style::white(if lit { 0.55 } else { 0.22 })));
        let ink = if lit { Color32::WHITE } else { INK.gamma_multiply(0.85) };
        if folder {
            let f = Rect::from_center_size(at.center() + vec2(0.0, 0.5), vec2(13.0, 10.0));
            p.rect_filled(Rect::from_min_size(f.min, vec2(5.5, 3.5)), 1.0, ink);
            p.rect_filled(f.with_min_y(f.top() + 2.0), 1.5, ink);
        } else {
            gear(p, at.center(), ink);
        }
        crate::widgets::show_focus(p, at, &resp);
        if resp.on_hover_text(name).clicked() {
            choose_pad(cx, view, pad);
            if folder {
                load(app, cx, pad);
            } else {
                turn_to(cx, view, Page::Editor);
            }
        }
    }
}

fn gear(p: &egui::Painter, c: egui::Pos2, ink: Color32) {
    for i in 0..8 {
        let a = std::f32::consts::TAU * i as f32 / 8.0;
        let d = vec2(a.cos(), a.sin());
        p.line_segment([c + d * 6.0, c + d * 8.5], Stroke::new(2.8, ink));
    }
    p.circle_stroke(c, 4.5, Stroke::new(3.8, ink));
}

/// Has the person choose a file for a pad.
pub(super) fn load(app: &mut SoundApp, cx: &Cx<'_>, pad: usize) {
    if app.services.pick_open.is_none() {
        app.ui.say(tr("Drop an audio file on this window").to_string());
        return;
    }
    if let Some(path) = choose(app, "mix.pad_load", craft_audio::DECODE_EXTENSIONS) {
        pad_command(app, cx, "mix.pad_load", pad, json!({"path": path}));
    }
}

fn menu(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, pad: usize) {
    let loaded = cx.loaded(pad) && !cx.missing(app, pad);
    if ui.button(tr("Load a Sample...")).clicked() {
        load(app, cx, pad);
    }
    let clip = app.engine.session().edit.selected_clips.first().copied();
    if ui.add_enabled(clip.is_some(), egui::Button::new(tr("Load the Selected Clip"))).clicked()
        && let Some(clip) = clip
    {
        pad_command(app, cx, "mix.pad_load", pad, json!({"clip": clip}));
    }
    if ui.button(tr("Edit This Pad")).clicked() {
        turn_to(cx, view, Page::Editor);
    }
    if ui.button(tr("Rename")).clicked() {
        view.renaming = Some((pad, cx.name(pad).to_owned(), true));
    }
    if ui.add_enabled(cx.loaded(pad), egui::Button::new(tr("Clear the Pad"))).clicked() {
        pad_command(app, cx, "mix.pad_clear", pad, json!({}));
    }
    ui.add_enabled_ui(loaded, |ui| {
        if ui.button(tr("Slice to Pads...")).clicked() {
            turn_to(cx, view, Page::Slices);
        }
        if ui.button(tr("Mutate (variants of its settings)...")).clicked() {
            turn_to(cx, view, Page::Variants);
        }
        ui.menu_button(tr("Copy to Pad"), |ui| {
            for to in (0..PADS).filter(|to| *to != pad) {
                if ui.button(format!("{:02}  {}", to + 1, cx.name(to))).clicked() {
                    pad_command(app, cx, "mix.pad_copy", pad, json!({"to": to + 1}));
                }
            }
        });
    });
    ui.menu_button(tr("Presets"), |ui| library::entries(app, ui, cx, view, library::Kind::Pad));
    ui.separator();
    ui.menu_button(tr("Color"), |ui| colours(app, ui, cx, pad));
    ui.label(egui::RichText::new(tr("Drag a pad onto another to swap them, with Alt to copy it.")).small().color(DIM));
}

/// The pad's colour, out of those the pads have.
fn colours(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, pad: usize) {
    let own = soundcraft_mix::pads::Pads::default();
    ui.horizontal_wrapped(|ui| {
        ui.set_max_width(8.0 * 30.0);
        for i in 0..PADS {
            let c = own.colour(i);
            let name = format!("#{c:06x}");
            let b = ui.add(egui::Button::new("").fill(style::tinted(c)).min_size(vec2(22.0, 22.0)));
            b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
            if b.clicked() {
                pad_command(app, cx, "mix.pad_set", pad, json!({"color": name}));
                ui.close();
            }
        }
    });
    if ui.button(tr("The Pad's Own Color")).clicked() {
        pad_command(app, cx, "mix.pad_set", pad, json!({"color": ""}));
    }
}
