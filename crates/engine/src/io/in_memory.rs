//! Why a long file's audio is held in memory instead of played from disk, noted when the file is
//! read: the session keeps neither the file's codec nor its own sample rate.

use soundcraft_model::SourceAudio;
use std::sync::{Arc, Mutex, PoisonError, Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum InMemory {
    /// The file is not uncompressed WAV or AIFF.
    Format,
    /// The file was converted from its own sample rate (Hz) to the session's.
    Rate { file: u32, session: u32 },
}

static NOTES: Mutex<Vec<(Weak<SourceAudio>, InMemory)>> = Mutex::new(Vec::new());

/// Notes why `audio`, decoded whole from the file `info` describes for a session at `session` Hz,
/// does not play from disk. Short audio never does, so nothing is kept for it.
pub(super) fn note(audio: &Arc<SourceAudio>, info: &craft_audio::AudioInfo, session: u32) {
    if is_short(audio) {
        return;
    }
    let pcm = matches!(info.container, craft_audio::Container::Wav | craft_audio::Container::Aiff) && info.codec == craft_audio::CodecId::Pcm;
    let why = if !pcm {
        InMemory::Format
    } else if info.sample_rate != session {
        InMemory::Rate { file: info.sample_rate, session }
    } else {
        return;
    };
    let mut notes = NOTES.lock().unwrap_or_else(PoisonError::into_inner);
    notes.retain(|(a, _)| a.strong_count() > 0);
    notes.push((Arc::downgrade(audio), why));
}

/// What [`note`] kept for `audio`.
pub(crate) fn noted(audio: &Arc<SourceAudio>) -> Option<InMemory> {
    let notes = NOTES.lock().unwrap_or_else(PoisonError::into_inner);
    notes.iter().find(|(a, _)| std::ptr::eq(a.as_ptr(), Arc::as_ptr(audio))).map(|(_, why)| *why)
}

/// Whether `audio` holds too few samples to be worth playing from disk.
pub(crate) fn is_short(audio: &SourceAudio) -> bool {
    let samples = (soundcraft_mix::source_frames(audio) as u64).saturating_mul(audio.buffer.num_channels() as u64);
    samples < super::session::stream_min_samples()
}
