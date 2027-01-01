use super::args::{CmdSpec, EngineArgs, RunArgs, ScriptArgs, TimeArg};
use super::devices::Devices;
use super::error::{CliError, unicode};
use super::output::print_json;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, EngineError};
use std::io::Write;
use std::path::{Path, PathBuf};

/// The app's autosave folder in its settings folder.
const AUTOSAVE: &str = "Autosave";

/// Runs one command. Those that play, record or list devices go to `devices`. One only the open
/// window can carry out (`window.plugin`, say) says it needs the window, rather than that it is
/// unknown or `{}`.
fn execute(e: &mut Engine, devices: &mut Devices, id: &str, params: &Value) -> Result<Value, EngineError> {
    if let Some(done) = devices.execute(e, id, params) {
        return done;
    }
    if soundcraft_engine::cmd::needs_window(id) {
        return Err(EngineError::Disabled(
            id.to_owned(),
            "it needs the open SoundCraft window: run it through `soundcraft-cli app` while SoundCraft is open".into(),
        ));
    }
    e.execute(id, params)
}

/// One stderr line per media file a session refers to but could not load (the exit code is unchanged).
pub(crate) fn warn_missing(err: &mut dyn Write, missing: &[String]) {
    for m in missing {
        outln!(err, "warning: missing media: {m}");
    }
}

/// One stderr line per message the engine queued since it held `before` (a plugin favorites file
/// moved aside, say), which the window would show in its status line.
fn warn_messages(e: &Engine, before: u64, err: &mut dyn Write) {
    let kept = e.messages_since(before);
    // The engine keeps only its latest messages: say how many earlier ones it no longer has.
    let all = usize::try_from(e.messages_total().saturating_sub(before)).unwrap_or(usize::MAX);
    if all > kept.len() {
        outln!(err, "warning: {} earlier warnings not shown", all - kept.len());
    }
    for m in kept {
        let _ = err.write_all(crate::logger::line(log::Level::Warn, m).as_bytes());
    }
}

/// The outputs go to the engine as JSON text, so a non-Unicode one is refused before any command runs.
fn load_engine(args: &EngineArgs, settings: Option<&Path>, err: &mut dyn Write) -> Result<Engine, CliError> {
    let mut e = load_session(args, err)?;
    if let Some(dir) = settings {
        e.set_settings_dir(dir);
        e.recovery.folder = Some(dir.join(AUTOSAVE));
    }
    Ok(e)
}

/// The per-user settings the engine keeps itself (plugin favorites and hidden plugins), in the
/// app's settings folder, so `plugins.*` here change the same marks the open app shows. Nothing
/// is read yet but the folders the user added, which the plugin hosts search from the first scan on: each command
/// reads the marks under the roots in force for it.
pub(crate) fn with_user_settings(e: &mut Engine) {
    if let Some(dir) = settings_dir() {
        e.set_settings_dir(&dir);
        e.recovery.folder = Some(dir.join(AUTOSAVE));
    }
}

pub(crate) fn settings_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok();
    let name = exe.as_deref().and_then(std::path::Path::file_stem).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    // The channel the binary was built for: a Nightly build is told by it even under a plain name (the Linux tar's
    // bin/soundcraft-cli), not only by a name that says so.
    let channel = option_env!("SOUNDCRAFT_BUILD_CHANNEL");
    user_settings_dir(|v| std::env::var_os(v), &name, channel, soundcraft_automation::profile::config_dir)
}

/// Where this run keeps the user's plugin marks; `None` keeps them for this run only. A run without preferences
/// (`SOUNDCRAFT_NO_PREFS` on) reads and writes none. The Nightly CLI's settings are the Launcher's private profile,
/// which it can't find on its own, and Stable's aren't its to change: unless `SOUNDCRAFT_CONFIG_DIR` names a folder,
/// it keeps them for the run. A Nightly CLI is one built for that channel (`build_channel`) or named for it.
fn user_settings_dir(
    env: impl Fn(&str) -> Option<std::ffi::OsString>,
    exe_name: &str,
    build_channel: Option<&str>,
    config_dir: impl FnOnce() -> Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let on = |v: std::ffi::OsString| matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "1" | "on" | "true" | "yes");
    if env("SOUNDCRAFT_NO_PREFS").is_some_and(on) {
        return None;
    }
    let nightly = build_channel.is_some_and(|c| c.trim().eq_ignore_ascii_case("nightly-v1")) || exe_name.to_ascii_lowercase().contains("nightly");
    if nightly && env("SOUNDCRAFT_CONFIG_DIR").is_none() {
        return None;
    }
    config_dir()
}

fn load_session(args: &EngineArgs, err: &mut dyn Write) -> Result<Engine, CliError> {
    if let Some(bounce) = &args.bounce {
        unicode(bounce)?;
    }
    if let Some(save) = args.save_path() {
        unicode(&save)?;
    }
    if let Some(p) = &args.input {
        let mut e = Engine::default();
        let missing = soundcraft_engine::io::open_session(&mut e, p)?;
        warn_missing(err, &missing);
        Ok(e)
    } else if args.demo {
        Ok(soundcraft_engine::demo::demo_engine())
    } else {
        Ok(Engine::default())
    }
}

/// A plugin scan started in the background would stop with this program, also when a later command failed: it is waited
/// for.
fn wait_for_scan(e: &mut Engine) {
    while e.plugin_scan_status().running {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

fn finish(e: &mut Engine, args: &EngineArgs, out: &mut dyn Write) -> Result<(), CliError> {
    if let Some(path) = &args.bounce {
        // Without --start, from the session's start and not from the edit selection the commands left; without --end,
        // to the session's end.
        let mut p = json!({"path": unicode(path)?, "replace": args.replace, "start": args.start.as_ref().map_or(json!(0), TimeArg::to_json)});
        if let Some(s) = &args.end {
            p["end"] = s.to_json();
        }
        let v = e.execute("file.bounce_mix", &p)?;
        outln!(out, "{v}");
    }
    if let Some(path) = args.save_path() {
        let v = e.execute("session.save", &json!({"path": unicode(&path)?, "replace": true}))?;
        outln!(out, "{v}");
    }
    if args.inspect {
        print_json(out, &soundcraft_engine::inspect::session(e, false), args.compact);
    }
    Ok(())
}

fn enable_recovery_after_record(e: &mut Engine, id: &str, result: &Result<Value, EngineError>) {
    if id == "transport.record"
        && let Ok(v) = result
        && v["clips"].as_array().is_some_and(|c| !c.is_empty())
    {
        e.recovery.keeper = soundcraft_engine::recovery::Keeper::Commands;
    }
}

fn with_recovery(e: &mut Engine, source: CliError) -> CliError {
    if e.recovery.keeper != soundcraft_engine::recovery::Keeper::Commands || !e.is_dirty() {
        return source;
    }
    soundcraft_engine::recovery::keep_changes(e);
    match e.recovery.flush() {
        Ok(Some(recovery)) => CliError::WithRecovery { source: Box::new(source), recovery },
        Ok(None) => source,
        Err(reason) => CliError::RecoveryFailed { source: Box::new(source), reason },
    }
}

pub(crate) fn run_cmds(args: &RunArgs, settings: Option<&Path>, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let mut devices = super::devices::new();
    run_cmds_with(args, settings, &mut |e, id, p| execute(e, &mut devices, id, p), out, err)
}

fn run_cmds_with(
    args: &RunArgs,
    settings: Option<&Path>,
    exec: &mut dyn FnMut(&mut Engine, &str, &Value) -> Result<Value, EngineError>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CliError> {
    let mut e = load_engine(&args.engine, settings, err)?;
    let ran = each_cmd(&mut e, args, exec, out, err);
    wait_for_scan(&mut e);
    if let Err(source) = ran {
        return Err(with_recovery(&mut e, source));
    }
    let finished = finish(&mut e, &args.engine, out);
    soundcraft_engine::recovery::keep_changes(&mut e);
    finished.map_err(|source| with_recovery(&mut e, source))
}

fn each_cmd(
    e: &mut Engine,
    args: &RunArgs,
    exec: &mut dyn FnMut(&mut Engine, &str, &Value) -> Result<Value, EngineError>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CliError> {
    for CmdSpec { id, params } in &args.cmd {
        let before = e.messages_total();
        let result = exec(e, id, params);
        enable_recovery_after_record(e, id, &result);
        soundcraft_engine::recovery::keep_changes(e);
        warn_messages(e, before, err);
        match result {
            Ok(v) => outln!(out, "{id}: {v}"),
            Err(source) => return Err(CliError::Command { id: id.clone(), source }),
        }
    }
    Ok(())
}

pub(crate) fn script(args: &ScriptArgs, settings: Option<&Path>, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let mut devices = super::devices::new();
    script_with(args, settings, &mut |e, id, p| execute(e, &mut devices, id, p), out, err)
}

fn script_with(
    args: &ScriptArgs,
    settings: Option<&Path>,
    exec: &mut dyn FnMut(&mut Engine, &str, &Value) -> Result<Value, EngineError>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<(), CliError> {
    let path = &args.file;
    let text = std::fs::read_to_string(path).map_err(|source| CliError::File { path: path.clone(), source })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut e = load_engine(&args.engine, settings, err)?;
    let ran = each_line(&mut e, args, text, exec, out, err);
    wait_for_scan(&mut e);
    let failed = match ran {
        Ok(failed) => failed,
        Err(source) => return Err(with_recovery(&mut e, source)),
    };
    let finished = finish(&mut e, &args.engine, out);
    soundcraft_engine::recovery::keep_changes(&mut e);
    finished.map_err(|source| with_recovery(&mut e, source))?;
    if failed { Err(with_recovery(&mut e, CliError::ScriptFailed)) } else { Ok(()) }
}

/// Whether a line failed that `--keep-going` went past.
fn each_line(
    e: &mut Engine,
    args: &ScriptArgs,
    text: &str,
    exec: &mut dyn FnMut(&mut Engine, &str, &Value) -> Result<Value, EngineError>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> Result<bool, CliError> {
    let path = &args.file;
    let keep = args.keep_going;
    let mut failed = false;
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (id, p) = line.split_once(char::is_whitespace).unwrap_or((line, "{}"));
        let params = serde_json::from_str::<Value>(p.trim()).map_err(|source| CliError::ScriptJson { path: path.clone(), line: n + 1, source })?;
        let before = e.messages_total();
        let result = exec(e, id, &params);
        enable_recovery_after_record(e, id, &result);
        soundcraft_engine::recovery::keep_changes(e);
        warn_messages(e, before, err);
        match result {
            Ok(v) => outln!(out, "{id}: {v}"),
            Err(source) => {
                let failure = CliError::ScriptLine { path: path.clone(), line: n + 1, id: id.to_owned(), source };
                if !keep {
                    return Err(failure);
                }
                outln!(err, "{failure}");
                failed = true;
            }
        }
    }
    Ok(failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_record_exec(e: &mut Engine, id: &str, p: &Value) -> Result<Value, EngineError> {
        if id == "transport.record" {
            if p.get("empty").and_then(Value::as_bool) == Some(true) {
                return Ok(json!({"clips": []}));
            }
            e.execute("track.new", &json!({"name": "Take", "kind": "midi"}))?;
            return Ok(json!({"clips": [1]}));
        }
        e.execute(id, p)
    }

    fn engine_args(save: Option<PathBuf>) -> EngineArgs {
        EngineArgs {
            input: None,
            demo: false,
            bounce: None,
            replace: false,
            start: None,
            end: None,
            save,
            inspect: false,
            compact: false,
            in_place: false,
        }
    }

    #[test]
    fn a_failed_run_or_script_autosaves_a_recorded_take_and_names_its_folder() {
        let root = std::env::temp_dir().join(format!("sc-cli-run-recovery-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let settings = root.join("settings");
        let autosaves = settings.join(AUTOSAVE);

        // `run` with a later failing command preserves the recorded take.
        let args = RunArgs {
            engine: engine_args(Some(root.join("take.scraft"))),
            cmd: vec![
                CmdSpec { id: "transport.record".into(), params: json!({"seconds": 1}) },
                CmdSpec { id: "nosuch.cmd".into(), params: json!({}) },
            ],
        };
        let err = run_cmds_with(&args, Some(&settings), &mut fake_record_exec, &mut Vec::new(), &mut Vec::new()).unwrap_err().to_string();
        assert!(err.contains(&autosaves.display().to_string()), "{err}");
        let left = soundcraft_engine::autosave::leftovers(&autosaves);
        assert_eq!(left.len(), 1);
        let mut back = Engine::default();
        soundcraft_engine::autosave::recover(&mut back, &left[0]).unwrap();
        assert_eq!(back.session().tracks[0].name, "Take");

        // `script` without --keep-going preserves the recorded take too.
        let _ = std::fs::remove_dir_all(&autosaves);
        let script_path = root.join("take.script");
        std::fs::write(&script_path, "transport.record {\"seconds\": 1}\nnosuch.cmd {}\n").unwrap();
        let sargs = ScriptArgs { file: script_path, keep_going: false, engine: engine_args(None) };
        let err = script_with(&sargs, Some(&settings), &mut fake_record_exec, &mut Vec::new(), &mut Vec::new()).unwrap_err().to_string();
        assert!(err.contains(&autosaves.display().to_string()), "{err}");
        assert_eq!(soundcraft_engine::autosave::leftovers(&autosaves).len(), 1);

        // Saved before a later command fails: clean, no recovery copy or recovery text.
        let _ = std::fs::remove_dir_all(&autosaves);
        let saved = root.join("saved.scraft");
        let args = RunArgs {
            engine: engine_args(None),
            cmd: vec![
                CmdSpec { id: "transport.record".into(), params: json!({"seconds": 1}) },
                CmdSpec { id: "session.save".into(), params: json!({"path": saved}) },
                CmdSpec { id: "nosuch.cmd".into(), params: json!({}) },
            ],
        };
        let err = run_cmds_with(&args, Some(&settings), &mut fake_record_exec, &mut Vec::new(), &mut Vec::new()).unwrap_err().to_string();
        assert!(!err.contains("autosaved"), "{err}");
        assert!(soundcraft_engine::autosave::leftovers(&autosaves).is_empty());

        // No settings folder: reports that the recorded take could not be autosaved.
        let args = RunArgs {
            engine: engine_args(None),
            cmd: vec![
                CmdSpec { id: "transport.record".into(), params: json!({"seconds": 1}) },
                CmdSpec { id: "nosuch.cmd".into(), params: json!({}) },
            ],
        };
        let err = run_cmds_with(&args, None, &mut fake_record_exec, &mut Vec::new(), &mut Vec::new()).unwrap_err().to_string();
        assert!(err.contains("could not be autosaved"), "{err}");

        // Record that produced no clips does not turn on recovery.
        let args = RunArgs {
            engine: engine_args(None),
            cmd: vec![
                CmdSpec { id: "transport.record".into(), params: json!({"seconds": 1, "empty": true}) },
                CmdSpec { id: "nosuch.cmd".into(), params: json!({}) },
            ],
        };
        let err = run_cmds_with(&args, Some(&settings), &mut fake_record_exec, &mut Vec::new(), &mut Vec::new()).unwrap_err().to_string();
        assert!(!err.contains("autosaved"), "{err}");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn plugin_marks_stay_in_memory_without_preferences_or_for_nightly() {
        let stable = || Some(std::path::PathBuf::from("/stable"));
        let env = |vars: &'static [(&'static str, &'static str)]| move |k: &str| vars.iter().find(|(n, _)| *n == k).map(|(_, v)| (*v).into());
        assert_eq!(user_settings_dir(env(&[]), "soundcraft-cli", None, stable), stable());
        assert_eq!(user_settings_dir(env(&[("SOUNDCRAFT_NO_PREFS", "1")]), "soundcraft-cli", None, stable), None);
        assert_eq!(user_settings_dir(env(&[("SOUNDCRAFT_NO_PREFS", "0")]), "soundcraft-cli", None, stable), stable());
        assert_eq!(user_settings_dir(env(&[]), "soundcraft-nightly-cli", None, stable), None, "never Stable's marks");
        // The Nightly Linux tar's CLI keeps the plain name; its build channel still keeps it off Stable's marks.
        assert_eq!(user_settings_dir(env(&[]), "soundcraft-cli", Some("nightly-v1"), stable), None, "a Nightly build by any name");
        assert_eq!(user_settings_dir(env(&[]), "soundcraft-cli", Some("stable"), stable), stable());
        let named = || Some(std::path::PathBuf::from("/named"));
        assert_eq!(user_settings_dir(env(&[("SOUNDCRAFT_CONFIG_DIR", "/named")]), "soundcraft-nightly-cli", None, named), named());
    }

    #[test]
    fn warnings_past_the_kept_ones_are_counted() {
        let mut e = Engine::default();
        let before = e.messages_total();
        for i in 0..150 {
            e.message(format!("w{i}"));
        }
        let mut err = Vec::new();
        warn_messages(&e, before, &mut err);
        let text = String::from_utf8(err).unwrap();
        let kept = e.messages_since(before).len();
        assert!(kept < 150, "the engine keeps fewer than it was given");
        assert!(text.starts_with(&format!("warning: {} earlier warnings not shown\n", 150 - kept)), "{text}");
        assert!(text.ends_with("warning: w149\n"));
    }

    #[test]
    fn missing_media_gets_one_warning_each() {
        let mut err = Vec::new();
        warn_missing(&mut err, &[]);
        assert!(err.is_empty());
        warn_missing(&mut err, &["a.wav".to_string(), "b.wav: decode failed".to_string()]);
        assert_eq!(String::from_utf8(err).unwrap(), "warning: missing media: a.wav\nwarning: missing media: b.wav: decode failed\n");
    }
}
