//! `mix.insert_key`: the bus the key (sidechain) input of an insert listens to.

use super::{Engine, INSERT_SLOTS, Result, Value, bad, json, track_slot};
use soundcraft_model::{BusId, Insert, Session, Track};

/// The parameter that switches a built-in processor's detector to its key input.
pub(super) const EXT_KEY: &str = "ext_key";

/// Key input (sidechain) of a dynamics insert: the bus its detector listens to. A bus that
/// already carries the track's own signal is refused, as it would be a feedback loop.
pub(super) fn insert_key(e: &mut Engine, p: &Value) -> Result<Value> {
    const CMD: &str = "mix.insert_key";
    let (t, slot) = track_slot(e, p, CMD, INSERT_SLOTS)?;
    let s = e.session();
    let tr = s.track(t).ok_or_else(|| bad(CMD, "no track"))?;
    if matches!(tr.kind, soundcraft_model::TrackKind::Master | soundcraft_model::TrackKind::Vca) {
        return Err(bad(CMD, "a master fader's inserts have no key input"));
    }
    let ins = tr.mixer.inserts.get(slot).and_then(Option::as_ref).ok_or_else(|| bad(CMD, "empty slot"))?;
    let id = ins.plugin.clone();
    // A key already there can be taken off whatever became of the plugin.
    let clears = ins.key.is_some() && p.get("bus").is_some_and(Value::is_null);
    if !clears && !soundcraft_mix::takes_key(&id) {
        return Err(bad(
            CMD,
            match crate::cmd::clap::plugin_info(&id) {
                Some(_) => format!("`{id}` has no key input"),
                None => format!("`{id}` is not installed or did not start, so its key input can't be set"),
            },
        ));
    }
    let bus = match p.get("bus") {
        None => return Err(bad(CMD, "`bus` required (a bus name, or null for none)")),
        Some(Value::Null) => None,
        Some(v) => {
            let name = v.as_str().ok_or_else(|| bad(CMD, "`bus` must be a bus name or null"))?;
            // An exact name first: a loaded session can hold busses that differ only in case.
            let exact = s.busses.iter().find(|b| b.name == name);
            let b = exact.or_else(|| s.bus_by_name(name)).ok_or_else(|| bad(CMD, format!("no bus `{name}`")))?;
            if soundcraft_mix::key_feeds_back(s, t, b.id) {
                return Err(bad(CMD, format!("`{}` carries this track's own signal: keying from it would be a feedback loop", b.name)));
            }
            Some((b.id, b.name.clone()))
        }
    };
    let ins =
        e.session_mut().track_mut(t).and_then(|tr| tr.mixer.inserts.get_mut(slot)).and_then(Option::as_mut).ok_or_else(|| bad(CMD, "empty slot"))?;
    ins.key = bus.as_ref().map(|(id, _)| *id);
    switch_detector(ins);
    Ok(json!({"key": bus.map(|(_, name)| name), "ext_key": ins.key.is_some()}))
}

/// Switches a built-in's detector to its key input, or back when it has none. A hosted plugin has
/// a switch of its own, if any, which is left as it is.
fn switch_detector(ins: &mut Insert) {
    if soundcraft_dsp::takes_key(&ins.plugin) {
        ins.params.insert(EXT_KEY.to_string(), if ins.key.is_some() { 1.0 } else { 0.0 });
    }
}

/// Takes the key inputs whose bus `gone` picks off the track's inserts, which listen to their own
/// signal again.
pub(crate) fn clear_keys(t: &mut Track, gone: impl Fn(BusId) -> bool) {
    for ins in t.mixer.inserts.iter_mut().flatten().filter(|i| i.key.is_some_and(&gone)) {
        ins.key = None;
        switch_detector(ins);
    }
}

/// Refuses a command that made a key bus carry its keyed track's own signal, whichever way it
/// changed the routing: a send, an output, an aux input, a folder, a copied insert. The engine
/// then puts the session back as it was. A loop that was already there (a session made elsewhere)
/// refuses nothing, so it can be taken apart.
pub(crate) fn refuse_key_loop(before: &Session, after: &Session, cmd: &str) -> Result<()> {
    match soundcraft_mix::key_loop(after) {
        Some((t, b)) if soundcraft_mix::key_loop(before).is_none() => {
            let track = after.track(t).map_or("?", |t| t.name.as_str());
            let bus = after.bus(b).map_or("?", |b| b.name.as_str());
            Err(bad(cmd, format!("`{bus}` is a key input of `{track}` and would carry its own signal: a feedback loop")))
        }
        _ => Ok(()),
    }
}
