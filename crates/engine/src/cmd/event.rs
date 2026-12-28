//! Event menu: time/tempo operations, MIDI operations, markers.
use super::{CommandSpec, always, bad, clip_ids_param, f32_or, f64_or, has_selection, has_tracks, i64_or, position_param, range_param, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::ops::{ClipEnd, DurationOp, HumanizeOptions, QuantizeOptions, VelocityOp};
use soundcraft_model::{ClipContent, ClipId, MarkerKind};
use soundcraft_time::TICKS_PER_QUARTER;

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
        cmd!(
            "event.humanize",
            "Humanize",
            [],
            None,
            "{velocity?: ±steps, timing?: ±ticks, duration?: ±% of each note's length, seed?: 0, clip?, indices?: [n], clips?} (no amount given: ±10 each; one given: those left out stay off)",
            has_selection,
            humanize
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

fn midi_op(e: &mut Engine, p: &Value, f: impl Fn(&mut [soundcraft_midi::Note])) -> Result<Value> {
    let ids = clip_ids_param(e, p);
    let s = e.session_mut();
    let mut n = 0;
    for id in ids {
        if let Some(c) = s.find_clip_mut(id)
            && let ClipContent::Midi { sequence } = &mut c.content
        {
            f(&mut sequence.notes);
            sequence.sort();
            n += sequence.notes.len();
        }
    }
    Ok(json!({"notes": n}))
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

/// `event.humanize`'s amounts, seed and note indices, read from its parameters.
struct HumanizeParams {
    opts: HumanizeOptions,
    seed: u64,
    indices: Option<Vec<usize>>,
}

fn humanize_params(p: &Value) -> Result<HumanizeParams> {
    let given = ["velocity", "timing", "duration"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()));
    let amount = |key: &str| if given { f64_or(p, key, 0.0) } else { 10.0 };
    let opts = HumanizeOptions {
        velocity: amount("velocity").clamp(0.0, 127.0).round() as u8,
        timing: amount("timing").clamp(0.0, TICKS_PER_QUARTER as f64).round() as i64,
        duration: (amount("duration") / 100.0).clamp(0.0, 1.0) as f32,
        clip_end: None,
    };
    if opts.velocity == 0 && opts.timing == 0 && opts.duration <= 0.0 {
        return Err(bad(HUMANIZE, "nothing to change: give velocity, timing or duration above 0"));
    }
    let seed = p.get("seed").and_then(Value::as_u64).unwrap_or(0);
    Ok(HumanizeParams { opts, seed, indices: p.get("indices").filter(|v| !v.is_null()).map(|_| super::midi::indices(p)) })
}

const HUMANIZE: &str = "event.humanize";

/// Humanizes `clip`'s `notes` as `event.humanize` does (the `indices` notes, or all of them),
/// without re-sorting; returns the indices it was asked to change, ascending and each once. Notes
/// stay where the clip plays them (`clip_end`). The seed mixes the requested `seed`, the clip and
/// the notes, so the same state and parameters give the same result, applying again gives a new
/// one, and copies of a clip differ.
fn humanize_notes(notes: &mut [soundcraft_midi::Note], clip: ClipId, hp: &HumanizeParams, clip_end: Option<ClipEnd>) -> Vec<usize> {
    let targets: Vec<usize> = match &hp.indices {
        Some(idx) => {
            let mut t: Vec<usize> = idx.iter().copied().filter(|&i| i < notes.len()).collect();
            t.sort_unstable();
            t.dedup();
            t
        }
        None => (0..notes.len()).collect(),
    };
    if !targets.is_empty() {
        let key = humanize_seed(hp.seed, clip, targets.iter().filter_map(|&i| notes.get(i)));
        let opts = HumanizeOptions { clip_end, ..hp.opts };
        soundcraft_midi::ops::humanize(notes, Some(&targets), &opts, key);
    }
    targets
}

/// What `event.humanize` with `p` would make of `clip`'s notes, without changing anything: its
/// notes in their current order (not re-sorted, so indices still match), for a live preview. It
/// refuses what `event.humanize` refuses.
pub fn humanize_preview(s: &soundcraft_model::Session, clip: ClipId, p: &Value) -> Result<Vec<soundcraft_midi::Note>> {
    let hp = humanize_params(p)?;
    match s.find_clip(clip).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => {
            let mut notes = sequence.notes.clone();
            if humanize_notes(&mut notes, clip, &hp, playing_end(s, clip)).is_empty() {
                return Err(no_notes(&hp, true));
            }
            Ok(notes)
        }
        _ => Err(bad(HUMANIZE, "not a MIDI clip")),
    }
}

/// Randomises velocities, start times and lengths: of the `indices` notes of one `clip`, or of every
/// note in the target clips.
fn humanize(e: &mut Engine, p: &Value) -> Result<Value> {
    let hp = humanize_params(p)?;
    let ids = match (&hp.indices, p.get("clip").and_then(Value::as_u64)) {
        (Some(_), Some(clip)) if p.get("clips").is_none_or(Value::is_null) => vec![ClipId(clip)],
        (Some(_), _) => return Err(bad(HUMANIZE, "`indices` needs a single `clip`")),
        (None, _) => clip_ids_param(e, p),
    };
    // Humanize copies first: only clips whose notes change are written, so a pass that changes
    // nothing (amounts too small to move a note, say) leaves the undo history alone.
    let (mut picked, mut changed, mut edits) = (0, 0, Vec::new());
    for id in ids {
        let Some(ClipContent::Midi { sequence }) = e.session().find_clip(id).map(|(_, c)| &c.content) else { continue };
        let mut notes = sequence.notes.clone();
        let targets = humanize_notes(&mut notes, id, &hp, playing_end(e.session(), id));
        let moved = targets.iter().filter(|&&i| notes.get(i) != sequence.notes.get(i)).count();
        (picked, changed) = (picked + targets.len(), changed + moved);
        edits.push((id, notes, targets, moved > 0));
    }
    if picked == 0 {
        // Given no clips, it acts on the clips selected or under the edit selection (as
        // `clip_ids_param` picks them), so that, not a parameter, has no notes. Only `indices`
        // picks notes: notes selected in an editor are not part of the selection.
        let given = p.get("clips").and_then(Value::as_array).is_some() || p.get("clip").and_then(Value::as_u64).is_some();
        return Err(no_notes(&hp, given));
    }
    let mut indices = Vec::new();
    for (id, notes, targets, moved) in edits {
        if !moved {
            // Unchanged, the picked notes are still where they were.
            indices = targets;
            continue;
        }
        let Some(ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) else { continue };
        // Only `indices` gets told where its notes went, and finding them scans the clip per note.
        let edited = hp.indices.is_some().then(|| targets.iter().filter_map(|&i| notes.get(i).copied()).collect::<Vec<_>>());
        sequence.notes = notes;
        sequence.sort();
        if let Some(edited) = edited {
            indices = super::midi::positions_after_sort(sequence, &edited);
        }
    }
    Ok(if hp.indices.is_some() { json!({"notes": changed, "indices": indices}) } else { json!({"notes": changed}) })
}

/// Why `event.humanize` has no note to change: none at its `indices`, none in the clips it was
/// `given`, or, given none, none selected.
fn no_notes(hp: &HumanizeParams, given: bool) -> crate::EngineError {
    match (&hp.indices, given) {
        (Some(_), _) => bad(HUMANIZE, "no note at those `indices` of the clip"),
        (None, true) => bad(HUMANIZE, "no MIDI notes in the given clip or clips"),
        (None, false) => crate::EngineError::Disabled(HUMANIZE.into(), "no MIDI notes in the selected clips or under the edit selection".into()),
    }
}

/// Where the clip `clip` stops playing its notes, in ticks into the clip. Playback moves each note
/// by its track's MIDI delay, but never before the clip's start; drops a note whose note-on then
/// falls at or after the clip's end; and cuts a note-off after the end to the end, once it has
/// scaled the length by the track's duration setting. Found in samples, since a clip can end
/// between ticks. `None` if the clip is gone, or if it plays a note at every start or at none.
fn playing_end(s: &soundcraft_model::Session, clip: ClipId) -> Option<ClipEnd> {
    let (t, c) = s.find_clip(clip)?;
    let (sr, end) = (s.sample_rate, c.end());
    let base = s.tempo.samples_to_ticks(c.start, sr);
    let rtp = super::track_more::rtp_of(s, t);
    let delay = rtp.delay_ticks;
    // Where playback puts a tick of the clip.
    let sample = |tick: i64| s.tempo.tick_to_samples(base.saturating_add(tick.saturating_add(delay).max(0)), sr);
    let guess = s.tempo.samples_to_ticks(end, sr).saturating_sub(base).saturating_sub(delay);
    Some(ClipEnd {
        at: first_not(guess, |tick| sample(tick) < end)?,
        // Playback moves a note-off only if it falls after the clip's end.
        last_off: first_not(guess, |tick| sample(tick) <= end)?.saturating_sub(1),
        first_on: delay.saturating_neg(),
        length_scale: rtp.duration_pct / 100.0,
    })
}

/// The first tick at which `holds` no longer does, given that it holds up to some tick and not
/// after: from `guess`, widen in doubling steps until it holds on one side and not on the other,
/// then halve the gap. `None` if it holds at every tick or at none.
fn first_not(guess: i64, holds: impl Fn(i64) -> bool) -> Option<i64> {
    let (mut lo, mut hi, mut step) = (guess, guess, 1i64);
    if holds(guess) {
        while holds(hi) {
            if hi == i64::MAX {
                return None;
            }
            lo = hi;
            hi = hi.saturating_add(step);
            step = step.saturating_mul(2);
        }
    } else {
        while !holds(lo) {
            if lo == i64::MIN {
                return None;
            }
            hi = lo;
            lo = lo.saturating_sub(step);
            step = step.saturating_mul(2);
        }
    }
    while i128::from(hi) - i128::from(lo) > 1 {
        // Between `lo` and `hi`, so it fits in an i64.
        let mid = ((i128::from(lo) + i128::from(hi)) / 2) as i64;
        if holds(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(hi)
}

/// The random seed for one clip's humanize: `seed`, the clip and its notes mixed together
/// (splitmix64, spelled out so it never changes with the toolchain).
fn humanize_seed<'a>(seed: u64, clip: ClipId, notes: impl Iterator<Item = &'a soundcraft_midi::Note>) -> u64 {
    fn mix(h: u64, x: u64) -> u64 {
        let mut z = (h ^ x).wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    notes.fold(mix(seed, clip.0), |h, n| {
        let packed = u64::from(n.pitch) | u64::from(n.velocity) << 8 | u64::from(n.channel) << 16;
        mix(mix(mix(h, n.start as u64), n.length as u64), packed)
    })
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

    /// An instrument track with one selected MIDI clip holding eight notes; returns the clip id.
    fn humanize_rig(e: &mut crate::Engine) -> u64 {
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "end": 192_000})).unwrap()["clip"].as_u64().unwrap();
        for i in 0..8 {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60 + i, "start_ticks": i * 480, "length_ticks": 240})).unwrap();
        }
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        clip
    }

    fn notes_of(e: &mut crate::Engine, clip: u64) -> Vec<serde_json::Value> {
        e.execute("midi.notes", &json!({"clip": clip})).unwrap()["notes"].as_array().unwrap().clone()
    }

    /// Humanize keeps a note where its clip plays it: whole, not cut short by the clip's end, with
    /// the note-on where the track's MIDI delay puts it (at the clip's start if the delay would put
    /// it before), at the length the track's duration setting plays it, and with a clip that ends
    /// between ticks.
    #[test]
    fn humanize_keeps_notes_where_their_clip_plays_them() {
        // One bar at 120 BPM, 25 samples a tick: at either end, tick 1920 is the last note-off the
        // clip plays where it falls. Each note plays until 20 ticks before it: moved in time, or,
        // held at the clip's start by a delay, lengthened and shortened, each pass from as written.
        for (end, delay, duration) in [(48_000, 0i64, 100i64), (48_000, 480, 100), (48_000, 0, 200), (48_010, 0, 100), (48_000, -2000, 100)] {
            let case = format!("clip end {end}, delay {delay}, duration {duration}%");
            let held = delay < 0;
            let mut e = crate::Engine::default();
            let track = e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].clone();
            let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "end": end})).unwrap()["clip"].as_u64().unwrap();
            let (start, length) = if held { (0, 1900) } else { (1900 - 40 * duration / 100 - delay, 40) };
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start, "length_ticks": length})).unwrap();
            e.execute("event.midi_rtp", &json!({"track": track, "delay": delay, "duration": duration})).unwrap();
            let mut changed = false;
            for seed in 0..40 {
                e.execute("midi.note_edit", &json!({"clip": clip, "index": 0, "start_ticks": start, "length_ticks": length})).unwrap();
                let mut p = json!({"clips": [clip], "seed": seed});
                p[if held { "duration" } else { "timing" }] = json!(if held { 50 } else { 120 });
                e.execute("event.humanize", &p).unwrap();
                let note = notes_of(&mut e, clip)[0].clone();
                let (now, len) = (note["start"].as_i64().unwrap(), note["length"].as_i64().unwrap());
                let off = (now + delay).max(0) + len * duration / 100;
                assert!(off <= 1920, "{case}: the clip's end cuts the note short: {note}");
                assert!(held || len == length, "{case}: moving the note changed its length: {note}");
                changed |= (now, len) != (start, length);
            }
            assert!(changed, "{case}: the note never changed");
        }
    }

    /// With `indices`, only those notes change, and the reply says where they are after the re-sort.
    #[test]
    fn humanize_changes_only_the_picked_notes() {
        let mut e = crate::Engine::default();
        let clip = humanize_rig(&mut e);
        let before = notes_of(&mut e, clip);
        let r = e.execute("event.humanize", &json!({"clip": clip, "indices": [2, 5], "velocity": 40, "timing": 200, "duration": 50})).unwrap();
        let after = notes_of(&mut e, clip);
        let picked: Vec<usize> = serde_json::from_value(r["indices"].clone()).unwrap();
        assert_eq!(picked.len(), 2, "{r}");
        let pitches = |v: &[serde_json::Value], at: &[usize]| at.iter().map(|&i| v[i]["pitch"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(pitches(&after, &picked), pitches(&before, &[2, 5]), "the reply points at the humanized notes");
        let untouched = |v: &[serde_json::Value]| v.iter().filter(|n| ![62, 65].contains(&n["pitch"].as_u64().unwrap())).cloned().collect::<Vec<_>>();
        assert_eq!(untouched(&after), untouched(&before));
        assert_ne!(after, before);
        // Each index counts once, in any order.
        assert!(e.undo());
        let again = e.execute("event.humanize", &json!({"clip": clip, "indices": [5, 2, 5], "velocity": 40, "timing": 200, "duration": 50})).unwrap();
        assert_eq!((notes_of(&mut e, clip), again), (after, r), "a repeated index changed the result");
    }

    /// The same state and seed give the same result; another seed or a second pass gives another.
    #[test]
    fn humanize_is_repeatable_but_varies_when_applied_again() {
        let mut e = crate::Engine::default();
        let clip = humanize_rig(&mut e);
        let params = json!({"velocity": 30, "duration": 40, "seed": 5});
        e.execute("event.humanize", &params).unwrap();
        let first = notes_of(&mut e, clip);
        e.execute("event.humanize", &params).unwrap();
        let again = notes_of(&mut e, clip);
        assert_ne!(again, first, "a second pass gives a new variation");
        assert!(e.undo());
        assert!(e.undo());
        e.execute("event.humanize", &params).unwrap();
        assert_eq!(notes_of(&mut e, clip), first, "same state, same seed");
        assert!(e.undo());
        e.execute("event.humanize", &json!({"velocity": 30, "duration": 40, "seed": 6})).unwrap();
        assert_ne!(notes_of(&mut e, clip), first, "another seed");
    }

    /// The preview is what Apply then does, and it changes nothing itself.
    #[test]
    fn humanize_preview_shows_what_apply_will_do() {
        let mut e = crate::Engine::default();
        let clip = humanize_rig(&mut e);
        let params = json!({"clip": clip, "indices": [1, 4, 6], "velocity": 25, "timing": 120, "duration": 40, "seed": 9});
        let before = e.session().clone();
        let mut preview = super::humanize_preview(e.session(), soundcraft_model::ClipId(clip), &params).unwrap();
        assert!(*e.session() == before, "the preview changed the session");
        e.execute("event.humanize", &params).unwrap();
        preview.sort_by_key(|n| (n.start, n.pitch, n.channel, n.length, n.velocity));
        let applied: Vec<soundcraft_midi::Note> = serde_json::from_value(json!(notes_of(&mut e, clip))).unwrap();
        assert_eq!(preview, applied);
    }

    /// Asking for no change is refused rather than reported as done.
    #[test]
    fn humanize_with_nothing_to_change_is_an_error() {
        let mut e = crate::Engine::default();
        let clip = humanize_rig(&mut e);
        let before = e.session().clone();
        assert!(e.execute("event.humanize", &json!({"velocity": 0, "timing": 0, "duration": 0})).is_err());
        let no_notes = json!({"clip": clip, "indices": [], "velocity": 10});
        assert!(e.execute("event.humanize", &no_notes).is_err());
        assert!(super::humanize_preview(e.session(), soundcraft_model::ClipId(clip), &no_notes).is_err(), "the preview showed what Apply refuses");
        assert!(*e.session() == before);
        // A selection after the clip: nothing in it to humanize, though no parameter is wrong.
        let track = e.session().tracks.first().map(|t| t.id.0).unwrap();
        e.execute("edit.select", &json!({"clips": [], "tracks": [track], "start": 200_000, "end": 300_000})).unwrap();
        let r = e.execute("event.humanize", &json!({"velocity": 10}));
        assert!(matches!(r, Err(crate::EngineError::Disabled(..))), "{r:?}");
    }

    /// A null `indices` or `clips` is a missing one: the whole clip is humanized.
    #[test]
    fn humanize_reads_null_indices_as_missing() {
        let mut e = crate::Engine::default();
        let clip = humanize_rig(&mut e);
        let r = e.execute("event.humanize", &json!({"clip": clip, "indices": null, "clips": null, "velocity": 10})).unwrap();
        assert!(r["notes"].as_u64().unwrap() > 0, "{r}");
        assert!(r.get("indices").is_none(), "{r}");
        let r = e.execute("event.humanize", &json!({"clips": [clip], "indices": null, "velocity": 10})).unwrap();
        assert!(r["notes"].as_u64().unwrap() > 0, "{r}");
    }

    /// A Humanize whose amounts change no note says so, and leaves the undo history alone.
    #[test]
    fn humanize_that_changes_no_note_adds_no_undo_step() {
        let mut e = crate::Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "end": 48_000})).unwrap()["clip"].as_u64().unwrap();
        // ±1% of one tick rounds back to one tick.
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "length_ticks": 1})).unwrap();
        let (before, step) = (e.session().clone(), e.undo_label().map(str::to_owned));
        let r = e.execute("event.humanize", &json!({"clips": [clip], "duration": 1})).unwrap();
        assert_eq!(r["notes"], 0, "{r}");
        let r = e.execute("event.humanize", &json!({"clip": clip, "indices": [0], "duration": 1})).unwrap();
        assert_eq!((&r["notes"], &r["indices"]), (&json!(0), &json!([0])), "{r}");
        assert!(*e.session() == before);
        assert_eq!(e.undo_label().map(str::to_owned), step, "a Humanize that changed nothing is on the undo history");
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
}
