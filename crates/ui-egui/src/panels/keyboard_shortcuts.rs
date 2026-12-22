//! Setup › Keyboard Shortcuts: the shared Keyboard Shortcuts dialog (`craft_menu::shortcuts`) over
//! SoundCraft's commands (#2080). It edits a keymap made of the commands and the person's changes
//! ([`Rebinds::shared`](keymap::Rebinds::shared)); what is changed there is in force at once, so
//! the menus show it, and Cancel goes back to the shortcuts as they were when the dialog opened.

use crate::localization::text;
use crate::{SoundApp, keymap, shortcuts};
use craft_keymap::{Binding, CommandDef, CommandRef, Keymap};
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
        return;
    }
    let shown = app.ui.shortcut_edit.as_ref().is_some_and(|e| e.shown == app.ui.shortcuts);
    if shown && app.framework_dialogs.is_open::<HostedShortcuts>() {
        return;
    }
    let mac = ctx.os().is_mac();
    app.framework_dialogs.open(HostedShortcuts::new(app.ui.shortcuts.shared(mac)).options(options(mac)));
    // The one it took the place of was not answered by the person.
    let _ = app.framework_dialogs.take::<HostedShortcuts>();
    app.ui.shortcut_edit = Some(keymap::Editing { before: app.ui.shortcuts.clone(), shown: app.ui.shortcuts.clone() });
}

/// Puts what was changed in the dialog in force, and takes its answer: right after the dialogs ran.
pub(crate) fn finish(app: &mut SoundApp) {
    if let Some(dialog) = app.framework_dialogs.get_mut::<HostedShortcuts>()
        && dialog.take_outcomes().iter().any(|o| matches!(o, Outcome::Changed))
    {
        app.ui.shortcuts.follow(dialog.keymap());
        if let Some(edit) = &mut app.ui.shortcut_edit {
            edit.shown = app.ui.shortcuts.clone();
        }
        keymap::sync(&app.ui.shortcuts);
    }
    let Some(answer) = app.framework_dialogs.take::<HostedShortcuts>() else { return };
    let edit = app.ui.shortcut_edit.take();
    match (answer, edit) {
        (DialogResult::Ok(answer), _) => app.ui.shortcuts.follow(&answer.keymap),
        (_, Some(edit)) => app.ui.shortcuts = edit.before,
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
        o.visible = Some(|c| !c.paths.is_empty() || !c.defaults.is_empty());
        o.fixed = fixed(mac);
        o.accept = Some(Box::new(accept));
        o.after_edit = Some(Box::new(take_back));
        o.instructions = Some(text("Choose a command's shortcut and press the new keys. Esc leaves it as it is.").to_owned());
    })
}

/// The commands that keep the keys they have ([`keymap::takes_keys`]), under their menu.
fn fixed(mac: bool) -> Vec<FixedRow> {
    keymap::commands()
        .filter(|(id, ..)| !keymap::takes_keys(id))
        .filter_map(|(_, label, menu, default)| {
            let keys = shortcuts::display_shortcut(default?, mac);
            let group = menu.split(" > ").next().map(text).unwrap_or_default();
            (!keys.is_empty()).then(|| FixedRow::new(group, text(label), keys))
        })
        .collect()
}

/// Refuses keys that SoundCraft could not tell a press of.
fn accept(_: &CommandDef, binding: &Binding) -> Result<(), String> {
    let chord = keymap::registry_chord(&binding.trigger.chord);
    if shortcuts::parse(&chord).is_some() { Ok(()) } else { Err(crate::localized_format!("{keys} cannot be a shortcut here.", keys = chord)) }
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
