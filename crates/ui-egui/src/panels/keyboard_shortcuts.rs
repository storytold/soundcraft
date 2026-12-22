//! Setup › Keyboard Shortcuts: every command that is in a menu or has a shortcut, one to a row,
//! with its tags, its keys and what those keys are in conflict with (#2080). A double-click on a
//! row, or Space on the chosen row, waits for the next key press and makes it the shortcut; Delete
//! leaves the command without one and Reset gives the default back. Keys another command has are
//! not taken until the person says so. Cancel leaves the shortcuts as they were when the window
//! opened.

use crate::keymap::{self, Column, Editing};
use crate::localization::text;
use crate::{SoundApp, shortcuts};
use egui::{Align, Align2, Button, Color32, Key, Label, Layout, PointerButton, Rect, RichText, Sense, Stroke, Ui, UiBuilder, pos2, vec2};

/// The height of every row of the list.
const LINE: f32 = 20.0;
/// The size of the text in the list.
const TEXT: f32 = 12.0;
const TAGS_WIDTH: f32 = 200.0;
const KEYS_WIDTH: f32 = 180.0;
const CONFLICT_WIDTH: f32 = 260.0;
const RESET_WIDTH: f32 = 58.0;
/// The part of the keys column the modifier keys are in, set against its right edge.
const MODS_WIDTH: f32 = 66.0;
/// The ground of a tag and of OK, and the text on them: the same in the light and the dark theme.
const TAG: Color32 = Color32::from_rgb(66, 96, 188);
const DEFAULT_BUTTON: Color32 = Color32::from_rgb(30, 104, 214);
const ON_BLUE: Color32 = Color32::WHITE;
/// The modifier keys as a Mac writes them, in the order they are shown in.
const MAC_SIGNS: [(&str, &str); 4] = [("Shift", "⇧"), ("Cmd", "⌘"), ("Alt", "⌥"), ("Ctrl", "⌃")];
/// The modifier filters: the place of the key in [`keymap::MODS`], and its name on the button.
/// With the Mac's sign for it, where the signs can be drawn.
const MAC_FILTERS: [(usize, &str, &str); 4] = [(0, "Shift", "⇧"), (1, "Control", "⌃"), (2, "Option", "⌥"), (3, "Command", "⌘")];
const PC_FILTERS: [(usize, &str, &str); 3] = [(0, "Shift", ""), (3, "Ctrl", ""), (2, "Alt", "")];

/// One command in the list.
struct Row {
    id: &'static str,
    label: String,
    /// The menu the command is in and the submenus on the way to it.
    tags: Vec<String>,
    /// The place of its menu in the menu bar, which the list is sorted by to begin with.
    menu: usize,
    /// The shortcut in force as the registry writes it, and as it is read out.
    chord: Option<String>,
    keys: Option<String>,
    changed: bool,
    clash: Option<Clash>,
}

/// What a command's keys are in conflict with.
enum Clash {
    /// The keys pressed for this command are those of the named command: the person decides.
    Asked(String),
    /// The keys pressed for the named command are this command's.
    Held(String),
    /// This command's default keys were given to the named command.
    Lost(String),
}

enum Action {
    Listen(&'static str),
    Clear(&'static str),
    Reset(&'static str),
    /// The keys in question go to the command they were pressed for.
    Resolve,
    /// The keys in question stay where they are.
    Keep,
    Tag(String),
    Sort(Column),
}

enum Close {
    Ok,
    Cancel,
}

/// What every row is drawn from.
struct View<'a> {
    listening: Option<&'static str>,
    tag: &'a str,
    /// Whether the Mac's signs for the modifier keys can be drawn.
    signs: bool,
    /// The conflict was just put: its first answer takes the keyboard.
    asked: bool,
}

pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let open = app.ui.show_shortcuts;
    if !open {
        app.ui.shortcut_edit = Editing { search: std::mem::take(&mut app.ui.shortcut_edit.search), ..Editing::default() };
        return;
    }
    // Its first pass: the window comes to the front, as a dialog does.
    let opened = app.ui.shortcut_edit.before.is_none();
    if opened {
        app.ui.shortcut_edit.before = Some(app.ui.shortcuts.clone());
    }
    let mac = ctx.os().is_mac();
    let mut close = None;
    let builder =
        crate::os_window::builder().with_title(text("Keyboard Shortcuts")).with_inner_size([1080.0, 620.0]).with_min_inner_size([760.0, 320.0]);
    ctx.show_viewport_immediate(viewport(), builder, |ui, class| {
        if class == egui::ViewportClass::EmbeddedWindow {
            // A backend with one window draws it inside that one, whose pass took the keys.
            close = body(app, ui, mac);
            return;
        }
        ui.set_style(ui.ctx().global_style());
        if opened {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Focus);
        }
        // This window's key presses are its own: the main window's pass never sees them.
        let ctx = ui.ctx().clone();
        if !keymap::listen(app, &ctx) {
            keymap::search_key(app, &ctx);
        }
        egui::CentralPanel::default().show(ui, |ui| close = body(app, ui, mac));
        // The title bar's close button leaves the shortcuts as they were, as Cancel does.
        if ctx.input(|i| i.viewport().close_requested()) {
            close = close.take().or(Some(Close::Cancel));
        }
    });
    if matches!(close, Some(Close::Cancel))
        && let Some(before) = app.ui.shortcut_edit.before.take()
    {
        app.ui.shortcuts = before;
        keymap::sync(&app.ui.shortcuts);
    }
    app.ui.show_shortcuts = open && close.is_none();
}

/// The window's own OS window.
pub(crate) fn viewport() -> egui::ViewportId {
    egui::ViewportId::from_hash_of("soundcraft.shortcuts")
}

fn body(app: &mut SoundApp, ui: &mut Ui, mac: bool) -> Option<Close> {
    let signs = mac && ui.fonts_mut(|f| f.has_glyphs(&sign_font(ui), "⇧⌘⌥⌃"));
    let all = all(app, mac);
    filters(&mut app.ui.shortcut_edit, ui, &tags(&all), mac, signs);
    ui.add_space(2.0);
    let mut rows: Vec<Row> = all.into_iter().filter(|r| listed(&app.ui.shortcut_edit, r)).collect();
    sort(&mut rows, app.ui.shortcut_edit.sort);
    let mut action = header(ui, app.ui.shortcut_edit.sort);
    let edit = &mut app.ui.shortcut_edit;
    let view = View { listening: edit.listening, tag: &edit.tag, signs, asked: std::mem::take(&mut edit.conflict_asked) };
    action = list(ui, &rows, &view).or(action);
    let close = footer(app, ui, mac);
    if let Some(action) = action {
        apply(app, action, mac);
    }
    close
}

fn apply(app: &mut SoundApp, action: Action, mac: bool) {
    let edit = &mut app.ui.shortcut_edit;
    match action {
        Action::Listen(id) if !keymap::takes_keys(id) => keymap::say(app, keymap::fixed_keys(id)),
        Action::Listen(id) => {
            edit.conflict = None;
            edit.listening = Some(id);
        }
        Action::Clear(id) => keymap::give(app, id, None, mac),
        Action::Reset(id) => keymap::restore(app, Some(id), mac),
        Action::Resolve => {
            if let Some(c) = edit.conflict.clone() {
                keymap::give(app, c.command, Some(&c.chord), mac);
            }
        }
        Action::Keep => edit.conflict = None,
        Action::Tag(tag) => edit.tag = if edit.tag == tag { String::new() } else { tag },
        Action::Sort(column) => {
            edit.sort.descending = edit.sort.column == column && !edit.sort.descending;
            edit.sort.column = column;
        }
    }
}

/// What narrows the list: the search by name or by key, the modifier keys, the conflicts, the
/// changed shortcuts and one tag.
fn filters(edit: &mut Editing, ui: &mut Ui, tags: &[String], mac: bool, signs: bool) {
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            search(edit, ui);
            ui.add_space(10.0);
            ui.label(text("Filters:"));
            let names: &[(usize, &str, &str)] = if mac { &MAC_FILTERS } else { &PC_FILTERS };
            for (at, name, sign) in names {
                if let Some(on) = edit.mods.get_mut(*at) {
                    toggle(ui, on, name, if signs { sign } else { "" }).on_hover_text(text("List only the shortcuts that use this key"));
                }
            }
            ui.add_space(10.0);
            toggle(ui, &mut edit.conflicts_only, "Conflicts", "").on_hover_text(text("List only the commands whose keys are in conflict"));
            toggle(ui, &mut edit.changed_only, "Custom", "").on_hover_text(text("List only the commands whose shortcut was changed"));
            ui.add_space(10.0);
            tag_filter(edit, ui, tags);
            let clear = ui.button("×").on_hover_text(text("Clear the search and the filters"));
            clear.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text("Clear the search and the filters")));
            if clear.clicked() {
                *edit = Editing {
                    listening: edit.listening,
                    conflict: edit.conflict.take(),
                    sort: edit.sort,
                    before: edit.before.take(),
                    ..Editing::default()
                };
            }
        });
    });
}

/// The font a shortcut's modifier keys are written in.
fn sign_font(ui: &Ui) -> egui::FontId {
    let _ = ui;
    egui::FontId::new(TEXT + 1.0, egui::FontFamily::Name(crate::fonts::SIGNS.into()))
}

/// The line round a button of this window.
fn outline(ui: &Ui) -> Stroke {
    Stroke::new(1.0, ui.visuals().text_color().gamma_multiply(0.45))
}

/// A button of this window: a line round it and its name in bold.
fn outlined(ui: &Ui, name: &str) -> Button<'static> {
    Button::new(RichText::new(text(name)).font(crate::theme::bold(TEXT))).stroke(outline(ui)).min_size(vec2(64.0, 0.0))
}

/// A button that stays down while what it names is on, with a key's sign after the name.
fn toggle(ui: &mut Ui, on: &mut bool, name: &str, sign: &str) -> egui::Response {
    let mut label = egui::text::LayoutJob::default();
    let body = crate::theme::bold(TEXT);
    label.append(text(name), 0.0, egui::TextFormat { font_id: body, color: Color32::PLACEHOLDER, valign: Align::Center, ..Default::default() });
    if !sign.is_empty() {
        label.append(
            sign,
            4.0,
            egui::TextFormat { font_id: sign_font(ui), color: Color32::PLACEHOLDER, valign: Align::Center, ..Default::default() },
        );
    }
    let button = ui.add(Button::new(label).selected(*on).stroke(outline(ui)));
    button.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, *on, text(name)));
    if button.clicked() {
        *on = !*on;
    }
    button
}

/// Search by Key, and the search field: the key that was pressed while Search by Key is on.
fn search(edit: &mut Editing, ui: &mut Ui) {
    let by_key = toggle(ui, &mut edit.by_key, "Search by Key", "")
        .on_hover_text(text("Press a key to list the shortcuts that use it. Esc ends the search by key."));
    if by_key.clicked() {
        edit.key = None;
    }
    let label = ui.label("🔍");
    label.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, text("Search")));
    if edit.by_key {
        let mut key = edit.key.as_deref().map(|k| shortcuts::display_shortcut(k, false)).unwrap_or_default();
        ui.add_enabled(false, egui::TextEdit::singleline(&mut key).desired_width(140.0).hint_text(text("Press a key"))).labelled_by(label.id);
    } else {
        ui.add(egui::TextEdit::singleline(&mut edit.search).desired_width(140.0).hint_text(text("Command, tag or keys"))).labelled_by(label.id);
    }
}

fn tag_filter(edit: &mut Editing, ui: &mut Ui, tags: &[String]) {
    let label = ui.label(text("Tags:"));
    let shown = if edit.tag.is_empty() { text("<All>").to_owned() } else { edit.tag.clone() };
    let menu = egui::ComboBox::from_id_salt("shortcut_tag").selected_text(shown).width(130.0).show_ui(ui, |ui| {
        ui.selectable_value(&mut edit.tag, String::new(), text("<All>"));
        for tag in tags {
            ui.selectable_value(&mut edit.tag, tag.clone(), tag);
        }
    });
    menu.response.labelled_by(label.id);
}

/// Every command that is in a menu or has a shortcut, in the registry's order.
fn all(app: &SoundApp, mac: bool) -> Vec<Row> {
    let mut menus: Vec<String> = Vec::new();
    keymap::commands()
        .filter(|(_, _, menu, default)| !menu.is_empty() || default.is_some())
        .map(|(id, label, menu, _)| {
            let mut path = menu.split(" > ").filter(|m| !m.is_empty());
            let top = path.next().unwrap_or_default();
            let place = menus.iter().position(|m| m == top).unwrap_or_else(|| {
                menus.push(top.to_owned());
                menus.len() - 1
            });
            let mut tags = Vec::new();
            if !top.is_empty() {
                tags.push(crate::localized_format!("{menu} menu", menu = text(top)));
            }
            tags.extend(path.map(|m| text(m).to_owned()));
            // A shortcut with a key this system has no like of is not one here.
            let chord = app.ui.shortcuts.shortcut_of(id).filter(|s| !shortcuts::shortcut_label(s, mac).is_empty());
            Row {
                id,
                label: text(label).to_owned(),
                tags,
                menu: if top.is_empty() { usize::MAX } else { place },
                keys: chord.as_deref().map(|s| shortcuts::display_shortcut(s, mac)),
                chord,
                changed: app.ui.shortcuts.is_changed(id),
                clash: clash(app, id),
            }
        })
        .collect()
}

/// The tags the commands have, each once, in the order they are first met.
fn tags(rows: &[Row]) -> Vec<String> {
    let mut tags: Vec<String> = Vec::new();
    for tag in rows.iter().flat_map(|r| &r.tags) {
        if !tags.contains(tag) {
            tags.push(tag.clone());
        }
    }
    tags
}

fn clash(app: &SoundApp, id: &str) -> Option<Clash> {
    if let Some(c) = &app.ui.shortcut_edit.conflict {
        if c.command == id {
            return Some(Clash::Asked(keymap::label_of(c.holder)));
        }
        if c.holder == id {
            return Some(Clash::Held(keymap::label_of(c.command)));
        }
    }
    let shortcuts = &app.ui.shortcuts;
    let default = keymap::default_of(id).filter(|_| !shortcuts.is_changed(id) && shortcuts.shortcut_of(id).is_none())?;
    shortcuts.holder_of(default, id).map(|taker| Clash::Lost(keymap::label_of(taker)))
}

/// Whether the filters leave a command in the list.
fn listed(edit: &Editing, r: &Row) -> bool {
    let wanted = edit.search.trim().to_lowercase();
    let found = wanted.is_empty() || std::iter::once(&r.label).chain(&r.tags).chain(&r.keys).any(|s| s.to_lowercase().contains(&wanted));
    found
        && keys_listed(edit, r)
        && (!edit.changed_only || r.changed)
        && (!edit.conflicts_only || r.clash.is_some())
        && (edit.tag.is_empty() || r.tags.contains(&edit.tag))
}

/// Whether a command's keys have the modifier keys asked for, and the key searched for.
fn keys_listed(edit: &Editing, r: &Row) -> bool {
    let parts: Vec<&str> = r.chord.as_deref().map(|c| c.split('+').collect()).unwrap_or_default();
    let mods = keymap::MODS.iter().zip(edit.mods).filter(|(_, on)| *on).all(|(m, _)| parts.contains(m));
    let key = edit.key.as_deref().filter(|_| edit.by_key);
    mods && key.is_none_or(|k| parts.last() == Some(&k))
}

fn sort(rows: &mut [Row], by: keymap::Sort) {
    match by.column {
        // The registry's order within a menu, which is the menu's own.
        Column::Tags => rows.sort_by_key(|r| r.menu),
        Column::Command => rows.sort_by_cached_key(|r| r.label.to_lowercase()),
        Column::Keys => rows.sort_by_cached_key(|r| (r.keys.is_none(), r.keys.clone().unwrap_or_default().to_lowercase())),
    }
    if by.descending {
        rows.reverse();
    }
}

/// A full-width row of the list, and where its five columns are: the tags, the command, its keys,
/// what they are in conflict with, and Reset.
fn line(ui: &mut Ui) -> (Rect, [Rect; 5]) {
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), LINE), Sense::hover());
    let name = (rect.width() - TAGS_WIDTH - KEYS_WIDTH - CONFLICT_WIDTH - RESET_WIDTH).max(140.0);
    let mut left = rect.left();
    let columns = [TAGS_WIDTH, name, KEYS_WIDTH, CONFLICT_WIDTH, RESET_WIDTH].map(|width| {
        let column = Rect::from_min_size(pos2(left, rect.top()), vec2(width, rect.height()));
        left += width;
        column
    });
    (rect, columns)
}

/// A part of a row with its own layout, which takes no room of its own and draws nothing outside
/// it.
fn part(ui: &mut Ui, rect: Rect, layout: Layout) -> Ui {
    let rect = rect.shrink2(vec2(6.0, 0.0));
    let mut part = ui.new_child(UiBuilder::new().max_rect(rect).layout(layout));
    part.set_clip_rect(rect.intersect(ui.clip_rect()));
    part
}

/// Text in a column, cut short where the column ends.
fn cell(ui: &mut Ui, rect: Rect, text: RichText) {
    part(ui, rect, Layout::left_to_right(Align::Center)).add(Label::new(text).truncate().selectable(false));
}

/// The lines between the columns.
fn rules(ui: &Ui, columns: &[Rect; 5]) {
    let stroke = Stroke::new(1.0, ui.visuals().text_color().gamma_multiply(0.08));
    for column in columns.iter().skip(1) {
        ui.painter().vline(column.left(), column.y_range(), stroke);
    }
}

/// The names of the columns, above the list. One that is chosen sorts the list by it, and the
/// other way round when chosen again.
fn header(ui: &mut Ui, sorted: keymap::Sort) -> Option<Action> {
    let (rect, columns) = line(ui);
    ui.painter().rect_filled(rect, 2.0, ui.visuals().text_color().gamma_multiply(0.10));
    rules(ui, &columns);
    let [tags, name, keys, conflict, _] = columns;
    let mut action = None;
    for (column, title, sorts) in [(tags, "Tags", Column::Tags), (name, "Command", Column::Command), (keys, "Key Combination", Column::Keys)] {
        if title_cell(ui, column, title, (sorted.column == sorts).then_some(sorted.descending)) {
            action = Some(Action::Sort(sorts));
        }
    }
    ui.painter().text(conflict.center(), Align2::CENTER_CENTER, text("Conflict"), crate::theme::bold(11.0), ui.visuals().text_color());
    action
}

/// The title of a column the list can be sorted by, with a mark when it is. True when chosen.
fn title_cell(ui: &mut Ui, rect: Rect, title: &str, sorted: Option<bool>) -> bool {
    let cell = ui.interact(rect, ui.scope_id().with(("shortcut_column", title)), Sense::click());
    let name = crate::localized_format!("Sort by {column}", column = text(title));
    cell.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if cell.hovered() || cell.has_focus() {
        ui.painter().rect_filled(rect, 0.0, ui.visuals().text_color().gamma_multiply(0.08));
    }
    let color = ui.visuals().text_color();
    let drawn = ui.painter().text(rect.center(), Align2::CENTER_CENTER, text(title), crate::theme::bold(11.0), color);
    if let Some(descending) = sorted {
        let c = pos2(drawn.right() + 9.0, rect.center().y);
        let tip = if descending { -3.0 } else { 3.0 };
        let mark = vec![pos2(c.x - 4.0, c.y - tip), pos2(c.x + 4.0, c.y - tip), pos2(c.x, c.y + tip)];
        ui.painter().add(egui::Shape::convex_polygon(mark, color, Stroke::NONE));
    }
    cell.clicked()
}

fn list(ui: &mut Ui, rows: &[Row], view: &View<'_>) -> Option<Action> {
    let mut action = None;
    // The foot of the window stays in view under the list.
    let foot = ui.spacing().interact_size.y + 3.0 * ui.spacing().item_spacing.y + 8.0;
    let height = (ui.available_height() - foot).max(3.0 * LINE);
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        egui::ScrollArea::vertical().auto_shrink(false).max_height(height).show_rows(ui, LINE, rows.len().max(1), |ui, range| {
            if rows.is_empty() {
                ui.label(text("No command matches the search."));
            }
            for (n, r) in rows.iter().enumerate().skip(range.start).take(range.len()) {
                action = row(ui, r, n % 2 == 1, view).or(action.take());
            }
        });
    });
    action
}

/// Reset All, Cancel and OK, and how a shortcut is changed.
fn footer(app: &mut SoundApp, ui: &mut Ui, mac: bool) -> Option<Close> {
    ui.separator();
    let mut close = None;
    ui.horizontal(|ui| {
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let ok =
                Button::new(RichText::new(text("OK")).font(crate::theme::bold(TEXT)).color(ON_BLUE)).fill(DEFAULT_BUTTON).min_size(vec2(64.0, 0.0));
            if ui.add(ok).on_hover_text(text("Keep the changes and close the window")).clicked() {
                close = Some(Close::Ok);
            }
            if ui.add(outlined(ui, "Cancel")).on_hover_text(text("Leave the shortcuts as they were when the window opened")).clicked() {
                close = Some(Close::Cancel);
            }
            let any_changed = !app.ui.shortcuts.0.is_empty();
            if ui.add_enabled(any_changed, outlined(ui, "Reset All")).clicked() {
                keymap::restore(app, None, mac);
            }
            let hint = if app.ui.shortcut_edit.listening.is_some() {
                "Press the new keys. Esc leaves the shortcut as it is."
            } else {
                "Double-click a row to edit."
            };
            ui.with_layout(Layout::centered_and_justified(egui::Direction::LeftToRight), |ui| {
                ui.add(Label::new(RichText::new(text(hint)).strong()).selectable(false));
            });
        });
    });
    close
}

fn row(ui: &mut Ui, r: &Row, striped: bool, view: &View<'_>) -> Option<Action> {
    ui.push_id(r.id, |ui| {
        let listening = view.listening == Some(r.id);
        let (rect, columns) = line(ui);
        let [tags, name, keys, conflict, reset] = columns;
        let whole = ui.interact(rect, ui.scope_id().with("line"), Sense::click());
        // A screen reader hears the command and the keys it has; choosing the row changes them.
        let shown = r.keys.clone().unwrap_or_else(|| text("None").to_owned());
        let heard = crate::localized_format!("{command}, shortcut: {keys}", command = r.label, keys = shown);
        whole.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, listening, &heard));
        ui.painter().rect_filled(rect, 0.0, fill(ui, &whole, striped, listening));
        rules(ui, &columns);
        let mut action = chosen(ui, &whole, r, listening);
        action = tag_chips(ui, tags, r, view.tag).or(action);
        cell(ui, name, RichText::new(&r.label).size(TEXT));
        keys_cell(ui, keys, r, listening, view.signs);
        action = clash_cell(ui, conflict, r, view.asked).or(action);
        if r.changed {
            let button = part(ui, reset, Layout::left_to_right(Align::Center)).add(Button::new(RichText::new(text("Reset")).small()));
            let heard = crate::localized_format!("Reset the shortcut of {command}", command = r.label);
            button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &heard));
            if button.clicked() {
                action = Some(Action::Reset(r.id));
            }
        }
        action
    })
    .inner
}

/// A row's ground: the row that waits for keys, the chosen row, the one under the pointer, and
/// every other row a little lighter.
fn fill(ui: &Ui, whole: &egui::Response, striped: bool, listening: bool) -> Color32 {
    let chosen = ui.visuals().selection.bg_fill;
    if listening {
        chosen.gamma_multiply(0.75)
    } else if whole.has_focus() {
        chosen.gamma_multiply(0.4)
    } else if whole.hovered() {
        ui.visuals().widgets.hovered.weak_bg_fill.gamma_multiply(0.6)
    } else if striped {
        ui.visuals().text_color().gamma_multiply(0.035)
    } else {
        Color32::TRANSPARENT
    }
}

/// What was done to a row itself: a click chooses it, a double-click or Space waits for its new
/// keys, Delete clears them, and its menu has all of that for the pointer.
fn chosen(ui: &Ui, whole: &egui::Response, r: &Row, listening: bool) -> Option<Action> {
    if listening {
        // Tab and the arrows are keys to give, not a way out of the row.
        let all = egui::EventFilter { tab: true, horizontal_arrows: true, vertical_arrows: true, escape: true };
        ui.memory_mut(|m| m.set_focus_lock_filter(whole.id, all));
        whole.request_focus();
        return None;
    }
    let by_pointer = whole.clicked_by(PointerButton::Primary);
    if by_pointer {
        whole.request_focus();
    }
    let mut action = (whole.double_clicked() || (whole.clicked() && !by_pointer)).then_some(Action::Listen(r.id));
    let delete = whole.has_focus() && ui.input(|i| i.key_pressed(Key::Delete) || i.key_pressed(Key::Backspace));
    if delete && r.chord.is_some() {
        action = Some(Action::Clear(r.id));
    }
    whole.context_menu(|ui| {
        if ui.button(text("Edit Shortcut")).clicked() {
            action = Some(Action::Listen(r.id));
        }
        if ui.add_enabled(r.chord.is_some(), Button::new(text("Clear Shortcut"))).clicked() {
            action = Some(Action::Clear(r.id));
        }
        if ui.add_enabled(r.changed, Button::new(text("Reset to Default"))).clicked() {
            action = Some(Action::Reset(r.id));
        }
    });
    action
}

/// A command's tags. One that is chosen lists only the commands that have it, and every command
/// again when chosen a second time.
fn tag_chips(ui: &mut Ui, rect: Rect, r: &Row, filter: &str) -> Option<Action> {
    let mut ui = part(ui, rect, Layout::left_to_right(Align::Center));
    ui.spacing_mut().item_spacing.x = 3.0;
    ui.spacing_mut().button_padding = vec2(4.0, 1.0);
    ui.spacing_mut().interact_size.y = LINE - 3.0;
    let (ground, ink) = (TAG, ON_BLUE);
    let mut action = None;
    for tag in &r.tags {
        let on = tag == filter;
        let fill = if on { ground.gamma_multiply(0.7) } else { ground };
        let stroke = if on { Stroke::new(1.0, ink) } else { Stroke::NONE };
        let chip = ui.add(
            Button::new(RichText::new(tag).font(crate::theme::bold(TEXT - 1.0)).color(ink))
                .fill(fill)
                .stroke(stroke)
                .corner_radius(3.0)
                .sense(Sense::CLICK),
        );
        if chip.on_hover_text(text("List only the commands with this tag")).clicked() {
            action = Some(Action::Tag(tag.clone()));
        }
    }
    action
}

/// A command's keys: the modifier keys against the right of their part of the column and the key
/// after them, so the keys of every row are under one another.
fn keys_cell(ui: &mut Ui, rect: Rect, r: &Row, listening: bool, signs: bool) {
    if listening {
        cell(ui, rect, RichText::new(text("Press the keys…")).size(TEXT).strong());
        return;
    }
    let (Some(chord), Some(keys)) = (&r.chord, &r.keys) else {
        cell(ui, rect, RichText::new(text("<none>")).size(TEXT).italics().weak());
        return;
    };
    let (mods, key) = if signs { signed(chord) } else { (String::new(), keys.clone()) };
    let (left, right) = rect.split_left_right_at_x(rect.left() + MODS_WIDTH);
    let font = sign_font(ui);
    part(ui, left, Layout::right_to_left(Align::Center)).add(Label::new(RichText::new(mods).font(font)).selectable(false));
    cell(ui, right, RichText::new(key).size(TEXT));
}

/// A chord with the Mac's signs for its modifier keys, and its key by name.
fn signed(chord: &str) -> (String, String) {
    let mut parts: Vec<&str> = chord.split('+').collect();
    let key = parts.pop().unwrap_or_default();
    let mods = MAC_SIGNS.iter().filter(|(name, _)| parts.contains(name)).map(|(_, sign)| *sign).collect();
    (mods, shortcuts::display_shortcut(key, true))
}

/// What a command's keys are in conflict with. For keys just pressed that another command has:
/// Resolve gives them to this command, Reset leaves them where they are.
fn clash_cell(ui: &mut Ui, rect: Rect, r: &Row, asked: bool) -> Option<Action> {
    let clash = r.clash.as_ref()?;
    let mut ui = part(ui, rect, Layout::left_to_right(Align::Center));
    let red = ui.visuals().error_fg_color;
    let mut action = None;
    match clash {
        Clash::Asked(holder) => {
            for (title, heard, does) in [
                ("Resolve", "Resolve: give the keys to {command}", Action::Resolve),
                ("Reset", "Reset: leave the keys of {command} as they were", Action::Keep),
            ] {
                let button = ui.add(Button::new(RichText::new(text(title)).small()));
                let heard = text(heard).replace("{command}", &r.label);
                button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &heard));
                // A person who gave the keys from the keyboard answers from it too.
                if asked && matches!(does, Action::Resolve) {
                    button.request_focus();
                }
                if button.clicked() {
                    action = Some(does);
                }
            }
            ui.add(Label::new(RichText::new(holder).color(red)).truncate().selectable(false));
        }
        Clash::Held(asker) => {
            ui.add(Label::new(RichText::new(asker).color(red)).truncate().selectable(false));
        }
        Clash::Lost(taker) => {
            let words = crate::localized_format!("Keys given to {command}", command = taker);
            ui.add(Label::new(RichText::new(words).weak()).truncate().selectable(false))
                .on_hover_text(text("Reset that command to give this one its keys back."));
        }
    }
    action
}
