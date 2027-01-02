//! More Options toggles, the Setup menu (hardware, playback engine, I/O, timecode, click,
//! shortcuts, MIDI setup) and File › Import › Session Data.
use super::{CommandSpec, always, bad, command_specs, i64_or, list_param, not_a_list, str_param, track_param, tracks_param};

use super::more_util::{midi_settings_of_copy, set_text, store_value, text, text_value, toggle_flag, unused, values_with_prefix};
use crate::{Engine, EngineError, Result, SrcQuality, cmd};
use serde_json::{Value, json};
use soundcraft_model::{BusId, ChannelFormat, ClipContent, Group, GroupId, OutputPath, Route, Session, SourceId, TrackId, TrackKind};
use soundcraft_time::{TimeFormat, Timecode};
use std::path::Path;

/// An Options toggle; an `unused` one as in `view_more.rs`.
macro_rules! option {
    (unused $id:literal, $label:literal, $flag:literal) => {
        cmd!(noundo $id, $label, ["Options"], None, "{value?: bool} (toggles when omitted) — nothing uses this setting yet: it is only saved with the session", always, |e, p| toggle_flag(e, p, $flag).map(unused))
    };
    ($id:literal, $label:literal, $flag:literal) => {
        cmd!(noundo $id, $label, ["Options"], None, "{value?: bool} (toggles when omitted)", always, |e, p| toggle_flag(e, p, $flag))
    };
}

/// Options › MIDI Thru: on unless the session holds [`soundcraft_mix::NO_MIDI_THRU`], so it is
/// on by default.
fn midi_thru(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session_mut();
    let on = p.get("value").and_then(Value::as_bool).unwrap_or(!soundcraft_mix::midi_thru_enabled(s));
    s.edit.set_flag(soundcraft_mix::NO_MIDI_THRU, !on);
    // The flag this option was stored as before it did anything.
    s.edit.set_flag("options.midi_thru", false);
    Ok(json!({"value": on}))
}

const MIDI_FILTER_KINDS: [&str; 8] = ["notes", "pitch_bend", "mono_aftertouch", "poly_aftertouch", "program", "cc", "sysex", "realtime"];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "options.destructive_punch", "DestructivePunch", ["Options"], None, "{value?: bool} (toggles when omitted) — one Record mode at a time: on turns the others off", always, |e, p| {
            // As `toggle_flag` does: only a missing `value` toggles; any other non-boolean changes nothing.
            if p.get("value").is_some_and(|v| !v.is_boolean()) {
                return Err(bad("options.destructive_punch", "value must be true or false, or left out to toggle"));
            }
            let mut r = super::options::record_mode(e, p, "destructive_punch")?;
            r["flag"] = json!("options.destructive_punch");
            Ok(r)
        }),
        option!("options.transport_online", "Transport Online", "options.transport_online"),
        option!(unused "options.dynamic_transport", "Dynamic Transport", "options.dynamic_transport"),
        option!(
            unused "options.marker_target_follows_selection",
            "Marker Target Follows First Selected Track",
            "options.marker_target_follows_first_selected_track"
        ),
        cmd!(
            noundo "options.midi_thru",
            "MIDI Thru",
            ["Options"],
            None,
            "{value?: bool} (toggles when omitted; on by default) — live MIDI input plays through record-enabled and input-monitored MIDI and instrument tracks: their instrument and their MIDI output. Recording does not depend on it",
            always,
            midi_thru
        ),
        option!(unused "options.auto_spot_clips", "Auto-Spot Clips", "options.auto_spot_clips"),
        option!("options.keyboard_lock", "Edit/Tool Mode Keyboard Lock", "options.edit_tool_mode_keyboard_lock"),
        option!(unused "options.calibration_mode", "Calibration Mode", "options.calibration_mode"),
        option!(unused "options.midi_live_mode", "MIDI Live Mode", "options.midi_live_mode"),
        option!("options.low_latency_monitoring", "Low Latency Monitoring", "options.low_latency_monitoring"),
        // Off by default: arming a track does not feed its input to the outputs (#42). The flag is
        // `soundcraft_mix::MONITOR_ARMED_INPUT`.
        option!("options.monitor_record_enabled_input", "Monitor Input on Record-Enabled Tracks", "options.monitor_record_enabled_input"),
        cmd!(
            "options.prepare_dpe_tracks",
            "Prepare DPE Tracks",
            ["Options"],
            None,
            "{tracks?} — consolidates each record-armed (or given) audio track into one continuous clip for destructive punch",
            always,
            prepare_dpe
        ),
        cmd!(
            noundo "setup.hardware",
            "Hardware...",
            ["Setup"],
            None,
            "{device?: output name, buffer_size?: 16..=8192 or null, record_offset?: whole samples within ±96000, input_offsets?: [{first, last?, samples}]} — output device and buffer, the record offset, and per-input offsets for inputs first..=last (from 1) whose takes are placed samples later, replacing every range (desktop app only; no reopen). Applied only in the desktop app (Playback Engine window / ui.audio_device), which returns the open device, its latency and both offsets, and `pending: true` while an output that has not answered yet may still be taken up. Headless checks record_offset and input_offsets as the desktop app does (refusing a bad one before changing anything) but keeps only the device and buffer size (not the offsets), and returns applied: false and record_offset and input_offsets: null, with a note saying so when an offset was given; buffer_size is null and buffer_default true when unset. Any integer in range, not rounded to the window's power-of-two sizes. Sample rate is the session's",
            always,
            |e, p| engine_settings(e, p, "setup.hardware")
        ),
        cmd!(
            noundo "setup.playback_engine",
            "Playback Engine...",
            ["Setup"],
            None,
            "{device?: output name, buffer_size?: 16..=8192 or null, record_offset?: whole samples within ±96000, input_offsets?: [{first, last?, samples}], delay_compensation?: bool} — device, buffer, record offset and input offsets as setup.hardware (applied only in the desktop app, or via ui.audio_device); delay_compensation is applied here too. Headless returns applied: false and does not invent a buffer",
            always,
            |e, p| engine_settings(e, p, "setup.playback_engine")
        ),
        cmd!(
            noundo "setup.src_quality",
            "Sample Rate Conversion Quality",
            [],
            None,
            "{quality?: low|medium|good|better|best} — how audio at another sample rate is converted to the session's as it comes in (import, session open, sampler load, recorded take); returns {quality}. This computer's setting, not saved in the session; the desktop app sets it from Preferences › Processing, and a new engine starts at better",
            always,
            src_quality
        ),
        cmd!(noundo "setup.disk_allocation", "Disk Allocation...", ["Setup"], None, "{path?: string|null, track?} — session or track recording folder, empty or null resets", always, disk_allocation),
        cmd!(noundo "setup.disk_cache", "Disk Cache", [], None, "{limit_mb?: 128..=65536, or null for the default, which goes by how much memory the computer has} — the most memory all files played from disk may keep together; kept for the app, not the session. Returns limit_mb, used_mb and, after a change, saved", always, crate::disk_cache::command),
        cmd!(noundo "setup.peripherals", "Peripherals...", ["Setup"], None, "{settings?: {name: number|bool|string}} — control surface / sync device settings", always, peripherals),
        cmd!(
            "setup.io",
            "I/O...",
            ["Setup"],
            None,
            "{action?: list|create_bus|rename_bus|delete_bus|create_output|set_output|rename_output|delete_output|default_outputs, name?, new_name?, format?: stereo, first_channel?: 0, channels?: device outputs (default_outputs)} — a bus or output may not take a name track routing reads as a built-in route (none, no input, no output, main, out 1-2, master, any case); only the first output path, the main output, may take main, out 1-2 or master, and it cannot be deleted",
            always,
            io_setup
        ),
        cmd!(
            "setup.current_timecode",
            "Current Timecode Position...",
            ["Setup"],
            None,
            "{timecode: 'HH:MM:SS:FF'} — sets the session start so the insertion point reads this timecode; one the session's timecode rate doesn't have is refused",
            always,
            current_timecode
        ),
        cmd!(noundo "setup.current_feet_frames", "Current Feet+Frames Position...", ["Setup"], None, "{feet_frames: 'F+FF'} — the feet+frames reading at the insertion point", always, current_feet_frames),
        cmd!(noundo "setup.external_timecode_offset", "External Timecode Offset...", ["Setup"], None, "{frames?: ±, samples?: ±} — offset applied to incoming timecode", always, |e, p| offset_setting(e, p, "sync.external_offset")),
        cmd!(noundo "setup.video_sync_offset", "Video Sync Offset...", ["Setup"], None, "{frames?: ±, samples?: ±} — offset between audio and video playback", always, |e, p| offset_setting(e, p, "video.sync_offset")),
        cmd!(noundo "setup.click_countoff", "Click/Countoff...", ["Setup"], None, "{volume_db?: -60..12, accent_note?: 0..127, normal_note?: 0..127, accent_velocity?, normal_velocity?, note_value?: null|1|2|4|8|16|32|64, dotted?: bool, countoff?: bool, countoff_bars?: 1..16, only_during_record?: bool}", always, click_countoff),
        cmd!(query "setup.keyboard_shortcuts", "Keyboard Shortcuts...", ["Setup"], None, "{filter?} — every command shortcut", always, |_, p| {
            let f = str_param(p, "filter").map(str::to_ascii_lowercase);
            let rows: Vec<Value> = command_specs()
                .iter()
                .filter_map(|c| c.shortcut.map(|sc| (c, sc)))
                .filter(|(c, _)| f.as_ref().is_none_or(|f| c.id.contains(f.as_str()) || c.label.to_ascii_lowercase().contains(f.as_str())))
                .map(|(c, sc)| json!({"id": c.id, "label": c.label, "menu": c.menu.join(" > "), "shortcut": sc}))
                .collect();
            Ok(json!({"shortcuts": rows}))
        }),
        cmd!(noundo "setup.midi_studio", "MIDI Studio...", ["Setup", "MIDI"], None, "{devices?: [names], open?: bool} — device names kept in the session; the desktop app also reports the MIDI input ports as the system names them (`ports`) and, with `open` or from the menu, opens the system's MIDI studio setup (macOS: Audio MIDI Setup)", always, |e, p| {
            // Only the desktop app can open the system's MIDI setup (its `run_ui_command` takes this command first).
            if p.get("open").and_then(Value::as_bool) == Some(true) {
                return Err(bad("setup.midi_studio", "opening the system's MIDI studio setup needs the desktop app"));
            }
            let s = e.session_mut();
            if let Some(a) = p.get("devices").and_then(Value::as_array) {
                let names: Vec<&str> = a.iter().filter_map(Value::as_str).take(64).collect();
                set_text(&mut s.edit, "midi.studio.devices", Some(&names.join("|")));
            }
            let devices: Vec<String> = text(&s.edit, "midi.studio.devices").map(|t| t.split('|').map(str::to_string).collect()).unwrap_or_default();
            Ok(json!({"devices": devices}))
        }),
        cmd!(noundo "setup.midi_beat_clock", "MIDI Beat Clock...", ["Setup", "MIDI"], None, "{enabled?: bool, offset?: samples, destination?: name}", always, |e, p| {
            let s = e.session_mut();
            if let Some(v) = p.get("enabled").and_then(Value::as_bool) {
                s.edit.set_flag("midi.beat_clock", v);
            }
            store_value(&mut s.edit, p, "offset", "midi.beat_clock.offset", -1e7, 1e7);
            if let Some(d) = str_param(p, "destination") {
                set_text(&mut s.edit, "midi.beat_clock.destination", Some(d));
            }
            Ok(json!({"enabled": s.edit.flag("midi.beat_clock"), "offset": s.edit.value("midi.beat_clock.offset", 0.0), "destination": text(&s.edit, "midi.beat_clock.destination")}))
        }),
        cmd!(noundo "setup.midi_input_filter", "MIDI Input Filter...", ["Setup", "MIDI"], None, "{mode?: all|only|all_except, kinds?: [notes|pitch_bend|mono_aftertouch|poly_aftertouch|program|cc|sysex|realtime], filter?: [...], allow?: [...]} — filtered kinds are not recorded", always, midi_filter),
        cmd!(noundo "setup.midi_input_devices", "MIDI Input Devices...", ["Setup", "MIDI"], None, "{enable?: [names], disable?: [names]}", always, midi_inputs),
        cmd!(noundo "setup.transcription_settings", "Transcription Settings...", ["Setup"], None, "{enabled?: bool, language?: 'en'}", always, |e, p| {
            let s = e.session_mut();
            if let Some(v) = p.get("enabled").and_then(Value::as_bool) {
                s.edit.set_flag("transcription.enabled", v);
            }
            if let Some(l) = str_param(p, "language") {
                set_text(&mut s.edit, "transcription.language", Some(l));
            }
            Ok(json!({"enabled": s.edit.flag("transcription.enabled"), "language": text(&s.edit, "transcription.language").unwrap_or_else(|| "en".into())}))
        }),
        cmd!(
            "file.import_session_data",
            "Session Data...",
            ["File", "Import"],
            Some("Alt+Shift+I"),
            "{path, tracks?: [names]} — imports tracks (clips, playlists, mixer, automation, audio, movies, and the groups that link them) from another session",
            always,
            import_session_data
        ),
    ]
}

/// `setup.src_quality`: sets the engine's conversion quality, or reads it back. The document is
/// not touched, so the session is not modified and there is nothing to undo.
fn src_quality(e: &mut Engine, p: &Value) -> Result<Value> {
    if let Some(v) = p.get("quality") {
        let q = v.as_str().and_then(SrcQuality::parse).ok_or_else(|| bad("setup.src_quality", "`quality` is low, medium, good, better or best"))?;
        e.set_src_quality(q);
    }
    Ok(json!({"quality": e.src_quality().id()}))
}

fn prepare_dpe(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "options.prepare_dpe_tracks";
    let s = e.session();
    let tracks: Vec<TrackId> = if p.get("tracks").is_some() || p.get("track").is_some() {
        tracks_param(e, id, p)?
    } else {
        s.tracks.iter().filter(|t| t.mixer.record_arm).map(|t| t.id).collect()
    };
    let tracks: Vec<TrackId> = tracks.into_iter().filter(|t| s.track(*t).is_some_and(|x| x.kind == TrackKind::Audio)).collect();
    if tracks.is_empty() {
        return Err(bad(id, "record-enable (or pass) the audio tracks to prepare"));
    }
    let end = s.content_end();
    if end <= 0 {
        return Err(bad(id, "there is no audio to prepare"));
    }
    let r = soundcraft_time::Range::new(0, end);
    if tracks.iter().any(|&t| crate::edit::holds_locked(e.session(), t, crate::io::bounded_to_track(e.session(), t, r))) {
        return Err(bad(id, crate::edit::LOCKED_IN_RANGE));
    }
    let mut n = 0;
    for t in tracks {
        // Each track keeps its own length (its material plus a second), as before.
        let tr = crate::io::bounded_to_track(e.session(), t, r);
        if crate::io::consolidate(e, id, t, tr)? {
            n += 1;
        }
    }
    e.session_mut().edit.set_flag("options.dpe_prepared", true);
    Ok(json!({"prepared": n}))
}

/// A `buffer_size` argument: absent, cleared (`null`), or an integer in 16..=8192.
enum BufferParam {
    Skip,
    Clear,
    Set(u64),
}

/// Same range as `ui.audio_device`. Out of range and non-numbers error; there is no clamp and no
/// power-of-two rounding (the Playback Engine window lists those sizes, the command keeps the number).
fn buffer_param(id: &str, p: &Value) -> Result<BufferParam> {
    match p.get("buffer_size") {
        None => Ok(BufferParam::Skip),
        Some(Value::Null) => Ok(BufferParam::Clear),
        Some(v) => {
            let n = v.as_u64().filter(|n| (16..=8192).contains(n)).ok_or_else(|| bad(id, "`buffer_size` must be a number in 16..=8192 or null"))?;
            Ok(BufferParam::Set(n))
        }
    }
}

/// `device` as `ui.audio_device`'s `output`: a name, or `null`/empty to clear. Absent leaves it.
fn device_param<'a>(id: &str, p: &'a Value) -> Result<Option<Option<&'a str>>> {
    match p.get("device") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::String(name)) => Ok(Some((!name.is_empty()).then_some(name.as_str()))),
        Some(_) => Err(bad(id, "`device` must be a string or null")),
    }
}

/// `record_offset` as the desktop app takes it: whole samples within ±[`crate::RECORD_OFFSET_LIMIT`].
fn record_offset_param(id: &str, p: &Value) -> Result<()> {
    let limit = crate::RECORD_OFFSET_LIMIT;
    match p.get("record_offset") {
        None => Ok(()),
        Some(v) if v.as_i64().is_some_and(|n| (-limit..=limit).contains(&n)) => Ok(()),
        Some(_) => Err(bad(id, format!("`record_offset` must be a whole number of samples within ±{limit}"))),
    }
}

/// `input_offsets` as the desktop app takes it ([`crate::input_offsets::parse`]): ranges of
/// inputs 1..=1024 that don't overlap, each with whole samples within
/// ±[`crate::RECORD_OFFSET_LIMIT`], at most 64 of them.
fn input_offsets_param(id: &str, p: &Value) -> Result<()> {
    match p.get("input_offsets") {
        None => Ok(()),
        Some(v) => crate::input_offsets::parse(v).map(|_| ()).map_err(|err| bad(id, err)),
    }
}

/// Headless `setup.hardware` / `setup.playback_engine`. Playback never reads `engine.device` or
/// `engine.buffer_size` (only this command does); they are kept so a later call can report the
/// request. The result says `applied: false` and leaves `buffer_size` null until one was stored;
/// `buffer_default` is true while none is, so the result has the desktop app's keys.
/// A `record_offset` and `input_offsets` are checked as the desktop app checks them, before
/// anything changes, but there is no recorder to place takes with them, so they are not kept and
/// are reported as null.
fn engine_settings(e: &mut Engine, p: &Value, id: &str) -> Result<Value> {
    let buffer = buffer_param(id, p)?;
    let device = device_param(id, p)?;
    record_offset_param(id, p)?;
    input_offsets_param(id, p)?;
    if id == "setup.playback_engine"
        && let Some(on) = p.get("delay_compensation").and_then(Value::as_bool)
    {
        e.session_mut().edit.delay_compensation = on;
    }
    let s = e.session_mut();
    match buffer {
        BufferParam::Skip => {}
        BufferParam::Clear => {
            s.edit.values.remove("engine.buffer_size");
        }
        BufferParam::Set(n) => {
            s.edit.values.insert("engine.buffer_size".into(), n as f64);
        }
    }
    if let Some(name) = device {
        set_text(&mut s.edit, "engine.device", name);
    }
    // Exact integers only: a hand-edited fraction is not reported as a buffer size.
    let buffer_size = s.edit.values.get("engine.buffer_size").copied().and_then(|v| {
        let n = v as u64;
        (v.is_finite() && (n as f64) == v).then_some(n)
    });
    let mut r = json!({
        "applied": false,
        "device": text(&s.edit, "engine.device"),
        "buffer_size": buffer_size,
        "buffer_default": buffer_size.is_none(),
        "sample_rate": s.sample_rate.hz(),
        "bit_depth": s.bit_depth,
        "delay_compensation": s.edit.delay_compensation,
        "record_offset": Value::Null,
        "input_offsets": Value::Null,
    });
    // Offsets that were asked for: say in so many words that they were not kept.
    let given: Vec<&str> = ["record_offset", "input_offsets"].into_iter().filter(|k| p.get(*k).is_some()).collect();
    if !given.is_empty() {
        let (verb, them) = if given.len() == 1 { ("is", "it") } else { ("are", "them") };
        r["note"] = json!(format!(
            "{} {verb} not stored headless: a take recorded here (`soundcraft-cli`, headless MCP) is placed without {them}, and only the desktop app applies {them}",
            given.join(" and ")
        ));
    }
    Ok(r)
}

fn disk_allocation(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.disk_allocation";
    let t = track_param(e, id, p, "track")?;
    if let Some(value) = p.get("path") {
        // Sessions can retain a folder for any track. Only audio tracks plan take files.
        let path = if value.is_null() { "" } else { value.as_str().ok_or_else(|| bad(id, "path must be a string or null"))?.trim() };
        if path.len() > 32768 || path.contains('\0') {
            return Err(bad(id, "invalid recording folder"));
        }
        let mut path = path.to_owned();
        if !path.is_empty() {
            crate::io::validate_allocation(std::path::Path::new(&path))?;
            // A confined command can delegate recording to a later desktop action.
            // Bind its checked path now so Save As cannot rebase that authority.
            if crate::file_access::current().is_some_and(|roots| !roots.is_local()) {
                let base = e.path.as_deref().and_then(|p| std::path::Path::new(p).parent()).unwrap_or(std::path::Path::new("."));
                let dest = base.join(&path);
                // Older sessions trimmed at 200 characters. Refuse an ambiguous
                // relative setting if trimming a space would expose another link.
                if path.chars().nth(199).is_some_and(char::is_whitespace) && std::path::Path::new(&path).is_relative() {
                    crate::file_access::check_write(base.join(text_value(&path))).map_err(EngineError::Io)?;
                }
                crate::file_access::check_write(&dest).map_err(EngineError::Io)?;
                let full = std::path::absolute(dest).map_err(|err| EngineError::Io(err.to_string()))?;
                crate::io::validate_allocation(&full)?;
                path = full.into_os_string().into_string().map_err(|_| bad(id, "recording folder is not valid Unicode"))?;
            }
            crate::file_access::check_write(&path).map_err(EngineError::Io)?;
        }
        let key = t.map_or_else(|| "disk.root".to_string(), |t| format!("disk.track.{}", t.0));
        let prefix = format!("{key}=");
        let mount_prefix = format!("{key}.mount=");
        let flags = &mut e.session_mut().edit.flags;
        flags.retain(|f| !f.starts_with(&prefix) && !f.starts_with(&mount_prefix));
        if !path.is_empty() {
            // An unplugged drive can leave a writable directory at the same path.
            #[cfg(unix)]
            if Path::new(&path).is_absolute()
                && let Some(mount) = crate::io::mount_of(Path::new(&path))
                && let Some(mount) = mount.to_str()
            {
                flags.insert(format!("{mount_prefix}{mount}"));
            }
            flags.insert(format!("{prefix}{path}"));
        }
    }
    let s = e.session();
    let root = text(&s.edit, "disk.root").unwrap_or_else(|| "Audio Files".into());
    let rows: Vec<Value> = s
        .tracks
        .iter()
        .filter(|t| t.kind == TrackKind::Audio)
        .map(|t| json!({"track": t.id, "name": t.name, "path": text(&s.edit, &format!("disk.track.{}", t.id.0)).unwrap_or_else(|| root.clone())}))
        .collect();
    Ok(json!({"root": root, "tracks": rows}))
}

fn peripherals(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session_mut();
    if let Some(m) = p.get("settings").and_then(Value::as_object) {
        for (k, v) in m.iter().take(256) {
            let key: String = k.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')).take(64).collect();
            if key.is_empty() {
                continue;
            }
            let key = format!("peripherals.{key}");
            match v {
                Value::Bool(b) => s.edit.set_flag(&key, *b),
                Value::Number(n) => {
                    if let Some(x) = n.as_f64().filter(|x| x.is_finite()) {
                        s.edit.values.insert(key, x);
                    }
                }
                Value::String(t) => set_text(&mut s.edit, &key, Some(t)),
                _ => {}
            }
        }
    }
    let flags: Vec<&String> = s.edit.flags.iter().filter(|f| f.starts_with("peripherals.")).collect();
    Ok(json!({"values": values_with_prefix(&s.edit, "peripherals."), "flags": flags}))
}

fn io_state(s: &Session) -> Value {
    json!({"busses": s.busses, "outputs": s.outputs})
}

/// Disconnect every track input, output and send that used bus `bid`. Returns the send slots it emptied, for the caller
/// to mark with [`Engine::replace_send`].
fn unroute_bus(s: &mut Session, bid: BusId) -> Vec<(soundcraft_model::TrackId, usize)> {
    let mut emptied = Vec::new();
    for t in &mut s.tracks {
        if t.mixer.input == Route::Bus(bid) {
            t.mixer.input = Route::None;
        }
        if t.mixer.output == Route::Bus(bid) {
            t.mixer.output = Route::None;
        }
        for slot in 0..t.mixer.sends.len() {
            let uses = t.mixer.sends.get(slot).and_then(Option::as_ref).is_some_and(|x| x.target == Route::Bus(bid));
            if uses && super::mix::empty_send_slot(t, slot) {
                emptied.push((t.id, slot));
            }
        }
    }
    emptied
}

fn io_setup(e: &mut Engine, p: &Value) -> Result<Value> {
    let before = soundcraft_mix::listen_mode(e.session());
    let mut out = io_setup_action(e, p)?;
    // A path made or renamed to the name the AFL/PFL path holds can bring a stored PFL into effect.
    if super::afl_pfl::history_brings_solos_into_pfl(e.session(), before) {
        out["cleared"] = json!(super::afl_pfl::clear_for_pfl(e.session_mut(), before));
    }
    Ok(out)
}

fn io_setup_action(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.io";
    let action = str_param(p, "action").unwrap_or("list");
    if action == "list" {
        return Ok(io_state(e.session()));
    }
    if action == "default_outputs" {
        let channels = usize::try_from(i64_or(p, "channels", 0).clamp(0, soundcraft_mix::MAX_HARDWARE_CHANNELS as i64)).unwrap_or(0);
        default_outputs(e.session_mut(), channels);
        return Ok(io_state(e.session()));
    }
    let requested_name = str_param(p, "name").filter(|n| !n.trim().is_empty()).ok_or_else(|| bad(id, "`name` required"))?;
    let name = requested_name.trim().to_string();
    let name =
        if action == "rename_bus" { e.session().busses.iter().find(|b| b.name == requested_name).map_or(name, |b| b.name.clone()) } else { name };
    let new_name = str_param(p, "new_name").map(str::trim).filter(|n| !n.is_empty()).map(str::to_string);
    let format = match str_param(p, "format") {
        Some(f) => ChannelFormat::from_id(f).ok_or_else(|| bad(id, format!("unknown format `{f}`")))?,
        None => ChannelFormat::Stereo,
    };
    // The name a bus or output takes. Routing reads a built-in route word as that route, never
    // as this bus or output, so such a name is refused; only the first output path, which is
    // the main output, may take a name routing reads as the main output: by renaming it, or by
    // creating it when the output list is empty.
    let taken = match action {
        "create_bus" | "create_output" => Some(name.as_str()),
        "rename_bus" | "rename_output" => new_name.as_deref(),
        _ => None,
    };
    if let Some((word, route)) = taken.and_then(|n| super::track::built_in_route(n).map(|r| (n, r))) {
        let outputs = &e.session().outputs;
        let main_path = match action {
            "rename_output" => outputs.first().is_some_and(|o| o.name.eq_ignore_ascii_case(&name)),
            "create_output" => outputs.is_empty(),
            _ => false,
        };
        if !(main_path && route == Route::Main) {
            return Err(super::track::built_in_route_name_error(id, word));
        }
    }
    // A rename to the name the path already has changes nothing. It returns before `session_mut`,
    // which would record an Undo step and clear Redo.
    if let Some(to) = new_name.as_deref()
        && renames_to_own_name(e.session(), action, &name, to)
    {
        return Ok(io_state(e.session()));
    }
    let mut emptied = Vec::new();
    let s = e.session_mut();
    match action {
        "create_bus" => {
            if s.bus_by_name(&name).is_some() {
                return Err(bad(id, format!("a bus named `{name}` exists")));
            }
            check_name_free_of_outputs(s, &name)?;
            s.add_bus(&name, format);
        }
        "rename_bus" => {
            let to = new_name.ok_or_else(|| bad(id, "`new_name` required"))?;
            // An exact name first: a loaded session can hold buses that differ only in case.
            let bus = s.busses.iter().find(|b| b.name == name).or_else(|| s.bus_by_name(&name));
            let bid = bus.map(|b| b.id).ok_or_else(|| bad(id, format!("no bus `{name}`")))?;
            // The bus itself may take its own name in another case; any other bus is a clash.
            if s.busses.iter().any(|b| b.id != bid && b.name.eq_ignore_ascii_case(&to)) {
                return Err(bad(id, format!("a bus named `{to}` exists")));
            }
            check_name_free_of_outputs(s, &to)?;
            if let Some(b) = s.busses.iter_mut().find(|b| b.id == bid) {
                b.name = to;
            }
        }
        "delete_bus" => {
            let bid: BusId = s.bus_by_name(&name).map(|b| b.id).ok_or_else(|| bad(id, format!("no bus `{name}`")))?;
            s.busses.retain(|b| b.id != bid);
            emptied = unroute_bus(s, bid);
        }
        "create_output" => {
            if s.outputs.iter().any(|o| o.name.eq_ignore_ascii_case(&name)) {
                return Err(bad(id, format!("an output named `{name}` exists")));
            }
            check_name_free_of_busses(s, &name)?;
            // The first path is the main output, which carries at most `MAX_MAIN_CHANNELS`.
            if s.outputs.is_empty() && format.channels() > soundcraft_mix::MAX_MAIN_CHANNELS {
                return Err(bad(
                    id,
                    format!(
                        "the main output must have 2 to {} channels (`{}` has {})",
                        soundcraft_mix::MAX_MAIN_CHANNELS,
                        format.label(),
                        format.channels()
                    ),
                ));
            }
            let first = output_first_channel(i64_or(p, "first_channel", 0), format)?;
            s.outputs.push(OutputPath { name, first_channel: first, format });
        }
        "rename_output" => {
            let to = new_name.ok_or_else(|| bad(id, "`new_name` required"))?;
            let index = s.outputs.iter().position(|o| o.name.eq_ignore_ascii_case(&name)).ok_or_else(|| bad(id, format!("no output `{name}`")))?;
            // Two outputs with one name would be one path to every track naming it; a change of case alone is fine.
            if s.outputs.iter().enumerate().any(|(i, o)| i != index && o.name.eq_ignore_ascii_case(&to)) {
                return Err(bad(id, format!("an output named `{to}` exists")));
            }
            check_name_free_of_busses(s, &to)?;
            let old = std::mem::replace(&mut s.outputs[index].name, to.clone());
            // Tracks name their output as it was typed; the path is found without regard to case.
            rename_output_routes(s, &old, Some(&to));
        }
        "set_output" => {
            let (index, output) = s
                .outputs
                .iter_mut()
                .enumerate()
                .find(|(_, o)| o.name.eq_ignore_ascii_case(&name))
                .ok_or_else(|| bad(id, format!("no output `{name}`")))?;
            let first = i64_or(p, "first_channel", i64::from(output.first_channel));
            let format = if p.get("format").is_some() { format } else { output.format };
            if index == 0 && format != output.format {
                return Err(bad(id, "use Main output format to change the main mix width"));
            }
            output.first_channel = output_first_channel(first, format)?;
            output.format = format;
        }
        "delete_output" => {
            let index = s.outputs.iter().position(|o| o.name.eq_ignore_ascii_case(&name)).ok_or_else(|| bad(id, format!("no output `{name}`")))?;
            if index == 0 {
                return Err(bad(id, "the main output path cannot be deleted"));
            }
            let path = s.outputs.remove(index);
            // The track outputs and sends on the deleted path are reset to No Output.
            rename_output_routes(s, &path.name, None);
        }
        other => return Err(bad(id, format!("unknown action `{other}`"))),
    }
    let state = io_state(s);
    for (t, slot) in emptied {
        e.replace_send(t, slot);
    }
    Ok(state)
}

/// Whether a track output or send uses the output path `name`, or it is the AFL/PFL path.
fn output_in_use(s: &Session, name: &str) -> bool {
    let uses = |route: &Route| matches!(route, Route::Hardware(path) if path.eq_ignore_ascii_case(name));
    super::afl_pfl::is_listen_path(s, name)
        || s.tracks.iter().any(|t| uses(&t.mixer.output) || t.mixer.sends.iter().flatten().any(|send| uses(&send.target)))
}

/// Point every track output and send on the output path `old` at `new`, or at no output.
fn rename_output_routes(s: &mut Session, old: &str, new: Option<&str>) {
    super::afl_pfl::follow_output(s, old, new);
    for t in &mut s.tracks {
        let routes = std::iter::once(&mut t.mixer.output).chain(t.mixer.sends.iter_mut().flatten().map(|send| &mut send.target));
        for route in routes {
            if matches!(route, Route::Hardware(path) if path.eq_ignore_ascii_case(old)) {
                *route = new.map_or(Route::None, |new| Route::Hardware(new.to_string()));
            }
        }
    }
}

/// The Output page's Default: delete the paths no track output or send uses, give a path in use on
/// an interface pair that pair's default name ("Out 5-6"), put the main path back on channels 1-2
/// as "Out 1-2" (see [`restore_main_name`]), and make a stereo path for every further pair of the device's `channels`
/// outputs. A path in use with no default name (a mono or wider path, or one off the pairs) stays.
/// The paths are then in channel order, the main path first.
fn default_outputs(s: &mut Session, channels: usize) {
    let mut kept = Vec::new();
    let format = s.main_format();
    let paths = std::mem::take(&mut s.outputs);
    for (index, path) in paths.into_iter().enumerate() {
        if index == 0 {
            kept.push(OutputPath { first_channel: 0, ..path });
        } else if output_in_use(s, &path.name) {
            kept.push(path);
        }
    }
    // A session saved with no output paths gets its main path back first, on channels 1-2, so
    // the pairs below start after it and none of them becomes the main path.
    if kept.is_empty() {
        kept.push(OutputPath { name: "Out 1-2".into(), first_channel: 0, format });
    }
    s.outputs = kept;
    restore_main_name(s);
    for index in 1..s.outputs.len() {
        let path = &s.outputs[index];
        let first = usize::from(path.first_channel);
        if path.format.channels() != 2 || first % 2 != 0 {
            continue;
        }
        let name = format!("Out {}-{}", first + 1, first + 2);
        if s.outputs.iter().any(|other| other.name.eq_ignore_ascii_case(&name)) || s.bus_by_name(&name).is_some() {
            continue;
        }
        let old = std::mem::replace(&mut s.outputs[index].name, name.clone());
        rename_output_routes(s, &old, Some(&name));
    }
    for first in (2..channels.saturating_sub(1)).step_by(2) {
        let name = format!("Out {}-{}", first + 1, first + 2);
        let covered = s
            .outputs
            .iter()
            .any(|path| path.name.eq_ignore_ascii_case(&name) || (usize::from(path.first_channel) == first && path.format.channels() == 2));
        if !covered && s.bus_by_name(&name).is_none() {
            s.outputs.push(OutputPath { name, first_channel: first as u16, format: ChannelFormat::Stereo });
        }
    }
    // A path kept in use may have held "Out 1-2" until the renames above.
    restore_main_name(s);
    if let Some(paths) = s.outputs.get_mut(1..) {
        paths.sort_by_key(|path| path.first_channel);
    }
}

/// Default's "Out 1-2" for the main path, unless a bus or another path holds that name (one name,
/// one route): the main path then keeps its name. Its track outputs and sends follow the rename.
fn restore_main_name(s: &mut Session) {
    let name = "Out 1-2";
    if let Some(main) = s.outputs.first()
        && !main.name.eq_ignore_ascii_case(name)
        && !s.outputs.iter().skip(1).any(|other| other.name.eq_ignore_ascii_case(name))
        && s.bus_by_name(name).is_none()
    {
        let old = std::mem::replace(&mut s.outputs[0].name, name.into());
        rename_output_routes(s, &old, Some(name));
    }
}

/// Routes name busses and output paths alike (`track.output`), so one name cannot be both.
fn check_name_free_of_busses(s: &Session, name: &str) -> Result<()> {
    if s.bus_by_name(name).is_some() {
        return Err(bad("setup.io", format!("a bus named `{name}` exists")));
    }
    Ok(())
}

fn check_name_free_of_outputs(s: &Session, name: &str) -> Result<()> {
    if s.outputs.iter().any(|o| o.name.eq_ignore_ascii_case(name)) {
        return Err(bad("setup.io", format!("an output named `{name}` exists")));
    }
    Ok(())
}

fn output_first_channel(first: i64, format: ChannelFormat) -> Result<u16> {
    let width = format.channels();
    if first < 0
        || first.saturating_add(width as i64) > soundcraft_mix::MAX_HARDWARE_CHANNELS as i64
        || !(1..=soundcraft_mix::MAX_CHANNELS).contains(&width)
    {
        return Err(bad("setup.io", "output path is outside the supported channel range"));
    }
    Ok(first as u16)
}

/// Whether `rename_bus` or `rename_output` would give the path the name it has, with no other
/// path holding that name in any case. The path is found as the rename finds it.
fn renames_to_own_name(s: &Session, action: &str, name: &str, to: &str) -> bool {
    match action {
        "rename_bus" => {
            let bus = s.busses.iter().find(|b| b.name == name).or_else(|| s.bus_by_name(name));
            bus.is_some_and(|bus| bus.name == to && !s.busses.iter().any(|b| b.id != bus.id && b.name.eq_ignore_ascii_case(to)))
        }
        "rename_output" => {
            let at = s.outputs.iter().position(|o| o.name.eq_ignore_ascii_case(name));
            at.is_some_and(|at| s.outputs[at].name == to && !s.outputs.iter().enumerate().any(|(i, o)| i != at && o.name.eq_ignore_ascii_case(to)))
        }
        _ => false,
    }
}

fn current_timecode(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.current_timecode";
    let label = str_param(p, "timecode").ok_or_else(|| bad(id, "`timecode` required (HH:MM:SS:FF)"))?.trim();
    if !label.contains([':', ';', '.']) {
        return Err(bad(id, "use HH:MM:SS:FF, e.g. 01:00:00:00"));
    }
    let tc = Timecode::parse(label).map_err(|err| bad(id, err.to_string()))?;
    // As for any typed position: no minutes or seconds past 59, no frame number past the rate's last, no label drop-frame skips. The insertion
    // point would read another timecode than the one asked for.
    if e.session().parse_position(label, TimeFormat::Timecode).is_err() {
        return Err(bad(id, format!("{label} doesn't exist at the session's timecode rate, {}", e.session().frame_rate.label())));
    }
    let s = e.session_mut();
    let at = s.edit.selection.start.max(0);
    let abs = tc.to_samples(s.frame_rate, s.sample_rate);
    s.timecode_start = abs.saturating_sub(at).clamp(-soundcraft_time::MAX_POSITION, soundcraft_time::MAX_POSITION);
    Ok(json!({"timecode_start": s.timecode_start, "at": at}))
}

fn current_feet_frames(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.current_feet_frames";
    let text_v = str_param(p, "feet_frames").ok_or_else(|| bad(id, "`feet_frames` required (F+FF)"))?;
    let (ft, fr) = text_v.split_once('+').ok_or_else(|| bad(id, "use F+FF, e.g. 12+08"))?;
    let ft: i64 = ft.trim().parse().map_err(|_| bad(id, "bad feet"))?;
    let fr: i64 = fr.trim().parse().map_err(|_| bad(id, "bad frames"))?;
    if !(0..=10_000_000).contains(&ft) || !(0..16).contains(&fr) {
        return Err(bad(id, "feet must be 0.. and frames 0..15"));
    }
    let s = e.session_mut();
    let at = s.edit.selection.start.max(0);
    let frames_at = s.frame_rate.frames_at(at, s.sample_rate);
    let start = ft * 16 + fr - frames_at;
    s.edit.values.insert(soundcraft_model::FEET_FRAMES_START.into(), start as f64);
    Ok(json!({"feet_frames_start": start}))
}

fn offset_setting(e: &mut Engine, p: &Value, key: &str) -> Result<Value> {
    let s = e.session_mut();
    let sr = s.sample_rate;
    let per_frame = s.frame_rate.samples_per_frame(sr);
    if let Some(f) = p.get("frames").and_then(Value::as_f64).filter(|v| v.is_finite()) {
        s.edit.values.insert(key.to_string(), (f.clamp(-10_000.0, 10_000.0) * per_frame).round());
    } else if let Some(n) = p.get("samples").and_then(Value::as_f64).filter(|v| v.is_finite()) {
        let lim = sr.as_f64() * 3600.0;
        s.edit.values.insert(key.to_string(), n.clamp(-lim, lim).round());
    }
    let samples = s.edit.value(key, 0.0);
    Ok(json!({"samples": samples, "frames": samples / per_frame.max(1e-9)}))
}

fn click_countoff(e: &mut Engine, p: &Value) -> Result<Value> {
    let note_value = match p.get("note_value") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(value) => {
            let denominator = value
                .as_f64()
                .filter(|value| soundcraft_mix::CLICK_NOTE_DENOMINATORS.contains(value))
                .ok_or_else(|| bad("setup.click_countoff", "`note_value` must be 1, 2, 4, 8, 16, 32, 64 or null"))?;
            Some(Some(denominator))
        }
    };
    const VOLUME_DB: f64 = -6.0;
    const ACCENT_NOTE: f64 = 84.0;
    const NORMAL_NOTE: f64 = 72.0;
    const ACCENT_VELOCITY: f64 = 127.0;
    const NORMAL_VELOCITY: f64 = 100.0;

    let edit = &e.session().edit;
    let numeric_updates = [
        ("volume_db", "click.volume_db", VOLUME_DB, -60.0, 12.0),
        ("accent_note", "click.accent_note", ACCENT_NOTE, 0.0, 127.0),
        ("normal_note", "click.normal_note", NORMAL_NOTE, 0.0, 127.0),
        ("accent_velocity", "click.accent_velocity", ACCENT_VELOCITY, 1.0, 127.0),
        ("normal_velocity", "click.normal_velocity", NORMAL_VELOCITY, 1.0, 127.0),
    ]
    .map(|(key, setting, default, low, high)| {
        let value = p.get(key)?.as_f64().filter(|v| v.is_finite())?.clamp(low, high);
        (edit.value(setting, default) != value).then_some((setting, value))
    });
    let note_value = note_value.filter(|value| edit.values.get("click.note_value").copied() != *value);
    let dotted = p
        .get("dotted")
        .map(|value| value.as_bool().ok_or_else(|| bad("setup.click_countoff", "`dotted` must be true or false")))
        .transpose()?
        .filter(|&value| value != edit.flag("click.dotted"));
    let countoff = p.get("countoff").and_then(Value::as_bool).filter(|&value| value != edit.countoff);
    let bars = p.get("countoff_bars").and_then(Value::as_u64).map(|value| value.clamp(1, 16) as u32).filter(|&value| value != edit.countoff_bars);
    let only_during_record = p.get("only_during_record").and_then(Value::as_bool).filter(|&value| value != edit.flag("click.only_during_record"));
    if numeric_updates.iter().any(Option::is_some)
        || note_value.is_some()
        || dotted.is_some()
        || countoff.is_some()
        || bars.is_some()
        || only_during_record.is_some()
    {
        let edit = &mut e.session_mut().edit;
        for (setting, value) in numeric_updates.into_iter().flatten() {
            edit.values.insert(setting.to_string(), value);
        }
        match note_value {
            Some(Some(value)) => {
                edit.values.insert("click.note_value".to_string(), value);
            }
            Some(None) => {
                edit.values.remove("click.note_value");
            }
            None => {}
        }
        if let Some(value) = dotted {
            edit.set_flag("click.dotted", value);
        }
        if let Some(value) = countoff {
            edit.countoff = value;
        }
        if let Some(value) = bars {
            edit.countoff_bars = value;
        }
        if let Some(value) = only_during_record {
            edit.set_flag("click.only_during_record", value);
        }
    }
    let s = e.session();
    Ok(json!({
        "volume_db": s.edit.value("click.volume_db", VOLUME_DB),
        "accent_note": s.edit.value("click.accent_note", ACCENT_NOTE),
        "normal_note": s.edit.value("click.normal_note", NORMAL_NOTE),
        "accent_velocity": s.edit.value("click.accent_velocity", ACCENT_VELOCITY),
        "normal_velocity": s.edit.value("click.normal_velocity", NORMAL_VELOCITY),
        "note_value": s.edit.values.get("click.note_value").copied().filter(|value| soundcraft_mix::CLICK_NOTE_DENOMINATORS.contains(value)),
        "dotted": s.edit.flag("click.dotted"),
        "countoff": s.edit.countoff,
        "countoff_bars": s.edit.countoff_bars,
        "only_during_record": s.edit.flag("click.only_during_record"),
    }))
}

fn kinds(p: &Value, key: &str) -> Vec<&'static str> {
    p.get(key)
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).filter_map(|k| MIDI_FILTER_KINDS.iter().copied().find(|x| *x == k)).collect())
        .unwrap_or_default()
}

fn midi_filter(e: &mut Engine, p: &Value) -> Result<Value> {
    let mode = p.get("mode").and_then(Value::as_str);
    if p.get("mode").is_some() && !mode.is_some_and(|m| ["all", "only", "all_except"].contains(&m)) {
        return Err(super::bad("setup.midi_input_filter", "mode must be all, only, or all_except"));
    }
    let selected = match mode.and_then(|_| p.get("kinds")) {
        Some(value) => value
            .as_array()
            .ok_or_else(|| super::bad("setup.midi_input_filter", "kinds must be an array of MIDI message kinds"))?
            .iter()
            .map(|value| {
                value
                    .as_str()
                    .filter(|kind| MIDI_FILTER_KINDS.contains(kind))
                    .ok_or_else(|| super::bad("setup.midi_input_filter", "kinds contains an unknown MIDI message kind"))
            })
            .collect::<Result<Vec<_>>>()?,
        None => Vec::new(),
    };
    let s = e.session_mut();
    if let Some(mode) = mode {
        s.edit.set_flag("midi.filter.only", mode == "only");
        s.edit.set_flag("midi.filter.all", mode == "all");
        s.edit.set_flag("midi.filter.mode.all_except", mode == "all_except");
        for k in MIDI_FILTER_KINDS {
            s.edit.set_flag(
                &format!("midi.filter.{k}"),
                match mode {
                    "all" => false,
                    "only" => !selected.contains(&k),
                    _ => selected.contains(&k),
                },
            );
        }
    }
    let filter = kinds(p, "filter");
    let allow = kinds(p, "allow");
    if !filter.is_empty() || !allow.is_empty() {
        s.edit.set_flag("midi.filter.only", false);
        s.edit.set_flag("midi.filter.all", false);
        s.edit.set_flag("midi.filter.mode.all_except", false);
    }
    for k in filter {
        s.edit.set_flag(&format!("midi.filter.{k}"), true);
    }
    for k in allow {
        s.edit.set_flag(&format!("midi.filter.{k}"), false);
    }
    let filtered: Vec<&str> = MIDI_FILTER_KINDS.iter().copied().filter(|k| s.edit.flag(&format!("midi.filter.{k}"))).collect();
    Ok(json!({"filtered": filtered}))
}

fn device_key(name: &str) -> String {
    let n: String = name.chars().filter(|c| !c.is_control() && *c != '=').take(64).collect();
    format!("midi.input.{}", n.trim())
}

fn midi_inputs(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session_mut();
    for (key, on) in [("enable", true), ("disable", false)] {
        for n in p.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).take(64).collect::<Vec<_>>()).unwrap_or_default() {
            if !n.trim().is_empty() {
                s.edit.set_flag(&device_key(n), on);
            }
        }
    }
    let enabled: Vec<&str> = s.edit.flags.iter().filter_map(|f| f.strip_prefix("midi.input.")).collect();
    // Only the session's list: the devices are switched by the app, which says so (#1753).
    Ok(json!({"enabled": enabled, "applied": false}))
}

/// Brings the groups of `other` that still link two or more of the tracks that came along (`here`: the new track of each
/// donor id, every copy of it when a script picked a track more than once). A name or letter a group here already has
/// gives way, as for a duplicate, and so does a letter that isn't a to z. One that has to move takes no letter another
/// of them keeps.
fn import_groups(s: &mut Session, other: &Session, came: impl Iterator<Item = (u64, TrackId)>) {
    use super::track::{groups_suspended, suspended_flag};
    let mut here: std::collections::BTreeMap<u64, Vec<TrackId>> = Default::default();
    for (donor, id) in came {
        here.entry(donor).or_default().push(id);
    }
    // Every group that keeps its letter claims it before any other group is given one.
    let mut taken: std::collections::BTreeSet<char> = s.groups.iter().map(|g| g.letter).collect();
    let mut coming = Vec::new();
    for group in &other.groups {
        let mut members: Vec<TrackId> = Vec::new();
        for track in group.members.iter().filter_map(|t| here.get(&t.0)).flatten() {
            // A damaged file can name a track twice.
            if !members.contains(track) {
                members.push(*track);
            }
        }
        if members.len() < 2 {
            continue;
        }
        // A damaged file can hold any character: kept, such letters would never run out.
        let kept = (group.letter.is_ascii_lowercase() && taken.insert(group.letter)).then_some(group.letter);
        coming.push((group, members, kept));
    }
    for (group, members, kept) in coming {
        let free = kept.or_else(|| ('a'..='z').find(|c| taken.insert(*c)));
        // Out of letters, a group shares the last one, as a new group does, and names may repeat too: looking for a free
        // one among any number of groups in a file could take minutes.
        let name = if free.is_some() && s.groups.iter().any(|g| g.name == group.name) {
            super::duplicate_group_name(s, &group.name)
        } else {
            group.name.clone()
        };
        let letter = free.unwrap_or('z');
        let id = GroupId(s.alloc());
        // Suspend All Groups is this session's own: one that is only off for it there is on, and it turns this one off here.
        let mut active = group.active || other.edit.flag(&suspended_flag(group.id));
        if active && groups_suspended(s) {
            s.edit.set_flag(&suspended_flag(id), true);
            active = false;
        }
        s.groups.push(Group { id, name, letter, members, active, ..group.clone() });
    }
}

fn import_session_data(e: &mut Engine, p: &Value) -> Result<Value> {
    let before = soundcraft_mix::listen_mode(e.session());
    let mut out = import_session_data_here(e, p)?;
    // An output path brought in under the name the AFL/PFL path holds can bring a stored PFL into effect.
    if super::afl_pfl::history_brings_solos_into_pfl(e.session(), before) {
        out["cleared"] = json!(super::afl_pfl::clear_for_pfl(e.session_mut(), before));
    }
    Ok(out)
}

fn import_session_data_here(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "file.import_session_data";
    let path = str_param(p, "path").filter(|x| !x.trim().is_empty()).ok_or_else(|| bad(id, "`path` required"))?.to_string();
    let text_v = crate::io::read_session_text(&path)?;
    let mut other = Session::from_json(&text_v).map_err(|err| EngineError::Io(format!("{path}: {err}")))?;
    crate::no_input::upgrade_legacy_inputs(&mut other);
    crate::upgrade_legacy_mod_delays(&mut other);
    let names = list_param(p, id, "tracks", "track names")?;
    let picked: Vec<soundcraft_model::Track> = match names {
        Some(ns) => {
            let mut v = Vec::new();
            for n in ns {
                let n = n.as_str().ok_or_else(|| not_a_list(id, "tracks", "track names"))?;
                v.push(other.track_by_name(n).cloned().ok_or_else(|| bad(id, format!("`{path}` has no track named `{n}`")))?);
            }
            v
        }
        None => other.tracks.iter().filter(|t| t.kind != TrackKind::Master).cloned().collect(),
    };
    if picked.is_empty() {
        return Err(bad(id, "nothing to import"));
    }
    // Each track with its folder and its VCA Master, by the donor's ids.
    let links: Vec<(TrackId, Option<TrackId>, Option<u64>)> = picked.iter().map(|t| (t.id, t.folder, t.mixer.vca)).collect();
    let mut needed: Vec<SourceId> =
        picked.iter().flat_map(|t| t.playlists.iter().flat_map(|pl| pl.clips.iter().filter_map(|c| c.source()))).collect();
    // What a plugin plays (a Sampler's sample, a Convolution Reverb's impulse response) is session audio too.
    let samples: Vec<SourceId> = picked.iter().flat_map(crate::plugin_sources).collect();
    needed.extend(samples.iter().copied());
    let sr = e.session().sample_rate.hz();
    // What can't play from disk goes before what can, as when a session opens.
    let may_stream = |x: SourceId| other.source(x).is_some_and(|src| crate::io::may_stream(src, sr));
    needed.sort_by_key(|x| (!samples.contains(x), may_stream(*x), x.0));
    needed.dedup();
    let original = crate::io::backup_original(Path::new(&path), &other).unwrap_or_else(|| Path::new(&path).to_path_buf());
    let mut reader = crate::io::SourceReader::new(e, sr, crate::io::DecodedAudioUse::from_session(e.session()));
    let s = e.session_mut();
    let mut map: std::collections::BTreeMap<u64, SourceId> = Default::default();
    let mut missing = Vec::new();
    let from = other.sample_rate.hz();
    let mut spans = std::collections::HashMap::new();
    for src in needed.iter().filter_map(|sid| other.source(*sid)) {
        let mut ns = src.clone();
        ns.id = SourceId(s.alloc());
        // (a time stamp counts samples at the session's rate, as the clips' times do)
        ns.time_reference = crate::io::stamp_at_rate(src.time_reference, other.sample_rate.hz(), sr);
        let read = reader.read(&mut ns, &original, samples.contains(&src.id));
        if let Ok(abs) = crate::io::stored_path(&src.path, &original) {
            ns.path = abs.to_string_lossy().into_owned();
        }
        match read {
            Ok(audio) => {
                missing.extend(crate::io::cut_short(&ns, &audio));
                ns.frames = crate::io::frames_to_save(&ns, &audio);
                ns.sample_rate = sr;
                // A linked file stays linked; other audio is copied into this session on Save.
                ns.unsaved = !crate::io::linked(&ns);
                s.pool.insert(ns.id, audio);
            }
            Err(why) => {
                ns.unsaved = false;
                missing.push(why);
            }
        }
        spans.insert(src.id, (crate::edit::audio_frames_at(src, from), crate::edit::audio_frames_at(&ns, sr)));
        map.insert(src.id.0, ns.id);
        s.sources.push(ns);
    }
    let (movies, gone) = import_movies(s, &mut other, Path::new(&path), &picked);
    missing.extend(gone);
    let mut out = Vec::new();
    // The donor's Auto Rename schemes come along under new keys, shared as they were.
    let mut names: std::collections::BTreeMap<u64, u64> = Default::default();
    let rate = s.sample_rate.as_f64() / other.sample_rate.as_f64().max(1.0);
    for mut tr in picked {
        let donor_id = std::mem::replace(&mut tr.id, TrackId(s.alloc()));
        s.edit.values.extend(midi_settings_of_copy(&other.edit, donor_id, tr.id, rate));
        s.edit.flags.extend(soundcraft_mix::settled_flags(&other, donor_id));
        s.edit.flags.extend(super::key_names::key_names_of_copy(&other.edit, donor_id, tr.id));
        // The MIDI output lives in the donor's edit flags under its track id, not in the track.
        let midi_output = soundcraft_model::MidiOutput::of(&other.edit, donor_id);
        if midi_output.is_some() {
            soundcraft_model::MidiOutput::store(&mut s.edit, tr.id, midi_output);
        }
        crate::record_safe::set(s, tr.id, crate::record_safe::is_on(&other, donor_id));
        tr.name = s.unique_track_name(&tr.name);
        tr.folder = None;
        tr.mixer.vca = None;
        // The clips and automation of a ticks-based MIDI track stay on their beats at another tempo. Those of other tracks
        // keep their time, also of a samples-based MIDI track, though its notes play at the tempo of this session.
        let on_beats = tr.kind.is_midi() && tr.ticks_timebase && other.tempo.tempos() != s.tempo.tempos();
        if on_beats {
            crate::edit::midi_track_at_same_beats(&mut tr, crate::edit::TimeCtx::of(&other), crate::edit::TimeCtx::of(s));
        } else {
            tr.automation.iter_mut().for_each(|lane| crate::edit::curve_at_rate(&mut lane.points, |p| &mut p.at, from, sr));
        }
        for pl in &mut tr.playlists {
            if !on_beats {
                crate::edit::drop_collapsed_at_rate(&mut pl.clips, from, sr);
            }
            for c in &mut pl.clips {
                // Stretch can round the donor length down before the two ends change rate.
                // Once converted, a short whole recording looks exactly like an end trim.
                let whole = c.source().and_then(|id| spans.get(&id)).and_then(|&(before, after)| {
                    (c.source_offset() == 0 && c.length == crate::edit::whole_audio_length(&other, c, before)).then_some(after)
                });
                let effects = crate::ClipEffects::of(&other, c.id);
                let donor_clip = std::mem::replace(&mut c.id, s.new_clip_id());
                // The performance that Restore Performance goes back to is kept beside the clip, by its number.
                if let Some(played) = other.midi_originals.get(&donor_clip.0) {
                    s.midi_originals.insert(c.id.0, played.clone());
                }
                effects.give(s, c.id);
                if let ClipContent::Audio { source, .. } = &mut c.content
                    && let Some(n) = map.get(&source.0)
                {
                    *source = *n;
                }
                if let ClipContent::Video { source, .. } = &mut c.content {
                    // A movie that the donor doesn't list gets a new id too: the old one can be that of a movie here.
                    *source = movies.get(&source.0).copied().unwrap_or_else(|| SourceId(s.alloc()));
                }
                if !on_beats {
                    crate::edit::clip_at_rate(c, from, s);
                }
                if let Some(frames) = whole
                    && c.length != crate::edit::whole_audio_length(s, c, frames)
                {
                    crate::edit::remember_whole(s, c);
                }
                c.auto_name = c.auto_name.and_then(|k| {
                    let scheme = other.auto_names.get(&k)?;
                    Some(*names.entry(k).or_insert_with(|| {
                        let (key, id) = (s.alloc(), crate::new_scheme_id(s));
                        s.auto_names.insert(key, soundcraft_model::AutoName { id, ..scheme.clone() });
                        key
                    }))
                });
            }
        }
        // The donor's source ids mean nothing here: remap what each plugin plays, or drop it when it didn't come along.
        for plugin in crate::track_plugins_mut(&mut tr) {
            plugin.sample = plugin.sample.and_then(|sid| map.get(&sid.0).copied());
        }
        let pos = s.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(s.tracks.len());
        out.push(tr.id);
        s.tracks.insert(pos, tr);
    }
    // A track stays in its folder and on its VCA Master where these came along.
    let here: std::collections::BTreeMap<u64, TrackId> = links.iter().zip(&out).map(|((donor, ..), id)| (donor.0, *id)).collect();
    for ((_, folder, vca), id) in links.iter().zip(&out) {
        if let Some(tr) = s.track_mut(*id) {
            tr.folder = folder.and_then(|f| here.get(&f.0).copied());
            tr.mixer.vca = vca.and_then(|v| here.get(&v)).map(|v| v.0);
        }
    }
    let tracks: Vec<_> = links.iter().map(|(donor, ..)| *donor).zip(out.iter().copied()).collect();
    import_busses(s, &other, &tracks, &mut missing);
    for &id in &out {
        let Some((track, output, sends)) = s.track(id).map(|tr| {
            (
                tr.name.clone(),
                tr.mixer.output.clone(),
                tr.mixer.sends.iter().map(|slot| slot.as_ref().map(|send| send.target.clone())).collect::<Vec<_>>(),
            )
        }) else {
            continue;
        };
        let output = import_output_route(s, &other, &track, output, &mut missing);
        let sends: Vec<Option<Route>> =
            sends.into_iter().map(|target| target.map(|route| import_output_route(s, &other, &track, route, &mut missing))).collect();
        if let Some(tr) = s.track_mut(id) {
            tr.mixer.output = output;
            for (slot, target) in tr.mixer.sends.iter_mut().zip(sends) {
                if let (Some(slot), Some(target)) = (slot.as_mut(), target) {
                    slot.target = target;
                }
            }
        }
    }
    import_groups(s, &other, links.iter().zip(&out).map(|((donor, ..), id)| (donor.0, *id)));
    s.edit.selected_tracks = out.clone();
    e.new_plugin_instances(&out);
    Ok(json!({"tracks": out, "sources": map.len() + movies.len(), "missing": missing}))
}

/// Adds the movies that `tracks` show to this session, under ids of their own. `donor` is the session they come from, read
/// from `path`. A movie stays where it is: only its path comes along. Returns the new ids by the donor's, which can be those
/// of its audio too, and the movies that aren't found.
fn import_movies(
    s: &mut Session,
    donor: &mut Session,
    path: &Path,
    tracks: &[soundcraft_model::Track],
) -> (std::collections::BTreeMap<u64, SourceId>, Vec<String>) {
    let shown: Vec<SourceId> =
        tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|pl| pl.clips.iter().filter_map(|c| c.video_source()))).collect();
    donor.videos.retain(|v| shown.contains(&v.id));
    // The place of a movie found beside the donor is then a whole path too, not one to be read from the donor's folder.
    let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let missing = crate::io::relink_videos(donor, &path);
    let mut map = std::collections::BTreeMap::new();
    for mut movie in donor.videos.drain(..) {
        let id = SourceId(s.alloc());
        map.insert(movie.id.0, id);
        movie.id = id;
        // One that isn't found has its path as stored, and that can be relative to the donor's folder.
        if let Ok(file) = crate::io::stored_path(&movie.path, &path) {
            movie.path = file.to_string_lossy().into_owned();
        }
        s.videos.push(movie);
    }
    (map, missing)
}

/// A donor track's route to the output path `name` in this session, as Import Session Data
/// brings its busses: the donor's main path is the main output here, the same path here is used,
/// a path missing here is copied from the donor (unless this session has no paths and the copy,
/// as the main output, would be wider than the main mix carries), and anything else (a different
/// path of that name, a bus of that name, or a name the donor has no path for) is reported in `missing` and
/// becomes no output, so it is never routed silently.
fn import_output_route(s: &mut Session, donor: &Session, track: &str, route: Route, missing: &mut Vec<String>) -> Route {
    let Route::Hardware(name) = &route else { return route };
    if donor.outputs.first().is_some_and(|main| main.name.eq_ignore_ascii_case(name)) {
        return Route::Main;
    }
    let donor_path = donor.outputs.iter().skip(1).find(|path| path.name.eq_ignore_ascii_case(name));
    let local = s.outputs.iter().find(|path| path.name.eq_ignore_ascii_case(name));
    match (local, donor_path) {
        (Some(local), Some(donor)) if local.first_channel == donor.first_channel && local.format == donor.format => {
            return Route::Hardware(local.name.clone());
        }
        // With no path here the copy becomes the first one, which is the main output: no wider than the main mix carries.
        (None, Some(donor))
            if s.bus_by_name(name).is_none()
                && super::track::built_in_route(name).is_none()
                && !(s.outputs.is_empty() && donor.format.channels() > soundcraft_mix::MAX_MAIN_CHANNELS) =>
        {
            s.outputs.push(donor.clone());
            return Route::Hardware(donor.name.clone());
        }
        _ => {}
    }
    missing.push(format!("{track}: output path `{name}` is unavailable or different in this session"));
    Route::None
}

/// Points the routes of imported tracks at the busses of this session. They are matched by name (created when missing),
/// so that a track and its folder find each other when they are imported one after the other, in either order. A donor
/// bus missing here whose name an output path holds is not created (one name, one route); it is reported in `missing`
/// and becomes no route, as an unavailable path does. A folder that sums its tracks gets a bus of its own when a track
/// here hears the one of that name already, and the folders that hear one bus with it share that. It is called after the
/// folder as it is named here, when the donor's bus has its name from the folder's, and it is not made with the name of
/// another of the donor's busses, whose tracks would find it (a bus here with that name is never taken for the folder,
/// whatever plays into it), nor with the name of an output path.
/// `tracks` holds each of the donor's tracks with what it is here.
fn import_busses(s: &mut Session, donor: &Session, tracks: &[(TrackId, TrackId)], missing: &mut Vec<String>) {
    let output_path = |s: &Session, name: &str| s.outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name));
    let ids: Vec<TrackId> = tracks.iter().map(|(donors, _)| *donors).collect();
    let folders = super::track::summing_folders(donor, &ids);
    let mut busses: std::collections::BTreeMap<u64, BusId> = Default::default();
    let mut blocked: std::collections::BTreeSet<u64> = Default::default();
    for mixer in ids.iter().filter_map(|id| donor.track(*id)).map(|t| &t.mixer) {
        let sends = mixer.sends.iter().flatten().map(|send| &send.target);
        for route in [&mixer.input, &mixer.output].into_iter().chain(sends) {
            if let Route::Bus(b) = route
                && !folders.iter().any(|(_, own)| own == b)
                && let Some(bus) = donor.bus(*b)
            {
                if s.bus_by_name(&bus.name).is_none() && output_path(s, &bus.name) {
                    blocked.insert(b.0);
                } else {
                    busses.insert(b.0, s.add_bus(&bus.name, bus.format));
                }
            }
        }
    }
    for (folder, b) in folders {
        let here = tracks.iter().find(|(donors, _)| *donors == folder).and_then(|(_, here)| s.track(*here));
        if let (Some(here), Some(there), Some(bus)) = (here, donor.track(folder), donor.bus(b))
            && !busses.contains_key(&b.0)
        {
            if s.bus_by_name(&bus.name).is_none() && output_path(s, &bus.name) {
                blocked.insert(b.0);
                continue;
            }
            let heard = |name: &str| {
                let Some(existing) = s.bus_by_name(name) else { return false };
                s.tracks.iter().any(|t| {
                    let Route::Bus(input) = t.mixer.input else { return false };
                    // Incoming tracks still have the donor's bus ids. Only a bus already mapped here can be heard.
                    if tracks.iter().any(|(_, id)| *id == t.id) { busses.get(&input.0) == Some(&existing.id) } else { input == existing.id }
                })
            };
            let donors = |name: &str| donor.busses.iter().any(|other| other.id != b && other.name.eq_ignore_ascii_case(name));
            // A name that another of the donor's busses has is never the folder's: a bus of that name here may be one that
            // an earlier import or this import made for that route, and nothing tells it from one a local track made.
            let donor_output = |name: &str| donor.outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name));
            let blocked_output = |name: &str| s.bus_by_name(name).is_none() && output_path(s, name);
            let taken = |name: &str| heard(name) || donors(name) || blocked_output(name) || (name != bus.name && donor_output(name));
            // The donor's name as long as it is free or nothing here hears that bus: the folder's tracks find it by that.
            let mut name = bus.name.clone();
            if here.name != there.name && super::track::bus_named_after(&name, &there.name) && heard(&name) {
                name = format!("{} Bus", here.name);
            }
            if taken(&name) {
                let used = |name: &str| s.bus_by_name(name).is_some() || donors(name) || output_path(s, name) || donor_output(name);
                let count = s.busses.len().saturating_add(donor.busses.len()).saturating_add(s.outputs.len()).saturating_add(donor.outputs.len());
                name = super::track::unused_bus_name(&name, count, used);
            }
            busses.insert(b.0, s.add_bus(&name, bus.format));
        }
    }
    for (_, here) in tracks {
        let Some(track) = s.track_mut(*here) else { continue };
        let track_name = track.name.clone();
        let sends = track.mixer.sends.iter_mut().flatten().map(|send| &mut send.target);
        for route in [&mut track.mixer.input, &mut track.mixer.output].into_iter().chain(sends) {
            if let Route::Bus(b) = route {
                if let Some(mapped) = busses.get(&b.0) {
                    *route = Route::Bus(*mapped);
                } else {
                    if blocked.contains(&b.0)
                        && let Some(ob) = donor.bus(*b)
                    {
                        missing.push(format!("{track_name}: bus `{}` has the name of an output path in this session", ob.name));
                    }
                    *route = Route::None;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_studio_refuses_to_open_without_the_desktop_app() {
        let mut e = Engine::default();
        assert!(e.execute("setup.midi_studio", &json!({"open": true})).is_err());
        assert_eq!(e.execute("setup.midi_studio", &json!({"devices": ["Synth"]})).unwrap()["devices"], json!(["Synth"]));
    }
    #[test]
    fn headless_midi_studio_reply_has_only_devices() {
        // `ports` and `opened` come from the desktop app's wrapper (docs/midi-input.md).
        let mut e = Engine::default();
        assert_eq!(e.execute("setup.midi_studio", &json!({"devices": ["Synth"]})).unwrap(), json!({"devices": ["Synth"]}));
    }
    #[test]
    fn option_flags_toggle() {
        let mut e = Engine::default();
        assert!(soundcraft_mix::midi_thru_enabled(e.session()), "MIDI Thru is on by default");
        assert_eq!(e.execute("options.midi_thru", &json!({})).unwrap()["value"], false);
        assert!(!soundcraft_mix::midi_thru_enabled(e.session()));
        assert_eq!(e.execute("options.midi_thru", &json!({"value": true})).unwrap()["value"], true);
        assert!(soundcraft_mix::midi_thru_enabled(e.session()));
        assert_eq!(e.execute("options.midi_thru", &json!({})).unwrap()["value"], false);
        e.execute("options.calibration_mode", &json!({})).unwrap();
        assert!(e.session().edit.flag("options.calibration_mode"));
    }

    #[test]
    fn undo_and_redo_keep_the_midi_thru_option() {
        let mut e = crate::demo::demo_engine();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        e.execute("options.midi_thru", &json!({"value": false})).unwrap();
        assert!(e.undo());
        assert!(!soundcraft_mix::midi_thru_enabled(e.session()), "Undo does not switch MIDI Thru back on");
        e.execute("options.midi_thru", &json!({"value": true})).unwrap();
        assert!(e.redo());
        assert!(soundcraft_mix::midi_thru_enabled(e.session()), "nor Redo off");
    }

    /// Renaming a bus or an output to the name it already has changes nothing, so it adds no
    /// Undo step and keeps what Redo would bring back.
    #[test]
    fn an_unchanged_rename_leaves_undo_and_redo_alone() {
        let mut e = Engine::default();
        let io = |e: &mut Engine, p: Value| e.execute("setup.io", &p).unwrap();
        io(&mut e, json!({"action": "create_bus", "name": "Drums"}));
        io(&mut e, json!({"action": "create_output", "name": "Monitor"}));
        io(&mut e, json!({"action": "create_bus", "name": "Spare"}));
        assert!(e.undo());
        assert!(e.can_redo());
        let label = e.undo_label().map(str::to_string);
        io(&mut e, json!({"action": "rename_bus", "name": "Drums", "new_name": "Drums"}));
        io(&mut e, json!({"action": "rename_output", "name": "Monitor", "new_name": "Monitor"}));
        assert!(e.can_redo(), "an unchanged rename keeps Redo");
        assert_eq!(e.undo_label().map(str::to_string), label, "an unchanged rename adds no Undo step");
        // A change of case is a change, and is undoable.
        io(&mut e, json!({"action": "rename_bus", "name": "Drums", "new_name": "DRUMS"}));
        assert!(!e.can_redo());
        assert!(e.undo());
        assert!(e.session().busses.iter().any(|b| b.name == "Drums"));
    }

    #[test]
    fn io_bus_lifecycle() {
        let mut e = crate::demo::demo_engine();
        e.execute("setup.io", &json!({"action": "create_bus", "name": "Drums"})).unwrap();
        e.execute("setup.io", &json!({"action": "rename_bus", "name": "Verb", "new_name": "Hall"})).unwrap();
        assert!(e.session().bus_by_name("Hall").is_some());
        e.execute("setup.io", &json!({"action": "delete_bus", "name": "Hall"})).unwrap();
        assert!(
            e.session().tracks.iter().all(|t| t
                .mixer
                .sends
                .iter()
                .flatten()
                .all(|s| matches!(s.target, Route::None | Route::Main | Route::Hardware(_))))
        );
        assert!(e.session().tracks.iter().all(|t| {
            !matches!(t.mixer.input, Route::Bus(_))
                || e.session()
                    .bus(match t.mixer.input {
                        Route::Bus(b) => b,
                        _ => BusId(0),
                    })
                    .is_some()
        }));
        e.execute("setup.io", &json!({"action": "create_output", "name": "Out 3-4", "first_channel": 2})).unwrap();
        assert_eq!(e.session().outputs.len(), 2);
        assert!(e.execute("setup.io", &json!({"action": "nope", "name": "x"})).is_err());
        assert!(e.can_undo());
    }

    /// Default on the Output page: paths not in use are deleted, paths in use on an interface
    /// pair get that pair's default name back, the main path is "Out 1-2" on channels 1-2 again,
    /// and a stereo path is made for every further pair of the device's outputs. One undo step.
    #[test]
    fn default_restores_the_output_paths_of_the_device() {
        let mut e = Engine::default();
        for name in ["Vox", "Keys"] {
            e.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap();
        }
        let io = |e: &mut Engine, args: Value| e.execute("setup.io", &args).unwrap();
        io(&mut e, json!({"action": "rename_output", "name": "Out 1-2", "new_name": "Monitors"}));
        io(&mut e, json!({"action": "set_output", "name": "Monitors", "first_channel": 2}));
        io(&mut e, json!({"action": "create_output", "name": "Phones", "first_channel": 4}));
        io(&mut e, json!({"action": "create_output", "name": "Spare", "first_channel": 6}));
        io(&mut e, json!({"action": "create_output", "name": "Talkback", "format": "mono", "first_channel": 9}));
        e.execute("track.output", &json!({"track": "Vox", "output": "Phones"})).unwrap();
        e.execute("mix.send", &json!({"track": "Keys", "slot": 0, "output": "Talkback"})).unwrap();
        let before = e.session().outputs.clone();

        let r = io(&mut e, json!({"action": "default_outputs", "channels": 10}));
        let names: Vec<String> = e.session().outputs.iter().map(|path| path.name.clone()).collect();
        assert_eq!(names, ["Out 1-2", "Out 3-4", "Out 5-6", "Out 7-8", "Out 9-10", "Talkback"], "in channel order: {r}");
        assert_eq!(e.session().outputs[0].first_channel, 0, "the main path is back on channels 1-2");
        let path = |e: &Engine, name: &str| e.session().outputs.iter().find(|path| path.name == name).cloned().unwrap();
        assert_eq!((path(&e, "Out 9-10").first_channel, path(&e, "Out 9-10").format), (8, ChannelFormat::Stereo));
        assert_eq!(e.session().track_by_name("Vox").unwrap().mixer.output, Route::Hardware("Out 5-6".into()), "renamed with its tracks");
        assert_eq!(
            e.session().track_by_name("Keys").unwrap().mixer.sends[0].as_ref().map(|send| send.target.clone()),
            Some(Route::Hardware("Talkback".into())),
            "a mono path in use has no default name and stays"
        );
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().outputs, before, "one undo step");
        // With no device known, only the paths change; no pair paths are made.
        io(&mut e, json!({"action": "default_outputs"}));
        assert_eq!(e.session().outputs.len(), 3);
    }

    /// Default gives the main path "Out 1-2" back with its track outputs and sends, as it does
    /// the other paths, and makes no path with a bus's name (one name, one route).
    #[test]
    fn default_renames_the_main_path_with_its_routes_and_never_onto_a_bus() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        e.execute("setup.io", &json!({"action": "rename_output", "name": "Out 1-2", "new_name": "Monitors"})).unwrap();
        e.execute("mix.new_bus", &json!({"name": "Out 3-4"})).unwrap();
        // A route by the main path's name (an older session, or a hand-edited one).
        let vox = e.session().track_by_name("Vox").unwrap().id;
        e.session_mut().track_mut(vox).unwrap().mixer.output = Route::Hardware("Monitors".into());
        e.execute("setup.io", &json!({"action": "default_outputs", "channels": 6})).unwrap();
        let s = e.session();
        let names: Vec<_> = s.outputs.iter().map(|path| path.name.as_str()).collect();
        assert_eq!(names, ["Out 1-2", "Out 5-6"], "the bus keeps its name to itself");
        assert_eq!(s.track_by_name("Vox").unwrap().mixer.output, Route::Hardware("Out 1-2".into()));
    }

    /// The main path may take back a name routing reads as the main mix, never one it reads as
    /// no output.
    #[test]
    fn the_main_path_cannot_take_a_no_output_name() {
        let mut e = Engine::default();
        let rename = |e: &mut Engine, from: &str, to: &str| e.execute("setup.io", &json!({"action": "rename_output", "name": from, "new_name": to}));
        for word in ["none", "No Output", "no input"] {
            assert!(rename(&mut e, "Out 1-2", word).is_err(), "{word}");
        }
        assert_eq!(e.session().outputs[0].name, "Out 1-2");
        rename(&mut e, "Out 1-2", "Monitors").unwrap();
        rename(&mut e, "Monitors", "out 1-2").unwrap();
        assert_eq!(e.session().outputs[0].name, "out 1-2");
    }

    /// Import Session Data does not make a bus with the name of an output path here: the route
    /// to that donor bus is reported and left with no route, as a conflicting path is.
    #[test]
    fn import_session_data_makes_no_bus_with_an_output_path_name() {
        let dir = std::env::temp_dir().join(format!("sc-import-bus-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = Engine::default();
        donor.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        donor.execute("mix.new_bus", &json!({"name": "Cue"})).unwrap();
        donor.execute("mix.send", &json!({"track": "Vox", "slot": 0, "bus": "Cue"})).unwrap();
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = Engine::default();
        e.execute("setup.io", &json!({"action": "create_output", "name": "CUE", "first_channel": 2})).unwrap();
        let r = e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        let s = e.session();
        assert!(s.busses.is_empty(), "{:?}", s.busses);
        let send = s.track_by_name("Vox").unwrap().mixer.sends[0].clone().unwrap();
        assert_eq!(send.target, Route::None);
        assert!(r["missing"].to_string().contains("Cue"), "{r}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Deleting an output path resets the track outputs and sends on it to No Output, so they
    /// neither stay silent under
    /// a name nothing lists nor come back on a later path of that name. One undo step.
    #[test]
    fn deleting_an_output_path_resets_its_tracks_and_sends_to_no_output() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        e.execute("track.output", &json!({"track": "Vox", "output": "Phones"})).unwrap();
        e.execute("mix.send", &json!({"track": "Vox", "output": "Phones", "level_db": -6.0})).unwrap();
        e.execute("setup.io", &json!({"action": "delete_output", "name": "phones"})).unwrap();
        let vox = e.session().track_by_name("Vox").unwrap();
        assert_eq!(vox.mixer.output, Route::None);
        let send = vox.mixer.sends[0].as_ref().expect("the send stays, with no output");
        assert_eq!((&send.target, send.level_db), (&Route::None, -6.0));
        e.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 4})).unwrap();
        assert_eq!(e.session().track_by_name("Vox").unwrap().mixer.output, Route::None);
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        let vox = e.session().track_by_name("Vox").unwrap();
        assert_eq!(vox.mixer.output, Route::Hardware("Phones".into()));
        assert_eq!(vox.mixer.sends[0].as_ref().unwrap().target, Route::Hardware("Phones".into()));
    }

    /// A route names a bus or an output path, so New Bus refuses an output path's name.
    #[test]
    fn a_new_bus_cannot_take_an_output_path_name() {
        let mut e = Engine::default();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Bus 1", "first_channel": 2})).unwrap();
        assert!(e.execute("mix.new_bus", &json!({"name": "BUS 1"})).is_err());
        assert!(e.session().busses.is_empty());
    }

    /// Nor does a track input by an output path's name make a bus; it is refused.
    #[test]
    fn a_track_input_cannot_make_a_bus_with_an_output_path_name() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        assert!(e.execute("track.input", &json!({"track": "Vox", "input": "phones", "create_bus": true})).is_err());
        assert!(e.session().busses.is_empty());
        e.execute("track.input", &json!({"track": "Vox", "input": "Drums", "create_bus": true})).unwrap();
        assert!(e.session().bus_by_name("Drums").is_some(), "any other name still makes a bus");
    }

    /// Import Session Data brings a donor track's output path along, as it does its busses: a
    /// path missing here is copied, the same path here is used, and a different one, or a name
    /// the donor has no path for, is reported and left with no output, never routed silently.
    #[test]
    fn import_session_data_carries_output_paths_and_reports_conflicts() {
        let dir = std::env::temp_dir().join(format!("sc-import-outputs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = Engine::default();
        for name in ["Vox", "Keys", "Gtr"] {
            donor.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap();
        }
        donor.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        donor.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "first_channel": 4})).unwrap();
        donor.execute("setup.io", &json!({"action": "create_output", "name": "Out 9-10", "first_channel": 8})).unwrap();
        donor.execute("track.output", &json!({"track": "Vox", "output": "Phones"})).unwrap();
        donor.execute("mix.send", &json!({"track": "Vox", "output": "Out 9-10"})).unwrap();
        donor.execute("track.output", &json!({"track": "Keys", "output": "Cue"})).unwrap();
        donor.execute("track.output", &json!({"track": "Gtr", "output": "Phones"})).unwrap();
        crate::io::save_session(&mut donor, &path).unwrap();
        // A donor saved by an older build can name a path it does not have (Vox's output).
        let text = std::fs::read_to_string(&path).unwrap().replacen("\"Hardware\": \"Phones\"", "\"Hardware\": \"Gone\"", 1);
        std::fs::write(&path, &text).unwrap();
        let mut e = Engine::default();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "first_channel": 6})).unwrap();
        let r = e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        let s = e.session();
        let output = |name: &str| s.track_by_name(name).unwrap().mixer.output.clone();
        assert_eq!(output("Vox"), Route::None, "the donor has no path `Gone`");
        let send = s.track_by_name("Vox").unwrap().mixer.sends[0].clone().unwrap();
        assert_eq!(send.target, Route::Hardware("Out 9-10".into()));
        assert_eq!(output("Keys"), Route::None, "`Cue` is on other channels here");
        assert_eq!(output("Gtr"), Route::Hardware("Phones".into()));
        let paths: Vec<_> = s.outputs.iter().map(|path| (path.name.as_str(), path.first_channel)).collect();
        assert_eq!(paths, [("Out 1-2", 0), ("Cue", 6), ("Out 9-10", 8), ("Phones", 2)]);
        let missing = r["missing"].to_string();
        assert!(missing.contains("Gone") && missing.contains("Cue"), "{missing}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no output path here, a copied path would be the main output: a donor path wider than the main mix
    /// carries is reported and the track left with no output, while a later path may be copied at any width.
    #[test]
    fn import_session_data_does_not_make_a_wide_donor_path_the_main_output() {
        let dir = std::env::temp_dir().join(format!("sc-import-wide-output-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = Engine::default();
        donor.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        let wide = ChannelFormat::Ambisonics(7).label();
        donor.execute("setup.io", &json!({"action": "create_output", "name": "Wide", "format": wide})).unwrap();
        donor.execute("track.output", &json!({"track": "Vox", "output": "Wide"})).unwrap();
        crate::io::save_session(&mut donor, &path).unwrap();

        let mut e = Engine::default();
        e.session_mut().outputs.clear();
        let r = e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        assert_eq!(e.session().track_by_name("Vox").unwrap().mixer.output, Route::None);
        assert!(e.session().outputs.is_empty(), "no wide path became the main output");
        assert!(r["missing"].to_string().contains("Wide"), "{r}");

        let mut e = Engine::default();
        e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        assert_eq!(e.session().track_by_name("Vox").unwrap().mixer.output, Route::Hardware("Wide".into()));
        assert_eq!(e.session().outputs[1].format, ChannelFormat::Ambisonics(7));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn io_rename_bus_keeps_whitespace_identity_and_undo() {
        let mut e = crate::demo::demo_engine();
        let spaced = e.session().bus_by_name("Verb").unwrap().id;
        e.execute("setup.io", &json!({"action": "create_bus", "name": "Delay"})).unwrap();
        let unspaced = e.session().bus_by_name("Delay").unwrap().id;
        {
            let s = e.session_mut();
            s.busses.iter_mut().find(|b| b.id == spaced).unwrap().name = " Verb ".into();
            s.busses.iter_mut().find(|b| b.id == unspaced).unwrap().name = "Verb".into();
        }

        let err = e.execute("setup.io", &json!({"action": "rename_bus", "name": " Verb ", "new_name": "Verb"})).unwrap_err().to_string();
        assert!(err.contains("a bus named `Verb` exists"));
        assert_eq!(e.session().bus(spaced).unwrap().name, " Verb ");
        assert_eq!(e.session().bus(unspaced).unwrap().name, "Verb");

        e.execute("setup.io", &json!({"action": "rename_bus", "name": " Verb ", "new_name": "Hall"})).unwrap();
        assert_eq!(e.session().bus(spaced).unwrap().name, "Hall");
        assert_eq!(e.session().bus(unspaced).unwrap().name, "Verb");
        assert!(e.undo());
        assert_eq!(e.session().bus(spaced).unwrap().name, " Verb ");

        // With no exact padded bus, a legacy padded request still falls back to the canonical name.
        e.session_mut().busses.iter_mut().find(|b| b.id == spaced).unwrap().name = "Delay".into();
        e.execute("setup.io", &json!({"action": "rename_bus", "name": " Verb ", "new_name": "Hall"})).unwrap();
        assert_eq!(e.session().bus(unspaced).unwrap().name, "Hall");
        assert!(e.undo());
        assert_eq!(e.session().bus(unspaced).unwrap().name, "Verb");
    }

    #[test]
    fn io_refuses_names_routing_reads_as_built_in_routes() {
        let mut e = crate::demo::demo_engine();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Out 3-4", "first_channel": 2})).unwrap();
        let before = serde_json::to_value(e.session()).unwrap();
        for word in ["None", "NO INPUT", "no output", "Main", "MAIN", "out 1-2", "Master"] {
            for p in [
                json!({"action": "create_bus", "name": word}),
                json!({"action": "rename_bus", "name": "Verb", "new_name": word}),
                json!({"action": "create_output", "name": word}),
                json!({"action": "rename_output", "name": "Out 3-4", "new_name": word}),
            ] {
                let err = e.execute("setup.io", &p).unwrap_err().to_string();
                assert!(err.contains(word) && err.contains("reserved"), "{p}: {err}");
            }
        }
        assert_eq!(serde_json::to_value(e.session()).unwrap(), before, "a refused name changes nothing");
        // The main output path may take back a name routing reads as the main output.
        let main = e.session().outputs[0].name.clone();
        e.execute("setup.io", &json!({"action": "rename_output", "name": main, "new_name": "Monitors"})).unwrap();
        e.execute("setup.io", &json!({"action": "rename_output", "name": "Monitors", "new_name": "Main"})).unwrap();
        assert!(e.execute("setup.io", &json!({"action": "rename_output", "name": "Main", "new_name": "None"})).is_err());
        // A name that only starts with a route word still routes to the bus or output.
        e.execute("setup.io", &json!({"action": "create_bus", "name": "Main 2"})).unwrap();
        e.execute("setup.io", &json!({"action": "rename_output", "name": "Out 3-4", "new_name": "Master Out"})).unwrap();
        let s = e.session();
        let bus = s.bus_by_name("Main 2").unwrap().id;
        assert_eq!(super::super::track::parse_route(s, "Main 2"), Route::Bus(bus));
        assert_eq!(super::super::track::parse_route(s, "Master Out"), Route::Hardware("Master Out".into()));
    }

    /// The main output path cannot be deleted, so the main mix always has a path. A session saved
    /// with no output paths (an older build allowed deleting the last one) may create its first
    /// path under a main-route name; later paths still may not take one.
    #[test]
    fn the_main_output_path_cannot_be_deleted() {
        let mut e = crate::demo::demo_engine();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2})).unwrap();
        let main = e.session().outputs[0].name.clone();
        let before = e.session().outputs.clone();
        for name in [main.clone(), main.to_uppercase()] {
            assert!(e.execute("setup.io", &json!({"action": "delete_output", "name": name})).is_err(), "{name}");
        }
        assert_eq!(e.session().outputs, before, "a refused delete changes nothing");
        e.execute("setup.io", &json!({"action": "delete_output", "name": "Phones"})).unwrap();
        assert_eq!(e.session().outputs.len(), 1, "other paths can be deleted");

        e.session_mut().outputs.clear();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Main"})).unwrap();
        assert_eq!(e.session().outputs[0].name, "Main");
        // Only that first path may: a later output still may not take a main-route name.
        for word in ["Out 1-2", "master", "None"] {
            let err = e.execute("setup.io", &json!({"action": "create_output", "name": word})).unwrap_err().to_string();
            assert!(err.contains("reserved"), "{word}: {err}");
        }
        // An empty list does not open the no-route words to the first path.
        e.session_mut().outputs.clear();
        assert!(e.execute("setup.io", &json!({"action": "create_output", "name": "No Output"})).is_err());
        assert!(e.session().outputs.is_empty());
    }

    /// The first path is the main output: a format wider than the main mix carries is refused,
    /// while a later path may be as wide as any format.
    #[test]
    fn the_first_output_path_is_no_wider_than_the_main_mix_carries() {
        let mut e = Engine::default();
        e.session_mut().outputs.clear();
        for format in ChannelFormat::ALL.into_iter().filter(|f| f.channels() > soundcraft_mix::MAX_MAIN_CHANNELS) {
            let result = e.execute("setup.io", &json!({"action": "create_output", "name": "Wide", "format": format.label()}));
            assert!(result.unwrap_err().to_string().contains("2 to 16"), "{}", format.label());
            assert!(e.session().outputs.is_empty());
        }
        e.execute("setup.io", &json!({"action": "create_output", "name": "Main"})).unwrap();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Wide", "format": ChannelFormat::Ambisonics(7).label()})).unwrap();
        assert_eq!(e.session().outputs[1].format, ChannelFormat::Ambisonics(7));
    }

    /// Default on a session saved with no output paths makes the main path on channels 1-2
    /// first; the device's other pairs follow it.
    #[test]
    fn default_with_no_output_paths_puts_the_main_path_on_channels_1_2() {
        let mut e = Engine::default();
        e.session_mut().outputs.clear();
        e.execute("setup.io", &json!({"action": "default_outputs", "channels": 4})).unwrap();
        let paths: Vec<_> = e.session().outputs.iter().map(|path| (path.name.as_str(), path.first_channel)).collect();
        assert_eq!(paths, [("Out 1-2", 0), ("Out 3-4", 2)]);
    }

    #[test]
    fn current_timecode_sets_start() {
        let mut e = Engine::default();
        e.execute("edit.select", &json!({"start": 48_000})).unwrap();
        e.execute("setup.current_timecode", &json!({"timecode": "01:00:00:00"})).unwrap();
        let s = e.session();
        let shown = s.format_position(48_000, soundcraft_time::TimeFormat::Timecode);
        assert_eq!(shown, "01:00:00:00");
    }

    /// Such a label would leave the insertion point reading another timecode than the one asked for.
    #[test]
    fn current_timecode_refuses_a_label_the_rate_does_not_have() {
        use soundcraft_time::FrameRate;
        for (rate, wrong, right) in [
            (FrameRate::Fps24, "01:00:00:24", "01:00:00:23"),
            (FrameRate::Fps24, "01:60:00:00", "01:59:00:00"),
            (FrameRate::Fps29_97Drop, "01:01:00;00", "01:01:00;02"),
            (FrameRate::Fps29_97Drop, "01:01:00;01", "01:10:00;00"),
        ] {
            let mut e = Engine::default();
            e.session_mut().frame_rate = rate;
            e.execute("edit.select", &json!({"start": 48_000})).unwrap();
            let before = e.session().to_json().unwrap();
            let err = e.execute("setup.current_timecode", &json!({"timecode": wrong})).unwrap_err().to_string();
            assert!(err.contains(wrong) && err.contains(rate.label()), "names the label and the rate: {err}");
            assert_eq!(e.session().to_json().unwrap(), before, "{wrong} changed nothing");
            e.execute("setup.current_timecode", &json!({"timecode": right})).unwrap();
            assert_eq!(e.session().format_position(48_000, TimeFormat::Timecode), right);
        }
    }

    /// Dots separate the fields too, as in every other timecode field: a numeric keypad has no colon.
    #[test]
    fn current_timecode_takes_dots_and_refuses_bare_digits() {
        let mut e = Engine::default();
        e.execute("setup.current_timecode", &json!({"timecode": "01.00.00.00"})).unwrap();
        assert_eq!(e.session().format_position(0, TimeFormat::Timecode), "01:00:00:00");
        for digits in ["100", "01000000"] {
            let err = e.execute("setup.current_timecode", &json!({"timecode": digits})).unwrap_err().to_string();
            assert!(err.contains("HH:MM:SS:FF"), "{digits}: {err}");
        }
    }

    #[test]
    fn current_timecode_out_of_range_is_clamped() {
        use soundcraft_time::MAX_POSITION;
        for tc in ["-9223372036854775807:00:00:00", "9999999:00:00:00"] {
            let mut e = Engine::default();
            e.execute("edit.select", &json!({"start": 48_000})).unwrap();
            e.execute("setup.current_timecode", &json!({"timecode": tc})).unwrap();
            let start = e.session().timecode_start;
            assert!((-MAX_POSITION..=MAX_POSITION).contains(&start), "{tc}: start {start}");
            let reloaded = Session::from_json(&e.session().to_json().unwrap()).unwrap();
            assert_eq!(reloaded.timecode_start, start, "{tc}");
        }
    }

    #[test]
    fn click_countoff_settings() {
        let mut e = Engine::default();
        let r = e.execute("setup.click_countoff", &json!({"volume_db": -12.0, "countoff_bars": 4, "countoff": true})).unwrap();
        assert_eq!(r["volume_db"], -12.0);
        assert_eq!(e.session().edit.countoff_bars, 4);
        assert!(e.session().edit.countoff);
    }

    #[test]
    fn reading_or_reapplying_click_settings_does_not_change_the_session() {
        let mut e = Engine::default();
        let initial_revision = e.revision;
        let defaults = e.execute("setup.click_countoff", &json!({})).unwrap();
        assert_eq!(defaults["note_value"], Value::Null);
        assert_eq!(e.revision, initial_revision);
        let initial_session = e.session_arc();
        assert_eq!(e.execute("setup.click_countoff", &defaults).unwrap(), defaults);
        assert_eq!(e.revision, initial_revision);
        assert!(std::sync::Arc::ptr_eq(&e.session_arc(), &initial_session));
        assert!(!e.is_dirty());

        let params = json!({"note_value": 4.0, "volume_db": -12.0, "dotted": true, "countoff_bars": 3});
        let settings = e.execute("setup.click_countoff", &params).unwrap();
        assert!(e.is_dirty());
        e.mark_clean();
        let revision = e.revision;
        let session = e.session_arc();
        for request in [json!({}), params, settings.clone(), json!({"unrelated": true, "volume_db": "ignored"})] {
            assert_eq!(e.execute("setup.click_countoff", &request).unwrap(), settings);
            assert_eq!(e.revision, revision);
            assert!(std::sync::Arc::ptr_eq(&e.session_arc(), &session));
            assert!(!e.is_dirty());
            assert!(!e.can_undo());
        }
    }

    #[test]
    fn click_note_value_settings_round_trip_and_reject_invalid_denominators() {
        let mut e = Engine::default();
        let configured = e.execute("setup.click_countoff", &json!({"note_value": 4, "dotted": true})).unwrap();
        assert_eq!(configured["note_value"].as_f64(), Some(4.0));
        assert_eq!(configured["dotted"], true);
        let saved = e.session().to_json().unwrap();
        let mut restored = Engine::new(soundcraft_model::Session::from_json(&saved).unwrap());
        let readback = restored.execute("setup.click_countoff", &json!({})).unwrap();
        assert_eq!(readback["note_value"].as_f64(), Some(4.0));
        assert_eq!(readback["dotted"], true);
        let changed = restored.execute("setup.click_countoff", &json!({"note_value": 8, "dotted": false})).unwrap();
        assert_eq!(changed["note_value"].as_f64(), Some(8.0));
        assert_eq!(restored.execute("setup.click_countoff", &readback).unwrap(), readback);

        for bad_value in [json!(3), json!(4.5), json!("4"), json!(true), json!([]), json!(-4), json!(128)] {
            let error = restored.execute("setup.click_countoff", &json!({"note_value": bad_value, "dotted": false, "volume_db": -21.0})).unwrap_err();
            assert!(error.to_string().contains("note_value"), "{error}");
            assert_eq!(restored.execute("setup.click_countoff", &json!({})).unwrap(), readback);
        }

        let before_revision = restored.revision;
        let before_session = restored.session_arc();
        for bad_value in [json!("true"), json!(1), json!(null), json!({})] {
            let error = restored.execute("setup.click_countoff", &json!({"dotted": bad_value, "note_value": 8, "volume_db": -21.0})).unwrap_err();
            assert!(error.to_string().contains("dotted"), "{error}");
            assert_eq!(restored.revision, before_revision);
            assert!(std::sync::Arc::ptr_eq(&restored.session_arc(), &before_session));
            assert_eq!(restored.execute("setup.click_countoff", &json!({})).unwrap(), readback);
        }

        let reset = restored.execute("setup.click_countoff", &json!({"note_value": null})).unwrap();
        assert!(reset["note_value"].is_null());
        assert_eq!(reset["dotted"], true, "resetting the denominator keeps the separate dotted setting");
    }

    #[test]
    fn click_countoff_reports_the_meter_fallback_for_an_unsupported_saved_note_value() {
        let mut session = soundcraft_model::Session::default();
        session.edit.values.insert("click.note_value".into(), 3.0);
        session.edit.set_flag("click.dotted", true);
        let serialized = session.to_json().unwrap();
        let mut e = Engine::new(soundcraft_model::Session::from_json(&serialized).unwrap());
        let before = e.session_arc();
        let revision = e.revision;
        let settings = e.execute("setup.click_countoff", &json!({})).unwrap();
        assert!(settings["note_value"].is_null(), "readback reports the effective meter fallback");
        assert_eq!(settings["dotted"], true, "the independent preference remains stored");
        assert!(std::sync::Arc::ptr_eq(&e.session_arc(), &before));
        assert_eq!(e.revision, revision);
        assert_eq!(e.session().edit.values.get("click.note_value"), Some(&3.0));

        assert_eq!(e.execute("setup.click_countoff", &settings).unwrap(), settings, "the full response is valid input");
        assert!(!e.session().edit.values.contains_key("click.note_value"), "the explicit reset removes the unsupported stored value");
    }

    #[test]
    fn shortcuts_listed() {
        let mut e = Engine::default();
        let r = e.execute("setup.keyboard_shortcuts", &json!({})).unwrap();
        assert!(r["shortcuts"].as_array().unwrap().iter().any(|x| x["id"] == "edit.undo"));
    }

    #[test]
    fn empty_legacy_midi_updates_preserve_the_explicit_filter_mode() {
        let mut e = Engine::default();
        let command = "setup.midi_input_filter";
        let only = e.execute(command, &json!({"mode": "only", "kinds": ["notes"]})).unwrap();
        let before = e.session().edit.flags.clone();
        for params in [json!({"filter": []}), json!({"allow": ["unknown"]}), json!({"filter": [null], "allow": []})] {
            assert_eq!(e.execute(command, &params).unwrap(), only);
            assert_eq!(e.session().edit.flags, before);
        }

        e.execute(command, &json!({"allow": ["cc"]})).unwrap();
        assert!(!e.session().edit.flag("midi.filter.only"));
        assert!(!e.session().edit.flag("midi.filter.cc"));

        // Recognized legacy edits still switch to the inferred mode, with allow applied last.
        e.execute(command, &json!({"mode": "all", "filter": ["notes", "unknown"]})).unwrap();
        assert!(!e.session().edit.flag("midi.filter.all"));
        assert!(e.session().edit.flag("midi.filter.notes"));
        e.execute(command, &json!({"filter": ["notes", "sysex"], "allow": ["notes"]})).unwrap();
        assert!(!e.session().edit.flag("midi.filter.notes"));
        assert!(e.session().edit.flag("midi.filter.sysex"));
    }

    #[test]
    fn engine_and_midi_settings() {
        let mut e = Engine::default();
        let r = e.execute("setup.playback_engine", &json!({"buffer_size": 300, "device": "Interface"})).unwrap();
        assert_eq!(r["applied"], false);
        assert_eq!(r["buffer_size"], 300);
        assert_eq!(r["device"], "Interface");
        let r = e.execute("setup.midi_input_filter", &json!({"filter": ["sysex", "bogus"]})).unwrap();
        assert_eq!(r["filtered"], json!(["sysex"]));
        let r = e.execute("setup.midi_input_filter", &json!({"mode": "only", "kinds": ["notes", "cc"]})).unwrap();
        assert_eq!(r["filtered"], json!(["pitch_bend", "mono_aftertouch", "poly_aftertouch", "program", "sysex", "realtime"]));
        let r = e.execute("setup.midi_input_filter", &json!({"mode": "all", "kinds": ["notes"]})).unwrap();
        assert_eq!(r["filtered"], json!([]));
        assert!(e.session().edit.flag("midi.filter.all"));
        assert!(!e.session().edit.flag("midi.filter.mode.all_except"));
        let r = e.execute("setup.midi_input_filter", &json!({"mode": "all_except", "kinds": ["program"]})).unwrap();
        assert_eq!(r["filtered"], json!(["program"]), "All Except retains the selected Program Change filter");
        assert!(e.session().edit.flag("midi.filter.mode.all_except"), "All Except with a selection remains explicit");
        e.execute("setup.midi_input_filter", &json!({"mode": "all"})).unwrap();
        let before = e.session().edit.flags.clone();
        assert!(e.execute("setup.midi_input_filter", &json!({"mode": "invalid"})).is_err());
        assert_eq!(e.session().edit.flags, before, "invalid mode is rejected before mutation");
        for invalid in [json!("notes"), json!(["note"]), json!([1])] {
            assert!(e.execute("setup.midi_input_filter", &json!({"mode": "only", "kinds": invalid})).is_err());
            assert_eq!(e.session().edit.flags, before, "invalid kinds are rejected before mutation");
        }
        let r = e.execute("setup.midi_input_filter", &json!({"mode": "all_except", "kinds": []})).unwrap();
        assert_eq!(r["filtered"], json!([]));
        // Legacy scripts remain incremental and retain allow-over-filter precedence.
        let r = e.execute("setup.midi_input_filter", &json!({"filter": ["sysex"], "allow": ["notes"]})).unwrap();
        assert_eq!(r["filtered"], json!(["sysex"]));
        assert!(!e.session().edit.flag("midi.filter.all"), "legacy edits replace saved All mode");
        assert!(!e.session().edit.flag("midi.filter.mode.all_except"), "legacy edits use inferred mode");
        let r = e.execute("setup.midi_input_devices", &json!({"enable": ["Keys"]})).unwrap();
        assert_eq!(r["enabled"], json!(["Keys"]));
        assert_eq!(r["applied"], false, "headless switches no device");
        let r = e.execute("setup.video_sync_offset", &json!({"frames": 2})).unwrap();
        assert_eq!(r["samples"], 3200.0);
    }

    #[test]
    fn playback_engine_does_not_pretend_the_device_changed() {
        let mut e = Engine::default();
        let r = e.execute("setup.playback_engine", &json!({})).unwrap();
        assert_eq!(r["applied"], false);
        assert!(r["buffer_size"].is_null(), "no invented default buffer: {r}");
        assert!(r["device"].is_null());
        assert_eq!(r["delay_compensation"], true, "the session default, not a device claim");

        let r = e.execute("setup.hardware", &json!({"buffer_size": 300, "device": "Interface"})).unwrap();
        assert_eq!(r["applied"], false);
        assert_eq!(r["buffer_size"], 300, "kept, not rounded to a power of two");
        assert_eq!(r["device"], "Interface");
        assert_eq!(e.session().edit.value("engine.buffer_size", -1.0), 300.0);

        let r = e.execute("setup.playback_engine", &json!({"delay_compensation": false})).unwrap();
        assert_eq!(r["applied"], false);
        assert_eq!(r["delay_compensation"], false);
        assert_eq!(r["buffer_size"], 300, "delay compensation does not clear a stored buffer");
        assert!(!e.session().edit.delay_compensation);

        let err = e.execute("setup.playback_engine", &json!({"buffer_size": 8, "delay_compensation": true, "device": "Other"})).unwrap_err();
        assert!(err.to_string().contains("16..=8192"), "{err}");
        assert!(!e.session().edit.delay_compensation, "an invalid buffer changes nothing");
        assert_eq!(e.session().edit.value("engine.buffer_size", -1.0), 300.0);
        assert_eq!(text(&e.session().edit, "engine.device").as_deref(), Some("Interface"));
        assert!(e.execute("setup.hardware", &json!({"buffer_size": "big"})).is_err());

        let err = e.execute("setup.playback_engine", &json!({"device": 42, "delay_compensation": true})).unwrap_err();
        assert!(err.to_string().contains("`device` must be a string or null"), "{err}");
        assert!(!e.session().edit.delay_compensation, "an invalid device changes nothing");
        assert_eq!(text(&e.session().edit, "engine.device").as_deref(), Some("Interface"));

        let r = e.execute("setup.hardware", &json!({"buffer_size": null, "device": ""})).unwrap();
        assert_eq!(r["applied"], false);
        assert!(r["buffer_size"].is_null());
        assert!(r["device"].is_null());
    }

    /// Headless refuses `input_offsets` the desktop app refuses, before it changes anything, as it
    /// does a bad `record_offset`; valid ones get the note that they are not stored.
    #[test]
    fn headless_checks_input_offsets_as_the_app_does() {
        let mut e = Engine::default();
        let compensation = e.session().edit.delay_compensation;
        for id in ["setup.hardware", "setup.playback_engine"] {
            for wrong in [
                json!(42),
                json!({"first": 1, "samples": 42}),
                json!([{"first": 0, "samples": 1}]),
                json!([{"first": 1, "samples": crate::RECORD_OFFSET_LIMIT + 1}]),
                json!([{"first": 1, "samples": 1.5}]),
                json!([{"first": 1, "last": 8, "samples": 1}, {"first": 8, "samples": 2}]),
            ] {
                let err = e.execute(id, &json!({"input_offsets": wrong, "buffer_size": 300, "delay_compensation": !compensation})).unwrap_err();
                assert!(err.to_string().contains("input"), "{id} {wrong}: {err}");
                assert!(!e.session().edit.values.contains_key("engine.buffer_size"), "{id} {wrong}: a refused offset changes nothing");
                assert_eq!(e.session().edit.delay_compensation, compensation, "{id} {wrong}");
            }
            let r = e.execute(id, &json!({"input_offsets": [{"first": 15, "last": 22, "samples": -crate::RECORD_OFFSET_LIMIT}]})).unwrap();
            assert!(r["input_offsets"].is_null() && r["note"].as_str().is_some_and(|n| n.starts_with("input_offsets is not stored")), "{id}: {r}");
        }
    }

    #[test]
    fn headless_says_whether_the_buffer_is_the_device_default_as_the_app_does() {
        let mut e = Engine::default();
        for id in ["setup.playback_engine", "setup.hardware"] {
            let r = e.execute(id, &json!({})).unwrap();
            assert_eq!(r["buffer_default"], true, "no size stored: {r}");
        }
        let r = e.execute("setup.hardware", &json!({"buffer_size": 300})).unwrap();
        assert_eq!(r["buffer_default"], false, "{r}");
        let r = e.execute("setup.playback_engine", &json!({"delay_compensation": false})).unwrap();
        assert_eq!(r["buffer_default"], false, "the stored size stays: {r}");
        let r = e.execute("setup.playback_engine", &json!({"buffer_size": null})).unwrap();
        assert_eq!((&r["buffer_size"], &r["buffer_default"]), (&Value::Null, &json!(true)), "{r}");
    }

    #[test]
    fn headless_checks_the_record_offset_and_says_it_was_not_applied() {
        let mut e = Engine::default();
        for id in ["setup.hardware", "setup.playback_engine"] {
            for wrong in [json!(crate::RECORD_OFFSET_LIMIT + 1), json!(-crate::RECORD_OFFSET_LIMIT - 1), json!(1.5), json!("64")] {
                let err = e.execute(id, &json!({"record_offset": wrong, "buffer_size": 300})).unwrap_err();
                assert!(err.to_string().contains("record_offset"), "{id} {wrong}: {err}");
                assert!(!e.session().edit.values.contains_key("engine.buffer_size"), "{id} {wrong}: a refused offset changes nothing");
            }
            let r = e.execute(id, &json!({"record_offset": -crate::RECORD_OFFSET_LIMIT})).unwrap();
            assert_eq!(r["applied"], false, "{id}");
            assert!(r.get("record_offset").is_some_and(Value::is_null), "{id}: reported as not set headless: {r}");
            let r = e.execute(id, &json!({"record_offset": 100})).unwrap();
            assert!(r["note"].as_str().is_some_and(|n| n.contains("record_offset is not stored")), "{id}: the result says it wasn't kept: {r}");
            let r = Engine::default().execute(id, &json!({"buffer_size": 256})).unwrap();
            assert!(r.get("note").is_none(), "{id}: no note without a record offset: {r}");
            assert!(r.get("input_offsets").is_some_and(Value::is_null), "{id}: input_offsets is always reported: {r}");
            let r = e.execute(id, &json!({"input_offsets": [{"first": 1, "samples": 42}]})).unwrap();
            assert!(r["input_offsets"].is_null(), "{id}: {r}");
            assert!(r["note"].as_str().is_some_and(|n| n.starts_with("input_offsets is not stored")), "{id}: {r}");
            let r = e.execute(id, &json!({"record_offset": 10, "input_offsets": []})).unwrap();
            assert!(r["note"].as_str().is_some_and(|n| n.starts_with("record_offset and input_offsets are not stored")), "{id}: {r}");
        }
    }

    #[test]
    fn import_session_data_brings_tracks_and_audio() {
        let dir = std::env::temp_dir().join(format!("sc-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = Engine::default();
        let r = e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Kick", "Keys"]})).unwrap();
        assert_eq!(r["tracks"].as_array().unwrap().len(), 2);
        assert_eq!(r["missing"], json!([]));
        let kick = e.session().track_by_name("Kick").unwrap();
        let src = kick.clips()[0].source().unwrap();
        assert!(e.session().pool.get(src).is_some());
        assert_eq!(e.session().track_by_name("Keys").unwrap().clips().len(), 1);
        assert!(e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Nope"]})).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_session_data_brings_the_groups_of_the_tracks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        donor.session_mut().groups.clear();
        donor.execute("track.group", &json!({"name": "Rhythm", "tracks": ["Kick", "Snare", "Keys"], "edit": false, "attributes": ["pan"]})).unwrap();
        donor.execute("track.group", &json!({"name": "Low", "tracks": ["Kick", "Bass"]})).unwrap();
        donor.execute("track.group_suspend_all", &json!({})).unwrap();
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 2})).unwrap();
        e.execute("track.group", &json!({"name": "Rhythm"})).unwrap();
        let own = e.session().groups.clone();
        let import = json!({"path": path, "tracks": ["Kick", "Keys"]});
        e.execute("file.import_session_data", &import).unwrap();

        let s = e.session();
        assert_eq!(s.groups.len(), 2, "one group still links two tracks");
        let (mine, came) = (&s.groups[0], &s.groups[1]);
        assert_eq!(*mine, own[0], "the session's own group stays as it was");
        assert_eq!(came.members, ["Kick", "Keys"].map(|n| s.track_by_name(n).unwrap().id));
        assert_eq!((came.edit, came.mix, came.active, came.attributes.clone()), (false, true, true, vec!["pan".to_string()]));
        assert!(came.id != mine.id && came.letter != mine.letter && came.name != mine.name);

        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().groups, own);
        // Where groups are suspended, the new one is too, and comes back with the others.
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        e.execute("file.import_session_data", &import).unwrap();
        assert!(!e.session().groups[1].active);
        e.execute("track.group_suspend_all", &json!({})).unwrap();
        assert!(e.session().groups.iter().all(|g| g.active));
    }

    /// Only the group whose letter is taken here gets another one: it doesn't push the file's other groups along.
    #[test]
    fn import_session_data_keeps_the_group_letters_that_are_free() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        donor.session_mut().groups.clear();
        for (name, tracks) in [("Drums", ["Kick", "Snare"]), ("Low", ["Kick", "Bass"]), ("Music", ["Keys", "Pad"])] {
            donor.execute("track.group", &json!({"name": name, "tracks": tracks})).unwrap();
        }
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 2})).unwrap();
        e.execute("track.group", &json!({"name": "Mine"})).unwrap();
        e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        let groups: Vec<_> = e.session().groups.iter().map(|g| (g.name.as_str(), g.letter)).collect();
        assert_eq!(groups, [("Mine", 'a'), ("Drums", 'd'), ("Low", 'b'), ("Music", 'c')]);
    }

    /// Nor does it where the file uses every letter, whether its other groups come along or not.
    #[test]
    fn import_session_data_keeps_free_group_letters_of_a_file_that_uses_them_all() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        donor.session_mut().groups.clear();
        for c in 'a'..='z' {
            let tracks = if c <= 'b' { ["Kick", "Snare"] } else { ["Keys", "Pad"] };
            donor.execute("track.group", &json!({"name": c.to_string(), "tracks": tracks})).unwrap();
        }
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = Engine::default();
        e.execute("track.new", &json!({"count": 2})).unwrap();
        e.execute("track.group", &json!({"name": "Mine"})).unwrap();
        let letters = |e: &Engine| e.session().groups.iter().map(|g| g.letter).collect::<String>();

        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Kick", "Snare"]})).unwrap();
        assert_eq!(letters(&e), "acb");
        e.execute("edit.undo", &json!({})).unwrap();
        // All of them make one more group than there are letters: the one that has to move shares the last.
        e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        assert_eq!(letters(&e), "azbcdefghijklmnopqrstuvwxyz");
    }

    /// A damaged file can hold any character as a group's letter: only a to z come in.
    #[test]
    fn import_session_data_replaces_a_group_letter_outside_a_to_z() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        donor.session_mut().groups.clear();
        donor.execute("track.group", &json!({"name": "Rhythm", "tracks": ["Kick", "Snare"]})).unwrap();
        donor.session_mut().groups[0].letter = '?';
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = Engine::default();
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Kick", "Snare"]})).unwrap();
        assert!(e.session().groups[0].letter.is_ascii_lowercase());
    }

    /// A track a script picks twice comes twice, and both copies are in the group.
    #[test]
    fn import_session_data_groups_every_copy_of_a_track_picked_twice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        donor.session_mut().groups.clear();
        donor.execute("track.group", &json!({"name": "Rhythm", "tracks": ["Kick", "Snare"]})).unwrap();
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = Engine::default();
        let reply = e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Kick", "Kick", "Snare"]})).unwrap();
        let came: Vec<TrackId> = serde_json::from_value(reply["tracks"].clone()).unwrap();
        assert_eq!(came.len(), 3);
        assert_eq!(e.session().groups.len(), 1);
        assert_eq!(e.session().groups[0].members, came);
    }

    /// #2920: as when that session is opened, also when this one runs at another rate, and again when this one is opened.
    #[test]
    fn import_session_data_names_a_file_that_was_cut_off() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        // A linked file at a rate of its own, whose length is rounded one way at 48 kHz and another at 96.
        let take = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![vec![0.25; 4_416]] };
        std::fs::write(dir.join("take.wav"), craft_audio::encode(&take, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        donor.execute("file.import_audio", &json!({"path": dir.join("take.wav"), "link": true})).unwrap();
        crate::io::save_session(&mut donor, &path).unwrap();
        let kick = donor.session().track_by_name("Kick").unwrap().clips()[0].source().unwrap();
        let wav = dir.join(&donor.session().source(kick).unwrap().path);
        let rates = [44_100, 48_000, 96_000];
        // The files named by the import, and by opening the session it went into, which is saved in a folder of its own.
        let named = |folder: &str, rate: u32| {
            let mut e = Engine::default();
            e.session_mut().sample_rate = soundcraft_time::SampleRate::new(rate).unwrap();
            let missing = e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Kick", "take"]})).unwrap()["missing"].clone();
            let saved = dir.join(format!("{folder} {rate}/Song.scraft")).to_string_lossy().into_owned();
            crate::io::save_session(&mut e, &saved).unwrap();
            [missing, json!(crate::io::open_session(&mut Engine::default(), saved).unwrap())]
        };
        for rate in rates {
            assert_eq!(named("whole", rate), [json!([]), json!([])], "a whole file is as long as expected at {rate} Hz");
        }
        let whole = std::fs::metadata(&wav).unwrap().len();
        std::fs::File::options().write(true).open(&wav).unwrap().set_len(whole / 2).unwrap();
        for named in rates.into_iter().flat_map(|rate| named("cut off", rate)) {
            let [named] = named.as_array().unwrap().as_slice() else { panic!("one file was cut off: {named}") };
            assert!(named.as_str().unwrap().contains("Kick.wav: its audio is shorter than the session expects"), "{named}");
        }
    }

    /// A linked recording with a digest opens only at exactly its saved length, so the session it is imported into saves
    /// the length it plays, not a longer one that the session it came from expected.
    #[test]
    fn a_verified_recording_imported_at_another_rate_still_opens() {
        let scratch = tempfile::tempdir().unwrap();
        let dir = scratch.path();
        let take = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
        std::fs::write(dir.join("take.wav"), craft_audio::encode(&take, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let mut donor = Engine::default();
        donor.execute("file.import_audio", &json!({"path": dir.join("take.wav"), "link": true})).unwrap();
        donor.session_mut().sources[0].frames *= 2;
        let path = dir.join("Donor.scraft").to_string_lossy().into_owned();
        crate::io::save_session(&mut donor, &path).unwrap();

        let mut e = Engine::default();
        e.session_mut().sample_rate = soundcraft_time::SampleRate::new(96_000).unwrap();
        let reply = e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        assert_eq!(reply["missing"].as_array().unwrap().len(), 1, "{reply}");
        let saved = dir.join("Mix/Song.scraft").to_string_lossy().into_owned();
        crate::io::save_session(&mut e, &saved).unwrap();
        let mut again = Engine::default();
        assert_eq!(crate::io::open_session(&mut again, saved).unwrap(), Vec::<String>::new());
        assert!(again.session().pool.get(again.session().sources[0].id).is_some());
    }

    #[test]
    fn import_session_data_refuses_tracks_that_are_no_list_of_names() {
        let dir = std::env::temp_dir().join(format!("sc-import-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        crate::io::save_session(&mut crate::demo::demo_engine(), &path).unwrap();
        let mut e = Engine::default();
        let before = e.session().clone();
        for tracks in [json!("Kick"), json!(["Kick", 1])] {
            let refused = e.execute("file.import_session_data", &json!({"path": path, "tracks": tracks})).unwrap_err();
            assert!(refused.to_string().ends_with("`tracks` must be a list of track names"), "{tracks}: {refused}");
            assert_eq!(*e.session(), before, "{tracks} brought other tracks");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_session_data_brings_auto_rename_schemes_under_new_keys() {
        let dir = std::env::temp_dir().join(format!("sc-import-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = crate::demo::demo_engine();
        let kick: Vec<_> = donor.session().track_by_name("Kick").unwrap().clips().iter().map(|c| c.id.0).collect();
        donor.execute("clip.auto_rename", &json!({"clips": kick, "name": "Hit", "number": 5})).unwrap();
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = crate::demo::demo_engine();
        let bass = e.session().track_by_name("Bass").unwrap().clips()[0].id;
        e.execute("clip.auto_rename", &json!({"clips": [bass], "name": "Low"})).unwrap();
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Kick"]})).unwrap();
        let s = e.session();
        assert_eq!(s.auto_names.len(), 2, "the donor's scheme comes in beside this session's");
        let imported = s.tracks.iter().rfind(|t| t.name.starts_with("Kick")).unwrap();
        let keys: std::collections::BTreeSet<_> = imported.clips().iter().map(|c| c.auto_name).collect();
        assert_eq!(keys.len(), 1, "the imported clips still share one scheme");
        let key = keys.into_iter().next().flatten().unwrap();
        assert_eq!((s.auto_names[&key].name.as_str(), s.auto_names[&key].number), ("Hit", 5));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// From a session at twice the rate every time has half as many samples here: clips that touch still do, and the two
    /// points of a step in automation or clip gain stay a sample apart.
    #[test]
    fn import_session_data_keeps_every_time_of_a_session_at_another_sample_rate() {
        use soundcraft_model::{AutoParam, Clip, FileFormat};
        let dir = std::env::temp_dir().join(format!("sc-import-rate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = Engine::default();
        donor.execute("session.new", &json!({"sample_rate": 96_000})).unwrap();
        let s = donor.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        let second = craft_audio::AudioBuffer { sample_rate: 96_000, channels: vec![vec![0.5; 96_000]] };
        let source = crate::io::add_source(s, "vox", second, None, FileFormat::Wav);
        let mut a = Clip::audio(s.new_clip_id(), "a", source, 4_800, 192_001, 24_001);
        (a.fade_in.len, a.fade_out.len, a.sync_point) = (480, 960, 9_600);
        a.gain_env = vec![(0, 0.0), (12_001, 0.0), (12_002, -6.0)];
        let b = Clip::audio(s.new_clip_id(), "b", source, 48_000, a.end(), 48_000);
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips = vec![a, b];
        tr.lane_mut(&AutoParam::Volume).write_range(192_000, 240_000, -6.0, 0.0);
        crate::io::save_session(&mut donor, &path).unwrap();

        let mut e = Engine::default();
        assert_eq!(e.session().sample_rate.hz(), 48_000);
        e.execute("file.import_session_data", &json!({"path": path})).unwrap();
        let tr = e.session().track_by_name("Vox").unwrap();
        let clips: Vec<_> = tr.clips().iter().map(|c| (c.source_offset(), c.start, c.end())).collect();
        assert_eq!(clips, [(2_400, 96_001, 108_001), (24_000, 108_001, 132_001)]);
        let a = &tr.clips()[0];
        assert_eq!((a.fade_in.len, a.fade_out.len, a.sync_point), (240, 480, 4_800));
        assert_eq!(a.gain_env, [(0, 0.0), (6_001, 0.0), (6_002, -6.0)]);
        let volume: Vec<_> = tr.lane(&AutoParam::Volume).unwrap().points.iter().map(|p| (p.at, p.value)).collect();
        assert_eq!(volume, [(96_000, 0.0), (96_001, -6.0), (120_000, -6.0), (120_001, 0.0)]);
        assert_eq!(e.execute("session.audio_health", &json!({})).unwrap()["healthy"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Original Time Stamp of a clip is the same timecode here, so Spot sends the clip where it was recorded.
    #[test]
    fn import_session_data_keeps_the_time_stamps_of_a_session_at_another_sample_rate() {
        use soundcraft_time::{SampleRate, TimeFormat};
        let dir = std::env::temp_dir().join(format!("sc-import-stamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (from, to) in [(96_000, 48_000), (44_100, 48_000), (48_000, 96_000)] {
            let path = dir.join(format!("donor-{from}.scraft")).to_string_lossy().into_owned();
            let mut donor = Engine::new(Session::new("Donor", SampleRate::new(from).unwrap()));
            let s = donor.session_mut();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
            let audio = craft_audio::AudioBuffer { sample_rate: from, channels: vec![vec![0.5; 4_800]] };
            let source = crate::io::add_source(s, "vox", audio, None, soundcraft_model::FileFormat::Wav);
            s.sources[0].time_reference = 3_605 * u64::from(from);
            let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "vox", source, 0, 0, 4_800);
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips = vec![clip];
            crate::io::save_session(&mut donor, &path).unwrap();

            let mut e = Engine::new(Session::new("Here", SampleRate::new(to).unwrap()));
            e.execute("file.import_session_data", &json!({"path": path})).unwrap();
            let stamp = e.session().sources[0].time_reference as i64;
            assert_eq!(e.session().format_position(stamp, TimeFormat::Timecode), "01:00:05:00", "{from} to {to} Hz");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The clip plays all 16 samples of its file from sample 1 on: with both ends rounded it would get 18 here, its file 17.
    /// That goes also for a file that is missing now and may be found later.
    #[test]
    fn import_session_data_keeps_a_clip_of_a_whole_file_within_its_audio_at_another_sample_rate() {
        let dir = std::env::temp_dir().join(format!("sc-import-whole-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        let mut donor = Engine::default();
        donor.execute("session.new", &json!({"sample_rate": 44_100})).unwrap();
        let s = donor.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        let audio = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![vec![0.5; 16]] };
        let source = crate::io::add_source(s, "vox", audio, None, soundcraft_model::FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "a", source, 0, 1, 16);
        crate::edit::place_clip(s, t, clip);
        crate::io::save_session(&mut donor, &path).unwrap();

        for missing in [false, true] {
            if missing {
                std::fs::remove_dir_all(dir.join("Audio Files")).unwrap();
            }
            let mut e = Engine::default();
            e.execute("file.import_session_data", &json!({"path": path})).unwrap();
            assert_eq!(e.execute("session.audio_health", &json!({})).unwrap()["healthy"], !missing);
            let clip = &e.session().track_by_name("Vox").unwrap().clips()[0];
            assert_eq!((clip.start, clip.length), (1, 17), "missing: {missing}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn import_session_data_brings_a_samplers_sample() {
        let dir = std::env::temp_dir().join(format!("sc-import-sampler-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("hit.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 4_800]] };
        std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let mut donor = Engine::default();
        donor.execute("track.new", &json!({"count": 1, "name": "Pads", "kind": "instrument"})).unwrap();
        donor.execute("mix.sampler_load", &json!({"track": "Pads", "path": wav.to_string_lossy()})).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = crate::demo::demo_engine();
        e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Pads"]})).unwrap();
        let sample = e.session().track_by_name("Pads").and_then(|t| t.instrument.as_ref()).and_then(|i| i.sample).unwrap();
        let src = e.session().source(sample).unwrap();
        assert_eq!(src.name, "hit");
        assert!(e.session().pool.get(sample).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An imported track keeps the donor track's MIDI output; one without an output gets none.
    #[test]
    fn import_session_data_brings_the_tracks_midi_output() {
        use soundcraft_model::MidiOutput;
        let dir = std::env::temp_dir().join(format!("sc-import-midi-out-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut donor = Engine::default();
        donor.execute("track.new", &json!({"count": 1, "name": "Synth", "kind": "midi"})).unwrap();
        donor.execute("track.new", &json!({"count": 1, "name": "Keys", "kind": "instrument"})).unwrap();
        donor.execute("track.midi_output", &json!({"tracks": ["Synth"], "output": "MIDI:3:DIN"})).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        crate::io::save_session(&mut donor, &path).unwrap();
        let mut e = crate::demo::demo_engine();
        let r = e.execute("file.import_session_data", &json!({"path": path, "tracks": ["Synth", "Keys"]})).unwrap();
        let ids: Vec<TrackId> = r["tracks"].as_array().unwrap().iter().map(|t| TrackId(t.as_u64().unwrap())).collect();
        let s = e.session();
        assert_eq!(MidiOutput::of(&s.edit, ids[0]), Some(MidiOutput { device: "DIN", channel: 2 }));
        assert_eq!(MidiOutput::of(&s.edit, ids[1]), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `tracks` of `donor`, imported into a session that has a track already.
    fn import_from(donor: &mut Engine, name: &str, tracks: &[&str]) -> Engine {
        let dir = std::env::temp_dir().join(format!("sc-import-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("donor.scraft").to_string_lossy().into_owned();
        crate::io::save_session(donor, &path).unwrap();
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox"})).unwrap();
        e.execute("file.import_session_data", &json!({"path": path, "tracks": tracks})).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        e
    }

    #[test]
    fn import_session_data_keeps_tracks_in_the_folders_that_come_along() {
        let mut donor = Engine::default();
        for name in ["Kick", "Snare", "Bass"] {
            donor.execute("track.new", &json!({"name": name})).unwrap();
        }
        donor.execute("track.move_to_new_folder", &json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
        donor.execute("track.move_to_new_folder", &json!({"tracks": ["Drums", "Bass"], "name": "Rhythm"})).unwrap();
        let e = import_from(&mut donor, "folders", &["Bass", "Kick", "Snare", "Drums"]);
        let s = e.session();
        let tracks: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.folder.map(|f| s.track(f).unwrap().name.as_str()))).collect();
        assert_eq!(tracks, [("Vox", None), ("Bass", None), ("Drums", None), ("Kick", Some("Drums")), ("Snare", Some("Drums"))]);
    }

    #[test]
    fn import_session_data_keeps_tracks_on_the_vca_masters_that_come_along() {
        let mut donor = Engine::default();
        for (name, kind) in [("Kick", "audio"), ("Bass", "audio"), ("Drums", "vca"), ("Low", "vca")] {
            donor.execute("track.new", &json!({"name": name, "kind": kind})).unwrap();
        }
        donor.execute("track.vca", &json!({"tracks": ["Kick"], "vca": "Drums"})).unwrap();
        donor.execute("track.vca", &json!({"tracks": ["Bass"], "vca": "Low"})).unwrap();
        let e = import_from(&mut donor, "vcas", &["Kick", "Bass", "Drums"]);
        let track = |name| e.session().track_by_name(name).unwrap();
        assert_eq!(track("Kick").mixer.vca, Some(track("Drums").id.0));
        assert_eq!(track("Bass").mixer.vca, None);
    }
}
