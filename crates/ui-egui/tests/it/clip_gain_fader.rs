use egui::accesskit::Role;
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::{Value, json};
use soundcraft_model::{Clip, ClipContent, ClipId, FileFormat, Source, SourceId, TrackId};
use soundcraft_ui_egui::{ControlRequest, Services, SoundApp, edit_window, widgets};
use std::sync::mpsc::{Receiver, Sender, channel};

fn frame(ctx: &egui::Context, app: &mut SoundApp, events: Vec<Event>) {
    frame_with_modifiers(ctx, app, events, Default::default());
}

fn frame_with_modifiers(ctx: &egui::Context, app: &mut SoundApp, mut events: Vec<Event>, modifiers: egui::Modifiers) -> (bool, Option<Pos2>) {
    events.insert(0, Event::ModifiersChanged(modifiers));
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
    let mut pointer = (false, None);
    ctx.run_ui(raw, |ui| {
        let click = ui.input(|i| (i.pointer.primary_clicked(), i.pointer.interact_pos()));
        if click.0 {
            pointer = click;
        }
        app.logic(ui.ctx());
        app.ui(ui);
    })
    .textures_delta
    .clear();
    pointer
}
fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Default::default() }
}

/// Issue #1375: a clip at 0 dB in a new session has its clip gain fader without any setup, so a
/// chunk of a split take can be set straight away; View > Clip > Clip Gain Info still hides it.
#[test]
fn a_new_session_has_the_clip_gain_fader_on_a_clip_without_gain() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![]);
    let kick = app.engine.session().track_by_name("Kick").unwrap().clone();
    let clip = kick.clips()[0].clone();
    assert!(clip.gain_db.abs() <= 0.01);
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let tl = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let row = app.edit_layout.rows.iter().find(|(id, _)| *id == kick.id.0).unwrap().1;
    let lane = Rect::from_min_max(pos2(tl.min.x, row[1]), pos2(tl.max.x, row[1] + kick.height.points()));
    let at = edit_window::clip_gain_icon(app.engine.session(), tl, lane, &clip).expect("no clip gain fader on a new session's clip").center();
    frame(&ctx, &mut app, vec![Event::PointerMoved(at)]);
    frame(&ctx, &mut app, vec![button(at, true)]);
    for dy in [3.0, 6.0, 10.0, 40.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at - vec2(0.0, dy))]);
    }
    frame(&ctx, &mut app, vec![button(at - vec2(0.0, 40.0), false)]);
    assert!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db > 0.01, "dragging the fader up left the clip gain at 0 dB");

    app.engine.execute("edit.undo", &json!({})).unwrap();
    app.engine.execute("view.clip_gain_info", &json!({"value": false})).unwrap();
    // The live clip, back at 0 dB after the undo, not the copy taken before the drag.
    let s = app.engine.session();
    let live = s.find_clip(clip.id).unwrap().1;
    assert!(live.gain_db.abs() <= 0.01, "undo left the clip gain at {}", live.gain_db);
    assert!(edit_window::clip_gain_icon(s, tl, lane, live).is_none(), "Clip Gain Info off still shows the fader");
}

fn alt_click(ctx: &egui::Context, app: &mut SoundApp, at: Pos2) {
    let modifiers = egui::Modifiers { alt: true, ..Default::default() };
    frame_with_modifiers(ctx, app, vec![Event::PointerMoved(at)], modifiers);
    for pressed in [true, false] {
        let event = Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers };
        frame_with_modifiers(ctx, app, vec![event], modifiers);
    }
    frame_with_modifiers(ctx, app, vec![], egui::Modifiers::NONE);
}

#[test]
fn alt_click_resets_only_the_icon_clip_in_one_undo_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.execute("view.clip_gain_info", &json!({"value": true})).unwrap();
    let s = app.engine.session();
    let kick = s.track_by_name("Kick").unwrap().clone();
    let clip = kick.clips()[0].clone();
    let other = s.track_by_name("Snare").unwrap().clips()[0].id;
    let neighbor = kick.clips()[1].id;
    app.engine.execute("clip.gain", &json!({"clips": [clip.id.0], "db": -6.0})).unwrap();
    app.engine.execute("clip.gain", &json!({"clips": [other.0], "db": -12.0})).unwrap();
    app.engine.execute("clip.gain", &json!({"clips": [neighbor.0], "db": -3.0})).unwrap();
    app.engine.execute("clip.gain_point", &json!({"clip": clip.id.0, "at": clip.start + 5000, "db": -9.0})).unwrap();
    app.engine.execute("edit.select", &json!({"clips": [other.0]})).unwrap();

    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![]);
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let tl = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let row = app.edit_layout.rows.iter().find(|(id, _)| *id == kick.id.0).unwrap().1;
    let lane = Rect::from_min_max(pos2(tl.min.x, row[1]), pos2(tl.max.x, row[1] + kick.height.points()));
    let s = app.engine.session();
    let live = s.find_clip(clip.id).unwrap().1;
    let at = edit_window::clip_gain_icon(s, tl, lane, live).unwrap().center();
    let env = live.gain_env.clone();
    let edit = s.edit.clone();
    alt_click(&ctx, &mut app, at);
    let s = app.engine.session();
    assert_eq!(s.find_clip(clip.id).unwrap().1.gain_db, 0.0);
    assert_eq!(s.find_clip(clip.id).unwrap().1.gain_env, env);
    assert_eq!(s.find_clip(other).unwrap().1.gain_db, -12.0);
    assert_eq!(s.find_clip(neighbor).unwrap().1.gain_db, -3.0);
    assert_eq!(s.edit.selected_clips, edit.selected_clips);
    assert_eq!(s.edit.selected_tracks, edit.selected_tracks);
    assert_eq!(s.edit.selection, edit.selection);

    // An already-unity icon does not add an undo entry.
    alt_click(&ctx, &mut app, at);
    app.engine.execute("edit.undo", &json!({})).unwrap();
    let s = app.engine.session();
    assert_eq!(s.find_clip(clip.id).unwrap().1.gain_db, -6.0);
    assert_eq!(s.find_clip(clip.id).unwrap().1.gain_env, env);
    assert_eq!(s.find_clip(other).unwrap().1.gain_db, -12.0);
    assert_eq!(s.find_clip(neighbor).unwrap().1.gain_db, -3.0);

    // An Alt-drag still opens the temporary fader and follows the pointer.
    let modifiers = egui::Modifiers { alt: true, ..Default::default() };
    let event = Event::PointerButton { pos: at, button: PointerButton::Primary, pressed: true, modifiers };
    frame_with_modifiers(&ctx, &mut app, vec![event], modifiers);
    for dy in [3.0, 6.0, 20.0] {
        frame_with_modifiers(&ctx, &mut app, vec![Event::PointerMoved(at - vec2(0.0, dy))], modifiers);
    }
    assert!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db > -6.0);
    let event = Event::PointerButton { pos: at - vec2(0.0, 20.0), button: PointerButton::Primary, pressed: false, modifiers };
    frame_with_modifiers(&ctx, &mut app, vec![event], modifiers);
    frame_with_modifiers(&ctx, &mut app, vec![], egui::Modifiers::NONE);
    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db, -6.0);
}

#[test]
fn alt_click_must_start_on_the_same_gain_icon_even_when_events_are_queued() {
    for queued in [false, true] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.engine.execute("view.clip_gain_info", &json!({"value": true})).unwrap();
        let kick = app.engine.session().track_by_name("Kick").unwrap().clone();
        let clip = kick.clips()[0].clone();
        app.engine.execute("clip.gain", &json!({"clips": [clip.id.0], "db": -6.0})).unwrap();
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        let [x0, y0, x1, y1] = app.edit_layout.timeline;
        let tl = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
        let row = app.edit_layout.rows.iter().find(|(id, _)| *id == kick.id.0).unwrap().1;
        let lane = Rect::from_min_max(pos2(tl.min.x, row[1]), pos2(tl.max.x, row[1] + kick.height.points()));
        let icon = edit_window::clip_gain_icon(app.engine.session(), tl, lane, &clip).unwrap();
        let inside = icon.center();
        let outside = pos2(icon.max.x + 0.5, inside.y);
        assert!(!icon.contains(outside) && outside.distance(inside) < 6.0);
        let modifiers = egui::Modifiers { alt: true, ..Default::default() };
        let button_at = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers };
        frame_with_modifiers(&ctx, &mut app, vec![Event::PointerMoved(outside)], modifiers);
        let crossing = if queued {
            let first = frame_with_modifiers(
                &ctx,
                &mut app,
                vec![button_at(outside, true), Event::PointerMoved(inside), button_at(inside, false)],
                modifiers,
            );
            assert!(!first.0);
            frame_with_modifiers(&ctx, &mut app, vec![], modifiers)
        } else {
            frame_with_modifiers(&ctx, &mut app, vec![button_at(outside, true)], modifiers);
            frame_with_modifiers(&ctx, &mut app, vec![Event::PointerMoved(inside)], modifiers);
            frame_with_modifiers(&ctx, &mut app, vec![button_at(inside, false)], modifiers)
        };
        assert!(crossing.0, "the crossing must still qualify as a click");
        assert_eq!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db, -6.0);

        // The same event route with both endpoints inside still resets.
        if queued {
            // A later move inside must not turn an outside release into a reset.
            let first = frame_with_modifiers(
                &ctx,
                &mut app,
                vec![button_at(outside, true), button_at(outside, false), Event::PointerMoved(inside)],
                modifiers,
            );
            assert!(!first.0);
            let outside_release = frame_with_modifiers(&ctx, &mut app, vec![], modifiers);
            assert!(outside_release.0);
            assert_eq!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db, -6.0);
            // A later move outside must not hide the valid release.
            let first = frame_with_modifiers(
                &ctx,
                &mut app,
                vec![button_at(inside, true), button_at(inside, false), Event::PointerMoved(outside)],
                modifiers,
            );
            assert!(!first.0);
            let inside_release = frame_with_modifiers(&ctx, &mut app, vec![], modifiers);
            assert!(inside_release.0);
            assert_eq!(inside_release.1, Some(outside));
        } else {
            alt_click(&ctx, &mut app, inside);
        }
        assert_eq!(app.engine.session().find_clip(clip.id).unwrap().1.gain_db, 0.0);
    }
}

#[test]
fn gain_reset_uses_the_modifiers_at_release_whatever_comes_later_in_that_frame() {
    use egui::Modifiers;

    for (release_modifiers, later, expected_gain, gain_after_undo) in [
        (Modifiers::ALT, Event::ModifiersChanged(Modifiers::NONE), 0.0, -6.0),
        (Modifiers::NONE, Event::ModifiersChanged(Modifiers::ALT), -6.0, 3.0),
        // A finger was lifted.
        (Modifiers::ALT, Event::PointerGone, 0.0, -6.0),
    ] {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.engine.execute("view.clip_gain_info", &json!({"value": true})).unwrap();
        let kick = app.engine.session().track_by_name("Kick").unwrap().clone();
        let clip = kick.clips()[0].id;
        let neighbor = kick.clips()[1].id;
        for (id, db) in [(neighbor, -3.0), (clip, 3.0), (clip, -6.0)] {
            app.engine.execute("clip.gain", &json!({"clips": [id.0], "db": db})).unwrap();
        }
        let ctx = egui::Context::default();
        soundcraft_ui_egui::framework::install_headless(&ctx);
        frame(&ctx, &mut app, vec![]);
        frame(&ctx, &mut app, vec![]);
        let [x0, y0, x1, y1] = app.edit_layout.timeline;
        let tl = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
        let row = app.edit_layout.rows.iter().find(|(id, _)| *id == kick.id.0).unwrap().1;
        let lane = Rect::from_min_max(pos2(tl.min.x, row[1]), pos2(tl.max.x, row[1] + kick.height.points()));
        let session = app.engine.session();
        let at = edit_window::clip_gain_icon(session, tl, lane, session.find_clip(clip).unwrap().1).unwrap().center();
        let button_at = |pressed| Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: release_modifiers };
        frame_with_modifiers(&ctx, &mut app, vec![Event::PointerMoved(at)], release_modifiers);
        frame_with_modifiers(&ctx, &mut app, vec![button_at(true)], release_modifiers);
        let click = frame_with_modifiers(&ctx, &mut app, vec![button_at(false), later], release_modifiers);
        assert!(click.0, "what comes later must not cancel the primary click");
        let gain = |app: &SoundApp, id| app.engine.session().find_clip(id).unwrap().1.gain_db;
        assert_eq!(gain(&app, clip), expected_gain);
        assert_eq!(gain(&app, neighbor), -3.0);
        app.engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(gain(&app, clip), gain_after_undo);
        assert_eq!(gain(&app, neighbor), -3.0);
    }
}

#[test]
fn the_clip_gain_icon_drags_with_the_pointer_in_one_undo_step() {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.engine.execute("view.clip_gain_info", &json!({"value": true})).unwrap();
    let ctx = egui::Context::default();
    soundcraft_ui_egui::framework::install_headless(&ctx);
    frame(&ctx, &mut app, vec![]);
    frame(&ctx, &mut app, vec![]);
    let s = app.engine.session().clone();
    let kick = s.track_by_name("Kick").unwrap();
    let clip = kick.clips()[0].clone();
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let tl = Rect::from_min_max(pos2(x0, y0), pos2(x1, y1));
    let row = app.edit_layout.rows.iter().find(|(id, _)| *id == kick.id.0).unwrap().1;
    let lane = Rect::from_min_max(pos2(tl.min.x, row[1]), pos2(tl.max.x, row[1] + kick.height.points()));
    let at = edit_window::clip_gain_icon(&s, tl, lane, &clip).unwrap().center();
    let gain = |app: &SoundApp| app.engine.session().find_clip(clip.id).unwrap().1.gain_db;
    let up = |dy: f32| widgets::clip_gain_from_pos(widgets::clip_gain_to_pos(0.0) + dy / edit_window::CLIP_FADER_TRAVEL);

    frame(&ctx, &mut app, vec![Event::PointerMoved(at)]);
    frame(&ctx, &mut app, vec![button(at, true)]);
    for dy in [3.0, 6.0, 10.0, 40.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at - vec2(0.0, dy))]);
    }
    assert!((gain(&app) - up(40.0)).abs() < 0.01, "{} vs {}", gain(&app), up(40.0));
    // Past the top end and back: the fader waits at +36 dB until the pointer returns.
    for dy in [300.0, 120.0, 20.0] {
        frame(&ctx, &mut app, vec![Event::PointerMoved(at - vec2(0.0, dy))]);
    }
    assert!((gain(&app) - up(20.0)).abs() < 0.01, "{} vs {}", gain(&app), up(20.0));
    frame(&ctx, &mut app, vec![button(at - vec2(0.0, 20.0), false)]);
    frame(&ctx, &mut app, vec![]);

    app.engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(gain(&app), 0.0);
}

const GAIN_LABEL: &str = "Clip Gain (dB)";
const ADJUST: &str = "Adjust Clip Gain...";

fn narrow_and_wide() -> (Harness<'static, SoundApp>, [ClipId; 2], Sender<ControlRequest>) {
    let mut engine = soundcraft_engine::Engine::default();
    let track = TrackId(engine.execute("track.new", &json!({"name": "Gain witness"})).unwrap()["tracks"][0].as_u64().unwrap());
    let session = engine.session_mut();
    let source = SourceId(7);
    session.sources.push(Source {
        id: source,
        name: "synthetic".into(),
        path: "synthetic.wav".into(),
        channels: 1,
        frames: 160_000,
        sample_rate: 48_000,
        format: FileFormat::Wav,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: false,
    });
    let ids = [session.new_clip_id(), session.new_clip_id()];
    let playlist = session.track_mut(track).and_then(|t| t.playlist_mut()).unwrap();
    playlist.clips.extend([Clip::audio(ids[0], "Narrow", source, 0, 48_000, 18_800), Clip::audio(ids[1], "Wide", source, 0, 112_000, 20_000)]);
    engine.execute("view.zoom_set", &json!({"samples_per_px": 400.0})).unwrap();
    engine.execute("view.clip_gain_info", &json!({"value": true})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    let (tx, rx) = channel();
    let app = SoundApp::new(engine, None, Services::default()).with_control(rx);
    let h = gain_harness(app);
    let (tl, lane) = timeline_lane(h.state());
    let session = h.state().engine.session();
    let [narrow, wide] = ids.map(|id| clip(&h, id));
    assert_eq!((narrow.start, wide.start), (48_000, 112_000));
    assert!(narrow.end() < wide.start);
    for clip in [narrow, wide] {
        assert_eq!(clip.content, ClipContent::Audio { source, offset: 0 });
    }
    assert!(edit_window::clip_gain_icon(session, tl, lane, narrow).is_none());
    assert!(edit_window::clip_gain_icon(session, tl, lane, wide).is_some());
    (h, ids, tx)
}

fn gain_harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h
}

fn clip<'a>(h: &'a Harness<'_, SoundApp>, id: ClipId) -> &'a Clip {
    h.state().engine.session().find_clip(id).unwrap().1
}

fn timeline_lane(app: &SoundApp) -> (Rect, Rect) {
    let [x0, y0, x1, y1] = app.edit_layout.timeline;
    let (_, row) = app.edit_layout.rows[0];
    let track = &app.engine.session().tracks[0];
    (Rect::from_min_max(pos2(x0, y0), pos2(x1, y1)), Rect::from_min_size(pos2(x0, row[1]), vec2(x1 - x0, track.height.points())))
}

fn key(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press(key);
    h.run_steps(3);
}

fn gain_value(h: &Harness<'_, SoundApp>) -> f64 {
    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).accesskit_node().numeric_value().unwrap()
}

fn invoke_from_search(h: &mut Harness<'_, SoundApp>) {
    h.state_mut().run("window.search", json!({})).unwrap();
    h.run_steps(3);
    h.event(Event::Text(ADJUST.into()));
    h.run_steps(2);
    key(h, Key::Enter);
}

fn open_with_search(h: &mut Harness<'_, SoundApp>) {
    invoke_from_search(h);
    assert_eq!(h.state().dialogs.open_name(), Some("clip_gain"));
}

#[test]
fn a_narrow_clip_gain_is_named_and_adjustable_from_the_keyboard_in_one_undo_step() {
    let (mut h, [narrow, wide], _control) = narrow_and_wide();
    let path = "Clip > Clip Gain > Adjust Clip Gain...";
    let aliases = soundcraft_ui_egui::menus::ui_aliases();
    let command = soundcraft_ui_egui::menus::command_for_path(path, &aliases);
    assert!(!soundcraft_ui_egui::menus::item_state(h.state(), path, command.as_deref()).0);
    h.state_mut().run("edit.select", json!({"clips": [narrow.0, wide.0]})).unwrap();
    assert!(!soundcraft_ui_egui::menus::item_state(h.state(), path, command.as_deref()).0);
    h.state_mut().run("edit.select", json!({"clips": [narrow.0]})).unwrap();
    assert!(soundcraft_ui_egui::menus::item_state(h.state(), path, command.as_deref()).0);
    open_with_search(&mut h);
    let dialog = h.get_by_role_and_label(Role::Dialog, "Clip Gain");
    assert!(dialog.get_by_role_and_label(Role::Slider, GAIN_LABEL).is_focused());
    assert_eq!(gain_value(&h), 0.0);
    key(&mut h, Key::ArrowRight);
    key(&mut h, Key::ArrowRight);
    let db = gain_value(&h);
    assert!(db > 0.0);
    assert_eq!(clip(&h, narrow).gain_db, 0.0, "gain stays pending until Apply");
    for _ in 0..6 {
        if h.get_by_role_and_label(Role::Button, "Apply").is_focused() {
            break;
        }
        key(&mut h, Key::Tab);
    }
    assert!(h.get_by_role_and_label(Role::Button, "Apply").is_focused(), "Tab reaches Apply");
    key(&mut h, Key::Enter);
    assert!(h.state().dialogs.open_name().is_none());
    assert_eq!(clip(&h, narrow).gain_db, db as f32);
    assert_eq!(clip(&h, wide).gain_db, 0.0);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(clip(&h, narrow).gain_db, 0.0);

    open_with_search(&mut h);
    key(&mut h, Key::ArrowLeft);
    assert!(gain_value(&h) < 0.0);
    key(&mut h, Key::Escape);
    assert!(h.state().dialogs.open_name().is_none());
    assert_eq!(clip(&h, narrow).gain_db, 0.0, "Escape drops the pending value");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(soundcraft_ui_egui::framework::session_view_id(true)));
}

#[test]
fn the_clip_gain_slider_uses_the_translated_name_and_keeps_its_db_unit() {
    use soundcraft_ui_egui::localization::Language;

    let cases = [(Language::PortugueseBrazil, "Ganho do clipe"), (Language::SimplifiedChinese, "片段增益")];
    for (language, label) in cases {
        let (mut h, [narrow, _], _control) = narrow_and_wide();
        if language == Language::SimplifiedChinese {
            // Keep the app's initialized fonts and use its bundled Han face when the test host has none.
            let mut fonts = h.ctx.fonts(|fonts| fonts.definitions().clone());
            let name = "clip-gain-test-han";
            let han = egui::FontData::from_static(include_bytes!("../../../../assets/fonts/NotoSansSC-SoundCraftSubset.ttf"));
            fonts.font_data.insert(name.into(), han.into());
            for chain in fonts.families.values_mut() {
                chain.push(name.into());
            }
            h.ctx.set_fonts(fonts);
        }
        h.state_mut().ui.language = language;
        h.state_mut().run("edit.select", json!({"clips": [narrow.0]})).unwrap();
        soundcraft_ui_egui::menus::invoke_menu(h.state_mut(), "ui.clip_gain_dialog", "Clip > Clip Gain > Adjust Clip Gain...");
        h.run_steps(3);
        let dialog = h.get_by_role_and_label(Role::Dialog, label);
        let slider_label = format!("{label} (dB)");
        let slider = dialog.get_by_role_and_label(Role::Slider, &slider_label);
        assert_eq!(slider.accesskit_node().numeric_value(), Some(0.0));
    }
}

#[test]
fn clip_gain_search_reports_why_no_dialog_opened_for_an_invalid_selection() {
    let (mut h, [narrow, wide], _control) = narrow_and_wide();
    for clips in [vec![], vec![narrow.0, wide.0]] {
        h.state_mut().run("edit.select", json!({"clips": clips})).unwrap();
        h.state_mut().ui.status.clear();
        invoke_from_search(&mut h);
        assert!(!h.state().ui.show_search, "the requested result ran");
        assert!(h.state().dialogs.open_name().is_none());
        let message = "Select an audio clip.";
        assert_eq!(h.state().ui.status, message);
        assert!(h.output().shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Text(text) => text.galley.text().contains(message),
            _ => false,
        }));
    }
}

#[test]
fn clip_gain_menu_invoke_refuses_invalid_selection_and_opens_for_one_audio_clip() {
    use soundcraft_ui_egui::localization::Language;

    let (mut h, [narrow, wide], control) = narrow_and_wide();
    h.state_mut().ui.language = Language::PortugueseBrazil;
    let invoke = |h: &mut Harness<'_, SoundApp>| {
        let (request, reply) = ControlRequest::new("ui.menu.invoke", json!({"id": "ui.clip_gain_dialog"}));
        control.send(request).unwrap();
        h.run_steps(3);
        reply.try_recv().unwrap()
    };
    for clips in [vec![], vec![narrow.0, wide.0]] {
        h.state_mut().run("edit.select", json!({"clips": clips})).unwrap();
        h.state_mut().ui.status.clear();
        let message = "Selecione um clipe de áudio.";
        assert_eq!(invoke(&mut h), json!({"ok": false, "error": message}));
        assert_eq!(h.state().ui.status, message);
        assert!(h.state().dialogs.open_name().is_none());
    }
    h.state_mut().run("edit.select", json!({"clips": [narrow.0]})).unwrap();
    assert_eq!(invoke(&mut h), json!({"ok": true, "result": {"invoked": "ui.clip_gain_dialog", "dialog": "clip_gain"}}));
}

#[test]
fn the_narrow_clip_context_menu_adjusts_its_clip_even_with_a_wide_neighbor_selected() {
    let (mut h, [narrow, wide], _control) = narrow_and_wide();
    h.state_mut().run("edit.select", json!({"clips": [wide.0]})).unwrap();
    let (tl, lane) = timeline_lane(h.state());
    let x = edit_window::x_of(h.state().engine.session(), tl, clip(&h, narrow).start + 9_400);
    let at = pos2(x, lane.center().y);
    h.hover_at(at);
    h.step();
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE });
    }
    h.run_steps(5);
    assert!(h.query_by_label("Render Clip Gain").is_some());
    h.get_by_label(ADJUST).click();
    h.run_steps(5);
    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).set_value_accesskit(-6.0);
    h.run_steps(2);
    let db = gain_value(&h);
    assert!(db < 0.0, "the slider accepts an accessibility SetValue action");
    h.get_by_role_and_label(Role::Button, "Apply").click();
    h.run_steps(3);
    assert_eq!(clip(&h, narrow).gain_db, db as f32);
    assert_eq!(clip(&h, wide).gain_db, 0.0);
    assert_eq!(h.state().engine.session().edit.selected_clips, [wide]);
    assert_eq!((clip(&h, narrow).start, clip(&h, narrow).length), (48_000, 18_800));
}

fn queue_gain_through_control(tx: &Sender<ControlRequest>, id: ClipId, db: f64) -> Receiver<Value> {
    let (request, reply) = ControlRequest::new("engine.execute", json!({"command": "clip.gain", "params": {"clips": [id.0], "db": db}}));
    tx.send(request).unwrap();
    reply
}

fn set_gain_through_control(h: &mut Harness<'_, SoundApp>, tx: &Sender<ControlRequest>, id: ClipId, db: f64) {
    let reply = queue_gain_through_control(tx, id, db);
    h.run_steps(3);
    let response = reply.try_recv().unwrap();
    assert_eq!(response["ok"], true, "{response}");
}

#[test]
fn external_clip_gain_announces_once_only_when_the_slider_is_unfocused_and_untouched() {
    let (mut h, [narrow, _], control) = narrow_and_wide();
    let announcements = |ctx: &egui::Context| {
        craft_ui::runtime::frame::take_output(ctx).announcements.into_iter().filter(|text| text.starts_with("Clip Gain:")).collect::<Vec<_>>()
    };
    h.state_mut().run("edit.select", json!({"clips": [narrow.0]})).unwrap();
    open_with_search(&mut h);
    assert!(h.get_by_role_and_label(Role::Slider, GAIN_LABEL).is_focused());
    assert!(announcements(&h.ctx).is_empty(), "opening sets a baseline without announcing it");

    set_gain_through_control(&mut h, &control, narrow, -3.0);
    assert_eq!(gain_value(&h), -3.0);
    assert!(announcements(&h.ctx).is_empty(), "the focused slider exposes its own change");

    h.get_by_role_and_label(Role::Button, "Cancel").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Cancel").is_focused());
    assert!(announcements(&h.ctx).is_empty(), "leaving the slider does not announce its last value");

    let reply = queue_gain_through_control(&control, narrow, -6.0);
    // Read the transient status on the response frame, before another harness step can expire it.
    h.step();
    let response = reply.try_recv().unwrap();
    assert_eq!(response["ok"], true, "{response}");
    assert_eq!(gain_value(&h), -6.0);
    let message = "Clip Gain: -6 dB";
    assert_eq!(announcements(&h.ctx), [message]);
    let status = h.get_by_role_and_label(Role::Status, message);
    assert_eq!(status.accesskit_node().data().live(), Some(egui::accesskit::Live::Polite));
    assert!(h.get_by_role_and_label(Role::Button, "Cancel").is_focused());
    h.run_steps(3);
    assert!(announcements(&h.ctx).is_empty(), "idle frames do not repeat an announcement");
    assert!(h.query_by_role_and_label(Role::Status, message).is_none(), "the transient status expires while idle");

    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).set_value_accesskit(-9.0);
    h.run_steps(2);
    h.get_by_role_and_label(Role::Button, "Cancel").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Cancel").is_focused());
    set_gain_through_control(&mut h, &control, narrow, -12.0);
    assert_eq!(gain_value(&h), -9.0);
    assert!(announcements(&h.ctx).is_empty(), "the external value is hidden by the local draft");

    h.get_by_role_and_label(Role::Button, "Cancel").click();
    h.run_steps(3);
    assert!(h.state().dialogs.open_name().is_none());
    assert_eq!(clip(&h, narrow).gain_db, -12.0);
    assert!(announcements(&h.ctx).is_empty(), "cancelling does not announce a gain adjustment");
}

#[test]
fn the_clip_gain_dialog_follows_live_gain_until_edited_and_can_restore_its_opening_value() {
    let (mut h, [narrow, wide], control) = narrow_and_wide();
    h.state_mut().run("edit.select", json!({"clips": [narrow.0]})).unwrap();
    open_with_search(&mut h);
    let opening_db = gain_value(&h);

    set_gain_through_control(&mut h, &control, narrow, -6.0);
    assert_eq!(gain_value(&h), -6.0);
    assert!(h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled());

    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).set_value_accesskit(-3.0);
    h.run_steps(2);
    assert!(!h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled());

    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).set_value_accesskit(-6.0);
    h.run_steps(2);
    let history = h.state().engine.undo_history();
    let apply = h.get_by_role_and_label(Role::Button, "Apply");
    assert!(apply.accesskit_node().is_disabled(), "a pending value equal to the live gain is a no-op");
    apply.click();
    h.run_steps(3);
    assert_eq!(h.state().engine.undo_history(), history);
    assert_eq!(h.state().dialogs.open_name(), Some("clip_gain"));

    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).set_value_accesskit(opening_db);
    h.run_steps(2);
    let apply = h.get_by_role_and_label(Role::Button, "Apply");
    assert!(!apply.accesskit_node().is_disabled());
    assert_eq!(clip(&h, narrow).gain_db, -6.0, "the explicit reset stays pending until Apply");
    apply.click();
    h.run_steps(3);
    assert!(h.state().dialogs.open_name().is_none());
    assert_eq!(clip(&h, narrow).gain_db, opening_db as f32);
    assert_eq!(clip(&h, wide).gain_db, 0.0);
    assert_eq!(h.state().engine.undo_history().len(), history.len() + 1);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(clip(&h, narrow).gain_db, -6.0);
    assert_eq!(h.state().engine.undo_history(), history);
}

#[test]
fn undo_discards_a_pending_clip_gain_edit() {
    let (mut h, [narrow, wide], _control) = narrow_and_wide();
    h.state_mut().run("edit.select", json!({"clips": [narrow.0]})).unwrap();
    h.state_mut().run("clip.gain", json!({"clips": [narrow.0], "db": -6.0})).unwrap();
    open_with_search(&mut h);
    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).set_value_accesskit(-3.0);
    h.run_steps(2);
    assert!(!h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled());

    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(3);
    assert!(h.state().dialogs.open_name().is_none());
    assert_eq!(clip(&h, narrow).gain_db, 0.0);
    assert_eq!(clip(&h, wide).gain_db, 0.0);
}

#[test]
fn replacing_the_session_discards_a_pending_clip_gain_edit_for_a_reused_id() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let mut h = gain_harness(app);
    let target = h.state().engine.session().track_by_name("Kick").unwrap().clips()[0].id;
    let original_db = clip(&h, target).gain_db;

    h.state_mut().run("edit.select", json!({"clips": [target.0]})).unwrap();
    open_with_search(&mut h);
    h.get_by_role_and_label(Role::Slider, GAIN_LABEL).set_value_accesskit(-6.0);
    h.run_steps(2);
    assert_eq!(gain_value(&h), -6.0);
    assert_eq!(clip(&h, target).gain_db, original_db);
    assert!(!h.get_by_role_and_label(Role::Button, "Apply").accesskit_node().is_disabled());

    h.state_mut().run("session.new", json!({"template": "demo", "name": "Replacement"})).unwrap();
    assert_eq!(h.state().engine.session().name, "Replacement");
    assert_eq!(clip(&h, target).gain_db, original_db, "the new session reuses the old clip id");
    assert!(h.state().dialogs.open_name().is_none());
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Slider, GAIN_LABEL).is_none());
    assert!(h.state().engine.undo_history().is_empty());
}

#[test]
fn cancelling_an_untouched_clip_gain_dialog_preserves_an_external_edit() {
    let (mut h, [narrow, wide], control) = narrow_and_wide();
    h.state_mut().run("edit.select", json!({"clips": [narrow.0]})).unwrap();
    open_with_search(&mut h);

    set_gain_through_control(&mut h, &control, narrow, -12.0);
    let history = h.state().engine.undo_history();
    assert_eq!(gain_value(&h), -12.0);
    let apply = h.get_by_role_and_label(Role::Button, "Apply");
    assert!(apply.accesskit_node().is_disabled(), "an untouched dialog cannot overwrite live gain");
    apply.click();
    h.run_steps(3);
    assert_eq!(h.state().dialogs.open_name(), Some("clip_gain"));
    key(&mut h, Key::Escape);

    assert!(h.state().dialogs.open_name().is_none());
    assert_eq!(clip(&h, narrow).gain_db, -12.0);
    assert_eq!(clip(&h, wide).gain_db, 0.0);
    assert_eq!(h.state().engine.undo_history(), history);
}

fn drag(h: &mut Harness<'_, SoundApp>, at: Pos2, to: Pos2) {
    h.hover_at(at);
    h.step();
    h.event(button(at, true));
    h.step();
    // The first motion starts the gesture. While still held, the second updates its destination.
    h.hover_at(at.lerp(to, 2.0 / 3.0));
    h.step();
    h.hover_at(to);
    h.step();
    h.event(button(to, false));
    h.run_steps(2);
}

#[test]
fn narrow_clip_trim_fade_and_grab_keep_their_timeline_hit_targets() {
    let (mut h, [narrow, wide], _control) = narrow_and_wide();
    let (tl, lane) = timeline_lane(h.state());
    let start = edit_window::x_of(h.state().engine.session(), tl, clip(&h, narrow).start);
    let end = edit_window::x_of(h.state().engine.session(), tl, clip(&h, narrow).end());
    let cases = [
        ("trim", pos2(end - 2.0, lane.center().y), vec2(-12.0, 0.0)),
        ("smart", pos2(start + 5.0, lane.top() + 3.0), vec2(12.0, 0.0)),
        ("grabber", pos2((start + end) * 0.5, lane.center().y), vec2(12.0, 0.0)),
    ];
    for (tool, at, delta) in cases {
        h.state_mut().run("edit.tool", json!({"tool": tool})).unwrap();
        let before = clip(&h, narrow).clone();
        let neighbor = clip(&h, wide).clone();
        let history = h.state().engine.undo_history();
        let to = at + delta;
        let session = h.state().engine.session();
        let from_sample = edit_window::sample_at(session, tl, at.x);
        let to_sample = edit_window::sample_at(session, tl, to.x);
        drag(&mut h, at, to);
        let target = clip(&h, narrow);
        match tool {
            "trim" => {
                assert_eq!(target.start, before.start);
                assert_eq!(target.end(), to_sample);
            }
            "smart" => {
                assert_eq!(target.range(), before.range());
                assert_eq!(target.fade_in.len, to_sample - before.start);
            }
            "grabber" => {
                assert_eq!(target.start, before.start + to_sample - from_sample);
                assert_eq!(target.length, before.length);
            }
            _ => unreachable!(),
        }
        assert_eq!(target.gain_db, before.gain_db);
        assert_eq!(clip(&h, wide), &neighbor);
        assert!(h.state().dialogs.open_name().is_none());
        assert_eq!(h.state().engine.undo_history().len(), history.len() + 1);
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(h.state().engine.undo_history(), history);
        assert_eq!(clip(&h, narrow), &before);
        assert_eq!(clip(&h, wide), &neighbor);
    }
}
