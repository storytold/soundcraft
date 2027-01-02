//! Media Folders in Preferences, linking audio, and finding a session's moved recordings again.
#![cfg(any(unix, windows))]

use craft_audio::{AudioBuffer, BwfInfo, BwfUmid, EncodeOptions, encode};
use egui::vec2;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_ui_egui::{Services, SoundApp, UiState, dialogs::Dialog, preferences::PreferencesPage};
use std::path::{Path, PathBuf};

struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sc-ui-catalog-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Media")).unwrap();
        Self(dir)
    }
    fn media(&self) -> PathBuf {
        self.0.join("Media")
    }
    /// An identified recording in the Media Folder.
    fn take(&self, name: &str) -> PathBuf {
        let path = self.media().join(name);
        let opts = EncodeOptions::default().with_bwf(BwfInfo::default().with_umid(BwfUmid::from_material_uuid([7; 16])));
        std::fs::write(&path, encode(&AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 4_800]] }, &opts).unwrap()).unwrap();
        path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn harness(services: Services) -> Harness<'static, SoundApp> {
    let app = SoundApp::new(Engine::default(), None, services);
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

fn settle(h: &mut Harness<'static, SoundApp>, what: &str, done: impl Fn(&SoundApp) -> bool) {
    for _ in 0..1_000 {
        h.run_steps(1);
        if done(h.state()) {
            h.run_steps(2);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("{what}: {}", h.state().ui.status);
}

fn configure(h: &mut Harness<'static, SoundApp>, folder: &Path) {
    h.state_mut().run("media.configure", json!({"enabled": true, "folders": [folder]})).unwrap();
}

fn online(app: &SoundApp) -> bool {
    let s = app.engine.session();
    s.sources.iter().all(|src| s.pool.contains(src.id))
}

#[test]
fn media_folders_chosen_in_preferences_apply_on_ok_and_not_on_cancel() {
    let dir = Scratch::new("prefs");
    let picked = dir.media();
    let pick: Box<dyn Fn(&Path) -> Option<PathBuf>> = Box::new(move |_| Some(picked.clone()));
    let mut h = harness(Services { pick_folder: Some(pick), ..Default::default() });
    let folder = dir.media().display().to_string();
    for button in ["Cancel", "OK"] {
        h.state_mut().ui.preferences_page = PreferencesPage::Operation;
        h.state_mut().ui.show_preferences = true;
        h.run_steps(3);
        for label in ["Enable Media Catalog", "Add Media Folder…", &format!("Prefer {folder}"), &format!("Record into {folder}")] {
            h.get_by_label(label).scroll_to_me();
            h.run_steps(3);
            h.get_by_label(label).click();
            h.run_steps(3);
        }
        assert!(!h.state().engine.media_catalog.enabled, "nothing applies before OK");
        h.get_by_label(button).click();
        h.run_steps(3);
        assert!(!h.state().ui.show_preferences);
        assert_eq!(h.state().engine.media_catalog.enabled, button == "OK");
    }
    let settings = h.state().engine.media_catalog.clone();
    assert_eq!((settings.folders, settings.preferred, settings.record_to), (vec![dir.media()], Some(dir.media()), Some(dir.media())));

    // The preferences file keeps them, and recalling a window layout doesn't change them.
    let saved = serde_json::to_value(&h.state().ui).unwrap();
    assert_eq!(serde_json::from_value::<UiState>(saved).unwrap().media_catalog, h.state().engine.media_catalog);
    let layout = serde_json::to_value(UiState::default()).unwrap();
    soundcraft_ui_egui::panels::windows::recall_configuration(h.state_mut(), &layout).unwrap();
    assert!(h.state().ui.media_catalog.enabled);

    h.state_mut().ui.preferences_page = PreferencesPage::Operation;
    h.state_mut().ui.show_preferences = true;
    h.run_steps(3);
    h.get_by_label(&format!("Remove {folder}")).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(&format!("Remove {folder}")).click();
    h.run_steps(3);
    h.get_by_label("OK").click();
    h.run_steps(3);
    let settings = &h.state().engine.media_catalog;
    assert!(settings.folders.is_empty() && settings.preferred.is_none() && settings.record_to.is_none());
}

#[test]
fn recording_waits_for_its_media_folder_to_be_connected() {
    let dir = Scratch::new("record-away");
    let mut h = harness(Services::default());
    let app = h.state_mut();
    app.run("media.configure", json!({"enabled": true, "folders": [dir.media()], "record_to": dir.media()})).unwrap();
    app.run("track.new", json!({"format": "mono"})).unwrap();
    let track = app.engine.session().tracks[0].id;
    app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
    std::fs::remove_dir_all(dir.media()).unwrap();
    app.run("transport.record", json!({})).unwrap();
    h.run_steps(3);
    let app = h.state();
    assert!(app.ui.status.contains(&dir.media().display().to_string()), "{}", app.ui.status);
    assert!(!app.engine.transport.recording && !dir.media().exists());
}

/// A drive that is away left an ordinary folder at its Media Folder's path: Record says so and
/// doesn't start, also after the Preferences file is read back, until the folder is removed and
/// added again in Preferences to use the one that is there now.
#[test]
fn recording_waits_for_the_drive_its_media_folder_was_on() {
    let dir = Scratch::new("drive-away");
    let picked = dir.media();
    let pick: Box<dyn Fn(&Path) -> Option<PathBuf>> = Box::new(move |_| Some(picked.clone()));
    let mut h = harness(Services { pick_folder: Some(pick), ..Default::default() });
    let folder = dir.media().display().to_string();
    let app = h.state_mut();
    app.take_recent_changed();
    app.run("media.configure", json!({"enabled": true, "folders": [dir.media()], "record_to": dir.media()})).unwrap();
    assert!(app.take_recent_changed(), "the Media Folders are saved right away");
    app.run("track.new", json!({"format": "mono"})).unwrap();
    let track = app.engine.session().tracks[0].id;
    app.run("mix.record_arm", json!({"tracks": [track], "value": true})).unwrap();
    // A test can't mount a drive: what was remembered of it is put in by hand, and saved.
    app.engine.media_catalog.mounts.insert(dir.media(), dir.media());
    app.ui.media_catalog = app.engine.media_catalog.clone();
    let saved = serde_json::to_value(&app.ui).unwrap();
    app.engine.media_catalog = serde_json::from_value::<UiState>(saved).unwrap().media_catalog;
    app.run("transport.record", json!({})).unwrap();
    h.run_steps(3);
    let app = h.state();
    assert!(app.ui.status.contains(&folder), "{}", app.ui.status);
    assert!(!app.engine.transport.recording && std::fs::read_dir(dir.media()).unwrap().next().is_none());

    h.state_mut().ui.preferences_page = PreferencesPage::Operation;
    h.state_mut().ui.show_preferences = true;
    h.run_steps(3);
    for label in [&format!("Remove {folder}"), "Add Media Folder…", &format!("Record into {folder}"), "OK"] {
        h.get_by_label(label).scroll_to_me();
        h.run_steps(3);
        h.get_by_label(label).focus();
        h.run_steps(2);
        h.key_press(egui::Key::Space);
        h.run_steps(3);
    }
    assert_eq!(soundcraft_engine::io::record_folder(&h.state().engine).unwrap(), Some(dir.media()));
}

/// The engine learns where a drive is while Preferences is open, then the drive goes away before the
/// folder is removed and added again there: the folder is still used as it is now.
#[test]
fn a_folder_removed_and_added_again_forgets_a_drive_learned_while_preferences_was_open() {
    let dir = Scratch::new("drive-learned-late");
    let picked = dir.media();
    let pick: Box<dyn Fn(&Path) -> Option<PathBuf>> = Box::new(move |_| Some(picked.clone()));
    let mut h = harness(Services { pick_folder: Some(pick), ..Default::default() });
    let folder = dir.media().display().to_string();
    h.state_mut().run("media.configure", json!({"enabled": true, "folders": [dir.media()], "record_to": dir.media()})).unwrap();
    h.state_mut().ui.preferences_page = PreferencesPage::Operation;
    h.state_mut().ui.show_preferences = true;
    h.run_steps(3);
    let press = |h: &mut Harness<'static, SoundApp>, label: &str| {
        h.get_by_label(label).scroll_to_me();
        h.run_steps(3);
        h.get_by_label(label).focus();
        h.run_steps(2);
        h.key_press(egui::Key::Space);
        h.run_steps(3);
    };
    press(&mut h, &format!("Remove {folder}"));
    // Learned by a command after the visit began, and its drive is away now (put in by hand).
    h.state_mut().engine.media_catalog.mounts.insert(dir.media(), dir.media());
    h.state_mut().ui.media_catalog = h.state().engine.media_catalog.clone();
    for label in ["Add Media Folder…", &format!("Record into {folder}"), "OK"] {
        press(&mut h, label);
    }
    assert!(h.state().engine.media_catalog.mounts.get(&dir.media()) != Some(&dir.media()), "the old drive is forgotten");
    assert_eq!(soundcraft_engine::io::record_folder(&h.state().engine).unwrap(), Some(dir.media()));
}

/// A drive the engine learns through `ui.set` is saved with the other preferences right away.
#[test]
fn ui_set_saves_the_media_folders_it_changes() {
    let dir = Scratch::new("ui-set-saves");
    let mut h = harness(Services::default());
    let app = h.state_mut();
    app.take_recent_changed();
    let mut media = app.ui.media_catalog.clone();
    (media.enabled, media.folders) = (true, vec![dir.media()]);
    app.run("ui.set", json!({"media_catalog": media})).unwrap();
    assert_eq!(app.engine.media_catalog.folders, vec![dir.media()]);
    assert!(app.take_recent_changed(), "the Media Folders are saved right away");
}

#[test]
fn the_clips_panel_finds_recordings_and_links_one_as_an_undoable_import() {
    let dir = Scratch::new("panel");
    let take = dir.take("take.wav");
    let mut h = harness(Services::default());
    assert!(h.query_by_label("Linked Media").is_none(), "nothing to show while the catalog is off");
    configure(&mut h, &dir.media());
    h.run_steps(2);
    h.get_by_label("Linked Media").click();
    h.run_steps(10);
    h.get_by_label("Scan Media Folders").click();
    h.run_steps(1);
    settle(&mut h, "scan", |app| !app.media.scanning());
    h.get_by_label("Link take.wav").click();
    h.run_steps(1);
    settle(&mut h, "link", |app| !app.imports.busy() && !app.engine.session().sources.is_empty());
    let src = &h.state().engine.session().sources[0];
    assert!(src.reference.external && src.media_identity.is_some());
    assert_eq!(Path::new(&src.path), take);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(h.state().engine.session().sources.is_empty());
}

#[test]
fn opening_a_session_looks_for_its_moved_recordings_in_the_background() {
    let dir = Scratch::new("open");
    let take = dir.take("take.wav");
    let session = dir.0.join("mix.scraft");
    let mut h = harness(Services::default());
    h.state_mut().engine.catalog_index = Some(dir.0.join("index.sqlite"));
    configure(&mut h, &dir.media());
    h.state_mut().run("file.import_audio", json!({"path": take, "link": true})).unwrap();
    h.state_mut().run("session.save", json!({"path": session})).unwrap();
    let hidden = dir.0.join("hidden.wav");
    std::fs::rename(&take, &hidden).unwrap();
    h.state_mut().run("session.open", json!({"path": session})).unwrap();
    settle(&mut h, "first search", |app| !app.media.scanning());
    assert!(!online(h.state()));
    h.get_by_label("Linked Media (1 offline)");

    // Found under another name, with nothing else asked of the user, and not as an edit.
    std::fs::rename(&hidden, dir.media().join("renamed.wav")).unwrap();
    h.state_mut().run("session.open", json!({"path": session})).unwrap();
    settle(&mut h, "second search", online);
    // A warm on-disk index and a confined, in-memory index both defer verification.
    use soundcraft_engine::file_access::{AutomationRoots, confine};
    let roots = AutomationRoots::new(&[&dir.0], &[]).unwrap().unwrap();
    for scope in [None, Some(&roots)] {
        confine(scope, || h.state_mut().run("session.open", json!({"path": session}))).unwrap();
        assert!(!online(h.state()), "no candidate lookup on the opening thread");
        settle(&mut h, "deferred lookup", online);
    }
    assert!(!h.state().engine.is_dirty());
    h.get_by_label("Linked Media");
    h.state_mut().run("session.new", json!({})).unwrap();
    // The search that a new session asks for is over then, so it is the import's own that finds the recording.
    h.run_steps(1);
    h.state_mut().run("file.import_session_data", json!({"path":session})).unwrap();
    assert!(!online(h.state()));
    settle(&mut h, "imported recording", online);
}

#[test]
fn import_audio_copies_its_file_to_the_media_folder_chosen_for_it() {
    let dir = Scratch::new("import-to");
    let file = dir.0.join("field.wav");
    std::fs::rename(dir.take("field.wav"), &file).unwrap();
    let mut h = harness(Services::default());
    let ask = |h: &mut Harness<'static, SoundApp>| {
        let app = h.state_mut();
        assert!(app.dialogs.open_for_command(&app.engine, "file.import_audio"));
        if let Some(Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open {
            *path = file.display().to_string();
        }
        h.run_steps(3);
    };
    ask(&mut h);
    assert!(h.query_by_label("Copy to").is_none(), "there is no choice while the catalog is off");
    configure(&mut h, &dir.media());
    for chosen in [true, false] {
        ask(&mut h);
        if chosen {
            h.get_by_label("Copy to").click();
            h.run_steps(3);
            h.get_by_label(&dir.media().display().to_string()).click();
            h.run_steps(3);
            let app = h.state_mut();
            app.run("session.save", json!({"path":dir.0.join("saved.scraft")})).unwrap();
            assert!(!app.dialogs.open_for_command(&app.engine, "session.save"));
            h.run_steps(3);
        }
        h.get_by_label("OK").click();
        let before = h.state().engine.session().sources.len();
        settle(&mut h, "import", |app| app.engine.session().sources.len() > before);
        let src = &h.state().engine.session().sources[before];
        let parent = src.reference.external.then(|| Path::new(&src.path).parent().unwrap().to_owned());
        assert_eq!(parent, chosen.then(|| dir.media()), "each import is asked anew");
        assert_eq!(src.name, "field");
    }
    // Linking leaves the file where it is, so there is nowhere to copy it to.
    ask(&mut h);
    h.get_by_label("Link to the file instead of copying it").click();
    h.run_steps(3);
    assert!(h.query_by_label("Copy to").is_none());
}

/// Typed and confirmed with OK, or chosen with Browse, which needs no OK.
#[test]
fn import_audio_links_its_file_only_when_asked() {
    let dir = Scratch::new("dialog");
    let take = dir.take("take.wav");
    let chosen = take.clone();
    let mut h = harness(Services { pick_open_many: Some(Box::new(move |_: &str| vec![chosen.clone()])), ..Services::default() });
    for (link, browse) in [(true, false), (false, false), (true, true), (false, true)] {
        let app = h.state_mut();
        assert!(app.dialogs.open_for_command(&app.engine, "file.import_audio"));
        if let Some(Dialog::PathPrompt { path, .. }) = &mut app.dialogs.open
            && !browse
        {
            *path = take.display().to_string();
        }
        h.run_steps(3);
        if link {
            h.get_by_label("Link to the file instead of copying it").click();
            h.run_steps(2);
        }
        h.get_by_label(if browse { "Browse…" } else { "OK" }).click();
        let before = h.state().engine.session().sources.len();
        settle(&mut h, "import", |app| app.engine.session().sources.len() > before);
        assert_eq!(h.state().engine.session().sources[before].reference.external, link, "each import is asked anew");
    }
}

#[test]
fn clearing_record_explicitly_wins_over_an_automation_change() {
    let dir = Scratch::new("clear-record");
    let mut h = harness(Services::default());
    let other = dir.0.join("Other");
    std::fs::create_dir(&other).unwrap();
    let config = |folder: &Path| json!({"enabled":true,"folders":[dir.media(),other],"record_to":folder});
    h.state_mut().run("media.configure", config(&dir.media())).unwrap();
    h.state_mut().ui.preferences_page = PreferencesPage::Operation;
    h.state_mut().ui.show_preferences = true;
    h.run_steps(3);
    let label = format!("Record into {}", dir.media().display());
    h.get_by_label(&label).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(&label).focus();
    h.run_steps(2);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    h.state_mut().run("media.configure", config(&other)).unwrap();
    h.get_by_label("OK").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.media_catalog.record_to, None);
}

#[test]
fn removing_the_old_preferred_folder_keeps_automations_new_preference() {
    let dir = Scratch::new("remove");
    let mut h = harness(Services::default());
    let other = dir.0.join("Other");
    std::fs::create_dir(&other).unwrap();
    let config = |preferred: &Path| json!({"enabled":true,"folders":[dir.media(),other],"preferred":preferred,"record_to":preferred});
    h.state_mut().run("media.configure", config(&dir.media())).unwrap();
    h.state_mut().ui.preferences_page = PreferencesPage::Operation;
    h.state_mut().ui.show_preferences = true;
    h.run_steps(3);
    let label = format!("Remove {}", dir.media().display());
    h.get_by_label(&label).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(&label).focus();
    h.run_steps(2);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(h.query_by_label(&label).is_none(), "A was removed from the draft");
    h.state_mut().run("media.configure", config(&other)).unwrap();
    h.get_by_label("OK").click();
    h.run_steps(3);
    let settings = &h.state().engine.media_catalog;
    assert_eq!(settings.folders, vec![other.clone()]);
    assert_eq!(settings.preferred, Some(other.clone()));
    assert_eq!(settings.record_to, Some(other));
}

#[test]
fn accepting_a_preference_keeps_a_folder_added_by_automation() {
    let dir = Scratch::new("concurrent");
    let mut h = harness(Services::default());
    configure(&mut h, &dir.media());
    h.state_mut().ui.preferences_page = PreferencesPage::Operation;
    h.state_mut().ui.show_preferences = true;
    h.run_steps(3);
    let label = format!("Prefer {}", dir.media().display());
    h.get_by_label(&label).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(&label).focus();
    h.run_steps(2);
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    let second = dir.0.join("Other");
    std::fs::create_dir(&second).unwrap();
    h.state_mut().run("media.configure", json!({"enabled":true,"folders":[dir.media(),second]})).unwrap();
    h.get_by_label("OK").click();
    h.run_steps(3);
    let settings = &h.state().engine.media_catalog;
    assert_eq!(settings.folders, vec![dir.media(), second]);
    assert_eq!(settings.preferred, Some(dir.media()));
}

#[test]
fn keyboard_reaches_recordings_on_another_page() {
    let dir = Scratch::new("pages");
    for i in 0..9 {
        dir.take(&format!("take{i}.wav"));
    }
    let mut h = harness(Services::default());
    configure(&mut h, &dir.media());
    h.run_steps(2);
    h.get_by_label("Linked Media").click();
    h.run_steps(5);
    h.get_by_label("Scan Media Folders").click();
    h.run_steps(1);
    settle(&mut h, "scan", |app| !app.media.scanning());
    h.get_by_role_and_label(egui::accesskit::Role::Status, &h.state().ui.status);
    assert!(h.query_by_label("Link take8.wav").is_none());
    for label in ["Next page", "Link take8.wav"] {
        h.get_by_label(label).focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
    }
    settle(&mut h, "link", |app| !app.imports.busy() && !app.engine.session().sources.is_empty());
    assert!(h.state().engine.session().sources[0].path.ends_with("take8.wav"));
}

#[test]
fn switching_documents_cancels_a_queued_media_folder_copy() {
    let dir = Scratch::new("queued-copy");
    let path = dir.take("original.wav");
    let mut h = harness(Services::default());
    configure(&mut h, &dir.media());
    soundcraft_ui_egui::import::start(h.state_mut(), json!({"path":path,"media_folder":dir.media()}));
    h.state_mut().run("session.new", json!({})).unwrap();
    settle(&mut h, "cancelled copy", |app| !app.imports.busy());
    assert!(h.state().engine.session().sources.is_empty());
    assert_eq!(std::fs::read_dir(dir.media()).unwrap().count(), 1);
}

#[test]
fn queued_links_keep_their_scope_and_document() {
    use soundcraft_engine::file_access::{AutomationRoots, confine};
    let dir = Scratch::new("queued");
    let path = dir.take("take.wav");
    let mut h = harness(Services::default());
    let params = json!({"path":path,"link":true});
    confine(Some(&AutomationRoots::none()), || soundcraft_ui_egui::import::start(h.state_mut(), params.clone()));
    settle(&mut h, "denied link", |app| !app.imports.busy());
    assert!(h.state().engine.session().sources.is_empty());
    soundcraft_ui_egui::import::start(h.state_mut(), params);
    h.run_steps(1);
    h.state_mut().run("session.new", json!({})).unwrap();
    settle(&mut h, "new session", |app| !app.imports.busy());
    assert!(h.state().engine.session().sources.is_empty());
}

#[test]
fn linked_media_reports_a_background_read_failure() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let dir = Scratch::new("playback");
    let take = dir.take("take.wav");
    let mut h = harness(Services::default());
    configure(&mut h, &dir.media());
    h.state_mut().run("file.import_audio", json!({"path": take, "link": true})).unwrap();
    let broken = Arc::new(AtomicBool::new(false));
    let fail = broken.clone();
    let audio = soundcraft_mix::open_streamed_mono(
        &take,
        48_000,
        4800,
        move |_, n| {
            if fail.load(Ordering::Relaxed) { Err("verification failed".into()) } else { Ok(vec![0.25; n]) }
        },
        None,
    )
    .unwrap();
    let stream = soundcraft_mix::streamed(&audio).unwrap();
    let session = h.state_mut().engine.session_mut();
    let src = &session.sources[0];
    let label = format!("{}: playback read failed", src.name);
    session.pool.insert(src.id, audio);
    broken.store(true, Ordering::Relaxed);
    soundcraft_mix::cue_streams(session, &[0]);
    settle(&mut h, "failed read", |_| stream.playback_error());
    h.get_by_label("Linked Media").click();
    h.run_steps(10);
    h.get_by_label(&label);
}

#[test]
fn explicit_preference_wins_only_while_the_folder_survives() {
    let dir = Scratch::new("explicit");
    let a = dir.media();
    let b = dir.0.join("Other");
    std::fs::create_dir(&b).unwrap();
    for remove in [false, true] {
        let mut h = harness(Services::default());
        h.state_mut().run("media.configure", json!({"enabled":true,"folders":[a,b],"preferred":a})).unwrap();
        h.state_mut().ui.preferences_page = PreferencesPage::Operation;
        h.state_mut().ui.show_preferences = true;
        h.run_steps(3);
        let mut choose = |folder: &Path| {
            let label = format!("Prefer {}", folder.display());
            h.get_by_label(&label).scroll_to_me();
            h.run_steps(3);
            h.get_by_label(&label).focus();
            h.run_steps(2);
            h.key_press(egui::Key::Space);
            h.run_steps(3);
            assert_eq!(h.get_by_label(&label).accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        };
        choose(&b);
        if remove {
            h.state_mut().run("media.configure", json!({"enabled":true,"folders":[a]})).unwrap();
        } else {
            choose(&a);
            h.state_mut().run("media.configure", json!({"enabled":true,"folders":[a,b],"preferred":b})).unwrap();
        }
        h.get_by_label("OK").click();
        h.run_steps(3);
        assert!(!h.state().ui.show_preferences);
        let settings = &h.state().engine.media_catalog;
        assert_eq!(settings.preferred.as_ref(), (!remove).then_some(&a));
        assert_eq!(settings.folders.contains(&b), !remove);
    }
}
