//! #2004: the Color Palette's 23 × 3 swatches, worked from the keyboard.

use egui::accesskit::{Live, Role, Toggled};
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use soundcraft_model::{TrackId, palette_color};
use soundcraft_ui_egui::{Services, SoundApp};

fn palette_open_on(track: &str) -> (Harness<'static, SoundApp>, TrackId) {
    palette_open_on_screen(track, vec2(1600.0, 1000.0))
}

fn palette_open_on_screen(track: &str, screen: egui::Vec2) -> (Harness<'static, SoundApp>, TrackId) {
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let id = app.engine.session().tracks.iter().find(|t| t.name == track).map(|t| t.id).unwrap();
    app.engine.session_mut().edit.selected_tracks = vec![id];
    app.ui.show_color_palette = true;
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(screen).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    (h, id)
}

fn press(h: &mut Harness<'_, SoundApp>, key: Key) {
    h.key_press_modifiers(Modifiers::NONE, key);
    h.run_steps(2);
}

fn focused_name(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.query_by(|n| n.is_focused()).and_then(|n| n.accesskit_node().label())
}

#[test]
fn arrow_keys_walk_the_swatches_and_space_colours_the_track() {
    let (mut h, keys) = palette_open_on("Keys");
    h.get_by_role_and_label(Role::Button, "Color 23, row 1").focus();
    h.run_steps(2);
    press(&mut h, Key::ArrowRight);
    assert_eq!(focused_name(&h).as_deref(), Some("Color 23, row 1"), "the focus stops at the end of a row");
    press(&mut h, Key::Home);
    press(&mut h, Key::ArrowRight);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    press(&mut h, Key::ArrowDown);
    assert_eq!(focused_name(&h).as_deref(), Some("Color 2, row 3"), "Home, Right and Down move by swatch and stop at the last row");
    press(&mut h, Key::ArrowUp);
    press(&mut h, Key::Space);
    let chosen = palette_color(1, 1);
    assert_eq!(h.state().engine.session().track(keys).map(|t| t.color), chosen, "Space applies the focused swatch");
    assert_eq!(
        h.get_by_role_and_label(Role::Button, "Color 2, row 2").accesskit_node().toggled(),
        Some(Toggled::True),
        "the track's colour is marked as chosen, not by its colour alone"
    );
    assert_eq!(h.get_by_role_and_label(Role::Button, "Color 3, row 2").accesskit_node().toggled(), Some(Toggled::False));
    assert_eq!(focused_name(&h).as_deref(), Some("Color 2, row 2"), "the focus stays on the swatch");
}

#[test]
fn in_a_narrow_window_the_last_swatch_scrolls_into_reach() {
    let (mut h, keys) = palette_open_on_screen("Keys", vec2(320.0, 700.0));
    h.get_by_role_and_label(Role::Button, "Color 1, row 1").focus();
    h.run_steps(2);
    press(&mut h, Key::End);
    h.run_steps(4);
    let screen = h.ctx.content_rect();
    let last = h.get_by_role_and_label(Role::Button, "Color 23, row 1").rect();
    assert!(screen.contains_rect(last), "the last swatch {last:?} is on the {screen:?} screen once the keys reach it");
    h.get_by_role_and_label(Role::Button, "Color 23, row 1").click();
    h.run_steps(2);
    assert_eq!(h.state().engine.session().track(keys).map(|t| t.color), palette_color(0, 22), "a click reaches it");
}

#[test]
fn the_current_color_chip_shows_a_track_colour_that_is_no_swatch() {
    let (mut h, keys) = palette_open_on("Keys");
    if let Some(t) = h.state_mut().engine.session_mut().tracks.iter_mut().find(|t| t.id == keys) {
        t.color = [86, 132, 214];
    }
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Image, "Current color #5684D6").is_some(), "the chip names the track's colour");
}

/// Feed `events` in through the app's raw-input hook, as the window does with its synthetic events.
fn feed(h: &mut Harness<'_, SoundApp>, events: impl IntoIterator<Item = Event>) {
    h.state_mut().synthetic.extend(events);
    for _ in 0..4 {
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    }
}

/// With Shift and no clip selected, a swatch colours the clips the edit selection touches; the chip shows theirs,
/// and announces the change while the focus stays on a swatch.
#[test]
fn with_shift_the_chip_shows_the_clip_under_the_edit_selection() {
    let (mut h, keys) = palette_open_on("Keys");
    let clip = h.state().engine.session().track(keys).and_then(|t| t.clips().first().cloned()).unwrap();
    h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap().color = Some([10, 20, 30]);
    let edit = &mut h.state_mut().engine.session_mut().edit;
    edit.selected_clips.clear();
    edit.selection = clip.range();
    h.get_by_role_and_label(Role::Button, "Color 1, row 1").focus();
    h.run_steps(2);
    feed(&mut h, [Event::ModifiersChanged(Modifiers { shift: true, ..Modifiers::NONE })]);
    let chip = h.get_by_role_and_label(Role::Image, "Current color #0A141E");
    assert_eq!(chip.accesskit_node().live(), Live::Polite, "the chip is a live region");
    assert_eq!(focused_name(&h).as_deref(), Some("Color 1, row 1"), "the focus stayed on the swatch");
}

/// A selected clip that no longer exists is skipped, as `clip.color` skips it, so the chip shows the next one.
#[test]
fn with_shift_the_chip_skips_a_selected_clip_that_is_gone() {
    let (mut h, keys) = palette_open_on("Keys");
    let clip = h.state().engine.session().track(keys).and_then(|t| t.clips().first().cloned()).unwrap();
    h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap().color = Some([10, 20, 30]);
    let gone = soundcraft_model::ClipId(u64::MAX);
    assert!(h.state().engine.session().find_clip(gone).is_none(), "no clip has that id");
    h.state_mut().engine.session_mut().edit.selected_clips = vec![gone, clip.id];
    h.run_steps(2);
    feed(&mut h, [Event::ModifiersChanged(Modifiers { shift: true, ..Modifiers::NONE })]);
    assert!(h.query_by_role_and_label(Role::Image, "Current color #0A141E").is_some(), "the chip shows the clip that is still there");
}

/// Shift+Enter and Shift+Space on a focused swatch colour the selected clips, as a Shift click does, and leave the
/// track alone: clips can be coloured from the keyboard.
#[test]
fn shift_enter_and_shift_space_colour_the_selected_clips() {
    let (mut h, keys) = palette_open_on("Keys");
    let clip = h.state().engine.session().track(keys).and_then(|t| t.clips().first().map(|c| c.id)).unwrap();
    h.state_mut().engine.session_mut().edit.selected_clips = vec![clip];
    let track_color = h.state().engine.session().track(keys).map(|t| t.color);
    let clip_color = |h: &Harness<'_, SoundApp>| h.state().engine.session().find_clip(clip).and_then(|(_, c)| c.color);
    for (key, swatch, row, column) in [(Key::Enter, "Color 3, row 1", 0, 2), (Key::Space, "Color 5, row 2", 1, 4)] {
        h.get_by_role_and_label(Role::Button, swatch).focus();
        h.run_steps(2);
        let shift = Modifiers { shift: true, ..Modifiers::NONE };
        h.key_press_modifiers(shift, key);
        h.run_steps(2);
        assert_eq!(clip_color(&h), palette_color(row, column), "Shift+{key:?} gives the selected clip the focused swatch");
        assert_eq!(h.state().engine.session().track(keys).map(|t| t.color), track_color, "and leaves the track's colour alone");
        assert_eq!(focused_name(&h).as_deref(), Some(swatch), "the focus stays on the swatch");
    }
}

/// A swatch tells a screen reader its colour, not only its place, so colour is not the only way to tell swatches apart.
#[test]
fn each_swatch_describes_its_colour() {
    let (h, _) = palette_open_on("Keys");
    for (label, row, column) in [("Color 1, row 1", 0, 0), ("Color 23, row 3", 2, 22)] {
        let [r, g, b] = palette_color(row, column).unwrap();
        let description = h.get_by_role_and_label(Role::Button, label).accesskit_node().description();
        assert_eq!(description.as_deref(), Some(format!("#{r:02X}{g:02X}{b:02X}").as_str()), "{label}");
    }
}
