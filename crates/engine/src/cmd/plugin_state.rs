//! Third-party plugin state in the session (`mix.insert_state`): the UI reads each live plugin's
//! state right before saving and stores it on its insert (base64), from where the mixer restores
//! it into new instances. A state read from a live instance names that instance's generation
//! (see [`Engine::state_generations`]): it records what the instance already holds. Any other
//! state is a replacement the live instance must take.
use super::{CommandRun, CommandSpec, bad, has_tracks, track_param};
use crate::{Engine, Result};

use serde_json::{Value, json};
use soundcraft_model::{INSERT_SLOTS, b64};

pub fn specs() -> Vec<CommandSpec> {
    vec![CommandSpec {
        id: "mix.insert_state",
        label: "Store Plugin State",
        menu: &[],
        shortcut: None,
        params: "{track, slot: index from 0 | letter from \"a\" | \"instrument\", state: base64 | null, generation?: n, edited?: bool = true, values?: {id: number}, own?: {id: number}, params?: {id: number}} → {bytes, stored}. With `generation` (the live instance's, as the player reports it) the state is what that instance holds, and neither it nor `params` is stored if the slot has since been given another state; without it the state replaces the slot's and the player loads it into a new instance. `edited: false` (with `generation`) says nobody changed the plugin since its state was last read, so it only wrote the same settings differently: a frozen track stays frozen. `values`, used only with `generation`, are the stored values that instance had played with when its state was read (as the player reports them): the session notes that the state holds those that are still stored, and an instance made from it later is not sent them again. `own` are the plugin's own values of parameters that automation drove when the state was read: the state can hold the automation's values for those, and the parameter goes back to its own once no automation drives it. One the insert stores a value for is left out. Without `own`, those kept with the state before go. `params` keys are parameter ids as strings (a numeric hosted id is written as its decimal text); unknown ids and non-finite values are errors, values are clamped and rounded like mix.insert_params. Unlike mix.insert_params, a key is only the exact id and a value only a number, never a name or text: this is the app's capture path, which has both; names and text go through mix.insert_params. The state is not undoable and not journaled (states can be large). `params`, when a value changes, is stored in that same edit as one undo step and is not journaled.",
        enabled: has_tracks,
        run: CommandRun::Immediate(insert_state),
        journal: false,
        undoable: false,
        view: false,
    }]
}

const CMD: &str = "mix.insert_state";

/// `None` = the instrument slot.
fn slot_param(p: &Value) -> Result<Option<usize>> {
    let v = p.get("slot").ok_or_else(|| bad(CMD, "`slot` required"))?;
    if let Some(n) = v.as_u64() {
        return usize::try_from(n).ok().filter(|&n| n < INSERT_SLOTS).map(Some).ok_or_else(|| bad(CMD, "slot out of range"));
    }
    let s = v.as_str().map(|s| s.trim().to_ascii_lowercase()).ok_or_else(|| bad(CMD, "`slot` must be a number or a letter"))?;
    if s == "instrument" {
        return Ok(None);
    }
    match s.as_bytes() {
        [c @ b'a'..=b'z'] if usize::from(c - b'a') < INSERT_SLOTS => Ok(Some(usize::from(c - b'a'))),
        _ => s.parse::<usize>().ok().filter(|&n| n < INSERT_SLOTS).map(Some).ok_or_else(|| bad(CMD, "slot out of range")),
    }
}

fn stored_insert(e: &Engine, track: soundcraft_model::TrackId, slot: Option<usize>) -> Option<&soundcraft_model::Insert> {
    insert_in(e.session(), track, slot)
}

fn insert_in(s: &soundcraft_model::Session, track: soundcraft_model::TrackId, slot: Option<usize>) -> Option<&soundcraft_model::Insert> {
    let tr = s.track(track)?;
    match slot {
        Some(i) => tr.mixer.inserts.get(i).and_then(Option::as_ref),
        None => tr.instrument.as_ref(),
    }
}

pub(crate) fn insert_mut(
    s: &mut soundcraft_model::Session,
    track: soundcraft_model::TrackId,
    slot: Option<usize>,
) -> Option<&mut soundcraft_model::Insert> {
    let tr = s.track_mut(track)?;
    match slot {
        Some(i) => tr.mixer.inserts.get_mut(i).and_then(Option::as_mut),
        None => tr.instrument.as_mut(),
    }
}

impl Engine {
    /// Gives each Undo and Redo snapshot in which this slot's plugin (an insert index or
    /// `soundcraft_mix::INSTRUMENT_SLOT`) holds the state `refused` the state `usable` instead
    /// (`None`: no state). For a state read from a live instance and then refused by a new one, so
    /// that no undo step taken meanwhile brings it back. The document itself is left as it is.
    pub fn replace_state_in_history(&mut self, track: soundcraft_model::TrackId, slot: usize, refused: &[u8], usable: Option<&[u8]>) {
        let slot = (slot != soundcraft_mix::INSTRUMENT_SLOT).then_some(slot);
        let Some(plugin) = stored_insert(self, track, slot).map(|i| i.plugin.clone()) else { return };
        // With what a gesture's step displaced, which cancelling the gesture puts back.
        let displaced = self.merge_start.iter_mut().flat_map(|m| m.redo.iter_mut().chain(&mut m.evicted));
        for h in self.undo.iter_mut().chain(&mut self.redo).chain(displaced) {
            let holds = insert_in(&h.doc, track, slot).is_some_and(|i| i.plugin == plugin && i.state_bytes().as_deref() == Some(refused));
            if holds && let Some(ins) = insert_mut(std::sync::Arc::make_mut(&mut h.doc), track, slot) {
                ins.set_state_bytes(usable.unwrap_or_default());
            }
        }
    }
}

/// `own` as the insert keeps it next to a state: the plugin's own values of parameters a lane drives. One the insert
/// stores a value for returns to that.
pub(crate) fn own_values<'a>(ins: &soundcraft_model::Insert, own: impl Iterator<Item = (&'a str, f32)>) -> std::collections::BTreeMap<String, f32> {
    own.filter(|(id, v)| v.is_finite() && !ins.params.contains_key(*id)).map(|(id, v)| (id.to_owned(), v)).collect()
}

fn state_matches(ins: &soundcraft_model::Insert, state: Option<&[u8]>) -> bool {
    ins.state_bytes().as_deref() == state.filter(|b| !b.is_empty())
}

/// Optional `params` on `mix.insert_state`. Absent or empty stores nothing. Keys are exact
/// parameter ids; values are finite numbers, clamped the same way as `mix.insert_params`. Names
/// and text are deliberately not resolved here: the app's editor capture always has the id and
/// the number, and a name match could store a different parameter than the editor moved.
fn param_writes(e: &Engine, track: soundcraft_model::TrackId, slot: Option<usize>, p: &Value) -> Result<Vec<(String, f32)>> {
    let Some(raw) = p.get("params") else { return Ok(Vec::new()) };
    let obj = raw.as_object().ok_or_else(|| bad(CMD, "`params` must be an object"))?;
    if obj.is_empty() {
        return Ok(Vec::new());
    }
    let ins = stored_insert(e, track, slot).ok_or_else(|| bad(CMD, "empty slot"))?;
    let info = super::clap::plugin_info(&ins.plugin).ok_or_else(|| super::clap::unknown_plugin(CMD, &ins.plugin))?;
    let mut unknown = Vec::new();
    let mut non_numeric = Vec::new();
    for (k, v) in obj {
        if !info.params.iter().any(|x| x.id == k.as_str()) {
            unknown.push(k.as_str());
        } else if v.as_f64().is_none_or(|f| !f.is_finite()) {
            non_numeric.push(k.as_str());
        }
    }
    if !unknown.is_empty() {
        unknown.sort_unstable();
        return Err(bad(CMD, format!("`{}` has no parameter(s): {}", info.id, unknown.join(", "))));
    }
    if !non_numeric.is_empty() {
        non_numeric.sort_unstable();
        return Err(bad(CMD, format!("parameter(s) need a numeric value: {}", non_numeric.join(", "))));
    }
    let mut out = Vec::with_capacity(obj.len());
    for (k, v) in obj {
        let Some(pi) = info.params.iter().find(|x| x.id == k.as_str()) else { continue };
        let Some(f) = v.as_f64().filter(|f| f.is_finite()) else { continue };
        out.push((k.clone(), pi.clamp(f as f32)));
    }
    Ok(out)
}

fn insert_state(e: &mut Engine, p: &Value) -> Result<Value> {
    let t = track_param(e, CMD, p, "track")?.ok_or_else(|| bad(CMD, "`track` required"))?;
    let slot = slot_param(p)?;
    let key = (t, slot.unwrap_or(soundcraft_mix::INSTRUMENT_SLOT));
    let echo = match p.get("generation") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_u64().ok_or_else(|| bad(CMD, "`generation` must be a whole number"))?),
    };
    let state = match p.get("state") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(b64::decode(s).ok_or_else(|| bad(CMD, "`state` is not valid base64 (or is too large)"))?),
        Some(_) => return Err(bad(CMD, "`state` must be a base64 string or null")),
    };
    let n = state.as_ref().map_or(0, Vec::len);
    // Read from an instance the slot no longer belongs to (it was given another state since):
    // storing it would undo that change.
    if echo.is_some_and(|g| g != e.state_generation(key.0, key.1)) {
        return Ok(json!({"bytes": n, "stored": false}));
    }
    let values = match p.get("values") {
        None | Some(Value::Null) => None,
        Some(Value::Object(v)) => (echo.is_some() && state.is_some()).then_some(v),
        Some(_) => return Err(bad(CMD, "`values` must be an object")),
    };
    let writes = param_writes(e, t, slot, p)?;
    let own = match p.get("own") {
        None | Some(Value::Null) => Default::default(),
        Some(Value::Object(own)) => {
            let Some(stored) = stored_insert(e, t, slot) else { return Err(bad(CMD, "empty slot")) };
            let own = own.iter().filter(|_| state.as_ref().is_some_and(|s| !s.is_empty()));
            own_values(stored, own.filter(|(k, _)| writes.iter().all(|(w, _)| w != *k)).filter_map(|(k, v)| Some((k.as_str(), v.as_f64()? as f32))))
        }
        Some(_) => return Err(bad(CMD, "`own` must be an object")),
    };
    // The note that the state holds them, once it is stored.
    let settled = |s: &soundcraft_model::Session| {
        let values = values?;
        soundcraft_mix::settled_flag(s, t, key.1, |id| values.get(id)?.as_f64().map(|v| v as f32))
    };
    // Plugins report changes that leave their state as it was: don't modify the session for those.
    // A held parameter that actually moved is part of the same edit, so it does not publish a
    // second revision on its own.
    let (unchanged, params_changed) = {
        let Some(stored) = stored_insert(e, t, slot) else { return Err(bad(CMD, "empty slot")) };
        let params_changed = writes.iter().any(|(k, v)| stored.params.get(k).copied() != Some(*v));
        (state_matches(stored, state.as_deref()) && stored.own_params == own && !params_changed, params_changed)
    };
    let edited = p.get("edited").and_then(Value::as_bool).unwrap_or(true);
    let same_sound = echo.is_some_and(|generation| {
        let stored = stored_insert(e, t, slot).cloned();
        e.same_plugin_state(key, generation, stored.as_ref(), state.as_deref(), edited)
    }) && !(edited && params_changed);
    if echo.is_some() {
        e.store_state_in_undone_steps(key, state.as_deref(), &own, same_sound, settled);
    }
    if unchanged {
        if let Some(flag) = settled(e.session()) {
            soundcraft_mix::note_settled(e.session_mut(), &flag);
        }
        if echo.is_none() {
            e.replace_plugin_state(key.0, key.1);
        }
        return Ok(json!({"bytes": n, "stored": true}));
    }
    if same_sound {
        e.keep_freeze_of(key.0, key.1);
    } else if echo.is_some() && !params_changed {
        // It may also only have written the same settings differently: that can't be told apart.
        let id = stored_insert(e, t, slot).map(|i| i.plugin.clone()).unwrap_or_default();
        let was = stored_insert(e, t, slot).and_then(|i| i.state_bytes()).unwrap_or_default();
        let differ = was.iter().zip(state.iter().flatten()).filter(|(a, b)| a != b).count();
        log::debug!("{id} may have changed: its state went from {} to {n} bytes, {differ} of them different", was.len());
        e.maybe_changed(super::clap::plugin_info(&id).map_or(id, |i| i.name.to_string()));
    }
    let undo = params_changed.then(|| e.session_arc());
    let settled = {
        let s = e.session_mut();
        let ins = insert_mut(s, t, slot).ok_or_else(|| bad(CMD, "empty slot"))?;
        for (k, v) in &writes {
            ins.params.insert(k.clone(), *v);
        }
        match &state {
            Some(bytes) => ins.set_state_bytes(bytes),
            None => ins.set_state_bytes(&[]),
        }
        ins.own_params.clone_from(&own);
        settled(s).inspect(|flag| soundcraft_mix::note_settled(s, flag))
    };
    if let Some(mut before) = undo {
        // State is not undoable. Put the bytes just stored on the snapshot undo will restore, so
        // undo keeps the captured state and only restores the parameters. A merge already holds
        // an earlier snapshot; patch that one, because execute_merged would drop a newly pushed
        // entry and leave the pre-capture bytes on the retained snapshot.
        // A render made with the old bytes is no longer right there either.
        let apply_state = |doc: &mut std::sync::Arc<soundcraft_model::Session>| {
            let was = std::sync::Arc::clone(doc);
            if let Some(ins) = insert_mut(std::sync::Arc::make_mut(doc), t, slot) {
                match &state {
                    Some(bytes) => ins.set_state_bytes(bytes),
                    None => ins.set_state_bytes(&[]),
                }
                ins.own_params.clone_from(&own);
            }
            if let Some(flag) = &settled {
                soundcraft_mix::note_settled(std::sync::Arc::make_mut(doc), flag);
            }
            if !same_sound {
                crate::freeze::settle(Some(&was), doc);
            }
        };
        if !e.update_merge_snapshot(apply_state) {
            apply_state(&mut before);
            e.push_undo("Set Plugin Parameters", before);
        }
    }
    if echo.is_none() {
        e.replace_plugin_state(key.0, key.1);
    }
    Ok(json!({"bytes": n, "stored": true}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;
    use soundcraft_model::b64;

    /// A state read after Undo goes into the step taken back too, and so does the note about what it holds:
    /// after Redo, a plugin made from it is not sent those values either.
    #[test]
    fn a_state_read_after_undo_is_noted_in_the_undone_step_too() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "A", "format": "stereo"})).unwrap();
        let t = e.session().tracks[0].id;
        let mut ins = soundcraft_model::Insert::new("clap:test.effect");
        ins.params.insert("7".into(), 0.5);
        e.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        e.execute("mix.volume", &json!({"track": "A", "db": -3.0})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        let state = json!({"track": t.0, "slot": 0, "state": b64::encode(b"live"), "generation": e.state_generation(t, 0), "values": {"7": 0.5}});
        e.execute("mix.insert_state", &state).unwrap();
        let held =
            |e: &Engine| (e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().state_bytes(), soundcraft_mix::settled_values(e.session(), t, 0));
        let live = held(&e);
        assert_eq!(live.1, [("7".to_string(), 0.5)]);
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(held(&e), live);
    }

    /// The plugin's own values belong to the state they were read with: another state takes them away, and Redo has
    /// those of the state it brings back.
    #[test]
    fn a_plugins_own_values_go_with_the_state_they_were_read_with() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "A", "format": "stereo"})).unwrap();
        let t = e.session().tracks[0].id;
        let mut ins = soundcraft_model::Insert::new("clap:test.effect");
        ins.params.insert("7".into(), 0.5);
        e.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(ins);
        let store = |e: &mut Engine, state: &[u8], own: serde_json::Value| {
            let p = json!({"track": t.0, "slot": 0, "state": b64::encode(state), "generation": e.state_generation(t, 0), "own": own});
            e.execute("mix.insert_state", &p).unwrap();
        };
        let own = |e: &Engine| e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().own_params.clone().into_iter().collect::<Vec<_>>();
        store(&mut e, b"one", json!({"7": 1.0, "8": 0.25}));
        assert_eq!(own(&e), [("8".to_string(), 0.25)], "the insert stores the other one");
        store(&mut e, b"one", json!({"8": 0.75}));
        assert_eq!(own(&e), [("8".to_string(), 0.75)], "the same state, read under another lane");
        e.execute("mix.volume", &json!({"track": "A", "db": -3.0})).unwrap();
        e.execute("edit.undo", &json!({})).unwrap();
        store(&mut e, b"two", json!({"9": 2.0}));
        e.execute("edit.redo", &json!({})).unwrap();
        assert_eq!(own(&e), [("9".to_string(), 2.0)]);
        store(&mut e, b"two", json!({}));
        assert!(own(&e).is_empty(), "no lane drives it any more");
        store(&mut e, b"two", json!({"9": 2.0}));
        e.execute("mix.insert_state", &json!({"track": t.0, "slot": 0, "state": b64::encode(b"preset")})).unwrap();
        assert!(own(&e).is_empty());
    }

    #[test]
    fn a_refused_state_is_taken_out_of_undo_and_redo() {
        for usable in [Some(&b"usable"[..]), None] {
            let mut e = Engine::default();
            e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
            let t = e.session().tracks[0].id;
            e.execute("mix.instrument", &json!({"track": t.0, "plugin": "subtractive_synth"})).unwrap();
            let refused = b64::encode(b"refused");
            // A parameter stored with the state makes a step whose snapshot holds that state.
            e.execute("mix.insert_state", &json!({"track": t.0, "slot": "instrument", "state": refused, "params": {"cutoff": 44.0}})).unwrap();
            e.execute("track.rename", &json!({"track": t.0, "name": "Lead"})).unwrap();
            assert!(e.undo());
            e.replace_state_in_history(t, soundcraft_mix::INSTRUMENT_SLOT, b"refused", usable);
            let state = |e: &Engine| e.session().track(t).unwrap().instrument.as_ref().unwrap().state_bytes();
            assert_eq!(state(&e).as_deref(), Some(&b"refused"[..]), "the document is left as it is");
            assert!(e.redo());
            assert_eq!(state(&e).as_deref(), usable, "Redo");
            assert!(e.undo() && e.undo());
            assert_eq!(state(&e).as_deref(), usable, "Undo");
        }
    }

    /// Undo of a width change then makes the plugin from the state the document had, not from the live one.
    #[test]
    fn a_hosted_plugin_gets_a_state_generation_of_its_own_at_each_width() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap();
        e.execute("track.new", &json!({"name": "Other", "format": "stereo"})).unwrap();
        let [vox, other] = [0, 1].map(|i| e.session().tracks[i].id);
        for t in [vox, other] {
            e.session_mut().track_mut(t).unwrap().mixer.inserts[0] = Some(soundcraft_model::Insert::new("clap:test"));
        }
        let width = |format: &str| json!({"tracks": [vox.0], "format": format});
        assert_eq!(e.plugin_slots_taken("track.change_width", &width("mono")), [(vox, 0)], "its live state is stored first");
        let was = e.state_generation(vox, 0);
        e.execute("track.change_width", &width("stereo")).unwrap();
        assert_eq!(e.state_generation(vox, 0), was, "the same width");
        e.execute("track.change_width", &width("mono")).unwrap();
        let mono = e.state_generation(vox, 0);
        assert_ne!(mono, was);
        assert_eq!(e.state_generation(other, 0), 0, "a track that keeps its width");
        assert!(e.undo());
        assert_eq!(e.state_generation(vox, 0), was);
        assert!(e.redo());
        assert_eq!(e.state_generation(vox, 0), mono);
    }

    /// An instrument has a stereo output on a mono track too, so it plays on.
    #[test]
    fn a_hosted_instrument_that_keeps_its_own_width_keeps_its_state_generation() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"name": "Keys", "kind": "midi", "format": "mono"})).unwrap();
        let keys = e.session().tracks[0].id;
        e.session_mut().track_mut(keys).unwrap().instrument = Some(soundcraft_model::Insert::new("clap:test"));
        let mut gen_at = |format: &str| {
            e.execute("track.change_width", &json!({"tracks": [keys.0], "format": format})).unwrap();
            e.state_generation(keys, soundcraft_mix::INSTRUMENT_SLOT)
        };
        assert_eq!(gen_at("mono"), gen_at("stereo"));
    }

    #[test]
    fn stores_and_clears_state_without_undo() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        e.execute("mix.insert", &json!({"track": t, "plugin": "gain", "slot": 2})).unwrap();
        let undo_before = e.can_undo();
        let blob = b64::encode(b"\x00\x01plugin state\xff");
        let r = e.execute("mix.insert_state", &json!({"track": t, "slot": "c", "state": blob})).unwrap();
        assert_eq!(r["bytes"], 15);
        let ins = e.session().tracks[0].mixer.inserts[2].clone().unwrap();
        assert_eq!(ins.state_bytes().unwrap(), b"\x00\x01plugin state\xff");
        assert_eq!(e.can_undo(), undo_before, "not undoable");
        assert!(e.journal.iter().all(|(id, _)| id != "mix.insert_state"), "not journaled");
        // Survives save/load.
        let dir = std::env::temp_dir().join(format!("soundcraft-insert-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.scraft");
        e.execute("session.save", &json!({"path": path.to_string_lossy()})).unwrap();
        let mut f = Engine::default();
        f.execute("session.open", &json!({"path": path.to_string_lossy()})).unwrap();
        assert_eq!(f.session().tracks[0].mixer.inserts[2].as_ref().unwrap().state, ins.state);
        let _ = std::fs::remove_dir_all(&dir);
        e.execute("mix.insert_state", &json!({"track": t, "slot": 2, "state": null})).unwrap();
        assert_eq!(e.session().tracks[0].mixer.inserts[2].as_ref().unwrap().state, None);
    }

    /// The session open before can have had the same plugin in the same slot of the same track, with other settings.
    #[test]
    fn a_session_opened_gives_each_of_its_plugin_slots_a_generation_not_seen_before() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
        e.execute("mix.instrument", &json!({"track": "Keys", "plugin": "sampler"})).unwrap();
        e.execute("mix.insert", &json!({"track": "Keys", "plugin": "gain", "slot": 2})).unwrap();
        let (saved, track) = (e.session().clone(), e.session().tracks[0].id);
        let slots = [2, soundcraft_mix::INSTRUMENT_SLOT];
        let mut seen = std::collections::HashSet::new();
        for _ in 0..3 {
            for slot in slots {
                assert!(seen.insert((slot, e.state_generation(track, slot))), "slot {slot} goes on with the last session's instance");
            }
            e.replace_session(saved.clone());
        }
    }

    #[test]
    fn held_params_share_the_state_revision_and_one_undo_step() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let t = e.session().tracks[0].id.0;
        let rev = e.revision;
        let undo = e.undo_history().len();
        let blob = b64::encode(&[9, 1]);
        e.execute("mix.insert_state", &json!({"track": t, "slot": "instrument", "state": blob, "params": {"cutoff": 44.0}})).unwrap();
        assert_eq!(e.revision, rev.wrapping_add(1), "the parameter and the state are one document revision");
        assert_eq!(e.undo_history().len(), undo + 1);
        assert_eq!(e.undo_history().last().map(String::as_str), Some("Set Plugin Parameters"));
        let ins = e.session().tracks[0].instrument.clone().unwrap();
        assert_eq!(ins.params.get("cutoff").copied(), Some(44.0));
        assert_eq!(ins.state_bytes().as_deref(), Some(&[9, 1][..]));
        assert!(e.journal.iter().all(|(id, _)| id != "mix.insert_state"), "not journaled");
        // The same bytes and the same value publish nothing more.
        let rev = e.revision;
        let undo = e.undo_history().len();
        e.execute("mix.insert_state", &json!({"track": t, "slot": "instrument", "state": blob, "params": {"cutoff": 44.0}})).unwrap();
        assert_eq!(e.revision, rev);
        assert_eq!(e.undo_history().len(), undo);
    }

    #[test]
    fn undo_restores_parameters_and_keeps_the_new_state() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let t = e.session().tracks[0].id.0;
        let old_state = b64::encode(b"old-state");
        e.execute("mix.insert_state", &json!({"track": t, "slot": "instrument", "state": old_state})).unwrap();
        e.execute("mix.instrument_param", &json!({"track": t, "param": "cutoff", "value": 1000.0})).unwrap();
        let new_state = b64::encode(b"new-state");
        e.execute("mix.insert_state", &json!({"track": t, "slot": "instrument", "state": new_state, "params": {"cutoff": 44.0}})).unwrap();
        let ins = e.session().tracks[0].instrument.clone().unwrap();
        assert_eq!(ins.params.get("cutoff").copied(), Some(44.0));
        assert_eq!(ins.state_bytes().as_deref(), Some(&b"new-state"[..]));
        assert!(e.undo());
        let ins = e.session().tracks[0].instrument.clone().unwrap();
        assert_eq!(ins.params.get("cutoff").copied(), Some(1000.0), "undo restores the parameter");
        assert_eq!(ins.state_bytes().as_deref(), Some(&b"new-state"[..]), "undo keeps the new state");
        assert!(e.redo());
        let ins = e.session().tracks[0].instrument.clone().unwrap();
        assert_eq!(ins.params.get("cutoff").copied(), Some(44.0));
        assert_eq!(ins.state_bytes().as_deref(), Some(&b"new-state"[..]));

        // Clearing the state is the new state: undo restores the parameter and leaves it cleared.
        e.execute("track.new", &json!({})).unwrap();
        let audio = e.session().tracks.last().unwrap().id;
        let a = audio.0;
        e.execute("mix.insert", &json!({"track": a, "plugin": "gain", "slot": 0})).unwrap();
        let blob = b64::encode(b"gain-state");
        e.execute("mix.insert_state", &json!({"track": a, "slot": 0, "state": blob})).unwrap();
        e.execute("mix.insert_param", &json!({"track": a, "slot": 0, "param": "gain", "value": -6.0})).unwrap();
        let before = e.session().track(audio).unwrap().mixer.inserts[0].as_ref().unwrap().params.get("gain").copied();
        e.execute("mix.insert_state", &json!({"track": a, "slot": 0, "state": null, "params": {"gain": -12.0}})).unwrap();
        assert_eq!(e.session().track(audio).unwrap().mixer.inserts[0].as_ref().unwrap().state, None);
        assert!(e.undo());
        let ins = e.session().track(audio).unwrap().mixer.inserts[0].as_ref().unwrap();
        assert_eq!(ins.params.get("gain").copied(), before);
        assert_eq!(ins.state, None, "undo does not bring the cleared state back");
    }

    #[test]
    fn merged_insert_state_keeps_captured_bytes_on_the_retained_snapshot() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let inst = e.session().tracks[0].id;
        e.execute("mix.instrument_param", &json!({"track": inst.0, "param": "cutoff", "value": 1000.0})).unwrap();
        let old_state = b64::encode(b"old-state");
        e.execute("mix.insert_state", &json!({"track": inst.0, "slot": "instrument", "state": old_state})).unwrap();
        e.execute("track.new", &json!({})).unwrap();
        let audio = e.session().tracks.last().unwrap().id;
        e.execute("mix.insert", &json!({"track": audio.0, "plugin": "gain", "slot": 0})).unwrap();
        let gain_before = e.session().track(audio).unwrap().mixer.inserts[0].as_ref().unwrap().params.get("gain").copied();
        let undo = e.undo_history().len();

        e.execute_merged("mix.insert_param", &json!({"track": audio.0, "slot": 0, "param": "gain", "value": -6.0}), "param").unwrap();
        let new_state = b64::encode(b"new-state");
        e.execute_merged(
            "mix.insert_state",
            &json!({"track": inst.0, "slot": "instrument", "state": new_state, "params": {"cutoff": 44.0}}),
            "param",
        )
        .unwrap();

        assert_eq!(e.undo_history().len(), undo + 1, "the insert and the captured state stay one undo step");
        let ins = e.session().track(inst).unwrap().instrument.clone().unwrap();
        assert_eq!(ins.params.get("cutoff").copied(), Some(44.0));
        assert_eq!(ins.state_bytes().as_deref(), Some(&b"new-state"[..]));

        assert!(e.undo());
        let ins = e.session().track(inst).unwrap().instrument.clone().unwrap();
        assert_eq!(ins.params.get("cutoff").copied(), Some(1000.0), "undo restores the pre-gesture parameter");
        assert_eq!(ins.state_bytes().as_deref(), Some(&b"new-state"[..]), "undo keeps the captured state");
        assert_eq!(e.session().track(audio).unwrap().mixer.inserts[0].as_ref().unwrap().params.get("gain").copied(), gain_before);
    }

    #[test]
    fn rolling_back_a_gesture_with_a_zoom_cancel_keeps_state_captured_after_it() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let inst = e.session().tracks[0].id;
        e.execute("mix.instrument_param", &json!({"track": inst.0, "param": "cutoff", "value": 1000.0})).unwrap();
        e.execute("mix.insert_state", &json!({"track": inst.0, "slot": "instrument", "state": b64::encode(b"old-state")})).unwrap();
        e.execute("track.new", &json!({})).unwrap();
        let audio = e.session().tracks.last().unwrap().id;
        e.execute("mix.insert", &json!({"track": audio.0, "plugin": "gain", "slot": 0})).unwrap();
        e.execute("edit.select", &json!({"tracks": [audio.0], "start": 0, "end": 4000})).unwrap();
        e.execute("view.zoom_toggle", &json!({})).unwrap();
        let undo = e.undo_history();

        e.execute_merged("mix.insert_param", &json!({"track": audio.0, "slot": 0, "param": "gain", "value": -6.0}), "param").unwrap();
        e.execute_merged("view.zoom_toggle_cancel", &json!({}), "param").unwrap();
        let p = json!({"track": inst.0, "slot": "instrument", "state": b64::encode(b"new-state"), "params": {"cutoff": 44.0}});
        e.execute_merged("mix.insert_state", &p, "param").unwrap();

        assert!(e.cancel_merge("param"));
        assert_eq!(e.undo_history(), undo);
        let ins = e.session().track(inst).unwrap().instrument.clone().unwrap();
        assert_eq!(ins.params.get("cutoff").copied(), Some(1000.0), "the rollback restores the pre-gesture parameter");
        assert_eq!(ins.state_bytes().as_deref(), Some(&b"new-state"[..]), "the rollback keeps the captured state");
    }

    #[test]
    fn insert_state_after_another_gesture_gets_its_own_undo_step() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let inst = e.session().tracks[0].id;
        e.execute("mix.instrument_param", &json!({"track": inst.0, "param": "cutoff", "value": 1000.0})).unwrap();
        e.execute("track.new", &json!({})).unwrap();
        let audio = e.session().tracks.last().unwrap().id;
        e.execute("mix.insert", &json!({"track": audio.0, "plugin": "gain", "slot": 0})).unwrap();
        let gain = |e: &Engine| e.session().track(audio).unwrap().mixer.inserts[0].as_ref().unwrap().params.get("gain").copied();
        let cutoff = |e: &Engine| e.session().track(inst).unwrap().instrument.as_ref().unwrap().params.get("cutoff").copied();
        e.execute_merged("mix.insert_param", &json!({"track": audio.0, "slot": 0, "param": "gain", "value": -6.0}), "fader").unwrap();
        let undo = e.undo_history().len();

        // The fader gesture's key is still set; a plain command and a new gesture do not join it.
        let state = b64::encode(b"plain");
        e.execute("mix.insert_state", &json!({"track": inst.0, "slot": "instrument", "state": state, "params": {"cutoff": 44.0}})).unwrap();
        assert_eq!(e.undo_history().len(), undo + 1, "a plain store is its own undo step");
        let state = b64::encode(b"knob");
        let p = json!({"track": inst.0, "slot": "instrument", "state": state, "params": {"cutoff": 55.0}});
        e.execute_merged("mix.insert_state", &p, "knob").unwrap();
        assert_eq!(e.undo_history().len(), undo + 2, "a new gesture is its own undo step");

        assert!(e.undo());
        assert_eq!(cutoff(&e), Some(44.0), "undo of the knob restores the plain store's value");
        let ins = e.session().track(inst).unwrap().instrument.clone().unwrap();
        assert_eq!(ins.state_bytes().as_deref(), Some(&b"knob"[..]), "undo keeps the captured state");
        assert!(e.undo());
        assert_eq!(cutoff(&e), Some(1000.0));
        assert_eq!(gain(&e), Some(-6.0), "the fader move is not undone with the instrument");
    }

    /// A gesture whose first tick only captures state owns no undo step (state is not undoable).
    /// Its later parameter ticks get their own step instead of patching the unrelated one before.
    #[test]
    fn a_gesture_that_starts_with_state_only_gets_its_own_undo_step() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let inst = e.session().tracks[0].id;
        e.execute("mix.instrument_param", &json!({"track": inst.0, "param": "cutoff", "value": 1000.0})).unwrap();
        e.execute("mix.mute", &json!({"tracks": [inst.0], "value": true})).unwrap();
        let undo = e.undo_history().len();

        let state = b64::encode(b"first");
        e.execute_merged("mix.insert_state", &json!({"track": inst.0, "slot": "instrument", "state": state}), "knob").unwrap();
        assert_eq!(e.undo_history().len(), undo, "captured state alone is not an undo step");
        let state = b64::encode(b"second");
        let p = json!({"track": inst.0, "slot": "instrument", "state": state, "params": {"cutoff": 55.0}});
        e.execute_merged("mix.insert_state", &p, "knob").unwrap();
        assert_eq!(e.undo_history().len(), undo + 1, "the parameter change is its own step");

        assert!(e.undo());
        let track = e.session().track(inst).unwrap();
        assert_eq!(track.instrument.as_ref().unwrap().params.get("cutoff").copied(), Some(1000.0));
        assert!(track.mixer.mute, "undoing the knob does not undo the mute");
        assert_eq!(track.instrument.as_ref().unwrap().state_bytes().as_deref(), Some(&b"second"[..]), "undo keeps the captured state");
    }

    #[test]
    fn storing_the_same_state_again_changes_nothing() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        e.execute("mix.insert", &json!({"track": t, "plugin": "gain", "slot": 0})).unwrap();
        let blob = b64::encode(b"same");
        e.execute("mix.insert_state", &json!({"track": t, "slot": 0, "state": blob})).unwrap();
        let rev = e.revision;
        e.execute("mix.insert_state", &json!({"track": t, "slot": 0, "state": blob})).unwrap();
        assert_eq!(e.revision, rev);
    }

    #[test]
    fn hostile_params_are_errors() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        e.execute("mix.insert", &json!({"track": t, "plugin": "gain", "slot": 0})).unwrap();
        for p in [
            json!({"track": t, "slot": 0, "state": "!!!"}),
            json!({"track": t, "slot": 0, "state": 5}),
            json!({"track": t, "slot": 1, "state": "AAAA"}),
            json!({"track": t, "slot": 99, "state": "AAAA"}),
            json!({"track": t, "slot": "instrument", "state": "AAAA"}),
            json!({"track": t, "slot": -1}),
            json!({"track": t}),
            json!({"track": 999, "slot": 0}),
            json!({"slot": 0}),
        ] {
            assert!(e.execute("mix.insert_state", &p).is_err(), "{p}");
        }
    }

    #[test]
    fn params_take_exact_ids_and_numbers_not_names_or_text() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({})).unwrap();
        let t = e.session().tracks[0].id.0;
        e.execute("mix.insert", &json!({"track": t, "plugin": "gain", "slot": 0})).unwrap();
        let gain = |e: &Engine| e.session().tracks[0].mixer.inserts[0].as_ref().unwrap().params.get("gain").copied();
        let before = gain(&e);
        let err = e.execute("mix.insert_state", &json!({"track": t, "slot": 0, "state": null, "params": {"Gain": -6.0}})).unwrap_err();
        assert!(err.to_string().contains("has no parameter(s): Gain"), "a name, or an id in another case, is not a key here: {err}");
        let err = e.execute("mix.insert_state", &json!({"track": t, "slot": 0, "state": null, "params": {"gain": "-6 dB"}})).unwrap_err();
        assert!(err.to_string().contains("need a numeric value: gain"), "text is not a value here: {err}");
        assert_eq!(gain(&e), before, "a refused call stores nothing");
        e.execute("mix.insert_state", &json!({"track": t, "slot": 0, "state": null, "params": {"gain": -6.0}})).unwrap();
        assert_eq!(gain(&e), Some(-6.0));
    }

    /// `slot` has no default here: the instrument and insert 0 are both plausible targets for a
    /// state blob, so leaving it out is an error rather than a guess.
    #[test]
    fn slot_is_required_and_never_defaults() {
        let mut e = Engine::default();
        e.execute("track.new", &json!({"kind": "instrument"})).unwrap();
        let t = e.session().tracks[0].id.0;
        e.execute("mix.insert", &json!({"track": t, "plugin": "gain", "slot": 0})).unwrap();
        let blob = b64::encode(b"state");
        let err = e.execute("mix.insert_state", &json!({"track": t, "state": blob})).unwrap_err();
        assert!(err.to_string().contains("`slot` required"), "{err}");
        assert!(e.session().tracks[0].mixer.inserts[0].as_ref().and_then(|i| i.state_bytes()).is_none());
    }
}
