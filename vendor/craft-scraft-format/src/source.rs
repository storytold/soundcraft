//! Audio sources (files in the session's Audio Files folder) and their decoded data, and the
//! movies video clips reference.

use crate::{PoolAudio, SourceId};
use craft_audio::{AudioBuffer, AudioInfo, CodecId, Container, peaks::Peaks};
use std::collections::BTreeMap;
use std::sync::Arc;

/// The kind of file a source came from, as session files store it in [`Source::format`]. The
/// variant names are part of the session format: craft-audio's `Container` and `CodecId` name
/// more formats under other names, so this stays here and maps from them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FileFormat {
    Wav,
    Aiff,
    Flac,
    Mp3,
    Ogg,
    Aac,
    Alac,
    Caf,
    /// Audio read from an MXF file. Hosts set it themselves: `of` never returns it. A session
    /// holding one declares format version 3.
    Mxf,
    /// Anything else that decodes: Matroska, WebM, raw AC-3.
    Other,
}

impl FileFormat {
    /// The kind of the file `info` describes.
    pub fn of(info: &AudioInfo) -> FileFormat {
        match info.container {
            Container::Wav => FileFormat::Wav,
            Container::Aiff => FileFormat::Aiff,
            Container::Flac => FileFormat::Flac,
            Container::MpegAudio => FileFormat::Mp3,
            Container::Ogg => FileFormat::Ogg,
            Container::Caf => FileFormat::Caf,
            Container::Adts => FileFormat::Aac,
            // MP4 and QuickTime hold many codecs: the codec names the kind.
            Container::Mp4 | Container::QuickTime => match info.codec {
                CodecId::Alac => FileFormat::Alac,
                CodecId::Aac | CodecId::HeAac => FileFormat::Aac,
                _ => FileFormat::Other,
            },
            _ => FileFormat::Other,
        }
    }
}

/// Persistent identity of a recording. Package UMIDs use the same byte order as the MXF.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MediaIdentity {
    /// UMID of a native managed WAV stored in its Broadcast Wave header.
    BroadcastWave(craft_audio::BwfUmid),
    /// File source requested by an AAF or observed in an MXF.
    Mxf {
        /// UMID of the file package that owns the essence track.
        file_package_umid: [u8; 32],
        /// SourceMob slot from the AAF when the reference came from a turnover.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        aaf_source_slot: Option<u32>,
        /// Observed track ID within the MXF, when it has been opened.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mxf_track_id: Option<u32>,
        /// Optional material-package UMID for editorial relationships.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        material_package_umid: Option<[u8; 32]>,
    },
}

/// How the host holds a source's file. The default (managed, nothing verified) is not saved.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SourceReference {
    /// Linked in place: the host reads the file where it is and never rewrites or moves it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub external: bool,
    /// Content digest (32 bytes) the host computed when it last verified the file, so a later
    /// open can tell a changed file from the one the session used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<[u8; 32]>,
    /// The path the host resolved on open, or why it could not. Never saved; set again on open.
    #[serde(skip)]
    pub location: Option<Result<std::path::PathBuf, String>>,
}

impl SourceReference {
    fn wire_empty(&self) -> bool {
        !self.external && self.digest.is_none()
    }
}

/// Metadata for an audio file used by the session (serialised).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Source {
    pub id: SourceId,
    pub name: String,
    /// Path relative to the session folder (or absolute for referenced media).
    pub path: String,
    pub channels: u16,
    pub frames: u64,
    pub sample_rate: u32,
    pub format: FileFormat,
    /// Identity expected at the resolved file location.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_identity: Option<MediaIdentity>,
    #[serde(default, skip_serializing_if = "SourceReference::wire_empty")]
    pub reference: SourceReference,
    /// Original recording identity retained when a new representation is written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_media_identity: Option<MediaIdentity>,
    /// Original BWF time stamp (samples), if any.
    #[serde(default)]
    pub time_reference: u64,
    /// True when the file has not been written to disk yet (recorded/rendered this session).
    #[serde(default)]
    pub unsaved: bool,
}

/// A movie used by Video track clips (serialised). The pictures themselves are never stored in
/// the session: the UI opens the movie from `path` and decodes frames on demand.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct VideoSource {
    pub id: SourceId,
    pub name: String,
    /// Absolute path of the movie (referenced, never copied into the session folder).
    pub path: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    /// Frames per second (0 = unknown).
    #[serde(default)]
    pub frame_rate: f64,
    /// Picture length in seconds.
    #[serde(default)]
    pub duration: f64,
    /// Codec id (`h264`, `prores`, `mjpeg`, `hevc`, …).
    #[serde(default)]
    pub codec: String,
    /// Why the movie is not opened, when its stored path was refused on opening the session.
    #[serde(skip)]
    pub offline: Option<String>,
}

impl VideoSource {
    /// Display aspect ratio (width / height), 16:9 when unknown.
    pub fn aspect(&self) -> f64 {
        if self.width == 0 || self.height == 0 { 16.0 / 9.0 } else { f64::from(self.width) / f64::from(self.height) }
    }
}

/// Decoded audio plus waveform overviews (not serialised).
#[derive(Debug)]
pub struct SourceAudio {
    pub buffer: AudioBuffer,
    pub peaks: Vec<Peaks>,
}

impl SourceAudio {
    pub fn new(buffer: AudioBuffer) -> Self {
        let peaks = buffer.channels.iter().map(|c| Peaks::build(c)).collect();
        SourceAudio { buffer, peaks }
    }
    pub fn frames(&self) -> usize {
        self.buffer.frames()
    }
    pub fn channel(&self, ch: usize) -> Option<&[f32]> {
        self.buffer.channels.get(ch).map(Vec::as_slice)
    }
}

/// Runtime source storage. Clones share resident buffers or verified range readers.
#[derive(Debug, Clone, Default)]
pub struct SourcePool {
    map: BTreeMap<SourceId, PoolAudio>,
}

impl SourcePool {
    pub fn insert(&mut self, id: SourceId, audio: impl Into<PoolAudio>) {
        self.map.insert(id, audio.into());
    }
    /// Obtain the full PCM for an operation that requires all samples. May decode and retain a paged source.
    /// Playback, waveform and metadata callers should use `media`.
    pub fn get(&self, id: SourceId) -> Option<&Arc<SourceAudio>> {
        self.media(id)?.full()
    }
    /// Inspect the backing or fetch a bounded range without materializing the recording.
    pub fn media(&self, id: SourceId) -> Option<&PoolAudio> {
        self.map.get(&id)
    }
    pub fn remove(&mut self, id: SourceId) -> Option<Arc<SourceAudio>> {
        self.map.remove(&id)?.full().cloned()
    }
    pub fn discard(&mut self, id: SourceId) {
        self.map.remove(&id);
    }
    pub fn contains(&self, id: SourceId) -> bool {
        self.media(id).is_some_and(|a| a.error().is_none())
    }
    pub fn len(&self) -> usize {
        self.map.len()
    }
    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
    pub fn ids(&self) -> impl Iterator<Item = SourceId> + '_ {
        self.map.keys().copied()
    }
}

impl PartialEq for SourcePool {
    fn eq(&self, other: &Self) -> bool {
        self.map.len() == other.map.len() && self.map.iter().zip(other.map.iter()).all(|((a, x), (b, y))| a == b && x.same(y))
    }
}

#[cfg(test)]
mod tests {
    use super::FileFormat;
    use craft_audio::{AudioBuffer, EncodeFormat, EncodeOptions, encode, probe};

    /// Sessions written before the format code moved to craft-audio name a source's format with
    /// these words; they must keep reading, and new sessions must keep writing them.
    #[test]
    fn the_format_names_in_session_files_do_not_change() {
        use FileFormat::{Aac, Aiff, Alac, Caf, Flac, Mp3, Mxf, Ogg, Other, Wav};
        let names = ["Wav", "Aiff", "Flac", "Mp3", "Ogg", "Aac", "Alac", "Caf", "Mxf", "Other"];
        for (format, name) in [Wav, Aiff, Flac, Mp3, Ogg, Aac, Alac, Caf, Mxf, Other].into_iter().zip(names) {
            assert_eq!(serde_json::to_string(&format).unwrap(), format!("\"{name}\""));
            assert_eq!(serde_json::from_str::<FileFormat>(&format!("\"{name}\"")).unwrap(), format);
        }
    }

    /// An MP4 is AAC only when its audio is: Opus, AC-3 or PCM in MP4 is not.
    #[test]
    fn an_mp4_is_named_by_its_codec() {
        let wav = encode(&AudioBuffer::new(48_000, 1, 480), &EncodeOptions::default()).unwrap();
        let mut info = serde_json::to_value(probe(&wav, None).unwrap()).unwrap();
        for (container, codec, format) in [
            ("Mp4", "Aac", FileFormat::Aac),
            ("Mp4", "HeAac", FileFormat::Aac),
            ("QuickTime", "Alac", FileFormat::Alac),
            ("Mp4", "Opus", FileFormat::Other),
            ("Mp4", "Ac3", FileFormat::Other),
            ("QuickTime", "Pcm", FileFormat::Other),
            ("Adts", "Aac", FileFormat::Aac),
        ] {
            info["container"] = container.into();
            info["codec"] = codec.into();
            let info: craft_audio::AudioInfo = serde_json::from_value(info.clone()).unwrap();
            assert_eq!(FileFormat::of(&info), format, "{codec} in {container}");
        }
    }

    #[test]
    fn a_probed_file_maps_to_its_format() {
        let buf = AudioBuffer::new(48_000, 1, 480);
        for (written, format) in
            [(EncodeFormat::Wav, FileFormat::Wav), (EncodeFormat::Aiff, FileFormat::Aiff), (EncodeFormat::Flac, FileFormat::Flac)]
        {
            let info = probe(&encode(&buf, &EncodeOptions::new(written)).unwrap(), None).unwrap();
            assert_eq!(FileFormat::of(&info), format);
        }
    }
}
