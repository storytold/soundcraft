//! More Clip menu commands: Regroup, Unloop, Clip Effects bypass/render, Conform to Tempo and
//! Remove Pitch Shift.
use super::{CommandSpec, bad, clip_ids_param, has_selection, str_param};

use super::more_util::{render_stretched, replace_clip};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::follow::part;
use soundcraft_midi::Note;
use soundcraft_model::{Clip, ClipContent, ClipId, Session, TrackId};
use soundcraft_time::{Range, Samples};
use std::collections::{HashMap, HashSet};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "clip.regroup",
            "Regroup",
            ["Clip"],
            Some("Cmd+Alt+R"),
            "{clips?} — puts the clips back into one clip group (reusing their most common group)",
            has_selection,
            regroup
        ),
        cmd!(
            "clip.unloop",
            "Unloop...",
            ["Clip"],
            None,
            "{clips?, mode?: remove|flatten} — remove = keep only the original clip; flatten = keep the copies as ordinary clips",
            has_selection,
            unloop
        ),
        cmd!(
            "clip.effects_set",
            "Set Clip Effects",
            [],
            None,
            "{clips?, params: {name: number}} — stores clip-effect settings on the clips",
            has_selection,
            effects_set
        ),
        cmd!(
            "clip.effects_bypass",
            "Bypass",
            ["Clip", "Clip Effects"],
            None,
            "{clips?, value?: bool} (toggles when omitted)",
            has_selection,
            effects_bypass
        ),
        cmd!(
            "clip.effects_render",
            "Render",
            ["Clip", "Clip Effects"],
            None,
            "{clips?} — renders clip gain and fades into new audio and clears the clip effects",
            has_selection,
            effects_render
        ),
        cmd!(
            "clip.conform_to_tempo",
            "Conform to Tempo",
            ["Clip"],
            None,
            "{clips?, source_bpm?} — stretches audio clips so their length in bars follows the session tempo; the first conform records the clip's tempo. A clip that gets longer overwrites what it reaches, but stops at a locked clip or the next clip conformed with it; `shortened` marks a clip that is shorter than its whole length at this tempo because it had to stop, now or before",
            has_selection,
            conform
        ),
        cmd!(
            "clip.remove_pitch_shift",
            "Remove Pitch Shift",
            ["Clip"],
            None,
            "{clips?} — re-renders vari-speed (stretched) clips with pitch preserved",
            has_selection,
            remove_pitch_shift
        ),
    ]
}

fn regroup(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "clip.regroup", p)?;
    if ids.len() < 2 {
        return Err(bad("clip.regroup", "select two or more clips"));
    }
    let s = e.session_mut();
    let mut counts: std::collections::BTreeMap<u64, usize> = Default::default();
    for id in &ids {
        if let Some(g) = s.find_clip(*id).and_then(|(_, c)| c.group) {
            *counts.entry(g).or_default() += 1;
        }
    }
    let g = counts.iter().max_by_key(|(_, n)| **n).map(|(g, _)| *g).unwrap_or_else(|| s.alloc());
    let mut n = 0;
    for id in &ids {
        if let Some(c) = s.find_clip_mut(*id) {
            c.group = Some(g);
            n += 1;
        }
    }
    Ok(json!({"group": g, "clips": n}))
}

fn same_content(a: &Clip, b: &Clip) -> bool {
    match (&a.content, &b.content) {
        (ClipContent::Audio { source: s1, offset: o1 }, ClipContent::Audio { source: s2, offset: o2 }) => s1 == s2 && o1 == o2,
        (ClipContent::Midi { sequence: q1 }, ClipContent::Midi { sequence: q2 }) => q1 == q2,
        (ClipContent::Video { source: s1, offset: o1 }, ClipContent::Video { source: s2, offset: o2 }) => s1 == s2 && o1 == o2,
        _ => false,
    }
}

/// How long `c` is: MIDI in ticks, as its notes are timed, anything else in samples.
fn size(s: &Session, c: &Clip) -> f64 {
    match c.content {
        ClipContent::Midi { .. } => s.tempo.samples_to_ticks_f(c.end(), s.sample_rate) - s.tempo.samples_to_ticks_f(c.start, s.sample_rate),
        _ => c.length as f64,
    }
}

/// The most ticks that two copies of a MIDI loop differ by because their ends are on whole samples: two samples are less
/// at any usual tempo.
const ROUNDED_TICKS: f64 = 0.25;

/// How much longer clip `a` is than clip `b`, 0 when they are the same. Copies of a MIDI loop at two tempos differ in
/// samples, and so by one can copies at one tempo where a bar is no whole number of them, but not in ticks.
fn longer(s: &Session, a: &Clip, b: &Clip) -> f64 {
    let by = size(s, a) - size(s, b);
    if a.length == b.length || by.abs() < ROUNDED_TICKS { 0.0 } else { by }
}

/// Whether `a` and `b`, which follow each other, are copies of the same material.
fn same_material(s: &Session, clips: &[Clip], a: &Clip, b: &Clip) -> bool {
    let same_loop = a.loop_id.is_some() && a.loop_id == b.loop_id;
    if same_loop && (split_by_notes(s, clips, a) || split_by_notes(s, clips, b)) {
        return false;
    }
    match a.length.abs_diff(b.length) {
        _ if longer(s, a, b) == 0.0 => {
            if same_loop {
                // As long in samples, but not in beats: the tempo changed after the loop was made, or one is a piece of a copy.
                let same_beats = (size(s, a) - size(s, b)).abs() < ROUNDED_TICKS;
                if same_beats || same_content(a, b) { !pieces(s, clips, a, b) } else { !piece_beside_whole(s, clips, a, b) }
            } else {
                same_content(a, b)
            }
        }
        // Copies that an import brought to another tempo or sample rate can differ by a sample or two.
        1 | 2 => same_loop && same_content(a, b) && !pieces(s, clips, a, b),
        _ => false,
    }
}

/// Whether MIDI clip `c` has notes that start at tick `from` or later.
fn has_notes(c: &Clip, from: f64) -> bool {
    matches!(&c.content, ClipContent::Midi { sequence } if sequence.notes.iter().any(|n| n.start as f64 >= from))
}

/// Whether MIDI clip `c` has notes past its end. A cut takes the notes behind it out of the first piece, so `c` was not cut
/// there: it is a whole copy that is too short for its notes since the tempo got slower.
fn not_cut_at_end(s: &Session, c: &Clip) -> bool {
    has_notes(c, size(s, c))
}

/// Whether MIDI clips `first` and `second`, which are equally long in samples, can be the two pieces of a copy as long as `x`:
/// `x` is as long as both in samples, and in ticks too, unless the tempo changed since the loop was made. When it got slower at
/// `x`, that has notes past its end. When it got faster at `second`, that counts as no longer than `first`.
fn as_long_as_both(s: &Session, x: &Clip, first: &Clip, second: &Clip) -> bool {
    x.loop_id == first.loop_id
        && x.length.saturating_add(2) >= first.length.saturating_add(second.length)
        && (size(s, x) >= size(s, first) + size(s, second).min(size(s, first)) - ROUNDED_TICKS || not_cut_at_end(s, x))
}

/// Whether `long` is only a copy at a faster tempo of what `clip` is a copy of too, not a whole one with `clip` as its part
/// from tick `from` on: `clip` has notes, and `long` has none there.
fn only_faster(long: &Clip, clip: &Clip, from: f64) -> bool {
    has_notes(clip, 0.0) && !has_notes(long, from)
}

/// Whether the MIDI clip `short` plays the notes that `long` has from tick `from` on, as a piece of a split copy does.
fn plays_part_of(s: &Session, long: &Clip, short: &Clip, from: f64) -> bool {
    let (ClipContent::Midi { sequence: whole }, ClipContent::Midi { sequence: part }) = (&long.content, &short.content) else { return false };
    let (from, len) = (from.round() as i64, size(s, short).round() as i64);
    let there = whole.notes.iter().filter(|n| (from..from.saturating_add(len)).contains(&n.start));
    // A split is on a whole tick, so it can be one off.
    there.clone().count() == part.notes.len()
        && there.zip(&part.notes).all(|(n, m)| n.pitch == m.pitch && n.start.saturating_sub(from).abs_diff(m.start) <= 1)
}

/// The ticks, in order, from which `whole` has the notes of `part`, whatever else it has there.
fn places_in(whole: &[Note], part: &[Note]) -> Vec<i64> {
    let Some(first) = part.first() else { return Vec::new() };
    let there = |by: i64| {
        let mut rest = whole.iter();
        part.iter().all(|n| rest.any(|w| w.pitch == n.pitch && w.start == n.start.saturating_add(by)))
    };
    let starts = whole.iter().filter(|w| w.pitch == first.pitch).map(|w| w.start.saturating_sub(first.start));
    starts.filter(|&by| by >= 0 && there(by)).collect()
}

/// Whether MIDI clip `c` is a piece of a split copy by its notes: a clip of the loop has those of `c` and of the clip that
/// touches it, one behind the other. This holds at any tempo, also when it changed after the split. A clip that got the notes
/// of its copies a second time has them like that too, but those copies are the same and as long as it is.
fn split_by_notes(s: &Session, clips: &[Clip], c: &Clip) -> bool {
    fn notes(c: &Clip) -> &[Note] {
        if let ClipContent::Midi { sequence } = &c.content { &sequence.notes } else { &[] }
    }
    let in_loop = |x: &&Clip| x.loop_id.is_some() && x.loop_id == c.loop_id && x.id != c.id;
    // In a loop whose clips are all equally long, one with some of the notes of another in their places was only edited.
    let equally_long = clips.iter().filter(in_loop).all(|x| x.length.abs_diff(c.length) <= 2 && (size(s, x) - size(s, c)).abs() < ROUNDED_TICKS);
    clips.iter().filter(in_loop).filter(|x| x.end() == c.start || x.start == c.end()).any(|x| {
        let (one, two) = if x.start < c.start { (x, c) } else { (c, x) };
        let (first, second) = (notes(one), notes(two));
        // The two are whole copies when they are as long as `w` in beats. Pieces can be that too, when the tempo changed after
        // the split: then `second` starts in `w` where `first` ends, or is half of `w` behind it and `w` is longer in samples.
        let whole_copies = |w: &Clip, behind: i64| {
            let as_long = |p: &Clip| (size(s, p) - size(s, w)).abs() < ROUNDED_TICKS;
            let at_end = (behind as f64 - size(s, one)).abs() <= 1.0;
            let half = (2.0 * behind as f64 - size(s, w)).abs() <= 2.0 && (one.length != w.length || two.length != w.length);
            same_content(one, two) && as_long(one) && as_long(two) && !at_end && !half
        };
        clips.iter().filter(in_loop).filter(|w| w.id != x.id && notes(w).len() >= first.len() + second.len()).any(|w| {
            let behind = places_in(notes(w), second);
            if equally_long && behind.first() == Some(&0) {
                return false;
            }
            let mut behind = behind.into_iter();
            match first.iter().map(|n| n.start).max() {
                Some(last) => places_in(notes(w), first)
                    .first()
                    .is_some_and(|from| behind.any(|by| by > from.saturating_add(last) && !whole_copies(w, by - from))),
                // Nothing plays in the first piece: the second one's notes come later in the whole copy.
                None => behind.next().is_some_and(|by| by > 0),
            }
        })
    })
}

/// Whether one of `a` and `b`, which follow each other in one loop at two tempos and are equally long in samples, can be only
/// a piece of a copy.
fn piece_beside_whole(s: &Session, clips: &[Clip], a: &Clip, b: &Clip) -> bool {
    let (first, second) = if a.start <= b.start { (a, b) } else { (b, a) };
    if clips.iter().any(|x| as_long_as_both(s, x, first, second)) {
        return true;
    }
    let by = size(s, first) - size(s, second);
    if by > 0.0 {
        // The first piece of a copy lost the notes that the whole one still has behind it.
        return !not_cut_at_end(s, second) && has_notes(first, size(s, second));
    }
    // The last piece plays the end of a whole copy, or the rest of its own copy is before it.
    let rest = |x: &Clip| {
        x.end() == first.start
            && x.loop_id == first.loop_id
            && size(s, x) + size(s, first) <= size(s, second) + ROUNDED_TICKS
            && !same_content(x, second)
            && !not_cut_at_end(s, x)
    };
    plays_part_of(s, second, first, -by) || !only_faster(second, first, -by) && clips.iter().any(rest)
}

/// Whether `a` and `b`, two clips of one loop, are pieces of copies that were split. Pieces can hold the same when a phrase
/// repeats, but then a whole copy is longer. Pieces of audio also show it themselves: they start one or more of their
/// lengths apart in the recording.
fn pieces(s: &Session, clips: &[Clip], a: &Clip, b: &Clip) -> bool {
    if let (ClipContent::Audio { offset: o1, .. }, ClipContent::Audio { offset: o2, .. }) = (&a.content, &b.content)
        && o1 != o2
    {
        // How many of their lengths apart; a stretched piece plays more or less of the recording than it is long, and each
        // split rounds that to a sample.
        let apart = o1.saturating_sub(*o2).unsigned_abs() as f64;
        let played = a.length as f64 / a.stretch;
        let count = (apart / played).round();
        let rounded = if (a.stretch - 1.0).abs() < 1e-9 { 0.0 } else { count };
        if count >= 1.0 && (apart - count * played).abs() <= rounded {
            return true;
        }
    }
    let (first, second) = if a.start <= b.start { (a, b) } else { (b, a) };
    // (a piece has notes past its end too when the tempo got slower after the split)
    let as_long = |x: &Clip| as_long_as_both(s, x, first, second);
    if not_cut_at_end(s, first) && !clips.iter().any(as_long) {
        return false;
    }
    // A split copy leaves pieces that start at different places in it, so a longer clip with the very same material is no whole
    // copy of theirs: it is a copy that was pulled out longer, or one that an import brought to a slower part of the song.
    let rounded = if matches!(a.content, ClipContent::Midi { .. }) { ROUNDED_TICKS } else { 2.0 };
    let whole = size(s, a) + size(s, b) - rounded;
    let faster = |x: &Clip| x.length == a.length && only_faster(x, second, size(s, first));
    let long_enough = |x: &Clip| x.loop_id == a.loop_id && size(s, x) >= whole || as_long(x);
    clips.iter().any(|x| long_enough(x) && !(same_content(a, b) && same_content(a, x) || faster(x)))
}

/// Whether `short` is the last iteration of `full`'s loop, cut short at its end. It shares the loop,
/// it is shorter, and no clip of the loop starts where it ends, as the other half of a split clip
/// does. When `full` is a whole copy (an iteration of the same length ends where it starts), that is
/// enough. When `full` is the loop's origin alone, `short` also has to hold `full`'s material.
fn cut_short(s: &Session, clips: &[Clip], full: &Clip, short: &Clip) -> bool {
    let whole_copy = || clips.iter().any(|x| x.id != full.id && x.end() == full.start && same_material(s, clips, x, full));
    full.loop_id.is_some()
        && full.loop_id == short.loop_id
        && longer(s, full, short) > 0.0
        && !clips.iter().any(|x| x.loop_id == short.loop_id && x.start == short.end())
        && !split_by_notes(s, clips, full)
        && (whole_copy() || same_content(full, short))
}

/// The loop a clip belongs to: back-to-back copies of the same material, the last of which can be
/// cut short. Origin first.
fn loop_chain(s: &Session, t: TrackId, id: ClipId) -> Vec<ClipId> {
    let Some(tr) = s.track(t) else { return Vec::new() };
    let clips = tr.clips();
    let Some(mut cur) = clips.iter().find(|c| c.id == id) else { return Vec::new() };
    let mut guard = 0;
    while let Some(prev) =
        clips.iter().find(|x| x.id != cur.id && x.end() == cur.start && (same_material(s, clips, x, cur) || cut_short(s, clips, x, cur)))
    {
        cur = prev;
        guard += 1;
        if guard > clips.len() {
            break;
        }
    }
    let mut chain = vec![cur.id];
    while let Some(next) = clips.iter().find(|x| !chain.contains(&x.id) && x.start == cur.end() && same_material(s, clips, x, cur)) {
        chain.push(next.id);
        cur = next;
    }
    if let Some(last) = clips.iter().find(|x| !chain.contains(&x.id) && x.start == cur.end() && cut_short(s, clips, cur, x)) {
        chain.push(last.id);
    }
    chain
}

/// Whether a clip belongs to a loop that `clip.unloop` changes: two or more back-to-back copies.
pub fn is_looped(s: &Session, id: ClipId) -> bool {
    s.find_clip(id).is_some_and(|(t, _)| loop_chain(s, t, id).len() >= 2)
}

fn unloop(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.unloop";
    let remove = match str_param(p, "mode") {
        None | Some("remove") => true,
        Some("flatten") => false,
        Some(m) => return Err(bad(id, format!("unknown mode `{m}`"))),
    };
    let ids = clip_ids_param(e, id, p)?;
    let s = e.session_mut();
    // All the loops are found before any is changed: what a loop is made of depends on the other clips of the track, and
    // taking the copies of one away must not change what another one is.
    let mut done: Vec<ClipId> = Vec::new();
    let mut loops: Vec<(TrackId, Vec<ClipId>)> = Vec::new();
    for cid in ids {
        if done.contains(&cid) {
            continue;
        }
        let Some(t) = s.find_clip(cid).map(|(t, _)| t) else { continue };
        let chain = loop_chain(s, t, cid);
        done.extend(chain.iter().copied());
        loops.push((t, chain));
    }
    let mut gone: Vec<ClipId> = Vec::new();
    let mut affected = 0;
    for (t, chain) in loops {
        if chain.len() < 2 {
            continue;
        }
        let copies: Vec<ClipId> = chain.iter().skip(1).copied().collect();
        if let Some(pl) = s.track_mut(t).and_then(|tr| tr.playlist_mut()) {
            if remove {
                pl.clips.retain(|c| !copies.contains(&c.id));
                gone.extend(copies.iter().copied());
            } else {
                for c in pl.clips.iter_mut().filter(|c| chain.contains(&c.id)) {
                    c.group = None;
                    c.loop_id = None;
                }
            }
        }
        affected += copies.len();
    }
    if affected == 0 {
        return Err(bad(id, "the selection is not a looped clip"));
    }
    crate::edit::forget_performances(s, &gone);
    s.edit.selected_clips.retain(|c| !gone.contains(c));
    Ok(json!({"copies": affected, "removed": remove}))
}

fn effects_set(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "clip.effects_set", p)?;
    let params = p.get("params").and_then(Value::as_object).ok_or_else(|| bad("clip.effects_set", "`params` must be an object of numbers"))?;
    let vals: Vec<(String, f64)> = params
        .iter()
        .filter_map(|(k, v)| v.as_f64().filter(|x| x.is_finite()).map(|x| (k.chars().take(64).collect(), x)))
        .map(|(k, v)| {
            let v = if k == "gain" { v.clamp(f64::from(soundcraft_dsp::MIN_DB), f64::from(soundcraft_mix::CLIP_FX_MAX_GAIN_DB)) } else { v };
            (k, v)
        })
        .collect();
    let s = e.session_mut();
    for c in &ids {
        for (k, v) in &vals {
            s.edit.values.insert(format!("clip_fx.{}.{k}", c.0), *v);
        }
    }
    Ok(json!({"clips": ids.len(), "params": vals.len()}))
}

fn effects_bypass(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "clip.effects_bypass", p)?;
    if ids.is_empty() {
        return Err(bad("clip.effects_bypass", "select a clip"));
    }
    let s = e.session_mut();
    let key = |c: &ClipId| format!("clip_fx.bypass.{}", c.0);
    let on = p.get("value").and_then(Value::as_bool).unwrap_or_else(|| !ids.iter().all(|c| s.edit.flag(&key(c))));
    for c in &ids {
        s.edit.set_flag(&key(c), on);
    }
    Ok(json!({"bypass": on, "clips": ids.len()}))
}

fn effects_render(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, "clip.effects_render", p)?;
    let all = ids.len().max(1) as f32;
    let mut n = 0;
    for (i, id) in ids.iter().enumerate() {
        if part(i as f32 / all, (i + 1) as f32 / all, || crate::io::render_clip_gain(e, "clip.effects_render", *id, true))? {
            n += 1;
        }
        let s = e.session_mut();
        let pre = format!("clip_fx.{}.", id.0);
        s.edit.values.retain(|k, _| !k.starts_with(&pre));
        s.edit.set_flag(&format!("clip_fx.bypass.{}", id.0), false);
        if let Some(c) = s.find_clip_mut(*id) {
            c.fade_in.len = c.fade_in.len.min(c.length);
            c.fade_out.len = c.fade_out.len.min(c.length);
        }
    }
    Ok(json!({"rendered": n}))
}

/// A clip that Conform to Tempo changes.
struct Conformed {
    track: TrackId,
    clip: Clip,
    /// Where the clip ended before.
    old_end: Samples,
}

fn conform(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.conform_to_tempo";
    let ids = clip_ids_param(e, id, p)?;
    let given = p.get("source_bpm").and_then(Value::as_f64).filter(|b| b.is_finite());
    if let Some(b) = given
        && !(5.0..=1000.0).contains(&b)
    {
        return Err(bad(id, "source_bpm must be 5..1000"));
    }
    let s = e.session_mut();
    let mut seen = HashSet::new();
    let mut clips: Vec<Conformed> = Vec::new();
    let mut out = Vec::new();
    for cid in ids {
        let Some((track, c)) = s.find_clip(cid).map(|(t, c)| (t, c.clone())) else { continue };
        if !c.is_audio() || c.edit_locked || !seen.insert(cid) {
            continue;
        }
        let bpm_key = format!("clip.bpm.{}", cid.0);
        let len_key = format!("clip.len0.{}", cid.0);
        let now = s.tempo.tempo_at_tick(s.tempo.samples_to_ticks(c.start, s.sample_rate));
        let src_bpm = given.unwrap_or_else(|| s.edit.value(&bpm_key, now));
        let len0 = unstretched_len(s, &c);
        s.edit.values.insert(bpm_key, src_bpm);
        s.edit.values.insert(len_key, len0);
        let ratio = (src_bpm / now).clamp(0.05, 20.0);
        let mut clip = c.clone();
        clip.stretch = ratio;
        // At the speed it plays at already, a clip that was stopped short stays so: growing would replace its neighbour.
        let whole = ((len0 * ratio).round() as Samples).max(1);
        let same_speed = (ratio - c.stretch).abs() <= 1e-9;
        clip.length = if same_speed { c.length } else { whole };
        if !same_speed {
            let by = ratio / speed(&c);
            crate::edit::move_marks(&mut clip, |at| soundcraft_time::to_samples(at as f64 * by));
        }
        out.push(json!({"clip": cid, "source_bpm": src_bpm, "bpm": now, "stretch": ratio}));
        if let Some(out) = out.last_mut().filter(|_| clip.length < whole) {
            out["shortened"] = json!(true);
        }
        clips.push(Conformed { track, clip, old_end: c.end() });
    }
    let stops = stops(s, &clips);
    for (c, out) in clips.iter_mut().zip(&mut out) {
        let stops = stops.get(&c.track).map(Vec::as_slice).unwrap_or_default();
        let (before, after) = stops.split_at(stops.partition_point(|stop| stop.start <= c.clip.start));
        // A locked clip that begins earlier and goes on past this one's end is in the way right there.
        let under = before.last().filter(|stop| stop.locked_until > c.old_end).map(|_| c.old_end);
        // An overlap that was there stays as long as it was.
        let next = under.or_else(|| {
            let stop = after.first()?;
            // A crossfade that a faster tempo pulled apart comes back. Clips that only touched have none.
            let fade = if c.old_end == stop.start { 0 } else { c.clip.fade_out.len.min(stop.fade_in) };
            let later = after.iter().map(|later| later.start).find(|start| *start > stop.start).unwrap_or(Samples::MAX);
            Some(stop.start.saturating_add(fade).min(later).max(c.old_end))
        });
        if let Some(end) = next.filter(|end| *end < c.clip.end()) {
            c.clip.length = end.saturating_sub(c.clip.start).max(1);
            out["shortened"] = json!(true);
        }
        c.clip.fade_in.len = c.clip.fade_in.len.min(c.clip.length);
        c.clip.fade_out.len = c.clip.fade_out.len.min(c.clip.length);
        s.edit.values.insert(format!("clip.conformed_len.{}", c.clip.id.0), c.clip.length as f64);
    }
    put_conformed(s, clips);
    Ok(json!({"clips": out}))
}

/// The stretch the mixer plays a clip at.
pub(super) fn speed(c: &Clip) -> f64 {
    if c.stretch.is_finite() && c.stretch > 0.0 { c.stretch } else { 1.0 }
}

/// How long a clip is at the speed of its file. The length that the first conform recorded is exact, however often the
/// clip was conformed since, but only counts while nothing has cut or trimmed the clip.
fn unstretched_len(s: &Session, c: &Clip) -> f64 {
    let stretch = speed(c);
    let value = |key: &str| s.edit.values.get(&format!("clip.{key}.{}", c.id.0)).copied();
    // Sessions saved before `conformed_len` was recorded have only `len0`.
    let whole = |len0: &f64| value("conformed_len").unwrap_or_else(|| (len0 * stretch).round()) == c.length as f64;
    value("len0").filter(whole).unwrap_or(c.length as f64 / stretch).max(1.0)
}

/// A place where a clip that gets longer has to stop.
struct Stop {
    start: Samples,
    /// How long the clip that begins here fades in, which the clip before may overlap.
    fade_in: Samples,
    /// The latest end of the locked clips that begin here or earlier.
    locked_until: Samples,
}

/// Where, on each track, a clip that gets longer has to stop: at the start of the next clip that is conformed with it, so
/// that every one still begins where it did, or of a locked clip, which can't make way. In order.
fn stops(s: &Session, conformed: &[Conformed]) -> HashMap<TrackId, Vec<Stop>> {
    let mut stops: HashMap<TrackId, Vec<Stop>> = HashMap::new();
    for c in conformed {
        let fade_in = c.clip.fade_in.len.min(c.clip.length);
        stops.entry(c.track).or_default().push(Stop { start: c.clip.start, fade_in, locked_until: Samples::MIN });
    }
    for (track, stops) in &mut stops {
        let clips = s.track(*track).map(|t| t.clips()).unwrap_or_default().iter();
        stops.extend(clips.filter(|c| crate::edit::locked(c)).map(|c| Stop { start: c.start, fade_in: c.fade_in.len, locked_until: c.end() }));
        stops.sort_unstable_by_key(|stop| stop.start);
        let mut until = Samples::MIN;
        for stop in stops {
            until = until.max(stop.locked_until);
            stop.locked_until = until;
        }
    }
    stops
}

/// Puts conformed clips back in their places. One that got longer overwrites what it now reaches, as a clip that is moved
/// does; the clip it follows in a crossfade, or lies on, keeps its end. The clips stay in the order they are layered in
/// (Bring to Front, Send to Back).
fn put_conformed(s: &mut Session, clips: Vec<Conformed>) {
    let longer: HashSet<TrackId> = clips.iter().filter(|c| c.clip.end() > c.old_end).map(|c| c.track).collect();
    let (clips, in_place): (Vec<_>, Vec<_>) = clips.into_iter().partition(|c| longer.contains(&c.track));
    for c in in_place {
        if let Some(old) = s.find_clip_mut(c.clip.id) {
            *old = c.clip;
        }
    }
    let on_longer = s.tracks.iter().filter(|t| longer.contains(&t.id));
    let mut layers: HashMap<ClipId, usize> = on_longer.flat_map(|t| t.clips().iter().enumerate().map(|(i, c)| (c.id, i))).collect();
    let mut ids: HashSet<ClipId> = clips.iter().map(|c| c.clip.id).collect();
    for t in &mut s.tracks {
        if let Some(pl) = t.playlist_mut() {
            pl.clips.retain(|c| !ids.remove(&c.id));
        }
    }
    for Conformed { track, clip, old_end } in &clips {
        if clip.end() <= *old_end {
            continue;
        }
        let others = s.track(*track).map(|t| t.clips()).unwrap_or_default().iter();
        let before = others.filter(|c| c.start < clip.start && c.end() <= *old_end).map(Clip::end).max();
        let from = before.map_or(clip.start, |end| end.max(clip.start));
        overwrite(s, *track, Range::new(from, clip.end()), &mut layers, |c| {
            // A faster tempo can make a clip shorter than its crossfade. The clip before then goes on past its end, and stays whole.
            c.start < clip.start && c.end() > *old_end
        });
    }
    for Conformed { track, clip, .. } in clips {
        if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
            pl.clips.push(clip);
        }
    }
    for track in longer {
        if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
            pl.clips.sort_by_key(|c| layers.get(&c.id).copied());
        }
    }
}

/// Removes the part of each clip inside `range`, except of those that `keep` returns true for. One at a time, so that what
/// is left of a clip gets its place in `layers`, also where another clip ends at the same spot.
fn overwrite(s: &mut Session, track: TrackId, range: Range, layers: &mut HashMap<ClipId, usize>, keep: impl Fn(&Clip) -> bool) {
    let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) else { return };
    let mut done = Vec::with_capacity(pl.clips.len() + 1);
    for clip in std::mem::take(&mut pl.clips) {
        if keep(&clip) || !clip.range().overlaps(&range) {
            done.push(clip);
            continue;
        }
        let layer = layers.get(&clip.id).copied().unwrap_or_default();
        if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
            pl.clips.push(clip);
        }
        crate::edit::clear_range(s, track, range, false);
        if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
            layers.extend(pl.clips.iter().map(|piece| (piece.id, layer)));
            done.append(&mut pl.clips);
        }
    }
    if let Some(pl) = s.track_mut(track).and_then(|t| t.playlist_mut()) {
        pl.clips = done;
    }
}

fn remove_pitch_shift(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "clip.remove_pitch_shift";
    let ids = clip_ids_param(e, id, p)?;
    let folder = crate::io::RenderFolder::for_session(e);
    let s = e.session_mut();
    let mut n = 0;
    for cid in ids {
        let Some((t, c)) = s.find_clip(cid).map(|(t, c)| (t, c.clone())) else { continue };
        s.edit.values.remove(&format!("clip.pitch.{}", cid.0));
        if !c.is_audio() || (c.stretch - 1.0).abs() < 1e-9 || !c.stretch.is_finite() {
            continue;
        }
        let Some(src) = render_stretched(s, folder.as_ref(), id, &c, c.length)? else { continue };
        let mut nc = c.clone();
        nc.content = ClipContent::Audio { source: src, offset: 0 };
        nc.stretch = 1.0;
        replace_clip(s, t, cid, nc);
        super::more_util::audio_rendered(s, &c, c.length);
        // A warped clip's points stay on its sound, which is now in the new file.
        super::clip::rendered_anew(s, &c, 1.0);
        n += 1;
    }
    Ok(json!({"clips": n}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, SourceId, TrackKind};

    fn engine_with(clips: &[(Samples, Samples, Samples)]) -> (Engine, TrackId, Vec<ClipId>) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut ids = Vec::new();
        for (st, len, off) in clips {
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "c", SourceId(9), *off, *st, *len));
            ids.push(id);
        }
        s.edit.selected_tracks = vec![t];
        (Engine::new(s), t, ids)
    }

    #[test]
    fn effects_set_caps_gain() {
        let (mut e, _t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.effects_set", &json!({"clip": ids[0].0, "params": {"gain": 500.0}})).unwrap();
        assert_eq!(e.session().edit.values.get(&format!("clip_fx.{}.gain", ids[0].0)).copied(), Some(24.0));
    }

    /// Reset Edit Settings has no undo, so it must leave what the session sounds like alone.
    #[test]
    fn reset_edit_settings_keeps_the_clip_effects() {
        let (mut e, _t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.effects_set", &json!({"clip": ids[0].0, "params": {"gain": -12.0}})).unwrap();
        e.execute("clip.effects_bypass", &json!({"clip": ids[0].0})).unwrap();
        e.execute("options.loop_playback", &json!({"value": true})).unwrap();
        let before = e.session().edit.clone();
        e.execute("setup.reset_edit_state", &json!({})).unwrap();
        let edit = &e.session().edit;
        assert_eq!((&edit.values, &edit.flags), (&before.values, &before.flags));
        assert!(!edit.loop_playback, "the editing settings are reset");
        let lead = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        for (setting, params) in [
            ("view.clip_sync_point", json!({})),
            ("view.expanded_send_a", json!({"value": true})),
            ("midi.reference_tracks", json!({"tracks": [lead.0]})),
        ] {
            e.execute(setting, &params).unwrap();
            assert_ne!(e.session().edit.flags, before.flags, "{setting}");
            e.execute("setup.reset_edit_state", &json!({})).unwrap();
            assert_eq!(e.session().edit.flags, before.flags, "{setting}, kept as a flag, is reset too");
        }
    }

    #[test]
    fn unloop_removes_copies() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0), (100, 100, 0), (200, 100, 0), (300, 100, 50)]);
        e.execute("clip.unloop", &json!({"clip": ids[1].0})).unwrap();
        let left: Vec<ClipId> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        assert_eq!(left, vec![ids[0], ids[3]]);
        assert!(e.execute("clip.unloop", &json!({"clip": ids[3].0})).is_err());
    }

    /// A 100-sample MIDI clip with one note, on a fresh instrument-less MIDI track.
    fn midi_engine() -> (Engine, TrackId, ClipId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut seq = soundcraft_midi::Sequence::default();
        seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 240 });
        crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 100, seq));
        s.edit.selected_tracks = vec![t];
        (Engine::new(s), t, id)
    }

    #[test]
    fn unloop_recognises_loops_after_source_edit() {
        let (mut e, t, id) = midi_engine();
        assert_eq!(e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap()["loops"], 3);
        // Editing the source note makes the copies' content differ from it.
        if let Some(c) = e.session_mut().find_clip_mut(id)
            && let ClipContent::Midi { sequence } = &mut c.content
        {
            sequence.notes[0].length = 1100;
        }
        e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
        let left: Vec<ClipId> = e.session().track(t).unwrap().clips().iter().map(|c| c.id).collect();
        assert_eq!(left, vec![id]);
    }

    #[test]
    fn unloop_flatten_turns_loop_into_independent_clips() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        e.execute("clip.unloop", &json!({"clip": id.0, "mode": "flatten"})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips().len(), 3);
        assert!(e.session().track(t).unwrap().clips().iter().all(|c| c.loop_id.is_none() && c.group.is_none()));
    }

    fn spans(e: &Engine, t: TrackId) -> Vec<(Samples, Samples)> {
        e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.length)).collect()
    }

    #[test]
    fn loop_length_cuts_the_last_iteration_short() {
        let (mut e, t, id) = midi_engine();
        assert_eq!(e.execute("clip.loop", &json!({"clip": id.0, "length": 250})).unwrap()["loops"], 2);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 50)]);
        // A length that is a whole number of loops leaves no short one.
        let (mut e, t, id) = midi_engine();
        assert_eq!(e.execute("clip.loop", &json!({"clip": id.0, "length": 300})).unwrap()["loops"], 2);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 100)]);
    }

    #[test]
    fn a_short_last_iteration_fits_its_fades_and_drops_a_sync_point_past_the_cut() {
        let (mut e, t, id) = midi_engine();
        if let Some(c) = e.session_mut().find_clip_mut(id) {
            c.sync_point = 80;
            c.fade_out.len = 70;
        }
        e.execute("clip.loop", &json!({"clip": id.0, "length": 150})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        let last = clips.last().unwrap();
        assert_eq!((last.start, last.length, last.sync_point, last.fade_out.len), (100, 50, 0, 50));
        assert_eq!((clips[0].sync_point, clips[0].fade_out.len), (80, 70));
    }

    #[test]
    fn unloop_removes_a_short_last_iteration_too() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "length": 250})).unwrap();
        e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100)]);
        // An edit to the source note or to the short loop's note.
        for edited in [0, 2] {
            let (mut e, t, id) = midi_engine();
            e.execute("clip.loop", &json!({"clip": id.0, "length": 250})).unwrap();
            let target = e.session().track(t).unwrap().clips()[edited].id;
            if let Some(c) = e.session_mut().find_clip_mut(target)
                && let ClipContent::Midi { sequence } = &mut c.content
            {
                sequence.notes[0].length = 1100;
            }
            e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
            assert_eq!(spans(&e, t), vec![(0, 100)], "edited loop {edited}");
        }
    }

    #[test]
    fn unloop_keeps_both_halves_of_a_split_clip() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 230);
        e.execute("clip.unloop", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100), (200, 30), (230, 70)]);
        // A split loop origin is not a loop.
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 2})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 30);
        assert!(e.execute("clip.unloop", &json!({"clip": ids[0].0})).is_err());
        assert_eq!(spans(&e, t), vec![(0, 30), (30, 70), (100, 100)]);
    }

    /// The halves of a copy split in the middle can differ by a sample too, but they aren't copies of each other.
    #[test]
    fn unloop_keeps_the_halves_of_a_copy_split_in_the_middle() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut seq = soundcraft_midi::Sequence::default();
        seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: 0, length: 240 });
        crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 101, seq));
        let mut e = Engine::new(s);
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 252);
        let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
        e.execute("clip.unloop", &json!({"clips": all})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 101), (202, 50), (252, 51)]);
    }

    /// Halves that hold the same notes aren't copies either: the loop's whole copies are longer.
    #[test]
    fn unloop_keeps_the_halves_of_a_split_copy_that_hold_the_same_notes() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let id = s.new_clip_id();
        let mut seq = soundcraft_midi::Sequence::default();
        for start in [0, 960] {
            seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 240 });
        }
        crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 48_001, seq));
        let mut e = Engine::new(s);
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 120_002);
        let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
        e.execute("clip.unloop", &json!({"clips": all})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 48_001), (96_002, 24_000), (120_002, 24_001)]);
    }

    /// One whole copy is enough to tell the halves of the other by, whichever of the two was split.
    #[test]
    fn unloop_keeps_the_halves_when_only_one_whole_copy_is_left() {
        for (at, kept) in [(72_000, [(0, 48_000), (48_000, 24_000), (72_000, 24_000)]), (24_000, [(0, 24_000), (24_000, 24_000), (48_000, 48_000)])] {
            let mut s = Session::default();
            let t = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
            let id = s.new_clip_id();
            let mut seq = soundcraft_midi::Sequence::default();
            for start in [0, 960] {
                seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 240 });
            }
            crate::edit::place_clip(&mut s, t, Clip::midi(id, "m", 0, 48_000, seq));
            let mut e = Engine::new(s);
            e.execute("clip.loop", &json!({"clip": id.0, "count": 2})).unwrap();
            crate::edit::separate_at(e.session_mut(), t, at);
            let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
            // Refused: no two whole copies follow each other any more.
            assert!(e.execute("clip.unloop", &json!({"clips": all})).is_err());
            assert_eq!(spans(&e, t), kept);
        }
    }

    /// Halves that are exactly equal, of a phrase that repeats.
    #[test]
    fn unloop_keeps_the_equal_halves_of_a_split_midi_copy() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "count": 3})).unwrap();
        crate::edit::separate_at(e.session_mut(), t, 250);
        let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
        e.execute("clip.unloop", &json!({"clips": all})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100), (200, 50), (250, 50)]);
    }

    /// The halves of an audio copy are equally long too, but play different parts of the recording.
    #[test]
    fn unloop_keeps_the_halves_of_audio_copies_split_in_the_middle() {
        // With every copy split, no whole one is left to compare with.
        for (cuts, left, stretch) in [(&[250][..], 3, 1.0), (&[50, 150, 250], 6, 1.0), (&[50, 150, 250], 6, 1.5), (&[50, 150, 250], 6, 0.7)] {
            let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
            e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips[0].stretch = stretch;
            e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 3})).unwrap();
            for at in cuts {
                crate::edit::separate_at(e.session_mut(), t, *at);
            }
            let all: Vec<u64> = e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect();
            let r = e.execute("clip.unloop", &json!({"clips": all}));
            assert_eq!(r.is_ok(), cuts.len() == 1);
            assert_eq!(e.session().track(t).unwrap().clips().len(), left);
        }
    }

    /// A last copy that was pulled out longer doesn't make pieces of the ones before it, however long it is.
    #[test]
    fn unloop_still_finds_a_loop_whose_last_copy_was_made_longer() {
        let audio = || {
            let (e, t, ids) = engine_with(&[(0, 100, 0)]);
            (e, t, ids[0])
        };
        for end in [450, 498, 600] {
            for (mut e, t, id) in [midi_engine(), audio()] {
                e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap();
                let last = e.session().track(t).unwrap().clips()[3].id;
                e.execute("edit.trim_clip", &json!({"clip": last.0, "end": end})).unwrap();
                e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
                assert_eq!(spans(&e, t), vec![(0, 100), (300, end - 300)]);
            }
        }
    }

    /// The copies of an imported loop can differ by a sample. That stays a loop when the last one is a little longer.
    #[test]
    fn unloop_finds_an_uneven_loop_whose_last_copy_is_longer() {
        let (mut e, t, id) = midi_engine();
        e.execute("clip.loop", &json!({"clip": id.0, "count": 4})).unwrap();
        let mut at = 0;
        for (c, length) in e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips.iter_mut().zip([100, 101, 100, 110]) {
            (c.start, c.length) = (at, length);
            at += length;
        }
        e.execute("clip.unloop", &json!({"clip": id.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 100), (301, 110)]);
    }

    #[test]
    fn loop_fill_stops_at_the_next_clip() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0), (430, 100, 0)]);
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "fill": true})).unwrap()["loops"], 4);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 100), (300, 100), (400, 30), (430, 100)]);
    }

    #[test]
    fn loop_fill_without_a_next_clip_runs_to_the_session_end() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        let other = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let far = e.session_mut().new_clip_id();
        crate::edit::place_clip(e.session_mut(), other, Clip::audio(far, "far", SourceId(9), 0, 200, 150));
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "fill": true})).unwrap()["loops"], 3);
        assert_eq!(spans(&e, t), vec![(0, 100), (100, 100), (200, 100), (300, 50)]);
        // The last clip in the session has nothing to fill up to.
        assert_eq!(e.execute("clip.loop", &json!({"clip": far.0, "fill": true})).unwrap()["loops"], 0);
    }

    #[test]
    fn a_fill_or_length_past_the_loop_limit_is_refused_without_an_edit() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0), (100_150, 100, 0)]);
        let err = e.execute("clip.loop", &json!({"clip": ids[0].0, "fill": true})).unwrap_err().to_string();
        assert!(err.contains("1001 loops"), "{err}");
        assert!(e.execute("clip.loop", &json!({"clip": ids[0].0, "length": 100_200})).is_err());
        assert_eq!(spans(&e, t), vec![(0, 100), (100_150, 100)]);
        // 1000 loops still fit.
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "length": 100_100})).unwrap()["loops"], 1000);
    }

    #[test]
    fn loop_count_accepts_up_to_the_documented_thousand() {
        let (mut e, t, ids) = engine_with(&[(0, 100, 0)]);
        assert_eq!(e.execute("clip.loop", &json!({"clip": ids[0].0, "count": 600})).unwrap()["loops"], 599);
        assert_eq!(e.session().track(t).unwrap().clips().len(), 600);
    }

    #[test]
    fn regroup_reuses_group() {
        let (mut e, _, ids) = engine_with(&[(0, 100, 0), (500, 100, 0), (900, 100, 0)]);
        let all: Vec<u64> = ids.iter().map(|c| c.0).collect();
        e.execute("clip.group", &json!({"clips": all})).unwrap();
        let g = e.session().find_clip(ids[0]).unwrap().1.group;
        e.execute("clip.ungroup", &json!({"clips": [ids[2].0]})).unwrap();
        e.execute("clip.regroup", &json!({"clips": all})).unwrap();
        assert!(ids.iter().all(|id| e.session().find_clip(*id).unwrap().1.group == g));
    }

    #[test]
    fn effects_bypass_and_clear() {
        let (mut e, _, ids) = engine_with(&[(0, 100, 0)]);
        e.execute("clip.effects_set", &json!({"clip": ids[0].0, "params": {"eq_gain_db": 3.0}})).unwrap();
        e.execute("clip.effects_bypass", &json!({"clip": ids[0].0})).unwrap();
        assert!(e.session().edit.flag(&format!("clip_fx.bypass.{}", ids[0].0)));
        e.execute("edit.copy_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.clipboard.clip_effects, vec![("eq_gain_db".to_string(), 3.0)]);
        e.execute("edit.clear_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert!(e.session().edit.values.is_empty());
        e.execute("edit.paste_clip_effects", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.session().edit.values.len(), 1);
    }

    #[test]
    fn conform_follows_tempo() {
        let (mut e, _, ids) = engine_with(&[(0, 48_000, 0)]);
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[0].0})).unwrap();
        assert_eq!(e.session().find_clip(ids[0]).unwrap().1.length, 48_000);
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[0].0})).unwrap();
        let c = e.session().find_clip(ids[0]).unwrap().1.clone();
        assert_eq!(c.length, 96_000);
        assert!((c.stretch - 2.0).abs() < 1e-9);
    }

    /// A track with one clip of steady audio at 0.25, so that two clips over each other are heard as more.
    fn steady(length: usize) -> (Engine, TrackId, ClipId) {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; length]] };
        let src = crate::io::add_source(&mut s, "steady", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "steady", src, 0, 0, length as Samples));
        (Engine::new(s), t, id)
    }

    fn ids(e: &Engine, t: TrackId) -> Vec<u64> {
        e.session().track(t).unwrap().clips().iter().map(|c| c.id.0).collect()
    }

    fn loudest(e: &Engine, t: TrackId) -> f32 {
        soundcraft_mix::render_clips(e.session(), t, Range::new(0, 400_000)).iter().flatten().fold(0.0, |m, x| m.max(x.abs()))
    }

    #[test]
    fn conforming_the_pieces_of_a_clip_again_leaves_them_as_they_are() {
        let (mut e, t, id) = steady(96_000);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 100.0})).unwrap();
        e.execute("edit.separate", &json!({"track": t.0, "at": 30_000})).unwrap();
        let pieces = e.session().track(t).unwrap().clips().to_vec();
        assert_eq!(pieces.len(), 2);
        e.execute("clip.conform_to_tempo", &json!({"clips": ids(&e, t)})).unwrap();
        for (c, was) in e.session().track(t).unwrap().clips().iter().zip(&pieces) {
            assert_eq!((c.id, c.start, c.length, c.stretch), (was.id, was.start, was.length, was.stretch));
        }

        // Slower: each piece still begins where it did, and the one before stops there.
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        let r = e.execute("clip.conform_to_tempo", &json!({"clips": ids(&e, t)})).unwrap();
        assert_eq!(r["clips"][0]["shortened"], true);
        let slow = e.session().track(t).unwrap().clips().to_vec();
        assert_eq!((slow[0].end(), slow[1].start), (30_000, 30_000));
        assert_eq!(slow[0].stretch, slow[1].stretch);
        assert!(slow[1].length > pieces[1].length);
        assert!(loudest(&e, t) < 0.3);

        // Back at the first tempo nothing was lost to that.
        e.execute("event.tempo", &json!({"bpm": 120.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clips": ids(&e, t)})).unwrap();
        for (c, was) in e.session().track(t).unwrap().clips().iter().zip(&pieces) {
            assert_eq!((c.start, c.length, c.stretch), (was.start, was.length, was.stretch));
        }
    }

    #[test]
    fn a_piece_cut_from_a_warped_clip_is_not_stretched_a_second_time() {
        let (mut e, t, id) = steady(96_000);
        e.session_mut().track_mut(t).unwrap().elastic = Some("polyphonic".into());
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 90.0})).unwrap();
        e.execute("clip.elastic_properties", &json!({"clip": id.0, "ratio": 1.5})).unwrap();
        e.execute("edit.separate", &json!({"track": t.0, "at": 40_000})).unwrap();
        let before = spans(&e, t);
        let piece = *ids(&e, t).last().unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": piece})).unwrap();
        assert_eq!(spans(&e, t), before);
    }

    #[test]
    fn conforming_one_piece_again_at_the_same_tempo_leaves_the_next_one_alone() {
        let (mut e, t, id) = steady(96_000);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        e.execute("edit.separate", &json!({"track": t.0, "at": 48_000})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clips": ids(&e, t)})).unwrap();
        let before = spans(&e, t);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        assert_eq!(spans(&e, t), before);
    }

    #[test]
    fn a_piece_of_a_conformed_clip_keeps_its_tempo_without_the_others() {
        let (mut e, t, id) = steady(96_000);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 100.0})).unwrap();
        e.execute("edit.separate_on_grid", &json!({"track": t.0, "start": 0, "end": 80_000})).unwrap();
        let pieces = e.session().track(t).unwrap().clips().to_vec();
        assert!(pieces.len() > 2);
        // What is left when the piece with the clip's own id is gone.
        e.execute("edit.clear", &json!({"tracks": [t.0], "start": 0, "end": pieces[0].end()})).unwrap();
        for piece in &pieces[1..] {
            e.execute("clip.conform_to_tempo", &json!({"clip": piece.id.0})).unwrap();
            assert_eq!(e.session().find_clip(piece.id).unwrap().1, piece);
        }
        // One cut at a time, as Separate at the insertion point does.
        let last = pieces.last().unwrap();
        e.execute("edit.separate", &json!({"track": t.0, "at": last.start + last.length / 2})).unwrap();
        let piece = e.session().track(t).unwrap().clips().last().unwrap().clone();
        assert_ne!(piece.id, last.id);
        e.execute("clip.conform_to_tempo", &json!({"clip": piece.id.0})).unwrap();
        assert_eq!(e.session().find_clip(piece.id).unwrap().1, &piece);
    }

    /// Each of these gives the clip a new file that already has the clip's speed. `speed` is the factor the tempo the
    /// clip plays at changed by: a speed ramp that makes the clip longer leaves it at 1.
    #[test]
    fn conforming_a_clip_again_after_a_render_does_not_stretch_it_twice() {
        for (command, params, speed) in [
            ("clip.gain_render", json!({}), 1.0),
            ("clip.effects_render", json!({}), 1.0),
            ("clip.remove_pitch_shift", json!({}), 1.0),
            ("audiosuite.process", json!({"process": "reverse"}), 1.0),
            ("audiosuite.process", json!({"process": "time_stretch", "params": {"ratio": 1.5}}), 1.5),
            ("audiosuite.process", json!({"process": "speed_ramp", "params": {"change": 1, "selection": 1, "fades": 0}}), 1.0),
            ("edit.tce_to_timeline", json!({"start": 0, "end": 120_000}), 1.5),
        ] {
            let (mut e, t, id) = steady(96_000);
            e.session_mut().track_mut(t).unwrap().elastic = Some("polyphonic".into());
            e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 100.0})).unwrap();
            let conformed = e.session().find_clip(id).unwrap().1.length;
            let mut params = params;
            params["clips"] = json!([id.0]);
            e.execute(command, &params).unwrap();
            let rendered = e.session().find_clip(id).unwrap().1.clone();
            assert_eq!(rendered.stretch, 1.0, "{command} makes a new file");

            // At the tempo it plays at now, there is nothing to do.
            e.execute("event.tempo", &json!({"bpm": 120.0 / speed})).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
            let again = e.session().find_clip(id).unwrap().1.clone();
            assert!((again.length - rendered.length).abs() <= 1, "{command}: {} became {}", rendered.length, again.length);
            assert!((again.stretch - 1.0).abs() < 1e-3, "{command}: {}", again.stretch);

            e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
            let slow = e.session().find_clip(id).unwrap().1.length;
            // Half the tempo doubles the clip it is now, whatever tempo it was made at.
            let expected = (rendered.length as f64 * 2.0 / speed).round() as i64;
            assert!((slow - expected).abs() <= 2, "{command}: at half the tempo {conformed} became {slow}, not {expected}");
            let audio = soundcraft_mix::render_clips(e.session(), t, Range::new(slow - 4_800, slow - 2_400));
            let tail = audio.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
            assert!(tail > 0.1, "{command}: the end of the clip went silent ({tail})");
        }
    }

    /// Remove Warp brings back the audio from before the warp, and the tempo recorded for it is still right.
    #[test]
    fn a_render_of_a_warped_clip_leaves_its_original_the_tempo() {
        let (mut e, t, id) = steady(96_000);
        e.session_mut().track_mut(t).unwrap().elastic = Some("polyphonic".into());
        let clip = json!({"clip": id.0});
        e.execute("clip.conform_to_tempo", &clip).unwrap();
        e.execute("clip.elastic_properties", &json!({"clip": id.0, "ratio": 1.5})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        for command in ["clip.conform_to_tempo", "clip.gain_render", "clip.remove_warp", "clip.conform_to_tempo"] {
            e.execute(command, &clip).unwrap();
        }
        assert_eq!(e.session().find_clip(id).unwrap().1.length, 192_000, "the file is at 120, and the song now at 60");
    }

    #[test]
    fn a_render_of_a_clip_with_a_damaged_stretch_records_no_impossible_tempo() {
        for stretch in [f64::NAN, 0.0, -1.0, 1e-307, 1e-300, 1e300, 1e307] {
            let (mut e, _, id) = steady(4_800);
            e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
            e.session_mut().find_clip_mut(id).unwrap().stretch = stretch;
            e.execute("clip.gain_render", &json!({"clip": id.0})).unwrap();
            let bpm = e.session().edit.values.get(&format!("clip.bpm.{}", id.0)).copied();
            assert!(bpm.is_none_or(|bpm| (0.1..=100_000.0).contains(&bpm)), "{stretch}: {bpm:?}");
        }
    }

    /// Two takes of one file, each in the tempo it was recorded at.
    #[test]
    fn a_clip_that_was_never_conformed_does_not_take_the_tempo_of_another() {
        let (mut e, t, id) = steady(192_000);
        e.execute("edit.separate", &json!({"track": t.0, "at": 96_000})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 90.0, "at": 96_000})).unwrap();
        let before = spans(&e, t);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": ids(&e, t)[1]})).unwrap();
        assert_eq!(spans(&e, t), before);
    }

    #[test]
    fn clips_on_other_tracks_do_not_stop_a_conformed_one() {
        let (mut e, t, id) = steady(48_000);
        let s = e.session_mut();
        let other = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut c = s.track(t).unwrap().clips()[0].clone();
        c.id = s.new_clip_id();
        c.start = 24_000;
        let other_id = c.id;
        crate::edit::place_clip(s, other, c);
        e.execute("clip.conform_to_tempo", &json!({"clips": [id.0, other_id.0], "source_bpm": 240.0})).unwrap();
        assert_eq!((spans(&e, t), spans(&e, other)), (vec![(0, 96_000)], vec![(24_000, 96_000)]));
    }

    #[test]
    fn conforming_a_trimmed_clip_again_does_not_bring_back_what_was_trimmed() {
        let (mut e, t, id) = steady(96_000);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 120.0})).unwrap();
        e.execute("edit.trim_clip", &json!({"clip": id.0, "end": 40_000})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 40_000)]);
        e.execute("event.tempo", &json!({"bpm": 60.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 80_000)]);
    }

    #[test]
    fn a_conformed_clip_that_gets_longer_replaces_what_it_reaches() {
        let (mut e, t, id) = steady(96_000);
        e.execute("edit.separate", &json!({"track": t.0, "at": 40_000})).unwrap();
        let before = spans(&e, t);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 180.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 60_000), (60_000, 36_000)]);
        assert!(loudest(&e, t) < 0.3);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(spans(&e, t), before);

        // A locked clip can't make way, so the conformed one stops there.
        let next = ids(&e, t)[1];
        for lock in ["clip.edit_lock", "clip.time_lock"] {
            e.execute(lock, &json!({"clip": next, "value": true})).unwrap();
            let r = e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 180.0})).unwrap();
            assert_eq!(r["clips"][0]["shortened"], true, "{lock}");
            assert_eq!(spans(&e, t), before, "{lock}");
            assert!(loudest(&e, t) < 0.3, "{lock}");
            e.execute(lock, &json!({"clip": next, "value": false})).unwrap();
        }
    }

    #[test]
    fn a_crossfade_survives_a_faster_tempo_and_back() {
        // Straight back, and by way of a tempo at which the clips overlap for only a part of the crossfade.
        for tempos in [&[140.0, 120.0][..], &[140.0, 122.0, 120.0]] {
            let (mut e, t, _) = steady(192_000);
            e.execute("edit.separate", &json!({"track": t.0, "at": 96_000})).unwrap();
            e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 93_000, "end": 99_000})).unwrap();
            let clips = ids(&e, t);
            let before = spans(&e, t);
            let quietest = |e: &Engine| {
                let out = soundcraft_mix::render_clips(e.session(), t, soundcraft_time::Range::new(90_000, 102_000));
                out[0].iter().fold(f32::MAX, |m, x| m.min(x.abs()))
            };
            let level = quietest(&e);
            e.execute("clip.conform_to_tempo", &json!({"clips": clips})).unwrap();
            assert_eq!(spans(&e, t), before);
            for bpm in tempos {
                e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
                e.execute("clip.conform_to_tempo", &json!({"clips": clips})).unwrap();
            }
            assert_eq!((spans(&e, t), quietest(&e)), (before, level), "{tempos:?}");
        }
    }

    #[test]
    fn a_crossfade_with_a_locked_clip_survives_a_faster_tempo_and_back() {
        let (mut e, t, _) = steady(192_000);
        e.execute("edit.separate", &json!({"track": t.0, "at": 96_000})).unwrap();
        e.execute("edit.fades_create", &json!({"tracks": [t.0], "start": 93_000, "end": 99_000})).unwrap();
        let (clips, before) = (ids(&e, t), spans(&e, t));
        e.session_mut().find_clip_mut(ClipId(clips[1])).unwrap().edit_locked = true;
        for bpm in [120.0, 140.0, 120.0] {
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clip": clips[0]})).unwrap();
        }
        assert_eq!(spans(&e, t), before);
    }

    #[test]
    fn clips_that_only_touch_still_do_at_a_slower_tempo() {
        let (mut e, t, _) = steady(192_000);
        e.execute("edit.separate", &json!({"track": t.0, "at": 96_000})).unwrap();
        for c in &mut e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips {
            (c.fade_in.len, c.fade_out.len) = (4_000, 4_000);
        }
        let clips = ids(&e, t);
        e.execute("clip.conform_to_tempo", &json!({"clips": clips})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 100.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clips": clips})).unwrap();
        assert_eq!(spans(&e, t)[0], (0, 96_000));
    }

    /// Clip gain and the sync point are set on a place in the sound, and stay there.
    #[test]
    fn clip_gain_and_the_sync_point_stay_on_the_sound() {
        let (mut e, t, id) = steady(96_000);
        let line = vec![(0, 0.0), (48_000, 0.0), (48_001, -60.0), (96_000, -60.0)];
        let c = e.session_mut().find_clip_mut(id).unwrap();
        (c.gain_env, c.sync_point) = (line.clone(), 48_000);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        for (bpm, half) in [(240.0, 24_000), (60.0, 96_000), (120.0, 48_000)] {
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
            let c = e.session().find_clip(id).unwrap().1;
            assert_eq!((c.length, c.sync_point), (half * 2, half), "at {bpm}");
            assert!(c.env_db_at(half - half / 10) > -1.0 && c.env_db_at(half + half / 10) < -59.0, "at {bpm}: {:?}", c.gain_env);
            assert_eq!(c.gain_env.len(), line.len(), "at {bpm}: no point is lost");
        }
        // And in what is heard: the second half is the quiet one.
        e.execute("event.tempo", &json!({"bpm": 240.0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        let heard = |r| soundcraft_mix::render_clips(e.session(), t, r).iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()));
        assert!(heard(Range::new(1_000, 20_000)) > 0.1);
        assert!(heard(Range::new(28_000, 47_000)) < 0.01);
    }

    /// A slower tempo stops a clip short at the next one. A sync point past that place is kept for a faster one.
    #[test]
    fn a_sync_point_past_where_the_next_clip_stops_a_clip_comes_back() {
        let (mut e, t, id) = steady(96_000);
        let s = e.session_mut();
        let source = s.find_clip(id).unwrap().1.source().unwrap();
        let next = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::audio(next, "next", source, 0, 96_000, 96_000));
        s.find_clip_mut(id).unwrap().sync_point = 60_000;
        let conform = |e: &mut Engine, bpm: f64| {
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clips": [id.0, next.0]})).unwrap();
            let c = e.session().find_clip(id).unwrap().1;
            (c.length, c.sync_point)
        };
        assert_eq!(conform(&mut e, 120.0), (96_000, 60_000));
        assert_eq!(conform(&mut e, 60.0), (96_000, 120_000));
        assert_eq!(conform(&mut e, 120.0), (96_000, 60_000));
        // Such a clip can still be duplicated.
        conform(&mut e, 60.0);
        e.execute("edit.duplicate", &json!({"tracks": [t.0], "start": 0, "end": 96_000})).unwrap();
        let clips = e.session().track(t).unwrap().clips();
        assert!(clips.iter().any(|c| c.start == 96_000 && c.sync_point == 120_000), "{clips:?}");
    }

    /// Three pieces of a clip that was conformed first; the first one still has the clip's own id.
    fn conformed_pieces() -> (Engine, TrackId, Vec<Clip>) {
        let (mut e, t, id) = steady(96_000);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 100.0})).unwrap();
        for at in [20_000, 50_000] {
            e.execute("edit.separate", &json!({"track": t.0, "at": at})).unwrap();
        }
        let pieces = e.session().track(t).unwrap().clips().to_vec();
        assert_eq!(pieces.len(), 3);
        (e, t, pieces)
    }

    #[test]
    fn pieces_of_a_conformed_clip_can_be_healed() {
        let (mut e, t, pieces) = conformed_pieces();
        let r = e.execute("edit.heal", &json!({"tracks": [t.0], "start": 50_000, "end": 50_000})).unwrap();
        assert_eq!(r["healed"], 1, "{r}");
        let healed = e.session().track(t).unwrap().clips().last().unwrap().clone();
        assert_eq!((healed.start, healed.end()), (20_000, pieces[2].end()));
        e.execute("clip.conform_to_tempo", &json!({"clip": healed.id.0})).unwrap();
        assert_eq!(e.session().find_clip(healed.id).unwrap().1, &healed, "it still has its tempo");
    }

    #[test]
    fn a_part_of_a_piece_of_a_conformed_clip_can_be_duplicated() {
        let (mut e, t, pieces) = conformed_pieces();
        // From inside the second piece to inside the third, so the copy also cuts the third in two.
        e.execute("edit.duplicate", &json!({"tracks": [t.0], "start": 30_000, "end": 55_000})).unwrap();
        let clips = e.session().track(t).unwrap().clips().to_vec();
        assert!(clips.len() > pieces.len());
        for c in clips.iter().filter(|c| c.start >= 50_000) {
            e.execute("clip.conform_to_tempo", &json!({"clip": c.id.0})).unwrap();
            assert_eq!(e.session().find_clip(c.id).unwrap().1, c, "it still has its tempo");
        }
    }

    /// The lengths that Conform to Tempo recorded are those of the whole clip, and the part goes by its own.
    #[test]
    fn a_part_of_a_clip_that_was_conformed_itself_can_be_duplicated() {
        let (mut e, t, pieces) = conformed_pieces();
        e.execute("clip.conform_to_tempo", &json!({"clip": pieces[1].id.0})).unwrap();
        e.execute("edit.duplicate", &json!({"tracks": [t.0], "start": 25_000, "end": 35_000})).unwrap();
        let clips = e.session().track(t).unwrap().clips().to_vec();
        let copy = clips.iter().find(|c| c.start == 35_000).unwrap();
        assert_eq!((copy.length, copy.stretch), (10_000, pieces[1].stretch));
        for bpm in [120.0, 60.0, 120.0] {
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clips": ids(&e, t)})).unwrap();
        }
        assert_eq!(e.session().track(t).unwrap().clips(), clips);
    }

    /// A copy of a part of a conformed clip keeps the tempo, but not the lengths of the whole clip.
    #[test]
    fn a_copy_of_a_part_of_a_conformed_clip_has_its_tempo_but_not_its_whole_lengths() {
        let (mut e, t, pieces) = conformed_pieces();
        let has = |e: &Engine, family: &str, id: ClipId| e.session().edit.values.contains_key(&format!("clip.{family}.{}", id.0));
        // Conformed itself, the piece has the lengths of its own, which the copy of a part must not take along.
        e.execute("clip.conform_to_tempo", &json!({"clip": pieces[1].id.0})).unwrap();
        assert!(has(&e, "len0", pieces[1].id) && has(&e, "conformed_len", pieces[1].id));
        e.execute("edit.duplicate", &json!({"tracks": [t.0], "start": 25_000, "end": 35_000})).unwrap();
        let copy = e.session().track(t).unwrap().clips().iter().find(|c| c.start == 35_000).unwrap().id;
        assert!(has(&e, "bpm", copy));
        assert!(!has(&e, "len0", copy) && !has(&e, "conformed_len", copy));
        // All of the first piece, which keeps the clip's own lengths, is a whole copy.
        e.execute("edit.duplicate", &json!({"tracks": [t.0], "start": 0, "end": 20_000})).unwrap();
        let whole = e.session().track(t).unwrap().clips().iter().find(|c| c.id != pieces[0].id && c.start == 20_000 && c.length == 20_000);
        assert!(whole.is_some_and(|c| has(&e, "len0", c.id) && has(&e, "conformed_len", c.id)));
    }

    #[test]
    fn strip_silence_leaves_no_tempo_of_pieces_it_removed() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let loud = |i: usize| if (i / 24_000).is_multiple_of(2) { 0.5 } else { 0.0 };
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![(0..192_000).map(loud).collect()] };
        let src = crate::io::add_source(&mut s, "gaps", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "gaps", src, 0, 0, 192_000));
        let mut e = Engine::new(s);
        e.execute("clip.conform_to_tempo", &json!({"clip": id.0})).unwrap();
        e.execute("edit.strip_silence", &json!({"tracks": [t.0], "start": 0, "end": 192_000})).unwrap();
        let mut left: Vec<String> = ids(&e, t).iter().map(|id| format!("clip.bpm.{id}")).collect();
        left.sort();
        assert!(left.len() > 2);
        let recorded: Vec<String> = e.session().edit.values.keys().filter(|k| k.starts_with("clip.bpm.")).cloned().collect();
        assert_eq!(recorded, left);
    }

    #[test]
    fn conforming_clips_that_get_no_longer_keeps_the_layers() {
        let (mut e, t, back) = steady(96_000);
        let front = {
            let s = e.session_mut();
            let mut c = s.track(t).unwrap().clips()[0].clone();
            c.id = s.new_clip_id();
            c.start = 40_000;
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c.clone());
            c.id
        };
        e.execute("clip.bring_to_front", &json!({"clip": back.0})).unwrap();
        let layers = ids(&e, t);
        assert_eq!(layers, [front.0, back.0]);
        e.execute("clip.conform_to_tempo", &json!({"clip": back.0, "source_bpm": 100.0})).unwrap();
        assert!(e.session().find_clip(back).unwrap().1.length < 96_000);
        assert_eq!(ids(&e, t), layers);
    }

    #[test]
    fn a_conformed_clip_does_not_grow_along_a_locked_one_that_began_before_it() {
        let (mut e, t, long) = steady(96_000);
        let inside = {
            let s = e.session_mut();
            let pl = s.track(t).unwrap().clips();
            let mut c = pl[0].clone();
            c.id = s.new_clip_id();
            (c.start, c.length) = (20_000, 30_000);
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c.clone());
            s.find_clip_mut(long).unwrap().time_locked = true;
            c.id
        };
        let before = spans(&e, t);
        let r = e.execute("clip.conform_to_tempo", &json!({"clip": inside.0, "source_bpm": 180.0})).unwrap();
        assert_eq!(r["clips"][0]["shortened"], true);
        assert_eq!(spans(&e, t), before);
    }

    #[test]
    fn conforming_a_clip_in_a_crossfade_keeps_the_clip_before_it() {
        let (mut e, t, _) = steady(96_000);
        let next = {
            let s = e.session_mut();
            let mut c = s.track(t).unwrap().clips()[0].clone();
            c.id = s.new_clip_id();
            c.start = 90_000;
            c.fade_in.len = 6_000;
            let pl = s.track_mut(t).unwrap().playlist_mut().unwrap();
            pl.clips[0].fade_out.len = 6_000;
            pl.clips.push(c.clone());
            c.id
        };
        e.execute("clip.conform_to_tempo", &json!({"clip": next.0, "source_bpm": 180.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 96_000), (90_000, 144_000)]);
        // Both of them: the first gets no longer, so the crossfade stays as it was.
        e.execute("clip.conform_to_tempo", &json!({"clips": ids(&e, t), "source_bpm": 180.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 96_000), (90_000, 144_000)]);
    }

    /// The whole of the second clip is the crossfade.
    #[test]
    fn conforming_a_clip_that_ends_with_the_one_before_it_keeps_that_one() {
        let (mut e, t, _) = steady(96_000);
        let next = {
            let s = e.session_mut();
            let mut c = s.track(t).unwrap().clips()[0].clone();
            c.id = s.new_clip_id();
            (c.start, c.length, c.fade_in.len) = (90_000, 6_000, 6_000);
            let pl = s.track_mut(t).unwrap().playlist_mut().unwrap();
            pl.clips[0].fade_out.len = 6_000;
            pl.clips.push(c.clone());
            c.id
        };
        e.execute("clip.conform_to_tempo", &json!({"clip": next.0, "source_bpm": 180.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(0, 96_000), (90_000, 9_000)]);
    }

    /// At a faster tempo the second clip gets shorter than the crossfade, so the first one goes on past its end.
    #[test]
    fn a_clip_that_got_shorter_than_its_crossfade_comes_back_without_cutting_the_one_before_it() {
        let (mut e, t, _) = steady(96_000);
        let next = {
            let s = e.session_mut();
            let mut c = s.track(t).unwrap().clips()[0].clone();
            c.id = s.new_clip_id();
            (c.start, c.length, c.fade_in.len) = (90_000, 6_000, 6_000);
            let pl = s.track_mut(t).unwrap().playlist_mut().unwrap();
            pl.clips[0].fade_out.len = 6_000;
            pl.clips.push(c.clone());
            c.id
        };
        for (bpm, length) in [(120.0, 6_000), (240.0, 3_000), (120.0, 6_000), (240.0, 3_000), (60.0, 12_000)] {
            e.execute("event.tempo", &json!({"bpm": bpm})).unwrap();
            e.execute("clip.conform_to_tempo", &json!({"clip": next.0})).unwrap();
            assert_eq!(spans(&e, t), vec![(0, 96_000), (90_000, length)], "at {bpm}");
        }
    }

    #[test]
    fn a_clip_that_gets_longer_leaves_the_layers_of_the_other_clips_alone() {
        // Two clips over each other, the earlier one in front, a clip that grows, and one that it reaches into.
        let (mut e, t, ids) = engine_with(&[(0, 12_000, 0), (12_000, 24_000, 0), (100_000, 24_000, 0), (130_000, 50_000, 0)]);
        e.session_mut().find_clip_mut(ids[0]).unwrap().length = 24_000;
        e.execute("clip.bring_to_front", &json!({"clip": ids[0].0})).unwrap();
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[2].0, "source_bpm": 240.0})).unwrap();
        assert_eq!(spans(&e, t), vec![(12_000, 24_000), (100_000, 48_000), (148_000, 32_000), (0, 24_000)]);
        // Conformed along with it, but only the distant one gets longer.
        e.execute("clip.conform_to_tempo", &json!({"clips": [ids[0].0, ids[1].0], "source_bpm": 120.0})).unwrap();
        e.session_mut().edit.values.insert(format!("clip.bpm.{}", ids[2].0), 480.0);
        e.execute("clip.conform_to_tempo", &json!({"clips": [ids[0].0, ids[1].0, ids[2].0]})).unwrap();
        assert_eq!(spans(&e, t), vec![(12_000, 24_000), (100_000, 96_000), (0, 24_000)]);
    }

    /// Two takes that end together are both cut by the clip that grows, and the one in front stays in front.
    #[test]
    fn what_is_left_of_two_clips_that_end_together_keeps_their_layers() {
        let (mut e, t, ids) = engine_with(&[(0, 24_000, 0), (30_000, 10_000, 0), (40_000, 40_000, 0)]);
        {
            let pl = e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap();
            (pl.clips[1].length, pl.clips[1].name) = (50_000, "back".into());
            pl.clips[2].name = "front".into();
        }
        e.execute("clip.conform_to_tempo", &json!({"clip": ids[0].0, "source_bpm": 240.0})).unwrap();
        let left: Vec<_> = e.session().track(t).unwrap().clips().iter().map(|c| (c.name.to_string(), c.start, c.end())).collect();
        assert_eq!(left[1..], [("back".to_string(), 48_000, 80_000), ("front".to_string(), 48_000, 80_000)]);
    }

    #[test]
    fn remove_pitch_shift_renders() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tone: Vec<f32> = (0..12_000).map(|i| (i as f32 * 0.07).sin() * 0.5).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        let mut c = Clip::audio(id, "tone", src, 0, 0, 18_000);
        c.stretch = 1.5;
        crate::edit::place_clip(&mut s, t, c);
        s.edit.selected_clips = vec![id];
        s.edit.selected_tracks = vec![t];
        let mut e = Engine::new(s);
        let r = e.execute("clip.remove_pitch_shift", &json!({})).unwrap();
        assert_eq!(r["clips"], 1);
        let c = e.session().find_clip(id).unwrap().1.clone();
        assert_eq!(c.stretch, 1.0);
        assert_eq!(c.length, 18_000);
        assert_ne!(c.source(), Some(src));
    }

    fn peak_from(ch: &[f32], start: usize) -> f32 {
        ch.get(start..).unwrap_or(&[]).iter().fold(0.0f32, |m, x| m.max(x.abs()))
    }

    fn max_abs_diff(a: &[Vec<f32>], b: &[Vec<f32>]) -> f32 {
        a.iter().zip(b.iter()).flat_map(|(x, y)| x.iter().zip(y.iter()).map(|(p, q)| (p - q).abs())).fold(0.0f32, f32::max)
    }

    /// Gain and effects renders bake the current varispeed. The clip must not keep stretching the result.
    #[test]
    fn render_preserves_stretched_audio() {
        for command in ["clip.gain_render", "clip.effects_render"] {
            for ratio in [0.5_f64, 1.0, 2.0] {
                let mut s = Session::default();
                let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
                let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
                let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
                let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_model::FileFormat::Wav);
                let id = s.new_clip_id();
                crate::edit::place_clip(&mut s, t, Clip::audio(id, "tone", src, 0, 0, 9_600));
                s.edit.selected_clips = vec![id];
                let mut e = Engine::new(s);
                e.execute("clip.gain", &json!({"clip": id.0, "db": -6.0})).unwrap();
                e.execute("clip.conform_to_tempo", &json!({"clip": id.0, "source_bpm": 120.0 * ratio})).unwrap();
                if command == "clip.effects_render" {
                    e.execute("clip.effects_set", &json!({"clip": id.0, "params": {"gain": 3.0}})).unwrap();
                }
                let range = e.session().find_clip(id).unwrap().1.range();
                let before = soundcraft_mix::render_clips(e.session(), t, range);
                e.execute(command, &json!({"clip": id.0})).unwrap();
                let c = e.session().find_clip(id).unwrap().1.clone();
                assert!((c.stretch - 1.0).abs() < 1e-9, "{command} ratio {ratio} left stretch {}", c.stretch);
                assert_eq!(c.gain_db, 0.0);
                let after = soundcraft_mix::render_clips(e.session(), t, range);
                let diff = max_abs_diff(&before, &after);
                assert!(diff < 1e-5, "{command} ratio {ratio} changed the audio by {diff}");
                if ratio < 1.0 {
                    let tail = before.first().map(|ch| peak_from(ch, ch.len() / 2)).unwrap_or(0.0);
                    assert!(tail > 0.02, "{command} conformed tail was silent before render: {tail}");
                }
            }
        }

        // Varispeed on a non-elastic track does not change the clip length. Render still matches it.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.4).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        let src = crate::io::add_source(&mut s, "tone", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "tone", src, 0, 0, 9_600));
        s.edit.selected_clips = vec![id];
        let mut e = Engine::new(s);
        e.execute("clip.elastic_properties", &json!({"clip": id.0, "ratio": 0.5})).unwrap();
        e.execute("clip.gain", &json!({"clip": id.0, "db": -6.0})).unwrap();
        let range = e.session().find_clip(id).unwrap().1.range();
        let before = soundcraft_mix::render_clips(e.session(), t, range);
        e.execute("clip.gain_render", &json!({"clip": id.0})).unwrap();
        let c = e.session().find_clip(id).unwrap().1.clone();
        assert_eq!(c.length, 9_600);
        assert!((c.stretch - 1.0).abs() < 1e-9);
        let after = soundcraft_mix::render_clips(e.session(), t, range);
        assert!(max_abs_diff(&before, &after) < 1e-5);
    }

    /// The clip keeps its effects, so the audio these commands make must not have them too.
    #[test]
    fn clip_effects_are_heard_once_after_the_clip_gets_new_audio() {
        for (command, mut params) in [
            ("clip.gain_render", json!({})),
            ("audiosuite.process", json!({"process": "duplicate"})),
            ("audiosuite.process", json!({"process": "reverse"})),
        ] {
            let mut s = Session::default();
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] };
            let src = crate::io::add_source(&mut s, "steady", buf, None, soundcraft_model::FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "steady", src, 0, 0, 4_800));
            let mut e = Engine::new(s);
            e.execute("clip.effects_set", &json!({"clip": id.0, "params": {"gain": -6.0}})).unwrap();
            let range = soundcraft_time::Range::new(0, 4_800);
            let before = soundcraft_mix::render_clips(e.session(), t, range);
            params["clips"] = json!([id.0]);
            e.execute(command, &params).unwrap();
            assert_ne!(e.session().track(t).unwrap().clips()[0].source(), Some(src), "{command} {params} makes new audio");
            let after = soundcraft_mix::render_clips(e.session(), t, range);
            let diff = max_abs_diff(&before, &after);
            assert!(diff < 1e-5, "{command} {params} changed the audio by {diff}");
            assert!(e.session().edit.values.contains_key(&format!("clip_fx.{}.gain", id.0)), "{command} {params}: the clip has its effects");
        }
    }
}
