//! AFL/PFL listening ([`listen`]): what the listen bus taps, where it plays, and how it lines up.

use super::*;
use craft_audio::AudioBuffer;
use soundcraft_model::{Insert, OutputPath, SendSlot, SourceAudio, SourceId};

const BLOCK: usize = 512;

/// A mono track playing `level` throughout, panned to `pan`.
fn dc_track(s: &mut Session, level: f32, pan: f32) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let src = SourceId(1000 + t.0);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 48_000]] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(t).expect("track");
    tr.playlist_mut().expect("playlist").clips.push(Clip::audio(id, "dc", src, 0, 0, 48_000));
    tr.mixer.pan = vec![pan];
    t
}

/// A mono track with one sample of 1.0 at frame `at`.
fn impulse_track(s: &mut Session, at: usize) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let src = SourceId(2000 + t.0);
    let mut audio = vec![0.0; 16_384];
    audio[at] = 1.0;
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![audio] })));
    let id = s.new_clip_id();
    s.track_mut(t).expect("track").playlist_mut().expect("playlist").clips.push(Clip::audio(id, "imp", src, 0, 0, 16_384));
    t
}

/// A compressor that only delays: 5 ms of lookahead at a ratio of 1.
fn lookahead() -> Insert {
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    comp
}

/// The default session with a stereo "Phones" path on device channels 3-4, the AFL/PFL path, in `mode`.
fn phones_session(mode: &str) -> Session {
    let mut s = Session::default();
    s.outputs.push(OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Phones"));
    s.edit.solo_mode = mode.into();
    s
}

/// Renders `blocks` blocks from `pos` on a device of `channels`: the main mix's channels, then each device channel.
fn render(eng: &mut MixEngine, s: &Session, pos: usize, blocks: usize) -> (Vec<Vec<f32>>, Vec<Vec<f32>>) {
    let mut out = vec![vec![0.0f32; BLOCK]; main_channels(s)];
    let (mut main, mut physical) = (vec![Vec::new(); out.len()], vec![Vec::new(); eng.hardware_channels()]);
    for b in 0..blocks {
        eng.render(s, (pos + b * BLOCK) as i64, BLOCK, &mut out);
        for (dst, src) in main.iter_mut().zip(&out) {
            dst.extend_from_slice(&src[..BLOCK]);
        }
        for (dst, src) in physical.iter_mut().zip(eng.hardware_output()) {
            dst.extend_from_slice(&src[..BLOCK]);
        }
    }
    (main, physical)
}

fn device(channels: usize) -> MixEngine {
    let mut eng = MixEngine::new(48_000.0, BLOCK);
    eng.set_hardware_channels(channels);
    eng
}

/// The last sample of a channel: past every fade and glide.
fn settled(c: &[f32]) -> f32 {
    *c.last().expect("rendered")
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-4
}

/// Where the loudest sample of `c` is.
fn peak_at(c: &[f32]) -> usize {
    c.iter().enumerate().fold((0, 0.0f32), |(at, top), (i, x)| if x.abs() > top { (i, x.abs()) } else { (at, top) }).0
}

#[test]
fn afl_hears_a_solo_after_its_fader_and_pan_on_the_path_and_the_main_mix_plays_on() {
    let mut s = phones_session("afl");
    let a = dc_track(&mut s, 0.5, -1.0);
    dc_track(&mut s, 0.25, 0.0);
    s.track_mut(a).unwrap().mixer.volume_db = -6.0;
    let (unsoloed, _) = render(&mut device(4), &s, 0, 4);
    s.track_mut(a).unwrap().mixer.solo = true;
    let (main, physical) = render(&mut device(4), &s, 0, 4);
    assert_eq!(main, unsoloed, "the main mix keeps every track");
    let a_level = 0.5 * db_to_gain(-6.0);
    assert!(close(settled(&physical[2]), a_level), "left: {}", settled(&physical[2]));
    assert!(settled(&physical[3]).abs() < 1e-6, "panned hard left: {}", settled(&physical[3]));
    assert!(physical[..2].iter().flatten().all(|x| *x == 0.0), "nothing else is on the other channels");
}

#[test]
fn pfl_hears_a_solo_before_its_fader_with_a_neutral_pan() {
    let mut s = phones_session("pfl");
    let a = dc_track(&mut s, 0.5, -1.0);
    dc_track(&mut s, 0.25, 0.0);
    let tr = s.track_mut(a).unwrap();
    (tr.mixer.volume_db, tr.mixer.solo) = (-20.0, true);
    let (_, physical) = render(&mut device(4), &s, 0, 4);
    let centre = 0.5 * gains(0.0, PanLaw::Minus3).0;
    assert!(close(settled(&physical[2]), centre) && close(settled(&physical[3]), centre), "{} {}", settled(&physical[2]), settled(&physical[3]));

    // A stereo track keeps its sides apart, with no sum of the two into each.
    let mut s = phones_session("pfl");
    let st = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let src = SourceId(77);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 8192], vec![0.25; 8192]] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(st).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "st", src, 0, 0, 8192));
    (tr.mixer.volume_db, tr.mixer.pan, tr.mixer.solo) = (-20.0, vec![0.3, 0.3], true);
    let (_, physical) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&physical[2]), 0.5) && close(settled(&physical[3]), 0.25), "{} {}", settled(&physical[2]), settled(&physical[3]));
}

#[test]
fn a_muted_track_is_heard_in_pfl_and_silent_in_afl() {
    for (mode, heard) in [("pfl", true), ("afl", false)] {
        let mut s = phones_session(mode);
        let a = dc_track(&mut s, 0.5, 0.0);
        let tr = s.track_mut(a).unwrap();
        (tr.mixer.mute, tr.mixer.solo) = (true, true);
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        assert_eq!(settled(&physical[2]).abs() > 0.1, heard, "{mode}: {}", settled(&physical[2]));
    }
}

#[test]
fn afl_and_pfl_levels_each_scale_only_their_own_mode() {
    let level = |mode: &str, afl: Option<f64>, pfl: Option<f64>| {
        let mut s = phones_session(mode);
        let a = dc_track(&mut s, 0.5, 0.0);
        s.track_mut(a).unwrap().mixer.solo = true;
        for (key, db) in [(AFL_LEVEL_KEY, afl), (PFL_LEVEL_KEY, pfl)] {
            if let Some(db) = db {
                s.edit.values.insert(key.into(), db);
            }
        }
        settled(&render(&mut device(4), &s, 0, 4).1[2])
    };
    for mode in ["afl", "pfl"] {
        let unity = level(mode, None, None);
        let (own, other) = if mode == "afl" { (level(mode, Some(-10.0), Some(-3.0)), -10.0) } else { (level(mode, Some(-10.0), Some(-3.0)), -3.0) };
        assert!(close(own / unity, db_to_gain(other)), "{mode}: {own} / {unity}");
    }
}

#[test]
fn on_the_main_path_a_solo_replaces_the_main_mix_and_crossfades_back() {
    let mut s = phones_session("afl");
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=out 1-2"));
    let a = dc_track(&mut s, 0.5, -1.0);
    dc_track(&mut s, 0.25, 0.0);
    let mut eng = device(4);
    let (full, _) = render(&mut eng, &s, 0, 2);
    s.track_mut(a).unwrap().mixer.solo = true;
    let (soloed, _) = render(&mut eng, &s, 2 * BLOCK, 4);
    assert!(close(settled(&soloed[0]), 0.5) && settled(&soloed[1]).abs() < 1e-6, "A only: {} {}", settled(&soloed[0]), settled(&soloed[1]));
    s.track_mut(a).unwrap().mixer.solo = false;
    let (back, _) = render(&mut eng, &s, 6 * BLOCK, 4);
    assert!(close(settled(&back[1]), settled(&full[1])), "the full mix is back");
    // Both switches cross over many samples: no step bigger than a small part of B's level.
    let joined: Vec<f32> = full[1].iter().chain(&soloed[1]).chain(&back[1]).copied().collect();
    let step = joined.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step < 0.25 * 0.71 / 50.0, "a click of {step}");
}

#[test]
fn a_path_that_overlaps_the_main_channels_mutes_the_whole_main_mix_while_listening() {
    let mut s = phones_session("afl");
    s.outputs[1].first_channel = 1;
    let a = dc_track(&mut s, 0.5, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let (main, physical) = render(&mut device(4), &s, 0, 4);
    assert!(main.iter().all(|c| settled(c).abs() < 1e-6), "the main mix is muted");
    assert!(settled(&physical[1]) > 0.1 && settled(&physical[2]) > 0.1, "the solo plays on the path");
}

#[test]
fn a_stored_listen_mode_without_a_path_solos_in_place() {
    let mut s = Session::default();
    s.edit.solo_mode = "afl".into();
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let (afl, _) = render(&mut device(4), &s, 0, 4);
    s.edit.solo_mode = "sip".into();
    let (sip, _) = render(&mut device(4), &s, 0, 4);
    assert_eq!(afl, sip);
    assert!(close(settled(&sip[0]), 0.5 * gains(0.0, PanLaw::Minus3).0), "only A: {}", settled(&sip[0]));
}

#[test]
fn the_listen_bus_lines_up_with_the_main_mix_behind_latent_inserts() {
    let mut s = phones_session("afl");
    let late = impulse_track(&mut s, 3000);
    let plain = impulse_track(&mut s, 3000);
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead());
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    for t in [late, plain] {
        s.track_mut(t).unwrap().mixer.solo = true;
    }
    let (main, physical) = render(&mut device(4), &s, 0, 16);
    let at = peak_at(&main[0]);
    assert!(at > 3000, "the main mix waits for the inserts: {at}");
    assert_eq!(peak_at(&physical[2]), at, "the bus waits as the main mix does");
    // Both impulses land on one sample: an impulse a step away from the other would leave a second peak.
    let second = physical[2].iter().enumerate().filter(|(i, _)| *i != at).fold(0.0f32, |m, (_, x)| m.max(x.abs()));
    assert!(second < 0.05 * physical[2][at].abs(), "{second}");
}

#[test]
fn an_aux_return_and_its_source_are_in_step_on_the_listen_bus() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let bus = s.add_bus("Verb", ChannelFormat::Stereo);
        let src = impulse_track(&mut s, 3000);
        let late = impulse_track(&mut s, 5000);
        s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead());
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
        // A slower aux, which the others line up with: each aux's pre-fader signal has to wait as its output does.
        let slow = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(slow).unwrap().mixer.inserts[..2].fill(Some(lookahead()));
        let tr = s.track_mut(src).unwrap();
        tr.mixer.output = Route::Bus(bus);
        tr.mixer.sends[0] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Main) });
        tr.mixer.solo = true;
        let tr = s.track_mut(aux).unwrap();
        (tr.mixer.input, tr.mixer.solo) = (Route::Bus(bus), true);
        let (main, physical) = render(&mut device(4), &s, 0, 16);
        // The source alone (its send to the main mix) and the return land on the main mix's frame.
        let on_main = peak_at(&main[0][..4500]);
        assert_eq!(peak_at(&physical[2][..4500]), on_main, "{mode}");
        let second = physical[2][..4500].iter().enumerate().filter(|(i, _)| *i != on_main).fold(0.0f32, |m, (_, x)| m.max(x.abs()));
        assert!(second < 0.05, "{mode}: the return and its source apart, {second}");
    }
}

#[test]
fn a_monitored_input_is_not_delayed_on_the_listen_bus() {
    let mut s = phones_session("afl");
    let late = dc_track(&mut s, 0.0, 0.0);
    s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead());
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(lookahead());
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let tr = s.track_mut(live).unwrap();
    (tr.mixer.input, tr.mixer.input_monitor, tr.mixer.solo) = (Route::Hardware("In 1".into()), true, true);
    let mut eng = device(4);
    let mut input = vec![0.0; BLOCK];
    input[100] = 1.0;
    let mut out = vec![vec![0.0; BLOCK]; 2];
    for b in 0..4 {
        eng.input = vec![if b == 3 { input.clone() } else { vec![0.0; BLOCK] }];
        eng.render(&s, (b * BLOCK) as i64, BLOCK, &mut out);
    }
    assert_eq!(peak_at(&out[0]), 100, "the main mix hears it at once");
    assert_eq!(peak_at(&eng.hardware_output()[2][..BLOCK]), 100, "and so does the listen bus");
}

#[test]
fn a_solo_switched_on_and_off_on_a_separate_path_fades() {
    let mut s = phones_session("pfl");
    let a = dc_track(&mut s, 0.5, 0.0);
    let mut eng = device(4);
    let mut path = Vec::new();
    for solo in [false, true, false] {
        s.track_mut(a).unwrap().mixer.solo = solo;
        path.extend(render(&mut eng, &s, path.len(), 2).1[2].iter().copied());
    }
    assert!(path[3 * BLOCK] > 0.3, "heard while soloed");
    let step = path.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step < 0.35 / 50.0, "a click of {step}");
}

#[test]
fn listened_solos_shade_no_mute_key() {
    let mut s = phones_session("afl");
    let a = dc_track(&mut s, 0.5, 0.0);
    let b = dc_track(&mut s, 0.5, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let other = s.track(b).unwrap();
    assert!(solo_mutes(&s, other), "the solo would mute it in place");
    assert!(!solo_shades(&s, other), "but it plays on in AFL");
    s.edit.solo_mode = "sip".into();
    assert!(solo_shades(&s, s.track(b).unwrap()));
}

#[test]
fn a_bounce_in_afl_mode_is_the_full_mix() {
    let mut s = phones_session("afl");
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.3);
    let range = Range::new(0, 4096);
    let unsoloed = render_range(&s, range, 1024);
    s.track_mut(a).unwrap().mixer.solo = true;
    assert_eq!(render_range(&s, range, 1024), unsoloed);
}

#[test]
fn a_path_the_device_lacks_plays_nothing_and_leaves_the_main_mix() {
    let mut s = phones_session("afl");
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    let (full, _) = render(&mut device(2), &s, 0, 4);
    s.track_mut(a).unwrap().mixer.solo = true;
    let mut eng = device(2);
    let (main, physical) = render(&mut eng, &s, 0, 4);
    assert_eq!(main, full);
    assert!(physical.iter().flatten().all(|x| *x == 0.0));
}

/// An aux added during playback comes with the room its PFL alignment needs: the audio thread makes none.
#[test]
fn an_aux_added_during_playback_brings_its_listen_line_along() {
    let mut s = phones_session("pfl");
    dc_track(&mut s, 0.5, 0.0);
    let mut with_aux = s.clone();
    let aux = with_aux.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let mut eng = device(4);
    eng.set_external_instances(true);
    let mut maker = PartsMaker::default();
    let mut out = vec![vec![0.0; BLOCK]; 2];
    for block in 0..8 {
        let now = if block < 4 { &s } else { &with_aux };
        if [0, 4].contains(&block) {
            let (parts, next) = maker.parts(now, 48_000.0, BLOCK, &[], &[]).expect("parts");
            assert!(eng.offer(parts).is_none());
            maker = next;
        }
        eng.render(now, (block * BLOCK) as i64, BLOCK, &mut out);
        eng.take_offered(&mut offers());
    }
    assert!(eng.strips[&aux].listen_align.has_room(2));
    assert_eq!(eng.parts_made_here(), 0);
}

/// Leaving AFL while a solo is listened fades the solo out and brings the main mix back, on the
/// main path and on a path of its own, with latency or none.
#[test]
fn leaving_afl_fades_the_solo_out_and_the_main_mix_back() {
    for (path, latent) in [("Out 1-2", false), ("Out 1-2", true), ("Phones", false), ("Phones", true)] {
        let mut s = phones_session("afl");
        s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
        s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}={path}"));
        let a = dc_track(&mut s, 0.5, -1.0);
        dc_track(&mut s, 0.25, 0.0);
        if latent {
            let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
            s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
        }
        s.track_mut(a).unwrap().mixer.solo = true;
        let mut eng = device(4);
        let (main1, phys1) = render(&mut eng, &s, 0, 4);
        s.edit.solo_mode = "sip".into();
        s.track_mut(a).unwrap().mixer.solo = false;
        let (main2, phys2) = render(&mut eng, &s, 4 * BLOCK, 4);
        assert!(settled(&main2[1]) > 0.1, "{path}: the full mix is back");
        assert!(settled(&phys2[2]).abs() < 1e-6, "{path}: the solo is gone");
        let channels = [(&main1[0], &main2[0]), (&main1[1], &main2[1]), (&phys1[2], &phys2[2])];
        for (c, (before, after)) in channels.into_iter().enumerate() {
            let joined: Vec<f32> = before.iter().chain(after.iter()).copied().collect();
            // Skip the start, where a latent master begins from silence.
            let step = joined[2 * BLOCK..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
            assert!(step < 0.7 / 50.0, "{path} latent {latent} channel {c}: a click of {step}");
        }
    }
}

/// A latent aux and master: the main mix's mute keeps step with what it mutes. Soloing an aux
/// replaces the main mix without a doubled or missing return, and a locate while a solo is
/// listened lets no monitored input through before the mute is back.
#[test]
fn the_main_mix_mute_keeps_step_behind_latent_inserts() {
    let mut s = phones_session("afl");
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let x = dc_track(&mut s, 0.5, 0.0);
    // The return is on the left only, so the right side tells what else comes through.
    s.track_mut(x).unwrap().mixer.sends[0] = Some(SendSlot { level_db: 0.0, pan: -1.0, ..SendSlot::new(Route::Bus(bus)) });
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let tr = s.track_mut(aux).unwrap();
    (tr.mixer.input, tr.mixer.inserts[0]) = (Route::Bus(bus), Some(lookahead()));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    let mut eng = device(4);
    let (before, _) = render(&mut eng, &s, 0, 6);
    s.track_mut(aux).unwrap().mixer.solo = true;
    let (soloed, _) = render(&mut eng, &s, 6 * BLOCK, 6);
    let joined: Vec<f32> = before[0][3 * BLOCK..].iter().chain(&soloed[0]).copied().collect();
    let step = joined.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step < 0.36 / 50.0, "a step of {step}");
    // Never more than the full mix (a doubled return), never below the return alone (a dropout).
    let (full, alone) = (settled(&before[0]), settled(&soloed[0]));
    assert!(joined.iter().all(|x| *x <= full + 1e-3 && *x >= alone - 1e-3), "the return doubled or dropped out: {full} {alone}");

    // A monitored input skips the aux returns' wait; after a locate it must not reach the main mix
    // a soloed track (left only) has replaced.
    let tr = s.track_mut(x).unwrap();
    (tr.mixer.pan, tr.mixer.solo) = (vec![-1.0], true);
    s.track_mut(aux).unwrap().mixer.solo = false;
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let tr = s.track_mut(live).unwrap();
    (tr.mixer.input, tr.mixer.input_monitor, tr.mixer.pan) = (Route::Hardware("In 1".into()), true, vec![1.0]);
    eng.input = vec![vec![0.5; BLOCK]];
    render(&mut eng, &s, 12 * BLOCK, 4);
    eng.reset();
    let (after, _) = render(&mut eng, &s, 30 * BLOCK, 4);
    let leak = after[1].iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(leak < 1e-3, "the input came through on the right: {leak}");
}

/// A soloed routing folder is heard once: its output, not again the soloed track routed into it. A
/// folder that only holds tracks is heard through them.
#[test]
fn a_soloed_folder_is_heard_once() {
    let mut s = phones_session("afl");
    let bus = s.add_bus("Drums", ChannelFormat::Stereo);
    let member = dc_track(&mut s, 0.5, 0.0);
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
    s.track_mut(folder).unwrap().mixer.input = Route::Bus(bus);
    let m = s.track_mut(member).unwrap();
    (m.mixer.output, m.folder) = (Route::Bus(bus), Some(folder));
    s.track_mut(folder).unwrap().mixer.solo = true;
    let (_, folder_only) = render(&mut device(4), &s, 0, 4);
    assert!(settled(&folder_only[2]) > 0.1, "the folder's output is heard");
    s.track_mut(member).unwrap().mixer.solo = true;
    let (_, both) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&both[2]), settled(&folder_only[2])), "not twice: {} {}", settled(&both[2]), settled(&folder_only[2]));

    // A soloed folder that holds a routing folder (not soloed itself) with its member: heard once.
    let mut s = phones_session("afl");
    let bus = s.add_bus("Drums", ChannelFormat::Stereo);
    let member = dc_track(&mut s, 0.5, 0.0);
    let routing = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
    let holder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
    s.track_mut(routing).unwrap().mixer.input = Route::Bus(bus);
    s.track_mut(routing).unwrap().folder = Some(holder);
    let m = s.track_mut(member).unwrap();
    (m.mixer.output, m.folder) = (Route::Bus(bus), Some(routing));
    s.track_mut(holder).unwrap().mixer.solo = true;
    let (_, nested) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&nested[2]), settled(&folder_only[2])), "nested, not twice: {}", settled(&nested[2]));

    // A folder that holds a track without routing it: soloing it listens to the track.
    let mut s = phones_session("afl");
    let member = dc_track(&mut s, 0.5, 0.0);
    let holder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
    s.track_mut(member).unwrap().folder = Some(holder);
    s.track_mut(holder).unwrap().mixer.solo = true;
    let (_, held) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&held[2]), 0.5 * gains(0.0, PanLaw::Minus3).0), "{}", settled(&held[2]));
}

/// A MIDI track passes no audio: soloed in AFL on the main path, it neither plays there nor
/// takes the main mix away. An instrument track's audio is heard.
#[test]
fn a_soloed_midi_or_video_track_neither_plays_nor_mutes_the_main_mix() {
    let mut s = phones_session("afl");
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
    dc_track(&mut s, 0.5, 0.0);
    let s = s;
    for kind in [TrackKind::Midi, TrackKind::Video] {
        let mut s = s.clone();
        let silent = s.add_track(kind, ChannelFormat::Stereo, None);
        let (full, _) = render(&mut device(4), &s, 0, 4);
        s.track_mut(silent).unwrap().mixer.solo = true;
        let (soloed, _) = render(&mut device(4), &s, 0, 4);
        assert_eq!(soloed, full, "{kind:?}");
    }
}

/// A folder on a hardware input plays that input: soloed, it is heard.
#[test]
fn a_soloed_folder_on_an_input_is_heard() {
    let mut s = phones_session("afl");
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Mono, None);
    let f = s.track_mut(folder).unwrap();
    (f.mixer.input, f.mixer.solo) = (Route::Hardware("In 1".into()), true);
    let mut eng = device(4);
    eng.input = vec![vec![0.5; BLOCK]];
    let (_, physical) = render(&mut eng, &s, 0, 4);
    assert!(settled(&physical[2]) > 0.1, "{}", settled(&physical[2]));
}

/// With the session's LFE low-pass on, a surround panner's LFE send reaches the path's LFE channel
/// filtered, as it reaches the main mix's.
#[test]
fn the_lfe_send_on_a_surround_path_passes_the_low_pass() {
    let lfe_rms = |hz: Option<f64>| {
        let mut s = phones_session("afl");
        s.outputs[1] = OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Surround51 };
        if let Some(hz) = hz {
            s.edit.values.insert(LFE_LOWPASS_KEY.into(), hz);
        }
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let src = SourceId(88);
        let tone: Vec<f32> = (0..48_000).map(|i| 0.5 * (i as f32 * 2.0 * std::f32::consts::PI * 4000.0 / 48_000.0).sin()).collect();
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
        let id = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", src, 0, 0, 48_000));
        tr.mixer.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() });
        tr.mixer.solo = true;
        let (_, physical) = render(&mut device(8), &s, 0, 8);
        let lfe = &physical[2 + 3][4 * BLOCK..];
        (lfe.iter().map(|x| x * x).sum::<f32>() / lfe.len() as f32).sqrt()
    };
    let (open, filtered) = (lfe_rms(None), lfe_rms(Some(80.0)));
    assert!(open > 0.05, "the send reaches the LFE: {open}");
    assert!(filtered < open / 30.0, "a 4 kHz tone through an 80 Hz low-pass: {filtered} against {open}");
}

/// With delay compensation off the master faders' inserts still delay the main mix: the bus waits
/// as long, so it is not ahead.
#[test]
fn with_delay_compensation_off_the_bus_is_not_ahead_of_the_main_mix() {
    let mut s = phones_session("afl");
    s.edit.delay_compensation = false;
    let t = impulse_track(&mut s, 3000);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    s.track_mut(t).unwrap().mixer.solo = true;
    let (main, physical) = render(&mut device(4), &s, 0, 16);
    assert!(peak_at(&main[0]) > 3000, "the master insert delays the main mix");
    assert_eq!(peak_at(&physical[2]), peak_at(&main[0]));
}

/// With delay compensation off, a bypassed master insert delays nothing: the bus doesn't wait for it.
#[test]
fn with_delay_compensation_off_a_bypassed_master_insert_holds_nothing_back() {
    let mut s = phones_session("afl");
    s.edit.delay_compensation = false;
    let t = impulse_track(&mut s, 3000);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
    s.track_mut(t).unwrap().mixer.solo = true;
    // It plays first, so it reports its latency, and is bypassed before the impulse.
    let mut eng = device(4);
    let (mut main, mut physical) = render(&mut eng, &s, 0, 2);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(Insert { bypass: true, ..lookahead() });
    let (more_main, more_physical) = render(&mut eng, &s, 2 * BLOCK, 14);
    main[0].extend_from_slice(&more_main[0]);
    physical[2].extend_from_slice(&more_physical[2]);
    assert_eq!(peak_at(&main[0]), 3000, "the bypassed insert delays the main mix by nothing");
    assert_eq!(peak_at(&physical[2]), 3000);
}

/// An output path fits a device while it is at most [`MAX_CHANNELS`] wide and ends within the
/// device's channels, up to [`MAX_HARDWARE_CHANNELS`]: at each limit it fits, one past it does not.
#[test]
fn an_output_path_fits_up_to_the_width_and_device_limits() {
    let path = |first: u16, format: ChannelFormat| OutputPath { name: "P".into(), first_channel: first, format };
    // 16 channels wide fits a 16-channel device, not a 15-channel one; a wider format never fits.
    assert!(output_path_fits(&path(0, ChannelFormat::Atmos916), 16));
    assert!(!output_path_fits(&path(0, ChannelFormat::Atmos916), 15));
    assert!(ChannelFormat::Ambisonics(4).channels() > MAX_CHANNELS);
    assert!(!output_path_fits(&path(0, ChannelFormat::Ambisonics(4)), MAX_HARDWARE_CHANNELS));
    // Ending on device channel 1024 fits; one past does not, however many the device has.
    let last = (MAX_HARDWARE_CHANNELS - 2) as u16;
    assert!(output_path_fits(&path(last, ChannelFormat::Stereo), MAX_HARDWARE_CHANNELS));
    assert!(!output_path_fits(&path(last + 1, ChannelFormat::Stereo), 4 * MAX_HARDWARE_CHANNELS));
    assert!(output_path_fits(&path(last, ChannelFormat::Stereo), 4 * MAX_HARDWARE_CHANNELS));
}

/// Switching between AFL and PFL with a solo held (it stays soloed, R25) crosses from the one tap to
/// the other: the fader's level is not a step on the path.
#[test]
fn switching_between_afl_and_pfl_with_a_solo_held_crossfades_the_taps() {
    let mut s = phones_session("pfl");
    let a = dc_track(&mut s, 0.5, 0.0);
    let tr = s.track_mut(a).unwrap();
    (tr.mixer.volume_db, tr.mixer.solo) = (-20.0, true);
    let mut eng = device(4);
    let (_, pfl) = render(&mut eng, &s, 0, 4);
    s.edit.solo_mode = "afl".into();
    let (_, afl) = render(&mut eng, &s, 4 * BLOCK, 4);
    s.edit.solo_mode = "pfl".into();
    let (_, back) = render(&mut eng, &s, 8 * BLOCK, 4);
    let joined: Vec<f32> = pfl[2].iter().chain(&afl[2]).chain(&back[2]).copied().collect();
    assert!(settled(&afl[2]) < settled(&pfl[2]) / 5.0, "AFL hears the fader");
    let step = joined[BLOCK..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step < 0.36 / 50.0, "a click of {step}");
}
