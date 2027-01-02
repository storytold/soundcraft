//! Recording and importing within the random sessions: what was played or was in the file has to be in
//! the song afterwards, each sample once and where it was played. No sound device is involved: the take
//! files are written the way the recorder writes them, and placed the way Stop places them.

use super::{Dice, place, stretches};
use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use serde_json::json;
use soundcraft_engine::{Engine, io};
use soundcraft_model::{Clip, ClipContent, Route, Session, SourceId, TrackId, TrackKind};
use soundcraft_time::Range;
use std::path::Path;

/// What went wrong, and the details.
type Wrong = (String, String);

/// Audio that is known, at the rate it was played or stored at.
#[derive(Clone)]
pub struct Known {
    channels: Vec<Vec<f32>>,
    rate: u32,
    seed: u64,
}

impl Known {
    /// At the rate of the song every sample is a random one, so that no two places are alike. At another
    /// rate it is a rising tone, whose level at any time is known after the conversion too.
    fn new(seed: u64, rate: u32, song: u32, channels: usize, frames: usize) -> Self {
        let mut d = Dice(seed);
        let sample = |d: &mut Dice, c: usize, n: usize| {
            if rate == song { d.int(-30_000, 30_000) as f32 / 32_768.0 } else { tone(c, n as f64 / f64::from(rate)) }
        };
        let channels = (0..channels).map(|c| (0..frames).map(|n| sample(&mut d, c, n)).collect()).collect();
        Self { channels, rate, seed }
    }
    fn frames(&self) -> usize {
        self.channels.first().map_or(0, Vec::len)
    }
    fn part(&self, from: usize, to: usize) -> Self {
        Self { channels: self.channels.iter().map(|c| c[from..to].to_vec()).collect(), ..*self }
    }
    /// How many samples it has in the song.
    fn length(&self, song: u32) -> i64 {
        (self.frames() as f64 * f64::from(song) / f64::from(self.rate)).round() as i64
    }
    /// How `got` differs from it. `from`: where in the known audio this part starts.
    fn differs(&self, got: &[Vec<f32>], song: u32, from: usize) -> Option<String> {
        let frames = got.first().map_or(0, Vec::len);
        if got.len() != self.channels.len() || (frames as i64 - self.length(song)).abs() > i64::from(self.rate != song) {
            return Some(format!("{} channels of {frames} samples, not {} of {}", got.len(), self.channels.len(), self.length(song)));
        }
        got.iter().zip(&self.channels).enumerate().find_map(|(c, (got, known))| {
            if self.rate == song {
                let at = got.iter().zip(known).position(|(a, b)| a != b)?;
                return Some(format!("channel {c} differs from sample {at} on, seed {}", self.seed));
            }
            // The conversion rings at the ends.
            let start = from as f64 / f64::from(self.rate);
            let level = |n: usize| tone(c, start + n as f64 / f64::from(song));
            let at = (200..frames.saturating_sub(200)).find(|&n| (got[n] - level(n)).abs() > 0.012)?;
            Some(format!("channel {c} differs from sample {at} on: {} instead of {}", got[at], level(at)))
        })
    }
}

fn tone(channel: usize, seconds: f64) -> f32 {
    ((std::f64::consts::TAU * (80.0 + 20.0 * channel as f64 + 40.0 * seconds) * seconds).sin() * 0.4) as f32
}

/// What was recorded or imported and is still there: checked again when the song was saved and reopened.
#[derive(Default)]
pub struct Kept(Vec<(SourceId, Known, usize)>);

impl Kept {
    /// A source whose audio isn't what was recorded or imported any more.
    pub fn changed(&self, s: &Session) -> Option<String> {
        self.0.iter().filter(|(id, ..)| s.source(*id).is_some()).find_map(|(id, known, from)| {
            let Some(audio) = s.pool.get(*id) else { return Some(format!("source {} has no audio", id.0)) };
            let how = match soundcraft_mix::whole(audio) {
                Ok(audio) => known.differs(&audio.buffer.channels, s.sample_rate.hz(), *from),
                Err(why) => Some(why),
            };
            how.map(|how| format!("source {}: {how}", id.0))
        })
    }
}

/// What a step did: how to write it down, and what it added.
pub struct Done {
    pub what: String,
    pub kept: Kept,
}

impl Kept {
    pub fn add(&mut self, more: Self) {
        self.0.extend(more.0);
    }
}

/// Records or imports something. `None`: nothing in the song can take it.
pub fn step(e: &mut Engine, d: &mut Dice, dir: &Path) -> Result<Option<Done>, Wrong> {
    match d.below(5) {
        0 | 1 => audio_take(e, d, dir),
        2 => midi_take(e, d),
        _ => import(e, d, dir),
    }
}

/// Record-enables only one or two tracks that `can`.
fn arm(e: &mut Engine, d: &mut Dice, can: impl Fn(&soundcraft_model::Track) -> bool) -> Option<Vec<TrackId>> {
    let all: Vec<u64> = e.session().tracks.iter().filter(|t| t.mixer.record_arm).map(|t| t.id.0).collect();
    if !all.is_empty() {
        e.execute("mix.record_arm", &json!({"tracks": all, "value": false, "follow_groups": false})).ok()?;
    }
    let can: Vec<u64> = e.session().tracks.iter().filter(|t| !t.inactive && can(t)).map(|t| t.id.0).collect();
    let mut these = vec![d.of(&can)?];
    if d.yes() {
        these.extend(d.of(&can).filter(|t| *t != these[0]));
    }
    e.execute("mix.record_arm", &json!({"tracks": these, "value": true, "follow_groups": false})).ok()?;
    let armed: Vec<TrackId> = e.session().tracks.iter().filter(|t| t.mixer.record_arm).map(|t| t.id).collect();
    (!armed.is_empty()).then_some(armed)
}

/// A pass over the song: from where to where, and the punch or loop range. Most start before the range.
struct Pass {
    start: i64,
    length: i64,
    range: Option<Range>,
    looped: bool,
}

impl Pass {
    fn new(d: &mut Dice, s: &Session) -> Self {
        let from = place(d, s);
        let pre = if d.yes() { d.int(0, 6_000).min(from) } else { 0 };
        let (start, length) = (from - pre, d.int(1_000, 40_000));
        match d.below(3) {
            0 => Self { start, length, range: None, looped: false },
            1 => Self { start, length, range: Some(Range::new(from, from + d.int(500, 30_000))), looped: false },
            _ => Self { start, length, range: Some(Range::new(from, from + d.int(2_000, 15_000))), looped: true },
        }
    }
    /// Where in the song sample `n` of a take of `length` samples belongs, and in which round of the
    /// loop. `None`: it isn't kept.
    fn home(&self, n: i64, length: i64) -> Option<(i64, i64)> {
        let at = self.start + n;
        let Some(range) = self.range else { return Some((0, at)) };
        if at < range.start {
            return None;
        }
        if !self.looped {
            return (at < range.end).then_some((0, at));
        }
        // The round the pass stopped in counts only from its middle on.
        let (round, played) = ((at - range.start) / range.len(), self.start + length - range.start);
        (played - round * range.len() > range.len() / 2).then_some((round, at - round * range.len()))
    }
}

fn wrong<T>(kind: &str, detail: impl Into<String>) -> Result<T, Wrong> {
    Err((kind.to_string(), detail.into()))
}

fn audio_take(e: &mut Engine, d: &mut Dice, dir: &Path) -> Result<Option<Done>, Wrong> {
    if arm(e, d, |t| t.kind == TrackKind::Audio).is_none() {
        return Ok(None);
    }
    let before = e.session_arc();
    let song = before.sample_rate.hz();
    let pass = Pass::new(d, &before);
    let rate = d.of(&[song, song, song, 44_100, 96_000]).unwrap_or(song);
    let plan = io::plan_takes(e, &dir.join("Unsaved"), 8).or_else(|why| wrong("a take can't be planned", why.to_string()))?;
    let frames = usize::try_from(pass.length * i64::from(rate) / i64::from(song)).unwrap_or(0);
    // A long take goes on in a second and a third file.
    let mut ends = vec![frames];
    if d.below(3) == 0 {
        ends.insert(0, d.below(frames - 500) + 400);
    }
    let (mut files, mut takes, mut played) = (Vec::new(), Vec::new(), Vec::new());
    for (track, inputs, first) in &plan {
        let known = Known::new(d.next(), rate, song, inputs.channels(), frames);
        std::fs::create_dir_all(first.parent().unwrap()).unwrap();
        let mut from = 0;
        let mut parts = Vec::new();
        for (i, &to) in ends.iter().enumerate() {
            let path = if i == 0 { first.clone() } else { io::take_part(first, i + 1) };
            if path.exists() {
                return wrong("a take would be written over another file", path.display().to_string());
            }
            let part = known.part(from, to);
            let mut bytes = io::take_header(&path, rate, u16::try_from(inputs.channels()).unwrap(), (to - from) as u64).unwrap();
            for n in 0..to - from {
                part.channels.iter().for_each(|c| bytes.extend(c[n].to_le_bytes()));
            }
            std::fs::write(&path, bytes).unwrap();
            files.push((*track, path));
            parts.push((part, from));
            from = to;
        }
        takes.push(io::Take {
            track: *track,
            path: first.clone(),
            channels: inputs.channels(),
            bus: matches!(inputs, io::TakePlan::Bus(..)),
            input_offset: 0,
        });
        let stem = first.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        played.push((*track, parts, stem));
    }
    let loops = pass.looped.then(|| pass.range.map(|r| r.len())).flatten();
    let plan = io::Recording {
        start: pass.start,
        pass: loops,
        punch: pass.range,
        placement_offset: 0,
        record_offset: 0,
        rate,
        takes,
        new_playlists: false,
        placed: Vec::new(),
    };
    let placed = io::finish_recording(e, &plan, files);
    if !placed.load_errors.is_empty() {
        return wrong("a take can't be read", placed.load_errors.join("; "));
    }
    let what = format!(
        "record audio on {:?} from {} for {} samples at {rate}, files end at {ends:?}, range {:?}{}",
        plan.takes.iter().map(|t| t.track.0).collect::<Vec<_>>(),
        pass.start,
        pass.length,
        pass.range,
        if pass.looped { ", loop" } else { "" }
    );
    let mut kept = Kept::default();
    for (track, parts, stem) in played {
        let right = if pass.looped {
            looped_right(&before, e.session(), track, (&parts, &stem), &pass)
        } else {
            placed_right(&before, e.session(), track, &parts, &pass)
        };
        kept.add(right.map_err(|(kind, detail)| (kind, format!("{what}: {detail}")))?);
    }
    Ok(Some(Done { what, kept }))
}

/// Every sample a take keeps is on `track` once, where it was played, and what was around it still is.
fn placed_right(before: &Session, now: &Session, track: TrackId, parts: &[(Known, usize)], pass: &Pass) -> Result<Kept, Wrong> {
    let song = now.sample_rate.hz();
    let (Some(old), Some(t)) = (before.track(track), now.track(track)) else { return wrong("recording loses a track", "") };
    let mut kept = Kept::default();
    // The parts as they are in the song: where in the take each starts.
    let mut bases = Vec::new();
    let mut length = 0;
    let new = |c: &&Clip| matches!(c.content, ClipContent::Audio { source, .. } if before.source(source).is_none());
    let clips: Vec<(usize, &Clip)> = t.playlists.iter().enumerate().flat_map(|(i, p)| p.clips.iter().filter(new).map(move |c| (i, c))).collect();
    for (known, from) in parts {
        let mut found = None;
        for (_, c) in &clips {
            let ClipContent::Audio { source, .. } = c.content else { continue };
            let Some(audio) = now.pool.get(source) else { return wrong("a take has no audio", c.name.clone()) };
            let audio = soundcraft_mix::whole(audio).or_else(|why| wrong("a take can't be played", why))?;
            if known.differs(&audio.buffer.channels, song, *from).is_none() {
                found = Some((source, audio.buffer.channels.first().map_or(0, Vec::len) as i64));
            }
        }
        let len = found.map_or(known.length(song), |(_, len)| len);
        if let Some((source, _)) = found {
            kept.0.push((source, known.clone(), *from));
        }
        bases.push((found.map(|f| f.0), length));
        length += len;
    }
    let mut seen = vec![false; usize::try_from(length).unwrap_or(0)];
    for (playlist, c) in clips {
        let ClipContent::Audio { source, offset } = c.content else { continue };
        let Some((_, base)) = bases.iter().find(|(id, _)| *id == Some(source)) else {
            return wrong("a take holds other audio than was played", format!("clip {} at {} for {}", c.name, c.start, c.length));
        };
        let first = pass.home(base + offset, length);
        for i in 0..c.length {
            let n = base + offset + i;
            if pass.home(n, length) != first.map(|(round, at)| (round, at + i)) || first.is_none_or(|(_, at)| at != c.start) {
                let detail = format!("sample {n} of the take is at {} on playlist {playlist}, not at {:?}", c.start + i, pass.home(n, length));
                return wrong("a take isn't where it was played", detail);
            }
            match seen.get_mut(usize::try_from(n).unwrap_or(usize::MAX)) {
                Some(seen) if !*seen => *seen = true,
                _ => return wrong("part of a take is there twice", format!("sample {n}")),
            }
        }
    }
    if let Some(n) = (0..length).find(|&n| pass.home(n, length).is_some_and(|(_, at)| at >= 0) && !seen[n as usize]) {
        return wrong("part of a take is lost", format!("track {}: sample {n} of {length}, played at {:?}", track.0, pass.home(n, length)));
    }
    around(before, now, old.active_playlist, track, pass)?;
    Ok(kept)
}

/// A loop recording keeps each kept round as a take of its own in the Clip List, `<stem>-01`,
/// `<stem>-02`, …, holding just that round's audio, and puts the last round on the track, where it
/// was played, cut from the recorded files; no other round is on a playlist. `take`: what was played,
/// and the stem of the take's name.
fn looped_right(before: &Session, now: &Session, track: TrackId, take: (&[(Known, usize)], &str), pass: &Pass) -> Result<Kept, Wrong> {
    let (parts, stem) = take;
    let song = now.sample_rate.hz();
    let (Some(old), Some(t)) = (before.track(track), now.track(track)) else { return wrong("recording loses a track", "") };
    let length: i64 = parts.iter().map(|(known, _)| known.length(song)).sum();
    // The samples of the take each kept round holds, in order.
    let mut rounds: Vec<(i64, Range)> = Vec::new();
    for n in 0..length {
        let Some((round, _)) = pass.home(n, length).filter(|(_, at)| *at >= 0) else { continue };
        match rounds.last_mut() {
            Some((last, span)) if *last == round => span.end = n + 1,
            _ => rounds.push((round, Range::new(n, n + 1))),
        }
    }
    let mut kept = Kept::default();
    let mut takes = Vec::new();
    for (k, (_, span)) in rounds.iter().enumerate() {
        let name = format!("{stem}-{:02}", k + 1);
        let Some(source) = now.sources.iter().find(|x| x.name == name && before.source(x.id).is_none()) else {
            return wrong(
                "part of a take is lost",
                format!("track {}: there is no take {name} for the samples {} to {}", track.0, span.start, span.end),
            );
        };
        let Some(audio) = now.pool.get(source.id) else { return wrong("a take has no audio", name) };
        let audio = soundcraft_mix::whole(audio).or_else(|why| wrong("a take can't be played", why))?;
        let frames = audio.buffer.channels.first().map_or(0, Vec::len) as i64;
        // (a take recorded at another rate is converted file by file)
        if (frames - span.len()).abs() > parts.len() as i64 * i64::from(parts[0].0.rate != song) {
            return wrong("a take holds other audio than was played", format!("{name} has {frames} samples, not {}", span.len()));
        }
        // What was played is known at the song's rate only; at another it was converted, ringing at the ends of each file.
        if parts[0].0.rate == song {
            let whole = Known {
                channels: (0..parts[0].0.channels.len())
                    .map(|c| parts.iter().flat_map(|(known, _)| known.channels[c].iter().copied()).collect())
                    .collect(),
                ..parts[0].0.clone()
            };
            let (from, to) = (usize::try_from(span.start).unwrap_or(0), usize::try_from(span.end).unwrap_or(0));
            let played = whole.part(from, to);
            if let Some(how) = played.differs(&audio.buffer.channels, song, from) {
                return wrong("a take holds other audio than was played", format!("{name}: {how}"));
            }
            kept.0.push((source.id, played, from));
        }
        takes.push((source.id, name));
    }
    let new = |c: &&Clip| matches!(c.content, ClipContent::Audio { source, .. } if before.source(source).is_none());
    let clips: Vec<&Clip> = t.playlists.iter().flat_map(|p| p.clips.iter().filter(new)).collect();
    match (takes.last(), rounds.last()) {
        (Some((_, name)), Some((_, span))) => {
            let home = pass.home(span.start, length).map(|(_, at)| at);
            // The stretches of the take the clips play, each from the recorded file that holds it.
            let mut on_track = Vec::new();
            for c in &clips {
                let ClipContent::Audio { source, offset } = c.content else { continue };
                let Some(audio) = now.pool.get(source) else { return wrong("a take has no audio", c.name.clone()) };
                let audio = soundcraft_mix::whole(audio).or_else(|why| wrong("a take can't be played", why))?;
                let mut base = 0;
                let mut file = None;
                for (known, from) in parts {
                    if known.differs(&audio.buffer.channels, song, *from).is_none() {
                        file = Some((known, *from, base));
                        break;
                    }
                    base += known.length(song);
                }
                let Some((known, from, base)) = file else {
                    return wrong("a take holds other audio than was played", format!("clip {} at {}", c.name, c.start));
                };
                kept.0.push((source, known.clone(), from));
                let first = base + offset;
                if c.name != *name || home.map(|at| at + first - span.start) != Some(c.start) {
                    let detail = format!("{} at {} from sample {first} on track {}, not {name} at {home:?}", c.name, c.start, track.0);
                    return wrong("a take isn't where it was played", detail);
                }
                on_track.push((first, first + c.length));
            }
            on_track.sort_unstable();
            let whole = on_track.first().map(|f| f.0) == Some(span.start)
                && on_track.last().map(|l| l.1) == Some(span.end)
                && on_track.windows(2).all(|w| w[0].1 == w[1].0);
            if !whole {
                return wrong(
                    "a take isn't where it was played",
                    format!("{name} should be the only take on track {}, samples {} to {}: {on_track:?}", track.0, span.start, span.end),
                );
            }
        }
        _ if !clips.is_empty() => {
            return wrong("a take holds other audio than was played", format!("clip {} on a track that kept no pass", clips[0].name));
        }
        _ => {}
    }
    around(before, now, old.active_playlist, track, pass)?;
    Ok(kept)
}

/// Outside what was recorded, the playlist that was recorded on still has its clips.
fn around(before: &Session, now: &Session, playlist: usize, track: TrackId, pass: &Pass) -> Result<(), Wrong> {
    let taken = pass.range.unwrap_or_else(|| Range::new(pass.start, pass.start + pass.length + 1));
    let on = |s: &Session| s.track(track).and_then(|t| t.playlists.get(playlist)).map(|p| stretches(&p.clips)).unwrap_or_default();
    let left = on(now);
    for r in on(before) {
        for (start, end) in [(r.start, r.end.min(taken.start)), (r.start.max(taken.end), r.end)] {
            if start < end && !left.iter().any(|l| l.start <= start && l.end >= end) {
                return wrong("recording takes away what is around it", format!("track {} had clips from {start} to {end}, now {left:?}", track.0));
            }
        }
    }
    Ok(())
}

/// A key pressed and released, in samples from the start of the pass.
#[derive(Clone, Copy)]
struct Key {
    pitch: u8,
    velocity: u8,
    on: i64,
    off: i64,
}

fn midi_take(e: &mut Engine, d: &mut Dice) -> Result<Option<Done>, Wrong> {
    let can = |t: &soundcraft_model::Track| matches!(t.kind, TrackKind::Midi | TrackKind::Instrument) && t.mixer.input == Route::None;
    let Some(armed) = arm(e, d, can) else { return Ok(None) };
    let inputs = io::midi_record_inputs(e);
    let pass = Pass::new(d, e.session());
    // Without a loop, it ends where the pass was stopped at the latest.
    let stop = pass.start + pass.length;
    let range = match pass.range {
        Some(r) if pass.looped => r,
        Some(r) if r.start >= stop => return Ok(None),
        Some(r) => Range::new(r.start, r.end.min(stop)),
        None => Range::new(pass.start, stop),
    };
    // Each key its own pitch, so that none ends another.
    let keys: Vec<Key> = (0..d.below(12) + 1)
        .map(|i| {
            let on = d.int(0, pass.length - 1);
            Key { pitch: 30 + u8::try_from(i).unwrap_or(0) * 3, velocity: 1 + u8::try_from(d.below(126)).unwrap_or(0), on, off: on + d.int(1, 9_000) }
        })
        .collect();
    // In the order they were played, with a mark each time the loop goes round.
    let lap = range.len();
    let round = |n: i64| if pass.looped { ((pass.start + n - range.start).max(0)) / lap } else { 0 };
    let event =
        |n: i64, status, data1, data2| (n, io::MidiTakeEvent { at: pass.start + n - round(n) * lap, device: 0, status, data1, data2, echo: false });
    let mut played: Vec<_> = keys.iter().flat_map(|k| [event(k.on, 0x90, k.pitch, k.velocity), event(k.off, 0x80, k.pitch, 64)]).collect();
    played.retain(|(n, _)| *n < pass.length);
    for r in 1..=round(pass.length - 1) {
        let mark = io::MidiTakeEvent { at: range.end, device: 0, status: io::MidiTakeEvent::WRAP, data1: 0, data2: 0, echo: false };
        played.push((range.start - pass.start + r * lap, mark));
    }
    played.sort_by_key(|(n, ev)| (*n, ev.status != io::MidiTakeEvent::WRAP));
    let events: Vec<_> = played.into_iter().map(|(_, ev)| ev).collect();
    let how = if pass.looped {
        io::MidiPass::Loop { stopped: Some(pass.start + pass.length - round(pass.length) * lap), marked: true }
    } else {
        io::MidiPass::Linear
    };
    let what = format!("record MIDI on {armed:?} from {} for {} samples, range {range:?}, {how:?}, {events:?}", pass.start, pass.length);
    let before = e.session_arc();
    let take = io::add_midi_recording_from(e, range, how, &events, &["Keys".to_string()], &inputs, false);
    let want = notes(&before, range, &pass, &keys);
    let expected = if want.is_empty() { 0 } else { armed.len() };
    if take.clips.len() != expected {
        return wrong("a MIDI take is on the wrong number of tracks", format!("{what}: {} instead of {expected}", take.clips.len()));
    }
    for id in take.clips {
        let Some(c) = e.session().tracks.iter().flat_map(|t| t.clips()).find(|c| c.id == id) else { return wrong("a MIDI take is lost", what) };
        let ClipContent::Midi { sequence: ref seq } = c.content else { return wrong("a MIDI take isn't MIDI", what) };
        let mut got: Vec<_> = seq.notes.iter().map(|n| (n.pitch, n.start, n.length, n.velocity)).collect();
        got.sort_unstable();
        if c.start != range.start || c.length != range.len() || got != want {
            return wrong(
                "a MIDI take isn't what was played",
                format!("{what}: clip at {} for {}, notes {got:?} instead of {want:?}", c.start, c.length),
            );
        }
    }
    for t in &armed {
        let playlist = before.track(*t).map_or(0, |t| t.active_playlist);
        around(&before, e.session(), playlist, *t, &Pass { range: Some(range), ..pass })?;
    }
    Ok(Some(Done { what, kept: Kept::default() }))
}

/// The notes a pass has to give: pitch, start and length in ticks from the start of the range, velocity.
/// A key held while the loop goes round is a note to its end and another from its start.
fn notes(s: &Session, range: Range, pass: &Pass, keys: &[Key]) -> Vec<(u8, i64, i64, u8)> {
    let tick = |at: i64| s.tempo.samples_to_ticks(range.start + at, s.sample_rate) - s.tempo.samples_to_ticks(range.start, s.sample_rate);
    let last = if pass.looped { pass.start + pass.length } else { range.end };
    let mut out = Vec::new();
    for k in keys {
        // From the start of the range on.
        let on = (pass.start + k.on - range.start).max(0);
        let off = (pass.start + k.off).min(last) - range.start;
        // One released on the first sample of the range is still a note, of a tick.
        if off < on || on >= last - range.start {
            continue;
        }
        let lap = range.len();
        let (from, to) = (on % lap, off - on / lap * lap);
        // One pressed on the last tick still plays.
        let start = tick(from).min(tick(lap) - 1).max(0);
        out.push((k.pitch, start, (tick(to.min(lap)) - start).max(1), k.velocity));
        // Held for a whole round or longer, it sounds all through the loop.
        let rest = if off - on >= lap { start } else { tick(to - lap) };
        if to > lap && rest > 0 {
            out.push((k.pitch, 0, rest, k.velocity));
        }
    }
    out.sort_unstable();
    out
}

fn import(e: &mut Engine, d: &mut Dice, dir: &Path) -> Result<Option<Done>, Wrong> {
    let before = e.session_arc();
    let song = before.sample_rate.hz();
    let rate = d.of(&[song, song, 22_050, 44_100, 88_200, 96_000]).unwrap_or(song);
    let channels = d.of(&[1, 1, 2, 2, 6]).unwrap_or(1);
    let (format, kind) =
        d.of(&[(EncodeFormat::Wav, "wav"), (EncodeFormat::Aiff, "aif"), (EncodeFormat::Flac, "flac")]).unwrap_or((EncodeFormat::Wav, "wav"));
    let depth = d.of(&[BitDepth::Int16, BitDepth::Int24]).unwrap_or(BitDepth::Int24);
    let known = Known::new(d.next(), rate, song, channels, d.below(30_000) + 1_000);
    let bytes =
        craft_audio::encode(&AudioBuffer { sample_rate: rate, channels: known.channels.clone() }, &EncodeOptions::new(format).with_bit_depth(depth))
            .unwrap();
    // Some files have the same name as one before them, in another folder.
    let folder = dir.join("Imports").join(d.next().to_string());
    std::fs::create_dir_all(&folder).unwrap();
    let path = folder.join(format!("Loop {}.{kind}", d.below(3)));
    std::fs::write(&path, bytes).unwrap();
    let audio: Vec<u64> = before.tracks.iter().filter(|t| t.kind == TrackKind::Audio).map(|t| t.id.0).collect();
    let (onto, at, link) = (d.of(&audio).filter(|_| d.yes()), place(d, &before), d.below(3) == 0);
    let what = format!("import {channels} channels of {} samples at {rate} from {kind} onto {onto:?} at {at}, link {link}", known.frames());
    let mut p = json!({"path": path.to_string_lossy(), "at": at, "link": link});
    if let Some(track) = onto {
        p["track"] = json!(track);
    }
    let done = match e.execute("file.import_audio", &p) {
        Ok(done) => done,
        // A link needs a file the session can open again as it is.
        Err(_) if link => return Ok(None),
        Err(why) => return wrong("an import is refused", format!("{what}: {why}")),
    };
    let id = |name: &str| done["imported"][0][name].as_u64().unwrap_or(u64::MAX);
    let s = e.session();
    let Some(c) = s.track(TrackId(id("track"))).and_then(|t| t.clips().iter().find(|c| c.id.0 == id("clip"))) else {
        return wrong("an imported clip is lost", what);
    };
    let kept = Kept(vec![(SourceId(id("source")), known.clone(), 0)]);
    let length = s.source(SourceId(id("source"))).map_or(0, |x| i64::try_from(x.frames).unwrap_or(0));
    if !matches!(c.content, ClipContent::Audio { source, offset: 0 } if source.0 == id("source")) || (c.start, c.length) != (at, length) {
        return wrong("an import isn't where it was put", format!("{what}: clip at {} for {} of {length}", c.start, c.length));
    }
    if let Some(how) = kept.changed(s) {
        return wrong("an import holds other audio than its file", format!("{what}: {how}"));
    }
    Ok(Some(Done { what, kept }))
}
