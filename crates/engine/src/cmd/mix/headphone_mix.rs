//! `mix.headphone_mix`: a mix of its own on an output path, for a performer's headphones.

use super::{Engine, Result, Value, bad, empty_send_slot, json, str_param};
use crate::cmd::track::output_path_route;
use crate::cmd::{flag_param, tracks_required};
use soundcraft_model::{AutoParam, AutomationMode, OutputPath, Route, SEND_SLOTS, SendSlot, Session, Track, TrackId, TrackKind};
use soundcraft_time::Samples;

const CMD: &str = "mix.headphone_mix";

/// Gives each track a pre-fader send to an output path other than the main one, starting at the level, pan and mute the
/// track has in the main mix at the playhead. From then on the main faders leave that output alone. A track that already
/// sends there keeps its send, which only becomes pre-fader, unless `reset` asks for the main mix's levels again. A
/// track that can't get a send is named in `left_out` with the reason, and the others still get theirs.
pub(super) fn headphone_mix(e: &mut Engine, p: &Value) -> Result<Value> {
    let output = str_param(p, "output").ok_or_else(|| bad(CMD, "`output` required: the name of an output path in I/O Setup"))?;
    let reset = flag_param(p, CMD, "reset")?;
    let tracks = tracks_required(e, CMD, p)?;
    let at = e.counter_position();
    let s = e.session();
    let target = match output_path_route(s, output) {
        Some(Route::Main) => return Err(bad(CMD, "the main output plays the main mix: choose another output path")),
        Some(target) => target,
        None => return Err(bad(CMD, format!("no output path named \"{output}\""))),
    };
    if shares_the_main_outputs(s, &target) {
        return Err(bad(
            CMD,
            format!("\"{output}\" plays on the same outputs as the main mix, which would then sound twice: choose another output path"),
        ));
    }
    // One slot for all of them, where there is one, so the mix is one row of sends in the Mix window.
    let free = |t: &Track, slot: usize| t.mixer.sends.get(slot).is_some_and(Option::is_none);
    let chosen: Vec<&Track> = tracks.iter().filter_map(|id| s.track(*id)).collect();
    let needs_slot = |t: &&&Track| refusal(s, t, &chosen, &target).is_none() && send_to(t, &target).is_none();
    let common = (0..SEND_SLOTS).find(|slot| chosen.iter().filter(needs_slot).all(|t| free(t, *slot)));

    let (mut sends, mut left_out) = (Vec::new(), Vec::new());
    for t in &chosen {
        let old = send_to(t, &target);
        if let Some(why) = refusal(s, t, &chosen, &target) {
            left_out.push(json!({"track": t.id, "name": t.name, "why": why}));
            continue;
        }
        let Some(slot) = old.or(common).or_else(|| (0..SEND_SLOTS).find(|slot| free(t, *slot))) else {
            left_out.push(json!({"track": t.id, "name": t.name, "why": "all its send slots are in use"}));
            continue;
        };
        let kept = t.mixer.sends.get(slot).and_then(Option::as_ref).filter(|_| !reset);
        let send = kept.cloned().unwrap_or_else(|| {
            let (level_db, mute) = heard_at(s, t, at);
            // A stereo track's send plays both sides in full; only a mono one has a place between them.
            let pan = match t.mixer.pan[..] {
                [pan] => control_at(t, &AutoParam::Pan(0), pan, at),
                _ => 0.0,
            };
            SendSlot { level_db, mute, pan, ..SendSlot::new(target.clone()) }
        });
        sends.push((t.id, slot, kept.is_some(), SendSlot { pre_fader: true, ..send }));
    }
    if sends.is_empty() {
        let why =
            left_out.first().map_or("no tracks".into(), |l| format!("{}: {}", l["name"].as_str().unwrap_or(""), l["why"].as_str().unwrap_or("")));
        return Err(bad(CMD, why));
    }
    let made: Vec<Value> = sends.iter().map(|(t, slot, kept, _)| json!({"track": t, "slot": slot, "kept": kept})).collect();
    for (t, slot, kept, send) in sends {
        let Some(tr) = e.session_mut().track_mut(t) else { continue };
        if !kept {
            // An empty slot can still hold a curve drawn for a send it had.
            empty_send_slot(tr, slot);
            super::drop_lanes(tr, |a| super::send_transfer::send_of(a).map(usize::from) == Some(slot));
        }
        if let Some(x) = tr.mixer.sends.get_mut(slot) {
            *x = Some(send);
        }
        if !kept {
            e.replace_send(t, slot);
        }
    }
    Ok(json!({"output": target, "sends": made, "left_out": left_out}))
}

/// Whether the output path `target` plays on a hardware output that the main one plays on too.
fn shares_the_main_outputs(s: &Session, target: &Route) -> bool {
    let channels = |path: &OutputPath| {
        let first = usize::from(path.first_channel);
        first..first.saturating_add(path.format.channels())
    };
    let Route::Hardware(name) = target else { return false };
    let (Some(main), Some(path)) = (s.outputs.first(), s.outputs.iter().find(|path| path.name == *name)) else { return false };
    let (main, path) = (channels(main), channels(path));
    main.start < path.end && path.start < main.end
}

/// The slot of `t`'s send to `target`.
fn send_to(t: &Track, target: &Route) -> Option<usize> {
    t.mixer.sends.iter().position(|x| x.as_ref().is_some_and(|x| x.target == *target))
}

/// Why `t` gets no send of its own in a headphone mix of the `chosen` tracks.
fn refusal(s: &Session, t: &Track, chosen: &[&Track], target: &Route) -> Option<String> {
    if !soundcraft_mix::has_pan_and_sends(t.kind) || matches!(t.kind, TrackKind::Midi | TrackKind::Video) {
        return Some("this kind of track has no sound of its own to send".into());
    }
    if t.inactive {
        return Some("the track is inactive".into());
    }
    if t.mixer.output == *target {
        return Some("it already plays on that output".into());
    }
    // A submix of tracks that get their own send would play them twice.
    chosen
        .iter()
        .find(|o| o.id != t.id && !o.inactive && submixes(s, o).any(|submix| submix.id == t.id))
        .map(|o| format!("it carries {}, which gets a send of its own", o.name))
}

/// The aux and folder tracks `t`'s output runs through on its way out, nearest first.
fn submixes<'a>(s: &'a Session, t: &'a Track) -> impl Iterator<Item = &'a Track> {
    let next = move |t: &&'a Track| {
        let Route::Bus(bus) = &t.mixer.output else { return None };
        s.tracks.iter().find(|x| matches!(x.kind, TrackKind::Aux | TrackKind::Folder) && !x.inactive && x.mixer.input == Route::Bus(*bus))
    };
    // Busses can be routed in a circle.
    std::iter::successors(next(&t), next).take(s.tracks.len())
}

/// The level at which `t` is heard in the main mix at `at`, and whether it is muted there: its own fader and its VCA
/// master's, and those of the submixes it runs through.
fn heard_at(s: &Session, t: &Track, at: Samples) -> (f32, bool) {
    let vca = |t: &Track| t.mixer.vca.and_then(|id| s.track(TrackId(id))).filter(|v| v.kind == TrackKind::Vca && !v.inactive);
    // As the mixer reads them (`apply_fader`): a fader being written plays where it stands, and the volume trim lane
    // plays in every mode.
    let fader = |t: &Track| match t.mixer.automation_mode {
        AutomationMode::Write => t.mixer.volume_db,
        _ => control_at(t, &AutoParam::Volume, t.mixer.volume_db, at),
    };
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    let (mut level, mut mute) = (0.0, false);
    for t in std::iter::once(t).chain(submixes(s, t)) {
        level += fader(t) + t.lane(&trim).map_or(0.0, |l| l.value_at(at, 0.0));
        mute |= t.mixer.mute || control_at(t, &AutoParam::Mute, 0.0, at) >= 0.5;
        if let Some(vca) = vca(t) {
            level += fader(vca);
            mute |= vca.mixer.mute;
        }
    }
    (level.clamp(-144.0, 12.0), mute)
}

/// The value of one of `t`'s controls at `at`: on its automation where the mixer reads that, else `set`.
fn control_at(t: &Track, control: &AutoParam, set: f32, at: Samples) -> f32 {
    t.lane(control).filter(|_| t.mixer.automation_mode.reads()).map_or(set, |l| l.value_at(at, set))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{Clip, SourceAudio, SourceId};
    use std::sync::Arc;

    /// A mono Vox and a mono Bass with a steady level each, and an output path "Singer" on channels 3 and 4.
    fn song() -> Engine {
        let mut e = Engine::default();
        for (name, level, source) in [("Vox", 0.25, 77), ("Bass", 0.1, 78)] {
            e.execute("track.new", &json!({"name": name, "format": "mono"})).unwrap();
            let s = e.session_mut();
            s.pool.insert(SourceId(source), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4800]] })));
            let clip = s.new_clip_id();
            let track = s.tracks.last_mut().unwrap();
            track.playlist_mut().unwrap().clips.push(Clip::audio(clip, "dc", SourceId(source), 0, 0, 4800));
        }
        e.execute("setup.io", &json!({"action": "create_output", "name": "Singer", "first_channel": 2})).unwrap();
        e
    }

    fn id(e: &Engine, name: &str) -> TrackId {
        e.session().track_by_name(name).unwrap().id
    }

    fn send(e: &Engine, name: &str, slot: usize) -> SendSlot {
        e.session().track_by_name(name).unwrap().mixer.sends[slot].clone().unwrap()
    }

    /// The last sample of the main mix and of the headphone output, left and right.
    fn heard(e: &Engine) -> ([f32; 2], [f32; 2]) {
        let mut mix = soundcraft_mix::MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(4);
        let mut out = vec![vec![0.0f32; 512]; 2];
        for block in 0..4 {
            mix.render(e.session(), block * 512, 512, &mut out);
        }
        let phones = mix.hardware_output();
        ([out[0][511], out[1][511]], [phones[2][511], phones[3][511]])
    }

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    /// The headphones start with the main mix, through faders, pans, a VCA master and a submix, and then the main
    /// faders and mutes leave them alone.
    #[test]
    fn the_headphones_start_as_the_main_mix_and_then_stay_as_they_are() {
        let mut e = song();
        let (vox, bass) = (id(&e, "Vox"), id(&e, "Bass"));
        e.execute("track.new", &json!({"name": "Rhythm", "kind": "aux"})).unwrap();
        e.execute("track.route_to_track", &json!({"track": bass.0, "destination": id(&e, "Rhythm").0})).unwrap();
        e.execute("track.new", &json!({"name": "All", "kind": "vca"})).unwrap();
        let all = id(&e, "All").0;
        e.execute("track.vca", &json!({"tracks": [vox.0], "vca": all})).unwrap();
        {
            let s = e.session_mut();
            for (name, db) in [("Vox", -4.0), ("Bass", -3.0), ("Rhythm", -5.0), ("All", -2.0)] {
                let id = s.track_by_name(name).unwrap().id;
                s.track_mut(id).unwrap().mixer.volume_db = db;
            }
            s.track_mut(vox).unwrap().mixer.pan = vec![-0.6];
        }
        let r = e.execute("mix.headphone_mix", &json!({"tracks": ["Vox", "Bass"], "output": "singer"})).unwrap();
        assert_eq!(r["left_out"], json!([]));
        let (main, phones) = heard(&e);
        assert!(main[0] > 0.05 && main[0] > main[1], "the song sounds, with Vox to the left: {main:?}");
        assert!(close(main, phones), "{main:?} {phones:?}");

        e.execute("mix.mute", &json!({"tracks": [vox.0], "value": true})).unwrap();
        e.session_mut().track_mut(bass).unwrap().mixer.volume_db = -30.0;
        let (quiet, same) = heard(&e);
        assert!(quiet[0] < main[0] / 2.0, "the main mix went down: {quiet:?}");
        assert!(close(phones, same), "the headphones didn't: {phones:?} {same:?}");
    }

    /// A muted track starts muted, and a fader on automation starts where it is at the playhead.
    #[test]
    fn a_track_starts_as_it_is_heard_at_the_playhead() {
        let mut e = song();
        e.execute("mix.mute", &json!({"tracks": ["Bass"], "value": true})).unwrap();
        let vox = id(&e, "Vox");
        let lane = e.session_mut().track_mut(vox).unwrap().lane_mut(&AutoParam::Volume);
        lane.set_point(0, 0.0);
        lane.set_point(48_000, -12.0);
        e.session_mut().edit.selection = soundcraft_time::Range::new(24_000, 24_000);
        e.execute("mix.headphone_mix", &json!({"tracks": ["Vox", "Bass"], "output": "Singer"})).unwrap();
        assert!((send(&e, "Vox", 0).level_db + 6.0).abs() < 1e-3);
        assert!(!send(&e, "Vox", 0).mute && send(&e, "Bass", 0).mute);
    }

    /// Done again with one track more, the levels set by hand stay. `reset` takes the main mix's again. One Undo each.
    #[test]
    fn levels_set_by_hand_stay_unless_reset() {
        let mut e = song();
        let mix = |e: &mut Engine, more: Value| {
            let mut p = json!({"tracks": ["Vox"], "output": "Singer"});
            p.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
            e.execute("mix.headphone_mix", &p).unwrap()
        };
        mix(&mut e, json!({}));
        e.execute("mix.send_level", &json!({"track": "Vox", "slot": 0, "db": -9.0, "pre_fader": false})).unwrap();
        let r = mix(&mut e, json!({"tracks": ["Vox", "Bass"]}));
        assert_eq!((&r["sends"][0]["kept"], &r["sends"][1]["kept"]), (&json!(true), &json!(false)));
        assert_eq!((send(&e, "Vox", 0).level_db, send(&e, "Vox", 0).pre_fader), (-9.0, true));
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(!send(&e, "Vox", 0).pre_fader && e.session().track_by_name("Bass").unwrap().mixer.sends[0].is_none());
        mix(&mut e, json!({"reset": true}));
        assert_eq!(send(&e, "Vox", 0).level_db, 0.0);
    }

    /// The sends share the first slot free on every track, and a curve left in it by an earlier send is gone. A track
    /// with no slot left, a submix of the others and an inactive track are named with a reason.
    #[test]
    fn every_track_gets_a_free_slot_or_a_reason() {
        let mut e = song();
        e.execute("track.new", &json!({"name": "Rhythm", "kind": "aux"})).unwrap();
        e.execute("track.new", &json!({"name": "Full"})).unwrap();
        e.execute("track.new", &json!({"name": "Off"})).unwrap();
        e.execute("track.make_inactive", &json!({"tracks": ["Off"]})).unwrap();
        e.execute("track.route_to_track", &json!({"track": "Bass", "destination": "Rhythm"})).unwrap();
        e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
        e.execute("mix.send", &json!({"track": "Bass", "slot": 0, "bus": "Verb"})).unwrap();
        for slot in 0..SEND_SLOTS {
            e.execute("mix.send", &json!({"track": "Full", "slot": slot, "bus": "Verb"})).unwrap();
        }
        let vox = id(&e, "Vox");
        e.session_mut().track_mut(vox).unwrap().lane_mut(&AutoParam::SendLevel(1)).set_point(0, -60.0);
        let names = ["Vox", "Bass", "Rhythm", "Off"];
        let r = e.execute("mix.headphone_mix", &json!({"tracks": names, "output": "Singer"})).unwrap();
        assert_eq!((&r["sends"][0]["slot"], &r["sends"][1]["slot"]), (&json!(1), &json!(1)));
        assert!(e.session().track(vox).unwrap().lane(&AutoParam::SendLevel(1)).is_none());
        let out: Vec<&str> = r["left_out"].as_array().unwrap().iter().map(|l| l["name"].as_str().unwrap()).collect();
        assert_eq!(out, ["Rhythm", "Off"]);

        let before = e.session().clone();
        let err = e.execute("mix.headphone_mix", &json!({"tracks": ["Full"], "output": "Singer"})).unwrap_err().to_string();
        assert!(err.contains("Full") && err.contains("slots"), "{err}");
        // The speakers would play the song twice.
        e.execute("setup.io", &json!({"action": "create_output", "name": "Left Speaker", "first_channel": 0})).unwrap();
        for output in ["Out 1-2", "main", "Nowhere", "left speaker"] {
            assert!(e.execute("mix.headphone_mix", &json!({"tracks": ["Vox"], "output": output})).is_err(), "{output}");
        }
        assert_eq!(e.session().tracks, before.tracks);
    }
}
