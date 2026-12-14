//! Transport commands. They update the session's stopped playhead and queue requests for the
//! host's audio engine (which may be absent when headless).
use super::{CommandSpec, always, bad, bool_or, f64_or, position_param};

use crate::{Engine, Result, TransportRequest, cmd};
use serde_json::{Value, json};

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
        cmd!(noundo "transport.rtz", "Return to Zero", [], Some("Home"), "{}", always, |e, _| return_to_zero(e)),
        cmd!(noundo "transport.go_to_end", "Go to End", [], Some("End"), "{}", always, |e, _| { let end = e.session().content_end(); move_to(e, end, TransportRequest::GoToEnd(end)) }),
        cmd!(noundo "transport.rewind", "Rewind", [], None, "{seconds?: 1}", always, |e, p| {
            let s = e.session();
            let d = s.sample_rate.samples(f64_or(p, "seconds", 1.0).clamp(0.0, 86_400.0));
            let at = (cur(e) - d).max(0);
            move_to(e, at, TransportRequest::Step(at))
        }),
        cmd!(noundo "transport.fast_forward", "Fast Forward", [], None, "{seconds?: 1}", always, |e, p| {
            let s = e.session();
            let d = s.sample_rate.samples(f64_or(p, "seconds", 1.0).clamp(0.0, 86_400.0));
            let at = cur(e) + d;
            move_to(e, at, TransportRequest::Step(at))
        }),
        cmd!(noundo "transport.locate", "Locate", [], None, "{at: position, cue?: bool} — a locate during a record pass ends the pass there and the transport plays on from `at`. With cue, the move is a move of the edit selection (as Tab's): during a pass the transport stays put and recording goes on, and the selection applies after Stop; otherwise it is a locate", always, |e, p| {
            let at = position_param(e, "transport.locate", p, "at")?.ok_or_else(|| bad("transport.locate", "`at` required"))?.max(0);
            if bool_or(p, "cue", false) { move_to(e, at, TransportRequest::Cue(at)) } else { locate(e, at) }
        }),
        cmd!(noundo "transport.status", "Transport Status", [], None, "{}", always, |e, _| Ok(json!(e.transport))),
    ]
}

fn cur(e: &Engine) -> i64 {
    if e.transport.playing { e.transport.position } else { e.session().edit.selection.start }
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

/// Move the stopped playhead (and an insertion point) to `at` and queue `request` for the host.
fn move_to(e: &mut Engine, at: i64, request: TransportRequest) -> Result<Value> {
    let s = e.session_mut();
    s.edit.playhead = at;
    if s.edit.selection.is_empty() || !s.edit.selection.contains(at) {
        s.edit.selection = soundcraft_time::Range::point(at);
    }
    e.transport_requests.push(request);
    Ok(json!({"at": at}))
}
