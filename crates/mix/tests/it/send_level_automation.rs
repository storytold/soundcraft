//! A send's level automation is read at every sample, like the volume of its track: a curve sounds the same in
//! playback, whatever the size of the blocks, and in a bounce.
use craft_audio::AudioBuffer;
use soundcraft_mix::{LFE_LOWPASS_KEY, MixEngine, render_range};
use soundcraft_model::{
    AutoParam, AutomationMode, AutomationPoint, ChannelFormat, Clip, Route, SendSlot, Session, SourceAudio, SourceId, SurroundPan, TrackId, TrackKind,
};
use soundcraft_time::Range;
use std::sync::Arc;

const LEN: i64 = 4096;

/// The ways of a send through the mixer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Send {
    Mono,
    Stereo,
    PreFader,
    PanLane,
    MuteLane,
    LowPass,
}

fn points(of: &[(i64, f32)]) -> Vec<AutomationPoint> {
    of.iter().map(|&(at, value)| AutomationPoint { at, value }).collect()
}

/// A track that is heard only through its send, which is at 0 dB.
fn session(kind: Send) -> (Session, TrackId) {
    let mut s = Session::default();
    let (width, wide) = match kind {
        Send::Stereo => (ChannelFormat::Stereo, ChannelFormat::Stereo),
        Send::LowPass => (ChannelFormat::Mono, ChannelFormat::Surround51),
        _ => (ChannelFormat::Mono, ChannelFormat::Stereo),
    };
    s.outputs[0].format = wide;
    let channels = (0..width.channels()).map(|c| (0..LEN).map(|i| 0.3 + 0.2 * (c as f32 + i as f32 * 0.01).sin()).collect()).collect();
    s.pool.insert(SourceId(903), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels })));
    let bus = s.add_bus("Verb", wide);
    let aux = s.add_track(TrackKind::Aux, wide, Some("Verb"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(bus);
    let t = s.add_track(TrackKind::Audio, width, Some("Gtr"));
    let clip = s.new_clip_id();
    let track = s.track_mut(t).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::audio(clip, "take", SourceId(903), 0, 0, LEN));
    track.mixer.output = Route::None;
    track.mixer.volume_db = -3.0;
    let mut send = SendSlot::new(Route::Bus(bus));
    send.level_db = 0.0;
    send.pre_fader = kind == Send::PreFader;
    match kind {
        Send::PanLane => track.lane_mut(&AutoParam::SendPan(0)).points = points(&[(0, -1.0), (LEN, 1.0)]),
        Send::MuteLane => track.lane_mut(&AutoParam::SendMute(0)).points = points(&[(0, 0.0), (900, 1.0), (1500, 0.0)]),
        Send::LowPass => send.surround = Some(SurroundPan { lfe_db: 0.0, ..SurroundPan::default() }),
        _ => {}
    }
    track.mixer.sends[0] = Some(send);
    if kind == Send::LowPass {
        s.edit.values.insert(LFE_LOWPASS_KEY.to_string(), 120.0);
    }
    (s, t)
}

#[test]
fn a_send_has_the_level_of_its_automation_at_every_sample() {
    for kind in [Send::Mono, Send::Stereo, Send::PreFader, Send::PanLane, Send::MuteLane, Send::LowPass] {
        let (mut s, t) = session(kind);
        let whole = Range::new(0, LEN);
        let unity = render_range(&s, whole, 256);
        let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0));
        // The first 1024 samples begin and end at the same level.
        lane.points = points(&[(100, -24.0), (700, 0.0), (701, -12.0), (1000, -24.0), (1030, -24.0), (3000, 6.0)]);
        let lane = lane.clone();
        for block in [16, 100, 512, 1024] {
            let out = render_range(&s, whole, block);
            assert_eq!(out.len(), unity.len());
            for (c, (out, unity)) in out.iter().zip(&unity).enumerate() {
                for (i, (heard, unity)) in out.iter().zip(unity).enumerate() {
                    let drawn = unity * 10f32.powf(lane.value_at(i as i64, 0.0) / 20.0);
                    assert!((heard - drawn).abs() < 1e-4, "{kind:?}, blocks of {block}, channel {c}, sample {i}: {heard}, not {drawn}");
                }
            }
        }
        assert!(unity.iter().flatten().any(|x| x.abs() > 0.05), "{kind:?}: the send is heard");
    }
}

/// Two breakpoints at one timestamp make the level jump there: the samples before it keep the earlier value instead of
/// ramping towards the later one.
#[test]
fn a_send_steps_at_two_breakpoints_on_one_timestamp() {
    let (mut s, t) = session(Send::Mono);
    let whole = Range::new(0, LEN);
    let unity = render_range(&s, whole, 256);
    // The duplicates after another breakpoint, and at the lane's first timestamp.
    for knots in [[(0, -24.0), (100, -24.0), (100, 0.0), (1000, 0.0)], [(100, -24.0), (100, 0.0), (1000, 0.0), (2000, -12.0)]] {
        let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0));
        lane.points = points(&knots);
        let lane = lane.clone();
        for block in [16, 100, 101, 512, 1024] {
            let out = render_range(&s, whole, block);
            for (i, (heard, unity)) in out[0].iter().zip(&unity[0]).enumerate() {
                let drawn = unity * 10f32.powf(lane.value_at(i as i64, 0.0) / 20.0);
                assert!((heard - drawn).abs() < 1e-4, "{knots:?}, blocks of {block}, sample {i}: {heard}, not {drawn}");
            }
        }
        let out = render_range(&s, whole, 512);
        let held = unity[0][50] * 10f32.powf(-24.0 / 20.0);
        assert!((out[0][50] - held).abs() < 1e-4, "{knots:?}: {} before the step, not {held}", out[0][50]);
    }
}

#[test]
fn a_send_keeps_its_own_level_when_the_track_does_not_read_its_automation() {
    let (mut s, t) = session(Send::Mono);
    let whole = Range::new(0, LEN);
    let unity = render_range(&s, whole, 512);
    let track = s.track_mut(t).unwrap();
    track.lane_mut(&AutoParam::SendLevel(0)).points = points(&[(0, -60.0), (LEN, 0.0)]);
    track.mixer.automation_mode = AutomationMode::Off;
    assert_eq!(render_range(&s, whole, 512), unity);
}

/// The position stands still while the transport is stopped: a send of a monitored input that moved along its curve in
/// every block would go up and down with the blocks.
#[test]
fn a_send_of_a_monitored_input_has_one_level_while_stopped() {
    let (mut s, t) = session(Send::Mono);
    let track = s.track_mut(t).unwrap();
    track.mixer.input = Route::Hardware("In 1".into());
    track.mixer.input_monitor = true;
    track.lane_mut(&AutoParam::SendLevel(0)).points = points(&[(0, -24.0), (LEN, 0.0)]);
    let mut mixer = MixEngine::new(48_000.0, 512);
    mixer.monitor_only = true;
    mixer.input = vec![vec![0.5; 512]];
    let mut out = vec![vec![0.0; 512]; 2];
    mixer.render(&s, 1000, 512, &mut out);
    assert!(out[0][0] > 0.001, "the input is heard: {}", out[0][0]);
    assert!(out[0].iter().all(|x| *x == out[0][0]), "{} at the start, {} at the end of the block", out[0][0], out[0][511]);
}

/// Samplewise send level applies before a prepared route's compensation delay. It must not
/// revert to blockwise gain (or alter the LFE filter's input) when a parallel Aux graph is active.
#[test]
fn a_delayed_parallel_send_keeps_samplewise_level() {
    for kind in [Send::Mono, Send::Stereo, Send::PreFader, Send::PanLane, Send::MuteLane, Send::LowPass] {
        let (mut s, t) = session(kind);
        let width = s.main_format();
        let first = s.tracks[0].id;
        let first_bus = s.busses[0].id;
        let joined = s.add_bus("Joined return", width);
        s.track_mut(first).unwrap().mixer.output = Route::Bus(joined);
        let next = s.add_track(TrackKind::Aux, width, Some("Joined return"));
        s.track_mut(next).unwrap().mixer.input = Route::Bus(joined);

        // A silent independent root with a real insert latency makes the original send's edge
        // wait on this bus, then both signals run through two Aux strips.
        let latent = s.add_track(TrackKind::Audio, width, Some("Latency reference"));
        let mixer = &mut s.track_mut(latent).unwrap().mixer;
        mixer.output = Route::Bus(first_bus);
        let mut compressor = soundcraft_model::Insert::new("compressor");
        compressor.params.insert("lookahead".into(), 5.0);
        compressor.params.insert("ratio".into(), 1.0);
        mixer.inserts[0] = Some(compressor);
        assert!(soundcraft_mix::PreparedPathPdc::prepare(&s, 512).is_some());
        // Pan/mute automation is separately evaluated on its age clock and remains unchanged;
        // compare only the level lane against the same graph with unity send gain.
        let whole = Range::new(0, LEN);
        let unity = render_range(&s, whole, 256);
        let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0));
        lane.points = points(&[(100, -24.0), (700, 0.0), (701, -12.0), (1000, -24.0), (3000, 6.0)]);
        let lane = lane.clone();
        for block in [16, 100, 512] {
            let out = render_range(&s, whole, block);
            assert_eq!(out.len(), unity.len());
            for (c, (out, unity)) in out.iter().zip(&unity).enumerate() {
                for (i, (heard, unity)) in out.iter().zip(unity).enumerate() {
                    let drawn = unity * 10f32.powf(lane.value_at(i as i64, 0.0) / 20.0);
                    assert!((heard - drawn).abs() < 1e-4, "{kind:?}, block {block}, channel {c}, sample {i}: {heard}, not {drawn}");
                }
            }
        }
        assert!(unity.iter().flatten().any(|x| x.abs() > 0.05), "{kind:?}: send is heard");
    }
}
