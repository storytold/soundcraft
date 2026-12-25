//! More Options toggles, the Setup menu (hardware, playback engine, I/O, timecode, click,
//! shortcuts, MIDI setup) and File › Import › Session Data.
use super::{CommandSpec, always, bad, command_specs, i64_or, str_param, track_param, tracks_param};

use super::more_util::{midi_settings_of_copy, set_text, store_value, text, text_value, toggle_flag, unused, values_with_prefix};
use crate::{Engine, EngineError, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{BusId, ChannelFormat, ClipContent, Group, GroupId, OutputPath, Route, Session, SourceId, TrackId, TrackKind};
use soundcraft_time::Timecode;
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

const MIDI_FILTER_KINDS: [&str; 8] = ["notes", "pitch_bend", "mono_aftertouch", "poly_aftertouch", "program", "cc", "sysex", "realtime"];

pub fn specs() -> Vec<CommandSpec> {
    vec![
        option!("options.destructive_punch", "DestructivePunch", "options.destructive_punch"),
        option!("options.transport_online", "Transport Online", "options.transport_online"),
        option!(unused "options.dynamic_transport", "Dynamic Transport", "options.dynamic_transport"),
        option!(
            unused "options.marker_target_follows_selection",
            "Marker Target Follows First Selected Track",
            "options.marker_target_follows_first_selected_track"
        ),
        option!("options.midi_thru", "MIDI Thru", "options.midi_thru"),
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
            "{device?: output name, buffer_size?: 16..=8192 or null} — output device and buffer. Applied only in the desktop app (Playback Engine window / ui.audio_device), which returns the open device. Headless stores the request and returns applied: false; buffer_size is null when unset. Any integer in range, not rounded to the window's power-of-two sizes. Sample rate is the session's",
            always,
            |e, p| engine_settings(e, p, "setup.hardware")
        ),
        cmd!(
            noundo "setup.playback_engine",
            "Playback Engine...",
            ["Setup"],
            None,
            "{device?: output name, buffer_size?: 16..=8192 or null, delay_compensation?: bool} — device and buffer as setup.hardware (applied only in the desktop app, or via ui.audio_device); delay_compensation is applied here too. Headless returns applied: false and does not invent a buffer",
            always,
            |e, p| engine_settings(e, p, "setup.playback_engine")
        ),
        cmd!(noundo "setup.disk_allocation", "Disk Allocation...", ["Setup"], None, "{path?, track?} — the record folder for the session, or for one track", always, disk_allocation),
        cmd!(noundo "setup.peripherals", "Peripherals...", ["Setup"], None, "{settings?: {name: number|bool|string}} — control surface / sync device settings", always, peripherals),
        cmd!(
            "setup.io",
            "I/O...",
            ["Setup"],
            None,
            "{action?: list|create_bus|rename_bus|delete_bus|create_output|rename_output|delete_output, name?, new_name?, format?: stereo, first_channel?: 0} — a bus or output may not take a name track routing reads as a built-in route (none, no input, no output, main, out 1-2, master, any case); only the first output path, the main output, may take main, out 1-2 or master",
            always,
            io_setup
        ),
        cmd!(
            "setup.current_timecode",
            "Current Timecode Position...",
            ["Setup"],
            None,
            "{timecode: 'HH:MM:SS:FF'} — sets the session start so the insertion point reads this timecode",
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
        cmd!(noundo "setup.midi_studio", "MIDI Studio...", ["Setup", "MIDI"], None, "{devices?: [names]} — the MIDI devices in the studio", always, |e, p| {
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
            "{path, tracks?: [names]} — imports tracks (clips, playlists, mixer, automation, audio, and the groups that link them) from another session",
            always,
            import_session_data
        ),
    ]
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

/// Headless `setup.hardware` / `setup.playback_engine`. Playback never reads `engine.device` or
/// `engine.buffer_size` (only this command does); they are kept so a later call can report the
/// request. The result says `applied: false` and leaves `buffer_size` null until one was stored.
fn engine_settings(e: &mut Engine, p: &Value, id: &str) -> Result<Value> {
    let buffer = buffer_param(id, p)?;
    let device = device_param(id, p)?;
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
    Ok(json!({
        "applied": false,
        "device": text(&s.edit, "engine.device"),
        "buffer_size": buffer_size,
        "sample_rate": s.sample_rate.hz(),
        "bit_depth": s.bit_depth,
        "delay_compensation": s.edit.delay_compensation,
    }))
}

fn disk_allocation(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.disk_allocation";
    let t = track_param(e, id, p, "track")?;
    // The path that is checked is the path that is stored. `text_value` trims, cuts to 200
    // characters, and trims again, which is what `set_text` keeps.
    // An empty one clears the setting and names no folder, so it isn't checked.
    let path = str_param(p, "path").map(text_value);
    // Checked before `session_mut` so a refused path leaves the session untouched.
    if let Some(path) = path.as_deref().filter(|v| !v.is_empty()) {
        crate::file_access::check_write(path).map_err(EngineError::Io)?;
    }
    let s = e.session_mut();
    if let Some(path) = path.as_deref() {
        let key = t.map_or_else(|| "disk.root".to_string(), |t| format!("disk.track.{}", t.0));
        set_text(&mut s.edit, &key, Some(path));
    }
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
    let id = "setup.io";
    let action = str_param(p, "action").unwrap_or("list");
    if action == "list" {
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
            let first = i64_or(p, "first_channel", 0).clamp(0, 1023) as u16;
            s.outputs.push(OutputPath { name, first_channel: first, format });
        }
        "rename_output" => {
            let to = new_name.ok_or_else(|| bad(id, "`new_name` required"))?;
            let at = s.outputs.iter().position(|o| o.name.eq_ignore_ascii_case(&name)).ok_or_else(|| bad(id, format!("no output `{name}`")))?;
            // Two outputs with one name would be one path to every track naming it; a change of case alone is fine.
            if s.outputs.iter().enumerate().any(|(i, o)| i != at && o.name.eq_ignore_ascii_case(&to)) {
                return Err(bad(id, format!("an output named `{to}` exists")));
            }
            let o = s.outputs.get_mut(at).ok_or_else(|| bad(id, format!("no output `{name}`")))?;
            let old = std::mem::replace(&mut o.name, to.clone());
            // Tracks name their output as it was typed; the path is found without regard to case.
            for t in &mut s.tracks {
                if matches!(&t.mixer.output, Route::Hardware(h) if h.eq_ignore_ascii_case(&old)) {
                    t.mixer.output = Route::Hardware(to.clone());
                }
            }
        }
        "delete_output" => {
            let before = s.outputs.len();
            s.outputs.retain(|o| !o.name.eq_ignore_ascii_case(&name));
            if s.outputs.len() == before {
                return Err(bad(id, format!("no output `{name}`")));
            }
        }
        other => return Err(bad(id, format!("unknown action `{other}`"))),
    }
    let state = io_state(s);
    for (t, slot) in emptied {
        e.replace_send(t, slot);
    }
    Ok(state)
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
    let tc = str_param(p, "timecode").ok_or_else(|| bad(id, "`timecode` required (HH:MM:SS:FF)"))?;
    let tc = Timecode::parse(tc).map_err(|err| bad(id, err.to_string()))?;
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
    let id = "file.import_session_data";
    let path = str_param(p, "path").filter(|x| !x.trim().is_empty()).ok_or_else(|| bad(id, "`path` required"))?.to_string();
    let text_v = crate::io::read_session_text(&path)?;
    let mut other = Session::from_json(&text_v).map_err(|err| EngineError::Io(format!("{path}: {err}")))?;
    crate::no_input::upgrade_legacy_inputs(&mut other);
    let names: Option<Vec<String>> =
        p.get("tracks").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect());
    let picked: Vec<soundcraft_model::Track> = match &names {
        Some(ns) => {
            let mut v = Vec::new();
            for n in ns {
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
    // What a plugin plays (a Sampler's sample, an IR Reverb's impulse response) is session audio too.
    let samples: Vec<SourceId> = picked.iter().flat_map(crate::plugin_sources).collect();
    needed.extend(samples.iter().copied());
    needed.sort_by_key(|x| (!samples.contains(x), x.0));
    needed.dedup();
    let sr = e.session().sample_rate.hz();
    let mut reader = crate::io::SourceReader::new(e, sr);
    let s = e.session_mut();
    let mut map: std::collections::BTreeMap<u64, SourceId> = Default::default();
    let mut missing = Vec::new();
    for src in needed.iter().filter_map(|sid| other.source(*sid)) {
        let mut ns = src.clone();
        ns.id = SourceId(s.alloc());
        let read = reader.read(&mut ns, Path::new(&path), samples.contains(&src.id));
        if let Ok(abs) = crate::io::stored_path(&src.path, Path::new(&path)) {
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
        map.insert(src.id.0, ns.id);
        s.sources.push(ns);
    }
    let mut out = Vec::new();
    // Times count samples: a session at another rate has other numbers for the same places.
    let from = other.sample_rate.hz();
    // The donor's Auto Rename schemes come along under new keys, shared as they were.
    let mut names: std::collections::BTreeMap<u64, u64> = Default::default();
    let rate = s.sample_rate.as_f64() / other.sample_rate.as_f64().max(1.0);
    for mut tr in picked {
        let donor_id = std::mem::replace(&mut tr.id, TrackId(s.alloc()));
        s.edit.values.extend(midi_settings_of_copy(&other.edit, donor_id, tr.id, rate));
        tr.name = s.unique_track_name(&tr.name);
        tr.folder = None;
        tr.mixer.vca = None;
        tr.automation.iter_mut().for_each(|lane| crate::edit::curve_at_rate(&mut lane.points, |p| &mut p.at, from, sr));
        for pl in &mut tr.playlists {
            crate::edit::drop_collapsed_at_rate(&mut pl.clips, from, sr);
            for c in &mut pl.clips {
                c.id = s.new_clip_id();
                if let ClipContent::Audio { source, .. } = &mut c.content
                    && let Some(n) = map.get(&source.0)
                {
                    *source = *n;
                }
                crate::edit::clip_at_rate(c, from, s);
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
        // Busses are matched by name (created when missing).
        let remap = |s: &mut Session, r: &Route| -> Route {
            match r {
                Route::Bus(b) => other.bus(*b).map_or(Route::None, |ob| Route::Bus(s.add_bus(&ob.name, ob.format))),
                x => x.clone(),
            }
        };
        tr.mixer.input = remap(s, &tr.mixer.input);
        tr.mixer.output = remap(s, &tr.mixer.output);
        for slot in tr.mixer.sends.iter_mut().flatten() {
            slot.target = remap(s, &slot.target);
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
    import_groups(s, &other, links.iter().zip(&out).map(|((donor, ..), id)| (donor.0, *id)));
    s.edit.selected_tracks = out.clone();
    Ok(json!({"tracks": out, "sources": map.len(), "missing": missing}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn option_flags_toggle() {
        let mut e = Engine::default();
        assert_eq!(e.execute("options.midi_thru", &json!({})).unwrap()["value"], true);
        assert!(e.session().edit.flag("options.midi_thru"));
        e.execute("options.midi_thru", &json!({"value": false})).unwrap();
        assert!(!e.session().edit.flag("options.midi_thru"));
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

    #[test]
    fn io_recreates_the_main_output_under_a_main_name_after_the_last_is_deleted() {
        let mut e = crate::demo::demo_engine();
        for o in e.session().outputs.iter().map(|o| o.name.clone()).collect::<Vec<_>>() {
            e.execute("setup.io", &json!({"action": "delete_output", "name": o})).unwrap();
        }
        assert!(e.session().outputs.is_empty());
        e.execute("setup.io", &json!({"action": "create_output", "name": "Main"})).unwrap();
        assert_eq!(e.session().outputs[0].name, "Main");
        // Only that first path may: a later output still may not take a main-route name.
        for word in ["Out 1-2", "master", "None"] {
            let err = e.execute("setup.io", &json!({"action": "create_output", "name": word})).unwrap_err().to_string();
            assert!(err.contains("reserved"), "{word}: {err}");
        }
        // An empty list does not open the no-route words to the first path.
        e.execute("setup.io", &json!({"action": "delete_output", "name": "Main"})).unwrap();
        assert!(e.execute("setup.io", &json!({"action": "create_output", "name": "No Output"})).is_err());
        assert!(e.session().outputs.is_empty());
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
        e.execute("track.group", &json!({"name": "Rhythm", "tracks": "all"})).unwrap();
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
        e.execute("track.group", &json!({"name": "Mine", "tracks": "all"})).unwrap();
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
        e.execute("track.group", &json!({"name": "Mine", "tracks": "all"})).unwrap();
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
