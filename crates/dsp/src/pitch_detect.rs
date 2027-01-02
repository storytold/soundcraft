//! Monophonic pitch tracking (YIN, de Cheveigné & Kawahara 2002) and note segmentation, for
//! audio-to-MIDI conversion.

/// A detected note: start and end in samples, MIDI pitch, and a velocity estimate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DetectedNote {
    pub start: usize,
    pub end: usize,
    pub pitch: u8,
    pub velocity: u8,
}

/// Refine a nearly sinusoidal frame at the cutoff, where rounding a short
/// period by a fraction of a sample is enough to switch voicing. First
/// differences remove DC and obey a[n-1] + a[n+1] = 2 cos(omega) a[n].
fn sinusoidal_frequency(frame: &[f32], sample_rate: f32, lag: f32) -> Option<f64> {
    // Roughly a quarter-period stride keeps the phase estimate well conditioned.
    let stride = (lag * 0.25).round().max(1.0) as usize;
    let [j, k, l] = [stride, stride * 2, stride * 3];
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for block in frame.windows(l + 1) {
        let (Some(a), Some(b), Some(c), Some(d)) = (block.first(), block.get(j), block.get(k), block.get(l)) else { continue };
        let x = f64::from(*c) - f64::from(*b);
        let y = (f64::from(*b) - f64::from(*a)) + (f64::from(*d) - f64::from(*c));
        xx += x * x;
        xy += x * y;
        yy += y * y;
    }
    let cosine = 0.5 * xy / xx;
    // Reject the single-tone model when the frame is harmonic-rich or noisy.
    if !(-1.0..=1.0).contains(&cosine) || yy - xy * xy / xx > xx * 1e-6 {
        return None;
    }
    Some(cosine.acos() * f64::from(sample_rate) / (std::f64::consts::TAU * stride as f64))
}

fn phase_in_band(hz: f64, min_hz: f32, max_hz: f32) -> Option<f32> {
    const NUMERICAL_HZ: f64 = 0.001;
    (max_hz >= min_hz && hz >= f64::from(min_hz) - NUMERICAL_HZ && hz <= f64::from(max_hz) + NUMERICAL_HZ).then(|| (hz as f32).clamp(min_hz, max_hz))
}

/// The final searched lag is not necessarily the actual minimum. Use the
/// next measured difference only for interpolation, never as a new candidate.
fn refine_final_lag(frame: &[f32], tau: usize, sr: f32, min_hz: f32, max_hz: f32) -> Option<f32> {
    if let Some(hz) = sinusoidal_frequency(frame, sr, tau as f32) {
        let phase_lag = f64::from(sr) / hz;
        // The range's final integer lag is floored, not rounded.
        if (tau as f64 - 0.5..tau as f64 + 1.0).contains(&phase_lag) {
            return phase_in_band(hz, min_hz, max_hz);
        }
    }

    let count = frame.len() - tau - 1;
    let difference = |lag| frame.iter().zip(frame.iter().skip(lag)).take(count).map(|(&a, &b)| (f64::from(a) - f64::from(b)).powi(2)).sum::<f64>();
    let [a, b, c] = [difference(tau - 1), difference(tau), difference(tau + 1)];
    let curvature = a - 2.0 * b + c;
    let shift = if b <= (a + c) * 1e-10 {
        // An almost exact repetition (also for non-sinusoidal input) is
        // stronger evidence than asymmetric neighboring differences.
        0.0
    } else if curvature > 0.0 {
        0.5 * (a - c) / curvature
    } else {
        return None;
    };
    if !(-1.0..1.0).contains(&shift) {
        return None;
    }
    let hz = f64::from(sr) / (tau as f64 + shift);
    (f64::from(min_hz)..=f64::from(max_hz)).contains(&hz).then_some(hz as f32)
}

/// Fundamental frequency of one frame, or None when unvoiced. `threshold` ≈ 0.1–0.2.
pub fn yin(frame: &[f32], sample_rate: f32, min_hz: f32, max_hz: f32, threshold: f32) -> Option<f32> {
    if !(sample_rate.is_finite() && sample_rate > 0.0) || frame.len() < 64 {
        return None;
    }
    let max_tau = ((sample_rate / min_hz.max(20.0)) as usize).min(frame.len() / 2);
    let min_lag = sample_rate / max_hz.max(20.0);
    let min_tau = (min_lag as usize).max(2);
    if max_tau < min_tau {
        return None;
    }
    let w = frame.len() - max_tau;
    let mut d = vec![0.0f32; max_tau + 1];
    for (tau, dv) in d.iter_mut().enumerate().skip(1) {
        let mut sum = 0.0f32;
        for j in 0..w {
            let (Some(a), Some(b)) = (frame.get(j), frame.get(j + tau)) else { break };
            let diff = a - b;
            sum += diff * diff;
        }
        *dv = sum;
    }
    // Cumulative mean normalised difference.
    let mut cmnd = vec![1.0f32; max_tau + 1];
    let mut running = 0.0f32;
    for tau in 1..=max_tau {
        let v = d.get(tau).copied().unwrap_or(0.0);
        running += v;
        if let Some(c) = cmnd.get_mut(tau) {
            *c = if running > 0.0 { v * tau as f32 / running } else { 1.0 };
        }
    }
    let mut tau = min_tau;
    while tau <= max_tau {
        let c = cmnd.get(tau).copied().unwrap_or(1.0);
        if c < threshold {
            // Walk to the local minimum.
            while tau < max_tau && cmnd.get(tau + 1).copied().unwrap_or(1.0) < cmnd.get(tau).copied().unwrap_or(1.0) {
                tau += 1;
            }
            if tau == max_tau {
                return refine_final_lag(frame, tau, sample_rate, min_hz, max_hz);
            }
            // CMND selects the period, but its varying denominator biases the
            // interpolated lag toward shorter periods. Near the upper frequency
            // limit use the raw differences to refine the same measured minimum.
            let near_ceiling = (tau as f32 - min_lag).abs() <= 1.0;
            let interpolation = if near_ceiling { &d } else { &cmnd };
            // Parabolic interpolation needs a measured neighbor on each side.
            let neighbors = interpolation.get(tau - 1..=tau + 1);
            let shift = if let Some([a, b, c]) = neighbors {
                let denom = a - 2.0 * b + c;
                if denom.abs() > 1e-9 { 0.5 * (a - c) / denom } else { 0.0 }
            } else {
                0.0
            };
            let t = tau as f32 + shift.clamp(-1.0, 1.0);
            let frequency = sample_rate / t;
            // Near the ceiling use phase if the signal is nearly sinusoidal.
            let short_period = frequency > max_hz;
            if near_ceiling
                && ((t - min_lag).abs() <= 0.01 || short_period)
                && let Some(hz) = sinusoidal_frequency(frame, sample_rate, min_lag)
            {
                let phase_lag = f64::from(sample_rate) / hz;
                let agrees_with_parabola = (phase_lag - f64::from(t)).abs() <= 0.02;
                // The selected whole-sample lag is a fallback cross-check,
                // not permission to use a later (octave-aliased) period.
                let agrees_with_sample = short_period && (phase_lag - tau as f64).abs() <= 0.5;
                if agrees_with_parabola || agrees_with_sample {
                    return phase_in_band(hz, min_hz, max_hz);
                }
            }
            if (min_hz..=max_hz).contains(&frequency) {
                return Some(frequency);
            }
            // Allow a thousandth of a sample for residual interpolation error
            // at the ceiling, but never restart at a later (octave-aliased) lag.
            const LAG_TOLERANCE: f32 = 0.001;
            return (near_ceiling && neighbors.is_some() && max_hz >= min_hz && max_hz >= 20.0 && frequency > max_hz && t + LAG_TOLERANCE >= min_lag)
                .then_some(max_hz);
        }
        tau += 1;
    }
    None
}

/// The lowest and highest pitch the tuner hears, in Hz: below a five-string bass's low B, above a guitar's highest fret.
const LOWEST: f32 = 27.0;
const HIGHEST: f32 = 1_500.0;

/// Samples [`note_pitch`] needs at `rate`: three of the longest period.
pub fn note_window(rate: u32) -> usize {
    (3.0 * rate as f32 / LOWEST).ceil() as usize
}

/// The pitch in Hz of the one note in `samples`, or None when it is too quiet to be played or no clear note.
pub fn note_pitch(samples: &[f32], rate: u32) -> Option<f64> {
    if samples.is_empty() || samples.iter().any(|x| !x.is_finite()) {
        return None;
    }
    // The work grows with the square of the rate, and 44.1 kHz is precise enough.
    let group = (rate as usize + 24_000) / 48_000;
    let group = group.max(1);
    let mean = samples.iter().sum::<f32>() / samples.len() as f32;
    let x: Vec<f32> = samples.chunks_exact(group).map(|c| c.iter().sum::<f32>() / group as f32 - mean).collect();
    let rms = (x.iter().map(|x| x * x).sum::<f32>() / x.len().max(1) as f32).sqrt();
    if rms < 0.001 {
        return None;
    }
    yin(&x, rate as f32 / group as f32, LOWEST, HIGHEST, 0.15).map(f64::from)
}

/// The note nearest `hz` as a MIDI number, and how far above it `hz` is in cents (-50 to 50), with A4 at `a4` Hz.
pub fn nearest_note(hz: f64, a4: f64) -> (i32, f64) {
    let note = 69.0 + 12.0 * (hz / a4).log2();
    let nearest = note.round();
    (nearest as i32, (note - nearest) * 100.0)
}

/// Check for a weak fundamental beneath a strong low-order harmonic.
fn upper_register_fundamental(frame: &[f32], sr: f32, hz: f32) -> f32 {
    // Above the old 1600 Hz ceiling, YIN can accept a strong harmonic before finding
    // the fundamental. Leave estimates in the old range unchanged.
    if hz <= 1600.0 {
        return hz;
    }
    let n = frame.len() as f32;
    let mean = frame.iter().sum::<f32>() / n;
    let energy = frame.iter().map(|&sample| (sample - mean).powi(2)).sum::<f32>();
    let ac_rms = (energy / n).sqrt();

    let amplitude_at = |frequency: f32| {
        let (mut re, mut im) = (0.0, 0.0);
        for (i, &sample) in frame.iter().enumerate() {
            let phase = std::f32::consts::TAU * i as f32;
            let window = 0.5 - 0.5 * (phase / (n - 1.0)).cos();
            let (s, c) = (phase * (frequency / sr)).sin_cos();
            re += window * (sample - mean) * c;
            im += window * (sample - mean) * s;
        }
        // Hann coherent gain is 1/2: the single-sided amplitude is ~4 |X| / n.
        4.0 * re.hypot(im) / n
    };

    // Test a bounded set of low-order harmonics. A mere period multiple is not
    // enough: there must be a measurable spectral component at the lower frequency.
    // Start low so a measurable middle harmonic cannot hide the fundamental.
    for harmonic in [5.0, 4.0, 3.0, 2.0] {
        let center = hz / harmonic;
        let center_amplitude = amplitude_at(center);
        // A dominant second harmonic can hide a fundamental 26 dB below it.
        // Keep the more conservative gate for longer-period alternatives.
        let minimum_amplitude = if harmonic == 2.0 { 0.06 } else { 0.1 } * ac_rms;
        let candidate = if center_amplitude > minimum_amplitude {
            Some(center)
        } else if harmonic == 2.0 && center_amplitude > 0.5 * minimum_amplitude {
            // At high pitches, the short YIN lag can bias the half-frequency
            // probe. Check only its immediate neighbors, at half a DFT bin.
            let half_bin = 0.5 * sr / n;
            [center - half_bin, center + half_bin].into_iter().find(|&candidate| amplitude_at(candidate) > minimum_amplitude)
        } else {
            None
        };
        if let Some(candidate) = candidate {
            // Refine at the longer period: a small lag error at the harmonic
            // can move the divided estimate into the neighboring MIDI note.
            return yin(frame, sr, candidate * 0.9, candidate * 1.1, 0.15).unwrap_or(candidate);
        }
    }
    hz
}

/// Convert mono audio to notes: frames of `hop` samples, pitch per frame, then runs of the same
/// semitone at least `min_frames` long become notes.
pub fn audio_to_notes(audio: &[f32], sample_rate: f32) -> Vec<DetectedNote> {
    let sr = if sample_rate.is_finite() && sample_rate > 0.0 { sample_rate } else { 48_000.0 };
    let win = ((sr * 0.046) as usize).clamp(256, 8192);
    let hop = win / 4;
    let min_frames = 3;
    let mut frames: Vec<(usize, Option<u8>, f32)> = Vec::new();
    let mut pos = 0usize;
    while pos + win <= audio.len() && frames.len() < 2_000_000 {
        if frames.len().is_multiple_of(64) && !crate::follow::at(pos, audio.len()) {
            return Vec::new();
        }
        let Some(frame) = audio.get(pos..pos + win) else { break };
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / win as f32).sqrt();
        let pitch = if rms > 0.01 {
            // The lower limit sits half a semitone below G1 (49.0 Hz), so that note is kept while
            // a tone a semitone further down still gives no note.
            yin(frame, sr, 47.6, (sr * 0.45).min(5000.0), 0.15)
                .map(|hz| upper_register_fundamental(frame, sr, hz))
                .map(|f| (69.0 + 12.0 * (f / 440.0).log2()).round().clamp(0.0, 127.0) as u8)
        } else {
            None
        };
        frames.push((pos, pitch, rms));
        pos += hop;
    }
    let mut notes = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        let Some((start, Some(p), _)) = frames.get(i).copied() else {
            i += 1;
            continue;
        };
        let mut j = i;
        let mut peak = 0.0f32;
        while let Some((_, Some(q), rms)) = frames.get(j).copied() {
            if q != p {
                break;
            }
            peak = peak.max(rms);
            j += 1;
        }
        if j - i >= min_frames {
            let end = frames.get(j).map_or(audio.len(), |f| f.0);
            let velocity = (40.0 + 87.0 * (peak / 0.5).min(1.0)) as u8;
            notes.push(DetectedNote { start, end, pitch: p, velocity: velocity.clamp(1, 127) });
        }
        i = j.max(i + 1);
    }
    notes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(f: f32, secs: f32, sr: f32) -> Vec<f32> {
        (0..(secs * sr) as usize).map(|i| (i as f32 * f * std::f32::consts::TAU / sr).sin() * 0.5).collect()
    }

    #[test]
    fn biased_second_harmonic_estimate_still_recovers_a_weak_high_note() {
        let sr = 48_000.0;
        for (gain, expected) in [(0.02, 98), (0.0, 110)] {
            let samples: Vec<_> = (0..4800)
                .map(|i| {
                    let phase = std::f32::consts::TAU * i as f32 * 2349.318 / sr;
                    gain * phase.sin() + 0.4 * (2.0 * phase).sin()
                })
                .collect();
            let pitches: Vec<_> = audio_to_notes(&samples, sr).iter().map(|note| note.pitch).collect();
            assert_eq!(pitches, [expected], "fundamental gain {gain}");
        }
    }

    #[test]
    fn weak_fundamental_survives_dominant_second_harmonic() {
        for sr in [44_100.0, 48_000.0] {
            for (fundamental_gain, expected) in [(0.02, 81), (0.0, 93)] {
                let samples: Vec<_> = (0..(0.4 * sr) as usize)
                    .map(|i| {
                        let phase = std::f32::consts::TAU * i as f32 * 880.0 / sr;
                        fundamental_gain * phase.sin() + 0.4 * (2.0 * phase).sin()
                    })
                    .collect();
                let pitches: Vec<_> = audio_to_notes(&samples, sr).iter().map(|note| note.pitch).collect();
                assert_eq!(pitches, [expected], "sample rate {sr}, fundamental gain {fundamental_gain}");
            }
        }
    }

    #[test]
    fn yin_finds_a440() {
        let t = tone(440.0, 0.1, 48_000.0);
        let f = yin(&t[..2048], 48_000.0, 50.0, 1600.0, 0.15).unwrap();
        assert!((f - 440.0).abs() < 2.0, "{f}");
    }

    #[test]
    fn yin_recognizes_a_sine_at_the_last_lag() {
        let frame = tone(1_000.0, 64.0 / 8_000.0, 8_000.0);
        for max_hz in [1_010.0, 2_000.0] {
            let pitch = yin(&frame, 8_000.0, 1_000.0, max_hz, 0.15);
            assert!(pitch.is_some_and(|hz| (hz - 1_000.0).abs() < 1.0), "max_hz={max_hz}, pitch={pitch:?}");
        }
    }

    #[test]
    fn yin_keeps_tones_just_inside_the_upper_bound() {
        for sr in [44_100.0, 48_000.0] {
            for max_hz in [1_600.0, 5_000.0] {
                let win = (sr * 0.046) as usize;
                // Synthesized sines at the cutoff and just inside it stay voiced.
                for frequency in [max_hz - 0.1, max_hz] {
                    let audio = tone(frequency, 0.06, sr);
                    for offset in [0, 19] {
                        let pitch = yin(&audio[offset..offset + win], sr, 50.0, max_hz, 0.15);
                        assert!(pitch.is_some_and(|hz| hz <= max_hz && hz > max_hz * 0.999), "{sr} Hz, {frequency} Hz: {pitch:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn final_lag_does_not_make_an_out_of_band_tone_into_the_lowest_note() {
        let sr = 8_000.0;
        for (freq, voiced) in [(49.0, false), (49.99, false), (50.0, true), (50.01, true)] {
            let samples: Vec<_> = (0..1600).map(|i| (0.5 * (i as f64 * freq * std::f64::consts::TAU / f64::from(sr)).sin()) as f32).collect();
            for frame in samples.windows(368).step_by(92) {
                assert_eq!(yin(frame, sr, 50.0, 1600.0, 0.15).is_some(), voiced, "{freq} Hz");
            }
        }
        // Audio as MIDI keeps every tone that rounds to G1 and writes nothing for F#1.
        for (freq, voiced) in [(46.25, false), (49.0, true), (49.99, true), (50.0, true), (50.01, true)] {
            let samples: Vec<_> = (0..1600).map(|i| (0.5 * (i as f64 * freq * std::f64::consts::TAU / f64::from(sr)).sin()) as f32).collect();
            let notes = audio_to_notes(&samples, sr);
            assert_eq!(notes.len(), usize::from(voiced), "{freq} Hz: {notes:?}");
            if let Some(note) = notes.first() {
                assert_eq!(note.pitch, 31);
            }
        }
        let harmonic_tone = |freq: f64| {
            (0..368)
                .map(|i| {
                    let phase = i as f64 * freq * std::f64::consts::TAU / f64::from(sr);
                    (0.5 * phase.sin() + 0.12 * (2.0 * phase).sin()) as f32
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(yin(&harmonic_tone(49.0), sr, 50.0, 1600.0, 0.15), None);
        assert!(yin(&harmonic_tone(50.0), sr, 50.0, 1600.0, 0.15).is_some());
        assert_eq!(yin(&tone(950.0, 64.0 / sr, sr), sr, 1000.0, 2000.0, 0.15), None);
        assert!(yin(&tone(1000.0, 64.0 / sr, sr), sr, 1000.0, 2000.0, 0.15).is_some());
    }

    #[test]
    fn final_lag_can_be_the_floor_of_an_in_band_fractional_period() {
        let sr = 44_100.0;
        for (frequency, voiced) in [(989.99, false), (990.5, true), (991.01, false)] {
            let samples: Vec<_> = (0..2140).map(|i| (0.5 * (i as f64 * frequency * std::f64::consts::TAU / f64::from(sr)).sin()) as f32).collect();
            for offset in [0, 19, 92] {
                let result = yin(&samples[offset..offset + 2048], sr, 990.0, 991.0, 0.15);
                assert_eq!(result.is_some(), voiced, "{frequency} Hz at {offset}: {result:?}");
                if let Some(hz) = result {
                    assert!((f64::from(hz) - frequency).abs() < 0.002);
                }
            }
        }
    }

    #[test]
    fn phase_refinement_rescues_an_in_range_tone_when_lag_interpolation_overshoots() {
        for (sr, win, low, high, cases) in [
            (8_000.0, 368, 50.0, 1500.0, [(1500.0, true), (1500.01, false), (1499.99, true), (1501.0, false)]),
            (44_100.0, 2048, 1000.0, 1001.0, [(1000.0, true), (1001.01, false), (1001.0, true), (999.99, false)]),
        ] {
            for (frequency, voiced) in cases {
                let samples: Vec<_> =
                    (0..win + 92).map(|i| (0.5 * (i as f64 * frequency * std::f64::consts::TAU / f64::from(sr)).sin()) as f32).collect();
                for offset in [0, 19, 92] {
                    let result = yin(&samples[offset..offset + win], sr, low, high, 0.15);
                    if voiced {
                        assert!(
                            result.is_some_and(|hz| (low..=high).contains(&hz) && (f64::from(hz) - frequency).abs() < 0.002),
                            "{sr} Hz, {frequency} Hz at {offset}: {result:?}"
                        );
                    } else {
                        assert_eq!(result, None, "{sr} Hz, {frequency} Hz at {offset}");
                    }
                }
            }
        }
    }

    #[test]
    fn phase_refinement_respects_both_edges_of_a_narrow_band() {
        let sr = 8_000.0;
        let (min_hz, max_hz) = (1000.0, 1001.0);
        for (frequency, voiced) in [(999.99, false), (1000.0, true), (1001.01, false)] {
            let audio: Vec<_> = (0..127).map(|i| (0.5 * (i as f64 * frequency * std::f64::consts::TAU / f64::from(sr)).sin()) as f32).collect();
            for (offset, frame) in audio.windows(64).enumerate() {
                let result = yin(frame, sr, min_hz, max_hz, 0.15);
                if voiced {
                    assert!(result.is_some_and(|hz| (min_hz..=max_hz).contains(&hz)), "{frequency} Hz at {offset}: {result:?}");
                } else {
                    assert_eq!(result, None, "{frequency} Hz at {offset}");
                }
            }
        }
    }

    #[test]
    fn low_sample_rate_ceiling_stays_voiced_in_every_frame() {
        let sr = 8_000.0;
        let cap = 1_600.0;
        let win = (sr * 0.046) as usize;
        // Use f64 phase in the synthetic input so 0.01 Hz is not generator quantization.
        for (frequency, voiced) in [(1599.5, true), (1600.0, true), (1600.01, false), (1640.0, false)] {
            let samples: Vec<_> = (0..1600).map(|i| (0.5 * (i as f64 * frequency * std::f64::consts::TAU / f64::from(sr)).sin()) as f32).collect();
            for offset in (0..=samples.len() - win).step_by(win / 4) {
                let estimate = yin(&samples[offset..offset + win], sr, 50.0, cap, 0.15);
                if voiced {
                    assert!(estimate.is_some_and(|hz| hz <= cap && hz >= 1599.4), "frequency {frequency}, offset {offset}: {estimate:?}");
                } else {
                    assert_eq!(estimate, None, "frequency {frequency}, offset {offset}");
                }
            }
        }
    }

    #[test]
    fn yin_rejects_a_refined_pitch_outside_the_upper_bound() {
        for sr in [44_100.0, 48_000.0] {
            let win = (sr * 0.046) as usize;
            // A true too-short period must not be rounded into the range.
            for (max_hz, frequency) in [(1_600.0, 1_640.0), (5_000.0, 5_040.0)] {
                let audio = tone(frequency, 0.06, sr);
                assert_eq!(yin(&audio[..win], sr, 50.0, max_hz, 0.15), None, "{sr} Hz, cap {max_hz} Hz");
            }
        }
    }

    fn impulse_train(period: usize) -> Vec<f32> {
        let mut frame = vec![0.0; 64];
        for sample in frame.iter_mut().step_by(period) {
            *sample = 1.0;
        }
        frame
    }

    #[test]
    fn yin_detects_impulse_train_in_wide_range() {
        let frame = impulse_train(8);
        let f = yin(&frame, 8_000.0, 1_000.0, 2_000.0, 0.15).unwrap();
        assert!((f - 1_000.0).abs() < 3.0, "{f}");
    }

    #[test]
    fn yin_detects_impulse_train_in_narrow_range() {
        let frame = impulse_train(8);
        let f = yin(&frame, 8_000.0, 880.0, 1_100.0, 0.15).unwrap();
        assert!((f - 1_000.0).abs() < 3.0, "{f}");
    }

    #[test]
    fn yin_impulse_train_respects_frequency_range() {
        let frame = impulse_train(5);
        assert_eq!(yin(&frame, 8_000.0, 800.0, 1_500.0, 0.15), None);
    }

    #[test]
    fn melody_to_notes() {
        let sr = 48_000.0;
        let mut a = tone(261.63, 0.4, sr);
        a.extend(vec![0.0; 4800]);
        a.extend(tone(392.0, 0.4, sr));
        let n = audio_to_notes(&a, sr);
        let pitches: Vec<u8> = n.iter().map(|x| x.pitch).collect();
        assert_eq!(pitches, vec![60, 67], "{n:?}");
    }

    #[test]
    fn the_lowest_and_highest_notes_in_range_are_still_notes() {
        for sr in [44_100.0, 48_000.0, 96_000.0] {
            for (frequency, pitch) in [(48.9994, 31), (1661.22, 92)] {
                let notes = audio_to_notes(&tone(frequency, 0.6, sr), sr);
                let pitches: Vec<u8> = notes.iter().map(|n| n.pitch).collect();
                assert_eq!(pitches, vec![pitch], "{sr} Hz, {frequency} Hz: {notes:?}");
            }
        }
    }

    #[test]
    fn high_piano_tones_are_not_octave_down() {
        for sr in [44_100.0, 48_000.0] {
            for (f, p) in [(1046.5, 84), (2093.0, 96), (4186.01, 108)] {
                let n = audio_to_notes(&tone(f, 0.4, sr), sr);
                let pitches: Vec<u8> = n.iter().map(|x| x.pitch).collect();
                assert_eq!(pitches, vec![p], "{sr} Hz, {f} Hz: {n:?}");
            }
        }
    }

    #[test]
    fn high_passed_noise_is_unvoiced_at_common_sample_rates() {
        for sr in [44_100.0, 48_000.0] {
            let mut rng = 0xD1B5_4A32_u32;
            let mut previous = 0.0;
            // Synthetic hiss: first-difference deterministic white noise to emphasize treble.
            let noise: Vec<_> = (0..(0.4 * sr) as usize)
                .map(|_| {
                    rng ^= rng << 13;
                    rng ^= rng >> 17;
                    rng ^= rng << 5;
                    let white = (rng >> 8) as f32 / (1_u32 << 23) as f32 - 1.0;
                    let high_passed = (white - previous) * 0.25;
                    previous = white;
                    high_passed
                })
                .collect();
            let notes = audio_to_notes(&noise, sr);
            assert!(notes.is_empty(), "{sr} Hz: {notes:?}");
        }
    }

    #[test]
    fn strong_second_harmonic_is_not_octave_up() {
        for sr in [44_100.0, 48_000.0] {
            let harmonic_tone = |f: f32, ratio: f32| -> Vec<f32> {
                (0..(0.4 * sr) as usize)
                    .map(|i| {
                        let phase = i as f32 * f * std::f32::consts::TAU / sr;
                        (phase.sin() + ratio * (2.0 * phase).sin()) * 0.5 / (1.0 + ratio)
                    })
                    .collect()
            };
            // The 1760 Hz case is a pure, unaccompanied tone: it must stay up.
            for (f, ratio, p) in [(880.0, 4.0, 81), (1000.0, 5.0, 83), (1760.0, 0.0, 93)] {
                let n = audio_to_notes(&harmonic_tone(f, ratio), sr);
                let pitches: Vec<u8> = n.iter().map(|x| x.pitch).collect();
                assert_eq!(pitches, vec![p], "{sr} Hz, {f} Hz x{ratio}: {n:?}");
            }
        }
    }

    #[test]
    fn strong_higher_harmonics_preserve_the_fundamental_note() {
        for sr in [44_100.0, 48_000.0] {
            // Synthesized monophonic tones with a weak fundamental and a dominant harmonic.
            for (fundamental, harmonic, second_amplitude, pitch) in [(1200.0, 3.0, 0.0, 86), (1000.0, 4.0, 0.1, 83), (800.0, 5.0, 0.0, 79)] {
                let audio: Vec<_> = (0..(0.4 * sr) as usize)
                    .map(|i| {
                        let phase = i as f32 * fundamental * std::f32::consts::TAU / sr;
                        0.1 * phase.sin() + second_amplitude * (2.0 * phase).sin() + 0.4 * (harmonic * phase).sin()
                    })
                    .collect();
                let notes = audio_to_notes(&audio, sr);
                assert_eq!(notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), [pitch], "{sr} Hz, {fundamental} Hz x{harmonic}: {notes:?}");
            }
        }
    }

    #[test]
    fn a_dc_offset_or_absent_fundamental_is_not_evidence_for_a_lower_note() {
        let sr = 48_000.0;
        for (cycles, dc, a, b, c, pitch) in [(7.0, 0.5, 0.04, 0.0, 0.0, 51), (41.0, 0.0, 0.0, 0.3, 0.3, 81), (83.0, 0.0, 0.0, 0.3, 0.3, 93)] {
            let freq = cycles * sr / 2208.0;
            let signal: Vec<_> = (0..19200)
                .map(|i| {
                    let phase = std::f32::consts::TAU * freq * i as f32 / sr;
                    dc + a * phase.sin() + b * (2.0 * phase).sin() + c * (3.0 * phase).sin()
                })
                .collect();
            let pitches: Vec<_> = audio_to_notes(&signal, sr).into_iter().map(|n| n.pitch).collect();
            assert_eq!(pitches, vec![pitch]);
        }
    }

    #[test]
    fn silence_and_garbage() {
        assert!(audio_to_notes(&vec![0.0; 48_000], 48_000.0).is_empty());
        assert!(audio_to_notes(&[], f32::NAN).is_empty());
        assert!(yin(&[0.0; 10], 48_000.0, 50.0, 1600.0, 0.15).is_none());
    }

    #[test]
    fn huge_finite_rate_is_unvoiced() {
        // #241: the shortest lag saturates to usize::MAX; that is "no pitch", not an overflow.
        assert!(yin(&[0.0; 64], 1.0e30, 50.0, 1600.0, 0.15).is_none());
        assert!(yin(&[0.5; 8192], f32::MAX, 50.0, 1600.0, 0.15).is_none());
    }

    #[test]
    fn audio_to_notes_survives_huge_finite_rate() {
        assert!(audio_to_notes(&[0.5; 8192], 1.0e30).is_empty());
    }

    /// A string's overtones, the second stronger than the first as a guitar's low strings often have it, with hiss.
    fn string(hz: f64, rate: u32) -> Vec<f32> {
        let mut noise = 1u64;
        (0..note_window(rate))
            .map(|i| {
                let t = i as f64 / f64::from(rate);
                noise = noise.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                let hiss = ((noise >> 40) as f64 / 16_777_216.0 - 0.5) * 0.004;
                let tone: f64 = (1..)
                    .zip([0.5, 0.8, 0.4, 0.2, 0.1])
                    .map(|(k, level)| level * (std::f64::consts::TAU * hz * f64::from(k) * t + f64::from(k)).sin())
                    .sum();
                (tone * 0.2 * (-2.0 * t).exp() + hiss) as f32
            })
            .collect()
    }

    #[test]
    fn the_tuner_hears_every_string_within_a_cent() {
        for rate in [44_100, 48_000, 96_000] {
            // A five-string bass's low B to a guitar's highest E, a little out of tune.
            for note in (23..=88).step_by(5) {
                for cents in [-37.0, 4.0] {
                    let hz = 440.0 * 2f64.powf((f64::from(note) - 69.0 + cents / 100.0) / 12.0);
                    let heard = note_pitch(&string(hz, rate), rate).unwrap_or_else(|| panic!("{hz} Hz at {rate} not heard"));
                    let (n, c) = nearest_note(heard, 440.0);
                    assert!(n == note && (c - cents).abs() < 1.0, "{hz:.2} Hz at {rate}: heard {heard:.2}, note {n} {c:+.2} cents");
                }
            }
        }
    }

    #[test]
    fn the_tuner_hears_no_note_in_silence_noise_or_broken_input() {
        let n = note_window(48_000);
        for flat in [0.0, 0.7, f32::NAN] {
            assert_eq!(note_pitch(&vec![flat; n], 48_000), None, "{flat}");
        }
        assert_eq!(note_pitch(&[], 48_000), None);
        assert_eq!(note_pitch(&string(110.0, 48_000), 0), None);
        let mut state = 1u64;
        let noise: Vec<f32> = (0..n)
            .map(|_| {
                state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
                (state >> 40) as f32 / 16_777_216.0 - 0.5
            })
            .collect();
        assert_eq!(note_pitch(&noise, 48_000), None);
        let quiet: Vec<f32> = string(110.0, 48_000).iter().map(|x| x * 0.001).collect();
        assert_eq!(note_pitch(&quiet, 48_000), None);
    }

    #[test]
    fn the_nearest_note_follows_the_reference() {
        assert_eq!(nearest_note(440.0, 440.0), (69, 0.0));
        let (note, cents) = nearest_note(440.0, 442.0);
        assert!(note == 69 && (cents + 7.85).abs() < 0.01, "{cents}");
        assert_eq!(nearest_note(82.41, 440.0).0, 40);
    }
}
