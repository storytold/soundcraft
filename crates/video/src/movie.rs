//! [`Movie`]: open an MP4/MOV or Matroska movie, report its picture format, and decode frames at times to RGBA.

use crate::convert::{Matrix, Planes, planar_to_rgba, scale_planar_to_rgba, scale_rgba, scale_rgba_with};
use crate::isobmff::{self, AvcConfig, ByteSource, CodecConfig, Mp4File, TrackKind};
use crate::{Result, VideoError};
use craft_media::matroska;
use std::collections::VecDeque;
use std::sync::Arc;

/// A random-access byte source a [`Movie`] can read from (in-memory bytes, or a file on native).
pub type SharedSource = Arc<dyn ByteSource + Send + Sync>;

/// Largest picture we decode (bounds every allocation derived from the file).
pub(crate) const MAX_PIXELS: u64 = 8192 * 8192;
const SEEK_EPSILON: f64 = 1e-7;

/// A decoded picture, packed RGBA (8 bits per channel, `width * height * 4` bytes).
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Presentation index (0-based, in display order).
    pub index: usize,
    /// Presentation time in seconds from the start of the movie.
    pub time: f64,
}

impl Frame {
    /// Downscaled copy that fits inside `max_w` × `max_h` (aspect kept; never upscales).
    pub fn fit(&self, max_w: u32, max_h: u32) -> Frame {
        let (w, h) = fit_size(self.width, self.height, max_w, max_h);
        if (w, h) == (self.width, self.height) {
            return self.clone();
        }
        Frame {
            width: w,
            height: h,
            rgba: scale_rgba(&self.rgba, self.width as usize, self.height as usize, w as usize, h as usize),
            index: self.index,
            time: self.time,
        }
    }
}

/// The size that fits `w` × `h` inside `max_w` × `max_h`, keeping the aspect ratio (≥ 1 px).
pub fn fit_size(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
    if w == 0 || h == 0 {
        return (1, 1);
    }
    let s = (f64::from(max_w.max(1)) / f64::from(w)).min(f64::from(max_h.max(1)) / f64::from(h)).min(1.0);
    (((f64::from(w) * s).round() as u32).max(1), ((f64::from(h) * s).round() as u32).max(1))
}

/// What the movie's picture is, and whether we can decode it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct MovieInfo {
    /// Coded picture size (after cropping), in pixels.
    pub width: u32,
    pub height: u32,
    /// Pixel aspect ratio (1.0 = square pixels).
    pub pixel_aspect: f64,
    /// Length of the picture in seconds, without what an MP4's edit list leaves out.
    pub duration: f64,
    /// Length with what the edit list leaves out at the start and the end. Sessions saved by older versions keep this
    /// as the length of the movie.
    #[serde(skip)]
    pub untrimmed_duration: f64,
    /// Nominal frame rate (frames per second).
    pub frame_rate: f64,
    pub frame_count: usize,
    /// Short codec id: `h264`, `prores`, `mjpeg`, `hevc`, …
    pub codec: String,
    /// Human-readable codec description (e.g. "H.264 High", "Apple ProRes 422 HQ").
    pub codec_detail: String,
    /// True when SoundCraft can decode this picture (otherwise frame requests return `Err`).
    pub decodable: bool,
    /// The file also has an audio track.
    pub has_audio: bool,
    /// QuickTime (`.mov`) rather than ISO MP4 brand.
    pub quicktime: bool,
    /// First picture time when a Matroska track begins after time zero.
    #[serde(skip)]
    first_picture: Option<f64>,
}

impl MovieInfo {
    /// Whether this in-track time precedes the first Matroska picture.
    pub fn in_leading_gap(&self, secs: f64) -> bool {
        secs >= 0.0 && secs < self.duration && self.first_picture.is_some_and(|first| secs + SEEK_EPSILON < first)
    }

    /// Display aspect ratio (width / height, including pixel aspect).
    pub fn display_aspect(&self) -> f64 {
        if self.height == 0 { 16.0 / 9.0 } else { f64::from(self.width) * self.pixel_aspect / f64::from(self.height) }
    }
}

enum Codec {
    H264 { avcc: Vec<u8> },
    ProRes,
    Jpeg,
    Unsupported(String),
}

fn avc_codec(config: &AvcConfig) -> (Codec, String) {
    let (supported, profile) = match config.profile {
        66 => (true, "Baseline"),
        77 => (true, "Main"),
        88 => (true, "Extended"),
        100 => (true, "High"),
        110 => (false, "High 10"),
        122 => (false, "High 4:2:2"),
        244 => (false, "High 4:4:4"),
        _ => (true, "?"),
    };
    let detail = format!("H.264 {profile}");
    let codec = if supported {
        Codec::H264 { avcc: config.to_bytes() }
    } else {
        Codec::Unsupported(format!("{detail} (only 8-bit 4:2:0 H.264 is supported)"))
    };
    (codec, detail)
}

struct H264State {
    dec: crate::h264::Decoder,
    /// Next sample (decode order) to feed.
    next: usize,
    /// Last presentation index output, if any.
    last_out: Option<usize>,
    /// Output pictures not requested yet (presentation index → picture).
    ready: std::collections::BTreeMap<usize, crate::h264::Picture>,
}

/// A tiny LRU of decoded frames.
struct Lru<K: PartialEq + Copy> {
    cap: usize,
    items: VecDeque<(K, Arc<Frame>)>,
}

impl<K: PartialEq + Copy> Lru<K> {
    fn new(cap: usize) -> Self {
        Lru { cap: cap.max(1), items: VecDeque::new() }
    }
    fn get(&mut self, k: K) -> Option<Arc<Frame>> {
        let i = self.items.iter().position(|(x, _)| *x == k)?;
        let item = self.items.remove(i)?;
        let f = Arc::clone(&item.1);
        self.items.push_back(item);
        Some(f)
    }
    fn put(&mut self, k: K, f: Arc<Frame>) {
        self.items.retain(|(x, _)| *x != k);
        self.items.push_back((k, f));
        while self.items.len() > self.cap {
            self.items.pop_front();
        }
    }
    fn contains(&self, k: K) -> bool {
        self.items.iter().any(|(x, _)| *x == k)
    }
}

/// How long the picture of an MP4 or MOV lasts by its edit list, in seconds. `end` is where its last picture ends, in the
/// track's ticks. `None` when the list doesn't tell: it was written before the fragments that follow it, or it has
/// several parts, which are not followed (the sound of such a movie is read whole, too).
fn edited_duration(movie: &Mp4File, track: &isobmff::Track, end: i64) -> Option<f64> {
    let (shown, before) = track.edits.split_last()?;
    let one_part = shown.media_time >= 0 && shown.media_rate == 0x1_0000 && shown.segment_duration > 0 && before.iter().all(|e| e.media_time == -1);
    if !one_part || movie.fragment_count > 0 || movie.timescale == 0 || end <= 0 {
        return None;
    }
    let (movie_scale, track_scale) = (i128::from(movie.timescale), i128::from(track.timescale.max(1)));
    let edit_end: i128 = track.edits.iter().map(|e| i128::from(e.segment_duration)).sum();
    // An edit is counted in the movie's ticks, often thousandths of a second. Less than one tick short of the last
    // picture's end is that end, rounded.
    let ends_earlier = (edit_end + 1) * track_scale <= i128::from(end) * movie_scale;
    Some(if ends_earlier { edit_end as f64 / movie_scale as f64 } else { end as f64 / track_scale as f64 })
}

fn matroska_avc_codec(track: &matroska::Track) -> Result<(Codec, String)> {
    if !track.frames_readable() {
        return Err(VideoError::Unsupported("unsupported Matroska picture track encoding".into()));
    }
    let matroska::Codec::Avc { avcc } = &track.codec else {
        return Err(VideoError::Unsupported(format!("{} pictures in Matroska are not supported yet", track.codec_id)));
    };
    let config = AvcConfig::parse(avcc).map_err(|error| VideoError::Container(format!("invalid Matroska H.264 configuration: {error}")))?;
    if config.sps.is_empty() || config.pps.is_empty() || !matches!(config.length_size, 1 | 2 | 4) {
        return Err(VideoError::Container("incomplete Matroska H.264 configuration".into()));
    }
    let (codec, detail) = avc_codec(&config);
    if let Codec::Unsupported(reason) = codec {
        return Err(VideoError::Unsupported(reason));
    }
    crate::h264::Decoder::from_avcc(avcc).map_err(|error| VideoError::Unsupported(format!("unusable Matroska H.264 configuration: {error}")))?;
    // Configuring the decoder parses SPS/PPS but only checks picture support at the first slice.
    for nal in &config.sps {
        check_matroska_sps(nal)?;
    }
    Ok((codec, detail))
}

pub(crate) fn check_matroska_sps(nal: &[u8]) -> Result<()> {
    let payload = nal.get(1..).ok_or_else(|| VideoError::Container("empty Matroska H.264 parameter set".into()))?;
    let rbsp = crate::bitstream::unescape_rbsp(payload);
    let sps = crate::h264::params::Sps::parse(&rbsp).map_err(|error| VideoError::Container(error.to_string()))?;
    // The shared public capability check uses a lower default dimension cap than Movie's decoder.
    if u64::from(sps.width()) * u64::from(sps.height()) > MAX_PIXELS {
        return Err(VideoError::Unsupported("Matroska H.264 picture dimensions exceed SoundCraft's decoder limit".into()));
    }
    if !sps.frame_mbs_only {
        return Err(VideoError::Unsupported("interlaced Matroska H.264 pictures are not supported".into()));
    }
    if sps.chroma_array_type() != 1 || sps.bit_depth_luma != 8 || sps.bit_depth_chroma != 8 || sps.qpprime_y_zero_transform_bypass {
        return Err(VideoError::Unsupported("Matroska pictures require 8-bit 4:2:0 H.264 without lossless transform bypass".into()));
    }
    Ok(())
}

enum MovieIndex {
    Mp4(Box<Mp4File>),
    Matroska(Box<matroska::MkvFile>),
}

/// An opened movie: container index plus decoder state and frame caches.
pub struct Movie {
    src: SharedSource,
    index: MovieIndex,
    track: usize,
    info: MovieInfo,
    codec: Codec,
    /// Presentation index → sample index (decode order).
    order: Vec<usize>,
    /// Sample index → presentation index.
    rank: Vec<usize>,
    /// Presentation index → time in seconds.
    times: Vec<f64>,
    h264: Option<H264State>,
    cache: Lru<usize>,
    thumbs: Lru<(usize, u32)>,
    /// Decoded frames since open (statistics for tests and the UI).
    pub decoded: u64,
    /// Unit tests can shrink the workload without bypassing the request guard.
    #[cfg(test)]
    pub(crate) request_bytes_override: Option<usize>,
}

impl std::fmt::Debug for Movie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Movie").field("info", &self.info).finish_non_exhaustive()
    }
}

impl Movie {
    /// Open a movie held in memory.
    pub fn open(bytes: impl Into<Arc<[u8]>>) -> Result<Movie> {
        let b: Arc<[u8]> = bytes.into();
        Movie::open_source(Arc::new(b))
    }

    /// Open a movie from any random-access source (e.g. a `std::fs::File` on native targets, so
    /// large movies are not read into memory).
    pub fn open_source(src: SharedSource) -> Result<Movie> {
        // EBML signature. The shared Matroska reader validates the document type.
        let mut magic = [0; 4];
        if src.len() >= 4 {
            src.read_at(0, &mut magic).map_err(|e| VideoError::Container(e.to_string()))?;
        }
        if magic == [0x1a, 0x45, 0xdf, 0xa3] {
            return Self::open_matroska(src);
        }
        Self::open_mp4(src)
    }

    fn open_mp4(src: SharedSource) -> Result<Movie> {
        let mp4 = isobmff::open(&*src).map_err(|e| VideoError::Container(e.to_string()))?;
        let track = mp4
            .tracks
            .iter()
            .position(|t| t.kind == TrackKind::Video && t.enabled && !t.samples.is_empty())
            .or_else(|| mp4.tracks.iter().position(|t| t.kind == TrackKind::Video && !t.samples.is_empty()))
            .ok_or(VideoError::NoVideoTrack)?;
        let has_audio = mp4.tracks.iter().any(|t| t.kind == TrackKind::Audio && !t.samples.is_empty());
        let t = mp4.tracks.get(track).ok_or(VideoError::NoVideoTrack)?;
        let ts = f64::from(t.timescale.max(1));
        let n = t.samples.len();
        let mut order: Vec<usize> = (0..n).collect();
        order.sort_by_key(|&i| (t.samples.get(i).map_or(0, |s| s.pts), i));
        let times: Vec<f64> = order.iter().map(|&i| t.presentation_pts(i).unwrap_or(0) as f64 / ts).collect();
        let first = times.first().copied().unwrap_or(0.0);
        let end = order.iter().filter_map(|&i| Some(t.presentation_pts(i)?.saturating_add(i64::from(t.samples.get(i)?.duration)))).max().unwrap_or(0);
        let untrimmed_duration = (end as f64 / ts - first.min(0.0)).max(0.0);
        let duration = edited_duration(&mp4, t, end).unwrap_or(untrimmed_duration);
        // Nominal rate: the most common sample duration.
        let mut durs: Vec<u32> = t.samples.iter().map(|s| s.duration).filter(|&d| d > 0).collect();
        durs.sort_unstable();
        let mut best = (0u32, 0usize);
        let mut k = 0;
        while k < durs.len() {
            let d = durs.get(k).copied().unwrap_or(0);
            let run = durs.iter().skip(k).take_while(|&&x| x == d).count().max(1);
            if run > best.1 {
                best = (d, run);
            }
            k += run;
        }
        let frame_rate = if best.0 > 0 {
            ts / f64::from(best.0)
        } else if untrimmed_duration > 0.0 {
            n as f64 / untrimmed_duration
        } else {
            0.0
        };
        let vp = t.video();
        let (mut width, mut height) = vp.map_or((t.width >> 16, t.height >> 16), |v| (u32::from(v.width), u32::from(v.height)));
        if width == 0 || height == 0 {
            (width, height) = (t.width >> 16, t.height >> 16);
        }
        let pixel_aspect = vp.and_then(|v| v.pixel_aspect).filter(|&(h, v)| h > 0 && v > 0).map_or(1.0, |(h, v)| f64::from(h) / f64::from(v));
        let (codec, name, detail) = match t.codec() {
            Some(CodecConfig::Avc(c)) => {
                let (codec, detail) = avc_codec(c);
                (codec, "h264", detail)
            }
            Some(CodecConfig::ProRes { fourcc }) => {
                let f = fourcc.0;
                let flavour = match &f {
                    b"apco" => "422 Proxy",
                    b"apcs" => "422 LT",
                    b"apcn" => "422",
                    b"apch" => "422 HQ",
                    b"ap4h" => "4444",
                    b"ap4x" => "4444 XQ",
                    _ => "",
                };
                (Codec::ProRes, "prores", format!("Apple ProRes {flavour}"))
            }
            Some(CodecConfig::Jpeg { fourcc }) if &fourcc.0 != b"mjpb" => (Codec::Jpeg, "mjpeg", "Motion JPEG".to_string()),
            Some(other) => {
                let nm = other.name();
                (Codec::Unsupported(format!("{nm} pictures are not supported yet (H.264, ProRes and Motion JPEG are)")), nm, nm.to_ascii_uppercase())
            }
            None => (Codec::Unsupported("the video track has no sample description".into()), "unknown", "unknown".into()),
        };
        if u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(VideoError::Unsupported(format!("{width}x{height} is larger than SoundCraft decodes")));
        }
        let info = MovieInfo {
            width,
            height,
            pixel_aspect,
            duration,
            untrimmed_duration,
            frame_rate,
            frame_count: n,
            codec: name.to_string(),
            codec_detail: detail,
            decodable: !matches!(codec, Codec::Unsupported(_)),
            has_audio,
            quicktime: mp4.is_quicktime,
            first_picture: None,
        };
        Ok(Self::indexed(src, MovieIndex::Mp4(Box::new(mp4)), track, info, codec, order, times))
    }

    fn open_matroska(src: SharedSource) -> Result<Movie> {
        let file = matroska::open(&*src).map_err(|e| VideoError::Container(e.to_string()))?;
        if file.doc_type != "matroska" {
            return Err(VideoError::Unsupported("only Matroska carries supported EBML pictures".into()));
        }
        let populated = |t: &matroska::Track| t.kind == matroska::TrackKind::Video && !t.samples.is_empty();
        let track = file
            .tracks
            .iter()
            .position(|t| populated(t) && t.enabled && t.default)
            .or_else(|| file.tracks.iter().position(|t| populated(t) && t.enabled))
            .ok_or(VideoError::NoVideoTrack)?;
        let has_audio = file.tracks.iter().any(|t| t.kind == matroska::TrackKind::Audio && !t.samples.is_empty());
        let t = &file.tracks[track];
        let video = t.video.as_ref().ok_or_else(|| VideoError::Container("Matroska video track has no dimensions".into()))?;
        let (width, height) = (video.pixel_width, video.pixel_height);
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err(VideoError::Unsupported(format!("{width}x{height} is outside SoundCraft's supported picture size")));
        }
        if video.crop != (0, 0, 0, 0) || video.display_rotation() != Some(0) || video.flag_interlaced == 1 {
            return Err(VideoError::Unsupported("Matroska crop, projection or interlaced pictures are not supported".into()));
        }
        let (par_num, par_den) = video.pixel_aspect();
        let pixel_aspect = f64::from(par_num) / f64::from(par_den.max(1));
        let (codec, detail) = matroska_avc_codec(t)?;

        // Blocks are in decode order. Sort by presentation time for seeks and display,
        // retaining that original order for feeding the AVC decoder.
        if t.timebase.0 == 0 || t.timebase.1 == 0 {
            return Err(VideoError::Container("Matroska picture timebase is unavailable".into()));
        }
        let tick_seconds = t.timebase.0 as f64 / t.timebase.1 as f64;
        let frame_count = t.samples.len();
        let mut order: Vec<usize> = (0..frame_count).collect();
        order.sort_unstable_by_key(|&i| (t.samples[i].pts, i));
        let first_pts = t.samples[order[0]].pts;
        // Indexed PTS already incorporates CodecDelay. The shared audio import starts decoded
        // audio at the clip's insertion point, so this picture route handles only a common
        // unprimed origin. Reject staggered origins instead of placing a shifted Video clip.
        let origin = if has_audio {
            let co_started = file
                .tracks
                .iter()
                .filter(|a| a.kind == matroska::TrackKind::Audio && !a.samples.is_empty())
                .all(|a| a.timebase == t.timebase && a.samples[0].pts == first_pts && a.codec_delay_ns == 0);
            if !co_started || t.codec_delay_ns != 0 {
                return Err(VideoError::Unsupported(
                    "Matroska picture import requires audio and picture to start together without codec delay".into(),
                ));
            }
            first_pts
        } else {
            0
        };
        let times: Vec<f64> = order.iter().map(|&i| (i128::from(t.samples[i].pts) - i128::from(origin)) as f64 * tick_seconds).collect();
        let default_seconds = t.default_duration_ns.map(|ns| ns as f64 / 1e9).filter(|&d| d > 0.0);
        let sample_seconds = |i: usize| {
            let duration = t.samples[i].duration as f64 * tick_seconds;
            (duration > 0.0).then_some(duration)
        };
        let last_sample = order[frame_count - 1];
        let last_pts = times[frame_count - 1];
        let frame_seconds = default_seconds.or_else(|| {
            let mut intervals: Vec<f64> = times.windows(2).map(|pair| pair[1] - pair[0]).filter(|&d| d > 0.0).collect();
            let median = intervals.len() / 2;
            if intervals.is_empty() { sample_seconds(last_sample) } else { Some(*intervals.select_nth_unstable_by(median, f64::total_cmp).1) }
        });
        let last_end = last_pts + sample_seconds(last_sample).or(frame_seconds).unwrap_or(0.0);
        let duration = times.iter().zip(&order).filter_map(|(&pts, &i)| Some(pts + sample_seconds(i)?)).fold(last_end, f64::max);
        if !duration.is_finite() || duration <= 0.0 || duration <= last_pts {
            return Err(VideoError::Container("Matroska picture duration is unavailable".into()));
        }
        let frame_rate = frame_seconds.map_or(0.0, f64::recip);
        let info = MovieInfo {
            width,
            height,
            pixel_aspect,
            duration,
            untrimmed_duration: duration,
            frame_rate,
            frame_count,
            codec: "h264".into(),
            codec_detail: detail,
            decodable: true,
            has_audio,
            quicktime: false,
            first_picture: times.first().copied().filter(|&first| first > 0.0),
        };
        Ok(Self::indexed(src, MovieIndex::Matroska(Box::new(file)), track, info, codec, order, times))
    }

    fn indexed(src: SharedSource, index: MovieIndex, track: usize, info: MovieInfo, codec: Codec, order: Vec<usize>, times: Vec<f64>) -> Self {
        let mut rank = vec![0; order.len()];
        for (presentation, &sample) in order.iter().enumerate() {
            rank[sample] = presentation;
        }
        Self {
            src,
            index,
            track,
            info,
            codec,
            order,
            rank,
            times,
            h264: None,
            cache: Lru::new(12),
            thumbs: Lru::new(256),
            decoded: 0,
            #[cfg(test)]
            request_bytes_override: None,
        }
    }

    pub fn info(&self) -> &MovieInfo {
        &self.info
    }

    /// Frames kept decoded (full size). Thumbnails have their own cache.
    pub fn set_cache_frames(&mut self, n: usize) {
        self.cache.cap = n.clamp(1, 512);
    }

    /// The frame shown at `secs` (presentation index), or `None` before the first / after the
    /// last frame.
    pub fn frame_index_at(&self, secs: f64) -> Option<usize> {
        // A clip from an older version can run on to the untrimmed end: it keeps its last picture.
        if !secs.is_finite() || secs < 0.0 || secs >= self.info.untrimmed_duration {
            return None;
        }
        // Allow for rounding of `secs` computed from sample positions.
        let k = self.times.partition_point(|&t| t <= secs + SEEK_EPSILON);
        // A video-only Matroska stream can start after time zero without leading pictures.
        if matches!(self.index, MovieIndex::Matroska(_)) { k.checked_sub(1) } else { Some(k.saturating_sub(1)) }
    }

    /// Presentation time (seconds) of frame `index`.
    pub fn frame_time(&self, index: usize) -> Option<f64> {
        self.times.get(index).copied()
    }

    /// Decode the frame shown at `secs` (full size).
    pub fn frame_at(&mut self, secs: f64) -> Result<Arc<Frame>> {
        let i = self.frame_index_at(secs).ok_or(VideoError::OutOfRange)?;
        self.frame(i)
    }

    /// True if frame `index` is in the cache (no decoding needed).
    pub fn is_cached(&self, index: usize) -> bool {
        self.cache.contains(index)
    }

    /// Decode frame `index` (presentation order), using the cache and decoding forward from the
    /// previous keyframe when needed.
    pub fn frame(&mut self, index: usize) -> Result<Arc<Frame>> {
        if index >= self.order.len() {
            return Err(VideoError::OutOfRange);
        }
        if let Some(f) = self.cache.get(index) {
            return Ok(f);
        }
        let f = match &self.codec {
            Codec::Unsupported(why) => return Err(VideoError::Unsupported(why.clone())),
            Codec::ProRes | Codec::Jpeg => {
                let s = self.order.get(index).copied().ok_or(VideoError::OutOfRange)?;
                Arc::new(self.decode_intra(s, index, None)?)
            }
            Codec::H264 { .. } => self.decode_h264(index)?,
        };
        self.cache.put(index, Arc::clone(&f));
        Ok(f)
    }

    /// A small picture for the timeline at `secs`, at most `max_h` pixels high. For long-GOP
    /// codecs this is the keyframe at or before `secs` (cheap: one picture is decoded).
    pub fn thumbnail_at(&mut self, secs: f64, max_h: u32) -> Result<Arc<Frame>> {
        let i = self.frame_index_at(secs).ok_or(VideoError::OutOfRange)?;
        let max_h = max_h.clamp(4, 1080);
        let key = match self.codec {
            Codec::H264 { .. } => {
                let s = self.order.get(i).copied().ok_or(VideoError::OutOfRange)?;
                let k = self.sync_sample_before(s);
                self.rank.get(k).copied().unwrap_or(i)
            }
            _ => i,
        };
        if let Some(f) = self.thumbs.get((key, max_h)) {
            return Ok(f);
        }
        let w = (f64::from(max_h) * self.info.display_aspect()).round().clamp(1.0, 4096.0) as u32;
        let max_size = (w, max_h);
        let thumb = if let Some(f) = self.cache.get(key) {
            f.fit(w, max_h)
        } else {
            match &self.codec {
                Codec::Unsupported(why) => return Err(VideoError::Unsupported(why.clone())),
                Codec::H264 { avcc } => {
                    let avcc = avcc.clone();
                    let s = self.order.get(key).copied().ok_or(VideoError::OutOfRange)?;
                    self.decode_h264_single(&avcc, s, key, max_size)?
                }
                Codec::ProRes | Codec::Jpeg => {
                    let s = self.order.get(key).copied().ok_or(VideoError::OutOfRange)?;
                    self.decode_intra(s, key, Some(max_size))?
                }
            }
        };
        let t = Arc::new(thumb);
        self.thumbs.put((key, max_h), Arc::clone(&t));
        Ok(t)
    }

    /// `count` evenly spaced thumbnails across the movie (time, picture).
    pub fn thumbnails(&mut self, count: usize, max_h: u32) -> Vec<(f64, Result<Arc<Frame>>)> {
        let count = count.clamp(1, 1000);
        let d = self.info.duration;
        (0..count)
            .map(|k| {
                let t = d * k as f64 / count as f64;
                (t, self.thumbnail_at(t, max_h))
            })
            .collect()
    }

    fn sync_sample_before(&self, sample: usize) -> usize {
        match &self.index {
            MovieIndex::Mp4(file) => file.tracks.get(self.track).map_or(0, |t| t.sync_sample_before(sample)),
            MovieIndex::Matroska(file) => file.tracks.get(self.track).map_or(0, |t| t.sync_sample_before(sample)),
        }
    }

    /// Size the sample table declares for `sample` (0 when there is none).
    fn declared_size(&self, sample: usize) -> usize {
        match &self.index {
            MovieIndex::Mp4(file) => file.tracks.get(self.track).and_then(|t| t.samples.get(sample)).map_or(0, |s| s.size as usize),
            MovieIndex::Matroska(file) => {
                file.tracks.get(self.track).and_then(|t| t.sample_size(sample)).map_or(0, |size| usize::try_from(size).unwrap_or(usize::MAX))
            }
        }
    }

    fn read(&self, sample: usize) -> Result<Vec<u8>> {
        if self.declared_size(sample) > 256 << 20 {
            return Err(VideoError::Decode("sample larger than 256 MiB".into()));
        }
        match &self.index {
            MovieIndex::Mp4(file) => file.read_sample(&*self.src, self.track, sample).map_err(|e| VideoError::Container(e.to_string())),
            MovieIndex::Matroska(file) => file.read_sample(&*self.src, self.track, sample).map_err(|e| VideoError::Container(e.to_string())),
        }
    }

    fn decode_intra(&mut self, sample: usize, index: usize, max_size: Option<(u32, u32)>) -> Result<Frame> {
        let data = self.read(sample)?;
        let time = self.times.get(index).copied().unwrap_or(0.0);
        self.decoded += 1;
        match self.codec {
            Codec::ProRes => {
                let (hdr, ..) = crate::prores::FrameHeader::parse(&data).map_err(|e| VideoError::Decode(e.to_string()))?;
                let (w, h) = (u32::from(hdr.width), u32::from(hdr.height));
                if (w, h) != (self.info.width, self.info.height) {
                    return Err(VideoError::Decode(format!("{w}x{h} frame in a {}x{} track", self.info.width, self.info.height)));
                }
                let opts = crate::prores::DecodeOptions { bit_depth: Some(8), threads: false };
                let limits = crate::prores::DecodeLimits { max_pixels: MAX_PIXELS, max_frame_bytes: 512 * 1024 * 1024 };
                let f = crate::prores::decode_frame_with_limits(&data, &opts, &limits).map_err(|e| VideoError::Decode(e.to_string()))?;
                let (w, h) = (f.width as usize, f.height as usize);
                let cw = f.chroma_width() as usize;
                let cx = if cw < w { 2 } else { 1 };
                let m = Matrix::for_code(f.color.matrix, f.height, false);
                let narrow = |v: u16| v.min(255) as u8;
                if let Some((max_w, max_h)) = max_size {
                    let (width, height) = fit_size(f.width, f.height, max_w, max_h);
                    let rgba = scale_rgba_with(w, h, width as usize, height as usize, |x, y| {
                        let chroma = y * cw + x / cx;
                        let yy = f.y.get(y * w + x).copied().map_or(16, narrow);
                        let cb = f.cb.get(chroma).copied().map_or(128, narrow);
                        let cr = f.cr.get(chroma).copied().map_or(128, narrow);
                        m.rgba(yy, cb, cr)
                    });
                    return Ok(Frame { width, height, rgba, index, time });
                }
                let narrow_plane = |p: &[u16]| p.iter().copied().map(narrow).collect::<Vec<u8>>();
                let (y, u, v) = (narrow_plane(&f.y), narrow_plane(&f.cb), narrow_plane(&f.cr));
                let rgba = planar_to_rgba(&Planes { width: w, height: h, y: &y, y_stride: w, u: &u, v: &v, uv_stride: cw, cx, cy: 1 }, &m);
                Ok(Frame { width: f.width, height: f.height, rgba, index, time })
            }
            Codec::Jpeg => {
                // The frame's own size is checked from its header before a pixel is decoded: a frame may
                // differ from the track's size (as before), but not exceed `MAX_PIXELS`.
                let decoded = craft_video::mjpeg::Decoder::new().max_pixels(MAX_PIXELS).decode(&data).map_err(|e| match e {
                    craft_video::mjpeg::Error::Limit(_) => VideoError::Decode("picture too large".into()),
                    e => VideoError::Decode(e.to_string()),
                })?;
                let rgba = mjpeg_rgba(&decoded)?;
                let f = Frame { width: decoded.width, height: decoded.height, rgba, index, time };
                Ok(match max_size {
                    Some((w, h)) => f.fit(w, h),
                    None => f,
                })
            }
            _ => Err(VideoError::Unsupported("not an intra-frame codec".into())),
        }
    }

    fn h264_to_frame(&self, p: &crate::h264::Picture, index: usize, max_size: Option<(u32, u32)>) -> Frame {
        let m = Matrix::for_code(p.color.matrix, p.height, p.color.full_range);
        let planes = Planes {
            width: p.width as usize,
            height: p.height as usize,
            y: &p.y,
            y_stride: p.y_stride,
            u: &p.u,
            v: &p.v,
            uv_stride: p.uv_stride,
            cx: 2,
            cy: 2,
        };
        let (width, height, rgba) = match max_size {
            Some((max_w, max_h)) => {
                let (w, h) = fit_size(p.width, p.height, max_w, max_h);
                (w, h, scale_planar_to_rgba(&planes, &m, w as usize, h as usize))
            }
            None => (p.width, p.height, planar_to_rgba(&planes, &m)),
        };
        Frame { width, height, rgba, index, time: self.times.get(index).copied().unwrap_or(0.0) }
    }

    /// Decode one sample with a fresh decoder (keyframe thumbnails).
    fn decode_h264_single(&mut self, avcc: &[u8], sample: usize, index: usize, max_size: (u32, u32)) -> Result<Frame> {
        let mut dec = crate::h264::Decoder::from_avcc(avcc).map_err(|e| VideoError::Decode(e.to_string()))?;
        dec.set_max_picture_luma_samples(MAX_PIXELS);
        let data = self.read(sample)?;
        let mut pics = dec.decode(&data, index as i64).map_err(|e| VideoError::Decode(e.to_string()))?;
        pics.extend(dec.flush());
        self.decoded += 1;
        let p = pics.iter().find(|p| p.pts == index as i64).or(pics.first()).ok_or_else(|| VideoError::Decode("no picture decoded".into()))?;
        Ok(self.h264_to_frame(p, index, Some(max_size)))
    }

    /// Most sample bytes one frame request feeds the decoder (eight samples at the 256 MiB cap):
    /// a request decodes from the previous keyframe, and a sample table whose entries all name
    /// one large payload would otherwise read and parse it once per sample.
    const MAX_REQUEST_BYTES: usize = 2 << 30;
    /// Most samples one frame request feeds without a picture coming out: the reorder depth is
    /// at most 16, so a stream that produces nothing for this long will produce nothing.
    const MAX_SAMPLES_WITHOUT_PICTURE: usize = 256;
    /// The deepest reordering H.264 allows (`max_dec_frame_buffering`).
    const MAX_REORDER: usize = 16;

    /// The request budget: [`Self::MAX_REQUEST_BYTES`], or a smaller one a unit test sets.
    pub(crate) fn max_request_bytes(&self) -> usize {
        #[cfg(test)]
        if let Some(bytes) = self.request_bytes_override {
            return bytes;
        }
        Self::MAX_REQUEST_BYTES
    }

    fn decode_h264(&mut self, index: usize) -> Result<Arc<Frame>> {
        let Codec::H264 { avcc } = &self.codec else { return Err(VideoError::Unsupported("not H.264".into())) };
        let target = self.order.get(index).copied().ok_or(VideoError::OutOfRange)?;
        let key = self.sync_sample_before(target);
        let resume = self
            .h264
            .as_ref()
            .is_some_and(|st| st.ready.contains_key(&index) || (key < st.next && st.next != usize::MAX && st.last_out.is_none_or(|lo| lo < index)));
        if !resume {
            let mut dec = crate::h264::Decoder::from_avcc(avcc).map_err(|e| VideoError::Decode(e.to_string()))?;
            dec.set_max_picture_luma_samples(MAX_PIXELS);
            self.h264 = Some(H264State { dec, next: key, last_out: None, ready: std::collections::BTreeMap::new() });
        }
        let total = self.order.len();
        let mut last_err: Option<String> = None;
        let max_request_bytes = self.max_request_bytes();
        let (mut fed, mut without_picture) = (0usize, 0usize);
        // Bounded: each iteration feeds one sample, or flushes once at the end.
        for _ in 0..=total.saturating_add(1) {
            let Some(st) = self.h264.as_mut() else { break };
            st.ready.retain(|q, _| *q >= index);
            if let Some(p) = st.ready.remove(&index) {
                return Ok(Arc::new(self.h264_to_frame(&p, index, None)));
            }
            if st.next == usize::MAX {
                break;
            }
            let pics = if st.next < total {
                let s = st.next;
                st.next += 1;
                let pts = self.rank.get(s).copied().unwrap_or(0) as i64;
                // The declared size is checked before the read allocates it. An error leaves no decoder
                // behind that has stepped past this sample: the next request starts from its keyframe.
                if fed.saturating_add(self.declared_size(s)) > max_request_bytes {
                    self.h264 = None;
                    return Err(VideoError::Decode(format!("frame {index} needs more than {} MiB of samples", Self::MAX_REQUEST_BYTES >> 20)));
                }
                let data = match self.read(s) {
                    Ok(d) => d,
                    // an unreadable sample is skipped, as before, and counts as a sample without a picture: the
                    // request's byte and no-picture budgets bound the walk
                    Err(e) => {
                        last_err = Some(e.to_string());
                        without_picture += 1;
                        if without_picture > Self::MAX_SAMPLES_WITHOUT_PICTURE {
                            return Err(VideoError::Decode(format!(
                                "no picture in {} samples before frame {index}",
                                Self::MAX_SAMPLES_WITHOUT_PICTURE
                            )));
                        }
                        continue;
                    }
                };
                fed = fed.saturating_add(data.len());
                let Some(st) = self.h264.as_mut() else { break };
                match st.dec.decode(&data, pts) {
                    Ok(p) => p,
                    Err(e) => {
                        // Corrupt access unit: skip it (the decoder conceals what it can).
                        last_err = Some(e.to_string());
                        Vec::new()
                    }
                }
            } else {
                st.next = usize::MAX;
                st.dec.flush()
            };
            let Some(st) = self.h264.as_mut() else { break };
            without_picture = if pics.is_empty() { without_picture + 1 } else { 0 };
            if without_picture > Self::MAX_SAMPLES_WITHOUT_PICTURE {
                return Err(VideoError::Decode(format!("no picture in {} samples before frame {index}", Self::MAX_SAMPLES_WITHOUT_PICTURE)));
            }
            for p in pics {
                let q = usize::try_from(p.pts).unwrap_or(usize::MAX);
                st.last_out = Some(q);
                self.decoded += 1;
                if q >= index {
                    st.ready.insert(q, p);
                }
            }
            // Pictures waiting for a later request (bounded by the reorder depth in practice).
            while st.ready.len() > 32 {
                st.ready.pop_last();
            }
            // Pictures come out in presentation order. Once more later ones than the reorder depth are out, this one
            // was damaged and won't come: decoding on would only stop at the end of the movie.
            if !st.ready.contains_key(&index) && st.ready.len() > Self::MAX_REORDER {
                break;
            }
        }
        Err(VideoError::Decode(last_err.unwrap_or_else(|| format!("frame {index} was not produced"))))
    }
}

/// A decoded Motion JPEG picture as RGBA8: grey is spread over R, G and B, and 12-bit samples
/// (scaled to 16 bits by the decoder) keep their top 8 bits.
pub(crate) fn mjpeg_rgba(frame: &craft_video::mjpeg::Frame) -> Result<Vec<u8>> {
    let channels = usize::from(frame.channels);
    if channels != 1 && channels != 3 {
        return Err(VideoError::Decode(format!("{channels}-channel Motion JPEG picture")));
    }
    let samples: Vec<u8> = match &frame.samples {
        craft_video::mjpeg::Samples::U8(p) => p.clone(),
        craft_video::mjpeg::Samples::U16(p) => p.iter().map(|&v| (v >> 8) as u8).collect(),
    };
    Ok(samples
        .chunks_exact(channels)
        .flat_map(|px| match *px {
            [g] => [g, g, g, 255],
            [r, g, b] => [r, g, b, 255],
            _ => [0, 0, 0, 255],
        })
        .collect())
}
