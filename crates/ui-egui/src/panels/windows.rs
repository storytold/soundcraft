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

fn midi_keyboard(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_midi_keyboard;
    win(ctx, &mut open, "MIDI Keyboard", vec2(640.0, 110.0), |ui| {
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(400.0), 80.0), Sense::click());
        let whites = 28;
        let w = r.width() / whites as f32;
        let mut wi = 0;
        let base = 48u8;
        let mut clicked: Option<u8> = None;
        let pos = resp.interact_pointer_pos();
        for p in base..base + 48 {
            if !matches!(p % 12, 1 | 3 | 6 | 8 | 10) {
                let kr = egui::Rect::from_min_size(egui::pos2(r.min.x + wi as f32 * w, r.min.y), vec2(w - 1.0, r.height()));
                ui.painter().rect_filled(kr, 2.0, Color32::from_rgb(235, 235, 235));
                if resp.clicked() && pos.is_some_and(|q| kr.contains(q)) {
                    clicked = Some(p);
                }
                wi += 1;
            }
        }
        wi = 0;
        for p in base..base + 48 {
            if matches!(p % 12, 1 | 3 | 6 | 8 | 10) {
                let kr = egui::Rect::from_min_size(egui::pos2(r.min.x + wi as f32 * w - w * 0.3, r.min.y), vec2(w * 0.6, r.height() * 0.6));
                ui.painter().rect_filled(kr, 2.0, Color32::from_rgb(20, 20, 20));
                if resp.clicked() && pos.is_some_and(|q| kr.contains(q)) {
                    clicked = Some(p);
                }
            } else {
                wi += 1;
            }
        }
        if let Some(p) = clicked
            && let Some(cid) = crate::midi_editor::target_clip(app)
        {
            // Step input: add the note at the insertion point (relative to the clip) and advance.
            let s = app.engine.session();
            let (clip_start, at) = (s.find_clip(cid).map_or(0, |(_, c)| c.start), s.edit.selection.start);
            let rel = s.tempo.samples_to_ticks(at, s.sample_rate) - s.tempo.samples_to_ticks(clip_start, s.sample_rate);
            let len = soundcraft_time::TICKS_PER_QUARTER / 2;
            let _ = app.run("midi.note_add", json!({"clip": cid.0, "pitch": p, "start_ticks": rel.max(0), "length_ticks": len}));
            let s = app.engine.session();
            let next = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(at, s.sample_rate) + len, s.sample_rate);
            let _ = app.run("transport.locate", json!({"at": next}));
        }
        ui.label(
            egui::RichText::new(crate::localization::text("Click keys to step-enter notes into the selected MIDI clip at the insertion point."))
                .small(),
        );
    });
    app.ui.show_midi_keyboard = open;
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

/// Setup › I/O: physical paths and internal busses.
pub fn io_setup(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_io_setup;
    let width_key = egui::Id::unique("io_setup_input_width");
    if !open {
        ctx.data_mut(|data| data.remove::<(AudioConfig, usize)>(width_key));
    }
    if !open {
        ctx.data_mut(|data| data.remove::<String>(io_error_id()));
    }
    win(ctx, &mut open, "I/O Setup", vec2(510.0, 465.0), |ui| {
        // Why the last edit here was refused, until one succeeds.
        if let Some(error) = ui.data(|data| data.get_temp::<String>(io_error_id())) {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        let tab_key = ui.scope_id().with("io_setup_tab");
        let mut tab = ui.data(|data| data.get_temp(tab_key)).unwrap_or(0);
        ui.horizontal(|ui| {
            for (index, label) in ["Inputs", "Outputs", "Busses"].into_iter().enumerate() {
                ui.selectable_value(&mut tab, index, crate::localization::text(label));
            }
        });
        ui.data_mut(|data| data.insert_temp(tab_key, tab));
        ui.separator();
        match tab {
            0 => {
                let cached: Option<(AudioConfig, usize)> = ctx.data(|data| data.get_temp(width_key));
                let channels = cached.filter(|(config, _)| *config == app.ui.audio).map(|(_, width)| width).unwrap_or_else(|| {
                    let width = app.available_input_channels();
                    ctx.data_mut(|data| data.insert_temp(width_key, (app.ui.audio.clone(), width)));
                    width
                });
                physical_paths(app, ui, true, channels);
                default_input_paths(ui, channels);
            }
            1 => {
                main_output(app, ui);
                let channels = app.player.as_ref().map_or(0, |player| usize::from(player.device_channels));
                physical_paths(app, ui, false, channels);
            }
            _ => bus_paths(app, ui),
        }
    });
    app.ui.show_io_setup = open;
}

fn bus_paths(app: &mut SoundApp, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
        let busses: Vec<(String, String)> = app.engine.session().busses.iter().map(|b| (b.name.clone(), b.format.label().to_string())).collect();
        egui::Grid::new("busses").num_columns(3).striped(true).show(ui, |ui| {
            for (name, fmt) in busses {
                let key = egui::Id::unique(("bus_name", name.clone()));
                let mut edit: String = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_else(|| name.clone());
                // As wide as an output path's name: a grid cell would otherwise shrink it to a few letters.
                let field = ui.add_sized([155.0, ui.spacing().interact_size.y], egui::TextEdit::singleline(&mut edit));
                let r = crate::widgets::named_text_field(field, &crate::localized_format!("Bus name: {name}", name = name));
                ui.ctx().memory_mut(|m| m.data.insert_temp(key, edit.clone()));
                if r.lost_focus() && edit != name {
                    let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": "rename_bus", "name": name, "new_name": edit}));
                }
                ui.label(fmt);
                if ui.small_button(crate::localization::text("Delete")).clicked() {
                    let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": "delete_bus", "name": name}));
                }
                ui.end_row();
            }
        });
        if ui.button(crate::localization::text("New Bus")).clicked() {
            let name = crate::mix_window::free_bus_name(app.engine.session());
            let _ = io_run(app, ui.ctx(), "mix.new_bus", json!({"name": name}));
        }
    });
}

fn main_output(app: &mut SoundApp, ui: &mut egui::Ui) {
    let main = app.engine.session().main_format();
    ui.horizontal(|ui| {
        let main_label = ui.label(crate::localization::text("Main output"));
        let format = egui::ComboBox::from_id_salt("main_output_format").selected_text(crate::localization::text(main.label())).show_ui(ui, |ui| {
            for f in soundcraft_model::ChannelFormat::ALL.into_iter().filter(|f| (2..=16).contains(&f.channels())) {
                if ui.selectable_label(f == main, crate::localization::text(f.label())).clicked() && f != main {
                    let _ = io_run(app, ui.ctx(), "setup.main_format", json!({"format": f.label()}));
                }
            }
        });
        format.response.labelled_by(main_label.id);
        ui.label(egui::RichText::new(crate::localized_format!("{n} ch", n = main.channels())).small());
    });
}

/// The device's default input paths, as Pro Tools' Input page lists them for an interface
/// (Reference Guide, "Default I/O Settings", printed p. 58; "Default Path Names", p. 83): a stereo
/// path for each pair (In 1-2, In 3-4 …, a mono one for an odd last input), each with its mono
/// inputs (In 1 … In N). They come from the device, so they are always there and need no saving;
/// track input selectors offer them by these names. With no input device known, the first eight.
fn default_input_paths(ui: &mut egui::Ui, channels: usize) {
    let channels = if channels == 0 { 8 } else { channels };
    ui.separator();
    ui.strong(crate::localization::text("Default paths"));
    ui.label(egui::RichText::new(crate::localized_format!("Mono: In 1 to In {n}", n = channels)).small());
    egui::ScrollArea::vertical().id_salt("default_inputs").max_height(140.0).show(ui, |ui| {
        egui::Grid::new("default_input_paths").striped(true).show(ui, |ui| {
            for first in (1..=channels).step_by(2) {
                let (name, format, range) = if first < channels {
                    (crate::localized_format!("In {}-{}", first, first + 1), "Stereo", format!("{}–{}", first, first + 1))
                } else {
                    (crate::localized_format!("In {}", first), "Mono", first.to_string())
                };
                ui.label(name);
                ui.label(crate::localization::text(format));
                ui.label(range);
                ui.end_row();
            }
        });
    });
}

fn physical_paths(app: &mut SoundApp, ui: &mut egui::Ui, input: bool, channels: usize) {
    use soundcraft_model::ChannelFormat;
    let session = app.engine.session();
    let paths: Vec<_> = if input {
        session.inputs.iter().map(|p| (p.name.clone(), p.first_channel, p.format)).collect()
    } else {
        session.outputs.iter().map(|p| (p.name.clone(), p.first_channel, p.format)).collect()
    };
    let direction = if input { "input" } else { "output" };
    let (new_path, default) = ui
        .horizontal(|ui| {
            let new_path = ui.button(crate::localization::text(if input { "New Input" } else { "New Output" })).clicked();
            // Pro Tools' Default (Reference Guide, printed p. 58 and 82–83): delete the paths not in
            // use, restore default names, and make a path for every pair of the device's outputs
            // (the default inputs are always there, see `default_input_paths`).
            let tip = if input {
                "Restore the default input paths of the current device"
            } else {
                "Restore the default output paths of the current device"
            };
            let default = ui.button(crate::localization::text("Default")).on_hover_text(crate::localization::text(tip)).clicked();
            (new_path, default)
        })
        .inner;
    if default {
        let args = if input { json!({"action": "default_inputs"}) } else { json!({"action": "default_outputs", "channels": channels}) };
        let _ = io_run(app, ui.ctx(), "setup.io", args);
    }
    if new_path {
        let prefix = if input { "Input" } else { "Output" };
        // Path and bus names share one namespace (a route names either).
        let busses = &app.engine.session().busses;
        let taken = |name: &str| {
            paths.iter().any(|(path, _, _)| path.eq_ignore_ascii_case(name)) || busses.iter().any(|bus| bus.name.eq_ignore_ascii_case(name))
        };
        let name = (1..=paths.len() + busses.len() + 1).map(|index| format!("{prefix} {index}")).find(|name| !taken(name));
        if let Some(name) = name {
            let first = (0..channels)
                .find(|channel| {
                    !paths.iter().any(|(_, first, format)| {
                        let first = usize::from(*first);
                        (first..first + format.channels()).contains(channel)
                    })
                })
                .unwrap_or(0);
            let _ = io_run(
                app,
                ui.ctx(),
                "setup.io",
                json!({"action": format!("create_{direction}"), "name": name, "format": "mono", "first_channel": first}),
            );
        }
    }
    egui::ScrollArea::vertical().id_salt(direction).max_height(300.0).show(ui, |ui| {
        egui::Grid::new(("io_mapping", direction)).striped(true).show(ui, |ui| {
            ui.strong(crate::localization::text("Path"));
            let format_label = ui.strong(crate::localization::text("Format"));
            let channel_label = ui.strong(crate::localization::text("First channel"));
            ui.label("");
            ui.end_row();
            for (index, (path_name, first_channel, path_format)) in paths.iter().enumerate() {
                let main = !input && index == 0;
                // The path's name as of this frame's commands: a rename below changes it.
                let mut row_name = path_name.clone();
                ui.push_id(index, |ui| {
                    let id = ui.scope_id().with((direction, path_name));
                    let mut name: String = ui.ctx().memory(|memory| memory.data.get_temp(id)).unwrap_or_else(|| path_name.clone());
                    let field = ui.add_sized([155.0, ui.spacing().interact_size.y], egui::TextEdit::singleline(&mut name));
                    let edit = crate::widgets::named_text_field(
                        field,
                        crate::localization::text(if input { "Input path name" } else { "Output path name" }),
                    );
                    if edit.lost_focus() && name != row_name {
                        if io_run(app, ui.ctx(), "setup.io", json!({"action": format!("rename_{direction}"), "name": row_name, "new_name": name}))
                            .is_ok()
                        {
                            row_name = name.trim().to_string();
                        }
                        ui.data_mut(|data| data.remove::<String>(id));
                    } else if edit.has_focus() || edit.changed() {
                        // Keep what was typed: egui reports no focus while the window is in the
                        // background, yet the field still takes keys sent to it.
                        ui.data_mut(|data| data.insert_temp(id, name));
                    }
                });
                let mut format = *path_format;
                if main {
                    format = app.engine.session().main_format();
                    ui.label(crate::localization::text(format.label()));
                } else {
                    let options =
                        egui::ComboBox::from_id_salt((direction, index)).selected_text(crate::localization::text(format.label())).show_ui(ui, |ui| {
                            for option in ChannelFormat::ALL.into_iter().filter(|option| (1..=16).contains(&option.channels())) {
                                ui.selectable_value(&mut format, option, crate::localization::text(option.label()));
                            }
                        });
                    options.response.labelled_by(format_label.id);
                }
                let mut first = usize::from(*first_channel) + 1;
                let max_first = if channels == 0 { 1024 } else { channels.saturating_sub(format.channels()).saturating_add(1) };
                let upper = max_first.max(first);
                let channel = ui.add(egui::DragValue::new(&mut first).range(1..=upper).update_while_editing(false)).labelled_by(channel_label.id);
                if (channel.changed() || (!main && format != *path_format)) && first > 0 {
                    let mut args = json!({"action": format!("set_{direction}"), "name": row_name, "first_channel": first - 1});
                    if !main {
                        args["format"] = json!(format.label());
                    }
                    let _ = io_run(app, ui.ctx(), "setup.io", args);
                }
                ui.horizontal(|ui| {
                    if channels > 0 && first - 1 + format.channels() > channels && (!main || first > 1) {
                        ui.label(crate::localization::text(if main { "Playing from channel 1" } else { "Unavailable" }));
                    }
                    if !main && ui.small_button(crate::localization::text("Delete")).clicked() {
                        let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": format!("delete_{direction}"), "name": row_name}));
                    }
                });
                ui.end_row();
            }
        });
    });
}

/// Id of the I/O Setup's last refusal.
fn io_error_id() -> egui::Id {
    egui::Id::unique("io_setup_error")
}

/// Run an I/O Setup edit. A refusal is said in the window until an edit succeeds, and in the
/// status line, without the command's name: Pro Tools tells you in the I/O Setup what to correct
/// (Reference Guide, printed p. 55, 77 and 87).
fn io_run(app: &mut SoundApp, ctx: &egui::Context, id: &str, args: Value) -> Result<Value, String> {
    let result = app.run(id, args);
    match &result {
        Ok(_) => ctx.data_mut(|data| data.remove::<String>(io_error_id())),
        Err(error) => {
            let text = crate::localization::error_text(plain_error(error));
            app.ui.status = text.clone();
            ctx.data_mut(|data| data.insert_temp(io_error_id(), text));
        }
    }
    result
}

/// `error` without the "bad parameters for `command`: " that names the command.
fn plain_error(error: &str) -> &str {
    error.strip_prefix("bad parameters for `").and_then(|rest| rest.split_once("`: ")).map_or(error, |(_, why)| why)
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
mod io_setup_tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};

    #[test]
    fn input_tab_creates_a_named_path_in_the_existing_setup_window() {
        let _palette = crate::theme::lock_test_palette();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.show_io_setup = true;
        let mut initialized = false;
        let mut h = Harness::builder().with_size(egui::vec2(800.0, 520.0)).with_max_steps(24).build_ui_state(
            move |ui, app: &mut SoundApp| {
                if !initialized {
                    crate::fonts::install(ui.ctx(), true);
                    crate::theme::apply(ui.ctx(), false);
                    initialized = true;
                }
                io_setup(app, ui.ctx());
            },
            app,
        );
        h.run();
        h.get_by_label("New Input").click();
        h.run();
        assert_eq!(h.state().engine.session().inputs[0].name, "Input 1");
        h.get_by_label("Outputs").click();
        h.run();
        assert!(h.query_by_label("New Output").is_some());
        assert!(h.query_by_label("New Input").is_none());
    }
}
