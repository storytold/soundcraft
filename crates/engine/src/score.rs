//! Notation: MIDI tracks as measures of notes and rests, for the Score Editor, File > Print Score and MusicXML files.
//!
//! What was played is written as a musician would read it: starts and ends go to the nearest place of a grid that is
//! chosen beat by beat (halves or thirds), short gaps between notes aren't written as rests, notes are spelled in the key,
//! and a track with two hands gets two staves. Nothing of this changes the MIDI notes: each note head knows which one it is.

mod keys;
mod places;
mod rhythm;
mod voices;
mod xml;

pub use keys::{Key, NAMES as KEY_NAMES};
pub use places::pitch_at;
pub use xml::musicxml;

/// A4 pages of a MusicXML score, as a PDF file.
pub fn pdf(xml: &str) -> Option<Vec<u8>> {
    let mut engraver = soundcraft_engrave::Engraver::new()?;
    let pages = engraver.pages(xml, &soundcraft_engrave::Paper::A4)?;
    Some(soundcraft_engrave::pdf(&pages))
}

use rhythm::{Beat, Meter};
use soundcraft_model::{ClipContent, ClipId, Session, TrackId, TrackKind};
use soundcraft_time::TICKS_PER_QUARTER;

/// Score units in a quarter note: its 64ths and its thirds, down to those of a sixteenth, are whole.
pub const QUARTER: i64 = 96;
/// Ticks per score unit.
pub const UNIT: i64 = TICKS_PER_QUARTER / QUARTER;
/// Upper bound on measures, so a hostile session cannot make a huge document.
const MAX_MEASURES: usize = 2000;
/// Upper bound on notes collected per part.
const MAX_NOTES_PER_PART: usize = 100_000;

/// The clef and staves of a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Clef {
    Treble,
    Bass,
    /// The treble clef of a guitar or a tenor, which sounds an octave lower.
    TrebleDown,
    /// The bass clef of a bass guitar or a double bass, which sounds an octave lower.
    BassDown,
    Alto,
    Piano,
}

impl Clef {
    pub const ALL: [(&'static str, Self); 6] = [
        ("treble", Self::Treble),
        ("bass", Self::Bass),
        ("piano", Self::Piano),
        ("treble_8", Self::TrebleDown),
        ("bass_8", Self::BassDown),
        ("alto", Self::Alto),
    ];

    pub fn of_name(name: &str) -> Option<Self> {
        Self::ALL.iter().find(|c| c.0 == name).map(|c| c.1)
    }

    pub fn staves(self) -> usize {
        if self == Self::Piano { 2 } else { 1 }
    }

    /// The clef of staff `n`, the upper one first.
    pub fn staff(self, n: usize) -> Self {
        match (self, n) {
            (Self::Piano, 0) => Self::Treble,
            (Self::Piano, _) => Self::Bass,
            _ => self,
        }
    }
}

/// Score Setup (File > Score Setup...). Stored in the session's edit flags and values.
#[derive(Debug, Clone, PartialEq)]
pub struct ScoreSetup {
    pub title: String,
    pub composer: String,
    /// 0 for as many as fit.
    pub bars_per_system: u32,
    pub show_track_names: bool,
    /// The shortest note written, as a part of a whole note: 8, 16 or 32.
    pub finest: u32,
    pub triplets: bool,
}

const TITLE_KEY: &str = "score.title=";
const COMPOSER_KEY: &str = "score.composer=";
const CLEF_KEY: &str = "score.clef.";
pub const FINEST: [u32; 3] = [8, 16, 32];

impl ScoreSetup {
    pub fn from_session(s: &Session) -> Self {
        let text = |key: &str| s.edit.flags.iter().find_map(|f| f.strip_prefix(key)).map(str::to_string);
        let bars = s.edit.value("score.bars_per_system", 0.0);
        let finest = s.edit.value("score.finest", 16.0);
        Self {
            title: text(TITLE_KEY).unwrap_or_else(|| s.name.clone()),
            composer: text(COMPOSER_KEY).unwrap_or_default(),
            bars_per_system: if bars.is_finite() { bars.clamp(0.0, 16.0) as u32 } else { 0 },
            show_track_names: !s.edit.flag("score.hide_names"),
            finest: FINEST.into_iter().find(|f| (f64::from(*f) - finest).abs() < 0.5).unwrap_or(16),
            triplets: !s.edit.flag("score.no_triplets"),
        }
    }

    pub fn store(&self, s: &mut Session) {
        s.edit.flags.retain(|f| !f.starts_with(TITLE_KEY) && !f.starts_with(COMPOSER_KEY));
        let clean = |t: &str| t.chars().filter(|c| !c.is_control()).take(200).collect::<String>();
        s.edit.flags.insert(format!("{TITLE_KEY}{}", clean(&self.title)));
        s.edit.flags.insert(format!("{COMPOSER_KEY}{}", clean(&self.composer)));
        s.edit.values.insert("score.bars_per_system".into(), f64::from(self.bars_per_system.min(16)));
        s.edit.values.insert("score.finest".into(), f64::from(self.finest));
        s.edit.set_flag("score.hide_names", !self.show_track_names);
        s.edit.set_flag("score.no_triplets", !self.triplets);
    }
}

/// The clef chosen for a track; `None` when the notes choose it.
pub fn clef_of(s: &Session, track: TrackId) -> Option<Clef> {
    let key = format!("{CLEF_KEY}{}=", track.0);
    s.edit.flags.iter().find_map(|f| f.strip_prefix(&key)).and_then(Clef::of_name)
}

pub fn set_clef(s: &mut Session, track: TrackId, clef: Option<Clef>) {
    let key = format!("{CLEF_KEY}{}=", track.0);
    s.edit.flags.retain(|f| !f.starts_with(&key));
    if let Some((name, _)) = Clef::ALL.iter().find(|c| Some(c.1) == clef) {
        s.edit.flags.insert(format!("{key}{name}"));
    }
}

/// Which MIDI note a head shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NoteRef {
    pub clip: ClipId,
    /// Its index in the clip's sequence.
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    /// In score units from the start of the session.
    pub start: i64,
    pub length: i64,
    pub numerator: u32,
    pub denominator: u32,
    pub key: Key,
    /// Quarter notes a minute, when it is said here.
    pub tempo: Option<f64>,
}

/// How long a note or rest is written: a part of a whole note, dotted or not, and in thirds or not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Value {
    /// 1 for a whole note, 2 for a half note and so on to 64.
    pub part: u32,
    pub dotted: bool,
    pub triplet: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Head {
    pub note: NoteRef,
    pub id: String,
    pub pitch: u8,
    /// 0 for C to 6 for B.
    pub step: u8,
    pub alter: i8,
    pub octave: i32,
    /// The sign before it, when it needs one.
    pub sign: Option<i8>,
    pub tie_start: bool,
    pub tie_stop: bool,
}

/// What a beam does at a note, from the eighths' one to the shortest notes'.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BeamAt {
    Begin,
    Continue,
    End,
    Forward,
    Backward,
}

/// A chord, a note or a rest.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub id: String,
    /// In score units from the start of the session.
    pub start: i64,
    pub length: i64,
    pub value: Value,
    /// Empty for a rest.
    pub heads: Vec<Head>,
    pub beams: Vec<BeamAt>,
    pub triplet_start: bool,
    pub triplet_end: bool,
    /// A rest for the whole measure.
    pub whole: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Voice {
    pub staff: usize,
    /// 0 for the one whose rests are written.
    pub number: usize,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub track: TrackId,
    pub name: String,
    pub clefs: Clef,
    /// The voices of each measure.
    pub measures: Vec<Vec<Voice>>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Score {
    /// The number the session shows for its first bar.
    pub first_bar: i64,
    pub bars: Vec<Bar>,
    pub parts: Vec<Part>,
}

/// A note on its way to the page, in score units.
#[derive(Debug, Clone, Copy)]
struct Played {
    note: NoteRef,
    pitch: u8,
    start: i64,
    end: i64,
}

/// The score of the MIDI and instrument tracks `tracks`, or of all of them when empty.
pub fn layout(s: &Session, tracks: &[TrackId], setup: &ScoreSetup) -> Score {
    let mut raw = Vec::new();
    for t in &s.tracks {
        if matches!(t.kind, TrackKind::Midi | TrackKind::Instrument) && (tracks.is_empty() || tracks.contains(&t.id)) {
            raw.push((t.id, t.name.clone(), played(s, t.id)));
        }
    }
    let last = raw.iter().flat_map(|(_, _, n)| n.iter().map(|n| n.end)).max().unwrap_or(0);
    let mut bars = bars(s, last);
    keys::give(s, &mut bars, raw.iter().flat_map(|r| &r.2));
    let parts = raw
        .into_iter()
        .map(|(track, name, notes)| {
            let clefs = clef_of(s, track).unwrap_or_else(|| voices::clefs(&name, &notes));
            let mut staves: Vec<Vec<Played>> = voices::staves(notes, clefs);
            let mut measures = vec![Vec::new(); bars.len()];
            for (staff, notes) in staves.iter_mut().enumerate() {
                let beats = rhythm::quantize(notes, &bars, setup);
                write_staff(&mut measures, staff, notes, &bars, &beats);
            }
            Part { track, name, clefs, measures }
        })
        .collect();
    Score { first_bar: s.tempo.first_bar(), bars, parts }
}

fn write_staff(measures: &mut [Vec<Voice>], staff: usize, notes: &[Played], bars: &[Bar], beats: &[Beat]) {
    let voices = voices::split(notes, beats);
    for (n, (bar, out)) in bars.iter().zip(measures).enumerate() {
        let mut here: Vec<Voice> = voices
            .iter()
            .enumerate()
            .map(|(number, chords)| {
                let mut items = rhythm::fill(bar, chords, beats, number == 0);
                for (k, item) in items.iter_mut().enumerate() {
                    item.id = format!("r{staff}-{n}-{number}-{k}");
                }
                Voice { staff, number, items }
            })
            .filter(|v| v.number == 0 || v.items.iter().any(|i| !i.heads.is_empty()))
            .collect();
        voices::upper_first(&mut here);
        keys::sign(bar.key, &mut here);
        for v in &mut here {
            rhythm::beam(Meter::of(bar), bar.start, &mut v.items);
        }
        out.extend(here);
    }
}

fn played(s: &Session, track: TrackId) -> Vec<Played> {
    let mut notes = Vec::new();
    let Some(t) = s.track(track) else { return notes };
    for c in t.clips() {
        let ClipContent::Midi { sequence } = &c.content else { continue };
        if c.muted {
            continue;
        }
        let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        let end = s.tempo.samples_to_ticks(c.start.saturating_add(c.length), s.sample_rate);
        for (index, n) in sequence.notes.iter().enumerate() {
            if notes.len() >= MAX_NOTES_PER_PART {
                break;
            }
            let start = base.saturating_add(n.start);
            if start < base.max(0) || start >= end || n.length <= 0 || n.pitch > 127 {
                continue;
            }
            let stop = start.saturating_add(n.length).min(end);
            let note = NoteRef { clip: c.id, index };
            notes.push(Played { note, pitch: n.pitch, start: start / UNIT, end: (stop / UNIT).max(start / UNIT + 1) });
        }
    }
    notes.sort_by_key(|n| (n.start, n.pitch));
    notes
}

/// The measures up to `end`, in units.
fn bars(s: &Session, end: i64) -> Vec<Bar> {
    let mut v: Vec<Bar> = Vec::new();
    // Counted from 1, whatever number the session shows for its first bar: a lead-in can start at
    // bar 0 or -1, and near the end of the range bars run out of numbers.
    let mut tempo = s.tempo.clone();
    tempo.set_first_bar(1);
    let mut said = 0.0;
    for bar in 1.. {
        let a = tempo.bar_start_tick(bar);
        let b = tempo.bar_start_tick(bar + 1);
        if b <= a {
            break;
        }
        let m = tempo.meter_at_tick(a);
        let (start, stop) = (a / UNIT, b / UNIT);
        let bpm = tempo.tempo_at_tick(a);
        let changed = (bpm - said).abs() >= 0.5;
        if changed {
            said = bpm;
        }
        v.push(Bar {
            start,
            length: stop - start,
            numerator: m.numerator,
            denominator: m.denominator,
            key: Key::default(),
            tempo: changed.then_some(bpm),
        });
        if stop >= end.max(1) || v.len() >= MAX_MEASURES {
            break;
        }
    }
    v
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests;
