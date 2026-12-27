//! Putting recorded hits on the grid: clips keep their attacks when they are quantized, the gaps that leaves between them
//! are filled from what came before each attack, and the tempo of a recording is found from the time between its hits.

use super::{CommandSpec, bad, clip_ids_param, has_selection};
use crate::{Engine, Result, cmd, edit};
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipId, FadeShape, Session, TrackId};
use soundcraft_time::{Range, Samples};

const ALIGN: &str = "clip.align_beats";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "clip.align_beats",
            "Align Beats to Grid",
            [],
            None,
            "{clips?, sensitivity?: 0.5, strength?: 100 (per cent of the way), fill?: true} — separates audio clips at their attacks, puts each attack on the nearest grid line and, with `fill`, fills the gaps with crossfades. Of several attacks nearest to one line, the nearest goes there and the others keep their distance to it → {pieces, moved, filled, clips}",
            has_selection,
            align
        ),
        cmd!(
            "clip.fill_gaps",
            "Fill Gaps and Crossfade",
            [],
            None,
            "{clips?, crossfade_ms?: 5, longest_ms?: 250} — closes the gaps between neighbouring audio clips by starting the later one earlier in its file, and crossfades them before its attack → {filled}",
            has_selection,
            fill_gaps
        ),
    ]
}

/// Moves clips by the amounts in `moves` so that each keeps its beginning, where its attack is: one that would reach into
/// the next gives up its end. What overlapped before, as over a crossfade, goes on overlapping as much.
pub(super) fn move_keeping_starts(s: &mut Session, moves: &[(ClipId, Samples)]) -> usize {
    let mut rows: Vec<(TrackId, ClipId, Range, Samples)> =
        moves.iter().filter_map(|(id, by)| s.find_clip(*id).filter(|(_, c)| !edit::locked(c)).map(|(t, c)| (t, *id, c.range(), *by))).collect();
    rows.sort_by_key(|(t, _, r, _)| (t.0, r.start, r.end));
    for pair in rows.windows(2) {
        let [(track, id, a, by), (next_track, _, b, next_by)] = pair else { continue };
        let (start, next) = (a.start.saturating_add(*by), b.start.saturating_add(*next_by));
        let limit = next.saturating_add((a.end - b.start).max(0));
        if track == next_track
            && next > start
            && start.saturating_add(a.len()) > limit
            && let Some(c) = s.find_clip_mut(*id)
        {
            c.trim_end_to(a.start.saturating_add(limit - start));
        }
    }
    // Away from each other: those that go later from the last on, then those that go earlier from the first on.
    let later = rows.iter().rev().filter(|r| r.3 > 0);
    let order: Vec<ClipId> = later.chain(rows.iter().filter(|r| r.3 < 0)).map(|r| r.1).collect();
    edit::move_clips_in_turn(s, &order, |_, id| rows.iter().find(|r| r.1 == id).map(|r| r.3))
}

fn audio_clips(e: &Engine, p: &Value) -> Vec<(TrackId, Clip)> {
    let s = e.session();
    let mut seen = std::collections::HashSet::new();
    let ids = clip_ids_param(e, p).into_iter().filter(|id| seen.insert(*id));
    ids.filter_map(|id| s.find_clip(id).map(|(t, c)| (t, c.clone()))).filter(|(_, c)| c.is_audio() && !edit::locked(c)).collect()
}

/// How far each of the attacks at `hits` goes to the grid.
fn to_grid(hits: &[Samples], strength: f64, line: impl Fn(Samples) -> Samples) -> Vec<Samples> {
    let mut by: Vec<Samples> = Vec::with_capacity(hits.len());
    let lines: Vec<Samples> = hits.iter().map(|h| line(*h)).collect();
    let mut i = 0;
    while i < hits.len() {
        let same = lines[i..].iter().take_while(|l| **l == lines[i]).count();
        let nearest = hits[i..i + same].iter().map(|h| lines[i] - h).min_by_key(|d| d.abs()).unwrap_or(0);
        by.extend(std::iter::repeat_n((nearest as f64 * strength).round() as Samples, same));
        i += same;
    }
    by
}

fn align(e: &mut Engine, p: &Value) -> Result<Value> {
    let number = |key: &str, default: f64| p.get(key).and_then(Value::as_f64).filter(|x| x.is_finite()).unwrap_or(default);
    let (sensitivity, strength) = (number("sensitivity", 0.5).clamp(0.0, 1.0), number("strength", 100.0).clamp(0.0, 100.0) / 100.0);
    let clips = audio_clips(e, p);
    if clips.is_empty() {
        return Err(bad(ALIGN, "select audio clips first"));
    }
    // All are listened to before one is cut, so a file that can't be read leaves everything as it was.
    let mut found = Vec::with_capacity(clips.len());
    for (track, clip) in &clips {
        found.push(attacks_in(e.session(), *track, clip, sensitivity)?);
    }
    if found.iter().all(Vec::is_empty) {
        return Err(bad(ALIGN, "no attacks were found; raise the sensitivity"));
    }
    let s = e.session_mut();
    let (mut moves, mut pieces) = (Vec::new(), Vec::new());
    for ((track, clip), hits) in clips.iter().zip(&found) {
        edit::separate_at_each(s, *track, hits);
        let inside = |c: &&Clip| c.is_audio() && c.start >= clip.start && c.end() <= clip.end();
        let parts: Vec<(ClipId, Samples)> =
            s.track(*track).map_or(Vec::new(), |t| t.clips().iter().filter(inside).map(|c| (c.id, c.start)).collect());
        let by = to_grid(hits, strength, |h| s.snap_to_grid_excluding(h, &[]));
        moves.extend(hits.iter().zip(by).filter_map(|(h, by)| parts.iter().find(|c| c.1 == *h).map(|c| (c.0, by))));
        pieces.extend(parts.into_iter().map(|c| c.0));
    }
    let moved = move_keeping_starts(s, &moves);
    pieces.retain(|id| s.find_clip(*id).is_some());
    let filled = if p.get("fill").and_then(Value::as_bool).unwrap_or(true) { fill(s, &pieces, Gaps::default()) } else { 0 };
    s.edit.selected_clips.clone_from(&pieces);
    Ok(json!({"pieces": pieces.len(), "moved": moved, "filled": filled, "clips": pieces}))
}

/// Where the sound of `clip` begins again and again: its attacks, by their session positions, without those too soft beside
/// the loudest to be meant. `sensitivity` is 0 to 1.
pub fn attacks_in(s: &Session, track: TrackId, clip: &Clip, sensitivity: f64) -> Result<Vec<Samples>> {
    let mut alone = s.clone();
    alone.edit.set_flag(&format!("clip_fx.bypass.{}", clip.id.0), true);
    if let Some(list) = alone.track_mut(track).and_then(|t| t.playlist_mut()) {
        let bare =
            Clip { muted: false, gain_db: 0.0, gain_env: Vec::new(), fade_in: Default::default(), fade_out: Default::default(), ..clip.clone() };
        list.clips = vec![bare];
    }
    let hits = crate::io::transients_in(&alone, track, clip.range(), sensitivity as f32)?;
    let sound = crate::io::render_track_checked(&alone, track, clip.range(), &clip.name, soundcraft_mix::render_clips)?;
    let long = s.sample_rate.samples(0.03);
    let loud = |at: Samples| {
        let from = usize::try_from(at - clip.start).unwrap_or(0);
        let part = sound.iter().filter_map(|c| c.get(from..(from + long as usize).min(c.len())));
        part.flatten().fold(0.0_f32, |m, x| m.max(x.abs()))
    };
    let hits: Vec<(Samples, f32)> = hits.into_iter().filter(|h| (clip.start..clip.end()).contains(h)).map(|h| (h, loud(h))).collect();
    let loudest = hits.iter().fold(0.0_f32, |m, h| m.max(h.1));
    // 20 to 60 dB softer.
    let least = loudest * soundcraft_dsp::db_to_gain(-20.0 - 40.0 * sensitivity as f32);
    Ok(hits.into_iter().filter(|h| h.1 >= least).map(|h| h.0).collect())
}

/// The gaps that are filled, in seconds.
struct Gaps {
    crossfade: f64,
    longest: f64,
}

impl Default for Gaps {
    fn default() -> Self {
        Gaps { crossfade: 0.005, longest: 0.25 }
    }
}

fn fill_gaps(e: &mut Engine, p: &Value) -> Result<Value> {
    let clips: Vec<ClipId> = audio_clips(e, p).into_iter().map(|(_, c)| c.id).collect();
    if clips.is_empty() {
        return Err(bad("clip.fill_gaps", "select audio clips first"));
    }
    let seconds = |key: &str, default: f64, most: f64| p.get(key).and_then(Value::as_f64).map_or(default, |ms| (ms / 1000.0).clamp(0.0, most));
    let gaps = Gaps { crossfade: seconds("crossfade_ms", 0.005, 0.5), longest: seconds("longest_ms", 0.25, 10.0) };
    Ok(json!({"filled": fill(e.session_mut(), &clips, gaps)}))
}

/// Fills the gaps between neighbours of `clips` on their tracks. Returns how many joins were made.
fn fill(s: &mut Session, clips: &[ClipId], gaps: Gaps) -> usize {
    let (crossfade, longest) = (s.sample_rate.samples(gaps.crossfade).max(1), s.sample_rate.samples(gaps.longest));
    let tracks: Vec<TrackId> = s.tracks.iter().filter(|t| t.clips().iter().any(|c| clips.contains(&c.id))).map(|t| t.id).collect();
    let mut filled = 0;
    for track in tracks {
        let mut on: Vec<Clip> = s.track(track).map_or(Vec::new(), |t| t.clips().to_vec());
        on.sort_by_key(|c| c.start);
        for pair in on.windows(2) {
            let (a, b) = (&pair[0], &pair[1]);
            let gap = b.start - a.end();
            let ours = clips.contains(&a.id) && clips.contains(&b.id) && a.is_audio() && b.is_audio() && !edit::locked(b);
            if !ours || !(0..=longest).contains(&gap) {
                continue;
            }
            filled += usize::from(join(s, track, a.id, b.id, crossfade));
        }
    }
    filled
}

/// Starts `b` where `a` ends, a crossfade earlier, and marks where it began as its sync point.
fn join(s: &mut Session, track: TrackId, a: ClipId, b: ClipId, crossfade: Samples) -> bool {
    let place = |s: &Session, id| s.find_clip(id).map(|(_, c)| c.range());
    let (Some(before), Some(after)) = (place(s, a), place(s, b)) else { return false };
    let attack = after.start;
    edit::trim_clip(s, b, Some(before.end), None, false);
    // Without enough of its file before the attack, `a` plays on instead.
    if place(s, b).is_some_and(|r| r.start > before.end) {
        edit::trim_clip(s, a, None, Some(attack), false);
    }
    let (Some(before), Some(after)) = (place(s, a), place(s, b)) else { return false };
    if before.end != after.start {
        return false;
    }
    let made = edit::create_fades(s, track, Range::new(after.start - crossfade.min(before.len() - 1), after.start + 1), FadeShape::EqualPower);
    if let Some(c) = s.find_clip_mut(b)
        && c.sync_point == 0
        && attack > c.start
    {
        c.sync_point = attack - c.start;
    }
    made.made > 0
}

/// The tempo of hits at `beats`, in beats per minute between 70 and 180: the time between beats that most of the distances
/// between hits are multiples of, however unevenly they were played.
pub(super) fn tempo_of(beats: &[Samples], rate: f64) -> Option<f64> {
    if beats.len() < 3 {
        return None;
    }
    let at: Vec<f64> = beats.iter().map(|b| *b as f64 / rate).collect();
    let mut apart: Vec<f64> = Vec::new();
    for (i, a) in at.iter().enumerate().take(4000) {
        apart.extend(at[i + 1..].iter().map(|b| b - a).take_while(|d| *d <= 4.0).filter(|d| *d > 0.05));
    }
    if apart.is_empty() {
        return None;
    }
    // 1 when all distances are multiples of `period`, about 0 for any other.
    let fits = |period: f64| apart.iter().map(|d| (d / period * std::f64::consts::TAU).cos()).sum::<f64>() / apart.len() as f64;
    let steps = 1200;
    let periods: Vec<(f64, f64)> = (0..=steps)
        .map(|i| {
            let period = 0.15 * (1.2_f64 / 0.15).powf(f64::from(i) / f64::from(steps));
            (period, fits(period))
        })
        .collect();
    let best = periods.iter().map(|p| p.1).fold(f64::MIN, f64::max);
    // The longest that fits nearly as well: halves and thirds of the beat fit too.
    let top = periods.windows(3).filter(|w| w[1].1 >= w[0].1 && w[1].1 >= w[2].1 && w[1].1 >= best * 0.8).map(|w| w[1].0).next_back();
    let period = steady(&at, top.unwrap_or_else(|| periods.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0.5, |p| p.0)));
    let mut bpm = 60.0 / period;
    while bpm < 70.0 {
        bpm *= 2.0;
    }
    while bpm >= 180.0 {
        bpm /= 2.0;
    }
    Some((bpm * 100.0).round() / 100.0)
}

/// `period` as the hits keep it from the first to the last, each counted from the ones before.
fn steady(at: &[f64], period: f64) -> f64 {
    let (mut period, mut beat, mut last) = (period, 0.0, at[0]);
    let (mut n, mut sum_b, mut sum_t, mut sum_bb, mut sum_bt) = (1.0, 0.0, 0.0, 0.0, 0.0);
    for t in &at[1..] {
        // From where the line through the hits so far has the last beat.
        let expected = if n > 3.0 { (sum_t - period * sum_b) / n + period * beat } else { last - at[0] };
        let step = ((t - at[0] - expected) / period).round();
        beat += step;
        last = *t;
        let x = t - at[0];
        n += 1.0;
        sum_b += beat;
        sum_t += x;
        sum_bb += beat * beat;
        sum_bt += beat * x;
        let spread = n * sum_bb - sum_b * sum_b;
        if n >= 6.0 && spread > 0.0 {
            let fitted = (n * sum_bt - sum_b * sum_t) / spread;
            // A few hits say little about the tempo.
            if (fitted / period - 1.0).abs() < 0.08 {
                period = fitted;
            }
        }
    }
    period
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{ChannelFormat, FileFormat, TrackKind};

    const LATE: [f64; 16] = [0.0, 0.03, -0.02, 0.04, -0.035, 0.02, 0.045, -0.03, 0.01, -0.04, 0.03, 0.02, -0.02, 0.035, -0.01, 0.04];

    /// Eight seconds of hits on the beats at 120, each as late as [`LATE`] says.
    fn drums() -> (Engine, TrackId, ClipId, Vec<Samples>) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Drums"));
        let hits: Vec<Samples> = LATE.iter().enumerate().map(|(i, late)| ((i as f64 * 0.5 + late) * 48_000.0) as Samples).collect();
        let mut sound = vec![0.0_f32; 8 * 48_000];
        for h in &hits {
            for i in 0..9000.min(sound.len() - *h as usize) {
                sound[*h as usize + i] += (i as f32 * 0.02).sin() * 0.7 * (-(i as f32) / 1500.0).exp() * (1.0 - i as f32 / 9000.0);
            }
        }
        let buffer = AudioBuffer { sample_rate: 48_000, channels: vec![sound] };
        let source = crate::io::add_source(s, "drums.wav", buffer, None, FileFormat::Wav);
        let id = s.new_clip_id();
        edit::place_clip(s, t, Clip::audio(id, "Drums", source, 0, 0, 8 * 48_000));
        e.execute("view.grid", &json!({"value": "1/4"})).unwrap();
        (e, t, id, hits)
    }

    fn heard(e: &Engine, t: TrackId) -> Vec<f32> {
        soundcraft_mix::render_clips(e.session(), t, Range::new(0, 8 * 48_000)).swap_remove(0)
    }

    #[test]
    fn hits_played_unevenly_land_on_the_grid_with_their_attacks_and_no_gaps() {
        let (mut e, t, clip, hits) = drums();
        let before = heard(&e, t);
        let done = e.execute(ALIGN, &json!({"clips": [clip.0]})).unwrap();
        assert_eq!(done["pieces"], 16, "{done}");
        let after = heard(&e, t);
        for (i, h) in hits.iter().enumerate() {
            // The first 30 ms of each hit, within 3 ms of its beat.
            let (from, to) = (*h as usize, i * 24_000);
            let apart = |late: usize| (0..1440).map(|k| (before[from + k] - after[to + late + k]).abs()).fold(0.0, f32::max);
            let (least, late) = (0..144).map(|late| (apart(late), late)).min_by(|a, b| a.0.total_cmp(&b.0)).unwrap();
            assert!(least < 0.02, "hit {i}: {least}");
        }
        let clips = e.session().track(t).unwrap().clips().to_vec();
        for w in clips.windows(2) {
            assert!(w[1].start < w[0].end() && w[0].fade_out.len > 0 && w[1].fade_in.len == w[0].fade_out.len, "a gap or no crossfade");
        }
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(heard(&e, t), before);
    }

    #[test]
    fn quantizing_pieces_never_cuts_an_attack() {
        let (mut e, t, clip, hits) = drums();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 0, "end": 8 * 48_000})).unwrap();
        e.execute("edit.separate_at_transients", &json!({})).unwrap();
        let ids: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
        assert!(ids.len() == hits.len() && ids.contains(&clip.0), "{}", ids.len());
        e.execute("clip.quantize_to_grid", &json!({"clips": ids})).unwrap();
        let starts: Vec<Samples> = e.session().track(t).unwrap().clips().iter().map(|c| c.start).collect();
        assert_eq!(starts, (0..16).map(|i| i * 24_000).collect::<Vec<_>>());
        assert_eq!(e.execute("clip.fill_gaps", &json!({"clips": ids})).unwrap()["filled"], 15);
        // Again: the sync points keep the attacks where they are.
        e.execute("clip.quantize_to_grid", &json!({"clips": ids})).unwrap();
        let at: Vec<Samples> = e.session().track(t).unwrap().clips().iter().map(|c| c.start + c.sync_point).collect();
        assert_eq!(at, starts);
    }

    #[test]
    fn half_the_strength_goes_half_the_way_and_two_on_one_line_stay_apart() {
        let line = |h: Samples| (h as f64 / 1000.0).round() as Samples * 1000;
        assert_eq!(to_grid(&[100, 960, 2300], 0.5, line), [-50, 20, -150]);
        assert_eq!(to_grid(&[900, 1300, 2000], 1.0, line), [100, 100, 0]);
    }

    #[test]
    fn the_tempo_is_found_from_uneven_hits() {
        let beats = |bpm: f64, per_beat: f64, n: usize| -> Vec<Samples> {
            (0..n).map(|i| ((i as f64 * 60.0 / bpm / per_beat + LATE[i % 16] * 0.4 / per_beat) * 48_000.0) as Samples).collect()
        };
        for (bpm, per_beat, n) in [(120.0, 1.0, 16), (120.0, 1.0, 400), (92.0, 2.0, 64), (140.0, 4.0, 300), (174.0, 1.0, 40), (75.0, 1.0, 20)] {
            let found = tempo_of(&beats(bpm, per_beat, n), 48_000.0).unwrap();
            assert!((found - bpm).abs() < 1.2, "{bpm} with {per_beat} hits a beat: {found}");
        }
        let (e, _, _, hits) = drums();
        let found = tempo_of(&hits, e.session().sample_rate.as_f64()).unwrap();
        assert!((found - 120.0).abs() < 1.0, "{found}");
        assert_eq!(tempo_of(&[0, 48_000], 48_000.0), None);
        // Steps left out: beats 1, 2 and 4 of each bar.
        let bars: Vec<Samples> = (0..12).flat_map(|b| [0.0, 1.0, 3.0].map(|x| ((f64::from(b) * 4.0 + x) * 26_181.8) as Samples)).collect();
        assert!((tempo_of(&bars, 48_000.0).unwrap() - 110.0).abs() < 0.5);
    }
}
