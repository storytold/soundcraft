//! The shortcuts a person changed (#2080). The defaults stay where they are written: the command
//! registry's `shortcut` strings and [`crate::menus::UI_COMMANDS`]. What is kept here is only the
//! difference, by command id: the chords a command has instead of its default, or none.
//!
//! A changed chord wins over everything else on that key: over another command's default (which
//! then shows no shortcut) and over the keys [`crate::shortcuts`] gives a meaning of its own.
//! The keys a changed command had by default are let go: they run only a command that still has
//! them, not what `shortcuts` does with them by itself (it answers Cmd+= itself, for one).
//!
//! The changes live in the saved UI state ([`crate::UiState::shortcuts`]), so `ui.set` and
//! `ui.inspect` reach them. Drawing code that has only a command id asks [`shortcut_of`], which
//! reads the copy [`sync`] keeps for this thread.

use crate::shortcuts::parse;
use egui::{Key, Modifiers};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

/// Command id → the chords it has instead of its default, in the registry's form
/// ("Cmd+Shift+X"). An empty list: the command has no shortcut.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Rebinds(pub BTreeMap<String, Vec<String>>);

thread_local! {
    static CURRENT: RefCell<Rc<Rebinds>> = RefCell::new(Rc::new(Rebinds::default()));
}

/// Make `rebinds` what [`shortcut_of`] and [`rebound_command`] answer from on this thread. Cheap
/// when nothing changed.
pub fn sync(rebinds: &Rebinds) {
    CURRENT.with(|c| {
        if **c.borrow() != *rebinds {
            *c.borrow_mut() = Rc::new(rebinds.clone());
        }
    });
}

fn current() -> Rc<Rebinds> {
    CURRENT.with(|c| Rc::clone(&c.borrow()))
}

/// Every command that can have a shortcut: id, label, menu path and default shortcut.
pub fn commands() -> impl Iterator<Item = (&'static str, &'static str, String, Option<&'static str>)> {
    let engine = soundcraft_engine::command_specs().iter().map(|c| (c.id, c.label, c.menu.join(" > "), c.shortcut));
    let windows = crate::menus::UI_COMMANDS.iter().map(|c| (c.0, c.1, if c.2.is_empty() { window_menu(c.0) } else { c.2.to_string() }, c.3));
    engine.chain(windows)
}

/// The menu a window command is in when its own entry names none: the path of its menu item
/// without the item.
fn window_menu(id: &str) -> String {
    let item = crate::menus::MENU_WINDOWS.iter().find(|(_, command)| *command == id);
    item.and_then(|(path, _)| path.rsplit_once(" > ")).map(|(menu, _)| menu.to_owned()).unwrap_or_default()
}

/// The shortcut a command has before any change.
pub fn default_of(id: &str) -> Option<&'static str> {
    soundcraft_engine::find_command(id).map_or_else(|| crate::menus::UI_COMMANDS.iter().find(|c| c.0 == id).and_then(|c| c.3), |c| c.shortcut)
}

/// Whether one shortcut can run `id`. It cannot run a command that needs a choice: one whose default keys are a
/// family ("F5-F9" picks the tool by the key), or whose menu items each run it with their own choice (a rating, a
/// ruler). Such a command keeps the keys it has.
pub fn takes_keys(id: &str) -> bool {
    let one_chord = default_of(id).is_none_or(|keys| parse(keys).is_some());
    one_chord && crate::menus::params_for("", id).as_object().is_none_or(serde_json::Map::is_empty)
}

/// What the person is told when they ask for the keys of a command [`takes_keys`] refuses.
pub fn fixed_keys(id: &str) -> String {
    crate::localized_format!("The keys of {command} are fixed: one shortcut cannot say which of its choices to run.", command = label_of(id))
}

/// The id as the registry holds it, for a command that exists.
fn known(id: &str) -> Option<&'static str> {
    soundcraft_engine::find_command(id).map(|c| c.id).or_else(|| crate::menus::UI_COMMANDS.iter().find(|c| c.0 == id).map(|c| c.0))
}

/// Whether two shortcut strings are the same keys. Strings that name no single chord ("F1-F4")
/// are the same only when they are equal.
pub fn same_chord(a: &str, b: &str) -> bool {
    match (parse(a), parse(b)) {
        (Some(x), Some(y)) => x == y,
        _ => a == b,
    }
}

impl Rebinds {
    /// The first shortcut `id` has now: its changed one, or its default unless another command
    /// was given those keys.
    pub fn shortcut_of(&self, id: &str) -> Option<String> {
        if let Some(chords) = self.0.get(id) {
            return chords.first().cloned();
        }
        default_of(id).filter(|d| self.taker_of(d, id).is_none()).map(str::to_owned)
    }

    /// The command, other than `but`, that was given `chord` by a change.
    fn taker_of(&self, chord: &str, but: &str) -> Option<&str> {
        self.0.iter().find(|(id, chords)| id.as_str() != but && chords.iter().any(|c| same_chord(c, chord))).map(|(id, _)| id.as_str())
    }

    /// The command, other than `but`, that `chord` runs now: one that was given it, else the one
    /// whose default it is and that was not changed.
    pub fn holder_of(&self, chord: &str, but: &str) -> Option<&'static str> {
        if let Some(id) = self.taker_of(chord, but) {
            return known(id);
        }
        commands().find(|(id, _, _, default)| *id != but && !self.0.contains_key(*id) && default.is_some_and(|d| same_chord(d, chord))).map(|c| c.0)
    }

    /// Give `id` the shortcut `chord`, or none. A command that had those keys by a change loses
    /// them; one that has them by default is left as it is and shows none while `id` has them.
    /// Setting a command's default clears its change. Fails for an unknown command or a string
    /// that is no chord.
    pub fn set(&mut self, id: &str, chord: Option<&str>) -> Result<(), String> {
        let id = known(id).ok_or_else(|| format!("no command `{id}`"))?;
        if !takes_keys(id) {
            return Err(fixed_keys(id));
        }
        let Some(chord) = chord else {
            if default_of(id).is_some() {
                self.0.insert(id.to_owned(), Vec::new());
            } else {
                self.0.remove(id);
            }
            return Ok(());
        };
        let (mods, key) = parse(chord).ok_or_else(|| format!("`{chord}` is not a shortcut: write it like Cmd+Shift+X"))?;
        let chord = chord_text(mods, key);
        for chords in self.0.values_mut() {
            chords.retain(|c| !same_chord(c, &chord));
        }
        // A command left with nothing by that and with no default has no change to keep.
        self.0.retain(|other, chords| !chords.is_empty() || default_of(other).is_some());
        if default_of(id).is_some_and(|d| same_chord(d, &chord)) {
            self.0.remove(id);
        } else {
            self.0.insert(id.to_owned(), vec![chord]);
        }
        Ok(())
    }

    /// Give `id` its default back, or every command when `id` is `None`.
    pub fn reset(&mut self, id: Option<&str>) {
        match id {
            Some(id) => {
                self.0.remove(id);
            }
            None => self.0.clear(),
        }
    }

    /// Whether `id` has something other than its default.
    pub fn is_changed(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    /// The command a changed chord runs for this key press.
    fn rebound_command(&self, matches: impl Fn(Modifiers, Key) -> bool) -> Option<&'static str> {
        self.0.iter().find(|(_, chords)| chords.iter().filter_map(|c| parse(c)).any(|(m, k)| matches(m, k))).and_then(|(id, _)| known(id))
    }
}

/// The shortcut `id` has now, on this thread's [`sync`]ed changes.
pub fn shortcut_of(id: &str) -> Option<String> {
    current().shortcut_of(id)
}

/// The command a changed chord runs for a key press that `matches` tells from a chord's keys.
pub fn rebound_command(matches: impl Fn(Modifiers, Key) -> bool) -> Option<&'static str> {
    current().rebound_command(matches)
}

/// Whether a key press that `matches` tells from a chord's keys is the default of a command that
/// was changed: those keys were let go, so they no longer have the meaning
/// [`crate::shortcuts`] gives them by itself either. A command that still has them runs.
pub fn released(matches: impl Fn(Modifiers, Key) -> bool) -> bool {
    current().0.keys().filter_map(|id| default_of(id)).filter_map(parse).any(|(m, k)| matches(m, k))
}

/// Whether `id` keeps its default shortcut for dispatch: it was not changed.
pub fn keeps_default(id: &str) -> bool {
    !current().is_changed(id)
}

/// The registry's name for a key: the inverse of [`parse`].
fn key_text(key: Key) -> &'static str {
    match key {
        Key::OpenBracket => "[",
        Key::CloseBracket => "]",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Slash => "/",
        Key::Quote => "'",
        Key::Equals => "=",
        other => other.name(),
    }
}

/// A chord in the registry's form: Cmd, Ctrl, Alt, Shift, then the key.
pub fn chord_text(mods: Modifiers, key: Key) -> String {
    let mut parts = Vec::with_capacity(5);
    for (held, name) in [(mods.command, "Cmd"), (mods.ctrl, "Ctrl"), (mods.alt, "Alt"), (mods.shift, "Shift")] {
        if held {
            parts.push(name);
        }
    }
    parts.push(key_text(key));
    parts.join("+")
}

/// The chord a key press stands for in the registry's form. Off macOS the Ctrl key is the
/// shortcut's Cmd (egui reports it as both), and there is no second key for a shortcut's Ctrl.
pub fn pressed_chord(mods: Modifiers, key: Key, mac: bool) -> String {
    let mods = if mac { mods } else { Modifiers { ctrl: false, ..mods } };
    chord_text(Modifiers { mac_cmd: false, ..mods }, key)
}

/// The modifier keys of a chord, as the registry writes them, in the order the window's modifier
/// filters are kept in.
pub const MODS: [&str; 4] = ["Shift", "Ctrl", "Alt", "Cmd"];

/// A column the Keyboard Shortcuts window's list can be sorted by.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Column {
    /// The menus, in the menu bar's order: the commands of one menu are together.
    Tags,
    /// By name, which is how the list opens.
    #[default]
    Command,
    Keys,
}

/// How the list is sorted.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sort {
    pub column: Column,
    pub descending: bool,
}

/// What the Keyboard Shortcuts window is in the middle of. Not saved.
#[derive(Debug, Clone, Default)]
pub struct Editing {
    /// What the search field holds: part of a command's name, its tags or its keys.
    pub search: String,
    /// Search by Key: the next key press is the key to list the shortcuts of.
    pub by_key: bool,
    /// The key Search by Key was given, as the registry names it.
    pub key: Option<String>,
    /// The modifier keys a listed shortcut must have, in the order of [`MODS`].
    pub mods: [bool; 4],
    /// The command whose next key press becomes its shortcut.
    pub listening: Option<&'static str>,
    /// Keys pressed for a command while another command has them, until the person decides.
    pub conflict: Option<Conflict>,
    /// The question about a conflict was just put: its first answer takes the keyboard.
    pub conflict_asked: bool,
    /// Only the commands in a conflict are listed.
    pub conflicts_only: bool,
    /// Only the commands whose shortcut was changed are listed.
    pub changed_only: bool,
    /// The tag whose commands are listed, as it is shown; empty for every tag.
    pub tag: String,
    pub sort: Sort,
    /// The changes as they were when the window opened, which Cancel goes back to.
    pub before: Option<Rebinds>,
}

/// Keys offered to `command` that `holder` runs now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub command: &'static str,
    pub chord: String,
    pub holder: &'static str,
}

/// The label of a command, in the interface language.
pub fn label_of(id: &str) -> String {
    let label = soundcraft_engine::find_command(id).map(|c| c.label).or_else(|| crate::menus::UI_COMMANDS.iter().find(|c| c.0 == id).map(|c| c.1));
    crate::localization::text(label.unwrap_or(id)).to_owned()
}

/// Tell the person what a change did: on the status line and to a screen reader.
pub(crate) fn say(app: &mut crate::SoundApp, words: String) {
    app.ui.status.clone_from(&words);
    app.ui.announcement = words;
    app.ui.announcements += 1;
}

/// Give `id` the shortcut `chord` (or none) from the window, and say so.
pub fn give(app: &mut crate::SoundApp, id: &'static str, chord: Option<&str>, mac: bool) {
    app.ui.shortcut_edit.conflict = None;
    match app.ui.shortcuts.set(id, chord) {
        Ok(()) => {
            let command = label_of(id);
            let words = match app.ui.shortcuts.shortcut_of(id) {
                Some(keys) => {
                    crate::localized_format!("{command}: shortcut {keys}", command = command, keys = crate::shortcuts::display_shortcut(&keys, mac))
                }
                None => crate::localized_format!("{command}: no shortcut", command = command),
            };
            say(app, words);
        }
        Err(e) => say(app, e),
    }
    sync(&app.ui.shortcuts);
}

/// Give `id` its default back from the window, or every command when `id` is `None`.
pub fn restore(app: &mut crate::SoundApp, id: Option<&'static str>, mac: bool) {
    app.ui.shortcut_edit.conflict = None;
    app.ui.shortcuts.reset(id);
    sync(&app.ui.shortcuts);
    let words = match id {
        None => crate::localized_format!("All shortcuts are the defaults again"),
        Some(id) => match app.ui.shortcuts.shortcut_of(id) {
            Some(keys) => {
                crate::localized_format!("{command}: shortcut {keys}", command = label_of(id), keys = crate::shortcuts::display_shortcut(&keys, mac))
            }
            None => crate::localized_format!("{command}: no shortcut", command = label_of(id)),
        },
    };
    say(app, words);
}

/// This pass's first key press, with every key and text event taken out of the input so that none
/// reaches a shortcut or a control.
fn take_press(ctx: &egui::Context) -> Option<(Key, Option<Key>, Modifiers)> {
    ctx.input_mut(|i| {
        let press = i.events.iter().find_map(|e| match e {
            egui::Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } => Some((*key, *physical_key, *modifiers)),
            _ => None,
        });
        i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
        press
    })
}

/// While Search by Key is on in the Keyboard Shortcuts window, take this pass's key presses: a
/// press is the key, with the modifier keys held, whose shortcuts are listed. Escape alone turns
/// Search by Key off. Returns whether the presses were taken.
pub fn search_key(app: &mut crate::SoundApp, ctx: &egui::Context) -> bool {
    if !app.ui.show_shortcuts || !app.ui.shortcut_edit.by_key {
        return false;
    }
    let Some((key, physical, mods)) = take_press(ctx) else { return true };
    let edit = &mut app.ui.shortcut_edit;
    if key == Key::Escape && !mods.any() {
        edit.by_key = false;
        edit.key = None;
        return true;
    }
    let key = crate::shortcuts::shifted_symbol_base(key, physical, mods).unwrap_or(key);
    let chord = pressed_chord(mods, key, ctx.os().is_mac());
    edit.mods = MODS.map(|m| chord.split('+').any(|part| part == m));
    edit.key = Some(key_text(key).to_owned());
    true
}

/// While the Keyboard Shortcuts window waits for a command's new keys, take this pass's key
/// presses: the first becomes the shortcut (Escape alone cancels), and none of them reaches a
/// shortcut or a control. Keys another command has are held as a [`Conflict`] until the person
/// decides. Returns whether the window was waiting.
pub fn listen(app: &mut crate::SoundApp, ctx: &egui::Context) -> bool {
    let Some(id) = app.ui.shortcut_edit.listening else { return false };
    let mac = ctx.os().is_mac();
    let press = take_press(ctx);
    let Some((key, physical, mods)) = press else { return true };
    app.ui.shortcut_edit.listening = None;
    if key == Key::Escape && !mods.any() {
        return true;
    }
    // Shift+/ arrives as "?": the shortcut is written with the key that was pressed.
    let key = crate::shortcuts::shifted_symbol_base(key, physical, mods).unwrap_or(key);
    let chord = pressed_chord(mods, key, mac);
    match app.ui.shortcuts.holder_of(&chord, id) {
        Some(holder) => {
            let words = crate::localized_format!(
                "{keys} is the shortcut of {holder}",
                keys = crate::shortcuts::display_shortcut(&chord, mac),
                holder = label_of(holder)
            );
            app.ui.shortcut_edit.conflict = Some(Conflict { command: id, chord, holder });
            app.ui.shortcut_edit.conflict_asked = true;
            say(app, words);
        }
        None => give(app, id, Some(&chord), mac),
    }
    true
}

/// `ui.shortcut`: `{command}` reads a command's shortcut; with `shortcut` (a chord such as
/// "Cmd+Shift+X", or null for none) it sets it; `{command?, reset: true}` gives one command, or
/// every command, its default back. Returns `{command, shortcut, default, changed, replaced}`:
/// `replaced` is the command that had those keys before, if any.
pub fn command(app: &mut crate::SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    use serde_json::{Value, json};
    let id = p.get("command").and_then(Value::as_str);
    let reset = match p.get("reset") {
        None => false,
        Some(v) => v.as_bool().ok_or("`reset` must be true or false")?,
    };
    if reset {
        if p.get("shortcut").is_some() {
            return Err("give `shortcut` or `reset`, not both".into());
        }
        if let Some(id) = id {
            known(id).ok_or_else(|| format!("no command `{id}`"))?;
        }
        app.ui.shortcuts.reset(id);
        sync(&app.ui.shortcuts);
        let Some(id) = id else { return Ok(json!({"reset": "all"})) };
        return Ok(state(&app.ui.shortcuts, id, None));
    }
    let id = id.ok_or("`command` required: a command id, as engine.commands lists them")?;
    let id = known(id).ok_or_else(|| format!("no command `{id}`"))?;
    let Some(want) = p.get("shortcut") else { return Ok(state(&app.ui.shortcuts, id, None)) };
    let chord = match want {
        Value::Null => None,
        Value::String(s) => Some(s.as_str()),
        _ => return Err("`shortcut` must be a chord such as \"Cmd+Shift+X\", or null for none".into()),
    };
    let replaced = chord.and_then(|c| app.ui.shortcuts.holder_of(c, id));
    app.ui.shortcuts.set(id, chord)?;
    sync(&app.ui.shortcuts);
    Ok(state(&app.ui.shortcuts, id, replaced))
}

fn state(r: &Rebinds, id: &str, replaced: Option<&str>) -> serde_json::Value {
    serde_json::json!({"command": id, "shortcut": r.shortcut_of(id), "default": default_of(id), "changed": r.is_changed(id), "replaced": replaced})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chord(s: &str) -> (Modifiers, Key) {
        parse(s).unwrap()
    }

    #[test]
    fn a_chord_reads_back_as_it_is_written() {
        for s in ["Cmd+Shift+X", "Cmd+Ctrl+I", "Cmd+Alt+B", "Shift+R", "Cmd+=", "Cmd+,", "F7", "Space", "Cmd+]", "Alt+/"] {
            let (m, k) = chord(s);
            assert_eq!(chord_text(m, k), s);
        }
    }

    #[test]
    fn a_ctrl_press_off_macos_is_the_shortcuts_cmd() {
        let held = Modifiers { ctrl: true, command: true, ..Modifiers::NONE };
        assert_eq!(pressed_chord(held, Key::K, false), "Cmd+K");
        let mac = Modifiers { mac_cmd: true, command: true, ..Modifiers::NONE };
        assert_eq!(pressed_chord(mac, Key::K, true), "Cmd+K");
        let both = Modifiers { mac_cmd: true, command: true, ctrl: true, ..Modifiers::NONE };
        assert_eq!(pressed_chord(both, Key::K, true), "Cmd+Ctrl+K");
    }

    #[test]
    fn a_changed_shortcut_replaces_the_default_and_reset_brings_it_back() {
        let mut r = Rebinds::default();
        let default = default_of("session.save").unwrap();
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(default));
        r.set("session.save", Some("Cmd+Alt+F9")).unwrap();
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some("Cmd+Alt+F9"));
        assert!(r.is_changed("session.save"));
        r.reset(Some("session.save"));
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(default));
        assert_eq!(r, Rebinds::default());
    }

    #[test]
    fn setting_the_default_again_keeps_no_change() {
        let mut r = Rebinds::default();
        let default = default_of("session.save").unwrap();
        r.set("session.save", Some("F9")).unwrap();
        r.set("session.save", Some(default)).unwrap();
        assert_eq!(r, Rebinds::default());
    }

    #[test]
    fn a_cleared_shortcut_stays_cleared() {
        let mut r = Rebinds::default();
        r.set("session.save", None).unwrap();
        assert_eq!(r.shortcut_of("session.save"), None);
        assert!(r.is_changed("session.save"));
    }

    #[test]
    fn taking_another_commands_default_leaves_that_command_without_one() {
        let mut r = Rebinds::default();
        let save = default_of("session.save").unwrap();
        // A command with no default of its own.
        let (other, ..) = commands().find(|c| c.3.is_none()).unwrap();
        assert_eq!(r.holder_of(save, other), Some("session.save"));
        r.set(other, Some(save)).unwrap();
        assert_eq!(r.shortcut_of(other).as_deref(), Some(save));
        assert_eq!(r.shortcut_of("session.save"), None, "its keys were given away");
        assert_eq!(r.holder_of(save, "session.save"), Some(other));
        r.reset(Some(other));
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(save), "and are its own again");
    }

    #[test]
    fn a_chord_goes_to_the_last_command_given_it() {
        let mut r = Rebinds::default();
        let mut free = commands().filter(|c| c.3.is_none()).map(|c| c.0);
        let (a, b) = (free.next().unwrap(), free.next().unwrap());
        r.set(a, Some("Cmd+Alt+F9")).unwrap();
        r.set(b, Some("Cmd+Alt+F9")).unwrap();
        assert_eq!(r.shortcut_of(a), None);
        assert_eq!(r.shortcut_of(b).as_deref(), Some("Cmd+Alt+F9"));
        assert!(!r.is_changed(a), "a command with no default and no shortcut has no change to keep");
    }

    #[test]
    fn what_is_no_command_or_no_chord_is_refused() {
        let mut r = Rebinds::default();
        assert!(r.set("no.such_command", Some("F9")).is_err());
        assert!(r.set("session.save", Some("F1-F4")).is_err());
        assert!(r.set("session.save", Some("Cmd+")).is_err());
        assert_eq!(r, Rebinds::default());
    }

    #[test]
    fn a_command_that_needs_a_choice_keeps_its_keys() {
        let mut r = Rebinds::default();
        for id in ["edit.tool", "clip.rating", "view.zoom_preset", "view.ruler", "options.scrolling"] {
            assert!(!takes_keys(id), "{id} runs with a choice one shortcut cannot make");
            assert!(r.set(id, Some("K")).is_err(), "{id} takes no key");
            assert!(r.set(id, None).is_err(), "and its own keys cannot be cleared: {id}");
        }
        assert!(takes_keys("session.save") && takes_keys("window.shortcuts"));
        assert_eq!(r, Rebinds::default());
    }

    #[test]
    fn the_changes_are_saved_as_a_plain_map() {
        let mut r = Rebinds::default();
        r.set("session.save", Some("Cmd+Alt+F9")).unwrap();
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json, serde_json::json!({"session.save": ["Cmd+Alt+F9"]}));
        assert_eq!(serde_json::from_value::<Rebinds>(json).unwrap(), r);
    }
}
