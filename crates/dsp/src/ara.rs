//! What the host tells an ARA plugin (Audio Random Access: a plugin that reads a track's clips as a whole, ahead of
//! playback, instead of the sound passing through it), and how the mix gets the sound back. Plain data: the protocol
//! itself is in `soundcraft-vst3-host`.

use std::sync::Arc;

/// Recorded audio an ARA plugin reads at will. Never read on the audio thread, so it may wait for the disk.
pub trait AraAudio: Send + Sync {
    /// Frames per channel.
    fn frames(&self) -> u64;
    fn channels(&self) -> usize;
    /// Tells one recording from another: the same number while the samples stay the same.
    fn identity(&self) -> usize;
    /// Fills `out` (one slice per channel, all of one length) from frame `start`; past the end is silence. False when
    /// the samples can't be read; `out` is then silent.
    fn read(&self, start: u64, out: &mut [Vec<f32>]) -> bool;
}

/// The recording a clip plays.
#[derive(Clone)]
pub struct AraSource {
    pub id: u64,
    pub name: String,
    pub audio: Arc<dyn AraAudio>,
}

/// One audio clip of the track. Positions and lengths are samples of the session.
#[derive(Clone)]
pub struct AraClip {
    pub id: u64,
    pub name: String,
    pub source: AraSource,
    /// Where the clip starts in its recording.
    pub offset: i64,
    /// Where it starts on the timeline.
    pub start: i64,
    /// How long it is on the timeline.
    pub length: i64,
    /// Timeline length over recording length (1 plays at the recorded speed).
    pub stretch: f64,
    pub color: Option<[u8; 3]>,
}

impl AraClip {
    /// The part of the recording the clip plays, in its frames.
    pub fn source_range(&self) -> (f64, f64) {
        let start = self.offset as f64;
        (start, start + self.length as f64 / self.stretch.max(1e-6))
    }
}

/// From `quarters` on (quarter notes from the session start, which is at 0 seconds), the time is `seconds`; the tempo is
/// steady between two points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AraTempo {
    pub seconds: f64,
    pub quarters: f64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AraMeter {
    pub quarters: f64,
    pub numerator: i32,
    pub denominator: i32,
}

/// Everything an ARA plugin on a track is told about it.
#[derive(Clone)]
pub struct AraTrack {
    pub session: String,
    pub name: String,
    pub order: i32,
    pub color: [u8; 3],
    pub sample_rate: f64,
    /// The clips that play, in timeline order.
    pub clips: Vec<AraClip>,
    /// Clips of the track that don't play now (on its other playlists), whose edits are to be kept.
    pub parked: Vec<AraClip>,
    /// At least two points, by time.
    pub tempo: Vec<AraTempo>,
    pub meters: Vec<AraMeter>,
}

/// A note an ARA plugin found in a clip, as it plays it now.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AraNote {
    /// Seconds on the timeline.
    pub start: f64,
    pub length: f64,
    /// As a MIDI note number, with the cents after the point; none for a sound without a pitch.
    pub pitch: Option<f32>,
    /// 0 (weak) to 1 (strong).
    pub level: f32,
}

/// The notes of a track's clips, by the clip's id.
pub type AraNotes = Arc<std::collections::HashMap<u64, Vec<AraNote>>>;

/// What an ARA plugin's window asks of the transport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AraRequest {
    Play,
    Stop,
    /// Seconds on the timeline.
    Locate(f64),
    /// Start and length, in seconds.
    Cycle(f64, f64),
    EnableCycle(bool),
}

/// The sound an ARA plugin makes of its track's clips, for the audio thread: no allocation, no lock.
///
/// Clips that overlap (a crossfade) are on different lanes, so the mix can fade each by itself.
pub trait AraRenderer {
    /// Renders the block at the transport last given to [`crate::Plugin::set_transport`], on every lane.
    fn render(&mut self, frames: usize);
    /// The lane that plays `clip`; `None` for a clip the plugin does not render, which plays as recorded.
    fn lane(&self, clip: u64) -> Option<usize>;
    fn lanes(&self) -> usize;
    /// What `lane` rendered, planar.
    fn output(&self, lane: usize) -> &[Vec<f32>];
}
