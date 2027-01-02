use std::collections::HashMap;
use std::sync::Arc;

use craft_audio::AudioBuffer;
use soundcraft_dsp::Plugin;

use super::send_automation::SignalAge;
use super::strip::{ArmedInput, Block, BusBuf, Feeds, LiveInput, MAX_LATENCY, PluginSlot, Strip, process_strip};
use super::*;

#[test]
fn known_bus_ages_accumulate_and_mixed_ages_keep_the_legacy_clock() {
    let mut bus = SignalAge::Empty;
    assert_eq!(bus.input(SignalAge::Known(48)), SignalAge::Known(48));
    bus.include(SignalAge::Known(71));
    bus.include(SignalAge::Known(71));
    assert_eq!(bus.input(SignalAge::Known(48)), SignalAge::Known(71));
    let aux_pre = bus.delayed(23);
    let aux_post = aux_pre.delayed(48);
    assert_eq!(aux_pre, SignalAge::Known(94));
    assert_eq!(aux_post, SignalAge::Known(142));
    assert_eq!(aux_pre.clock(300).at(0), 206);
    assert_eq!(aux_post.clock(300).at(0), 158);
    let nested = aux_post.delayed(71);
    assert_eq!(nested, SignalAge::Known(213));
    bus.include(SignalAge::Known(142));
    assert_eq!(bus, SignalAge::Mixed);
    assert_eq!(bus.delayed(71).clock(300).at(0), 300);
}

#[test]
fn age_overflow_preserves_audio_with_the_legacy_clock_fallback() {
    let age = SignalAge::Known(u64::MAX).delayed(1);
    assert_eq!(age, SignalAge::Mixed);
    assert_eq!(age.clock(-7).at(3), -4);
    let mut bus = SignalAge::Known(71);
    bus.include(SignalAge::Empty);
    assert_eq!(bus, SignalAge::Known(71));
}

#[test]
fn processed_insert_age_is_uncapped_while_pdc_stays_capped_and_overflow_falls_back() {
    struct DeclaredDelay {
        inner: Box<dyn Plugin>,
        latency: usize,
    }
    impl Plugin for DeclaredDelay {
        fn info(&self) -> &'static soundcraft_dsp::PluginInfo {
            self.inner.info()
        }
        fn prepare(&mut self, rate: f32, block: usize, channels: usize) {
            self.inner.prepare(rate, block, channels);
        }
        fn reset(&mut self) {
            self.inner.reset();
        }
        fn set_param(&mut self, id: &str, value: f32) -> bool {
            self.inner.set_param(id, value)
        }
        fn param(&self, id: &str) -> Option<f32> {
            self.inner.param(id)
        }
        fn process(&mut self, io: &mut [Vec<f32>], frames: usize) {
            self.inner.process(io, frames);
        }
        fn latency(&self) -> usize {
            self.latency
        }
    }
    fn slot(latency: usize) -> PluginSlot {
        let mut inner = soundcraft_dsp::create("gain").unwrap();
        inner.prepare(48_000.0, 16, 1);
        PluginSlot::test_instance("gain".into(), 1, Box::new(DeclaredDelay { inner, latency }))
    }
    let mut source = Session::default();
    source.edit.delay_compensation = false;
    let audio = source.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let source_id = soundcraft_model::SourceId(900);
    source.pool.insert(source_id, Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 16]] })));
    let clip = source.new_clip_id();
    let track = source.track_mut(audio).unwrap();
    track.playlist_mut().unwrap().clips.push(Clip::audio(clip, "Declared-age reference", source_id, 0, 0, 16));
    track.mixer.inserts[0] = Some(soundcraft_model::Insert::new("gain"));
    track.mixer.inserts[1] = Some(soundcraft_model::Insert::new("gain"));
    let mut pre = soundcraft_model::SendSlot::new(Route::None);
    pre.pre_fader = true;
    track.mixer.sends[0] = Some(pre);
    let mut strip = Strip::new();
    strip.buf = vec![vec![0.0; 16]];
    strip.scratch = vec![0.0; 16];
    strip.plugins = vec![Some(slot(MAX_LATENCY + 5)), Some(slot(MAX_LATENCY + 9))];
    let busses = HashMap::new();
    let live = LiveInput {
        direct_monitor_available: false,
        input: &[],
        midi: &[],
        ports: None,
        midi_lost: 0,
        audition: &[],
        audition_lost: false,
        monitor_only: false,
        recording: false,
        midi_only: false,
        armed_input: ArmedInput::Clips,
        bus_pos: 0,
    };
    let blk = Block { pos: 0, start: Some(0), frames: 16, soloed_out: false, vca: None, pre_tap: false, solo_ramp: None };
    process_strip(&source, source.track(audio).unwrap(), &mut strip, Feeds { busses: &busses, strips: None }, &live, blk);
    let declared_sum = 2 * MAX_LATENCY as u64 + 14;
    assert_eq!(strip.latency, MAX_LATENCY, "the existing PDC cap remains unchanged");
    assert_eq!(strip.send_pre_age, SignalAge::Known(declared_sum));
    assert_eq!(strip.send_post_age, SignalAge::Known(declared_sum));
    assert_eq!(strip.align.len, 0);
    assert_eq!(strip.align_pre.len, 0);
    assert_eq!(strip.pre, vec![vec![0.25; 16]]);
    assert_eq!(strip.buf, strip.pre, "declared age metadata never changes the processed PCM");

    let bus = source.add_bus("Overflowing known input", ChannelFormat::Mono);
    let aux = source.add_track(TrackKind::Aux, ChannelFormat::Mono, None);
    let track = source.track_mut(aux).unwrap();
    track.mixer.input = Route::Bus(bus);
    track.mixer.inserts[0] = Some(soundcraft_model::Insert::new("gain"));
    let busses = HashMap::from([(
        bus,
        BusBuf { fmt: ChannelFormat::Mono, buf: vec![vec![0.25; 16]], age: SignalAge::Known(u64::MAX), resting_age: SignalAge::Empty, fed: true },
    )]);
    let mut aux_strip = Strip::new();
    aux_strip.buf = vec![vec![0.0; 16]];
    aux_strip.plugins = vec![Some(slot(1))];
    process_strip(&source, source.track(aux).unwrap(), &mut aux_strip, Feeds { busses: &busses, strips: None }, &live, blk);
    assert_eq!(aux_strip.latency, 1);
    assert_eq!(aux_strip.send_pre_age, SignalAge::Mixed);
    assert_eq!(aux_strip.send_post_age, SignalAge::Mixed);
    assert_eq!(aux_strip.send_post_age.clock(300).at(0), 300);
    assert_eq!(aux_strip.buf, vec![vec![0.25; 16]], "overflow preserves the output instead of silencing it");
}

/// An aux that nothing goes into rests, and has little say in how late its bus is. Not so an audio track that plays its
/// clips around a punch, also when the bus it records is silent.
#[test]
fn clips_around_a_punch_do_not_rest_while_the_bus_is_silent() {
    let mut s = Session::default();
    s.edit.set_flag(MONITOR_ARMED_INPUT, true);
    let bus = s.add_bus("Silent", ChannelFormat::Mono);
    let silent = BusBuf { fmt: ChannelFormat::Mono, buf: vec![vec![0.0; 16]], age: SignalAge::Empty, resting_age: SignalAge::Empty, fed: false };
    let busses = HashMap::from([(bus, silent)]);
    let live = LiveInput {
        direct_monitor_available: false,
        input: &[],
        midi: &[],
        ports: None,
        midi_lost: 0,
        audition: &[],
        audition_lost: false,
        monitor_only: false,
        recording: true,
        midi_only: false,
        armed_input: ArmedInput::Punch { from: 4, to: 8 },
        bus_pos: 0,
    };
    let blk = Block { pos: 0, start: Some(0), frames: 16, soloed_out: false, vca: None, pre_tap: false, solo_ramp: None };
    let mut rests = |kind: TrackKind| {
        let id = s.add_track(kind, ChannelFormat::Mono, None);
        let t = s.track_mut(id).unwrap();
        t.mixer.input = Route::Bus(bus);
        t.mixer.record_arm = kind == TrackKind::Audio;
        let mut strip = Strip::new();
        strip.buf = vec![vec![0.0; 16]];
        process_strip(&s, s.track(id).unwrap(), &mut strip, Feeds { busses: &busses, strips: None }, &live, blk);
        strip.resting
    };
    assert!(rests(TrackKind::Aux));
    assert!(!rests(TrackKind::Audio));
}

/// After a jump the clock stands still until the sound from there arrives. Those frames share one pan, also when the jump
/// is to just before the grid the pan is read on; a pan matrix for every frame would keep the audio thread busy.
#[test]
fn frames_that_wait_for_the_sound_after_a_jump_share_one_pan() {
    let mut s = Session::default();
    let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    let t = s.track_mut(id).unwrap();
    t.lane_mut(&AutoParam::Pan(0)).set_point(0, -1.0);
    let (to, frames) = (64_063, 512);
    let segments = |start: Option<i64>, late: u64| {
        let clock = Block { pos: to, start, frames, soloed_out: false, vca: None, pre_tap: false, solo_ramp: None }.clock(SignalAge::Known(late));
        let mut starts = vec![0];
        while let Some(end) = starts.last().map(|start| pan_segment(t, clock, *start, frames).1).filter(|end| *end < frames) {
            starts.push(end);
        }
        starts.len()
    };
    let played = |late: u64| segments(Some(to), late);
    assert!(played(480) <= played(0), "{} with the sound late, {} without", played(480), played(0));
    assert_eq!(played(4_096), 1, "nothing arrives in this block");
    assert_eq!(segments(None, 480), 1, "while stopped, all of it is at the playhead");
}
