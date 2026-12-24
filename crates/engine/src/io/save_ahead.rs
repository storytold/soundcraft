//! Writing the audio of a save before the save itself, on another thread, so a window doesn't stand
//! still while hours of audio are copied.
//!
//! The session file is not touched here. The audio goes into new files next to it that nothing
//! names yet, and is on disk when [`SaveAhead::run`] returns. The save command then runs as it
//! always does, on the session as it is by then, finds those files and only has the session file to
//! write. A stop at any point before that leaves the session last saved as it was.

use super::{LeftOut, PathBuf, Result, Session, SourceAudio, Storing, note_copied, plan_save, saved_copy, stamp, store_audio, sync_dir};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

/// How far the copy of a save's audio is, and whether to stop it.
#[derive(Debug, Default)]
pub(crate) struct Follow {
    cancel: AtomicBool,
    /// Frames of the files done, and of the one being written.
    done: AtomicU64,
    at: AtomicU64,
    /// The files the session, Undo and Redo name ([`super::files_named_anywhere`]), as [`super::fold_case`] gives them.
    named: std::collections::HashSet<String>,
}

impl Follow {
    /// Whether `name` stays with the audio that has it, also while its file is missing.
    pub(super) fn keeps(&self, name: &str) -> bool {
        self.named.contains(&super::fold_case(&format!("Audio Files/{name}")))
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    /// A file is read from its start: it can be compared with others before it is written.
    pub(super) fn restart(&self) {
        self.at.store(0, Ordering::Relaxed);
    }

    /// `frames` more are about to be written. Fails when the copy is to stop.
    pub(super) fn step(&self, frames: usize) -> std::result::Result<(), String> {
        if self.cancelled() {
            return Err("cancelled".into());
        }
        self.at.fetch_add(frames as u64, Ordering::Relaxed);
        Ok(())
    }
}

/// The blocks files are scanned in as they are opened, about: only the progress shown counts them.
const SCAN_FRAMES: usize = 4096;

/// A file written ahead of a save, open to be played from disk.
pub struct SavedAudio {
    pub(super) audio: Arc<SourceAudio>,
    path: PathBuf,
    rate: u32,
    stamp: Option<super::Stamp>,
}

impl SavedAudio {
    /// Whether this is the file at `path`, whose stamp is `now`, unchanged since it was opened.
    pub(super) fn is(&self, path: &std::path::Path, rate: u32, now: Option<super::Stamp>) -> bool {
        self.path == path && self.rate == rate && now.is_some() && self.stamp == now
    }
}

/// The audio a save has to write, to be written ahead of it ([`crate::cmd::save_ahead`]).
pub struct SaveAhead {
    session: Arc<Session>,
    dir: PathBuf,
    audio: Vec<super::PendingAudio>,
    /// Whether the session will play the files written, as it doesn't those of a copy of it.
    plays: bool,
    /// Where the session keeps their overviews, so opening it again doesn't read them through.
    overviews: Option<super::Overviews>,
    opened: Mutex<Vec<SavedAudio>>,
    /// Frames to go through: those of `audio`, twice for a file that is opened once written.
    frames: u64,
    follow: Follow,
}

impl SaveAhead {
    /// The audio saving `session` to `file` writes, without `skip`. `None` when that is less than
    /// `at_least` bytes, and when the session can't be saved there: the save says why. No audio gets the name of
    /// a missing file that is in `named`.
    pub(crate) fn new(
        session: &Arc<Session>,
        file: PathBuf,
        plays: bool,
        at_least: u64,
        skip: &[Weak<SourceAudio>],
        named: &std::collections::HashSet<String>,
        overviews: Option<super::Overviews>,
    ) -> Option<SaveAhead> {
        let plan = plan_save(session, file, false).ok()?;
        let rate = session.sample_rate.hz();
        let mut audio = plan.pending;
        audio.retain(|(_, a, _)| !skip.iter().any(|s| std::ptr::eq(s.as_ptr(), Arc::as_ptr(a))) && saved_copy(&plan.audio_dir, a, rate).is_none());
        let bytes = |a: &SourceAudio| (soundcraft_mix::source_frames(a) as u64).saturating_mul(a.buffer.num_channels() as u64).saturating_mul(4);
        if audio.is_empty() || audio.iter().fold(0u64, |n, (_, a, _)| n.saturating_add(bytes(a))) < at_least {
            return None;
        }
        let mut ahead = SaveAhead {
            session: Arc::clone(session),
            dir: plan.audio_dir,
            audio,
            plays,
            overviews,
            opened: Mutex::default(),
            frames: 0,
            follow: Follow { named: named.iter().map(|path| super::fold_case(path)).collect(), ..Follow::default() },
        };
        ahead.frames = ahead.audio.iter().fold(0u64, |n, (_, a, _)| {
            let frames = soundcraft_mix::source_frames(a) as u64;
            n.saturating_add(frames.saturating_mul(if ahead.opens(a) { 2 } else { 1 }))
        });
        Some(ahead)
    }

    /// Whether the file written of `audio` is then opened: one played from memory stays there.
    fn opens(&self, audio: &Arc<SourceAudio>) -> bool {
        self.plays && soundcraft_mix::streamed(audio).is_some()
    }

    /// Writes the audio, slowly: call it off the UI thread. All of it is on disk when this returns
    /// `Ok`, except an import whose original can't be read any more, which is left to the save. On
    /// an error (a full disk, or [`SaveAhead::cancel`]) the file being written is removed. Files
    /// already finished stay, for the next save there to use: another save may name them by now.
    pub fn run(&self) -> Result<()> {
        let rate = self.session.sample_rate.hz();
        for (stem, audio, sources) in &self.audio {
            self.follow.restart();
            self.follow.step(0).map_err(super::EngineError::Io)?;
            let mut left_out = LeftOut::default();
            // No name the session, Undo or Redo has is given away here, so nobody has to know the names used.
            let mut how = Storing { named: &|name| self.follow.keeps(name), made: &mut |_, _| {}, follow: Some(&self.follow) };
            let stored = store_audio(&self.dir, stem, &self.session, sources, audio, &mut how, Some(&mut left_out))?;
            if let Ok((name, _)) = stored {
                // Its name too is on disk before a save may use it.
                sync_dir(&self.dir);
                let path = self.dir.join(name);
                note_copied(audio, path.clone(), rate);
                self.file_done(audio);
                if self.opens(audio) {
                    self.open(path, rate, soundcraft_mix::source_frames(audio));
                    self.file_done(audio);
                }
            }
        }
        self.follow.step(0).map_err(super::EngineError::Io)
    }

    fn file_done(&self, audio: &SourceAudio) {
        self.follow.restart();
        self.follow.done.fetch_add(soundcraft_mix::source_frames(audio) as u64, Ordering::Relaxed);
    }

    /// Opens the file written at `path`, reading all of it. One that can't be opened is left to
    /// the save, which says so.
    fn open(&self, path: PathBuf, rate: u32, frames: usize) {
        let stamp = stamp(&path);
        let scanned = std::cell::Cell::new(0usize);
        let stop = || {
            let step = SCAN_FRAMES.min(frames.saturating_sub(scanned.get()));
            scanned.set(scanned.get() + step);
            self.follow.step(step).is_err()
        };
        if crate::file_access::check_read(&path).is_err() {
            return;
        }
        let min = super::session::stream_min_samples();
        let opened = match &self.overviews {
            Some(o) => soundcraft_mix::open_streamed_kept(&path, rate, min, &stop, &o.file_of(&path)),
            None => soundcraft_mix::open_streamed_until(&path, rate, min, &stop),
        };
        if let Ok(Some(audio)) = opened {
            self.opened.lock().unwrap_or_else(PoisonError::into_inner).push(SavedAudio { audio, path, rate, stamp });
        }
    }

    pub(crate) fn take_opened(&self) -> Vec<SavedAudio> {
        std::mem::take(&mut *self.opened.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// The audio this writes, to be left out of the next [`crate::cmd::save_ahead`].
    pub fn audio(&self) -> impl Iterator<Item = Weak<SourceAudio>> + '_ {
        self.audio.iter().map(|(_, a, _)| Arc::downgrade(a))
    }

    /// Stops [`SaveAhead::run`], from any thread: long audio stops within a block.
    pub fn cancel(&self) {
        self.follow.cancel.store(true, Ordering::Relaxed);
    }

    /// How much is written, from 0 to 1.
    pub fn progress(&self) -> f32 {
        let done = self.follow.done.load(Ordering::Relaxed).saturating_add(self.follow.at.load(Ordering::Relaxed));
        (done as f64 / self.frames.max(1) as f64).min(1.0) as f32
    }
}
