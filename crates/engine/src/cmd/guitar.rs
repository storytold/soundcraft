//! The guitar rig: which pedals, amplifiers and cabinets an insert's Orion Guitar has, in what order, and how they are set.
//!
//! The rig is the insert's state, so it is saved, copied, undone and bounced with it. The one that plays follows the session
//! (`soundcraft_mix::follow_rigs`); its levels are ordinary parameters (`mix.insert_param`, `input` and `output`).

use super::{CommandSpec, bad, has_selection, str_param};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_dsp::plugins::guitar::catalog::{Effect, effects};
use soundcraft_dsp::plugins::guitar::rig::{MOST, Node, Rig};
use soundcraft_dsp::plugins::guitar::rigs::RIGS;
use soundcraft_dsp::plugins::guitar::{ID, INFO};
use soundcraft_model::{INSERT_SLOTS, Insert, TrackId};
use std::path::Path;

const RIG: &str = "mix.guitar_rig";
const ADD: &str = "mix.guitar_add";
const REMOVE: &str = "mix.guitar_remove";
const MOVE: &str = "mix.guitar_move";
const SET: &str = "mix.guitar_set";
const SAVE: &str = "mix.guitar_save";

/// The extension of a rig kept in a file.
pub const EXTENSION: &str = "orionrig";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "mix.guitar_rig",
            "Guitar Rig",
            [],
            None,
            "{track?, slot: 0..9 | a..j, name?: one of the rigs that come with the app, or path?: a rig saved in a file, or neither (an empty rig)}: what the Orion Guitar in that insert plays → {rig: {nodes: [{id, type, on, params, files}]}}",
            has_selection,
            rig
        ),
        cmd!(
            "mix.guitar_add",
            "Add Guitar Effect",
            [],
            None,
            "{track?, slot, effect: name (e.g. \"Overdrive\") or id of an effect, at?: place in the chain from 0 (the end by default), copy?: id in the rig of one to copy} → {id, rig}",
            has_selection,
            add
        ),
        cmd!("mix.guitar_remove", "Remove Guitar Effect", [], None, "{track?, slot, id: of the effect in the rig} → {rig}", has_selection, remove),
        cmd!("mix.guitar_move", "Move Guitar Effect", [], None, "{track?, slot, id, to: place in the chain from 0} → {rig}", has_selection, moved),
        cmd!(
            "mix.guitar_set",
            "Set Guitar Effect",
            [],
            None,
            "{track?, slot, id, params?: {knob: value}, on?: bool, preset?: name of one of the effect's own, reset?: true (as it starts), files?: [paths of a .nam capture or of .wav impulse responses]} → {rig}",
            has_selection,
            set
        ),
        cmd!("mix.guitar_save", "Save Guitar Rig", [], None, "{track?, slot, path}: writes the rig to a file → {path}", has_selection, save),
    ]
}

fn insert_at<'a>(e: &'a mut Engine, at: (TrackId, usize), cmd: &str) -> Result<&'a mut Insert> {
    let ins = e.session_mut().track_mut(at.0).and_then(|t| t.mixer.inserts.get_mut(at.1)?.as_mut());
    ins.filter(|i| i.plugin == ID).ok_or_else(|| bad(cmd, format!("no {} in that slot", INFO.name)))
}

/// The rig of the insert the command is about.
fn open(e: &mut Engine, p: &Value, cmd: &str) -> Result<((TrackId, usize), Rig)> {
    let at = super::mix::track_slot(e, p, cmd, INSERT_SLOTS)?;
    let has = e.session().track(at.0).and_then(|t| t.mixer.inserts.get(at.1)?.as_ref()).filter(|i| i.plugin == ID);
    let ins = has.ok_or_else(|| bad(cmd, format!("no {} in that slot", INFO.name)))?;
    Ok((at, Rig::of_state(ins.state_bytes().as_deref())))
}

fn put(e: &mut Engine, at: (TrackId, usize), rig: &Rig, cmd: &str) -> Result<Value> {
    insert_at(e, at, cmd)?.set_state_bytes(rig.text().as_bytes());
    Ok(json!({"rig": rig}))
}

fn node<'a>(rig: &'a mut Rig, p: &Value, cmd: &str) -> Result<&'a mut Node> {
    let id = p.get("id").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or_else(|| bad(cmd, "`id` is needed"))?;
    rig.node_mut(id).ok_or_else(|| bad(cmd, format!("no effect {id} in the rig")))
}

fn place(p: &Value, key: &str) -> Option<usize> {
    p.get(key).and_then(Value::as_u64).and_then(|v| usize::try_from(v).ok())
}

fn rig(e: &mut Engine, p: &Value) -> Result<Value> {
    let (at, _) = open(e, p, RIG)?;
    let (rig, name) = if let Some(path) = p.get("path").and_then(Value::as_str) {
        let path = Path::new(path);
        (read(path)?, path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default())
    } else if let Some(name) = p.get("name").and_then(Value::as_str) {
        let ready = RIGS.iter().find(|r| r.name.eq_ignore_ascii_case(name)).ok_or_else(|| bad(RIG, format!("no rig `{name}`")))?;
        (ready.rig(), ready.name.to_owned())
    } else {
        (Rig::default(), "<factory default>".to_owned())
    };
    insert_at(e, at, RIG)?.preset = name;
    put(e, at, &rig, RIG)
}

fn read(path: &Path) -> Result<Rig> {
    let text = crate::io::read_text(path)?;
    Rig::parse(text.as_bytes()).ok_or_else(|| bad(RIG, format!("{} is no guitar rig", path.display())))
}

fn add(e: &mut Engine, p: &Value) -> Result<Value> {
    let (at, mut rig) = open(e, p, ADD)?;
    let copied = match p.get("copy") {
        Some(_) => Some(node(&mut rig, &json!({"id": p["copy"]}), ADD)?.clone()),
        None => None,
    };
    let kind = match &copied {
        Some(n) => n.kind.clone(),
        None => str_param(p, "effect").and_then(find).ok_or_else(|| bad(ADD, "no such effect"))?.kind.clone(),
    };
    let id = rig.add(&kind, place(p, "at").unwrap_or(MOST)).ok_or_else(|| bad(ADD, format!("a rig has no more than {MOST} effects")))?;
    if let (Some(from), Some(new)) = (copied, rig.node_mut(id)) {
        *new = Node { id, ..from };
    }
    let mut out = put(e, at, &rig, ADD)?;
    out["id"] = json!(id);
    Ok(out)
}

fn find(name: &str) -> Option<&'static Effect> {
    effects().iter().find(|x| x.kind == name || x.name.eq_ignore_ascii_case(name))
}

fn remove(e: &mut Engine, p: &Value) -> Result<Value> {
    let (at, mut rig) = open(e, p, REMOVE)?;
    let id = node(&mut rig, p, REMOVE)?.id;
    rig.nodes.retain(|n| n.id != id);
    put(e, at, &rig, REMOVE)
}

fn moved(e: &mut Engine, p: &Value) -> Result<Value> {
    let (at, mut rig) = open(e, p, MOVE)?;
    let node = node(&mut rig, p, MOVE)?.clone();
    let to = place(p, "to").ok_or_else(|| bad(MOVE, "`to` is needed"))?;
    rig.nodes.retain(|n| n.id != node.id);
    rig.nodes.insert(to.min(rig.nodes.len()), node);
    put(e, at, &rig, MOVE)
}

fn set(e: &mut Engine, p: &Value) -> Result<Value> {
    let (at, mut rig) = open(e, p, SET)?;
    let node = node(&mut rig, p, SET)?;
    if super::bool_or(p, "reset", false) {
        node.params.clear();
    }
    if let Some(name) = p.get("preset").and_then(Value::as_str) {
        let effect = node.effect().ok_or_else(|| bad(SET, "this effect isn't in this version of the app"))?;
        let start = effect.presets.iter().find(|x| x.name.eq_ignore_ascii_case(name)).ok_or_else(|| bad(SET, format!("no preset `{name}`")))?;
        for (id, v) in &start.values {
            node.set(id, *v);
        }
    }
    for (id, v) in p.get("params").and_then(Value::as_object).into_iter().flatten() {
        let v = v.as_f64().ok_or_else(|| bad(SET, format!("`{id}` must be a number")))?;
        if !node.set(id, v) {
            return Err(bad(SET, format!("no knob `{id}`")));
        }
    }
    if let Some(files) = p.get("files").and_then(Value::as_array) {
        node.files = files_of(node, files)?;
    }
    node.on = super::bool_or(p, "on", node.on);
    put(e, at, &rig, SET)
}

fn files_of(node: &Node, files: &[Value]) -> Result<Vec<String>> {
    let takes = node.effect().map_or(0, Effect::files);
    if files.len() > takes {
        return Err(bad(SET, if takes == 0 { "this effect plays no file".into() } else { format!("no more than {takes} files") }));
    }
    let path = |v: &Value| {
        let path = v.as_str().ok_or_else(|| bad(SET, "`files` must be paths"))?;
        // An empty one leaves that place free.
        if path.is_empty() || crate::io::file_found(Path::new(path)) { Ok(path.to_owned()) } else { Err(bad(SET, format!("no file {path}"))) }
    };
    files.iter().map(path).collect()
}

fn save(e: &mut Engine, p: &Value) -> Result<Value> {
    let (_, rig) = open(e, p, SAVE)?;
    let path = str_param(p, "path").filter(|x| !x.trim().is_empty()).ok_or_else(|| bad(SAVE, "`path` required"))?;
    let path = crate::io::written_file(SAVE, path).to_string_lossy().into_owned();
    super::file::refuse_replacing(e, SAVE, Path::new(&path), p)?;
    crate::io::write_file(&path, rig.text().as_bytes())?;
    Ok(json!({"path": path}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn session() -> (Engine, u64) {
        let mut e = Engine::default();
        let t = e.execute("track.new", &json!({"kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.insert", &json!({"track": t, "slot": 1, "plugin": ID})).unwrap();
        (e, t)
    }

    fn names(e: &Engine, t: u64) -> Vec<&'static str> {
        let ins = e.session().track(TrackId(t)).unwrap().mixer.inserts[1].as_ref().unwrap();
        Rig::of_state(ins.state_bytes().as_deref()).nodes.iter().map(|n| n.effect().unwrap().name.as_str()).collect()
    }

    #[test]
    fn a_rig_is_built_moved_set_and_undone() {
        let (mut e, t) = session();
        assert_eq!(names(&e, t).len(), RIGS[0].rig().nodes.len(), "it starts with a ready rig");
        e.execute(RIG, &json!({"track": t, "slot": "b"})).unwrap();
        assert!(names(&e, t).is_empty());
        let amp = e.execute(ADD, &json!({"track": t, "slot": 1, "effect": "heavy american"})).unwrap()["id"].clone();
        let fuzz = e.execute(ADD, &json!({"track": t, "slot": 1, "effect": "Fuzz", "at": 0})).unwrap()["id"].clone();
        assert_eq!(names(&e, t), ["Fuzz", "Heavy American"]);
        e.execute(MOVE, &json!({"track": t, "slot": 1, "id": fuzz, "to": 1})).unwrap();
        assert_eq!(names(&e, t), ["Heavy American", "Fuzz"]);
        let r = e.execute(SET, &json!({"track": t, "slot": 1, "id": amp, "params": {"gain": 7.0}, "on": false})).unwrap();
        assert_eq!((&r["rig"]["nodes"][0]["params"]["gain"], &r["rig"]["nodes"][0]["on"]), (&json!(1.0), &json!(false)));
        let r = e.execute(ADD, &json!({"track": t, "slot": 1, "copy": amp})).unwrap();
        assert_eq!(r["rig"]["nodes"][2]["params"]["gain"], json!(1.0));
        e.execute(REMOVE, &json!({"track": t, "slot": 1, "id": fuzz})).unwrap();
        assert_eq!(names(&e, t), ["Heavy American", "Heavy American"]);
        assert!(e.undo());
        assert_eq!(names(&e, t), ["Heavy American", "Fuzz", "Heavy American"]);
        for bad in [
            json!({"id": 99}),
            json!({"id": amp, "params": {"none": 1}}),
            json!({"id": amp, "files": ["/none.nam"]}),
            json!({"id": amp, "preset": "none"}),
        ] {
            let mut p = bad.clone();
            (p["track"], p["slot"]) = (json!(t), json!(1));
            assert!(e.execute(SET, &p).is_err(), "{bad}");
        }
        assert!(e.execute(ADD, &json!({"track": t, "slot": 0, "effect": "Fuzz"})).is_err(), "that slot is empty");
    }

    #[test]
    fn rigs_are_kept_in_files() {
        let (mut e, t) = session();
        let dir = tempfile::tempdir().unwrap();
        e.execute(RIG, &json!({"track": t, "slot": 1, "name": "surf"})).unwrap();
        let surf = names(&e, t);
        let path = e.execute(SAVE, &json!({"track": t, "slot": 1, "path": dir.path().join("mine")})).unwrap()["path"].clone();
        assert!(path.as_str().unwrap().ends_with(EXTENSION));
        e.execute(RIG, &json!({"track": t, "slot": 1, "name": "Lead"})).unwrap();
        e.execute(RIG, &json!({"track": t, "slot": 1, "path": path})).unwrap();
        assert_eq!(names(&e, t), surf);
        assert_eq!(e.session().track(TrackId(t)).unwrap().mixer.inserts[1].as_ref().unwrap().preset, "mine");
        let odd = dir.path().join("odd.orionrig");
        std::fs::write(&odd, "not one").unwrap();
        assert!(e.execute(RIG, &json!({"track": t, "slot": 1, "path": odd})).is_err());
    }
}
