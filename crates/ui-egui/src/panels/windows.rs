//! Secondary floating windows (Window menu).

use crate::controls::EditorUi as _;
use crate::theme::{Tokens, mono};
use crate::{RECORD_OFFSET_LIMIT, SoundApp};
use egui::{Color32, Sense, vec2};
use serde_json::{Value, json};
use soundcraft_model::{AutomationMode, ClipContent, SESSION_EXTENSION};
use soundcraft_playback::AudioConfig;
use soundcraft_playback::devices::{AudioSystem, DeviceInfo, open_name, telling_name};
use std::sync::{Arc, OnceLock};

pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    audio_health(app, ctx);
    automation(app, ctx);
    super::color_palette::show(app, ctx);
    disk_usage(app, ctx);
    system_usage(app, ctx);
    super::tuner::show(app, ctx);
    task_manager(app, ctx);
    metadata(app, ctx);
    event_list(app, ctx);
    midi_keyboard(app, ctx);
    workspace(app, ctx);
    configurations(app, ctx);
    playback_engine(app, ctx);
    io_setup(app, ctx);
    super::io_listen_paths::listen_level(app, ctx);
    shortcuts_window(app, ctx);
    clip_effects(app, ctx);
}

fn audio_health(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_audio_health;
    win(ctx, &mut open, "Session Audio Health", vec2(620.0, 360.0), |ui| {
        #[cfg(any(unix, windows))]
        egui::ScrollArea::vertical().id_salt("missing_files").max_height(105.0).show(ui, |ui| {
            let session = app.engine.session();
            for src in session.sources.iter().filter(|x| x.media_identity.is_none() && !session.pool.contains(x.id)) {
                ui.horizontal(|ui| {
                    if ui.action(crate::localization::text("Relink Audio…")).clicked() {
                        app.dialogs.set(crate::dialogs::Dialog::RelinkAudio {
                            source: src.id,
                            name: format!("{} — {}", src.name, src.path),
                            path: String::new(),
                            confirmed: false,
                            error: String::new(),
                        });
                    }
                    ui.add(crate::controls::report_text(format!("{} — {}", src.name, src.path)));
                });
            }
        });
        let refresh = ui.action(crate::localization::text("Refresh Report")).clicked();
        if app.audio_health_report.is_none() || refresh {
            app.audio_health_report = Some(app.engine.execute("session.audio_health", &json!({})).map_err(|error| error.to_string()));
        }
        let Some(result) = &app.audio_health_report else { return };
        match result {
            Ok(report) => {
                ui.add(crate::controls::report_text(crate::localized_format!(
                    "{} audio clips checked · {} issues",
                    report["audio_clips"],
                    report["issue_count"]
                )));
                ui.add(crate::controls::report_text(match report["active_audio_end_seconds"].as_f64() {
                    Some(seconds) => crate::localized_format!("Active audio ends at {seconds:.2} seconds", seconds = seconds),
                    None => crate::localization::text("Active audio end time is unknown (invalid session sample rate)").to_owned(),
                }));
                ui.caption(crate::localization::text("Includes alternate takes and muted clips. Refresh after editing."));
                ui.rule();
                if report["healthy"] == true {
                    ui.add(crate::controls::report_text(crate::localization::text("All audio clips have loaded media within source bounds.")));
                }
                egui::ScrollArea::vertical().max_height(260.0).show(ui, |ui| {
                    if let Some(issues) = report["issues"].as_array() {
                        for issue in issues {
                            ui.group(|ui| {
                                let text = |key: &str| issue[key].as_str().unwrap_or("");
                                ui.add(crate::controls::report_text(crate::localized_format!(
                                    "{} / {} / {}{}",
                                    text("track"),
                                    text("playlist"),
                                    text("clip"),
                                    if issue["active"] == true { "" } else { crate::localization::text(" (alternate playlist)") }
                                )));
                                ui.add(crate::controls::report_text(crate::localization::text(text("message"))));
                                if let Some(path) = issue["path"].as_str() {
                                    ui.add(crate::controls::report_text(path));
                                }
                            });
                        }
                    }
                });
                ui.rule();
                ui.caption(crate::localization::text("Checks loaded media only, not files on disk, signal levels, plugins or routing."));
            }
            Err(error) => {
                ui.add(crate::controls::report_text(crate::localization::error_text(&error.to_string())));
            }
        }
    });
    app.ui.show_audio_health = open;
    if !open {
        app.audio_health_report = None;
    }
}

/// A tool window: an OS window of its own where dialogs are (`os_dialog`), modeless, otherwise an egui window.
/// Returns whether a text field in the front window is still being edited.
pub(super) fn win(ctx: &egui::Context, open: &mut bool, title: &str, size: egui::Vec2, mut body: impl FnMut(&mut egui::Ui)) -> bool {
    if !*open {
        return false;
    }
    // The title is translated for display, but the id keeps the English source so a language
    // switch does not move or resize the window.
    let window = egui::Window::new(crate::localization::text(title)).id(egui::Id::unique(title)).default_size(size);
    let mut editing = false;
    crate::os_dialog::tool(ctx, window, open, title, crate::os_dialog::Size::Free(size, egui::Vec2::ZERO), |ui| {
        body(ui);
        editing = ui.input(|i| i.focused && i.viewport().visible() != Some(false)) && ui.ctx().text_edit_focused();
    });
    *open && editing
}

fn scroll_win(ctx: &egui::Context, open: &mut bool, title: &str, id: egui::Id, size: egui::Vec2, body: impl FnOnce(&mut egui::Ui)) {
    if !*open {
        return;
    }
    egui::Window::new(crate::localization::text(title)).id(id).open(open).default_size(size).vscroll(true).show(ctx, body);
}

fn automation(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_automation;
    win(ctx, &mut open, "Automation", vec2(260.0, 260.0), |ui| {
        ui.caption(crate::localization::text("Write automation for the selected tracks:"));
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
                if ui.action(crate::localization::text(m.label())).clicked() {
                    let ids: Vec<u64> = tracks.iter().map(|t| t.0).collect();
                    let _ = app.run("mix.automation_mode", json!({"tracks": ids, "mode": m.label()}));
                }
            }
        });
        ui.rule();
        ui.caption(crate::localization::text("Enabled parameters"));
        for f in ["volume", "pan", "mute", "send level", "send pan", "send mute", "plugin"] {
            let id = format!("automation.enable.{}", f.replace(' ', "_"));
            let mut on = !app.engine.session().edit.flag(&format!("{id}.off"));
            if crate::widgets::checkbox(ui, &mut on, f).changed() {
                app.engine.session_mut().edit.set_flag(&format!("{id}.off"), !on);
            }
        }
        ui.rule();
        if ui.action(crate::localization::text("Write to Current")).clicked() {
            let _ = app.run("automation.write_to_current", json!({}));
        }
        if ui.action(crate::localization::text("Thin All")).clicked() {
            let _ = app.run("automation.thin_all", json!({}));
        }
    });
    app.ui.show_automation = open;
}

fn disk_usage(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_disk_usage;
    win(ctx, &mut open, "Disk Usage", vec2(360.0, 160.0), |ui| {
        let s = app.engine.session();
        let bytes: u64 = s.sources.iter().map(|x| x.frames * u64::from(x.channels) * 4).sum();
        ui.add(crate::controls::report_text(crate::localized_format!(
            "Session media: {} files, {:.1} MB in memory (32-bit float)",
            s.sources.len(),
            bytes as f64 / 1_048_576.0
        )));
        let per_min = f64::from(s.sample_rate.hz()) * 60.0 * 3.0 / 1_048_576.0;
        ui.add(crate::controls::report_text(crate::localized_format!(
            "Recording at 24-bit uses {per_min:.1} MB per mono track-minute",
            per_min = per_min
        )));
        if let Some(p) = &app.engine.path {
            ui.add(crate::controls::report_text(crate::localized_format!("Session file: {p}", p = p)));
        }
    });
    app.ui.show_disk_usage = open;
}

fn system_usage(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_system_usage;
    win(ctx, &mut open, "System Usage", vec2(320.0, 260.0), |ui| {
        let t = Tokens::current();
        // The figures change without input: look again when the memory sampler has a new reading.
        ui.ctx().request_repaint_after(crate::system_usage::SAMPLE_EVERY);
        ui.add(crate::controls::report_text(crate::localized_format!("UI frame time: {:.1} ms", app.frame_ms)));
        crate::widgets::checkbox(ui, &mut app.ui.show_frame_time, crate::localization::text("Show frame time in the status bar"));
        ui.add(crate::controls::report_text(crate::localized_format!(
            "Audio: {}",
            app.player().map_or_else(
                || crate::localization::text("No engine").to_owned(),
                |p| crate::localized_format!("{} @ {} Hz", p.device_name, p.device_rate)
            )
        )));
        let load = app.player.as_ref().map(|p| p.audio_load()).unwrap_or_default();
        if load.measured {
            ui.add(crate::controls::report_text(crate::localized_format!("Audio load: {} of {:.1} ms", load_pct(load.average), load.buffer_ms)));
            let overload = load.peak > 1.0 || load.late > 0;
            let peak = if load.peak.is_finite() { load.peak.clamp(0.0, 1.0) } else { 0.0 };
            // Beside the bar, not on it: text over the fill cannot read against both the fill and the track.
            // The bar is linked to the label so it keeps the label as its accessible name.
            let peak_label = ui.add(crate::controls::report_text(crate::localized_format!("peak {}", load_pct(load.peak))));
            let mut bar = egui::ProgressBar::new(peak);
            if overload {
                bar = bar.fill(t.meter_red);
            }
            ui.add(bar).labelled_by(peak_label.id);
            let late = crate::localized_format!("Late callbacks (dropouts): {} · worst {}", load.late, load_pct(load.worst));
            ui.add(crate::controls::report_text(if load.late > 0 {
                egui::RichText::new(late).color(t.meter_red)
            } else {
                egui::RichText::new(late)
            }));
            let xruns = match load.xruns {
                Some(n) => crate::localized_format!("Device dropouts (xruns): {}", n),
                None => crate::localization::text("Device dropouts (xruns): not reported by this audio system").to_owned(),
            };
            ui.add(crate::controls::report_text(if load.xruns.is_some_and(|n| n > 0) {
                egui::RichText::new(xruns).color(t.meter_red)
            } else {
                egui::RichText::new(xruns)
            }));
            if ui.compact_action(crate::localization::text("Reset")).clicked() {
                let _ = app.run("ui.audio_load", json!({"reset": true}));
            }
        } else {
            let why = unmeasured_why(app.player.as_ref().map(|p| p.silent), cfg!(target_arch = "wasm32"));
            ui.add(crate::controls::report_text(crate::localized_format!("Audio load: not measured ({why})", why = crate::localization::text(why))));
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
        let plugins = active_plugin_instances(app.engine.session());
        ui.add(crate::controls::report_text(crate::localized_format!("Active plugin instances: {plugins}", plugins = plugins)));
        ui.add(crate::controls::report_text(crate::localized_format!("Tracks: {}", app.engine.session().tracks.len())));
        ui.add(crate::controls::report_text(crate::localized_format!("Undo steps: {}", app.engine.undo_history().len())));
        let u = crate::system_usage::usage(app.engine.session(), app.engine.disk_trouble_at_open());
        use crate::system_usage::mib;
        let process =
            u.process_bytes.map_or_else(|| crate::localization::text("not reported").to_string(), |b| crate::localized_format!("{:.0} MB", mib(b)));
        ui.add(crate::controls::report_text(crate::localized_format!(
            "Memory: SoundCraft {}; session audio in memory {:.1} MB; disk read-ahead {:.1} MB",
            process,
            mib(u.audio_bytes),
            mib(u.disk_cache_bytes)
        )));
        let late = u.late_samples > 0 || u.failed_reads > 0;
        let disk = crate::localized_format!(
            "Disk: {} files played from disk; {} samples read late, {} reads failed",
            u.streamed_files,
            u.late_samples,
            u.failed_reads
        );
        let disk = if late { egui::RichText::new(disk).color(ui.visuals().warn_fg_color) } else { egui::RichText::new(disk) };
        ui.add(crate::controls::report_text(disk));
    });
    app.ui.show_system_usage = open;
}

/// Why System Usage has no audio load to show. `player` is the running player's silent flag, if
/// any. On the web the callback is never timed, so waiting for one would never end.
fn unmeasured_why(player: Option<bool>, web: bool) -> &'static str {
    match player {
        None => "no playback engine running",
        Some(true) => "no audio device",
        Some(false) if web => "not measured in the browser",
        Some(false) => "waiting for the first device callback",
    }
}

/// One decimal place below 10%, so a healthy 0.4% load is not rounded to 0%. The number takes the
/// active language's decimal separator.
fn load_pct(load: f32) -> String {
    let pct = if load.is_finite() { load * 100.0 } else { 0.0 };
    let number = if pct.abs() < 10.0 { format!("{pct:.1}") } else { format!("{pct:.0}") };
    format!("{}%", crate::localization::current_language().localize_decimal(&number))
}

/// The plugins a session runs: every insert, plus each instrument track's hosted or built-in
/// instrument, which runs as a plugin too.
fn active_plugin_instances(session: &soundcraft_model::Session) -> usize {
    session.tracks.iter().map(|t| t.mixer.inserts.iter().flatten().count() + usize::from(t.instrument.is_some())).sum()
}

fn task_manager(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_task_manager;
    win(ctx, &mut open, "Task Manager", vec2(320.0, 120.0), |ui| {
        match (&app.bounce, &app.freeze, app.work.progress()) {
            (_, Some((job, _)), _) => {
                ui.caption(crate::localized_format!("Freezing {name}", name = job.track_name()));
                ui.progress(job.progress());
            }
            (Some(b), None, _) => {
                let progress = crate::bounce::progress(app);
                ui.add(crate::controls::report_text(crate::localized_format!("Bouncing {} ({:.0}%)", b.path().display(), progress * 100.0)));
                ui.progress(progress);
            }
            (None, None, Some((name, progress))) => {
                ui.add(crate::controls::report_text(format!("{name} ({:.0}%)", progress * 100.0)));
                ui.progress(progress);
            }
            (None, None, None) => {
                ui.caption(crate::localization::text("No background tasks are running."));
            }
        }
        ui.caption(
            egui::RichText::new(crate::localization::text(
                "Bounce Mix and long edits show their progress. Other renders finish before the window answers again.",
            ))
            .small()
            .color(Tokens::current().text_dim),
        );
    });
    app.ui.show_task_manager = open;
}

fn metadata(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_metadata;
    let editing = win(ctx, &mut open, "Metadata Inspector", vec2(380.0, 260.0), |ui| {
        let s = app.engine.session();
        ui.add(crate::controls::report_text(egui::RichText::new(&s.name).strong()));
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
                ui.caption(crate::localization::text(k));
                ui.add(crate::controls::report_text(v));
                ui.end_row();
            }
        });
        ui.rule();
        let mut c = s.comments.clone();
        let label = ui.caption(crate::localization::text("Session comments"));
        if ui.text_edit_multiline(&mut c).labelled_by(label.id).changed() {
            let _ = app.engine.execute_merged("session.comments", &json!({"comments": c}), "session_comments");
        }
    });
    app.wants_keyboard |= editing;
    app.ui.show_metadata = open;
}

/// The MIDI Event List's title in English, which is also its id.
pub(crate) const EVENT_LIST: &str = "MIDI Event List";

/// Action collected from the virtualized MIDI Event List while borrowing the clip's notes.
enum EventListAction {
    EditVelocity { index: usize, velocity: i64 },
    EndMerge { index: usize },
    Delete { index: usize },
}

/// Fixed-width cell for virtualized table rows.
fn fixed_cell<R>(ui: &mut egui::Ui, width: f32, height: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(width);
        ui.set_max_width(width);
        add(ui)
    })
    .inner
}

/// MIDI Event List for the target clip: velocity is editable, start/pitch/length are read-only, and notes can be
/// deleted.
fn event_list(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_event_list;
    let editing = win(ctx, &mut open, EVENT_LIST, vec2(420.0, 360.0), |ui| {
        let Some(cid) = crate::midi_editor::show_selected_clip(app) else {
            ui.caption(crate::localization::text("Select a MIDI clip."));
            return;
        };
        // While the editor stays on another clip, its notes keep their selection.
        if !app.ui.show_midi_editor || crate::midi_editor::target_clip(app) == Some(cid) {
            app.midi.switch_clip(cid);
        }
        let mut actions = Vec::new();
        {
            let notes = match app.engine.session().find_clip(cid) {
                Some((_, clip)) => match &clip.content {
                    ClipContent::Midi { sequence } => sequence.notes.as_slice(),
                    _ => &[],
                },
                None => &[],
            };
            let measure =
                |text: egui::WidgetText| text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x;
            let header_w = |label: &str| measure(egui::RichText::new(crate::localization::text(label)).strong().into());
            let mono_digit = ui.fonts_mut(|f| f.glyph_width(&mono(11.0), '0'));
            let col_start = header_w("Start (ticks)").max(mono_digit * 10.0) + 4.0;
            let col_note = header_w("Note").max(measure("C#-1".into()) + 8.0);
            let col_vel = header_w("Vel").max(ui.spacing().interact_size.x + 12.0);
            let col_len = header_w("Length").max(mono_digit * 8.0) + 4.0;
            let close = crate::widgets::close_button_size(ui);
            let col_del = close.x.max(ui.spacing().interact_size.y) + 4.0;
            let cols = [col_start, col_note, col_vel, col_len, col_del];
            let row_height = close.y.max(ui.spacing().interact_size.y).max(ui.text_style_height(&egui::TextStyle::Body) + 4.0);
            ui.horizontal(|ui| {
                for (h, w) in ["Start (ticks)", "Note", "Vel", "Length", ""].into_iter().zip(cols) {
                    fixed_cell(ui, w, row_height, |ui| {
                        ui.caption(egui::RichText::new(crate::localization::text(h)).strong());
                    });
                }
            });
            ui.rule();
            let area = egui::ScrollArea::vertical().id_salt("evl_rows");
            crate::widgets::long_list(ui, area, row_height, notes.len(), |ui, i| {
                let n = &notes[i];
                let mut focused = false;
                ui.push_id(i, |ui| {
                    let bg = (i % 2 == 1).then(|| ui.painter().add(egui::Shape::Noop));
                    let row = ui.horizontal(|ui| {
                        fixed_cell(ui, col_start, row_height, |ui| {
                            ui.add(crate::controls::report_text(egui::RichText::new(n.start.to_string()).font(mono(11.0))));
                        });
                        fixed_cell(ui, col_note, row_height, |ui| {
                            ui.add(crate::controls::report_text(soundcraft_midi::note_name(n.pitch)));
                        });
                        fixed_cell(ui, col_vel, row_height, |ui| {
                            let mut v = i64::from(n.velocity);
                            let velocity = ui
                                .add(crate::widgets::value_box(egui::DragValue::new(&mut v)).range(1..=127))
                                .accessible_name(crate::localization::text("Note velocity"));
                            focused |= crate::widgets::follow_focus(&velocity)
                                || velocity.dragged()
                                || velocity.drag_stopped()
                                || velocity.is_pointer_button_down_on();
                            if velocity.changed() {
                                actions.push(EventListAction::EditVelocity { index: i, velocity: v });
                            }
                            // Selecting typed text with the mouse is a drag too, but not the end of the edit. The step of
                            // something else, such as an automation pass, goes on.
                            let ended = velocity.lost_focus() || (velocity.drag_stopped() && !velocity.has_focus());
                            if ended {
                                actions.push(EventListAction::EndMerge { index: i });
                            }
                        });
                        fixed_cell(ui, col_len, row_height, |ui| {
                            ui.add(crate::controls::report_text(n.length.to_string()));
                        });
                        fixed_cell(ui, col_del, row_height, |ui| {
                            let delete = crate::widgets::close_button(ui, "Delete note");
                            focused |= crate::widgets::follow_focus(&delete);
                            if delete.clicked() {
                                actions.push(EventListAction::Delete { index: i });
                            }
                        });
                    });
                    if let Some(bg) = bg {
                        ui.painter().set(bg, egui::Shape::rect_filled(row.response.rect, 0.0, ui.visuals().faint_bg_color));
                    }
                });
                focused
            });
        }
        for action in actions {
            match action {
                EventListAction::EditVelocity { index, velocity } => {
                    let step = format!("event_velocity:{}:{index}", cid.0);
                    let params = json!({"clip": cid.0, "index": index, "velocity": velocity});
                    let _ = app.engine.execute_merged("midi.note_edit", &params, &step);
                }
                EventListAction::EndMerge { index } => {
                    let step = format!("event_velocity:{}:{index}", cid.0);
                    if app.engine.merge_key() == Some(step.as_str()) {
                        app.engine.end_merge();
                    }
                }
                EventListAction::Delete { index } => {
                    let _ = app.run("midi.note_delete", json!({"clip": cid.0, "indices": [index]}));
                }
            }
        }
    });
    app.wants_keyboard |= editing;
    app.ui.show_event_list = open;
}

/// The lowest note of the MIDI Keyboard window (48, C2; middle C, 60, is C3) and how many white
/// keys it shows.
const KEYBOARD_BASE: u8 = 48;
const KEYBOARD_WHITES: usize = 28;
/// The highest note of the window (four octaves up from [`KEYBOARD_BASE`]).
const KEYBOARD_TOP: u8 = KEYBOARD_BASE + 47;

fn is_black(note: u8) -> bool {
    matches!(note % 12, 1 | 3 | 6 | 8 | 10)
}

/// Where `note` of the MIDI Keyboard window is drawn in `r`: a white key the full height, a black
/// key over the white keys, between the white key below it and the one above.
fn keyboard_key_rect(r: egui::Rect, note: u8) -> egui::Rect {
    let w = r.width() / KEYBOARD_WHITES as f32;
    let whites_below = (KEYBOARD_BASE..note).filter(|n| !is_black(*n)).count() as f32;
    if is_black(note) {
        egui::Rect::from_min_size(egui::pos2(r.min.x + whites_below * w - w * 0.3, r.min.y), vec2(w * 0.6, r.height() * 0.6))
    } else {
        egui::Rect::from_min_size(egui::pos2(r.min.x + whites_below * w, r.min.y), vec2(w - 1.0, r.height()))
    }
}

/// Whether the transport plays once the requests already waiting for the host have run (a Record
/// starts a pass), as `midi.fret_write` checks before it moves the transport.
fn plays_after_queue(e: &soundcraft_engine::Engine) -> bool {
    use soundcraft_engine::TransportRequest as R;
    e.transport_requests.iter().fold(e.transport.playing, |playing, r| match r {
        R::Play | R::PlayFrom(_) | R::PlaySelection | R::PlayRange(_) | R::AuditionRange(_) | R::HalfSpeed | R::Record(_) | R::RecordInto(..) => true,
        R::Stop | R::CancelTake | R::Pause | R::ResetSession => false,
        R::TogglePlay => !playing,
        _ => playing,
    })
}

/// The key of the MIDI Keyboard window under `pos`, drawn in `r`: a black key where one is (they
/// sit over the white keys), else the white key.
fn keyboard_key_at(r: egui::Rect, pos: egui::Pos2) -> Option<u8> {
    if !r.contains(pos) {
        return None;
    }
    let keys = KEYBOARD_BASE..=KEYBOARD_TOP;
    keys.clone()
        .find(|n| is_black(*n) && keyboard_key_rect(r, *n).contains(pos))
        .or_else(|| keys.into_iter().find(|n| !is_black(*n) && keyboard_key_rect(r, *n).contains(pos)))
}

/// Play `bytes` from the MIDI Keyboard window through the live MIDI path, as a device of its own
/// (#1752): record-enabled and monitored instruments play it, a record pass captures it, MIDI
/// Thru and the input filter apply. Its port is [`KEYBOARD_PORT`], which no device port goes by.
/// The window's keys and `midi.keyboard_send` both play through here.
fn keyboard_send(app: &SoundApp, bytes: [u8; 3]) {
    if let Some(m) = &app.midi_inputs {
        let feed = m.feed();
        feed.receive(feed.ports().assign(KEYBOARD_PORT), &bytes);
    }
}

/// `midi.keyboard_send`: play the MIDI Keyboard window without the GUI, as its keys do.
/// `{"note": 0..=127}` sends a note on at the window's velocity (100, or `"velocity"` 1..=127),
/// and `"on": false` its note off. The window must be open, as it is the MIDI input that plays
/// (`window.midi_keyboard`); closing it ends the notes still held.
pub fn midi_keyboard_command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let note = p.get("note").and_then(Value::as_u64).filter(|n| *n <= 127).ok_or("`note` must be a MIDI note number, 0 to 127")? as u8;
    let on = match p.get("on") {
        None => true,
        Some(v) => v.as_bool().ok_or("`on` must be true or false")?,
    };
    let velocity = match p.get("velocity") {
        None => 100,
        Some(v) => v.as_u64().filter(|v| (1..=127).contains(v)).ok_or("`velocity` must be 1 to 127")? as u8,
    };
    if !app.ui.show_midi_keyboard {
        return Err("the MIDI Keyboard window is closed; open it first with `window.midi_keyboard`".into());
    }
    if app.midi_inputs.is_none() {
        return Err("MIDI input is not available".into());
    }
    keyboard_send(app, if on { [0x90, note, velocity] } else { [0x80, note, 0] });
    Ok(json!({"note": note, "on": on, "velocity": if on { velocity } else { 0 }}))
}

/// The port the MIDI Keyboard window plays through: an id no device port goes by, shown as the
/// window's localized name in the track input menu and selector.
pub(crate) use soundcraft_playback::midi::KEYBOARD_PORT;

/// Where the MIDI Keyboard window keeps the key held down between passes.
fn keyboard_held_id() -> egui::Id {
    egui::Id::unique("midi-keyboard-held")
}

/// The widget of `note` in the MIDI Keyboard window, for its accessibility node and focus.
fn keyboard_key_id(note: u8) -> egui::Id {
    keyboard_held_id().with(("key", note))
}

/// The keys keep the arrows (and Home and End) while focused: they move between keys.
const KEYBOARD_ARROWS: egui::EventFilter = egui::EventFilter { tab: false, horizontal_arrows: true, vertical_arrows: false, escape: false };

/// Let go of the key held down in the MIDI Keyboard window, if any. A tick while the window is
/// hidden runs no UI pass that would see the button come up, so the note ends here instead.
pub(crate) fn release_midi_keyboard(app: &SoundApp, ctx: &egui::Context) {
    if let Some(n) = ctx.data_mut(|d| d.remove_temp::<Option<u8>>(keyboard_held_id())).flatten() {
        keyboard_send(app, [0x80, n, 0]);
    }
}

fn midi_keyboard(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_midi_keyboard;
    // The key held down, so it is let go however the press ends.
    let held_id = keyboard_held_id();
    let mut held: Option<u8> = ctx.data(|d| d.get_temp(held_id)).flatten();
    // Whether `held` is kept from a quick click, to be let go on this pass rather than held down.
    let quick_id = held_id.with("quick");
    let kept = ctx.data(|d| d.get_temp::<bool>(quick_id)).unwrap_or(false);
    let mut quick = false;
    // The key that takes the keyboard focus: the window is one tab stop, the arrows move between keys.
    let current_id = held_id.with("current");
    let mut current: u8 = ctx.data(|d| d.get_temp(current_id)).unwrap_or(60);
    win(ctx, &mut open, "MIDI Keyboard", vec2(640.0, 110.0), |ui| {
        // Clicks and drags only: the keys below take the keyboard focus, one at a time.
        let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width().max(400.0), 80.0), Sense::CLICK | Sense::DRAG);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Group, true, crate::localization::text("MIDI Keyboard keys")));
        // The focused key: the arrows move to the next or previous key, Home and End to the ends.
        let focused = (KEYBOARD_BASE..=KEYBOARD_TOP).find(|n| ui.memory(|m| m.has_focus(keyboard_key_id(*n))));
        if let Some(f) = focused {
            let next = ui.input(|i| {
                if i.key_pressed(egui::Key::Home) {
                    KEYBOARD_BASE
                } else if i.key_pressed(egui::Key::End) {
                    KEYBOARD_TOP
                } else if i.key_pressed(egui::Key::ArrowRight) {
                    f.saturating_add(1).min(KEYBOARD_TOP)
                } else if i.key_pressed(egui::Key::ArrowLeft) {
                    f.saturating_sub(1).max(KEYBOARD_BASE)
                } else {
                    f
                }
            });
            current = next;
            if next == f {
                ui.memory_mut(|m| m.set_focus_lock_filter(keyboard_key_id(f), KEYBOARD_ARROWS));
            } else {
                ui.memory_mut(|m| m.request_focus_with_filter(keyboard_key_id(next), KEYBOARD_ARROWS));
            }
        }
        // Space or Enter on the focused key plays it while held; a press and release within one
        // pass is a quick click. Auto-repeats are not new presses.
        let play_keys = |k: &egui::Key| matches!(k, egui::Key::Space | egui::Key::Enter);
        let typed = focused.is_some()
            && ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key, pressed: true, repeat: false, .. } if play_keys(key))));
        let typed_down = focused.is_some() && ui.input(|i| i.key_down(egui::Key::Space) || i.key_down(egui::Key::Enter));
        // Play: note on while a key is held (sliding to another key moves the note), note off when
        // it is let go. Only the primary button plays, so a context click sounds nothing.
        let under = resp.interact_pointer_pos().and_then(|q| keyboard_key_at(r, q));
        let down = resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_down());
        let clicked = resp.clicked();
        // A screen reader's click on a key plays it as a quick click.
        let reader_click = (KEYBOARD_BASE..=KEYBOARD_TOP)
            .find(|n| ui.input(|i| i.has_accesskit_action_request(keyboard_key_id(*n), egui::accesskit::Action::Click)));
        let mut now = if down {
            under
        } else if typed_down {
            focused
        } else {
            None
        };
        // A press and release within one pass (a quick click on a slow frame) is a click with the
        // button already up: play the key until the next pass lets it go. A quick click or a
        // press on the next pass replaces the kept note (or plays the same key again).
        let activated = if clicked {
            under
        } else if typed {
            focused
        } else {
            reader_click
        };
        if now.is_none() && (held.is_none() || kept) && activated.is_some() {
            now = activated;
            quick = true;
            ui.ctx().request_repaint();
        }
        if now != held || (kept && now.is_some()) {
            if let Some(n) = held {
                keyboard_send(app, [0x80, n, 0]);
            }
            if let Some(n) = now {
                keyboard_send(app, [0x90, n, 100]);
            }
            held = now;
        }
        // A key played with the mouse is where the keyboard focus lands next.
        if let Some(n) = held.filter(|_| down || clicked) {
            current = n;
        }
        for black in [false, true] {
            for p in (KEYBOARD_BASE..=KEYBOARD_TOP).filter(|p| is_black(*p) == black) {
                let fill = match (black, held == Some(p)) {
                    (false, false) => Color32::from_rgb(235, 235, 235),
                    (false, true) => Color32::from_rgb(170, 200, 235),
                    (true, false) => Color32::from_rgb(20, 20, 20),
                    (true, true) => Color32::from_rgb(60, 90, 130),
                };
                ui.painter().rect_filled(keyboard_key_rect(r, p), 2.0, fill);
            }
        }
        // Each key is a node named after its note, pressed while it sounds. Only the current key
        // is focusable, so Tab stops once at the keys; the pointer still goes to the area above.
        for p in KEYBOARD_BASE..=KEYBOARD_TOP {
            let id = keyboard_key_id(p);
            let sense = if p == current || focused == Some(p) { Sense::FOCUSABLE } else { Sense::hover() };
            let key = ui.interact(keyboard_key_rect(r, p), id, sense);
            key.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, held == Some(p), soundcraft_midi::note_name(p)));
            ui.ctx().accesskit_node_builder(id, |node| node.add_action(egui::accesskit::Action::Click));
            // A screen reader may focus any key: it takes the focus as the arrows would.
            if sense == Sense::hover() && ui.input(|i| i.has_accesskit_action_request(id, egui::accesskit::Action::Focus)) {
                ui.memory_mut(|m| m.request_focus_with_filter(id, KEYBOARD_ARROWS));
                current = p;
            }
            if key.has_focus() {
                ui.painter().rect_stroke(keyboard_key_rect(r, p).shrink(1.0), 2.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
            }
        }
        // Step input: add the note at the insertion point (relative to the clip) and advance. Only
        // while stopped: during playback or a record pass a key only plays along, and must neither
        // edit the clip nor move the running playhead to the next step. A Play or Record a shortcut
        // asked for earlier in this pass counts, as the host runs it before the step's Locate.
        if !app.engine.transport.recording
            && !plays_after_queue(&app.engine)
            && let Some(p) = activated
            && let Some(cid) = crate::midi_editor::selected_clip(app)
        {
            step_input(app, cid, p);
        }
        ui.caption(
            egui::RichText::new(crate::localization::text(
                "Click and hold keys to play the record-enabled or monitored instruments; while stopped, a click also step-enters the note into the selected MIDI clip at the insertion point.",
            ))
            .small(),
        );
    });
    if !open && let Some(n) = held.take() {
        keyboard_send(app, [0x80, n, 0]);
    }
    ctx.data_mut(|d| {
        d.insert_temp(held_id, held);
        d.insert_temp(quick_id, quick);
        d.insert_temp(current_id, current);
    });
    app.ui.show_midi_keyboard = open;
}

/// Step input from the MIDI keyboard: add note `pitch` to clip `cid` at the insertion point and move
/// the insertion past it, as an edit of the insertion (during a record pass recording goes on).
pub(crate) fn step_input(app: &mut SoundApp, cid: soundcraft_model::ClipId, pitch: u8) {
    let s = app.engine.session();
    let (clip_start, at) = (s.find_clip(cid).map_or(0, |(_, c)| c.start), s.edit.selection.start);
    let rel = s.tempo.samples_to_ticks(at, s.sample_rate) - s.tempo.samples_to_ticks(clip_start, s.sample_rate);
    let len = soundcraft_time::TICKS_PER_QUARTER / 2;
    let _ = app.run("midi.note_add", json!({"clip": cid.0, "pitch": pitch, "start_ticks": rel.max(0), "length_ticks": len}));
    let s = app.engine.session();
    let next = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(at, s.sample_rate) + len, s.sample_rate);
    app.move_insertion(next);
}

fn workspace(app: &mut SoundApp, ctx: &egui::Context) {
    super::workspace::follow(app);
    let mut open = app.ui.show_workspace;
    if !open {
        return;
    }
    super::workspace::follow_input(app, ctx);
    let shown = egui::Window::new(crate::localization::text("Workspace"))
        .id(super::workspace::window_id())
        .open(&mut open)
        .default_size(vec2(900.0, 500.0))
        .min_width(380.0)
        .show(ctx, |ui| {
            let dir = if app.ui.workspace_dir.is_empty() { crate::dialogs::default_dir() } else { app.ui.workspace_dir.clone() };
            super::workspace::line(ui, |ui| {
                let up = ui.action(crate::localization::text("⬆")).on_hover_text(crate::localization::text("Parent folder"));
                up.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localization::text("Parent folder")));
                super::workspace::up_button(app, &up);
                if up.clicked()
                    && let Some(p) = std::path::Path::new(&dir).parent()
                {
                    super::workspace::go_to(app, p.to_string_lossy().into_owned());
                }
                super::workspace::path_and_search(app, ui, &dir);
            });
            let listing = workspace_entries(ctx, &dir, read_workspace);
            super::workspace::content(app, ui, &dir, listing);
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    app.ui.show_workspace = open;
    if !open {
        // Noted at once: a command may open the window again before it is next drawn.
        super::workspace::after_command(app);
    }
}

/// What the Workspace window lists of a folder: the path and the name of each entry, and whether it is a folder.
/// Names stay paths: a name that is not valid Unicode is shown lossily, and opening it says so.
type WorkspaceEntries = Vec<(std::path::PathBuf, String, bool)>;

/// What one read of a folder found.
#[derive(Clone)]
pub(super) struct WorkspaceListing {
    /// The same `Arc` as in the listing before, where nothing was added, renamed or taken away.
    pub entries: Arc<WorkspaceEntries>,
    /// Why the folder can't be read.
    pub trouble: Option<String>,
    /// When it came in (egui's input time), by which one listing is told from the next.
    pub at: f64,
}

/// What a read of a folder found: its entries, or why it could not be read.
type WorkspaceRead = std::io::Result<WorkspaceEntries>;

/// The folders in `dir`, then the files a session can take in, each by name.
fn read_workspace(dir: &str) -> WorkspaceRead {
    let mut entries = WorkspaceEntries::new();
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
        let ext = path.extension().and_then(std::ffi::OsStr::to_str).unwrap_or("").to_ascii_lowercase();
        if is_dir || craft_audio::DECODE_EXTENSIONS.contains(&ext.as_str()) || ["mid", "midi", SESSION_EXTENSION].contains(&ext.as_str()) {
            entries.push((path, name, is_dir));
        }
    }
    entries.sort_by(|a, b| b.2.cmp(&a.2).then(a.1.to_lowercase().cmp(&b.1.to_lowercase())));
    Ok(entries)
}

/// How long the Workspace window shows a folder as it was read, in seconds, before it reads it again.
const WORKSPACE_TTL: f64 = 2.0;

/// The entries a read found, and why it found none if the folder can't be read.
type FolderRead = (Arc<WorkspaceEntries>, Option<String>);

/// The folder the Workspace window shows, kept between frames.
#[derive(Clone, Default)]
struct WorkspaceFolder {
    dir: String,
    /// What it held when it was last read.
    read: Option<WorkspaceListing>,
    /// The reads that run, of this folder and of those shown before it. Each fills its slot when it is done.
    reading: Vec<(String, Arc<OnceLock<FolderRead>>)>,
    /// The number of the last frame that showed the window.
    frame: u64,
}

/// What the last read of `dir` found; nothing until its first read is done. `read` runs on a thread of its own, when
/// the folder changes or the window opens, and again once [`WORKSPACE_TTL`] has passed since the last read came in, so that
/// a slow drive or a large folder holds up no frame. A folder has one read at a time, however often the window comes back
/// to it.
fn workspace_entries(ctx: &egui::Context, dir: &str, read: impl FnOnce(&str) -> WorkspaceRead + Clone + Send + 'static) -> Option<WorkspaceListing> {
    let id = egui::Id::unique("workspace_folder");
    let (now, frame) = (ctx.input(|i| i.time), ctx.cumulative_frame_nr());
    let mut folder = ctx.data(|d| d.get_temp::<WorkspaceFolder>(id)).unwrap_or_default();
    if folder.dir != dir {
        folder.dir = dir.to_owned();
        folder.read = None;
    }
    // The window was not in the last frame: what is known of the folder may be from long ago.
    let opened = std::mem::replace(&mut folder.frame, frame).saturating_add(1) < frame;
    folder.reading.retain(|(of, slot)| {
        // Looked at once: a read that is done between two looks would be forgotten without being shown.
        let found = slot.get();
        if let Some((entries, trouble)) = found.filter(|_| of == dir) {
            folder.read = Some(WorkspaceListing { entries: Arc::clone(entries), trouble: trouble.clone(), at: now });
        }
        found.is_none()
    });
    let due = opened || folder.read.as_ref().is_none_or(|last| now - last.at > WORKSPACE_TTL);
    if due && folder.reading.iter().all(|(of, _)| of != dir) {
        let slot = Arc::new(OnceLock::new());
        let (filled, dir, repaint) = (Arc::clone(&slot), dir.to_owned(), ctx.clone());
        let last = folder.read.as_ref().map(|last| Arc::clone(&last.entries));
        let work = move || {
            let (entries, trouble) = match read(&dir) {
                Ok(entries) => (entries, None),
                Err(e) => (Vec::new(), Some(e.to_string())),
            };
            // Compared here, off the window's thread: a long list that stayed as it was isn't sorted again.
            let entries = last.filter(|last| **last == entries).unwrap_or_else(|| Arc::new(entries));
            let _ = filled.set((entries, trouble));
            repaint.request_repaint();
        };
        // Without a thread to spare (the browser has none) it is read on this one.
        if std::thread::Builder::new().name("workspace-folder".into()).spawn(work.clone()).is_ok() {
            folder.reading.push((folder.dir.clone(), slot));
        } else {
            // `now` is from before this read, which the time until the next one must not count.
            let began = web_time::Instant::now();
            work();
            let came_in = now + began.elapsed().as_secs_f64();
            folder.read = slot.get().cloned().map(|(entries, trouble)| WorkspaceListing { entries, trouble, at: came_in });
        }
    }
    let listing = folder.read.clone();
    ctx.data_mut(|d| d.insert_temp(id, folder));
    listing
}

/// Window Configurations window: capture the current UI state and restore a saved configuration after validating both
/// dock layouts.
fn configurations(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_configurations;
    win(ctx, &mut open, "Window Configurations", vec2(320.0, 240.0), |ui| {
        if ui.action(crate::localization::text("New Configuration…")).clicked() {
            let n = app.ui.configurations.len() + 1;
            let mut snap = app.ui.clone();
            snap.configurations.clear();
            snap.loopback_profile = None;
            snap.docking_version = crate::docking::LAYOUT_VERSION;
            if let Ok(v) = serde_json::to_value(&snap) {
                app.ui.configurations.push((format!("Configuration {n}"), v));
            }
        }
        ui.rule();
        let list = app.ui.configurations.clone();
        for (i, (name, v)) in list.iter().enumerate() {
            ui.horizontal(|ui| {
                if ui.action(format!("{}  {name}", i + 1)).clicked()
                    && let Err(error) = recall_configuration(app, v)
                {
                    app.ui.say(crate::localized_format!("Window configuration could not be restored: {error}", error = error));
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
    st.custom_look = app.ui.custom_look.clone();
    st.look_id = app.ui.look_id.clone();
    st.kept_look = app.ui.kept_look.clone();
    // Language is a global preference like the theme: recalling a configuration keeps the current one.
    st.language = app.ui.language;
    // What was opened or said since, and the devices in use now, are not part of a window layout.
    st.recent_sessions = app.ui.recent_sessions.clone();
    st.audio = app.ui.audio.clone();
    st.loopback_profile = app.ui.loopback_profile.clone();
    st.midi_inputs_off = app.ui.midi_inputs_off.clone();
    st.workspace_dir = app.ui.workspace_dir.clone();
    st.status = app.ui.status.clone();
    // The status stays, so the record of which Merge Markers warning it is stays with it.
    st.merge_markers_warning = app.ui.merge_markers_warning.clone();
    st.show_preferences = app.ui.show_preferences;
    st.preferences_page = app.ui.preferences_page;
    st.show_unavailable_preferences = app.ui.show_unavailable_preferences;
    st.preferences_window_pos = app.ui.preferences_window_pos;
    st.reduce_visual_effects = app.ui.reduce_visual_effects;
    st.insert_slots = app.ui.insert_slots;
    st.show_frame_time = app.ui.show_frame_time;
    st.plugin_skins = app.ui.plugin_skins.clone();
    st.preset_favorites = app.ui.preset_favorites.clone();
    st.undo_levels = app.ui.undo_levels.clamp(1, 64);
    // The MIDI output ports' bindings and delay compensation belong to this machine, not to a
    // window layout.
    st.midi_sync = app.ui.midi_sync.clone();
    // The record offset and the input offsets calibrate this machine's interface, not a window
    // layout.
    st.record_offset = app.ui.record_offset;
    st.input_offsets = app.ui.input_offsets.clone();
    st.sends_default = app.ui.sends_default;
    st.link_record_play_faders = app.ui.link_record_play_faders;
    st.src_quality = app.ui.src_quality.clone();
    // The audio device choice is a per-machine preference, and the device open now stays open.
    st.audio = app.ui.audio.clone();
    st.loop_record_new_playlists = app.ui.loop_record_new_playlists;
    st.impulse_folder.clone_from(&app.ui.impulse_folder);
    // How the Workspace window plays files is a way of working, not part of a layout.
    st.workspace_volume = app.ui.workspace_volume;
    st.workspace_favorites = app.ui.workspace_favorites.clone();
    st.workspace_loop = app.ui.workspace_loop;
    st.workspace_auto_play = app.ui.workspace_auto_play;
    // The palette's Hold and what it colours aren't saved with a configuration, so recalling one keeps them, as
    // `ui.set` does.
    st.color_palette_hold = app.ui.color_palette_hold;
    st.color_palette_held = app.ui.color_palette_held;
    st.color_palette_target = app.ui.color_palette_target;
    st.color_palette_item = app.ui.color_palette_item;
    // The tuner's reference and input are preferences, and whether it is open isn't saved.
    st.tuner_a4 = app.ui.tuner_a4;
    st.tuner_input = app.ui.tuner_input;
    st.show_tuner = app.ui.show_tuner;
    // The person's shortcuts are a preference like the theme, and an open Keyboard Shortcuts dialog stays open with
    // what Cancel goes back to.
    st.shortcuts = app.ui.shortcuts.clone();
    st.shortcut_sets = app.ui.shortcut_sets.clone();
    st.shortcut_edit = app.ui.shortcut_edit.clone();
    st.show_shortcuts = app.ui.show_shortcuts;
    #[cfg(any(unix, windows))]
    {
        st.media_catalog = app.ui.media_catalog.clone();
    }
    st.show_configurations = true;
    crate::docking::cancel_replaced_state(app, &st);
    app.engine.set_history_limit(st.undo_levels);
    app.ui = st;
    super::workspace::after_command(app);
    app.playback_engine_section = crate::PlaybackEngineSection::Combined;
    app.playback_engine_section_request = None;
    Ok(())
}

/// The audio systems as last enumerated (enumerating probes devices: done when the window opens
/// and on Refresh, not every frame). While the output device has not answered (`blocked`) the audio
/// system may be stuck, and enumerating asks it on the UI thread: the list as last enumerated, else
/// none, until the device has answered.
fn audio_systems(ctx: &egui::Context, app: &SoundApp, refresh: bool, blocked: bool) -> Arc<Vec<AudioSystem>> {
    let id = egui::Id::unique("audio_systems");
    let cached = ctx.data(|d| d.get_temp::<Arc<Vec<AudioSystem>>>(id));
    if blocked {
        return cached.unwrap_or_default();
    }
    if !refresh && let Some(s) = cached {
        return s;
    }
    let s = Arc::new(soundcraft_playback::devices::audio_systems(&systems_in_use(app)));
    ctx.data_mut(|d| d.insert_temp(id, Arc::clone(&s)));
    s
}

/// The audio systems the open output and input run on: the ones their devices were opened on,
/// not the saved choice, which changes without reopening them (`ui.set`, a recalled configuration).
fn systems_in_use(app: &SoundApp) -> Vec<&str> {
    let output = app.player.as_ref().filter(|p| !p.silent).and_then(|p| p.audio_system.as_deref());
    let input = app.recorder.as_ref().and_then(|r| r.audio_system.as_deref());
    output.into_iter().chain(input).collect()
}

/// The open output or input device (its system and name) that the list `systems` holds by name
/// only: what it offers is known since it opened, so the list is to be read again. `None` for any
/// other device, or no device. It reads the list, not the devices, so it is cheap to ask every frame.
fn opened_name_only(app: &SoundApp, systems: &[AudioSystem]) -> Option<(String, String)> {
    let output = app.player.as_ref().filter(|p| !p.silent).and_then(|p| Some((p.audio_system.as_deref()?, p.device_name.as_str(), true)));
    let input = app.recorder.as_ref().and_then(|r| Some((r.audio_system.as_deref()?, r.device_name.as_str(), false)));
    [output, input].into_iter().flatten().find_map(|(system, name, is_output)| {
        systems
            .iter()
            .filter(|s| s.name.eq_ignore_ascii_case(system))
            .flat_map(|s| if is_output { s.outputs.iter() } else { s.inputs.iter() })
            .any(|d| d.name_only && d.name == name)
            .then(|| (system.to_string(), name.to_string()))
    })
}

/// `systems`, read again once when an open device is one the list holds by name only
/// ([`opened_name_only`]): the driver then shows its channels and rates without Refresh, whether
/// it opened on Apply, after a slow open (`await_output`), or for the input. Asked every frame; the
/// listing is taken once per device (a device the list still holds by name only is not listed
/// again each frame), and not while the output has not answered (`blocked`).
fn reread_for_opened(ctx: &egui::Context, app: &SoundApp, systems: Arc<Vec<AudioSystem>>, blocked: bool) -> Arc<Vec<AudioSystem>> {
    let id = egui::Id::unique("audio_systems_reread");
    let Some(key) = opened_name_only(app, &systems) else {
        ctx.data_mut(|d| d.remove_temp::<(String, String)>(id));
        return systems;
    };
    if blocked || ctx.data(|d| d.get_temp::<(String, String)>(id)).as_ref() == Some(&key) {
        return systems;
    }
    ctx.data_mut(|d| d.insert_temp(id, key));
    audio_systems(ctx, app, true, blocked)
}

/// The system whose devices a config's output (or input) picks from: the one that stream opens
/// on, which the command line's `--audio-host` and a chosen system with nothing to open change.
fn chosen_system<'a>(systems: &'a [AudioSystem], cfg: &AudioConfig, output: bool) -> Option<&'a AudioSystem> {
    let forced = soundcraft_playback::host::forced_host();
    soundcraft_playback::devices::effective_system(systems, cfg, forced.as_deref(), output)
}

/// The draft after the devices were listed again. What nobody edited is still the saved choice as
/// the old list read it (`old`), and becomes that choice as the new list reads it (`new`): a name
/// there can be an id now, or the other way round, and must not read as a chosen device. What was
/// edited is kept.
fn refreshed_draft(mut draft: AudioConfig, old: &AudioConfig, new: AudioConfig) -> AudioConfig {
    for (draft, old, new) in
        [(&mut draft.system, &old.system, new.system), (&mut draft.output, &old.output, new.output), (&mut draft.input, &old.input, new.input)]
    {
        if draft == old {
            *draft = new;
        }
    }
    draft
}

/// The window's edits in `draft`, which started from the choice `from`, while that is still the
/// choice in use (`current`), or is kept as `current` since (`kept`: an Apply whose output answered
/// late, see `SoundApp::settle_choice`). `None` when a change made elsewhere took its place.
fn running_draft(
    from: &AudioConfig,
    draft: &AudioConfig,
    current: &AudioConfig,
    kept: Option<&(AudioConfig, AudioConfig)>,
    systems: &[AudioSystem],
) -> Option<AudioConfig> {
    // With the ids of devices that were listed since (the output had not answered before).
    let draft = draft.with_ids(systems);
    if from == current {
        return Some(draft);
    }
    let own = kept.is_some_and(|(applied, kept)| applied == from && kept == current);
    own.then(|| refreshed_draft(draft, &from.with_ids(systems), current.with_ids(systems)))
}

/// What "Default" opens on `sys` when that is none of the devices it lists: PipeWire follows the
/// desktop's default and JACK connects to the system ports. `None` when it opens nothing.
fn default_route(sys: Option<&AudioSystem>, output: bool) -> Option<String> {
    let sys = sys.filter(|s| if output { s.output_route } else { s.input_route })?;
    Some(crate::localization::text(if sys.id == "jack" { "system ports" } else { "system default" }).to_string())
}

/// What the Default entry of a device picker opens. Not always on the system whose devices are
/// listed: a chosen device opens on its own system, and without it the saved one counts.
fn default_entry(systems: &[AudioSystem], draft: &AudioConfig, output: bool) -> String {
    let mut cleared = draft.clone();
    *(if output { &mut cleared.output } else { &mut cleared.input }) = None;
    let sys = chosen_system(systems, &cleared, output);
    let listed = sys.and_then(|s| if output { &s.outputs } else { &s.inputs }.iter().find(|d| d.is_default && d.offered)).map(|d| d.name.clone());
    listed.or_else(|| default_route(sys, output)).unwrap_or_else(|| crate::localization::text("none").to_string())
}

/// The device a config means (by id or name, else the system default).
fn chosen_device<'a>(devices: &'a [DeviceInfo], want: Option<&str>) -> Option<&'a DeviceInfo> {
    want.and_then(|want| soundcraft_playback::devices::listed_as(devices, want)).or_else(|| devices.iter().find(|d| d.is_default))
}

/// The output whose rates and buffer sizes the pickers offer. A JACK server runs everything at one
/// rate and size, so any of its interfaces tells them for Default, which is none of the listed.
fn offering<'a>(sys: &'a AudioSystem, output: Option<&str>) -> Option<&'a DeviceInfo> {
    chosen_device(&sys.outputs, output).or_else(|| sys.outputs.first().filter(|_| sys.id == "jack"))
}

/// Whether an input left at Default opens on the output's device: with an output on ASIO it does
/// (`Player::open_input`), since only one ASIO driver can be loaded at a time. `output` is the
/// system the output opens on.
fn input_default_is_output(output: Option<&AudioSystem>) -> bool {
    output.is_some_and(|s| s.name.eq_ignore_ascii_case("ASIO"))
}

/// The Default entry of a device picker: what Default opens by name ([`default_entry`]), or "same
/// as output" when the default input opens on the output's device.
fn default_device_label(systems: &[AudioSystem], draft: &AudioConfig, output: bool) -> String {
    if !output && input_default_is_output(chosen_system(systems, draft, true)) {
        return crate::localization::text("Default (same as output)").to_string();
    }
    crate::localized_format!("Default ({default})", default = default_entry(systems, draft, output))
}

/// Device picker with a Default entry and what tells the devices apart, labelled for accessibility.
/// `default` names the Default entry (see [`default_device_label`]).
fn device_combo(ui: &mut egui::Ui, id: &str, name: &str, value: &mut Option<String>, devices: &[DeviceInfo], default: &str) {
    // A remembered device that is gone stays visible.
    let shown = match value.as_deref() {
        None => default.to_string(),
        Some(v) => soundcraft_playback::devices::listed_as(devices, v)
            .map_or_else(|| crate::localized_format!("{name} (unavailable)", name = v), |d| telling_name(devices, d)),
    };
    let current = value.clone();
    let combo = crate::controls::Picker::new(id).width(300.0).selected_text(shown).show_ui(ui, |ui| {
        ui.choose(value, None, default);
        for d in devices.iter().filter(|d| d.offered || current.as_deref() == Some(d.id.as_str())) {
            // The name, then what tells it apart from its neighbours. A driver known by name only
            // (ASIO, while another one is open) has nothing of the kind yet.
            let text = if d.detail.is_empty() { d.name.clone() } else { format!("{} ({})", d.name, d.detail) };
            ui.choose(value, Some(d.id.clone()), text).on_hover_text(&d.id);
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
    let combo = crate::controls::Picker::new(id).width(300.0).selected_text(shown).show_ui(ui, |ui| {
        ui.choose(value, None, crate::localization::text("Device default"));
        for v in options {
            ui.choose(value, Some(*v), crate::localized_format!("{v} {unit}", v = v, unit = crate::localization::text(unit)));
        }
    });
    combo.response.accessible_name(crate::localization::text(name));
}

/// The memory all files played from disk share (`setup.disk_cache`), and what they use now.
/// Unlike the device choices above it applies at once.
fn disk_cache_row(app: &mut SoundApp, ui: &mut egui::Ui) {
    const MB: u64 = 1 << 20;
    let size = |mb: u64| {
        if mb.is_multiple_of(1024) { crate::localized_format!("{n} GB", n = mb / 1024) } else { crate::localized_format!("{n} MB", n = mb) }
    };
    let now = soundcraft_mix::stream_cache_limit() / MB;
    let mut limit = now;
    let name = crate::localization::text("Memory for files played from disk");
    ui.horizontal(|ui| {
        ui.caption(name);
        let combo = crate::controls::Picker::new("disk_cache").width(90.0).selected_text(size(now)).show_ui(ui, |ui| {
            for mb in [256, 512, 1024, 2048, 4096, 8192, 16384, 32768] {
                ui.choose(&mut limit, mb, size(mb));
            }
        });
        combo.response.accessible_name(name);
        let used = soundcraft_mix::stream_cache_used().div_ceil(MB);
        ui.add(crate::controls::report_text(crate::localized_format!("{n} MB in use", n = used)));
    });
    if limit != now {
        match app.run("setup.disk_cache", json!({"limit_mb": limit})) {
            Ok(r) => {
                if r["saved"] != true {
                    app.ui.status = crate::localization::text("The memory limit applies until SoundCraft closes. It could not be saved.").to_string();
                }
            }
            Err(e) => app.ui.status = e,
        }
    }
}

/// What a MIDI message is, for the "last received" readout.
fn midi_event_text(e: &soundcraft_mix::LiveMidi) -> String {
    let ch = e.channel() + 1;
    match e.status & 0xF0 {
        0x90 if e.data2 > 0 => crate::localized_format!("note {} on, velocity {}, channel {}", soundcraft_midi::note_name(e.data1), e.data2, ch),
        0x80 | 0x90 => crate::localized_format!("note {} off, channel {}", soundcraft_midi::note_name(e.data1), ch),
        0xA0 => crate::localized_format!("aftertouch {} on note {}, channel {}", e.data2, soundcraft_midi::note_name(e.data1), ch),
        0xB0 => crate::localized_format!("controller {} = {}, channel {}", e.data1, e.data2, ch),
        0xC0 => crate::localized_format!("program {}, channel {}", u16::from(e.data1) + 1, ch),
        0xD0 => crate::localized_format!("aftertouch {}, channel {}", e.data1, ch),
        0xE0 => crate::localized_format!("pitch bend {}, channel {}", (i32::from(e.data2) << 7 | i32::from(e.data1)) - 8192, ch),
        0xF0 if e.status == 0xF0 => crate::localization::text("System Exclusive (SysEx)").to_string(),
        _ => crate::localized_format!("message {}", format!("{:#04x}", e.status)),
    }
}

/// The MIDI inputs of Setup › Playback Engine: every input port with a switch, and on request what
/// arrives from it, to see that a keyboard gets through.
fn midi_inputs(app: &mut SoundApp, ui: &mut egui::Ui) {
    ui.caption(egui::RichText::new(crate::localization::text("MIDI inputs")).strong());
    let Some(m) = &app.midi_inputs else {
        ui.caption(egui::RichText::new(crate::localization::text("No audio engine, so MIDI devices are not opened.")).weak());
        return;
    };
    // A system that does not answer keeps the ports it last listed: they and their switches stay, under the message.
    if let Some(e) = m.error() {
        ui.add(crate::controls::report_text(egui::RichText::new(crate::localization::error_text(e)).color(ui.visuals().warn_fg_color)));
        if m.ports().is_empty() {
            return;
        }
    }
    let ports = m.ports().to_vec();
    if ports.is_empty() {
        ui.caption(egui::RichText::new(crate::localization::text("No MIDI input device found. Plug one in: it shows up here by itself.")).weak());
    }
    // Per port name: whether its debug readout is shown, and the last message seen from it with
    // its number among all devices. Kept as the message, so the text follows a language switch.
    let debug_id = egui::Id::unique("playback-engine-midi-debug");
    let mut debug: std::collections::BTreeMap<String, (bool, Option<(soundcraft_mix::LiveMidi, u32)>)> =
        ui.data(|d| d.get_temp(debug_id)).unwrap_or_default();
    let (count, last) = m.feed().activity();
    let dropped = m.feed().dropped();
    if dropped > 0 {
        ui.add(crate::controls::report_text(
            egui::RichText::new(crate::localized_format!(
                "{} MIDI event(s) arrived faster than they could be played and were dropped; held notes of that device were released.",
                dropped
            ))
            .color(ui.visuals().warn_fg_color),
        ));
    }
    if let Some(e) = last
        && let Some(from) = m.feed().ports().name(e.port)
    {
        debug.entry(from.to_string()).or_default().1 = Some((e, count));
    }
    // A drag across the switches can change several in one frame: apply each of them.
    let mut toggles = Vec::new();
    egui::Grid::new("pe-midi").num_columns(3).show(ui, |ui| {
        for p in &ports {
            let mut on = p.enabled;
            if crate::widgets::checkbox(ui, &mut on, &p.name).on_hover_text(crate::localization::text("Play and record from this device")).changed() {
                toggles.push((p.name.clone(), on));
            }
            match (p.enabled, p.open) {
                (false, _) => ui.caption(egui::RichText::new(crate::localization::text("off")).weak()),
                (true, true) => ui.caption(crate::localization::text("connected")),
                (true, false) => ui.add(crate::controls::report_text(
                    egui::RichText::new(crate::localization::text("could not be opened")).color(ui.visuals().warn_fg_color),
                )),
            };
            let shown = &mut debug.entry(p.name.clone()).or_default().0;
            if ui
                .choice(*shown, crate::localization::text("Test"))
                .on_hover_text(crate::localization::text("Show what arrives from this device"))
                .clicked()
            {
                *shown = !*shown;
            }
            ui.end_row();
        }
    });
    for (name, on) in toggles {
        app.set_midi_input_enabled(&name, on);
    }
    for p in &ports {
        let Some((true, seen)) = debug.get(&p.name) else { continue };
        ui.rule();
        ui.add(crate::controls::report_text(&p.name));
        let yes_no = |b: bool| crate::localization::text(if b { "yes" } else { "no" });
        ui.add(crate::controls::report_text(
            egui::RichText::new(crate::localized_format!("Enabled: {}, open: {}", yes_no(p.enabled), yes_no(p.open))).weak(),
        ));
        ui.add(crate::controls::report_text(
            egui::RichText::new(match seen {
                Some((e, n)) => {
                    crate::localized_format!("Last received: {}", crate::localized_format!("{} (message {} of all devices)", midi_event_text(e), n))
                }
                None => crate::localization::text("Last received: nothing yet").to_string(),
            })
            .weak(),
        ));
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

fn playback_engine_window_id() -> egui::Id {
    egui::Id::unique("playback_engine_window")
}

fn playback_engine_draft_id() -> egui::Id {
    egui::Id::unique("audio_draft")
}

fn playback_engine_replaced_id() -> egui::Id {
    egui::Id::unique("audio_draft_replaced")
}

fn playback_engine_title(section: crate::PlaybackEngineSection) -> &'static str {
    match section {
        crate::PlaybackEngineSection::Hardware => "Hardware",
        crate::PlaybackEngineSection::Combined | crate::PlaybackEngineSection::PlaybackEngine | crate::PlaybackEngineSection::MidiInputs => {
            "Playback Engine"
        }
    }
}

fn playback_engine_scroll_target(section: crate::PlaybackEngineSection) -> crate::PlaybackEngineSection {
    match section {
        crate::PlaybackEngineSection::Combined | crate::PlaybackEngineSection::Hardware => crate::PlaybackEngineSection::Hardware,
        crate::PlaybackEngineSection::PlaybackEngine => crate::PlaybackEngineSection::PlaybackEngine,
        crate::PlaybackEngineSection::MidiInputs => crate::PlaybackEngineSection::MidiInputs,
    }
}

/// Setup › Playback Engine / Hardware: choose the audio system, devices, rate and buffer size.
pub fn playback_engine(app: &mut SoundApp, ctx: &egui::Context) {
    let waiting = app.player().is_some_and(soundcraft_playback::Player::output_pending);
    let systems = app.ui.show_playback_engine.then(|| audio_systems(ctx, app, false, waiting));
    playback_engine_with_systems(app, ctx, systems);
}

fn playback_engine_with_systems(app: &mut SoundApp, ctx: &egui::Context, systems: Option<Arc<Vec<AudioSystem>>>) {
    let mut open = app.ui.show_playback_engine;
    // The window's unapplied edits, with the choice they started from. A choice changed elsewhere
    // (`ui.audio_device`, `setup.playback_engine`) replaces them, so the window never shows, or
    // applies, an earlier choice. A reconnect reopens the same choice and leaves them alone.
    let draft_id = playback_engine_draft_id();
    // Set while the window shows a choice made elsewhere that replaced its unapplied edits.
    let replaced_id = playback_engine_replaced_id();
    if !open {
        // Closed from the menu or by command: unapplied edits and the device list (read afresh on
        // the next open) go, as with the close button.
        clear_replaced_edits_status(app);
        app.playback_engine_section_request = None;
        ctx.data_mut(|d| {
            d.remove_temp::<(AudioConfig, AudioConfig)>(draft_id);
            d.remove_temp::<bool>(replaced_id);
            d.remove_temp::<Arc<Vec<AudioSystem>>>(egui::Id::unique("audio_systems"));
            d.remove_temp::<(String, String)>(egui::Id::unique("audio_systems_reread"));
        });
        return;
    }
    let waiting = app.player().is_some_and(soundcraft_playback::Player::output_pending);
    let systems = systems.unwrap_or_else(|| audio_systems(ctx, app, false, waiting));
    // A device opened since the list was read (by Apply, elsewhere, late, or the input) and held
    // by name only shows what it offers (read again once, not every frame).
    let systems = reread_for_opened(ctx, app, systems, waiting);
    // Preferences from before devices had ids hold names: the draft starts from their ids, and
    // is compared with and reverted to the same thing (a name would read as a missing device).
    let baseline = app.ui.audio.with_ids(&systems);
    // Pro Tools' Playback Engine is modal, so nothing else changes the device under its edits
    // (Reference Guide p. 109). This window is not: a change made elsewhere wins, and when it
    // replaces unapplied edits the window and the status line say so.
    // Used up here, draft or not: a later change between the same two choices is one made elsewhere.
    let kept = app.kept_choice.take();
    let mut draft = match ctx.data(|d| d.get_temp::<(AudioConfig, AudioConfig)>(draft_id)) {
        Some((from, draft)) => running_draft(&from, &draft, &app.ui.audio, kept.as_ref(), &systems).unwrap_or_else(|| {
            if draft != from.with_ids(&systems) && draft != baseline {
                let note = crate::localization::text(REPLACED_EDITS);
                app.ui.say_for_sure(note.to_string());
                ctx.data_mut(|d| d.insert_temp(replaced_id, true));
            }
            baseline.clone()
        }),
        None => baseline.clone(),
    };
    let mut refresh = false;
    let mut apply = false;
    let title = playback_engine_title(app.playback_engine_section);
    scroll_win(ctx, &mut open, title, playback_engine_window_id(), vec2(460.0, 640.0), |ui| {
        // The first pass only measures the window. Scroll once the section headings have their visible positions.
        let scroll_target = if ui.is_visible() { app.playback_engine_section_request.take().map(playback_engine_scroll_target) } else { None };
        let hardware_heading = ui.caption(egui::RichText::new(crate::localization::text("Hardware")).heading());
        if scroll_target == Some(crate::PlaybackEngineSection::Hardware) {
            ui.scroll_to_rect(hardware_heading.rect, Some(egui::Align::Min));
        }
        let t = Tokens::current();
        let def = systems.iter().find(|s| s.is_default).map_or("none".to_string(), |s| s.name.clone());
        let shown = match draft.system.as_deref() {
            None => crate::localized_format!("Default ({default})", default = def),
            Some(id) => systems
                .iter()
                .find(|s| s.id.eq_ignore_ascii_case(id) || s.name.eq_ignore_ascii_case(id))
                .map_or_else(|| crate::localized_format!("{name} (unavailable)", name = id), |s| s.name.clone()),
        };
        egui::Grid::new("pe").num_columns(2).spacing(vec2(12.0, 6.0)).show(ui, |ui| {
            let system_label = ui.caption(crate::localization::text("Audio system"));
            let system = crate::controls::Picker::new("pe-system").width(300.0).selected_text(shown).show_ui(ui, |ui| {
                let before = draft.system.clone();
                ui.choose(&mut draft.system, None, crate::localized_format!("Default ({default})", default = def));
                for s in systems.iter() {
                    ui.choose(&mut draft.system, Some(s.id.clone()), &s.name);
                }
                if draft.system != before {
                    // Device ids belong to a system.
                    draft.output = None;
                    draft.input = None;
                    draft.extra_outputs.clear();
                }
            });
            system.response.labelled_by(system_label.id);
            ui.end_row();
            let (sys, sys_in) = (chosen_system(&systems, &draft, true), chosen_system(&systems, &draft, false));
            ui.caption(crate::localization::text("Output device"));
            let default = default_device_label(&systems, &draft, true);
            device_combo(ui, "pe-out", "Output device", &mut draft.output, sys.map_or(&[][..], |s| &s.outputs), &default);
            ui.end_row();
            if let Some(sys) = sys {
                super::more_outputs::choice(app, ui, &mut draft, &baseline, sys);
            }
            ui.caption(crate::localization::text("Input device"));
            let default = default_device_label(&systems, &draft, false);
            device_combo(ui, "pe-in", "Input device", &mut draft.input, sys_in.map_or(&[][..], |s| &s.inputs), &default);
            ui.end_row();
            let out = sys.and_then(|s| offering(s, draft.output.as_deref()));
            ui.caption(crate::localization::text("Sample rate"));
            number_combo(ui, "pe-rate", "Sample rate", &mut draft.sample_rate, out.map_or(&[][..], |d| &d.sample_rates), "Hz");
            ui.end_row();
        });
        let sys = chosen_system(&systems, &draft, true);
        let out = sys.and_then(|s| offering(s, draft.output.as_deref()));
        ui.rule();
        let playback_heading = ui.caption(egui::RichText::new(crate::localization::text("Playback Engine")).heading());
        if scroll_target == Some(crate::PlaybackEngineSection::PlaybackEngine) {
            ui.scroll_to_rect(playback_heading.rect, Some(egui::Align::Min));
        }
        ui.horizontal(|ui| {
            ui.caption(crate::localization::text("Buffer size"));
            // The combo lists standard power-of-two sizes. The commands keep any integer 16..=8192.
            let session = app.engine.session().sample_rate.hz();
            let wanted = [draft.sample_rate.unwrap_or(session), session];
            let buffers = out
                .map(|d| d.buffer_sizes(d.opening_rate(&wanted).unwrap_or(session)))
                .unwrap_or_else(|| soundcraft_playback::devices::STANDARD_BUFFERS.to_vec());
            number_combo(ui, "pe-buffer", "Buffer size", &mut draft.buffer_size, &buffers, "samples");
        });
        if sys.is_some_and(|s| s.id == "jack") {
            ui.caption(crate::localization::text("JACK sets the sample rate and buffer size for every program. Change them in the JACK server."));
        }
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui.add_enabled_control(!waiting, crate::controls::Action::new(crate::localization::text("Refresh devices"))).clicked() {
                refresh = true;
            }
            let changed = draft != baseline;
            if ui
                .add_enabled_control(changed, crate::controls::Action::new(crate::localization::text("Apply")))
                .on_hover_text(crate::localization::text("Reopen the audio devices with these settings"))
                .clicked()
            {
                apply = true;
            }
            if changed && ui.action(crate::localization::text("Revert")).clicked() {
                draft = baseline.clone();
            }
        });
        if draft != baseline {
            // A new edit: the replaced ones are no longer the news.
            ctx.data_mut(|d| d.remove_temp::<bool>(replaced_id));
            clear_replaced_edits_status(app);
        } else if ctx.data(|d| d.get_temp::<bool>(replaced_id)).unwrap_or(false) {
            ui.add(crate::controls::report_text(egui::RichText::new(crate::localization::text(REPLACED_EDITS)).color(ui.visuals().warn_fg_color)));
        }
        ui.rule();
        egui::Grid::new("pe-state").num_columns(2).show(ui, |ui| {
            ui.caption(crate::localization::text("Output"));
            // A lost output keeps its name, rate and buffer, so the row must not describe it as open.
            let lost = app.player().is_some_and(soundcraft_playback::Player::lost);
            let output = app.player().map_or(crate::localization::text("none").to_string(), |p| {
                let system = p.audio_system.as_deref().unwrap_or_default();
                if lost {
                    let name = open_name(&systems, system, true, &p.device_id, &p.device_name);
                    crate::localized_format!("“{name}” is not running. Use Reconnect audio device.", name = name)
                } else if p.output_pending() {
                    crate::localization::text("device not answering yet (silent clock)").to_string()
                } else if p.silent {
                    crate::localization::text("no device (silent clock)").to_string()
                } else {
                    // On the device default, the size it runs at: on Core Audio not always the size
                    // it started with, so "default" alone would not say what the device does.
                    let buf = match (p.device_buffer, p.device_buffer_running) {
                        (Some(b), _) => crate::localized_format!("{} samples", b),
                        (None, Some(n)) => crate::localized_format!("Device default ({} samples)", n),
                        (None, None) => crate::localization::text("default buffer").to_string(),
                    };
                    // The device, and the audio system it was opened on.
                    let device = format!("{} ({system})", open_name(&systems, system, true, &p.device_id, &p.device_name));
                    crate::localized_format!("{} · {} Hz · {} ch · {}", device, p.device_rate, p.main_device_channels, buf)
                }
            });
            let output = egui::RichText::new(output);
            ui.add(crate::controls::report_text(if lost { output.color(ui.visuals().warn_fg_color) } else { output }));
            ui.end_row();
            super::more_outputs::state(app, ui);
            if let Some(note) = buffer_note(app) {
                ui.caption("");
                ui.add(crate::controls::report_text(egui::RichText::new(buffer_note_text(note)).color(ui.visuals().warn_fg_color)));
                ui.end_row();
            }
            ui.caption(crate::localization::text("Input"));
            ui.add(crate::controls::report_text(app.recorder.as_ref().map_or(
                crate::localization::text("opened on first record or monitor").to_string(),
                |r| {
                    let system = r.audio_system.as_deref().unwrap_or_default();
                    let device = format!("{} ({system})", open_name(&systems, system, false, &r.device_id, &r.device_name));
                    crate::localized_format!("{} · {} Hz · {} ch", device, r.sample_rate, r.channels)
                },
            )));
            ui.end_row();
            if let Some(note) = input_buffer_note(app) {
                ui.caption("");
                ui.add(crate::controls::report_text(egui::RichText::new(buffer_note_text(note)).color(ui.visuals().warn_fg_color)));
                ui.end_row();
            }
            ui.caption(crate::localization::text("Latency"));
            ui.add(crate::controls::report_text(latency_line(app)));
            ui.end_row();
            ui.caption(crate::localization::text("Record offset"));
            ui.horizontal(|ui| {
                let mut offset = app.ui.record_offset;
                let hint = crate::localization::text("Moves recorded takes by this many samples: positive places them later, negative earlier.");
                let field = ui.add(egui::DragValue::new(&mut offset).range(-RECORD_OFFSET_LIMIT..=RECORD_OFFSET_LIMIT)).on_hover_text(hint);
                // Through the command, as `ui.audio_device` and `setup.playback_engine` set it.
                if field.accessible_name(crate::localization::text("Record offset")).changed()
                    && let Err(e) = app.run("ui.audio_device", json!({"record_offset": offset}))
                {
                    app.ui.status = e;
                }
                ui.caption(crate::localization::text("samples"));
            });
            ui.end_row();
            ui.caption(crate::localization::text("Session rate"));
            let sr = app.engine.session().sample_rate.hz();
            let note = app
                .player()
                .filter(|p| !p.silent && p.device_rate != sr)
                .map_or(String::new(), |_| crate::localization::text(" (resampled to the device rate)").to_string());
            ui.add(crate::controls::report_text(crate::localized_format!("{sr} Hz{note}", sr = sr, note = note)));
            ui.end_row();
        });
        ui.caption(
            egui::RichText::new(crate::localization::text(
                "Mix blocks follow the device callback at the session sample rate, up to 512 samples. Larger callbacks are handled in multiple blocks.",
            ))
            .small()
            .color(t.text_dim),
        );
        let mut dc = app.engine.session().edit.delay_compensation;
        if crate::widgets::checkbox(ui, &mut dc, crate::localization::text("Delay compensation")).changed() {
            let _ = app.run("options.delay_compensation", json!({"value": dc}));
        }
        if cfg!(not(target_arch = "wasm32")) {
            super::loopback::show(app, ui);
            disk_cache_row(app, ui);
        }
        if ui.action(crate::localization::text("Reconnect audio device")).clicked() {
            app.reconnect_audio();
        }
        ui.rule();
        let midi = ui.scope(|ui| midi_inputs(app, ui)).response;
        if scroll_target == Some(crate::PlaybackEngineSection::MidiInputs) {
            ui.scroll_to_rect(midi.rect, Some(egui::Align::Min));
        }
    });
    if refresh {
        let systems = audio_systems(ctx, app, true, waiting);
        // A device that was plugged in since has an id now: where nobody edited the draft it
        // follows the saved choice to it, so it does not read as an unapplied change.
        draft = refreshed_draft(draft, &baseline, app.ui.audio.with_ids(&systems));
    }
    if apply {
        match app.apply_audio_edit(draft.clone(), &baseline) {
            // A driver listed by name only may be the one opened now: what it offers is known
            // since it opened, so the list is read again (once, not every frame).
            Ok(()) => {
                let pending = app.player().is_some_and(soundcraft_playback::Player::output_pending);
                let systems = reread_for_opened(ctx, app, Arc::clone(&systems), pending);
                // As it was kept: a device chosen under `--audio-host` brings its system along.
                draft = app.ui.audio.with_ids(&systems);
            }
            Err(e) => app.ui.say(e),
        }
    }
    if open {
        ctx.data_mut(|d| d.insert_temp(draft_id, (app.ui.audio.clone(), draft)));
    } else {
        // Closing discards unapplied edits and the device list (re-read on the next open).
        clear_replaced_edits_status(app);
        app.playback_engine_section_request = None;
        ctx.data_mut(|d| {
            d.remove_temp::<(AudioConfig, AudioConfig)>(draft_id);
            d.remove_temp::<bool>(replaced_id);
            d.remove_temp::<Arc<Vec<AudioSystem>>>(egui::Id::unique("audio_systems"));
            d.remove_temp::<(String, String)>(egui::Id::unique("audio_systems_reread"));
        });
    }
    app.ui.show_playback_engine = open;
}

/// `ui.audio_load`: `{reset?: bool}` → the audio callback's load (`soundcraft_playback::AudioLoad`):
/// render time over buffer duration, averaged (`average`) and at its heaviest (`peak`) over the
/// last half second, the heaviest (`worst`) and the callbacks that ran past their buffer (`late`,
/// dropouts) and the dropouts the output device reported (`xruns`) since the stream opened.
/// `xruns` is null when the audio system doesn't report playback dropouts (WASAPI, for one). One
/// dropout can count in both, so don't add them up. `reset: true` returns the current values, then
/// clears them; `audio.health` keeps its own counts.
/// Without an audio device `measured` is false.
pub fn audio_load_command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    let Some(player) = &app.player else {
        return serde_json::to_value(soundcraft_playback::AudioLoad::default()).map_err(|e| e.to_string());
    };
    let reset = p.get("reset").and_then(serde_json::Value::as_bool) == Some(true);
    let load = if reset { player.take_audio_load() } else { player.audio_load() };
    serde_json::to_value(load).map_err(|e| e.to_string())
}

/// `ui.audio_device`: `{list?: bool}` returns the audio systems and their devices (`systems` is
/// null while the output device has not answered yet: the audio system may be stuck, so it is not
/// asked to list them);
/// `{system?, output?, input?, sample_rate?, buffer_size?}` (a `null` value means "default") sets
/// the choice and reopens the devices; `record_offset?` (whole samples within ±96000) sets the
/// record offset and `input_offsets?` (`[{first, last?, samples}]`, see
/// [`crate::input_offsets::parse`]) replaces the input offsets, without reopening them.
/// `extra_outputs: [{device, first, channels}]` chooses
/// further output devices (WASAPI): each plays `channels` hardware outputs from `first` (from 0) on;
/// the open device's `extra_outputs` says how each is doing, and its `outputs` counts all hardware
/// outputs (`channels`: its own). A new `system` alone resets a device that was chosen by the id of
/// another system. Always returns the choice, the open device (with its `id`, its `host`, the
/// driver's `buffer_range`, null when it reports none, `buffer_running`, the size the stream
/// reports it runs at, and `output_channel_names` and `input_channel_names`, which Core Audio
/// provides when available: the output's are empty once the stream has moved to a new default
/// output; the input's are the open input's, else those last read of the device it would open,
/// empty until a first read has answered (the call starts a read and does not wait for it)), a
/// `buffer_note` when the device does not run at the chosen buffer size
/// (`input_buffer_note` for the open input), the `latency` the backend reports for the output
/// and input (`{samples, ms}` each, the typical full-period report of the last half to one second;
/// null when nothing was reported, the report was zero, or the stream was lost), the
/// `record_offset` and the `input_offsets`.
pub fn audio_device_command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    if let Some(request) = p.get("loopback") {
        if p.as_object().is_none_or(|params| params.len() != 1) {
            return Err("Measure loopback separately from changing audio settings.".into());
        }
        return super::loopback::command(app, request);
    }
    let record_offset = match p.get("record_offset") {
        None => None,
        Some(v) => Some(
            v.as_i64()
                .filter(|n| (-RECORD_OFFSET_LIMIT..=RECORD_OFFSET_LIMIT).contains(n))
                .ok_or_else(|| format!("`record_offset` must be a whole number of samples within ±{RECORD_OFFSET_LIMIT}"))?,
        ),
    };
    let input_offsets = p.get("input_offsets").map(crate::input_offsets::parse).transpose()?;
    let mut changed = false;
    let mut cfg = app.ui.audio.clone();
    let text = |v: &Value| v.as_str().map(str::to_string).filter(|s| !s.is_empty());
    if let Some(v) = p.get("system") {
        cfg.choose_system(text(v));
        changed = true;
    }
    for (key, slot) in [("output", &mut cfg.output), ("input", &mut cfg.input)] {
        if let Some(v) = p.get(key) {
            *slot = text(v);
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
    if let Some(v) = p.get("extra_outputs") {
        cfg.extra_outputs = super::more_outputs::parse(v)?;
        changed = true;
    }
    if changed {
        app.apply_audio_config(cfg)?;
    }
    // Without waiting for the driver: the input's names already read, with a read started for
    // the next call.
    app.read_input_names(true);
    let input_names = app.available_input_channel_names();
    let device = app.player().map(|pl| {
        let range = pl.device_buffer_range.map(|(min, max)| json!({"min": min, "max": max}));
        json!({
            "name": pl.device_name, "id": pl.device_id, "host": pl.audio_system, "sample_rate": pl.device_rate,
            "channels": pl.main_device_channels, "outputs": pl.device_channels, "buffer_size": pl.device_buffer, "buffer_range": range,
            "buffer_running": pl.device_buffer_running, "silent": pl.silent, "lost": pl.lost(), "pending": pl.output_pending(),
            "extra_outputs": pl.extra_outputs(), "output_channel_names": pl.device_channel_names(), "input_channel_names": input_names,
        })
    });
    if let Some(offset) = record_offset {
        app.ui.record_offset = offset;
    }
    if let Some(offsets) = input_offsets {
        app.ui.input_offsets = offsets;
    }
    let input = app.recorder.as_ref().map(|r| json!({"name": r.device_name, "id": r.device_id, "host": r.audio_system}));
    let mut out = json!({
        "config": app.ui.audio,
        "device": device,
        // The open input: null until the first record or monitor opens it.
        "input_device": input,
        "buffer_note": buffer_note(app).map(|n| n.english()),
        "input_buffer_note": input_buffer_note(app).map(|n| n.english()),
        "latency": latency_json(app),
        "record_offset": app.ui.record_offset,
        "input_offsets": app.ui.input_offsets,
    });
    if p.get("list").and_then(Value::as_bool).unwrap_or(false) {
        // Not while the output device has not answered: the audio system may be stuck, and
        // listing asks it on the UI thread. `systems` is null until the device has answered.
        let pending = app.player().is_some_and(soundcraft_playback::Player::output_pending);
        out["systems"] = if pending { Value::Null } else { json!(soundcraft_playback::devices::audio_systems(&systems_in_use(app))) };
    }
    Ok(out)
}

/// `setup.midi_studio` in the app: the engine keeps the device names, the reply adds the MIDI input
/// ports as the system names them (`ports`; on macOS the names given in Audio MIDI Setup), and
/// `open` (the menu item passes it) opens the system's MIDI studio setup, as Pro Tools' Setup › MIDI
/// › MIDI Studio does on macOS (Reference Guide p.196). Where the system has none, it says so.
pub fn midi_studio_command(app: &mut SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    use serde_json::Value;
    let open = p.get("open").and_then(Value::as_bool).unwrap_or(false);
    // A refused open changes nothing: check before the engine stores the names.
    if open && app.services.open_midi_studio.is_none() {
        let message = crate::localization::text(
            "MIDI Studio is not available on this system yet: SoundCraft lists MIDI devices by the names the system gives them.",
        )
        .to_string();
        app.ui.status = message.clone();
        return Err(message);
    }
    let mut stored = p.clone();
    if let Some(map) = stored.as_object_mut() {
        map.remove("open");
    }
    let mut reply = app.engine.execute("setup.midi_studio", &stored).map_err(|e| e.to_string())?;
    let ports: Vec<String> = app.midi_inputs.as_ref().map(|m| m.ports().iter().map(|port| port.name.clone()).collect()).unwrap_or_default();
    reply["ports"] = json!(ports);
    reply["opened"] = Value::Null;
    if !open {
        return Ok(reply);
    }
    let Some(open_studio) = app.services.open_midi_studio.as_ref() else {
        return Ok(reply);
    };
    match open_studio() {
        Ok(name) => {
            app.ui.status = crate::localized_format!(
                "{} opened: name your MIDI devices in its MIDI Studio window (Window > Show MIDI Studio). SoundCraft lists MIDI ports by the names the system reports.",
                name
            );
            reply["opened"] = json!(name);
            Ok(reply)
        }
        Err(error) => {
            let message = crate::localized_format!("Could not open the system's MIDI studio setup: {}", error);
            app.ui.status = message.clone();
            Err(message)
        }
    }
}

/// The latency the backend reports for the open output and input, each as (frames at that
/// device's rate, milliseconds): the typical full-period report of the last half to one second
/// (see `soundcraft_playback::latency`), since WASAPI's input report varies from one callback to
/// the next. The one source for the latency row, `ui.audio_device` and `setup.playback_engine`.
/// `None` where nothing is open, nothing was reported yet, the report was zero (the backend did
/// not know) or the stream was lost (and for WASAPI's output, see `latency::report_of`).
fn reported_latency(app: &SoundApp) -> (Option<(u64, f64)>, Option<(u64, f64)>) {
    let measure = |latency: Option<std::time::Duration>, rate: u32| {
        soundcraft_playback::latency::shown(latency).map(|l| (soundcraft_playback::latency::frames(l, rate), l.as_secs_f64() * 1000.0))
    };
    let output = app.player.as_ref().filter(|p| !p.silent && !p.lost()).and_then(|p| measure(p.recent_output_latency(), p.device_rate));
    let input = app.recorder.as_ref().and_then(|r| measure(r.recent_input_latency(), r.sample_rate));
    (output, input)
}

/// The Playback Engine's latency row: output and input as the audio backend reports them.
fn latency_line(app: &SoundApp) -> String {
    let (output, input) = reported_latency(app);
    latency_text(output, app.recorder.is_some(), input)
}

/// The latency row's text. An input that is not open yet (it opens on the first record or
/// monitor) reads "not open"; an open stream that reported nothing reads "not reported".
fn latency_text(output: Option<(u64, f64)>, input_open: bool, input: Option<(u64, f64)>) -> String {
    let show = |m: Option<(u64, f64)>| {
        m.map_or(crate::localization::text("not reported").to_string(), |(frames, ms)| crate::localized_format!("{:.1} ms ({} samples)", ms, frames))
    };
    let input = if input_open { show(input) } else { crate::localization::text("not open").to_string() };
    crate::localized_format!("output {} · input {}", show(output), input)
}

/// The reported latencies for `ui.audio_device` and `setup.playback_engine`.
fn latency_json(app: &SoundApp) -> serde_json::Value {
    let (output, input) = reported_latency(app);
    let part = |m: Option<(u64, f64)>| m.map_or(serde_json::Value::Null, |(frames, ms)| json!({"samples": frames, "ms": ms}));
    json!({"output": part(output), "input": part(input)})
}

/// Why the open output does not run at the chosen buffer, when it does not (#1757).
fn buffer_note(app: &SoundApp) -> Option<soundcraft_playback::devices::BufferNote> {
    let player = app.player.as_ref().filter(|p| !p.silent && !p.lost())?;
    soundcraft_playback::devices::buffer_note(
        app.ui.audio.buffer_size,
        player.device_buffer,
        player.device_buffer_range,
        player.device_buffer_running,
    )
}

/// The same for the open input.
fn input_buffer_note(app: &SoundApp) -> Option<soundcraft_playback::devices::BufferNote> {
    app.recorder.as_ref()?.buffer_note(app.ui.audio.buffer_size)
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
        BufferNote::Raised { want, used } => crate::localized_format!("The device was opened with {} samples, not {}.", used, want),
    }
}

/// Programmatic `setup.playback_engine` / `setup.hardware`. `device` is the output device id (or its name),
/// `buffer_size` is any integer 16..=8192 or null (not rounded to the window's power-of-two list)
/// and `record_offset` is whole samples within ±96000 and `input_offsets` replaces the input
/// offsets (no reopen); all go through
/// [`audio_device_command`]. Delay compensation still goes through the engine command, and only
/// after the device change has been accepted. The result is the open device: its name, the buffer
/// actually in use (`buffer_size`: the size it was opened with, or on the device default the size
/// the open stream runs at, null when it reports none), `buffer_default` (true when the output is
/// open in Device default mode, with no fixed size chosen), a `buffer_note` when that is not the
/// chosen size (`input_buffer_note` for the open input), its sample rate, the reported output and
/// input `latency`, the `record_offset`, the `input_offsets`, and delay compensation. `applied` is true only when an
/// audio device is open and not lost; `lost` is true once it cannot play until it is reopened.
/// `pending` is true while the output device has not answered yet (as in `ui.audio_device`):
/// `applied: false` then is not final, the device is taken up when it answers.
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
    for key in ["record_offset", "input_offsets"] {
        if let Some(value) = p.get(key) {
            audio.insert(key.to_string(), value.clone());
        }
    }
    if !audio.is_empty() {
        audio_device_command(app, &Value::Object(audio))?;
    }
    if id == "setup.playback_engine"
        && let Some(on) = p.get("delay_compensation").and_then(Value::as_bool)
    {
        app.engine.execute("setup.playback_engine", &json!({"delay_compensation": on})).map_err(|e| e.to_string())?;
    }
    let lost = app.player.as_ref().is_some_and(soundcraft_playback::Player::lost);
    let applied = !lost && app.player.as_ref().is_some_and(|player| !player.silent);
    let (device, buffer_size, buffer_default, sample_rate) = match app.player.as_ref() {
        Some(player) => (
            json!(player.device_name),
            json!(player.device_buffer.or(player.device_buffer_running)),
            json!(!player.silent && player.device_buffer.is_none()),
            json!(player.device_rate),
        ),
        None => (Value::Null, Value::Null, Value::Null, json!(app.engine.session().sample_rate.hz())),
    };
    Ok(json!({
        "applied": applied,
        "lost": lost,
        "pending": app.player.as_ref().is_some_and(soundcraft_playback::Player::output_pending),
        "device": device,
        // Which one is open when two have that name, or when the default replaced the chosen one.
        "device_id": app.player.as_ref().map(|player| &player.device_id),
        "buffer_size": buffer_size,
        "buffer_default": buffer_default,
        "buffer_note": buffer_note(app).map(|n| n.english()),
        "input_buffer_note": input_buffer_note(app).map(|n| n.english()),
        "sample_rate": sample_rate,
        "bit_depth": app.engine.session().bit_depth,
        "latency": latency_json(app),
        "record_offset": app.ui.record_offset,
        "input_offsets": app.ui.input_offsets,
        "delay_compensation": app.engine.session().edit.delay_compensation,
    }))
}

/// Setup › I/O: busses and output paths.
pub fn io_setup(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_io_setup;
    if !open {
        ctx.data_mut(|data| data.remove::<String>(io_error_id()));
    }
    win(ctx, &mut open, "I/O Setup", vec2(510.0, 465.0), |ui| {
        // Scrolled, so the outputs and the AFL/PFL Path row stay reachable below a long bus list.
        egui::ScrollArea::vertical().id_salt("io_setup_scroll").auto_shrink([false, false]).show(ui, |ui| io_setup_body(app, ui));
    });
    app.ui.show_io_setup = open;
}

/// What I/O Setup shows: busses, outputs, and the AFL/PFL path.
fn io_setup_body(app: &mut SoundApp, ui: &mut egui::Ui) {
    // Why the last edit here was refused, until one succeeds.
    if let Some(error) = ui.data(|data| data.get_temp::<String>(io_error_id())) {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    ui.caption(egui::RichText::new(crate::localization::text("Busses")).strong());
    bus_rows(app, ui);
    if ui.action(crate::localization::text("New Bus")).clicked() {
        let name = crate::mix_window::free_bus_name(app.engine.session());
        let _ = io_run(app, ui.ctx(), "mix.new_bus", json!({"name": name}));
    }
    ui.rule();
    ui.caption(egui::RichText::new(crate::localization::text("Outputs")).strong());
    // Main output format: stereo, or a surround format (the mix and master faders follow).
    let main = app.engine.session().main_format();
    ui.horizontal(|ui| {
        let main_label = ui.caption(crate::localization::text("Main output"));
        let format = crate::controls::Picker::new("main_output_format").selected_text(crate::localization::text(main.label())).show_ui(ui, |ui| {
            for f in soundcraft_model::ChannelFormat::ALL.into_iter().filter(|f| (2..=soundcraft_mix::MAX_MAIN_CHANNELS).contains(&f.channels())) {
                if ui.choice(f == main, crate::localization::text(f.label())).clicked() && f != main {
                    let _ = io_run(app, ui.ctx(), "setup.main_format", json!({"format": f.label()}));
                }
            }
        });
        format.response.labelled_by(main_label.id);
        ui.caption(egui::RichText::new(crate::localized_format!("{n} ch", n = main.channels())).small());
    });
    lfe_lowpass_row(app, ui, main);
    let channels = app.player.as_ref().map_or(0, |player| usize::from(player.device_channels));
    output_paths(app, ui, channels);
    super::io_listen_paths::afl_pfl_path_row(app, ui, channels);
    ui.separator();
    input_offsets(app, ui);
}

fn bus_rows(app: &mut SoundApp, ui: &mut egui::Ui) {
    use egui_extras::{Column, TableBuilder};

    let busses: Vec<_> = app.engine.session().busses.iter().map(|bus| (bus.name.clone(), bus.format)).collect();
    let row_height = ui.spacing().interact_size.y.max(ui.text_style_height(&egui::TextStyle::Body));
    let min_name_width = ui.spacing().interact_size.x;
    TableBuilder::new(ui)
        .id_salt("busses")
        .striped(true)
        .vscroll(false)
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(Column::remainder().at_least(min_name_width).clip(true))
        .column(Column::auto())
        .column(Column::auto())
        .body(|mut body| {
            for (name, format) in busses {
                body.row(row_height, |mut row| {
                    row.col(|ui| {
                        let key = egui::Id::unique(("bus_name", name.clone()));
                        let mut edit: String = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_else(|| name.clone());
                        // Rename on blur of the text editor itself. The shared input's
                        // outer response does not own its text part's keyboard focus.
                        let response = ui.add(egui::TextEdit::singleline(&mut edit).id(key.with("editor")).desired_width(f32::INFINITY));
                        let response = crate::widgets::named_text_field(response, &crate::localized_format!("Bus name: {name}", name = name));
                        ui.ctx().memory_mut(|m| m.data.insert_temp(key, edit.clone()));
                        if response.lost_focus() && edit != name {
                            let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": "rename_bus", "name": name, "new_name": edit}));
                        }
                    });
                    row.col(|ui| {
                        ui.caption(format.label());
                    });
                    row.col(|ui| {
                        let delete = ui.compact_action(crate::localization::text("Delete"));
                        let delete_name = crate::localized_format!("Delete bus {name}", name = name);
                        delete.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &delete_name));
                        if delete.clicked() {
                            let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": "delete_bus", "name": name}));
                        }
                    });
                });
            }
        });
}

fn output_paths(app: &mut SoundApp, ui: &mut egui::Ui, channels: usize) {
    use soundcraft_model::ChannelFormat;
    let paths = app.engine.session().outputs.clone();
    let names = app.player.as_ref().map(|player| player.device_channel_names().to_vec()).unwrap_or_default();
    let (new_output, default) = ui
        .horizontal(|ui| {
            let new_output = ui.action(crate::localization::text("New Output")).clicked();
            // Default: delete the paths not in
            // use, restore default names, and make a path for every pair of the device's outputs.
            let default = ui
                .action(crate::localization::text("Default"))
                .on_hover_text(crate::localization::text("Restore the default output paths of the current device"))
                .clicked();
            (new_output, default)
        })
        .inner;
    if default {
        let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": "default_outputs", "channels": channels}));
    }
    if new_output {
        // Output and bus names share one namespace (a route names either).
        let busses = &app.engine.session().busses;
        let taken = |name: &str| {
            paths.iter().any(|path| path.name.eq_ignore_ascii_case(name)) || busses.iter().any(|bus| bus.name.eq_ignore_ascii_case(name))
        };
        let name = (1..=paths.len() + busses.len() + 1).map(|index| format!("Output {index}")).find(|name| !taken(name));
        if let Some(name) = name {
            let first = (0..channels)
                .filter(|channel| super::more_outputs::confirmed(app, *channel, 1))
                .find(|channel| {
                    !paths.iter().any(|path| {
                        let first = usize::from(path.first_channel);
                        (first..first + path.format.channels()).contains(channel)
                    })
                })
                .unwrap_or(0);
            let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": "create_output", "name": name, "format": "mono", "first_channel": first}));
        }
    }
    egui::ScrollArea::vertical().id_salt("output_paths").max_height(300.0).show(ui, |ui| {
        egui::Grid::new("output_mapping").striped(true).show(ui, |ui| {
            ui.strong(crate::localization::text("Path"));
            let format_label = ui.strong(crate::localization::text("Format"));
            ui.strong(crate::localization::text("First channel"));
            ui.caption("");
            ui.end_row();
            for (index, path) in paths.iter().enumerate() {
                // The path's name as of this frame's commands: a rename below changes it.
                let mut row_name = path.name.clone();
                ui.push_id(index, |ui| {
                    let id = ui.scope_id().with(("output_name", &path.name));
                    let mut name: String = ui.ctx().memory(|memory| memory.data.get_temp(id)).unwrap_or_else(|| path.name.clone());
                    let field = ui.add_sized([155.0, ui.spacing().interact_size.y], egui::TextEdit::singleline(&mut name));
                    let edit = crate::widgets::named_text_field(field, &crate::localized_format!("Output path name: {name}", name = path.name));
                    ui.ctx().memory_mut(|memory| memory.data.insert_temp(id, name.clone()));
                    if edit.lost_focus() && name != row_name {
                        if io_run(app, ui.ctx(), "setup.io", json!({"action": "rename_output", "name": row_name, "new_name": name})).is_ok() {
                            row_name = name.trim().to_string();
                        }
                        ui.ctx().memory_mut(|memory| memory.data.remove::<String>(id));
                    }
                });
                let mut format = path.format;
                if index == 0 {
                    format = app.engine.session().main_format();
                    ui.caption(crate::localization::text(format.label()));
                } else {
                    crate::controls::Picker::new(("output_format", index))
                        .selected_text(crate::localization::text(format.label()))
                        .show_ui(ui, |ui| {
                            for option in
                                ChannelFormat::ALL.into_iter().filter(|option| (1..=soundcraft_mix::MAX_CHANNELS).contains(&option.channels()))
                            {
                                ui.choose(&mut format, option, crate::localization::text(option.label()));
                            }
                        })
                        .response
                        .labelled_by(format_label.id);
                }
                let mut first = usize::from(path.first_channel) + 1;
                // The main mix plays on the main device.
                let main = app.player.as_ref().map_or(0, |player| usize::from(player.main_device_channels));
                let channels = if index == 0 { main } else { channels };
                let max_first = if channels == 0 { 1024 } else { channels.saturating_sub(format.channels()).saturating_add(1) };
                let upper = max_first.max(first);
                let channel = ui
                    .horizontal(|ui| {
                        let channel = crate::widgets::named_text_field(
                            ui.add(crate::widgets::value_box(egui::DragValue::new(&mut first)).range(1..=upper).update_while_editing(false)),
                            &crate::localized_format!("First channel: {name}", name = path.name),
                        );
                        // The interface's own name for the path's channels, when it gives one.
                        // For the main path, of the channels it plays on.
                        let (from, width) = if index == 0 { crate::mix_window::main_span(app) } else { (first.saturating_sub(1), format.channels()) };
                        if let Some(name) = crate::mix_window::channel_span(&names, from, width) {
                            ui.label(egui::RichText::new(name).small());
                        }
                        channel
                    })
                    .inner;
                if (channel.changed() || (index != 0 && format != path.format)) && first > 0 {
                    let mut args = json!({"action": "set_output", "name": row_name, "first_channel": first - 1});
                    if index != 0 {
                        args["format"] = json!(format.label());
                    }
                    let _ = io_run(app, ui.ctx(), "setup.io", args);
                }
                ui.horizontal(|ui| {
                    let fits = if index == 0 {
                        channels == 0 || first == 1 || first - 1 + format.channels() <= channels
                    } else {
                        super::more_outputs::connected(app, first - 1, format.channels())
                    };
                    if !fits {
                        ui.caption(crate::localization::text(if index == 0 { "Playing from channel 1" } else { "Unavailable" }));
                    } else if index != 0 && !super::more_outputs::confirmed(app, first - 1, format.channels()) {
                        // Its device was asked for but has not answered yet: it may still be refused.
                        ui.caption(crate::localization::text("Opening"));
                    }
                    if index != 0 {
                        let delete = ui.compact_action(crate::localization::text("Delete"));
                        let delete_name = crate::localized_format!("Delete output {name}", name = row_name);
                        delete.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &delete_name));
                        if delete.clicked() {
                            let _ = io_run(app, ui.ctx(), "setup.io", json!({"action": "delete_output", "name": row_name}));
                        }
                    }
                });
                ui.end_row();
            }
        });
    });
}

/// Id of the I/O Setup's last refusal.
pub(super) fn io_error_id() -> egui::Id {
    egui::Id::unique("io_setup_error")
}

/// Run an I/O Setup edit. A refusal is said in the window until an edit succeeds, and in the
/// status line, without the command's name, so the window itself says what to correct. It is
/// announced as well: focus stays in the field just left, away from the message.
pub(super) fn io_run(app: &mut SoundApp, ctx: &egui::Context, id: &str, args: Value) -> Result<Value, String> {
    let result = app.run(id, args);
    match &result {
        Ok(_) => ctx.data_mut(|data| data.remove::<String>(io_error_id())),
        Err(error) => {
            let text = crate::localization::error_text(plain_error(error));
            app.ui.status = text.clone();
            craft_ui::contract::announce(ctx, text.clone(), craft_ui::contract::Politeness::Assertive);
            ctx.data_mut(|data| data.insert_temp(io_error_id(), text));
        }
    }
    result
}

/// `error` without the "bad parameters for `command`: " that names the command.
fn plain_error(error: &str) -> &str {
    error.strip_prefix("bad parameters for `").and_then(|rest| rest.split_once("`: ")).map_or(error, |(_, why)| why)
}

/// I/O Setup's input offsets: ranges of hardware inputs whose takes are placed later (earlier when
/// negative) by a number of samples, kept with this machine's preferences. An edit that would make
/// two ranges overlap is refused by the command and the status line says why.
fn input_offsets(app: &mut SoundApp, ui: &mut egui::Ui) {
    use crate::input_offsets::{InputOffset, MAX_INPUT, MAX_RANGES, next_free_input};
    ui.label(egui::RichText::new(crate::localization::text("Input offsets")).strong());
    ui.label(
        egui::RichText::new(crate::localization::text(
            "Moves takes recorded from these inputs by this many samples, on top of the record offset: positive places them later. For inputs whose delay differs from the one the driver reports, such as digital inputs. A track whose inputs fall in two ranges follows the range of its first input.",
        ))
        .small(),
    );
    let mut rows = app.ui.input_offsets.clone();
    let mut remove = None;
    let mut add = false;
    // Up to 64 ranges: the list scrolls rather than pushing Add past the window's edge.
    egui::ScrollArea::vertical().id_salt("input_offsets_scroll").max_height(240.0).show(ui, |ui| {
        egui::Grid::new("input_offsets").num_columns(4).show(ui, |ui| {
            for (i, row) in rows.iter_mut().enumerate() {
                let first = ui.add(egui::DragValue::new(&mut row.first).range(1..=MAX_INPUT).prefix(crate::localization::text("In ")));
                first.accessible_name(crate::localized_format!("Input offset {}: first input", i + 1));
                let last = ui.add(egui::DragValue::new(&mut row.last).range(row.first..=MAX_INPUT).prefix(crate::localization::text("to In ")));
                last.accessible_name(crate::localized_format!("Input offset {}: last input", i + 1));
                ui.horizontal(|ui| {
                    let samples = ui.add(egui::DragValue::new(&mut row.samples).range(-RECORD_OFFSET_LIMIT..=RECORD_OFFSET_LIMIT));
                    samples.accessible_name(crate::localized_format!("Input offset {}: samples", i + 1));
                    ui.label(crate::localization::text("samples"));
                });
                let button =
                    ui.small_button(crate::localization::text("Remove")).accessible_name(crate::localized_format!("Remove input offset {}", i + 1));
                if button.clicked() {
                    remove = Some(i);
                }
                ui.end_row();
            }
        });
        if rows.len() < MAX_RANGES && next_free_input(&rows).is_some() {
            add = ui.button(crate::localization::text("Add Input Offset")).clicked();
        }
    });
    if let Some(i) = remove {
        rows.remove(i);
    }
    if let Some(next) = next_free_input(&rows).filter(|_| add && rows.len() < MAX_RANGES) {
        rows.push(InputOffset { first: next, last: next, samples: 0 });
    }
    for row in &mut rows {
        row.last = row.last.max(row.first);
    }
    // Through the command, as `ui.audio_device` and `setup.playback_engine` set them: an edit it
    // refuses (two ranges overlapping) is said on the status line and the rows snap back.
    if rows != app.ui.input_offsets
        && let Err(e) = app.run("ui.audio_device", json!({"input_offsets": rows}))
    {
        app.ui.status = e;
    }
}

/// A low-pass corner as the list names it: whole corners without decimals, and one a command
/// set between them with its own, so it does not read as the preset beside it.
fn lfe_corner_label(hz: f32) -> String {
    format!("{hz} Hz")
}

/// The session's LFE low-pass (`mix.lfe_lowpass`): what surround panners send to the LFE passes
/// it first. Shown when the main output has an LFE channel, or while the setting is on.
fn lfe_lowpass_row(app: &mut SoundApp, ui: &mut egui::Ui, main: soundcraft_model::ChannelFormat) {
    let now = soundcraft_mix::lfe_lowpass_hz(app.engine.session());
    if now == 0.0 && !main.speakers().contains(&soundcraft_model::Speaker::Lfe) {
        return;
    }
    let name = |hz: f32| if hz == 0.0 { crate::localization::text("Off").to_string() } else { lfe_corner_label(hz) };
    ui.horizontal(|ui| {
        let label = ui.caption(crate::localization::text("LFE low-pass"));
        let choice = crate::controls::Picker::new("lfe_lowpass").selected_text(name(now)).show_ui(ui, |ui| {
            // The usual corners, and the session's own if a command set another.
            let mut corners = vec![0.0, 80.0, 120.0];
            if !corners.contains(&now) {
                corners.push(now);
            }
            for hz in corners {
                if ui.choice(hz == now, name(hz)).clicked() && hz != now {
                    let _ = app.run("mix.lfe_lowpass", json!({"hz": hz}));
                }
            }
        });
        choice.response.labelled_by(label.id).on_hover_text(crate::localization::text("Low-passes what surround panners send to the LFE"));
    });
}

/// Setup › Keyboard Shortcuts.
pub fn shortcuts_window(app: &mut SoundApp, ctx: &egui::Context) {
    super::keyboard_shortcuts::show(app, ctx);
}

/// Clip Effects: per-clip EQ, dynamics and gain (stored as `clip_fx.<clip>.*` values).
pub fn clip_effects(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_clip_effects;
    let editing = win(ctx, &mut open, "Clip Effects", vec2(560.0, 420.0), |ui| {
        let drag_ended = ui.ctx().viewport_id() != egui::ViewportId::ROOT && app.end_step_at_new_gesture(ui.ctx());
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
            ui.caption(crate::localization::text("Select an audio clip."));
            return;
        };
        let name = app.engine.session().find_clip(cid).map(|(_, c)| c.name.clone()).unwrap_or_default();
        let bypass = app.engine.session().edit.flag(&format!("clip_fx.bypass.{}", cid.0));
        ui.horizontal(|ui| {
            ui.caption(egui::RichText::new(&name).strong());
            if ui.choice(bypass, crate::localization::text("Bypass")).clicked() {
                let _ = app.run("clip.effects_bypass", json!({"clips": [cid.0]}));
            }
            if ui.action(crate::localization::text("Render")).clicked() {
                let _ = crate::work::run(app, "clip.effects_render", json!({"clips": [cid.0]}));
            }
            if ui.action(crate::localization::text("Clear")).clicked() {
                let _ = app.run("edit.clear_clip_effects", json!({"clips": [cid.0]}));
            }
        });
        let get = |app: &SoundApp, k: &str, d: f32| app.engine.session().edit.values.get(&format!("clip_fx.{}.{k}", cid.0)).map_or(d, |v| *v as f32);
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.columns(2, |cols| {
                for (col, (title, info, prefix)) in cols
                    .iter_mut()
                    .zip([("EQ", soundcraft_dsp::plugin_info("eq_7band"), "eq."), ("Dynamics", Some(&soundcraft_dsp::CLIP_COMP_INFO), "comp.")])
                {
                    col.label(egui::RichText::new(title).strong());
                    let Some(info) = info else { continue };
                    for p in info.params {
                        let key = format!("{prefix}{}", p.id);
                        let mut v = get(app, &key, p.default);
                        let before = v;
                        let mut wide = f64::from(v);
                        let slider = crate::widgets::FineSlider::new(&mut wide, f64::from(p.min)..=f64::from(p.max))
                            .text(p.name)
                            .logarithmic(p.taper == soundcraft_dsp::Taper::Log && p.min > 0.0)
                            .default_value(f64::from(p.default))
                            .show(col);
                        v = wide as f32;
                        crate::widgets::say_value(&slider, || p.format(v));
                        if (v - before).abs() > f32::EPSILON {
                            let gesture = format!("cfx:{}:{key}", cid.0);
                            // An Alt-click that resets the value is its own undo step, even
                            // right after typing in the value box, which keeps the merge open.
                            // During an automation pass the merge holds the pass's key, and the
                            // reset joins the pass's undo step.
                            if col.input(|i| i.modifiers.alt && i.pointer.any_released()) && app.engine.merge_key() == Some(gesture.as_str()) {
                                app.engine.end_merge();
                            }
                            let mut m = serde_json::Map::new();
                            m.insert(key.clone(), json!(v));
                            let _ = app.engine.execute_merged("clip.effects_set", &json!({"clips": [cid.0], "params": m}), &gesture);
                        }
                    }
                }
            });
            let mut g = get(app, "gain", 0.0);
            let before = g;
            let mut wide = f64::from(g);
            let slider = crate::widgets::FineSlider::new(&mut wide, -36.0..=24.0)
                .text(crate::localization::text("Clip effects gain (dB)"))
                .default_value(0.0)
                .show(ui);
            g = wide as f32;
            crate::widgets::say_value(&slider, || format!("{g:.1} dB"));
            if (g - before).abs() > f32::EPSILON {
                let gesture = format!("cfx:{}:gain", cid.0);
                // An Alt-click that resets the gain is its own undo step, as on the parameters above.
                if ui.input(|i| i.modifiers.alt && i.pointer.any_released()) && app.engine.merge_key() == Some(gesture.as_str()) {
                    app.engine.end_merge();
                }
                let _ = app.engine.execute_merged("clip.effects_set", &json!({"clips": [cid.0], "params": {"gain": g}}), &gesture);
            }
        });
        // The root sampled this window's pointer before the release. End the drag after its final value.
        if drag_ended {
            app.end_idle_merge();
        }
    });
    app.wants_keyboard |= editing;
    app.ui.show_clip_effects = open;
}

#[cfg(test)]
mod device_label_tests {
    use super::*;

    fn system(name: &str) -> AudioSystem {
        let device = |name: &str| DeviceInfo {
            name: name.into(),
            id: name.into(),
            detail: String::new(),
            known_as: Vec::new(),
            offered: true,
            is_default: true,
            max_channels: 2,
            channel_counts: vec![2],
            sample_rates: vec![48_000],
            rate_ranges: Vec::new(),
            buffer_min: None,
            buffer_max: None,
            server: false,
            name_only: false,
        };
        AudioSystem {
            id: name.to_lowercase(),
            name: name.into(),
            is_default: true,
            is_default_input: true,
            has_output: true,
            output_route: true,
            has_input: true,
            input_route: true,
            outputs: vec![device("Speakers")],
            inputs: vec![device("Microphone")],
        }
    }

    /// The Default input entry as the Playback Engine window builds it for `system`.
    fn default_input(system: &AudioSystem) -> String {
        default_device_label(std::slice::from_ref(system), &AudioConfig::default(), false)
    }

    #[test]
    fn under_asio_the_default_input_stops_naming_the_system_default_device() {
        let asio = system("ASIO");
        // Under ASIO the default input opens on the output's device, not the first driver.
        assert!(!default_input(&asio).contains("Microphone"));
        for other in ["WASAPI", "CoreAudio"] {
            let other = system(other);
            assert!(default_input(&other).contains("Microphone"));
            assert_ne!(default_input(&asio), default_input(&other));
        }
        // The output picker keeps naming its default device under ASIO too.
        assert!(default_device_label(&[asio], &AudioConfig::default(), true).contains("Speakers"));
    }

    /// The two directions can be on different systems: it is the output's driver that is shared.
    #[test]
    fn the_default_input_is_the_outputs_when_the_output_is_on_asio() {
        let systems = [system("WASAPI"), system("ASIO")];
        let label = |system: &str, output: &str| {
            default_device_label(&systems, &AudioConfig { system: Some(system.into()), output: Some(output.into()), ..Default::default() }, false)
        };
        assert!(!label("wasapi", "asio:Speakers").contains("Microphone"));
        assert!(label("asio", "wasapi:Speakers").contains("Microphone"), "nothing to share: the output is not on ASIO");
    }
}

#[cfg(test)]
mod audio_load_tests {
    use super::{load_pct, unmeasured_why};
    use crate::localization::{Language, enter};

    #[test]
    fn a_load_percentage_takes_the_languages_decimal_separator() {
        assert_eq!(load_pct(0.004), "0.4%");
        assert_eq!(load_pct(0.5), "50%");
        let _scope = enter(Language::PortugueseBrazil);
        assert_eq!(load_pct(0.004), "0,4%");
        assert_eq!(load_pct(0.5), "50%");
        assert_eq!(load_pct(f32::NAN), "0,0%");
    }

    #[test]
    fn an_unmeasured_load_says_why_on_desktop_and_web() {
        for web in [false, true] {
            assert_eq!(unmeasured_why(None, web), "no playback engine running");
            assert_eq!(unmeasured_why(Some(true), web), "no audio device");
        }
        assert_eq!(unmeasured_why(Some(false), false), "waiting for the first device callback");
        // The web never times a callback: a device-backed player there must not wait forever.
        assert_eq!(unmeasured_why(Some(false), true), "not measured in the browser");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod playback_engine_tests {
    use super::*;

    fn device(id: &str, name: &str, is_default: bool) -> DeviceInfo {
        DeviceInfo {
            id: id.into(),
            name: name.into(),
            detail: String::new(),
            known_as: Vec::new(),
            is_default,
            offered: true,
            max_channels: 2,
            channel_counts: vec![2],
            sample_rates: vec![48_000],
            rate_ranges: vec![(48_000, 48_000)],
            buffer_min: None,
            buffer_max: None,
            server: false,
            name_only: false,
        }
    }

    /// (id, the automatic order opens its output, its input, Default opens an output, an input)
    fn system(id: &str, default: (bool, bool), has: (bool, bool), outputs: Vec<DeviceInfo>) -> AudioSystem {
        AudioSystem {
            id: id.into(),
            name: id.to_uppercase(),
            is_default: default.0,
            is_default_input: default.1,
            has_output: has.0,
            output_route: has.0,
            has_input: has.1,
            input_route: has.1,
            outputs,
            inputs: Vec::new(),
        }
    }

    #[test]
    fn default_names_what_it_opens_when_that_is_not_a_listed_device() {
        // JACK lists interfaces, and Default is none of them: it is the system ports.
        let jack = system("jack", (false, false), (true, true), vec![device("jack-ports:Scarlett", "Scarlett", false)]);
        assert_eq!(default_route(Some(&jack), true).as_deref(), Some("system ports"));
        assert_eq!(default_route(Some(&jack), false).as_deref(), Some("system ports"));
        // PipeWire's default follows the desktop's and is not listed either.
        let pipewire = system("pipewire", (true, true), (true, false), Vec::new());
        assert_eq!(default_route(Some(&pipewire), true).as_deref(), Some("system default"));
        // Nothing to open (no microphone; a JACK server that is not running): none.
        assert_eq!(default_route(Some(&pipewire), false), None);
        assert_eq!(default_route(Some(&system("jack", (false, false), (false, false), Vec::new())), true), None);
        assert_eq!(default_route(None, true), None);
        // JACK has inputs to choose, but no system capture ports.
        assert_eq!(default_route(Some(&AudioSystem { input_route: false, ..jack }), false), None);
        // A JACK output with ALSA saved: Default goes back to ALSA, though JACK's outputs are listed.
        let systems = [system("jack", (true, true), (true, true), Vec::new()), system("alsa", (true, true), (true, true), Vec::new())];
        let split = AudioConfig { system: Some("alsa".into()), output: Some("jack-ports:Scarlett".into()), ..Default::default() };
        assert_eq!(chosen_system(&systems, &split, true).map(|s| s.id.as_str()), Some("jack"));
        assert_eq!(default_entry(&systems, &split, true), "system default");
    }

    #[test]
    fn jacks_default_offers_the_servers_rate_and_buffer_too() {
        let scarlett = DeviceInfo { buffer_min: Some(128), buffer_max: Some(128), ..device("jack-ports:Scarlett", "Scarlett", false) };
        let jack = system("jack", (true, true), (true, true), vec![scarlett.clone()]);
        assert_eq!(offering(&jack, None), Some(&scarlett));
        // ALSA's default is not offered, and still tells what Default can do.
        let default = DeviceInfo { offered: false, ..device("alsa:default", "Default Audio Device", true) };
        let alsa = system("alsa", (true, true), (true, true), vec![default.clone(), device("alsa:hw:CARD=USB,DEV=0", "Scarlett", false)]);
        assert_eq!(offering(&alsa, None), Some(&default));
        assert_eq!(default_entry(&[alsa], &AudioConfig::default(), true), "system default");
        // Elsewhere devices differ: one that is not the default says nothing about it.
        let alsa = system("alsa", (true, true), (true, true), vec![device("alsa:hw:CARD=USB,DEV=0", "Scarlett", false)]);
        assert_eq!(offering(&alsa, None), None);
    }

    #[test]
    fn without_a_chosen_system_each_stream_lists_the_devices_of_the_system_that_opens_it() {
        // JACK is listed first but its server is not running; PipeWire has no microphone.
        let systems = [
            system("jack", (false, false), (false, false), Vec::new()),
            system("pipewire", (true, false), (true, false), Vec::new()),
            system("alsa", (false, true), (true, true), Vec::new()),
        ];
        let id = |cfg: &AudioConfig, output| soundcraft_playback::devices::effective_system(&systems, cfg, None, output).map(|s| s.id.as_str());
        let auto = AudioConfig::default();
        assert_eq!((id(&auto, true), id(&auto, false)), (Some("pipewire"), Some("alsa")));
        // A chosen system holds for both, by id or by the name older preferences kept.
        let alsa = AudioConfig { system: Some("ALSA".into()), ..Default::default() };
        assert_eq!((id(&alsa, true), id(&alsa, false)), (Some("alsa"), Some("alsa")));
    }

    /// A device saved by name was unplugged when the dialog opened and is back at Refresh: the
    /// untouched draft kept the name, which read as an edit to a device that is not there.
    #[test]
    fn refresh_moves_an_untouched_draft_to_the_newly_listed_device() {
        let saved = AudioConfig { output: Some("Scarlett 2i2".into()), ..Default::default() };
        let unplugged = [system("alsa", (true, true), (true, true), Vec::new())];
        let plugged = [system("alsa", (true, true), (true, true), vec![device("alsa:hw:CARD=USB,DEV=0", "Scarlett 2i2", false)])];
        let (old, new) = (saved.with_ids(&unplugged), saved.with_ids(&plugged));
        assert_eq!((old.output.as_deref(), new.output.as_deref()), (Some("Scarlett 2i2"), Some("alsa:hw:CARD=USB,DEV=0")));
        assert_eq!(refreshed_draft(old.clone(), &old, new.clone()), new, "untouched: it is the saved choice again");
        // An edit is kept, and so is a device that was chosen. A device nobody chose is the saved
        // one after it too, plugged in or unplugged: `--audio-host` would be saved with a chosen one.
        for (before, after) in [(&old, &new), (&new, &old)] {
            let edited = refreshed_draft(AudioConfig { buffer_size: Some(256), ..before.clone() }, before, after.clone());
            assert_eq!(edited, AudioConfig { buffer_size: Some(256), ..after.clone() });
            let chosen = AudioConfig { output: Some("alsa:pipewire".into()), ..before.clone() };
            assert_eq!(refreshed_draft(chosen.clone(), before, after.clone()), chosen);
        }
    }

    /// The output answered an Apply late, and the choice was kept with its audio system then: that
    /// read as a change made elsewhere, and threw away what was edited while waiting.
    #[test]
    fn edits_made_while_an_applied_output_was_slow_go_on_once_it_is_kept() {
        let applied = AudioConfig { output: Some("jack-ports:Scarlett".into()), ..Default::default() };
        let kept = AudioConfig { system: Some("jack".into()), ..applied.clone() };
        let edited = AudioConfig { buffer_size: Some(256), ..applied.clone() };
        let own = (applied.clone(), kept.clone());
        let running = |current: &AudioConfig| running_draft(&applied, &edited, current, Some(&own), &[]);
        assert_eq!(running(&applied), Some(edited.clone()), "not answered yet");
        assert_eq!(running(&kept), Some(AudioConfig { buffer_size: Some(256), ..kept.clone() }));
        assert_eq!(running(&AudioConfig { buffer_size: Some(1024), ..kept.clone() }), None, "a change made elsewhere still wins");
    }

    /// Preferences from before devices had ids hold a name. The draft starts from the id, so
    /// comparing it with the name offered Apply and Revert for a dialog nobody had touched,
    /// and Revert put the name back, which the picker read as a device that is gone. A name can
    /// still be in a draft (under `--audio-host`, or edited before Refresh): it finds the device.
    #[test]
    fn a_remembered_device_name_is_not_an_unapplied_change() {
        let systems = [system("alsa", (true, true), (true, true), vec![device("alsa:hw:CARD=USB,DEV=0", "Scarlett 2i2", false)])];
        let saved = AudioConfig { output: Some("Scarlett 2i2".into()), ..Default::default() };
        let baseline = saved.with_ids(&systems);
        assert_ne!(baseline, saved, "the name became an id");
        assert_eq!(baseline.output.as_deref(), Some("alsa:hw:CARD=USB,DEV=0"));
        // What the dialog compares the draft with and reverts to is that same baseline.
        assert_eq!(baseline.with_ids(&systems), baseline);
        assert!(chosen_device(&systems[0].outputs, baseline.output.as_deref()).is_some());
        assert_eq!(chosen_device(&systems[0].outputs, saved.output.as_deref()), chosen_device(&systems[0].outputs, baseline.output.as_deref()));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod active_plugin_tests {
    use serde_json::json;

    #[test]
    fn an_instrument_counts_as_an_active_plugin_instance() {
        let mut e = soundcraft_engine::Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let audio = e.session().tracks[0].id;
        assert_eq!(super::active_plugin_instances(e.session()), 0);
        e.execute("mix.insert", &json!({"track": audio.0, "slot": 0, "plugin": "eq_7band"})).unwrap();
        assert_eq!(super::active_plugin_instances(e.session()), 1);
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        assert_eq!(super::active_plugin_instances(e.session()), 2, "the instrument track's instrument counts");
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod audio_health_tests {
    use super::*;

    #[cfg(any(unix, windows))]
    #[test]
    fn open_audio_health_refreshes_when_media_catalog_is_enabled() {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let id = engine.session().sources[0].id;
        engine.session_mut().pool.remove(id);
        engine.session_mut().sources[0].media_identity =
            Some(soundcraft_model::MediaIdentity::BroadcastWave(craft_audio::BwfUmid::from_material_uuid([4; 16])));
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        app.run("window.audio_health", json!({"value": true})).unwrap();
        let ctx = egui::Context::default();
        let message = |app: &mut SoundApp| {
            ctx.run_ui(egui::RawInput::default(), |ui| audio_health(app, ui.ctx())).textures_delta.clear();
            app.audio_health_report.as_ref().unwrap().as_ref().unwrap()["issues"]
                .as_array()
                .unwrap()
                .iter()
                .find(|issue| issue["code"] == "unavailable_audio")
                .unwrap()["message"]
                .as_str()
                .unwrap()
                .to_owned()
        };
        assert!(message(&mut app).contains("Enable Media Catalog"));
        app.run("media.configure", json!({"enabled": true, "folders": []})).unwrap();
        let enabled = message(&mut app);
        assert!(!enabled.contains("Enable Media Catalog") && enabled.contains("Scan Media Folders"), "{enabled}");
        app.run("ui.set", json!({"media_catalog": {"enabled": false, "folders": []}})).unwrap();
        assert!(message(&mut app).contains("Enable Media Catalog"));
        app.run("ui.set", json!({"media_catalog": {"enabled": true, "folders": []}})).unwrap();
        let enabled = message(&mut app);
        assert!(!enabled.contains("Enable Media Catalog") && enabled.contains("Scan Media Folders"), "{enabled}");
        app.run("media.configure", json!({"enabled": false, "folders": []})).unwrap();
        assert!(message(&mut app).contains("Enable Media Catalog"));
    }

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
mod playback_engine_menu_tests {
    use super::*;
    use egui::accesskit::Role;
    use egui_kittest::{Harness, kittest::Queryable};

    fn harness() -> Harness<'static, SoundApp> {
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let systems = Arc::new(Vec::<AudioSystem>::new());
        let harness = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(vec2(900.0, 320.0))
            .build_ui_state(move |ui, app: &mut SoundApp| playback_engine_with_systems(app, &ui.ctx().clone(), Some(Arc::clone(&systems))), app);
        harness.ctx.global_style_mut(|style| style.animation_time = 0.0);
        harness
    }

    fn set_playback_window_open(harness: &Harness<'_, SoundApp>, open: bool) {
        let id = playback_engine_window_id().with("collapsing");
        let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(&harness.ctx, id, true);
        state.set_open(open);
        state.store(&harness.ctx);
    }

    fn section_rect(harness: &Harness<'_, SoundApp>, label: &str) -> egui::Rect {
        harness.get_by_role_and_label(Role::Label, label).rect()
    }

    fn visible_in_window(section: egui::Rect, window: egui::Rect) -> bool {
        section.max.y > window.min.y + 40.0 && section.min.y < window.max.y - 10.0
    }

    fn render_section(harness: &mut Harness<'_, SoundApp>, path: &str) -> (egui::Rect, egui::Rect) {
        let aliases = crate::menus::ui_aliases();
        let command = crate::menus::command_for_path(path, &aliases).unwrap();
        crate::menus::invoke_menu(harness.state_mut(), &command, path);
        harness.run_steps(3);
        let (title, section) = match path {
            "Setup > Hardware..." => ("Hardware", "Hardware"),
            "Setup > Playback Engine..." => ("Playback Engine", "Playback Engine"),
            _ => panic!("unexpected setup menu path"),
        };
        // egui exposes the real window title as Role::Window and ui.heading as Role::Label.
        let _title = harness.get_by_role_and_label(Role::Window, title).rect();
        let window = harness.ctx.memory(|memory| memory.area_rect(playback_engine_window_id())).unwrap();
        (window, section_rect(harness, section))
    }

    #[test]
    fn setup_menus_select_sections_without_replacing_the_open_audio_draft() {
        let mut harness = harness();
        let original = harness.state().ui.audio.clone();
        let mut draft = original.clone();
        draft.buffer_size = Some(1024);
        // Use the shared production renderer with an empty device list, so rendering never enumerates hardware.
        harness.ctx.data_mut(|data| {
            data.insert_temp(playback_engine_draft_id(), (original.clone(), draft.clone()));
        });

        let (hardware_window, hardware_section) = render_section(&mut harness, "Setup > Hardware...");
        assert!(hardware_window.height() < 360.0, "the headless viewport constrains the window to require scrolling");
        assert!(visible_in_window(hardware_section, hardware_window), "Hardware section is visible in the rendered window");
        let engine_before_switch = section_rect(&harness, "Playback Engine");
        let (engine_window, engine_heading) = render_section(&mut harness, "Setup > Playback Engine...");
        assert_eq!(engine_window, hardware_window, "switching menu intent reuses the same rendered window");
        assert!(visible_in_window(engine_heading, engine_window), "Playback Engine section is visible in the rendered window");
        assert!(engine_heading.min.y < engine_before_switch.min.y, "the Playback Engine section moves toward the viewport when selected");

        let app = harness.state();
        assert!(app.ui.show_playback_engine);
        assert_eq!(app.playback_engine_section, crate::PlaybackEngineSection::PlaybackEngine);
        assert_eq!(app.playback_engine_section_request, None, "the renderer consumes the section request");
        assert_eq!(
            harness.ctx.data(|data| data.get_temp::<(AudioConfig, AudioConfig)>(playback_engine_draft_id())),
            Some((original.clone(), draft.clone()))
        );
        assert_eq!(app.ui.audio, original, "opening a menu section must not apply device settings");
        assert!(app.player.is_none());
        assert!(!app.engine.is_dirty());

        harness.state_mut().run("window.playback_engine", json!({"value": true})).unwrap();
        harness.run_steps(3);
        assert_eq!(harness.state().playback_engine_section, crate::PlaybackEngineSection::Combined);
        let _default_title = harness.get_by_role_and_label(Role::Window, "Playback Engine").rect();
        let default_section = section_rect(&harness, "Hardware");
        let default_window = harness.ctx.memory(|memory| memory.area_rect(playback_engine_window_id())).unwrap();
        assert_eq!(default_window, hardware_window);
        assert!(visible_in_window(default_section, default_window), "direct window command retains the default Hardware section view");
        assert_eq!(harness.ctx.memory(|memory| memory.area_rect(playback_engine_window_id())), Some(hardware_window));

        let midi_path = "Setup > MIDI > MIDI Input Devices...";
        let aliases = crate::menus::ui_aliases();
        let command = crate::menus::command_for_path(midi_path, &aliases).unwrap();
        crate::menus::invoke_menu(harness.state_mut(), &command, midi_path);
        harness.run_steps(3);
        assert_eq!(harness.state().playback_engine_section, crate::PlaybackEngineSection::MidiInputs);
        assert_eq!(harness.state().playback_engine_section_request, None);
        assert!(visible_in_window(section_rect(&harness, "MIDI inputs"), hardware_window), "MIDI Input Devices opens with the MIDI inputs in view");
        assert_eq!(harness.ctx.data(|data| data.get_temp::<(AudioConfig, AudioConfig)>(playback_engine_draft_id())), Some((original, draft)));
        assert!(harness.state().player.is_none());
        assert!(!harness.state().engine.is_dirty());
    }

    #[test]
    fn an_unrelated_ui_patch_keeps_the_selected_section() {
        let mut harness = harness();
        render_section(&mut harness, "Setup > Hardware...");
        let path = "Setup > Playback Engine...";
        let aliases = crate::menus::ui_aliases();
        let command = crate::menus::command_for_path(path, &aliases).unwrap();
        crate::menus::invoke_menu(harness.state_mut(), &command, path);
        harness.state_mut().run("ui.set", json!({"undo_levels": 9})).unwrap();
        assert_eq!(harness.state().playback_engine_section, crate::PlaybackEngineSection::PlaybackEngine);
        assert_eq!(harness.state().playback_engine_section_request, Some(crate::PlaybackEngineSection::PlaybackEngine));
        harness.state_mut().run("ui.set", json!({"show_playback_engine": false})).unwrap();
        assert_eq!(harness.state().playback_engine_section, crate::PlaybackEngineSection::Combined);
        assert_eq!(harness.state().playback_engine_section_request, None);
    }

    #[test]
    fn collapsed_window_keeps_section_request_until_expanded() {
        let mut harness = harness();
        let original = harness.state().ui.audio.clone();
        let mut draft = original.clone();
        draft.buffer_size = Some(1024);
        harness.ctx.data_mut(|data| {
            data.insert_temp(playback_engine_draft_id(), (original.clone(), draft.clone()));
        });

        let (window, _) = render_section(&mut harness, "Setup > Hardware...");
        set_playback_window_open(&harness, false);
        harness.run_steps(2);
        let collapsed_window = harness.ctx.memory(|memory| memory.area_rect(playback_engine_window_id())).unwrap();
        assert!(
            harness.get_by_role_and_label(Role::Window, "Hardware").rect().width() > 0.0,
            "the same titled window remains available when collapsed"
        );
        assert_eq!(harness.query_all_by_role_and_label(Role::Label, "Hardware").count(), 0, "collapsed windows omit their body");

        let path = "Setup > Playback Engine...";
        let aliases = crate::menus::ui_aliases();
        let command = crate::menus::command_for_path(path, &aliases).unwrap();
        crate::menus::invoke_menu(harness.state_mut(), &command, path);
        assert_eq!(harness.state().playback_engine_section_request, Some(crate::PlaybackEngineSection::PlaybackEngine));
        harness.run_steps(2);
        assert_eq!(harness.state().playback_engine_section_request, Some(crate::PlaybackEngineSection::PlaybackEngine));
        assert!(harness.get_by_role_and_label(Role::Window, "Playback Engine").rect().width() > 0.0);
        // The collapsed window is as wide as its title, which changed, so only its position is the same.
        assert_eq!(harness.ctx.memory(|memory| memory.area_rect(playback_engine_window_id())).map(|r| r.min), Some(collapsed_window.min));
        assert_eq!(harness.query_all_by_role_and_label(Role::Label, "Playback Engine").count(), 0, "the closed body did not consume the request");

        set_playback_window_open(&harness, true);
        harness.run_steps(3);
        assert_eq!(harness.state().playback_engine_section_request, None);
        assert!(visible_in_window(section_rect(&harness, "Playback Engine"), window));
        assert_eq!(harness.ctx.memory(|memory| memory.area_rect(playback_engine_window_id())), Some(window));
        assert_eq!(harness.ctx.data(|data| data.get_temp::<(AudioConfig, AudioConfig)>(playback_engine_draft_id())), Some((original.clone(), draft)));
        assert_eq!(harness.state().ui.audio, original);
        assert!(harness.state().player.is_none());
        assert!(!harness.state().engine.is_dirty());
    }
}

#[cfg(test)]
mod io_setup_tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn widening_bus_rows_gives_the_name_editors_the_spare_space() {
        let names = ["A", "Long Destination - Parallel Guitar Room Return"];
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        for name in names {
            assert!(app.run("setup.io", json!({"action": "create_bus", "name": name})).is_ok());
        }
        let mut harness = Harness::builder().with_size(vec2(420.0, 200.0)).build_ui_state(|ui, app| bus_rows(app, ui), app);
        harness.run_steps(4);
        let narrow = names.map(|name| harness.get_by_label(&format!("Bus name: {name}")).rect());
        harness.set_size(vec2(740.0, 200.0));
        harness.run_steps(4);
        let wide = names.map(|name| harness.get_by_label(&format!("Bus name: {name}")).rect());
        let formats: Vec<_> = harness.get_all_by_label("Stereo").map(|node| node.rect()).collect();
        let deletes: Vec<_> = names.iter().map(|name| harness.get_by_label(&format!("Delete bus {name}")).rect()).collect();
        assert_eq!((formats.len(), deletes.len()), (names.len(), names.len()));
        for i in 0..names.len() {
            assert!(wide[i].width() > narrow[i].width());
            assert!(wide[i].right() <= formats[i].left() && formats[i].right() <= deletes[i].left());
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod workspace_tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    /// Holds back the reads that were given it until it is set.
    type Gate = Arc<OnceLock<()>>;

    /// Frames that show a folder, at times the test sets.
    #[derive(Default)]
    struct Frames {
        ctx: egui::Context,
        reads: Arc<AtomicUsize>,
    }

    impl Frames {
        /// What a frame at `time` shows of `dir`: here the folder's name and the number of the read that found it.
        fn at(&self, time: f64, dir: &str, gate: &Gate) -> Option<String> {
            let (reads, gate, frame) = (Arc::clone(&self.reads), Arc::clone(gate), std::thread::current().id());
            let read = move |dir: &str| {
                assert_ne!(std::thread::current().id(), frame, "a frame read the folder itself");
                let number = reads.fetch_add(1, Ordering::SeqCst) + 1;
                gate.wait();
                Ok(vec![(dir.into(), format!("{dir} {number}"), true)])
            };
            let mut shown = None;
            let input = egui::RawInput { time: Some(time), ..Default::default() };
            let mut output = self.ctx.run_ui(input, |ui| shown = workspace_entries(ui.ctx(), dir, read.clone()));
            output.textures_delta.clear();
            shown.map(|listing| listing.entries[0].1.clone())
        }

        /// A frame at `time` in which the window is closed.
        fn without_the_window(&self, time: f64) {
            let input = egui::RawInput { time: Some(time), ..Default::default() };
            let mut output = self.ctx.run_ui(input, |_| {});
            output.textures_delta.clear();
        }

        /// Waits until `n` reads have begun.
        fn begun(&self, n: usize) {
            let give_up = Instant::now() + Duration::from_secs(60);
            while self.reads.load(Ordering::SeqCst) < n {
                assert!(Instant::now() < give_up, "read {n} never began");
                std::thread::yield_now();
            }
        }

        /// Frames at `time`, as a host draws them: one whenever a repaint is asked for, until `dir` shows `expected`.
        fn until(&self, time: f64, dir: &str, gate: &Gate, expected: &str) {
            let give_up = Instant::now() + Duration::from_secs(60);
            while self.at(time, dir, gate).as_deref() != Some(expected) {
                while !self.ctx.has_requested_repaint() {
                    assert!(Instant::now() < give_up, "{expected}: no repaint was asked for when the read was done");
                    std::thread::yield_now();
                }
            }
        }
    }

    /// The frames between two reads show what the last one found (#924).
    #[test]
    fn the_workspace_folder_is_not_read_with_every_frame() {
        let (frames, open) = (Frames::default(), Gate::new(OnceLock::from(())));
        frames.until(10.0, "a", &open, "a 1");
        for i in 0..100 {
            let time = 10.0 + WORKSPACE_TTL * f64::from(i) / 100.0;
            assert_eq!(frames.at(time, "a", &open).as_deref(), Some("a 1"));
        }
        assert_eq!(frames.reads.load(Ordering::SeqCst), 1, "one read serves all these frames");
        let later = 10.0 + 2.0 * WORKSPACE_TTL;
        assert_eq!(frames.at(later, "a", &open).as_deref(), Some("a 1"), "the listing stays while the folder is read again");
        frames.until(later, "a", &open, "a 2");
    }

    /// A folder that stayed as it was keeps its list, so that a long one isn't sorted again and again, though its files
    /// may have changed. One that went away says so.
    #[test]
    fn a_folder_that_did_not_change_keeps_its_list_and_one_that_went_away_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Samples");
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("Bass.wav"), []).unwrap();
        let (ctx, mut last) = (egui::Context::default(), 0.0);
        let mut next = || {
            let give_up = Instant::now() + Duration::from_secs(60);
            let time = last + 2.0 * WORKSPACE_TTL;
            loop {
                assert!(Instant::now() < give_up, "the folder was not read again");
                let mut shown = None;
                let input = egui::RawInput { time: Some(time), ..Default::default() };
                let mut output = ctx.run_ui(input, |ui| shown = workspace_entries(ui.ctx(), path.to_str().unwrap(), read_workspace));
                output.textures_delta.clear();
                if let Some(listing) = shown.filter(|l| l.at > last) {
                    last = time;
                    return listing;
                }
                std::thread::yield_now();
            }
        };
        let first = next();
        let second = next();
        assert!(second.at > first.at && Arc::ptr_eq(&first.entries, &second.entries));
        std::fs::write(path.join("Drums.wav"), []).unwrap();
        assert_eq!(next().entries.len(), 2);
        std::fs::remove_dir_all(&path).unwrap();
        let gone = next();
        assert!(gone.entries.is_empty() && gone.trouble.is_some());
    }

    /// What was found before the window closed may be out of date: it is shown, and the folder is read again at once.
    #[test]
    fn a_reopened_workspace_window_reads_its_folder_again() {
        let (frames, open) = (Frames::default(), Gate::new(OnceLock::from(())));
        frames.until(10.0, "a", &open, "a 1");
        frames.without_the_window(10.0);
        assert_eq!(frames.at(10.0, "a", &open).as_deref(), Some("a 1"));
        frames.until(10.0, "a", &open, "a 2");
    }

    /// Frames go on while a folder on a slow drive is read, also those that show another folder by then. Coming back to it
    /// starts no second read beside the one that still runs (#924).
    #[test]
    fn a_frame_does_not_wait_for_the_workspace_folder() {
        let (frames, open, closed) = (Frames::default(), Gate::new(OnceLock::from(())), Gate::default());
        for i in 0..10 {
            assert_eq!(frames.at(f64::from(i), "slow", &closed), None);
        }
        frames.begun(1);
        frames.until(10.0, "quick", &open, "quick 2");
        assert_eq!(frames.at(10.0, "slow", &closed), None, "the other folder's files are not shown as this one's");
        closed.set(()).unwrap();
        frames.until(10.0, "slow", &closed, "slow 1");
        assert_eq!(frames.reads.load(Ordering::SeqCst), 2);
    }

    /// The window shows what the read finds: folders, then the files a session can take in.
    #[test]
    fn the_workspace_window_lists_folders_and_the_files_a_session_takes_in() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Takes")).unwrap();
        for name in ["Bass.wav", "Notes.txt"] {
            std::fs::write(dir.path().join(name), []).unwrap();
        }
        let h = window_showing(dir.path());
        let top = |label: &str| h.query_by_label(label).map(|entry| entry.rect().top());
        assert!(top("Takes, folder").unwrap() < top("Bass.wav").unwrap());
        assert_eq!(top("Notes.txt"), None);
    }

    /// A folder can go away while its row is still listed; opening it then must not show an empty folder.
    #[test]
    fn the_workspace_window_says_when_a_folder_cannot_be_read() {
        let dir = tempfile::tempdir().unwrap();
        let said = |h: &Harness<'_, SoundApp>| h.query_by_label_contains("This folder can't be read").is_some();
        assert!(!said(&window_showing(dir.path())), "an empty folder can be read");
        assert!(said(&window_showing(&dir.path().join("Gone"))));
    }

    /// The Workspace window on `dir`, once the folder has been read.
    fn window_showing(dir: &std::path::Path) -> Harness<'static, SoundApp> {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.show_workspace = true;
        app.ui.workspace_dir = dir.to_str().unwrap().to_owned();
        // The bundled fonts, all a test has, lack the ⬆ of the button.
        let builder = Harness::builder().allow_missing_glyphs().with_context_setup(crate::framework::install_headless);
        let mut h = builder.build_ui_state(|ui, app| workspace(app, ui.ctx()), app);
        let give_up = Instant::now() + Duration::from_secs(60);
        while h.query_by_label("Reading the folder…").is_some() {
            assert!(Instant::now() < give_up, "the folder's content never came");
            h.step();
        }
        h
    }
}

#[cfg(test)]
mod latency_tests {
    use super::*;

    #[test]
    fn the_latency_row_says_the_input_is_not_open_before_one_is_opened() {
        // No recorder yet: the input opens on the first record or monitor, so there is no input
        // stream that could have reported anything.
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        assert_eq!(latency_line(&app), "output not reported · input not open");
    }

    #[test]
    fn an_open_input_that_reports_nothing_reads_not_reported() {
        assert_eq!(latency_text(None, true, None), "output not reported · input not reported");
        assert_eq!(latency_text(Some((321, 6.6875)), true, Some((302, 6.2917))), "output 6.7 ms (321 samples) · input 6.3 ms (302 samples)");
        assert_eq!(latency_text(Some((321, 6.6875)), false, None), "output 6.7 ms (321 samples) · input not open");
    }
}

#[cfg(test)]
mod step_entry_tests {
    use super::plays_after_queue;
    use soundcraft_engine::{Engine, TransportRequest as R};

    /// The MIDI Keyboard window step-enters only while stopped, counting a Play or Record that a
    /// shortcut asked for earlier in the same pass: the host runs it before the step's Locate.
    #[test]
    fn a_play_or_record_waiting_in_this_pass_counts_as_playing() {
        let mut e = Engine::default();
        assert!(!plays_after_queue(&e), "stopped, nothing waiting");
        let range = soundcraft_time::Range::new(0, 48_000);
        for r in [
            R::Play,
            R::PlayFrom(480_000),
            R::PlaySelection,
            R::PlayRange(range),
            R::HalfSpeed,
            R::Record(Default::default()),
            R::RecordInto(range, Default::default()),
            R::TogglePlay,
        ] {
            e.transport_requests = vec![r.clone()];
            assert!(plays_after_queue(&e), "{r:?} waiting");
        }
        e.transport_requests = vec![R::Play, R::Stop];
        assert!(!plays_after_queue(&e), "Play then Stop ends stopped");
        e.transport_requests = vec![R::Record(Default::default()), R::CancelTake];
        assert!(!plays_after_queue(&e), "Record then Cancel ends stopped");
        e.transport_requests = vec![R::Locate(0)];
        assert!(!plays_after_queue(&e), "a Locate alone does not play");
    }
}
