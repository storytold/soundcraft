//! Key input (sidechain): a dynamics insert detects on a bus instead of its own track.

use craft_audio::AudioBuffer;
use soundcraft_mix::{keep_key_feeders, key_feeds_back, key_loop, render_bus, render_range, render_track_pre_fader};
use soundcraft_model::{BusId, ChannelFormat, Clip, Insert, Route, SendSlot, Session, SourceAudio, SourceId, TrackId, TrackKind};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: usize = 48_000;

fn add_audio(s: &mut Session, name: &str, source: u64, samples: Vec<f32>) -> TrackId {
    let len = samples.len() as i64;
    s.pool.insert(SourceId(source), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![samples] })));
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
    let clip = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(clip, name, SourceId(source), 0, 0, len));
    t
}

fn send_to(s: &mut Session, t: TrackId, bus: BusId) {
    let mut snd = SendSlot::new(Route::Bus(bus));
    snd.level_db = 0.0;
    s.track_mut(t).unwrap().mixer.sends[0] = Some(snd);
}

/// A quiet bass (-26 dBFS, under the compressor's threshold) with a compressor on it, and a
/// kick (loud bursts) that only feeds the "Kick Key" bus: the main mix is the bass alone.
fn kick_and_bass(key: bool, ext_key: bool) -> Session {
    keyed_bass("compressor", key, ext_key)
}

fn keyed_bass(plugin: &str, key: bool, ext_key: bool) -> Session {
    let mut s = Session::default();
    let bus = s.add_bus("Kick Key", ChannelFormat::Mono);
    let bass = add_audio(&mut s, "Bass", 901, vec![0.05; LEN]);
    let kick = add_audio(&mut s, "Kick", 902, (0..LEN).map(|i| if i % 9600 < 2400 { 0.9 } else { 0.0 }).collect());
    s.track_mut(kick).unwrap().mixer.output = Route::None;
    send_to(&mut s, kick, bus);
    let mut comp = Insert::new(plugin);
    comp.params.insert("threshold".into(), -20.0);
    comp.params.insert("ratio".into(), 10.0);
    comp.params.insert("attack".into(), 1.0);
    comp.params.insert("ext_key".into(), if ext_key { 1.0 } else { 0.0 });
    comp.key = key.then_some(bus);
    s.track_mut(bass).unwrap().mixer.inserts[0] = Some(comp);
    s
}

fn rms(x: &[f32]) -> f32 {
    (x.iter().map(|v| v * v).sum::<f32>() / x.len().max(1) as f32).sqrt()
}

#[test]
fn a_kick_keyed_into_a_compressor_ducks_the_bass_only_when_keyed() {
    let main = |key, ext| render_range(&kick_and_bass(key, ext), Range::new(0, LEN as i64), 512);
    let plain = rms(&main(false, true)[0]);
    let keyed = rms(&main(true, true)[0]);
    let key_off = rms(&main(true, false)[0]);
    assert!(plain > 0.03, "the bass should sound: {plain}");
    assert!(keyed < 0.6 * plain, "the kick should duck the bass: {keyed} vs {plain}");
    assert!((key_off - plain).abs() < 1e-4, "a key bus without External Key changes nothing: {key_off} vs {plain}");
}

#[test]
fn an_aux_hears_a_keyed_track_routed_to_its_bus() {
    // The bass is routed through an aux; the aux comes first in the session, so only the routing
    // puts the bass before it.
    let via_aux = |key: bool| {
        let mut s = kick_and_bass(key, true);
        let sub = s.add_bus("Bass Sub", ChannelFormat::Mono);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Bass Sub"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(sub);
        s.tracks.rotate_right(1);
        assert_eq!(s.tracks[0].id, aux);
        let bass = s.tracks.iter().find(|t| t.name == "Bass").unwrap().id;
        s.track_mut(bass).unwrap().mixer.output = Route::Bus(sub);
        rms(&render_range(&s, Range::new(0, LEN as i64), 512)[0])
    };
    let direct = |key: bool| rms(&render_range(&kick_and_bass(key, true), Range::new(0, LEN as i64), 512)[0]);
    let (plain, keyed) = (via_aux(false), via_aux(true));
    assert!(plain > 0.01, "the aux should carry the bass: {plain}");
    assert!(keyed < 0.6 * plain, "the bass should be ducked through the aux too: {keyed} vs {plain}");
    // The aux reads the bass in the same block: the same ducking as straight to the main mix.
    let (a, b) = (keyed / plain, direct(true) / direct(false));
    assert!((a - b).abs() < 1e-3, "ducking through the aux {a} vs direct {b}");
}

#[test]
fn a_key_from_a_bus_the_track_feeds_is_a_feedback_loop() {
    let mut s = kick_and_bass(false, true);
    let key = s.bus_by_name("Kick Key").unwrap().id;
    let other = s.add_bus("Other", ChannelFormat::Mono);
    let [bass, kick] = ["Bass", "Kick"].map(|n| s.tracks.iter().find(|t| t.name == n).unwrap().id);
    assert!(!key_feeds_back(&s, bass, key), "the kick feeds the key, not the bass");
    assert!(key_feeds_back(&s, kick, key), "a send from the track itself");
    // Through an aux: bass → Other → aux → Kick Key.
    s.track_mut(bass).unwrap().mixer.output = Route::Bus(other);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Return"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(other);
    s.track_mut(aux).unwrap().mixer.output = Route::Bus(key);
    assert!(key_feeds_back(&s, bass, key), "through an aux");
    // Through another keyed insert: bass → Other keys a track that sends to Kick Key.
    s.track_mut(aux).unwrap().mixer.output = Route::Main;
    assert!(!key_feeds_back(&s, bass, key));
    let ducked = add_audio(&mut s, "Pad", 903, vec![0.1; LEN]);
    let mut gate = Insert::new("expander_gate");
    gate.key = Some(other);
    s.track_mut(ducked).unwrap().mixer.inserts[0] = Some(gate);
    s.track_mut(ducked).unwrap().mixer.output = Route::Bus(key);
    assert!(key_feeds_back(&s, bass, key), "through a keyed track");
}

/// Commit renders the track alone, but the tracks feeding its key keep playing into the key bus.
#[test]
fn commit_of_a_keyed_track_keeps_its_key() {
    let range = Range::new(0, LEN as i64);
    let commit = |s: &Session| {
        let bass = s.tracks.iter().find(|t| t.name == "Bass").unwrap().id;
        render_track_pre_fader(s, bass, range).audio
    };
    // The gate opens only on the kick: without the key it would commit silence.
    let gated = keyed_bass("expander_gate", true, true);
    let live = render_range(&gated, range, 1024);
    let committed = commit(&gated);
    assert!(rms(&committed[0]) > 0.01, "the committed gate should open on the kick: {}", rms(&committed[0]));
    let g = std::f32::consts::SQRT_2;
    let diff = committed[0].iter().zip(&live[0]).map(|(c, l)| (c - l * g).abs()).fold(0.0f32, f32::max);
    assert!(diff < 1e-4, "the commit should sound like the track in the mix: off by {diff}");
    // A keyed compressor commits ducked.
    let (plain, keyed) = (rms(&commit(&kick_and_bass(false, true))[0]), rms(&commit(&kick_and_bass(true, true))[0]));
    assert!(keyed < 0.6 * plain, "the committed bass should be ducked: {keyed} vs {plain}");
}

#[test]
fn a_route_into_a_key_bus_from_the_keyed_track_is_a_loop() {
    let mut s = kick_and_bass(true, true);
    assert_eq!(key_loop(&s), None);
    let key = s.bus_by_name("Kick Key").unwrap().id;
    let bass = s.tracks.iter().find(|t| t.name == "Bass").unwrap().id;
    s.track_mut(bass).unwrap().mixer.sends[1] = Some(SendSlot::new(Route::Bus(key)));
    assert_eq!(key_loop(&s), Some((bass, key)));
}

/// An insert that only delays, by the look-ahead it reports.
fn delay_insert(ms: f32) -> Insert {
    let mut i = Insert::new("compressor");
    i.params.insert("ratio".into(), 1.0);
    i.params.insert("lookahead".into(), ms);
    i
}

/// A gate that opens at once on its key and shuts at once after it.
fn keyed_gate(bus: BusId) -> Insert {
    let mut g = Insert::new("expander_gate");
    for (k, v) in [("threshold", -20.0), ("attack", 0.01), ("hold", 0.0), ("release", 1.0), ("ext_key", 1.0)] {
        g.params.insert(k.into(), v);
    }
    g.key = Some(bus);
    g
}

/// Where a signal sets in. A gate starts out open, so the first half of the wait is left out.
fn onset(c: &[f32]) -> Option<usize> {
    c.iter().skip(HIT / 2).position(|x| x.abs() > 0.1).map(|i| i + HIT / 2)
}

/// The frame the key hits at.
const HIT: usize = 10_000;

/// A steady pad gated by a hit, and a marker track that clicks when the hit does. `setup` puts
/// plugins and routing in the way. Returns the frame of the marker's click, and the one where the
/// pad opens, in the same bounce.
fn opens_and_clicks(setup: impl Fn(&mut Session, [TrackId; 3], BusId)) -> (usize, usize) {
    let mut s = Session::default();
    let key = s.add_bus("Key", ChannelFormat::Mono);
    let burst = (0..LEN).map(|i| if (HIT..HIT + 4_800).contains(&i) { 0.9 } else { 0.0 }).collect();
    let click = (0..LEN).map(|i| if i == HIT { 1.0 } else { 0.0 }).collect();
    let pad = add_audio(&mut s, "Pad", 911, vec![0.25; LEN]);
    let hit = add_audio(&mut s, "Hit", 912, burst);
    let marker = add_audio(&mut s, "Marker", 913, click);
    s.track_mut(hit).unwrap().mixer.output = Route::None;
    send_to(&mut s, hit, key);
    s.track_mut(pad).unwrap().mixer.inserts[1] = Some(keyed_gate(key));
    // Hard left and hard right, so the two are read apart.
    s.track_mut(pad).unwrap().mixer.pan = vec![-1.0];
    s.track_mut(marker).unwrap().mixer.pan = vec![1.0];
    setup(&mut s, [pad, hit, marker], key);
    assert_eq!(key_loop(&s), None);
    let out = render_range(&s, Range::new(0, LEN as i64), 512);
    let opened = onset(&out[0]).expect("the gate opens on its key");
    let clicked = onset(&out[1]).expect("the marker clicks");
    (clicked, opened)
}

/// Whatever plugins stand on the way of the key, before or after the keyed insert, or on another
/// track, the key reaches it with the audio that was played with it, and the track stays in time
/// with the others.
#[test]
fn a_key_lines_up_with_the_keyed_track_through_plugin_latency() {
    let insert = |s: &mut Session, t: TrackId, slot: usize, ms: f32| s.track_mut(t).unwrap().mixer.inserts[slot] = Some(delay_insert(ms));
    let (clicked, plain) = opens_and_clicks(|_, _, _| {});
    assert_eq!(clicked, HIT);
    assert!((HIT..HIT + 48).contains(&plain), "the gate opens on the hit: {plain}");
    let same = |what: &str, setup: &dyn Fn(&mut Session, [TrackId; 3], BusId)| {
        assert_eq!(opens_and_clicks(setup), (clicked, plain), "{what}");
    };
    same("the key is late", &|s, [_, hit, _], _| insert(s, hit, 0, 7.0));
    same("the pad is late", &|s, [pad, _, _], _| insert(s, pad, 0, 7.0));
    same("the pad is late after the gate", &|s, [pad, hit, _], _| {
        insert(s, hit, 0, 3.0);
        insert(s, pad, 2, 9.0);
    });
    same("both are late", &|s, [pad, hit, _], _| {
        insert(s, hit, 0, 9.0);
        insert(s, pad, 0, 4.0);
        insert(s, pad, 2, 2.0);
    });
    same("another track is the late one", &|s, [_, hit, marker], _| {
        insert(s, hit, 0, 2.0);
        insert(s, marker, 0, 8.0);
    });
    same("the key comes through a late aux", &|s, [_, hit, _], key| {
        let raw = s.add_bus("Raw", ChannelFormat::Mono);
        send_to(s, hit, raw);
        insert(s, hit, 0, 2.0);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Key Chain"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(raw);
        s.track_mut(aux).unwrap().mixer.output = Route::Bus(key);
        insert(s, aux, 0, 5.0);
    });
    same("a late aux returns to the main mix", &|s, [_, hit, _], _| {
        insert(s, hit, 0, 3.0);
        let verb = s.add_bus("Verb", ChannelFormat::Mono);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(verb);
        insert(s, aux, 0, 6.0);
    });
    same("the pad's inserts are on an aux", &|s, [pad, hit, _], key| {
        insert(s, hit, 0, 7.0);
        let sub = s.add_bus("Sub", ChannelFormat::Mono);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Sub"));
        let a = s.track_mut(aux).unwrap();
        a.mixer.input = Route::Bus(sub);
        a.mixer.pan = vec![-1.0];
        a.mixer.inserts[1] = Some(keyed_gate(key));
        let p = s.track_mut(pad).unwrap();
        p.mixer.inserts[1] = None;
        p.mixer.pan = vec![0.0];
        p.mixer.output = Route::Bus(sub);
        insert(s, pad, 0, 2.0);
    });
}

/// The key's own track can be heard as well: what it sends to the key goes there at once, and what
/// it plays into the mix still waits for the slowest track.
#[test]
fn a_track_that_feeds_a_key_stays_in_time_in_the_mix() {
    let heard = |late: f32| {
        let mut s = Session::default();
        let key = s.add_bus("Key", ChannelFormat::Mono);
        let cue = s.add_bus("Cue", ChannelFormat::Mono);
        let click = |at: usize| (0..LEN).map(|i| if i == at { 1.0 } else { 0.0 }).collect::<Vec<f32>>();
        let hit = add_audio(&mut s, "Hit", 921, click(HIT));
        let pad = add_audio(&mut s, "Pad", 922, vec![0.0; LEN]);
        let other = add_audio(&mut s, "Other", 923, click(HIT));
        send_to(&mut s, hit, key);
        let mut to_cue = SendSlot::new(Route::Bus(cue));
        to_cue.level_db = 0.0;
        to_cue.pre_fader = true;
        s.track_mut(hit).unwrap().mixer.sends[1] = Some(to_cue);
        let mut p = keyed_gate(key);
        p.params.insert("threshold".into(), 0.0);
        s.track_mut(pad).unwrap().mixer.inserts[0] = Some(p);
        s.track_mut(pad).unwrap().mixer.inserts[1] = Some(delay_insert(late));
        s.track_mut(hit).unwrap().mixer.inserts[0] = Some(delay_insert(late / 2.0));
        send_to(&mut s, other, cue);
        let range = Range::new(0, LEN as i64);
        let clicks = |c: &[f32]| c.iter().enumerate().filter(|(_, x)| x.abs() > 0.1).map(|(i, _)| i).collect::<Vec<_>>();
        [clicks(&render_range(&s, range, 512)[0]), clicks(&render_bus(&s, cue, range, 512)[0]), clicks(&render_bus(&s, key, range, 512)[0])]
    };
    let at = vec![HIT];
    assert_eq!(heard(0.0), [at.clone(), at.clone(), at.clone()]);
    assert_eq!(heard(8.0), [at.clone(), at.clone(), at], "the mix, the cue bus and the key bus each stay on the timeline");
}

/// With delay compensation off nothing waits, the key included.
#[test]
fn a_key_works_with_delay_compensation_off() {
    let (_, opened) = opens_and_clicks(|s, [_, hit, _], _| {
        s.edit.delay_compensation = false;
        s.track_mut(hit).unwrap().mixer.inserts[0] = Some(delay_insert(5.0));
    });
    assert!((HIT + 240..HIT + 288).contains(&opened), "the late key opens the gate late: {opened}");
}

/// A chain of keyed tracks longer than any fixed hop count, listed against its order, plays each
/// key in the block it was made, also with a feedback delay elsewhere in the session.
#[test]
fn a_long_chain_of_keyed_tracks_plays_in_order() {
    let heard = |feedback: bool| {
        let mut s = Session::default();
        let busses: Vec<BusId> = (0..12).map(|i| s.add_bus(&format!("Key {i}"), ChannelFormat::Mono)).collect();
        let burst = (0..LEN).map(|i| if i >= HIT { 0.9 } else { 0.0 }).collect::<Vec<f32>>();
        for i in (0..busses.len()).rev() {
            let t = add_audio(&mut s, &format!("T{i}"), 930 + i as u64, if i == 0 { burst.clone() } else { vec![0.9; LEN] });
            let tr = s.track_mut(t).unwrap();
            tr.mixer.output = if i + 1 == busses.len() { Route::Main } else { Route::Bus(busses[i]) };
            tr.mixer.inserts[0] = i.checked_sub(1).map(|k| keyed_gate(busses[k]));
        }
        if feedback {
            let ring = s.add_bus("Ring", ChannelFormat::Mono);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Echo"));
            s.track_mut(aux).unwrap().mixer.input = Route::Bus(ring);
            s.track_mut(aux).unwrap().mixer.output = Route::Bus(ring);
        }
        let out = render_range(&s, Range::new(0, LEN as i64), 512);
        onset(&out[0]).expect("the last gate opens")
    };
    let plain = heard(false);
    assert!((HIT..HIT + 512).contains(&plain), "every gate opens in the hit's own block: {plain}");
    assert_eq!(heard(true), plain);
}

/// An aux on a bus that a key listens to keeps its own sends on the timeline.
#[test]
fn a_key_on_an_auxs_bus_leaves_its_pre_fader_send_in_time() {
    let heard = |keyed: bool| {
        let mut s = Session::default();
        let drums = s.add_bus("Drums", ChannelFormat::Mono);
        let verb = s.add_bus("Verb", ChannelFormat::Mono);
        let kick = add_audio(&mut s, "Kick", 951, (0..LEN).map(|i| if i == HIT { 1.0 } else { 0.0 }).collect());
        let bass = add_audio(&mut s, "Bass", 952, vec![0.0; LEN]);
        s.track_mut(kick).unwrap().mixer.output = Route::Bus(drums);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Drums"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(drums);
        send_to(&mut s, aux, verb);
        s.track_mut(aux).unwrap().mixer.sends[0].as_mut().unwrap().pre_fader = true;
        s.track_mut(bass).unwrap().mixer.inserts[0] = Some(delay_insert(10.0));
        s.track_mut(bass).unwrap().mixer.inserts[1] = keyed.then(|| keyed_gate(drums));
        render_bus(&s, verb, Range::new(0, LEN as i64), 512)
    };
    let plain = heard(false);
    assert!(onset(&plain[0]).is_some());
    assert_eq!(heard(true), plain);
}

/// A key that comes out of a feedback delay is heard wherever the keyed track is listed.
#[test]
fn a_key_from_a_feedback_aux_is_heard_in_any_track_order() {
    let heard = |aux_first: bool| {
        let (_, opened) = opens_and_clicks(|s, [_, hit, _], key| {
            let echo = s.add_bus("Echo", ChannelFormat::Mono);
            send_to(s, hit, echo);
            let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Echo"));
            s.track_mut(aux).unwrap().mixer.input = Route::Bus(echo);
            s.track_mut(aux).unwrap().mixer.output = Route::Bus(key);
            send_to(s, aux, echo);
            s.track_mut(aux).unwrap().mixer.sends[0].as_mut().unwrap().level_db = -12.0;
            if aux_first {
                s.tracks.rotate_right(1);
            }
        });
        opened
    };
    assert_eq!(heard(false), heard(true));
}

/// What a keyed insert held back when it was bypassed is not played when it comes back.
#[test]
fn a_keyed_insert_that_comes_back_plays_no_old_audio() {
    let mut s = Session::default();
    let key = s.add_bus("Key", ChannelFormat::Mono);
    let hit = add_audio(&mut s, "Hit", 961, vec![0.0; LEN]);
    let pad = add_audio(&mut s, "Pad", 962, (0..LEN).map(|i| if i < 1024 { 0.5 } else { 0.0 }).collect());
    send_to(&mut s, hit, key);
    s.track_mut(hit).unwrap().mixer.inserts[0] = Some(delay_insert(10.0));
    let mut comp = keyed_gate(key);
    comp.plugin = "compressor".into();
    s.track_mut(pad).unwrap().mixer.inserts[0] = Some(comp);
    let mut e = soundcraft_mix::MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    let mut late = 0.0f32;
    for block in 0..16i64 {
        s.track_mut(pad).unwrap().mixer.inserts[0].as_mut().unwrap().bypass = (2..8).contains(&block);
        e.render(&s, block * 512, 512, &mut out);
        if block >= 8 {
            late = out.iter().flatten().fold(late, |m, x| m.max(x.abs()));
        }
    }
    assert_eq!(late, 0.0);
}

/// Rendering a keyed track alone plays its key to the insert only: other strips on the key's bus
/// hear none of it, and a key that comes through a strip that stays heard still arrives.
#[test]
fn what_feeds_a_key_is_not_heard_when_the_keyed_track_renders_alone() {
    for through_the_aux in [false, true] {
        let mut s = keyed_bass("compressor", true, true);
        let id = |s: &Session, n: &str| s.tracks.iter().find(|t| t.name == n).unwrap().id;
        let (bass, kick) = (id(&s, "Bass"), id(&s, "Kick"));
        let key = s.bus_by_name("Kick Key").unwrap().id;
        let drums = if through_the_aux { s.add_bus("Drums", ChannelFormat::Mono) } else { key };
        send_to(&mut s, kick, drums);
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Drums"));
        s.track_mut(aux).unwrap().mixer.input = Route::Bus(drums);
        s.track_mut(aux).unwrap().mixer.pan = vec![1.0];
        if through_the_aux {
            send_to(&mut s, aux, key);
        }
        s.track_mut(bass).unwrap().mixer.pan = vec![-1.0];
        let range = Range::new(0, LEN as i64);
        let mix = render_range(&s, range, 512);
        assert!(rms(&mix[1]) > 0.1, "the kick is in the mix");
        let feeders = keep_key_feeders(&mut s, &[bass, aux]);
        assert!(feeders.contains(&kick));
        let alone = render_range(&s, range, 512);
        assert_eq!(alone[1], vec![0.0; LEN], "through the aux: {through_the_aux}");
        assert_eq!(alone[0], mix[0], "the bass ducks as in the mix");
    }
}

/// A generator on an aux without an input leads to a key like a track does: its latency is made up
/// for on the key's bus.
#[test]
fn a_generator_on_an_aux_reaches_the_key_bus_in_time() {
    let mut s = Session::default();
    let key = s.add_bus("Key", ChannelFormat::Mono);
    let pad = add_audio(&mut s, "Pad", 971, vec![0.25; LEN]);
    s.track_mut(pad).unwrap().mixer.inserts[0] = Some(keyed_gate(key));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Tone"));
    let a = s.track_mut(aux).unwrap();
    a.mixer.output = Route::Bus(key);
    a.mixer.inserts[0] = Some(Insert::new("signal_generator"));
    a.mixer.inserts[1] = Some(delay_insert(10.0));
    let tone = render_bus(&s, key, Range::new(0, LEN as i64), 512);
    let starts = tone[0].iter().position(|x| x.abs() > 1e-3).expect("the tone reaches the key bus");
    assert!(starts < 100, "the tone starts late by its insert's latency: {starts}");
}

/// A track that feeds a key is heard on a named output as well, by its output or by a send, and there it stays in step
/// with the other tracks and with the main mix.
#[test]
fn a_track_that_feeds_a_key_stays_in_time_on_a_named_output() {
    let mut s = Session::default();
    s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Mono });
    s.outputs.push(soundcraft_model::OutputPath { name: "Cue".into(), first_channel: 0, format: ChannelFormat::Mono });
    let key = s.add_bus("Key", ChannelFormat::Mono);
    let click = || (0..LEN).map(|i| if i == HIT { 1.0 } else { 0.0 }).collect::<Vec<f32>>();
    let hit = add_audio(&mut s, "Hit", 931, click());
    let pad = add_audio(&mut s, "Pad", 932, vec![0.0; LEN]);
    let other = add_audio(&mut s, "Other", 933, click());
    send_to(&mut s, hit, key);
    s.track_mut(pad).unwrap().mixer.inserts[0] = Some(keyed_gate(key));
    s.track_mut(pad).unwrap().mixer.inserts[1] = Some(delay_insert(8.0));
    s.track_mut(hit).unwrap().mixer.inserts[0] = Some(delay_insert(4.0));
    // An aux on the phones and a master fader make what goes there and to the main mix wait on top.
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.output = Route::Hardware("Phones".into());
    s.track_mut(aux).unwrap().mixer.inserts[0] = Some(delay_insert(6.0));
    let master = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
    s.track_mut(master).unwrap().mixer.inserts[0] = Some(delay_insert(5.0));
    let heard = |s: &Session| {
        let mut mix = soundcraft_mix::MixEngine::new(48_000.0, 512);
        mix.set_hardware_channels(4);
        let mut out = vec![vec![0.0f32; 512]; 2];
        let mut heard = [Vec::new(), Vec::new(), Vec::new()];
        for at in (0..LEN).step_by(512) {
            mix.render(s, at as i64, 512, &mut out);
            let there = mix.hardware_output();
            for (h, c) in heard.iter_mut().zip([&out[0], &there[2], &there[0]]) {
                h.extend_from_slice(&c[..512]);
            }
        }
        heard.map(|c| c.iter().enumerate().filter(|(_, x)| x.abs() > 0.1).map(|(i, _)| i).collect::<Vec<_>>())
    };
    for by_send in [false, true] {
        for path in ["Phones", "Cue"] {
            let mut s = s.clone();
            for id in [hit, other] {
                let mixer = &mut s.track_mut(id).unwrap().mixer;
                if by_send {
                    let mut send = SendSlot::new(Route::Hardware(path.into()));
                    send.level_db = 0.0;
                    mixer.sends[1] = Some(send);
                } else {
                    mixer.output = Route::Hardware(path.into());
                }
            }
            let [main, phones, cue] = heard(&s);
            let there = if path == "Phones" { &phones } else { &cue };
            assert_eq!(there.len(), 1, "both tracks play at one frame on {path}, by a send: {by_send}: {there:?}");
            assert!(there[0] > HIT, "it waits for the late ones");
            if by_send {
                assert_eq!(main.len(), 1, "and in the main mix: {main:?}");
            }
        }
    }
}
