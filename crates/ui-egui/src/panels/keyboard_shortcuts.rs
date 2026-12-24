//! Setup › Keyboard Shortcuts: the shared Keyboard Shortcuts dialog (`craft_menu::shortcuts`) over
//! SoundCraft's commands (#2080). It edits a keymap made of the commands and the person's changes
//! ([`Rebinds::shared`](keymap::Rebinds::shared)); what is changed there is in force at once, so
//! the menus show it, and Cancel goes back to the shortcuts as they were when the dialog opened.

use crate::localization::text;
use crate::{SoundApp, keymap, shortcuts};
use craft_keymap::{Binding, CommandRef, Keymap};
use craft_menu::shortcuts::{FixedRow, HostedShortcuts, Options, Outcome};
use craft_ui::dialog::DialogResult;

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

/// Puts `state`, which `ui.set` read back from its saved form, in place of the UI state. What Cancel goes back to is not
/// saved, so it is kept here. Shortcuts the call set (`set`) are a command's change like any other.
pub(crate) fn put_state(app: &mut SoundApp, mut state: crate::UiState, set: bool) {
    let before = app.ui.shortcut_edit.take();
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

/// Whether an agent is closing the dialog over edits the person made there and has not answered: its OK would make them
/// permanent and its Cancel would undo them, and only the person says which.
pub(crate) fn agent_closing_edits(app: &SoundApp) -> bool {
    by_agent() && app.ui.shortcut_edit.as_ref().is_some_and(|before| *before != app.ui.shortcuts)
}

/// `window.shortcuts`: opens or closes the dialog (`{value}` sets it, no `value` flips it). Closing it answers the person's
/// edits there (Cancel puts the old shortcuts back), which is not for an agent to do. `None` for any other command.
pub(crate) fn command(app: &mut SoundApp, id: &str, p: &serde_json::Value) -> Option<Result<serde_json::Value, String>> {
    if id != "window.shortcuts" {
        return None;
    }
    let was = app.ui.show_shortcuts;
    app.ui.show_shortcuts = p.get("value").and_then(serde_json::Value::as_bool).unwrap_or(!was);
    if !app.ui.show_shortcuts && agent_closing_edits(app) {
        app.ui.show_shortcuts = true;
        return Some(Err("closing Keyboard Shortcuts accepts or cancels the person's changes there; only the person can".into()));
    }
    Some(Ok(serde_json::json!({"value": app.ui.show_shortcuts})))
}

/// Puts what was changed in the dialog in force, and takes its answer: right after the dialogs ran.
pub(crate) fn finish(app: &mut SoundApp) {
    let (mut stale_rows, mac) = (false, keymap::on_mac(app));
    if let Some(dialog) = app.framework_dialogs.get_mut::<HostedShortcuts>()
        && dialog.take_outcomes().iter().any(|o| matches!(o, Outcome::Changed))
    {
        if by_agent() {
            open(app, keymap::on_mac(app));
            app.ui.status = text("An agent tried to change a keyboard shortcut. Only you can change them.").to_owned();
            return;
        }
        keymap::sync(&app.ui.shortcuts);
        let rows = fixed_texts(mac);
        app.ui.shortcuts.follow(dialog.keymap());
        keymap::sync(&app.ui.shortcuts);
        // The rows of the commands that keep their keys are made when the dialog opens: one that lost a key to this edit
        // (F8 of Edit Tool), or got it back, is opened again to show it.
        stale_rows = fixed_texts(mac) != rows;
    }
    let Some(answer) = app.framework_dialogs.take::<HostedShortcuts>() else {
        if stale_rows {
            open(app, mac);
        }
        return;
    };
    if agent_closing_edits(app) {
        // Neither answer is the person's: the dialog stays, with the edits in force and what Cancel goes back to as they were.
        open(app, keymap::on_mac(app));
        app.ui.show_shortcuts = true;
        app.ui.status = text("An agent tried to close Keyboard Shortcuts over your changes. Only you can accept or cancel them.").to_owned();
        return;
    }
    let before = app.ui.shortcut_edit.take();
    match (answer, before) {
        (DialogResult::Ok(answer), _) => app.ui.shortcuts.follow(&answer.keymap),
        (_, Some(before)) => app.ui.shortcuts = before,
        (_, None) => {}
    }
    app.ui.show_shortcuts = false;
    keymap::sync(&app.ui.shortcuts);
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

/// What the fixed rows show: each one's label and keys, in the order they are listed.
fn fixed_texts(mac: bool) -> Vec<(String, String)> {
    fixed(mac).into_iter().map(|row| (row.label, row.keys)).collect()
}

/// Refuses keys that SoundCraft could not tell a press of, and any for a command that keeps its own.
fn accept(id: &str, binding: &Binding, mac: bool) -> Result<(), String> {
    if !keymap::takes_keys(id) {
        return Err(keymap::fixed_keys(id));
    }
    let chord = keymap::registry_chord(&binding.trigger.chord, mac);
    if shortcuts::parse(&chord).is_some() { Ok(()) } else { Err(crate::localized_format!("{keys} cannot be a shortcut here.", keys = chord)) }
}

/// What an edit of one command's keys does to the others.
fn after_edit(keymap: &mut Keymap, command: &CommandRef, before: &Keymap) {
    take_back(keymap, command, before);
    keep_fixed(keymap);
}

/// The commands that keep their keys have each of them that no other command was given, whatever the edit did.
fn keep_fixed(keymap: &mut Keymap) {
    let fixed: Vec<CommandRef> = keymap.catalog().iter().map(|c| &c.command).filter(|c| !keymap::takes_keys(&c.id)).cloned().collect();
    for command in fixed {
        keymap.reset(&command);
        for binding in keymap.default_bindings(&command) {
            if keymap.holders(&binding.trigger.chord).iter().any(|holder| *holder != command) {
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
        for holder in keymap.holders(&binding.trigger.chord) {
            // Two commands can have the same keys by default: neither took them.
            if holder != *command && !keymap.default_bindings(&holder).contains(&binding) {
                keymap.remove(&holder, &binding);
            }
        }
    }
}
