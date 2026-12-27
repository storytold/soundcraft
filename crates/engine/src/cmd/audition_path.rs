//! Setup › I/O's Audition Path: the output path previews of files play on (the Workspace
//! browser's, and any later preview that plays through the player). Unset, it is the main path;
//! No Output sends previews nowhere.

use super::{CommandSpec, always, bad, path_settings};
use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_mix::{AUDITION_NONE, AUDITION_PATH_KEY, MAX_HARDWARE_CHANNELS, audition_off, audition_path, output_path_named, path_setting};
use soundcraft_model::Session;

pub fn specs() -> Vec<CommandSpec> {
    vec![cmd!(
        "setup.audition_path",
        "Audition Path",
        [],
        None,
        "{path?: output path name, \"none\" (or \"no output\") for No Output, or null for the default (the main path; naming it is the same); omitted: read, device_channels?: the device's outputs} — where previews of files play; with No Output they are not heard. A preview under way keeps its path; one heard nowhere plays on a path chosen while it plays. Deleting the chosen path sets No Output. Returns path (null: default, \"none\": No Output), resolved (the path named, or the main path by default; null with No Output), its first_channel (0-based; null with No Output) and channels (0 with No Output) and, with device_channels, fits: false when the path is beyond the device, and previews then play on the main path (true with No Output: nothing to place, and nothing is heard)",
        always,
        run
    )]
}

fn run(e: &mut Engine, p: &Value) -> Result<Value> {
    let id = "setup.audition_path";
    if let Some(asked) = p.get("path") {
        // Naming the main path when the setting already names it explicitly (as a session file may)
        // changes nothing that plays. Default (null) does take such a setting off, and a stale one
        // naming a path no longer there: that is how either goes away.
        let mut main_named = false;
        let path = match asked {
            Value::Null => None,
            // A session file may hold a path without a name; no one chooses it by an empty one.
            Value::String(name) if name.trim().is_empty() => return Err(bad(id, "`path` must name an output path, or be null for the default")),
            Value::String(name) if is_no_output(name) => Some(AUDITION_NONE.to_string()),
            Value::String(name) => {
                let (index, path) =
                    output_path_named(e.session(), name.trim()).ok_or_else(|| bad(id, format!("no output path `{}`", name.trim())))?;
                // The main path is the default: one setting for it, which follows it as the main path does.
                main_named = index == 0;
                (index > 0).then(|| path.name.clone())
            }
            _ => return Err(bad(id, "`path` must be an output path's name, or null for the default")),
        };
        // Set to what it is, nothing changes: no step to undo, and Redo stays.
        let same = match (path_setting(e.session(), AUDITION_PATH_KEY), path.as_deref()) {
            (Some(now), Some(asked)) if asked == AUDITION_NONE => soundcraft_mix::names_no_output(now),
            (Some(now), Some(asked)) => now == asked,
            (now, asked) => now == asked,
        } || (main_named && matches!(audition_path(e.session()), Some((0, _))));
        if !same {
            path_settings::store(&mut e.session_mut().edit, AUDITION_PATH_KEY, path.as_deref());
        }
    }
    let device = match p.get("device_channels") {
        None => None,
        Some(n) => Some(
            n.as_u64()
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n <= MAX_HARDWARE_CHANNELS)
                .ok_or_else(|| bad(id, format!("`device_channels` must be a whole number from 0 to {MAX_HARDWARE_CHANNELS}")))?,
        ),
    };
    Ok(state(e.session(), device))
}

/// Why a preview is not heard with No Output, and where to change it.
pub(super) const SILENT_PREVIEWS: &str = "the Audition Path is No Output, so previews are not heard: choose an Audition Path in Setup › I/O";

/// What `setup.io` says when deleting the Audition Path's output set No Output.
pub(super) const DELETED_NOTE: &str = "Audition Path set to No Output: its output path was deleted";

/// Whether `name` asks for No Output, as track routing words it.
fn is_no_output(name: &str) -> bool {
    soundcraft_mix::names_no_output(name)
}

/// The setting, the path it names (the main path by default) and, on a device of `device` outputs,
/// whether previews can play there.
fn state(s: &Session, device: Option<usize>) -> Value {
    if audition_off(s) {
        let mut state = json!({"path": AUDITION_NONE, "resolved": null, "first_channel": null, "channels": 0});
        if device.is_some() {
            // Nothing to fit: nothing plays.
            state["fits"] = json!(true);
        }
        return state;
    }
    let named = audition_path(s);
    let (index, path) = named.or_else(|| s.outputs.first().map(|main| (0, main))).map_or((0, None), |(i, path)| (i, Some(path)));
    let channels = if index == 0 { s.main_format().channels() } else { path.map_or(0, |path| path.format.channels()) };
    let mut state = json!({
        // The main path is the default, also when a session names it.
        "path": named.filter(|(index, _)| *index > 0).map(|(_, path)| path.name.clone()),
        "resolved": path.map(|path| path.name.clone()),
        "first_channel": path.map_or(0, |path| path.first_channel),
        "channels": channels,
    });
    if let Some(device) = device {
        // The main mix plays on any device, folded when it is narrower; another path only where it fits.
        state["fits"] = json!(index == 0 || !soundcraft_mix::preview_target(s, device).main);
    }
    state
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::{Value, json};

    fn set(e: &mut Engine, path: Value) -> Value {
        e.execute("setup.audition_path", &json!({"path": path})).unwrap()
    }

    fn io(e: &mut Engine, args: Value) {
        e.execute("setup.io", &args).unwrap();
    }

    fn named(e: &Engine) -> Option<&str> {
        soundcraft_mix::path_setting(e.session(), soundcraft_mix::AUDITION_PATH_KEY)
    }

    /// An engine with a second stereo path, "Phones" on channels 3-4.
    fn with_phones() -> Engine {
        let mut e = Engine::default();
        io(&mut e, json!({"action": "create_output", "name": "Phones", "first_channel": 2}));
        e
    }

    #[test]
    fn a_path_is_chosen_by_name_in_any_case_and_the_default_is_the_main_path() {
        let mut e = with_phones();
        let read = e.execute("setup.audition_path", &json!({})).unwrap();
        assert_eq!(read["path"], Value::Null);
        assert_eq!(read["resolved"], "Out 1-2");
        let r = set(&mut e, json!("phones"));
        assert_eq!((r["path"].as_str(), r["resolved"].as_str(), r["first_channel"].as_u64()), (Some("Phones"), Some("Phones"), Some(2)));
        assert_eq!(named(&e), Some("Phones"), "stored as the path is spelt");
        assert!(e.execute("setup.audition_path", &json!({"path": "Nowhere"})).unwrap_err().to_string().contains("no output path"));
        assert!(e.execute("setup.audition_path", &json!({"path": 3})).is_err());
        assert_eq!(named(&e), Some("Phones"), "a refusal changes nothing");
        assert_eq!(set(&mut e, Value::Null)["path"], Value::Null);
        assert_eq!(named(&e), None);
        set(&mut e, json!("Phones"));
        let main = set(&mut e, json!("out 1-2"));
        assert_eq!((main["path"].clone(), main["resolved"].as_str()), (Value::Null, Some("Out 1-2")), "naming the main path is the default");
        assert_eq!(named(&e), None);
        // A session that names the main path reads as the default.
        crate::cmd::path_settings::store(&mut e.session_mut().edit, soundcraft_mix::AUDITION_PATH_KEY, Some("Out 1-2"));
        assert_eq!(e.execute("setup.audition_path", &json!({})).unwrap()["path"], Value::Null);
    }

    #[test]
    fn a_choice_is_one_undo_step_and_choosing_it_again_is_none() {
        let mut e = with_phones();
        let steps = e.undo_history().len();
        set(&mut e, json!("Phones"));
        assert_eq!(e.undo_history().len(), steps + 1);
        set(&mut e, json!("PHONES"));
        e.execute("setup.audition_path", &json!({})).unwrap();
        assert_eq!(e.undo_history().len(), steps + 1, "the same path again, or a read, is no step");
        assert!(e.undo());
        assert_eq!(named(&e), None);
        assert!(e.redo());
        assert_eq!(named(&e), Some("Phones"));
    }

    #[test]
    fn the_choice_follows_the_path_through_renames_and_back_to_the_default_when_it_is_deleted() {
        let mut e = with_phones();
        set(&mut e, json!("Phones"));
        io(&mut e, json!({"action": "rename_output", "name": "phones", "new_name": "Cans"}));
        assert_eq!(named(&e), Some("Cans"));
        let deleted = e.execute("setup.io", &json!({"action": "delete_output", "name": "Cans"})).unwrap();
        assert_eq!(named(&e), Some("none"), "No Output: previews of a deleted path aren't heard elsewhere");
        assert_eq!(deleted["note"], super::DELETED_NOTE, "and the result says so");
        assert!(e.undo());
        assert_eq!(named(&e), Some("Cans"), "Undo brings both back");
        set(&mut e, Value::Null);
        // The main path, renamed by a change of the main format: the default follows it.
        e.execute("setup.main_format", &json!({"format": "5.1"})).unwrap();
        let read = e.execute("setup.audition_path", &json!({})).unwrap();
        assert_eq!((read["resolved"].as_str(), read["channels"].as_u64()), (Some("Out 1-6"), Some(6)));
    }

    #[test]
    fn default_keeps_the_chosen_path_as_one_in_use_and_names_it_as_it_names_the_others() {
        let mut e = with_phones();
        io(&mut e, json!({"action": "create_output", "name": "Spare", "first_channel": 6}));
        set(&mut e, json!("Phones"));
        io(&mut e, json!({"action": "default_outputs", "channels": 4}));
        let names: Vec<&str> = e.session().outputs.iter().map(|path| path.name.as_str()).collect();
        assert_eq!(names, ["Out 1-2", "Out 3-4"], "the unused path goes, the chosen one stays");
        assert_eq!(named(&e), Some("Out 3-4"));
    }

    #[test]
    fn a_path_beyond_the_device_does_not_fit_and_the_main_path_always_does() {
        let mut e = with_phones();
        assert_eq!(e.execute("setup.audition_path", &json!({"device_channels": 2})).unwrap()["fits"], true);
        set(&mut e, json!("Phones"));
        assert_eq!(e.execute("setup.audition_path", &json!({"device_channels": 2})).unwrap()["fits"], false);
        assert_eq!(e.execute("setup.audition_path", &json!({"device_channels": 4})).unwrap()["fits"], true);
        assert!(e.execute("setup.audition_path", &json!({})).unwrap().get("fits").is_none(), "no device, no answer");
        for wrong in [json!(-1), json!("4"), json!(2.5), Value::Null] {
            assert!(e.execute("setup.audition_path", &json!({"device_channels": wrong})).is_err(), "{wrong}");
        }
    }

    #[test]
    fn the_command_is_described_for_agents_and_kept_out_of_the_menus() {
        let spec = crate::cmd::command_specs().iter().find(|spec| spec.id == "setup.audition_path").unwrap();
        assert!(spec.menu.is_empty() && spec.undoable);
        assert!(spec.params.contains("path?") && spec.params.contains("null"));
    }

    /// What a control-port client may send: every wrong kind of value, names no path has, a very
    /// long name, and thousands of changes in a row. Refusals change nothing; the rest leave one
    /// well-formed setting that Undo takes back.
    #[test]
    fn odd_requests_are_refused_or_kept_whole() {
        let mut e = with_phones();
        for wrong in [json!(true), json!(1.5), json!(f64::MAX), json!([]), json!({}), json!(["Phones"]), json!(""), json!("   ")] {
            assert!(e.execute("setup.audition_path", &json!({"path": wrong})).is_err(), "{wrong}");
        }
        let most = soundcraft_mix::MAX_HARDWARE_CHANNELS;
        for wrong in [json!(u64::MAX), json!(-0.0), json!(1e300), json!(most + 1)] {
            assert!(e.execute("setup.audition_path", &json!({"device_channels": wrong})).is_err(), "{wrong}");
        }
        for edge in [0, most] {
            assert!(e.execute("setup.audition_path", &json!({"device_channels": edge})).is_ok(), "{edge}");
        }
        for name in ["x".repeat(100_000), "Phones\0".into(), "Pho nes".into(), "Phönes".into()] {
            assert!(e.execute("setup.audition_path", &json!({"path": name})).is_err());
        }
        assert_eq!(named(&e), None, "refusals change nothing");
        assert_eq!(set(&mut e, json!("  phones\n"))["path"], "Phones", "white space around a name is dropped as setup.io drops it");
        let steps = e.undo_history().len();
        for i in 0..10_000 {
            set(&mut e, if i % 2 == 0 { Value::Null } else { json!("Phones") });
        }
        assert_eq!(named(&e), Some("Phones"));
        assert!(e.session().edit.flags.iter().filter(|f| f.starts_with("io.audition_path=")).count() == 1, "one setting");
        assert_eq!(e.undo_history().len(), (steps + 10_000).min(e.history_limit), "each change a step, as far as Undo keeps them");
        assert!(e.undo());
        assert_eq!(named(&e), None);
        assert!(e.undo());
        assert_eq!(named(&e), Some("Phones"), "and the one before it");
    }

    /// No Output: chosen by "none" or "no output" in any case, read back as such, one undo step,
    /// and a preview asked for then is sent, but its reply says it isn't heard and why.
    #[test]
    fn no_output_is_a_choice_and_a_preview_then_says_it_is_not_heard() {
        let mut e = with_phones();
        for asked in ["none", "No Output", "  NONE "] {
            set(&mut e, json!("Phones"));
            let r = set(&mut e, json!(asked));
            assert_eq!((r["path"].as_str(), r["resolved"].clone(), r["channels"].as_u64()), (Some("none"), Value::Null, Some(0)), "{asked}");
        }
        assert_eq!(e.execute("setup.audition_path", &json!({"device_channels": 2})).unwrap()["fits"], true);
        let steps = e.undo_history().len();
        set(&mut e, json!("no output"));
        assert_eq!(e.undo_history().len(), steps, "No Output again is no step");
        assert!(e.undo());
        assert_eq!(named(&e), Some("Phones"));
        assert!(e.redo());
        // Deleting another path leaves No Output and says nothing.
        let deleted = e.execute("setup.io", &json!({"action": "delete_output", "name": "Phones"})).unwrap();
        assert!(deleted.get("note").is_none() && named(&e) == Some("none"));
        let dir = std::env::temp_dir().join(format!("sc-audition-none-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let wav = dir.join("tone.wav");
        let tone = craft_audio::AudioBuffer { sample_rate: 8_000, channels: vec![vec![0.25; 800]] };
        std::fs::write(&wav, craft_audio::encode(&tone, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
        e.live_audio = true;
        let r = e.execute("file.preview_audio", &json!({"path": wav})).unwrap();
        assert_eq!((&r["sent"], &r["audible"], &r["reason"]), (&json!(true), &json!(false), &json!("audition_path_none")));
        assert!(r["message"].as_str().is_some_and(|m| m.contains("Audition Path")));
        set(&mut e, Value::Null);
        let r = e.execute("file.preview_audio", &json!({"path": wav})).unwrap();
        assert_eq!((&r["audible"], r.get("reason")), (&json!(true), None), "heard on the main path");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A session file may hold an output path called "None". No Output never names it: renaming
    /// it, or Default deleting it as unused, leaves No Output alone, and asking for No Output in
    /// another case is no new step.
    #[test]
    fn no_output_never_names_a_path_called_none_from_a_session_file() {
        let loaded = || {
            let mut e = with_phones();
            let none = soundcraft_model::OutputPath { name: "None".into(), first_channel: 4, format: soundcraft_model::ChannelFormat::Stereo };
            e.session_mut().outputs.push(none);
            crate::cmd::path_settings::store(&mut e.session_mut().edit, soundcraft_mix::AUDITION_PATH_KEY, Some("NONE"));
            e
        };
        let mut e = loaded();
        for stored in ["NONE", " No Output ", "no output"] {
            crate::cmd::path_settings::store(&mut e.session_mut().edit, soundcraft_mix::AUDITION_PATH_KEY, Some(stored));
            let steps = e.undo_history().len();
            set(&mut e, json!("none"));
            assert_eq!((e.undo_history().len(), named(&e)), (steps, Some(stored)), "No Output already, in other words");
        }
        // A path stored in another case than the path has is a real change: it's stored as spelt.
        crate::cmd::path_settings::store(&mut e.session_mut().edit, soundcraft_mix::AUDITION_PATH_KEY, Some("phones"));
        let steps = e.undo_history().len();
        set(&mut e, json!("Phones"));
        assert_eq!((named(&e), e.undo_history().len()), (Some("Phones"), steps + 1));
        set(&mut e, json!("none"));
        io(&mut e, json!({"action": "rename_output", "name": "None", "new_name": "Cans"}));
        assert!(soundcraft_mix::audition_off(e.session()), "{:?}", named(&e));
        let mut e = loaded();
        io(&mut e, json!({"action": "default_outputs", "channels": 8}));
        assert!(soundcraft_mix::audition_off(e.session()), "{:?}", named(&e));
        assert!(!e.session().outputs.iter().any(|path| path.name == "None"), "not kept in use by No Output");
    }

    /// A session file may hold a path without a name: no one chooses it by an empty one. And naming
    /// the main path where the setting already names it explicitly is no step: nothing changes.
    #[test]
    fn an_empty_name_is_refused_and_naming_the_main_path_again_is_no_step() {
        let mut e = with_phones();
        let nameless = soundcraft_model::OutputPath { name: String::new(), first_channel: 4, format: soundcraft_model::ChannelFormat::Stereo };
        e.session_mut().outputs.push(nameless);
        for empty in ["", "   "] {
            assert!(e.execute("setup.audition_path", &json!({"path": empty})).is_err(), "{empty:?}");
        }
        assert_eq!(named(&e), None, "the nameless path wasn't chosen");
        crate::cmd::path_settings::store(&mut e.session_mut().edit, soundcraft_mix::AUDITION_PATH_KEY, Some("Out 1-2"));
        let steps = e.undo_history().len();
        for main in ["Out 1-2", "out 1-2"] {
            let r = set(&mut e, json!(main));
            assert_eq!((r["path"].clone(), r["resolved"].as_str()), (Value::Null, Some("Out 1-2")));
        }
        assert_eq!(e.undo_history().len(), steps, "the main path, as it was: no step");
        set(&mut e, Value::Null);
        assert_eq!((named(&e), e.undo_history().len()), (None, steps + 1), "Default takes the explicit name off");
    }

    /// An empty value in a session file names no path: Default on the Output page doesn't keep a
    /// path without a name for it, nor make it the Audition Path by renaming it.
    #[test]
    fn an_empty_value_never_names_a_path_without_a_name() {
        let mut e = Engine::default();
        let nameless = soundcraft_model::OutputPath { name: String::new(), first_channel: 4, format: soundcraft_model::ChannelFormat::Stereo };
        e.session_mut().outputs.push(nameless);
        crate::cmd::path_settings::store(&mut e.session_mut().edit, soundcraft_mix::AUDITION_PATH_KEY, Some(""));
        assert!(soundcraft_mix::audition_path(e.session()).is_none());
        io(&mut e, json!({"action": "default_outputs", "channels": 8}));
        assert!(soundcraft_mix::audition_path(e.session()).is_none(), "{:?}", named(&e));
        assert!(soundcraft_mix::preview_target(e.session(), 8).main, "previews stay on the main path");
    }
}
