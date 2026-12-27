//! Warping an audio clip: points of its sound, its attacks above all, are put elsewhere in time, and what is between two of
//! them is stretched, its pitch kept. The clip plays a rendered file; what it played before, and the points, are kept
//! (`elastic.<clip>.…` in the session's values), so a warp can be changed as often as wanted without losing quality, and
//! `clip.remove_warp` takes it back.

use super::beats::{attacks_in, to_grid};
use super::{CommandSpec, always, bad, clip::warp_original, clip_ids_param, has_selection, spectral::source_sound};
use crate::{Engine, Result, cmd, edit};
use craft_audio::AudioBuffer;
use serde_json::{Value, json};
use soundcraft_dsp::warp::{Method, moved, origin, warp};
use soundcraft_model::{Clip, ClipContent, ClipId, Session, SourceId, TrackId};
use soundcraft_time::{GridValue, Samples};

/// The longest clip that can be warped, in seconds.
const LONGEST: f64 = 3600.0;
/// The most a stretch between two points may be stretched, or squeezed.
const MOST: f64 = 4.0;
/// The nearest two points can be, in seconds.
const NEAREST: f64 = 0.01;

/// A place in the clip's sound before it was warped, and in the clip as it plays, counted from its start.
pub type Point = (Samples, Samples);

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "clip.warp",
            "Warp",
            [],
            None,
            "{clip, points?: [[source, at], …], method?: rhythmic|monophonic|polyphonic} — puts what is `source` samples into the clip's sound, as it was before any warp, `at` samples into the clip, and stretches what is between the points without changing its pitch. The points replace those there were; the clip's ends stay. Points that would stretch the sound more than 4 times are left out. `method` says how it is stretched: rhythmic for drums, monophonic for one voice or instrument, polyphonic for chords and songs; without it, as the clip is already, or as its track's Elastic Audio says → {clip, points, method}",
            always,
            set
        ),
        cmd!(
            "clip.warp_to_grid",
            "Quantize by Stretching",
            [],
            None,
            "{clips?, sensitivity?: 0.5, strength?: 100 (per cent of the way), swing?: 0 (per cent), method?} — finds the attacks of audio clips and puts them on the nearest grid lines, stretching the sound between them; the clips stay whole → {clips, moved}",
            has_selection,
            quantize
        ),
    ]
}

/// A clip as it can be warped.
#[derive(Debug, Clone)]
pub struct Warp {
    pub track: TrackId,
    /// The clip as it was before it was warped: another sound, maybe another length.
    pub original: Clip,
    /// The points in order, the clip's ends first and last.
    pub points: Vec<Point>,
    /// How what is between them is stretched.
    pub method: Method,
}

/// A warped sound made ahead, off the UI thread, for the next `clip.warp` that asks for just it.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub clip: ClipId,
    pub points: Vec<Point>,
    pub method: Method,
    original: ClipContent,
    rate: u32,
    channels: Vec<Vec<f32>>,
}

impl Warp {
    /// Where in the clip what is at `at` of its original sound plays.
    pub fn plays_at(&self, at: Samples) -> Samples {
        moved(&counts(&self.points), at as f64).round() as Samples
    }

    /// Where in the original sound what plays at `at` in the clip comes from.
    pub fn comes_from(&self, at: Samples) -> Samples {
        origin(&counts(&self.points), at as f64).round() as Samples
    }

    pub fn is_plain(&self) -> bool {
        self.points.iter().all(|p| p.0 == p.1)
    }

    /// `points` with the clip's ends and without those that can't be: out of order, or too much stretched.
    pub fn fitting(&self, points: &[Point], rate: f64) -> Vec<Point> {
        let (Some(first), Some(last)) = (self.points.first().copied(), self.points.last().copied()) else { return Vec::new() };
        let near = (NEAREST * rate) as Samples;
        let mut all: Vec<Point> = points.iter().copied().filter(|p| p.0 > first.0 && p.0 < last.0).collect();
        all.sort_unstable();
        all.dedup_by_key(|p| p.0);
        all.insert(0, first);
        all.push(last);
        let wrong = |a: Point, b: Point| {
            let (had, has) = ((b.0 - a.0) as f64, (b.1 - a.1) as f64);
            b.0 - a.0 < near || b.1 - a.1 < near || has > had * MOST || has * MOST < had
        };
        while let Some(i) = all.windows(2).position(|w| wrong(w[0], w[1])).filter(|_| all.len() > 2) {
            // Of the two, the one that was moved further goes.
            let by = |k: usize| if k == 0 || k == all.len() - 1 { -1 } else { (all[k].1 - all[k].0).abs() };
            let out = if by(i) > by(i + 1) { i } else { i + 1 };
            all.remove(if out == all.len() - 1 { i } else { out });
        }
        all
    }
}

fn counts(points: &[Point]) -> Vec<(usize, usize)> {
    points.iter().map(|p| (p.0.max(0) as usize, p.1.max(0) as usize)).collect()
}

fn stored(s: &Session, id: ClipId, key: &str) -> Option<Samples> {
    s.edit.values.get(&format!("elastic.{}.{key}", id.0)).map(|v| *v as Samples)
}

/// How clip `id` is stretched: as was chosen for it, else as its track says.
fn method_of(s: &Session, track: TrackId, id: ClipId) -> Method {
    if let Some(chosen) = stored(s, id, "method").and_then(|i| Method::ALL.get(usize::try_from(i).ok()?).copied()) {
        return chosen;
    }
    s.track(track).and_then(|t| track_method(t.elastic.as_deref())).unwrap_or_default()
}

/// The method an Elastic Audio algorithm of a track stands for.
pub(super) fn track_method(algorithm: Option<&str>) -> Option<Method> {
    match algorithm? {
        "x-form" => Some(Method::Polyphonic),
        id => Method::from_id(id),
    }
}

fn method_param(p: &Value, command: &str) -> Result<Option<Method>> {
    let Some(id) = p.get("method") else { return Ok(None) };
    let method = id.as_str().and_then(Method::from_id);
    method.map(Some).ok_or_else(|| bad(command, "`method` must be rhythmic, monophonic or polyphonic"))
}

/// Clip `id` with its original sound and its points: just its ends when it isn't warped. `None` when it is no audio clip.
pub fn warp_of(s: &Session, id: ClipId) -> Option<Warp> {
    let (track, c) = s.find_clip(id).filter(|(_, c)| c.is_audio())?;
    let method = method_of(s, track, id);
    let plain = || Warp { track, original: c.clone(), points: vec![(0, 0), (c.length, c.length)], method };
    let Some(before) = warp_original(s, id) else { return Some(plain()) };
    let mut original = c.clone();
    before.put_back(&mut original);
    let out = stored(s, id, "out").map(|out| SourceId(out as u64));
    let ours = out.is_some() && c.source() == out;
    if out.is_some() && !ours {
        // Its sound was edited since.
        return Some(plain());
    }
    let mut points = vec![(0, 0)];
    if ours {
        let count = stored(s, id, "points").unwrap_or(0);
        points.extend((0..count).filter_map(|i| Some((stored(s, id, &format!("from.{i}"))?, stored(s, id, &format!("to.{i}"))?))));
        points.push((original.length, stored(s, id, "long")?));
    } else {
        // Stretched as a whole by Elastic Properties.
        points.push((original.length, soundcraft_time::to_samples(original.length as f64 * s.edit.value(&format!("elastic.{}.ratio", id.0), 1.0))));
    }
    let long = points.last().map_or(0, |p| p.1);
    let offset = c.source_offset();
    let rendered = ours || (offset == 0 && c.length == long);
    if !rendered
        || (c.stretch - 1.0).abs() > 1e-9
        || offset < 0
        || offset + c.length > long
        || points.windows(2).any(|w| w[1].0 <= w[0].0 || w[1].1 <= w[0].1)
    {
        // Changed since in ways the points don't tell: it is warped from how it sounds now.
        return Some(plain());
    }
    let whole = Warp { track, original, points, method };
    Some(if offset == 0 && c.length == long { whole } else { trimmed(whole, offset, c.length) })
}

/// A warp of which only `length` samples from `offset` on are left.
fn trimmed(w: Warp, offset: Samples, length: Samples) -> Warp {
    let (from, to) = (w.comes_from(offset), w.comes_from(offset + length).min(w.original.length));
    let mut original = Clip { start: 0, gain_env: Vec::new(), ..w.original };
    original.trim_end_to(to.max(from + 1));
    original.trim_start_to(from);
    let inside = w.points.iter().filter(|p| p.1 > offset && p.1 < offset + length && p.0 > from && p.0 < to);
    let mut points = vec![(0, 0)];
    points.extend(inside.map(|p| (p.0 - from, p.1 - offset)));
    points.push((original.length, length));
    Warp { track: w.track, original, points, method: w.method }
}

/// The session with clip `id` playing its original sound.
fn with_original(s: &Session, id: ClipId, w: &Warp) -> Session {
    let mut alone = s.clone();
    if let Some(c) = alone.find_clip_mut(id) {
        c.content = w.original.content.clone();
        (c.length, c.stretch) = (w.original.length, w.original.stretch);
        c.clamp_fades();
    }
    alone
}

/// The attacks in the original sound of clip `id`, from its start.
pub fn attacks_of(s: &Session, id: ClipId, sensitivity: f64) -> Result<Vec<Samples>> {
    let w = warp_of(s, id).ok_or_else(|| bad("clip.warp", "select an audio clip"))?;
    let alone = with_original(s, id, &w);
    let (track, clip) = alone.find_clip(id).ok_or_else(|| bad("clip.warp", "clip not found"))?;
    Ok(attacks_in(&alone, track, clip, sensitivity)?.into_iter().map(|at| at - clip.start).collect())
}

/// The original sound of clip `id` as `points` place it.
fn make(s: &Session, id: ClipId, w: &Warp, (points, method): (Vec<Point>, Method), command: &str) -> Result<Prepared> {
    let sound = |s: &Session| source_sound(s, id, LONGEST).map_err(|why| bad(command, super::audio_edit::bare(&why.to_string())));
    let before = sound(&with_original(s, id, w))?;
    // Between points that didn't move, the clip sounds as it did.
    let earlier = if w.is_plain() || w.method != method { None } else { Some(sound(s)?.channels) };
    let was = counts(&w.points);
    let channels = warp(&before.channels, before.rate, &counts(&points), method, earlier.as_deref().map(|sound| (sound, was.as_slice())));
    Ok(Prepared { clip: id, points, method, original: w.original.content.clone(), rate: before.rate, channels })
}

/// What a warp is made ahead for.
#[derive(Debug, Clone)]
pub enum Wanted {
    Points(Vec<Point>),
    /// The attacks on the grid: sensitivity, strength and swing, 0 to 1.
    Grid([f64; 3]),
}

/// Makes the sound for a `clip.warp` that puts clip `id` as `wanted`, which can take seconds; [`Engine::offer_warp`] then hands
/// it over.
pub fn prepare(s: &Session, id: ClipId, wanted: Wanted, method: Method) -> Result<Prepared> {
    const ID: &str = "clip.warp";
    let w = warp_of(s, id).ok_or_else(|| bad(ID, "select an audio clip"))?;
    let points = match wanted {
        Wanted::Points(points) => w.fitting(&points, s.sample_rate.as_f64()),
        Wanted::Grid(how) => on_grid(s, id, &w, how)?.ok_or_else(|| bad(ID, "no attacks were found; raise the sensitivity"))?,
    };
    if points.iter().all(|p| p.0 == p.1) {
        return Ok(Prepared { clip: id, points, method, original: w.original.content, rate: s.sample_rate.hz(), channels: Vec::new() });
    }
    make(s, id, &w, (points, method), ID)
}

/// Has clip `id` play its original sound as `points` place it.
fn apply(e: &mut Engine, id: ClipId, w: &Warp, (points, method): (Vec<Point>, Method), command: &str) -> Result<()> {
    let ready = e.warped.take().filter(|r| r.clip == id && r.points == points && r.method == method && r.original == w.original.content);
    let s = e.session();
    let now = s.find_clip(id).map(|(_, c)| c.clone()).ok_or_else(|| bad(command, "clip not found"))?;
    if now.edit_locked {
        return Err(bad(command, "the clip is locked"));
    }
    if points == w.points && method == w.method {
        return Ok(());
    }
    let was = counts(&w.points);
    let follow = |at: Samples| moved(&counts(&points), origin(&was, at as f64)).round() as Samples;
    let plain = points.iter().all(|p| p.0 == p.1);
    let mut new = Clip { gain_env: now.gain_env.iter().map(|(at, db)| (follow(*at), *db)).collect(), ..now.clone() };
    new.sync_point = if now.sync_point == 0 { 0 } else { follow(now.sync_point) };
    let long = points.last().map_or(now.length, |p| p.1);
    let mut kept = Vec::new();
    if plain {
        (new.content, new.stretch) = (w.original.content.clone(), w.original.stretch);
    } else {
        let Prepared { rate, channels, .. } = match ready.filter(|r| r.rate == s.sample_rate.hz()) {
            Some(ready) => ready,
            None => make(s, id, w, (points.clone(), method), command)?,
        };
        let folder = crate::io::RenderFolder::for_session(e);
        let ClipContent::Audio { source, offset } = w.original.content else { return Err(bad(command, "select an audio clip")) };
        let out =
            crate::io::add_rendered(e.session_mut(), folder.as_ref(), &format!("{}-Warp", now.name), AudioBuffer { sample_rate: rate, channels });
        (new.content, new.stretch) = (ClipContent::Audio { source: out, offset: 0 }, 1.0);
        let mut keep = |key: String, value: f64| kept.push((format!("elastic.{}.{key}", id.0), value));
        for (key, value) in [("src", source.0 as f64), ("off", offset as f64), ("len", w.original.length as f64), ("stretch", w.original.stretch)] {
            keep(key.into(), value);
        }
        keep("ratio".into(), long as f64 / w.original.length.max(1) as f64);
        keep("out".into(), out.0 as f64);
        keep("method".into(), Method::ALL.iter().position(|m| *m == method).unwrap_or(0) as f64);
        keep("long".into(), long as f64);
        let inner = points.get(1..points.len() - 1).unwrap_or_default();
        keep("points".into(), inner.len() as f64);
        for (i, p) in inner.iter().enumerate() {
            keep(format!("from.{i}"), p.0 as f64);
            keep(format!("to.{i}"), p.1 as f64);
        }
    }
    new.length = long.max(1);
    new.clamp_fades();
    let s = e.session_mut();
    let prefix = format!("elastic.{}.", id.0);
    s.edit.values.retain(|k, _| !k.starts_with(&prefix));
    s.edit.values.extend(kept);
    if let Some(c) = s.find_clip_mut(id) {
        *c = new;
    }
    Ok(())
}

/// Gives a clip warped here the sound it had before, as much of it as it still plays. False when it isn't one.
pub(super) fn take_back(e: &mut Engine, id: ClipId) -> Result<bool> {
    let Some(w) = warp_of(e.session(), id).filter(|w| !w.is_plain() && stored(e.session(), id, "out").is_some()) else { return Ok(false) };
    let long = w.original.length;
    apply(e, id, &w, (vec![(0, 0), (long, long)], w.method), "clip.remove_warp")?;
    Ok(true)
}

fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.warp";
    let id = p.get("clip").and_then(Value::as_u64).map(ClipId).ok_or_else(|| bad(ID, "`clip` required"))?;
    let w = warp_of(e.session(), id).ok_or_else(|| bad(ID, "select an audio clip"))?;
    let method = method_param(p, ID)?.unwrap_or(w.method);
    let point = |v: &Value| Some((v.get(0)?.as_i64()?, v.get(1)?.as_i64()?));
    let points: Option<Vec<Point>> = match p.get("points") {
        None => Some(w.points.clone()),
        Some(list) => list.as_array().and_then(|list| list.iter().map(point).collect()),
    };
    let points = points.ok_or_else(|| bad(ID, "`points` must be a list of [source, at]"))?;
    let points = w.fitting(&points, e.session().sample_rate.as_f64());
    apply(e, id, &w, (points.clone(), method), ID)?;
    Ok(json!({"clip": id.0, "points": points, "method": method.id()}))
}

/// The grid line nearest to `at`, every second one later by `swing` thirds of a step.
fn line(s: &Session, at: Samples, swing: f64) -> Samples {
    let GridValue::Note { .. } = s.edit.grid else { return s.snap_to_grid_excluding(at, &[]) };
    let near = s.snap_to_grid_excluding(at, &[]);
    if swing <= 0.0 {
        return near;
    }
    let step = s.edit.grid.step_samples(near, s.sample_rate, &s.tempo, s.frame_rate).max(1);
    let ticks = |at: Samples| s.tempo.samples_to_ticks(at, s.sample_rate);
    let swung = |line: Samples| {
        let step_ticks = (ticks(line + step) - ticks(line)).max(1);
        let bar = s.tempo.bar_start_tick(s.tempo.bar_beat_at_tick(ticks(line.max(0))).bar);
        let odd = ((ticks(line) - bar) as f64 / step_ticks as f64).round() as i64 % 2 != 0;
        if odd { line + (step as f64 * swing / 3.0).round() as Samples } else { line }
    };
    let around = [near - step, near, near + step].map(|x| swung(s.snap_to_grid_excluding(x, &[])));
    around.into_iter().min_by_key(|x| (x - at).abs()).unwrap_or(near)
}

/// The points that put the attacks of clip `id` on the grid; `None` when it has none.
fn on_grid(s: &Session, id: ClipId, w: &Warp, [sensitivity, strength, swing]: [f64; 3]) -> Result<Option<Vec<Point>>> {
    let start = s.find_clip(id).map_or(0, |(_, c)| c.start);
    let attacks = attacks_of(s, id, sensitivity)?;
    let now: Vec<Samples> = attacks.iter().map(|at| start + w.plays_at(*at)).collect();
    let by = to_grid(&now, strength, |at| line(s, at, swing));
    let points: Vec<Point> = attacks.iter().zip(now.iter().zip(by)).map(|(from, (at, by))| (*from, at + by - start)).collect();
    Ok((!attacks.is_empty()).then(|| w.fitting(&points, s.sample_rate.as_f64())))
}

fn quantize(e: &mut Engine, p: &Value) -> Result<Value> {
    const ID: &str = "clip.warp_to_grid";
    let number = |key: &str, default: f64| p.get(key).and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(default);
    let (sensitivity, strength) = (number("sensitivity", 0.5).clamp(0.0, 1.0), number("strength", 100.0).clamp(0.0, 100.0) / 100.0);
    let swing = number("swing", 0.0).clamp(0.0, 100.0) / 100.0;
    let method = method_param(p, ID)?;
    let mut seen = std::collections::HashSet::new();
    let s = e.session();
    let free = |id: &ClipId| s.find_clip(*id).is_some_and(|(_, c)| c.is_audio() && !edit::locked(c));
    let ids: Vec<ClipId> = clip_ids_param(e, p).into_iter().filter(|id| seen.insert(*id) && free(id)).collect();
    if ids.is_empty() {
        return Err(bad(ID, "select audio clips first"));
    }
    // All are planned before one is changed, so a file that can't be read leaves everything as it was.
    let mut plans = Vec::with_capacity(ids.len());
    for id in ids {
        let Some(w) = warp_of(s, id) else { continue };
        if let Some(points) = on_grid(s, id, &w, [sensitivity, strength, swing])? {
            plans.push((id, w, points));
        }
    }
    if plans.is_empty() {
        return Err(bad(ID, "no attacks were found; raise the sensitivity"));
    }
    let (mut moved, mut clips) = (0, Vec::new());
    for (id, w, points) in plans {
        moved += points.len().saturating_sub(2);
        let method = method.unwrap_or(w.method);
        apply(e, id, &w, (points, method), ID)?;
        clips.push(id.0);
    }
    Ok(json!({"clips": clips, "moved": moved}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, FileFormat, TrackKind};
    use soundcraft_time::Range;

    const LATE: [i64; 8] = [0, 1400, -900, 1900, -1600, 900, 2100, -1400];

    /// Four seconds of hits near the beats at 120, as late as [`LATE`] says, in a clip at two seconds.
    fn drums() -> (Engine, TrackId, u64) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Drums"));
        let mut sound = vec![0.0_f32; 192_000];
        for (i, late) in LATE.iter().enumerate() {
            let at = (i as i64 * 24_000 + late) as usize;
            for k in 0..9000 {
                sound[at + k] += (k as f32 * 0.05).sin() * 0.7 * (-(k as f32) / 1500.0).exp();
            }
        }
        let source = crate::io::add_source(s, "d.wav", AudioBuffer { sample_rate: 48_000, channels: vec![sound] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        edit::place_clip(s, t, Clip::audio(id, "Drums", source, 0, 96_000, 192_000));
        e.execute("view.grid", &json!({"value": "1/4"})).unwrap();
        (e, t, id.0)
    }

    fn heard(e: &Engine, t: TrackId) -> Vec<f32> {
        soundcraft_mix::render_clips(e.session(), t, Range::new(96_000, 288_000)).swap_remove(0)
    }

    fn clip(e: &Engine, id: u64) -> Clip {
        e.session().find_clip(ClipId(id)).unwrap().1.clone()
    }

    /// Where each hit begins, by the first loud sample after a quiet time.
    fn hits(sound: &[f32]) -> Vec<i64> {
        let mut found: Vec<i64> = Vec::new();
        for (i, x) in sound.iter().enumerate() {
            if x.abs() > 0.1 && found.last().is_none_or(|l| i as i64 - l > 12_000) {
                found.push(i as i64);
            }
        }
        found
    }

    #[test]
    fn attacks_are_stretched_onto_the_grid_in_one_whole_clip() {
        let (mut e, t, id) = drums();
        let before = heard(&e, t);
        let done = e.execute("clip.warp_to_grid", &json!({"clips": [id]})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips().len(), 1, "{done}");
        assert_eq!(clip(&e, id).length, 192_000);
        let at = hits(&heard(&e, t));
        assert_eq!(at.len(), 8);
        for (i, at) in at.iter().enumerate() {
            assert!((at - i as i64 * 24_000).abs() < 150, "hit {i} at {at}");
        }
        // Again, with half the way of a swing: the points go from the original, not from the stretched sound.
        e.execute("clip.warp_to_grid", &json!({"clips": [id], "swing": 50})).unwrap();
        let at = hits(&heard(&e, t));
        for (i, at) in at.iter().enumerate() {
            let line = i as i64 * 24_000 + if i % 2 == 1 { 4000 } else { 0 };
            assert!((at - line).abs() < 150, "hit {i} at {at}");
        }
        e.execute("clip.remove_warp", &json!({"clips": [id]})).unwrap();
        assert_eq!(heard(&e, t), before);
        assert!(!e.session().edit.values.keys().any(|k| k.starts_with("elastic.")));
        for _ in 0..3 {
            e.execute("edit.undo", &json!({})).unwrap();
        }
        assert_eq!(heard(&e, t), before);
    }

    #[test]
    fn a_point_moves_what_is_around_it_and_the_volume_points_go_along() {
        let (mut e, t, id) = drums();
        let before = heard(&e, t);
        let hit = 24_000 + 1400;
        e.session_mut().find_clip_mut(ClipId(id)).unwrap().gain_env = vec![(0, 0.0), (hit, 0.0), (192_000, 0.0)];
        let attacks = attacks_of(e.session(), ClipId(id), 0.5).unwrap();
        assert_eq!(attacks.len(), 8);
        let points = json!([[attacks[0], attacks[0]], [attacks[1], attacks[1] + 5000], [attacks[2], attacks[2]]]);
        e.execute("clip.warp", &json!({"clip": id, "points": points})).unwrap();
        let after = heard(&e, t);
        assert_eq!(after[attacks[2] as usize..], before[attacks[2] as usize..]);
        assert!((hits(&after)[1] - hits(&before)[1] - 5000).abs() < 3);
        assert!((clip(&e, id).gain_env[1].0 - hit - 5000).abs() < 200, "{:?}", clip(&e, id).gain_env);
        // Back where it was, the clip plays its own file again.
        e.execute("clip.warp", &json!({"clip": id, "points": []})).unwrap();
        assert_eq!(heard(&e, t), before);
        assert_eq!(clip(&e, id).source(), warp_of(e.session(), ClipId(id)).unwrap().original.source());
    }

    #[test]
    fn a_method_is_chosen_for_the_clip_or_by_its_track_and_a_sound_made_ahead_is_used() {
        let (mut e, t, id) = drums();
        assert_eq!(warp_of(e.session(), ClipId(id)).unwrap().method, Method::Rhythmic);
        e.execute("track.elastic", &json!({"tracks": [t.0], "algorithm": "x-form"})).unwrap();
        assert_eq!(warp_of(e.session(), ClipId(id)).unwrap().method, Method::Polyphonic);
        let ready = prepare(e.session(), ClipId(id), Wanted::Grid([0.5, 1.0, 0.0]), Method::Monophonic).unwrap();
        let points = ready.points.clone();
        // By itself, then with the sound made ahead: the same.
        e.execute("clip.warp", &json!({"clip": id, "points": points, "method": "monophonic"})).unwrap();
        let alone = heard(&e, t);
        e.execute("edit.undo", &json!({})).unwrap();
        e.offer_warp(ready);
        let done = e.execute("clip.warp", &json!({"clip": id, "points": points, "method": "monophonic"})).unwrap();
        assert!(heard(&e, t) == alone && done["method"] == "monophonic");
        assert_eq!(warp_of(e.session(), ClipId(id)).unwrap().method, Method::Monophonic, "kept with the clip");
        assert!(hits(&alone).iter().enumerate().all(|(i, at)| (at - i as i64 * 24_000).abs() < 150));
        // Another method makes the same points sound anew.
        e.execute("clip.warp", &json!({"clip": id, "method": "polyphonic"})).unwrap();
        let w = warp_of(e.session(), ClipId(id)).unwrap();
        assert!(w.method == Method::Polyphonic && w.points == points && heard(&e, t) != alone);
        assert!(e.execute("clip.warp", &json!({"clip": id, "method": "loud"})).is_err());
    }

    #[test]
    fn a_trimmed_warp_goes_on_from_its_points_and_impossible_ones_are_left_out() {
        let (mut e, t, id) = drums();
        e.execute("clip.warp_to_grid", &json!({"clips": [id]})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": id, "start": 96_000 + 36_000, "end": 96_000 + 132_000})).unwrap();
        let w = warp_of(e.session(), ClipId(id)).unwrap();
        assert_eq!((w.points.len(), w.points.last().unwrap().1), (6, 96_000), "{:?}", w.points);
        assert!(w.points[1..5].iter().zip([12_000, 36_000, 60_000, 84_000]).all(|(p, at)| (p.1 - at).abs() < 150), "{:?}", w.points);
        let was = heard(&e, t);
        let mut points = w.points.clone();
        points[2].1 += 3000;
        e.execute("clip.warp", &json!({"clip": id, "points": points})).unwrap();
        let (a, b) = (hits(&was), hits(&heard(&e, t)));
        assert_eq!(a.len(), b.len());
        assert!((b[1] - a[1] - 3000).abs() < 150 && (b[2] - a[2]).abs() < 150, "{a:?} {b:?}");
        // Taken back, it is the part of the recording it was trimmed to.
        e.execute("clip.remove_warp", &json!({"clips": [id]})).unwrap();
        let c = clip(&e, id);
        assert!((c.source_offset() - 36_000).abs() < 3000 && (c.length - 96_000).abs() < 3000, "{} {}", c.source_offset(), c.length);
        e.execute("edit.undo", &json!({})).unwrap();
        // Past the next one, or into nothing.
        let w = warp_of(e.session(), ClipId(id)).unwrap();
        let odd = w.fitting(&[(20_000, 70_000), (30_000, 10_000), (40_000, 40_000)], 48_000.0);
        assert!(odd.windows(2).all(|p| p[1].0 > p[0].0 && p[1].1 > p[0].1), "{odd:?}");
        assert!(e.execute("clip.warp", &json!({"clip": id, "points": [[1]]})).is_err());
        e.session_mut().find_clip_mut(ClipId(id)).unwrap().edit_locked = true;
        assert!(e.execute("clip.warp", &json!({"clip": id, "points": []})).unwrap_err().to_string().contains("locked"));
    }
}
