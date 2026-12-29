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
            "{path?: output path name | null, device_channels?: the open device's outputs} — the output path AFL and PFL solos are heard on; null for none, which makes the AFL and PFL solo modes unavailable (an AFL or PFL mode then becomes SIP and keeps the solos). Without `path`, reads. Returns path, mode (the solo mode in effect), afl_level_db, pfl_level_db, cleared (the solos a path bringing PFL into effect cleared first) and, with device_channels, fits (whether the path has the device channels it needs; the main path always plays)",
            always,
            afl_pfl_path
        ),
        cmd!(noundo "options.solo_mode_afl", "AFL (After Fader Listen)", [], None, "{xor?: bool} — options.solo_mode with mode afl: solos are heard after their faders on the AFL/PFL path. Refused while the session has no AFL/PFL path (the window offers to open I/O Setup instead)", always, |e, p| switch_mode(e, p, "afl")),
        cmd!(noundo "options.solo_mode_pfl", "PFL (Pre Fader Listen)", [], None, "{xor?: bool} — options.solo_mode with mode pfl: solos are heard before their faders on the AFL/PFL path, and every solo is cleared first. Refused while the session has no AFL/PFL path (the window offers to open I/O Setup instead)", always, |e, p| switch_mode(e, p, "pfl")),
        cmd!(
            noundo "mix.afl_pfl_level",
            "AFL/PFL Level",
            [],
            None,
            "{mode?: afl|pfl (default: the solo mode in effect), db?: -144..6, reset?: bool (0 dB)} — the listen level of AFL or PFL solos, kept apart for each; set with no track soloed too. Without db or reset, reads",
            always,
            afl_pfl_level
        ),
    ]
}

/// The AFL/PFL settings of `s` as the commands report them, with whether the path fits a device of
/// `device_channels` outputs when that is given (the engine knows no device of its own).
pub(crate) fn state(s: &Session, device_channels: Option<usize>, cleared: &[u64]) -> Value {
    let level = |mode| f64::from(soundcraft_mix::listen_level_db(s, mode));
    let index = soundcraft_mix::afl_pfl_path_index(s);
    let mut out = json!({
        "path": index.and_then(|i| s.outputs.get(i)).map(|p| p.name.clone()),
        "mode": effective_mode(s),
        "afl_level_db": level(ListenMode::Afl),
        "pfl_level_db": level(ListenMode::Pfl),
        "cleared": cleared,
    });
    if let (Some(channels), Some(i)) = (device_channels, index) {
        // The main path always plays: on its channels, or folded onto the first ones.
        let fits = i == 0 || s.outputs.get(i).is_some_and(|p| soundcraft_mix::output_path_fits(p, channels));
        out["fits"] = json!(fits);
    }
    out
}

/// `options.solo_mode` with `mode`.
fn switch_mode(e: &mut Engine, p: &Value, mode: &str) -> Result<Value> {
    let mut p = if p.is_object() { p.clone() } else { json!({}) };
    p["mode"] = json!(mode);
    super::options::solo_mode(e, &p)
}

/// Clears every solo when PFL came into effect since `before` (the mode in effect then), as a switch
/// to PFL does: a pre-fader signal mustn't come up much louder than the mix. Returns the tracks it unsoloed.
pub(crate) fn clear_for_pfl(s: &mut Session, before: Option<ListenMode>) -> Vec<u64> {
    let mut cleared = Vec::new();
    if soundcraft_mix::listen_mode(s) == Some(ListenMode::Pfl) && before != Some(ListenMode::Pfl) {
        for t in s.tracks.iter_mut().filter(|t| t.mixer.solo) {
            t.mixer.solo = false;
            cleared.push(t.id.0);
        }
    }
    cleared
}

/// Whether Undo or Redo, restoring a document whose own mode was `restored`, would bring solos into
/// PFL that were made outside it: they are cleared then ([`clear_for_pfl`]), as on a switch to PFL.
pub(crate) fn history_brings_solos_into_pfl(s: &Session, restored: Option<ListenMode>) -> bool {
    soundcraft_mix::listen_mode(s) == Some(ListenMode::Pfl) && restored != Some(ListenMode::Pfl) && s.tracks.iter().any(|t| t.mixer.solo)
}

/// The solo mode in effect, as `options.solo_mode` names it: `sip`, `afl` or `pfl`. A stored AFL or
/// PFL with no AFL/PFL path plays as SIP.
pub(crate) fn effective_mode(s: &Session) -> &'static str {
    soundcraft_mix::listen_mode(s).map_or("sip", ListenMode::id)
}

fn afl_pfl_path(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.afl_pfl_path";
    let channels = p.get("device_channels").and_then(Value::as_u64).and_then(|n| usize::try_from(n).ok());
    let Some(v) = p.get("path") else { return Ok(state(e.session(), channels, &[])) };
    let name = match v {
        Value::Null => None,
        Value::String(name) => {
            let path = e.session().outputs.iter().find(|o| o.name.eq_ignore_ascii_case(name.trim()));
            Some(path.ok_or_else(|| bad(id, format!("no output `{}`", name.trim())))?.name.clone())
        }
        _ => return Err(bad(id, "`path` must be an output path name or null")),
    };
    let current = soundcraft_mix::afl_pfl_path_index(e.session()).and_then(|i| e.session().outputs.get(i)).map(|o| o.name.clone());
    // Set to what it is, nothing changes: no step to undo, and Redo stays. Unless it is none while an AFL
    // or PFL mode is stored: then the mode becomes SIP, as when the path goes.
    let stored_listen = soundcraft_mix::stored_listen_mode(e.session()).is_some();
    if current == name && soundcraft_mix::afl_pfl_path(e.session()) == name.as_deref() && !(name.is_none() && stored_listen) {
        return Ok(state(e.session(), channels, &[]));
    }
    let cleared = set_path(e.session_mut(), name.as_deref());
    Ok(state(e.session(), channels, &cleared))
}

/// Store `name` as the AFL/PFL path, or none. With none, an AFL or PFL solo mode becomes SIP (with its
/// X-OR choice), and the solos stay as they are, as any switch to SIP keeps them. A path that brings a
/// stored PFL into effect clears the solos first, as a switch to PFL does. Returns the tracks it unsoloed.
fn set_path(s: &mut Session, name: Option<&str>) -> Vec<u64> {
    let before = soundcraft_mix::listen_mode(s);
    // The output path's own name, whole: a shortened one would name no path.
    let prefix = format!("{AFL_PFL_PATH_KEY}=");
    s.edit.flags.retain(|f| !f.starts_with(&prefix));
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        s.edit.flags.insert(format!("{prefix}{name}"));
    }
    if name.is_none() && soundcraft_mix::stored_listen_mode(s).is_some() {
        s.edit.solo_mode = if s.edit.solo_mode.contains("xor") { "sip+xor".into() } else { "sip".into() };
    }
    clear_for_pfl(s, before)
}

/// The output path `old` was renamed to `new`, or deleted (`None`): the AFL/PFL path follows.
pub(crate) fn follow_output(s: &mut Session, old: &str, new: Option<&str>) {
    if !soundcraft_mix::afl_pfl_path(s).is_some_and(|path| path.eq_ignore_ascii_case(old)) {
        return;
    }
    match new {
        // A rename keeps the mode in effect, so it clears nothing: only the stored name changes. (The
        // output already has its new name, so the mode in effect would look like a switch into PFL.)
        Some(new) => {
            let prefix = format!("{AFL_PFL_PATH_KEY}=");
            s.edit.flags.retain(|f| !f.starts_with(&prefix));
            s.edit.flags.insert(format!("{prefix}{new}"));
        }
        None => drop(set_path(s, None)),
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
    use soundcraft_mix::ListenMode;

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

    fn effective(e: &Engine) -> &'static str {
        super::effective_mode(e.session())
    }

    fn solos(e: &Engine) -> Vec<bool> {
        e.session().tracks.iter().map(|t| t.mixer.solo).collect()
    }

    fn solo_all(e: &mut Engine) {
        let ids: Vec<u64> = e.session().tracks.iter().map(|t| t.id.0).collect();
        e.execute("mix.solo", &json!({"tracks": ids, "value": true, "exclusive": false})).unwrap();
    }

    /// A rename of the path, by I/O Setup or by a new main format, keeps the PFL solos: the mode in
    /// effect doesn't change.
    #[test]
    fn renaming_the_path_in_pfl_keeps_the_solos() {
        // Two solos through the rename, its Undo and its Redo, in AFL and PFL, to another name and to the
        // same name in another case.
        for (m, new) in [("afl", "Cue"), ("afl", "PHONES"), ("pfl", "Cue"), ("pfl", "PHONES")] {
            let mut e = engine();
            e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
            mode(&mut e, json!({"mode": m})).unwrap();
            solo_all(&mut e);
            e.execute("setup.io", &json!({"action": "rename_output", "name": "Phones", "new_name": new})).unwrap();
            assert_eq!((effective(&e), solos(&e)), (m, vec![true, true]), "{m} to {new}: renamed");
            assert!(e.undo());
            assert_eq!((effective(&e), solos(&e)), (m, vec![true, true]), "{m} to {new}: undone");
            assert_eq!(soundcraft_mix::afl_pfl_path(e.session()), Some("Phones"));
            assert!(e.redo());
            assert_eq!((effective(&e), solos(&e)), (m, vec![true, true]), "{m} to {new}: redone");
            assert_eq!(soundcraft_mix::afl_pfl_path(e.session()), Some(new));
        }
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "pfl"})).unwrap();
        solo_all(&mut e);
        e.execute("setup.io", &json!({"action": "rename_output", "name": "Phones", "new_name": "Cue"})).unwrap();
        assert_eq!((effective(&e), solos(&e)), ("pfl", vec![true, true]));
        assert_eq!(soundcraft_mix::afl_pfl_path(e.session()), Some("Cue"));
        e.execute("setup.afl_pfl_path", &json!({"path": "Out 1-2"})).unwrap();
        solo_all(&mut e);
        e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        assert_eq!((effective(&e), solos(&e)), ("pfl", vec![true, true]), "the main path renamed by its format");
        assert_eq!(soundcraft_mix::afl_pfl_path(e.session()), Some("Out 1-6"));
        // Deleting it still goes to SIP and keeps the solos.
        e.execute("setup.afl_pfl_path", &json!({"path": "Cue"})).unwrap();
        e.execute("setup.io", &json!({"action": "delete_output", "name": "Cue"})).unwrap();
        assert_eq!(effective(&e), "sip");
    }

    /// With PFL stored but no path (Undo took the path away), SIP is in effect: X-OR, Latch or an
    /// empty call keep the solos, and an explicit `path: null` makes the stored mode SIP.
    #[test]
    fn a_stored_pfl_without_a_path_clears_no_solos() {
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "pfl"})).unwrap();
        e.undo();
        assert!(e.session().edit.solo_mode.starts_with("pfl") && effective(&e) == "sip", "{}", e.session().edit.solo_mode);
        solo_all(&mut e);
        for p in [json!({"xor": true}), json!({"xor": false}), json!({})] {
            mode(&mut e, p.clone()).unwrap();
            assert_eq!(solos(&e), vec![true, true], "{p}");
        }
        e.execute("setup.afl_pfl_path", &json!({"path": null})).unwrap();
        assert!(e.session().edit.solo_mode.starts_with("sip"), "{}", e.session().edit.solo_mode);
        // A path chosen later brings SIP, not the old PFL: the solos stay.
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        assert_eq!((effective(&e), solos(&e)), ("sip", vec![true, true]));
    }

    /// An output path's name of any length names the AFL/PFL path whole, through a rename too.
    #[test]
    fn a_long_output_name_is_kept_whole() {
        let mut e = engine();
        let long = format!("Phones {}", "x".repeat(300));
        e.execute("setup.io", &json!({"action": "create_output", "name": long, "first_channel": 4, "format": "stereo"})).unwrap();
        let r = e.execute("setup.afl_pfl_path", &json!({"path": long})).unwrap();
        assert_eq!(r["path"], json!(long));
        assert_eq!(soundcraft_mix::afl_pfl_path_index(e.session()), Some(2));
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        assert_eq!(effective(&e), "afl");
        let longer = format!("{long}y");
        e.execute("setup.io", &json!({"action": "rename_output", "name": long, "new_name": longer})).unwrap();
        assert_eq!(soundcraft_mix::afl_pfl_path_index(e.session()), Some(2));
        assert_eq!(effective(&e), "afl");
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
        // From SIP straight to PFL, too, the solos are cleared.
        mode(&mut e, json!({"mode": "sip"})).unwrap();
        assert!(solos(&e).iter().all(|s| *s), "SIP keeps them");
        let r = mode(&mut e, json!({"mode": "pfl"})).unwrap();
        assert_eq!(r["cleared"].as_array().map(Vec::len), Some(2), "SIP to PFL clears");
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        solo_all(&mut e);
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

    /// A basic folder in the selection has no audio path: the Solo Safe refusal judges the other tracks, so
    /// taking a listened track's Solo Safe off still works with one selected.
    #[test]
    fn a_basic_folder_in_the_selection_leaves_solo_safe_to_the_others() {
        let mut e = engine();
        let a = e.session().tracks[0].id;
        e.execute("mix.solo_safe", &json!({"track": a.0, "value": true})).unwrap();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        e.execute("mix.solo", &json!({"tracks": [a.0], "value": true})).unwrap();
        let folder = e.session_mut().add_track(soundcraft_model::TrackKind::BasicFolder, soundcraft_model::ChannelFormat::Stereo, None);
        e.execute("mix.solo_safe", &json!({"tracks": [folder.0, a.0]})).unwrap();
        assert!(!e.session().track(a).unwrap().mixer.solo_safe, "the listened track's Solo Safe went off");
    }

    #[test]
    fn a_track_soloed_in_afl_or_pfl_cannot_be_solo_safe() {
        let mut e = engine();
        let (a, b) = (e.session().tracks[0].id.0, e.session().tracks[1].id.0);
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        e.execute("mix.solo", &json!({"track": a, "value": true})).unwrap();
        let err = e.execute("mix.solo_safe", &json!({"track": a, "value": true})).unwrap_err().to_string();
        assert!(err.contains("AFL or PFL"), "{err}");
        assert!(!e.session().tracks[0].mixer.solo_safe);
        e.execute("mix.solo_safe", &json!({"track": b, "value": true})).unwrap();
        assert!(e.session().tracks[1].mixer.solo_safe, "an unsoloed track can be");
        // Made Safe in SIP, then soloed in AFL: it can still be taken out of Solo Safe.
        e.execute("mix.solo", &json!({"track": b, "value": true})).unwrap();
        e.execute("mix.solo_safe", &json!({"track": b, "value": false})).unwrap();
        assert!(!e.session().tracks[1].mixer.solo_safe, "taken off while soloed");
        mode(&mut e, json!({"mode": "sip"})).unwrap();
        e.execute("mix.solo_safe", &json!({"track": a, "value": true})).unwrap();
        assert!(e.session().tracks[0].mixer.solo_safe, "in place again");
    }

    #[test]
    fn clear_all_solos_clears_listened_solos() {
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        solo_all(&mut e);
        e.execute("mix.clear_solos", &json!({})).unwrap();
        assert!(!solos(&e).iter().any(|s| *s));
        assert!(!e.session().tracks.iter().any(|t| soundcraft_mix::listened(e.session(), t)));
    }

    #[test]
    fn undo_brings_back_no_solo_made_outside_pfl() {
        let mut e = engine();
        let (a, b) = (e.session().tracks[0].id.0, e.session().tracks[1].id.0);
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        e.execute("mix.solo", &json!({"track": a, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": b, "db": -6})).unwrap();
        mode(&mut e, json!({"mode": "pfl"})).unwrap();
        assert!(!solos(&e)[0]);
        assert!(e.undo(), "the volume");
        assert_eq!(e.session().edit.solo_mode, "pfl");
        assert!(!solos(&e)[0], "A, soloed in SIP, doesn't come back in PFL");
        assert!(e.redo());
        // A solo made in PFL is undone and redone as any.
        e.execute("mix.solo", &json!({"track": b, "value": true})).unwrap();
        e.execute("mix.volume", &json!({"track": a, "db": -3})).unwrap();
        assert!(e.undo());
        assert!(solos(&e)[1], "B was soloed in PFL");
    }

    #[test]
    fn a_path_made_under_the_stored_name_brings_pfl_in_and_clears_the_solos() {
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "pfl"})).unwrap();
        // Hand-edited: a stored name no path has yet.
        crate::cmd::more_util::set_text(&mut e.session_mut().edit, soundcraft_mix::AFL_PFL_PATH_KEY, Some("Cue"));
        solo_all(&mut e);
        let r = e.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "first_channel": 4})).unwrap();
        assert_eq!(r["cleared"].as_array().map(Vec::len), Some(2), "{r}");
        assert_eq!(effective(&e), "pfl");
        assert!(!solos(&e).iter().any(|s| *s), "PFL came in: the solos are cleared");
    }

    /// A stored PFL whose path name is "Out 1-6", which no path has, and solos made in SIP: the main
    /// path widened to 5.1 takes that name, PFL comes into effect and the solos are cleared, as when a
    /// path is made under the stored name.
    #[test]
    fn the_main_path_widened_to_the_stored_name_brings_pfl_in_and_clears_the_solos() {
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        mode(&mut e, json!({"mode": "pfl"})).unwrap();
        crate::cmd::more_util::set_text(&mut e.session_mut().edit, soundcraft_mix::AFL_PFL_PATH_KEY, Some("Out 1-6"));
        assert_eq!(effective(&e), "sip");
        solo_all(&mut e);
        let r = e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        assert_eq!(r["output"], "Out 1-6", "{r}");
        assert_eq!(r["cleared"].as_array().map(Vec::len), Some(2), "{r}");
        assert_eq!(effective(&e), "pfl");
        assert!(!solos(&e).iter().any(|s| *s), "PFL came in: the solos are cleared");
        // Undo brings the solos and SIP back together.
        assert!(e.undo());
        assert_eq!((effective(&e), solos(&e)), ("sip", vec![true, true]));
    }

    /// A separate output named "Out 1-6", the AFL path, while the main path is "Out 1-2": widening the
    /// main path to 5.1 keeps its name, so the AFL path stays the separate output and the main mix
    /// plays on.
    #[test]
    fn widening_the_main_path_keeps_its_name_where_another_output_has_the_new_one() {
        let mut e = engine();
        e.execute("setup.io", &json!({"action": "create_output", "name": "Out 1-6", "first_channel": 6})).unwrap();
        e.execute("setup.afl_pfl_path", &json!({"path": "Out 1-6"})).unwrap();
        mode(&mut e, json!({"mode": "afl"})).unwrap();
        let r = e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        assert_eq!(r["output"], "Out 1-2", "{r}");
        assert_eq!(e.session().outputs[0].format, soundcraft_model::ChannelFormat::Surround51);
        assert_eq!(soundcraft_mix::afl_pfl_path_index(e.session()), Some(e.session().outputs.len() - 1), "still the separate output");
        // A bus of the new name keeps it too.
        let mut e = engine();
        e.execute("setup.io", &json!({"action": "create_bus", "name": "Out 1-6"})).unwrap();
        let r = e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        assert_eq!(r["output"], "Out 1-2", "{r}");
    }

    #[test]
    fn the_path_says_whether_it_fits_the_device_and_the_modes_say_why_they_are_off() {
        let mut e = engine();
        let afl = crate::cmd::find_command("options.solo_mode_afl").unwrap();
        // Enabled, as the menu item is; run without a path it says what is missing.
        assert!(afl.info(&e).enabled);
        let refused = e.execute("options.solo_mode_afl", &json!({})).unwrap_err().to_string();
        assert!(refused.contains("AFL/PFL Path"), "{refused}");
        assert_eq!(effective(&e), "sip");
        let r = e.execute("setup.afl_pfl_path", &json!({"path": "Phones", "device_channels": 2})).unwrap();
        assert_eq!(r["fits"], false);
        assert_eq!(e.execute("setup.afl_pfl_path", &json!({"device_channels": 4})).unwrap()["fits"], true);
        e.execute("setup.afl_pfl_path", &json!({"path": "Out 1-2"})).unwrap();
        assert_eq!(e.execute("setup.afl_pfl_path", &json!({"device_channels": 1})).unwrap()["fits"], true, "the main path always plays");
        assert_eq!(e.execute("options.solo_mode_afl", &json!({})).unwrap()["effective"], "afl");
    }

    #[test]
    fn afl_and_pfl_levels_are_kept_apart_reset_and_bounded() {
        let mut e = engine();
        let level = |e: &mut Engine, p: Value| e.execute("mix.afl_pfl_level", &p).map(|r| r["db"].as_f64().unwrap());
        assert!(level(&mut e, json!({"db": -6})).is_err(), "SIP: the mode has to be named");
        assert_eq!(level(&mut e, json!({"mode": "afl", "db": -10})).unwrap(), -10.0, "set with no solo and no path");
        assert_eq!(level(&mut e, json!({"mode": "pfl", "db": 6})).unwrap(), 6.0, "up to +6 dB");
        assert_eq!(level(&mut e, json!({"mode": "pfl", "db": 6.1})).unwrap(), 6.0, "no further");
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

    /// A tiny deterministic generator, so a failing sequence can be run again from its seed.
    struct Rng(u64);

    impl Rng {
        fn below(&mut self, n: usize) -> usize {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 % n.max(1) as u64) as usize
        }
    }

    /// What Undo and Redo take back and bring again: the tracks, the paths and busses, and the
    /// session's AFL/PFL settings.
    fn doc(e: &Engine) -> Value {
        let s = e.session();
        json!({
            "tracks": s.tracks, "outputs": s.outputs, "busses": s.busses,
            "path": soundcraft_mix::afl_pfl_path(s), "mode": s.edit.solo_mode,
            "afl": soundcraft_mix::listen_level_db(s, ListenMode::Afl), "pfl": soundcraft_mix::listen_level_db(s, ListenMode::Pfl),
        })
    }

    /// Random commands as a script or a person might send them, bad ones included: ids of tracks
    /// that are gone, numbers out of range or not numbers, unknown modes and paths. Nothing panics,
    /// the levels stay in range, PFL never comes into effect with a solo made outside it, and
    /// undoing every step and redoing them all ends where the commands left the session.
    #[test]
    fn random_commands_keep_the_afl_pfl_state_sound() {
        for seed in 1..=60u64 {
            let mut rng = Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
            let mut e = engine();
            let (first, steps) = (doc(&e), e.undo_history().len());
            for _ in 0..120 {
                let ids: Vec<u64> = e.session().tracks.iter().map(|t| t.id.0).chain([9_999]).collect();
                let track = ids[rng.below(ids.len())];
                let before = soundcraft_mix::listen_mode(e.session());
                let (id, p) = match rng.below(14) {
                    0 | 1 => ("mix.solo", json!({"track": track, "value": rng.below(2) == 0})),
                    2 => ("mix.solo", json!({"tracks": ids, "exclusive": true, "value": true})),
                    3 => ("options.solo_mode", json!({"mode": (["sip", "afl", "pfl", "momentary", "AFL", "", "pfl+xor"][rng.below(7)])})),
                    4 => ("options.solo_mode", json!({"xor": rng.below(2) == 0})),
                    5 => (
                        "setup.afl_pfl_path",
                        json!({"path": ([json!("Phones"), json!("phones"), json!("Out 1-2"), Value::Null, json!("Nowhere"), json!(7)][rng.below(6)])}),
                    ),
                    6 => (
                        "mix.afl_pfl_level",
                        json!({"mode": (["afl", "pfl", "cue"][rng.below(3)]), "db": ([json!(-1e308), json!(1e308), json!(-0.0), json!("nan"), json!(f64::NAN), json!(6.0)][rng.below(6)])}),
                    ),
                    7 => ("mix.afl_pfl_level", json!({"reset": true})),
                    8 => (
                        "setup.io",
                        json!({"action": "rename_output", "name": (["Phones", "Cue"][rng.below(2)]), "new_name": (["Cue", "Phones"][rng.below(2)])}),
                    ),
                    9 => ("setup.io", json!({"action": (["delete_output", "create_output"][rng.below(2)]), "name": "Phones", "first_channel": 2})),
                    10 => ("mix.mute", json!({"track": track})),
                    11 => ("mix.solo_safe", json!({"track": track})),
                    12 => ("mix.clear_solos", json!({})),
                    _ => ("track.new", json!({"kind": (["audio", "aux", "midi", "folder"][rng.below(4)])})),
                };
                let _ = e.execute(id, &p);
                // An Undo may bring back PFL as it was, with the solos made in it: that is no switch.
                let undone = rng.below(10) == 0 && e.undo_history().len() > steps && e.undo();
                let s = e.session();
                for mode in [ListenMode::Afl, ListenMode::Pfl] {
                    let db = soundcraft_mix::listen_level_db(s, mode);
                    assert!(db.is_finite() && (-144.0..=6.0).contains(&db), "seed {seed}: {id} {p}: {db}");
                }
                // PFL that came into effect with this command finds no solo.
                if !undone && soundcraft_mix::listen_mode(s) == Some(ListenMode::Pfl) && before != Some(ListenMode::Pfl) {
                    assert!(!solos(&e).iter().any(|x| *x), "seed {seed}: {id} {p} brought PFL in with solos");
                }
            }
            let end = doc(&e);
            let mut undone = 0;
            while e.undo_history().len() > steps && e.undo() {
                undone += 1;
            }
            // Back where it began: the tracks, paths and busses, and the AFL/PFL path (Undo keeps
            // the mode and the levels, as it keeps every Option).
            for key in ["tracks", "outputs", "busses", "path"] {
                assert_eq!(doc(&e)[key], first[key], "seed {seed}: undo all: {key}");
            }
            for _ in 0..undone {
                assert!(e.redo());
            }
            // Redo may clear solos that come back into PFL from outside it; the rest is as it was.
            let mut back = doc(&e);
            let mut want = end.clone();
            if soundcraft_mix::listen_mode(e.session()) == Some(ListenMode::Pfl) {
                for d in [&mut back, &mut want] {
                    for t in d["tracks"].as_array_mut().into_iter().flatten() {
                        t["mixer"]["solo"] = json!(false);
                    }
                }
            }
            assert_eq!(back, want, "seed {seed}: undo all, redo all");
        }
    }

    /// Ten thousand mode switches in a row, with solos coming and going: every switch to PFL
    /// clears them, every other keeps them, and nothing builds up.
    #[test]
    fn ten_thousand_mode_switches_follow_the_rule_every_time() {
        let mut e = engine();
        e.execute("setup.afl_pfl_path", &json!({"path": "Phones"})).unwrap();
        for i in 0..10_000 {
            let to = ["afl", "pfl", "sip"][i % 3];
            if i % 2 == 0 {
                solo_all(&mut e);
            }
            let had = solos(&e);
            let was = effective(&e);
            mode(&mut e, json!({"mode": to})).unwrap();
            let want = if to == "pfl" && was != "pfl" { vec![false; had.len()] } else { had };
            assert_eq!(solos(&e), want, "switch {i} to {to}");
        }
        assert!(e.session().edit.flags.iter().filter(|f| f.starts_with(soundcraft_mix::AFL_PFL_PATH_KEY)).count() == 1);
    }
}
