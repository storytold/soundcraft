//! The Audio Editor's window: playback and tools on top, what can be done with the sound at the left, the waveform with its
//! bars, times, fades and gain line.

use super::{Tool, pointer};
use crate::SoundApp;
use crate::edit_window::{fade_curve_points, gain_y, visible_grid};
use crate::localization::text;
use crate::theme::{Tokens, mono};
use crate::widgets::{FineSlider, icon_button};
use egui::{Align2, Color32, FontId, Key, Modifiers, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_dsp::warp::Method;
use soundcraft_model::{Clip, ClipContent, FadeShape, Session, TrackId};
use soundcraft_time::{Range, Samples};

const SIDE_W: f32 = 236.0;
const RULER_H: f32 = 34.0;
const BAR_H: f32 = 16.0;
const WAVE: Color32 = Color32::from_rgb(120, 176, 255);

pub(crate) fn viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("soundcraft.audio_editor")
}

/// Whether the keys are this window's in every pass: where windows are shown inside the main one.
pub(crate) fn has_keys(app: &SoundApp) -> bool {
    app.audio_editor.open && app.docking_context.as_ref().is_some_and(egui::Context::embed_viewports)
}

pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    // Also when the window was closed meanwhile.
    app.follow_making(ctx);
    if !app.audio_editor.open {
        return;
    }
    let Some((track, clip)) = app.edited_clip() else {
        app.audio_editor.open = false;
        return;
    };
    let title = format!("{}  —  {}", clip.name, text("Audio Editor"));
    let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([1280.0, 820.0]).with_min_inner_size([760.0, 420.0]);
    ctx.show_viewport_immediate(viewport(), builder, |ui, class| {
        ui.set_style(ui.ctx().global_style());
        let native = class != egui::ViewportClass::EmbeddedWindow;
        if std::mem::take(&mut app.audio_editor.come_forward) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        if !ui.ctx().text_edit_focused() {
            keys(app, ui, native);
        }
        if native {
            app.pointer_down |= ui.ctx().input(|i| i.pointer.any_down());
        }
        contents(app, ui, track, &clip);
        if native {
            app.text_focused_in_other_window |= ui.ctx().input(|i| i.focused) && ui.ctx().text_edit_focused();
        }
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            app.audio_editor.open = false;
        }
    });
}

/// The window's own keys; the others do what they do in the main window.
fn keys(app: &mut SoundApp, ui: &Ui, native: bool) {
    let take = |m: Modifiers, key: Key| ui.input_mut(|i| i.consume_key(m, key));
    let (none, command, shift) = (Modifiers::NONE, Modifiers::COMMAND, Modifiers::SHIFT);
    // The system reports these three as events of their own.
    let event = |is: fn(&egui::Event) -> bool| {
        ui.input_mut(|i| {
            let before = i.events.len();
            i.events.retain(|e| !is(e));
            i.events.len() != before
        })
    };
    if event(|e| matches!(e, egui::Event::Copy)) || take(command, Key::C) {
        app.copy_sound();
    }
    if event(|e| matches!(e, egui::Event::Cut)) || take(command, Key::X) {
        app.cut_sound(true);
    }
    let over = take(command | shift, Key::V);
    if over || event(|e| matches!(e, egui::Event::Paste(_))) || take(command, Key::V) {
        app.paste_sound(over);
    }
    if take(none, Key::Delete) || take(none, Key::Backspace) {
        app.cut_sound(false);
    }
    let redo = take(command | shift, Key::Z) || take(command, Key::Y);
    if redo || take(command, Key::Z) {
        let done = app.run(if redo { "edit.redo" } else { "edit.undo" }, json!({}));
        app.tell_audio(done);
    }
    if take(none, Key::Space) {
        let _ = app.run("transport.toggle", json!({}));
    }
    if take(command, Key::A)
        && let Some((track, clip)) = app.edited_clip()
    {
        app.select_sound(track, clip.start, clip.end());
    }
    let back = take(shift, Key::Tab);
    if back || take(none, Key::Tab) {
        app.step_attack(back);
    }
    for (tool, key) in [(Tool::Select, Key::Num1), (Tool::Volume, Key::Num2), (Tool::Warp, Key::Num3)] {
        if take(none, key) {
            app.audio_editor.tool = tool;
        }
    }
    if take(none, Key::J) {
        app.audio_editor.to_grid = !app.audio_editor.to_grid;
    }
    if take(none, Key::Q) {
        app.stretch_to_grid();
    }
    let closer = take(none, Key::Plus) || take(none, Key::Equals);
    if closer || take(none, Key::Minus) {
        zoom(app, if closer { 0.5 } else { 2.0 });
    }
    if native {
        crate::shortcuts::handle(app, ui.ctx());
    }
}

/// Zooms around the selection's start when it is in view, else around the middle.
fn zoom(app: &mut SoundApp, by: f64) {
    let Some((track, clip)) = app.edited_clip() else { return };
    let (from, to) = app.audio_editor.view.shown(&clip);
    let at = app.selected_sound(track, &clip).map(|s| s.0).filter(|at| (from..to).contains(at)).unwrap_or((from + to) / 2);
    let x = (at - from) as f64 / app.audio_editor.view.samples_per_point(&clip);
    app.audio_editor.view.zoom(&clip, by, x as f32);
}

fn contents(app: &mut SoundApp, ui: &mut Ui, track: TrackId, clip: &Clip) {
    let t = Tokens::current();
    let bar = egui::Frame::NONE.fill(t.toolbar_bg).inner_margin(egui::Margin::symmetric(8, 4));
    egui::Panel::top("audio_editor_tools").exact_size(34.0).frame(bar).show(ui, |ui| {
        ui.horizontal_centered(|ui| toolbar(app, ui, track, clip));
    });
    egui::Panel::bottom("audio_editor_state").exact_size(24.0).frame(bar.inner_margin(egui::Margin::symmetric(8, 3))).show(ui, |ui| {
        ui.horizontal_centered(|ui| state_line(app, ui, track, clip));
    });
    let side = egui::Frame::NONE.fill(t.panel_bg2).inner_margin(egui::Margin::same(8));
    egui::Panel::left("audio_editor_side").exact_size(SIDE_W).resizable(false).frame(side).show(ui, |ui| {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| column(app, ui));
    });
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.panel_bg)).show(ui, |ui| {
        // As the column's buttons left it.
        if let Some((track, clip)) = app.edited_clip() {
            wave(app, ui, track, &clip);
        }
    });
}

fn toolbar(app: &mut SoundApp, ui: &mut Ui, track: TrackId, clip: &Clip) {
    let size = vec2(30.0, 24.0);
    let run = |app: &mut SoundApp, id: &str, p: serde_json::Value| {
        let done = app.run(id, p);
        app.tell_audio(done);
    };
    let playing = app.is_playing();
    if icon_button(ui, size, if playing { "stop" } else { "play" }, playing, "Play or stop (Space)").clicked() {
        run(app, "transport.toggle", json!({}));
    }
    let looping = app.engine.session().edit.loop_playback;
    if icon_button(ui, size, "loop", looping, "Loop Playback").clicked() {
        run(app, "options.loop_playback", json!({"value": !looping}));
    }
    let solo = app.engine.session().track(track).is_some_and(|t| t.mixer.solo);
    if ui.selectable_label(solo, text("Track Alone")).on_hover_text(text("Solos the clip's track")).clicked() {
        run(app, "mix.solo", json!({"track": track.0, "value": !solo}));
    }
    ui.separator();
    for (tool, icon, tip) in [
        (Tool::Select, "selector", "Select: drag over the sound; Shift changes the selection (1)"),
        (Tool::Volume, "volume_line", "Volume: click to add a point, drag to move it, Alt+click removes it (2)"),
        (Tool::Warp, "warp", "Warp: drag an attack or any place elsewhere in time; Alt+click lets it go (3)"),
    ] {
        if icon_button(ui, size, icon, app.audio_editor.tool == tool, tip).clicked() {
            app.audio_editor.tool = tool;
        }
    }
    ui.separator();
    let magnet = "Magnet: selections, fades and attacks dragged near a grid line go to it (J)";
    if icon_button(ui, size, "magnet", app.audio_editor.to_grid, magnet).clicked() {
        app.audio_editor.to_grid = !app.audio_editor.to_grid;
    }
    crate::panels::midi_editor::grid_menu(app, ui, "The session's grid is not a note value");
    if ui.button(text("Quantize")).on_hover_text(text("Puts the attacks on the grid as the Quantize section says (Q)")).clicked() {
        app.stretch_to_grid();
    }
    ui.toggle_value(&mut app.audio_editor.to_zero, text("Zero"))
        .on_hover_text(text("Selections go to where the sound crosses zero, so cuts don't click"));
    ui.separator();
    for (label, by, tip) in [("−", 2.0, "Zoom out (−)"), ("+", 0.5, "Zoom in (+)")] {
        if ui.button(label).on_hover_text(text(tip)).clicked() {
            zoom(app, by);
        }
    }
    if ui.button(text("Selection")).on_hover_text(text("Shows the selection as large as it fits")).clicked()
        && let Some((a, b)) = app.selected_sound(track, clip).filter(|(a, b)| a < b)
    {
        let edge = (b - a) as f64 * 0.03;
        app.audio_editor.view.show(a as f64 - edge, b as f64 + edge);
    }
    if ui.button(text("Whole Clip")).clicked() {
        app.audio_editor.view.show_all();
        app.audio_editor.view.set_height(1.0);
    }
    ui.separator();
    for (id, label) in [("edit.undo", "Undo"), ("edit.redo", "Redo")] {
        if ui.button(text(label)).clicked() {
            run(app, id, json!({}));
        }
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        ui.add(egui::Label::new(&clip.name).truncate());
    });
}

fn section(ui: &mut Ui, title: &str, add: impl FnOnce(&mut Ui)) {
    let head = egui::RichText::new(text(title)).strong().size(11.5);
    egui::CollapsingHeader::new(head).id_salt(("audio-editor", title)).default_open(true).show_unindented(ui, add);
    ui.add_space(4.0);
}

fn slider(ui: &mut Ui, name: &str, value: &mut f64, range: std::ops::RangeInclusive<f64>, whole: bool) {
    let id = ui.label(text(name)).id;
    ui.spacing_mut().slider_width = 120.0;
    let slider = FineSlider::new(value, range);
    if whole { slider.integer() } else { slider }.show(ui).labelled_by(id);
}

/// Two buttons beside each other, each with what it does; which one was pressed.
fn pair(ui: &mut Ui, both: [(&str, &str); 2]) -> Option<usize> {
    let wide = (ui.available_width() - ui.spacing().item_spacing.x) / 2.0;
    let mut pressed = None;
    ui.horizontal(|ui| {
        for (i, (label, tip)) in both.into_iter().enumerate() {
            let button = egui::Button::new(egui::RichText::new(text(label)).size(12.0)).min_size(vec2(wide, 22.0));
            if ui.add(button).on_hover_text(text(tip)).clicked() {
                pressed = Some(i);
            }
        }
    });
    pressed
}

fn wide(ui: &mut Ui, label: &str, tip: &str) -> bool {
    let button = egui::Button::new(text(label)).min_size(vec2(ui.available_width(), 22.0));
    ui.add(button).on_hover_text(text(tip)).clicked()
}

fn process(app: &mut SoundApp, what: &str) {
    app.edit_sound("clip.audio_process", true, json!({"process": what}));
}

fn column(app: &mut SoundApp, ui: &mut Ui) {
    // What the Warp tool is used with comes first then.
    let warping = app.audio_editor.tool == Tool::Warp;
    if warping {
        section(ui, "Quantize", |ui| timing(app, ui));
    }
    section(ui, "Edit the Sound", |ui| {
        match pair(ui, [("Cut", "Takes the selection out; what follows moves up (Ctrl+X)"), ("Copy", "Copies the selection (Ctrl+C)")]) {
            Some(0) => app.cut_sound(true),
            Some(_) => app.copy_sound(),
            None => {}
        }
        let paste = "Puts the copied sound at the cursor, or in place of the selection (Ctrl+V)";
        if let Some(i) = pair(ui, [("Paste", paste), ("Paste Over", "Adds the copied sound to what is there (Ctrl+Shift+V)")]) {
            app.paste_sound(i == 1);
        }
        match pair(ui, [("Delete", "Takes the selection out without copying it (Delete)"), ("Silence", "Silences the selection; nothing moves")]) {
            Some(0) => app.cut_sound(false),
            Some(_) => drop(app.edit_sound("clip.audio_process", false, json!({"process": "silence"}))),
            None => {}
        }
        slider(ui, "Silence to Insert (s)", &mut app.audio_editor.silence, 0.01..=10.0, false);
        if wide(ui, "Insert Silence", "Makes room at the cursor") {
            let length = app.engine.session().sample_rate.samples(app.audio_editor.silence);
            app.put_sound("clip.audio_insert_silence", json!({"length": length}));
        }
    });
    if !warping {
        section(ui, "Quantize", |ui| timing(app, ui));
    }
    section(ui, "Level", |ui| levels(app, ui));
    section(ui, "Fades", |ui| fades(app, ui));
}

fn levels(app: &mut SoundApp, ui: &mut Ui) {
    slider(ui, "Gain (dB)", &mut app.audio_editor.gain, -40.0..=24.0, true);
    if wide(ui, "Change the Gain", "Makes the selection, or all of the clip, softer or louder") {
        let db = app.audio_editor.gain;
        app.edit_sound("clip.audio_process", true, json!({"process": "gain", "db": db}));
    }
    match pair(ui, [("Normalize", "Raises the sound until its peak is just below 0 dB"), ("Reverse", "Plays the sound backwards")]) {
        Some(0) => process(app, "normalize"),
        Some(_) => process(app, "reverse"),
        None => {}
    }
    match pair(ui, [("Polarity", "Turns the polarity over"), ("Remove DC", "Centers a waveform that is above or below its middle line")]) {
        Some(0) => process(app, "invert"),
        Some(_) => process(app, "remove_dc"),
        None => {}
    }
}

fn fades(app: &mut SoundApp, ui: &mut Ui) {
    let id = ui.label(text("Fade Shape")).id;
    let list =
        egui::ComboBox::from_id_salt("audio-editor-shape").width(ui.available_width() - 8.0).selected_text(text(app.audio_editor.shape.label()));
    let list = list.show_ui(ui, |ui| {
        for shape in FadeShape::ALL {
            ui.selectable_value(&mut app.audio_editor.shape, shape, text(shape.label()));
        }
    });
    list.response.labelled_by(id);
    if let Some(i) = pair(ui, [("Fade In", "From the clip's start to the cursor"), ("Fade Out", "From the cursor to the clip's end")]) {
        app.fade_clip(i == 0);
    }
    ui.label(egui::RichText::new(text("Or drag the handles at the top of the waveform")).small());
}

fn timing(app: &mut SoundApp, ui: &mut Ui) {
    crate::widgets::checkbox(ui, &mut app.audio_editor.show_attacks, text("Show the attacks"));
    slider(ui, "Sensitivity (%)", &mut app.audio_editor.sensitivity, 0.0..=100.0, true);
    slider(ui, "Strength (%)", &mut app.audio_editor.strength, 0.0..=100.0, true);
    slider(ui, "Swing (%)", &mut app.audio_editor.swing, 0.0..=100.0, true);
    methods(app, ui);
    if wide(ui, "Quantize by Stretching", "Puts the attacks on the grid and stretches the sound between them; the clip stays whole") {
        app.stretch_to_grid();
    }
    let warped = app.audio_editor.is_warped();
    if ui.add_enabled_ui(warped, |ui| wide(ui, "Remove Warp", "Gives the clip its recorded timing back")).inner {
        app.remove_warp();
    }
    if wide(ui, "Quantize by Dividing", "Divides the clip at its attacks, puts each on the grid and crossfades the parts") {
        app.align_sound();
    }
    ui.label(egui::RichText::new(text("Tab goes to the next attack")).small());
    if wide(ui, "Detect Tempo...", "Finds the tempo of the clip and puts the session on it") {
        let clip = app.audio_editor.clip;
        let done = app.open_song_tempo(clip).map(|()| serde_json::Value::Null);
        app.tell_audio(done);
        ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
    }
}

/// How the sound is stretched, by what it is.
fn methods(app: &mut SoundApp, ui: &mut Ui) {
    let name = |m: Method| match m {
        Method::Rhythmic => text("Rhythmic: drums"),
        Method::Monophonic => text("Monophonic: one voice"),
        Method::Polyphonic => text("Polyphonic: chords, songs"),
    };
    let id = ui.label(text("Stretching Method")).id;
    let mut method = app.audio_editor.method();
    let list = egui::ComboBox::from_id_salt("audio-editor-method").width(ui.available_width() - 8.0).selected_text(name(method));
    let mut chosen = false;
    let list = list.show_ui(ui, |ui| {
        for m in Method::ALL {
            chosen |= ui.selectable_value(&mut method, m, name(m)).clicked();
        }
    });
    list.response.labelled_by(id);
    if chosen && let Some(clip) = app.audio_editor.clip {
        app.set_method(clip, method);
    }
}

/// What the right-click menu has for the selection.
pub(super) fn sound_menu(app: &mut SoundApp, ui: &mut Ui) {
    let actions: [(&str, fn(&mut SoundApp)); 9] = [
        ("Cut", |app| app.cut_sound(true)),
        ("Copy", SoundApp::copy_sound),
        ("Paste", |app| app.paste_sound(false)),
        ("Paste Over", |app| app.paste_sound(true)),
        ("Delete", |app| app.cut_sound(false)),
        ("Silence", |app| drop(app.edit_sound("clip.audio_process", false, json!({"process": "silence"})))),
        ("Normalize", |app| process(app, "normalize")),
        ("Reverse", |app| process(app, "reverse")),
        ("Spectral Editor...", |app| {
            let clip = app.audio_editor.clip;
            let done = app.open_spectral(clip).map(|()| serde_json::Value::Null);
            app.tell_audio(done);
        }),
    ];
    for (label, act) in actions {
        if ui.button(text(label)).clicked() {
            act(app);
            ui.close();
        }
    }
}

/// Minutes and seconds with this many decimals.
fn clock(s: &Session, at: Samples, decimals: usize) -> String {
    let seconds = at as f64 / s.sample_rate.as_f64();
    let sign = if seconds < 0.0 { "-" } else { "" };
    format!("{sign}{}:{:0width$.decimals$}", (seconds.abs() / 60.0) as u64, seconds.abs() % 60.0, width = decimals + 3)
}

fn state_line(app: &SoundApp, ui: &mut Ui, track: TrackId, clip: &Clip) {
    let s = app.engine.session();
    if app.audio_editor.making.is_some() {
        ui.spinner();
        ui.label(text("Stretching the sound..."));
    } else if let Some(said) = &app.audio_editor.said {
        ui.label(said);
    } else {
        ui.label(text("Wheel: move · Ctrl+wheel: zoom in time · Alt+wheel: waveform height · double-click: select all"));
    }
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let line = match app.selected_sound(track, clip) {
            Some((a, b)) if a < b => format!("{} – {}  ({:.3} s)", clock(s, a, 3), clock(s, b, 3), (b - a) as f64 / s.sample_rate.as_f64()),
            Some((a, _)) => clock(s, a, 3),
            None => String::new(),
        };
        ui.label(egui::RichText::new(line).font(mono(12.0)));
    });
}

/// As much of the session as drawing a waveform takes, zoomed as this window is.
fn canvas_session(s: &Session, app: &SoundApp, clip: &Clip) -> Session {
    let mut edit = s.edit.clone();
    edit.zoom.samples_per_px = app.audio_editor.view.samples_per_point(clip);
    edit.zoom.scroll = app.audio_editor.view.left().round() as Samples;
    edit.zoom.waveform_zoom = app.audio_editor.view.height();
    Session {
        sample_rate: s.sample_rate,
        tempo: s.tempo.clone(),
        frame_rate: s.frame_rate,
        timecode_start: s.timecode_start,
        edit,
        ..Session::default()
    }
}

fn wave(app: &mut SoundApp, ui: &mut Ui, track: TrackId, clip: &Clip) {
    let all = ui.available_rect_before_wrap();
    let r = Rect::from_min_max(pos2(all.min.x + 6.0, all.min.y + RULER_H), pos2(all.max.x - 6.0, all.max.y - BAR_H - 6.0));
    if r.width() < 40.0 || r.height() < 40.0 {
        return;
    }
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-audio-wave"), r));
    app.audio_editor.view.place(r.width(), clip);
    let resp = ui.interact(r, ui.scope_id().with("audio-wave"), Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, text("Waveform")));
    app.follow_warp(clip.id);
    pointer::handle(app, ui, r, &resp, track, clip);
    pointer::menu(app, &resp, r, clip);
    let head = app.is_playing().then(|| app.position());
    app.audio_editor.view.follow(head.map(|at| at as f64));
    let looking = app.follow_attacks(ui.ctx(), clip);
    bar(app, ui, Rect::from_min_max(pos2(r.min.x, r.max.y + 4.0), pos2(r.max.x, r.max.y + 4.0 + BAR_H - 4.0)), clip);
    let session = app.engine.session_arc();
    let canvas = canvas_session(&session, app, clip);
    ruler(app, ui, Rect::from_min_max(pos2(r.min.x, all.min.y), pos2(r.max.x, r.min.y)), &canvas, clip);
    // A clip changed by the menu or the pointer just now is drawn as it is from the next frame on.
    let shown = pointer::previewed(clip, app.audio_editor.drag);
    let painter = ui.painter().with_clip_rect(r);
    let t = Tokens::current();
    painter.rect_filled(r, 0.0, t.panel_bg2);
    let x = |at: Samples| app.audio_editor.view.x(clip, r, at);
    let body = Rect::from_min_max(pos2(x(shown.start), r.min.y), pos2(x(shown.end()), r.max.y));
    painter.rect_filled(body, 0.0, Color32::from_rgb(22, 27, 38));
    let (from, to) = app.audio_editor.view.shown(clip);
    for at in visible_grid(&canvas, Range::new(from, to), 2000) {
        painter.vline(x(at), r.y_range(), Stroke::new(1.0, Color32::from_white_alpha(16)));
    }
    if let Some((a, b)) = app.selected_sound(track, clip) {
        let area = Rect::from_min_max(pos2(x(a), r.min.y), pos2(x(b).max(x(a) + 1.0), r.max.y));
        painter.rect_filled(area, 0.0, Color32::from_rgba_unmultiplied(90, 140, 230, 90));
    }
    let channels = session.track(track).map_or(1, |t| t.channels());
    if let ClipContent::Audio { source, .. } = clip.content
        && let Some(audio) = session.pool.get(source)
    {
        let lanes = channels.min(crate::waveform::lanes(audio)).max(1);
        for lane in 0..lanes {
            let high = r.height() / lanes as f32;
            let middle = r.min.y + high * (lane as f32 + 0.5);
            painter.hline(r.x_range(), middle, Stroke::new(1.0, Color32::from_white_alpha(28)));
            if lane > 0 {
                painter.hline(r.x_range(), middle - high / 2.0, Stroke::new(1.0, Color32::from_black_alpha(160)));
            }
        }
        let onto = |painter: &egui::Painter, clip: &Clip, body: Rect| {
            crate::waveform::draw(crate::waveform::Canvas { painter, s: &canvas, tl: r }, clip, audio, channels, body, WAVE);
        };
        match app.audio_editor.moving() {
            Some(places) => {
                for (part, body) in stretched(app, &shown, r, places) {
                    onto(&painter.with_clip_rect(body.intersect(r)), &part, body);
                }
            }
            None => onto(&painter, &shown, body),
        }
    }
    if !super::is_online(app, clip) {
        painter.text(r.center(), Align2::CENTER_CENTER, text("media offline"), FontId::proportional(14.0), t.text);
    }
    overlay(app, &painter, r, &shown);
    if let Some(at) = head {
        painter.vline(x(at), r.y_range(), Stroke::new(1.0, Color32::from_rgb(80, 230, 120)));
        ui.ctx().request_repaint();
    } else if let Some((a, b)) = app.selected_sound(track, clip).filter(|(a, b)| a == b) {
        painter.vline(x(a.max(b)), r.y_range(), Stroke::new(1.0, Color32::WHITE));
    }
    if looking || app.audio_editor.making.is_some() {
        ui.ctx().request_repaint_after_secs(0.1);
    }
}

/// The clip in parts as it will play once what is at `from` is let go at `to`: each with where it goes.
fn stretched(app: &SoundApp, clip: &Clip, r: Rect, (from, to): (Samples, Samples)) -> Vec<(Clip, Rect)> {
    let mut held = app.audio_editor.warp.as_ref().map_or(Vec::new(), pointer::inner_points);
    held.extend(app.audio_editor.attacks_now());
    let before = held.iter().copied().filter(|at| *at < from).max().unwrap_or(0);
    let after = held.iter().copied().filter(|at| *at > from).min().unwrap_or(clip.length);
    let x = |at: Samples| app.audio_editor.view.x(clip, r, clip.start + at);
    let parts =
        [((0, before), (0, before)), ((before, from), (before, to)), ((from, after), (to, after)), ((after, clip.length), (after, clip.length))];
    let kept = parts.into_iter().filter(|(was, now)| was.1 > was.0 && now.1 > now.0);
    kept.map(|(was, now)| {
        let mut part = clip.clone();
        part.trim_end_to(clip.start + was.1);
        part.trim_start_to(clip.start + was.0);
        part.start = clip.start + now.0;
        part.length = now.1 - now.0;
        part.stretch = clip.stretch * (now.1 - now.0) as f64 / (was.1 - was.0) as f64;
        (part, Rect::from_min_max(pos2(x(now.0), r.min.y), pos2(x(now.1), r.max.y)))
    })
    .collect()
}

/// Attacks, fades and the gain line, over the waveform.
fn overlay(app: &SoundApp, painter: &egui::Painter, r: Rect, clip: &Clip) {
    let view = &app.audio_editor.view;
    let x = |at: Samples| view.x(clip, r, at);
    let t = Tokens::current();
    if app.audio_editor.show_attacks {
        for at in app.audio_editor.attacks_now().into_iter().map(|at| x(clip.start + at)).filter(|x| r.x_range().contains(*x)) {
            painter.vline(at, r.y_range(), Stroke::new(1.0, Color32::from_rgba_unmultiplied(255, 190, 70, 90)));
            let tip = vec![pos2(at - 4.0, r.max.y), pos2(at + 4.0, r.max.y), pos2(at, r.max.y - 7.0)];
            painter.add(Shape::convex_polygon(tip, Color32::from_rgb(255, 190, 70), Stroke::NONE));
        }
    }
    let warping = app.audio_editor.tool == Tool::Warp;
    let held = app.audio_editor.moving();
    let points = app.audio_editor.warp.as_ref().map_or(Vec::new(), pointer::inner_points);
    let color = Color32::from_rgb(214, 130, 255).gamma_multiply(if warping { 1.0 } else { 0.45 });
    let shown = points.into_iter().filter(|at| held.is_none_or(|h| h.0 != *at)).chain(held.map(|h| h.1));
    for at in shown.map(|at| x(clip.start + at)).filter(|x| r.x_range().contains(*x)) {
        painter.vline(at, r.y_range(), Stroke::new(1.5, color));
        let grip = vec![pos2(at - 6.0, r.max.y - 9.0), pos2(at, r.max.y - 15.0), pos2(at + 6.0, r.max.y - 9.0), pos2(at, r.max.y - 3.0)];
        painter.add(Shape::convex_polygon(grip, color, Stroke::NONE));
    }
    let line = Stroke::new(1.5, Color32::from_rgb(240, 240, 245));
    for (fade, fade_in, a, b) in
        [(clip.fade_in, true, clip.start, clip.start + clip.fade_in.len), (clip.fade_out, false, clip.end() - clip.fade_out.len, clip.end())]
    {
        if fade.len > 0 {
            painter.add(Shape::line(fade_curve_points(fade, fade_in, x(a), x(b), r, 1.0), line));
        }
    }
    for handle in pointer::fade_handles(app, clip, r) {
        painter.rect(Rect::from_center_size(handle, vec2(9.0, 9.0)), 1.0, t.accent, line, egui::StrokeKind::Middle);
    }
    let volume = app.audio_editor.tool == Tool::Volume;
    if volume || !clip.gain_env.is_empty() || clip.gain_db != 0.0 {
        let color = Color32::from_rgb(130, 235, 160).gamma_multiply(if volume { 1.0 } else { 0.5 });
        let y = |db: f32| gain_y(r, clip.gain_db + db);
        let inside = clip.gain_env.iter().filter(|(at, _)| (0..=clip.length).contains(at));
        let points: Vec<_> = inside.map(|(at, db)| pos2(x(clip.start + at), y(*db))).collect();
        let mut line = vec![pos2(x(clip.start), y(clip.env_db_at(0)))];
        line.extend(&points);
        line.push(pos2(x(clip.end()), y(clip.env_db_at(clip.length))));
        painter.add(Shape::line(line, Stroke::new(1.5, color)));
        for p in points.into_iter().filter(|_| volume) {
            painter.circle(p, 4.0, t.panel_bg, Stroke::new(1.5, color));
        }
    }
}

/// Bars on top, times under them; a click puts the cursor there.
fn ruler(app: &mut SoundApp, ui: &mut Ui, r: Rect, s: &Session, clip: &Clip) {
    let t = Tokens::current();
    let resp = ui.interact(r, ui.scope_id().with("audio-ruler"), Sense::click_and_drag());
    if let Some(p) = resp.interact_pointer_pos() {
        let at = app.audio_editor.view.at(clip, r, p.x).clamp(clip.start, clip.end());
        app.select_sound(app.audio_editor.track, at, at);
    }
    let view = &app.audio_editor.view;
    let (from, to) = view.shown(clip);
    let painter = ui.painter().with_clip_rect(r);
    let middle = r.center().y;
    let mark = |at: Samples, name: String, y: f32| {
        let x = view.x(clip, r, at);
        painter.vline(x, y - 7.0..=y + 7.0, Stroke::new(1.0, t.text_dim));
        painter.text(pos2(x + 3.0, y), Align2::LEFT_CENTER, name, FontId::proportional(10.5), t.text_dim);
    };
    let bar_at = |at: Samples| s.tempo.bar_beat_at_tick(s.tempo.samples_to_ticks(at.max(0), s.sample_rate)).bar;
    let start_of = |bar| s.tempo.tick_to_samples(s.tempo.bar_start_tick(bar), s.sample_rate);
    let (first, last) = (bar_at(from), bar_at(to.max(from)));
    let fit = (r.width() / 46.0).max(1.0) as i64;
    let step = [1, 2, 4, 8, 16, 32, 64, 128, 256].into_iter().find(|n| (last - first) / n <= fit).unwrap_or(512);
    let mut bar = first;
    while bar <= last {
        if (bar - 1) % step == 0 {
            mark(start_of(bar), bar.to_string(), middle - 9.0);
        }
        bar += 1;
    }
    let rate = s.sample_rate.as_f64();
    let least = (to - from) as f64 / rate * 80.0 / f64::from(r.width().max(1.0));
    let power = 10.0_f64.powf(least.max(1e-6).log10().floor());
    let every = [1.0, 2.0, 5.0, 10.0].into_iter().map(|n| n * power).find(|x| *x >= least).unwrap_or(least);
    let decimals = (-every.log10().floor()).clamp(3.0, 6.0) as usize;
    let mut n = (from.max(0) as f64 / rate / every).ceil();
    while n * every * rate <= to as f64 {
        let at = (n * every * rate).round() as Samples;
        mark(at, clock(s, at, decimals), middle + 9.0);
        n += 1.0;
    }
}

/// The bar under the waveform: which part of the clip is in view.
fn bar(app: &mut SoundApp, ui: &mut Ui, r: Rect, clip: &Clip) {
    let t = Tokens::current();
    let resp = ui.interact(r, ui.scope_id().with("audio-bar"), Sense::click_and_drag());
    let resp = resp.on_hover_text(text("Drag to move in time; double-click to see the whole clip"));
    let per_point = clip.length.max(1) as f64 / f64::from(r.width().max(1.0));
    if resp.double_clicked() {
        app.audio_editor.view.show_all();
    } else if resp.dragged() {
        let by = f64::from(resp.drag_delta().x) * per_point / app.audio_editor.view.samples_per_point(clip);
        app.audio_editor.view.pan(clip, by);
    }
    ui.painter().rect_filled(r, 3.0, t.panel_bg2);
    let (from, to) = app.audio_editor.view.shown(clip);
    let x = |at: Samples| (r.min.x + ((at - clip.start) as f64 / per_point) as f32).clamp(r.min.x, r.max.x);
    let thumb = Rect::from_min_max(pos2(x(from).min(r.max.x - 8.0), r.min.y), pos2(x(to).max(x(from) + 8.0).min(r.max.x), r.max.y));
    ui.painter().rect_filled(thumb.shrink2(vec2(0.0, 2.0)), 3.0, if resp.hovered() { t.accent } else { t.text_dim });
}
