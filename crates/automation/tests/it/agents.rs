//! Plain `soundcraft-cli mcp` in the open window: the agents channel is signed in with the
//! window's token through the challenge handshake (a listener without the token gets nothing), the
//! live backend goes to the window the connection file names and to a headless session otherwise,
//! and a headless session made with the app's agent folders stays inside them.

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use craft_automation::security::{self, AuthStep, ServerHandshake};
use craft_control::agents::{AgentSettings, Connection, TOKEN_FILE, WhenAppClosed, write_connection};
use serde_json::{Value, json};
use soundcraft_automation::agents::{self, LiveConfig};
use soundcraft_automation::mcp::Server;
use soundcraft_automation::{Backend, Headless, Remote};
use soundcraft_engine::Engine;

/// A fresh, empty folder for one test.
/// Writes `token` to `path` readable by its owner only, as the window writes it: a token others
/// can read is refused.
fn write_token(path: &Path, token: &str) {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).unwrap().write_all(token.as_bytes()).unwrap();
}

fn folder(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-automation-agents-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A window stand-in on a loopback port: it authenticates each connection with `token` as the
/// app's agents channel does, answers `agent.folders` with `folders` and everything else with
/// `{"window": true}`, and reports every control method it was sent after authenticating.
fn fake_window(token: String, folders: Value) -> (u16, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let (token, folders, tx) = (token.clone(), folders.clone(), tx.clone());
            std::thread::spawn(move || {
                let mut out = stream.try_clone().unwrap();
                let mut handshake = ServerHandshake::new();
                let mut authenticated = false;
                for line in BufReader::new(stream).lines() {
                    let Ok(line) = line else { return };
                    if !authenticated {
                        let (reply, step) = handshake.reply(&line, &token);
                        authenticated = step == AuthStep::Authenticated;
                        if writeln!(out, "{reply}").is_err() || step == AuthStep::Rejected {
                            return;
                        }
                        continue;
                    }
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let method = req["method"].as_str().unwrap_or("").to_string();
                    let result = match method.as_str() {
                        "agent.folders" => folders.clone(),
                        _ => json!({"window": true}),
                    };
                    let _ = tx.send(method);
                    if writeln!(out, "{}", json!({"id": req["id"], "ok": true, "result": result})).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, rx)
}

#[test]
fn the_agents_channel_signs_in_only_with_the_windows_token() {
    let token = security::generate_token().unwrap();
    let (port, seen) = fake_window(token.clone(), json!({}));
    let mut remote = Remote::agents(port, token).unwrap();
    assert_eq!(remote.call("session.inspect", json!({})).unwrap()["window"], true);
    assert_eq!(seen.recv().unwrap(), "session.inspect");

    // A listener that holds another token can't prove it holds this one: nothing is sent to it.
    let other = security::generate_token().unwrap();
    let (port, seen) = fake_window(other, json!({}));
    let refused = Remote::agents(port, security::generate_token().unwrap()).err().expect("a stranger's listener was trusted");
    assert!(refused.to_string().contains("could not prove"), "{refused}");
    assert!(seen.try_recv().is_err(), "a method reached a listener without the token");
}

#[test]
fn a_request_too_large_for_the_agents_channel_is_not_sent() {
    let token = security::generate_token().unwrap();
    let (port, seen) = fake_window(token.clone(), json!({}));
    let mut remote = Remote::agents(port, token).unwrap();
    let big = "x".repeat(security::MAX_REQUEST_BYTES + 1);
    let refused = remote.call("engine.execute", json!({"command": "session.rename", "params": {"name": big}})).unwrap_err();
    assert!(refused.contains("nothing was sent"), "{refused}");
    assert!(seen.try_recv().is_err(), "the oversized request went out");
}

fn yes(_: bool) -> bool {
    true
}

fn no(_: bool) -> bool {
    false
}

/// The live backend for the settings folder `dir`, with the switch `allowed`.
fn live(dir: &Path, allowed: fn(bool) -> bool, default: Option<PathBuf>) -> Server<agents::Live> {
    let mut cfg = LiveConfig::new(dir.to_path_buf(), Box::new(|| Ok(Headless::new(Engine::default()))));
    cfg.allowed = allowed;
    cfg.default_folder = default;
    Server::new(agents::live(cfg))
}

fn tool(server: &mut Server<agents::Live>, name: &str, arguments: Value) -> (bool, String) {
    let reply = server.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": name, "arguments": arguments}})).unwrap();
    (reply["result"]["isError"] == true, reply["result"]["content"][0]["text"].as_str().unwrap_or_default().to_string())
}

#[test]
fn plain_mcp_works_in_the_window_the_connection_file_names() {
    let dir = folder("window");
    let token = security::generate_token().unwrap();
    write_token(&dir.join(TOKEN_FILE), &token);
    let (port, seen) = fake_window(token, json!({"read_folder": "R", "write_folder": "W"}));
    write_connection(&dir, &Connection::new(port, dir.join(TOKEN_FILE), "SoundCraft test")).unwrap();
    let mut server = live(&dir, yes, None);
    let (failed, text) = tool(&mut server, "inspect_session", json!({}));
    assert!(!failed, "{text}");
    assert_eq!(seen.recv().unwrap(), "session.inspect");
    let (_, folders) = tool(&mut server, "agent_folders", json!({}));
    assert!(folders.contains("\"W\""), "the window answers agent_folders: {folders}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn without_a_window_plain_mcp_works_headless() {
    // The switch off: a session without a window, with the command's folders (none: unconfined, as
    // `mcp` always was), whose window tools say there is no window.
    let dir = folder("off");
    let mut server = live(&dir, no, None);
    let (failed, text) = tool(&mut server, "inspect_session", json!({}));
    assert!(!failed, "{text}");
    let (_, folders) = tool(&mut server, "agent_folders", json!({}));
    assert!(folders.contains("unrestricted"), "{folders}");
    let (failed, text) = tool(&mut server, "ui_inspect", json!({}));
    assert!(failed && text.contains("this session has none"), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_closed_app_set_to_headless_keeps_agents_in_its_agent_folder() {
    let dir = folder("closed");
    let (config, agent_folder, outside) = (dir.join("settings"), dir.join("Agents"), dir.join("elsewhere"));
    std::fs::create_dir_all(&outside).unwrap();
    let mut settings = AgentSettings::default();
    settings.when_app_closed = WhenAppClosed::Headless;
    agents::write_settings(&config, &settings, false).unwrap();
    let mut server = live(&config, yes, Some(agent_folder.clone()));
    let (_, folders) = tool(&mut server, "agent_folders", json!({}));
    assert!(folders.contains("Agents") && !folders.contains("unrestricted"), "{folders}");
    let (failed, text) = tool(&mut server, "save_session", json!({"path": outside.join("a.scraft")}));
    assert!(failed && text.contains("outside the write root"), "{text}");
    let (failed, text) = tool(&mut server, "save_session", json!({"path": agent_folder.join("a.scraft")}));
    assert!(!failed, "{text}");
    assert!(std::fs::read_dir(&outside).unwrap().next().is_none(), "the session was saved outside the agent folder");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn no_agent_folder_reaches_the_agent_settings() {
    // The person made their home folder (here `base`) the write folder: the settings folder inside
    // it, which holds the agent settings and token, still takes no agent write, made yet or not.
    let base = folder("guard");
    let settings = base.join("settings");
    let mut folders = craft_control::agents::AgentFolders::default();
    folders.write = Some(base.clone());
    let roots = agents::roots_for(&folders, Some(&settings)).unwrap();
    let write = soundcraft_engine::file_access::Access::Write;
    let refused = roots.check(settings.join(agents::SETTINGS_FILE), write).unwrap_err();
    assert!(refused.contains("settings folder"), "{refused}");
    assert!(roots.check(base.join("song.scraft"), write).is_ok());
    std::fs::create_dir_all(&settings).unwrap();
    assert!(roots.check(settings.join(TOKEN_FILE), write).is_err());
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn a_headless_agent_reopens_what_it_saved_in_its_write_folder() {
    // Separate read and write folders: the write folder is read too, as in the window.
    let dir = folder("reopen");
    let (config, read, write) = (dir.join("settings"), dir.join("in"), dir.join("out"));
    for d in [&read, &write] {
        std::fs::create_dir_all(d).unwrap();
    }
    let mut settings = AgentSettings::default();
    settings.when_app_closed = WhenAppClosed::Headless;
    settings.read_root = read.to_string_lossy().into_owned();
    settings.write_root = write.to_string_lossy().into_owned();
    agents::write_settings(&config, &settings, false).unwrap();
    let mut server = live(&config, yes, None);
    let saved = write.join("a.scraft");
    let (failed, text) = tool(&mut server, "save_session", json!({"path": saved}));
    assert!(!failed, "{text}");
    let (failed, text) = tool(&mut server, "open_session", json!({"path": saved}));
    assert!(!failed, "the agent can't reopen what it saved: {text}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn agent_folders_lists_every_root_of_a_kind() {
    let dir = folder("roots");
    let (a, b) = (dir.join("a"), dir.join("b"));
    for d in [&a, &b] {
        std::fs::create_dir_all(d).unwrap();
    }
    let roots = soundcraft_engine::file_access::AutomationRoots::new(&[], &[a.as_path(), b.as_path()]).unwrap().unwrap();
    let answer = agents::folders_answer(Some(&roots));
    assert_eq!(answer["write_folders"].as_array().map(Vec::len), Some(2), "{answer}");
    assert!(answer["write_folder"].is_string(), "{answer}");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_closed_app_set_to_error_says_so() {
    let dir = folder("error");
    let mut settings = AgentSettings::default();
    settings.when_app_closed = WhenAppClosed::Error;
    agents::write_settings(&dir, &settings, false).unwrap();
    let mut server = live(&dir, yes, None);
    let (failed, text) = tool(&mut server, "inspect_session", json!({}));
    assert!(failed && text.contains("isn't running"), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}

/// A damaged settings file never keeps SoundCraft or `mcp` from starting: cut short anywhere it counts
/// as no settings and lets no agent in, a damaged consent value lets no agent in, and a value that
/// makes no sense under another key leaves the other settings as they were saved.
#[test]
fn a_damaged_settings_file_lets_no_agent_in() {
    let dir = folder("damaged");
    let file = dir.join(agents::SETTINGS_FILE);
    let mut saved = AgentSettings::default();
    saved.allow_agent_control = false;
    saved.control_port = 45_678;
    saved.read_root = dir.join("read").to_string_lossy().into_owned();
    saved.write_root = dir.join("write").to_string_lossy().into_owned();
    saved.when_app_closed = WhenAppClosed::Error;
    agents::write_settings(&dir, &saved, true).unwrap();
    let whole = std::fs::read(&file).unwrap();
    assert!(agents::read_agents(&dir).1);
    for end in 0..whole.len() {
        std::fs::write(&file, &whole[..end]).unwrap();
        let (settings, let_in) = agents::read_agents(&dir);
        assert!(!let_in && settings == AgentSettings::default(), "cut after {end} bytes");
    }
    for at in 0..whole.len() {
        for byte in [0, b'"', b'{', b'9', 0xff] {
            let mut damaged = whole.clone();
            damaged[at] = byte;
            std::fs::write(&file, damaged).unwrap();
            agents::read_agents(&dir);
        }
    }
    let good: Value = serde_json::from_slice(&whole).unwrap();
    let defaults = serde_json::to_value(AgentSettings::default()).unwrap();
    for (k, v) in defaults.as_object().unwrap() {
        assert_ne!(&good[k], v, "save a non-default {k}");
    }
    for key in good.as_object().unwrap().keys() {
        for odd in [json!(null), json!(-1), json!(1e300), json!("\u{0}"), json!([[]]), json!({"a": {}})] {
            let mut damaged = good.clone();
            damaged[key] = odd.clone();
            std::fs::write(&file, damaged.to_string()).unwrap();
            let (settings, let_in) = agents::read_agents(&dir);
            assert_eq!(let_in, key != agents::CONNECT_AGENTS, "{key}: {odd}");
            let read = serde_json::to_value(&settings).unwrap();
            for other in good.as_object().unwrap().keys().filter(|k| *k != key && *k != agents::CONNECT_AGENTS) {
                assert_eq!(read[other], good[other], "{key}: {odd} changed {other}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}
