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
    // 16 channels wide fits a 16-channel device, not a 15-channel one; the widest format, 64 channels of
    // 7th-order Ambisonics, fits 64.
    assert!(output_path_fits(&path(0, ChannelFormat::Atmos916), 16));
    assert!(!output_path_fits(&path(0, ChannelFormat::Atmos916), 15));
    assert_eq!(ChannelFormat::Ambisonics(7).channels(), MAX_CHANNELS);
    assert!(output_path_fits(&path(0, ChannelFormat::Ambisonics(7)), MAX_CHANNELS));
    assert!(!output_path_fits(&path(0, ChannelFormat::Ambisonics(7)), MAX_CHANNELS - 1));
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

/// A switch into or out of Solo In Place fades the tracks whose solo mute it changes: back in over
/// ~8 ms (not before ~3 ms), out over ~3 ms, with no step, and the soloed track stays as it is. A
/// path taken away while listening goes back to Solo In Place the same way.
#[test]
fn a_switch_of_solo_mode_fades_the_tracks_it_mutes_or_brings_back() {
    let sr = 48_000.0f32;
    // The first frame from which `c` stays within a hair of `level`, counted from `from`.
    let settles = |c: &[f32], from: usize, level: f32| from + c[from..].iter().rposition(|x| (x - level).abs() > 1e-4).map_or(0, |i| i + 1);
    let biggest_step = |c: &[f32]| c.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    for leave in ["sip", "none"] {
        let mut s = phones_session("sip");
        let a = dc_track(&mut s, 0.5, -1.0);
        dc_track(&mut s, 0.25, 1.0);
        s.track_mut(a).unwrap().mixer.solo = true;
        let mut eng = device(4);
        let (sip, _) = render(&mut eng, &s, 0, 2);
        // In SIP, B (right) is muted.
        assert!(settled(&sip[1]).abs() < 1e-6);
        s.edit.solo_mode = "afl".into();
        let (afl, _) = render(&mut eng, &s, 2 * BLOCK, 4);
        let back = settles(&afl[1], 0, 0.25 * gains(1.0, PanLaw::Minus3).1);
        assert!(back as f32 > sr * 0.003 && back as f32 <= sr * 0.008 + 1.0, "{leave}: B back after {back} frames");
        assert!(biggest_step(&afl[1]) < 0.25 / 100.0, "{leave}: B steps by {}", biggest_step(&afl[1]));
        if leave == "sip" {
            s.edit.solo_mode = "sip".into();
        } else {
            s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
        }
        let (out, _) = render(&mut eng, &s, 6 * BLOCK, 4);
        let gone = settles(&out[1], 0, 0.0);
        assert!(gone as f32 <= sr * 0.003 + 1.0, "{leave}: B gone after {gone} frames");
        assert!(biggest_step(&out[1]) < 0.25 / 40.0, "{leave}: B steps by {}", biggest_step(&out[1]));
        // A, soloed throughout, never moves.
        let left: Vec<f32> = sip[0].iter().chain(&afl[0]).chain(&out[0]).copied().collect();
        assert!(left[BLOCK..].iter().all(|x| (x - 0.5).abs() < 1e-6), "{leave}: A dipped");
    }
}

/// PFL's mono-to-stereo law stays -3 dB whatever the session's pan law; AFL follows the session's
/// law, from the very next block after it changes.
#[test]
fn pfl_keeps_its_minus_3_db_centre_and_afl_follows_the_pan_law_at_once() {
    for mode in ["pfl", "afl"] {
        let mut s = phones_session(mode);
        let a = dc_track(&mut s, 0.5, 0.0);
        s.track_mut(a).unwrap().mixer.solo = true;
        let mut eng = device(4);
        let (_, before) = render(&mut eng, &s, 0, 4);
        eng.pan_law = PanLaw::Minus6;
        let (_, after) = render(&mut eng, &s, 4 * BLOCK, 4);
        let minus3 = 0.5 * gains(0.0, PanLaw::Minus3).0;
        assert!(close(settled(&before[2]), minus3), "{mode}");
        let want = if mode == "pfl" { minus3 } else { 0.5 * gains(0.0, PanLaw::Minus6).0 };
        // A block after the change, past any fade: the law in force.
        assert!(close(after[2][BLOCK + 300], want), "{mode}: {} against {want}", after[2][BLOCK + 300]);
    }
}

/// Into a mono AFL/PFL path a source is the sum of its stereo pan outputs at unity: a mono track in
/// the middle comes out 3 dB over one of its sides, one panned hard left at its own level, each
/// channel of a stereo track at its own level; PFL's middle the same.
#[test]
fn a_mono_path_hears_the_sum_of_the_stereo_pan_at_unity() {
    let side = 0.5 * gains(0.0, PanLaw::Minus3).0;
    for (mode, pan, want) in [("afl", 0.0, 2.0 * side), ("afl", -1.0, 0.5), ("pfl", -1.0, 2.0 * side)] {
        let mut s = phones_session(mode);
        s.outputs[1].format = ChannelFormat::Mono;
        let a = dc_track(&mut s, 0.5, pan);
        s.track_mut(a).unwrap().mixer.solo = true;
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        assert!(close(settled(&physical[2]), want), "{mode} pan {pan}: {} against {want}", settled(&physical[2]));
        assert!(physical[3].iter().all(|x| *x == 0.0), "a mono path has one channel");
    }
    let mut s = phones_session("afl");
    s.outputs[1].format = ChannelFormat::Mono;
    let st = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let src = SourceId(78);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 8192], vec![0.0; 8192]] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(st).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "st", src, 0, 0, 8192));
    tr.mixer.solo = true;
    let (_, physical) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&physical[2]), 0.5), "a stereo track's left at unity: {}", settled(&physical[2]));
}

/// A track that plays into nothing (no output, or one to a bus that isn't there, and no send) is
/// not heard in AFL or PFL, and doesn't take the main mix's place; with a send it is, dry.
#[test]
fn a_track_that_feeds_nothing_is_not_listened() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
        s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
        let a = dc_track(&mut s, 0.5, 0.0);
        let b = dc_track(&mut s, 0.25, 0.0);
        let (full, _) = render(&mut device(4), &s, 0, 4);
        s.track_mut(a).unwrap().mixer.output = Route::None;
        s.track_mut(a).unwrap().mixer.solo = true;
        let (alone, _) = render(&mut device(4), &s, 0, 4);
        let plain = full[0].last().unwrap() - 0.5 * gains(0.0, PanLaw::Minus3).0;
        assert!(close(settled(&alone[0]), plain), "{mode}: the main mix as it is, B only: {}", settled(&alone[0]));
        s.track_mut(a).unwrap().mixer.output = Route::Bus(soundcraft_model::BusId(999));
        let (missing, _) = render(&mut device(4), &s, 0, 4);
        assert!(close(settled(&missing[0]), plain), "{mode}: a bus that isn't there");
        // Soloed with another track: that one alone.
        s.track_mut(b).unwrap().mixer.solo = true;
        let (with_b, _) = render(&mut device(4), &s, 0, 4);
        assert!(close(settled(&with_b[0]), 0.25 * gains(0.0, PanLaw::Minus3).0), "{mode}: B alone");
        // With a send it plays into something: heard, dry.
        let bus = s.add_bus("Fx", ChannelFormat::Stereo);
        s.track_mut(a).unwrap().mixer.output = Route::None;
        s.track_mut(a).unwrap().mixer.sends[0] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(bus)) });
        s.track_mut(b).unwrap().mixer.solo = false;
        let (sent, _) = render(&mut device(4), &s, 0, 4);
        assert!(close(settled(&sent[0]), 0.5 * gains(0.0, PanLaw::Minus3).0), "{mode}: dry with a send: {}", settled(&sent[0]));
    }
}

/// A mono AFL path on the main path's second channel: the whole main mix goes, its first channel
/// silent, and the second carries the listened track only, at the mono sum.
#[test]
fn a_mono_path_on_one_main_channel_mutes_the_whole_main_mix() {
    let mut s = phones_session("afl");
    s.outputs[1] = OutputPath { name: "Phones".into(), first_channel: 1, format: ChannelFormat::Mono };
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let (main, physical) = render(&mut device(4), &s, 0, 4);
    assert!(main.iter().all(|c| settled(c).abs() < 1e-6), "the main mix is muted, both sides");
    assert!(close(settled(&physical[1]), 2.0 * 0.5 * gains(0.0, PanLaw::Minus3).0), "A only, summed: {}", settled(&physical[1]));
    assert!(settled(&physical[0]).abs() < 1e-6);
}

/// A member soloed inside an unsoloed routing folder is heard on its own, before the folder's fader;
/// a VCA soloed over members in that folder listens to each of them the same way; AFL hears the
/// VCA's level on a member, PFL doesn't.
#[test]
fn members_and_vca_solos_inside_a_routing_folder() {
    let setup = |mode: &str| {
        let mut s = phones_session(mode);
        let bus = s.add_bus("Rf", ChannelFormat::Stereo);
        let a = dc_track(&mut s, 0.5, 0.0);
        let b = dc_track(&mut s, 0.25, 0.0);
        let rf = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let f = s.track_mut(rf).unwrap();
        (f.mixer.input, f.mixer.volume_db) = (Route::Bus(bus), -5.9);
        let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, None);
        for t in [a, b] {
            let m = s.track_mut(t).unwrap();
            (m.mixer.output, m.folder, m.mixer.vca) = (Route::Bus(bus), Some(rf), Some(vca.0));
        }
        (s, a, vca)
    };
    let centre = gains(0.0, PanLaw::Minus3).0;
    let (mut s, a, _) = setup("afl");
    s.track_mut(a).unwrap().mixer.solo = true;
    let (_, member) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&member[2]), 0.5 * centre), "A at its own level, B absent: {}", settled(&member[2]));
    let (mut s, _, vca) = setup("afl");
    s.track_mut(vca).unwrap().mixer.solo = true;
    let (_, both) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&both[2]), 0.75 * centre), "both members, own levels: {}", settled(&both[2]));
    for (mode, want) in [("afl", 0.5 * centre * db_to_gain(-10.5)), ("pfl", 0.5 * centre)] {
        let (mut s, a, vca) = setup(mode);
        s.track_mut(vca).unwrap().mixer.volume_db = -10.5;
        s.track_mut(a).unwrap().mixer.solo = true;
        let (_, got) = render(&mut device(4), &s, 0, 4);
        assert!(close(settled(&got[2]), want), "{mode}: {} against {want}", settled(&got[2]));
    }
}

/// On the main path, a master fader scales the main mix but not the listened tracks that take its place.
#[test]
fn a_master_fader_does_not_scale_the_listened_tracks_on_the_main_path() {
    let mut s = phones_session("afl");
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.volume_db = -10.5;
    let centre = gains(0.0, PanLaw::Minus3).0;
    let (plain, _) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&plain[0]), 0.75 * centre * db_to_gain(-10.5)), "the main mix is scaled");
    s.track_mut(a).unwrap().mixer.solo = true;
    let (soloed, _) = render(&mut device(4), &s, 0, 4);
    assert!(close(settled(&soloed[0]), 0.5 * centre), "A unscaled: {}", settled(&soloed[0]));
}

/// Moving the AFL/PFL path while a solo is heard (to other channels, onto the main path, away)
/// fades the listened track out where it was and in where it goes: no step on any channel.
#[test]
fn moving_the_path_while_listening_crosses_over() {
    let mut s = phones_session("afl");
    s.outputs.push(OutputPath { name: "Far".into(), first_channel: 4, format: ChannelFormat::Stereo });
    let tone: Vec<f32> = (0..200_000).map(|i| 0.4 * (i as f32 * 2.0 * std::f32::consts::PI * 50.0 / 48_000.0).sin()).collect();
    s.pool.insert(SourceId(62), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(62), 0, 0, 200_000));
    tr.mixer.solo = true;
    let mut eng = device(8);
    let mut out = vec![vec![0.0; BLOCK]; 2];
    let mut channels = vec![Vec::new(); 8];
    let mut pos = 0i64;
    let mut play = |s: &Session, blocks: usize, eng: &mut MixEngine, channels: &mut Vec<Vec<f32>>| {
        for _ in 0..blocks {
            eng.render(s, pos, 100, &mut out);
            pos += 100;
            for (c, dst) in channels.iter_mut().enumerate() {
                let src = if c < 2 { &out[c] } else { &eng.hardware_output()[c] };
                // The main mix sits on channels 1-2.
                let v: Vec<f32> =
                    if c < 2 { src[..100].iter().zip(&eng.hardware_output()[c][..100]).map(|(a, b)| a + b).collect() } else { src[..100].to_vec() };
                dst.extend_from_slice(&v);
            }
        }
    };
    play(&s, 40, &mut eng, &mut channels);
    for to in ["Far", "Out 1-2", ""] {
        s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
        if !to.is_empty() {
            s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}={to}"));
        }
        play(&s, 40, &mut eng, &mut channels);
    }
    for (c, samples) in channels.iter().enumerate() {
        let step = samples[2000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < 0.02, "channel {c}: a step of {step}");
    }
    // It was heard on each path in turn.
    let heard = |c: usize, from: usize| channels[c][from..from + 2000].iter().fold(0.0f32, |m, x| m.max(x.abs())) > 0.1;
    assert!(heard(2, 2000) && heard(4, 6000) && heard(0, 10_000), "heard on Phones, then Far, then the main path");
}

/// The main path moved onto the AFL path's channels while a solo is heard there: the bus there
/// plays on with no step or dip, and the main mix it now shares channels with is muted. (The main mix itself is placed on its new channels at
/// once, as playback always places it.)
#[test]
fn the_main_path_moving_under_the_path_crosses_over() {
    let mut s = phones_session("afl");
    let tone: Vec<f32> = (0..200_000).map(|i| 0.4 * (i as f32 * 2.0 * std::f32::consts::PI * 50.0 / 48_000.0).sin()).collect();
    s.pool.insert(SourceId(63), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![tone] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let id = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "tone", SourceId(63), 0, 0, 200_000));
    tr.mixer.solo = true;
    dc_track(&mut s, 0.25, 0.0);
    let mut eng = device(4);
    let mut out = vec![vec![0.0; BLOCK]; 2];
    let (mut bus, mut main) = (Vec::new(), Vec::new());
    let mut pos = 0i64;
    for block in 0..80 {
        if block == 40 {
            // The main path onto channels 3-4, where Phones is.
            s.outputs[0].first_channel = 2;
        }
        eng.render(&s, pos, 100, &mut out);
        pos += 100;
        bus.extend_from_slice(&eng.hardware_output()[2][..100]);
        main.extend_from_slice(&out[0][..100]);
    }
    let step = bus[2000..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step < 0.02, "the bus steps by {step}");
    // Nor does it dip: every half cycle of the tone carries it.
    let quietest =
        bus[2000..].chunks(480).filter(|c| c.len() == 480).map(|c| (c.iter().map(|x| x * x).sum::<f32>() / 480.0).sqrt()).fold(f32::MAX, f32::min);
    assert!(quietest > 0.15, "the bus dips: rms {quietest}");
    assert!(main.last().is_some_and(|x| x.abs() < 1e-6), "the main mix, now on the path's channels, is muted");
}

/// The first solo heard takes no memory: the listen bus's lookup tables have their room from when
/// the strips are made, offline and from parts made ahead, also when tracks are added later.
#[test]
fn the_first_solo_heard_takes_no_memory() {
    let mut s = phones_session("afl");
    let first = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    let mut eng = device(4);
    render(&mut eng, &s, 0, 3);
    let before = (super::tests::places(&eng), eng.listen.places());
    s.track_mut(first).unwrap().mixer.solo = true;
    let (_, physical) = render(&mut eng, &s, 3 * BLOCK, 3);
    assert!(settled(&physical[2]) > 0.1, "the solo is heard");
    assert_eq!((super::tests::places(&eng), eng.listen.places()), before, "the first solo grew a buffer");

    // In realtime use, from parts made ahead, with more tracks than the engine started with.
    let mut s = phones_session("afl");
    dc_track(&mut s, 0.5, 0.0);
    let mut more = s.clone();
    let added: Vec<_> = (0..40).map(|_| dc_track(&mut more, 0.01, 0.0)).collect();
    let mut eng = device(4);
    eng.set_external_instances(true);
    let mut maker = PartsMaker::default();
    let mut out = vec![vec![0.0; BLOCK]; 2];
    let mut soloed = more.clone();
    soloed.tracks.iter_mut().for_each(|t| t.mixer.solo = true);
    let mut listen_places = None;
    for block in 0..10 {
        let now = match block {
            0..4 => &s,
            4..7 => &more,
            _ => &soloed,
        };
        if [0, 4].contains(&block) {
            let (parts, next) = maker.parts(now, 48_000.0, BLOCK, &[], &[]).expect("parts");
            assert!(eng.offer(parts).is_none());
            maker = next;
        }
        if block == 7 {
            listen_places = Some(eng.listen.places());
        }
        eng.render(now, (block * BLOCK) as i64, BLOCK, &mut out);
        eng.take_offered(&mut offers());
    }
    assert_eq!(Some(eng.listen.places()), listen_places, "the first solo grew a lookup table");
    assert_eq!(eng.listen.heard.len(), added.len() + 1);
    assert_eq!(eng.parts_made_here(), 0);
}

/// The metronome is no track: no solo mutes it. While a solo takes the main mix's place on the
/// main path, or a path shares the main channels, the click sounds as before, and the main mix
/// under it is the listened track alone.
#[test]
fn the_click_is_heard_while_a_solo_replaces_the_main_mix() {
    let beat = 24_000; // 120 BPM at 48 kHz
    for path in ["Out 1-2", "Phones"] {
        let mut s = Session::default();
        // A mono path on the main mix's right channel: it shares the main channels.
        s.outputs.push(OutputPath { name: "Phones".into(), first_channel: 1, format: ChannelFormat::Mono });
        s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}={path}"));
        s.edit.solo_mode = "afl".into();
        s.edit.click = true;
        let solo = dc_track(&mut s, 0.25, 0.0);
        dc_track(&mut s, 0.125, 0.0);
        s.track_mut(solo).unwrap().mixer.solo = true;
        let mut quiet = s.clone();
        quiet.edit.click = false;
        let (mut eng, mut plain) = (device(2), device(2));
        eng.metronome = true;
        plain.metronome = true;
        let blocks = 2 * beat / BLOCK + 1;
        let (main, _) = render(&mut eng, &s, 0, blocks);
        let (main_q, _) = render(&mut plain, &quiet, 0, blocks);
        let at = beat;
        for c in 0..2 {
            let click: f32 = (at..at + 200).map(|i| (main[c][i] - main_q[c][i]).abs()).fold(0.0, f32::max);
            assert!(click > 0.1, "{path}: channel {c}: the click is heard while listening, peak {click}");
            // Between beats: what the listen bus leaves of the main mix, the same with or without the click.
            let between = at + beat / 2;
            assert!(close(main[c][between], main_q[c][between]), "{path}: channel {c}: the mix under the click");
        }
        // On the main path the listened track alone plays: the other track is muted under the click.
        if path == "Out 1-2" {
            let centre = soundcraft_dsp::pan::gains(0.0, PanLaw::Minus3).0;
            assert!(close(main_q[0][at + beat / 2], 0.25 * centre));
        }
    }
}

/// An aux soloed in PFL while it waits longer than a solo's fade for a slower aux: its pre-fader
/// line kept running while it was not soloed, so the solo fades in from the audio just before it,
/// with no step where the line would otherwise first play out what it holds.
#[test]
fn an_aux_soloed_in_pfl_behind_a_long_wait_fades_in_without_a_step() {
    for mode in ["pfl", "afl"] {
        let mut s = phones_session(mode);
        let bus = s.add_bus("Verb", ChannelFormat::Stereo);
        let src = dc_track(&mut s, 0.25, 0.0);
        s.track_mut(src).unwrap().mixer.output = Route::Bus(bus);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
        // A slower aux: the first waits 480 samples for it, longer than the 256 of a fade.
        let slow = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        s.track_mut(slow).unwrap().mixer.inserts[..2].fill(Some(lookahead()));
        // The legacy alignment (the path plan, where it applies, delays the fast aux's input instead).
        let mut eng = device(4);
        eng.set_path_pdc_controlled();
        render(&mut eng, &s, 0, 8);
        assert!(eng.strips[&aux].align.len > listen::FADE, "the aux waits longer than a fade");
        s.track_mut(aux).unwrap().mixer.solo = true;
        let (_, physical) = render(&mut eng, &s, 8 * BLOCK, 8);
        let path = &physical[2];
        let step = path.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(settled(path) > 0.1, "{mode}: the aux is heard");
        assert!(step < 0.01, "{mode}: a step of {step} on the path");
    }
}

/// An aux's pre-fader line holds nothing from an earlier AFL/PFL stretch: after a while in SIP, a
/// PFL solo behind a long wait hears only what the aux plays now (here nothing: its source is over).
#[test]
fn an_aux_line_forgets_what_it_held_while_in_sip() {
    let mut s = phones_session("pfl");
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let src = dc_track(&mut s, 0.25, 0.0);
    s.track_mut(src).unwrap().mixer.output = Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let slow = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(slow).unwrap().mixer.inserts[..2].fill(Some(lookahead()));
    let mut eng = device(4);
    render(&mut eng, &s, 0, 8);
    s.edit.solo_mode = "sip".into();
    // Past the end of the 48 000-sample source.
    render(&mut eng, &s, 8 * BLOCK, 100);
    s.edit.solo_mode = "pfl".into();
    s.track_mut(aux).unwrap().mixer.solo = true;
    let (_, physical) = render(&mut eng, &s, 108 * BLOCK, 4);
    let peak = physical[2].iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak < 1e-6, "the aux's line played out {peak} from before SIP");
}

/// A track many folders deep in a soloed folder is heard, however deep, as the solo lets it through
/// in place.
#[test]
fn a_track_deep_in_a_soloed_folder_is_heard() {
    for depth in [3usize, 20, 65] {
        let mut s = phones_session("afl");
        let mut outer = None;
        let mut parent = None;
        for _ in 0..depth {
            let f = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
            s.track_mut(f).unwrap().folder = parent;
            outer.get_or_insert(f);
            parent = Some(f);
        }
        let t = dc_track(&mut s, 0.5, 0.0);
        s.track_mut(t).unwrap().folder = parent;
        s.track_mut(outer.unwrap()).unwrap().mixer.solo = true;
        assert!(!solo_mutes(&s, s.track(t).unwrap()), "{depth}: let through in place");
        assert!(listen::listened(&s, s.track(t).unwrap()), "{depth}: listened");
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        assert!(settled(&physical[2]) > 0.3, "{depth}: heard on the path, {}", settled(&physical[2]));
    }
}

/// Puts a mono render of `level` in the pool and freezes `t` onto it.
fn freeze_onto(s: &mut Session, t: TrackId, level: f32, channels: usize) {
    let audio = SourceId(9_000 + t.0);
    s.pool.insert(audio, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 48_000]; channels] })));
    freeze::set_frozen_source(s, t, Some(audio));
}

/// A frozen track plays its render in place of its clips and inserts; fader, pan and mute still
/// work. So AFL hears the render after the fader with the track's pan, PFL the render before the
/// fader, at the neutral centre, as for a live track.
#[test]
fn afl_and_pfl_of_a_frozen_track_hear_its_render() {
    let centre = gains(0.0, PanLaw::Minus3).0;
    let (left, _) = gains(-1.0, PanLaw::Minus3);
    for (mode, pan, want_l, want_r) in [
        ("afl", 0.0, 0.3 * centre * db_to_gain(-6.0), 0.3 * centre * db_to_gain(-6.0)),
        ("afl", -1.0, 0.3 * left * db_to_gain(-6.0), 0.0),
        ("pfl", -1.0, 0.3 * centre, 0.3 * centre),
    ] {
        let mut s = phones_session(mode);
        let a = dc_track(&mut s, 0.5, pan);
        dc_track(&mut s, 0.125, 0.0);
        freeze_onto(&mut s, a, 0.3, 1);
        let tr = s.track_mut(a).unwrap();
        (tr.mixer.volume_db, tr.mixer.solo) = (-6.0, true);
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        assert!(
            close(settled(&physical[2]), want_l) && close(settled(&physical[3]), want_r),
            "{mode} pan {pan}: {} {} against {want_l} {want_r}",
            settled(&physical[2]),
            settled(&physical[3])
        );
    }
    // Muted: silent in AFL, heard in PFL.
    for (mode, want) in [("afl", 0.0), ("pfl", 0.3 * centre)] {
        let mut s = phones_session(mode);
        let a = dc_track(&mut s, 0.5, 0.0);
        freeze_onto(&mut s, a, 0.3, 1);
        let tr = s.track_mut(a).unwrap();
        (tr.mixer.mute, tr.mixer.solo) = (true, true);
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        assert!(close(settled(&physical[2]), want), "{mode} muted: {}", settled(&physical[2]));
    }
}

/// A frozen routing folder soloed with its member in it: heard once, by the folder's output. Nothing
/// is muted in AFL/PFL, so the folder plays its render there, as without a solo; the member is not
/// heard again on its own.
#[test]
fn a_frozen_routing_folder_soloed_is_heard_once() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let bus = s.add_bus("Rf", ChannelFormat::Stereo);
        let b = dc_track(&mut s, 0.5, 0.0);
        let rf = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let f = s.track_mut(rf).unwrap();
        (f.mixer.input, f.mixer.volume_db, f.mixer.solo) = (Route::Bus(bus), -6.0, true);
        let m = s.track_mut(b).unwrap();
        (m.mixer.output, m.folder) = (Route::Bus(bus), Some(rf));
        freeze_onto(&mut s, rf, 0.05, 2);
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        let want = 0.05 * if mode == "afl" { db_to_gain(-6.0) } else { 1.0 };
        assert!(close(settled(&physical[2]), want), "{mode}: {} against the render's {want}", settled(&physical[2]));
    }
}

/// In AFL and PFL a solo mutes nothing, so a frozen aux goes on playing its render: soloing an
/// unrelated track leaves the main mix as it was.
#[test]
fn a_solo_in_afl_leaves_a_frozen_aux_on_its_render() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let bus = s.add_bus("Fx", ChannelFormat::Stereo);
        let a = dc_track(&mut s, 0.5, 0.0);
        s.track_mut(a).unwrap().mixer.output = Route::Bus(bus);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let x = s.track_mut(aux).unwrap();
        (x.mixer.input, x.mixer.inserts[0]) = (Route::Bus(bus), Some(lookahead()));
        freeze_onto(&mut s, aux, 0.05, 2);
        let other = dc_track(&mut s, 0.0, 0.0);
        let mut eng = device(4);
        let (plain, _) = render(&mut eng, &s, 0, 8);
        s.track_mut(other).unwrap().mixer.solo = true;
        let (soloed, _) = render(&mut eng, &s, 8 * BLOCK, 8);
        assert!(close(settled(&plain[0]), 0.05), "{mode}: {} before the solo", settled(&plain[0]));
        assert!(soloed[0].iter().all(|x| close(*x, 0.05)), "{mode}: the main mix moved while soloed, to {}", settled(&soloed[0]));
    }
}

/// The first solo of a frozen track, and of a frozen aux, takes no memory: from SIP with no solo,
/// behind a latent track, straight into AFL or PFL with the solo on.
#[test]
fn the_first_solo_of_a_frozen_track_takes_no_memory() {
    for mode in ["afl", "pfl"] {
        for aux in [false, true] {
            let mut s = phones_session("sip");
            let a = if aux {
                let bus = s.add_bus("Fx", ChannelFormat::Stereo);
                let src = dc_track(&mut s, 0.5, 0.0);
                s.track_mut(src).unwrap().mixer.output = Route::Bus(bus);
                let x = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
                s.track_mut(x).unwrap().mixer.input = Route::Bus(bus);
                freeze_onto(&mut s, x, 0.3, 2);
                x
            } else {
                let a = dc_track(&mut s, 0.5, 0.0);
                freeze_onto(&mut s, a, 0.3, 1);
                a
            };
            let late = dc_track(&mut s, 0.25, 0.0);
            s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead());
            let mut eng = device(4);
            render(&mut eng, &s, 0, 3);
            let before = (super::tests::places(&eng), eng.listen.places());
            s.edit.solo_mode = mode.into();
            s.track_mut(a).unwrap().mixer.solo = true;
            let (_, physical) = render(&mut eng, &s, 3 * BLOCK, 3);
            assert!(settled(&physical[2]) > 0.1, "{mode} aux {aux}: heard");
            assert_eq!((super::tests::places(&eng), eng.listen.places()), before, "{mode} aux {aux}: the first solo grew a buffer");
        }
    }
}

/// A track whose render is what it plays live, frozen and unfrozen while soloed and playing: the path
/// neither steps nor doubles, in AFL and PFL.
#[test]
fn freezing_and_unfreezing_a_soloed_track_neither_steps_nor_doubles() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let a = dc_track(&mut s, 0.5, 0.0);
        let late = dc_track(&mut s, 0.125, 0.0);
        s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead());
        s.track_mut(a).unwrap().mixer.solo = true;
        let mut eng = device(4);
        let (_, live) = render(&mut eng, &s, 0, 8);
        let steady = settled(&live[2]);
        let mut frozen = s.clone();
        // The render is what the track plays live: the change is inaudible.
        freeze_onto(&mut frozen, a, 0.5, 1);
        let mut out = live[2].clone();
        for (b, now) in [(8, &frozen), (16, &s), (24, &frozen)] {
            let (_, p) = render(&mut eng, now, b * BLOCK, 8);
            out.extend_from_slice(&p[2]);
        }
        let start = 4 * BLOCK;
        let worst = out[start..].iter().map(|x| (x - steady).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-4, "{mode}: the path moved by {worst} around a freeze");
    }
}

/// A track with a latent insert, soloed and frozen while playing: its render has no latency, so its
/// alignment grows by that much and is filled from the render. The path goes on along the same ramp
/// with no gap, in AFL and in PFL (whose pre-fader line is filled too).
#[test]
fn a_latent_track_frozen_while_listened_goes_on_without_a_gap() {
    let ramp: Vec<f32> = (0..48_000).map(|i| i as f32 / 96_000.0).collect();
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let src = SourceId(7_000);
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp.clone()] })));
        let id = s.new_clip_id();
        let tr = s.track_mut(a).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "ramp", src, 0, 0, 48_000));
        (tr.mixer.inserts[0], tr.mixer.solo) = (Some(lookahead()), true);
        let mut eng = device(4);
        let (_, before) = render(&mut eng, &s, 0, 12);
        let mut frozen = s.clone();
        let render_src = SourceId(7_001);
        frozen.pool.insert(render_src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp.clone()] })));
        freeze::set_frozen_source(&mut frozen, a, Some(render_src));
        let (_, after) = render(&mut eng, &frozen, 12 * BLOCK, 12);
        let path: Vec<f32> = before[2].iter().chain(&after[2]).copied().collect();
        // Past the start-up: the ramp rises by a step a frame, so the second difference stays tiny.
        let worst = path[4 * BLOCK..].windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max);
        assert!(worst < 1e-3, "{mode}: a jump of {worst} when the track froze");
    }
}

/// In AFL and PFL a solo mutes nothing, the external MIDI output of a MIDI track included; in SIP the
/// solo still stops it.
#[test]
fn a_solo_in_afl_or_pfl_leaves_midi_output_playing() {
    for (mode, muted) in [("afl", false), ("pfl", false), ("sip", true)] {
        let mut s = phones_session(mode);
        let m = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let a = dc_track(&mut s, 0.5, 0.0);
        s.track_mut(a).unwrap().mixer.solo = true;
        assert_eq!(midi_output_muted(&s, s.track(m).unwrap(), 0), muted, "{mode}");
    }
}

/// A member that reaches its soloed routing folder through a subgroup aux in it is heard once, in the
/// folder's output, not again on its own.
#[test]
fn a_member_reaching_a_soloed_folder_through_an_aux_is_heard_once() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let (drums_bus, sub) = (s.add_bus("Drums", ChannelFormat::Stereo), s.add_bus("Sub", ChannelFormat::Stereo));
        let drums = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let f = s.track_mut(drums).unwrap();
        (f.mixer.input, f.mixer.solo) = (Route::Bus(drums_bus), true);
        let kick = dc_track(&mut s, 0.5, 0.0);
        let k = s.track_mut(kick).unwrap();
        (k.mixer.output, k.folder) = (Route::Bus(sub), Some(drums));
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let x = s.track_mut(aux).unwrap();
        (x.mixer.input, x.mixer.output, x.folder) = (Route::Bus(sub), Route::Bus(drums_bus), Some(drums));
        assert!(!listen::listened(&s, s.track(kick).unwrap()), "{mode}: kick heard again on its own");
        assert!(listen::listened(&s, s.track(drums).unwrap()), "{mode}: the folder");
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        let once = 0.5 * gains(0.0, PanLaw::Minus3).0;
        assert!(close(settled(&physical[2]), once), "{mode}: {} against {once}", settled(&physical[2]));
    }
}

/// A latent aux soloed in PFL and frozen while playing: its pre-fader line grows by the latency and is
/// filled from the render, so the path goes on along the ramp with no repeat.
#[test]
fn a_latent_aux_frozen_while_listened_in_pfl_goes_on_without_a_gap() {
    let ramp: Vec<f32> = (0..48_000).map(|i| i as f32 / 96_000.0).collect();
    let mut s = phones_session("pfl");
    let bus = s.add_bus("Fx", ChannelFormat::Stereo);
    let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let src = SourceId(7_100);
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp.clone()] })));
    let id = s.new_clip_id();
    let tr = s.track_mut(a).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "ramp", src, 0, 0, 48_000));
    tr.mixer.output = Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let x = s.track_mut(aux).unwrap();
    (x.mixer.input, x.mixer.inserts[0], x.mixer.solo) = (Route::Bus(bus), Some(lookahead()), true);
    let mut eng = device(4);
    let (_, before) = render(&mut eng, &s, 0, 12);
    let mut frozen = s.clone();
    let centre = gains(0.0, PanLaw::Minus3).0;
    let rendered: Vec<f32> = ramp.iter().map(|x| x * centre).collect();
    let render_src = SourceId(7_101);
    frozen.pool.insert(render_src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![rendered.clone(), rendered] })));
    freeze::set_frozen_source(&mut frozen, aux, Some(render_src));
    let (_, after) = render(&mut eng, &frozen, 12 * BLOCK, 12);
    let path: Vec<f32> = before[2].iter().chain(&after[2]).copied().collect();
    let worst = path[4 * BLOCK..].windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max);
    assert!(worst < 1e-3, "a jump of {worst} when the aux froze");
}

/// Unsoloing a latent aux on the main path: the bus fades out as the main mix comes back, with no
/// silence as long as the aux's latency between them.
#[test]
fn unsoloing_a_latent_aux_on_the_main_path_leaves_no_silence() {
    let mut s = phones_session("afl");
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
    let bus = s.add_bus("Fx", ChannelFormat::Stereo);
    let a = dc_track(&mut s, 0.5, 0.0);
    s.track_mut(a).unwrap().mixer.output = Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let x = s.track_mut(aux).unwrap();
    (x.mixer.input, x.mixer.inserts[0], x.mixer.solo) = (Route::Bus(bus), Some(lookahead()), true);
    let mut eng = device(4);
    render(&mut eng, &s, 0, 8);
    s.track_mut(aux).unwrap().mixer.solo = false;
    let (main, _) = render(&mut eng, &s, 8 * BLOCK, 4);
    let low = main[0].iter().fold(f32::MAX, |m, x| m.min(x.abs()));
    assert!(low > 0.1, "the main path fell to {low}");
}

/// A solo mode changed while stopped: at the next play the first block is as the new mode wants it,
/// with no fade from the old one.
#[test]
fn a_change_made_while_stopped_is_in_place_at_the_next_play() {
    let mut s = phones_session("sip");
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let mut eng = device(4);
    render(&mut eng, &s, 0, 4);
    eng.reset();
    s.edit.solo_mode = "afl".into();
    let (main, _) = render(&mut eng, &s, 4 * BLOCK, 1);
    let full = 0.75 * gains(0.0, PanLaw::Minus3).0;
    assert!(close(main[0][0], full), "the first sample after the play: {} against {full}", main[0][0]);
}

/// A soloed track made inactive, unsoloed and made active again starts off the bus: nothing of it is
/// heard there.
#[test]
fn a_track_back_from_inactive_starts_off_the_listen_bus() {
    let mut s = phones_session("afl");
    let a = dc_track(&mut s, 0.5, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let mut eng = device(4);
    render(&mut eng, &s, 0, 4);
    s.track_mut(a).unwrap().inactive = true;
    render(&mut eng, &s, 4 * BLOCK, 2);
    let t = s.track_mut(a).unwrap();
    (t.inactive, t.mixer.solo) = (false, false);
    let (_, physical) = render(&mut eng, &s, 6 * BLOCK, 2);
    let peak = physical[2].iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak < 1e-6, "{peak} on the path");
}

/// A listened input the interface takes over: nothing of its raw input reaches the bus, not even as a
/// fade out.
#[test]
fn direct_monitoring_puts_nothing_on_the_listen_bus() {
    let mut s = phones_session("afl");
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let t = s.track_mut(live).unwrap();
    (t.mixer.input, t.mixer.record_arm, t.mixer.volume_db, t.mixer.solo) = (Route::Hardware("In 1".into()), true, -40.0, true);
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = device(4);
    (eng.direct_monitor_available, eng.recording, eng.input) = (true, true, vec![vec![0.5; BLOCK]]);
    render(&mut eng, &s, 0, 4);
    s.edit.set_flag("options.low_latency_monitoring", true);
    let (_, physical) = render(&mut eng, &s, 4 * BLOCK, 2);
    let peak = physical[2].iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(peak < 0.01, "{peak} of the raw input on the path");
}

/// A switch from AFL to SIP that fades out a track behind a latent one: its post-fader send plays the
/// fade to its end too, so the return doesn't click.
#[test]
fn a_mode_switch_fade_plays_out_on_post_fader_sends() {
    let mut s = phones_session("afl");
    let bus = s.add_bus("Fx", ChannelFormat::Stereo);
    let a = dc_track(&mut s, 0.5, 0.0);
    let t = s.track_mut(a).unwrap();
    (t.mixer.output, t.mixer.sends[0]) = (Route::None, Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(bus)) }));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let x = s.track_mut(aux).unwrap();
    (x.mixer.input, x.mixer.solo_safe) = (Route::Bus(bus), true);
    let late = dc_track(&mut s, 0.0, 0.0);
    let l = s.track_mut(late).unwrap();
    (l.mixer.inserts[0], l.mixer.solo) = (Some(lookahead()), true);
    // Blocks shorter than the fade and the delay together, so the fade's end is still in the delay
    // when the strip has faded.
    let mut eng = device(4);
    let mut out = vec![vec![0.0f32; 64]; 2];
    let mut main = Vec::new();
    for b in 0..120 {
        if b == 60 {
            s.edit.solo_mode = "sip".into();
        }
        eng.render(&s, b * 64, 64, &mut out);
        main.extend_from_slice(&out[0][..64]);
    }
    let step = main[30 * 64..].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
    assert!(step < 0.02, "a step of {step} on the return");
}

/// The listen meter: nothing when the path isn't on the device; the fade out of the last block read
/// when listening ends within it.
#[test]
fn the_listen_meter_reads_only_what_is_heard() {
    let mut s = phones_session("afl");
    let a = dc_track(&mut s, 0.5, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let mut narrow = device(2);
    render(&mut narrow, &s, 0, 4);
    assert!(narrow.listen_peaks().iter().all(|p| *p == 0.0), "{:?} with no Phones on the device", &narrow.listen_peaks()[..2]);
    let mut eng = device(4);
    render(&mut eng, &s, 0, 4);
    s.edit.solo_mode = "sip".into();
    render(&mut eng, &s, 4 * BLOCK, 1);
    assert!(eng.listen_peaks()[0] > 0.1, "the last fade out read: {}", eng.listen_peaks()[0]);
}

/// Auxes that read a bus and play back into it (a feedback loop) cost the walk only as many steps as
/// there are readers: the listened tracks are found at once.
#[test]
fn auxes_feeding_their_own_bus_keep_the_walk_short() {
    let mut s = phones_session("afl");
    let bus = s.add_bus("X", ChannelFormat::Stereo);
    for _ in 0..3 {
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let x = s.track_mut(aux).unwrap();
        (x.mixer.input, x.mixer.output) = (Route::Bus(bus), Route::Bus(bus));
    }
    let tracks: Vec<_> = (0..20).map(|_| dc_track(&mut s, 0.01, 0.0)).collect();
    for t in &tracks {
        s.track_mut(*t).unwrap().mixer.output = Route::Bus(bus);
    }
    s.track_mut(tracks[0]).unwrap().mixer.solo = true;
    let start = std::time::Instant::now();
    let heard = tracks.iter().filter(|t| listen::listened(&s, s.track(**t).unwrap())).count();
    let mut eng = device(4);
    render(&mut eng, &s, 0, 4);
    let took = start.elapsed();
    assert_eq!(heard, 1);
    assert!(took < std::time::Duration::from_millis(200), "{took:?}");
}

/// While stopped: a solo added on the main path is alone from the first sample at Play; a path moved
/// to the main path takes the main mix's place at once; the listen meter of a mode that ended reads
/// nothing in the SIP blocks after.
#[test]
fn changes_while_stopped_are_in_place_from_the_first_sample() {
    let centre = gains(0.0, PanLaw::Minus3).0;
    // A solo added while stopped, on the main path.
    let mut s = phones_session("afl");
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    let mut eng = device(4);
    render(&mut eng, &s, 0, 4);
    eng.reset();
    s.track_mut(a).unwrap().mixer.solo = true;
    let (main, _) = render(&mut eng, &s, 4 * BLOCK, 1);
    assert!(close(main[0][0], 0.5 * centre), "the solo alone from sample 0: {}", main[0][0]);
    // The path moved onto the main path while stopped.
    let mut s = phones_session("afl");
    let a = dc_track(&mut s, 0.5, 0.0);
    dc_track(&mut s, 0.25, 0.0);
    s.track_mut(a).unwrap().mixer.solo = true;
    let mut eng = device(4);
    render(&mut eng, &s, 0, 4);
    eng.reset();
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
    let (main, _) = render(&mut eng, &s, 4 * BLOCK, 1);
    assert!(close(main[0][0], 0.5 * centre), "the main path takes the solo at once: {}", main[0][0]);
    // The meter after the mode ended.
    s.edit.solo_mode = "sip".into();
    render(&mut eng, &s, 5 * BLOCK, 4);
    assert!(eng.listen_peaks().iter().all(|p| *p == 0.0), "{:?}", &eng.listen_peaks()[..2]);
}

/// Under the path plan (delays per route), the listen bus still lines up with the main mix: a track
/// behind its own latent insert, a latent aux return and a latent master fader, in AFL and PFL, on a
/// path of its own and on the main path; and with the legacy alignment the same.
#[test]
fn the_listen_bus_lines_up_with_the_main_mix_under_the_path_plan() {
    for legacy in [false, true] {
        for mode in ["afl", "pfl"] {
            for on_main in [false, true] {
                let mut s = phones_session(mode);
                if on_main {
                    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
                    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
                }
                let bus = s.add_bus("Fx", ChannelFormat::Stereo);
                let a = impulse_track(&mut s, 3000);
                let late = impulse_track(&mut s, 9000);
                s.track_mut(late).unwrap().mixer.inserts[0] = Some(lookahead());
                let fed = impulse_track(&mut s, 6000);
                s.track_mut(fed).unwrap().mixer.output = Route::Bus(bus);
                let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
                let x = s.track_mut(aux).unwrap();
                (x.mixer.input, x.mixer.inserts[0]) = (Route::Bus(bus), Some(lookahead()));
                let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
                s.track_mut(master).unwrap().mixer.inserts[0] = Some(lookahead());
                let mut eng = device(4);
                if legacy {
                    eng.set_path_pdc_controlled();
                }
                // Where each impulse lands on the main mix with no solo.
                let (plain, _) = render(&mut eng, &s, 0, 32);
                assert_eq!(eng.path_pdc_active, !legacy, "the renderer under test");
                let at = |c: &[f32], from: usize, to: usize| peak_at(&c[from..to]) + from;
                let want_a = at(&plain[0], 0, 6000);
                let want_aux = at(&plain[0], 6000, 9000);
                for (solo, want, what) in [(a, want_a, "track"), (aux, want_aux, "aux")] {
                    let mut soloed = s.clone();
                    soloed.track_mut(solo).unwrap().mixer.solo = true;
                    let mut eng = device(4);
                    if legacy {
                        eng.set_path_pdc_controlled();
                    }
                    let (main, physical) = render(&mut eng, &soloed, 0, 32);
                    let path = if on_main { &main[0] } else { &physical[2] };
                    let (from, to) = if what == "track" { (0, 6000) } else { (6000, 9000) };
                    assert_eq!(at(path, from, to), want, "legacy {legacy} {mode} main {on_main}: the {what} on the bus against the main mix");
                }
            }
        }
    }
}

/// Under the path plan the listen lines keep no audio from before: back in AFL/PFL after a while in
/// SIP, a solo hears only what plays now (here nothing: its source is over).
#[test]
fn under_the_path_plan_the_listen_lines_forget_a_stretch_in_sip() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let src = dc_track(&mut s, 0.25, 0.0);
        let slow = impulse_track(&mut s, 0);
        s.track_mut(slow).unwrap().mixer.inserts[0] = Some(lookahead());
        let mut eng = device(4);
        render(&mut eng, &s, 0, 8);
        assert!(eng.path_pdc_active);
        s.edit.solo_mode = "sip".into();
        render(&mut eng, &s, 8 * BLOCK, 100);
        s.edit.solo_mode = mode.into();
        s.track_mut(src).unwrap().mixer.solo = true;
        let (_, physical) = render(&mut eng, &s, 108 * BLOCK, 4);
        let peak = physical[2].iter().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(peak < 1e-6, "{mode}: {peak} from before SIP");
    }
}

/// Behind a long wait under the path plan, a solo fades in from the audio just before, with no
/// silence and no step: into AFL with the solo held, and in PFL (which a switch enters with no solo)
/// soloed once there.
#[test]
fn under_the_path_plan_a_solo_behind_a_long_wait_fades_in_without_a_step() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session("sip");
        let src = dc_track(&mut s, 0.25, 0.0);
        let slow = impulse_track(&mut s, 0);
        s.track_mut(slow).unwrap().mixer.inserts[..4].fill(Some(lookahead()));
        let mut eng = device(4);
        render(&mut eng, &s, 0, 8);
        s.edit.solo_mode = mode.into();
        if mode == "pfl" {
            render(&mut eng, &s, 8 * BLOCK, 4);
        }
        s.track_mut(src).unwrap().mixer.solo = true;
        let (_, p) = render(&mut eng, &s, 12 * BLOCK, 6);
        assert!(eng.strips[&src].listen_post.len > listen::FADE, "{mode}: a wait longer than a fade");
        let step = p[2].windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < 0.01, "{mode}: a step of {step}");
        assert!(settled(&p[2]) > 0.1, "{mode}: heard");
    }
}

/// The path plan taking over, or giving way to the legacy alignment, while a solo is heard: the
/// listen bus goes on with no gap and no doubling, in AFL and PFL.
#[test]
fn the_listen_bus_goes_on_when_the_path_plan_comes_or_goes() {
    let level = 0.25 * gains(0.0, PanLaw::Minus3).0;
    for mode in ["afl", "pfl"] {
        for entering in [true, false] {
            let mut s = phones_session(mode);
            let src = dc_track(&mut s, 0.25, 0.0);
            let slow = impulse_track(&mut s, 0);
            s.track_mut(slow).unwrap().mixer.inserts[0] = Some(lookahead());
            s.track_mut(src).unwrap().mixer.solo = true;
            let mut eng = device(4);
            eng.set_path_pdc_controlled();
            if !entering {
                eng.replace_path_pdc(PreparedPathPdc::prepare(&s, BLOCK));
            }
            let (_, p1) = render(&mut eng, &s, 0, 8);
            assert_eq!(eng.path_pdc_active, !entering);
            let _ = eng.replace_path_pdc(if entering { PreparedPathPdc::prepare(&s, BLOCK) } else { None });
            let (_, p2) = render(&mut eng, &s, 8 * BLOCK, 8);
            assert_eq!(eng.path_pdc_active, entering);
            let path: Vec<f32> = p1[2].iter().chain(&p2[2]).copied().collect();
            let (lo, hi) = path[4 * BLOCK..].iter().fold((f32::MAX, 0.0f32), |(l, h), x| (l.min(x.abs()), h.max(x.abs())));
            assert!(lo > level - 1e-3 && hi < level + 1e-3, "{mode} entering {entering}: {lo}..{hi} against {level}");
        }
    }
}

/// On the main path a solo's fade in and the main mix's fade out add up to the soloed track at a
/// steady level: the bus starts at its level, so only the fade moves, also the first time.
#[test]
fn the_replacement_crossfade_keeps_the_level() {
    for legacy in [false, true] {
        for _second in [false, true] {
            let mut s = phones_session("sip");
            s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
            s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
            let a = dc_track(&mut s, 0.5, -1.0);
            let tr = s.track_mut(a).unwrap();
            (tr.mixer.inserts[0], tr.mixer.solo) = (Some(lookahead()), true);
            let mut eng = device(4);
            if legacy {
                eng.set_path_pdc_controlled();
            }
            render(&mut eng, &s, 0, 20);
            for (b, mode) in [(20, "afl"), (24, "sip"), (28, "afl")] {
                s.edit.solo_mode = mode.into();
                let (m, _) = render(&mut eng, &s, b * BLOCK, 4);
                let low = m[0].iter().fold(f32::MAX, |l, x| l.min(*x));
                assert!(low > 0.499, "legacy {legacy}, into {mode}: the soloed track fell to {low}");
            }
        }
    }
}

/// With outputs of an added device after the main device's, the main mix stays on the main device
/// (folded to it): a separate AFL/PFL path on the added device shares none of its channels, so the main
/// mix plays on while a solo is heard there.
#[test]
fn a_path_on_an_added_device_leaves_the_main_mix_on_the_main_device() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        s.outputs[0].format = ChannelFormat::Surround51;
        let a = dc_track(&mut s, 0.5, 0.0);
        dc_track(&mut s, 0.25, 0.0);
        s.track_mut(a).unwrap().mixer.solo = true;
        let mut eng = device(6);
        eng.set_main_device_outputs(2);
        let (plain, _) = {
            let mut quiet = s.clone();
            quiet.track_mut(a).unwrap().mixer.solo = false;
            render(&mut device_with(6, 2), &quiet, 0, 4)
        };
        let (main, physical) = render(&mut eng, &s, 0, 4);
        assert!(close(settled(&main[0]), settled(&plain[0])), "{mode}: the main mix plays on: {} against {}", settled(&main[0]), settled(&plain[0]));
        assert!(settled(&physical[2]) > 0.1, "{mode}: the solo is heard on the added device's path");
    }
}

fn device_with(channels: usize, main_device: usize) -> MixEngine {
    let mut eng = device(channels);
    eng.set_main_device_outputs(main_device);
    eng
}

/// A basic folder has nothing to solo: soloing one solos nothing in SIP, and in AFL/PFL nothing is
/// listened, the tracks in it included.
#[test]
fn a_soloed_basic_folder_listens_to_nothing() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let folder = s.add_track(TrackKind::BasicFolder, ChannelFormat::Stereo, None);
        let a = dc_track(&mut s, 0.5, 0.0);
        let t = s.track_mut(a).unwrap();
        t.folder = Some(folder);
        s.track_mut(folder).unwrap().mixer.solo = true;
        assert!(!solo_mutes(&s, s.track(a).unwrap()), "{mode}: as in SIP, the folder solos nothing");
        assert!(!listen::listened(&s, s.track(a).unwrap()) && !listen::listened(&s, s.track(folder).unwrap()), "{mode}: nothing listened");
        let (_, physical) = render(&mut device(4), &s, 0, 4);
        assert!(physical[2].iter().all(|x| x.abs() < 1e-6), "{mode}: the path is silent");
    }
}

/// A 4th-order Ambisonics track (25 channels) listened on a path of the same format: the channels past the
/// panned ones reach the bus channel for channel, as on any route.
#[test]
fn ambisonics_past_the_panned_channels_reach_the_bus() {
    for mode in ["afl", "pfl"] {
        let mut s = phones_session(mode);
        let fmt = ChannelFormat::Ambisonics(4);
        s.outputs.push(OutputPath { name: "Amb".into(), first_channel: 2, format: fmt });
        s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
        s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Amb"));
        let t = s.add_track(TrackKind::Audio, fmt, None);
        let src = SourceId(7_400);
        s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]; 25] })));
        let id = s.new_clip_id();
        let tr = s.track_mut(t).unwrap();
        tr.playlist_mut().unwrap().clips.push(Clip::audio(id, "amb", src, 0, 0, 48_000));
        tr.mixer.solo = true;
        let (_, physical) = render(&mut device(32), &s, 0, 4);
        for c in [16usize, 20, 24] {
            assert!(close(settled(&physical[2 + c]), 0.25), "{mode}: channel {c}: {}", settled(&physical[2 + c]));
            // Also while the solo fades in.
            assert!(physical[2 + c][128] > 0.01, "{mode}: channel {c} during the fade: {}", physical[2 + c][128]);
        }
    }
}

/// A track playing a slow ramp, so that a repeat or a skip shows as a jump.
fn ramp_track(s: &mut Session) -> TrackId {
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let src = SourceId(3000 + t.0);
    let ramp: Vec<f32> = (0..96_000).map(|i| i as f32 / 192_000.0).collect();
    s.pool.insert(src, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![ramp] })));
    let id = s.new_clip_id();
    s.track_mut(t).expect("track").playlist_mut().expect("playlist").clips.push(Clip::audio(id, "ramp", src, 0, 0, 96_000));
    t
}

/// An aux that reads a bus of its own, with `inserts` lookahead compressors.
fn latent_aux(s: &mut Session, inserts: usize) -> (TrackId, soundcraft_model::BusId) {
    let bus = s.add_bus("Late", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let x = s.track_mut(aux).unwrap();
    x.mixer.input = Route::Bus(bus);
    x.mixer.inserts[..inserts].fill(Some(lookahead()));
    (aux, bus)
}

/// On a switch between AFL and PFL the audio already on its way through the bus's delay lines
/// (the wait for the aux returns, or for the master inserts) plays at its own mode's level.
#[test]
fn a_switch_between_afl_and_pfl_keeps_each_modes_level_on_its_own_audio() {
    for (from, to) in [("afl", "pfl"), ("pfl", "afl")] {
        for (master, solo_aux) in [(true, false), (false, false), (true, true)] {
            let mut s = phones_session(from);
            s.edit.values.insert(AFL_LEVEL_KEY.into(), -30.0);
            let a = dc_track(&mut s, 0.5, 0.0);
            let (aux, bus) = latent_aux(&mut s, if master { 0 } else { 4 });
            if solo_aux {
                s.track_mut(a).unwrap().mixer.output = Route::Bus(bus);
            }
            if master {
                let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
                s.track_mut(m).unwrap().mixer.inserts[..4].fill(Some(lookahead()));
            }
            s.track_mut(if solo_aux { aux } else { a }).unwrap().mixer.solo = true;
            let mut eng = device(4);
            eng.set_path_pdc_controlled();
            let (_, before) = render(&mut eng, &s, 0, 8);
            s.edit.solo_mode = to.into();
            let (_, after) = render(&mut eng, &s, 8 * BLOCK, 8);
            let (was, now) = (settled(&before[2]), settled(&after[2]));
            assert!((was - now).abs() > 0.1, "{from}: two levels, {was} and {now}");
            // Four 5 ms lookaheads: the old audio is still on its way for 960 frames.
            let worst = after[2][..900].iter().map(|x| (x - was).abs()).fold(0.0f32, f32::max);
            assert!(worst < 1e-3, "{from} to {to}, master {master}, aux {solo_aux}: the old audio moved by {worst} from {was}");
        }
    }
}

/// An audio track monitoring a bus is a return: its copy on the listen bus waits for no aux
/// return and lines up with the main mix, with monitoring off as with it on, in AFL and PFL, under
/// the path plan and the legacy alignment.
#[test]
fn a_track_monitoring_a_bus_lines_up_with_the_main_mix_on_the_listen_bus() {
    for monitor in [true, false] {
        for legacy in [true, false] {
            for mode in ["afl", "pfl"] {
                let mut s = phones_session(mode);
                let bus = s.add_bus("Fx", ChannelFormat::Stereo);
                let src = impulse_track(&mut s, 3000);
                s.track_mut(src).unwrap().mixer.output = Route::Bus(bus);
                let listener = impulse_track(&mut s, 3000);
                let t = s.track_mut(listener).unwrap();
                (t.mixer.input, t.mixer.input_monitor, t.mixer.inserts[0]) = (Route::Bus(bus), monitor, Some(lookahead()));
                latent_aux(&mut s, 4);
                let engine = || {
                    let mut eng = device(4);
                    if legacy {
                        eng.set_path_pdc_controlled();
                    }
                    eng
                };
                let (plain, _) = render(&mut engine(), &s, 0, 16);
                s.track_mut(listener).unwrap().mixer.solo = true;
                let (_, physical) = render(&mut engine(), &s, 0, 16);
                assert_eq!(
                    peak_at(&physical[2]),
                    peak_at(&plain[0]),
                    "monitor {monitor}, legacy {legacy}, {mode}: the listen bus against the main mix"
                );
            }
        }
    }
}

/// A member that reaches its soloed routing folder through a track monitoring a bus is heard once,
/// in the folder's output. With the track not monitoring, the folder doesn't get the member, and it
/// is heard on its own: once, too. Record-enabled with armed monitoring counts while recording.
#[test]
fn a_member_reaching_a_soloed_folder_through_a_monitoring_track_is_heard_once() {
    for (monitor, armed) in [(true, false), (false, false), (false, true)] {
        for mode in ["afl", "pfl"] {
            let mut s = phones_session(mode);
            let (drums_bus, sub) = (s.add_bus("Drums", ChannelFormat::Stereo), s.add_bus("Sub", ChannelFormat::Stereo));
            let drums = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
            let f = s.track_mut(drums).unwrap();
            (f.mixer.input, f.mixer.solo) = (Route::Bus(drums_bus), true);
            let kick = dc_track(&mut s, 0.5, 0.0);
            let k = s.track_mut(kick).unwrap();
            (k.mixer.output, k.folder) = (Route::Bus(sub), Some(drums));
            let through = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
            let x = s.track_mut(through).unwrap();
            (x.mixer.input, x.mixer.output, x.folder) = (Route::Bus(sub), Route::Bus(drums_bus), Some(drums));
            (x.mixer.input_monitor, x.mixer.record_arm) = (monitor, armed);
            s.edit.set_flag(crate::MONITOR_ARMED_INPUT, armed);
            if !armed {
                assert_eq!(listen::listened(&s, s.track(kick).unwrap()), !monitor, "{mode} monitor {monitor}: kick on its own");
            }
            let mut eng = device(4);
            eng.recording = armed;
            let (_, physical) = render(&mut eng, &s, 0, 4);
            let once = 0.5 * gains(0.0, PanLaw::Minus3).0;
            assert!(close(settled(&physical[2]), once), "{mode} monitor {monitor} armed {armed}: {} against {once}", settled(&physical[2]));
        }
    }
}

/// A soloed routing folder whose output comes back into its own bus stays heard, and of soloed
/// folders that feed each other the first one is: its members aren't heard again on their own.
#[test]
fn soloed_folders_in_a_loop_are_heard_once() {
    let folder = |s: &mut Session, input, output| {
        let f = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let t = s.track_mut(f).unwrap();
        (t.mixer.input, t.mixer.output, t.mixer.solo) = (Route::Bus(input), output, true);
        f
    };
    let listened = |s: &Session, t: TrackId| listen::listened(s, s.track(t).unwrap());
    // Back to itself through an aux.
    let mut s = phones_session("afl");
    let (x, b) = (s.add_bus("X", ChannelFormat::Stereo), s.add_bus("B", ChannelFormat::Stereo));
    let f = folder(&mut s, x, Route::Bus(b));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let t = s.track_mut(aux).unwrap();
    (t.mixer.input, t.mixer.output) = (Route::Bus(b), Route::Bus(x));
    assert!(listened(&s, f), "the folder is heard");
    // Two that feed each other, with a member of the second.
    let mut s = phones_session("afl");
    let (x, y) = (s.add_bus("X", ChannelFormat::Stereo), s.add_bus("Y", ChannelFormat::Stereo));
    let (first, second) = (folder(&mut s, x, Route::Bus(y)), folder(&mut s, y, Route::Bus(x)));
    let member = dc_track(&mut s, 0.5, 0.0);
    let m = s.track_mut(member).unwrap();
    (m.mixer.output, m.folder) = (Route::Bus(y), Some(second));
    assert_eq!([first, second, member].map(|t| listened(&s, t)), [true, false, false]);
    // A folder that plays into nothing stands in for nothing.
    let mut s = phones_session("afl");
    let x = s.add_bus("X", ChannelFormat::Stereo);
    folder(&mut s, x, Route::None);
    let member = dc_track(&mut s, 0.5, 0.0);
    let m = s.track_mut(member).unwrap();
    (m.mixer.output, m.mixer.solo) = (Route::Bus(x), true);
    assert!(listened(&s, member));
}

/// Many auxes on one bus: a walk looks through the bus once, however many of them play into it.
#[test]
fn a_walk_looks_through_each_bus_once() {
    const AUXES: usize = 40;
    let mut s = phones_session("afl");
    let bus = s.add_bus("X", ChannelFormat::Stereo);
    for _ in 0..AUXES {
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let x = s.track_mut(aux).unwrap();
        (x.mixer.input, x.mixer.output, x.mixer.solo) = (Route::Bus(bus), Route::Bus(bus), true);
    }
    let mut eng = device(4);
    render(&mut eng, &s, 0, 1);
    let looked = eng.listen.walk.looked;
    assert!(looked <= AUXES * AUXES, "{looked} readers looked at by {AUXES} walks");
}

/// An AFL/PFL path with an output no device plays is heard nowhere: it mutes nothing, reads
/// nothing on the meter, and fades in once the outputs play.
#[test]
fn a_path_with_an_output_no_device_plays_mutes_nothing() {
    // (first channel of the path, what further devices play): a missing device, a hole in the
    // numbering, and a path partly on the main device.
    for (first, more) in [(2, None), (2, Some(3..4)), (1, None), (1, Some(3..4))] {
        let mut s = phones_session("afl");
        s.outputs[1].first_channel = first;
        let a = dc_track(&mut s, 0.5, 0.0);
        dc_track(&mut s, 0.25, 0.0);
        let mut quiet = device(4);
        quiet.set_main_device_outputs(2);
        let (plain, _) = render(&mut quiet, &s, 0, 4);
        s.track_mut(a).unwrap().mixer.solo = true;
        let mut eng = device(4);
        eng.set_main_device_outputs(2);
        eng.set_playable_outputs(2, more.clone());
        let (main, physical) = render(&mut eng, &s, 0, 4);
        assert_eq!(main, plain, "{first} {more:?}: the main mix plays on");
        assert!(physical.iter().flatten().all(|x| *x == 0.0), "{first} {more:?}: heard nowhere");
        assert!(eng.listen_peaks().iter().all(|p| *p == 0.0), "{first} {more:?}: {:?}", &eng.listen_peaks()[..2]);
        // The device starts to play.
        eng.set_playable_outputs(2, std::iter::once(2..4));
        let (_, physical) = render(&mut eng, &s, 4 * BLOCK, 4);
        let path = &physical[usize::from(first)];
        assert!(settled(path) > 0.1, "{first}: heard once every output plays");
    }
}

/// The path plan coming or going with a latent aux: the listen bus goes on along a track's ramp,
/// with nothing repeated or skipped.
#[test]
fn the_listen_bus_repeats_nothing_when_the_path_plan_comes_or_goes_behind_a_latent_aux() {
    for mode in ["afl", "pfl"] {
        for entering in [true, false] {
            for latent_track in [false, true] {
                let mut s = phones_session(mode);
                let src = ramp_track(&mut s);
                s.track_mut(src).unwrap().mixer.solo = true;
                let (_, bus) = latent_aux(&mut s, 2);
                let fed = dc_track(&mut s, 0.0, 0.0);
                s.track_mut(fed).unwrap().mixer.output = Route::Bus(bus);
                if latent_track {
                    s.track_mut(fed).unwrap().mixer.inserts[0] = Some(lookahead());
                }
                let mut eng = device(4);
                eng.set_path_pdc_controlled();
                if !entering {
                    eng.replace_path_pdc(PreparedPathPdc::prepare(&s, BLOCK));
                }
                let (_, p1) = render(&mut eng, &s, 0, 8);
                assert_eq!(eng.path_pdc_active, !entering);
                let _ = eng.replace_path_pdc(if entering { PreparedPathPdc::prepare(&s, BLOCK) } else { None });
                let (_, p2) = render(&mut eng, &s, 8 * BLOCK, 8);
                assert_eq!(eng.path_pdc_active, entering);
                let path: Vec<f32> = p1[2].iter().chain(&p2[2]).copied().collect();
                let worst = path[4 * BLOCK..].windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs()).fold(0.0f32, f32::max);
                assert!(worst < 1e-3, "{mode} entering {entering}, latent track {latent_track}: a jump of {worst}");
            }
        }
    }
}

/// Into PFL from SIP, which keeps no pre-fader history, and a solo at once behind a wait longer
/// than the fade: it waits for the line to fill, then fades in with no step.
#[test]
fn a_pfl_solo_at_once_after_sip_fades_in_without_a_step() {
    for legacy in [true, false] {
        let mut s = phones_session("sip");
        let src = dc_track(&mut s, 0.25, 0.0);
        let slow = impulse_track(&mut s, 0);
        s.track_mut(slow).unwrap().mixer.inserts[..4].fill(Some(lookahead()));
        let mut eng = device(4);
        if legacy {
            eng.set_path_pdc_controlled();
        }
        let mut out = vec![vec![0.0f32; 64]; 2];
        let mut path = Vec::new();
        for b in 0..80 {
            if b == 40 {
                s.edit.solo_mode = "pfl".into();
            }
            if b == 41 {
                s.track_mut(src).unwrap().mixer.solo = true;
            }
            eng.render(&s, b * 64, 64, &mut out);
            path.extend_from_slice(&eng.hardware_output()[2][..64]);
        }
        let step = path.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0f32, f32::max);
        assert!(step < 0.01, "legacy {legacy}: a step of {step}");
        assert!(settled(&path) > 0.1, "legacy {legacy}: heard");
    }
}

/// A session with the main path as the AFL path, a latent aux, and a track on the main mix that is
/// never soloed, so any of it on the main path is the main mix come through.
fn main_path_with_a_latent_aux() -> Session {
    let mut s = phones_session("afl");
    s.edit.flags.retain(|f| !f.starts_with(AFL_PFL_PATH_KEY));
    s.edit.flags.insert(format!("{AFL_PFL_PATH_KEY}=Out 1-2"));
    latent_aux(&mut s, 4);
    let other = dc_track(&mut s, 0.5, 1.0);
    assert!(s.track(other).is_some());
    s
}

/// Unsoloing a monitored input on the main path: the main mix comes back as the bus fades out,
/// with no silence as long as a latent aux between them.
#[test]
fn unsoloing_a_monitored_input_beside_a_latent_aux_leaves_no_silence() {
    let mut s = main_path_with_a_latent_aux();
    let live = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let t = s.track_mut(live).unwrap();
    (t.mixer.input, t.mixer.input_monitor, t.mixer.solo, t.mixer.pan) = (Route::Hardware("In 1".into()), true, true, vec![-1.0]);
    let mut eng = device(4);
    eng.set_path_pdc_controlled();
    eng.input = vec![vec![0.25; BLOCK]];
    render(&mut eng, &s, 0, 8);
    s.track_mut(live).unwrap().mixer.solo = false;
    let (main, _) = render(&mut eng, &s, 8 * BLOCK, 4);
    let low = main[0].iter().zip(&main[1]).map(|(l, r)| l.abs().max(r.abs())).fold(f32::MAX, f32::min);
    assert!(low > 0.1, "the main path fell to {low}");
}

/// A monitored input that punches out while soloed on the main path hands over to the waiting
/// track with the main mix still out.
#[test]
fn a_punch_out_on_the_main_path_keeps_the_main_mix_out() {
    let mut s = main_path_with_a_latent_aux();
    let take = dc_track(&mut s, 0.125, -1.0);
    let t = s.track_mut(take).unwrap();
    (t.mixer.input, t.mixer.record_arm, t.mixer.solo) = (Route::Hardware("In 1".into()), true, true);
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    let mut eng = device(4);
    eng.set_path_pdc_controlled();
    (eng.recording, eng.input) = (true, vec![vec![0.25; BLOCK]]);
    let out_at = 8 * BLOCK as i64 + 100;
    eng.punch = Some(soundcraft_time::Range::new(0, out_at));
    let (main, _) = render(&mut eng, &s, 0, 16);
    // The other track is hard right: the right side stays silent while the solo has the main path.
    let leaked = main[1][2 * BLOCK..].iter().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(leaked < 1e-4, "{leaked} of the main mix came through at the punch-out");
}

/// An aux on a hardware input waits in its listen line under the path plan: its pan automation
/// is read at the time of the sound, as on the main mix.
#[test]
fn an_aux_on_an_input_pans_in_time_on_the_listen_bus() {
    let mut s = phones_session("afl");
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    let t = s.track_mut(aux).unwrap();
    (t.mixer.input, t.mixer.solo, t.mixer.automation_mode) = (Route::Hardware("In 1".into()), true, soundcraft_model::AutomationMode::Read);
    let lane = t.lane_mut(&soundcraft_model::AutoParam::Pan(0));
    lane.set_point(0, -1.0);
    lane.set_point(3000, -1.0);
    lane.set_point(3001, 1.0);
    let slow = impulse_track(&mut s, 0);
    s.track_mut(slow).unwrap().mixer.inserts[..4].fill(Some(lookahead()));
    let mut eng = device(4);
    eng.input = vec![vec![0.25; BLOCK]];
    let (main, physical) = render(&mut eng, &s, 0, 16);
    assert!(eng.path_pdc_active);
    let crossed = |c: &[f32]| c.iter().skip(1500).position(|x| x.abs() > 0.1).map(|i| i + 1500);
    assert!(crossed(&main[1]).is_some(), "panned across");
    assert_eq!(crossed(&physical[3]), crossed(&main[1]), "the pan moves with the sound");
}

/// A read that reaches further back than a delay line holds is silent only there: what the line
/// still holds comes through.
#[test]
fn a_read_past_what_a_line_holds_keeps_what_it_has() {
    let mut line = crate::strip::DelayLine::default();
    line.reserve(1);
    line.process(&mut [vec![1.0; 100]], 100);
    let mut out = vec![Vec::with_capacity(64)];
    line.read_back(&mut out, 132, 64);
    assert!(out[0][..32].iter().all(|x| *x == 0.0) && out[0][32..].iter().all(|x| *x == 1.0), "{:?}", out[0]);
}
