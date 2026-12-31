//! Send to New Track: a send's destination menu makes the track it feeds. As in Pro Tools, the new
//! track takes the name typed for it, a new internal bus of the same name and width becomes its
//! input, and the send is assigned to that bus, all as one Undo step. Pro Tools also offers Audio and
//! Instrument tracks here, but only Aux Input (and folder) strips play the bus on their input, so an
//! Audio or Instrument track made this way would never hear the send: only Aux Input is made.
use super::{CommandSpec, bad, has_selection, tracks_required};

use crate::no_input::NewTrackInputs;
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, MAX_NAME_CHARS, Route, SEND_SLOTS, Session, TrackId, TrackKind, truncate_chars};

const CMD: &str = "mix.send_new_track";

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "mix.send_new_track",
        "Send to New Track",
        [],
        None,
        "{track?, slot?: 0..9|a..j (first free), kind?: aux, format?: mono|stereo|5.1…, timebase?: samples|ticks, name?, next_to_track?: true, level_db?}",
        has_selection,
        send_new_track
    )]
}

/// Creates the destination track and its bus, then points the send at the bus.
fn send_new_track(e: &mut Engine, p: &Value) -> Result<Value> {
    let source = tracks_required(e, CMD, p)?.first().copied().ok_or_else(|| bad(CMD, "no track"))?;
    // As in Pro Tools, a Master Fader has no sends, and a VCA track only scales other tracks: the mixer
    // never plays the sends of either, so the new track would never hear them.
    match e.session().track(source).map(|t| t.kind) {
        Some(TrackKind::Master) => return Err(bad(CMD, "a Master Fader has no sends; choose another track")),
        Some(TrackKind::Vca) => return Err(bad(CMD, "a VCA track has no sends; choose another track")),
        _ => {}
    }
    let explicit = super::mix::optional_slot(p, CMD, SEND_SLOTS)?;
    // Only an Aux Input is made: a folder's input sums its own tracks, and the other kinds would
    // drop the send's audio.
    let kind = match text(p, "kind")? {
        None => TrackKind::Aux,
        Some(k) => match TrackKind::from_id(k) {
            Some(TrackKind::Aux) => TrackKind::Aux,
            Some(TrackKind::Folder) => return Err(bad(CMD, "a folder's input sums its own tracks; use aux")),
            Some(_) => return Err(bad(CMD, format!("a `{k}` track doesn't play the bus a send feeds; use aux"))),
            None => return Err(bad(CMD, format!("unknown kind `{k}`"))),
        },
    };
    let mut name = text(p, "name")?.map(str::trim).filter(|n| !n.is_empty()).unwrap_or(kind.default_name()).to_string();
    truncate_chars(&mut name, MAX_NAME_CHARS);
    let mut row = json!({"kind": kind.id(), "name": name});
    if let Some(f) = text(p, "format")? {
        ChannelFormat::from_id(f).ok_or_else(|| bad(CMD, format!("unknown format `{f}`")))?;
        row["format"] = json!(f);
    }
    if let Some(t) = text(p, "timebase")? {
        if !matches!(t, "samples" | "ticks") {
            return Err(bad(CMD, format!("unknown timebase `{t}`")));
        }
        row["timebase"] = json!(t);
    }
    let next_to_track = match p.get("next_to_track") {
        None | Some(Value::Null) => true,
        Some(v) => v.as_bool().ok_or_else(|| bad(CMD, "`next_to_track` must be true or false"))?,
    };
    let level = match p.get("level_db") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_f64().ok_or_else(|| bad(CMD, "`level_db` must be a number"))?),
    };
    // Checked before anything is made, so a full or missing source makes nothing.
    let sends = &e.session().track(source).ok_or_else(|| bad(CMD, "no track"))?.mixer.sends;
    let slot = explicit.or_else(|| sends.iter().position(Option::is_none)).ok_or_else(|| bad(CMD, "all send slots are in use"))?;

    let track = super::track::new_track_row(e, &row, &mut NewTrackInputs::default())?
        .first()
        .copied()
        .ok_or_else(|| bad(CMD, "the track was not created"))?;
    let s = e.session_mut();
    let (track_name, format) = s.track(track).map(|t| (t.name.clone(), t.format)).ok_or_else(|| bad(CMD, "the track was not created"))?;
    let name = shared_name(s, track, &track_name);
    let bus = s.add_bus(&name, format);
    if let Some(t) = s.track_mut(track) {
        t.name.clone_from(&name);
        t.mixer.input = Route::Bus(bus);
    }
    if next_to_track {
        place_after(s, track, source);
    }
    let mut send = json!({"track": source.0, "slot": slot, "bus": name});
    if let Some(level) = level {
        send["level_db"] = json!(level);
    }
    super::mix::send(e, &send)?;
    Ok(json!({"track": track, "bus": bus, "slot": slot, "name": name}))
}

/// The text parameter `key`, if given; any other kind of value is an error rather than the default.
fn text<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s)),
        Some(_) => Err(bad(CMD, format!("`{key}` must be text"))),
    }
}

/// The name the new track `track` and its bus share, as in Pro Tools: `base` (the track's name), or
/// `base 2`, `base 3`… when a bus or another track already has it, or routing reads it as Main or
/// no route ("Master", "None"…). Names compare without case, as `Session::bus_by_name` does, so
/// neither name can resolve to an older track or bus, or past the new bus. The number
/// fits within [`MAX_NAME_CHARS`], cutting `base` for it: a session read back cuts longer names,
/// and the cut name could then match the older one.
fn shared_name(s: &Session, track: TrackId, base: &str) -> String {
    let taken = |name: &str| {
        matches!(super::track::parse_route(s, name), Route::Main | Route::None)
            || s.busses.iter().any(|b| b.name.eq_ignore_ascii_case(name))
            || s.tracks.iter().any(|t| t.id != track && t.name.eq_ignore_ascii_case(name))
    };
    // Each number gives a different name, and only so many are taken, so one is free.
    (1..=s.busses.len().saturating_add(s.tracks.len()).saturating_add(2))
        .map(|n| {
            let suffix = if n == 1 { String::new() } else { format!(" {n}") };
            let mut name = base.to_string();
            truncate_chars(&mut name, MAX_NAME_CHARS.saturating_sub(suffix.chars().count()));
            name + &suffix
        })
        .find(|name| !taken(name))
        .unwrap_or_default()
}

/// Moves `track` to just below `source`, and below the tracks inside `source` when it is a folder,
/// into the folder `source` is in, playing through that folder's bus if it has one. Nothing goes
/// below a Master Fader.
fn place_after(s: &mut Session, track: TrackId, source: TrackId) {
    let Some(from) = s.track_index(track) else { return };
    let mut moved = s.tracks.remove(from);
    let folder = s.track(source).and_then(|t| t.folder);
    let mut at = s.track_index(source).map_or(from, |i| i.saturating_add(1));
    while s.tracks.get(at).is_some_and(|t| inside(s, t.folder, source)) {
        at += 1;
    }
    let first_master = s.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(s.tracks.len());
    moved.folder = folder;
    // As `track.move_to_folder` does, so the folder's mute, fader and inserts reach the new track.
    if moved.mixer.output == Route::Main
        && let Some(bus) = folder.and_then(|f| super::track::folder_bus(s, f))
    {
        moved.mixer.output = bus;
    }
    s.tracks.insert(at.min(first_master), moved);
}

/// Whether a track whose folder is `folder` sits somewhere inside `source`. Each step goes one
/// folder up, at most once per track, so a damaged session with a folder cycle still ends.
fn inside(s: &Session, mut folder: Option<TrackId>, source: TrackId) -> bool {
    for _ in 0..s.tracks.len() {
        match folder {
            Some(f) if f == source => return true,
            Some(f) => folder = s.track(f).and_then(|t| t.folder),
            None => return false,
        }
    }
    false
}

#[cfg(test)]
mod tests;
