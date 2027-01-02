//! The context menu of a track's Input or Output selector, in the Edit and Mix windows: rename the
//! path the selector shows, and select or show the tracks using it. Each entry runs a command.

use super::{SoundApp, TrackId, Ui, json};
use crate::controls::EditorUi as _;
use egui::{Key, Modifiers, Popup, PopupCloseBehavior, Pos2, SetOpenCommand};
use soundcraft_engine::cmd::{PathRef, feeds_output, path_view};

/// How the menu was opened: at the pointer by a secondary click, or under the selector by the
/// keyboard, which gives focus back to the selector when the menu closes. Escape gives it back
/// however the menu was opened.
#[derive(Clone, Copy)]
struct Opened {
    at: Option<Pos2>,
    keyboard: bool,
    focus_first: bool,
}

/// What the menu can do with the path a selector shows.
struct PathActions {
    /// The path the selector shows; `None` when it shows no path.
    path: Option<PathRef>,
    /// The bus (`true`) or output (`false`) the Rename… entry renames, by its current name.
    /// Hardware inputs have no name of their own to change.
    rename: Option<(bool, String)>,
    /// Show, or Show only (`.1`), would change something: the menu enables each by the same
    /// check its command makes.
    show: (bool, bool),
    /// The number of tracks using the path.
    users: usize,
}

impl PathActions {
    fn of(app: &SoundApp, id: TrackId, input: bool) -> Self {
        let s = app.engine.session();
        let none = Self { path: None, rename: None, show: (false, false), users: 0 };
        let Some(track) = s.track(id) else { return none };
        // A track that feeds no output (video, VCA, MIDI with no instrument) is no user of the path its selector shows, as
        // the commands count users, so the menu offers nothing there: Show only would hide this very track.
        if !feeds_output(track) {
            return none;
        }
        // A MIDI or instrument track's input is a MIDI device and channel, not an audio path.
        if input && track.kind.is_midi() {
            return none;
        }
        let Some(path) = PathRef::of_route(if input { &track.mixer.input } else { &track.mixer.output }, input) else { return none };
        // A route to a bus that is gone: the command refuses it, so the menu offers nothing.
        if matches!(&path, PathRef::Bus(b) if s.bus(*b).is_none()) {
            return none;
        }
        let rename = match &path {
            PathRef::Main => s.outputs.first().map(|o| (false, o.name.clone())),
            PathRef::Bus(b) => s.bus(*b).map(|bus| (true, bus.name.clone())),
            PathRef::Output(h) => s.outputs.iter().find(|o| o.name.eq_ignore_ascii_case(h)).map(|o| (false, o.name.clone())),
            PathRef::Input(_) => None,
        };
        // One pass over the session: the menu is built every frame it stays open.
        let view = path_view(s, &path);
        Self { path: Some(path), rename, show: (view.show, view.show_only), users: view.users }
    }
}

/// Attaches the path menu to an Input (`input`) or Output selector of track `id`. A secondary
/// click opens it at the pointer; the context-menu key or Shift+F10 opens it from a focused
/// selector, with focus on its first entry, and Escape or a choice gives focus back, as does
/// closing the Rename dialog the menu opened.
pub(crate) fn path_context_menu(app: &mut SoundApp, resp: &egui::Response, id: TrackId, input: bool) {
    let ctx = resp.ctx.clone();
    let menu_id = resp.id.with("path-menu");
    let state_id = menu_id.with("opened");
    let wait_id = menu_id.with("dialog");
    let chosen_id = menu_id.with("chosen");
    let now = ctx.cumulative_frame_nr();
    let was_open = Popup::is_id_open(&ctx, menu_id);
    let key =
        resp.has_focus() && !was_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Menu) || i.consume_key(Modifiers::SHIFT, Key::F10));
    let mut escaped = false;
    let set = if resp.secondary_clicked() {
        let at = ctx.pointer_interact_pos().or(Some(resp.rect.left_bottom()));
        ctx.data_mut(|d| d.insert_temp(state_id, Opened { at, keyboard: false, focus_first: false }));
        Some(SetOpenCommand::Bool(true))
    } else if key {
        ctx.data_mut(|d| d.insert_temp(state_id, Opened { at: None, keyboard: true, focus_first: true }));
        Some(SetOpenCommand::Bool(true))
    } else if was_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
        escaped = true;
        Some(SetOpenCommand::Bool(false))
    } else {
        None
    };
    let opened: Option<Opened> = ctx.data(|d| d.get_temp(state_id));
    let mut popup = Popup::menu(resp).id(menu_id).open_memory(set).close_behavior(PopupCloseBehavior::CloseOnClickOutside);
    if let Some(at) = opened.and_then(|o| o.at) {
        popup = popup.at_position(at);
    }
    let focus_first = opened.is_some_and(|o| o.focus_first);
    let shown = popup.show(|ui| path_menu(app, ui, id, input, focus_first, resp.id));
    // The frame the Rename dialog was last seen open for this selector; see below.
    let waiting: Option<u64> = ctx.data(|d| d.get_temp(wait_id));
    let origin_here = app.dialogs.rename_path_origin() == Some(resp.id);
    if origin_here && waiting.is_some() {
        ctx.data_mut(|d| d.insert_temp(wait_id, now));
    }
    if shown.is_some() {
        if let Some(o) = opened.filter(|o| o.focus_first) {
            ctx.data_mut(|d| d.insert_temp(state_id, Opened { focus_first: false, ..o }));
        }
    } else if let Some(o) = opened {
        ctx.data_mut(|d| d.remove::<Opened>(state_id));
        // A choice in the menu, not a click elsewhere, which leaves the focus where the click put it.
        let chosen = ctx.data_mut(|d| d.remove_temp::<bool>(chosen_id)).is_some();
        if origin_here {
            // This menu's Rename… opened its dialog, which takes the focus; the selector gets it
            // back when the dialog closes. The mark lives outside the popup, which forgets its state.
            ctx.data_mut(|d| d.insert_temp(wait_id, now));
        } else if (o.keyboard && chosen) || escaped {
            resp.request_focus();
        }
    } else if let Some(seen) = waiting.filter(|_| !origin_here) {
        ctx.data_mut(|d| d.remove_temp::<u64>(wait_id));
        // The dialog closed while this selector was drawn (it was drawn the frame before, at least),
        // or another selector's Rename… replaced it and returns the focus itself. A mark left from a
        // dialog that closed while the selector was not drawn is stale: it takes nothing.
        if app.dialogs.open.is_none() && seen + 1 >= now {
            resp.request_focus();
        }
    }
}

/// Notes that the menu closes because an entry was chosen, for the selector that opened it.
fn mark_chosen(ui: &Ui, origin: egui::Id) {
    ui.data_mut(|d| d.insert_temp(origin.with("path-menu").with("chosen"), true));
}

/// The menu's entries; those that do not apply to the path are disabled.
fn path_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, input: bool, focus_first: bool, origin: egui::Id) {
    let paths = PathActions::of(app, id, input);
    let used = paths.path.is_some() && paths.users > 0;
    let rename = ui.add_enabled(paths.rename.is_some(), crate::controls::Action::new(crate::localization::text("Rename…")));
    // A disabled entry cannot take focus: the first enabled one does.
    if focus_first && paths.rename.is_some() {
        rename.request_focus();
    }
    if rename.clicked()
        && let Some((bus, old)) = &paths.rename
    {
        app.dialogs.open_rename_path(*bus, old, origin);
        mark_chosen(ui, origin);
        ui.close();
    }
    ui.rule();
    let entries = [
        ("Select tracks using this path", "track.select_using_path", used),
        ("Show tracks using this path", "track.show_using_path", used && paths.show.0),
        ("Show only tracks using this path", "track.show_only_using_path", used && paths.show.1),
    ];
    let mut focus_next = focus_first && paths.rename.is_none();
    for (label, cmd, enabled) in entries {
        let entry = ui.add_enabled(enabled, crate::controls::Action::new(crate::localization::text(label)));
        if focus_next && enabled {
            entry.request_focus();
            focus_next = false;
        }
        if entry.clicked()
            && let Some(path) = &paths.path
        {
            match app.run(cmd, json!({"path": path.to_param()})) {
                Err(e) => app.ui.status = crate::localization::error_text(&e),
                Ok(done) => {
                    let n = done["unreachable"].as_array().map_or(0, Vec::len);
                    if n > 0 {
                        app.ui.say(crate::localized_format!("{n} track(s) using this path are nested in too many folders to be shown.", n = n));
                    }
                }
            }
            mark_chosen(ui, origin);
            ui.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::{MainWindow, Services, SoundApp};
    use egui::{Key, Modifiers, accesskit::Role, vec2};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use serde_json::json;
    use soundcraft_model::TrackId;

    const ENTRIES: [&str; 4] = ["Rename…", "Select tracks using this path", "Show tracks using this path", "Show only tracks using this path"];

    /// Kick and Snare feed bus "Drums", the aux Verb reads it, and Vox goes to the main output.
    fn harness(window: MainWindow) -> (Harness<'static, SoundApp>, [TrackId; 4]) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut new =
            |name: &str, kind: &str| TrackId(app.run("track.new", json!({"name": name, "kind": kind})).unwrap()["tracks"][0].as_u64().unwrap());
        let ids = [new("Kick", "audio"), new("Snare", "audio"), new("Verb", "aux"), new("Vox", "audio")];
        app.run("track.output", json!({"tracks": [ids[0].0, ids[1].0], "output": "Drums", "create_bus": true})).unwrap();
        app.run("track.input", json!({"tracks": [ids[2].0], "input": "Drums"})).unwrap();
        app.run("edit.select", json!({"tracks": [ids[3].0], "exact": true})).unwrap();
        app.ui.window = window;
        app.run("view.edit_io", json!({"value": true})).unwrap();
        let mut h = Harness::builder().with_size(vec2(1600.0, 1000.0)).with_context_setup(crate::framework::install_headless).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        (h, ids)
    }

    fn selected(h: &Harness<'_, SoundApp>) -> Vec<TrackId> {
        h.state().engine.session().edit.selected_tracks.clone()
    }

    /// A secondary click on a Mix window Output selector opens the path menu with every entry,
    /// and its Select entry selects exactly the tracks feeding or reading the bus.
    #[test]
    fn right_click_opens_the_menu_and_select_picks_the_tracks_using_the_bus() {
        let (mut h, [kick, snare, verb, _]) = harness(MainWindow::Mix);
        h.get_by_role_and_label(Role::ComboBox, "Output for Kick").click_secondary();
        h.run_steps(2);
        for entry in ENTRIES {
            assert!(h.query_by_role_and_label(Role::Button, entry).is_some(), "{entry}");
        }
        h.get_by_role_and_label(Role::Button, "Select tracks using this path").click();
        h.run_steps(2);
        assert_eq!(selected(&h), [kick, snare, verb]);
        assert!(h.query_by_role_and_label(Role::Button, "Select tracks using this path").is_none(), "a choice closes the menu");
    }

    /// Rename… renames the bus, and every selector showing it reads the new name.
    #[test]
    fn rename_renames_the_bus_on_every_selector_using_it() {
        let (mut h, _) = harness(MainWindow::Mix);
        h.get_by_role_and_label(Role::ComboBox, "Output for Snare").click_secondary();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Rename…").click();
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open_name(), Some("rename_path"));
        h.key_press_modifiers(Modifiers::COMMAND, Key::A);
        h.get_by_role_and_label(Role::TextInput, "Name").type_text("Kit");
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "OK").click();
        h.run_steps(3);
        let s = h.state().engine.session();
        assert!(s.bus_by_name("Kit").is_some() && s.bus_by_name("Drums").is_none(), "{:?}", s.busses);
        for selector in ["Output for Kick", "Output for Snare", "Input for Verb"] {
            assert_eq!(h.get_by_role_and_label(Role::ComboBox, selector).value().as_deref(), Some("Kit"), "{selector}");
        }
    }

    /// In the Edit window, Shift+F10 on a focused Output selector opens the menu with focus on
    /// its first entry; Escape closes it and gives focus back to the selector.
    #[test]
    fn shift_f10_opens_the_menu_from_the_keyboard_and_escape_returns_focus() {
        let (mut h, _) = harness(MainWindow::Edit);
        let selector = h.get_by_role_and_label(Role::ComboBox, "Output for Vox");
        selector.focus();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
        h.run_steps(3);
        let rename = h.get_by_role_and_label(Role::Button, "Rename…");
        assert!(rename.is_focused(), "the first entry takes focus");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Rename…").is_none(), "Escape closes the menu");
        assert!(h.get_by_role_and_label(Role::ComboBox, "Output for Vox").is_focused(), "focus returns to the selector");
    }

    /// A menu opened by a secondary click and left with Escape from one of its entries gives
    /// focus back to the selector, as one opened from the keyboard does.
    #[test]
    fn escape_returns_focus_to_the_selector_after_a_pointer_opened_menu() {
        let (mut h, _) = harness(MainWindow::Mix);
        h.get_by_role_and_label(Role::ComboBox, "Output for Kick").click_secondary();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Select tracks using this path").focus();
        h.run_steps(2);
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Rename…").is_none(), "Escape closes the menu");
        assert!(h.get_by_role_and_label(Role::ComboBox, "Output for Kick").is_focused(), "focus returns to the selector");
    }

    /// A track using the path inside a closed folder is not shown, though not hidden: Show is
    /// enabled, and it brings the track into the Mix window.
    #[test]
    fn show_reaches_a_track_using_the_path_inside_a_closed_folder() {
        let (mut h, [kick, ..]) = harness(MainWindow::Mix);
        let app = h.state_mut();
        let folder = app.run("track.new", json!({"name": "Kit", "kind": "folder"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("track.move_to_folder", json!({"tracks": [kick.0], "folder": folder})).unwrap();
        app.run("track.folder_toggle", json!({"track": folder, "open": false})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::ComboBox, "Output for Kick").is_none(), "the closed folder hides Kick");
        h.get_by_role_and_label(Role::ComboBox, "Output for Snare").click_secondary();
        h.run_steps(2);
        let show = h.get_by_role_and_label(Role::Button, "Show tracks using this path");
        assert!(!show.accesskit_node().is_disabled(), "Show is enabled");
        show.click();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::ComboBox, "Output for Kick").is_some(), "Show brings Kick back");
    }

    /// From the keyboard, Shift+F10 then Rename… opens the dialog; cancelling it, or confirming a
    /// new name, gives focus back to the selector the menu was opened from.
    #[test]
    fn closing_the_rename_dialog_gives_focus_back_to_the_selector() {
        let (mut h, _) = harness(MainWindow::Edit);
        for (confirm, selector) in [(false, "Output for Vox"), (true, "Output for Vox")] {
            h.get_by_role_and_label(Role::ComboBox, selector).focus();
            h.run_steps(2);
            h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
            h.run_steps(3);
            assert!(h.get_by_role_and_label(Role::Button, "Rename…").is_focused());
            h.key_press(Key::Enter);
            h.run_steps(3);
            assert_eq!(h.state().dialogs.open_name(), Some("rename_path"));
            if confirm {
                h.key_press_modifiers(Modifiers::COMMAND, Key::A);
                h.get_by_role_and_label(Role::TextInput, "Name").type_text("Monitor");
                h.run_steps(2);
                h.key_press(Key::Enter);
            } else {
                h.key_press(Key::Escape);
            }
            h.run_steps(4);
            assert_eq!(h.state().dialogs.open_name(), None, "confirm {confirm}: the dialog closed");
            assert!(h.get_by_role_and_label(Role::ComboBox, selector).is_focused(), "confirm {confirm}: focus is back on the selector");
        }
        assert_eq!(h.state().engine.session().outputs[0].name, "Monitor", "the confirmed name was applied");
    }

    /// While Rename is open, a second selector's menu, opened and used from the keyboard, gives the
    /// focus back to that selector; closing Rename then gives it back to the selector Rename was
    /// opened from, not to the second one.
    #[test]
    fn closing_rename_returns_focus_to_its_opener_after_another_selectors_menu() {
        let (mut h, [.., verb, vox]) = harness(MainWindow::Edit);
        open_rename_by_keyboard(&mut h, "Output for Kick");
        h.get_by_role_and_label(Role::ComboBox, "Output for Vox").focus();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
        h.run_steps(3);
        assert!(h.get_by_role_and_label(Role::Button, "Rename…").is_focused(), "Vox's menu opens over Rename");
        h.key_press(Key::Tab);
        h.run_steps(2);
        assert!(h.get_by_role_and_label(Role::Button, "Select tracks using this path").is_focused());
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(selected(&h), [verb, vox], "Select works while Rename is open");
        assert_eq!(h.state().dialogs.open_name(), Some("rename_path"), "Rename stays open");
        assert!(h.get_by_role_and_label(Role::ComboBox, "Output for Vox").is_focused(), "Select gives focus back to Vox");
        h.get_by_role_and_label(Role::Button, "Cancel").click();
        h.run_steps(4);
        assert_eq!(h.state().dialogs.open_name(), None, "Cancel closes Rename");
        assert!(h.get_by_role_and_label(Role::ComboBox, "Output for Kick").is_focused(), "focus returns to the opener");
    }

    /// Opens the Rename dialog from `selector` by the keyboard: Shift+F10, then Enter on Rename….
    fn open_rename_by_keyboard(h: &mut Harness<'_, SoundApp>, selector: &str) {
        h.get_by_role_and_label(Role::ComboBox, selector).focus();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
        h.run_steps(3);
        h.key_press(Key::Enter);
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open_name(), Some("rename_path"), "{selector}");
        assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused(), "{selector}: the dialog opens in Name");
    }

    /// Presses Tab until `button` has the focus, then runs a few more frames: Name must not take it back.
    fn tab_to(h: &mut Harness<'_, SoundApp>, button: &str) {
        for _ in 0..4 {
            if h.get_by_role_and_label(Role::Button, button).is_focused() {
                break;
            }
            h.key_press(Key::Tab);
            h.run_steps(2);
        }
        h.run_steps(3);
        assert!(h.get_by_role_and_label(Role::Button, button).is_focused(), "Tab reaches {button} and keeps it there");
    }

    /// In Rename Bus and Rename Output, Tab reaches Cancel and OK and Name does not take the focus
    /// back. Enter on Cancel and Escape from Cancel leave the name; Enter on OK renames.
    #[test]
    fn tab_reaches_cancel_and_ok_in_the_rename_bus_and_rename_output_dialogs() {
        let (mut h, _) = harness(MainWindow::Edit);
        // Kick's output is the bus Drums; Vox's is the main output.
        let exists = |h: &Harness<'_, SoundApp>, name: &str| {
            let s = h.state().engine.session();
            s.bus_by_name(name).is_some() || s.outputs.iter().any(|o| o.name == name)
        };
        for (selector, new) in [("Output for Kick", "Kit"), ("Output for Vox", "Monitor")] {
            let old = h.get_by_role_and_label(Role::ComboBox, selector).value().expect("the selector shows its path");
            assert!(exists(&h, &old), "{selector}: {old}");

            open_rename_by_keyboard(&mut h, selector);
            tab_to(&mut h, "Cancel");
            h.key_press(Key::Enter);
            h.run_steps(4);
            assert_eq!(h.state().dialogs.open_name(), None, "{selector}: Enter on Cancel closes the dialog");
            assert!(exists(&h, &old) && !exists(&h, new), "{selector}: Cancel renames nothing");

            open_rename_by_keyboard(&mut h, selector);
            tab_to(&mut h, "Cancel");
            h.key_press(Key::Escape);
            h.run_steps(4);
            assert_eq!(h.state().dialogs.open_name(), None, "{selector}: Escape closes the dialog");
            assert!(exists(&h, &old) && !exists(&h, new), "{selector}: Escape renames nothing");

            // OK is enabled once the name differs; typing replaces the selected old name.
            open_rename_by_keyboard(&mut h, selector);
            h.event(egui::Event::Text(new.into()));
            h.run_steps(2);
            tab_to(&mut h, "OK");
            h.key_press(Key::Enter);
            h.run_steps(4);
            assert_eq!(h.state().dialogs.open_name(), None, "{selector}: Enter on OK closes the dialog");
            assert!(exists(&h, new) && !exists(&h, &old), "{selector}: renamed to {new}");
        }
    }

    /// Enter on the unchanged name leaves Rename Bus and Rename Output open, since OK waits for a
    /// new name, and Name keeps the keyboard: typing a replacement, with no Tab or click, renames.
    #[test]
    fn enter_on_the_unchanged_name_keeps_typing_in_the_rename_bus_and_rename_output_dialogs() {
        let (mut h, _) = harness(MainWindow::Edit);
        let exists = |h: &Harness<'_, SoundApp>, name: &str| {
            let s = h.state().engine.session();
            s.bus_by_name(name).is_some() || s.outputs.iter().any(|o| o.name == name)
        };
        for (selector, new) in [("Output for Kick", "Kit"), ("Output for Vox", "Monitor")] {
            let old = h.get_by_role_and_label(Role::ComboBox, selector).value().expect("the selector shows its path");
            open_rename_by_keyboard(&mut h, selector);
            h.key_press(Key::Enter);
            h.run_steps(4);
            assert_eq!(h.state().dialogs.open_name(), Some("rename_path"), "{selector}: Enter on the unchanged name keeps the dialog open");
            assert!(h.get_by_role_and_label(Role::TextInput, "Name").is_focused(), "{selector}: Name has the keyboard after Enter");
            h.event(egui::Event::Text(new.into()));
            h.run_steps(2);
            h.key_press(Key::Enter);
            h.run_steps(4);
            assert_eq!(h.state().dialogs.open_name(), None, "{selector}: Enter on the new name closes the dialog");
            assert!(exists(&h, new) && !exists(&h, &old), "{selector}: renamed from {old} to {new}");
        }
    }

    /// When the only tracks not using the path sit in a closed folder whose row is hidden, Show
    /// only is still enabled, since it hides them (so they stay out of view when the folder
    /// opens), as the command does.
    #[test]
    fn show_only_is_enabled_for_tracks_out_of_view_in_a_closed_hidden_folder() {
        let (mut h, [_, _, _, vox]) = harness(MainWindow::Mix);
        let app = h.state_mut();
        let folder = app.run("track.new", json!({"name": "Kit", "kind": "folder"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("track.move_to_folder", json!({"tracks": [vox.0], "folder": folder})).unwrap();
        app.run("track.folder_toggle", json!({"track": folder, "open": false})).unwrap();
        app.run("track.hide", json!({"tracks": [folder], "hidden": true})).unwrap();
        h.run_steps(3);
        h.get_by_role_and_label(Role::ComboBox, "Output for Kick").click_secondary();
        h.run_steps(2);
        let show_only = h.get_by_role_and_label(Role::Button, "Show only tracks using this path");
        assert!(!show_only.accesskit_node().is_disabled(), "Show only is enabled");
        show_only.click();
        h.run_steps(3);
        assert!(h.state().engine.session().track(vox).unwrap().hidden, "Vox is hidden, so opening Kit keeps it out of view");
    }

    /// When a track using the path is nested in more folders than a track can be shown through
    /// (as a hostile file can hold), the command refuses Show only, so the menu offers it
    /// disabled; Select stays enabled, and nothing is hidden.
    #[test]
    fn show_only_is_disabled_when_a_track_using_the_path_cannot_be_shown() {
        let (mut h, [kick, snare, _, vox]) = harness(MainWindow::Mix);
        let app = h.state_mut();
        let mut parent = None;
        for i in 0..64 {
            let f = TrackId(app.run("track.new", json!({"name": format!("F{i}"), "kind": "folder"})).unwrap()["tracks"][0].as_u64().unwrap());
            if let Some(p) = parent {
                app.engine.session_mut().tracks.iter_mut().find(|t| t.id == f).unwrap().folder = Some(p);
            }
            parent = Some(f);
        }
        app.engine.session_mut().tracks.iter_mut().find(|t| t.id == kick).unwrap().folder = parent;
        h.run_steps(3);
        h.get_by_role_and_label(Role::ComboBox, "Output for Snare").click_secondary();
        h.run_steps(2);
        assert!(h.get_by_role_and_label(Role::Button, "Show only tracks using this path").accesskit_node().is_disabled(), "Show only is disabled");
        assert!(!h.get_by_role_and_label(Role::Button, "Select tracks using this path").accesskit_node().is_disabled());
        let s = h.state().engine.session();
        assert!(!s.track(snare).unwrap().hidden && !s.track(vox).unwrap().hidden, "nothing was hidden");
    }

    /// A hardware input has no name of its own to change: Rename is disabled there, while the
    /// track entries still work.
    #[test]
    fn rename_is_disabled_on_a_hardware_input() {
        let (mut h, _) = harness(MainWindow::Mix);
        h.get_by_role_and_label(Role::ComboBox, "Input for Vox").click_secondary();
        h.run_steps(2);
        assert!(h.get_by_role_and_label(Role::Button, "Rename…").accesskit_node().is_disabled());
        assert!(!h.get_by_role_and_label(Role::Button, "Select tracks using this path").accesskit_node().is_disabled());
    }

    /// The main output picked as a track's input is no input path: every entry is disabled.
    #[test]
    fn main_on_an_input_selector_disables_every_entry() {
        let (mut h, [_, _, _, vox]) = harness(MainWindow::Mix);
        h.state_mut().run("track.input", json!({"tracks": [vox.0], "input": "main"})).unwrap();
        h.run_steps(2);
        h.get_by_role_and_label(Role::ComboBox, "Input for Vox").click_secondary();
        h.run_steps(2);
        for entry in ENTRIES {
            assert!(h.get_by_role_and_label(Role::Button, entry).accesskit_node().is_disabled(), "{entry}");
        }
    }

    /// Paths whose names clash: a hardware input, a bus and an output path all named "In 1", and
    /// buses named "Main", "Master" and "Out 1-2" beside the main output "Out 1-2". From each
    /// selector, Select and Show only act on exactly the tracks of the path that selector shows.
    #[test]
    fn select_and_show_only_keep_paths_with_clashing_names_apart() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let new = |app: &mut SoundApp, name: &str, kind: &str| {
            TrackId(app.run("track.new", json!({"name": name, "kind": kind})).unwrap()["tracks"][0].as_u64().unwrap())
        };
        let names = ["Mic", "Speaker", "Return", "ToMain", "ToMaster", "ToOut", "Vox"];
        let ids: Vec<TrackId> = names.iter().map(|n| new(&mut app, n, if *n == "Return" { "aux" } else { "audio" })).collect();
        let all: Vec<u64> = ids.iter().map(|t| t.0).collect();
        app.run("track.input", json!({"tracks": all, "input": "none"})).unwrap();
        app.run("track.output", json!({"tracks": all, "output": "none"})).unwrap();
        let [mic, speaker, ret, to_main, to_master, to_out, vox] = [0, 1, 2, 3, 4, 5, 6].map(|i| ids[i]);
        // The hardware input and the output path are set before a bus takes their name.
        app.run("track.input", json!({"tracks": [mic.0], "input": "In 1"})).unwrap();
        app.run("setup.io", json!({"action": "create_output", "name": "In 1", "first_channel": 2})).unwrap();
        app.run("track.output", json!({"tracks": [speaker.0], "output": "In 1", "create_bus": false})).unwrap();
        // A bus with the output path's name: no command gives a bus one (a route names a bus or an
        // output path), but a loaded session can hold one, so the name is set on the session.
        app.run("setup.io", json!({"action": "create_bus", "name": "Temp In 1"})).unwrap();
        app.engine.session_mut().busses.iter_mut().find(|b| b.name == "Temp In 1").expect("the temporary bus").name = "In 1".into();
        app.run("track.input", json!({"tracks": [ret.0], "input": "In 1"})).unwrap();
        // Buses with names routing reads as the main output: no command gives a bus such a name, but a loaded
        // session can hold one, so the names are set on the session directly.
        for (track, bus) in [(to_main, "Main"), (to_master, "Master"), (to_out, "Out 1-2")] {
            let temp = format!("Temp {bus}");
            app.run("track.output", json!({"tracks": [track.0], "output": temp, "create_bus": true})).unwrap();
            let b = app.engine.session_mut().busses.iter_mut().find(|b| b.name == temp).expect("the temporary bus");
            b.name = bus.into();
        }
        app.run("track.output", json!({"tracks": [vox.0], "output": "main"})).unwrap();
        app.ui.window = MainWindow::Mix;
        let mut h = Harness::builder().with_size(vec2(1600.0, 1000.0)).with_context_setup(crate::framework::install_headless).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let cases = [
            ("Input for Mic", mic),
            ("Output for Speaker", speaker),
            ("Input for Return", ret),
            ("Output for ToMain", to_main),
            ("Output for ToMaster", to_master),
            ("Output for ToOut", to_out),
            ("Output for Vox", vox),
        ];
        for (selector, track) in cases {
            h.get_by_role_and_label(Role::ComboBox, selector).click_secondary();
            h.run_steps(2);
            h.get_by_role_and_label(Role::Button, "Select tracks using this path").click();
            h.run_steps(2);
            assert_eq!(selected(&h), [track], "{selector}: Select");
            h.get_by_role_and_label(Role::ComboBox, selector).click_secondary();
            h.run_steps(2);
            h.get_by_role_and_label(Role::Button, "Show only tracks using this path").click();
            h.run_steps(2);
            let shown: Vec<TrackId> = h.state().engine.session().tracks.iter().filter(|t| !t.hidden).map(|t| t.id).collect();
            assert_eq!(shown, [track], "{selector}: Show only");
            assert!(h.state_mut().engine.undo());
            h.run_steps(2);
        }
    }

    /// A click on another control closes a keyboard-opened menu without taking the focus back
    /// from the control that was clicked.
    #[test]
    fn a_click_elsewhere_closes_a_keyboard_opened_menu_and_keeps_the_focus_there() {
        let (mut h, _) = harness(MainWindow::Mix);
        h.get_by_role_and_label(Role::ComboBox, "Output for Vox").focus();
        h.run_steps(2);
        h.key_press_modifiers(Modifiers::SHIFT, Key::F10);
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::Button, "Rename…").is_some(), "the menu is open");
        h.get_by_role_and_label(Role::ComboBox, "Input for Vox").click();
        h.run_steps(4);
        assert!(h.query_by_role_and_label(Role::Button, "Rename…").is_none(), "the click closes the menu");
        assert!(!h.get_by_role_and_label(Role::ComboBox, "Output for Vox").is_focused(), "the selector does not take the focus back");
    }

    /// Show says so in the status line when it cannot show a track using the path.
    #[test]
    fn show_reports_the_tracks_it_cannot_show_in_the_status_line() {
        let (mut h, [kick, ..]) = harness(MainWindow::Mix);
        let app = h.state_mut();
        let mut parent = None;
        for i in 0..64 {
            let f = TrackId(app.run("track.new", json!({"name": format!("F{i}"), "kind": "folder"})).unwrap()["tracks"][0].as_u64().unwrap());
            if let Some(p) = parent {
                app.engine.session_mut().tracks.iter_mut().find(|t| t.id == f).unwrap().folder = Some(p);
            }
            parent = Some(f);
        }
        app.engine.session_mut().tracks.iter_mut().find(|t| t.id == kick).unwrap().folder = parent;
        app.run("track.hide", json!({"tracks": [kick.0], "hidden": true})).unwrap();
        app.ui.status.clear();
        h.run_steps(3);
        h.get_by_role_and_label(Role::ComboBox, "Output for Snare").click_secondary();
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Show tracks using this path").click();
        h.run_steps(3);
        assert!(h.state().ui.status.contains("too many folders"), "{:?}", h.state().ui.status);
    }

    /// A Rename dialog that closes while its selector is not drawn leaves no mark behind: the
    /// selector does not take the focus when it is drawn again.
    #[test]
    fn a_rename_closed_while_its_selector_is_not_drawn_does_not_take_the_focus_later() {
        let (mut h, [.., vox]) = harness(MainWindow::Mix);
        open_rename_by_keyboard(&mut h, "Output for Vox");
        h.state_mut().run("track.hide", json!({"tracks": [vox.0], "hidden": true})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_role_and_label(Role::ComboBox, "Output for Vox").is_none(), "the selector is not drawn");
        h.key_press(Key::Escape);
        h.run_steps(3);
        assert_eq!(h.state().dialogs.open_name(), None, "Escape closes Rename");
        h.state_mut().run("track.hide", json!({"tracks": [vox.0], "hidden": false})).unwrap();
        h.run_steps(4);
        assert!(!h.get_by_role_and_label(Role::ComboBox, "Output for Vox").is_focused(), "the selector does not take the focus");
    }

    /// A route to a bus that no longer exists, as a loaded session can hold, offers nothing: the
    /// commands refuse such a path.
    #[test]
    fn a_route_to_a_missing_bus_disables_every_entry() {
        let (mut h, [_, _, _, vox]) = harness(MainWindow::Mix);
        h.state_mut().engine.session_mut().tracks.iter_mut().find(|t| t.id == vox).unwrap().mixer.output =
            soundcraft_model::Route::Bus(soundcraft_model::BusId(999_999));
        h.run_steps(3);
        h.get_by_role_and_label(Role::ComboBox, "Output for Vox").click_secondary();
        h.run_steps(2);
        for entry in ENTRIES {
            assert!(h.get_by_role_and_label(Role::Button, entry).accesskit_node().is_disabled(), "{entry}");
        }
    }

    /// A VCA track keeps the default output Main but is no user of it, so its selector's menu offers
    /// nothing: Show only would hide the very strip the menu was opened from.
    #[test]
    fn a_track_with_no_audio_path_disables_every_entry() {
        let (mut h, _) = harness(MainWindow::Mix);
        let vca = h.state_mut().run("track.new", json!({"name": "Level", "kind": "vca"})).unwrap()["tracks"][0].as_u64().unwrap();
        h.run_steps(3);
        h.get_by_role_and_label(Role::ComboBox, "Output for Level").click_secondary();
        h.run_steps(2);
        for entry in ENTRIES {
            assert!(h.get_by_role_and_label(Role::Button, entry).accesskit_node().is_disabled(), "{entry}");
        }
        assert!(!h.state().engine.session().track(TrackId(vca)).unwrap().hidden);
    }

    /// A MIDI track uses the path its Output selector shows once it has an instrument of its own; until then the menu
    /// offers nothing there.
    #[test]
    fn the_menu_of_a_midi_tracks_output_works_once_the_track_has_an_instrument() {
        let (mut h, [kick, snare, verb, _]) = harness(MainWindow::Mix);
        let synth = h.state_mut().run("track.new", json!({"name": "Synth", "kind": "midi"})).unwrap()["tracks"][0].as_u64().unwrap();
        h.state_mut().run("track.output", json!({"tracks": [synth], "output": "Drums"})).unwrap();
        for plays in [false, true] {
            if plays {
                h.state_mut().run("mix.instrument", json!({"track": synth, "plugin": "drum_synth"})).unwrap();
            }
            h.run_steps(3);
            h.get_by_role_and_label(Role::ComboBox, "Output for Synth").click_secondary();
            h.run_steps(2);
            for entry in ["Rename…", "Select tracks using this path", "Show only tracks using this path"] {
                assert_eq!(h.get_by_role_and_label(Role::Button, entry).accesskit_node().is_disabled(), !plays, "{entry}, plays: {plays}");
            }
            if !plays {
                h.key_press(Key::Escape);
                h.run_steps(2);
            }
        }
        h.get_by_role_and_label(Role::Button, "Select tracks using this path").click();
        h.run_steps(2);
        assert_eq!(selected(&h), [kick, snare, verb, TrackId(synth)]);
    }

    /// Entries that do not apply to the path are disabled: a track with no output has no path.
    #[test]
    fn no_output_disables_every_entry() {
        let (mut h, [_, _, _, vox]) = harness(MainWindow::Mix);
        h.state_mut().run("track.output", json!({"tracks": [vox.0], "output": "none"})).unwrap();
        h.run_steps(2);
        h.get_by_role_and_label(Role::ComboBox, "Output for Vox").click_secondary();
        h.run_steps(2);
        for entry in ENTRIES {
            assert!(h.get_by_role_and_label(Role::Button, entry).accesskit_node().is_disabled(), "{entry}");
        }
    }
}
