//! `soundcraft-cli mcp` with the automation root flags, run as the real binary.
// Integration tests: unwrapping and panicking on failure is fine here, unlike in shipped code (AGENTS.md).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::Value;

fn bin() -> Command {
    let mut cmd = Command::new(crate::common::soundcraft_cli_binary());
    // No settings folder: plain `mcp` serves the in-process engine whatever this machine's agent
    // settings and ArtCraft Launcher switch say.
    cmd.env("SOUNDCRAFT_NO_PREFS", "1").env("SOUNDCRAFT_CONFIG_DIR", "");
    cmd
}

fn run(args: &[&str]) -> Output {
    bin().args(args).output().unwrap()
}

fn tmpdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-cli-roots-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// `path` made absolute with links followed (`/var` becomes `/private/var` on macOS), as the server
/// prints a root: without the `\\?\` prefix that `canonicalize` adds on Windows.
fn resolved(path: &Path) -> PathBuf {
    let path = std::fs::canonicalize(path).unwrap();
    if !cfg!(windows) {
        return path;
    }
    let text = path.to_str().unwrap();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    text.strip_prefix(r"\\?\").map_or(path.clone(), PathBuf::from)
}

/// Send `calls` (tool name, arguments) to `soundcraft-cli mcp <args>`; returns whether it exited
/// cleanly, its stderr, and the stdout lines after `initialize`, one per call.
fn mcp_session(args: &[&str], calls: &[(&str, Value)]) -> (bool, String, Vec<Value>) {
    mcp_session_in(None, args, calls)
}

/// [`mcp_session`] with the server started in the working directory `cwd`.
fn mcp_session_in(cwd: Option<&Path>, args: &[&str], calls: &[(&str, Value)]) -> (bool, String, Vec<Value>) {
    mcp_session_with(cwd, &[], args, calls)
}

/// [`mcp_session_in`] with the variables `env` set.
fn mcp_session_with(cwd: Option<&Path>, env: &[(&str, &str)], args: &[&str], calls: &[(&str, Value)]) -> (bool, String, Vec<Value>) {
    let mut cmd = bin();
    if let Some(cwd) = cwd {
        cmd.current_dir(cwd);
    }
    cmd.envs(env.iter().copied());
    let mut child = cmd.arg("mcp").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-06-18"}}}}"#).unwrap();
        for (i, (name, arguments)) in calls.iter().enumerate() {
            let call = serde_json::json!({"jsonrpc": "2.0", "id": i + 2, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
            writeln!(stdin, "{call}").unwrap();
        }
    }
    let out = child.wait_with_output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let replies = stdout.lines().skip(1).map(|l| serde_json::from_str(l).unwrap()).collect();
    (out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned(), replies)
}

fn text(reply: &Value) -> &str {
    reply["result"]["content"][0]["text"].as_str().unwrap()
}

/// A short WAV made by the binary itself.
fn make_wav(path: &std::path::Path) {
    let o = run(&["run", "--demo", "--bounce", path.to_str().unwrap(), "--start", "0", "--end", "0.1"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[test]
fn mcp_automation_roots_confine_the_server() {
    let base = tmpdir("roots");
    let (work, elsewhere) = (base.join("work"), base.join("elsewhere"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    make_wav(&work.join("in.wav"));
    make_wav(&elsewhere.join("secret.wav"));
    let work_s = work.to_str().unwrap();
    let secret = elsewhere.join("secret.wav").to_str().unwrap().to_string();

    // Both spellings of the flags; inside works, outside is refused with a readable message.
    let read_flag = format!("--automation-read-root={work_s}");
    let calls = [
        ("import_audio", serde_json::json!({"path": work.join("in.wav").to_str().unwrap()})),
        ("import_audio", serde_json::json!({"path": secret})),
        ("save_session", serde_json::json!({"path": work.join("saved.scraft").to_str().unwrap()})),
        ("save_session", serde_json::json!({"path": elsewhere.join("saved.scraft").to_str().unwrap()})),
        ("bounce_mix", serde_json::json!({"path": elsewhere.join("mix.wav").to_str().unwrap()})),
    ];
    let (success, stderr, replies) = mcp_session(&[&read_flag, "--automation-write-root", work_s], &calls);
    assert!(success, "{stderr}");
    assert!(stderr.contains("files confined"), "{stderr}");
    assert_eq!(replies[0]["result"]["isError"], false, "{}", replies[0]);
    assert_eq!(replies[1]["result"]["isError"], true);
    assert!(text(&replies[1]).contains("outside the read root"), "{}", text(&replies[1]));
    assert_eq!(replies[2]["result"]["isError"], false, "{}", replies[2]);
    assert!(work.join("saved.scraft").exists());
    assert_eq!(replies[3]["result"]["isError"], true);
    assert!(text(&replies[3]).contains("outside the write root"), "{}", text(&replies[3]));
    assert_eq!(replies[4]["result"]["isError"], true);
    assert!(text(&replies[4]).contains("outside the write root"), "{}", text(&replies[4]));
    assert!(!elsewhere.join("saved.scraft").exists() && !elsewhere.join("mix.wav").exists());

    // A root left out grants none of its access.
    let (_, _, replies) = mcp_session(&[&read_flag], &calls[2..3]);
    assert_eq!(replies[0]["result"]["isError"], true);
    assert!(text(&replies[0]).contains("write authority is absent"), "{}", text(&replies[0]));
    let (_, _, replies) = mcp_session(&["--automation-write-root", work_s], &calls[0..1]);
    assert_eq!(replies[0]["result"]["isError"], true);
    assert!(text(&replies[0]).contains("read authority is absent"), "{}", text(&replies[0]));

    // No flags: nothing is confined.
    let (success, _, replies) = mcp_session(&[], &calls[1..2]);
    assert!(success);
    assert_eq!(replies[0]["result"]["isError"], false, "{}", replies[0]);
    let _ = std::fs::remove_dir_all(base);
}

/// #874: each root flag may be given more than once. A path inside any root of its kind passes;
/// the two roots' common parent, `..` out of a root and a link out of one stay refused.
#[test]
fn mcp_automation_roots_take_several_folders() {
    let base = resolved(&tmpdir("several"));
    for d in ["in", "in2", "out", "out2", "outside"] {
        std::fs::create_dir_all(base.join(d)).unwrap();
    }
    for f in ["in/a.wav", "in2/b.wav", "outside/secret.wav", "parent.wav"] {
        make_wav(&base.join(f));
    }
    let p = |f: &str| base.join(f).to_str().unwrap().to_string();
    let sep = std::path::MAIN_SEPARATOR;
    let calls = [
        ("import_audio", serde_json::json!({"path": p("in/a.wav")})),
        ("import_audio", serde_json::json!({"path": p("in2/b.wav")})),
        // The roots' common parent is not a root.
        ("import_audio", serde_json::json!({"path": p("parent.wav")})),
        ("import_audio", serde_json::json!({"path": format!("{}{sep}..{sep}outside{sep}secret.wav", p("in2"))})),
        ("bounce_mix", serde_json::json!({"path": p("out/a.wav")})),
        ("bounce_mix", serde_json::json!({"path": p("out2/b.wav")})),
        ("bounce_mix", serde_json::json!({"path": p("x.wav")})),
        // Read and write stay separate: a read root is not a write root, nor the other way round.
        ("bounce_mix", serde_json::json!({"path": p("in2/c.wav")})),
        ("import_audio", serde_json::json!({"path": p("out2/b.wav")})),
    ];
    let read2 = format!("--automation-read-root={}", p("in2"));
    let args = ["--automation-read-root", &p("in"), &read2, "--automation-write-root", &p("out"), "--automation-write-root", &p("out2")];
    let (success, stderr, replies) = mcp_session(&args, &calls);
    assert!(success, "{stderr}");
    assert!(stderr.contains(&format!("read {}, {}", p("in"), p("in2"))), "{stderr}");
    let errors: Vec<bool> = replies.iter().map(|r| r["result"]["isError"] == true).collect();
    assert_eq!(errors, [false, false, true, true, false, false, true, true, true], "{replies:?}");
    for (i, kind) in [(2, "read"), (3, "read"), (6, "write"), (7, "write"), (8, "read")] {
        assert!(text(&replies[i]).contains(&format!("outside the {kind} roots ")), "{}", text(&replies[i]));
    }
    assert!(base.join("out/a.wav").is_file() && base.join("out2/b.wav").is_file());
    assert!(!base.join("x.wav").exists() && !base.join("in2/c.wav").exists());

    // A link in one root that leads out of all of them is outside.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(base.join("outside/secret.wav"), base.join("in2/leak.wav")).unwrap();
        let (_, _, replies) = mcp_session(&args, &[("import_audio", serde_json::json!({"path": p("in2/leak.wav")}))]);
        assert!(text(&replies[0]).contains("outside the read roots"), "{}", text(&replies[0]));
    }
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn a_bare_save_session_name_lands_in_the_working_directory_inside_the_roots() {
    let work = tmpdir("bare-name");
    let work_s = work.to_str().unwrap();
    let calls = [
        ("new_session", serde_json::json!({"name": "t", "sample_rate": 48000})),
        ("execute", serde_json::json!({"command": "track.new", "params": {"kind": "audio", "name": "Tone", "format": "mono"}})),
        ("save_session", serde_json::json!({"path": "t.scraft"})),
    ];
    let (success, stderr, replies) = mcp_session_in(Some(&work), &["--automation-read-root", work_s, "--automation-write-root", work_s], &calls);
    assert!(success, "{stderr}");
    for reply in &replies {
        assert_eq!(reply["result"]["isError"], false, "{reply}");
    }
    assert!(work.join("t.scraft").is_file());
    let _ = std::fs::remove_dir_all(work);
}

#[test]
fn mcp_automation_root_flags_are_checked_up_front() {
    let base = tmpdir("roots-args");
    let dir = base.to_str().unwrap();
    let missing = base.join("missing");
    let fails = |args: &[&str], needle: &str| {
        let mut full = vec!["mcp"];
        full.extend_from_slice(args);
        let o = run(&full);
        assert!(!o.status.success(), "{args:?}");
        let err = String::from_utf8_lossy(&o.stderr).into_owned();
        assert!(err.contains(needle), "{args:?}: {err}");
    };
    // The flags confine the in-process server, so they cannot be combined with --connect.
    fails(&["--connect", "7979", "--automation-read-root", dir], "--connect");
    fails(&["--automation-write-root", dir, "--connect", "7979"], "--connect");
    // #874: a flag may be given again, but every folder it names must exist.
    fails(&["--automation-read-root", dir, "--automation-read-root", missing.to_str().unwrap()], "cannot open the automation read root");
    fails(&["--automation-write-root", dir, "--automation-write-root"], "a value is required");
    fails(&["--automation-read-root"], "a value is required");
    fails(&["--automation-write-root", "--demo"], "a value is required");
    fails(&["--automation-read-root", missing.to_str().unwrap()], "cannot open the automation read root");
    fails(&["--automation-write-root="], "a value is required");
    // A misspelled root flag must not start an unconfined server.
    fails(&["--automation-read-roots", dir], "unexpected argument '--automation-read-roots'");
    // A file is not a folder.
    std::fs::write(base.join("f.txt"), "x").unwrap();
    fails(&["--automation-write-root", base.join("f.txt").to_str().unwrap()], "cannot open the automation write root");
    let _ = std::fs::remove_dir_all(base);
}

/// Plain `mcp` follows the ArtCraft Launcher's switch: off, a session without a window and with
/// no folders of its own; on (the suite's `AI-MCP` flag and the launcher's list naming
/// `soundcraft`) with SoundCraft closed and set to work headless, a session kept to the agent
/// folders of the app's settings.
#[test]
fn plain_mcp_follows_the_launchers_switch() {
    let base = tmpdir("switch");
    let (settings, launcher, agents, elsewhere) = (base.join("settings"), base.join("mcp"), base.join("agents"), base.join("elsewhere"));
    for dir in [&settings, &launcher, &agents, &elsewhere] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let agents_s = agents.to_str().unwrap();
    std::fs::write(
        settings.join("agents.json"),
        serde_json::json!({"whenAppClosed": "headless", "readRoot": agents_s, "writeRoot": agents_s}).to_string(),
    )
    .unwrap();
    let cli_path = crate::common::soundcraft_cli_binary().to_string_lossy().into_owned();
    let apps = serde_json::json!({"version": 1, "apps": [{"id": "soundcraft", "name": "SoundCraft", "command": cli_path, "args": ["mcp"]}]});
    std::fs::write(launcher.join("apps.json"), apps.to_string()).unwrap();
    let (settings_s, launcher_s) = (settings.to_str().unwrap(), launcher.to_str().unwrap());
    let env = |flags: &'static str| [("SOUNDCRAFT_CONFIG_DIR", settings_s), ("CRAFT_FLAGS", flags), ("CRAFT_MCP_DIR", launcher_s)];
    let calls = [
        ("agent_folders", serde_json::json!({})),
        ("save_session", serde_json::json!({"path": elsewhere.join("a.scraft").to_str().unwrap()})),
        ("save_session", serde_json::json!({"path": agents.join("a.scraft").to_str().unwrap()})),
    ];

    let (success, stderr, replies) = mcp_session_with(None, &env("-AI-MCP"), &[], &calls[..1]);
    assert!(success, "{stderr}");
    assert!(text(&replies[0]).contains("unrestricted"), "switch off: {}", text(&replies[0]));

    let (success, stderr, replies) = mcp_session_with(None, &env("AI-MCP"), &[], &calls);
    assert!(success, "{stderr}");
    let folders: Value = serde_json::from_str(text(&replies[0])).unwrap();
    assert!(folders["write_folder"].as_str().is_some_and(|f| f.ends_with("agents")), "switch on: {folders}");
    assert_eq!(replies[1]["result"]["isError"], true, "saved outside the agent folder: {}", replies[1]);
    assert_eq!(replies[2]["result"]["isError"], false, "{}", replies[2]);
    assert!(std::fs::read_dir(&agents).unwrap().next().is_some() && std::fs::read_dir(&elsewhere).unwrap().next().is_none());

    // Explicit roots keep every call inside them: the server is headless and never asks for the
    // window (closed and set to `error`, a window lookup would say SoundCraft isn't running).
    std::fs::write(settings.join("agents.json"), serde_json::json!({"whenAppClosed": "error"}).to_string()).unwrap();
    let elsewhere_s = elsewhere.to_str().unwrap();
    let rooted = ["--automation-read-root", elsewhere_s, "--automation-write-root", elsewhere_s];
    let (success, stderr, replies) = mcp_session_with(None, &env("AI-MCP"), &rooted, &calls[..1]);
    assert!(success, "{stderr}");
    let folders: Value = serde_json::from_str(text(&replies[0])).unwrap();
    assert!(folders["write_folder"].as_str().is_some_and(|f| f.ends_with("elsewhere")), "rooted: {folders}");
    let _ = std::fs::remove_dir_all(base);
}

/// Without the suite's `AI-MCP` flag, plain `mcp` follows SoundCraft's own consent: Let AI agents use this window
/// on Preferences › AI Agents (`connectAgents`, off by default) lets agents into the open window,
/// so with SoundCraft closed (set to say so) a call answers that it isn't running instead of
/// working headless; with it off, the call works headless as `mcp` always did. A file without the
/// setting is off too, whatever Control Port it names. With the flag the setting alone lets
/// nothing in.
#[test]
fn plain_mcp_follows_the_apps_consent_without_the_flag() {
    let base = tmpdir("consent");
    let (settings, launcher) = (base.join("settings"), base.join("mcp"));
    for dir in [&settings, &launcher] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let (settings_s, launcher_s) = (settings.to_str().unwrap(), launcher.to_str().unwrap());
    let env = |flags: &'static str| [("SOUNDCRAFT_CONFIG_DIR", settings_s), ("CRAFT_FLAGS", flags), ("CRAFT_MCP_DIR", launcher_s)];
    let save = |saved: Value| std::fs::write(settings.join("agents.json"), saved.to_string()).unwrap();
    let call = [("inspect_session", serde_json::json!({}))];
    let reached_for_the_window = |flags: &'static str| {
        let (success, stderr, replies) = mcp_session_with(None, &env(flags), &[], &call);
        assert!(success, "{stderr}");
        replies[0]["result"]["isError"] == true && text(&replies[0]).contains("isn't running")
    };

    save(serde_json::json!({"whenAppClosed": "error"}));
    assert!(!reached_for_the_window("-AI-MCP"), "off by default: headless");
    save(serde_json::json!({"connectAgents": true, "controlPort": 0, "whenAppClosed": "error"}));
    assert!(reached_for_the_window("-AI-MCP"), "Let AI agents use this window lets agents in without the flag, on any port");
    assert!(!reached_for_the_window("AI-MCP"), "with the flag only the launcher's switch lets agents in");
    save(serde_json::json!({"controlPort": 47_391, "whenAppClosed": "error"}));
    assert!(!reached_for_the_window("-AI-MCP"), "a saved Control Port without the setting lets nothing in");
    let _ = std::fs::remove_dir_all(base);
}

/// `mcp --connect` still works for one release and says it is deprecated; `--headless` and
/// `--when-closed` don't mix, and neither goes with `--connect`.
#[test]
fn mcp_options_for_the_window() {
    let (success, stderr, replies) = mcp_session(&["--connect", "127.0.0.1:1"], &[("inspect_session", serde_json::json!({}))]);
    assert!(success && stderr.contains("deprecated"), "{stderr}");
    assert!(text(&replies[0]).contains("cannot reach SoundCraft"), "{}", text(&replies[0]));
    for (args, needle) in [
        (&["mcp", "--headless", "--when-closed", "launch"][..], "--headless"),
        (&["mcp", "--when-closed", "sometimes"][..], "launch, headless or error"),
        (&["mcp", "--connect", "7979", "--headless"][..], "--connect"),
    ] {
        let o = run(args);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success() && err.contains(needle), "{args:?}: {err}");
    }
}

#[test]
fn usage_lists_the_root_flags() {
    let o = run(&["mcp", "--help"]);
    let help = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(help.contains("--automation-read-root <DIR>") && help.contains("--automation-write-root <DIR>"), "{help}");
}

/// Without `--start`/`--end`, `--bounce` covers the whole session, not a stray edit selection
/// left by the script (a bare `19.2` in command params is 19 samples).
#[test]
fn script_bounce_without_range_covers_the_session() {
    let base = tmpdir("bounce-range");
    let script = base.join("cmds.txt");
    std::fs::write(
        &script,
        concat!(
            "track.new {\"count\":1,\"kind\":\"instrument\",\"name\":\"Keys\"}\n",
            "midi.new_clip {\"track\":\"Keys\",\"start\":0,\"end\":{\"seconds\":19.2}}\n",
            "edit.select {\"start\":0,\"end\":19.2}\n",
        ),
    )
    .unwrap();
    let out = base.join("out.wav");
    let o = run(&["script", script.to_str().unwrap(), "--bounce", out.to_str().unwrap()]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let stdout = String::from_utf8_lossy(&o.stdout).into_owned();
    let last: Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    let secs = last["seconds"].as_f64().unwrap();
    assert!((secs - 19.2).abs() < 0.01, "bounced {secs} s: {stdout}");
    let _ = std::fs::remove_dir_all(base);
}

/// One of `--start` and `--end` leaves the other at the session's own start or end, whatever edit selection the
/// commands left.
#[test]
fn a_bounce_with_only_a_start_or_only_an_end_takes_the_rest_from_the_session() {
    let base = tmpdir("bounce-one-end");
    let commands = [
        r#"track.new={"kind":"instrument","name":"Keys"}"#,
        r#"midi.new_clip={"track":"Keys","start":0,"end":{"seconds":4}}"#,
        r#"edit.select={"start":{"seconds":1},"end":{"seconds":2}}"#,
    ];
    for (flag, at, seconds, name) in [("--start", "3", 1.0, "start.wav"), ("--end", "3", 3.0, "end.wav")] {
        let out = base.join(name);
        let mut args = vec!["run"];
        args.extend(commands.iter().flat_map(|c| ["--cmd", *c]));
        args.extend(["--bounce", out.to_str().unwrap(), flag, at]);
        let o = run(&args);
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let last: Value = serde_json::from_str(String::from_utf8_lossy(&o.stdout).lines().last().unwrap()).unwrap();
        assert_eq!(last["seconds"], seconds, "{flag} {at}");
    }
    let _ = std::fs::remove_dir_all(base);
}

/// `commands --json` lists every command with the details `describe` prints for one (#744).
#[test]
fn commands_json_lists_what_describe_prints() {
    let json = |o: &Output| -> Value {
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        serde_json::from_slice(&o.stdout).unwrap()
    };
    let all = json(&run(&["commands", "--json"]));
    let all = all.as_array().unwrap();
    let table = run(&["commands"]);
    assert_eq!(all.len(), String::from_utf8_lossy(&table.stdout).lines().count());
    let bounce = json(&run(&["describe", "file.bounce_mix"]));
    assert!(all.contains(&bounce), "{bounce}");
    assert!(all.iter().all(|c| c["id"].is_string() && c["params"].is_string() && c["menu"].is_array()));
    // The filter applies, and --compact prints one line.
    let compact = run(&["commands", "bounce", "--json", "--compact"]);
    assert_eq!(String::from_utf8_lossy(&compact.stdout).lines().count(), 1);
    let some = json(&compact);
    let some = some.as_array().unwrap();
    assert!(some.contains(&bounce) && some.len() < all.len(), "{some:?}");
    // No match is an empty list, still JSON.
    assert_eq!(json(&run(&["commands", "zzzzqq", "--json"])), Value::Array(Vec::new()));
    // --compact shapes JSON output only.
    let bad = run(&["commands", "--compact"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("--json"), "{}", String::from_utf8_lossy(&bad.stderr));
}

#[test]
fn mcp_roots_that_hold_the_settings_folder_keep_plugin_marks() {
    let settings = tmpdir("plugin-marks");
    std::fs::write(settings.join("plugins.json"), r#"{"favorites": ["compressor"]}"#).unwrap();
    let s = settings.to_str().unwrap();
    let calls = [
        ("execute", serde_json::json!({"command": "plugins.list", "params": {"favorites": true}})),
        ("execute", serde_json::json!({"command": "plugins.set_hidden", "params": {"plugin": "room_reverb", "value": true}})),
    ];
    let (success, stderr, replies) = mcp_session_with(
        None,
        &[("SOUNDCRAFT_CONFIG_DIR", s), ("SOUNDCRAFT_NO_PREFS", "0")],
        &["--automation-read-root", s, "--automation-write-root", s],
        &calls,
    );
    assert!(success, "{stderr}");
    let listed: Value = serde_json::from_str(text(&replies[0])).unwrap();
    let favorites: Vec<&str> = listed["plugins"].as_array().unwrap().iter().filter_map(|p| p["id"].as_str()).collect();
    assert_eq!(favorites, ["compressor"], "{listed}");
    let set: Value = serde_json::from_str(text(&replies[1])).unwrap();
    assert_eq!(set["saved"], true, "{set}");
    assert!(std::fs::read_to_string(settings.join("plugins.json")).unwrap().contains("room_reverb"));
}

/// Unsaved work of a server that was killed is recovered by the next one, inside its own roots.
#[test]
fn the_work_of_a_killed_mcp_server_is_recovered_by_the_next_one() {
    use std::io::{BufRead, BufReader};
    let base = tmpdir("killed");
    let work = base.join("work");
    std::fs::create_dir_all(&work).unwrap();
    let work_s = work.to_str().unwrap();
    let args = ["--automation-read-root", work_s, "--automation-write-root", work_s];
    let mut child = bin().arg("mcp").args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().unwrap();
    let mut replies = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |name: &str, arguments: Value| {
        let call = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}});
        writeln!(child.stdin.as_mut().unwrap(), "{call}").unwrap();
        let mut line = String::new();
        replies.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()
    };
    ask("execute", serde_json::json!({"command": "track.new", "params": {"name": "Vocal"}}));
    // (the list waits for the autosave)
    let listed = ask("execute", serde_json::json!({"command": "session.recovery.list", "params": {}}));
    assert!(text(&listed).contains("\"autosaving\"") && !text(&listed).contains("autosave_error"), "{listed}");
    child.kill().unwrap();
    child.wait().unwrap();

    let (_, _, replies) = mcp_session(&args, &[("execute", serde_json::json!({"command": "session.recovery.list", "params": {}}))]);
    let listed: Value = serde_json::from_str(text(&replies[0])).unwrap();
    let dir = listed["found"][0]["dir"].as_str().unwrap();
    assert!(Path::new(dir).starts_with(resolved(&work)), "{dir}");
    let calls = [
        ("execute", serde_json::json!({"command": "session.recovery.open", "params": {"dir": dir}})),
        ("save_session", serde_json::json!({"path": work.join("saved.scraft")})),
    ];
    let (success, _, replies) = mcp_session(&args, &calls);
    assert!(success && replies.iter().all(|r| r["result"]["isError"] == false), "{replies:?}");
    assert!(std::fs::read_to_string(work.join("saved.scraft")).unwrap().contains("Vocal"));
    // A save confined to the roots doesn't confirm the recovered work, so its new autosave stays.
    let (_, _, replies) = mcp_session(&args, &[("execute", serde_json::json!({"command": "session.recovery.list", "params": {}}))]);
    let listed: Value = serde_json::from_str(text(&replies[0])).unwrap();
    let found = listed["found"].as_array().unwrap();
    assert!(found.len() == 1 && found[0]["dir"] != dir, "{listed}");
    let _ = std::fs::remove_dir_all(&base);
}
