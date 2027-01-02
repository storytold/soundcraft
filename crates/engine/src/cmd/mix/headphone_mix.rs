//! `mix.headphone_mix`: a mix of its own on an output path, for a performer's headphones.

use super::{Engine, Result, Value, bad, empty_send_slot, json, str_param};
use crate::cmd::track::output_path_route;
use crate::cmd::{flag_param, tracks_required};
use soundcraft_model::{AutoParam, AutomationMode, OutputPath, Route, SEND_SLOTS, SendSlot, Session, Track, TrackId, TrackKind};
use soundcraft_time::Samples;
use std::collections::HashMap;

const CMD: &str = "mix.headphone_mix";

/// Gives each track a pre-fader send to an output path other than the main one, starting at the level, pan and mute the
/// track has in the main mix at the playhead (where it plays only on other outputs, as on the loudest of them, and
/// where it plays nowhere, at its own fader and mute). From then on the main faders leave that output alone. A track
/// that already sends there keeps its send, which only becomes pre-fader, unless `reset` asks for the main mix's levels
/// again. A track that can't get a send is named in `left_out` with the reason, and the others still get theirs. A solo
/// is only for the moment, so it mutes no send.
pub(super) fn headphone_mix(e: &mut Engine, p: &Value) -> Result<Value> {
    let output = str_param(p, "output").ok_or_else(|| bad(CMD, "`output` required: the name of an output path in I/O Setup"))?;
    let reset = flag_param(p, CMD, "reset")?;
    let tracks = tracks_required(e, CMD, p)?;
    let at = e.counter_position();
    // As playback hears it: a record-enabled audio track at its record level, without its volume lane. The writes below
    // still go to the document.
    let heard = e.audio_session_arc();
    let s = &*heard;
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

/// Whether `t` has a sound to send: a MIDI track does when it holds an instrument.
fn has_sound(t: &Track) -> bool {
    match t.kind {
        TrackKind::Midi => t.instrument.is_some(),
        TrackKind::Video => false,
        kind => soundcraft_mix::has_pan_and_sends(kind),
    }
}

/// Why `t` gets no send of its own in a headphone mix of the `chosen` tracks.
fn refusal(s: &Session, t: &Track, chosen: &[&Track], target: &Route) -> Option<String> {
    if !has_sound(t) {
        return Some("this kind of track has no sound of its own to send".into());
    }
    if t.inactive {
        return Some("the track is inactive".into());
    }
    if t.mixer.output == *target {
        return Some("it already plays on that output".into());
    }
    // Beside a submix that plays there, a send of its own would play it twice.
    let heard_through = |t: &Track| submixes(s, t).into_iter().find(|x| x.id != t.id && (x.mixer.output == *target || send_to(x, target).is_some()));
    if let Some(submix) = heard_through(t) {
        return Some(format!("it is already heard there through {}", submix.name));
    }
    if send_to(t, target).is_some() {
        return None;
    }
    // The same for a submix of tracks that have a send there, or get one now.
    let sends_there = |o: &Track| {
        let gets_one = || chosen.iter().any(|c| c.id == o.id) && o.mixer.sends.iter().any(Option::is_none) && heard_through(o).is_none();
        has_sound(o) && !o.inactive && (send_to(o, target).is_some() || gets_one())
    };
    // The innermost ones first: a submix inside this one can give way to a track of its own, and isn't the one to name.
    let gives_way = |o: &Track| send_to(o, target).is_none() && feeders(s, o).into_iter().any(|x| x.id != o.id && sends_there(x));
    let carried = feeders(s, t);
    let mut there = carried.into_iter().rev().filter(|o| o.id != t.id && sends_there(o)).peekable();
    let innermost = there.peek().copied();
    there.find(|o| !gives_way(o)).or(innermost).map(|o| format!("it carries {}, which has a send of its own", o.name))
}

/// The tracks that play into `t`, directly or through other returns.
fn feeders<'a>(s: &'a Session, t: &Track) -> Vec<&'a Track> {
    let reads = |x: &Track| match x.mixer.input {
        Route::Bus(bus) if soundcraft_mix::plays_its_bus(x) && !x.inactive => Some(bus),
        _ => None,
    };
    let (mut found, mut busses, mut next) = (Vec::new(), Vec::from_iter(reads(t)), 0);
    while let Some(bus) = busses.get(next).copied() {
        for x in s.tracks.iter().filter(|x| x.mixer.output == Route::Bus(bus)) {
            found.push(x);
            busses.extend(reads(x).filter(|bus| !busses.contains(bus)));
        }
        next += 1;
    }
    found
}

/// The returns that `t`'s output plays into.
fn readers<'a>(s: &'a Session, t: &Track) -> impl Iterator<Item = &'a Track> {
    let bus = match t.mixer.output {
        Route::Bus(bus) => Some(bus),
        _ => None,
    };
    let reads = move |x: &&Track| bus.is_some_and(|bus| x.mixer.input == Route::Bus(bus));
    s.tracks.iter().filter(|x| soundcraft_mix::plays_its_bus(x) && !x.inactive).filter(reads)
}

/// The aux and folder tracks `t`'s output runs through on its way out.
fn submixes<'a>(s: &'a Session, t: &Track) -> Vec<&'a Track> {
    let mut found: Vec<&Track> = readers(s, t).collect();
    let mut next = 0;
    while let Some(submix) = found.get(next).copied() {
        for reader in readers(s, submix) {
            // Busses can be routed in a circle.
            if !found.iter().any(|x| x.id == reader.id) {
                found.push(reader);
            }
        }
        next += 1;
    }
    found
}

/// The output path that a track's `output` plays on, `None` for a bus, which goes on to the tracks that read it, and for
/// no output. A route that names the main output path is the main mix, as in the mixer.
fn plays_on(s: &Session, output: &Route) -> Option<Route> {
    match output {
        Route::Main => Some(Route::Main),
        Route::Hardware(name) => output_path_route(s, name),
        _ => None,
    }
}

/// The output paths that set `t`'s level, reached on its own output or through the submixes it runs through: the main one
/// alone where a way leads there, else every other one, and none where it plays nowhere.
fn paths_out(s: &Session, t: &Track) -> Vec<Route> {
    let mut paths = Vec::new();
    for path in std::iter::once(t).chain(submixes(s, t)).filter_map(|x| plays_on(s, &x.mixer.output)) {
        if path == Route::Main {
            return vec![path];
        }
        if !paths.contains(&path) {
            paths.push(path);
        }
    }
    paths
}

/// The level at which `t` is heard at `at`, and whether it is muted there: in the main mix, else on the other output path
/// where it is loudest, and where it plays nowhere, at its own fader and mute.
fn heard_at(s: &Session, t: &Track, at: Samples) -> (f32, bool) {
    let paths = paths_out(s, t);
    let level = |unmuted: bool| match paths[..] {
        [] => own_gain(s, t, at, unmuted),
        // Each output plays its own ways only, so they aren't added up across outputs.
        _ => {
            let gains = paths.iter().filter_map(|path| gain_to(s, t, at, unmuted, path, &mut HashMap::new()));
            gains.max_by(|a, b| a.abs().total_cmp(&b.abs()))
        }
    };
    let heard = level(false);
    // A muted track's send keeps the level it has once it's unmuted.
    let gain = heard.or_else(|| level(true)).unwrap_or(0.0);
    ((20.0 * gain.abs().max(1e-9).log10()).clamp(-144.0, 12.0), heard.is_none())
}

/// The gain from `t`'s fader to the output path `path`, below 0 where submixes turn the polarity over: its own fader and
/// its VCA master's, those of the submixes it runs through and, in the main mix, of the Master faders. `None` when no way
/// leads there or it is muted on every one; `unmuted` passes over the mutes. `found` keeps each track's, so ways that meet
/// again are followed once.
fn gain_to(s: &Session, t: &Track, at: Samples, unmuted: bool, path: &Route, found: &mut HashMap<TrackId, Option<f32>>) -> Option<f32> {
    if let Some(gain) = found.get(&t.id) {
        return *gain;
    }
    // Busses in a circle end here.
    found.insert(t.id, None);
    let own = own_gain(s, t, at, unmuted)?;
    let rest = match plays_on(s, &t.mixer.output) {
        Some(on) if on != *path => None,
        Some(Route::Main) => {
            let masters = s.tracks.iter().filter(|m| m.kind == TrackKind::Master && !m.inactive);
            Some(masters.map(|m| gain(fader_at(m, at))).product::<f32>())
        }
        Some(_) => Some(1.0),
        None => {
            let mut ways = readers(s, t).filter_map(|x| {
                // An aux read by its input trim: the send starts after the track's own.
                let input = gain(x.mixer.trim_db) * if x.mixer.phase_invert { -1.0 } else { 1.0 };
                Some(input * gain_to(s, x, at, unmuted, path, found)?)
            });
            ways.next().map(|first| first + ways.sum::<f32>())
        }
    };
    let gain = rest.map(|rest| own * rest);
    found.insert(t.id, gain);
    gain
}

/// The gain of `t`'s fader and its VCA master's at `at`. `None` when either is muted, unless `unmuted`.
fn own_gain(s: &Session, t: &Track, at: Samples, unmuted: bool) -> Option<f32> {
    let vca = t.mixer.vca.and_then(|id| s.track(TrackId(id))).filter(|v| v.kind == TrackKind::Vca && !v.inactive);
    let muted = |t: &Track| t.mixer.mute || control_at(t, &AutoParam::Mute, 0.0, at) >= 0.5;
    if !unmuted && (muted(t) || vca.is_some_and(muted)) {
        return None;
    }
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    let level = fader_at(t, at) + t.lane(&trim).map_or(0.0, |l| l.value_at(at, 0.0)) + vca.map_or(0.0, |vca| fader_at(vca, at));
    // The mixer plays a track no louder than this.
    Some(gain(level.min(12.0)))
}

/// Where the mixer has `t`'s fader at `at`: a fader being written plays where it stands.
fn fader_at(t: &Track, at: Samples) -> f32 {
    match t.mixer.automation_mode {
        AutomationMode::Write => t.mixer.volume_db,
        _ => control_at(t, &AutoParam::Volume, t.mixer.volume_db, at),
    }
}

fn gain(db: f32) -> f32 {
    10.0f32.powf(db / 20.0)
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
            mix.render(&e.audio_session_arc(), block * 512, 512, &mut out);
        }
        let phones = mix.hardware_output();
        ([out[0][511], out[1][511]], [phones[2][511], phones[3][511]])
    }

    fn close(a: [f32; 2], b: [f32; 2]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    #[test]
    fn headphones_include_the_monitored_bus_fader_once() {
        for tracks in [json!(["Vox"]), json!(["Vox", "Print"])] {
            let mut e = song();
            let vox = id(&e, "Vox");
            let bass = id(&e, "Bass");
            let s = e.session_mut();
            s.track_mut(bass).unwrap().mixer.mute = true;
            let bus = s.add_bus("A", soundcraft_model::ChannelFormat::Stereo);
            s.track_mut(vox).unwrap().mixer.output = Route::Bus(bus);
            let print = s.add_track(TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, Some("Print"));
            let mixer = &mut s.track_mut(print).unwrap().mixer;
            mixer.input = Route::Bus(bus);
            mixer.input_monitor = true;
            mixer.volume_db = -6.0;
            e.execute("mix.headphone_mix", &json!({"tracks": tracks, "output": "Singer"})).unwrap();
            let (main, phones) = heard(&e);
            assert!(main[0] > 0.05 && close(main, phones), "{tracks}: {main:?} {phones:?}");
        }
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

    /// What else is on the way to the speakers counts too: a bus two submixes read, a submix's input trim, the loudest
    /// a track can play, and the Master fader. A solo doesn't: it is only for the moment.
    #[test]
    fn the_headphones_start_at_the_level_of_every_way_to_the_speakers() {
        let mut e = song();
        for name in ["Dry", "Wide"] {
            e.execute("track.new", &json!({"name": name, "kind": "aux"})).unwrap();
        }
        e.execute("track.new", &json!({"name": "Out", "kind": "master"})).unwrap();
        e.execute("track.new", &json!({"name": "All", "kind": "vca"})).unwrap();
        e.execute("track.route_to_track", &json!({"track": "Vox", "destination": "Dry"})).unwrap();
        let (all, input) = (id(&e, "All").0, e.session().track_by_name("Dry").unwrap().mixer.input.clone());
        e.execute("track.vca", &json!({"tracks": ["Vox"], "vca": all})).unwrap();
        let s = e.session_mut();
        for (name, fader, trim) in [("Vox", 6.0, 0.0), ("All", 10.0, 0.0), ("Dry", -20.0, -3.0), ("Wide", -14.0, 0.0), ("Out", -2.0, 0.0)] {
            let id = s.track_by_name(name).unwrap().id;
            let mixer = &mut s.track_mut(id).unwrap().mixer;
            (mixer.volume_db, mixer.trim_db) = (fader, trim);
        }
        let wide = s.track_by_name("Wide").unwrap().id;
        s.track_mut(wide).unwrap().mixer.input = input;
        let start = |e: &mut Engine| {
            e.execute("mix.headphone_mix", &json!({"tracks": ["Vox", "Bass"], "output": "Singer", "reset": true})).unwrap();
            heard(e)
        };
        let (main, phones) = start(&mut e);
        assert!(main[0] > 0.05 && close(main, phones), "{main:?} {phones:?}");
        // One of the two ways muted, then both.
        e.execute("mix.mute", &json!({"tracks": ["Wide"], "value": true})).unwrap();
        let (one, phones) = start(&mut e);
        assert!(one[0] < main[0] && close(one, phones), "{one:?} {phones:?}");
        let lane = e.session_mut().track_mut(TrackId(all)).unwrap().lane_mut(&AutoParam::Mute);
        lane.set_point(0, 1.0);
        let (none, phones) = start(&mut e);
        assert!(none[0] < one[0] && close(none, phones), "{none:?} {phones:?}");
        assert!(send(&e, "Vox", 0).mute && !send(&e, "Bass", 0).mute);
        e.execute("mix.solo", &json!({"tracks": ["Vox"], "value": true})).unwrap();
        start(&mut e);
        assert!(!send(&e, "Bass", 0).mute);
    }

    /// Vox on a bus that two aux tracks read, Dry and Side, which play in the main mix. Bass is muted.
    fn side_by_side() -> Engine {
        let mut e = song();
        for name in ["Dry", "Side"] {
            e.execute("track.new", &json!({"name": name, "kind": "aux"})).unwrap();
        }
        e.execute("track.route_to_track", &json!({"track": "Vox", "destination": "Dry"})).unwrap();
        let (input, side) = (e.session().track_by_name("Dry").unwrap().mixer.input.clone(), id(&e, "Side"));
        e.session_mut().track_mut(side).unwrap().mixer.input = input;
        e.execute("mix.mute", &json!({"tracks": ["Bass"], "value": true})).unwrap();
        e
    }

    /// A submix that plays somewhere else than in the main mix adds nothing to the level, and one with its polarity
    /// turned over takes away.
    #[test]
    fn only_what_sounds_in_the_main_mix_sets_the_level() {
        for (output, invert) in [("none", false), ("Singer Too", false), ("main", true)] {
            let mut e = side_by_side();
            e.execute("setup.io", &json!({"action": "create_output", "name": "Singer Too", "first_channel": 4})).unwrap();
            let side = id(&e, "Side");
            e.session_mut().track_mut(side).unwrap().mixer.volume_db = -6.0;
            e.execute("track.output", &json!({"track": "Side", "output": output})).unwrap();
            e.execute("mix.phase_invert", &json!({"tracks": ["Side"], "value": invert})).unwrap();
            e.execute("mix.headphone_mix", &json!({"tracks": ["Vox"], "output": "Singer"})).unwrap();
            let (main, phones) = heard(&e);
            assert!(main[0] > 0.05 && close(main, phones), "{output} {invert}: {main:?} {phones:?}");
        }
    }

    /// A track that plays nowhere in the main mix starts at its own fader, also through a submix that plays nowhere or on
    /// its own bus, and one that plays on another output starts as it is there.
    #[test]
    fn a_track_that_plays_nowhere_starts_at_its_own_fader() {
        for (output, level_db) in [("none", 0.0), ("bus", 0.0), ("Singer Too", -6.0)] {
            let mut e = song();
            e.execute("track.new", &json!({"name": "Dry", "kind": "aux"})).unwrap();
            e.execute("setup.io", &json!({"action": "create_output", "name": "Singer Too", "first_channel": 4})).unwrap();
            e.execute("track.route_to_track", &json!({"track": "Vox", "destination": "Dry"})).unwrap();
            let dry = id(&e, "Dry");
            let mixer = &mut e.session_mut().track_mut(dry).unwrap().mixer;
            mixer.volume_db = -6.0;
            if output == "bus" {
                mixer.output = mixer.input.clone();
            } else {
                e.execute("track.output", &json!({"track": "Dry", "output": output})).unwrap();
            }
            e.execute("mix.headphone_mix", &json!({"tracks": ["Vox"], "output": "Singer"})).unwrap();
            let send = send(&e, "Vox", 0);
            assert!((send.level_db - level_db).abs() < 0.01 && !send.mute, "{output}: {send:?}");
        }
    }

    /// Two submixes on one other output add up there. On two outputs neither has the sum, so the louder one counts.
    #[test]
    fn a_track_on_two_other_outputs_starts_where_it_is_loudest() {
        for (side, muted, level) in [("Singer Too", false, 3.52), ("Drummer", false, 0.0), ("Drummer", true, -6.0)] {
            let mut e = side_by_side();
            for (name, first) in [("Singer Too", 4), ("Drummer", 6)] {
                e.execute("setup.io", &json!({"action": "create_output", "name": name, "first_channel": first})).unwrap();
            }
            let track = id(&e, "Side");
            e.session_mut().track_mut(track).unwrap().mixer.volume_db = -6.0;
            e.execute("track.output", &json!({"track": "Dry", "output": "Singer Too"})).unwrap();
            e.execute("track.output", &json!({"track": "Side", "output": side})).unwrap();
            e.execute("mix.mute", &json!({"tracks": ["Dry"], "value": muted})).unwrap();
            e.execute("mix.headphone_mix", &json!({"tracks": ["Vox"], "output": "Singer"})).unwrap();
            let send = send(&e, "Vox", 0);
            assert!((send.level_db - level).abs() < 0.01 && !send.mute, "{side} {muted}: {send:?}");
        }
    }

    /// With one of two submixes of a track in the headphones already, the other joins beside it.
    #[test]
    fn a_submix_joins_beside_one_that_is_there() {
        let mut e = side_by_side();
        e.execute("mix.headphone_mix", &json!({"tracks": ["Dry"], "output": "Singer"})).unwrap();
        let r = e.execute("mix.headphone_mix", &json!({"tracks": ["Vox", "Dry", "Side"], "output": "Singer"})).unwrap();
        let (main, phones) = heard(&e);
        assert!(close(main, phones), "{main:?} {phones:?} {r}");
    }

    /// Ways that part and meet again on every bus are followed once, not once for each way through.
    #[test]
    fn many_busses_with_two_submixes_each_take_no_time() {
        let mut e = song();
        for i in 0..40 {
            let bus = e.execute("mix.new_bus", &json!({"name": format!("B{i}")})).map(|_| e.session().busses.last().unwrap().id).unwrap();
            let before: Vec<TrackId> = e.session().tracks.iter().rev().take(if i == 0 { 0 } else { 2 }).map(|t| t.id).collect();
            for t in before.into_iter().chain((i == 0).then(|| id(&e, "Vox"))) {
                e.session_mut().track_mut(t).unwrap().mixer.output = Route::Bus(bus);
            }
            for side in ["L", "R"] {
                e.execute("track.new", &json!({"name": format!("{side}{i}"), "kind": "aux"})).unwrap();
                let mixer = &mut e.session_mut().tracks.last_mut().unwrap().mixer;
                (mixer.input, mixer.volume_db) = (Route::Bus(bus), -6.0206);
            }
        }
        e.execute("mix.headphone_mix", &json!({"tracks": ["Vox"], "output": "Singer"})).unwrap();
        assert!(send(&e, "Vox", 0).level_db.abs() < 0.01, "{}", send(&e, "Vox", 0).level_db);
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

    /// The song with Bass in a folder called Drums, which it plays through.
    fn drums() -> Engine {
        let mut e = song();
        e.execute("track.new", &json!({"name": "Drums", "kind": "folder"})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": ["Bass"], "folder": "Drums"})).unwrap();
        e
    }

    /// A folder and a track in it, one after the other or together, never play the track twice.
    #[test]
    fn a_track_is_heard_once_beside_its_submix() {
        for picks in [&[&["Drums"][..], &["Bass"]][..], &[&["Bass"], &["Drums"]], &[&["Drums"], &["Drums", "Bass"]]] {
            let mut e = drums();
            e.execute("mix.headphone_mix", &json!({"tracks": picks[0], "output": "Singer"})).unwrap();
            let once = heard(&e).1;
            assert!(once[0] > 0.05, "{once:?}");
            let again = e.execute("mix.headphone_mix", &json!({"tracks": picks[1], "output": "Singer"}));
            let now = heard(&e).1;
            assert!(close(once, now), "{picks:?}: {once:?}, then {now:?}, {again:?}");
        }
    }

    /// With folders inside folders, the reason names the track that gets the send, not a folder that is left out too.
    #[test]
    fn a_folder_is_left_out_for_the_track_that_gets_the_send() {
        let mut e = drums();
        e.execute("track.new", &json!({"name": "Band", "kind": "folder"})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": ["Drums"], "folder": "Band"})).unwrap();
        let r = e.execute("mix.headphone_mix", &json!({"tracks": ["Band", "Drums", "Bass"], "output": "Singer"})).unwrap();
        assert_eq!(r["sends"].as_array().unwrap().len(), 1, "{r}");
        assert_eq!(r["sends"][0]["track"], json!(id(&e, "Bass")), "{r}");
        let out = r["left_out"].as_array().unwrap();
        assert_eq!(out.len(), 2, "{r}");
        assert!(out.iter().all(|l| l["why"].as_str().unwrap().contains("Bass")), "{r}");
    }

    /// A submix gives way only to a track that gets a send: not to one without a free slot, nor to a MIDI track with no
    /// instrument.
    #[test]
    fn a_submix_is_kept_when_its_track_gets_no_send() {
        let mut e = drums();
        e.execute("track.new", &json!({"name": "Notes", "kind": "midi"})).unwrap();
        e.execute("track.move_to_folder", &json!({"tracks": ["Notes"], "folder": "Drums"})).unwrap();
        e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
        for slot in 0..SEND_SLOTS {
            e.execute("mix.send", &json!({"track": "Bass", "slot": slot, "bus": "Verb"})).unwrap();
        }
        let r = e.execute("mix.headphone_mix", &json!({"tracks": ["Bass", "Notes", "Drums"], "output": "Singer"})).unwrap();
        assert_eq!(r["sends"][0]["track"], json!(id(&e, "Drums")), "{r}");
        let (main, phones) = heard(&e);
        assert!(phones[0] > 0.05 && phones[0] < main[0], "{main:?} {phones:?}");
    }

    /// A MIDI track with an instrument sounds like an instrument track, and gets its send.
    #[test]
    fn a_midi_track_with_an_instrument_joins() {
        let mut e = song();
        e.execute("track.new", &json!({"name": "Keys", "kind": "midi"})).unwrap();
        e.execute("mix.instrument", &json!({"track": "Keys", "plugin": "subtractive_synth"})).unwrap();
        let r = e.execute("mix.headphone_mix", &json!({"tracks": ["Vox", "Keys"], "output": "Singer"})).unwrap();
        assert_eq!(r["left_out"], json!([]));
    }

    /// What a VCA master's mute automation and the trim of a submix do in the main mix counts too.
    #[test]
    fn a_vcas_mute_automation_and_a_submixs_trim_count() {
        let mut e = drums();
        let (vox, folder) = (id(&e, "Vox"), id(&e, "Drums"));
        e.execute("track.new", &json!({"name": "All", "kind": "vca"})).unwrap();
        let all = id(&e, "All");
        e.execute("track.vca", &json!({"tracks": [vox.0], "vca": all.0})).unwrap();
        e.session_mut().track_mut(all).unwrap().lane_mut(&AutoParam::Mute).set_point(0, 1.0);
        e.session_mut().track_mut(folder).unwrap().mixer.trim_db = -6.0;
        e.execute("mix.headphone_mix", &json!({"tracks": ["Vox", "Bass"], "output": "Singer"})).unwrap();
        assert!(send(&e, "Vox", 0).mute, "the VCA mutes Vox at the playhead");
        assert!((send(&e, "Bass", 0).level_db + 6.0).abs() < 1e-3, "{}", send(&e, "Bass", 0).level_db);
    }

    /// Vox armed on its record level, -20 dB below its 0 dB play level, whose volume lane falls from 0 to -24 dB over the
    /// first second and is at -12 dB at the playhead.
    fn armed_vox() -> Engine {
        let mut e = song();
        let vox = id(&e, "Vox");
        let lane = e.session_mut().track_mut(vox).unwrap().lane_mut(&AutoParam::Volume);
        lane.set_point(0, 0.0);
        lane.set_point(48_000, -24.0);
        e.session_mut().edit.selection = soundcraft_time::Range::new(24_000, 24_000);
        e.execute("mix.record_arm", &json!({"track": vox.0, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": vox.0, "db": -20.0})).unwrap();
        assert_eq!(e.session().track(vox).unwrap().mixer.volume_db, 0.0, "the fader moved the record level only");
        e
    }

    fn vox_send_db(e: &mut Engine) -> f32 {
        e.execute("mix.headphone_mix", &json!({"tracks": ["Vox"], "output": "Singer", "reset": true})).unwrap();
        send(e, "Vox", 0).level_db
    }

    /// An armed track is heard at its record level, without its volume lane, and its send starts there.
    #[test]
    fn an_armed_track_starts_at_its_record_level() {
        let mut e = armed_vox();
        assert!((vox_send_db(&mut e) + 20.0).abs() < 1e-3, "{}", send(&e, "Vox", 0).level_db);
        e.execute("mix.mute", &json!({"tracks": ["Bass"], "value": true})).unwrap();
        let (main, phones) = heard(&e);
        assert!(main[0] > 0.005 && close(main, phones), "{main:?} {phones:?}");
    }

    #[test]
    fn with_linked_faders_an_armed_track_starts_at_its_play_level() {
        let mut e = armed_vox();
        assert!((vox_send_db(&mut e) + 20.0).abs() < 1e-3, "unlinked: the record level");
        e.set_link_record_play_faders(true);
        assert!((vox_send_db(&mut e) + 12.0).abs() < 1e-3, "linked: the play level's lane at the playhead, {}", send(&e, "Vox", 0).level_db);
    }

    #[test]
    fn a_disarmed_track_starts_at_its_play_level_and_lane() {
        let mut e = armed_vox();
        assert!((vox_send_db(&mut e) + 20.0).abs() < 1e-3, "armed: the record level");
        let vox = id(&e, "Vox");
        e.execute("mix.record_arm", &json!({"track": vox.0, "value": false})).unwrap();
        assert!((vox_send_db(&mut e) + 12.0).abs() < 1e-3, "disarmed: the lane at the playhead, {}", send(&e, "Vox", 0).level_db);
        e.session_mut().track_mut(vox).unwrap().automation.clear();
        assert!(vox_send_db(&mut e).abs() < 1e-3, "disarmed without a lane: the play level");
    }
}
