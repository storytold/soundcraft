//! What the preferences (Setup › Preferences) change in the app's own commands and windows. Those that change an engine
//! command are in the engine, and those of one window beside what they change.

use orion_model::TrackId;
use serde_json::{Value, json};

use crate::SoundApp;
use crate::localization::text;

/// Preview fragments heard while winding, seconds of the wall clock.
const WIND_STEP: f64 = 0.12;

/// What the last frame left, to see what changed since.
#[derive(Default)]
pub struct Followed {
    recording: bool,
    selected: Vec<TrackId>,
    insertion: i64,
    midi_editor: bool,
    /// Play records again: the pass before this one did, and Transport Record Lock is on.
    record_again: bool,
    /// Fast Forward (`true`) or Rewind goes on by itself, and when it last moved on.
    wind: Option<(bool, f64)>,
    tool_tips: Option<f32>,
    backup: Option<(std::time::Instant, u64)>,
}

thread_local! {
    /// The notes' colours go by their velocity ([`note_shade`]).
    static VELOCITY_COLORS: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// The velocity a note is coloured by: its own, or one for all (Preferences › MIDI Note Color Shows Velocity).
pub(crate) fn note_shade(velocity: u8) -> u8 {
    if VELOCITY_COLORS.get() { velocity } else { 110 }
}

/// Before a command runs: what it does by the preferences, and whether it is done with that.
pub(crate) fn before(app: &mut SoundApp, id: &mut String, params: &mut Value) -> Option<Result<Value, String>> {
    let prefs = &app.engine.prefs;
    match id.as_str() {
        "transport.rewind" | "transport.fast_forward" if prefs.on("wind_latch") && params.get("seconds").is_none() => {
            let forward = id == "transport.fast_forward";
            let again = app.followed.wind.take().is_some_and(|(was, _)| was == forward);
            if again {
                let _ = app.run("transport.stop", json!({}));
            } else {
                app.followed.wind = Some((forward, app.uptime));
            }
            return Some(Ok(json!({"winding": !again})));
        }
        "transport.play" if app.followed.record_again && prefs.on("transport_record_lock") => *id = "transport.record".into(),
        "file.import_audio" if !prefs.on("import_copies") && params.get("link").is_none() && params.get("media_folder").is_none() => {
            if let Some(p) = params.as_object_mut() {
                p.insert("link".into(), json!(true));
            }
        }
        _ => {}
    }
    if matches!(id.as_str(), "transport.stop" | "transport.play" | "transport.toggle" | "transport.record" | "transport.rtz" | "transport.go_to_end")
    {
        app.followed.wind = None;
    }
    if id == "transport.stop" && !app.engine.transport.recording {
        app.followed.record_again = false;
    }
    None
}

/// After a command ran and gave `v`.
pub(crate) fn after(app: &mut SoundApp, id: &str, params: &Value) {
    match id {
        "session.new" => {
            let seconds = app.engine.prefs.number("edit_length");
            let [x0, _, x1, _] = app.edit_layout.timeline;
            let width = if x1 > x0 { f64::from(x1 - x0) } else { 1200.0 };
            if seconds > 0.0 {
                let per_px = app.engine.session().sample_rate.as_f64() * seconds / width;
                let _ = app.engine.execute("view.zoom_set", &json!({"samples_per_px": per_px}));
            }
        }
        "session.close" if app.engine.prefs.on("dashboard_after_close") => app.ui.show_dashboard = true,
        "markers.recall" => {
            let number = params.get("number").and_then(Value::as_u64);
            let marker = app.engine.session().markers.iter().find(|m| Some(u64::from(m.number)) == number);
            let Some((at, track)) = marker.map(|m| (m.start, m.track)) else { return };
            if let Some(track) = track.filter(|_| app.engine.prefs.on("recall_marker_track")) {
                let _ = app.engine.execute("edit.select", &json!({"tracks": [track.0]}));
                app.edit_scroll_into_view = Some(track);
            }
            if app.engine.prefs.on("machine_chases") {
                app.locate_machine(at);
            }
        }
        _ => {}
    }
}

/// Once a frame, before the windows are drawn.
pub(crate) fn follow(app: &mut SoundApp, ctx: &egui::Context) {
    if app.engine.prefs != app.ui.prefs {
        adopt(app);
    }
    crate::meter_look::follow(&app.engine.prefs);
    VELOCITY_COLORS.set(app.engine.prefs.on("note_velocity_colors"));
    orion_midi::set_middle_c(3 + app.engine.prefs.choice("middle_c") as i32);
    tool_tips(app, ctx);
    let recording = app.engine.transport.recording;
    if std::mem::replace(&mut app.followed.recording, recording) && !recording {
        app.followed.record_again = app.engine.prefs.on("transport_record_lock");
        if !app.engine.prefs.on("track_record_lock") {
            let armed: Vec<_> = app.engine.session().tracks.iter().filter(|t| t.mixer.record_arm).map(|t| t.id.0).collect();
            if !armed.is_empty() {
                let _ = app.run("mix.record_arm", json!({"tracks": armed, "value": false}));
            }
        }
    }
    selection(app);
    wind(app, ctx);
    backup(app);
}

/// The engine and the player follow the preferences as they are now.
fn adopt(app: &mut SoundApp) {
    app.engine.prefs = app.ui.prefs.clone();
    app.give_player_session();
}

fn tool_tips(app: &mut SoundApp, ctx: &egui::Context) {
    let prefs = &app.engine.prefs;
    let delay = if prefs.on("tool_tips") { prefs.number("tool_tip_delay") as f32 } else { f32::INFINITY };
    if ctx.global_style().interaction.tooltip_delay != delay || app.followed.tool_tips != Some(delay) {
        app.followed.tool_tips = Some(delay);
        ctx.all_styles_mut(|s| s.interaction.tooltip_delay = delay);
    }
}

/// The windows, and the machine, that go where the selection goes.
fn selection(app: &mut SoundApp) {
    let edit = &app.engine.session().edit;
    let (selected, insertion) = (edit.selected_tracks.clone(), edit.selection.start);
    if app.followed.selected != selected {
        let first = app.engine.session().tracks.iter().map(|t| t.id).find(|t| selected.contains(t));
        app.followed.selected = selected;
        if app.engine.prefs.on("edit_follows_selection") {
            app.edit_scroll_into_view = first.or(app.edit_scroll_into_view);
        }
        if app.engine.prefs.on("mix_follows_selection") {
            app.mix_scroll_into_view = first.or(app.mix_scroll_into_view);
        }
    }
    if std::mem::replace(&mut app.followed.insertion, insertion) != insertion && !app.is_playing() && app.engine.prefs.on("machine_follows_edit") {
        app.locate_machine(insertion);
    }
    let open = app.ui.midi_window || app.ui.show_midi_editor || app.ui.show_score;
    if !std::mem::replace(&mut app.followed.midi_editor, open) && open && app.engine.prefs.on("close_range_on_open") {
        let _ = app.engine.execute("edit.select", &json!({"start": insertion, "end": insertion}));
    }
}

/// Fast Forward and Rewind that go on until they are stopped.
fn wind(app: &mut SoundApp, ctx: &egui::Context) {
    let Some((forward, last)) = app.followed.wind else { return };
    ctx.request_repaint_after_secs(0.03);
    let passed = app.uptime - last;
    if passed < WIND_STEP {
        return;
    }
    let heard = app.engine.prefs.on("wind_audio") && forward;
    let speed = app.engine.prefs.number("wind_speed") / 100.0;
    let way = app.engine.session().sample_rate.samples(passed * speed);
    let from = app.position();
    let to = if forward { from.saturating_add(way) } else { (from - way).max(0) };
    app.followed.wind = Some((forward, app.uptime));
    if app.is_playing() != heard {
        // Stopping would end it here, so it is asked of the transport itself.
        if heard { app.play_from_selection() } else { app.stop_play() }
    }
    let _ = app.engine.execute("transport.locate", &json!({"at": to}));
    if to == 0 {
        app.followed.wind = None;
    }
}

/// A copy of the changed session beside its file every few minutes, the oldest ones making room.
fn backup(app: &mut SoundApp) {
    let prefs = &app.engine.prefs;
    let Some(path) = app.engine.path.clone().filter(|_| prefs.on("backups") && !app.engine.transport.recording) else { return };
    let now = std::time::Instant::now();
    let (last, revision) = *app.followed.backup.get_or_insert((now, app.engine.revision));
    if now.duration_since(last).as_secs_f64() < prefs.number("backup_minutes") * 60.0 || revision == app.engine.revision {
        return;
    }
    let kept = prefs.number("backups_kept") as usize;
    app.followed.backup = Some((now, app.engine.revision));
    app.capture_plugin_states();
    if let Err(e) = write_backup(app, std::path::Path::new(&path), kept) {
        log::warn!("session backup: {e}");
        app.ui.say(crate::localized_format!("The session's backup couldn't be written: {error}", error = e));
    }
}

/// The backups of the session at `path`, by number.
fn backups_of(path: &std::path::Path) -> Vec<(u32, std::path::PathBuf)> {
    let Some((folder, name)) = path.parent().zip(path.file_stem().and_then(std::ffi::OsStr::to_str)) else { return Vec::new() };
    let start = format!("{name}.backup-");
    let number = |file: &str| orion_model::is_session_path(file).then(|| file.strip_prefix(&start)?.rsplit_once('.')?.0.parse().ok())?;
    let found = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut all: Vec<_> = found.filter_map(|f| Some((number(f.file_name().to_str()?)?, f.path()))).collect();
    all.sort_unstable();
    all
}

fn write_backup(app: &SoundApp, path: &std::path::Path, kept: usize) -> Result<(), String> {
    let have = backups_of(path);
    let next = have.last().map_or(1, |(n, _)| n.saturating_add(1));
    let name = path.file_stem().and_then(std::ffi::OsStr::to_str).ok_or("the session's file has no name")?;
    let to = path.with_file_name(format!("{name}.backup-{next:03}.orion"));
    orion_engine::io::save_copy(&app.engine, &to.to_string_lossy()).map_err(|e| e.to_string())?;
    for (_, old) in have.iter().take((have.len() + 1).saturating_sub(kept.max(1))) {
        std::fs::remove_file(old).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// A backup of the open session now, for tests.
#[doc(hidden)]
pub fn write_backup_for_test(app: &SoundApp) {
    if let Some(path) = &app.engine.path {
        let _ = write_backup(app, std::path::Path::new(path), app.engine.prefs.number("backups_kept") as usize);
    }
}

/// `ui.preference`: `{name, value?}` reads or sets one preference; without a name, every one is read.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let Some(name) = p.get("name").and_then(Value::as_str) else {
        let all = orion_engine::prefs::PREFS.iter().map(|p| (p.key.to_string(), json!(app.ui.prefs.number(p.key))));
        return Ok(Value::Object(all.collect()));
    };
    if orion_engine::prefs::pref(name).is_none() {
        return Err(format!("no preference `{name}`"));
    }
    if let Some(value) = p.get("value") {
        let value = value.as_f64().or_else(|| value.as_bool().map(|on| f64::from(u8::from(on)))).ok_or("`value` must be a number or a bool")?;
        if !app.ui.prefs.set(name, value) {
            return Err("`value` must be a number".into());
        }
        adopt(app);
    }
    Ok(json!({"name": name, "value": app.ui.prefs.number(name)}))
}

/// The buttons of the window that do something at once.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    ResetHints,
    SaveLogs,
    ResetMeters,
    CurrentFold,
}

pub(crate) fn act(app: &mut SoundApp, act: Act) {
    match act {
        Act::ResetHints => {
            app.ui.asio_hint_off = false;
            app.ui.say(text("The messages that were put away show again.").to_string());
        }
        Act::CurrentFold => {
            let _ = app.run("window.downmix", json!({"value": true}));
        }
        Act::SaveLogs => crate::services::save_logs(app),
        Act::ResetMeters => {
            for key in ["meters_linked", "track_meters", "master_meters", "meter_decay", "meter_high", "meter_low", "peak_hold", "clip_hold"] {
                if let Some(p) = orion_engine::prefs::pref(key) {
                    app.ui.prefs.set(key, p.default());
                }
            }
        }
    }
}
