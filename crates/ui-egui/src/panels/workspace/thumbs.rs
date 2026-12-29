//! The small waveform on each line of the Workspace window's list (see [`super::reader`]).

use super::overview::Peaks;
use super::reader::{FromFile, Stamp};
use std::path::Path;
use std::sync::Arc;

/// Peaks of a small waveform.
const SPOTS: usize = 128;
/// The longest file, in frames, that is read whole when it says its length, at the lowest rate:
/// two minutes at 48 kHz. At a higher rate it is two minutes of it ([`whole_frames`]). A door or a
/// footstep in a file that long shows. The small waveform of a longer one shows how loud it is at
/// [`SPOTS`] places.
const WHOLE_FRAMES: u64 = 48_000 * 60 * 2;
/// The fewest frames looked at in each of those places.
const AT_SPOT: u64 = 2048;
/// The most frames, at the lowest rate, that are decoded of a file that doesn't say its length:
/// ten minutes at 48 kHz. At a higher rate it is ten minutes of it ([`enough_frames`]). A file that
/// goes on shows its first part, over the whole line.
const ENOUGH: u64 = 48_000 * 60 * 10;

/// The longest file, in frames, that is read whole when it says its length: two minutes, and never
/// fewer frames than [`WHOLE_FRAMES`].
fn whole_frames(sample_rate: u32) -> u64 {
    WHOLE_FRAMES.max(u64::from(sample_rate) * 60 * 2)
}

/// The most frames decoded of a file that doesn't say its length: ten minutes, and never fewer
/// frames than [`ENOUGH`].
fn enough_frames(sample_rate: u32) -> u64 {
    ENOUGH.max(u64::from(sample_rate) * 60 * 10)
}

/// The lowest and highest level in each part of a file, from -127 to 127.
#[derive(Debug, Clone, Default, PartialEq)]
pub(super) struct Thumb {
    stamp: Option<Stamp>,
    /// It couldn't be read, which may pass.
    failed: bool,
    pub peaks: Arc<[(i8, i8)]>,
}

impl FromFile for Thumb {
    const THREAD: &'static str = "workspace-thumbs";

    fn read(path: &Path, stamp: Option<Stamp>, wanted: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        // A file that can't be read has no waveform, also when it makes the decoder panic: its line
        // says why it can't be read. One kept online isn't downloaded for it.
        // (one outside an agent's folders is left alone when the agent chose the folder)
        let may_read = soundcraft_engine::file_access::check_read(path).is_ok();
        if !super::is_audio(path) || stamp.is_some_and(|s| s.online) || !may_read {
            return Thumb { stamp, ..Thumb::default() };
        }
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| read(path, wanted))) {
            Ok(Ok(peaks)) => Thumb { stamp, failed: false, peaks: peaks.into() },
            // Found to be kept online only when it was to be opened: it has gone since `stamp` was taken.
            Ok(Err(e)) if super::left_online(&e) => Thumb { stamp: stamp.map(|s| Stamp { online: true, ..s }), ..Thumb::default() },
            Ok(Err(e)) => Thumb { stamp, failed: !super::sound_file(&e), ..Thumb::default() },
            Err(_) => Thumb { stamp, failed: true, ..Thumb::default() },
        }
    }

    fn stamp(&self) -> Option<Stamp> {
        self.stamp
    }

    fn failed(&self) -> bool {
        self.failed
    }
}

fn read(path: &Path, wanted: impl Fn() -> bool + Send + Sync + 'static) -> Result<Vec<(i8, i8)>, String> {
    let wanted = Arc::new(wanted);
    let asked = Arc::clone(&wanted);
    let mut dec = super::decoder(path, super::WHOLE, false, move || asked())?;
    let total = dec.length_known().then(|| dec.info().frames);
    let small = |level: f32| (level.clamp(-1.0, 1.0) * 127.0) as i8;
    let rate = dec.info().sample_rate;
    let mut out = Vec::with_capacity(SPOTS);
    if let Some(total) = total.filter(|n| *n > whole_frames(rate)) {
        for i in 0..SPOTS as u64 {
            if !wanted() {
                return Ok(Vec::new());
            }
            dec.seek(total / SPOTS as u64 * i).map_err(|e| e.to_string())?;
            let (mut lo, mut hi, mut left) = (0.0f32, 0.0f32, AT_SPOT as usize);
            while left > 0 {
                let Some(block) = dec.next_block().map_err(|e| e.to_string())? else { break };
                let n = block.channels.iter().map(Vec::len).max().unwrap_or(0);
                // (all of a block that is longer: it is read already)
                for x in block.channels.iter().flatten().filter(|x| x.is_finite()) {
                    (lo, hi) = (lo.min(*x), hi.max(*x));
                }
                left = left.saturating_sub(n.max(1));
            }
            out.push((small(lo), small(hi)));
        }
        return Ok(out);
    }
    whole(|| dec.next_block().map(|b| b.map(|b| b.channels)).map_err(|e| e.to_string()), total, rate, &*wanted)
}

/// The small waveform of a file read block by block from `next`. One that doesn't say its length
/// (`total`) and goes on past [`enough_frames`] shows its first part, spread over the whole line:
/// that is what was decoded, and it is more than a line that stays empty.
fn whole(
    mut next: impl FnMut() -> Result<Option<Vec<Vec<f32>>>, String>,
    total: Option<u64>,
    rate: u32,
    wanted: &dyn Fn() -> bool,
) -> Result<Vec<(i8, i8)>, String> {
    let small = |level: f32| (level.clamp(-1.0, 1.0) * 127.0) as i8;
    let mut peaks = Peaks::new(total, rate);
    let enough = enough_frames(rate);
    let mut to_the_end = true;
    while let Some(block) = next()? {
        peaks.push(&block);
        if !wanted() {
            return Ok(Vec::new());
        }
        if peaks.frames > enough {
            to_the_end = false;
            break;
        }
    }
    if to_the_end {
        peaks.finish();
    }
    let part = |i: usize| i as f64 / SPOTS as f64;
    Ok((0..SPOTS).map(|i| peaks.between(part(i), part(i + 1)).map_or((0, 0), |(lo, hi)| (small(lo), small(hi)))).collect())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A short file is read whole, a long one in places: both show the loud half where it is.
    #[test]
    fn a_small_waveform_shows_which_part_of_a_file_is_loud() {
        let dir = tempfile::tempdir().unwrap();
        for seconds in [1, 800] {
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
        let bad = Thumb::read(&dir.path().join("bad.wav"), None, || true);
        assert!(bad.peaks.is_empty() && bad.failed(), "it is read again later");
    }

    /// An MP3 without a Xing frame doesn't say how long it is: what is decoded of it shows.
    #[test]
    fn a_long_file_that_does_not_say_its_length_shows_its_first_part() {
        const BLOCK: usize = 1 << 16;
        let rate = 8_000;
        let (loud_from, mut given) = (enough_frames(rate) as usize * 2 / 3, 0usize);
        let blocks = |given: &mut usize| {
            let level = if *given >= loud_from { 0.5 } else { 0.0 };
            *given += BLOCK;
            Ok(Some(vec![vec![level; BLOCK]]))
        };
        let peaks = whole(|| blocks(&mut given), None, rate, &|| true).unwrap();
        assert_eq!(peaks.len(), SPOTS);
        assert!(given as u64 <= enough_frames(rate) + BLOCK as u64, "it stops once there is enough: {given}");
        assert!(peaks[..SPOTS / 2].iter().all(|(_, hi)| *hi == 0), "the quiet part is quiet");
        assert!(peaks[SPOTS - 8..].iter().all(|(_, hi)| *hi > 50), "the loud part is loud");
        let mut again = 0;
        assert!(whole(|| blocks(&mut again), None, rate, &|| false).unwrap().is_empty(), "a folder that was left is not read on");
        // (a file that ends is read to its end)
        let mut left = 3;
        let short = whole(
            || {
                left -= 1;
                Ok((left > 0).then(|| vec![vec![0.5; 8_000]]))
            },
            None,
            rate,
            &|| true,
        )
        .unwrap();
        assert!(short.iter().all(|(_, hi)| *hi > 50), "{short:?}");
    }

    /// Hits of a tenth of a second, as in a recording of footsteps or doors.
    #[test]
    fn a_hit_in_a_file_shows_in_its_small_waveform() {
        let dir = tempfile::tempdir().unwrap();
        let mut missed = Vec::new();
        // (rate, seconds): the last is under two minutes, but has more frames than two minutes at 48 kHz.
        for (rate, seconds) in [(48_000, 5), (48_000, 10), (48_000, 30), (48_000, 60), (96_000, 90)] {
            let (n, hit) = (rate * seconds, rate / 10);
            // Ten files, each with one hit at another place.
            for k in 0..10 {
                let at = n / 10 * k + n / 17;
                let audio: Vec<f32> = (0..n).map(|i| if (at..at + hit).contains(&i) { 0.9 } else { 0.0 }).collect();
                let buffer = craft_audio::AudioBuffer { sample_rate: rate as u32, channels: vec![audio] };
                let path = dir.path().join(format!("{rate}-{seconds}-{k}.wav"));
                std::fs::write(&path, craft_audio::encode(&buffer, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap())
                    .unwrap();
                if Thumb::read(&path, None, || true).peaks.iter().all(|(_, hi)| *hi == 0) {
                    missed.push((rate, seconds));
                }
            }
        }
        let count = |r: usize, s: usize| missed.iter().filter(|m| **m == (r, s)).count();
        assert!(
            missed.is_empty(),
            "flat lines of ten files each: 5 s {}, 10 s {}, 30 s {}, 60 s {}, 90 s at 96 kHz {}",
            count(48_000, 5),
            count(48_000, 10),
            count(48_000, 30),
            count(48_000, 60),
            count(96_000, 90)
        );
        assert_eq!((whole_frames(96_000), whole_frames(8_000)), (96_000 * 120, WHOLE_FRAMES));
        assert_eq!((enough_frames(384_000), enough_frames(8_000)), (384_000 * 600, ENOUGH));
    }
}
