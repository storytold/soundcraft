//! A pad's editor: its sample and its export, its tempo, its waveform, and all its settings, card under card.

use super::style::{self, DIM, INK, Look};
use super::{Cx, Page, View, choose_new, eq, library, pad_command, pads, set, sound, turn_to, wave};
use crate::SoundApp;
use crate::localization::text as tr;
use egui::{Align2, Rect, Ui, pos2, vec2};
use serde_json::json;

/// The cards from the top, and the room inside each.
const CARDS: [(&str, f32); 8] = [
    ("SAMPLE AND EXPORT", 86.0),
    ("TEMPO AND STRETCHING (THE PITCH DOES NOT CHANGE)", 138.0),
    ("WAVEFORM", 294.0),
    ("TONE, LEVEL AND MIDI", 404.0),
    ("ENVELOPE AND FADES", 306.0),
    ("4-BAND EQUALIZER", eq::HEIGHT),
    ("EFFECTS: SATURATION, BITCRUSHER, CHORUS, DELAY", 362.0),
    ("CONVOLUTION REVERB", 116.0),
];
/// What a card takes beside the room inside.
const RIM: f32 = 70.0;
const GAP: f32 = 18.0;

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    style::page(ui, r);
    let body = top(app, ui, cx, view, r);
    let tall: f32 = CARDS.iter().map(|(_, h)| h + RIM + GAP).sum();
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(("daft_editor", cx.pad)));
    egui::ScrollArea::vertical().auto_shrink(false).show(&mut child, |ui| {
        let (all, _) = ui.allocate_exact_size(vec2(ui.available_width(), tall + 6.0), egui::Sense::hover());
        let mut y = all.top() + 6.0;
        for (i, (title, h)) in CARDS.into_iter().enumerate() {
            let at = Rect::from_min_size(pos2(all.left() + 22.0, y), vec2(all.width() - 44.0, h + RIM));
            y += h + RIM + GAP;
            // What is out of sight is not drawn, unless the keyboard is on its way there.
            let in_sight = at.expand(200.0).intersects(ui.clip_rect());
            if in_sight {
                let inside = style::card(ui.painter(), at, tr(title));
                card(app, ui, cx, view, (i, inside));
            }
        }
    });
    pads::hold(app, ui, cx, view);
}

fn card(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, (i, r): (usize, Rect)) {
    match i {
        0 => sample(app, ui, cx, view, r),
        1 => sound::tempo(app, ui, cx, r),
        2 => waveform(app, ui, cx, view, r),
        3 => sound::tone(app, ui, cx, r),
        4 => sound::envelope(app, ui, cx, r),
        5 => eq::eq(app, ui, cx, view, r),
        6 => sound::effects(app, ui, cx, r),
        _ => sound::reverb(app, ui, cx, view, r),
    }
}

/// The way back, the pad's name, the button that plays it and its presets. The room under them.
fn top(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) -> Rect {
    let area = r.shrink2(vec2(24.0, 14.0));
    let row = |x: f32, wide: f32| Rect::from_min_size(pos2(x, area.top() + 4.0), vec2(wide, 36.0));
    if style::button(ui, row(area.left(), 120.0), tr("Back"), Look::Glass, None, true).clicked() {
        turn_to(cx, view, Page::Pads);
    }
    let presets = style::button(ui, row(area.right() - 130.0, 130.0), tr("Presets"), Look::Glass, None, true);
    egui::Popup::menu(&presets).show(|ui| library::entries(app, ui, cx, view, library::Kind::Pad));
    let play = style::button(ui, row(area.right() - 318.0, 180.0), tr("Listen"), Look::Glass, None, cx.loaded(cx.pad));
    if play.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
        pads::strike(app, cx, view, cx.pad);
    } else if play.clicked() && !ui.input(|i| i.pointer.any_released()) {
        crate::panels::midi_editor::audition::tap(app, cx.tid, pads::note_of(cx, cx.pad), pads::VELOCITY);
    }
    name(app, ui, cx, view, Rect::from_min_max(pos2(area.left() + 134.0, area.top() + 4.0), pos2(area.right() - 330.0, area.top() + 40.0)));
    let strip = Rect::from_min_size(pos2(area.left() + 10.0, area.top() + 54.0), vec2(40.0, 4.0));
    ui.painter().rect_filled(strip, 2.0, cx.tint(cx.pad));
    let session = app.engine.session();
    let file = cx.pads.get(cx.pad).and_then(|p| session.source(p.original.or(p.source)?)).map(|s| s.name.clone());
    let info = match (file, &cx.audio) {
        (Some(name), Some(a)) => {
            let rate = a.buffer.sample_rate.max(1) as f32;
            format!("{name}   ·   {:.2} s   ·   {:.1} kHz", a.frames() as f32 / rate, rate / 1000.0)
        }
        (Some(name), None) => crate::localized_format!("Error: file not found ({name})", name = name),
        (None, _) => tr("No sample").to_owned(),
    };
    ui.painter().text(pos2(area.left() + 10.0, area.top() + 77.0), Align2::LEFT_CENTER, info, style::font(13.0), DIM);
    Rect::from_min_max(pos2(r.left(), area.top() + 94.0), r.max)
}

/// The pad's name, which a click edits.
fn name(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, _view: &View, r: Rect) {
    let now = cx.name(cx.pad);
    let id = ui.scope_id().with(("daft_name", cx.pad));
    let mut typed = ui.data(|d| d.get_temp::<String>(id)).unwrap_or_else(|| now.to_string());
    let hint = egui::RichText::new(tr("Pad name")).font(style::strong(22.0)).color(DIM);
    let field = egui::TextEdit::singleline(&mut typed)
        .id(id.with("field"))
        .font(style::strong(22.0))
        .text_color(INK)
        .frame(egui::Frame::NONE)
        .char_limit(60)
        .hint_text(hint);
    let resp = crate::widgets::named_text_field(ui.put(r, field), tr("Pad name"));
    if resp.has_focus() {
        ui.data_mut(|d| d.insert_temp(id, typed));
    } else {
        ui.data_mut(|d| d.remove::<String>(id));
        if resp.lost_focus() && typed.trim() != now && !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            pad_command(app, cx, "mix.pad_set", cx.pad, json!({"name": typed.trim()}));
        }
    }
}

fn sample(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let key = |x: f32, y: f32, wide: f32| Rect::from_min_size(r.min + vec2(x, y), vec2(wide, 36.0));
    if style::button(ui, key(0.0, 0.0, 190.0), tr("Load a Sample..."), Look::Glass, None, true).clicked() {
        pads::load(app, cx, cx.pad);
    }
    if style::button(ui, key(200.0, 0.0, 90.0), tr("Clear"), Look::Glass, None, cx.loaded(cx.pad)).clicked() {
        pad_command(app, cx, "mix.pad_clear", cx.pad, json!({}));
    }
    let can = cx.audio.is_some();
    if style::button(ui, key(300.0, 0.0, 190.0), tr("Slice to Pads..."), Look::Glass, None, can).clicked() {
        turn_to(cx, view, Page::Slices);
    }
    if style::button(ui, key(500.0, 0.0, 150.0), tr("Mutate..."), Look::Glass, None, can).clicked() {
        turn_to(cx, view, Page::Variants);
    }
    let loud = style::button(ui, key(0.0, 48.0, 120.0), tr("Normalize"), Look::Glass, Some(view.normalize), true);
    if loud.on_hover_text(tr("The exported file is as loud as it can be")).clicked() {
        view.normalize = !view.normalize;
    }
    if style::button(ui, key(128.0, 48.0, 190.0), tr("Export as WAV..."), Look::Glass, None, can).clicked() {
        let name = if cx.name(cx.pad).is_empty() { format!("Pad {}", cx.pad + 1) } else { cx.name(cx.pad).to_owned() };
        if let Some(path) = choose_new(app, tr("Export as WAV..."), &name, "wav")
            && pad_command(app, cx, "mix.pad_export", cx.pad, json!({"path": path, "normalize": view.normalize}))
        {
            view.note = crate::localized_format!("Written to {path}", path = path);
        }
    }
    let note = Rect::from_min_max(pos2(r.left() + 332.0, r.top() + 48.0), pos2(r.right(), r.top() + 84.0));
    style::fit(ui.painter(), note, egui::Align::Min, &view.note, style::font(12.0), DIM, 1);
}

fn waveform(app: &mut SoundApp, ui: &mut Ui, cx: &Cx<'_>, view: &mut View, r: Rect) {
    let mut x = r.left();
    let mut key = |ui: &Ui, wide: f32, gap: f32, name: &str, tip: &str, on: Option<bool>| {
        let at = Rect::from_min_size(pos2(x, r.top()), vec2(wide, 36.0));
        x += wide + gap;
        style::button(ui, at, tr(name), Look::Glass, on, true).on_hover_text(tr(tip)).clicked()
    };
    if key(ui, 40.0, 6.0, "-", "Zoom out (or the wheel)", None) {
        view.wave.zoom_by(0.5);
    }
    if key(ui, 40.0, 6.0, "+", "Zoom in (or the wheel on the waveform)", None) {
        view.wave.zoom_by(2.0);
    }
    if key(ui, 70.0, 6.0, "All", "Shows the whole file", None) {
        view.wave.fit();
    }
    if key(ui, 130.0, 14.0, "Zoom to Part", "Shows the part that plays", None) {
        view.wave.zoom_to(cx.v("start"), cx.v("end"));
    }
    if key(ui, 190.0, 14.0, "Reset the Part", "From 0 % to 100 % (the file is never changed)", None) {
        for (what, v) in [("start", 0.0), ("end", 1.0)] {
            if cx.v(what) != v {
                set(app, cx, what, v);
            }
        }
    }
    let back = cx.v("reverse") >= 0.5;
    if key(ui, 110.0, 0.0, "Reverse", "Plays the part backwards (without changing the file)", Some(back)) {
        set(app, cx, "reverse", f32::from(u8::from(!back)));
    }
    wave::editor(app, ui, cx, view, r.with_min_y(r.top() + 44.0));
}
