use std::collections::HashMap;
use std::sync::Arc;

use craft_audio::AudioBuffer;
use soundcraft_dsp::Plugin;

use super::send_automation::SignalAge;
use super::strip::{ArmedInput, Block, BusBuf, LiveInput, MAX_LATENCY, PluginSlot, Strip, process_strip};
use super::*;

#[test]
fn known_bus_ages_accumulate_and_mixed_ages_keep_the_legacy_clock() {
    let mut bus = SignalAge::Empty;
    assert_eq!(bus.input(), SignalAge::Known(0));
    bus.include(SignalAge::Known(71));
    bus.include(SignalAge::Known(71));
    assert_eq!(bus, SignalAge::Known(71));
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
        input: &[],
        midi: &[],
        ports: None,
        midi_lost: 0,
        monitor_only: false,
        recording: false,
        click: crate::click::Click::Off,
        click_delay: 0,
        armed_input: ArmedInput::Clips,
        block: 1,
    };
    let blk = Block { pos: 0, frames: 16, any_solo: false };
    process_strip(&source, source.track(audio).unwrap(), &mut strip, &busses, &live, blk);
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
    let busses = HashMap::from([(bus, BusBuf { fmt: ChannelFormat::Mono, buf: vec![vec![0.25; 16]], age: SignalAge::Known(u64::MAX) })]);
    let mut aux_strip = Strip::new();
    aux_strip.buf = vec![vec![0.0; 16]];
    aux_strip.plugins = vec![Some(slot(1))];
    process_strip(&source, source.track(aux).unwrap(), &mut aux_strip, &busses, &live, blk);
    assert_eq!(aux_strip.latency, 1);
    assert_eq!(aux_strip.send_pre_age, SignalAge::Mixed);
    assert_eq!(aux_strip.send_post_age, SignalAge::Mixed);
    assert_eq!(aux_strip.send_post_age.clock(300).at(0), 300);
    assert_eq!(aux_strip.buf, vec![vec![0.25; 16]], "overflow preserves the output instead of silencing it");
}

/// A Click track's click is held back by the delay compensation: its sends read their automation
/// that far back, as for the bus audio it may also take, and by the track's clock when the two
/// are held back differently.
#[test]
fn a_click_tracks_send_age_counts_the_clicks_delay() {
    let mut s = Session::default();
    s.edit.click = true;
    let bus = s.add_bus("Into the click", ChannelFormat::Mono);
    let click = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Click"));
    s.track_mut(click).unwrap().comments = crate::CLICK_TRACK_COMMENT.into();
    let live = LiveInput {
        input: &[],
        midi: &[],
        ports: None,
        midi_lost: 0,
        monitor_only: false,
        recording: false,
        click: crate::click::Click::Metronome,
        click_delay: 300,
        armed_input: ArmedInput::Clips,
        block: 1,
    };
    let blk = Block { pos: 0, frames: 16, any_solo: false };
    let age = |s: &Session, busses: &HashMap<_, _>| {
        let mut strip = Strip::new();
        strip.buf = vec![vec![0.0; 16]];
        strip.scratch = vec![0.0; 16];
        process_strip(s, s.track(click).unwrap(), &mut strip, busses, &live, blk);
        strip.send_post_age
    };
    assert_eq!(age(&s, &HashMap::new()), SignalAge::Known(300), "the click alone");
    s.track_mut(click).unwrap().mixer.input = Route::Bus(bus);
    let fed = |a| HashMap::from([(bus, BusBuf { fmt: ChannelFormat::Mono, buf: vec![vec![0.0; 16]], age: a })]);
    assert_eq!(age(&s, &fed(SignalAge::Empty)), SignalAge::Known(300), "nothing on the bus");
    assert_eq!(age(&s, &fed(SignalAge::Known(300))), SignalAge::Known(300), "the bus held back as long");
    assert_eq!(age(&s, &fed(SignalAge::Known(500))), SignalAge::Mixed, "the bus held back longer");
}

/// With no click to hear (the click off, or an offline render), a Click track's sends read their
/// automation as far back as the bus audio it takes is held, not by the track's clock; while the
/// click it held back when the click went off still plays out, they read it as before.
#[test]
fn a_click_tracks_send_age_leaves_the_bus_age_when_no_click_is_heard() {
    let mut s = Session::default();
    s.edit.click = true;
    let bus = s.add_bus("Into the click", ChannelFormat::Mono);
    let click = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Click"));
    let t = s.track_mut(click).unwrap();
    t.comments = crate::CLICK_TRACK_COMMENT.into();
    t.mixer.input = Route::Bus(bus);
    let busses = HashMap::from([(bus, BusBuf { fmt: ChannelFormat::Mono, buf: vec![vec![0.0; 16]], age: SignalAge::Known(500) })]);
    let live = |click, block| LiveInput {
        input: &[],
        midi: &[],
        ports: None,
        midi_lost: 0,
        monitor_only: false,
        recording: false,
        click,
        click_delay: 300,
        armed_input: ArmedInput::Clips,
        block,
    };
    let mut strip = Strip::new();
    strip.buf = vec![vec![0.0; 16]];
    strip.scratch = vec![0.0; 16];
    let mut age = |click, block, pos| {
        process_strip(&s, s.track(click_id(&s)).unwrap(), &mut strip, &busses, &live(click, block), Block { pos, frames: 16, any_solo: false });
        strip.send_post_age
    };
    let (off, on) = (crate::click::Click::Off, crate::click::Click::Metronome);
    assert_eq!(age(off, 1, 0), SignalAge::Known(500), "no click yet: the bus's age");
    assert_eq!(age(on, 2, 16), SignalAge::Mixed, "the click with the bus held back longer");
    // The click goes off: what the line still holds plays out for 300 frames.
    let mut block = 3;
    let mut pos = 32;
    while pos < 32 + 300 {
        assert_eq!(age(off, block, pos), SignalAge::Mixed, "the held click still plays at {pos}");
        block += 1;
        pos += 16;
    }
    assert_eq!(age(off, block, pos), SignalAge::Known(500), "the held click has played out");
}

/// The click held back when the click goes off still passes the Click track's inserts and its
/// alignment with the other aux returns after it leaves the line: each send tap reads its
/// automation as far back as the click is held until the click has passed that tap.
#[test]
fn a_click_tracks_send_age_keeps_the_held_click_until_it_has_passed_each_tap() {
    struct Latent {
        inner: Box<dyn Plugin>,
        latency: usize,
    }
    impl Plugin for Latent {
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
    let (delay, insert, align) = (300usize, 40usize, 50usize);
    let mut s = Session::default();
    s.edit.click = true;
    let bus = s.add_bus("Into the click", ChannelFormat::Mono);
    let click = s.add_track(TrackKind::Aux, ChannelFormat::Mono, Some("Click"));
    let t = s.track_mut(click).unwrap();
    t.comments = crate::CLICK_TRACK_COMMENT.into();
    t.mixer.input = Route::Bus(bus);
    t.mixer.inserts[0] = Some(soundcraft_model::Insert::new("gain"));
    let mut pre = soundcraft_model::SendSlot::new(Route::None);
    pre.pre_fader = true;
    t.mixer.sends[0] = Some(pre);
    let busses = HashMap::from([(bus, BusBuf { fmt: ChannelFormat::Mono, buf: vec![vec![0.0; 16]], age: SignalAge::Known(500) })]);
    let live = |click, block| LiveInput {
        input: &[],
        midi: &[],
        ports: None,
        midi_lost: 0,
        monitor_only: false,
        recording: false,
        click,
        click_delay: delay,
        armed_input: ArmedInput::Clips,
        block,
    };
    let mut strip = Strip::new();
    strip.buf = vec![vec![0.0; 16]];
    strip.scratch = vec![0.0; 16];
    let mut inner = soundcraft_dsp::create("gain").unwrap();
    inner.prepare(48_000.0, 16, 1);
    strip.plugins = vec![Some(PluginSlot::test_instance("gain".into(), 1, Box::new(Latent { inner, latency: insert })))];
    // The Click track's alignment with the slowest aux return, as the last block set it.
    strip.align.set(align, 1);
    let mut ages = |click, block, pos| {
        process_strip(&s, s.track(click_id(&s)).unwrap(), &mut strip, &busses, &live(click, block), Block { pos, frames: 16, any_solo: false });
        (strip.send_pre_age, strip.send_post_age)
    };
    let (off, on) = (crate::click::Click::Off, crate::click::Click::Metronome);
    let bus_only = SignalAge::Known(500 + insert as u64);
    assert_eq!(ages(off, 1, 0), (bus_only, bus_only), "no click yet: the bus's age");
    assert_eq!(ages(on, 2, 16), (SignalAge::Mixed, SignalAge::Mixed), "the click with the bus held back longer");
    // The click goes off: the line plays out what it holds for `delay` frames, the insert holds
    // it `insert` frames more, and the alignment after the pre-fader tap `align` more.
    let mut block = 3;
    let mut since = 0;
    while since < delay + insert + align + 32 {
        let want_pre = if since < delay + insert { SignalAge::Mixed } else { bus_only };
        let want_post = if since < delay + insert + align { SignalAge::Mixed } else { bus_only };
        assert_eq!(ages(off, block, 32 + since as i64), (want_pre, want_post), "{since} frames after the click went off");
        block += 1;
        since += 16;
    }
}

fn click_id(s: &Session) -> soundcraft_model::TrackId {
    s.tracks.iter().find(|t| crate::is_click_track(t)).map(|t| t.id).unwrap()
}
