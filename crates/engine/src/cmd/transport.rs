//! Transport commands. They update the session's stopped playhead and queue requests for the
//! host's audio engine (which may be absent when headless).
use super::{CommandSpec, always, bad, bool_or, f64_or, position_param};

use crate::{Engine, EngineError, Result, TransportRequest, cmd};
use serde_json::{Value, json};
use soundcraft_time::{MAX_POSITION, TempoMap, TimeFormat};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "transport.play", "Play", [], Some("Space"), "{from?: position} — with `from`, playback starts over there, so a recording has to be stopped first", always, |e, p| {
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
        cmd!(noundo "transport.record", "Record", [], Some("Cmd+Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Record); Ok(json!({})) }),
        cmd!(noundo "transport.cancel_take", "Cancel Record Take", [], Some("Cmd+."), "{} — while recording, stops and discards the take (Loop Record: every pass); while only playing, stops; stopped, does nothing. Only the person may send it", always, |e, _| cancel_take(e)),
        cmd!(noundo "transport.pause", "Pause", [], None, "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Pause); Ok(json!({})) }),
        // The Record buttons: from stop they arm (Record Ready); `transport.record` records now.
        cmd!(noundo "transport.record_ready", "Record Ready", [], None, "{} — from stop, arms or disarms the transport (Play starts the pass); while playing or recording, as transport.record", always, |e, _| { e.transport_requests.push(TransportRequest::RecordReady); Ok(json!({})) }),
        cmd!(noundo "transport.half_speed", "Half-Speed Playback", [], Some("Shift+Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::HalfSpeed); Ok(json!({})) }),
        cmd!(noundo "transport.play_selection", "Play Edit", ["Edit", "Selection"], Some("Alt+["), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::PlaySelection); Ok(json!({})) }),
        cmd!(noundo "transport.rtz", "Return to Zero", [], Some("Home"), "{}", always, |e, _| return_to_zero(e)),
        cmd!(noundo "transport.go_to_end", "Go to End", [], Some("End"), "{}", always, |e, _| { let end = e.session().content_end(); move_to(e, end, TransportRequest::GoToEnd(end)) }),
        cmd!(noundo "transport.rewind", "Rewind", [], None, "{seconds?: number} (default: previous bar in Bars|Beats, 16 frames in Feet+Frames, 1 nominal second aligned to a frame in Timecode, otherwise 1 second)", always, |e, p| step(e, p, false)),
        cmd!(noundo "transport.fast_forward", "Fast Forward", [], None, "{seconds?: number} (default: next bar in Bars|Beats, 16 frames in Feet+Frames, 1 nominal second aligned to a frame in Timecode, otherwise 1 second)", always, |e, p| step(e, p, true)),
        cmd!(noundo "transport.locate", "Locate", [], None, "{at: position, cue?: bool} — a locate during a record pass ends the pass there and the transport plays on from `at`. With cue, the move is a move of the edit selection (as Tab's): during a pass the transport stays put and recording goes on, and the selection applies after Stop; otherwise it is a locate", always, |e, p| {
            let at = position_param(e, "transport.locate", p, "at")?.ok_or_else(|| bad("transport.locate", "`at` required"))?.max(0);
            if bool_or(p, "cue", false) { move_to(e, at, TransportRequest::Cue(at)) } else { locate(e, at) }
        }),
        cmd!(noundo "transport.status", "Transport Status", [], None, "{}", always, |e, _| Ok(json!(e.transport))),
    ]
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
    // An explicit duration still starts at the stopped insertion.
    let position = if counter.is_none() && !e.transport.playing { session.edit.selection.start } else { e.counter_position() };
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
    e.stopped_step_revision = (stopped_step && !e.session().edit.selection.is_empty()).then_some(e.revision);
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

/// Return to Zero. A Record queued before it reads the edit selection only when the host starts
/// its pass: it keeps the selection it was asked with. The selection itself moves now, in order
/// with the commands before and after (and into Restore Last Selection).
fn return_to_zero(e: &mut Engine) -> Result<Value> {
    let asked = e.session().edit.selection;
    for r in e.transport_requests.iter_mut().filter(|r| **r == TransportRequest::Record) {
        *r = TransportRequest::RecordInto(asked);
    }
    move_to(e, 0, TransportRequest::ReturnToZero)
}

/// Move the stopped playhead (and an insertion that does not contain it) to `at`, and queue `request` for the host.
fn move_to(e: &mut Engine, at: i64, request: TransportRequest) -> Result<Value> {
    let s = e.session_mut();
    s.edit.playhead = at;
    if s.edit.selection.is_empty() || !s.edit.selection.contains(at) {
        s.edit.selection = soundcraft_time::Range::point(at);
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
