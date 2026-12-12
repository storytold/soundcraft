//! #651: the Tracks and Groups lists publish their rows to AccessKit, by name, so screen readers
//! can read them and tests can reach them by label instead of by geometry.

use egui::accesskit::{Role, Toggled};
use egui::{Event, Key, Modifiers, Shape, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use serde_json::json;
use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackKind};
use soundcraft_ui_egui::{Services, SoundApp, localization, panels};

#[test]
fn the_focused_clip_filter_announces_its_name_and_search_text() {
    let mut session = Session::default();
    let track = session.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let kick = Clip::audio(session.new_clip_id(), "Granite Kick", SourceId(1), 0, 0, 100);
    let snare = Clip::audio(session.new_clip_id(), "Silver Snare", SourceId(1), 0, 100, 100);
    session.track_mut(track).unwrap().playlist_mut().unwrap().clips.extend([kick, snare]);
    let app = SoundApp::new(soundcraft_engine::Engine::new(session), None, Services::default());
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            soundcraft_ui_egui::framework::install_headless(ctx);
            soundcraft_ui_egui::fonts::install(ctx, false);
        })
        .with_size(vec2(420.0, 300.0))
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                let _language = localization::enter(localization::Language::French);
                let _ = ui.button("Before clips");
                panels::clip_list(app, ui);
            },
            app,
        );
    h.run_steps(3);
    let paints = |h: &Harness<'_, SoundApp>, label: &str| {
        h.output().shapes.iter().any(|shape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == label))
    };
    assert!(paints(&h, "🔍 Rechercher des clips"), "the empty field keeps its existing hint");
    assert!(paints(&h, "Granite Kick") && paints(&h, "Silver Snare"), "both clips start visible");

    h.get_by_role_and_label(Role::Button, "Before clips").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Before clips").is_focused());
    h.key_press_modifiers(Modifiers::NONE, Key::Tab);
    h.run_steps(2);
    let field = h.get_by_role_and_label(Role::TextInput, "Rechercher des clips");
    assert!(field.is_focused(), "Tab reaches the named text field");
    assert!(field.value().unwrap_or_default().is_empty(), "the hint is not the field's value");

    h.event(Event::Text("KICK".into()));
    h.run_steps(2);
    let field = h.get_by_role_and_label(Role::TextInput, "Rechercher des clips");
    assert!(field.is_focused());
    assert_eq!(field.value().as_deref(), Some("KICK"));
    assert!(paints(&h, "Granite Kick") && !paints(&h, "Silver Snare"), "the typed value still filters by clip name");

    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Before clips").is_focused(), "Shift+Tab leaves the field");
}

fn harness() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let first = app.engine.session().tracks.first().map(|t| t.id.0).unwrap_or_default();
    app.run("track.group", json!({"name": "Rhythm", "tracks": [first]})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
    h.run_steps(3);
    h
}

#[test]
fn tracks_list_rows_are_named_and_report_their_selection() {
    let mut h = harness();
    let tracks: Vec<(u64, String)> = h.state().engine.session().tracks.iter().map(|t| (t.id.0, t.name.clone())).collect();
    assert!(tracks.len() >= 2);
    for (_, name) in &tracks {
        assert_eq!(h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled(), Some(Toggled::False), "{name}");
    }
    let (id, name) = &tracks[1];
    h.get_by_role_and_label(Role::Button, name).click();
    h.run_steps(2);
    assert_eq!(h.state().engine.session().edit.selected_tracks.iter().map(|t| t.0).collect::<Vec<_>>(), vec![*id]);
    assert_eq!(h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled(), Some(Toggled::True));
}

#[test]
fn groups_list_rows_are_named_and_report_whether_the_group_is_active() {
    let mut h = harness();
    h.get_by_label("<ALL>");
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Rhythm").accesskit_node().toggled(), Some(Toggled::True));
    h.get_by_role_and_label(Role::CheckBox, "Rhythm").click();
    h.run_steps(2);
    assert!(h.state().engine.session().groups.iter().all(|g| !g.active));
    assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Rhythm").accesskit_node().toggled(), Some(Toggled::False));
}
