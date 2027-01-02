//! Audio tracks whose input is a bus (#1931).

use super::*;
use craft_audio::AudioBuffer;
use soundcraft_model::{Insert, SendSlot, SourceAudio, SourceId};
use std::sync::Arc;

const FRAMES: usize = 4096;
const ALL: Range = Range { start: 0, end: FRAMES as i64 };

/// A clip on `t` that plays `level` on its channels, at the full rise of a ramp: no two samples are alike.
fn add_ramp(s: &mut Session, t: TrackId, level: f32) {
    let source = SourceId(900 + t.0);
    let ramp = |gain: f32| (0..FRAMES).map(|i| gain * (0.5 + 0.5 * i as f32 / FRAMES as f32)).collect();
    let channels = s.track(t).unwrap().channels();
    let channels = (0..channels).map(|c| ramp(level / (c + 1) as f32)).collect();
    s.pool.insert(source, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    let id = s.new_clip_id();
    s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "ramp", source, 0, 0, FRAMES as i64));
}

/// An insert that only delays, by 240 samples.
fn delay() -> Option<Insert> {
    let mut comp = Insert::new("compressor");
    comp.params.insert("lookahead".into(), 5.0);
    comp.params.insert("ratio".into(), 1.0);
    Some(comp)
}

/// `Rec`, the first track, hears the bus `Mix`, which `Source` plays into.
struct Setup {
    s: Session,
    mix: BusId,
    rec: TrackId,
    source: TrackId,
}

fn setup() -> Setup {
    let mut s = Session::default();
    s.edit.click = false;
    let mix = s.add_bus("Mix", ChannelFormat::Stereo);
    let rec = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Rec"));
    let source = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Source"));
    add_ramp(&mut s, source, 0.5);
    s.track_mut(source).unwrap().mixer.output = Route::Bus(mix);
    let mixer = &mut s.track_mut(rec).unwrap().mixer;
    mixer.input = Route::Bus(mix);
    mixer.input_monitor = true;
    Setup { s, mix, rec, source }
}

/// The main mix is `want`, sample by sample, and it is not silence.
fn assert_main_is(s: &Session, want: &[Vec<f32>], what: &str) {
    let main = render_range(s, ALL, 512);
    assert!(want.iter().flatten().any(|x| x.abs() > 0.1), "{what}: there is something to hear");
    for (c, (got, want)) in main.iter().zip(want).enumerate() {
        let off = got.iter().zip(want).position(|(a, b)| (a - b).abs() > 1e-4);
        assert_eq!(off, None, "{what}: channel {c} differs from there on");
    }
}

/// `render_bus` is what `file.bounce_mix` writes for the bus. Neither the order of the tracks nor a delay in them matters.
#[test]
fn an_audio_track_plays_the_bus_it_has_as_its_input() {
    let Setup { mut s, mix, rec, source } = setup();
    assert_main_is(&s, &render_bus(&s, mix, ALL, 512), "no delay");
    for late in [source, rec] {
        s.track_mut(late).unwrap().mixer.inserts[0] = delay();
        assert_main_is(&s, &render_bus(&s, mix, ALL, 512), &format!("a delay on {late:?}"));
        s.track_mut(late).unwrap().mixer.inserts[0] = None;
    }
}

#[test]
fn an_inactive_track_with_a_bus_as_its_input_delays_nothing() {
    let Setup { mut s, rec, source, .. } = setup();
    s.track_mut(source).unwrap().mixer.output = Route::Main;
    s.track_mut(rec).unwrap().mixer.inserts[0] = delay();
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    eng.render(&s, 0, 512, &mut out);
    let active = eng.latency;
    s.track_mut(rec).unwrap().inactive = true;
    eng.render(&s, 512, 512, &mut out);
    assert!(eng.latency < active, "{} is still {active}", eng.latency);
}

/// `Source` plays into `Mix` by way of two returns, the second of which comes first in the session.
fn setup_with_returns() -> Setup {
    let mut setup = setup();
    let s = &mut setup.s;
    let busses = ["First", "Second"].map(|name| s.add_bus(name, ChannelFormat::Stereo));
    for (input, output) in [(busses[1], setup.mix), (busses[0], busses[1])] {
        let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
        let mixer = &mut s.track_mut(aux).unwrap().mixer;
        (mixer.input, mixer.output) = (Route::Bus(input), Route::Bus(output));
    }
    s.track_mut(setup.source).unwrap().mixer.output = Route::Bus(busses[0]);
    setup
}

#[test]
fn a_bus_is_heard_after_the_returns_that_play_into_it() {
    let Setup { s, mix, .. } = setup();
    let dry = render_bus(&s, mix, ALL, 512);
    assert_main_is(&setup_with_returns().s, &dry, "through two returns");
}

/// Every return on the way to the bus has a delay, and so has the track that hears it. The rest of the mix waits for each
/// of them.
#[test]
fn the_mix_waits_for_each_late_return_before_the_bus_that_a_track_hears() {
    let Setup { mut s, mix, rec, .. } = setup_with_returns();
    for t in s.tracks.iter_mut().filter(|t| t.id == rec || t.kind == TrackKind::Aux) {
        t.mixer.inserts[0] = delay();
    }
    let dry = setup();
    let bus = render_bus(&s, mix, ALL, 512);
    assert_eq!(bus, render_bus(&dry.s, dry.mix, ALL, 512), "the bus after two delays");
    assert_main_is(&s, &bus, "after three delays");
    let opposite = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Opposite"));
    add_ramp(&mut s, opposite, -0.5);
    let left = render_range(&s, ALL, 512).iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
    assert!(left < 1e-3, "{left} left of what cancels out");
}

/// A track that hears itself has no exact delay. The mix lines up as with auxes in a circle then, until the track plays its
/// clips again.
#[test]
fn a_track_that_hears_itself_has_no_exact_delay() {
    let Setup { mut s, mix, rec, .. } = setup();
    s.track_mut(rec).unwrap().mixer.output = Route::Bus(mix);
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut exact = Vec::new();
    for (b, hears) in [false, true, false].into_iter().enumerate() {
        s.track_mut(rec).unwrap().mixer.input_monitor = hears;
        eng.render(&s, b as i64 * 512, 512, &mut [vec![0.0; 512], vec![0.0; 512]]);
        exact.push(eng.path_pdc_active);
    }
    assert_eq!(exact, [true, false, true]);
}

/// The mixer worked out its order while the track played its clips.
#[test]
fn a_track_comes_after_the_returns_from_when_it_hears_the_bus() {
    let Setup { mut s, rec, .. } = setup_with_returns();
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut heard = [0.0; 3];
    for (b, hears) in [false, true, false].into_iter().enumerate() {
        s.track_mut(rec).unwrap().mixer.input_monitor = hears;
        let mut out = vec![vec![0.0; 512]; 2];
        eng.render(&s, b as i64 * 512, 512, &mut out);
        heard[b] = out[0][500];
    }
    assert!(heard[0] == 0.0 && heard[1] > 0.2 && heard[2] == 0.0, "{heard:?}");
}

/// The mixer renders on the audio thread, where it should not have to allocate for that.
#[test]
fn a_track_that_starts_or_stops_hearing_its_bus_makes_the_mixer_prepare_nothing() {
    for hears in [true, false] {
        let Setup { mut s, rec, .. } = setup();
        s.track_mut(rec).unwrap().mixer.output = Route::Bus(s.add_bus("Next", ChannelFormat::Stereo));
        let mut eng = MixEngine::new(48_000.0, 512);
        let mut prepared = |hears: bool| {
            s.track_mut(rec).unwrap().mixer.input_monitor = hears;
            eng.render(&s, 0, 512, &mut [vec![0.0; 512], vec![0.0; 512]]);
            (eng.synced, eng.work.capacity(), eng.aux_fed.capacity())
        };
        assert_eq!(prepared(hears), prepared(!hears), "it heard the bus first: {hears}");
    }
}

/// What a track that hears a bus sends on is in the busses of the tracks that hear those.
#[test]
fn a_track_can_hear_what_another_makes_of_a_bus() {
    let Setup { mut s, mix, rec, .. } = setup();
    let dry = render_bus(&s, mix, ALL, 512);
    let next = s.add_bus("Next", ChannelFormat::Stereo);
    let mixer = &mut s.track_mut(rec).unwrap().mixer;
    mixer.output = Route::None;
    let mut send = SendSlot::new(Route::Bus(next));
    send.level_db = 0.0;
    mixer.sends[0] = Some(send);
    let last = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Last"));
    let mixer = &mut s.track_mut(last).unwrap().mixer;
    (mixer.input, mixer.input_monitor) = (Route::Bus(next), true);
    assert_main_is(&s, &dry, "the second track");
}

#[test]
fn a_bus_is_heard_in_the_format_of_the_track_as_an_aux_hears_it() {
    let formats = [ChannelFormat::Mono, ChannelFormat::Stereo, ChannelFormat::Quad, ChannelFormat::Surround51];
    for (bus, track) in formats.iter().flat_map(|b| formats.iter().map(move |t| (*b, *t))) {
        let Setup { mut s, mix, rec, source } = setup();
        s.outputs[0].format = track;
        s.busses.iter_mut().find(|b| b.id == mix).unwrap().format = bus;
        let channels = bus.channels();
        let tr = s.track_mut(source).unwrap();
        (tr.format, tr.mixer.pan) = (bus, if channels == 1 { vec![0.0] } else { vec![-1.0, 1.0] });
        tr.playlist_mut().unwrap().clips.clear();
        add_ramp(&mut s, source, 0.5);
        let tr = s.track_mut(rec).unwrap();
        (tr.format, tr.mixer.pan) = (track, if track.channels() == 1 { vec![0.0] } else { vec![-1.0, 1.0] });
        let as_audio = render_range(&s, ALL, 512);
        s.track_mut(rec).unwrap().kind = TrackKind::Aux;
        assert!(as_audio.iter().flatten().any(|x| x.abs() > 0.1), "{bus:?} to {track:?}");
        assert_eq!(as_audio, render_range(&s, ALL, 512), "{bus:?} to {track:?}");
    }
}

/// `Source` listens to In 2 here, and the bus has that. In 1 is another signal.
#[test]
fn a_stopped_track_hears_what_is_played_into_its_bus_and_no_input_of_the_device() {
    let Setup { mut s, source, rec, .. } = setup();
    let mut heard = |rec_hears: bool| {
        s.track_mut(rec).unwrap().mixer.input_monitor = rec_hears;
        let tr = s.track_mut(source).unwrap();
        (tr.format, tr.mixer.pan) = (ChannelFormat::Mono, vec![-1.0]);
        (tr.mixer.input, tr.mixer.input_monitor) = (Route::Hardware("In 2".into()), true);
        let mut eng = MixEngine::new(48_000.0, 512);
        (eng.input, eng.monitor_only) = (vec![vec![0.25; 512], vec![0.5; 512]], true);
        let mut out = vec![vec![0.0; 512]; 2];
        eng.render(&s, 0, 512, &mut out);
        [out[0][500], out[1][500]]
    };
    assert_eq!(heard(true), [0.5, 0.0]);
    assert_eq!(heard(false), [0.0, 0.0]);
}

/// The bus is late by the delay on `Source`. The clip plays as late, so the change is at the edges of the punch, also when
/// the track has a delay of its own.
#[test]
fn a_recording_track_hears_the_bus_in_the_punch_and_its_clip_around_it() {
    for (own, latency) in [(None, 240), (delay(), 480)] {
        let Setup { mut s, rec, source, .. } = setup();
        s.track_mut(source).unwrap().mixer.inserts[0] = delay();
        s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
        let mixer = &mut s.track_mut(rec).unwrap().mixer;
        (mixer.record_arm, mixer.input_monitor) = (true, false);
        mixer.inserts[0] = own;
        add_ramp(&mut s, rec, 0.1);
        let mut eng = MixEngine::new(48_000.0, 512);
        let punch = Range::new(700, 1300);
        (eng.recording, eng.punch) = (true, Some(punch));
        let mut out = vec![vec![0.0; 512]; 2];
        let mut left = Vec::new();
        for b in 0..5 {
            eng.render(&s, b * 512, 512, &mut out);
            left.extend_from_slice(&out[0]);
        }
        assert_eq!(eng.latency, latency);
        for (at, got) in left.iter().skip(eng.latency).enumerate() {
            let level = if punch.contains(at as i64) { 0.5 } else { 0.1 };
            let want = level * (0.5 + 0.5 * at as f32 / FRAMES as f32);
            assert!((got - want).abs() < 1e-4, "sample {at}: {got}, want {want}");
        }
    }
}

/// Before the punch, the clip sets the clock of the folder even when the input bus is empty and a silent return
/// also plays into the folder. With compensation off, only the clip is late.
#[test]
fn a_clip_before_the_punch_sets_the_folder_clock_even_when_the_input_bus_is_empty() {
    let Setup { mut s, rec, source, .. } = setup();
    s.edit.delay_compensation = false;
    s.edit.set_flag(crate::MONITOR_ARMED_INPUT, true);
    s.track_mut(source).unwrap().mixer.output = Route::None;
    let group = s.add_bus("Group", ChannelFormat::Stereo);
    let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
    s.track_mut(folder).unwrap().mixer.input = Route::Bus(group);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    s.track_mut(aux).unwrap().mixer.output = Route::Bus(group);
    add_ramp(&mut s, rec, 0.5);
    let mixer = &mut s.track_mut(rec).unwrap().mixer;
    (mixer.record_arm, mixer.input_monitor) = (true, false);
    mixer.inserts[0] = delay();
    mixer.output = Route::Bus(group);
    let mut eng = MixEngine::new(48_000.0, 512);
    (eng.recording, eng.punch) = (true, Some(Range::new(900, 1300)));
    let mut out = vec![vec![0.0; 512]; 2];
    for at in [0, 512] {
        eng.render(&s, at, 512, &mut out);
        let clip = &eng.meters[&rec];
        assert!(clip.peak[0] > 0.1 && clip.late.fader > 0);
        assert_eq!(eng.meters[&folder].late.fader, clip.late.fader, "block at {at}");
    }
}

/// Commit prints what is on the track.
#[test]
fn committing_a_track_that_hears_a_bus_renders_its_clips() {
    let Setup { mut s, rec, .. } = setup();
    add_ramp(&mut s, rec, 0.1);
    let committed = render_track_pre_fader(&s, rec, ALL, ALL.len()).audio;
    s.track_mut(rec).unwrap().mixer.input = Route::None;
    s.track_mut(rec).unwrap().mixer.input_monitor = false;
    assert!(committed.iter().flatten().any(|x| x.abs() > 0.05));
    assert_eq!(committed, render_track_pre_fader(&s, rec, ALL, ALL.len()).audio);
}

/// A bounce names the plugins that dropped out of what is heard in it. A track that plays a bus lets hear what goes into it.
#[test]
fn a_plugin_that_drops_out_is_named_when_a_track_plays_its_bus() {
    let Setup { mut s, rec, source, .. } = setup();
    // More than a float can hold.
    let loud = AudioBuffer { sample_rate: 48_000, channels: vec![vec![3e38; FRAMES]; 2] };
    s.pool.insert(SourceId(900 + source.0), Arc::new(SourceAudio::new(loud)));
    let mut gain = Insert::new("gain");
    gain.params.insert("gain".into(), 24.0);
    s.track_mut(source).unwrap().mixer.inserts[0] = Some(gain);
    let named = |s: &Session| {
        let mut render = RangeRender::new(s, None, ALL, 512);
        while render.next_block(s).is_some() {}
        render.failed_plugins(s)
    };
    assert_eq!(named(&s), [(source, 0)]);
    s.track_mut(rec).unwrap().mixer.input_monitor = false;
    assert_eq!(named(&s), [], "the track plays its clips");
}

/// Such a track is lined up with the auxes, so where it goes it waits for them once and no more: with a delay in its
/// inserts it still cancels out a track that plays the opposite there, on an output path as in the main mix.
#[test]
fn a_track_that_hears_a_bus_lines_up_where_it_goes() {
    for output in [Route::Main, Route::Hardware("Phones".into())] {
        let Setup { mut s, rec, .. } = setup();
        s.outputs.push(soundcraft_model::OutputPath { name: "Phones".into(), first_channel: 2, format: ChannelFormat::Stereo });
        let opposite = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Opposite"));
        add_ramp(&mut s, opposite, -0.5);
        s.track_mut(rec).unwrap().mixer.inserts[0] = delay();
        for t in [rec, opposite] {
            s.track_mut(t).unwrap().mixer.output = output.clone();
        }
        let loudest = |s: &Session| {
            let mut eng = MixEngine::new(48_000.0, 512);
            eng.set_hardware_channels(4);
            let mut out = vec![vec![0.0; 512]; 2];
            let mut loudest = 0.0f32;
            for pos in (0..FRAMES).step_by(512) {
                eng.render(s, pos as i64, 512, &mut out);
                let heard = if output == Route::Main { &out[..] } else { &eng.hardware_output()[2..4] };
                loudest = heard.iter().flat_map(|c| &c[..512]).fold(loudest, |m, x| m.max(x.abs()));
            }
            loudest
        };
        let both = loudest(&s);
        s.track_mut(opposite).unwrap().mixer.mute = true;
        let alone = loudest(&s);
        assert!(alone > 0.1 && both < 1e-3, "to {output:?}: {alone} alone, {both} left of both");
    }
}

#[test]
fn monitoring_a_bus_preserves_the_next_returns_automation_clock() {
    let Setup { mut s, source, rec, .. } = setup();
    s.track_mut(source).unwrap().mixer.inserts[0] = delay();
    let bus = s.add_bus("Return", ChannelFormat::Stereo);
    s.track_mut(rec).unwrap().mixer.output = Route::Bus(bus);
    let id = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, None);
    let ret = s.track_mut(id).unwrap();
    ret.mixer.input = Route::Bus(bus);
    let mut lane = soundcraft_model::AutomationLane::new(AutoParam::Mute);
    lane.set_point(0, 0.0);
    lane.set_point(2_000, 1.0);
    ret.automation.push(lane);
    let mix = render_range(&s, ALL, 512);
    assert_eq!(mix[0].iter().position(|&sample| sample == 0.0), Some(2_000));
}

#[test]
fn a_frozen_audio_track_rejoins_its_render_after_monitoring_a_bus() {
    let Setup { mut s, rec, source, .. } = setup();
    s.track_mut(source).unwrap().mixer.inserts[0] = delay();
    add_ramp(&mut s, rec, -0.25);
    let mut render = FreezeRender::new(&s, rec).unwrap();
    let channels = render.step(|| true).unwrap().unwrap();
    let id = SourceId(1000);
    s.pool.insert(id, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    set_frozen_source(&mut s, rec, Some(id));
    set_frozen_late(&mut s, rec, render.late());
    // Only the render can play the negative ramp now.
    s.track_mut(rec).unwrap().playlist_mut().unwrap().clips.clear();
    let mut eng = MixEngine::new(48_000.0, 512);
    let mut out = vec![vec![0.0; 512]; 2];
    eng.render(&s, 0, 512, &mut out);
    assert!(out[0][500] > 0.2, "the monitored bus plays live");
    s.track_mut(rec).unwrap().mixer.input_monitor = false;
    eng.render(&s, 512, 512, &mut out);
    for (i, &got) in out[0].iter().enumerate() {
        let at = 512 + i - eng.latency;
        let want = -0.25 * (0.5 + 0.5 * at as f32 / FRAMES as f32);
        assert!((got - want).abs() < 1e-4, "sample {at}: {got}, want {want}");
    }
}
