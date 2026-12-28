//! The MIDI Editor in a window of its own: playback and the clip's name on top, the settings at the left, the selected
//! notes' values over the bars, and the editor itself with its controller lanes. It takes the docked editor's place while
//! it is open, so there is one selection, one zoom and one clip.

use super::{info_line, lanes, say_error, target_clip};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::{Tokens, mono};
use egui::Ui;
use serde_json::{Value, json};
use soundcraft_engine::cmd::MidiEditorView;
use soundcraft_model::ClipId;

/// The settings column's own values.
#[derive(Debug, Clone)]
pub struct Settings {
    strength: u8,
    swing: u8,
    velocity: u8,
    /// Humanizing: ticks, velocity and per cent of the length, each way.
    human: [u8; 3],
    /// The id of the groove, and per cent of its timing and accents.
    groove: &'static str,
    timing: u8,
    accents: u8,
    pub(super) chord: super::chords::ChordSettings,
}

impl Default for Settings {
    fn default() -> Self {
        Self { strength: 100, swing: 0, velocity: 100, human: [12, 10, 5], groove: "swing16", timing: 100, accents: 50, chord: Default::default() }
    }
}

const SIDE_W: f32 = 204.0;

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

/// `clicked` was double-clicked: opens the window on it and on the clips that were selected with it.
pub(crate) fn open_clip(app: &mut SoundApp, clicked: ClipId) {
    super::others::open_with(app, clicked);
    open(app);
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

/// Whether the window shows several clips.
pub(crate) fn several(app: &SoundApp) -> bool {
    app.ui.midi_window && app.midi.others.any_shown()
}

/// Chooses all the notes of the clips shown with the edited one.
pub(crate) fn select_all_others(app: &mut SoundApp) {
    super::others::select_all(app);
}

fn closed(app: &mut SoundApp) {
    app.ui.midi_window = false;
    app.midi.body = None;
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
    super::others::remember(app);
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
        // The main window forgets where the docked editor was in every pass; the keys below go by where this one is.
        if let Some(body) = app.midi.body {
            ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-body"), body));
        }
        let dialog = crate::mix_window::dialog_in_main(app);
        if native {
            crate::shortcuts::clipboard_keys(ui.ctx(), &[]);
            app.pointer_down |= ui.ctx().input(|i| i.pointer.any_down());
            app.end_step_at_new_gesture(ui.ctx());
            if !held && !ui.ctx().text_edit_focused() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::J)) {
                let _ = app.run("midi.editor_magnet", json!({}));
            }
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
        effects_bar(app, ui, cid);
    }
    egui::CentralPanel::default().frame(egui::Frame::NONE.fill(t.panel_bg)).show(ui, |ui| {
        app.midi.body = Some(ui.max_rect());
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-body"), ui.max_rect()));
        super::show(app, ui);
    });
}

/// The Real-Time Properties of the clip's track along the top (View › Other Displays › Lower Dock › MIDI Editor › Clip Effects).
pub(super) fn effects_bar(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    let s = app.engine.session();
    if !s.edit.flag("view.lower_dock.midi_editor.clip_effects") {
        return;
    }
    let Some(track) = s.find_clip(cid).and_then(|(t, _)| s.track(t)).cloned() else { return };
    let bar = egui::Frame::NONE.fill(Tokens::current().panel_bg2).inner_margin(egui::Margin::symmetric(8, 3));
    egui::Panel::top("midi_clip_effects").exact_size(26.0).frame(bar).show(ui, |ui| {
        egui::ScrollArea::horizontal().show(ui, |ui| ui.horizontal_centered(|ui| crate::edit_window::realtime_line(app, ui, &track)));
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
    if app.midi.selected.is_empty() && app.midi.others.none_chosen() {
        (0..super::clip_notes(app.engine.session(), cid).map_or(0, <[_]>::len)).collect()
    } else {
        app.midi.selected.clone()
    }
}

/// Runs a command on those notes; the selection follows them.
fn on_notes(app: &mut SoundApp, cid: ClipId, id: &str, mut p: Value) {
    let on = targets(app, cid);
    if on.is_empty() && app.midi.others.none_chosen() {
        return;
    }
    let some = !app.midi.selected.is_empty();
    p["clip"] = json!(cid.0);
    p["indices"] = json!(on);
    let done = super::others::everywhere(app, cid, false, id, p);
    if let Ok(reply) = &done {
        match serde_json::from_value::<Vec<usize>>(reply["indices"].clone()) {
            Ok(now) if some => app.midi.selected = now,
            Ok(_) => {}
            Err(_) => app.midi.follow_moves(reply),
        }
    }
    say_error(app, done);
}

/// A part of the column, which its title opens and closes.
fn section(ui: &mut Ui, title: &str, open: bool, add: impl FnOnce(&mut Ui)) {
    let head = egui::RichText::new(text(title)).strong().size(11.5);
    egui::CollapsingHeader::new(head).id_salt(("midi-settings", title)).default_open(open).show_unindented(ui, add);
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
    ui.label(match app.midi.selected.len() + app.midi.others.count() {
        0 if app.midi.others.any_shown() => text("Applies to all the notes of the clip being edited").to_string(),
        0 => text("Applies to all the notes").to_string(),
        1 => text("Applies to the selected note").to_string(),
        n => crate::localized_format!("Applies to the {count} selected notes", count = n),
    });
    section(ui, "Clips", true, |ui| super::others::settings(app, ui, cid));
    let drums = MidiEditorView::current(app.engine.session()) == MidiEditorView::Drums;
    if drums {
        section(ui, "Drums", true, |ui| super::drums::settings(app, ui, cid));
    }
    section(ui, "Grid and Quantize", true, |ui| quantize(app, ui, cid));
    // Drums have neither.
    if !drums {
        section(ui, "Scale", true, |ui| scale(app, ui, cid));
        section(ui, "Chords", true, |ui| super::chords::settings(app, ui, cid));
    }
    section(ui, "Transpose", true, |ui| transpose(app, ui, cid));
    section(ui, "Note Length", true, |ui| length(app, ui, cid));
    section(ui, "Velocity", true, |ui| velocity(app, ui, cid));
    section(ui, "Humanize", false, |ui| human(app, ui, cid));
    section(ui, "Groove", false, |ui| groove(app, ui, cid));
    section(ui, "Clean Up", false, |ui| clean_up(app, ui, cid));
    section(ui, "Controllers", false, |ui| {
        lanes::add_menu(app, ui, text("Show Lanes…"));
        lanes::shapes(app, ui);
    });
    section(ui, "Display", false, |ui| {
        let mut names = soundcraft_engine::cmd::midi_editor_note_names(app.engine.session());
        if ui.checkbox(&mut names, text("Show Note Names")).changed() {
            let _ = app.run("midi.editor_note_names", json!({"value": names}));
        }
    });
}

fn quantize(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    super::grid_menu(app, ui, super::NO_NOTE_GRID);
    super::magnet_button(app, ui);
    slider(ui, text("Strength"), &mut app.midi.settings.strength, 0..=100, " %");
    slider(ui, text("Swing"), &mut app.midi.settings.swing, 0..=100, " %");
    if ui.button(egui::RichText::new(text("Quantize")).strong()).clicked() {
        let grid = super::grid_ticks_of(app);
        let set = &app.midi.settings;
        let p = json!({"clips": [cid.0], "indices": targets(app, cid), "grid": grid, "strength": set.strength, "swing": set.swing});
        let done = super::others::everywhere(app, cid, true, "event.quantize", p);
        say_error(app, done);
    }
}

fn scale(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    use soundcraft_engine::cmd::{midi_editor_held_key, midi_editor_key, midi_editor_root};
    use soundcraft_midi::harmony::{SCALES, root_name};
    let s = app.engine.session();
    let (key, root) = (midi_editor_key(s), midi_editor_root(s));
    let mut hold = midi_editor_held_key(s).is_some();
    let mut set = None;
    ui.horizontal(|ui| {
        let combo = egui::ComboBox::from_id_salt("midi_scale_root").width(44.0).selected_text(root_name(root)).show_ui(ui, |ui| {
            for r in 0..12 {
                if ui.selectable_label(r == root, root_name(r)).clicked() {
                    set = Some(json!({"root": r}));
                }
            }
        });
        combo.response.accessible_name(text("Root"));
        let shown = key.map_or_else(|| text("No Scale"), |k| text(k.scale.name));
        let combo = egui::ComboBox::from_id_salt("midi_scale").width(112.0).selected_text(shown).show_ui(ui, |ui| {
            if ui.selectable_label(key.is_none(), text("No Scale")).clicked() {
                set = Some(json!({"scale": "none"}));
            }
            for s in SCALES {
                if ui.selectable_label(key.is_some_and(|k| k.scale == s), text(s.name)).clicked() {
                    set = Some(json!({"scale": s.id}));
                }
            }
        });
        combo.response.accessible_name(text("Scale"));
    });
    ui.add_enabled_ui(key.is_some(), |ui| {
        if ui.checkbox(&mut hold, text("Stay in the Scale")).on_hover_text(text("Notes you draw or move keep to the scale")).changed() {
            set = Some(json!({"hold": hold}));
        }
        if ui.button(text("Move the Notes into the Scale")).clicked() {
            on_notes(app, cid, "midi.notes_to_scale", json!({}));
        }
    });
    if let Some(p) = set {
        let done = app.run("midi.editor_scale", p);
        say_error(app, done);
    }
}

fn transpose(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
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
}

fn length(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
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
}

fn velocity(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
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
}

fn human(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    let [ticks, velocity, length] = &mut app.midi.settings.human;
    slider(ui, text("Timing"), ticks, 0..=120, "");
    slider(ui, text("Velocity"), velocity, 0..=64, "");
    slider(ui, text("Length"), length, 0..=90, " %");
    if ui.button(egui::RichText::new(text("Humanize")).strong()).on_hover_text(text("Small random differences, up to these amounts")).clicked() {
        let [ticks, velocity, length] = app.midi.settings.human;
        on_notes(app, cid, "midi.notes_humanize", json!({"ticks": ticks, "velocity": velocity, "length": length}));
    }
}

fn groove(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    use soundcraft_midi::feel::GROOVES;
    const OWN: (&str, &str) = ("own", "Taken from Notes");
    let own = soundcraft_engine::cmd::midi_has_own_groove(app.engine.session());
    let choices = || GROOVES.into_iter().chain(own.then_some(OWN));
    if !choices().any(|(id, _)| id == app.midi.settings.groove) {
        app.midi.settings.groove = "swing16";
    }
    let shown = choices().find(|(id, _)| *id == app.midi.settings.groove).map_or("", |(_, name)| name);
    let combo = egui::ComboBox::from_id_salt("midi_groove").width(172.0).selected_text(text(shown)).show_ui(ui, |ui| {
        for (id, name) in choices() {
            ui.selectable_value(&mut app.midi.settings.groove, id, text(name));
        }
    });
    combo.response.accessible_name(text("Groove"));
    slider(ui, text("Timing"), &mut app.midi.settings.timing, 0..=100, " %");
    slider(ui, text("Accents"), &mut app.midi.settings.accents, 0..=100, " %");
    if ui.button(egui::RichText::new(text("Apply the Groove")).strong()).clicked() {
        let set = &app.midi.settings;
        let p = json!({"groove": set.groove, "timing": set.timing, "accents": set.accents});
        on_notes(app, cid, "midi.notes_groove", p);
    }
    let take = ui.button(text("Take the Groove of These Notes"));
    if take.on_hover_text(text("Keeps how these notes are placed and accented, to apply it to another clip")).clicked() {
        let done = app.run("midi.groove_take", json!({"clip": cid.0, "indices": targets(app, cid)}));
        if done.is_ok() {
            app.midi.settings.groove = "own";
        }
        say_error(app, done);
    }
}

fn clean_up(app: &mut SoundApp, ui: &mut Ui, cid: ClipId) {
    if ui.button(text("Remove Duplicate Notes")).clicked() {
        let done = app.run("event.remove_duplicate_notes", json!({"clips": [cid.0]}));
        say_error(app, done);
    }
    if ui.button(text("Fix Overlaps")).clicked() {
        on_notes(app, cid, "midi.notes_fix_overlaps", json!({}));
    }
}
