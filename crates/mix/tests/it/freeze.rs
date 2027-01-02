//! A frozen track sounds as it did, without its clips and plugins being played.
use craft_audio::AudioBuffer;
use soundcraft_midi::{Note, Sequence};
use soundcraft_mix::{FreezeError, FreezeRender, MAX_RENDER_SAMPLES, MixEngine, render_range, same_freeze, set_frozen_late, set_frozen_source};
use soundcraft_model::{
    AutoParam, AutomationKind, AutomationLane, AutomationMode, ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio, SourceId, TrackId,
    TrackKind,
};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: i64 = 48_000;

fn source(s: &mut Session, id: u64, channels: Vec<Vec<f32>>) -> SourceId {
    s.pool.insert(SourceId(id), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    SourceId(id)
}

fn insert(plugin: &str, params: &[(&str, f32)]) -> Option<Insert> {
    let mut i = Insert::new(plugin);
    i.params.extend(params.iter().map(|(k, v)| (k.to_string(), *v)));
    Some(i)
}

fn lane(param: AutoParam, points: &[(i64, f32)]) -> AutomationLane {
    let mut l = AutomationLane::new(param);
    points.iter().for_each(|(at, v)| l.set_point(*at, *v));
    l
}

/// "Vox" (audio in `format`), "Keys" (a synth) and "Other" (audio), all sending to the "Verb"
/// return, with delay-compensated inserts of different latencies, trims and automation.
struct Song {
    s: Session,
    vox: TrackId,
    keys: TrackId,
    verb: TrackId,
}

fn song(format: ChannelFormat) -> Song {
    let mut s = Session::default();
    let wave = |f: f32| (0..LEN).map(|i| 0.4 * (i as f32 * f).sin()).collect::<Vec<f32>>();
    let voice = source(&mut s, 902, (0..format.channels()).map(|c| wave(0.05 + 0.02 * c as f32)).collect());
    let bus = s.add_bus("Verb", ChannelFormat::Stereo);
    let send = |pre_fader: bool| Some(SendSlot { level_db: -3.0, pre_fader, ..SendSlot::new(Route::Bus(bus)) });
    let audio = |s: &mut Session, name: &str, format, from: i64| {
        let t = s.add_track(TrackKind::Audio, format, Some(name));
        let clip = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, voice, 0, from, LEN - from));
        t
    };
    let vox = audio(&mut s, "Vox", format, 5_000);
    let m = &mut s.track_mut(vox).unwrap().mixer;
    (m.volume_db, m.trim_db, m.phase_invert, m.automation_mode) = (-4.0, 2.0, true, AutomationMode::Read);
    m.inserts[0] = insert("maximizer", &[("threshold", -12.0)]);
    m.inserts[1] = insert("gain", &[]);
    m.sends[0] = send(true);
    s.track_mut(vox).unwrap().automation =
        vec![lane(AutoParam::Pan(0), &[(0, -0.5)]), lane(AutoParam::Plugin { slot: 1, param: "gain".into() }, &[(0, 0.0), (LEN / 2, -9.0)])];
    let other = audio(&mut s, "Other", format, 0);
    let m = &mut s.track_mut(other).unwrap().mixer;
    m.inserts[0] = insert("maximizer", &[("threshold", -3.0)]);
    m.sends[0] = send(false);
    let keys = s.add_track(TrackKind::Instrument, format, Some("Keys"));
    let clip = s.new_clip_id();
    let note = Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 960 };
    let t = s.track_mut(keys).unwrap();
    t.playlist_mut().unwrap().clips.push(Clip::midi(clip, "n", 3_000, 24_000, Sequence { notes: vec![note], ..Default::default() }));
    t.instrument = insert("subtractive_synth", &[("level", -9.0)]);
    t.mixer.sends[0] = send(false);
    t.mixer.automation_mode = AutomationMode::Read;
    t.automation = vec![
        lane(AutoParam::Volume, &[(0, -10.0), (LEN / 4, 0.0)]),
        lane(AutoParam::Plugin { slot: u8::MAX, param: "trim".into() }, &[(0, -6.0), (LEN / 4, 3.0)]),
    ];
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Verb"));
    let m = &mut s.track_mut(verb).unwrap().mixer;
    (m.input, m.output, m.volume_db) = (Route::Bus(bus), Route::Main, -2.0);
    m.inserts[0] = insert("plate_reverb", &[]);
    m.inserts[1] = insert("maximizer", &[("threshold", -6.0)]);
    Song { s, vox, keys, verb }
}

fn frozen(s: &Session, track: TrackId) -> Vec<Vec<f32>> {
    let mut r = FreezeRender::new(s, track).unwrap();
    r.step(|| true).unwrap().unwrap()
}

pub(super) fn freeze(s: &mut Session, track: TrackId) {
    let mut r = FreezeRender::new(s, track).unwrap();
    let audio = r.step(|| true).unwrap().unwrap();
    let id = source(s, 1_000 + track.0, audio);
    set_frozen_source(s, track, Some(id));
    set_frozen_late(s, track, r.late());
}

fn mix(s: &Session) -> Vec<Vec<f32>> {
    render_range(s, Range::new(0, 2 * LEN), 1024)
}

fn loudest(a: &[Vec<f32>]) -> f32 {
    a.iter().flatten().fold(0.0, |m, x| m.max(x.abs()))
}

fn difference(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).flat_map(|(x, y)| x.iter().zip(y)).fold(0.0, |m, (x, y)| m.max((x - y).abs()))
}

#[test]
fn the_mix_sounds_the_same_with_any_of_its_tracks_frozen() {
    for format in [ChannelFormat::Mono, ChannelFormat::Stereo] {
        let Song { s, vox, keys, verb } = song(format);
        let live = mix(&s);
        assert!(loudest(&live) > 0.1);
        for tracks in [vec![vox], vec![keys], vec![verb], vec![vox, keys, verb], vec![verb, vox]] {
            let mut f = s.clone();
            tracks.iter().for_each(|t| freeze(&mut f, *t));
            let off = difference(&live, &mix(&f));
            assert!(off < 1e-4, "{format:?}, {tracks:?} frozen: {off}");
        }
    }
}

/// A headphone mix on its own outputs, fed by sends before and after the fader.
#[test]
fn a_headphone_mix_sounds_the_same_with_the_tracks_it_hears_frozen() {
    let Song { mut s, vox, keys, .. } = song(ChannelFormat::Stereo);
    s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
    for (track, pre_fader) in [(vox, false), (keys, true)] {
        s.track_mut(track).unwrap().mixer.sends[1] = Some(SendSlot { level_db: -3.0, pre_fader, ..SendSlot::new(Route::Hardware("Phones".into())) });
    }
    // In blocks as long as those a freeze is made in, as plugin automation moves once per block.
    let phones = |s: &Session| {
        let mut e = MixEngine::new(48_000.0, 1024);
        e.set_hardware_channels(4);
        let (mut out, mut heard) = (vec![vec![0.0f32; 1024]; 2], vec![Vec::new(); 2]);
        for at in (0..LEN + 4_800).step_by(1024) {
            e.render(s, at, 1024, &mut out);
            heard.iter_mut().zip(&e.hardware_output()[2..]).for_each(|(h, o)| h.extend_from_slice(&o[..1024]));
        }
        heard
    };
    let live = phones(&s);
    assert!(loudest(&live) > 0.1);
    for tracks in [vec![vox], vec![keys], vec![vox, keys]] {
        let mut f = s.clone();
        tracks.iter().for_each(|t| freeze(&mut f, *t));
        let off = difference(&live, &phones(&f));
        assert!(off < 1e-4, "{tracks:?} frozen: {off}");
    }
}

/// The render has no delay, the live plugins do: each curve still acts on the same sound.
#[test]
fn automation_acts_on_the_same_sound_of_a_frozen_track_as_behind_its_plugins() {
    let trim = AutoParam::Plugin { slot: u8::MAX, param: "trim".into() };
    let db = [-30.0, 0.0];
    for on_return in [false, true] {
        let Song { mut s, vox, keys, verb } = song(ChannelFormat::Stereo);
        let track = if on_return { verb } else { vox };
        let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("Leads"));
        if !on_return {
            // A reverb's slow movement starts with the mix, so it falls elsewhere when the mix gets less late.
            s.track_mut(verb).unwrap().mixer.inserts.iter_mut().for_each(|i| *i = None);
        }
        let t = s.track_mut(track).unwrap();
        t.mixer.vca = Some(vca.0);
        // 10 ms late, and later than every other track.
        t.mixer.inserts[2] = insert("compressor", &[("ratio", 1.0), ("lookahead", 10.0)]);
        for (on, param, [from, to]) in [
            (track, AutoParam::Volume, db),
            (track, trim.clone(), db),
            (track, AutoParam::Mute, [1.0, 0.0]),
            (track, AutoParam::Pan(0), [-1.0, 1.0]),
            (vca, AutoParam::Volume, db),
            (vca, AutoParam::Mute, [1.0, 0.0]),
            (vox, AutoParam::SendLevel(0), db),
            (vox, AutoParam::SendMute(0), [1.0, 0.0]),
        ] {
            let mut s = s.clone();
            let t = s.track_mut(on).unwrap();
            t.mixer.automation_mode = AutomationMode::Read;
            let lane = t.lane_mut(&param);
            lane.points.clear();
            // Off the block grid, in the middle of the sound.
            lane.set_point(20_099, from);
            lane.set_point(20_100, to);
            let live = mix(&s);
            for tracks in [vec![track], vec![vox, keys, verb]] {
                let mut f = s.clone();
                tracks.iter().for_each(|t| freeze(&mut f, *t));
                let off = difference(&live, &mix(&f));
                assert!(off < 1e-4, "{param:?} of {on:?}, {tracks:?} frozen: {off}");
            }
        }
    }
}

/// The render can have delay left in it: that of the plugins while delay compensation is off, and that of
/// a return which feeds the frozen one. Sounds that aren't equally late can meet in it, too.
#[test]
fn automation_acts_on_the_same_sound_of_a_render_with_delay_left_in_it() {
    let late = || insert("compressor", &[("ratio", 1.0), ("lookahead", 10.0)]);
    for case in ["no compensation", "a chain", "a chain and a dry send", "a chain that opens later", "a lookahead that rises later"] {
        let compensated = case != "no compensation";
        let Song { mut s, vox, keys, verb } = song(ChannelFormat::Stereo);
        s.edit.delay_compensation = compensated;
        s.track_mut(vox).unwrap().mixer.inserts[2] = late();
        s.track_mut(verb).unwrap().mixer.inserts = vec![late()];
        let bus = s.add_bus("Sub", ChannelFormat::Stereo);
        let sum = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Sum"));
        let m = &mut s.track_mut(sum).unwrap().mixer;
        (m.input, m.output) = (Route::Bus(bus), Route::Main);
        let send = || Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(bus)) });
        let v = s.track_mut(verb).unwrap();
        if case == "a chain that opens later" {
            v.mixer.sends[0] = send();
            v.mixer.automation_mode = AutomationMode::Read;
            v.automation = vec![lane(AutoParam::SendLevel(0), &[(0, -200.0), (9_999, -200.0), (10_000, 0.0)])];
        } else {
            v.mixer.output = Route::Bus(bus);
        }
        if case == "a chain and a dry send" {
            s.track_mut(keys).unwrap().mixer.sends[1] = send();
        }
        if case == "a lookahead that rises later" {
            // (after the last clip)
            let t = s.track_mut(vox).unwrap();
            t.mixer.inserts[2] = insert("compressor", &[("ratio", 1.0), ("lookahead", 0.0)]);
            t.automation.push(lane(AutoParam::Plugin { slot: 2, param: "lookahead".into() }, &[(0, 0.0), (LEN + 500, 0.0), (LEN + 501, 10.0)]));
        }
        let track = if case.contains("chain") { sum } else { vox };
        for (param, [from, to]) in [(AutoParam::Volume, [-30.0, 0.0]), (AutoParam::Mute, [1.0, 0.0]), (AutoParam::Pan(0), [-1.0, 1.0])] {
            let mut s = s.clone();
            let t = s.track_mut(track).unwrap();
            t.mixer.automation_mode = AutomationMode::Read;
            let lane = t.lane_mut(&param);
            lane.points.clear();
            lane.set_point(20_099, from);
            lane.set_point(20_100, to);
            let live = mix(&s);
            freeze(&mut s, track);
            let off = difference(&live, &mix(&s));
            assert!(off < 1e-4, "{case}, {param:?}: {off}");
        }
    }
}

#[test]
fn a_frozen_track_plays_only_its_render() {
    let Song { mut s, vox, .. } = song(ChannelFormat::Stereo);
    s.tracks.retain(|t| t.id == vox);
    let id = source(&mut s, 7, vec![vec![0.25; LEN as usize]; 2]);
    set_frozen_source(&mut s, vox, Some(id));
    let t = s.track_mut(vox).unwrap();
    t.automation.clear();
    t.mixer.volume_db = 0.0;
    let mut e = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    e.render(&s, 20_000, 512, &mut out);
    assert!(out.iter().flatten().all(|x| (x - 0.25).abs() < 1e-6), "neither the clips nor the plugins are heard");
    assert_eq!(e.latency, 0, "and the plugins delay nothing");
    e.render(&s, LEN - 100, 512, &mut out);
    assert!(out[0][..100].iter().all(|x| *x > 0.2) && out[0][100..].iter().all(|x| *x == 0.0), "it ends where the render does");
    // The mute and the fader are live.
    s.track_mut(vox).unwrap().mixer.mute = true;
    e.render(&s, 20_000, 512, &mut out);
    assert_eq!(loudest(&out), 0.0);
}

#[test]
fn a_track_that_may_hear_something_else_plays_live() {
    let Song { mut s, vox, verb, .. } = song(ChannelFormat::Stereo);
    let id = source(&mut s, 7, vec![vec![0.0; LEN as usize]; 2]);
    set_frozen_source(&mut s, verb, Some(id));
    // Only the return is heard, and its (silent) render is what plays.
    s.tracks.iter_mut().filter(|t| t.id != verb).for_each(|t| t.mixer.output = Route::None);
    assert_eq!(loudest(&mix(&s)), 0.0);
    let live = |change: fn(&mut soundcraft_model::Mixer)| {
        let mut s = s.clone();
        change(&mut s.track_mut(vox).unwrap().mixer);
        loudest(&mix(&s))
    };
    assert!(live(|m| m.solo = true) > 0.01, "a solo changes what reaches the return");
    assert!(live(|m| m.input_monitor = true) > 0.01, "and so does live input");
    // An aux on a hardware input plays it at all times.
    let mic = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(mic).unwrap().mixer.output = s.track(verb).unwrap().mixer.input.clone();
    assert_eq!(loudest(&mix(&s)), 0.0);
    s.track_mut(mic).unwrap().mixer.input = Route::Hardware("In 3".into());
    assert!(loudest(&mix(&s)) > 0.01, "also one that hears it without a button");
}

#[test]
fn a_freeze_keeps_the_tail_and_stops_when_it_is_quiet() {
    let Song { mut s, vox, verb, .. } = song(ChannelFormat::Mono);
    let dry = frozen(&s, vox);
    assert_eq!(dry.len(), 1);
    assert!((LEN as usize - 5_000..LEN as usize + 100).contains(&dry[0].len()), "{}", dry[0].len());
    let wet = frozen(&s, verb);
    assert!(wet[0].len() > dry[0].len() + 4_800, "the reverb rings on");
    // Something that never stops sounding ends some time after the session does.
    s.track_mut(vox).unwrap().mixer.inserts[2] = insert("signal_generator", &[]);
    let endless = frozen(&s, vox)[0].len();
    assert!(endless > 10 * LEN as usize && endless < 60 * LEN as usize, "{endless}");
}

#[test]
fn a_track_too_long_or_with_nothing_on_it_is_refused() {
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let why = |s: &Session| FreezeRender::new(s, t).err();
    assert_eq!(why(&s), Some(FreezeError::Empty));
    let clip = s.new_clip_id();
    let len = (MAX_RENDER_SAMPLES / 2) as i64 + 1;
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, "long", SourceId(1), 0, 0, len));
    assert_eq!(why(&s), Some(FreezeError::TooLong));
}

#[test]
fn only_changes_that_were_rendered_make_a_freeze_stale() {
    let Song { s, vox, verb, keys } = song(ChannelFormat::Stereo);
    let same = |track, change: &dyn Fn(&mut Session)| {
        let mut b = s.clone();
        change(&mut b);
        same_freeze(&s, &b, track)
    };
    let clip = s.track(vox).unwrap().clips()[0].id;
    let mixer = |t: TrackId, f: fn(&mut soundcraft_model::Mixer)| move |s: &mut Session| f(&mut s.track_mut(t).unwrap().mixer);
    for (change, vox_same, verb_same) in [
        (&mixer(vox, |m| m.volume_db = -20.0) as &dyn Fn(&mut Session), true, false),
        (&mixer(vox, |m| m.trim_db = 0.0), false, false),
        (&mixer(vox, |m| m.inserts[1] = None), false, false),
        (&mixer(vox, |m| m.solo = true), true, true),
        (&mixer(verb, |m| m.volume_db = -20.0), true, true),
        (&mixer(keys, |m| m.mute = true), true, false),
        (&|s: &mut Session| s.track_mut(vox).unwrap().name = "Lead".into(), true, true),
        (&|s: &mut Session| s.tracks.swap(0, 2), true, true),
        (&|s: &mut Session| _ = s.add_bus("Spare", ChannelFormat::Stereo), true, true),
        (&|s: &mut Session| s.busses[0].format = ChannelFormat::Mono, true, false),
        (&|s: &mut Session| _ = s.edit.values.insert(soundcraft_mix::LFE_LOWPASS_KEY.into(), 40.0), true, false),
        (&|s: &mut Session| s.find_clip_mut(clip).unwrap().start += 100, false, false),
        (&|s: &mut Session| s.find_clip_mut(clip).unwrap().color = Some([1, 2, 3]), true, true),
        (
            &|s: &mut Session| {
                s.edit.values.insert(format!("clip_fx.{}.gain", clip.0), 3.0);
            },
            false,
            false,
        ),
        (
            &|s: &mut Session| {
                s.edit.values.insert("clip_fx.99999.gain".into(), 3.0);
            },
            true,
            true,
        ),
        (&|s: &mut Session| s.edit.set_flag(&format!("clip_gain.bypass.{}", clip.0), true), false, false),
        (&|s: &mut Session| s.track_mut(vox).unwrap().automation[0].set_point(9, -1.0), true, false),
        (&|s: &mut Session| s.track_mut(vox).unwrap().automation[1].set_point(9, -1.0), false, false),
    ]
    .into_iter()
    {
        assert_eq!((same(vox, change), same(verb, change)), (vox_same, verb_same));
    }
}

/// A track in Write mode is heard at its fader, and at its volume lane while Volume is switched off in the Automation window.
#[test]
fn the_volume_switch_makes_a_freeze_stale_while_a_feeder_writes() {
    let Song { mut s, keys, verb, .. } = song(ChannelFormat::Stereo);
    for (mode, same) in [(AutomationMode::Read, true), (AutomationMode::Write, false)] {
        s.track_mut(keys).unwrap().mixer.automation_mode = mode;
        let mut off = s.clone();
        off.edit.set_flag(AutomationKind::Volume.off_flag(), true);
        assert_eq!(difference(&frozen(&s, verb), &frozen(&off, verb)) == 0.0, same, "{mode:?}: the sound");
        assert_eq!((same_freeze(&s, &off, verb), same_freeze(&off, &s, verb)), (same, same), "{mode:?}");
        assert!(same_freeze(&s, &off, keys), "{mode:?}: a track's own volume is not in its render");
    }
}

#[test]
fn a_frozen_return_comes_back_in_time_after_a_solo() {
    let Song { mut s, vox, verb, .. } = song(ChannelFormat::Stereo);
    // A ramp tells where in the render a sample is from.
    let ramp: Vec<f32> = (0..LEN).map(|i| i as f32 / LEN as f32).collect();
    let id = source(&mut s, 7, vec![ramp; 2]);
    set_frozen_source(&mut s, verb, Some(id));
    s.tracks.iter_mut().filter(|t| t.id != verb).for_each(|t| t.mixer.output = Route::None);
    s.track_mut(verb).unwrap().mixer.volume_db = 0.0;
    let mut e = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    let mut whole = Vec::new();
    for block in 0..40 {
        s.track_mut(vox).unwrap().mixer.solo = (10..30).contains(&block);
        e.render(&s, block * 512, 512, &mut out);
        whole.extend_from_slice(&out[0]);
    }
    assert!(e.latency > 0, "the other tracks have latency");
    let back = &whole[30 * 512..];
    let step = 1.0 / LEN as f32;
    assert!(back.windows(2).all(|w| (w[1] - w[0] - step).abs() < step / 2.0), "from the first sample on it goes on evenly");
}

#[test]
fn a_frozen_return_comes_back_in_time_next_to_a_slower_one() {
    let Song { mut s, vox, verb, .. } = song(ChannelFormat::Stereo);
    let ramp: Vec<f32> = (0..LEN).map(|i| i as f32 / LEN as f32).collect();
    let id = source(&mut s, 7, vec![ramp; 2]);
    set_frozen_source(&mut s, verb, Some(id));
    s.tracks.iter_mut().filter(|t| t.id != verb).for_each(|t| t.mixer.output = Route::None);
    s.track_mut(verb).unwrap().mixer.volume_db = 0.0;
    let slow = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Slow"));
    s.track_mut(slow).unwrap().mixer.inserts[0] = insert("maximizer", &[]);
    let whole = played(&mut s, false, |s, block| s.track_mut(vox).unwrap().mixer.solo = (10..30).contains(&block));
    let back = &whole[0][30 * 512..];
    let step = 1.0 / LEN as f32;
    assert!(back.windows(2).all(|w| (w[1] - w[0] - step).abs() < step / 2.0), "from the first sample on it goes on evenly");
}

/// 40 blocks played in one go, with `each` changing the session before every block.
/// Playback, of blocks 24 to 33 over and over when it loops.
fn played(s: &mut Session, looped: bool, mut each: impl FnMut(&mut Session, i64)) -> Vec<Vec<f32>> {
    let mut e = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0f32; 512]; 2];
    let mut whole = vec![Vec::new(); 2];
    for block in 0..40 {
        each(s, block);
        let at = if looped && block >= 34 { block - 10 } else { block };
        e.render(s, at * 512, 512, &mut out);
        whole.iter_mut().zip(&out).for_each(|(w, o)| w.extend_from_slice(o));
    }
    whole
}

/// A return's render waits for the late buses, and what fills its delay when it joins goes through the fader too.
#[test]
fn a_return_frozen_while_its_fader_moves_goes_on_with_the_same_ride() {
    let Song { mut s, vox, verb, .. } = song(ChannelFormat::Stereo);
    // Plugin automation moves once per block, and a freeze renders in blocks of its own size.
    s.track_mut(vox).unwrap().automation.retain(|l| !matches!(l.param, AutoParam::Plugin { .. }));
    let t = s.track_mut(verb).unwrap();
    // Only the fader is compared here, not the reverb's own slow movement.
    t.mixer.inserts[0] = None;
    t.mixer.automation_mode = AutomationMode::Read;
    // Every sample of the ride has its own level, and the freeze falls into it.
    t.automation = vec![lane(AutoParam::Volume, &[(14_000, -12.0), (17_000, 0.0)])];
    // Its VCA Master mutes it now and then on the way.
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("Returns"));
    s.track_mut(verb).unwrap().mixer.vca = Some(vca.0);
    let v = s.track_mut(vca).unwrap();
    v.mixer.automation_mode = AutomationMode::Read;
    v.automation = vec![lane(AutoParam::Mute, &(0..300).map(|i| (12_000 + i * 20, (i % 2) as f32)).collect::<Vec<_>>())];
    let live = played(&mut s, false, |_, _| ());
    let audio = frozen(&s, verb);
    let render = source(&mut s, 1_000, audio);
    let joined = played(&mut s, false, |s, block| {
        if block == 30 {
            set_frozen_source(s, verb, Some(render));
        }
    });
    let off = difference(&live, &joined);
    assert!(off < 1e-4, "off by {off}");
}

/// A monitored input skips delay compensation. The render that plays again after it must not.
#[test]
fn a_frozen_track_is_in_time_again_after_its_input_was_monitored() {
    let Song { mut s, vox, .. } = song(ChannelFormat::Stereo);
    // Nothing that sounds on after the input: not even a return.
    let m = &mut s.track_mut(vox).unwrap().mixer;
    (m.sends[0], m.input) = (None, Route::Hardware("In 1".into()));
    freeze(&mut s, vox);
    let mut last_blocks = |monitored: std::ops::Range<i64>| {
        let mut e = MixEngine::new(48_000.0, 512);
        e.input = vec![vec![0.5; 512]; 2];
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut last = vec![Vec::new(); 2];
        for block in 0..40 {
            s.track_mut(vox).unwrap().mixer.input_monitor = monitored.contains(&block);
            e.render(&s, block * 512, 512, &mut out);
            if block >= 27 {
                last.iter_mut().zip(&out).for_each(|(l, o)| l.extend_from_slice(o));
            }
        }
        last
    };
    let undisturbed = last_blocks(0..0);
    assert!(loudest(&undisturbed) > 0.1);
    let off = difference(&undisturbed, &last_blocks(15..25));
    assert!(off < 1e-4, "off by {off}");
}

/// Freezing takes the latency of the track's plugins out of the mix, and what it plays then waits
/// that much longer: nothing may drop out meanwhile, neither from the track nor from its sends.
#[test]
fn freezing_a_track_while_it_plays_is_not_heard() {
    let Song { mut s, vox, keys, .. } = song(ChannelFormat::Stereo);
    // Plugin automation moves once per block, and a freeze renders in blocks of its own size.
    s.track_mut(vox).unwrap().automation.retain(|l| !matches!(l.param, AutoParam::Plugin { .. }));
    s.track_mut(keys).unwrap().mixer.sends[0].as_mut().unwrap().pre_fader = true;
    let live = played(&mut s, false, |_, _| ());
    assert!(loudest(&live) > 0.1);
    for id in s.tracks.iter().filter(|t| t.kind != TrackKind::Aux).map(|t| t.id).collect::<Vec<_>>() {
        let mut s = s.clone();
        let audio = frozen(&s, id);
        let render = source(&mut s, 800 + id.0, audio);
        let joined = played(&mut s, false, |s, block| {
            if block == 30 {
                set_frozen_source(s, id, Some(render));
            }
        });
        let off = live.iter().flatten().zip(joined.iter().flatten()).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(off < 1e-4, "{}: off by {off}", s.track(id).unwrap().name);
    }
}

#[test]
fn notes_moved_later_than_their_clip_are_in_the_render() {
    let Song { mut s, keys, .. } = song(ChannelFormat::Stereo);
    s.edit.values.insert(format!("midi.offset.{}", keys.0), 5.0 * 48_000.0);
    let audio = frozen(&s, keys);
    assert!(audio[0].len() > 5 * 48_000 && loudest(&audio) > 0.01);
}

#[test]
fn an_echo_that_comes_after_a_long_gap_is_in_the_render() {
    let mut s = Session::default();
    let hit = source(&mut s, 902, vec![vec![0.01; 24_000]; 2]);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "hit", hit, 0, LEN, 24_000));
    for slot in tr.mixer.inserts.iter_mut().take(2) {
        *slot = insert("mod_delay", &[("time", 2000.0), ("feedback", 0.0), ("mix", 100.0)]);
    }
    let range = Range::new(0, 6 * LEN);
    let live = loudest(&render_range(&s, range, 1024));
    freeze(&mut s, t);
    let frozen = loudest(&render_range(&s, range, 1024));
    assert!(live > 0.005 && frozen > 0.005, "live {live}, frozen {frozen}");
}

#[test]
fn freezing_the_slowest_track_while_it_plays_moves_no_other() {
    let Song { s, vox, .. } = song(ChannelFormat::Stereo);
    let slowest = |s: &mut Session| {
        s.track_mut(vox).unwrap().automation.retain(|l| !matches!(l.param, AutoParam::Plugin { .. }));
        // Vox alone delays the others now.
        for t in s.tracks.iter_mut().filter(|t| t.id != vox) {
            t.mixer.inserts.iter_mut().for_each(|i| *i = None);
        }
    };
    let mut live = s.clone();
    slowest(&mut live);
    let audio = frozen(&live, vox);
    let mut changed = live.clone();
    let id = source(&mut changed, 1_000, audio);
    for looped in [false, true] {
        let expected = played(&mut live, looped, |_, _| ());
        assert!(loudest(&expected) > 0.1);
        let heard = played(&mut changed.clone(), looped, |s, block| {
            if block == 30 {
                set_frozen_source(s, vox, Some(id));
            }
        });
        let off = difference(&expected, &heard);
        assert!(off < 1e-4, "looped: {looped}, off by {off}");
    }
}

#[test]
fn a_missing_plugin_is_noticed_wherever_the_render_plays_it() {
    let Song { mut s, vox, verb, .. } = song(ChannelFormat::Stereo);
    let left_out = |s: &Session| {
        let mut r = FreezeRender::new(s, verb).unwrap();
        r.step(|| true).unwrap();
        r.plugin_left_out().map(|(t, _)| t)
    };
    assert_eq!(left_out(&s), None);
    // Vox reaches the return by its pre-fader send, muted or not.
    s.track_mut(vox).unwrap().mixer.mute = true;
    let render = frozen(&s, vox);
    s.track_mut(vox).unwrap().mixer.inserts[1] = insert("clap:not.installed", &[]);
    assert_eq!(left_out(&s), Some(vox));
    // Frozen, it plays its render and needs no plugin.
    let id = source(&mut s, 1_000, render);
    set_frozen_source(&mut s, vox, Some(id));
    assert_eq!(left_out(&s), None);
    // Nor is it missed when what a muted Vox sends goes elsewhere.
    set_frozen_source(&mut s, vox, None);
    let elsewhere = s.add_bus("Cue", ChannelFormat::Stereo);
    s.track_mut(vox).unwrap().mixer.sends[0].as_mut().unwrap().target = Route::Bus(elsewhere);
    assert_eq!(left_out(&s), None);
}

/// A frozen track plays its render in the freeze of its return, and that can go on after a long gap:
/// a render in memory, and one read from its file.
#[test]
fn a_late_echo_of_a_frozen_track_is_in_the_freeze_of_its_return() {
    let mut s = Session::default();
    let hit = source(&mut s, 902, vec![vec![0.01; 24_000]; 2]);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let verb = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let bus = Route::Bus(s.add_bus("Verb", ChannelFormat::Stereo));
    s.track_mut(verb).unwrap().mixer.input = bus.clone();
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.mixer.output = bus;
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "hit", hit, 0, 0, 24_000));
    // The render of a plugin with an echo after 9 seconds.
    let echo = [vec![0.01; 24_000], vec![0.0; 9 * LEN as usize], vec![0.01; 24_000]].concat();
    let render = source(&mut s, 903, vec![echo; 2]);
    set_frozen_source(&mut s, t, Some(render));
    let mut from_file = s.clone();
    let format = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(craft_audio::BitDepth::Float32);
    let path = std::env::temp_dir().join(format!("soundcraft-late-echo-{}.wav", std::process::id()));
    std::fs::write(&path, craft_audio::encode(&s.pool.get(render).unwrap().buffer, &format).unwrap()).unwrap();
    from_file.pool.insert(render, soundcraft_mix::open_streamed(&path, 48_000, 0).unwrap().unwrap());
    let range = Range::new(0, 11 * LEN);
    let live = render_range(&s, range, 1024);
    assert!(live[0][9 * LEN as usize..].iter().any(|x| x.abs() > 0.005));
    for mut s in [s, from_file] {
        freeze(&mut s, verb);
        assert!(difference(&live, &render_range(&s, range, 1024)) < 1e-4);
    }
    let _ = std::fs::remove_file(path);
}

/// Only a plugin that is played can ring on: a bypassed one's tail must not add to the render.
#[test]
fn a_bypassed_plugins_tail_does_not_make_the_render_longer() {
    let mut s = Session::default();
    let hit = source(&mut s, 902, vec![vec![0.5; 24_000]; 2]);
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let clip = s.new_clip_id();
    let tr = s.track_mut(t).unwrap();
    tr.playlist_mut().unwrap().clips.push(Clip::audio(clip, "hit", hit, 0, 0, 24_000));
    let blocks = |s: &Session| {
        let mut r = FreezeRender::new(s, t).unwrap();
        let mut n = 0;
        r.step(|| {
            n += 1;
            true
        })
        .unwrap();
        n
    };
    let none = blocks(&s);
    s.track_mut(t).unwrap().mixer.inserts[0] = insert("mod_delay", &[("time", 2000.0), ("feedback", 90.0), ("mix", 0.0)]);
    let played = blocks(&s);
    s.track_mut(t).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = true;
    let bypassed = blocks(&s);
    assert!(played > none, "the test plugin says that it rings on");
    assert_eq!(bypassed, none);
}

/// A clip whose effects look ahead is read early, live and for a freeze: it lies where it did, and is there at once
/// when the track plays live again, also just before the clip starts.
#[test]
fn a_clip_with_lookahead_stays_in_place_frozen_and_when_unfrozen_during_playback() {
    let Song { mut s, vox, .. } = song(ChannelFormat::Stereo);
    let start = s.track(vox).unwrap().clips()[0].start;
    s.track_mut(vox).unwrap().mixer.inserts.iter_mut().for_each(|i| *i = None);
    let plain = mix(&s);
    let clip = s.track(vox).unwrap().clips()[0].id.0;
    // (the clip effects' own gain: the compressor's would glide to its value in a mix that has just started)
    for (param, value) in [("comp.lookahead", 10.0), ("comp.ratio", 1.0), ("gain", 6.0)] {
        s.edit.values.insert(format!("clip_fx.{clip}.{param}"), value);
    }
    let live = mix(&s);
    assert!(difference(&plain, &live) > 0.05, "the effects are heard");
    let mut f = s.clone();
    freeze(&mut f, vox);
    let off = difference(&live, &mix(&f));
    assert!(off < 1e-4, "frozen: {off}");

    const N: i64 = 256;
    for at in [start / N - 1, start / N, (start + LEN / 4) / N] {
        let (mut stays, mut thaws) = (MixEngine::new(48_000.0, N as usize), MixEngine::new(48_000.0, N as usize));
        let (mut a, mut b) = (vec![vec![0.0; N as usize]; 2], vec![vec![0.0; N as usize]; 2]);
        for block in 0..at + 20 {
            stays.render(&s, block * N, N as usize, &mut a);
            thaws.render(if block < at { &f } else { &s }, block * N, N as usize, &mut b);
            let off = difference(&a, &b);
            assert!(off < 1e-4, "live again from block {at}, block {block}: {off}");
        }
    }
}
