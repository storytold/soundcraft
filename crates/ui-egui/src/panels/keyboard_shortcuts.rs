//! Setup › Keyboard Shortcuts: every command that is in a menu or has a shortcut, with the keys
//! it has now. A command's keys button waits for the next key press and makes it the shortcut
//! (#2080); Clear leaves the command without one and Reset gives the default back. Keys another
//! command has are not taken until the person says so.

use crate::theme::mono;
use crate::{SoundApp, keymap};
use egui::{Button, Label, Layout, RichText, Ui, vec2};

const KEYS_WIDTH: f32 = 150.0;
const NAME_WIDTH: f32 = 230.0;
const MENU_WIDTH: f32 = 170.0;

/// One command in the list.
struct Row {
    id: &'static str,
    label: String,
    menu: String,
    /// The shortcut in force, as it is shown.
    keys: Option<String>,
    changed: bool,
    /// For a command whose default keys were given to another: those keys and that command.
    lost: Option<(String, String)>,
}

enum Action {
    Listen(&'static str),
    Clear(&'static str),
    Reset(&'static str),
}

pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_shortcuts;
    if !open {
        app.ui.shortcut_edit.listening = None;
        app.ui.shortcut_edit.conflict = None;
        return;
    }
    let mac = ctx.os().is_mac();
    super::windows::win(ctx, &mut open, "Keyboard Shortcuts", vec2(700.0, 520.0), |ui| body(app, ui, mac));
    app.ui.show_shortcuts = open;
}

fn body(app: &mut SoundApp, ui: &mut Ui, mac: bool) {
    ui.horizontal(|ui| {
        let label = ui.label(crate::localization::text("Search"));
        ui.add(egui::TextEdit::singleline(&mut app.ui.shortcut_edit.search).desired_width(220.0)).labelled_by(label.id);
        let any_changed = !app.ui.shortcuts.0.is_empty();
        if ui.add_enabled(any_changed, Button::new(crate::localization::text("Reset All"))).clicked() {
            keymap::restore(app, None, mac);
        }
    });
    ui.label(RichText::new(crate::localization::text("Choose a command's keys, then press the new ones. Esc cancels.")).small());
    conflict(app, ui, mac);
    ui.separator();
    let rows = rows(app, mac);
    if rows.is_empty() {
        ui.label(crate::localization::text("No command matches the search."));
        return;
    }
    let height = ui.spacing().interact_size.y;
    let mut action = None;
    egui::ScrollArea::vertical().auto_shrink(false).show_rows(ui, height, rows.len(), |ui, range| {
        for r in &rows[range] {
            action = row(ui, r, app.ui.shortcut_edit.listening == Some(r.id)).or(action.take());
        }
    });
    match action {
        Some(Action::Listen(id)) => {
            app.ui.shortcut_edit.conflict = None;
            app.ui.shortcut_edit.listening = Some(id);
        }
        Some(Action::Clear(id)) => keymap::give(app, id, None, mac),
        Some(Action::Reset(id)) => keymap::restore(app, Some(id), mac),
        None => {}
    }
}

/// The keys pressed for a command that another command has: take them, or leave them.
fn conflict(app: &mut SoundApp, ui: &mut Ui, mac: bool) {
    let Some(c) = app.ui.shortcut_edit.conflict.clone() else { return };
    let keys = crate::shortcuts::display_shortcut(&c.chord, mac);
    let (command, holder) = (keymap::label_of(c.command), keymap::label_of(c.holder));
    ui.horizontal_wrapped(|ui| {
        ui.label(crate::localized_format!(
            "{keys} is the shortcut of {holder}. Give it to {command} instead?",
            keys = keys,
            holder = holder,
            command = command
        ));
        let replace = ui.button(crate::localization::text("Replace"));
        // A person who gave the keys from the keyboard answers from it too.
        if std::mem::take(&mut app.ui.shortcut_edit.conflict_asked) {
            replace.request_focus();
        }
        if replace.clicked() {
            keymap::give(app, c.command, Some(&c.chord), mac);
        } else if ui.button(crate::localization::text("Keep")).clicked() {
            app.ui.shortcut_edit.conflict = None;
        }
    });
}

/// The commands the search leaves, in the registry's order.
fn rows(app: &SoundApp, mac: bool) -> Vec<Row> {
    let wanted = app.ui.shortcut_edit.search.trim().to_lowercase();
    keymap::commands()
        .filter(|(_, _, menu, default)| !menu.is_empty() || default.is_some())
        .map(|(id, label, menu, _)| Row {
            id,
            label: crate::localization::text(label).to_owned(),
            menu: menu.split(" > ").map(crate::localization::text).collect::<Vec<_>>().join(" › "),
            keys: app.ui.shortcuts.shortcut_of(id).map(|s| crate::shortcuts::display_shortcut(&s, mac)),
            changed: app.ui.shortcuts.is_changed(id),
            lost: lost(app, id, mac),
        })
        .filter(|r| {
            wanted.is_empty() || [Some(&r.label), Some(&r.menu), r.keys.as_ref()].into_iter().flatten().any(|s| s.to_lowercase().contains(&wanted))
        })
        .collect()
}

/// The default keys of `id` and the command they were given to, when `id` has none for that.
fn lost(app: &SoundApp, id: &str, mac: bool) -> Option<(String, String)> {
    let shortcuts = &app.ui.shortcuts;
    let default = keymap::default_of(id).filter(|_| !shortcuts.is_changed(id) && shortcuts.shortcut_of(id).is_none())?;
    let taker = shortcuts.holder_of(default, id)?;
    Some((crate::shortcuts::display_shortcut(default, mac), keymap::label_of(taker)))
}

/// A cell of fixed width whose text starts at the left.
fn cell(ui: &mut Ui, width: f32, text: RichText) {
    let size = vec2(width, ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(size, Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(width);
        ui.add(Label::new(text).truncate());
    });
}

fn row(ui: &mut Ui, r: &Row, listening: bool) -> Option<Action> {
    let mut action = None;
    ui.push_id(r.id, |ui| {
        ui.horizontal(|ui| {
            let height = ui.spacing().interact_size.y;
            let shown = if listening {
                crate::localization::text("Press the keys…").to_owned()
            } else {
                r.keys.clone().unwrap_or_else(|| crate::localization::text("None").to_owned())
            };
            let keys = ui.add_sized([KEYS_WIDTH, height], Button::new(RichText::new(&shown).font(mono(11.0))).selected(listening));
            // A screen reader hears which command the keys belong to, not the keys alone.
            let name = crate::localized_format!("{command}, shortcut: {keys}", command = r.label, keys = shown);
            keys.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, listening, &name));
            let keys = match &r.lost {
                Some((default, taker)) => keys.on_hover_text(crate::localized_format!(
                    "Its keys, {keys}, were given to {command}. Reset that command to give them back.",
                    keys = default,
                    command = taker
                )),
                None => keys,
            };
            if listening {
                // Tab and the arrows are keys to give, not a way out of the button.
                let all = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
                ui.memory_mut(|m| m.set_focus_lock_filter(keys.id, all));
            }
            if keys.clicked() {
                action = Some(Action::Listen(r.id));
            }
            cell(ui, NAME_WIDTH, RichText::new(&r.label));
            cell(ui, MENU_WIDTH, RichText::new(&r.menu).small());
            let clear = ui.add_enabled(r.keys.is_some(), Button::new(crate::localization::text("Clear")));
            let name = crate::localized_format!("Clear the shortcut of {command}", command = r.label);
            clear.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, r.keys.is_some(), &name));
            if clear.clicked() {
                action = Some(Action::Clear(r.id));
            }
            let reset = ui.add_enabled(r.changed, Button::new(crate::localization::text("Reset")));
            let name = crate::localized_format!("Reset the shortcut of {command}", command = r.label);
            reset.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, r.changed, &name));
            if reset.clicked() {
                action = Some(Action::Reset(r.id));
            }
        });
    });
    action
}
