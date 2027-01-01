//! Reusable interchange plan -> SoundCraft session. No processes, UI, or filesystem access.
//! Readers supply rational seconds. Endpoints are rounded independently (nearest, ties away
//! from zero), so adjacent edits share exactly the same boundary without cumulative drift. The
//! composition's start is rounded up, so it reads as its own timecode.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
pub mod aaf;
pub mod aaf_export;
pub mod dawproject;
pub mod level;

use serde::{Deserialize, Serialize};
use soundcraft_model::{ChannelFormat, Clip, ClipId, FileFormat, MAX_NAME_CHARS, Session, Source, SourceId, Track, TrackId, TrackKind};
use soundcraft_time::{FrameRate, MAX_POSITION, SampleRate};
use std::collections::HashMap;

#[derive(Debug, thiserror::Error)]
#[error("interchange: {0}")]
pub struct ImportError(pub String);
type Result<T> = std::result::Result<T, ImportError>;
fn invalid(s: &str) -> ImportError {
    ImportError(s.into())
}

/// Rational seconds [numerator, denominator]. Both must be nonnegative, denominator > 0.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Rational(pub i64, pub i64);
impl Rational {
    /// The sample nearest to this time.
    pub fn samples(self, hz: u32) -> Result<i64> {
        self.sample(hz, i128::from(self.1) / 2)
    }
    /// The first sample that is not before this time. For a composition's start, which is a frame:
    /// the nearest sample can still be in the frame before it (29.97 drop at 01:00:00;00), and
    /// [`FrameRate::samples_at_frame`] rounds a frame's start up too.
    pub fn first_sample(self, hz: u32) -> Result<i64> {
        self.sample(hz, i128::from(self.1) - 1)
    }
    /// This time in samples, rounded down after `round` is added to the numerator.
    fn sample(self, hz: u32, round: i128) -> Result<i64> {
        if self.0 < 0 || self.1 <= 0 {
            return Err(invalid("negative time or invalid denominator"));
        }
        sample(self.0.into(), self.1.into(), round, hz)
    }
}
/// `n / d` seconds in samples, rounded down after `round` is added to the numerator. None is negative, and `d` is not zero.
fn sample(n: i128, d: i128, round: i128, hz: u32) -> Result<i64> {
    let v = n.checked_mul(hz.into()).and_then(|n| n.checked_add(round)).and_then(|n| n.checked_div(d)).ok_or_else(|| invalid("time overflow"))?;
    if v > i128::from(MAX_POSITION) {
        return Err(invalid("time exceeds SoundCraft limit"));
    }
    i64::try_from(v).map_err(|_| invalid("time overflow"))
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub schema_version: u32,
    pub name: String,
    pub sample_rate: u32,
    pub timecode_start: Rational,
    pub frame_rate: Option<TimecodeRate>,
    pub sources: Vec<Media>,
    pub tracks: Vec<ImportTrack>,
    pub warnings: Vec<String>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimecodeRate {
    pub rate: Rational,
    pub drop: bool,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Media {
    /// The file package and source slot of an MXF recording, which is linked and may be offline.
    /// `path` is then only where to look first, and may be empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file_reference: Option<soundcraft_model::MediaIdentity>,
    /// Remember the header seen at preview. Older plans without this field use WAV for copied audio.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub aiff: bool,
    pub key: String,
    pub name: String,
    pub path: String,
    pub channels: u16,
    /// The file's length at its own `sample_rate`, which can differ from the plan's: the caller
    /// then converts the audio.
    pub frames: u64,
    pub sample_rate: u32,
    /// A linked PCM file that isn't there: `path` is where it is looked for, and the rest is what the
    /// interchange file says of it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub missing: bool,
}
impl Media {
    /// The length in frames once the audio is at `rate`, rounded to the nearest frame.
    pub fn frames_at(&self, rate: u32) -> Result<u64> {
        if self.sample_rate == rate {
            return Ok(self.frames);
        }
        let frames = i64::try_from(self.frames).map_err(|_| invalid("time overflow"))?;
        Ok(Rational(frames, i64::from(self.sample_rate)).samples(rate)?.unsigned_abs())
    }
    /// The file as a message names it. An MXF recording may have no path.
    fn label(&self) -> String {
        if self.path.is_empty() || self.path == self.name { self.name.clone() } else { format!("{} ({})", self.path, self.name) }
    }
}
impl Plan {
    /// Takes these sources (by key, with why) and their edits out of the plan and names each in the
    /// warnings. The other edits keep their places.
    pub fn leave_out(&mut self, out: &HashMap<String, String>) {
        let mut edits: HashMap<&str, usize> = HashMap::new();
        for t in &mut self.tracks {
            t.clips.retain(|c| match out.get_key_value(&c.source) {
                Some((key, _)) => {
                    *edits.entry(key).or_default() += 1;
                    false
                }
                None => true,
            });
        }
        self.sources.retain(|s| {
            let Some(why) = out.get(&s.key) else { return true };
            let edits = edits.get(s.key.as_str()).copied().unwrap_or(0);
            self.warnings.push(format!("Left out: {}: {why}; {edits} edit(s) skipped", s.label()));
            false
        });
    }

    /// Chooses the song's sample rate when its files have several, and leaves out the files that
    /// can't be converted to it. An AAF turnover doesn't state the rate. It is `session`, the rate
    /// of the session the song goes into, when a file has that; otherwise one at which every edit
    /// falls on a whole sample, where only some do; otherwise the one most files have (the first
    /// file's in a tie). MXF recordings are linked and can't be converted: the rate is then one of
    /// theirs, and those at another rate are left out.
    fn settle_rate(&mut self, session: Option<u32>) {
        let usable = |r: u32| SampleRate::new(r).is_ok();
        // Nobody has checked the rate of a file that isn't there: it counts only when none is.
        let known = self.sources.iter().any(|s| !s.missing);
        let linked = self.sources.iter().any(|s| s.file_reference.is_some() && usable(s.sample_rate));
        // Each rate with its first file's place and how many files have it.
        let mut votes: HashMap<u32, (usize, usize)> = HashMap::new();
        for (i, s) in
            self.sources.iter().enumerate().filter(|(_, s)| usable(s.sample_rate) && (!linked || s.file_reference.is_some()) && !(known && s.missing))
        {
            votes.entry(s.sample_rate).or_insert((i, 0)).1 += 1;
        }
        let edges: Vec<Rational> = self.tracks.iter().flat_map(|t| &t.clips).flat_map(|c| [c.start, c.end]).collect();
        let all_on = |n: i64, d: i64| edges.iter().all(|t| t.1 > 0 && i128::from(t.0) * i128::from(n) % (i128::from(t.1) * i128::from(d)) == 0);
        // Edits on video frames say nothing about the sample rate: at 24 fps a frame is a whole
        // number of samples at 48 kHz and not at 44.1 kHz, whatever the song's rate.
        let frames = FrameRate::ALL.into_iter().any(|r| {
            let (n, d) = r.rational();
            all_on(n, d)
        });
        let score = |(&rate, &(first, files)): (&u32, &(usize, usize))| {
            (session == Some(rate), !frames && all_on(rate.into(), 1), files, std::cmp::Reverse(first))
        };
        // With no usable rate at all, building the session refuses the first file's.
        let Some(rate) = votes.iter().max_by_key(|v| score(*v)).map(|(rate, _)| *rate) else { return };
        self.sample_rate = rate;
        let out = self.sources.iter().filter(|s| s.sample_rate != rate).filter_map(|s| {
            let from = s.sample_rate;
            let why = if s.file_reference.is_some() {
                format!("an MXF recording at {from} Hz can't be used in a song at {rate} Hz")
            } else if !usable(from) {
                format!("its sample rate, {from} Hz, isn't supported")
            } else {
                return None;
            };
            Some((s.key.clone(), why))
        });
        let out = out.collect();
        self.leave_out(&out);
    }

    /// After [`Plan::settle_rate`], omit linked WAV and AIFF files the host can't convert.
    /// This includes missing files that would prevent import if they returned.
    fn leave_out_unconverted(&mut self, converts: impl Fn(&Media, u32) -> bool) {
        let rate = self.sample_rate;
        let out = self.sources.iter().filter(|m| m.file_reference.is_none() && m.sample_rate != rate && !converts(m, rate));
        let out = out.map(|m| (m.key.clone(), "it is too long to convert".to_owned())).collect();
        self.leave_out(&out);
    }

    /// Gives each track the channels of the files its edits play, which have to agree. After the
    /// files that can't be used were left out, there or missing: they don't count. Edits of a file
    /// that isn't there stay only when it has the channels of those that are.
    fn settle_layouts(&mut self) -> Result<()> {
        let files: HashMap<&str, (bool, u16)> = self.sources.iter().map(|s| (s.key.as_str(), (s.missing, s.channels))).collect();
        for t in &mut self.tracks {
            let file = |c: &ImportClip| files.get(c.source.as_str()).copied();
            let Some((_, channels)) = t.clips.iter().filter_map(file).min_by_key(|(missing, _)| *missing) else { continue };
            if t.clips.iter().filter_map(file).any(|(missing, n)| !missing && n != channels) {
                return Err(ImportError(format!("Mixed channel layouts in track: {}", t.name)));
            }
            t.clips.retain(|c| file(c).is_none_or(|(_, n)| n == channels));
            t.channels = channels;
        }
        Ok(())
    }
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportTrack {
    pub name: String,
    pub channels: u16,
    pub clips: Vec<ImportClip>,
}
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportClip {
    pub name: String,
    pub source: String,
    pub start: Rational,
    pub end: Rational,
    pub offset: Rational,
    /// The clip's gain line, in order of time; empty for a clip at its source's level.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub level: Vec<LevelPoint>,
}
/// A point of a clip's gain line.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LevelPoint {
    /// Seconds from the clip's start.
    pub at: Rational,
    pub db: f32,
}
#[derive(Debug, Serialize)]
pub struct HandleReport {
    pub clip: String,
    pub before: i64,
    pub after: i64,
}
#[derive(Debug, Serialize)]
pub struct Report {
    pub warnings: Vec<String>,
    pub handles: Vec<HandleReport>,
}
pub struct Imported {
    pub session: Session,
    pub report: Report,
}

fn layout(channels: u16) -> Result<ChannelFormat> {
    match channels {
        1 => Ok(ChannelFormat::Mono),
        2 => Ok(ChannelFormat::Stereo),
        _ => Err(invalid("only mono/stereo supported")),
    }
}
fn name(s: &str) -> Result<()> {
    if s.is_empty() {
        return Err(invalid("name empty"));
    }
    Ok(())
}
/// Shortens `name` when it is longer than a session holds. Whether it was.
pub fn shorten_name(name: &mut String) -> bool {
    let long = name.chars().nth(MAX_NAME_CHARS).is_some();
    if long {
        soundcraft_model::truncate_chars(name, MAX_NAME_CHARS);
    }
    long
}
/// Says that `long` names are shortened, when there are any.
pub fn note_long_names(long: usize, warnings: &mut Vec<String>) {
    if long > 0 {
        warnings.push(format!("Names of more than {MAX_NAME_CHARS} characters are shortened ({long} occurrences)"));
    }
}
/// Shortens the names that are longer than a session holds, and says how many. The report's clips are the
/// session's, so they get the same names.
pub fn shorten_names(session: &mut Session, report: &mut Report) {
    let mut long = 0;
    let mut shorten = |name: &mut String| long += usize::from(shorten_name(name));
    shorten(&mut session.name);
    session.sources.iter_mut().for_each(|s| shorten(&mut s.name));
    for t in &mut session.tracks {
        shorten(&mut t.name);
        for p in &mut t.playlists {
            // It has its track's name, which is counted already.
            shorten_name(&mut p.name);
            p.clips.iter_mut().for_each(|c| shorten(&mut c.name));
        }
    }
    for h in &mut report.handles {
        shorten_name(&mut h.clip);
    }
    note_long_names(long, &mut report.warnings);
}
fn frame_rate(tc: &TimecodeRate) -> Result<FrameRate> {
    let Rational(n, d) = tc.rate;
    if n <= 0 || d <= 0 {
        return Err(invalid("invalid frame rate"));
    }
    FrameRate::ALL
        .into_iter()
        .find(|r| {
            let (rn, rd) = r.rational();
            i128::from(n) * i128::from(rd) == i128::from(rn) * i128::from(d) && r.is_drop() == tc.drop
        })
        .ok_or_else(|| invalid("unsupported frame rate/drop combination"))
}
/// Build transactionally. On any error no partial session is returned. The caller must verify
/// media bytes against the metadata before using the plan; see the CLI for a bounded probe.
pub fn build_session(plan: Plan) -> Result<Imported> {
    if plan.schema_version != 1 {
        return Err(invalid("unsupported interchange schema"));
    }
    if plan.sources.len() > 100_000 || plan.tracks.len() > 100_000 || plan.tracks.iter().map(|t| t.clips.len()).sum::<usize>() > 100_000 {
        return Err(invalid("too many sources/tracks/clips"));
    }
    name(&plan.name)?;
    let sr = SampleRate::new(plan.sample_rate).map_err(|e| ImportError(e.to_string()))?;
    let mut s = Session::new(&plan.name, sr);
    s.timecode_start = plan.timecode_start.first_sample(sr.hz())?;
    if let Some(tc) = &plan.frame_rate {
        s.frame_rate = frame_rate(tc)?;
    }
    let mut report = Report { warnings: plan.warnings.clone(), handles: Vec::new() };
    let mut ids = HashMap::new();
    for m in &plan.sources {
        name(&m.name)?;
        layout(m.channels)?;
        let converted = m.sample_rate != sr.hz();
        if converted && (m.file_reference.is_some() || SampleRate::new(m.sample_rate).is_err()) {
            return Err(invalid("only a WAV or AIFF at a supported sample rate can be converted to the song's"));
        }
        if m.frames == 0 || m.frames > MAX_POSITION as u64 || (m.path.is_empty() && m.file_reference.is_none()) {
            return Err(invalid("invalid media metadata"));
        }
        if converted && !m.missing {
            let (from, to) = (m.sample_rate, sr.hz());
            report.warnings.push(format!("Converted to the song's sample rate: {} is {from} Hz, the song {to} Hz", m.label()));
        }
        // A converted source is recorded as an ordinary import records one: at the session's rate.
        let frames = m.frames_at(sr.hz())?;
        let id = SourceId(s.alloc());
        if ids.insert(m.key.as_str(), (id, frames, m.channels, converted.then_some(m.sample_rate))).is_some() {
            return Err(invalid("duplicate source key"));
        }
        s.sources.push(Source {
            id,
            name: m.name.clone(),
            path: m.path.clone(),
            channels: m.channels,
            frames,
            sample_rate: sr.hz(),
            format: match (m.file_reference.is_some(), m.aiff) {
                (true, false) => FileFormat::Mxf,
                (false, true) => FileFormat::Aiff,
                (false, false) => FileFormat::Wav,
                (true, true) => return Err(invalid("an MXF recording cannot also be an AIFF")),
            },
            media_identity: m.file_reference.clone(),
            original_media_identity: None,
            reference: Default::default(),
            time_reference: 0,
            unsaved: false,
        });
    }
    for t in &plan.tracks {
        name(&t.name)?;
        let track_id = TrackId(s.alloc());
        // Construct directly: add_track intentionally renames duplicates, interchange must not.
        let mut track = Track::new(track_id, &t.name, TrackKind::Audio, layout(t.channels)?, s.next_track_color());
        let mut previous_end = 0;
        for c in &t.clips {
            name(&c.name)?;
            let (source, frames, channels, converted) = ids.get(c.source.as_str()).ok_or_else(|| invalid("unknown source key"))?;
            if *channels != t.channels {
                return Err(invalid("clip/track layout mismatch"));
            }
            let start = c.start.samples(sr.hz())?;
            let end = c.end.samples(sr.hz())?;
            let mut offset = c.offset.samples(sr.hz())?;
            if end <= start || start < previous_end {
                return Err(invalid("zero/negative duration or overlapping/out-of-order clips"));
            }
            let mut length = end - start;
            let mut source_end = offset.checked_add(length).ok_or_else(|| invalid("source window overflow"))?;
            // The edges, the offset and a converted source's length are each rounded to a sample,
            // so an edit up to the end of its file can end one sample past it.
            if converted.is_some() && source_end == *frames as i64 + 1 {
                if offset > 0 {
                    offset -= 1
                } else {
                    length -= 1
                }
                source_end -= 1;
            }
            if length == 0 {
                return Err(invalid("zero duration"));
            }
            if source_end > *frames as i64 {
                return Err(invalid("clip extends beyond source; refusing truncated handles"));
            }
            let mut clip = Clip::audio(ClipId(s.alloc()), &c.name, *source, offset, start, length);
            gain_line(&mut clip, &c.level, sr.hz(), end - start, *converted)?;
            track.playlist_mut().ok_or_else(|| invalid("missing playlist"))?.clips.push(clip);
            report.handles.push(HandleReport { clip: c.name.clone(), before: offset, after: *frames as i64 - source_end });
            previous_end = end;
        }
        s.tracks.push(track);
    }
    s.comments = "Imported by soundcraft-interchange schema v1; see accompanying import report for limitations.".into();
    shorten_names(&mut s, &mut report);
    Ok(Imported { session: s, report })
}

/// Give `clip` the gain line `level`. One level throughout is the clip's gain; a line that
/// changes is its gain envelope. The points of a recording `converted` from another rate were placed on its own
/// samples: at the song's rate two can land on one sample, or the last ones a little past the edit, which is `length` long.
fn gain_line(clip: &mut Clip, level: &[LevelPoint], hz: u32, length: i64, converted: Option<u32>) -> Result<()> {
    if level.len() > level::MAX_POINTS {
        return Err(invalid("clip level has more points than a gain line can have"));
    }
    // The edit's two ends were each rounded to a sample of the recording, which is up to one of its samples off in all, and
    // are again to one of the song, as the point itself is: one and a half of those.
    let past = converted.map_or(0, |from| (2 * i64::from(hz) + 3 * i64::from(from)) / (2 * i64::from(from)));
    let mut line: Vec<(i64, f32)> = Vec::with_capacity(level.len());
    for point in level {
        let mut at = point.at.samples(hz)?;
        if converted.is_some() {
            if at <= length.saturating_add(past) {
                at = at.min(clip.length);
            }
            if line.last().is_some_and(|(before, _)| *before == at) {
                // A step: its first point moves to the sample before, when that is free.
                let first = line.pop().filter(|_| at > 0 && line.last().is_none_or(|(before, _)| *before < at - 1));
                line.extend(first.map(|(_, db)| (at - 1, db)));
            }
        }
        if !(level::MIN_DB..=level::MAX_DB).contains(&point.db.into()) || at > clip.length || line.last().is_some_and(|(before, _)| at <= *before) {
            return Err(invalid("clip level outside the gain line's range, off the clip or out of order"));
        }
        line.push((at, point.db));
    }
    match one_level(level) {
        Some(db) => clip.gain_db = db,
        None => clip.gain_env = line,
    }
    Ok(())
}

/// The level of a line that is at one level throughout.
fn one_level(line: &[LevelPoint]) -> Option<f32> {
    let (first, rest) = line.split_first()?;
    rest.iter().all(|point| point.db == first.db).then_some(first.db)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use soundcraft_time::{TimeFormat, Timecode};
    fn plan() -> Plan {
        Plan {
            schema_version: 1,
            name: "Test".into(),
            sample_rate: 48000,
            timecode_start: Rational(3600, 1),
            frame_rate: Some(TimecodeRate { rate: Rational(25, 1), drop: false }),
            warnings: vec![],
            sources: vec![Media {
                file_reference: None,
                aiff: false,
                key: "s".into(),
                name: "src".into(),
                path: "a.wav".into(),
                channels: 1,
                frames: 480000,
                sample_rate: 48000,
                missing: false,
            }],
            tracks: vec![ImportTrack {
                name: "DX".into(),
                channels: 1,
                clips: vec![ImportClip {
                    name: "cut".into(),
                    source: "s".into(),
                    start: Rational(1, 1),
                    end: Rational(3, 1),
                    offset: Rational(2, 1),
                    level: vec![],
                }],
            }],
        }
    }
    #[test]
    fn a_wav_plan_keeps_the_old_shape_and_an_mxf_cannot_claim_both_containers() {
        let mut p = plan();
        p.sources[0].path = "renamed.aif".into();
        let wire = serde_json::to_value(&p).unwrap();
        assert!(wire["sources"][0].get("aiff").is_none());
        let built = build_session(serde_json::from_value(wire).unwrap()).unwrap();
        assert_eq!(built.session.sources[0].format, FileFormat::Wav);

        p.sources[0].aiff = true;
        p.sources[0].file_reference = Some(soundcraft_model::MediaIdentity::Mxf {
            file_package_umid: [1; 32],
            aaf_source_slot: None,
            mxf_track_id: None,
            material_package_umid: None,
        });
        assert!(build_session(p).is_err());
    }
    #[test]
    fn positions_offsets_handles_and_roundtrip() {
        let result = build_session(plan()).unwrap();
        let c = &result.session.tracks[0].clips()[0];
        assert_eq!((c.start, c.length, c.source_offset()), (48000, 96000, 96000));
        assert_eq!((result.report.handles[0].before, result.report.handles[0].after), (96000, 288000));
        assert_eq!(result.session.timecode_start, 172800000);
        let back = Session::from_json(&result.session.to_json().unwrap()).unwrap();
        assert_eq!(back.tracks[0].clips()[0], *c);
    }
    #[test]
    fn adjacent_fractional_frame_boundaries_never_drift() {
        for n in 1..10000 {
            let a = Rational(n * 1001, 24000).samples(48000).unwrap();
            let b = Rational((n + 1) * 1001, 24000).samples(48000).unwrap();
            assert_eq!(b - a, 2002);
        }
        assert_eq!(Rational(1, 96000).samples(48000).unwrap(), 1);
    }
    /// The start of an empty plan that starts at `start`, with its timecode there.
    fn start(hz: u32, rate: FrameRate, start: Rational) -> (i64, String) {
        let (n, d) = rate.rational();
        let frame_rate = Some(TimecodeRate { rate: Rational(n, d), drop: rate.is_drop() });
        let plan = Plan { sample_rate: hz, timecode_start: start, frame_rate, sources: vec![], tracks: vec![], ..plan() };
        let s = build_session(plan).unwrap().session;
        (s.timecode_start, s.format_position(0, TimeFormat::Timecode))
    }
    #[test]
    fn a_start_on_a_frame_keeps_its_timecode_at_every_rate() {
        for (hz, rate) in [44100, 48000, 96000].into_iter().flat_map(|hz| FrameRate::ALL.map(|rate| (hz, rate))) {
            let (n, d) = rate.rational();
            // Every whole hour, and eight seconds before the first one, where a leader starts.
            for tc in (0..24).map(|h| format!("{h:02}:00:00:00")).chain(["00:59:52:00".into()]) {
                let tc = Timecode::parse(&tc).unwrap();
                let want = (tc.to_samples(rate, SampleRate::new(hz).unwrap()), tc.format(rate));
                assert_eq!(start(hz, rate, Rational(tc.to_frames(rate) * d, n)), want, "{hz} Hz, {}", rate.label());
            }
        }
    }
    #[test]
    fn a_start_between_two_frames_is_not_moved_to_a_frame() {
        let at = 3600 * 48000 + 700;
        assert_eq!(start(48000, FrameRate::Fps25, Rational(at, 48000)).0, at);
    }
    #[test]
    fn fractional_sample_boundaries_use_absolute_endpoints() {
        let mut p = plan();
        p.sample_rate = 44100;
        p.sources[0].sample_rate = 44100;
        p.sources[0].frames = 4410000;
        p.tracks[0].clips = (0..1000)
            .map(|n| ImportClip {
                name: "frame".into(),
                source: "s".into(),
                start: Rational(n * 1001, 24000),
                end: Rational((n + 1) * 1001, 24000),
                offset: Rational(n * 1001, 24000),
                level: vec![],
            })
            .collect();
        let s = build_session(p).unwrap().session;
        let clips = s.tracks[0].clips();
        for pair in clips.windows(2) {
            assert_eq!(pair[0].end(), pair[1].start);
        }
        assert_eq!(clips[999].end(), 1839338);
        assert_eq!(clips.iter().map(|c| c.length).sum::<i64>(), 1839338);
    }
    #[test]
    fn invalid_windows_and_metadata_are_rejected() {
        let mut p = plan();
        p.tracks[0].clips[0].offset = Rational(9, 1);
        assert!(build_session(p).is_err());
        // A WAV at another rate is converted; a rate no session has isn't, and nor is an MXF recording.
        let mut p = plan();
        p.sources[0].sample_rate = 100;
        assert!(build_session(p).is_err());
        let mut p = plan();
        p.sources[0].sample_rate = 44100;
        p.sources[0].file_reference = Some(soundcraft_model::MediaIdentity::Mxf {
            file_package_umid: [1; 32],
            aaf_source_slot: None,
            mxf_track_id: None,
            material_package_umid: None,
        });
        assert!(build_session(p).is_err());
        assert!(Rational(1, 0).samples(48000).is_err());
        assert!(Rational(i64::MAX, 1).samples(48000).is_err());
        assert!(Rational(-1, 1).samples(48000).is_err());
    }
    /// Edits that run to the last sample of a file at another rate all come in, wherever they start:
    /// their edges are rounded one by one, and none goes past the file or loses more than a sample.
    #[test]
    fn an_edit_to_the_end_of_a_converted_file_fits_it() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (96_000, 44_100), (32_000, 48_000)] {
            for n in 1..400 {
                let mut p = plan();
                p.sample_rate = to;
                (p.sources[0].sample_rate, p.sources[0].frames) = (from, 30_000 + n as u64);
                let place = Rational(n * 1001, 30_000);
                // From `n` file samples in up to the end: `30_000` file samples.
                (p.tracks[0].clips[0].offset, p.tracks[0].clips[0].start) = (Rational(n, i64::from(from)), place);
                let length = i128::from(30_000 * place.1) + i128::from(place.0) * i128::from(from);
                p.tracks[0].clips[0].end = Rational(i64::try_from(length).unwrap(), i64::from(from) * place.1);
                let s = build_session(p).unwrap().session;
                let clip = &s.tracks[0].clips()[0];
                let exact = 30_000.0 * f64::from(to) / f64::from(from);
                assert!(clip.source_offset() + clip.length <= s.sources[0].frames as i64);
                assert!((clip.length as f64 - exact).abs() <= 1.0, "{from} to {to}, {n}: {}", clip.length);
            }
        }
    }
    /// A song of files at these rates, one edit each, all at `start`. `mxf` files are recordings.
    fn song(files: &[(u32, bool)], start: Rational, session: Option<u32>) -> Plan {
        let mut p = plan();
        (p.sources, p.tracks) = (Vec::new(), Vec::new());
        for (i, &(rate, mxf)) in files.iter().enumerate() {
            let Plan { mut sources, mut tracks, .. } = plan();
            let (mut source, mut track) = (sources.remove(0), tracks.remove(0));
            source.key = i.to_string();
            source.name = format!("File {i}");
            source.sample_rate = rate;
            let package = soundcraft_model::MediaIdentity::Mxf {
                file_package_umid: [1 + i as u8; 32],
                aaf_source_slot: None,
                mxf_track_id: None,
                material_package_umid: None,
            };
            source.file_reference = mxf.then_some(package);
            track.clips[0].source = source.key.clone();
            track.clips[0].start = start;
            p.sources.push(source);
            p.tracks.push(track);
        }
        p.settle_rate(session);
        p
    }
    #[test]
    fn a_song_of_several_rates_gets_the_one_its_edits_and_files_agree_on() {
        const START: Rational = Rational(1, 1);
        let rate = |files: &[(u32, bool)], start| song(files, start, None).sample_rate;
        assert_eq!(rate(&[(44_100, false), (48_000, false), (48_000, false)], START), 48_000, "most files");
        assert_eq!(rate(&[(44_100, false), (48_000, false)], START), 44_100, "the first in a tie");
        // An edit at a sample only 48 kHz has: that is the song's rate, however few files have it.
        assert_eq!(rate(&[(44_100, false), (44_100, false), (48_000, false)], Rational(48_001, 48_000)), 48_000);
        // Edits on 24 fps frames are whole samples at 48 kHz only, and don't make it the song's rate.
        assert_eq!(rate(&[(44_100, false), (44_100, false), (48_000, false)], Rational(25, 24)), 44_100);
        // The rate of the session it goes into, when a file has it.
        assert_eq!(song(&[(44_100, false), (44_100, false), (48_000, false)], START, Some(48_000)).sample_rate, 48_000);
        assert_eq!(song(&[(44_100, false), (44_100, false), (48_000, false)], START, Some(96_000)).sample_rate, 44_100);
        assert_eq!(rate(&[(100, false), (100, false), (48_000, false)], START), 48_000, "a rate no session has");

        let one = build_session(song(&[(48_000, false), (48_000, false)], START, None)).unwrap().report;
        assert!(one.warnings.is_empty(), "nothing to say of a song at one rate: {:?}", one.warnings);
        let p = song(&[(44_100, false), (48_000, false), (48_000, false), (100, false)], START, None);
        assert_eq!(p.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["File 0", "File 1", "File 2"]);
        assert_eq!(p.tracks.iter().map(|t| t.clips.len()).collect::<Vec<_>>(), [1, 1, 1, 0]);
        let warnings = build_session(p).unwrap().report.warnings;
        assert!(warnings.len() == 2 && warnings[0].contains("File 3") && warnings[1].contains("File 0"), "{warnings:?}");
    }
    /// MXF recordings are linked, so they aren't converted: the song has their rate, and a recording
    /// at another one is left out and named.
    #[test]
    fn a_song_with_mxf_recordings_gets_their_rate() {
        let p = song(&[(44_100, false), (44_100, false), (48_000, true), (48_000, true), (96_000, true)], Rational(1, 1), Some(44_100));
        assert_eq!(p.sample_rate, 48_000);
        assert_eq!(p.sources.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["File 0", "File 1", "File 2", "File 3"]);
        assert!(p.warnings.iter().any(|w| w.starts_with("Left out") && w.contains("File 4")), "{:?}", p.warnings);
        build_session(p).unwrap();
    }
    #[test]
    fn stereo_names_and_order_are_preserved() {
        let mut p = plan();
        p.sources[0].channels = 2;
        p.tracks[0].channels = 2;
        p.tracks.push(ImportTrack { name: "DX".into(), channels: 1, clips: vec![] });
        let s = build_session(p).unwrap().session;
        assert_eq!(s.tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), vec!["DX", "DX"]);
        assert_eq!(s.tracks[0].channels(), 2);
    }

    /// A plan's clip with the gain line `level` (seconds from its start as [n, d], dB), built.
    fn with_level(level: &[((i64, i64), f32)]) -> Result<Clip> {
        let mut p = plan();
        p.tracks[0].clips[0].level = level.iter().map(|&((n, d), db)| LevelPoint { at: Rational(n, d), db }).collect();
        Ok(build_session(p)?.session.tracks[0].clips()[0].clone())
    }

    #[test]
    fn a_clip_level_is_its_gain_when_flat_and_its_gain_line_when_not() {
        let flat = with_level(&[((0, 1), -6.0), ((2, 1), -6.0)]).unwrap();
        assert!(flat.gain_db == -6.0 && flat.gain_env.is_empty());
        let line = with_level(&[((0, 1), 0.0), ((1, 2), -12.0), ((2, 1), 3.0)]).unwrap();
        assert_eq!((line.gain_db, line.gain_env.as_slice()), (0.0, [(0, 0.0), (24000, -12.0), (96000, 3.0)].as_slice()));
    }

    /// Two points a sample apart in a 96 kHz recording are on one sample of a 48 kHz song. The song still comes in, and
    /// the level still steps where it did.
    #[test]
    fn the_gain_line_of_a_converted_recording_fits_the_songs_samples() {
        let point = |at: i64, db| LevelPoint { at: Rational(at, 96_000), db };
        let mut p = song(&[(48_000, false), (96_000, false)], Rational(1, 1), Some(48_000));
        p.tracks[1].clips[0].level = vec![point(0, 0.0), point(1, -3.0), point(47_999, 0.0), point(48_000, -6.0), point(96_000, -6.0)];
        let s = build_session(p).unwrap().session;
        assert_eq!(s.tracks[1].clips()[0].gain_env, [(0, 0.0), (1, -3.0), (23_999, 0.0), (24_000, -6.0), (48_000, -6.0)]);
    }

    /// A line that ends with its edit does so in the song too, wherever the edit's ends fall between the samples of the
    /// recording and of the song. One that goes on after it is still refused.
    #[test]
    fn a_gain_line_to_the_end_of_a_converted_edit_fits_it() {
        for (from, to) in [(44_100, 48_000), (48_000, 44_100), (96_000, 44_100), (32_000, 48_000), (32_000, 192_000)] {
            for n in 1..400 {
                let frame = |n: i64| Rational(n * 1001, 30_000);
                let mut p = plan();
                p.sample_rate = to;
                (p.sources[0].sample_rate, p.sources[0].frames) = (from, 480_000);
                let clip = &mut p.tracks[0].clips[0];
                (clip.start, clip.end, clip.offset) = (frame(n), frame(n + 11), Rational(0, 1));
                // As the AAF reader places it: on the recording's samples.
                let last = clip.end.samples(from).unwrap() - clip.start.samples(from).unwrap();
                let point = |at, db| LevelPoint { at: Rational(at, i64::from(from)), db };
                clip.level = vec![point(0, 0.0), point(last - 1, -3.0), point(last, -6.0)];
                let mut late = clip.level.clone();
                late[2] = point(last + 10, -6.0);
                let s = build_session(p).unwrap_or_else(|e| panic!("{from} to {to}, {n}: {e}")).session;
                let clip = &s.tracks[0].clips()[0];
                let (at, db) = *clip.gain_env.last().unwrap();
                assert!(at <= clip.length && db == -6.0, "{from} to {to}, {n}: {at} of {}", clip.length);
                let mut p = plan();
                p.sample_rate = to;
                (p.sources[0].sample_rate, p.sources[0].frames) = (from, 480_000);
                let clip = &mut p.tracks[0].clips[0];
                (clip.start, clip.end, clip.offset, clip.level) = (frame(n), frame(n + 11), Rational(0, 1), late);
                assert!(build_session(p).is_err(), "{from} to {to}, {n}: a line off the edit came in");
            }
        }
    }

    /// The channels of a track are those of the files that come in with it: one that is left out for its rate has no say.
    #[test]
    fn a_track_has_the_channels_of_its_usable_files() {
        let mut p = song(&[(48_000, false), (48_000, false)], Rational(1, 1), None);
        p.sources[1].channels = 2;
        let second = p.tracks.remove(1).clips;
        p.tracks[0].clips.splice(0..0, second);
        p.tracks[0].channels = 2;
        assert!(p.settle_layouts().is_err(), "mono and stereo on one track came in");
        p.sources[1].sample_rate = 100;
        p.settle_rate(None);
        p.settle_layouts().unwrap();
        assert_eq!((p.tracks[0].channels, p.tracks[0].clips.len()), (1, 1));
        build_session(p).unwrap();
    }

    #[test]
    fn a_clip_level_off_the_clip_out_of_order_or_out_of_range_is_refused() {
        // The clip is two seconds long.
        assert!(with_level(&[((0, 1), 0.0), ((3, 1), -6.0)]).is_err());
        assert!(with_level(&[((1, 1), 0.0), ((1, 2), -6.0)]).is_err());
        assert!(with_level(&[((1, 1), 0.0), ((1, 1), -6.0)]).is_err());
        assert!(with_level(&[((0, 1), 0.0), ((1, 1), 40.0)]).is_err());
        assert!(with_level(&[((0, 1), 0.0), ((1, 1), f32::NAN)]).is_err());
        // As many points as a gain line can have are taken, one more is not.
        let points = |n: i64| (0..n).map(|i| ((i, 1_000), if i % 2 == 0 { 0.0 } else { -6.0 })).collect::<Vec<_>>();
        assert!(with_level(&points(level::MAX_POINTS as i64)).is_ok());
        assert!(with_level(&points(level::MAX_POINTS as i64 + 1)).is_err());
    }
}
