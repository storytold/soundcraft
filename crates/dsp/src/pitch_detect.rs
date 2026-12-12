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

/// Fundamental frequency of one frame, or None when unvoiced. `threshold` ≈ 0.1–0.2.
pub fn yin(frame: &[f32], sample_rate: f32, min_hz: f32, max_hz: f32, threshold: f32) -> Option<f32> {
    if !(sample_rate.is_finite() && sample_rate > 0.0) || frame.len() < 64 {
        return None;
    }
    let max_tau = ((sample_rate / min_hz.max(20.0)) as usize).min(frame.len() / 2);
    let min_tau = ((sample_rate / max_hz.max(min_hz + 1.0)) as usize).max(2);
    if max_tau <= min_tau.saturating_add(2) {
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
    while tau < max_tau {
        let c = cmnd.get(tau).copied().unwrap_or(1.0);
        if c < threshold {
            // Walk to the local minimum.
            while tau + 1 < max_tau && cmnd.get(tau + 1).copied().unwrap_or(1.0) < cmnd.get(tau).copied().unwrap_or(1.0) {
                tau += 1;
            }
            // Parabolic interpolation.
            let (a, b, c) =
                (cmnd.get(tau - 1).copied().unwrap_or(1.0), cmnd.get(tau).copied().unwrap_or(1.0), cmnd.get(tau + 1).copied().unwrap_or(1.0));
            let denom = a - 2.0 * b + c;
            let shift = if denom.abs() > 1e-9 { 0.5 * (a - c) / denom } else { 0.0 };
            let t = tau as f32 + shift.clamp(-1.0, 1.0);
            return (t > 0.0).then_some(sample_rate / t);
        }
        tau += 1;
    }
    None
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
        let Some(frame) = audio.get(pos..pos + win) else { break };
        let rms = (frame.iter().map(|x| x * x).sum::<f32>() / win as f32).sqrt();
        let pitch = if rms > 0.01 {
            yin(frame, sr, 50.0, (sr * 0.45).min(5000.0), 0.15)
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
}
