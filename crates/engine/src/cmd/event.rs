//! Event menu: time/tempo operations, MIDI operations, markers.
use super::{
    CommandSpec, MAX_POSITION, always, bad, clip_id, clip_ids_param, comments_param, f32_or, f64_or, has_selection, has_tracks, i64_or,
    position_param, range_param, str_param, track_param,
};

use crate::keys::Key;
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::ops::{ClipEnd, DurationOp, HumanizeOptions, QuantizeOptions, VelocityOp};
use soundcraft_model::{Clip, ClipContent, ClipId, MarkerKind, Session, TrackId};
use soundcraft_time::{MeterEvent, Range, SampleRate, Samples, TICKS_PER_QUARTER, TempoMap, TimeError};
use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::Arc;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!("event.tempo", "Tempo Change", [], None, "{bpm, at?: position (default session start)}", always, tempo),
        cmd!("event.tempo_remove", "Remove Tempo Change", [], None, "{at}", always, |e, p| {
            let at = position_param(e, "event.tempo_remove", p, "at")?.unwrap_or(0);
            let s = e.session_mut();
            let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
            Ok(json!({"removed": s.tempo.remove_tempo(tick)}))
        }),
        cmd!(
            "event.tempo_move",
            "Move Tempo Change",
            [],
            None,
            "{from: position of a tempo change after the first, to: position on the current timeline; it lands on the bar and beat that are there now}",
            always,
            tempo_move
        ),
        cmd!(
            noundo "event.tap_tempo",
            "Tap Tempo",
            [],
            None,
            "{time_ms: tap time in ms on any steady clock, at?: position (default playhead)}",
            always,
            tap_tempo
        ),
        cmd!("event.meter", "Change Meter...", ["Event", "Time Operations"], None, "{numerator, denominator, at?: position}", always, meter),
        cmd!(
            "event.tempo_scale",
            "Scale...",
            ["Event", "Tempo Operations"],
            None,
            "{factor, start?, end?} — multiplies the tempos inside the selection by `factor`; all of the session's when nothing is selected",
            always,
            super::event_more::tempo_scale
        ),
        cmd!("event.tempo_constant", "Constant...", ["Event", "Tempo Operations"], None, "{bpm, start?, end?}", always, tempo_constant),
        cmd!("event.insert_time", "Insert Time...", ["Event", "Time Operations"], None, "{start?, length | end}", has_tracks, insert_time),
        cmd!("event.cut_time", "Cut Time...", ["Event", "Time Operations"], None, "{start?, end?}", has_tracks, cut_time),
        cmd!(
            "event.quantize",
            "Quantize...",
            ["Event", "MIDI Operations"],
            Some("Alt+0"),
            "{grid?: 1/16 | ticks, strength?: 100, swing?: 0, clips?} — 960 ticks per quarter note → {notes, note_map, left_in_place?}; left_in_place counts the notes kept where they were because their grid line is outside the clip, and is left out when it is 0",
            has_selection,
            quantize
        ),
        cmd!("event.transpose", "Transpose...", ["Event", "MIDI Operations"], Some("Alt+T"), "{semitones, clips?}", has_selection, transpose),
        cmd!(
            "event.reverse_notes",
            "Reverse Notes",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} → {notes, note_map, indices?} — the notes play backwards within their own span (first start to last end); with indices, only those notes of clip, and the result gives their new indices. Notes hidden past the clip's end stay as they are, and a note held over that end counts up to it and is cut there if it moves. Polyphonic aftertouch goes with its note. On whole clips the other controllers (pedal, mod wheel, pitch bend, channel aftertouch, program changes) are reversed over the same span, and get the value they had there back after it; with indices they stay put, as SysEx, data entry (CC 6, 38, 96-101) and channel mode messages (CC 120-127) always do.",
            has_selection,
            |e, p| note_op(e, p, "event.reverse_notes", reverse_up_to)
        ),
        cmd!(
            "event.invert_pitches",
            "Invert Pitches",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} → {notes, note_map, indices?} — the highest and lowest pitches swap and the rest mirror between them; with indices, only those notes of clip, and the result gives their new indices. Notes hidden past the clip's end stay as they are. Polyphonic aftertouch goes with its note.",
            has_selection,
            invert_pitches
        ),
        cmd!(
            "event.double_length",
            "Double Length",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} — the notes take twice as long: starts (from the clip start) and lengths double, controllers and SysEx move with them, and the clip doubles too, up to the next clip on its track. Whole-clip end rounding keeps the end past earlier ticks. With indices, only those notes of clip, from the earliest of them, and controllers and SysEx stay where they are; the clip grows to hold them and the result gives their new indices. past_end counts the notes this moves past the clip's end, where they don't play. When the notes are scaled into less room than they need at 1 tick each, a note of the same channel and pitch that would overlap the one before it moves later, and crowded counts those notes. Edit-locked clips are left as they are and skipped counts them; with indices an edit-locked clip is an error.",
            has_selection,
            |e, p| time_scale(e, p, "event.double_length", 2, 1)
        ),
        cmd!(
            "event.halve_length",
            "Halve Length",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} | {clip, indices: [n]} — the notes take half as long: starts (from the clip start) and lengths halve, controllers and SysEx move with them, and the clip halves too. Halving after an unconstrained double restores the original clip end, including between ticks. With indices, only those notes of clip, from the earliest of them, and controllers and SysEx stay where they are; the result gives their new indices. past_end counts the notes this moves past the clip's end, where they don't play. When the notes are scaled into less room than they need at 1 tick each, a note of the same channel and pitch that would overlap the one before it moves later, and crowded counts those notes. Edit-locked clips are left as they are and skipped counts them; with indices an edit-locked clip is an error.",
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
            "{set?: ticks|add?: ticks|scale?: factor|legato?: gap in ticks, clips?} — 960 ticks per quarter note",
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
            let ids = clip_ids_param(e, "event.remove_duplicate_notes", p)?;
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
        cmd!(
            "event.add_key_change",
            "Add Key Change...",
            ["Event"],
            None,
            "{key?: 'F# minor' (default C major), at?: position (default session start)} — replaces a key change already there",
            always,
            add_key_change
        ),
        cmd!(
            "event.key_change_edit",
            "Edit Key Change",
            [],
            None,
            "{at: the key change's position, key?: 'F# minor', to?: new position}",
            always,
            edit_key_change
        ),
        cmd!("event.key_change_remove", "Remove Key Change", [], None, "{at: the key change's position}", always, |e, p| {
            let i = key_change_at(e, "event.key_change_remove", p)?;
            let (_, key) = e.session_mut().key_signatures.remove(i);
            Ok(json!({"removed": key}))
        }),
        cmd!("event.renumber_bars", "Renumber Bars...", ["Event"], None, "{}", always, |_, _| Ok(json!({"note": "bars start at 1"}))),
        cmd!("event.all_notes_off", "All MIDI Notes Off", ["Event"], Some("Cmd+Shift+."), "{}", always, |e, _| {
            e.transport_requests.push(crate::TransportRequest::AllNotesOff);
            Ok(json!({}))
        }),
        cmd!(
            "event.midi_note",
            "Add MIDI Note",
            [],
            None,
            "{clip, pitch, start_ticks, length_ticks, velocity?: 100} — 960 ticks per quarter note",
            has_selection,
            add_note
        ),
        cmd!(
            "markers.add",
            "New Memory Location",
            [],
            Some("Enter"),
            "{name?, at?, start?, end?, kind?: marker|selection|none, ruler?: 1..5, number?: unused n >= 1, comments?: at most 4096 characters, color?: [r,g,b], track?: id | name — puts the marker in that track's marker lane instead of a ruler}",
            always,
            add_marker
        ),
        cmd!("markers.delete", "Delete Memory Location", [], None, "{number | id}", always, delete_marker),
        cmd!(
            "markers.edit",
            "Edit Memory Location",
            [],
            None,
            "{number | id, name?, renumber?: unused n >= 1, kind?: marker|selection|none, comments?: at most 4096 characters, at?, start?, end?, ruler?: 1..5, color?: [r,g,b] | null, track?: id | name | null — moves it to that track's marker lane, or back to its ruler with null}",
            always,
            edit_marker
        ),
        cmd!(noundo "markers.recall", "Recall Memory Location", [], Some("Period + n + Period"), "{number}", always, recall_marker),
        cmd!(noundo "markers.next", "Go to Next Marker", ["Event"], Some("Alt+."), "{}", not_recording, |e, _| step_marker(e, 1)),
        cmd!(noundo "markers.previous", "Go to Previous Marker", ["Event"], Some("Alt+,"), "{}", not_recording, |e, _| step_marker(e, -1)),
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

/// A tap this long after the previous one (or earlier than it) starts a new series.
pub const TAP_RESET_MS: f64 = 2_000.0;
/// Moves the tempo change at `from` to the bar and beat now at `to`, keeping its tempo. The first
/// one stays put, and one dropped on another is refused rather than replacing it.
fn tempo_move(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.tempo_move";
    let from = position_param(e, id, p, "from")?.ok_or_else(|| bad(id, "`from` is required"))?;
    let to = position_param(e, id, p, "to")?.ok_or_else(|| bad(id, "`to` is required"))?;
    let s = e.session();
    let sr = s.sample_rate;
    let events = s.tempo.tempos();
    let Some(event) = events.iter().find(|x| s.tempo.tick_to_samples(x.tick, sr) == from).copied() else {
        return Err(bad(id, "there is no tempo change at `from`"));
    };
    if event.tick == 0 {
        return Err(bad(id, "the first tempo stays at the start of the session"));
    }
    let tick = s.tempo.samples_to_ticks(to, sr).max(0);
    if tick == event.tick {
        return Ok(json!({"at": from, "bpm": event.bpm}));
    }
    if events.iter().any(|x| x.tick == tick) {
        return Err(bad(id, "another tempo change is already there"));
    }
    let tempo = &mut e.session_mut().tempo;
    tempo.remove_tempo(event.tick);
    tempo.set_tempo(tick, event.bpm).map_err(|err| bad(id, err.to_string()))?;
    Ok(json!({"at": tempo.tick_to_samples(tick, sr), "bpm": event.bpm}))
}

/// The tempo comes from the intervals between at most this many recent taps.
pub const TAP_WINDOW: usize = 8;

/// Records a tap; from the second tap of a series on, sets the tempo change in effect at `at`
/// (default the playhead) to the average of the recent intervals, clamped to the tempo range.
/// A series is one undo step; a tap that lands on another tempo change than the series has been setting starts a new series.
fn tap_tempo(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.tap_tempo";
    let now = f64_or(p, "time_ms", f64::NAN);
    if !now.is_finite() {
        return Err(bad(id, "time_ms (a finite number) is required"));
    }
    let at = position_param(e, id, p, "at")?.unwrap_or(e.transport.position);
    let s = e.session();
    let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
    let event = s.tempo.tempos().iter().rev().find(|x| x.tick <= tick).map_or(0, |x| x.tick);
    // A tap that lands on another tempo change than the series has been setting (playback crossed it) starts a
    // new series there: it changes that section only after a second tap inside it, in its own undo step.
    let fresh = e.tap_times.last().is_none_or(|&last| now <= last || now - last > TAP_RESET_MS) || e.tap_event.is_some_and(|prev| prev != event);
    if fresh {
        e.tap_times.clear();
        e.tap_step = None;
    }
    e.tap_event = Some(event);
    e.tap_times.push(now);
    if e.tap_times.len() > TAP_WINDOW {
        let excess = e.tap_times.len() - TAP_WINDOW;
        e.tap_times.drain(..excess);
    }
    let taps = e.tap_times.len();
    // One tap alone only starts the count.
    let [first, .., last] = e.tap_times[..] else {
        return Ok(json!({"taps": taps}));
    };
    let interval = (last - first) / (taps - 1) as f64;
    let bpm = (60_000.0 / interval).clamp(5.0, 1000.0);
    if e.session().tempo.tempo_at_tick(event) == bpm {
        return Ok(json!({"taps": taps, "tick": event, "bpm": bpm}));
    }
    let before = Arc::clone(&e.doc);
    e.session_mut().tempo.set_tempo(event, bpm).map_err(|err| bad(id, err.to_string()))?;
    // The first change of a series is an undo step; later taps join it while that step is still the
    // last one, no undone edit waits in redo and the document is as the last tap left it. Navigation in
    // between (follow-scroll during playback) doesn't split the series; any other change does.
    let joined = e.tap_step.take().filter(|(step, left)| {
        e.redo.is_empty() && e.undo.last().is_some_and(|last| Arc::ptr_eq(&last.doc, step)) && crate::same_document(left, &before)
    });
    let step = joined.map_or_else(
        || {
            e.push_undo("Tap Tempo", Arc::clone(&before));
            Arc::clone(&before)
        },
        |(step, _)| step,
    );
    e.tap_step = Some((step, Arc::clone(&e.doc)));
    Ok(json!({"taps": taps, "tick": event, "bpm": bpm}))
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

/// The key `p` names, `None` when it names none; an error when the text is not a key.
fn key_param(cmd: &str, p: &Value) -> Result<Option<Key>> {
    let Some(v) = p.get("key") else { return Ok(None) };
    let key = v.as_str().and_then(Key::parse);
    key.map(Some).ok_or_else(|| bad(cmd, format!("{v} is not a key: give a note and major or minor, like \"F# minor\"")))
}

/// The index of the key change `p` points at with `at`. A session file may hold several there: the last one is in force.
fn key_change_at(e: &Engine, cmd: &str, p: &Value) -> Result<usize> {
    let at = position_param(e, cmd, p, "at")?.ok_or_else(|| bad(cmd, "give `at`, the key change's position"))?;
    e.session().key_signatures.iter().rposition(|(t, _)| *t == at).ok_or_else(|| bad(cmd, "there is no key change at that position"))
}

fn add_key_change(e: &mut Engine, p: &Value) -> Result<Value> {
    let key = key_param("event.add_key_change", p)?.unwrap_or_default().to_string();
    let at = position_param(e, "event.add_key_change", p, "at")?.unwrap_or(0);
    if at < 0 {
        return Err(bad("event.add_key_change", "a key change can't be before the start of the session"));
    }
    // The same key at the same place changes nothing, so it leaves no undo step. A session file may hold several
    // there: then the new one replaces them all.
    let there: Vec<&String> = e.session().key_signatures.iter().filter(|(t, _)| *t == at).map(|(_, k)| k).collect();
    if there != [&key] {
        let keys = &mut e.session_mut().key_signatures;
        keys.retain(|(t, _)| *t != at);
        keys.push((at, key.clone()));
        keys.sort_by_key(|k| k.0);
    }
    Ok(json!({"key": key, "at": at}))
}

fn edit_key_change(e: &mut Engine, p: &Value) -> Result<Value> {
    let cmd = "event.key_change_edit";
    let i = key_change_at(e, cmd, p)?;
    let (from, was) = e.session().key_signatures[i].clone();
    let key = key_param(cmd, p)?.map_or_else(|| was.clone(), |k| k.to_string());
    let to = position_param(e, cmd, p, "to")?.unwrap_or(from);
    if to < 0 && to != from {
        return Err(bad(cmd, "a key change can't be before the start of the session"));
    }
    if to != from && e.session().key_signatures.iter().any(|(t, _)| *t == to) {
        return Err(bad(cmd, "another key change is already there"));
    }
    if (to, &key) != (from, &was) {
        let keys = &mut e.session_mut().key_signatures;
        keys[i] = (to, key.clone());
        keys.sort_by_key(|k| k.0);
    }
    Ok(json!({"key": key, "at": to}))
}

/// Runs `edit`, which changes the clips of the playlist `track` shows, on each of its playlists: the takes on the
/// others stay in time with the song.
fn on_every_playlist(s: &mut Session, track: TrackId, mut edit: impl FnMut(&mut Session)) {
    let Some((shown, n)) = s.track(track).map(|t| (t.active_playlist, t.playlists.len())) else { return };
    let show = |s: &mut Session, playlist| {
        if let Some(t) = s.track_mut(track) {
            t.active_playlist = playlist;
        }
    };
    for playlist in 0..n {
        show(s, playlist);
        edit(s);
    }
    show(s, shown);
}

fn insert_time(e: &mut Engine, p: &Value) -> Result<Value> {
    let r = range_param(e, "event.insert_time", p)?;
    if r.is_empty() {
        return Err(bad("event.insert_time", "give `start` and `length` or `end`"));
    }
    let s = e.session_mut();
    let ids: Vec<_> = s.tracks.iter().map(|t| t.id).collect();
    for t in ids {
        on_every_playlist(s, t, |s| {
            crate::edit::separate_all_at(s, t, r.start);
            crate::edit::insert_silence(s, t, r);
        });
        if let Some(tr) = s.track_mut(t) {
            for l in &mut tr.automation {
                crate::edit::insert_time_in_lane(l, r);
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
    move_song_start_with(s, r.start, r.start, r.len());
    move_tempo_and_meter(s, r.start, r.start, r.end).map_err(|err| bad("event.insert_time", err.to_string()))?;
    Ok(json!({"inserted": r.len()}))
}

/// Moves the tempo and meter changes with the clips when the time from `from` to `upto` goes and what comes after it
/// starts at `to`: the changes before `from` stay, and from `to` on the tempo and the meter are those from `upto` on.
///
/// The map keeps its changes on whole ticks, so `from`, `upto` and `to` are rounded to ticks and each change moves by
/// the whole number of ticks between `upto` and `to`. The clips move by the exact number of samples: when the edit is
/// not on a tick, a moved change can be up to about one tick (some 25 samples at 120 bpm and 48 kHz) off the music it
/// moves with.
pub(super) fn move_tempo_and_meter(s: &mut Session, from: Samples, upto: Samples, to: Samples) -> std::result::Result<(), TimeError> {
    let (map, sr) = (&mut s.tempo, s.sample_rate);
    let (from, upto) = (map.samples_to_ticks(from, sr), map.samples_to_ticks(upto, sr));
    let (bpm, meter) = (map.tempo_at_tick(upto), map.meter_at_tick(upto));
    // A map always keeps the tempo and the meter at its start.
    let tempos: Vec<_> = map.tempos().iter().filter(|t| t.tick >= from.max(1)).copied().collect();
    let meters: Vec<_> = map.meters().iter().filter(|m| m.tick >= from.max(1)).copied().collect();
    for t in &tempos {
        map.remove_tempo(t.tick);
    }
    // From the last one back, as removing a meter moves those after it.
    for m in meters.iter().rev() {
        map.remove_meter(m.tick);
    }
    // Only now: time that is put in has the tempo before it.
    let to = map.samples_to_ticks(to, sr);
    if map.tempo_at_tick(to) != bpm {
        map.set_tempo(to, bpm)?;
    }
    // Each change is moved on its own, so two could land on one bar line, and the later one would replace the
    // earlier: a section of a single bar would be lost. Each change keeps at least one bar after the one before it.
    let bar_after_last = |map: &TempoMap| map.meters().last().map_or(0, |m| m.tick.saturating_add(m.ticks_per_bar()));
    // The changes that stay come before `to`, so the meter restored at `to` keeps one bar after the last of them, or
    // it would replace it. The one at the start of the session is no exception, but a cut from the very start
    // replaces it on purpose: it is at `to` itself then.
    let kept = map.meters().last().filter(|m| m.tick < to).map_or(0, |m| m.tick.saturating_add(m.ticks_per_bar()));
    let before = map.meter_at_tick(to);
    let restored = (before.numerator, before.denominator) != (meter.numerator, meter.denominator);
    if restored {
        set_meter_near(map, to, kept, meter)?;
    }
    let last_tick = |map: &TempoMap| map.meters().last().map_or(0, |m| m.tick);
    let by = to.saturating_sub(upto);
    for t in tempos.iter().filter(|t| t.tick > upto) {
        map.set_tempo(t.tick.saturating_add(by), t.bpm)?;
    }
    // Only the first meter change that moves is rounded to a bar line. The sections between the changes are whole
    // bars, so a change that moves by as far as the one before it is on a bar line again, and every section keeps
    // its length. A section that starts right at `upto` has its meter at `to` as that first change.
    let mut meter_by = by;
    if meter.tick == upto && restored {
        meter_by = last_tick(map).saturating_sub(upto);
    }
    // A section that starts right at `upto`, or a meter restored at `to`, keeps at least one bar. Without one, the
    // section is the same one as before `to`, so the first change after it can go to the nearest bar line. It still
    // doesn't go before the changes that stay.
    let mut earliest = if meter.tick == upto || restored { bar_after_last(map) } else { kept };
    for m in meters.iter().filter(|m| m.tick > upto) {
        set_meter_near(map, m.tick.saturating_add(meter_by), earliest, *m)?;
        earliest = bar_after_last(map);
        meter_by = last_tick(map).saturating_sub(m.tick);
    }
    Ok(())
}

/// Sets `meter` at the bar line nearest to `tick`, but not before `earliest`. The bar is that of the meter in force
/// where the change goes, so it is the one whose bar lines are there.
fn set_meter_near(map: &mut TempoMap, tick: i64, earliest: i64, meter: MeterEvent) -> std::result::Result<(), TimeError> {
    let target = tick.max(earliest);
    let half_a_bar = map.meter_at_tick(target).ticks_per_bar() / 2;
    map.set_meter(target.saturating_add(half_a_bar), meter.numerator, meter.denominator)
}

/// Song Start marks where the song begins, so it goes along when time is put in or cut out before it: at `from` or
/// later it moves by `by`, and one inside the time that was cut out, `start` to `from`, goes to the cut. Otherwise the
/// next Move Song Start would count from a place the song isn't at.
fn move_song_start_with(s: &mut Session, start: Samples, from: Samples, by: Samples) {
    let at = s.edit.value("song.start", 0.0).max(0.0) as Samples;
    let to = if at >= from { at.saturating_add(by) } else { at.min(start) }.max(0);
    if to != at {
        s.edit.values.insert("song.start".into(), to as f64);
    }
}

fn cut_time(e: &mut Engine, p: &Value) -> Result<Value> {
    let r = range_param(e, "event.cut_time", p)?;
    if r.is_empty() {
        return Err(bad("event.cut_time", "selection is empty"));
    }
    let s = e.session_mut();
    let ids: Vec<_> = s.tracks.iter().map(|t| t.id).collect();
    for t in ids {
        on_every_playlist(s, t, |s| {
            crate::edit::end_held_notes(s, t, r.start, false);
            crate::edit::clear_all_range(s, t, r, false);
            crate::edit::shift_from(s, t, r.end, -r.len());
        });
        if let Some(tr) = s.track_mut(t) {
            for l in &mut tr.automation {
                crate::edit::cut_time_from_lane(l, r);
            }
        }
    }
    move_song_start_with(s, r.start, r.end, -r.len());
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
    // The music after the cut keeps its key: the last change taken out goes to the cut, unless the music before it is
    // in that key already or another change lands there.
    let key_at = |s: &Session, at: i64| s.key_signatures.iter().filter(|(from, _)| *from < at).max_by_key(|(from, _)| *from).cloned();
    let (before, last) = (key_at(s, r.start), key_at(s, r.end));
    s.key_signatures.retain(|(at, _)| !r.contains(*at));
    for (at, _) in &mut s.key_signatures {
        if *at >= r.end {
            *at -= r.len();
        }
    }
    if let Some((_, key)) = last
        && before.is_none_or(|(_, was)| was != key)
        && !s.key_signatures.iter().any(|(at, _)| *at == r.start)
    {
        s.key_signatures.push((r.start, key));
        s.key_signatures.sort_by_key(|(at, _)| *at);
    }
    move_tempo_and_meter(s, r.start, r.end, r.start).map_err(|err| bad("event.cut_time", err.to_string()))?;
    Ok(json!({"removed": r.len()}))
}

/// Runs `f` on the notes of each selected MIDI clip; other clips are skipped.
fn midi_op(e: &mut Engine, cmd: &str, p: &Value, f: impl Fn(&mut [soundcraft_midi::Note])) -> Result<Value> {
    midi_op_in_clip(e, cmd, p, false, |seq, _| f(&mut seq.notes))
}

/// Where a clip is on the timeline, and the real-time delay its track plays it with, in ticks.
#[derive(Clone, Copy)]
struct ClipPlace {
    range: Range,
    delay: i64,
}

impl ClipPlace {
    fn of(s: &Session, id: ClipId) -> Option<Self> {
        s.find_clip(id).map(|(track, clip)| Self { range: clip.range(), delay: soundcraft_mix::rtp_delay(s, track) })
    }

    /// Whether a note that starts at `tick` of the clip plays. Trimming a clip's end keeps the notes past it, silent.
    fn plays(&self, tick: i64, tempo: &TempoMap, sr: SampleRate) -> bool {
        let start = tempo.samples_to_ticks(self.range.start, sr);
        tempo.tick_to_samples(start.saturating_add(soundcraft_mix::delayed_tick(tick, self.delay)), sr) < self.range.end
    }

    /// The tick of the clip where its notes stop sounding.
    fn end_tick(&self, tempo: &TempoMap, sr: SampleRate) -> i64 {
        tempo.samples_to_ticks(self.range.end, sr).saturating_sub(tempo.samples_to_ticks(self.range.start, sr)).saturating_sub(self.delay)
    }
}

/// [`midi_op`] for an operation that also needs to know where the clip plays. With `louder_last` (Quantize), notes that
/// only come together through the operation go in the order of the velocity heard at their old places, the louder
/// last; without it every note keeps its place in the clip's list, as after any other edit. A run that changes nothing
/// adds no undo step and keeps Redo.
fn midi_op_in_clip(
    e: &mut Engine,
    cmd: &str,
    p: &Value,
    louder_last: bool,
    mut f: impl FnMut(&mut soundcraft_midi::Sequence, ClipPlace),
) -> Result<Value> {
    let mut ids = clip_ids_param(e, cmd, p)?;
    // Each clip once: a clip the selection names twice would otherwise get the operation twice.
    let mut seen = std::collections::HashSet::new();
    ids.retain(|id| seen.insert(*id));
    let mut n = 0;
    let mut maps = Vec::new();
    for id in ids {
        let Some(place) = ClipPlace::of(e.session(), id) else { continue };
        let edited = super::midi::edit_seq(e, id, |sequence| {
            let was: Vec<_> = sequence.notes.iter().map(|n| (n.start, n.pitch)).collect();
            let before = (sequence.notes.clone(), sequence.ctrls.clone());
            f(sequence, place);
            let edited = (sequence.notes.clone(), sequence.ctrls.clone());
            let new_of = if before == edited {
                // A no-op keeps the existing order, even in a clip saved in a different order.
                (0..sequence.notes.len()).collect()
            } else if louder_last {
                super::midi::sort_moved(sequence, &was)
            } else {
                super::midi::sort_tracked(sequence)
            };
            (super::midi::note_map(id, new_of.into_iter().map(Some)), sequence.notes.len(), before, edited)
        });
        if let Some((map, count, (notes, ctrls), edited)) = edited {
            maps.push(map);
            n += count;
            // The notes Step Swing moved are known by what they are now: the operation may change that too.
            if notes != edited.0 {
                crate::clip_effects::follow_swing(e.session_mut(), id, (&notes, &edited.0), (&ctrls, &edited.1));
            }
        }
    }
    Ok(json!({"notes": n, "note_map": maps}))
}

fn transpose(e: &mut Engine, p: &Value) -> Result<Value> {
    let st = i64_or(p, "semitones", 0).clamp(-127, 127);
    const CMD: &str = "event.transpose";
    let clips: std::collections::HashSet<_> = clip_ids_param(e, CMD, p)?.into_iter().collect();
    for clip in clips {
        // Only a clip that has such rows is touched: a transpose that changes nothing leaves the session as it is.
        if st != 0 && crate::clip_effects::has_step_rows(e.session(), clip) {
            crate::clip_effects::transpose_step_rows(e.session_mut(), clip, st);
        }
    }
    midi_op_in_clip(e, CMD, p, false, |seq, _| {
        let before = seq.notes.clone();
        soundcraft_midi::ops::transpose(&mut seq.notes, st as i32);
        // Polyphonic aftertouch goes with the key it belongs to.
        super::midi::pressure_transposes(&mut seq.ctrls, &before, &seq.notes, st);
    })
}

/// Double Length and Halve Length: scales MIDI timing by `num / den`.
/// - Whole clips: the notes, controllers and SysEx scale from the clip start, and so does the
///   clip's own length. A fractional end is scaled in ticks before rounding to a sample. The
///   unrounded position survives an unconstrained resize so its inverse can recover the sample.
/// - With `indices`: only those notes of `clip`, from the earliest of them; the clip only grows,
///   to hold them. Controllers and SysEx stay where they are: the notes left unselected, which
///   don't move, play with them too.
///
/// `crowded` counts the notes moved later than their scaled start so as not to overlap the one
/// before it on the same channel and pitch ([`soundcraft_midi::ops::scale_time`]).
///
/// A clip never grows over the next clip on its track. `past_end` counts the notes this moves from
/// before the clip's end to at or after it, where they don't play. Clips that don't change are left
/// alone, so a run that changes nothing leaves no undo step.
///
/// An edit-locked clip is never changed: of whole clips it is left out and counted in `skipped`,
/// and with `indices` the command is refused.
fn time_scale(e: &mut Engine, p: &Value, cmd: &str, num: i64, den: i64) -> Result<Value> {
    if p.get("indices").is_some() {
        let id = clip_id(p, cmd)?;
        if e.session().find_clip(id).is_some_and(|(_, c)| c.edit_locked) {
            return Err(bad(cmd, "the clip is locked"));
        }
        let ended = clip_end(e.session(), id);
        let (starts, crowded) = (RefCell::new(Vec::new()), RefCell::new(0));
        let mut r = note_op(e, p, cmd, |notes, _, _| {
            let anchor = notes.iter().map(|n| n.start).min().unwrap_or(0);
            let (moved, pushed) = scale_notes(notes, anchor, num, den);
            starts.replace(moved);
            crowded.replace(pushed);
        })?;
        let s = e.session();
        let latest = s.find_clip(id).and_then(|(_, c)| {
            let ClipContent::Midi { sequence } = &c.content else { return None };
            let at = r["indices"].as_array().into_iter().flatten().filter_map(Value::as_u64);
            let tick = at.filter_map(|i| sequence.notes.get(i as usize)).map(soundcraft_midi::Note::end).max()?;
            let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
            Some(s.tempo.tick_to_samples(base.saturating_add(tick), s.sample_rate))
        });
        // The end moves only for a note-off past it, compared in samples.
        if let Some(end) = latest {
            fit_clip(e, id, end, true);
        }
        r["past_end"] = json!(silenced(e.session(), id, ended, &starts.into_inner()));
        r["crowded"] = json!(crowded.into_inner());
        return Ok(r);
    }
    // A set: a clip the selection names twice is skipped once.
    let mut locked = std::collections::HashSet::new();
    let mut ids = clip_ids_param(e, cmd, p)?;
    ids.retain(|&id| match e.session().find_clip(id) {
        Some((_, c)) if matches!(c.content, ClipContent::Midi { .. }) => {
            if c.edit_locked {
                locked.insert(id);
            }
            !c.edit_locked
        }
        _ => false,
    });
    let skipped = locked.len();
    if ids.is_empty() {
        return Ok(json!({"notes": 0, "past_end": 0, "crowded": 0, "skipped": skipped}));
    }
    let (mut notes, mut past, mut crowded, mut maps) = (0, 0, 0, Vec::new());
    for id in ids {
        let ended = clip_end(e.session(), id);
        let edited = super::midi::edit_seq_sorted(e, id, |sequence| {
            let tick = |t: i64| soundcraft_midi::ops::scale_tick(t, 0, num, den).clamp(-MAX_POSITION, MAX_POSITION);
            let (starts, pushed) = scale_notes(&mut sequence.notes, 0, num, den);
            sequence.ctrls.iter_mut().for_each(|c| c.tick = tick(c.tick));
            sequence.sysex.iter_mut().for_each(|x| x.tick = tick(x.tick));
            (starts, pushed, sequence.notes.len())
        });
        let starts = edited.map_or_else(Vec::new, |((starts, pushed, len), new_of)| {
            notes += len;
            crowded += pushed;
            maps.push(super::midi::note_map(id, new_of.into_iter().map(Some)));
            starts
        });
        scale_clip_end(e, id, num, den);
        past += silenced(e.session(), id, ended, &starts);
    }
    Ok(json!({"notes": notes, "past_end": past, "crowded": crowded, "skipped": skipped, "note_map": maps}))
}

/// [`soundcraft_midi::ops::scale_time`], keeping positions within ±[`MAX_POSITION`] as other
/// commands do. Returns each note's start before and after, and how many notes were moved later
/// than their scaled start so as not to overlap the one before it.
fn scale_notes(notes: &mut [soundcraft_midi::Note], anchor: i64, num: i64, den: i64) -> (Vec<(i64, i64)>, usize) {
    let before: Vec<i64> = notes.iter().map(|n| n.start).collect();
    let crowded = soundcraft_midi::ops::scale_time(notes, anchor, num, den);
    for n in notes.iter_mut() {
        n.start = n.start.clamp(-MAX_POSITION, MAX_POSITION);
        n.length = n.length.clamp(1, MAX_POSITION);
    }
    (before.into_iter().zip(notes.iter().map(|n| n.start)).collect(), crowded)
}

/// The clip's length in ticks, from its start's tick, which its notes count from, to its end, which
/// can fall between ticks.
#[cfg(test)]
fn tick_length(s: &Session, c: &Clip) -> f64 {
    s.tempo.samples_to_ticks_f(c.end(), s.sample_rate) - s.tempo.samples_to_ticks(c.start, s.sample_rate) as f64
}

/// App-specific edit state keyed by clip and sample range. It follows the clip through save and
/// Undo/Redo, and an older session without an entry starts from the clip's sample end.
const SCALE_SPAN: &str = "midi_scale_span.";

fn scale_span_key(id: ClipId, range: Range) -> String {
    format!("{SCALE_SPAN}{}.{}.{}", id.0, range.start, range.end)
}

/// Precision belonging to a deleted, moved or trimmed clip, or to the previous tempo map or
/// rate. Inspect all playlists so switching playlists keeps a clip's position.
pub(super) fn stale_scale_spans(s: &Session, before: Option<&Session>) -> Vec<String> {
    let mut stale: HashSet<&String> =
        s.edit.values.range(SCALE_SPAN.to_string()..).take_while(|(key, _)| key.starts_with(SCALE_SPAN)).map(|(key, _)| key).collect();
    if !stale.is_empty() && before.is_none_or(|before| s.sample_rate == before.sample_rate && s.tempo.tempos() == before.tempo.tempos()) {
        for c in s.all_clips().filter(|c| matches!(c.content, ClipContent::Midi { .. })) {
            stale.remove(&scale_span_key(c.id, c.range()));
        }
    }
    stale.into_iter().cloned().collect()
}

/// Removes stale precision from the current document so a later trim cannot revive it.
pub(crate) fn forget_stale_scale_spans(before: &Session, s: &mut Arc<Session>) {
    let stale = stale_scale_spans(s, Some(before));
    if !stale.is_empty() {
        let values = &mut Arc::make_mut(s).edit.values;
        for key in stale {
            values.remove(&key);
        }
    }
}

/// The sample end in ticks relative to `base`, interpolated between rounded tick lines. At
/// low sample rates several ticks can share a sample. Use the first tick on the end sample so
/// a tick that played before the end stays strictly before this fractional position.
fn ticks_at(s: &Session, base: i64, end: Samples) -> f64 {
    let sample = |tick| s.tempo.tick_to_samples(tick, s.sample_rate);
    let mut next = s.tempo.samples_to_ticks_f(end, s.sample_rate).ceil() as i64;
    while sample(next) < end {
        next += 1;
    }
    while sample(next - 1) >= end {
        next -= 1;
    }
    let from = sample(next - 1);
    (next - 1 - base) as f64 + (end - from) as f64 / (sample(next) - from) as f64
}

/// Round to a sample while keeping the end beyond every tick strictly before it. In particular,
/// a fraction of a short tick can round down to the same sample as a note's start.
fn sample_at(s: &Session, base: i64, ticks: f64) -> Samples {
    let sample = |tick| s.tempo.tick_to_samples(tick, s.sample_rate);
    let whole = ticks.floor();
    let at = base + whole as i64;
    let from = sample(at);
    let part = ((ticks - whole) * (sample(at + 1) - from) as f64).round() as Samples;
    let last_inside = base + ticks.ceil() as i64 - 1;
    (from + part).max(sample(last_inside) + 1)
}

fn scale_clip_end(e: &mut Engine, id: ClipId, num: i64, den: i64) {
    let s = e.session();
    let Some((_, c)) = s.find_clip(id) else { return };
    if !s.sample_rate.is_supported() {
        return;
    }
    let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
    let visible = ticks_at(s, base, c.end());
    let ticks = s
        .edit
        .values
        .get(&scale_span_key(id, c.range()))
        .copied()
        // Rounding can move the end up to a sample, which is at most two ticks at a supported rate.
        .filter(|&ticks| (ticks - visible).abs() <= 2.0 && sample_at(s, base, ticks) == c.end())
        .unwrap_or(visible);
    let scaled = ticks * num as f64 / den as f64;
    let end = sample_at(s, base, scaled);
    if let Some(range) = fit_clip(e, id, end, num > den)
        && ticks_at(e.session(), base, end) != scaled
    {
        e.session_mut().edit.values.insert(scale_span_key(id, range), scaled);
    }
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
    let Some((t, c)) = s.find_clip(id) else { return 0 };
    let (on, end) = note_ons(s, t, c);
    starts.iter().filter(|&&(before, after)| on(before) < ended && on(after) >= end).count()
}

/// How many notes of the MIDI clip `id` start at or after its end, where playback puts their
/// note-on, so they don't play; 0 for any other clip. The MIDI Editor shows the clip only up to
/// its end, so it reports these.
pub fn notes_past_end(s: &Session, id: ClipId) -> usize {
    s.find_clip(id).map_or(0, |(t, c)| notes_past_end_in(s, t, c))
}

/// [`notes_past_end`] for the clip `c`, which is on track `t`, when the caller already has them:
/// no search of the session's playlists.
pub fn notes_past_end_in(s: &Session, t: TrackId, c: &Clip) -> usize {
    let ClipContent::Midi { sequence } = &c.content else { return 0 };
    let (on, end) = note_ons(s, t, c);
    sequence.notes.iter().filter(|n| on(n.start) >= end).count()
}

/// Where playback puts the note-on of a note `tick` ticks into the clip `c` of track `t`: in
/// samples, and moved by its track's MIDI delay. With the clip's end, after which a note doesn't
/// play.
fn note_ons<'a>(s: &'a Session, t: TrackId, c: &Clip) -> (impl Fn(i64) -> Samples + use<'a>, Samples) {
    let (base, delay) = (s.tempo.samples_to_ticks(c.start, s.sample_rate), super::track_more::rtp_of(s, t).delay_ticks);
    let on = move |tick: i64| s.tempo.tick_to_samples(base.saturating_add(tick.saturating_add(delay).max(0)), s.sample_rate);
    (on, c.end())
}

/// Moves the clip's end to `wanted`. If `grow`, the end only moves later, up to the next clip on
/// its track. A clip that already reaches past that keeps its end. Otherwise it only moves earlier.
/// Returns the new range if the end moved to the requested sample without hitting a limit.
fn fit_clip(e: &mut Engine, id: ClipId, wanted: Samples, grow: bool) -> Option<Range> {
    let s = e.session();
    let (t, c) = s.find_clip(id)?;
    let (start, old_end) = (c.start, c.end());
    let end = if grow {
        let next = s.track(t).and_then(|tr| tr.clips().iter().filter(|o| o.start > start && o.id != id).map(|o| o.start).min());
        wanted.min(next.unwrap_or(Samples::MAX)).max(old_end)
    } else {
        wanted.min(old_end)
    };
    if end == old_end {
        return None;
    }
    // A clip keeps at least a sample: trim a copy first, in case that puts the end back.
    let mut trimmed = c.clone();
    trimmed.trim_end_to(end);
    if trimmed.end() == old_end {
        return None;
    }
    let range = trimmed.range();
    *e.session_mut().find_clip_mut(id)? = trimmed;
    (range.end == wanted).then_some(range)
}

/// Runs `f` on the notes of the clips that play, or with `indices` on those of `clip` that are named and play; `f` also
/// gets the tick where the clip ends. The notes a trim hid past that end stay as they are. Polyphonic aftertouch goes
/// with its note; `f` gets the controllers too when it works on a whole clip, with the first tick the clip no longer
/// plays. The result gives a `note_map` for each MIDI clip and, with `indices`, the new index of every note named, as
/// `midi.notes_move` does; an index past the last note is ignored, as there.
fn note_op(
    e: &mut Engine,
    p: &Value,
    cmd: &str,
    f: impl Fn(&mut [soundcraft_midi::Note], Option<(&mut Vec<soundcraft_midi::CtrlEvent>, i64)>, i64),
) -> Result<Value> {
    let named = p.get("indices").map(|_| super::midi::note_set(p, cmd)).transpose()?;
    let clips = if named.is_some() { vec![clip_id(p, cmd)?] } else { clip_ids_param(e, cmd, p)? };
    if named.is_some() {
        clips.iter().try_for_each(|id| super::midi::seq_ref(e, *id, cmd).map(|_| ()))?;
    }
    let clips = json!({"clips": clips.iter().map(|id| id.0).collect::<Vec<_>>()});
    let (tempo, sr) = (e.session().tempo.clone(), e.session().sample_rate);
    let mut done = 0;
    let mut reply = midi_op_in_clip(e, cmd, &clips, false, |seq, clip| {
        let before = seq.notes.clone();
        let takes = |i: usize, n: &soundcraft_midi::Note| named.as_ref().is_none_or(|named| named.contains(&i)) && clip.plays(n.start, &tempo, sr);
        let (at, mut picked): (Vec<usize>, Vec<_>) = before.iter().copied().enumerate().filter(|(i, n)| takes(*i, n)).unzip();
        let end = clip.end_tick(&tempo, sr);
        // A clip that ends inside a tick plays what is on that tick.
        let silent = end.saturating_add(i64::from(clip.plays(end, &tempo, sr)));
        f(&mut picked, named.is_none().then_some((&mut seq.ctrls, silent)), end);
        done += picked.len();
        for (i, n) in at.into_iter().zip(picked) {
            if let Some(slot) = seq.notes.get_mut(i) {
                *slot = n;
            }
        }
        super::midi::pressure_follows(&mut seq.ctrls, &before, &seq.notes, false);
    })?;
    reply["notes"] = json!(done);
    if let Some(named) = named {
        let mut indices: Vec<u64> = named.iter().filter_map(|&i| reply["note_map"][0]["new_of"][i].as_u64()).collect();
        indices.sort_unstable();
        reply["indices"] = json!(indices);
    }
    Ok(reply)
}

/// Inverts the pitches; the Step Sequencer's rows go with the notes of a whole clip, as in a transpose.
fn invert_pitches(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "event.invert_pitches";
    let mut rows = Vec::new();
    if p.get("indices").is_none() {
        let (tempo, sr) = (e.session().tempo.clone(), e.session().sample_rate);
        let clips: std::collections::BTreeSet<_> = clip_ids_param(e, CMD, p)?.into_iter().collect();
        for id in clips {
            if !crate::clip_effects::has_step_rows(e.session(), id) {
                continue;
            }
            let (Some(place), Ok(seq)) = (ClipPlace::of(e.session(), id), super::midi::seq_ref(e, id, CMD)) else { continue };
            let pitches = || seq.notes.iter().filter(|n| place.plays(n.start, &tempo, sr)).map(|n| i64::from(n.pitch));
            if let (Some(low), Some(high)) = (pitches().min(), pitches().max())
                && low < high
            {
                let hidden: std::collections::BTreeSet<_> =
                    seq.notes.iter().filter(|n| !place.plays(n.start, &tempo, sr)).map(|n| i64::from(n.pitch)).collect();
                rows.push((id, low + high, hidden));
            }
        }
    }
    let reply = note_op(e, p, CMD, |notes, _, _| soundcraft_midi::ops::invert(notes))?;
    for (id, sum, hidden) in rows {
        crate::clip_effects::invert_step_rows(e.session_mut(), id, sum, &hidden);
    }
    Ok(reply)
}

/// Reverses the notes as they are heard: one held over the clip's `end` counts up to it, and is that long where it goes.
/// The controllers of a whole clip are reversed over the time the notes cover.
fn reverse_up_to(notes: &mut [soundcraft_midi::Note], ctrls: Option<(&mut Vec<soundcraft_midi::CtrlEvent>, i64)>, end: i64) {
    let before = notes.to_vec();
    for n in notes.iter_mut().filter(|n| n.end() > end) {
        n.length = end.saturating_sub(n.start).max(1);
    }
    if let Some((ctrls, silent)) = ctrls
        && let (Some(first), Some(last)) = (notes.iter().map(|n| n.start).min(), notes.iter().map(soundcraft_midi::Note::end).max())
    {
        soundcraft_midi::ops::reverse_ctrls(ctrls, first..last, silent);
    }
    soundcraft_midi::ops::reverse(notes);
    for (n, old) in notes.iter_mut().zip(&before) {
        // One that stays in place is still held over the end.
        if n.start == old.start {
            n.length = old.length;
        }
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
    let (tempo, sr) = (e.session().tempo.clone(), e.session().sample_rate);
    let mut stayed = 0;
    let mut reply = midi_op_in_clip(e, "event.quantize", p, true, |seq, clip| {
        let before = seq.notes.clone();
        stayed += quantize_in_clip(&mut seq.notes, clip, &tempo, sr, &opts);
        super::midi::pressure_follows(&mut seq.ctrls, &before, &seq.notes, false);
    })?;
    if stayed > 0 {
        reply["left_in_place"] = json!(stayed);
    }
    Ok(reply)
}

/// How far into the quantize grid a clip that begins at tick `start` is. The grid counts from the start of the bar the clip
/// begins in, as a clip can begin anywhere in a bar after a split, a trim or a recording. One that begins less than half a
/// grid step ahead of a bar counts from that bar.
pub(crate) fn ticks_into_grid(tempo: &TempoMap, start: i64, grid: i64) -> i64 {
    let bar = tempo.bar_beat_at_tick(start).bar;
    let next = tempo.bar_start_tick(bar.saturating_add(1));
    let (into_bar, to_next) = (start.saturating_sub(tempo.bar_start_tick(bar)), next.saturating_sub(start));
    // Counted from the next bar the clip begins before 0, where notes can't be: two steps on, the grid is the same.
    if to_next < into_bar.min(grid / 2) { grid.saturating_mul(2).saturating_sub(to_next) } else { into_bar }
}

/// Quantizes the notes of a clip to the session's beat, on the grid of [`ticks_into_grid`]. A note the grid would take out
/// of the clip, before its start or where it does not play, stays where it is, and so do the notes the clip hides past its
/// end. Returns how many notes that play stayed.
fn quantize_in_clip(notes: &mut [soundcraft_midi::Note], clip: ClipPlace, tempo: &TempoMap, sr: SampleRate, opts: &QuantizeOptions) -> usize {
    let into_grid = ticks_into_grid(tempo, tempo.samples_to_ticks(clip.range.start, sr), opts.grid_ticks);
    let plays = |n: &soundcraft_midi::Note| clip.plays(n.start, tempo, sr);
    let before = notes.to_vec();
    for n in notes.iter_mut() {
        n.start = n.start.saturating_add(into_grid);
    }
    soundcraft_midi::ops::quantize(notes, opts);
    let mut stayed = 0;
    for (n, old) in notes.iter_mut().zip(&before) {
        n.start = n.start.saturating_sub(into_grid);
        let played = plays(old);
        // As the mixer does, a note before the clip's start plays at it; a grid line there is outside the clip all the same.
        if !played || n.start < 0 || !plays(n) {
            stayed += usize::from(played);
            *n = *old;
        }
    }
    stayed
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
    midi_op(e, "event.change_velocity", p, move |n| soundcraft_midi::ops::change_velocity(n, op))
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
    midi_op(e, "event.change_duration", p, move |n| soundcraft_midi::ops::change_duration(n, op))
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
    let indices = match p.get("indices").filter(|v| !v.is_null()) {
        Some(_) => Some(super::midi::indices(p, HUMANIZE)?),
        None => None,
    };
    Ok(HumanizeParams { opts, seed, indices })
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
        (None, _) => clip_ids_param(e, HUMANIZE, p)?,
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
    let (mut indices, mut maps) = (Vec::new(), Vec::new());
    for (id, notes, targets, moved) in edits {
        if !moved {
            // Unchanged, the picked notes are still where they were.
            indices = targets;
            continue;
        }
        let Some(ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(id).map(|c| &mut c.content) else { continue };
        let before = std::mem::replace(&mut sequence.notes, notes);
        let after = sequence.notes.clone();
        let new_of = super::midi::sort_tracked(sequence);
        // The notes Step Swing moved are known by what they are now: a new length changes that.
        crate::clip_effects::follow_swing(e.session_mut(), id, (&before, &after), (&[], &[]));
        // Only `indices` gets told where its notes went; every changed clip says where each note went.
        if hp.indices.is_some() {
            indices = targets.iter().filter_map(|&i| new_of.get(i).copied()).collect();
            indices.sort_unstable();
        }
        maps.push(super::midi::note_map(id, new_of.into_iter().map(Some)));
    }
    Ok(if hp.indices.is_some() {
        json!({"notes": changed, "indices": indices, "note_map": maps})
    } else {
        json!({"notes": changed, "note_map": maps})
    })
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
    let ids = clip_ids_param(e, "event.midi_note", p)?;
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
            let added = sequence.notes.len();
            sequence.notes.push(note);
            let new_of = super::midi::sort_tracked(sequence);
            Ok(json!({"notes": sequence.notes.len(), "note_map": [super::midi::note_map(id, new_of.into_iter().take(added).map(Some))]}))
        }
        _ => Err(bad("event.midi_note", "not a MIDI clip")),
    }
}

fn add_marker(e: &mut Engine, p: &Value) -> Result<Value> {
    let sel = e.session().edit.selection;
    let at = position_param(e, "markers.add", p, "at")?;
    let st = position_param(e, "markers.add", p, "start")?;
    let en = position_param(e, "markers.add", p, "end")?;
    let kind = kind_param(p, "markers.add")?.unwrap_or(MarkerKind::Marker);
    let number = number_param(e, p, "number", "markers.add", None)?;
    let color = color_param(p, "markers.add")?;
    let comments = comments_param("markers.add", p)?;
    let (a, b) = match (at, st, en) {
        (Some(a), _, _) => (a, a),
        (None, Some(a), Some(b)) => (a, b),
        (None, Some(p), None) | (None, None, Some(p)) => (p, p),
        _ if kind == MarkerKind::Selection => (sel.start, sel.end),
        _ => {
            let point = e.transport_position();
            (point, point)
        }
    };
    let track = marker_track(e, "markers.add", p)?.flatten();
    let s = e.session_mut();
    let n = s.markers.len() + 1;
    let name = str_param(p, "name").map_or_else(|| format!("Marker {n}"), str::to_string);
    // The model numbers a new location one past the highest, which saturates at u32::MAX; the
    // engine picks a free number itself so the new one never repeats another's.
    let number = number.unwrap_or_else(|| crate::free_marker_number(s));
    let id = s.add_marker(&name, kind, a.max(0), b.max(a).max(0));
    if let Some(m) = s.markers.iter_mut().find(|m| m.id == id) {
        m.ruler = i64_or(p, "ruler", 1).clamp(1, 5) as u8;
        m.track = track;
        m.number = number;
        if let Some(c) = comments {
            m.comments = c.to_string();
        }
        if let Some(c) = color {
            m.color = c;
        }
    }
    let number = s.marker(id).map_or(0, |m| m.number);
    Ok(json!({"id": id, "number": number}))
}

/// The `track` a marker belongs to: absent → `None`; `null` → `Some(None)` (a ruler marker);
/// a track id or name → `Some(Some(id))`. An unknown track is refused.
fn marker_track(e: &Engine, cmd: &str, p: &Value) -> Result<Option<Option<soundcraft_model::TrackId>>> {
    match p.get("track") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(_) => Ok(Some(track_param(e, cmd, p, "track")?)),
    }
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
    let cmd = "markers.edit";
    let i = marker_index(e, p, cmd)?;
    let at = position_param(e, cmd, p, "at")?;
    let start = position_param(e, cmd, p, "start")?;
    let end = position_param(e, cmd, p, "end")?;
    let color = color_param(p, cmd)?;
    let kind = kind_param(p, cmd)?;
    let Some(mut m) = e.session().markers.get(i).cloned() else { return Err(bad(cmd, "gone")) };
    let was_point = m.end == m.start;
    let number = number_param(e, p, "renumber", cmd, Some(m.id))?;
    let track = marker_track(e, cmd, p)?;
    if let Some(c) = color {
        m.color = c;
    }
    if let Some(t) = track {
        m.track = t;
    }
    // `name` is the documented new name; when it was the selector it already matches, so this is a no-op.
    if let Some(n) = str_param(p, "rename").or_else(|| str_param(p, "name")) {
        m.name = n.to_string();
    }
    if let Some(c) = comments_param(cmd, p)? {
        m.comments = c.to_string();
    }
    if let Some(n) = number {
        m.number = n;
    }
    if let Some(a) = at {
        let len = m.end - m.start;
        m.start = a.max(0);
        m.end = m.start + len;
    }
    if let Some(k) = kind {
        m.kind = k;
    }
    if let Some(a) = start {
        m.start = a.max(0);
    }
    if let Some(b) = end {
        m.end = b.max(0);
    }
    if let Some(r) = p.get("ruler") {
        m.ruler = r.as_u64().filter(|r| (1..=5).contains(r)).ok_or_else(|| bad(cmd, "`ruler` must be 1..=5"))? as u8;
    }
    // Naming a marker or view-only kind makes the location a point, and a point stays one when it
    // moves; a ranged location of those kinds (made programmatically) keeps its length on `at` and its end on a rename.
    if m.kind != MarkerKind::Selection && (kind.is_some() || (was_point && (start.is_some() || end.is_some()))) {
        m.end = m.start;
    } else if start.is_some() && end.is_none() {
        // A start moved past the old end, with no new end, takes the end along.
        m.end = m.end.max(m.start);
    }
    if m.end < m.start {
        return Err(bad(cmd, "`end` must not be before `start`"));
    }
    let s = e.session_mut();
    let Some(slot) = s.markers.get_mut(i) else { return Err(bad(cmd, "gone")) };
    *slot = m;
    s.markers.sort_by_key(|m| m.start);
    Ok(json!({}))
}

/// The optional `kind` param: `marker`, `selection` or `none`; null counts as omitted.
fn kind_param(p: &Value, cmd: &str) -> Result<Option<MarkerKind>> {
    match p.get("kind") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_str() {
            Some("marker") => Ok(Some(MarkerKind::Marker)),
            Some("selection") => Ok(Some(MarkerKind::Selection)),
            Some("none") => Ok(Some(MarkerKind::None)),
            Some(other) => Err(bad(cmd, format!("unknown kind `{other}`"))),
            // A present non-string is neither a documented kind nor an omitted one.
            None => Err(bad(cmd, "kind must be a string")),
        },
    }
}

/// The optional `color` param: `Some(None)` for null (no colour), `Some(Some(rgb))` for `[r,g,b]`.
fn color_param(p: &Value, cmd: &str) -> Result<Option<Option<[u8; 3]>>> {
    match p.get("color") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(Value::Array(a)) if a.len() == 3 => {
            let ch = |i: usize| a.get(i).and_then(Value::as_u64).and_then(|v| u8::try_from(v).ok());
            match (ch(0), ch(1), ch(2)) {
                (Some(r), Some(g), Some(b)) => Ok(Some(Some([r, g, b]))),
                _ => Err(bad(cmd, "`color` components must be integers 0..=255")),
            }
        }
        Some(_) => Err(bad(cmd, "`color` must be [r,g,b] or null")),
    }
}

/// The optional memory-location number in `key`: a whole number from 1 that no other location
/// (other than `own`, the one being edited) already has.
fn number_param(e: &Engine, p: &Value, key: &str, cmd: &str, own: Option<soundcraft_model::MarkerId>) -> Result<Option<u32>> {
    let Some(v) = p.get(key) else { return Ok(None) };
    let n = v
        .as_u64()
        .and_then(|n| u32::try_from(n).ok())
        .filter(|n| *n >= 1)
        .ok_or_else(|| bad(cmd, format!("`{key}` must be a whole number from 1")))?;
    if e.session().markers.iter().any(|m| m.number == n && Some(m.id) != own) {
        return Err(bad(cmd, format!("memory location {n} already exists")));
    }
    Ok(Some(n))
}

/// How long after a marker, while playing, Previous Marker goes to the one before it.
const JUST_PASSED_SECS: f64 = 0.5;

fn recall_marker(e: &mut Engine, p: &Value) -> Result<Value> {
    let i = marker_index(e, p, "markers.recall")?;
    let s = e.session();
    let Some(m) = s.markers.get(i).cloned() else { return Err(bad("markers.recall", "gone")) };
    let recording = e.transport.recording;
    let edit = &mut e.session_mut().edit;
    match m.kind {
        MarkerKind::Marker => select_and_play(edit, soundcraft_time::Range::point(m.start)),
        MarkerKind::Selection => select_and_play(edit, soundcraft_time::Range::new(m.start, m.end)),
        // During a record pass a location without a place leaves the selection and the transport
        // alone: a cue would mark the selection as moved, and Stop would not follow playback.
        MarkerKind::None if recording => return Ok(json!({"at": m.start})),
        MarkerKind::None => {}
    }
    edit.playhead = m.start;
    e.transport_requests.push(crate::TransportRequest::Cue(m.start));
    Ok(json!({"at": m.start}))
}

/// A marker is a place to edit at and to play from: it sets both selections, also while they are not linked.
fn select_and_play(edit: &mut soundcraft_model::EditState, range: soundcraft_time::Range) {
    edit.selection = range;
    edit.timeline_selection = range;
}

/// Refuses a jump that would end a take, or one that a request still waiting in this pass starts (Record, or Play in
/// Record Ready).
fn not_recording(e: &Engine) -> std::result::Result<(), String> {
    if e.transport.recording || e.records_on() { Err("stop recording first".into()) } else { Ok(()) }
}

/// Whether the transport plays, and where it is, once the requests still waiting for the host have run: a Stop just
/// asked for stays a stop, and two quick steps go two markers on. Last, whether that is the moving playhead.
fn after_requests(e: &Engine) -> (bool, i64, bool) {
    use crate::TransportRequest as R;
    let s = e.session();
    let edit = &s.edit;
    let mut insertion = crate::playback_range(s).start;
    let (mut playing, mut moving) = (e.transport.playing, e.transport.playing);
    // By one of the requests: a jump after it is still to come, also when Stop leaves the insertion point elsewhere.
    let mut stopped = false;
    // Whether the playback is an audition, which a Stop leaves the insertion point alone after.
    let mut auditioning = false;
    // A paused transport is where its playhead is, not at the insertion it paused away from.
    let mut at = if playing || e.is_paused() { e.transport.position } else { insertion };
    for r in &e.transport_requests {
        let was = (playing, at);
        match r {
            R::Play | R::TogglePlay if !playing => (playing, auditioning) = (true, false),
            R::PlaySelection | R::HalfSpeed => {
                (playing, at, auditioning) = (true, if playing { insertion } else { at }, false);
            }
            R::PlayFrom(to) => (playing, at, auditioning) = (true, *to, false),
            R::PlayRange(range) => (playing, at, auditioning) = (true, range.start, false),
            R::AuditionRange(range) if !playing => (playing, at, auditioning) = (true, range.start, true),
            R::Locate(to) | R::Step(to) | R::GoToEnd(to) | R::Cue(to) if playing || stopped => at = *to,
            R::ReturnToZero if playing || stopped => at = 0,
            R::Stop | R::CancelTake | R::Pause | R::TogglePlay if playing => {
                (playing, stopped) = (false, true);
                // Play starts at the insertion point again, unless that stays where playback stopped. An audition
                // never moves it.
                // A pause stays where playback stopped: Play goes on from there.
                if edit.insertion_follows_playback && !auditioning {
                    insertion = at;
                } else if !matches!(r, R::Pause | R::TogglePlay) {
                    at = insertion;
                }
                auditioning = false;
            }
            R::ResetSession => (playing, at, auditioning) = (false, insertion, false),
            _ => {}
        }
        moving &= was == (playing, at);
    }
    (playing, at, moving)
}

/// Goes to the next (`dir` > 0) or previous marker, counted from the playhead while playing or paused and
/// from the insertion point while stopped. Playback goes on from there, past the end of the
/// selection or loop it started with. Refused while recording, where a jump would end the take.
fn step_marker(e: &mut Engine, dir: i64) -> Result<Value> {
    // Here too: a call that passes `at` or another target gets past a command's own check.
    not_recording(e).map_err(|why| bad(if dir > 0 { "markers.next" } else { "markers.previous" }, why))?;
    let s = e.session();
    let (playing, cur, moving) = after_requests(e);
    let starts = || s.markers.iter().map(|m| m.start);
    let before = |at: i64| starts().filter(|t| *t < at).max();
    let target = if dir > 0 {
        starts().filter(|t| *t > cur).min()
    } else {
        // Playback has moved on since the last step back: a marker only just passed is where that
        // step went, so go to the one before it when there is one.
        let grace = if moving { s.sample_rate.samples(JUST_PASSED_SECS) } else { 0 };
        before(cur).map(|near| if cur.saturating_sub(near) <= grace { before(near).unwrap_or(near) } else { near })
    };
    let Some(t) = target else { return Ok(json!({"moved": false})) };
    let edit = &mut e.session_mut().edit;
    select_and_play(edit, soundcraft_time::Range::point(t));
    edit.playhead = t;
    use crate::TransportRequest as R;
    e.transport_requests.push(if playing { R::PlayFrom(t) } else { R::Cue(t) });
    Ok(json!({"at": t}))
}

#[cfg(test)]
mod tests {
    use crate::demo::demo_engine;
    use serde_json::json;

    /// A marker is a place to play from as well as to edit at. Unlinked, a new one goes to the playhead, recalling one sets
    /// both selections, and the next one is counted from the playhead (#1925).
    #[test]
    fn unlinked_markers_go_by_the_playhead_and_set_both_selections() {
        use soundcraft_time::Range;
        let mut e = crate::Engine::default();
        let edit = &mut e.session_mut().edit;
        (edit.selection, edit.timeline_selection, edit.link_timeline_edit) = (Range::point(7), Range::point(10_000), false);
        for marker in [json!({}), json!({"start": 20_000, "end": 30_000, "kind": "selection"}), json!({"at": 40_000})] {
            e.execute("markers.add", &marker).unwrap();
        }
        assert_eq!(e.session().markers[0].start, 10_000, "a new marker");
        for (id, params, set) in [
            ("markers.recall", json!({"number": 2}), Range::new(20_000, 30_000)),
            ("markers.recall", json!({"number": 1}), Range::point(10_000)),
            ("markers.next", json!({}), Range::point(20_000)),
        ] {
            e.execute(id, &params).unwrap();
            assert_eq!((e.session().edit.selection, e.session().edit.timeline_selection), (set, set), "{id} {params}");
        }
        e.execute("transport.locate", &json!({"at": 15_000})).unwrap();
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"], 20_000, "from the playhead, not from the edit selection");
    }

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

    /// 120 bpm in 4/4, 90 bpm from bar 5, 3/4 from bar 7, 150 bpm from bar 9 and 4/4 from bar 11.
    fn engine_with_tempo_and_meter_changes() -> crate::Engine {
        let mut e = crate::Engine::default();
        let map = &mut e.session_mut().tempo;
        map.set_tempo(map.bar_start_tick(5), 90.0).unwrap();
        map.set_meter(map.bar_start_tick(7), 3, 4).unwrap();
        map.set_tempo(map.bar_start_tick(9), 150.0).unwrap();
        map.set_meter(map.bar_start_tick(11), 4, 4).unwrap();
        e
    }

    /// The sample where `bar` starts.
    fn bar(e: &crate::Engine, bar: i64) -> i64 {
        let s = e.session();
        s.tempo.tick_to_samples(s.tempo.bar_start_tick(bar), s.sample_rate)
    }

    /// The tempo, the meter, and the beat of its bar, at `at`.
    fn rulers_at(e: &crate::Engine, at: i64) -> (f64, (u32, u32), (i64, i64)) {
        let s = e.session();
        let tick = s.tempo.samples_to_ticks(at, s.sample_rate);
        let (meter, beat) = (s.tempo.meter_at_tick(tick), s.tempo.bar_beat_at_tick(tick));
        (s.tempo.tempo_at_tick(tick), (meter.numerator, meter.denominator), (beat.beat, beat.tick))
    }

    /// Whether every change of the tempo and of the meter is one: none repeats what is there already.
    fn each_change_is_one(e: &crate::Engine) -> bool {
        let map = &e.session().tempo;
        let meter = |m: &soundcraft_time::MeterEvent| (m.numerator, m.denominator);
        map.tempos().windows(2).all(|w| w[0].bpm != w[1].bpm) && map.meters().windows(2).all(|w| meter(&w[0]) != meter(&w[1]))
    }

    /// Insert Time moves the tempo and meter changes after it with the clips. The bars it puts in go on as before them.
    #[test]
    fn inserted_time_moves_the_tempo_and_meter_changes_after_it() {
        let before = engine_with_tempo_and_meter_changes();
        // At the start of the session, between two changes, and right at a change of the tempo and of the meter.
        for (from, bars_at) in [(1, 1), (3, 2), (5, 4), (7, 6)] {
            let mut e = engine_with_tempo_and_meter_changes();
            let start = bar(&e, from);
            let length = 2 * (bar(&e, bars_at + 1) - bar(&e, bars_at));
            e.execute("event.insert_time", &json!({"start": start, "length": length})).unwrap();
            for n in 1..14 {
                let at = bar(&before, n);
                let now = if n < from { at } else { at + length };
                assert_eq!(rulers_at(&e, now), rulers_at(&before, at), "two bars put in at bar {from}: what was bar {n}");
            }
            for at in [start, start + length / 2] {
                assert_eq!(rulers_at(&e, at), rulers_at(&before, bar(&before, bars_at)), "two bars put in at bar {from}: they go on as before");
            }
            assert!(each_change_is_one(&e), "two bars put in at bar {from}: {:?}", e.session().tempo);
        }
    }

    /// Cut Time moves the tempo and meter changes after it with the clips. What follows the cut keeps the tempo and the
    /// meter it had, also when they came from a change inside the cut.
    #[test]
    fn cut_time_moves_the_tempo_and_meter_changes_after_it() {
        let before = engine_with_tempo_and_meter_changes();
        // Past changes, right up to one, from the start of the session, and with no change inside.
        for (from, to) in [(4, 8), (2, 5), (4, 7), (6, 12), (1, 6), (2, 4)] {
            let mut e = engine_with_tempo_and_meter_changes();
            let (start, end) = (bar(&e, from), bar(&e, to));
            e.execute("event.cut_time", &json!({"start": start, "end": end})).unwrap();
            for n in (1..14).filter(|n| *n < from || *n >= to) {
                let at = bar(&before, n);
                let now = if n < from { at } else { at - (end - start) };
                assert_eq!(rulers_at(&e, now), rulers_at(&before, at), "bars {from} to {to} cut: what was bar {n}");
            }
            assert!(each_change_is_one(&e), "bars {from} to {to} cut: {:?}", e.session().tempo);
        }
    }

    /// A meter starts on a bar line, so when the time is no whole number of bars its change goes to the nearest one.
    #[test]
    fn a_meter_change_goes_to_the_bar_line_nearest_to_where_the_time_moves_it() {
        for (beats, bars) in [(7.9, 2), (8.0, 2), (8.1, 2), (1.0, 0)] {
            let mut e = engine_with_tempo_and_meter_changes();
            // A beat is half a second at 120 bpm.
            let (start, length) = (bar(&e, 3), (beats * 24_000.0) as i64);
            e.execute("event.insert_time", &json!({"start": start, "length": length})).unwrap();
            let map = &e.session().tempo;
            let at: Vec<_> = map.meters().iter().map(|m| m.tick).collect();
            assert_eq!(at, [1, 7 + bars, 11 + bars].map(|n| map.bar_start_tick(n)), "{beats} beats put in");
        }
    }

    /// A section of a single bar is not lost when the time moves it by no whole number of bars: each meter change keeps
    /// a bar after the one before it, and none of them is replaced.
    #[test]
    fn a_one_bar_meter_section_survives_time_that_is_no_whole_number_of_bars() {
        // 4/4, then a single bar of 2/4 or 3/4 from bar 5, then 4/4 again.
        for short in [2, 3] {
            // Two beats are half a 4/4 bar: before the short bar, right at it, and cut out before it.
            for (command, from) in [("event.insert_time", 3), ("event.insert_time", 5), ("event.cut_time", 3)] {
                let mut e = crate::Engine::default();
                let map = &mut e.session_mut().tempo;
                map.set_meter(map.bar_start_tick(5), short, 4).unwrap();
                map.set_meter(map.bar_start_tick(6), 4, 4).unwrap();
                let start = bar(&e, from);
                e.execute(command, &json!({"start": start, "length": 48_000})).unwrap();
                let meters = e.session().tempo.meters();
                let what = format!("{command} at bar {from} with a bar of {short}/4: {meters:?}");
                assert_eq!(meters.iter().map(|m| (m.numerator, m.denominator)).collect::<Vec<_>>(), [(4, 4), (short, 4), (4, 4)], "{what}");
                assert!(meters[2].tick - meters[1].tick >= meters[1].ticks_per_bar(), "{what}");
            }
        }
    }

    /// Move Song Start counts from where the song starts, which time put in or cut out before it moves.
    #[test]
    fn song_start_goes_along_with_time_before_it() {
        let mut e = crate::Engine::default();
        let track = e.session_mut().add_track(soundcraft_model::TrackKind::Midi, soundcraft_model::ChannelFormat::Mono, None);
        e.session_mut().track_mut(track).unwrap().ticks_timebase = true;
        e.execute("midi.new_clip", &json!({"track": track.0, "start": 0, "length": 48_000})).unwrap();
        // The song starts with the clip.
        let starts = |e: &crate::Engine| {
            let s = e.session();
            (s.track(track).unwrap().clips()[0].start, s.edit.value("song.start", 0.0) as i64)
        };
        let run = |e: &mut crate::Engine, command: &str, params: serde_json::Value| {
            let before = starts(e);
            e.execute(command, &params).unwrap();
            let after = starts(e);
            assert!(e.undo());
            assert_eq!(starts(e), before, "undo of {command}");
            assert!(e.redo());
            assert_eq!(starts(e), after, "redo of {command}");
            after
        };
        assert_eq!(run(&mut e, "event.insert_time", json!({"start": 0, "length": 96_000})), (96_000, 96_000));
        assert_eq!(run(&mut e, "event.move_song_start", json!({"to": 192_000})), (192_000, 192_000));
        assert_eq!(run(&mut e, "event.insert_time", json!({"start": 48_000, "length": 1_000})), (193_000, 193_000));
        assert_eq!(run(&mut e, "event.insert_time", json!({"start": 200_000, "length": 1_000})), (193_000, 193_000));
        assert_eq!(run(&mut e, "event.cut_time", json!({"start": 1_000, "end": 94_000})), (100_000, 100_000));
        assert_eq!(run(&mut e, "event.move_song_start", json!({"to": 0})), (0, 0));
        // Time before the timeline has no song in it.
        run(&mut e, "event.cut_time", json!({"start": -1_000, "end": -500}));
        assert_eq!(starts(&e).1, 0);
        // A cut over the start: the song starts at the cut.
        run(&mut e, "event.move_song_start", json!({"to": 96_000}));
        assert_eq!(run(&mut e, "event.cut_time", json!({"start": 90_000, "end": 100_000})), (90_000, 90_000));
    }

    /// A cut that starts inside a bar and ends in another meter puts that meter back at the next bar line after the
    /// meters that stay, not on the bar line before the cut, where it would replace one of them.
    #[test]
    fn a_cut_from_inside_a_bar_keeps_the_meter_changes_before_it() {
        // (meter changes from bar 3 on: bar and numerator, the cut from bar and ticks to bar, meters after it: tick and numerator)
        type Case<'a> = (&'a [(i64, u32)], (i64, i64), i64, &'a [(i64, u32)]);
        let cases: [Case; 2] = [(&[(3, 3)], (1, 960), 4, &[(0, 4), (3840, 3)]), (&[(2, 3), (4, 4)], (2, 960), 5, &[(0, 4), (3840, 3), (6720, 4)])];
        for (changes, (bar_from, ticks), bar_to, expected) in cases {
            let mut e = crate::Engine::default();
            let map = &mut e.session_mut().tempo;
            for (bar, numerator) in changes {
                map.set_meter(map.bar_start_tick(*bar), *numerator, 4).unwrap();
            }
            let s = e.session();
            let start = s.tempo.tick_to_samples(s.tempo.bar_start_tick(bar_from) + ticks, s.sample_rate);
            let end = bar(&e, bar_to);
            e.execute("event.cut_time", &json!({"start": start, "end": end})).unwrap();
            let after: Vec<_> = e.session().tempo.meters().iter().map(|m| (m.tick, m.numerator)).collect();
            assert_eq!(after, expected, "meter changes {changes:?} cut from bar {bar_from} and {ticks} ticks to bar {bar_to}");
        }
    }

    /// Only the first meter change that moves is rounded to a bar line: a section of several bars keeps its bars when
    /// the time put in is no whole number of them, however often that happens.
    #[test]
    fn a_meter_section_of_several_bars_keeps_its_bars_when_time_is_put_in_before_it() {
        // Half a beat, a beat and a half, two beats and six beats; a beat is 24 000 samples at 120 bpm.
        for beats in [0.5, 1.5, 2.0, 6.0] {
            let mut e = engine_with_tempo_and_meter_changes();
            let section = |e: &crate::Engine| {
                let meters = e.session().tempo.meters();
                (meters.len(), meters[2].tick - meters[1].tick)
            };
            let bars_of_3_4 = section(&e).1;
            for time in 1..=4 {
                let start = bar(&e, 3);
                e.execute("event.insert_time", &json!({"start": start, "length": (beats * 24_000.0) as i64})).unwrap();
                assert_eq!(section(&e), (3, bars_of_3_4), "{beats} beats put in {time} times: {:?}", e.session().tempo.meters());
            }
        }
    }

    /// A meter put back at the cut keeps one bar before the next change, so a later change can't replace it.
    #[test]
    fn a_cut_to_a_short_rest_of_a_section_keeps_the_meter_put_back() {
        // 4/4, 3/4 from bar 3 and 4/4 again from bar 4; the cut takes ticks 960 to 10 080, half a beat before that bar.
        let mut e = crate::Engine::default();
        let map = &mut e.session_mut().tempo;
        map.set_meter(map.bar_start_tick(3), 3, 4).unwrap();
        map.set_meter(map.bar_start_tick(4), 4, 4).unwrap();
        let s = e.session();
        let at = |tick| s.tempo.tick_to_samples(tick, s.sample_rate);
        let (start, end) = (at(960), at(10_080));
        e.execute("event.cut_time", &json!({"start": start, "end": end})).unwrap();
        let after: Vec<_> = e.session().tempo.meters().iter().map(|m| (m.tick, m.numerator)).collect();
        assert_eq!(after, [(0, 4), (3840, 3), (6720, 4)]);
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

    /// A moved tempo change lands on the bar it was dropped on, whichever way it goes, and never
    /// takes the place of another one (issue #1685).
    #[test]
    fn a_moved_tempo_change_lands_on_the_bar_it_was_dropped_on() {
        let mut e = demo_engine();
        let sr = e.session().sample_rate;
        let first = e.session().tempo.first_bar();
        let bar = |e: &crate::Engine, n: i64| e.session().tempo.bar_start_tick(first + n);
        let at = |e: &crate::Engine, n: i64| e.session().tempo.tick_to_samples(bar(e, n), sr);
        for (n, bpm) in [(4, 90.0), (8, 150.0)] {
            let at = at(&e, n);
            e.execute("event.tempo", &json!({"bpm": bpm, "at": at})).unwrap();
        }
        let ticks = |e: &crate::Engine| e.session().tempo.tempos().iter().map(|x| (x.tick, x.bpm)).collect::<Vec<_>>();
        let before = ticks(&e);

        // Later, past the other change; then earlier.
        for (from, to) in [(4, 10), (10, 2)] {
            let (a, b) = (at(&e, from), at(&e, to));
            let r = e.execute("event.tempo_move", &json!({"from": a, "to": b})).unwrap();
            assert!(ticks(&e).contains(&(bar(&e, to), 90.0)), "bar {from} to {to}: {:?}", ticks(&e));
            assert_eq!(ticks(&e).len(), before.len());
            assert_eq!(r["at"], at(&e, to));
        }
        e.execute("edit.undo", &json!({})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(ticks(&e), before, "each move is one undo step");

        for (from, to) in [(4, 8), (0, 3), (5, 6)] {
            let (a, b) = (at(&e, from), at(&e, to));
            assert!(e.execute("event.tempo_move", &json!({"from": a, "to": b})).is_err(), "bar {from} to {to}");
        }
        assert_eq!(ticks(&e), before, "a refused move changes nothing");

        let (a, was) = (at(&e, 4), e.session_arc());
        for to in [a, a + 1] {
            e.execute("event.tempo_move", &json!({"from": a, "to": to})).unwrap();
            assert!(std::sync::Arc::ptr_eq(&was, &e.session_arc()), "a move to the same tick leaves no undo step");
        }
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

    fn notes_of(e: &mut crate::Engine, clip: impl serde::Serialize) -> Vec<serde_json::Value> {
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

    /// A MIDI clip with `notes` as `(pitch, start, length)` in ticks, trimmed to end at tick 1920.
    fn trimmed_clip(notes: &[(u8, i64, i64)]) -> (crate::Engine, serde_json::Value) {
        let mut e = crate::Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let track = e.session().tracks[0].id;
        let clip = e.execute("midi.new_clip", &json!({"track": track.0, "start": 0, "length": 96_000})).unwrap()["clip"].clone();
        for (pitch, start, length) in notes {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length})).unwrap();
        }
        e.execute("edit.trim_clip", &json!({"clip": clip, "end": 48_000})).unwrap();
        (e, clip)
    }

    /// Trimming a clip's end keeps the notes past it, silent. They are not part of what is reversed or inverted, also
    /// when Select All named them.
    #[test]
    fn reverse_and_invert_keep_to_the_notes_a_trimmed_clip_plays() {
        for cmd in ["event.reverse_notes", "event.invert_pitches"] {
            for select_all in [false, true] {
                let (mut e, clip) = trimmed_clip(&[(60, 0, 960), (62, 960, 960), (64, 1920, 960), (65, 2880, 960)]);
                let before = notes_of(&mut e, &clip);
                let p = if select_all { json!({"clip": clip, "indices": [0, 1, 2, 3]}) } else { json!({"clips": [clip]}) };
                let reply = e.execute(cmd, &p).unwrap();
                let new_of = if cmd == "event.reverse_notes" { [1, 0, 2, 3] } else { [0, 1, 2, 3] };
                assert_eq!(reply["note_map"], json!([{"clip": clip, "new_of": new_of}]), "{cmd} {p}");
                let after = notes_of(&mut e, &clip);
                let played: Vec<_> = after.iter().filter(|n| n["start"].as_i64().unwrap() < 1920).map(|n| n["pitch"].as_u64().unwrap()).collect();
                assert_eq!(played, [62, 60], "{cmd} {p}: {after:?}");
                assert_eq!(after[2..], before[2..], "{cmd} {p}: the hidden notes stay as they were");
            }
        }
    }

    /// A note held over the clip's end is heard up to it, so that is where the reversed clip begins.
    #[test]
    fn reverse_counts_a_note_held_over_the_clips_end_up_to_it() {
        let (mut e, clip) = trimmed_clip(&[(60, 0, 960), (62, 960, 2880)]);
        e.execute("event.reverse_notes", &json!({"clips": [clip]})).unwrap();
        let after = notes_of(&mut e, &clip);
        let place = |pitch: u64| after.iter().find(|n| n["pitch"] == pitch).map(|n| (n["start"].as_i64().unwrap(), n["length"].as_i64().unwrap()));
        let ((first, held), (second, short)) = (place(62).unwrap(), place(60).unwrap());
        assert_eq!((first, first + held, second + short), (0, second, 1920), "one after the other, up to the clip's end: {after:?}");

        // Alone, such a note stays where it is and as long as it was: nothing changes.
        let (mut e, clip) = trimmed_clip(&[(62, 0, 2880)]);
        let (before, history) = (notes_of(&mut e, &clip), e.undo_history());
        e.execute("event.reverse_notes", &json!({"clips": [clip]})).unwrap();
        assert_eq!((notes_of(&mut e, &clip), e.undo_history()), (before, history));
    }

    /// Polyphonic aftertouch follows its note as with Transpose and Quantize. A pedal held all along stays as it is.
    #[test]
    fn reverse_and_invert_take_aftertouch_along_and_leave_the_pedal() {
        use soundcraft_midi::{CtrlEvent, CtrlKind};
        for (cmd, expected) in [("event.reverse_notes", (60, 960 + 100)), ("event.invert_pitches", (62, 100))] {
            let (mut e, clip) = trimmed_clip(&[(60, 0, 960), (62, 960, 960)]);
            let id = super::ClipId(clip.as_u64().unwrap());
            let ctrl = |tick, kind| CtrlEvent { tick, channel: 0, kind, value: 90 };
            let seq = crate::cmd::midi::seq_mut(&mut e, id, "test").unwrap();
            seq.ctrls = vec![ctrl(0, CtrlKind::Cc(64)), ctrl(100, CtrlKind::PolyPressure(60))];
            e.execute(cmd, &json!({"clips": [clip]})).unwrap();
            let ctrls = &crate::cmd::midi::seq_ref(&e, id, "test").unwrap().ctrls;
            let at = |found: fn(CtrlKind) -> Option<u8>| ctrls.iter().find_map(|c| found(c.kind).map(|key| (key, c.tick)));
            assert_eq!(at(|k| if let CtrlKind::PolyPressure(key) = k { Some(key) } else { None }), Some(expected), "{cmd}: {ctrls:?}");
            assert_eq!(at(|k| if let CtrlKind::Cc(n) = k { Some(n) } else { None }), Some((64, 0)), "{cmd}: {ctrls:?}");
        }
    }

    /// The pedal is reversed with the notes of a whole clip, also where no note changes, and is up again when the clip
    /// ends. It belongs to the clip, so it stays put when only some notes are reversed.
    #[test]
    fn reverse_takes_the_pedal_of_a_whole_clip_along() {
        use soundcraft_midi::{CtrlEvent, CtrlKind};
        let pedal = |tick, value| CtrlEvent { tick, channel: 0, kind: CtrlKind::Cc(64), value };
        // Two notes over the whole clip, and one alone, which stays in place.
        for notes in [&[(60, 0, 960), (62, 960, 960)][..], &[(60, 0, 1920)]] {
            let (mut e, clip) = trimmed_clip(notes);
            let id = super::ClipId(clip.as_u64().unwrap());
            let before = vec![pedal(0, 127), pedal(480, 0), pedal(2400, 127)];
            crate::cmd::midi::seq_mut(&mut e, id, "test").unwrap().ctrls.clone_from(&before);
            let ctrls = |e: &crate::Engine| crate::cmd::midi::seq_ref(e, id, "test").unwrap().ctrls.clone();
            e.execute("event.reverse_notes", &json!({"clip": clip, "indices": [0, 1]})).unwrap();
            assert_eq!(ctrls(&e), before, "named notes");
            e.execute("event.reverse_notes", &json!({"clips": [clip]})).unwrap();
            assert_eq!(ctrls(&e), [pedal(0, 0), pedal(1440, 127), pedal(1919, 0), pedal(2400, 127)], "{notes:?}");
            assert!(e.undo());
            assert_eq!(ctrls(&e), before, "one Undo takes it back");
            // A clip that ends inside a tick still plays what is on that tick.
            e.execute("edit.trim_clip", &json!({"clip": clip, "end": 48_010})).unwrap();
            e.execute("event.reverse_notes", &json!({"clips": [clip]})).unwrap();
            assert!(ctrls(&e).contains(&pedal(1920, 0)), "{notes:?}: {:?}", ctrls(&e));
        }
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
        // A clip loaded with controllers out of order must also stay as it was.
        let id = super::ClipId(clip.as_u64().unwrap());
        let seq = crate::cmd::midi::seq_mut(&mut e, id, "test").unwrap();
        let pedal = |tick, value| soundcraft_midi::CtrlEvent { tick, channel: 0, kind: soundcraft_midi::CtrlKind::Cc(64), value };
        // They come after the note, so that Reverse Notes has none to move.
        seq.ctrls = vec![pedal(400, 0), pedal(300, 127)];
        let (history, revision) = (e.undo_history(), e.revision);
        // With one note, the note alone, the whole clip or no notes at all stay as they are.
        for (cmd, p) in [
            ("event.invert_pitches", json!({"clip": clip, "indices": [0]})),
            ("event.reverse_notes", json!({"clip": clip, "indices": [0]})),
            ("event.reverse_notes", json!({"clip": clip, "indices": []})),
            ("event.invert_pitches", json!({"clip": clip, "indices": [1]})),
            ("event.invert_pitches", json!({"clips": [clip]})),
            ("event.reverse_notes", json!({"clips": [clip]})),
            // The other MIDI operations share the path.
            ("event.transpose", json!({"clips": [clip], "semitones": 0})),
            ("event.quantize", json!({"clips": [clip], "strength": 0})),
            ("event.change_velocity", json!({"clips": [clip], "add": 0})),
            ("event.change_duration", json!({"clips": [clip], "add": 0})),
        ] {
            let reply = e.execute(cmd, &p).unwrap();
            assert_eq!(reply["note_map"], json!([{"clip": clip, "new_of": [0]}]), "{cmd} {p}");
            assert_eq!(e.revision, revision, "{cmd} {p} touched the session");
            assert_eq!(e.undo_history(), history, "{cmd} {p} added an undo step");
            assert!(e.can_redo(), "{cmd} {p} dropped Redo");
        }
    }

    /// The Tempo Operations window says that it works on the edit selection, and Scale changed every tempo of the session.
    #[test]
    fn tempo_scale_is_bounded_by_its_range() {
        for given in [false, true] {
            let mut e = crate::Engine::default();
            for (bpm, at) in [(100.0, 0), (140.0, 48_000), (90.0, 480_000)] {
                e.execute("event.tempo", &json!({"bpm": bpm, "at": at})).unwrap();
            }
            let old = e.session().tempo.clone();
            let tick = |at: i64| old.samples_to_ticks(at, e.session().sample_rate);
            let (start, change, end, last) = (tick(24_000), tick(48_000), tick(96_000), tick(480_000));
            let mut range = json!({"factor": 0.5});
            if given {
                range["start"] = json!(24_000);
                range["end"] = json!(96_000);
            } else {
                e.session_mut().edit.selection = soundcraft_time::Range::new(24_000, 96_000);
            }
            e.execute("event.tempo_scale", &range).unwrap();
            let at = |tick: i64| e.session().tempo.tempo_at_tick(tick);
            assert_eq!([at(0), at(start - 1)], [100.0, 100.0], "before the range");
            assert_eq!([at(start), at(change - 1), at(change), at(end - 1)], [50.0, 50.0, 70.0, 70.0], "inside");
            assert_eq!([at(end), at(last - 1), at(last)], [140.0, 140.0, 90.0], "behind it");
        }
    }

    #[test]
    fn tempo_scale_changes_every_tempo_when_nothing_is_selected() {
        let mut e = crate::Engine::default();
        e.execute("event.tempo", &json!({"bpm": 100.0, "at": 0})).unwrap();
        e.execute("event.tempo", &json!({"bpm": 140.0, "at": 48_000})).unwrap();
        e.session_mut().edit.selection = soundcraft_time::Range::point(96_000);
        e.execute("event.tempo_scale", &json!({"factor": 0.5})).unwrap();
        assert_eq!(e.session().tempo.tempos().iter().map(|t| t.bpm).collect::<Vec<_>>(), [50.0, 70.0]);
    }

    /// A start without an end is a point, and a null end is no position. Neither is "nothing is selected", which changes
    /// every tempo. Before the start of the session there is no tempo to change.
    #[test]
    fn tempo_scale_refuses_a_range_without_a_tempo() {
        let mut e = crate::Engine::default();
        e.execute("event.tempo", &json!({"bpm": 140.0, "at": 48_000})).unwrap();
        let before = e.session().tempo.clone();
        for mut range in [
            json!({"start": 24_000}),
            json!({"start": 24_000, "end": 24_000}),
            json!({"end": null}),
            json!({"length": null}),
            json!({"start": -48_000, "end": 0}),
        ] {
            range["factor"] = json!(0.5);
            e.execute("event.tempo_scale", &range).unwrap_err();
            assert_eq!(e.session().tempo, before, "{range}");
        }
    }

    /// `markers.add`/`markers.edit` take a `track`: the marker belongs to that track, `null` moves it
    /// back to a ruler, and an unknown track is refused without changing anything.
    #[test]
    fn markers_belong_to_a_track_and_go_with_it() {
        let mut e = demo_engine();
        let ids: Vec<_> = e.session().tracks.iter().map(|t| t.id).take(2).collect();
        let (a, b) = (ids[0], ids[1]);
        let track_of = |e: &crate::Engine, id: u64| e.session().markers.iter().find(|m| m.id.0 == id).map(|m| m.track);
        let on_a = e.execute("markers.add", &json!({"name": "Hit", "at": 1000, "track": a.0})).unwrap()["id"].as_u64().unwrap();
        let ruler = e.execute("markers.add", &json!({"name": "Song", "at": 2000})).unwrap()["id"].as_u64().unwrap();
        assert_eq!(track_of(&e, on_a), Some(Some(a)));
        assert_eq!(track_of(&e, ruler), Some(None), "no `track` is a ruler marker");

        e.execute("markers.edit", &json!({"id": on_a, "track": b.0})).unwrap();
        assert_eq!(track_of(&e, on_a), Some(Some(b)));
        e.execute("markers.edit", &json!({"id": on_a, "name": "Renamed"})).unwrap();
        assert_eq!(track_of(&e, on_a), Some(Some(b)), "an edit without `track` keeps it");
        e.execute("markers.edit", &json!({"id": on_a, "track": null})).unwrap();
        assert_eq!(track_of(&e, on_a), Some(None), "null moves it back to a ruler");

        let before = e.session().markers.len();
        assert!(e.execute("markers.add", &json!({"at": 5, "track": 999_999})).is_err());
        assert!(e.execute("markers.edit", &json!({"id": on_a, "track": 999_999})).is_err());
        assert_eq!(e.session().markers.len(), before);
        assert_eq!(track_of(&e, on_a), Some(None));

        e.execute("markers.edit", &json!({"id": on_a, "track": a.0})).unwrap();
        e.execute("track.delete", &json!({"tracks": [a.0]})).unwrap();
        assert_eq!(track_of(&e, on_a), None, "the track's marker is deleted with it");
        assert!(track_of(&e, ruler).is_some(), "ruler markers stay");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(track_of(&e, on_a), Some(Some(a)), "undo brings it back on its track");
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(track_of(&e, on_a), None, "redo deletes it with its track again");
    }

    #[test]
    fn track_markers_follow_their_track_through_edits_and_saves() {
        let mut e = demo_engine();
        let names: Vec<_> = e.session().tracks.iter().map(|t| (t.id, t.name.clone())).take(2).collect();
        let ((a, a_name), (b, _)) = (names[0].clone(), names[1].clone());
        let id = e.execute("markers.add", &json!({"name": "Hit", "at": 4800, "track": a_name})).unwrap()["id"].as_u64().unwrap();
        let track_of = |e: &crate::Engine| e.session().markers.iter().find(|m| m.id.0 == id).and_then(|m| m.track);
        assert_eq!(track_of(&e), Some(a), "`track` takes a name as well as an id");

        e.execute("track.move", &json!({"track": a.0, "to": 1})).unwrap();
        assert!(e.session().track_index(a) > e.session().track_index(b));
        assert_eq!(track_of(&e), Some(a), "moving the track keeps its marker on it");

        let dup = e.execute("track.duplicate", &json!({"tracks": [a.0]})).unwrap();
        let dup = soundcraft_model::TrackId(dup["tracks"][0].as_u64().unwrap());
        assert_eq!(track_of(&e), Some(a), "the original keeps its markers after a duplicate");
        assert!(e.session().markers.iter().all(|m| m.track != Some(dup)), "a duplicate starts without markers");

        // Next and Previous Marker stop at track markers too: they are memory locations like the rest.
        e.session_mut().edit.selection = soundcraft_time::Range::point(4799);
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"].as_i64(), Some(4800));
        e.session_mut().edit.selection = soundcraft_time::Range::point(4801);
        assert_eq!(e.execute("markers.previous", &json!({})).unwrap()["at"].as_i64(), Some(4800));

        let dir = std::env::temp_dir().join(format!("sc-track-markers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Markers.scraft");
        e.execute("session.save_as", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut reopened = crate::Engine::default();
        reopened.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!(track_of(&reopened), Some(a), "save and reopen keep the marker on its track");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Every request that moves or starts playback counts before the host has done it, and so does a Record that keeps
    /// the selection it was asked with.
    #[test]
    fn marker_steps_count_from_every_waiting_move() {
        use crate::TransportRequest as R;
        let mut e = crate::Engine::default();
        for at in [2_000, 6_000, 10_000] {
            e.execute("markers.add", &json!({"at": at})).unwrap();
        }
        let range = soundcraft_time::Range::new(7_000, 9_000);
        e.transport.playing = true;
        for waiting in [R::Locate(7_000), R::Step(7_000), R::GoToEnd(7_000), R::Cue(7_000), R::PlayRange(range)] {
            let said = format!("{waiting:?}");
            e.transport_requests = vec![waiting];
            assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"], 10_000, "{said}");
        }
        for waiting in [R::Record(Default::default()), R::RecordInto(range, Default::default())] {
            let said = format!("{waiting:?}");
            e.transport_requests = vec![waiting];
            assert!(e.execute("markers.next", &json!({})).is_err(), "{said}");
        }
        // Cancel Record Take stops playback, as Stop does: the step doesn't start it again.
        e.session_mut().edit.selection = soundcraft_time::Range::point(0);
        e.transport_requests = vec![R::CancelTake];
        e.execute("markers.next", &json!({})).unwrap();
        assert!(matches!(e.transport_requests.last(), Some(R::Cue(_))), "{:?}", e.transport_requests);
        // Playback about to start goes on from the marker, as when it runs already.
        e.transport.playing = false;
        for waiting in [R::PlayRange(range), R::HalfSpeed, R::PlaySelection] {
            e.session_mut().edit.selection = soundcraft_time::Range::point(7_000);
            let said = format!("{waiting:?}");
            e.transport_requests = vec![waiting];
            e.execute("markers.next", &json!({})).unwrap();
            assert_eq!(e.transport_requests.last(), Some(&R::PlayFrom(10_000)), "{said}");
            assert!(e.will_play(), "{said}");
        }
    }

    /// An audition never moves the insertion point, so a Stop after one still counts the next marker from it, also with
    /// Insertion Follows Playback on.
    #[test]
    fn next_marker_after_an_audition_and_a_stop_counts_from_the_insertion_point() {
        use crate::TransportRequest as R;
        use soundcraft_time::Range;
        let mut e = crate::Engine::default();
        let second = e.session().sample_rate.samples(1.0);
        for at in [2, 6, 10] {
            e.execute("markers.add", &json!({"at": at * second})).unwrap();
        }
        e.session_mut().edit.insertion_follows_playback = true;
        e.session_mut().edit.selection = Range::point(4 * second);
        e.transport_requests = vec![R::AuditionRange(Range::new(8 * second, 9 * second)), R::Stop];
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"].as_i64(), Some(6 * second));
        // A Play after the audition's Stop is an ordinary one, and a Stop after that follows it.
        e.transport_requests = vec![R::AuditionRange(Range::new(8 * second, 9 * second)), R::Stop, R::PlayFrom(8 * second), R::Stop];
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"].as_i64(), Some(10 * second));
    }

    /// #2893: while playing, Next and Previous Marker count from what is heard, not from the edit cursor.
    #[test]
    fn next_and_previous_marker_count_from_the_playhead_while_playing() {
        let mut e = crate::Engine::default();
        let second = e.session().sample_rate.samples(1.0);
        for at in [2, 6, 10] {
            e.execute("markers.add", &json!({"at": at * second})).unwrap();
        }
        e.session_mut().edit.selection = soundcraft_time::Range::point(0);
        e.transport.playing = true;
        let mut step = |id: &str, position: i64| {
            e.transport_requests.clear();
            e.transport.position = position;
            e.execute(id, &json!({})).unwrap()["at"].as_i64().map(|at| at / second)
        };
        assert_eq!(step("markers.next", 4 * second), Some(6), "not back to 2");
        assert_eq!(step("markers.previous", 9 * second), Some(6));
        assert_eq!(step("markers.previous", 6 * second + second / 4), Some(2), "a repeated step back isn't caught by playback moving on");
        assert_eq!(step("markers.previous", 2 * second + second / 4), Some(2), "the first marker has none before it");
        assert_eq!(step("markers.next", 11 * second), None, "nothing after the last marker");

        // Two steps before the host moves the playhead go two markers on.
        e.transport_requests.clear();
        e.transport.position = 0;
        e.execute("markers.next", &json!({})).unwrap();
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"].as_i64(), Some(6 * second));

        // Two steps back too, with no marker skipped.
        e.transport_requests.clear();
        e.transport.position = 11 * second;
        e.execute("markers.previous", &json!({})).unwrap();
        assert_eq!(e.execute("markers.previous", &json!({})).unwrap()["at"].as_i64(), Some(6 * second));

        // Playback goes on from the marker, past the end of the selection or loop it started with.
        assert_eq!(e.transport_requests.last(), Some(&crate::TransportRequest::PlayFrom(6 * second)));

        // Stop and Play before the host has done either: playback starts at the insertion point again, so the
        // marker after that one is next, not the one after the playhead.
        let restart = |e: &mut crate::Engine, follows: bool| {
            e.session_mut().edit.insertion_follows_playback = follows;
            e.session_mut().edit.selection = soundcraft_time::Range::point(0);
            e.transport.position = 9 * second;
            e.transport_requests = vec![crate::TransportRequest::Stop, crate::TransportRequest::Play];
            e.execute("markers.next", &json!({})).unwrap()["at"].as_i64().map(|at| at / second)
        };
        assert_eq!(restart(&mut e, false), Some(2));
        assert_eq!(restart(&mut e, true), Some(10), "the insertion point stays where playback stopped");
        // Play Selection after it starts where that Stop left the insertion point, too.
        e.session_mut().edit.selection = soundcraft_time::Range::point(0);
        e.transport.position = 9 * second;
        e.transport_requests = vec![crate::TransportRequest::Stop, crate::TransportRequest::Play, crate::TransportRequest::PlaySelection];
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"].as_i64(), Some(10 * second));
        // Only a Stop: two steps still go two markers on.
        e.transport_requests = vec![crate::TransportRequest::Stop];
        e.session_mut().edit.insertion_follows_playback = true;
        e.transport.position = second;
        e.execute("markers.next", &json!({})).unwrap();
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"].as_i64(), Some(6 * second));
        assert_eq!(e.transport_requests.last(), Some(&crate::TransportRequest::Cue(6 * second)));

        // A take isn't moved, whatever the call passes.
        e.transport_requests = vec![crate::TransportRequest::Record(Default::default())];
        for id in ["markers.next", "markers.previous"] {
            assert!(e.execute(id, &json!({"at": 0})).is_err());
        }
        assert_eq!(e.transport_requests.len(), 1);

        // Of two markers just passed, only the nearer one is skipped.
        e.execute("markers.add", &json!({"at": 6 * second - second / 5})).unwrap();
        e.transport_requests.clear();
        e.transport.position = 6 * second + second / 5;
        assert_eq!(e.execute("markers.previous", &json!({})).unwrap()["at"].as_i64(), Some(6 * second - second / 5));

        // Return to Zero just before counts: the next marker is the first one.
        e.transport_requests.clear();
        e.transport.position = 9 * second;
        e.execute("transport.rtz", &json!({})).unwrap();
        assert_eq!(e.execute("markers.next", &json!({})).unwrap()["at"].as_i64(), Some(2 * second));

        // A Stop just before stays a stop.
        e.transport_requests.clear();
        e.execute("transport.stop", &json!({})).unwrap();
        e.execute("markers.next", &json!({})).unwrap();
        assert!(matches!(e.transport_requests.last(), Some(crate::TransportRequest::Cue(_))), "{:?}", e.transport_requests);

        // A take isn't moved, nor one about to start.
        e.transport_requests.clear();
        e.transport.recording = true;
        assert!(e.execute("markers.next", &json!({})).is_err());
        e.transport.recording = false;
        e.transport_requests.push(crate::TransportRequest::Record(Default::default()));
        assert!(e.execute("markers.next", &json!({})).is_err());
        e.transport_requests.clear();

        // Stopped, they count from the edit cursor as before, however close the marker is.
        e.transport.playing = false;
        e.session_mut().edit.selection = soundcraft_time::Range::point(6 * second + 1);
        assert_eq!(e.execute("markers.previous", &json!({})).unwrap()["at"].as_i64(), Some(6 * second));
    }

    fn marker(e: &crate::Engine, r: &serde_json::Value) -> soundcraft_model::MemoryLocation {
        e.session().markers.iter().find(|m| Some(m.id.0) == r["id"].as_u64()).cloned().expect("marker")
    }

    /// `markers.add` takes the dialog's other fields, so a new location is one undo step; a
    /// number another location has is refused and adds nothing.
    #[test]
    fn markers_add_sets_number_comments_and_color_in_one_step() {
        let mut e = crate::Engine::default();
        let r = e.execute("markers.add", &json!({"name": "Verse", "at": 1000, "number": 7, "comments": "soft", "color": [10, 20, 30]})).unwrap();
        let m = marker(&e, &r);
        assert_eq!((m.number, m.comments.as_str(), m.color), (7, "soft", Some([10, 20, 30])));
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().markers.is_empty(), "one undo removes the whole new location");
        e.execute("edit.redo", &json!({})).unwrap();
        for bad in [json!(7), json!(0), json!(-1), json!("8")] {
            assert!(e.execute("markers.add", &json!({"name": "Dup", "number": bad})).is_err(), "{bad}");
        }
        assert_eq!(e.session().markers.len(), 1);
    }

    /// `markers.edit` changes the kind and range: a marker becomes a selection with its own end, a
    /// selection made a marker becomes a point, and an end before the start is refused.
    #[test]
    fn markers_edit_changes_kind_and_range() {
        let mut e = crate::Engine::default();
        let r = e.execute("markers.add", &json!({"name": "A", "at": 1000})).unwrap();
        let id = r["id"].clone();
        e.execute("markers.edit", &json!({"id": id, "kind": "selection", "start": 2000, "end": 5000})).unwrap();
        let m = marker(&e, &r);
        assert_eq!((m.kind, m.start, m.end), (soundcraft_model::MarkerKind::Selection, 2000, 5000));
        assert!(e.execute("markers.edit", &json!({"id": id, "end": 1000})).is_err());
        assert_eq!(marker(&e, &r), m, "a refused edit changes nothing");
        e.execute("markers.edit", &json!({"id": id, "kind": "marker"})).unwrap();
        let m = marker(&e, &r);
        assert_eq!(m.kind, soundcraft_model::MarkerKind::Marker);
        assert_eq!(m.end, m.start, "a marker is a point");
    }

    /// Moving a point marker or a view-only location without naming its kind keeps it a point.
    #[test]
    fn markers_edit_keeps_points_as_points_without_kind() {
        let mut e = crate::Engine::default();
        for kind in ["marker", "none"] {
            let r = e.execute("markers.add", &json!({"name": kind, "kind": kind, "at": 1000})).unwrap();
            e.execute("markers.edit", &json!({"id": r["id"], "start": 500})).unwrap();
            let m = marker(&e, &r);
            assert_eq!((m.start, m.end), (500, 500), "{kind} moved back stays a point");
            e.execute("markers.edit", &json!({"id": r["id"], "end": 4000})).unwrap();
            let m = marker(&e, &r);
            assert_eq!(m.end, m.start, "{kind} given an end stays a point");
        }
    }

    /// `markers.edit` moves a location to another marker ruler; one outside 1..=5 is refused.
    #[test]
    fn markers_edit_moves_to_another_ruler() {
        let mut e = crate::Engine::default();
        let r = e.execute("markers.add", &json!({"name": "A", "at": 1000})).unwrap();
        e.execute("markers.edit", &json!({"id": r["id"], "ruler": 3})).unwrap();
        assert_eq!(marker(&e, &r).ruler, 3);
        for bad in [json!(0), json!(6), json!("2")] {
            assert!(e.execute("markers.edit", &json!({"id": r["id"], "ruler": bad})).is_err(), "{bad}");
        }
        assert_eq!(marker(&e, &r).ruler, 3);
    }

    /// `markers.edit` renumbers with `renumber`, keeping its own number allowed and another's refused.
    #[test]
    fn markers_edit_renumbers_without_duplicates() {
        let mut e = crate::Engine::default();
        let a = e.execute("markers.add", &json!({"name": "A", "at": 1000})).unwrap();
        let b = e.execute("markers.add", &json!({"name": "B", "at": 2000})).unwrap();
        assert!(e.execute("markers.edit", &json!({"id": a["id"], "renumber": b["number"]})).is_err());
        e.execute("markers.edit", &json!({"id": a["id"], "renumber": a["number"]})).unwrap();
        e.execute("markers.edit", &json!({"id": a["id"], "renumber": 9})).unwrap();
        assert_eq!(marker(&e, &a).number, 9);
        assert_ne!(marker(&e, &b).number, 9);
    }

    /// A ranged marker made programmatically keeps its range on a rename, and keeps its length when
    /// moved with `at`; naming its kind makes it a point.
    #[test]
    fn markers_edit_keeps_a_ranged_markers_range_until_its_kind_is_named() {
        let mut e = crate::Engine::default();
        let r = e.execute("markers.add", &json!({"name": "Long", "start": 1000, "end": 5000})).unwrap();
        assert_eq!(marker(&e, &r).kind, soundcraft_model::MarkerKind::Marker);
        e.execute("markers.edit", &json!({"id": r["id"], "rename": "Longer", "comments": "x", "renumber": 3, "ruler": 2})).unwrap();
        let m = marker(&e, &r);
        assert_eq!((m.start, m.end), (1000, 5000), "a rename keeps the range");
        e.execute("markers.edit", &json!({"id": r["id"], "at": 2000})).unwrap();
        let m = marker(&e, &r);
        assert_eq!(m.end - m.start, 4000, "a move keeps the length");
        e.execute("markers.edit", &json!({"id": r["id"], "kind": "marker"})).unwrap();
        let m = marker(&e, &r);
        assert_eq!(m.end, m.start);
    }

    /// With a location numbered `u32::MAX`, `markers.add` without a number still gives a number no
    /// other location has (the model's own counter saturates there).
    #[test]
    fn markers_add_after_the_highest_number_gives_a_free_one() {
        let mut e = crate::Engine::default();
        let top = e.execute("markers.add", &json!({"name": "Top", "at": 1000, "number": u32::MAX})).unwrap();
        let next = e.execute("markers.add", &json!({"name": "Next", "at": 2000})).unwrap();
        let again = e.execute("markers.add", &json!({"name": "Again", "at": 3000})).unwrap();
        let numbers = [marker(&e, &top).number, marker(&e, &next).number, marker(&e, &again).number];
        assert_eq!(numbers[0], u32::MAX);
        assert!(numbers[0] != numbers[1] && numbers[1] != numbers[2] && numbers[0] != numbers[2], "{numbers:?}");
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
        // A faster tempo can round the doubled end onto the note or make a tick too short to
        // hold the original sample offset. At 44.1 kHz even a constant tempo has unequal ticks.
        for (rate, bpm, faster, tick, extra) in [
            (super::SampleRate::HZ_48000, 120.0, None, 3840, 1),
            (super::SampleRate::HZ_48000, 60.0, Some(300.0), 3840, 2),
            (super::SampleRate::HZ_48000, 60.0, Some(300.0), 3840, 30),
            (super::SampleRate::HZ_44100, 100.0, None, 3844, 27),
            (super::SampleRate::new(8_000).unwrap(), 60.0, Some(1000.0), 3840, 1),
        ] {
            let (mut e, id) = one_bar_clip(&[(60, tick, 120)]);
            let s = e.session_mut();
            s.sample_rate = rate;
            s.tempo.set_tempo(0, bpm).unwrap();
            if let Some(bpm) = faster {
                s.tempo.set_tempo(5760, bpm).unwrap();
            }
            let end = s.tempo.tick_to_samples(tick, rate) + extra;
            s.find_clip_mut(id).unwrap().trim_end_to(end);
            let before = clip(&e, id);
            let p = json!({"clips": [id.0]});
            let result = e.execute("event.double_length", &p).unwrap();
            let (s, c) = (e.session(), clip(&e, id));
            let on = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(c.start, rate) + sequence(&c).notes[0].start, rate);
            assert!(on < c.end(), "the doubled note starts at {on}, where the clip has ended at {}", c.end());
            assert_eq!(result["past_end"], 0, "the doubled note plays");
            assert_eq!(super::notes_past_end(s, id), 0);
            e.execute("event.halve_length", &p).unwrap();
            assert_eq!(clip(&e, id), before, "halving restores the end at {end} with {extra} samples after tick {tick}");
        }
    }

    #[test]
    fn doubling_a_clip_that_ends_between_ticks_across_a_faster_tempo_keeps_its_last_note_and_halving_restores_it() {
        // 60 BPM up to tick 5760, then 300 BPM: a sample is 0.02 ticks at the first tempo and 0.1 at the second.
        // The clip ends a sample after tick 3840, and doubling takes that end into the faster tempo.
        let (mut e, id) = one_bar_clip(&[(60, 3840, 120)]);
        e.session_mut().tempo.set_tempo(0, 60.0).unwrap();
        e.session_mut().tempo.set_tempo(5760, 300.0).unwrap();
        let end = e.session().tempo.tick_to_samples(3840, e.session().sample_rate) + 1;
        e.session_mut().find_clip_mut(id).unwrap().trim_end_to(end);
        let before = clip(&e, id);
        e.execute("event.double_length", &json!({"clips": [id.0]})).unwrap();
        let (s, c) = (e.session(), clip(&e, id));
        let on = s.tempo.tick_to_samples(s.tempo.samples_to_ticks(c.start, s.sample_rate) + sequence(&c).notes[0].start, s.sample_rate);
        assert!(on < c.end(), "the note starts at sample {on}, where the doubled clip has ended at {}", c.end());
        assert_eq!(super::notes_past_end(s, id), 0, "the doubled note plays");
        e.execute("event.halve_length", &json!({"clips": [id.0]})).unwrap();
        assert_eq!(clip(&e, id), before, "halving gives back the sample the clip ended on");
    }

    #[test]
    fn scaled_clip_end_precision_follows_history_and_save_but_expires_after_a_trim() {
        let (mut e, id) = one_bar_clip(&[(60, 3840, 120)]);
        let s = e.session_mut();
        s.tempo.set_tempo(0, 60.0).unwrap();
        s.tempo.set_tempo(5760, 300.0).unwrap();
        let original = s.tempo.tick_to_samples(3840, s.sample_rate) + 1;
        s.find_clip_mut(id).unwrap().trim_end_to(original);
        let p = json!({"clips": [id.0]});
        e.execute("event.double_length", &p).unwrap();
        let doubled = clip(&e, id).end();

        assert!(e.undo());
        assert_eq!(clip(&e, id).end(), original);
        assert!(e.redo());
        assert_eq!(clip(&e, id).end(), doubled);
        e.execute("event.halve_length", &p).unwrap();
        assert_eq!(clip(&e, id).end(), original);
        assert!(e.undo());

        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("Fractional End.scraft");
        e.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut reopened = crate::Engine::default();
        reopened.execute("session.open", &json!({"path": path})).unwrap();
        reopened.execute("event.halve_length", &p).unwrap();
        assert_eq!(clip(&reopened, id).end(), original, "the precision survives reopening the session");

        // Returning the edge to the same sample via trim makes that sample the new source of truth.
        for end in [doubled + 1, doubled] {
            e.execute("edit.trim_clip", &json!({"clip": id.0, "end": end})).unwrap();
            assert_eq!(clip(&e, id).end(), end);
        }
        e.execute("event.halve_length", &p).unwrap();
        assert!(clip(&e, id).end() > original, "halving uses the trimmed edge instead of the earlier rounding");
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
    fn double_and_halve_length_leave_an_edit_locked_clip_alone() {
        let (mut e, id) = one_bar_clip(&[(60, 0, 480), (62, 960, 480)]);
        e.session_mut().find_clip_mut(id).unwrap().edit_locked = true;
        let before = clip(&e, id);
        let history = e.undo_history();
        for cmd in ["event.double_length", "event.halve_length"] {
            let r = e.execute(cmd, &json!({"clips": [id.0, id.0]})).unwrap();
            assert_eq!(r["skipped"], 1, "{cmd} reports the locked clip once: {r}");
            let refused = e.execute(cmd, &json!({"clip": id.0, "indices": [0, 1]})).unwrap_err();
            assert!(refused.to_string().contains("locked"), "{cmd}: {refused}");
            assert_eq!(clip(&e, id), before, "{cmd} changed the locked clip");
            assert_eq!(e.undo_history(), history, "{cmd} added an undo step");
        }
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

    /// These two were first written for the pull request's own Reverse Notes and Invert Pitches; the same-named tests
    /// above cover the versions on main. They go on running on the pull request's shorter cases.
    mod first_versions {
        use serde_json::json;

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
    }
}
