//! The in-window menu bar, drawn by the shared `craft_menu::MenuBarUi` from SoundCraft's menu catalog (`menus::tree`).
//!
//! The catalog stays SoundCraft's data: this module turns it into a `craft_menu::MenuBar` each frame and runs the row
//! that was picked. A picked row comes back from the runtime as a fired command (`FrameOutput::fired`), one frame
//! later, and `dispatch` runs it as a click on the old bar did.
//!
//! Every row carries its own parameters in its `CommandRef`: the bar keys a row by its command, and many catalog rows
//! run one command with different parameters (`menus::params_for`), so a bare id would give two rows one key.

use crate::SoundApp;
use crate::menus::{self, MenuNode};
use craft_keymap::{Chord, CommandRef};
use craft_menu::{Item, Menu, MenuBar, MenuBarUi, Node};
use craft_ui::contract::Tracked;
use serde_json::{Value, json};

/// The id of the rows that run no engine or UI command of their own (About, Clear Recent, the instrument picks); the
/// row's `row` parameter says what it does.
const APP_ROW: &str = "soundcraft.menu";

/// A catalog row: the command it runs and the menu path, which picks its parameters.
fn catalog_ref(id: &str, path: &str) -> CommandRef {
    CommandRef::with_params(id, json!({ "menu": path }))
}

fn app_row(row: &str, extra: Value) -> CommandRef {
    let mut params = json!({ "row": row });
    if let (Value::Object(p), Value::Object(e)) = (&mut params, extra) {
        p.extend(e);
    }
    CommandRef::with_params(APP_ROW, params)
}

fn text(s: &str) -> String {
    crate::localization::text(s).to_string()
}

fn chord(id: &str, mac: bool) -> Option<Chord> {
    let s = crate::keymap::shown(id, mac);
    (!s.is_empty()).then(|| Chord::parse(&s).ok()).flatten()
}

fn leaf(app: &SoundApp, n: &MenuNode, extra: &[(&str, &str)], mac: bool) -> Node {
    let id = menus::command_for_path(&n.path, extra);
    let (enabled, checked) = menus::item_state(app, &n.path, id.as_deref());
    let label = menus::live_label(app, id.as_deref()).unwrap_or_else(|| text(&n.label));
    // A row with no command is shown, disabled, under a key of its own.
    let command = match &id {
        Some(id) => catalog_ref(id, &n.path),
        None => app_row("none", json!({ "menu": n.path })),
    };
    let mut item = Item::new(command, label).enabled(enabled).key(n.path.clone());
    if checked {
        item = item.check(true);
    }
    if let Some(c) = id.as_deref().and_then(|id| chord(id, mac)) {
        item = item.shortcut(c);
    }
    if menus::says_not_available_yet(&n.path, id.as_deref()) {
        item = item.disabled_reason(text("Not available yet."));
    }
    Node::Item(item)
}

fn node(app: &SoundApp, n: &MenuNode, extra: &[(&str, &str)], mac: bool) -> Node {
    if n.children.is_empty() {
        return leaf(app, n, extra, mac);
    }
    let children = n.children.iter().map(|c| node(app, c, extra, mac)).collect();
    // A submenu whose rows are all disabled still opens, as on the old bar (ARA Plugins).
    Node::submenu(text(&n.label), children).keyed(n.path.clone()).open_with_disabled_children(true)
}

/// File › Open Recent: the recent sessions, newest first; a missing one shows, disabled, with "(missing)". A row's
/// command carries its place in the list too: the list can hold a path twice (a saved or set one is not made unique),
/// and the bar panics on two rows of one level on one command.
fn recent(app: &SoundApp, exists: &[bool]) -> Node {
    // A take being recorded refuses Open Session, so its rows are disabled too, as in the menu a host draws.
    let waits = app.engine.blocked_while_recording("session.open");
    let mut rows: Vec<Node> = app
        .ui
        .recent_sessions
        .iter()
        .enumerate()
        .map(|(i, path)| {
            let here = exists.get(i).copied().unwrap_or(true);
            let name = crate::dialogs::recent::label(path);
            let label = if here { name } else { crate::localized_format!("{}  (missing)", name) };
            let item = Item::new(app_row("open_recent", json!({ "path": path, "index": i })), label).enabled(here && !waits).tooltip(path.clone());
            let why =
                if here { format!("{path}\n{}", text("Stop recording first")) } else { crate::localized_format!("{path}\nnot found", path = path) };
            Node::Item(item.disabled_reason(why))
        })
        .collect();
    if rows.is_empty() {
        rows.push(Node::Item(Item::new(app_row("no_recent", Value::Null), text("No Recent Sessions")).enabled(false)));
    } else {
        rows.push(Node::Separator);
        rows.push(Node::Item(Item::new(app_row("clear_recent", Value::Null), text("Clear Recent"))));
    }
    // Closed while Preferences is open, as every other row.
    Node::submenu(text("Open Recent"), rows).keyed("File > Open Recent").open_with_disabled_children(true).enabled(!app.ui.show_preferences)
}

/// The content key of Track › Instrument, which the bar's drawer draws (`instrument_body`).
const INSTRUMENT: &str = "instrument";

/// The selected instrument track's editor rows (`row` id, label): Edit Parameters for a built-in instrument, and
/// Open or Close Plugin Editor for a plugin that has an editor.
fn editor_rows(app: &SoundApp, track: soundcraft_model::TrackId) -> Vec<(&'static str, &'static str)> {
    let slot = soundcraft_mix::INSTRUMENT_SLOT;
    let mut rows = Vec::new();
    let Some(current) = app.engine.session().track(track).and_then(|t| t.instrument.clone()) else { return rows };
    if !soundcraft_mix::is_third_party(&current.plugin) {
        rows.push(("instrument_params", "Edit Parameters…"));
    }
    if let Some(p) = &app.player
        && p.has_editor(track, slot)
    {
        rows.push(if p.editor_open(track, slot) { ("editor_close", "Close Plugin Editor") } else { ("editor_open", "Open Plugin Editor") });
    }
    rows
}

/// Track › Instrument. In the in-window bar its body is the app's (`instrument_body`): a search field over the
/// built-in and hosted instruments. These rows (the editor rows, then the built-in instruments) are the fallback where
/// nothing draws it, such as a menu bar the system draws.
fn instrument(app: &SoundApp) -> Node {
    let Some(track) = menus::instrument_track(app.engine.session()) else {
        return Node::Item(
            Item::new(app_row("instrument", Value::Null), text("Instrument")).enabled(false).disabled_reason(text("Select an instrument track")),
        );
    };
    // A submenu that closes itself would take the whole Track menu with it: an inactive track's is a disabled item.
    if app.engine.session().track(track).is_some_and(|t| t.inactive) {
        return Node::Item(
            Item::new(app_row("instrument", Value::Null), text("Instrument"))
                .enabled(false)
                .disabled_reason(text("Make the track active to use its instrument")),
        );
    }
    // A MIDI track whose instrument sits in an insert: only that instrument's name, changed in the insert.
    if let Some(name) = app.engine.session().track(track).and_then(crate::mix_window::midi_instrument_insert_name) {
        return Node::submenu(text("Instrument"), vec![Node::Item(Item::new(app_row("instrument", Value::Null), name).enabled(false))])
            .keyed("Track > Instrument")
            .open_with_disabled_children(true)
            .enabled(!app.ui.show_preferences);
    }
    let current = app.engine.session().track(track).and_then(|t| t.instrument.clone());
    let mut rows: Vec<Node> = editor_rows(app, track)
        .into_iter()
        .map(|(row, label)| Node::Item(Item::new(app_row(row, json!({ "track": track.0 })), text(label))))
        .collect();
    if !rows.is_empty() {
        rows.push(Node::Separator);
    }
    let built_in = soundcraft_dsp::plugins()
        .iter()
        .filter(|p| p.is_instrument)
        .map(|p| {
            let on = current.as_ref().is_some_and(|c| c.plugin == p.id);
            Node::Item(Item::new(app_row("instrument_pick", json!({ "track": track.0, "plugin": p.id })), p.name).check(on))
        })
        .collect();
    rows.push(Node::submenu(text("Built-in"), built_in).keyed("Track > Instrument > Built-in"));
    Node::submenu(text("Instrument"), rows).custom_content(INSTRUMENT).keyed("Track > Instrument").enabled(!app.ui.show_preferences)
}

/// At most this many instruments show under Track › Instrument; typing narrows the list to the rest.
const MAX_INSTRUMENT_ROWS: usize = 40;

/// The body of Track › Instrument in the in-window bar: a search field, then (until something is typed) the editor
/// rows, then the matching instruments, favorites first. Every row runs a command, so a pick reaches `dispatch` through
/// the runtime's output as other rows do. The bar may run this more than once a pass, so it uses craft-ui components
/// with a salt per row, never plain egui widgets with a fixed id (storytold/craft-libs#7197).
fn instrument_body(app: &mut SoundApp, ui: &mut egui::Ui) {
    use craft_ui::contract::{Bind, Props as _, Show as _};
    use craft_ui::menu::MenuItem;
    use craft_ui::text::TextField;
    let Some(track) = menus::instrument_track(app.engine.session()) else { return };
    let id = egui::Id::unique(("menubar-instrument", track.0));
    let frame = ui.ctx().cumulative_frame_nr();
    // Shown in the last frame or earlier in this one: still open. Otherwise it has just opened, so the search starts
    // empty and the plugin marks and the hosts' lists are read again.
    let kept = ui.data(|d| d.get_temp::<(u64, String)>(id));
    let opened = kept.as_ref().is_none_or(|(at, _)| at.saturating_add(1) < frame);
    let mut query = if opened { String::new() } else { kept.map(|(_, q)| q).unwrap_or_default() };
    let search = text("Search instruments…");
    TextField::search(search.clone(), Bind::bound(&mut query)).placeholder(search).id_salt("instrument-search").show(ui);
    let searching = !query.trim().is_empty();
    if !searching {
        // The current instrument's name heads the rows, as in the Mix window's picker.
        let current = app.engine.session().track(track).and_then(|t| t.instrument.as_ref()).and_then(|i| crate::mix_window::plugin_info(&i.plugin));
        if let Some(info) = current {
            MenuItem::heading(info.name).show(ui);
        }
        let editors = editor_rows(app, track);
        for (row, label) in &editors {
            MenuItem::command(app_row(row, json!({ "track": track.0 }))).label(text(label)).id_salt(*row).show(ui);
        }
        if !editors.is_empty() {
            ui.separator();
        }
        // Move to and Copy to: the other instrument tracks, under a heading each, as the Mix window's picker offers.
        let has_instrument = app.engine.session().track(track).is_some_and(|t| t.instrument.is_some());
        let targets = crate::mix_window::instrument_targets(app, track);
        if has_instrument && !targets.is_empty() {
            for (heading, copy) in [("Move to", false), ("Copy to", true)] {
                MenuItem::heading(text(heading)).show(ui);
                for (to, name) in &targets {
                    let command = app_row("instrument_transfer", json!({ "track": track.0, "to": to.0, "copy": copy }));
                    MenuItem::command(command).label(name.clone()).id_salt((heading, to.0)).show(ui);
                }
            }
            ui.separator();
        }
    }
    let (choices, unscanned) = crate::mix_window::instrument_choices(app, ui, id, &query, opened);
    for (plugin, label) in choices.iter().take(MAX_INSTRUMENT_ROWS) {
        let command = app_row("instrument_pick", json!({ "track": track.0, "plugin": plugin }));
        MenuItem::command(command).label(label.clone()).id_salt(plugin.clone()).show(ui);
    }
    if choices.is_empty() {
        MenuItem::heading(text("No matches")).show(ui);
    } else if choices.len() > MAX_INSTRUMENT_ROWS {
        let more = crate::localized_format!("{n} more: type to narrow the list", n = choices.len() - MAX_INSTRUMENT_ROWS);
        MenuItem::heading(more).show(ui);
    }
    // A host not scanned yet: its instruments show once its scan is done. While one runs the row gives way to its
    // progress, and frames keep coming for it. Where it would run in this process (no helper processes), a note above
    // the row says the window freezes until it ends.
    for format in unscanned {
        let clap = format == "CLAP";
        let (running, progress, in_process) = if clap {
            (soundcraft_clap_host::scan_running(), soundcraft_clap_host::scan_progress(), soundcraft_clap_host::scans_in_process())
        } else {
            (soundcraft_vst3_host::scan_running(), soundcraft_vst3_host::scan_progress(), soundcraft_vst3_host::scans_in_process())
        };
        if running {
            let (done, total) = progress.unwrap_or((0, 0));
            MenuItem::heading(crate::mix_window::scanning_text(done, total)).show(ui);
            ui.ctx().request_repaint_after(crate::mix_window::SCAN_REFRESH);
            continue;
        }
        if in_process {
            MenuItem::heading(crate::mix_window::in_process_scan_note()).show(ui);
        }
        let label = text(if clap { "Scan CLAP" } else { "Scan VST3" });
        MenuItem::command(app_row("scan", json!({ "format": format }))).label(label).id_salt(("scan", format)).show(ui);
    }
    ui.data_mut(|d| d.insert_temp(id, (frame, query)));
}

/// The content key of Track › Recall Track Preset, which the bar's drawer draws (`recall_preset_body`).
const RECALL_PRESET: &str = "recall_track_preset";

/// Track › Recall Track Preset and Recall Track Preset from File..., both for the selected tracks. The presets are
/// listed by the drawer, so the folder is read when the submenu opens and not each time the bar's model is built.
fn recall_preset(app: &SoundApp) -> [Node; 2] {
    let on = !app.ui.show_preferences && !app.engine.session().edit.selected_tracks.is_empty();
    let title = text("Recall Track Preset");
    let submenu = Node::submenu(title.clone(), vec![Node::heading(title)])
        .custom_content(RECALL_PRESET)
        .keyed("Track > Recall Track Preset")
        .open_with_disabled_children(true)
        .enabled(on);
    let file = Item::new(app_row("recall_preset_file", Value::Null), text("Recall Track Preset from File...")).enabled(on);
    [submenu, Node::Item(file)]
}

/// The body of Track › Recall Track Preset: a row for each preset in the Track Presets folder.
fn recall_preset_body(app: &SoundApp, ui: &mut egui::Ui) {
    use craft_ui::contract::{Props as _, Show as _};
    use craft_ui::menu::MenuItem;
    let (dir, names) = match crate::track_presets::listing(app, ui) {
        Ok(listed) => listed,
        Err(why) => {
            MenuItem::heading(why).show(ui);
            return;
        }
    };
    let tracks: Vec<u64> = app.engine.session().edit.selected_tracks.iter().map(|t| t.0).collect();
    for n in names.iter() {
        let path = dir.join(format!("{n}.json"));
        let command = app_row("recall_preset", json!({ "path": path.to_string_lossy(), "tracks": tracks }));
        MenuItem::command(command).label(n.clone()).id_salt(n.clone()).show(ui);
    }
}

/// The SoundCraft menu: About, Settings (macOS), updates, session info and Quit.
fn app_menu(app: &SoundApp, mac: bool) -> Menu {
    let on = !app.ui.show_preferences;
    let mut rows = vec![Node::Item(Item::new(app_row("about", Value::Null), text("About SoundCraft")).enabled(on))];
    if mac {
        let mut item =
            Item::new(app_row("preferences", Value::Null), text(menus::SETTINGS_MENU_LABEL)).enabled(on && menus::preferences_menu_enabled(app));
        if let Some(c) = chord("setup.preferences", true) {
            item = item.shortcut(c);
        }
        rows.push(Node::Item(item));
    }
    // Nightly has no in-app updater: ArtCraft Launcher installs and updates it.
    if app.update_services_allowed() {
        rows.push(Node::Item(Item::new(app_row("check_updates", Value::Null), text("Check for Updates…")).enabled(on)));
    }
    rows.extend([
        Node::Item(Item::new(app_row("session_info", Value::Null), text("Session Info")).enabled(on)),
        Node::Item(Item::new(app_row("audio_health", Value::Null), text("Session Audio Health")).enabled(on)),
        Node::Separator,
        Node::Item(Item::new(app_row("quit", Value::Null), text("Quit")).enabled(on)),
    ]);
    Menu::new(text("SoundCraft"), rows)
}

/// The whole bar for this frame, from the catalog and the app's state. `mac` picks the chords' spelling; `exists` says
/// which recent sessions are still there (`SoundApp::recent_exists`).
pub fn model(app: &SoundApp, mac: bool, exists: &[bool]) -> MenuBar {
    let extra = menus::ui_aliases();
    let on = !app.ui.show_preferences;
    let mut out = vec![app_menu(app, mac)];
    for root in menus::menu_tree(mac) {
        let mut children = Vec::new();
        for c in &root.children {
            children.push(node(app, c, &extra, mac));
            if c.path == "File > Open" {
                children.push(recent(app, exists));
            }
            if c.path == "Track > New..." {
                children.push(instrument(app));
            }
            if c.path == "Track > Save Track Preset..." {
                children.extend(recall_preset(app));
            }
        }
        if root.path == "AudioSuite" {
            children.push(Node::Separator);
            children.push(Node::heading(text("Processes selected clips offline")));
        }
        if root.path == "Window" {
            children.push(Node::Separator);
            let item = Item::new(app_row("mix_separate", Value::Null), text("Mix in Separate Window"))
                .check(app.ui.mix_separate)
                .enabled(on)
                .tooltip(text("Show Edit and Mix at once, e.g. one per monitor"));
            children.push(Node::Item(item));
            if menus::plugins_can_separate(app) {
                let item = Item::new(app_row("plugins_separate", Value::Null), text("Plugins in Separate Windows"))
                    .check(app.ui.plugins_separate)
                    .enabled(on)
                    .tooltip(text("Plugin windows can leave the main window, e.g. for a second monitor"));
                children.push(Node::Item(item));
            }
            if crate::video_window::separate_unsupported(app).is_none() {
                let item = Item::new(app_row("video_separate", Value::Null), text("Video in Separate Window"))
                    .check(app.ui.video_separate)
                    .enabled(on)
                    .tooltip(text("Show the picture in its own window, e.g. full screen on a second monitor"));
                children.push(Node::Item(item));
            }
        }
        out.push(Menu::new(text(&root.label), children));
    }
    MenuBar::new(out)
}

/// How long a bar with no menu open keeps its model before building it again: the pace of the macOS system menu's
/// walk (`SYNC_EVERY` in `apps/soundcraft/src/native_menu.rs`).
const MODEL_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// The bar's model as last built: when, from which session revision and for which platform.
pub(crate) struct ModelCache {
    at: web_time::Instant,
    revision: u64,
    mac: bool,
    bar: Tracked<MenuBar>,
}

/// Builds the bar's model again when it may be out of date, and replaces the kept one only when it changed, so the
/// shared bar keeps its revision and reuses its last drawing on idle frames. Walking every catalog leaf costs about 500
/// lookups, so it runs every frame only while a menu is open or the bar has focus, and in a frame with a click or a key
/// press (one may open a menu); otherwise after a session change, or every `MODEL_EVERY` for state outside the session.
fn refresh_model(app: &mut SoundApp, ctx: &egui::Context, mac: bool) {
    let now = app.clock_now();
    let live = craft_menu::bar::is_open(ctx)
        || craft_menu::bar::is_focused(ctx)
        || ctx.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })));
    let revision = app.engine.revision;
    let stale =
        app.menu_model.as_ref().is_none_or(|c| live || c.mac != mac || c.revision != revision || now.saturating_duration_since(c.at) >= MODEL_EVERY);
    if !stale {
        return;
    }
    let exists = app.recent_exists(Some(ctx));
    let fresh = model(app, mac, &exists);
    match &mut app.menu_model {
        Some(cache) => {
            cache.at = now;
            cache.revision = revision;
            cache.mac = mac;
            if *cache.bar != fresh {
                *cache.bar = fresh;
            }
        }
        None => app.menu_model = Some(ModelCache { at: now, revision, mac, bar: Tracked::new(fresh) }),
    }
}

/// Draws the bar: the shared menu titles on SoundCraft's own fill, with the session's name at the right.
pub fn show(app: &mut SoundApp, ui: &mut egui::Ui) {
    let t = crate::theme::Tokens::current();
    let mac = ui.ctx().os().is_mac();
    refresh_model(app, ui.ctx(), mac);
    // A dialog that holds back the shortcuts keeps F10, Alt and Alt with a letter from the bar too.
    let keyboard = !crate::shortcuts::shortcuts_held(app);
    // Out of the app while the bar draws, which borrows the app for the bodies of its own submenus.
    let Some(cache) = app.menu_model.take() else { return };
    let bar = &cache.bar;
    let frame = egui::Frame::NONE.fill(t.menu_bar).inner_margin(egui::Margin::symmetric(8, 2));
    egui::Panel::top("menu_bar").exact_size(24.0).frame(frame).show(ui, |ui| {
        // The drawer borrows the app only while the bar draws the body of a submenu of the app's.
        let picker = std::cell::RefCell::new(&mut *app);
        let draw = |key: &str, ui: &mut egui::Ui| {
            if key == INSTRUMENT {
                instrument_body(&mut picker.borrow_mut(), ui);
            } else if key == RECALL_PRESET {
                recall_preset_body(&picker.borrow(), ui);
            }
        };
        let out = MenuBarUi::new(bar).custom_content(&draw).keyboard(keyboard).show(ui);
        let title = format!(
            "{}{}  —  {}",
            app.engine.session().name,
            if app.engine.is_dirty() { " *" } else { "" },
            if app.ui.window == crate::MainWindow::Edit || app.ui.mix_separate {
                crate::localization::text("Edit")
            } else {
                crate::localization::text("Mix")
            }
        );
        // The session's name takes the room the titles leave, right-aligned, and gives way to them.
        let room = egui::Rect::from_min_max(egui::pos2(out.titles.right() + 16.0, ui.max_rect().top()), ui.max_rect().right_bottom());
        if room.width() > 0.0 {
            ui.scope_builder(egui::UiBuilder::new().max_rect(room).layout(egui::Layout::right_to_left(egui::Align::Center)), |ui| {
                ui.add(egui::Label::new(egui::RichText::new(title).color(t.text_dim)).truncate());
            });
        }
    });
    app.menu_model = Some(cache);
}

/// What the edit commands' state was built from, and the state built from it.
pub(crate) type KeptEditStates =
    ((Vec<(&'static str, bool, Option<String>)>, Vec<(&'static str, bool)>), craft_ui::contract::Tracked<craft_ui::runtime::commands::CommandStates>);

/// SoundCraft's own command state for the runtime: the enabled state and live label ("Undo Clear") of the edit
/// commands the runtime links into its edit set, without which it shows Undo disabled while the engine can undo; and
/// whether the bar leaves the Alt+letter shortcuts' keys to SoundCraft. Kept in `app.edit_states` with what it was built from, and replaced
/// only when that changed, so the runtime sees the same revision on idle frames.
pub(crate) fn edit_states(app: &mut SoundApp) -> &Tracked<craft_ui::runtime::commands::CommandStates> {
    use craft_ui::runtime::commands::{CommandState, CommandStates};
    let edit: Vec<(&'static str, bool, Option<String>)> = ["edit.undo", "edit.redo", "edit.cut", "edit.copy", "edit.paste", "edit.select_all"]
        .into_iter()
        .map(|id| (id, menus::item_state(app, "", Some(id)).0, menus::live_label(app, Some(id))))
        .collect();
    let key = (edit, alt_letter_commands(app));
    let kept = app.edit_states.take().filter(|(kept, _)| *kept == key).unwrap_or_else(|| {
        let mut states = CommandStates::new();
        for (id, enabled, label) in &key.0 {
            let mut state = CommandState::new().enabled(*enabled);
            if let Some(label) = label {
                state = state.title(label.clone());
            }
            states.set(CommandRef::new(*id), state);
        }
        // On Windows and Linux the bar takes Alt with a letter as a menu's access key unless an enabled command is
        // bound to it: SoundCraft's own Alt+letter shortcuts (Alt+L Loop Record, …) say they are enabled, so their key
        // goes on to `shortcuts::handle` as before, also where the command cannot run now and the key explains why.
        for (id, enabled) in &key.1 {
            states.set(CommandRef::new(*id), CommandState::new().enabled(*enabled));
        }
        (key, Tracked::new(states))
    });
    &app.edit_states.insert(kept).1
}

/// Whether a SoundCraft shortcut is a plain Alt+letter chord. On Windows and Linux the bar takes Alt with a letter as a
/// menu's access key unless the runtime's keymap binds an enabled command to it, so these few commands are the
/// keymap's (`palette::catalog`, with their state from `edit_states`). Their key still reaches `shortcuts::handle`,
/// which runs them as before.
pub(crate) fn is_alt_letter(shortcut: &str) -> bool {
    shortcut.strip_prefix("Alt+").is_some_and(|k| k.len() == 1 && k.chars().all(|c| c.is_ascii_alphabetic()))
}

/// The commands bound to a plain Alt+letter chord, with whether the bar leaves their key to SoundCraft: always, but while
/// Preferences is open (the bar's menus are shut then, and `shortcuts::handle` takes no shortcut). A command that cannot
/// run now (nothing selected for Transpose, a take being recorded) is still its shortcut's: the key opens its dialog or
/// says why it is refused (`menus::run_shortcut`), and must not fall to the bar as a menu's access key.
fn alt_letter_commands(app: &SoundApp) -> Vec<(&'static str, bool)> {
    let engine = soundcraft_engine::command_specs().iter().filter(|c| c.shortcut.is_some_and(is_alt_letter)).map(|c| c.id);
    let ui = menus::UI_COMMANDS.iter().filter(|c| c.3.is_some_and(is_alt_letter)).map(|c| c.0);
    let on = !app.ui.show_preferences;
    engine.chain(ui).map(|id| (id, on)).collect()
}

/// Runs the rows the bar fired last frame, from the runtime's frame output (`FrameOutput::fired`).
pub(crate) fn take_fired(app: &mut SoundApp, fired: &[craft_ui::runtime::commands::Fired]) {
    // The Alt+letter shortcuts fire here too (see `is_alt_letter`), but their key also reaches `shortcuts::handle`,
    // which runs them: only the bar's rows are taken.
    let rows: Vec<CommandRef> = fired.iter().filter(|f| is_menu_row(&f.command)).map(|f| f.command.clone()).collect();
    run_rows(app, &rows);
}

/// Runs picked rows, once each.
fn run_rows(app: &mut SoundApp, rows: &[CommandRef]) {
    if rows.is_empty() {
        return;
    }
    // Run now, at the start of the frame after the pick and before `logic` drains the control channel, so a request
    // sent after a scripted click sees what the row did. A row an agent's input picked runs in that agent's folders,
    // which `release_agent_input` leaves in place for this and `end_agent_input` lets go of right after.
    let roots = app.agent_input_roots.clone();
    let _language = crate::localization::enter(app.ui.language);
    // Inside the guard the host gives the UI pass: a panic in a row's handler autosaves a dirty session and the app
    // carries on, as it did when the row ran in `ui`. `confine` restores the roots as the panic unwinds through it.
    soundcraft_engine::file_access::confine(roots.as_ref(), || {
        app.guarded(|app| {
            for command in rows {
                dispatch(app, command);
            }
        });
    });
}

/// Whether a fired command is one of the bar's rows (a catalog row with its menu path, or an app row).
fn is_menu_row(command: &CommandRef) -> bool {
    command.id == APP_ROW || command.params.get("menu").is_some_and(Value::is_string)
}

/// Runs a picked row as a click on it did on the old bar.
pub fn dispatch(app: &mut SoundApp, command: &CommandRef) {
    if command.id != APP_ROW {
        if let Some(path) = command.params.get("menu").and_then(Value::as_str) {
            menus::invoke_menu(app, &command.id, path);
        }
        return;
    }
    let p = &command.params;
    let track = || p.get("track").and_then(Value::as_u64).map(soundcraft_model::TrackId);
    match p.get("row").and_then(Value::as_str).unwrap_or_default() {
        "about" => app.ui.show_about = true,
        "preferences" => {
            let _ = app.run("setup.preferences", json!({ "value": true }));
        }
        "check_updates" => {
            let _ = app.run("app.checkForUpdates", json!({}));
        }
        "session_info" => app.ui.show_session_info = true,
        "audio_health" => {
            let _ = app.run("window.audio_health", json!({ "value": true }));
        }
        "quit" => {
            let _ = crate::dialogs::run_or_ask(app, "app.quit", json!({}));
        }
        "mix_separate" => {
            let value = !app.ui.mix_separate;
            let _ = menus::run_ui_command(app, "window.mix_separate", &json!({ "value": value }));
        }
        "plugins_separate" => {
            let value = !app.ui.plugins_separate;
            let _ = menus::run_ui_command(app, "window.plugins_separate", &json!({ "value": value }));
        }
        "video_separate" => {
            let value = !app.ui.video_separate;
            let _ = menus::run_ui_command(app, "window.video_separate", &json!({ "value": value }));
        }
        "open_recent" => {
            if let Some(path) = p.get("path").and_then(Value::as_str) {
                crate::dialogs::recent::open_session(app, path);
            }
        }
        "clear_recent" => crate::dialogs::recent::clear(app),
        "recall_preset" => {
            // A refusal is on the status line already (`SoundApp::run`).
            let _ = app.run("track.load_preset", json!({ "path": p["path"], "tracks": p["tracks"] }));
        }
        "recall_preset_file" => crate::track_presets::open_recall(app),
        "instrument_pick" => {
            if let (Some(track), Some(plugin)) = (track(), p.get("plugin").and_then(Value::as_str)) {
                crate::mix_window::pick_instrument(app, track, plugin);
            }
        }
        "instrument_params" => {
            if let Some(track) = track() {
                app.show_plugin_window((track, soundcraft_mix::INSTRUMENT_SLOT), false);
            }
        }
        "instrument_transfer" => {
            let to = p.get("to").and_then(Value::as_u64).map(soundcraft_model::TrackId);
            let copy = p.get("copy").and_then(Value::as_bool).unwrap_or(false);
            if let (Some(track), Some(to)) = (track(), to) {
                // A refusal is on the status line already (`SoundApp::run`).
                let _ = crate::mix_window::drop_instrument(app, crate::state::InstrumentDrag { track }, to, copy);
            }
        }
        // In the background where helper processes can scan, as the Mix window's picker does (without them it runs on
        // this thread, and the row's note said so). The scan is followed (`menus::dynamic::follow_scans`), so frames
        // keep coming until it ends and the picker shows its progress and then the list.
        "scan" => match p.get("format").and_then(Value::as_str) {
            Some("CLAP") => {
                app.menu_scans.clap = true;
                soundcraft_clap_host::scan_in_background();
            }
            Some("VST3") => {
                app.menu_scans.vst3 = true;
                soundcraft_vst3_host::scan_in_background();
            }
            _ => {}
        },
        "editor_open" | "editor_close" => {
            if let (Some(track), Some(player)) = (track(), &app.player) {
                let slot = soundcraft_mix::INSTRUMENT_SLOT;
                if p["row"] == "editor_close" {
                    player.close_editor(track, slot);
                } else if let Err(e) = app.open_own_editor((track, slot)) {
                    app.ui.status = crate::localization::error_text(&e.to_string()).to_string();
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn rows<'a>(nodes: &'a [Node], level: &str, out: &mut Vec<(String, &'a Item)>) {
        for n in nodes {
            match n {
                Node::Item(item) => out.push((level.to_string(), item)),
                Node::Submenu { label, children, .. } => rows(children, &format!("{level} > {label}"), out),
                _ => {}
            }
        }
    }

    /// A window whose pass is repeated right after it answers a scripted click, when `ui.inspect` is asked too.
    struct ClickRig {
        app: SoundApp,
        /// Whether the clicked row has run.
        ran: fn(&SoundApp) -> bool,
        agent: Option<std::sync::Arc<crate::control::AgentScope>>,
        click: Option<std::sync::mpsc::Receiver<Value>>,
        tx: std::sync::mpsc::Sender<crate::control::ControlRequest>,
        /// The request sent after the click's answer, and whether the row had run when it was answered.
        after: Option<std::sync::mpsc::Receiver<Value>>,
        saw_row: Option<bool>,
        repeated: bool,
    }

    /// Clicks through `menus`, then clicks `row` as `agent` would.
    fn click_row_in_a_repeated_pass(
        mut app: SoundApp,
        (menus, row): (&[&str], &str),
        agent: Option<std::sync::Arc<crate::control::AgentScope>>,
        ran: fn(&SoundApp) -> bool,
    ) -> ClickRig {
        use egui_kittest::{Harness, kittest::Queryable};
        let (tx, rx) = std::sync::mpsc::channel();
        app.control_rx = Some(rx);
        let rig = ClickRig { app, ran, agent, click: None, tx, after: None, saw_row: None, repeated: false };
        let mut h =
            Harness::builder().with_context_setup(crate::framework::install_headless_linux).with_size(egui::vec2(1400.0, 2000.0)).build_ui_state(
                |ui, rig: &mut ClickRig| {
                    let ctx = ui.ctx().clone();
                    rig.repeated |= rig.after.is_some() && rig.saw_row.is_none() && ctx.current_pass_index() > 0;
                    rig.app.logic(&ctx);
                    if rig.saw_row.is_none() && rig.after.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
                        rig.saw_row = Some((rig.ran)(&rig.app));
                    }
                    rig.app.ui(ui);
                    if rig.click.as_ref().is_some_and(|rx| rx.try_recv().is_ok()) {
                        rig.click = None;
                        let (mut request, answer) = crate::control::ControlRequest::new("ui.inspect", json!({}));
                        request.agent = rig.agent.clone();
                        rig.tx.send(request).unwrap();
                        rig.after = Some(answer);
                        ctx.request_discard("the pass that applied the click is repeated");
                    }
                },
                rig,
            );
        let step = |h: &mut Harness<'_, ClickRig>| {
            let mut raw = std::mem::take(h.input_mut());
            let ctx = h.ctx.clone();
            h.state_mut().app.raw_input_hook(&ctx, &mut raw);
            h.state_mut().app.before_input(&ctx, &raw);
            *h.input_mut() = raw;
            h.step();
        };
        (0..4).for_each(|_| step(&mut h));
        for menu in menus {
            let at = h.get_by_role_and_label(egui::accesskit::Role::MenuItem, menu).rect().center();
            h.input_mut().events.push(egui::Event::PointerMoved(at));
            for pressed in [true, false] {
                step(&mut h);
                let button = egui::PointerButton::Primary;
                h.input_mut().events.push(egui::Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::NONE });
            }
            (0..4).for_each(|_| step(&mut h));
        }
        let at = h.get_by_label(row).rect().center();
        let (mut request, answer) = crate::control::ControlRequest::new("ui.click", json!({"x": at.x, "y": at.y}));
        request.agent = h.state().agent.clone();
        h.state().tx.send(request).unwrap();
        h.state_mut().click = Some(answer);
        (0..12).for_each(|_| step(&mut h));
        let rig = h.into_state();
        assert!(rig.repeated, "the pass was repeated after the click's answer");
        rig
    }

    /// egui may repeat the pass a scripted click was applied in. A request sent once the click was answered still waits
    /// for the row the click picked, which runs once, at the start of the next frame.
    #[test]
    fn a_request_in_a_repeated_pass_waits_for_the_picked_row() {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let row = (&["Window"][..], "Mix in Separate Window");
        let rig = click_row_in_a_repeated_pass(app, row, None, |app| app.ui.mix_separate);
        assert_eq!(rig.saw_row, Some(true), "the request ran before the row");
        assert!(rig.app.ui.mix_separate, "the row ran once");
    }

    /// The same with an agent's click on a recent session: it is refused outside the agent's folders and opens inside
    /// them, before the agent's next request runs, and the folders are let go of afterwards.
    #[test]
    fn an_agents_click_on_a_recent_session_stays_in_its_folders_through_a_repeated_pass() {
        use soundcraft_engine::file_access::AutomationRoots;
        let dir = std::env::temp_dir().join(format!("sc-menubar-agent-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let inside = AutomationRoots::new(&[dir.as_path()], &[]).unwrap().unwrap();
        for (roots, opens) in [(AutomationRoots::none(), false), (inside, true)] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            app.run("session.save_as", json!({ "path": dir.join("picked.scraft"), "replace": true })).unwrap();
            app.run("track.new", json!({})).unwrap();
            app.run("session.save_as", json!({ "path": dir.join("other.scraft"), "replace": true })).unwrap();
            let agent = std::sync::Arc::new(crate::control::AgentScope { roots, folders: json!([]) });
            let done: fn(&SoundApp) -> bool = |app| app.engine.session().tracks.is_empty() || app.ui.status.contains("picked.scraft");
            let picked = dir.join("picked.scraft").to_string_lossy().into_owned();
            let label = crate::dialogs::recent::label(&picked);
            app.ui.recent_sessions = vec![picked];
            let rig = click_row_in_a_repeated_pass(app, (&["File", "Open Recent"], &label), Some(agent), done);
            assert_eq!(rig.saw_row, Some(true), "the agent's next request ran before the row");
            assert_eq!(rig.app.engine.session().tracks.is_empty(), opens, "{}", rig.app.ui.status);
            assert!(rig.app.agent_input_roots.is_none(), "the folders are let go of");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A recent session an agent's input picks opens only from that agent's folders.
    #[test]
    fn a_picked_recent_session_outside_the_agents_folders_is_refused() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let dir = std::env::temp_dir().join(format!("sc-menubar-roots-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("outside.scraft");
        app.run("session.save_as", json!({ "path": path })).unwrap();
        app.run("track.new", json!({})).unwrap();
        app.run("session.save_as", json!({ "path": dir.join("other.scraft") })).unwrap();
        let row = CommandRef::with_params(APP_ROW, json!({ "row": "open_recent", "path": path }));
        let tracks = |app: &SoundApp| app.engine.session().tracks.len();
        app.agent_input_roots = Some(soundcraft_engine::file_access::AutomationRoots::none());
        run_rows(&mut app, std::slice::from_ref(&row));
        assert_eq!(tracks(&app), 1, "opened outside the agent's folders");
        assert!(app.ui.status.contains("outside.scraft"), "{}", app.ui.status);
        app.agent_input_roots = None;
        run_rows(&mut app, std::slice::from_ref(&row));
        assert_eq!(tracks(&app), 0, "the person's own pick opens it");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Idle frames keep the bar's model and its revision, so the shared bar can reuse its drawing; a session change
    /// shows on the next frame, and the periodic rebuild replaces the model only when it changed.
    /// The instrument a track already has, picked again, keeps its settings, as in the Mix window's picker.
    #[test]
    fn picking_the_current_instrument_again_changes_nothing() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("track.new", json!({ "kind": "instrument" })).unwrap();
        let track = app.engine.session().tracks[0].id;
        let row = CommandRef::with_params(APP_ROW, json!({ "row": "instrument_pick", "track": track.0, "plugin": "sampler" }));
        dispatch(&mut app, &row);
        assert_eq!(app.engine.session().tracks[0].instrument.as_ref().map(|i| i.plugin.as_str()), Some("sampler"));
        let revision = app.engine.revision;
        dispatch(&mut app, &row);
        assert_eq!(app.engine.revision, revision);
    }

    #[test]
    fn idle_frames_keep_the_menu_model() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let ctx = egui::Context::default();
        let revision = |app: &SoundApp| app.menu_model.as_ref().expect("built").bar.revision();
        refresh_model(&mut app, &ctx, false);
        let first = revision(&app);
        refresh_model(&mut app, &ctx, false);
        assert_eq!(revision(&app), first, "an idle frame keeps the model");
        // Past the idle pace with nothing changed: built again, but the same model keeps its revision.
        let cache = app.menu_model.as_mut().expect("built");
        cache.at = cache.at.checked_sub(MODEL_EVERY).expect("clock past the pace");
        refresh_model(&mut app, &ctx, false);
        assert_eq!(revision(&app), first, "an unchanged model keeps its revision");
        let undo = |app: &SoundApp| {
            let bar = &app.menu_model.as_ref().expect("built").bar;
            let mut all = Vec::new();
            for menu in &bar.menus {
                rows(&menu.children, &menu.title, &mut all);
            }
            all.iter().find(|(_, item)| item.command.id == "edit.undo").map(|(_, item)| item.label.clone())
        };
        let before = undo(&app);
        app.engine.execute("track.new", &json!({})).unwrap();
        refresh_model(&mut app, &ctx, false);
        assert_ne!(revision(&app), first, "a session change replaces the model at once");
        assert_ne!(undo(&app), before, "Undo names the new step");
        // Same check for the runtime's edit states.
        let states = edit_states(&mut app).revision();
        assert_eq!(edit_states(&mut app).revision(), states, "unchanged edit states keep their revision");
        app.engine.execute("edit.undo", &json!({})).unwrap();
        assert_ne!(edit_states(&mut app).revision(), states, "an undo changes Undo's state");
    }

    /// A recent list that holds a path twice (a saved or set list is not made unique) still gives each row its own
    /// command, and each row opens its path.
    #[test]
    fn a_path_twice_in_the_recent_list_gives_two_distinct_rows() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.recent_sessions = vec!["/nowhere/a.scraft".into(), "/nowhere/a.scraft".into()];
        let node = recent(&app, &[true, true]);
        let Node::Submenu { children, .. } = node else { panic!("a submenu") };
        let mut all = Vec::new();
        rows(&children, "Open Recent", &mut all);
        let opens: Vec<_> = all.iter().filter(|(_, i)| i.command.params["row"] == "open_recent").collect();
        assert_eq!(opens.len(), 2);
        assert_ne!(opens[0].1.command, opens[1].1.command, "one command each");
        assert!(opens.iter().all(|(_, i)| i.command.params["path"] == "/nowhere/a.scraft"));
    }

    /// The bar keys a row by its command: two rows of one level on the same `CommandRef` panic when the menu opens.
    #[test]
    fn no_level_has_two_rows_on_one_command() {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        for mac in [false, true] {
            let bar = model(&app, mac, &[]);
            for menu in &bar.menus {
                let mut all = Vec::new();
                rows(&menu.children, &menu.title, &mut all);
                let mut seen: HashMap<(String, String, String), &str> = HashMap::new();
                for (level, item) in all {
                    let key = (level.clone(), item.command.id.clone(), item.command.params.to_string());
                    if let Some(other) = seen.insert(key, &item.label) {
                        panic!("{level}: `{other}` and `{}` run the same command {:?}", item.label, item.command);
                    }
                }
            }
        }
    }

    /// Every catalog row the bar shows runs through the same path as the old bar's click.
    #[test]
    fn catalog_rows_dispatch_to_their_menu_path() {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let bar = model(&app, false, &[]);
        let mut all = Vec::new();
        for menu in &bar.menus {
            rows(&menu.children, &menu.title, &mut all);
        }
        let catalog: Vec<_> = all.iter().filter(|(_, i)| i.command.id != APP_ROW).collect();
        assert!(!catalog.is_empty());
        for (_, item) in catalog {
            assert!(is_menu_row(&item.command), "{} has no menu path", item.label);
        }
    }
}
