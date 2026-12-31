//! Batch Rename Clips: opened from a clip's menus for the clips that menu acts on, applied as one undo step.

use egui::accesskit::Role;
use egui::vec2;
use egui_kittest::{Harness, kittest::NodeT, kittest::Queryable};
use serde_json::json;
use soundcraft_model::{ChannelFormat, Clip, ClipId, Session, SourceId, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp, menus};

type AppHarness = Harness<'static, SoundApp>;

/// Two tracks of `each` clips, no clip selected; the ids in track order.
fn app(each: usize) -> (SoundApp, Vec<u64>) {
    let mut s = Session::default();
    let mut ids = Vec::new();
    for track in ["Kick", "Snare"] {
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(track));
        for i in 0..each {
            let c = Clip::audio(s.new_clip_id(), format!("{track} take {i}"), SourceId(1), 0, i as i64 * 48_000, 48_000);
            ids.push(c.id.0);
            s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
        }
    }
    (SoundApp::new(soundcraft_engine::Engine::new(s), None, Services::default()), ids)
}

fn window(app: SoundApp) -> AppHarness {
    window_sized(app, vec2(1600.0, 1000.0))
}

fn window_sized(app: SoundApp, size: egui::Vec2) -> AppHarness {
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(size).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(5);
    h
}

fn names(h: &AppHarness) -> Vec<String> {
    h.state().engine.session().tracks.iter().flat_map(|t| t.clips()).map(|c| c.name.clone()).collect()
}

/// Types a prefix in the open window and clicks Apply.
fn prefix_with(h: &mut AppHarness, prefix: &str) {
    h.get_by_label("3. Add").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Prefix").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Prefix").type_text(prefix);
    h.run_steps(3);
    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
}

/// Right-clicks a Clips list row and picks Batch Rename Clips….
fn from_the_clip_list(h: &mut AppHarness, row: &str) {
    h.get_by_role_and_label(Role::ListBoxOption, row).click_secondary();
    h.run_steps(5);
    h.get_by_label("Batch Rename Clips…").click();
    h.run_steps(5);
    assert_eq!(h.state().dialogs.open_name(), Some("batch_rename_clips"));
}

#[test]
fn the_clip_list_renames_the_selected_clips_or_just_the_clicked_one() {
    let (mut app, ids) = app(2);
    app.run("edit.select", json!({"clips": [ids[0], ids[2]]})).unwrap();
    let mut h = window(app);
    from_the_clip_list(&mut h, "Kick take 0");
    prefix_with(&mut h, "Old ");
    assert_eq!(h.state().dialogs.open_name(), None);
    assert!(h.get_by_role_and_label(Role::ListBoxOption, "Old Kick take 0").is_focused(), "the row takes the keyboard focus back");
    assert_eq!(names(&h), ["Old Kick take 0", "Kick take 1", "Old Snare take 0", "Snare take 1"]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(h.state().engine.undo_label().is_none(), "one undo step");

    from_the_clip_list(&mut h, "Snare take 1");
    prefix_with(&mut h, "New ");
    assert_eq!(names(&h), ["Kick take 0", "Kick take 1", "Snare take 0", "New Snare take 1"]);
    assert_eq!(h.state().engine.session().edit.selected_clips, [ClipId(ids[0]), ClipId(ids[2])], "the selection stays");
}

#[test]
fn a_big_batch_shows_the_names_that_stop_it_and_renames_every_clip() {
    let (mut app, ids) = app(600);
    let last = *ids.last().unwrap();
    app.run("clip.rename", json!({"clip": last, "name": "X"})).unwrap();
    app.run("edit.select", json!({"clips": ids})).unwrap();
    menus::invoke_menu(&mut app, "clip.batch_rename", "Clip > Batch Rename Clips");
    let mut h = window(app);
    h.get_by_label("2. Trim").click();
    h.run_steps(3);
    let before = names(&h);
    // Trimming one character empties only the last name: Apply waits, and the reason is on screen.
    let end = h.get_by_role_and_label(Role::SpinButton, "From end");
    end.focus();
    h.run_steps(2);
    h.event(egui::Event::Text("1".into()));
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    h.get_by_label("name must not be empty");
    assert!(h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled());
    assert_eq!(names(&h), before);

    h.get_by_label("2. Trim").click();
    h.run_steps(3);
    prefix_with(&mut h, "Take ");
    assert!(names(&h).iter().zip(&before).all(|(new, old)| *new == format!("Take {old}")));
}

/// Past the rows the preview lists, the one name that changes is still listed, ahead of the names that stay.
#[test]
fn a_late_change_is_listed_ahead_of_the_names_that_stay() {
    let (mut app, ids) = app(251);
    app.run("edit.select", json!({"clips": ids})).unwrap();
    menus::invoke_menu(&mut app, "clip.batch_rename", "Clip > Batch Rename Clips");
    let mut h = window(app);
    h.get_by_label("1. Replace").click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Find").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Find").type_text("take 250");
    h.run_steps(3);
    h.get_by_role_and_label(Role::TextInput, "Replace with").click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::TextInput, "Replace with").type_text("last");
    h.run_steps(3);
    h.get_by_label("Snare last");
    h.get_by_label("More clips not shown: 2");
    assert!(!h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled());
}

#[test]
fn switching_a_stage_on_leaves_the_window_where_it_is() {
    let (mut app, ids) = app(2);
    app.run("edit.select", json!({"clips": ids})).unwrap();
    menus::invoke_menu(&mut app, "clip.batch_rename", "Clip > Batch Rename Clips");
    let mut h = window(app);
    let before = h.get_by_label("1. Replace").rect();
    // Nothing to find yet: the preview gives way to the reason.
    h.get_by_label("1. Replace").click();
    h.run_steps(5);
    assert!(h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled());
    assert_eq!(h.get_by_label("1. Replace").rect(), before);
}

/// In the smallest main window, with more clips than the preview shows, the whole window is still inside it.
#[test]
fn the_window_fits_the_smallest_main_window() {
    let (mut app, ids) = app(300);
    app.run("edit.select", json!({"clips": ids})).unwrap();
    let size = vec2(960.0, 600.0);
    let mut h = window_sized(app, size);
    menus::invoke_menu(h.state_mut(), "clip.batch_rename", "Clip > Batch Rename Clips");
    h.run_steps(5);
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
    for (role, label) in [(Role::Button, "Apply"), (Role::Label, "Batch Rename Clips")] {
        assert!(screen.contains_rect(h.get_by_role_and_label(role, label).rect()), "{label}");
    }
}
