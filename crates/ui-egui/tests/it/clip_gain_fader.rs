use egui::{Event, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp, edit_window, widgets};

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
fn gain_reset_uses_the_modifiers_at_release_even_when_they_change_later_in_that_frame() {
    use egui::Modifiers;

    for (release_modifiers, later_modifiers, expected_gain, gain_after_undo) in
        [(Modifiers::ALT, Modifiers::NONE, 0.0, -6.0), (Modifiers::NONE, Modifiers::ALT, -6.0, 3.0)]
    {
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
        let click = frame_with_modifiers(&ctx, &mut app, vec![button_at(false), Event::ModifiersChanged(later_modifiers)], release_modifiers);
        assert!(click.0, "the modifier change must not cancel the primary click");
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
