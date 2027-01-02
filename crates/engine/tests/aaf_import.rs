use craft_audio::{AudioBuffer, BitDepth, EncodeOptions};
use serde_json::{Value, json};
use soundcraft_engine::{Engine, file_access};
use soundcraft_interchange::aaf::{AafOptions, MediaError, MediaInfo, MediaResolver, read_aaf, read_turnover_from};
use soundcraft_model::{ChannelFormat, MAX_NAME_CHARS, Session, TrackKind};
use soundcraft_time::{SampleRate, TimeFormat};
use std::{
    io::{Cursor, Read},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

struct Fixture {
    dir: PathBuf,
    params: Value,
}
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("soundcraft-aaf-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("Source á with spaces.wav");
        let mut ch = vec![0.0; 480000];
        ch[96000] = 0.5;
        let bytes = craft_audio::encode(
            &AudioBuffer { sample_rate: 48000, channels: vec![ch] },
            &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16),
        )
        .unwrap();
        std::fs::write(&path, bytes).unwrap();
        let params = json!({"plan":{"schema_version":1,"name":"AAF test","sample_rate":48000,"timecode_start":[3600,1],"frame_rate":{"rate":[25,1],"drop":false},"warnings":["Test warning"],
            "sources":[{"key":"source","name":"Original source","path":std::fs::canonicalize(&path).unwrap(),"channels":1,"frames":480000,"sample_rate":48000}],
            "tracks":[{"name":"DX","channels":1,"clips":[{"name":"Cut","source":"source","start":[1,1],"end":[3,1],"offset":[2,1]}]},
                      {"name":"Empty","channels":1,"clips":[]}]},"media_dir":dir,"selected":[0],"mapping":"absolute","media":"copy","offset_samples":0});
        Self { dir, params }
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
fn existing() -> Engine {
    let mut s = Session::new("Existing", SampleRate::HZ_48000);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Keep"));
    Engine::new(s)
}
#[test]
fn absolute_mapping_preserves_source_window_and_is_one_undo_step() {
    let f = Fixture::new();
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let report = e.execute("file.import_aaf", &f.params).unwrap();
    assert_eq!(report["tracks"].as_array().unwrap().len(), 1);
    assert_eq!(e.session().tracks.len(), 2);
    let c = &e.session().tracks[1].clips()[0];
    assert_eq!((c.start, c.length, c.source_offset()), (172848000, 96000, 96000));
    assert_eq!(e.session().sources[0].frames, 480000);
    assert!(e.session().sources[0].unsaved);
    let source = c.source().unwrap();
    assert_eq!(e.session().pool.get(source).unwrap().channel(0).unwrap()[96000], 0.5);
    assert_eq!(e.undo_label(), Some("Session Data (AAF)..."));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().to_json().unwrap(), before);
}
/// An app reads the audio on a thread of its own: the import then adds the tracks to the session as it is
/// by then, without reading a file again. Offered audio is for the same import only.
#[test]
fn an_import_read_ahead_is_placed_in_the_session_as_it_is_by_then() {
    use soundcraft_engine::aaf::AafImport;
    let f = Fixture::new();
    let mut e = existing();
    let read = |e: &Engine, stop: bool| {
        let import = AafImport::new(e, &f.params).unwrap();
        std::thread::spawn(move || import.run(|| stop)).join().unwrap()
    };
    assert!(read(&e, true).is_err());
    let (first, second) = (read(&e, false).unwrap(), read(&e, false).unwrap());
    std::fs::remove_file(f.dir.join("Source á with spaces.wav")).unwrap();
    e.execute("track.new", &json!({"kind": "audio", "name": "Meanwhile"})).unwrap();
    e.offer_aaf(first);
    e.execute("file.import_aaf", &f.params).unwrap();
    assert_eq!(e.session().tracks.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Keep", "Meanwhile", "DX"]);
    let c = &e.session().tracks[2].clips()[0];
    assert_eq!((c.start, c.length, c.source_offset()), (172848000, 96000, 96000));
    assert_eq!(e.session().pool.get(c.source().unwrap()).unwrap().channel(0).unwrap()[96000], 0.5);
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().tracks.len(), 2, "one step");

    e.offer_aaf(second);
    let mut other = f.params.clone();
    other["mapping"] = json!("relative");
    assert!(e.execute("file.import_aaf", &other).is_err(), "its file is gone");

    let f = Fixture::new();
    let placed_at = |offset: i64| {
        let mut params = f.params.clone();
        (params["mapping"], params["offset_samples"]) = (json!("relative"), json!(offset));
        AafImport::new(&e, &params).map(|_| ()).map_err(|e| e.to_string())
    };
    assert_eq!(placed_at(0), Ok(()));
    assert!(placed_at(-172900000).unwrap_err().contains("precedes session start"), "refused before anything is read");
}
/// Stop also ends the reading of an MXF recording, which can be long and on a slow drive.
#[cfg(any(unix, windows))]
#[test]
fn stopping_an_import_ends_the_mxf_recording_being_read() {
    use soundcraft_engine::aaf::AafImport;
    let (_folder, mut e, args) = direct_mxf();
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    let params = json!({"plan": preview["plan"], "media_dir": args["media_dir"], "selected": [0]});
    let asked = std::cell::Cell::new(0);
    let stopped = AafImport::new(&e, &params).unwrap().run(|| asked.replace(asked.get() + 1) > 0);
    assert!(stopped.is_err_and(|e| e.to_string().contains("stopped")));
    assert!(AafImport::new(&e, &params).unwrap().run(|| false).is_ok());
}
/// Audio offered for an import that was refused isn't used by a later one.
#[test]
fn audio_of_a_refused_import_can_be_dropped() {
    let f = Fixture::new();
    let mut e = existing();
    let read = soundcraft_engine::aaf::AafImport::new(&e, &f.params).unwrap().run(|| false).unwrap();
    e.transport.playing = true;
    e.offer_aaf(read);
    assert!(e.execute("file.import_aaf", &f.params).is_err());
    e.drop_offered_imports();
    e.transport.playing = false;
    std::fs::remove_file(f.dir.join("Source á with spaces.wav")).unwrap();
    assert!(e.execute("file.import_aaf", &f.params).is_err(), "it reads the file, which is gone");
}
#[test]
fn relative_mapping_and_track_selection_do_not_replace_existing_tracks() {
    let mut f = Fixture::new();
    let mut e = existing();
    f.params["mapping"] = json!("relative");
    f.params["offset_samples"] = json!(96000);
    e.execute("file.import_aaf", &f.params).unwrap();
    assert_eq!(e.session().tracks[0].name, "Keep");
    assert_eq!(e.session().tracks[1].name, "DX");
    assert_eq!(e.session().tracks[1].clips()[0].start, 144000);
    assert!(e.session().sources[0].unsaved);
}
#[test]
fn empty_session_adopts_source_clock_and_save_collects_the_whole_source() {
    let f = Fixture::new();
    let mut e = Engine::default();
    e.execute("file.import_aaf", &f.params).unwrap();
    assert_eq!(e.session().timecode_start, 172800000);
    assert_eq!(e.session().tracks[0].clips()[0].start, 48000);
    let dest = f.dir.join("Saved/session.scraft");
    soundcraft_engine::io::save_session(&mut e, &dest.to_string_lossy()).unwrap();
    let file = f.dir.join("Saved").join(&e.session().sources[0].path);
    let info = craft_audio::probe(&std::fs::read(file).unwrap(), Some("wav")).unwrap();
    assert_eq!(info.frames, 480000);
    assert_eq!(e.session().tracks[0].clips()[0].source_offset(), 96000);
}
#[test]
fn invalid_inputs_fail_without_mutation() {
    let f = Fixture::new();
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    for update in [
        json!({"selected":[]}),
        json!({"selected":[99]}),
        json!({"selected":[0,0]}),
        json!({"mapping":"unknown"}),
        json!({"media":"link"}),
        json!({"offset_samples":-172900000}),
    ] {
        let mut p = f.params.clone();
        for (k, v) in update.as_object().unwrap() {
            p[k] = v.clone();
        }
        assert!(e.execute("file.import_aaf", &p).is_err());
        assert_eq!(e.session().to_json().unwrap(), before);
        assert!(e.undo_label().is_none());
    }
    std::fs::remove_file(f.dir.join("Source á with spaces.wav")).unwrap();
    assert!(e.execute("file.import_aaf", &f.params).is_err());
    assert_eq!(e.session().to_json().unwrap(), before);
}
#[test]
fn sample_rate_changes_and_confined_media_are_rejected() {
    let f = Fixture::new();
    let mut s = Session::new("44.1", SampleRate::HZ_44100);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Existing"));
    let mut e = Engine::new(s);
    assert!(e.execute("file.import_aaf", &f.params).unwrap_err().to_string().contains("sample rates differ"));
    let restricted = f.dir.join("allowed");
    std::fs::create_dir(&restricted).unwrap();
    let roots = file_access::AutomationRoots::new(&[restricted.as_path()], &[]).unwrap();
    let mut e = existing();
    assert!(file_access::confine(roots.as_ref(), || e.execute("file.import_aaf", &f.params)).is_err());
    assert_eq!(e.session().tracks.len(), 1);
}
#[test]
fn import_confines_the_plans_media_to_the_media_folder_again() {
    // A plan is caller-supplied (MCP, automation): editing its paths must not reach other files.
    let f = Fixture::new();
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let elsewhere = f.dir.join("elsewhere");
    std::fs::create_dir(&elsewhere).unwrap();
    std::fs::copy(f.dir.join("Source á with spaces.wav"), elsewhere.join("Source á with spaces.wav")).unwrap();
    let outside = std::fs::canonicalize(elsewhere.join("Source á with spaces.wav")).unwrap();
    let traversal = elsewhere.join("..").join("elsewhere").join("Source á with spaces.wav");
    for path in [json!(outside), json!(traversal)] {
        let mut p = f.params.clone();
        p["plan"]["sources"][0]["path"] = path.clone();
        let err = e.execute("file.import_aaf", &p).unwrap_err().to_string();
        assert!(err.contains("outside the media folder"), "{path}: {err}");
    }
    #[cfg(unix)]
    {
        let link = f.dir.join("link.wav");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        let mut p = f.params.clone();
        p["plan"]["sources"][0]["path"] = json!(link);
        assert!(e.execute("file.import_aaf", &p).unwrap_err().to_string().contains("outside the media folder"));
    }
    let mut p = f.params.clone();
    p.as_object_mut().unwrap().remove("media_dir");
    assert!(e.execute("file.import_aaf", &p).unwrap_err().to_string().contains("media_dir"));
    assert_eq!(e.session().to_json().unwrap(), before);
    assert!(e.undo_label().is_none());
}
/// On a volume that ignores case, the media folder may be spelt in another case at import than in
/// the plan preview handed back. Where the folder holding it tells case apart, the other spelling
/// names another folder, and the import is refused.
#[cfg(windows)]
#[test]
fn a_plan_imports_with_the_media_folder_spelt_in_another_case() {
    let f = Fixture::new();
    let mut p = f.params.clone();
    p["plan"]["sources"][0]["path"] = json!(std::path::absolute(&f.dir).unwrap().join("Source á with spaces.wav"));
    let upper = f.dir.with_file_name(f.dir.file_name().unwrap().to_string_lossy().to_uppercase());
    p["media_dir"] = json!(upper);
    let same = std::fs::canonicalize(&upper).ok() == std::fs::canonicalize(&f.dir).ok();
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let imported = e.execute("file.import_aaf", &p);
    if same {
        imported.unwrap();
    } else {
        assert!(imported.is_err(), "{} names another folder", upper.display());
        assert_eq!(e.session().to_json().unwrap(), before);
    }
}

/// A link to `target` at `link`; `false` where links can't be made (Windows without the right).
fn folder_link(target: &std::path::Path, link: &std::path::Path) -> bool {
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(target, link);
    made.map_err(|e| eprintln!("skipped: cannot link {}: {e}", link.display())).is_ok()
}

fn remove_link(link: &std::path::Path) {
    let _ = std::fs::remove_file(link).or_else(|_| std::fs::remove_dir(link));
}

/// The plan may name the media folder through a link to it, or the import may: either way it is
/// the same folder.
#[test]
fn a_plan_imports_when_its_media_folder_is_named_through_a_link() {
    let f = Fixture::new();
    let link = f.dir.with_extension("link");
    if !folder_link(&f.dir, &link) {
        return;
    }
    let name = "Source á with spaces.wav";
    let tries = [(link.join(name), f.dir.clone()), (std::path::absolute(&f.dir).unwrap().join(name), link.clone())];
    let results: Vec<_> = tries
        .iter()
        .map(|(source, media_dir)| {
            let mut p = f.params.clone();
            p["plan"]["sources"][0]["path"] = json!(source);
            p["media_dir"] = json!(media_dir);
            existing().execute("file.import_aaf", &p).map(|_| ())
        })
        .collect();
    remove_link(&link);
    for (result, (source, media_dir)) in results.into_iter().zip(&tries) {
        assert!(result.is_ok(), "{} in {}: {result:?}", source.display(), media_dir.display());
    }
}

/// A media folder given as `…/link/..` is the folder above the link's target, as the system reads
/// it, both when preview looks for the files and when import reads them.
#[cfg(unix)]
#[test]
fn a_media_folder_given_through_a_link_and_dot_dot_previews_and_imports() {
    let f = AafFolder::new();
    std::fs::create_dir(f.dir.join("child")).unwrap();
    let other = f.dir.with_extension("other");
    std::fs::create_dir(&other).unwrap();
    std::os::unix::fs::symlink(f.dir.join("child"), other.join("l")).unwrap();
    let media_dir = other.join("l").join("..");
    let mut e = Engine::default();
    let result = e
        .execute("file.preview_aaf", &json!({"path": f.dir.join("Montaje sintético.aaf"), "media_dir": media_dir}))
        .and_then(|preview| e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": media_dir, "selected": [0, 1]})));
    let _ = std::fs::remove_dir_all(&other);
    result.unwrap();
    assert_eq!(e.session().tracks.len(), 2);
}

#[test]
fn playing_import_cannot_bypass_the_transport_guard_with_target_params() {
    let f = Fixture::new();
    let mut e = existing();
    e.transport.playing = true;
    let mut p = f.params.clone();
    p["tracks"] = json!([1]);
    assert!(e.execute("file.import_aaf", &p).is_err());
    assert_eq!(e.session().tracks.len(), 1);
}

/// A synthetic AAF (two tracks, three edits, chained source offsets) written by pyaaf2. Its
/// external WAVs are regenerated here with the same names, layouts and lengths.
struct AafFolder {
    dir: PathBuf,
}
impl AafFolder {
    fn new() -> Self {
        let dir = Fixture::new().dir.with_extension("aaf");
        std::fs::create_dir(&dir).unwrap();
        std::fs::copy(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synthetic-two-tracks.aaf"), dir.join("Montaje sintético.aaf")).unwrap();
        for (name, channels) in [("Diálogo á #1.wav", 1), ("Ambiente estéreo.wav", 2)] {
            let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.25; 384000]; channels] };
            let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
            std::fs::write(dir.join(name), craft_audio::encode(&audio, &options).unwrap()).unwrap();
        }
        Self { dir }
    }
    fn preview(&self) -> soundcraft_engine::Result<Value> {
        let aaf = self.dir.join("Montaje sintético.aaf");
        Engine::default().execute("file.preview_aaf", &json!({"path": aaf, "media_dir": self.dir}))
    }
}
impl Drop for AafFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn rust_reader_turns_an_aaf_file_into_editable_tracks() {
    let f = AafFolder::new();
    let preview = f.preview().unwrap();
    let plan = &preview["plan"];
    assert_eq!(plan["name"], "Clase AAF — cortes y handles");
    assert_eq!(plan["timecode_start"], json!([3600, 1]));
    assert_eq!(plan["frame_rate"], json!({"rate": [25, 1], "drop": false}));
    let names: Vec<_> = plan["tracks"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["01 Diálogo", "02 Ambiente estéreo"]);
    assert_eq!(plan["tracks"][0]["clips"][1]["offset"], json!([7, 2]));
    let channels: Vec<_> = plan["sources"].as_array().unwrap().iter().map(|s| s["channels"].as_u64().unwrap()).collect();
    assert_eq!(channels, [1, 2]);
    assert!(plan["sources"][0]["path"].as_str().unwrap().ends_with("Diálogo á #1.wav"));

    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    let edits: Vec<_> = e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| (c.start, c.length, c.source_offset())).collect();
    assert_eq!(edits, [(48000, 96000, 48000), (192000, 48000, 168000), (0, 240000, 72000)]);
    assert_eq!(e.session().timecode_start, 3600 * 48000);
    assert_eq!(e.session().tracks[1].channels(), 2);
}

/// A synthetic AAF in the shape Logic Pro 10.7 exports (issue #2504), written by
/// `tests/fixtures/logic-pro-shape.py`: one stereo track as two mono slots, each edit inside a
/// Mono Audio Gain effect, the timecode slot clocked in samples. Its two mono WAVs are written
/// here.
struct LogicFolder {
    dir: PathBuf,
}
impl LogicFolder {
    fn new() -> Self {
        Self::with(std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/logic-pro-shape.aaf")).unwrap())
    }
    fn with(aaf: Vec<u8>) -> Self {
        let dir = Fixture::new().dir.with_extension("logic");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("Scene.aaf"), aaf).unwrap();
        for name in ["Synthetic door.L.wav", "Synthetic door.R.wav"] {
            let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.25; 96000]] };
            let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
            std::fs::write(dir.join(name), craft_audio::encode(&audio, &options).unwrap()).unwrap();
        }
        Self { dir }
    }
    fn preview(&self) -> soundcraft_engine::Result<Value> {
        Engine::default().execute("file.preview_aaf", &json!({"path": self.dir.join("Scene.aaf"), "media_dir": self.dir}))
    }
    /// Why the file is refused: what the preview says, which is the shared reader's reason, and the
    /// reason of the reader that gets a turn after it and reads Logic Pro's exports.
    fn refusals(&self) -> [String; 2] {
        let options = AafOptions { composition: None, base_dir: &self.dir, default_name: "Scene", session_rate: None };
        let mut media = soundcraft_engine::io::LocalMedia { media_dir: Some(std::fs::canonicalize(&self.dir).unwrap()) };
        let file = std::fs::File::open(self.dir.join("Scene.aaf")).unwrap();
        [self.preview().unwrap_err().to_string(), read_aaf(file, &options, &mut media).unwrap_err().to_string()]
    }
}
impl Drop for LogicFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Issue #2504: a Logic Pro export was refused at its timecode slot, and then at its sound
/// definition, its gain effects and its master clips. Its tracks and edits now import.
#[test]
fn a_logic_pro_export_imports_its_tracks_and_edits() {
    let f = LogicFolder::new();
    let preview = f.preview().unwrap();
    let plan = &preview["plan"];
    assert_eq!(plan["name"], "Synthetic Logic scene");
    assert_eq!(plan["frame_rate"], json!({"rate": [24, 1], "drop": false}));
    assert_eq!(plan["timecode_start"], json!([0, 1]));
    assert_eq!(plan["sample_rate"], 48000);
    let names: Vec<_> = plan["tracks"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Door -L", "Door -R"]);
    let sources: Vec<_> = plan["sources"].as_array().unwrap().iter().map(|s| s["name"].as_str().unwrap()).collect();
    assert_eq!(sources, ["Synthetic door.L.wav", "Synthetic door.R.wav"]);
    let warnings: Vec<_> = preview["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(warnings.iter().any(|w| w.starts_with("Timecode is clocked in samples: its rate is read as 24 fps")), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("Skipped non-audio slot")), "{warnings:?}");

    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    let tracks: Vec<Vec<_>> = e.session().tracks.iter().map(|t| t.clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect()).collect();
    let edits = vec![(24000, 36000, 12000), (66000, 24000, 48000), (96000, 19200, 0), (120000, 19200, 24000)];
    assert_eq!(tracks, [edits.clone(), edits]);
}

/// Issue #2508: Logic Pro writes its volume automation as a level envelope on each edit. The
/// edits came in at their source level; each envelope is now the clip's gain line.
#[test]
fn the_level_envelopes_of_a_logic_pro_export_become_clip_gain_lines() {
    let f = LogicFolder::new();
    let preview = f.preview().unwrap();
    let warnings: Vec<_> = preview["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    // Three edits a side have an envelope with points: 2, 101, and 3 at one level.
    let note = "Level envelopes became clip gain lines on 4 edit(s) (Logic Pro writes volume automation this way): 206 control points read, ";
    assert!(warnings.iter().any(|w| w.starts_with(note)), "{warnings:?}");
    assert!(warnings.contains(&"Level envelopes at one level throughout became the clip's gain on 2 edit(s)."), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.contains("not transferred: ") && w.contains("edit(s)")), "{warnings:?}");

    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    let close = |a: f32, b: f32| (a - b).abs() < 0.01;
    for track in &e.session().tracks {
        let [plain, sloped, level, ramp] = track.clips() else { panic!("four edits") };
        // An envelope without points is no level.
        assert!(plain.gain_db == 0.0 && plain.gain_env.is_empty());
        // Three quarters of the source's level at the start of the edit, a quarter at its end, and half of it halfway:
        // the envelope is straight in amplitude, which is no straight line in decibels.
        for (at, gain) in [(0, 0.75_f32), (12000, 0.5), (24000, 0.25)] {
            let (got, want) = (sloped.env_db_at(at), 20.0 * gain.log10());
            assert!(sloped.gain_db == 0.0 && (got - want).abs() < 0.25, "at {at}: {got}, not {want}");
        }
        // One level throughout is the clip's gain, with no line to draw.
        assert!(close(level.gain_db, -6.021) && level.gain_env.is_empty(), "{} {:?}", level.gain_db, level.gain_env);
        // Of a ramp written as fifty steps and as many at one level only the ends are left. It ends at twice the source's level.
        let [(0, a), (9600, b), (19008, c), .., (19200, d)] = ramp.gain_env.as_slice() else { panic!("{:?}", ramp.gain_env) };
        assert!(close(*a, 0.0) && close(*b, -24.0) && close(*c, -24.0) && close(*d, 6.021), "{:?}", ramp.gain_env);
        // Between the kept points the line is where the steps were.
        assert!((ramp.env_db_at(4800) + 12.0).abs() < 0.1, "{}", ramp.env_db_at(4800));
    }
}

/// An envelope is read as straight lines between its points. One that says it is anything else
/// (steps, a curve) is not drawn wrong: its edit comes in at its source level, and the notes say so.
#[test]
fn a_level_envelope_that_is_not_linear_is_left_out_and_said() {
    // Linear interpolation's identifier as the file stores it.
    let linear = [0xa4, 0x85, 0x6c, 0x5b, 0xde, 0x0e, 0xd3, 0x11, 0x80, 0xa9, 0x00, 0x60, 0x08, 0x14, 0x3e, 0x6f];
    let mut bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/logic-pro-shape.aaf")).unwrap();
    let mut found = 0;
    let mut at = 0;
    while let Some(i) = bytes[at..].windows(linear.len()).position(|w| w == linear) {
        bytes[at + i] ^= 0xff;
        at += i + linear.len();
        found += 1;
    }
    assert!(found > 4, "the interpolation is named by its definition and by each envelope: {found}");
    let f = LogicFolder::with(bytes);
    let preview = f.preview().unwrap();
    let warnings: Vec<_> = preview["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    assert!(warnings.iter().any(|w| w.starts_with("Clip levels are not transferred: 6 edit(s)")), "{warnings:?}");

    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    let clips: Vec<_> = e.session().tracks.iter().flat_map(|t| t.clips()).collect();
    assert!(clips.len() == 8 && clips.iter().all(|c| c.gain_db == 0.0 && c.gain_env.is_empty()));
}

/// A level envelope with a control point that makes no sense doesn't refuse the file: its edit comes in at its source
/// level, the notes say so, and the other edits keep their lines.
#[test]
fn a_level_envelope_that_cant_be_read_is_left_out_and_said() {
    // What stands before a control point's level in the file. The level is two 32-bit integers, and so is the time before.
    let mark = [0x4c, 0x00, 0x01, 0x01, 0x03, 0, 0, 0, 0, 0x06, 0x0e, 0x2b, 0x34, 0x01, 0x04, 0x01, 0x01];
    let bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/logic-pro-shape.aaf")).unwrap();
    // The first two control points in the file are those of one edit.
    let mut marks = bytes.windows(mark.len()).enumerate().filter(|(_, w)| *w == mark).map(|(at, _)| at);
    let [first, second] = [marks.next().unwrap(), marks.next().unwrap()];
    let (time, value) = (first - 8, first + mark.len());
    let damages: [(&str, &[(usize, i32)]); 7] = [
        ("a time after the edit", &[(time, i32::MAX)]),
        ("a time before the edit", &[(time, -1)]),
        ("a time over zero", &[(time + 4, 0)]),
        ("points out of order", &[(time, 1), (time + 4, 1), (second - 8, 1)]),
        ("a level over zero", &[(value + 4, 0)]),
        ("a level below silence", &[(value, -1)]),
        ("a level of another type", &[(value - 4, 0)]),
    ];
    for (what, words) in damages {
        let mut bytes = bytes.clone();
        for (at, word) in words {
            bytes[*at..at + 4].copy_from_slice(&word.to_le_bytes());
        }
        let f = LogicFolder::with(bytes);
        let preview = f.preview().unwrap_or_else(|e| panic!("{what}: {e}"));
        let warnings: Vec<_> = preview["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
        assert!(warnings.iter().any(|w| w.starts_with("Clip levels are not transferred: 1 edit(s)")), "{what}: {warnings:?}");

        let mut e = Engine::default();
        e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
        let sloped: Vec<_> = e.session().tracks.iter().map(|t| &t.clips()[1]).collect();
        assert!(sloped.iter().any(|c| c.gain_db == 0.0 && c.gain_env.is_empty()), "{what}");
        assert!(sloped.iter().any(|c| !c.gain_env.is_empty()), "{what}: the same edit on the other track keeps its line");
    }
}

/// An edit whose recording is missing doesn't play, so its level isn't counted among the lines.
#[test]
fn the_gain_lines_of_a_logic_pro_export_are_counted_for_the_edits_that_play() {
    let f = LogicFolder::new();
    std::fs::remove_file(f.dir.join("Synthetic door.R.wav")).unwrap();
    let preview = f.preview().unwrap();
    let warnings: Vec<_> = preview["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap()).collect();
    let note = "Level envelopes became clip gain lines on 2 edit(s) (Logic Pro writes volume automation this way): 103 control points read, ";
    assert!(warnings.iter().any(|w| w.starts_with(note)), "{warnings:?}");
    assert!(warnings.contains(&"Level envelopes at one level throughout became the clip's gain on 1 edit(s)."), "{warnings:?}");
    assert!(warnings.iter().any(|w| w.starts_with("Missing media: ") && w.ends_with("; 4 edit(s) skipped")), "{warnings:?}");
}

/// Only the gain effect Logic Pro puts on each edit is looked through: an edit inside any other
/// effect is still refused, by name.
#[test]
fn an_effect_other_than_gain_on_an_edit_is_still_refused() {
    // The Mono Audio Gain operation's identifier as the file stores it, and one that is not it.
    let gain = [0x94, 0xa8, 0x2e, 0x9d, 0x68, 0x09, 0xd3, 0x11, 0x8a, 0x38, 0x00, 0x50, 0x04, 0x0e, 0xf7, 0xd2];
    let mut bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/logic-pro-shape.aaf")).unwrap();
    let mut found = 0;
    let mut at = 0;
    while let Some(i) = bytes[at..].windows(gain.len()).position(|w| w == gain) {
        bytes[at + i] ^= 0xff;
        at += i + gain.len();
        found += 1;
    }
    assert!(found > 4, "the operation is named by its definition and by each edit: {found}");
    let [shown, own] = LogicFolder::with(bytes).refusals();
    assert!(shown.contains("in Door -L"), "{shown}");
    assert!(own.contains("Unsupported component in Door -L: OperationGroup"), "{own}");
}

/// The recordings an import of `f` brings in, by the first sample of each.
fn imported(f: &AafFolder, preview: &Value) -> soundcraft_engine::Result<Vec<f32>> {
    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]}))?;
    Ok(e.session().sources.iter().map(|s| e.session().pool.get(s.id).unwrap().buffer.channels[0][0]).collect())
}

/// An AAF with separate files has them in "<its name> Audio Files" beside it. They are found with the AAF's own folder
/// as the media folder, also when the AAF was renamed, and a file of the same name beside the AAF isn't taken instead.
#[test]
fn an_aafs_audio_folder_beside_it_is_found() {
    let names = ["Diálogo á #1.wav", "Ambiente estéreo.wav"];
    // Named after the AAF.
    let f = AafFolder::new();
    let folder = f.dir.join("Montaje sintético Audio Files");
    std::fs::create_dir(&folder).unwrap();
    for name in names {
        std::fs::rename(f.dir.join(name), folder.join(name)).unwrap();
    }
    let preview = f.preview().unwrap();
    assert!(!preview["plan"]["warnings"].to_string().contains("Missing media"), "{preview}");
    assert_eq!(imported(&f, &preview).unwrap().len(), 2);
    // Another media folder was chosen: only that one is looked in.
    let other = f.dir.join("other");
    std::fs::create_dir(&other).unwrap();
    let aaf = f.dir.join("Montaje sintético.aaf");
    assert!(Engine::default().execute("file.preview_aaf", &json!({"path": aaf, "media_dir": other})).is_err());

    // Named by the locator, with another recording of that name and length beside the AAF.
    let f = AafFolder::new();
    let folder = f.dir.join("Mix Audio Files");
    std::fs::create_dir(&folder).unwrap();
    let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.5; 384000]] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
    std::fs::write(folder.join("Dialogue.wav"), craft_audio::encode(&audio, &options).unwrap()).unwrap();
    std::fs::rename(f.dir.join(names[0]), f.dir.join("Dialogue.wav")).unwrap();
    let preview = with_locator(&f, "Mix%20Audio%20Files/Dialogue.wav").unwrap();
    let levels = imported(&f, &preview).unwrap();
    assert!(levels.iter().any(|l| (l - 0.5).abs() < 0.01), "the recording in the audio folder: {levels:?}");
}

/// Off Windows a backslash can be part of the name of the audio folder that a locator names.
#[cfg(not(windows))]
#[test]
fn an_audio_folder_with_a_backslash_in_its_name_is_found() {
    let f = AafFolder::new();
    let folder = f.dir.join("Mix\\A Audio Files");
    std::fs::create_dir(&folder).unwrap();
    let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.5; 384000]] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
    std::fs::write(folder.join("Dial.wav"), craft_audio::encode(&audio, &options).unwrap()).unwrap();
    std::fs::rename(f.dir.join("Diálogo á #1.wav"), f.dir.join("Dial.wav")).unwrap();
    let preview = with_locator(&f, "Mix%5CA%20Audio%20Files/Dial.wav").unwrap();
    let levels = imported(&f, &preview).unwrap();
    assert!(levels.iter().any(|l| (l - 0.5).abs() < 0.01), "the recording in the audio folder: {levels:?}");
}

/// An audio folder that is a link isn't followed, and a plan can't name one either, wherever it leads.
#[test]
fn an_aafs_audio_folder_that_is_a_link_is_not_followed() {
    for target in ["elsewhere", "Other Audio Files"] {
        audio_folder_link_is_not_followed(target);
    }
}

fn audio_folder_link_is_not_followed(target: &str) {
    let f = AafFolder::new();
    let (outside, inside) = (f.dir.join(target), f.dir.join("Montaje sintético Audio Files"));
    let preview = f.preview().unwrap();
    std::fs::create_dir(&outside).unwrap();
    for name in ["Diálogo á #1.wav", "Ambiente estéreo.wav"] {
        std::fs::rename(f.dir.join(name), outside.join(name)).unwrap();
    }
    if !folder_link(&outside, &inside) {
        return;
    }
    let found = f.preview();
    let mut plan = preview.clone();
    plan["plan"]["sources"][0]["path"] = json!(inside.join("Diálogo á #1.wav"));
    let named = imported(&f, &plan);
    remove_link(&inside);
    assert!(found.unwrap_err().to_string().contains("none of the referenced files were found"));
    assert!(named.unwrap_err().to_string().contains("outside the media folder"));
}

#[test]
fn preview_names_every_missing_wav_when_no_media_resolves() {
    let f = AafFolder::new();
    let names = ["Diálogo á #1.wav", "Ambiente estéreo.wav"];
    for name in names {
        std::fs::remove_file(f.dir.join(name)).unwrap();
    }
    let error = f.preview().unwrap_err().to_string();
    for name in names {
        assert!(error.contains(name), "{error}");
    }
}

#[test]
fn missing_media_is_reported_and_its_edits_skipped_without_failing_the_import() {
    let f = AafFolder::new();
    std::fs::remove_file(f.dir.join("Diálogo á #1.wav")).unwrap();
    let preview = f.preview().unwrap();
    let plan = &preview["plan"];
    let missing: Vec<_> = plan["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).filter(|w| w.starts_with("Missing media")).collect();
    assert_eq!(missing.len(), 1, "{missing:?}");
    assert!(missing[0].contains("Diálogo á #1.wav") && missing[0].contains("2 edit(s) skipped"), "{}", missing[0]);
    // The file's original location is still shown, as the media folder only relinks by name.
    assert!(missing[0].split("locator=").nth(1).is_some_and(|rest| !rest.starts_with(';')), "{}", missing[0]);
    // The dialogue track keeps its name but loses its two edits; the ambience edit is intact.
    assert_eq!(plan["tracks"][0]["clips"].as_array().unwrap().len(), 0);
    assert_eq!(plan["tracks"][1]["clips"].as_array().unwrap().len(), 1);
    assert_eq!(plan["sources"].as_array().unwrap().len(), 1);
    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    let edits: Vec<_> = e.session().tracks.iter().flat_map(|t| t.clips()).map(|c| (c.start, c.length, c.source_offset())).collect();
    assert_eq!(edits, [(0, 240000, 72000)]);

    // With no media at all there is nothing to import.
    std::fs::remove_file(f.dir.join("Ambiente estéreo.wav")).unwrap();
    let err = f.preview().unwrap_err().to_string();
    assert!(err.contains("none of the referenced files were found"), "{err}");
}

/// A WAV that isn't there keeps its clips. Once it is put back, opening the saved session plays it,
/// and the next save copies it in.
#[test]
fn a_missing_wav_keeps_its_clips_and_plays_once_it_is_back() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let sources = vec![f.source("Drums.wav", 96000, false), f.source("Vocal.wav", 96000, false)];
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
    c.tracks.push(CTrack { kind: CKind::Sound, name: "Vocal".into(), number: 2, channels: 1, items: vec![cut(1, 24000, 25), cut(1, 0, 10)] });
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let (vocal, away) = (f.dir.join("Vocal.wav"), f.dir.join("Away.wav"));
    std::fs::rename(&vocal, &away).unwrap();

    let mut e = Engine::default();
    let preview = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(preview["plan"]["warnings"].to_string().contains("2 edit(s) kept without sound"), "{preview}");
    let mut args = json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]});
    let report = e.execute("file.import_aaf", &args).unwrap();
    assert_eq!(report["offline"].as_array().unwrap().len(), 1, "{report}");
    assert!(report["offline"][0].as_str().unwrap().contains("Vocal.wav"), "{report}");
    let vocal_clips = |e: &Engine| e.session().tracks[1].clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect::<Vec<_>>();
    let clips = vocal_clips(&e);
    assert_eq!(clips.len(), 2);
    let heard = |e: &Engine| e.session().tracks[1].clips()[0].source().and_then(|id| e.session().pool.get(id)).map(|a| a.buffer.channels[0][100]);
    assert_eq!(heard(&e), None);

    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    let session = json!({"path": f.dir.join("Saved").join("Song.scraft")});
    e.execute("session.save", &session).unwrap();
    let open = || {
        let mut e = Engine::default();
        e.execute("session.open", &session).unwrap();
        e
    };
    let still_away = open();
    assert_eq!((vocal_clips(&still_away), heard(&still_away)), (clips.clone(), None));
    std::fs::rename(&away, &vocal).unwrap();
    let mut back = open();
    assert_eq!(vocal_clips(&back), clips);
    assert_eq!(heard(&back), Some(0.25));
    back.execute("session.save", &session).unwrap();
    std::fs::remove_file(&vocal).unwrap();
    assert_eq!(heard(&open()), Some(0.25));

    // A plan can't name a missing file outside the media folder.
    let outside = f.dir.parent().unwrap().join("Vocal.wav");
    args["plan"]["sources"][1]["path"] = json!(outside);
    let err = Engine::default().execute("file.import_aaf", &args).unwrap_err().to_string();
    assert!(err.contains("outside the media folder"), "{err}");
}

/// A WAV missing from the AAF's audio folder plays again once it is put back there, whether the AAF names that
/// folder or it is the one named after the AAF.
#[test]
fn a_wav_missing_from_the_aafs_audio_folder_plays_once_it_is_back_there() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    for (name, by_locator) in [("Song Audio Files", true), ("Doc Audio Files", false)] {
        let f = DocAaf::new();
        let folder = f.dir.join(name);
        std::fs::create_dir(&folder).unwrap();
        let sources = ["Drums.wav", "Vocal.wav"].map(|wav| {
            let mut source = f.source(wav, 96000, false);
            std::fs::rename(f.dir.join(wav), folder.join(wav)).unwrap();
            if by_locator {
                source.path = Some(folder.join(wav).display().to_string());
            }
            source
        });
        let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
        c.tracks.push(CTrack { kind: CKind::Sound, name: "Vocal".into(), number: 2, channels: 1, items: vec![cut(1, 0, 25)] });
        f.write(&Document { compositions: vec![c], sources: sources.into(), ..Default::default() });
        let (vocal, away) = (folder.join("Vocal.wav"), f.dir.join("Away.wav"));
        std::fs::rename(&vocal, &away).unwrap();

        let mut e = Engine::default();
        let preview = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let report = e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
        assert_eq!(report["offline"].as_array().unwrap().len(), 1, "{report}");
        std::fs::create_dir(f.dir.join("Saved")).unwrap();
        let session = json!({"path": f.dir.join("Saved").join("Song.scraft")});
        e.execute("session.save", &session).unwrap();
        std::fs::rename(&away, &vocal).unwrap();
        let mut back = Engine::default();
        let opened = back.execute("session.open", &session).unwrap();
        let source = back.session().tracks[1].clips()[0].source().unwrap();
        assert!(back.session().pool.contains(source), "{name}: {opened}");
    }
}

/// A missing WAV at another rate than the song's keeps its clips too, says nothing about the song's
/// rate, and is converted once it is back.
#[test]
fn a_missing_wav_at_another_rate_is_converted_once_it_is_back() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut sources = vec![f.source("Drums.wav", 48_000, false)];
    for name in ["Phone.wav", "Radio.wav"] {
        let mut src = f.source(name, 1, false);
        (src.sample_rate, src.length) = (44_100, Tick::from_units(44_100, 44_100));
        let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int24);
        let audio = AudioBuffer { sample_rate: 44_100, channels: vec![sine(44_100, 44_100)] };
        std::fs::write(f.dir.join("Away.wav"), craft_audio::encode(&audio, &options).unwrap()).unwrap();
        std::fs::remove_file(f.dir.join(name)).unwrap();
        sources.push(src);
    }
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
    for n in [2, 3] {
        c.tracks.push(CTrack { kind: CKind::Sound, name: format!("A{n}"), number: n, channels: 1, items: vec![cut(n as usize - 1, 24_000, 10)] });
    }
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!((&p["sample_rate"], converted(&p["warnings"])), (&json!(48_000), vec![]), "{p}");
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2]})).unwrap();
    assert_eq!(report["offline"].as_array().unwrap().len(), 2, "{report}");
    let clip = |e: &Engine| e.session().tracks[1].clips().iter().map(|c| (c.source_offset(), c.length)).collect::<Vec<_>>();
    assert_eq!(clip(&e), [(24_000, 19_200)]);
    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    let saved = json!({"path": f.dir.join("Saved").join("Song.scraft")});
    e.execute("session.save", &saved).unwrap();
    std::fs::rename(f.dir.join("Away.wav"), f.dir.join("Phone.wav")).unwrap();
    let mut back = Engine::default();
    back.execute("session.open", &saved).unwrap();
    assert_eq!(clip(&back), clip(&e));
    let s = back.session();
    let audio = &s.pool.get(s.tracks[1].clips()[0].source().unwrap()).expect("found again").buffer.channels[0];
    assert_eq!(audio.len(), 48_000);
    assert_sine(audio);
}

/// Files that aren't there take no memory, so many long ones don't refuse the song.
#[test]
fn long_missing_wavs_do_not_use_up_the_memory_of_an_import() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut sources = vec![f.source("Drums.wav", 48_000, false)];
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
    for n in 1..=8 {
        let name = format!("Reel {n}.wav");
        let mut hour = f.source(&name, 1, false);
        std::fs::remove_file(f.dir.join(&name)).unwrap();
        (hour.sample_rate, hour.length) = (44_100, Tick::from_units(44_100 * 3600, 44_100));
        sources.push(hour);
        c.tracks.push(CTrack { kind: CKind::Sound, name, number: n + 1, channels: 1, items: vec![cut(0, 0, 5), cut(n as usize, 0, 25)] });
    }
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let args = json!({"plan": p["plan"], "media_dir": f.dir, "selected": (0..9).collect::<Vec<_>>()});
    let report = e.execute("file.import_aaf", &args).unwrap();
    assert_eq!(report["offline"].as_array().unwrap().len(), 8, "{report}");
    assert_eq!(e.session().tracks.iter().map(|t| t.clips().len()).collect::<Vec<_>>(), [1, 2, 2, 2, 2, 2, 2, 2, 2]);
}

/// A stereo WAV that is left out for its sample rate doesn't decide which layout a missing WAV on its track needs.
#[test]
fn a_missing_wav_keeps_its_clips_beside_a_file_that_is_left_out() {
    use craft_aaf::model::Document;
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut odd = f.source("Odd.wav", 1, false);
    (odd.sample_rate, odd.channels, odd.file_channels, odd.length) = (4_000, 2, 2, Tick::from_units(4_000, 4_000));
    let audio = AudioBuffer { sample_rate: 4_000, channels: vec![vec![0.25; 4_000]; 2] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
    std::fs::write(f.dir.join("Odd.wav"), craft_audio::encode(&audio, &options).unwrap()).unwrap();
    let sources = vec![odd, f.source("Gone.wav", 48_000, false), f.source("Here.wav", 48_000, false)];
    let mut song = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 10), cut(1, 0, 10)]);
    song.tracks.extend(sound_composition("", FrameRate::FPS_25, vec![cut(2, 0, 10)]).tracks);
    song.tracks[1].number = 2;
    f.write(&Document { compositions: vec![song], sources, ..Default::default() });
    std::fs::remove_file(f.dir.join("Gone.wav")).unwrap();
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let track = &p["plan"]["tracks"][0];
    assert_eq!((&track["channels"], track["clips"].as_array().unwrap().len()), (&json!(1), 1), "{p}");
    assert!(p["plan"]["warnings"].to_string().contains("1 edit(s) kept without sound"), "{p}");
}

/// An MXF recording that is left out, at another rate than the song's, has no say in it either.
#[test]
fn a_missing_wav_goes_by_the_files_that_come_in_on_its_track() {
    use craft_aaf::{model::Document, time::FrameRate, time::Tick};
    struct Files;
    impl MediaResolver for Files {
        fn resolve(&mut self, locator: &std::path::Path) -> Result<MediaInfo, MediaError> {
            let path = locator.to_string_lossy().into_owned();
            if locator.ends_with("Gone.wav") {
                return Err(MediaError::Missing(path));
            }
            Ok(MediaInfo { path, relinked_from: None, channels: 2, frames: 48_000, sample_rate: 48_000, aiff: false })
        }
    }
    // The missing file's channels, what is on its track, and which of them come in.
    for (gone, items, comes_in) in [(2, vec![0, 3], vec!["Gone.wav"]), (1, vec![0, 4, 3], vec!["Here.wav"])] {
        let f = DocAaf::new();
        let mut sources: Vec<_> = ["Slow.mxf", "One.mxf", "Two.mxf", "Gone.wav", "Here.wav"].map(|n| f.source(n, 48_000, false)).into();
        (sources[0].sample_rate, sources[0].length) = (44_100, Tick::from_units(1, 1));
        (sources[3].channels, sources[3].file_channels) = (gone, gone);
        (sources[4].channels, sources[4].file_channels) = (2, 2);
        let track = |items: Vec<usize>| sound_composition("Song", FrameRate::FPS_25, items.into_iter().map(|n| cut(n, 0, 10)).collect());
        let mut song = track(items);
        for (n, recording) in [(2, 1), (3, 2)] {
            song.tracks.extend(track(vec![recording]).tracks.into_iter().map(|t| craft_aaf::model::CTrack { number: n, ..t }));
        }
        f.write(&Document { compositions: vec![song], sources, ..Default::default() });
        let options = AafOptions { composition: None, base_dir: &f.dir, default_name: "Song", session_rate: None };
        let plan = read_turnover_from(std::fs::File::open(f.path()).unwrap(), &options, &mut Files).unwrap();
        let clips: Vec<_> = plan.tracks[0].clips.iter().map(|c| c.name.as_str()).collect();
        assert_eq!((plan.tracks[0].channels, clips), (2, comes_in), "{:?}", plan.warnings);
    }
}

/// A session saved beside the `Audio Files` its AAF points to looks for a missing WAV in the folder it
/// writes new audio to. New audio of that name doesn't take the missing file's place.
#[test]
fn new_audio_does_not_take_the_place_of_a_missing_wav() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    let song = DocAaf::new();
    let f = DocAaf { dir: song.dir.join("Audio Files") };
    std::fs::create_dir(&f.dir).unwrap();
    let sources = vec![f.source("Drums.wav", 9600, false), f.source("Vocal.wav", 9600, false)];
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 5)]);
    c.tracks.push(CTrack { kind: CKind::Sound, name: "Vocal".into(), number: 2, channels: 1, items: vec![cut(1, 0, 5)] });
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    std::fs::remove_file(f.dir.join("Vocal.wav")).unwrap();
    let mut e = Engine::default();
    let preview = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    let new = AudioBuffer { sample_rate: 48000, channels: vec![vec![-0.5; 9600]] };
    soundcraft_engine::io::add_source(e.session_mut(), "Vocal", new, None, soundcraft_model::FileFormat::Wav);
    let session = json!({"path": song.dir.join("Song.scraft")});
    e.execute("session.save", &session).unwrap();
    let mut e = Engine::default();
    e.execute("session.open", &session).unwrap();
    let s = e.session();
    let first: Vec<_> = s.sources.iter().map(|src| s.pool.get(src.id).map(|a| a.buffer.channels[0][0])).collect();
    assert_eq!(first, [Some(0.25), None, Some(-0.5)]);
}

#[test]
fn media_that_is_present_but_not_a_wav_still_fails() {
    let f = AafFolder::new();
    std::fs::write(f.dir.join("Diálogo á #1.wav"), b"RIFF\0\0\0\0WAVEnot audio").unwrap();
    assert!(f.preview().is_err());
}

/// The fixture with its first WAV locator (`Di%C3%A1logo%20%C3%A1%20%231.wav`, 32 UTF-16 units)
/// replaced by `url`, padded to the same length so the property stream stays well formed.
fn with_locator(f: &AafFolder, url: &str) -> soundcraft_engine::Result<Value> {
    let original = "Di%C3%A1logo%20%C3%A1%20%231.wav";
    assert_eq!(url.encode_utf16().count(), original.encode_utf16().count(), "{url}");
    let aaf = f.dir.join("Montaje sintético.aaf");
    let mut bytes = std::fs::read(&aaf).unwrap();
    let from: Vec<u8> = original.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let to: Vec<u8> = url.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let at = bytes.windows(from.len()).position(|w| w == from.as_slice()).unwrap();
    bytes[at..at + to.len()].copy_from_slice(&to);
    std::fs::write(&aaf, bytes).unwrap();
    f.preview()
}

#[test]
fn locators_that_try_to_leave_the_aaf_folder_are_refused() {
    for url in [
        "../../../../../../etc/passwd.wav",
        "%2E%2E/%2E%2E/%2E%2E/secret1.wav",
        "file:///tmp/../etc/shadow000.wav",
        "http://evil.example/payload0.wav",
        "smb://server/share/payload00.wav",
        "Di%C3%A1logo%20%C3%A1%20%231.wa/",
        "Di%C3%A1logo%20%C3%A1%20%001.wav",
    ] {
        let f = AafFolder::new();
        let err = with_locator(&f, url).unwrap_err().to_string();
        assert!(err.contains("ocator"), "{url}: {err}");
    }
}

#[test]
fn an_absolute_locator_only_names_a_file_in_the_chosen_media_folder() {
    // A locator pointing anywhere on disk is reduced to its file name and looked up only in the
    // media folder the user chose: the real file elsewhere is never opened.
    let f = AafFolder::new();
    let preview = with_locator(&f, "file:///etc/Dlogo%20%C3%A1_1.wav").unwrap();
    let w: Vec<_> = preview["plan"]["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert!(
        w.iter().any(
            |w| w.starts_with("Missing media") && w.contains(&std::fs::canonicalize(&f.dir).unwrap().join("Dlogo á_1.wav").display().to_string())
        ),
        "{w:?}"
    );
}

/// Offsets into a structured-storage (CFB) file, enough to rewrite one FAT entry.
struct Cfb {
    bytes: Vec<u8>,
    sector: usize,
}
impl Cfb {
    fn new(bytes: Vec<u8>) -> Self {
        let sector = 1 << u16::from_le_bytes([bytes[0x1E], bytes[0x1F]]);
        Self { bytes, sector }
    }
    fn u32_at(&self, at: usize) -> u32 {
        u32::from_le_bytes(self.bytes[at..at + 4].try_into().unwrap())
    }
    fn fat_entry(&self, i: u32) -> usize {
        let per = self.sector / 4;
        let fat_sector = self.u32_at(0x4C + 4 * (i as usize / per));
        (fat_sector as usize + 1) * self.sector + 4 * (i as usize % per)
    }
    fn chain(&self, start: u32) -> Vec<u32> {
        let mut out = vec![start];
        while let next @ 0..=0xFFFF_FFF9 = self.u32_at(self.fat_entry(*out.last().unwrap())) {
            out.push(next);
        }
        out
    }
    fn point(&mut self, from: u32, to: u32) {
        let at = self.fat_entry(from);
        self.bytes[at..at + 4].copy_from_slice(&to.to_le_bytes());
    }
}

/// A locator naming a file on another computer, plain or percent-encoded, is relinked by its file
/// name from the media folder, as any other locator is: the preview doesn't fail. A Windows share
/// path is split at its backslashes on every platform, so an AAF made on Windows relinks anywhere.
/// `127.0.0.1` is this computer, so the test reaches no other host.
#[test]
fn a_locator_on_another_computer_is_relinked_by_its_file_name() {
    let f = AafFolder::new();
    let preview = with_locator(&f, r"\\127.0.0.1\s\Diálogo á %231.wav").unwrap();
    found_in_media_folder(&f, &preview);
    for url in ["%5C%5C127.0.0.1%5Cshare%5Caa.wav", "%2F%2F127.0.0.1%2Fshare%2Faa.wav"] {
        let f = AafFolder::new();
        let preview = with_locator(&f, url).unwrap();
        let warnings: Vec<_> = preview["plan"]["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
        // Looked for by its file name alone in the media folder.
        let missing = format!("Missing media: {}; ", std::fs::canonicalize(&f.dir).unwrap().join("aa.wav").display());
        assert!(warnings.iter().any(|w| w.starts_with(&missing)), "{url}: {warnings:?}");
    }
}

/// A `file:` locator that names a server is looked for in the media folder too, never on the server.
#[test]
fn a_locator_with_a_server_is_relinked_by_its_file_name() {
    let f = AafFolder::new();
    let preview = with_locator(&f, "file://serv/a/Diálogo á %231.wav").unwrap();
    found_in_media_folder(&f, &preview);
}

/// A locator whose file name names no file on Windows (a device name) is reported as missing
/// media, and the rest of the composition still previews.
#[cfg(windows)]
#[test]
fn a_locator_with_a_device_name_is_reported_missing() {
    let f = AafFolder::new();
    let roots = file_access::AutomationRoots::new(&[&f.dir], &[]).unwrap();
    let preview = file_access::confine(roots.as_ref(), || with_locator(&f, "abcd/x/x/x/x/x/x/x/x/x/x/CON.wav")).unwrap();
    let warnings: Vec<_> = preview["plan"]["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert!(warnings.iter().any(|w| w.starts_with("Missing media") && w.contains("CON.wav")), "{warnings:?}");
    assert_eq!(preview["plan"]["sources"].as_array().unwrap().len(), 1, "{warnings:?}");
}

/// Off Windows a backslash is an ordinary character in a file name: a WAV in the media folder
/// named `Room\ToneOfTheBigHallTake1.wav` is found by a locator of that name, not split into a
/// Windows path.
#[cfg(unix)]
#[test]
fn a_local_file_name_holding_a_backslash_is_found() {
    let f = AafFolder::new();
    let name = "Room\\ToneOfTheBigHallTake1.wav";
    std::fs::rename(f.dir.join("Diálogo á #1.wav"), f.dir.join(name)).unwrap();
    let preview = with_locator(&f, "Room%5CToneOfTheBigHallTake1.wav").unwrap();
    let plan = &preview["plan"];
    let warnings: Vec<_> = plan["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert!(!warnings.iter().any(|w| w.starts_with("Missing media")), "{warnings:?}");
    assert_eq!(plan["sources"].as_array().unwrap().len(), 2, "{warnings:?}");
    let found = std::fs::canonicalize(&f.dir).unwrap().join(name);
    assert_eq!(plan["sources"][0]["path"], json!(found.display().to_string()));
}

/// A relative locator written on Windows, `Audio\Takes\A\…`, finds its file by the name after
/// its last backslash on every platform, as the media folder holds no file of the whole name.
#[test]
fn a_relative_windows_locator_finds_its_file_by_its_last_name() {
    let f = AafFolder::new();
    let preview = with_locator(&f, r"Audio\Takes\A\Diálogo á %231.wav").unwrap();
    found_in_media_folder(&f, &preview);
}

/// Whether the preview found the dialogue file in the media folder, relinked from `locator`.
fn found_in_media_folder(f: &AafFolder, preview: &Value) {
    let plan = &preview["plan"];
    let warnings: Vec<_> = plan["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert!(!warnings.iter().any(|w| w.starts_with("Missing media")), "{warnings:?}");
    assert_eq!(plan["sources"].as_array().unwrap().len(), 2, "{warnings:?}");
    let found = std::fs::canonicalize(&f.dir).unwrap().join("Diálogo á #1.wav");
    assert_eq!(plan["sources"][0]["path"], json!(found.display().to_string()));
    assert!(warnings.iter().any(|w| w.starts_with("Relinked ")), "{warnings:?}");
}

#[test]
fn a_locator_from_a_mac_finds_its_file_in_the_chosen_media_folder() {
    let f = AafFolder::new();
    let preview = with_locator(&f, "file:///Users/Diálogo á %231.wav").unwrap();
    found_in_media_folder(&f, &preview);
}

#[test]
fn a_locator_from_windows_finds_its_file_in_the_chosen_media_folder() {
    let f = AafFolder::new();
    let preview = with_locator(&f, "file:///C:/me/Diálogo á %231.wav").unwrap();
    found_in_media_folder(&f, &preview);
}

#[test]
fn looped_sector_chains_fail_instead_of_hanging() {
    let fixture = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synthetic-two-tracks.aaf")).unwrap();
    let base = Cfb::new(fixture);
    let root_start = base.u32_at(base.sector + 0x74);
    // (chain, start sector): directory, mini FAT, mini stream (root entry).
    let chains = [("directory", base.u32_at(0x30)), ("mini FAT", base.u32_at(0x3C)), ("mini stream", root_start)];
    for (name, start) in chains {
        let chain = base.chain(start);
        assert!(chain.len() >= 2, "{name}: fixture chain too short to loop");
        let last = *chain.last().unwrap();
        // Back to the start, and onto itself in the middle (a sector reached twice).
        for (from, to) in [(last, start), (chain[1], chain[1])] {
            let mut cfb = Cfb::new(base.bytes.clone());
            cfb.point(from, to);
            let f = AafFolder::new();
            let aaf = f.dir.join("Montaje sintético.aaf");
            std::fs::write(&aaf, &cfb.bytes).unwrap();
            let (tx, rx) = std::sync::mpsc::channel();
            let media = f.dir.clone();
            std::thread::spawn(move || {
                let _ = tx.send(Engine::default().execute("file.preview_aaf", &json!({"path": aaf, "media_dir": media})).map(|_| ()));
            });
            let result =
                rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap_or_else(|_| panic!("{name} {from}->{to}: reader did not terminate"));
            assert!(result.is_err(), "{name} {from}->{to}: a looped chain was accepted");
        }
    }
}

#[test]
fn relinked_sources_are_reported_once_however_many_edits_use_them() {
    let f = AafFolder::new();
    let moved = f.dir.join("moved media");
    std::fs::create_dir(&moved).unwrap();
    for name in ["Diálogo á #1.wav", "Ambiente estéreo.wav"] {
        std::fs::rename(f.dir.join(name), moved.join(name)).unwrap();
    }
    let aaf = f.dir.join("Montaje sintético.aaf");
    let preview = Engine::default().execute("file.preview_aaf", &json!({"path": aaf, "media_dir": moved})).unwrap();
    let relinks = preview["plan"]["warnings"].as_array().unwrap().iter().filter(|w| w.as_str().unwrap().starts_with("Relinked ")).count();
    // Three edits, two source files: the dialogue source is used twice.
    assert_eq!(relinks, 2);
    assert_eq!(preview["plan"]["sources"].as_array().unwrap().len(), 2);
}

#[test]
fn an_unknown_composition_id_is_refused() {
    let f = AafFolder::new();
    let aaf = f.dir.join("Montaje sintético.aaf");
    let err = Engine::default()
        .execute("file.preview_aaf", &json!({"path": aaf, "media_dir": f.dir, "composition": "urn:smpte:umid:00"}))
        .unwrap_err()
        .to_string();
    assert!(err.contains("Choose exactly one composition"), "{err}");
}

#[test]
fn repeated_local_mob_references_fail_before_property_expansion() {
    // A small index can otherwise expand one storage's properties once per repeated reference.
    let mut bytes = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synthetic-two-tracks.aaf")).unwrap();
    let mut index = Vec::new();
    {
        let mut cfb = cfb::CompoundFile::open(Cursor::new(bytes.as_slice())).unwrap();
        cfb.open_stream("/Header-2/Content-3b03/Mobs-1901 index").unwrap().read_to_end(&mut index).unwrap();
    }
    let count = u32::from_le_bytes(index[0..4].try_into().unwrap()) as usize;
    let key_size = usize::from(index[14]);
    assert!(count >= 2 && matches!(key_size, 16 | 32));
    let entry = 8 + key_size;
    let original_index = index.clone();
    let first_local = index[15..19].to_vec();
    index[15 + entry..19 + entry].copy_from_slice(&first_local);

    // This small stream is contiguous in the fixture's mini stream; replace only its index bytes.
    let at = bytes.windows(original_index.len()).position(|window| window == original_index.as_slice()).unwrap();
    bytes[at..at + index.len()].copy_from_slice(&index);

    let f = AafFolder::new();
    std::fs::write(f.dir.join("Montaje sintético.aaf"), bytes).unwrap();
    let err = f.preview().unwrap_err().to_string();
    assert!(err.contains("duplicate local reference in mobs"), "{err}");
}

/// A FilmCraft-style AAF that references one external mono PCM WAV per channel, written by the
/// shared `craft-aaf` writer around WAVs generated here.
struct MonoWavAaf {
    dir: PathBuf,
}
impl MonoWavAaf {
    fn new(wav_channels: usize) -> Self {
        Self::generate(wav_channels, false)
    }
    fn generate(wav_channels: usize, embedded: bool) -> Self {
        Self::write(wav_channels, embedded, "wav")
    }
    /// One whose sound is in two MXF files that aren't there, each track cutting its own twice.
    fn mxf() -> Self {
        Self::write(1, false, "mxf")
    }
    fn write(wav_channels: usize, embedded: bool, extension: &str) -> Self {
        Self::with_lengths(wav_channels, embedded, extension, [96_000; 2])
    }
    fn with_lengths(wav_channels: usize, embedded: bool, extension: &str, lengths: [i64; 2]) -> Self {
        use craft_aaf::model::{CClip, CItem, CKind, CTrack, Composition, Document, Source};
        use craft_aaf::time::{FrameRate, Tick};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("soundcraft-aaf-mono-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir).unwrap();
        let frames = 96_000;
        let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
        let mut sources = Vec::new();
        let mut tracks = Vec::new();
        for (i, name) in ["Dialogue.A1", "Dialogue.A2"].into_iter().enumerate() {
            let name = format!("{name}.{extension}");
            let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.25; frames]; wav_channels] };
            let path = dir.join(&name);
            if !embedded && extension == "wav" {
                std::fs::write(&path, craft_audio::encode(&audio, &options).unwrap()).unwrap();
            }
            sources.push(Source {
                key: "item:1".into(),
                name,
                kind: CKind::Sound,
                path: (!embedded).then(|| path.display().to_string()),
                channel: None,
                channels: 1,
                file_channels: 1,
                width: 0,
                height: 0,
                frame_rate: FrameRate::FPS_25,
                sample_rate: 48000,
                bits: 16,
                length: Tick::from_units(lengths[i], 48000),
                offset: Tick::ZERO,
                start_tc: None,
                tc_rate: FrameRate::FPS_25,
                embedded: embedded.then(|| (0..frames).flat_map(|n| ((n as i16).wrapping_add(i as i16)).to_le_bytes()).collect()),
                markers: [].into(),
                nested: None,
            });
            let clip = CClip {
                len: Tick::from_units(25, 25),
                source: i,
                start: if embedded { Tick::from_units(73, 48000) } else { Tick::ZERO },
                gain: None,
                name: format!("Cut {}", i + 1),
            };
            tracks.push(CTrack {
                kind: CKind::Sound,
                name: format!("A{}", i + 1),
                number: i as u32 + 1,
                channels: 1,
                items: if embedded {
                    let mut other = clip.clone();
                    other.start = Tick::from_units(4073, 48000);
                    vec![CItem::Clip(clip), CItem::Clip(other)]
                } else if extension == "mxf" {
                    let mut other = clip.clone();
                    other.start = Tick::from_units(16_000, 48000);
                    vec![CItem::Clip(clip), CItem::Filler(Tick::from_units(4, 25)), CItem::Clip(other)]
                } else {
                    vec![CItem::Clip(clip)]
                },
            });
        }
        let composition = Composition {
            name: "Separate mono".into(),
            aaf_mob_id: None,
            rate: FrameRate::FPS_25,
            sample_rate: 48000,
            width: 1920,
            height: 1080,
            start_tc: 0,
            drop: false,
            tracks,
            markers: Vec::new(),
        };
        let doc = Document { compositions: vec![composition], sources, ..Document::default() };
        let identity =
            craft_aaf::Identity { company: "Craft", product: "soundcraft tests", version: "1", platform: "test", product_id: *b"soundcraft-test." };
        let bytes =
            craft_aaf::aaf::write(&doc, &craft_aaf::aaf::WriteOptions { identity, small_sectors: false }, &mut craft_aaf::Report::default()).unwrap();
        std::fs::write(dir.join("Separate mono.aaf"), bytes).unwrap();
        Self { dir }
    }
    fn preview(&self) -> soundcraft_engine::Result<Value> {
        Engine::default().execute("file.preview_aaf", &json!({"path": self.dir.join("Separate mono.aaf"), "media_dir": self.dir}))
    }
}
impl Drop for MonoWavAaf {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A linked WAV that doesn't match its descriptor is refused, and the message names that file, so
/// a turnover of many files says which one to fix.
#[test]
fn a_linked_wav_that_differs_from_its_descriptor_is_named_in_the_error() {
    // The second descriptor declares 72,000 samples; its WAV holds 96,000.
    let f = MonoWavAaf::with_lengths(1, false, "wav", [96_000, 72_000]);
    let err = f.preview().unwrap_err().to_string();
    assert!(err.contains("Dialogue.A2.wav") && !err.contains("Dialogue.A1.wav"), "{err}");
}

/// A composition of linked WAVs with clip gain and a dissolve previews as the shared reader reads
/// it: the gain is bypassed and the dissolve becomes a hard cut, and the preview says both.
#[test]
fn linked_wav_gain_and_dissolves_preview_with_notices() {
    use craft_aaf::model::{CClip, CItem, CTransition, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let CItem::Clip(first) = cut(0, 0, 10) else { unreachable!() };
    let gained = CItem::Clip(CClip { gain: Some(Gain::Constant(0.5)), ..first });
    let dissolve = CItem::Transition(CTransition { len: Tick::from_units(4, 25), cut: Tick::from_units(2, 25), effect: "constant_power".into() });
    f.write(&craft_aaf::model::Document {
        compositions: vec![sound_composition("Processed", FrameRate::FPS_25, vec![gained, dissolve, cut(0, 19200, 10)])],
        sources: vec![f.source("Linked.wav", 96000, false)],
        ..Default::default()
    });
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(p["plan"].get("embedded_aaf").is_none(), "{p}");
    assert_eq!(p["plan"]["tracks"][0]["clips"].as_array().unwrap().len(), 2, "{p}");
    let warnings = format!("{} {}", p["warnings"], p["plan"]["warnings"]);
    assert!(warnings.contains("bypassed") && warnings.contains("hard cuts"), "{warnings}");
}

/// The shared reader checks each edit against its file descriptor's declared length before it
/// looks for the file, so a missing recording whose master clip is longer than its descriptor
/// fails the whole read. The older reader skips missing recordings before that check. Retrying
/// with it keeps the valid audio importable, with the missing file reported.
fn aaf_requiring_the_older_reader() -> DocAaf {
    use craft_aaf::model::{CItem, Document};
    use craft_aaf::time::{FrameRate, Tick};
    use soundcraft_interchange::aaf::{AafOptions, read_turnover_from};
    let f = DocAaf::new();
    let good = f.source("Good.wav", 96000, false);
    // Two sources of one missing file: the first gives the file descriptor 0.2 s, the second a
    // one-second master clip, which its one-second edit uses.
    let short = f.source("Gone.wav", 9600, false);
    std::fs::remove_file(f.dir.join("Gone.wav")).unwrap();
    let long = craft_aaf::model::Source { length: Tick::from_units(48000, 48000), ..short.clone() };
    let items = vec![cut(0, 0, 10), CItem::Filler(Tick::from_units(5, 25)), cut(2, 0, 25)];
    f.write(&Document {
        compositions: vec![sound_composition("Partly missing", FrameRate::FPS_25, items)],
        sources: vec![good, short, long],
        ..Default::default()
    });

    let options = AafOptions { composition: None, base_dir: &f.dir, default_name: "Doc", session_rate: None };
    let mut media = soundcraft_engine::io::LocalMedia { media_dir: Some(std::fs::canonicalize(&f.dir).unwrap()) };
    let shared = read_turnover_from(std::fs::File::open(f.path()).unwrap(), &options, &mut media).unwrap_err().to_string();
    assert!(shared.contains("SourceClip exceeds file length"), "the shared reader alone refuses the file: {shared}");
    f
}

#[test]
fn a_missing_wav_whose_edit_overruns_its_descriptor_imports_through_the_older_reader() {
    let f = aaf_requiring_the_older_reader();
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let plan = &p["plan"];
    let missing: Vec<_> = plan["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).filter(|w| w.starts_with("Missing media")).collect();
    assert!(missing.len() == 1 && missing[0].contains("Gone.wav"), "{missing:?}");
    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": f.dir, "selected": [0]})).unwrap();
    let clips: Vec<_> = e.session().tracks.iter().flat_map(|t| t.clips()).collect();
    assert_eq!(clips.len(), 1, "the Good.wav edit");
    let gone = |s: &soundcraft_model::Source| s.name == "Gone.wav" || std::path::Path::new(&s.path).file_name().is_some_and(|n| n == "Gone.wav");
    assert!(!e.session().sources.iter().any(gone));
}

#[test]
fn the_older_reader_keeps_the_format_of_the_relinked_recording() {
    let f = aaf_requiring_the_older_reader();
    // The original Good.wav still exists with samples of +0.25. The chosen folder
    // has the exact name and descriptor, but its recording is an AIFF at −0.5.
    let folder = f.dir.join("Relinked");
    std::fs::create_dir(&folder).unwrap();
    let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![-0.5; 96000]] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Int16);
    std::fs::write(folder.join("Good.wav"), craft_audio::encode(&audio, &options).unwrap()).unwrap();

    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": folder})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": folder, "selected": [0]})).unwrap();
    let s = e.session();
    assert_eq!(s.sources.len(), 1);
    let source = &s.sources[0];
    assert_eq!(source.format, soundcraft_model::FileFormat::Aiff);
    assert_eq!(s.pool.get(source.id).unwrap().channel(0).unwrap()[0], -0.5);
}

#[test]
fn separate_mono_pcm_wav_aaf_imports_one_mono_track_per_file() {
    let f = MonoWavAaf::new(1);
    let preview = f.preview().unwrap();
    let plan = &preview["plan"];
    let channels: Vec<_> = plan["sources"].as_array().unwrap().iter().map(|s| s["channels"].as_u64().unwrap()).collect();
    assert_eq!(channels, [1, 1]);
    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    assert_eq!(e.session().tracks.len(), 2);
    assert!(e.session().tracks.iter().all(|t| t.channels() == 1 && t.clips().len() == 1));
    let sources: Vec<_> = e.session().tracks.iter().map(|t| t.clips()[0].source()).collect();
    assert_ne!(sources[0], sources[1], "each channel file is its own source");
}

/// A folder link, removed when dropped, also when the test using it panics.
#[cfg(windows)]
struct FolderLink(PathBuf);
#[cfg(windows)]
impl Drop for FolderLink {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

/// `dir` reached the way a mapped drive reaches a share: through a folder link to this computer's
/// own administrative share, so its real path is `\\?\UNC\localhost\…` while the path given
/// is a local one. `None` where links or that share aren't available.
#[cfg(windows)]
fn through_a_share(dir: &std::path::Path) -> Option<FolderLink> {
    let text = dir.to_string_lossy().into_owned();
    let share = PathBuf::from(format!(r"\\localhost\{}$\{}", &text[..1], &text[3..]));
    let link = dir.with_extension("mapped");
    if let Err(e) = std::os::windows::fs::symlink_dir(&share, &link) {
        eprintln!("skipped: cannot link {} to {}: {e}", link.display(), share.display());
        return None;
    }
    let link = FolderLink(link);
    match std::fs::canonicalize(&link.0) {
        Ok(real) if real.to_string_lossy().starts_with(r"\\?\UNC\") => Some(link),
        other => {
            eprintln!("skipped: {} does not reach a share: {other:?}", link.0.display());
            None
        }
    }
}

/// With the roots on a mapped drive, what preview hands back (plan source paths, the embedded
/// preview token) opens again at import, for external WAVs and embedded audio alike. The control
/// channel's local scope isn't played here: the stand-in for a mapped drive is a link to a share,
/// which that scope refuses (a real drive letter isn't a link).
#[cfg(windows)]
#[test]
fn a_plan_previewed_on_a_mapped_drive_imports() {
    for embedded in [false, true] {
        let f = MonoWavAaf::generate(1, embedded);
        let Some(link) = through_a_share(&f.dir) else { return };
        let mapped = &link.0;
        let roots = file_access::AutomationRoots::new(&[mapped], &[]).unwrap();
        let params = json!({"path": mapped.join("Separate mono.aaf"), "media_dir": mapped});
        let result = file_access::confine(roots.as_ref(), || {
            let mut e = Engine::default();
            let preview = e.execute("file.preview_aaf", &params)?;
            e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": mapped, "selected": [0, 1]}))?;
            Ok::<_, soundcraft_engine::EngineError>(e.session().tracks.len())
        });
        drop(link);
        assert_eq!(result.unwrap(), 2, "embedded: {embedded}");
    }
}

/// Recordings in the audio folder of an AAF on a mapped drive import as well: preview names them under the share.
#[cfg(windows)]
#[test]
fn an_aafs_audio_folder_on_a_mapped_drive_imports() {
    let f = AafFolder::new();
    let folder = f.dir.join("Montaje sintético Audio Files");
    std::fs::create_dir(&folder).unwrap();
    for name in ["Diálogo á #1.wav", "Ambiente estéreo.wav"] {
        std::fs::rename(f.dir.join(name), folder.join(name)).unwrap();
    }
    let Some(link) = through_a_share(&f.dir) else { return };
    let mapped = &link.0;
    let mut e = Engine::default();
    let preview = e.execute("file.preview_aaf", &json!({"path": mapped.join("Montaje sintético.aaf"), "media_dir": mapped})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": mapped, "selected": [0, 1]})).unwrap();
    assert_eq!(e.session().sources.len(), 2);
}

/// An AAF on a mapped drive opens at the path given (made absolute), not at its `\\?\UNC\…` real
/// path, so its relative WAV locators are joined onto the folder as given, whose real path is the
/// media folder's `\\?\UNC\…`. They are found in the media folder and not reported as relinked.
#[cfg(windows)]
#[test]
fn relative_locators_of_an_aaf_on_a_mapped_drive_are_found() {
    let f = AafFolder::new();
    let Some(link) = through_a_share(&f.dir) else { return };
    let mapped = &link.0;
    let roots = file_access::AutomationRoots::new(&[mapped], &[]).unwrap();
    let params = json!({"path": mapped.join("Montaje sintético.aaf"), "media_dir": mapped});
    let preview = file_access::confine(roots.as_ref(), || Engine::default().execute("file.preview_aaf", &params)).unwrap();
    let plan = &preview["plan"];
    let warnings: Vec<_> = plan["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert!(!warnings.iter().any(|w| w.starts_with("Missing media")), "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.starts_with("Relinked")), "{warnings:?}");
    assert_eq!(plan["sources"].as_array().unwrap().len(), 2, "{warnings:?}");
}

/// A locator whose name Windows can't hold (a Mac's `Take 1?.wav`) is missing media under roots,
/// as is any other name that isn't in the media folder, and the rest of the composition previews.
#[test]
fn a_locator_with_a_name_windows_cant_hold_is_missing() {
    let f = AafFolder::new();
    let roots = file_access::AutomationRoots::new(&[&f.dir], &[]).unwrap();
    let preview = file_access::confine(roots.as_ref(), || with_locator(&f, "abcdefghijklmnop/Take%201%3F.wav")).unwrap();
    let warnings: Vec<_> = preview["plan"]["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert!(warnings.iter().any(|w| w.starts_with("Missing media") && w.contains("Take 1?.wav")), "{warnings:?}");
    assert_eq!(preview["plan"]["sources"].as_array().unwrap().len(), 1, "{warnings:?}");
}

/// A WAV in the media folder that is a link leading nowhere is missing media under roots, as it
/// is without them, and the rest of the composition still previews.
#[cfg(unix)]
#[test]
fn a_media_folder_link_that_leads_nowhere_is_missing() {
    let f = AafFolder::new();
    let name = "Diálogo á #1.wav";
    std::fs::remove_file(f.dir.join(name)).unwrap();
    std::os::unix::fs::symlink(f.dir.join("gone.wav"), f.dir.join(name)).unwrap();
    let roots = file_access::AutomationRoots::new(&[&f.dir], &[]).unwrap();
    let preview = file_access::confine(roots.as_ref(), || f.preview()).unwrap();
    let warnings: Vec<_> = preview["plan"]["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert!(warnings.iter().any(|w| w.starts_with("Missing media") && w.contains(name)), "{warnings:?}");
    assert_eq!(preview["plan"]["sources"].as_array().unwrap().len(), 1, "{warnings:?}");
}

/// A WAV in the media folder that is a link to a file outside the read roots fails the preview
/// with the roots' reason, not as a missing file.
#[cfg(unix)]
#[test]
fn a_media_folder_link_outside_the_roots_keeps_its_reason() {
    let f = AafFolder::new();
    let outside = Fixture::new();
    let name = "Diálogo á #1.wav";
    std::fs::rename(f.dir.join(name), outside.dir.join(name)).unwrap();
    std::os::unix::fs::symlink(outside.dir.join(name), f.dir.join(name)).unwrap();
    let roots = file_access::AutomationRoots::new(&[&f.dir], &[]).unwrap();
    let err = file_access::confine(roots.as_ref(), || f.preview()).unwrap_err().to_string();
    assert!(err.contains("automation path rejected") && !err.contains("Missing"), "{err}");
}

/// A WAV whose locator names the very file in the media folder, spelt another way than its real
/// path (`file:///C:/…` on Windows; through a folder link elsewhere), isn't reported as relinked.
#[test]
fn a_wav_already_in_the_media_folder_is_not_reported_as_relinked() {
    use craft_aaf::model::Document;
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let source = f.source("Sound.wav", 48000, false);
    #[cfg(unix)]
    let source = {
        let link = f.dir.join("link");
        std::os::unix::fs::symlink(&f.dir, &link).unwrap();
        craft_aaf::model::Source { path: Some(link.join("Sound.wav").display().to_string()), ..source }
    };
    let c = sound_composition("One", FrameRate::FPS_25, vec![cut(0, 0, 10)]);
    f.write(&Document { compositions: vec![c], sources: vec![source], ..Default::default() });
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let warnings: Vec<_> = p["plan"]["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).collect();
    assert_eq!(p["plan"]["sources"].as_array().unwrap().len(), 1, "{warnings:?}");
    assert!(!warnings.iter().any(|w| w.starts_with("Relinked")), "{warnings:?}");
}

#[test]
fn a_pcm_descriptor_whose_channel_count_differs_from_its_wav_is_refused() {
    let f = MonoWavAaf::new(2);
    let err = f.preview().unwrap_err().to_string();
    assert!(err.contains("channel counts differ"), "{err}");
}

#[test]
fn embedded_selection_copies_the_complete_source_and_retains_each_edit_offset() {
    let f = MonoWavAaf::generate(1, true);
    let p = f.preview().unwrap();
    assert_eq!(p["tracks"].as_array().unwrap().len(), 2);
    let mut e = Engine::default();
    let mut plan = p["plan"].clone();
    plan["embedded_aaf"]["bytes"] = json!(0);
    assert!(e.execute("file.import_aaf", &json!({"plan":plan,"media_dir":f.dir,"selected":[1]})).is_err());
    assert!(e.session().tracks.is_empty());
    e.execute("file.import_aaf", &json!({"plan":p["plan"],"media_dir":f.dir,"selected":[1]})).unwrap();
    let t = &e.session().tracks[0];
    assert_eq!(t.name, "A2");
    let clip = &t.clips()[0];
    let pcm = e.session().pool.get(clip.source().unwrap()).unwrap().channel(0).unwrap();
    assert_eq!(t.clips().len(), 2);
    assert_eq!(t.clips()[1].source(), clip.source());
    assert_eq!(e.session().sources.len(), 1);
    assert_eq!((clip.source_offset(), t.clips()[1].source_offset()), (73, 4073));
    assert_eq!(clip.length, 48000);
    assert_eq!(pcm.len(), 96000);
    for (i, sample) in pcm.iter().enumerate() {
        assert_eq!(*sample, f32::from((i as i16).wrapping_add(1)) / 32768.0);
    }
}

/// The sample rate of a composition that [`DocAaf::clock_sound_slots_at_29_97`] changes.
const MARKER: i64 = 47_999;

/// A folder holding one AAF written by the shared `craft-aaf` writer from a document built here.
struct DocAaf {
    dir: PathBuf,
}
impl DocAaf {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("soundcraft-aaf-doc-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir(&dir).unwrap();
        Self { dir }
    }
    fn path(&self) -> PathBuf {
        self.dir.join("Doc.aaf")
    }
    /// A mono 48 kHz 16-bit sound source of `frames`: embedded, or as a WAV written into the folder.
    fn source(&self, name: &str, frames: usize, embedded: bool) -> craft_aaf::model::Source {
        use craft_aaf::time::{FrameRate, Tick};
        let path = self.dir.join(name);
        if !embedded {
            let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.25; frames]] };
            let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
            std::fs::write(&path, craft_audio::encode(&audio, &options).unwrap()).unwrap();
        }
        craft_aaf::model::Source {
            key: format!("item:{name}"),
            name: name.into(),
            kind: craft_aaf::model::CKind::Sound,
            path: (!embedded).then(|| path.display().to_string()),
            channel: None,
            channels: 1,
            file_channels: 1,
            width: 0,
            height: 0,
            frame_rate: FrameRate::FPS_25,
            sample_rate: 48000,
            bits: 16,
            length: Tick::from_units(frames as i64, 48000),
            offset: Tick::ZERO,
            start_tc: None,
            tc_rate: FrameRate::FPS_25,
            embedded: embedded.then(|| (0..frames).flat_map(|n| (n as i16).to_le_bytes()).collect()),
            markers: [].into(),
            nested: None,
        }
    }
    fn write(&self, doc: &craft_aaf::model::Document) {
        let identity =
            craft_aaf::Identity { company: "Craft", product: "soundcraft tests", version: "1", platform: "test", product_id: *b"soundcraft-test." };
        let bytes =
            craft_aaf::aaf::write(doc, &craft_aaf::aaf::WriteOptions { identity, small_sectors: false }, &mut craft_aaf::Report::default()).unwrap();
        std::fs::write(self.path(), bytes).unwrap();
    }
    /// Clocks the written file's sound slots at 29.97 fps, as an editor does. The shared writer
    /// clocks them at the composition's sample rate, so compositions built at [`MARKER`] have that
    /// rate changed in the file: the slots' to 30000/1001, the compositions' to `sample_rate`.
    fn clock_sound_slots_at_29_97(&self, sample_rate: u32) {
        fn replace(bytes: &mut [u8], from: &[u8], to: &[u8]) -> usize {
            let mut count = 0;
            let mut at = 0;
            while let Some(i) = bytes[at..].windows(from.len()).position(|w| w == from) {
                bytes[at + i..at + i + to.len()].copy_from_slice(to);
                at += i + to.len();
                count += 1;
            }
            count
        }
        let rational = |n: i32, d: i32| [n.to_le_bytes(), d.to_le_bytes()].concat();
        let utf16 = |s: String| s.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
        let mut bytes = std::fs::read(self.path()).unwrap();
        assert!(replace(&mut bytes, &rational(MARKER as i32, 1), &rational(30000, 1001)) > 0, "the sound slots' edit rate");
        assert!(replace(&mut bytes, &utf16(MARKER.to_string()), &utf16(sample_rate.to_string())) > 0, "the compositions' sample rate");
        std::fs::write(self.path(), bytes).unwrap();
    }
}
impl Drop for DocAaf {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// A one-track sound composition at `rate` with these items.
fn sound_composition(name: &str, rate: craft_aaf::time::FrameRate, items: Vec<craft_aaf::model::CItem>) -> craft_aaf::model::Composition {
    use craft_aaf::model::{CKind, CTrack, Composition};
    Composition {
        name: name.into(),
        aaf_mob_id: None,
        rate,
        sample_rate: 48000,
        width: 1920,
        height: 1080,
        start_tc: 0,
        drop: false,
        tracks: vec![CTrack { kind: CKind::Sound, name: "A1".into(), number: 1, channels: 1, items }],
        markers: Vec::new(),
    }
}

#[test]
fn filler_only_preview_does_not_ask_to_relink_missing_files() {
    use craft_aaf::model::{CItem, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let composition = sound_composition("Silence", FrameRate::FPS_25, vec![CItem::Filler(Tick::from_units(25, 25))]);
    f.write(&Document { compositions: vec![composition], ..Default::default() });
    let err = existing().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap_err().to_string();
    assert!(!err.is_empty() && !err.contains("Missing media"), "{err}");
}

/// The item with this gain, if it is a clip.
fn with_gain(item: craft_aaf::model::CItem, gain: craft_aaf::model::Gain) -> craft_aaf::model::CItem {
    use craft_aaf::model::{CClip, CItem};
    match item {
        CItem::Clip(c) => CItem::Clip(CClip { gain: Some(gain), ..c }),
        other => other,
    }
}
/// A source that plays the document's first nested composition.
fn nested(f: &DocAaf) -> craft_aaf::model::Source {
    craft_aaf::model::Source { embedded: None, nested: Some(0), ..f.source("Nested", 96000, true) }
}
/// One edit of `frames` (at 25 fps) from `source`, starting `start` samples into it.
fn cut(source: usize, start: i64, frames: i64) -> craft_aaf::model::CItem {
    use craft_aaf::time::Tick;
    craft_aaf::model::CItem::Clip(craft_aaf::model::CClip {
        len: Tick::from_units(frames, 25),
        source,
        start: Tick::from_units(start, 48000),
        gain: None,
        name: format!("Cut {start}"),
    })
}

/// At 29.97 fps a frame is not a whole number of 48 kHz samples, so an edit's rounded timeline edges
/// can span one sample more than the edit lasts. A tail edit whose exact end, rounded once, is the
/// source's end still imports, with its window inside the source: moved back by the sample, or, from
/// the source's first sample, ending one early. A source one sample shorter is a real overrun and is
/// refused.
#[test]
fn a_frame_clocked_tail_edit_that_reaches_its_source_end_imports_and_an_overrun_does_not() {
    use craft_aaf::model::{CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    // Four frames of filler, then two frames from source sample `offset`: exactly 3203.2 samples,
    // whose rounded timeline edges are 3204 samples apart. With `fade`, the second of them fades out.
    let exact = 2.0 * 48000.0 * 1001.0 / 30000.0_f64;
    let import = |offset: i64, frames: usize, fade: bool| {
        let f = DocAaf::new();
        let CItem::Clip(mut tail) = cut(0, offset, 0) else { unreachable!() };
        tail.len = Tick::from_units(2, MARKER);
        let frame = Tick::from_units(1, MARKER);
        let mut items = vec![CItem::Filler(Tick::from_units(4, MARKER)), CItem::Clip(tail)];
        if fade {
            items.push(CItem::Transition(CTransition { len: frame, cut: Tick::ZERO, effect: "constant_power".into() }));
            items.push(CItem::Filler(frame));
        }
        let mut c = sound_composition("NTSC", FrameRate::FPS_29_97, items);
        c.sample_rate = MARKER as u32;
        f.write(&Document { compositions: vec![c], sources: vec![f.source("Embedded", frames, true)], ..Default::default() });
        f.clock_sound_slots_at_29_97(48000);
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let result = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]}));
        (result.map_err(|e| e.to_string()), e.session().tracks.iter().flat_map(|t| t.clips().to_vec()).collect::<Vec<_>>())
    };
    for (offset, want, fade) in [(100, (99, 3204), true), (100, (99, 3204), false), (0, (0, 3203), true), (0, (0, 3203), false)] {
        let source = offset as usize + exact.round() as usize;
        let (fits, clips) = import(offset, source, fade);
        fits.unwrap();
        let [clip] = clips.as_slice() else { panic!("one clip: {clips:?}") };
        assert_eq!((clip.source_offset(), clip.length), want, "from {offset}");
        assert_eq!(clip.source_offset() + clip.length, source as i64, "the clip ends at its source's end");
        // the fade still starts at the fifth frame's rounded edge
        assert_eq!(clip.fade_out.len, if fade { clip.end() - 8008 } else { 0 }, "from {offset}");
        let (overrun, clips) = import(offset, source - 1, fade);
        let err = overrun.unwrap_err();
        assert!(err.contains("outside its source's audio"), "{err}");
        assert!(clips.is_empty(), "nothing is imported");
    }
}

/// A transition into the whole of an edit that ends a sample early, at its source's end (see
/// [`a_frame_clocked_tail_edit_that_reaches_its_source_end_imports_and_an_overrun_does_not`]), fades
/// the whole clip in. A longer one becomes a cut.
#[test]
fn a_fade_into_the_whole_of_a_shortened_frame_clocked_edit_imports() {
    use craft_aaf::model::{CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let frames = |n| Tick::from_units(n, MARKER);
    // Filler, a transition of `fade` frames, then two frames from the first of 3203 samples. The
    // edit starts at the fifth frame, so its rounded timeline edges are 3204 samples apart.
    let import = |fade: i64| {
        let f = DocAaf::new();
        let CItem::Clip(mut tail) = cut(0, 0, 0) else { unreachable!() };
        tail.len = frames(2);
        let transition = CTransition { len: frames(fade), cut: Tick::ZERO, effect: "constant_power".into() };
        let items = vec![CItem::Filler(frames(4 + fade)), CItem::Transition(transition), CItem::Clip(tail)];
        let mut c = sound_composition("NTSC", FrameRate::FPS_29_97, items);
        c.sample_rate = MARKER as u32;
        f.write(&Document { compositions: vec![c], sources: vec![f.source("Embedded", 3203, true)], ..Default::default() });
        f.clock_sound_slots_at_29_97(48000);
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let result = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]}));
        result.map(|_| e.session().tracks[0].clips().to_vec()).map_err(|e| e.to_string())
    };
    for (fade, want) in [(1, 1602), (2, 3203), (3, 3203)] {
        let clips = import(fade).unwrap();
        let [clip] = clips.as_slice() else { panic!("one clip: {clips:?}") };
        assert_eq!((clip.start, clip.source_offset(), clip.length), (6406, 0, 3203));
        assert_eq!((clip.fade_in.len, clip.fade_out.len), (want, 0), "{fade} frames");
    }
}

/// Source offsets through nested compositions add up before they are rounded to samples, so a clip
/// of frame-clocked nests starts where the exact sum does: rounding each 29.97 fps offset is a
/// sample late at 48 kHz and a sample early at 44.1 kHz. A nested edit that ends where its slot
/// does imports, and one a frame past it is refused.
#[test]
fn nested_source_offsets_are_rounded_once() {
    use craft_aaf::model::{CClip, CItem, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let frames = |n: i64| Tick::from_units(n, MARKER);
    // Two frames, each nest offsetting them by one more; the inner slot lasts `slot` frames.
    let import = |rate: u32, slot: i64| {
        let edit = |source: usize, start: i64, len: i64| {
            let item = CItem::Clip(CClip { len: frames(len), source, start: frames(start), gain: None, name: "Nested".into() });
            let mut c = sound_composition(&format!("Level {source}"), FrameRate::FPS_29_97, vec![item]);
            c.sample_rate = MARKER as u32;
            c
        };
        let f = DocAaf::new();
        let nest = |n: usize| {
            let mut s = f.source(&format!("Nest {n}"), 48000, true);
            (s.embedded, s.nested) = (None, Some(n));
            s
        };
        let mut audio = f.source("Embedded", 48000, true);
        audio.sample_rate = rate;
        f.write(&Document {
            compositions: vec![edit(1, 1, 2)],
            nested: vec![edit(2, 1, 10), edit(0, 0, slot)],
            sources: vec![audio, nest(0), nest(1)],
        });
        f.clock_sound_slots_at_29_97(rate);
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let result = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]}));
        result.map(|_| e.session().tracks[0].clips()[0].source_offset()).map_err(|e| e.to_string())
    };
    for rate in [48000, 44100] {
        let exact = (2.0 * f64::from(rate) * 1001.0 / 30000.0).round() as i64;
        assert_eq!(import(rate, 10), Ok(exact), "{rate} Hz");
        assert_eq!(import(rate, 4), Ok(exact), "{rate} Hz, to the end of the nested slot");
        let err = import(rate, 3).unwrap_err();
        assert!(err.contains("outside nested sound slot"), "{err}");
    }
}

/// The embedded reader is chosen by what the chosen composition uses, through nested compositions
/// too: an edit whose embedded media is inside a nested composition still imports it.
#[test]
fn embedded_media_reached_through_a_nested_composition_uses_the_embedded_reader() {
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let mut nested = f.source("Nested", 48000, true);
    (nested.embedded, nested.nested) = (None, Some(0));
    let doc = craft_aaf::model::Document {
        compositions: vec![sound_composition("Outer", FrameRate::FPS_25, vec![cut(1, 0, 25)])],
        nested: vec![sound_composition("Inner", FrameRate::FPS_25, vec![cut(0, 0, 25)])],
        sources: vec![f.source("Embedded", 48000, true), nested],
    };
    f.write(&doc);
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(p["plan"].get("embedded_aaf").is_some(), "{p}");
    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(e.session().tracks.len(), 1);
    assert_eq!(e.session().sources.len(), 1);
}

/// With no picture or timecode clock the reader reports a sound slot's edit rate, the sample rate,
/// as the composition's rate. That is no frame rate: the session keeps its default one and says so.
/// (The shared writer always writes a timecode slot, so the test clocks it at the sample rate, which
/// the reader reports the same way.)
#[test]
fn an_audio_only_composition_clocked_at_its_sample_rate_keeps_the_default_frame_rate() {
    let f = DocAaf::new();
    let doc = craft_aaf::model::Document {
        compositions: vec![sound_composition("Audio only", craft_aaf::time::FrameRate::new(48000, 1), vec![cut(0, 0, 25)])],
        sources: vec![f.source("Embedded", 48000, true)],
        ..Default::default()
    };
    f.write(&doc);
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(p["plan"].get("embedded_aaf").is_some(), "{p}");
    assert!(p["warnings"].as_array().unwrap().iter().any(|w| w.as_str().is_some_and(|w| w.contains("No composition timecode"))), "{p}");
    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(e.session().frame_rate, Session::new("default", SampleRate::new(48000).unwrap()).frame_rate);
}

/// An AAF at 29.97 drop that starts at 01:00:00;00, a frame that begins between two samples, with
/// one edit at its very start, and its preview. Embedded media goes through one reader, a linked WAV
/// through the other.
fn drop_frame_reel(sample_rate: u32, embedded: bool) -> (DocAaf, Value) {
    use craft_aaf::{model::Document, time::FrameRate};
    let f = DocAaf::new();
    let mut c = sound_composition("Reel 1", FrameRate::FPS_29_97, vec![cut(0, 0, 25)]);
    (c.start_tc, c.drop, c.sample_rate) = (107_892, true, sample_rate);
    let mut source = f.source("Reel.wav", 96000, embedded);
    source.sample_rate = sample_rate;
    source.length = craft_aaf::time::Tick::from_units(96000, i64::from(sample_rate));
    if !embedded {
        let audio = AudioBuffer { sample_rate, channels: vec![vec![0.25; 96000]] };
        let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
        std::fs::write(f.dir.join("Reel.wav"), craft_audio::encode(&audio, &options).unwrap()).unwrap();
    }
    f.write(&Document { compositions: vec![c], sources: vec![source], ..Default::default() });
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["plan"].get("embedded_aaf").is_some(), embedded, "the reader this is for");
    (f, p)
}

/// An empty session at 29.97 drop whose start is set to `timecode` as the user sets it.
fn drop_frame_session(sample_rate: u32, timecode: &str) -> Engine {
    let mut e = Engine::new(Session::new("Reel", SampleRate::new(sample_rate).unwrap()));
    e.execute("setup.session", &json!({"frame_rate": "29.97 Drop"})).unwrap();
    e.execute("setup.current_timecode", &json!({"timecode": timecode})).unwrap();
    e
}

/// Issue #3300: the preview showed 00:59:59;29, and the session started there.
#[test]
fn a_drop_frame_start_keeps_its_timecode() {
    for (rate, embedded) in [(44100, false), (48000, false), (44100, true), (48000, true)] {
        let (f, p) = drop_frame_reel(rate, embedded);
        assert_eq!(p["start_timecode"], "01:00:00;00", "{rate} Hz, embedded: {embedded}");
        let mut e = Engine::default();
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        let want = drop_frame_session(rate, "01:00:00;00").session().timecode_start;
        assert_eq!(e.session().timecode_start, want, "{rate} Hz, embedded: {embedded}");
    }
}

/// Issue #3300: absolute mapping into a session at the AAF's own start was refused, as the edit there
/// came out a sample before the session. In a session that starts earlier it came in a frame early.
#[test]
fn a_drop_frame_aaf_lands_at_its_timecode_in_a_session_with_tracks() {
    for (rate, embedded) in [(44100, false), (48000, false), (44100, true), (48000, true)] {
        let (f, p) = drop_frame_reel(rate, embedded);
        for start in ["01:00:00;00", "00:59:52;00"] {
            let mut e = drop_frame_session(rate, start);
            e.execute("track.new", &json!({"name": "Keep"})).unwrap();
            let params = json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0], "mapping": "absolute"});
            e.execute("file.import_aaf", &params).unwrap();
            let s = e.session();
            let at = s.format_position(s.tracks[1].clips()[0].start, TimeFormat::Timecode);
            assert_eq!(at, "01:00:00;00", "{rate} Hz, embedded: {embedded}, session at {start}");
        }
    }
}

/// The session has only pairwise crossfades, so where a clip has no room for both its fades the later
/// one becomes a cut at its cut point, and the notes say so. Fades that fit all stay.
#[test]
fn a_fade_with_no_room_beside_the_one_before_becomes_a_cut() {
    use craft_aaf::model::{CItem, CTransition, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    // Frames of 1920 samples. The cut point is two frames in, so the two sides differ.
    let transition = |frames: i64| {
        CItem::Transition(CTransition { len: Tick::from_units(frames, 25), cut: Tick::from_units(2, 25), effect: "constant_power".into() })
    };
    let import = |fade: i64| {
        let f = DocAaf::new();
        let CItem::Clip(mut last) = cut(0, 38400, 10) else { unreachable!() };
        last.gain = Some(Gain::Varying { linear: true, points: vec![(Tick::ZERO, 0.5), (Tick::from_units(10, 25), 1.0)] });
        let items = vec![cut(0, 0, 10), transition(fade), cut(0, 19200, 10), transition(fade), CItem::Clip(last)];
        let doc = craft_aaf::model::Document {
            compositions: vec![sound_composition("Fades", FrameRate::FPS_25, items)],
            sources: vec![f.source("Embedded", 96000, true)],
            ..Default::default()
        };
        f.write(&doc);
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        let clips: Vec<_> = e.session().tracks[0]
            .clips()
            .iter()
            .map(|c| [c.start, c.end(), c.source_offset(), c.fade_in.len, c.fade_out.len].map(|n| n as f64 / 1920.0))
            .collect();
        // The gain line keeps its place in the audio: two of its ten frames are gone where a cut begins there.
        let clip = &e.session().tracks[0].clips()[2];
        let begins = 10f32.powf((clip.gain_db + clip.gain_env[0].1) / 20.0);
        assert!((begins - if fade > 5 { 0.6 } else { 0.5 }).abs() < 0.01, "{begins}");
        for warnings in [&p["warnings"], &report["warnings"]] {
            assert_eq!(warnings.to_string().contains("become hard cuts (1 occurrences)"), fade > 5, "{warnings}");
        }
        clips
    };
    let fits = import(5);
    assert_eq!(fits, [[0.0, 10.0, 0.0, 0.0, 5.0], [5.0, 15.0, 10.0, 5.0, 5.0], [10.0, 20.0, 20.0, 5.0, 0.0]]);
    // The second fade is from 8 to 14, so its cut is at 10. The clip after it begins two frames into its audio.
    let short = import(6);
    assert_eq!(short, [[0.0, 10.0, 0.0, 0.0, 6.0], [4.0, 10.0, 10.0, 6.0, 0.0], [10.0, 18.0, 22.0, 0.0, 0.0]]);
}

/// A clip as short as each of the fades on its two sides: their cut points meet in its middle, and the clips
/// beside it do too.
#[test]
fn a_clip_wholly_under_two_fades_is_left_out_and_the_rest_comes_in() {
    use craft_aaf::model::{CItem, CTransition};
    use craft_aaf::time::{FrameRate, Tick};
    let fade = || CItem::Transition(CTransition { len: Tick::from_units(6, 25), cut: Tick::from_units(3, 25), effect: "constant_power".into() });
    let f = DocAaf::new();
    f.write(&craft_aaf::model::Document {
        compositions: vec![sound_composition("Fades", FrameRate::FPS_25, vec![cut(0, 0, 10), fade(), cut(0, 19200, 6), fade(), cut(0, 38400, 10)])],
        sources: vec![f.source("Embedded", 96000, true)],
        ..Default::default()
    });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    let clips = e.session().tracks[0].clips();
    assert_eq!(clips.iter().map(|c| [c.start, c.end(), c.source_offset()].map(|n| n / 1920)).collect::<Vec<_>>(), [[0, 7, 0], [7, 14, 23]]);
    for warnings in [&p["warnings"], &report["warnings"]] {
        assert!(warnings.to_string().contains("left out (1 occurrences)"), "{warnings}");
    }
}

/// Imports one track of clips and transitions with `cut` points, all in frames: of 25 fps from an AAF, or of 2997/100
/// from an OMF that counts in them. Returns each clip as start,
/// end, source offset, fade in and fade out in frames, the notes, and the track's channels.
fn import_fades(omf: bool, channels: u16, items: &[Faded]) -> (Vec<[i64; 5]>, String, soundcraft_model::ChannelFormat) {
    use craft_aaf::model::{CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let rate = if omf { FrameRate { num: 2997, den: 100 } } else { FrameRate::FPS_25 };
    // The shared writer counts in samples, so an OMF is written with a frame as a sample at the rate MARKER, and that
    // rate is changed in the file.
    let ticks = |frames: i64| if omf { Tick::from_units(frames, MARKER) } else { Tick::from_units(frames * rate.den, rate.num) };
    // Each clip begins 20 frames further into the source.
    let mut at = 0;
    let items = items.iter().map(|item| match *item {
        Faded::Gap(len) => CItem::Filler(ticks(len)),
        Faded::Clip(len) => {
            let CItem::Clip(mut clip) = cut(0, 0, 1) else { unreachable!() };
            (clip.len, clip.start) = (ticks(len), ticks(at));
            at += 20;
            CItem::Clip(clip)
        }
        Faded::Fade(len, cut) => CItem::Transition(CTransition { len: ticks(len), cut: ticks(cut), effect: "constant_power".into() }),
    });
    let f = DocAaf::new();
    let mut source = f.source("Embedded", 192_000, true);
    (source.channels, source.file_channels) = (u32::from(channels), u32::from(channels));
    let mut composition = sound_composition("Fades", rate, items.collect());
    composition.sample_rate = if omf { MARKER as u32 } else { 48000 };
    let doc = Document { compositions: vec![composition], sources: vec![source], ..Default::default() };
    let path = if omf {
        let path = write_omf(&f, &doc);
        let mut bytes = std::fs::read(&path).unwrap();
        let rational = |n: i32, d: i32| [n.to_be_bytes(), d.to_be_bytes()].concat();
        let slots: Vec<usize> = (0..bytes.len() - 8).filter(|&i| bytes[i..i + 8] == rational(MARKER as i32, 1)).collect();
        assert!(!slots.is_empty(), "the sound slot's edit rate");
        slots.into_iter().for_each(|i| bytes[i..i + 8].copy_from_slice(&rational(2997, 100)));
        std::fs::write(&path, bytes).unwrap();
        path
    } else {
        f.write(&doc);
        f.path()
    };
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert!(report["warnings"].to_string().contains(p["warnings"].to_string().trim_matches(['[', ']'])), "the preview says the same: {p} {report}");
    let frames = |samples: i64| (samples as f64 * rate.num as f64 / rate.den as f64 / 48_000.0).round() as i64;
    let track = &e.session().tracks[0];
    for pair in track.clips().windows(2) {
        assert_eq!(pair[0].end() - pair[1].start, pair[1].fade_in.len, "clips meet, or overlap by their crossfade");
    }
    let clips = track.clips().iter().map(|c| [c.start, c.end(), c.source_offset(), c.fade_in.len, c.fade_out.len].map(frames)).collect();
    (clips, report["warnings"].to_string(), track.format)
}

#[derive(Clone, Copy)]
enum Faded {
    Gap(i64),
    Clip(i64),
    /// Its length and its cut point.
    Fade(i64, i64),
}

/// A clip shorter than what the cuts beside it take is left out, and the clips around it meet at one cut.
#[test]
fn cuts_that_take_more_than_a_clip_leave_it_out_and_the_rest_comes_in() {
    use Faded::{Clip, Fade};
    let cases: [(&[Faded], &[[i64; 5]], bool); 4] = [
        (&[Clip(10), Fade(6, 3), Clip(4), Fade(6, 3), Clip(10)], &[[0, 7, 0, 0, 0], [7, 12, 45, 0, 0]], true),
        (&[Clip(10), Fade(8, 8), Clip(10), Fade(8, 0), Clip(10)], &[[0, 10, 0, 0, 0], [10, 14, 46, 0, 0]], true),
        // The cut point lies past the end of the clip after it.
        (&[Clip(10), Fade(6, 3), Clip(2)], &[[0, 6, 0, 0, 0]], true),
        // The fade begins before the timeline does.
        (&[Clip(4), Fade(6, 3), Clip(10)], &[[0, 1, 0, 0, 0], [1, 8, 23, 0, 0]], false),
    ];
    for (items, want, left_out) in cases {
        let (clips, notes, _) = import_fades(false, 1, items);
        assert_eq!(clips, want);
        assert_eq!(notes.contains("left out (1 occurrences)"), left_out, "{notes}");
    }
}

/// OMF's 29.97 fps has no whole ticks in a frame, so lengths that add up exactly in frames can be a tick apart.
#[test]
fn fades_that_fit_exactly_in_a_2997_over_100_omf_stay_and_covered_clips_are_noted() {
    use Faded::{Clip, Fade};
    let import = |items: &[Faded]| import_fades(true, 1, items);
    let (clips, notes, _) = import(&[Clip(10), Fade(4, 2), Clip(8), Fade(4, 2), Clip(10)]);
    assert_eq!(clips, [[0, 10, 0, 0, 4], [6, 14, 20, 4, 4], [10, 20, 40, 4, 0]]);
    assert!(!notes.contains("hard cuts"), "{notes}");
    for items in [[Clip(10), Fade(4, 2), Clip(4), Fade(3, 1), Clip(10)], [Clip(10), Fade(2, 1), Clip(3), Fade(4, 2), Clip(10)]] {
        let (clips, notes, _) = import(&items);
        assert_eq!(clips.len(), 2);
        assert!(notes.contains("left out (1 occurrences)"), "{notes}");
    }
}

#[test]
fn a_stereo_track_whose_clips_are_all_left_out_stays_stereo() {
    use Faded::{Clip, Fade, Gap};
    let (clips, _, format) = import_fades(false, 2, &[Gap(10), Clip(10), Fade(20, 0), Clip(10)]);
    assert_eq!((clips.len(), format), (0, soundcraft_model::ChannelFormat::Stereo));
}

/// A fade from or into silence that doesn't fit takes nothing from its clip: nothing else would sound there.
#[test]
fn a_fade_beside_a_gap_that_does_not_fit_is_shortened_and_its_clip_stays_whole() {
    use Faded::{Clip, Fade, Gap};
    let cases: [(&[Faded], [i64; 5]); 2] =
        [(&[Gap(20), Fade(6, 3), Clip(10), Fade(6, 3), Gap(20)], [14, 24, 0, 6, 4]), (&[Gap(20), Clip(4), Fade(6, 2), Gap(20)], [20, 24, 0, 0, 4])];
    for (items, want) in cases {
        let (clips, notes, _) = import_fades(false, 1, items);
        assert_eq!(clips, [want]);
        assert!(notes.contains("are shortened (1 occurrences)") && !notes.contains("hard cuts"), "{notes}");
    }
}

/// A fade into a gap shorter than it runs into the next clip, which then comes in after it, and a note says so.
#[test]
fn a_fade_longer_than_the_gap_after_it_is_noted_when_the_next_clip_starts_later() {
    use Faded::{Clip, Fade, Gap};
    let (clips, notes, _) = import_fades(false, 1, &[Clip(10), Fade(6, 3), Gap(2), Clip(10)]);
    assert_eq!(clips, [[0, 10, 0, 0, 6], [10, 16, 24, 0, 0]]);
    assert!(notes.contains("are shortened (1 occurrences)"), "{notes}");
}

/// One such fade is one place in the note, however many clips after it come in later or are left out.
#[test]
fn a_fade_that_reaches_over_several_clips_is_noted_once() {
    use Faded::{Clip, Fade, Gap};
    let (clips, notes, _) = import_fades(false, 1, &[Clip(10), Fade(8, 4), Gap(1), Clip(2), Clip(2), Clip(10)]);
    assert_eq!(clips.iter().map(|c| (c[0], c[1])).collect::<Vec<_>>(), [(0, 10), (10, 17)]);
    assert!(notes.contains("are shortened (1 occurrences)"), "{notes}");
}

/// A fade into a gap shorter than it is counted with the fade in after the gap that it delays, and a fade in that
/// the gap before it is too short for is counted too.
#[test]
fn every_fade_beside_a_gap_that_does_not_fit_is_noted() {
    use Faded::{Clip, Fade, Gap};
    let cases: [(&[Faded], &str); 3] = [
        (&[Clip(10), Fade(8, 4), Gap(1), Fade(1, 0), Clip(10)], "are shortened (2 occurrences)"),
        (&[Gap(2), Fade(6, 3), Clip(10)], "are shortened (1 occurrences)"),
        // The fade out fits its gap. Only the fade in is too long for it, and it delays the clip.
        (&[Clip(10), Fade(1, 0), Gap(1), Fade(2, 1), Clip(10)], "are shortened (1 occurrences)"),
    ];
    for (items, note) in cases {
        let (_, notes, _) = import_fades(false, 1, items);
        assert!(notes.contains(note), "{notes}");
    }
}

/// A clip left out adds no audio, so a source that the import can't resolve doesn't refuse the track that has it.
#[test]
fn a_clip_left_out_with_a_source_that_needs_several_edits_does_not_refuse_its_track() {
    use craft_aaf::model::{CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let fade = || CItem::Transition(CTransition { len: Tick::from_units(6, 25), cut: Tick::from_units(3, 25), effect: "constant_power".into() });
    let f = DocAaf::new();
    f.write(&Document {
        compositions: vec![sound_composition("Fades", FrameRate::FPS_25, vec![cut(0, 0, 10), fade(), cut(1, 0, 4), fade(), cut(0, 38400, 10)])],
        nested: vec![sound_composition("Inner", FrameRate::FPS_25, vec![cut(0, 0, 10), cut(0, 9600, 10)])],
        sources: vec![f.source("Embedded", 96000, true), nested(&f)],
    });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["tracks"][0]["importable"], json!(true), "{p}");
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(e.session().tracks[0].clips().len(), 2);
}

/// The preview labels a track with the channels of the clips that come in, as the import creates it, not of a clip left out.
#[test]
fn the_preview_labels_a_track_by_the_clips_that_come_in() {
    use craft_aaf::model::{CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let fade = || CItem::Transition(CTransition { len: Tick::from_units(6, 25), cut: Tick::from_units(3, 25), effect: "constant_power".into() });
    let f = DocAaf::new();
    let mut stereo = f.source("Stereo", 48000, true);
    (stereo.channels, stereo.file_channels) = (2, 2);
    stereo.embedded = Some((0..2 * 48000).flat_map(|n| (n as i16).to_le_bytes()).collect());
    let items = vec![cut(0, 0, 10), fade(), cut(1, 0, 4), fade(), cut(0, 38400, 10)];
    f.write(&Document {
        compositions: vec![sound_composition("Mixed", FrameRate::FPS_25, items)],
        sources: vec![f.source("Embedded", 96000, true), stereo],
        ..Default::default()
    });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(e.session().tracks[0].format, soundcraft_model::ChannelFormat::Mono);
    assert_eq!(p["tracks"][0]["channels"], json!(1), "{p}");
}

/// A track that nothing comes in on, and that has no mono or stereo clip to take its format from, comes in as mono,
/// and the preview says so.
#[test]
fn the_preview_labels_a_track_that_nothing_comes_in_on_as_mono() {
    use craft_aaf::model::{CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let fade = CItem::Transition(CTransition { len: Tick::from_units(20, 25), cut: Tick::ZERO, effect: "constant_power".into() });
    let f = DocAaf::new();
    let mut surround = f.source("Surround", 48000, true);
    (surround.channels, surround.file_channels) = (6, 6);
    surround.embedded = Some((0..6 * 48000).flat_map(|n| (n as i16).to_le_bytes()).collect());
    // Two clips that cover each other are both left out.
    let items = vec![CItem::Filler(Tick::from_units(10, 25)), cut(0, 0, 10), fade, cut(0, 0, 10)];
    let mut composition = sound_composition("Nothing", FrameRate::FPS_25, items);
    let mut empty = composition.tracks[0].clone();
    (empty.number, empty.items) = (2, vec![CItem::Filler(Tick::from_units(10, 25))]);
    composition.tracks.push(empty);
    f.write(&Document { compositions: vec![composition], sources: vec![surround], ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
    for (track, preview) in e.session().tracks.iter().zip(p["tracks"].as_array().unwrap()) {
        assert_eq!(track.format, soundcraft_model::ChannelFormat::Mono);
        assert_eq!(preview["channels"], json!(track.channels()), "{p}");
    }
}

/// A hard cut in place of a fade takes as many samples off the clip as its start moves by, also where a frame isn't
/// a whole number of samples: what is left of the clip plays where it did.
#[test]
fn a_cut_at_2997_fps_keeps_the_rest_of_its_clip_in_place() {
    use craft_aaf::model::{CClip, CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let frames = |n: i64| Tick::from_units(n, MARKER);
    let place = |fade: Option<(i64, i64)>| {
        let f = DocAaf::new();
        let clip = |start: i64, len: i64| match cut(0, start, 1) {
            CItem::Clip(c) => CItem::Clip(CClip { len: frames(len), ..c }),
            other => other,
        };
        let mut items = vec![clip(0, 14)];
        match fade {
            Some((len, at)) => items.push(CItem::Transition(CTransition { len: frames(len), cut: frames(at), effect: String::new() })),
            // The same place without a fade, for where the clip's own start is.
            None => items = vec![clip(0, 8)],
        }
        items.push(clip(0, 4));
        let sources = vec![f.source("Embedded", 96_000, true)];
        let mut c = sound_composition("Cut", FrameRate::FPS_29_97, items);
        c.sample_rate = MARKER as u32;
        f.write(&Document { compositions: vec![c], sources, ..Default::default() });
        f.clock_sound_slots_at_29_97(48000);
        let mut e = existing();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        let track = e.session().tracks.last().unwrap();
        let clip = track.clips().last().unwrap();
        (clip.start, clip.source_offset())
    };
    let (whole, trimmed) = (place(None), place(Some((6, 1))));
    assert!(trimmed.0 > whole.0);
    assert_eq!(trimmed.1 - whole.1, trimmed.0 - whole.0);
}

/// The preview counts the clips that come in, without the ones left out under two cuts.
#[test]
fn the_preview_counts_the_clips_that_come_in() {
    use craft_aaf::model::{CItem, CTransition, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let fade = || CItem::Transition(CTransition { len: Tick::from_units(6, 25), cut: Tick::from_units(3, 25), effect: "constant_power".into() });
    let f = DocAaf::new();
    let compositions = vec![sound_composition("Short", FrameRate::FPS_25, vec![cut(0, 0, 10), fade(), cut(0, 0, 4), fade(), cut(0, 0, 10)])];
    f.write(&Document { compositions, sources: vec![f.source("Embedded", 96000, true)], ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(p["tracks"][0]["clips"], e.session().tracks[0].clips().len());
}

/// The preview and the import say a transition becomes an equal-power fade, or a second gain line on
/// one edit is bypassed, only for tracks that have one.
#[test]
fn approximation_notices_appear_only_for_the_transitions_and_gain_lines_a_file_has() {
    use craft_aaf::model::{CItem, CTransition, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    let ramp = || Gain::Varying { linear: true, points: vec![(Tick::ZERO, 0.5), (Tick::from_units(10, 25), 1.0)] };
    let notices = |items: Vec<CItem>| {
        let f = DocAaf::new();
        let doc = craft_aaf::model::Document {
            compositions: vec![sound_composition("Notices", FrameRate::FPS_25, items)],
            sources: vec![f.source("Embedded", 96000, true), nested(&f)],
            nested: vec![sound_composition("Inner", FrameRate::FPS_25, vec![with_gain(cut(0, 0, 10), ramp())])],
        };
        f.write(&doc);
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let strings = |v: &Value| v.as_array().unwrap().iter().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
        let preview = strings(&p["warnings"]);
        let imported = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        let has = |w: &[String], text: &str| w.iter().any(|w| w.contains(text));
        let report = strings(&imported["warnings"]);
        let found = |text: &str| (has(&preview, text), has(&report, text));
        (found("equal-power"), found("gain lines inside a nested clip"))
    };
    let fade = |effect: &str| CItem::Transition(CTransition { len: Tick::from_units(4, 25), cut: Tick::from_units(2, 25), effect: effect.into() });

    let plain = notices(vec![with_gain(cut(0, 0, 10), Gain::Constant(0.5)), CItem::Filler(Tick::from_units(5, 25)), cut(0, 19200, 10)]);
    assert_eq!(plain, ((false, false), (false, false)), "hard cuts, a gap and static gain need no notice");

    let faded = notices(vec![cut(0, 0, 10), fade("constant_power"), cut(0, 19200, 10)]);
    assert_eq!(faded, ((true, true), (false, false)));
    let straight = notices(vec![cut(0, 0, 10), fade("linear"), cut(0, 19200, 10)]);
    assert_eq!(straight, ((false, false), (false, false)), "a named curve is kept");

    let ramped = notices(vec![with_gain(cut(0, 0, 10), ramp())]);
    assert_eq!(ramped, ((false, false), (false, false)), "a gain line is kept");
    let inside = notices(vec![with_gain(cut(1, 0, 10), Gain::Constant(0.5))]);
    assert_eq!(inside, ((false, false), (false, false)), "a static gain on a nested gain line is kept");
    let twice = notices(vec![with_gain(cut(1, 0, 10), ramp())]);
    assert_eq!(twice, ((false, false), (true, true)), "one line of two is not");
}

/// Each track uses just the start of a nested clip, but preparing its line
/// still visits all its points. Together the tracks exceed one request's limit.
#[test]
fn embedded_gain_work_is_shared_across_tracks_in_preview_and_import() {
    use craft_aaf::model::{CKind, CTrack, Document, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut nested = f.source("Inner", 48000, true);
    (nested.embedded, nested.nested) = (None, Some(0));
    // Preparing 400 copies costs 36,864,000 units even before drawing.
    let points = (0..6144).map(|i| (Tick::from_units(i, 6144), 0.5)).collect();
    let inner = sound_composition("Inner", FrameRate::FPS_25, vec![with_gain(cut(0, 0, 25), Gain::Varying { linear: true, points })]);
    let mut top = sound_composition("Reel", FrameRate::FPS_25, vec![cut(1, 0, 1)]);
    for number in 2..=401 {
        let source = if number == 401 { 0 } else { 1 };
        top.tracks.push(CTrack { kind: CKind::Sound, name: format!("A{number}"), number, channels: 1, items: vec![cut(source, 0, 1)] });
    }
    f.write(&Document { compositions: vec![top], nested: vec![inner], sources: vec![f.source("Audio", 48000, true), nested] });
    let mut e = existing();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let tracks = p["tracks"].as_array().unwrap();
    assert_eq!(tracks[0]["importable"], true, "{}", tracks[0]);
    assert_eq!(tracks[399]["importable"], false, "{}", tracks[399]);
    assert_eq!(tracks[399]["preview_incomplete"], true);
    assert!(tracks[399]["problem"].as_str().unwrap().contains("may fit"));
    assert!(p["warnings"].as_array().unwrap().iter().any(|w| w.as_str().is_some_and(|text| text.contains("markers only once"))));
    assert_eq!(tracks[400]["importable"], true);
    let params = |selected: Vec<usize>| json!({"plan":p["plan"], "media_dir":f.dir, "selected":selected});
    let before = e.session().to_json().unwrap();
    let error = e.execute("file.import_aaf", &params((0..400).collect())).unwrap_err().to_string();
    assert!(error.contains("clip gain") && error.contains(tracks[399]["problem"].as_str().unwrap()), "{error}");
    assert_eq!(e.session().to_json().unwrap(), before);
    e.execute("file.import_aaf", &params(vec![399, 400])).unwrap();
    assert_eq!(e.session().tracks.len(), 3);
}

/// A file that shares nested compositions among many clips previews promptly: the reader shares a
/// nested composition among every clip that uses it, so the embedded-media check must not walk
/// every path (20 clips per level over 8 levels is 20^8 of them).
#[test]
fn shared_nested_compositions_do_not_make_the_embedded_check_exponential() {
    use craft_aaf::model::{CItem, CKind, CTrack};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let levels = 8;
    // source k is nested composition k; the last level holds only a gap
    let mut sources: Vec<_> = (0..levels)
        .map(|k| {
            let mut s = f.source(&format!("Level {k}"), 48000 * 20, true);
            (s.embedded, s.nested) = (None, Some(k));
            s
        })
        .collect();
    sources.push(f.source("Embedded", 48000, true));
    let nested = (0..levels)
        .map(|k| {
            let items = if k + 1 < levels { (0..20).map(|_| cut(k + 1, 0, 1)).collect() } else { vec![CItem::Filler(Tick::from_units(1, 25))] };
            sound_composition(&format!("Level {k}"), FrameRate::FPS_25, items)
        })
        .collect();
    // the nested track is looked at before the track with the embedded clip
    let mut top = sound_composition("Top", FrameRate::FPS_25, (0..20).map(|_| cut(0, 0, 1)).collect());
    top.tracks.push(CTrack { kind: CKind::Sound, name: "A2".into(), number: 2, channels: 1, items: vec![cut(levels, 0, 25)] });
    f.write(&craft_aaf::model::Document { compositions: vec![top], nested, sources });
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(p["plan"].get("embedded_aaf").is_some(), "{p}");
}

/// A composition can be chosen by its MobID as craft-aaf gives it (hex) or as the external reader
/// lists it (a SMPTE URN), and the two name the same composition for both readers.
#[test]
fn a_composition_is_chosen_by_its_hex_or_smpte_mob_id_in_either_reader() {
    let urn_of = |dir: &PathBuf| {
        let bytes = std::fs::read(dir.join("Separate mono.aaf")).unwrap();
        let doc = craft_aaf::aaf::read(&bytes, &mut craft_aaf::Report::default()).unwrap();
        let hex = doc.compositions[0].aaf_mob_id.clone().unwrap();
        (soundcraft_interchange::aaf::mob_urn_from_hex(&hex).unwrap(), hex)
    };
    let preview = |dir: &PathBuf, id: &str| {
        Engine::default().execute("file.preview_aaf", &json!({"path": dir.join("Separate mono.aaf"), "media_dir": dir, "composition": id}))
    };
    // external WAVs: the external reader is given the URN, whichever form was chosen
    let external = MonoWavAaf::new(1);
    let (urn, hex) = urn_of(&external.dir);
    for id in [urn, hex] {
        assert!(preview(&external.dir, &id).unwrap()["plan"].get("embedded_aaf").is_none(), "{id}");
    }
    // embedded media: the embedded reader takes either form
    let embedded = MonoWavAaf::generate(1, true);
    let (urn, hex) = urn_of(&embedded.dir);
    for id in [urn, hex] {
        assert!(preview(&embedded.dir, &id).unwrap()["plan"].get("embedded_aaf").is_some(), "{id}");
    }
}

/// The embedded preview counts the sources the composition's sound edits use, as the external
/// preview does, not every embedded source the file holds (here an embedded picture source too).
#[test]
fn the_embedded_preview_counts_only_the_sources_its_sound_edits_use() {
    use craft_aaf::model::{CItem, CKind, CTrack};
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let mut c = sound_composition("Picture and sound", FrameRate::FPS_25, vec![cut(0, 0, 10), cut(0, 9600, 10)]);
    c.tracks.push(CTrack { kind: CKind::Picture, name: "V1".into(), number: 1, channels: 0, items: vec![cut(1, 0, 10)] });
    let mut picture = f.source("Embedded picture", 48000, true);
    picture.kind = CKind::Picture;
    f.write(&craft_aaf::model::Document {
        compositions: vec![c],
        sources: vec![f.source("Embedded sound", 48000, true), picture],
        ..Default::default()
    });
    let file = std::fs::File::open(f.path()).unwrap();
    let preview = craft_aaf::aaf::preview::Preview::open(file, &Default::default(), &mut craft_aaf::Report::default()).unwrap();
    let doc = preview.document();
    let embedded = (0..doc.sources.len()).filter(|&i| preview.is_embedded(i)).count();
    let sound: std::collections::HashSet<_> = doc.compositions[0]
        .tracks
        .iter()
        .filter(|t| t.kind == CKind::Sound)
        .flat_map(|t| &t.items)
        .filter_map(|i| if let CItem::Clip(cl) = i { Some(cl.source) } else { None })
        .collect();
    assert!(sound.len() < embedded, "the file embeds more than the sound edits use");
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(p["plan"].get("embedded_aaf").is_some(), "{p}");
    assert_eq!(p["sources"].as_u64(), Some(sound.len() as u64), "{p}");
}

/// A song with sound inside the AAF, in a WAV, in an MXF recording and, on its last track, both inside and in the WAV.
fn mixed_storage() -> DocAaf {
    use craft_aaf::model::{CItem, CKind, CTrack, CTransition, Document, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut take = f.source("Take.mxf", 1, false);
    std::fs::remove_file(f.dir.join("Take.mxf")).unwrap();
    take.length = Tick::from_units(96_000, 48000);
    let sources = vec![f.source("Inside", 96_000, true), f.source("Beside.wav", 96_000, false), take];
    let track = |n: u32, name: &str, items| CTrack { kind: CKind::Sound, name: name.into(), number: n, channels: 1, items };
    let dissolve = CItem::Transition(CTransition { len: Tick::from_units(4, 25), cut: Tick::from_units(2, 25), effect: String::new() });
    let mut c = sound_composition("Mixed storage", FrameRate::FPS_25, vec![cut(0, 4800, 10)]);
    c.tracks.extend([
        track(2, "Wav", vec![CItem::Filler(Tick::from_units(5, 25)), with_gain(cut(1, 9600, 10), Gain::Constant(0.5))]),
        track(3, "Mxf", vec![cut(2, 19_200, 10)]),
        track(4, "Both", vec![cut(0, 0, 10), dissolve, cut(1, 9600, 10), cut(0, 24_000, 5)]),
    ]);
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    f
}

/// A song that has some of its audio inside the AAF and some in separate files comes in whole: each clip at its place,
/// with its handles, gain and fades, also where one track has both. The MXF recording stays linked.
#[cfg(any(unix, windows))]
#[test]
fn a_song_with_audio_inside_and_beside_the_aaf_brings_in_every_track() {
    use craft_media::mxf::{OpAtomPcm, PackageIds, Umid, write_opatom_pcm};
    let f = mixed_storage();
    let named = craft_aaf::aaf::read_with_file_references(&std::fs::read(f.path()).unwrap(), &Default::default(), &mut Default::default()).unwrap();
    let at = named.document.sources.iter().position(|s| s.name.starts_with("Take")).unwrap();
    let ids = PackageIds { file: Umid(named.file_references[&at].file_package_umid), ..PackageIds::from_seed("mixed", "take") };
    let opts = OpAtomPcm { sample_rate: 48000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
    std::fs::write(f.dir.join("Take.mxf"), write_opatom_pcm(&opts, &vec![-2_097_152; 96_000]).unwrap()).unwrap();

    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let tracks = p["tracks"].as_array().unwrap();
    assert!(tracks.iter().all(|t| t["importable"] == json!(true)), "{p}");
    assert_eq!(tracks[3]["storage"], json!({"embedded": 2, "wav": 1, "mxf": 0, "offline": 0}), "{p}");
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2, 3]})).unwrap();
    assert_eq!((&report["linked"], &report["offline"], &report["sources"]), (&json!(1), &json!([]), &json!(3)), "{report}");
    assert!(report["warnings"].to_string().contains("Clips of Both: 2 inside the AAF, 1 in WAV files"), "{report}");

    let s = e.session();
    let clips = |t: usize| s.tracks[t].clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect::<Vec<_>>();
    assert_eq!(clips(0), [(0, 19_200, 4800)]);
    assert_eq!(clips(1), [(9600, 19_200, 9600)]);
    assert_eq!(clips(2), [(0, 19_200, 19_200)]);
    assert_eq!(clips(3), [(0, 19_200, 0), (11_520, 19_200, 9600), (30_720, 9600, 24_000)]);
    let both = s.tracks[3].clips();
    assert_eq!((both[0].fade_out.len, both[1].fade_in.len), (7680, 7680), "the crossfade goes from one to the other");
    assert!((s.tracks[1].clips()[0].gain_db + 6.02).abs() < 0.01);
    // What each clip plays: the sound inside counts up, the WAV holds 0.25 and the recording -0.25.
    let first = |t: usize, c: usize| {
        let clip = &s.tracks[t].clips()[c];
        s.pool.get(clip.source().unwrap()).unwrap().buffer.channels[0][clip.source_offset() as usize]
    };
    assert!((first(0, 0) - 4800.0 / 32768.0).abs() < 1e-3 && (first(3, 2) - 24_000.0 / 32768.0).abs() < 1e-3);
    assert!((first(1, 0) - 0.25).abs() < 1e-3 && first(1, 0) == first(3, 1) && (first(2, 0) + 0.25).abs() < 1e-3);
}

/// A file that isn't there never holds back the tracks whose audio is inside the AAF: its clips stay, say so, and play once
/// it is back.
#[test]
fn missing_files_never_hold_back_the_audio_inside_the_aaf() {
    let f = mixed_storage();
    let (wav, away) = (f.dir.join("Beside.wav"), f.dir.join("Away.wav"));
    std::fs::rename(&wav, &away).unwrap();
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let tracks = p["tracks"].as_array().unwrap();
    let state: Vec<_> = tracks.iter().map(|t| (t["importable"] == json!(true), t["storage"]["offline"].as_u64())).collect();
    assert_eq!(state, [(true, Some(0)), (true, Some(1)), (true, Some(1)), (true, Some(1))], "{p}");
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2, 3]})).unwrap();
    assert_eq!(report["offline"].as_array().unwrap().len(), 2, "{report}");
    let notes = |v: &Value| v["warnings"].as_array().unwrap().iter().filter(|w| w.to_string().contains("Clips of ")).cloned().collect::<Vec<_>>();
    assert!(notes(&report).contains(&json!("Clips of Mxf: 1 in MXF recordings, 1 offline")), "{report}");
    assert_eq!(notes(&report), notes(&p), "the report says of each track what the preview does");
    let s = e.session();
    assert_eq!(s.tracks.iter().map(|t| t.clips().len()).collect::<Vec<_>>(), [1, 1, 1, 3]);
    let there = |s: &Session, t: usize, c: usize| s.pool.contains(s.tracks[t].clips()[c].source().unwrap());
    assert!(there(s, 0, 0) && there(s, 3, 0) && !there(s, 3, 1) && !there(s, 2, 0));

    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    let session = json!({"path": f.dir.join("Saved").join("Song.scraft")});
    e.execute("session.save", &session).unwrap();
    std::fs::rename(&away, &wav).unwrap();
    let mut back = Engine::default();
    let opened = back.execute("session.open", &session).unwrap();
    assert!(there(back.session(), 1, 0) && there(back.session(), 3, 1), "{opened}");
}

/// A song none of whose tracks can come in still says that it has separate files, so that another folder can be chosen.
#[test]
fn a_song_kept_out_by_a_separate_file_says_that_it_has_some() {
    use craft_aaf::model::Document;
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let sources = vec![f.source("Inside", 48_000, true), f.source("Beside.wav", 48_000, false)];
    let song = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 10), cut(1, 0, 10)]);
    f.write(&Document { compositions: vec![song], sources, ..Default::default() });
    let wav = f.dir.join("Beside.wav");
    let whole = std::fs::read(&wav).unwrap();
    std::fs::write(&wav, &whole[..whole.len() / 2]).unwrap();
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!((&p["tracks"][0]["importable"], &p["separate_files"]), (&json!(false), &json!(true)), "{p}");
}

/// What the rest of the song tells of a missing WAV holds also when only some of its tracks are chosen, and through
/// another missing WAV, whichever comes first in the file.
#[test]
fn a_track_the_preview_offers_comes_in_without_the_others() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let sources = vec![f.source("Inside", 48_000, true), f.source("Last.wav", 48_000, false), f.source("Between.wav", 48_000, false)];
    let mut song = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 10), cut(2, 0, 10)]);
    for (number, name, items) in [(2, "Two files", vec![cut(2, 0, 10), cut(1, 0, 10)]), (3, "One file", vec![cut(1, 0, 10)])] {
        song.tracks.push(CTrack { kind: CKind::Sound, name: name.into(), number, channels: 1, items });
    }
    f.write(&Document { compositions: vec![song], sources, ..Default::default() });
    const CHANNELS: u16 = 0x3d07;
    const PHYSICAL_TRACK: u16 = 0x4804;
    edit_properties(&f.path(), |props| {
        let all = props.len();
        // The audio inside keeps its channels: it has no file name.
        let linked = props.iter().any(|p| p.0 == 0x2f01);
        props.retain(|p| p.0 != PHYSICAL_TRACK && !(linked && p.0 == CHANNELS));
        props.len() < all
    });
    for name in ["Last.wav", "Between.wav"] {
        std::fs::remove_file(f.dir.join(name)).unwrap();
    }
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(p["tracks"].as_array().unwrap().iter().all(|t| t["importable"] == json!(true)), "{p}");
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [2]})).unwrap();
    assert_eq!(e.session().tracks.iter().map(|t| t.clips().len()).collect::<Vec<_>>(), [1]);
    assert!(!report.to_string().contains("Between.wav"), "a file of the tracks left out: {report}");
}

/// Missing MXF recordings take no memory either, however many there are.
#[cfg(any(unix, windows))]
#[test]
fn many_long_missing_recordings_do_not_hold_back_the_audio_inside_the_aaf() {
    use craft_aaf::model::Document;
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut sources = vec![f.source("Inside", 48_000, true)];
    let mut items = vec![cut(0, 0, 5)];
    for n in 1..=230 {
        let name = format!("Reel {n}.mxf");
        let mut hour = f.source(&name, 1, false);
        std::fs::remove_file(f.dir.join(&name)).unwrap();
        hour.length = Tick::from_units(48_000 * 3600, 48_000);
        sources.push(hour);
        items.push(cut(n, 0, 1));
    }
    f.write(&Document { compositions: vec![sound_composition("Song", FrameRate::FPS_25, items)], sources, ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["tracks"][0]["importable"], json!(true), "{}", p["tracks"]);
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(report["offline"].as_array().unwrap().len(), 230);
    assert_eq!(e.session().tracks[0].clips().len(), 231);
}

/// A separate WAV that was copied only in part keeps out the tracks that use it, not the audio inside the AAF.
#[test]
fn a_separate_wav_that_is_cut_short_keeps_out_only_its_own_tracks() {
    let f = mixed_storage();
    let wav = f.dir.join("Beside.wav");
    let whole = std::fs::read(&wav).unwrap();
    std::fs::write(&wav, &whole[..whole.len() / 2]).unwrap();
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let tracks = p["tracks"].as_array().unwrap();
    let importable: Vec<_> = (0..tracks.len()).filter(|&i| tracks[i]["importable"] == json!(true)).collect();
    let args = json!({"plan": p["plan"], "media_dir": f.dir, "selected": importable});
    e.execute("file.import_aaf", &args).unwrap();
    assert_eq!(importable, [0, 2], "{p}");
    assert!(tracks[1]["problem"].as_str().unwrap().contains("cut short"), "{p}");
    let s = e.session();
    assert!(s.pool.contains(s.tracks[0].clips()[0].source().unwrap()));
}

/// An RF64 or BW64 file beside audio inside the AAF is a WAV like any other: it comes in, and one that is cut short keeps
/// out only its own tracks.
#[test]
fn rf64_and_bw64_files_come_in_beside_the_audio_inside_the_aaf() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let names = ["Plain.wav", "Rf64.wav", "Bw64.wav"];
    let mut sources = vec![f.source("Inside", 48_000, true)];
    sources.extend(names.map(|name| f.source(name, 48_000, false)));
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 48_000]] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16).with_force_rf64(true);
    let mut long = craft_audio::encode(&audio, &options).unwrap();
    for (form, name) in [(b"RF64", names[1]), (b"BW64", names[2])] {
        long[..4].copy_from_slice(form);
        std::fs::write(f.dir.join(name), &long).unwrap();
    }
    let mut c = sound_composition("Song", FrameRate::FPS_25, (0..4).map(|n| cut(n, 9600, 5)).collect());
    for (n, name) in (1..).zip(names) {
        c.tracks.push(CTrack { kind: CKind::Sound, name: name.into(), number: n + 1, channels: 1, items: vec![cut(n as usize, 0, 10)] });
    }
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let preview = || Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();

    let p = preview();
    assert_eq!(p["tracks"][0]["storage"], json!({"embedded": 1, "wav": 3, "mxf": 0, "offline": 0}), "{p}");
    let mut e = Engine::default();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2, 3]})).unwrap();
    let s = e.session();
    for clip in s.tracks[0].clips().iter().skip(1).chain(s.tracks[1..].iter().flat_map(|t| t.clips())) {
        let audio = &s.pool.get(clip.source().unwrap()).unwrap().buffer.channels[0];
        assert!(audio.len() == 48_000 && audio.iter().all(|&x| x == 0.25), "{}", clip.name);
    }

    std::fs::write(f.dir.join(names[1]), &long[..long.len() / 2]).unwrap();
    let p = preview();
    let short = |t: &Value| t["problem"].as_str().is_some_and(|why| why.contains("Rf64.wav") && why.contains("of the 96000 bytes"));
    let tracks: Vec<_> = p["tracks"].as_array().unwrap().iter().map(|t| (t["importable"] == json!(true), short(t))).collect();
    assert_eq!(tracks, [(false, true), (true, false), (false, true), (true, false)], "{p}");
}

/// An RF64 file with more samples than an import may hold in memory plays from disk, so it takes little of that, also
/// beside audio inside the AAF.
#[cfg(any(unix, windows))]
#[test]
fn a_very_long_rf64_file_takes_little_of_the_memory_of_an_import() {
    use craft_aaf::model::Document;
    use craft_aaf::time::{FrameRate, Tick};
    use std::io::Write;
    let f = DocAaf::new();
    let frames = (1u64 << 30) + 48_000;
    let mut long = f.source("Long.wav", 1, false);
    long.length = Tick::from_units(frames as i64, 48_000);
    // 8-bit, silent, and without its samples on the disk.
    let mut header = b"RF64\xff\xff\xff\xffWAVEds64\x1c\0\0\0".to_vec();
    header.extend([(72 + frames).to_le_bytes(), frames.to_le_bytes(), frames.to_le_bytes()].concat());
    header.extend([0; 4]);
    header.extend(&craft_audio::pcm_wav_header(u32::MAX, 1, 48_000, 8)[12..]);
    let mut file = std::fs::File::create(f.dir.join(&long.name)).unwrap();
    file.write_all(&header).unwrap();
    file.set_len(header.len() as u64 + frames).unwrap();
    for inside in [false, true] {
        let sources = vec![long.clone(), f.source("Voice.wav", 48_000, inside)];
        let song = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25), cut(1, 0, 25)]);
        f.write(&Document { compositions: vec![song], sources, ..Default::default() });
        let e = Engine::default();
        let p = soundcraft_engine::aaf::preview(&e, f.path().to_str().unwrap(), f.dir.to_str().unwrap(), None).unwrap();
        assert_eq!(p["plan"].get("embedded_aaf").is_some(), inside, "{p}");
        // The checks before anything is read.
        let checked = soundcraft_engine::aaf::AafImport::new(&e, &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]}));
        assert!(checked.is_ok(), "{:?}", checked.err());
    }
}

/// Files that aren't there take no memory, so many long ones don't refuse a song with audio inside the AAF.
#[test]
fn long_missing_files_do_not_hold_back_the_audio_inside_the_aaf() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut sources = vec![f.source("Inside", 48_000, true)];
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
    for n in 1..=8 {
        let name = format!("Reel {n}.wav");
        let mut hour = f.source(&name, 1, false);
        std::fs::remove_file(f.dir.join(&name)).unwrap();
        (hour.sample_rate, hour.length) = (44_100, Tick::from_units(44_100 * 3600, 44_100));
        sources.push(hour);
        c.tracks.push(CTrack { kind: CKind::Sound, name, number: n + 1, channels: 1, items: vec![cut(0, 0, 5), cut(n as usize, 0, 25)] });
    }
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let args = json!({"plan": p["plan"], "media_dir": f.dir, "selected": (0..9).collect::<Vec<_>>()});
    let report = e.execute("file.import_aaf", &args).unwrap();
    assert_eq!(report["offline"].as_array().unwrap().len(), 8, "{report}");
    assert_eq!(e.session().tracks.iter().map(|t| t.clips().len()).collect::<Vec<_>>(), [1, 2, 2, 2, 2, 2, 2, 2, 2]);
}

/// Two tracks that each mean one channel of a stereo WAV don't come in as the whole file twice. The rest does.
#[test]
fn one_channel_of_a_separate_stereo_file_is_not_taken_for_the_whole_file() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let pair = [0, 1].map(|channel| {
        let mut s = f.source("Pair.wav", 48_000, false);
        (s.channel, s.file_channels) = (Some(channel), 2);
        s
    });
    let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.25; 48_000], vec![-0.25; 48_000]] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16);
    std::fs::write(f.dir.join("Pair.wav"), craft_audio::encode(&audio, &options).unwrap()).unwrap();
    let mut c = sound_composition("Pair", FrameRate::FPS_25, vec![cut(0, 0, 10)]);
    for (n, name) in [(1, "Left"), (2, "Right")] {
        c.tracks.push(CTrack { kind: CKind::Sound, name: name.into(), number: n + 1, channels: 1, items: vec![cut(n as usize, 0, 10)] });
    }
    let [left, right] = pair;
    f.write(&Document { compositions: vec![c], sources: vec![f.source("Inside", 48_000, true), left, right], ..Default::default() });
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let importable: Vec<_> = p["tracks"].as_array().unwrap().iter().map(|t| t["importable"] == json!(true)).collect();
    assert_eq!(importable, [true, false, false], "{p}");
}

/// The embedded preview flags each sound track the import would refuse, with the import's own
/// reason, from the file's metadata, and the supported track stays importable on its own. The
/// generated tracks: a supported edit; a nested composition of several edits; a separate WAV that isn't
/// as long as the AAF says; an embedded source at a sample rate that can't be
/// converted; mono and stereo sources on one track.
#[test]
fn the_embedded_preview_flags_the_tracks_the_import_refuses_and_keeps_the_rest_importable() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut nested = f.source("Nested", 48000, true);
    (nested.embedded, nested.nested) = (None, Some(0));
    let mut other_rate = f.source("Other rate", 44100, true);
    (other_rate.sample_rate, other_rate.length) = (4000, Tick::from_units(44100, 4000));
    let mut stereo = f.source("Stereo", 48000, true);
    (stereo.channels, stereo.file_channels) = (2, 2);
    stereo.embedded = Some((0..2 * 48000).flat_map(|n| (n as i16).to_le_bytes()).collect());
    let mut external = f.source("External.wav", 48000, false);
    external.length = Tick::from_units(24000, 48000);
    let sources = vec![f.source("Embedded", 48000, true), nested, external, other_rate, stereo];
    let track = |n: u32, items| CTrack { kind: CKind::Sound, name: format!("A{n}"), number: n, channels: 1, items };
    let mut c = sound_composition("Mixed", FrameRate::FPS_25, vec![cut(0, 0, 10)]);
    c.tracks.extend([
        track(2, vec![cut(1, 0, 10)]),
        track(3, vec![cut(2, 0, 10)]),
        track(4, vec![cut(3, 0, 10)]),
        track(5, vec![cut(0, 0, 10), cut(4, 0, 10)]),
    ]);
    let inner = sound_composition("Inner", FrameRate::FPS_25, vec![cut(0, 0, 10), cut(0, 9600, 10)]);
    f.write(&Document { compositions: vec![c], nested: vec![inner], sources });

    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert!(p["plan"].get("embedded_aaf").is_some(), "{p}");
    let tracks = p["tracks"].as_array().unwrap();
    assert_eq!(tracks.len(), 5, "every sound track is listed: {p}");
    assert_eq!(tracks[0]["importable"], json!(true), "{p}");
    assert!(tracks[0].get("problem").is_none(), "{p}");
    let warnings: Vec<_> = p["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
    let expected = ["nested sequence", "lengths differ", "can't be converted", "mixed channel layouts"];
    for (t, reason) in tracks[1..].iter().zip(expected) {
        assert_eq!(t["importable"], json!(false), "{t}");
        let problem = t["problem"].as_str().unwrap();
        assert!(problem.contains(reason), "{t}");
        let name = t["name"].as_str().unwrap();
        assert!(warnings.iter().any(|w| w.contains(name) && w.contains(problem)), "{name}: {warnings:?}");
    }

    let mut e = existing();
    let before = e.session().to_json().unwrap();
    for t in &tracks[1..] {
        for selected in [json!([t["index"]]), json!([0, t["index"]])] {
            let err = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": selected})).unwrap_err().to_string();
            assert!(err.contains(t["problem"].as_str().unwrap()), "the import refuses it for the reason the preview gave: {err}");
            assert_eq!(e.session().to_json().unwrap(), before);
        }
    }
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(e.session().tracks.len(), 2);
    assert_eq!(e.session().tracks[1].name, "A1");
    assert_eq!(e.session().tracks[1].clips().len(), 1);
}

/// A destination at another sample rate, or a mapping that puts a clip before the session start, is
/// refused before any source audio is read: the source WAV here is no longer a WAV, and the refusal
/// still names the rate or the mapping. With acceptable options the unreadable WAV is reported.
#[test]
fn rate_and_mapping_refusals_come_before_the_source_audio_is_read() {
    let f = Fixture::new();
    std::fs::write(f.dir.join("Source á with spaces.wav"), b"not audio").unwrap();
    let mut s = Session::new("44.1", SampleRate::HZ_44100);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Existing"));
    let err = Engine::new(s).execute("file.import_aaf", &f.params).unwrap_err().to_string();
    assert!(err.contains("sample rates differ"), "{err}");
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let mut p = f.params.clone();
    (p["mapping"], p["offset_samples"]) = (json!("relative"), json!(-96000));
    let err = e.execute("file.import_aaf", &p).unwrap_err().to_string();
    assert!(err.contains("precedes session start"), "{err}");
    let err = e.execute("file.import_aaf", &f.params).unwrap_err().to_string();
    assert!(!err.contains("sample rates differ") && !err.contains("precedes"), "the media itself is refused: {err}");
    assert_eq!(e.session().to_json().unwrap(), before);
}

/// An embedded import into a session at another rate is refused and changes nothing.
#[test]
fn an_embedded_import_into_a_session_at_another_rate_is_refused() {
    let f = MonoWavAaf::generate(1, true);
    let p = f.preview().unwrap();
    let mut s = Session::new("44.1", SampleRate::HZ_44100);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Existing"));
    let mut e = Engine::new(s);
    let before = e.session().to_json().unwrap();
    let err = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap_err().to_string();
    assert!(err.contains("sample rates differ"), "{err}");
    assert_eq!(e.session().to_json().unwrap(), before);
}

/// Constant clip gain comes in as the clip's gain: zero mutes the clip, an ordinary gain keeps its
/// level, and a gain past the editor's range is limited to that range and reported. The reader gives
/// a clip whose static gain is combined with a gain envelope only the envelope, which comes in as the
/// clip's gain line, direct or inside a nested composition, with a static gain outside that on top.
#[test]
fn clip_gain_stays_in_the_editor_range_and_a_gain_line_keeps_the_static_gain_combined_with_it() {
    use craft_aaf::model::{CItem, Composition, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    // Each clip's (muted, gain in dB), what the first plays at its start and end, and the
    // preview's and the import's warnings.
    let import = |items: Vec<CItem>, inside: Vec<Composition>| {
        let f = DocAaf::new();
        let doc = craft_aaf::model::Document {
            compositions: vec![sound_composition("Gain", FrameRate::FPS_25, items)],
            sources: vec![f.source("Embedded", 96000, true), nested(&f)],
            nested: inside,
        };
        f.write(&doc);
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let imported = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        let strings = |v: &Value| v.as_array().unwrap().iter().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
        let clips: Vec<_> = e.session().tracks[0].clips().iter().map(|c| (c.muted, c.gain_db)).collect();
        let first = &e.session().tracks[0].clips()[0];
        let ends = [0, first.length].map(|at| first.gain_db + first.env_db_at(at));
        (clips, ends, strings(&p["warnings"]), strings(&imported["warnings"]))
    };
    let has = |w: &[String], text: &str| w.iter().any(|w| w.contains(text));
    let half_db = (20.0 * 0.5f64.log10()) as f32;
    let plays = |ends: [f32; 2], halvings: [f32; 2]| ends.iter().zip(halvings).all(|(db, n)| (db - n * half_db).abs() < 0.01);

    let (clips, _, _, report) = import(
        vec![
            with_gain(cut(0, 0, 10), Gain::Constant(0.0)),
            with_gain(cut(0, 19200, 10), Gain::Constant(0.5)),
            with_gain(cut(0, 38400, 10), Gain::Constant(1e6)),
        ],
        Vec::new(),
    );
    assert!(clips[0].0, "zero gain mutes the clip");
    assert!(!clips[1].0 && (clips[1].1 - half_db).abs() < 1e-3, "{clips:?}");
    assert!(!clips[2].0 && clips[2].1 > clips[1].1 && clips[2].1 <= 36.0, "{clips:?}");
    assert!(has(&report, "outside the editor's range"), "{report:?}");

    // -6 dB combined into a ramp: only the ramp is in the file's model.
    let combined = || Gain::Varying { linear: true, points: vec![(Tick::ZERO, 0.25), (Tick::from_units(10, 25), 0.5)] };
    let (_, ends, preview, report) = import(vec![with_gain(cut(0, 0, 10), combined())], Vec::new());
    assert!(plays(ends, [2.0, 1.0]), "{ends:?}");
    assert!(!has(&preview, "gain") && !has(&report, "gain"), "nothing to note: {preview:?} {report:?}");

    // The same ramp in a nested clip, entered halfway, under an outer static gain.
    let inner = || vec![sound_composition("Inner", FrameRate::FPS_25, vec![with_gain(cut(0, 0, 10), combined())])];
    let (_, ends, _, _) = import(vec![with_gain(cut(1, 9600, 5), Gain::Constant(0.5))], inner());
    let middle = (0.375f32.log2()).abs();
    assert!(plays(ends, [1.0 + middle, 2.0]), "the outer gain and the part of the line it plays: {ends:?}");

    // Of two lines the outer one is kept, and the file is said to have had two.
    let (_, ends, preview, report) = import(vec![with_gain(cut(1, 0, 10), combined())], inner());
    assert!(plays(ends, [2.0, 1.0]), "{ends:?}");
    assert!(has(&preview, "are bypassed (1 occurrences)") && has(&report, "are bypassed (1 occurrences)"), "{preview:?} {report:?}");
}

/// A sound slot with no name gets the name the external reader gives the same slot, in the preview
/// and the session, and both say so; a named slot keeps its name. The composition's markers and
/// picture tracks, which neither import brings in, are noted only when the composition has them.
#[test]
fn unnamed_sound_slots_are_named_as_the_external_reader_names_them_and_dropped_picture_is_noted() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    // The preview's track names, the new session tracks' names, and the preview's and import's warnings.
    let run = |embedded: bool, extras: bool| {
        let f = DocAaf::new();
        let mut c = sound_composition("Names", FrameRate::FPS_25, vec![cut(0, 0, 10)]);
        c.tracks[0].name = "Dialogue".into();
        c.tracks.push(CTrack { kind: CKind::Sound, name: String::new(), number: 2, channels: 1, items: vec![cut(0, 9600, 10)] });
        let mut sources = vec![f.source("Sound.wav", 48000, embedded)];
        if extras {
            c.tracks.push(CTrack { kind: CKind::Picture, name: "V1".into(), number: 1, channels: 0, items: vec![cut(1, 0, 10)] });
            let mut picture = f.source("Picture", 48000, true);
            picture.kind = CKind::Picture;
            sources.push(picture);
        }
        f.write(&Document { compositions: vec![c], sources, ..Default::default() });
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        assert_eq!(p["plan"].get("embedded_aaf").is_some(), embedded, "{p}");
        let imported = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
        let strings = |v: &Value| v.as_array().unwrap().iter().filter_map(Value::as_str).map(String::from).collect::<Vec<_>>();
        let listed: Vec<_> = p["tracks"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
        let created: Vec<_> = e.session().tracks.iter().map(|t| t.name.clone()).collect();
        (listed, created, strings(&p["warnings"]), strings(&imported["warnings"]))
    };
    let has = |w: &[String], text: &str| w.iter().any(|w| w.contains(text));

    let (external, _, _, _) = run(false, false);
    let (listed, created, preview, report) = run(true, false);
    assert_eq!(listed, external, "the embedded preview names the tracks as the external one does");
    assert_eq!(listed[0], "Dialogue", "a named slot keeps its name");
    assert!(!listed[1].trim().is_empty() && listed[1] != listed[0], "{listed:?}");
    assert_eq!(created, listed, "the session's tracks have the names the preview listed");
    let assigned = format!("assigned {}", listed[1]);
    assert!(has(&preview, &assigned) && has(&report, &assigned), "{preview:?} {report:?}");
    for w in [&preview, &report] {
        assert!(!has(w, "Picture tracks"), "nothing to note without them: {w:?}");
    }

    let (listed, created, preview, report) = run(true, true);
    assert_eq!(listed.len(), 2, "only sound tracks are listed: {listed:?}");
    assert_eq!(created, listed);
    for w in [&preview, &report] {
        assert!(has(w, "Picture tracks are not imported (1 occurrences)"), "{w:?}");
    }
}

/// Embedded audio at another rate than the composition comes in converted: the same sound for the
/// same time, with an edit up to its last sample. The preview and the import name it with both rates.
#[test]
fn embedded_audio_at_another_rate_is_converted() {
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut other = f.source("Other rate", 96000, true);
    (other.sample_rate, other.length) = (96000, Tick::from_units(96000, 96000));
    other.embedded = Some(sine(96000, 96000).iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect());
    f.write(&craft_aaf::model::Document {
        compositions: vec![sound_composition("Other rate", FrameRate::FPS_25, vec![cut(0, 0, 10), cut(1, 24_000, 12), cut(1, 0, 25)])],
        sources: vec![f.source("Embedded", 48000, true), other],
        ..Default::default()
    });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["tracks"][0]["importable"], json!(true), "{p}");
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    for said in [&p["warnings"], &report["warnings"]] {
        assert_eq!(converted(said), ["Other rate"], "{said}");
        assert!(said.to_string().contains("96000 Hz") && said.to_string().contains("48000 Hz"), "{said}");
    }
    let s = e.session();
    let clips = s.tracks[0].clips();
    assert_eq!(clips.iter().map(|c| (c.source_offset(), c.length)).collect::<Vec<_>>(), [(0, 19_200), (24_000, 23_040), (0, 48_000)]);
    let source = s.source(clips[1].source().unwrap()).unwrap();
    assert_eq!((source.sample_rate, source.frames), (48_000, 48_000));
    assert_sine(&s.pool.get(source.id).unwrap().buffer.channels[0]);
}

/// Audio converted to the song's rate keeps its edits' gain lines and fades: they come in as they do
/// from the same song whose audio has that rate already, from an AAF and from an OMF.
#[test]
fn gain_lines_and_fades_on_converted_audio_stay_where_they_are() {
    use craft_aaf::model::{CItem, CTransition, Document, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    let song = |rate: u32, omf: bool| {
        let f = DocAaf::new();
        let mut source = f.source("Take", 1, true);
        (source.sample_rate, source.length) = (rate, Tick::from_units(4, 1));
        source.embedded = Some(sine(rate, 4 * rate as usize).iter().flat_map(|v| ((v * 32767.0) as i16).to_le_bytes()).collect());
        let fade = |frames: i64, effect: &str| {
            CItem::Transition(CTransition { len: Tick::from_units(frames, 25), cut: Tick::from_units(frames / 2, 25), effect: effect.into() })
        };
        let line = Gain::Varying { linear: true, points: vec![(Tick::ZERO, 1.0), (Tick::from_units(10, 25), 0.1), (Tick::from_units(50, 25), 0.8)] };
        let items = vec![with_gain(cut(0, 4800, 50), line), fade(4, "linear"), cut(0, 9600, 50), fade(6, "constant_power"), cut(0, 19_200, 50)];
        let doc = Document { compositions: vec![sound_composition("Song", FrameRate::FPS_25, items)], sources: vec![source], ..Default::default() };
        let path = if omf {
            write_omf(&f, &doc)
        } else {
            f.write(&doc);
            f.path()
        };
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
        assert_eq!(!converted(&p["warnings"]).is_empty(), rate != 48_000, "{p}");
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        let s = e.session();
        let clips = s.tracks[0].clips();
        assert_sine(&s.pool.get(clips[0].source().unwrap()).unwrap().buffer.channels[0]);
        let gain = |c: &soundcraft_model::Clip| (0..=c.length).step_by(1200).map(|at| c.gain_db + c.env_db_at(at)).collect::<Vec<_>>();
        clips.iter().map(|c| (c.start, c.length, c.source_offset(), c.fade_in, c.fade_out, gain(c))).collect::<Vec<_>>()
    };
    for omf in [false, true] {
        let same = song(48_000, omf);
        assert!(same[0].5.iter().any(|db| (db + 20.0).abs() < 0.3), "the line's low point: {:?}", same[0].5);
        assert!(same[0].4.len > 0 && same[1].3.len > 0 && same[2].3.len > 0);
        for rate in [96_000, 44_100] {
            assert_eq!(song(rate, omf), same, "{rate} Hz, omf {omf}");
        }
    }
}

/// The names of the files the warnings say were converted.
fn converted(warnings: &Value) -> Vec<String> {
    let said = warnings.as_array().unwrap().iter().filter_map(Value::as_str);
    let name =
        |w: &str| w.split_once(": ")?.1.split(" is ").next().map(|n| n.rsplit(['/', '\\', '(']).next().unwrap_or(n).trim_end_matches(')').to_owned());
    said.filter(|w| w.starts_with("Converted")).filter_map(name).collect()
}

/// `frames` of a 1 kHz sine at `rate`, at half scale.
fn sine(rate: u32, frames: usize) -> Vec<f32> {
    (0..frames).map(|n| (std::f64::consts::TAU * 1000.0 * n as f64 / f64::from(rate)).sin() as f32 * 0.5).collect()
}

/// Whether this is [`sine`] at 48 kHz. The converter's edges, where it has no audio on one side, are left out.
fn assert_sine(got: &[f32]) {
    let want = sine(48_000, got.len());
    let off = got.iter().zip(&want).skip(500).take(got.len() - 1000).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(off < 0.01, "off by {off}");
}

/// One song from linked WAVs: two at 48 kHz, one of them in floating-point samples that go past
/// full scale, and one at 44.1 kHz. All come in, the last converted and named; a save keeps them.
#[test]
fn a_linked_song_takes_a_wav_at_another_rate_and_a_float_wav() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let mut sources = vec![f.source("Phone.wav", 1, false), f.source("Loud.wav", 1, false), f.source("Vocal.wav", 48_000, false)];
    let loud: Vec<f32> = sine(48_000, 48_000).iter().map(|v| v * 3.0).collect();
    for (src, rate, samples, bits) in [(0, 44_100, sine(44_100, 44_100), BitDepth::Int24), (1, 48_000, loud.clone(), BitDepth::Float32)] {
        let src = &mut sources[src];
        (src.sample_rate, src.length) = (rate, Tick::from_units(i64::from(rate), i64::from(rate)));
        let options = EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(bits);
        let audio = AudioBuffer { sample_rate: rate, channels: vec![samples] };
        std::fs::write(f.dir.join(&src.name), craft_audio::encode(&audio, &options).unwrap()).unwrap();
    }
    // The file at another rate comes first, so the song doesn't get its rate for that.
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25), cut(0, 24_000, 12)]);
    for n in [2, 3] {
        c.tracks.push(CTrack { kind: CKind::Sound, name: format!("A{n}"), number: n, channels: 1, items: vec![cut(n as usize - 1, 0, 25)] });
    }
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!((&p["sample_rate"], converted(&p["warnings"])), (&json!(48_000), vec!["Phone.wav".to_owned()]), "{p}");
    let args = json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2]});
    e.execute("file.import_aaf", &args).unwrap();
    let check = |e: &Engine| {
        let s = e.session();
        let audio = |t: usize| &s.pool.get(s.tracks[t].clips()[0].source().unwrap()).unwrap().buffer.channels[0];
        assert_eq!(s.tracks[0].clips().iter().map(|c| (c.source_offset(), c.length)).collect::<Vec<_>>(), [(0, 48_000), (24_000, 23_040)]);
        assert_eq!(audio(0).len(), 48_000);
        assert_sine(audio(0));
        assert_eq!(audio(1), &loud);
        assert!(s.sources.iter().all(|s| s.sample_rate == 48_000 && s.frames == 48_000));
    };
    check(&e);
    let saved = json!({"path": f.dir.join("Saved").join("Song.scraft")});
    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    e.execute("session.save", &saved).unwrap();
    std::fs::remove_file(f.dir.join("Loud.wav")).unwrap();
    let mut reopened = Engine::default();
    reopened.execute("session.open", &saved).unwrap();
    check(&reopened);

    // Into a session that has a rate already, the song comes in at that rate if a file has it.
    let mut s = Session::new("44.1", SampleRate::HZ_44100);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Existing"));
    let mut other = Engine::new(s);
    let p2 = other.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!((&p2["sample_rate"], converted(&p2["warnings"])), (&json!(44_100), vec!["Vocal.wav".to_owned()]));
    let report = other.execute("file.import_aaf", &json!({"plan": p2["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert!(converted(&report["warnings"]).is_empty(), "only what comes in is named: {report}");

    // Swapped after the preview for one at another rate, a file is not what the plan describes.
    std::fs::copy(f.dir.join("Vocal.wav"), f.dir.join("Phone.wav")).unwrap();
    let err = Engine::default().execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap_err();
    assert!(err.to_string().contains("changed since analysis"), "{err}");
}

/// A silent mono WAV without its samples on the disk: `width` bytes each, integers (`tag` 1) or
/// floating-point (3), with `after` at its end.
fn sparse_wav(path: &std::path::Path, rate: u32, tag: u16, width: u16, frames: u32, after: &[u8]) {
    use std::io::{Seek, SeekFrom, Write};
    let mut header = craft_audio::pcm_wav_header(frames * u32::from(width), 1, rate, width * 8);
    header[20..22].copy_from_slice(&tag.to_le_bytes());
    let size = header.len() as u64 + u64::from(frames) * u64::from(width);
    let mut file = std::fs::File::create(path).unwrap();
    file.write_all(&header).unwrap();
    file.set_len(size).unwrap();
    file.seek(SeekFrom::Start(size)).unwrap();
    file.write_all(after).unwrap();
}

/// The import counts what each file will take in memory before it reads any, so a file has to be
/// what the plan says, and the plan (which the caller hands back) can't ask for too much.
#[cfg(any(unix, windows))]
#[test]
fn converted_wavs_stay_within_the_memory_an_import_may_use() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let long = (1u32 << 23) + 124;
    // One song of these files (rate, frames) and a short one at 48 kHz, one track each.
    let song = |files: &[(u32, u32)]| {
        let f = DocAaf::new();
        let mut sources = vec![f.source("Vocal.wav", 48_000, false), f.source("Vocal 2.wav", 48_000, false)];
        for (i, &(rate, frames)) in files.iter().enumerate() {
            let mut src = f.source(&format!("Long {i}.wav"), 1, false);
            (src.sample_rate, src.length) = (rate, Tick::from_units(i64::from(frames), i64::from(rate)));
            sparse_wav(&f.dir.join(&src.name), rate, 1, 2, frames, &[]);
            sources.push(src);
        }
        let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
        for n in 1..sources.len() {
            c.tracks.push(CTrack { kind: CKind::Sound, name: format!("A{n}"), number: n as u32 + 1, channels: 1, items: vec![cut(n, 0, 25)] });
        }
        let all: Vec<_> = (0..sources.len()).collect();
        // At a sample only 48 kHz has, so that is the song's rate.
        c.tracks[0].items.insert(0, craft_aaf::model::CItem::Filler(Tick::from_units(1, 48_000)));
        f.write(&Document { compositions: vec![c], sources, ..Default::default() });
        let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        assert_eq!(p["sample_rate"], json!(48_000), "{p}");
        (f, p["plan"].clone(), all)
    };
    let refusal = |f: &DocAaf, plan: &Value, selected: &[usize]| {
        let mut e = Engine::default();
        let err = e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": f.dir, "selected": selected})).unwrap_err().to_string();
        assert!(e.session().sources.is_empty());
        err
    };

    // Each fits converted, and together they don't.
    let (f, plan, all) = song(&[(44_100, 240_000_000); 5]);
    let err = refusal(&f, &plan, &all);
    assert!(err.contains("memory limit"), "{err}");

    // A plan changed by hand to name a file too long to convert.
    let (f, mut plan, all) = song(&[(44_100, long)]);
    plan["sources"][2]["frames"] = json!(1u64 << 29);
    let err = refusal(&f, &plan, &all);
    assert!(err.contains("too long to convert"), "{err}");
}

/// A long linked WAV at another rate is read whole to convert it, and one too long for that is left
/// out and named, while the rest come in. A long one in floating-point samples plays from disk.
#[cfg(any(unix, windows))]
#[test]
fn a_long_wav_at_another_rate_is_converted_and_one_too_long_is_left_out() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let names = ["Other.wav", "Float.wav", "Endless.wav", "Vocal.wav"];
    let mut sources: Vec<_> = names.iter().map(|n| f.source(n, 48_000, false)).collect();
    // Silent and sparse. (Rate, format tag, bytes in a sample, frames.)
    let long = (1u32 << 23) + 123;
    for (src, (rate, tag, width, frames)) in sources.iter_mut().zip([(96_000u32, 1u16, 1u16, long), (48_000, 3, 4, long), (44_100, 1, 1, 1 << 30)]) {
        src.sample_rate = rate;
        src.length = Tick::from_units(i64::from(frames), i64::from(rate));
        sparse_wav(&f.dir.join(&src.name), rate, tag, width, frames, &[]);
    }
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
    for n in 1..4 {
        c.tracks.push(CTrack { kind: CKind::Sound, name: format!("A{n}"), number: n as u32 + 1, channels: 1, items: vec![cut(n, 0, 25)] });
    }
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let left_out: Vec<_> = p["warnings"].as_array().unwrap().iter().filter_map(Value::as_str).filter(|w| w.starts_with("Left out")).collect();
    assert!(left_out.len() == 1 && left_out[0].contains("Endless.wav"), "{left_out:?}");
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2, 3]})).unwrap();
    let s = e.session();
    assert_eq!(s.tracks.iter().map(|t| t.clips().len()).collect::<Vec<_>>(), [1, 1, 0, 1]);
    for (track, frames) in [(0, u64::from(long).div_ceil(2)), (1, u64::from(long))] {
        let source = s.source(s.tracks[track].clips()[0].source().unwrap()).unwrap();
        let audio = s.pool.get(source.id).unwrap();
        assert_eq!((source.frames, soundcraft_mix::source_frames(audio) as u64), (frames, frames));
        assert_eq!(soundcraft_mix::streamed(audio).is_some(), track == 1);
    }
}

#[cfg(any(unix, windows))]
fn recordings(f: &MonoWavAaf) -> impl Fn(usize, i32) -> Vec<u8> + use<> {
    recordings_with_frames(f, 96_000)
}

#[cfg(any(unix, windows))]
fn recordings_with_frames(f: &MonoWavAaf, frames: i32) -> impl Fn(usize, i32) -> Vec<u8> + use<> {
    use craft_media::mxf::{OpAtomPcm, PackageIds, Umid, write_opatom_pcm};
    use std::fs;
    let dir = std::path::absolute(&f.dir).unwrap();
    let aaf = dir.join("Separate mono.aaf");
    let named = craft_aaf::aaf::read_with_file_references(&fs::read(&aaf).unwrap(), &Default::default(), &mut Default::default()).unwrap();
    move |i: usize, sign: i32| {
        let ids = PackageIds { file: Umid(named.file_references[&i].file_package_umid), ..PackageIds::from_seed("turnover", "dialogue") };
        let opts = OpAtomPcm { sample_rate: 48000, bits: 24, channels: 1, edit_rate: None, ids, timecode: None };
        write_opatom_pcm(&opts, &(0..frames).map(|n| sign * (1_000_000 + (n % 251) * 20_000)).collect::<Vec<_>>()).unwrap()
    }
}

#[cfg(any(unix, windows))]
fn direct_mxf() -> (MonoWavAaf, Engine, Value) {
    let f = MonoWavAaf::mxf();
    let dir = std::path::absolute(&f.dir).unwrap();
    let media = dir.join("Media");
    std::fs::create_dir(&media).unwrap();
    let recording = recordings(&f);
    std::fs::write(media.join("Dialogue.A1.mxf"), recording(0, 1)).unwrap();
    std::fs::write(media.join("other.mxf"), recording(0, -1)).unwrap();
    let mut e = Engine::default();
    e.execute("media.configure", &json!({"enabled": true, "folders": [media]})).unwrap();
    (f, e, json!({"path": dir.join("Separate mono.aaf"), "media_dir": media}))
}

#[cfg(any(unix, windows))]
#[test]
fn direct_mxf_preview_reports_conflicting_copies() {
    let (_f, mut e, args) = direct_mxf();
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    assert!(preview["warnings"].to_string().contains("conflict"), "{}", preview["warnings"]);
}

#[cfg(any(unix, windows))]
#[test]
fn direct_mxf_never_trusts_a_failed_catalog_lookup() {
    let (f, mut e, args) = direct_mxf();
    e.catalog_index = Some(f.dir.join("Separate mono.aaf").join("invalid.db"));
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    let import = json!({"plan": preview["plan"], "media_dir": args["media_dir"], "selected": [0]});
    let report = e.execute("file.import_aaf", &import).unwrap();
    assert!(report["offline"].to_string().contains("catalog"), "{report}");
    assert!(e.session().pool.is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn direct_mxf_conflict_survives_save_and_reopen_until_resolved() {
    let (f, mut e, args) = direct_mxf();
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    let import = json!({"plan": preview["plan"], "media_dir": args["media_dir"], "selected": [0]});
    let report = e.execute("file.import_aaf", &import).unwrap();
    assert!(report["offline"].to_string().contains("conflict"), "{report}");
    let session = json!({"path": f.dir.join("conflict.scraft")});
    e.execute("session.save", &session).unwrap();
    let mut without_catalog = Engine::default();
    without_catalog.execute("session.open", &session).unwrap();
    assert!(without_catalog.session().pool.is_empty());
    for defer in [true, false] {
        e.defer_catalog = defer;
        e.execute("session.open", &session).unwrap();
        assert!(e.session().pool.is_empty());
        assert!(e.session().sources[0].reference.digest.is_none());
    }
    std::fs::remove_file(f.dir.join("Media/other.mxf")).unwrap();
    e.execute("media.refresh", &json!({})).unwrap();
    assert!(!e.session().pool.is_empty());
    assert!(e.session().sources[0].reference.digest.is_some());
}

#[cfg(unix)]
#[test]
fn direct_mxf_rejects_symlink_outside_the_selected_folder() {
    let (f, mut e, args) = direct_mxf();
    let link = f.dir.join("Media/Dialogue.A1.mxf");
    let outside = f.dir.join("outside.mxf");
    let plan = e.execute("file.preview_aaf", &args).unwrap();
    std::fs::rename(&link, &outside).unwrap();
    std::os::unix::fs::symlink(outside, link).unwrap();
    assert!(e.execute("file.preview_aaf", &args).is_err());
    let import = json!({"plan": plan["plan"], "media_dir": args["media_dir"], "selected": [0]});
    assert!(e.execute("file.import_aaf", &import).is_err());
}

/// An AAF's MXF recordings are found by file package wherever they are in the Media Folders. The
/// edits of one that is missing, or that two files disagree on, come in offline and come online in
/// place when it turns up.
#[cfg(any(unix, windows))]
#[test]
fn mxf_recordings_are_found_by_file_package_and_missing_ones_come_online_later() {
    use std::fs;
    let f = MonoWavAaf::mxf();
    let dir = std::path::absolute(&f.dir).unwrap();
    let aaf = dir.join("Separate mono.aaf");
    let recording = recordings(&f);
    let (first, second) = (recording(0, 1), recording(1, -1));
    let (stage, media, turnover) = (dir.join("Stage"), dir.join("Media"), dir.join("turnover.scraft"));
    fs::create_dir(&stage).unwrap();
    fs::create_dir(&media).unwrap();
    // The first recording holds the file name of the second.
    fs::write(media.join("Dialogue.A2.mxf"), &first).unwrap();

    let mut e = Engine::default();
    let run = |e: &mut Engine, id: &str, p: Value| e.execute(id, &p).unwrap_or_else(|err| panic!("{id}: {err}"));
    let preview = |e: &mut Engine| run(e, "file.preview_aaf", json!({"path": aaf, "media_dir": media}));
    let import = |e: &mut Engine, plan: &Value| run(e, "file.import_aaf", json!({"plan": plan, "media_dir": media, "selected": [0, 1]}));
    let offline = |report: &Value| report["offline"].as_array().unwrap().len();

    // With the catalog off, nothing is found, and every edit comes in.
    let before = preview(&mut e);
    assert_eq!(before["linked"], 2);
    let report = import(&mut e, &before["plan"]);
    assert_eq!((offline(&report), report["linked"].as_u64()), (2, Some(2)));
    assert!(e.session().tracks.iter().all(|t| t.clips().len() == 2) && e.session().pool.is_empty());
    run(&mut e, "edit.undo", json!({}));

    let moved = stage.join("renamed.mxf");
    fs::write(&moved, &first).unwrap();
    run(&mut e, "media.configure", json!({"enabled": true, "folders": [stage]}));
    let plan = preview(&mut e)["plan"].clone();
    e.defer_catalog = true; // The desktop app defers session-open searches.
    // It is checked again at import: two files now disagree on what the first recording is.
    fs::write(stage.join("other.mxf"), recording(0, -1)).unwrap();
    let report = import(&mut e, &plan);
    assert_eq!(offline(&report), 2);
    assert!(report["offline"].to_string().contains("conflict"), "{report}");
    run(&mut e, "edit.undo", json!({}));
    fs::remove_file(stage.join("other.mxf")).unwrap();

    let report = import(&mut e, &plan);
    assert_eq!(offline(&report), 1);
    let edits: Vec<_> = e.session().tracks.iter().map(|t| t.clips().to_vec()).collect();
    for track in &edits {
        let placed: Vec<_> = track.iter().map(|c| (c.start, c.length, c.source_offset())).collect();
        assert_eq!(placed, [(0, 48_000, 0), (55_680, 48_000, 16_000)]);
    }
    let missing = edits[1][0].source().unwrap();
    assert_eq!(edits[1][1].source(), Some(missing));
    assert!(!e.session().pool.contains(missing));

    // The session needs neither the AAF nor the catalog again, and an older digest-less reference is kept.
    run(&mut e, "session.save", json!({"path": turnover}));
    fs::remove_file(&aaf).unwrap();
    let mut e = Engine::default();
    assert_eq!(run(&mut e, "session.open", json!({"path": turnover}))["missing"].as_array().unwrap().len(), 1);
    run(&mut e, "media.configure", json!({"enabled": true, "folders": [stage]}));
    let returned = stage.join("returned.mxf");
    fs::write(&returned, &second).unwrap();
    assert_eq!(run(&mut e, "media.refresh", json!({}))["brought_online"], json!([missing]));
    for (t, expected) in e.session().tracks.iter().zip(&edits) {
        assert_eq!(t.clips(), expected);
    }
    let audio = e.session().pool.get(missing).unwrap().channel(0).unwrap().to_vec();
    assert!(audio[..251].iter().all(|v| *v < -0.1), "the second recording's own audio");
    assert!(!dir.join("Audio Files").exists(), "MXF recordings are not copied");

    // From now on it is that audio, not only that identity.
    run(&mut e, "session.save", json!({}));
    fs::write(&returned, recording(1, 1)).unwrap();
    assert_eq!(run(&mut e, "session.open", json!({"path": turnover}))["missing"].as_array().unwrap().len(), 1);
}

/// The plan comes from the caller: it can't have an MXF recording read from anywhere else.
#[cfg(any(unix, windows))]
#[test]
fn an_mxf_recording_is_only_looked_for_in_the_media_folder() {
    let f = MonoWavAaf::mxf();
    let dir = std::path::absolute(&f.dir).unwrap();
    let media = dir.join("Media");
    std::fs::create_dir(&media).unwrap();
    let mut e = Engine::default();
    let preview = e.execute("file.preview_aaf", &json!({"path": dir.join("Separate mono.aaf"), "media_dir": media})).unwrap();
    for path in [dir.join("secret.mxf"), media.join("..").join("secret.mxf"), PathBuf::from("..")] {
        let mut plan = preview["plan"].clone();
        plan["sources"][0]["path"] = json!(path);
        e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": media, "selected": [0]})).unwrap();
        let src = e.session().sources.last().unwrap();
        assert_eq!(std::path::Path::new(&src.path).parent(), Some(media.as_path()), "{}", path.display());
    }
}

#[cfg(any(unix, windows))]
#[test]
fn long_opatom_conflict_requires_resolution_before_streaming() {
    let frames = (1 << 23) + 123;
    let f = MonoWavAaf::with_lengths(1, false, "mxf", [frames, 96_000]);
    let dir = std::path::absolute(&f.dir).unwrap();
    let recording = recordings_with_frames(&f, frames as i32);
    let conflict = dir.join("other.mxf");
    std::fs::write(dir.join("Dialogue.A1.mxf"), recording(0, 1)).unwrap();
    std::fs::write(&conflict, recording(0, -1)).unwrap();
    let mut e = Engine::default();
    let catalog = json!({"enabled":true,"folders":[dir]});
    e.execute("media.configure", &catalog).unwrap();
    let preview = f.preview().unwrap();
    let report = e.execute("file.import_aaf", &json!({"plan":preview["plan"],"media_dir":dir,"selected":[0]})).unwrap();
    assert!(report["offline"].to_string().contains("conflict"), "{report}");
    e.execute("media.refresh", &json!({})).unwrap();
    assert!(e.session().pool.is_empty());
    std::fs::remove_file(conflict).unwrap();
    e.execute("media.refresh", &json!({})).unwrap();
    let check = |e: &Engine| {
        let audio = e.session().pool.get(e.session().sources[0].id).unwrap();
        assert!(soundcraft_mix::streamed(audio).is_some());
        assert!(soundcraft_mix::source_span(audio, 0, 1).unwrap()[0][0] > 0.0);
    };
    check(&e);
    let saved = json!({"path":dir.join("resolved.scraft")});
    e.execute("session.save", &saved).unwrap();
    drop(e);
    let mut reopened = Engine::default();
    reopened.execute("media.configure", &catalog).unwrap();
    reopened.execute("session.open", &saved).unwrap();
    check(&reopened);
}

/// Only the first MXF exists. The missing reel has a large descriptor but
/// consumes no decoded PCM. Both sets of edits must survive the round trip.
#[cfg(any(unix, windows))]
#[test]
fn long_opatom_turnover_streams_across_save_and_reopen() {
    let frames = (1 << 23) + 123;
    let f = MonoWavAaf::with_lengths(1, false, "mxf", [frames, 1 << 30]);
    let path = f.dir.join("Dialogue.A1.mxf");
    std::fs::write(&path, recordings_with_frames(&f, frames as i32)(0, 1)).unwrap();
    let preview = f.preview().unwrap();
    let mut e = Engine::default();
    let args = json!({"plan":preview["plan"], "media_dir":f.dir, "selected":[0,1]});
    let report = e.execute("file.import_aaf", &args).unwrap();
    assert_eq!(report["offline"].as_array().unwrap().len(), 1, "{report}");
    let check = |e: &Engine| {
        let s = e.session();
        let source = |i: usize| s.tracks[i].clips()[0].source().unwrap();
        let audio = s.pool.get(source(0)).unwrap();
        assert!(soundcraft_mix::streamed(audio).is_some());
        assert_eq!(soundcraft_mix::source_frames(audio), frames as usize);
        assert!(!s.pool.contains(source(1)));
        assert_eq!(s.tracks[1].clips()[1].source_offset(), 16_000);
        for start in [soundcraft_mix::STREAM_BLOCK - 1, frames as usize - 3] {
            let samples = soundcraft_mix::source_span(audio, start, 3).unwrap();
            assert_eq!(samples[0].len(), 3);
            for (i, v) in samples[0].iter().enumerate() {
                let expected = (1_000_000 + ((start + i) % 251) * 20_000) as f32 / 8_388_608.0;
                assert!((v - expected).abs() < 1e-6, "{start} + {i}: {v} vs {expected}");
            }
        }
    };
    check(&e);
    let session = json!({"path": f.dir.join("Long.scraft")});
    e.execute("session.save", &session).unwrap();
    drop(e);
    let mut reopened = Engine::default();
    reopened.execute("session.open", &session).unwrap();
    check(&reopened);
}

/// A song whose linked WAVs are longer together than an import may hold in memory comes in: the long
/// ones play from disk, from where they are until a save copies them into the session.
#[cfg(any(unix, windows))]
#[test]
fn a_song_of_long_linked_wavs_plays_from_disk_and_a_save_copies_it() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::{FrameRate, Tick};
    use std::io::Write;
    let f = DocAaf::new();
    let sample = |n: usize| (n % 251) as i16 * 100;
    // The vocal has sound in it. The other is one empty WAV, longer than 1 << 27 samples.
    let (vocal, long) = ((1usize << 23) + 123, (1usize << 27) + 1);
    let mut sources = vec![f.source("Vocal.wav", 1, false), f.source("Room.wav", 1, false)];
    for (src, frames) in sources.iter_mut().zip([vocal, long]) {
        src.length = Tick::from_units(frames as i64, 48000);
        let mut wav = std::fs::File::create(f.dir.join(&src.name)).unwrap();
        wav.write_all(&craft_audio::pcm_wav_header(frames as u32 * 2, 1, 48000, 16)).unwrap();
        if frames == vocal {
            wav.write_all(&(0..frames).flat_map(|n| sample(n).to_le_bytes()).collect::<Vec<_>>()).unwrap();
        }
        wav.set_len(44 + frames as u64 * 2).unwrap();
    }
    let mut c = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 1000), cut(0, 1_920_000, 1000)]);
    c.tracks.push(CTrack { kind: CKind::Sound, name: "Room".into(), number: 2, channels: 1, items: vec![cut(1, 0, 1000)] });
    f.write(&Document { compositions: vec![c], sources, ..Default::default() });
    let mut e = Engine::default();
    let preview = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let args = |selected: Value| json!({"plan": preview["plan"], "media_dir": f.dir, "selected": selected});
    e.execute("file.import_aaf", &args(json!([0, 1]))).unwrap();
    let on_disk = |e: &Engine| e.session().sources.iter().all(|s| soundcraft_mix::streamed(e.session().pool.get(s.id).unwrap()).is_some());
    assert_eq!(e.session().sources.len(), 2);
    assert!(on_disk(&e));

    let mut e = Engine::default();
    e.execute("file.import_aaf", &args(json!([0]))).unwrap();
    let check = |e: &Engine| {
        assert!(on_disk(e));
        let clip = &e.session().tracks[0].clips()[1];
        let audio = e.session().pool.get(clip.source().unwrap()).unwrap();
        for start in [clip.source_offset() as usize, soundcraft_mix::STREAM_BLOCK - 1, vocal - 3] {
            let heard = soundcraft_mix::source_span(audio, start, 3).unwrap();
            let expected: Vec<_> = (start..start + 3).map(|n| f32::from(sample(n)) / 32768.0).collect();
            assert_eq!(heard[0], expected, "from {start}");
        }
    };
    check(&e);
    let session = json!({"path": f.dir.join("Saved").join("Song.scraft")});
    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    e.execute("session.save", &session).unwrap();
    std::fs::remove_file(f.dir.join("Vocal.wav")).unwrap();
    check(&e);
    let mut reopened = Engine::default();
    reopened.execute("session.open", &session).unwrap();
    check(&reopened);
}

/// A long WAV is counted as playing from disk before it is read, so it has to be what the plan says:
/// one that would be converted, and so held whole, is refused.
#[cfg(any(unix, windows))]
#[test]
fn a_long_linked_wav_must_be_what_the_plan_says() {
    use craft_aaf::model::Document;
    use craft_aaf::time::{FrameRate, Tick};
    let long = (1u32 << 23) + 124;
    let f = DocAaf::new();
    let mut src = f.source("Long.wav", 1, false);
    src.length = Tick::from_units(i64::from(long), 48_000);
    let file = f.dir.join(&src.name);
    sparse_wav(&file, 48_000, 1, 2, long, &[]);
    f.write(&Document {
        compositions: vec![sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)])],
        sources: vec![src],
        ..Default::default()
    });
    let plan = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap()["plan"].clone();
    let import = || {
        let mut e = Engine::default();
        let result = e.execute("file.import_aaf", &json!({"plan": plan, "media_dir": f.dir, "selected": [0]}));
        assert_eq!(e.session().sources.is_empty(), result.is_err());
        result.map_err(|e| e.to_string())
    };
    import().unwrap();

    // Swapped after the preview for one as long at another rate.
    sparse_wav(&file, 96_000, 1, 2, long, &[]);
    let err = import().unwrap_err();
    assert!(err.contains("changed since analysis"), "{err}");

    // A second description after the audio, which a decoder may follow: 96 kHz and 8-bit.
    let mut second = b"fmt \x10\0\0\0".to_vec();
    second.extend(&craft_audio::pcm_wav_header(0, 1, 96_000, 8)[20..36]);
    sparse_wav(&file, 48_000, 1, 2, long, &second);
    let err = import().unwrap_err();
    assert!(err.contains("changed since analysis"), "{err}");
}

#[cfg(any(unix, windows))]
#[test]
fn opatom_preflight_rejects_oversize_and_checks_the_real_recording() {
    let f = MonoWavAaf::mxf();
    let preview = f.preview().unwrap();
    let mut args = json!({"plan":preview["plan"], "media_dir":f.dir, "selected":[0]});
    let mut e = Engine::default();
    args["plan"]["sources"][0]["frames"] = json!((1_u64 << 30) + 1);
    let err = e.execute("file.import_aaf", &args).unwrap_err();
    assert!(err.to_string().contains("import memory limit"), "{err}");
    assert!(e.session().tracks.is_empty());
    std::fs::write(f.dir.join("Dialogue.A1.mxf"), recordings(&f)(0, 1)).unwrap();
    args["plan"]["sources"][0]["frames"] = json!(1 << 24);
    let report = e.execute("file.import_aaf", &args).unwrap();
    assert!(report["offline"].to_string().contains("differs from the AAF"), "{report}");
    assert!(e.session().pool.is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn a_kept_catalog_rechecks_copies_between_preview_and_import() {
    let (f, mut e, args) = direct_mxf();
    e.catalog_index = Some(f.dir.join("catalog.sqlite"));
    let other = f.dir.join("Media/other.mxf");
    std::fs::remove_file(&other).unwrap();
    e.execute("media.refresh", &json!({})).unwrap();
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    assert!(!preview["warnings"].to_string().contains("conflict"));
    std::fs::write(other, recordings(&f)(0, -1)).unwrap();
    let import = json!({"plan":preview["plan"], "media_dir":args["media_dir"], "selected":[0]});
    let report = e.execute("file.import_aaf", &import).unwrap();
    assert!(report["offline"].to_string().contains("conflict"), "{report}");
    assert!(e.session().pool.is_empty());
    assert!(e.execute("file.preview_aaf", &args).unwrap()["warnings"].to_string().contains("conflict"));
}

#[cfg(any(unix, windows))]
#[test]
fn split_folder_conflict_stays_offline_across_refresh_and_reopen() {
    let (f, mut e, args) = direct_mxf();
    let catalog = std::path::absolute(f.dir.join("Catalog")).unwrap();
    std::fs::create_dir(&catalog).unwrap();
    let other = catalog.join("other.mxf");
    std::fs::rename(f.dir.join("Media/other.mxf"), &other).unwrap();
    e.execute("media.configure", &json!({"enabled":true,"folders":[catalog]})).unwrap();
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    let import = json!({"plan":preview["plan"],"media_dir":args["media_dir"],"selected":[0]});
    let report = e.execute("file.import_aaf", &import).unwrap();
    assert!(report["offline"].to_string().contains("conflict"), "{report}");
    let offline = |e: &Engine| {
        assert!(e.session().pool.is_empty());
        assert!(e.session().sources[0].reference.digest.is_none());
    };
    offline(&e);
    e.execute("media.refresh", &json!({})).unwrap();
    offline(&e);
    let session = json!({"path":f.dir.join("split.scraft")});
    e.execute("session.save", &session).unwrap();
    for defer in [false, true] {
        e.defer_catalog = defer;
        e.execute("session.open", &session).unwrap();
        offline(&e);
        e.execute("media.refresh", &json!({})).unwrap();
        offline(&e);
    }
    let correct = recordings(&f)(0, 1);
    std::fs::write(other, &correct).unwrap();
    e.execute("media.refresh", &json!({})).unwrap();
    assert!(!e.session().pool.is_empty());
    assert_eq!(e.session().sources[0].reference.digest, Some(*blake3::hash(&correct).as_bytes()));
}

#[cfg(any(unix, windows))]
#[test]
fn foreign_mxf_hint_recovers_by_package_on_open_and_refresh() {
    let (f, mut e, args) = direct_mxf();
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    let import = json!({"plan":preview["plan"],"media_dir":args["media_dir"],"selected":[0]});
    e.execute("file.import_aaf", &import).unwrap();
    assert!(e.session().pool.is_empty());
    // A Windows drive on Unix, or a macOS filename with a colon on Windows.
    let hint = if cfg!(windows) { "/Volumes/Reel/09:15/take.mxf" } else { r"C:\Recordings\take.mxf" };
    e.session_mut().sources[0].path = hint.into();
    let session = json!({"path": f.dir.join("foreign.scraft")});
    e.execute("session.save", &session).unwrap();
    let media = f.dir.join("Media");
    let correct = std::fs::read(media.join("Dialogue.A1.mxf")).unwrap();
    for defer in [true, false] {
        let mut reader = Engine::default();
        reader.defer_catalog = defer;
        reader.execute("media.configure", &json!({"enabled":true,"folders":[std::path::absolute(&media).unwrap()]})).unwrap();
        std::fs::write(media.join("other.mxf"), recordings(&f)(0, -1)).unwrap();
        reader.execute("session.open", &session).unwrap();
        assert_eq!(reader.session().sources[0].path, hint);
        reader.execute("media.refresh", &json!({})).unwrap();
        assert!(reader.session().pool.is_empty());
        assert!(reader.session().sources[0].reference.digest.is_none());
        std::fs::remove_file(media.join("other.mxf")).unwrap();
        if defer {
            reader.execute("media.refresh", &json!({})).unwrap();
        } else {
            reader.execute("session.open", &session).unwrap();
        }
        let src = &reader.session().sources[0];
        assert!(reader.session().pool.contains(src.id), "{:?}", src.reference.location);
        assert_eq!(src.reference.digest, Some(*blake3::hash(&correct).as_bytes()));
    }
}

/// A recording last seen on another system can't be found by its path here. The session can still be
/// saved to another folder, and keeps that path for the computer it came from.
#[cfg(any(unix, windows))]
#[test]
fn a_session_with_a_foreign_mxf_hint_is_saved_to_another_folder() {
    let (f, mut e, args) = direct_mxf();
    let preview = e.execute("file.preview_aaf", &args).unwrap();
    let import = json!({"plan":preview["plan"],"media_dir":args["media_dir"],"selected":[0]});
    e.execute("file.import_aaf", &import).unwrap();
    let hints: &[&str] = if cfg!(windows) {
        &["/Volumes/Reel/09:15/take.mxf", "/Volumes/Reel/take.mxf"]
    } else {
        &[r"C:\Recordings\take.mxf", r"\\192.0.2.1\reel\take.mxf"]
    };
    for (i, hint) in hints.iter().enumerate() {
        e.session_mut().sources[0].path = (*hint).into();
        e.execute("session.save", &json!({"path": f.dir.join(format!("first{i}.scraft"))})).unwrap();
        let moved = json!({"path": f.dir.join(format!("elsewhere{i}/second.scraft"))});
        e.execute("session.save", &moved).unwrap_or_else(|err| panic!("{hint}: {err}"));
        let mut reader = Engine::default();
        reader.execute("session.open", &moved).unwrap();
        assert_eq!(reader.session().sources[0].path, *hint);
        assert_eq!(reader.session().tracks[0].clips().len(), e.session().tracks[0].clips().len());
    }
    // A path from the old session's folder still leads to the same file.
    e.execute("session.save", &json!({"path": f.dir.join("third.scraft")})).unwrap();
    e.session_mut().sources[0].path = "Media/take.mxf".into();
    e.execute("session.save", &json!({"path": f.dir.join("elsewhere0/third.scraft")})).unwrap();
    let kept = std::path::absolute(f.dir.join("Media").join("take.mxf")).unwrap();
    assert_eq!(std::path::Path::new(&e.session().sources[0].path), kept);
    // From the top of the old session's drive: saving on another drive must not move it there.
    #[cfg(windows)]
    {
        e.execute("session.save", &json!({"path": f.dir.join("fourth.scraft")})).unwrap();
        e.session_mut().sources[0].path = r"\Media\take.mxf".into();
        e.execute("session.save", &json!({"path": f.dir.join("elsewhere0/fourth.scraft")})).unwrap();
        let kept = std::path::absolute(&f.dir).unwrap().ancestors().last().unwrap().join(r"Media\take.mxf");
        assert_eq!(std::path::Path::new(&e.session().sources[0].path), kept);
    }
    // One that names no file from the old folder could name one from the new folder.
    e.execute("session.save", &json!({"path": f.dir.join("fifth.scraft")})).unwrap();
    let climbs = "../".repeat(f.dir.components().count() + 1) + "take.mxf";
    e.session_mut().sources[0].path = climbs;
    let deeper = f.dir.join("elsewhere0/a/b/c/fifth.scraft");
    assert!(e.execute("session.save", &json!({"path": deeper})).is_err());
    assert!(!deeper.exists());
}

/// The file in the chosen folder is the recording, but not as long as the AAF says, so it can't be
/// used. Another copy from the Media Folders with other audio doesn't quietly take its place.
#[cfg(any(unix, windows))]
#[test]
fn an_unusable_mxf_in_the_chosen_folder_is_still_checked_against_the_media_folders() {
    let (f, mut e, args) = direct_mxf();
    let direct = f.dir.join("Media/Dialogue.A1.mxf");
    let catalog = std::path::absolute(f.dir.join("Catalog")).unwrap();
    std::fs::create_dir(&catalog).unwrap();
    std::fs::rename(f.dir.join("Media/other.mxf"), catalog.join("other.mxf")).unwrap();
    e.execute("media.configure", &json!({"enabled":true,"folders":[catalog]})).unwrap();
    std::fs::write(&direct, recordings_with_frames(&f, 1_000)(0, 1)).unwrap();
    let import = |e: &mut Engine| {
        let preview = e.execute("file.preview_aaf", &args).unwrap();
        let plan = json!({"plan":preview["plan"],"media_dir":args["media_dir"],"selected":[0]});
        e.execute("file.import_aaf", &plan).unwrap()["offline"].to_string()
    };
    let offline = import(&mut e);
    assert!(offline.contains("conflict"), "{offline}");
    assert!(e.session().pool.is_empty());
    e.execute("edit.undo", &json!({})).unwrap();
    // A copy cut off partway through its audio still names the recording, so it counts as a conflict too.
    let whole = recordings(&f)(0, 1);
    std::fs::write(&direct, &whole[..whole.len() * 3 / 4]).unwrap();
    let offline = import(&mut e);
    assert!(offline.contains("conflict"), "{offline}");
    assert!(e.session().pool.is_empty());
    e.execute("edit.undo", &json!({})).unwrap();
    // Another recording, a damaged file or none at all in the chosen folder doesn't rule out the copy.
    for bytes in [Some(recordings(&f)(1, 1)), Some(b"not an MXF".to_vec()), None] {
        match bytes {
            Some(bytes) => std::fs::write(&direct, bytes).unwrap(),
            None => std::fs::remove_file(&direct).unwrap(),
        }
        assert_eq!(import(&mut e), "[]");
        assert!(!e.session().pool.is_empty());
        e.execute("edit.undo", &json!({})).unwrap();
    }
    // Something there that can't be opened could be the recording: no copy takes its place.
    std::fs::create_dir(&direct).unwrap();
    let offline = import(&mut e);
    assert_ne!(offline, "[]");
    assert!(e.session().pool.is_empty());
}

/// Writes `doc` as an OMF with the shared writer (the one OMF export uses) and returns its path.
fn write_omf(f: &DocAaf, doc: &craft_aaf::model::Document) -> PathBuf {
    let identity =
        craft_aaf::Identity { company: "Craft", product: "soundcraft tests", version: "1", platform: "test", product_id: *b"soundcraft-test." };
    let path = f.dir.join("Doc.omf");
    std::fs::write(&path, craft_aaf::omf::write(doc, &identity, &mut craft_aaf::Report::default()).unwrap()).unwrap();
    path
}

/// An OMF with embedded audio comes in through the same import as an embedded AAF: the edits keep
/// their timeline position, source offset, static gain and transitions (as fades), and share one
/// complete source whose samples are the embedded ones.
#[test]
fn an_omf_with_embedded_audio_imports_its_edits_gain_and_fades() {
    use craft_aaf::model::{CItem, CTransition, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let CItem::Clip(mut quiet) = cut(0, 73, 10) else { unreachable!() };
    quiet.gain = Some(Gain::Constant(0.5));
    let fade = CItem::Transition(CTransition { len: Tick::from_units(4, 25), cut: Tick::from_units(2, 25), effect: "constant_power".into() });
    let items = vec![CItem::Filler(Tick::from_units(4, 25)), CItem::Clip(quiet), fade, cut(0, 19200, 10)];
    let doc = craft_aaf::model::Document {
        compositions: vec![sound_composition("Omf", FrameRate::FPS_25, items)],
        sources: vec![f.source("Embedded", 96000, true)],
        ..Default::default()
    };
    let path = write_omf(&f, &doc);
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
    assert_eq!(p["tracks"].as_array().unwrap().len(), 1, "{p}");
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    let t = &e.session().tracks[0];
    let [first, second] = t.clips() else { panic!("two clips expected, got {}", t.clips().len()) };
    assert!(first.start > 0, "the filler before the first edit is kept");
    assert_eq!(first.source_offset(), 73);
    assert!(second.start > first.start && second.source_offset() > first.source_offset());
    assert!(first.gain_db < second.gain_db, "the first edit's lower gain is kept");
    assert!(first.fade_out.len > 0 && second.fade_in.len > 0, "the transition becomes fades");
    assert_eq!(p["format"], "omf");
    assert_eq!(second.source(), first.source(), "both edits share one source");
    let pcm = e.session().pool.get(first.source().unwrap()).unwrap().channel(0).unwrap();
    assert_eq!(pcm.len(), 96000);
    assert!(pcm.iter().enumerate().all(|(i, s)| *s == f32::from(i as i16) / 32768.0), "the embedded samples come in unchanged");
}

/// Replaces every `from` in the file at `path` with `to` of the same length: what the shared writer never writes.
fn patch(path: &std::path::Path, from: &[u8], to: &[u8]) {
    assert_eq!(from.len(), to.len());
    let mut bytes = std::fs::read(path).unwrap();
    let at: Vec<usize> = bytes.windows(from.len()).enumerate().filter(|(_, w)| *w == from).map(|(i, _)| i).collect();
    assert!(!at.is_empty(), "nothing to replace");
    for i in at {
        bytes[i..i + to.len()].copy_from_slice(to);
    }
    std::fs::write(path, bytes).unwrap();
}

/// The OMF specification writes 29.97 fps as 2997/100. It is the same session as with 30000/1001, start timecode
/// included.
#[test]
fn an_omf_at_2997_over_100_is_a_29_97_session() {
    use craft_aaf::time::FrameRate;
    let import = |rate: FrameRate| {
        let f = DocAaf::new();
        let mut c = sound_composition("Rate", rate, vec![cut(0, 0, 10)]);
        c.start_tc = 108_000;
        let path =
            write_omf(&f, &craft_aaf::model::Document { compositions: vec![c], sources: vec![f.source("Take", 48000, true)], ..Default::default() });
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        (e.session().frame_rate, e.session().timecode_start)
    };
    let standard = import(FrameRate { num: 30000, den: 1001 });
    assert_eq!(import(FrameRate { num: 2997, den: 100 }), standard);
    assert!(standard.1 > 0, "the start timecode is kept");
}

/// 48000/1001 is a session rate the shared library's rounding does not know: it stays 47.952 fps.
#[test]
fn an_omf_at_47_952_fps_is_a_47_952_session() {
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let c = sound_composition("Rate", FrameRate { num: 48000, den: 1001 }, vec![cut(0, 0, 10)]);
    let path =
        write_omf(&f, &craft_aaf::model::Document { compositions: vec![c], sources: vec![f.source("Take", 48000, true)], ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(e.session().frame_rate, soundcraft_time::FrameRate::Fps47_952);
}

/// OMF has no clip name of its own: only the shared writer adds one. Without it a clip takes its source's name.
#[test]
fn an_omf_clip_without_a_name_takes_its_sources() {
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let doc = craft_aaf::model::Document {
        compositions: vec![sound_composition("Names", FrameRate::FPS_25, vec![cut(0, 0, 10)])],
        sources: vec![f.source("Boom", 48000, true)],
        ..Default::default()
    };
    let path = write_omf(&f, &doc);
    patch(&path, b"FilmCraft:SCLP:ClipName", b"FilmCraft:SCLP:NoneName");
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
    let r = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    assert_eq!(e.session().tracks[0].clips()[0].name, "Boom");
    assert!(r.to_string().contains("\"clip\":\"Boom\""), "the handle report names it too: {r}");
}

/// A fade a clip carries itself is not read, and the preview says so. A file without one gets no such notice.
#[test]
fn an_omf_with_fades_on_its_clips_says_they_were_not_imported() {
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let doc = craft_aaf::model::Document {
        compositions: vec![sound_composition("Fades", FrameRate::FPS_25, vec![cut(0, 0, 10)])],
        sources: vec![f.source("Take", 48000, true)],
        ..Default::default()
    };
    let path = write_omf(&f, &doc);
    let noted = || {
        let p = Engine::default().execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
        p.to_string().contains("clip fades were not imported")
    };
    assert!(!noted());
    // The clip's name property becomes its fade length: any value but zero is a fade.
    patch(&path, b"FilmCraft:SCLP:ClipName\0", b"OMFI:SCLP:FadeInLength\0\0");
    assert!(noted());
}

/// An OMF whose edits use media files beside it, not embedded audio, is refused with a message that
/// says so, before anything is imported.
#[test]
fn an_omf_with_external_media_is_refused_clearly() {
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let doc = craft_aaf::model::Document {
        compositions: vec![sound_composition("External", FrameRate::FPS_25, vec![cut(0, 0, 10)])],
        sources: vec![f.source("External.wav", 48000, false)],
        ..Default::default()
    };
    let path = write_omf(&f, &doc);
    let mut e = Engine::default();
    let err = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap_err().to_string();
    assert!(err.contains("OMF") && err.contains("embedded"), "{err}");
    assert!(e.session().tracks.is_empty());
}

/// Two tracks of one clip each, on sources `a` and `b`.
fn two_track_omf(f: &DocAaf, a: craft_aaf::model::Source, b: craft_aaf::model::Source) -> PathBuf {
    let mut c = sound_composition("Two", craft_aaf::time::FrameRate::FPS_25, vec![cut(0, 0, 10)]);
    c.tracks.push(craft_aaf::model::CTrack { name: "A2".into(), number: 2, items: vec![cut(1, 0, 10)], ..c.tracks[0].clone() });
    write_omf(f, &craft_aaf::model::Document { compositions: vec![c], sources: vec![a, b], ..Default::default() })
}

/// The shared OMF reader leaves out embedded audio over 16 MiB per source (craft-libs#7189). Such a
/// source never imports as silence or passes for an external file: its track is refused by name and
/// the others still import, and with nothing else to import the preview itself is refused.
#[test]
fn an_omf_source_too_large_for_the_reader_is_refused_by_name_and_never_imports_as_silence() {
    let f = DocAaf::new();
    const FRAMES: usize = 9 << 20; // 18 MiB of 16-bit mono
    let path = two_track_omf(&f, f.source("Long take", FRAMES, true), f.source("Short take", 48000, true));
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
    let says = |text: &str| text.contains("Long take") && text.contains("16 MiB") && !text.contains("external");
    assert!(p["tracks"][0]["importable"] == false && says(p["tracks"][0]["problem"].as_str().unwrap()), "{p}");
    assert_eq!(p["tracks"][1]["importable"], true, "{p}");
    assert!(p["warnings"].as_array().unwrap().iter().any(|w| says(w.as_str().unwrap())), "{p}");
    let refused = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap_err().to_string();
    assert!(says(&refused), "{refused}");
    assert!(e.session().tracks.is_empty());
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [1]})).unwrap();
    assert_eq!(e.session().tracks.len(), 1);

    let path = two_track_omf(&f, f.source("Long take", FRAMES, true), f.source("Other long take", FRAMES, true));
    let refused = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap_err().to_string();
    assert!(says(&refused), "{refused}");
}

/// 8-bit embedded audio is refused with its depth named; the rest of the file still imports.
#[test]
fn an_omf_track_with_8_bit_audio_is_refused_by_its_depth() {
    let f = DocAaf::new();
    let mut low = f.source("Low", 48000, true);
    (low.bits, low.embedded) = (8, Some(vec![128; 48000].into()));
    let path = two_track_omf(&f, low, f.source("Full", 48000, true));
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
    assert!(p["tracks"][0]["problem"].as_str().unwrap().contains("8-bit"), "{p}");
    assert_eq!(p["tracks"][1]["importable"], true, "{p}");
}

/// An OMF over 1 GiB is refused before it is read, and one saved again after the preview is refused
/// by the import.
#[test]
fn an_omf_that_is_too_large_or_changed_since_the_preview_is_refused() {
    let f = DocAaf::new();
    let path = two_track_omf(&f, f.source("A", 48000, true), f.source("B", 48000, true));
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    two_track_omf(&f, f.source("A", 48000, true), f.source("B", 96000, true));
    let refused = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap_err().to_string();
    assert!(refused.contains("changed since analysis"), "{refused}");
    assert!(e.session().tracks.is_empty());

    // Sparse: only the container label at its end is written.
    use std::io::{Seek, SeekFrom, Write};
    let large = f.dir.join("Large.omf");
    let mut file = std::fs::File::create(&large).unwrap();
    file.seek(SeekFrom::Start(1 << 30)).unwrap();
    file.write_all(&bytes[bytes.len() - 24..]).unwrap();
    let refused = e.execute("file.preview_aaf", &json!({"path": large, "media_dir": f.dir})).unwrap_err().to_string();
    assert!(refused.contains("larger than 1024 MiB"), "{refused}");
}

/// A linear crossfade that our OMF export named comes back linear; any other transition becomes
/// equal-power, and only that one is reported as such.
#[test]
fn an_omf_transition_named_linear_keeps_its_curve() {
    use craft_aaf::model::{CItem, CTransition};
    use craft_aaf::time::{FrameRate, Tick};
    let import = |effect: &str| {
        let f = DocAaf::new();
        let fade = CItem::Transition(CTransition { len: Tick::from_units(4, 25), cut: Tick::from_units(2, 25), effect: effect.into() });
        let doc = craft_aaf::model::Document {
            compositions: vec![sound_composition("Curve", FrameRate::FPS_25, vec![cut(0, 0, 10), fade, cut(0, 19200, 10)])],
            sources: vec![f.source("Embedded", 96000, true)],
            ..Default::default()
        };
        let path = write_omf(&f, &doc);
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": f.dir})).unwrap();
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
        let [a, b] = e.session().tracks[0].clips() else { panic!("two clips expected") };
        assert!(a.fade_out.len > 0 && a.fade_out.shape == b.fade_in.shape);
        (a.fade_out.shape, p["warnings"].to_string().contains("equal-power"))
    };
    assert_eq!(import("linear"), (soundcraft_model::FadeShape::Linear, false));
    assert_eq!(import("constant_power"), (soundcraft_model::FadeShape::EqualPower, true));
    assert_eq!(import("other"), (soundcraft_model::FadeShape::EqualPower, true));
}

/// An AAF is recognised by how it starts: one whose last bytes happen to be an OMF's container
/// label still imports as AAF.
#[test]
fn an_aaf_that_ends_like_an_omf_is_still_read_as_aaf() {
    let f = DocAaf::new();
    let doc = craft_aaf::model::Document {
        compositions: vec![sound_composition("Aaf", craft_aaf::time::FrameRate::FPS_25, vec![cut(0, 0, 10)])],
        sources: vec![f.source("Embedded", 48000, true)],
        ..Default::default()
    };
    f.write(&doc);
    let omf = std::fs::read(write_omf(&f, &doc)).unwrap();
    let mut aaf = std::fs::read(f.path()).unwrap();
    // One more 4096-byte sector, which the compound file does not use.
    aaf.extend(vec![0; 4096 - 24]);
    aaf.extend(&omf[omf.len() - 24..]);
    std::fs::write(f.path(), aaf).unwrap();
    let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["format"], "aaf", "{p}");
    assert_eq!(p["tracks"][0]["importable"], true, "{p}");
}

/// A stereo WAV at a rate no session has, or one the host can't convert, is left out, and the mono WAV on the same track
/// comes in, by both readers.
/// Two layouts that could both come in are still refused.
#[test]
fn a_file_that_is_left_out_does_not_count_as_a_second_layout_on_its_track() {
    use craft_aaf::{model::Document, time::FrameRate, time::Tick};
    struct Files(u32);
    impl MediaResolver for Files {
        fn resolve(&mut self, locator: &std::path::Path) -> Result<MediaInfo, MediaError> {
            let odd = locator.ends_with("Odd.wav");
            let (channels, sample_rate) = if odd { (2, self.0) } else { (1, 48_000) };
            let frames = u64::from(sample_rate);
            Ok(MediaInfo { path: locator.to_string_lossy().into(), relinked_from: None, channels, frames, sample_rate, aiff: false })
        }
        fn converts(&self, wav: &soundcraft_interchange::Media, _: u32) -> bool {
            wav.sample_rate != 44_100
        }
    }
    for (rate, comes_in) in [(4_000, true), (44_100, true), (96_000, false), (48_000, false)] {
        for items in [vec![cut(0, 0, 10), cut(1, 0, 10)], vec![cut(1, 0, 10), cut(0, 0, 10)]] {
            let f = DocAaf::new();
            let mut odd = f.source("Odd.wav", 1, false);
            (odd.sample_rate, odd.channels, odd.file_channels, odd.length) = (rate, 2, 2, Tick::from_units(rate.into(), rate.into()));
            let sources = vec![odd, f.source("Voice.wav", 48_000, false)];
            f.write(&Document { compositions: vec![sound_composition("Song", FrameRate::FPS_25, items)], sources, ..Default::default() });
            let options = AafOptions { composition: None, base_dir: &f.dir, default_name: "Song", session_rate: Some(48_000) };
            let open = || std::fs::File::open(f.path()).unwrap();
            for plan in [read_turnover_from(open(), &options, &mut Files(rate)), read_aaf(open(), &options, &mut Files(rate))] {
                match plan {
                    Ok(p) => assert_eq!((comes_in, p.tracks[0].channels, p.tracks[0].clips.len()), (true, 1, 1), "{:?}", p.warnings),
                    Err(e) => assert!(!comes_in && e.to_string().contains("Mixed channel layouts"), "{e}"),
                }
            }
        }
    }
}

/// A stereo WAV too long to convert, on the same track as a mono one, is left out and named: the mono one comes in.
#[cfg(any(unix, windows))]
#[test]
fn a_wav_too_long_to_convert_does_not_refuse_the_song_for_its_layout() {
    use craft_aaf::{model::Document, time::FrameRate, time::Tick};
    for items in [vec![cut(0, 0, 10), cut(1, 0, 10)], vec![cut(1, 0, 10), cut(0, 0, 10)]] {
        let f = DocAaf::new();
        let mut endless = f.source("Endless.wav", 1, false);
        let frames = 1i64 << 28;
        (endless.sample_rate, endless.channels, endless.file_channels) = (44_100, 2, 2);
        endless.length = Tick::from_units(frames, 44_100);
        // Silent and sparse.
        let header = craft_audio::pcm_wav_header(2 * frames as u32, 2, 44_100, 8);
        let mut file = std::fs::File::create(f.dir.join(&endless.name)).unwrap();
        std::io::Write::write_all(&mut file, &header).unwrap();
        file.set_len(header.len() as u64 + 2 * frames as u64).unwrap();
        let sources = vec![endless, f.source("Voice.wav", 48_000, false), f.source("Other.wav", 48_000, false)];
        let mut c = sound_composition("Song", FrameRate::FPS_25, items);
        c.tracks.push(craft_aaf::model::CTrack { name: "A2".into(), number: 2, items: vec![cut(2, 0, 10)], ..c.tracks[0].clone() });
        f.write(&Document { compositions: vec![c], sources, ..Default::default() });
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        assert!(p["warnings"].to_string().contains("Endless.wav") && p["warnings"].to_string().contains("too long to convert"), "{p}");
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
        let track = &e.session().tracks[0];
        assert_eq!((track.channels(), track.clips().len()), (1, 1));
    }
}

/// A missing WAV that would be too long to convert can't come online later, so it is left out and doesn't decide the channels of its track:
/// the clip of another missing WAV there stays. Its own edits are counted as skipped, not as kept.
#[cfg(any(unix, windows))]
#[test]
fn a_missing_wav_too_long_to_convert_has_no_say_in_its_track() {
    use craft_aaf::{model::Document, time::FrameRate, time::Tick};
    for items in [vec![cut(0, 0, 10), cut(1, 0, 10)], vec![cut(1, 0, 10), cut(0, 0, 10)]] {
        let f = DocAaf::new();
        let mut endless = f.source("Endless.wav", 48_000, false);
        (endless.sample_rate, endless.channels, endless.file_channels) = (44_100, 2, 2);
        endless.length = Tick::from_units(1i64 << 28, 44_100);
        let sources = vec![endless, f.source("Gone.wav", 48_000, false), f.source("Here.wav", 48_000, false)];
        let mut c = sound_composition("Song", FrameRate::FPS_25, items);
        c.tracks.push(craft_aaf::model::CTrack { name: "A2".into(), number: 2, items: vec![cut(2, 0, 10)], ..c.tracks[0].clone() });
        f.write(&Document { compositions: vec![c], sources, ..Default::default() });
        for gone in ["Endless.wav", "Gone.wav"] {
            std::fs::remove_file(f.dir.join(gone)).unwrap();
        }
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        let notes: Vec<_> = p["plan"]["warnings"].as_array().unwrap().iter().filter_map(serde_json::Value::as_str).collect();
        let says = |file: &str, what: &str| notes.iter().any(|n| n.contains(file) && n.contains(what));
        assert!(says("Endless.wav", "too long to convert") && !says("Endless.wav", "kept without sound"), "{notes:?}");
        assert!(says("Gone.wav", "1 edit(s) kept without sound"), "{notes:?}");
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1]})).unwrap();
        let track = &e.session().tracks[0];
        assert_eq!((track.channels(), track.clips().len()), (1, 1));
    }
}

/// Takes every locator as a stereo WAV, so a damaged copy is read as far as it goes.
struct AnyMedia;
impl MediaResolver for AnyMedia {
    fn resolve(&mut self, locator: &std::path::Path) -> Result<MediaInfo, MediaError> {
        Ok(MediaInfo { path: locator.to_string_lossy().into(), relinked_from: None, channels: 2, frames: 384_000, sample_rate: 48_000, aiff: false })
    }
}

/// An AAF is a file people are sent: cut short anywhere or with bytes changed, both readers give
/// a plan or an error, never a panic. The damaged copies come from the synthetic fixture with a
/// fixed seed, so a failure names a case that reruns the same way.
#[test]
fn damaged_aaf_files_are_read_as_plans_or_errors_never_panics() {
    let good = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synthetic-two-tracks.aaf")).unwrap();
    let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
    for len in (0..good.len()).step_by(4096).chain([1, 75, 76, 511, 513, 1023, 1025]) {
        cases.push((format!("cut to {len} bytes"), good[..len].to_vec()));
    }
    let mut x: u64 = 0x2779;
    let mut next = move || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    for case in 0..400 {
        let mut bytes = good.clone();
        let kind = next() % 4;
        for _ in 0..1 + next() % 6 {
            // Most changes land in the first sectors (the header, allocation tables and
            // directory), where a wrong value changes how the rest of the file is read.
            let span = [4096, 64 * 1024, bytes.len()][(next() % 3) as usize].min(bytes.len());
            let at = (next() % span as u64) as usize;
            match kind {
                0 => bytes[at] = next() as u8,
                1 => {
                    let at = (at & !3).min(bytes.len() - 4);
                    let edge = [0, 1, 0xFFFF_FFFF, 0xFFFF_FFFE, 0x7FFF_FFFF, 0x8000_0000, 0x1_0000][(next() % 7) as usize];
                    bytes[at..at + 4].copy_from_slice(&u32::to_le_bytes(edge));
                }
                2 => {
                    let to = (at + (next() % 64) as usize).min(bytes.len());
                    bytes.drain(at..to);
                }
                _ => {
                    let extra: Vec<u8> = (0..next() % 64).map(|_| next() as u8).collect();
                    bytes.splice(at..at, extra);
                }
            }
        }
        cases.push((format!("case {case} (kind {kind})"), bytes));
    }
    let options = AafOptions { composition: None, base_dir: std::path::Path::new("."), default_name: "Damaged", session_rate: None };
    let (mut read, mut panics) = (0, Vec::new());
    for (what, bytes) in &cases {
        let turnover = std::panic::catch_unwind(|| read_turnover_from(Cursor::new(bytes.clone()), &options, &mut AnyMedia).is_ok());
        let strict = std::panic::catch_unwind(|| read_aaf(Cursor::new(bytes), &options, &mut AnyMedia).is_ok());
        for (reader, outcome) in [("turnover reader", turnover), ("read_aaf", strict)] {
            match outcome {
                Ok(plan) => read += usize::from(plan),
                Err(_) => panics.push(format!("{reader}, {what}")),
            }
        }
    }
    assert!(panics.is_empty(), "{} of {} damaged files panicked:\n{}", panics.len(), cases.len(), panics.join("\n"));
    assert!(read > 0, "some damaged copies still read, so the sweep reaches past the file's header");
}

/// A long linked WAV that another program writes again, shorter, before the first save: the save says so.
#[cfg(any(unix, windows))]
#[test]
fn a_long_wav_cut_short_before_the_first_save_is_named() {
    use craft_aaf::model::Document;
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let frames = (1usize << 23) + 5;
    let mut src = f.source("Vocal.wav", 1, false);
    src.length = Tick::from_units(frames as i64, 48_000);
    let file = f.dir.join("Vocal.wav");
    let wav = |frames: usize| [craft_audio::pcm_wav_header(frames as u32 * 2, 1, 48_000, 16), 8_000i16.to_le_bytes().repeat(frames)].concat();
    std::fs::write(&file, wav(frames)).unwrap();
    let composition = sound_composition("Song", FrameRate::FPS_25, vec![cut(0, 0, 25)]);
    f.write(&Document { compositions: vec![composition], sources: vec![src], ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    // Its start was read last, as when the clip is cued.
    soundcraft_mix::source_span(e.session().pool.get(e.session().sources[0].id).unwrap(), 0, 100).unwrap();
    std::fs::write(&file, wav(100_000)).unwrap();
    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    let saved = e.execute("session.save", &json!({"path": f.dir.join("Saved/Song.scraft")})).unwrap();
    assert!(saved["warning"].as_str().is_some_and(|w| w.contains("Vocal.wav")), "{saved}");
}

/// An AAF with audio inside, as an editor sends it: fades of both curves, a drawn gain line and two
/// markers arrive in the session, moved with the clips.
#[test]
fn an_embedded_aaf_brings_its_fades_gain_lines_and_markers() {
    use craft_aaf::model::{CItem, CMarker, CTransition, Document, Gain};
    use craft_aaf::time::{FrameRate, Tick};
    use soundcraft_model::{FadeShape, MarkerKind};
    let f = DocAaf::new();
    let fade = |frames: i64, effect: &str| {
        CItem::Transition(CTransition { len: Tick::from_units(frames, 25), cut: Tick::from_units(frames / 2, 25), effect: effect.into() })
    };
    let line = Gain::Varying { linear: true, points: vec![(Tick::ZERO, 1.0), (Tick::from_units(25, 25), 0.1), (Tick::from_units(50, 25), 1.0)] };
    let mut c = sound_composition(
        "Turnover",
        FrameRate::FPS_25,
        vec![with_gain(cut(0, 0, 50), line), fade(4, "linear"), cut(0, 9600, 50), fade(6, "constant_power"), cut(0, 19200, 50)],
    );
    let marker = |at: i64, frames: i64, name: &str, comment: &str, color: Option<&str>| CMarker {
        start: Tick::from_units(at, 25),
        duration: Tick::from_units(frames, 25),
        name: name.into(),
        comment: comment.into(),
        color: color.map(Into::into),
    };
    let note = "long note ".repeat(40);
    c.markers = vec![marker(10, 1, "Door slam", "too loud", Some("Red")), marker(30, 20, "Fix this line", "", None), marker(60, 0, &note, "", None)];
    f.write(&Document { compositions: vec![c], sources: vec![f.source("Embedded", 192_000, true)], ..Default::default() });

    let mut e = existing();
    e.execute("markers.add", &json!({"name": "Mine", "at": 5})).unwrap();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["markers"], 3);
    let colors = |report: &Value| report["warnings"].as_array().unwrap().iter().any(|w| w == "Marker colors are not imported (1 occurrences)");
    assert!(colors(&p), "{p}");
    let import = |e: &mut Engine, markers: Value| {
        e.execute(
            "file.import_aaf",
            &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0], "mapping": "relative", "offset_samples": 1000, "markers": markers}),
        )
    };
    assert!(import(&mut e, json!("yes")).is_err(), "`markers` is true or false");
    let report = import(&mut e, json!(true)).unwrap();
    assert_eq!(report["markers"], 3);
    assert!(colors(&report), "{report}");

    let clips = e.session().tracks.last().unwrap().clips();
    let fades: Vec<_> = clips.iter().map(|c| ((c.fade_in.len > 0, c.fade_in.shape), (c.fade_out.len > 0, c.fade_out.shape))).collect();
    let (none, straight, power) = ((false, FadeShape::EqualPower), (true, FadeShape::Linear), (true, FadeShape::EqualPower));
    assert_eq!(fades, [(none, straight), (straight, power), (power, none)]);
    let first = &clips[0];
    // Halfway down a straight line from 1 to 0.1 the amplitude is 0.55.
    for (at, amplitude) in [(0, 1.0f32), (24_000, 0.55), (48_000, 0.1), (72_000, 0.55), (96_000, 1.0)] {
        let db = first.gain_db + first.env_db_at(at);
        assert!((db - 20.0 * amplitude.log10()).abs() < 0.3, "{db} dB at {at}");
    }

    let markers: Vec<_> = e.session().markers.iter().map(|m| (m.name.as_str(), m.kind, m.start, m.end, m.comments.as_str())).collect();
    assert_eq!(
        markers,
        [
            ("Mine", MarkerKind::Marker, 5, 5, ""),
            ("Door slam", MarkerKind::Marker, 20_200, 20_200, "too loud"),
            ("Fix this line", MarkerKind::Selection, 58_600, 97_000, ""),
            (&note[..256], MarkerKind::Marker, 116_200, 116_200, note.as_str()),
        ]
    );
    let mut numbers: Vec<_> = e.session().markers.iter().map(|m| m.number).collect();
    numbers.sort_unstable();
    numbers.dedup();
    assert_eq!(numbers.len(), 4, "each has its own number");
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().markers.len(), 1, "the import is one undo step");

    let without = import(&mut e, json!(false)).unwrap();
    assert_eq!(without["markers"], 0);
    assert!(!colors(&without), "nothing is lost of markers that weren't wanted: {without}");
    assert_eq!(e.session().markers.len(), 1, "left out when asked");
}

/// At 50 fps two frames are shorter than one at film rate, and still a range. Text past the session's
/// limits is said to be shortened.
#[test]
fn a_two_frame_marker_at_50_fps_is_a_selection_and_long_text_is_noted() {
    use craft_aaf::model::{CMarker, Document};
    use craft_aaf::time::{FrameRate, Tick};
    use soundcraft_model::{MAX_COMMENT_CHARS, MarkerKind};
    let f = DocAaf::new();
    let mut c = sound_composition("Fast", FrameRate::new(50, 1), vec![cut(0, 0, 50)]);
    let marker = |at: i64, frames: i64, comment: String| CMarker {
        start: Tick::from_units(at, 50),
        duration: Tick::from_units(frames, 50),
        name: "M".into(),
        comment,
        color: None,
    };
    c.markers = vec![marker(10, 1, String::new()), marker(20, 2, "x".repeat(MAX_COMMENT_CHARS + 1))];
    f.write(&Document { compositions: vec![c], sources: vec![f.source("Embedded", 192_000, true)], ..Default::default() });
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]})).unwrap();
    let markers: Vec<_> = e.session().markers.iter().map(|m| (m.kind, m.start, m.end)).collect();
    assert_eq!(markers, [(MarkerKind::Marker, 9_600, 9_600), (MarkerKind::Selection, 19_200, 21_120)]);
    let notice = "Marker names or comments longer than the session allows were shortened (1 occurrences)";
    for said in [&p, &report] {
        assert!(said["warnings"].as_array().unwrap().iter().any(|w| w == notice), "{said}");
    }
}

/// Names longer than a session holds are shortened, and a track whose name is taken gets another one. The report
/// says both.
#[test]
fn long_names_and_taken_track_names_import_with_a_notice() {
    use craft_aaf::model::{CItem, Document};
    use craft_aaf::time::FrameRate;
    let long = "n".repeat(MAX_NAME_CHARS + 50);
    for embedded in [true, false] {
        let f = DocAaf::new();
        let mut source = f.source("Kick.wav", 48000, embedded);
        source.name.clone_from(&long);
        let mut edit = cut(0, 0, 10);
        if let CItem::Clip(clip) = &mut edit {
            clip.name.clone_from(&long);
        }
        let mut c = sound_composition(&long, FrameRate::FPS_25, vec![edit]);
        let mut second = c.tracks[0].clone();
        second.number = 2;
        let mut third = second.clone();
        (third.number, third.name) = (3, long.clone());
        let mut fourth = third.clone();
        fourth.number = 4;
        c.tracks.extend([second, third, fourth]);
        f.write(&Document { compositions: vec![c], sources: vec![source], ..Default::default() });
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        assert_eq!(p["plan"].get("embedded_aaf").is_some(), embedded, "{p}");
        let r = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2, 3]})).unwrap();
        let s = e.session();
        let names: Vec<&str> = s.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names[..3], ["A1", "A1 1", &long[..MAX_NAME_CHARS]]);
        // Cut back to the length a session holds when it is opened again, it would be the third one's name.
        assert!(names[3].len() <= MAX_NAME_CHARS && names[3] != names[2], "{}", names[3]);
        let playlists = s.tracks[2..].iter().flat_map(|t| &t.playlists).map(|p| p.name.trim_end_matches(".01"));
        assert!(playlists.clone().count() > 0 && playlists.clone().all(|n| n.len() <= MAX_NAME_CHARS && n.starts_with("nn")));
        let kept = s.tracks.iter().flat_map(|t| t.clips()).map(|c| &c.name).chain(s.sources.iter().map(|s| &s.name)).chain([&s.name]);
        assert!(kept.into_iter().all(|n| long.starts_with(n.as_str()) && n.len() == MAX_NAME_CHARS), "{embedded}");
        let said = |what: &str| r["warnings"].as_array().unwrap().iter().any(|w| w.as_str().unwrap().contains(what));
        assert!(said("are shortened") && said("Track A1 is renamed to A1 1"), "{r}");
        assert!(r["handles"].as_array().unwrap().iter().all(|h| h["clip"].as_str().unwrap().len() <= MAX_NAME_CHARS), "{r}");
        // The preview counts the same names.
        let count = |v: &Value| {
            let notes = v["warnings"].as_array().unwrap().iter().filter_map(Value::as_str);
            notes.filter(|w| w.contains("are shortened")).map(str::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(count(&p), count(&r));
    }
}

/// A track gets no name that another track of the same file has, and the report names the ones that get another. A song
/// without a name takes the file's.
#[test]
fn an_aaf_whose_track_names_repeat_and_whose_song_has_none_imports() {
    use craft_aaf::model::{CTrack, Document};
    use craft_aaf::time::FrameRate;
    // The longest name has no room for a number, and is cut back for it.
    let [long, short] = [MAX_NAME_CHARS, MAX_NAME_CHARS - 8].map(|n| "n".repeat(n));
    let numbered = format!("{short} 1");
    for (file, second) in [(["Kick", "Kick", "Kick 1"], "Kick 2"), ([&*long, &*long, &*short], &*numbered)] {
        for embedded in [true, false] {
            let f = DocAaf::new();
            let mut c = sound_composition("", FrameRate::FPS_25, vec![cut(0, 0, 10)]);
            c.tracks = file.map(|name| CTrack { name: name.into(), ..c.tracks[0].clone() }).into();
            f.write(&Document { compositions: vec![c], sources: vec![f.source("Kick.wav", 48000, embedded)], ..Default::default() });
            let mut e = Engine::default();
            let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
            let r = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0, 1, 2]})).unwrap();
            let names: Vec<&str> = e.session().tracks.iter().map(|t| t.name.as_str()).collect();
            assert_eq!(names, [file[0], second, file[2]], "embedded: {embedded}");
            let notes = r["warnings"].as_array().unwrap().iter().filter_map(Value::as_str);
            let renamed: Vec<&str> = notes.filter(|w| w.contains("is renamed")).collect();
            assert_eq!(renamed, [format!("Track {} is renamed to {second}", file[1])], "embedded: {embedded}");
            assert_eq!(e.session().name, "Doc", "embedded: {embedded}");
        }
    }
}

/// Beside a recording inside the AAF, a file in the chosen folder is found by any name a linked
/// song may give it.
#[test]
fn a_mixed_song_finds_its_files_by_name() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    let import = |file: &str, locator: &dyn Fn(&DocAaf) -> String| {
        let f = DocAaf::new();
        let mut linked = f.source(file, 48_000, false);
        linked.path = Some(locator(&f));
        let mut song = sound_composition("Mixed", FrameRate::FPS_25, vec![cut(0, 0, 10)]);
        song.tracks.push(CTrack { kind: CKind::Sound, name: "Linked".into(), number: 2, channels: 1, items: vec![cut(1, 0, 10)] });
        f.write(&Document { compositions: vec![song], sources: vec![f.source("Inside", 48_000, true), linked], ..Default::default() });
        let mut e = Engine::default();
        let preview = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        if e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": f.dir, "selected": [0, 1]})).is_err() {
            return false;
        }
        let session = e.session();
        let source = session.sources.iter().find(|s| s.name == file).unwrap();
        session.pool.get(source.id).is_some_and(|audio| audio.buffer.channels[0].iter().any(|s| *s != 0.0))
    };
    assert!(import("Take.wav", &|_| "Audio\\Take.wav".into()), "a relative Windows path");
    assert!(import("Take.wav", &|_| "C:\\Songs\\Take.wav".into()), "a Windows path");
    assert!(import("50% wet %41.wav", &|f| f.dir.join("50% wet %41.wav").display().to_string()), "a percent sign");
    let other = DocAaf::new();
    other.source("Else.wav", 48_000, false);
    let outside = other.dir.join("Else.wav").display().to_string();
    assert!(!import("Take.wav", &|_| outside.clone()), "a file in another folder");
    #[cfg(unix)]
    assert!(
        !import("Take.wav", &|f| {
            std::os::unix::fs::symlink(other.dir.join("Else.wav"), f.dir.join("Else.wav")).unwrap();
            "Else.wav".into()
        }),
        "a link to a file in another folder"
    );
}

/// A file the AAF gives two sample rates would come in at the wrong length with one of them. Its track says so and stays
/// out, also when the file isn't there to ask.
#[test]
fn a_separate_file_with_two_sample_rates_keeps_only_its_own_track_out() {
    use craft_aaf::model::{CKind, CTrack, Document};
    use craft_aaf::time::FrameRate;
    let f = DocAaf::new();
    let mut song = sound_composition("Rates", FrameRate::FPS_25, vec![cut(0, 0, 10)]);
    song.tracks.push(CTrack { kind: CKind::Sound, name: "Linked".into(), number: 2, channels: 1, items: vec![cut(1, 0, 10)] });
    f.write(&Document {
        compositions: vec![song],
        sources: vec![f.source("Inside", 48_000, true), f.source("Take.wav", 48_000, false)],
        ..Default::default()
    });
    let importable = || {
        let p = Engine::default().execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        (p["tracks"].as_array().unwrap().iter().map(|t| t["importable"] == json!(true)).collect::<Vec<_>>(), p.to_string())
    };
    assert_eq!(importable().0, [true, true]);
    give_the_linked_file_a_wave_header_at(&f.path(), 44_100);
    for there in [true, false] {
        if !there {
            std::fs::remove_file(f.dir.join("Take.wav")).unwrap();
        }
        let (tracks, preview) = importable();
        assert_eq!(tracks, [true, false], "{preview}");
        assert!(preview.contains("44100 Hz and 48000 Hz"), "{preview}");
    }
}

/// Describes the file outside the AAF as a WAVE file, by a copy of its header that has `rate`. Its other sample rate stays.
fn give_the_linked_file_a_wave_header_at(path: &std::path::Path, rate: u32) {
    const SUMMARY: u16 = 0x3801;
    const LOCATOR: u16 = 0x2f01;
    const AUDIO_RATE: u16 = 0x3d03;
    let streams = edit_properties(path, |props| {
        if ![LOCATOR, AUDIO_RATE].iter().all(|pid| props.iter().any(|p| p.0 == *pid)) {
            return false;
        }
        props.retain(|p| p.0 < 0x3d00);
        let mut header = b"RIFF\x24\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0".to_vec();
        header.extend([rate, rate * 2].iter().flat_map(|n| n.to_le_bytes()));
        header.extend(b"\x02\0\x10\0data\0\0\0\0");
        props.push((SUMMARY, 0x82, header));
        true
    });
    assert_eq!(streams.len(), 1, "one file outside the AAF");
    let mut aaf = cfb::open_rw(path).unwrap();
    for stream in streams {
        aaf.set_storage_clsid(stream.parent().unwrap(), "0d010101-0101-2c00-060e-2b3402060101".parse().unwrap()).unwrap();
    }
    aaf.flush().unwrap();
}

/// Lets `change` edit the properties (number, form and value) of each object in an AAF. Gives the streams of those
/// it says it changed.
fn edit_properties(path: &std::path::Path, change: impl Fn(&mut Vec<(u16, u16, Vec<u8>)>) -> bool) -> Vec<PathBuf> {
    let mut aaf = cfb::open_rw(path).unwrap();
    let streams: Vec<_> = aaf.walk().filter(|e| e.is_stream() && e.name() == "properties").map(|e| e.path().to_path_buf()).collect();
    let mut changed = Vec::new();
    for stream in streams {
        let mut bytes = Vec::new();
        aaf.open_stream(&stream).unwrap().read_to_end(&mut bytes).unwrap();
        let u16_at = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
        let mut data = 4 + 6 * usize::from(u16_at(2));
        let mut props = Vec::new();
        for i in 0..usize::from(u16_at(2)) {
            let at = 4 + 6 * i;
            let size = usize::from(u16_at(at + 4));
            props.push((u16_at(at), u16_at(at + 2), bytes[data..data + size].to_vec()));
            data += size;
        }
        if !change(&mut props) {
            continue;
        }
        let mut out = bytes[..2].to_vec();
        out.extend((props.len() as u16).to_le_bytes());
        for (pid, form, value) in &props {
            out.extend([*pid, *form, value.len() as u16].iter().flat_map(|n| n.to_le_bytes()));
        }
        out.extend(props.iter().flat_map(|p| &p.2));
        std::io::Write::write_all(&mut aaf.create_stream(&stream).unwrap(), &out).unwrap();
        changed.push(stream);
    }
    aaf.flush().unwrap();
    changed
}

/// A generated PCMDescriptor with a locator, as opposed to embedded essence.
fn linked_aiff(channels: u32, extension: &str, sample_rate: u32) -> (DocAaf, PathBuf) {
    linked_aiff_after(channels, extension, sample_rate, 0)
}

fn linked_aiff_after(channels: u32, extension: &str, sample_rate: u32, leading: usize) -> (DocAaf, PathBuf) {
    use craft_aaf::model::{CClip, CItem, Document, Source};
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let folder = f.dir.join("OMFI MediaFiles");
    std::fs::create_dir(&folder).unwrap();
    let name = if extension.is_empty() { "Room tone".to_owned() } else { format!("Room tone.{extension}") };
    let path = folder.join(&name);
    let frames = leading + 9600;
    let offset = leading + 73;
    let mut audio = AudioBuffer { sample_rate, channels: vec![vec![0.0; frames]; channels as usize] };
    for (ch, samples) in audio.channels.iter_mut().enumerate() {
        samples[offset + 120] = if ch == 0 { 0.25 } else { -0.5 };
    }
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Int16);
    std::fs::write(&path, craft_audio::encode(&audio, &options).unwrap()).unwrap();
    let hz = i64::from(sample_rate);
    let source = Source {
        path: Some(path.display().to_string()),
        embedded: None,
        channels,
        file_channels: channels,
        sample_rate,
        length: Tick::from_units(frames as i64, hz),
        ..f.source(&name, 1, true)
    };
    let edit = CClip { source: 0, start: Tick::from_units(offset as i64, hz), len: Tick::from_units(4, 25), gain: None, name };
    let mut composition = sound_composition("Room", FrameRate::FPS_25, vec![CItem::Filler(Tick::from_units(3, 25)), CItem::Clip(edit)]);
    composition.sample_rate = sample_rate;
    composition.tracks[0].channels = channels;
    f.write(&Document { compositions: vec![composition], sources: vec![source], ..Default::default() });
    (f, path)
}

#[test]
fn linked_aiff_keeps_its_edit_and_plays_after_save_and_reopen() {
    // At 25 fps the three-frame gap and four-frame cut have different sample lengths at each rate.
    for (rate, channels, ext, start, length, marker) in [
        (48000, 1, "aif", 5760, 7680, 5880),
        (48000, 2, "AIFF", 5760, 7680, 5880),
        (44100, 1, "aif", 5292, 7056, 5412),
        (44100, 2, "AIFF", 5292, 7056, 5412),
    ] {
        let (f, path) = linked_aiff(channels, ext, rate);
        let mut e = Engine::default();
        let dir = path.parent().unwrap();
        let preview = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": dir})).unwrap();
        assert_eq!(preview["sample_rate"], rate);
        assert_eq!(preview["tracks"][0]["channels"], channels);
        assert_eq!(preview["tracks"][0]["clips"], 1);
        assert!(e.session().tracks.is_empty());
        let params = json!({"plan": preview["plan"], "media_dir": dir, "selected": [0]});
        e.execute("file.import_aaf", &params).unwrap();
        assert_eq!(e.session().sources[0].format, soundcraft_model::FileFormat::Aiff);
        assert!(e.session().sources[0].unsaved);
        let check = |e: &Engine| {
            let s = e.session();
            assert_eq!(s.sample_rate.hz(), rate);
            let c = &s.tracks[0].clips()[0];
            assert_eq!((c.start, c.length, c.source_offset()), (start, length, 73));
            let audio = s.pool.get(c.source().unwrap()).unwrap();
            assert_eq!(audio.buffer.sample_rate, rate);
            assert_eq!(audio.buffer.channels.len(), channels as usize);
            for (ch, samples) in audio.buffer.channels.iter().enumerate() {
                assert_eq!(samples.len(), 9600);
                assert_eq!(samples[193], if ch == 0 { 0.25 } else { -0.5 });
            }
            let out = soundcraft_mix::render_range(s, soundcraft_time::Range::new(0, 14000), 64);
            assert!(out[0][marker] > 0.1);
            if channels == 2 {
                assert!(out[1][marker] < -0.2);
            }
            out
        };
        let before = check(&e);
        let saved = json!({"path": f.dir.join("Copy/Room.scraft")});
        e.execute("session.save", &saved).unwrap();
        std::fs::remove_file(path).unwrap();
        let mut reopened = Engine::default();
        reopened.execute("session.open", &saved).unwrap();
        assert_eq!(reopened.session().sources[0].format, soundcraft_model::FileFormat::Wav);
        assert_eq!(before, check(&reopened));
    }
}

/// The file and the session have different lengths in samples. Check the file before conversion
/// and play the edit at the session's rate, even when the two files have exchanged suffixes.
#[test]
fn a_linked_aiff_at_another_rate_keeps_its_edit_after_save() {
    use craft_aaf::model::Document;
    use craft_aaf::time::{FrameRate, Tick};
    let f = DocAaf::new();
    let guide = f.source("Guide.aif", 48_000, false);
    let mut room = f.source("Room.wav", 1, false);
    room.sample_rate = 96_000;
    room.length = Tick::from_units(96_000, 96_000);
    let audio = AudioBuffer { sample_rate: room.sample_rate, channels: vec![sine(room.sample_rate, 96_000)] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Int16);
    std::fs::write(f.dir.join(&room.name), craft_audio::encode(&audio, &options).unwrap()).unwrap();
    let song = sound_composition("Scene", FrameRate::FPS_25, vec![cut(0, 0, 5), cut(1, 12_000, 12)]);
    f.write(&Document { compositions: vec![song], sources: vec![guide, room], ..Default::default() });

    let mut e = existing();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(converted(&p["warnings"]), ["Room.wav"]);
    let params = json!({"plan": p["plan"], "media_dir": f.dir, "selected": [0]});
    let read = soundcraft_engine::aaf::AafImport::new(&e, &params).unwrap().run(|| false).unwrap();
    e.offer_aaf(read);
    e.execute("file.import_aaf", &params).unwrap();
    let check = |e: &Engine| {
        let s = e.session();
        let clips = s.tracks[1].clips();
        assert_eq!(s.pool.get(clips[0].source().unwrap()).unwrap().buffer.channels[0][0], 0.25);
        let c = &clips[1];
        assert_eq!((c.start, c.length, c.source_offset()), (9_600, 23_040, 12_000));
        let src = s.source(c.source().unwrap()).unwrap();
        let buffer = &s.pool.get(src.id).unwrap().buffer;
        assert_eq!((src.sample_rate, src.frames, buffer.sample_rate, buffer.frames()), (48_000, 48_000, 48_000, 48_000));
        assert_sine(&buffer.channels[0]);
        soundcraft_mix::render_range(s, soundcraft_time::Range::new(0, 32_640), 64)
    };
    let before = check(&e);
    let saved = json!({"path": f.dir.join("Copy/Scene.scraft")});
    e.execute("session.save", &saved).unwrap();
    for name in ["Guide.aif", "Room.wav"] {
        std::fs::remove_file(f.dir.join(name)).unwrap();
    }
    let mut reopened = Engine::default();
    reopened.execute("session.open", &saved).unwrap();
    assert!(before == check(&reopened), "the saved copy changed the mix");
}

#[cfg(any(unix, windows))]
#[test]
fn a_long_linked_aiff_plays_from_disk_before_and_after_the_first_save() {
    // Exercise the real disk reader with a late edit in a stereo AIFF named as WAV.
    // Two channels need this many leading frames to reach the production streaming threshold.
    let leading = 1 << 22;
    let (f, path) = linked_aiff_after(2, "wav", 48000, leading);
    let mut e = Engine::default();
    let dir = path.parent().unwrap();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": dir})).unwrap();
    let params = json!({"plan": p["plan"], "media_dir": dir, "selected": [0]});
    // Stop during the file read, after the initial check between recordings.
    let polls = std::cell::Cell::new(0);
    let stopped = soundcraft_engine::aaf::AafImport::new(&e, &params).unwrap().run(|| polls.replace(polls.get() + 1) > 1);
    assert!(stopped.is_err_and(|e| e.to_string().contains("stopped")));
    assert!(e.session().tracks.is_empty() && e.session().sources.is_empty());
    e.execute("file.import_aaf", &params).unwrap();
    let check = |e: &Engine| {
        let s = e.session();
        let c = &s.tracks[0].clips()[0];
        assert_eq!((c.start, c.length, c.source_offset()), (5760, 7680, leading as i64 + 73));
        let audio = s.pool.get(c.source().unwrap()).unwrap();
        assert!(soundcraft_mix::streamed(audio).is_some());
        assert_eq!(soundcraft_mix::source_frames(audio), leading + 9600);
        let heard = soundcraft_mix::source_span(audio, leading + 193, 1).unwrap();
        assert_eq!((heard[0][0], heard[1][0]), (0.25, -0.5));
        let out = soundcraft_mix::render_range(s, soundcraft_time::Range::new(0, 14000), 64);
        assert!(out[0][5880] > 0.1 && out[1][5880] < -0.2);
        out
    };
    assert_eq!(e.session().sources[0].format, soundcraft_model::FileFormat::Aiff);
    let before = check(&e);
    let saved = json!({"path": f.dir.join("Copy/Room.scraft")});
    e.execute("session.save", &saved).unwrap();
    std::fs::remove_file(path).unwrap();
    assert!(before == check(&e), "the saved copy changed the mix");
    let mut reopened = Engine::default();
    reopened.execute("session.open", &saved).unwrap();
    assert_eq!(reopened.session().sources[0].format, soundcraft_model::FileFormat::Wav);
    assert!(before == check(&reopened), "the reopened session changed the mix");
}

#[test]
fn linked_pcm_header_keeps_a_wav_named_aif_and_refuses_a_later_swap() {
    let (f, path) = linked_aiff(1, "aif", 48000);
    let dir = path.parent().unwrap();
    let original = std::fs::read(&path).unwrap();
    let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![-0.5; 9600]] };
    let wav = craft_audio::encode(&audio, &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16)).unwrap();
    std::fs::write(&path, wav).unwrap();
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": dir})).unwrap();
    let import = json!({"plan": p["plan"], "media_dir": dir, "selected": [0]});
    e.execute("file.import_aaf", &import).unwrap();
    let s = e.session();
    assert_eq!(s.sources[0].format, soundcraft_model::FileFormat::Wav);
    assert_eq!(s.pool.get(s.sources[0].id).unwrap().channel(0).unwrap()[193], -0.5);

    // Same name, rate, channel count and length. The container accepted at preview still matters.
    std::fs::write(&path, original).unwrap();
    let mut other = existing();
    let before = other.session().to_json().unwrap();
    assert!(other.execute("file.import_aaf", &import).unwrap_err().to_string().contains("media changed since analysis"));
    assert_eq!(other.session().to_json().unwrap(), before);
}

#[test]
fn linked_pcm_header_finds_aiff_with_a_wav_suffix_or_no_suffix() {
    for ext in ["wav", ""] {
        let (f, path) = linked_aiff(2, ext, 44100);
        let dir = path.parent().unwrap();
        let mut e = Engine::default();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": dir})).unwrap();
        e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": dir, "selected": [0]})).unwrap();
        let s = e.session();
        assert_eq!(s.sources[0].format, soundcraft_model::FileFormat::Aiff);
        let c = &s.tracks[0].clips()[0];
        assert_eq!((c.start, c.length, c.source_offset()), (5292, 7056, 73));
        let out = soundcraft_mix::render_range(s, soundcraft_time::Range::new(0, 14000), 64);
        assert!(out[0][5412] > 0.1 && out[1][5412] < -0.2);
    }
}

#[test]
fn a_missing_linked_aiff_does_not_pick_up_a_wav_with_the_same_stem() {
    let f = MonoWavAaf::write(1, false, "aif");
    let write = |name: &str, format, sample| {
        let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![sample; 96000]] };
        let bytes = craft_audio::encode(&audio, &EncodeOptions::new(format).with_bit_depth(BitDepth::Int16)).unwrap();
        std::fs::write(f.dir.join(name), bytes).unwrap();
    };
    write("Dialogue.A1.wav", craft_audio::EncodeFormat::Wav, -0.5);
    write("Dialogue.A2.aif", craft_audio::EncodeFormat::Aiff, 0.25);
    let p = f.preview().unwrap();
    assert!(
        p["warnings"].as_array().unwrap().iter().any(|w| w.as_str().is_some_and(|s| s.contains("Missing media") && s.contains("Dialogue.A1.aif")))
    );
    let mut e = Engine::default();
    let args = json!({"plan":p["plan"],"media_dir":f.dir,"selected":[0,1]});
    let report = e.execute("file.import_aaf", &args).unwrap();
    let offline = report["offline"].as_array().unwrap();
    assert_eq!(offline.len(), 1);
    assert!(offline[0].as_str().unwrap().contains("Dialogue.A1.aif"));
    assert_eq!(e.session().sources.len(), 2);
    let first = |e: &Engine| {
        let clips = e.session().tracks[0].clips();
        assert_eq!(clips.len(), 1);
        let c = &clips[0];
        assert_eq!((c.start, c.length, c.source_offset()), (0, 48_000, 0));
        e.session().pool.get(c.source().unwrap()).map(|a| a.channel(0).unwrap()[0])
    };
    assert_eq!(first(&e), None);
    let audio = e.session().pool.get(e.session().tracks[1].clips()[0].source().unwrap()).unwrap();
    assert_eq!(audio.channel(0).unwrap()[0], 0.25);

    // The other WAV stays beside the exact name throughout. The missing clip comes online
    // only with the correct file, both on reopening and if it returns before Import.
    let song = json!({"path":f.dir.join("Saved").join("Song.scraft")});
    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    e.execute("session.save", &song).unwrap();
    let mut reopened = Engine::default();
    reopened.execute("session.open", &song).unwrap();
    assert_eq!(first(&reopened), None);
    // A file that returns after the background import budgeted zero samples for it
    // waits for the next open. A fresh import from the same preview can read it.
    let mut waiting = Engine::default();
    let read = soundcraft_engine::aaf::AafImport::new(&waiting, &args).unwrap();
    write("Dialogue.A1.aif", craft_audio::EncodeFormat::Wav, -0.25);
    waiting.offer_aaf(read.run(|| false).unwrap());
    waiting.execute("file.import_aaf", &args).unwrap();
    assert_eq!(first(&waiting), None);

    write("Dialogue.A1.aif", craft_audio::EncodeFormat::Aiff, 0.5);
    let mut back = Engine::default();
    back.execute("session.open", &song).unwrap();
    assert_eq!(first(&back), Some(0.5));
    let mut returned = Engine::default();
    returned.execute("file.import_aaf", &args).unwrap();
    assert_eq!(first(&returned), Some(0.5));
}

#[test]
fn linked_aiff_c_preview_names_the_unsupported_container() {
    let (f, path) = linked_aiff(1, "aif", 48000);
    let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![0.25; 9600]] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Float32);
    let bytes = craft_audio::encode(&audio, &options).unwrap();
    assert_eq!(&bytes[8..12], b"AIFC");
    std::fs::write(&path, bytes).unwrap();
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let params = json!({"path": f.path(), "media_dir": path.parent().unwrap()});
    let message = e.execute("file.preview_aaf", &params).unwrap_err().to_string();
    assert!(message.contains("Room tone.aif") && message.contains("AIFF-C"), "{message}");
    assert_eq!(e.session().to_json().unwrap(), before);
}

#[test]
fn linked_aiff_rechecks_channel_count_rate_length_and_container() {
    let (f, path) = linked_aiff(1, "aif", 48000);
    let params = json!({"path": f.path(), "media_dir": path.parent().unwrap()});
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let plan = e.execute("file.preview_aaf", &params).unwrap()["plan"].clone();
    let import = json!({"plan": plan, "media_dir": params["media_dir"], "selected": [0]});
    for (sample_rate, channels, frames, bits) in
        [(44100, 1, 9600, BitDepth::Int16), (48000, 2, 9600, BitDepth::Int16), (48000, 1, 9599, BitDepth::Int16), (48000, 1, 9600, BitDepth::Float32)]
    {
        let audio = AudioBuffer { sample_rate, channels: vec![vec![0.25; frames]; channels] };
        let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(bits);
        std::fs::write(&path, craft_audio::encode(&audio, &options).unwrap()).unwrap();
        assert!(e.execute("file.preview_aaf", &params).is_err());
        assert!(e.execute("file.import_aaf", &import).is_err());
        assert!(e.undo_label().is_none());
        assert_eq!(e.session().to_json().unwrap(), before);
    }
}

#[test]
fn a_linked_aiff_replaced_with_a_matching_wav_is_refused_before_import() {
    let (f, path) = linked_aiff(1, "aiff", 48000);
    let dir = path.parent().unwrap();
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": dir})).unwrap();
    let audio = AudioBuffer { sample_rate: 48000, channels: vec![vec![-0.5; 9600]] };
    let bytes = craft_audio::encode(&audio, &EncodeOptions::new(craft_audio::EncodeFormat::Wav).with_bit_depth(BitDepth::Int16)).unwrap();
    std::fs::write(&path, bytes).unwrap();
    assert!(e.execute("file.import_aaf", &json!({"plan":p["plan"], "media_dir":dir, "selected":[0]})).is_err());
    assert_eq!(e.session().to_json().unwrap(), before);
}

/// The external clip of this crossfade says .wav. Only its header identifies the AIFF.
#[test]
fn a_mixed_aaf_keeps_a_linked_aiff_through_save_and_reopen() {
    let f = mixed_storage();
    let path = f.dir.join("Beside.wav");
    let audio = AudioBuffer { sample_rate: 48_000, channels: vec![vec![-0.5; 96_000]] };
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Int16);
    std::fs::write(&path, craft_audio::encode(&audio, &options).unwrap()).unwrap();
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["tracks"][3]["storage"], json!({"embedded": 2, "wav": 0, "aiff": 1, "mxf": 0, "offline": 0}), "{p}");
    let report = e.execute("file.import_aaf", &json!({"plan": p["plan"], "media_dir": f.dir, "selected": [3]})).unwrap();
    assert!(report["warnings"].to_string().contains("Clips of Both: 2 inside the AAF, 1 in AIFF files"), "{report}");
    let check = |s: &Session, format| {
        let clips = s.tracks[0].clips();
        assert_eq!(clips.len(), 3);
        assert_eq!((clips[0].fade_out.len, clips[1].fade_in.len), (7680, 7680));
        let c = &clips[1];
        assert_eq!((c.start, c.length, c.source_offset()), (11_520, 19_200, 9600));
        let id = c.source().unwrap();
        assert_eq!(s.source(id).unwrap().format, format);
        assert_eq!(s.pool.get(id).unwrap().buffer.channels[0][9600], -0.5);
        let mix = soundcraft_mix::render_range(s, soundcraft_time::Range::new(0, 40_320), 64);
        assert!(mix[0][4800] > 0.05 && mix[0][24_000] < -0.2);
        mix
    };
    let before = check(e.session(), soundcraft_model::FileFormat::Aiff);
    std::fs::create_dir(f.dir.join("Saved")).unwrap();
    let saved = json!({"path": f.dir.join("Saved").join("Song.scraft")});
    e.execute("session.save", &saved).unwrap();
    std::fs::remove_file(path).unwrap();
    let mut back = Engine::default();
    back.execute("session.open", &saved).unwrap();
    assert_eq!(before, check(back.session(), soundcraft_model::FileFormat::Wav));
}

/// The mixed reader checks the same container as Analyze, but only for the requested tracks.
#[test]
fn a_mixed_aaf_refuses_a_swapped_link_without_blocking_the_embedded_track() {
    let f = mixed_storage();
    let path = f.dir.join("Beside.wav");
    let wav = std::fs::read(&path).unwrap();
    let audio = AudioBuffer::new(48_000, 1, 96_000);
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Int16);
    let aiff = craft_audio::encode(&audio, &options).unwrap();
    for (before, after) in [(&aiff, &wav), (&wav, &aiff)] {
        std::fs::write(&path, before).unwrap();
        let mut e = Engine::default();
        let original = e.session().to_json().unwrap();
        let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
        assert_eq!(p["tracks"][3]["importable"], true, "{p}");
        std::fs::write(&path, after).unwrap();
        let mut args = json!({"plan": p["plan"], "media_dir": f.dir, "selected": [3]});
        let error = e.execute("file.import_aaf", &args).unwrap_err().to_string();
        assert!(error.contains("media changed since analysis"), "{error}");
        assert_eq!(original, e.session().to_json().unwrap());
        args["selected"] = json!([0]);
        e.execute("file.import_aaf", &args).unwrap();
        assert_eq!(e.session().tracks[0].clips().len(), 1);
    }
}

/// The AIFF frame count has to fit both the linked file and its descriptor.
#[test]
fn a_short_aiff_in_a_mixed_aaf_only_excludes_the_tracks_that_need_it() {
    let f = mixed_storage();
    let audio = AudioBuffer::new(48_000, 1, 96_000);
    let options = EncodeOptions::new(craft_audio::EncodeFormat::Aiff).with_bit_depth(BitDepth::Int16);
    let bytes = craft_audio::encode(&audio, &options).unwrap();
    std::fs::write(f.dir.join("Beside.wav"), &bytes[..bytes.len() / 2]).unwrap();
    let mut e = Engine::default();
    let p = e.execute("file.preview_aaf", &json!({"path": f.path(), "media_dir": f.dir})).unwrap();
    assert_eq!(p["tracks"][0]["importable"], true, "{p}");
    for i in [1, 3] {
        assert_eq!(p["tracks"][i]["importable"], false, "{p}");
        assert!(p["tracks"][i]["problem"].as_str().unwrap().contains("lengths differ"), "{p}");
    }
}
