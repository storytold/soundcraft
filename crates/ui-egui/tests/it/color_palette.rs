//! #2004: the Color Palette's 23 × 3 swatches, worked from the keyboard.

use egui::accesskit::{Live, Role, Toggled};
use egui::{Event, Key, Modifiers, PointerButton, vec2};
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};
use soundcraft_model::{TrackId, palette_color};
use soundcraft_time::Range;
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
    for _ in 0..6 {
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    }
}

fn chosen(h: &Harness<'_, SoundApp>, name: &str) -> Option<Toggled> {
    h.get_by_role_and_label(Role::Button, name).accesskit_node().toggled()
}

fn click(h: &mut Harness<'_, SoundApp>, name: &str) {
    h.get_by_role_and_label(Role::Button, name).click();
    h.run_steps(2);
}

/// #1984: Hold keeps the chosen swatch marked when another track is selected; Default and None recolour the track.
#[test]
fn hold_keeps_the_chosen_swatch_and_default_and_none_recolour_the_track() {
    let (mut h, keys) = palette_open_on("Keys");
    let kick = h.state().engine.session().tracks.iter().find(|t| t.name == "Kick").map(|t| t.id).unwrap();
    click(&mut h, "Color 2, row 2");
    click(&mut h, "Hold Color");
    assert_eq!(chosen(&h, "Hold Color"), Some(Toggled::True), "Hold shows itself on");
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![kick];
    h.run_steps(2);
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::True), "held, the swatch stays marked with Kick selected");
    click(&mut h, "Hold Color");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::False), "let go, the mark follows Kick, which has another colour");

    h.state_mut().engine.session_mut().edit.selected_tracks = vec![keys];
    click(&mut h, "None");
    assert_eq!(h.state().engine.session().track(keys).map(|t| t.color), Some([0, 0, 0]), "None makes the track black");
    click(&mut h, "Default");
    let default = h.state().engine.session().track(keys).map(|t| t.color).unwrap_or_default();
    assert!(soundcraft_model::TRACK_COLORS.contains(&default), "Default gives the track an automatic colour, not {default:?}");
}

/// Click the button named `name` with Shift held.
fn shift_click(h: &mut Harness<'_, SoundApp>, name: &str) {
    let shift = Modifiers { shift: true, ..Modifiers::NONE };
    let pos = h.get_by_role_and_label(Role::Button, name).rect().center();
    feed(
        h,
        [
            Event::ModifiersChanged(shift),
            Event::PointerMoved(pos),
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: true, modifiers: shift },
            Event::PointerButton { pos, button: PointerButton::Primary, pressed: false, modifiers: shift },
            Event::ModifiersChanged(Modifiers::NONE),
        ],
    );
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

/// #1984: with Shift, Default takes the selected clip's own colour away; None, which for a clip would be a black,
/// translucent body, is not available yet, so it leaves the clip alone and says so.
#[test]
fn shift_default_clears_a_clip_colour_and_shift_none_leaves_it_and_says_so() {
    let (mut h, keys) = palette_open_on("Keys");
    let clip = h.state().engine.session().track(keys).and_then(|t| t.clips().first().map(|c| c.id)).unwrap();
    h.state_mut().run("clip.color", serde_json::json!({"clips": [clip.0], "color": [10, 20, 30]})).unwrap();
    h.state_mut().engine.session_mut().edit.selected_clips = vec![clip];
    h.state_mut().ui.status.clear();
    h.run_steps(2);
    let own = |h: &Harness<'_, SoundApp>| h.state().engine.session().find_clip(clip).and_then(|(_, c)| c.color);
    shift_click(&mut h, "None");
    assert_eq!(own(&h), Some([10, 20, 30]), "None leaves the clip's colour alone");
    assert!(!h.state().ui.status.is_empty(), "and says it is not available for clips");
    shift_click(&mut h, "Default");
    assert_eq!(own(&h), None, "Default takes the clip's own colour away");
}

/// #1984: a click the engine refuses (no tracks selected) leaves the held swatch as it was.
#[test]
fn hold_keeps_its_swatch_when_a_click_colours_nothing() {
    let (mut h, _) = palette_open_on("Keys");
    click(&mut h, "Hold Color");
    click(&mut h, "Color 2, row 2");
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    h.run_steps(2);
    click(&mut h, "Color 5, row 1");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::True), "the held swatch stays marked");
    assert_eq!(chosen(&h, "Color 5, row 1"), Some(Toggled::False), "the refused one is not marked");
}

/// #1984: with Shift, Hold takes the colour of the clip a click would colour, the swatch Shift marks, not the
/// track's.
#[test]
fn hold_with_shift_takes_the_clip_colour() {
    let (mut h, keys) = palette_open_on("Keys");
    let clip = h.state().engine.session().track(keys).and_then(|t| t.clips().first().map(|c| c.id)).unwrap();
    let (track, own) = (palette_color(1, 1).unwrap(), palette_color(0, 4).unwrap());
    h.state_mut().engine.session_mut().tracks.iter_mut().find(|t| t.id == keys).unwrap().color = track;
    h.state_mut().engine.session_mut().find_clip_mut(clip).unwrap().color = Some(own);
    h.state_mut().engine.session_mut().edit.selected_clips = vec![clip];
    h.run_steps(2);
    shift_click(&mut h, "Hold Color");
    h.run_steps(2);
    assert_eq!(chosen(&h, "Color 5, row 1"), Some(Toggled::True), "the clip's swatch is held");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::False), "not the track's");
}

/// #1984: a Shift click with no clip to colour (none selected, the edit cursor in a gap) changes nothing, says so,
/// and leaves the held swatch as it was.
#[test]
fn shift_clicks_with_no_clips_leave_the_hold_alone() {
    let (mut h, keys) = palette_open_on("Keys");
    click(&mut h, "Hold Color");
    click(&mut h, "Color 2, row 2");
    let end = h.state().engine.session().track(keys).map(|t| t.clips().iter().map(|c| c.start + c.length).max().unwrap_or(0)).unwrap();
    let edit = &mut h.state_mut().engine.session_mut().edit;
    edit.selected_clips.clear();
    edit.selection = Range::new(end + 48_000, end + 48_000);
    h.state_mut().ui.status.clear();
    h.run_steps(2);
    shift_click(&mut h, "Default");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::True), "Default coloured nothing, so the hold stays");
    assert!(!h.state().ui.status.is_empty(), "and the status bar says why");
    shift_click(&mut h, "Color 5, row 1");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::True), "neither did the swatch");
}

fn choose(h: &mut Harness<'_, SoundApp>, combo: &str, option: &str) {
    h.get_by_role_and_label(Role::ComboBox, combo).click();
    h.run_steps(2);
    h.get_by_role_and_label(Role::ListBoxOption, option).click();
    h.run_steps(2);
}

fn clip_colors(h: &Harness<'_, SoundApp>, track: &str) -> Vec<Option<[u8; 3]>> {
    let s = h.state().engine.session();
    s.tracks.iter().filter(|t| t.name == track).flat_map(|t| t.clips().iter().map(|c| c.color)).collect()
}

/// #1985: "Apply to" Clips in Tracks colours every clip on the selected track and nothing else.
#[test]
fn clips_in_tracks_colours_every_clip_on_the_selected_track() {
    let (mut h, _) = palette_open_on("Kick");
    let snare = clip_colors(&h, "Snare");
    choose(&mut h, "Apply to", "Clips in Tracks");
    click(&mut h, "Color 9, row 1");
    let kick = clip_colors(&h, "Kick");
    assert!(kick.len() > 1 && kick.iter().all(|c| *c == palette_color(0, 8)), "every Kick clip takes the swatch: {kick:?}");
    assert_eq!(clip_colors(&h, "Snare"), snare, "clips on other tracks keep theirs");
    assert_eq!(chosen(&h, "Color 9, row 1"), Some(Toggled::True), "the clips' colour is the one marked");
    click(&mut h, "None");
    assert!(clip_colors(&h, "Kick").iter().all(|c| *c == palette_color(0, 8)), "None, not available for clips yet, leaves them alone");
    click(&mut h, "Default");
    assert!(clip_colors(&h, "Kick").iter().all(Option::is_none), "Default takes the clips' own colour away");
}

/// #1985: Clips in Clip List colours the selected clips only, and with none selected colours nothing (not the clip
/// under the edit cursor) and says why.
#[test]
fn clips_in_clip_list_colours_only_selected_clips() {
    let (mut h, _) = palette_open_on("Kick");
    let before = clip_colors(&h, "Kick");
    h.state_mut().engine.session_mut().edit.selected_clips.clear();
    h.state_mut().ui.status.clear();
    choose(&mut h, "Apply to", "Clips in Clip List");
    click(&mut h, "Color 4, row 1");
    assert_eq!(clip_colors(&h, "Kick"), before, "with no clip selected nothing is coloured");
    assert!(!h.state().ui.status.is_empty(), "and the status bar says why");
    let second = h.state().engine.session().track_by_name("Kick").and_then(|t| t.clips().get(1).map(|c| c.id)).unwrap();
    h.state_mut().engine.session_mut().edit.selected_clips = vec![second];
    h.run_steps(2);
    click(&mut h, "Color 4, row 1");
    let after = clip_colors(&h, "Kick");
    assert_eq!(after[1], palette_color(0, 3), "the selected clip takes the swatch");
    assert_eq!(after[0], before[0], "the others keep theirs");
}

/// #1985: "Apply to" Markers colours the memory location picked beside it.
#[test]
fn markers_colours_the_picked_memory_location() {
    let (mut h, _) = palette_open_on("Kick");
    let color_of = |h: &Harness<'_, SoundApp>, name: &str| h.state().engine.session().markers.iter().find(|m| m.name == name).and_then(|m| m.color);
    let intro = color_of(&h, "Intro");
    choose(&mut h, "Apply to", "Markers");
    let verse = h.state().engine.session().markers.iter().find(|m| m.name == "Verse").map(|m| format!("{} Verse", m.number)).unwrap();
    choose(&mut h, "Marker", &verse);
    click(&mut h, "Color 12, row 3");
    assert_eq!(color_of(&h, "Verse"), palette_color(2, 11), "the picked memory location takes the swatch");
    assert_eq!(color_of(&h, "Intro"), intro, "the others keep theirs");
    click(&mut h, "Default");
    assert_eq!(color_of(&h, "Verse"), None, "Default gives it the default marker colour back");
    assert!(
        h.query_by_role_and_label(Role::Image, "Current color: nothing selected").is_none(),
        "the chip shows the default colour Verse is drawn in, not nothing"
    );
}

/// What the palette colours isn't saved with the settings, so an unrelated `ui.set` must not drop it: the next swatch
/// still colours the picked memory location, not the selected tracks.
#[test]
fn target_and_picked_item_survive_an_unrelated_ui_set() {
    let (mut h, kick) = palette_open_on("Kick");
    let track_color = h.state().engine.session().track(kick).map(|t| t.color);
    choose(&mut h, "Apply to", "Markers");
    let verse = h.state().engine.session().markers.iter().find(|m| m.name == "Verse").map(|m| format!("{} Verse", m.number)).unwrap();
    choose(&mut h, "Marker", &verse);
    h.state_mut().run("ui.set", serde_json::json!({"show_transport": true})).unwrap();
    h.run_steps(2);
    click(&mut h, "Color 12, row 3");
    let verse_color = h.state().engine.session().markers.iter().find(|m| m.name == "Verse").and_then(|m| m.color);
    assert_eq!(verse_color, palette_color(2, 11), "the picked memory location still takes the swatch");
    assert_eq!(h.state().engine.session().track(kick).map(|t| t.color), track_color, "and the track keeps its colour");
}

/// #1985: "Apply to" Groups colours the picked group; a group has no automatic colour, so Default is unavailable.
#[test]
fn groups_colours_the_picked_group() {
    let (mut h, kick) = palette_open_on("Kick");
    h.state_mut().run("track.group", serde_json::json!({"name": "Drums", "tracks": [kick.0]})).unwrap();
    h.run_steps(2);
    choose(&mut h, "Apply to", "Groups");
    click(&mut h, "Color 3, row 1");
    let group = h.state().engine.session().groups.iter().find(|g| g.name == "Drums").map(|g| g.color);
    assert_eq!(group, palette_color(0, 2));
    assert!(h.get_by_role_and_label(Role::Button, "Default").accesskit_node().is_disabled(), "Default is shown unavailable for groups");
}

/// #1985: with the palette on Groups, clicking a group in the Groups list makes it the one the palette colours.
#[test]
fn clicking_a_group_retargets_the_palette() {
    let (mut h, kick) = palette_open_on("Kick");
    let snare = h.state().engine.session().track_by_name("Snare").map(|t| t.id).unwrap();
    h.state_mut().run("track.group", serde_json::json!({"name": "Drums", "tracks": [kick.0]})).unwrap();
    h.state_mut().run("track.group", serde_json::json!({"name": "Tops", "tracks": [snare.0]})).unwrap();
    h.run_steps(2);
    choose(&mut h, "Apply to", "Groups");
    h.get_by_role_and_label(Role::CheckBox, "Tops").click();
    h.run_steps(2);
    let active = |h: &Harness<'_, SoundApp>| h.state().engine.session().groups.iter().find(|g| g.name == "Tops").map(|g| g.active);
    assert_eq!(active(&h), Some(true), "picking the group for the palette leaves it enabled");
    click(&mut h, "Color 6, row 2");
    let color = |h: &Harness<'_, SoundApp>, name: &str| h.state().engine.session().groups.iter().find(|g| g.name == name).map(|g| g.color);
    assert_eq!(color(&h, "Tops"), palette_color(1, 5), "the clicked group takes the swatch");
    assert_ne!(color(&h, "Drums"), palette_color(1, 5), "the first group is left alone");
}

/// `value` sets Hold rather than flipping it, and setting it on again keeps the colour
/// it already holds instead of taking the newly selected track's.
#[test]
fn hold_with_a_value_sets_it_and_keeps_the_held_colour() {
    let (mut h, keys) = palette_open_on("Keys");
    let app = h.state_mut();
    let kick = app.engine.session().tracks.iter().find(|t| t.name == "Kick").map(|t| t.id).unwrap();
    let keys_colour = app.engine.session().track(keys).map(|t| t.color);
    assert_ne!(app.engine.session().track(kick).map(|t| t.color), keys_colour, "the demo gives Kick and Keys different colours");
    for selected in [keys, kick] {
        app.engine.session_mut().edit.selected_tracks = vec![selected];
        assert_eq!(app.run("window.color_palette_hold", serde_json::json!({"value": true})).unwrap()["value"], true);
        assert!(app.ui.color_palette_hold, "value true keeps Hold on");
        assert_eq!(app.ui.color_palette_held, keys_colour, "Hold keeps the colour it took when it went on");
    }
    for _ in 0..2 {
        assert_eq!(app.run("window.color_palette_hold", serde_json::json!({"value": false})).unwrap()["value"], false);
        assert!(!app.ui.color_palette_hold, "value false keeps Hold off");
        assert!(app.ui.color_palette_held.is_none(), "off, Hold keeps no colour");
    }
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

/// #1985: on Clips in Clip List, a selected clip that no longer exists is skipped, so the chip shows the next one.
#[test]
fn clip_list_chip_skips_a_selected_clip_that_is_gone() {
    let (mut h, keys) = palette_open_on("Keys");
    let clip = h.state().engine.session().track(keys).and_then(|t| t.clips().first().cloned()).unwrap();
    h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap().color = Some([10, 20, 30]);
    let gone = soundcraft_model::ClipId(u64::MAX);
    assert!(h.state().engine.session().find_clip(gone).is_none(), "no clip has that id");
    choose(&mut h, "Apply to", "Clips in Clip List");
    h.state_mut().engine.session_mut().edit.selected_clips = vec![gone, clip.id];
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Image, "Current color #0A141E").is_some(), "the chip shows the clip that is still there");
}

/// Hold is not saved with the UI settings, but an unrelated `ui.set` leaves it and its colour alone.
#[test]
fn hold_survives_an_unrelated_ui_set() {
    let (mut h, keys) = palette_open_on("Keys");
    let app = h.state_mut();
    app.run("window.color_palette_hold", serde_json::json!({"value": true})).unwrap();
    let held = app.ui.color_palette_held;
    assert_eq!(held, app.engine.session().track(keys).map(|t| t.color), "Hold took the track's colour");
    app.run("ui.set", serde_json::json!({"show_transport": true})).unwrap();
    assert!(app.ui.color_palette_hold, "Hold stays on");
    assert_eq!(app.ui.color_palette_held, held, "and keeps its colour");
}

/// Hold is not saved with a window configuration either, and recalling one leaves it and its colour alone.
#[test]
fn hold_survives_recalling_a_window_configuration() {
    let (mut h, _) = palette_open_on("Keys");
    click(&mut h, "Hold Color");
    click(&mut h, "Color 2, row 2");
    let held = h.state().ui.color_palette_held;
    assert!(held.is_some(), "a swatch is held");
    let layout = serde_json::to_value(soundcraft_ui_egui::UiState::default()).unwrap();
    soundcraft_ui_egui::panels::windows::recall_configuration(h.state_mut(), &layout).unwrap();
    assert!(h.state().ui.color_palette_hold, "Hold stays on");
    assert_eq!(h.state().ui.color_palette_held, held, "and keeps its colour");
}

/// What the palette colours isn't saved with a window configuration either, so recalling one keeps the target and
/// the picked memory location: the next swatch colours it, not the selected tracks.
#[test]
fn target_and_picked_item_survive_recalling_a_window_configuration() {
    let (mut h, kick) = palette_open_on("Kick");
    let track_color = h.state().engine.session().track(kick).map(|t| t.color);
    choose(&mut h, "Apply to", "Markers");
    let verse = h.state().engine.session().markers.iter().find(|m| m.name == "Verse").map(|m| (m.id.0, format!("{} Verse", m.number))).unwrap();
    choose(&mut h, "Marker", &verse.1);
    assert_eq!(h.state().ui.color_palette_item, Some(verse.0), "Verse is picked");
    let layout = serde_json::to_value(soundcraft_ui_egui::UiState::default()).unwrap();
    soundcraft_ui_egui::panels::windows::recall_configuration(h.state_mut(), &layout).unwrap();
    h.run_steps(2);
    assert_eq!(h.state().ui.color_palette_target, soundcraft_ui_egui::panels::PaletteTarget::Markers, "the target stays");
    assert_eq!(h.state().ui.color_palette_item, Some(verse.0), "and so does the picked memory location");
    h.state_mut().ui.show_color_palette = true;
    h.run_steps(2);
    click(&mut h, "Color 12, row 3");
    let verse_color = h.state().engine.session().markers.iter().find(|m| m.name == "Verse").and_then(|m| m.color);
    assert_eq!(verse_color, palette_color(2, 11), "the picked memory location takes the swatch");
    assert_eq!(h.state().engine.session().track(kick).map(|t| t.color), track_color, "and the track keeps its colour");
}

/// A Shift click that changes nothing is said through the live region as well as the status bar, since focus stays
/// on the button.
#[test]
fn shift_clicks_that_change_nothing_are_announced() {
    let (mut h, keys) = palette_open_on("Keys");
    let clip = h.state().engine.session().track(keys).and_then(|t| t.clips().first().map(|c| c.id)).unwrap();
    h.state_mut().engine.session_mut().edit.selected_clips = vec![clip];
    h.run_steps(2);
    let before = h.state().ui.announcements;
    shift_click(&mut h, "None");
    assert!(h.state().ui.announcements > before, "Shift None was not announced");
    assert_eq!(h.state().ui.announcement, h.state().ui.status, "the announcement is the status text");
    let end = h.state().engine.session().track(keys).map(|t| t.clips().iter().map(|c| c.start + c.length).max().unwrap_or(0)).unwrap();
    let edit = &mut h.state_mut().engine.session_mut().edit;
    edit.selected_clips.clear();
    edit.selection = Range::new(end + 48_000, end + 48_000);
    h.run_steps(2);
    let before = h.state().ui.announcements;
    shift_click(&mut h, "Default");
    assert!(h.state().ui.announcements > before, "a Shift click with no clips was not announced");
    assert_eq!(h.state().ui.announcement, h.state().ui.status, "the announcement is the status text");
}

/// A selected clip that no longer exists is no clip to colour: Shift clicks with only that selected leave Hold alone
/// and say so, as with nothing selected.
#[test]
fn shift_clicks_with_only_a_missing_clip_leave_the_hold_alone() {
    let (mut h, _) = palette_open_on("Keys");
    click(&mut h, "Hold Color");
    click(&mut h, "Color 2, row 2");
    h.state_mut().engine.session_mut().edit.selected_clips = vec![soundcraft_model::ClipId(u64::MAX)];
    h.state_mut().ui.status.clear();
    h.run_steps(2);
    shift_click(&mut h, "Default");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::True), "Default coloured nothing, so the hold stays");
    assert!(!h.state().ui.status.is_empty(), "and the status bar says why");
    shift_click(&mut h, "Color 5, row 1");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::True), "neither did the swatch");
}

/// #1985: on Clips in Clip List, a selection made only of clips that no longer exist is nothing to colour, so a swatch
/// click says so and leaves Hold alone.
#[test]
fn clip_list_with_only_a_missing_clip_leaves_the_hold_alone() {
    let (mut h, _) = palette_open_on("Keys");
    choose(&mut h, "Apply to", "Clips in Clip List");
    let keys_clip = h.state().engine.session().track_by_name("Keys").and_then(|t| t.clips().first().map(|c| c.id)).unwrap();
    h.state_mut().engine.session_mut().edit.selected_clips = vec![keys_clip];
    h.run_steps(2);
    click(&mut h, "Hold Color");
    click(&mut h, "Color 2, row 2");
    h.state_mut().engine.session_mut().edit.selected_clips = vec![soundcraft_model::ClipId(u64::MAX)];
    h.state_mut().ui.status.clear();
    h.run_steps(2);
    click(&mut h, "Color 5, row 1");
    assert_eq!(chosen(&h, "Color 2, row 2"), Some(Toggled::True), "nothing was coloured, so the hold stays");
    assert!(!h.state().ui.status.is_empty(), "and the status bar says why");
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

#[test]
fn space_plays_after_picking_a_color_target_with_the_mouse() {
    let (mut h, _) = palette_open_on("Keys");
    choose(&mut h, "Apply to", "Markers");
    assert!(!egui::Popup::is_any_open(&h.ctx));
    press(&mut h, Key::Space);
    assert!(!egui::Popup::is_any_open(&h.ctx), "Space reopened Apply to");
    assert!(h.state().is_playing());
}

#[test]
fn escape_returns_focus_to_a_list_opened_with_the_mouse_while_outside_click_leaves_space_for_playback() {
    let (mut h, _) = palette_open_on("Keys");
    h.get_by_role_and_label(Role::ComboBox, "Apply to").click();
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx));
    press(&mut h, Key::Escape);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    assert!(h.get_by_role_and_label(Role::ComboBox, "Apply to").is_focused(), "Escape returns focus to the picker");

    // Reopening with the mouse and clicking outside leaves Space free for playback.
    h.get_by_role_and_label(Role::ComboBox, "Apply to").click();
    h.run_steps(3);
    assert!(egui::Popup::is_any_open(&h.ctx));
    let outside = h.get_by_role_and_label(Role::ComboBox, "Apply to").rect().left_top() - egui::vec2(20.0, 20.0);
    h.event(egui::Event::PointerMoved(outside));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
    assert!(!egui::Popup::is_any_open(&h.ctx));
    press(&mut h, Key::Space);
    assert!(!egui::Popup::is_any_open(&h.ctx), "Space reopened Apply to");
    assert!(h.state().is_playing());
}

#[test]
fn color_code_can_be_selected_and_copied_while_chip_keeps_its_live_region() {
    let (mut h, keys) = palette_open_on("Keys");
    let [r, g, b] = h.state().engine.session().track(keys).unwrap().color;
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    let chip_name = format!("Current color {hex}");
    let chip = h.get_by_role_and_label(Role::Image, &chip_name);
    assert_eq!(chip.accesskit_node().live(), Live::Polite, "current-color chip keeps its polite live region");

    let rect = h.get_by_role_and_label(Role::Label, &hex).rect();
    let start = egui::pos2(rect.left() + 1.0, rect.center().y);
    let end = egui::pos2(rect.right() - 1.0, rect.center().y);
    h.event(Event::PointerMoved(start));
    h.event(Event::PointerButton { pos: start, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    h.event(Event::PointerMoved(end));
    h.step();
    h.event(Event::PointerButton { pos: end, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.step();
    h.event(Event::Copy);
    h.step();
    let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(text) => Some(text.as_str()),
        _ => None,
    });
    assert!(copied.is_some_and(|t| !t.is_empty() && hex.contains(t)), "color code should copy selected text, got {copied:?}");
}
