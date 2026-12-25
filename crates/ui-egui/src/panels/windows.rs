//! Secondary floating windows (Window menu).

use crate::SoundApp;
use crate::theme::{Tokens, mono, rgb};
use egui::{Color32, Sense, vec2};
use serde_json::{Value, json};
use soundcraft_model::{AutomationMode, ClipContent, SESSION_EXTENSION};
use soundcraft_playback::AudioConfig;
use soundcraft_playback::devices::{AudioSystem, DeviceInfo};
use std::sync::Arc;

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    audio_health(app, ctx);
    automation(app, ctx);
    color_palette(app, ctx);
    disk_usage(app, ctx);
    system_usage(app, ctx);
    task_manager(app, ctx);
    metadata(app, ctx);
    event_list(app, ctx);
    midi_keyboard(app, ctx);
    workspace(app, ctx);
    configurations(app, ctx);
    playback_engine(app, ctx);
    io_setup(app, ctx);
    shortcuts_window(app, ctx);
    clip_effects(app, ctx);
}

fn audio_health(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_audio_health;
    win(ctx, &mut open, "Session Audio Health", vec2(620.0, 360.0), |ui| {
        let refresh = ui.button(crate::localization::text("Refresh Report")).clicked();
        if app.audio_health_report.is_none() || refresh {
            app.audio_health_report = Some(app.engine.execute("session.audio_health", &json!({})).map_err(|error| error.to_string()));
        }
        let Some(result) = &app.audio_health_report else { return };
        match result {
            Ok(report) => {
                ui.label(crate::localized_format!("{} audio clips checked · {} issues", report["audio_clips"], report["issue_count"]));
                ui.label(match report["active_audio_end_seconds"].as_f64() {
                    Some(seconds) => crate::localized_format!("Active audio ends at {seconds:.2} seconds", seconds = seconds),
                    None => crate::localization::text("Active audio end time is unknown (invalid session sample rate)").to_owned(),
                });
                ui.label(crate::localization::text("Includes alternate takes and muted clips. Refresh after editing."));
                ui.separator();
                if report["healthy"] == true {
                    ui.label(crate::localization::text("All audio clips have loaded media within source bounds."));
                }
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if let Some(issues) = report["issues"].as_array() {
                        for issue in issues {
                            ui.group(|ui| {
                                let text = |key: &str| issue[key].as_str().unwrap_or("");
                                ui.label(crate::localized_format!(
                                    "{} / {} / {}{}",
                                    text("track"),
                                    text("playlist"),
                                    text("clip"),
                                    if issue["active"] == true { "" } else { crate::localization::text(" (alternate playlist)") }
                                ));
                                ui.label(text("message"));
                                if let Some(path) = issue["path"].as_str() {
                                    ui.label(path);
                                }
                            });
                        }
                    }
                });
                ui.separator();
                ui.label(crate::localization::text("Checks loaded media only, not files on disk, signal levels, plugins or routing."));
            }
            Err(error) => {
                ui.label(crate::localization::error_text(&error.to_string()));
            }
        }
    });
    app.ui.show_audio_health = open;
    if !open {
        app.audio_health_report = None;
    }
}

fn win(ctx: &egui::Context, open: &mut bool, title: &str, size: egui::Vec2, body: impl FnOnce(&mut egui::Ui)) {
    if !*open {
        return;
    }
    // The title is translated for display, but the id keeps the English source so a language
    // switch does not move or resize the window.
    egui::Window::new(crate::localization::text(title)).id(egui::Id::unique(title)).open(open).default_size(size).show(ctx, body);
}

fn automation(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_automation;
    win(ctx, &mut open, "Automation", vec2(260.0, 260.0), |ui| {
        ui.label(crate::localization::text("Write automation for the selected tracks:"));
        let tracks = app.engine.session().edit.selected_tracks.clone();
        ui.horizontal_wrapped(|ui| {
            for m in [
                AutomationMode::Off,
                AutomationMode::Read,
                AutomationMode::Touch,
                AutomationMode::Latch,
                AutomationMode::TouchLatch,
                AutomationMode::Write,
                AutomationMode::Trim,
            ] {
                if ui.button(crate::localization::text(m.label())).clicked() {
                    let ids: Vec<u64> = tracks.iter().map(|t| t.0).collect();
                    let _ = app.run("mix.automation_mode", json!({"tracks": ids, "mode": m.label()}));
                }
            }
        });
        ui.separator();
        ui.label(crate::localization::text("Enabled parameters"));
        for f in ["volume", "pan", "mute", "send level", "send pan", "send mute", "plugin"] {
            let id = format!("automation.enable.{}", f.replace(' ', "_"));
            let mut on = !app.engine.session().edit.flag(&format!("{id}.off"));
            if crate::widgets::checkbox(ui, &mut on, f).changed() {
                app.engine.session_mut().edit.set_flag(&format!("{id}.off"), !on);
            }
        }
        ui.separator();
        if ui.button(crate::localization::text("Write to Current")).clicked() {
            let _ = app.run("automation.write_to_current", json!({}));
        }
        if ui.button(crate::localization::text("Thin All")).clicked() {
            let _ = app.run("automation.thin_all", json!({}));
        }
    });
    app.ui.show_automation = open;
}

fn color_palette(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_color_palette;
    win(ctx, &mut open, "Color Palette", vec2(300.0, 140.0), |ui| {
        ui.label(crate::localization::text("Apply to selected tracks (Shift: selected clips)"));
        ui.horizontal_wrapped(|ui| {
            for (i, c) in soundcraft_model::TRACK_COLORS.iter().enumerate() {
                let (r, resp) = ui.allocate_exact_size(vec2(28.0, 28.0), Sense::click());
                ui.painter().rect_filled(r, 3.0, rgb(*c));
                if resp.clicked() {
                    if ui.input(|x| x.modifiers.shift) {
                        let _ = app.run("clip.color", json!({"color": c}));
                    } else {
                        let _ = app.run("track.color", json!({"color": i}));
                    }
                }
            }
        });
        ui.separator();
        ui.add(
            egui::Slider::new(&mut app.ui.track_tint, 0.0..=1.0).show_value(false).text(crate::localization::text("Track tint in the Edit window")),
        );
    });
    app.ui.show_color_palette = open;
}

fn disk_usage(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_disk_usage;
    win(ctx, &mut open, "Disk Usage", vec2(360.0, 160.0), |ui| {
        let s = app.engine.session();
        let bytes: u64 = s.sources.iter().map(|x| x.frames * u64::from(x.channels) * 4).sum();
        ui.label(crate::localized_format!("Session media: {} files, {:.1} MB in memory (32-bit float)", s.sources.len(), bytes as f64 / 1_048_576.0));
        let per_min = f64::from(s.sample_rate.hz()) * 60.0 * 3.0 / 1_048_576.0;
        ui.label(crate::localized_format!("Recording at 24-bit uses {per_min:.1} MB per mono track-minute", per_min = per_min));
        if let Some(p) = &app.engine.path {
            ui.label(crate::localized_format!("Session file: {p}", p = p));
        }
    });
    app.ui.show_disk_usage = open;
}

fn system_usage(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_system_usage;
    win(ctx, &mut open, "System Usage", vec2(320.0, 140.0), |ui| {
        ui.label(crate::localized_format!("UI frame time: {:.1} ms", app.frame_ms));
        ui.label(crate::localized_format!(
            "Audio: {}",
            app.player.as_ref().map_or_else(
                || crate::localization::text("No engine").to_owned(),
                |p| crate::localized_format!("{} @ {} Hz", p.device_name, p.device_rate)
            )
        ));
        let plugins: usize = app.engine.session().tracks.iter().map(|t| t.mixer.inserts.iter().flatten().count()).sum();
        ui.label(crate::localized_format!("Active plugin instances: {plugins}", plugins = plugins));
        ui.label(crate::localized_format!("Tracks: {}", app.engine.session().tracks.len()));
        ui.label(crate::localized_format!("Undo steps: {}", app.engine.undo_history().len()));
    });
    app.ui.show_system_usage = open;
}

fn task_manager(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_task_manager;
    win(ctx, &mut open, "Task Manager", vec2(320.0, 120.0), |ui| {
        match &app.bounce {
            Some(b) => {
                ui.label(crate::localized_format!("Bouncing {} ({:.0}%)", b.path().display(), b.progress() * 100.0));
                ui.add(egui::ProgressBar::new(b.progress()));
            }
            None => {
                ui.label(crate::localization::text("No background tasks are running."));
            }
        }
        ui.label(
            egui::RichText::new(crate::localization::text("Renders and AudioSuite processes run to completion before returning."))
                .small()
                .color(Tokens::current().text_dim),
        );
    });
    app.ui.show_task_manager = open;
}

fn metadata(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_metadata;
    win(ctx, &mut open, "Metadata Inspector", vec2(380.0, 260.0), |ui| {
        let s = app.engine.session();
        ui.label(egui::RichText::new(&s.name).strong());
        egui::Grid::new("meta").num_columns(2).striped(true).show(ui, |ui| {
            for (k, v) in [
                ("Sample rate", format!("{} Hz", s.sample_rate.hz())),
                ("Bit depth", format!("{:?}", s.bit_depth)),
                ("Timecode rate", s.frame_rate.label().to_string()),
                ("Tracks", s.tracks.len().to_string()),
                ("Clips", s.tracks.iter().map(|t| t.clips().len()).sum::<usize>().to_string()),
                ("Audio files", s.sources.len().to_string()),
                ("Markers", s.markers.len().to_string()),
                ("Length", s.format_position(s.content_end(), soundcraft_time::TimeFormat::MinSecs)),
            ] {
                ui.label(crate::localization::text(k));
                ui.label(v);
                ui.end_row();
            }
        });
        ui.separator();
        let mut c = s.comments.clone();
        ui.label(crate::localization::text("Session comments"));
        if ui.text_edit_multiline(&mut c).changed() {
            app.engine.session_mut().comments = c;
        }
    });
    app.ui.show_metadata = open;
}

/// MIDI Event List for the target clip: velocity is editable, start/pitch/length are read-only, and notes can be
/// deleted.
fn event_list(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_event_list;
    win(ctx, &mut open, "MIDI Event List", vec2(420.0, 360.0), |ui| {
        let Some(cid) = crate::midi_editor::target_clip(app) else {
            ui.label(crate::localization::text("Select a MIDI clip."));
            return;
        };
        let notes = match app.engine.session().find_clip(cid).map(|(_, c)| c.content.clone()) {
            Some(ClipContent::Midi { sequence }) => sequence.notes,
            _ => Vec::new(),
        };
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("evl").num_columns(5).striped(true).show(ui, |ui| {
                for h in ["Start (ticks)", "Note", "Vel", "Length", ""] {
                    ui.label(egui::RichText::new(crate::localization::text(h)).strong());
                }
                ui.end_row();
                for (i, n) in notes.iter().enumerate() {
                    ui.label(egui::RichText::new(n.start.to_string()).font(mono(11.0)));
                    ui.label(soundcraft_midi::note_name(n.pitch));
                    let mut v = i64::from(n.velocity);
                    if ui.add(egui::DragValue::new(&mut v).range(1..=127)).accessible_name(crate::localization::text("Note velocity")).changed() {
                        let _ = app.engine.execute("midi.note_edit", &json!({"clip": cid.0, "index": i, "velocity": v}));
                    }
                    ui.label(n.length.to_string());
                    if crate::widgets::close_button(ui, "Delete note").clicked() {
                        let _ = app.run("midi.note_delete", json!({"clip": cid.0, "indices": [i]}));
                    }
                    ui.end_row();
                }
            });
        });
    });
    app.ui.show_event_list = open;
}

/// How many notes the MIDI Keyboard window shows: four octaves.
const KEYBOARD_NOTES: u8 = 48;
/// The highest lowest note the window shows (C6), so the octave at C8 is drawn too; the keys end at
/// G8, the highest MIDI note.
const KEYBOARD_TOP_BASE: u8 = 84;

fn is_black(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

/// The lowest note the MIDI Keyboard window shows for the computer keys' `octave`: an octave below
/// it, so those keys and their letters are drawn with room to either side (C2 for the first octave,
/// C3) wherever Z/X move it, C-2 to C8.
fn keyboard_base(octave: u8) -> u8 {
    octave.saturating_sub(12).min(KEYBOARD_TOP_BASE)
}

/// Each key of the MIDI Keyboard window drawn in `r` from `base`: its note and rectangle, the white
/// keys first, then the black keys that sit over them. The white keys share the width, so the
/// shorter top range (C6 to G8) fills it too.
fn keyboard_keys(r: egui::Rect, base: u8) -> Vec<(u8, egui::Rect)> {
    let notes = base..base.saturating_add(KEYBOARD_NOTES).min(128);
    let w = r.width() / notes.clone().filter(|n| !is_black(*n)).count().max(1) as f32;
    let mut keys = Vec::with_capacity(usize::from(KEYBOARD_NOTES));
    let mut white = 0usize;
    let mut blacks = Vec::new();
    for note in notes {
        if is_black(note) {
            blacks
                .push((note, egui::Rect::from_min_size(egui::pos2(r.min.x + white as f32 * w - w * 0.3, r.min.y), vec2(w * 0.6, r.height() * 0.6))));
        } else {
            keys.push((note, egui::Rect::from_min_size(egui::pos2(r.min.x + white as f32 * w, r.min.y), vec2(w - 1.0, r.height()))));
            white += 1;
        }
    }
    keys.extend(blacks);
    keys
}

/// The key of the MIDI Keyboard window under `pos`: a black key where one is (they sit over the
/// white keys), else the white key.
fn keyboard_key_at(keys: &[(u8, egui::Rect)], pos: egui::Pos2) -> Option<u8> {
    keys.iter().rev().find(|(_, r)| r.contains(pos)).map(|(n, _)| *n)
}

/// Play `bytes` from the MIDI Keyboard window through the live MIDI path, as a device of its own
/// (#1752): record-enabled and monitored instruments play it, a record pass captures it, MIDI
/// Thru and the input filter apply. Its port is [`KEYBOARD_PORT`], which no device port goes by.
pub(crate) fn keyboard_send(app: &SoundApp, bytes: [u8; 3]) {
    if let Some(m) = &app.midi_inputs {
        let feed = m.feed();
        feed.receive(feed.ports().assign(KEYBOARD_PORT), &bytes);
    }
}

/// The port the MIDI Keyboard window plays through: an id no device port goes by, shown as the
/// window's localized name in the track input menu and selector.
pub(crate) use soundcraft_playback::midi::KEYBOARD_PORT;

/// How long a step-entered note is: an eighth note.
const STEP_TICKS: i64 = soundcraft_time::TICKS_PER_QUARTER / 2;

/// Step input: add `pitch` at the insertion point (relative to the clip) of the selected MIDI clip.
/// Not while the transport runs: a record pass records what is played, and during playback a key only
/// plays along. Returns whether a note was added.
pub(crate) fn step_add(app: &mut SoundApp, pitch: u8) -> bool {
    if app.engine.transport.recording || app.engine.transport.playing {
        return false;
    }
    let Some(cid) = crate::midi_editor::target_clip(app) else { return false };
    let s = app.engine.session();
    let (clip_start, at) = (s.find_clip(cid).map_or(0, |(_, c)| c.start), s.edit.selection.start);
    let rel = s.tempo.samples_to_ticks(at, s.sample_rate) - s.tempo.samples_to_ticks(clip_start, s.sample_rate);
    let velocity = crate::panels::midi_keyboard_keys::velocity(app);
    app.run("midi.note_add", json!({"clip": cid.0, "pitch": pitch, "start_ticks": rel.max(0), "length_ticks": STEP_TICKS, "velocity": velocity}))
        .is_ok()
}

/// Step input: move the insertion point on by one step, after [`step_add`]. Not while the transport
/// runs: a key that step-entered before Play or Record may come up after it, and the transport must
/// not jump then.
pub(crate) fn step_advance(app: &mut SoundApp) {
    if app.engine.transport.recording || app.engine.transport.playing {
        return;
    }
    let s = app.engine.session();
    let at = s.edit.selection.start;
    let next = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(at, s.sample_rate) + STEP_TICKS, s.sample_rate);
    let _ = app.run("transport.locate", json!({"at": next}));
}

/// Where the MIDI Keyboard window keeps the key held down between passes.
fn keyboard_held_id() -> egui::Id {
    egui::Id::unique("midi-keyboard-held")
}

/// The key of the MIDI Keyboard window held down with the pointer (or kept from a quick click), so
/// the computer keys leave a pitch it holds sounding.
pub(crate) fn clicked_note(ctx: &egui::Context) -> Option<u8> {
    ctx.data(|d| d.get_temp::<Option<u8>>(keyboard_held_id())).flatten()
}

/// Let go of the keys held down in the MIDI Keyboard window, clicked or typed. A tick while the
/// window is hidden runs no UI pass that would see the button or key come up, so the notes end here
/// instead. The computer keys go first, while the clicked key is still known, so a pitch both hold
/// ends once.
pub(crate) fn release_midi_keyboard(app: &mut SoundApp, ctx: &egui::Context) {
    crate::panels::midi_keyboard_keys::release(app, ctx);
    if let Some(n) = ctx.data_mut(|d| d.remove_temp::<Option<u8>>(keyboard_held_id())).flatten() {
        keyboard_send(app, [0x80, n, 0]);
    }
}

fn midi_keyboard(app: &mut SoundApp, ctx: &egui::Context) {
    use crate::panels::midi_keyboard_keys as keys;
    let mut open = app.ui.show_midi_keyboard;
    // The key held down, so it is let go however the press ends.
    let held_id = keyboard_held_id();
    let mut held: Option<u8> = ctx.data(|d| d.get_temp(held_id)).flatten();
    // Whether `held` is kept from a quick click, to be let go on this pass rather than held down.
    let quick_id = held_id.with("quick");
    let kept = ctx.data(|d| d.get_temp::<bool>(quick_id)).unwrap_or(false);
    let mut quick = false;
    // A press the app lost the focus during: its button may come up in another app, so its note ends with the focus and
    // the rest of the press plays nothing.
    let cut_id = held_id.with("cut");
    let mut cut = ctx.data(|d| d.get_temp::<bool>(cut_id)).unwrap_or(false)
        || held.is_some() && ctx.input(|i| i.events.contains(&egui::Event::WindowFocused(false)));
    keys::update(app, ctx);
    let typed = keys::held_notes(ctx);
    win(ctx, &mut open, "MIDI Keyboard", vec2(640.0, 150.0), |ui| {
        ui.horizontal(|ui| {
            let mut on = app.ui.midi_keyboard_computer_keys;
            // A framed button lit while on, as the Mix window's OBJECT/BED switch: unlike egui's
            // toggle (a bare label when off) it reads as a switch in both states, and it tells
            // assistive technology whether it is pressed.
            let switch = ui.add(egui::Button::new(crate::localization::text("Computer Keyboard")).selected(on));
            if switch.clicked() {
                on = !on;
                // Switched on, the keys play at once: the switch does not keep the keyboard.
                if on {
                    switch.surrender_focus();
                }
            }
            switch.on_hover_text(crate::localization::text("Play notes from the computer keyboard: A to K play the octave, Z/X move it down/up, C/V lower/raise the velocity. While on, those keys do not run shortcuts."));
            app.ui.midi_keyboard_computer_keys = on;
            ui.label(crate::localized_format!(
                "Octave: {} · Velocity: {}",
                soundcraft_midi::note_name(keys::octave(app)),
                keys::velocity(app)
            ));
            // Switched off, the letters run shortcuts again (C copies, V pastes in Commands
            // Keyboard Focus): say so where the keys are typed.
            if !on {
                ui.label(crate::localization::text("Computer Keyboard off: keys go to shortcuts"));
            }
        });
        let base = keyboard_base(keys::octave(app));
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(400.0), 80.0), Sense::click_and_drag());
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, crate::localization::text("MIDI Keyboard keys")));
        let rects = keyboard_keys(r, base);
        let lit = |p: u8| held == Some(p) || typed.contains(&p);
        let letters = app.ui.midi_keyboard_computer_keys;
        let first = keys::octave(app);
        for (p, kr) in &rects {
            let (fill, text) = match (is_black(*p), lit(*p)) {
                (false, false) => (Color32::from_rgb(235, 235, 235), Color32::from_rgb(40, 40, 40)),
                (false, true) => (Color32::from_rgb(170, 200, 235), Color32::from_rgb(20, 20, 20)),
                (true, false) => (Color32::from_rgb(20, 20, 20), Color32::from_rgb(235, 235, 235)),
                (true, true) => (Color32::from_rgb(60, 90, 130), Color32::WHITE),
            };
            ui.painter().rect_filled(*kr, 2.0, fill);
            // The key-to-note mappings are shown on the keyboard itself (p.827).
            if letters && let Some((_, letter)) = p.checked_sub(first).and_then(|i| keys::NOTE_KEYS.get(usize::from(i))) {
                ui.painter().text(egui::pos2(kr.center().x, kr.max.y - 4.0), egui::Align2::CENTER_BOTTOM, *letter, mono(10.0), text);
            }
        }
        // Play: note on while a key is held (sliding to another key moves the note), note off when
        // it is let go.
        // A click on the keys leaves the keyboard to their computer keys rather than taking it.
        if resp.is_pointer_button_down_on() || resp.clicked() {
            resp.surrender_focus();
        }
        let under = resp.interact_pointer_pos().and_then(|q| keyboard_key_at(&rects, q));
        let down = resp.is_pointer_button_down_on();
        let clicked = resp.clicked() && !cut;
        let mut now = if down && !cut { under } else { None };
        cut &= down;
        // A press and release within one pass (a quick click on a slow frame) is a click with the
        // button already up: play the key until the next pass lets it go. A quick click or a
        // press on the next pass replaces the kept note (or plays the same key again).
        if now.is_none() && (held.is_none() || kept) && clicked {
            now = under;
            quick = now.is_some();
            ui.ctx().request_repaint();
        }
        if now != held || (kept && now.is_some()) {
            // A pitch a computer key still holds sounds until that key comes up.
            if let Some(n) = held.filter(|n| !typed.contains(n)) {
                keyboard_send(app, [0x80, n, 0]);
            }
            if let Some(n) = now {
                keyboard_send(app, [0x90, n, keys::velocity(app)]);
            }
            held = now;
        }
        // Step input: a click adds the note at the insertion point and moves on.
        if clicked
            && let Some(p) = under
            && step_add(app, p)
        {
            step_advance(app);
        }
        ui.label(
            egui::RichText::new(crate::localization::text(
                "Click and hold keys, or type them with Computer Keyboard on, to play the record-enabled or monitored instruments; while stopped, a key also step-enters the note into the selected MIDI clip at the insertion point.",
            ))
            .small(),
        );
    });
    if !open && let Some(n) = held.take().filter(|n| !typed.contains(n)) {
        keyboard_send(app, [0x80, n, 0]);
    }
    ctx.data_mut(|d| {
        d.insert_temp(held_id, held);
        d.insert_temp(quick_id, quick);
        d.insert_temp(cut_id, cut);
    });
    app.ui.show_midi_keyboard = open;
    if !keys::active(app) {
        keys::release(app, ctx);
    }
}

fn workspace(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_workspace;
    if !open {
        return;
    }
    egui::Window::new(crate::localization::text("Workspace"))
        .id(egui::Id::unique("Workspace"))
        .open(&mut open)
        .default_size(vec2(460.0, 420.0))
        .show(ctx, |ui| {
            let dir =
                if app.ui.workspace_dir.is_empty() { std::env::var("HOME").unwrap_or_else(|_| ".".into()) } else { app.ui.workspace_dir.clone() };
            ui.horizontal(|ui| {
                if ui.button(crate::localization::text("⬆")).on_hover_text(crate::localization::text("Parent folder")).clicked()
                    && let Some(p) = std::path::Path::new(&dir).parent()
                {
                    app.ui.workspace_dir = p.to_string_lossy().into_owned();
                }
                ui.label(egui::RichText::new(&dir).small());
            });
            ui.separator();
            // Names stay paths: a name that is not valid Unicode is shown lossily, and opening it says so.
            let mut entries: Vec<(std::path::PathBuf, String, bool)> = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .filter_map(|e| {
                            let path = e.path();
                            let name = e.file_name().to_string_lossy().into_owned();
                            if name.starts_with('.') {
                                return None;
                            }
                            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
                            let ext = path.extension().and_then(std::ffi::OsStr::to_str).unwrap_or("").to_ascii_lowercase();
                            (is_dir
                                || craft_audio::DECODE_EXTENSIONS.contains(&ext.as_str())
                                || ["mid", "midi", SESSION_EXTENSION].contains(&ext.as_str()))
                            .then_some((path, name, is_dir))
                        })
                        .collect()
                })
                .unwrap_or_default();
            entries.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
            egui::ScrollArea::vertical().show(ui, |ui| {
                for (path, name, is_dir) in entries.into_iter().take(2000) {
                    let label = if is_dir { format!("📁 {name}") } else { format!("🔊 {name}") };
                    let r = ui.selectable_label(false, label);
                    if r.double_clicked() {
                        if is_dir {
                            // The folder is kept as text in the preferences.
                            match crate::dialogs::unicode(&path) {
                                Ok(p) => app.ui.workspace_dir = p.to_owned(),
                                Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
                            }
                        } else {
                            crate::dialogs::open_path(app, &path);
                        }
                    }
                }
            });
            ui.label(
                egui::RichText::new(crate::localization::text("Double-click to import audio/MIDI at the insertion point or open a session.")).small(),
            );
        });
    app.ui.show_workspace = open;
}

/// Window Configurations window: capture the current UI state and restore a saved configuration after validating both
/// dock layouts.
fn configurations(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_configurations;
    win(ctx, &mut open, "Window Configurations", vec2(320.0, 240.0), |ui| {
        if ui.button(crate::localization::text("New Configuration…")).clicked() {
            let n = app.ui.configurations.len() + 1;
            let mut snap = app.ui.clone();
            snap.configurations.clear();
            snap.docking_version = crate::docking::LAYOUT_VERSION;
            if let Ok(v) = serde_json::to_value(&snap) {
                app.ui.configurations.push((format!("Configuration {n}"), v));
            }
        }
        ui.separator();
        let list = app.ui.configurations.clone();
        for (i, (name, v)) in list.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.button(format!("{}  {name}", i + 1)).clicked()
                    && let Err(error) = recall_configuration(app, v)
                {
                    app.ui.status = crate::localized_format!("Window configuration could not be restored: {error}", error = error);
                }
                if crate::widgets::close_button(ui, "Remove configuration").clicked() {
                    app.ui.configurations.remove(i);
                }
            });
        }
    });
    app.ui.show_configurations = open;
}

/// Restore a window layout while retaining current application preferences and any open draft.
/// A configuration saved before the current panel layouts gets the default layouts.
pub fn recall_configuration(app: &mut SoundApp, saved: &Value) -> Result<(), String> {
    let mut saved = saved.clone();
    crate::docking::reset_old_layouts(&mut saved);
    let mut st = serde_json::from_value::<crate::UiState>(saved).map_err(|error| error.to_string())?;
    crate::docking::validate(&st.docking).and_then(|()| crate::docking::validate_mix(&st.mix_docking))?;
    st.configurations = app.ui.configurations.clone();
    st.theme = app.ui.theme;
    // Language is a global preference like the theme: recalling a configuration keeps the current one.
    st.language = app.ui.language;
    st.show_preferences = app.ui.show_preferences;
    st.preferences_page = app.ui.preferences_page;
    st.preferences_window_pos = app.ui.preferences_window_pos;
    st.reduce_visual_effects = app.ui.reduce_visual_effects;
    st.undo_levels = app.ui.undo_levels.clamp(1, 64);
    st.sends_default = app.ui.sends_default;
    st.show_configurations = true;
    crate::docking::cancel_replaced_state(app, &st);
    app.engine.set_history_limit(st.undo_levels);
    app.ui = st;
    Ok(())
}

/// The audio systems as last enumerated (enumerating probes devices: done when the window opens
/// and on Refresh, not every frame).
fn audio_systems(ctx: &egui::Context, refresh: bool) -> Arc<Vec<AudioSystem>> {
    let id = egui::Id::unique("audio_systems");
    if !refresh && let Some(s) = ctx.data(|d| d.get_temp::<Arc<Vec<AudioSystem>>>(id)) {
        return s;
    }
    let s = Arc::new(soundcraft_playback::devices::audio_systems());
    ctx.data_mut(|d| d.insert_temp(id, Arc::clone(&s)));
    s
}

/// The system a config means (its own, else the default one) in an enumeration.
fn chosen_system<'a>(systems: &'a [AudioSystem], cfg: &AudioConfig) -> Option<&'a AudioSystem> {
    cfg.system
        .as_deref()
        .and_then(|n| systems.iter().find(|s| s.name.eq_ignore_ascii_case(n)))
        .or_else(|| systems.iter().find(|s| s.is_default))
        .or(systems.first())
}

/// The device a config means (by name, else the system default).
fn chosen_device<'a>(devices: &'a [DeviceInfo], name: Option<&str>) -> Option<&'a DeviceInfo> {
    name.and_then(|n| devices.iter().find(|d| d.name == n)).or_else(|| devices.iter().find(|d| d.is_default))
}

/// Device picker with a Default entry and channel counts, labelled for accessibility.
fn device_combo(ui: &mut egui::Ui, id: &str, name: &str, value: &mut Option<String>, devices: &[DeviceInfo]) {
    let default = devices.iter().find(|d| d.is_default).map_or_else(|| crate::localization::text("none").to_string(), |d| d.name.clone());
    let shown = value.clone().unwrap_or_else(|| crate::localized_format!("Default ({default})", default = default));
    let combo = egui::ComboBox::from_id_salt(id).width(300.0).selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(value, None, crate::localized_format!("Default ({default})", default = default));
        for d in devices {
            ui.selectable_value(value, Some(d.name.clone()), format!("{} ({} ch)", d.name, d.max_channels));
        }
    });
    combo.response.accessible_name(crate::localization::text(name));
}

/// Optional-number picker with a Device default entry and a unit, labelled for accessibility.
fn number_combo(ui: &mut egui::Ui, id: &str, name: &str, value: &mut Option<u32>, options: &[u32], unit: &str) {
    let shown = value.map_or_else(
        || crate::localization::text("Device default").to_string(),
        |v| crate::localized_format!("{v} {unit}", v = v, unit = crate::localization::text(unit)),
    );
    let combo = egui::ComboBox::from_id_salt(id).width(300.0).selected_text(shown).show_ui(ui, |ui| {
        ui.selectable_value(value, None, crate::localization::text("Device default"));
        for v in options {
            ui.selectable_value(value, Some(*v), crate::localized_format!("{v} {unit}", v = v, unit = crate::localization::text(unit)));
        }
    });
    combo.response.accessible_name(crate::localization::text(name));
}

/// What a MIDI message is, for the "last received" readout.
fn midi_event_text(e: &soundcraft_mix::LiveMidi) -> String {
    let ch = e.channel() + 1;
    match e.status & 0xF0 {
        0x90 if e.data2 > 0 => format!("note {} on, velocity {}, channel {ch}", soundcraft_midi::note_name(e.data1), e.data2),
        0x80 | 0x90 => format!("note {} off, channel {ch}", soundcraft_midi::note_name(e.data1)),
        0xA0 => format!("aftertouch {} on note {}, channel {ch}", e.data2, soundcraft_midi::note_name(e.data1)),
        0xB0 => format!("controller {} = {}, channel {ch}", e.data1, e.data2),
        0xC0 => format!("program {}, channel {ch}", u16::from(e.data1) + 1),
        0xD0 => format!("aftertouch {}, channel {ch}", e.data1),
        0xE0 => format!("pitch bend {}, channel {ch}", (i32::from(e.data2) << 7 | i32::from(e.data1)) - 8192),
        _ => format!("message {:#04x}", e.status),
    }
}

/// The MIDI inputs of Setup › Playback Engine: every input port with a switch, and on request what
/// arrives from it, to see that a keyboard gets through.
fn midi_inputs(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.strong("MIDI inputs");
    let Some(m) = &app.midi_inputs else {
        ui.weak("No audio engine, so MIDI devices are not opened.");
        return;
    };
    if let Some(e) = m.error() {
        ui.colored_label(ui.visuals().warn_fg_color, e);
        return;
    }
    let ports = m.ports().to_vec();
    if ports.is_empty() {
        ui.weak("No MIDI input device found. Plug one in: it shows up here by itself.");
    }
    // Per port name: whether its debug readout is shown, and the last message seen from it.
    let debug_id = egui::Id::unique("playback-engine-midi-debug");
    let mut debug: std::collections::BTreeMap<String, (bool, Option<String>)> = ui.data(|d| d.get_temp(debug_id)).unwrap_or_default();
    let (count, last) = m.feed().activity();
    let dropped = m.feed().dropped();
    if dropped > 0 {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!("{dropped} MIDI event(s) arrived faster than they could be played and were dropped; held notes of that device were released."),
        );
    }
    if let Some(e) = last
        && let Some(from) = m.feed().ports().name(e.port)
    {
        debug.entry(from.to_string()).or_default().1 = Some(format!("{} (message {count} of all devices)", midi_event_text(&e)));
    }
    let mut toggle = None;
    egui::Grid::new("pe-midi").num_columns(3).show(ui, |ui| {
        for p in &ports {
            let mut on = p.enabled;
            if crate::widgets::checkbox(ui, &mut on, &p.name).on_hover_text("Play and record from this device").changed() {
                toggle = Some((p.name.clone(), on));
            }
            match (p.enabled, p.open) {
                (false, _) => ui.weak("off"),
                (true, true) => ui.label("connected"),
                (true, false) => ui.colored_label(ui.visuals().warn_fg_color, "could not be opened"),
            };
            let shown = &mut debug.entry(p.name.clone()).or_default().0;
            if ui.selectable_label(*shown, "Test").on_hover_text("Show what arrives from this device").clicked() {
                *shown = !*shown;
            }
            ui.end_row();
        }
    });
    if let Some((name, on)) = toggle {
        app.set_midi_input_enabled(&name, on);
    }
    for p in &ports {
        let Some((true, seen)) = debug.get(&p.name) else { continue };
        ui.separator();
        ui.label(&p.name);
        ui.weak(format!("Enabled: {}, open: {}", if p.enabled { "yes" } else { "no" }, if p.open { "yes" } else { "no" }));
        ui.weak(match seen {
            Some(text) => format!("Last received: {text}"),
            None => "Last received: nothing yet".to_string(),
        });
        // Keep the readout live while it is shown.
        ui.ctx().request_repaint_after_secs(0.1);
    }
    ui.data_mut(|d| d.insert_temp(debug_id, debug));
}

/// What the Playback Engine says when a change made elsewhere replaced its unapplied edits.
const REPLACED_EDITS: &str = "The audio settings were changed outside this window; your unapplied changes were replaced.";

/// Drop the replacement notice from the status line when it is still this notice, so a later edit
/// or closing the window does not leave it there. Leave any other status message alone.
fn clear_replaced_edits_status(app: &mut SoundApp) {
    if app.ui.status == crate::localization::text(REPLACED_EDITS) {
        app.ui.status.clear();
    }
}

/// Setup › Playback Engine / Hardware: choose the audio system, devices, rate and buffer size.
pub fn playback_engine(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_playback_engine;
    // The window's unapplied edits, with the choice they started from. A choice changed elsewhere
    // (`ui.audio_device`, `setup.playback_engine`) replaces them, so the window never shows, or
    // applies, an earlier choice. A reconnect reopens the same choice and leaves them alone.
    let draft_id = egui::Id::unique("audio_draft");
    // Set while the window shows a choice made elsewhere that replaced its unapplied edits.
    let replaced_id = egui::Id::unique("audio_draft_replaced");
    if !open {
        // Closed from the menu or by command: unapplied edits go, as with the close button.
        clear_replaced_edits_status(app);
        ctx.data_mut(|d| {
            d.remove_temp::<(AudioConfig, AudioConfig)>(draft_id);
            d.remove_temp::<bool>(replaced_id);
        });
        return;
    }
    // Pro Tools' Playback Engine is modal, so nothing else changes the device under its edits
    // (Reference Guide p. 109). This window is not: a change made elsewhere wins, and when it
    // replaces unapplied edits the window and the status line say so.
    let mut draft = match ctx.data(|d| d.get_temp::<(AudioConfig, AudioConfig)>(draft_id)) {
        Some((from, draft)) if from == app.ui.audio => draft,
        Some((from, draft)) => {
            if draft != from && draft != app.ui.audio {
                let note = crate::localization::text(REPLACED_EDITS);
                app.ui.status = note.to_string();
                ctx.data_mut(|d| d.insert_temp(replaced_id, true));
            }
            app.ui.audio.clone()
        }
        None => app.ui.audio.clone(),
    };
    let mut refresh = false;
    let mut apply = false;
    let systems = audio_systems(ctx, false);
    win(ctx, &mut open, "Playback Engine", vec2(460.0, 360.0), |ui| {
        let t = Tokens::current();
        egui::Grid::new("pe").num_columns(2).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
            let system_label = ui.label(crate::localization::text("Audio system"));
            let def = systems.iter().find(|s| s.is_default).map_or("none".to_string(), |s| s.name.clone());
            let shown = draft.system.clone().unwrap_or_else(|| crate::localized_format!("Default ({default})", default = def));
            let system = egui::ComboBox::from_id_salt("pe-system").width(300.0).selected_text(shown).show_ui(ui, |ui| {
                let before = draft.system.clone();
                ui.selectable_value(&mut draft.system, None, crate::localized_format!("Default ({default})", default = def));
                for s in systems.iter() {
                    ui.selectable_value(&mut draft.system, Some(s.name.clone()), &s.name);
                }
                if draft.system != before {
                    // Device names belong to a system.
                    draft.output = None;
                    draft.input = None;
                }
            });
            system.response.labelled_by(system_label.id);
            ui.end_row();
            let sys = chosen_system(&systems, &draft);
            ui.label(crate::localization::text("Output device"));
            device_combo(ui, "pe-out", "Output device", &mut draft.output, sys.map_or(&[][..], |s| &s.outputs));
            ui.end_row();
            ui.label(crate::localization::text("Input device"));
            device_combo(ui, "pe-in", "Input device", &mut draft.input, sys.map_or(&[][..], |s| &s.inputs));
            ui.end_row();
            let out = sys.and_then(|s| chosen_device(&s.outputs, draft.output.as_deref()));
            ui.label(crate::localization::text("Sample rate"));
            number_combo(ui, "pe-rate", "Sample rate", &mut draft.sample_rate, out.map_or(&[][..], |d| &d.sample_rates), "Hz");
            ui.end_row();
            ui.label(crate::localization::text("Buffer size"));
            // The combo lists standard power-of-two sizes. `setup.playback_engine` does not round
            // onto this list: it keeps any integer 16..=8192, the same as `ui.audio_device`.
            let buffers = out.map(DeviceInfo::buffer_sizes).unwrap_or_else(|| soundcraft_playback::devices::STANDARD_BUFFERS.to_vec());
            number_combo(ui, "pe-buffer", "Buffer size", &mut draft.buffer_size, &buffers, "samples");
            ui.end_row();
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.button(crate::localization::text("Refresh devices")).clicked() {
                refresh = true;
            }
            let changed = draft != app.ui.audio;
            if ui
                .add_enabled(changed, egui::Button::new(crate::localization::text("Apply")))
                .on_hover_text(crate::localization::text("Reopen the audio devices with these settings"))
                .clicked()
            {
                apply = true;
            }
            if changed && ui.button(crate::localization::text("Revert")).clicked() {
                draft = app.ui.audio.clone();
            }
        });
        if draft != app.ui.audio {
            // A new edit: the replaced ones are no longer the news.
            ui.ctx().data_mut(|d| d.remove_temp::<bool>(replaced_id));
            clear_replaced_edits_status(app);
        } else if ui.ctx().data(|d| d.get_temp::<bool>(replaced_id)).unwrap_or(false) {
            ui.label(egui::RichText::new(crate::localization::text(REPLACED_EDITS)).color(ui.visuals().warn_fg_color));
        }
        ui.separator();
        egui::Grid::new("pe-state").num_columns(2).show(ui, |ui| {
            ui.label(crate::localization::text("Output"));
            ui.label(app.player.as_ref().map_or(crate::localization::text("none").to_string(), |p| {
                if p.silent {
                    crate::localization::text("no device (silent clock)").to_string()
                } else {
                    let buf = p
                        .device_buffer
                        .map_or(crate::localization::text("default buffer").to_string(), |b| crate::localized_format!("{} samples", b));
                    crate::localized_format!("{} · {} Hz · {} ch · {}", p.device_name, p.device_rate, p.device_channels, buf)
                }
            }));
            ui.end_row();
            if let Some(note) = buffer_note(app) {
                ui.label("");
                ui.label(egui::RichText::new(buffer_note_text(note)).color(ui.visuals().warn_fg_color));
                ui.end_row();
            }
            ui.label(crate::localization::text("Input"));
            ui.label(app.recorder.as_ref().map_or(crate::localization::text("opened on first record or monitor").to_string(), |r| {
                crate::localized_format!("{} · {} Hz · {} ch", r.device_name, r.sample_rate, r.channels)
            }));
            ui.end_row();
            ui.label(crate::localization::text("Session rate"));
            let sr = app.engine.session().sample_rate.hz();
            let note = app
                .player
                .as_ref()
                .filter(|p| !p.silent && p.device_rate != sr)
                .map_or(String::new(), |_| crate::localization::text(" (resampled to the device rate)").to_string());
            ui.label(crate::localized_format!("{sr} Hz{note}", sr = sr, note = note));
            ui.end_row();
        });
        ui.label(
            egui::RichText::new(crate::localization::text("The mix runs in 512-sample blocks; the buffer size sets the device's own latency."))
                .small()
                .color(t.text_dim),
        );
        let mut dc = app.engine.session().edit.delay_compensation;
        if crate::widgets::checkbox(ui, &mut dc, crate::localization::text("Delay compensation")).changed() {
            let _ = app.run("options.delay_compensation", json!({"value": dc}));
        }
        if ui.button(crate::localization::text("Reconnect audio device")).clicked() {
            app.reconnect_audio();
        }
        ui.separator();
        midi_inputs(app, ui);
    });
    if refresh {
        audio_systems(ctx, true);
    }
    if apply && let Err(e) = app.apply_audio_config(draft.clone()) {
        app.ui.status = e;
    }
    if open {
        ctx.data_mut(|d| d.insert_temp(draft_id, (app.ui.audio.clone(), draft)));
    } else {
        // Closing discards unapplied edits and the device list (re-read on the next open).
        clear_replaced_edits_status(app);
        ctx.data_mut(|d| {
            d.remove_temp::<(AudioConfig, AudioConfig)>(draft_id);
            d.remove_temp::<bool>(replaced_id);
            d.remove_temp::<Arc<Vec<AudioSystem>>>(egui::Id::unique("audio_systems"));
        });
    }
    app.ui.show_playback_engine = open;
}

/// `ui.audio_device`: `{list?: bool}` returns the audio systems and their devices;
/// `{system?, output?, input?, sample_rate?, buffer_size?}` (a `null` value means "default") sets
/// the choice and reopens the devices. Always returns the choice, the open device (with the
/// driver's `buffer_range`, null when it reports none, and `buffer_running`, the size the stream
/// reports it runs at) and a `buffer_note` when the device does not run at the chosen buffer size.
pub fn audio_device_command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    let mut changed = false;
    let mut cfg = app.ui.audio.clone();
    for (key, slot) in [("system", &mut cfg.system), ("output", &mut cfg.output), ("input", &mut cfg.input)] {
        if let Some(v) = p.get(key) {
            *slot = v.as_str().map(str::to_string).filter(|s| !s.is_empty());
            changed = true;
        }
    }
    for (key, slot, range) in [("sample_rate", &mut cfg.sample_rate, 8_000..=768_000u64), ("buffer_size", &mut cfg.buffer_size, 16..=8192u64)] {
        if let Some(v) = p.get(key) {
            *slot = match v {
                Value::Null => None,
                v => Some(v.as_u64().filter(|n| range.contains(n)).ok_or_else(|| format!("`{key}` must be a number in {range:?} or null"))? as u32),
            };
            changed = true;
        }
    }
    if changed {
        app.apply_audio_config(cfg)?;
    }
    let device = app.player.as_ref().map(|pl| {
        let range = pl.device_buffer_range.map(|(min, max)| json!({"min": min, "max": max}));
        json!({"name": pl.device_name, "sample_rate": pl.device_rate, "channels": pl.device_channels, "buffer_size": pl.device_buffer, "buffer_range": range, "buffer_running": pl.device_buffer_running, "silent": pl.silent})
    });
    let mut out = json!({"config": app.ui.audio, "device": device, "buffer_note": buffer_note(app).map(|n| n.english())});
    if p.get("list").and_then(Value::as_bool).unwrap_or(false) {
        out["systems"] = json!(soundcraft_playback::devices::audio_systems());
    }
    Ok(out)
}

/// Why the open output does not run at the chosen buffer, when it does not (#1757).
fn buffer_note(app: &SoundApp) -> Option<soundcraft_playback::devices::BufferNote> {
    let player = app.player.as_ref().filter(|p| !p.silent)?;
    soundcraft_playback::devices::buffer_note(
        app.ui.audio.buffer_size,
        player.device_buffer,
        player.device_buffer_range,
        player.device_buffer_running,
    )
}

/// The window's wording of a [`soundcraft_playback::devices::BufferNote`].
fn buffer_note_text(note: soundcraft_playback::devices::BufferNote) -> String {
    use soundcraft_playback::devices::BufferNote;
    match note {
        BufferNote::OutsideRange { min, max, .. } if min == max => crate::localized_format!("The device runs only at {} samples.", min),
        BufferNote::OutsideRange { min, max, running: Some(n) } => {
            crate::localized_format!("The device allows {}–{} samples; it runs at its default buffer, {} samples.", min, max, n)
        }
        BufferNote::OutsideRange { min, max, running: None } => {
            crate::localized_format!("The device allows {}–{} samples; it runs at its default buffer.", min, max)
        }
        BufferNote::Refused { want, running: Some(n) } => {
            crate::localized_format!("The device did not take {} samples; it runs at its default buffer, {} samples.", want, n)
        }
        BufferNote::Refused { want, running: None } => {
            crate::localized_format!("The device did not take {} samples; it runs at its default buffer.", want)
        }
        BufferNote::Rounded { want, running } => crate::localized_format!("The device runs at {} samples, not {}.", running, want),
    }
}

/// Programmatic `setup.playback_engine` / `setup.hardware`. `device` is the output name and
/// `buffer_size` is any integer 16..=8192 or null (not rounded to the window's power-of-two list);
/// both go through [`audio_device_command`]. Delay compensation still goes through the engine
/// command, and only after the device change has been accepted. The result is the open device:
/// its name, the buffer actually in use (`buffer_size`, null for the device default), a
/// `buffer_note` when that is not the chosen size, its sample rate, and delay compensation.
/// `applied` is true only when an audio device is open.
pub fn setup_audio_command(app: &mut SoundApp, id: &str, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    let mut audio = serde_json::Map::new();
    if let Some(device) = p.get("device") {
        if !device.is_null() && !device.is_string() {
            return Err("`device` must be a string or null".into());
        }
        audio.insert("output".to_string(), device.clone());
    }
    if let Some(buffer) = p.get("buffer_size") {
        audio.insert("buffer_size".to_string(), buffer.clone());
    }
    if !audio.is_empty() {
        audio_device_command(app, &Value::Object(audio))?;
    }
    if id == "setup.playback_engine"
        && let Some(on) = p.get("delay_compensation").and_then(Value::as_bool)
    {
        app.engine.execute("setup.playback_engine", &json!({"delay_compensation": on})).map_err(|e| e.to_string())?;
    }
    let applied = app.player.as_ref().is_some_and(|player| !player.silent);
    let (device, buffer_size, sample_rate) = match app.player.as_ref() {
        Some(player) => {
            let buffer = match player.device_buffer {
                Some(n) => json!(n),
                None => Value::Null,
            };
            (json!(player.device_name), buffer, json!(player.device_rate))
        }
        None => (Value::Null, Value::Null, json!(app.engine.session().sample_rate.hz())),
    };
    Ok(json!({
        "applied": applied,
        "device": device,
        "buffer_size": buffer_size,
        "buffer_note": buffer_note(app).map(|n| n.english()),
        "sample_rate": sample_rate,
        "bit_depth": app.engine.session().bit_depth,
        "delay_compensation": app.engine.session().edit.delay_compensation,
    }))
}

/// Setup › I/O: busses and output paths.
pub fn io_setup(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_io_setup;
    win(ctx, &mut open, "I/O Setup", vec2(420.0, 300.0), |ui| {
        ui.label(egui::RichText::new(crate::localization::text("Busses")).strong());
        let busses: Vec<(String, String)> = app.engine.session().busses.iter().map(|b| (b.name.clone(), b.format.label().to_string())).collect();
        egui::Grid::new("busses").num_columns(3).striped(true).show(ui, |ui| {
            for (name, fmt) in busses {
                let key = egui::Id::unique(("bus_name", name.clone()));
                let mut edit: String = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_else(|| name.clone());
                let r =
                    crate::widgets::named_text_field(ui.text_edit_singleline(&mut edit), &crate::localized_format!("Bus name: {name}", name = name));
                ui.ctx().memory_mut(|m| m.data.insert_temp(key, edit.clone()));
                if r.lost_focus() && edit != name {
                    let _ = app.run("setup.io", json!({"action": "rename_bus", "name": name, "new_name": edit}));
                }
                ui.label(fmt);
                if ui.small_button(crate::localization::text("Delete")).clicked() {
                    let _ = app.run("setup.io", json!({"action": "delete_bus", "name": name}));
                }
                ui.end_row();
            }
        });
        if ui.button(crate::localization::text("New Bus")).clicked() {
            let n = app.engine.session().busses.len() + 1;
            let _ = app.run("mix.new_bus", json!({"name": format!("Bus {n}")}));
        }
        ui.separator();
        ui.label(egui::RichText::new(crate::localization::text("Outputs")).strong());
        // Main output format: stereo, or a surround format (the mix and master faders follow).
        let main = app.engine.session().main_format();
        ui.horizontal(|ui| {
            let main_label = ui.label(crate::localization::text("Main output"));
            let format =
                egui::ComboBox::from_id_salt("main_output_format").selected_text(crate::localization::text(main.label())).show_ui(ui, |ui| {
                    for f in soundcraft_model::ChannelFormat::ALL.into_iter().filter(|f| (2..=16).contains(&f.channels())) {
                        if ui.selectable_label(f == main, crate::localization::text(f.label())).clicked() && f != main {
                            let _ = app.run("setup.main_format", json!({"format": f.label()}));
                        }
                    }
                });
            format.response.labelled_by(main_label.id);
            ui.label(egui::RichText::new(crate::localized_format!("{n} ch", n = main.channels())).small());
        });
        for o in app.engine.session().outputs.clone() {
            ui.label(crate::localized_format!("{} — {} from channel {}", o.name, o.format.label(), o.first_channel + 1));
        }
    });
    app.ui.show_io_setup = open;
}

/// Setup › Keyboard Shortcuts.
pub fn shortcuts_window(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_shortcuts;
    let mac = ctx.os().is_mac();
    win(ctx, &mut open, "Keyboard Shortcuts", vec2(520.0, 480.0), |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Grid::new("sc").num_columns(3).striped(true).show(ui, |ui| {
                let engine = soundcraft_engine::command_specs().iter().map(|c| (c.shortcut, c.label, c.menu.join(" › ")));
                let windows = crate::menus::UI_COMMANDS.iter().map(|c| (c.3, c.1, c.2.replace(" > ", " › ")));
                for (shortcut, label, menu) in engine.chain(windows) {
                    let Some(shortcut) = shortcut else { continue };
                    ui.label(egui::RichText::new(crate::shortcuts::display_shortcut(shortcut, mac)).font(mono(11.0)));
                    ui.label(crate::localization::text(label));
                    let menu = menu.split(" › ").map(crate::localization::text).collect::<Vec<_>>().join(" › ");
                    ui.label(egui::RichText::new(menu).small());
                    ui.end_row();
                }
            });
        });
    });
    app.ui.show_shortcuts = open;
}

/// Clip Effects: per-clip EQ, dynamics and gain (stored as `clip_fx.<clip>.*` values).
pub fn clip_effects(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_clip_effects;
    win(ctx, &mut open, "Clip Effects", vec2(560.0, 420.0), |ui| {
        let clip = app.engine.session().edit.selected_clips.first().copied().or_else(|| {
            let s = app.engine.session();
            s.tracks
                .iter()
                .filter(|t| s.edit.selected_tracks.contains(&t.id))
                .flat_map(|t| t.clips().iter())
                .find(|c| c.range().contains(s.edit.selection.start) && c.is_audio())
                .map(|c| c.id)
        });
        let Some(cid) = clip else {
            ui.label(crate::localization::text("Select an audio clip."));
            return;
        };
        let name = app.engine.session().find_clip(cid).map(|(_, c)| c.name.clone()).unwrap_or_default();
        let bypass = app.engine.session().edit.flag(&format!("clip_fx.bypass.{}", cid.0));
        ui.horizontal(|ui| {
            ui.label(egui::RichText::new(&name).strong());
            if ui.selectable_label(bypass, crate::localization::text("Bypass")).clicked() {
                let _ = app.run("clip.effects_bypass", json!({"clips": [cid.0]}));
            }
            if ui.button(crate::localization::text("Render")).clicked() {
                let _ = app.run("clip.effects_render", json!({"clips": [cid.0]}));
            }
            if ui.button(crate::localization::text("Clear")).clicked() {
                let _ = app.run("edit.clear_clip_effects", json!({"clips": [cid.0]}));
            }
        });
        let get = |app: &SoundApp, k: &str, d: f32| app.engine.session().edit.values.get(&format!("clip_fx.{}.{k}", cid.0)).map_or(d, |v| *v as f32);
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.columns(2, |cols| {
                for (col, (title, plugin, prefix)) in cols.iter_mut().zip([("EQ", "eq_7band", "eq."), ("Dynamics", "compressor", "comp.")]) {
                    col.label(egui::RichText::new(title).strong());
                    let Some(info) = soundcraft_dsp::plugin_info(plugin) else { continue };
                    for p in info.params {
                        let key = format!("{prefix}{}", p.id);
                        let mut v = get(app, &key, p.default);
                        let before = v;
                        let mut wide = f64::from(v);
                        crate::widgets::FineSlider::new(&mut wide, f64::from(p.min)..=f64::from(p.max))
                            .text(p.name)
                            .logarithmic(p.taper == soundcraft_dsp::Taper::Log && p.min > 0.0)
                            .default_value(f64::from(p.default))
                            .show(col);
                        v = wide as f32;
                        if (v - before).abs() > f32::EPSILON {
                            let mut m = serde_json::Map::new();
                            m.insert(key.clone(), json!(v));
                            let _ = app.engine.execute_merged(
                                "clip.effects_set",
                                &json!({"clips": [cid.0], "params": m}),
                                &format!("cfx:{}:{key}", cid.0),
                            );
                        }
                    }
                }
            });
            let mut g = get(app, "gain", 0.0);
            let before = g;
            let mut wide = f64::from(g);
            crate::widgets::FineSlider::new(&mut wide, -36.0..=24.0)
                .text(crate::localization::text("Clip effects gain (dB)"))
                .default_value(0.0)
                .show(ui);
            g = wide as f32;
            if (g - before).abs() > f32::EPSILON {
                let _ =
                    app.engine.execute_merged("clip.effects_set", &json!({"clips": [cid.0], "params": {"gain": g}}), &format!("cfx:{}:gain", cid.0));
            }
        });
    });
    app.ui.show_clip_effects = open;
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod audio_health_tests {
    use super::*;

    #[test]
    fn window_command_renders_report_and_close_clears_snapshot() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("window.audio_health", json!({"value": true})).unwrap();
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| audio_health(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(app.audio_health_report.as_ref().unwrap().as_ref().unwrap()["healthy"], true);
        assert!(!app.engine.is_dirty());
        app.run("window.hide_floating", json!({})).unwrap();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| audio_health(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(!app.ui.show_audio_health);
        assert!(app.audio_health_report.is_none());
        app.run("window.audio_health", json!({"value": true})).unwrap();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| audio_health(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(app.audio_health_report.is_some());
    }
}

#[cfg(test)]
mod midi_keyboard_range_tests {
    use super::*;

    /// Wherever Z/X move the computer-key octave (C-2 to C8, Pro Tools p.827), every note it can
    /// play is drawn, so its letters stay in view; nothing above G8 (127) is drawn.
    #[test]
    fn the_drawn_keys_follow_the_computer_key_octave() {
        let r = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(640.0, 80.0));
        for octave in (0..=120u8).step_by(12) {
            let keys = keyboard_keys(r, keyboard_base(octave));
            let drawn: Vec<u8> = keys.iter().map(|(n, _)| *n).collect();
            for n in octave..=(octave + 12).min(127) {
                assert!(drawn.contains(&n), "octave {octave}: note {n} is drawn ({drawn:?})");
            }
            assert!(drawn.iter().all(|n| *n <= 127), "octave {octave}: {drawn:?}");
            assert!(keys.iter().all(|(_, k)| r.contains_rect(*k)), "octave {octave}: the keys fit the area");
        }
        assert_eq!(keyboard_base(60), 48, "C2 to B5 for the first octave, C3");
    }
}
