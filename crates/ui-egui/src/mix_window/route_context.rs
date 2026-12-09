//! The context menu of a track's Input or Output selector, in the Edit and Mix windows: rename the
//! path the selector shows, and select or show the tracks using it. Each entry runs a command.

use super::{SoundApp, TrackId, Ui, json};
use egui::{Key, Modifiers, Popup, PopupCloseBehavior, Pos2, SetOpenCommand};
use soundcraft_engine::cmd::{PathRef, tracks_using_path};

/// How the menu was opened: at the pointer by a secondary click, or under the selector by the
/// keyboard, which gives focus back to the selector when the menu closes.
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
    /// Some track using the path is hidden.
    any_hidden: bool,
    /// Some track not using the path is visible.
    others_visible: bool,
    /// The number of tracks using the path.
    users: usize,
}

impl PathActions {
    fn of(app: &SoundApp, id: TrackId, input: bool) -> Self {
        let s = app.engine.session();
        let none = Self { path: None, rename: None, any_hidden: false, others_visible: false, users: 0 };
        let Some(track) = s.track(id) else { return none };
        // A MIDI or instrument track's input is a MIDI device and channel, not an audio path.
        if input && track.kind.is_midi() {
            return none;
        }
        let Some(path) = PathRef::of_route(if input { &track.mixer.input } else { &track.mixer.output }, input) else { return none };
        let rename = match &path {
            PathRef::Main => s.outputs.first().map(|o| (false, o.name.clone())),
            PathRef::Bus(b) => s.bus(*b).map(|bus| (true, bus.name.clone())),
            PathRef::Output(h) => s.outputs.iter().find(|o| o.name.eq_ignore_ascii_case(h)).map(|o| (false, o.name.clone())),
            PathRef::Input(_) => None,
        };
        let users = tracks_using_path(s, &path);
        let any_hidden = users.iter().any(|u| s.track(*u).is_some_and(|t| t.hidden));
        let others_visible = s.tracks.iter().any(|t| !t.hidden && !users.contains(&t.id));
        Self { path: Some(path), rename, any_hidden, others_visible, users: users.len() }
    }
}

/// Attaches the path menu to an Input (`input`) or Output selector of track `id`. A secondary
/// click opens it at the pointer; the context-menu key or Shift+F10 opens it from a focused
/// selector, with focus on its first entry, and Escape or a choice gives focus back.
pub(crate) fn path_context_menu(app: &mut SoundApp, resp: &egui::Response, id: TrackId, input: bool) {
    let ctx = resp.ctx.clone();
    let menu_id = resp.id.with("path-menu");
    let state_id = menu_id.with("opened");
    let was_open = Popup::is_id_open(&ctx, menu_id);
    let key =
        resp.has_focus() && !was_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Menu) || i.consume_key(Modifiers::SHIFT, Key::F10));
    let set = if resp.secondary_clicked() {
        let at = ctx.pointer_interact_pos().or(Some(resp.rect.left_bottom()));
        ctx.data_mut(|d| d.insert_temp(state_id, Opened { at, keyboard: false, focus_first: false }));
        Some(SetOpenCommand::Bool(true))
    } else if key {
        ctx.data_mut(|d| d.insert_temp(state_id, Opened { at: None, keyboard: true, focus_first: true }));
        Some(SetOpenCommand::Bool(true))
    } else if was_open && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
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
    let shown = popup.show(|ui| path_menu(app, ui, id, input, focus_first));
    if shown.is_some() {
        if let Some(o) = opened.filter(|o| o.focus_first) {
            ctx.data_mut(|d| d.insert_temp(state_id, Opened { focus_first: false, ..o }));
        }
    } else if let Some(o) = opened {
        ctx.data_mut(|d| d.remove::<Opened>(state_id));
        // A dialog the menu opened (Rename…) takes the focus instead.
        if o.keyboard && app.dialogs.open.is_none() {
            resp.request_focus();
        }
    }
}

/// The menu's entries; those that do not apply to the path are disabled.
fn path_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, input: bool, focus_first: bool) {
    let paths = PathActions::of(app, id, input);
    let used = paths.path.is_some() && paths.users > 0;
    let rename = ui.add_enabled(paths.rename.is_some(), egui::Button::new(crate::localization::text("Rename…")));
    // A disabled entry cannot take focus: the first enabled one does.
    if focus_first && paths.rename.is_some() {
        rename.request_focus();
    }
    if rename.clicked()
        && let Some((bus, old)) = &paths.rename
    {
        app.dialogs.open_rename_path(*bus, old);
        ui.close();
    }
    ui.separator();
    let entries = [
        ("Select tracks using this path", "track.select_using_path", used),
        ("Show tracks using this path", "track.show_using_path", used && paths.any_hidden),
        ("Show only tracks using this path", "track.show_only_using_path", used && (paths.any_hidden || paths.others_visible)),
    ];
    let mut focus_next = focus_first && paths.rename.is_none();
    for (label, cmd, enabled) in entries {
        let entry = ui.add_enabled(enabled, egui::Button::new(crate::localization::text(label)));
        if focus_next && enabled {
            entry.request_focus();
            focus_next = false;
        }
        if entry.clicked()
            && let Some(path) = &paths.path
        {
            if let Err(e) = app.run(cmd, json!({"path": path.to_param()})) {
                app.ui.status = crate::localization::error_text(&e);
            }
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
        app.run("track.output", json!({"tracks": [ids[0].0, ids[1].0], "output": "Drums"})).unwrap();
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
