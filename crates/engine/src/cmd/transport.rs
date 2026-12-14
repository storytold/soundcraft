//! Transport commands. They update the session's stopped playhead and queue requests for the
//! host's audio engine (which may be absent when headless).
use super::{CommandSpec, always, bad, f64_or, position_param, str_param};

use crate::{Engine, Result, TransportRequest, cmd};
use serde_json::{Value, json};
use soundcraft_time::Range;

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
        cmd!(noundo "transport.audition", "Audition Selection", [], None, "{part: pre_roll|post_roll|start|start_with_pre_roll|end|end_with_post_roll} — shortcuts: Alt+Left (pre-roll), Cmd+Right (post-roll), Cmd+Left (start), Cmd+Alt+Left (start with pre-roll), Alt+Right (end), Cmd+Alt+Right (end with post-roll); Cmd is Ctrl off macOS", always, audition),
        cmd!(noundo "transport.rtz", "Return to Zero", [], Some("Home"), "{}", always, |e, _| locate(e, 0)),
        cmd!(noundo "transport.go_to_end", "Go to End", [], Some("End"), "{}", always, |e, _| { let end = e.session().content_end(); locate(e, end) }),
        cmd!(noundo "transport.rewind", "Rewind", [], None, "{seconds?: 1}", always, |e, p| {
            let s = e.session();
            let d = s.sample_rate.samples(f64_or(p, "seconds", 1.0).clamp(0.0, 86_400.0));
            let at = (cur(e) - d).max(0);
            locate(e, at)
        }),
        cmd!(noundo "transport.fast_forward", "Fast Forward", [], None, "{seconds?: 1}", always, |e, p| {
            let s = e.session();
            let d = s.sample_rate.samples(f64_or(p, "seconds", 1.0).clamp(0.0, 86_400.0));
            let at = cur(e) + d;
            locate(e, at)
        }),
        cmd!(noundo "transport.locate", "Locate", [], None, "{at: position}", always, |e, p| {
            let at = position_param(e, "transport.locate", p, "at")?.ok_or_else(|| bad("transport.locate", "`at` required"))?;
            locate(e, at.max(0))
        }),
        cmd!(noundo "transport.status", "Transport Status", [], None, "{}", always, |e, _| Ok(json!(e.transport))),
    ]
}

fn audition(e: &mut Engine, params: &Value) -> Result<Value> {
    let id = "transport.audition";
    if e.transport.playing || e.transport.recording {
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
    e.transport_requests.push(TransportRequest::Audition(Range { start: from, end: to }));
    Ok(json!({"from": from, "to": to}))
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
