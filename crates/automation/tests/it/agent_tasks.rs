//! An agent completes realistic DAW tasks through MCP only, and verifies each through MCP.

use serde_json::{Value, json};
use soundcraft_automation::{Headless, mcp::Server};
use soundcraft_engine::Engine;

fn rpc(s: &mut Server<Headless>, id: i64, method: &str, params: Value) -> Value {
    s.handle(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params})).unwrap()
}

fn tool(s: &mut Server<Headless>, name: &str, args: Value) -> Value {
    let r = rpc(s, 1, "tools/call", json!({"name": name, "arguments": args}));
    let res = &r["result"];
    assert_eq!(res["isError"], json!(false), "{name} failed: {res}");
    let text = res["content"][0]["text"].as_str().unwrap();
    serde_json::from_str(text).unwrap_or(Value::String(text.to_string()))
}

fn session(s: &mut Server<Headless>) -> Value {
    tool(s, "inspect_session", json!({"detail": "full"}))
}

fn track<'a>(sess: &'a Value, name: &str) -> &'a Value {
    sess["tracks"].as_array().unwrap().iter().find(|t| t["name"] == name).unwrap_or_else(|| panic!("no track {name}"))
}

#[test]
fn handshake_and_tool_list() {
    let mut s = Server::new(Headless::new(Engine::default()));
    let r = rpc(&mut s, 1, "initialize", json!({"protocolVersion": "2025-06-18"}));
    assert_eq!(r["result"]["serverInfo"]["name"], "soundcraft");
    let r = rpc(&mut s, 2, "tools/list", json!({}));
    assert!(r["result"]["tools"].as_array().unwrap().len() >= 10);
    let batch = r["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "batch").unwrap();
    assert_eq!(batch["inputSchema"]["properties"]["calls"]["maxItems"], 1000);
    assert!(s.handle(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"})).is_none());
    let r = rpc(&mut s, 3, "nope", json!({}));
    assert_eq!(r["error"]["code"], -32601);
}

#[test]
fn new_session_accepts_bit_depth_and_defaults_to_24_bit() {
    let mut s = Server::new(Headless::new(Engine::default()));
    let r = rpc(&mut s, 1, "tools/list", json!({}));
    let new_session = r["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "new_session").unwrap();
    let supported = [
        (json!(16), "Int16"),
        (json!("16"), "Int16"),
        (json!(24), "Int24"),
        (json!("24"), "Int24"),
        (json!(32), "Float32"),
        (json!("32"), "Float32"),
        (json!("32f"), "Float32"),
    ];
    let advertised = new_session["inputSchema"]["properties"]["bit_depth"]["enum"].as_array().unwrap();
    assert_eq!(advertised.len(), supported.len());
    for (argument, expected) in supported {
        assert!(advertised.contains(&argument), "{argument} is not advertised");
        tool(&mut s, "new_session", json!({"bit_depth": argument}));
        assert_eq!(session(&mut s)["bit_depth"], expected, "{argument}");
    }
    tool(&mut s, "new_session", json!({}));
    assert_eq!(session(&mut s)["bit_depth"], "Int24");
}

#[test]
fn new_session_rejects_an_unsupported_bit_depth_without_replacing_the_session() {
    let mut s = Server::new(Headless::new(Engine::default()));
    tool(&mut s, "new_session", json!({"name": "Keep this session", "template": "demo", "bit_depth": 16}));
    let before = session(&mut s);
    for bit_depth in [json!(20), json!("64"), Value::Null] {
        for (name, arguments) in [
            ("new_session", json!({"name": "Discard this request", "bit_depth": bit_depth})),
            ("execute", json!({"command": "session.new", "params": {"name": "Discard this request", "bit_depth": bit_depth}})),
        ] {
            let r = rpc(&mut s, 1, "tools/call", json!({"name": name, "arguments": arguments}));
            let result = &r["result"];
            assert_eq!(result["isError"], true, "{name} accepted {bit_depth}: {r}");
            assert!(result["content"][0]["text"].as_str().unwrap().contains("bit_depth"), "{r}");
            assert_eq!(session(&mut s), before, "{name} replaced the session for {bit_depth}");
        }
    }
}

#[test]
fn agent_builds_and_mixes_a_session() {
    let mut s = Server::new(Headless::new(Engine::default()));
    // 1. New demo session.
    tool(&mut s, "new_session", json!({"name": "Agent Mix", "template": "demo"}));
    let sess = session(&mut s);
    assert_eq!(sess["name"], "Agent Mix");
    assert!(sess["tracks"].as_array().unwrap().len() >= 9);

    // 2. Turn the kick down and pan the hats.
    tool(&mut s, "execute", json!({"command": "mix.volume", "params": {"track": "Kick", "db": -8.5}}));
    tool(&mut s, "execute", json!({"command": "mix.pan", "params": {"track": "Hats", "pan": -0.5}}));
    let sess = session(&mut s);
    assert_eq!(track(&sess, "Kick")["volume_db"], json!(-8.5));
    assert_eq!(track(&sess, "Hats")["pan"][0], json!(-0.5));

    // 3. Put an EQ on the bass with a low-shelf boost, then bypass it.
    let r = tool(&mut s, "execute", json!({"command": "mix.insert", "params": {"track": "Bass", "slot": "c", "plugin": "eq_7band"}}));
    assert_eq!(r["slot"], 2);
    let sess = session(&mut s);
    assert_eq!(track(&sess, "Bass")["inserts"].as_array().unwrap().iter().filter(|i| i["plugin"] == "eq_7band").count(), 1);
    tool(&mut s, "execute", json!({"command": "mix.insert_bypass", "params": {"track": "Bass", "slot": 2}}));
    let sess = session(&mut s);
    assert_eq!(track(&sess, "Bass")["inserts"].as_array().unwrap().iter().find(|i| i["slot"] == 2).unwrap()["bypass"], true);

    // 4. New stereo aux fed from a send. This existing agent flow relied on implicit bus
    // creation before #1859; it now opts in explicitly.
    tool(
        &mut s,
        "batch",
        json!({"calls": [
            {"command": "track.new", "params": {"kind": "aux", "format": "stereo", "name": "Delay"}},
            {"command": "track.input", "params": {"track": "Delay", "input": "DelayBus", "create_bus": true}},
            {"command": "mix.insert", "params": {"track": "Delay", "plugin": "mod_delay"}},
            {"command": "mix.send", "params": {"track": "Lead", "slot": 1, "bus": "DelayBus", "level_db": -6}},
        ]}),
    );
    let sess = session(&mut s);
    let bus = sess["busses"].as_array().unwrap().iter().find(|b| b["name"] == "DelayBus").unwrap();
    assert_eq!(track(&sess, "Delay")["input"], json!({"Bus": bus["id"].as_u64().unwrap()}), "the explicit caller creates and uses DelayBus");
    let lead = track(&sess, "Lead");
    assert_eq!(lead["sends"].as_array().unwrap().iter().find(|x| x["slot"] == 1).unwrap()["level_db"], json!(-6.0));

    // 5. Edit: select bars 5–9 on Snare, cut, undo, verify the clip count is restored.
    let before = track(&session(&mut s), "Snare")["clips"].as_array().unwrap().len();
    tool(
        &mut s,
        "execute",
        json!({"command": "edit.select", "params": {"tracks": ["Snare"], "start": "bars_beats:6|1|000", "end": "bars_beats:9|1|000"}}),
    );
    tool(&mut s, "execute", json!({"command": "edit.cut", "params": {}}));
    let mid = track(&session(&mut s), "Snare")["clips"].as_array().unwrap().len();
    assert_ne!(mid, before);
    tool(&mut s, "execute", json!({"command": "edit.undo", "params": {}}));
    assert_eq!(track(&session(&mut s), "Snare")["clips"].as_array().unwrap().len(), before);

    // 6. Markers and tempo.
    tool(&mut s, "execute", json!({"command": "markers.add", "params": {"name": "Bridge", "at": {"seconds": 30.0}}}));
    tool(&mut s, "execute", json!({"command": "event.tempo", "params": {"bpm": 110.0}}));
    let sess = session(&mut s);
    assert!(sess["markers"].as_array().unwrap().iter().any(|m| m["name"] == "Bridge"));
    assert_eq!(sess["tempo"][0]["bpm"], json!(110.0));

    // 7. Volume automation ride on the pad.
    tool(
        &mut s,
        "execute",
        json!({"command": "automation.write_range", "params": {"track": "Pad", "param": "volume", "start": {"seconds": 10.0}, "end": {"seconds": 12.0}, "value": -20.0}}),
    );
    let pad = track(&session(&mut s), "Pad").clone();
    assert!(pad["automation"].as_array().unwrap().iter().any(|l| l["param"] == "volume"));

    // 8. Bounce 4 seconds and check loudness is sane.
    let dir = std::env::temp_dir().join(format!("soundcraft-agent-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bounce.wav");
    let r =
        tool(&mut s, "bounce_mix", json!({"path": path.to_string_lossy(), "start": {"seconds": 10.0}, "end": {"seconds": 14.0}, "bit_depth": "24"}));
    assert!(r["peak_db"].as_f64().unwrap() > -40.0, "{r}");
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[0..4], b"RIFF");

    // 9. Save, reopen, and the mix survives.
    let sp = dir.join("Agent Mix").join("Agent Mix.scraft");
    std::fs::create_dir_all(sp.parent().unwrap()).unwrap();
    tool(&mut s, "save_session", json!({"path": sp.to_string_lossy()}));
    tool(&mut s, "new_session", json!({}));
    tool(&mut s, "open_session", json!({"path": sp.to_string_lossy()}));
    let sess = session(&mut s);
    assert_eq!(track(&sess, "Kick")["volume_db"], json!(-8.5));
    assert!(sess["sources"].as_array().unwrap().len() >= 5);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn key_changes_are_visible_in_session_inspection() {
    let mut s = Server::new(Headless::new(Engine::default()));
    let list = rpc(&mut s, 1, "tools/list", json!({}));
    let inspect = list["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "inspect_session").unwrap();
    assert!(inspect["description"].as_str().unwrap().contains("key_signatures"));
    assert_eq!(tool(&mut s, "inspect_session", json!({}))["key_signatures"], json!([]));
    tool(
        &mut s,
        "batch",
        json!({"calls": [
            {"command": "event.add_key_change", "params": {"key": "D major", "at": 48000}},
            {"command": "event.add_key_change", "params": {"key": "A minor"}},
            {"command": "event.add_key_change", "params": {"key": "E minor", "at": 48000}},
        ]}),
    );

    let expected = json!([{"at": 0, "key": "A minor"}, {"at": 48000, "key": "E minor"}]);
    for detail in ["summary", "full"] {
        let inspected = tool(&mut s, "inspect_session", json!({"detail": detail}));
        assert_eq!(inspected["key_signatures"], expected);
    }
}

#[test]
fn errors_are_reported_not_panics() {
    let mut s = Server::new(Headless::new(Engine::default()));
    let r = rpc(&mut s, 1, "tools/call", json!({"name": "execute", "arguments": {"command": "mix.volume", "params": {"track": "Nope", "db": 0}}}));
    assert_eq!(r["result"]["isError"], true);
    let r = rpc(&mut s, 2, "tools/call", json!({"name": "screenshot", "arguments": {}}));
    assert_eq!(r["result"]["isError"], true);
}

#[test]
fn batch_keep_going_still_sets_is_error_on_partial_failure() {
    let mut s = Server::new(Headless::new(Engine::default()));
    let r = rpc(
        &mut s,
        1,
        "tools/call",
        json!({"name": "batch", "arguments": {"keep_going": true, "calls": [
            {"command": "track.new", "params": {"count": 1, "name": "Kept"}},
            {"command": "mix.volume", "params": {"track": "Nope", "db": -6}},
            {"command": "track.new", "params": {"count": 1, "name": "After"}},
        ]}}),
    );
    assert_eq!(r["result"]["isError"], true, "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    let results: Value = serde_json::from_str(text).unwrap();
    let arr = results.as_array().unwrap();
    assert_eq!(arr.len(), 3, "{results}");
    assert_eq!(arr[0]["ok"], true);
    assert_eq!(arr[1]["ok"], false);
    assert_eq!(arr[2]["ok"], true);
    let sess = session(&mut s);
    assert!(sess["tracks"].as_array().unwrap().iter().any(|t| t["name"] == "Kept"));
    assert!(sess["tracks"].as_array().unwrap().iter().any(|t| t["name"] == "After"));
}

#[test]
fn batch_rejects_non_array_calls() {
    let mut s = Server::new(Headless::new(Engine::default()));
    let r = rpc(&mut s, 1, "tools/call", json!({"name": "batch", "arguments": {"calls": {"command": "track.new"}}}));
    assert_eq!(r["result"]["isError"], true, "{r}");
    let text = r["result"]["content"][0]["text"].as_str().unwrap();
    assert!(text.contains("`calls` must be of type \"array\""), "{text}");
    assert_eq!(session(&mut s)["tracks"].as_array().unwrap().len(), 0);
}

#[test]
fn batch_rejects_oversize_calls_before_any_mutation() {
    for keep_going in [false, true] {
        let mut s = Server::new(Headless::new(Engine::default()));
        let before = session(&mut s);
        let mut calls = vec![json!({"command": "engine.history"}); 1001];
        calls[0] = json!({"command": "track.new", "params": {"name": "Must not be created"}});
        let r = rpc(&mut s, 1, "tools/call", json!({"name": "batch", "arguments": {"calls": calls, "keep_going": keep_going}}));
        assert_eq!(session(&mut s), before, "oversize batch mutated the session (keep_going={keep_going})");
        assert!(s.backend().engine.journal.is_empty());
        assert!(!s.backend().engine.can_undo());
        assert_eq!(r["result"]["isError"], true);
        let text = r["result"]["content"][0]["text"].as_str().unwrap();
        assert!(text.contains("1000"), "{text}");
    }
}

#[test]
fn batch_accepts_empty_and_limit_sized_calls_in_order() {
    for count in [0, 1000] {
        let mut s = Server::new(Headless::new(Engine::default()));
        let calls: Vec<_> = (0..count).map(|at| json!({"command": "session.format_time", "params": {"at": at, "format": "samples"}})).collect();
        let results = tool(&mut s, "batch", json!({"calls": calls}));
        let results = results.as_array().unwrap();
        assert_eq!(results.len(), count);
        for (at, result) in results.iter().enumerate() {
            assert_eq!(result["ok"], true);
            assert_eq!(result["result"]["text"], at.to_string());
        }
    }
}

/// A fresh directory under the temp dir, removed on drop (also when an assertion panics).
struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{name}-{}", std::process::id()));
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => panic!("cannot remove stale {}: {e}", dir.display()),
        }
        // `create_dir` (not `create_dir_all`) fails if the directory still exists.
        std::fs::create_dir(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// #2028: `bounce_mix` takes `bit_depth` as a number, as `file.bounce_mix` does, and the number
/// reaches the bounce (16-bit is smaller than the default 24-bit), not only the string form.
#[test]
fn bounce_mix_takes_a_numeric_bit_depth() {
    let mut s = Server::new(Headless::new(Engine::default()));
    tool(&mut s, "new_session", json!({"template": "demo"}));
    let tmp = TempDir::new("soundcraft-bit-depth");
    let dir = &tmp.0;
    let bounce = |s: &mut Server<Headless>, file: &str, bit_depth: Value| {
        let path = dir.join(file);
        tool(s, "bounce_mix", json!({"path": path.to_string_lossy(), "start": 0, "end": 4800, "bit_depth": bit_depth}));
        std::fs::metadata(&path).unwrap().len()
    };
    let int16 = bounce(&mut s, "int16.wav", json!(16));
    let str16 = bounce(&mut s, "str16.wav", json!("16"));
    let int24 = bounce(&mut s, "int24.wav", json!(24));
    let float32 = bounce(&mut s, "float32.wav", json!("32f"));
    assert_eq!(int16, str16, "16 and \"16\" bounce alike");
    assert!(int16 < int24 && int24 < float32, "{int16} < {int24} < {float32}");
}

/// #2028 review: a depth the bounce cannot write is refused, through MCP and the engine command,
/// instead of a successful 24-bit bounce. No file is written.
#[test]
fn bounce_mix_refuses_an_unsupported_bit_depth() {
    let mut s = Server::new(Headless::new(Engine::default()));
    tool(&mut s, "new_session", json!({"template": "demo"}));
    let tmp = TempDir::new("soundcraft-bad-bit-depth");
    let dir = &tmp.0;
    for (i, bit_depth) in [json!(8), json!(20), json!("8"), json!("24-bit")].into_iter().enumerate() {
        let path = dir.join(format!("mix{i}.wav"));
        let args = json!({"path": path.to_string_lossy(), "start": 0, "end": 4800, "bit_depth": bit_depth});
        let r = rpc(&mut s, 1, "tools/call", json!({"name": "bounce_mix", "arguments": args}));
        assert_eq!(r["result"]["isError"], true, "bit_depth {bit_depth}: {r}");
        let args = json!({"command": "file.bounce_mix", "params": args});
        let r = rpc(&mut s, 2, "tools/call", json!({"name": "execute", "arguments": args}));
        assert_eq!(r["result"]["isError"], true, "execute bit_depth {bit_depth}: {r}");
        assert!(!path.exists(), "bit_depth {bit_depth} wrote {}", path.display());
    }
}

#[test]
fn new_session_advertises_saved_templates_and_a_null_rate() {
    let mut s = Server::new(Headless::new(Engine::default()));
    let r = rpc(&mut s, 1, "tools/list", json!({}));
    let new_session = r["result"]["tools"].as_array().unwrap().iter().find(|tool| tool["name"] == "new_session").unwrap();
    let props = &new_session["inputSchema"]["properties"];
    // A schema-following client can pass a template path, and null to keep the template's rate.
    assert_eq!(props["template"]["type"], "string", "the template is advertised as text: {}", props["template"]);
    assert!(props["template"].get("enum").is_none(), "a template path is allowed: {}", props["template"]);
    let rate_types = props["sample_rate"]["type"].as_array().expect("the rate's types");
    assert!(rate_types.contains(&json!("null")) && rate_types.contains(&json!("integer")), "{}", props["sample_rate"]);
}
