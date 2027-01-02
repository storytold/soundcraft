//! Tracks fed by an instrument's extra outputs (`Route::Instrument`).

use super::*;
use soundcraft_dsp::{OutputBus, Plugin};
use soundcraft_model::Insert;

const KIT: &str = "clap:test.kit";

/// An instrument with one extra output, which plays a ramp: its frame `n` is `(n + 1) / 65536`,
/// `lag` frames late. The main output is silent. As in a real one, an output that is off is silent.
struct Kit {
    inner: Box<dyn Plugin>,
    buses: Vec<OutputBus>,
    extra: Vec<f32>,
    on: bool,
    lag: usize,
    at: usize,
    /// From this frame on, the extra output is not a number.
    breaks_at: usize,
}

fn ramp(n: usize) -> f32 {
    (n + 1) as f32 / 65_536.0
}

impl Plugin for Kit {
    fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
        self.inner.info()
    }
    fn prepare(&mut self, _: f32, max_block: usize, _: usize) {
        self.extra = vec![0.0; max_block];
        self.on = false;
    }
    fn reset(&mut self) {}
    fn set_param(&mut self, id: &str, v: f32) -> bool {
        self.inner.set_param(id, v)
    }
    fn param(&self, id: &str) -> Option<f32> {
        self.inner.param(id)
    }
    fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
        io.iter_mut().for_each(|c| c.iter_mut().take(frames).for_each(|x| *x = 0.0));
        for (i, x) in self.extra.iter_mut().enumerate().take(frames) {
            *x = if self.on { (self.at + i).checked_sub(self.lag).map_or(0.0, ramp) } else { 0.0 };
        }
        if self.at >= self.breaks_at {
            self.extra.fill(f32::NAN);
        }
        self.at += frames;
    }
    fn latency(&self) -> usize {
        self.lag
    }
    fn output_buses(&self) -> &[OutputBus] {
        &self.buses
    }
    fn set_output_bus_active(&mut self, bus: usize, on: bool) {
        if bus == 1 {
            self.on = on;
        }
    }
    fn tap_output(&self, _: usize, dst: &mut [Vec<f32>], frames: usize) {
        for d in dst {
            d[..frames].copy_from_slice(&self.extra[..frames]);
        }
    }
}

/// Puts a new kit, `lag` frames late, on the instrument track `inst`.
fn load_kit(eng: &mut MixEngine, inst: TrackId, lag: usize) {
    load_breaking_kit(eng, inst, lag, usize::MAX);
}

fn load_breaking_kit(eng: &mut MixEngine, inst: TrackId, lag: usize, breaks_at: usize) {
    eng.adopt(vec![new_kit(inst, lag, breaks_at)]);
}

fn new_kit(inst: TrackId, lag: usize, breaks_at: usize) -> PreparedInstance {
    let out = |name: &str| OutputBus { name: name.into(), channels: 1 };
    let mut kit = Kit {
        inner: soundcraft_dsp::create("gain").unwrap(),
        buses: vec![out("Main"), out("Kick")],
        extra: Vec::new(),
        on: false,
        lag,
        at: 0,
        breaks_at,
    };
    kit.prepare(48_000.0, 512, 2);
    PreparedInstance { track: inst, slot: INSTRUMENT_SLOT, id: KIT.into(), ch: 2, plugin: Box::new(kit), values: Default::default() }
}

/// A kit whose extra output feeds a mono track of `kind`: the engine, session, instrument and that track.
fn kit_into(kind: TrackKind, lag: usize) -> (MixEngine, Session, TrackId, TrackId) {
    let mut s = Session::default();
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(inst).unwrap().instrument = Some(Insert::new(KIT));
    let to = s.add_track(kind, ChannelFormat::Mono, None);
    s.track_mut(to).unwrap().mixer.input = Route::Instrument { track: inst, bus: 1 };
    let mut eng = MixEngine::new(48_000.0, 512);
    eng.set_external_instances(true);
    load_kit(&mut eng, inst, lag);
    (eng, s, inst, to)
}

/// The left channel of `blocks` blocks of 512 frames from `pos`.
fn play(eng: &mut MixEngine, s: &Session, pos: usize, blocks: usize) -> Vec<f32> {
    let mut heard = Vec::new();
    for b in 0..blocks {
        let mut out = vec![vec![0.0f32; 512]; 2];
        eng.render(s, (pos + b * 512) as i64, 512, &mut out);
        heard.extend_from_slice(&out[0]);
    }
    heard
}

/// A built-in insert that makes a track late, and by how much.
fn late_insert() -> (Insert, usize) {
    let late = |id: &&str| {
        let mut p = soundcraft_dsp::create(id).unwrap();
        p.prepare(48_000.0, 512, 2);
        Some((Insert::new(*id), p.latency())).filter(|(_, n)| (1..512).contains(n))
    };
    soundcraft_dsp::plugins().iter().find_map(|p| late(&p.id)).unwrap()
}

/// The first frame that is heard.
fn first_heard(out: &[f32]) -> Option<usize> {
    out.iter().position(|x| *x != 0.0)
}

#[test]
fn an_extra_output_waits_for_the_instrument_tracks_own_inserts() {
    let (mut eng, mut s, inst, _) = kit_into(TrackKind::Aux, 0);
    let (late, latency) = late_insert();
    s.track_mut(inst).unwrap().mixer.inserts[0] = Some(late);
    let heard = play(&mut eng, &s, 0, 2);
    assert_eq!(eng.latency, latency);
    assert_eq!(first_heard(&heard), Some(eng.latency), "in step with the instrument's main output, which passes the insert");
}

#[test]
fn an_extra_output_is_heard_again_when_another_instrument_takes_over() {
    let (mut eng, s, inst, _) = kit_into(TrackKind::Aux, 0);
    assert_eq!(first_heard(&play(&mut eng, &s, 0, 1)), Some(0));
    load_kit(&mut eng, inst, 0);
    assert_eq!(first_heard(&play(&mut eng, &s, 512, 1)), Some(0), "the new one's output is switched on too");
}

#[test]
fn an_extra_output_goes_silent_with_its_instrument() {
    let (mut eng, mut s, inst, _) = kit_into(TrackKind::Aux, 0);
    play(&mut eng, &s, 0, 2);
    eng.monitor_only = true;
    assert_eq!(first_heard(&play(&mut eng, &s, 1024, 1)), None, "stopped");
    eng.monitor_only = false;
    assert_eq!(first_heard(&play(&mut eng, &s, 1024, 1)), Some(0));
    s.track_mut(inst).unwrap().inactive = true;
    assert_eq!(first_heard(&play(&mut eng, &s, 1536, 1)), None, "inactive");
}

/// What waited in the delay line of an extra output when its instrument went inactive is not played later.
#[test]
fn an_instrument_that_is_active_again_plays_nothing_old() {
    let (mut eng, mut s, inst, _) = kit_into(TrackKind::Aux, 0);
    let (late, latency) = late_insert();
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(other).unwrap().mixer.inserts[0] = Some(late);
    play(&mut eng, &s, 0, 2);
    s.track_mut(inst).unwrap().inactive = true;
    play(&mut eng, &s, 1024, 2);
    s.track_mut(inst).unwrap().inactive = false;
    assert_eq!(first_heard(&play(&mut eng, &s, 2048, 2)), Some(latency));
}

#[test]
fn soloing_an_instrument_or_the_track_of_its_extra_output_plays_that_output() {
    let (mut eng, mut s, inst, aux) = kit_into(TrackKind::Aux, 0);
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    for (soloed, heard) in [(inst, true), (aux, true), (other, false)] {
        for t in [inst, aux, other] {
            s.track_mut(t).unwrap().mixer.solo = t == soloed;
        }
        eng.reset();
        assert_eq!(first_heard(&play(&mut eng, &s, 0, 2)[512..]).is_some(), heard, "{soloed:?} soloed");
    }
}

/// A new aux is Solo Safe, for the effects of the track that is soloed. That doesn't keep an instrument's output on when
/// the solo mutes the instrument.
#[test]
fn a_solo_safe_return_of_an_extra_output_is_heard_with_its_instrument_only() {
    let (mut eng, mut s, inst, aux) = kit_into(TrackKind::Aux, 0);
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(aux).unwrap().mixer.solo_safe = true;
    for (soloed, safe, heard) in [(other, false, false), (other, true, true), (inst, false, true), (aux, false, true)] {
        for t in [inst, aux, other] {
            s.track_mut(t).unwrap().mixer.solo = t == soloed;
        }
        s.track_mut(inst).unwrap().mixer.solo_safe = safe;
        eng.reset();
        assert_eq!(first_heard(&play(&mut eng, &s, 0, 2)[512..]).is_some(), heard, "{soloed:?} soloed, instrument safe: {safe}");
    }
}

#[test]
fn an_extra_output_that_breaks_goes_silent_and_is_reported() {
    let (mut eng, s, inst, _) = kit_into(TrackKind::Aux, 0);
    load_breaking_kit(&mut eng, inst, 0, 512);
    assert_eq!(first_heard(&play(&mut eng, &s, 0, 1)), Some(0));
    assert_eq!(first_heard(&play(&mut eng, &s, 512, 2)), None);
    assert_ne!(eng.meters[&inst].plugin_failures, PluginFailures::default());
}

/// Two blocks of what a kit `lag` frames late gives a track that records it, and how late the mixer says that is. `insert`
/// is on another track.
fn record(lag: usize, insert: Option<Insert>) -> (Vec<f32>, usize) {
    let (mut eng, mut s, _, to) = kit_into(TrackKind::Audio, lag);
    s.track_mut(to).unwrap().mixer.record_arm = true;
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(other).unwrap().mixer.inserts[0] = insert;
    eng.recording = true;
    let input = s.track(to).unwrap().mixer.input.clone();
    let mut take = Vec::new();
    for block in 0..2 {
        play(&mut eng, &s, block * 512, 1);
        let mut read = vec![vec![9.0; 512]];
        eng.read_input(&input, ChannelFormat::Mono, 512, &mut read);
        take.extend_from_slice(&read[0]);
    }
    (take, eng.input_latency(&input))
}

#[test]
fn a_recorder_knows_how_late_an_instrument_is() {
    let whole: Vec<f32> = (0..1024).map(ramp).collect();
    // A recorded track goes on without waiting for the others, so another track's late plug-in changes nothing.
    for (lag, insert) in [(0, None), (100, None), (0, Some(late_insert().0))] {
        let (take, late) = record(lag, insert);
        assert!(late >= lag, "{late}");
        assert_eq!(take[late..], whole[..1024 - late]);
    }
}

#[test]
fn a_track_that_hears_an_instrument_plays_in_step_with_the_others() {
    let (mut eng, mut s, _, to) = kit_into(TrackKind::Audio, 0);
    s.track_mut(to).unwrap().mixer.input_monitor = true;
    let (late, latency) = late_insert();
    let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    s.track_mut(other).unwrap().mixer.inserts[0] = Some(late);
    assert_eq!(first_heard(&play(&mut eng, &s, 0, 2)), Some(latency));
    let (mut eng, mut s, _, to) = kit_into(TrackKind::Audio, 100);
    s.track_mut(to).unwrap().mixer.input_monitor = true;
    assert_eq!(first_heard(&play(&mut eng, &s, 0, 2)), Some(100), "a late instrument doesn't wait twice");
}

/// Sending another output of the instrument to a track while it plays leaves the outputs that already play alone.
#[test]
fn an_extra_output_plays_on_while_another_one_is_picked() {
    let heard = |pick: bool| {
        let (mut eng, mut s, inst, _) = kit_into(TrackKind::Aux, 0);
        // Another track is late, so the extra output waits in its delay line.
        let slow = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.track_mut(slow).unwrap().mixer.inserts[0] = Some(late_insert().0);
        let other = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
        s.track_mut(other).unwrap().mixer.mute = true;
        let mut out = play(&mut eng, &s, 0, 3);
        if pick {
            s.track_mut(other).unwrap().mixer.input = Route::Instrument { track: inst, bus: 0 };
        }
        out.extend(play(&mut eng, &s, 3 * 512, 3));
        out
    };
    assert!(first_heard(&heard(false)).is_some());
    assert_eq!(heard(true), heard(false));
}

/// An instrument that broke is named by a bounce also when only its extra output is heard.
#[test]
fn a_broken_instrument_is_reported_when_only_its_extra_output_is_heard() {
    let (mut eng, mut s, inst, aux) = kit_into(TrackKind::Aux, 0);
    load_breaking_kit(&mut eng, inst, 0, 512);
    s.track_mut(inst).unwrap().mixer.mute = true;
    play(&mut eng, &s, 0, 4);
    let failed = |eng: &MixEngine, s: &Session| eng.failed_plugins(s, None, crate::Range::new(0, 2048));
    assert_eq!(failed(&eng, &s), [(inst, INSTRUMENT_SLOT)]);
    s.track_mut(aux).unwrap().mixer.mute = true;
    play(&mut eng, &s, 2048, 1);
    assert_eq!(failed(&eng, &s), [], "nothing of it is heard");
}

/// Picking and dropping an instrument's outputs while it plays, and replacing the instrument, need no buffers from the
/// audio thread when the parts were made ahead, and sound the same as without them.
#[test]
fn outputs_picked_during_playback_use_buffers_made_ahead() {
    let mut s = Session::default();
    let inst = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    s.track_mut(inst).unwrap().instrument = Some(Insert::new(KIT));
    let aux = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    let late = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let mut engines = [MixEngine::new(48_000.0, 512), MixEngine::new(48_000.0, 512)];
    engines.iter_mut().for_each(|e| e.set_external_instances(true));
    let mut maker = PartsMaker::default();
    let mut heard = Vec::new();
    for step in 0..60_i64 {
        let input = |bus| Route::Instrument { track: inst, bus };
        let mut hosted = [Vec::new(), Vec::new()];
        match step {
            0 => hosted = [vec![new_kit(inst, 100, usize::MAX)], vec![new_kit(inst, 100, usize::MAX)]],
            5 => s.track_mut(aux).unwrap().mixer.input = input(1),
            // The output waits for a later track: its delay line holds sound from here on.
            15 => s.track_mut(late).unwrap().mixer.inserts[0] = Some(late_insert().0),
            // A second output while the first plays on.
            20 => {
                let main = s.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
                s.track_mut(main).unwrap().mixer.input = input(0);
            }
            30 => s.track_mut(aux).unwrap().mixer.input = Route::None,
            35 => s.track_mut(aux).unwrap().mixer.input = input(1),
            40 => hosted = [vec![new_kit(inst, 0, usize::MAX)], vec![new_kit(inst, 0, usize::MAX)]],
            50 => s.track_mut(inst).unwrap().instrument = None,
            _ => {}
        }
        let [ahead, here] = hosted;
        if let Some((parts, now)) = maker.parts(&s, 48_000.0, 512, &ahead, &[]) {
            assert!(engines[0].offer(parts).is_none());
            maker = now;
        }
        let names: Vec<&str> = maker.instrument_outs().iter().flat_map(|(_, outs)| outs).map(|o| o.name.as_str()).collect();
        assert_eq!(names.is_empty(), step >= 50, "step {step}: {names:?}");
        for (eng, instances) in engines.iter_mut().zip([ahead, here]) {
            if !instances.is_empty() {
                eng.adopt(instances);
            }
        }
        let [with, without] = [0, 1].map(|i| play(&mut engines[i], &s, step as usize * 512, 1));
        assert_eq!(with, without, "block {step}");
        assert_eq!(engines[0].parts_made_here(), 0, "block {step}");
        engines[0].take_offered(&mut offers());
        heard.push(with.iter().any(|x| *x != 0.0));
    }
    assert!(!heard[4] && heard[10] && heard[25] && !heard[32] && heard[38] && heard[45] && !heard[55], "{heard:?}");
    assert!(engines[1].parts_made_here() > 0);
}
