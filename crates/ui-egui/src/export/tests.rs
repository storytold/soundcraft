use super::*;
use crate::Services;
use soundcraft_model::{ChannelFormat, Insert, Session, TrackKind};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

struct Folder(PathBuf);
impl Folder {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        for _ in 0..128 {
            let path = std::env::temp_dir().join(format!("sc-export-isolation-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            match std::fs::create_dir(&path) {
                Ok(()) => return Self(path),
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(error) => panic!("owned export directory: {error}"),
            }
        }
        panic!("unique export directory unavailable")
    }
    fn path(&self, leaf: &str) -> PathBuf {
        self.0.join(leaf)
    }
}
impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn fixture() -> (SoundApp, TrackId) {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
    let tr = session.track_mut(track).unwrap();
    let mut insert = Insert::new("clap:owned.export-state");
    insert.set_state_bytes(b"stored insert");
    tr.mixer.inserts[0] = Some(insert);
    let mut instrument = Insert::new("clap:owned.instrument-state");
    instrument.set_state_bytes(b"stored instrument");
    tr.instrument = Some(instrument);
    let mut engine = Engine::new(session);
    engine.path = Some("original-session.scraft".into());
    engine.execute("mix.volume", &json!({"track":track.0,"db":-3})).unwrap();
    engine.execute("mix.volume", &json!({"track":track.0,"db":-6})).unwrap();
    assert!(engine.undo());
    assert!(engine.can_undo() && engine.can_redo() && engine.is_dirty());
    (SoundApp::new(engine, None, Services::default()), track)
}
struct Before {
    doc: Arc<Session>,
    revision: u64,
    dirty: bool,
    path: Option<String>,
    undo: Vec<String>,
    redo: Option<String>,
    journal: std::collections::VecDeque<(String, serde_json::Value)>,
    recovery: u64,
}
impl Before {
    fn new(app: &SoundApp) -> Self {
        Self {
            doc: app.engine.session_arc(),
            revision: app.engine.revision,
            dirty: app.engine.is_dirty(),
            path: app.engine.path.clone(),
            undo: app.engine.undo_history(),
            redo: app.engine.redo_label().map(str::to_string),
            journal: app.engine.journal.clone(),
            recovery: app.autosaved_rev,
        }
    }
    fn check(&self, app: &SoundApp) {
        assert!(Arc::ptr_eq(&self.doc, &app.engine.session_arc()));
        assert_eq!(self.doc.to_json().unwrap(), app.engine.session().to_json().unwrap());
        assert_eq!(self.revision, app.engine.revision);
        assert_eq!(self.dirty, app.engine.is_dirty());
        assert_eq!(self.path, app.engine.path);
        assert_eq!(self.undo, app.engine.undo_history());
        assert_eq!(self.redo.as_deref(), app.engine.redo_label());
        assert!(app.engine.can_undo() && app.engine.can_redo());
        assert_eq!(self.journal, app.engine.journal);
        assert_eq!(self.recovery, app.autosaved_rev);
    }
}
fn capture(track: TrackId) -> Vec<(TrackId, usize, Vec<u8>)> {
    vec![(track, 0, b"live insert".to_vec()), (track, soundcraft_mix::INSTRUMENT_SLOT, b"live instrument".to_vec())]
}
fn check_states(engine: &Engine, track: TrackId) {
    let tr = engine.session().track(track).unwrap();
    assert_eq!(tr.mixer.inserts[0].as_ref().unwrap().state_bytes().unwrap(), b"live insert");
    assert_eq!(tr.instrument.as_ref().unwrap().state_bytes().unwrap(), b"live instrument");
}
#[test]
fn captured_insert_and_instrument_bytes_reach_saved_copy_without_editing_original() {
    let dir = Folder::new();
    let (app, track) = fixture();
    let before = Before::new(&app);
    let (mut copy, _) = detached_engine(&app.engine, capture(track), |_, _, _| false, |_, _| Vec::new(), |_, _| Vec::new());
    check_states(&copy, track);
    let path = dir.path("Copy.scraft");
    copy.execute("session.save_copy", &json!({"path":path})).unwrap();
    let mut reopened = Engine::default();
    soundcraft_engine::io::open_session(&mut reopened, path.to_str().unwrap()).unwrap();
    check_states(&reopened, track);
    before.check(&app);
}
#[test]
fn skipped_captures_keep_saved_state_and_apply_valid_overlays() {
    let (app, track) = fixture();
    let before = Before::new(&app);
    let mut states = vec![(track, 0, vec![0; soundcraft_model::b64::MAX_DECODED_BYTES + 1])];
    states.push((TrackId(u64::MAX), 0, b"stale".to_vec()));
    states.push((track, soundcraft_mix::INSTRUMENT_SLOT, b"live instrument".to_vec()));
    let (copy, refused) = detached_engine(&app.engine, states, |_, _, _| false, |_, _| Vec::new(), |_, _| Vec::new());
    assert!(refused.contains(&(track, 0)), "a state too large to store is told");
    assert!(!refused.contains(&(track, soundcraft_mix::INSTRUMENT_SLOT)));
    let tr = copy.session().track(track).unwrap();
    assert_eq!(tr.mixer.inserts[0].as_ref().unwrap().state_bytes().unwrap(), b"stored insert");
    assert_eq!(tr.instrument.as_ref().unwrap().state_bytes().unwrap(), b"live instrument");
    before.check(&app);
}
#[test]
fn direct_file_exports_preserve_dirty_history_and_document_identity() {
    let dir = Folder::new();
    let (mut app, _) = fixture();
    let before = Before::new(&app);
    for (id, params) in [
        ("file.bounce_mix", json!({"path":dir.path("mix.wav"),"start":0,"end":32,"dither":false})),
        (BOUNCE_STEMS_ID, json!({"dir":dir.path("stems"),"start":0,"end":32})),
        ("session.save_copy", json!({"path":dir.path("copy.scraft")})),
    ] {
        app.run(id, params).unwrap();
        before.check(&app);
    }
}
#[test]
fn refused_direct_exports_preserve_original_and_recovery_bookkeeping() {
    let (mut app, _) = fixture();
    let before = Before::new(&app);
    for id in ["file.bounce_mix", BOUNCE_STEMS_ID, "session.save_copy"] {
        assert!(app.run(id, json!({})).is_err());
        before.check(&app);
    }
}
#[test]
fn modal_bounce_start_cancel_and_refusal_preserve_original() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    app.captured_states_for_test = Some(capture(track));
    let before = Before::new(&app);
    crate::bounce::start(&mut app, &json!({"path":dir.path("modal.wav"),"start":0,"end":32}));
    assert!(app.bounce.is_some());
    before.check(&app);
    app.bounce = None;
    before.check(&app);
    crate::bounce::start(&mut app, &json!({}));
    assert!(app.bounce.is_none());
    before.check(&app);
}
#[test]
fn detached_exports_keep_the_current_file_gateway_authority() {
    let dir = Folder::new();
    let (mut app, _) = fixture();
    let before = Before::new(&app);
    let allowed = dir.path("allowed");
    std::fs::create_dir(&allowed).unwrap();
    let roots = soundcraft_engine::file_access::AutomationRoots::new(&[], &[&allowed]).unwrap();
    soundcraft_engine::file_access::confine(roots.as_ref(), || {
        for (id, params) in [
            ("session.save_copy", json!({"path":dir.path("outside.scraft")})),
            ("file.bounce_mix", json!({"path":dir.path("outside.wav"),"start":0,"end":32})),
            (BOUNCE_STEMS_ID, json!({"dir":dir.path("outside-stems"),"start":0,"end":32})),
        ] {
            assert!(app.run(id, params).is_err());
        }
    });
    before.check(&app);
    assert!(!dir.path("outside.scraft").exists());
    assert!(!dir.path("outside.wav").exists());
    assert!(!dir.path("outside-stems").exists());
}
#[test]
fn document_freeze_edits_the_active_track_without_consulting_stale_export_capture() {
    // Freeze renders the track, so it needs one with sound and only plugins that are there.
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let track = app.engine.session().tracks.iter().find(|t| t.name == "Kick").unwrap().id;
    app.captured_states_for_test = Some(vec![(TrackId(u64::MAX), 0, b"stale export state".to_vec())]);
    let original = app.engine.session_arc();
    let revision = app.engine.revision;
    app.run("track.freeze", json!({"tracks":[track.0],"value":true})).unwrap();
    assert!(app.engine.session().track(track).unwrap().frozen);
    assert!(!Arc::ptr_eq(&original, &app.engine.session_arc()));
    assert!(app.engine.revision > revision);
    assert!(app.engine.undo());
    assert!(!app.engine.session().track(track).unwrap().frozen);
    assert_eq!(app.engine.session().track(track), original.track(track));
}

#[test]
fn ordinary_save_and_save_as_still_update_the_active_document() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    app.captured_states_for_test = Some(capture(track));
    let first = dir.path("ordinary.scraft");
    app.run("session.save_as", json!({"path":first})).unwrap();
    assert!(!app.engine.is_dirty());
    assert_eq!(app.engine.path.as_deref(), first.to_str());
    check_states(&app.engine, track);
    app.engine.execute("mix.volume", &json!({"track":track.0,"db":-9})).unwrap();
    assert!(app.engine.is_dirty());
    app.run("session.save", json!({})).unwrap();
    assert!(!app.engine.is_dirty());
}

// On current main, export invokes this active-document capture before validating its arguments.
#[test]
fn active_capture_changes_document_and_revision_before_an_export_can_validate() {
    let (mut app, track) = fixture();
    let before = Before::new(&app);
    app.captured_states_for_test = Some(capture(track));
    app.capture_plugin_states();
    assert!(!Arc::ptr_eq(&before.doc, &app.engine.session_arc()));
    assert!(app.engine.revision > before.revision);
    check_states(&app.engine, track);
}

#[test]
fn direct_save_copy_routes_injected_capture_only_into_the_saved_document() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let before = Before::new(&app);
    app.captured_states_for_test = Some(capture(track));
    let path = dir.path("Captured.scraft");
    app.run("session.save_copy", json!({"path":path})).unwrap();
    let mut reopened = Engine::default();
    soundcraft_engine::io::open_session(&mut reopened, path.to_str().unwrap()).unwrap();
    check_states(&reopened, track);
    before.check(&app);
}
/// A copy that couldn't take a linked file along says so, though it is written from a session of its own.
#[test]
fn save_copy_says_which_linked_file_it_left_out() {
    let dir = Folder::new();
    let file = dir.path("away.wav");
    let tone = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 48_000]] };
    std::fs::write(&file, craft_audio::encode(&tone, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Wav)).unwrap()).unwrap();
    let (mut app, _) = fixture();
    app.run("file.import_audio", json!({"paths": [file.to_string_lossy()], "link": true})).unwrap();
    // The link names another network share, which the saved copy can't open, and its file has lost its end.
    let share = r"\\studio-nas\loops\away.wav";
    let disk = soundcraft_mix::open_streamed(&file, 48_000, 0).unwrap().expect("a WAV plays from disk");
    let s = app.engine.session_mut();
    let src = s.sources.iter_mut().find(|src| src.reference.external).unwrap();
    src.path = share.into();
    let id = src.id;
    s.pool.insert(id, disk);
    std::fs::OpenOptions::new().write(true).open(&file).unwrap().set_len(1 << 10).unwrap();
    app.run("session.save_copy", json!({"path": dir.path("Copy/Song.scraft")})).unwrap();
    assert!(app.ui.status.starts_with(share), "{}", app.ui.status);
}
#[test]
fn stale_capture_does_not_prevent_direct_and_modal_bounces() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let before = Before::new(&app);
    let mut states = capture(track);
    states.push((TrackId(u64::MAX), 0, b"stale".to_vec()));
    app.captured_states_for_test = Some(states);
    let direct = dir.path("direct.wav");
    app.run("file.bounce_mix", json!({"path":direct,"start":0,"end":32})).unwrap();
    before.check(&app);
    assert!(direct.is_file());
    let modal = dir.path("modal.wav");
    crate::bounce::start(&mut app, &json!({"path":modal,"start":0,"end":32}));
    assert!(app.bounce.is_some());
    before.check(&app);
}
#[test]
fn clean_original_save_copy_keeps_the_original_recovery_folder_open() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    app.engine.mark_clean();
    app.captured_states_for_test = Some(capture(track));
    app.autosaved_rev = app.engine.revision;
    let root = dir.path("Recovery");
    app.autosaver = Some(soundcraft_engine::autosave::Autosaver::new(root.clone()));
    let writer = app.autosaver.as_ref().unwrap();
    writer.write(app.engine.session_arc(), None, None);
    writer.flush().unwrap();
    let folders: Vec<_> = std::fs::read_dir(&root).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(folders.len(), 1);
    let before = Before::new(&app);
    app.run("session.save_copy", json!({"path":dir.path("CleanCopy.scraft")})).unwrap();
    before.check(&app);
    let writer = app.autosaver.as_ref().unwrap();
    writer.flush().unwrap();
    assert!(folders[0].is_dir());
    assert!(soundcraft_engine::autosave::leftovers(&root).is_empty(), "original recovery is still locked by its owner");
    writer.close(true);
    writer.flush().unwrap();
    assert_eq!(soundcraft_engine::autosave::leftovers(&root).len(), 1);
}

#[test]
fn save_copy_leaves_the_open_session_file_unchanged_even_with_replace() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let active = dir.path("Open.scraft");
    app.run("session.save_as", json!({"path":active})).unwrap();
    let active_file = soundcraft_engine::io::session_file(active.to_str().unwrap());
    let bytes = std::fs::read(&active_file).unwrap();
    app.captured_states_for_test = Some(capture(track));
    let revision = app.engine.revision;
    let doc = app.engine.session_arc();
    let error = app.run("session.save_copy", json!({"path":active,"replace":true})).unwrap_err();
    assert!(error.contains("other than the open session"), "{error}");
    assert_eq!(std::fs::read(active_file).unwrap(), bytes);
    assert!(Arc::ptr_eq(&doc, &app.engine.session_arc()));
    assert_eq!(app.engine.revision, revision);
    assert!(!app.engine.is_dirty());
}

#[test]
fn save_copy_keeps_replacement_state_if_player_capture_is_stale() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let old_generation = app.engine.state_generation(track, 0);
    app.engine.execute("mix.insert_state", &json!({"track":track.0,"slot":0,"state":soundcraft_model::b64::encode(b"replacement state")})).unwrap();
    assert_ne!(old_generation, app.engine.state_generation(track, 0));
    app.captured_states_for_test = Some(capture(track));
    app.captured_generation_for_test = Some((track, 0, old_generation));

    let before = Before::new(&app);
    let path = dir.path("Replacement.scraft");
    app.run("session.save_copy", json!({"path":path})).unwrap();
    let mut reopened = Engine::default();
    soundcraft_engine::io::open_session(&mut reopened, path.to_str().unwrap()).unwrap();
    let tr = reopened.session().track(track).unwrap();
    assert_eq!(tr.mixer.inserts[0].as_ref().unwrap().state_bytes().unwrap(), b"replacement state");
    assert_eq!(tr.instrument.as_ref().unwrap().state_bytes().unwrap(), b"live instrument");
    before.check(&app);
}

#[test]
fn save_copy_refuses_the_open_destination_even_when_its_file_is_missing() {
    let dir = Folder::new();
    let (mut app, _) = fixture();
    let active = dir.path("Moved.scraft");
    app.run("session.save_as", json!({"path":active})).unwrap();
    let active_file = soundcraft_engine::io::session_file(active.to_str().unwrap());
    let moved = dir.path("Kept.scraft");
    std::fs::rename(&active_file, &moved).unwrap();

    let sub = dir.path("sub");
    std::fs::create_dir(&sub).unwrap();
    let alias = sub.join("../Moved.scraft");
    let error = app.run("session.save_copy", json!({"path":alias})).unwrap_err();
    assert!(error.contains("other than the open session"), "{error}");
    assert!(!active_file.exists());
    assert!(moved.is_file());
    let copy = dir.path("Different.scraft");
    app.run("session.save_copy", json!({"path":copy})).unwrap();
    assert!(soundcraft_engine::io::session_file(copy.to_str().unwrap()).exists());
}

#[test]
fn export_snapshot_keeps_pending_instrument_values_without_consuming_the_live_queue() {
    let dir = Folder::new();
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let live_param = |engine: &Engine| engine.session().track(keys).unwrap().instrument.as_ref().unwrap().params["cutoff"];
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    let original_value = live_param(&app.engine);
    let generation = app.engine.state_generation(keys, soundcraft_mix::INSTRUMENT_SLOT);
    app.editor_instrument_params.push(crate::QueuedInstrumentParam {
        track: keys,
        param: "cutoff".into(),
        value: 440.0,
        session_at_queue: Some(original_value),
        generation,
    });
    let doc = app.engine.session_arc();
    let rev = app.engine.revision;
    let copy = dir.path("Queue.scraft");
    app.run("session.save_copy", json!({"path":copy})).unwrap();
    let mut reopened = Engine::default();
    soundcraft_engine::io::open_session(&mut reopened, &copy).unwrap();
    assert_eq!(live_param(&reopened), 440.0);
    assert_eq!(live_param(&app.engine), original_value);
    assert_eq!(app.editor_instrument_params.len(), 1);
    assert_eq!(app.editor_instrument_params[0].value, 440.0);
    assert_eq!(app.engine.revision, rev);
    assert!(Arc::ptr_eq(&doc, &app.engine.session_arc()));

    // A later explicit edit supersedes the queued gesture when making another snapshot.
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 880})).unwrap();
    assert_eq!(live_param(&app.export_engine()), 880.0);
    assert_eq!(app.editor_instrument_params.len(), 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_copy_cannot_replace_the_open_session_via_a_missing_parent_traversal() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let active = dir.path("Open.scraft");
    app.run("session.save_as", json!({"path":active})).unwrap();
    let bytes = std::fs::read(&active).unwrap();
    app.captured_states_for_test = Some(capture(track));
    let alias = dir.path("new/../Open.scraft");
    assert!(app.run("session.save_copy", json!({"path":alias,"replace":true})).is_err());
    assert_eq!(std::fs::read(&active).unwrap(), bytes);
    assert!(!dir.path("new").exists());
    assert!(!app.engine.is_dirty());
}

#[test]
fn save_copy_never_removes_the_open_session_as_a_staging_file() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let active = dir.path("Copy.scraft.tmp");
    app.run("session.save_as", json!({"path":active})).unwrap();
    let bytes = std::fs::read(&active).unwrap();
    app.captured_states_for_test = Some(capture(track));
    let copy = dir.path("Copy.scraft");
    assert!(app.run("session.save_copy", json!({"path":copy,"replace":true})).is_err());
    assert_eq!(std::fs::read(&active).unwrap(), bytes);
    assert!(!copy.exists());
    assert!(!app.engine.is_dirty());
}

#[test]
fn direct_and_modal_bounce_refuse_to_replace_the_open_session() {
    let dir = Folder::new();
    let (mut app, _) = fixture();
    let active = dir.path("Open.scraft");
    app.run("session.save_as", json!({"path":active})).unwrap();
    let bytes = std::fs::read(&active).unwrap();
    let before = Before::new(&app);
    let params = json!({"path":active,"format":"wav","start":0,"end":32,"replace":true});
    assert!(app.run("file.bounce_mix", params.clone()).is_err());
    assert_eq!(std::fs::read(&active).unwrap(), bytes);
    crate::bounce::start(&mut app, &params);
    assert!(app.bounce.is_none());
    assert_eq!(std::fs::read(&active).unwrap(), bytes);
    before.check(&app);
}

#[test]
fn bounce_stems_refuses_the_open_session_even_with_an_audio_extension() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let s = app.engine.session();
    let document_name = s.name.clone();
    let name =
        format!("{} - {}.wav", soundcraft_engine::io::sanitize_name(&s.name), soundcraft_engine::io::sanitize_name(&s.track(track).unwrap().name));
    let active = dir.path(&name);
    app.run("session.save_as", json!({"path":active})).unwrap();
    assert_eq!(app.engine.path.as_deref(), active.to_str());
    // Save As sets the session title to the filename. A subsequent document-title edit can
    // produce a stem name that collides with that still-open path.
    app.engine.session_mut().name = document_name;
    let bytes = std::fs::read(&active).unwrap();
    let before = Before::new(&app);
    assert!(app.run(BOUNCE_STEMS_ID, json!({"dir":dir.0,"start":0,"end":32})).is_err());
    assert_eq!(std::fs::read(&active).unwrap(), bytes);
    before.check(&app);
}

#[test]
fn save_copy_refuses_case_variant_of_missing_open_session() {
    let dir = Folder::new();
    let (mut app, _) = fixture();
    let active = dir.path("Open.scraft");
    app.run("session.save_as", json!({"path":active})).unwrap();
    std::fs::remove_file(&active).unwrap();
    let alias = dir.path("open.scraft");
    assert!(app.run("session.save_copy", json!({"path":alias})).is_err());
    assert!(!alias.exists());
    assert!(!active.exists());
}

#[test]
fn save_copy_refuses_the_open_session_when_its_folder_is_missing() {
    let dir = Folder::new();
    let (mut app, _) = fixture();
    let folder = dir.path("Song");
    app.run("session.save_as", json!({"path":folder.join("Open.scraft")})).unwrap();
    std::fs::remove_dir_all(&folder).unwrap();
    for alias in ["Song/open.scraft", "song/Open.scraft"] {
        let error = app.run("session.save_copy", json!({"path":dir.path(alias),"replace":true})).unwrap_err();
        assert!(error.contains("other than the open session"), "{alias}: {error}");
    }
    assert!(!folder.exists());
    app.run("session.save_copy", json!({"path":folder.join("Different.scraft")})).unwrap();
    assert!(folder.join("Different.scraft").is_file());
}

#[test]
fn export_snapshot_keeps_a_tracks_held_values_when_one_is_refused() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let keys = app.engine.session().track_by_name("Keys").unwrap().id;
    let param = |engine: &Engine, id: &str| engine.session().track(keys).unwrap().instrument.as_ref().unwrap().params.get(id).copied();
    app.engine.execute("mix.instrument_param", &json!({"track": keys.0, "param": "cutoff", "value": 1000})).unwrap();
    for (id, value) in [("cutoff", 440.0), ("no-such-parameter", 1.0)] {
        app.editor_instrument_params.push(crate::QueuedInstrumentParam {
            track: keys,
            param: id.into(),
            value,
            session_at_queue: param(&app.engine, id),
            generation: app.engine.state_generation(keys, soundcraft_mix::INSTRUMENT_SLOT),
        });
    }
    assert_eq!(param(&app.export_engine(), "cutoff"), Some(440.0));
}

#[test]
fn control_save_copy_takes_unpolled_editor_values_without_consuming_them() {
    let dir = Folder::new();
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Instrument, ChannelFormat::Stereo, None);
    let tr = session.track_mut(track).unwrap();
    let mut instrument = Insert::new("subtractive_synth");
    instrument.params.insert("cutoff".into(), 1000.0);
    tr.instrument = Some(instrument);
    let mut gain = Insert::new("gain");
    gain.params.insert("gain".into(), 0.0);
    tr.mixer.inserts[0] = Some(gain);
    let mut app = SoundApp::new(Engine::new(session), None, Services::default());
    app.engine.execute("mix.volume", &json!({"track":track.0,"db":-3})).unwrap();
    app.engine.execute("mix.volume", &json!({"track":track.0,"db":-6})).unwrap();
    assert!(app.engine.undo());
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    app.store_editor_changes(vec![(track, slot, "cutoff".into(), 440.0)], vec![]);
    let mut reports = vec![(track, slot, "cutoff".into(), 660.0), (track, 0, "gain".into(), -6.0)];
    app.editor_poll_fixture = Some(Box::new(move |_| (std::mem::take(&mut reports), vec![], vec![])));
    app.editor_poll_due = false;
    let before = Before::new(&app);
    for name in ["First.scraft", "Second.scraft"] {
        let path = dir.path(name);
        let (request, reply) = crate::control::ControlRequest::new("engine.execute", json!({"command":"session.save_copy","params":{"path":path}}));
        crate::control::run_request(&mut app, &egui::Context::default(), &request);
        let response = reply.try_recv().unwrap();
        assert_eq!(response["ok"], true, "{response}");
        before.check(&app);
        assert_eq!(app.editor_instrument_params[0].value, 440.0);
        let mut reopened = Engine::default();
        soundcraft_engine::io::open_session(&mut reopened, &path).unwrap();
        let saved = reopened.session().track(track).unwrap();
        assert_eq!(saved.instrument.as_ref().unwrap().params["cutoff"], 660.0);
        assert_eq!(saved.mixer.inserts[0].as_ref().unwrap().params["gain"], -6.0);
    }
    app.editor_poll_due = true;
    app.apply_editor_edits();
    assert_eq!(app.editor_instrument_params[0].value, 660.0);
    assert_eq!(app.engine.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().params["gain"], -6.0);
}

#[test]
fn a_later_command_supersedes_an_insert_edit_drained_by_a_refused_export() {
    let (mut app, track) = fixture();
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "gain"})).unwrap();
    let mut reports = vec![(track, 0, "gain".into(), -6.0)];
    app.editor_poll_fixture = Some(Box::new(move |_| (std::mem::take(&mut reports), vec![], vec![])));
    let gain = |engine: &Engine| engine.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().params["gain"];
    assert!(app.run("session.save_copy", json!({})).is_err());
    assert_eq!(gain(&app.export_engine()), -6.0);
    app.run("mix.insert_param", json!({"track":track.0,"slot":0,"param":"gain","value":-12.0})).unwrap();
    assert_eq!(gain(&app.export_engine()), -12.0);
    app.apply_editor_edits();
    assert_eq!(gain(&app.engine), -12.0);
}

/// A knob turned in a plug-in's window just before a copy was saved still waits for the open session: leaving asks.
#[test]
fn leaving_asks_about_an_insert_edit_an_export_holds_back() {
    let (mut app, track) = fixture();
    app.engine.execute("mix.insert", &json!({"track": track.0, "slot": 0, "plugin": "gain"})).unwrap();
    app.engine.mark_clean();
    let mut reports = vec![(track, 0, "gain".into(), -6.0)];
    app.editor_poll_fixture = Some(Box::new(move |_| (std::mem::take(&mut reports), vec![], vec![])));
    assert!(app.run("session.save_copy", json!({})).is_err());
    assert!(!app.engine.is_dirty(), "the open session doesn't have the edit yet");
    assert!(crate::dialogs::ask_to_save(&mut app, "session.new", &json!({})));
}

/// Save Copy In next to the open session gives the copy's audio the names of files that are gone.
#[test]
fn a_copy_saved_where_the_moved_session_was_leaves_each_clip_its_audio() {
    // Undo can come right after the copy, or after the session was saved again.
    for (copied, saved_first) in [(true, true), (true, false), (false, true), (false, false)] {
        let dir = Folder::new();
        let mut app = SoundApp::new(Engine::default(), None, Services::default());
        // Three files of one name, each a constant level.
        let levels = [0.25_f32, 0.5, 0.75];
        for level in levels {
            let s = app.engine.session_mut();
            let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
            let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![level; 4_800]] };
            let source = soundcraft_engine::io::add_source(s, "Vox", audio, None, soundcraft_model::FileFormat::Wav);
            let id = s.new_clip_id();
            soundcraft_engine::edit::place_clip(s, track, soundcraft_model::Clip::audio(id, "Vox", source, 0, 0, 4_800));
        }
        let session = dir.path("Song/Song.scraft");
        app.run("session.save_as", json!({"path": session})).unwrap();
        let first = app.engine.session().tracks[0].id;
        let source = app.engine.session().sources[0].id;
        app.run("track.delete", json!({"tracks": [first.0]})).unwrap();
        app.run("clip.clear", json!({"sources": [source.0], "with_clips": true})).unwrap();
        app.run("session.save", json!({})).unwrap();
        std::fs::rename(dir.path("Song"), dir.path("Moved")).unwrap();
        let copy = dir.path("Song/Copy.scraft");
        if !copied {
            // A folder in the way of the session file: the audio is written, the copy isn't.
            std::fs::create_dir_all(&copy).unwrap();
        }
        assert_eq!(app.run("session.save_copy", json!({"path": copy, "replace": true})).is_ok(), copied);
        if saved_first {
            app.run("session.save", json!({})).unwrap();
        }
        // Back to before the first clip was removed.
        while app.engine.session().sources.len() < 3 || app.engine.session().tracks.len() < 3 {
            app.run("edit.undo", json!({})).unwrap();
        }
        app.run("session.save_as", json!({"path": session, "replace": true})).unwrap();
        let mut reopened = Engine::default();
        soundcraft_engine::io::open_session(&mut reopened, session.to_str().unwrap()).unwrap();
        let s = reopened.session();
        let played: Vec<_> =
            s.tracks.iter().flat_map(|t| t.clips()).map(|c| s.pool.get(c.source().unwrap()).unwrap().buffer.channels[0][0]).collect();
        assert_eq!(played, levels, "copied: {copied}, saved first: {saved_first}");
    }
}

fn finish_background_bounce(app: &mut SoundApp) {
    let ctx = egui::Context::default();
    let until = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while app.bounce.is_some() {
        assert!(std::time::Instant::now() < until);
        crate::bounce::step(app, &ctx);
        std::thread::yield_now();
    }
}

#[test]
fn a_refused_capture_is_reported_after_background_bounces() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let before = Before::new(&app);
    app.captured_states_for_test = Some(vec![(track, 0, vec![0; soundcraft_model::b64::MAX_DECODED_BYTES + 1])]);
    let finish = |app: &mut SoundApp| {
        finish_background_bounce(app);
        assert!(app.ui.status.contains("as last saved"), "{}", app.ui.status);
        before.check(app);
    };
    let path = dir.path("mix.wav");
    assert!(crate::bounce::start(&mut app, &json!({"path":path,"start":0,"end":32})));
    finish(&mut app);
    assert!(path.is_file());
    app.ui.status.clear();
    let (reply, answer) = std::sync::mpsc::channel();
    crate::bounce::start_stems(&mut app, &json!({"dir":dir.path("stems"),"start":0,"end":32}), reply).unwrap();
    finish(&mut app);
    let reply = answer.try_recv().unwrap();
    assert_eq!(reply["result"]["unread_plugins"][0]["plugin"], "clap:owned.export-state", "{reply}");
}

#[test]
fn stems_keep_the_render_warning_when_plugin_settings_cannot_be_read() {
    soundcraft_clap_host::set_system_folders(false);
    soundcraft_vst3_host::set_system_folders(false);
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let s = app.engine.session_mut();
    s.track_mut(track).unwrap().instrument = None;
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 32]; 2] };
    let source = soundcraft_engine::io::add_source(s, "Vox", audio, None, soundcraft_model::FileFormat::Wav);
    let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "Vox", source, 0, 0, 32);
    soundcraft_engine::edit::place_clip(s, track, clip);
    let before = Before::new(&app);
    let export = |app: &mut SoundApp, name: &str| {
        let (reply, answer) = std::sync::mpsc::channel();
        crate::bounce::start_stems(app, &json!({"dir":dir.path(name),"start":0,"end":32}), reply).unwrap();
        finish_background_bounce(app);
        answer.try_recv().unwrap()["result"].clone()
    };
    let first = export(&mut app, "missing");
    let rendered = app.ui.status.clone();
    assert!(rendered.contains("could not be loaded"), "{rendered}");
    app.captured_states_for_test = Some(vec![(track, 0, vec![0; soundcraft_model::b64::MAX_DECODED_BYTES + 1])]);
    let both = export(&mut app, "both");
    assert_eq!(both["missing_plugins"], first["missing_plugins"]);
    assert_eq!(both["unread_plugins"][0]["plugin"], "clap:owned.export-state");
    assert_eq!(both["warning"].as_str().unwrap().lines().next(), first["warning"].as_str());
    assert!(app.ui.status.starts_with(&format!("{rendered} ")) && app.ui.status.contains("as last saved"), "{}", app.ui.status);
    assert_eq!(app.ui.announcement, app.ui.status);
    before.check(&app);
}

#[test]
fn stems_name_the_plugins_that_are_not_asked_for_their_settings() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    // (as a plugin that never answered leaves it when the states are read)
    app.unasked.push("Gain on Vox".into());
    let (reply, answer) = std::sync::mpsc::channel();
    crate::bounce::start_stems(&mut app, &json!({"dir":dir.path("stems"),"start":0,"end":32}), reply).unwrap();
    finish_background_bounce(&mut app);
    let result = answer.try_recv().unwrap()["result"].clone();
    let said = result["unread_plugin_settings"].as_str().unwrap_or_default();
    assert!(said.contains("Gain on Vox"), "{result}");
    assert_eq!(app.ui.status.matches("Gain on Vox").count(), 1, "{}", app.ui.status);
    assert!(app.unasked.is_empty());
    // Inactive: nothing is rendered, and the reply still says it.
    app.engine.execute("track.make_inactive", &json!({"tracks":[track.0],"inactive":true})).unwrap();
    app.unasked.push("Gain on Vox".into());
    let (reply, answer) = std::sync::mpsc::channel();
    crate::bounce::start_stems(&mut app, &json!({"dir":dir.path("none"),"start":0,"end":32}), reply).unwrap();
    let result = answer.try_recv().unwrap()["result"].clone();
    assert!(result["unread_plugin_settings"].as_str().is_some_and(|said| said.contains("Gain on Vox")), "{result}");
}

#[test]
fn stems_report_the_track_name_at_start_even_after_undo() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    app.run("track.rename", json!({"track":track.0,"name":"Voice Print"})).unwrap();
    app.captured_states_for_test = Some(vec![(track, 0, vec![0; soundcraft_model::b64::MAX_DECODED_BYTES + 1])]);
    let (reply, answer) = std::sync::mpsc::channel();
    crate::bounce::start_stems(&mut app, &json!({"dir":dir.path("stems"),"start":0,"end":32}), reply).unwrap();
    assert!(app.bounce.is_some());
    app.run("edit.undo", json!({})).unwrap();
    assert_ne!(app.engine.session().track(track).unwrap().name, "Voice Print");
    finish_background_bounce(&mut app);
    let reply = answer.try_recv().unwrap();
    let result = &reply["result"];
    assert_eq!(result["unread_plugins"][0]["track"], "Voice Print", "{reply}");
    assert!(result["warning"].as_str().unwrap().contains("Voice Print"));
    assert!(app.ui.status.contains("Voice Print"), "{}", app.ui.status);
}

#[test]
fn a_clean_stems_export_clears_only_the_previous_stems_warning() {
    let dir = Folder::new();
    let export = |app: &mut SoundApp, name: &str| {
        let (reply, answer) = std::sync::mpsc::channel();
        crate::bounce::start_stems(app, &json!({"dir":dir.path(name),"start":0,"end":32}), reply).unwrap();
        finish_background_bounce(app);
        answer.try_recv().unwrap()
    };
    for (empty, other) in [(false, false), (true, false), (false, true)] {
        let (mut app, track) = fixture();
        app.captured_states_for_test = Some(vec![(track, 0, vec![0; soundcraft_model::b64::MAX_DECODED_BYTES + 1])]);
        let prefix = format!("stems-{empty}-{other}");
        let first = export(&mut app, &format!("{prefix}-first"));
        assert!(first["result"]["unread_plugins"].is_array(), "{first}");
        assert!(app.ui.status.contains("as last saved"), "{}", app.ui.status);
        app.captured_states_for_test = None;
        app.engine.execute("track.make_inactive", &json!({"tracks":[track.0],"inactive":true})).unwrap();
        if !empty {
            app.engine.execute("track.new", &json!({"name":"No inserts"})).unwrap();
        }
        if other {
            app.ui.say("Another operation".into());
        }
        let second = export(&mut app, &format!("{prefix}-second"));
        let result = &second["result"];
        assert!(result.is_object() && result["unread_plugins"].is_null(), "{second}");
        assert_eq!(result["files"].as_array().unwrap().is_empty(), empty, "{second}");
        assert!(result["missing_audio"].as_array().is_none_or(Vec::is_empty), "{second}");
        assert!(result["failed_plugins"].as_array().is_none_or(Vec::is_empty), "{second}");
        assert_eq!(app.ui.status, if other { "Another operation" } else { "" }, "{second}");
    }
}

/// Waits until the recovery copy for a plugin that is late is in `root`, then has it answer.
fn late(app: &mut SoundApp, watch: soundcraft_engine::autosave::SettingsRead, at: (TrackId, usize), root: &std::path::Path) {
    watch.asking(at, "late", "Late");
    let start = std::time::Instant::now();
    while !app.autosaver.as_ref().unwrap().worked() {
        assert!(start.elapsed() < std::time::Duration::from_secs(20), "no copy in {}", root.display());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    watch.answered(None);
    app.settings_read(watch);
}

/// What a plugin's window reported and what was read before in the same look are in the copy made when the next plugin
/// is late, though the session takes them only afterwards.
#[test]
fn a_recovery_copy_has_what_the_session_is_still_to_take() {
    let dir = Folder::new();
    let (mut app, track) = fixture();
    let instrument = soundcraft_mix::INSTRUMENT_SLOT;
    app.engine.session_mut().track_mut(track).unwrap().instrument.as_mut().unwrap().params.insert("tone".into(), 0.25);
    let root = dir.path("Autosave");
    app.autosave_dir = Some(root.clone());
    app.set_plugin_answer_time(std::time::Duration::from_millis(30));
    // Drained for a bounce, and still in hand while the window's reports are gone through.
    app.editor_poll_fixture = Some(Box::new(move |_| {
        (vec![(track, instrument, "tone".into(), 0.75), (track, instrument, "only in its state".into(), 0.5)], Vec::new(), Vec::new())
    }));
    app.take_editor_edits_for_export();
    let reports = [(track, 0, "level".to_string(), 0.5), (track, 0, "broken".to_string(), f32::NAN)];
    let states = vec![(track, instrument, b"live instrument".to_vec())];
    let watch = app.watch_settings_read(&states, &reports).unwrap();
    late(&mut app, watch, (track, 0), &root);
    drop(app);

    let mut recovered = Engine::default();
    soundcraft_engine::autosave::recover(&mut recovered, &soundcraft_engine::autosave::leftovers(&root)[0]).unwrap();
    let t = recovered.session().track(track).unwrap();
    let plugin = t.instrument.as_ref().unwrap();
    assert_eq!(plugin.state_bytes().unwrap(), b"live instrument");
    assert_eq!(plugin.params.iter().collect::<Vec<_>>(), [(&"tone".to_string(), &0.75)]);
    let insert = t.mixer.inserts[0].as_ref().unwrap();
    assert_eq!(insert.params.iter().collect::<Vec<_>>(), [(&"level".to_string(), &0.5)]);
}

/// The folder of a session recovered and saved elsewhere stays, but its note goes once the plugin has answered: in the
/// next frame, on the way out before that, or later when the disk refused it at first.
#[test]
fn a_recovery_folder_that_stays_loses_the_note_about_a_plugin_that_answered() {
    for how in ["next frame", "closed", "another recovered", "refused"] {
        check_kept_folder(how);
    }
}

fn check_kept_folder(how: &str) {
    use soundcraft_engine::file_access::{AutomationRoots, confine};
    let dir = Folder::new();
    let root = dir.path("Autosave");
    let (mut first, track) = fixture();
    first.engine.path = None;
    first.autosave_dir = Some(root.clone());
    first.close_autosave();
    let (mut app, _) = fixture();
    app.autosave_dir = Some(root.clone());
    app.set_plugin_answer_time(std::time::Duration::from_millis(30));
    app.recover(&soundcraft_engine::autosave::leftovers(&root)[0]);
    let project = dir.path("New").join("Song.scraft");
    confine(Some(&AutomationRoots::local()), || app.run("session.save_as", json!({"path": project}))).unwrap();
    app.autosave_changes();
    app.autosaver.as_ref().unwrap().flush().unwrap();
    app.autosaver.as_ref().unwrap().worked();
    assert!(!app.engine.is_dirty());
    assert!(app.engine.needs_recovery_copy());

    let files = |name: &str| std::fs::read_dir(&root).unwrap().flatten().filter(|d| d.path().join(name).is_file()).count();
    let watch = app.watch_settings_read(&Vec::new(), &[]).unwrap();
    late(&mut app, watch, (track, 0), &root);
    assert_eq!(files("unanswered-plugin.json"), 1);
    let folders = files("session.scraft");
    match how {
        "closed" => app.close_autosave(),
        "another recovered" => {
            let other = dir.path("Other");
            let (mut third, _) = fixture();
            third.engine.path = None;
            third.autosave_dir = Some(other.clone());
            third.close_autosave();
            app.recover(&soundcraft_engine::autosave::leftovers(&other)[0]);
        }
        "refused" => {
            let folder = |d: std::fs::DirEntry| Some(d.path()).filter(|d| d.join("unanswered-plugin.json").is_file());
            let session = std::fs::read_dir(&root).unwrap().flatten().find_map(folder).unwrap().join("session.scraft");
            let text = std::fs::read(&session).unwrap();
            std::fs::remove_file(&session).unwrap();
            std::fs::create_dir(&session).unwrap();
            app.autosave_changes();
            app.autosaver.as_ref().unwrap().flush().unwrap_err();
            std::fs::remove_dir(&session).unwrap();
            std::fs::write(&session, text).unwrap();
            app.autosave_changes();
            assert_eq!(files("unanswered-plugin.json"), 1, "still the older copy");
            app.last_autosave = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(121));
            app.autosave();
            // (not by a flush, which tries a refused write again by itself)
            let start = std::time::Instant::now();
            while files("unanswered-plugin.json") > 0 {
                assert!(start.elapsed() < std::time::Duration::from_secs(20), "not tried again");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        _ => app.autosave_changes(),
    }
    app.autosaver.as_ref().unwrap().flush().unwrap();
    let folders = folders + usize::from(how == "another recovered");
    assert_eq!((files("unanswered-plugin.json"), files("session.scraft")), (0, folders), "{how}");
    app.autosave_changes();
    assert_eq!(app.late_copy, crate::LateCopy::None, "{how}");
}

/// A recovery copy takes what plugin windows reported right after Undo or a linked edit by the rules the session does.
#[test]
fn a_recovery_copy_tells_echoes_from_edits_as_the_session_does() {
    use crate::tests::{gain_report, linked_gain};
    // Two bare tracks: a copy of the demo's audio takes seconds to write, far more than a loaded machine gives a copy.
    let linked_gain_pair = || {
        let mut session = Session::default();
        let [kick, snare] = [(); 2].map(|()| session.add_track(TrackKind::Audio, ChannelFormat::Stereo, None));
        let mut app = SoundApp::new(Engine::new(session), None, Services::default());
        app.advance_test_clock(std::time::Duration::ZERO);
        for t in [kick, snare] {
            app.run("mix.insert", json!({"track": t.0, "slot": 1, "plugin": "gain"})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["insert_b_controls"]})).unwrap();
        // Editors that show the values they are given, as VST3 editors do.
        app.editor_corrections = Some(Vec::new());
        (app, kick, snare)
    };
    for (shows, undo, wait, reports) in [
        (false, true, 0, vec![-9.0]),
        (true, true, 0, vec![-9.0]),
        (false, true, 0, vec![-6.0]),
        (false, true, 0, vec![-9.0, -6.0]),
        (false, false, 0, vec![-3.0]),
        (true, false, 0, vec![-3.0]),
        (false, false, 0, vec![-6.0]),
        (false, false, 0, vec![-9.0, -6.0]),
        (true, false, 0, vec![-9.0, -3.0]),
        // (long after the links, so it is an edit)
        (true, false, 5, vec![-3.0]),
    ] {
        let dir = Folder::new();
        let (mut app, kick, snare) = linked_gain_pair();
        let root = dir.path("Autosave");
        app.autosave_dir = Some(root.clone());
        app.set_plugin_answer_time(std::time::Duration::from_millis(30));
        if !shows {
            app.editor_corrections = None;
        }
        let at = if undo {
            gain_report(&mut app, kick, -6.0);
            app.run("edit.undo", json!({})).unwrap();
            kick
        } else {
            gain_report(&mut app, kick, -3.0);
            gain_report(&mut app, kick, -6.0);
            snare
        };
        app.advance_test_clock(std::time::Duration::from_secs(wait));
        let shown = app.editor_corrections.clone();
        let reports: Vec<_> = reports.into_iter().map(|v| (at, 1, "gain".to_string(), v)).collect();
        let watch = app.watch_settings_read(&Vec::new(), &reports).unwrap();
        late(&mut app, watch, (at, 1), &root);
        assert_eq!(app.editor_corrections, shown, "nothing is shown for the copy");
        app.store_editor_changes(reports.clone(), Vec::new());
        let stored = [kick, snare].map(|t| linked_gain(&app, t));
        app.autosaver = None;
        let mut recovered = Engine::default();
        soundcraft_engine::autosave::recover(&mut recovered, &soundcraft_engine::autosave::leftovers(&root)[0]).unwrap();
        let copy = [kick, snare].map(|t| recovered.session().track(t).unwrap().mixer.inserts[1].as_ref().unwrap().params["gain"]);
        assert_eq!(copy, stored, "shows {shows}, undo {undo}, after {wait} s, {reports:?}");
    }
}
