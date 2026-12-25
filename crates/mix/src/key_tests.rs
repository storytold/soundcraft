//! Sidechains: what an insert hears, when, and in which order strips are rendered for it.

use super::*;
use craft_audio::AudioBuffer;
use soundcraft_model::{Clip, ClipId, Insert, SendSlot, SourceId};
use std::sync::Arc;

const RATE: usize = 48_000;

/// A mono track that plays `wave`.
fn track(s: &mut Session, name: &str, wave: impl Fn(usize) -> f32) -> TrackId {
    let data: Vec<f32> = (0..RATE).map(wave).collect();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
    let id = SourceId(s.alloc());
    s.pool.insert(id, Arc::new(soundcraft_model::SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![data] })));
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(ClipId(id.0 + 10_000), name, id, 0, 0, RATE as i64));
    s.track_mut(t).unwrap().mixer.output = Route::Main;
    t
}

fn sine(level: f32) -> impl Fn(usize) -> f32 {
    move |i| (i as f32 * 0.05).sin() * level
}

/// Loud in the second quarter of the second only.
fn hits(i: usize) -> f32 {
    if (RATE / 4..RATE / 2).contains(&i) { sine(0.9)(i) } else { 0.0 }
}

fn gate(s: &mut Session, t: TrackId, source: KeySource) {
    let mut ins = Insert::new("expander_gate");
    for (k, v) in [("threshold", -20.0), ("attack", 0.1), ("hold", 0.0), ("release", 10.0), ("range", 80.0), ("ratio", 20.0)] {
        ins.params.insert(k.into(), v);
    }
    assert!(set_key_source(&mut ins, Some(source)));
    s.track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
}

fn delay(s: &mut Session, t: TrackId, slot: usize) -> usize {
    let mut ins = Insert::new("compressor");
    ins.params.insert("lookahead".into(), 5.0);
    ins.params.insert("threshold".into(), 0.0);
    ins.params.insert("makeup".into(), 0.0);
    s.track_mut(t).unwrap().mixer.inserts[slot] = Some(ins);
    let mut made = create_instance("compressor", None, RATE as f32, 512, 1).unwrap();
    made.plugin.set_param("lookahead", 5.0);
    made.plugin.latency()
}

fn peak(out: &[Vec<f32>], from: f64, to: f64) -> f32 {
    let at = |s: f64| (s * RATE as f64) as usize;
    out[0][at(from)..at(to)].iter().fold(0.0, |m: f32, x| m.max(x.abs()))
}

fn play(s: &Session) -> Vec<Vec<f32>> {
    render_range(s, Range::new(0, RATE as i64), 512)
}

/// A pad behind a gate that opens with the hits: silent before and after them.
fn assert_gated(out: &[Vec<f32>], why: &str) {
    assert!(peak(out, 0.05, 0.24) < 1e-3, "{why}: closed before ({})", peak(out, 0.05, 0.24));
    assert!(peak(out, 0.3, 0.45) > 0.1, "{why}: open with the key ({})", peak(out, 0.3, 0.45));
    assert!(peak(out, 0.7, 0.95) < 1e-3, "{why}: closed after ({})", peak(out, 0.7, 0.95));
}

#[test]
fn a_gate_opens_with_a_muted_track_wherever_that_one_is_in_the_session() {
    for key_first in [true, false] {
        let mut s = Session::default();
        let (a, b) = if key_first {
            let k = track(&mut s, "Key", hits);
            (track(&mut s, "Pad", sine(0.5)), k)
        } else {
            let p = track(&mut s, "Pad", sine(0.5));
            (p, track(&mut s, "Key", hits))
        };
        s.track_mut(b).unwrap().mixer.mute = true;
        gate(&mut s, a, KeySource::Track(b));
        assert_gated(&play(&s), "a track");
    }
}

#[test]
fn a_bus_is_heard_as_its_outputs_and_sends() {
    for send in [false, true] {
        let mut s = Session::default();
        let bus = s.add_bus("Key", ChannelFormat::Stereo);
        let pad = track(&mut s, "Pad", sine(0.5));
        let key = track(&mut s, "Hits", hits);
        let m = &mut s.track_mut(key).unwrap().mixer;
        m.output = if send { Route::None } else { Route::Bus(bus) };
        if send {
            m.sends[0] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(bus)) });
        }
        gate(&mut s, pad, KeySource::Bus(bus));
        assert_gated(&play(&s), "a bus");
        if send {
            s.track_mut(key).unwrap().mixer.sends[0].as_mut().unwrap().mute = true;
        } else {
            s.track_mut(key).unwrap().mixer.mute = true;
        }
        assert!(peak(&play(&s), 0.05, 0.95) < 1e-3, "nothing on the bus, nothing opens");
    }
}

#[test]
fn an_aux_and_a_master_fader_listen_too() {
    let mut s = Session::default();
    let bus = s.add_bus("Pads", ChannelFormat::Stereo);
    let pad = track(&mut s, "Pad", sine(0.5));
    let key = track(&mut s, "Hits", hits);
    s.track_mut(key).unwrap().mixer.mute = true;
    s.track_mut(pad).unwrap().mixer.output = Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    let m = &mut s.track_mut(aux).unwrap().mixer;
    (m.input, m.output) = (Route::Bus(bus), Route::Main);
    gate(&mut s, aux, KeySource::Track(key));
    assert_gated(&play(&s), "an aux");
    s.track_mut(aux).unwrap().mixer.inserts[0] = None;
    let master = s.tracks.iter().find(|t| t.kind == TrackKind::Master).map(|t| t.id);
    let master = master.unwrap_or_else(|| s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master")));
    gate(&mut s, master, KeySource::Track(key));
    assert_gated(&play(&s), "a master fader");
}

/// An aux listening to another aux that comes after it in the session is rendered after that one.
#[test]
fn auxes_are_ordered_by_their_sidechains() {
    let mut s = Session::default();
    let aux = |s: &mut Session, name: &str| {
        let bus = s.add_bus(name, ChannelFormat::Stereo);
        let t = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some(name));
        s.track_mut(t).unwrap().mixer.input = Route::Bus(bus);
        t
    };
    let (a, b) = (aux(&mut s, "A"), aux(&mut s, "B"));
    gate(&mut s, a, KeySource::Track(b));
    let order: Vec<TrackId> = processing_order(&s).iter().map(|&i| s.tracks[i].id).filter(|id| [a, b].contains(id)).collect();
    assert_eq!(order, [b, a]);
}

/// Where the gate first opens after the start (it starts open), for a pad that is a constant and a key from 0.25 s.
fn opens_at(s: &Session) -> usize {
    let out = play(s);
    (RATE / 10..RATE).find(|&i| out[0][i].abs() > 0.2).unwrap_or(usize::MAX)
}

#[test]
fn the_key_and_the_sound_meet_at_the_same_time_whichever_is_late() {
    let build = |late_pad: bool, late_key: bool, bus: bool| {
        let mut s = Session::default();
        let ramp = |i: usize| if i < RATE / 4 { 0.0 } else { 0.9 };
        let pad = track(&mut s, "Pad", |_| 0.5);
        let key = track(&mut s, "Key", ramp);
        // Another feeder of the bus, never late: the two must still meet.
        let other = track(&mut s, "Other", |_| 0.0);
        let k = s.add_bus("K", ChannelFormat::Stereo);
        for t in [key, other] {
            s.track_mut(t).unwrap().mixer.output = if bus { Route::Bus(k) } else { Route::None };
        }
        gate(&mut s, pad, if bus { KeySource::Bus(k) } else { KeySource::Track(key) });
        if late_pad {
            let g = s.track_mut(pad).unwrap().mixer.inserts[0].take();
            s.track_mut(pad).unwrap().mixer.inserts[1] = g;
            assert!(delay(&mut s, pad, 0) > 100, "a limiter that looks ahead");
        }
        if late_key {
            assert!(delay(&mut s, key, 0) > 100);
        }
        s
    };
    let plain = opens_at(&build(false, false, false));
    assert!((RATE / 4..RATE / 4 + 100).contains(&plain), "{plain}");
    for (pad, key, bus) in
        [(true, false, false), (false, true, false), (true, true, false), (false, false, true), (false, true, true), (true, false, true)]
    {
        let at = opens_at(&build(pad, key, bus));
        assert!(at.abs_diff(plain) <= 2, "late pad {pad}, late key {key}, bus {bus}: opens at {at}, not {plain}");
    }
}

#[test]
fn a_chain_of_sidechains_is_rendered_in_order_and_a_circle_is_found() {
    let mut s = Session::default();
    let c = track(&mut s, "C", sine(0.5));
    let b = track(&mut s, "B", sine(0.5));
    let a = track(&mut s, "A", hits);
    s.track_mut(b).unwrap().mixer.output = Route::None;
    s.track_mut(a).unwrap().mixer.output = Route::None;
    gate(&mut s, b, KeySource::Track(a));
    gate(&mut s, c, KeySource::Track(b));
    let waves = key::Plan::new(&s, &processing_order(&s)).waves;
    let wave = |id| waves[s.track_index(id).unwrap()];
    assert_eq!([wave(a), wave(b), wave(c)], [0, 1, 2]);
    assert_gated(&play(&s), "through two gates");
    assert!(makes_a_loop(&s, s.track(a).unwrap(), KeySource::Track(c)));
    assert!(!makes_a_loop(&s, s.track(c).unwrap(), KeySource::Track(a)));
    // A file that has one anyway still plays.
    gate(&mut s, a, KeySource::Track(c));
    assert!(play(&s)[0].iter().all(|x| x.is_finite()));
}

#[test]
fn the_compressor_ducks_to_a_key_and_only_a_known_source_counts() {
    let mut s = Session::default();
    let pad = track(&mut s, "Pad", sine(0.05));
    let key = track(&mut s, "Key", hits);
    s.track_mut(key).unwrap().mixer.mute = true;
    let mut ins = Insert::new("compressor");
    for (k, v) in [("threshold", -30.0), ("ratio", 10.0), ("release", 20.0), ("makeup", 0.0)] {
        ins.params.insert(k.into(), v);
    }
    set_key_source(&mut ins, Some(KeySource::Track(key)));
    s.track_mut(pad).unwrap().mixer.inserts[0] = Some(ins);
    let out = play(&s);
    assert!(peak(&out, 0.3, 0.45) < peak(&out, 0.05, 0.2) * 0.2, "ducked");
    s.tracks.retain(|t| t.id != key);
    assert!(heard(&s, pad).is_none(), "its source is gone");
    let out = play(&s);
    assert!((peak(&out, 0.3, 0.45) - peak(&out, 0.05, 0.2)).abs() < 1e-3, "it listens to its own track again");
}

fn heard(s: &Session, t: TrackId) -> Option<KeySource> {
    let t = s.track(t)?;
    key::heard_source(s, t, t.mixer.inserts[0].as_ref()?)
}

/// Commit, Freeze and stems render a track alone, and still with what its sidechain listens to.
#[test]
fn a_track_rendered_alone_keeps_its_key() {
    for bus in [false, true] {
        let mut s = Session::default();
        let k = s.add_bus("K", ChannelFormat::Stereo);
        let pad = track(&mut s, "Pad", sine(0.5));
        let key = track(&mut s, "Key", hits);
        s.track_mut(key).unwrap().mixer.output = Route::Bus(k);
        gate(&mut s, pad, if bus { KeySource::Bus(k) } else { KeySource::Track(key) });
        assert_gated(&render_track_pre_fader(&s, pad, Range::new(0, RATE as i64)).audio, "committed");
        let mut solo = s.clone();
        solo.track_mut(pad).unwrap().mixer.solo = true;
        assert_gated(&play(&solo), "soloed");
    }
}

#[test]
fn small_and_large_blocks_give_the_same_sound() {
    let mut s = Session::default();
    let pad = track(&mut s, "Pad", sine(0.5));
    let key = track(&mut s, "Key", hits);
    s.track_mut(key).unwrap().mixer.output = Route::None;
    delay(&mut s, key, 0);
    gate(&mut s, pad, KeySource::Track(key));
    let whole = render_range(&s, Range::new(0, RATE as i64), 1024);
    let small = render_range(&s, Range::new(0, RATE as i64), 64);
    let worst = whole[0].iter().zip(&small[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(worst < 1e-3, "{worst}");
}

/// Hits through an aux with a gate of its own, on bus K with others; the pad listens to K. Returns the pad and that aux.
fn through_an_aux(s: &mut Session) -> (TrackId, TrackId, BusId) {
    let (dry, k) = (s.add_bus("Dry", ChannelFormat::Stereo), s.add_bus("K", ChannelFormat::Stereo));
    let pad = track(s, "Pad", sine(0.5));
    let key = track(s, "Hits", hits);
    s.track_mut(key).unwrap().mixer.output = Route::Bus(dry);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Return"));
    let m = &mut s.track_mut(aux).unwrap().mixer;
    (m.input, m.output) = (Route::Bus(dry), Route::Bus(k));
    (pad, aux, k)
}

#[test]
fn a_track_hears_what_an_aux_makes() {
    for by_track in [false, true] {
        let mut s = Session::default();
        let (pad, aux, k) = through_an_aux(&mut s);
        let source = if by_track { KeySource::Track(aux) } else { KeySource::Bus(k) };
        gate(&mut s, pad, source);
        assert!(!makes_a_loop(&s, s.track(pad).unwrap(), source));
        assert!(unheard_auxes(&s, s.track(pad).unwrap(), source).is_empty());
        assert_gated(&play(&s), "an aux's sound");
        assert_gated(&render_track_pre_fader(&s, pad, Range::new(0, RATE as i64)).audio, "committed");
        s.track_mut(pad).unwrap().mixer.solo = true;
        assert_gated(&play(&s), "soloed, the aux and its track are not heard");
        s.track_mut(pad).unwrap().mixer.solo = false;
        // What the aux does counts, not only what goes into it.
        let mut off = Insert::new("trim");
        off.params.insert("gain".into(), -60.0);
        s.track_mut(aux).unwrap().mixer.inserts[0] = Some(off);
        assert!(peak(&play(&s), 0.05, 0.95) < 1e-2, "the aux turns it down");
    }
}

/// A track whose sound is itself in the aux can't come after it: it hears the tracks only, and says so.
#[test]
fn a_track_that_plays_into_the_aux_it_listens_to_hears_the_rest() {
    let mut s = Session::default();
    let (pad, aux, k) = through_an_aux(&mut s);
    let dry = s.bus_by_name("Dry").unwrap().id;
    s.track_mut(pad).unwrap().mixer.sends[0] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(dry)) });
    let direct = track(&mut s, "Direct", hits);
    s.track_mut(direct).unwrap().mixer.output = Route::Bus(k);
    s.track_mut(aux).unwrap().mixer.output = Route::Bus(k);
    gate(&mut s, pad, KeySource::Bus(k));
    assert_eq!(unheard_auxes(&s, s.track(pad).unwrap(), KeySource::Bus(k)), [aux]);
    // (the gate's sound also comes back through K, which nothing plays)
    assert_gated(&play(&s), "the track on the bus");
}

/// Delays anywhere on the way: the key still opens the gate on time, and all that is in the mix stays together.
#[test]
fn an_aux_with_delay_keeps_the_key_and_the_mix_in_time() {
    let click = |i: usize| if i == RATE / 2 { 0.9 } else { 0.0 };
    let build = |late_aux: bool, late_pad: bool, late_key: bool, after_gate: bool| {
        let mut s = Session::default();
        let (pad, aux, k) = through_an_aux(&mut s);
        let flat = |i: usize| if i < RATE / 4 { 0.0 } else { 0.9 };
        let ids: Vec<TrackId> = s.tracks.iter().map(|t| t.id).collect();
        for (t, wave) in [(pad, 0.5), (ids[1], 0.9)] {
            let source = s.track(t).unwrap().clips()[0].source().unwrap();
            let data = (0..RATE).map(|i| if t == pad { wave } else { flat(i) }).collect();
            s.pool.insert(source, Arc::new(soundcraft_model::SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![data] })));
        }
        gate(&mut s, pad, KeySource::Bus(k));
        let other = track(&mut s, "Click", click);
        // Hard left and right: the pad and the click are looked at apart.
        s.track_mut(pad).unwrap().mixer.pan = vec![-1.0];
        s.track_mut(other).unwrap().mixer.pan = vec![1.0];
        if late_aux {
            delay(&mut s, aux, 0);
        }
        if late_key {
            delay(&mut s, ids[1], 0);
        }
        if after_gate {
            delay(&mut s, pad, 2);
        }
        if late_pad {
            let g = s.track_mut(pad).unwrap().mixer.inserts[0].take();
            s.track_mut(pad).unwrap().mixer.inserts[1] = g;
            delay(&mut s, pad, 0);
        }
        s
    };
    // The gated track goes on through a folder that is late as well.
    let in_folder = |mut s: Session| {
        let (pad, bus) = (s.tracks[0].id, s.add_bus("Folder", ChannelFormat::Stereo));
        let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, Some("Folder"));
        s.track_mut(pad).unwrap().mixer.output = Route::Bus(bus);
        let m = &mut s.track_mut(folder).unwrap().mixer;
        (m.input, m.output) = (Route::Bus(bus), Route::Main);
        delay(&mut s, folder, 0);
        s
    };
    let plain = opens_at(&build(false, false, false, false));
    assert!((RATE / 4..RATE / 4 + 100).contains(&plain), "{plain}");
    for n in 0..32u8 {
        let on = |b: u8| n & (1 << b) != 0;
        let s = build(on(0), on(1), on(2), on(3));
        let s = if on(4) { in_folder(s) } else { s };
        let at = opens_at(&s);
        assert!(at.abs_diff(plain) <= 2, "case {n:04b}: opens at {at}, not {plain}");
        let out = play(&s);
        let heard = out[1].iter().position(|x| x.abs() > 0.3);
        assert_eq!(heard, Some(RATE / 2), "case {n:04b}: the click on another track");
    }
}

/// Soloing a track changes nothing in how its sidechain ducks it, and what drives it stays silent in the mix.
#[test]
fn a_solo_silences_the_source_but_not_the_sidechain() {
    let mut s = Session::default();
    let bus = s.add_bus("K", ChannelFormat::Stereo);
    let pad = track(&mut s, "Pad", |_| 0.0);
    let key = track(&mut s, "Hits", hits);
    s.track_mut(key).unwrap().mixer.output = Route::Bus(bus);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Drums"));
    let m = &mut s.track_mut(aux).unwrap().mixer;
    (m.input, m.output) = (Route::Bus(bus), Route::Main);
    gate(&mut s, pad, KeySource::Bus(bus));
    assert!(peak(&play(&s), 0.3, 0.45) > 0.1, "the hits are in the mix");
    s.track_mut(pad).unwrap().mixer.solo = true;
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    let mut loudest = 0.0f32;
    for block in 0..RATE / 512 {
        eng.render(&s, (block * 512) as i64, 512, &mut out);
        loudest = out.iter().flatten().fold(loudest, |m, x| m.max(x.abs()));
        assert!(eng.meters[&key].peak[0] == 0.0, "no meter for what is not heard");
    }
    assert_eq!(loudest, 0.0, "nothing of the hits");
    // The pad itself, soloed, is still opened by them; muted hits don't open it.
    let source = s.track(pad).unwrap().clips()[0].source().unwrap();
    let data = (0..RATE).map(sine(0.5)).collect();
    s.pool.insert(source, Arc::new(soundcraft_model::SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![data] })));
    assert_gated(&play(&s), "soloed");
    s.track_mut(key).unwrap().mixer.mute = true;
    assert!(peak(&play(&s), 0.05, 0.95) < 1e-3, "a mute is a mute");
}

/// A new aux is Solo Safe, so the solo doesn't mute it, only what plays into it: the sidechain hears both, the mix neither.
#[test]
fn a_solo_safe_aux_still_drives_the_sidechain() {
    for (pre, hop) in [(false, false), (true, false), (false, true)] {
        let mut s = Session::default();
        let (pad, aux, k) = through_an_aux(&mut s);
        let dry = s.bus_by_name("Dry").unwrap().id;
        s.track_mut(aux).unwrap().mixer.solo_safe = true;
        let hits = s.tracks[1].id;
        if pre {
            let m = &mut s.track_mut(hits).unwrap().mixer;
            m.output = Route::None;
            m.sends[0] = Some(SendSlot { level_db: 0.0, pre_fader: true, ..SendSlot::new(Route::Bus(dry)) });
        }
        if hop {
            // One more Solo Safe aux on the way.
            let last = s.add_bus("Last", ChannelFormat::Stereo);
            let second = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Second"));
            s.track_mut(aux).unwrap().mixer.output = Route::Bus(last);
            let m = &mut s.track_mut(second).unwrap().mixer;
            (m.input, m.output, m.solo_safe) = (Route::Bus(last), Route::Bus(k), true);
        }
        // What the aux makes is in the mix as well.
        let main = s.add_bus("Main", ChannelFormat::Stereo);
        let to_main = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("To main"));
        let m = &mut s.track_mut(to_main).unwrap().mixer;
        (m.input, m.output, m.solo_safe) = (Route::Bus(main), Route::Main, true);
        s.track_mut(aux).unwrap().mixer.sends[0] = Some(SendSlot { level_db: 0.0, ..SendSlot::new(Route::Bus(main)) });
        gate(&mut s, pad, KeySource::Bus(k));
        s.track_mut(pad).unwrap().mixer.solo = true;
        assert!(peak(&play(&s), 0.3, 0.45) > 0.1, "pre {pre}, hop {hop}: the sidechain hears it");
        s.track_mut(pad).unwrap().mixer.volume_db = -144.0;
        let rest = peak(&play(&s), 0.05, 0.95);
        // A pre-fader send goes on when its track is soloed out, so the aux is heard then, as ever.
        assert_eq!(rest > 0.1, pre, "pre {pre}, hop {hop}: {rest} of the hits in the mix");
    }
}

/// The solo mutes no master fader: one that listens to a soloed-out bus is still driven by it.
#[test]
fn a_master_fader_hears_its_key_under_a_solo() {
    let mut s = Session::default();
    let bus = s.add_bus("K", ChannelFormat::Stereo);
    let pad = track(&mut s, "Pad", sine(0.5));
    let key = track(&mut s, "Hits", hits);
    s.track_mut(key).unwrap().mixer.output = Route::Bus(bus);
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, Some("Master"));
    gate(&mut s, master, KeySource::Bus(bus));
    s.track_mut(pad).unwrap().mixer.solo = true;
    assert_gated(&play(&s), "the master");
}
