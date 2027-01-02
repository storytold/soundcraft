use soundcraft_model::SourceAudio;
use std::convert::Infallible;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const STREAM_BLOCK: usize = 1 << 15;
pub const STREAM_CACHE_BLOCKS: usize = 32;
pub const STREAM_CACHE_MIN: u64 = 128 << 20;
pub const STREAM_CACHE_MAX: u64 = 64 << 30;
const STREAM_CACHE_DEFAULT: u64 = 1 << 30;
pub const OVERVIEW_FRAMES: usize = 256;

pub fn stream_cache_default() -> u64 {
    STREAM_CACHE_DEFAULT
}

pub fn stream_cache_limit() -> u64 {
    STREAM_CACHE_DEFAULT
}

pub fn stream_cache_used() -> u64 {
    0
}

pub fn set_stream_cache_limit(_: u64) {}

#[derive(Debug)]
pub struct StreamedAudio(Infallible);

impl StreamedAudio {
    pub fn frames(&self) -> u64 {
        match self.0 {}
    }

    pub fn channels(&self) -> usize {
        match self.0 {}
    }

    pub fn path(&self) -> &Path {
        match self.0 {}
    }

    pub fn overview(&self) -> &[Vec<(f32, f32)>] {
        match self.0 {}
    }

    pub fn power(&self) -> &[Vec<f32>] {
        match self.0 {}
    }

    pub fn playback_error(&self) -> bool {
        match self.0 {}
    }

    pub fn whole_reads(&self) -> u64 {
        match self.0 {}
    }

    pub fn cached_bytes(&self) -> usize {
        match self.0 {}
    }

    pub fn overview_bytes(&self) -> usize {
        match self.0 {}
    }

    pub fn misses(&self) -> u64 {
        match self.0 {}
    }

    pub fn read_failures(&self) -> u64 {
        match self.0 {}
    }

    pub fn background_failures(&self) -> u64 {
        match self.0 {}
    }

    pub fn decode_span(&self, _: u64, _: usize) -> Result<Vec<Vec<f32>>, String> {
        match self.0 {}
    }

    pub fn for_each_block(&self, _: &mut dyn FnMut(&[Vec<f32>]) -> Result<(), String>) -> Result<(), String> {
        match self.0 {}
    }
}

pub struct RecordedOverview(Infallible);

impl RecordedOverview {
    pub fn new(_: usize) -> Option<RecordedOverview> {
        None
    }

    pub fn push(self, _: &[f32]) -> Option<RecordedOverview> {
        match self.0 {}
    }

    pub fn keep(self, _: &Path, _: u32) {
        match self.0 {}
    }
}

pub fn forget_recorded(_: &[PathBuf]) {}

pub fn streamed(_: &SourceAudio) -> Option<Arc<StreamedAudio>> {
    None
}

pub fn source_frames(audio: &SourceAudio) -> usize {
    audio.frames()
}

pub fn whole(audio: &Arc<SourceAudio>) -> Result<Arc<SourceAudio>, String> {
    Ok(Arc::clone(audio))
}

pub fn source_span(audio: &SourceAudio, start: usize, len: usize) -> Result<Vec<Vec<f32>>, String> {
    Ok(audio.buffer.channels.iter().map(|c| c.iter().skip(start).take(len).copied().collect()).collect())
}

pub fn hand_over(_: &SourceAudio, _: &SourceAudio) {}

pub fn cue_streams(_: &soundcraft_model::Session, _: &[soundcraft_time::Samples]) {}

pub fn prime_streams(_: &soundcraft_model::Session, _: soundcraft_time::Samples, _: Option<soundcraft_time::Samples>) {}

pub fn open_streamed(_: &Path, _: u32, _: u64) -> Result<Option<Arc<SourceAudio>>, String> {
    Ok(None)
}

pub fn open_streamed_until(_: &Path, _: u32, _: u64, _: &dyn Fn() -> bool) -> Result<Option<Arc<SourceAudio>>, String> {
    Ok(None)
}

pub(crate) fn render_streamed(_: &SourceAudio, _: impl FnOnce(&mut dyn FnMut(usize, i64) -> f32), _: Option<i64>) -> bool {
    false
}

pub(crate) fn hint_upcoming(_: &soundcraft_model::Session, _: &soundcraft_model::Clip) {}

pub(crate) fn hint_audio(_: &std::sync::Arc<SourceAudio>, _: i64) {}

pub(crate) fn next_render_round() {}

pub fn read_failures(_: &soundcraft_model::Session) -> u64 {
    0
}

pub fn track_read_failures(_: &soundcraft_model::Session, _: soundcraft_model::TrackId, _: soundcraft_time::Range) -> u64 {
    0
}

pub fn read_failures_in(_: &soundcraft_model::Session, _: Option<soundcraft_time::Range>) -> u64 {
    0
}

pub fn read_failures_by_source(_: &soundcraft_model::Session) -> Vec<(soundcraft_model::SourceId, u64)> {
    Vec::new()
}

pub fn read_failures_since(_: &soundcraft_model::Session, _: soundcraft_time::Range, _: &[(soundcraft_model::SourceId, u64)]) -> u64 {
    0
}

pub fn registry_misses() -> u64 {
    0
}

pub fn disk_trouble() -> crate::DiskTrouble {
    crate::DiskTrouble::default()
}

pub fn playback_reading() -> bool {
    false
}
