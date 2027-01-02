//! The shortcuts a person changed (#2080). The defaults stay where they are written: the command
//! registry's `shortcut` strings and [`crate::menus::UI_COMMANDS`]. What is kept here is only the
//! difference, by command id: the chords a command has instead of its default, or none.
//!
//! A changed chord wins over everything else on that key: over another command's default (which
//! then shows no shortcut) and over the keys [`crate::shortcuts`] gives a meaning of its own.
//! The keys a changed command had by default are let go: they run only a command that still has
//! them, not what `shortcuts` does with them by itself (it answers Cmd+= itself, for one). So are
//! the second keys `shortcuts` gives some commands, such as F12 for Record.
//!
//! A command with a key for each of its choices (F5-F9 for the Edit tools) cannot be given others, but one of its keys
//! can be given to another command like any other. No change is kept for the command that lost it: it has the key again
//! as soon as no other command does.
//!
//! The changes live in the saved UI state ([`crate::UiState::shortcuts`]), so `ui.set` and
//! `ui.inspect` reach them. Drawing code that has only a command id asks [`shortcut_of`], which
//! reads the copy [`sync`] keeps for this thread.
//!
//! The shared Keyboard Shortcuts dialog edits a [`Keymap`]: [`Rebinds::shared`] makes one of the
//! commands and the changes, and [`Rebinds::follow`] takes the edited one back. The named sets a
//! person can keep and pick from are [`Sets`].

use crate::localization::text;
use crate::shortcuts::{parse, written};
use craft_keymap::{Binding, Chord, CommandDef, Keymap, Mods, Overrides, Platform, Scope, Scopes, Trigger};
use egui::{Key, Modifiers};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::Rc;

pub mod sets;
pub use sets::{Before, Sets};

/// Command id → the chords it has instead of its default, in the registry's form
/// ("Cmd+Shift+X"). An empty list: the command has no shortcut.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(transparent)]
pub struct Rebinds(pub BTreeMap<String, Vec<String>>);

thread_local! {
    static MAC: Cell<bool> = const { Cell::new(cfg!(target_os = "macos")) };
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

/// ⌘, as the registry writes it: the Mac's key for Preferences.
const MAC_PREFERENCES: &str = "Cmd+,";

/// Use the host or browser platform for the registry's platform-specific defaults.
pub(crate) fn set_platform(mac: bool) {
    MAC.set(mac);
}

/// Evaluate a keymap for another platform without changing the current window's platform.
pub(crate) fn on_platform<T>(mac: bool, f: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            MAC.set(self.0);
        }
    }
    let _restore = Restore(MAC.replace(mac));
    f()
}

/// The two defaults that exchange the same chord on macOS and other platforms.
pub(crate) fn platform_default(id: &str, default: Option<&'static str>, mac: bool) -> Option<&'static str> {
    match id {
        "setup.preferences" => mac.then_some(MAC_PREFERENCES),
        "clip.identify_sync_point" => (!mac).then_some(MAC_PREFERENCES),
        _ => default,
    }
}

/// The default on the specified platform, including when the app runs in a browser.
pub(crate) fn default_for(id: &str, mac: bool) -> Option<&'static str> {
    let raw =
        soundcraft_engine::find_command(id).map_or_else(|| crate::menus::UI_COMMANDS.iter().find(|c| c.0 == id).and_then(|c| c.3), |c| c.shortcut);
    platform_default(id, raw, mac)
}

/// Every command that can have a shortcut: id, label, menu path and default shortcut.
pub fn commands() -> impl Iterator<Item = (&'static str, &'static str, String, Option<&'static str>)> {
    let engine = soundcraft_engine::command_specs().iter().map(|c| (c.id, c.label, c.menu.join(" > "), c.shortcut));
    let windows = crate::menus::UI_COMMANDS.iter().map(|c| (c.0, c.1, if c.2.is_empty() { window_menu(c.0) } else { c.2.to_string() }, c.3));
    let mac = MAC.get();
    engine.chain(windows).map(move |(id, label, menu, default)| (id, label, menu, platform_default(id, default, mac)))
}

/// The menu a window command is in when its own entry names none: the path of its menu item
/// without the item.
fn window_menu(id: &str) -> String {
    let item = crate::menus::MENU_WINDOWS.iter().find(|(_, command)| *command == id);
    item.and_then(|(path, _)| path.rsplit_once(" > ")).map(|(menu, _)| menu.to_owned()).unwrap_or_default()
}

/// The shortcut a command has before any change.
pub fn default_of(id: &str) -> Option<&'static str> {
    default_for(id, MAC.get())
}

/// Whether `id` has keys by default on some system. Having none is then a change to keep, also where it has none by
/// default: the changes can go on to a system where it has (Cmd+, is Preferences on a Mac only).
fn has_default_somewhere(id: &str) -> bool {
    [true, false].into_iter().any(|mac| default_for(id, mac).is_some())
}

/// The defaults that stand for several keys, which [`parse`] cannot read, and those keys. "Period + n + Period" is not
/// here: it is typed, one key after the other.
const FAMILIES: [(&str, &[&str]); 9] = [
    ("F1-F4, Alt+1-4, `", &["F1", "F2", "F3", "F4", "Alt+1", "Alt+2", "Alt+3", "Alt+4", "`"]),
    ("F5-F9, F6+F7, F7+F8, Cmd+6-7", &["F5", "F6", "F7", "F8", "F9", "Cmd+6", "Cmd+7"]),
    ("Cmd+Alt+0-5", &["Cmd+Alt+0", "Cmd+Alt+1", "Cmd+Alt+2", "Cmd+Alt+3", "Cmd+Alt+4", "Cmd+Alt+5"]),
    ("Cmd+Ctrl+1-5", &["Cmd+Ctrl+1", "Cmd+Ctrl+2", "Cmd+Ctrl+3", "Cmd+Ctrl+4", "Cmd+Ctrl+5"]),
    ("Cmd+Alt+[ / ]", &["Cmd+Alt+[", "Cmd+Alt+]"]),
    ("Cmd+Shift+[ / ]", &["Cmd+Shift+[", "Cmd+Shift+]"]),
    ("Shift+=/-", &["Shift+=", "Shift+Plus", "Shift+Minus"]),
    ("Alt+Shift+=/-", &["Alt+Shift+=", "Alt+Shift+Plus", "Alt+Shift+Minus"]),
    ("Plus/Minus", &["Plus", "=", "Minus"]),
];

/// The keys of a default shortcut: itself, or each of a family's ([`FAMILIES`]).
fn keys_in(default: &'static str) -> Vec<&'static str> {
    FAMILIES.iter().find(|(family, _)| *family == default).map_or_else(|| vec![default], |(_, keys)| keys.to_vec())
}

/// Whether one shortcut can run `id`. It cannot run a command that needs a choice: one whose default keys are a
/// family ("F5-F9" picks the tool by the key), or whose menu items each run it with their own choice (a rating, a
/// ruler). Such a command keeps the keys it has. Nor can it run one that [`needs_value`], one whose feature is not
/// built ([`crate::menus::NOT_IMPLEMENTED`]), or the twin of a window command, which its menu item opens
/// ([`crate::menus::window_command_of`]): the window command takes the keys.
pub fn takes_keys(id: &str) -> bool {
    let one_chord = default_of(id).is_none_or(|keys| parse(keys).is_some());
    one_chord
        && crate::menus::params_for("", id).as_object().is_none_or(serde_json::Map::is_empty)
        && !needs_value(id)
        && crate::menus::not_implemented(id).is_none()
        && crate::menus::window_command_of(id).is_none()
}

/// Whether `id` needs a value (Zoom By needs the factor) and nothing asks for one: no dialog opens for it, and it is in
/// no menu. A command in a menu can have a shortcut, which does what the menu item does.
fn needs_value(id: &str) -> bool {
    match soundcraft_engine::find_command(id) {
        Some(c) => c.menu.is_empty() && c.shortcut.is_none() && requires_param(c.params) && !crate::menus::wants_dialog(id),
        None => {
            matches!(
                id,
                "ui.dock"
                    | "ui.shortcut"
                    | "ui.shortcut_set"
                    | "ui.midi_view"
                    | "ui.midi_zoom"
                    | "window.plugin"
                    | "window.plugin_close"
                    | "window.plugin_keep"
                    | "window.plugin_compare"
                    | "window.plugin_copy_settings"
                    | "window.plugin_paste_settings"
                    | "window.plugin_presets"
                    | "window.plugin_preset"
                    | "window.plugin_ask_again"
            )
        }
    }
}

/// Whether a command's parameters, as the registry describes them ("{track?, slot: 0..9, db?}"), include one that is
/// not optional: its name has no `?`.
fn requires_param(params: &str) -> bool {
    let nesting = |c: char| match c {
        '{' | '[' | '(' => 1,
        '}' | ']' | ')' => -1,
        _ => 0,
    };
    // The list ends where its bracket closes; what follows describes the command.
    let mut depth = 0;
    let end = params.find(|c| {
        depth += nesting(c);
        depth == 0
    });
    let list = end.and_then(|end| params.get(1..end)).unwrap_or_default();
    let mut depth = 0;
    let mut each = list.split(|c| {
        depth += nesting(c);
        c == ',' && depth == 0
    });
    each.any(|param| {
        let param = param.trim();
        let rest = param.trim_start_matches(|c: char| c.is_ascii_alphanumeric() || c == '_');
        rest.len() < param.len() && (rest.is_empty() || rest.trim_start().starts_with([':', '|']))
    })
}

/// What the person is told when they ask for the keys of a command [`takes_keys`] refuses.
pub fn fixed_keys(id: &str) -> String {
    if let Some(why) = crate::menus::not_implemented(id) {
        return crate::localized_format!("{command} isn't available yet: {why}", command = label_of(id), why = crate::localization::text(why));
    }
    if let Some(window) = crate::menus::window_command_of(id) {
        return crate::localized_format!(
            "{command} opens a window: give the keys to `{window}`, which opens it.",
            command = label_of(id),
            window = window
        );
    }
    if needs_value(id) {
        return crate::localized_format!("{command} needs a value that a shortcut cannot give it.", command = label_of(id));
    }
    crate::localized_format!("The keys of {command} are fixed: one shortcut cannot say which of its choices to run.", command = label_of(id))
}

fn not_a_chord(text: &str) -> String {
    format!("`{text}` is not a shortcut: write it like Cmd+Shift+X")
}

/// The chord `text` names, in the form a change of `id` is kept in on this system. Refused is a string that is no chord,
/// and one that cannot be pressed here, unless it is the command's own default.
fn chord_here(id: &str, text: &str, mac: bool) -> Result<String, String> {
    let (mods, key) = parse(text).ok_or_else(|| not_a_chord(text))?;
    let chord = chord_text(written(mods, key, mac), key);
    if crate::shortcuts::shortcut_label(&chord, mac).is_empty() && !default_of(id).is_some_and(|d| same_chord(d, &chord)) {
        return Err(format!("`{chord}` cannot be pressed here: Ctrl in a shortcut is the Mac's Control key. Write Cmd for the Ctrl key"));
    }
    Ok(chord)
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
    /// was given those keys. Of a default with several keys, the ones it has left.
    pub fn shortcut_of(&self, id: &str) -> Option<String> {
        if let Some(chords) = self.0.get(id) {
            return chords.first().cloned();
        }
        let default = default_of(id)?;
        let Some(left) = self.keys_left(id, default) else { return Some(default.to_owned()) };
        (!left.is_empty()).then(|| left.join(", "))
    }

    /// The first shortcut `id` has now on this platform ([`Rebinds::shortcut_of`] with `mac` as the platform).
    pub fn shortcut_on(&self, id: &str, mac: bool) -> Option<String> {
        on_platform(mac, || self.shortcut_of(id))
    }

    /// The keys of its default that `id` has left once another command was given one of them. `None` while it has all.
    fn keys_left(&self, id: &str, default: &'static str) -> Option<Vec<&'static str>> {
        let mut keys = keys_in(default);
        let all = keys.len();
        keys.retain(|k| self.taker_of(k, id).is_none());
        (keys.len() < all).then_some(keys)
    }

    /// The chords given to a command by a change, with the command. Its own default, kept beside another chord, was not
    /// given: another command can have the same one by default (Play and Stop), and keeps it.
    fn given(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().flat_map(|(id, chords)| {
            let default = default_of(id);
            chords.iter().filter(move |c| !default.is_some_and(|d| same_chord(d, c))).map(move |c| (id.as_str(), c.as_str()))
        })
    }

    /// The command, other than `but`, that was given `chord` by a change. One this build does not know has a change that
    /// is kept, but takes no keys: nothing would run by them.
    fn taker_of(&self, chord: &str, but: &str) -> Option<&'static str> {
        self.given().filter(|(id, c)| *id != but && same_chord(c, chord)).find_map(|(id, _)| known(id))
    }

    /// Whether `id` still has its default shortcut: it was not changed, or was given another beside it, and no other
    /// command was given those keys.
    fn has_default(&self, id: &str) -> bool {
        let default = default_of(id);
        let kept = self.0.get(id).is_none_or(|chords| default.is_some_and(|d| chords.iter().any(|c| same_chord(c, d))));
        kept && default.is_none_or(|d| self.taker_of(d, id).is_none())
    }

    /// The command, other than `but`, that `chord` runs now: one that was given it, else the one
    /// whose default it is, or is one key of, and that still has it.
    pub fn holder_of(&self, chord: &str, but: &str) -> Option<&'static str> {
        if let Some(id) = self.taker_of(chord, but) {
            return Some(id);
        }
        let default_is = |default: Option<&'static str>| default.is_some_and(|d| keys_in(d).iter().any(|k| same_chord(k, chord)));
        commands().find(|(id, _, _, default)| *id != but && default_is(*default) && self.has_default(id)).map(|c| c.0)
    }

    /// Give `id` the shortcut `chord`, or none. The command that had those keys, by a change or by default, has none
    /// from then on, until it is given some or reset. Setting a command's default clears its change. Fails for an
    /// unknown command or a string that is no chord.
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
        let (mods, key) = parse(chord).ok_or_else(|| not_a_chord(chord))?;
        let chord = chord_text(mods, key);
        self.take(&chord, id);
        if default_of(id).is_some_and(|d| same_chord(d, &chord)) {
            self.0.remove(id);
        } else {
            self.clear_defaults(&chord, id);
            self.0.insert(id.to_owned(), vec![chord]);
        }
        Ok(())
    }

    /// Writes these changes as `ui.shortcut` keeps them on this system. Refused are the ones it refuses, and keys given to
    /// two commands, as they would run one of them only. A change of a command this build does not know is kept as it is,
    /// as in a saved state.
    pub fn check(&mut self, mac: bool) -> Result<(), String> {
        on_platform(mac, || self.check_current(mac))
    }

    fn check_current(&mut self, mac: bool) -> Result<(), String> {
        for (id, chords) in &mut self.0 {
            let Some(id) = known(id) else { continue };
            if !takes_keys(id) {
                return Err(fixed_keys(id));
            }
            for chord in chords {
                *chord = chord_here(id, chord, mac)?;
            }
        }
        for (id, chords) in self.0.iter().filter(|(id, _)| known(id).is_some()) {
            if let Some((chord, other)) = chords.iter().find_map(|c| Some((c, self.taker_of(c, id)?))) {
                return Err(format!("`{chord}` is given to both `{id}` and `{other}`: a shortcut runs one command"));
            }
        }
        Ok(())
    }

    /// Clear the commands, other than `id`, that have `chord` by default, for `id` to have.
    fn clear_defaults(&mut self, chord: &str, id: &str) {
        for (other, _, _, default) in commands() {
            if other != id && takes_keys(other) && default.is_some_and(|d| same_chord(d, chord)) {
                self.0.entry(other.to_owned()).or_default();
            }
        }
    }

    /// Take `chord` from the commands that have it by a change, for `id` to have. One that shares it with `id` by
    /// default (Play and Stop) keeps it.
    fn take(&mut self, chord: &str, id: &str) {
        let default = |id: &str| default_of(id).is_some_and(|d| same_chord(d, chord));
        let shared = default(id);
        self.0.retain(|other, chords| {
            // One this build does not know takes no keys, and its change is kept for a build that does.
            if known(other).is_none() {
                return true;
            }
            if !(shared && default(other)) {
                chords.retain(|c| !same_chord(c, chord));
            }
            !chords.is_empty() || has_default_somewhere(other)
        });
    }

    /// Give `id` its default back, or every command when `id` is `None`. A command that was given those keys loses
    /// them, and is the answer.
    pub fn reset(&mut self, id: Option<&str>) -> Option<&'static str> {
        let Some(id) = id else {
            self.0.clear();
            return None;
        };
        self.0.remove(id);
        let keys = keys_in(default_of(id)?);
        let holder = keys.iter().find_map(|k| self.taker_of(k, id));
        for key in keys {
            self.take(key, id);
        }
        holder
    }

    /// Whether `id` has something other than its default.
    pub fn is_changed(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    /// The changes as the shared keymap's overrides. A command whose default keys another one was
    /// given does not have them there, as it does not here. A change of a command this build does not
    /// know goes along, so that a set made of them keeps it.
    fn overrides(&self, mac: bool) -> Overrides {
        on_platform(mac, || self.overrides_current(mac))
    }

    fn overrides_current(&self, mac: bool) -> Overrides {
        let mut overrides = Overrides::new();
        for (id, _, _, default) in commands() {
            let chords: Vec<&str> = match self.0.get(id) {
                Some(chords) => chords.iter().map(String::as_str).collect(),
                None => match default.and_then(|d| self.keys_left(id, d)) {
                    Some(left) => left,
                    None => continue,
                },
            };
            overrides.insert(id, chords.into_iter().filter_map(|c| shared_binding(c, mac)).map(|b| b.to_string()).collect());
        }
        for (id, chords) in self.0.iter().filter(|(id, _)| known(id).is_none()) {
            overrides.insert(id.as_str(), chords.iter().map(|c| shared_binding(c, mac).map_or_else(|| c.clone(), |b| b.to_string())).collect());
        }
        overrides
    }

    /// The commands and their shortcuts as the shared Keyboard Shortcuts dialog edits them.
    pub fn shared(&self, mac: bool) -> Keymap {
        on_platform(mac, || {
            let platform = if mac { Platform::Mac } else { Platform::Windows };
            Keymap::new(catalog(mac), Scopes::new(), platform).with_overrides(self.overrides(mac))
        })
    }

    /// Take over what was changed in `keymap`, which [`Rebinds::shared`] made. A command with no shortcut there has none
    /// here either, until it is given some or reset: one that was cleared, and one whose default keys another was given.
    /// A command that keeps its keys is only there for them to be found, and has no change here. One this build does not know
    /// has what `keymap` holds for it: only another set, or a reset of every command, changes that there.
    pub fn follow(&mut self, keymap: &Keymap) {
        let mac = keymap.platform().is_mac();
        on_platform(mac, || self.follow_current(keymap, mac));
    }

    fn follow_current(&mut self, keymap: &Keymap, mac: bool) {
        let (was, now) = (self.overrides(mac), keymap.overrides());
        for id in keymap.catalog().iter().map(|c| c.command.id.as_ref()).filter(|id| takes_keys(id)) {
            let Some(chords) = now.get(id) else {
                if was.get(id).is_some() {
                    self.0.remove(id);
                }
                continue;
            };
            // Keys this system has no like of are not in the keymap: they stay while the command is not changed there.
            if was.get(id) == Some(chords) && (!chords.is_empty() || self.0.contains_key(id)) {
                continue;
            }
            let chords: Vec<String> =
                chords.iter().filter_map(|c| Binding::parse(c).ok()?.trigger.chord()).map(|chord| registry_chord(&chord, mac)).collect();
            if chords.is_empty() && !has_default_somewhere(id) {
                self.0.remove(id);
            } else {
                self.0.insert(id.to_owned(), chords);
            }
        }
        self.0.retain(|id, _| known(id).is_some() || was.get(id).is_none() || now.get(id).is_some());
        for (id, chords) in now.iter().filter(|(id, chords)| known(id).is_none() && was.get(id) != Some(*chords)) {
            self.0.insert(id.to_owned(), chords.iter().map(|c| registry_form(c, mac).unwrap_or_else(|| c.clone())).collect());
        }
    }

    /// These changes with what `overrides` has in their place. Where the two are the same, the keys only another system has
    /// stay.
    fn with(&self, overrides: &Overrides, mac: bool) -> Rebinds {
        let mut keymap = self.shared(mac);
        keymap.set_overrides(overrides.clone());
        let mut changed = self.clone();
        changed.follow(&keymap);
        changed
    }

    /// The command a changed chord runs for this key press.
    fn rebound_command(&self, matches: impl Fn(Modifiers, Key) -> bool) -> Option<&'static str> {
        self.given().filter(|(_, c)| parse(c).is_some_and(|(m, k)| matches(m, k))).find_map(|(id, _)| known(id))
    }
}

/// The shortcut `id` has now, on this thread's [`sync`]ed changes.
pub fn shortcut_of(id: &str) -> Option<String> {
    current().shortcut_of(id)
}

/// The shortcut `id` has now on this platform ([`Rebinds::shortcut_on`]), on this thread's [`sync`]ed changes.
pub fn shortcut_on(id: &str, mac: bool) -> Option<String> {
    current().shortcut_on(id, mac)
}

/// The tooltip of a button that runs `id`, in the interface language. `text` ends with the command's default keys in
/// brackets; once it has others those are named, and with none left the brackets go.
pub fn tip(text: &'static str, id: &str, mac: bool) -> std::borrow::Cow<'static, str> {
    tip_with(text, id, None, mac)
}

/// As [`tip`], for a command that `second`, named in the brackets too, runs as well: it is no longer named once it was given
/// to another command.
pub fn tip_with(text: &'static str, id: &str, second: Option<&str>, mac: bool) -> std::borrow::Cow<'static, str> {
    let text = crate::localization::text(text);
    if shortcut_of(id).as_deref() == default_of(id) && second.is_none_or(|key| current().taker_of(key, id).is_none()) {
        return text.into();
    }
    let name = without_keys(text);
    let keys = shown(id, mac);
    if keys.is_empty() { name.into() } else { format!("{name} ({keys})").into() }
}

/// The tooltip of a button that does what `keys` do, of a command with several. They are in brackets at the end of
/// `text`, and the brackets go once one of them was given to another command.
pub fn tip_of_keys(text: &'static str, keys: &[&str]) -> &'static str {
    let text = crate::localization::text(text);
    if keys.iter().any(|k| given_away(k)) { without_keys(text) } else { text }
}

/// A tooltip without the keys in brackets at its end.
fn without_keys(text: &str) -> &str {
    text.rfind(['(', '（']).and_then(|at| text.get(..at)).unwrap_or(text).trim_end()
}

/// Whether `key`, one of a command with several, was given to another command.
pub fn given_away(key: &str) -> bool {
    current().taker_of(key, "").is_some()
}

/// The shortcut `id` has now as it is shown, empty when it has none that this system can press.
pub fn shown(id: &str, mac: bool) -> String {
    on_platform(mac, || shortcut_of(id).map(|s| crate::shortcuts::display_shortcut(&s, mac)).unwrap_or_default())
}

/// The command a changed chord runs for a key press that `matches` tells from a chord's keys.
pub fn rebound_command(matches: impl Fn(Modifiers, Key) -> bool) -> Option<&'static str> {
    current().rebound_command(matches)
}

/// Commands that switch between two others and have the same default keys as they do. The keys then
/// do what the switch does.
const SWITCHES: [(&str, [&str; 2]); 2] =
    [("transport.toggle", ["transport.play", "transport.stop"]), ("window.toggle_mix_edit", ["window.mix", "window.edit"])];

/// Whether a key press that `matches` tells from a chord's keys is the default of a command that
/// no longer has it: those keys were let go, so they have lost the meaning [`crate::shortcuts`]
/// gives them by itself too. The keys of a switch ([`SWITCHES`]) keep theirs while it has them, or
/// both commands it switches between do. A command that still has them runs.
pub fn released(matches: impl Fn(Modifiers, Key) -> bool) -> bool {
    let rebinds = current();
    let has = |id: &str| rebinds.has_default(id);
    let switched =
        |id: &str| SWITCHES.iter().any(|(switch, two)| (*switch == id || two.contains(&id)) && (has(switch) || two.iter().all(|id| has(id))));
    let gone = rebinds.0.keys().filter(|id| !has(id) && !switched(id));
    gone.filter_map(|id| default_of(id)).filter_map(parse).any(|(m, k)| matches(m, k))
}

/// Whether `id` keeps its default shortcut for dispatch.
pub fn keeps_default(id: &str) -> bool {
    current().has_default(id)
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

/// A shortcut of the registry's form as the shared keymap writes it. `None` for a string that names
/// no single chord ("F1-F4") and for a key this system has no like of (the Mac Control key).
fn shared_binding(shortcut: &str, mac: bool) -> Option<Binding> {
    if crate::shortcuts::shortcut_label(shortcut, mac).is_empty() {
        return None;
    }
    let (m, key) = parse(shortcut)?;
    let mods = Mods { cmd: m.command, ctrl: m.ctrl, alt: m.alt, shift: m.shift };
    Some(Binding::new(Chord::new(mods, craft_keymap::Key::from_egui(key)?)))
}

/// A chord of the shared keymap in the registry's form.
pub(crate) fn registry_chord(chord: &Chord, mac: bool) -> String {
    let (m, key) = (chord.mods, chord.key.to_egui());
    chord_text(written(Modifiers { alt: m.alt, ctrl: m.ctrl, shift: m.shift, mac_cmd: false, command: m.cmd }, key, mac), key)
}

/// A shortcut as the shared keymap writes it, in the registry's form. `None` for one that SoundCraft has no like of: two
/// presses, a key that is held, a mouse button, and keys for one panel only.
fn registry_form(shortcut: &str, mac: bool) -> Option<String> {
    let Binding { trigger, scope } = Binding::parse(shortcut).ok()?;
    let chord = trigger.chord()?;
    (scope.is_none() && trigger == Trigger::single(chord)).then(|| registry_chord(&chord, mac))
}

/// Whether the shared dialog lists a command of the [`catalog`] for its keys to be changed: one that is in a menu or
/// has keys by default.
pub(crate) fn listed(command: &CommandDef) -> bool {
    (!command.paths.is_empty() || !command.defaults.is_empty()) && takes_keys(&command.command.id)
}

/// The commands that can be given a shortcut, for the shared dialog: named and filed in the
/// interface language, found by their English name too. Those that keep their keys are there as well, not [`listed`],
/// so that the dialog knows whose a key is.
fn catalog(mac: bool) -> Vec<CommandDef> {
    let mut seen = std::collections::HashSet::new();
    commands()
        .filter(|(id, _, _, default)| (default.is_some() || takes_keys(id)) && seen.insert(*id))
        .map(|(id, label, menu, default)| {
            let display = soundcraft_engine::feature_names::display_label;
            let legacy: Vec<&str> = menu.split(" > ").filter(|part| display(part) != *part).collect();
            let name = text(label);
            let mut def = CommandDef::new(id, name, Scope::app());
            if !menu.is_empty() {
                def = def.with_path(menu.split(" > ").map(display).map(text).chain([name]).map(str::to_owned).collect());
            }
            if name != label {
                def = def.with_alias(label);
            }
            for part in legacy {
                def = def.with_alias(part);
            }
            let keys = default.map(keys_in).unwrap_or_default();
            keys.into_iter().filter_map(|k| shared_binding(k, mac)).fold(def, CommandDef::with_default)
        })
        .collect()
}

/// Whether the app runs on macOS, for a command, which is given no context (asked of the last one drawn in, so the web
/// build in a Mac browser agrees).
pub(crate) fn on_mac(app: &crate::SoundApp) -> bool {
    app.docking_context.as_ref().map_or_else(egui::os::OperatingSystem::from_target_os, egui::Context::os).is_mac()
}

/// The label of a command, in the interface language.
pub fn label_of(id: &str) -> String {
    let label = soundcraft_engine::find_command(id).map(|c| c.label).or_else(|| crate::menus::UI_COMMANDS.iter().find(|c| c.0 == id).map(|c| c.1));
    crate::localization::text(label.unwrap_or(id)).to_owned()
}

/// `ui.shortcut`: `{command}` reads a command's shortcut; with `shortcut` (a chord such as
/// "Cmd+Shift+X", or null for none) it sets it; `{command?, reset: true}` gives one command, or
/// every command, its default back. Returns `{command, shortcut, default, changed, replaced}`:
/// `replaced` is the command that had those keys before, if any.
pub fn command(app: &mut crate::SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    on_platform(on_mac(app), || command_current(app, p))
}

fn command_current(app: &mut crate::SoundApp, p: &serde_json::Value) -> Result<serde_json::Value, String> {
    use crate::panels::keyboard_shortcuts::change;
    use serde_json::{Value, json};
    let mac = on_mac(app);
    // Without a command `reset` is for them all, so one that cannot be read is refused, not left out.
    let id = match p.get("command") {
        None => None,
        Some(v) => Some(v.as_str().ok_or("`command` must be a command id, as engine.commands lists them")?),
    };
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
        let replaced = change(app, |r, _| Ok(r.reset(id)))?;
        let Some(id) = id else { return Ok(json!({"reset": "all"})) };
        return Ok(state(&app.ui.shortcuts, id, replaced, mac));
    }
    let id = id.ok_or("`command` required: a command id, as engine.commands lists them")?;
    let id = known(id).ok_or_else(|| format!("no command `{id}`"))?;
    let Some(want) = p.get("shortcut") else { return Ok(state(&app.ui.shortcuts, id, None, mac)) };
    let chord = match want {
        Value::Null => None,
        Value::String(s) => Some(s.as_str()),
        _ => return Err("`shortcut` must be a chord such as \"Cmd+Shift+X\", or null for none".into()),
    };
    if !takes_keys(id) {
        return Err(fixed_keys(id));
    }
    let chord = chord.map(|c| chord_here(id, c, mac)).transpose()?;
    let chord = chord.as_deref();
    let replaced = change(app, |r, _| {
        let holder = chord.and_then(|c| r.holder_of(c, id));
        r.set(id, chord).map(|()| holder)
    })?;
    Ok(state(&app.ui.shortcuts, id, replaced, mac))
}

fn state(r: &Rebinds, id: &str, replaced: Option<&str>, mac: bool) -> serde_json::Value {
    serde_json::json!({"command": id, "shortcut": r.shortcut_on(id, mac), "default": Rebinds::default().shortcut_on(id, mac), "changed": r.is_changed(id), "replaced": replaced})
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

    /// A retired menu name stays searchable, but the shortcut editor's visible path uses our display name.
    #[test]
    fn retired_menu_names_are_shortcut_aliases_not_displayed_paths() {
        let catalog = catalog(false);
        let search = catalog.iter().find(|def| def.command.id == "window.search").unwrap();
        assert!(search.aliases.iter().any(|alias| alias == "Pro Tools Search"), "{:?}", search.aliases);
        for def in catalog {
            for part in def.paths.iter().flatten() {
                assert!(!part.to_lowercase().contains("pro tools"), "{}: {part}", def.command.id);
            }
        }
    }

    #[test]
    fn settings_and_sync_point_share_the_platform_chord_with_the_dialog() {
        for mac in [true, false] {
            let shared = Rebinds::default().shared(mac);
            let owner = if mac { "setup.preferences" } else { "clip.identify_sync_point" };
            let other = if mac { "clip.identify_sync_point" } else { "setup.preferences" };
            assert!(shared.shown_chord(&owner.into()).is_some(), "{owner} on mac={mac}");
            assert!(shared.shown_chord(&other.into()).is_none(), "{other} on mac={mac}");
        }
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
        assert_eq!(r.shortcut_of("session.save"), None, "it has none until it is reset itself");
        r.reset(Some("session.save"));
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(save));
        assert_eq!(r, Rebinds::default());
    }

    #[test]
    fn a_displaced_command_is_the_same_by_the_command_and_in_the_dialog() {
        let save = default_of("session.save").unwrap();
        let mut taken = Rebinds::default();
        taken.set("window.shortcuts", Some(save)).unwrap();
        // The command that took the keys lets them go: cleared or reset.
        type Change = (fn(&mut Rebinds), fn(&mut Keymap));
        let changes: [Change; 2] = [
            (|r| r.set("window.shortcuts", None).unwrap(), |k| assert!(k.clear(&"window.shortcuts".into()))),
            (|r| assert_eq!(r.reset(Some("window.shortcuts")), None), |k| assert!(k.reset(&"window.shortcuts".into()))),
        ];
        for (n, (command, dialog)) in changes.into_iter().enumerate() {
            let mut by_command = taken.clone();
            command(&mut by_command);
            let mut in_dialog = taken.clone();
            let mut shared = in_dialog.shared(true);
            dialog(&mut shared);
            in_dialog.follow(&shared);
            assert_eq!(by_command, in_dialog, "change {n}");
            assert_eq!(by_command.shortcut_of("session.save"), None, "change {n}");
        }
    }

    #[test]
    fn a_saved_change_of_an_unknown_command_takes_no_keys() {
        let save = default_of("session.save").unwrap();
        let mut r = Rebinds::default();
        r.0.insert("a.later_command".into(), vec![save.into()]);
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(save));
        assert!(r.has_default("session.save"));
        assert_eq!(r.holder_of(save, "window.shortcuts"), Some("session.save"));
        // Another command can be given the keys, and then runs by them.
        r.0.insert("window.shortcuts".into(), vec![save.into()]);
        let (mods, key) = chord(save);
        assert_eq!(r.rebound_command(|m, k| (m, k) == (mods, key)), Some("window.shortcuts"));
    }

    #[test]
    fn a_saved_change_of_an_unknown_command_stays_when_its_keys_are_given_or_reset() {
        let save = default_of("session.save").unwrap();
        let mut r = Rebinds::default();
        r.0.insert("a.later_command".into(), vec![save.into()]);
        r.set("window.shortcuts", Some(save)).unwrap();
        assert_eq!(r.0.get("a.later_command").map(Vec::as_slice), Some(&[save.to_owned()][..]), "given to another command");
        r.reset(Some("session.save"));
        assert_eq!(r.0.get("a.later_command").map(Vec::as_slice), Some(&[save.to_owned()][..]), "reset");
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(save));
    }

    #[test]
    fn reset_takes_the_default_back_and_leaves_one_that_is_shared() {
        let mut r = Rebinds::default();
        let save = default_of("session.save").unwrap();
        // The command that was given Save's keys has others too, which stay.
        r.0.insert("window.shortcuts".into(), vec!["F9".into(), save.into()]);
        r.set("session.save", None).unwrap();
        assert_eq!(r.reset(Some("session.save")), Some("window.shortcuts"));
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(save));
        assert_eq!(r.0["window.shortcuts"], ["F9"]);

        // Play and Stop both have Space by default: neither takes it from the other.
        let kept = vec!["Space".to_owned(), "Cmd+Alt+K".to_owned()];
        r.0.insert("transport.play".into(), kept.clone());
        r.set("transport.stop", Some("F9")).unwrap();
        assert_eq!(r.reset(Some("transport.stop")), None);
        assert_eq!(r.0["transport.play"], kept);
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
    fn a_parameter_without_a_question_mark_is_required() {
        for params in ["{at}", "{track?, slot, db?}", "{number | id}", "{tracks?, color: [r,g,b] | \"default\"}", "{length: samples|{seconds}}"] {
            assert!(requires_param(params), "{params}");
        }
        for params in [
            "",
            "{}",
            "{} \u{2014} lists the tracks, slot: by slot",
            "{clips?: [id], to?: position}",
            "{track? (absent: the first, slot: any) | tracks?: [ids]}",
            "{width_px?: the insertion point goes to its middle, unless a selection ends there}",
        ] {
            assert!(!requires_param(params), "{params}");
        }
    }

    #[test]
    fn every_default_shortcut_reads_back_from_the_shared_keymap() {
        for mac in [true, false] {
            on_platform(mac, || {
                let shared = Rebinds::default().shared(mac);
                for (id, _, _, default) in commands().filter(|c| takes_keys(c.0)) {
                    let Some(default) = default.filter(|d| !crate::shortcuts::shortcut_label(d, mac).is_empty()) else { continue };
                    let bindings = shared.bindings(&id.into());
                    let [binding] = bindings.as_slice() else { panic!("{id}: {default} is {bindings:?}") };
                    let chord = binding.trigger.chord().unwrap();
                    assert!(same_chord(&registry_chord(&chord, mac), default), "{id}: {default} came back as {binding}");
                }
            });
        }
    }

    #[test]
    fn changes_go_to_the_shared_keymap_and_back() {
        let save = default_of("session.save").unwrap();
        let mut r = Rebinds::default();
        r.set("window.shortcuts", Some(save)).unwrap();
        r.set("session.save_as", None).unwrap();
        // What no command of this build has stays as it was saved.
        r.0.insert("a.later_command".into(), vec!["Cmd+Alt+F9".into()]);
        let before = r.clone();

        let mut shared = r.shared(true);
        assert_eq!(shared.shown_chord(&"session.save".into()), None, "its keys were given away");
        r.follow(&shared);
        assert_eq!(r, before, "nothing was edited");

        // The command that took the keys lets them go; Save As has its default again.
        shared.clear(&"window.shortcuts".into());
        shared.reset(&"session.save_as".into());
        r.follow(&shared);
        assert_eq!(r.shortcut_of("window.shortcuts"), None);
        assert!(!r.is_changed("session.save_as"));
        assert_eq!(r.shortcut_of("session.save"), None, "as the dialog shows it, until it is given its default back");
        shared.reset(&"session.save".into());
        r.follow(&shared);
        assert_eq!(r.shortcut_of("session.save").as_deref(), Some(save));
        assert!(r.0.contains_key("a.later_command"));
    }

    #[test]
    fn a_command_that_needs_a_choice_is_not_offered_keys() {
        let shared = Rebinds::default().shared(true);
        let offered = |id: &str| shared.bindable(&id.into()).is_some_and(listed);
        assert!(!offered("edit.tool") && !offered("view.ruler"));
        assert!(offered("session.save"));
    }

    #[test]
    fn a_command_that_only_stands_for_a_window_or_a_missing_feature_is_not_offered_keys() {
        let shared = Rebinds::default().shared(true);
        let mut r = Rebinds::default();
        let twins = [
            ("setup.keyboard_shortcuts", "window.shortcuts"),
            ("setup.hardware", "window.playback_engine"),
            ("setup.playback_engine", "window.playback_engine"),
            ("setup.io", "window.io_setup"),
            ("setup.midi_input_devices", "window.playback_engine"),
            ("event.time_ops_window", "window.time_ops"),
            ("event.tempo_ops_window", "window.tempo_ops"),
            ("event.midi_ops_window", "window.midi_ops"),
            ("event.midi_rtp", "window.rtp"),
            ("event.beat_detective", "window.beat_detective"),
            ("engine.history", "window.undo_history"),
        ];
        for (id, window) in twins {
            assert_eq!(crate::menus::window_command_of(id), Some(window), "{id}");
            assert!(!takes_keys(id) && !shared.bindable(&id.into()).is_some_and(listed), "{id} is not offered");
            assert!(r.set(id, Some("K")).is_err() && r.set(id, None).is_err(), "{id} takes no key");
            assert!(takes_keys(window), "{window} is");
        }
        for (id, _) in crate::menus::NOT_IMPLEMENTED {
            assert!(!takes_keys(id) && !shared.bindable(&(*id).into()).is_some_and(listed), "{id} is not offered");
            assert!(r.set(id, Some("K")).is_err(), "{id} takes no key");
            assert!(fixed_keys(id).contains("available yet"), "{id}");
        }
        assert_eq!(r, Rebinds::default());
        // Any other command that takes keys is the one its menu item runs.
        let items = crate::menus::ui_aliases();
        for command in soundcraft_engine::command_specs().iter().filter(|c| takes_keys(c.id) && !c.menu.is_empty()) {
            let item = [command.menu, &[command.label]].concat().join(" > ");
            let runs = crate::menus::command_for_path(&item, &items);
            // Its own keys import from a session; the menu item of that name imports an AAF.
            assert!(runs.as_deref() == Some(command.id) || command.id == "file.import_session_data", "{item} runs {runs:?}, not {}", command.id);
        }
    }

    /// A default that no key can be read from would be given away with nothing said.
    #[test]
    fn every_default_names_its_keys() {
        for (id, _, _, default) in commands().filter(|c| c.0 != "markers.recall") {
            for key in default.map(keys_in).unwrap_or_default() {
                assert!(parse(key).is_some(), "{id}: {key}");
            }
        }
    }

    #[test]
    fn the_changes_are_saved_as_a_plain_map() {
        let mut r = Rebinds::default();
        r.set("session.save", Some("Cmd+Alt+F9")).unwrap();
        let json = serde_json::to_value(&r).unwrap();
        assert_eq!(json, serde_json::json!({"session.save": ["Cmd+Alt+F9"]}));
        assert_eq!(serde_json::from_value::<Rebinds>(json).unwrap(), r);
    }

    #[test]
    fn two_commands_cannot_be_given_the_same_keys_at_once() {
        let two = |a: &str, b: &str| {
            Rebinds(BTreeMap::from([("session.save".to_owned(), vec![a.to_owned()]), ("window.shortcuts".to_owned(), vec![b.to_owned()])]))
        };
        let refused = two("F9", "F9").check(false).unwrap_err();
        assert!(refused.contains("session.save") && refused.contains("window.shortcuts"), "{refused}");
        // The same keys written another way are the same keys.
        assert!(two("Cmd+Alt+K", "cmd+alt+k").check(false).is_err());
        assert!(two("F9", "F8").check(false).is_ok());
        // The keys a command has by default beside a chord are not given to it: another command that took them has them.
        let save = default_of("session.save").unwrap();
        assert!(two("F9", save).check(false).is_ok());
        let mut taken = two(save, "F9");
        taken.0.insert("session.save_as".into(), vec![save.into()]);
        assert!(taken.check(false).is_err());
        // Commands that share their default (Play and Stop) keep sharing it.
        let space = default_of("transport.play").unwrap();
        assert_eq!(default_of("transport.stop"), Some(space));
        let mut shared = Rebinds(BTreeMap::from([("transport.play".to_owned(), vec![space.to_owned(), "F9".to_owned()])]));
        shared.0.insert("transport.stop".into(), vec![space.into()]);
        assert!(shared.check(false).is_ok());
        // One this build does not know takes no keys, so it conflicts with none.
        let mut later = two("F9", "F8");
        later.0.insert("a.later_command".into(), vec!["F9".into()]);
        assert!(later.check(false).is_ok());
    }

    #[test]
    fn a_set_state_is_written_and_refused_as_the_shortcut_command_does() {
        // Off macOS Ctrl with an arrow is how the registry writes Cmd with it, and Ctrl is not a key there otherwise.
        let up = default_of("track.height_up").unwrap();
        let mut r = Rebinds(BTreeMap::from([("window.shortcuts".to_owned(), vec!["Cmd+Up".to_owned()])]));
        r.check(false).unwrap();
        assert_eq!(r.0["window.shortcuts"], [up]);
        let mut ctrl = Rebinds(BTreeMap::from([("window.shortcuts".to_owned(), vec!["Ctrl+K".to_owned()])]));
        assert!(ctrl.check(false).is_err());
        assert!(ctrl.check(true).is_ok());
        let mut default = Rebinds(BTreeMap::from([("track.height_up".to_owned(), vec![up.to_owned()])]));
        assert!(default.check(false).is_ok(), "the default a command has with Ctrl can be given back");
    }

    #[test]
    fn clearing_preferences_by_command_keeps_the_mac_shortcut_clear() {
        for host_mac in [false, true] {
            on_platform(host_mac, || {
                let ctx = egui::Context::default();
                ctx.set_os(egui::os::OperatingSystem::Mac);
                let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
                app.docking_context = Some(ctx);
                let id = "setup.preferences";
                let result = command(&mut app, &serde_json::json!({"command": id, "shortcut": null})).unwrap();
                assert_eq!(result["changed"], true);
                assert_eq!(app.ui.shortcuts.shortcut_on(id, true), None);
                command(&mut app, &serde_json::json!({"command": "session.save", "shortcut": "Cmd+Alt+F9"})).unwrap();
                assert_eq!(app.ui.shortcuts.shortcut_on(id, true), None);
                assert_eq!(app.ui.shortcuts.shortcut_on("clip.identify_sync_point", true), None);
                let reset = command(&mut app, &serde_json::json!({"command": id, "reset": true})).unwrap();
                assert_eq!(reset["shortcut"], MAC_PREFERENCES);
                assert_eq!(reset["default"], MAC_PREFERENCES);
            });
        }
    }

    #[test]
    fn on_macos_command_comma_is_preferences_until_the_keys_go_elsewhere() {
        let comma = default_for("clip.identify_sync_point", false).unwrap();
        for host_mac in [false, true] {
            on_platform(host_mac, || {
                let unchanged = Rebinds::default();
                assert!(unchanged.shortcut_on("setup.preferences", true).is_some_and(|keys| same_chord(&keys, comma)));
                assert_eq!(unchanged.shortcut_on("clip.identify_sync_point", true), None);
                let mut dialog = unchanged.shared(true);
                assert!(dialog.bindings(&"clip.identify_sync_point".into()).is_empty());
                assert_eq!(dialog.bindings(&"setup.preferences".into()).len(), 1);
                dialog.clear(&"setup.preferences".into());
                let mut cleared = unchanged.clone();
                cleared.follow(&dialog);
                assert_eq!(cleared.shortcut_on("setup.preferences", true), None);
                assert_eq!(cleared.shortcut_on("clip.identify_sync_point", true), None);
                for id in ["setup.preferences", "clip.identify_sync_point"] {
                    assert_eq!(
                        unchanged.shortcut_on(id, false),
                        on_platform(false, || unchanged.shortcut_of(id)),
                        "{id}: elsewhere the keys are the registry's"
                    );
                }
                let moved = Rebinds(BTreeMap::from([("setup.preferences".to_owned(), vec!["Cmd+Shift+P".to_owned()])]));
                assert_eq!(moved.shortcut_on("setup.preferences", true).as_deref(), Some("Cmd+Shift+P"));
                assert_eq!(moved.shortcut_on("clip.identify_sync_point", true), None);
                let taken = Rebinds(BTreeMap::from([("window.shortcuts".to_owned(), vec![comma.to_owned()])]));
                assert_eq!(taken.shortcut_on("setup.preferences", true), None, "another command was given the keys");
            });
        }
    }
}
