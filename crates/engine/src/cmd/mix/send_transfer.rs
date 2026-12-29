//! `mix.send_transfer`: a send dragged (or Option-dragged) onto another send slot, on its own
//! track or another.

use super::{Engine, NO_AUDIO_PATH, Result, TrackId, Value, bad, json, slot_of, track_param, track_slot};
use soundcraft_model::{AutoParam, AutomationLane, BusId, Route, SEND_SLOTS, Session, TrackKind};
use std::collections::{HashMap, HashSet};

/// Moves (or copies) a send to another send slot. It keeps its destination, level, pan, pre/post
/// and mute, and its automation lanes (keyed by slot) go with it; whatever the slot held is
/// replaced, with its lanes. A send copied, or moved to another track, that would feed the
/// receiving track's own output back into that track, through busses and the tracks that read
/// them, is refused, as is one to a bus that no longer exists. So is any onto a basic folder, which
/// has no audio path to send from. A move within one track changes no
/// routing, so it is never refused for either.
pub(super) fn send_transfer(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.send_transfer";
    let (t, from) = track_slot(e, p, CMD, SEND_SLOTS)?;
    let to_t = track_param(e, CMD, p, "to_track")?.unwrap_or(t);
    let to = slot_of(p, "to_slot", SEND_SLOTS).ok_or_else(|| bad(CMD, "`to_slot` must be 0..9 or a..j"))?;
    let copy = crate::cmd::flag_param(p, CMD, "copy")?;
    if (t, from) == (to_t, to) {
        return Err(bad(CMD, "the send is already in that slot"));
    }
    let (from8, to8) = (u8::try_from(from).map_err(|_| bad(CMD, "slot"))?, u8::try_from(to).map_err(|_| bad(CMD, "slot"))?);
    let s = e.session();
    let src = s.track(t).ok_or_else(|| bad(CMD, "no track"))?;
    let snd = src.mixer.sends.get(from).cloned().flatten().ok_or_else(|| bad(CMD, "empty slot"))?;
    let dst = s.track(to_t).ok_or_else(|| bad(CMD, "no track"))?;
    if dst.kind == TrackKind::BasicFolder {
        return Err(bad(CMD, NO_AUDIO_PATH));
    }
    if !soundcraft_mix::has_pan_and_sends(dst.kind) {
        return Err(bad(CMD, super::NO_SENDS));
    }
    // A move within its track changes no routing: a send that already loops (a feedback delay) or
    // whose bus is gone can still change slots.
    let reroutes = copy || t != to_t;
    if reroutes && let Route::Bus(bus) = &snd.target {
        let b = s.busses.iter().find(|b| b.id == *bus).ok_or_else(|| bad(CMD, "the send's bus no longer exists"))?;
        // A moved send leaves its slot first, so a move is judged by the routing it ends with.
        let leaving = (!copy).then_some((t, from));
        if feeds(s, *bus, to_t, leaving) {
            return Err(bad(CMD, format!("a send to the {} bus would feed {} back into itself", b.name, dst.name)));
        }
    }
    let lanes: Vec<AutomationLane> = src.automation.iter().filter(|l| send_of(&l.param) == Some(from8)).cloned().collect();
    // A lane left on show for the emptied slot would take Pencil points for whatever goes there next.
    let shown = AutoParam::parse(&src.view).filter(|a| !copy && send_of(a) == Some(from8));
    let s = e.session_mut();
    if !copy && let Some(tr) = s.track_mut(t) {
        if let Some(sl) = tr.mixer.sends.get_mut(from) {
            *sl = None;
        }
        tr.automation.retain(|l| send_of(&l.param) != Some(from8));
        if shown.is_some() {
            tr.view = "volume".into();
        }
    }
    let tr = s.track_mut(to_t).ok_or_else(|| bad(CMD, "no track"))?;
    if let Some(sl) = tr.mixer.sends.get_mut(to) {
        *sl = Some(snd);
    }
    tr.automation.retain(|l| send_of(&l.param) != Some(to8));
    for mut l in lanes {
        l.param = on_slot(&l.param, to8);
        tr.automation.push(l);
    }
    if let Some(a) = shown {
        tr.view = view_id(&on_slot(&a, to8));
    }
    // The slot's send is another one now (the one it held is replaced), and a moved send has left its slot.
    e.replace_send(to_t, to);
    if !copy {
        e.replace_send(t, from);
    }
    Ok(json!({"track": to_t, "slot": to}))
}

/// The send slot a send lane belongs to.
pub(super) fn send_of(a: &AutoParam) -> Option<u8> {
    match a {
        AutoParam::SendLevel(i) | AutoParam::SendPan(i) | AutoParam::SendMute(i) => Some(*i),
        _ => None,
    }
}

/// The same send lane on slot `to` (a send lane, as `send_of` picks them out).
fn on_slot(a: &AutoParam, to: u8) -> AutoParam {
    match a {
        AutoParam::SendPan(_) => AutoParam::SendPan(to),
        AutoParam::SendMute(_) => AutoParam::SendMute(to),
        _ => AutoParam::SendLevel(to),
    }
}

/// A send lane's `view` id, as `AutoParam::parse` reads it (`send_b_level`).
fn view_id(a: &AutoParam) -> String {
    let what = match a {
        AutoParam::SendPan(_) => "pan",
        AutoParam::SendMute(_) => "mute",
        _ => "level",
    };
    format!("send_{}_{what}", char::from(b'a'.saturating_add(send_of(a).unwrap_or(0))))
}

/// Every bus for which [`feeds`] (with no send left out) is true for `track`, found in one pass over the tracks: the
/// busses `track` reads, then backwards the input bus of each reader whose output or a send writes a bus already found.
pub(super) fn busses_feeding(s: &Session, track: TrackId) -> HashSet<BusId> {
    // Each bus a track writes to, with the input busses of the reading tracks that write to it.
    let mut readers_into: HashMap<BusId, Vec<BusId>> = HashMap::new();
    let mut found = HashSet::new();
    let mut todo = Vec::new();
    for tr in s.tracks.iter().filter(|tr| soundcraft_mix::can_play_bus(tr)) {
        let Route::Bus(input) = tr.mixer.input else { continue };
        if tr.id == track && found.insert(input) {
            todo.push(input);
        }
        for r in std::iter::once(&tr.mixer.output).chain(tr.mixer.sends.iter().flatten().map(|x| &x.target)) {
            if let Route::Bus(written) = r {
                readers_into.entry(*written).or_default().push(input);
            }
        }
    }
    while let Some(b) = todo.pop() {
        for &input in readers_into.get(&b).into_iter().flatten() {
            if found.insert(input) {
                todo.push(input);
            }
        }
    }
    found
}

/// Whether audio sent to `bus` can reach `track`: through a track that can play the bus that is its
/// input (an audio track may hear its input at any time) and whose output or sends write another
/// bus, and so on. `leaving` is a send not counted (one being moved off its slot).
pub(super) fn feeds(s: &Session, bus: BusId, track: TrackId, leaving: Option<(TrackId, usize)>) -> bool {
    let mut seen = HashSet::new();
    let mut todo = vec![bus];
    while let Some(b) = todo.pop() {
        if !seen.insert(b) {
            continue;
        }
        for tr in s.tracks.iter().filter(|tr| tr.mixer.input == Route::Bus(b) && soundcraft_mix::can_play_bus(tr)) {
            if tr.id == track {
                return true;
            }
            let sends = tr.mixer.sends.iter().enumerate().filter(|(k, _)| leaving != Some((tr.id, *k))).filter_map(|(_, x)| x.as_ref());
            for r in std::iter::once(&tr.mixer.output).chain(sends.map(|x| &x.target)) {
                if let Route::Bus(next) = r {
                    todo.push(*next);
                }
            }
        }
    }
    false
}
