//! Console Color on mixer strips: `mix.console_color` turns it on or off and sets its Dry/Wet amount for one track or many.
//!
//! It is an insert like any other, the `console_color` plugin in the last slot that is free, so it is saved, automated, copied
//! and bounced with the track, and the strip's knob is only a shorter way to it.

use super::{CommandSpec, always, bad, bool_or, tracks_required};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{Insert, Session, Track, TrackId};

pub const PLUGIN: &str = "console_color";
pub const AMOUNT: &str = "amount";
const CMD: &str = "mix.console_color";
const ALL: &str = "mix.console_color_all";
const NONE: &str = "no track has Console Color yet: turn it on in a Mix strip";
/// The amount a strip starts with when it is turned on by its switch.
const START: f32 = 50.0;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.console_color",
            "Console Color",
            [],
            None,
            "{track? | tracks?: [ids] (absent: the selected tracks), amount?: 0..100 (per cent of Dry/Wet), on?: bool (with neither, flips it), remove?: true takes it off the tracks} — the light saturation of an analogue console, as an insert in the last free slot of each track → {on, amount, tracks: [ids], skipped: [ids without a free slot or an audio path]}",
            always,
            console_color
        ),
        cmd!(
            "mix.console_color_all",
            "Activate Analog Saturation",
            ["Options"],
            None,
            "{value?: bool} (flips when omitted) — turns Console Color on or off on all the tracks that have it, to compare; amounts are kept → {value, tracks}",
            |e| if e.session().tracks.iter().any(|t| of(t).is_some()) { Ok(()) } else { Err(NONE.into()) },
            all_on_or_off
        ),
    ]
}

/// A track's Console Color.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConsoleColor {
    /// The insert slot it is in.
    pub slot: usize,
    pub on: bool,
    /// Per cent.
    pub amount: f32,
}

/// The Console Color of a track: the last, if it has several.
pub fn of(track: &Track) -> Option<ConsoleColor> {
    let (slot, ins) =
        track.mixer.inserts.iter().enumerate().rev().find_map(|(i, ins)| ins.as_ref().filter(|ins| ins.plugin == PLUGIN).map(|ins| (i, ins)))?;
    Some(ConsoleColor { slot, on: ins.active && !ins.bypass, amount: ins.params.get(AMOUNT).copied().unwrap_or(START) })
}

/// Whether any track plays through it.
pub fn any_on(s: &Session) -> bool {
    s.tracks.iter().any(|t| of(t).is_some_and(|c| c.on))
}

fn console_color(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_required(e, CMD, p)?;
    let amount = match p.get(AMOUNT) {
        None | Some(Value::Null) => None,
        Some(v) => {
            let v = v.as_f64().filter(|v| v.is_finite()).ok_or_else(|| bad(CMD, "`amount` must be a number from 0 to 100"))?;
            Some(v.clamp(0.0, 100.0) as f32)
        }
    };
    let state = |e: &Engine, t: TrackId| e.session().track(t).and_then(of);
    if bool_or(p, "remove", false) {
        return remove(e, &tracks);
    }
    // As the first track that has it: many are set alike.
    let was = tracks.iter().find_map(|t| state(e, *t));
    let on = match p.get("on").and_then(Value::as_bool) {
        Some(on) => Some(on),
        None if amount.is_none() => Some(!was.is_some_and(|c| c.on)),
        None => None,
    };
    let fits = |e: &Engine, t: TrackId| {
        let tr = e.session().track(t)?;
        of(tr).map(|c| c.slot).or_else(|| if tr.kind.is_audio_path() { tr.mixer.inserts.iter().rposition(Option::is_none) } else { None })
    };
    let (takes, skipped): (Vec<TrackId>, Vec<TrackId>) = tracks.iter().partition(|t| fits(e, **t).is_some());
    if takes.is_empty() {
        let audio = tracks.iter().any(|t| e.session().track(*t).is_some_and(|t| t.kind.is_audio_path()));
        return Err(bad(CMD, if audio { "all insert slots are in use" } else { "no inserts on this kind of track" }));
    }
    for t in &takes {
        let Some(slot) = fits(e, *t) else { continue };
        if state(e, *t).is_none() {
            // Turning off what isn't there changes nothing.
            if on == Some(false) {
                continue;
            }
            put(e, *t, slot, amount.unwrap_or(START));
            continue;
        }
        if let Some(amount) = amount {
            super::mix::insert_param(e, &json!({"track": t.0, "slot": slot, "param": AMOUNT, "value": amount}))?;
        }
        if let (Some(on), Some(ins)) = (on, insert_of(e, *t, slot)) {
            ins.bypass = !on;
            ins.active |= on;
        }
    }
    let now = takes.first().and_then(|t| state(e, *t));
    Ok(json!({"on": now.is_some_and(|c| c.on), "amount": now.map(|c| c.amount), "tracks": takes, "skipped": skipped}))
}

fn insert_of(e: &mut Engine, t: TrackId, slot: usize) -> Option<&mut Insert> {
    e.session_mut().track_mut(t)?.mixer.inserts.get_mut(slot)?.as_mut()
}

fn put(e: &mut Engine, t: TrackId, slot: usize, amount: f32) {
    let mut ins = Insert::new(PLUGIN);
    for param in soundcraft_dsp::plugin_info(PLUGIN).map_or(&[][..], |i| i.params) {
        ins.params.insert(param.id.to_string(), param.default);
    }
    ins.params.insert(AMOUNT.into(), amount);
    if let Some(place) = e.session_mut().track_mut(t).and_then(|tr| tr.mixer.inserts.get_mut(slot)) {
        *place = Some(ins);
    }
    // A new instance, even where another plugin was before.
    e.replace_plugin_state(t, slot);
    e.set_audition(t, slot, None);
    e.retake_insert(t, slot);
}

fn remove(e: &mut Engine, tracks: &[TrackId]) -> Result<Value> {
    let have: Vec<(TrackId, usize)> = tracks.iter().filter_map(|t| Some((*t, of(e.session().track(*t)?)?.slot))).collect();
    if have.is_empty() {
        return Err(bad(CMD, "no Console Color on these tracks"));
    }
    for (t, slot) in &have {
        super::mix::insert_remove(e, &json!({"track": t.0, "slot": slot}))?;
    }
    Ok(json!({"on": false, "amount": null, "tracks": have.iter().map(|h| h.0).collect::<Vec<_>>(), "skipped": []}))
}

fn all_on_or_off(e: &mut Engine, p: &Value) -> Result<Value> {
    let value = bool_or(p, "value", !any_on(e.session()));
    let have: Vec<(TrackId, usize)> = e.session().tracks.iter().filter_map(|t| Some((t.id, of(t)?.slot))).collect();
    if have.is_empty() {
        return Err(bad(ALL, NONE));
    }
    for (t, slot) in &have {
        if let Some(ins) = insert_of(e, *t, *slot) {
            ins.bypass = !value;
        }
    }
    Ok(json!({"value": value, "tracks": have.iter().map(|h| h.0).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> (Engine, Vec<TrackId>) {
        let mut e = Engine::default();
        let mut made = |kind: &str| TrackId(e.execute("track.new", &json!({"kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
        let tracks = ["audio", "aux", "midi"].map(&mut made).to_vec();
        (e, tracks)
    }

    fn state(e: &Engine, t: TrackId) -> Option<ConsoleColor> {
        of(e.session().track(t).unwrap())
    }

    #[test]
    fn a_knob_puts_it_in_the_last_free_slot_and_the_switch_keeps_the_amount() {
        let (mut e, t) = session();
        let last = e.session().track(t[0]).unwrap().mixer.inserts.len() - 1;
        e.execute("mix.insert", &json!({"track": t[0].0, "slot": last, "plugin": "gain"})).unwrap();
        // Off where there is none stays none.
        e.execute(CMD, &json!({"track": t[0].0, "on": false})).unwrap();
        assert_eq!(state(&e, t[0]), None);
        e.execute(CMD, &json!({"track": t[0].0, "amount": 30})).unwrap();
        assert_eq!(state(&e, t[0]), Some(ConsoleColor { slot: last - 1, on: true, amount: 30.0 }));
        e.execute(CMD, &json!({"track": t[0].0})).unwrap();
        assert_eq!(state(&e, t[0]), Some(ConsoleColor { slot: last - 1, on: false, amount: 30.0 }));
        // Turned while off, it stays off.
        e.execute(CMD, &json!({"track": t[0].0, "amount": 400})).unwrap();
        assert_eq!(state(&e, t[0]), Some(ConsoleColor { slot: last - 1, on: false, amount: 100.0 }));
        assert!(e.undo());
        assert_eq!(state(&e, t[0]).unwrap().amount, 30.0);
        e.execute(CMD, &json!({"track": t[0].0, "remove": true})).unwrap();
        assert_eq!(state(&e, t[0]), None);
        assert!(e.execute(CMD, &json!({"track": t[0].0, "remove": true})).is_err());
    }

    #[test]
    fn many_tracks_are_set_alike_and_one_switch_compares_them_all() {
        let (mut e, t) = session();
        assert!(e.execute(ALL, &json!({})).is_err(), "none has it yet");
        let ids: Vec<u64> = t.iter().map(|t| t.0).collect();
        let r = e.execute(CMD, &json!({"tracks": ids, "on": true})).unwrap();
        assert_eq!((r["amount"].as_f64(), r["skipped"].clone()), (Some(50.0), json!([ids[2]])), "MIDI has no sound to color");
        assert!(e.execute(CMD, &json!({"track": ids[2]})).is_err());
        assert_eq!(e.execute(ALL, &json!({})).unwrap()["value"], false);
        assert!(!any_on(e.session()));
        assert_eq!(e.execute(ALL, &json!({})).unwrap()["value"], true);
        assert!(t[..2].iter().all(|t| state(&e, *t).is_some_and(|c| c.on)));
        for wrong in [json!({"track": ids[0], "amount": "x"}), json!({"track": 99, "amount": 1})] {
            assert!(e.execute(CMD, &wrong).is_err(), "{wrong}");
        }
        let full = e.session_mut().track_mut(t[0]).unwrap();
        full.mixer.inserts.iter_mut().for_each(|i| *i = Some(Insert::new("gain")));
        assert!(e.execute(CMD, &json!({"track": ids[0]})).is_err(), "no slot is free");
    }
}
