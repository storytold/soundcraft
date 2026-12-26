//! The built-in RELAY insert, which plays a track through outboard hardware ([`soundcraft_dsp::plugins::relay`]). Its
//! channels, levels and round trip are parameters (`mix.insert_params`); here is the rest: what the unit is, notes on how
//! its knobs stand and a photo of them (`mix.relay_describe`), and the round trip once the app has measured it
//! (`mix.relay_measured`).
use super::{CommandSpec, bad, bool_or, has_selection, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::relay::{ID, MAX_ROUND_TRIP};
use soundcraft_model::{INSERT_SLOTS, Insert, TrackId};

const DESCRIBE: &str = "mix.relay_describe";
const MEASURED: &str = "mix.relay_measured";

/// The parameter that says with which devices and buffers the round trip was measured. RELAY itself has no such one.
pub const SETUP: &str = "relay.setup";

/// The longest notes kept, in characters.
const MAX_NOTES: usize = 10_000;

/// What a RELAY insert says about its unit.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Unit {
    pub device: String,
    pub notes: String,
    /// The file of the photo; empty for none.
    pub photo: String,
}

/// What `ins` says about its unit. Nothing for what can't be read.
pub fn unit(ins: &Insert) -> Unit {
    let state = if ins.plugin == ID { ins.state_bytes() } else { None };
    state.and_then(|state| serde_json::from_slice(&state).ok()).unwrap_or_default()
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.relay_describe",
            "Describe Outboard Unit",
            [],
            None,
            "{track?, slot, device?, notes?, photo?}: the name of the unit the RELAY insert in that slot plays through, notes on its settings and the path of a photo of them; what is left out stays → {track, slot, device, notes, photo}",
            has_selection,
            describe
        ),
        cmd!(
            "mix.relay_measured",
            "Set Measured Round Trip",
            [],
            None,
            "{track?, slot, latency, inverted?, setup?}: the RELAY insert in that slot waits `latency` samples for its unit; `inverted` turns the return's phase over; `setup` is a number for the devices and buffers it was measured with",
            has_selection,
            measured
        ),
    ]
}

fn relay_slot(e: &Engine, cmd: &str, p: &Value) -> Result<(TrackId, usize)> {
    let (t, slot) = super::mix::track_slot(e, p, cmd, INSERT_SLOTS)?;
    match e.session().track(t).and_then(|tr| tr.mixer.inserts.get(slot)).and_then(Option::as_ref) {
        Some(ins) if ins.plugin == ID => Ok((t, slot)),
        _ => Err(bad(cmd, "no RELAY in this slot")),
    }
}

fn relay_mut<'a>(e: &'a mut Engine, cmd: &str, (t, slot): (TrackId, usize)) -> Result<&'a mut Insert> {
    e.session_mut().track_mut(t).and_then(|tr| tr.mixer.inserts.get_mut(slot)).and_then(Option::as_mut).ok_or_else(|| bad(cmd, "empty slot"))
}

fn describe(e: &mut Engine, p: &Value) -> Result<Value> {
    let at = relay_slot(e, DESCRIBE, p)?;
    let was = e.session().track(at.0).and_then(|t| t.mixer.inserts.get(at.1)?.as_ref()).map(unit).unwrap_or_default();
    let text = |key: &str, was: &String| str_param(p, key).map_or_else(|| was.clone(), |x| x.chars().take(MAX_NOTES).collect());
    let now = Unit { device: text("device", &was.device), notes: text("notes", &was.notes), photo: text("photo", &was.photo) };
    if now != was {
        let state = if now == Unit::default() { Vec::new() } else { serde_json::to_vec(&now).map_err(|err| bad(DESCRIBE, err.to_string()))? };
        relay_mut(e, DESCRIBE, at)?.set_state_bytes(&state);
    }
    Ok(json!({"track": at.0, "slot": at.1, "device": now.device, "notes": now.notes, "photo": now.photo}))
}

fn measured(e: &mut Engine, p: &Value) -> Result<Value> {
    let at = relay_slot(e, MEASURED, p)?;
    let latency = p.get("latency").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok()).filter(|n| *n <= MAX_ROUND_TRIP);
    let latency = latency.ok_or_else(|| bad(MEASURED, format!("`latency` must be a number of samples up to {MAX_ROUND_TRIP}")))?;
    let setup = p.get("setup").and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, 16_777_215.0) as f32;
    let turn = bool_or(p, "inverted", false);
    let ins = relay_mut(e, MEASURED, at)?;
    ins.params.insert("latency".into(), latency as f32);
    ins.params.insert(SETUP.into(), setup);
    if turn {
        ins.params.insert("invert".into(), 1.0);
    }
    Ok(json!({"track": at.0, "slot": at.1, "latency": latency}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn session() -> Engine {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "audio", "format": "stereo", "name": "Vox"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Vox", "slot": 0, "plugin": "relay"})).unwrap();
        e
    }

    fn relay(e: &Engine) -> &Insert {
        e.session().tracks[0].mixer.inserts[0].as_ref().unwrap()
    }

    #[test]
    fn the_unit_and_the_round_trip_are_kept_undone_and_saved() {
        let mut e = session();
        e.execute("mix.relay_describe", &json!({"track": "Vox", "slot": 0, "device": "1176", "notes": "Entrée 5, « ratio » 4"})).unwrap();
        e.execute("mix.relay_describe", &json!({"track": "Vox", "slot": 0, "photo": "/photos/1176.jpg"})).unwrap();
        let want = Unit { device: "1176".into(), notes: "Entrée 5, « ratio » 4".into(), photo: "/photos/1176.jpg".into() };
        assert_eq!(unit(relay(&e)), want);
        e.execute("mix.relay_measured", &json!({"track": "Vox", "slot": 0, "latency": 611, "inverted": true, "setup": 77})).unwrap();
        let p = &relay(&e).params;
        assert_eq!((p["latency"], p["invert"], p[SETUP]), (611.0, 1.0, 77.0));
        let path = std::env::temp_dir().join(format!("sc-relay-{}.scraft", std::process::id()));
        crate::io::save_session(&mut e, &path.to_string_lossy()).unwrap();
        let mut back = Engine::default();
        back.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!((unit(relay(&back)), relay(&back).params["latency"]), (want, 611.0));
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(!relay(&e).params.contains_key(SETUP) && relay(&e).params.get("latency").is_none_or(|v| *v == 0.0));
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn only_a_relay_takes_them() {
        let mut e = session();
        e.execute("mix.insert", &json!({"track": "Vox", "slot": 1, "plugin": "trim"})).unwrap();
        for slot in [1, 2] {
            assert!(e.execute("mix.relay_describe", &json!({"track": "Vox", "slot": slot, "device": "x"})).is_err());
        }
        assert!(e.execute("mix.relay_measured", &json!({"track": "Vox", "slot": 0, "latency": 1_000_000})).is_err());
    }

    /// The unit can't play faster than real time, and a render without it would not be what was heard.
    #[test]
    fn renders_that_would_leave_the_unit_out_are_refused() {
        let mut e = session();
        let path = std::env::temp_dir().join(format!("sc-relay-bounce-{}.wav", std::process::id()));
        let bounce = json!({"path": path.to_string_lossy(), "start": 0, "end": 4800, "replace": true});
        e.execute("file.bounce_mix", &bounce).unwrap();
        e.execute("mix.insert_params", &json!({"track": "Vox", "slot": 0, "params": {"send_to": 3.0, "return_from": 3.0}})).unwrap();
        let refused = e.execute("file.bounce_mix", &bounce).unwrap_err().to_string();
        assert!(refused.contains("real time"), "{refused}");
        e.execute("mix.insert_bypass", &json!({"track": "Vox", "slot": 0, "bypass": true})).unwrap();
        e.execute("file.bounce_mix", &bounce).unwrap();
        let _ = std::fs::remove_file(path);
    }
}
