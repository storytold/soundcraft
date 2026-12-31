//! The mixes in musicians' headphones: each is an aux track that reads a bus of its own, which every track feeds with a
//! pre-fader send, and that plays on a pair of the interface's outputs.

use super::headphone_mix::{give_sends, send_to};
use super::{Engine, Result, Value, bad, json, str_param};
use crate::cmd::tracks_param;
use orion_model::{AutomationMode, BusId, ChannelFormat, Headphones, OutputPath, Route, Session, Track, TrackId, TrackKind};

/// The lowest and highest level a musician can set.
const LEVELS: std::ops::RangeInclusive<f32> = -144.0..=12.0;

/// The headphone mix that `t` is, by the bus it reads.
pub fn bus(t: &Track) -> Option<BusId> {
    match t.mixer.input {
        Route::Bus(bus) if t.mixer.headphones.is_some() => Some(bus),
        _ => None,
    }
}

pub(super) fn by_name<'a>(s: &'a Session, name: &str) -> Option<&'a Track> {
    s.tracks.iter().find(|t| bus(t).is_some() && t.name.eq_ignore_ascii_case(name.trim()))
}

/// The slot of `t`'s send to the headphone mix `mix`.
pub fn send_slot(t: &Track, mix: &Track) -> Option<usize> {
    send_to(t, &Route::Bus(bus(mix)?))
}

fn mix_param(e: &Engine, p: &Value, cmd: &str) -> Result<(TrackId, BusId)> {
    let id = p.get("track").and_then(Value::as_u64).map(TrackId).ok_or_else(|| bad(cmd, "`track` required: the headphone mix"))?;
    let bus = e.session().track(id).and_then(bus).ok_or_else(|| bad(cmd, "that track is no headphone mix"))?;
    Ok((id, bus))
}

/// The output path on the pair that starts at `first`: the one there is, or a new one.
fn path_at(s: &mut Session, first: u16) -> String {
    let there = |o: &&OutputPath| o.first_channel == first && o.format == ChannelFormat::Stereo;
    if let Some(path) = s.outputs.iter().skip(1).find(there) {
        return path.name.clone();
    }
    let base = format!("Out {}-{}", first + 1, first + 2);
    let taken = |s: &Session, name: &str| s.outputs.iter().any(|o| o.name.eq_ignore_ascii_case(name)) || s.bus_by_name(name).is_some();
    let name = std::iter::once(base.clone()).chain((2..).map(|n| format!("{base} ({n})"))).find(|n| !taken(s, n)).unwrap_or(base);
    s.outputs.push(OutputPath { name: name.clone(), first_channel: first, format: ChannelFormat::Stereo });
    name
}

pub(super) fn new(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.headphones_new";
    let name = str_param(p, "name").map_or("Headphones", str::trim);
    let name = if name.is_empty() { "Headphones" } else { name };
    if name.chars().count() > orion_model::MAX_NAME_CHARS {
        return Err(bad(CMD, "that name is too long"));
    }
    let first = match p.get("first_channel") {
        None => 2,
        Some(v) => v.as_u64().and_then(|v| u16::try_from(v).ok()).ok_or_else(|| bad(CMD, "`first_channel` is a device output, from 0"))?,
    };
    if usize::from(first) + 2 > orion_mix::MAX_HARDWARE_CHANNELS {
        return Err(bad(CMD, "no audio device has that output"));
    }
    let main = e.session().outputs.first().map_or(0..2, |o| usize::from(o.first_channel)..usize::from(o.first_channel) + o.format.channels());
    if main.contains(&usize::from(first)) || main.contains(&(usize::from(first) + 1)) {
        return Err(bad(CMD, "the main mix plays on those outputs: choose another pair"));
    }
    let s = e.session_mut();
    let output = path_at(s, first);
    let selected = s.edit.selected_tracks.clone();
    let id = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some(name));
    s.edit.selected_tracks = selected;
    let name = s.track(id).map(|t| t.name.clone()).unwrap_or_default();
    let taken = |s: &Session, n: &str| {
        s.bus_by_name(n).is_some()
            || s.outputs.iter().any(|o| o.name.eq_ignore_ascii_case(n))
            || crate::cmd::track::built_in_route(n).is_some()
            || crate::cmd::track::reads_as_hardware_selector(n)
    };
    let free = std::iter::once(name.clone()).chain((2..).map(|n| format!("{name} bus {n}"))).find(|n| !taken(s, n));
    let bus = s.add_bus(&free.unwrap_or_else(|| name.clone()), ChannelFormat::Stereo);
    if let Some(t) = s.track_mut(id) {
        t.mixer.input = Route::Bus(bus);
        t.mixer.output = Route::Hardware(output.clone());
        t.mixer.solo_safe = true;
        t.mixer.headphones = Some(Headphones::default());
        t.mixer.automation_mode = AutomationMode::Off;
    }
    let all: Vec<TrackId> = e.session().tracks.iter().map(|t| t.id).collect();
    // A session without a track to send is no reason to refuse: they come later.
    let made = give_sends(e, &all, &Route::Bus(bus), false).unwrap_or_else(|_| json!({"sends": [], "left_out": []}));
    Ok(json!({"track": id, "name": name, "output": output, "sends": made["sends"], "left_out": made["left_out"]}))
}

pub(super) fn delete(e: &mut Engine, p: &Value) -> Result<Value> {
    let (id, bus) = mix_param(e, p, "mix.headphones_delete")?;
    let output = e.session().track(id).map(|t| t.mixer.output.clone());
    let sent: Vec<(TrackId, usize)> = e.session().tracks.iter().filter_map(|t| Some((t.id, send_to(t, &Route::Bus(bus))?))).collect();
    crate::cmd::track::delete(e, &json!({"tracks": [id]}))?;
    let s = e.session_mut();
    for (t, slot) in sent {
        if let Some(t) = s.track_mut(t) {
            super::empty_send_slot(t, slot);
        }
    }
    let used = |route: &Route| {
        s.tracks.iter().any(|t| {
            let m = &t.mixer;
            m.input == *route || m.output == *route || m.sends.iter().flatten().any(|x| x.target == *route)
        })
    };
    let (bus_free, path) = (!used(&Route::Bus(bus)), output.filter(|o| !used(o)));
    if bus_free {
        s.busses.retain(|b| b.id != bus);
    }
    if let Some(Route::Hardware(name)) = path {
        let mut index = 0;
        s.outputs.retain(|o| {
            index += 1;
            index == 1 || o.name != name
        });
    }
    Ok(json!({"track": id}))
}

fn number(p: &Value, key: &str, range: std::ops::RangeInclusive<f32>) -> Result<Option<f32>> {
    let Some(v) = p.get(key).filter(|v| !v.is_null()) else { return Ok(None) };
    let v = v.as_f64().filter(|v| v.is_finite()).ok_or_else(|| bad("mix.headphones_set", format!("`{key}` is a number")))?;
    Ok(Some((v as f32).clamp(*range.start(), *range.end())))
}

pub(super) fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.headphones_set";
    let (id, bus) = mix_param(e, p, CMD)?;
    let (level, pan, click) = (number(p, "level_db", LEVELS)?, number(p, "pan", -1.0..=1.0)?, number(p, "click_db", LEVELS)?);
    let mute = p.get("mute").and_then(Value::as_bool);
    let target = Route::Bus(bus);
    if let Some(of) = p.get("of") {
        let of = of.as_u64().map(TrackId).ok_or_else(|| bad(CMD, "`of` is a track's id"))?;
        if e.session().track(of).and_then(|t| send_to(t, &target)).is_none() {
            return Err(bad(CMD, "that track isn't in this headphone mix"));
        }
        e.change_throughout(|s| {
            let Some(t) = s.track_mut(of) else { return };
            let Some(send) = send_to(t, &target).and_then(|slot| t.mixer.sends.get_mut(slot)?.as_mut()) else { return };
            (send.level_db, send.pan, send.mute) = (level.unwrap_or(send.level_db), pan.unwrap_or(send.pan), mute.unwrap_or(send.mute));
        });
    } else {
        e.change_throughout(|s| {
            let Some(m) = s.track_mut(id).map(|t| &mut t.mixer) else { return };
            (m.volume_db, m.mute) = (level.unwrap_or(m.volume_db), mute.unwrap_or(m.mute));
            if let (Some(h), Some(click)) = (&mut m.headphones, click) {
                h.click_db = click;
            }
        });
    }
    Ok(Value::Null)
}

pub(super) fn add(e: &mut Engine, p: &Value) -> Result<Value> {
    let (_, bus) = mix_param(e, p, "mix.headphones_add")?;
    let target = Route::Bus(bus);
    let chosen = match p.get("tracks") {
        Some(_) => tracks_param(e, "mix.headphones_add", &json!({"tracks": p["tracks"]}))?,
        None => e.session().tracks.iter().map(|t| t.id).collect(),
    };
    let new: Vec<TrackId> = chosen.into_iter().filter(|t| e.session().track(*t).is_some_and(|t| send_to(t, &target).is_none())).collect();
    give_sends(e, &new, &target, false)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn session() -> (Engine, TrackId, TrackId, TrackId) {
        let mut e = Engine::default();
        let mut new = |p: Value| TrackId(e.execute("track.new", &p).unwrap()["tracks"][0].as_u64().unwrap());
        let vox = new(json!({"name": "Vox", "format": "mono"}));
        let keys = new(json!({"name": "Keys", "format": "stereo"}));
        e.execute("mix.volume", &json!({"track": vox.0, "db": -6.0})).unwrap();
        let mix = e.execute("mix.headphones_new", &json!({"name": "Marie"})).unwrap();
        assert_eq!((&mix["output"], mix["sends"].as_array().unwrap().len()), (&json!("Out 3-4"), 2));
        let mix = TrackId(mix["track"].as_u64().unwrap());
        (e, vox, keys, mix)
    }

    fn send(e: &Engine, t: TrackId, mix: TrackId) -> Option<orion_model::SendSlot> {
        let s = e.session();
        let t = s.track(t).unwrap();
        t.mixer.sends[send_slot(t, s.track(mix).unwrap())?].clone()
    }

    #[test]
    fn it_starts_as_the_main_mix_and_the_main_faders_leave_it_alone() {
        let (mut e, vox, keys, mix) = session();
        assert!((send(&e, vox, mix).unwrap().level_db + 6.0).abs() < 0.01);
        assert!(send(&e, keys, mix).unwrap().pre_fader);
        e.execute("mix.volume", &json!({"track": vox.0, "db": -40.0})).unwrap();
        assert!((send(&e, vox, mix).unwrap().level_db + 6.0).abs() < 0.01);
        // A second musician is none of the first one's tracks.
        let other = TrackId(e.execute("mix.headphones_new", &json!({"name": "Marie", "first_channel": 4})).unwrap()["track"].as_u64().unwrap());
        assert_eq!(e.session().track(other).unwrap().name, "Marie 1");
        assert!(send(&e, mix, other).is_none() && send(&e, vox, other).is_some());
        assert_ne!(bus(e.session().track(mix).unwrap()), bus(e.session().track(other).unwrap()));
    }

    #[test]
    fn what_a_musician_sets_is_no_step_of_undo_and_outlives_it() {
        let (mut e, vox, _, mix) = session();
        e.execute("mix.volume", &json!({"track": vox.0, "db": -20.0})).unwrap();
        let steps = e.undo_history().len();
        e.execute("mix.headphones_set", &json!({"track": mix.0, "of": vox.0, "level_db": 3.0, "pan": -0.5})).unwrap();
        e.execute("mix.headphones_set", &json!({"track": mix.0, "level_db": -9.0, "click_db": -12.0})).unwrap();
        assert_eq!(e.undo_history().len(), steps);
        assert!(e.undo());
        assert_eq!(e.session().track(vox).unwrap().mixer.volume_db, -6.0);
        let heard = send(&e, vox, mix).unwrap();
        assert_eq!((heard.level_db, heard.pan), (3.0, -0.5));
        assert!(e.redo());
        let m = &e.session().track(mix).unwrap().mixer;
        assert_eq!((m.volume_db, m.headphones.unwrap().click_db), (-9.0, -12.0));
        for wrong in [json!({"track": vox.0, "level_db": 0.0}), json!({"track": mix.0, "of": mix.0, "level_db": 0.0}), json!({})] {
            assert!(e.execute("mix.headphones_set", &wrong).is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_later_track_can_join_and_all_goes_with_the_mix() {
        let (mut e, vox, _, mix) = session();
        let late = TrackId(e.execute("track.new", &json!({"name": "Late"})).unwrap()["tracks"][0].as_u64().unwrap());
        assert!(send(&e, late, mix).is_none());
        e.execute("mix.headphones_add", &json!({"track": mix.0, "tracks": [late.0]})).unwrap();
        assert!(send(&e, late, mix).is_some());
        // As it was, and back to the main mix.
        e.execute("mix.headphones_set", &json!({"track": mix.0, "of": vox.0, "level_db": 3.0})).unwrap();
        e.execute("mix.headphone_mix", &json!({"tracks": [vox.0], "output": "Marie", "reset": true})).unwrap();
        assert!((send(&e, vox, mix).unwrap().level_db + 6.0).abs() < 0.01);
        let (busses, outputs) = (e.session().busses.len(), e.session().outputs.len());
        e.execute("mix.headphones_delete", &json!({"track": mix.0})).unwrap();
        let s = e.session();
        assert!(s.track(mix).is_none() && s.tracks.iter().all(|t| t.mixer.sends.iter().all(Option::is_none)));
        assert_eq!((s.busses.len(), s.outputs.len()), (busses - 1, outputs - 1));
        assert!(e.undo());
        assert!(send(&e, vox, mix).is_some(), "one step brings all of it back");
    }

    #[test]
    fn it_is_saved_with_the_session() {
        let (mut e, vox, _, mix) = session();
        e.execute("mix.headphones_set", &json!({"track": mix.0, "of": vox.0, "level_db": 3.0})).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        assert!(dir.path().join("a.orion").is_file(), "with the extension of today");
        let mut again = Engine::default();
        again.execute("session.open", &json!({"path": format!("{path}.orion")})).unwrap();
        assert_eq!(send(&again, vox, mix).unwrap().level_db, 3.0);
        assert_eq!(again.session().track(mix).unwrap().mixer.headphones, Some(Headphones::default()));
    }

    #[test]
    fn it_never_takes_the_main_outputs() {
        let mut e = Engine::default();
        for first in [json!(0), json!(1), json!(5000), json!(-2), json!("x")] {
            assert!(e.execute("mix.headphones_new", &json!({"first_channel": first})).is_err(), "{first}");
        }
        assert!(e.session().tracks.is_empty() && e.session().busses.is_empty());
        e.execute("mix.headphones_new", &json!({})).unwrap();
    }
}
