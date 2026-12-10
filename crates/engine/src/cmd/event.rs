//! Event menu: time/tempo operations, MIDI operations, markers.
use super::{
    CommandSpec, MAX_POSITION, always, bad, clip_id, clip_ids_param, f32_or, f64_or, has_selection, has_tracks, i64_or, position_param, range_param,
    str_param,
};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::ops::{DurationOp, QuantizeOptions, VelocityOp};
use soundcraft_model::{Clip, ClipContent, ClipId, MarkerKind, Session};
use soundcraft_time::{Samples, TICKS_PER_QUARTER};
use std::cell::RefCell;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("event.tempo", "Tempo Change", [], None, "{bpm, at?: position (default session start)}", always, tempo),
        cmd!("event.tempo_remove", "Remove Tempo Change", [], None, "{at}", always, |e, p| {
            let at = position_param(e, "event.tempo_remove", p, "at")?.unwrap_or(0);
            let s = e.session_mut();
            let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
            Ok(json!({"removed": s.tempo.remove_tempo(tick)}))
        }),
        cmd!("event.meter", "Change Meter...", ["Event", "Time Operations"], None, "{numerator, denominator, at?: position}", always, meter),
        cmd!("event.tempo_scale", "Scale...", ["Event", "Tempo Operations"], None, "{factor}", always, |e, p| {
            let f = f64_or(p, "factor", 1.0);
            e.session_mut().tempo.scale_tempos(f).map_err(|err| bad("event.tempo_scale", err.to_string()))?;
            Ok(json!({}))
        }),
        cmd!("event.tempo_constant", "Constant...", ["Event", "Tempo Operations"], None, "{bpm, start?, end?}", always, tempo_constant),
        cmd!("event.insert_time", "Insert Time...", ["Event", "Time Operations"], None, "{start?, length | end}", has_tracks, insert_time),
        cmd!("event.cut_time", "Cut Time...", ["Event", "Time Operations"], None, "{start?, end?}", has_tracks, cut_time),
        cmd!(
            "event.quantize",
            "Quantize...",
            ["Event", "MIDI Operations"],
            Some("Alt+0"),
            "{grid?: 1/16 | ticks, strength?: 100, swing?: 0, clips?}",
            has_selection,
            quantize
        ),
        cmd!("event.transpose", "Transpose...", ["Event", "MIDI Operations"], Some("Alt+T"), "{semitones, clips?}", has_selection, |e, p| {
            let st = i64_or(p, "semitones", 0).clamp(-127, 127) as i32;
            midi_op(e, p, move |n| soundcraft_midi::ops::transpose(n, st))
        }),
        cmd!(
            "event.reverse_notes",
            "Reverse Notes",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} — the notes play backwards within their own span (first start to last end); with indices, only those notes of clip, and the result gives their new indices. Controllers and SysEx stay put.",
            has_selection,
            |e, p| note_op(e, p, "event.reverse_notes", soundcraft_midi::ops::reverse)
        ),
        cmd!(
            "event.invert_pitches",
            "Invert Pitches",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} — the highest and lowest pitches swap and the rest mirror between them; with indices, only those notes of clip, and the result gives their new indices",
            has_selection,
            |e, p| note_op(e, p, "event.invert_pitches", soundcraft_midi::ops::invert)
        ),
        cmd!(
            "event.double_length",
            "Double Length",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} — the notes take twice as long: starts (from the clip start) and lengths double, controllers and SysEx move with them, and the clip doubles too, up to the next clip on its track. With indices, only those notes of clip, from the earliest of them, and controllers and SysEx stay where they are; the clip grows to hold them and the result gives their new indices. past_end counts the notes this moves past the clip's end, where they don't play.",
            has_selection,
            |e, p| time_scale(e, p, "event.double_length", 2, 1)
        ),
        cmd!(
            "event.halve_length",
            "Halve Length",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} — the notes take half as long: starts (from the clip start) and lengths halve, controllers and SysEx move with them, and the clip halves too. With indices, only those notes of clip, from the earliest of them, and controllers and SysEx stay where they are; the result gives their new indices.",
            has_selection,
            |e, p| time_scale(e, p, "event.halve_length", 1, 2)
        ),
        cmd!(
            "event.change_velocity",
            "Change Velocity...",
            ["Event", "MIDI Operations"],
            None,
            "{set?|add?|scale?|min?,max?, clips?}",
            has_selection,
            velocity
        ),
        cmd!(
            "event.change_duration",
            "Change Duration...",
            ["Event", "MIDI Operations"],
            Some("Alt+P"),
            "{set?|add?|scale?|legato?: gap, clips?}",
            has_selection,
            duration
        ),
        cmd!("event.remove_duplicate_notes", "Remove Duplicate Notes", ["Event"], None, "{clips?}", has_selection, |e, p| {
            let ids = clip_ids_param(e, p);
            let s = e.session_mut();
            let mut n = 0;
            for id in ids {
                if let Some(c) = s.find_clip_mut(id)
                    && let ClipContent::Midi { sequence } = &mut c.content
                {
                    n += sequence.remove_duplicates()
                }
            }
            Ok(json!({"removed": n}))
        }),
        cmd!("event.add_key_change", "Add Key Change...", ["Event"], None, "{key: 'C major', at?}", always, |e, p| {
            let key = str_param(p, "key").unwrap_or("C major").to_string();
            let at = position_param(e, "event.add_key_change", p, "at")?.unwrap_or(0);
            let s = e.session_mut();
            s.key_signatures.retain(|(t, _)| *t != at);
            s.key_signatures.push((at, key));
            s.key_signatures.sort_by_key(|k| k.0);
            Ok(json!({}))
        }),
        cmd!("event.renumber_bars", "Renumber Bars...", ["Event"], None, "{}", always, |_, _| Ok(json!({"note": "bars start at 1"}))),
        cmd!("event.all_notes_off", "All MIDI Notes Off", ["Event"], Some("Cmd+Shift+."), "{}", always, |e, _| {
            e.transport_requests.push(crate::TransportRequest::AllNotesOff);
            Ok(json!({}))
        }),
        cmd!("event.midi_note", "Add MIDI Note", [], None, "{clip, pitch, start_ticks, length_ticks, velocity?: 100}", has_selection, add_note),
        cmd!(
            "markers.add",
            "New Memory Location",
            [],
            Some("Enter"),
            "{name?, at?, start?, end?, kind?: marker|selection|none, ruler?: 1..5}",
            always,
            add_marker
        ),
        cmd!("markers.delete", "Delete Memory Location", [], None, "{number | id}", always, delete_marker),
        cmd!("markers.edit", "Edit Memory Location", [], None, "{number | id, name?, comments?, at?, color?: [r,g,b] | null}", always, edit_marker),
        cmd!(noundo "markers.recall", "Recall Memory Location", [], Some("Period + n + Period"), "{number}", always, recall_marker),
        cmd!(noundo "markers.next", "Go to Next Marker", [], None, "{}", always, |e, _| step_marker(e, 1)),
        cmd!(noundo "markers.previous", "Go to Previous Marker", [], None, "{}", always, |e, _| step_marker(e, -1)),
    ]
}

fn tempo(e: &mut Engine, p: &Value) -> Result<Value> {
    let bpm = f64_or(p, "bpm", f64::NAN);
    let at = position_param(e, "event.tempo", p, "at")?.or(position_param(e, "event.tempo", p, "start")?).unwrap_or(0);
    let s = e.session_mut();
    let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
    s.tempo.set_tempo(tick, bpm).map_err(|err| bad("event.tempo", err.to_string()))?;
    Ok(json!({"tick": tick, "bpm": bpm}))
}

fn tempo_constant(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.tempo_constant";
    let r = range_param(e, id, p)?;
    let s = e.session();
    let (t0, t1) = (s.tempo.samples_to_ticks(r.start, s.sample_rate), s.tempo.samples_to_ticks(r.end, s.sample_rate));
    let bpm = f64_or(p, "bpm", f64::NAN);
    let s = e.session_mut();
    if t1 <= t0 {
        // An empty range sets the tempo at its start, which may come from the selection.
        s.tempo.set_tempo(t0, bpm).map_err(|err| bad(id, err.to_string()))?;
        return Ok(json!({"tick": t0, "bpm": bpm}));
    }
    // Read before the edit: the end is a musical position, and the new tempo moves it in samples.
    let after = s.tempo.tempo_at_tick(t1);
    let had_end = s.tempo.tempos().iter().any(|x| x.tick == t1);
    s.tempo.set_tempo(t0, bpm).map_err(|err| bad(id, err.to_string()))?;
    let inside: Vec<i64> = s.tempo.tempos().iter().map(|x| x.tick).filter(|t| *t > t0 && *t < t1).collect();
    for t in inside {
        s.tempo.remove_tempo(t);
    }
    if !had_end {
        s.tempo.set_tempo(t1, after).map_err(|err| bad(id, err.to_string()))?;
    }
    Ok(json!({"tick": t0, "end_tick": t1, "bpm": bpm}))
}

fn meter(e: &mut Engine, p: &Value) -> Result<Value> {
    let num = i64_or(p, "numerator", 4).clamp(1, 64) as u32;
    let den = i64_or(p, "denominator", 4).clamp(1, 64) as u32;
    let at = position_param(e, "event.meter", p, "at")?.unwrap_or(0);
    let s = e.session_mut();
    let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
    s.tempo.set_meter(tick, num, den).map_err(|err| bad("event.meter", err.to_string()))?;
    Ok(json!({"meter": format!("{num}/{den}")}))
}

fn insert_time(e: &mut Engine, p: &Value) -> Result<Value> {
    let r = range_param(e, "event.insert_time", p)?;
    if r.is_empty() {
        return Err(bad("event.insert_time", "give `start` and `length` or `end`"));
    }
    let s = e.session_mut();
    let ids: Vec<_> = s.tracks.iter().map(|t| t.id).collect();
    for t in ids {
        crate::edit::separate_all_at(s, t, r.start);
        crate::edit::insert_silence(s, t, r);
        if let Some(tr) = s.track_mut(t) {
            for l in &mut tr.automation {
                l.shift_from(r.start, r.len());
            }
        }
    }
    for m in &mut s.markers {
        if m.start >= r.start {
            m.start += r.len();
            m.end += r.len();
        } else if m.end > r.start {
            m.end += r.len();
        }
    }
    for (at, _) in &mut s.key_signatures {
        if *at >= r.start {
            *at = at.saturating_add(r.len());
        }
    }
    Ok(json!({"inserted": r.len()}))
}

fn cut_time(e: &mut Engine, p: &Value) -> Result<Value> {
    let r = range_param(e, "event.cut_time", p)?;
    if r.is_empty() {
        return Err(bad("event.cut_time", "selection is empty"));
    }
    let s = e.session_mut();
    let ids: Vec<_> = s.tracks.iter().map(|t| t.id).collect();
    for t in ids {
        crate::edit::clear_all_range(s, t, r, false);
        crate::edit::shift_from(s, t, r.end, -r.len());
        if let Some(tr) = s.track_mut(t) {
            for l in &mut tr.automation {
                l.clear_range(r.start, r.end);
                l.shift_from(r.end, -r.len());
            }
        }
    }
    s.markers.retain(|m| !r.contains(m.start));
    for m in &mut s.markers {
        if m.start >= r.end {
            m.start -= r.len();
            m.end -= r.len();
        } else if m.end >= r.end {
            m.end -= r.len();
        } else if m.end > r.start {
            m.end = r.start;
        }
    }
    s.key_signatures.retain(|(at, _)| !r.contains(*at));
    for (at, _) in &mut s.key_signatures {
        if *at >= r.end {
            *at -= r.len();
        }
    }
    Ok(json!({"removed": r.len()}))
}

/// Runs `f` on the notes of each selected MIDI clip; other clips are skipped. Clips whose notes
/// don't change are left alone, so a run that changes nothing leaves no undo step.
fn midi_op(e: &mut Engine, p: &Value, f: impl Fn(&mut [soundcraft_midi::Note])) -> Result<Value> {
    let mut n = 0;
    for id in clip_ids_param(e, p) {
        n += super::midi::edit_seq(e, id, |seq| {
            f(&mut seq.notes);
            seq.sort();
            seq.notes.len()
        })
        .unwrap_or(0);
    }
    Ok(json!({"notes": n}))
}

/// [`midi_op`], or with `indices` only those notes of `clip`; then the result also gives where
/// they are after sorting, so the MIDI Editor can keep them selected. Out-of-range and repeated
/// indices are ignored, as in `midi.notes_move`.
fn note_op(e: &mut Engine, p: &Value, cmd: &str, f: impl Fn(&mut [soundcraft_midi::Note])) -> Result<Value> {
    if p.get("indices").is_none() {
        return midi_op(e, p, f);
    }
    let id = clip_id(p, cmd)?;
    let idx = super::midi::indices(p);
    let edited = super::midi::edit_seq(e, id, |seq| {
        let at: Vec<usize> = (0..seq.notes.len()).filter(|i| idx.contains(i)).collect();
        let mut picked: Vec<_> = at.iter().map(|&i| seq.notes[i]).collect();
        f(&mut picked);
        for (&i, n) in at.iter().zip(&picked) {
            seq.notes[i] = *n;
        }
        let indices = super::midi::sort_and_locate(seq, &picked);
        json!({"notes": picked.len(), "indices": indices})
    });
    edited.ok_or_else(|| bad(cmd, if e.session().find_clip(id).is_some() { "not a MIDI clip" } else { "no such clip" }))
}

/// Double Length and Halve Length: scales MIDI timing by `num / den`.
/// - Whole clips: the notes, controllers and SysEx scale from the clip start, and so does the
///   clip's own length.
/// - With `indices`: only those notes of `clip`, from the earliest of them; the clip only grows,
///   to hold them. Controllers and SysEx stay where they are: the notes left unselected, which
///   don't move, play with them too.
///
/// A clip never grows over the next clip on its track. `past_end` counts the notes this moves from
/// before the clip's end to at or after it, where they don't play. Clips that don't change are left
/// alone, so a run that changes nothing leaves no undo step.
fn time_scale(e: &mut Engine, p: &Value, cmd: &str, num: i64, den: i64) -> Result<Value> {
    if p.get("indices").is_some() {
        let id = clip_id(p, cmd)?;
        let ended = clip_end(e.session(), id);
        let starts = RefCell::new(Vec::new());
        let mut r = note_op(e, p, cmd, |notes| {
            let anchor = notes.iter().map(|n| n.start).min().unwrap_or(0);
            starts.replace(scale_notes(notes, anchor, num, den));
        })?;
        let latest = match e.session().find_clip(id).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => {
                let at = r["indices"].as_array().into_iter().flatten().filter_map(Value::as_u64);
                at.filter_map(|i| sequence.notes.get(i as usize)).map(soundcraft_midi::Note::end).max()
            }
            _ => None,
        };
        // `fit_clip` compares in samples, so the end moves only for a note-off past it.
        if let Some(end) = latest {
            fit_clip(e, id, end as f64, true);
        }
        r["past_end"] = json!(silenced(e.session(), id, ended, &starts.into_inner()));
        return Ok(r);
    }
    let ids: Vec<ClipId> = clip_ids_param(e, p)
        .into_iter()
        .filter(|&id| matches!(e.session().find_clip(id), Some((_, c)) if matches!(c.content, ClipContent::Midi { .. })))
        .collect();
    if ids.is_empty() {
        return Ok(json!({"notes": 0, "past_end": 0}));
    }
    let (mut notes, mut past) = (0, 0);
    for id in ids {
        let (was, ended) = (clip_ticks(e.session(), id), clip_end(e.session(), id));
        let starts = super::midi::edit_seq(e, id, |sequence| {
            let tick = |t: i64| soundcraft_midi::ops::scale_tick(t, 0, num, den).clamp(-MAX_POSITION, MAX_POSITION);
            let starts = scale_notes(&mut sequence.notes, 0, num, den);
            sequence.ctrls.iter_mut().for_each(|c| c.tick = tick(c.tick));
            sequence.sysex.iter_mut().for_each(|x| x.tick = tick(x.tick));
            sequence.sort();
            notes += sequence.notes.len();
            starts
        })
        .unwrap_or_default();
        fit_clip(e, id, was * num as f64 / den as f64, num > den);
        past += silenced(e.session(), id, ended, &starts);
    }
    Ok(json!({"notes": notes, "past_end": past}))
}

/// [`soundcraft_midi::ops::scale_time`], keeping positions within ±[`MAX_POSITION`] as other
/// commands do. Returns each note's start before and after.
fn scale_notes(notes: &mut [soundcraft_midi::Note], anchor: i64, num: i64, den: i64) -> Vec<(i64, i64)> {
    let before: Vec<i64> = notes.iter().map(|n| n.start).collect();
    soundcraft_midi::ops::scale_time(notes, anchor, num, den);
    for n in notes.iter_mut() {
        n.start = n.start.clamp(-MAX_POSITION, MAX_POSITION);
        n.length = n.length.clamp(1, MAX_POSITION);
    }
    before.into_iter().zip(notes.iter().map(|n| n.start)).collect()
}

/// The clip's length in ticks, from its start's tick, which its notes count from, to its end, which
/// can fall between ticks.
fn tick_length(s: &Session, c: &Clip) -> f64 {
    s.tempo.samples_to_ticks_f(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate) as f64
}

/// [`tick_length`] of the clip `id`, or 0 if there is none.
fn clip_ticks(s: &Session, id: ClipId) -> f64 {
    s.find_clip(id).map_or(0.0, |(_, c)| tick_length(s, c))
}

/// The sample `ticks` after tick `base`, where `ticks` can end between ticks. Tempo changes fall
/// on whole ticks, so the part of a tick takes the same part of that tick's samples.
fn sample_at(s: &Session, base: i64, ticks: f64) -> Samples {
    let whole = ticks.floor();
    let at = base.saturating_add(whole as i64);
    let (from, to) = (s.tempo.tick_to_samples(at, s.sample_rate), s.tempo.tick_to_samples(at.saturating_add(1), s.sample_rate));
    from.saturating_add(((ticks - whole) * to.saturating_sub(from) as f64).round() as Samples)
}

/// The end of the clip `id`, or 0 if there is none.
fn clip_end(s: &Session, id: ClipId) -> Samples {
    s.find_clip(id).map_or(0, |(_, c)| c.end())
}

/// How many of the scaled notes, whose starts went from `.0` to `.1` in `starts`, started before
/// the clip's end, which was at sample `ended`, and now start at or after it, where they don't
/// play. Compared where playback puts the note-on: in samples, since a clip can end between ticks,
/// and moved by the track's MIDI delay. Only these notes count, so one the clip has grown over
/// can't cancel one this left behind.
fn silenced(s: &Session, id: ClipId, ended: Samples, starts: &[(i64, i64)]) -> usize {
    let Some((on, end)) = note_ons(s, id) else { return 0 };
    starts.iter().filter(|&&(before, after)| on(before) < ended && on(after) >= end).count()
}

/// How many notes of the MIDI clip `id` start at or after its end, where playback puts their
/// note-on, so they don't play; 0 for any other clip. The MIDI Editor shows the clip only up to
/// its end, so it reports these.
pub fn notes_past_end(s: &Session, id: ClipId) -> usize {
    let Some((_, Clip { content: ClipContent::Midi { sequence }, .. })) = s.find_clip(id) else { return 0 };
    let Some((on, end)) = note_ons(s, id) else { return 0 };
    sequence.notes.iter().filter(|n| on(n.start) >= end).count()
}

/// Where playback puts the note-on of a note `tick` ticks into the clip `id`: in samples, and moved
/// by its track's MIDI delay. With the clip's end, after which a note doesn't play.
fn note_ons(s: &Session, id: ClipId) -> Option<(impl Fn(i64) -> Samples + '_, Samples)> {
    let (t, c) = s.find_clip(id)?;
    let (base, delay) = (s.tempo.samples_to_ticks(c.start, s.sample_rate), super::track_more::rtp_of(s, t).delay_ticks);
    let on = move |tick: i64| s.tempo.tick_to_samples(base.saturating_add(tick.saturating_add(delay).max(0)), s.sample_rate);
    Some((on, c.end()))
}

/// Moves the clip's end to `ticks` after its start's tick, which can fall between ticks. If `grow`,
/// the end only moves later, up to the next clip on its track: a clip that already reaches past
/// that keeps its end. Otherwise it only moves earlier. The session is taken for writing only if
/// the end moves.
fn fit_clip(e: &mut Engine, id: ClipId, ticks: f64, grow: bool) {
    let s = e.session();
    let Some((t, c)) = s.find_clip(id) else { return };
    let (start, old_end) = (c.start, c.end());
    let end = sample_at(s, s.tempo.samples_to_ticks(start, s.sample_rate), ticks);
    let end = if grow {
        let next = s.track(t).and_then(|tr| tr.clips().iter().filter(|o| o.start > start && o.id != id).map(|o| o.start).min());
        end.min(next.unwrap_or(Samples::MAX)).max(old_end)
    } else {
        end.min(old_end)
    };
    if end == old_end {
        return;
    }
    // A clip keeps at least a sample: trim a copy first, in case that puts the end back.
    let mut trimmed = c.clone();
    trimmed.trim_end_to(end);
    if trimmed.end() != old_end
        && let Some(c) = e.session_mut().find_clip_mut(id)
    {
        *c = trimmed;
    }
}

fn grid_ticks(p: &Value) -> i64 {
    match p.get("grid") {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(240).clamp(1, TICKS_PER_QUARTER * 16),
        Some(Value::String(s)) => match s.trim() {
            "1/1" | "1" | "bar" => TICKS_PER_QUARTER * 4,
            "1/2" => TICKS_PER_QUARTER * 2,
            "1/4" => TICKS_PER_QUARTER,
            "1/4t" => TICKS_PER_QUARTER * 2 / 3,
            "1/8" => TICKS_PER_QUARTER / 2,
            "1/8t" => TICKS_PER_QUARTER / 3,
            "1/16t" => TICKS_PER_QUARTER / 6,
            "1/32" => TICKS_PER_QUARTER / 8,
            "1/64" => TICKS_PER_QUARTER / 16,
            _ => TICKS_PER_QUARTER / 4,
        },
        _ => TICKS_PER_QUARTER / 4,
    }
}

fn quantize(e: &mut Engine, p: &Value) -> Result<Value> {
    let opts = QuantizeOptions {
        grid_ticks: grid_ticks(p),
        strength: (f32_or(p, "strength", 100.0) / 100.0).clamp(0.0, 1.0),
        swing: (f32_or(p, "swing", 0.0) / 100.0).clamp(0.0, 1.0),
        ..QuantizeOptions::default()
    };
    midi_op(e, p, move |n| soundcraft_midi::ops::quantize(n, &opts))
}

fn velocity(e: &mut Engine, p: &Value) -> Result<Value> {
    let op = if let Some(v) = p.get("set").and_then(Value::as_u64) {
        VelocityOp::Set(v.min(127) as u8)
    } else if let Some(v) = p.get("add").and_then(Value::as_i64) {
        VelocityOp::Add(v.clamp(-127, 127) as i32)
    } else if let Some(v) = p.get("scale").and_then(Value::as_f64) {
        VelocityOp::Scale((v as f32).clamp(0.0, 10.0))
    } else {
        VelocityOp::Limit { min: i64_or(p, "min", 1).clamp(1, 127) as u8, max: i64_or(p, "max", 127).clamp(1, 127) as u8 }
    };
    midi_op(e, p, move |n| soundcraft_midi::ops::change_velocity(n, op))
}

fn duration(e: &mut Engine, p: &Value) -> Result<Value> {
    let op = if let Some(v) = p.get("set").and_then(Value::as_i64) {
        DurationOp::Set(v.max(1))
    } else if let Some(v) = p.get("add").and_then(Value::as_i64) {
        DurationOp::Add(v)
    } else if let Some(v) = p.get("scale").and_then(Value::as_f64) {
        DurationOp::Scale((v as f32).clamp(0.01, 100.0))
    } else {
        DurationOp::Legato { gap: i64_or(p, "legato", 0).max(0) }
    };
    midi_op(e, p, move |n| soundcraft_midi::ops::change_duration(n, op))
}

fn add_note(e: &mut Engine, p: &Value) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let id = *ids.first().ok_or_else(|| bad("event.midi_note", "`clip` required"))?;
    let note = soundcraft_midi::Note {
        pitch: i64_or(p, "pitch", 60).clamp(0, 127) as u8,
        velocity: i64_or(p, "velocity", 100).clamp(1, 127) as u8,
        release_velocity: 64,
        channel: i64_or(p, "channel", 0).clamp(0, 15) as u8,
        start: i64_or(p, "start_ticks", 0).max(0),
        length: i64_or(p, "length_ticks", TICKS_PER_QUARTER).max(1),
    };
    let s = e.session_mut();
    match s.find_clip_mut(id).map(|c| &mut c.content) {
        Some(ClipContent::Midi { sequence }) => {
            sequence.notes.push(note);
            sequence.sort();
            Ok(json!({"notes": sequence.notes.len()}))
        }
        _ => Err(bad("event.midi_note", "not a MIDI clip")),
    }
}

fn add_marker(e: &mut Engine, p: &Value) -> Result<Value> {
    let sel = e.session().edit.selection;
    let at = position_param(e, "markers.add", p, "at")?;
    let st = position_param(e, "markers.add", p, "start")?;
    let en = position_param(e, "markers.add", p, "end")?;
    let kind = match p.get("kind") {
        None | Some(Value::Null) => MarkerKind::Marker,
        Some(v) => match v.as_str() {
            Some("marker") => MarkerKind::Marker,
            Some("selection") => MarkerKind::Selection,
            Some("none") => MarkerKind::None,
            Some(other) => return Err(bad("markers.add", format!("unknown kind `{other}`"))),
            // A present non-string is neither a documented kind nor an omitted one.
            None => return Err(bad("markers.add", "kind must be a string")),
        },
    };
    let (a, b) = match (at, st, en) {
        (Some(a), _, _) => (a, a),
        (None, Some(a), Some(b)) => (a, b),
        (None, Some(p), None) | (None, None, Some(p)) => (p, p),
        _ if kind == MarkerKind::Selection => (sel.start, sel.end),
        _ => {
            let point = if e.transport.playing { e.transport.position } else { sel.start };
            (point, point)
        }
    };
    let s = e.session_mut();
    let n = s.markers.len() + 1;
    let name = str_param(p, "name").map_or_else(|| format!("Marker {n}"), str::to_string);
    let id = s.add_marker(&name, kind, a.max(0), b.max(a).max(0));
    if let Some(m) = s.markers.iter_mut().find(|m| m.id == id) {
        m.ruler = i64_or(p, "ruler", 1).clamp(1, 5) as u8;
    }
    let number = s.marker(id).map_or(0, |m| m.number);
    Ok(json!({"id": id, "number": number}))
}

fn marker_index(e: &Engine, p: &Value, cmd: &str) -> Result<usize> {
    let s = e.session();
    let idx = if let Some(n) = p.get("number").and_then(Value::as_u64) {
        s.markers.iter().position(|m| u64::from(m.number) == n)
    } else if let Some(n) = p.get("id").and_then(Value::as_u64) {
        s.markers.iter().position(|m| m.id.0 == n)
    } else if let Some(name) = str_param(p, "name") {
        s.markers.iter().position(|m| m.name == name)
    } else {
        None
    };
    idx.ok_or_else(|| bad(cmd, "unknown memory location (give `number`, `id` or `name`)"))
}

fn delete_marker(e: &mut Engine, p: &Value) -> Result<Value> {
    let i = marker_index(e, p, "markers.delete")?;
    e.session_mut().markers.remove(i);
    Ok(json!({}))
}

fn edit_marker(e: &mut Engine, p: &Value) -> Result<Value> {
    let i = marker_index(e, p, "markers.edit")?;
    let at = position_param(e, "markers.edit", p, "at")?;
    let color = match p.get("color") {
        None => None,
        Some(Value::Null) => Some(None),
        Some(Value::Array(a)) if a.len() == 3 => {
            let ch = |i: usize| a.get(i).and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok());
            match (ch(0), ch(1), ch(2)) {
                (Some(r), Some(g), Some(b)) => Some(Some([r, g, b])),
                _ => return Err(bad("markers.edit", "`color` components must be integers 0..=255")),
            }
        }
        Some(_) => return Err(bad("markers.edit", "`color` must be [r,g,b] or null")),
    };
    let s = e.session_mut();
    let Some(m) = s.markers.get_mut(i) else { return Err(bad("markers.edit", "gone")) };
    if let Some(c) = color {
        m.color = c;
    }
    // `name` is the documented new name; when it was the selector it already matches, so this is a no-op.
    if let Some(n) = str_param(p, "rename").or_else(|| str_param(p, "name")) {
        m.name = n.to_string();
    }
    if let Some(c) = str_param(p, "comments") {
        m.comments = c.to_string();
    }
    if let Some(a) = at {
        let len = m.end - m.start;
        m.start = a.max(0);
        m.end = m.start + len;
    }
    s.markers.sort_by_key(|m| m.start);
    Ok(json!({}))
}

fn recall_marker(e: &mut Engine, p: &Value) -> Result<Value> {
    let i = marker_index(e, p, "markers.recall")?;
    let s = e.session();
    let Some(m) = s.markers.get(i).cloned() else { return Err(bad("markers.recall", "gone")) };
    let s = e.session_mut();
    match m.kind {
        MarkerKind::Marker => s.edit.selection = soundcraft_time::Range::point(m.start),
        MarkerKind::Selection => s.edit.selection = soundcraft_time::Range::new(m.start, m.end),
        MarkerKind::None => {}
    }
    s.edit.playhead = m.start;
    e.transport_requests.push(crate::TransportRequest::Locate(m.start));
    Ok(json!({"at": m.start}))
}

fn step_marker(e: &mut Engine, dir: i64) -> Result<Value> {
    let cur = e.session().edit.selection.start;
    let s = e.session();
    let target = if dir > 0 {
        s.markers.iter().map(|m| m.start).filter(|t| *t > cur).min()
    } else {
        s.markers.iter().map(|m| m.start).filter(|t| *t < cur).max()
    };
    let Some(t) = target else { return Ok(json!({"moved": false})) };
    let s = e.session_mut();
    s.edit.selection = soundcraft_time::Range::point(t);
    s.edit.playhead = t;
    e.transport_requests.push(crate::TransportRequest::Locate(t));
    Ok(json!({"at": t}))
}

#[cfg(test)]
mod tests {
    use crate::demo::demo_engine;
    use serde_json::json;

    #[test]
    fn grid_ticks_accepts_the_quarter_triplet() {
        use super::{TICKS_PER_QUARTER, grid_ticks};
        assert_eq!(grid_ticks(&json!({"grid": "1/4t"})), TICKS_PER_QUARTER * 2 / 3);
    }

    #[test]
    fn tempo_constant_with_an_empty_range_sets_the_tempo_at_its_start() {
        use soundcraft_time::Range;
        let mut e = demo_engine();
        e.session_mut().edit.selection = Range::point(96_000);
        let r = e.execute("event.tempo_constant", &json!({"bpm": 90.0, "end": 96_000})).unwrap();
        let s = e.session();
        let tick = s.tempo.samples_to_ticks(96_000, s.sample_rate);
        assert_eq!(r["tick"], tick);
        assert_eq!(s.tempo.tempo_at_tick(tick), 90.0);
    }

    /// `start` is optional for insert/cut time: it defaults to the selection start, then `end`/`length` apply.
    #[test]
    fn insert_and_cut_time_without_start_use_selection_start() {
        use soundcraft_time::Range;
        let mut e = demo_engine();
        let a = e.session().edit.selection.start;
        let run = |e: &mut crate::Engine, sel: Range, id: &str, params: serde_json::Value| {
            e.session_mut().edit.selection = sel;
            e.execute(id, &params).unwrap()
        };
        // Point selection.
        assert_eq!(run(&mut e, Range::point(a), "event.insert_time", json!({"length": 48000}))["inserted"], 48000);
        assert_eq!(run(&mut e, Range::point(a), "event.cut_time", json!({"end": a + 5000}))["removed"], 5000);
        assert_eq!(run(&mut e, Range::point(a), "event.cut_time", json!({"length": 700}))["removed"], 700);
        // A non-empty selection must not override the given `end`/`length`.
        let sel = Range::new(a, a + 100);
        assert_eq!(run(&mut e, sel, "event.insert_time", json!({"length": 48000}))["inserted"], 48000);
        assert_eq!(run(&mut e, sel, "event.insert_time", json!({"end": a + 2000}))["inserted"], 2000);
        assert_eq!(run(&mut e, sel, "event.cut_time", json!({"end": a + 5000}))["removed"], 5000);
        // A null `start` takes the same path.
        assert_eq!(run(&mut e, sel, "event.cut_time", json!({"start": null, "end": a + 3000}))["removed"], 3000);
        assert_eq!(run(&mut e, sel, "event.insert_time", json!({"start": null, "length": 900}))["inserted"], 900);
        // An explicit `start` still wins over the selection.
        let r = run(&mut e, sel, "event.cut_time", json!({"start": a + 1000, "end": a + 3000}));
        assert_eq!(r["removed"], 2000);
        assert_eq!(run(&mut e, sel, "event.insert_time", json!({"start": a + 1000, "length": 500}))["inserted"], 500);
    }

    /// The tempo-ruler dialog runs `event.tempo` with `bpm` and `at`; the change must land at that position.
    #[test]
    fn tempo_change_at_position_is_applied() {
        let mut e = demo_engine();
        let sr = e.session().sample_rate;
        let at = sr.samples(4.0);
        e.execute("event.tempo", &json!({"bpm": 133.5, "at": at})).unwrap();
        let s = e.session();
        let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
        assert!((s.tempo.tempo_at_tick(tick) - 133.5).abs() < 1e-9);
    }

    /// Changing the initial meter keeps a later meter change at its bar (issue #250).
    #[test]
    fn earlier_meter_change_keeps_later_meter_on_its_bar() {
        use soundcraft_time::BarBeat;
        let mut e = crate::Engine::default();
        assert_eq!(e.session().sample_rate.hz(), 48_000);
        e.execute("event.meter", &json!({"numerator": 3, "denominator": 4, "at": 192_000})).unwrap();
        e.execute("event.meter", &json!({"numerator": 6, "denominator": 4, "at": 0})).unwrap();
        let map = &e.session().tempo;
        let later = map.meters().get(1).copied().unwrap();
        assert_eq!((later.numerator, later.denominator), (3, 4));
        assert_eq!(map.bar_beat_at_tick(later.tick), BarBeat { bar: 3, beat: 1, tick: 0 });
        let bar2_beat3 = BarBeat { bar: 2, beat: 3, tick: 0 };
        assert_eq!(map.bar_beat_at_tick(map.tick_at_bar_beat(bar2_beat3)), bar2_beat3);
    }

    fn marker_name(e: &crate::Engine, id: u64) -> String {
        e.session().markers.iter().find(|m| m.id.0 == id).map(|m| m.name.clone()).unwrap_or_default()
    }

    /// `markers.edit` documents `name`: with `id` or `number` selecting the location, it is the new name.
    #[test]
    fn edit_marker_renames_with_documented_name() {
        let mut e = crate::Engine::default();
        let verse = e.execute("markers.add", &json!({"name": "Verse", "at": 1000})).unwrap();
        let outro = e.execute("markers.add", &json!({"name": "Outro", "at": 3000})).unwrap();
        let (verse_id, outro_id) = (verse["id"].as_u64().unwrap(), outro["id"].as_u64().unwrap());

        e.execute("markers.edit", &json!({"id": verse_id, "name": "Chorus"})).unwrap();
        assert_eq!((marker_name(&e, verse_id), marker_name(&e, outro_id)), ("Chorus".into(), "Outro".into()));

        e.execute("markers.edit", &json!({"number": outro["number"], "name": "Bridge"})).unwrap();
        assert_eq!((marker_name(&e, verse_id), marker_name(&e, outro_id)), ("Chorus".into(), "Bridge".into()));

        e.execute("markers.edit", &json!({"name": "Bridge", "comments": "last"})).unwrap();
        let s = e.session();
        let bridge = s.markers.iter().find(|m| m.id.0 == outro_id).unwrap();
        assert_eq!((bridge.name.as_str(), bridge.comments.as_str()), ("Bridge", "last"));
    }

    /// `markers.add` with only `start` or only `end` places the marker there, not at the edit selection.
    #[test]
    fn markers_add_start_or_end_alone_is_used() {
        let mut e = demo_engine();
        assert_ne!(e.session().edit.selection.start, 96_000);
        let a = e.execute("markers.add", &json!({"name": "A", "start": 96_000})).unwrap();
        let b = e.execute("markers.add", &json!({"name": "B", "end": 96_000})).unwrap();
        let c = e.execute("markers.add", &json!({"name": "C", "start": 1000, "end": 2000})).unwrap();
        let find = |r: &serde_json::Value| e.session().markers.iter().find(|m| Some(m.id.0) == r["id"].as_u64()).map(|m| (m.start, m.end));
        assert_eq!(find(&a), Some((96_000, 96_000)));
        assert_eq!(find(&b), Some((96_000, 96_000)));
        assert_eq!(find(&c), Some((1000, 2000)));
    }

    /// A plain marker added during playback is a point at the playhead, whatever the edit selection is.
    #[test]
    fn markers_add_while_playing_is_a_point_at_the_playhead() {
        let mut e = demo_engine();
        e.session_mut().edit.selection.start = 48_000;
        e.session_mut().edit.selection.end = 48_000;
        e.transport.playing = true;
        e.transport.position = 4800;
        let r = e.execute("markers.add", &json!({"name": "M"})).unwrap();
        let m = e.session().markers.iter().find(|m| Some(m.id.0) == r["id"].as_u64()).map(|m| (m.start, m.end));
        assert_eq!(m, Some((4800, 4800)));
    }

    /// `markers.edit` documents `color`: it sets the memory location's RGB colour, undoably; `null` clears it.
    #[test]
    fn edit_marker_sets_documented_color() {
        let mut e = demo_engine();
        let n = e.session().markers.first().unwrap().number;
        let color = |e: &crate::Engine| e.session().markers.iter().find(|m| m.number == n).unwrap().color;
        assert_eq!(color(&e), None);

        e.execute("markers.edit", &json!({"number": n, "color": [255, 0, 0]})).unwrap();
        assert_eq!(color(&e), Some([255, 0, 0]));
        assert!(e.undo());
        assert_eq!(color(&e), None);
        assert!(e.redo());
        assert_eq!(color(&e), Some([255, 0, 0]));

        e.execute("markers.edit", &json!({"number": n, "color": null})).unwrap();
        assert_eq!(color(&e), None);

        for bad in [json!([1, 2]), json!([1, 2, 300]), json!("red"), json!([1, 2, -3])] {
            assert!(e.execute("markers.edit", &json!({"number": n, "color": bad})).is_err());
            assert_eq!(color(&e), None);
        }
    }

    /// `markers.add` rejects an unknown or non-string `kind` instead of silently adding a plain
    /// marker; an absent or null one still means a plain marker.
    #[test]
    fn markers_add_rejects_an_unknown_kind() {
        let mut e = crate::Engine::default();
        let err = e.execute("markers.add", &json!({"name": "x", "kind": "garbage"})).unwrap_err();
        assert!(err.to_string().contains("kind"), "unexpected error: {err}");
        assert!(e.session().markers.is_empty());
        for bad in [json!(123), json!(true), json!(["marker"]), json!({"kind": "marker"}), json!(1.5)] {
            let err = e.execute("markers.add", &json!({"name": "x", "kind": bad})).unwrap_err();
            assert!(err.to_string().contains("kind"), "{bad}: unexpected error: {err}");
            assert!(e.session().markers.is_empty(), "{bad}: a marker was added");
        }
        let plain = e.execute("markers.add", &json!({"name": "Plain", "kind": null, "at": 500})).unwrap();
        assert_eq!(e.session().markers.len(), 1, "null is still an omitted kind");
        let verse = e.execute("markers.add", &json!({"name": "Verse", "kind": "marker", "at": 1000})).unwrap();
        let pre = e.execute("markers.add", &json!({"name": "Pre", "kind": "none", "at": 2000})).unwrap();
        let kind_of =
            |e: &crate::Engine, r: &serde_json::Value| e.session().markers.iter().find(|m| Some(m.id.0) == r["id"].as_u64()).map(|m| m.kind);
        assert_eq!(kind_of(&e, &plain), Some(soundcraft_model::MarkerKind::Marker));
        assert_eq!(kind_of(&e, &verse), Some(soundcraft_model::MarkerKind::Marker));
        assert_eq!(kind_of(&e, &pre), Some(soundcraft_model::MarkerKind::None));
    }

    /// Constant replaces the tempo over [start, end) only; the tempo at the old end tick carries on after it.
    #[test]
    fn tempo_constant_is_bounded_by_its_range() {
        let mut e = crate::Engine::default();
        e.execute("event.tempo", &json!({"bpm": 100.0, "at": 0})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 140.0, "at": 48_000})).unwrap();
        let s = e.session();
        let (t0, t1) = (s.tempo.samples_to_ticks(24_000, s.sample_rate), s.tempo.samples_to_ticks(96_000, s.sample_rate));
        let mid = s.tempo.samples_to_ticks(72_000, s.sample_rate);
        let after = s.tempo.tempo_at_tick(t1);
        e.execute("event.tempo_constant", &json!({"bpm": 90.0, "start": 24_000, "end": 96_000})).unwrap();
        let tempo = &e.session().tempo;
        assert_eq!(tempo.tempo_at_tick(t0 - 1), 100.0, "before the range");
        assert_eq!(tempo.tempo_at_tick(t0), 90.0);
        assert_eq!(tempo.tempo_at_tick(mid), 90.0, "the interior change is replaced");
        assert_eq!(tempo.tempo_at_tick(t1), after, "the old tempo resumes at the end");
        assert_eq!(after, 140.0);
    }

    #[test]
    fn reverse_with_indices_moves_only_those_notes_and_reports_where_they_went() {
        let mut e = crate::Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let track = e.session().tracks[0].id;
        let clip = e.execute("midi.new_clip", &json!({"track": track.0})).unwrap()["clip"].clone();
        for (pitch, start) in [(60, 0), (62, 480), (64, 960), (65, 1440)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 240})).unwrap();
        }
        let notes = |e: &mut crate::Engine| e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone();
        let before = notes(&mut e);
        let r = e.execute("event.reverse_notes", &json!({"clip": clip, "indices": [1, 3]})).unwrap();
        let after = notes(&mut e);
        for unselected in [&before[0], &before[2]] {
            assert!(after.contains(unselected), "{unselected} moved");
        }
        let reported: Vec<&serde_json::Value> = r["indices"].as_array().unwrap().iter().map(|i| &after[i.as_u64().unwrap() as usize]).collect();
        let pitches: Vec<_> = reported.iter().map(|n| n["pitch"].as_u64().unwrap()).collect();
        assert_eq!(pitches, [65, 62], "the indices point at the two notes, now in reverse order: {after:?}");
    }

    #[test]
    fn reverse_or_invert_that_changes_nothing_leaves_no_undo_step_and_keeps_redo() {
        let mut e = crate::Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let track = e.session().tracks[0].id;
        let clip = e.execute("midi.new_clip", &json!({"track": track.0})).unwrap()["clip"].clone();
        for (pitch, start) in [(60, 0), (64, 480)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": 240})).unwrap();
        }
        assert!(e.undo(), "Redo now holds the second note");
        let history = e.undo_history();
        // With one note, the note alone, the whole clip or no notes at all stay as they are.
        for (cmd, p) in [
            ("event.invert_pitches", json!({"clip": clip, "indices": [0]})),
            ("event.reverse_notes", json!({"clip": clip, "indices": [0]})),
            ("event.reverse_notes", json!({"clip": clip, "indices": []})),
            ("event.invert_pitches", json!({"clips": [clip]})),
            ("event.reverse_notes", json!({"clips": [clip]})),
        ] {
            e.execute(cmd, &p).unwrap();
            assert_eq!(e.undo_history(), history, "{cmd} {p} added an undo step");
            assert!(e.can_redo(), "{cmd} {p} dropped Redo");
        }
    }

    /// A MIDI track with a one-bar clip holding `notes` as (pitch, start, length) ticks.
    fn one_bar_clip(notes: &[(u8, i64, i64)]) -> (crate::Engine, soundcraft_model::ClipId) {
        let mut e = crate::Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let track = e.session().tracks[0].id;
        let clip = e.execute("midi.new_clip", &json!({"track": track.0})).unwrap()["clip"].clone();
        for &(pitch, start, length) in notes {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
        }
        (e, soundcraft_model::ClipId(clip.as_u64().unwrap()))
    }

    fn clip(e: &crate::Engine, id: soundcraft_model::ClipId) -> soundcraft_model::Clip {
        e.session().find_clip(id).unwrap().1.clone()
    }

    fn sequence(c: &soundcraft_model::Clip) -> &soundcraft_midi::Sequence {
        match &c.content {
            soundcraft_model::ClipContent::Midi { sequence } => sequence,
            _ => panic!("not a MIDI clip"),
        }
    }

    #[test]
    fn double_length_on_a_clip_moves_controllers_with_the_notes_and_doubles_the_clip() {
        let (mut e, id) = one_bar_clip(&[(60, 0, 480), (62, 960, 480), (64, 2880, 960)]);
        if let Some(c) = e.session_mut().find_clip_mut(id)
            && let soundcraft_model::ClipContent::Midi { sequence } = &mut c.content
        {
            sequence.ctrls.push(soundcraft_midi::CtrlEvent { tick: 960, channel: 0, kind: soundcraft_midi::CtrlKind::Cc(64), value: 127 });
        }
        let before = clip(&e, id);
        let r = e.execute("event.double_length", &json!({"clips": [id.0]})).unwrap();
        let doubled = clip(&e, id);
        assert_eq!(super::tick_length(e.session(), &doubled), 2.0 * super::tick_length(e.session(), &before), "the clip takes twice as long");
        let pedal = sequence(&doubled).ctrls[0].tick;
        assert!(sequence(&doubled).notes.iter().any(|n| n.pitch == 62 && n.start == pedal), "the pedal still comes with its note: {doubled:?}");
        assert_eq!(r["past_end"], 0, "nothing was in the way");
        e.execute("event.halve_length", &json!({"clips": [id.0]})).unwrap();
        assert_eq!(clip(&e, id), before, "halving gives the clip back");
    }

    #[test]
    fn double_length_stops_at_the_next_clip_and_reports_the_notes_past_its_end() {
        let (mut e, id) = one_bar_clip(&[(60, 0, 480), (64, 2880, 480)]);
        let track = e.session().tracks[0].id;
        let first = clip(&e, id);
        let next = e.execute("midi.new_clip", &json!({"track": track.0, "start": first.end()})).unwrap()["clip"].as_u64().unwrap();
        let next = soundcraft_model::ClipId(next);
        let behind = clip(&e, next);
        let r = e.execute("event.double_length", &json!({"clips": [id.0]})).unwrap();
        assert_eq!(clip(&e, next), behind, "the next clip is left alone");
        assert!(clip(&e, id).end() <= behind.start, "the clip doesn't grow over the next one");
        assert!(r["past_end"].as_u64().unwrap() > 0, "the note pushed past the end is reported: {r}");
        assert_eq!(super::notes_past_end(e.session(), id) as u64, r["past_end"], "the clip still reports it afterwards");
    }

    #[test]
    fn double_length_with_indices_keeps_the_earliest_selected_note_in_place_and_grows_the_clip() {
        let (mut e, id) = one_bar_clip(&[(60, 0, 240), (62, 480, 240), (64, 960, 240), (65, 3360, 480)]);
        let before = sequence(&clip(&e, id)).notes.clone();
        let r = e.execute("event.double_length", &json!({"clip": id.0, "indices": [1, 3]})).unwrap();
        let after = clip(&e, id);
        let notes = &sequence(&after).notes;
        for unselected in [before[0], before[2]] {
            assert!(notes.contains(&unselected), "{unselected:?} moved");
        }
        let scaled: Vec<_> = r["indices"].as_array().unwrap().iter().map(|i| notes[i.as_u64().unwrap() as usize]).collect();
        assert_eq!(scaled.iter().map(|n| n.pitch).collect::<Vec<_>>(), [62, 65], "the indices point at the selected notes");
        assert_eq!(scaled[0].start, before[1].start, "the earliest selected note stays put");
        assert_eq!(scaled[1].start - scaled[0].start, 2 * (before[3].start - before[1].start), "the gap between them doubles");
        assert!(super::tick_length(e.session(), &after) >= scaled[1].end() as f64, "the clip grows to hold the last note");
        assert_eq!(r["past_end"], 0);
    }

    #[test]
    fn scaling_selected_notes_that_fit_leaves_a_clip_end_between_ticks_where_it_was() {
        for nudge in [-1, 1] {
            let (mut e, id) = one_bar_clip(&[(60, 0, 240), (62, 480, 240)]);
            let end = clip(&e, id).end() + nudge;
            e.session_mut().find_clip_mut(id).unwrap().trim_end_to(end);
            for cmd in ["event.halve_length", "event.double_length"] {
                e.execute(cmd, &json!({"clip": id.0, "indices": [0, 1]})).unwrap();
                assert_eq!(clip(&e, id).end(), end, "{cmd} moved the end of a clip {nudge} sample off the bar");
            }
        }
    }

    #[test]
    fn doubling_a_clip_that_ends_between_ticks_keeps_its_last_note_playing_and_halving_restores_it() {
        // The clip ends a sample after the bar line, so the note on the line plays.
        let (mut e, id) = one_bar_clip(&[(60, 3840, 120)]);
        let end = clip(&e, id).end() + 1;
        e.session_mut().find_clip_mut(id).unwrap().trim_end_to(end);
        let before = clip(&e, id);
        e.execute("event.double_length", &json!({"clips": [id.0]})).unwrap();
        let (s, c) = (e.session(), clip(&e, id));
        let on = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(c.start, s.sample_rate) + sequence(&c).notes[0].start, s.sample_rate);
        assert!(on < c.end(), "the note starts at sample {on}, where the doubled clip has ended at {}", c.end());
        e.execute("event.halve_length", &json!({"clips": [id.0]})).unwrap();
        assert_eq!(clip(&e, id), before, "halving gives back the clip that ends between ticks");
    }

    #[test]
    fn double_length_with_indices_reports_the_note_it_pushes_past_the_end_while_the_clip_grows_over_another() {
        // The last note was left past the bar's end; the next clip starts 400 ticks after it.
        let (mut e, id) = one_bar_clip(&[(60, 1920, 120), (62, 3600, 120), (64, 4000, 120)]);
        let (track, first) = (e.session().tracks[0].id, clip(&e, id));
        let s = e.session();
        let next = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(first.start, s.sample_rate) + 4240, s.sample_rate);
        e.execute("midi.new_clip", &json!({"track": track.0, "start": next, "end": next + first.length})).unwrap();
        let r = e.execute("event.double_length", &json!({"clip": id.0, "indices": [0, 1]})).unwrap();
        assert!(super::tick_length(e.session(), &clip(&e, id)) > 4000.0, "the clip grows over the note left past its end");
        assert_eq!(r["past_end"], 1, "the note pushed past the end is reported: {r}");
    }

    #[test]
    fn past_end_counts_notes_by_where_they_play_when_a_clip_end_falls_between_ticks() {
        // The clip ends a sample after the bar. Doubling from tick 1920 moves the last note to
        // 2 × last − 1920 and grows the clip up to the next one. The note on the bar line played,
        // and lands past the next clip's start: silenced. The note at 3600 lands on the tick the
        // clip now ends a sample after: it still plays.
        for (last, next_tick, nudge, silenced) in [(3840, 4240, 0, 1), (3600, 5280, 1, 0)] {
            let (mut e, id) = one_bar_clip(&[(60, 1920, 120), (62, last, 120)]);
            let first = clip(&e, id);
            e.session_mut().find_clip_mut(id).unwrap().trim_end_to(first.end() + 1);
            let (track, s) = (e.session().tracks[0].id, e.session());
            let next = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(first.start, s.sample_rate) + next_tick, s.sample_rate) + nudge;
            e.execute("midi.new_clip", &json!({"track": track.0, "start": next, "end": next + first.length})).unwrap();
            let r = e.execute("event.double_length", &json!({"clip": id.0, "indices": [0, 1]})).unwrap();
            assert_eq!(r["past_end"], silenced, "note at {last}, next clip at tick {next_tick} + {nudge} samples: {r}");
        }
    }

    #[test]
    fn double_length_with_indices_grows_a_clip_that_ends_a_sample_before_the_new_note_off() {
        // Doubled from tick 0, the note ends on the bar line, a sample after the clip.
        let (mut e, id) = one_bar_clip(&[(60, 0, 1920)]);
        let bar = clip(&e, id).end();
        e.session_mut().find_clip_mut(id).unwrap().trim_end_to(bar - 1);
        e.execute("event.double_length", &json!({"clip": id.0, "indices": [0]})).unwrap();
        let (s, c) = (e.session(), clip(&e, id));
        let off = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(c.start, s.sample_rate) + sequence(&c).notes[0].end(), s.sample_rate);
        assert!(c.end() >= off, "the clip ends at sample {}, before the note-off at {off}", c.end());
    }

    #[test]
    fn past_end_counts_notes_where_the_track_delay_plays_them() {
        let delayed = |notes: &[(u8, i64, i64)], delay: i64| {
            let (mut e, id) = one_bar_clip(notes);
            let track = e.session().tracks[0].id;
            e.execute("event.midi_rtp", &json!({"track": track.0, "delay": delay})).unwrap();
            (e, id)
        };
        // Doubled from 1920, the note at 3360 moves to 4800, past the next clip at 4240, but a
        // delay of -960 plays it at 3840, inside the clip.
        let (mut e, id) = delayed(&[(60, 1920, 120), (62, 3360, 120)], -960);
        let (track, first, s) = (e.session().tracks[0].id, clip(&e, id), e.session());
        let next = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(first.start, s.sample_rate) + 4240, s.sample_rate);
        e.execute("midi.new_clip", &json!({"track": track.0, "start": next, "end": next + first.length})).unwrap();
        let r = e.execute("event.double_length", &json!({"clip": id.0, "indices": [0, 1]})).unwrap();
        assert_eq!(r["past_end"], 0, "the delay still plays the note inside the clip: {r}");
        // Halved, the clip ends at 1920 and the note at 3000 moves to 1500, but a delay of 480
        // plays it at 1980, past the end.
        let (mut e, id) = delayed(&[(60, 3000, 120)], 480);
        let r = e.execute("event.halve_length", &json!({"clips": [id.0]})).unwrap();
        assert_eq!(r["past_end"], 1, "the delay plays the note past the halved clip's end: {r}");
    }

    #[test]
    fn double_or_halve_length_that_changes_nothing_leaves_no_undo_step_and_keeps_redo() {
        // A one-tick note on the clip's start, then an empty clip with another right after it, and
        // a clip one sample long a few samples after that.
        let (mut e, id) = one_bar_clip(&[(60, 0, 1)]);
        let track = e.session().tracks[0].id;
        let end = clip(&e, id).end();
        let empty = e.execute("midi.new_clip", &json!({"track": track.0, "start": end})).unwrap();
        let last = e.execute("midi.new_clip", &json!({"track": track.0, "start": empty["end"]})).unwrap();
        let at = last["end"].as_i64().unwrap() + 5;
        let tiny = e.execute("midi.new_clip", &json!({"track": track.0, "start": at, "end": at + 1})).unwrap();
        e.execute("midi.note_add", &json!({"clip": id.0, "pitch": 64, "start_ticks": 480})).unwrap();
        assert!(e.undo(), "Redo now holds the second note");
        let history = e.undo_history();
        // Halving the one-tick note from its own start, scaling no notes, doubling the empty clip
        // that has no room to grow, and halving the clip that can't get shorter change nothing.
        for (cmd, p) in [
            ("event.halve_length", json!({"clip": id.0, "indices": [0]})),
            ("event.double_length", json!({"clip": id.0, "indices": []})),
            ("event.halve_length", json!({"clip": id.0, "indices": []})),
            ("event.double_length", json!({"clips": [empty["clip"]]})),
            ("event.halve_length", json!({"clips": [tiny["clip"]]})),
        ] {
            e.execute(cmd, &p).unwrap();
            assert_eq!(e.undo_history(), history, "{cmd} {p} added an undo step");
            assert!(e.can_redo(), "{cmd} {p} dropped Redo");
        }
    }
}
