//! The small waveform on each line of the Workspace window's list (see [`super::reader`]).

use super::overview::Peaks;
use super::reader::{FromFile, Stamp};
use std::path::Path;
use std::sync::Arc;

/// Peaks of a small waveform.
const SPOTS: usize = 128;
/// Frames read at each spot of a long file. A longer file is not read whole: its small waveform
/// shows how loud it is at [`SPOTS`] places.
const AT_SPOT: u64 = 2048;
/// The longest file, in frames, that is read whole though it doesn't say its length.
const ENOUGH: u64 = 48_000 * 60 * 10;

/// The lowest and highest level in each part of a file, from -127 to 127.
#[derive(Debug, Clone, Default)]
pub(super) struct Thumb {
    stamp: Option<Stamp>,
    pub peaks: Arc<[(i8, i8)]>,
}

impl FromFile for Thumb {
    const THREAD: &'static str = "workspace-thumbs";

    fn read(path: &Path, stamp: Option<Stamp>, wanted: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        // A file that can't be read has no waveform, also when it makes the decoder panic: its line
        // says why it can't be read. One kept online isn't downloaded for it.
        let peaks = if super::is_audio(path) && !stamp.is_some_and(|s| s.online) {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(path, wanted))).ok().and_then(Result::ok).unwrap_or_default()
        } else {
            Vec::new()
        };
        Thumb { stamp, peaks: peaks.into() }
    }

    fn stamp(&self) -> Option<Stamp> {
        self.stamp
    }
}

fn read(path: &Path, wanted: impl Fn() -> bool + Send + Sync + 'static) -> Result<Vec<(i8, i8)>, String> {
    let wanted = Arc::new(wanted);
    let asked = Arc::clone(&wanted);
    let mut dec = super::decoder(path, super::WHOLE, move || asked())?;
    let total = dec.length_known().then(|| dec.info().frames);
    let small = |level: f32| (level.clamp(-1.0, 1.0) * 127.0) as i8;
    let mut out = Vec::with_capacity(SPOTS);
    if let Some(total) = total.filter(|n| *n > SPOTS as u64 * AT_SPOT) {
        for i in 0..SPOTS as u64 {
            if !wanted() {
                return Err("not wanted any more".into());
            }
            dec.seek(total / SPOTS as u64 * i).map_err(|e| e.to_string())?;
            let (mut lo, mut hi, mut left) = (0.0f32, 0.0f32, AT_SPOT as usize);
            while left > 0 {
                let Some(block) = dec.next_block().map_err(|e| e.to_string())? else { break };
                let n = block.channels.iter().map(Vec::len).max().unwrap_or(0);
                for x in block.channels.iter().flat_map(|c| c.iter().take(left)).filter(|x| x.is_finite()) {
                    (lo, hi) = (lo.min(*x), hi.max(*x));
                }
                left = left.saturating_sub(n.max(1));
            }
            out.push((small(lo), small(hi)));
        }
        return Ok(out);
    }
    let mut peaks = Peaks::new(total, dec.info().sample_rate);
    while let Some(block) = dec.next_block().map_err(|e| e.to_string())? {
        peaks.push(&block.channels);
        if !wanted() || peaks.frames > ENOUGH {
            return Err("too long, or not wanted any more".into());
        }
    }
    peaks.finish();
    let part = |i: usize| i as f64 / SPOTS as f64;
    out.extend((0..SPOTS).map(|i| peaks.between(part(i), part(i + 1)).map_or((0, 0), |(lo, hi)| (small(lo), small(hi)))));
    Ok(out)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A short file is read whole, a long one in places: both show the loud half where it is.
    #[test]
    fn a_small_waveform_shows_which_part_of_a_file_is_loud() {
        let dir = tempfile::tempdir().unwrap();
        for seconds in [1, 60] {
            let n = 8_000 * seconds;
            let audio: Vec<f32> = (0..n).map(|i| if i >= n / 2 { 0.5 } else { 0.0 }).collect();
            let buffer = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.0; n], audio] };
            let path = dir.path().join(format!("{seconds}.wav"));
            std::fs::write(&path, craft_audio::encode(&buffer, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
            let peaks = Thumb::read(&path, None, || true).peaks;
            assert_eq!(peaks.len(), SPOTS);
            assert!(peaks[..SPOTS / 2 - 1].iter().all(|(_, hi)| *hi == 0), "{seconds}");
            assert!(peaks[SPOTS / 2 + 1..].iter().all(|(_, hi)| *hi > 50), "{seconds}");
            assert!(Thumb::read(&path, None, || false).peaks.is_empty(), "a folder that was left is not read on");
            let away = super::super::reader::Stamp { size: 1, time: None, online: true };
            assert!(Thumb::read(&path, Some(away), || true).peaks.is_empty(), "a file kept online is not downloaded");
        }
        std::fs::write(dir.path().join("bad.wav"), "RIFF").unwrap();
        assert!(Thumb::read(&dir.path().join("bad.wav"), None, || true).peaks.is_empty());
    }
}
