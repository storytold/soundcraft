//! A streamed take's waveform overview, saved in a peak file ([`craft_audio::peak_file`]) so the
//! next open doesn't read the whole take again to build it. Where the file lives, and whether it
//! may be written, is the caller's business ([`OverviewStore`]).

use crate::OVERVIEW_FRAMES;
use craft_audio::peak_file::{PeakBucket, PeakBuilder, PeakFile, PeakFileError, PeakLevels, PeakOptions, SourceIdentity};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::SystemTime;

/// Buckets of every channel read from a peak file at once: well under the most one read returns,
/// for as many channels as a take can stream.
const READ_BUCKETS: u64 = 1 << 16;

/// Per channel, the (min, max) and the mean square of each run of [`OVERVIEW_FRAMES`] frames.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Overview {
    pub peaks: Vec<Vec<(f32, f32)>>,
    pub power: Vec<Vec<f32>>,
}

impl Overview {
    fn new(channels: usize) -> Overview {
        Overview { peaks: vec![Vec::new(); channels], power: vec![Vec::new(); channels] }
    }

    /// The overview in the finest level of `levels`.
    pub fn of(levels: &PeakLevels) -> Overview {
        let mut out = Overview::new(usize::from(levels.channels()));
        out.push(levels.level(0).unwrap_or_default());
        out
    }

    /// Adds the next runs, channels interleaved.
    fn push(&mut self, runs: &[PeakBucket]) {
        let channels = self.peaks.len();
        for (ch, (peaks, power)) in self.peaks.iter_mut().zip(&mut self.power).enumerate() {
            let of_channel = || runs.iter().skip(ch).step_by(channels);
            peaks.extend(of_channel().map(|b| (b.min, b.max)));
            power.extend(of_channel().map(|b| b.mean_square));
        }
    }
}

/// Where one take's overview is saved.
pub trait OverviewStore {
    /// The peak file saved for the take, opened to read, if there is one.
    fn open(&self) -> Option<File>;
    /// Takes an overview that was just built, to save it for the next open.
    fn save(&self, built: BuiltOverview);
}

/// A take whose overview is loaded from `store` when it was built from `audio` as it is now, and
/// handed to it when it had to be built.
#[derive(Clone, Copy)]
pub struct Keep<'a> {
    /// The file the take is read from. Its position moves.
    pub audio: &'a File,
    pub store: &'a dyn OverviewStore,
}

/// An overview built from a take, ready to be written as its peak file.
#[derive(Debug)]
pub struct BuiltOverview {
    source: SourceIdentity,
    levels: PeakLevels,
}

impl BuiltOverview {
    /// The memory it takes, about.
    pub fn size(&self) -> usize {
        let buckets: usize = (0..).map_while(|i| self.levels.level(i)).map(<[PeakBucket]>::len).sum();
        buckets.saturating_mul(size_of::<PeakBucket>())
    }

    pub fn write_to(&self, w: impl Write) -> std::io::Result<()> {
        self.levels.write_to(&self.source, w).map_err(std::io::Error::other)
    }
}

/// Frames a [`RecordedOverview`] sums up at a time: whole runs of [`OVERVIEW_FRAMES`].
const RECORDED_FRAMES: usize = OVERVIEW_FRAMES << 8;

/// The overview of a take file, summed up while the file is written, so placing the take doesn't
/// read all of it again. It takes no more memory than the overview of the placed take does.
pub struct RecordedOverview {
    channels: usize,
    /// The runs that are done.
    done: Overview,
    /// The frames after them.
    part: PeakBuilder,
    frames: u64,
}

struct Recorded {
    path: PathBuf,
    source: SourceIdentity,
    overview: Overview,
}

/// Those of the take files that are written and not placed yet.
static RECORDED: Mutex<Vec<Recorded>> = Mutex::new(Vec::new());

impl RecordedOverview {
    pub fn new(channels: usize) -> Option<RecordedOverview> {
        Some(RecordedOverview { channels, done: Overview::new(channels), part: builder(channels).ok()?, frames: 0 })
    }

    /// Adds the next frames, channels interleaved. `None` when it can't be built any more.
    pub fn push(mut self, mut samples: &[f32]) -> Option<RecordedOverview> {
        while !samples.is_empty() {
            let room = (RECORDED_FRAMES - self.part.frames() as usize) * self.channels;
            let (now, rest) = samples.split_at(room.min(samples.len()));
            self.part.push_interleaved(now).ok()?;
            self.frames += (now.len() / self.channels) as u64;
            if now.len() == room {
                self = self.close()?;
            }
            samples = rest;
        }
        Some(self)
    }

    /// Moves the frames in `part` to the runs that are done.
    fn close(mut self) -> Option<RecordedOverview> {
        let part = std::mem::replace(&mut self.part, builder(self.channels).ok()?);
        self.done.push(part.finish().ok()?.level(0)?);
        Some(self)
    }

    /// Keeps it for placing the file at `path`, which is closed and holds these frames, until
    /// [`forget_recorded`].
    pub fn keep(self, path: &Path, rate: u32) {
        let (channels, frames) = (self.channels, self.frames);
        // Nothing is left over when the frames end with a whole run, as in a take file that is full.
        let done = if self.part.frames() == 0 { Some(self) } else { self.close() };
        let Some(mut overview) = done.map(|o| o.done) else { return };
        // It grew with the take, and the placed take holds it for as long as the session is open.
        overview.peaks.iter_mut().for_each(Vec::shrink_to_fit);
        overview.power.iter_mut().for_each(Vec::shrink_to_fit);
        let Some(source) = File::open(path).ok().and_then(|f| identity(&f, stamp(&f)?.1, rate, channels, frames)) else { return };
        let mut kept = RECORDED.lock().unwrap_or_else(PoisonError::into_inner);
        kept.retain(|r| r.path != path);
        kept.push(Recorded { path: path.to_path_buf(), source, overview });
    }
}

/// Takes the overview kept for the file at `path`, open as `file`, if the file is still as it was
/// written.
pub(crate) fn take_recorded(path: &Path, file: &File, rate: u32, channels: usize, frames: u64) -> Option<Overview> {
    let kept = {
        let mut all = RECORDED.lock().unwrap_or_else(PoisonError::into_inner);
        let at = all.iter().position(|r| r.path == path)?;
        all.swap_remove(at)
    };
    (identity(file, stamp(file)?.1, rate, channels, frames)? == kept.source).then_some(kept.overview)
}

/// Lets go of the overviews still kept for the take files `paths`, once their take is placed: a
/// short file, or one the take left out, has no use for its own.
pub fn forget_recorded(paths: &[PathBuf]) {
    RECORDED.lock().unwrap_or_else(PoisonError::into_inner).retain(|r| !paths.contains(&r.path));
}

/// The size and last change of an open file.
fn stamp(file: &File) -> Option<(u64, SystemTime)> {
    let m = file.metadata().ok()?;
    Some((m.len(), m.modified().ok()?))
}

/// What the open file `audio`, last changed at `modified`, holds. Its position moves.
fn identity(mut audio: &File, modified: SystemTime, rate: u32, channels: usize, frames: u64) -> Option<SourceIdentity> {
    SourceIdentity::of_file(&mut audio, Some(modified), rate, u16::try_from(channels).ok()?, frames).ok()
}

/// One open of a [`Keep`]: which take it is, noted before any of its audio is read.
pub(crate) struct Kept<'a> {
    keep: Keep<'a>,
    stamp: (u64, SystemTime),
    source: SourceIdentity,
}

impl<'a> Kept<'a> {
    /// `None` when the file can't be told apart from a changed one: its overview is then built on
    /// each open.
    pub fn new(keep: Keep<'a>, rate: u32, channels: usize, frames: u64) -> Option<Kept<'a>> {
        let stamp = stamp(keep.audio)?;
        let source = identity(keep.audio, stamp.1, rate, channels, frames)?;
        Some(Kept { keep, stamp, source })
    }

    /// The saved overview, when it is whole and was built from this take, unless the take changed
    /// while it was read.
    pub fn load(&self) -> Option<Overview> {
        let file = self.keep.store.open()?;
        let saved = read(file, &self.source).inspect_err(|why| log::info!("a saved waveform overview is not used: {why}")).ok()?;
        self.unchanged().then_some(saved)
    }

    fn unchanged(&self) -> bool {
        stamp(self.keep.audio) == Some(self.stamp)
    }

    /// Hands the overview just built to the store, unless the file changed while it was read.
    pub fn save(&self, levels: PeakLevels) {
        if levels.frames() == self.source.frames() && self.unchanged() {
            self.keep.store.save(BuiltOverview { source: self.source, levels });
        }
    }
}

/// Sums up the samples of a take of `channels` channels.
pub(crate) fn builder(channels: usize) -> Result<PeakBuilder, PeakFileError> {
    let channels = u16::try_from(channels).map_err(|_| PeakFileError::Invalid("channel count"))?;
    PeakBuilder::new(channels, PeakOptions::default().with_frames_per_bucket(OVERVIEW_FRAMES as u32))
}

/// The finest level of a peak file. The coarser ones (a seventh as much again) are read only for
/// their checksums, so a file damaged anywhere is replaced.
fn read(file: File, source: &SourceIdentity) -> Result<Overview, PeakFileError> {
    let mut file = PeakFile::open(file, source)?;
    let finest = file.levels().first().filter(|l| l.frames_per_bucket == OVERVIEW_FRAMES as u64);
    finest.ok_or(PeakFileError::Invalid("another bucket length"))?;
    let mut out = Overview::new(usize::from(source.channels()));
    let levels: Vec<u64> = file.levels().iter().map(|l| l.buckets).collect();
    for (level, buckets) in levels.into_iter().enumerate() {
        for first in (0..buckets).step_by(READ_BUCKETS as usize) {
            let run = file.read(level, first, READ_BUCKETS.min(buckets - first))?;
            if level == 0 {
                out.push(run.buckets());
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{STREAM_BLOCK, Scan, StreamedAudio, open_streamed, open_streamed_audio, open_streamed_kept, streamed};
    use craft_audio::{AudioBuffer, BitDepth, ByteSource, DecodeOptions, Decoder, EncodeFormat, EncodeOptions};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};

    /// Several blocks and a last run of an odd length.
    const FRAMES: usize = 9 * STREAM_BLOCK + 777;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            let dir = std::env::temp_dir().join(format!("soundcraft-mix-overview-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl OverviewStore for PathBuf {
        fn open(&self) -> Option<File> {
            File::open(self).ok()
        }

        fn save(&self, built: BuiltOverview) {
            let mut bytes = Vec::new();
            built.write_to(&mut bytes).unwrap();
            std::fs::write(self, bytes).unwrap();
        }
    }

    fn write_take(path: &Path, seed: usize, format: EncodeFormat, depth: BitDepth) {
        let wave = |c: usize| (0..FRAMES).map(|i| ((i * (seed + 3) + i / 700 + c * 71) % 2_001) as f32 / 1_100.0 - 0.8).collect();
        let buf = AudioBuffer { sample_rate: 48_000, channels: vec![wave(0), wave(1)] };
        std::fs::write(path, craft_audio::encode(&buf, &EncodeOptions::new(format).with_bit_depth(depth)).unwrap()).unwrap();
    }

    /// What the waveform is drawn from, as bits, so two that differ in anything differ.
    fn drawn(st: &StreamedAudio) -> (u64, Vec<Vec<u32>>) {
        let peaks = st.overview().iter().map(|c| c.iter().flat_map(|p| [p.0.to_bits(), p.1.to_bits()]).collect());
        (st.frames(), peaks.chain(st.power().iter().map(|c| c.iter().map(|m| m.to_bits()).collect())).collect())
    }

    /// [`drawn`] of the take at `path`, worked out from its decoded samples.
    fn summed_up(path: &Path) -> (u64, Vec<Vec<u32>>) {
        let (_, buf) = craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap();
        let runs = |c: &'_ Vec<f32>, f: &dyn Fn(&[f32]) -> Vec<f32>| c.chunks(OVERVIEW_FRAMES).flat_map(f).map(f32::to_bits).collect();
        let peaks = |r: &[f32]| vec![r.iter().copied().fold(f32::INFINITY, f32::min), r.iter().copied().fold(f32::NEG_INFINITY, f32::max)];
        let power = |r: &[f32]| vec![(r.iter().map(|&v| f64::from(v) * f64::from(v)).sum::<f64>() / r.len() as f64) as f32];
        let all = buf.channels.iter().map(|c| runs(c, &peaks)).chain(buf.channels.iter().map(|c| runs(c, &power)));
        (buf.frames() as u64, all.collect())
    }

    fn open(path: &Path, saved: &PathBuf) -> Arc<StreamedAudio> {
        streamed(&open_streamed_kept(path, 48_000, 0, saved).unwrap().unwrap()).unwrap()
    }

    fn built(path: &Path) -> Arc<StreamedAudio> {
        streamed(&open_streamed(path, 48_000, 0).unwrap().unwrap()).unwrap()
    }

    #[test]
    fn a_loaded_overview_is_the_one_a_scan_builds() {
        let dir = Scratch::new("same");
        for (name, format, depth) in [
            ("a.wav", EncodeFormat::Wav, BitDepth::Int24),
            ("b.aif", EncodeFormat::Aiff, BitDepth::Int16),
            ("c.wav", EncodeFormat::Wav, BitDepth::Float32),
        ] {
            let (path, saved) = (dir.0.join(name), dir.0.join(name).with_extension("peaks"));
            write_take(&path, 1, format, depth);
            let fresh = built(&path);
            assert_eq!(drawn(&fresh), summed_up(&path), "{name}: each run's min, max and mean square");
            let first = open(&path, &saved);
            assert!(!first.overview_loaded());
            let second = open(&path, &saved);
            assert!(second.overview_loaded(), "{name}");
            assert_eq!(drawn(&first), drawn(&fresh), "{name}: saving changes nothing");
            assert_eq!(drawn(&second), drawn(&fresh), "{name}");
            assert_eq!(second.decode_whole().unwrap().channels, fresh.decode_whole().unwrap().channels, "{name}: the take plays the same");
        }
    }

    #[test]
    fn a_recorded_overview_takes_no_more_memory_than_a_scanned_one() {
        let dir = Scratch::new("room");
        let path = dir.0.join("take.wav");
        // A minute, mono.
        let samples: Vec<f32> = (0..48_000 * 60).map(|i| (i % 2_001) as f32 / 1_100.0 - 0.8).collect();
        let mut bytes = craft_audio::wav_float_header(48_000, 1, samples.len() as u64).unwrap();
        bytes.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
        std::fs::write(&path, bytes).unwrap();
        let room = |st: &StreamedAudio| (st.overview()[0].len(), st.overview()[0].capacity(), st.power()[0].capacity());
        let scanned = built(&path);
        samples.chunks(4_800).try_fold(RecordedOverview::new(1).unwrap(), |o, s| o.push(s)).unwrap().keep(&path, 48_000);
        let recorded = built(&path);
        assert!(recorded.overview_loaded() && !scanned.overview_loaded());
        assert_eq!(room(&recorded), room(&scanned), "runs, room for their peaks, room for their power");
    }

    /// A take opened with a store that has no overview for it is built and saved, though one
    /// summed up while it was recorded is kept: the next open finds it saved. Opened without a
    /// store, it uses the recorded one.
    #[test]
    fn a_recorded_take_opened_with_a_store_is_saved_to_it() {
        let dir = Scratch::new("recorded-saved");
        let (path, saved) = (dir.0.join("take.wav"), dir.0.join("take.peaks"));
        let samples: Vec<f32> = (0..48_000 * 10).map(|i| (i % 2_001) as f32 / 1_100.0 - 0.8).collect();
        let mut bytes = craft_audio::wav_float_header(48_000, 1, samples.len() as u64).unwrap();
        bytes.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
        std::fs::write(&path, bytes).unwrap();
        samples.chunks(4_800).try_fold(RecordedOverview::new(1).unwrap(), |o, s| o.push(s)).unwrap().keep(&path, 48_000);
        let first = open(&path, &saved);
        assert!(!first.overview_loaded(), "a miss in the store is built");
        assert!(open(&path, &saved).overview_loaded(), "and saved for the next open");
        assert!(built(&path).overview_loaded(), "the recorded overview is still there for an open without a store");
        forget_recorded(&[path]);
    }

    /// The take's bytes as its decoder reads them, counted.
    struct Counted(Arc<File>, Arc<AtomicU64>);

    impl ByteSource for Counted {
        fn len(&self) -> u64 {
            ByteSource::len(&self.0)
        }

        fn read_at(&self, offset: u64, buf: &mut [u8]) -> std::io::Result<()> {
            self.1.fetch_add(buf.len() as u64, Ordering::Relaxed);
            self.0.read_at(offset, buf)
        }
    }

    #[test]
    fn a_second_open_does_not_read_the_audio_again() {
        let dir = Scratch::new("reads");
        let (path, saved) = (dir.0.join("take.wav"), dir.0.join("take.peaks"));
        write_take(&path, 1, EncodeFormat::Wav, BitDepth::Int24);
        let read_by_open = || {
            let (file, count) = (Arc::new(File::open(&path).unwrap()), Arc::new(AtomicU64::new(0)));
            let source: Arc<dyn ByteSource + Send + Sync> = Arc::new(Counted(Arc::clone(&file), Arc::clone(&count)));
            let dec = Decoder::open(Arc::clone(&source), Some("wav"), &DecodeOptions::default()).unwrap();
            let keep = Keep { audio: &file, store: &saved };
            open_streamed_audio(&path, 48_000, 0, source, Some("wav".into()), dec, Scan { stop: &|| false, keep: Some(keep), recorded: None })
                .unwrap()
                .unwrap();
            count.load(Ordering::Relaxed)
        };
        let audio = (FRAMES * 2 * 3) as u64;
        assert!(read_by_open() >= audio, "the first open scans the take");
        let again = read_by_open();
        assert!(again < audio / 10, "{again} bytes read of a take of {audio}");
    }

    #[test]
    fn a_changed_take_is_scanned_again() {
        let dir = Scratch::new("changed");
        let (path, saved) = (dir.0.join("take.wav"), dir.0.join("take.peaks"));
        write_take(&path, 1, EncodeFormat::Wav, BitDepth::Int16);
        open(&path, &saved);
        let old = std::fs::metadata(&path).unwrap().modified().unwrap();
        // The same length, and a second later whatever the file system's clock resolves.
        write_take(&path, 2, EncodeFormat::Wav, BitDepth::Int16);
        std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(old + std::time::Duration::from_secs(1)).unwrap();
        let after = open(&path, &saved);
        assert!(!after.overview_loaded());
        assert_eq!(drawn(&after), drawn(&built(&path)));
        assert!(open(&path, &saved).overview_loaded(), "the overview of the changed take replaced the old one");
    }

    /// A saved overview whose take is written to while it is being read.
    struct Overtaken<'a>(&'a PathBuf, &'a Path);

    impl OverviewStore for Overtaken<'_> {
        fn open(&self) -> Option<File> {
            let take = std::fs::OpenOptions::new().write(true).open(self.1).unwrap();
            take.set_modified(take.metadata().unwrap().modified().unwrap() + std::time::Duration::from_secs(1)).unwrap();
            OverviewStore::open(self.0)
        }

        fn save(&self, _: BuiltOverview) {
            panic!("an overview of a take that changed meanwhile is not saved");
        }
    }

    #[test]
    fn a_take_changed_while_its_overview_loads_is_scanned_again() {
        let dir = Scratch::new("overtaken");
        let (path, saved) = (dir.0.join("take.wav"), dir.0.join("take.peaks"));
        write_take(&path, 1, EncodeFormat::Wav, BitDepth::Int16);
        open(&path, &saved);
        let st = streamed(&open_streamed_kept(&path, 48_000, 0, &Overtaken(&saved, &path)).unwrap().unwrap()).unwrap();
        assert!(!st.overview_loaded());
    }

    #[test]
    fn a_damaged_or_cut_peak_file_is_not_used() {
        let dir = Scratch::new("damaged");
        let (path, saved) = (dir.0.join("take.wav"), dir.0.join("take.peaks"));
        write_take(&path, 1, EncodeFormat::Wav, BitDepth::Int16);
        let want = drawn(&open(&path, &saved));
        let good = std::fs::read(&saved).unwrap();
        let mut bad: Vec<Vec<u8>> = [0, 5, 95, 100, good.len() / 2, good.len() - 1].iter().map(|&n| good[..n].to_vec()).collect();
        bad.push([&good[..], b"more"].concat());
        bad.push(b"not a peak file at all, but longer than its header would be".repeat(4));
        // The last one is in the coarsest level, which nothing is drawn from.
        for at in [0, 9, 20, 50, 61, 75, 90, 100, good.len() / 3, good.len() - 1] {
            let mut flipped = good.clone();
            flipped[at] ^= 0x40;
            bad.push(flipped);
        }
        for (k, bytes) in bad.iter().enumerate() {
            std::fs::write(&saved, bytes).unwrap();
            let st = open(&path, &saved);
            assert!(!st.overview_loaded(), "case {k}");
            assert_eq!(drawn(&st), want, "case {k}");
            assert!(std::fs::read(&saved).unwrap() == good, "case {k}: the damaged file is replaced");
        }
    }
}
