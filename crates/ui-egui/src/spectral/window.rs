//! The Spectral Editor's window: listening and tools on top, what can be done with the selection at the left, the picture
//! with its time and frequencies.

use super::view::Detail;
use super::{Edit, Tool, pointer};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, mono};
use crate::widgets::{FineSlider, icon_button};
use egui::{Align2, Color32, FontId, Key, Rect, Sense, Stroke, Ui, pos2, vec2};
use soundcraft_dsp::spectral::{Fill, Selection};

const SIDE_W: f32 = 216.0;
const HZ_W: f32 = 44.0;
const RULER_H: f32 = 20.0;
const BAR_H: f32 = 16.0;
/// The points between the columns the selection is painted in.
const COLUMN: f32 = 2.0;

pub(crate) fn viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("soundcraft.spectral")
}

/// Whether the keys are this window's in every pass: where windows are shown inside the main one.
pub(crate) fn has_keys(app: &SoundApp) -> bool {
    app.spectral.open && app.docking_context.as_ref().is_some_and(egui::Context::embed_viewports)
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    if !app.spectral.open {
        return;
    }
    let name = app.spectral.doc.as_ref().map_or("", |d| d.was.name.as_str());
    let title = format!("{name}  —  {}", text("Spectral Editor"));
    let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([1280.0, 760.0]).with_min_inner_size([760.0, 440.0]);
    ctx.show_viewport_immediate(viewport(), builder, |ui, class| {
        ui.set_style(ui.ctx().global_style());
        if std::mem::take(&mut app.spectral.come_forward) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if !app.spectral.asking {
            keys(app, ui);
        }
        contents(app, ui);
        if class != egui::ViewportClass::EmbeddedWindow {
            app.text_focused_in_other_window |= ui.ctx().input(|i| i.focused) && ui.ctx().text_edit_focused();
        }
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            leave(app, ui.ctx());
        }
    });
}

/// Closes the window, unless there are edits: then it asks first.
fn leave(app: &mut SoundApp, ctx: &egui::Context) {
    if app.spectral.doc.as_ref().is_some_and(|d| d.edited() || d.working.is_some()) {
        app.spectral.asking = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    } else {
        app.close_spectral();
    }
}

fn keys(app: &mut SoundApp, ui: &Ui) {
    if ui.ctx().text_edit_focused() {
        return;
    }
    let take = |m: egui::Modifiers, key: Key| ui.input_mut(|i| i.consume_key(m, key));
    let (none, command, shift) = (egui::Modifiers::NONE, egui::Modifiers::COMMAND, egui::Modifiers::SHIFT);
    if take(command | shift, Key::Z) || take(command, Key::Y) {
        app.undo_spectral(true);
    } else if take(command, Key::Z) {
        app.undo_spectral(false);
    }
    if take(command, Key::A)
        && let Some(doc) = &mut app.spectral.doc
    {
        let all = super::named_all(doc);
        doc.select(all, false);
    }
    if take(none, Key::Delete) || take(none, Key::Backspace) {
        app.edit_spectral(Edit::Erase);
    }
    if take(none, Key::Space) {
        toggle(app, false);
    }
    if take(none, Key::Escape)
        && let Some(doc) = &mut app.spectral.doc
    {
        doc.selection.shapes.clear();
        doc.drag = None;
    }
    for (tool, key) in Tool::ALL.into_iter().zip([Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6]) {
        if take(none, key) {
            app.spectral.tool = tool;
        }
    }
}

fn toggle(app: &mut SoundApp, original: bool) {
    if app.hears_spectral() {
        app.stop_spectral();
        return;
    }
    let done = app.listen(original);
    app.tell_spectral(done);
}

fn contents(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let bar = egui::Frame::NONE.fill(t.toolbar_bg).inner_margin(egui::Margin::symmetric(8, 4));
    egui::Panel::top("spectral_tools").exact_size(34.0).frame(bar).show(ui, |ui| {
        ui.horizontal_centered(|ui| toolbar(app, ui));
    });
    egui::Panel::bottom("spectral_state").exact_size(24.0).frame(bar.inner_margin(egui::Margin::symmetric(8, 3))).show(ui, |ui| {
        ui.horizontal_centered(|ui| state_line(app, ui));
    });
    let side = egui::Frame::NONE.fill(t.panel_bg2).inner_margin(egui::Margin::same(8));
    egui::Panel::left("spectral_side").exact_size(SIDE_W).resizable(false).frame(side).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| column(app, ui));
    });
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.panel_bg)).show(ui, |ui| {
        if app.spectral.asking {
            question(app, ui);
        } else {
            spectrum(app, ui);
        }
    });
}

/// What becomes of edits that were not applied, when the window is closed.
fn question(app: &mut SoundApp, ui: &mut Ui) {
    ui.vertical_centered(|ui| {
        ui.add_space(ui.available_height() * 0.35);
        ui.heading(text("Apply the edits to the clip?"));
        ui.add_space(12.0);
        if ui.add(crate::widgets::primary_button(text("Apply and Close"))).clicked() {
            match app.apply_spectral() {
                Ok(_) => app.close_spectral(),
                Err(why) => (app.spectral.said, app.spectral.asking) = (Some(why), false),
            }
        }
        if ui.button(text("Close Without Applying")).clicked() {
            app.close_spectral();
        }
        if ui.button(text("Go On Editing")).clicked() || ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, Key::Escape)) {
            app.spectral.asking = false;
        }
    });
}

fn toolbar(app: &mut SoundApp, ui: &mut Ui) {
    let size = vec2(30.0, 24.0);
    let heard = app.hears_spectral();
    if icon_button(ui, size, if heard { "stop" } else { "play" }, heard, "Listen to the selected time, or from the cursor on (Space)").clicked() {
        toggle(app, false);
    }
    if icon_button(ui, size, "loop", app.spectral.looped, "Play it over and over").clicked() {
        app.spectral.looped = !app.spectral.looped;
    }
    let some = app.spectral.doc.as_ref().is_some_and(|d| !d.selection.is_empty());
    let alone = egui::Button::new(text("Selection Alone"));
    if ui.add_enabled(some, alone).on_hover_text(text("Listens to nothing but what is selected")).clicked() {
        let done = app.listen_to_selection();
        app.tell_spectral(done);
    }
    let edited = app.spectral.doc.as_ref().is_some_and(super::Document::edited);
    if ui.add_enabled(edited, egui::Button::new(text("Before"))).on_hover_text(text("Listens to the clip without the edits")).clicked() {
        app.stop_spectral();
        toggle(app, true);
    }
    ui.separator();
    for tool in Tool::ALL {
        let (icon, tip) = tool.icon_and_tip();
        if icon_button(ui, size, icon, app.spectral.tool == tool, tip).clicked() {
            app.spectral.tool = tool;
        }
    }
    ui.separator();
    let (undo, redo) = app.spectral.doc.as_ref().map_or((0, 0), |d| (d.undo.len(), d.redo.len()));
    if ui.add_enabled(undo > 0, egui::Button::new(text("Undo"))).clicked() {
        app.undo_spectral(false);
    }
    if ui.add_enabled(redo > 0, egui::Button::new(text("Redo"))).clicked() {
        app.undo_spectral(true);
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let apply = crate::widgets::primary_button(text("Apply to the Clip"));
        if ui.add_enabled(edited, apply).on_hover_text(text("Puts the edited sound in the session, and the layers on new tracks")).clicked() {
            let done = app.apply_spectral();
            if let Err(why) = done {
                app.spectral.said = Some(why);
            }
        }
        if let Some(doc) = &app.spectral.doc {
            ui.add(egui::Label::new(&doc.was.name).truncate());
        }
    });
}

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    let head = egui::RichText::new(text(title)).strong().size(11.5);
    egui::CollapsingHeader::new(head).id_salt(("spectral", title)).default_open(true).show_unindented(ui, add);
    ui.add_space(4.0);
}

/// A slider under its name.
fn slider(ui: &mut Ui, name: &str, tip: &str, value: &mut f64, range: std::ops::RangeInclusive<f64>) -> bool {
    let name = ui.label(text(name));
    let id = name.id;
    if !tip.is_empty() {
        name.on_hover_text(text(tip));
    }
    ui.spacing_mut().slider_width = 120.0;
    FineSlider::new(value, range).integer().show(ui).labelled_by(id).changed()
}

fn wide(ui: &mut Ui, label: &str, tip: &str) -> bool {
    let button = egui::Button::new(text(label)).min_size(vec2(ui.available_width(), 22.0));
    ui.add(button).on_hover_text(text(tip)).clicked()
}

fn column(app: &mut SoundApp, ui: &mut Ui) {
    let ready = app.spectral.doc.as_ref().is_some_and(|d| !d.selection.is_empty() && d.working.is_none());
    section(ui, "Selection", |ui| {
        if let Some(doc) = &mut app.spectral.doc {
            let mut n = f64::from(doc.selection.overtones);
            if slider(ui, "Overtones", "Selects the overtones of the sound with it", &mut n, 0.0..=24.0) {
                doc.selection.overtones = n.round() as u8;
            }
        }
        match app.spectral.tool {
            Tool::Brush => {
                slider(ui, "Brush Size", "", &mut app.spectral.brush, 3.0..=80.0);
            }
            Tool::Wand => {
                let tip = "How much softer than the place clicked a sound may be to be selected with it";
                slider(ui, "Wand Reach (dB)", tip, &mut app.spectral.reach, 3.0..=60.0);
            }
            _ => {}
        }
        ui.label(egui::RichText::new(text("Shift adds to the selection")).small());
    });
    section(ui, "Edit the Selection", |ui| {
        ui.add_enabled_ui(ready, |ui| edits(app, ui));
    });
    section(ui, "Layers", |ui| {
        ui.add_enabled_ui(ready, |ui| {
            if wide(ui, "Move to a Layer", "Takes the selection out of the clip; the layer becomes a track of its own") {
                app.edit_spectral(Edit::Layer);
            }
        });
        layers(app, ui);
    });
    section(ui, "Display", |ui| display(app, ui));
}

fn edits(app: &mut SoundApp, ui: &mut Ui) {
    if wide(ui, "Erase (Delete)", "Takes the selection out of the sound") {
        app.edit_spectral(Edit::Erase);
    }
    if wide(ui, "Repair", "Fills the selection with what is around it: a click, a cough, a whistle") {
        app.edit_spectral(Edit::Repair(app.spectral.fill));
    }
    let fill = |f: Fill| match f {
        Fill::Auto => text("Automatic"),
        Fill::Time => text("What is before and after"),
        Fill::Frequencies => text("The frequencies beside it"),
    };
    let name = ui.label(text("Repair With")).id;
    let list =
        egui::ComboBox::from_id_salt("spectral-fill").width(ui.available_width() - 8.0).selected_text(fill(app.spectral.fill)).show_ui(ui, |ui| {
            for f in [Fill::Auto, Fill::Time, Fill::Frequencies] {
                ui.selectable_value(&mut app.spectral.fill, f, fill(f));
            }
        });
    list.response.labelled_by(name);
    ui.add_space(4.0);
    slider(ui, "Gain (dB)", "", &mut app.spectral.gain, -40.0..=20.0);
    if wide(ui, "Change the Gain", "Makes the selection softer or louder") {
        app.edit_spectral(Edit::Gain(app.spectral.gain as f32));
    }
    ui.add_space(4.0);
    if wide(ui, "Keep Only the Selection", "Erases everything else") {
        app.edit_spectral(Edit::Keep);
    }
}

fn layers(app: &mut SoundApp, ui: &mut Ui) {
    let names: Vec<String> = app.spectral.doc.as_ref().map(|d| d.layers.iter().map(|l| l.name.clone()).collect()).unwrap_or_default();
    for (i, name) in names.iter().enumerate() {
        ui.horizontal(|ui| {
            if icon_button(ui, vec2(22.0, 20.0), "play", false, "Listen to the layer").clicked() {
                let done = app.listen_to_layer(i);
                app.tell_spectral(done);
            }
            ui.label(name);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let back = ui.button(text("Put Back")).on_hover_text(text("Puts the layer back in the clip"));
                if back.clicked()
                    && let Some(doc) = app.spectral.doc.as_mut().filter(|d| d.working.is_none())
                {
                    doc.merge(i);
                }
            });
        });
    }
}

fn display(app: &mut SoundApp, ui: &mut Ui) {
    let s = &mut app.spectral;
    slider(ui, "Darkest Level (dB)", "", &mut s.levels[0], -140.0..=-40.0);
    slider(ui, "Brightest Level (dB)", "", &mut s.levels[1], -39.0..=0.0);
    if let Some(loudest) = s.doc.as_ref().and_then(|d| d.picture.loudest())
        && wide(ui, "Fit to the Sound", "Sets the brightest level to the loudest sound in view")
    {
        s.levels = [f64::from(loudest - 80.0).clamp(-140.0, -40.0), f64::from(loudest).clamp(-39.0, 0.0)];
    }
    ui.add_space(4.0);
    ui.label(text("Sharpness"));
    for (detail, name) in [(Detail::Time, "Of Times"), (Detail::Balanced, "Balanced"), (Detail::Frequencies, "Of Frequencies")] {
        ui.radio_value(&mut s.detail, detail, text(name));
    }
}

/// Seconds as the session's timeline has them.
fn clock(seconds: f64) -> String {
    let whole = seconds.max(0.0);
    format!("{}:{:06.3}", (whole / 60.0) as u64, whole % 60.0)
}

fn state_line(app: &mut SoundApp, ui: &mut Ui) {
    let Some(doc) = &app.spectral.doc else { return };
    let begins = doc.was.start as f64 / f64::from(doc.rate);
    if doc.working.is_some() {
        ui.spinner();
        ui.label(text("Working..."));
    } else if doc.outdated {
        ui.colored_label(Tokens::current().accent, text("The clip was changed in the session meanwhile."));
        if ui.button(text("Load It Again")).clicked() {
            let done = app.load_spectral(app.spectral.doc.as_ref().map_or(soundcraft_model::ClipId(0), |d| d.clip));
            app.tell_spectral(done);
        }
        return;
    } else if let Some(said) = &app.spectral.said {
        ui.label(said);
    } else if let Some((from, to)) = doc.selection.extent() {
        ui.label(crate::localized_format!("Selected: {from} to {to}", from = clock(begins + from), to = clock(begins + to)));
    } else {
        ui.label(text("Wheel: move · Ctrl+wheel: zoom in time · Alt+wheel: zoom in frequencies · right drag: move the picture"));
    }
    let picture: Option<Rect> = ui.ctx().data(|d| d.get_temp(egui::Id::unique("soundcraft-spectrum")));
    let over = picture.zip(ui.ctx().pointer_hover_pos()).filter(|(r, p)| r.contains(*p));
    if let Some((r, p)) = over {
        let spot = doc.view.spot(r, p);
        let level = doc.picture.level(spot.at, spot.hz).map_or(String::new(), |db| format!("  ·  {db:.0} dB"));
        let note = (12.0 * (spot.hz / 440.0).log2() + 69.0).round().clamp(0.0, 127.0) as u8;
        let line = format!("{}  ·  {:.0} Hz  ·  {}{level}", clock(begins + spot.at), spot.hz, soundcraft_midi::note_name(note));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(egui::RichText::new(line).font(mono(12.0))));
    }
}

fn spectrum(app: &mut SoundApp, ui: &mut Ui) {
    let all = ui.available_rect_before_wrap();
    let r = Rect::from_min_max(pos2(all.min.x + HZ_W, all.min.y + RULER_H), pos2(all.max.x - 4.0, all.max.y - BAR_H - 4.0));
    if r.width() < 40.0 || r.height() < 40.0 {
        return;
    }
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-spectrum"), r));
    let resp = ui.interact(r, ui.scope_id().with("spectrum"), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, text("Spectrum")));
    pointer::handle(app, ui, r, &resp);
    ruler(app, ui, Rect::from_min_max(pos2(r.min.x, all.min.y), pos2(r.max.x, r.min.y)));
    bar(app, ui, Rect::from_min_max(pos2(r.min.x, r.max.y + 4.0), pos2(r.max.x, r.max.y + BAR_H)));
    let heard = app.heard_spectral();
    let s = &mut app.spectral;
    let (tool, brush) = (s.tool, s.brush);
    let Some(doc) = &mut s.doc else { return };
    let (columns, rows) = ((r.width() as usize).clamp(64, 2400), (r.height() as usize).clamp(64, 1400));
    let key = (doc.view.view(columns, rows, s.detail.size(&doc.view, doc.rate)), doc.state);
    doc.picture.follow(ui.ctx(), key, &doc.sound, doc.rate, s.levels);
    let painter = ui.painter().with_clip_rect(r);
    doc.picture.draw(&painter, r, &doc.view);
    scale(ui, r, &doc.view);
    let selection = doc.shown_selection(tool, r, brush, resp.interact_pointer_pos());
    paint_selection(&painter, r, &doc.view, &selection);
    let line = |at: f64, c: Color32| {
        let x = doc.view.x(r, at);
        painter.vline(x, r.y_range(), Stroke::new(1.0, c));
    };
    line(doc.cursor, Color32::from_white_alpha(150));
    if let Some(at) = heard {
        line(at, Color32::from_rgb(80, 230, 120));
    }
    if tool == Tool::Brush
        && let Some(p) = resp.hover_pos()
    {
        painter.circle_stroke(p, brush as f32, Stroke::new(1.0, Color32::WHITE));
    }
}

/// What is selected, column by column: tinted, with its edges drawn.
fn paint_selection(painter: &egui::Painter, r: Rect, view: &super::view::Frame, selection: &Selection) {
    let Some((from, to)) = selection.extent() else { return };
    let (seconds, _) = view.per_point(r);
    let (left, right) = (view.x(r, from).max(r.min.x), view.x(r, to).min(r.max.x));
    let (tint, edge) = (Color32::from_rgba_unmultiplied(120, 220, 255, 60), Color32::from_rgb(190, 240, 255));
    let mut x = left;
    while x <= right.max(left) {
        let wide = COLUMN.min((right - x).max(1.0));
        let spans = selection.spans(view.at(r, x + wide / 2.0), seconds * f64::from(wide));
        for (low, high) in spans {
            let column = Rect::from_min_max(pos2(x, view.y(r, high)), pos2(x + wide, view.y(r, low))).intersect(r);
            if column.height() <= 0.0 {
                continue;
            }
            painter.rect_filled(column, 0.0, tint);
            for y in [column.min.y, column.max.y - 1.0] {
                painter.rect_filled(Rect::from_min_size(pos2(x, y), vec2(wide, 1.0)), 0.0, edge);
            }
        }
        x += COLUMN;
    }
}

/// The frequencies beside the picture.
fn scale(ui: &Ui, r: Rect, view: &super::view::Frame) {
    let t = Tokens::current();
    let mut free = f32::MAX;
    for decade in [10.0, 100.0, 1000.0, 10_000.0] {
        for n in [1.0, 2.0, 3.0, 5.0, 7.0] {
            let hz = decade * n;
            let y = view.y(r, hz);
            if !r.y_range().contains(y) {
                continue;
            }
            ui.painter().hline(r.min.x - 5.0..=r.min.x, y, Stroke::new(1.0, t.text_dim));
            if free - y >= 13.0 {
                let name = if hz >= 1000.0 { format!("{}k", hz / 1000.0) } else { format!("{hz}") };
                ui.painter().text(pos2(r.min.x - 7.0, y), Align2::RIGHT_CENTER, name, FontId::proportional(10.5), t.text_dim);
                free = y;
            }
        }
    }
}

/// The times over the picture; a click there sets where to listen from.
fn ruler(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let t = Tokens::current();
    let resp = ui.interact(r, ui.scope_id().with("spectral-ruler"), Sense::click_and_drag());
    let Some(doc) = &mut app.spectral.doc else { return };
    if let Some(p) = resp.interact_pointer_pos() {
        doc.cursor = doc.view.at(r, p.x).clamp(0.0, doc.seconds());
    }
    let begins = doc.was.start as f64 / f64::from(doc.rate);
    let long = doc.view.time.1 - doc.view.time.0;
    // At least 80 points apart.
    let least = long * 80.0 / f64::from(r.width().max(1.0));
    let power = 10.0_f64.powf(least.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0].into_iter().map(|n| n * power).find(|s| *s >= least).unwrap_or(least);
    let mut n = ((begins + doc.view.time.0) / step).ceil();
    while n * step <= begins + doc.view.time.1 {
        let x = doc.view.x(r, n * step - begins);
        ui.painter().vline(x, r.max.y - 5.0..=r.max.y, Stroke::new(1.0, t.text_dim));
        ui.painter().with_clip_rect(r).text(
            pos2(x + 3.0, r.center().y),
            Align2::LEFT_CENTER,
            clock(n * step),
            FontId::proportional(10.5),
            t.text_dim,
        );
        n += 1.0;
    }
}

/// The bar under the picture: which part of the clip is in view, and all of it with a double-click.
fn bar(app: &mut SoundApp, ui: &mut Ui, r: Rect) {
    let t = Tokens::current();
    let resp = ui.interact(r, ui.scope_id().with("spectral-bar"), Sense::click_and_drag());
    let resp = resp.on_hover_text(text("Drag to move in time; double-click to see the whole clip"));
    let Some(doc) = &mut app.spectral.doc else { return };
    let all = doc.seconds();
    let long = doc.view.time.1 - doc.view.time.0;
    if resp.double_clicked() {
        doc.view.show_all();
    } else if resp.dragged() {
        let by = f64::from(resp.drag_delta().x / r.width().max(1.0)) * all;
        doc.view.pan(by, 0.0);
    }
    ui.painter().rect_filled(r, 3.0, t.panel_bg2);
    let x = |at: f64| r.min.x + (at / all) as f32 * r.width();
    let from = x(doc.view.time.0);
    let thumb = Rect::from_min_max(pos2(from, r.min.y), pos2(x(doc.view.time.0 + long).max(from + 8.0), r.max.y));
    ui.painter().rect_filled(thumb.shrink2(vec2(0.0, 2.0)), 3.0, if resp.hovered() { t.accent } else { t.text_dim });
}
