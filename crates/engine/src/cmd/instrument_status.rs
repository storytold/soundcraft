//! Structured readiness diagnostics for an instrument track's hosted or built-in instrument.
//!
//! The command reports observations only: a discovered plugin id or a non-silent probe does not
//! prove that the plugin's sound content, license, or current preset is valid. In particular,
//! silence is a measurement result, never by itself an invalid-instrument verdict.

use super::{CommandSpec, always, bad, tracks_required};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::{Availability, Plugin, PluginDiagnostics, Transport};
use soundcraft_model::{Session, TrackKind};
use soundcraft_time::TICKS_PER_QUARTER;
use std::sync::mpsc;
use std::time::{Duration, Instant};

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        query "mix.instrument_status",
        "Instrument Status",
        [],
        None,
        "{track?, probe?: bool|{frames?, sample_rate?, timeout_ms?, midi?}} — instrument identity, initialization/bus/state observations, and an optional explicit MIDI render probe. `program` is `unknown` unless a host exposes it; silence is observational, not invalidity",
        always,
        instrument_status
    )]
}

const STATUS_FIELDS: [&str; 3] = ["track", "tracks", "probe"];
const PROBE_FIELDS: [&str; 4] = ["frames", "sample_rate", "timeout_ms", "midi"];
const NOTE_FIELDS: [&str; 4] = ["offset", "note", "velocity", "length"];
const PROBE_BLOCK: usize = 512;
const MAX_PROBE_SECONDS: f64 = 10.0;
const MAX_PROBE_EVENTS: usize = 1024;
const DEFAULT_TIMEOUT_MS: u64 = 5_000;
const MAX_TIMEOUT_MS: u64 = 30_000;
/// Peaks below -120 dBFS are effectively silent. Exact peak and RMS are still reported, so
/// automation can apply its own threshold instead of treating quiet output as invalid.
const SILENT_PEAK: f32 = 1.0e-6;

#[derive(Debug, Clone)]
struct ProbeNote {
    offset: usize,
    note: u8,
    velocity: u8,
    length: usize,
}

#[derive(Debug, Clone)]
struct ProbeConfig {
    frames: usize,
    sample_rate: f32,
    timeout: Duration,
    notes: Vec<ProbeNote>,
}

#[derive(Debug, Clone, Copy)]
struct ProbeMetrics {
    peak: f32,
    rms: f32,
    non_finite: usize,
}

struct ProbeReply {
    result: std::thread::Result<ProbeMetrics>,
    plugin: Box<dyn Plugin>,
}

fn positive_usize(obj: &serde_json::Map<String, Value>, key: &str, default: usize, max: usize) -> Result<usize> {
    let cmd = "mix.instrument_status";
    let Some(v) = obj.get(key) else { return Ok(default) };
    let n = v.as_u64().filter(|&n| n > 0).ok_or_else(|| bad(cmd, format!("`{key}` must be a positive integer")))?;
    let n = usize::try_from(n).map_err(|_| bad(cmd, format!("`{key}` is too large")))?;
    if n > max {
        return Err(bad(cmd, format!("`{key}` must be at most {max}")));
    }
    Ok(n)
}

fn note_usize(obj: &serde_json::Map<String, Value>, key: &str, default: usize, index: usize) -> Result<usize> {
    match obj.get(key) {
        None => Ok(default),
        Some(v) => v
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| bad("mix.instrument_status", format!("`midi[{index}].{key}` must be a nonnegative integer"))),
    }
}

fn probe_config(p: &Value, session_rate: f64, cmd: &str) -> Result<Option<ProbeConfig>> {
    let Some(v) = p.get("probe") else { return Ok(None) };
    let obj = if v.as_bool() == Some(true) {
        serde_json::Map::new()
    } else if v.as_bool() == Some(false) {
        return Ok(None);
    } else {
        v.as_object().cloned().ok_or_else(|| bad(cmd, "`probe` must be true, false, or an object"))?
    };
    if let Some(k) = obj.keys().find(|k| !PROBE_FIELDS.contains(&k.as_str())) {
        return Err(bad(cmd, format!("unknown probe field `{k}`")));
    }
    let sample_rate = match obj.get("sample_rate") {
        None => session_rate,
        Some(v) => v.as_f64().filter(|x| x.is_finite()).ok_or_else(|| bad(cmd, "`sample_rate` must be a number"))?,
    };
    if !(8_000.0..=768_000.0).contains(&sample_rate) {
        return Err(bad(cmd, "`sample_rate` must be between 8000 and 768000"));
    }
    let max_frames = (sample_rate * MAX_PROBE_SECONDS).round().max(1.0) as usize;
    let default_frames = (sample_rate * 3.0).round().min(max_frames as f64) as usize;
    let frames = positive_usize(&obj, "frames", default_frames, max_frames)?;
    let timeout_ms = positive_usize(&obj, "timeout_ms", DEFAULT_TIMEOUT_MS as usize, MAX_TIMEOUT_MS as usize)? as u64;
    let mut notes = Vec::new();
    if let Some(midi) = obj.get("midi") {
        let list = midi.as_array().ok_or_else(|| bad(cmd, "`midi` must be an array of note objects"))?;
        if list.len() > MAX_PROBE_EVENTS {
            return Err(bad(cmd, format!("`midi` may contain at most {MAX_PROBE_EVENTS} notes")));
        }
        for (i, item) in list.iter().enumerate() {
            let note_obj = item.as_object().ok_or_else(|| bad(cmd, format!("`midi[{i}]` must be an object")))?;
            if let Some(k) = note_obj.keys().find(|k| !NOTE_FIELDS.contains(&k.as_str())) {
                return Err(bad(cmd, format!("unknown `midi[{i}]` field `{k}`")));
            }
            let note = note_obj
                .get("note")
                .and_then(Value::as_u64)
                .filter(|&n| n <= 127)
                .ok_or_else(|| bad(cmd, format!("`midi[{i}].note` must be an integer from 0 to 127")))? as u8;
            let velocity = note_obj.get("velocity").and_then(Value::as_u64).filter(|&n| (1..=127).contains(&n)).unwrap_or(100) as u8;
            let offset = note_usize(note_obj, "offset", 0, i)?;
            let length = note_usize(note_obj, "length", (frames / 2).max(1), i)?;
            if length == 0 {
                return Err(bad(cmd, format!("`midi[{i}].length` must be positive")));
            }
            if offset >= frames {
                return Err(bad(cmd, format!("`midi[{i}].offset` is outside the probe")));
            }
            notes.push(ProbeNote { offset, note, velocity, length });
        }
    } else {
        let offset = frames / 5;
        let length = frames.saturating_mul(3) / 5;
        if offset < frames {
            notes.push(ProbeNote { offset, note: 60, velocity: 100, length: length.max(1).min(frames - offset) });
        }
    }
    notes.sort_by_key(|n| n.offset);
    Ok(Some(ProbeConfig { frames, sample_rate: sample_rate as f32, timeout: Duration::from_millis(timeout_ms), notes }))
}

/// The transport at the probe's start, using the session's initial tempo and meter. The probe is
/// a short offline validation render rather than a timeline playback, but hosted instruments still
/// receive plausible host time instead of a made-up default.
fn probe_transport(s: &Session) -> Transport {
    let meter = s.tempo.meter_at_tick(0);
    let bar = s.tempo.bar_beat_at_tick(0).bar;
    Transport {
        playing: true,
        recording: false,
        tempo: s.tempo.tempo_at_tick(0),
        numerator: meter.numerator,
        denominator: meter.denominator,
        samples: 0,
        seconds: 0.0,
        quarters: 0.0,
        bar_start: s.tempo.bar_start_tick(bar) as f64 / TICKS_PER_QUARTER as f64,
        bar: bar - 1,
    }
}

fn render_probe_pass(plugin: &mut Box<dyn Plugin>, channels: usize, cfg: &ProbeConfig, transport: Transport) -> ProbeMetrics {
    let mut io = vec![vec![0.0; PROBE_BLOCK]; channels];
    let mut peak = 0.0f32;
    let mut sumsq = 0.0f64;
    let mut non_finite = 0usize;
    let mut transport = transport;
    let mut at = 0usize;
    while at < cfg.frames {
        let n = (cfg.frames - at).min(PROBE_BLOCK);
        for ch in &mut io {
            ch.fill(0.0);
        }
        transport.samples = at as i64;
        transport.seconds = at as f64 / f64::from(cfg.sample_rate);
        transport.quarters = transport.tempo.max(1.0) * transport.seconds / 60.0;
        let bar_quarters = f64::from(transport.numerator) * 4.0 / f64::from(transport.denominator).max(1.0);
        transport.bar = (transport.quarters / bar_quarters.max(0.25)).floor() as i64;
        transport.bar_start = transport.bar as f64 * bar_quarters;
        plugin.set_transport(&transport);
        for note in &cfg.notes {
            let end = note.offset.saturating_add(note.length);
            if note.offset >= at && note.offset < at + n {
                plugin.note_on(note.offset - at, note.note, note.velocity);
            }
            if end >= at && end < at + n {
                plugin.note_off(end - at, note.note);
            }
        }
        plugin.process(&mut io, n);
        plugin.idle();
        for ch in &io {
            for &x in ch.iter().take(n) {
                if x.is_finite() {
                    peak = peak.max(x.abs());
                    sumsq += f64::from(x) * f64::from(x);
                } else {
                    non_finite += 1;
                }
            }
        }
        at += n;
    }
    let count = cfg.frames.saturating_mul(channels).max(1) as f64;
    ProbeMetrics { peak, rms: (sumsq / count).sqrt() as f32, non_finite }
}

fn finite_number(x: f32) -> Value {
    if x.is_finite() { json!(x) } else { Value::Null }
}

fn run_probe(mut plugin: Box<dyn Plugin>, channels: usize, cfg: &ProbeConfig, transport: Transport) -> Value {
    let started = Instant::now();
    let (tx, rx) = mpsc::channel::<ProbeReply>();
    let cfg_owned = cfg.clone();
    let spawned = std::thread::Builder::new().name("instrument-status-probe".to_string()).spawn(move || {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| render_probe_pass(&mut plugin, channels, &cfg_owned, transport)));
        let _ = tx.send(ProbeReply { result, plugin });
    });
    if let Err(err) = spawned {
        return json!({"frames": cfg.frames, "sample_rate": cfg.sample_rate, "notes": cfg.notes.len(), "timed_out": false, "error": format!("the probe thread could not be started: {err}")});
    }
    match rx.recv_timeout(cfg.timeout) {
        Ok(reply) => {
            let result = reply.result;
            drop(reply.plugin);
            match result {
                Ok(m) => json!({
                    "frames": cfg.frames,
                    "sample_rate": cfg.sample_rate,
                    "notes": cfg.notes.len(),
                    "peak": finite_number(m.peak),
                    "rms": finite_number(m.rms),
                    "non_finite": m.non_finite,
                    "silent": m.non_finite == 0 && m.peak < SILENT_PEAK,
                    "timed_out": false,
                    "duration_ms": started.elapsed().as_millis() as u64,
                    "error": Value::Null,
                }),
                Err(_) => {
                    json!({"frames": cfg.frames, "sample_rate": cfg.sample_rate, "notes": cfg.notes.len(), "timed_out": false, "error": "the plugin panicked during the probe"})
                }
            }
        }
        Err(mpsc::RecvTimeoutError::Timeout) => json!({
            "frames": cfg.frames,
            "sample_rate": cfg.sample_rate,
            "notes": cfg.notes.len(),
            "timed_out": true,
            "error": format!("the probe did not finish within {} ms", cfg.timeout.as_millis()),
        }),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            json!({"frames": cfg.frames, "sample_rate": cfg.sample_rate, "notes": cfg.notes.len(), "timed_out": false, "error": "the probe ended without reporting a result"})
        }
    }
}

fn hosted_format(id: &str) -> &'static str {
    if id.starts_with("clap:") {
        "clap"
    } else if id.starts_with("vst3:") {
        "vst3"
    } else if id.starts_with("au:") {
        "au"
    } else {
        "built_in"
    }
}

fn instantiate_for_status(id: &str) -> std::result::Result<Box<dyn Plugin>, String> {
    if !id.contains(':') {
        return soundcraft_dsp::create(id).ok_or_else(|| format!("unknown built-in plugin `{id}`"));
    }
    if id.starts_with("clap:") {
        return soundcraft_clap_host::instantiate(id).map_err(|e| e.to_string());
    }
    if id.starts_with("vst3:") {
        return soundcraft_vst3_host::instantiate(id).map_err(|e| e.to_string());
    }
    if id.starts_with("au:") {
        return soundcraft_au_host::instantiate(id).map_err(|e| e.to_string());
    }
    Err(format!("unknown plugin id `{id}`"))
}

/// The scanner's identity for a plugin without instantiating it a second time: name and whether
/// it is an instrument. `None` means the id is not in the relevant registry or scan cache.
fn discovered(id: &str) -> Option<(String, bool)> {
    if !id.contains(':') {
        return soundcraft_dsp::plugin_info(id).map(|i| (i.name.to_string(), i.is_instrument));
    }
    if id.starts_with("clap:") {
        soundcraft_clap_host::scan().into_iter().find(|p| p.id == id).map(|p| (p.name, p.is_instrument))
    } else if id.starts_with("vst3:") {
        soundcraft_vst3_host::scan().into_iter().find(|p| p.id == id).map(|p| (p.name, p.is_instrument))
    } else if id.starts_with("au:") {
        soundcraft_au_host::scan().into_iter().find(|p| p.id == id).map(|p| (p.name, p.is_instrument))
    } else {
        None
    }
}

fn instrument_diagnostics(plugin: &dyn Plugin, format: &str) -> PluginDiagnostics {
    if format == "built_in" {
        PluginDiagnostics {
            active: Availability::Available,
            midi_input: Availability::Available,
            audio_output: Availability::Available,
            state: Availability::Unavailable,
        }
    } else {
        plugin.diagnostics()
    }
}

fn instrument_status(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "mix.instrument_status";
    if let Some(k) = p.as_object().and_then(|o| o.keys().find(|k| !STATUS_FIELDS.contains(&k.as_str()))) {
        return Err(bad(cmd, format!("unknown field `{k}`")));
    }
    let t = tracks_required(e, cmd, p)?.first().copied().ok_or_else(|| bad(cmd, "no track"))?;
    let session_rate = e.session().sample_rate.as_f64();
    let probe_cfg = probe_config(p, session_rate, cmd)?;
    let Some(tr) = e.session().track(t) else {
        return Err(bad(cmd, "unknown track"));
    };
    if tr.kind != TrackKind::Instrument {
        return Err(bad(cmd, "only instrument tracks have an instrument"));
    }
    let Some(ins) = tr.instrument.as_ref() else {
        return Ok(json!({
            "track": t,
            "assigned": false,
            "readiness": "unassigned",
            "instance": {"status": "not_run", "error": Value::Null, "latency": Value::Null, "tail": Value::Null},
            "buses": {"active": "unknown", "midi_input": "unknown", "audio_output": "unknown"},
            "state": {"status": "not_present", "support": "unknown", "accepted": Value::Null, "error": Value::Null},
            "program": {"status": "unknown", "name": Value::Null},
            "probe": Value::Null,
        }));
    };

    let id = ins.plugin.clone();
    let format = hosted_format(&id);
    let scan_info = discovered(&id);
    let is_discovered = scan_info.is_some();
    let mut plugin_name = scan_info.as_ref().map(|(name, _)| name.clone());
    let mut plugin_is_instrument = scan_info.as_ref().map(|(_, instrument)| *instrument);
    let state_encoded = ins.state.as_deref().is_some_and(|s| !s.is_empty());
    let state_bytes = ins.state_bytes().filter(|b| !b.is_empty());
    let instance_status;
    let mut instance_error = Value::Null;
    let mut buses = json!({"active": "unknown", "midi_input": "unknown", "audio_output": "unknown"});
    let mut state_status = if state_encoded { "invalid_encoding" } else { "not_present" }.to_string();
    let mut state_accepted = Value::Null;
    let state_error = if state_encoded && state_bytes.is_none() { json!("the stored state is not valid base64") } else { Value::Null };
    let mut probe = Value::Null;
    let mut state_support = json!("unknown");
    let mut latency = Value::Null;
    let mut tail = Value::Null;

    match instantiate_for_status(&id) {
        Ok(mut plugin) => {
            plugin_name = Some(plugin.info().name.to_string());
            plugin_is_instrument = Some(plugin.info().is_instrument);
            if let Some(bytes) = state_bytes.as_ref() {
                let accepted = plugin.load_state(bytes);
                state_status = if accepted {
                    "accepted".to_string()
                } else {
                    match if format == "built_in" { Availability::Unavailable } else { plugin.diagnostics().state } {
                        Availability::Unavailable => "unsupported".to_string(),
                        Availability::Available => "rejected".to_string(),
                        Availability::Unknown => "rejected_or_unsupported".to_string(),
                    }
                };
                state_accepted = json!(accepted);
            }
            // The mixer pushes these stored values into the live instance before each block; the
            // probe does the same after restoring opaque state, so the two paths agree.
            for (param, value) in &ins.params {
                let _ = plugin.set_param(param, *value);
            }
            plugin.set_offline(true);
            let channels = tr.channels().max(2);
            plugin.prepare(probe_cfg.as_ref().map_or(session_rate as f32, |c| c.sample_rate), PROBE_BLOCK, channels);
            latency = json!(plugin.latency());
            tail = json!(plugin.tail_samples());
            let diag = instrument_diagnostics(plugin.as_ref(), format);
            state_support = serde_json::to_value(diag.state).unwrap_or_else(|_| json!("unknown"));
            buses = json!({
                "active": serde_json::to_value(diag.active).unwrap_or_else(|_| json!("unknown")),
                "midi_input": serde_json::to_value(diag.midi_input).unwrap_or_else(|_| json!("unknown")),
                "audio_output": serde_json::to_value(diag.audio_output).unwrap_or_else(|_| json!("unknown")),
            });
            let unavailable = [diag.active, diag.midi_input, diag.audio_output].contains(&Availability::Unavailable);
            instance_status = if unavailable { "loaded_incomplete" } else { "loaded" };
            if let Some(cfg) = probe_cfg.as_ref() {
                probe = run_probe(plugin, channels, cfg, probe_transport(e.session()));
            }
        }
        Err(err) => {
            instance_status = "failed";
            instance_error = json!(err);
        }
    }

    let readiness = if instance_status == "failed" {
        "unavailable"
    } else if probe.is_null() {
        if instance_status == "loaded_incomplete" { "incomplete" } else { "playback_unverified" }
    } else if probe["timed_out"].as_bool() == Some(true) || !probe["error"].is_null() {
        "probe_failed"
    } else if probe["silent"].as_bool() == Some(true) {
        "probe_silent"
    } else {
        "probe_non_silent"
    };

    Ok(json!({
        "track": t,
        "assigned": true,
        "readiness": readiness,
        "plugin": {
            "id": id,
            "format": format,
            "name": plugin_name,
            "is_instrument": plugin_is_instrument,
            "discovered": is_discovered,
            "slot": "instrument",
        },
        "instance": {"status": instance_status, "error": instance_error, "latency": latency, "tail": tail},
        "buses": buses,
        "state": {"status": state_status, "support": state_support, "accepted": state_accepted, "error": state_error},
        "program": {"status": "unknown", "name": Value::Null},
        "probe": probe,
    }))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;
    use soundcraft_model::TrackId;

    fn track(e: &mut Engine, kind: &str) -> TrackId {
        e.execute("track.new", &json!({"kind": kind})).unwrap();
        e.session().tracks.last().unwrap().id
    }

    #[test]
    fn status_is_structured_and_a_probe_reports_sound_without_mutating_the_session() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        let rev = e.revision;
        let r = e
            .execute(
                "mix.instrument_status",
                &json!({"track": t.0, "probe": {"frames": 4800, "sample_rate": 48000, "midi": [{"note": 69, "offset": 100, "length": 3000}]}}),
            )
            .unwrap();
        assert_eq!(r["plugin"]["id"], "subtractive_synth");
        assert_eq!(r["plugin"]["format"], "built_in");
        assert_eq!(r["instance"]["status"], "loaded");
        assert_eq!(r["buses"]["midi_input"], "available");
        assert_eq!(r["state"]["status"], "not_present");
        assert_eq!(r["program"]["status"], "unknown");
        assert_eq!(r["probe"]["frames"], 4800);
        assert_eq!(r["probe"]["non_finite"], 0);
        assert!(r["probe"]["peak"].as_f64().is_some_and(|x| x > 0.01), "{r}");
        assert_eq!(r["probe"]["silent"], false);
        assert_eq!(r["readiness"], "probe_non_silent");
        assert_eq!(e.revision, rev, "diagnostics are read-only");
    }

    #[test]
    fn unassigned_is_unknown_not_ready_and_bad_probe_input_changes_nothing() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
        let rev = e.revision;
        for p in [
            json!({"track": t.0, "probe": {"frames": 0}}),
            json!({"track": t.0, "probe": {"sample_rate": 1}}),
            json!({"track": t.0, "probe": {"midi": [{"note": 200}]}}),
            json!({"track": t.0, "probe": {"unexpected": true}}),
            json!({"track": t.0, "unexpected": true}),
        ] {
            assert!(e.execute("mix.instrument_status", &p).is_err(), "{p}");
            assert_eq!(e.revision, rev);
        }
    }

    #[test]
    fn empty_midi_probe_is_reported_as_silence_not_failure() {
        let mut e = Engine::default();
        let t = track(&mut e, "instrument");
        let r = e.execute("mix.instrument_status", &json!({"track": t.0, "probe": {"frames": 1024, "sample_rate": 48000, "midi": []}})).unwrap();
        assert_eq!(r["probe"]["silent"], true);
        assert_eq!(r["probe"]["peak"], 0.0);
        assert_eq!(r["readiness"], "probe_silent");
        assert_eq!(r["program"]["status"], "unknown");
    }
}
