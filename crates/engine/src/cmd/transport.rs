//! Transport commands. They update the session's stopped playhead and queue requests for the
//! host's audio engine (which may be absent when headless).
use super::{CommandSpec, always, bad, f64_or, position_param};

use crate::io::OverEditLocked;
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
        cmd!(noundo "transport.record", "Record", [], Some("Cmd+Space"), "{over_edit_locked?: \"keep\"|\"place\"|\"ask\"} — what the pass does with an audio take that would change an edit-locked clip: keep (default) holds it off the timeline (its file stays in the Clip List; see transport.held_takes), place cuts the clip around the take (the pieces stay edit-locked), ask holds it and the window asks at the end of the pass. The call that starts the pass chooses: during a pass the choice is kept and the param only checked; a call queued behind a Stop starts the next pass with its own choice. A MIDI take is recorded into an edit-locked MIDI clip whatever the choice: the clip keeps its place and lock, and its notes over the recorded range give way, as does any other clip over that range (one laid over the locked clip), which is cut around the take. A clip with both locks counts as edit-locked; a time-locked clip that is not edit-locked is always cut around the take. Returns the choice in effect for the pass the call starts or ends", always, record),
        cmd!(query "transport.held_takes", "Held Takes", [], None, "{} — the takes the last record pass held because they would change an edit-locked clip: track, start, end, kind (audio: a MIDI take is never held) and the edit-locked clips they cover. They are held until the next record pass ends or the session is replaced; while held, a take's file stays in the Clip List through Undo and Redo; Undo or Redo that takes a take's track away lets that take go", always, held_takes),
        cmd!(
            "transport.place_held_takes",
            "Place Held Takes",
            [],
            None,
            "{} — places the held takes (transport.held_takes), each on the playlist it was recorded on, cutting the edit-locked clips they cover; the pieces stay edit-locked. One undo step. A take is placed whole or not at all; one whose playlist Delete Unused Playlists moved still goes to that playlist, and one whose playlist it deleted goes back to it when Undo brings it back. Returns how many clips were placed (`placed`), how many takes were left out because their track, playlist or file is no longer in the session (`left_out`), and how many of the clips placed cut a locked clip (`cut`)",
            has_held_takes,
            place_held
        ),
        cmd!(noundo "transport.pause", "Pause", [], None, "{}", always, |e, _| { e.transport_requests.push(TransportRequest::Pause); Ok(json!({})) }),
        cmd!(noundo "transport.half_speed", "Half-Speed Playback", [], Some("Shift+Space"), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::HalfSpeed); Ok(json!({})) }),
        cmd!(noundo "transport.play_selection", "Play Edit", ["Edit", "Selection"], Some("Alt+["), "{}", always, |e, _| { e.transport_requests.push(TransportRequest::PlaySelection); Ok(json!({})) }),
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
    let takes: Vec<Value> = e
        .locked_takes
        .held
        .iter()
        .map(|h| {
            let kind = if h.clip.source().is_some() { "audio" } else { "midi" };
            json!({"track": h.track.0, "start": h.clip.start, "end": h.clip.end(), "kind": kind, "edit_locked": h.locked})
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
