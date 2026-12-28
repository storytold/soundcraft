//! File › Export › Selected Tracks as New AAF/OMF: audio tracks as an edit another program opens: their clips where they are,
//! with handles, clip gain, fades and crossfades, and the markers (AAF).
//!
//! A channel is a mono track with mono recordings, as every reader of these files takes them. Only the parts of the recordings
//! that are played are written, and what they need around them. A clip that doesn't play as recorded (stretched, with clip
//! effects) is written as it sounds, without handles. Volume, pan, inserts and sends stay in the session.

use crate::{Engine, EngineError, Result};
use craft_aaf::model::{CClip, CItem, CKind, CMarker, CTrack, CTransition, Composition, Document, Gain, Source};
use craft_aaf::{Identity, Report};
use craft_time::{FrameRate, Tick};
use soundcraft_mix::source_span;
use soundcraft_model::{Clip, ClipContent, FadeShape, Session, SourceId, Track, TrackId, TrackKind};
use soundcraft_time::{Range, Samples};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const ID: &str = "file.export_aaf";
/// The most audio stored in the file itself: these files hold no more than 2 GB, in readers that go so far.
const MOST_EMBEDDED: u64 = 3 << 29;
/// Bytes of a sample.
const BYTES: u64 = 3;

const IDENTITY: Identity<'static> = Identity {
    company: "Orion-Studio",
    product: "Orion-Studio",
    version: env!("CARGO_PKG_VERSION"),
    platform: std::env::consts::OS,
    product_id: *b"orion-studio-aaf",
};

fn bad(why: impl Into<String>) -> EngineError {
    EngineError::BadParams(ID.into(), why.into())
}

/// How to write the file.
#[derive(Debug, Clone, Copy)]
pub struct Options {
    /// The audio in the file, or as WAV files in a folder beside it.
    pub embed: bool,
    /// Seconds of recording kept around each clip.
    pub handles: f64,
    pub replace: bool,
}

/// What an export came to.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Exported {
    pub path: String,
    pub bytes: u64,
    /// Mono tracks written.
    pub tracks: usize,
    pub clips: usize,
    /// Clips written as they sound.
    pub rendered: usize,
    pub warnings: Vec<String>,
}

/// A part of a recording that is written.
struct Part {
    source: SourceId,
    range: Range,
    /// The first of its channels in [`Document::sources`]; the others follow.
    first: usize,
    channels: usize,
}

struct Export<'a> {
    s: &'a Session,
    rate: u32,
    parts: Vec<Part>,
    sources: Vec<Source>,
    /// The audio of each source, planar.
    audio: Vec<Vec<f32>>,
    /// Rendered clips: their first source and channels.
    rendered: HashMap<u64, (usize, usize)>,
    clips: usize,
}

/// Writes `tracks` of the session to `path`: an OMF file by that ending, else an AAF file.
pub fn export(e: &Engine, path: &Path, tracks: &[TrackId], options: Options) -> Result<Exported> {
    let s = e.session();
    let omf = path.extension().is_some_and(|x| x.eq_ignore_ascii_case("omf"));
    let chosen: Vec<&Track> = s.tracks.iter().filter(|t| tracks.contains(&t.id)).collect();
    let audio: Vec<&Track> = chosen.iter().copied().filter(|t| t.kind == TrackKind::Audio).collect();
    if audio.is_empty() {
        return Err(bad("select at least one audio track"));
    }
    crate::io::preflight_bounce_destination(e, path, options.replace)?;
    let mut warnings: Vec<String> =
        chosen.iter().filter(|t| t.kind != TrackKind::Audio).map(|t| format!("{}: only audio tracks are exported", t.name)).collect();
    let mut x = Export { s, rate: s.sample_rate.hz(), parts: Vec::new(), sources: Vec::new(), audio: Vec::new(), rendered: HashMap::new(), clips: 0 };
    x.gather(&audio, options.handles)?;
    let bytes = x.audio.iter().map(|c| c.len() as u64 * BYTES).sum::<u64>();
    if options.embed && bytes > MOST_EMBEDDED {
        return Err(bad("this is too much audio for one file: choose separate audio files"));
    }
    let mut written = Vec::new();
    if options.embed {
        for (source, audio) in x.sources.iter_mut().zip(&mut x.audio) {
            source.embedded = Some(pcm(&std::mem::take(audio)));
        }
    } else {
        written = x.write_beside(path, options.replace)?;
    }
    let mut out = Vec::new();
    for t in &audio {
        for c in 0..t.channels().max(1) {
            let number = u32::try_from(out.len() + 1).unwrap_or(u32::MAX);
            let name = if t.channels() > 1 { format!("{}.{}", t.name, t.format.channel_label(c)) } else { t.name.clone() };
            out.push(CTrack { kind: CKind::Sound, name, number, channels: 1, items: x.items(t, c) });
        }
    }
    let count = out.len();
    let mut doc = Document { compositions: vec![x.composition(out)], sources: std::mem::take(&mut x.sources), nested: Vec::new() };
    if omf {
        doc.compositions.iter_mut().for_each(|c| c.markers.clear());
        if !s.markers.is_empty() {
            warnings.push("OMF files hold no markers".into());
        }
    }
    let mut report = Report::default();
    let mut file = if omf {
        craft_aaf::omf::write(&doc, &IDENTITY, &mut report)
    } else {
        craft_aaf::aaf::write(&doc, &craft_aaf::aaf::WriteOptions { identity: IDENTITY, small_sectors: false }, &mut report)
    }
    .map_err(|err| EngineError::Io(err.to_string()))?;
    if !omf {
        mark_streams(&mut file);
    }
    warnings.extend(report.entries.into_iter().map(|r| r.message));
    if let Err(err) = crate::io::write_file_replacing(&path.to_string_lossy(), &file) {
        written.iter().for_each(|p| crate::io::remove_written(p));
        return Err(err);
    }
    Ok(Exported {
        path: path.to_string_lossy().into_owned(),
        bytes: file.len() as u64,
        tracks: count,
        clips: x.clips,
        rendered: x.rendered.len(),
        warnings,
    })
}

/// Names the byte order of the audio streams as unspecified, as the AAF toolkit does: some readers take no other mark.
fn mark_streams(file: &mut [u8]) {
    const NAME: &[u8] = b"D\0a\0t\0a\0-\x002\x007\x000\x002\0";
    let mut at = 1;
    while let Some(found) = file.get(at..).and_then(|rest| rest.windows(NAME.len()).position(|w| w == NAME)) {
        if let Some(mark @ b'L') = file.get_mut(at + found - 1) {
            *mark = b'U';
        }
        at += found + NAME.len();
    }
}

/// 24-bit samples.
fn pcm(audio: &[f32]) -> Vec<u8> {
    let sample = |x: &f32| {
        let v = (f64::from(*x) * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
        let [a, b, c, _] = v.to_le_bytes();
        [a, b, c]
    };
    audio.iter().flat_map(sample).collect()
}

/// Whether `clip` can be written as a part of its recording.
fn as_recorded(s: &Session, clip: &Clip) -> bool {
    clip.source().is_some_and(|c| s.pool.get(c).is_some()) && soundcraft_mix::plays_as_recorded(s, clip)
}

fn heard(t: &Track) -> impl Iterator<Item = &Clip> {
    t.clips().iter().filter(|c| !c.muted && c.length > 0 && matches!(c.content, ClipContent::Audio { .. }))
}

impl Export<'_> {
    fn ticks(&self, samples: Samples) -> Tick {
        Tick::from_units(samples, i64::from(self.rate))
    }

    /// Reads the parts of the recordings the clips of `tracks` play, and renders the clips that don't play as recorded.
    fn gather(&mut self, tracks: &[&Track], handles: f64) -> Result<()> {
        let s = self.s;
        let around = s.sample_rate.samples(handles.clamp(0.0, 600.0));
        let mut ranges: HashMap<SourceId, Vec<Range>> = HashMap::new();
        for c in tracks.iter().flat_map(|t| heard(t)).filter(|c| as_recorded(s, c)) {
            if let ClipContent::Audio { source, offset } = c.content {
                let end = s.pool.get(source).map_or(0, |a| i64::try_from(soundcraft_mix::source_frames(a)).unwrap_or(0));
                let range = Range::new((offset - around).max(0), (offset + c.length + around).min(end).max(offset + c.length));
                ranges.entry(source).or_default().push(range);
            }
        }
        // In the session's order, so that the same session gives the same file.
        for src in &s.sources {
            let Some(mut all) = ranges.remove(&src.id) else { continue };
            all.sort_unstable_by_key(|r| (r.start, r.end));
            let mut joined: Vec<Range> = Vec::new();
            for r in all {
                match joined.last_mut() {
                    Some(last) if r.start <= last.end => last.end = last.end.max(r.end),
                    _ => joined.push(r),
                }
            }
            for range in joined {
                self.read(src.id, &src.name, range)?;
            }
        }
        // With its gain in it, and without its fades: those are written as fades.
        let mut plain = None;
        for t in tracks {
            for c in heard(t).filter(|c| !as_recorded(s, c)) {
                if c.source().is_none_or(|src| s.pool.get(src).is_none()) {
                    return Err(EngineError::Io(format!("{}: its audio file is missing", c.name)));
                }
                let plain = plain.get_or_insert_with(|| {
                    let mut plain = s.clone();
                    let clips = plain.tracks.iter_mut().flat_map(|t| &mut t.playlists).flat_map(|p| &mut p.clips);
                    clips.for_each(|c| (c.fade_in.len, c.fade_out.len) = (0, 0));
                    plain
                });
                let audio = soundcraft_mix::render_one_clip(plain, t.id, c.id, c.range());
                let channels = audio.len();
                let first = self.add(&c.name, audio);
                self.rendered.insert(c.id.0, (first, channels));
            }
        }
        Ok(())
    }

    fn read(&mut self, id: SourceId, name: &str, range: Range) -> Result<()> {
        let Some(audio) = self.s.pool.get(id) else { return Ok(()) };
        let (start, len) = (usize::try_from(range.start).unwrap_or(0), usize::try_from(range.len()).unwrap_or(0));
        let mut channels = source_span(audio, start, len).map_err(EngineError::Io)?;
        channels.iter_mut().for_each(|c| c.resize(len, 0.0));
        let count = channels.len();
        let first = self.add(name, channels);
        self.parts.push(Part { source: id, range, first, channels: count });
        Ok(())
    }

    /// Adds a recording, a source for each channel; the first one's index.
    fn add(&mut self, name: &str, channels: Vec<Vec<f32>>) -> usize {
        let first = self.sources.len();
        let several = channels.len() > 1;
        for (c, audio) in channels.into_iter().enumerate() {
            let n = self.sources.len();
            self.sources.push(Source {
                key: format!("audio:{n}"),
                name: if several { format!("{name}.{}", c + 1) } else { name.to_owned() },
                kind: CKind::Sound,
                path: None,
                channel: None,
                channels: 1,
                file_channels: 1,
                width: 0,
                height: 0,
                frame_rate: self.frame_rate(),
                sample_rate: self.rate,
                bits: 24,
                length: self.ticks(i64::try_from(audio.len()).unwrap_or(0)),
                offset: Tick::ZERO,
                start_tc: None,
                tc_rate: self.frame_rate(),
                embedded: None,
                markers: Vec::new(),
                nested: None,
            });
            self.audio.push(audio);
        }
        first
    }

    /// Writes the recordings as WAV files into `<name> Audio Files` beside `path`. Their paths.
    fn write_beside(&mut self, path: &Path, replace: bool) -> Result<Vec<PathBuf>> {
        let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let folder = path.with_file_name(format!("{stem}{}", crate::io::AAF_AUDIO_FOLDER));
        let filled = crate::io::holds_files(&folder)?;
        if filled && !replace {
            return Err(EngineError::Io(format!("{}: {}", folder.display(), std::io::Error::from(std::io::ErrorKind::AlreadyExists))));
        }
        crate::io::make_dir(&folder)?;
        let format = craft_audio::encode_format_for("wav").ok_or_else(|| bad("WAV files can't be written"))?;
        let options = craft_audio::EncodeOptions::new(format).with_bit_depth(craft_audio::BitDepth::Int24).with_dither(false);
        let mut written = Vec::new();
        for (n, (source, audio)) in self.sources.iter_mut().zip(&mut self.audio).enumerate() {
            let file = folder.join(crate::io::with_ending(&format!("{:03}_{}", n + 1, crate::io::sanitize_name(&source.name)), ".wav"));
            let audio = craft_audio::AudioBuffer { sample_rate: self.rate, channels: vec![std::mem::take(audio)] };
            let bytes = craft_audio::encode(&audio, &options).map_err(|err| EngineError::Io(err.to_string()))?;
            crate::io::write_file_replacing(&file.to_string_lossy(), &bytes)?;
            source.path = Some(file.to_string_lossy().into_owned());
            written.push(file);
        }
        Ok(written)
    }

    fn frame_rate(&self) -> FrameRate {
        let (num, den) = self.s.frame_rate.rational();
        FrameRate::new(num, den)
    }

    fn composition(&self, tracks: Vec<CTrack>) -> Composition {
        let s = self.s;
        let markers = s.markers.iter().map(|m| CMarker {
            start: self.ticks(m.start.max(0)),
            duration: self.ticks((m.end - m.start).max(0)),
            name: m.name.clone(),
            comment: m.comments.clone(),
            color: None,
        });
        Composition {
            name: s.name.clone(),
            aaf_mob_id: None,
            rate: self.frame_rate(),
            sample_rate: self.rate,
            width: 1920,
            height: 1080,
            start_tc: s.frame_rate.frames_at(s.timecode_start.max(0), s.sample_rate),
            drop: s.frame_rate.is_drop(),
            tracks,
            markers: markers.collect(),
        }
    }

    /// Channel `c` of track `t`: its clips, what is between them, and the fades. A fade is a transition from or to nothing,
    /// over as much more of it: a transition lies over the end of what is before it and the start of what is after.
    fn items(&mut self, t: &Track, c: usize) -> Vec<CItem> {
        let mut clips: Vec<&Clip> = heard(t).filter(|c| c.end() > 0).collect();
        clips.sort_by_key(|c| (c.start, c.end()));
        let mut items = Vec::new();
        // Where the last clip ends, and how long it fades out there.
        let (mut end, mut out) = (0, 0);
        for clip in clips {
            if clip.end() <= end {
                continue;
            }
            let overlap = end - clip.start;
            if overlap > 0 && !items.is_empty() {
                items.push(self.transition(overlap, overlap / 2, clip.fade_in.shape));
            } else {
                let fade = clip.fade_in.len.clamp(0, clip.length);
                self.nothing(&mut items, out, clip.start.max(0) - end, fade);
                if fade > 0 {
                    items.push(self.transition(fade, 0, clip.fade_in.shape));
                }
            }
            items.push(self.clip(clip, c));
            self.clips += usize::from(c == 0);
            end = clip.end();
            out = clip.fade_out.len.clamp(0, clip.length);
        }
        self.nothing(&mut items, out, 0, 0);
        items
    }

    /// Ends the clip before with a fade of `out`, then leaves `gap`, and room for the next clip to fade in over `fade`.
    fn nothing(&self, items: &mut Vec<CItem>, out: Samples, gap: Samples, fade: Samples) {
        if out > 0 {
            items.push(self.transition(out, out, FadeShape::Linear));
        }
        if out + gap + fade > 0 {
            items.push(CItem::Filler(self.ticks(out + gap + fade)));
        }
    }

    fn transition(&self, len: Samples, cut: Samples, shape: FadeShape) -> CItem {
        let effect = if shape == FadeShape::EqualPower { "constant_power" } else { "constant_gain" };
        CItem::Transition(CTransition { len: self.ticks(len), cut: self.ticks(cut), effect: effect.into() })
    }

    fn clip(&self, clip: &Clip, c: usize) -> CItem {
        // One that begins before the session's start is cut there.
        let cut = (-clip.start).max(0);
        let (source, start, gain) = match (self.rendered.get(&clip.id.0), &clip.content) {
            (Some((first, channels)), _) => (first + c.min(channels.saturating_sub(1)), cut, None),
            (None, ClipContent::Audio { source, offset }) => {
                let holds = |p: &&Part| p.source == *source && p.range.start <= *offset && offset + clip.length <= p.range.end;
                let part = self.parts.iter().find(holds);
                let place = part.map_or((0, 0), |p| (p.first + c.min(p.channels.saturating_sub(1)), offset - p.range.start));
                (place.0, place.1 + cut, self.gain(clip, cut))
            }
            _ => (0, 0, None),
        };
        CItem::Clip(CClip { len: self.ticks(clip.length - cut), source, start: self.ticks(start), gain, name: clip.name.clone() })
    }

    /// The clip's gain and gain line, from `cut` on. The line is straight in dB: it gets a point for each dB, to stay so.
    fn gain(&self, clip: &Clip, cut: Samples) -> Option<Gain> {
        let amplitude = |db: f32| 10f64.powf(f64::from(db + clip.gain_db) / 20.0);
        if clip.gain_env.is_empty() {
            return (clip.gain_db.abs() > 1e-4).then(|| Gain::Constant(amplitude(0.0)));
        }
        let mut times = vec![cut, clip.length];
        for pair in clip.gain_env.windows(2) {
            if let [a, b] = pair {
                let steps = (f64::from((a.1 - b.1).abs()).ceil() as Samples).clamp(1, 200);
                times.extend((0..=steps).map(|i| a.0 + (b.0 - a.0) * i / steps));
            }
        }
        times.extend(clip.gain_env.iter().map(|(at, _)| *at));
        times.retain(|at| (cut..=clip.length).contains(at));
        times.sort_unstable();
        times.dedup();
        let points = times.into_iter().map(|at| (self.ticks(at - cut), amplitude(clip.env_db_at(at)))).collect();
        Some(Gain::Varying { linear: true, points })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use soundcraft_model::Fade;

    const RATE: usize = 48_000;

    /// "Song" at 25 frames: a stereo track with two clips over a crossfade and a third after a gap, one with fades at both
    /// ends, gain and a gain line; a mono track with a clip played at half speed; an instrument.
    fn session() -> (Engine, Vec<TrackId>) {
        let mut e = Engine::default();
        e.execute("setup.session", &json!({"frame_rate": "25"})).unwrap();
        let new = |e: &mut Engine, name: &str, kind: &str, format: &str| {
            TrackId(e.execute("track.new", &json!({"name": name, "kind": kind, "format": format})).unwrap()["tracks"][0].as_u64().unwrap())
        };
        let (gtr, vox, keys) =
            (new(&mut e, "Gtr", "audio", "stereo"), new(&mut e, "Vox", "audio", "mono"), new(&mut e, "Keys", "instrument", "stereo"));
        e.execute("markers.add", &json!({"name": "Verse", "at": 48_000})).unwrap();
        let s = e.session_mut();
        s.timecode_start = 3600 * RATE as i64;
        let ramp = |n: usize, k: f32| (0..n).map(|i| (i as f32 / RATE as f32 * 0.05 + k).fract() * 0.5).collect::<Vec<f32>>();
        let audio = |channels: Vec<Vec<f32>>| craft_audio::AudioBuffer { sample_rate: RATE as u32, channels };
        let two = crate::io::add_source(s, "Take", audio(vec![ramp(10 * RATE, 0.0), ramp(10 * RATE, 0.3)]), None, soundcraft_model::FileFormat::Wav);
        let one = crate::io::add_source(s, "Voice", audio(vec![ramp(4 * RATE, 0.1)]), None, soundcraft_model::FileFormat::Wav);
        let clip = |s: &mut Session, name: &str, source, offset, start, length| {
            let id = s.new_clip_id();
            Clip::audio(id, name, source, offset, start, length)
        };
        let mut a = clip(s, "A", two, 4_800, 0, 48_000);
        let mut b = clip(s, "B", two, 96_000, 43_200, 48_000);
        (a.fade_out, b.fade_in) = (Fade { len: 4_800, ..Default::default() }, Fade { len: 4_800, ..Default::default() });
        let mut c = clip(s, "C", two, 144_000, 120_000, 48_000);
        (c.fade_in.len, c.fade_out.len, c.gain_db) = (2_400, 9_600, -6.0);
        c.gain_env = vec![(0, 0.0), (24_000, 6.0), (48_000, 0.0)];
        let mut slow = clip(s, "Slow", one, 0, 24_000, 96_000);
        slow.stretch = 2.0;
        s.track_mut(gtr).unwrap().playlist_mut().unwrap().clips = vec![a, b, c];
        s.track_mut(vox).unwrap().playlist_mut().unwrap().clips = vec![slow];
        (e, vec![gtr, vox, keys])
    }

    fn written(e: &mut Engine, tracks: &[TrackId], name: &str, audio: &str) -> (tempfile::TempDir, PathBuf, serde_json::Value) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(name);
        let ids: Vec<u64> = tracks.iter().map(|t| t.0).collect();
        let done = e.execute("file.export_aaf", &json!({"path": path, "tracks": ids, "audio": audio, "handles": 0.5})).unwrap();
        (dir, path, done)
    }

    fn read(path: &Path) -> Document {
        let (bytes, mut report) = (std::fs::read(path).unwrap(), Report::default());
        if path.extension().unwrap() == "omf" { craft_aaf::omf::read(&bytes, &mut report) } else { craft_aaf::aaf::read(&bytes, &mut report) }
            .unwrap()
    }

    /// The samples `item` plays, as the session holds them.
    fn heard_in(doc: &Document, item: &CItem) -> Vec<f32> {
        let CItem::Clip(c) = item else { panic!("a clip") };
        let units = |t: Tick| usize::try_from(t.0 / (craft_time::TICKS_PER_SECOND / RATE as i64)).unwrap();
        let bytes = doc.sources[c.source].embedded.as_ref().unwrap();
        let sample = |i: usize| i32::from_le_bytes([0, bytes[i * 3], bytes[i * 3 + 1], bytes[i * 3 + 2]]) as f32 / 2_147_483_648.0;
        (units(c.start)..units(c.start) + units(c.len)).map(sample).collect()
    }

    #[test]
    fn an_edit_comes_back_from_both_formats_with_its_clips_fades_and_sound() {
        let (mut e, tracks) = session();
        for name in ["edit.aaf", "edit.omf"] {
            let (_dir, path, done) = written(&mut e, &tracks, name, "embedded");
            assert_eq!((done["tracks"].as_u64(), done["clips"].as_u64(), done["rendered"].as_u64()), (Some(3), Some(4), Some(1)), "{name}: {done}");
            assert!(done["warnings"].to_string().contains("Keys"), "{done}");
            if name == "edit.aaf" {
                let name = "UData-2702".encode_utf16().skip(1).flat_map(u16::to_le_bytes);
                let mark: Vec<u8> = std::iter::once(b'U').chain(name).collect();
                assert_eq!(std::fs::read(&path).unwrap().windows(mark.len()).filter(|w| *w == mark).count(), 3);
            }
            let doc = read(&path);
            let comp = &doc.compositions[0];
            let sound: Vec<&CTrack> = comp.tracks.iter().filter(|t| t.kind == CKind::Sound).collect();
            assert_eq!(sound.len(), 3, "{name}");
            let samples = |t: Tick| t.0 / (craft_time::TICKS_PER_SECOND / RATE as i64);
            let shape = |t: &CTrack| -> Vec<(char, i64)> {
                let kind = |i: &CItem| match i {
                    CItem::Clip(_) => 'c',
                    CItem::Filler(_) => '-',
                    CItem::Transition(_) => 'x',
                };
                t.items.iter().map(|i| (kind(i), samples(i.len()))).collect()
            };
            let left = [('c', 48_000), ('x', 4_800), ('c', 48_000), ('-', 28_800 + 2_400), ('x', 2_400), ('c', 48_000), ('x', 9_600), ('-', 9_600)];
            assert_eq!(shape(sound[0]), left, "{name}");
            assert_eq!(shape(sound[1]), left, "{name}: the right channel");
            assert_eq!(shape(sound[2]), [('-', 24_000), ('c', 96_000)], "{name}");
            let s = e.session();
            let take = &s.pool.get(s.sources[0].id).unwrap().buffer.channels;
            for (track, channel) in [(0, 0), (1, 1)] {
                let got = heard_in(&doc, &sound[track].items[2]);
                let same = got.iter().zip(&take[channel][96_000..]).all(|(a, b)| (a - b).abs() < 1e-6);
                assert!(got.len() == 48_000 && same, "{name}: channel {channel} of B");
            }
            let CItem::Clip(c) = &sound[0].items[5] else { panic!() };
            let Some(Gain::Varying { points, .. }) = &c.gain else { panic!("{name}: {:?}", c.gain) };
            let middle = points.iter().find(|(at, _)| samples(*at) == 24_000).unwrap().1;
            assert!((points[0].1 - 0.501).abs() < 1e-3 && (middle - 1.0).abs() < 1e-3, "{name}: {points:?}");
            assert_eq!(comp.start_tc, 90_000, "{name}: one hour at 25 frames");
            let markers: Vec<_> = comp.markers.iter().map(|m| (m.name.as_str(), samples(m.start))).collect();
            assert_eq!(markers, if name == "edit.aaf" { vec![("Verse", 48_000)] } else { vec![] }, "{name}");
            // Half a second around what is played, of ten.
            assert!(doc.sources.iter().all(|s| samples(s.length) <= 240_000), "{name}: only what is played, with its handles");
        }
    }

    /// With the audio beside it: the file opens in this program too.
    #[test]
    fn an_aaf_with_audio_files_beside_it_is_imported_again() {
        let (mut e, tracks) = session();
        let (dir, path, _) = written(&mut e, &tracks[..2], "edit.aaf", "files");
        let folder = dir.path().join("edit Audio Files");
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 3, "two channels of the part that is played, and the rendered clip");
        let ids: Vec<u64> = tracks[..2].iter().map(|t| t.0).collect();
        let again = json!({"path": path, "tracks": ids, "audio": "files"});
        assert!(e.execute("file.export_aaf", &again).is_err(), "nothing is replaced unasked");
        let mut other = Engine::default();
        let preview = other.execute("file.preview_aaf", &json!({"path": path, "media_dir": dir.path()})).unwrap();
        let params = json!({"plan": preview["plan"], "media_dir": dir.path(), "selected": [0, 1, 2]});
        other.execute("file.import_aaf", &params).unwrap();
        let t = other.session().tracks.iter().find(|t| t.name.starts_with("Gtr")).unwrap();
        // (the import cuts a crossfade in its middle)
        assert_eq!(t.clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), [(0, 45_600), (45_600, 45_600), (120_000, 48_000)]);
    }
}
