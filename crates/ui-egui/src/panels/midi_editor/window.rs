//! The MIDI Editor in a window of its own: playback and the clip's name on top, the settings at the left, the selected
//! notes' values over the bars, and the editor itself with its controller lanes. It takes the docked editor's place while
//! it is open, so there is one selection, one zoom and one clip.

use super::{info_line, lanes, say_error, target_clip};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, mono};
use egui::Ui;
use serde_json::{Value, json};
use soundcraft_model::ClipId;

/// The settings column's own values.
#[derive(Debug, Clone)]
pub struct Settings {
    strength: u8,
    swing: u8,
    velocity: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self { strength: 100, swing: 0, velocity: 100 }
    }
}

const SIDE_W: f32 = 196.0;

pub(crate) fn viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("soundcraft.midi_editor")
}

/// Whether the pass under way is this window's.
pub(crate) fn pass_is_own(app: &SoundApp) -> bool {
    app.docking_context.as_ref().is_some_and(|ctx| ctx.viewport_id() == viewport())
}

/// Whether the window is open and a key pressed now is its own. Where windows are shown inside the main one, that is so
/// whenever it is open.
pub(crate) fn has_keys(app: &SoundApp) -> bool {
    app.ui.midi_window && (pass_is_own(app) || app.docking_context.as_ref().is_some_and(egui::Context::embed_viewports))
}

/// Opens the window, on the clip selected, in the docked editor's place.
pub(crate) fn open(app: &mut SoundApp) {
    if app.ui.midi_window {
        // Already there, maybe behind the main window.
        app.midi.come_forward = true;
        return;
    }
    app.ui.midi_window = true;
    app.midi.zoom.roomy();
    app.midi.centred = None;
    app.ui.show_midi_editor = false;
}

fn closed(app: &mut SoundApp) {
    app.ui.midi_window = false;
    if let Some(ctx) = &app.docking_context {
        ctx.data_mut(|d| {
            d.remove::<egui::Rect>(egui::Id::unique("soundcraft-midi-body"));
            d.remove::<egui::Rect>(egui::Id::unique("soundcraft-midi-roll"));
        });
    }
}

/// `window.midi_editor_window`: `{value?: bool}` opens or closes it (toggles when omitted).
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(!app.ui.midi_window);
    if on {
        open(app)
    } else {
        closed(app)
    }
    Ok(json!({"value": app.ui.midi_window}))
}

pub(crate) fn show_separate(app: &mut SoundApp, ctx: &egui::Context) {
    if !app.ui.midi_window {
        return;
    }
    // The docked editor was asked for since: it has the clip now.
    if app.ui.show_midi_editor {
        closed(app);
        return;
    }
    let title = format!("{}  —  {}", app.engine.session().name, text("MIDI Editor"));
    let builder = egui::ViewportBuilder::default().with_title(title).with_inner_size([1280.0, 780.0]).with_min_inner_size([720.0, 420.0]);
    let held = app.ui.show_search || crate::framework::modal_open(ctx);
    ctx.show_viewport_immediate(viewport(), builder, |ui, class| {
        ui.set_style(ui.ctx().global_style());
        let native = class != egui::ViewportClass::EmbeddedWindow;
        let dialog = crate::mix_window::dialog_in_main(app);
        if native {
            crate::shortcuts::clipboard_keys(ui.ctx(), &[]);
            app.pointer_down |= ui.ctx().input(|i| i.pointer.any_down());
            app.end_step_at_new_gesture(ui.ctx());
            if !held {
                crate::shortcuts::handle(app, ui.ctx());
            }
        }
        if std::mem::take(&mut app.midi.come_forward) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        contents(app, ui);
        if native {
            app.text_focused_in_other_window |= ui.ctx().input(|i| i.focused) && ui.ctx().text_edit_focused();
            // A dialog asked for here opens in the main window.
            if !dialog && crate::mix_window::dialog_in_main(app) {
                ui.ctx().send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
            }
        }
        if ui.ctx().input(|i| i.viewport().close_requested()) {
            closed(app);
        }
    });
}

fn contents(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let cid = target_clip(app);
    let bar = egui::Frame::NONE.fill(t.toolbar_bg).inner_margin(egui::Margin::symmetric(8, 4));
    egui::Panel::top("midi_window_transport").exact_size(34.0).frame(bar).show(ui, |ui| {
        ui.horizontal_centered(|ui| transport(app, ui, cid));
    });
    let side = egui::Frame::NONE.fill(t.panel_bg2).inner_margin(egui::Margin::same(8));
    if let Some(cid) = cid {
        egui::Panel::left("midi_window_settings").exact_size(SIDE_W).resizable(false).frame(side).show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| settings(app, ui, cid));
        });
        egui::Panel::top("midi_window_info").exact_size(28.0).frame(bar.inner_margin(egui::Margin::symmetric(8, 3))).show(ui, |ui| {
            egui::ScrollArea::horizontal().show(ui, |ui| ui.horizontal_centered(|ui| info_line::show(app, ui, cid)));
        });
    }
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.panel_bg)).show(ui, |ui| {
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-body"), ui.max_rect()));
        super::show(app, ui);
    });
}

fn transport(app: &mut SoundApp, ui: &mut Ui, cid: Option<ClipId>) {
    use crate::widgets::icon_button;
    let size = egui::vec2(30.0, 24.0);
    let run = |app: &mut SoundApp, id: &str, p: Value| {
        let done = app.run(id, p);
        say_error(app, done);
    };
    if icon_button(ui, size, "rtz", false, "Return to Zero").clicked() {
        run(app, "transport.rtz", json!({}));
    }
    if icon_button(ui, size, "stop", false, "Stop").clicked() {
        run(app, "transport.stop", json!({}));
    }
    let playing = app.is_playing();
    if icon_button(ui, size, "play", playing, "Play").clicked() {
        run(app, "transport.toggle", json!({}));
    }
    let looping = app.engine.session().edit.loop_playback;
    if icon_button(ui, size, "loop", looping, "Loop Playback").clicked() {
        run(app, "options.loop_playback", json!({"value": !looping}));
    }
    ui.add_space(6.0);
    let s = app.engine.session_arc();
    let at = info_line::place_text(&s.tempo, s.tempo.samples_to_ticks(app.position(), s.sample_rate));
    ui.label(egui::RichText::new(at).font(mono(15.0)));
    ui.add_space(10.0);
    let Some((track, clip)) = cid.and_then(|id| s.find_clip(id)) else { return };
    if ui.button(text("Loop the Clip")).on_hover_text(text("Selects the whole clip and plays it over and over")).clicked() {
        run(app, "edit.select", json!({"tracks": [track.0], "start": clip.start, "end": clip.end(), "exact": true}));
        run(app, "options.loop_playback", json!({"value": true}));
        if !playing {
            run(app, "transport.play", json!({}));
        }
    }
    let name = s.track(track).map_or("", |t| t.name.as_str());
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if ui.button(text("Dock Below the Tracks")).on_hover_text(text("Shows the MIDI Editor in the main window")).clicked() {
            app.ui.show_midi_editor = true;
        }
        ui.add(egui::Label::new(format!("{name}  ·  {}", clip.name)).truncate());
    });
}

/// The notes an action of the column is for: the selected ones, or all of them.
fn targets(app: &SoundApp, cid: ClipId) -> Vec<usize> {
    if app.midi.selected.is_empty() {
        (0..super::clip_notes(app.engine.session(), cid).map_or(0, <[_]>::len)).collect()
    } else {
        app.midi.selected.clone()
    }
}

/// Runs a command on those notes; the selection follows them.
fn on_notes(app: &mut SoundApp, cid: ClipId, id: &str, mut p: Value) {
    let on = targets(app, cid);
    if on.is_empty() {
        return;
    }
    let some = !app.midi.selected.is_empty();
    p["clip"] = json!(cid.0);
    p["indices"] = json!(on);
    let done = app.run_note_edit(id, p);
    if let Ok(reply) = &done {
        match serde_json::from_value::<Vec<usize>>(reply["indices"].clone()) {
            Ok(now) if some => app.midi.selected = now,
            Ok(_) => {}
            Err(_) => app.midi.follow_moves(reply),
        }
    }
    say_error(app, done);
}

fn heading(ui: &mut Ui, title: &str) {
    ui.add_space(8.0);
    ui.label(egui::RichText::new(title).strong().small());
}

fn slider(ui: &mut Ui, label: &str, value: &mut u8, range: std::ops::RangeInclusive<u8>, suffix: &str) {
    ui.horizontal(|ui| {
        let name = ui.label(label).id;
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add(egui::DragValue::new(value).range(range).suffix(suffix)).labelled_by(name);
        });
    });
}

fn settings(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    let selected = app.midi.selected.len();
    ui.label(match selected {
        0 => text("Applies to all the notes").to_string(),
        n => crate::localized_format!("Applies to the {count} selected notes", count = n),
    });
    heading(ui, text("GRID"));
    super::grid_menu(app, ui);
    heading(ui, text("QUANTIZE"));
    slider(ui, text("Strength"), &mut app.midi.settings.strength, 0..=100, " %");
    slider(ui, text("Swing"), &mut app.midi.settings.swing, 0..=100, " %");
    if ui.button(egui::RichText::new(text("Quantize")).strong()).clicked() {
        let grid = super::grid_ticks_of(app);
        let p = json!({"clips": [cid.0], "indices": targets(app, cid), "grid": grid, "strength": app.midi.settings.strength, "swing": app.midi.settings.swing});
        let done = app.run("event.quantize", p);
        say_error(app, done);
    }
    heading(ui, text("TRANSPOSE"));
    ui.horizontal_wrapped(|ui| {
        for (label, semitones, name) in [
            ("−12", -12, "Transpose down an octave"),
            ("−1", -1, "Transpose down a semitone"),
            ("+1", 1, "Transpose up a semitone"),
            ("+12", 12, "Transpose up an octave"),
        ] {
            let resp = ui.button(label).on_hover_text(text(name));
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text(name)));
            if resp.clicked() {
                on_notes(app, cid, "midi.notes_move", json!({"semitones": semitones}));
            }
        }
    });
    heading(ui, text("NOTE LENGTH"));
    let grid = super::grid_ticks_of(app);
    ui.horizontal_wrapped(|ui| {
        if ui.button(text("Set to Grid")).clicked() {
            on_notes(app, cid, "midi.notes_set", json!({"length_ticks": grid}));
        }
        if ui.button("−").on_hover_text(text("Shorter by one grid step")).clicked() {
            on_notes(app, cid, "midi.notes_set", json!({"length_add": -grid}));
        }
        if ui.button("+").on_hover_text(text("Longer by one grid step")).clicked() {
            on_notes(app, cid, "midi.notes_set", json!({"length_add": grid}));
        }
        // On the whole clip: each note goes on to the next one there is.
        if ui.button(text("Legato")).on_hover_text(text("Extends every note of the clip to the next one")).clicked() {
            let done = app.run("event.change_duration", json!({"clips": [cid.0], "legato": 0}));
            say_error(app, done);
        }
    });
    heading(ui, text("VELOCITY"));
    slider(ui, text("Value"), &mut app.midi.settings.velocity, 1..=127, "");
    ui.horizontal_wrapped(|ui| {
        if ui.button(text("Set")).clicked() {
            on_notes(app, cid, "midi.notes_velocity", json!({"set": app.midi.settings.velocity}));
        }
        for (label, add) in [("−10", -10), ("+10", 10)] {
            if ui.button(label).clicked() {
                on_notes(app, cid, "midi.notes_velocity", json!({"add": add}));
            }
        }
    });
    heading(ui, text("CLEAN UP"));
    if ui.button(text("Remove Duplicate Notes")).clicked() {
        let done = app.run("event.remove_duplicate_notes", json!({"clips": [cid.0]}));
        say_error(app, done);
    }
    if ui.button(text("Fix Overlaps")).clicked() {
        on_notes(app, cid, "midi.notes_fix_overlaps", json!({}));
    }
    heading(ui, text("CONTROLLERS"));
    lanes::add_menu(app, ui, text("Show Lanes…"));
    lanes::shapes(app, ui);
    heading(ui, text("DISPLAY"));
    let mut names = soundcraft_engine::cmd::midi_editor_note_names(app.engine.session());
    if ui.checkbox(&mut names, text("Show Note Names")).changed() {
        let _ = app.run("midi.editor_note_names", json!({"value": names}));
    }
}
