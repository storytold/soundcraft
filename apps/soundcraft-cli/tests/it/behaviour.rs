//! How `soundcraft-cli` parses its arguments and reports results today, run as the real binary.
//! A change to the command line's behaviour updates them on purpose.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};

/// What one run of the binary produced.
struct Invoke {
    code: i32,
    stdout: String,
    stderr: String,
}

/// Runs the binary in `dir` with empty stdin and no control-port variable.
fn invoke(dir: &Path, args: &[&str]) -> Invoke {
    invoke_env(dir, args, None)
}

fn invoke_env(dir: &Path, args: &[&str], control_port: Option<&str>) -> Invoke {
    let mut cmd = Command::new(crate::common::soundcraft_cli_binary());
    // No settings folder: plain `mcp` serves the in-process engine whatever this machine's agent
    // settings and ArtCraft Launcher switch say.
    cmd.env("SOUNDCRAFT_NO_PREFS", "1").env("SOUNDCRAFT_CONFIG_DIR", "").env_remove("SOUNDCRAFT_CONTROL_PORT");
    if let Some(port) = control_port {
        cmd.env("SOUNDCRAFT_CONTROL_PORT", port);
    }
    let out = cmd.current_dir(dir).args(args).stdin(Stdio::null()).output().unwrap();
    Invoke { code: out.status.code().unwrap(), stdout: String::from_utf8(out.stdout).unwrap(), stderr: String::from_utf8(out.stderr).unwrap() }
}

/// A fresh directory holding `in.wav` (200 samples, 16-bit mono, 48 kHz) and `s.txt` (a one-command script).
fn sandbox(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sc-cli-behaviour-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut buf = AudioBuffer::new(48_000, 1, 200);
    for (i, d) in buf.channels[0].iter_mut().enumerate() {
        *d = i as f32 / 400.0;
    }
    let opts = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
    std::fs::write(dir.join("in.wav"), craft_audio::encode(&buf, &opts).unwrap()).unwrap();
    std::fs::write(dir.join("s.txt"), "track.new {}\n").unwrap();
    dir
}

/// Windows lets the test redirect every standard plugin location, including the folder beside
/// the executable. On Unix the hosts also search system-wide folders regardless of the environment.
#[cfg(windows)]
#[test]
fn run_and_script_reuse_unchanged_plugin_scans_across_processes() {
    use serde_json::json;
    use std::fs;
    use std::os::windows::ffi::OsStrExt;

    let dir = sandbox("scan-cache");
    let exe = dir.join("soundcraft-cli.exe");
    fs::copy(crate::common::soundcraft_cli_binary(), &exe).unwrap();
    fs::write(dir.join("scan.txt"), "engine.vst3_plugins\nengine.clap_plugins\n").unwrap();
    let scan = |args: &[&str], no_prefs: bool| {
        let result = Command::new(&exe)
            .current_dir(&dir)
            .env("SOUNDCRAFT_CONFIG_DIR", &dir)
            .env("SOUNDCRAFT_NO_PREFS", if no_prefs { "1" } else { "0" })
            .env("COMMONPROGRAMW6432", &dir)
            .env("COMMONPROGRAMFILES(X86)", &dir)
            .env("COMMONPROGRAMFILES", &dir)
            .env("LOCALAPPDATA", &dir)
            .env("VST3_PATH", std::env::join_paths([dir.join("test.vst3")]).unwrap())
            .env("CLAP_PATH", std::env::join_paths([dir.join("test.clap")]).unwrap())
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{args:?}: {}", String::from_utf8_lossy(&result.stderr));
        String::from_utf8(result.stdout).unwrap()
    };
    let cache = dir.join("cli-plugin-scan");
    for format in ["vst3", "clap"] {
        let path = dir.join(format!("test.{format}"));
        fs::write(&path, "not a plugin").unwrap();
    }
    scan(&["run", "--inspect"], false);
    assert!(!cache.exists(), "ordinary commands do not start discovery");
    let run = ["run", "--cmd", "engine.vst3_plugins", "--cmd", "engine.clap_plugins"];
    scan(&run, false);

    // A clean load refusal isn't cached. Seed the newly written caches with synthetic descriptors.
    // The files themselves cannot supply those names, so seeing them proves a cache hit.
    for format in ["vst3", "clap"] {
        let path = dir.join(format!("test.{format}"));
        let meta = fs::metadata(&path).unwrap();
        let modified = meta.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap();
        let file = cache.join(format!("{format}.json"));
        let mut saved: serde_json::Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let id = if format == "vst3" { "0123456789ABCDEF0123456789ABCDEF" } else { "test.plugin" };
        let mut plugin = json!({
            "id": format!("{format}:{id}"), "name": format!("remembered-{format}"), "vendor": "Test", "version": "1",
            "category": soundcraft_dsp::Category::Dynamics, "is_instrument": false, "path": path,
        });
        if format == "vst3" {
            plugin["class_id"] = json!(id);
            plugin["sub_categories"] = json!([]);
            plugin["sdk_version"] = json!("");
        } else {
            plugin["plugin_id"] = json!(id);
            plugin["features"] = json!([]);
            plugin["description"] = json!("");
        }
        saved["entries"] = json!([{
            "path": path.as_os_str().encode_wide().collect::<Vec<_>>(),
            "stamp": {"size": meta.len(), "modified_ns": modified.as_nanos()},
            "outcome": {"found": [plugin]}
        }]);
        fs::write(&file, saved.to_string()).unwrap();
    }
    assert!(!scan(&run, true).contains("remembered-"));
    for stdout in [scan(&["script", "scan.txt"], false), scan(&run, false)] {
        assert!(stdout.contains("remembered-vst3") && stdout.contains("remembered-clap"), "{stdout}");
    }
    fs::write(dir.join("test.vst3"), "changed").unwrap();
    let refreshed = scan(&["run", "--cmd", "engine.vst3_plugins", "--cmd", r#"engine.clap_plugins={"rescan":true}"#], false);
    assert!(!refreshed.contains("remembered-"), "changed and explicitly rescanned files must be read afresh: {refreshed}");
    assert!(!dir.join("plugin-scan").exists(), "leave the desktop cache alone");
    fs::remove_dir_all(dir).unwrap();
}

/// A plugin that crashes when it is added fails that one command, which says so, not the program.
#[test]
fn adding_a_plugin_that_crashes_is_an_error_that_names_it() {
    let dir = sandbox("crashing-plugin");
    let add = |plugin: &str| {
        let out = Command::new(crate::common::soundcraft_cli_binary())
            .current_dir(&dir)
            .env("SOUNDCRAFT_CONFIG_DIR", &dir)
            .env("SOUNDCRAFT_NO_PREFS", "0")
            // Windows: not this machine's own plugins as well.
            .env("COMMONPROGRAMFILES", &dir)
            .env("LOCALAPPDATA", &dir)
            .env("CLAP_PATH", crate::clap_fixture::fixture_dir())
            .env("PLUGIN_FIXTURE_CRASH", "1")
            .args(["run", "--cmd", &format!(r#"track.new={{"kind":"instrument","instrument":"{plugin}"}}"#)])
            .stdin(Stdio::null())
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8(out.stderr).unwrap())
    };
    let (code, said) = add("clap:org.soundcraft.test.synth");
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("org.soundcraft.test.synth") && said.contains("crashed") && !said.contains("unknown plugin"), "{said}");
    let (_, said) = add("clap:org.soundcraft.test.gain");
    assert!(said.contains("is not an instrument"), "one that works is described: {said}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The sample rate of the WAV `name` in `dir`.
fn rate_of(dir: &Path, name: &str) -> u32 {
    craft_audio::probe(&std::fs::read(dir.join(name)).unwrap(), None).unwrap().sample_rate
}

/// Bit depth of the WAV `name` in `dir`, as the probe reports the sample format.
fn format_of(dir: &Path, name: &str) -> String {
    format!("{:?}", craft_audio::probe(&std::fs::read(dir.join(name)).unwrap(), None).unwrap().sample_format)
}

/// Exit 1, nothing on stdout, and exactly `error: {message}` on stderr.
#[track_caller]
fn assert_fails(got: &Invoke, message: &str) {
    assert_eq!(got.code, 1, "stderr: {}", got.stderr);
    assert_eq!(got.stdout, "");
    assert_eq!(got.stderr, format!("error: {message}\n"));
}

/// Exit 0 with nothing on either stream.
#[track_caller]
fn assert_silent_success(got: &Invoke) {
    assert_eq!((got.code, got.stdout.as_str(), got.stderr.as_str()), (0, "", ""));
}

/// Exit 2, nothing on stdout, and a clap usage error starting with `error: {message}` on stderr.
#[track_caller]
fn assert_usage_error(got: &Invoke, message: &str) {
    assert_eq!(got.code, 2, "stderr: {}", got.stderr);
    assert_eq!(got.stdout, "");
    assert!(got.stderr.starts_with(&format!("error: {message}")), "{}", got.stderr);
}

/// The OS's message for a missing file: error 2 is `ENOENT` on Unix and `ERROR_FILE_NOT_FOUND` on Windows.
fn not_found() -> std::io::Error {
    std::io::Error::from_raw_os_error(2)
}

/// Exit 1 with the unreachable message for `port`. The reason is either the OS's refusal, whose text
/// differs by platform, or the client's connect timeout, which on Windows can expire before a
/// closed loopback port is refused.
#[track_caller]
fn assert_refused(got: &Invoke, port: u16) {
    assert_eq!((got.code, got.stdout.as_str()), (1, ""));
    let prefix = format!("error: cannot reach SoundCraft at 127.0.0.1:{port}: ");
    let reason = got.stderr.strip_prefix(&prefix).unwrap_or_else(|| panic!("{}", got.stderr));
    let refused = reason.contains(" (os error ") && reason.ends_with(")\n");
    assert!(refused || reason == "connection timed out\n", "{}", got.stderr);
}

// ---- logging ----

/// Warnings SoundCraft logs (a plugin that fails to load, a backup it can't write) go to standard
/// error. Without a logger they were dropped.
#[test]
fn logged_warnings_reach_standard_error() {
    let dir = sandbox("log");
    let first = invoke(&dir, &["run", "--save", "s.scraft"]);
    assert_eq!(first.code, 0, "{}", first.stderr);
    // A file where the backups folder should go: the next save that changes the session can't
    // back the old one up.
    std::fs::write(dir.join("Backups"), b"not a folder").unwrap();
    let again = invoke(&dir, &["run", "--in", "s.scraft", "--cmd", r#"track.new={"count":1}"#, "--save", "s.scraft", "--in-place"]);
    assert_eq!(again.code, 0, "{}", again.stderr);
    assert!(again.stderr.contains("warning: no backup of"), "{}", again.stderr);
    assert!(!again.stdout.contains("no backup"), "results only on standard output: {}", again.stdout);
    let _ = std::fs::remove_dir_all(&dir);
}

// ---- unknown flags ----

#[test]
fn unknown_flags_stop_the_work_before_it_starts() {
    let dir = sandbox("unknown-flag-reject");
    assert_usage_error(&invoke(&dir, &["convert", "in.wav", "out.wav", "--bogus"]), "unexpected argument '--bogus' found");
    assert_usage_error(&invoke(&dir, &["run", "--bogus", "--save", "s.scraft"]), "unexpected argument '--bogus' found");
    assert_usage_error(&invoke(&dir, &["script", "s.txt", "--bogus"]), "unexpected argument '--bogus' found");
    // A single-dash word is a flag too.
    assert_usage_error(&invoke(&dir, &["convert", "in.wav", "out.wav", "-x"]), "unexpected argument '-x' found");
    assert!(!dir.join("out.wav").exists() && !dir.join("s.scraft").exists());
}

#[test]
fn convert_flags_may_come_before_or_between_the_positionals() {
    let dir = sandbox("convert-order");
    let got = invoke(&dir, &["convert", "--rate", "44100", "in.wav", "a.wav"]);
    assert_eq!((got.code, got.stdout.as_str(), got.stderr.as_str()), (0, "wrote a.wav (1 ch, 44100 Hz, 0.00 s)\n", ""));
    let got = invoke(&dir, &["convert", "in.wav", "--rate", "44100", "b.wav"]);
    assert_eq!((got.code, got.stdout.as_str(), got.stderr.as_str()), (0, "wrote b.wav (1 ch, 44100 Hz, 0.00 s)\n", ""));
    assert_eq!((rate_of(&dir, "a.wav"), rate_of(&dir, "b.wav")), (44_100, 44_100));
}

// ---- value flags ----

#[test]
fn convert_value_flags_take_a_separate_or_inline_value() {
    let dir = sandbox("convert-values");
    assert_eq!(invoke(&dir, &["convert", "in.wav", "c.wav", "--rate", "44100"]).stdout, "wrote c.wav (1 ch, 44100 Hz, 0.00 s)\n");
    assert_eq!(invoke(&dir, &["convert", "in.wav", "d.wav", "--rate=44100"]).stdout, "wrote d.wav (1 ch, 44100 Hz, 0.00 s)\n");
    assert_eq!(rate_of(&dir, "c.wav"), 44_100);
    assert_eq!(rate_of(&dir, "d.wav"), 44_100);
    assert_eq!(invoke(&dir, &["convert", "in.wav", "e.wav", "--bit-depth", "16"]).code, 0);
    assert_eq!(invoke(&dir, &["convert", "in.wav", "f.wav", "--bit-depth=32f"]).code, 0);
    assert_eq!(format_of(&dir, "e.wav"), "Int16");
    assert_eq!(format_of(&dir, "f.wav"), "Float32");
    assert_eq!(invoke(&dir, &["convert", "in.wav", "h.wav", "--bit-depth", "32"]).code, 0);
    assert_eq!(format_of(&dir, "h.wav"), "Float32");
    assert_eq!(invoke(&dir, &["convert", "in.wav", "g.wav"]).code, 0);
    assert_eq!(format_of(&dir, "g.wav"), "Int24");
}

#[test]
fn convert_value_flag_without_a_value_or_with_a_bad_one_fails() {
    let dir = sandbox("convert-bad-values");
    assert_usage_error(&invoke(&dir, &["convert", "in.wav", "o.wav", "--rate"]), "a value is required for '--rate <HZ>' but none was supplied");
    assert_usage_error(&invoke(&dir, &["convert", "in.wav", "o.wav", "--bit-depth"]), "a value is required for '--bit-depth <16|24|32f>'");
    // A following flag is the next flag, not the value.
    assert_usage_error(&invoke(&dir, &["convert", "in.wav", "o.wav", "--rate", "--normalize"]), "a value is required for '--rate <HZ>'");
    assert_usage_error(&invoke(&dir, &["convert", "in.wav", "o.wav", "--normalize=1"]), "unexpected value '1' for '--normalize' found");
    assert!(!dir.join("o.wav").exists());
}

#[test]
fn repeated_flags_are_usage_errors_in_either_spelling() {
    let dir = sandbox("repeat");
    for args in [
        &["convert", "in.wav", "a.wav", "--rate", "44100", "--rate", "22050"][..],
        &["convert", "in.wav", "a.wav", "--rate=22050", "--rate", "44100"],
        &["convert", "in.wav", "a.wav", "--bit-depth", "16", "--bit-depth", "24"],
        &["convert", "in.wav", "a.wav", "--normalize", "--normalize"],
        &["run", "--save", "a.scraft", "--save", "b.scraft"],
        &["run", "--demo", "--demo"],
        &["run", "--demo", "--sample"],
        &["script", "s.txt", "--keep-going", "--keep-going"],
        &["app", "--port", "1", "--port", "2", "x"],
        &["mcp", "--demo", "--demo"],
    ] {
        let got = invoke(&dir, args);
        assert_usage_error(&got, "the argument '--");
        assert_eq!(got.code, 2, "{args:?}");
    }
    assert!(!dir.join("a.wav").exists() && !dir.join("a.scraft").exists());
}

#[test]
fn convert_input_and_output_errors() {
    let dir = sandbox("convert-io");
    assert_fails(&invoke(&dir, &["convert", "nope.wav", "o.wav"]), &format!("nope.wav: {}", not_found()));
    assert_fails(
        &invoke(&dir, &["convert", "in.wav", "o.xyz"]),
        "o.xyz: cannot write `.xyz` files (supported: wav, wave, bwf, aif, aiff, aifc, flac)",
    );
}

#[test]
fn run_value_flags_take_a_separate_or_inline_value() {
    let dir = sandbox("run-values");
    let tracks = "track.new: {\"tracks\":[1]}\n";
    assert_eq!(invoke(&dir, &["run", "--cmd", "track.new"]).stdout, tracks);
    assert_eq!(invoke(&dir, &["run", "--cmd=track.new"]).stdout, tracks);
    let save = invoke(&dir, &["run", "--save", "s1.scraft"]);
    assert_eq!((save.code, save.stdout.as_str()), (0, "{\"audio_files_written\":0,\"path\":\"s1.scraft\"}\n"));
    let save = invoke(&dir, &["run", "--save=s2.scraft"]);
    assert_eq!((save.code, save.stdout.as_str()), (0, "{\"audio_files_written\":0,\"path\":\"s2.scraft\"}\n"));
    assert!(dir.join("s1.scraft").exists() && dir.join("s2.scraft").exists());
    // --in in both spellings loads the saved session.
    for args in [["run", "--in", "s1.scraft", "--inspect"], ["run", "--in=s1.scraft", "--inspect", ""]] {
        let args: Vec<&str> = args.into_iter().filter(|a| !a.is_empty()).collect();
        let got = invoke(&dir, &args);
        assert_eq!(got.code, 0, "{args:?}: {}", got.stderr);
        assert!(got.stdout.contains("\"dirty\": false"), "{args:?}: {}", got.stdout);
    }
    // --bounce with --start/--end in both spellings.
    let spaced = invoke(&dir, &["run", "--demo", "--bounce", "b1.wav", "--start", "0", "--end", "0.1"]);
    assert_eq!(spaced.code, 0, "{}", spaced.stderr);
    assert!(spaced.stdout.contains("\"path\":\"b1.wav\"") && spaced.stdout.contains("\"seconds\":0.1"), "{}", spaced.stdout);
    let inline = invoke(&dir, &["run", "--demo", "--bounce=b2.wav", "--start=0", "--end=0.1"]);
    assert_eq!(inline.code, 0, "{}", inline.stderr);
    assert!(inline.stdout.contains("\"path\":\"b2.wav\"") && inline.stdout.contains("\"seconds\":0.1"), "{}", inline.stdout);
    assert!(dir.join("b1.wav").exists() && dir.join("b2.wav").exists());
}

#[test]
fn bounce_output_is_only_replaced_with_explicit_permission() {
    let dir = sandbox("bounce-replace");
    let path = dir.join("Mix.wav");
    std::fs::write(&path, b"previous mix").unwrap();
    let mut args = vec!["run", "--demo", "--bounce", "Mix.wav", "--start", "0", "--end", "0.1"];
    let refused = invoke(&dir, &args);
    assert_ne!(refused.code, 0, "{}", refused.stdout);
    assert_eq!(std::fs::read(&path).unwrap(), b"previous mix");
    args.push("--replace");
    let replaced = invoke(&dir, &args);
    assert_eq!(replaced.code, 0, "{}", replaced.stderr);
    assert!(replaced.stdout.contains(r#""path":"Mix.wav""#), "{}", replaced.stdout);
    assert_ne!(std::fs::read(&path).unwrap(), b"previous mix");
    assert_usage_error(&invoke(&dir, &["run", "--replace"]), "the following required arguments were not provided:\n  --bounce <OUT>");
}

#[test]
fn a_saved_template_starts_a_new_session_headless() {
    let dir = sandbox("template");
    let saved = invoke(&dir, &["run", "--demo", "--cmd", r#"session.save_template={"path":"band.scraft"}"#]);
    assert_eq!(saved.code, 0, "{}", saved.stderr);
    let inspect = |args: &[&str]| -> serde_json::Value {
        let got = invoke(&dir, args);
        assert_eq!(got.code, 0, "{args:?}: {}", got.stderr);
        // The last line is the session; the lines before it are the commands' results.
        serde_json::from_str(got.stdout.lines().last().unwrap()).unwrap()
    };
    let demo = inspect(&["run", "--demo", "--inspect", "--compact"]);
    let new = inspect(&["run", "--cmd", r#"session.new={"template":"band.scraft","name":"Song B"}"#, "--inspect", "--compact"]);
    let names = |s: &serde_json::Value| s["tracks"].as_array().unwrap().iter().map(|t| t["name"].clone()).collect::<Vec<_>>();
    assert_eq!(names(&new), names(&demo), "the template's tracks");
    assert!(new["tracks"].as_array().unwrap().iter().all(|t| t["clips"].as_array().unwrap().is_empty()), "no clips");
    assert_eq!(new["name"], "Song B");
    assert!(new["path"].is_null(), "not saved anywhere yet");
    // A missing template fails the run.
    let missing = invoke(&dir, &["run", "--cmd", r#"session.new={"template":"gone.scraft"}"#]);
    assert_eq!(missing.code, 1);
    assert!(missing.stderr.contains("cannot use the template"), "{}", missing.stderr);
}

#[test]
fn a_damaged_import_with_a_multiline_name_prints_one_warning() {
    let dir = sandbox("damage-warning");
    let name = "priseé\u{2028}suite\u{2029}.flac";
    let mut buf = AudioBuffer::new(48_000, 1, 48_000);
    for (i, sample) in buf.channels[0].iter_mut().enumerate() {
        *sample = (i as f32 * 0.05).sin() * 0.25;
    }
    let mut bytes = craft_audio::encode(&buf, &EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
    let mid = bytes.len() / 2;
    bytes[mid] ^= 0xFF;
    std::fs::write(dir.join(name), bytes).unwrap();
    let params = serde_json::json!({"path": name});
    std::fs::write(dir.join("import.txt"), format!("file.import_audio {params}\n")).unwrap();
    for got in [invoke(&dir, &["run", "--cmd", &format!("file.import_audio={params}")]), invoke(&dir, &["script", "import.txt"])] {
        assert_eq!(got.code, 0, "{}", got.stderr);
        assert_eq!(got.stderr.lines().count(), 1, "{:?}", got.stderr);
        assert!(got.stderr.starts_with(r"warning: priseé\u{2028}suite\u{2029}.flac: damaged"), "{:?}", got.stderr);
        let result: serde_json::Value = serde_json::from_str(got.stdout.strip_prefix("file.import_audio: ").unwrap()).unwrap();
        assert!(result["imported"][0]["warning"].as_str().unwrap().starts_with(name), "{result}");
    }
}

/// Opened by a relative path or by its bare name while its audio is away, and saved into another folder, a session still
/// names the file it had, so it finds it once it is back.
#[test]
fn a_session_saved_elsewhere_finds_audio_that_was_missing_then() {
    let dir = sandbox("save-elsewhere");
    let import = r#"file.import_audio={"path":"in.wav"}"#;
    let ok = |folder: &str, args: &[&str]| {
        let got = invoke(&dir.join(folder), args);
        assert_eq!(got.code, 0, "{args:?}: {}", got.stderr);
        got
    };
    ok("", &["run", "--cmd", "track.new", "--cmd", import, "--save", "a/s.scraft"]);
    let (audio, away) = (dir.join("a/Audio Files"), dir.join("away"));
    for (folder, old, new) in [("", "a/s.scraft", "b/s.scraft"), ("a", "s.scraft", "../c/s.scraft")] {
        std::fs::rename(&audio, &away).unwrap();
        assert!(ok(folder, &["run", "--in", old, "--save", new]).stderr.contains("missing"));
        std::fs::rename(&away, &audio).unwrap();
        assert_eq!(ok(folder, &["run", "--in", new, "--inspect"]).stderr, "", "{new}");
    }
}

#[test]
fn run_imports_a_midi_file_and_bounces_audible_wav() {
    let dir = sandbox("midi-wav");
    // Original format-0 Standard MIDI fixture (see ATTRIBUTION.md): one quarter-note middle C.
    let midi = b"MThd\0\0\0\x06\0\0\0\x01\x01\xe0MTrk\0\0\0\x0d\0\x90\x3c\x64\x83\x60\x80\x3c\0\0\xff\x2f\0";
    std::fs::write(dir.join("song.mid"), midi).unwrap();

    // Run the command-file recipe from docs/cli.md without shell-specific JSON quoting.
    std::fs::write(dir.join("render-midi.txt"), r#"file.import_midi {"path":"song.mid"}"#).unwrap();
    let got = invoke(&dir, &["script", "render-midi.txt", "--bounce", "song.wav"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    let wav = std::fs::read(dir.join("song.wav")).unwrap();
    assert!(wav.starts_with(b"RIFF") && wav.get(8..12) == Some(&b"WAVE"[..]));
    let (info, audio) = craft_audio::decode(&wav, None).unwrap();
    let rate = usize::try_from(info.sample_rate).unwrap();
    let note_end = rate / 2; // A quarter note at the default 120 BPM lasts half a second.
    assert_eq!(audio.frames(), note_end, "the default bounce ends at the last note");
    // Stay above a dither-only signal while allowing changes to the default synth patch.
    let audible = |sample: &f32| sample.is_finite() && sample.abs() > 0.001;
    assert!(audio.channels.iter().flatten().any(audible), "the imported note rendered silence");

    let import = r#"file.import_midi={"path":"song.mid"}"#;
    let got = invoke(&dir, &["run", "--cmd", import, "--bounce", "with-tail.wav", "--start", "0", "--end", "1"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    let wav = std::fs::read(dir.join("with-tail.wav")).unwrap();
    let (tail_info, tail_audio) = craft_audio::decode(&wav, None).unwrap();
    assert_eq!(tail_info.sample_rate, info.sample_rate);
    assert_eq!(tail_audio.frames(), rate, "the explicit bounce lasts one second");
    // Check 15–70 ms after note-off, within the default synth's 300 ms release.
    let release = note_end + rate * 15 / 1000..note_end + rate * 70 / 1000;
    assert!(tail_audio.channels.iter().flat_map(|channel| &channel[release.clone()]).any(audible), "the synth release rendered silence");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_cmd_repeats_and_runs_every_occurrence_in_order() {
    let dir = sandbox("run-repeat");
    assert_eq!(invoke(&dir, &["run", "--cmd", "track.new", "--cmd=track.new"]).stdout, "track.new: {\"tracks\":[1]}\ntrack.new: {\"tracks\":[2]}\n");
}

#[test]
fn negative_times_are_values_but_other_dash_words_are_not() {
    let dir = sandbox("negative-time");
    // The engine counts a position before 0, so the bounce starts a second ahead of the session.
    for (path, args) in [("spaced.wav", &["--start", "-1"][..]), ("inline.wav", &["--start=-1"][..])] {
        let mut full = vec!["run", "--demo", "--end", "0.1", "--bounce", path];
        full.extend(args);
        let got = invoke(&dir, &full);
        assert_eq!(got.code, 0, "{}", got.stderr);
        assert!(got.stdout.contains("\"seconds\":1.1"), "{}", got.stdout);
    }
    assert_usage_error(&invoke(&dir, &["run", "--bounce", "-x.wav"]), "unexpected argument '-x' found");
    assert_usage_error(&invoke(&dir, &["run", "--cmd", "-x"]), "unexpected argument '-x' found");
}

#[test]
fn script_runs_lines_and_takes_options_before_or_after_the_file() {
    let dir = sandbox("script");
    let got = invoke(&dir, &["script", "s.txt"]);
    assert_eq!((got.code, got.stdout.as_str(), got.stderr.as_str()), (0, "track.new: {\"tracks\":[1]}\n", ""));
    let got = invoke(&dir, &["script", "s.txt", "--save", "sv.scraft"]);
    assert_eq!(got.stdout, "track.new: {\"tracks\":[1]}\n{\"audio_files_written\":0,\"path\":\"sv.scraft\"}\n");
    assert!(dir.join("sv.scraft").exists());
    assert_eq!(invoke(&dir, &["script", "s.txt", "--keep-going"]).stdout, "track.new: {\"tracks\":[1]}\n");
    assert_eq!(invoke(&dir, &["script", "--keep-going", "s.txt"]).stdout, "track.new: {\"tracks\":[1]}\n");
    assert_fails(&invoke(&dir, &["script", "nope.txt"]), &format!("nope.txt: {}", not_found()));
    assert_fails(&invoke(&dir, &["script", "s.txt", "--in=nope.scraft"]), &format!("nope.scraft: {}", not_found()));
}

#[test]
fn script_line_errors_stop_unless_keep_going() {
    let dir = sandbox("script-errors");
    std::fs::write(dir.join("bad.txt"), "nosuch.cmd {}\ntrack.new {}\n").unwrap();
    std::fs::write(dir.join("badjson.txt"), "track.new {x\n").unwrap();
    // Kept-going line errors stay bare; a final error summary supplies the failing status.
    let stop = invoke(&dir, &["script", "bad.txt"]);
    assert_eq!((stop.code, stop.stdout.as_str()), (1, ""));
    assert_eq!(stop.stderr, "error: bad.txt:1: nosuch.cmd: unknown command `nosuch.cmd`\n");
    let keep = invoke(&dir, &["script", "bad.txt", "--keep-going"]);
    assert_eq!((keep.code, keep.stdout.as_str()), (1, "track.new: {\"tracks\":[1]}\n"));
    assert_eq!(keep.stderr, "bad.txt:1: nosuch.cmd: unknown command `nosuch.cmd`\nerror: script finished with command errors\n");
    assert_fails(&invoke(&dir, &["script", "badjson.txt"]), "badjson.txt:1: bad JSON: key must be a string at line 1 column 2");
}

#[test]
fn info_prints_json_for_audio_and_fails_for_missing_files() {
    let dir = sandbox("info");
    let got = invoke(&dir, &["info", "in.wav"]);
    assert_eq!((got.code, got.stderr.as_str()), (0, ""));
    assert!(
        got.stdout.contains("\"channels\": 1")
            && got.stdout.contains("\"sample_rate\": 48000")
            && got.stdout.contains("\"sample_format\": \"Int16\""),
        "{}",
        got.stdout
    );
    assert_fails(&invoke(&dir, &["info", "nope.wav"]), &format!("nope.wav: {}", not_found()));
}

/// The extension decides a session in any case, as the desktop app's `open_path` does.
#[test]
fn info_reads_a_session_whatever_the_extension_case() {
    let dir = sandbox("info-session-case");
    assert_eq!(invoke(&dir, &["run", "--demo", "--save", "S.SCRAFT"]).code, 0);
    let got = invoke(&dir, &["info", "S.SCRAFT"]);
    assert_eq!((got.code, got.stderr.as_str()), (0, ""));
    assert!(got.stdout.starts_with("SESSION NAME:"), "{}", got.stdout);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn info_compact_is_the_same_json_on_one_line() {
    let dir = sandbox("info-compact");
    let (pretty, compact) = (invoke(&dir, &["info", "in.wav"]), invoke(&dir, &["info", "in.wav", "--compact"]));
    assert_eq!((compact.code, compact.stderr.as_str()), (0, ""));
    assert_eq!(compact.stdout.trim_end().lines().count(), 1, "{}", compact.stdout);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&pretty.stdout).unwrap(),
        serde_json::from_str::<serde_json::Value>(&compact.stdout).unwrap()
    );
}

#[test]
fn parity_writes_a_report_with_write_in_both_spellings() {
    let dir = sandbox("parity");
    let stdout_report = invoke(&dir, &["parity"]);
    assert_eq!(stdout_report.code, 0);
    assert!(stdout_report.stdout.starts_with("# Parity report\n"), "{}", stdout_report.stdout);
    for (flag, name) in [(vec!["--write", "p1.md"], "p1.md"), (vec!["--write=p2.md"], "p2.md")] {
        let mut args = vec!["parity"];
        args.extend(flag);
        let got = invoke(&dir, &args);
        assert_eq!(got.code, 0, "{}", got.stderr);
        assert!(got.stdout.starts_with(&format!("wrote {name}: ")), "{}", got.stdout);
        assert!(std::fs::read_to_string(dir.join(name)).unwrap().starts_with("# Parity report\n"));
    }
    assert_usage_error(&invoke(&dir, &["parity", "--write"]), "a value is required for '--write <PATH>' but none was supplied");
}

// ---- outputs that replace an input ----

/// `in.wav`, `s.txt` and a saved session `s.scraft`.
fn sandbox_with_session(tag: &str) -> PathBuf {
    let dir = sandbox(tag);
    assert_eq!(invoke(&dir, &["run", "--save", "s.scraft"]).code, 0);
    dir
}

#[test]
fn an_output_that_is_an_input_is_refused_before_any_work() {
    let dir = sandbox_with_session("out-is-in");
    std::fs::hard_link(dir.join("in.wav"), dir.join("hard.wav")).unwrap();
    let (wav, session, script) =
        (std::fs::read(dir.join("in.wav")).unwrap(), std::fs::read(dir.join("s.scraft")).unwrap(), std::fs::read(dir.join("s.txt")).unwrap());
    let in_wav = dir.join("in.wav");
    let absolute = in_wav.to_str().unwrap();
    for out in ["in.wav", "./in.wav", "../{}/in.wav", absolute, "hard.wav"] {
        let out = out.replace("{}", dir.file_name().unwrap().to_str().unwrap());
        let got = invoke(&dir, &["convert", "in.wav", &out, "--rate", "44100"]);
        assert_usage_error(&got, &format!("<OUT> {out} is the <IN> file, which it would replace: choose another file, or pass --in-place"));
    }
    // Nothing ran: no --cmd result, no bounce, no save.
    let refused: &[(&[&str], &str)] = &[
        (&["run", "--in", "s.scraft", "--cmd", "track.new", "--save", "s.scraft"], "--save s.scraft is the --in session"),
        (&["run", "--in=./s.scraft", "--cmd", "track.new", "--bounce", "s.scraft"], "--bounce s.scraft is the --in session"),
        // --in-place lets only --save replace the session.
        (
            &["run", "--in", "s.scraft", "--in-place", "--cmd", "track.new", "--bounce", "./s.scraft"],
            "--bounce ./s.scraft is the --in session, which it would replace with audio: choose another file",
        ),
        (&["script", "s.txt", "--in", "s.scraft", "--in-place", "--bounce", "s.scraft"], "--bounce s.scraft is the --in session"),
        (&["script", "s.txt", "--in", "s.scraft", "--save", "./s.scraft"], "--save ./s.scraft is the --in session"),
        (&["script", "s.txt", "--save", "./s.txt"], "--save ./s.txt is the script file, which it would replace: choose another file"),
        (&["script", "s.txt", "--in", "s.scraft", "--in-place", "--bounce", "s.txt"], "--bounce s.txt is the script file"),
        (&["run", "--demo", "--cmd", "track.new", "--bounce", "b.wav", "--save", "./b.wav"], "--bounce and --save both name ./b.wav"),
    ];
    for (args, message) in refused {
        let got = invoke(&dir, args);
        assert_usage_error(&got, message);
        assert!(got.stderr.contains("\nUsage: soundcraft-cli "), "{}", got.stderr);
    }
    assert_eq!(std::fs::read(dir.join("in.wav")).unwrap(), wav);
    assert_eq!(std::fs::read(dir.join("s.scraft")).unwrap(), session);
    assert_eq!(std::fs::read(dir.join("s.txt")).unwrap(), script);
    assert!(!dir.join("b.wav").exists());
    assert_usage_error(
        &invoke(&dir, &["run", "--in-place", "--save", "s.scraft"]),
        "the following required arguments were not provided:\n  --in <S.scraft>",
    );
}

/// Writing over another hard link would replace that name only and leave the input as it was.
#[test]
fn an_in_place_output_that_is_another_hard_link_to_the_input_is_refused() {
    let dir = sandbox_with_session("in-place-hard-link");
    std::fs::hard_link(dir.join("in.wav"), dir.join("hard.wav")).unwrap();
    std::fs::hard_link(dir.join("s.scraft"), dir.join("hard.scraft")).unwrap();
    let (wav, session) = (std::fs::read(dir.join("in.wav")).unwrap(), std::fs::read(dir.join("s.scraft")).unwrap());
    assert_usage_error(
        &invoke(&dir, &["convert", "in.wav", "hard.wav", "--rate", "44100", "--in-place"]),
        "<OUT> hard.wav is another hard link to the <IN> file",
    );
    for save in ["hard.scraft", "hard"] {
        assert_usage_error(
            &invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new", "--save", save, "--in-place"]),
            "--save hard.scraft is another hard link to the --in session",
        );
    }
    // The input's file name in another folder is another name too.
    std::fs::create_dir(dir.join("sub")).unwrap();
    std::fs::hard_link(dir.join("s.scraft"), dir.join("sub/s.scraft")).unwrap();
    assert_usage_error(
        &invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new", "--save", "sub/s.scraft", "--in-place"]),
        "--save sub/s.scraft is another hard link to the --in session",
    );
    assert_eq!(std::fs::read(dir.join("in.wav")).unwrap(), wav);
    assert_eq!(std::fs::read(dir.join("s.scraft")).unwrap(), session);
    // The input's own name is still replaced, though the file has a second one.
    let got = invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new", "--save", "./s.scraft", "--in-place"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    assert_ne!(std::fs::read(dir.join("s.scraft")).unwrap(), session);
}

/// `--save s` writes `s.scraft`, so that is the file that may not be the session.
#[test]
fn a_save_without_its_extension_is_refused_too_when_it_would_replace_the_session() {
    let dir = sandbox_with_session("out-is-in-short");
    let session = std::fs::read(dir.join("s.scraft")).unwrap();
    for (args, out) in [
        (&["run", "--in", "s.scraft", "--cmd", "track.new", "--save", "s"][..], "s.scraft"),
        (&["script", "s.txt", "--in", "./s.scraft", "--save", "./s"], "./s.scraft"),
    ] {
        assert_usage_error(&invoke(&dir, args), &format!("--save {out} is the --in session"));
    }
    assert_eq!(std::fs::read(dir.join("s.scraft")).unwrap(), session);
}

/// The bounce makes a file `mix`, and then `--save mix` would write that one instead of `mix.scraft`.
#[test]
fn a_bounce_and_a_save_with_the_same_name_are_refused_without_an_extension_too() {
    let dir = sandbox_with_session("one-name-for-both");
    for (args, name) in [
        (&["run", "--demo", "--cmd", "track.new", "--bounce", "mix", "--save", "./mix"][..], "./mix"),
        (&["script", "s.txt", "--bounce", "mix.scraft", "--save", "mix"], "mix.scraft"),
    ] {
        assert_usage_error(&invoke(&dir, args), &format!("--bounce and --save both name {name}"));
    }
    assert!(!dir.join("mix").exists() && !dir.join("mix.scraft").exists());
}

/// A save to `out` stages `out.scraft.tmp` and removes what has that name first.
#[test]
fn a_file_at_the_staging_name_of_a_save_is_not_deleted() {
    let dir = sandbox_with_session("staging-name");
    let staging = dir.join("out.scraft.tmp");
    std::fs::copy(dir.join("s.txt"), &staging).unwrap();
    let bytes = std::fs::read(&staging).unwrap();
    for (args, file) in [
        (&["script", "out.scraft.tmp", "--save", "out"][..], "script file"),
        (&["run", "--in", "out.scraft.tmp", "--save", "out.scraft"], "--in session"),
        (&["run", "--demo", "--bounce", "out.scraft.tmp", "--replace", "--save", "out.scraft"], "--bounce file"),
    ] {
        assert_usage_error(&invoke(&dir, args), &format!("the {file} out.scraft.tmp has the name --save stages the session under"));
    }
    assert_eq!(std::fs::read(&staging).unwrap(), bytes);
    assert!(!dir.join("out.scraft").exists());
    // A leftover no argument names doesn't stop the save.
    let got = invoke(&dir, &["script", "s.txt", "--save", "out"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    assert!(dir.join("out.scraft").is_file());
}

#[cfg(unix)]
#[test]
fn an_output_linked_to_the_input_is_refused() {
    let dir = sandbox_with_session("out-is-in-link");
    std::os::unix::fs::symlink("in.wav", dir.join("link.wav")).unwrap();
    std::os::unix::fs::symlink(".", dir.join("here")).unwrap();
    assert_usage_error(&invoke(&dir, &["convert", "in.wav", "link.wav"]), "<OUT> link.wav is the <IN> file");
    assert_usage_error(&invoke(&dir, &["run", "--in", "s.scraft", "--save", "here/s.scraft"]), "--save here/s.scraft is the --in session");
    // Two outputs that don't exist yet, one through a linked folder.
    assert_usage_error(&invoke(&dir, &["run", "--bounce", "here/b.wav", "--save", "b.wav"]), "--bounce and --save both name b.wav");
    assert_eq!(rate_of(&dir, "in.wav"), 48_000);
}

#[test]
fn in_place_replaces_the_input_and_other_files_are_still_replaced() {
    let dir = sandbox_with_session("in-place");
    let got = invoke(&dir, &["convert", "in.wav", "./in.wav", "--rate", "44100", "--in-place"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    assert_eq!(rate_of(&dir, "in.wav"), 44_100);
    let got = invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new", "--save", "s.scraft", "--in-place"]);
    assert_eq!(got.stdout, "track.new: {\"tracks\":[1]}\n{\"audio_files_written\":0,\"path\":\"s.scraft\"}\n", "{}", got.stderr);
    // The saved session holds that track, so the next one is the second.
    assert_eq!(invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new"]).stdout, "track.new: {\"tracks\":[2]}\n");
    // An existing file that is no input is replaced without --in-place.
    for rate in ["32000", "22050"] {
        let got = invoke(&dir, &["convert", "in.wav", "o.wav", "--rate", rate]);
        assert_eq!(got.code, 0, "{}", got.stderr);
    }
    assert_eq!(rate_of(&dir, "o.wav"), 22_050);
    // other.scraft gets the script's track, then is replaced by s.scraft as it is.
    let next_track = |session: &str| invoke(&dir, &["run", "--in", session, "--cmd", "track.new"]).stdout;
    let got = invoke(&dir, &["script", "s.txt", "--in", "s.scraft", "--save", "other.scraft"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    assert_eq!(next_track("other.scraft"), "track.new: {\"tracks\":[3]}\n");
    let got = invoke(&dir, &["run", "--in", "s.scraft", "--save", "other.scraft"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    assert_eq!(next_track("other.scraft"), "track.new: {\"tracks\":[2]}\n");
}

/// The input's own name is known by its path, even in a folder that can be written but not listed.
#[cfg(unix)]
#[test]
fn an_in_place_output_in_an_unreadable_folder_is_still_the_input() {
    use std::os::unix::fs::PermissionsExt;
    let dir = sandbox("in-place-unreadable");
    let private = dir.join("private");
    std::fs::create_dir(&private).unwrap();
    std::fs::rename(dir.join("in.wav"), private.join("in.wav")).unwrap();
    std::fs::hard_link(private.join("in.wav"), dir.join("hard.wav")).unwrap();
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o300)).unwrap();
    let got = invoke(&dir, &["convert", "private/in.wav", "private/in.wav", "--rate", "44100", "--in-place"]);
    std::fs::set_permissions(&private, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(got.code, 0, "{}", got.stderr);
    assert_eq!(rate_of(&dir, "private/in.wav"), 44_100);
}

/// A write that fails leaves the input as it was: the new bytes go to a new file first.
#[cfg(unix)]
#[test]
fn failed_in_place_convert_keeps_the_input() {
    use std::os::unix::fs::PermissionsExt;
    let dir = sandbox("in-place-fails");
    let before = std::fs::read(dir.join("in.wav")).unwrap();
    let files = || std::fs::read_dir(&dir).unwrap().count();
    let count = files();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    let can_create = std::fs::File::create(dir.join("probe")).is_ok();
    if !can_create {
        let got = invoke(&dir, &["convert", "in.wav", "in.wav", "--rate", "44100", "--in-place"]);
        assert_eq!(got.code, 1, "{}", got.stderr);
        assert_eq!(std::fs::read(dir.join("in.wav")).unwrap(), before);
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(files(), count + usize::from(can_create), "no half-written file stays behind");
}

/// An in-place output that is a link to the input replaces the input, and the link stays a link.
#[cfg(unix)]
#[test]
fn in_place_through_a_link_replaces_the_linked_input() {
    let dir = sandbox_with_session("in-place-link");
    std::os::unix::fs::symlink("in.wav", dir.join("link.wav")).unwrap();
    std::os::unix::fs::symlink("s.scraft", dir.join("link.scraft")).unwrap();
    let got = invoke(&dir, &["convert", "in.wav", "link.wav", "--rate", "44100", "--in-place"]);
    assert_eq!(got.stdout, "wrote link.wav (1 ch, 44100 Hz, 0.00 s)\n", "{}", got.stderr);
    assert_eq!(rate_of(&dir, "in.wav"), 44_100);
    let got = invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new", "--save", "link.scraft", "--in-place"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    // s.scraft holds that track, so the next one is the second. The save adds the extension that is left out here.
    let got = invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new", "--save", "link", "--in-place"]);
    assert_eq!(got.stdout.lines().next(), Some("track.new: {\"tracks\":[2]}"), "{}", got.stderr);
    assert_eq!(invoke(&dir, &["run", "--in", "s.scraft", "--cmd", "track.new"]).stdout, "track.new: {\"tracks\":[3]}\n");
    // The save is staged beside s.scraft, not beside the link.
    std::fs::copy(dir.join("s.txt"), dir.join("s.scraft.tmp")).unwrap();
    let got = invoke(&dir, &["script", "s.scraft.tmp", "--in", "s.scraft", "--save", "link.scraft", "--in-place"]);
    assert_usage_error(&got, "the script file s.scraft.tmp has the name --save stages the session under");
    assert!(dir.join("s.scraft.tmp").is_file());
    for link in ["link.wav", "link.scraft"] {
        assert!(dir.join(link).symlink_metadata().unwrap().file_type().is_symlink(), "{link}");
    }
}

// ---- app ----

#[test]
fn app_port_comes_from_the_flag_then_the_environment() {
    let dir = sandbox("app-env");
    assert_refused(&invoke_env(&dir, &["app", "session.inspect"], Some("1")), 1);
    assert_refused(&invoke_env(&dir, &["app", "--port", "2", "session.inspect"], Some("1")), 2);
    // The flag wins before the variable is read, so a bad one doesn't matter.
    assert_refused(&invoke_env(&dir, &["app", "--port", "2", "session.inspect"], Some("abc")), 2);
}

#[test]
fn app_takes_an_empty_port_variable_as_unset() {
    if std::net::TcpStream::connect("127.0.0.1:7979").is_ok() {
        eprintln!("skipped: something listens on 127.0.0.1:7979, the default port");
        return;
    }
    let dir = sandbox("app-env-empty");
    for empty in ["", "  "] {
        assert_refused(&invoke_env(&dir, &["app", "session.inspect"], Some(empty)), 7979);
    }
}

#[test]
fn a_bad_port_variable_is_a_usage_error_naming_it() {
    let dir = sandbox("app-env-bad");
    for bad in ["abc", "70000", ":80"] {
        assert_usage_error(
            &invoke_env(&dir, &["app", "session.inspect"], Some(bad)),
            &format!("invalid value '{bad}' for 'SOUNDCRAFT_CONTROL_PORT': expected a port, 0-65535, or host:port"),
        );
    }
}

#[test]
fn app_help_names_the_port_variable() {
    let got = invoke(&sandbox("app-help"), &["app", "--help"]);
    assert_eq!(got.code, 0, "{}", got.stderr);
    assert!(got.stdout.contains("[env: SOUNDCRAFT_CONTROL_PORT=]\n          [default: 7979]\n"), "{}", got.stdout);
}

// ---- mcp ----

#[test]
fn mcp_accepts_its_flags_in_both_spellings_and_exits_cleanly_on_empty_stdin() {
    let dir = sandbox("mcp-ok");
    for args in [vec!["mcp"], vec!["mcp", "--demo"], vec!["mcp", "--headless"], vec!["mcp", "--when-closed", "error"]] {
        assert_silent_success(&invoke(&dir, &args));
    }
    // `--connect` still works for one release and says so on stderr.
    for args in [vec!["mcp", "--connect", "1"], vec!["mcp", "--connect=1"]] {
        let got = invoke(&dir, &args);
        assert_eq!((got.code, got.stdout.as_str()), (0, ""));
        assert!(got.stderr.contains("--connect is deprecated"), "{}", got.stderr);
    }
    // A root prints the confinement line to stderr (never stdout).
    for args in [&["mcp", "--automation-read-root", "."][..], &["mcp", "--automation-read-root=."][..]] {
        let got = invoke(&dir, args);
        assert_eq!((got.code, got.stdout.as_str()), (0, ""));
        assert!(got.stderr.starts_with("soundcraft-cli: files confined: read ") && got.stderr.ends_with("; write none\n"), "{}", got.stderr);
    }
    // A repeated write-root flag is accepted in either spelling.
    let twice = invoke(&dir, &["mcp", "--automation-write-root=.", "--automation-write-root", "."]);
    assert_eq!(twice.code, 0);
    assert!(
        twice.stderr.starts_with("soundcraft-cli: files confined: read none; write ") && !twice.stderr.contains("; write none"),
        "{}",
        twice.stderr
    );
}

#[test]
fn mcp_demo_with_connect_is_a_usage_error() {
    let dir = sandbox("mcp-demo-connect");
    assert_usage_error(&invoke(&dir, &["mcp", "--demo", "--connect", "1"]), "the argument '--demo' cannot be used with '--connect <PORT>'");
}

#[test]
fn mcp_roots_with_connect_are_a_usage_error() {
    let dir = sandbox("mcp-roots-connect");
    // Refused before any folder is opened, so a missing one isn't reported.
    assert_usage_error(
        &invoke(&dir, &["mcp", "--connect", "1", "--automation-write-root", "missing"]),
        "the argument '--connect <PORT>' cannot be used with '--automation-write-root <DIR>'",
    );
    assert_usage_error(
        &invoke(&dir, &["mcp", "--automation-read-root=.", "--connect=1"]),
        "the argument '--automation-read-root <DIR>' cannot be used with '--connect <PORT>'",
    );
}

/// Native file paths round-trip on filesystems that accept non-Unicode names. macOS rejects
/// these names with EILSEQ before the tool can write them. Run in-process: no shell is needed.
#[cfg(all(unix, not(target_os = "macos")))]
#[test]
fn non_unicode_file_names() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    let dir = sandbox("nonunicode");
    let latin1 = |ext: &str| {
        let mut n = b"caf\xe9.".to_vec();
        n.extend_from_slice(ext.as_bytes());
        dir.join(OsString::from_vec(n))
    };
    let run = |args: Vec<OsString>| {
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = soundcraft_cli::run(args, &mut out, &mut err);
        (code, String::from_utf8_lossy(&err).into_owned())
    };
    let (code, err) = run(vec!["convert".into(), dir.join("in.wav").into(), latin1("flac").into()]);
    assert_eq!(code, 0, "{err}");
    assert!(std::fs::metadata(latin1("flac")).unwrap().len() > 0);
    // A session opens by path; only paths that go into the engine's JSON must be Unicode.
    let (code, err) = run(vec!["run".into(), "--demo".into(), "--save".into(), dir.join("s.scraft").into()]);
    assert_eq!(code, 0, "{err}");
    std::fs::rename(dir.join("s.scraft"), latin1("scraft")).unwrap();
    let (code, err) = run(vec!["info".into(), latin1("scraft").into()]);
    assert_eq!(code, 0, "{err}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Engine output paths enter JSON, so invalid Unicode must be refused even on a filesystem
/// that cannot create such a file (including macOS).
#[cfg(unix)]
#[test]
fn non_unicode_session_outputs_are_rejected() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = sandbox("nonunicode-outputs");
    for (flag, name) in [("--bounce", b"caf\xe9.wav".as_slice()), ("--save", b"caf\xe9.scraft".as_slice())] {
        let path = dir.join(OsString::from_vec(name.to_vec()));
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = soundcraft_cli::run(vec!["run".into(), "--demo".into(), flag.into(), path.into_os_string()], &mut out, &mut err);
        let err = String::from_utf8_lossy(&err);
        assert_eq!(code, 1, "{err}");
        assert!(err.contains("caf\u{FFFD}.") && err.contains("not valid Unicode"), "{err}");
        assert!(out.is_empty());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_prints_the_engine_s_warnings_to_stderr() {
    let dir = sandbox("engine-warnings");
    std::fs::write(dir.join("plugins.json"), "{broken").unwrap();
    let out = Command::new(crate::common::soundcraft_cli_binary())
        .env("SOUNDCRAFT_NO_PREFS", "0")
        .env("SOUNDCRAFT_CONFIG_DIR", &dir)
        .env_remove("SOUNDCRAFT_CONTROL_PORT")
        .current_dir(&dir)
        .args(["run", "--cmd", "plugins.list"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(out.status.success(), "{stderr}");
    assert!(stderr.contains("warning: plugin favorites not read"), "moving the broken file aside isn't silent: {stderr}");
    assert!(dir.join("plugins.json.unreadable").exists());
}
