//! Finding the tempo of a song and putting the session on it: `clip.detect_tempo` listens to an audio clip, and
//! `event.tempo_from_beats` writes the tempos and meter that put bars and beats on what was found.

use super::{CommandSpec, always, bad, clip_id, i64_or, spectral::source_sound};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::tempo;
use soundcraft_model::{ClipId, EditMode, Session};
use soundcraft_time::{SampleRate, Samples, TICKS_PER_QUARTER, TempoMap};

const DETECT: &str = "clip.detect_tempo";
const FOLLOW: &str = "event.tempo_from_beats";
/// The longest clip listened to, in seconds.
const LONGEST: f64 = 3600.0;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            query "clip.detect_tempo",
            "Detect Tempo",
            [],
            None,
            "{clip} — listens to an audio clip of a few seconds or more and finds its tempo and its beats; changes nothing → {bpm, steady: one tempo fits from start to end, range: [slowest, fastest], beats: session positions, first: which of the first four beats likely begins a bar, sure: 0 to 1}",
            always,
            |e, p| {
                let clip = clip_id(p, DETECT)?;
                let f = find(e.session(), clip)?;
                Ok(json!({"bpm": f.bpm, "steady": f.steady, "range": [f.range.0, f.range.1], "beats": f.beats, "first": f.first, "sure": f.sure}))
            }
        ),
        cmd!(
            "event.tempo_from_beats",
            "Set Tempo From Beats",
            [],
            None,
            "{beats: session positions, first?: which of them begins a bar (0), beats_per_bar?: 4, bpm?: one tempo for all; without it each bar gets its own, clip?: moved so that its first bar begins on a bar line; without it nothing moves, and the bars before the first last as long as it takes} — replaces the session's tempos and meters → {bpm, tempos, moved: samples}",
            always,
            follow
        ),
    ]
}

/// What was found in a clip.
#[derive(Debug, Clone, PartialEq)]
pub struct Found {
    pub clip: ClipId,
    /// In beats per minute.
    pub bpm: f64,
    /// One tempo fits from the first beat to the last.
    pub steady: bool,
    pub range: (f64, f64),
    /// Session positions.
    pub beats: Vec<Samples>,
    /// Which of the beats begins a bar.
    pub first: usize,
    /// 0 to 1.
    pub sure: f32,
}

impl Found {
    /// Counted twice as fast, a beat between every two.
    #[must_use]
    pub fn doubled(&self) -> Found {
        let mut beats: Vec<Samples> = self.beats.windows(2).flat_map(|w| [w[0], w[0] + (w[1] - w[0]) / 2]).collect();
        beats.extend(self.beats.last());
        Found { bpm: self.bpm * 2.0, range: (self.range.0 * 2.0, self.range.1 * 2.0), beats, first: self.first * 2, ..self.clone() }
    }

    /// Counted half as fast, every second beat left out, not the first of the bars.
    #[must_use]
    pub fn halved(&self) -> Found {
        let beats = self.beats.iter().skip(self.first % 2).step_by(2).copied().collect();
        Found { bpm: self.bpm / 2.0, range: (self.range.0 / 2.0, self.range.1 / 2.0), beats, first: self.first / 2, ..self.clone() }
    }
}

/// Listens to clip `id`, which can take seconds.
pub fn find(s: &Session, id: ClipId) -> Result<Found> {
    let sound = source_sound(s, id, LONGEST)?;
    let b = tempo::beats(&sound.channels, sound.rate).ok_or_else(|| bad(DETECT, "no beat was found; a few seconds of rhythm at least are needed"))?;
    let beats = b.at.iter().map(|at| sound.range.start + at.round() as Samples).collect();
    Ok(Found { clip: id, bpm: b.bpm, steady: b.steady, range: b.range, beats, first: b.first, sure: b.sure })
}

/// The beats a tempo map is made from.
struct Beats<'a> {
    at: &'a [Samples],
    first: usize,
    per_bar: usize,
    /// One tempo for all.
    bpm: Option<f64>,
    rate: SampleRate,
}

impl Beats<'_> {
    /// The tempo between two of the beats.
    fn between(&self, a: usize, b: usize) -> Option<f64> {
        let (from, to) = (self.at.get(a)?, self.at.get(b)?);
        (b > a && to > from).then(|| 60.0 * (b - a) as f64 / self.rate.seconds(to - from))
    }

    fn overall(&self) -> Option<f64> {
        self.bpm.or_else(|| self.between(0, self.at.len() - 1))
    }

    /// Writes the tempos from the first bar on, which is at `tick`.
    fn write(&self, map: &mut TempoMap, tick: i64) -> std::result::Result<(), soundcraft_time::TimeError> {
        if let Some(bpm) = self.bpm {
            // Not again where it is the tempo already.
            return if map.tempo_at_tick(tick) == bpm { Ok(()) } else { map.set_tempo(tick, bpm) };
        }
        let mut a = self.first;
        while a + 1 < self.at.len() {
            let b = (a + self.per_bar).min(self.at.len() - 1);
            if let Some(bpm) = self.between(a, b) {
                map.set_tempo(tick + (a - self.first) as i64 * TICKS_PER_QUARTER, bpm)?;
            }
            a = b;
        }
        Ok(())
    }
}

fn follow(e: &mut Engine, p: &Value) -> Result<Value> {
    let wrong = |why: &str| bad(FOLLOW, why.to_owned());
    let at: Vec<Samples> = p.get("beats").and_then(Value::as_array).map(|l| l.iter().filter_map(Value::as_i64).collect()).unwrap_or_default();
    if at.len() < 2 || at[0] < 0 || at.windows(2).any(|w| w[1] <= w[0]) {
        return Err(wrong("`beats` must be two positions or more, in order"));
    }
    let bpm = p.get("bpm").and_then(Value::as_f64);
    let (first, per_bar) = (i64_or(p, "first", 0).max(0) as usize, i64_or(p, "beats_per_bar", 4).clamp(1, 32) as usize);
    let rate = e.session().sample_rate;
    let beats = Beats { at: &at, first, per_bar, bpm, rate };
    let begins = *at.get(first).ok_or_else(|| wrong("`first` must be one of the beats"))?;
    let overall = beats.overall().filter(|b| b.is_finite() && *b > 0.0).ok_or_else(|| wrong("the tempo must be above 0"))?;
    let out = |err: soundcraft_time::TimeError| bad(FOLLOW, err.to_string());
    let beat = rate.as_f64() * 60.0 / overall;
    let clip = clip_id(p, FOLLOW).ok();
    let (mut map, by) = if let Some(id) = clip {
        let c = e.session().find_clip(id).map(|(_, c)| c).ok_or_else(|| wrong("clip not found"))?;
        if c.edit_locked {
            return Err(wrong("the clip is locked"));
        }
        // The nearest bar line that leaves room for what is before the first bar.
        let bar = beat * per_bar as f64;
        let least = ((begins - c.start) as f64 / bar - 1e-6).ceil().max(0.0);
        let bars = (begins as f64 / bar).round().max(least);
        let mut map = TempoMap::new(overall, per_bar as u32, 4).map_err(out)?;
        let tick = (bars as i64).saturating_mul(per_bar as i64 * TICKS_PER_QUARTER);
        beats.write(&mut map, tick).map_err(out)?;
        let line = map.tick_to_samples(tick, rate);
        (map, line - begins)
    } else {
        (
            leading(&beats, begins, beat)
                .ok_or_else(|| wrong("the first bar begins too near the session's start for the bars to fit; move the clip instead"))?,
            0,
        )
    };
    map.set_first_bar(e.session().tempo.first_bar());
    let tempos = map.tempos().len();
    e.session_mut().tempo = map;
    if let Some(id) = clip.filter(|_| by != 0) {
        // Just as far, whatever the Edit mode.
        let mode = std::mem::replace(&mut e.session_mut().edit.edit_mode, EditMode::Slip);
        let done = super::edit::move_clips(e, &json!({"clips": [id.0], "by": by}));
        e.session_mut().edit.edit_mode = mode;
        done?;
    }
    Ok(json!({"bpm": overall, "tempos": tempos, "moved": by}))
}

/// The map where the first bar begins at `begins` without moving anything: the beats before it last as long as it takes, and
/// those that don't fill a bar are one of their own.
fn leading(beats: &Beats, begins: Samples, beat: f64) -> Option<TempoMap> {
    let per_bar = beats.per_bar as u32;
    if begins == 0 {
        let mut map = TempoMap::new(120.0, per_bar, 4).ok()?;
        beats.write(&mut map, 0).ok()?;
        return Some(map);
    }
    let before = (begins as f64 / beat).round().max(1.0);
    let lead = before * 60.0 / beats.rate.seconds(begins);
    let short = before as i64 % i64::from(per_bar);
    let mut map = TempoMap::new(lead, if short == 0 { per_bar } else { short as u32 }, 4).ok()?;
    if short != 0 {
        map.set_meter(short * TICKS_PER_QUARTER, per_bar, 4).ok()?;
    }
    beats.write(&mut map, before as i64 * TICKS_PER_QUARTER).ok()?;
    Some(map)
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::Clip;
    use soundcraft_time::BarBeat;

    fn found(beats: Vec<Samples>, first: usize) -> Found {
        Found { clip: ClipId(1), bpm: 100.0, steady: true, range: (100.0, 100.0), beats, first, sure: 1.0 }
    }

    #[test]
    fn counting_twice_or_half_as_fast_keeps_the_first_beat() {
        let f = found(vec![100, 200, 300, 400, 500, 600], 3);
        let twice = f.doubled();
        assert_eq!((twice.bpm, twice.beats.len(), twice.beats[twice.first]), (200.0, 11, 400));
        let half = f.halved();
        assert_eq!((half.bpm, half.beats.clone(), half.beats[half.first]), (50.0, vec![200, 400, 600], 400));
        assert_eq!(twice.halved().beats, f.beats);
    }

    /// Where each bar from the one that `beats[first]` begins starts.
    fn bars(e: &Engine, from: Samples, n: i64) -> Vec<Samples> {
        let s = e.session();
        let first = s.tempo.bar_beat_at(from + 2, s.sample_rate).bar;
        (0..n).map(|b| s.tempo.samples_at_bar_beat(BarBeat { bar: first + b, beat: 1, tick: 0 }, s.sample_rate)).collect()
    }

    #[test]
    fn the_grid_comes_to_the_beats_or_the_clip_to_the_grid() {
        // 100 bpm at 48 kHz: 28,800 samples a beat, the first bar at the second of them.
        let beats: Vec<Samples> = (0..17).map(|i| 9_000 + i * 28_800).collect();
        let mut e = Engine::default();
        e.execute("event.tempo_from_beats", &json!({"beats": beats, "first": 1, "bpm": 100.0})).unwrap();
        let at = bars(&e, beats[1], 4);
        assert!(at.iter().zip([1, 5, 9, 13]).all(|(a, b)| (a - beats[b]).abs() <= 1), "{at:?}");
        assert_eq!(e.session().tempo.tempos().len(), 2);

        let source = crate::io::add_rendered(e.session_mut(), None, "song", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 480_000]] });
        let t = e.execute("track.new", &json!({"kind": "audio", "name": "Song"})).unwrap()["tracks"][0].as_u64().unwrap();
        let id = ClipId(e.session_mut().alloc());
        let clip = Clip::audio(id, "song", source, 0, 5_000, 475_000);
        e.session_mut().track_mut(soundcraft_model::TrackId(t)).unwrap().playlist_mut().unwrap().clips.push(clip);
        e.session_mut().edit.edit_mode = EditMode::Grid;
        let done = e.execute("event.tempo_from_beats", &json!({"beats": beats, "first": 1, "bpm": 100.0, "clip": id.0})).unwrap();
        let moved = done["moved"].as_i64().unwrap();
        let start = e.session().find_clip(id).unwrap().1.start;
        assert_eq!((start, start >= 0, e.session().edit.edit_mode), (5_000 + moved, true, EditMode::Grid));
        assert_eq!((beats[1] + moved) % (4 * 28_800), 0);
        assert_eq!(e.session().tempo.tempos().len(), 1);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((e.session().find_clip(id).unwrap().1.start, e.session().tempo.tempos().len()), (5_000, 2), "one step takes both back");
    }

    #[test]
    fn each_bar_has_the_tempo_it_is_played_at() {
        let mut at = 40_000.0;
        let beats: Vec<Samples> = (0..40)
            .map(|i| {
                at += 24_000.0 + 2_000.0 * f64::from(i).sin();
                at as Samples
            })
            .collect();
        let mut e = Engine::default();
        e.execute("event.tempo_from_beats", &json!({"beats": beats, "first": 2, "beats_per_bar": 3})).unwrap();
        let at = bars(&e, beats[2], 12);
        assert!(at.iter().enumerate().all(|(i, a)| (a - beats[2 + i * 3]).abs() <= 2), "{at:?} {beats:?}");
        for wrong in [
            json!({}),
            json!({"beats": [5]}),
            json!({"beats": [5, 5]}),
            json!({"beats": [0, 9], "first": 7}),
            json!({"beats": [1, 24_000], "bpm": 120.0}),
            json!({"beats": [0, 24_000], "bpm": 0.0}),
        ] {
            assert!(e.execute("event.tempo_from_beats", &wrong).is_err(), "{wrong}");
        }
    }
}
