//! Transport commands. They update the session's stopped playhead and queue requests for the
//! host's audio engine (which may be absent when headless).
use super::{CommandSpec, always, bad, f64_or, position_param};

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
        cmd!(noundo "transport.record", "Record", [], Some("Cmd+Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Record); Ok(json!({})) }),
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

fn step(e: &mut Engine, params: &Value, forward: bool) -> Result<Value> {
    let session = e.session();
    let position = cur(e);
    let at = if params.get("seconds").is_none() && session.edit.main_counter == TimeFormat::BarsBeats {
        adjacent_bar(session, position.clamp(0, MAX_POSITION), forward)
    } else {
        let distance = session.sample_rate.samples(f64_or(params, "seconds", 1.0).clamp(0.0, 86_400.0));
        if forward { position + distance } else { (position - distance).max(0) }
    };
    locate(e, at)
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

    fn assert_step(e: &mut Engine, from: i64, command: &str, params: Value, to: i64) {
        use soundcraft_time::Range;

        e.execute("transport.locate", &json!({"at": from})).unwrap();
        e.transport_requests.clear();
        assert_eq!(e.execute(command, &params).unwrap()["at"], to, "{command} from {from}");
        assert_eq!(e.session().edit.selection, Range::point(to));
        assert!(matches!(e.transport_requests.as_slice(), [TransportRequest::Locate(at)] if *at == to));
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
