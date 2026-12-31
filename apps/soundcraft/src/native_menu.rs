//! macOS system menu bar. All actions use the same menu dispatch as the egui host.
//!
//! Items show their command's shortcut as a key equivalent, but **keys stay with egui**: AppKit
//! runs an item's key equivalent before the window sees the key, which would skip the shortcut
//! rules in `shortcuts::handle` (text fields keep their keys, dialogs take none, Commands Focus).
//! So a key equivalent goes back to egui as the input its key-down would have been
//! ([`NativeMenu::raw_input`]), and only a click runs the item like an in-window menu click.
//!
//! AppKit also takes the key equivalent of a disabled item, and then nobody sees the key. So the
//! items are refreshed right after a frame that had a key press or a click
//! ([`NativeMenu::after_ui`]): ⌘V straight after ⌘C finds Paste enabled. And while a text field
//! has the keyboard the Edit items a text field handles ([`TEXT_EDIT`]) stay enabled, and choosing
//! one, by key or by click, gives the field its input rather than running the session's command.
//! The items whose key is one a field moves or deletes with (⌘⇧→ selects to the end of the row)
//! stay enabled too, so the field gets that key; a click on one still leaves the command to the
//! session. The items whose key the MIDI editor takes for its notes ([`shortcuts::midi_editor_takes_chord`]:
//! ⌘C, ⌘X, ⌘V, ⌘D, ⌘E, ⌘H) stay enabled while it has notes for them, so that egui gets the key; a click on
//! one still runs the session's command only when its own check passes. Copy also copies selected label
//! text when the session has nothing to copy. While Preferences is open, the items whose key is ⌘1 to
//! ⌘9 stay enabled too, so that its page switcher gets the key; a click on one does nothing there.
//!
//! Its unit tests are in `native_menu_tests.rs`: `tests/native_menu_appkit.rs` builds this file
//! without libtest's harness, where test helpers here would be dead code.
use muda::accelerator::Accelerator;
use muda::{CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use objc2::MainThreadMarker;
use objc2_app_kit::{NSApplication, NSEventModifierFlags, NSEventType, NSPasteboard};
use objc2_foundation::NSString;
use soundcraft_ui_egui::menus::dynamic::{self, Action, Contents, Entry};
use soundcraft_ui_egui::{SoundApp, keymap, localization, menus, shortcuts};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

struct Leaf {
    parent: Submenu,
    item: CheckMenuItem,
    command: Option<String>,
    path: String,
    /// English source label, the catalog key the item is relabelled from on a language switch.
    label: String,
    enabled: bool,
    checked: bool,
    /// The item's key equivalent, if it has one.
    chord: Option<(egui::Modifiers, egui::Key)>,
    /// Whether a text field does something of its own with that key equivalent ([`field_key`]).
    field_key: bool,
}

impl Leaf {
    /// Shows the shortcut the command has now in `shortcuts`, where it can be a key equivalent.
    fn show_shortcut(&mut self, shortcuts: &keymap::Rebinds) -> muda::Result<()> {
        let (chord, accelerator) = key_equivalent(shortcuts, self.command.as_deref()).unzip();
        self.chord = chord;
        self.field_key = chord.is_some_and(field_key);
        if accelerator.is_some() {
            return self.item.set_accelerator(accelerator);
        }
        // muda gives an item another key in place, but `set_accelerator(None)` leaves AppKit the old
        // one: an item that has a key no more is made again, with its id, where it was.
        let Some(at) = self.parent.items().iter().position(|i| i.id() == self.item.id()) else { return Ok(()) };
        let item = CheckMenuItem::with_id(self.item.id().clone(), self.item.text(), self.enabled, self.checked, None);
        self.parent.remove_at(at);
        self.parent.insert(&item, at)?;
        self.item = item;
        Ok(())
    }
}

/// The key equivalent of the shortcut `command` has in `shortcuts` on the Mac (⌘, is Preferences'), where it can be one.
fn key_equivalent(shortcuts: &keymap::Rebinds, command: Option<&str>) -> Option<((egui::Modifiers, egui::Key), Accelerator)> {
    let shortcut = shortcuts.shortcut_on(command?, true)?;
    Some((shortcuts::menu_key_equivalent(&shortcut)?, shortcut.parse().ok()?))
}

/// Whether a text field does something of its own with this chord: one it moves or deletes with, or one
/// of [`TEXT_EDIT`]'s, whichever command a person gave it to.
fn field_key(chord: (egui::Modifiers, egui::Key)) -> bool {
    shortcuts::text_navigation_chord(chord.1, chord.0) || TEXT_EDIT.iter().any(|c| text_edit_key(c) == Some(chord))
}

/// The key a text field knows a command of [`TEXT_EDIT`] by: its default, also when the command has
/// another shortcut now.
fn text_edit_key(command: &str) -> Option<(egui::Modifiers, egui::Key)> {
    keymap::default_of(command).and_then(shortcuts::menu_key_equivalent)
}

/// An item AppKit chose, read from its current event while it calls the handler: a key-down
/// (`Some` modifiers held, whether it is an auto-repeat, and the key if it is one that chooses the
/// highlighted item of the open menu, see [`choosing_key`]) or a click.
struct Chosen {
    id: MenuId,
    key_down: Option<(egui::Modifiers, bool, Option<egui::Key>)>,
}

/// The key a key-down with these characters (ignoring modifiers) is, when it is one that chooses the
/// highlighted item of an open menu: Return, Enter or Space. With ⌘ or ⌃ held it can still be
/// chosen that way, and is then not the key equivalent of the item it chose.
pub(crate) fn choosing_key(chars: &str) -> Option<egui::Key> {
    match chars {
        "\r" | "\u{3}" => Some(egui::Key::Enter),
        " " => Some(egui::Key::Space),
        _ => None,
    }
}

/// One of `menus::dynamic::SUBMENUS` (Open Recent, Instrument, Recall Track Preset): its Cocoa submenu, rebuilt
/// whenever what it should show changes.
struct Dynamic {
    /// Its index in `SUBMENUS`, and in what `dynamic::submenus` returns.
    index: usize,
    submenu: Submenu,
    /// What it shows now; `None` until first filled, and after a click.
    shown: Option<Contents>,
    actions: Vec<(MenuId, Action)>,
}

pub struct NativeMenu {
    menu: Menu,
    entries: Vec<Leaf>,
    /// Submenus and their English source titles, relabelled on a language switch.
    submenus: Vec<(Submenu, String)>,
    /// The custom Hide items (plain `MenuItem`s, not check entries) and their English source labels.
    plain_items: Vec<(MenuItem, String)>,
    /// muda's Services and Show All items and their English source labels.
    predefined_items: Vec<(PredefinedMenuItem, String)>,
    /// The interface language the menu bar is currently labelled in.
    labelled_in: localization::Language,
    dynamic: Vec<Dynamic>,
    events: Receiver<Chosen>,
    /// Items chosen by a click, run by `process`.
    clicks: Vec<MenuId>,
    /// Key equivalents not yet handed to egui by `raw_input`.
    keys: Vec<(egui::Key, egui::Modifiers)>,
    /// When `sync` last walked the entries; see `SYNC_EVERY`.
    last_sync: Option<std::time::Instant>,
    /// Whether a text field had the keyboard at the last `sync`.
    text_focused: bool,
    /// Whether a label had a text selection at the last `sync`.
    label_selected: bool,
    /// Whether Copy is enabled only for that selection: the session has nothing to copy.
    label_copy: bool,
    /// Whether the main window's input for this frame can change what the menu shows ([`acts`]).
    acted: bool,
    /// The person's shortcuts the items show.
    shortcuts: keymap::Rebinds,
    ctx: egui::Context,
    /// Key equivalents for a window other than the main one; see [`OtherViewports`].
    others: Arc<OtherViewports>,
}

/// Key equivalents chosen while another window, such as the Mix window, has the keyboard.
///
/// eframe runs the app's `raw_input_hook` for the main window and deferred viewports only, not for
/// an immediate viewport like the Mix window, so its keys wait here until eframe's viewport hook
/// gives that window's input ([`eframe::NativeOptions::viewport_hooks`]).
pub struct OtherViewports {
    pub(crate) waiting: Mutex<Vec<(Instant, egui::Key, egui::Modifiers)>>,
    /// The text a paste inserts: the general pasteboard's.
    pub(crate) paste_text: fn() -> Option<String>,
    /// Whether one of these windows had input that can change what the menu shows ([`acts`]).
    pub(crate) acted: AtomicBool,
    /// Whether a text field has the keyboard in the one that has it, at the last `sync`.
    pub(crate) text_focused: AtomicBool,
}

impl Default for OtherViewports {
    fn default() -> Self {
        Self { waiting: Mutex::default(), paste_text: pasteboard_text, acted: AtomicBool::new(false), text_focused: AtomicBool::new(false) }
    }
}

/// How long a key equivalent waits for the window that has the keyboard. The Mix window usually
/// takes it in the same frame; one that no window took by then is dropped rather than given late.
pub(crate) const KEY_WAIT: Duration = Duration::from_millis(500);

impl eframe::ViewportHooks for OtherViewports {
    fn raw_input(&self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if raw.viewport_id == egui::ViewportId::ROOT {
            return;
        }
        soundcraft_ui_egui::mix_window::separate_raw_input(ctx, raw);
        if acts(raw) {
            self.acted.store(true, Ordering::Relaxed);
        }
        if !raw.focused {
            return;
        }
        let now = Instant::now();
        let keys = std::mem::take(&mut *self.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for (_, key, modifiers) in keys.into_iter().filter(|(at, ..)| now.duration_since(*at) <= KEY_WAIT) {
            self.acted.store(true, Ordering::Relaxed);
            // The bare ⌘V in a text field. egui's `command_only` lets Control through. With no field
            // to type in it stays a key like the others, which pastes clips.
            if self.text_focused.load(Ordering::Relaxed) && key == egui::Key::V && modifiers.command_only() && !modifiers.ctrl {
                // As a key it would become a paste request (`shortcuts::clipboard_keys`), which eframe
                // runs only in a frame that paints its window by itself. An immediate viewport never
                // has one, so the text goes into the input here, cleaned as egui-winit cleans the
                // main window's paste.
                raw.events.extend((self.paste_text)().map(|text| text.replace("\r\n", "\n")).filter(|text| !text.is_empty()).map(egui::Event::Paste));
            } else {
                raw.events.extend(shortcuts::key_equivalent_input(key, modifiers));
            }
        }
    }
}

/// Whether `raw` has a key press, a click or a paste, which can change what the menu shows.
fn acts(raw: &egui::RawInput) -> bool {
    use egui::Event;
    raw.events.iter().any(|e| matches!(e, Event::Key { pressed: true, .. } | Event::PointerButton { .. } | Event::Paste(_)))
}

/// Gives `keys` to the main window when it has the keyboard, otherwise leaves them in `others`
/// for the window that has it ([`KEY_WAIT`]).
pub(crate) fn route_keys(others: &OtherViewports, raw: &mut egui::RawInput, keys: Vec<(egui::Key, egui::Modifiers)>) {
    let mut waiting = others.waiting.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if raw.focused {
        waiting.clear();
        raw.events.extend(keys.into_iter().flat_map(|(key, modifiers)| shortcuts::key_equivalent_input(key, modifiers)));
    } else {
        let now = Instant::now();
        waiting.extend(keys.into_iter().map(|(key, modifiers)| (now, key, modifiers)));
    }
}

/// The general pasteboard's text, if it has any.
fn pasteboard_text() -> Option<String> {
    // `NSPasteboardTypeString`'s value; reading the extern static itself would need `unsafe`.
    let plain_text = NSString::from_str("public.utf8-plain-text");
    NSPasteboard::generalPasteboard().stringForType(&plain_text).map(|text| text.to_string())
}

/// `sync` walks every menu leaf (~500), so it runs a few times a second rather than every frame,
/// and right after a key press, a click or a change of keyboard focus, or when a check row
/// (`menus::WINDOW_TOGGLES`) shows a stale tick.
const SYNC_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// The Edit commands a focused text field handles itself: undo and redo of its text, the clipboard
/// and selecting all of it.
const TEXT_EDIT: [&str; 6] = ["edit.undo", "edit.redo", "edit.cut", "edit.copy", "edit.paste", "edit.select_all"];

impl NativeMenu {
    /// Called on the UI thread after eframe has created NSApplication. `others` is the queue that
    /// eframe's viewport hook reads for the other windows; install the same one in
    /// [`eframe::NativeOptions::viewport_hooks`].
    pub fn new(app: &SoundApp, ctx: &egui::Context, others: Arc<OtherViewports>) -> muda::Result<Self> {
        // Label in the interface language: `text` reads the thread-local language, and the menu bar
        // is built outside the per-frame scope `logic` enters.
        let _language = localization::enter(app.ui.language);
        let menu = Menu::new();
        let (tx, events) = channel();
        let mut native = Self {
            menu,
            entries: Vec::new(),
            submenus: Vec::new(),
            plain_items: Vec::new(),
            predefined_items: Vec::new(),
            labelled_in: app.ui.language,
            dynamic: Vec::new(),
            events,
            clicks: Vec::new(),
            keys: Vec::new(),
            last_sync: None,
            text_focused: false,
            label_selected: false,
            label_copy: false,
            acted: false,
            shortcuts: app.ui.shortcuts.clone(),
            ctx: ctx.clone(),
            others,
        };
        let app_menu = Submenu::new("SoundCraft", true);
        native.add_item(app, &app_menu, "About SoundCraft", "", Some("window.about".into()))?;
        native.add_item(app, &app_menu, menus::SETTINGS_MENU_LABEL, "", Some("setup.preferences".into()))?;
        native.add_item(app, &app_menu, "Session Info", "", Some("window.session_info".into()))?;
        native.add_item(app, &app_menu, "Session Audio Health", "", Some("window.audio_health".into()))?;
        app_menu.append(&PredefinedMenuItem::separator())?;
        let services = PredefinedMenuItem::services(Some(localization::text("Services")));
        app_menu.append(&services)?;
        native.predefined_items.push((services, "Services".into()));
        app_menu.append(&PredefinedMenuItem::separator())?;
        // muda's own Hide items take ⌘H and ⌥⌘H, which are Heal Separation and Copy to Send.
        for (id, label) in [("hide", "Hide SoundCraft"), ("hide_others", "Hide Others")] {
            let item = MenuItem::with_id(id, localization::text(label), true, None);
            app_menu.append(&item)?;
            native.plain_items.push((item, label.into()));
        }
        let show_all = PredefinedMenuItem::show_all(Some(localization::text("Show All")));
        app_menu.append(&show_all)?;
        native.predefined_items.push((show_all, "Show All".into()));
        app_menu.append(&PredefinedMenuItem::separator())?;
        native.add_item(app, &app_menu, "Quit SoundCraft", "", Some("app.quit".into()))?;
        native.menu.append(&app_menu)?;
        let aliases = menus::ui_aliases();
        for root in menus::menu_tree(true) {
            let submenu = native.add_branch(app, &root, &aliases)?;
            if root.path == "Window" {
                // The check rows the in-window menu bar draws by hand below the tree's entries.
                submenu.append(&PredefinedMenuItem::separator())?;
                for (command, label) in menus::WINDOW_TOGGLES {
                    native.add_item(app, &submenu, label, "", Some((*command).into()))?;
                }
            }
            native.menu.append(&submenu)?;
        }
        native.menu.init_for_nsapp();
        let ctx = ctx.clone();
        MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
            // AppKit calls this on the main thread from the event that chose the item: a key
            // equivalent is a key-down, a click a mouse-up (or Return inside the open menu).
            let current = MainThreadMarker::new().and_then(|mtm| NSApplication::sharedApplication(mtm).currentEvent());
            let key_down = current.filter(|e| e.r#type() == NSEventType::KeyDown).map(|e| {
                let flags = e.modifierFlags();
                let cmd = flags.contains(NSEventModifierFlags::Command);
                let modifiers = egui::Modifiers {
                    alt: flags.contains(NSEventModifierFlags::Option),
                    ctrl: flags.contains(NSEventModifierFlags::Control),
                    shift: flags.contains(NSEventModifierFlags::Shift),
                    mac_cmd: cmd,
                    command: cmd,
                };
                let chars = e.charactersIgnoringModifiers().map(|chars| chars.to_string()).unwrap_or_default();
                (modifiers, e.isARepeat(), choosing_key(&chars))
            });
            if tx.send(Chosen { id: event.id, key_down }).is_ok() {
                ctx.request_repaint();
            }
        })));
        Ok(native)
    }

    fn add_branch(&mut self, app: &SoundApp, node: &menus::MenuNode, aliases: &[(&str, &str)]) -> muda::Result<Submenu> {
        let submenu = Submenu::new(localization::text(&node.label), true);
        self.submenus.push((submenu.clone(), node.label.clone()));
        for child in &node.children {
            if child.children.is_empty() {
                self.add_item(app, &submenu, &child.label, &child.path, menus::command_for_path(&child.path, aliases))?;
            } else {
                submenu.append(&self.add_branch(app, child, aliases)?)?;
            }
            // After its entry, leaf or submenu (`File > Open` is a submenu), as the egui menu bar
            // places it. Filled on the first `sync`.
            for (index, d) in dynamic::SUBMENUS.iter().enumerate().filter(|(_, d)| d.after == child.path) {
                let dynamic = Submenu::new(app.ui.language.text(d.label), false);
                submenu.append(&dynamic)?;
                self.dynamic.push(Dynamic { index, submenu: dynamic, shown: None, actions: Vec::new() });
            }
        }
        Ok(submenu)
    }

    fn add_item(&mut self, app: &SoundApp, parent: &Submenu, label: &str, path: &str, command: Option<String>) -> muda::Result<()> {
        let (enabled, checked) = menus::item_state(app, path, command.as_deref());
        // The shortcut the in-window menus show, where it can be a key equivalent.
        let (chord, accelerator) = key_equivalent(&self.shortcuts, command.as_deref()).unzip();
        let item = CheckMenuItem::new(localization::text(label), enabled, checked, accelerator);
        parent.append(&item)?;
        let field_key = chord.is_some_and(field_key);
        self.entries.push(Leaf { parent: parent.clone(), item, command, path: path.into(), label: label.into(), enabled, checked, chord, field_key });
        Ok(())
    }

    /// Sort what AppKit chose since the last call into key equivalents and clicks.
    fn drain(&mut self) {
        while let Ok(chosen) = self.events.try_recv() {
            // A choice changes state (and Cocoa flips the item's check mark): sync on the next pass.
            self.last_sync = None;
            let entry = self.entries.iter().find(|e| e.item.id() == &chosen.id);
            let key = entry.and_then(|e| e.chord).map(|(_, key)| key);
            let command = entry.and_then(|e| e.command.as_deref());
            let in_field = self.text_focused && command.is_some_and(|c| TEXT_EDIT.contains(&c));
            // A click on one of a focused text field's Edit items is its key for the field, and one
            // on Copy is ⌘C for a label's text when the session has nothing to copy.
            let text_key = command.filter(|c| in_field || (self.label_copy && *c == "edit.copy")).and_then(text_edit_key);
            // A key a text field uses itself, chosen while a field has the keyboard: the item is
            // enabled only so that the key reaches the field. Only the key goes to it; a click
            // leaves the session's command to `process`, which finds it disabled.
            let for_field = self.text_focused && entry.is_some_and(|e| e.field_key);
            match (chosen.key_down, key, text_key) {
                // Every key equivalent has ⌘ or ⌃, and is the key of its item: a key-down without
                // them is Return or Space in the open menu, and so is one with them held when
                // the key is not the item's (⌘Return on an item of another key), which are clicks.
                // An auto-repeat goes on only to a text field, as without the menu bar: of the
                // session's commands only the zooms repeat, and they have no item.
                (Some((modifiers, repeat, typed)), Some(key), _)
                    if (modifiers.command || modifiers.ctrl) && typed.is_none_or(|typed| typed == key) =>
                {
                    if !repeat || in_field || for_field {
                        self.keys.push((key, modifiers));
                    }
                }
                (_, _, Some((modifiers, key))) => self.keys.push((key, modifiers)),
                _ => self.clicks.push(chosen.id),
            }
        }
    }

    /// Before egui sees the main window's input for this frame: each key equivalent becomes the
    /// input its key-down would have been without the menu bar, in the main window when it has
    /// the keyboard, otherwise in the window that has it ([`OtherViewports`]).
    pub fn raw_input(&mut self, raw: &mut egui::RawInput) {
        self.drain();
        let keys = std::mem::take(&mut self.keys);
        route_keys(&self.others, raw, keys);
        self.acted |= acts(raw);
    }

    /// Run the items chosen by a click, like in-window menu clicks.
    pub fn process(&mut self, app: &mut SoundApp) {
        self.drain();
        for id in std::mem::take(&mut self.clicks) {
            if (id == "hide" || id == "hide_others")
                && let Some(mtm) = MainThreadMarker::new()
            {
                let ns = NSApplication::sharedApplication(mtm);
                if id == "hide" { ns.hide(None) } else { ns.hideOtherApplications(None) }
            } else if let Some(action) = self.dynamic.iter().flat_map(|d| &d.actions).find(|(item, _)| item == &id).map(|(_, a)| a.clone()) {
                // Cocoa flips a clicked item's check mark: rebuild from the app's state.
                for d in &mut self.dynamic {
                    d.shown = None;
                }
                dynamic::run(app, &action);
            } else if let Some(entry) = self.entries.iter().find(|e| e.item.id() == &id)
                && let Some(command) = &entry.command
                && menus::item_state(app, &entry.path, Some(command)).0
            {
                if menus::WINDOW_TOGGLES.iter().any(|(toggle, _)| toggle == command) {
                    // A check row: a click flips it, and the next `sync` shows the new state.
                    let _ = app.run(command, serde_json::json!({}));
                } else if entry.path.is_empty() && (command.starts_with("window.") || command == "setup.preferences") {
                    // Application-menu window entries open their window rather than toggling it.
                    let _ = app.run(command, serde_json::json!({"value": true}));
                } else {
                    menus::invoke_menu(app, command, &entry.path);
                }
            }
        }
    }

    /// After a frame's `ui`: when a key press or a click in this frame may have changed what is
    /// enabled, refresh now and once more in the next frame, for what it set off there. AppKit
    /// drops the key equivalent of an item still shown disabled, so ⌘V soon after ⌘C, or ⌘C soon
    /// after a selection, would otherwise be lost.
    pub fn after_ui(&mut self, app: &mut SoundApp) {
        let elsewhere = self.others.acted.swap(false, Ordering::Relaxed);
        if std::mem::take(&mut self.acted) || elsewhere {
            self.last_sync = None;
            self.sync(app);
            self.last_sync = None;
        }
    }

    /// Refresh after engine/control changes; avoid touching Cocoa items with unchanged state.
    pub fn sync(&mut self, app: &mut SoundApp) {
        let now = std::time::Instant::now();
        // The UI pass runs after this one, so a window closed by its own button changes a check
        // row's state only after the sync of that update: the next sync must not wait for the throttle.
        let stale_toggle = self.entries.iter().any(|e| {
            e.command.as_deref().is_some_and(|c| menus::WINDOW_TOGGLES.iter().any(|(toggle, _)| *toggle == c))
                && menus::item_state(app, &e.path, e.command.as_deref()).1 != e.checked
        });
        // A text field in the window that has the keyboard: the main window's, or another one's
        // (egui keeps focus per window, and a field keeps it while its window is in the back).
        let elsewhere = (app.ui.mix_separate && app.text_focused_in_other_window) || soundcraft_ui_egui::dialog_text_focused(&self.ctx);
        self.others.text_focused.store(elsewhere, Ordering::Relaxed);
        let text_focused = (self.ctx.input(|i| i.focused) && self.ctx.text_edit_focused()) || elsewhere;
        let label_selected = self.ctx.plugin::<egui::text_selection::LabelSelectionState>().lock().has_selection();
        if !stale_toggle
            && (text_focused, label_selected) == (self.text_focused, self.label_selected)
            && self.last_sync.is_some_and(|t| now.duration_since(t) < SYNC_EVERY)
        {
            return;
        }
        self.last_sync = Some(now);
        if self.shortcuts != app.ui.shortcuts {
            self.shortcuts = app.ui.shortcuts.clone();
            for entry in &mut self.entries {
                if key_equivalent(&self.shortcuts, entry.command.as_deref()).map(|(chord, _)| chord) != entry.chord
                    && let Err(e) = entry.show_shortcut(&self.shortcuts)
                {
                    log::warn!("menu bar: {e}");
                }
            }
        }
        self.text_focused = text_focused;
        self.label_selected = label_selected;
        self.label_copy = false;
        // `logic` has left its frame's language by now; the labels need it too.
        let _language = localization::enter(app.ui.language);
        // A language switch relabels the whole bar in place, keeping every item's event handler.
        let relabel = self.labelled_in != app.ui.language;
        if relabel {
            self.labelled_in = app.ui.language;
            for (submenu, key) in &self.submenus {
                submenu.set_text(localization::text(key));
            }
            for (item, key) in &self.plain_items {
                item.set_text(localization::text(key));
            }
            for (item, key) in &self.predefined_items {
                item.set_text(localization::text(key));
            }
        }
        for entry in &mut self.entries {
            let (mut enabled, checked) = menus::item_state(app, &entry.path, entry.command.as_deref());
            // A focused text field undoes, cuts, copies, pastes and selects its own text, and moves
            // and deletes with ⌘ or ⌃ held: those items stay enabled, or AppKit would take the key.
            enabled |= text_focused && (entry.command.as_deref().is_some_and(|c| TEXT_EDIT.contains(&c)) || entry.field_key);
            // The MIDI editor takes ⌘C, ⌘X, ⌘V, ⌘D, ⌘E and ⌘H for its notes, whatever the session's check
            // for the item says (Paste looks at the clips on the clipboard, not at copied notes).
            enabled |= entry.chord.is_some_and(|(modifiers, key)| shortcuts::midi_editor_takes_chord(app, key, modifiers, true));
            // Preferences picks a page with ⌘1 to ⌘9: Window › Transport (⌘1) and the like are disabled
            // while it is open, and AppKit would take those keys.
            enabled |= entry.chord.is_some_and(|(modifiers, key)| soundcraft_ui_egui::preferences::takes_page_chord(app, key, modifiers, true));
            // Keyboard Shortcuts takes any key as a new shortcut, also that of an item disabled now.
            enabled |= app.ui.show_shortcuts && entry.chord.is_some();
            // (a click on it is ⌘C, so not once a person gave that to another command)
            if label_selected && !enabled && entry.command.as_deref() == Some("edit.copy") && !keymap::given_away("Cmd+C") {
                enabled = true;
                self.label_copy = true;
            }
            // A focused text field's Undo and Redo are its own, not the session's last edit.
            let label = match entry.command.as_deref() {
                Some("edit.undo") if text_focused => Some(soundcraft_ui_egui::localization::text("Undo").to_owned()),
                Some("edit.redo") if text_focused => Some(soundcraft_ui_egui::localization::text("Redo").to_owned()),
                command => menus::live_label(app, command),
            };
            // A live label is already in the interface language, also when it did not change.
            if let Some(label) = label {
                if entry.item.text() != label {
                    entry.item.set_text(label);
                }
            } else if relabel {
                entry.item.set_text(localization::text(&entry.label));
            }
            // A check row's label follows the interface language, which can change while the app runs.
            if let Some((_, source)) = menus::WINDOW_TOGGLES.iter().find(|(toggle, _)| Some(*toggle) == entry.command.as_deref()) {
                let label = app.ui.language.text(source);
                if entry.item.text() != label {
                    entry.item.set_text(label);
                }
            }
            if enabled != entry.enabled {
                entry.item.set_enabled(enabled);
                entry.enabled = enabled;
            }
            // Cocoa toggles check items on click, including ordinary command items.
            if checked != entry.checked || entry.item.is_checked() != checked {
                entry.item.set_checked(checked);
                entry.checked = checked;
            }
        }
        let wanted = dynamic::submenus(app);
        for d in &mut self.dynamic {
            let Some(want) = wanted.get(d.index) else { continue };
            if d.shown.as_ref() != Some(want)
                && let Err(e) = d.rebuild(want)
            {
                log::warn!("menu bar: {e}");
            }
        }
    }
}

impl Dynamic {
    fn rebuild(&mut self, want: &Contents) -> muda::Result<()> {
        while self.submenu.remove_at(0).is_some() {}
        self.actions.clear();
        // Mark it shown first: a failure part way is logged once, not retried every sync.
        self.shown = Some(want.clone());
        self.submenu.set_text(literal(&want.title));
        self.submenu.set_enabled(want.enabled);
        append(&self.submenu, &want.entries, &mut self.actions)
    }
}

/// `text` as muda shows it: muda takes `&` as a mnemonic marker and drops it, so a session or
/// vendor called "R&B" would read "RB"; `&&` shows one `&`.
fn literal(text: &str) -> String {
    text.replace('&', "&&")
}

/// Adds `entries` to `parent`, noting the action of each item that has one.
fn append(parent: &Submenu, entries: &[Entry], actions: &mut Vec<(MenuId, Action)>) -> muda::Result<()> {
    for e in entries {
        match e {
            Entry::Item { label, enabled, checked, action } => {
                let item = CheckMenuItem::new(literal(label), *enabled, *checked, None);
                parent.append(&item)?;
                if let Some(a) = action {
                    actions.push((item.id().clone(), a.clone()));
                }
            }
            Entry::Submenu { label, entries } => {
                let sub = Submenu::new(literal(label), true);
                append(&sub, entries, actions)?;
                parent.append(&sub)?;
            }
            Entry::Separator => parent.append(&PredefinedMenuItem::separator())?,
        }
    }
    Ok(())
}

impl Drop for NativeMenu {
    fn drop(&mut self) {
        self.menu.remove_for_nsapp();
        MenuEvent::set_event_handler(None);
    }
}
