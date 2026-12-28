//! A send's level automation is read at every sample, like the volume of its track: a curve sounds the same in
//! playback, whatever the size of the blocks, and in a bounce. A send's fader that is moved during playback ramps.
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
const BLOCK: usize = 512;

/// Something done to the session.
type Edit<'a> = &'a dyn Fn(&mut Session);

/// Plays blocks of `s`, each at its number in the song and after an edit.
fn played(mut s: Session, blocks: &[(usize, Edit<'_>)]) -> Vec<Vec<Vec<f32>>> {
    let mut mixer = MixEngine::new(48_000.0, BLOCK);
    let render = |(number, edit): &(usize, Edit<'_>)| {
        edit(&mut s);
        mixer.adopt(Vec::new()); // The player hands every edit over like this, and the mixer syncs to it.
        let mut out = vec![vec![0.0; BLOCK]; s.main_format().channels()];
        mixer.render(&s, (number * BLOCK) as i64, BLOCK, &mut out);
        out
    };
    blocks.iter().map(render).collect()
}

/// Checks that `heard` is what `unity`, the same block with the send at 0 dB, is at the level `db` gives for each sample.
fn has_level(what: &str, heard: &[Vec<f32>], unity: &[Vec<f32>], db: impl Fn(usize) -> f32) {
    assert!(unity.iter().flatten().any(|x| x.abs() > 0.05), "{what}: the send is heard");
    for (c, (heard, unity)) in heard.iter().zip(unity).enumerate() {
        for (i, (heard, unity)) in heard.iter().zip(unity).enumerate() {
            let want = unity * soundcraft_dsp::db_to_gain(db(i));
            assert!((heard - want).abs() < 1e-4, "{what}, channel {c}, sample {i}: {heard}, not {want}");
        }
    }
}

fn send(s: &mut Session, t: TrackId) -> &mut SendSlot {
    s.track_mut(t).unwrap().mixer.sends[0].as_mut().unwrap()
}

#[test]
fn a_moved_send_fader_goes_from_its_old_level_to_the_new_one_over_the_next_block() {
    for kind in [Send::Mono, Send::Stereo, Send::PreFader, Send::PanLane, Send::MuteLane, Send::LowPass] {
        let (s, t) = session(kind);
        // The mute lane mutes some of the blocks before.
        let nothing: Edit<'_> = &|_| {};
        let unity = played(s.clone(), &[0, 1, 2, 3].map(|number| (number, nothing)));
        for (from, to) in [(0.0, -12.0), (-12.0, 6.0), (0.0, -144.0), (-144.0, 0.0)] {
            if kind == Send::LowPass && from == -144.0 {
                continue; // The low-pass of a send that was silent starts from nothing.
            }
            let before = |s: &mut Session| send(s, t).level_db = from;
            let after = |s: &mut Session| send(s, t).level_db = to;
            let heard = played(s.clone(), &[(0, &before), (1, &before), (2, &before), (3, &after)]);
            let ramp = |i: usize| from + (to - from) * i as f32 / (BLOCK - 1) as f32;
            has_level(&format!("{kind:?}, {from} to {to} dB"), &heard[3], &unity[3], ramp);
            // A ride that is being written: its automation ends just before the block, on the level the fader has now.
            let start = |s: &mut Session| s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0)).points = points(&[(0, from)]);
            let ride = |s: &mut Session| s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0)).set_point(3 * BLOCK as i64 - 100, to);
            let heard = played(s.clone(), &[(0, &start), (1, &start), (2, &start), (3, &ride)]);
            has_level(&format!("{kind:?}, a ride from {from} to {to} dB"), &heard[3], &unity[3], ramp);
            // The same ride over a curve that is at `from` when the block starts and would go on rising.
            let curve = |s: &mut Session| {
                s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0)).points =
                    points(&[(0, from - 6.0), (3 * BLOCK as i64, from), (6 * BLOCK as i64, from + 6.0)]);
            };
            let ride = |s: &mut Session| {
                let lane = s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0));
                lane.points.truncate(1);
                lane.set_point(3 * BLOCK as i64 - 100, to);
            };
            if from > -144.0 {
                let heard = played(s.clone(), &[(0, &curve), (1, &curve), (2, &curve), (3, &ride)]);
                has_level(&format!("{kind:?}, a ride from a curve at {from} to {to} dB"), &heard[3], &unity[3], ramp);
            }
        }
    }
}

#[test]
fn a_send_that_was_not_heard_just_before_starts_at_its_own_level() {
    let (mut s, t) = session(Send::Mono);
    let other = s.add_bus("Echo", ChannelFormat::Stereo);
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Stereo, Some("Echo"));
    s.track_mut(aux).unwrap().mixer.input = Route::Bus(other);
    let quiet = SendSlot { level_db: -12.0, ..send(&mut s, t).clone() };
    let put = |slot: Option<SendSlot>| move |s: &mut Session| s.track_mut(t).unwrap().mixer.sends[0] = slot.clone();
    let nothing: Edit<'_> = &|_| {};
    let unity = &played(s.clone(), &[(3, nothing)])[0];
    let inactive = |s: &mut Session| s.track_mut(t).unwrap().inactive = true;
    let active = |s: &mut Session| {
        s.track_mut(t).unwrap().inactive = false;
        send(s, t).level_db = -12.0;
    };
    let cases: [(&str, [(usize, Edit<'_>); 3]); 5] = [
        ("after a jump", [(0, nothing), (1, nothing), (3, &put(Some(quiet.clone())))]),
        ("moved while muted", [(1, nothing), (2, &put(Some(SendSlot { mute: true, ..quiet.clone() }))), (3, &put(Some(quiet.clone())))]),
        ("on a track that was inactive", [(1, nothing), (2, &inactive), (3, &active)]),
        ("put into an empty slot", [(1, nothing), (2, &put(None)), (3, &put(Some(quiet.clone())))]),
        ("sent to another bus", [(1, nothing), (2, nothing), (3, &put(Some(SendSlot { target: Route::Bus(other), ..quiet.clone() })))]),
    ];
    for (what, blocks) in cases {
        has_level(what, &played(s.clone(), &blocks)[2], unity, |_| -12.0);
    }
}

#[test]
fn a_moved_fader_leaves_a_send_with_automation_at_the_level_of_its_curve() {
    let (mut s, t) = session(Send::Mono);
    let nothing: Edit<'_> = &|_| {};
    let unity = &played(s.clone(), &[(3, nothing)])[0];
    s.track_mut(t).unwrap().lane_mut(&AutoParam::SendLevel(0)).points = points(&[(0, -12.0)]);
    let moved = |s: &mut Session| send(s, t).level_db = 6.0;
    has_level("held by its curve", &played(s, &[(2, nothing), (3, &moved)])[1], unity, |_| -12.0);
}
