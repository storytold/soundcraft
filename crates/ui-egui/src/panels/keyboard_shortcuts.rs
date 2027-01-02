//! Setup › Keyboard Shortcuts: the shared Keyboard Shortcuts dialog (`craft_menu::shortcuts`) over
//! SoundCraft's commands (#2080) and the person's named sets of them (#72). It edits a keymap made of
//! the commands and the person's changes ([`Rebinds::shared`](keymap::Rebinds::shared)), and the sets
//! ([`Sets::profiles`](keymap::Sets::profiles)); what is changed there is in force at once, so the menus
//! show it, and Cancel goes back to the shortcuts and the sets as they were when the dialog opened.

use crate::localization::{error_text, text};
use crate::{SoundApp, UiState, keymap, shortcuts};
use craft_keymap::{Binding, CommandRef, Keymap, Profiles};
use craft_menu::shortcuts::{FixedRow, HostedShortcuts, Options, Outcome};
use craft_ui::dialog::DialogResult;
use serde_json::{Value, json};
use soundcraft_engine::io;
use std::path::{Path, PathBuf};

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
        app.ui.shortcut_edit = Some(keymap::Before::of(&app.ui));
        open(app, ctx.os().is_mac());
    }
}

/// Opens the dialog with the shortcuts and the sets as they are now, in the place of one that is open.
fn open(app: &mut SoundApp, mac: bool) {
    let dialog = HostedShortcuts::new(app.ui.shortcuts.shared(mac)).sets(app.ui.shortcut_sets.profiles(mac), keymap::sets::builtins());
    app.framework_dialogs.open(dialog.options(options(mac)));
    // The one it took the place of was not answered by the person.
    let _ = app.framework_dialogs.take::<HostedShortcuts>();
}

/// Makes a change to the shortcuts or the sets that a command asked for. While the dialog is open the change is made in what Cancel
/// goes back to as well, so that Cancel undoes only what the person did there, and the dialog opens again with it at
/// once: no answer to it is from before the change. A change that cannot be made in both, such as one of a set the person
/// just made there, is refused: Cancel would lose it. A change that is refused changes nothing.
pub(crate) fn change<T>(app: &mut SoundApp, change: impl Fn(&mut keymap::Rebinds, &mut keymap::Sets) -> Result<T, String>) -> Result<T, String> {
    finish(app);
    let was = keymap::Before::of(&app.ui);
    let mut new = was.clone();
    let answer = change(&mut new.shortcuts, &mut new.sets)?;
    if let Some(before) = &mut app.ui.shortcut_edit {
        let mut changed = before.clone();
        change(&mut changed.shortcuts, &mut changed.sets).map_err(|e| answer_first(&e))?;
        *before = changed;
    }
    let reopen = app.ui.shortcut_edit.is_some() && new != was;
    (app.ui.shortcuts, app.ui.shortcut_sets) = (new.shortcuts, new.sets);
    keymap::sync(&app.ui.shortcuts);
    if reopen {
        open(app, keymap::on_mac(app));
    }
    Ok(answer)
}

/// What `ui.set` changes of the shortcuts and the sets, by `patch`, what it was called with.
struct Patched<'a> {
    shortcuts: bool,
    /// Every set is replaced by the ones given.
    sets: bool,
    /// Only the set in use is named: it is picked, and every set stays.
    pick: Option<&'a str>,
}

fn patched(patch: &Value) -> Patched<'_> {
    let sets = patch.get("shortcut_sets");
    let replaced = sets.is_some_and(|s| s.get("sets").is_some());
    let named = sets.filter(|_| !replaced).and_then(|s| s.get("active")?.as_str());
    let pick = named.map(|name| if name.is_empty() { keymap::sets::DEFAULT_SET } else { name });
    Patched { shortcuts: patch.get("shortcuts").is_some(), sets: replaced, pick }
}

/// Refuses the shortcuts and the sets of `state` that the commands for them refuse, and writes the others as those keep
/// them. Without them in `patch`, what `ui.set` was called with, they are the ones there already.
pub(crate) fn check_state(app: &SoundApp, state: &mut UiState, patch: &Value) -> Result<(), String> {
    let patched = patched(patch);
    let mac = keymap::on_mac(app);
    if patched.shortcuts {
        state.shortcuts.check(mac)?;
    }
    if patched.sets {
        return state.shortcut_sets.check(mac);
    }
    state.shortcut_sets.clone_from(&app.ui.shortcut_sets);
    let Some(name) = patched.pick else { return Ok(()) };
    state.shortcut_sets.pick(name, &mut state.shortcuts.clone(), mac)?;
    let before = app.ui.shortcut_edit.clone();
    before.map_or(Ok(()), |mut before| before.sets.pick(name, &mut before.shortcuts, mac).map_err(|e| answer_first(&e)))
}

fn answer_first(why: &str) -> String {
    format!("the changes in the open Keyboard Shortcuts dialog come first: press OK or Cancel there ({why})")
}

/// Puts `state`, which `ui.set` read back from its saved form, in place of the UI state. What Cancel goes back to is not
/// saved, so it is kept here. Shortcuts and sets in `patch`, what the call was given, are a command's change like any other.
pub(crate) fn put_state(app: &mut SoundApp, mut state: UiState, patch: &Value) {
    let before = app.ui.shortcut_edit.take();
    // What screen readers are still to hear isn't saved either, so the state read back lacks it.
    state.announcement = std::mem::take(&mut app.ui.announcement);
    state.announcements = app.ui.announcements;
    state.kept_announcements = std::mem::take(&mut app.ui.kept_announcements);
    // The status is saved and kept, so the record of which Merge Markers warning it is stays with it.
    state.merge_markers_warning = std::mem::take(&mut app.ui.merge_markers_warning);
    // The ones in force until now stay for `change` to replace, so that an open dialog opens again with the new ones.
    let new = keymap::Before::of(&state);
    state.shortcuts.clone_from(&app.ui.shortcuts);
    state.shortcut_sets.clone_from(&app.ui.shortcut_sets);
    app.ui = state;
    app.ui.shortcut_edit = before;
    let (patched, mac) = (patched(patch), keymap::on_mac(app));
    if patched.shortcuts || patched.sets || patched.pick.is_some() {
        finish(app);
        // Where the person picked another set in the open dialog, the one the call puts in use can be what Cancel goes back
        // to. Its new shortcuts are in force there too.
        let put_in_use = patched.sets && new.sets.active_name() != app.ui.shortcut_sets.active_name();
        // They were checked before, so nothing is refused here.
        let _ = change(app, |now, kept| {
            let was = kept.active_name().to_owned();
            if patched.sets {
                kept.clone_from(&new.sets);
            }
            if let Some(name) = patched.pick {
                kept.pick(name, now, mac)?;
            } else if put_in_use || kept.active_name() != was {
                *now = kept.get(kept.active_name()).unwrap_or_default();
            }
            if patched.shortcuts {
                now.clone_from(&new.shortcuts);
            }
            Ok(())
        });
    }
}

/// Whether what runs now is an agent's, input it queued included (a key pressed in the dialog): the folders it may use are
/// in force then. The commands a person's keys run have the person's rights, so only the person says which keys run what.
fn by_agent() -> bool {
    soundcraft_engine::file_access::current().is_some_and(|roots| !roots.is_local())
}

/// Whether something was changed in the open dialog, which its Cancel would undo.
fn edited(app: &SoundApp) -> bool {
    app.ui.shortcut_edit.as_ref().is_some_and(|before| *before != keymap::Before::of(&app.ui))
}

/// The window's own command, and the two that change what it shows. `None` for any other id.
pub(crate) fn command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    match id {
        "window.shortcuts" => Some(show_command(app, p)),
        "ui.shortcut" => Some(keymap::command(app, p)),
        "ui.shortcut_set" => Some(keymap::sets::command(app, p)),
        _ => None,
    }
}

/// `window.shortcuts`: opens the window, or closes it, as `value` says, else the other of the two. Closing it is the dialog's
/// Cancel, which is not an agent's to give once the person changed something there ([`finish`]).
fn show_command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let show = p.get("value").and_then(Value::as_bool).unwrap_or(!app.ui.show_shortcuts);
    if !show && by_agent() && edited(app) {
        return Err("the person changed keyboard shortcuts in this window: only they can close it, with OK or Cancel".into());
    }
    app.ui.show_shortcuts = show;
    Ok(json!({"value": show}))
}

/// Puts what was changed in the dialog in force, and takes its answer: right after the dialogs ran. An agent changes nothing
/// there, and does not answer for a person who did: its Cancel would undo that, and after its OK theirs could not. The dialog
/// then opens again, and still goes back to the shortcuts from before the person's changes.
pub(crate) fn finish(app: &mut SoundApp) {
    let outcomes = app.framework_dialogs.get_mut::<HostedShortcuts>().map(HostedShortcuts::take_outcomes).unwrap_or_default();
    // What the Save before an import changed is reported a pass after the import itself.
    let changed = outcomes.iter().any(|o| matches!(o, Outcome::Changed | Outcome::Import { .. }));
    let answer = app.framework_dialogs.take::<HostedShortcuts>();
    let agent = by_agent();
    if agent && (changed || answer.is_some() && edited(app)) {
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
    for outcome in outcomes {
        file_step(app, &outcome);
    }
    let Some(answer) = answer else { return };
    let before = app.ui.shortcut_edit.take();
    match (answer, before) {
        // OK stores the shortcuts in force in the set in use, or in a new one, also with nothing changed in the dialog. That
        // is the person's to do: after an agent's OK the sets are as they were.
        (DialogResult::Ok(_), _) if agent => {}
        (DialogResult::Ok(answer), _) => follow(&mut app.ui, &answer.keymap, answer.profiles.as_ref()),
        (_, Some(before)) => (app.ui.shortcuts, app.ui.shortcut_sets) = (before.shortcuts, before.sets),
        (_, None) => {}
    }
    app.ui.show_shortcuts = false;
    keymap::sync(&app.ui.shortcuts);
}

/// Takes over the shortcuts and the sets as the dialog has them.
fn follow(ui: &mut UiState, keymap: &Keymap, profiles: Option<&Profiles>) {
    let mac = keymap.platform().is_mac();
    let sets = &mut ui.shortcut_sets;
    let was = (sets.active_name().to_owned(), sets.is_modified(&ui.shortcuts, mac));
    ui.shortcuts.follow(keymap);
    let Some(profiles) = profiles else { return };
    sets.follow(profiles, &ui.shortcuts, mac);
    // Two sets can look the same here and differ in keys only another system has. The shortcuts of the one that was picked,
    // or gone back to, are in force with those too.
    if !sets.is_modified(&ui.shortcuts, mac) && (was.1 || was.0 != sets.active_name()) {
        ui.shortcuts = sets.get(sets.active_name()).unwrap_or_default();
    }
}

/// Puts what was changed in the open dialog in force. It then lists the commands that keep their keys with the ones they
/// have now: one of those may have been given away, or come back.
fn take_changes(app: &mut SoundApp) {
    let mac = keymap::on_mac(app);
    let Some(dialog) = app.framework_dialogs.get_mut::<HostedShortcuts>() else { return };
    follow(&mut app.ui, dialog.keymap(), dialog.profiles());
    keymap::sync(&app.ui.shortcuts);
    let blank = HostedShortcuts::new(dialog.keymap().clone());
    *dialog = std::mem::replace(dialog, blank).options(options(mac));
}

/// Import… and Export… of the dialog, which leaves the files to the app. What goes wrong is said in the dialog.
fn file_step(app: &mut SoundApp, asked: &Outcome) {
    let done = match asked {
        Outcome::Import { .. } => import(app),
        Outcome::Export { name, json, .. } => export(app, name, json),
        _ => Ok(()),
    };
    if let (Err(why), Some(dialog)) = (done, app.framework_dialogs.get_mut::<HostedShortcuts>()) {
        dialog.show_error(why);
    }
}

/// Adds the set of a file the person picks, which the dialog then has in use.
fn import(app: &mut SoundApp) -> Result<(), String> {
    let pick = app.services.pick_open.as_ref().ok_or_else(|| text("Files cannot be opened here.").to_owned())?;
    let Some(path) = pick("window.shortcuts", &["json"]) else { return Ok(()) };
    let file = io::read_text(path).map_err(|e| error_text(&e.to_string()))?;
    let (file, set, left_out) = keymap::sets::checked_file(&file, keymap::on_mac(app))?;
    let context = app.docking_context.clone();
    let (Some(ctx), Some(dialog)) = (context, app.framework_dialogs.get_mut::<HostedShortcuts>()) else { return Ok(()) };
    // It says itself why it refuses a file.
    let Ok(name) = dialog.import_text(&ctx, &file) else { return Ok(()) };
    take_changes(app);
    // The dialog has no keys that only another system has. The set is no copy of one that looks the same without them.
    app.ui.shortcut_sets.sets.insert(name, set.clone());
    app.ui.shortcuts = set;
    keymap::sync(&app.ui.shortcuts);
    if left_out.is_empty() {
        return Ok(());
    }
    Err(crate::localized_format!("Left out of the set, as they cannot be pressed here: {keys}", keys = left_out.join(", ")))
}

/// Writes the set the dialog shows, `json`, to a file the person picks.
fn export(app: &mut SoundApp, name: &str, json: &str) -> Result<(), String> {
    let suggested = format!("{}.json", io::sanitize_name(name));
    let picked = match &app.services.pick_save {
        Some(pick) => pick("window.shortcuts", Path::new(&suggested)),
        // The web build gives the file to the browser, which saves it.
        None if cfg!(target_arch = "wasm32") => Some(PathBuf::from(suggested)),
        None => return Err(text("Files cannot be saved here.").to_owned()),
    };
    let Some(path) = picked else { return Ok(()) };
    let file = crate::dialogs::unicode(&path).map_err(|e| error_text(&e.to_string()))?;
    io::write_file(file, json.as_bytes()).map_err(|e| error_text(&e.to_string()))?;
    app.ui.say(crate::localized_format!("Shortcut set {set} saved to {file}", set = name, file = file));
    Ok(())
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
