//! Route a track's output, or one of its sends, into another track's input through an internal
//! bus, in one step (`track.route_to_track`).

use super::{audible_tracks, optional_slot, send};
use crate::cmd::{bad, track_param};
use crate::{Engine, Result};
use serde_json::{Value, json};
use soundcraft_model::{BusId, Route, SEND_SLOTS, Session, TrackId, TrackKind};
use std::collections::HashSet;

/// Why `destination` cannot take `source`'s output or send through a bus, or `None` when it can.
/// A destination is an active track whose strip always plays the bus on its input (an Aux Input or a
/// Routing Folder), whose input is a bus or no input, and which is not the source itself and
/// does not already feed it (no loop).
pub fn route_to_track_refusal(s: &Session, source: TrackId, destination: TrackId) -> Option<&'static str> {
    refusal(s, source, destination, &super::send_transfer::busses_feeding(s, source))
}

/// [`route_to_track_refusal`], given the busses that reach `source` (`busses_feeding`), so a list of
/// destinations finds them once.
fn refusal(s: &Session, source: TrackId, destination: TrackId, feeding: &HashSet<BusId>) -> Option<&'static str> {
    let Some(d) = s.track(destination) else { return Some("no such track") };
    if destination == source {
        return Some("a track cannot feed its own input");
    }
    if !matches!(d.kind, TrackKind::Aux | TrackKind::Folder) {
        return Some("the destination must be an Aux Input or Routing Folder track");
    }
    if d.inactive {
        return Some("the track is inactive");
    }
    let loops = match d.mixer.input {
        // Whatever plays the bus (the destination, or a track sharing its input) reaches the source.
        Route::Bus(bus) => feeding.contains(&bus),
        // The bus would be new and only the destination reads it: its output and sends lead on.
        Route::None => std::iter::once(&d.mixer.output)
            .chain(d.mixer.sends.iter().flatten().map(|x| &x.target))
            .any(|r| matches!(r, Route::Bus(bus) if feeding.contains(bus))),
        _ => return Some("the track's input must be a bus or no input"),
    };
    if loops {
        return Some("it already feeds the source track, so routing to it would make a loop");
    }
    None
}

/// Whether tracks of `kind` have an output `track.route_to_track` can route. A Master fader's goes to a path or a bus only.
pub fn output_routes_to_track(kind: TrackKind) -> bool {
    !matches!(kind, TrackKind::Master | TrackKind::Vca)
}

/// The tracks `source`'s Track submenu lists, in track order.
pub fn route_to_track_destinations(s: &Session, source: TrackId) -> Vec<TrackId> {
    let feeding = super::send_transfer::busses_feeding(s, source);
    s.tracks.iter().map(|t| t.id).filter(|&d| refusal(s, source, d, &feeding).is_none()).collect()
}

/// A bus name built on `base` (the destination track's name) that no bus, other track or output
/// path uses and routing does not read as a built-in route or a hardware input or MIDI input:
/// `base`, then `base 2`, …. A `base` that reads as a hardware input or MIDI input ("In 1", "MIDI:*:Keys")
/// is put behind "Bus " (numbering would keep the prefix), and so is one whose numbered form does ("In" → "In 2"),
/// or no free name would ever be found.
fn free_name(s: &Session, base: &str, destination: TrackId) -> String {
    let taken = |name: &str| {
        s.bus_by_name(name).is_some()
            || s.track_by_name(name).is_some_and(|t| t.id != destination)
            || s.outputs.iter().any(|path| path.name.eq_ignore_ascii_case(name))
            // Routing reads `Main`, `None` and the like as built-in routes, not as this bus.
            || crate::cmd::track::built_in_route(name).is_some()
            // The Input menu submits "In 3" and the MIDI selector "MIDI:…": a bus of that name would answer them.
            || crate::cmd::track::reads_as_hardware_selector(name)
    };
    let base = if crate::cmd::track::reads_as_hardware_selector(base) || crate::cmd::track::reads_as_hardware_selector(&format!("{base} 2")) {
        format!("Bus {base}")
    } else {
        base.to_string()
    };
    std::iter::once(base.clone()).chain((2..).map(|n| format!("{base} {n}"))).find(|name| !taken(name)).unwrap_or(base)
}

/// `track.route_to_track {track?, tracks?, destination, slot?, level_db?}`: the destination's input bus
/// takes the track's output (no `slot`) or the send in `slot`. A send already in `slot` keeps its
/// level, pan, mute and pre/post; a new one starts at `level_db`. A destination on no input gets a
/// new bus named after it (changed when that name is taken or routing reads it as something else,
/// such as `Main` or `In 1`), in its own width. `tracks` routes each of them, or none when one can't go
/// there. One undo step.
pub(super) fn route_to_track(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "track.route_to_track";
    let mut sources = audible_tracks(e, id, p)?;
    if !p.get("tracks").is_some_and(Value::is_array) {
        sources.truncate(1);
    }
    let destination = track_param(e, id, p, "destination")?.ok_or_else(|| bad(id, "`destination` required"))?;
    let slot = optional_slot(p, id, SEND_SLOTS)?;
    let s = e.session();
    for &source in &sources {
        if let Some(why) = route_to_track_refusal(s, source, destination) {
            let name = s.track(destination).map_or_else(String::new, |t| t.name.clone());
            return Err(bad(id, format!("cannot route to `{name}`: {why}")));
        }
        if slot.is_none() && s.track(source).is_some_and(|t| !output_routes_to_track(t.kind)) {
            return Err(bad(id, "this track's output cannot go to a track"));
        }
    }
    let mut result = None;
    for source in sources {
        let routed = route_one(e, p, source, destination, slot)?;
        // The first track may make the bus the others then find.
        result.get_or_insert(routed);
    }
    result.ok_or_else(|| bad(id, "no track"))
}

/// Routes `source`, which [`route_to_track_refusal`] lets through, to `destination`.
fn route_one(e: &mut Engine, p: &Value, source: TrackId, destination: TrackId, slot: Option<usize>) -> Result<Value> {
    let id = "track.route_to_track";
    let s = e.session();
    // Already routed there: change nothing, so it is no edit (no undo step, no lost redo, no unsaved mark).
    if let Some(Route::Bus(bus)) = s.track(destination).map(|t| &t.mixer.input)
        && let Some(found) = s.bus(*bus)
        && let Some(t) = s.track(source)
        && match slot {
            None => t.mixer.output == Route::Bus(*bus),
            Some(slot) => t.mixer.sends.get(slot).and_then(Option::as_ref).is_some_and(|x| x.target == Route::Bus(*bus)),
        }
    {
        return Ok(json!({"bus": found.name, "created": false, "destination": destination.0, "slot": slot}));
    }
    let s = e.session_mut();
    let (bus, created) = match s.track(destination).map(|t| (t.mixer.input.clone(), t.name.clone(), t.format)) {
        Some((Route::Bus(bus), ..)) => (bus, false),
        Some((_, name, format)) => {
            let bus_name = free_name(s, &name, destination);
            let bus = s.add_bus(&bus_name, format);
            if let Some(d) = s.track_mut(destination) {
                d.mixer.input = Route::Bus(bus);
            }
            (bus, true)
        }
        None => return Err(bad(id, "no such track")),
    };
    let bus_name = s.busses.iter().find(|b| b.id == bus).map(|b| b.name.clone()).ok_or_else(|| bad(id, "the destination's bus is missing"))?;
    match slot {
        None => {
            if let Some(t) = s.track_mut(source) {
                t.mixer.output = Route::Bus(bus);
            }
        }
        Some(slot) => {
            let mut sp = json!({"track": source.0, "slot": slot, "bus": bus_name});
            let new_send = s.track(source).is_some_and(|t| t.mixer.sends.get(slot).is_some_and(Option::is_none));
            if new_send && let Some(level) = p.get("level_db") {
                sp["level_db"] = level.clone();
            }
            send(e, &sp)?;
            // `send` finds the bus by name, ignoring case: with two busses whose names differ only in case it
            // can pick the other one. The destination's bus is the one the loop check looked at.
            if let Some(x) = e.session_mut().track_mut(source).and_then(|t| t.mixer.sends.get_mut(slot)).and_then(Option::as_mut) {
                x.target = Route::Bus(bus);
            }
        }
    }
    Ok(json!({"bus": bus_name, "created": created, "destination": destination.0, "slot": slot}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use craft_audio::AudioBuffer;
    use serde_json::json;
    use soundcraft_model::{ChannelFormat, Clip, Route, SourceAudio, SourceId, TrackId, TrackKind};
    use std::sync::Arc;

    fn id(e: &Engine, name: &str) -> TrackId {
        e.session().track_by_name(name).unwrap().id
    }

    fn input(e: &Engine, name: &str) -> Route {
        e.session().track_by_name(name).unwrap().mixer.input.clone()
    }

    /// Gtr (audio), Verb (Aux Input, no input), Room (Aux Input on bus "Room Bus"), Keys (audio).
    fn engine() -> Engine {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Gtr", "format": "mono"})).unwrap();
        e.execute("track.new", &json!({"name": "Verb", "kind": "aux", "format": "stereo"})).unwrap();
        e.execute("track.new", &json!({"name": "Room", "kind": "aux", "format": "stereo"})).unwrap();
        e.execute("track.new", &json!({"name": "Keys"})).unwrap();
        e.execute("track.input", &json!({"tracks": [id(&e, "Verb").0], "input": "none"})).unwrap();
        e.execute("track.input", &json!({"tracks": [id(&e, "Room").0], "input": "Room Bus", "create_bus": true})).unwrap();
        e
    }

    #[test]
    fn a_destination_on_no_input_gets_a_bus_named_after_it_in_one_undo_step() {
        let mut e = engine();
        let (gtr, verb) = (id(&e, "Gtr"), id(&e, "Verb"));
        let busses = e.session().busses.len();
        let r = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": verb.0})).unwrap();
        assert_eq!(r["bus"], "Verb");
        assert_eq!(r["created"], true);
        let bus = e.session().bus_by_name("Verb").unwrap();
        assert_eq!(bus.format, ChannelFormat::Stereo, "the bus takes the destination's width");
        assert_eq!(input(&e, "Verb"), Route::Bus(bus.id));
        assert_eq!(e.session().track(gtr).unwrap().mixer.output, Route::Bus(bus.id));
        assert!(e.undo());
        assert_eq!(e.session().busses.len(), busses, "one undo removes the bus");
        assert_eq!(input(&e, "Verb"), Route::None);
        assert_eq!(e.session().track(gtr).unwrap().mixer.output, Route::Main);
    }

    #[test]
    fn a_destination_on_a_bus_takes_the_source_on_that_bus_and_a_send_keeps_its_settings() {
        let mut e = engine();
        let (gtr, keys, room) = (id(&e, "Gtr"), id(&e, "Keys"), id(&e, "Room"));
        let before = input(&e, "Room");
        let busses = e.session().busses.len();
        let r = e.execute("track.route_to_track", &json!({"track": keys.0, "destination": room.0})).unwrap();
        assert_eq!((r["bus"].as_str(), r["created"].as_bool()), (Some("Room Bus"), Some(false)));
        assert_eq!(input(&e, "Room"), before, "the destination is unchanged");
        assert_eq!(e.session().busses.len(), busses);
        assert_eq!(e.session().track(keys).unwrap().mixer.output, before);

        // A send: a new one at the given level; re-targeting keeps level, pre/post and mute.
        e.execute("mix.new_bus", &json!({"name": "FX"})).unwrap();
        e.execute("mix.send", &json!({"track": gtr.0, "slot": 2, "bus": "FX", "level_db": -7.0, "pre_fader": true})).unwrap();
        e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": room.0, "slot": "c"})).unwrap();
        let send = e.session().track(gtr).unwrap().mixer.sends[2].clone().unwrap();
        assert_eq!(send.target, before);
        assert_eq!((send.level_db, send.pre_fader), (-7.0, true));
        e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": room.0, "slot": 0, "level_db": -3.0})).unwrap();
        let send = e.session().track(gtr).unwrap().mixer.sends[0].clone().unwrap();
        assert_eq!((send.target, send.level_db), (before, -3.0));
        // `level_db` is only a new send's starting level: an existing one keeps its own.
        e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": room.0, "slot": "c", "level_db": -3.0})).unwrap();
        assert_eq!(e.session().track(gtr).unwrap().mixer.sends[2].as_ref().unwrap().level_db, -7.0);
        assert_eq!(e.session().track(gtr).unwrap().mixer.output, Route::Main, "a send leaves the output alone");
    }

    /// A destination named like a built-in route gets a numbered bus, so routing by name finds it.
    #[test]
    fn a_destination_named_like_a_built_in_route_gets_a_numbered_bus() {
        let mut e = engine();
        let gtr = id(&e, "Gtr");
        e.execute("track.new", &json!({"name": "Main", "kind": "aux", "format": "stereo"})).unwrap();
        let main = id(&e, "Main");
        e.execute("track.input", &json!({"tracks": [main.0], "input": "none"})).unwrap();
        let r = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": main.0, "slot": 0})).unwrap();
        assert_eq!(r["bus"], "Main 2");
        let bus = e.session().bus_by_name("Main 2").unwrap().id;
        assert_eq!(input(&e, "Main"), Route::Bus(bus));
        assert_eq!(e.session().track(gtr).unwrap().mixer.sends[0].as_ref().unwrap().target, Route::Bus(bus));
        let keys = id(&e, "Keys");
        e.execute("track.output", &json!({"tracks": [keys.0], "output": r["bus"]})).unwrap();
        assert_eq!(e.session().track(keys).unwrap().mixer.output, Route::Bus(bus), "the name the Output menu sends");
    }

    /// A destination named like a hardware input or a MIDI selector gets a bus that neither the Input
    /// menu's "In 1" nor the MIDI selector's string can find, so those still pick the hardware input.
    #[test]
    fn a_destination_named_like_a_hardware_input_gets_a_bus_those_names_do_not_find() {
        let mut e = engine();
        let gtr = id(&e, "Gtr");
        e.execute("track.new", &json!({"name": "Synth", "kind": "instrument"})).unwrap();
        let synth = id(&e, "Synth");
        for (n, name) in ["In 1", "in 2-3", "MIDI:*:Keys"].into_iter().enumerate() {
            e.execute("track.new", &json!({"name": name, "kind": "aux", "format": "stereo"})).unwrap();
            let aux = id(&e, name);
            e.execute("track.input", &json!({"tracks": [aux.0], "input": "none"})).unwrap();
            let r = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": aux.0})).unwrap();
            let bus = r["bus"].as_str().unwrap();
            assert_eq!(bus, format!("Bus {name}"), "{n}");
            assert_eq!(input(&e, name), Route::Bus(e.session().bus_by_name(bus).unwrap().id));
            let assigned = e.execute("track.input", &json!({"tracks": [gtr.0], "input": name}));
            if name == "in 2-3" {
                // `In N` is spelled exactly: the recorder reads the channel after "In " only.
                assigned.unwrap_err();
                continue;
            }
            assigned.unwrap();
            assert_eq!(e.session().track(gtr).unwrap().mixer.input, Route::Hardware(name.to_string()), "{name} is still the hardware input");
        }
        e.execute("track.input", &json!({"tracks": [synth.0], "input": "MIDI:*:Keys"})).unwrap();
        assert_eq!(e.session().track(synth).unwrap().mixer.input, Route::Hardware("MIDI:*:Keys".to_string()));
    }

    /// Busses are found by name in any case, so a destination named like a MIDI selector in lower case must not
    /// give its bus that name either: picking the MIDI device would find the bus and be refused.
    #[test]
    fn a_destination_named_like_a_midi_selector_in_lower_case_leaves_the_device_pickable() {
        let mut e = engine();
        let gtr = id(&e, "Gtr");
        e.execute("track.new", &json!({"name": "Synth", "kind": "instrument"})).unwrap();
        e.execute("track.new", &json!({"name": "midi:*:keys", "kind": "aux", "format": "stereo"})).unwrap();
        let (synth, aux) = (id(&e, "Synth"), id(&e, "midi:*:keys"));
        e.execute("track.input", &json!({"tracks": [aux.0], "input": "none"})).unwrap();
        e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": aux.0})).unwrap();
        e.execute("track.input", &json!({"tracks": [synth.0], "input": "MIDI:*:Keys"})).unwrap();
        assert_eq!(e.session().track(synth).unwrap().mixer.input, Route::Hardware("MIDI:*:Keys".to_string()));
    }

    /// Picking where the output (or a send) already goes is no edit: the undo history, the redo
    /// of an undone edit and the unsaved mark are left alone.
    #[test]
    fn routing_where_it_already_goes_is_no_edit() {
        let mut e = engine();
        let (gtr, keys, room) = (id(&e, "Gtr"), id(&e, "Keys"), id(&e, "Room"));
        for slot in [None, Some(1)] {
            let mut p = json!({"track": gtr.0, "destination": room.0});
            if let Some(slot) = slot {
                p["slot"] = json!(slot);
            }
            e.execute("track.route_to_track", &p).unwrap();
            e.execute("mix.mute", &json!({"tracks": [keys.0], "value": true})).unwrap();
            assert!(e.undo());
            assert!(e.can_redo());
            let (undo, revision) = (e.undo_history(), e.revision);
            let r = e.execute("track.route_to_track", &p).unwrap();
            assert_eq!((r["bus"].as_str(), r["created"].as_bool()), (Some("Room Bus"), Some(false)), "{slot:?}");
            assert!(e.can_redo(), "the undone edit can still be redone ({slot:?})");
            assert_eq!((e.undo_history(), e.revision), (undo, revision), "{slot:?}");
            assert!(e.redo());
            assert!(e.undo());
        }
    }

    /// An aux named "In" would be numbered "In 2", "In 3", …, every one of which reads as a hardware input: the
    /// bus goes behind "Bus " and gets a number from there, so the search ends.
    #[test]
    fn a_destination_named_in_with_that_name_taken_gets_a_bus_behind_a_prefix() {
        let mut e = engine();
        let gtr = id(&e, "Gtr");
        e.execute("track.new", &json!({"name": "In", "kind": "aux", "format": "stereo"})).unwrap();
        let aux = id(&e, "In");
        e.execute("track.input", &json!({"tracks": [aux.0], "input": "none"})).unwrap();
        e.execute("mix.new_bus", &json!({"name": "In"})).unwrap();
        let r = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": aux.0})).unwrap();
        assert_eq!(r["bus"], "Bus In");
        // Again, with the aux back on no input and "Bus In" taken too.
        e.execute("track.input", &json!({"tracks": [aux.0], "input": "none"})).unwrap();
        let r = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": aux.0})).unwrap();
        assert_eq!(r["bus"], "Bus In 2");
    }

    /// `track.output` makes a bus for a name that is no input path or MIDI selector, "Midi: Synths" included
    /// (only the exact `MIDI:` is a selector there), instead of storing a hardware route the mixer drops.
    #[test]
    fn track_output_still_makes_a_bus_for_a_name_that_only_looks_like_a_midi_selector() {
        let mut e = engine();
        let gtr = id(&e, "Gtr");
        e.execute("track.output", &json!({"tracks": [gtr.0], "output": "Midi: Synths", "create_bus": true})).unwrap();
        let bus = e.session().bus_by_name("Midi: Synths").expect("a bus was made").id;
        assert_eq!(e.session().track(gtr).unwrap().mixer.output, Route::Bus(bus));
    }

    /// Two busses whose names differ only in case: a send goes to the destination's own bus, not the first one
    /// `mix.send` finds by name.
    #[test]
    fn a_send_goes_to_the_destinations_bus_when_another_differs_only_in_case() {
        let mut e = engine();
        let gtr = id(&e, "Gtr");
        let (upper, lower) = {
            let s = e.session_mut();
            let (upper, lower) = (s.add_bus("Drums Bus", ChannelFormat::Stereo), s.add_bus("Other Bus", ChannelFormat::Stereo));
            // As two folders named `Drums` and `drums` get them (`add_bus` itself would hand back the first).
            s.busses.iter_mut().find(|b| b.id == lower).unwrap().name = "drums Bus".to_string();
            (upper, lower)
        };
        for (name, bus) in [("Drums", upper), ("drums", lower)] {
            let made = e.execute("track.new", &json!({"name": name, "kind": "aux", "format": "stereo"})).unwrap();
            let t = TrackId(made["tracks"][0].as_u64().unwrap());
            e.session_mut().track_mut(t).unwrap().mixer.input = Route::Bus(bus);
        }
        let lower_aux = e.session().tracks.iter().find(|t| t.name == "drums").unwrap().id;
        let r = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": lower_aux.0, "slot": 0})).unwrap();
        assert_eq!(r["bus"], "drums Bus");
        assert_eq!(e.session().track(gtr).unwrap().mixer.sends[0].as_ref().unwrap().target, Route::Bus(lower));
        assert!(e.undo());
        assert!(e.session().track(gtr).unwrap().mixer.sends[0].is_none(), "one undo step");
    }

    #[test]
    fn ineligible_destinations_are_refused_and_change_nothing() {
        let mut e = engine();
        let (gtr, verb, keys) = (id(&e, "Gtr"), id(&e, "Verb"), id(&e, "Keys"));
        e.execute("track.new", &json!({"name": "Hw", "kind": "aux"})).unwrap();
        e.execute("track.input", &json!({"tracks": [id(&e, "Hw").0], "input": "In 3-4"})).unwrap();
        e.execute("track.new", &json!({"name": "Off", "kind": "aux"})).unwrap();
        e.execute("track.input", &json!({"tracks": [id(&e, "Off").0], "input": "none"})).unwrap();
        let off = id(&e, "Off");
        e.session_mut().track_mut(off).unwrap().inactive = true;
        e.execute("track.new", &json!({"name": "Notes", "kind": "midi"})).unwrap();
        let listed: Vec<String> =
            crate::cmd::route_to_track_destinations(e.session(), gtr).into_iter().map(|t| e.session().track(t).unwrap().name.clone()).collect();
        assert_eq!(listed, ["Verb", "Room"]);
        assert!(!crate::cmd::route_to_track_destinations(e.session(), verb).contains(&verb), "never the source itself");
        let snapshot = serde_json::to_value(&e.session().tracks).unwrap();
        let busses = e.session().busses.len();
        for name in ["Keys", "Hw", "Off", "Notes", "Gtr"] {
            let d = id(&e, name);
            let err = e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": d.0})).unwrap_err().to_string();
            assert!(err.contains("cannot route"), "{name}: {err}");
        }
        assert!(e.execute("track.route_to_track", &json!({"track": gtr.0})).is_err());
        assert!(e.execute("track.route_to_track", &json!({"track": keys.0, "destination": verb.0, "slot": 12})).is_err());
        assert_eq!(serde_json::to_value(&e.session().tracks).unwrap(), snapshot);
        assert_eq!(e.session().busses.len(), busses);
    }

    /// Every track in `tracks` goes there as one undo step, through one new bus; one that can't stops them all.
    #[test]
    fn several_tracks_go_to_one_track_in_one_step() {
        let mut e = engine();
        let (gtr, keys, verb) = (id(&e, "Gtr"), id(&e, "Keys"), id(&e, "Verb"));
        e.execute("track.input", &json!({"track": verb.0, "input": "none"})).unwrap();
        let output = |e: &Engine, t: TrackId| e.session().track(t).unwrap().mixer.output.clone();
        let (before, steps) = ((output(&e, gtr), output(&e, keys)), e.undo_history().len());
        assert!(e.execute("track.route_to_track", &json!({"tracks": [gtr.0, verb.0], "destination": verb.0})).is_err());
        assert_eq!(output(&e, gtr), before.0, "a refused track leaves the others alone");
        let r = e.execute("track.route_to_track", &json!({"tracks": [gtr.0, keys.0], "destination": verb.0})).unwrap();
        assert_eq!(r["created"], true);
        assert!(matches!(output(&e, gtr), Route::Bus(_)));
        assert_eq!((output(&e, gtr), e.session().track(verb).unwrap().mixer.input.clone()), (output(&e, keys), output(&e, keys)));
        assert_eq!(e.undo_history().len(), steps + 1);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!((output(&e, gtr), output(&e, keys)), before);
        // Without a list only one selected track goes.
        e.session_mut().edit.selected_tracks = vec![gtr, keys];
        for p in [json!({"destination": verb.0}), json!({"tracks": null, "destination": verb.0})] {
            e.execute("track.route_to_track", &p).unwrap();
            assert_eq!(output(&e, keys), before.1, "{p}");
            e.execute("edit.undo", &json!({})).unwrap();
        }
    }

    fn routed(e: &mut Engine, source: TrackId, destination: TrackId) -> [bool; 2] {
        [json!({"track": source.0, "destination": destination.0}), json!({"track": source.0, "destination": destination.0, "slot": "b"})]
            .map(|p| e.execute("track.route_to_track", &p).is_ok())
    }

    /// Verb's output reaches Delay through the Delay bus, so routing Delay's output or a send to
    /// Verb would close a loop: refused, and Verb is not in Delay's Track submenu. Verb on a bus
    /// and Verb on no input (the bus would be new) alike.
    #[test]
    fn a_destination_that_feeds_the_source_is_refused() {
        for verb_input in ["Verb Bus", "none"] {
            let mut e = engine();
            let (gtr, verb) = (id(&e, "Gtr"), id(&e, "Verb"));
            e.execute("track.input", &json!({"tracks": [verb.0], "input": verb_input, "create_bus": true})).unwrap();
            e.execute("track.new", &json!({"name": "Delay", "kind": "aux", "format": "stereo"})).unwrap();
            let delay = id(&e, "Delay");
            e.execute("track.input", &json!({"tracks": [delay.0], "input": "Dly Bus", "create_bus": true})).unwrap();
            e.execute("track.output", &json!({"tracks": [verb.0], "output": "Dly Bus"})).unwrap();
            let snapshot = serde_json::to_value(&e.session().tracks).unwrap();
            let busses = e.session().busses.len();
            assert_eq!(routed(&mut e, delay, verb), [false, false], "Verb on {verb_input}");
            let err = e.execute("track.route_to_track", &json!({"track": delay.0, "destination": verb.0})).unwrap_err().to_string();
            assert!(err.contains("loop"), "{err}");
            assert!(!crate::cmd::route_to_track_destinations(e.session(), delay).contains(&verb));
            assert_eq!(serde_json::to_value(&e.session().tracks).unwrap(), snapshot);
            assert_eq!(e.session().busses.len(), busses);
            assert_eq!(routed(&mut e, gtr, verb), [true, true], "a source Verb doesn't reach is fine");
        }
    }

    /// Verb reaches Delay only through a send on a third aux: still a loop, still refused.
    #[test]
    fn a_destination_that_feeds_the_source_through_another_track_is_refused() {
        let mut e = engine();
        let verb = id(&e, "Verb");
        e.execute("track.input", &json!({"tracks": [verb.0], "input": "Verb Bus", "create_bus": true})).unwrap();
        e.execute("track.new", &json!({"name": "Mid", "kind": "aux", "format": "stereo"})).unwrap();
        e.execute("track.new", &json!({"name": "Delay", "kind": "aux", "format": "stereo"})).unwrap();
        let (mid, delay) = (id(&e, "Mid"), id(&e, "Delay"));
        e.execute("track.input", &json!({"tracks": [mid.0], "input": "Mid Bus", "create_bus": true})).unwrap();
        e.execute("track.input", &json!({"tracks": [delay.0], "input": "Dly Bus", "create_bus": true})).unwrap();
        e.execute("track.output", &json!({"tracks": [verb.0], "output": "Mid Bus"})).unwrap();
        e.execute("mix.send", &json!({"track": mid.0, "slot": 0, "bus": "Dly Bus"})).unwrap();
        assert_eq!(routed(&mut e, delay, verb), [false, false]);
        assert!(!crate::cmd::route_to_track_destinations(e.session(), delay).contains(&verb));
        assert!(crate::cmd::route_to_track_destinations(e.session(), delay).contains(&id(&e, "Room")), "an unrelated aux stays listed");
    }

    /// Two aux tracks on one input bus: routing one into the other feeds it its own input.
    #[test]
    fn a_destination_sharing_the_source_input_bus_is_refused() {
        let mut e = engine();
        e.execute("track.new", &json!({"name": "Room 2", "kind": "aux", "format": "stereo"})).unwrap();
        let (room, room2) = (id(&e, "Room"), id(&e, "Room 2"));
        e.execute("track.input", &json!({"tracks": [room2.0], "input": "Room Bus"})).unwrap();
        assert_eq!(routed(&mut e, room, room2), [false, false]);
        assert_eq!(routed(&mut e, room2, room), [false, false]);
        assert!(!crate::cmd::route_to_track_destinations(e.session(), room).contains(&room2));
    }

    /// The destination list finds the busses that reach the source once; each answer is the one
    /// `feeds` gives for that bus.
    #[test]
    fn the_busses_reaching_a_source_are_the_ones_feeds_finds() {
        let mut e = engine();
        let verb = id(&e, "Verb");
        e.execute("track.input", &json!({"tracks": [verb.0], "input": "Verb Bus", "create_bus": true})).unwrap();
        for (name, bus) in [("Mid", "Mid Bus"), ("Delay", "Dly Bus")] {
            e.execute("track.new", &json!({"name": name, "kind": "aux", "format": "stereo"})).unwrap();
            e.execute("track.input", &json!({"tracks": [id(&e, name).0], "input": bus, "create_bus": true})).unwrap();
        }
        e.execute("track.output", &json!({"tracks": [verb.0], "output": "Mid Bus"})).unwrap();
        e.execute("mix.send", &json!({"track": id(&e, "Mid").0, "slot": 0, "bus": "Dly Bus"})).unwrap();
        for source in e.session().tracks.iter().map(|t| t.id) {
            let found = crate::cmd::mix::send_transfer::busses_feeding(e.session(), source);
            for b in &e.session().busses {
                let feeds = crate::cmd::mix::send_transfer::feeds(e.session(), b.id, source, None);
                assert_eq!(found.contains(&b.id), feeds, "{} for {source:?}", b.name);
            }
        }
    }

    #[test]
    fn a_name_taken_by_a_bus_or_track_is_numbered() {
        let mut e = engine();
        e.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
        e.execute("track.new", &json!({"name": "Verb 2"})).unwrap();
        let r = e.execute("track.route_to_track", &json!({"track": id(&e, "Gtr").0, "destination": id(&e, "Verb").0})).unwrap();
        assert_eq!(r["bus"], "Verb 3");
    }

    /// A tone on Gtr is heard through Verb once Gtr's output is routed to it, and only through
    /// Verb: muting Verb silences it.
    #[test]
    fn the_routed_output_plays_through_the_destination() {
        let mut e = engine();
        let (gtr, verb) = (id(&e, "Gtr"), id(&e, "Verb"));
        {
            let s = e.session_mut();
            s.pool.insert(SourceId(77), Arc::new(SourceAudio::new(AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4800]] })));
            let cid = s.new_clip_id();
            s.track_mut(gtr).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(cid, "dc", SourceId(77), 0, 0, 4800));
        }
        e.execute("track.route_to_track", &json!({"track": gtr.0, "destination": verb.0})).unwrap();
        let peak = |e: &Engine| {
            let mut mix = soundcraft_mix::MixEngine::new(48_000.0, 512);
            let mut out = vec![vec![0.0f32; 512]; 2];
            mix.render(e.session(), 0, 512, &mut out);
            out.iter().flatten().fold(0.0f32, |m, x| m.max(x.abs()))
        };
        assert!(peak(&e) > 0.05, "Gtr reaches the main mix through Verb");
        e.execute("mix.mute", &json!({"tracks": [verb.0], "value": true})).unwrap();
        assert!(peak(&e) < 1e-6, "and only through Verb");
        assert_eq!(e.session().track(verb).unwrap().kind, TrackKind::Aux);
    }
}
