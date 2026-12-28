//! The 16 pads, and what is done with one as a whole.

use super::style::{self, DIM, INK};
use super::{Cx, Tab, View, choose, choose_folder, choose_new, outside, pad_command};
use crate::SoundApp;
use crate::localization::text as tr;
use crate::panels::midi_editor::audition;
use egui::{Align2, Color32, Rect, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::plugins::daft_mug::PADS;

const GAP: f32 = 10.0;
const VELOCITY: u8 = 100;

/// A pad dragged onto another.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Dragged {
    track: soundcraft_model::TrackId,
    pad: usize,
}

pub(super) fn grid(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let cell = (r.width() - 3.0 * GAP) / 4.0;
    let front = crate::sampler_window::front(ui.ctx(), ui.layer_id());
    for pad in 0..PADS {
        let min = r.min + vec2((pad % 4) as f32, (pad / 4) as f32) * (cell + GAP);
        let at = Rect::from_min_size(min, vec2(cell, cell));
        app.daft_mug.targets.push((at, cx.tid, pad, front));
        one(app, ui, cx, view, pad, at);
    }
    // The pointer holds the pad's note, and a loop goes on until the next click on it.
    let down = ui.input(|i| i.pointer.primary_down());
    if !down {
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
    let held = cx.pads.get(pad);
    let name = held.map_or("", |p| p.name.as_str());
    let resp = ui.interact(r, ui.scope_id().with(("daft_pad", pad)), Sense::click_and_drag());
    let spoken = if loaded {
        crate::localized_format!("Pad {pad}, {name}", pad = pad + 1, name = name)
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
    } else if resp.clicked() && loaded && !ui.input(|i| i.pointer.any_released()) {
        // From the keyboard.
        choose_pad(cx, view, pad);
        audition::tap(app, cx.tid, note_of(cx, pad), VELOCITY);
    } else if resp.double_clicked() && !loaded {
        load(app, cx, pad);
    }
    if swap(app, cx, &resp, pad, loaded) {
        choose_pad(cx, view, pad);
    }
    paint(ui, cx, view, pad, r, &resp);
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

fn paint(ui: &Ui, cx: &Cx<'_>, view: &View, pad: usize, r: Rect, resp: &egui::Response) {
    let p = ui.painter();
    let (tint, loaded) = (cx.tint(pad), cx.loaded(pad));
    let (voices, place) = cx.live.as_ref().map_or((0, None), |l| l.pad(pad));
    let glow = view.glow[pad].max(if voices > 0 { 0.45 } else { 0.0 });
    let body = r.shrink(2.0);
    style::rubber(p, body, style::hit_light(tint), glow, view.held == Some(pad));
    if view.pad == pad {
        p.rect_stroke(body, 12.0, Stroke::new(2.0, style::CYAN.gamma_multiply(0.9)), StrokeKind::Outside);
    }
    let over = egui::DragAndDrop::has_any_payload(ui.ctx()) || ui.input(|i| !i.raw.hovered_files.is_empty());
    if over && ui.ctx().pointer_latest_pos().is_some_and(|at| r.contains(at)) {
        p.rect_filled(body, 11.0, style::VIOLET.gamma_multiply(0.35));
    }
    p.text(body.min + vec2(11.0, 9.0), Align2::LEFT_TOP, format!("{:02}", pad + 1), crate::theme::bold(13.0), INK.gamma_multiply(0.75));
    let led = pos2(body.right() - 15.0, body.top() + 16.0);
    p.circle_filled(led, 4.5, if loaded { Color32::from_rgb(0x39, 0xe8, 0x8a) } else { Color32::from_white_alpha(50) });
    let middle = Rect::from_min_max(body.min + vec2(9.0, 30.0), body.max - vec2(9.0, 36.0));
    if loaded {
        let name = cx.pads.get(pad).map_or("", |p| p.name.as_str());
        let mut job = egui::text::LayoutJob::simple(name.to_string(), crate::theme::bold(14.0), INK, middle.width());
        job.wrap.max_rows = 2;
        job.halign = egui::Align::Center;
        let laid = p.layout_job(job);
        p.galley(pos2(middle.center().x, middle.center().y - laid.size().y / 2.0), laid, INK);
    } else {
        p.text(middle.center() - vec2(0.0, 7.0), Align2::CENTER_CENTER, tr("Empty"), style::font(12.0), DIM);
        p.text(middle.center() + vec2(0.0, 8.0), Align2::CENTER_CENTER, tr("drop a file here"), style::font(10.5), DIM);
    }
    let note = soundcraft_midi::note_name(note_of(cx, pad));
    p.text(body.max - vec2(11.0, 15.0), Align2::RIGHT_BOTTOM, note, style::font(11.0), DIM);
    let bar = Rect::from_min_max(pos2(body.left() + 13.0, body.bottom() - 9.0), pos2(body.right() - 13.0, body.bottom() - 6.0));
    match place {
        Some(at) if voices > 0 => {
            p.rect_filled(bar, 1.5, Color32::from_white_alpha(38));
            p.rect_filled(bar.with_max_x(egui::lerp(bar.x_range(), at)), 1.5, Color32::WHITE);
        }
        _ => {
            let strip = Rect::from_center_size(bar.center(), vec2(44.0, 3.0));
            p.rect_filled(strip, 1.5, tint.gamma_multiply(if loaded { 0.95 } else { 0.3 }));
        }
    }
    crate::widgets::show_focus(p, body, resp);
}

/// The folder that loads a file, at the foot of the pad.
fn buttons(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, pad: usize, r: Rect) {
    let at = Rect::from_min_size(pos2(r.left() + 9.0, r.bottom() - 35.0), vec2(24.0, 24.0));
    let resp = ui.interact(at, ui.scope_id().with(("daft_folder", pad)), Sense::click());
    let name = crate::localized_format!("Load a sample into pad {pad}", pad = pad + 1);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    let p = ui.painter();
    let lit = resp.hovered() || resp.has_focus();
    p.circle(
        at.center(),
        12.0,
        Color32::from_black_alpha(if lit { 115 } else { 76 }),
        Stroke::new(1.0, Color32::from_white_alpha(if lit { 140 } else { 56 })),
    );
    let ink = if lit { Color32::WHITE } else { INK.gamma_multiply(0.85) };
    let folder = Rect::from_center_size(at.center() + vec2(0.0, 0.5), vec2(13.0, 10.0));
    p.rect_filled(Rect::from_min_size(folder.min, vec2(5.5, 3.5)), 1.0, ink);
    p.rect_filled(folder.with_min_y(folder.top() + 2.0), 1.5, ink);
    crate::widgets::show_focus(p, at, &resp);
    if resp.on_hover_text(tr("Choose an audio file for this pad")).clicked() {
        choose_pad(cx, view, pad);
        load(app, cx, pad);
    }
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
    let loaded = cx.loaded(pad);
    if ui.button(tr("Load...")).clicked() {
        load(app, cx, pad);
    }
    let clip = app.engine.session().edit.selected_clips.first().copied();
    if ui.add_enabled(clip.is_some(), egui::Button::new(tr("Load the Selected Clip"))).clicked()
        && let Some(clip) = clip
    {
        pad_command(app, cx, "mix.pad_load", pad, json!({"clip": clip}));
    }
    ui.add_enabled_ui(loaded, |ui| {
        if ui.button(tr("Slice to Pads...")).clicked() {
            view.tab = Tab::Slices;
        }
        if ui.button(tr("Variants...")).clicked() {
            view.tab = Tab::Variants;
        }
        ui.menu_button(tr("Copy to Pad"), |ui| {
            for to in (0..PADS).filter(|to| *to != pad) {
                if ui.button(format!("{:02}  {}", to + 1, cx.pads.get(to).map_or("", |p| p.name.as_str()))).clicked() {
                    pad_command(app, cx, "mix.pad_copy", pad, json!({"to": to + 1}));
                }
            }
        });
        if ui.button(tr("Export as WAV...")).clicked()
            && let Some(folder) = choose_folder(app)
            && pad_command(app, cx, "mix.pad_export", pad, json!({"folder": folder}))
        {
            app.ui.say(crate::localized_format!("Written to {path}", path = folder));
        }
    });
    ui.separator();
    if ui.button(tr("Load Pad Preset...")).clicked()
        && let Some(path) = choose(app, "mix.pad_open", &["dmpad"])
    {
        pad_command(app, cx, "mix.pad_open", pad, json!({"path": path}));
    }
    if ui.button(tr("Save Pad Preset...")).clicked() {
        let name = cx.pads.get(pad).map(|p| p.name.clone()).filter(|n| !n.is_empty()).unwrap_or_else(|| format!("Pad {}", pad + 1));
        if let Some(path) = choose_new(app, tr("Save Pad Preset..."), &name, "dmpad") {
            pad_command(app, cx, "mix.pad_save", pad, json!({"path": path, "replace": true}));
        }
    }
    ui.separator();
    if ui.add_enabled(loaded, egui::Button::new(tr("Clear"))).clicked() {
        pad_command(app, cx, "mix.pad_clear", pad, json!({}));
    }
    ui.label(egui::RichText::new(tr("Drag a pad onto another to swap them, with Alt to copy it.")).small().color(outside()));
}

/// The pad's name, which a click edits.
pub(super) fn name_field(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let now = cx.pads.get(cx.pad).map_or("", |p| p.name.as_str());
    let id = ui.scope_id().with(("daft_name", cx.pad));
    let mut typed = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| now.to_string());
    let field = egui::TextEdit::singleline(&mut typed).id(id.with("field")).desired_width(190.0).char_limit(60).hint_text(tr("Pad name"));
    let resp = crate::widgets::named_text_field(ui.add(field), tr("Pad name"));
    if resp.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, typed));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
        if resp.lost_focus() && typed.trim() != now && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            pad_command(app, cx, "mix.pad_set", cx.pad, json!({"name": typed.trim()}));
        }
    }
}

/// The pad's colour, out of those the pads have.
pub(super) fn colour_button(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>) {
    let tint = cx.tint(cx.pad);
    let button = egui::Button::new("").fill(tint).min_size(vec2(22.0, 22.0));
    let menu = egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
        let own = soundcraft_mix::pads::Pads::default();
        ui.horizontal_wrapped(|ui| {
            ui.set_max_width(8.0 * 30.0);
            for i in 0..PADS {
                let c = own.colour(i);
                let name = format!("#{c:06x}");
                let b = ui.add(egui::Button::new("").fill(style::tinted(c)).min_size(vec2(22.0, 22.0)));
                b.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                if b.clicked() {
                    pad_command(app, cx, "mix.pad_set", cx.pad, json!({"color": name}));
                    ui.close();
                }
            }
        });
        if ui.button(tr("The Pad's Own Color")).clicked() {
            pad_command(app, cx, "mix.pad_set", cx.pad, json!({"color": ""}));
        }
    });
    menu.0.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tr("Pad color")));
}
