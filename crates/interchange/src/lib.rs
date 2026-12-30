//! Reusable interchange plan -> SoundCraft session. No processes, UI, or filesystem access.
//! Readers supply rational seconds. Endpoints are rounded independently (nearest, ties away
//! from zero), so adjacent edits share exactly the same boundary without cumulative drift.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
pub mod aaf;

use serde::{Deserialize, Serialize};
use soundcraft_model::{ChannelFormat, Clip, ClipId, MAX_NAME_CHARS, Session, Source, SourceId, Track, TrackId, TrackKind};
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
    pub fn samples(self, hz: u32) -> Result<i64> {
        if self.0 < 0 || self.1 <= 0 {
            return Err(invalid("negative time or invalid denominator"));
        }
        let n = i128::from(self.0) * i128::from(hz);
        let d = i128::from(self.1);
        let v = (n + d / 2) / d;
        if v > i128::from(MAX_POSITION) {
            return Err(invalid("time exceeds SoundCraft limit"));
        }
        i64::try_from(v).map_err(|_| invalid("time overflow"))
    }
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
    pub key: String,
    pub name: String,
    pub path: String,
    pub channels: u16,
    /// The file's length at its own `sample_rate`, which can differ from the plan's: the caller
    /// then converts the audio.
    pub frames: u64,
    pub sample_rate: u32,
    /// A WAV that isn't there: `path` is where it is looked for, and the rest is what the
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
    s.timecode_start = plan.timecode_start.samples(sr.hz())?;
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
            return Err(invalid("only a WAV at a supported sample rate can be converted to the song's"));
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
        if ids.insert(m.key.as_str(), (id, frames, m.channels, converted)).is_some() {
            return Err(invalid("duplicate source key"));
        }
        s.sources.push(Source {
            id,
            name: m.name.clone(),
            path: m.path.clone(),
            channels: m.channels,
            frames,
            sample_rate: sr.hz(),
            format: if m.file_reference.is_some() { soundcraft_model::FileFormat::Mxf } else { soundcraft_model::FileFormat::Wav },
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
            if *converted && source_end == *frames as i64 + 1 {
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
            let clip = Clip::audio(ClipId(s.alloc()), &c.name, *source, offset, start, length);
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

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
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
                }],
            }],
        }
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
}
