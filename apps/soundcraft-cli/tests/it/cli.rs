//! `soundcraft-cli`, run as the real binary.
// Integration tests: unwrapping and panicking on failure is fine here, unlike in shipped code (AGENTS.md).

use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;

fn bin() -> Command {
    let mut cmd = Command::new(crate::common::soundcraft_cli_binary());
    // No settings folder: nothing of this machine is read or written.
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
