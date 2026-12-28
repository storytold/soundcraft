//! Transport commands. They update the session's stopped playhead and queue requests for the
//! host's audio engine (which may be absent when headless).
use super::{CommandSpec, always, bad, f64_or, position_param};

use crate::io::OverEditLocked;
use crate::{Engine, Result, TransportRequest, cmd};
use serde_json::{Value, json};
use soundcraft_time::{MAX_POSITION, TempoMap, TimeFormat};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "transport.play", "Play", [], Some("Space"), "{from?: position}", always, |e, p| {
            if let Some(at) = position_param(e, "transport.play", p, "from")? {
                e.transport_requests.push(TransportRequest::PlayFrom(at.max(0)));
            } else {
                e.transport_requests.push(TransportRequest::Play);
            }
            Ok(json!({}))
        }),
        cmd!(noundo "transport.stop", "Stop", [], Some("Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Stop); Ok(json!({})) }),
        cmd!(noundo "transport.toggle", "Play/Stop", [], Some("Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::TogglePlay); Ok(json!({})) }),
        cmd!(noundo "transport.record", "Record", [], Some("Cmd+Space"), "{over_edit_locked?: \"keep\"|\"place\"|\"ask\"} — what the pass does with an audio take that would change an edit-locked clip: keep (default) holds it off the timeline (its file stays in the Clip List; see transport.held_takes), place cuts the clip around the take (the pieces stay edit-locked), ask holds it and the window asks at the end of the pass, once no other dialog is open. The call that starts the pass chooses: during a pass the choice is kept and the param only checked; a call queued behind a Stop starts the next pass with its own choice. A MIDI take is recorded into an edit-locked MIDI clip whatever the choice: the clip keeps its place and lock, and its notes over the recorded range give way, as does any other clip over that range (one laid over the locked clip), which is cut around the take. A muted edit-locked MIDI clip does not play, so it is left whole and the take goes over it. A clip with both locks counts as edit-locked; a time-locked clip that is not edit-locked is always cut around the take. Returns the choice in effect for the pass the call starts or ends", always, record),
        cmd!(query "transport.held_takes", "Held Takes", [], None, "{} — the takes the last record pass held because they would change an edit-locked clip: track, start, end, kind (audio: a MIDI take is never held) and the edit-locked clips placing them would cut now (none for a take that would be left out). A take is held until it is placed, the next record pass ends or the session is replaced; once held, its file stays in the Clip List through Undo and Redo until the session is replaced (Clip List › Clear ends that for a take no longer held); Undo or Redo that takes a held take's track away lets that take and its file go", always, held_takes),
        cmd!(
            "transport.place_held_takes",
            "Place Held Takes",
            [],
            None,
            "{} — places the held takes (transport.held_takes), each on the playlist it was recorded on, cutting the edit-locked clips they cover; the pieces stay edit-locked. One undo step. A take is placed whole or not at all; one whose playlist Delete Unused Playlists moved still goes to that playlist, and one whose playlist it deleted goes back to it when Undo brings it back. A take left out stays held. Returns how many clips were placed (`placed`), how many takes were left out because their track, playlist or file is no longer in the session (`left_out`), and how many of the clips placed cut a locked clip (`cut`)",
            has_held_takes,
            place_held
        ),
        cmd!(noundo "transport.pause", "Pause", [], None, "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Pause); Ok(json!({})) }),
        cmd!(noundo "transport.half_speed", "Half-Speed Playback", [], Some("Shift+Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::HalfSpeed); Ok(json!({})) }),
        cmd!(noundo "transport.play_selection", "Play Edit", ["Edit", "Selection"], Some("Alt+["), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::PlaySelection); Ok(json!({})) }),
        cmd!(noundo "transport.rtz", "Return to Zero", [], Some("Home"), "{}", always, |e, _| locate(e, 0)),
        cmd!(noundo "transport.go_to_end", "Go to End", [], Some("End"), "{}", always, |e, _| { let end = e.session().content_end(); locate(e, end) }),
        cmd!(noundo "transport.rewind", "Rewind", [], None, "{seconds?: number} (default: previous bar in Bars|Beats, otherwise 1 second)", always, |e, p| step(e, p, false)),
        cmd!(noundo "transport.fast_forward", "Fast Forward", [], None, "{seconds?: number} (default: next bar in Bars|Beats, otherwise 1 second)", always, |e, p| step(e, p, true)),
        cmd!(noundo "transport.locate", "Locate", [], None, "{at: position}", always, |e, p| {
            let at = position_param(e, "transport.locate", p, "at")?.ok_or_else(|| bad("transport.locate", "`at` required"))?;
            locate(e, at.max(0))
        }),
        cmd!(noundo "transport.status", "Transport Status", [], None, "{}", always, |e, _| Ok(json!(e.transport))),
    ]
}

fn record(e: &mut Engine, p: &Value) -> Result<Value> {
    let over = match p.get("over_edit_locked") {
        None => OverEditLocked::default(),
        Some(v) => v
            .as_str()
            .and_then(OverEditLocked::parse)
            .ok_or_else(|| bad("transport.record", "`over_edit_locked` must be \"keep\", \"place\" or \"ask\""))?,
    };
    // The call that starts the pass chooses; one that ends it (a punch-out) keeps that choice. The
    // request carries the choice, and the host gives it to the pass when the request starts one: a
    // Stop queued before it ends the running pass first, with that pass's choice.
    let (running, choice) = pass_after_queue(e);
    if !running && !e.transport.recording {
        e.over_edit_locked = over;
    }
    e.transport_requests.push(TransportRequest::Record(over));
    Ok(json!({"over_edit_locked": if running { choice } else { over }.name()}))
}

/// Whether a record pass runs once the host has taken the requests queued so far, and the choice
/// over edit-locked clips it then has. A Stop, a Pause, Play/Stop and a session reset end a pass; a
/// Record ends one or starts one with its own choice.
fn pass_after_queue(e: &Engine) -> (bool, OverEditLocked) {
    let (mut running, mut choice) = (e.transport.recording, e.over_edit_locked);
    for r in &e.transport_requests {
        match r {
            TransportRequest::Stop | TransportRequest::Pause | TransportRequest::TogglePlay | TransportRequest::ResetSession => running = false,
            TransportRequest::Record(over) if !running => (running, choice) = (true, *over),
            TransportRequest::Record(_) => running = false,
            _ => {}
        }
    }
    (running, choice)
}

fn held_takes(e: &mut Engine, _: &Value) -> Result<Value> {
    // The names as they are now: a lock or an Undo since the pass changes what placing would cut.
    let held = &e.locked_takes.held;
    let takes: Vec<Value> = held
        .iter()
        .zip(crate::io::edit_locked_names_per_clip(e.session(), held))
        .map(|(h, locked)| {
            let kind = if h.clip.source().is_some() { "audio" } else { "midi" };
            json!({"track": h.track.0, "start": h.clip.start, "end": h.clip.end(), "kind": kind, "edit_locked": locked})
        })
        .collect();
    Ok(json!({"takes": takes}))
}

fn has_held_takes(e: &Engine) -> std::result::Result<(), String> {
    if e.locked_takes.held.is_empty() { Err("no take is held".into()) } else { Ok(()) }
}

fn place_held(e: &mut Engine, _: &Value) -> Result<Value> {
    if e.locked_takes.held.is_empty() {
        return Err(bad("transport.place_held_takes", "no take is held"));
    }
    let done = crate::io::place_held_takes(e);
    Ok(json!({"placed": done.clips.len(), "left_out": done.left_out, "cut": done.cut}))
}

fn step(e: &mut Engine, params: &Value, forward: bool) -> Result<Value> {
    let session = e.session();
    let bars = params.get("seconds").is_none() && session.edit.main_counter == TimeFormat::BarsBeats;
    let position = if bars && !e.transport.playing && e.stopped_bar_step_revision == Some(e.revision) { session.edit.playhead } else { cur(e) };
    let at = if bars {
        adjacent_bar(session, position.clamp(0, MAX_POSITION), forward)
    } else {
        let distance = session.sample_rate.samples(f64_or(params, "seconds", 1.0).clamp(0.0, 86_400.0));
        if forward { position + distance } else { (position - distance).max(0) }
    };
    let result = locate(e, at)?;
    // A stopped locate can move the playhead while retaining a containing selection.
    // Only continue that step until a new edit or transport action chooses an origin.
    e.stopped_bar_step_revision = (bars && !e.transport.playing && !e.session().edit.selection.is_empty()).then_some(e.revision);
    Ok(result)
}

fn adjacent_bar(session: &soundcraft_model::Session, position: i64, forward: bool) -> i64 {
    let tempo = &session.tempo;
    let rate = session.sample_rate;
    // As for the musical grid, correct the inverse in sample space: a bar can round to this
    // sample even when the fractional tick is still before it.
    let mut tick = tempo.samples_to_ticks_f(position, rate).floor() as i64;
    if tempo.tick_to_samples(tick, rate) > position {
        tick -= 1;
    } else if tempo.tick_to_samples(tick + 1, rate) <= position {
        tick += 1;
    }
    let bar = bar_start(tempo, tick);
    let start = tempo.tick_to_samples(bar, rate);
    if forward {
        let end = bar + tempo.meter_at_tick(bar).ticks_per_bar();
        // A meter from a saved map may start before the current bar would otherwise end.
        let next_meter = tempo.meters().iter().find(|meter| meter.tick > bar);
        let target = tempo.tick_to_samples(next_meter.map_or(end, |meter| end.min(meter.tick)), rate);
        if target <= MAX_POSITION { target } else { position }
    } else if start < position {
        start
    } else if bar > 0 {
        tempo.tick_to_samples(bar_start(tempo, bar - 1), rate)
    } else {
        0
    }
}

fn bar_start(tempo: &TempoMap, tick: i64) -> i64 {
    // Beat and tick within the bar stay meaningful even if a renumbered display label saturates.
    let beat = tempo.bar_beat_at_tick(tick);
    tick - (beat.beat - 1) * tempo.meter_at_tick(tick).ticks_per_beat() - beat.tick
}

fn cur(e: &Engine) -> i64 {
    if e.transport.playing { e.transport.position } else { e.session().edit.selection.start }
}

fn locate(e: &mut Engine, at: i64) -> Result<Value> {
    let s = e.session_mut();
    s.edit.playhead = at;
    if s.edit.selection.is_empty() || !s.edit.selection.contains(at) {
        s.edit.selection = soundcraft_time::Range::point(at);
    }
    e.transport_requests.push(TransportRequest::Locate(at));
    Ok(json!({"at": at}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_time::Range;

    fn assert_step(e: &mut Engine, from: i64, command: &str, params: Value, to: i64) {
        e.execute("transport.locate", &json!({"at": from})).unwrap();
        assert_step_with_selection(e, command, params, to, Range::point(to));
    }

    fn assert_step_with_selection(e: &mut Engine, command: &str, params: Value, to: i64, selection: Range) {
        e.transport_requests.clear();
        assert_eq!(e.execute(command, &params).unwrap()["at"], to, "{command}");
        assert_eq!(e.session().edit.playhead, to);
        assert_eq!(e.session().edit.selection, selection);
        assert!(matches!(e.transport_requests.as_slice(), [TransportRequest::Locate(at)] if *at == to));
    }

    fn quarter_bar_selection() -> Engine {
        let mut e = Engine::default();
        e.session_mut().tempo.set_meter(0, 1, 4).unwrap();
        e.execute("view.main_counter", &json!({"format": "bars_beats"})).unwrap();
        e.execute("transport.locate", &json!({"at": 24_000})).unwrap();
        e.execute("edit.select", &json!({"start": 0, "end": 36_000})).unwrap();
        e.transport.position = 30_000;
        e
    }

    #[test]
    fn stopped_bar_steps_continue_from_the_last_locate_inside_the_selection() {
        let mut e = quarter_bar_selection();
        let selection = Range::new(0, 36_000);
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 24_000, selection);
        e.execute("transport.status", &json!({})).unwrap();
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 48_000, Range::point(48_000));

        let mut e = quarter_bar_selection();
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 24_000, selection);
        assert_step_with_selection(&mut e, "transport.rewind", json!({}), 0, selection);
    }

    #[test]
    fn a_new_edit_or_play_request_resets_the_stopped_bar_step_origin() {
        let mut e = quarter_bar_selection();
        let selection = Range::new(0, 36_000);
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 24_000, selection);
        e.execute("edit.select", &json!({"start": 0, "end": 36_000})).unwrap();
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 24_000, selection);
        e.execute("transport.play", &json!({})).unwrap();
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 24_000, selection);
    }

    #[test]
    fn playing_bar_steps_and_seconds_steps_use_their_existing_origins() {
        let mut e = quarter_bar_selection();
        let selection = Range::new(0, 36_000);
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 24_000, selection);
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({"seconds": 0.25}), 12_000, selection);
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 24_000, selection);
        e.execute("view.main_counter", &json!({"format": "samples"})).unwrap();
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 48_000, Range::point(48_000));

        let mut e = quarter_bar_selection();
        e.transport.playing = true;
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 48_000, Range::point(48_000));
    }

    #[test]
    fn implicit_bars_beats_steps_follow_tempo_and_meter_boundaries() {
        let mut e = Engine::default();
        e.execute("view.main_counter", &json!({"format": "bars_beats"})).unwrap();
        let tempo = &mut e.session_mut().tempo;
        tempo.set_tempo(3_840, 60.0).unwrap();
        tempo.set_meter(7_680, 3, 4).unwrap();

        for (from, previous, next) in [
            (0, 0, 96_000),
            (95_999, 0, 96_000),
            (96_000, 0, 288_000),
            (96_001, 96_000, 288_000),
            (288_000, 96_000, 432_000),
            (300_000, 288_000, 432_000),
            (432_000, 288_000, 576_000),
        ] {
            assert_step(&mut e, from, "transport.rewind", json!({}), previous);
            assert_step(&mut e, from, "transport.fast_forward", json!({}), next);
        }
    }

    #[test]
    fn an_exact_bar_sample_can_be_rounded_down_from_a_fractional_position() {
        let mut e = Engine::default();
        e.execute("session.new", &json!({"sample_rate": 8_000})).unwrap();
        e.execute("view.main_counter", &json!({"format": "bars_beats"})).unwrap();
        let tempo = &mut e.session_mut().tempo;
        tempo.set_tempo(0, 999.0).unwrap();
        tempo.set_meter(0, 1, 64).unwrap();

        // A 1/64 bar is 1/16 of a quarter note, or about 30.030 samples here.
        assert_step(&mut e, 299, "transport.fast_forward", json!({}), 300);
        assert_step(&mut e, 300, "transport.fast_forward", json!({}), 330);
        assert_step(&mut e, 300, "transport.rewind", json!({}), 270);
        assert_step(&mut e, 301, "transport.rewind", json!({}), 300);
    }

    #[test]
    fn implicit_bar_steps_stay_in_the_legal_timeline() {
        let mut e = Engine::default();
        e.execute("view.main_counter", &json!({"format": "bars_beats"})).unwrap();
        let last_bar = MAX_POSITION / 96_000 * 96_000;
        assert_step(&mut e, last_bar - 1, "transport.fast_forward", json!({}), last_bar);
        assert_step(&mut e, last_bar, "transport.fast_forward", json!({}), last_bar);
        assert_step(&mut e, MAX_POSITION, "transport.rewind", json!({}), last_bar);
        assert_step(&mut e, MAX_POSITION, "transport.fast_forward", json!({}), MAX_POSITION);
    }

    #[test]
    fn explicit_seconds_and_other_counters_keep_their_steps() {
        let mut e = Engine::default();
        e.execute("view.main_counter", &json!({"format": "bars_beats"})).unwrap();
        assert_step(&mut e, 96_000, "transport.rewind", json!({"seconds": 0.5}), 72_000);
        assert_step(&mut e, 96_000, "transport.fast_forward", json!({"seconds": 1}), 144_000);

        for format in ["min_secs", "timecode", "feet_frames", "samples"] {
            e.execute("view.main_counter", &json!({"format": format})).unwrap();
            assert_step(&mut e, 96_000, "transport.rewind", json!({}), 48_000);
            assert_step(&mut e, 96_000, "transport.fast_forward", json!({}), 144_000);
        }
    }
}
