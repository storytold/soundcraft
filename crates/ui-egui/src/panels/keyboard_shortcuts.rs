//! Setup › Keyboard Shortcuts: every command that is in a menu or has a shortcut, with the keys
//! it has now. A command's keys button waits for the next key press and makes it the shortcut
//! (#2080); Clear leaves the command without one and Reset gives the default back. Keys another
//! command has are not taken until the person says so.

use crate::localization::text;
use crate::theme::mono;
use crate::{SoundApp, keymap};
use egui::{Align, Button, Label, Layout, Rect, RichText, Sense, Ui, UiBuilder, pos2, vec2};

/// The height of every line of the list: a menu's heading or a command.
const LINE: f32 = 24.0;
const MENU_WIDTH: f32 = 150.0;
const KEYS_WIDTH: f32 = 170.0;
const ACTIONS_WIDTH: f32 = 120.0;
/// The heading of the commands that are in no menu.
const NO_MENU: &str = "Other";

/// One command in the list.
struct Row {
    id: &'static str,
    label: String,
    /// The menu of the menu bar the command is in, which is the heading it is listed under.
    area: String,
    /// The submenus on the way to it, if any.
    submenu: String,
    /// The shortcut in force, as it is shown.
    keys: Option<String>,
    changed: bool,
    /// For a command whose default keys were given to another: those keys and that command.
    lost: Option<(String, String)>,
}

/// One line of the list.
enum Line {
    Heading(String),
    Command { row: Row, striped: bool },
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
    super::windows::win(ctx, &mut open, "Keyboard Shortcuts", vec2(780.0, 560.0), |ui| body(app, ui, mac));
    app.ui.show_shortcuts = open;
}

fn body(app: &mut SoundApp, ui: &mut Ui, mac: bool) {
    let all = all(app, mac);
    filters(&mut app.ui.shortcut_edit, ui, &areas(&all));
    conflict(app, ui, mac);
    ui.add_space(2.0);
    let lines = lines(all.into_iter().filter(|r| listed(&app.ui.shortcut_edit, r)).collect());
    let action = if lines.is_empty() {
        ui.label(text("No command matches the search."));
        None
    } else {
        header(ui);
        list(ui, &lines, app.ui.shortcut_edit.listening)
    };
    footer(app, ui, mac);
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

/// What narrows the list: the search, the changed shortcuts only, and one menu.
fn filters(edit: &mut keymap::Editing, ui: &mut Ui, areas: &[String]) {
    ui.horizontal(|ui| {
        let label = ui.label(text("Search"));
        ui.add(egui::TextEdit::singleline(&mut edit.search).desired_width(220.0).hint_text(text("Name, menu or keys"))).labelled_by(label.id);
        ui.add_space(12.0);
        let label = ui.label(text("Menu"));
        let shown = if edit.area.is_empty() { text("All").to_owned() } else { edit.area.clone() };
        let menu = egui::ComboBox::from_id_salt("shortcut_area").selected_text(shown).show_ui(ui, |ui| {
            ui.selectable_value(&mut edit.area, String::new(), text("All"));
            for area in areas {
                ui.selectable_value(&mut edit.area, area.clone(), area);
            }
        });
        menu.response.labelled_by(label.id);
        ui.add_space(12.0);
        ui.toggle_value(&mut edit.changed_only, text("Changed")).on_hover_text(text("List only the commands whose shortcut was changed"));
    });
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
        let replace = ui.button(text("Replace"));
        // A person who gave the keys from the keyboard answers from it too.
        if std::mem::take(&mut app.ui.shortcut_edit.conflict_asked) {
            replace.request_focus();
        }
        if replace.clicked() {
            keymap::give(app, c.command, Some(&c.chord), mac);
        } else if ui.button(text("Keep")).clicked() {
            app.ui.shortcut_edit.conflict = None;
        }
    });
}

/// Every command that is in a menu or has a shortcut, in the registry's order.
fn all(app: &SoundApp, mac: bool) -> Vec<Row> {
    keymap::commands()
        .filter(|(_, _, menu, default)| !menu.is_empty() || default.is_some())
        .map(|(id, label, menu, _)| {
            let mut path = menu.split(" > ").filter(|m| !m.is_empty()).map(text);
            Row {
                id,
                label: text(label).to_owned(),
                area: path.next().unwrap_or_else(|| text(NO_MENU)).to_owned(),
                submenu: path.collect::<Vec<_>>().join(" › "),
                keys: app.ui.shortcuts.shortcut_of(id).map(|s| crate::shortcuts::display_shortcut(&s, mac)),
                changed: app.ui.shortcuts.is_changed(id),
                lost: lost(app, id, mac),
            }
        })
        .collect()
}

/// The menus the commands are in, each once, in the order they are first met.
fn areas(rows: &[Row]) -> Vec<String> {
    let mut areas: Vec<String> = Vec::new();
    for r in rows {
        if !areas.contains(&r.area) {
            areas.push(r.area.clone());
        }
    }
    areas
}

/// Whether the filters leave a command in the list.
fn listed(edit: &keymap::Editing, r: &Row) -> bool {
    let wanted = edit.search.trim().to_lowercase();
    let found = wanted.is_empty()
        || [Some(&r.label), Some(&r.area), Some(&r.submenu), r.keys.as_ref()].into_iter().flatten().any(|s| s.to_lowercase().contains(&wanted));
    found && (!edit.changed_only || r.changed) && (edit.area.is_empty() || edit.area == r.area)
}

/// The list: each menu's heading, then its commands.
fn lines(rows: Vec<Row>) -> Vec<Line> {
    let mut lines = Vec::new();
    for area in areas(&rows) {
        lines.push(Line::Heading(area));
    }
    let mut groups: Vec<Vec<Row>> = lines.iter().map(|_| Vec::new()).collect();
    for r in rows {
        let at = lines.iter().position(|l| matches!(l, Line::Heading(a) if *a == r.area));
        if let Some(group) = at.and_then(|at| groups.get_mut(at)) {
            group.push(r);
        }
    }
    let headings = std::mem::take(&mut lines);
    for (heading, group) in headings.into_iter().zip(groups) {
        lines.push(heading);
        lines.extend(group.into_iter().enumerate().map(|(n, row)| Line::Command { row, striped: n % 2 == 1 }));
    }
    lines
}

/// The default keys of `id` and the command they were given to, when `id` has none for that.
fn lost(app: &SoundApp, id: &str, mac: bool) -> Option<(String, String)> {
    let shortcuts = &app.ui.shortcuts;
    let default = keymap::default_of(id).filter(|_| !shortcuts.is_changed(id) && shortcuts.shortcut_of(id).is_none())?;
    let taker = shortcuts.holder_of(default, id)?;
    Some((crate::shortcuts::display_shortcut(default, mac), keymap::label_of(taker)))
}

/// A full-width line of the list, and where its four columns are: the command, its submenu, its
/// keys and what can be done to them.
fn line(ui: &mut Ui) -> (Rect, [Rect; 4]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
    let inner = rect.shrink2(vec2(8.0, 0.0));
    let name = (inner.width() - MENU_WIDTH - KEYS_WIDTH - ACTIONS_WIDTH).max(120.0);
    let mut left = inner.left();
    let columns = [name, MENU_WIDTH, KEYS_WIDTH, ACTIONS_WIDTH].map(|width| {
        let column = Rect::from_min_size(pos2(left, inner.top()), vec2(width - 8.0, inner.height()));
        left += width;
        column
    });
    (rect, columns)
}

/// A part of a line with its own layout, which takes no room of its own.
fn part(ui: &mut Ui, rect: Rect, layout: Layout) -> Ui {
    ui.new_child(UiBuilder::new().max_rect(rect).layout(layout))
}

/// Text in a column, cut short where the column ends.
fn cell(ui: &mut Ui, rect: Rect, text: RichText) {
    part(ui, rect, Layout::left_to_right(Align::Center)).add(Label::new(text).truncate());
}

/// The names of the columns, above the list.
fn header(ui: &mut Ui) {
    let (rect, [name, menu, keys, _]) = line(ui);
    ui.painter().rect_filled(rect, 2.0, ui.visuals().text_color().gamma_multiply(0.08));
    for (column, title) in [(name, "Command"), (menu, "Submenu"), (keys, "Shortcut")] {
        cell(ui, column, RichText::new(text(title)).small().strong());
    }
}

fn list(ui: &mut Ui, lines: &[Line], listening: Option<&'static str>) -> Option<Action> {
    let mut action = None;
    // The foot of the window stays in view under the list.
    let foot = ui.spacing().interact_size.y + 3.0 * ui.spacing().item_spacing.y + 8.0;
    let height = (ui.available_height() - foot).max(3.0 * LINE);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink(false).max_height(height).show_rows(ui, LINE, lines.len(), |ui, range| {
            for l in &lines[range] {
                match l {
                    Line::Heading(area) => heading(ui, area),
                    Line::Command { row: r, striped } => action = row(ui, r, *striped, listening == Some(r.id)).or(action.take()),
                }
            }
        });
    });
    action
}

/// The menu the commands under it are in.
fn heading(ui: &mut Ui, area: &str) {
    let (rect, [name, ..]) = line(ui);
    let color = ui.visuals().weak_text_color();
    ui.painter().hline(rect.x_range(), rect.bottom() - 2.0, egui::Stroke::new(1.0, color.gamma_multiply(0.4)));
    cell(ui, name, RichText::new(area).strong());
}

fn footer(app: &mut SoundApp, ui: &mut Ui, mac: bool) {
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new(text("Choose a command's keys or double-click it, then press the new keys. Esc cancels.")).small().weak());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let any_changed = !app.ui.shortcuts.0.is_empty();
            if ui.add_enabled(any_changed, Button::new(text("Reset All"))).clicked() {
                keymap::restore(app, None, mac);
            }
        });
    });
}

fn row(ui: &mut Ui, r: &Row, striped: bool, listening: bool) -> Option<Action> {
    ui.push_id(r.id, |ui| {
        let (rect, [name, menu, keys, actions]) = line(ui);
        let whole = ui.interact(rect, ui.scope_id().with("line"), Sense::CLICK);
        let fill = if listening {
            Some(ui.visuals().selection.bg_fill.gamma_multiply(0.35))
        } else if ui.rect_contains_pointer(rect) {
            Some(ui.visuals().widgets.hovered.weak_bg_fill.gamma_multiply(0.6))
        } else {
            striped.then(|| ui.visuals().text_color().gamma_multiply(0.035))
        };
        if let Some(fill) = fill {
            ui.painter().rect_filled(rect, 2.0, fill);
        }
        cell(ui, name, RichText::new(&r.label));
        cell(ui, menu, RichText::new(&r.submenu).small().weak());
        let chosen = keys_button(ui, keys, r, listening) || whole.double_clicked();
        if chosen { Some(Action::Listen(r.id)) } else { row_actions(ui, actions, r) }
    })
    .inner
}

/// The button that shows a command's keys and waits for new ones. True when it was chosen.
fn keys_button(ui: &mut Ui, rect: Rect, r: &Row, listening: bool) -> bool {
    let shown = if listening { text("Press the keys…").to_owned() } else { r.keys.clone().unwrap_or_else(|| text("None").to_owned()) };
    let mut label = RichText::new(&shown).font(mono(11.0));
    if r.keys.is_none() && !listening {
        label = label.weak();
    }
    let mut ui = part(ui, rect, Layout::left_to_right(Align::Center));
    let keys = ui.add_sized([rect.width(), LINE - 4.0], Button::new(label).selected(listening));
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
    keys.clicked()
}

/// Clear, for a command that has keys, and Reset, for one whose keys were changed.
fn row_actions(ui: &mut Ui, rect: Rect, r: &Row) -> Option<Action> {
    let mut ui = part(ui, rect, Layout::left_to_right(Align::Center));
    let mut action = None;
    if r.keys.is_some() {
        let clear = ui.add(Button::new(RichText::new(text("Clear")).small()));
        let name = crate::localized_format!("Clear the shortcut of {command}", command = r.label);
        clear.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if clear.clicked() {
            action = Some(Action::Clear(r.id));
        }
    }
    if r.changed {
        let reset = ui.add(Button::new(RichText::new(text("Reset")).small()));
        let name = crate::localized_format!("Reset the shortcut of {command}", command = r.label);
        reset.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        if reset.clicked() {
            action = Some(Action::Reset(r.id));
        }
    }
    action
}
