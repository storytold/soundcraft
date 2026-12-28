//! File › Export › ADM Broadcast Wave: the mix as a bed, with the tracks marked Object beside it, each with its place in the
//! room (ITU-R BS.2076 metadata in a BS.2088 file). A renderer then plays it on whatever loudspeakers there are.
//!
//! The bed is the main mix without the object tracks. An object is what its track puts out behind its fader, before the pan,
//! which becomes its position; sends of object tracks (a reverb) stay in the bed.

use super::render::{FailedPlugin, MissingAudio, missing_audio, note_failed_plugins};
use super::{Out, preflight_bounce_destination};
use crate::{Engine, EngineError, Result};
use soundcraft_mix::{RangeRender, main_channels, place_in_room, strip_processing_format};
use soundcraft_model::{AutoParam, BusId, ChannelFormat, Route, Session, Speaker, Track, TrackKind};
use soundcraft_time::{Range, Samples};
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Channels in one file, bed included: what renderers for this format take.
const MAX_ADM_CHANNELS: usize = 128;
const BYTES: u64 = 3;
/// The tail of a track name in an object's name is cut here.
const NAME_CHARS: usize = 64;

/// Whether `track` is marked Object (the Object column of the Edit window).
pub fn is_object(s: &Session, track: &Track) -> bool {
    s.edit.flag(&format!("object.{}", track.id.0))
}

/// How many channels `t` has as an object; none for a track that can only be in the bed: one wider than stereo, or that
/// makes no sound of its own.
fn object_channels(s: &Session, t: &Track) -> Option<usize> {
    let sounds = t.kind.is_audio_path() && t.kind != TrackKind::Master && !t.inactive;
    let channels = strip_processing_format(t, main_channels(s)).channels();
    (sounds && (1..=2).contains(&channels)).then_some(channels)
}

struct Object {
    name: String,
    channels: usize,
    /// Where each channel is over time.
    path: Vec<Vec<Place>>,
}

/// Samples the place at the start is held for before the first move.
const FIRST_BLOCK: Samples = 64;

/// How far a move goes in one block, from side to side being 2.
const LONGEST_MOVE: f64 = 0.1;

/// The place reached at `until`, in samples from the start of the file, in a straight line from the one before.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Place {
    until: Samples,
    at: [f32; 4],
}

/// What an ADM export came to.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AdmDone {
    pub path: String,
    pub bytes: u64,
    pub bed_channels: usize,
    pub objects: usize,
    /// Tracks marked Object that are in the bed, as they are wider than stereo.
    pub in_bed: Vec<String>,
    pub failed_plugins: Vec<FailedPlugin>,
    pub missing_audio: Vec<MissingAudio>,
}

/// An export under way: [`AdmExport::step`] until it is done.
pub struct AdmExport {
    session: Arc<Session>,
    path: PathBuf,
    replace: bool,
    range: Range,
    render: RangeRender,
    out: Option<Out>,
    /// The main mix rendered and not written yet.
    bed: Vec<Vec<f32>>,
    objects: Vec<Object>,
    in_bed: Vec<String>,
    frames: usize,
    written: usize,
    /// Past the audio: `chna` and `axml`.
    tail: Vec<u8>,
    bytes: Vec<u8>,
    ended: bool,
    reads: Vec<(soundcraft_model::SourceId, u64)>,
}

const ID: &str = "file.export_adm";

fn bad(why: impl Into<String>) -> EngineError {
    EngineError::BadParams(ID.into(), why.into())
}

impl AdmExport {
    pub fn new(e: &Engine, path: &Path, range: Range, replace: bool) -> Result<AdmExport> {
        let s = e.session();
        if range.is_empty() || range.len() > s.sample_rate.samples(super::MAX_BOUNCE_SECS) {
            return Err(bad("the range is empty or longer than 4 hours"));
        }
        if soundcraft_mix::uses_hardware(s) {
            return Err(bad("RELAY plays through outboard hardware: bypass it, or bounce the mix in real time first"));
        }
        let format = s.main_format();
        if format.is_ambisonic() || format.speakers().len() != main_channels(s) {
            return Err(bad("the main output needs a loudspeaker format"));
        }
        preflight_bounce_destination(e, path, replace)?;
        let (session, busses, objects, in_bed) = apart(s, range);
        let channels = main_channels(s) + objects.iter().map(|o| o.channels).sum::<usize>();
        if channels > MAX_ADM_CHANNELS {
            return Err(bad(format!("{channels} channels are more than the {MAX_ADM_CHANNELS} such a file takes")));
        }
        let frames = usize::try_from(range.len()).unwrap_or(0);
        let hz = s.sample_rate.hz();
        let tail = tail(format, &objects, &s.name, frames, hz);
        let io = |err: std::io::Error| EngineError::Io(format!("{}: {err}", path.display()));
        let mut out = Out::create(path).map_err(io)?;
        out.write_all(&head(channels, hz, frames, tail.len())).map_err(io)?;
        let render = RangeRender::new(&session, None, range, 1024).with_layers(&session, &busses);
        let reads = soundcraft_mix::read_failures_by_source(&session);
        Ok(AdmExport {
            render,
            path: path.to_owned(),
            replace,
            range,
            out: Some(out),
            bed: vec![Vec::new(); main_channels(s)],
            objects,
            in_bed,
            frames,
            written: 0,
            tail,
            bytes: Vec::new(),
            ended: false,
            reads,
            session: Arc::new(session),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 0 to 1.
    pub fn progress(&self) -> f32 {
        self.written as f32 / self.frames.max(1) as f32
    }

    /// Renders while `more` says so. The result once the file is there.
    pub fn step(&mut self, mut more: impl FnMut() -> bool) -> Result<Option<AdmDone>> {
        while !self.ended {
            let Some((chunk, n)) = self.render.next_block(&self.session) else {
                self.ended = true;
                break;
            };
            for (bed, c) in self.bed.iter_mut().zip(chunk) {
                bed.extend_from_slice(c.get(..n).unwrap_or_default());
            }
            if soundcraft_mix::read_failures_since(&self.session, self.render.rendered(), &self.reads) > 0 {
                return Err(EngineError::Io(format!("{}: a streamed source could not be read", self.path.display())));
            }
            self.write_ready()?;
            if !more() {
                return Ok(None);
            }
        }
        self.finish().map(Some)
    }

    pub fn run(mut self) -> Result<AdmDone> {
        loop {
            if let Some(done) = self.step(|| true)? {
                return Ok(done);
            }
        }
    }

    /// Writes the frames every channel has by now.
    fn write_ready(&mut self) -> Result<()> {
        let mut n = self.frames - self.written;
        n = n.min(self.bed.first().map_or(0, Vec::len));
        for i in 0..self.objects.len() {
            n = n.min(self.render.layer(i).and_then(|l| l.first().map(Vec::len)).unwrap_or(0));
        }
        self.write(n)
    }

    fn write(&mut self, n: usize) -> Result<()> {
        if n == 0 {
            return Ok(());
        }
        let width = self.bed.len() + self.objects.iter().map(|o| o.channels).sum::<usize>();
        self.bytes.clear();
        self.bytes.resize(n * width * BYTES as usize, 0);
        let bytes = &mut self.bytes;
        let mut put = |c: usize, from: &mut Vec<f32>| {
            // (short only where the render ended early: silence)
            for (frame, x) in bytes.chunks_exact_mut(width * BYTES as usize).zip(from.iter()) {
                let v = (f64::from(*x) * 8_388_608.0).round().clamp(-8_388_608.0, 8_388_607.0) as i32;
                let [a, b, high, _] = v.to_le_bytes();
                if let Some(to) = frame.get_mut(c * BYTES as usize..(c + 1) * BYTES as usize) {
                    to.copy_from_slice(&[a, b, high]);
                }
            }
            from.drain(..n.min(from.len()));
        };
        let mut c = 0;
        for bed in &mut self.bed {
            put(c, bed);
            c += 1;
        }
        for (i, o) in self.objects.iter().enumerate() {
            for channel in self.render.layer(i).into_iter().flatten().take(o.channels) {
                put(c, channel);
                c += 1;
            }
        }
        let out = self.out.as_mut().ok_or_else(|| bad("the export is over"))?;
        out.write_all(&self.bytes).map_err(|err| EngineError::Io(format!("{}: {err}", self.path.display())))?;
        self.written += n;
        Ok(())
    }

    fn finish(&mut self) -> Result<AdmDone> {
        self.write_ready()?;
        self.write(self.frames - self.written)?;
        let mut out = self.out.take().ok_or_else(|| bad("the export is over"))?;
        out.write_all(&self.tail).map_err(|err| EngineError::Io(format!("{}: {err}", self.path.display())))?;
        let bytes = out.complete(&self.path, self.replace)?;
        let mut failed_plugins = Vec::new();
        note_failed_plugins(&mut failed_plugins, &self.session, &self.render.failed_plugins(&self.session));
        Ok(AdmDone {
            path: self.path.to_string_lossy().into_owned(),
            bytes,
            bed_channels: self.bed.len(),
            objects: self.objects.len(),
            in_bed: std::mem::take(&mut self.in_bed),
            failed_plugins,
            missing_audio: missing_audio(&self.session, &self.render.tracks_heard(&self.session), self.range),
        })
    }
}

/// The session with each object track on a bus of its own instead of its output, that bus, and the tracks marked Object that
/// can only be in the bed.
fn apart(s: &Session, range: Range) -> (Session, Vec<BusId>, Vec<Object>, Vec<String>) {
    let mut session = s.clone();
    let (mut busses, mut objects, mut in_bed) = (Vec::new(), Vec::new(), Vec::new());
    for t in s.tracks.iter().filter(|t| is_object(s, t)) {
        let Some(channels) = object_channels(s, t) else {
            if t.kind.is_audio_path() && !t.inactive {
                in_bed.push(t.name.clone());
            }
            continue;
        };
        let bus = session.add_bus(&format!("\u{1}object {}", t.id.0), ChannelFormat::Stereo);
        if let Some(own) = session.track_mut(t.id) {
            own.mixer.output = Route::Bus(bus);
            own.mixer.surround = None;
            // Each channel straight through: a lone one all on the first of the bus.
            let straight: &[f32] = if channels == 1 { &[-1.0] } else { &[-1.0, 1.0] };
            own.mixer.pan = if channels == 2 && own.channels() == 1 { vec![0.0] } else { straight.to_vec() };
            own.automation.retain(|l| !matches!(l.param, AutoParam::Pan(_)));
        }
        busses.push(bus);
        let path = (0..channels).map(|c| path_of(s, t, channels, c, range)).collect();
        objects.push(Object { name: t.name.chars().take(NAME_CHARS).collect(), channels, path });
    }
    (session, busses, objects, in_bed)
}

/// Where channel `c` of `t` is over `range`: a place at each point of its pan automation.
fn path_of(s: &Session, t: &Track, channels: usize, c: usize, range: Range) -> Vec<Place> {
    let reads = t.mixer.automation_mode.reads() && t.mixer.surround.is_none();
    let lanes = t.automation.iter().filter(|l| reads && matches!(l.param, AutoParam::Pan(_)));
    // Those of the track whose pan it follows move it too.
    let guide = soundcraft_mix::pan_guide(s, t).filter(|g| g.mixer.automation_mode.reads() && g.mixer.surround.is_none());
    let guided = guide.into_iter().flat_map(|g| &g.automation).filter(|l| matches!(l.param, AutoParam::Pan(_)));
    let mut times: Vec<Samples> =
        lanes.chain(guided).flat_map(|l| &l.points).map(|p| p.at).filter(|at| *at > range.start && *at < range.end).collect();
    times.sort_unstable();
    times.dedup();
    // A renderer goes in a straight line from the place of one block to that of the next, and holds the first: that one is
    // short, so that the first move begins with the file.
    let at = |x: Samples| place_in_room(s, t, channels, c, x);
    let first = times.first().copied().unwrap_or(range.end);
    let mut path = vec![Place { until: (first - range.start).min(FIRST_BLOCK), at: at(range.start) }];
    for to in waypoints(times, range.start, range.end, &at) {
        let place = Place { until: to - range.start, at: at(to.min(range.end - 1)) };
        match path.as_mut_slice() {
            // Still where it stood; a block that moves there is not made longer.
            [only] if only.at == place.at => only.until = place.until,
            [.., before, last] if before.at == last.at && last.at == place.at => last.until = place.until,
            [.., last] if last.until == place.until => *last = place,
            _ => path.push(place),
        }
    }
    path
}

/// The ends of the moves between `times` and `end`, long ones cut up: between two places renderers fade from the loudspeakers
/// of one to those of the other, and pass over those in between.
fn waypoints(times: Vec<Samples>, start: Samples, end: Samples, at: &impl Fn(Samples) -> [f32; 4]) -> Vec<Samples> {
    let (mut out, mut from) = (Vec::new(), start);
    for to in times.into_iter().chain([end]) {
        let far = f64::from((at(from)[0] - at(to.min(end - 1))[0]).abs());
        // (as if it was a little less, or rounding makes one step more of an even number)
        let steps = ((far - 1e-4) / LONGEST_MOVE).ceil() as Samples;
        out.extend((1..steps.min(to - from)).map(|i| from + (to - from) * i / steps));
        out.push(to);
        from = to;
    }
    out
}

/// The file up to its audio: `RIFF`, or `BW64` with the sizes in `ds64` past 4 GB.
fn head(channels: usize, hz: u32, frames: usize, tail: usize) -> Vec<u8> {
    let align = channels as u64 * BYTES;
    let data = frames as u64 * align;
    let fmt = {
        let mut f = Vec::new();
        f.extend(1_u16.to_le_bytes());
        f.extend(u16::try_from(channels).unwrap_or(u16::MAX).to_le_bytes());
        f.extend(hz.to_le_bytes());
        f.extend(u32::try_from(u64::from(hz) * align).unwrap_or(u32::MAX).to_le_bytes());
        f.extend(u16::try_from(align).unwrap_or(u16::MAX).to_le_bytes());
        f.extend(24_u16.to_le_bytes());
        f
    };
    // WAVE, ds64 or none, fmt and data with their heads, the padding of an odd length, and what follows.
    let rest = 4 + 8 + fmt.len() as u64 + 8 + data + data % 2 + tail as u64;
    let long = rest > u64::from(u32::MAX);
    let mut h = Vec::new();
    let small = |n: u64| if long { u32::MAX } else { u32::try_from(n).unwrap_or(u32::MAX) }.to_le_bytes();
    h.extend(if long { b"BW64" } else { b"RIFF" });
    h.extend(small(rest));
    h.extend(b"WAVE");
    if long {
        h.extend(b"ds64");
        h.extend(28_u32.to_le_bytes());
        h.extend((rest + 36).to_le_bytes());
        h.extend(data.to_le_bytes());
        h.extend((frames as u64).to_le_bytes());
        h.extend(0_u32.to_le_bytes());
    }
    h.extend(b"fmt ");
    h.extend(u32::try_from(fmt.len()).unwrap_or(16).to_le_bytes());
    h.extend(fmt);
    h.extend(b"data");
    h.extend(small(data));
    h
}

/// The chunks after the audio.
fn tail(format: ChannelFormat, objects: &[Object], title: &str, frames: usize, hz: u32) -> Vec<u8> {
    let (xml, tracks) = metadata(format, objects, title, frames, hz);
    let data = frames as u64 * tracks.len() as u64 * BYTES;
    let mut out = vec![0_u8; usize::from(data % 2 == 1)];
    let count = u16::try_from(tracks.len()).unwrap_or(u16::MAX);
    let mut chna = Vec::new();
    chna.extend(count.to_le_bytes());
    chna.extend(count.to_le_bytes());
    for (i, t) in tracks.iter().enumerate() {
        chna.extend(u16::try_from(i + 1).unwrap_or(u16::MAX).to_le_bytes());
        chna.extend(format!("ATU_{:08x}", i + 1).bytes());
        chna.extend(format!("AT_{}_01", t.channel).bytes());
        chna.extend(format!("AP_{}", t.pack).bytes());
        chna.push(0);
    }
    for (id, body) in [(b"chna", chna), (b"axml", xml.into_bytes())] {
        out.extend(id);
        out.extend(u32::try_from(body.len()).unwrap_or(u32::MAX).to_le_bytes());
        out.extend(&body);
        out.extend(std::iter::repeat_n(0, body.len() % 2));
    }
    out
}

/// A channel of the file: the ids of its format and of the pack it belongs to, without their prefixes.
struct FileTrack {
    channel: String,
    pack: String,
}

/// The label of a loudspeaker's place (ITU-R BS.2051), and where it is: azimuth to the left, elevation.
fn speaker_place(sp: Speaker) -> (String, f32, f32) {
    let (left, up) = (-sp.azimuth(), sp.elevation());
    if sp.is_lfe() {
        return ("LFE1".into(), 45.0, -30.0);
    }
    let sign = if left < 0.0 { '-' } else { '+' };
    (format!("{}{sign}{:03.0}", if up > 0.0 { 'U' } else { 'M' }, left.abs()), left, up)
}

/// "hh:mm:ss.zzzzz".
fn time(at: Samples, hz: u32) -> i64 {
    // In hundred-thousandths of a second, rounded once: a block begins where the one before it ends.
    let hz = i128::from(hz.max(1));
    i64::try_from((i128::from(at) * 100_000 + hz / 2) / hz).unwrap_or(0)
}

fn time_text(t: i64) -> String {
    let (seconds, part) = (t / 100_000, t % 100_000);
    format!("{:02}:{:02}:{:02}.{part:05}", seconds / 3600, seconds / 60 % 60, seconds % 60)
}

/// `text` for an attribute. What XML has no place for becomes a space.
fn escaped(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            c if c.is_control() || matches!(c, '\u{FFFE}' | '\u{FFFF}') => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

/// The `axml` document, and what each channel of the file is.
fn metadata(format: ChannelFormat, objects: &[Object], title: &str, frames: usize, hz: u32) -> (String, Vec<FileTrack>) {
    let end = Samples::try_from(frames).unwrap_or(Samples::MAX);
    let whole = time_text(time(end, hz));
    let title = escaped(title);
    let (mut top, mut packs, mut channels) = (String::new(), String::new(), String::new());
    let (mut list, mut tracks) = (String::new(), Vec::new());
    // (writing to a string can't fail)
    let mut object = |n: usize, name: &str, kind: (&str, &str), blocks: Vec<(String, String, String)>| {
        let (code, kind) = kind;
        let pack = format!("{code}{:04x}", 0x1000 + n);
        let _ = write!(list, "<audioObjectIDRef>AO_{:04x}</audioObjectIDRef>", 0x1000 + n);
        let _ = write!(
            top,
            r#"<audioObject audioObjectID="AO_{:04x}" audioObjectName="{name}" start="00:00:00.00000" duration="{whole}"><audioPackFormatIDRef>AP_{pack}</audioPackFormatIDRef>"#,
            0x1000 + n
        );
        let _ = write!(
            packs,
            r#"<audioPackFormat audioPackFormatID="AP_{pack}" audioPackFormatName="{name}" typeLabel="{code}" typeDefinition="{kind}">"#
        );
        for (channel, label, body) in blocks {
            let uid = tracks.len() + 1;
            let _ = write!(top, "<audioTrackUIDRef>ATU_{uid:08x}</audioTrackUIDRef>");
            let _ = write!(packs, "<audioChannelFormatIDRef>AC_{channel}</audioChannelFormatIDRef>");
            let _ = write!(
                channels,
                r#"<audioChannelFormat audioChannelFormatID="AC_{channel}" audioChannelFormatName="{label}" typeLabel="{code}" typeDefinition="{kind}">{body}</audioChannelFormat><audioStreamFormat audioStreamFormatID="AS_{channel}" audioStreamFormatName="PCM_{label}" formatLabel="0001" formatDefinition="PCM"><audioChannelFormatIDRef>AC_{channel}</audioChannelFormatIDRef><audioTrackFormatIDRef>AT_{channel}_01</audioTrackFormatIDRef></audioStreamFormat><audioTrackFormat audioTrackFormatID="AT_{channel}_01" audioTrackFormatName="PCM_{label}" formatLabel="0001" formatDefinition="PCM"><audioStreamFormatIDRef>AS_{channel}</audioStreamFormatIDRef></audioTrackFormat><audioTrackUID UID="ATU_{uid:08x}" sampleRate="{hz}" bitDepth="24"><audioTrackFormatIDRef>AT_{channel}_01</audioTrackFormatIDRef><audioPackFormatIDRef>AP_{pack}</audioPackFormatIDRef></audioTrackUID>"#
            );
            tracks.push(FileTrack { channel, pack: pack.clone() });
        }
        top.push_str("</audioObject>");
        packs.push_str("</audioPackFormat>");
    };
    let mono = [Speaker::C];
    let speakers = if format.channels() == 1 { &mono[..] } else { format.speakers() };
    let bed = speakers.iter().enumerate().map(|(i, sp)| {
        let channel = format!("0001{:04x}", 0x1001 + i);
        let (label, azimuth, elevation) = speaker_place(*sp);
        let low = if sp.is_lfe() { r#"<frequency typeDefinition="lowPass">120</frequency>"# } else { "" };
        let body = format!(
            r#"{low}<audioBlockFormat audioBlockFormatID="AB_{channel}_00000001"><speakerLabel>{label}</speakerLabel><position coordinate="azimuth">{azimuth:.1}</position><position coordinate="elevation">{elevation:.1}</position><position coordinate="distance">1.0</position></audioBlockFormat>"#
        );
        (channel, format!("Bed {}", sp.label()), body)
    });
    object(1, "Bed", ("0001", "DirectSpeakers"), bed.collect());
    let mut next = 0x1001;
    for (n, o) in objects.iter().enumerate() {
        let name = escaped(&o.name);
        let blocks = o.path.iter().enumerate().map(|(c, path)| {
            let channel = format!("0003{next:04x}");
            next += 1;
            let label = if o.channels == 1 { name.clone() } else { format!("{name} {}", ["L", "R"].get(c).unwrap_or(&"")) };
            (channel.clone(), label, moves(&channel, path, hz))
        });
        object(n + 2, &name, ("0003", "Objects"), blocks.collect());
    }
    let xml = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><ebuCoreMain xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns="urn:ebu:metadata-schema:ebuCore_2014" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance" schema="EBU_CORE_20140201.xsd" xml:lang="en"><coreMetadata><format><audioFormatExtended><audioProgramme audioProgrammeID="APR_1001" audioProgrammeName="{title}" start="00:00:00.00000" end="{whole}"><audioContentIDRef>ACO_1001</audioContentIDRef></audioProgramme><audioContent audioContentID="ACO_1001" audioContentName="{title}">{list}</audioContent>{top}{packs}{channels}</audioFormatExtended></format></coreMetadata></ebuCoreMain>"#
    );
    (xml, tracks)
}

/// The positions of an object's channel, a block for each stretch between two points.
fn moves(channel: &str, path: &[Place], hz: u32) -> String {
    let mut out = String::new();
    let mut from = 0;
    for (i, p) in path.iter().enumerate() {
        let to = time(p.until, hz);
        // Two points closer than the clock of the format tells apart: the later one counts.
        if to <= from && i + 1 < path.len() {
            continue;
        }
        let [x, y, z, width] = p.at;
        let size = if width > 0.0 { format!("<width>{width:.4}</width><depth>{width:.4}</depth>") } else { String::new() };
        let _ = write!(
            out,
            r#"<audioBlockFormat audioBlockFormatID="AB_{channel}_{:08x}" rtime="{}" duration="{}"><cartesian>1</cartesian><position coordinate="X">{x:.6}</position><position coordinate="Y">{y:.6}</position><position coordinate="Z">{z:.6}</position>{size}</audioBlockFormat>"#,
            i + 1,
            time_text(from),
            time_text(to - from)
        );
        from = to;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A 7.1.2 session: a tone in the bed, a mono object panned from left to right and back at once, a stereo object overhead.
    fn session() -> Engine {
        let mut e = Engine::default();
        e.execute("setup.main_format", &json!({"format": "7.1.2"})).unwrap();
        let track = |e: &mut Engine, name: &str, format: &str, level: f32| {
            let t = e.execute("track.new", &json!({"name": name, "format": format})).unwrap()["tracks"][0].as_u64().unwrap();
            let n = if format == "mono" { 1 } else { 2 };
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 96_000]; n] };
            let id = soundcraft_model::TrackId(t);
            let s = e.session_mut();
            let src = super::super::add_source(s, name, audio, None, soundcraft_model::FileFormat::Wav);
            let clip = s.new_clip_id();
            crate::edit::place_clip(s, id, soundcraft_model::Clip::audio(clip, name, src, 0, 0, 96_000));
            id
        };
        track(&mut e, "Bed music", "stereo", 0.25);
        let voice = track(&mut e, "Voice <1>", "mono", 0.5);
        let rain = track(&mut e, "Rain", "stereo", 0.125);
        e.execute("track.object", &json!({"tracks": [voice.0, rain.0], "object": true})).unwrap();
        for (at, value) in [(0, -1.0), (48_000, 1.0), (48_001, 0.0)] {
            e.execute("automation.set_point", &json!({"track": voice.0, "param": "pan", "at": at, "value": value})).unwrap();
        }
        let s = e.session_mut();
        s.track_mut(rain).unwrap().mixer.surround = Some(soundcraft_model::SurroundPan { x: 0.0, y: -0.5, z: 1.0, ..Default::default() });
        e
    }

    fn sample(wav: &[u8], data: usize, width: usize, frame: usize, c: usize) -> f32 {
        let at = data + (frame * width + c) * 3;
        i32::from_le_bytes([0, wav[at], wav[at + 1], wav[at + 2]]) as f32 / 2_147_483_648.0
    }

    #[test]
    fn objects_are_apart_from_the_bed_at_their_own_level_and_with_their_moves() {
        let mut e = session();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mix");
        let done = e.execute("file.export_adm", &json!({"path": path})).unwrap();
        assert_eq!((done["bed_channels"].as_u64(), done["objects"].as_u64()), (Some(10), Some(2)), "{done}");
        let wav = std::fs::read(dir.path().join("mix.wav")).unwrap();
        assert_eq!(wav.len() as u64, done["bytes"].as_u64().unwrap());
        assert_eq!(u32::from_le_bytes(wav[4..8].try_into().unwrap()) as usize + 8, wav.len());
        // Ten channels of bed, one of voice, two of rain.
        let (width, data) = (13, 44);
        assert_eq!(u16::from_le_bytes([wav[22], wav[23]]), 13);
        let at = |c: usize| sample(&wav, data, width, 40_000, c);
        assert!((at(0) - 0.25).abs() < 1e-3 && (at(1) - 0.25).abs() < 1e-3, "the bed has its track alone: {} {}", at(0), at(1));
        assert!((2..10).all(|c| at(c).abs() < 1e-4), "nothing of an object is in the bed");
        assert!((at(10) - 0.5).abs() < 1e-3, "the voice at its level, wherever it is panned: {}", at(10));
        assert!((at(11) - 0.125).abs() < 1e-3 && (at(12) - 0.125).abs() < 1e-3);
        let text = String::from_utf8_lossy(&wav[data + 96_000 * width * 3..]).into_owned();
        assert!(text.contains("chna") && text.contains("axml") && text.contains("Voice &lt;1&gt;"));
        let blocks: Vec<&str> = text.split("<audioBlockFormat audioBlockFormatID=\"AB_00031001_").skip(1).collect();
        let voice: Vec<&str> = blocks.iter().map(|b| b.split("</audioBlockFormat>").next().unwrap()).collect();
        assert!(voice[0].contains(r#"rtime="00:00:00.00000" duration="00:00:00.00133""#) && voice[0].contains(r#""X">-1.000000<"#), "{voice:?}");
        assert!(voice[1].contains(r#"rtime="00:00:00.00133" duration="00:00:00.04867""#) && voice[1].contains(r#""X">-0.900000<"#), "{voice:?}");
        let right = voice.iter().position(|b| b.contains(r#""X">1.000000<"#)).unwrap();
        assert!(right == 20 && voice[right + 1].contains(r#"rtime="00:00:01.00000" duration="00:00:00.00002""#), "{voice:?}");
        assert!(voice.last().unwrap().contains(r#""X">0.000000<"#), "{voice:?}");
        assert!(text.contains(r#"<position coordinate="Z">1.000000</position>"#));
        // The session is as it was, and it bounces as before.
        assert_eq!(e.session().busses.len(), 0);
    }

    #[test]
    fn a_file_is_not_replaced_unasked_and_a_wide_object_stays_in_the_bed() {
        let mut e = session();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mix.wav");
        std::fs::write(&path, b"mine").unwrap();
        assert!(e.execute("file.export_adm", &json!({"path": path})).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"mine");
        let wide = e.execute("track.new", &json!({"name": "Hall", "format": "5.1", "kind": "aux"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("track.object", &json!({"tracks": [wide], "object": true})).unwrap();
        let done = e.execute("file.export_adm", &json!({"path": path, "replace": true, "start": 0, "end": 1000})).unwrap();
        assert_eq!((done["in_bed"][0].as_str(), done["objects"].as_u64()), (Some("Hall"), Some(2)), "{done}");
    }

    /// Past 4 GB the sizes are in `ds64`, and the first chunks say so.
    #[test]
    fn a_long_file_says_its_sizes_in_64_bits() {
        let (frames, tail) = (48_000 * 3600 * 2, 5_000);
        let h = head(16, 48_000, frames, tail);
        assert_eq!((&h[..4], &h[4..8], &h[8..16]), (&b"BW64"[..], &[255; 4][..], &b"WAVEds64"[..]));
        let long = |at: usize| u64::from_le_bytes(h[at..at + 8].try_into().unwrap());
        let data = frames as u64 * 48;
        assert_eq!((long(20), long(28), long(36)), (h.len() as u64 - 8 + data + tail as u64, data, frames as u64));
        assert_eq!(&h[h.len() - 8..], [b'd', b'a', b't', b'a', 255, 255, 255, 255]);
    }
}
