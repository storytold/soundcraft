//! Setup › Keyboard Shortcuts: the shared Keyboard Shortcuts dialog (`craft_menu::shortcuts`) over
//! SoundCraft's commands (#2080). It edits a keymap made of the commands and the person's changes
//! ([`Rebinds::shared`](keymap::Rebinds::shared)); what is changed there is in force at once, so
//! the menus show it, and Cancel goes back to the shortcuts as they were when the dialog opened.

use crate::localization::text;
use crate::{SoundApp, keymap, shortcuts};
use craft_keymap::{Binding, CommandRef, Keymap};
use craft_menu::shortcuts::{FixedRow, HostedShortcuts, Options, Outcome};
use craft_ui::dialog::DialogResult;
use serde_json::{Value, json};

/// The size the dialog opens at, as far as the window has room for it.
const SIZE: egui::Vec2 = egui::vec2(1080.0, 880.0);

/// Opens the dialog, or closes it, as [`crate::UiState::show_shortcuts`] says.
pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    // An answer given between two passes, by a control client.
    finish(app);
    if !app.ui.show_shortcuts {
        if app.framework_dialogs.cancel::<HostedShortcuts>(ctx) {
            finish(app);
        }
    } else if !app.framework_dialogs.is_open::<HostedShortcuts>() {
        app.ui.shortcut_edit = Some(app.ui.shortcuts.clone());
        open(app, ctx.os().is_mac());
    }
}

/// Opens the dialog with the shortcuts as they are now, in the place of one that is open.
fn open(app: &mut SoundApp, mac: bool) {
    app.framework_dialogs.open(HostedShortcuts::new(app.ui.shortcuts.shared(mac)).options(options(mac)));
    // The one it took the place of was not answered by the person.
    let _ = app.framework_dialogs.take::<HostedShortcuts>();
}

/// Makes a change to the shortcuts that a command asked for. While the dialog is open the change is made in what Cancel
/// goes back to as well, so that Cancel undoes only what the person did there, and the dialog opens again with it at
/// once: no answer to it is from before the change.
pub(crate) fn change<T>(app: &mut SoundApp, change: impl Fn(&mut keymap::Rebinds) -> T) -> T {
    finish(app);
    let was = app.ui.shortcuts.clone();
    let answer = change(&mut app.ui.shortcuts);
    keymap::sync(&app.ui.shortcuts);
    if let Some(before) = &mut app.ui.shortcut_edit {
        change(before);
        if app.ui.shortcuts != was {
            open(app, keymap::on_mac(app));
        }
    }
    answer
}

/// Refuses the shortcuts a `ui.set` call set (`set`) as `ui.shortcut` does. Otherwise they are the ones there already.
pub(crate) fn check_state(app: &SoundApp, state: &mut crate::UiState, set: bool) -> Result<(), String> {
    if set { state.shortcuts.check(keymap::on_mac(app)) } else { Ok(()) }
}

/// Puts `state`, which `ui.set` read back from its saved form, in place of the UI state. What Cancel goes back to is not
/// saved, so it is kept here. Shortcuts the call set (`set`) are a command's change like any other.
pub(crate) fn put_state(app: &mut SoundApp, mut state: crate::UiState, set: bool) {
    let before = app.ui.shortcut_edit.take();
    // What screen readers are still to hear isn't saved either, so the state read back lacks it.
    state.announcement = std::mem::take(&mut app.ui.announcement);
    state.announcements = app.ui.announcements;
    state.kept_announcements = std::mem::take(&mut app.ui.kept_announcements);
    // The status is saved and kept, so the record of which Merge Markers warning it is stays with it.
    state.merge_markers_warning = std::mem::take(&mut app.ui.merge_markers_warning);
    // The ones in force until now stay for `change` to replace, so that an open dialog opens again with the new ones.
    let shortcuts = std::mem::replace(&mut state.shortcuts, app.ui.shortcuts.clone());
    app.ui = state;
    app.ui.shortcut_edit = before;
    if set {
        change(app, |r| r.clone_from(&shortcuts));
    }
}

/// Whether what runs now is an agent's, input it queued included (a key pressed in the dialog): the folders it may use are
/// in force then. The commands a person's keys run have the person's rights, so only the person says which keys run what.
fn by_agent() -> bool {
    soundcraft_engine::file_access::current().is_some_and(|roots| !roots.is_local())
}

/// Whether something was changed in the open dialog, which its Cancel would undo.
fn edited(app: &SoundApp) -> bool {
    app.ui.shortcut_edit.as_ref().is_some_and(|before| *before != app.ui.shortcuts)
}

/// `window.shortcuts`: opens the window, or closes it, as `value` says, else the other of the two. Closing it is the dialog's
/// Cancel, which is not an agent's to give once the person changed something there ([`finish`]). `None` for any other id.
pub(crate) fn command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    if id != "window.shortcuts" {
        return None;
    }
    let show = p.get("value").and_then(Value::as_bool).unwrap_or(!app.ui.show_shortcuts);
    if !show && by_agent() && edited(app) {
        return Some(Err("the person changed keyboard shortcuts in this window: only they can close it, with OK or Cancel".into()));
    }
    app.ui.show_shortcuts = show;
    Some(Ok(json!({"value": show})))
}

/// Puts what was changed in the dialog in force, and takes its answer: right after the dialogs ran. An agent changes nothing
/// there, and does not answer for a person who did: its Cancel would undo that, and after its OK theirs could not. The dialog
/// then opens again, and still goes back to the shortcuts from before the person's changes.
pub(crate) fn finish(app: &mut SoundApp) {
    let dialog = app.framework_dialogs.get_mut::<HostedShortcuts>();
    let changed = dialog.is_some_and(|d| d.take_outcomes().iter().any(|o| matches!(o, Outcome::Changed)));
    let answer = app.framework_dialogs.take::<HostedShortcuts>();
    if by_agent() && (changed || answer.is_some() && edited(app)) {
        open(app, keymap::on_mac(app));
        app.ui.say(
            if changed {
                text("An agent tried to change a keyboard shortcut. Only you can change them.")
            } else {
                text("An agent tried to close Keyboard Shortcuts over your changes. Only you can accept or cancel them.")
            }
            .to_owned(),
        );
        return;
    }
    if changed {
        take_changes(app);
    }
    let Some(answer) = answer else { return };
    let before = app.ui.shortcut_edit.take();
    match (answer, before) {
        (DialogResult::Ok(answer), _) => app.ui.shortcuts.follow(&answer.keymap),
        (_, Some(before)) => app.ui.shortcuts = before,
        (_, None) => {}
    }
    app.ui.show_shortcuts = false;
    keymap::sync(&app.ui.shortcuts);
}

/// Puts what was changed in the open dialog in force. It then lists the commands that keep their keys with the ones they
/// have now: one of those may have been given away, or come back.
fn take_changes(app: &mut SoundApp) {
    let mac = keymap::on_mac(app);
    let Some(dialog) = app.framework_dialogs.get_mut::<HostedShortcuts>() else { return };
    app.ui.shortcuts.follow(dialog.keymap());
    keymap::sync(&app.ui.shortcuts);
    let blank = HostedShortcuts::new(dialog.keymap().clone());
    *dialog = std::mem::replace(dialog, blank).options(options(mac));
}

fn options(mac: bool) -> Options {
    Options::default().with(|o| {
        o.size = Some(SIZE);
        // One press runs one command, so keys are taken from the command that has them or left there.
        o.allow_keep = false;
        o.summary = false;
        o.visible = Some(keymap::listed);
        o.fixed = fixed(mac);
        o.accept = Some(Box::new(move |command, binding| accept(&command.command.id, binding, mac)));
        o.after_edit = Some(Box::new(after_edit));
        o.instructions = Some(text("Choose a command's shortcut and press the new keys. Esc leaves it as it is.").to_owned());
    })
}

/// The commands that keep the keys they have ([`keymap::takes_keys`]), under their menu.
fn fixed(mac: bool) -> Vec<FixedRow> {
    keymap::commands()
        .filter(|(id, ..)| !keymap::takes_keys(id))
        .filter_map(|(id, label, menu, _)| {
            let keys = keymap::shown(id, mac);
            let group = menu.split(" > ").next().map(text).unwrap_or_default();
            (!keys.is_empty()).then(|| FixedRow::new(group, text(label), keys))
        })
        .collect()
}

/// Refuses keys that SoundCraft could not tell a press of, and any for a command that keeps its own.
fn accept(id: &str, binding: &Binding, mac: bool) -> Result<(), String> {
    if !keymap::takes_keys(id) {
        return Err(keymap::fixed_keys(id));
    }
    // Keys are all a shortcut can be here: a mouse click has none.
    let chord = binding.trigger.chord().map(|chord| keymap::registry_chord(&chord, mac));
    if chord.as_deref().and_then(shortcuts::parse).is_some() {
        return Ok(());
    }
    let chord = chord.unwrap_or_else(|| binding.to_string());
    Err(crate::localized_format!("{keys} cannot be a shortcut here.", keys = chord))
}

/// What an edit of one command's keys does to the others.
fn after_edit(keymap: &mut Keymap, command: &CommandRef, before: &Keymap) {
    take_back(keymap, command, before);
    keep_fixed(keymap);
}

/// The commands that a press of the binding's keys can run.
fn holders(keymap: &Keymap, binding: &Binding) -> Vec<CommandRef> {
    binding.trigger.chord().map(|chord| keymap.holders(&chord)).unwrap_or_default()
}

/// The commands that keep their keys have each of them that no other command was given, whatever the edit did.
fn keep_fixed(keymap: &mut Keymap) {
    let fixed: Vec<CommandRef> = keymap.catalog().iter().map(|c| &c.command).filter(|c| !keymap::takes_keys(&c.id)).cloned().collect();
    for command in fixed {
        keymap.reset(&command);
        for binding in keymap.default_bindings(&command) {
            if holders(keymap, &binding).iter().any(|holder| *holder != command) {
                keymap.remove(&command, &binding);
            }
        }
    }
}

/// A command that is given its default keys back takes them from the one they were given to.
fn take_back(keymap: &mut Keymap, command: &CommandRef, before: &Keymap) {
    let reset = |k: &Keymap| k.overrides().get(&command.key()).is_none();
    if !reset(keymap) || reset(before) {
        return;
    }
    for binding in keymap.default_bindings(command) {
        for holder in holders(keymap, &binding) {
            // Two commands can have the same keys by default: neither took them.
            if holder != *command && !keymap.default_bindings(&holder).contains(&binding) {
                keymap.remove(&holder, &binding);
            }
        }
    }
}
