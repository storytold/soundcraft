//! SoundCraft session -> `craft_aaf::model::Document`, written as AAF or OMF. No filesystem
//! access: the caller encodes each [`Media`] item and fills in the matching source's `path` or
//! `embedded` bytes.
//!
//! Audio is written as mono media, one track per track channel. Whatever the chosen format cannot
//! say is named in [`Export::notes`], never dropped without a word.

use craft_aaf::model::{CClip, CItem, CKind, CMarker, CTrack, CTransition, Composition, Document, Gain, MAX_TIME, Source, units_to_ticks};
use craft_aaf::time::{FrameRate, Tick};
use soundcraft_model::{Clip, ClipContent, ClipId, Fade, FadeShape, MarkerKind, Session, SourceId, Track, TrackId, TrackKind};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};

/// The file format an export is written in. Both take the same document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Aaf,
    /// OMF Interchange 2.0: no markers, and positions must fit in 32 bits.
    Omf,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Aaf => "AAF",
            Format::Omf => "OMF",
        }
    }
}

/// The audio of one mono essence. `Export::media[i]` belongs to `Export::document.sources[i]`.
#[derive(Debug, Clone, PartialEq)]
pub enum Media {
    /// One channel of a file in the session's audio pool.
    Pool { source: SourceId, channel: usize },
    /// A time-stretched clip, rendered for this export by [`Media::render`] when it is written,
    /// so building the document holds no rendered audio.
    Stretched {
        source: SourceId,
        channel: usize,
        /// The clip's source offset.
        offset: i64,
        /// Timeline samples of the clip cut from its head (before the timeline start).
        skip: i64,
        stretch: f64,
        frames: usize,
    },
}

impl Media {
    /// The samples of a [`Media::Stretched`] item, with the same linear interpolation the mixer
    /// plays; `None` for pool audio or audio that went offline.
    pub fn render(&self, session: &Session) -> Option<Vec<f32>> {
        let Media::Stretched { source, channel, offset, skip, stretch, frames } = *self else { return None };
        let samples = session.pool.get(source)?.buffer.channels.get(channel)?;
        let at = |i: i64| usize::try_from(i).ok().and_then(|i| samples.get(i)).copied().unwrap_or(0.0);
        let rendered = (0..frames)
            .map(|rel| {
                let f = offset as f64 + skip.saturating_add(i64::try_from(rel).unwrap_or(i64::MAX)) as f64 / stretch;
                let x = f.floor();
                let (a, b) = (at(x as i64), at((x as i64).saturating_add(1)));
                a + (b - a) * (f - x) as f32
            })
            .collect();
        Some(rendered)
    }
}

#[derive(Debug)]
pub struct Export {
    pub document: Document,
    pub media: Vec<Media>,
    /// What did not carry over, or carried over only approximately.
    pub notes: Vec<String>,
    /// Session tracks and clips exported. One stereo track is two AAF tracks, and overlapping
    /// clips add more, so these are not the document's counts.
    pub tracks: usize,
    pub clips: usize,
    pub markers: usize,
}

/// Notes grouped by reason, so a session with a thousand muted clips gives one line.
#[derive(Default)]
struct Notes(BTreeMap<&'static str, Vec<String>>);

impl Notes {
    fn add(&mut self, reason: &'static str, name: &str) {
        let names = self.0.entry(reason).or_default();
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }

    fn lines(self) -> Vec<String> {
        const SHOWN: usize = 5;
        self.0
            .into_iter()
            .map(|(reason, names)| {
                let mut line = format!("{reason}: {}", names.iter().take(SHOWN).cloned().collect::<Vec<_>>().join(", "));
                if names.len() > SHOWN {
                    line.push_str(&format!(" and {} more", names.len() - SHOWN));
                }
                line
            })
            .collect()
    }
}

/// A clip reduced to what one AAF track channel needs.
#[derive(Clone)]
struct Placed<'a> {
    clip: &'a Clip,
    start: i64,
    length: i64,
    /// First sample read from the media (for a stretched clip, the clip's source offset).
    offset: i64,
    /// Timeline samples cut from the head of a stretched clip; its source moves by `skip / stretch`.
    skip: i64,
    fade_in: i64,
    fade_out: i64,
    stretched: bool,
}

impl Placed<'_> {
    fn end(&self) -> i64 {
        self.start.saturating_add(self.length)
    }

    /// Whether `next` crossfades out of this clip: both fades cover exactly the overlap.
    fn crossfades_into(&self, next: &Placed<'_>) -> bool {
        let overlap = self.end().saturating_sub(next.start);
        // One AAF transition has one curve: fades of different shapes stay apart, on two lanes.
        overlap > 0
            && next.start > self.start
            && next.end() > self.end()
            && self.fade_out == overlap
            && next.fade_in == overlap
            && self.clip.fade_out.shape == next.clip.fade_in.shape
    }
}

struct Builder<'a> {
    session: &'a Session,
    format: Format,
    rate: i64,
    sources: Vec<Source>,
    media: Vec<Media>,
    by_channel: HashMap<(SourceId, usize), usize>,
    /// Stretched renders by clip and source channel: a mono clip on a stereo track is rendered once.
    rendered: HashMap<(ClipId, usize), usize>,
    notes: Notes,
    tracks: usize,
    clips: usize,
    /// Set when a time reached the writer's limit, where it would be moved.
    too_far: Cell<bool>,
}

impl<'a> Builder<'a> {
    fn ticks(&self, samples: i64) -> Tick {
        let ticks = units_to_ticks(samples, self.rate, 1);
        if ticks.0.abs() >= MAX_TIME.0 {
            self.too_far.set(true);
        }
        ticks
    }

    /// The recording's original time stamp (BWF time reference, samples since midnight) as
    /// timecode frames, or `None` for a file without one.
    fn start_tc(&mut self, source: SourceId, name: &str) -> Option<i64> {
        let reference = self.session.sources.iter().find(|s| s.id == source).map_or(0, |s| s.time_reference);
        if reference == 0 {
            return None;
        }
        let (num, den) = self.session.frame_rate.rational();
        let scale = i128::from(den.max(1)) * i128::from(self.rate);
        let units = i128::from(reference) * i128::from(num);
        if units % scale != 0 {
            self.notes.add("Original recording time stamps were rounded to the nearest timecode frame in the exported file", name);
        }
        i64::try_from((units + scale / 2) / scale).ok()
    }

    fn add_source(&mut self, key: String, name: String, frames: usize, media: Media, start_tc: Option<i64>) -> usize {
        self.sources.push(Source {
            key,
            name,
            kind: CKind::Sound,
            path: None,
            channel: None,
            channels: 1,
            file_channels: 1,
            width: 0,
            height: 0,
            frame_rate: frame_rate(self.session),
            sample_rate: self.session.sample_rate.hz(),
            bits: 24,
            length: self.ticks(i64::try_from(frames).unwrap_or(i64::MAX)),
            offset: Tick::ZERO,
            start_tc,
            tc_rate: frame_rate(self.session),
            embedded: None,
            markers: Vec::new(),
            nested: None,
        });
        self.media.push(media);
        self.sources.len() - 1
    }

    /// The clip as it can be placed, or `None` when it has no audio to write (and why is noted).
    fn place(&mut self, clip: &'a Clip) -> Option<Placed<'a>> {
        let ClipContent::Audio { source, offset } = clip.content else {
            self.notes.add("Clips that are not audio were left out", &clip.name);
            return None;
        };
        if clip.muted {
            self.notes.add("Muted clips were left out", &clip.name);
            return None;
        }
        let Some(frames) = self.session.pool.get(source).map(|a| i64::try_from(a.frames()).unwrap_or(i64::MAX)) else {
            self.notes.add("Clips whose audio is offline were left out", &clip.name);
            return None;
        };
        let stretched = clip.stretch.is_finite() && clip.stretch > 0.0 && (clip.stretch - 1.0).abs() >= 1e-9;
        let (mut start, mut length, mut offset, mut skip) = (clip.start, clip.length, offset, 0);
        if !stretched {
            // A clip may reach past its file, where it is silent; an AAF source clip may not.
            if offset < 0 {
                start = start.saturating_sub(offset);
                length = length.saturating_add(offset);
                offset = 0;
            }
            length = length.min(frames.saturating_sub(offset));
        }
        if start < 0 {
            if stretched {
                skip = start.saturating_neg();
            } else {
                offset = offset.saturating_sub(start);
            }
            length = length.saturating_add(start);
            start = 0;
        }
        if length <= 0 {
            self.notes.add("Clips with no audio inside their file were left out", &clip.name);
            return None;
        }
        // What was cut from either end takes its part of the fade along: a fade keeps its place on
        // the timeline instead of starting again over audible audio.
        let head = start.saturating_sub(clip.start);
        let tail = clip.start.saturating_add(clip.length).saturating_sub(start.saturating_add(length)).max(0);
        let wanted_in = clip.fade_in.len.max(0).saturating_sub(head).max(0);
        let wanted_out = clip.fade_out.len.max(0).saturating_sub(tail).max(0);
        if (head > 0 && wanted_in > 0) || (tail > 0 && wanted_out > 0) {
            self.notes.add("Fades cut by the file's end or the timeline start were shortened and now reach silence", &clip.name);
        }
        // A clip in AAF cannot have its fades overlap. When they would, the clip is shared between
        // them in proportion to their lengths, so neither fade is cut away for the other.
        let (fade_in, fade_out) = match wanted_in.checked_add(wanted_out) {
            Some(both) if both <= length => (wanted_in, wanted_out),
            _ => {
                let share = i128::from(wanted_in) * i128::from(length) / (i128::from(wanted_in) + i128::from(wanted_out));
                let fade_in = i64::try_from(share).unwrap_or(length).clamp(0, length);
                (fade_in, length - fade_in)
            }
        };
        if fade_in != wanted_in || fade_out != wanted_out {
            self.notes.add("Fades longer than their clip were shortened", &clip.name);
        }
        let bent = |f: Fade, len: i64| len > 0 && (f.curvature != 0.0 || !matches!(f.shape, FadeShape::Linear | FadeShape::EqualPower));
        if bent(clip.fade_in, fade_in) || bent(clip.fade_out, fade_out) {
            self.notes.add("Fade curves AAF and OMF cannot describe became plain dissolves", &clip.name);
        }
        // OMF has one dissolve; only SoundCraft's own reader sees the curve's name.
        let power = |f: Fade, len: i64| len > 0 && f.shape == FadeShape::EqualPower;
        if self.format == Format::Omf && (power(clip.fade_in, fade_in) || power(clip.fade_out, fade_out)) {
            self.notes.add("Equal-power fades are plain dissolves to other OMF readers", &clip.name);
        }
        let fx = format!("clip_fx.{}.", clip.id.0);
        if self.session.edit.values.keys().any(|k| k.starts_with(&fx)) {
            self.notes.add("Clip effects were not applied", &clip.name);
        }
        Some(Placed { clip, start, length, offset, skip, fade_in, fade_out, stretched })
    }

    /// The media index and the first sample to read for one channel of a placed clip.
    fn essence(&mut self, p: &Placed<'_>, channel: usize) -> Option<(usize, i64)> {
        let ClipContent::Audio { source, .. } = p.clip.content else { return None };
        let audio = self.session.pool.get(source)?;
        let count = audio.buffer.channels.len();
        // The mixer feeds a track channel from the source channel of the same index, wrapping.
        let channel = channel.checked_rem(count)?;
        let frames = audio.buffer.channels.get(channel)?.len();
        if p.stretched {
            self.notes.add(
                "Time-stretched clips were rendered into new audio, exactly the clip's length (no handles) and without the original time stamp",
                &p.clip.name,
            );
            if let Some(index) = self.rendered.get(&(p.clip.id, channel)) {
                return Some((*index, 0));
            }
            let frames = usize::try_from(p.length).ok()?;
            let media = Media::Stretched { source, channel, offset: p.offset, skip: p.skip, stretch: p.clip.stretch, frames };
            let name = suffixed(&p.clip.name, channel, count);
            let key = format!("rendered:{}:{channel}", p.clip.id.0);
            let index = self.add_source(key, name, frames, media, None);
            self.rendered.insert((p.clip.id, channel), index);
            return Some((index, 0));
        }
        if let Some(index) = self.by_channel.get(&(source, channel)) {
            return Some((*index, p.offset));
        }
        let name = self.session.sources.iter().find(|s| s.id == source).map_or(p.clip.name.as_str(), |s| s.name.as_str());
        let name = suffixed(name, channel, count);
        let start_tc = self.start_tc(source, &name);
        // Each channel is its own mono media item.
        let index = self.add_source(format!("source:{}:{channel}", source.0), name, frames, Media::Pool { source, channel }, start_tc);
        self.by_channel.insert((source, channel), index);
        Some((index, p.offset))
    }

    fn gain(&mut self, p: &Placed<'_>) -> Option<Gain> {
        let clip = p.clip;
        let linear = |db: f32| if db <= -144.0 { 0.0 } else { 10f64.powf(f64::from(db) / 20.0) };
        if clip.gain_env.is_empty() {
            return (clip.gain_db != 0.0).then(|| Gain::Constant(linear(clip.gain_db)));
        }
        self.notes.add("Clip gain lines are joined in amplitude rather than decibels", &clip.name);
        // Envelope offsets count from the clip start, which placing may have moved.
        let lead = p.start.saturating_sub(clip.start);
        let mut at: Vec<i64> = vec![0, p.length];
        at.extend(clip.gain_env.iter().map(|(t, _)| t.saturating_sub(lead)).filter(|t| *t > 0 && *t < p.length));
        at.sort_unstable();
        at.dedup();
        let points = at.into_iter().map(|t| (self.ticks(t), linear(clip.gain_db + clip.env_db_at(t.saturating_add(lead))))).collect();
        Some(Gain::Varying { linear: true, points })
    }

    /// The items of one AAF track: clips in order, none overlapping except as crossfades.
    fn lane(&mut self, lane: &[Placed<'_>], channel: usize) -> Vec<CItem> {
        let mut items = Vec::new();
        let mut cursor = 0i64;
        // Silence waiting to be written; a fade out and the next fade in share one filler.
        let mut filler = 0i64;
        let mut previous: Option<&Placed<'_>> = None;
        let mut rest = lane.iter().peekable();
        while let Some(p) = rest.next() {
            let Some((source, offset)) = self.essence(p, channel) else { continue };
            let transition = |b: &mut Self, len: i64, cut: i64, fade: Fade| {
                // The writer stores the curve in an ArtCraft tag; the AAF operation is a plain dissolve.
                if b.format == Format::Aaf {
                    b.notes.add("Fade curves are kept for ArtCraft apps; other apps may play their own default curve", &p.clip.name);
                }
                let effect = if fade.shape == FadeShape::EqualPower { "constant_power" } else { "linear" };
                CItem::Transition(CTransition { len: b.ticks(len), cut: b.ticks(cut), effect: effect.into() })
            };
            if previous.is_some_and(|q| q.crossfades_into(p)) {
                items.push(transition(self, p.fade_in, p.fade_in / 2, p.clip.fade_in));
            } else {
                // A fade from silence is a transition out of a filler, which it overlaps.
                filler = filler.saturating_add(p.start.saturating_sub(cursor)).saturating_add(p.fade_in);
                if filler > 0 {
                    items.push(CItem::Filler(self.ticks(filler)));
                }
                filler = 0;
                if p.fade_in > 0 {
                    items.push(transition(self, p.fade_in, 0, p.clip.fade_in));
                }
            }
            let gain = self.gain(p);
            items.push(CItem::Clip(CClip { len: self.ticks(p.length), source, start: self.ticks(offset), gain, name: p.clip.name.clone() }));
            cursor = p.end();
            if p.fade_out > 0 && !rest.peek().is_some_and(|next| p.crossfades_into(next)) {
                items.push(transition(self, p.fade_out, p.fade_out, p.clip.fade_out));
                filler = p.fade_out;
            }
            previous = Some(p);
        }
        if filler > 0 {
            items.push(CItem::Filler(self.ticks(filler)));
        }
        items
    }

    fn track(&mut self, track: &'a Track, out: &mut Vec<CTrack>) {
        if track.playlists.iter().enumerate().any(|(i, p)| i != track.active_playlist && !p.clips.is_empty()) {
            self.notes.add("Only the active playlist was exported", &track.name);
        }
        let mut clips: Vec<&Clip> = track.playlists.get(track.active_playlist).map(|p| p.clips.iter().collect()).unwrap_or_default();
        clips.sort_by_key(|c| (c.start, c.id.0));
        // An AAF track holds one sound at a time, but overlapping clips are all heard here: put
        // each on the first lane it fits.
        let mut lanes: Vec<Vec<Placed<'_>>> = Vec::new();
        for clip in clips {
            let Some(p) = self.place(clip) else { continue };
            let fits = |lane: &Vec<Placed<'_>>| lane.last().is_none_or(|last| last.end() <= p.start || last.crossfades_into(&p));
            match lanes.iter_mut().find(|lane| fits(lane)) {
                Some(lane) => lane.push(p),
                None => lanes.push(vec![p]),
            }
        }
        self.tracks += 1;
        self.clips += lanes.iter().map(Vec::len).sum::<usize>();
        if track.mixer.mute {
            // AAF has no track mute; the clips are delivered so the receiving editor can choose.
            self.notes.add("Muted tracks were exported unmuted", &track.name);
        }
        if lanes.len() > 1 {
            self.notes.add("Overlapping clips were spread over extra tracks", &track.name);
        }
        if lanes.is_empty() {
            lanes.push(Vec::new());
        }
        let channels = track.format.channels().max(1);
        for (n, lane) in lanes.iter().enumerate() {
            for channel in 0..channels {
                let mut name = suffixed(&track.name, channel, channels);
                if n > 0 {
                    name.push_str(&format!(" ({})", n + 1));
                }
                let items = self.lane(lane, channel);
                let number = u32::try_from(out.len()).unwrap_or(u32::MAX).saturating_add(1);
                out.push(CTrack { kind: CKind::Sound, name, number, channels: 1, items });
            }
        }
    }

    fn markers(&mut self, only: Option<&[TrackId]>) -> Vec<CMarker> {
        let session = self.session;
        let mut markers = Vec::new();
        for m in &session.markers {
            if self.format == Format::Omf {
                self.notes.add("OMF holds no markers, so these were left out", &m.name);
                continue;
            }
            let duration = match m.kind {
                MarkerKind::Marker => 0,
                MarkerKind::Selection => m.end.saturating_sub(m.start).max(0),
                MarkerKind::None => {
                    self.notes.add("Memory locations without a position were left out", &m.name);
                    continue;
                }
            };
            if m.color.is_some() {
                self.notes.add("Marker colours were left out", &m.name);
            }
            // A track marker belongs to its track: it goes out only with it.
            if let Some(track) = m.track
                && only.is_some_and(|ids| !ids.contains(&track))
            {
                self.notes.add("Track markers of tracks not exported were left out", &m.name);
                continue;
            }
            if m.track.is_some() {
                self.notes.add("Track markers were moved to the timeline", &m.name);
            }
            if m.start < 0 {
                // The AAF timeline starts at zero; a selection keeps its length, so its end moves too.
                self.notes.add("Markers before the timeline start were moved to the start", &m.name);
            }
            // The shared writer counts markers in timecode frames, not samples.
            let (num, den) = session.frame_rate.rational();
            let frame = i128::from(den.max(1)) * i128::from(self.rate);
            if [m.start.max(0), duration].iter().any(|&t| (i128::from(t) * i128::from(num)) % frame != 0) {
                self.notes.add("Markers were rounded to the nearest timecode frame", &m.name);
            }
            markers.push(CMarker {
                start: self.ticks(m.start.max(0)),
                duration: self.ticks(duration),
                name: m.name.clone(),
                comment: m.comments.clone(),
                color: None,
            });
        }
        markers
    }
}

/// `name` for one of `count` channels: unchanged for mono, `.L`/`.R` for stereo, else numbered.
fn suffixed(name: &str, channel: usize, count: usize) -> String {
    match (count, channel) {
        (0 | 1, _) => name.to_string(),
        (2, 0) => format!("{name}.L"),
        (2, _) => format!("{name}.R"),
        _ => format!("{name}.{}", channel + 1),
    }
}

fn frame_rate(session: &Session) -> FrameRate {
    let (num, den) = session.frame_rate.rational();
    FrameRate { num, den }
}

/// Map the session's audio tracks (all of them, or those in `only`), clips and markers onto a
/// composition for `format`. Refused when a clip or marker lies past what AAF model times can
/// hold (about 3.3 days), where the writer would move it.
pub fn build(session: &Session, only: Option<&[TrackId]>, format: Format) -> Result<Export, String> {
    let mut b = Builder {
        session,
        format,
        rate: i64::from(session.sample_rate.hz()).max(1),
        sources: Vec::new(),
        media: Vec::new(),
        by_channel: HashMap::new(),
        rendered: HashMap::new(),
        notes: Notes::default(),
        tracks: 0,
        clips: 0,
        too_far: Cell::new(false),
    };
    let mut tracks = Vec::new();
    for track in session.tracks.iter().filter(|t| only.is_none_or(|ids| ids.contains(&t.id))) {
        match track.kind {
            // Inactive tracks are not heard here, and AAF cannot mark a track inactive.
            TrackKind::Audio if track.inactive => b.notes.add("Inactive tracks were left out", &track.name),
            TrackKind::Audio => b.track(track, &mut tracks),
            TrackKind::Midi | TrackKind::Instrument | TrackKind::Video => b.notes.add("MIDI, instrument and video tracks were left out", &track.name),
            TrackKind::Aux | TrackKind::Master | TrackKind::Vca | TrackKind::Folder => {}
        }
    }
    let markers = b.markers(only);
    let rate = frame_rate(session);
    let (num, den) = session.frame_rate.rational();
    if b.too_far.get() {
        return Err(format!("the session reaches past what {} can place: move the clips or export other tracks", format.name()));
    }
    let start = i128::from(session.timecode_start.max(0));
    let scale = i128::from(den.max(1)) * i128::from(b.rate);
    let start_tc = i64::try_from((start * i128::from(num) + scale / 2) / scale).unwrap_or(0);
    let counts = (b.tracks, b.clips, markers.len());
    let composition = Composition {
        name: session.name.clone(),
        aaf_mob_id: None,
        rate,
        sample_rate: session.sample_rate.hz(),
        width: 0,
        height: 0,
        start_tc,
        drop: session.frame_rate.is_drop(),
        tracks,
        markers,
    };
    let mut notes = vec!["Mixer settings, plugins, sends, automation and the tempo map are not exported".to_string()];
    if session.timecode_start < 0 {
        // AAF readers differ on a start before zero; the clips keep their places from sample 0.
        notes.push(format!("The timeline starts before timecode 00:00:00:00; the {} starts at 00:00:00:00", format.name()));
    } else if (start * i128::from(num)) % scale != 0 {
        notes.push(
            "The session start was rounded to the nearest timecode frame, which moves every clip by less than half a frame against picture".into(),
        );
    }
    notes.extend(b.notes.lines());
    Ok(Export {
        document: Document { compositions: vec![composition], sources: b.sources, nested: Vec::new() },
        media: b.media,
        notes,
        tracks: counts.0,
        clips: counts.1,
        markers: counts.2,
    })
}

/// Serialise a built document with the shared writer: the file's bytes, and anything the writer
/// had to change.
pub fn write(document: &Document, format: Format, version: &str, platform: &str) -> Result<(Vec<u8>, Vec<String>), String> {
    let identity = craft_aaf::Identity { company: "ArtCraft", product: "SoundCraft", version, platform, product_id: *b"ArtCraftSoundCr1" };
    let mut report = craft_aaf::Report::default();
    let bytes = match format {
        Format::Aaf => {
            let options = craft_aaf::aaf::WriteOptions { identity, small_sectors: false };
            craft_aaf::aaf::write(document, &options, &mut report).map_err(|e| e.to_string())?
        }
        Format::Omf => craft_aaf::omf::write(document, &identity, &mut report).map_err(|e| e.to_string())?,
    };
    // A clamped position puts sound in the wrong place: refuse rather than write a wrong file.
    if format == Format::Omf && report.entries.iter().any(|e| e.message.contains("32-bit")) {
        return Err("the session is too long for OMF, which counts samples in 32 bits (about 12 hours at 48 kHz): export AAF instead".into());
    }
    // Sound is placed in whole samples. What either writer rounds is the length of its timecode
    // track, which says nothing about the audio, and markers, which `build` names itself.
    let changed = report.entries.into_iter().map(|e| e.message).filter(|m| !m.contains("not on whole")).collect();
    Ok((bytes, changed))
}
