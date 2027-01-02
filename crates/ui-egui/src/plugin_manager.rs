//! The Plugin Manager: looking after the plugins installed, not using them in a session. A toolbar switches formats
//! on and off, adds folders to the scan and runs scans (new files only, or everything); filter chips narrow the
//! table to new, failed or hidden plugins; and the table lists every plugin and every file a scan couldn't load,
//! sortable, with its status, a Hide tick and a scan of its own row.
//!
//! Everything here goes through `plugins.*` commands (`plugins.list`, `plugins.settings`, `plugins.set_format`,
//! `plugins.add_folder`, `plugins.remove_folder`, `plugins.scan`, `plugins.set_hidden`, `plugins.mark_seen`), so the
//! CLI and an agent can do the same. The list is read when the window opens and after a change, never every frame.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold, regular};
use egui::{Sense, Ui, vec2};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::Arc;

/// One table row: a plugin as `plugins.list` gave it, or a file a scan couldn't load.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    /// The plugin's id, or the failed file's path.
    id: String,
    name: String,
    vendor: String,
    format: String,
    category: String,
    version: String,
    /// `new`, `scanned`, `disabled` or `failed`.
    status: String,
    /// Why the file couldn't be loaded.
    reason: String,
    hidden: bool,
    /// The plugin's file, for a one-plugin scan; none for built-in plugins and Audio Units.
    path: Option<String>,
    /// Lower-cased name, maker and category, for the search.
    haystack: String,
}

impl Row {
    fn from_value(v: &Value) -> Option<Self> {
        let s = |k: &str| v[k].as_str().unwrap_or_default().to_string();
        let id = v["id"].as_str()?.to_string();
        let (name, vendor, category) = (s("name"), s("vendor"), s("category"));
        let haystack = format!("{name}\n{vendor}\n{}", category_label(&category)).to_lowercase();
        Some(Self {
            id,
            name,
            vendor,
            format: s("format"),
            category,
            version: s("version"),
            status: s("status"),
            reason: String::new(),
            hidden: v["hidden"] == true,
            path: v["path"].as_str().map(str::to_string),
            haystack,
        })
    }

    /// A file a scan couldn't load, named by its file name.
    fn failed(f: &Value) -> Self {
        let s = |k: &str| f[k].as_str().unwrap_or_default().to_string();
        let path = s("path");
        let name = std::path::Path::new(&path).file_name().map_or_else(|| path.clone(), |n| n.to_string_lossy().into_owned());
        let reason = s("reason");
        let haystack = format!("{name}\n{path}\n{reason}").to_lowercase();
        Self {
            id: path.clone(),
            name,
            vendor: String::new(),
            format: s("format"),
            category: String::new(),
            version: String::new(),
            status: "failed".into(),
            reason,
            hidden: false,
            path: Some(path),
            haystack,
        }
    }

    fn is_failed(&self) -> bool {
        self.status == "failed"
    }
}

/// A table column, for sorting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Column {
    #[default]
    Format,
    Maker,
    Name,
    Category,
    Version,
    Status,
}

impl Column {
    const ALL: [Self; 6] = [Self::Format, Self::Maker, Self::Name, Self::Category, Self::Version, Self::Status];

    fn label(self) -> &'static str {
        match self {
            Self::Format => "Format",
            Self::Maker => "Maker",
            Self::Name => "Name",
            Self::Category => "Category",
            Self::Version => "Version",
            Self::Status => "Status",
        }
    }

    /// The sort key; `new` is whether the row shows as new in this window (it stays so after it is marked seen).
    fn key(self, r: &Row, new: bool) -> String {
        match self {
            // Installed formats before the built-in plugins.
            Self::Format => match r.format.as_str() {
                "clap" => "0",
                "vst3" => "1",
                "au" => "2",
                _ => "3",
            }
            .to_string(),
            Self::Maker => r.vendor.to_lowercase(),
            Self::Name => r.name.to_lowercase(),
            Self::Category => category_label(&r.category).to_string(),
            Self::Version => version_key(&r.version),
            // New first, then failed, scanned and switched off: as the status column shows them.
            Self::Status => match r.status.as_str() {
                "failed" => "1",
                "disabled" => "3",
                _ if new => "0",
                _ => "2",
            }
            .to_string(),
        }
    }
}

/// A version as text that sorts in version order: each run of digits is padded to one width, so 9.1 comes before 10.2
/// and 1.9 before 1.10.
fn version_key(version: &str) -> String {
    const WIDTH: usize = 20;
    let mut key = String::with_capacity(version.len() + WIDTH);
    let mut digits = String::new();
    for c in version.trim().to_lowercase().chars().chain(std::iter::once(' ')) {
        if c.is_ascii_digit() {
            digits.push(c);
            continue;
        }
        if !digits.is_empty() {
            key.extend(std::iter::repeat_n('0', WIDTH.saturating_sub(digits.len())));
            key.push_str(&std::mem::take(&mut digits));
        }
        key.push(c);
    }
    key.pop();
    key
}

/// The filter chips over the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Show {
    #[default]
    All,
    New,
    Failed,
    Hidden,
}

impl Show {
    pub(crate) fn parse(name: &str) -> Option<Self> {
        match name {
            "all" => Some(Self::All),
            "new" => Some(Self::New),
            "failed" => Some(Self::Failed),
            "hidden" => Some(Self::Hidden),
            _ => None,
        }
    }
}

/// One format's switch and folders, as `plugins.settings` gave them.
#[derive(Debug, Clone, PartialEq)]
struct FormatSettings {
    format: String,
    on: bool,
    /// This build has the format's plugins (Audio Units only on macOS).
    available: bool,
    folders: Vec<String>,
}

/// How many times each host (CLAP, VST3) has replaced the list of its last scan.
type HostsPublished = (u64, u64);

fn hosts_published() -> HostsPublished {
    (soundcraft_clap_host::published_version(), soundcraft_vst3_host::published_version())
}

/// The window's state. Not saved.
#[derive(Debug, Clone, Default)]
pub struct PluginManager {
    /// The search over the table.
    pub search: String,
    pub show: Show,
    pub sort: Column,
    pub descending: bool,
    /// Plugins, then the files scans couldn't load.
    rows: Arc<Vec<Row>>,
    formats: Arc<Vec<FormatSettings>>,
    /// Plugins this window has listed as new since it opened (at the opening read, or found new by a later one): they
    /// keep the marker while it stays open, though they are marked seen.
    new_here: BTreeSet<String>,
    stale: bool,
    /// Mark the new plugins seen after the next read.
    opening: bool,
    /// Put the keyboard in the search field when the window is next drawn.
    focus_search: bool,
    /// Opened on request while docked behind another tab: the dock brings it to the front once.
    pub(crate) reveal: bool,
    saved: bool,
    /// A folder typed in, where the app has no folder picker.
    folder: String,
    /// The last result or warning, shown in the window's live region.
    pub note: String,
    /// The progress the live region said last. The count that moves is drawn in its place.
    scan_progress_said: String,
    /// The background scan was started here, so its result is said here.
    asked_scan: bool,
    /// Drawn since the last frame began. Closed, or behind another tab, its live region says nothing.
    drawn: bool,
    reads: u64,
    /// The search the live region last gave a count for.
    announced: Option<(Show, String)>,
    /// The engine's count of catalog changes when the list was last read: when it moves, a command from elsewhere
    /// (an agent, a script) changed something, and the list is read again.
    changes_read: u64,
    /// What the CLAP and VST3 hosts had published ([`soundcraft_clap_host::published_version`]) when the list was last
    /// read: when it moves, a scan run elsewhere (the insert menus' background scan, a script's rescan) published
    /// again, and the list is read again, though no `plugins.*` command was involved.
    hosts_read: HostsPublished,
    /// The last read was started by a change from elsewhere, or by this window's own action: the live region says how
    /// many rows match now.
    recount: bool,
    /// The recount follows this window's own action, whose result stays in the live region beside the count.
    acted: bool,
    /// The last read gave warnings: a recount keeps them in the live region beside the count.
    read_warned: bool,
    /// The control that had the keyboard last frame, to scroll a newly focused one into view.
    last_focus: Option<egui::Id>,
    /// The read roots the last read ran under (`None` with no roots in force), which decide whether the settings file
    /// was in reach: the first frame under other roots (leaving them, entering them, or another set) reads again, so
    /// the window shows what the caller in force may see and doesn't keep what another was shown.
    read_roots: Option<Vec<std::path::PathBuf>>,
}

impl PluginManager {
    /// The window was opened: read everything afresh.
    pub fn opened(&mut self) {
        self.reopened();
        self.come_forward();
    }

    /// Asked for while it is open already: to the front, with the keyboard in the search. What it shows stays.
    pub(crate) fn come_forward(&mut self) {
        self.focus_search = true;
        self.reveal = true;
    }

    /// The window was put back by docking: read everything afresh, as an opening does (the new markers start again
    /// and the new plugins are marked seen), but leave the keyboard where it is.
    pub fn reopened(&mut self) {
        self.stale = true;
        self.opening = true;
        self.new_here.clear();
        // What the live region said last time (a count, a result) may no longer hold: the rows can have changed while
        // the window was closed. The first frame starts afresh, as a first opening does.
        self.note.clear();
        self.announced = None;
        (self.recount, self.acted) = (false, false);
    }

    /// Whether a scan's start and result are said here: the window (`open`, and drawn last frame) started it, or no
    /// Plugin Browser is on screen to say them (`browser`).
    pub(crate) fn takes_scan(&mut self, open: bool, browser: bool) -> bool {
        std::mem::take(&mut self.drawn) && open && (self.asked_scan || !browser)
    }

    pub(crate) fn scan_ended(&mut self) {
        self.asked_scan = false;
        self.stale = true;
        if self.note == self.scan_progress_said {
            self.note.clear();
        }
    }

    pub(crate) fn say_scan_progress(&mut self, progress: String) {
        self.note = progress;
        self.scan_progress_said.clone_from(&self.note);
    }

    /// The rows change under the same search: the read that follows says how many match beside the result.
    pub(crate) fn say_scan_result(&mut self, result: String) {
        self.note = result;
        (self.recount, self.acted) = (true, true);
    }

    /// How many times the window has read `plugins.list`.
    pub fn lists_read(&self) -> u64 {
        self.reads
    }
}

/// Whether the CLAP and VST3 hosts can scan here: not in the web build, where they are stubs.
const SCAN_AVAILABLE: bool = !cfg!(target_arch = "wasm32");
pub(crate) const SCAN_UNAVAILABLE: &str = "Scanning for CLAP and VST3 plugins isn't available in this version of SoundCraft.";

/// The search field's id.
pub fn search_id() -> egui::Id {
    egui::Id::unique("soundcraft-plugin-manager-search")
}

pub(crate) fn format_label(format: &str) -> &'static str {
    match format {
        "builtin" => "Built-in",
        "clap" => "CLAP",
        "vst3" => "VST3",
        "au" => "Audio Unit",
        _ => "Other",
    }
}

pub(crate) fn category_label(category: &str) -> &'static str {
    match category {
        "eq" => "EQ",
        "dynamics" => "Dynamics",
        "pitch_shift" => "Pitch",
        "reverb" => "Reverb",
        "delay" => "Delay",
        "modulation" => "Modulation",
        "harmonic" => "Harmonic",
        "dither" => "Dither",
        "instrument" => "Instrument",
        "" => "",
        _ => "Other",
    }
}

/// A toggle chip: filled with the accent when on. Says whether it was clicked.
pub(crate) fn chip(ui: &mut Ui, t: &Tokens, label: &str, on: bool) -> bool {
    let text = if on { t.on_selection } else { t.text };
    let galley = ui.painter().layout_no_wrap(label.to_string(), regular(11.5), text);
    let (r, resp) = ui.allocate_exact_size(galley.size() + vec2(18.0, 10.0), Sense::click());
    let fill = if on {
        t.accent
    } else if resp.hovered() {
        t.button_hi
    } else {
        t.panel_bg2
    };
    let edge = if on { t.accent } else { t.border };
    ui.painter().rect(r, r.height() / 2.0, fill, egui::Stroke::new(1.0, edge), egui::StrokeKind::Inside);
    if resp.has_focus() {
        ui.painter().rect_stroke(r.expand(2.0), r.height() / 2.0 + 2.0, egui::Stroke::new(1.5, t.accent), egui::StrokeKind::Outside);
    }
    ui.painter().galley(r.center() - galley.size() / 2.0, galley, text);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, label));
    resp.clicked()
}

/// A labelled group in the toolbar: a small heading over its controls, on a raised panel.
fn group<R>(ui: &mut Ui, t: &Tokens, title: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    egui::Frame::NONE
        .fill(t.panel_bg2)
        .stroke(egui::Stroke::new(1.0, t.border))
        .corner_radius(6.0)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = vec2(6.0, 5.0);
                ui.caption(egui::RichText::new(crate::localization::text(title).to_uppercase()).font(bold(10.5)).color(t.text_dim));
                ui.horizontal(add).inner
            })
            .inner
        })
        .inner
}

/// Run a command and put any warning the engine queued meanwhile in the status line and the window.
fn run_noted(app: &mut SoundApp, id: &str, params: Value) -> Result<Value, String> {
    let before = app.engine.messages_total();
    let r = app.run_quietly(id, params);
    let warnings: Vec<String> = app.engine.messages_since(before).to_vec();
    if let Some(last) = warnings.last() {
        app.ui.status.clone_from(last);
        // Added to the note, so the read that follows an action keeps that action's result.
        let note = &mut app.plugin_manager.note;
        for w in &warnings {
            if !note.contains(w.as_str()) {
                if !note.is_empty() {
                    note.push(' ');
                }
                note.push_str(w);
            }
        }
    }
    if let Err(e) = &r {
        app.plugin_manager.note = crate::localization::error_text(e);
    }
    r
}

/// The live region's word on a search: how many match, or none.
pub(crate) fn match_count(n: usize) -> String {
    if n == 0 { crate::localization::text("No plugins match.").to_string() } else { crate::localized_format!("{count} match", count = n) }
}

/// Read the list and the settings when something changed.
fn refresh(app: &mut SoundApp) {
    let hosts = hosts_published();
    if app.engine.plugin_changes() != app.plugin_manager.changes_read || (app.plugin_manager.reads > 0 && hosts != app.plugin_manager.hosts_read) {
        app.plugin_manager.recount |= !app.plugin_manager.stale;
        app.plugin_manager.stale = true;
    }
    // Read under other read roots than now (an agent's, another agent's, or none): the marks and settings it found may
    // not be the ones in reach.
    let roots = soundcraft_engine::file_access::current();
    let same_roots = match (&app.plugin_manager.read_roots, &roots) {
        (None, None) => true,
        (Some(was), Some(now)) => now.read_folders().eq(was.iter().map(std::path::PathBuf::as_path)),
        _ => false,
    };
    if !same_roots {
        app.plugin_manager.stale = true;
    }
    // Read at least once: a window restored from the saved layout was never opened.
    let first_read = app.plugin_manager.reads == 0;
    if !app.plugin_manager.stale && !first_read {
        return;
    }
    app.plugin_manager.stale = false;
    // Taken before the read, so a scan that publishes meanwhile is read again next frame.
    app.plugin_manager.hosts_read = hosts;
    app.plugin_manager.read_roots = roots.map(|r| r.read_folders().map(std::path::Path::to_path_buf).collect());
    app.plugin_manager.reads += 1;
    let messages_before = app.engine.messages_total();
    if let Ok(v) = run_noted(app, "plugins.list", json!({"all": true})) {
        let m = &mut app.plugin_manager;
        let mut rows: Vec<Row> = v["plugins"].as_array().map(|a| a.iter().filter_map(Row::from_value).collect()).unwrap_or_default();
        rows.extend(v["failures"].as_array().into_iter().flatten().map(Row::failed));
        m.rows = Arc::new(rows);
        m.saved = v["saved"] == true;
    }
    if let Ok(v) = run_noted(app, "plugins.settings", json!({})) {
        let strings = |v: &Value| v.as_array().map(|a| a.iter().filter_map(Value::as_str).map(str::to_string).collect()).unwrap_or_default();
        app.plugin_manager.formats = Arc::new(
            v["formats"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|f| FormatSettings {
                            format: f["format"].as_str().unwrap_or_default().to_string(),
                            on: f["on"] == true,
                            available: f["available"] != false,
                            folders: strings(&f["folders"]),
                        })
                        .collect()
                })
                .unwrap_or_default(),
        );
    }
    let m = &mut app.plugin_manager;
    m.new_here.extend(m.rows.iter().filter(|r| r.status == "new").map(|r| r.id.clone()));
    // A window restored with the layout was never opened, but its first read shows the new plugins as an opening does.
    if (std::mem::take(&mut m.opening) || first_read) && !m.new_here.is_empty() {
        // Shown once: the marker stays while the window is open and is gone next time.
        let ids: Vec<String> = m.new_here.iter().cloned().collect();
        let _ = run_noted(app, "plugins.mark_seen", json!({"plugins": ids}));
    }
    app.plugin_manager.read_warned = app.engine.messages_total() != messages_before;
    // Counted after this read's own changes (marking plugins seen), so they don't start another read.
    app.plugin_manager.changes_read = app.engine.plugin_changes();
}

/// The window's contents.
pub(crate) fn show(app: &mut SoundApp, ui: &mut Ui) {
    // Narrower than its toolbar and columns (docked at the side), the window scrolls sideways rather than clip them.
    egui::ScrollArea::horizontal().id_salt("soundcraft-plugin-manager-across").auto_shrink([false, false]).show(ui, |ui| {
        ui.set_min_width(MIN_WIDTH);
        let mark = ui.ctx().pass_mark();
        egui::Frame::NONE.inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| body(app, ui));
        // A control the keyboard just reached (a toolbar button, a row's box) is scrolled into view sideways. Done
        // here, outside the table: the table's own scroll area takes every scroll request made inside it. Only a
        // control this window drew: focus moving to another panel leaves this one where it is.
        let focus = ui.ctx().memory(|m| m.focused());
        if focus != app.plugin_manager.last_focus {
            app.plugin_manager.last_focus = focus;
            let here = focus.filter(|id| ui.ctx().pass_records_since(&mark).widgets().iter().any(|w| w.id == *id));
            if let Some(rect) = here.and_then(|id| ui.ctx().read_response(id)).map(|r| r.rect) {
                ui.scroll_to_rect(rect, None);
            }
        }
    });
}

/// What the window asked for this frame, done once it is drawn.
enum Ask {
    Format(String, bool),
    AddFolder(String, String),
    PickFolder(String),
    RemoveFolder(String, String),
    Scan(Value),
    Hide(String, bool),
    Sort(Column),
}

fn body(app: &mut SoundApp, ui: &mut Ui) {
    app.plugin_manager.drawn = true;
    refresh(app);
    let scan = app.plugin_browser.scan.clone();
    let t = Tokens::current();
    let mut asks: Vec<Ask> = Vec::new();
    ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
    toolbar(app, ui, &t, &mut asks);

    // Search, the filter chips and the count.
    let rows = Arc::clone(&app.plugin_manager.rows);
    let new_here = app.plugin_manager.new_here.clone();
    let is_new = |r: &Row| new_here.contains(&r.id) && r.status != "disabled";
    let count = |f: &dyn Fn(&Row) -> bool| rows.iter().filter(|r| f(r)).count();
    let (new_n, failed_n, hidden_n) = (count(&is_new), count(&Row::is_failed), count(&|r: &Row| r.hidden));
    let needle = app.plugin_manager.search.trim().to_lowercase();
    let show = app.plugin_manager.show;
    let mut shown: Vec<&Row> = rows
        .iter()
        .filter(|r| match show {
            Show::All => true,
            Show::New => is_new(r),
            Show::Failed => r.is_failed(),
            Show::Hidden => r.hidden,
        })
        // The category as shown in the interface language too, which can change while the window is open.
        .filter(|r| {
            needle.is_empty()
                || r.haystack.contains(&needle)
                || crate::localization::text(category_label(&r.category)).to_lowercase().contains(&needle)
        })
        .collect();
    let (sort, descending) = (app.plugin_manager.sort, app.plugin_manager.descending);
    shown.sort_by_cached_key(|r| (sort.key(r, is_new(r)), r.name.to_lowercase(), r.id.clone()));
    if descending {
        shown.reverse();
    }
    let asked = Some((show, needle));
    if std::mem::take(&mut app.plugin_manager.recount) && asked == app.plugin_manager.announced {
        // An agent or script changed the catalog: the rows may have changed under the same search.
        // A warning the read gave (a settings file moved aside) stays, ahead of the count.
        // So does the result of this window's own action (a plugin hidden, a scan's count).
        // A running scan's progress stays: the rows that came in so far are counted when it ends.
        let count = match_count(shown.len());
        let m = &mut app.plugin_manager;
        let scanning = scan.running && m.note == m.scan_progress_said;
        let keep = std::mem::take(&mut m.read_warned) | std::mem::take(&mut m.acted);
        if !scanning {
            m.note = if keep && !m.note.is_empty() { format!("{} {count}", m.note) } else { count };
        }
    }
    if asked != app.plugin_manager.announced {
        // The table changes away from the control that has the keyboard (the search, a chip): say how many match.
        // Not on the first frame, which keeps what opening the window said.
        // What this window's own action just said (a scan's count) stays ahead of it.
        let count = match_count(shown.len());
        let m = &mut app.plugin_manager;
        let keep = std::mem::take(&mut m.acted);
        if m.announced.is_some() {
            m.note = if keep && !m.note.is_empty() { format!("{} {count}", m.note) } else { count };
        }
        m.announced = asked;
    }
    ui.horizontal(|ui| {
        let field = egui::TextEdit::singleline(&mut app.plugin_manager.search)
            .id(search_id())
            .hint_text(crate::localization::text("Search name, maker or category"))
            .desired_width((ui.available_width() - 420.0).max(140.0));
        let search = crate::widgets::named_text_field(ui.add(field), crate::localization::text("Search installed plugins"));
        if std::mem::take(&mut app.plugin_manager.focus_search) {
            search.request_focus();
        }
        ui.spacing_mut().item_spacing.x = 5.0;
        let chips = [
            (Show::All, crate::localization::text("All").to_string()),
            (Show::New, crate::localized_format!("New {count}", count = new_n)),
            (Show::Failed, crate::localized_format!("Failed {count}", count = failed_n)),
            (Show::Hidden, crate::localized_format!("Hidden {count}", count = hidden_n)),
        ];
        for (which, label) in chips {
            if chip(ui, &t, &label, show == which) {
                app.plugin_manager.show = which;
            }
        }
        let count = crate::localized_format!("{shown} of {total} plugins", shown = shown.len(), total = rows.len());
        ui.caption(egui::RichText::new(count).color(t.text_dim).font(regular(11.5)));
    });

    // The live region: results and warnings are read out when they change.
    // A running scan's count is drawn over it, in a label of its own, so it isn't read out at every file.
    let m = &app.plugin_manager;
    let line = |text: String| egui::RichText::new(text).color(t.text_dim).font(regular(11.0));
    let note = ui.add(crate::controls::report_text(line(if scan.running { String::new() } else { m.note.clone() })));
    ui.ctx().accesskit_node_builder(note.id, |node| {
        node.set_value(m.note.as_str());
        node.set_live(egui::accesskit::Live::Polite);
    });
    if scan.running {
        let progress = crate::mix_window::scanning_text(scan.done, scan.total);
        let drawn = if m.note.is_empty() || m.note == m.scan_progress_said { progress } else { format!("{progress} · {}", m.note) };
        let row = egui::Rect::from_min_size(note.rect.min, vec2(ui.available_width(), note.rect.height()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| ui.add(crate::controls::report_text(line(drawn))));
    }
    if !app.plugin_manager.saved {
        ui.caption(
            egui::RichText::new(crate::localization::text("Plugin settings are kept for this run only.")).color(t.text_dim).font(regular(11.0)),
        );
    }

    let height = ui.available_height() - 30.0;
    table(ui, &t, &TableView { shown: &shown, new_here: &new_here, sort, descending }, height, &mut asks);

    for ask in asks {
        act(app, ask);
    }
}

/// Formats, extra folders and scanning, each in its own group.
fn toolbar(app: &mut SoundApp, ui: &mut Ui, t: &Tokens, asks: &mut Vec<Ask>) {
    let formats = Arc::clone(&app.plugin_manager.formats);
    ui.horizontal_top(|ui| {
        group(ui, t, "Formats", |ui| {
            for f in formats.iter().filter(|f| f.available) {
                // Filled when on, outlined when off; the switch's state is also given to screen readers.
                if chip(ui, t, crate::localization::text(format_label(&f.format)), f.on) {
                    asks.push(Ask::Format(f.format.clone(), !f.on));
                }
            }
        });
        let scan_width = 230.0;
        ui.allocate_ui(vec2((ui.available_width() - scan_width).max(220.0), 70.0), |ui| {
            group(ui, t, "Extra folders", |ui| {
                ui.set_width(ui.available_width());
                let extra: Vec<(&str, &String)> = formats.iter().flat_map(|f| f.folders.iter().map(move |p| (f.format.as_str(), p))).collect();
                if extra.is_empty() {
                    ui.caption(egui::RichText::new(crate::localization::text("Only the standard folders")).color(t.text_dim).font(regular(11.5)));
                }
                for (format, path) in extra {
                    let folder = format!("{} · {path}", crate::localization::text(format_label(format)));
                    let resp =
                        ui.add(crate::controls::Action::new(egui::RichText::new(format!("{folder}  ×")).font(regular(11.0)).color(t.text)).small());
                    // Named from its visible label, then what pressing it does.
                    let name = crate::localized_format!("{folder}, remove", folder = folder);
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                    if resp.on_hover_text(crate::localized_format!("Remove {path}", path = path)).clicked() {
                        asks.push(Ask::RemoveFolder(format.to_string(), path.clone()));
                    }
                }
                let mut choose = None;
                crate::widgets::menu_with_a_field(ui, crate::localization::text("Add folder…"), |ui| {
                    if app.services.pick_folder.is_some() {
                        for f in ["clap", "vst3"] {
                            let label = crate::localized_format!("{format} folder…", format = crate::localization::text(format_label(f)));
                            if ui.action(label).clicked() {
                                choose = Some(f);
                                ui.close();
                            }
                        }
                    } else {
                        let m = &mut app.plugin_manager;
                        let field =
                            crate::controls::Input::new(&mut m.folder).hint_text(crate::localization::text("Folder to scan")).desired_width(260.0);
                        let field = crate::widgets::named_text_field(ui.add(field), crate::localization::text("Folder to scan"));
                        crate::widgets::menu_field_has_keys(&field);
                        ui.horizontal(|ui| {
                            for f in ["clap", "vst3"] {
                                let label = crate::localized_format!("Add for {format}", format = crate::localization::text(format_label(f)));
                                if ui.add_enabled(!m.folder.trim().is_empty(), crate::controls::Action::new(label)).clicked() {
                                    asks.push(Ask::AddFolder(f.to_string(), m.folder.trim().to_string()));
                                    ui.close();
                                }
                            }
                        });
                    }
                });
                // Asked for outside the menu, which is closed by the time the folder chooser opens.
                for f in ["clap", "vst3"] {
                    let key = egui::Id::unique(("plugins.add_folder", f));
                    if crate::panels::plugin_native::file_dialog_due(app, ui.ctx(), key, choose == Some(f)) {
                        asks.push(Ask::PickFolder(f.to_string()));
                    }
                }
            });
        });
        group(ui, t, "Scan", |ui| {
            if !SCAN_AVAILABLE {
                ui.caption(egui::RichText::new(crate::localization::text(SCAN_UNAVAILABLE)).color(t.text_dim).font(regular(11.0)));
                return;
            }
            let primary =
                crate::controls::Action::new(egui::RichText::new(crate::localization::text("Scan for new")).font(bold(12.0)).color(t.on_selection))
                    .fill(t.accent);
            if ui.add(primary).on_hover_text(crate::localization::text("Read only plugin files that are new or changed")).clicked() {
                asks.push(Ask::Scan(json!({"mode": "new"})));
            }
            if ui.action(crate::localization::text("Rescan all")).on_hover_text(crate::localization::text("Read every plugin file again")).clicked() {
                asks.push(Ask::Scan(json!({"mode": "all"})));
            }
        });
    });
}

struct TableView<'a> {
    shown: &'a [&'a Row],
    new_here: &'a BTreeSet<String>,
    sort: Column,
    descending: bool,
}

/// A row control the keyboard reached is scrolled into view up or down in the table (sideways is done for the whole
/// window, in `show`).
fn into_view(resp: &egui::Response) {
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
}

/// The toolbar's groups and the table's columns at their narrowest, with spacing and margins.
const MIN_WIDTH: f32 = 880.0;

/// The sortable table: a header of sort buttons, then one row per plugin or failed file, only the rows in view
/// built.
fn table(ui: &mut Ui, t: &Tokens, view: &TableView<'_>, height: f32, asks: &mut Vec<Ask>) {
    let TableView { shown, new_here, sort, descending } = *view;
    let builder = egui_extras::TableBuilder::new(ui)
        .id_salt("soundcraft-plugin-manager-table")
        .striped(true)
        .auto_shrink([false, false])
        .max_scroll_height(height.max(80.0))
        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
        .column(egui_extras::Column::exact(70.0))
        .column(egui_extras::Column::initial(130.0).resizable(true).clip(true))
        .column(egui_extras::Column::remainder().at_least(150.0).clip(true))
        .column(egui_extras::Column::exact(90.0))
        .column(egui_extras::Column::exact(70.0))
        .column(egui_extras::Column::initial(170.0).resizable(true).clip(true))
        .column(egui_extras::Column::exact(40.0))
        .column(egui_extras::Column::exact(70.0));
    builder
        .header(26.0, |mut header| {
            for c in Column::ALL {
                header.col(|ui| {
                    let arrow = match (c == sort, descending) {
                        (true, false) => " ▲",
                        (true, true) => " ▼",
                        _ => "",
                    };
                    let label = format!("{}{arrow}", crate::localization::text(c.label()).to_uppercase());
                    // The frameless sort label starts at the same cell edge as the values below it.
                    ui.spacing_mut().button_padding.x = 0.;
                    let resp = ui.add(crate::controls::Action::new(egui::RichText::new(label).font(bold(10.5)).color(t.text_dim)).frame(false));
                    // Named from the column, as shown, then its order: pressing a header sorts by it.
                    let order = match (c == sort, descending) {
                        (true, false) => "sorted ascending",
                        (true, true) => "sorted descending",
                        (false, _) => "not sorted",
                    };
                    let spoken = crate::localized_format!(
                        "{column}, {order}",
                        column = crate::localization::text(c.label()),
                        order = crate::localization::text(order)
                    );
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &spoken));
                    if resp.clicked() {
                        asks.push(Ask::Sort(c));
                    }
                });
            }
            header.col(|ui| {
                ui.caption(egui::RichText::new(crate::localization::text("Hide").to_uppercase()).font(bold(10.5)).color(t.text_dim));
            });
            header.col(|_| {});
        })
        .body(|body| {
            body.rows(30.0, shown.len(), |mut row| {
                let r = shown[row.index()];
                let new = new_here.contains(&r.id) && r.status != "disabled";
                let text = |s: &str| egui::RichText::new(s).font(regular(12.0)).color(t.text);
                row.col(|ui| {
                    ui.caption(egui::RichText::new(crate::localization::text(format_label(&r.format))).font(bold(10.5)).color(t.text));
                });
                row.col(|ui| {
                    ui.add(crate::controls::report_text(text(&r.vendor)));
                });
                row.col(|ui| {
                    ui.add(crate::controls::report_text(egui::RichText::new(&r.name).font(bold(12.0)).color(t.text)))
                        .on_hover_text(r.path.as_deref().unwrap_or_default());
                    if new {
                        let badge = ui.caption(
                            egui::RichText::new(crate::localization::text("NEW")).font(bold(9.5)).color(t.text_dark).background_color(t.meter_green),
                        );
                        badge.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, crate::localization::text("new")));
                    }
                });
                row.col(|ui| {
                    ui.caption(text(crate::localization::text(category_label(&r.category))));
                });
                row.col(|ui| {
                    ui.add(crate::controls::report_text(text(&r.version)));
                });
                row.col(|ui| {
                    let (label, colour) = match r.status.as_str() {
                        // The label says it failed; the text keeps body contrast.
                        "failed" => (crate::localized_format!("Failed: {reason}", reason = r.reason), t.text),
                        "disabled" => (crate::localization::text("Format off").to_string(), t.text_dim),
                        _ if new => (crate::localization::text("New").to_string(), t.text),
                        _ => (crate::localization::text("Scanned").to_string(), t.text),
                    };
                    let shown = egui::RichText::new(&label).font(regular(12.0)).color(colour);
                    ui.add(crate::controls::report_text(shown).show_tooltip_when_elided(false)).on_hover_text(&label);
                });
                row.col(|ui| {
                    if r.is_failed() {
                        return;
                    }
                    let mut hidden = r.hidden;
                    let name = crate::localized_format!("Hide {plugin}", plugin = r.name);
                    // Keyed by the plugin, not the row: a reread that moves rows never gives focus to another plugin's box.
                    // The id is set whole (not salted with the cell's, which carries the row number).
                    let id = egui::Id::unique(("soundcraft-plugin-manager-hide", &r.id));
                    let resp = ui.scope_builder(egui::UiBuilder::new().scope_id(id), |ui| crate::widgets::checkbox(ui, &mut hidden, "")).inner;
                    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, hidden, &name));
                    into_view(&resp);
                    if resp.changed() {
                        asks.push(Ask::Hide(r.id.clone(), hidden));
                    }
                });
                row.col(|ui| {
                    if !SCAN_AVAILABLE || r.path.is_none() || r.status == "disabled" {
                        return;
                    }
                    let (label, params) = if r.is_failed() {
                        ("Retry", json!({"file": r.id}))
                    } else if new {
                        ("Scan", json!({"plugin": r.id}))
                    } else {
                        ("Rescan", json!({"plugin": r.id}))
                    };
                    let name = crate::localized_format!("{action} {plugin}", action = crate::localization::text(label), plugin = r.name);
                    let id = egui::Id::unique(("soundcraft-plugin-manager-scan", &r.id));
                    let resp = ui.scope_builder(egui::UiBuilder::new().scope_id(id), |ui| ui.compact_action(crate::localization::text(label))).inner;
                    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
                    into_view(&resp);
                    if resp.clicked() {
                        asks.push(Ask::Scan(params));
                    }
                });
            });
        });
}

fn act(app: &mut SoundApp, ask: Ask) {
    let m = &mut app.plugin_manager;
    if !matches!(ask, Ask::Sort(_) | Ask::PickFolder(_)) {
        m.note.clear();
    }
    let result = match ask {
        Ask::Sort(c) => {
            if m.sort == c {
                m.descending = !m.descending;
            } else {
                (m.sort, m.descending) = (c, false);
            }
            return;
        }
        Ask::PickFolder(format) => {
            let start = dirs_start(app);
            let picked = app.services.pick_folder.as_ref().and_then(|pick| pick(&start));
            match picked.map(|p| crate::dialogs::unicode(&p).map(str::to_string)) {
                Some(Ok(path)) => return act(app, Ask::AddFolder(format, path)),
                Some(Err(e)) => app.plugin_manager.note = e.to_string(),
                None => {}
            }
            return;
        }
        Ask::Format(format, on) => run_noted(app, "plugins.set_format", json!({"format": format, "on": on})).map(|v| {
            let state = if v["on"] == true { "on" } else { "off" };
            crate::localized_format!(
                "{format} switched {state}",
                format = crate::localization::text(format_label(&format)),
                state = crate::localization::text(state)
            )
        }),
        Ask::AddFolder(format, path) => run_noted(app, "plugins.add_folder", json!({"format": format, "path": path})).map(|_| {
            app.plugin_manager.folder.clear();
            crate::localized_format!("{path} added. Scan for new reads its plugins.", path = path)
        }),
        Ask::RemoveFolder(format, path) => run_noted(app, "plugins.remove_folder", json!({"format": format, "path": path}))
            .map(|_| crate::localized_format!("{path} removed", path = path)),
        Ask::Scan(_) if app.plugin_browser.scan.running => {
            // The one that runs is followed; its progress is said again.
            let now = &app.plugin_browser.scan;
            app.plugin_manager.say_scan_progress(crate::mix_window::scanning_text(now.done, now.total));
            return;
        }
        // On the hosts' own threads, so the window goes on; its result is said when it ends (`follow_scan`).
        Ask::Scan(mut params) if app.engine.plugin_scan_blocked().is_none() => {
            params["background"] = json!(true);
            app.plugin_manager.asked_scan = true;
            let before = app.engine.messages_total();
            if run_noted(app, "plugins.scan", params).is_err() {
                app.plugin_manager.asked_scan = false;
                app.ui.status.clone_from(&app.plugin_manager.note);
            } else {
                app.plugin_browser.scan_warnings = app.engine.messages_since(before).to_vec();
            }
            // Asking changes no row, so the list isn't read again for it.
            app.plugin_manager.changes_read = app.engine.plugin_changes();
            return;
        }
        // Where no scan can run beside the window, it runs here.
        Ask::Scan(params) => run_noted(app, "plugins.scan", params).map(|v| match v["reason"].as_str() {
            Some(why) => crate::localized_format!("Couldn't load the file: {reason}", reason = why),
            None => {
                let (n, failed) = (v["scanned"].as_u64().unwrap_or_default(), v["failures"].as_u64().unwrap_or_default());
                crate::localized_format!("Scan finished: {count} plugins, {failed} files couldn't be loaded", count = n, failed = failed)
            }
        }),
        Ask::Hide(plugin, hidden) => run_noted(app, "plugins.set_hidden", json!({"plugin": plugin, "value": hidden})).map(|v| {
            let name = app.plugin_manager.rows.iter().find(|r| r.id == plugin).map_or(plugin.clone(), |r| r.name.clone());
            if v["hidden"] == true {
                crate::localized_format!("{plugin} hidden", plugin = name)
            } else {
                crate::localized_format!("{plugin} shown", plugin = name)
            }
        }),
    };
    if let Ok(done) = result {
        // A warning the engine gave (an unsaved change) stays beside the result, in the window and the status line.
        let m = &mut app.plugin_manager;
        m.note = if m.note.is_empty() || m.note == done { done } else { format!("{done}. {}", m.note) };
        app.ui.status.clone_from(&app.plugin_manager.note);
    }
    // The rows may change under the same search: the next read says how many match.
    let m = &mut app.plugin_manager;
    (m.stale, m.recount, m.acted) = (true, true, true);
}

/// Where the folder picker starts: the last of the added folders as the settings list them, else the working folder.
fn dirs_start(app: &SoundApp) -> std::path::PathBuf {
    app.plugin_manager.formats.iter().flat_map(|f| f.folders.iter()).last().map_or_else(|| std::path::PathBuf::from("."), std::path::PathBuf::from)
}

#[cfg(test)]
mod tests {
    use super::{Column, Row};
    use serde_json::json;

    /// Versions sort by their numbers, not letter by letter.
    #[test]
    fn versions_sort_in_version_order() {
        let mut versions = ["10.2", "1.10", "9.1", "1.9", "1.9.1", "2"];
        versions.sort_by_key(|v| super::version_key(v));
        assert_eq!(versions, ["1.9", "1.9.1", "1.10", "2", "9.1", "10.2"]);
    }

    #[test]
    fn sortable_headings_line_up_with_the_plugins_below() {
        let row = Row::from_value(&json!({"id":"test", "vendor":"Studio", "name":"Delay", "status":"new"})).unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, true);
            })
            .with_size(egui::vec2(1000., 400.))
            .build_ui(|ui| {
                let view = super::TableView { shown: &[&row], new_here: &[row.id.clone()].into(), sort: Column::Format, descending: false };
                super::table(ui, &crate::theme::Tokens::current(), &view, 200., &mut Vec::new());
            });
        h.run_steps(3);
        let left = |name: &str| {
            h.output()
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == name => Some(t.pos.x),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {name}"))
        };
        for (header, value) in [("MAKER", "Studio"), ("NAME", "Delay")] {
            let (title, cell) = (left(header), left(value));
            assert!((title - cell).abs() < 0.5, "{header} starts at {title}, {value} at {cell}");
        }
    }

    /// While a scan runs, its count is drawn and not read out at every file, a second press starts no other scan, and
    /// what else the window says stays readable beside it. The table doesn't move when the scan ends.
    #[test]
    fn a_running_scan_shows_its_progress_and_isnt_started_twice() {
        use egui_kittest::kittest::{NodeT, Queryable};
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        // Drawn without the app's own frame, which would take the engine's word that nothing runs.
        app.plugin_browser.scan = soundcraft_engine::plugin_scan::PluginScanStatus { running: true, done: 3, total: 10, ..Default::default() };
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, true);
            })
            .with_size(egui::vec2(1000.0, 700.0))
            .build_ui_state(|ui, app: &mut crate::SoundApp| super::show(app, ui), app);
        h.run_steps(2);
        let progress = crate::mix_window::scanning_text(3, 10);
        let drawn = |h: &egui_kittest::Harness<'_, crate::SoundApp>, text: &str| {
            let is = |s: &egui::epaint::ClippedShape| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.job.text == text);
            h.output().shapes.iter().filter(|s| is(s)).count()
        };
        assert_eq!(drawn(&h, &progress), 1, "drawn, though the live region says nothing yet");
        assert!(!h.state().plugin_manager.note.contains(&progress));
        h.get_by_label("Rescan all").click();
        h.run_steps(2);
        assert_eq!(h.state().plugin_manager.note, progress, "said on asking");
        assert_eq!(drawn(&h, &progress), 1, "and still drawn once");
        let head = |h: &egui_kittest::Harness<'_, crate::SoundApp>| h.get_by_label_contains("sorted ascending").rect().top();
        let during = head(&h);
        h.state_mut().plugin_manager.search = "zzz".into();
        h.run_steps(2);
        let both = format!("{progress} · {}", super::match_count(0));
        assert_eq!(drawn(&h, &both), 1, "a search's answer goes beside it");
        // The live region's own text, and what lies in it, never holds the count that moves.
        let live = h.get_all_by(|n| n.live() == egui::accesskit::Live::Polite);
        let mut texts: Vec<String> = Vec::new();
        for n in live {
            let node = n.accesskit_node();
            texts.extend(std::iter::once(node).chain(node.children()).flat_map(|n| [n.label(), n.value()]).flatten().map(|s| s.to_string()));
        }
        assert!(texts.contains(&super::match_count(0)) && !texts.iter().any(|s| s.contains(&progress)), "{texts:?}");
        h.state_mut().plugin_browser.scan.running = false;
        h.run_steps(2);
        assert_eq!(head(&h), during, "the table doesn't move when the scan ends");
        assert_eq!(h.state_mut().engine.plugin_scan_status().finished, 0, "no other scan ran");
    }

    /// What a read under an agent's roots got isn't kept: the first frame outside them reads again, then stays idle.
    #[test]
    fn a_read_under_an_agents_roots_is_read_again_outside_them() {
        use soundcraft_engine::file_access::{AutomationRoots, confine};
        let dir = std::env::temp_dir().join(format!("sc-manager-scoped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let roots = AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        confine(Some(&roots), || super::refresh(&mut app));
        let agents = app.plugin_manager.reads;
        super::refresh(&mut app);
        assert!(app.plugin_manager.reads > agents, "read again outside the roots");
        let again = app.plugin_manager.reads;
        super::refresh(&mut app);
        assert_eq!(app.plugin_manager.reads, again, "then idle");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Entering an agent's roots, or moving to another agent's, reads again: a hidden mark read from the settings file
    /// outside the roots isn't shown under roots that leave the file out, and roots that reach it show it again.
    #[test]
    fn other_roots_read_the_list_again() {
        use soundcraft_engine::file_access::{AutomationRoots, confine};
        let base = std::env::temp_dir().join(format!("sc-manager-two-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (settings, elsewhere) = (base.join("settings"), base.join("agent"));
        std::fs::create_dir_all(&settings).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(settings.join(soundcraft_engine::plugin_catalog::PREFS_FILE), r#"{"hidden": ["compressor"]}"#).unwrap();
        let away = AutomationRoots::new(&[elsewhere.as_path()], &[elsewhere.as_path()]).unwrap().unwrap();
        let reaching = AutomationRoots::new(&[settings.as_path()], &[elsewhere.as_path()]).unwrap().unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.engine.set_settings_dir(&settings);
        let hidden = |app: &crate::SoundApp| app.plugin_manager.rows.iter().any(|r| r.id == "compressor" && r.hidden);
        super::refresh(&mut app);
        assert!(hidden(&app), "read outside any roots");
        confine(Some(&away), || super::refresh(&mut app));
        assert!(!hidden(&app), "roots that leave the settings file out don't show its marks");
        confine(Some(&reaching), || super::refresh(&mut app));
        assert!(hidden(&app), "another agent's roots that reach the file show them");
        let reads = app.plugin_manager.reads;
        confine(Some(&reaching), || super::refresh(&mut app));
        assert_eq!(app.plugin_manager.reads, reads, "then idle under the same roots");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// One frame of the window on its own.
    fn frame(app: &mut crate::SoundApp, ctx: &egui::Context) {
        let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1400.0, 900.0))), ..Default::default() };
        ctx.run_ui(raw, |ui| super::show(app, ui)).textures_delta.clear();
    }

    /// The window open on the Hidden chip, with nothing hidden: the live region says no plugin matches.
    fn showing_no_hidden_plugins() -> (crate::SoundApp, egui::Context) {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        app.plugin_manager.opened();
        frame(&mut app, &ctx);
        app.plugin_manager.show = super::Show::Hidden;
        frame(&mut app, &ctx);
        assert_eq!(app.plugin_manager.note, super::match_count(0), "nothing hidden yet");
        (app, ctx)
    }

    /// Reopened after the rows changed while it was closed, the window doesn't keep saying what it said before.
    #[test]
    fn a_reopened_window_drops_what_it_said_before() {
        let (mut app, ctx) = showing_no_hidden_plugins();
        app.engine.execute("plugins.set_hidden", &json!({"plugin": "compressor", "value": true})).unwrap();
        app.plugin_manager.reopened();
        frame(&mut app, &ctx);
        assert_ne!(app.plugin_manager.note, super::match_count(0), "the old count is gone");
    }

    /// The window's own action says its result and how many rows match afterwards.
    #[test]
    fn the_windows_own_action_says_how_many_match() {
        let (mut app, ctx) = showing_no_hidden_plugins();
        super::act(&mut app, super::Ask::Hide("compressor".into(), true));
        frame(&mut app, &ctx);
        let note = app.plugin_manager.note.clone();
        assert!(note.contains(&super::match_count(1)), "the count: {note}");
        assert!(note.contains("hidden"), "beside the result: {note}");
    }

    /// A plugin this window still shows as new sorts with the new ones after a reread reports it scanned.
    #[test]
    fn the_status_sort_follows_the_status_shown() {
        let row = |name: &str| Row::from_value(&json!({"id": name, "name": name, "status": "scanned"})).expect("row");
        let (shown_new, scanned) = (row("Zeta"), row("Alpha"));
        assert!(Column::Status.key(&shown_new, true) < Column::Status.key(&scanned, false));
        let off = Row::from_value(&json!({"id": "x", "name": "x", "status": "disabled"})).expect("row");
        assert!(Column::Status.key(&scanned, false) < Column::Status.key(&off, true), "a switched-off format stays last");
    }

    /// Hovering a cut-off failed status shows the full error text in a single tooltip, never duplicated.
    #[test]
    fn a_cut_off_failed_status_shows_only_one_tooltip() {
        let reason = "plugin scanner timed out while loading the audio processor entry point from disk";
        let full = format!("Failed: {reason}");
        let row = Row::failed(&json!({"path": "/plugins/Broken.vst3", "format": "vst3", "reason": reason}));
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, true);
            })
            .with_step_dt(0.25)
            .with_size(egui::vec2(1000.0, 260.0))
            .build_ui(|ui| {
                let view = super::TableView { shown: &[&row], new_here: &Default::default(), sort: Column::Format, descending: false };
                super::table(ui, &crate::theme::Tokens::current(), &view, 200.0, &mut Vec::new());
            });
        h.run_steps(3);
        let (cell_rect, ink) = h
            .output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.job.text == full && t.galley.elided => {
                    Some((s.clip_rect, t.visual_bounding_rect().intersect(s.clip_rect)))
                }
                _ => None,
            })
            .expect("long failed status is elided in its table cell");
        h.hover_at(cell_rect.center());
        h.run_steps(5);
        let tooltip_count =
            h.output().shapes.iter().filter(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == full && !t.galley.elided)).count();
        assert_eq!(tooltip_count, 1, "elided failed status should paint its full text in exactly one tooltip");

        let start = egui::pos2(ink.left() + 1.0, ink.center().y);
        let end = egui::pos2((start.x + 32.0).min(ink.right()), start.y);
        h.hover_at(start);
        h.step();
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE };
        for event in [button(start, true), egui::Event::PointerMoved(end), button(end, false), egui::Event::Copy] {
            h.event(event);
            h.step();
        }
        let copied =
            h.output().platform_output.commands.iter().any(
                |c| matches!(c, egui::OutputCommand::CopyText(text) if !text.is_empty() && text.len() < full.len() && full.contains(text.as_str())),
            );
        assert!(copied, "the failed status copies the selected text");
    }

    #[test]
    fn plugin_manager_maker_name_and_version_can_be_selected_and_copied() {
        let row = Row::from_value(&json!({
            "id": "vst3:/plugins/Delay.vst3",
            "format": "vst3",
            "vendor": "Studio Labs",
            "name": "Tape Delay",
            "category": "delay",
            "version": "2.3.1",
            "path": "/plugins/Delay.vst3",
            "status": "scanned"
        }))
        .unwrap();
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, true);
            })
            .with_step_dt(0.25)
            .with_size(egui::vec2(1000.0, 260.0))
            .build_ui(|ui| {
                let view = super::TableView { shown: &[&row], new_here: &Default::default(), sort: Column::Format, descending: false };
                super::table(ui, &crate::theme::Tokens::current(), &view, 200.0, &mut Vec::new());
            });
        h.run_steps(3);

        let button =
            |pos, pressed| egui::Event::PointerButton { pos, pressed, button: egui::PointerButton::Primary, modifiers: egui::Modifiers::NONE };
        for expected in ["Studio Labs", "Tape Delay", "2.3.1"] {
            let ink = h
                .output()
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(t) if t.galley.text() == expected => Some(t.visual_bounding_rect().intersect(s.clip_rect)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing painted text {expected:?}"));
            let start = egui::pos2(ink.left() + 1.0, ink.center().y);
            let end = egui::pos2(ink.right() - 1.0, ink.center().y);
            h.hover_at(start);
            h.step();
            for event in [button(start, true), egui::Event::PointerMoved(end), button(end, false), egui::Event::Copy] {
                h.event(event);
                h.step();
            }
            let copied = h.output().platform_output.commands.iter().find_map(|c| match c {
                egui::OutputCommand::CopyText(text) => Some(text.as_str()),
                _ => None,
            });
            assert!(copied.is_some_and(|t| !t.is_empty() && expected.contains(t)), "{expected:?} should copy selected text, got {copied:?}");
        }

        // Hovering the plugin name still reveals its file path tooltip.
        let name_rect = h
            .output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if t.galley.text() == "Tape Delay" => Some(t.visual_bounding_rect()),
                _ => None,
            })
            .expect("plugin name painted");
        h.hover_at(name_rect.center());
        h.run_steps(5);
        assert!(
            h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == "/plugins/Delay.vst3")),
            "hovering the plugin name shows its path tooltip"
        );
    }
}
