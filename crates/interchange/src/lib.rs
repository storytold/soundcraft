//! Reusable interchange plan -> SoundCraft session. No processes, UI, or filesystem access.
//! Readers supply rational seconds. Endpoints are rounded independently (nearest, ties away
//! from zero), so adjacent edits share exactly the same boundary without cumulative drift. The
//! composition's start is rounded up, so it reads as its own timecode.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
pub mod aaf;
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
#[derive(Debug, Serialize, Deserialize)]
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
    pub frames: u64,
    pub sample_rate: u32,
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
    let mut ids = HashMap::new();
    for m in &plan.sources {
        name(&m.name)?;
        layout(m.channels)?;
        if m.sample_rate != sr.hz() || m.frames == 0 || m.frames > MAX_POSITION as u64 || (m.path.is_empty() && m.file_reference.is_none()) {
            return Err(invalid("invalid media metadata or mixed sample rates (resampling unsupported)"));
        }
        let id = SourceId(s.alloc());
        if ids.insert(m.key.as_str(), (id, m.frames, m.channels)).is_some() {
            return Err(invalid("duplicate source key"));
        }
        s.sources.push(Source {
            id,
            name: m.name.clone(),
            path: m.path.clone(),
            channels: m.channels,
            frames: m.frames,
            sample_rate: m.sample_rate,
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
    let mut report = Report { warnings: plan.warnings.clone(), handles: Vec::new() };
    for t in &plan.tracks {
        name(&t.name)?;
        let track_id = TrackId(s.alloc());
        // Construct directly: add_track intentionally renames duplicates, interchange must not.
        let mut track = Track::new(track_id, &t.name, TrackKind::Audio, layout(t.channels)?, s.next_track_color());
        let mut previous_end = 0;
        for c in &t.clips {
            name(&c.name)?;
            let (source, frames, channels) = ids.get(c.source.as_str()).ok_or_else(|| invalid("unknown source key"))?;
            if *channels != t.channels {
                return Err(invalid("clip/track layout mismatch"));
            }
            let start = c.start.samples(sr.hz())?;
            let end = c.end.samples(sr.hz())?;
            let offset = c.offset.samples(sr.hz())?;
            if end <= start || start < previous_end {
                return Err(invalid("zero/negative duration or overlapping/out-of-order clips"));
            }
            let length = end - start;
            let source_end = offset.checked_add(length).ok_or_else(|| invalid("source window overflow"))?;
            if source_end > *frames as i64 {
                return Err(invalid("clip extends beyond source; refusing truncated handles"));
            }
            let mut clip = Clip::audio(ClipId(s.alloc()), &c.name, *source, offset, start, length);
            gain_line(&mut clip, &c.level, sr.hz())?;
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
/// changes is its gain envelope.
fn gain_line(clip: &mut Clip, level: &[LevelPoint], hz: u32) -> Result<()> {
    if level.len() > level::MAX_POINTS {
        return Err(invalid("clip level has more points than a gain line can have"));
    }
    let mut line: Vec<(i64, f32)> = Vec::with_capacity(level.len());
    for point in level {
        let at = point.at.samples(hz)?;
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
        let mut p = plan();
        p.sources[0].sample_rate = 44100;
        assert!(build_session(p).is_err());
        assert!(Rational(1, 0).samples(48000).is_err());
        assert!(Rational(i64::MAX, 1).samples(48000).is_err());
        assert!(Rational(-1, 1).samples(48000).is_err());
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
