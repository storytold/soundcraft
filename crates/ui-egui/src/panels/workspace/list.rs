//! The Workspace window's list of files: its columns, its order, and its rows.

use super::super::windows::WorkspaceListing;
use super::details::Details;
use super::thumbs::Thumb;
use super::{Entry, choose, clock, focused_row_id, open};
use crate::SoundApp;
use crate::localization::text;
use crate::theme::Tokens;
use egui::{Align2, Key, Modifiers, Rect, Role, Sense, Ui, WidgetInfo, pos2, vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use web_time::Instant;

/// What the list says of a file, and can be sorted by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Column {
    #[default]
    Name,
    /// (a picture: nothing to sort by, so no state holds it)
    #[serde(skip)]
    Waveform,
    Length,
    Format,
    Rate,
    Channels,
    Date,
}

impl Column {
    /// The ones after the name.
    const REST: [Column; 6] = [Column::Waveform, Column::Length, Column::Format, Column::Rate, Column::Channels, Column::Date];
    /// The order in which they go where there is no room for all: the last one is the first to stay.
    /// A column that doesn't fit beside the name is skipped, and a later one that does is kept.
    const GO: [Column; 6] = [Column::Date, Column::Channels, Column::Rate, Column::Waveform, Column::Format, Column::Length];

    fn label(self) -> &'static str {
        text(match self {
            Column::Name => "Name",
            Column::Waveform => "Waveform",
            Column::Length => "Length",
            Column::Format => "Format",
            Column::Rate => "Rate",
            Column::Channels => "Channels",
            Column::Date => "Date",
        })
    }

    fn width(self) -> f32 {
        match self {
            Column::Name => 170.0,
            Column::Waveform => 130.0,
            Column::Length => 66.0,
            Column::Format => 84.0,
            Column::Rate => 66.0,
            Column::Channels => 82.0,
            Column::Date => 98.0,
        }
    }

    /// Whether its values are numbers, which line up at the right.
    fn numbers(self) -> bool {
        matches!(self, Column::Length | Column::Rate)
    }

    fn cell(self, d: &Details) -> String {
        match self {
            Column::Name | Column::Waveform => String::new(),
            // (a drum hit is no file without a length)
            Column::Length => d.length.map(|s| clock(s.max(1.0))).unwrap_or_default(),
            Column::Format if d.trouble.is_some() => text("unreadable").to_owned(),
            Column::Format if d.online() => text("online").to_owned(),
            Column::Format => d.format.clone(),
            Column::Rate => d.rate.map(|hz| format!("{} k", f64::from(hz) / 1000.0)).unwrap_or_default(),
            Column::Channels => match d.channels {
                None => String::new(),
                Some(1) => text("Mono").to_owned(),
                Some(2) => text("Stereo").to_owned(),
                Some(n) => crate::localized_format!("{count} channels", count = n),
            },
            Column::Date => d.stamp.and_then(|s| s.time).and_then(date).unwrap_or_default(),
        }
    }

    fn key(self, d: &Details) -> Option<SortKey> {
        match self {
            Column::Name | Column::Waveform => None,
            Column::Length => d.length.map(|s| SortKey::Number((s * 1000.0) as i128)),
            Column::Format => (!d.format.is_empty()).then(|| SortKey::Text(d.format.clone())),
            Column::Rate => d.rate.map(|n| SortKey::Number(n.into())),
            Column::Channels => d.channels.map(|n| SortKey::Number(n.into())),
            Column::Date => Some(SortKey::Number(millis(d.stamp?.time?))),
        }
    }
}

#[derive(Debug, PartialEq, Eq, PartialOrd, Ord)]
enum SortKey {
    Number(i128),
    Text(String),
}

/// Milliseconds from the start of 1970, below 0 before it.
fn millis(time: std::time::SystemTime) -> i128 {
    let whole = |d: std::time::Duration| i128::try_from(d.as_millis()).unwrap_or(i128::MAX);
    time.duration_since(std::time::UNIX_EPOCH).map_or_else(|before| -whole(before.duration()), whole)
}

/// The day of `time` where the user is.
fn date(time: std::time::SystemTime) -> Option<String> {
    let utc = chrono::DateTime::from_timestamp_millis(i64::try_from(millis(time)).ok()?)?;
    Some(utc.with_timezone(&chrono::Local).format("%Y-%m-%d").to_string())
}

/// The entries `find` leaves, by place in `entries`: folders first, by name, then the files by
/// `sort`. Files that don't say come last, whichever way it goes. `entries` are in the order of
/// their names.
fn sorted(entries: &[Entry], find: &str, sort: Column, descending: bool, known: &dyn Fn(&Path) -> Option<SortKey>) -> Vec<usize> {
    // A Mac stores "ü" as "u" and a mark, which a keyboard types as one letter.
    let find = craft_i18n::matcher::Matcher::new(&craft_i18n::Folder::new("en"), find);
    let found = entries.iter().enumerate().filter(|(_, (_, name, _))| find.is_empty() || find.score(name).is_some());
    let (mut folders, mut files): (Vec<_>, Vec<_>) = found.map(|(i, (path, _, is_dir))| (i, path, *is_dir)).partition(|(.., is_dir)| *is_dir);
    if sort == Column::Name {
        if descending {
            folders.reverse();
            files.reverse();
        }
        return folders.into_iter().chain(files).map(|(i, ..)| i).collect();
    }
    let mut keyed: Vec<(usize, Option<SortKey>)> = files.into_iter().map(|(i, path, _)| (i, known(path))).collect();
    keyed.sort_by(|(_, a), (_, b)| match (a, b) {
        (Some(a), Some(b)) if descending => b.cmp(a),
        (Some(a), Some(b)) => a.cmp(b),
        (a, b) => b.is_some().cmp(&a.is_some()),
    });
    folders.into_iter().map(|(i, ..)| i).chain(keyed.into_iter().map(|(i, _)| i)).collect()
}

/// How long, at least, the order stands while details come in, so the list doesn't jump about.
const SETTLE: Duration = Duration::from_millis(300);

/// The order of the rows, kept until something it depends on changes.
#[derive(Default)]
pub(super) struct Order {
    of: Option<(Arc<Vec<Entry>>, String, Column, bool)>,
    version: u64,
    at: Option<Instant>,
    /// How long it stands while details come in: longer where a long list takes long to sort.
    stands: Duration,
    rows: Arc<Vec<usize>>,
    /// The chosen file, and the row it was found in.
    chosen: Option<(PathBuf, Option<usize>)>,
    /// What was known of the files is gone (see [`Order::hold`]): all of it is asked for again.
    refill: bool,
    /// The rows stay until the files were read again, however long that takes: also when the
    /// listing or the search changes meanwhile, which keeps the places of the rows that stay.
    held: bool,
}

impl Order {
    /// What was read of the files is dropped, as when someone else takes over. The rows stay as they
    /// are until the files were read again, however long that takes, so that a press lands on the
    /// row it was aimed at; then they are sorted once, by all that was read. No detail of the old
    /// reading is shown meanwhile.
    pub(super) fn hold(&mut self) {
        if self.of.is_some() {
            (self.at, self.stands, self.refill, self.held) = (Some(Instant::now()), self.stands.max(SETTLE), true, true);
        }
    }
}

/// The row of the chosen file. A long list is only searched when another was chosen or it changed.
fn chosen_row(w: &mut super::WorkspacePanel, entries: &[Entry]) -> Option<usize> {
    let selected = w.selected.as_ref()?;
    if let Some((of, row)) = &w.order.chosen
        && of == selected
    {
        return *row;
    }
    let row = w.order.rows.iter().position(|i| entries.get(*i).is_some_and(|e| e.0 == *selected));
    w.order.chosen = Some((selected.clone(), row));
    row
}

fn order(app: &mut SoundApp, entries: &Arc<Vec<Entry>>, ctx: &egui::Context) -> Arc<Vec<usize>> {
    let (sort, descending) = (app.ui.workspace_sort, app.ui.workspace_descending);
    let w = &mut app.workspace;
    let same = w.order.of.as_ref().is_some_and(|(e, find, s, d)| Arc::ptr_eq(e, entries) && *find == w.search && (*s, *d) == (sort, descending));
    let version = w.details.version();
    let news = sort != Column::Name && version != w.order.version;
    let settled = w.order.at.is_none_or(|at| at.elapsed() >= w.order.stands);
    if same && sort != Column::Name && std::mem::take(&mut w.order.refill) {
        // The rows stay while it is read again, the files on screen first.
        w.details.want_all(entries.iter().filter(|e| !e.2).map(|e| e.0.as_path()), sort == Column::Date);
    }
    // (the reader ends its thread with a repaint, which is when the rows are sorted)
    // (also before they were asked for, when the listing or the search changed with the takeover)
    let waiting = w.order.held && (w.order.refill || !w.details.idle());
    if !same || (news && settled && !waiting) {
        let began = Instant::now();
        // The listing or the search changed while the files are read again: the rows that stay keep
        // their places, those that come are put last, and nothing is sorted by what is half read.
        // Another column or direction is asked for: that is sorted by what there is.
        let held = if waiting && sort != Column::Name {
            w.order.of.as_ref().filter(|(.., s, d)| (*s, *d) == (sort, descending)).map(|(old, ..)| {
                let at = |pos: usize| i128::try_from(pos).unwrap_or(i128::MAX);
                let places: std::collections::HashMap<&Path, i128> =
                    w.order.rows.iter().enumerate().filter_map(|(pos, i)| Some((old.get(*i)?.0.as_path(), at(pos)))).collect();
                // (the keys of a descending order are turned around by `sorted`)
                move |path: &Path| places.get(path).map(|pos| SortKey::Number(if descending { -*pos } else { *pos }))
            })
        } else {
            None
        };
        let keep_held = held.is_some();
        let rows = match held {
            Some(place) => sorted(entries, &w.search, sort, descending, &place),
            None => w.details.with(|known, stamps| {
                let key = |path: &Path| match known.get(path) {
                    Some((d, _)) => sort.key(d),
                    None => sort.key(&Details { stamp: *stamps.get(path)?, ..Details::default() }),
                };
                sorted(entries, &w.search, sort, descending, &key)
            }),
        };

        if sort != Column::Name && !same {
            // Everything has to be known to sort by it. The date is, without opening the file.
            w.details.want_all(entries.iter().filter(|e| !e.2).map(|e| e.0.as_path()), sort == Column::Date);
        }
        w.order = Order {
            of: Some((Arc::clone(entries), w.search.clone(), sort, descending)),
            version,
            at: Some(Instant::now()),
            stands: SETTLE.max(began.elapsed() * 20),
            rows: Arc::new(rows),
            chosen: None,
            refill: false,
            held: keep_held,
        };
    } else if news && !waiting {
        ctx.request_repaint_after(w.order.stands);
    }
    Arc::clone(&w.order.rows)
}

/// The columns that fit `width`, each with where it begins and how wide it is.
fn columns(width: f32) -> Vec<(Column, f32, f32)> {
    // From the one that goes last: each is kept when it still fits in the room left beside the name.
    let mut left = width - Column::Name.width();
    let mut kept: Vec<Column> = Vec::new();
    for c in Column::GO.into_iter().rev() {
        if c.width() <= left {
            left -= c.width();
            kept.push(c);
        }
    }
    let shown: Vec<Column> = Column::REST.into_iter().filter(|c| kept.contains(c)).collect();
    let rest: f32 = shown.iter().map(|c| c.width()).sum();
    let mut out = vec![(Column::Name, 0.0, (width - rest).max(0.0))];
    let mut x = (width - rest).max(0.0);
    for c in shown {
        out.push((c, x, c.width()));
        x += c.width();
    }
    out
}

/// Space at both sides of a cell.
const PAD: f32 = 7.0;

/// The column titles. A click sorts by one, a second click turns the order around.
fn header(app: &mut SoundApp, ui: &mut Ui, columns: &[(Column, f32, f32)], width: f32) {
    let t = Tokens::current();
    let (rect, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
    ui.painter().rect_filled(Rect::from_min_size(rect.min, vec2(ui.available_width(), rect.height())), 0.0, t.panel_bg2);
    for (c, x, w) in columns {
        let cell = Rect::from_min_size(rect.min + vec2(*x, 0.0), vec2(*w, rect.height()));
        if *c == Column::Waveform {
            ui.painter().text(cell.left_center() + vec2(PAD, 0.0), Align2::LEFT_CENTER, c.label(), crate::theme::bold(11.0), t.text_dim);
            continue;
        }
        let sorted = app.ui.workspace_sort == *c;
        let arrow = match (sorted, app.ui.workspace_descending) {
            (true, false) => " ▲",
            (true, true) => " ▼",
            _ => "",
        };
        let r = ui.interact(cell, ui.scope_id().with(("workspace_header", *c as u8)), Sense::click());
        let color = if r.hovered() || sorted { t.text } else { t.text_dim };
        let (anchor, at) = if c.numbers() {
            (Align2::RIGHT_CENTER, cell.right_center() - vec2(PAD, 0.0))
        } else {
            (Align2::LEFT_CENTER, cell.left_center() + vec2(PAD, 0.0))
        };
        ui.painter().text(at, anchor, format!("{}{arrow}", c.label()), crate::theme::bold(11.0), color);
        let order = text(match (sorted, app.ui.workspace_descending) {
            (true, false) => "sorted ascending",
            (true, true) => "sorted descending",
            _ => "not sorted",
        });
        r.widget_info(|| WidgetInfo::labeled(Role::Button, true, crate::localized_format!("{column}, {order}", column = c.label(), order = order)));
        if r.has_focus() {
            ui.painter().rect_stroke(cell.shrink(1.0), 2.0, egui::Stroke::new(1.5, t.accent), egui::StrokeKind::Inside);
        }
        if r.clicked() {
            app.ui.workspace_descending = sorted && !app.ui.workspace_descending;
            app.ui.workspace_sort = *c;
        }
    }
}

/// The list. One row at a time is a Tab stop, the chosen one or the first; the arrow keys, Page
/// Up and Down, Home and End choose another, and Enter opens it. Only the rows on screen are drawn.
/// `below` is the room to leave under the list.
pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, listing: &WorkspaceListing, below: f32) {
    let entries = &listing.entries;
    let order = order(app, entries, ui.ctx());
    let bar = ui.spacing().scroll.bar_width + ui.spacing().scroll.bar_inner_margin;
    let width = (ui.available_width() - bar).max(0.0);
    let columns = columns(width);
    ui.spacing_mut().item_spacing.y = 4.0;
    header(app, ui, &columns, width);
    let entry = |row: usize| order.get(row).and_then(|i| entries.get(*i));
    let current = chosen_row(&mut app.workspace, entries);
    let id = |path: &Path| egui::Id::unique(("workspace_row", path));
    let height = (ui.available_height() - below).max(60.0);
    let row_height = ui.spacing().interact_size.y.max(20.0);
    // The keyboard can only be on the row that is the Tab stop.
    let focused = [current, Some(0)].into_iter().flatten().find(|row| entry(*row).is_some_and(|e| ui.memory(|m| m.has_focus(id(&e.0)))));
    let mut to = None;
    if let Some(at) = focused {
        let (last, page) = (order.len().saturating_sub(1), ((height / row_height) as usize).saturating_sub(1).max(1));
        to = ui.input_mut(|i| {
            let mut take = |key| i.consume_key(Modifiers::NONE, key);
            if take(Key::ArrowDown) {
                Some((at + 1).min(last))
            } else if take(Key::ArrowUp) {
                Some(at.saturating_sub(1))
            } else if take(Key::PageDown) {
                Some((at + page).min(last))
            } else if take(Key::PageUp) {
                Some(at.saturating_sub(page))
            } else if take(Key::Home) {
                Some(0)
            } else if take(Key::End) {
                Some(last)
            } else {
                None
            }
        });
        if to.is_some() {
            // egui would otherwise move the focus by the same key to whatever lies that way.
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
    }
    let entered = std::mem::take(&mut app.workspace.focus_list);
    if entered {
        app.workspace.focus_up = entries.is_empty();
        to = Some(0);
    }
    // Where the keyboard is, a file is chosen, also when Tab brought it there.
    if let Some((path, _, is_dir)) = to.or(focused).and_then(entry) {
        if entered {
            // Going into a folder is no wish to hear its first file, which is chosen for whoever went there.
            (app.workspace.selected, app.workspace.folder) = (Some(path.clone()), *is_dir);
        } else {
            choose(app, path, *is_dir);
        }
    }
    // Held down, Enter opens one thing, not one for each repeat.
    let enter = ui.input(|i| {
        i.events.iter().any(|e| matches!(e, egui::Event::Key { key: Key::Enter, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none()))
    });
    let stop_at = to.or(focused).or(current).unwrap_or(0);
    let (mut chosen, mut opened, mut dragged) = (None, None, None);
    let mut seen = 0..0;
    if ui.input(|i| !i.pointer.primary_down()) || crate::edit_window::file_drop::touch_cancelled(ui.ctx()) {
        app.workspace.swiping = None;
    }
    egui::ScrollArea::vertical().max_height(height).min_scrolled_height(height).auto_shrink([false, false]).show_viewport(ui, |ui, view| {
        ui.set_height(row_height * order.len() as f32);
        let top = ui.max_rect().min;
        if let Some(from) = &mut app.workspace.swiping
            && let Some(at) = ui.input(|i| i.pointer.latest_pos())
        {
            ui.scroll_with_delta_animation(vec2(0.0, at.y - *from), egui::style::ScrollAnimation::none());
            *from = at.y;
        }
        seen = (view.min.y / row_height).max(0.0) as usize..((view.max.y / row_height).ceil().max(0.0) as usize).min(order.len());
        if order.is_empty() {
            let message = match &listing.trouble {
                Some(why) => crate::localized_format!("This folder can't be read: {reason}", reason = why),
                None if app.workspace.search.trim().is_empty() => text("This folder has no audio, MIDI or session files.").to_owned(),
                None => text("No file here has that in its name.").to_owned(),
            };
            let said = ui.label(&message);
            ui.ctx().accesskit_node_builder(said.id, |node| {
                node.set_role(egui::accesskit::Role::Status);
                node.set_label(message);
                node.set_live(egui::accesskit::Live::Polite);
            });
        }
        // The Tab stop is drawn wherever it is, so that it keeps the keyboard when the list is scrolled.
        let stop = Some(stop_at).filter(|at| !seen.contains(at));
        for i in seen.clone().chain(stop) {
            let Some((path, name, is_dir)) = entry(i) else { continue };
            let rect = Rect::from_min_size(pos2(top.x, top.y + i as f32 * row_height), vec2(width, row_height));
            let on = Some(path) == app.workspace.selected.as_ref();
            let sense = if i == stop_at { Sense::click() } else { Sense::CLICK };
            let sense = if *is_dir { sense } else { sense | Sense::DRAG };
            let r = ui.interact(rect, id(path), sense);
            let known = app.workspace.details.get(path);
            let details = known.unwrap_or_else(|| Details { stamp: app.workspace.details.stamp(path), ..Details::default() });
            let thumb = app.workspace.thumbs.get(path).unwrap_or_default();
            row(ui, rect, &r, &columns, (name, *is_dir, on, i % 2 == 1), (&details, &thumb));
            let spoken = if *is_dir { crate::localized_format!("{name}, folder", name = name) } else { name.clone() };
            r.widget_info(|| WidgetInfo::selected(Role::ListBoxOption, true, on, &spoken));
            describe(ui, &r, &details, *is_dir);
            if to == Some(i) {
                r.request_focus();
                r.scroll_to_me(None);
            }
            // (`Response::has_focus` is false while the app's window isn't in front)
            let focused = ui.memory(|m| m.has_focus(r.id));
            if focused {
                ui.data_mut(|d| d.insert_temp(focused_row_id(), r.id));
            }
            if r.drag_started_by(egui::PointerButton::Primary) {
                // A finger that goes up or down scrolls the list, and takes a file along sideways.
                let (from, to) = ui.input(|i| i.pointer.press_origin().zip(i.pointer.latest_pos())).unwrap_or_default();
                if ui.input(egui::InputState::any_touches) && (to.y - from.y).abs() > (to.x - from.x).abs() {
                    app.workspace.swiping = Some(from.y);
                } else {
                    dragged = Some(path);
                }
            }
            if r.double_clicked() || (enter && focused) {
                opened = Some((path, *is_dir));
            } else if r.clicked() {
                r.request_focus();
                chosen = Some((path, *is_dir));
            }
            if details.online() && !*is_dir {
                r.on_hover_text(super::kept_online());
            } else if let Some(why) = &details.trouble {
                r.on_hover_text(crate::localized_format!("Can't be read: {reason}", reason = why));
            }
        }
    });
    let file = |i: usize| entry(i).filter(|e| !e.2).map(|e| e.0.as_path());
    // Where there is no room for them, the small waveforms are no work for the drive either, also those asked for before.
    let pictures = columns.iter().any(|(c, ..)| *c == Column::Waveform);
    app.workspace.thumbs.want(seen.clone().filter_map(file).filter(|_| pictures), ui.ctx());
    app.workspace.details.want(seen.filter_map(file), ui.ctx());
    if let Some(path) = dragged {
        // One not looked at yet may be too.
        let online = app.workspace.details.get(path).is_none_or(|d| d.online());
        crate::edit_window::file_drop::drag(app, path, online);
    }
    if let Some((path, is_dir)) = chosen {
        super::click(app, path, is_dir);
    }
    if let Some((path, is_dir)) = opened {
        open(app, path, is_dir);
    }
}

/// Tells folders, audio, MIDI files and sessions apart.
fn icon(name: &str, is_dir: bool) -> &'static str {
    let path = Path::new(name);
    if is_dir {
        "📁"
    } else if super::is_audio(path) {
        "🔊"
    } else if path.extension().is_some_and(|e| e.eq_ignore_ascii_case(soundcraft_model::SESSION_EXTENSION)) {
        "🎼"
    } else {
        "🎹"
    }
}

/// Paints one line of the list: its name and `details` under their titles, in the theme's
/// selection colours when chosen.
fn row(
    ui: &Ui,
    rect: Rect,
    r: &egui::Response,
    columns: &[(Column, f32, f32)],
    (name, is_dir, on, odd): (&str, bool, bool, bool),
    (details, thumb): (&Details, &Thumb),
) {
    let t = Tokens::current();
    let fill = if on {
        t.accent
    } else if r.hovered() {
        t.button_hi
    } else if odd {
        t.panel_bg2
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 0.0, fill);
    let color = if on { t.on_selection } else { t.text };
    for (c, x, w) in columns {
        let cell = Rect::from_min_size(rect.min + vec2(*x, 0.0), vec2(*w, rect.height()));
        let label = match c {
            Column::Name => format!("{} {name}", icon(name, is_dir)),
            _ if is_dir => continue,
            Column::Waveform => {
                small_waveform(ui, cell.shrink2(vec2(PAD, 2.0)), thumb, if on { t.on_selection } else { t.accent });
                continue;
            }
            c => c.cell(details),
        };
        let galley =
            egui::WidgetText::from(label).into_galley(ui, Some(egui::TextWrapMode::Truncate), (*w - 2.0 * PAD).max(0.0), egui::TextStyle::Body);
        let x = if c.numbers() { cell.max.x - PAD - galley.size().x } else { cell.min.x + PAD };
        ui.painter().galley_with_override_text_color(pos2(x, cell.center().y - galley.size().y / 2.0), galley, color);
    }
    if r.has_focus() {
        let ring = if on { t.on_selection } else { t.accent };
        ui.painter().rect_stroke(rect.shrink(1.0), 0.0, egui::Stroke::new(1.5, ring), egui::StrokeKind::Inside);
    }
}

/// Paints the shape of a file, silence as a line.
fn small_waveform(ui: &Ui, rect: Rect, thumb: &Thumb, color: egui::Color32) {
    let width = rect.width() / thumb.peaks.len().max(1) as f32;
    let y = |level: i8| rect.center().y - f32::from(level) / 127.0 * rect.height() / 2.0;
    let bars = thumb.peaks.iter().enumerate().map(|(i, (lo, hi))| {
        let x = rect.min.x + (i as f32 + 0.5) * width;
        egui::Shape::vline(x, y(*hi) - 0.5..=y(*lo) + 0.5, egui::Stroke::new(width, color))
    });
    ui.painter().extend(bars);
}

/// Has screen readers hear a file's details after its name.
fn describe(ui: &Ui, r: &egui::Response, details: &Details, is_dir: bool) {
    if is_dir {
        return;
    }
    let said: Vec<String> = Column::REST.iter().map(|c| c.cell(details)).filter(|s| !s.is_empty()).collect();
    ui.ctx().accesskit_node_builder(r.id, |node| node.set_description(said.join(", ")));
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn folders_stay_first_and_files_that_do_not_say_stay_last_either_way() {
        let entries: Vec<Entry> = [("Drums", true), ("Loops", true), ("a.wav", false), ("Bass.wav", false), ("c.wav", false), ("d.mid", false)]
            .map(|(n, dir)| (n.into(), n.to_owned(), dir))
            .to_vec();
        let known = |p: &Path| {
            let length = match p.to_str().unwrap() {
                "a.wav" => Some(3.0),
                "Bass.wav" => Some(1.0),
                "c.wav" => Some(2.0),
                _ => None,
            };
            Details { length, ..Details::default() }
        };
        let names = |find: &str, sort, descending| {
            sorted(&entries, find, sort, descending, &|p| sort.key(&known(p)))
                .into_iter()
                .map(|i| entries[i].1.as_str())
                .collect::<Vec<_>>()
                .join(" ")
        };
        assert_eq!(names("", Column::Name, false), "Drums Loops a.wav Bass.wav c.wav d.mid");
        assert_eq!(names("", Column::Name, true), "Loops Drums d.mid c.wav Bass.wav a.wav");
        assert_eq!(names("", Column::Length, false), "Drums Loops Bass.wav c.wav a.wav d.mid");
        assert_eq!(names("", Column::Length, true), "Drums Loops a.wav c.wav Bass.wav d.mid");
        assert_eq!(names(" BASS", Column::Length, false), "Bass.wav");
    }

    /// A script can set the order too, and it is saved with the window.
    #[test]
    fn the_list_is_never_sorted_by_the_small_waveforms() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("ui.set", serde_json::json!({"workspace_sort": "length"})).unwrap();
        let _ = app.run("ui.set", serde_json::json!({"workspace_sort": "waveform"}));
        assert_eq!(app.ui.workspace_sort, Column::Length);
    }

    /// A press right after someone else took over must land on the file the person aimed at.
    #[test]
    fn the_rows_keep_their_places_while_the_files_are_read_again_after_a_takeover() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.workspace_sort = Column::Length;
        let entries: Arc<Vec<Entry>> = Arc::new(["a.wav", "b.wav", "c.wav"].map(|n| (n.into(), n.to_owned(), false)).to_vec());
        let ctx = egui::Context::default();
        order(&mut app, &entries, &ctx);
        app.workspace.order.rows = Arc::new(vec![2, 0, 1]);
        // (what was known is gone, which is news)
        app.workspace.details.hand_over(&None);
        app.workspace.order.hold();
        assert_eq!(*order(&mut app, &entries, &ctx), [2, 0, 1], "the rows stay while the order stands");
        assert!(!app.workspace.order.refill, "the files were asked for again");
        assert!(!app.workspace.details.idle(), "they are not read yet");
        // However long it takes, the rows stay until they are read.
        app.workspace.order.at = Instant::now().checked_sub(Duration::from_secs(60));
        assert_eq!(*order(&mut app, &entries, &ctx), [2, 0, 1], "the rows stay while the files are read again");
        // (nothing is left to read)
        app.workspace.details.want_all(std::iter::empty(), false);
        assert!(app.workspace.details.idle());
        assert_eq!(*order(&mut app, &entries, &ctx), [0, 1, 2], "then they are sorted by what was read again");
    }

    /// A new file in the folder, or a search typed, is no reason to shuffle what is half read.
    #[test]
    fn the_rows_stay_in_their_places_when_the_listing_or_the_search_changes_during_the_re_read() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.ui.workspace_sort = Column::Length;
        let files = |names: &[&str]| -> Arc<Vec<Entry>> { Arc::new(names.iter().map(|n| ((*n).into(), (*n).to_owned(), false)).collect()) };
        let ctx = egui::Context::default();
        let entries = files(&["a.wav", "b.wav", "c.wav"]);
        order(&mut app, &entries, &ctx);
        app.workspace.order.rows = Arc::new(vec![2, 0, 1]);
        app.workspace.details.hand_over(&None);
        app.workspace.order.hold();

        // (before the files were asked for again, too)
        let more = files(&["a.wav", "b.wav", "c.wav", "d.wav"]);
        assert_eq!(*order(&mut app, &more, &ctx), [2, 0, 1, 3], "the new file comes last, the others stay");
        app.workspace.order.at = Instant::now().checked_sub(Duration::from_secs(60));
        assert_eq!(*order(&mut app, &more, &ctx), [2, 0, 1, 3], "and they stay while the files are read again");

        app.workspace.search = "b.wav".into();
        assert_eq!(*order(&mut app, &more, &ctx), [1], "a search keeps the rows that match");
        app.workspace.search.clear();

        // Another column is asked for: that is sorted by what there is.
        app.ui.workspace_sort = Column::Format;
        order(&mut app, &more, &ctx);
        assert!(!app.workspace.order.held);
    }

    #[test]
    fn a_date_before_1970_shows_and_sorts_before_the_others() {
        let day = std::time::Duration::from_secs(86_400);
        let at = |time| Details { stamp: Some(super::super::reader::Stamp { size: 1, time: Some(time), online: false }), ..Details::default() };
        let (old, new) = (at(std::time::UNIX_EPOCH - 400 * day), at(std::time::UNIX_EPOCH + 400 * day));
        assert!(Column::Date.key(&old) < Column::Date.key(&new) && Column::Date.key(&old).is_some());
        assert!(Column::Date.cell(&old).starts_with("1968"), "{}", Column::Date.cell(&old));
    }

    #[test]
    fn the_search_finds_an_accent_however_it_is_stored() {
        let entries: Vec<Entry> = ["Tu\u{308}r.wav", "T\u{fc}r.wav", "Tor.wav"].map(|n| (n.into(), n.to_owned(), false)).to_vec();
        for find in ["t\u{fc}r", "Tu\u{308}r"] {
            assert_eq!(sorted(&entries, find, Column::Name, false, &|_| None), [0, 1]);
        }
    }

    #[test]
    fn a_narrow_window_keeps_the_name_and_drops_the_last_columns() {
        let (wide, narrow) = (columns(800.0), columns(360.0));
        assert_eq!(wide.len(), 7);
        assert!(narrow.len() < 7 && narrow[0].0 == Column::Name && narrow[1].0 == Column::Length);
        for c in [&wide, &narrow] {
            assert!(c.windows(2).all(|w| w[0].1 + w[0].2 <= w[1].1 + 0.01), "side by side");
        }
        assert_eq!(columns(0.0).len(), 1);
        let middle: Vec<Column> = columns(400.0).iter().map(|c| c.0).collect();
        assert!(middle.contains(&Column::Rate) && !middle.contains(&Column::Waveform), "the rate fits, the waveform doesn't");
        assert!(columns(450.0).iter().any(|c| c.0 == Column::Waveform));
    }
}
