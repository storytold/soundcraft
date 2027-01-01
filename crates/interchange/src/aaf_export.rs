//! SoundCraft session -> `craft_aaf::model::Document`, written as AAF or OMF. No filesystem
//! access: the caller encodes each [`Media`] item and fills in the matching source's `path` or
//! `embedded` bytes.
//!
//! Audio is written as mono media, one track per track channel. Whatever the chosen format cannot
//! say is named in [`Export::notes`], never dropped without a word.

use craft_aaf::model::{CClip, CItem, CKind, CMarker, CTrack, CTransition, Composition, Document, Gain, MAX_TIME, Source, units_to_ticks};
use craft_aaf::time::{FrameRate, Tick};
use soundcraft_model::{Clip, ClipContent, ClipId, Fade, FadeShape, MarkerKind, Mixer, Session, SourceAudio, SourceId, Track, TrackId, TrackKind};
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Bound;

/// A gain line gets a point every this many decibels.
const GAIN_STEP_DB: f32 = 2.0;
/// More than the whole clip gain range needs, for a session with impossible gains.
const MAX_GAIN_STEPS: f32 = 200.0;

/// The file format an export is written in. Both take the same document.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Aaf,
    /// OMF Interchange 2.0: no markers, 32-bit positions and lists of at most 65,535 entries.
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
    /// A time-stretched clip, rendered for this export by the caller when it is written,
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

#[derive(Debug)]
pub struct Export {
    pub document: Document,
    pub media: Vec<Media>,
    /// What did not carry over, or carried over only approximately.
    pub notes: Vec<String>,
    /// The first of the notes: the tracks and clips that are not in the file at all.
    pub missing: Vec<String>,
    /// A further note when the audio is linked: the clips named otherwise than their recording.
    /// The file has their names, but importers, ours included, show the recording's.
    pub renamed: Vec<String>,
    /// The exported tracks with at least one clip in the file. The others are silence there too.
    pub heard: HashSet<TrackId>,
    /// Session tracks and clips exported. One stereo track is two AAF tracks, and overlapping
    /// clips add more, so these are not the document's counts.
    pub tracks: usize,
    pub clips: usize,
    pub markers: usize,
}

/// Notes grouped by reason, so a session with a thousand muted clips gives one line.
#[derive(Default)]
struct Notes(BTreeMap<&'static str, Names>);

/// Each name once, in the order they came.
#[derive(Default)]
struct Names {
    list: Vec<String>,
    seen: HashSet<String>,
}

impl Notes {
    fn add(&mut self, reason: &'static str, name: &str) {
        let names = self.0.entry(reason).or_default();
        if names.seen.insert(name.to_string()) {
            names.list.push(name.to_string());
        }
    }

    fn lines(self) -> Vec<String> {
        // Enough to name every track of a large song; a thousand clips still end in a count.
        const SHOWN: usize = 50;
        self.0
            .into_iter()
            .map(|(reason, Names { list: names, .. })| {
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
    source_frames: fn(&SourceAudio) -> usize,
    rate: i64,
    sources: Vec<Source>,
    media: Vec<Media>,
    by_channel: HashMap<(SourceId, usize), usize>,
    /// Stretched renders by clip and source channel: a mono clip on a stereo track is rendered once.
    rendered: HashMap<(ClipId, usize), usize>,
    notes: Notes,
    /// Notes on what is not in the file at all.
    missing: Notes,
    renamed: Notes,
    heard: HashSet<TrackId>,
    tracks: usize,
    clips: usize,
    /// Set when a time reached the format's limit, where the writer would move it.
    too_far: Cell<bool>,
}

impl<'a> Builder<'a> {
    fn ticks(&self, samples: i64) -> Tick {
        let ticks = units_to_ticks(samples, self.rate, 1);
        // OMF counts samples in 32 bits, and its writer clamps what does not fit.
        if ticks.0.abs() >= MAX_TIME.0 || (self.format == Format::Omf && i32::try_from(samples).is_err()) {
            self.too_far.set(true);
        }
        ticks
    }

    /// Flags an absolute timeline position past the writer's limit, also when each gap and
    /// length written to reach it fits on its own.
    fn reach(&self, at: i64) {
        let _ = self.ticks(at);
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
            self.missing.add("Clips that are not audio were left out", &clip.name);
            return None;
        };
        if clip.muted {
            self.missing.add("Muted clips were left out", &clip.name);
            return None;
        }
        let Some(frames) = self.session.pool.get(source).map(|a| i64::try_from((self.source_frames)(a)).unwrap_or(i64::MAX)) else {
            self.missing.add("Clips whose audio is offline were left out", &clip.name);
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
            self.missing.add("Clips with no audio inside their file were left out", &clip.name);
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
        let fx = format!("clip_fx.{}.", clip.id.0);
        let edit = &self.session.edit;
        if edit.values.range::<str, _>((Bound::Included(fx.as_str()), Bound::Unbounded)).next().is_some_and(|(k, _)| k.starts_with(&fx)) {
            let off = edit.flag(&format!("clip_fx.bypass.{}", clip.id.0));
            self.notes.add(if off { "Clip effects that are switched off were left out" } else { "Clip effects were not applied" }, &clip.name);
        }
        // The clips keep their places; these only matter when editing them again.
        if clip.group.is_some() {
            self.notes.add("Clip groups were taken apart", &clip.name);
        }
        if clip.loop_id.is_some() {
            self.notes.add("Clip loops became separate clips", &clip.name);
        }
        if clip.sync_point != 0 {
            self.notes.add("Sync points were left out", &clip.name);
        }
        if clip.edit_locked || clip.time_locked {
            self.notes.add("Clip locks were left out", &clip.name);
        }
        if clip.color.is_some() || clip.rating != 0 {
            self.notes.add("Clip colours and ratings were left out", &clip.name);
        }
        Some(Placed { clip, start, length, offset, skip, fade_in, fade_out, stretched })
    }

    fn source_name(&self, source: SourceId) -> Option<&'a str> {
        self.session.sources.iter().find(|s| s.id == source).map(|s| s.name.as_str())
    }

    /// The media index and the first sample to read for one channel of a placed clip.
    fn essence(&mut self, p: &Placed<'_>, channel: usize) -> Option<(usize, i64)> {
        let ClipContent::Audio { source, .. } = p.clip.content else { return None };
        let audio = self.session.pool.get(source)?;
        let count = audio.buffer.channels.len();
        // The mixer feeds a track channel from the source channel of the same index, wrapping.
        let channel = channel.checked_rem(count)?;
        let frames = (self.source_frames)(audio);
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
        if self.source_name(source).is_some_and(|name| name != p.clip.name) {
            self.renamed.add("Clip names can come back as their recording's name when the audio is in separate files", &p.clip.name);
        }
        if let Some(index) = self.by_channel.get(&(source, channel)) {
            return Some((*index, p.offset));
        }
        let name = self.source_name(source).unwrap_or(&p.clip.name);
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
        // Envelope offsets count from the clip start, which placing may have moved.
        let lead = p.start.saturating_sub(clip.start);
        let mut at: Vec<i64> = vec![0, p.length];
        at.extend(clip.gain_env.iter().map(|(t, _)| t.saturating_sub(lead)).filter(|t| *t > 0 && *t < p.length));
        at.sort_unstable();
        at.dedup();
        let db = |t: i64| clip.gain_db + clip.env_db_at(t.saturating_add(lead));
        // The line is straight in decibels, and AAF joins its points in amplitude: a point every
        // GAIN_STEP_DB between them keeps the two within 0.1 dB.
        let between: Vec<i64> = at
            .iter()
            .zip(at.iter().skip(1))
            .flat_map(|(&from, &to)| {
                let steps = ((db(to) - db(from)).abs() / GAIN_STEP_DB).ceil().min(MAX_GAIN_STEPS) as i64;
                (1..steps).map(move |n| from + (to - from).saturating_mul(n) / steps)
            })
            .collect();
        at.extend(between);
        at.sort_unstable();
        at.dedup();
        let points = at.into_iter().map(|t| (self.ticks(t), linear(db(t)))).collect();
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
                b.notes.add("Fade curves are kept for ArtCraft apps; other apps may play their own default curve", &p.clip.name);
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
            self.reach(cursor);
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
            self.missing.add("Only the active playlist was exported", &track.name);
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
        let vca = track.mixer.vca.and_then(|id| self.session.tracks.iter().find(|t| t.id.0 == id && t.kind == TrackKind::Vca && !t.inactive));
        if !lanes.is_empty() {
            self.heard.insert(track.id);
        }
        if !lanes.is_empty() && (track.mixer.mute || vca.is_some_and(|v| v.mixer.mute)) {
            // AAF has no track mute; the clips are delivered so the receiving editor can choose.
            self.notes.add("Muted tracks were exported unmuted", &track.name);
        }
        self.track_settings(track);
        if lanes.len() > 1 {
            self.notes.add("Overlapping clips were spread over extra tracks", &track.name);
        }
        if lanes.is_empty() {
            lanes.push(Vec::new());
        }
        let channels = track.format.channels().max(1);
        if channels > 1 {
            self.notes.add("Stereo and surround tracks became one mono track per channel; pan .L left and .R right", &track.name);
        }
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

    /// Name what a track is set to that its clips do not say.
    fn track_settings(&mut self, track: &Track) {
        let mixer = &track.mixer;
        let plain = Mixer::new(track.format);
        if mixer.volume_db != 0.0 || mixer.trim_db != 0.0 {
            self.notes.add("Volume and trim were left out", &track.name);
        }
        if mixer.pan != plain.pan || mixer.surround.is_some() {
            self.notes.add("Pan was left out", &track.name);
        }
        if mixer.phase_invert {
            self.notes.add("Inverted phase was left out", &track.name);
        }
        if mixer.vca.is_some() {
            self.notes.add("VCA links and VCA levels were left out", &track.name);
        }
        if mixer.output != plain.output {
            self.notes.add("Output routing was left out", &track.name);
        }
        if mixer.inserts.iter().flatten().next().is_some() {
            self.notes.add("Plugins were left out", &track.name);
        }
        if mixer.sends.iter().flatten().next().is_some() {
            self.notes.add("Sends were left out", &track.name);
        }
        if track.automation.iter().any(|lane| !lane.points.is_empty()) {
            self.notes.add("Automation was left out", &track.name);
        }
        if !track.comments.is_empty() {
            self.notes.add("Track comments were left out", &track.name);
        }
    }

    /// Name what belongs to the session or to several of its tracks. `whole` when no choice of
    /// tracks was made: only then is a recording on no track something the export dropped.
    fn session_settings(&mut self, included: &HashSet<TrackId>, whole: bool) {
        let session = self.session;
        for group in session.groups.iter().filter(|g| g.members.iter().any(|t| included.contains(t))) {
            self.notes.add("Track groups were left out", &group.name);
        }
        if !whole {
            return;
        }
        let used: HashSet<SourceId> = session
            .tracks
            .iter()
            .flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter()))
            .flat_map(|c| {
                // A clip stretched by Elastic Audio plays a rendered copy; its original stays in use behind it.
                let original = session.edit.values.get(&format!("elastic.{}.src", c.id.0)).map(|id| SourceId(*id as u64));
                let played = if let ClipContent::Audio { source, .. } = c.content { Some(source) } else { None };
                played.into_iter().chain(original)
            })
            .chain(session.tracks.iter().flat_map(|t| t.mixer.inserts.iter().flatten().chain(&t.instrument)).filter_map(|plugin| plugin.sample))
            .collect();
        for source in session.sources.iter().filter(|s| !used.contains(&s.id)) {
            self.missing.add("Recordings that are on no track were left out", &source.name);
        }
    }

    fn markers(&mut self, included: &HashSet<TrackId>) -> Vec<CMarker> {
        let session = self.session;
        let mut markers = Vec::new();
        for m in &session.markers {
            if self.format == Format::Omf && m.kind != MarkerKind::None {
                // A track marker of a track not exported is not missed, as in AAF.
                if m.track.is_none_or(|track| included.contains(&track)) {
                    self.missing.add("OMF holds no markers, so these were left out", &m.name);
                }
                continue;
            }
            let duration = match m.kind {
                MarkerKind::Marker => 0,
                MarkerKind::Selection => m.end.saturating_sub(m.start).max(0),
                MarkerKind::None => {
                    self.missing.add("Memory locations without a position were left out", &m.name);
                    continue;
                }
            };
            if m.color.is_some() {
                self.notes.add("Marker colours were left out", &m.name);
            }
            // A track marker belongs to its track: it goes out only with it.
            if let Some(track) = m.track
                && !included.contains(&track)
            {
                self.missing.add("Track markers of tracks not exported were left out", &m.name);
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
            self.reach(m.start.max(0).saturating_add(duration));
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

/// One note giving `names` after `reason`, for what only the caller can tell. `None` without names.
pub fn note<'a>(reason: &'static str, names: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut notes = Notes::default();
    names.for_each(|name| notes.add(reason, name));
    notes.lines().pop()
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
/// composition for `format`. Refused when a clip or marker lies past what the format's times can
/// hold (about 3.3 days in AAF, 2³¹ samples in OMF), where the writer would move it.
pub fn build(session: &Session, only: Option<&[TrackId]>, format: Format) -> Result<Export, String> {
    build_with_frames(session, only, format, SourceAudio::frames)
}

/// Refuse a document with more entries in a list than OMF can count. It counts them in 16 bits.
pub fn check_omf_lists(document: &Document) -> Result<(), String> {
    const MOST: usize = u16::MAX as usize;
    for track in document.compositions.iter().flat_map(|c| &c.tracks) {
        let points = |item: &CItem| matches!(item, CItem::Clip(CClip { gain: Some(Gain::Varying { points, .. }), .. }) if points.len() > MOST);
        if track.items.len() > MOST || track.items.iter().any(points) {
            return Err(format!("“{}” has more clips, gaps and fades than an OMF can list (65,535): export AAF instead", track.name));
        }
    }
    // Each recording is listed as a master and a file, and one with a time stamp as a tape too;
    // the composition is in the same list.
    let media = document.sources.iter().map(|s| 2 + usize::from(s.start_tc.is_some())).sum::<usize>();
    if media + document.compositions.len() > MOST {
        return Err("the session has more recordings than an OMF can list: export fewer tracks, or export AAF instead".into());
    }
    Ok(())
}

/// Map disk-backed recordings using their actual duration without loading samples.
pub fn build_with_frames(
    session: &Session,
    only: Option<&[TrackId]>,
    format: Format,
    source_frames: fn(&SourceAudio) -> usize,
) -> Result<Export, String> {
    let mut b = Builder {
        session,
        format,
        source_frames,
        rate: i64::from(session.sample_rate.hz()).max(1),
        sources: Vec::new(),
        media: Vec::new(),
        by_channel: HashMap::new(),
        rendered: HashMap::new(),
        notes: Notes::default(),
        missing: Notes::default(),
        renamed: Notes::default(),
        heard: HashSet::new(),
        tracks: 0,
        clips: 0,
        too_far: Cell::new(false),
    };
    let mut included = HashSet::new();
    let mut tracks = Vec::new();
    for track in session.tracks.iter().filter(|t| only.is_none_or(|ids| ids.contains(&t.id))) {
        match track.kind {
            // Inactive tracks are not heard here, and AAF cannot mark a track inactive.
            TrackKind::Audio if track.inactive => b.missing.add("Inactive tracks were left out", &track.name),
            TrackKind::Audio => {
                included.insert(track.id);
                b.track(track, &mut tracks)
            }
            TrackKind::Midi | TrackKind::Instrument | TrackKind::Video => {
                b.missing.add("MIDI, instrument and video tracks were left out", &track.name)
            }
            TrackKind::Aux | TrackKind::Master | TrackKind::Vca => b.missing.add("Aux, master and VCA tracks were left out", &track.name),
            TrackKind::Folder | TrackKind::BasicFolder => b.missing.add("Folder tracks were left out", &track.name),
        }
    }
    // An AAF sequence holds at least one segment: a track without clips is silence as long as the longest track.
    let length = |t: &CTrack| t.items.iter().fold(Tick::ZERO, |at, i| if let CItem::Transition(x) = i { at - x.len } else { at + i.len() });
    let longest = tracks.iter().map(length).max().unwrap_or(Tick::ZERO);
    for track in tracks.iter_mut().filter(|t| t.items.is_empty()) {
        track.items.push(CItem::Filler(longest));
    }
    let markers = b.markers(&included);
    b.session_settings(&included, only.is_none());
    let rate = frame_rate(session);
    let (num, den) = session.frame_rate.rational();
    if b.too_far.get() {
        return Err(match format {
            Format::Aaf => "the session reaches past what AAF can place (about 3.3 days): export a shorter range of tracks or move the clips".into(),
            Format::Omf => "the session, or a recording in it, is too long for OMF, which counts samples in 32 bits (about 12 hours at 48 kHz): export AAF instead".into(),
        });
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
    let mut notes = Vec::new();
    if session.tempo != Default::default() || !session.key_signatures.is_empty() {
        notes.push("The tempo map and key signatures were left out; clips and markers keep their places in time".to_string());
    }
    if !session.comments.is_empty() {
        notes.push("The session comments were left out".to_string());
    }
    if session.timecode_start < 0 {
        // AAF readers differ on a start before zero; the clips keep their places from sample 0.
        notes.push(format!("The timeline starts before timecode 00:00:00:00; the {} starts at 00:00:00:00", format.name()));
    } else if (start * i128::from(num)) % scale != 0 {
        notes.push(
            "The session start was rounded to the nearest timecode frame, which moves every clip by less than half a frame against picture".into(),
        );
    }
    let missing = b.missing.lines();
    notes.splice(0..0, missing.iter().cloned());
    notes.extend(b.notes.lines());
    let document = Document { compositions: vec![composition], sources: b.sources, nested: Vec::new() };
    if format == Format::Omf {
        check_omf_lists(&document)?;
    }
    Ok(Export {
        document,
        media: b.media,
        notes,
        missing,
        renamed: b.renamed.lines(),
        heard: b.heard,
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
        Format::Aaf => craft_aaf::aaf::write(document, &craft_aaf::aaf::WriteOptions { identity, small_sectors: false }, &mut report),
        Format::Omf => craft_aaf::omf::write(document, &identity, &mut report),
    }
    .map_err(|e| e.to_string())?;
    // Sound is placed in whole samples. What either writer rounds is the length of its timecode
    // track, which says nothing about the audio, and markers, which `build` names itself.
    let changed = report.entries.into_iter().map(|e| e.message).filter(|m| !m.contains("not on whole")).collect();
    Ok((bytes, changed))
}
