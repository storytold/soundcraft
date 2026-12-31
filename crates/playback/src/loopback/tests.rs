use super::*;
use std::collections::VecDeque;

fn endpoint(rate: u32, period: usize, channel: usize) -> Endpoint {
    Endpoint {
        system: "Synthetic".into(),
        id: format!("test-device-{channel}"),
        rate,
        channels: 2,
        channel,
        opened: None,
        running: Some(period as u32),
        period,
    }
}

fn pair(rate: u32, period: usize) -> Route {
    Route { input: endpoint(rate, period, 1), output: endpoint(rate, period, 2) }
}

fn start(route: Route) -> Trial {
    Trial::begin(route, Arc::default(), Arc::default(), Instant::now()).unwrap()
}

/// The two callbacks only. No device or file, no transport and no recorded take.
fn cable(rate: u32, period: usize, delay: usize, gain: f32, echo: bool) -> Trial {
    let trial = start(pair(rate, period));
    drive_cable(&trial, delay, gain, echo, |at, input| trial.input.receive(at, period, input, false));
    trial
}

fn drive_cable(trial: &Trial, delay: usize, gain: f32, echo: bool, mut receive: impl FnMut(Instant, &[f32])) {
    let Endpoint { rate, period, .. } = trial.run.route.input;
    let buffers = || {
        let input = trial.input.action.lock().unwrap();
        let rx = &input.as_ref().unwrap().1;
        (rx.samples.as_ptr(), rx.samples.capacity(), rx.times.as_ptr(), rx.times.capacity())
    };
    let before = buffers();
    let mut line = VecDeque::from(vec![0.0; delay]);
    let mut second = VecDeque::from(vec![0.0; 31]);
    let mut input = vec![0.0; period * 2];
    let mut output = vec![0.0; period * 2];
    let mut events = 0;
    let mut total = 0;
    for block in 0..(rate as usize * 2).div_ceil(period) {
        let at = trial.run.start + Duration::from_secs_f64((block * period) as f64 / f64::from(rate));
        output.fill(0.0);
        trial.output.send(at, period, 2, &mut output, || true);
        for (x, y) in output.as_chunks::<2>().0.iter().zip(input.as_chunks_mut::<2>().0) {
            assert_eq!(x[0], 0.0, "the unselected speaker stays silent");
            assert!(x[1].abs() <= 0.03125);
            events += usize::from(x[1] != 0.0);
            line.push_back(gain * x[1]);
            let dry = line.pop_front().unwrap();
            second.push_back(dry);
            let other = second.pop_front().unwrap();
            y[0] = dry + if echo { other } else { 0.0 };
            y[1] = 1.0; // deliberately loud, never selected
        }
        receive(at, &input);
        total += period;
        if trial.run.status.load(Acquire) != ACTIVE {
            break;
        }
    }
    assert_eq!(buffers(), before, "the input callbacks must not grow the buffers");
    let frames_per_pulse = if rate > 96_000 { 508 } else { 254 };
    assert_eq!(events, COUNT * frames_per_pulse);
    assert_eq!(total, (rate as usize * 2).next_multiple_of(period));
    assert_eq!(trial.run.status.load(Acquire), COMPLETE);
}

#[test]
fn a_packed_return_keeps_its_delay_across_input_chunks() {
    let trial = start(pair(48_000, 64));
    let mut receive = crate::record::packed_test_input(trial.input.clone());
    let mut packed = [cpal::I24::new(0).unwrap(); 128];
    drive_cable(&trial, 79, -0.5, false, |at, input| {
        for (sample, &x) in packed.iter_mut().zip(input) {
            *sample = cpal::I24::new((x * 8_388_608.0).min(8_388_607.0) as i32).unwrap();
        }
        receive(at, &packed);
    });
    let profile = result(&trial).unwrap();
    assert_eq!(profile.readings, [79; COUNT]);
    assert!(profile.inverted);
}

fn result(trial: &Trial) -> Reading {
    let rx = trial.input.remove(&trial.run).unwrap();
    let tx = trial.output.remove(&trial.run).unwrap();
    measure::analyze(trial.run.route.clone(), rx, tx)
}

#[test]
fn generated_returns_measure_the_round_trip_across_callback_boundaries() {
    for rate in [44100, 48000] {
        for (period, delay, gain) in [(64, 79, 0.4), (512, 1127, -0.9)] {
            let t = cable(rate, period, delay, gain, false);
            let report = result(&t).unwrap();
            assert_eq!(report.route, pair(rate, period));
            assert_eq!(report.samples, delay as u32);
            assert_eq!(report.readings, [delay as u32; COUNT]);
            assert_eq!(report.spread, 0);
            assert_eq!(report.inverted, gain < 0.0);
            assert!(report.correlation > 0.999);
        }
    }
}

// Pass the actual callback pulses through a windowed sinc. The filter is centred on
// the requested fraction of a sample, without adding its own whole-sample delay.
fn filtered_return(rate: u32, cutoff: f64, fraction: f64, gain: f32) -> Profile {
    let t = cable(rate, 64, 900, gain, false);
    let mut rx = t.input.remove(&t.run).unwrap();
    let tx = t.output.remove(&t.run).unwrap();
    let band = 2.0 * cutoff / f64::from(rate);
    let taps: Vec<_> = (-96..=96)
        .map(|n| {
            let x = std::f64::consts::PI * (f64::from(n) - fraction);
            let sinc = if x == 0.0 { band } else { (band * x).sin() / x };
            sinc * (0.5 + 0.5 * (x / 98.0).cos())
        })
        .collect();
    let dry = rx.samples.clone();
    rx.samples.fill(0.0);
    for (i, &sample) in dry.iter().enumerate().filter(|(_, x)| **x != 0.0) {
        for (out, &tap) in rx.samples[i - 96..].iter_mut().zip(&taps) {
            *out += (f64::from(sample) * tap) as f32;
        }
    }
    let report = measure::analyze(t.run.route.clone(), rx, tx).unwrap_or_else(|e| panic!("{rate} Hz at {fraction} samples: {e}"));
    assert_eq!(report.inverted, gain < 0.0);
    assert!(report.correlation > 0.70, "{report:?}");
    report
}

#[test]
fn a_clean_half_sample_return_keeps_a_clear_match() {
    let report = filtered_return(48000, 24000.0, 0.5, 0.5);
    assert!(report.readings.iter().all(|n| (900..=901).contains(n)));
}

#[test]
fn a_band_limited_cable_preserves_the_delay_at_high_rates() {
    assert_eq!(filtered_return(192000, 20000.0, 0.25, 0.5).readings, [900; COUNT]);
    assert_eq!(filtered_return(96000, 20000.0, 0.75, -0.5).readings, [901; COUNT]);
}

#[test]
fn a_faint_second_return_is_reported_without_comparing_levels() {
    for (db, refused) in [(-34.0, true), (-40.0, false)] {
        let t = cable(48000, 128, 900, 0.5, false);
        let mut rx = t.input.remove(&t.run).unwrap();
        let tx = t.output.remove(&t.run).unwrap();
        let dry = rx.samples.clone();
        let gain = 10.0_f32.powf(db / 20.0);
        for (out, sample) in rx.samples.iter_mut().skip(300).zip(dry) {
            *out += gain * sample;
        }
        let result = measure::analyze(t.run.route.clone(), rx, tx);
        if refused {
            assert!(result.unwrap_err().contains("A second return"));
        } else {
            assert_eq!(result.unwrap().readings, [900; COUNT]);
        }
    }
}

#[test]
fn a_late_peak_cannot_look_like_the_last_allowed_sample() {
    let limit = 192000 * measure::MAX_RETURN_MS / 1000;
    assert_eq!(result(&cable(192000, 512, limit, 0.5, false)).unwrap().readings, [limit as u32; COUNT]);
    assert!(result(&cable(192000, 512, limit + 1, 0.5, false)).is_err());
}

#[test]
fn a_full_buffer_each_way_fits_even_at_the_largest_period() {
    for rate in [44_100, 48_000] {
        let delay = 2 * 8192;
        let t = cable(rate, 8192, delay, 0.5, false);
        let profile = result(&t).unwrap();
        assert_eq!(profile.readings, [delay as u32; COUNT]);
        assert_eq!(profile.samples, delay as u32);
    }
}

#[test]
fn a_second_path_beyond_a_quarter_second_is_still_ambiguous() {
    let t = cable(48_000, 64, 79, 0.5, false);
    let mut rx = t.input.remove(&t.run).unwrap();
    let tx = t.output.remove(&t.run).unwrap();
    let dry = rx.samples.clone();
    for (out, sample) in rx.samples.iter_mut().skip(13_000).zip(dry) {
        *out += sample;
    }
    assert!(measure::analyze(t.run.route.clone(), rx, tx).unwrap_err().contains("A second return"));
}

#[test]
fn late_returns_beyond_the_search_window_do_not_give_a_shorter_reading() {
    let t = cable(48_000, 512, 20_000, 0.5, false);
    assert!(result(&t).is_err());
}

#[test]
fn no_return_two_equal_paths_and_unstable_timing_cannot_produce_a_profile() {
    assert!(result(&cable(48000, 64, 123, 0.0, false)).unwrap_err().contains("No clear"));
    assert!(result(&cable(48000, 512, 900, 0.5, true)).unwrap_err().contains("A second return"));
    let t = cable(48000, 512, 900, 0.5, false);
    let rx = t.input.remove(&t.run).unwrap();
    let mut tx = t.output.remove(&t.run).unwrap();
    tx.times[1] = tx.times[1].map(|at| at + Duration::from_millis(3));
    assert!(measure::analyze(t.run.route.clone(), rx, tx).unwrap_err().contains("differ"));
}

#[test]
fn neighbouring_returns_cannot_hide_a_competing_peak_further_back() {
    let t = cable(48000, 64, 79, 0.5, false);
    let mut rx = t.input.remove(&t.run).unwrap();
    let tx = t.output.remove(&t.run).unwrap();
    let dry = rx.samples.clone();
    rx.samples.fill(0.0);
    // Each successive peak is close to the last, but the second peak is four
    // samples from the winner. It still counts as a separate return.
    for (tap, gain) in [0.25, 0.8, 0.91, 1.0].into_iter().enumerate() {
        for (out, sample) in rx.samples.iter_mut().skip(2 * tap).zip(&dry) {
            *out += gain * sample;
        }
    }
    assert!(measure::analyze(t.run.route.clone(), rx, tx).unwrap_err().contains("A second return"));
}

#[test]
fn no_output_without_input_and_timeout_does_not_leave_a_live_probe() {
    let mut t = start(pair(48000, 64));
    let mut out = [0.0; 128];
    t.output.send(t.run.start, 64, 2, &mut out, || true);
    assert_eq!(out, [0.0; 128]);
    let late = t.run.start + LIMIT;
    assert!(t.poll_at(late).unwrap().unwrap_err().contains("timed out"));
    t.input.receive(late, 64, &out, false);
    t.output.send(late, 64, 2, &mut out, || true);
    assert_eq!(out, [0.0; 128]);
    let output = t.output.clone();
    drop(t);
    assert!(!output.active.load(Acquire));
}

#[test]
fn aborts_on_clipping_disconnection_arming_and_period_changes() {
    for (error, expected) in [(0, CLIPPED), (1, CHANGED), (2, BUSY), (3, CHANGED), (4, BUSY)] {
        let mut t = start(pair(48000, 64));
        let at = t.run.start;
        let mut out = [0.0; 128];
        t.input.receive(at, 64, &out, false);
        match error {
            0 => t.input.receive(at, 64, &[1.0; 128], false),
            1 => t.input.interrupt(true),
            2 => t.input.receive(at, 64, &out, true),
            3 => t.output.send(at, 128, 2, &mut out, || true),
            _ => t.output.send(at, 64, 2, &mut out, || false),
        }
        assert_eq!(t.run.state(), expected);
        assert!(t.poll().unwrap().is_err());
        t.output.send(at, 64, 2, &mut out, || true);
        assert_eq!(out, [0.0; 128]);
    }
}

#[test]
fn a_stream_error_during_the_opposite_callback_stops_the_next_pulse() {
    for changed in [false, true] {
        let mut t = start(pair(48000, 64));
        let at = t.run.start;
        let mut out = [0.0; 128];
        t.input.receive(at, 64, &out, false);
        assert!(t.input.check_arm().is_err());
        // Hold the input callback's slot. The error path must not wait for it.
        let guard = t.input.action.lock().unwrap();
        t.input.interrupt(changed);
        t.output.send(at, 64, 2, &mut out, || true);
        drop(guard);
        assert_eq!(out, [0.0; 128]);
        assert!(t.poll().unwrap().is_err());
        let (input, output) = (t.input.clone(), t.output.clone());
        drop(t);
        assert!(input.check_arm().is_ok());
        // A transient xrun permits a fresh measurement. A new device needs reopening.
        assert_eq!(Trial::begin(pair(48000, 64), input, output, at).is_err(), changed);
    }
}

#[test]
fn rejecting_a_substitute_output_also_releases_the_input_for_recording() {
    let input = Arc::<Port<Captured>>::default();
    let output = Arc::<Port<Emitted>>::default();
    output.interrupt(true);
    let at = Instant::now();
    assert!(Trial::begin(pair(48000, 64), input.clone(), output.clone(), at).is_err());
    assert!(input.check_arm().is_ok());
    let mut out = [0.0; 128];
    input.receive(at, 64, &out, false);
    output.send(at, 64, 2, &mut out, || true);
    assert_eq!(out, [0.0; 128]);
    let t = Trial::begin(pair(48000, 64), input, Arc::default(), at).unwrap();
    t.input.receive(at, 64, &out, false);
    t.output.send(at, 64, 2, &mut out, || true);
    assert!(out.iter().any(|&x| x != 0.0));
}

#[test]
fn an_output_error_invalidates_the_captured_reading_before_analysis() {
    let mut t = cable(48000, 64, 79, 0.4, false);
    let guard = t.output.action.lock().unwrap();
    t.output.interrupt(false);
    drop(guard);
    assert!(t.poll().unwrap().is_err());
    assert!(t.worker.is_none());
}

/// Exercise the mix callback, including the wider output buffer used by extra devices.
/// Play can arrive halfway through a probe, before the next window poll.
#[test]
fn a_probe_only_reaches_its_line_and_play_immediately_restores_the_ordinary_mix() {
    use crate::{Cmd, tests::spike_session};

    let (shared, mut audio, tx, _) = spike_session(0);
    let (_, mut control, normal, _) = spike_session(0);
    let start = Instant::now();
    let trial = Trial::begin(pair(48000, 64), Arc::default(), shared.probe.clone(), start).unwrap();
    trial.input.receive(start, 64, &[0.0; 128], false);
    for (state, commands) in [(&mut audio, &tx), (&mut control, &normal)] {
        state.set_outputs(4, 2);
        state.callback_at = Some(start);
        commands.send(Cmd::Stop).unwrap();
    }
    let mut actual = [0.0; 256];
    let mut expected = [0.0; 256];
    audio.fill(&mut actual, 4);
    control.fill(&mut expected, 4);
    assert_eq!(expected, [0.0; 256]);
    for frame in actual.as_chunks::<4>().0 {
        assert_eq!([frame[0], frame[1].abs(), frame[2], frame[3]], [0.0, 0.03125, 0.0, 0.0]);
    }

    let next = start + Duration::from_secs_f64(64.0 / 48000.0);
    trial.input.receive(next, 64, &[0.0; 128], false);
    for (state, commands) in [(&mut audio, &tx), (&mut control, &normal)] {
        state.callback_at = Some(next);
        commands.send(Cmd::Play { id: 1, from: 0, end: None, looped: None }).unwrap();
    }
    audio.fill(&mut actual, 4);
    control.fill(&mut expected, 4);
    assert!(expected.iter().any(|&sample| sample != 0.0));
    assert_eq!(actual, expected);
    assert_eq!(trial.run.state(), BUSY);
}

#[test]
fn active_audio_is_never_replaced_and_cancelling_releases_both_streams() {
    let t = start(pair(44100, 64));
    let at = t.run.start;
    let mut out = [0.125; 128];
    t.input.receive(at, 64, &[0.0; 128], false);
    t.output.send(at, 64, 2, &mut out, || true);
    assert_eq!(t.run.status.load(Acquire), BUSY);
    assert_eq!(out, [0.125; 128]);
    let (input, output) = (t.input.clone(), t.output.clone());
    drop(t);
    let retry = Trial::begin(pair(44100, 64), input.clone(), output.clone(), at).unwrap();
    assert!(Trial::begin(pair(44100, 64), input.clone(), output.clone(), at).is_err());
    assert!(input.active.load(Acquire) && output.active.load(Acquire));
    drop(retry);
    assert!(!input.active.load(Acquire) && !output.active.load(Acquire));
}

#[test]
fn refuses_missing_ids_wrong_channels_unknown_periods_and_mismatched_rates() {
    let pair = pair(48000, 64);
    let mut other = pair.clone();
    other.input.id.clear();
    assert!(other.check().is_err());
    other = pair.clone();
    other.output.channel = 3;
    assert!(other.check().is_err());
    other = pair.clone();
    other.input.period = 0;
    assert!(other.check().is_err());
    other = pair;
    other.output.rate = 44100;
    assert!(other.check().is_err());
}
