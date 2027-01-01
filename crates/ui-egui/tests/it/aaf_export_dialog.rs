//! File › Export › Selected Tracks as New AAF/OMF: Enter replaces a file only from a focused Replace,
//! never on a held key; Export waits for a track when only selected ones are wanted; and a failed
//! export keeps the form open with why.
use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use soundcraft_ui_egui::{Services, SoundApp, dialogs::Dialog};
use std::path::{Path, PathBuf};

fn harness(path: &Path, selected_only: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    assert!(app.dialogs.open_for_command(&app.engine, "file.export_aaf"));
    let Some(Dialog::AafExport(form)) = &mut app.dialogs.open else { panic!("no export form") };
    form.path = path.to_string_lossy().into_owned();
    form.embedded = true;
    form.selected_only = selected_only;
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

/// A scratch folder that is removed when the test ends, also when an assertion fails.
struct Scratch(PathBuf);

impl std::ops::Deref for Scratch {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(name: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("soundcraft-ui-aaf-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

#[test]
fn enter_never_replaces_an_existing_file_and_replace_does() {
    let dir = scratch("replace");
    let path = dir.join("Song.aaf");
    std::fs::write(&path, b"older file").unwrap();
    let mut h = harness(&path, false);
    h.get_by_label(
        "Both modes use full recordings, even for short edits; time-stretched clips use only their edited part. Per channel, allow about 46 min at 48 kHz, 23 min at 96 kHz or 11 min at 192 kHz.",
    );
    assert!(h.query_by_role_and_label(Role::Button, "Export").is_none(), "an existing file is offered as Replace");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(std::fs::read(&path).unwrap(), b"older file");
    assert!(matches!(h.state().dialogs.open, Some(Dialog::AafExport(_))));
    if cfg!(windows) {
        // Windows replaces no AAF yet: the form says so and Replace stays off.
        h.get_by_label("Replacing an existing file is not available on Windows yet. Choose a new file name.");
        assert!(h.get_by_role_and_label(Role::Button, "Replace").accesskit_node().is_disabled());
        return;
    }
    h.get_by_role_and_label(Role::Button, "Replace").click();
    h.run_steps(3);
    assert_ne!(std::fs::read(&path).unwrap(), b"older file");
    assert!(matches!(h.state().dialogs.open, Some(Dialog::AafExported(_))));
}

/// An Enter held down from the File field, still repeating once Replace has the focus, replaces nothing; a fresh
/// Enter on the focused Replace does, so Replace stays reachable by keyboard.
#[test]
fn a_held_enter_carried_onto_a_focused_replace_keeps_the_file_and_a_fresh_one_replaces_it() {
    if cfg!(windows) {
        // Windows replaces no AAF yet, so Replace is off there (see the test above).
        return;
    }
    let dir = scratch("held");
    let path = dir.join("Song.aaf");
    std::fs::write(&path, b"older file").unwrap();
    let mut h = harness(&path, false);
    let enter = |pressed, repeat| egui::Event::Key { key: egui::Key::Enter, physical_key: None, pressed, repeat, modifiers: egui::Modifiers::NONE };
    // Enter goes down in the File field, which replaces nothing, and stays held while the focus moves to Replace.
    h.get_by_role_and_label(Role::TextInput, "File").focus();
    h.run_steps(2);
    h.event(enter(true, false));
    h.run_steps(1);
    h.get_by_role_and_label(Role::Button, "Replace").focus();
    h.run_steps(2);
    for _ in 0..3 {
        h.event(enter(true, true));
        h.run_steps(1);
    }
    h.run_steps(2);
    assert_eq!(std::fs::read(&path).unwrap(), b"older file", "the held Enter replaced the file");
    assert!(matches!(h.state().dialogs.open, Some(Dialog::AafExport(_))));
    h.event(enter(false, false));
    h.run_steps(1);
    h.event(enter(true, false));
    h.run_steps(3);
    assert_ne!(std::fs::read(&path).unwrap(), b"older file", "a fresh Enter on the focused Replace replaces the file");
    assert!(matches!(h.state().dialogs.open, Some(Dialog::AafExported(_))));
}

/// The format chosen in the window names the file and decides what is written.
#[test]
fn choosing_omf_renames_the_file_and_writes_an_omf() {
    let dir = scratch("omf");
    let mut h = harness(&dir.join("Song.aaf"), false);
    h.get_by_role_and_label(Role::RadioButton, "OMF").click();
    h.run_steps(3);
    let Some(Dialog::AafExport(form)) = &h.state().dialogs.open else { panic!("no export form") };
    assert_eq!(Path::new(&form.path), dir.join("Song.omf"));
    h.get_by_label("Inside the OMF file");
    h.get_by_role_and_label(Role::Button, "Export").click();
    h.run_steps(3);
    assert!(matches!(h.state().dialogs.open, Some(Dialog::AafExported(_))));
    let mut report = craft_aaf::Report::default();
    assert!(craft_aaf::omf::read(&std::fs::read(dir.join("Song.omf")).unwrap(), &mut report).is_ok());
    assert!(!dir.join("Song.aaf").exists());
}

#[test]
fn export_waits_for_a_track_when_only_selected_tracks_are_wanted() {
    let dir = scratch("selected");
    let path = dir.join("Song.aaf");
    let mut h = harness(&path, true);
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    h.run_steps(3);
    assert!(h.get_by_role_and_label(Role::Button, "Export").accesskit_node().is_disabled());
    h.get_by_label("No tracks are selected.");
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(!path.exists());
    assert!(matches!(h.state().dialogs.open, Some(Dialog::AafExport(_))));
}

/// The reasons can run to hundreds of names; the file name and the buttons stay in the window all the same.
#[test]
fn a_long_refusal_leaves_the_field_and_the_buttons_in_view() {
    let dir = scratch("long");
    let mut h = harness(&dir.join("Song.aaf"), false);
    let long = |what: &str| (0..60).map(|n| format!("{what} number {n} from the long evening session")).collect::<Vec<_>>().join(", ");
    let Some(Dialog::AafExport(form)) = &mut h.state_mut().dialogs.open else { panic!("no export form") };
    form.error = Some(format!("nothing to export ({}; {})", long("Recording"), long("Instrument track")));
    h.set_size(vec2(1280.0, 720.0));
    h.run_steps(4);
    let window = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0, 720.0));
    for (role, label) in [(Role::TextInput, "File"), (Role::Button, "Export"), (Role::Button, "Cancel")] {
        let rect = h.get_by_role_and_label(role, label).rect();
        assert!(window.contains_rect(rect), "{label} is outside the window: {rect:?}");
    }
}

#[test]
fn a_failed_export_keeps_the_form_open_and_says_why() {
    let dir = scratch("failed");
    // A file where the folder should be: nothing can be written under it.
    std::fs::write(dir.join("not a folder"), b"").unwrap();
    let path = dir.join("not a folder").join("Song.aaf");
    let mut h = harness(&path, false);
    h.get_by_role_and_label(Role::Button, "Export").click();
    h.run_steps(3);
    let Some(Dialog::AafExport(form)) = &h.state().dialogs.open else { panic!("the form closed: {:?}", h.state().dialogs.open) };
    assert!(form.embedded, "the choices stay");
    let error = form.error.clone().expect("the form says why it failed");
    // The status bar may show the same words; the form's own copy is the one announced.
    let announced = h.query_all_by_label(&error).any(|node| node.accesskit_node().data().live() == Some(egui::accesskit::Live::Assertive));
    assert!(announced, "a screen reader hears why without moving focus");
}

#[test]
fn enter_in_focused_file_field_exports_new_aaf_file() {
    let dir = scratch("enter-new");
    let path = dir.join("Fresh.aaf");
    assert!(!path.exists());
    let mut h = harness(&path, false);
    h.get_by_role_and_label(Role::TextInput, "File").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::TextInput, "File").is_focused());
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(path.exists(), "Enter in focused File writes the new AAF file");
    assert!(matches!(h.state().dialogs.open, Some(Dialog::AafExported(_))), "dialog advances to the export summary");
}

#[test]
fn escape_in_focused_file_field_closes_dialog_without_writing() {
    let dir = scratch("escape-file");
    let path = dir.join("Cancelled.aaf");
    let mut h = harness(&path, false);
    h.get_by_role_and_label(Role::TextInput, "File").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::TextInput, "File").is_focused());
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.state().dialogs.open.is_none(), "one Escape closes the dialog from focused File");
    assert!(!path.exists(), "cancelling writes no AAF file");
}
