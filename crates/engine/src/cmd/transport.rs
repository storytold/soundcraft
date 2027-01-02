//! Transport commands. They update the session's stopped playhead and queue requests for the
//! host's audio engine (which may be absent when headless).
use super::{CommandSpec, always, bad, bool_or, f64_or, position_param, str_param};

use crate::{Engine, EngineError, Result, TransportRequest, cmd};
use serde_json::{Value, json};
use soundcraft_time::{MAX_POSITION, Range, TempoMap, TimeFormat};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "transport.play", "Play", [], Some("Space"), "{from?: position, seconds?: number} — with `from`, playback starts over there, so a recording has to be stopped first. Without the window (`soundcraft-cli`, headless MCP) `seconds` is required: it plays that long, or to the end of the timeline selection (the edit selection while linked), and returns when it has stopped", always, |e, p| {
            only_without_window("transport.play", p)?;
            if let Some(at) = position_param(e, "transport.play", p, "from")? {
                if e.records_on() {
                    return Err(EngineError::Disabled("transport.play".into(), "stop recording first".into()));
                }
                e.transport_requests.push(TransportRequest::PlayFrom(at.max(0)));
            } else {
                e.transport_requests.push(TransportRequest::Play);
            }
            Ok(json!({}))
        }),
        cmd!(noundo "transport.stop", "Stop", [], Some("Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Stop); Ok(json!({})) }),
        cmd!(noundo "transport.toggle", "Play/Stop", [], Some("Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::TogglePlay); Ok(json!({})) }),
        cmd!(noundo "transport.record", "Record", [], Some("Cmd+Space"), "{seconds?: number} — without the window (`soundcraft-cli`, headless MCP) `seconds` is required: MIDI from the connected devices is recorded that long, or to the end of the timeline selection (the edit selection while linked), onto the record-enabled MIDI and instrument tracks. The default audio input is recorded onto record-enabled audio tracks the same way, in a saved session, without Loop Record or pre- and post-roll. The reply's `warnings` name the armed audio tracks that can't be recorded, and say when a Record during playback leaves the audio tracks out because no punch mode is on", always, |e, p| { only_without_window("transport.record", p)?; record(e) }),
        cmd!(noundo "transport.cancel_take", "Cancel Record Take", [], Some("Cmd+."), "{} — while recording or in the post-roll after a punch-out, stops and discards the take (Loop Record: every pass); while only playing, stops; stopped, does nothing. Only the person may send it", always, |e, _| cancel_take(e)),
        cmd!(noundo "transport.pause", "Pause", [], None, "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Pause); Ok(json!({})) }),
        // The Record buttons: from stop they arm (Record Ready); `transport.record` records now.
        cmd!(noundo "transport.record_ready", "Record Ready", [], None, "{} — from stop, arms or disarms the transport (Play starts the pass); while playing or recording, as transport.record", always, |e, _| record_ready(e)),
        cmd!(noundo "transport.half_speed", "Half-Speed Playback", [], Some("Shift+Space"), "{} — refused in Record Ready (half-speed recording is not available yet)", always, |e, _| {
            // Armed, it would be a half-speed pass: refused, so scripts see it too.
            if e.record_ready_on() {
                return Err(crate::EngineError::Unsupported(crate::HALF_SPEED_RECORD_REFUSED.into()));
            }
            e.transport_requests.push(TransportRequest::HalfSpeed);
            Ok(json!({}))
        }),
        cmd!(noundo "transport.play_selection", "Play Edit", ["Edit", "Selection"], Some("Alt+["), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::PlaySelection); Ok(json!({})) }),
        cmd!(noundo "transport.audition", "Audition Selection", [], None, "{part: pre_roll|post_roll|start|start_with_pre_roll|end|end_with_post_roll} — shortcuts: Alt+Left (pre-roll), Cmd+Right (post-roll), Cmd+Left (start), Cmd+Alt+Left (start with pre-roll), Alt+Right (end), Cmd+Alt+Right (end with post-roll); Cmd is Ctrl off macOS. With notes selected in the MIDI Editor, the keys Alt+Left and Alt+Right change the notes' length instead of auditioning", always, audition),
        cmd!(noundo "transport.rtz", "Return to Zero", [], Some("Home"), "{}", always, |e, _| return_to_zero(e)),
        cmd!(noundo "transport.go_to_end", "Go to End", [], Some("End"), "{}", always, |e, _| { let end = e.session().content_end(); move_to(e, end, TransportRequest::GoToEnd(end)) }),
        cmd!(noundo "transport.rewind", "Rewind", [], None, "{seconds?: number} (default: previous bar in Bars|Beats, 16 frames in Feet+Frames, 1 nominal second aligned to a frame in Timecode, otherwise 1 second)", always, |e, p| step(e, p, false)),
        cmd!(noundo "transport.fast_forward", "Fast Forward", [], None, "{seconds?: number} (default: next bar in Bars|Beats, 16 frames in Feet+Frames, 1 nominal second aligned to a frame in Timecode, otherwise 1 second)", always, |e, p| step(e, p, true)),
        cmd!(noundo "transport.locate", "Locate", [], None, "{at: position, cue?: bool} — a locate during a record pass ends the pass there and the transport plays on from `at`. With cue, the move is a move of the selection that is played (as Tab's): during a pass the transport stays put and recording goes on, and the selection applies after Stop; otherwise it is a locate", always, |e, p| {
            let at = position_param(e, "transport.locate", p, "at")?.ok_or_else(|| bad("transport.locate", "`at` required"))?.max(0);
            if bool_or(p, "cue", false) { move_to(e, at, TransportRequest::Cue(at)) } else { locate(e, at) }
        }),
        cmd!(noundo "transport.status", "Transport Status", [], None, "{}", always, |e, _| {
            // `paused` as Play would act on it: a pause ends when the selection changes.
            let mut status = json!(e.transport);
            status["paused"] = json!(e.is_paused());
            Ok(status)
        }),
    ]
}

fn audition(e: &mut Engine, params: &Value) -> Result<Value> {
    let id = "transport.audition";
    if super::midi::plays_on(e) || e.records_on() {
        return Err(bad(id, "Stop playback or recording before auditioning."));
    }
    let edit = &e.session().edit;
    let Range { start, end } = edit.selection;
    let pre = edit.pre_roll.max(0);
    let post = edit.post_roll.max(0);
    let (from, to) = match str_param(params, "part") {
        Some("pre_roll") => (start.saturating_sub(pre), start),
        Some("post_roll") => (end, end.saturating_add(post)),
        Some("start") => (start, start.saturating_add(post)),
        Some("start_with_pre_roll") => (start.saturating_sub(pre), start.saturating_add(post)),
        Some("end") => (end.saturating_sub(pre), end),
        Some("end_with_post_roll") => (end.saturating_sub(pre), end.saturating_add(post)),
        _ => return Err(bad(id, "Expected an audition part.")),
    };
    let from = from.max(0);
    if from >= to {
        return Err(bad(id, "The audition range is empty."));
    }
    e.transport_requests.push(TransportRequest::AuditionRange(Range { start: from, end: to }));
    Ok(json!({"from": from, "to": to}))
}

/// Queue a Record. Its reply warns of the record-enabled audio tracks that can't be recorded, and of a
/// punch-in during playback that leaves the audio tracks out: only the punch modes punch audio in on the fly.
/// Judged by where the transport will be once the requests already waiting have run.
fn record(e: &mut Engine) -> Result<Value> {
    let skips_audio =
        super::midi::plays_on(e) && !e.records_on() && crate::io::records_audio(e) && !super::options::punches_audio_on_the_fly(&e.session().edit);
    e.transport_requests.push(TransportRequest::Record);
    let mut reply = super::mix::with_refused_takes(e, json!({}));
    if skips_audio {
        let note = json!(
            "Punch Recording is off: Record during playback does not punch in the audio tracks. Turn on Options › Punch Recording to punch them in."
        );
        match reply.get_mut("warnings").and_then(Value::as_array_mut) {
            Some(warnings) => warnings.push(note),
            None => reply["warnings"] = json!([note]),
        }
    }
    Ok(reply)
}

/// `seconds` of Play and Record is for a caller without the window, which runs the devices itself
/// and never comes here with it. The window goes on until Stop, and says so.
fn only_without_window(id: &str, p: &Value) -> Result<()> {
    if p.get("seconds").is_some() {
        return Err(bad(id, "`seconds` is for playing or recording without the window; here `transport.stop` ends it"));
    }
    Ok(())
}

/// The Record buttons: they name the tracks that can't be recorded, as Record does, unless they only disarm.
fn record_ready(e: &mut Engine) -> Result<Value> {
    e.transport_requests.push(TransportRequest::RecordReady);
    if e.records_on() || e.record_ready_on() { Ok(super::mix::with_refused_takes(e, json!({}))) } else { Ok(json!({})) }
}

/// A cancelled take is gone for good, and its files may lie outside the folders an agent may write to: only the person
/// throws one away. An agent's request, input it queued included, runs with those folders in force.
fn cancel_take(e: &mut Engine) -> Result<Value> {
    if crate::file_access::current().is_some_and(|roots| !roots.is_local()) {
        return Err(bad("transport.cancel_take", "it deletes the take for good, so only the person can do that; `transport.stop` keeps the take"));
    }
    e.transport_requests.push(TransportRequest::CancelTake);
    Ok(json!({}))
}

fn step(e: &mut Engine, params: &Value, forward: bool) -> Result<Value> {
    let session = e.session();
    let counter = params.get("seconds").is_none().then_some(session.edit.main_counter);
    let stopped_step = counter.is_some() && !e.transport.playing;
    // An explicit duration still starts where Play would, which after a Pause is the playhead.
    let position =
        if counter.is_none() && !e.transport.playing && !e.is_paused() { crate::playback_range(session).start } else { e.counter_position() };
    let sr = session.sample_rate;
    let rate = session.frame_rate;
    let at = match counter {
        Some(TimeFormat::BarsBeats) => adjacent_bar(session, position.clamp(0, MAX_POSITION), forward),
        Some(TimeFormat::FeetFrames) => {
            // One foot is 16 frames. Preserve the sample offset up to the last sample
            // of the target frame, which can be shorter at fractional rates.
            let position = position.clamp(0, MAX_POSITION);
            let frame = rate.frames_at(position, sr);
            let offset = position - rate.samples_at_frame(frame, sr);
            let target = if forward { frame + 16 } else { frame - 16 };
            let at = (rate.samples_at_frame(target, sr) + offset).min(rate.samples_at_frame(target + 1, sr) - 1);
            if at > MAX_POSITION { position } else { at.max(0) }
        }
        Some(TimeFormat::Timecode) => {
            // Count a nominal second of frames, not a second of wall time. The
            // timecode of sample zero may itself be partway through a frame.
            let position = position.clamp(0, MAX_POSITION);
            let frame = rate.frames_at(position.saturating_add(session.timecode_start), sr);
            let target = if forward { frame + rate.nominal() } else { frame - rate.nominal() };
            let at = rate.samples_at_frame(target, sr).saturating_sub(session.timecode_start);
            if at > MAX_POSITION { position } else { at.max(0) }
        }
        _ => {
            let distance = sr.samples(f64_or(params, "seconds", 1.0).clamp(0.0, 86_400.0));
            if forward { position + distance } else { (position - distance).max(0) }
        }
    };
    let result = move_to(e, at, TransportRequest::Step(at))?;
    // A stopped locate can move the playhead while retaining a containing selection.
    // Only continue that step until a new edit or transport action chooses an origin.
    e.stopped_step_revision = (stopped_step && !crate::playback_range(e.session()).is_empty()).then_some(e.revision);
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

fn locate(e: &mut Engine, at: i64) -> Result<Value> {
    move_to(e, at, TransportRequest::Locate(at))
}

/// Return to Zero. A Record queued before it reads the selection that is played only when the host starts
/// its pass: it keeps the selection it was asked with. The selection itself moves now, in order
/// with the commands before and after (and into Restore Last Selection).
fn return_to_zero(e: &mut Engine) -> Result<Value> {
    let asked = crate::playback_range(e.session());
    for r in e.transport_requests.iter_mut().filter(|r| **r == TransportRequest::Record) {
        *r = TransportRequest::RecordInto(asked);
    }
    move_to(e, 0, TransportRequest::ReturnToZero)
}

/// Move the stopped playhead (and the selection that is played, when it does not contain it) to `at`, and queue `request`
/// for the host.
fn move_to(e: &mut Engine, at: i64, request: TransportRequest) -> Result<Value> {
    let edit = &mut e.session_mut().edit;
    edit.playhead = at;
    let played = if edit.link_timeline_edit { &mut edit.selection } else { &mut edit.timeline_selection };
    if played.is_empty() || !played.contains(at) {
        *played = soundcraft_time::Range::point(at);
    }
    e.transport_requests.push(request);
    Ok(json!({"at": at}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_time::{FrameRate, Range};

    fn assert_step(e: &mut Engine, from: i64, command: &str, params: Value, to: i64) {
        e.execute("transport.locate", &json!({"at": from})).unwrap();
        assert_step_with_selection(e, command, params, to, Range::point(to));
    }

    fn assert_step_with_selection(e: &mut Engine, command: &str, params: Value, to: i64, selection: Range) {
        e.transport_requests.clear();
        assert_eq!(e.execute(command, &params).unwrap()["at"], to, "{command}");
        assert_eq!(e.session().edit.playhead, to);
        assert_eq!(e.session().edit.selection, selection);
        assert!(matches!(e.transport_requests.as_slice(), [TransportRequest::Step(at)] if *at == to));
    }

    /// Record during playback leaves the armed audio tracks out unless a punch mode is on, and the reply says so.
    /// Judged after the requests already waiting: a Stop before it makes it a Record from stop.
    #[test]
    fn record_during_playback_warns_when_the_audio_tracks_are_not_punched_in() {
        let mut e = Engine::default();
        let tracks = json!([e.execute("track.new", &json!({"name": "Vox"})).unwrap()["tracks"][0]]);
        e.execute("mix.record_arm", &json!({"tracks": tracks, "value": true})).unwrap();
        let warns = |e: &mut Engine, queued: &[TransportRequest]| {
            e.transport_requests = queued.to_vec();
            let reply = e.execute("transport.record", &json!({})).unwrap();
            reply["warnings"].as_array().is_some_and(|w| w.iter().any(|w| w.as_str().is_some_and(|w| w.contains("Punch Recording"))))
        };
        assert!(!warns(&mut e, &[]), "stopped: Record from stop records the audio");
        e.transport.playing = true;
        assert!(warns(&mut e, &[]), "playing, Normal");
        assert!(!warns(&mut e, &[TransportRequest::Stop]), "a Stop first");
        assert!(warns(&mut e, &[TransportRequest::Stop, TransportRequest::Play]), "stopped, then playing again");
        assert!(!warns(&mut e, &[TransportRequest::Record]), "a Record first starts a take, this one ends it");
        e.transport.recording = true;
        assert!(!warns(&mut e, &[]), "recording: this one is the punch-out");
        e.transport.recording = false;
        for id in ["options.quickpunch", "options.trackpunch", "options.destructive_punch"] {
            e.execute(id, &json!({"value": true})).unwrap();
            assert!(!warns(&mut e, &[]), "{id} punches audio in");
        }
        e.execute("options.destructive_punch", &json!({"value": false})).unwrap();
        assert!(warns(&mut e, &[]), "Normal again");
        e.execute("mix.record_arm", &json!({"tracks": tracks, "value": false})).unwrap();
        assert!(!warns(&mut e, &[]), "no audio track is armed");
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

    /// What moves the playhead takes along the selection that is played: the edit selection while the two are linked, else
    /// the timeline selection alone (#1925).
    #[test]
    fn moving_the_playhead_moves_only_the_selection_that_is_played() {
        let (selected, played) = (Range::new(10_000, 20_000), Range::new(48_000, 96_000));
        let end = crate::demo::demo_engine().session().content_end();
        for (id, params, at) in [
            ("transport.locate", json!({"at": 60_000}), 60_000),
            ("transport.locate", json!({"at": 5_000}), 5_000),
            ("transport.rewind", json!({"seconds": 0.5}), 24_000),
            ("transport.fast_forward", json!({"seconds": 1}), 96_000),
            ("transport.rtz", json!({}), 0),
            ("transport.go_to_end", json!({}), end),
        ] {
            for linked in [true, false] {
                let mut e = crate::demo::demo_engine();
                let edit = &mut e.session_mut().edit;
                (edit.selection, edit.timeline_selection) = (if linked { played } else { selected }, played);
                edit.link_timeline_edit = linked;
                e.execute(id, &params).unwrap();
                let edit = &e.session().edit;
                let moved = if played.contains(at) { played } else { Range::point(at) };
                assert_eq!((edit.playhead, edit.timeline_selection), (at, moved), "{id} to {at}, linked: {linked}");
                assert_eq!(edit.selection, if linked { moved } else { selected }, "{id} to {at}, linked: {linked}");
            }
        }
    }

    /// An edit elsewhere can be undone while a place to play or record is marked. The edit selection goes back with the edit.
    #[test]
    fn undo_and_redo_leave_the_unlinked_timeline_selection() {
        let mut e = crate::demo::demo_engine();
        e.execute("options.link_timeline_edit", &json!({"value": false})).unwrap();
        let (edited, selected) = (Range::new(1_000, 2_000), Range::new(5_000, 6_000));
        e.execute("edit.select", &json!({"start": edited.start, "end": edited.end})).unwrap();
        e.execute("track.rename", &json!({"track": "Kick", "name": "Bass drum"})).unwrap();
        e.execute("edit.select", &json!({"start": selected.start, "end": selected.end})).unwrap();
        for (id, selection, start) in [("edit.undo", edited, 480_000), ("edit.redo", selected, 500_000), ("edit.undo", edited, 520_000)] {
            let marked = Range::new(start, 960_000);
            e.execute("edit.select", &json!({"start": marked.start, "end": marked.end, "timeline": true})).unwrap();
            e.execute(id, &json!({})).unwrap();
            assert_eq!((crate::playback_range(e.session()), e.session().edit.selection), (marked, selection), "{id}");
        }
    }

    /// Stop moved the unlinked timeline selection after a take. Undo takes that back with the take, and Redo does it again.
    #[test]
    fn undo_and_redo_of_a_take_go_between_its_range_and_where_stop_went() {
        let mut e = crate::demo::demo_engine();
        e.execute("options.link_timeline_edit", &json!({"value": false})).unwrap();
        let (range, stopped) = (Range::new(48_000, 96_000), Range::point(72_000));
        e.execute("edit.select", &json!({"start": range.start, "end": range.end, "timeline": true})).unwrap();
        e.execute("track.rename", &json!({"track": "Kick", "name": "A step for the take"})).unwrap();
        e.note_pass();
        e.follow_playback(stopped.start);
        for (id, played) in [("edit.undo", range), ("edit.redo", stopped), ("edit.undo", range)] {
            e.execute(id, &json!({})).unwrap();
            assert_eq!(crate::playback_range(e.session()), played, "{id}");
        }
    }

    #[test]
    fn unlinked_counters_and_steps_go_on_inside_the_timeline_selection() {
        let mut e = Engine::default();
        e.execute("view.main_counter", &json!({"format": "min_secs"})).unwrap();
        let (selected, played) = (Range::point(7), Range::new(48_000, 480_000));
        let edit = &mut e.session_mut().edit;
        (edit.selection, edit.timeline_selection, edit.link_timeline_edit) = (selected, played, false);
        assert_eq!(e.counter_position(), 48_000);
        for at in [96_000, 144_000] {
            assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), at, selected);
            assert_eq!((e.counter_position(), e.session().edit.timeline_selection), (at, played));
        }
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
    fn counters_show_a_stopped_step_inside_a_selection_until_the_origin_changes() {
        let mut e = Engine::default();
        e.execute("view.main_counter", &json!({"format": "feet_frames"})).unwrap();
        e.session_mut().frame_rate = FrameRate::Fps24;
        let select = json!({"start": 0, "end": 36_000});
        e.execute("edit.select", &select).unwrap();
        e.execute("transport.fast_forward", &json!({})).unwrap();
        assert_eq!(e.session().edit.selection, Range::new(0, 36_000));
        assert_eq!(e.counter_position(), 32_000);

        e.execute("edit.select", &select).unwrap();
        assert_eq!(e.counter_position(), 0);
        e.execute("transport.fast_forward", &json!({"seconds": 0.25})).unwrap();
        assert_eq!(e.session().edit.playhead, 12_000);
        assert_eq!(e.counter_position(), 0);
        e.transport.playing = true;
        e.transport.position = 15_000;
        assert_eq!(e.counter_position(), 15_000);
    }

    #[test]
    fn feet_frames_moves_a_foot_from_the_current_offset() {
        let mut e = Engine::default();
        e.execute("view.main_counter", &json!({"format": "feet_frames"})).unwrap();
        e.session_mut().frame_rate = FrameRate::Fps24;
        for from in [64_000, 65_234, 96_000] {
            assert_step(&mut e, from, "transport.rewind", json!({}), from - 32_000);
            assert_step(&mut e, from, "transport.fast_forward", json!({}), from + 32_000);
        }
        assert_step(&mut e, 1_234, "transport.rewind", json!({}), 0);

        // At 29.97 fps a foot is 25,625.6 samples. Three steps must reach
        // frame 48, not three times the rounded length of the first foot.
        e.session_mut().frame_rate = FrameRate::Fps29_97;
        let selection = Range::new(0, 60_000);
        e.execute("edit.select", &json!({"start": 0, "end": 60_000})).unwrap();
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 25_626, selection);
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 51_252, selection);
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 76_877, Range::point(76_877));
        // The last sample of frame 1 must stay in frame 17, which is a sample shorter.
        assert_step(&mut e, 3_203, "transport.fast_forward", json!({}), 28_828);
        assert_step(&mut e, 76_877, "transport.rewind", json!({}), 51_252);
    }

    #[test]
    fn timecode_steps_a_nominal_second_on_the_session_frame_grid() {
        let mut e = Engine::default();
        e.execute("view.main_counter", &json!({"format": "timecode"})).unwrap();
        e.session_mut().frame_rate = FrameRate::Fps29_97Drop;
        e.session_mut().timecode_start = 321;
        // Sample 96,000 is inside frame 60. Frames 30 and 90 begin at
        // absolute samples 48,048 and 144,144, before removing the start offset.
        assert_step(&mut e, 96_000, "transport.rewind", json!({}), 48_048 - 321);
        assert_step(&mut e, 96_000, "transport.fast_forward", json!({}), 144_144 - 321);
        assert_step(&mut e, 96_000, "transport.fast_forward", json!({"seconds": 1}), 144_000);
        assert_step(&mut e, 1_234, "transport.rewind", json!({}), 0);
        e.transport.playing = true;
        e.transport.position = 96_000;
        assert_step_with_selection(&mut e, "transport.fast_forward", json!({}), 144_144 - 321, Range::point(144_144 - 321));
    }

    #[test]
    fn explicit_seconds_and_other_counters_keep_their_steps() {
        let mut e = Engine::default();
        for format in ["bars_beats", "feet_frames", "timecode"] {
            e.execute("view.main_counter", &json!({"format": format})).unwrap();
            assert_step(&mut e, 96_000, "transport.rewind", json!({"seconds": 0.5}), 72_000);
            assert_step(&mut e, 96_000, "transport.fast_forward", json!({"seconds": 1}), 144_000);
        }

        for format in ["min_secs", "timecode", "samples"] {
            e.execute("view.main_counter", &json!({"format": format})).unwrap();
            assert_step(&mut e, 96_000, "transport.rewind", json!({}), 48_000);
            assert_step(&mut e, 96_000, "transport.fast_forward", json!({}), 144_000);
        }
    }

    /// An agent can stop a take, which keeps it, but not throw it away.
    #[test]
    fn an_agent_cannot_cancel_the_persons_take() {
        use crate::file_access::{AutomationRoots, confine};
        let mut e = Engine::default();
        confine(Some(&AutomationRoots::none()), || {
            assert!(e.execute("transport.cancel_take", &json!({})).is_err());
            assert!(e.transport_requests.is_empty());
            e.execute("transport.stop", &json!({})).unwrap();
        });
        e.execute("transport.cancel_take", &json!({})).unwrap();
        assert_eq!(e.transport_requests, [TransportRequest::Stop, TransportRequest::CancelTake]);
    }
}
