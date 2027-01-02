//! More Event menu commands: the operations windows, Move Song Start, tempo curves, MIDI
//! operations (split notes, input quantize, step input, restore/flatten performance), MIDI track
//! offsets and real-time properties, chord extraction, Beat Detective, Identify Beat and
//! Retrospective Record.
use super::{
    CommandSpec, always, bad, bool_or, clip_ids_param, f32_or, f64_or, has_range, has_selection, has_tracks, i64_or, position_param, range_param,
    str_param, track_param, tracks_param, tracks_required,
};

use super::more_util::{store_value, track_key, values_with_prefix};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_midi::Note;
use soundcraft_midi::ops::{NoteFilter, QuantizeOptions};
use soundcraft_model::{Clip, ClipContent, ClipId, MarkerKind, Session, TrackId};
use soundcraft_time::{FrameRate, GridValue, MAX_POSITION, MeterEvent, Range, SampleRate, Samples, TICKS_PER_QUARTER, TempoMap};

/// Most tempo events one curve may write.
const MAX_TEMPO_EVENTS: i64 = 10_000;

#[derive(Clone, Copy)]
enum Curve {
    Linear,
    Parabolic,
    Sigmoid,
}

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "event.time_ops_window", "Time Operations Window", ["Event", "Time Operations"], None, "{} — tempo/meter map, song start and selection for the Time Operations window", always, |e, _| Ok(time_state(e.session()))),
        cmd!(query "event.tempo_ops_window", "Tempo Operations Window", ["Event", "Tempo Operations"], None, "{}", always, |e, _| Ok(time_state(e.session()))),
        cmd!(query "event.midi_ops_window", "MIDI Operations Window", ["Event", "MIDI Operations"], None, "{} — input quantize and stored performances", always, |e, _| {
            let s = e.session();
            Ok(json!({"input_quantize": input_quantize_state(s), "performances": s.midi_originals.len(), "rtp": values_with_prefix(&s.edit, "rtp.")}))
        }),
        cmd!(
            "event.move_song_start",
            "Move Song Start...",
            ["Event", "Time Operations"],
            None,
            "{to: position} — moves the song start; clips and automation on tick-based tracks and later tempo, meter and key changes move with it; `changes_lost` says that going back took changes away",
            always,
            move_song_start
        ),
        cmd!(
            "event.tempo_linear",
            "Linear...",
            ["Event", "Tempo Operations"],
            None,
            "{start?, end?, start_bpm?, end_bpm, resolution?: '1/8'|ticks} — 960 ticks per quarter note",
            always,
            |e, p| tempo_curve(e, p, Curve::Linear, "event.tempo_linear")
        ),
        cmd!(
            "event.tempo_parabolic",
            "Parabolic...",
            ["Event", "Tempo Operations"],
            None,
            "{start?, end?, start_bpm?, end_bpm, curvature?: -1..1 (0.5), resolution?: '1/8'|ticks} — 960 ticks per quarter note",
            always,
            |e, p| tempo_curve(e, p, Curve::Parabolic, "event.tempo_parabolic")
        ),
        cmd!(
            "event.tempo_s_curve",
            "S-Curve...",
            ["Event", "Tempo Operations"],
            None,
            "{start?, end?, start_bpm?, end_bpm, resolution?: '1/8'|ticks} — 960 ticks per quarter note",
            always,
            |e, p| tempo_curve(e, p, Curve::Sigmoid, "event.tempo_s_curve")
        ),
        cmd!(
            "event.tempo_stretch",
            "Stretch...",
            ["Event", "Tempo Operations"],
            None,
            "{start?, end?, factor? | length?: new length} — scales the tempo inside the selection so it lasts `factor` times as long",
            always,
            tempo_stretch
        ),
        cmd!(
            "event.select_split_notes",
            "Select/Split Notes...",
            ["Event", "MIDI Operations"],
            None,
            "{clips?, pitch_from?: 0, pitch_to?: 127, velocity_from?: 0, velocity_to?: 127, length_from?: 0, length_to?: ticks | '1/16', '1/8t'…, invert?: false, action?: select|delete|split|copy} — the notes inside every range, or with invert, every other note. Every action returns, per clip, the indices those notes had before it ran; split moves them, and copy copies them, to a new instrument track under each source track. A bound that isn't a number (or, for length, a note value), or an invert that isn't true or false, is refused",
            has_selection,
            select_split
        ),
        cmd!(noundo "event.input_quantize", "Input Quantize...", ["Event", "MIDI Operations"], None, "{enabled?: bool, grid?: '1/16'|ticks, strength?: 0..100, swing?: 0..100} — 960 ticks per quarter note; a grid above 15360 counts as 15360", always, input_quantize),
        cmd!(
            "event.step_input",
            "Step Input...",
            ["Event", "MIDI Operations"],
            None,
            "{track?, pitch?: 60 | pitches?: [..], duration?: '1/8'|ticks, velocity?: 100, rest?: bool, advance?: true} — 960 ticks per quarter note",
            has_tracks,
            step_input
        ),
        cmd!(
            "event.restore_performance",
            "Restore Performance...",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} — returns MIDI clips to their stored original performance",
            has_selection,
            |e, p| performance(e, "event.restore_performance", p, false)
        ),
        cmd!(
            "event.flatten_performance",
            "Flatten Performance...",
            ["Event", "MIDI Operations"],
            None,
            "{clips?} — makes the current notes the performance that Restore returns to",
            has_selection,
            |e, p| performance(e, "event.flatten_performance", p, true)
        ),
        cmd!(noundo "event.midi_track_offsets", "MIDI Track Offsets", ["Event"], None, "{track?, offset?: samples|{seconds}, global?: samples|{seconds}} — sets (or lists) per-track MIDI playback offsets (each within ±10 s), for the instrument and the external MIDI output, and the global MIDI playback offset that is added to every track's (within ±10,000 samples)", always, midi_offsets),
        cmd!(noundo "event.midi_rtp", "MIDI Real-Time Properties", ["Event"], None, "{tracks?, velocity?: ±127, transpose?: ±127, duration?: % (100), delay?: ticks, clear?: bool} — 960 ticks per quarter note", always, midi_rtp),
        cmd!(
            "event.extract_chords",
            "Extract Chords from Selection",
            ["Event"],
            None,
            "{tracks?, start?, end?} — names the chord in each bar and adds it as a marker on Markers 2",
            has_range,
            extract_chords
        ),
        cmd!(
            "event.beat_detective",
            "Beat Analysis",
            ["Event"],
            None,
            "{tracks?, start?, end?, sensitivity?: 0.5, subdivision?: \"1/4\" (\"1/8.\" dotted, \"1/8t\" triplet) keeps the hit nearest each such line of the session's tempo, separate?: false, set_tempo?: false}",
            has_range,
            beat_detective
        ),
        cmd!(
            "event.beat_detective_apply",
            "Apply Beat Analysis",
            [],
            None,
            "{tracks?, start?, end?, sensitivity?: 0.5, subdivision?: note value, separate?: false, set_tempo?: false, separation_points?: [sample], preview_context?: object, preview_set_tempo?: false} — Analyze without either apply flag and echo the returned preview_context unchanged with edited cuts. With `preview_set_tempo: true` (analysis only, refused with separate or set_tempo) a subdivision's lines follow the detected tempo that Set Tempo would apply, and the session is left unchanged. It binds the running host, session revision, resolved tracks, sample range, sensitivity, subdivision and whether its lines follow the detected tempo (`preview_set_tempo` at analysis, `set_tempo` when applying). Refuses more than 2000 cuts; tempo still comes from detection.",
            has_range,
            beat_detective_apply
        ),
        cmd!(
            "event.identify_beat",
            "Identify Beat...",
            ["Event"],
            Some("Cmd+I"),
            "{start?, end?, bars?: 1, beats?: 0, numerator?, denominator?} — sets the tempo so the selection lasts that many bars; with only a cursor, so the time from the previous tempo change (or sample 0) to the cursor does; a span that would cross a later tempo change is rejected; a meter writes a meter event on the bar where that span starts first, with an omitted half kept from the meter there",
            always,
            identify_beat
        ),
        cmd!(
            "event.retrospective_record",
            "Retrospective Record",
            ["Event"],
            Some("Alt+Shift+Z"),
            "{track?, notes?: [{pitch, start?: position | start_ticks?, length_ticks?: 240, velocity?: 100}]} — turns MIDI into a clip (input quantize applies); 960 ticks per quarter note. In the app, without `notes`: what was played on the MIDI inputs during the last playback (not recording), on the record-enabled and input-monitored MIDI and instrument tracks (else `track` or the first selected one), where it was heard, in a clip from play start to Stop; nothing played while stopped is kept. Headless without `notes`: {recorded: 0}",
            always,
            retro_record
        ),
    ]
}

fn time_state(s: &Session) -> Value {
    json!({
        "tempos": s.tempo.tempos(),
        "meters": s.tempo.meters(),
        "song_start": s.edit.value("song.start", 0.0),
        "selection": s.edit.selection,
        "sample_rate": s.sample_rate.hz(),
    })
}

/// The note values a length can be given as, longest first, with their ticks.
const NOTE_VALUES: [(&str, i64); 10] = [
    ("1/1", TICKS_PER_QUARTER * 4),
    ("1/2", TICKS_PER_QUARTER * 2),
    ("1/4", TICKS_PER_QUARTER),
    ("1/4t", TICKS_PER_QUARTER * 2 / 3),
    ("1/8", TICKS_PER_QUARTER / 2),
    ("1/8t", TICKS_PER_QUARTER / 3),
    ("1/16", TICKS_PER_QUARTER / 4),
    ("1/16t", TICKS_PER_QUARTER / 6),
    ("1/32", TICKS_PER_QUARTER / 8),
    ("1/64", TICKS_PER_QUARTER / 16),
];

/// Ticks in a note value: '1/16', '1/8t', 'bar' and so on.
pub fn note_value_ticks(s: &str) -> Option<i64> {
    let s = match s.trim() {
        "1" | "bar" => "1/1",
        s => s,
    };
    NOTE_VALUES.iter().find(|(name, _)| *name == s).map(|(_, ticks)| *ticks)
}

/// The note value that is exactly `ticks` long, as `note_value_ticks` reads it: "1/4" for 960.
pub fn note_value_name(ticks: i64) -> Option<&'static str> {
    NOTE_VALUES.iter().find(|(_, t)| *t == ticks).map(|(name, _)| *name)
}

/// Duration in ticks from a note-value string or a number of ticks.
fn note_ticks(v: Option<&Value>, default: i64) -> i64 {
    match v {
        Some(Value::Number(n)) => n.as_i64().unwrap_or(default).clamp(1, TICKS_PER_QUARTER * 64),
        Some(Value::String(s)) => note_value_ticks(s).unwrap_or(default),
        _ => default,
    }
}

fn move_song_start(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.move_song_start";
    let to = position_param(e, id, p, "to")?.ok_or_else(|| bad(id, "`to` required"))?.max(0);
    let s = e.session_mut();
    let from = s.edit.value("song.start", 0.0).max(0.0) as Samples;
    let delta = to - from;
    if delta == 0 {
        return Ok(json!({"song_start": to, "moved": 0, "changes_lost": false}));
    }
    // Going back takes this much time away at the start of the timeline. A clip in it has nowhere to go.
    let removed = (-delta).max(0);
    let on_ticks = |tr: &soundcraft_model::Track| tr.ticks_timebase;
    let clips = s.tracks.iter().filter(|t| on_ticks(t)).flat_map(|t| t.playlists.iter().map(move |pl| (t, pl)));
    let first = clips.flat_map(|(t, pl)| pl.clips.iter().map(move |c| (c.start, t, pl))).min_by_key(|(start, ..)| *start);
    if let Some((_, track, pl)) = first.filter(|(start, ..)| removed > 0 && *start < removed) {
        // The clip can be out of sight, on a hidden track or another playlist.
        let on = if track.playlist().is_some_and(|active| std::ptr::eq(active, pl)) { String::new() } else { format!(", playlist {}", pl.name) };
        let why = format!("a clip on {}{on} would start before the beginning of the timeline: move it later first", track.name);
        return Err(bad(id, why));
    }
    let lost = changes_before(s, removed);
    // The tempo, meter and key changes keep their place in the song, as with Insert Time and Cut Time.
    super::event::move_tempo_and_meter(s, 0, removed, removed + delta).map_err(|err| bad(id, err.to_string()))?;
    let key_at_start = s.key_signatures.iter().filter(|(at, _)| *at <= removed).max_by_key(|(at, _)| *at).cloned();
    s.key_signatures.retain(|(at, _)| *at > removed);
    for (at, _) in &mut s.key_signatures {
        *at = at.saturating_add(delta);
    }
    if let Some((_, key)) = key_at_start {
        s.key_signatures.insert(0, (0, key));
    }
    let mut moved = 0;
    for tr in s.tracks.iter_mut().filter(|t| on_ticks(t)) {
        let active = tr.active_playlist;
        for (i, pl) in tr.playlists.iter_mut().enumerate() {
            for c in &mut pl.clips {
                c.start = c.start.saturating_add(delta);
                moved += usize::from(i == active);
            }
            pl.sort();
        }
        for lane in &mut tr.automation {
            // What was set in the time that goes still holds where the song now starts.
            if lane.points.iter().any(|p| p.at < removed) {
                let held = lane.value_at(removed, 0.0);
                lane.clear_range(Samples::MIN, removed);
                lane.set_point(removed, held);
            }
            lane.shift_from(removed, delta);
        }
    }
    s.edit.values.insert("song.start".into(), to as f64);
    Ok(json!({"song_start": to, "moved": moved, "changes_lost": lost}))
}

/// Whether the tempo, meter, key or an automation lane of a tick-based track changes within the
/// first `end` samples, so taking that time away loses more than what holds at `end` anyway.
fn changes_before(s: &Session, end: Samples) -> bool {
    if end <= 0 {
        return false;
    }
    let tick = s.tempo.samples_to_ticks(end, s.sample_rate);
    let (bpm, meter) = (s.tempo.tempo_at_tick(tick), s.tempo.meter_at_tick(tick));
    let key = |at: Samples| s.key_signatures.iter().filter(|(k, _)| *k <= at).max_by_key(|(k, _)| *k).map(|(_, key)| key);
    let mut lanes = s.tracks.iter().filter(|t| t.ticks_timebase).flat_map(|t| &t.automation);
    s.tempo.tempos().iter().any(|t| t.tick < tick && t.bpm != bpm)
        || s.tempo.meters().iter().any(|m| m.tick < tick && (m.numerator, m.denominator) != (meter.numerator, meter.denominator))
        || s.key_signatures.iter().any(|(at, k)| *at < end && Some(k) != key(end))
        || lanes.any(|l| l.points.iter().any(|p| p.at < end && p.value != l.value_at(end, 0.0)))
}

fn selection_ticks(e: &Engine, p: &Value, id: &str) -> Result<(Range, i64, i64)> {
    let r = range_param(e, id, p)?;
    if r.is_empty() {
        return Err(bad(id, "select a range on the timeline"));
    }
    let s = e.session();
    let t0 = s.tempo.samples_to_ticks(r.start, s.sample_rate);
    let t1 = s.tempo.samples_to_ticks(r.end, s.sample_rate);
    if t1 <= t0 {
        return Err(bad(id, "the selection is too short"));
    }
    Ok((r, t0, t1))
}

fn tempo_curve(e: &mut Engine, p: &Value, curve: Curve, id: &str) -> Result<Value> {
    let (_, t0, t1) = selection_ticks(e, p, id)?;
    let res = note_ticks(p.get("resolution"), TICKS_PER_QUARTER / 2);
    if (t1 - t0) / res > MAX_TEMPO_EVENTS {
        return Err(bad(id, "too many tempo events: use a coarser resolution"));
    }
    let s = e.session_mut();
    let a = f64_or(p, "start_bpm", s.tempo.tempo_at_tick(t0));
    let b = p.get("end_bpm").and_then(Value::as_f64).filter(|v| v.is_finite()).ok_or_else(|| bad(id, "`end_bpm` required"))?;
    let curvature = f64_or(p, "curvature", 0.5).clamp(-1.0, 1.0);
    let after = s.tempo.tempo_at_tick(t1);
    let had_end = s.tempo.tempos().iter().any(|x| x.tick == t1);
    let inside: Vec<i64> = s.tempo.tempos().iter().map(|x| x.tick).filter(|t| *t > t0 && *t < t1).collect();
    for t in inside {
        s.tempo.remove_tempo(t);
    }
    let mut n = 0;
    let mut tick = t0;
    while tick < t1 {
        let f = (tick - t0) as f64 / (t1 - t0) as f64;
        let g = match curve {
            Curve::Linear => f,
            Curve::Parabolic => f.powf(2f64.powf(curvature * 2.0)),
            Curve::Sigmoid => 0.5 - 0.5 * (f * std::f64::consts::PI).cos(),
        };
        s.tempo.set_tempo(tick, a + (b - a) * g).map_err(|err| bad(id, err.to_string()))?;
        n += 1;
        tick += res;
    }
    if !had_end {
        s.tempo.set_tempo(t1, after).map_err(|err| bad(id, err.to_string()))?;
    }
    Ok(json!({"events": n, "start_tick": t0, "end_tick": t1}))
}

fn tempo_stretch(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.tempo_stretch";
    // Here `length` is the new length of the selection, not part of the range.
    let mut range_params = p.clone();
    if let Some(m) = range_params.as_object_mut() {
        m.remove("length");
    }
    let (r, t0, t1) = selection_ticks(e, &range_params, id)?;
    let factor = match super::sample_amount_param(e, id, p, "length")? {
        Some(l) if l > 0 => l as f64 / r.len() as f64,
        _ => f64_or(p, "factor", f64::NAN),
    };
    if !factor.is_finite() || !(0.05..=20.0).contains(&factor) {
        return Err(bad(id, "give `factor` (0.05..20) or a new `length`"));
    }
    let events = change_tempos(e.session_mut(), id, t0, t1, |bpm| bpm / factor)?;
    Ok(json!({"factor": factor, "events": events}))
}

/// Multiplies the tempos inside the range by `factor`, or all of the session's when none is given and nothing is
/// selected. An empty range that was given is refused, as by the other curves.
pub(super) fn tempo_scale(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.tempo_scale";
    let factor = f64_or(p, "factor", 1.0);
    // As in `range_param`, only a null `start` is left out.
    let given = p.get("start").is_some_and(|v| !v.is_null()) || p.get("end").is_some() || p.get("length").is_some();
    if !given && e.session().edit.selection.is_empty() {
        e.session_mut().tempo.scale_tempos(factor).map_err(|err| bad(id, err.to_string()))?;
    } else {
        let (_, t0, t1) = selection_ticks(e, p, id)?;
        change_tempos(e.session_mut(), id, t0, t1, |bpm| bpm * factor)?;
    }
    Ok(json!({}))
}

/// Sets each tempo from `t0` up to `t1` to what `new` makes of it, and returns how many there are. From `t1` on,
/// the tempo stays as it was.
fn change_tempos(s: &mut Session, id: &str, t0: i64, t1: i64, new: impl Fn(f64) -> f64) -> Result<usize> {
    // The first tempo is at tick 0, and `set_tempo` puts an earlier one there: behind the range.
    if t1 <= 0 {
        return Err(bad(id, "the selection is before the start of the session"));
    }
    let after = s.tempo.tempo_at_tick(t1);
    let had_end = s.tempo.tempos().iter().any(|x| x.tick == t1);
    let mut events: Vec<(i64, f64)> = s.tempo.tempos().iter().filter(|x| x.tick > t0 && x.tick < t1).map(|x| (x.tick, x.bpm)).collect();
    events.push((t0, s.tempo.tempo_at_tick(t0)));
    for (tick, bpm) in &events {
        s.tempo.set_tempo(*tick, new(*bpm)).map_err(|err| bad(id, err.to_string()))?;
    }
    if !had_end {
        s.tempo.set_tempo(t1, after).map_err(|err| bad(id, err.to_string()))?;
    }
    Ok(events.len())
}

fn midi_clip_ids(e: &Engine, cmd: &str, p: &Value) -> Result<Vec<(TrackId, ClipId)>> {
    let s = e.session();
    let ids = clip_ids_param(e, cmd, p)?;
    Ok(ids
        .into_iter()
        .filter_map(|id| s.find_clip(id).filter(|(_, c)| matches!(c.content, ClipContent::Midi { .. })).map(|(t, _)| (t, id)))
        .collect())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SplitAction {
    Select,
    Delete,
    Split,
    Copy,
}

/// A number, rounded to a whole one.
fn whole(v: &Value) -> Option<i64> {
    v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f.round() as i64))
}

/// The Select/Split Notes bound under `key`, read by `read`; `None` when it is absent or null. A
/// value it can't read is an error, not a default: a wrong bound would pick the wrong notes, and
/// delete or move them.
fn bound(p: &Value, key: &str, id: &str, read: impl Fn(&Value) -> Option<i64>, what: &str) -> Result<Option<i64>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => read(v).map(Some).ok_or_else(|| bad(id, format!("`{key}` must be {what}"))),
    }
}

fn note_filter(p: &Value, id: &str) -> Result<NoteFilter> {
    let byte = |key: &str, d: u8| -> Result<u8> { Ok(bound(p, key, id, whole, "a number")?.map_or(d, |v| v.clamp(0, 127) as u8)) };
    let length = |key: &str, d: i64| -> Result<i64> {
        let ticks = |v: &Value| whole(v).or_else(|| note_value_ticks(v.as_str()?));
        Ok(bound(p, key, id, ticks, "ticks or a note value such as '1/16'")?.map_or(d, |t| t.max(0)))
    };
    Ok(NoteFilter {
        pitch: (byte("pitch_from", 0)?, byte("pitch_to", 127)?),
        velocity: (byte("velocity_from", 0)?, byte("velocity_to", 127)?),
        length: (length("length_from", 0)?, length("length_to", i64::MAX)?),
        // Read wrongly, it would pick the very notes the caller meant to keep.
        invert: match p.get("invert") {
            None | Some(Value::Null) => false,
            Some(v) => v.as_bool().ok_or_else(|| bad(id, "`invert` must be true or false"))?,
        },
    })
}

const SELECT_SPLIT: &str = "event.select_split_notes";

/// The indices of the notes `filter` picks, in order.
fn picked(notes: &[Note], filter: &NoteFilter) -> Vec<usize> {
    notes.iter().enumerate().filter(|(_, n)| filter.matches(n)).map(|(i, _)| i).collect()
}

/// The notes of `clip` that `event.select_split_notes` with `p` picks, by index, without running
/// it: what its select action returns for that clip. `p`'s `clips` and `action` are ignored. The
/// MIDI Editor's preview uses this, so it shows what the command does.
pub fn select_split_preview(s: &Session, clip: ClipId, p: &Value) -> Result<Vec<usize>> {
    let filter = note_filter(p, SELECT_SPLIT)?;
    match s.find_clip(clip).map(|(_, c)| &c.content) {
        Some(ClipContent::Midi { sequence }) => Ok(picked(&sequence.notes, &filter)),
        _ => Err(bad(SELECT_SPLIT, "not a MIDI clip")),
    }
}

fn select_split(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = SELECT_SPLIT;
    let filter = note_filter(p, id)?;
    let action = match str_param(p, "action") {
        None | Some("select") => SplitAction::Select,
        Some("delete") => SplitAction::Delete,
        Some("split") => SplitAction::Split,
        Some("copy") => SplitAction::Copy,
        Some(a) => return Err(bad(id, format!("unknown action `{a}`"))),
    };
    let clips = midi_clip_ids(e, id, p)?;
    if clips.is_empty() {
        return Err(bad(id, "select MIDI clips"));
    }
    // Find the notes before changing anything: Select, and any action that matches nothing,
    // leave the session as it was, so they add no undo step.
    let s = e.session();
    let mut found: Vec<Value> = Vec::new();
    let mut matched = 0;
    for (_, cid) in &clips {
        let Some((_, c)) = s.find_clip(*cid) else { continue };
        let ClipContent::Midi { sequence } = &c.content else { continue };
        let indices = picked(&sequence.notes, &filter);
        matched += indices.len();
        found.push(json!({"clip": cid, "indices": indices}));
    }
    // Every reply keeps `split` and `tracks`, which scripts read.
    let split = action == SplitAction::Split;
    if action == SplitAction::Select {
        return Ok(json!({"matched": matched, "action": "select", "split": split, "clips": found, "tracks": []}));
    }
    let name = match action {
        SplitAction::Delete => "delete",
        SplitAction::Copy => "copy",
        _ => "split",
    };
    if matched == 0 {
        return Ok(json!({"matched": 0, "action": name, "split": split, "clips": found, "tracks": []}));
    }
    let s = e.session_mut();
    let mut new_tracks: std::collections::BTreeMap<u64, TrackId> = Default::default();
    for (t, cid) in clips {
        let Some(c) = s.find_clip(cid).map(|(_, c)| c.clone()) else { continue };
        let ClipContent::Midi { sequence } = &c.content else { continue };
        let (hit, rest) = soundcraft_midi::ops::split_notes_by(&sequence.notes, &filter);
        if hit.is_empty() {
            continue;
        }
        if action != SplitAction::Copy
            && let Some(cl) = s.find_clip_mut(cid)
            && let ClipContent::Midi { sequence } = &mut cl.content
        {
            sequence.notes = rest;
        }
        if action == SplitAction::Delete {
            continue;
        }
        let nt = match new_tracks.get(&t.0) {
            Some(x) => *x,
            None => {
                let nt = super::midi::new_note_track(s, t, if action == SplitAction::Copy { "Copy" } else { "Split" });
                new_tracks.insert(t.0, nt);
                nt
            }
        };
        super::midi::place_notes(s, nt, &c, hit);
    }
    Ok(json!({"matched": matched, "action": name, "split": split, "clips": found, "tracks": new_tracks.values().collect::<Vec<_>>()}))
}

fn input_quantize_state(s: &Session) -> Value {
    json!({
        "enabled": s.edit.flag("midi.input_quantize"),
        "grid_ticks": quantize_opts(s).grid_ticks as f64,
        "strength": s.edit.value("midi.input_quantize.strength", 100.0),
        "swing": s.edit.value("midi.input_quantize.swing", 0.0),
    })
}

fn input_quantize(e: &mut Engine, p: &Value) -> Result<Value> {
    let s = e.session_mut();
    if let Some(on) = p.get("enabled").and_then(Value::as_bool) {
        s.edit.set_flag("midi.input_quantize", on);
    }
    if p.get("grid").is_some() {
        let g = note_ticks(p.get("grid"), TICKS_PER_QUARTER / 4);
        s.edit.values.insert("midi.input_quantize.grid_ticks".into(), g as f64);
    }
    store_value(&mut s.edit, p, "strength", "midi.input_quantize.strength", 0.0, 100.0);
    store_value(&mut s.edit, p, "swing", "midi.input_quantize.swing", 0.0, 100.0);
    Ok(input_quantize_state(s))
}

fn quantize_opts(s: &Session) -> QuantizeOptions {
    QuantizeOptions {
        grid_ticks: (s.edit.value("midi.input_quantize.grid_ticks", (TICKS_PER_QUARTER / 4) as f64) as i64).clamp(1, TICKS_PER_QUARTER * 16),
        strength: (s.edit.value("midi.input_quantize.strength", 100.0) / 100.0).clamp(0.0, 1.0) as f32,
        swing: (s.edit.value("midi.input_quantize.swing", 0.0) / 100.0).clamp(0.0, 1.0) as f32,
        ..QuantizeOptions::default()
    }
}

/// How Input Quantize treats recorded notes, when it is on.
pub(crate) fn input_quantize_options(s: &Session) -> Option<QuantizeOptions> {
    s.edit.flag("midi.input_quantize").then(|| quantize_opts(s))
}

pub(super) fn midi_target(e: &Engine, p: &Value, id: &str) -> Result<TrackId> {
    if let Some(t) = track_param(e, id, p, "track")? {
        return if e.session().track(t).is_some_and(|x| x.kind.is_midi()) {
            Ok(t)
        } else {
            Err(bad(id, "`track` is not a MIDI or instrument track"))
        };
    }
    let s = e.session();
    s.edit
        .selected_tracks
        .iter()
        .copied()
        .find(|t| s.track(*t).is_some_and(|x| x.kind.is_midi()))
        .ok_or_else(|| bad(id, "select a MIDI or instrument track"))
}

fn step_input(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.step_input";
    let t = midi_target(e, p, id)?;
    let dur = note_ticks(p.get("duration"), TICKS_PER_QUARTER / 2);
    let vel = i64_or(p, "velocity", 100).clamp(1, 127) as u8;
    let rest = bool_or(p, "rest", false);
    let pitches: Vec<u8> = match p.get("pitches").and_then(Value::as_array) {
        Some(a) => a.iter().filter_map(Value::as_i64).map(|x| x.clamp(0, 127) as u8).take(16).collect(),
        None => vec![i64_or(p, "pitch", 60).clamp(0, 127) as u8],
    };
    let s = e.session_mut();
    let sr = s.sample_rate;
    let at = s.edit.selection.start.max(0);
    let tick = s.tempo.samples_to_ticks(at, sr);
    let end_tick = tick.saturating_add(dur);
    let end = s.tempo.tick_to_samples(end_tick, sr);
    // Continue the clip under (or ending at) the insertion point, else start a new one.
    let host = s.track(t).and_then(|tr| {
        let mut midi = tr.clips().iter().filter(|c| matches!(c.content, ClipContent::Midi { .. }));
        // A clip starting at `at` wins over one that merely ends there.
        midi.clone().find(|c| c.range().contains(at)).or_else(|| midi.find(|c| c.end() == at)).map(|c| c.id)
    });
    // The step's clip ends here at the latest: the one behind it stays whole.
    let next_start = s.track(t).and_then(|tr| tr.clips().iter().filter(|c| c.start > at && Some(c.id) != host).map(|c| c.start).min());
    let clip_end = end.min(next_start.unwrap_or(Samples::MAX));
    let host = match host {
        Some(h) => h,
        None => {
            let cid = s.new_clip_id();
            let name = s.track(t).map(|x| x.name.clone()).unwrap_or_default();
            crate::edit::place_clip(s, t, Clip::midi(cid, name, at, (clip_end - at).max(1), soundcraft_midi::Sequence::default()));
            cid
        }
    };
    let tempo = s.tempo.clone();
    let mut added = 0;
    if let Some(c) = s.find_clip_mut(host) {
        let base = tempo.samples_to_ticks(c.start, sr);
        if let ClipContent::Midi { sequence } = &mut c.content {
            if !rest {
                for pitch in &pitches {
                    sequence.notes.push(Note { pitch: *pitch, velocity: vel, release_velocity: 64, channel: 0, start: tick - base, length: dur });
                    added += 1;
                }
            }
            super::midi::sort_tracked(sequence);
        }
        if end > c.end() {
            c.trim_end_to(clip_end);
        }
    }
    if bool_or(p, "advance", true) {
        s.edit.selection = Range::point(end);
    }
    Ok(json!({"clip": host, "notes": added, "next": end}))
}

fn performance(e: &mut Engine, cmd: &str, p: &Value, flatten: bool) -> Result<Value> {
    let clips = midi_clip_ids(e, cmd, p)?;
    let s = e.session_mut();
    let mut n = 0;
    for (_, cid) in clips {
        if flatten {
            if let Some(ClipContent::Midi { sequence }) = s.find_clip(cid).map(|(_, c)| c.content.clone()) {
                s.midi_originals.insert(cid.0, sequence);
                n += 1;
            }
        } else if let Some(orig) = s.midi_originals.get(&cid.0).map(crate::edit::performance_in_clip)
            && let Some(c) = s.find_clip_mut(cid)
            && let ClipContent::Midi { sequence } = &mut c.content
            && *sequence != orig
        {
            *sequence = orig;
            n += 1;
        }
    }
    Ok(json!({"clips": n}))
}

/// A MIDI track offset stays within this many seconds either way.
pub const MIDI_OFFSET_SECONDS: f64 = 10.0;

fn midi_offsets(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.midi_track_offsets";
    let t = track_param(e, id, p, "track")?;
    let off = super::sample_amount_param(e, id, p, "offset")?;
    let global = super::sample_amount_param(e, id, p, "global")?;
    let s = e.session_mut();
    let lim = s.sample_rate.samples(MIDI_OFFSET_SECONDS);
    if let (Some(t), Some(o)) = (t, off) {
        s.edit.values.insert(format!("midi.offset.{}", t.0), o.clamp(-lim, lim) as f64);
    }
    if let Some(g) = global {
        let glim = soundcraft_mix::GLOBAL_MIDI_OFFSET_LIMIT;
        s.edit.values.insert(soundcraft_mix::GLOBAL_MIDI_OFFSET.to_string(), g.clamp(-glim, glim) as f64);
    }
    let all: Vec<Value> = s
        .tracks
        .iter()
        .filter(|tr| tr.kind.is_midi())
        .map(|tr| json!({"track": tr.id, "name": tr.name, "offset": s.edit.value(&format!("midi.offset.{}", tr.id.0), 0.0)}))
        .collect();
    Ok(json!({"offsets": all, "global": s.edit.value(soundcraft_mix::GLOBAL_MIDI_OFFSET, 0.0)}))
}

fn midi_rtp(e: &mut Engine, p: &Value) -> Result<Value> {
    let tracks = tracks_param(e, "event.midi_rtp", p)?;
    let s = e.session_mut();
    let clear = bool_or(p, "clear", false);
    for t in &tracks {
        if clear {
            let pre = format!("rtp.{}.", t.0);
            s.edit.values.retain(|k, _| !k.starts_with(&pre));
            continue;
        }
        store_value(&mut s.edit, p, "velocity", &track_key("rtp", *t, "velocity"), -127.0, 127.0);
        store_value(&mut s.edit, p, "transpose", &track_key("rtp", *t, "transpose"), -127.0, 127.0);
        store_value(&mut s.edit, p, "duration", &track_key("rtp", *t, "duration"), 1.0, 1000.0);
        store_value(&mut s.edit, p, "delay", &track_key("rtp", *t, "delay"), -1e7, 1e7);
    }
    Ok(json!({"rtp": values_with_prefix(&s.edit, "rtp.")}))
}

const NOTE_NAMES: [&str; 12] = ["C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B"];
const CHORDS: [(&str, &[usize]); 12] = [
    ("", &[0, 4, 7]),
    ("m", &[0, 3, 7]),
    ("dim", &[0, 3, 6]),
    ("aug", &[0, 4, 8]),
    ("sus2", &[0, 2, 7]),
    ("sus4", &[0, 5, 7]),
    ("7", &[0, 4, 7, 10]),
    ("maj7", &[0, 4, 7, 11]),
    ("m7", &[0, 3, 7, 10]),
    ("m7b5", &[0, 3, 6, 10]),
    ("6", &[0, 4, 7, 9]),
    ("m6", &[0, 3, 7, 9]),
];

/// Name the chord formed by duration-weighted pitch classes (`bass` = lowest pitch class).
pub fn chord_name(weights: &[f64; 12], bass: usize) -> Option<String> {
    let present = weights.iter().filter(|w| **w > 0.0).count();
    if present < 3 {
        return None;
    }
    let total: f64 = weights.iter().sum();
    let maxw = weights.iter().copied().fold(0.0, f64::max);
    let mut best: Option<(f64, usize, &str)> = None;
    for root in 0..12 {
        for (suffix, tones) in CHORDS {
            let w = |i: usize| weights.get((root + i) % 12).copied().unwrap_or(0.0);
            let inside: f64 = tones.iter().map(|i| w(*i)).sum();
            let missing = tones.iter().filter(|i| w(**i) <= 0.0).count() as f64;
            let mut score = inside - (total - inside) - missing * 0.6 * maxw - tones.len() as f64 * 0.01 * maxw;
            if root == bass {
                score += 0.1 * maxw;
            }
            if best.is_none_or(|(b, _, _)| score > b) {
                best = Some((score, root, suffix));
            }
        }
    }
    let (_, root, suffix) = best?;
    let mut name = format!("{}{suffix}", NOTE_NAMES.get(root).copied().unwrap_or("C"));
    if bass != root {
        name.push('/');
        name.push_str(NOTE_NAMES.get(bass % 12).copied().unwrap_or("C"));
    }
    Some(name)
}

/// The most bars Extract Chords looks at (55 hours of 4/4 at 120 BPM), and notes sounding in them.
const MAX_CHORD_BARS: usize = 100_000;
const MAX_CHORD_NOTES: usize = 10_000_000;

/// Absolute `(start, end, pitch)` tick notes from every MIDI clip on `tracks`, as long as
/// they sound, sorted by start.
fn midi_tick_notes(s: &Session, tracks: &[TrackId]) -> Vec<(i64, i64, u8)> {
    let mut notes: Vec<(i64, i64, u8)> = Vec::new();
    for t in tracks {
        let mut held = Vec::new();
        for c in s.track(*t).map(|tr| tr.clips()).unwrap_or(&[]) {
            let ClipContent::Midi { sequence } = &c.content else { continue };
            let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
            let end = s.tempo.samples_to_ticks(c.end(), s.sample_rate);
            for n in &sequence.notes {
                let start = base.saturating_add(n.start);
                if start < end && n.length > 0 {
                    held.push(crate::edit::ClipNote { note: soundcraft_midi::Note { start, ..*n }, clip: c.id, clip_end: end, muted: c.muted });
                }
            }
        }
        crate::edit::end_overlong_notes(&mut held);
        notes.extend(held.iter().map(|n| n.note).map(|n| (n.start, n.start.saturating_add(n.length), n.pitch)));
    }
    notes.sort_unstable_by_key(|n| n.0);
    notes
}

/// Duration-weighted pitch classes of the notes sounding in `a..b`, and the lowest pitch among them.
fn pitch_class_weights(sounding: &[(i64, i64, u8)], a: i64, b: i64) -> ([f64; 12], Option<u8>) {
    let mut w = [0.0f64; 12];
    let mut bass: Option<u8> = None;
    for (na, nb, pitch) in sounding {
        let ov = (*nb).min(b) - (*na).max(a);
        if ov > 0 {
            if let Some(x) = w.get_mut(usize::from(*pitch) % 12) {
                *x += ov as f64;
            }
            bass = Some(bass.map_or(*pitch, |bp| bp.min(*pitch)));
        }
    }
    (w, bass)
}

fn extract_chords(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.extract_chords";
    let (_, t0, t1) = selection_ticks(e, p, id)?;
    let s = e.session();
    let picked = tracks_param(e, id, p)?;
    let mut tracks: Vec<TrackId> = picked.into_iter().filter(|t| s.track(*t).is_some_and(|x| x.kind.is_midi())).collect();
    if tracks.is_empty() {
        tracks = s.tracks.iter().filter(|t| t.kind.is_midi()).map(|t| t.id).collect();
    }
    // Absolute (tick) notes from every MIDI clip on those tracks, as long as they sound.
    let notes = midi_tick_notes(s, &tracks);
    let mut bar = s.tempo.bar_beat_at_tick(t0).bar;
    let mut sounding: Vec<(i64, i64, u8)> = Vec::new();
    let (mut next, mut bars, mut heard) = (0, 0, 0);
    let mut chords: Vec<Value> = Vec::new();
    let mut marks: Vec<(Samples, String)> = Vec::new();
    let mut last = String::new();
    while chords.len() < 2000 && bars < MAX_CHORD_BARS && heard < MAX_CHORD_NOTES {
        let (start, end) = (s.tempo.bar_start_tick(bar), s.tempo.bar_start_tick(bar.saturating_add(1)));
        let (a, b) = (start.max(t0), end.min(t1));
        // Bars numbered at the end of the range all get the same number: there is no next bar.
        if a >= t1 || end <= start {
            break;
        }
        while let Some(&n) = notes.get(next).filter(|n| n.0 < b) {
            sounding.push(n);
            next += 1;
        }
        sounding.retain(|n| n.1 > a);
        if sounding.is_empty() {
            match notes.get(next) {
                Some(n) => bar = bar.saturating_add(1).max(s.tempo.bar_beat_at_tick(n.0).bar),
                None => break,
            }
            continue;
        }
        bars += 1;
        heard += sounding.len();
        let (w, bass) = pitch_class_weights(&sounding, a, b);
        if let Some(name) = bass.and_then(|bp| chord_name(&w, usize::from(bp) % 12)) {
            let at = s.tempo.tick_to_samples(a, s.sample_rate);
            chords.push(json!({"bar": bar, "chord": name, "at": at}));
            if name != last {
                marks.push((at, name.clone()));
                last = name;
            }
        }
        bar = bar.saturating_add(1);
    }
    let s = e.session_mut();
    for (at, name) in &marks {
        let mid = s.add_marker(name, MarkerKind::Marker, *at, *at);
        if let Some(m) = s.markers.iter_mut().find(|m| m.id == mid) {
            m.ruler = 2;
        }
    }
    Ok(json!({"chords": chords, "markers": marks.len()}))
}

fn beat_separation_points(id: &str, range: Range, separate: bool, points: Option<&Value>) -> Result<Option<Vec<Samples>>> {
    let Some(points) = points else { return Ok(None) };
    if !separate {
        return Err(bad(id, "`separation_points` requires `separate: true`"));
    }
    let points = points.as_array().ok_or_else(|| bad(id, "`separation_points` must be an array of sample positions"))?;
    if points.len() > BEAT_ANALYSIS_PREVIEW_LIMIT {
        return Err(bad(id, "too many separation points"));
    }
    let mut cuts = points
        .iter()
        .map(|point| {
            point
                .as_i64()
                .filter(|at| range.start <= *at && *at < range.end)
                .ok_or_else(|| bad(id, "separation points must be whole sample positions inside the analysis range"))
        })
        .collect::<Result<Vec<_>>>()?;
    cuts.sort_unstable();
    cuts.dedup();
    Ok(Some(cuts))
}

pub const BEAT_ANALYSIS_MAX_MINUTES: u32 = 20;
pub const BEAT_ANALYSIS_PREVIEW_LIMIT: usize = 2000;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BeatAnalysisCommand {
    Legacy,
    PreviewApply,
}

impl BeatAnalysisCommand {
    fn id(self) -> &'static str {
        match self {
            Self::Legacy => "event.beat_detective",
            Self::PreviewApply => "event.beat_detective_apply",
        }
    }
}

fn beat_detective(e: &mut Engine, p: &Value) -> Result<Value> {
    if p.get("separation_points").is_some() || p.get("limit_separation_to_preview").is_some() {
        return Err(bad(BeatAnalysisCommand::Legacy.id(), "use `event.beat_detective_apply` for preview-limited separation"));
    }
    run_beat_analysis(e, p, BeatAnalysisCommand::Legacy)
}

fn beat_detective_apply(e: &mut Engine, p: &Value) -> Result<Value> {
    run_beat_analysis(e, p, BeatAnalysisCommand::PreviewApply)
}

/// What a preview is bound to. `tempo_grid` is whether the subdivision's lines lie on the detected tempo rather than the session's.
struct PreviewBinding<'a> {
    tracks: &'a [TrackId],
    range: Range,
    sensitivity: f32,
    subdivision: Option<GridValue>,
    tempo_grid: bool,
}

fn beat_preview_context(e: &Engine, id: &str, binding: PreviewBinding<'_>) -> Result<Value> {
    let PreviewBinding { tracks, range, sensitivity, subdivision, tempo_grid } = binding;
    // A fresh process can reuse the same session serial and revision.
    static RUNTIME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let runtime = if let Some(runtime) = RUNTIME.get() {
        runtime
    } else {
        let mut bytes = [0; 16];
        getrandom::fill(&mut bytes).map_err(|_| bad(id, "could not identify this running host for an editable Beat Analysis preview"))?;
        RUNTIME.get_or_init(|| format!("{:032x}", u128::from_ne_bytes(bytes)))
    };
    let mut track_ids: Vec<_> = tracks.iter().map(|track| track.0).collect();
    track_ids.sort_unstable();
    Ok(json!({
        "runtime": runtime,
        "session_serial": e.session_serial(),
        "revision": e.revision,
        "tracks": track_ids,
        "start": range.start,
        "end": range.end,
        "sensitivity": sensitivity.abs().to_bits(),
        "subdivision": subdivision,
        "tempo_grid": tempo_grid,
    }))
}

fn run_beat_analysis(e: &mut Engine, p: &Value, command: BeatAnalysisCommand) -> Result<Value> {
    let id = command.id();
    let tracks = tracks_required(e, id, p)?;
    let r = range_param(e, id, p)?;
    if r.is_empty() {
        return Err(bad(id, "select a range to analyse"));
    }
    if r.len() > e.session().sample_rate.samples(f64::from(BEAT_ANALYSIS_MAX_MINUTES) * 60.0) {
        return Err(bad(id, "analyse at most 20 minutes at a time"));
    }
    let separate = bool_or(p, "separate", false);
    let edited = beat_separation_points(id, r, separate, p.get("separation_points"))?;
    let sens = f32_or(p, "sensitivity", 0.5).clamp(0.0, 1.0);
    let subdivision = match p.get("subdivision").filter(|v| !v.is_null()) {
        Some(_) => match super::view::grid_param(p, "subdivision") {
            Some(g @ GridValue::Note { .. }) => Some(g),
            _ => return Err(bad(id, "subdivision must be a note value: 1/4, 1/8, 1/16, 1/32, with . for dotted or t for triplet")),
        },
        None => None,
    };
    let set_tempo = bool_or(p, "set_tempo", false);
    let previewing = command == BeatAnalysisCommand::PreviewApply && !separate && !set_tempo;
    let tempo_preview = command == BeatAnalysisCommand::PreviewApply && bool_or(p, "preview_set_tempo", false);
    if tempo_preview && !previewing {
        return Err(bad(id, "`preview_set_tempo` is for analysis only; leave out `separate` and `set_tempo`"));
    }
    // The lines lie on the detected tempo when Set Tempo applies it, or when the analysis previews that.
    let binding = PreviewBinding {
        tracks: &tracks,
        range: r,
        sensitivity: sens,
        subdivision,
        tempo_grid: (set_tempo || tempo_preview) && subdivision.is_some(),
    };
    let context = if edited.is_some() {
        let supplied = p.get("preview_context").ok_or_else(|| bad(id, "edited cuts require `preview_context` from analysis"))?;
        if *supplied != beat_preview_context(e, id, binding)? {
            return Err(bad(
                id,
                "the Beat Analysis preview is stale; analyze again with the current session, range, tracks, sensitivity, subdivision and Set Tempo choice",
            ));
        }
        None
    } else if previewing {
        Some(beat_preview_context(e, id, binding)?)
    } else {
        None
    };
    let s = e.session();
    let audio_tracks = tracks.iter().filter_map(|id| s.track(*id)).filter(|t| t.kind.has_playlist() && !t.kind.is_midi());
    for track in audio_tracks.clone() {
        check_beat_analysis_render(s, id, track, r)?;
    }
    let mut hits: Vec<Samples> = Vec::new();
    for track in audio_tracks {
        hits.extend(crate::io::transients_in(s, track.id, r, sens)?);
    }
    hits.sort_unstable();
    let options = BeatAnalysisOptions { separate, set_tempo, tempo_preview, subdivision, edited: edited.as_deref() };
    let mut result = apply_beat_analysis(e, command, &tracks, r, &hits, options)?;
    if let Some(context) = context {
        result["preview_context"] = context;
    }
    Ok(result)
}

fn check_beat_analysis_render(s: &Session, id: &str, track: &soundcraft_model::Track, range: Range) -> Result<()> {
    // Check the same material-bounded span that transient detection passes to render_clips.
    // A full selection may exceed the frame budget even though the track's material fits.
    let rendered = crate::io::bounded_to_track(s, track.id, range);
    crate::io::refuse_longer(s, id, &track.name, "analyze", rendered.len(), crate::io::render_limit(track.channels()))
}

struct BeatAnalysisOptions<'a> {
    separate: bool,
    set_tempo: bool,
    /// Analysis only: lay the subdivision on the detected tempo without setting it.
    tempo_preview: bool,
    subdivision: Option<GridValue>,
    edited: Option<&'a [Samples]>,
}

fn apply_beat_analysis(
    e: &mut Engine,
    command: BeatAnalysisCommand,
    tracks: &[TrackId],
    range: Range,
    hits: &[Samples],
    options: BeatAnalysisOptions<'_>,
) -> Result<Value> {
    let id = command.id();
    let s = e.session();
    let sr = s.sample_rate;
    let min_gap = sr.samples(0.03);
    let mut beats: Vec<Samples> = Vec::new();
    for &h in hits {
        if beats.last().is_none_or(|l| h - l >= min_gap) {
            beats.push(h);
        }
    }
    let mut iois: Vec<f64> = beats.windows(2).filter_map(|w| Some((w.get(1)? - w.first()?) as f64)).filter(|d| *d > 0.0).collect();
    iois.sort_by(f64::total_cmp);
    let bpm = iois.get(iois.len() / 2).map(|d| {
        let mut b = 60.0 * sr.as_f64() / d;
        let mut guard = 0;
        while b < 70.0 && guard < 16 {
            b *= 2.0;
            guard += 1;
        }
        while b >= 180.0 && guard < 32 {
            b /= 2.0;
            guard += 1;
        }
        (b * 100.0).round() / 100.0
    });
    let detected_tempo = if (options.set_tempo || options.tempo_preview)
        && let Some(b) = bpm
    {
        let mut tempo = s.tempo.clone();
        tempo.set_tempo(tempo.samples_to_ticks(range.start, sr), b).map_err(|err| bad(id, err.to_string()))?;
        Some(tempo)
    } else {
        None
    };
    // Estimate tempo from every hit, then find the hit nearest each requested grid line. With
    // Set Tempo, those lines use the new tempo. A manually edited list takes precedence for cuts.
    if let Some(grid) = options.subdivision {
        beats = nearest_to_lines(detected_tempo.as_ref().unwrap_or(&s.tempo), s.frame_rate, sr, grid, hits);
    }
    let tempo = detected_tempo.filter(|_| options.set_tempo);
    let split_points = options.edited.unwrap_or(&beats);
    if options.separate && command == BeatAnalysisCommand::PreviewApply && split_points.len() > BEAT_ANALYSIS_PREVIEW_LIMIT {
        return Err(bad(id, "Too many edit points to separate. Analyze a shorter range."));
    }
    let mut separated = 0;
    if options.separate && !split_points.is_empty() || tempo.is_some() {
        let session = e.session_mut();
        if options.separate {
            for t in tracks {
                for b in split_points {
                    separated += crate::edit::separate_at(session, *t, *b);
                }
            }
        }
        if let Some(tempo) = tempo {
            session.tempo = tempo;
        }
    }
    let shown = &beats[..beats.len().min(BEAT_ANALYSIS_PREVIEW_LIMIT)];
    Ok(json!({"beats": shown, "count": beats.len(), "bpm": bpm, "separated": separated}))
}

/// Of the sorted `hits`, the one nearest each line of the note value `grid` along the tempo `map`. A hit further from its
/// line than a fifth of the gap it lies in belongs to a finer subdivision (a sixteenth is a quarter of the way between
/// beats) and is left out.
fn nearest_to_lines(map: &TempoMap, rate: FrameRate, sr: SampleRate, grid: GridValue, hits: &[Samples]) -> Vec<Samples> {
    let mut kept: Vec<(Samples, Samples)> = Vec::new();
    for &hit in hits {
        let line = grid.snap(hit, sr, map, rate);
        let off = hit.abs_diff(line);
        // The last gap of a bar can be shorter than the others: dotted values begin again in every bar.
        let before = grid.line_at_or_before(hit, sr, map, rate);
        if off.saturating_mul(5) > grid.next_line(before, sr, map, rate).abs_diff(before) {
            continue;
        }
        match kept.last_mut() {
            Some((at, best)) if *at == line => {
                if off < best.abs_diff(line) {
                    *best = hit;
                }
            }
            _ => kept.push((line, hit)),
        }
    }
    kept.into_iter().map(|(_, hit)| hit).collect()
}

/// The span Identify Beat measures and its first tick: the selection, or with only a cursor, from the
/// last tempo change before the cursor (or sample 0) to the cursor.
fn identify_span(e: &Engine, p: &Value, id: &str) -> Result<(Range, i64)> {
    let cursor = range_param(e, id, p)?;
    if !cursor.is_empty() {
        let (r, t0, _) = selection_ticks(e, p, id)?;
        return Ok((r, t0));
    }
    let s = e.session();
    let at = s.tempo.samples_to_ticks(cursor.start, s.sample_rate);
    let t0 = s.tempo.tempos().iter().filter(|x| s.tempo.tick_to_samples(x.tick, s.sample_rate) <= cursor.start).map(|x| x.tick).max().unwrap_or(0);
    let r = Range::new(s.tempo.tick_to_samples(t0, s.sample_rate), cursor.start);
    if t0 >= at || r.is_empty() {
        return Err(bad(id, "select a range, or put the cursor after sample 0 or the last tempo change"));
    }
    Ok((r, t0))
}

/// The tick where Identify Beat's span starts for the current selection or cursor, which is where a declared meter
/// goes. `None` when there is nothing to measure.
pub fn identify_start_tick(e: &Engine) -> Option<i64> {
    identify_span(e, &json!({}), "event.identify_beat").ok().map(|(_, t0)| t0)
}

fn identify_beat(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.identify_beat";
    let (r, t0) = identify_span(e, p, id)?;
    // A declared meter writes its event first (snapped to the containing bar line, where
    // meter changes live): Pro Tools' Identify Beat writes meter and tempo together, and
    // the tempo below is computed in that meter.
    if p.get("numerator").is_some() || p.get("denominator").is_some() {
        let active = e.session().tempo.meter_at_tick(t0);
        let num = i64_or(p, "numerator", i64::from(active.numerator)).clamp(1, 64) as u32;
        let den = i64_or(p, "denominator", i64::from(active.denominator)).clamp(1, 64) as u32;
        let snap = if t0 <= 0 { 0 } else { e.session().tempo.bar_start_tick(e.session().tempo.bar_beat_at_tick(t0).bar) };
        e.session_mut().tempo.set_meter(t0, num, den).map_err(|err| bad(id, err.to_string()))?;
        // set_meter re-anchors later meter changes at their bar numbers under the new meter; one
        // can land at or before the selection start and displace the declared meter there. Move
        // that prefix far enough past t0, cascading any following changes only when their bars
        // collide, so their order and otherwise-unaffected bar positions are preserved.
        let later: Vec<MeterEvent> = e
            .session()
            .tempo
            .meters()
            .iter()
            .filter(|m| m.tick >= snap && !(m.tick == snap && m.numerator == num && m.denominator == den))
            .copied()
            .collect();
        if later.first().is_some_and(|m| m.tick <= t0) {
            let declared = MeterEvent { tick: snap, numerator: num, denominator: den };
            let snap_bar = e.session().tempo.bar_beat_at_tick(snap).bar;
            let min_first_bar = snap_bar.saturating_add(t0.saturating_sub(snap) / declared.ticks_per_bar()).saturating_add(1);
            let mut next_bar = min_first_bar;
            let mut placements = Vec::with_capacity(later.len());
            for ev in later {
                let original_bar = e.session().tempo.bar_beat_at_tick(ev.tick).bar;
                let bar = original_bar.max(next_bar);
                placements.push((bar, ev));
                next_bar = bar.saturating_add(1);
            }

            let mut tick = snap;
            let mut bar = snap_bar;
            let mut ticks_per_bar = declared.ticks_per_bar();
            let mut targets = Vec::with_capacity(placements.len());
            for (target_bar, ev) in &placements {
                tick = tick.saturating_add(target_bar.saturating_sub(bar).saturating_mul(ticks_per_bar));
                targets.push((tick, *ev));
                bar = *target_bar;
                ticks_per_bar = ev.ticks_per_bar();
            }

            let mut removed: Vec<i64> = placements.iter().map(|(_, ev)| ev.tick).collect();
            removed.sort_unstable_by(|a, b| b.cmp(a));
            removed.dedup();
            for tick in removed {
                if tick != 0 {
                    e.session_mut().tempo.remove_meter(tick);
                }
            }
            // remove_meter leaves tick 0 alone; re-declaring there replaces a stray that landed on it.
            e.session_mut().tempo.set_meter(snap, num, den).map_err(|err| bad(id, err.to_string()))?;
            for (tick, ev) in targets {
                e.session_mut().tempo.set_meter(tick, ev.numerator, ev.denominator).map_err(|err| bad(id, err.to_string()))?;
            }
        }
    }
    let s = e.session();
    let m = s.tempo.meter_at_tick(t0);
    let bars = f64_or(p, "bars", 1.0).max(0.0);
    let beats = f64_or(p, "beats", 0.0).max(0.0);
    let total_beats = bars * f64::from(m.numerator.max(1)) + beats;
    if total_beats <= 0.0 {
        return Err(bad(id, "`bars`/`beats` must describe a positive length"));
    }
    let quarters = total_beats * 4.0 / f64::from(m.denominator.max(1));
    let span_ticks = quarters * (TICKS_PER_QUARTER as f64);
    let end_tick = t0 as f64 + span_ticks;
    if s.tempo.tempos().iter().any(|x| x.tick > t0 && (x.tick as f64) < end_tick) {
        return Err(bad(id, "the identified span would cross a later tempo change"));
    }
    let secs = s.sample_rate.seconds(r.len());
    let bpm = quarters * 60.0 / secs;
    let s = e.session_mut();
    s.tempo.set_tempo(t0, bpm).map_err(|err| bad(id, err.to_string()))?;
    Ok(json!({"bpm": bpm, "tick": t0}))
}

fn retro_record(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "event.retrospective_record";
    let Some(list) = p.get("notes").and_then(Value::as_array).filter(|a| !a.is_empty()) else {
        return Ok(json!({"recorded": 0}));
    };
    let t = midi_target(e, p, id)?;
    let s = e.session();
    let sr = s.sample_rate;
    // Latest start tick whose longest note still ends within MAX_POSITION.
    let max_tick = s.tempo.samples_to_ticks(MAX_POSITION, sr).saturating_sub(TICKS_PER_QUARTER * 1024).max(0);
    let mut raw: Vec<(i64, Note)> = Vec::new();
    for v in list.iter().take(100_000) {
        let tick = match (v.get("start_ticks").and_then(Value::as_i64), v.get("start")) {
            (Some(tk), _) => tk.max(0),
            (None, Some(_)) => s.tempo.samples_to_ticks(position_param(e, id, v, "start")?.unwrap_or(0).max(0), sr),
            _ => return Err(bad(id, "each note needs `start` or `start_ticks`")),
        }
        .min(max_tick);
        let note = Note {
            pitch: i64_or(v, "pitch", 60).clamp(0, 127) as u8,
            velocity: i64_or(v, "velocity", 100).clamp(1, 127) as u8,
            release_velocity: 64,
            channel: i64_or(v, "channel", 0).clamp(0, 15) as u8,
            start: 0,
            length: i64_or(v, "length_ticks", TICKS_PER_QUARTER / 4).clamp(1, TICKS_PER_QUARTER * 1024),
        };
        raw.push((tick, note));
    }
    let first = raw.iter().map(|x| x.0).min().unwrap_or(0);
    // Start the clip on the bar line so the quantize grid lines up with the music.
    let clip_tick = s.tempo.bar_start_tick(s.tempo.bar_beat_at_tick(first).bar).min(first).max(0);
    let mut seq = soundcraft_midi::Sequence::default();
    for (tk, mut n) in raw {
        n.start = tk - clip_tick;
        seq.notes.push(n);
    }
    seq.sort();
    let performance = seq.clone();
    let quantized = s.edit.flag("midi.input_quantize");
    if quantized {
        soundcraft_midi::ops::quantize(&mut seq.notes, &quantize_opts(s));
        seq.sort();
    }
    // Long enough for the notes where they are now, and where Restore Performance puts them back to.
    let end_tick = clip_tick.saturating_add(seq.end_tick().max(performance.end_tick()));
    let start = s.tempo.tick_to_samples(clip_tick, sr);
    let end = s.tempo.tick_to_samples(end_tick, sr).min(MAX_POSITION);
    let n = seq.notes.len();
    let s = e.session_mut();
    let cid = s.new_clip_id();
    let name = s.track(t).map(|x| x.name.clone()).unwrap_or_default();
    crate::edit::place_midi_take(s, t, Clip::midi(cid, name, start, (end - start).max(1), seq));
    s.midi_originals.insert(cid.0, performance);
    Ok(json!({"recorded": n, "clip": cid, "quantized": quantized}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::{ChannelFormat, TrackKind};
    fn midi_engine() -> (Engine, TrackId) {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "midi"})).unwrap();
        let t = e.session().tracks[0].id;
        (e, t)
    }

    #[test]
    fn chord_names() {
        let mut w = [0.0; 12];
        for pc in [0, 4, 7] {
            w[pc] = 1.0;
        }
        assert_eq!(chord_name(&w, 0).as_deref(), Some("C"));
        let mut w = [0.0; 12];
        for pc in [9, 0, 4] {
            w[pc] = 1.0;
        }
        assert_eq!(chord_name(&w, 9).as_deref(), Some("Am"));
        let mut w = [0.0; 12];
        for pc in [7, 11, 2, 5] {
            w[pc] = 1.0;
        }
        assert_eq!(chord_name(&w, 7).as_deref(), Some("G7"));
        assert_eq!(chord_name(&[0.0; 12], 0), None);
    }

    #[test]
    fn retro_record_quantizes_and_restores() {
        let (mut e, t) = midi_engine();
        e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
        let r = e
            .execute(
                "event.retrospective_record",
                &json!({"track": t.0, "notes": [{"pitch": 60, "start_ticks": 1010}, {"pitch": 64, "start_ticks": 1930}]}),
            )
            .unwrap();
        assert_eq!(r["recorded"], 2);
        let cid = ClipId(r["clip"].as_u64().unwrap());
        let notes = |e: &Engine| match &e.session().find_clip(cid).unwrap().1.content {
            ClipContent::Midi { sequence } => sequence.notes.iter().map(|n| n.start).collect::<Vec<_>>(),
            _ => vec![],
        };
        assert_eq!(notes(&e), vec![960, 1920]);
        e.execute("edit.select", &json!({"clips": [cid.0]})).unwrap();
        e.execute("event.restore_performance", &json!({})).unwrap();
        assert_eq!(notes(&e), vec![1010, 1930]);
        assert_eq!(e.execute("event.retrospective_record", &json!({})).unwrap()["recorded"], 0);
    }

    /// The reply names the grid that recorded notes go to, also when one longer than a grid can be was asked for.
    #[test]
    fn input_quantize_names_the_grid_that_recorded_notes_go_to() {
        let (mut e, t) = midi_engine();
        let r = e.execute("event.input_quantize", &json!({"enabled": true, "grid": TICKS_PER_QUARTER * 40})).unwrap();
        let grid = r["grid_ticks"].as_f64().unwrap() as i64;
        let played = TICKS_PER_QUARTER * 30;
        let notes = json!([{"pitch": 60, "start_ticks": 0}, {"pitch": 64, "start_ticks": played}]);
        let r = e.execute("event.retrospective_record", &json!({"track": t.0, "notes": notes})).unwrap();
        let ClipContent::Midi { sequence } = &e.session().find_clip(ClipId(r["clip"].as_u64().unwrap())).unwrap().1.content else { panic!() };
        let start = sequence.notes[1].start;
        assert_ne!(start, played, "the note was moved");
        assert_eq!((grid, start), (TICKS_PER_QUARTER * 16, TICKS_PER_QUARTER * 32), "to the nearest line of the longest grid");
    }

    #[test]
    fn flatten_then_restore() {
        let (mut e, t) = midi_engine();
        let r = e.execute("event.retrospective_record", &json!({"track": t.0, "notes": [{"pitch": 60, "start_ticks": 100}]})).unwrap();
        let cid = r["clip"].as_u64().unwrap();
        e.execute("edit.select", &json!({"clips": [cid]})).unwrap();
        e.execute("event.transpose", &json!({"semitones": 5})).unwrap();
        e.execute("event.flatten_performance", &json!({})).unwrap();
        e.execute("event.transpose", &json!({"semitones": 5})).unwrap();
        e.execute("event.restore_performance", &json!({})).unwrap();
        match &e.session().find_clip(ClipId(cid)).unwrap().1.content {
            ClipContent::Midi { sequence } => assert_eq!(sequence.notes[0].pitch, 65),
            _ => panic!(),
        }
    }

    /// Input Quantize can move the last note behind the end of what was played. A note that starts behind the end of its clip is
    /// neither heard nor exported.
    #[test]
    fn a_retrospective_clip_holds_its_notes_as_quantized_and_as_played() {
        for (played, quantized) in [(1900, 1920), (1010, 960)] {
            let (mut e, t) = midi_engine();
            e.execute("event.input_quantize", &json!({"enabled": true, "grid": "1/4"})).unwrap();
            let note = json!({"start_ticks": played, "length_ticks": 10});
            let r = e.execute("event.retrospective_record", &json!({"track": t.0, "notes": [note]})).unwrap();
            let exported = |e: &Engine| {
                let file = soundcraft_midi::read_smf(&crate::io::export_midi(e, None).unwrap()).unwrap();
                file.tracks.iter().flat_map(|t| &t.sequence.notes).map(|n| (n.start, n.length)).collect::<Vec<_>>()
            };
            assert_eq!(exported(&e), [(quantized, 10)]);
            e.execute("event.restore_performance", &json!({"clips": [r["clip"]]})).unwrap();
            assert_eq!(exported(&e), [(played, 10)]);
        }
    }

    #[test]
    fn step_input_appends_and_advances() {
        let (mut e, t) = midi_engine();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 0})).unwrap();
        e.execute("event.step_input", &json!({"pitch": 60, "duration": "1/4"})).unwrap();
        e.execute("event.step_input", &json!({"pitches": [64, 67], "duration": "1/4"})).unwrap();
        e.execute("event.step_input", &json!({"rest": true, "duration": "1/4"})).unwrap();
        let tr = e.session().track(t).unwrap();
        assert_eq!(tr.clips().len(), 1);
        let c = &tr.clips()[0];
        assert_eq!(c.length, 3 * 24_000);
        match &c.content {
            ClipContent::Midi { sequence } => assert_eq!(sequence.notes.iter().map(|n| n.start).collect::<Vec<_>>(), vec![0, 960, 960]),
            _ => panic!(),
        }
        assert_eq!(e.session().edit.selection.start, 3 * 24_000);
    }

    #[test]
    fn step_input_in_front_of_a_clip_leaves_that_clip_whole() {
        // A quarter note takes 24,000 samples here. One clip begins and one also ends inside the first.
        for end in [96_000, 18_000] {
            for rest in [false, true] {
                let (mut e, t) = midi_engine();
                let next = e.execute("midi.new_clip", &json!({"track": t.0, "start": 12_000, "end": end})).unwrap()["clip"].clone();
                let next = ClipId(next.as_u64().unwrap());
                e.execute("midi.note_add", &json!({"clip": next, "pitch": 72, "start_ticks": 0, "length_ticks": 120})).unwrap();
                let before = e.session().find_clip(next).unwrap().1.clone();
                e.execute("edit.select", &json!({"tracks": [t.0], "start": 0})).unwrap();
                let step = e.execute("event.step_input", &json!({"pitch": 60, "duration": "1/4", "rest": rest})).unwrap();
                let clips = e.session().track(t).unwrap().clips();
                assert_eq!(clips.len(), 2);
                assert_eq!((json!(clips[0].id), clips[0].range()), (step["clip"].clone(), Range::new(0, 12_000)));
                let ClipContent::Midi { sequence } = &clips[0].content else { panic!("a MIDI clip") };
                let lengths: Vec<i64> = sequence.notes.iter().map(|n| n.length).collect();
                assert_eq!(lengths, if rest { vec![] } else { vec![TICKS_PER_QUARTER] }, "the note keeps the step's length");
                assert_eq!(clips[1], before);
            }
        }
    }

    #[test]
    fn step_input_at_clip_boundary_uses_next_clip() {
        let (mut e, t) = midi_engine();
        let sr = 48_000;
        e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": sr})).unwrap();
        let second = e.execute("midi.new_clip", &json!({"track": t.0, "start": sr, "end": 2 * sr})).unwrap()["clip"].as_u64().unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": sr})).unwrap();
        let r = e.execute("event.step_input", &json!({"track": t.0, "pitch": 60, "duration": "1/4"})).unwrap();
        assert_eq!(r["clip"].as_u64(), Some(second));
        let mut ranges: Vec<(i64, i64)> = e.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect();
        ranges.sort();
        assert_eq!(ranges, vec![(0, sr), (sr, 2 * sr)]);
        let c = e.session().find_clip(soundcraft_model::ClipId(second)).map(|(_, c)| c.clone()).unwrap();
        match &c.content {
            ClipContent::Midi { sequence } => assert_eq!(sequence.notes.iter().map(|n| n.start).collect::<Vec<_>>(), vec![0]),
            _ => panic!(),
        }
    }

    /// For `event.tempo_stretch`, `length` is the new length of the selection, so the selection stays the range.
    #[test]
    fn tempo_stretch_length_keeps_selection_range() {
        let mut e = Engine::default();
        e.session_mut().edit.selection = Range::new(0, 96_000);
        e.execute("event.tempo_stretch", &json!({"length": 192_000})).unwrap();
        assert_eq!(e.session().tempo.tempo_at_tick(0), 60.0);
    }

    #[test]
    fn tempo_curves() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        e.execute("event.tempo_linear", &json!({"start": 0, "end": 96_000, "start_bpm": 120.0, "end_bpm": 160.0, "resolution": "1/4"})).unwrap();
        let tempos = e.session().tempo.tempos().to_vec();
        assert_eq!(tempos.first().unwrap().bpm, 120.0);
        assert!(tempos.windows(2).all(|w| w[1].bpm >= w[0].bpm || w[1].tick >= 3840));
        assert_eq!(e.session().tempo.tempo_at_tick(3840), 120.0, "tempo after the selection is kept");
        assert_eq!(tempos.len(), 5);
        let mut e = Engine::default();
        e.execute("event.tempo_stretch", &json!({"start": 0, "end": 96_000, "factor": 2.0})).unwrap();
        assert_eq!(e.session().tempo.tempo_at_tick(0), 60.0);
        assert_eq!(e.session().tempo.tick_to_samples(3840, soundcraft_time::SampleRate::HZ_48000), 192_000);
    }

    #[test]
    fn identify_beat_sets_tempo() {
        let mut e = Engine::default();
        e.execute("event.identify_beat", &json!({"start": 0, "end": 96_000, "bars": 1})).unwrap();
        assert!((e.session().tempo.tempo_at_tick(0) - 120.0).abs() < 1e-9);
        e.execute("event.identify_beat", &json!({"start": 0, "end": 192_000, "bars": 1})).unwrap();
        assert!((e.session().tempo.tempo_at_tick(0) - 60.0).abs() < 1e-9);
    }

    /// #1384: with only a cursor, Identify Beat measures from sample 0 to the cursor.
    #[test]
    fn identify_beat_with_only_a_cursor() {
        let mut e = Engine::default();
        e.session_mut().edit.selection = Range::point(96_000);
        e.execute("event.identify_beat", &json!({"bars": 1})).unwrap();
        assert!((e.session().tempo.tempo_at_tick(0) - 120.0).abs() < 1e-9);
        e.session_mut().edit.selection = Range::point(0);
        assert!(e.execute("event.identify_beat", &json!({"bars": 1})).is_err(), "no span before the cursor");
    }

    /// #1384: the cursor span starts at the last tempo change before it, which takes the new tempo.
    #[test]
    fn identify_beat_cursor_measures_from_the_last_tempo_change() {
        let mut e = Engine::default();
        let bar2 = 4 * TICKS_PER_QUARTER;
        let s = e.session_mut();
        s.tempo.set_tempo(0, 120.0).unwrap();
        s.tempo.set_tempo(bar2, 90.0).unwrap();
        let from = s.tempo.tick_to_samples(bar2, s.sample_rate);
        e.execute("event.identify_beat", &json!({"start": from + 192_000, "bars": 1})).unwrap();
        let t = &e.session().tempo;
        assert!((t.tempo_at_tick(bar2) - 60.0).abs() < 1e-9, "{}", t.tempo_at_tick(bar2));
        assert!((t.tempo_at_tick(0) - 120.0).abs() < 1e-9);
    }

    /// A cursor rounding back onto a tempo change must not rewrite the tempo before that change.
    #[test]
    fn identify_beat_cursor_one_sample_after_a_tempo_change_is_rejected() {
        let mut e = Engine::default();
        let bar2 = 4 * TICKS_PER_QUARTER;
        let s = e.session_mut();
        s.tempo.set_tempo(0, 120.0).unwrap();
        s.tempo.set_tempo(bar2, 90.0).unwrap();
        let from = s.tempo.tick_to_samples(bar2, s.sample_rate);
        assert!(e.execute("event.identify_beat", &json!({"start": from + 1, "bars": 1})).is_err());
        let t = &e.session().tempo;
        assert!((t.tempo_at_tick(0) - 120.0).abs() < 1e-9);
        assert!((t.tempo_at_tick(bar2) - 90.0).abs() < 1e-9);
    }

    /// A single new tempo cannot measure across a later tempo change: speeding up the first segment
    /// would pull that change into the span and change the answer. Reject both selection and cursor forms.
    #[test]
    fn identify_beat_rejects_a_span_that_would_cross_a_later_tempo_change() {
        for selection in [true, false] {
            let mut e = Engine::default();
            let beat3 = 2 * TICKS_PER_QUARTER;
            let s = e.session_mut();
            let sample_rate = s.sample_rate;
            s.tempo.set_tempo(0, 60.0).unwrap();
            s.tempo.set_tempo(beat3, 120.0).unwrap();
            let cursor = sample_rate.samples(1.0);
            let params = if selection { json!({"start": 0, "end": cursor, "bars": 1}) } else { json!({"start": cursor, "bars": 1}) };
            assert!(e.execute("event.identify_beat", &params).is_err(), "selection={selection}");
            let t = &e.session().tempo;
            assert!((t.tempo_at_tick(0) - 60.0).abs() < 1e-9);
            assert!((t.tempo_at_tick(beat3) - 120.0).abs() < 1e-9);
        }
    }

    #[test]
    fn identify_beat_writes_the_declared_meter() {
        let mut e = Engine::default();
        e.execute("event.identify_beat", &json!({"start": 0, "end": 96_000, "bars": 1, "numerator": 6, "denominator": 8})).unwrap();
        // 2 s = 1 bar of 6/8 = 3 quarter notes -> 90 bpm; the meter event lands at the selection's start.
        assert!((e.session().tempo.tempo_at_tick(0) - 90.0).abs() < 1e-9);
        assert_eq!(e.session().tempo.meter_at_tick(0).numerator, 6);
        assert_eq!(e.session().tempo.meter_at_tick(0).denominator, 8);
        // Beats without bars still describe a positive length.
        let mut e = Engine::default();
        e.execute("event.identify_beat", &json!({"start": 0, "end": 96_000, "bars": 0, "beats": 4})).unwrap();
        assert!((e.session().tempo.tempo_at_tick(0) - 120.0).abs() < 1e-9);
    }

    /// With only a cursor, a declared meter goes where the span starts: the last tempo change, not the cursor.
    #[test]
    fn identify_beat_with_only_a_cursor_writes_the_declared_meter_where_the_span_starts() {
        let mut e = Engine::default();
        let bar2 = 4 * TICKS_PER_QUARTER;
        let s = e.session_mut();
        s.tempo.set_tempo(bar2, 90.0).unwrap();
        let from = s.tempo.tick_to_samples(bar2, s.sample_rate);
        s.edit.selection = Range::point(from + 192_000);
        assert_eq!(identify_start_tick(&e), Some(bar2));
        e.execute("event.identify_beat", &json!({"bars": 1, "numerator": 6, "denominator": 8})).unwrap();
        let t = &e.session().tempo;
        // 4 s = 1 bar of 6/8 = 3 quarter notes -> 45 bpm.
        assert!((t.tempo_at_tick(bar2) - 45.0).abs() < 1e-9, "{}", t.tempo_at_tick(bar2));
        assert!((t.tempo_at_tick(0) - 120.0).abs() < 1e-9);
        assert_eq!((t.meter_at_tick(bar2).numerator, t.meter_at_tick(bar2).denominator), (6, 8));
        assert_eq!((t.meter_at_tick(0).numerator, t.meter_at_tick(0).denominator), (4, 4));
    }

    #[test]
    fn identify_beat_completes_a_partial_meter_from_the_selection_meter() {
        let mut e = Engine::default();
        e.session_mut().tempo.set_meter(0, 6, 8).unwrap();
        e.execute("event.identify_beat", &json!({"start": 0, "end": 96_000, "bars": 1, "numerator": 7})).unwrap();
        assert!((e.session().tempo.tempo_at_tick(0) - 105.0).abs() < 1e-9);
        assert_eq!((e.session().tempo.meter_at_tick(0).numerator, e.session().tempo.meter_at_tick(0).denominator), (7, 8));

        let mut e = Engine::default();
        e.session_mut().tempo.set_meter(0, 5, 4).unwrap();
        e.execute("event.identify_beat", &json!({"start": 0, "end": 96_000, "bars": 1, "denominator": 8})).unwrap();
        assert!((e.session().tempo.tempo_at_tick(0) - 75.0).abs() < 1e-9);
        assert_eq!((e.session().tempo.meter_at_tick(0).numerator, e.session().tempo.meter_at_tick(0).denominator), (5, 8));
    }

    #[test]
    fn identify_beat_keeps_the_declared_meter_past_a_later_change() {
        let mut e = Engine::default();
        // A 5/4 change sits inside the selection (tick 3840 > start tick 3360); declaring 6/8
        // must not let it slide back over the selection start.
        e.session_mut().tempo.set_meter(3840, 5, 4).unwrap();
        e.execute("event.identify_beat", &json!({"start": 84_000, "end": 180_000, "bars": 1, "numerator": 6, "denominator": 8})).unwrap();
        // The 2 s selection is one bar of 6/8: 90 bpm, computed in the declared meter.
        assert!((e.session().tempo.tempo_at_tick(3360) - 90.0).abs() < 1e-9);
        let m = e.session().tempo.meter_at_tick(3360);
        assert_eq!((m.numerator, m.denominator), (6, 8));
        assert!(e.session().tempo.meters().iter().any(|m| m.numerator == 5 && m.denominator == 4 && m.tick > 3360));
    }

    #[test]
    fn identify_beat_keeps_later_meter_changes_in_order() {
        let mut e = Engine::default();
        e.session_mut().tempo.set_meter(3840, 5, 4).unwrap();
        e.session_mut().tempo.set_meter(8640, 7, 4).unwrap();
        e.execute("event.identify_beat", &json!({"start": 84_000, "end": 180_000, "bars": 1, "numerator": 6, "denominator": 8})).unwrap();
        let meters = e.session().tempo.meters();
        let five = meters.iter().find(|m| m.numerator == 5 && m.denominator == 4).unwrap();
        let seven = meters.iter().find(|m| m.numerator == 7 && m.denominator == 4).unwrap();
        assert!(five.tick > 3360, "the relocated change starts after the selection start: {five:?}");
        assert!(five.tick < seven.tick, "5/4 stays before 7/4: {meters:?}");
        assert_eq!(e.session().tempo.bar_beat_at_tick(five.tick).bar, 3);
        assert_eq!(e.session().tempo.bar_beat_at_tick(seven.tick).bar, 4);
        assert_eq!((e.session().tempo.meter_at_tick(3360).numerator, e.session().tempo.meter_at_tick(3360).denominator), (6, 8));
    }

    #[test]
    fn split_notes_to_new_track() {
        let (mut e, t) = midi_engine();
        let r = e
            .execute(
                "event.retrospective_record",
                &json!({"track": t.0, "notes": [{"pitch": 36, "start_ticks": 0}, {"pitch": 72, "start_ticks": 0}]}),
            )
            .unwrap();
        let cid = r["clip"].as_u64().unwrap();
        e.execute("edit.select", &json!({"clips": [cid]})).unwrap();
        let r = e.execute("event.select_split_notes", &json!({"pitch_from": 60, "pitch_to": 127, "action": "split"})).unwrap();
        assert_eq!(r["matched"], 1);
        assert_eq!(e.session().tracks.len(), 2);
        let nt = e.session().tracks.iter().find(|x| x.id != t).unwrap();
        match &nt.clips()[0].content {
            ClipContent::Midi { sequence } => assert_eq!(sequence.notes[0].pitch, 72),
            _ => panic!(),
        }
    }

    /// Note-split copies only the notes in the pitch range. SysEx already on the clip stays there;
    /// the new clip's sysex list is empty.
    #[test]
    fn note_split_leaves_sysex_on_the_source_clip() {
        let (mut e, t) = midi_engine();
        let r = e
            .execute(
                "event.retrospective_record",
                &json!({"track": t.0, "notes": [{"pitch": 36, "start_ticks": 0}, {"pitch": 72, "start_ticks": 0}]}),
            )
            .unwrap();
        let cid = r["clip"].as_u64().unwrap();
        let packet = soundcraft_midi::SysExEvent { tick: 0, status: 0xF0, data: vec![0x43, 0x10, 0x4C, 0x00, 0x00, 0x7E, 0x00, 0xF7] };
        if let Some(c) = e.session_mut().find_clip_mut(ClipId(cid))
            && let ClipContent::Midi { sequence } = &mut c.content
        {
            sequence.sysex.push(packet.clone());
        }
        e.execute("edit.select", &json!({"clips": [cid]})).unwrap();
        e.execute("event.select_split_notes", &json!({"pitch_from": 60, "pitch_to": 127, "action": "split"})).unwrap();
        let source = e.session().find_clip(ClipId(cid)).map(|(_, c)| c.clone()).unwrap();
        match &source.content {
            ClipContent::Midi { sequence } => {
                assert_eq!(sequence.notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), vec![36]);
                assert_eq!(sequence.sysex, vec![packet]);
            }
            _ => panic!(),
        }
        let nt = e.session().tracks.iter().find(|x| x.id != t).unwrap();
        match &nt.clips()[0].content {
            ClipContent::Midi { sequence } => {
                assert_eq!(sequence.notes[0].pitch, 72);
                assert!(sequence.sysex.is_empty());
            }
            _ => panic!(),
        }
    }

    /// A one-bar clip: a soft legato line (pitch 48) under a loud staccato one (pitch 72).
    fn legato_and_staccato() -> (Engine, TrackId, ClipId) {
        let (mut e, t) = midi_engine();
        let clip = e.execute("midi.new_clip", &json!({"track": t.0, "start": 0, "end": 96_000})).unwrap()["clip"].as_u64().unwrap();
        for (pitch, start, length, velocity) in [(48, 0, 1900, 40), (72, 0, 120, 115), (72, 480, 120, 110), (72, 960, 120, 120), (48, 1920, 1900, 45)]
        {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start, "length_ticks": length, "velocity": velocity}))
                .unwrap();
        }
        e.execute("edit.select", &json!({"clips": [clip]})).unwrap();
        (e, t, ClipId(clip))
    }

    fn notes_of(e: &Engine, clip: ClipId) -> Vec<Note> {
        match e.session().find_clip(clip).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => sequence.notes.clone(),
            _ => Vec::new(),
        }
    }

    fn only_clip_on(e: &Engine, t: TrackId) -> ClipId {
        let clips = e.session().track(t).unwrap().clips();
        assert_eq!(clips.len(), 1);
        clips[0].id
    }

    #[test]
    fn select_finds_the_loud_staccato_notes_and_changes_nothing() {
        let (mut e, _, clip) = legato_and_staccato();
        let undo = e.undo_history().len();
        let r = e.execute("event.select_split_notes", &json!({"velocity_from": 100, "length_to": "1/16"})).unwrap();
        let notes = notes_of(&e, clip);
        let picked: Vec<usize> = serde_json::from_value(r["clips"][0]["indices"].clone()).unwrap();
        assert_eq!(picked.len(), 3, "{r}");
        assert!(picked.iter().all(|i| notes[*i].pitch == 72), "{r}");
        assert_eq!(notes.len(), 5);
        assert_eq!((&r["split"], &r["tracks"]), (&json!(false), &json!([])), "{r}");
        assert_eq!(e.undo_history().len(), undo, "selecting is not an edit");
    }

    #[test]
    fn delete_removes_only_the_loud_staccato_notes() {
        let (mut e, _, clip) = legato_and_staccato();
        let r = e.execute("event.select_split_notes", &json!({"velocity_from": 100, "length_to": 240, "action": "delete"})).unwrap();
        assert_eq!(r["matched"], 3);
        let notes = notes_of(&e, clip);
        assert_eq!(notes.len(), 2);
        assert!(notes.iter().all(|n| n.pitch == 48), "{notes:?}");
    }

    /// The quiet notes go to a new track that plays them (it has an instrument), sits under the
    /// source and keeps its timebase.
    #[test]
    fn split_moves_the_quiet_notes_to_an_instrument_track_under_the_source() {
        let (mut e, t, clip) = legato_and_staccato();
        e.session_mut().track_mut(t).unwrap().ticks_timebase = false;
        let r = e.execute("event.select_split_notes", &json!({"velocity_to": 50, "action": "split"})).unwrap();
        assert_eq!(r["split"], true, "{r}");
        let nt = TrackId(r["tracks"][0].as_u64().unwrap());
        let s = e.session();
        let new = s.track(nt).unwrap();
        assert!(new.instrument.is_some(), "the moved notes can be heard");
        assert_eq!(s.track_index(nt), s.track_index(t).map(|i| i + 1), "under the source");
        assert!(!new.ticks_timebase, "the source's timebase");
        let moved = notes_of(&e, only_clip_on(&e, nt));
        assert_eq!(moved.len(), 2);
        assert!(moved.iter().all(|n| n.velocity <= 50), "{moved:?}");
        assert!(notes_of(&e, clip).iter().all(|n| n.velocity > 50), "the source keeps the rest");
    }

    /// Inverted, the ranges pick every other note: Delete keeps the loud staccato line.
    #[test]
    fn inverted_delete_keeps_only_the_notes_inside_the_ranges() {
        let (mut e, _, clip) = legato_and_staccato();
        let p = json!({"velocity_from": 100, "length_to": 240, "invert": true, "action": "delete"});
        let r = e.execute("event.select_split_notes", &p).unwrap();
        assert_eq!(r["matched"], 2, "{r}");
        let notes = notes_of(&e, clip);
        assert_eq!(notes.len(), 3);
        assert!(notes.iter().all(|n| n.velocity >= 100 && n.length <= 240), "{notes:?}");
    }

    #[test]
    fn copy_leaves_the_source_notes_in_place() {
        let (mut e, _, clip) = legato_and_staccato();
        let r = e.execute("event.select_split_notes", &json!({"velocity_to": 50, "action": "copy"})).unwrap();
        let nt = TrackId(r["tracks"][0].as_u64().unwrap());
        assert_eq!(notes_of(&e, only_clip_on(&e, nt)).len(), 2);
        assert_eq!(notes_of(&e, clip).len(), 5);
    }

    /// Clips that overlap on the source, such as a crossfaded pair, keep each other on the new
    /// track: every matched note gets there, whichever clip goes first.
    #[test]
    fn overlapping_clips_bring_every_matched_note_to_the_new_track() {
        let (mut e, t, clip) = legato_and_staccato();
        // The same clip again, half a beat later: the first clip's loud notes after its start lie
        // under it.
        let s = e.session_mut();
        let mut other = s.find_clip(clip).unwrap().1.clone();
        other.id = s.new_clip_id();
        other.start += 12_000;
        let pl = s.track_mut(t).unwrap().playlist_mut().unwrap();
        pl.clips.push(other.clone());
        pl.sort();
        for action in ["copy", "split"] {
            let r = e.execute("event.select_split_notes", &json!({"clips": [clip.0, other.id.0], "velocity_from": 100, "action": action})).unwrap();
            let nt = TrackId(r["tracks"][0].as_u64().unwrap());
            let arrived: usize = e.session().track(nt).unwrap().clips().iter().map(|c| notes_of(&e, c.id).len()).sum();
            assert_eq!(Some(arrived as u64), r["matched"].as_u64(), "{action}: {r}");
        }
    }

    /// A bound or an invert it can't read is refused, not read as its default: a pitch range given
    /// as note names would otherwise delete every note, and a misread invert the wrong ones.
    #[test]
    fn an_unreadable_bound_is_refused() {
        let (mut e, _, clip) = legato_and_staccato();
        for (key, value) in [("length_to", "short"), ("pitch_from", "C3"), ("velocity_to", "loud"), ("invert", "yes")] {
            assert!(e.execute("event.select_split_notes", &json!({key: value, "action": "delete"})).is_err(), "{key}: {value}");
        }
        assert_eq!(notes_of(&e, clip).len(), 5);
    }

    /// A target that is given but can't be read is refused, not taken for none: the notes of the
    /// selected clip, which the caller never named, would be deleted or moved.
    #[test]
    fn an_unreadable_target_is_refused_not_replaced_by_the_selection() {
        let (mut e, _, clip) = legato_and_staccato();
        let bad_targets = [json!({"clips": 7}), json!({"clips": "all"}), json!({"clips": [clip.0, "x"]}), json!({"clip": "x"}), json!({"clip": 1.5})];
        for target in bad_targets {
            for action in ["select", "delete", "split", "copy"] {
                let mut p = json!({"velocity_from": 100, "action": action});
                p.as_object_mut().unwrap().extend(target.as_object().unwrap().clone());
                assert!(e.execute("event.select_split_notes", &p).is_err(), "{p}");
            }
        }
        assert_eq!(notes_of(&e, clip).len(), 5);
        assert_eq!(e.session().tracks.len(), 1);
        // Null, like absent, means the selection.
        let r = e.execute("event.select_split_notes", &json!({"velocity_from": 100, "clips": null, "clip": null, "action": "delete"})).unwrap();
        assert_eq!(r["matched"], 3, "{r}");
    }

    /// The preview picks what Select does, and refuses what it refuses.
    #[test]
    fn the_preview_picks_what_select_does() {
        let (mut e, _, clip) = legato_and_staccato();
        let cases = [
            json!({"velocity_from": 100, "length_to": "1/16"}),
            json!({"pitch_from": 40, "pitch_to": 50}),
            json!({"velocity_to": 10}),
            json!({"velocity_from": 100, "invert": true}),
        ];
        for p in cases {
            let preview = super::select_split_preview(e.session(), clip, &p).unwrap();
            let r = e.execute("event.select_split_notes", &p).unwrap();
            let selected: Vec<usize> = serde_json::from_value(r["clips"][0]["indices"].clone()).unwrap();
            assert_eq!(preview, selected, "{p}");
        }
        assert!(super::select_split_preview(e.session(), clip, &json!({"length_to": "short"})).is_err());
    }

    #[test]
    fn chords_from_demo_become_markers() {
        let mut e = crate::demo::demo_engine();
        let keys = e.session().track_by_name("Keys").unwrap().clone();
        let c = keys.clips()[0].clone();
        let before = e.session().markers.len();
        e.execute("edit.select", &json!({"tracks": [keys.id.0], "start": c.start, "end": c.end()})).unwrap();
        let r = e.execute("event.extract_chords", &json!({})).unwrap();
        assert!(!r["chords"].as_array().unwrap().is_empty(), "{r}");
        assert!(e.session().markers.len() > before);
        assert!(e.session().markers.iter().any(|m| m.ruler == 2));
    }

    #[test]
    fn chords_far_down_the_timeline_are_found_without_walking_every_bar() {
        let mut e = crate::demo::demo_engine();
        let keys = e.session().track_by_name("Keys").unwrap().id;
        let far = 1i64 << 39;
        if let Some(p) = e.session_mut().track_mut(keys).and_then(soundcraft_model::Track::playlist_mut) {
            p.clips.iter_mut().for_each(|c| c.start += far);
        }
        let r = e.execute("event.extract_chords", &json!({"tracks": [keys.0], "start": 0, "end": far + 48_000 * 600})).unwrap();
        assert!(!r["chords"].as_array().unwrap().is_empty(), "{r}");
    }

    #[test]
    fn beat_detective_finds_demo_tempo() {
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().clone();
        let c = kick.clips()[0].clone();
        let r = e.execute("event.beat_detective", &json!({"tracks": [kick.id.0], "start": c.start, "end": c.start + 48_000 * 8})).unwrap();
        assert!(r["count"].as_u64().unwrap() > 4, "{r}");
        assert!(r["bpm"].as_f64().is_some());
    }

    /// Clicks every 1/16 at the session's 120 bpm, each a little late, with one eighth-note triplet off every beat.
    fn clicks() -> (Engine, TrackId) {
        let mut e = crate::demo::demo_engine();
        let kick = e.session().track_by_name("Kick").unwrap().id;
        e.session_mut().tempo = Session::default().tempo;
        e.session_mut().tempo.set_tempo(0, 120.0).unwrap();
        let mut data = vec![0.0f32; 48_000 * 4];
        let sixteenths = (0..32).map(|i| i * 6_000 + 240);
        let triplets = (0..8).map(|i| i * 24_000 + 8_000 + 240);
        for at in sixteenths.chain(triplets) {
            for (i, x) in data.iter_mut().skip(at).take(600).enumerate() {
                *x += 0.8 * (-(i as f32) / 80.0).exp() * if i % 8 < 4 { 1.0 } else { -1.0 };
            }
        }
        let id = soundcraft_model::SourceId(9_999);
        let s = e.session_mut();
        let clip = s.track(kick).unwrap().clips()[0].clone();
        let mut source = s.sources.iter().find(|x| Some(x.id) == clip.source()).unwrap().clone();
        (source.id, source.frames) = (id, data.len() as _);
        s.sources.push(source);
        let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![data] };
        s.pool.insert(id, std::sync::Arc::new(soundcraft_model::SourceAudio::new(audio)));
        s.track_mut(kick).unwrap().playlist_mut().unwrap().clips = vec![Clip::audio(clip.id, "Clicks", id, 0, 0, 48_000 * 4)];
        (e, kick)
    }

    #[test]
    fn beat_analysis_keeps_the_hits_on_the_subdivision_asked_for() {
        let (mut e, kick) = clicks();
        // The first click has nothing before it to stand out from, so the detector never reports it.
        let near = |r: &Value, lines: &[i64]| {
            let beats: Vec<i64> = r["beats"].as_array().unwrap().iter().map(|b| b.as_i64().unwrap()).collect();
            assert_eq!(beats.len(), lines.len(), "{beats:?}");
            assert!(beats.iter().zip(lines).all(|(b, l)| (b - l).abs() < 700), "{beats:?} not at {lines:?}");
        };
        let all = e.execute("event.beat_detective", &json!({"tracks": [kick.0], "start": 0, "end": 192_000})).unwrap();
        assert!(all["count"].as_u64().unwrap() > 32, "{all}");
        for (subdivision, step) in [("1/4", 24_000), ("1/8", 12_000), ("1/16", 6_000), ("1/8.", 18_000)] {
            let r = e.execute("event.beat_detective", &json!({"tracks": [kick.0], "start": 0, "end": 192_000, "subdivision": subdivision})).unwrap();
            // As the grid's, dotted lines begin again in every bar.
            let lines = (0..192_000).filter(|x| x % 96_000 % step == 0).skip(1);
            near(&r, &lines.collect::<Vec<_>>());
            assert!((r["bpm"].as_f64().unwrap() - 120.0).abs() < 2.0, "{subdivision}: {r}");
        }
        // The beat and the triplet after it; the sixteenth nearest the last third is too far off.
        let r = e.execute("event.beat_detective", &json!({"tracks": [kick.0], "start": 0, "end": 192_000, "subdivision": "1/8t"})).unwrap();
        near(&r, &(0..192_000).step_by(24_000).flat_map(|x| [x as i64, x as i64 + 8_000]).skip(1).collect::<Vec<_>>());
        // Separating cuts at those only.
        let p = json!({"tracks": [kick.0], "start": 0, "end": 192_000, "subdivision": "1/4", "separate": true});
        e.execute("event.beat_detective", &p).unwrap();
        assert_eq!(e.session().track(kick).unwrap().clips().len(), 8);
        for wrong in [json!("1/7"), json!({"seconds": 1.0}), json!(4)] {
            assert!(e.execute("event.beat_detective", &json!({"tracks": [kick.0], "start": 0, "end": 192_000, "subdivision": wrong})).is_err());
        }
    }

    /// The subdivision's lines are the session's, so on a recording at another tempo they can't tell its tempo.
    #[test]
    fn a_subdivision_leaves_the_tempo_of_a_recording_at_another_one_right() {
        let mut s = Session::default();
        s.tempo.set_tempo(0, 120.0).unwrap();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut x = vec![0.0f32; 48_000 * 15];
        let sixteenth = 48_000.0 * 60.0 / 140.0 / 4.0;
        for i in 1..138 {
            let at = (f64::from(i) * sixteenth) as usize;
            let level = if i % 4 == 0 { 0.9 } else { 0.6 };
            for k in 0..600 {
                x[at + k] = level * (1.0 - k as f32 / 600.0) * (k as f32 * 0.9).sin();
            }
        }
        let end = x.len() as i64;
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![x] };
        let src = crate::io::add_source(&mut s, "clicks", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "clicks", src, 0, 0, end));
        let mut e = Engine::new(s);
        for subdivision in ["1/4", "1/8", "1/16"] {
            let r = e.execute("event.beat_detective", &json!({"tracks": [t.0], "start": 0, "end": end, "subdivision": subdivision})).unwrap();
            assert!((r["bpm"].as_f64().unwrap() - 140.0).abs() < 2.0, "{subdivision}: {r}");
        }
    }

    /// A session with one track that clicks at `at`.
    fn clicks_at(at: &[usize], len: usize) -> (Engine, soundcraft_model::TrackId) {
        let mut s = Session::default();
        s.tempo.set_tempo(0, 120.0).unwrap();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut x = vec![0.0f32; len];
        for at in at {
            for k in 0..600 {
                x[at + k] = 0.8 * (1.0 - k as f32 / 600.0) * (k as f32 * 0.9).sin();
            }
        }
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![x] };
        let src = crate::io::add_source(&mut s, "clicks", buf, None, soundcraft_model::FileFormat::Wav);
        let id = s.new_clip_id();
        crate::edit::place_clip(&mut s, t, Clip::audio(id, "clicks", src, 0, 0, len as i64));
        (Engine::new(s), t)
    }

    /// Dotted eighths begin again in every bar, so the last gap of a 4/4 bar is a third of the others: 90,000 to 96,000.
    #[test]
    fn a_hit_is_judged_by_the_gap_it_lies_in() {
        // Early for the last line by a seventh of the long gap before it, and for the bar by two fifths of the short one.
        for (hit, kept) in [(87_600, true), (93_600, false)] {
            let (mut e, t) = clicks_at(&[hit], 192_000);
            let p = json!({"tracks": [t.0], "start": 0, "end": 192_000, "subdivision": "1/8."});
            let r = e.execute("event.beat_detective", &p).unwrap();
            assert_eq!(r["count"], u32::from(kept), "{hit}: {r}");
        }
    }

    /// With Set Tempo in the same go, the clip is cut on the lines the session gets, not on those it had.
    #[test]
    fn separate_with_set_tempo_cuts_on_the_lines_of_the_new_tempo() {
        let beat = 48_000.0 * 60.0 / 140.0;
        let at: Vec<usize> = (1..30).map(|i| (f64::from(i) * beat) as usize).collect();
        let (mut e, t) = clicks_at(&at, 48_000 * 14);
        let p = json!({"tracks": [t.0], "start": 0, "end": 48_000 * 14, "subdivision": "1/4", "separate": true, "set_tempo": true});
        let r = e.execute("event.beat_detective", &p).unwrap();
        assert!((r["bpm"].as_f64().unwrap() - 140.0).abs() < 1.0, "{r}");
        assert_eq!(e.session().track(t).unwrap().clips().len(), at.len() + 1, "{r}");
    }

    /// The analysis-only option lays the lines on the detected tempo, as Set Tempo does, and leaves the session alone.
    #[test]
    fn a_tempo_preview_uses_the_new_lines_without_changing_the_session() {
        let beat = 48_000.0 * 60.0 / 140.0;
        let at: Vec<usize> = (1..30).map(|i| (f64::from(i) * beat) as usize).collect();
        let (mut e, t) = clicks_at(&at, 48_000 * 14);
        let id = "event.beat_detective_apply";
        let p = json!({"tracks": [t.0], "start": 0, "end": 48_000 * 14, "subdivision": "1/4"});
        let before = e.session().tempo.clone();
        let old = e.execute(id, &p).unwrap();
        let mut preview = p.clone();
        preview["preview_set_tempo"] = json!(true);
        let new = e.execute(id, &preview).unwrap();
        assert!(old["count"].as_u64() < new["count"].as_u64(), "{old} {new}");
        assert_eq!(new["count"].as_u64(), Some(at.len() as u64), "{new}");
        assert_eq!(e.session().tempo, before);
        let mut applied = p;
        applied["set_tempo"] = json!(true);
        assert_eq!(e.execute(id, &applied).unwrap()["beats"], new["beats"], "Apply cuts where the preview listed");
        preview["separate"] = json!(true);
        assert!(e.execute(id, &preview).unwrap_err().to_string().contains("analysis only"));
    }

    /// Points listed on the session's lines are refused when the Apply sets the tempo, and the other way round.
    #[test]
    fn edited_cuts_must_come_from_the_tempo_grid_apply_uses() {
        let beat = 48_000.0 * 60.0 / 140.0;
        let at: Vec<usize> = (1..30).map(|i| (f64::from(i) * beat) as usize).collect();
        let (mut e, t) = clicks_at(&at, 48_000 * 14);
        let id = "event.beat_detective_apply";
        let analysis = json!({"tracks": [t.0], "start": 0, "end": 48_000 * 14, "subdivision": "1/4"});
        let mut on_new_lines = analysis.clone();
        on_new_lines["preview_set_tempo"] = json!(true);
        let session_grid = e.execute(id, &analysis).unwrap();
        let new_grid = e.execute(id, &on_new_lines).unwrap();
        assert_ne!(session_grid["preview_context"], new_grid["preview_context"]);
        let before = e.session_arc();
        for (listed, set_tempo) in [(&session_grid, true), (&new_grid, false)] {
            let mut apply = analysis.clone();
            apply["separate"] = json!(true);
            apply["set_tempo"] = json!(set_tempo);
            apply["separation_points"] = listed["beats"].clone();
            apply["preview_context"] = listed["preview_context"].clone();
            assert!(e.execute(id, &apply).unwrap_err().to_string().contains("preview is stale"));
            assert!(std::sync::Arc::ptr_eq(&e.session_arc(), &before));
        }
        let mut apply = analysis;
        apply["separate"] = json!(true);
        apply["set_tempo"] = json!(true);
        apply["separation_points"] = new_grid["beats"].clone();
        apply["preview_context"] = new_grid["preview_context"].clone();
        assert_eq!(e.execute(id, &apply).unwrap()["separated"].as_u64(), Some(at.len() as u64));
    }

    /// Hits on two tracks closer than 30 ms count as one, but the one on the line is the one to keep.
    #[test]
    fn a_hit_just_before_the_line_does_not_hide_the_one_on_it() {
        let mut s = Session::default();
        let mut track = |shift: usize| {
            let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let mut x = vec![0.0f32; 192_000];
            for beat in 1..8 {
                for k in 0..600 {
                    x[beat * 24_000 - shift + k] = 0.8 * (1.0 - k as f32 / 600.0) * (k as f32 * 0.9).sin();
                }
            }
            let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![x] };
            let src = crate::io::add_source(&mut s, "clicks", buf, None, soundcraft_model::FileFormat::Wav);
            let id = s.new_clip_id();
            crate::edit::place_clip(&mut s, t, Clip::audio(id, "clicks", src, 0, 0, 192_000));
            t
        };
        let (on, early) = (track(0), track(1_000));
        let mut e = Engine::new(s);
        let mut beats = |tracks: Value| {
            let p = json!({"tracks": tracks, "start": 0, "end": 192_000, "subdivision": "1/32"});
            e.execute("event.beat_detective", &p).unwrap()["beats"].clone()
        };
        let alone = beats(json!([on.0]));
        assert_eq!(alone.as_array().unwrap().len(), 7, "{alone}");
        assert_eq!(beats(json!([early.0])), json!([]));
        assert_eq!(beats(json!([on.0, early.0])), alone);
    }

    #[test]
    fn beat_analysis_refuses_only_ranges_truncated_by_the_clip_renderer() {
        let mut session = Session { sample_rate: soundcraft_time::SampleRate::new(96_000).unwrap(), ..Session::default() };
        let wide = session.add_track(TrackKind::Audio, ChannelFormat::Surround71, Some("Wide"));
        let short = session.add_track(TrackKind::Audio, ChannelFormat::Surround71, Some("Short"));
        let source = crate::io::add_source(
            &mut session,
            "Synthetic sample",
            craft_audio::AudioBuffer { sample_rate: 96_000, channels: vec![vec![0.0]] },
            None,
            soundcraft_model::FileFormat::Wav,
        );
        let cap = (soundcraft_mix::MAX_RENDER_SAMPLES / 8) as Samples;
        for (track, length) in [(wide, cap + 1), (short, 1)] {
            let id = session.new_clip_id();
            crate::edit::place_clip(&mut session, track, Clip::audio(id, "Synthetic clip", source, 0, 0, length));
        }
        assert!(cap + 1 < session.sample_rate.samples(f64::from(BEAT_ANALYSIS_MAX_MINUTES) * 60.0));
        let at_limit = Range::new(0, cap);
        let over_limit = Range::new(0, cap + 1);
        // Validate the exact boundary without allocating either full render.
        assert!(check_beat_analysis_render(&session, "event.beat_detective", session.track(wide).unwrap(), at_limit).is_ok());
        assert!(check_beat_analysis_render(&session, "event.beat_detective", session.track(short).unwrap(), over_limit).is_ok());

        let mut engine = Engine::new(session);
        let before = engine.session_arc();
        let revision = engine.revision;
        for (id, apply) in [("event.beat_detective", false), ("event.beat_detective_apply", true)] {
            let params = json!({"tracks": [short.0, wide.0], "start": 0, "end": cap + 1, "separate": apply, "set_tempo": apply});
            let error = engine.execute(id, &params).unwrap_err();
            assert!(error.to_string().contains("`Wide` is too long to analyze"), "{error}");
            assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &before));
            assert_eq!(engine.revision, revision);
            assert!(!engine.can_undo());
        }
    }

    #[test]
    fn beat_analysis_applies_edited_cuts_without_changing_the_tempo_estimate() {
        let mut engine = crate::demo::demo_engine();
        let kick = engine.session().track_by_name("Kick").unwrap();
        let track = kick.id;
        let clip = kick.clips()[0].range();
        let cut = clip.start + 12_345;
        assert!(cut < clip.end);
        let bounds = json!({"tracks": [track.0], "start": clip.start, "end": clip.start + 48_000 * 8});
        let before = engine.session_arc();
        let revision = engine.revision;
        let history = engine.undo_history();
        let analysis = engine.execute("event.beat_detective", &bounds).unwrap();
        assert!(analysis["bpm"].as_f64().is_some());
        assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &before));
        assert_eq!(engine.revision, revision);
        assert_eq!(engine.undo_history(), history);

        let preview = engine.execute("event.beat_detective_apply", &bounds).unwrap();
        assert_eq!(preview["beats"], analysis["beats"]);
        assert!(analysis.get("preview_context").is_none());
        let mut params = bounds.clone();
        params["separate"] = json!(true);
        params["set_tempo"] = json!(true);
        params["preview_context"] = preview["preview_context"].clone();
        params["separation_points"] = json!([cut, bounds["end"]]);
        assert!(engine.execute("event.beat_detective_apply", &params).is_err());
        assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &before));
        assert_eq!(engine.undo_history(), history);

        params["separation_points"] = json!([cut]);
        assert!(engine.execute("event.beat_detective", &params).unwrap_err().to_string().contains("event.beat_detective_apply"));
        let mut obsolete_limit = bounds;
        obsolete_limit["separate"] = json!(true);
        obsolete_limit["limit_separation_to_preview"] = json!(true);
        assert!(engine.execute("event.beat_detective", &obsolete_limit).unwrap_err().to_string().contains("event.beat_detective_apply"));
        assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &before));
        let applied = engine.execute("event.beat_detective_apply", &params).unwrap();
        assert_eq!(applied["separated"], 1);
        assert_eq!(applied["bpm"], analysis["bpm"]);
        assert_eq!(applied["beats"], analysis["beats"]);
        assert!(engine.session().track(track).unwrap().clips().iter().any(|c| c.start == cut));
        assert_eq!(engine.undo_history().len(), history.len() + 1);
        assert!(engine.undo());
        assert!(!engine.session().track(track).unwrap().clips().iter().any(|c| c.start == cut));
    }

    #[test]
    fn edited_beat_cuts_require_the_preview_session_and_revision() {
        let id = "event.beat_detective_apply";
        let mut engine = crate::demo::demo_engine();
        let kick = engine.session().track_by_name("Kick").unwrap();
        let track = kick.id;
        let clip = kick.clips()[0].range();
        let cut = clip.start + 12_345;
        assert!(cut < clip.end);
        let bounds = json!({"tracks": [track.0], "start": clip.start, "end": clip.start + 48_000 * 8});
        let mut params = bounds.clone();
        params["separate"] = json!(true);
        params["separation_points"] = json!([cut]);
        assert!(engine.execute(id, &params).unwrap_err().to_string().contains("require `preview_context`"));

        let preview = engine.execute(id, &bounds).unwrap();
        params["preview_context"] = preview["preview_context"].clone();
        engine.session_mut().name.push_str(" edited");
        let after_edit = engine.session_arc();
        assert!(engine.execute(id, &params).unwrap_err().to_string().contains("preview is stale"));
        assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &after_edit));
        assert!(!engine.can_undo());

        let preview = engine.execute(id, &bounds).unwrap();
        let mut replacement = engine.session().clone();
        replacement.name.push_str(" reopened");
        engine.replace_session(replacement);
        let after_open = engine.session_arc();
        assert_eq!(after_open.track(track).unwrap().clips()[0].range(), clip);
        params["preview_context"] = preview["preview_context"].clone();
        // Use today's revision with the old serial to verify document identity independently.
        params["preview_context"]["revision"] = json!(engine.revision);
        assert!(engine.execute(id, &params).unwrap_err().to_string().contains("preview is stale"));
        assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &after_open));
        assert!(!engine.can_undo());

        let preview = engine.execute(id, &bounds).unwrap();
        params["preview_context"] = preview["preview_context"].clone();
        assert_eq!(engine.execute(id, &params).unwrap()["separated"], 1);
        assert!(engine.undo());
    }

    #[test]
    fn edited_beat_cuts_require_the_preview_host_and_resolved_target() {
        let id = "event.beat_detective_apply";
        let mut engine = crate::demo::demo_engine();
        let kick = engine.session().track_by_name("Kick").unwrap();
        let kick_id = kick.id;
        let snare_id = engine.session().track_by_name("Snare").unwrap().id;
        let clip = kick.clips()[0].range();
        let cut = clip.start + 12_345;
        assert!(cut < clip.end);
        let bounds = json!({"tracks": [kick_id.0, snare_id.0], "start": clip.start, "end": clip.end});
        let preview = engine.execute(id, &bounds).unwrap();

        let mut apply = bounds;
        apply["separate"] = json!(true);
        apply["separation_points"] = json!([cut]);
        apply["preview_context"] = preview["preview_context"].clone();
        let mut prior_host = apply.clone();
        let runtime = preview["preview_context"]["runtime"].as_str().unwrap();
        let other_prefix = if runtime.starts_with('0') { '1' } else { '0' };
        prior_host["preview_context"]["runtime"] = json!(format!("{other_prefix}{}", &runtime[1..]));
        let mut different_tracks = apply.clone();
        different_tracks["tracks"] = json!([kick_id.0]);
        let mut different_bounds = apply.clone();
        different_bounds["start"] = json!(clip.start + 1);
        let mut different_sensitivity = apply.clone();
        different_sensitivity["sensitivity"] = json!(0.7);
        let mut different_subdivision = apply.clone();
        different_subdivision["subdivision"] = json!("1/4");
        let before = engine.session_arc();
        let revision = engine.revision;
        for changed in [prior_host, different_tracks, different_bounds, different_sensitivity, different_subdivision] {
            assert!(engine.execute(id, &changed).unwrap_err().to_string().contains("preview is stale"));
            assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &before));
            assert_eq!(engine.revision, revision);
            assert!(!engine.can_undo());
        }

        apply["tracks"] = json!(["Snare", "Kick", "Snare"]);
        assert!(engine.execute(id, &apply).unwrap()["separated"].as_u64().unwrap() > 0);
        assert!(engine.session().track(kick_id).unwrap().clips().iter().any(|c| c.start == cut));
        assert!(engine.undo());
    }

    #[test]
    fn beat_analysis_preview_limit_refuses_before_cutting_or_setting_tempo() {
        let mut engine = crate::demo::demo_engine();
        let kick = engine.session().track_by_name("Kick").unwrap();
        let track = kick.id;
        let clip = kick.clips()[0].range();
        let sr = engine.session().sample_rate;
        let step = sr.samples(0.04);
        assert!(clip.start + step < clip.end);
        // Supply a deterministic detector result directly to the production apply path.
        let beats: Vec<_> = (1..=BEAT_ANALYSIS_PREVIEW_LIMIT + 1).map(|i| clip.start + i as Samples * step).collect();
        let range = Range::new(clip.start, beats[beats.len() - 1] + 1);
        let before = engine.session_arc();
        let revision = engine.revision;
        let options = BeatAnalysisOptions { separate: true, set_tempo: true, tempo_preview: false, subdivision: None, edited: None };
        let error = apply_beat_analysis(&mut engine, BeatAnalysisCommand::PreviewApply, &[track], range, &beats, options).unwrap_err();
        assert!(error.to_string().contains("Analyze a shorter range"));
        assert!(std::sync::Arc::ptr_eq(&engine.session_arc(), &before));
        assert_eq!(engine.revision, revision);

        let small = json!({"tracks": [track.0], "start": clip.start, "end": clip.start + sr.samples(8.0), "separate": true});
        let applied = engine.execute("event.beat_detective_apply", &small).unwrap();
        assert!(applied["separated"].as_u64().unwrap() > 0, "a small direct Apply still separates its detections");
        assert!(engine.undo());
        assert_eq!(engine.execute("event.beat_detective", &small).unwrap(), applied, "legacy Apply keeps the same small-range results");
    }

    #[test]
    fn beat_analysis_apply_has_its_own_discoverable_contract() {
        let mut engine = Engine::default();
        let commands = engine.execute("engine.commands", &json!({"filter": "event.beat_detective"})).unwrap();
        let commands = commands.as_array().unwrap();
        let analysis = commands.iter().find(|command| command["id"] == "event.beat_detective").unwrap();
        let apply = commands.iter().find(|command| command["id"] == "event.beat_detective_apply").unwrap();
        assert!(!analysis["params"].as_str().unwrap().contains("separation_points"));
        assert!(apply["params"].as_str().unwrap().contains("separation_points"));
        assert_eq!(apply["menu"], json!([]));
    }

    #[test]
    fn extract_chords_survives_huge_note_start() {
        let (mut e, t) = midi_engine();
        let r = e.execute("midi.new_clip", &json!({"track": t.0, "start": 48_000, "end": 96_000})).unwrap();
        let clip = r["clip"].as_u64().unwrap();
        e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": i64::MAX, "length_ticks": 480})).unwrap();
        e.execute("edit.select", &json!({"tracks": [t.0], "start": 0, "end": 96_000})).unwrap();
        let r = e.execute("event.extract_chords", &json!({}));
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn retro_record_huge_start_ticks_stay_in_range() {
        for tk in [i64::MAX, 1_000_000_000_000_000] {
            let (mut e, t) = midi_engine();
            let notes = json!([{"pitch": 60, "start_ticks": tk, "length_ticks": TICKS_PER_QUARTER * 1024}]);
            e.execute("event.retrospective_record", &json!({"track": t.0, "notes": notes})).unwrap();
            let c = e.session().track(t).unwrap().clips()[0].clone();
            assert!(c.start >= 0 && c.length >= 1, "{tk}: {} {}", c.start, c.length);
            assert!(c.start.saturating_add(c.length) <= MAX_POSITION, "{tk}: start {} len {}", c.start, c.length);
        }
    }

    #[test]
    fn move_song_start_moves_tick_material() {
        let (mut e, t) = midi_engine();
        e.execute("event.retrospective_record", &json!({"track": t.0, "notes": [{"pitch": 60, "start_ticks": 0}]})).unwrap();
        e.execute("event.move_song_start", &json!({"to": 48_000})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips()[0].start, 48_000);
        assert_eq!(e.session().edit.value("song.start", 0.0), 48_000.0);
        // A session file can hold a clip that starts before the timeline. Moving later is never refused for it.
        e.session_mut().track_mut(t).unwrap().playlist_mut().unwrap().clips[0].start = -100;
        e.execute("event.move_song_start", &json!({"to": 96_000})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips()[0].start, 47_900);
        assert_eq!(e.execute("event.move_song_start", &json!({"to": 96_000})).unwrap()["changes_lost"], false, "already there");
    }

    #[test]
    fn move_song_start_takes_the_whole_song_along() {
        let (mut e, t) = midi_engine();
        let seconds = |n: i64| n * 48_000;
        e.execute("event.retrospective_record", &json!({"track": t.0, "notes": [{"pitch": 60, "start_ticks": 0}]})).unwrap();
        e.execute("track.playlist_duplicate", &json!({"track": t.0})).unwrap();
        e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": seconds(1), "value": -6.0})).unwrap();
        // One bar of 5/4 between two others.
        e.execute("event.meter", &json!({"numerator": 5, "at": seconds(2)})).unwrap();
        e.execute("event.meter", &json!({"numerator": 3, "at": seconds(2) + 5 * 24_000})).unwrap();
        e.session_mut().key_signatures = vec![(0, "C".into()), (seconds(2), "G".into())];
        let song = |e: &Engine| {
            let s = e.session();
            let tr = s.track(t).unwrap();
            let clips: Vec<Vec<_>> = tr.playlists.iter().map(|pl| pl.clips.iter().map(|c| c.start).collect()).collect();
            let points: Vec<_> = tr.automation.iter().flat_map(|l| l.points.iter().map(|p| p.at)).collect();
            (clips, points, s.tempo.meters().to_vec(), s.key_signatures.clone())
        };
        let before = song(&e);
        e.execute("event.move_song_start", &json!({"to": seconds(4)})).unwrap();
        let after = song(&e);
        assert_eq!(after.0, before.0.iter().map(|pl| pl.iter().map(|at| at + seconds(4)).collect()).collect::<Vec<Vec<_>>>());
        assert_eq!(after.1, before.1.iter().map(|at| at + seconds(4)).collect::<Vec<_>>());
        assert_eq!(after.2.len(), before.2.len());
        assert_eq!(after.3, [(0, "C".into()), (seconds(6), "G".into())]);
        e.execute("event.move_song_start", &json!({"to": 0})).unwrap();
        assert_eq!(song(&e), before);
    }

    #[test]
    fn move_song_start_back_never_piles_clips_up_at_zero() {
        let (mut e, t) = midi_engine();
        e.execute("event.move_song_start", &json!({"to": 96_000})).unwrap();
        for beat in [0, 2] {
            let notes = json!([{"pitch": 60, "start_ticks": beat * TICKS_PER_QUARTER}]);
            e.execute("event.retrospective_record", &json!({"track": t.0, "notes": notes})).unwrap();
        }
        let before = e.session_arc();
        assert!(e.execute("event.move_song_start", &json!({"to": 0})).is_err());
        assert_eq!(e.session().track(t), before.track(t));
    }

    /// The clip in the way can be out of sight: the refusal says where it is.
    #[test]
    fn move_song_start_names_the_clip_that_stops_it() {
        let (mut e, t) = midi_engine();
        e.execute("event.move_song_start", &json!({"to": 96_000})).unwrap();
        e.execute("event.retrospective_record", &json!({"track": t.0, "notes": [{"pitch": 60, "start_ticks": 0}]})).unwrap();
        e.execute("track.playlist_new", &json!({"track": t.0})).unwrap();
        let (track, playlist) = (e.session().track(t).unwrap().name.clone(), e.session().track(t).unwrap().playlists[0].name.clone());
        let why = e.execute("event.move_song_start", &json!({"to": 0})).unwrap_err().to_string();
        assert!(why.contains(&track) && why.contains(&format!("playlist {playlist}")), "{why}");
    }

    /// What goes with the time taken away is said when it changed anything, and one Undo brings it all back.
    #[test]
    fn move_song_start_says_when_changes_go() {
        for (id, change) in [
            ("event.tempo", json!({"bpm": 90, "at": 48_000})),
            ("event.meter", json!({"numerator": 3, "at": 96_000})),
            ("automation.set_point", json!({"param": "volume", "at": 48_000, "value": -20.0})),
        ] {
            let (mut e, t) = midi_engine();
            let mut change = change;
            change["track"] = json!(t.0);
            e.execute("event.move_song_start", &json!({"to": 480_000})).unwrap();
            e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": 0, "value": 0.0})).unwrap();
            e.execute("automation.set_point", &json!({"track": t.0, "param": "volume", "at": 480_000, "value": 0.0})).unwrap();
            let moved = e.execute("event.move_song_start", &json!({"to": 240_000})).unwrap();
            assert_eq!(moved["changes_lost"], false, "nothing changed in the time that went");
            e.execute("edit.undo", &json!({})).unwrap();
            e.execute(id, &change).unwrap();
            let before = e.session_arc();
            let moved = e.execute("event.move_song_start", &json!({"to": 240_000})).unwrap();
            assert_eq!(moved["changes_lost"], true, "{id}");
            e.execute("edit.undo", &json!({})).unwrap();
            let (a, b) = (e.session(), &before);
            assert_eq!((&a.tracks, &a.tempo, &a.key_signatures), (&b.tracks, &b.tempo, &b.key_signatures), "{id}");
        }
    }

    #[test]
    fn rtp_and_offsets_are_settings() {
        let (mut e, t) = midi_engine();
        let undo = e.undo_history().len();
        e.execute("event.midi_rtp", &json!({"track": t.0, "transpose": 7})).unwrap();
        assert_eq!(e.session().edit.value(&track_key("rtp", t, "transpose"), 0.0), 7.0);
        let r = e.execute("event.midi_track_offsets", &json!({"track": t.0, "offset": 480})).unwrap();
        assert_eq!(r["offsets"][0]["offset"], 480.0);
        assert_eq!(e.undo_history().len(), undo, "settings are not undo steps");
    }

    #[test]
    fn undo_and_redo_of_an_edit_leave_the_global_midi_offset_as_it_is() {
        let (mut e, _) = midi_engine();
        let global = |e: &mut Engine| e.execute("event.midi_track_offsets", &json!({})).unwrap()["global"].as_f64();
        e.execute("track.new", &json!({})).unwrap();
        e.execute("event.midi_track_offsets", &json!({"global": 480})).unwrap();
        for step in ["edit.undo", "edit.redo"] {
            e.execute(step, &json!({})).unwrap();
            assert_eq!(global(&mut e), Some(480.0), "after {step}");
        }
    }
}
