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
            yin(frame, sr, 50.0, 1600.0, 0.15).map(|f| (69.0 + 12.0 * (f / 440.0).log2()).round().clamp(0.0, 127.0) as u8)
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
