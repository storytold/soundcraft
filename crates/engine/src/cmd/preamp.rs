//! The preamp of a mixer strip: `mix.preamp` puts Valvra ahead of a track's inserts, turns it on or off or takes it away, for
//! one track or many, and `mix.preamp_all` does it for all the tracks that have one, to compare.
//!
//! It is kept in a slot of its own beside the inserts (`PREAMP_SLOT`), so it is saved, automated, copied and bounced with the
//! track, and `mix.insert_param`, `mix.insert_params` and `mix.insert_bypass` take it as slot "preamp".

use super::{CommandSpec, always, bad, bool_or, tracks_required};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::valvra::{ID, INFO, PRESETS, REALISM, SEEDS};
use soundcraft_model::{Insert, PREAMP_SLOT, Session, Track, TrackId};

const CMD: &str = "mix.preamp";
const ALL: &str = "mix.preamp_all";
const NONE: &str = "no track has a preamp yet: turn it on in a Mix strip";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.preamp",
            "Preamp",
            [],
            None,
            "{track? | tracks?: [ids] (absent: the selected tracks), on?: bool (absent: flips it), copy_from?: track whose preamp settings they take, preset?: name of one of Valvra's own presets, remove?: true takes it off the tracks} — Valvra, tubes and transformers, ahead of the inserts of each track; its settings are those of slot \"preamp\" → {on, slot, tracks: [ids], skipped: [ids of tracks without a sound of their own]}",
            always,
            preamp
        ),
        cmd!(
            "mix.preamp_all",
            "Activate Preamps",
            ["Options"],
            None,
            "{value?: bool} (flips when omitted) — turns the preamp of all the tracks that have one on or off, to compare; settings are kept → {value, tracks}",
            |e| if e.session().tracks.iter().any(|t| of(t).is_some()) { Ok(()) } else { Err(NONE.into()) },
            all_on_or_off
        ),
    ]
}

/// A track's preamp.
pub fn of(track: &Track) -> Option<&Insert> {
    track.mixer.inserts.get(PREAMP_SLOT)?.as_ref()
}

/// Whether `track` plays through its preamp.
pub fn is_on(track: &Track) -> bool {
    of(track).is_some_and(|i| i.active && !i.bypass)
}

/// Whether any track plays through one.
pub fn any_on(s: &Session) -> bool {
    s.tracks.iter().any(is_on)
}

/// Whether a track of this kind has a sound to amplify.
pub fn takes_one(track: &Track) -> bool {
    track.kind.is_audio_path()
}

fn preamp(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, CMD, p)?;
    let takes = |e: &Engine, t: &TrackId| e.session().track(*t).is_some_and(takes_one);
    let (tracks, skipped): (Vec<TrackId>, Vec<TrackId>) = tracks.into_iter().partition(|t| takes(e, t));
    if tracks.is_empty() {
        return Err(bad(CMD, "no track with a sound of its own"));
    }
    if bool_or(p, "remove", false) {
        for t in &tracks {
            super::mix::insert_remove(e, &json!({"track": t.0, "slot": PREAMP_SLOT}))?;
        }
        return Ok(json!({"on": false, "slot": PREAMP_SLOT, "tracks": tracks, "skipped": skipped}));
    }
    let copied = match p.get("copy_from").and_then(Value::as_u64) {
        Some(from) => Some(e.session().track(TrackId(from)).and_then(of).cloned().ok_or_else(|| bad(CMD, "`copy_from` has no preamp"))?),
        None => None,
    };
    let preset = match p.get("preset").and_then(Value::as_str) {
        Some(name) => Some(PRESETS.iter().find(|p| p.name.eq_ignore_ascii_case(name)).ok_or_else(|| bad(CMD, format!("no preset `{name}`")))?),
        None => None,
    };
    let was = tracks.iter().any(|t| e.session().track(*t).is_some_and(is_on));
    let on = p.get("on").and_then(Value::as_bool).unwrap_or(if copied.is_some() || preset.is_some() { true } else { !was });
    for t in &tracks {
        if e.session().track(*t).and_then(of).is_none() {
            put(e, *t);
        }
        if let Some(from) = &copied {
            // Each track keeps its own unit: they differ a little, as real ones do.
            let kept = from.params.iter().filter(|(id, _)| *id != "seed").map(|(id, v)| (id.clone(), json!(v))).collect::<serde_json::Map<_, _>>();
            set(e, *t, &Value::Object(kept))?;
        }
        if let Some(p) = preset {
            let values = json!({"mode": p.mode, "drive": p.drive, "output": p.output, "mix": p.mix, "seed": p.seed, "cv_mode": p.cv_mode,
                "input": 0.0, "analyzed": 0.0, "profile": 0, "realism": REALISM.get(p.mode).copied().unwrap_or(0.35), "stages": 0,
                "input_iron": 0, "output_iron": 0,
                "tube1": 0, "tube2": 0, "tube3": 0, "tube4": 0, "topology1": 0, "topology2": 0, "topology3": 0, "topology4": 0,
                "drive1": 0.0, "drive2": 0.0, "drive3": 0.0, "drive4": 0.0, "bias1": 0.0, "bias2": 0.0, "bias3": 0.0, "bias4": 0.0});
            set(e, *t, &values)?;
        }
        if let Some(ins) = insert_of(e, *t) {
            ins.bypass = !on;
            ins.active |= on;
            if let Some(p) = preset {
                ins.preset = p.name.into();
            }
        }
    }
    Ok(json!({"on": on, "slot": PREAMP_SLOT, "tracks": tracks, "skipped": skipped}))
}

fn set(e: &mut Engine, t: TrackId, values: &Value) -> Result<()> {
    let params = json!({"track": t.0, "slot": PREAMP_SLOT, "params": values});
    super::mix::insert_params(e, &params).map(drop)
}

fn insert_of(e: &mut Engine, t: TrackId) -> Option<&mut Insert> {
    e.session_mut().track_mut(t)?.mixer.inserts.get_mut(PREAMP_SLOT)?.as_mut()
}

fn put(e: &mut Engine, t: TrackId) {
    let mut ins = Insert::new(ID);
    for param in INFO.params {
        ins.params.insert(param.id.to_string(), param.default);
    }
    // No two units are quite alike; a track's is always the same.
    let unit = (t.0.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 40) % u64::from(SEEDS);
    ins.params.insert("seed".into(), unit as f32);
    ins.params.insert("realism".into(), REALISM[0]);
    if let Some(tr) = e.session_mut().track_mut(t) {
        tr.mixer.inserts.resize(PREAMP_SLOT + 1, None);
        if let Some(place) = tr.mixer.inserts.get_mut(PREAMP_SLOT) {
            *place = Some(ins);
        }
    }
    e.replace_plugin_state(t, PREAMP_SLOT);
    e.retake_insert(t, PREAMP_SLOT);
}

fn all_on_or_off(e: &mut Engine, p: &Value) -> Result<Value> {
    let value = bool_or(p, "value", !any_on(e.session()));
    let have: Vec<TrackId> = e.session().tracks.iter().filter(|t| of(t).is_some()).map(|t| t.id).collect();
    if have.is_empty() {
        return Err(bad(ALL, NONE));
    }
    for t in &have {
        if let Some(ins) = insert_of(e, *t) {
            ins.bypass = !value;
        }
    }
    Ok(json!({"value": value, "tracks": have}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn session() -> (Engine, Vec<TrackId>) {
        let mut e = Engine::default();
        let mut made = |kind: &str| TrackId(e.execute("track.new", &json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
        let tracks = ["audio", "aux", "instrument", "midi"].map(&mut made).to_vec();
        (e, tracks)
    }

    fn state(e: &Engine, t: TrackId) -> Option<bool> {
        of(e.session().track(t).unwrap()).map(|i| !i.bypass)
    }

    #[test]
    fn the_switch_puts_it_ahead_of_the_inserts_and_keeps_its_settings() {
        let (mut e, t) = session();
        e.execute(CMD, &json!({"track": t[0].0})).unwrap();
        assert_eq!(state(&e, t[0]), Some(true));
        e.execute("mix.insert_param", &json!({"track": t[0].0, "slot": "preamp", "param": "drive", "value": 2.0})).unwrap();
        e.execute(CMD, &json!({"track": t[0].0})).unwrap();
        assert_eq!(state(&e, t[0]), Some(false));
        let tr = e.session().track(t[0]).unwrap();
        assert_eq!(of(tr).unwrap().params["drive"], 2.0);
        assert!(tr.mixer.inserts[..PREAMP_SLOT].iter().all(Option::is_none), "no insert is taken");
        // A new insert goes in a real one.
        let made = e.execute("mix.insert", &json!({"track": t[0].0, "plugin": "gain"})).unwrap();
        assert_eq!(made["slot"], 0);
        e.execute(CMD, &json!({"track": t[0].0, "remove": true})).unwrap();
        assert_eq!((state(&e, t[0]), e.session().track(t[0]).unwrap().mixer.inserts.len()), (None, PREAMP_SLOT));
        assert!(e.undo());
        assert_eq!(state(&e, t[0]), Some(false));
    }

    #[test]
    fn many_tracks_take_one_and_one_switch_compares_them() {
        let (mut e, t) = session();
        assert!(e.execute(ALL, &json!({})).is_err(), "none has it yet");
        let ids: Vec<u64> = t.iter().map(|t| t.0).collect();
        let r = e.execute(CMD, &json!({"tracks": ids, "on": true})).unwrap();
        assert_eq!(r["skipped"], json!([ids[3]]), "MIDI has no sound");
        let seeds: Vec<f32> = t[..3].iter().map(|t| of(e.session().track(*t).unwrap()).unwrap().params["seed"]).collect();
        assert!(seeds[0] != seeds[1] && seeds[1] != seeds[2]);
        assert_eq!(e.execute(ALL, &json!({})).unwrap()["value"], false);
        assert!(!any_on(e.session()));
        assert!(e.execute(CMD, &json!({"track": ids[3]})).is_err());
        e.execute("mix.insert_param", &json!({"track": ids[0], "slot": "preamp", "param": "mode", "value": 2})).unwrap();
        e.execute(CMD, &json!({"tracks": [ids[1]], "copy_from": ids[0]})).unwrap();
        let copy = of(e.session().track(t[1]).unwrap()).unwrap();
        assert_eq!((copy.params["mode"], copy.params["seed"], copy.bypass), (2.0, seeds[1], false));
        e.execute(CMD, &json!({"track": ids[0], "preset": "punchy kick"})).unwrap();
        assert_eq!(of(e.session().track(t[0]).unwrap()).unwrap().params["drive"], 1.4);
        assert!(e.execute(CMD, &json!({"track": ids[0], "preset": "x"})).is_err());
    }

    #[test]
    fn a_saved_session_has_it_when_it_is_opened() {
        let (mut e, t) = session();
        e.execute(CMD, &json!({"track": t[0].0})).unwrap();
        let dir = std::env::temp_dir().join(format!("orion-preamp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.scraft");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut e = Engine::default();
        e.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!(state(&e, t[0]), Some(true));
        assert_eq!(state(&e, t[1]), None);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
