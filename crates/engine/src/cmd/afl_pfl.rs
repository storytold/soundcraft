//! AFL/PFL listening: the session's AFL/PFL path, the AFL and PFL levels, and what follows an
//! output path's rename or deletion. The mixer side is `soundcraft_mix::listen`.
use super::{CommandSpec, always, bad, str_param};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_mix::{AFL_PFL_PATH_KEY, LISTEN_LEVEL_RANGE_DB, ListenMode};
use soundcraft_model::Session;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(
            "setup.afl_pfl_path",
            "AFL/PFL Path",
            [],
            None,
            "{path?: output path name | null} — the output path AFL and PFL solos are heard on; null for none, which makes the AFL and PFL solo modes unavailable (an AFL or PFL mode then becomes SIP and keeps the solos). Without `path`, reads. Returns path, mode (the solo mode in effect), afl_level_db, pfl_level_db and, when it sets, cleared (the solos a path bringing PFL into effect cleared first)",
            always,
            afl_pfl_path
        ),
        cmd!(
            noundo "mix.afl_pfl_level",
            "AFL/PFL Level",
            [],
            None,
            "{mode?: afl|pfl (default: the solo mode in effect), db?: -144..12, reset?: bool (0 dB)} — the listen level of AFL or PFL solos, kept apart for each; set with no track soloed too. Without db or reset, reads",
            always,
            afl_pfl_level
        ),
    ]
}

/// The AFL/PFL settings of `s` as the commands report them.
pub(crate) fn state(s: &Session) -> Value {
    let level = |mode| f64::from(soundcraft_mix::listen_level_db(s, mode));
    json!({
        "path": soundcraft_mix::afl_pfl_path_index(s).and_then(|i| s.outputs.get(i)).map(|p| p.name.clone()),
        "mode": effective_mode(s),
        "afl_level_db": level(ListenMode::Afl),
        "pfl_level_db": level(ListenMode::Pfl),
    })
}

/// The solo mode in effect, as `options.solo_mode` names it: `sip`, `afl` or `pfl`. A stored AFL or
/// PFL with no AFL/PFL path plays as SIP.
pub(crate) fn effective_mode(s: &Session) -> &'static str {
    soundcraft_mix::listen_mode(s).map_or("sip", ListenMode::id)
}

fn afl_pfl_path(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.afl_pfl_path";
    let Some(v) = p.get("path") else { return Ok(state(e.session())) };
    let name = match v {
        Value::Null => None,
        Value::String(name) => {
            let path = e.session().outputs.iter().find(|o| o.name.eq_ignore_ascii_case(name.trim()));
            Some(path.ok_or_else(|| bad(id, format!("no output `{}`", name.trim())))?.name.clone())
        }
        _ => return Err(bad(id, "`path` must be an output path name or null")),
    };
    let current = soundcraft_mix::afl_pfl_path_index(e.session()).and_then(|i| e.session().outputs.get(i)).map(|o| o.name.clone());
    // Set to what it is, nothing changes: no step to undo, and Redo stays.
    if current == name && soundcraft_mix::afl_pfl_path(e.session()) == name.as_deref() {
        let mut out = state(e.session());
        out["cleared"] = json!([]);
        return Ok(out);
    }
    let cleared = set_path(e.session_mut(), name.as_deref());
    let mut out = state(e.session());
    out["cleared"] = json!(cleared);
    Ok(out)
}

/// Store `name` as the AFL/PFL path, or none. With none, an AFL or PFL solo mode becomes SIP (with its
/// X-OR choice), and the solos stay as they are, as any switch to SIP keeps them. A path that brings a
/// stored PFL into effect clears the solos first, as a switch to PFL does. Returns the tracks it unsoloed.
fn set_path(s: &mut Session, name: Option<&str>) -> Vec<u64> {
    let before = soundcraft_mix::listen_mode(s);
    super::more_util::set_text(&mut s.edit, AFL_PFL_PATH_KEY, name);
    if name.is_none() && soundcraft_mix::stored_listen_mode(s).is_some() {
        s.edit.solo_mode = if s.edit.solo_mode.contains("xor") { "sip+xor".into() } else { "sip".into() };
    }
    let mut cleared = Vec::new();
    if soundcraft_mix::listen_mode(s) == Some(ListenMode::Pfl) && before != Some(ListenMode::Pfl) {
        for t in s.tracks.iter_mut().filter(|t| t.mixer.solo) {
            t.mixer.solo = false;
            cleared.push(t.id.0);
        }
    }
    cleared
}

/// The output path `old` was renamed to `new`, or deleted (`None`): the AFL/PFL path follows.
pub(crate) fn follow_output(s: &mut Session, old: &str, new: Option<&str>) {
    if soundcraft_mix::afl_pfl_path(s).is_some_and(|path| path.eq_ignore_ascii_case(old)) {
        // A rename keeps the mode in effect, so it clears nothing.
        let _ = set_path(s, new);
    }
}

/// Whether `name` is the AFL/PFL path, so the Output page's Default keeps it.
pub(crate) fn is_listen_path(s: &Session, name: &str) -> bool {
    soundcraft_mix::afl_pfl_path(s).is_some_and(|path| path.eq_ignore_ascii_case(name))
}

fn afl_pfl_level(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "mix.afl_pfl_level";
    let mode = match str_param(p, "mode") {
        Some(m) => ListenMode::from_id(m).ok_or_else(|| bad(id, format!("unknown mode `{m}`: afl or pfl")))?,
        None => soundcraft_mix::listen_mode(e.session()).ok_or_else(|| bad(id, "the solo mode is SIP: name the mode, afl or pfl"))?,
    };
    let reset = p.get("reset").and_then(Value::as_bool).unwrap_or(false);
    let db = match p.get("db") {
        None => None,
        Some(v) => Some(v.as_f64().filter(|db| db.is_finite()).ok_or_else(|| bad(id, "`db` must be a number"))?),
    };
    let (low, high) = LISTEN_LEVEL_RANGE_DB;
    let key = mode.level_key();
    let stored = e.session().edit.values.get(key).copied();
    let want = if reset { None } else { db.map(|db| db.clamp(f64::from(low), f64::from(high))).filter(|db| *db != 0.0) };
    if (reset || db.is_some()) && want != stored {
        let values = &mut e.session_mut().edit.values;
        match want {
            Some(db) => values.insert(key.to_string(), db),
            None => values.remove(key),
        };
    }
    Ok(json!({"mode": mode.id(), "db": soundcraft_mix::listen_level_db(e.session(), mode)}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::{Value, json};

    /// An engine with two tracks and a stereo "Phones" output path on channels 3-4.
    fn engine() -> Engine {
        let mut e = Engine::default();
        for name in ["A", "B"] {
            e.execute("track.new", &json!({"kind": "audio", "name": name})).unwrap();
        }
        e.execute("setup.io", &json!({"action": "create_output", "name": "Phones", "first_channel": 2, "format": "stereo"})).unwrap();
        e
    }

    fn mode(e: &mut Engine, p: Value) -> Result<Value, String> {
        e.execute("options.solo_mode", &p).map_err(|err| err.to_string())
    }

    fn solos(e: &Engine) -> Vec<bool> {
        e.session().tracks.iter().map(|t| t.mixer.solo).collect()
    }

    fn solo_all(e: &mut Engine) {
        let ids: Vec<u64> = e.session().tracks.iter().map(|t| t.id.0).collect();
        e.execute("mix.solo", &json!({"tracks": ids, "value": true, "exclusive": false})).unwrap();
    }

    #[test]
    fn afl_and_pfl_need_a_path_and_pfl_alone_clears_the_solos() {
        let mut e = engine();
        assert!(mode(&mut e, json!({"mode": "afl"})).unwrap_err().contains("AFL/PFL Path"), "no path yet");
        assert_eq!(e.session().edit.solo_mode, "sip");
        e.execute("setup.afl_pfl_path", &json!({"path": "phones"})).unwrap();
        mode(&mut e, json!({"xor": true})).unwrap();
        solo_all(&mut e);
        let r = mode(&mut e, json!({"mode": "afl"})).unwrap();
        assert_eq!((r["mode"].clone(), r["effective"].clone()), (json!("afl+xor"), json!("afl")), "X-OR kept");
        assert!(solos(&e).iter().all(|s| *s), "AFL keeps the solos");
        let r = mode(&mut e, json!({"mode": "pfl"})).unwrap();
        assert_eq!(r["cleared"].as_array().map(Vec::len), Some(2));
        assert!(!solos(&e).iter().any(|s| *s), "PFL clears the solos first");
        solo_all(&mut e);
        assert_eq!(mode(&mut e, json!({"mode": "pfl"})).unwrap()["cleared"], json!([]), "already PFL: nothing cleared");
        mode(&mut e, json!({"mode": "sip"})).unwrap();
        assert!(solos(&e).iter().all(|s| *s), "SIP keeps the solos");
        assert!(mode(&mut e, json!({"mode": "momentary"})).is_err());
        assert_eq!(e.session().edit.solo_mode, "sip+xor");
    }

    #[test]
    fn the_path_follows_renames_and_a_deleted_path_falls_back_to_sip_keeping_the_solos() {
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        e.execute("setup.io", &json!({"action": "rename_output", "name": "Phones", "new_name": "Cue"})).unwrap();
        assert_eq!(e.execute("setup.afl_pfl_path", &json!({})).unwrap()["path"], "Cue");
        // Default keeps the path, though no track uses it.
        e.execute("setup.io", &json!({"action": "default_outputs", "channels": 4})).unwrap();
        let path = e.execute("setup.afl_pfl_path", &json!({})).unwrap()["path"].clone();
        assert!(path.as_str().is_some_and(|p| e.session().outputs.iter().any(|o| o.name == p)), "{path}");
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        solo_all(&mut e);
        e.execute("setup.io", &json!({"action": "delete_output", "name": path.as_str().unwrap()})).unwrap();
        let r = e.execute("setup.afl_pfl_path", &json!({})).unwrap();
        assert_eq!((r["path"].clone(), r["mode"].clone()), (Value::Null, json!("sip")));
        assert_eq!(e.session().edit.solo_mode, "sip");
        assert!(solos(&e).iter().all(|s| *s), "the solos stay, now in place");
        // The main path renamed by a new main format.
        e.execute("setup.afl_pfl_path", &json!({"path": "Out 1-2"})).unwrap();
        e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        assert_eq!(e.execute("setup.afl_pfl_path", &json!({})).unwrap()["path"], "Out 1-6");
        assert!(e.execute("setup.afl_pfl_path", &json!({"path": "Nowhere"})).is_err());
    }

    #[test]
    fn solo_safe_is_refused_while_solos_are_listened() {
        let mut e = engine();
        let a = e.session().tracks[0].id.0;
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        let err = e.execute("mix.solo_safe", &json!({"track": a, "value": true})).unwrap_err().to_string();
        assert!(err.contains("Solo In Place"), "{err}");
        mode(&mut e, json!({"mode": "sip"})).unwrap();
        e.execute("mix.solo_safe", &json!({"track": a, "value": true})).unwrap();
        assert!(e.session().tracks[0].mixer.solo_safe);
    }

    #[test]
    fn afl_and_pfl_levels_are_kept_apart_reset_and_bounded() {
        let mut e = engine();
        let level = |e: &mut Engine, p: Value| e.execute("mix.afl_pfl_level", &p).map(|r| r["db"].as_f64().unwrap());
        assert!(level(&mut e, json!({"db": -6})).is_err(), "SIP: the mode has to be named");
        assert_eq!(level(&mut e, json!({"mode": "afl", "db": -10})).unwrap(), -10.0, "set with no solo and no path");
        assert_eq!(level(&mut e, json!({"mode": "pfl", "db": 40})).unwrap(), 12.0, "bounded");
        assert_eq!(level(&mut e, json!({"mode": "afl"})).unwrap(), -10.0, "PFL left AFL alone");
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "pfl"})).unwrap();
        assert_eq!(level(&mut e, json!({"reset": true})).unwrap(), 0.0, "the mode in effect");
        assert_eq!(level(&mut e, json!({"mode": "afl"})).unwrap(), -10.0);
        assert!(level(&mut e, json!({"mode": "cue"})).is_err());
    }

    #[test]
    fn the_path_is_an_undo_step_and_the_levels_and_mode_outlast_undo() {
        let mut e = engine();
        e.mark_clean();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        assert!(e.is_dirty());
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        e.execute("mix.afl_pfl_level", &json!({"db": -10})).unwrap();
        e.execute("mix.solo", &json!({"track": e.session().tracks[0].id.0, "value": true})).unwrap();
        assert!(e.undo(), "the solo");
        assert_eq!(soundcraft_mix::listen_level_db(e.session(), soundcraft_mix::ListenMode::Afl), -10.0, "Undo keeps the level");
        assert_eq!(e.session().edit.solo_mode, "afl");
        assert!(e.undo(), "the path");
        assert_eq!(soundcraft_mix::afl_pfl_path(e.session()), None);
        // AFL stays stored, but with no path the solos are heard in place, and both say so.
        let r = mode(&mut e, json!({})).unwrap();
        assert_eq!((r["mode"].clone(), r["effective"].clone()), (json!("afl"), json!("sip")));
        assert!(r["note"].as_str().is_some_and(|n| n.contains("AFL/PFL path")));
        assert_eq!(e.execute("setup.afl_pfl_path", &json!({})).unwrap()["mode"], "sip");
        assert_eq!(soundcraft_mix::listen_level_db(e.session(), soundcraft_mix::ListenMode::Afl), -10.0);
    }

    /// A stored PFL that a new path brings into effect clears the solos, as a switch to PFL does.
    #[test]
    fn a_path_that_brings_pfl_into_effect_clears_the_solos() {
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "pfl"})).unwrap();
        e.execute("setup.afl_pfl_path", &json!({"path": null})).unwrap();
        e.session_mut().edit.solo_mode = "pfl".into();
        solo_all(&mut e);
        let r = e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        assert_eq!((r["mode"].clone(), r["cleared"].as_array().map(Vec::len)), (json!("pfl"), Some(2)));
        assert!(!solos(&e).iter().any(|s| *s));
    }

    #[test]
    fn stems_bounced_in_afl_mode_are_still_one_track_each() {
        let root = std::env::temp_dir().join(format!("soundcraft-afl-stems-{}", std::process::id()));
        let bounce = |e: &mut Engine, name: &str| {
            let dir = root.join(name);
            let p = json!({"dir": dir.to_string_lossy(), "start": {"seconds": 10.0}, "end": {"seconds": 10.25}, "bit_depth": "32f"});
            e.execute("file.bounce_stems", &p).unwrap();
            let mut names: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|f| f.unwrap().file_name()).collect();
            names.sort();
            names.into_iter().map(|n| std::fs::read(dir.join(n)).unwrap()).collect::<Vec<_>>()
        };
        let mut e = crate::demo::demo_engine();
        let sip = bounce(&mut e, "sip");
        e.execute("setup.afl_pfl_path", &json!({"path": e.session().outputs[0].name.clone()})).unwrap();
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        let afl = bounce(&mut e, "afl");
        let _ = std::fs::remove_dir_all(&root);
        assert!(sip.len() > 1);
        assert!(sip == afl, "the stems are the same in AFL mode");
    }
}
