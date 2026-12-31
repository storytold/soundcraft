//! Reads the song in a DAWproject file (`project.xml`): its tracks, folders, audio clips, tempo, time
//! signatures, markers and basic mix. Written from the format's public schema and documentation
//! (<https://github.com/bitwig/dawproject>, version 1.0, MIT). No filesystem access: the caller unpacks the
//! file and finds the audio.
//!
//! A DAWproject nests timelines: a clip can hold clips, looped, in beats or in seconds, down to an audio
//! file. SoundCraft has one level of clips, so nested ones are laid out flat here, with times in seconds.
//! What isn't read is named in [`Song::left_out`].

use crate::{ImportError, invalid};
use craft_xml::El;
use soundcraft_time::{TICKS_PER_QUARTER, TempoMap};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;

type Result<T> = std::result::Result<T, ImportError>;

/// The deepest nesting of folders, and of timelines in timelines, that is read.
const MAX_NESTING: usize = 32;
/// The most tracks, clips, markers and tempo changes a song may have, each.
const MAX_ITEMS: usize = 100_000;
/// How many elements and gain points are read again for the clips that play them, all together. A clip can name a timeline
/// written elsewhere, so a small file can ask for any amount of this.
const MAX_WORK: usize = 10_000_000;
/// The longest time read, in seconds or beats. Far past what a session holds, and small enough to add up exactly.
const MAX_TIME: f64 = 1e8;
/// How far from its own speed a file may play and still count as not stretched.
const SAME_SPEED: f64 = 1e-4;

/// A song as a DAWproject file describes it.
#[derive(Debug)]
pub struct Song {
    /// The program that wrote the file, with its version.
    pub application: String,
    pub tempo: TempoMap,
    /// In the order of the file: a folder comes before its tracks.
    pub tracks: Vec<SongTrack>,
    pub markers: Vec<SongMarker>,
    /// What the file has that isn't read, by name.
    pub left_out: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SongTrackKind {
    Audio,
    Folder,
    /// The fader of the main mix.
    Master,
}

#[derive(Debug)]
pub struct SongTrack {
    pub name: String,
    pub kind: SongTrackKind,
    pub color: Option<[u8; 3]>,
    pub comment: String,
    /// The folder it is in: its place in [`Song::tracks`].
    pub folder: Option<usize>,
    /// Whether it has a mixer channel. A folder without one only groups its tracks; with one it sums them.
    pub mixes: bool,
    /// The channels of its mixer channel, when the file says.
    pub channels: Option<u32>,
    pub volume_db: f32,
    /// From -1 (left) to 1 (right).
    pub pan: f32,
    pub mute: bool,
    pub solo: bool,
    /// By start.
    pub clips: Vec<SongClip>,
}

/// An audio file, in the DAWproject file itself or, when `external`, beside it or at an absolute path.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct SongFile {
    pub path: String,
    pub external: bool,
}

/// Times are in seconds.
#[derive(Debug, Clone)]
pub struct SongClip {
    pub name: String,
    pub file: SongFile,
    pub start: f64,
    pub length: f64,
    /// Where in the file it starts to play.
    pub offset: f64,
    pub fade_in: f64,
    pub fade_out: f64,
    /// Its gain line: seconds from the clip's start, and dB. One point is one gain throughout.
    pub gain: Vec<(f64, f32)>,
    pub muted: bool,
    pub color: Option<[u8; 3]>,
    /// How fast the file plays in the song: 1 at its own speed.
    pub speed: f64,
}

#[derive(Debug)]
pub struct SongMarker {
    pub name: String,
    /// Seconds.
    pub at: f64,
    pub color: Option<[u8; 3]>,
}

/// Reads `project.xml`.
pub fn read(xml: &[u8]) -> Result<Song> {
    let root = craft_xml::parse(xml).map_err(|e| ImportError(format!("project.xml can't be read: {e}")))?;
    if !root.is("Project") {
        return Err(invalid("project.xml isn't a DAWproject"));
    }
    let version = root.attr("version").unwrap_or_default();
    if version.split('.').next() != Some("1") {
        return Err(ImportError(format!("DAWproject version {version:?} isn't supported, only version 1")));
    }
    let application = root
        .child("Application")
        .map(|a| [a.attr("name"), a.attr("version")].into_iter().flatten().collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let mut left_out = LeftOut::default();
    let arrangement = root.child("Arrangement");
    let clock = Clock::read(root.child("Transport"), arrangement, &mut left_out)?;
    let mut reader = Reader { clock, timelines: HashMap::new(), track_of: HashMap::new(), tracks: Vec::new(), clips: 0, work: 0, left_out };
    for el in root.descendants() {
        if let Some(id) = el.attr("id") {
            reader.timelines.insert(id, el);
        }
    }
    if let Some(structure) = root.child("Structure") {
        reader.structure(structure, None, 0)?;
    }
    let mut markers = Vec::new();
    if let Some(arrangement) = arrangement {
        let song = Scope { unit: Unit::Beats, shift: 0.0 };
        if let Some(lanes) = arrangement.child("Lanes") {
            reader.lanes(lanes, song, None, 0)?;
        }
        if let Some(list) = arrangement.child("Markers") {
            let scope = reader.scope_of(list, song);
            for m in list.children("Marker") {
                if markers.len() == MAX_ITEMS {
                    return Err(invalid("too many markers"));
                }
                let at = reader.clock.seconds(scope, time(m, "time")?.unwrap_or(0.0));
                markers.push(SongMarker { name: m.attr("name").unwrap_or_default().to_owned(), at, color: color(m) });
            }
        }
    }
    if root.child("Scenes").is_some_and(|s| s.find("Clip").is_some()) {
        reader.left_out.note("Clip launcher scenes", "");
    }
    markers.sort_by(|a, b| a.at.total_cmp(&b.at));
    for t in &mut reader.tracks {
        t.clips.sort_by(|a, b| a.start.total_cmp(&b.start));
    }
    Ok(Song { application, tempo: reader.clock.tempo, tracks: reader.tracks, markers, left_out: reader.left_out.lines() })
}

/// What is left out, by kind, with where it was.
#[derive(Default)]
struct LeftOut(BTreeMap<&'static str, Vec<String>>);

impl LeftOut {
    fn note(&mut self, what: &'static str, place: impl Into<String>) {
        let (places, place) = (self.0.entry(what).or_default(), place.into());
        if !place.is_empty() && !places.contains(&place) {
            places.push(place);
        }
    }
    /// One line for each kind, naming at most ten places.
    fn lines(self) -> Vec<String> {
        let line = |(what, places): (&str, Vec<String>)| {
            let more = places.len().saturating_sub(10);
            let named = places.into_iter().take(10).collect::<Vec<_>>().join(", ");
            match (named.is_empty(), more) {
                (true, _) => format!("Left out: {what}"),
                (false, 0) => format!("Left out: {what}: {named}"),
                (false, more) => format!("Left out: {what}: {named} and {more} more"),
            }
        };
        self.0.into_iter().map(line).collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unit {
    Beats,
    Seconds,
}

/// How the times on a timeline are read: `shift` later than the song's, in `unit`.
#[derive(Debug, Clone, Copy)]
struct Scope {
    unit: Unit,
    shift: f64,
}

/// The song's tempo, to turn beats (quarter notes) into seconds and back without rounding to ticks.
struct Clock {
    tempo: TempoMap,
    /// The same tempos: the beat each starts on, the second that is, and its bpm.
    steps: Vec<(f64, f64, f64)>,
}

impl Clock {
    fn read(transport: Option<&El>, arrangement: Option<&El>, left_out: &mut LeftOut) -> Result<Clock> {
        let bpm = transport.and_then(|t| t.child("Tempo")).and_then(|t| t.attr_f64("value")).unwrap_or(120.0);
        let (numerator, denominator) = transport.and_then(|t| t.child("TimeSignature")).and_then(meter).unwrap_or((4, 4));
        let tempo = TempoMap::new(bpm, numerator, denominator).map_err(|e| ImportError(e.to_string()))?;
        let bpm = tempo.tempos().first().map_or(bpm, |t| t.bpm);
        let mut clock = Clock { tempo, steps: vec![(0.0, 0.0, bpm)] };
        let points = |name: &str| arrangement.and_then(|a| a.child(name));
        if let Some(list) = points("TempoAutomation") {
            clock.tempo_changes(list, left_out)?;
        }
        if let Some(list) = points("TimeSignatureAutomation") {
            let scope = scope_in(list, Scope { unit: Unit::Beats, shift: 0.0 });
            for p in list.children("TimeSignaturePoint").take(MAX_ITEMS) {
                let (Some((n, d)), Some(at)) = (meter(p), time(p, "time")?) else { continue };
                let tick = (clock.beats(scope, at) * TICKS_PER_QUARTER as f64).round() as i64;
                clock.tempo.set_meter(tick, n, d).map_err(|e| ImportError(e.to_string()))?;
            }
        }
        Ok(clock)
    }

    /// SoundCraft's tempo goes in steps. A ramp becomes a step on each beat, at the tempo that takes as long as the ramp does there.
    fn tempo_changes(&mut self, list: &El, left_out: &mut LeftOut) -> Result<()> {
        let unit = scope_in(list, Scope { unit: Unit::Beats, shift: 0.0 }).unit;
        let mut points = Vec::new();
        for p in list.children("RealPoint") {
            if points.len() == MAX_ITEMS {
                return Err(invalid("too many tempo changes"));
            }
            let (Some(at), Some(bpm)) = (time(p, "time")?, p.attr_f64("value")) else { continue };
            points.push((at, bpm, p.attr("interpolation") == Some("linear")));
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut steps = 0;
        let mut set = |clock: &mut Clock, beat: f64, bpm: f64| {
            steps += 1;
            if steps > MAX_ITEMS {
                return Err(invalid("too many tempo changes"));
            }
            let tick = (beat * TICKS_PER_QUARTER as f64).round() as i64;
            clock.tempo.set_tempo(tick, bpm).map_err(|e| ImportError(e.to_string()))?;
            // They come in order; one on the beat of the one before it takes its place.
            let beat = tick as f64 / TICKS_PER_QUARTER as f64;
            let at = clock.seconds(Scope { unit: Unit::Beats, shift: 0.0 }, beat);
            while clock.steps.last().is_some_and(|s| s.0 >= beat) {
                clock.steps.pop();
            }
            clock.steps.push((beat, at, bpm));
            Ok(())
        };
        for (i, &(at, bpm, ramp)) in points.iter().enumerate() {
            // Seconds are turned into beats by the changes before this one, which are in place.
            let from = self.beats(Scope { unit, shift: 0.0 }, at);
            // Before its first point the tempo is that point's.
            set(self, if i == 0 { 0.0 } else { from }, bpm)?;
            let Some(&(next, to, _)) = points.get(i + 1).filter(|n| ramp && n.1 != bpm && n.0 > at) else { continue };
            if unit == Unit::Seconds {
                left_out.note("Tempo ramps written in seconds: the tempo changes in one step", "");
                continue;
            }
            let mut beat = from;
            while beat < next {
                let end = (beat + 1.0).min(next);
                let tempo_at = |b: f64| bpm + (to - bpm) * (b - from) / (next - from);
                let (a, b) = (tempo_at(beat), tempo_at(end));
                // The time a straight ramp from `a` to `b` takes is that of one steady tempo in between.
                set(self, beat, if (b / a - 1.0).abs() < 1e-9 { a } else { (b - a) / (b / a).ln() })?;
                beat = end;
            }
        }
        Ok(())
    }

    /// The last tempo that has begun, or the first: the content of a clip can start before the song does.
    fn step(&self, begun: impl Fn(&(f64, f64, f64)) -> bool) -> (f64, f64, f64) {
        let i = self.steps.partition_point(begun).saturating_sub(1);
        self.steps.get(i).copied().unwrap_or((0.0, 0.0, 120.0))
    }

    /// The song's time in seconds of `t` in `scope`.
    fn seconds(&self, scope: Scope, t: f64) -> f64 {
        let at = t + scope.shift;
        if scope.unit == Unit::Seconds {
            return at;
        }
        let (from, elapsed, bpm) = self.step(|s| s.0 <= at);
        elapsed + (at - from) * 60.0 / bpm
    }

    /// The song's time in beats of `t` in `scope`.
    fn beats(&self, scope: Scope, t: f64) -> f64 {
        let at = t + scope.shift;
        if scope.unit == Unit::Beats {
            return at;
        }
        let (from, elapsed, bpm) = self.step(|s| s.1 <= at);
        from + (at - elapsed) * bpm / 60.0
    }

    /// Where the song's time `seconds` is on a timeline of `scope`.
    fn within(&self, scope: Scope, seconds: f64) -> f64 {
        let song = Scope { unit: Unit::Seconds, shift: 0.0 };
        match scope.unit {
            Unit::Seconds => seconds - scope.shift,
            Unit::Beats => self.beats(song, seconds) - scope.shift,
        }
    }
}

/// What a clip lets through of what is in it. Times are the song's, in seconds.
#[derive(Clone)]
struct Window {
    name: String,
    from: f64,
    to: f64,
    fade_in: f64,
    fade_out: f64,
    gain: Rc<Vec<(f64, f32)>>,
    muted: bool,
    color: Option<[u8; 3]>,
}

struct Reader<'a> {
    clock: Clock,
    /// Elements by id, for clips that play a timeline written elsewhere.
    timelines: HashMap<&'a str, &'a El>,
    /// Tracks by id: their place in `tracks`, or `None` for one that is left out.
    track_of: HashMap<&'a str, Option<usize>>,
    tracks: Vec<SongTrack>,
    clips: usize,
    /// See [`MAX_WORK`].
    work: usize,
    left_out: LeftOut,
}

impl<'a> Reader<'a> {
    /// The scope of `timeline`, which starts where `outer` does and may count in another unit.
    fn scope_of(&self, timeline: &El, outer: Scope) -> Scope {
        match unit(timeline, "timeUnit") {
            Some(unit) if unit != outer.unit => {
                let start = self.clock.seconds(outer, 0.0);
                Scope { unit, shift: self.clock.within(Scope { unit, shift: 0.0 }, start) }
            }
            _ => outer,
        }
    }

    fn structure(&mut self, parent: &'a El, folder: Option<usize>, depth: usize) -> Result<()> {
        if depth == MAX_NESTING {
            return Err(invalid("folders are nested too deep"));
        }
        for el in parent.children("Track") {
            if self.tracks.len() == MAX_ITEMS {
                return Err(invalid("too many tracks"));
            }
            let name = el.attr("name").filter(|n| !n.is_empty()).unwrap_or("Track").to_owned();
            let holds = |what: &str| el.attr("contentType").is_some_and(|t| t.split([' ', ',']).any(|t| t == what));
            let channel = el.child("Channel");
            let role = channel.and_then(|c| c.attr("role")).unwrap_or("regular");
            let kind = if holds("tracks") || el.child("Track").is_some() {
                Some(SongTrackKind::Folder)
            } else if role == "master" {
                Some(SongTrackKind::Master)
            } else if matches!(role, "effect" | "effectTrack" | "submix" | "vca") {
                self.left_out.note("Effect, group and VCA channels", &*name);
                None
            } else if holds("audio") || !holds("notes") && !holds("video") && !holds("markers") {
                Some(SongTrackKind::Audio)
            } else {
                if holds("notes") {
                    self.left_out.note("MIDI and instrument tracks", &*name);
                } else if holds("video") {
                    self.left_out.note("Video tracks", &*name);
                }
                None
            };
            if let Some(channel) = channel {
                self.channel_left_out(channel, &name);
            }
            let place = kind.map(|kind| {
                let value = |what: &str| channel.and_then(|c| c.child(what));
                self.tracks.push(SongTrack {
                    name,
                    kind,
                    color: color(el),
                    comment: el.attr("comment").unwrap_or_default().to_owned(),
                    folder,
                    mixes: channel.is_some(),
                    channels: channel.and_then(|c| c.attr_u32("audioChannels")),
                    volume_db: value("Volume").and_then(|v| level_db(v, v.attr("value"))).unwrap_or(0.0),
                    pan: value("Pan").and_then(pan).unwrap_or(0.0),
                    mute: value("Mute").and_then(|m| m.attr_bool("value")).unwrap_or(false),
                    solo: channel.and_then(|c| c.attr_bool("solo")).unwrap_or(false),
                    clips: Vec::new(),
                });
                self.tracks.len() - 1
            });
            if let Some(id) = el.attr("id") {
                self.track_of.insert(id, place);
            }
            self.structure(el, place, depth + 1)?;
        }
        Ok(())
    }

    fn channel_left_out(&mut self, channel: &El, track: &str) {
        for device in channel.child("Devices").into_iter().flat_map(El::elements) {
            let name = device.attr("deviceName").or(device.attr("name")).unwrap_or("a plug-in");
            self.left_out.note("Plug-ins", format!("{name} on {track}"));
        }
        if channel.child("Sends").is_some_and(|s| s.child("Send").is_some()) {
            self.left_out.note("Sends", track);
        }
    }

    /// The timelines of the arrangement, down to the clips of each track.
    fn lanes(&mut self, el: &'a El, outer: Scope, track: Option<usize>, depth: usize) -> Result<()> {
        if depth == MAX_NESTING {
            return Err(invalid("timelines are nested too deep"));
        }
        let scope = self.scope_of(el, outer);
        let track = match el.attr("track") {
            // A track that is left out is named already, so its clips are skipped.
            Some(id) => match self.track_of.get(id) {
                Some(Some(place)) => Some(*place),
                _ => return Ok(()),
            },
            None => track,
        };
        match el.local() {
            "Lanes" => {
                for lane in el.elements() {
                    self.lanes(lane, scope, track, depth + 1)?;
                }
            }
            "Clips" => {
                let Some(track) = track else { return Ok(()) };
                let all = Window {
                    name: String::new(),
                    from: 0.0,
                    to: f64::INFINITY,
                    fade_in: 0.0,
                    fade_out: 0.0,
                    gain: Rc::default(),
                    muted: false,
                    color: None,
                };
                self.clips(el, scope, &all, track, depth + 1)?;
            }
            "Points" => self.left_out.note("Automation", self.name_of(track)),
            _ => {}
        }
        Ok(())
    }

    fn name_of(&self, track: Option<usize>) -> String {
        track.and_then(|t| self.tracks.get(t)).map(|t| t.name.clone()).unwrap_or_default()
    }

    fn clips(&mut self, el: &'a El, scope: Scope, window: &Window, track: usize, depth: usize) -> Result<()> {
        for clip in el.children("Clip") {
            self.clip(clip, scope, window, track, depth)?;
        }
        Ok(())
    }

    fn clip(&mut self, el: &'a El, outer: Scope, window: &Window, track: usize, depth: usize) -> Result<()> {
        if depth >= MAX_NESTING {
            return Err(invalid("clips are nested too deep"));
        }
        let content = el.elements().next().or_else(|| el.attr("reference").and_then(|id| self.timelines.get(id).copied()));
        let Some(content) = content else { return Ok(()) };
        let unit = unit(el, "contentTimeUnit").unwrap_or(outer.unit);
        let (at, play) = (time(el, "time")?.unwrap_or(0.0), time(el, "playStart")?.unwrap_or(0.0));
        let start = self.clock.seconds(outer, at);
        let origin = |clock: &Clock, start: f64| clock.within(Scope { unit, shift: 0.0 }, start);
        let end = match (time(el, "duration")?, time(el, "playStop")?) {
            (Some(length), _) => self.clock.seconds(outer, at + length),
            (None, Some(stop)) => self.clock.seconds(Scope { unit, shift: 0.0 }, origin(&self.clock, start) + stop - play),
            (None, None) => f64::INFINITY,
        };
        let fades = |what: &str| -> Result<f64> { Ok(time(el, what)?.unwrap_or(0.0)) };
        let (fade_in, fade_out) = (fades("fadeInTime")?, fades("fadeOutTime")?);
        let fade = Scope { unit: self::unit(el, "fadeTimeUnit").unwrap_or(outer.unit), shift: 0.0 };
        // A negative fade-in starts that much before the clip, over the end of the one before it.
        let early = if fade_in < 0.0 { start - self.clock.seconds(fade, self.clock.within(fade, start) + fade_in) } else { 0.0 };
        let fade_in = if fade_in < 0.0 { early } else { self.clock.seconds(fade, self.clock.within(fade, start) + fade_in) - start };
        let fade_out = if end.is_finite() { end - self.clock.seconds(fade, self.clock.within(fade, end) - fade_out.abs()) } else { 0.0 };
        let (from, to) = (start - early, end);
        // The part of it the clips around it let through.
        let mut inner = Window {
            name: el.attr("name").filter(|n| !n.is_empty()).map_or_else(|| window.name.clone(), str::to_owned),
            from: from.max(window.from),
            to: to.min(window.to),
            fade_in: if fade_in > 0.0 && from >= window.from { fade_in } else { window.fade_in_at(from.max(window.from)) },
            fade_out: if fade_out > 0.0 && to <= window.to { fade_out } else { window.fade_out_at(to.min(window.to)) },
            gain: Rc::clone(&window.gain),
            muted: window.muted || el.attr_bool("enable") == Some(false),
            color: color(el).or(window.color),
        };
        if inner.to <= inner.from {
            return Ok(());
        }
        let loops = time(el, "loopStart")?.zip(time(el, "loopEnd")?).filter(|(a, b)| b > a && *b > play);
        // Each pass: where in the song it starts, and what of the content it plays.
        let (mut pass_at, mut pass_from) = (origin(&self.clock, start), play);
        loop {
            let scope = Scope { unit, shift: pass_at - pass_from };
            let Some((loop_start, loop_end)) = loops else {
                return self.content(content, scope, &inner, track, depth + 1);
            };
            let pass_end = self.clock.seconds(scope, loop_end);
            let whole = pass_end >= inner.to;
            let mut pass = inner.clone();
            if !whole {
                (pass.to, pass.fade_out) = (pass_end, 0.0);
            }
            if pass.to > pass.from {
                self.content(content, scope, &pass, track, depth + 1)?;
            }
            // A clip with no end would loop for ever.
            if whole || !inner.to.is_finite() {
                return Ok(());
            }
            self.count()?;
            inner.from = pass_end.max(inner.from);
            inner.fade_in = 0.0;
            (pass_at, pass_from) = (loop_end + scope.shift, loop_start);
        }
    }

    /// Counts work a small file can ask a lot of: clips made, and passes of loops.
    fn count(&mut self) -> Result<()> {
        self.clips += 1;
        if self.clips > MAX_ITEMS { Err(invalid("too many clips")) } else { Ok(()) }
    }

    /// Counts what is read each time a clip plays it.
    fn work(&mut self, amount: usize) -> Result<()> {
        self.work = self.work.saturating_add(amount);
        if self.work > MAX_WORK { Err(invalid("the clips play each other's content too often to read")) } else { Ok(()) }
    }

    fn content(&mut self, el: &'a El, outer: Scope, window: &Window, track: usize, depth: usize) -> Result<()> {
        if depth >= MAX_NESTING {
            return Err(invalid("timelines are nested too deep"));
        }
        self.work(1 + el.elements().count())?;
        let scope = self.scope_of(el, outer);
        match el.local() {
            "Clips" => self.clips(el, scope, window, track, depth + 1),
            "Lanes" => {
                // Points for the gain shape the audio beside them.
                let mut window = window.clone();
                for points in el.children("Points") {
                    let target = points.child("Target");
                    match target.and_then(|t| t.attr("expression")) {
                        Some("gain") => window.gain = Rc::new(self.gain(points, scope, &window)?),
                        _ => self.left_out.note("Automation inside clips", self.name_of(Some(track))),
                    }
                }
                for lane in el.elements().filter(|e| !e.is("Points")) {
                    self.content(lane, scope, &window, track, depth + 1)?;
                }
                Ok(())
            }
            "Warps" => self.warps(el, scope, window, track),
            "Audio" => {
                // Its own times are in seconds, from where the timeline around it starts.
                let start = self.clock.seconds(outer, 0.0);
                self.audio(el, window, track, &[(start, 0.0), (start + 1.0, 1.0)], false)
            }
            "Notes" => {
                self.left_out.note("MIDI notes", self.name_of(Some(track)));
                Ok(())
            }
            "Video" => {
                self.left_out.note("Video clips", self.name_of(Some(track)));
                Ok(())
            }
            _ => Ok(()),
        }
    }

    /// The gain line of `points`, on top of the one around it.
    fn gain(&mut self, points: &El, outer: Scope, window: &Window) -> Result<Vec<(f64, f32)>> {
        let scope = self.scope_of(points, outer);
        self.work(points.elements().count() + window.gain.len())?;
        let mut line = Vec::new();
        let mut held: Option<f32> = None;
        for p in points.children("RealPoint").take(MAX_ITEMS) {
            let (Some(at), Some(db)) = (time(p, "time")?, level_db(points, p.attr("value"))) else { continue };
            let at = self.clock.seconds(scope, at);
            // A value that is held until this point goes there in one step.
            if let Some(before) = held {
                line.push((at, before));
            }
            line.push((at, db));
            held = (p.attr("interpolation") != Some("linear")).then_some(db);
        }
        line.sort_by(|a, b| a.0.total_cmp(&b.0));
        Ok(add_lines(&window.gain, line))
    }

    /// Audio laid on the song's beats: each `Warp` says where in the file a place on the timeline is.
    fn warps(&mut self, el: &'a El, scope: Scope, window: &Window, track: usize) -> Result<()> {
        let Some(content) = el.elements().find(|e| !e.is("Warp")) else { return Ok(()) };
        if !content.is("Audio") || unit(el, "contentTimeUnit") == Some(Unit::Beats) {
            self.left_out.note("Warped clips that hold more than an audio file", self.name_of(Some(track)));
            return Ok(());
        }
        let mut points = Vec::new();
        for w in el.children("Warp").take(MAX_ITEMS) {
            let (Some(at), Some(inside)) = (time(w, "time")?, time(w, "contentTime")?) else { continue };
            points.push((self.clock.seconds(scope, at), inside));
        }
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        points.dedup_by(|b, a| b.0 <= a.0);
        self.audio(content, window, track, &points, true)
    }

    /// Places the file `el` where `window` lets it through. `line` says where in the file the song's times are.
    fn audio(&mut self, el: &El, window: &Window, track: usize, line: &[(f64, f64)], warped: bool) -> Result<()> {
        let Some(file) = el.child("File") else { return Ok(()) };
        let path = file.attr("path").unwrap_or_default().to_owned();
        let external = file.attr_bool("external").unwrap_or(false);
        let name = if window.name.is_empty() {
            let stem = path.rsplit(['/', '\\']).next().unwrap_or(&path);
            stem.rsplit_once('.').map_or(stem, |(stem, _)| stem).to_owned()
        } else {
            window.name.clone()
        };
        let inside = |at: f64| -> Option<(f64, f64)> {
            let last = line.len().checked_sub(1).filter(|last| *last > 0)?;
            let i = line.partition_point(|p| p.0 <= at).clamp(1, last);
            let (a, b) = (line.get(i - 1)?, line.get(i)?);
            let speed = (b.1 - a.1) / (b.0 - a.0);
            Some((a.1 + (at - a.0) * speed, speed))
        };
        let Some((mut offset, first)) = inside(window.from) else {
            self.left_out.note("Clips without a usable warp", name);
            return Ok(());
        };
        let mut start = window.from;
        // Before the file's start there is nothing to play.
        if offset < 0.0 && first > 0.0 {
            start -= offset / first;
            offset = 0.0;
        }
        let whole = time(el, "duration")?.unwrap_or(0.0);
        // A clip without an end lasts as long as its file.
        let to = if window.to.is_finite() { window.to } else { start + (whole - offset) / first };
        let Some((last, _)) = inside(to).filter(|_| to > start && first > 0.0) else { return Ok(()) };
        let speed = (last - offset) / (to - start);
        let uneven = warped && line.iter().any(|&(at, there)| at > start && at < to && (there - offset - (at - start) * speed).abs() > 0.001);
        if uneven || (speed - 1.0).abs() > SAME_SPEED {
            self.left_out.note("Time stretching: these clips play at their own speed", &*name);
        }
        // At its own speed the file can end before the clip does.
        let end = if whole > 0.0 { to.min(start + whole - offset) } else { to };
        if end <= start {
            return Ok(());
        }
        self.count()?;
        self.work(window.gain.len())?;
        let fade_in = (window.fade_in - (start - window.from)).clamp(0.0, end - start);
        let fade_out = (window.fade_out - (window.to - end).max(0.0)).clamp(0.0, end - start);
        let gain = window.gain.iter().map(|(at, db)| (at - start, *db)).collect();
        let clip = SongClip {
            name,
            file: SongFile { path, external },
            start,
            length: end - start,
            offset,
            fade_in,
            fade_out,
            gain,
            muted: window.muted,
            color: window.color,
            speed: if speed.is_finite() { speed } else { 1.0 },
        };
        if let Some(t) = self.tracks.get_mut(track) {
            t.clips.push(clip);
        }
        Ok(())
    }
}

impl Window {
    /// What is left at `from` of the fade-in.
    fn fade_in_at(&self, from: f64) -> f64 {
        (self.fade_in - (from - self.from)).max(0.0)
    }
    /// What is left at `to` of the fade-out.
    fn fade_out_at(&self, to: f64) -> f64 {
        if self.to.is_finite() { (self.fade_out - (self.to - to)).max(0.0) } else { 0.0 }
    }
}

/// Two gain lines in one: both apply, so their dB add up. A line keeps its first level before it and its last after it.
fn add_lines(a: &[(f64, f32)], b: Vec<(f64, f32)>) -> Vec<(f64, f32)> {
    if a.is_empty() || b.is_empty() {
        return if b.is_empty() { a.to_vec() } else { b };
    }
    // The levels just before and from `at` on, which differ where the line steps.
    let levels = |line: &[(f64, f32)], at: f64| -> (f32, f32) {
        let (from, to) = (line.partition_point(|p| p.0 < at), line.partition_point(|p| p.0 <= at));
        let (before, after) = (from.checked_sub(1).and_then(|i| line.get(i)), line.get(to));
        if let (Some(first), Some(last)) = (line.get(from), to.checked_sub(1).and_then(|i| line.get(i)))
            && from < to
        {
            return (first.1, last.1);
        }
        let level = match (before, after) {
            (Some(p), Some(q)) => p.1 + (q.1 - p.1) * ((at - p.0) / (q.0 - p.0)) as f32,
            (Some(p), None) | (None, Some(p)) => p.1,
            (None, None) => 0.0,
        };
        (level, level)
    };
    let mut times: Vec<f64> = a.iter().chain(&b).map(|p| p.0).collect();
    times.sort_by(f64::total_cmp);
    times.dedup();
    let mut out = Vec::with_capacity(times.len());
    for at in times {
        let ((a0, a1), (b0, b1)) = (levels(a, at), levels(&b, at));
        if a0 + b0 != a1 + b1 {
            out.push((at, a0 + b0));
        }
        out.push((at, a1 + b1));
    }
    out
}

fn unit(el: &El, attribute: &str) -> Option<Unit> {
    match el.attr(attribute)? {
        "beats" => Some(Unit::Beats),
        "seconds" => Some(Unit::Seconds),
        _ => None,
    }
}

fn scope_in(timeline: &El, outer: Scope) -> Scope {
    Scope { unit: unit(timeline, "timeUnit").unwrap_or(outer.unit), ..outer }
}

/// A time in the file: a number that can be counted with, or an error.
fn time(el: &El, attribute: &str) -> Result<Option<f64>> {
    let Some(text) = el.attr(attribute) else { return Ok(None) };
    match text.trim().parse::<f64>() {
        Ok(t) if t.abs() <= MAX_TIME => Ok(Some(t)),
        _ => Err(ImportError(format!("{attribute}={text:?} isn't a time that can be read"))),
    }
}

fn meter(el: &El) -> Option<(u32, u32)> {
    el.attr_u32("numerator").zip(el.attr_u32("denominator"))
}

/// `value` in dB, in the unit `el` gives: a factor unless it says decibels. Silence is -144 dB.
fn level_db(el: &El, value: Option<&str>) -> Option<f32> {
    let text = value?.trim();
    let value = if text == "-inf" { f64::NEG_INFINITY } else { text.parse::<f64>().ok()? };
    let db = match el.attr("unit") {
        Some("decibel") => value,
        Some("percent") => 20.0 * (value / 100.0).log10(),
        _ => 20.0 * value.log10(),
    };
    (!db.is_nan()).then_some(db.clamp(-144.0, 144.0) as f32)
}

/// From -1 (left) to 1 (right).
fn pan(el: &El) -> Option<f32> {
    let value = el.attr_f64("value").filter(|v| v.is_finite())?;
    let pan = match el.attr("unit") {
        Some("linear") => value,
        Some("percent") => value / 50.0 - 1.0,
        _ => value * 2.0 - 1.0,
    };
    Some(pan.clamp(-1.0, 1.0) as f32)
}

/// `color="#rrggbb"`, also with an alpha after it.
fn color(el: &El) -> Option<[u8; 3]> {
    let hex = el.attr("color")?.strip_prefix('#')?;
    let part = |i: usize| u8::from_str_radix(hex.get(i..i + 2)?, 16).ok();
    Some([part(0)?, part(2)?, part(4)?])
}

#[cfg(test)]
#[path = "dawproject_tests.rs"]
mod tests;
