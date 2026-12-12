//! The Plugins window: every plugin the engine can insert, searched and filtered, with the user's favorite and
//! hidden marks. It shows `plugins.list` and changes marks through `plugins.set_favorite` / `plugins.set_hidden`, so
//! the window and an agent see the same state. The list is read when the window opens, when a filter changes and
//! after a mark, never every frame.
//!
//! Keyboard: the search field has focus when the window opens. Down or Enter moves into the list, which is one Tab stop (the
//! highlighted row); Up and Down move egui's focus from row to row, Enter inserts on the selected track, F marks a
//! favorite, H hides, and Escape returns to the search. Results and engine warnings go to a live region.

use crate::SoundApp;
use crate::theme::{Tokens, regular};
use egui::{Key, Sense, Ui, vec2};
use serde_json::{Value, json};

/// What the list is narrowed to. Turned into `plugins.list` parameters by [`Filters::params`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    pub search: String,
    /// `builtin`, `clap`, `vst3` or `au`; all formats when `None`.
    pub format: Option<String>,
    /// `effect` or `instrument`; both when `None`.
    pub kind: Option<String>,
    pub favorites: bool,
    /// List only the hidden plugins.
    pub hidden: bool,
}

impl Filters {
    /// The `plugins.list` parameters for these filters.
    pub fn params(&self) -> Value {
        let mut p = serde_json::Map::new();
        let search = self.search.trim();
        if !search.is_empty() {
            p.insert("search".into(), json!(search));
        }
        if let Some(f) = &self.format {
            p.insert("format".into(), json!(f));
        }
        if let Some(k) = &self.kind {
            p.insert("kind".into(), json!(k));
        }
        if self.favorites {
            p.insert("favorites".into(), json!(true));
        }
        if self.hidden {
            p.insert("hidden".into(), json!(true));
        }
        Value::Object(p)
    }
}

/// One plugin as `plugins.list` gave it.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: String,
    name: String,
    vendor: String,
    format: String,
    kind: String,
    category: String,
    favorite: bool,
    hidden: bool,
    /// The accessible name and the details line, made once per read rather than every frame.
    spoken: String,
    details: String,
}

impl Row {
    fn from_value(v: &Value) -> Option<Self> {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let id = v["id"].as_str()?.to_string();
        let mut row = Self {
            id,
            name: s("name"),
            vendor: s("vendor"),
            format: s("format"),
            kind: s("kind"),
            category: s("category"),
            favorite: v["favorite"] == true,
            hidden: v["hidden"] == true,
            spoken: String::new(),
            details: String::new(),
        };
        row.spoken = row.spoken();
        row.details = crate::localized_format!(
            "{vendor} · {format} · {category}",
            vendor = row.vendor,
            format = crate::localization::text(format_label(&row.format)),
            category = row.category
        );
        if row.hidden {
            row.details = crate::localized_format!("{details} · hidden", details = row.details);
        }
        Some(row)
    }

    /// The row's accessible name: the plugin name first, as on screen, then its details and marks.
    fn spoken(&self) -> String {
        let mut name = crate::localized_format!(
            "{name}, {vendor}, {format}, {category}",
            name = self.name,
            vendor = self.vendor,
            format = crate::localization::text(format_label(&self.format)),
            category = self.category
        );
        if self.favorite {
            name.push_str(", ");
            name.push_str(crate::localization::text("favorite"));
        }
        if self.hidden {
            name.push_str(", ");
            name.push_str(crate::localization::text("hidden"));
        }
        name
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Focus {
    Search,
    Row(String),
}

/// The window's state: filters, the last list read and where the keyboard is. Not saved.
#[derive(Debug, Clone, Default)]
pub struct PluginBrowser {
    pub filters: Filters,
    /// Shared with each frame's drawing, so a frame copies no rows.
    rows: std::rc::Rc<Vec<Row>>,
    /// Whether the CLAP and VST3 hosts had scanned when the list was read.
    scanned: bool,
    /// The filters `rows` were read with; `None` until the first read.
    listed: Option<Filters>,
    /// Read the list again on the next frame (a mark changed, or the window opened).
    stale: bool,
    /// Whether every mark shown is in the user's settings file.
    saved: bool,
    reads: u64,
    /// The highlighted plugin's id: the list's one Tab stop, and what Enter inserts.
    pub highlighted: Option<String>,
    /// Focus to give on the next frame.
    focus: Option<Focus>,
    /// The row that had focus last frame, so Escape can go back to the search.
    focused_row: Option<String>,
    /// The last result or warning, shown in the window's live region.
    pub note: String,
    /// The next read asks the hosts to scan.
    scan_next: bool,
}

impl PluginBrowser {
    /// The window was opened: read the list afresh and put the keyboard in the search field.
    pub fn opened(&mut self) {
        self.stale = true;
        self.focus = Some(Focus::Search);
    }

    /// Scan for plugins (hosts that haven't scanned yet scan now) and list what they found. Where the hosts
    /// can't scan (the web build), says so instead.
    pub fn scan(&mut self) {
        if SCAN_AVAILABLE {
            self.scan_next = true;
            self.stale = true;
        } else {
            self.note = crate::localization::text(SCAN_UNAVAILABLE).to_string();
        }
    }

    /// The ids of the rows listed now.
    pub fn row_ids(&self) -> Vec<egui::Id> {
        self.rows.iter().map(|r| row_id(&r.id)).collect()
    }

    /// How many times the window has read `plugins.list`.
    pub fn lists_read(&self) -> u64 {
        self.reads
    }
}

/// A plugin being dragged out of the window, onto an insert slot, an instrument slot or a track.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginDrag {
    pub plugin: String,
    pub name: String,
    pub instrument: bool,
}

/// Where a dragged plugin was dropped.
#[derive(Debug, Clone, Copy)]
pub enum DropTarget {
    /// An insert slot of a track.
    Insert(soundcraft_model::TrackId, usize),
    /// An instrument track's instrument slot.
    Instrument(soundcraft_model::TrackId),
    /// A track as a whole: an effect goes to its first free insert, an instrument becomes its instrument.
    Track(soundcraft_model::TrackId),
}

/// Takes a plugin dropped on `resp` (released over it this frame) and puts it at `target`, outlining `resp` while
/// one is dragged over it. The result, or why not, is announced in the Plugins window's live region and the status
/// line. Returns whether something was dropped here.
pub(crate) fn drop_target(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, target: DropTarget) -> bool {
    if resp.dnd_hover_payload::<PluginDrag>().is_some() {
        let t = Tokens::current();
        ui.painter().rect_stroke(resp.rect, 2.0, egui::Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
    }
    let Some(drag) = resp.dnd_release_payload::<PluginDrag>() else { return false };
    drop_plugin(app, &drag, target);
    true
}

fn drop_plugin(app: &mut SoundApp, drag: &PluginDrag, target: DropTarget) {
    let name = |app: &SoundApp, t: soundcraft_model::TrackId| app.engine.session().track(t).map(|t| t.name.clone()).unwrap_or_default();
    let refused = match (target, drag.instrument) {
        (DropTarget::Insert(..), true) => {
            Some(crate::localized_format!("{plugin} is an instrument: drop it on an instrument track's instrument slot", plugin = drag.name))
        }
        (DropTarget::Instrument(_), false) => Some(crate::localized_format!("{plugin} is an effect: drop it on an insert slot", plugin = drag.name)),
        _ => None,
    };
    if let Some(note) = refused {
        app.ui.status.clone_from(&note);
        app.plugin_browser.note = note;
        return;
    }
    let (command, params, track) = match target {
        DropTarget::Insert(t, slot) => ("mix.insert", json!({"track": t.0, "slot": slot, "plugin": drag.plugin}), t),
        DropTarget::Instrument(t) => ("mix.instrument", json!({"track": t.0, "plugin": drag.plugin}), t),
        DropTarget::Track(t) if drag.instrument => ("mix.instrument", json!({"track": t.0, "plugin": drag.plugin}), t),
        DropTarget::Track(t) => ("mix.insert", json!({"track": t.0, "plugin": drag.plugin}), t),
    };
    let note = match run_noted(app, command, params).0 {
        Ok(_) => crate::localized_format!("{plugin} inserted on {track}", plugin = drag.name, track = name(app, track)),
        Err(e) => crate::localized_format!("{plugin} not inserted: {e}", plugin = drag.name, e = crate::localization::error_text(&e)),
    };
    app.ui.status.clone_from(&note);
    app.plugin_browser.note = note;
}

/// Whether the CLAP and VST3 hosts can scan here: not in the web build, where they are stubs.
const SCAN_AVAILABLE: bool = !cfg!(target_arch = "wasm32");
const SCAN_UNAVAILABLE: &str = "Scanning for CLAP and VST3 plugins isn't available in this version of SoundCraft.";

/// The search field's id.
pub fn search_id() -> egui::Id {
    egui::Id::unique("soundcraft-plugin-browser-search")
}

/// A plugin row's id, by plugin id.
pub fn row_id(plugin: &str) -> egui::Id {
    egui::Id::unique(("soundcraft-plugin-browser-row", plugin))
}

fn format_label(format: &str) -> &'static str {
    match format {
        "builtin" => "Built-in",
        "clap" => "CLAP",
        "vst3" => "VST3",
        "au" => "Audio Unit",
        _ => "Other",
    }
}

/// Run a command and put any warning the engine queued meanwhile in the status line and the window.
fn run_noted(app: &mut SoundApp, id: &str, params: Value) -> (Result<Value, String>, Vec<String>) {
    let before = app.engine.messages_total();
    let r = app.run(id, params);
    let warnings: Vec<String> = app.engine.messages_since(before).to_vec();
    if let Some(last) = warnings.last() {
        app.ui.status.clone_from(last);
        app.plugin_browser.note = warnings.join(" ");
    }
    (r, warnings)
}

/// Read the list when the filters changed or it went stale.
fn refresh(app: &mut SoundApp) {
    let b = &app.plugin_browser;
    if !b.stale && b.listed.as_ref() == Some(&b.filters) {
        return;
    }
    let filters = b.filters.clone();
    let scan = std::mem::take(&mut app.plugin_browser.scan_next);
    app.plugin_browser.stale = false;
    app.plugin_browser.listed = Some(filters.clone());
    app.plugin_browser.reads += 1;
    let mut params = filters.params();
    if scan {
        params["scan"] = json!(true);
    }
    match run_noted(app, "plugins.list", params).0 {
        Ok(v) => {
            let b = &mut app.plugin_browser;
            b.rows = std::rc::Rc::new(v["plugins"].as_array().map(|a| a.iter().filter_map(Row::from_value).collect()).unwrap_or_default());
            b.saved = v["saved"] == true;
            // The same check the insert menus make: a host that never scanned lists nothing yet.
            b.scanned = soundcraft_clap_host::cached().is_some() && soundcraft_vst3_host::cached().is_some();
            if scan {
                b.note = crate::localized_format!("Scan finished: {count} plugins listed", count = b.rows.len());
            }
            if b.highlighted.as_ref().is_some_and(|h| !b.rows.iter().any(|r| &r.id == h)) {
                b.highlighted = None;
            }
        }
        Err(e) => {
            app.plugin_browser.rows = std::rc::Rc::default();
            app.plugin_browser.note = e;
        }
    }
}

/// Insert the plugin on the selected track: an effect in its first free insert, an instrument as an instrument
/// track's instrument. The result, or why not, goes to the live region and the status line.
fn insert(app: &mut SoundApp, row: &Row) {
    let command = if row.kind == "instrument" { "mix.instrument" } else { "mix.insert" };
    match run_noted(app, command, json!({"plugin": row.id})).0 {
        Ok(v) => {
            let track = v["track"]
                .as_u64()
                .map(soundcraft_model::TrackId)
                .or_else(|| app.engine.target_tracks().first().copied())
                .and_then(|t| app.engine.session().track(t).map(|t| t.name.clone()))
                .unwrap_or_default();
            let note = crate::localized_format!("{plugin} inserted on {track}", plugin = row.name, track = track);
            app.ui.status.clone_from(&note);
            app.plugin_browser.note = note;
        }
        Err(e) => {
            app.plugin_browser.note =
                crate::localized_format!("{plugin} not inserted: {e}", plugin = row.name, e = crate::localization::error_text(&e));
        }
    }
}

/// Toggle a mark and read the list again.
fn mark(app: &mut SoundApp, row: &Row, command: &str) {
    let (result, warnings) = run_noted(app, command, json!({"plugin": row.id}));
    // Announced from what the engine did, not the row as last listed: an agent may have changed the mark since.
    let (saved, now) = match result {
        Ok(v) => (v["saved"] == true, v[if command == "plugins.set_favorite" { "favorite" } else { "hidden" }] == true),
        Err(e) => {
            app.plugin_browser.note = crate::localization::error_text(&e);
            return;
        }
    };
    let b = &mut app.plugin_browser;
    let done = match (command, now) {
        ("plugins.set_favorite", true) => crate::localized_format!("{plugin} is a favorite", plugin = row.name),
        ("plugins.set_favorite", false) => crate::localized_format!("{plugin} is no longer a favorite", plugin = row.name),
        (_, true) => crate::localized_format!("{plugin} hidden", plugin = row.name),
        _ => crate::localized_format!("{plugin} shown", plugin = row.name),
    };
    // An unsaved mark says so in the same announcement, with the engine's reason, so neither hides the other.
    b.note = match (saved, warnings.is_empty()) {
        (true, _) => done,
        (false, true) => crate::localized_format!("{done} for this session only", done = done),
        (false, false) => crate::localized_format!("{done} for this session only: {reason}", done = done, reason = warnings.join(" ")),
    };
    // A plugin that leaves the list hands the highlight to its neighbour.
    let at = b.rows.iter().position(|r| r.id == row.id);
    b.stale = true;
    refresh(app);
    let b = &mut app.plugin_browser;
    if !b.rows.iter().any(|r| r.id == row.id) {
        let next = at.and_then(|i| b.rows.get(i).or_else(|| b.rows.last())).map(|r| r.id.clone());
        b.highlighted.clone_from(&next);
        b.focus = Some(next.map_or(Focus::Search, Focus::Row));
    } else if b.focused_row.as_deref() == Some(row.id.as_str()) {
        b.focus = Some(Focus::Row(row.id.clone()));
    }
}

/// The search field, the filters, the live region and the list.
pub(crate) fn show(app: &mut SoundApp, ui: &mut Ui) {
    egui::Frame::NONE.inner_margin(6.0).show(ui, |ui| body(app, ui));
    drag_label(ui.ctx());
}

/// The dragged plugin's name beside the pointer, so it is clear what a drop will insert.
fn drag_label(ctx: &egui::Context) {
    let Some(drag) = egui::DragAndDrop::payload::<PluginDrag>(ctx) else { return };
    let Some(at) = ctx.pointer_latest_pos() else { return };
    let t = Tokens::current();
    egui::Area::new(egui::Id::unique("soundcraft-plugin-drag-label"))
        .order(egui::Order::Tooltip)
        .fixed_pos(at + vec2(14.0, 10.0))
        .interactable(false)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(egui::RichText::new(drag.name.as_str()).color(t.text));
            });
        });
}

fn body(app: &mut SoundApp, ui: &mut Ui) {
    refresh(app);
    let t = Tokens::current();
    let mut filters = app.plugin_browser.filters.clone();
    let focus = app.plugin_browser.focus.take();

    let search = egui::TextEdit::singleline(&mut filters.search)
        .id(search_id())
        .hint_text(crate::localization::text("Search plugins"))
        .desired_width(f32::INFINITY);
    let search = crate::widgets::named_text_field(ui.add(search), crate::localization::text("Search plugins"));
    if focus == Some(Focus::Search) {
        search.request_focus();
    }
    let (down, enter) = ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::Enter)));
    let mut wanted = None;
    // Down, or Enter (which ends the edit), moves into the list; only Enter on a row inserts.
    if (search.has_focus() && down) || (search.lost_focus() && enter) {
        wanted = app.plugin_browser.highlighted.clone().or_else(|| app.plugin_browser.rows.first().map(|r| r.id.clone()));
    }

    ui.horizontal_wrapped(|ui| {
        for (value, label) in
            [(None, "All formats"), (Some("builtin"), "Built-in"), (Some("clap"), "CLAP"), (Some("vst3"), "VST3"), (Some("au"), "Audio Unit")]
        {
            ui.selectable_value(&mut filters.format, value.map(str::to_string), crate::localization::text(label));
        }
    });
    ui.horizontal_wrapped(|ui| {
        for (value, label) in [(None, "All types"), (Some("effect"), "Effects"), (Some("instrument"), "Instruments")] {
            ui.selectable_value(&mut filters.kind, value.map(str::to_string), crate::localization::text(label));
        }
        crate::widgets::checkbox(ui, &mut filters.favorites, crate::localization::text("Favorites only"));
        crate::widgets::checkbox(ui, &mut filters.hidden, crate::localization::text("Show hidden"));
        // Hosts scan once per run, when first asked; this asks now. It can take a while: every plugin is loaded.
        if SCAN_AVAILABLE && ui.button(crate::localization::text("Scan for Plugins")).clicked() {
            app.plugin_browser.scan();
        }
    });
    app.plugin_browser.filters = filters;

    // The live region: results and warnings are read out when they change.
    let note = ui.label(egui::RichText::new(app.plugin_browser.note.as_str()).color(t.text_dim));
    ui.ctx().accesskit_node_builder(note.id, |node| node.set_live(egui::accesskit::Live::Polite));
    if !app.plugin_browser.saved {
        ui.label(egui::RichText::new(crate::localization::text("Favorites and hidden plugins are kept for this run only.")).color(t.text_dim));
    }
    ui.separator();

    let rows = std::rc::Rc::clone(&app.plugin_browser.rows);
    let hosted = matches!(app.plugin_browser.filters.format.as_deref(), None | Some("clap" | "vst3"));
    if !SCAN_AVAILABLE && hosted {
        ui.label(egui::RichText::new(crate::localization::text(SCAN_UNAVAILABLE)).color(t.text_dim));
    } else if !app.plugin_browser.scanned && hosted {
        ui.label(
            egui::RichText::new(crate::localization::text(
                "No CLAP or VST3 scan has run yet, so only plugins already found are listed. Scan for Plugins finds the rest.",
            ))
            .color(t.text_dim),
        );
    }
    if rows.is_empty() {
        ui.label(egui::RichText::new(crate::localization::text("No plugins match.")).color(t.text_dim));
    }
    // Focus moves on the next frame, so the key that asked for it isn't read again by the row it lands on.
    let pending = match focus {
        Some(Focus::Row(id)) => Some(id),
        _ => None,
    };
    let pending_at = pending.as_ref().and_then(|p| rows.iter().position(|r| &r.id == p));
    let highlighted_at = app.plugin_browser.highlighted.as_ref().and_then(|h| rows.iter().position(|r| &r.id == h));
    let mut focused_row = None;
    let mut action: Option<(usize, RowAction)> = None;
    let mut pending_unseen = false;
    let colors = RowColors::new(&t, ui.visuals());
    let spacing = ui.spacing().item_spacing.y;
    let builder = egui::UiBuilder::new().id_salt("soundcraft-plugin-browser-list").sense(Sense::hover());
    let list = ui.scope_builder(builder, |ui| {
        // Only the rows in view are laid out and drawn.
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
            // The list's one Tab stop: the highlighted row when it is wholly in view, else the first row that is.
            // `show_rows` lays out a row or so past each edge, so being in `range` isn't enough.
            let row_top = |i: usize| ui.max_rect().top() + (i as f32 - range.start as f32) * (ROW_HEIGHT + spacing);
            let clip = ui.clip_rect();
            let in_view = |i: &usize| row_top(*i) >= clip.top() - 0.5 && row_top(*i) + ROW_HEIGHT <= clip.bottom() + 0.5;
            let stop = highlighted_at.filter(|i| range.contains(i) && in_view(i)).or_else(|| range.clone().find(in_view)).unwrap_or(range.start);
            if let Some(at) = pending_at.filter(|i| !range.contains(i)) {
                // Focus is going to a row out of view: bring it into view and focus it next frame.
                ui.scroll_to_rect(egui::Rect::from_min_size(egui::pos2(ui.max_rect().left(), row_top(at)), vec2(1.0, ROW_HEIGHT)), None);
                pending_unseen = true;
            }
            for i in range {
                let row = &rows[i];
                if let Some(a) = row_ui(ui, &colors, row, i == stop, highlighted_at == Some(i), pending_at == Some(i)) {
                    action = Some((i, a));
                }
                if ui.memory(|m| m.has_focus(row_id(&row.id))) {
                    focused_row = Some(row.id.clone());
                }
            }
        })
    });
    if pending_unseen && app.plugin_browser.focus.is_none() {
        app.plugin_browser.focus = pending.map(Focus::Row);
    }
    list.response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListBox, true, crate::localization::text("Plugins")));
    if let Some(id) = wanted {
        app.plugin_browser.highlighted = Some(id.clone());
        app.plugin_browser.focus = Some(Focus::Row(id));
    }
    let escaped = ui.input(|i| i.key_pressed(Key::Escape));
    if escaped && (focused_row.is_some() || app.plugin_browser.focused_row.is_some()) {
        app.plugin_browser.focus = Some(Focus::Search);
        focused_row = None;
    }
    app.plugin_browser.focused_row = focused_row;
    if let Some((i, a)) = action {
        let row = &rows[i];
        match a {
            RowAction::Highlight => {
                app.plugin_browser.highlighted = Some(row.id.clone());
                app.plugin_browser.focus = Some(Focus::Row(row.id.clone()));
            }
            RowAction::Move(step) => {
                let to = i.saturating_add_signed(step).min(rows.len() - 1);
                let id = rows[to].id.clone();
                app.plugin_browser.highlighted = Some(id.clone());
                app.plugin_browser.focus = Some(Focus::Row(id));
            }
            RowAction::Insert => {
                app.plugin_browser.highlighted = Some(row.id.clone());
                insert(app, row);
            }
            RowAction::Favorite => mark(app, row, "plugins.set_favorite"),
            RowAction::Hide => mark(app, row, "plugins.set_hidden"),
        }
    }
}

/// The text colour on a highlighted row (filled with `accent_dark`): whichever of the theme's text colours stands
/// out most from it.
fn highlight_text(t: &Tokens) -> egui::Color32 {
    [t.text, t.window_bg, t.mode_on_text].into_iter().fold(t.text, |best, c| readable_on(t.accent_dark, best, c))
}

/// Whichever of `a` and `b` contrasts more with `bg` (WCAG relative luminance).
fn readable_on(bg: egui::Color32, a: egui::Color32, b: egui::Color32) -> egui::Color32 {
    fn luminance(c: egui::Color32) -> f32 {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }
    let contrast = |c: egui::Color32| {
        let (x, y) = (luminance(c), luminance(bg));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    };
    if contrast(a) >= contrast(b) { a } else { b }
}

/// A row's height, the same for every row so only the rows in view need laying out.
const ROW_HEIGHT: f32 = 22.0;

/// The colours rows are drawn in, worked out once a frame.
struct RowColors {
    accent: egui::Color32,
    highlight: egui::Color32,
    on_highlight: egui::Color32,
    hover: egui::Color32,
    text: egui::Color32,
    dim: egui::Color32,
}

impl RowColors {
    fn new(t: &Tokens, visuals: &egui::Visuals) -> Self {
        Self {
            accent: t.accent,
            highlight: t.accent_dark,
            on_highlight: highlight_text(t),
            hover: visuals.widgets.hovered.weak_bg_fill,
            text: t.text,
            dim: t.text_dim,
        }
    }
}

#[derive(Clone, Copy)]
enum RowAction {
    Highlight,
    Move(isize),
    Insert,
    Favorite,
    Hide,
}

/// One list row: a star that marks a favorite by pointer, then the plugin's name and details. The row itself is
/// focusable only when it is the list's Tab stop; keys act on the row that has focus.
fn row_ui(ui: &mut Ui, c: &RowColors, row: &Row, is_stop: bool, highlighted: bool, take_focus: bool) -> Option<RowAction> {
    let mut action = None;
    let height = ROW_HEIGHT;
    ui.horizontal(|ui| {
        // The star is a pointer convenience: F does the same from the keyboard, and the row's name says the mark.
        let (star_rect, star) = ui.allocate_exact_size(vec2(height, height), Sense::CLICK);
        let star_label = crate::localized_format!("Favorite {plugin}", plugin = row.name);
        star.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, row.favorite, &star_label));
        let star_color = if row.favorite { c.accent } else { c.dim };
        ui.painter().text(star_rect.center(), egui::Align2::CENTER_CENTER, if row.favorite { "★" } else { "☆" }, regular(14.0), star_color);
        if star.clicked() {
            action = Some(RowAction::Favorite);
        }

        let width = ui.available_width().max(120.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        // Rows also drag out onto a slot or a track; only the Tab stop takes keyboard focus.
        let sense = if is_stop { Sense::click_and_drag() } else { Sense::CLICK | Sense::DRAG };
        let resp = ui.interact(rect, row_id(&row.id), sense);
        resp.dnd_set_drag_payload(PluginDrag { plugin: row.id.clone(), name: row.name.clone(), instrument: row.kind == "instrument" });
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::ListBoxOption, true, &row.spoken));
        // A list option is selected or not; egui's `WidgetInfo::selected` would say toggled instead.
        ui.ctx().accesskit_node_builder(resp.id, |node| {
            node.clear_toggled();
            node.set_selected(highlighted);
        });
        if take_focus {
            resp.request_focus();
        }
        // However focus arrived (arrow keys, Tab, a click), the row it is on is brought into view.
        if take_focus || resp.gained_focus() {
            resp.scroll_to_me(None);
        }
        if highlighted {
            ui.painter().rect_filled(rect, 2.0, c.highlight);
        } else if resp.hovered() {
            ui.painter().rect_filled(rect, 2.0, c.hover);
        }
        if resp.has_focus() {
            let ring = if highlighted { c.on_highlight } else { c.accent };
            ui.painter().rect_stroke(rect.shrink(1.0), 2.0, egui::Stroke::new(1.5, ring), egui::StrokeKind::Inside);
        }
        let text = if highlighted { c.on_highlight } else { c.text };
        let dim = if highlighted { c.on_highlight } else { c.dim };
        let y = rect.center().y;
        let name = ui.painter().text(egui::pos2(rect.min.x + 6.0, y), egui::Align2::LEFT_CENTER, &row.name, regular(12.0), text);
        ui.painter().text(egui::pos2(name.max.x + 12.0, y), egui::Align2::LEFT_CENTER, &row.details, regular(11.0), dim);

        if resp.double_clicked() {
            action = Some(RowAction::Insert);
        } else if resp.has_focus() {
            let keys = ui.input(|i| {
                (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::ArrowUp), i.key_pressed(Key::Enter), i.key_pressed(Key::F), i.key_pressed(Key::H))
            });
            action = match keys {
                (true, ..) => Some(RowAction::Move(1)),
                (_, true, ..) => Some(RowAction::Move(-1)),
                (_, _, true, ..) => Some(RowAction::Insert),
                (_, _, _, true, _) => Some(RowAction::Favorite),
                (.., true) => Some(RowAction::Hide),
                _ => action,
            };
        }
        if action.is_none() && resp.clicked() {
            action = Some(RowAction::Highlight);
        }
        resp.context_menu(|ui| {
            if ui.button(crate::localization::text("Insert on Selected Track")).clicked() {
                action = Some(RowAction::Insert);
            }
            let fav = if row.favorite { "Remove from Favorites" } else { "Add to Favorites" };
            if ui.button(crate::localization::text(fav)).clicked() {
                action = Some(RowAction::Favorite);
            }
            let hide = if row.hidden { "Show Plugin" } else { "Hide Plugin" };
            if ui.button(crate::localization::text(hide)).clicked() {
                action = Some(RowAction::Hide);
            }
        });
    });
    action
}

#[cfg(test)]
mod tests {
    use super::Filters;
    use serde_json::json;

    #[test]
    fn highlighted_rows_keep_readable_text_in_both_themes() {
        for dark in [true, false] {
            let t = if dark { crate::theme::Tokens::DARK } else { crate::theme::Tokens::LIGHT };
            let text = super::highlight_text(&t);
            assert!(contrast(text, t.accent_dark) >= 4.5, "dark {dark}: {:.2}", contrast(text, t.accent_dark));
            // The focus ring on a plain row is the accent, a control colour: 3:1 against the window.
            assert!(contrast(t.accent, t.panel_bg2) >= 3.0, "dark {dark}: ring {:.2}", contrast(t.accent, t.panel_bg2));
        }
    }

    fn contrast(a: egui::Color32, b: egui::Color32) -> f32 {
        let l = |c: egui::Color32| {
            let lin = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
            };
            0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
        };
        let (x, y) = (l(a), l(b));
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    #[test]
    fn filters_become_list_parameters_and_empty_ones_are_left_out() {
        assert_eq!(Filters::default().params(), json!({}), "no filter lists everything");
        let f = Filters { search: "  reverb ".into(), format: Some("clap".into()), kind: Some("effect".into()), favorites: true, hidden: true };
        assert_eq!(f.params(), json!({"search": "reverb", "format": "clap", "kind": "effect", "favorites": true, "hidden": true}));
        let blank = Filters { search: "   ".into(), ..Filters::default() };
        assert_eq!(blank.params(), json!({}), "a blank search doesn't narrow the list");
    }
}
