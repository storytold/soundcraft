use super::args::{CmdSpec, EngineArgs, RunArgs, ScriptArgs};
use super::error::{CliError, unicode};
use super::output::print_json;
use serde_json::{Value, json};
use soundcraft_engine::{Engine, EngineError};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Runs one command. A command of the desktop window (`window.plugin`, say) says it needs the
/// open window, which runs it, rather than that it is unknown.
fn execute(e: &mut Engine, id: &str, params: &Value, out: &mut dyn Write) -> Result<Value, EngineError> {
    if soundcraft_engine::cmd::needs_window(id) {
        return Err(EngineError::Disabled(
            id.to_owned(),
            "it needs the open SoundCraft window: run it through `soundcraft-cli mcp` while SoundCraft is open".into(),
        ));
    }
    if id != "file.wave_batch" {
        return e.execute(id, params);
    }
    soundcraft_automation::check_wave_batch(e, params).map_err(|why| EngineError::BadParams(id.to_owned(), why.to_owned()))?;
    let result = e.execute(id, params)?;
    // The engine reports independent failures per item. Keep the report
    // on stdout, but fail the command when the requested export is missing.
    if params.get("dir").is_some()
        && !result["items"].as_array().is_some_and(|items| {
            items.len() == 1 && items[0].get("error").is_none() && items[0]["path"].as_str().is_some_and(|path| !path.is_empty())
        })
    {
        outln!(out, "{id}: {result}");
        return Err(EngineError::Io("Requested WAV was not written. See the batch report.".to_owned()));
    }
    Ok(result)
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
        outln!(err, "warning: {m}");
    }
}

/// The outputs go to the engine as JSON text, so a non-Unicode one is refused before any command runs.
fn load_engine(args: &EngineArgs, settings: Option<&Path>, err: &mut dyn Write) -> Result<Engine, CliError> {
    let mut e = load_session(args, err)?;
    if let Some(dir) = settings {
        e.set_settings_dir(dir);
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

fn finish(e: &mut Engine, args: &EngineArgs, out: &mut dyn Write) -> Result<(), CliError> {
    if let Some(path) = &args.bounce {
        let mut p = json!({"path": unicode(path)?});
        if let Some(s) = &args.start {
            p["start"] = s.to_json();
        }
        if let Some(s) = &args.end {
            p["end"] = s.to_json();
        }
        // No range given: bounce the whole session, not whatever edit selection the commands left.
        if p.get("start").is_none() && p.get("end").is_none() {
            p["start"] = json!(0);
            p["end"] = json!(e.session().content_end().max(1));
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

pub(crate) fn run_cmds(args: &RunArgs, settings: Option<&Path>, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let mut e = load_engine(&args.engine, settings, err)?;
    for CmdSpec { id, params } in &args.cmd {
        let before = e.messages_total();
        let result = execute(&mut e, id, params, out);
        warn_messages(&e, before, err);
        match result {
            Ok(v) => outln!(out, "{id}: {v}"),
            Err(source) => return Err(CliError::Command { id: id.clone(), source }),
        }
    }
    finish(&mut e, &args.engine, out)
}

pub(crate) fn script(args: &ScriptArgs, settings: Option<&Path>, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    let path = &args.file;
    let text = std::fs::read_to_string(path).map_err(|source| CliError::File { path: path.clone(), source })?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let mut e = load_engine(&args.engine, settings, err)?;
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
        let result = execute(&mut e, id, &params, out);
        warn_messages(&e, before, err);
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
    finish(&mut e, &args.engine, out)?;
    if failed { Err(CliError::ScriptFailed) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_wave_exports_are_bounded_and_keep_failures_visible() {
        let mut engine = Engine::default();
        let mut out = Vec::new();
        let id = "file.wave_batch";
        let mut params = json!({"clips":[123,456],"target_lufs":-14.0,"dir":"."});
        assert!(matches!(execute(&mut engine, id, &params, &mut out), Err(EngineError::BadParams(..))));
        assert!(out.is_empty());
        params["clips"] = json!([123]);
        assert!(matches!(execute(&mut engine, id, &params, &mut out), Err(EngineError::Io(..))));
        assert!(String::from_utf8_lossy(&out).contains("error"));
        let analysis = json!({"clips":[123,456],"target_lufs":-14.0});
        assert!(execute(&mut engine, id, &analysis, &mut out).is_ok());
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
