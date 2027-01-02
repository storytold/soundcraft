//! `Headless::with_automation_roots` through the real MCP protocol: every file a command reads
//! stays inside the read root, every file it writes inside the write root.
// Integration tests: unwrapping and panicking on failure is fine here, unlike in shipped code (AGENTS.md).

use serde_json::{Value, json};
use soundcraft_automation::{Headless, mcp::Server};
use soundcraft_engine::Engine;
use soundcraft_engine::file_access::AutomationRoots;
use std::path::{Path, PathBuf};

/// A marker that must never come back from a file outside the read root.
const SECRET: &str = "TOP-SECRET-MARKER-5f3a";

struct Fixture {
    base: PathBuf,
    read: PathBuf,
    write: PathBuf,
    outside: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn s(p: impl AsRef<Path>) -> String {
    p.as_ref().to_string_lossy().into_owned()
}

/// `in/` (read root), `out/` (write root) and `outside/`, each holding the same real files:
/// a session with audio, a WAV, a MIDI file, a track preset and a clip group file. `outside/`
/// also holds text files holding [`SECRET`] under the names a command might open.
fn fixture(name: &str) -> Fixture {
    let base = std::env::temp_dir().join(format!("sc-roots-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let (read, write, outside) = (base.join("in"), base.join("out"), base.join("outside"));
    for d in [&read, &write, &outside] {
        std::fs::create_dir_all(d).unwrap();
    }
    // Real files, made by an unconfined engine.
    let mut e = soundcraft_engine::demo::demo_engine();
    for dir in [&read, &outside] {
        let run = |e: &mut Engine, id: &str, p: Value| e.execute(id, &p).unwrap_or_else(|err| panic!("{id}: {err}"));
        run(&mut e, "file.bounce_mix", json!({"path": s(dir.join("tone.wav")), "start": 0, "end": 4800}));
        run(&mut e, "file.export_midi", json!({"path": s(dir.join("keys.mid")), "tracks": ["Keys"]}));
        run(&mut e, "edit.select", json!({"tracks": ["Bass"]}));
        run(&mut e, "track.save_preset", json!({"path": s(dir.join("bass.json"))}));
        run(&mut e, "session.save_as", json!({"path": s(dir.join("song.scraft")), "replace": true}));
        let clips = e.session().track_by_name("Kick").unwrap().clips().iter().map(|c| c.id.0).collect::<Vec<_>>();
        run(&mut e, "file.export_clip_groups", json!({"path": s(dir.join("group.scgrp")), "clips": clips}));
    }
    for f in ["secret.wav", "secret.mid", "secret.scraft", "secret.json", "secret.scgrp", "secret.mp4"] {
        std::fs::write(outside.join(f), SECRET).unwrap();
    }
    Fixture { base, read, write, outside }
}

fn server(read: Option<&Path>, write: Option<&Path>) -> Server<Headless> {
    let roots = AutomationRoots::new(read.as_slice(), write.as_slice()).unwrap();
    Server::new(Headless::new(Engine::default()).with_automation_roots(roots))
}

/// One `execute` call: whether it failed and the text of the result.
fn run(s: &mut Server<Headless>, command: &str, params: Value) -> (bool, String) {
    call_tool(s, "execute", json!({"command": command, "params": params}))
}

fn call_tool(s: &mut Server<Headless>, tool: &str, arguments: Value) -> (bool, String) {
    let r = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": tool, "arguments": arguments}}))
        .unwrap();
    let res = &r["result"];
    (res["isError"].as_bool().unwrap(), res["content"][0]["text"].as_str().unwrap().to_string())
}

fn ok(s: &mut Server<Headless>, command: &str, params: Value) -> String {
    let (failed, text) = run(s, command, params);
    assert!(!failed, "{command} failed: {text}");
    text
}

fn refused(s: &mut Server<Headless>, command: &str, params: Value, needle: &str) {
    let (failed, text) = run(s, command, params.clone());
    assert!(failed, "{command} {params} must be refused, got {text}");
    assert!(text.contains(needle), "{command}: {text}");
    assert!(!text.contains(SECRET), "{command} leaked file contents: {text}");
}

/// Every file under `dir`, to show nothing was written.
fn listing(dir: &Path) -> Vec<String> {
    let mut out = vec![];
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let p = entry.path();
        if p.is_dir() {
            out.extend(listing(&p));
        }
        out.push(s(&p));
    }
    out.sort();
    out
}

fn inspect(s: &mut Server<Headless>) -> Value {
    let r = s
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "inspect_session", "arguments": {"detail": "full"}}}))
        .unwrap();
    serde_json::from_str(r["result"]["content"][0]["text"].as_str().unwrap()).unwrap()
}

/// Every command that reads a user-named file, with params for a file in `dir`.
fn reads(dir: &Path, name: &dyn Fn(&str) -> String) -> Vec<(&'static str, Value)> {
    let p = |f: &str| s(dir.join(name(f)));
    vec![
        ("session.open", json!({"path": p("song.scraft")})),
        ("session.new", json!({"template": p("song.scraft")})),
        ("file.import_audio", json!({"path": p("tone.wav")})),
        ("file.import_audio", json!({"paths": [p("tone.wav")]})),
        ("file.import_midi", json!({"path": p("keys.mid")})),
        ("file.import_video", json!({"path": p("movie.mp4")})),
        ("file.import_clip_groups", json!({"path": p("group.scgrp")})),
        ("file.import_session_data", json!({"path": p("song.scraft")})),
        ("track.load_preset", json!({"path": p("bass.json"), "tracks": ["Bass"]})),
        ("session.templates", json!({"folder": s(dir)})),
        ("mix.impulse_list", json!({"folder": s(dir)})),
    ]
}

#[test]
fn reads_outside_the_read_root_are_refused_and_nothing_reaches_the_result() {
    let f = fixture("reads");
    let mut srv = server(Some(&f.read), Some(&f.write));
    ok(&mut srv, "session.new", json!({"name": "Work"}));
    ok(&mut srv, "track.new", json!({"name": "Bass", "count": 1}));
    ok(&mut srv, "track.new", json!({"name": "Pads", "count": 1, "kind": "instrument"}));
    let before = inspect(&mut srv);
    // The secret files hold the marker under the names the commands read, so a read would show.
    let secret_name = |f: &str| format!("secret.{}", f.rsplit('.').next().unwrap());
    for (command, params) in reads(&f.outside, &secret_name) {
        refused(&mut srv, command, params, "outside the read root");
    }
    refused(&mut srv, "mix.sampler_load", json!({"track": "Pads", "path": s(f.outside.join("secret.wav"))}), "outside the read root");
    // The open session is exactly as it was: nothing was imported or opened.
    assert_eq!(inspect(&mut srv), before);
    // The Convolution Reverb's response is a file read like the others.
    ok(&mut srv, "mix.insert", json!({"track": "Pads", "slot": 0, "plugin": "ir_reverb"}));
    let with_reverb = inspect(&mut srv);
    refused(&mut srv, "mix.impulse_load", json!({"track": "Pads", "slot": 0, "path": s(f.outside.join("secret.wav"))}), "outside the read root");
    refused(&mut srv, "mix.impulse_step", json!({"track": "Pads", "slot": 0, "folder": s(&f.outside)}), "outside the read root");
    assert_eq!(inspect(&mut srv), with_reverb);
    // The same commands work on files inside the root.
    ok(&mut srv, "file.import_audio", json!({"path": s(f.read.join("tone.wav"))}));
    ok(&mut srv, "file.import_midi", json!({"path": s(f.read.join("keys.mid"))}));
    ok(&mut srv, "file.import_clip_groups", json!({"path": s(f.read.join("group.scgrp"))}));
    ok(&mut srv, "file.import_session_data", json!({"path": s(f.read.join("song.scraft")), "tracks": ["Kick"]}));
    ok(&mut srv, "track.load_preset", json!({"path": s(f.read.join("bass.json")), "tracks": ["Bass"]}));
    ok(&mut srv, "mix.sampler_load", json!({"track": "Pads", "path": s(f.read.join("tone.wav"))}));
    ok(&mut srv, "mix.impulse_load", json!({"track": "Pads", "slot": 0, "path": s(f.read.join("tone.wav"))}));
    ok(&mut srv, "mix.impulse_step", json!({"track": "Pads", "slot": 0, "folder": s(&f.read)}));
    // A missing movie inside the root is an ordinary error, not a refusal.
    let (failed, text) = run(&mut srv, "file.import_video", json!({"path": s(f.read.join("movie.mp4"))}));
    assert!(failed && !text.contains("read root"), "{text}");
    ok(&mut srv, "session.new", json!({"template": s(f.read.join("song.scraft")), "replace": true}));
    ok(&mut srv, "session.open", json!({"path": s(f.read.join("song.scraft"))}));
    // The typed tools take the same path through the same checks.
    let r = srv
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "open_session", "arguments": {"path": s(f.outside.join("secret.scraft"))}}}))
        .unwrap();
    assert_eq!(r["result"]["isError"], true);
    assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("outside the read root"));
}

#[test]
fn named_import_audio_uses_existing_destinations_and_checks_read_roots() {
    let f = fixture("named-import");
    let first = f.read.join("tone.wav");
    let second = f.read.join("second.wav");
    std::fs::copy(&first, &second).unwrap();
    let paths = json!([s(&first), s(&second)]);
    let mut srv = server(Some(&f.read), Some(&f.write));

    let creation = |srv: &mut Server<Headless>, name| -> Value {
        let result = ok(srv, "track.new", json!({"name": name}));
        serde_json::from_str::<Value>(&result).unwrap()["tracks"][0].clone()
    };
    let explicit = creation(&mut srv, "Explicit");
    let selected = creation(&mut srv, "Selected");
    let import = |srv: &mut Server<Headless>, args| -> Vec<Value> {
        let (failed, result) = call_tool(srv, "import_audio", args);
        assert!(!failed, "{result}");
        serde_json::from_str::<Value>(&result).unwrap()["imported"].as_array().unwrap().iter().map(|entry| entry["track"].clone()).collect()
    };

    let auto = import(&mut srv, json!({"paths": paths, "at": 480}));
    assert_eq!(auto.len(), 2);
    let session = inspect(&mut srv);
    assert_eq!(session["tracks"].as_array().unwrap().len(), 4);
    assert_eq!(auto, [session["tracks"][2]["id"].clone(), session["tracks"][3]["id"].clone()]);

    let on_explicit = import(&mut srv, json!({"path": s(&first), "at": 960, "track": explicit, "new_tracks": true}));
    assert_eq!(on_explicit.as_slice(), std::slice::from_ref(&explicit));
    ok(&mut srv, "edit.select", json!({"tracks": ["Selected"]}));
    let on_selected = import(&mut srv, json!({"paths": [s(&second)], "at": 1440, "new_tracks": false}));
    assert_eq!(on_selected, [selected]);

    let before = inspect(&mut srv);
    let tracks = before["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 4);
    for (track, start) in tracks.iter().zip([960, 1440, 480, 480]) {
        let clips = track["clips"].as_array().unwrap();
        assert_eq!(clips.len(), 1);
        assert_eq!(clips[0]["start"], start);
    }

    let files_before = listing(&f.base);
    let single_target = "import one file at a time onto an existing track";
    for (args, expected) in [
        (json!({"paths": paths, "new_tracks": false}), single_target),
        (json!({"paths": paths, "track": explicit, "new_tracks": true}), single_target),
        (json!({"paths": [s(&first), 7, s(&second)]}), "entry 2 in `paths` must be a string"),
        (json!({"paths": s(&first)}), r#"import_audio: argument `paths` must be of type ["array","null"]"#),
        (json!({"path": 7}), r#"import_audio: argument `path` must be of type ["string","null"]"#),
        (json!({"path": s(&first), "paths": [s(&second)]}), "supply either `path` or `paths`, not both"),
    ] {
        let (failed, text) = call_tool(&mut srv, "import_audio", args);
        assert!(failed && text.contains(expected), "{text}");
        assert_eq!(inspect(&mut srv), before);
    }
    refused(&mut srv, "file.import_audio", json!({"paths": paths, "track": explicit}), single_target);
    assert_eq!(inspect(&mut srv), before);
    // A null `track` is not an existing track: the engine's own message is given, not the one-file limit.
    let (failed, text) = call_tool(&mut srv, "import_audio", json!({"paths": paths, "track": null}));
    assert!(failed && text.contains("`track` must be a track id or name") && !text.contains(single_target), "{text}");
    assert_eq!(inspect(&mut srv), before);
    // Null and empty optional arguments are omitted ones.
    let nulls = import(&mut srv, json!({"paths": paths, "new_tracks": null, "at": 1920}));
    assert_eq!(nulls.len(), 2);
    let after_nulls = inspect(&mut srv);
    assert_eq!(after_nulls["tracks"].as_array().unwrap().len(), 6);
    for args in [
        json!({"path": s(&first), "paths": null, "at": 2400}),
        json!({"path": s(&first), "paths": [], "at": 2400}),
        json!({"path": null, "paths": [s(&first)], "at": 2400}),
    ] {
        assert_eq!(import(&mut srv, args).len(), 1);
    }
    assert_eq!(inspect(&mut srv)["tracks"].as_array().unwrap().len(), 9);
    let (failed, text) = call_tool(&mut srv, "import_audio", json!({"path": null, "paths": []}));
    assert!(failed && text.contains("`path` or `paths` required"), "{text}");
    let before = inspect(&mut srv);

    let (failed, denied) = call_tool(&mut srv, "import_audio", json!({"paths": [s(f.outside.join("secret.wav"))]}));
    assert!(failed && denied.contains("outside the read root") && !denied.contains(SECRET), "{denied}");
    assert_eq!(inspect(&mut srv), before);
    assert_eq!(listing(&f.base), files_before);
}

/// A clip of the demo session.
fn kick_clip() -> u64 {
    soundcraft_engine::demo::demo_engine().session().track_by_name("Kick").unwrap().clips()[0].id.0
}

/// Every command that writes a user-named file or folder, with params for `dir`.
fn writes(dir: &Path) -> Vec<(&'static str, Value)> {
    let p = |f: &str| s(dir.join(f));
    let clip = kick_clip();
    vec![
        ("session.save", json!({"path": p("a.scraft")})),
        ("session.save_as", json!({"path": p("b.scraft")})),
        ("session.save_copy", json!({"path": p("c.scraft")})),
        ("session.save_template", json!({"path": p("d.scraft")})),
        ("file.bounce_mix", json!({"path": p("e.wav"), "start": 0, "end": 4800})),
        ("file.bounce_stems", json!({"dir": p("stems"), "start": 0, "end": 4800})),
        ("file.export_midi", json!({"path": p("f.mid")})),
        ("file.export_session_text", json!({"path": p("g.txt")})),
        ("file.stripe_ltc", json!({"path": p("n.wav"), "seconds": 0.1})),
        ("file.export_clips", json!({"dir": p("clips"), "clips": [clip]})),
        ("file.export_selected_tracks_as_session", json!({"path": p("h.scraft"), "tracks": ["Kick"]})),
        ("file.export_sibelius", json!({"path": p("i.musicxml")})),
        ("file.send_to_sibelius", json!({"path": p("j.musicxml")})),
        ("file.print_score", json!({"path": p("k.svg")})),
        ("file.export_clip_groups", json!({"path": p("l.scgrp"), "clips": [clip]})),
        ("track.save_preset", json!({"path": p("m.json"), "tracks": ["Kick"]})),
        ("setup.disk_allocation", json!({"path": p("recordings")})),
    ]
}

fn demo_server(read: Option<&Path>, write: Option<&Path>) -> Server<Headless> {
    let roots = AutomationRoots::new(read.as_slice(), write.as_slice()).unwrap();
    Server::new(Headless::new(soundcraft_engine::demo::demo_engine()).with_automation_roots(roots))
}

#[test]
fn every_writing_command_is_refused_outside_the_write_root_and_writes_nothing() {
    let f = fixture("writes");
    let mut srv = demo_server(Some(&f.read), Some(&f.write));
    let before = listing(&f.base);
    let outside_before = listing(&f.outside);
    for (command, params) in writes(&f.outside) {
        refused(&mut srv, command, params, "outside the write root");
    }
    // Not even the temporary file a save goes through, nor a folder.
    assert_eq!(listing(&f.base), before, "nothing may appear anywhere");
    // With no path, the score goes to the temp folder: outside the write root, so refused too.
    refused(&mut srv, "file.send_to_sibelius", json!({}), "outside the write root");
    refused(&mut srv, "file.print_score", json!({}), "outside the write root");
    assert_eq!(listing(&f.base), before);
    // Inside the write root every one of them works.
    for (command, params) in writes(&f.write) {
        let text = ok(&mut srv, command, params);
        assert!(!text.is_empty(), "{command}");
    }
    assert!(f.write.join("e.wav").is_file() && f.write.join("stems").is_dir() && f.write.join("l.scgrp").is_file());
    // A save puts the audio in `Audio Files/` beside it, inside the root as well.
    assert!(f.write.join("Audio Files").is_dir());
    assert_eq!(listing(&f.outside), outside_before, "outside is as it was");
}

/// A `..` detour into the write root needs no read access there.
#[test]
fn a_copy_is_saved_through_dot_dot_into_a_write_root_that_cannot_be_read() {
    let f = fixture("copy-detour");
    let mut srv = demo_server(Some(&f.read), Some(&f.write));
    ok(&mut srv, "session.save_copy", json!({"path": format!("{}/../out/c.scraft", s(&f.read))}));
    assert!(f.write.join("c.scraft").is_file());
}

#[test]
fn saving_over_an_existing_file_outside_does_not_report_that_it_exists() {
    let f = fixture("exists");
    let mut srv = demo_server(Some(&f.read), Some(&f.write));
    // Without `replace`, an existing target is reported as existing: not for a path outside the root.
    refused(&mut srv, "session.save_as", json!({"path": s(f.outside.join("song.scraft"))}), "outside the write root");
}

#[test]
fn the_typed_bounce_and_save_tools_are_confined() {
    let f = fixture("typed");
    let mut srv = demo_server(Some(&f.read), Some(&f.write));
    for (tool, args) in [
        ("bounce_mix", json!({"path": s(f.outside.join("x.wav")), "start": 0, "end": 4800})),
        ("save_session", json!({"path": s(f.outside.join("x.scraft"))})),
    ] {
        let r = srv.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": tool, "arguments": args}})).unwrap();
        assert_eq!(r["result"]["isError"], true, "{tool}");
        assert!(r["result"]["content"][0]["text"].as_str().unwrap().contains("outside the write root"), "{tool}");
    }
    assert!(!f.outside.join("x.wav").exists() && !f.outside.join("x.scraft").exists());
    let r = srv
        .handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "bounce_mix", "arguments": {"path": s(f.write.join("x.wav")), "start": 0, "end": 4800}}}))
        .unwrap();
    assert_eq!(r["result"]["isError"], false);
}

fn named_bounce(srv: &mut Server<Headless>, path: &Path, mut args: Value) -> Value {
    args["path"] = json!(s(path));
    let r = srv.handle(&json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "bounce_mix", "arguments": args}})).unwrap();
    r["result"].clone()
}

#[test]
fn named_bounce_mix_renders_a_bus_or_stereo_fold_with_optional_dither() {
    let f = fixture("named-bounce");
    let wave = craft_audio::AudioBuffer { sample_rate: 48_000, channels: (1..=6).map(|ch| vec![ch as f32 * 0.05; 480]).collect() };
    let input = f.read.join("bed.wav");
    std::fs::write(&input, craft_audio::encode(&wave, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
    let mut srv = server(Some(&f.read), Some(&f.write));
    let imported = ok(&mut srv, "file.import_audio", json!({"path": s(input)}));
    let track = serde_json::from_str::<Value>(&imported).unwrap()["imported"][0]["track"].as_u64().unwrap();
    ok(&mut srv, "mix.new_bus", json!({"name": "Print", "format": "5.1"}));
    ok(&mut srv, "edit.select", json!({"tracks": [track]}));
    ok(&mut srv, "track.output", json!({"tracks": [track], "output": "Print"}));
    ok(&mut srv, "mix.new_bus", json!({"name": "Silent", "format": "stereo"}));

    let mut bounce = |name: &str, args| {
        let path = f.write.join(name);
        let result = named_bounce(&mut srv, &path, args);
        assert_eq!(result["isError"], false, "{result}");
        craft_audio::decode(&std::fs::read(path).unwrap(), Some("wav")).unwrap().1
    };
    let bus = bounce("bus.wav", json!({"source": "Print", "start": 0, "end": 480, "bit_depth": "16", "dither": false}));
    let stereo = bounce("fold.wav", json!({"source": "Print", "start": 0, "end": 480, "bit_depth": "16", "dither": false, "fold_down": "stereo"}));
    assert_eq!((bus.channels.len(), stereo.channels.len()), (6, 2));
    for output in [&bus, &stereo] {
        assert_eq!(output.frames(), 480);
        assert!(output.channels.iter().flatten().any(|sample| sample.abs() > 0.01));
    }

    let silent = bounce("silent.wav", json!({"source": "Silent", "start": 0, "end": 480, "bit_depth": "16", "dither": false}));
    let dithered = bounce("default.wav", json!({"source": "Silent", "start": 0, "end": 480, "bit_depth": "16"}));
    assert!(silent.channels.iter().flatten().all(|sample| *sample == 0.0));
    assert!(dithered.channels.iter().flatten().any(|sample| *sample != 0.0));
}

#[test]
fn named_bounce_mix_checks_options_and_write_root_before_creating_output() {
    let f = fixture("named-bounce-refused");
    let mut srv = demo_server(Some(&f.read), Some(&f.write));
    let before = listing(&f.base);
    for (dest, args, needle) in [
        (f.write.join("bad-bus.wav"), json!({"source": "NoSuchBus", "start": 0, "end": 480}), "unknown bus"),
        (f.write.join("bad-fold.wav"), json!({"fold_down": "quad", "start": 0, "end": 480}), "unknown fold_down"),
        (
            f.outside.join("denied.wav"),
            json!({"source": "main", "fold_down": "stereo", "dither": false, "start": 0, "end": 480}),
            "outside the write root",
        ),
    ] {
        let result = named_bounce(&mut srv, &dest, args);
        assert_eq!(result["isError"], true, "{result}");
        assert!(result["content"][0]["text"].as_str().unwrap().contains(needle), "{result}");
        assert_eq!(listing(&f.base), before);
    }
}

#[test]
fn one_root_grants_only_its_own_access() {
    let f = fixture("one-root");
    // Read root only: reads work, nothing can be written anywhere.
    let mut srv = demo_server(Some(&f.read), None);
    ok(&mut srv, "file.import_audio", json!({"path": s(f.read.join("tone.wav"))}));
    let before = listing(&f.base);
    for (command, params) in writes(&f.write) {
        refused(&mut srv, command, params, "write authority is absent");
    }
    for (command, params) in writes(&f.read) {
        refused(&mut srv, command, params, "write authority is absent");
    }
    assert_eq!(listing(&f.base), before);
    // Write root only: writes work, nothing can be read anywhere.
    let mut srv = demo_server(None, Some(&f.write));
    for (command, params) in writes(&f.write) {
        ok(&mut srv, command, params);
    }
    let name = |f: &str| f.to_string();
    for (command, params) in reads(&f.read, &name) {
        refused(&mut srv, command, params, "read authority is absent");
    }
    refused(&mut srv, "file.import_audio", json!({"path": s(f.write.join("e.wav"))}), "read authority is absent");
}

#[test]
fn the_roots_may_be_the_same_folder_and_are_compared_by_whole_names() {
    let f = fixture("same");
    let mut srv = demo_server(Some(&f.read), Some(&f.read));
    ok(&mut srv, "file.import_audio", json!({"path": s(f.read.join("tone.wav"))}));
    ok(&mut srv, "file.bounce_mix", json!({"path": s(f.read.join("again.wav")), "start": 0, "end": 4800}));
    // `in2` shares the prefix of `in` and is a different folder.
    let sibling = f.base.join("in2");
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::copy(f.read.join("tone.wav"), sibling.join("tone.wav")).unwrap();
    refused(&mut srv, "file.import_audio", json!({"path": s(sibling.join("tone.wav"))}), "outside the read root");
    refused(&mut srv, "file.bounce_mix", json!({"path": s(sibling.join("x.wav"))}), "outside the write root");
    // `..` out of the root is outside it.
    let up = format!("{}/../outside/tone.wav", s(&f.read));
    refused(&mut srv, "file.import_audio", json!({"path": up}), "outside the read root");
}

#[cfg(unix)]
#[test]
fn links_out_of_the_roots_are_refused() {
    use std::os::unix::fs::symlink;
    let f = fixture("links");
    symlink(f.outside.join("tone.wav"), f.read.join("leak.wav")).unwrap();
    symlink(&f.outside, f.write.join("away")).unwrap();
    symlink(f.outside.join("not-yet.wav"), f.write.join("dangling.wav")).unwrap();
    let mut srv = demo_server(Some(&f.read), Some(&f.write));
    refused(&mut srv, "file.import_audio", json!({"path": s(f.read.join("leak.wav"))}), "outside the read root");
    let before = listing(&f.outside);
    refused(&mut srv, "file.bounce_mix", json!({"path": s(f.write.join("away/x.wav"))}), "outside the write root");
    refused(&mut srv, "file.bounce_stems", json!({"dir": s(f.write.join("away/stems"))}), "outside the write root");
    refused(&mut srv, "session.save_as", json!({"path": s(f.write.join("away/x.scraft"))}), "outside the write root");
    refused(&mut srv, "setup.disk_allocation", json!({"path": s(f.write.join("away/rec"))}), "outside the write root");
    refused(&mut srv, "file.bounce_mix", json!({"path": s(f.write.join("dangling.wav"))}), "a link that leads nowhere");
    assert_eq!(listing(&f.outside), before, "nothing was written through a link");
    assert!(!f.outside.join("not-yet.wav").exists());
    // A link to a folder inside the root stays inside it.
    symlink(f.read.join("."), f.base.join("in-alias")).unwrap();
    let mut via_alias = demo_server(Some(&f.base.join("in-alias")), None);
    ok(&mut via_alias, "file.import_audio", json!({"path": s(f.read.join("tone.wav"))}));
}

#[cfg(any(unix, windows))]
#[test]
fn exports_refuse_hard_links_without_changing_either_name() {
    let f = fixture("hard-links");
    let midi = f.write.join("linked.mid");
    let preset = f.write.join("linked.json");
    std::fs::hard_link(f.outside.join("secret.mid"), &midi).unwrap();
    std::fs::hard_link(f.outside.join("secret.json"), &preset).unwrap();
    let mut srv = demo_server(Some(&f.read), Some(&f.write));
    let before = listing(&f.write);

    // Refusal is the safe alternative allowed by #1359: neither the outside inode nor its
    // in-root alias may be truncated, and no replacement or temporary file may be left behind.
    refused(&mut srv, "file.export_midi", json!({"path": s(&midi), "replace": true}), "hard-linked");
    refused(&mut srv, "track.save_preset", json!({"path": s(&preset), "tracks": ["Kick"], "replace": true}), "hard-linked");
    for path in [&midi, &preset, &f.outside.join("secret.mid"), &f.outside.join("secret.json")] {
        assert_eq!(std::fs::read(path).unwrap(), SECRET.as_bytes());
    }
    assert_eq!(listing(&f.write), before);

    // The error offers a new export path; both commands must still work at ordinary paths.
    let fresh_midi = f.write.join("fresh.mid");
    ok(&mut srv, "file.export_midi", json!({"path": s(&fresh_midi)}));
    assert!(std::fs::read(fresh_midi).unwrap().starts_with(b"MThd"));
    let fresh_preset = f.write.join("fresh.json");
    ok(&mut srv, "track.save_preset", json!({"path": s(&fresh_preset), "tracks": ["Kick"]}));
    let preset_json: Value = serde_json::from_slice(&std::fs::read(fresh_preset).unwrap()).unwrap();
    assert_eq!(preset_json["name"], "Kick");
}

/// A session file is hostile input too: media it names outside the read root is not loaded,
/// and the refusal is listed with the other missing media.
#[test]
fn media_a_session_names_outside_the_read_root_is_not_loaded() {
    let f = fixture("media");
    let session = f.read.join("song.scraft");
    let text = std::fs::read_to_string(&session).unwrap();
    let outside_wav = s(f.outside.join("tone.wav"));
    let swapped = {
        let v: Value = serde_json::from_str(&text).unwrap();
        let mut rel = vec![];
        for src in v["sources"].as_array().unwrap() {
            rel.push(src["path"].as_str().unwrap().to_string());
        }
        assert!(!rel.is_empty());
        rel.iter().fold(text.clone(), |t, r| t.replace(&format!("\"{r}\""), &format!("{}", json!(outside_wav))))
    };
    std::fs::write(&session, swapped).unwrap();
    let mut srv = server(Some(&f.read), None);
    let opened = ok(&mut srv, "session.open", json!({"path": s(&session)}));
    let opened: Value = serde_json::from_str(&opened).unwrap();
    let missing = opened["missing"].as_array().unwrap();
    assert!(!missing.is_empty() && missing.iter().all(|m| m.as_str().unwrap().contains("outside the read root")), "{opened}");
    let sources = inspect(&mut srv)["sources"].clone();
    assert!(sources.as_array().unwrap().iter().all(|x| x["loaded"] == false), "{sources}");
    // The same session opened without roots does load the file it names.
    let mut free = server(None, None);
    ok(&mut free, "session.open", json!({"path": s(&session)}));
    assert!(inspect(&mut free)["sources"].as_array().unwrap().iter().all(|x| x["loaded"] == true));
}

/// `setup.disk_allocation` stores its path trimmed and cut to 200 characters, so that string is
/// what gets checked. With the working folder as the write root, `" /abs/outside"` read as given
/// would be `<cwd>/ /abs/outside` and pass, yet `/abs/outside` would be kept. The outside folder
/// is the working directory's parent, so this does not depend on `TMPDIR`. A space at character
/// 200 would be checked and then trimmed off again: `<pad>/link ` can sit inside the root while
/// `<pad>/link` is a symlink out of it. An empty path still clears the setting.
#[test]
fn the_record_folder_is_checked_as_it_is_stored() {
    let cwd = std::env::current_dir().unwrap();
    let outside = cwd.parent().expect("the working directory has a parent");
    let mut srv = demo_server(None, Some(&cwd));
    let spaced = format!(" {}", s(outside.join("rec")));
    refused(&mut srv, "setup.disk_allocation", json!({"path": spaced}), "outside the write root");
    refused(&mut srv, "setup.disk_allocation", json!({"track": "Kick", "path": spaced}), "outside the write root");
    ok(&mut srv, "setup.disk_allocation", json!({"path": "  rec  "}));
    ok(&mut srv, "setup.disk_allocation", json!({"path": ""}));
    ok(&mut srv, "setup.disk_allocation", json!({"path": "   "}));

    // Character 200 is a space, and more follows so the first trim leaves it. The cut used to
    // keep that space for the check and drop it when the same string was stored.
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // A folder of our own in the working folder: `create_dir` fails rather than reuse one that
        // is already there, so only what this run made is removed, and parallel runs don't meet.
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let own = format!("sc-record-{}-{nanos}", std::process::id());
        std::fs::create_dir(cwd.join(&own)).unwrap();
        struct RemoveDir(PathBuf);
        impl Drop for RemoveDir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = RemoveDir(cwd.join(&own));
        let tail = "/link";
        let pad = "d".repeat(199 - own.len() - 1 - tail.len());
        let rel = format!("{own}/{pad}{tail}");
        assert_eq!(rel.chars().count(), 199, "the stored path is 199 characters");
        let dir = cwd.join(&own).join(&pad);
        std::fs::create_dir(&dir).unwrap();
        symlink(outside, dir.join("link")).unwrap();
        let input = format!("{rel} x");
        assert_eq!(input.chars().nth(199), Some(' '), "character 200 is a space");
        refused(&mut srv, "setup.disk_allocation", json!({"path": input}), "outside the write root");
        let reported = ok(&mut srv, "setup.disk_allocation", json!({}));
        assert!(!reported.contains(&pad), "a refused record folder was stored: {reported}");
    }
}

#[test]
fn without_roots_nothing_is_confined() {
    let f = fixture("free");
    let mut srv = server(None, None);
    ok(&mut srv, "file.import_audio", json!({"path": s(f.outside.join("tone.wav"))}));
    ok(&mut srv, "file.bounce_mix", json!({"path": s(f.outside.join("free.wav")), "start": 0, "end": 4800}));
    assert!(f.outside.join("free.wav").is_file());
}

/// The first call after an autosave failed says so, whichever call it is.
#[test]
fn inspecting_reports_an_autosave_that_failed_since_the_last_call() {
    let base = std::env::temp_dir().join(format!("sc-autosave-failed-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    let blocked = base.join("Autosave");
    std::fs::write(&blocked, "").unwrap();
    let mut e = Engine::default();
    e.recovery.folder = Some(blocked);
    e.recovery.keeper = soundcraft_engine::recovery::Keeper::Commands;
    let mut h = Headless::new(e);
    let call = |h: &mut Headless, m: &str, p: Value| soundcraft_automation::Backend::call(h, m, p).unwrap();
    call(&mut h, "engine.execute", json!({"command": "track.new", "params": {}}));
    // (written in the background)
    let reported = (0..1000).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(10));
        call(&mut h, "session.inspect", json!({}))["autosave_error"].is_string()
    });
    assert!(reported);
    drop(h);
    let _ = std::fs::remove_dir_all(&base);
}
