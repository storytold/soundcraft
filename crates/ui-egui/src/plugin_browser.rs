//! The Plugin Browser: picking plugins and presets to use in the session. Three panes:
//!
//! - on the left, where to look: Favorites, Recent, the instruments, the effect categories and the makers, each with
//!   how many plugins it holds, then the hidden plugins;
//! - in the middle, a search over plugin names, makers, categories and preset names, and the list: a favorite star, a
//!   category swatch, the name, the maker and the format, with a preset the search matched as a line under its plugin;
//! - on the right, the selected plugin: its picture tile (a placeholder coloured by category), its details, Insert,
//!   a favorite button, and its presets, the user's own and the factory ones.
//!
//! The list comes from `plugins.list`; marks change through `plugins.set_favorite` / `plugins.set_hidden`; inserting
//! uses `mix.insert` / `mix.instrument`, and a preset is applied with `mix.insert_params`. Opened from an insert slot,
//! the browser inserts into that slot. The list is read when the window opens and after a mark, never every frame.
//!
//! Under the search, Scan looks for new and changed plugin files (`plugins.scan` in the background, so the window keeps
//! drawing) and Plugin Manager… opens that window; an empty list offers the scan too.
//!
//! Keyboard: the search field has focus when the window opens. Down moves into the list (or to the scan an empty list
//! offers); Up and Down move the selection, Enter inserts it, F marks a favorite, H hides, and Escape returns to the
//! search. Results and engine warnings go to a live region.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::plugin_manager::{category_label, format_label};
use crate::theme::{Tokens, bold, regular};
use egui::{Color32, Key, Rect, Sense, Ui, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::plugin_scan::{PluginScanResult, PluginScanStatus, ScanBlocked, ScanMode};
use std::collections::BTreeMap;
use std::sync::Arc;

/// Where the list looks: the left pane's choice.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum Side {
    /// Every plugin that isn't hidden.
    All,
    Favorites,
    Recent,
    /// Every instrument; they share one category.
    #[default]
    Instruments,
    /// One effect category, by catalog id.
    Effects(String),
    Maker(String),
    Hidden,
}

/// One plugin as `plugins.list` gave it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Plugin {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) vendor: String,
    pub(crate) format: String,
    kind: String,
    pub(crate) category: String,
    pub(crate) favorite: bool,
    pub(crate) hidden: bool,
    /// Lower-cased name, maker and category, for the search.
    pub(crate) haystack: String,
    /// The picture kept for it (`plugins.set_thumbnail`), drawn on its tile.
    pub(crate) thumbnail: Option<std::path::PathBuf>,
}

impl Plugin {
    /// Whether a lower-cased search matches: name, maker or category, the category as shown in the interface language
    /// too (which can change while the window is open).
    pub(crate) fn matches(&self, needle: &str) -> bool {
        self.haystack.contains(needle) || crate::localization::text(category_label(&self.category)).to_lowercase().contains(needle)
    }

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
            kind: s("kind"),
            category,
            favorite: v["favorite"] == true,
            hidden: v["hidden"] == true,
            haystack,
            thumbnail: v["thumbnail"].as_str().map(std::path::PathBuf::from),
        })
    }

    pub(crate) fn instrument(&self) -> bool {
        self.kind == "instrument"
    }

    /// The details line: maker, format and category.
    pub(crate) fn details(&self) -> String {
        crate::localized_format!(
            "{vendor} · {format} · {category}",
            vendor = self.vendor,
            format = crate::localization::text(format_label(&self.format)),
            category = crate::localization::text(category_label(&self.category))
        )
    }
}

/// A line of the middle list: a plugin, or one of its presets the search matched.
#[derive(Debug, Clone, PartialEq)]
struct Line {
    /// Index into the plugins read.
    plugin: usize,
    preset: Option<String>,
}

/// A request to put the keyboard in a panel's search field. The plugin panels can be docked in the Edit and the Mix
/// window at once, and egui keeps focus per window, so a request made in one window waits for that window; one made
/// on opening goes to whichever window draws the panel first.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct SearchFocus(Option<Option<egui::ViewportId>>);

impl SearchFocus {
    /// For the first window that draws the panel.
    pub(crate) fn anywhere(&mut self) {
        self.0 = Some(None);
    }

    /// For the window drawing now.
    pub(crate) fn here(&mut self, ctx: &egui::Context) {
        self.0 = Some(Some(ctx.viewport_id()));
    }

    /// Whether the window drawing now should take the request; taking it clears it.
    pub(crate) fn take(&mut self, ctx: &egui::Context) -> bool {
        let ours = match self.0 {
            Some(None) => true,
            Some(Some(v)) => v == ctx.viewport_id(),
            None => false,
        };
        if ours {
            self.0 = None;
        }
        ours
    }
}

/// The window's state. Not saved.
#[derive(Debug, Clone, Default)]
pub struct PluginBrowser {
    pub side: Side,
    pub search: String,
    /// Every plugin listed, hidden ones too.
    pub(crate) plugins: Arc<Vec<Plugin>>,
    /// Plugin ids inserted lately, newest first.
    pub(crate) recent: Arc<Vec<String>>,
    /// The user's presets per plugin id, by name.
    pub(crate) presets: Arc<BTreeMap<String, Vec<String>>>,
    pub(crate) stale: bool,
    /// Whether every mark shown is in the user's settings file.
    saved: bool,
    reads: u64,
    /// The selected plugin's id: what the right pane shows and Enter inserts.
    pub selected: Option<String>,
    /// The selected line's preset, when it is one.
    selected_preset: Option<String>,
    focus: SearchFocus,
    /// A list line or a scan or manager button had egui's focus last frame: egui lets go of it on Escape before the
    /// list sees the key.
    pub(crate) line_focused: bool,
    /// The list line that had egui's focus last frame, and its place in the list: a list read again may put it somewhere
    /// else.
    line_at: Option<(egui::Id, usize)>,
    /// The last result or warning, shown in the window's live region.
    pub note: String,
    /// The slot the browser was opened for: what is picked goes there rather than to the selected track's first free
    /// insert.
    pub target: Option<Target>,
    /// The target was an empty slot when handed over (the slot panel's Full browser): a pick fills it only while it
    /// is still empty, never replacing what an agent or the quick menu put there meanwhile.
    pub(crate) empty_only: bool,
    /// The engine's count of catalog changes when the list was last read: a command from elsewhere (an agent, the
    /// quick menu) that moves it has the list read again.
    changes_read: u64,
    /// Opened on request while docked behind another tab: the dock brings it to the front once.
    pub(crate) reveal: bool,
    /// The last read was started by a change from elsewhere, with the warnings it gave: the live region says how many
    /// lines match the search now, beside them.
    recount: Option<Vec<String>>,
    /// The lines the list drew last frame, so the keyboard scrolls only to a line out of view.
    shown: std::ops::Range<usize>,
    /// The name typed for a preset being saved or renamed.
    preset_name: String,
    /// Which menu the name is typed in: the preset it renames (`None` in Save current), and the last pass that drew it.
    naming: Option<(Option<String>, (egui::ViewportId, u64))>,
    /// The name asked for was taken, so its menu closes. A refused one leaves the menu open for another name.
    named: bool,
    /// The plugins' kept pictures, read again with the list.
    pub(crate) thumbs: crate::plugin_thumbnails::Thumbs,
    /// The read roots the last read ran under (`None` with no roots in force), which decide which preset folders were in
    /// reach: the first read under other roots (leaving them, entering them, or another set) reads again, so the list
    /// shows what the caller in force may see.
    read_roots: Option<Vec<std::path::PathBuf>>,
    /// The background plugin scan, as this frame found it.
    pub(crate) scan: PluginScanStatus,
    /// Why a scan can't start here, as the last read found it.
    scan_blocked: Option<ScanBlocked>,
    /// What the engine warned when the scan started, said again with its result.
    pub(crate) scan_warnings: Vec<String>,
    /// The live region says a scan's result: once the list is read, how many lines match the search goes beside it.
    scan_said: bool,
    /// Drawn since the last frame began. Closed, or behind another tab, its live region says nothing.
    drawn: bool,
    /// The progress the live region said last. The count that moves is drawn in its place.
    scan_progress_said: String,
    /// The empty list's scan button, while it has the keyboard: what the scan finds takes the button away.
    offer_focused: Option<egui::Id>,
}

/// A slot the browser inserts into.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Insert(soundcraft_model::TrackId, usize),
    Instrument(soundcraft_model::TrackId),
}

impl PluginBrowser {
    /// Called by a menu with a name field in every pass that draws it: a menu that has just opened starts from `name`,
    /// and one that stays open keeps what is typed, also nothing.
    fn name_from(&mut self, renames: Option<&str>, ctx: &egui::Context, name: impl FnOnce() -> String) {
        let open = self.naming.as_ref().is_some_and(|(of, drawn)| of.as_deref() == renames && crate::widgets::drawn_last_pass(ctx, *drawn));
        if !open {
            self.preset_name = name();
        }
        self.naming = Some((renames.map(str::to_string), crate::widgets::menu_pass(ctx)));
    }

    /// Whether what was said last is a running scan's progress.
    fn says_progress(&self) -> bool {
        self.scan.running && self.note == self.scan_progress_said
    }

    /// The browser was opened from a slot: what is picked goes into it, and the list follows the slot.
    pub fn open_for(&mut self, target: Target) {
        self.target = Some(target);
        self.empty_only = false;
        if matches!(target, Target::Instrument(_)) {
            self.side = Side::Instruments;
        } else if matches!(self.side, Side::Instruments) {
            self.side = Side::All;
        }
        self.opened();
    }

    /// The window was opened: read the list afresh and put the keyboard in the search field.
    pub fn opened(&mut self) {
        self.stale = true;
        self.reveal = true;
        self.focus.anywhere();
    }

    /// Opened for an empty slot: what is picked fills it only while it is still empty.
    pub fn open_for_empty(&mut self, target: Target) {
        self.open_for(target);
        self.empty_only = true;
    }

    /// The document was replaced: a slot aimed at belongs to the old session (the new one can reuse its track ids).
    pub fn forget_targets(&mut self) {
        self.target = None;
        self.empty_only = false;
        self.selected_preset = None;
    }

    /// How many times the window has read `plugins.list`.
    pub fn lists_read(&self) -> u64 {
        self.reads
    }
}

/// The search field's id.
pub fn search_id() -> egui::Id {
    egui::Id::unique("soundcraft-plugin-browser-search")
}

/// A list line's id, by plugin id and preset.
pub fn line_id(plugin: &str, preset: Option<&str>) -> egui::Id {
    egui::Id::unique(("soundcraft-plugin-browser-line", plugin, preset))
}

/// The categories, in the order the left pane lists them (and their colours are picked in).
const CATEGORIES: [&str; 10] = ["eq", "dynamics", "reverb", "delay", "modulation", "harmonic", "pitch_shift", "dither", "instrument", "other"];

/// A category's colour: a strong hue per category, so it reads at a glance, set a little into the theme's panel
/// colour so it sits in either theme.
pub(crate) fn tint(t: &Tokens, category: &str) -> Color32 {
    let i = CATEGORIES.iter().position(|c| *c == category).unwrap_or(CATEGORIES.len() - 1);
    let hue = (i as f32 * 0.137 + 0.58).fract();
    let colour: Color32 = egui::ecolor::Hsva::new(hue, 0.7, 0.72, 1.0).into();
    t.panel_bg2.lerp_to_gamma(colour, 0.85)
}

/// Run a command and put any warning the engine queued meanwhile in the status line and the window.
fn run_noted(app: &mut SoundApp, id: &str, params: Value) -> (Result<Value, String>, Vec<String>) {
    let before = app.engine.messages_total();
    let r = app.run_quietly(id, params);
    let warnings: Vec<String> = app.engine.messages_since(before).to_vec();
    if let Some(last) = warnings.last() {
        app.ui.status.clone_from(last);
        // Added to the note, so a read after an action keeps that action's result.
        let note = &mut app.plugin_browser.note;
        for w in &warnings {
            if !note.contains(w.as_str()) {
                if !note.is_empty() {
                    note.push(' ');
                }
                note.push_str(w);
            }
        }
    }
    (r, warnings)
}

/// What a command's reply says besides its result: the insert section that opened for the plugin, and its warnings (a
/// Recent list that couldn't be saved, say).
fn reply_warnings(v: &Value) -> Vec<String> {
    let shown = crate::app::shown_section_text(v).map(|s| format!("({s})"));
    shown.into_iter().chain(v["warnings"].as_array().into_iter().flatten().filter_map(|w| w.as_str().map(str::to_string))).collect()
}

/// A result followed by the warnings that came with it, each once: a clean result is announced alone.
pub(crate) fn with_warnings(mut note: String, warnings: &[String]) -> String {
    for w in warnings {
        if !note.contains(w.as_str()) {
            note.push(' ');
            note.push_str(w);
        }
    }
    note
}

/// A plugin being dragged out of the browser, onto an insert slot, an instrument slot or a track.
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
/// one is dragged over it. The result, or why not, is announced in the browser's live region and the status line.
/// Returns whether something was dropped here.
pub(crate) fn drop_target(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, target: DropTarget) -> bool {
    if resp.dnd_hover_payload::<PluginDrag>().is_some() {
        let t = Tokens::current();
        ui.painter().rect_stroke(resp.rect, 2.0, egui::Stroke::new(2.0, t.accent), egui::StrokeKind::Inside);
    }
    // Only for a plugin: taking the payload of another type would drop it (a track being dragged to a new place).
    if !egui::DragAndDrop::has_payload_of_type::<PluginDrag>(ui.ctx()) {
        return false;
    }
    let Some(drag) = resp.dnd_release_payload::<PluginDrag>() else { return false };
    let slot = match target {
        DropTarget::Insert(t, slot) => Some((t, slot)),
        DropTarget::Instrument(t) => Some((t, soundcraft_mix::INSTRUMENT_SLOT)),
        DropTarget::Track(t) => drag.instrument.then_some((t, soundcraft_mix::INSTRUMENT_SLOT)),
    };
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
        return true;
    }
    let plugin = drag.plugin.clone();
    app.pick_tried(&plugin, slot, move |app| drop_plugin(app, &drag, target));
    true
}

/// Carries out a drop [`drop_target`] took.
fn drop_plugin(app: &mut SoundApp, drag: &PluginDrag, target: DropTarget) {
    let name = |app: &SoundApp, t: soundcraft_model::TrackId| app.engine.session().track(t).map(|t| t.name.clone()).unwrap_or_default();
    let held = match target {
        DropTarget::Insert(t, slot) => Some((t, slot)),
        DropTarget::Instrument(t) => Some((t, soundcraft_mix::INSTRUMENT_SLOT)),
        DropTarget::Track(t) => drag.instrument.then_some((t, soundcraft_mix::INSTRUMENT_SLOT)),
    };
    if let Some((t, slot)) = held
        && let Some(kept) = crate::mix_window::keep_held(app, t, slot, &drag.plugin)
    {
        let note = kept_note(&kept, &drag.name, &name(app, t), slot);
        app.ui.status.clone_from(&note);
        app.plugin_browser.note = note;
        return;
    }
    // A drop on a filled slot replaces what is there: the note says which plugin went.
    let replaced = match target {
        DropTarget::Insert(t, slot) => app
            .engine
            .session()
            .track(t)
            .and_then(|tr| tr.mixer.inserts.get(slot))
            .and_then(Option::as_ref)
            .map(|i| crate::mix_window::plugin_info(&i.plugin).map_or_else(|| i.plugin.clone(), |p| p.name.to_string())),
        _ => None,
    };
    let (command, params, track) = match target {
        DropTarget::Insert(t, slot) => ("mix.insert", json!({"track": t.0, "slot": slot, "plugin": drag.plugin}), t),
        DropTarget::Instrument(t) => ("mix.instrument", json!({"track": t.0, "plugin": drag.plugin}), t),
        DropTarget::Track(t) if drag.instrument => ("mix.instrument", json!({"track": t.0, "plugin": drag.plugin}), t),
        DropTarget::Track(t) => ("mix.insert", json!({"track": t.0, "plugin": drag.plugin}), t),
    };
    let (result, mut warnings) = run_noted(app, command, params);
    let note = match result {
        Ok(v) => {
            warnings.extend(reply_warnings(&v));
            let note = match replaced {
                Some(old) => {
                    crate::localized_format!("{plugin} inserted on {track}, replacing {old}", plugin = drag.name, track = name(app, track), old = old)
                }
                None => crate::localized_format!("{plugin} inserted on {track}", plugin = drag.name, track = name(app, track)),
            };
            with_warnings(note, &warnings)
        }
        Err(e) => crate::localized_format!("{plugin} not inserted: {e}", plugin = drag.name, e = crate::localization::error_text(&e)),
    };
    app.ui.status.clone_from(&note);
    app.plugin_browser.note = note;
    app.plugin_browser.stale = true;
}

pub(crate) fn kept_note(kept: &crate::mix_window::Kept, plugin: &str, track: &str, slot: usize) -> String {
    use crate::mix_window::Kept;
    if slot == soundcraft_mix::INSTRUMENT_SLOT {
        return match kept {
            Kept::Running => {
                crate::localized_format!("{plugin} is already the instrument on {track}: its settings are kept", plugin = plugin, track = track)
            }
            Kept::Reloading => crate::localized_format!(
                "{plugin}, the instrument on {track}, wasn't running: loading it again from its saved settings",
                plugin = plugin,
                track = track
            ),
            Kept::Failed(e) => crate::localized_format!(
                "{plugin}, the instrument on {track}, couldn't be loaded again: {e}",
                plugin = plugin,
                track = track,
                e = crate::localization::error_text(e)
            ),
        };
    }
    let slot = slot_letter(slot);
    match kept {
        Kept::Running => crate::localized_format!(
            "{plugin} is already in insert {slot} on {track}: its settings are kept",
            plugin = plugin,
            slot = slot,
            track = track
        ),
        Kept::Reloading => crate::localized_format!(
            "{plugin} in insert {slot} on {track} wasn't running: loading it again from its saved settings",
            plugin = plugin,
            slot = slot,
            track = track
        ),
        Kept::Failed(e) => crate::localized_format!(
            "{plugin} in insert {slot} on {track} couldn't be loaded again: {e}",
            plugin = plugin,
            slot = slot,
            track = track,
            e = crate::localization::error_text(e)
        ),
    }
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
                ui.caption(egui::RichText::new(drag.name.as_str()).color(t.text));
            });
        });
}

/// Read the plugins, the recent list and the user's preset names when the list went stale.
pub(crate) fn refresh(app: &mut SoundApp) {
    // Moved by a change from elsewhere while the window showed its list, not by the window's own action (which asks
    // for the read itself) nor at an opening or the first read: recounted below.
    let moved = app.engine.plugin_changes() != app.plugin_browser.changes_read;
    let from_elsewhere = moved && app.plugin_browser.reads > 0 && !app.plugin_browser.stale;
    // Never read yet (a Browser restored open with the layout matches the engine's count too), or changed since:
    // a command from elsewhere (an agent, a capture, the Manager) changed the catalog or its pictures.
    if app.plugin_browser.reads == 0 || app.engine.plugin_changes() != app.plugin_browser.changes_read {
        app.plugin_browser.stale = true;
    }
    // Read under other read roots than now (an agent's, another agent's, or none): the preset names it found may not be
    // the ones in reach.
    let roots = soundcraft_engine::file_access::current();
    let same_roots = match (&app.plugin_browser.read_roots, &roots) {
        (None, None) => true,
        (Some(was), Some(now)) => now.read_folders().eq(was.iter().map(std::path::PathBuf::as_path)),
        _ => false,
    };
    if !same_roots {
        app.plugin_browser.stale = true;
    }
    if !app.plugin_browser.stale {
        return;
    }
    let messages_before = app.engine.messages_total();
    app.plugin_browser.stale = false;
    app.plugin_browser.read_roots = roots.map(|r| r.read_folders().map(std::path::Path::to_path_buf).collect());
    app.plugin_browser.reads += 1;
    let mut plugins: Vec<Plugin> = Vec::new();
    for hidden in [false, true] {
        match run_noted(app, "plugins.list", json!({"hidden": hidden})).0 {
            Ok(v) => {
                plugins.extend(v["plugins"].as_array().into_iter().flatten().filter_map(Plugin::from_value));
                app.plugin_browser.saved = v["saved"] == true;
            }
            Err(e) => app.plugin_browser.note = crate::localization::error_text(&e),
        }
    }
    // Marked as the engine holds them for this window, as the quick menu does: a refresh run while an agent's roots
    // keep the settings file out of its reach gets no saved marks back, and the window's must not drop for it.
    let held = app.engine.plugin_marks();
    for p in &mut plugins {
        p.favorite = held.is_favorite(&p.id);
        p.hidden = held.is_hidden(&p.id);
    }
    // Likewise its formats: one switched off here stays out, whatever settings the call that read could see.
    plugins.retain(|p| soundcraft_engine::plugin_catalog::Format::parse(&p.format).is_none_or(|f| held.format_on(f)));
    plugins.sort_by_cached_key(|p| (p.name.to_lowercase(), p.id.clone()));
    // The plugins mix.insert / mix.instrument put in lately, newest first.
    let recent: Vec<String> = run_noted(app, "plugins.list", json!({"recent": true}))
        .0
        .ok()
        .and_then(|v| v["plugins"].as_array().map(|a| a.iter().filter_map(|p| p["id"].as_str().map(str::to_string)).collect()))
        .unwrap_or_default();
    let mut presets = BTreeMap::new();
    for p in &plugins {
        let names = user_presets(app, &p.id);
        if !names.is_empty() {
            presets.insert(p.id.clone(), names);
        }
    }
    let changes = app.engine.plugin_changes();
    let warnings = app.engine.messages_since(messages_before).to_vec();
    let b = &mut app.plugin_browser;
    if from_elsewhere {
        b.recount = Some(warnings);
    }
    // Counted after this read, so the read itself doesn't start another.
    b.changes_read = changes;
    b.scan_blocked = app.engine.plugin_scan_blocked();
    b.thumbs.clear();
    b.plugins = Arc::new(plugins);
    b.recent = Arc::new(recent);
    b.presets = Arc::new(presets);
}

/// The names of the user's presets for a plugin, sorted; none where the app keeps no presets folder (the web build).
fn user_presets(app: &SoundApp, plugin: &str) -> Vec<String> {
    let Some(dir) = crate::panels::preset_dir(app, plugin) else { return Vec::new() };
    // Not a linked folder, nor one the automation roots in force leave out; regular files only.
    let mut names = crate::panels::preset_names(&dir);
    names.sort_by_cached_key(|n| n.to_lowercase());
    names
}

/// The plugins the left pane's choice holds, in list order.
fn in_side<'a>(b: &'a PluginBrowser, side: &Side) -> Vec<(usize, &'a Plugin)> {
    let visible = b.plugins.iter().enumerate().filter(|(_, p)| !p.hidden);
    match side {
        Side::All => visible.collect(),
        Side::Favorites => visible.filter(|(_, p)| p.favorite).collect(),
        Side::Recent => b.recent.iter().filter_map(|id| b.plugins.iter().enumerate().find(|(_, p)| &p.id == id && !p.hidden)).collect(),
        Side::Instruments => visible.filter(|(_, p)| p.instrument()).collect(),
        Side::Effects(c) => visible.filter(|(_, p)| !p.instrument() && &p.category == c).collect(),
        Side::Maker(m) => visible.filter(|(_, p)| &p.vendor == m).collect(),
        Side::Hidden => b.plugins.iter().enumerate().filter(|(_, p)| p.hidden).collect(),
    }
}

/// The middle list: the choice's plugins the search matches, each followed by the presets the search matched.
fn lines(b: &PluginBrowser) -> Vec<Line> {
    let needle = b.search.trim().to_lowercase();
    let mut out = Vec::new();
    for (i, p) in in_side(b, &b.side) {
        let presets: Vec<&String> = if needle.is_empty() {
            Vec::new()
        } else {
            b.presets.get(&p.id).into_iter().flatten().filter(|n| n.to_lowercase().contains(&needle)).collect()
        };
        if needle.is_empty() || p.matches(&needle) || !presets.is_empty() {
            out.push(Line { plugin: i, preset: None });
            out.extend(presets.into_iter().map(|n| Line { plugin: i, preset: Some(n.clone()) }));
        }
    }
    out
}

/// Where an insert goes now: the track, and the slot when the browser was opened for one.
fn destination(app: &SoundApp, instrument: bool) -> Option<String> {
    let (track, slot) = match app.plugin_browser.target {
        Some(Target::Insert(t, slot)) if !instrument => (t, Some(slot)),
        Some(Target::Instrument(t)) if instrument => (t, None),
        // Aimed at a slot of the other kind: Insert would refuse, so none is offered.
        Some(_) => return None,
        None => (*app.engine.target_tracks().first()?, None),
    };
    let name = app.engine.session().track(track)?.name.clone();
    Some(match slot {
        Some(s) => crate::localized_format!("{track}, slot {slot}", track = name, slot = slot_letter(s)),
        None => name,
    })
}

/// An insert slot's letter, as the mixer shows it.
pub(crate) fn slot_letter(slot: usize) -> String {
    u8::try_from(slot).ok().filter(|s| *s < 26).map_or_else(|| (slot + 1).to_string(), |s| char::from(b'A' + s).to_string())
}

/// Insert the plugin (with a preset applied, when one is given) on the slot the browser was opened for, else on the
/// selected track: an effect in its first free insert, an instrument as the track's instrument. The result, or why
/// not, goes to the live region and the status line.
/// Returns whether the plugin went in, or was already there and is kept: false when that one couldn't be loaded again.
///
/// A hosted plugin that has to be tried first goes in once that is done, on the track or slot this pick was for (true).
pub(crate) fn insert(app: &mut SoundApp, plugin: &Plugin, preset: Option<&str>) -> bool {
    insert_with(app, plugin, preset, false)
}

fn insert_with(app: &mut SoundApp, plugin: &Plugin, preset: Option<&str>, borrowed: bool) -> bool {
    let first = app.engine.target_tracks().first().copied();
    if let Some(why) = cannot_insert(app, plugin, preset, first) {
        // With no track selected only the browser says so: a screen reader would read it out twice.
        if first.is_some() || app.plugin_browser.target.is_some() {
            app.ui.status.clone_from(&why);
        }
        app.plugin_browser.note = why;
        return false;
    }
    let (target, empty_only) = (app.plugin_browser.target, app.plugin_browser.empty_only);
    let slot = match target {
        Some(Target::Insert(t, slot)) => Some((t, slot)),
        Some(Target::Instrument(t)) => Some((t, soundcraft_mix::INSTRUMENT_SLOT)),
        None => first.filter(|_| plugin.instrument()).map(|t| (t, soundcraft_mix::INSTRUMENT_SLOT)),
    };
    let (later, named) = (plugin.clone(), preset.map(str::to_string));
    let waits = app.wait_for_try(&plugin.id, slot, move |app| {
        finish_deferred_insert(app, target, empty_only, borrowed, &later, named.as_deref(), first);
    });
    if waits {
        app.plugin_browser.note.clone_from(&app.ui.status);
        return true;
    }
    insert_now(app, plugin, preset, first)
}

fn finish_deferred_insert(
    app: &mut SoundApp,
    target: Option<Target>,
    empty_only: bool,
    borrowed: bool,
    plugin: &Plugin,
    preset: Option<&str>,
    first: Option<soundcraft_model::TrackId>,
) {
    let b = &mut app.plugin_browser;
    let before = (std::mem::replace(&mut b.target, target), std::mem::replace(&mut b.empty_only, empty_only));
    insert_now(app, plugin, preset, first);
    // Another picker only borrowed the browser's target; or the browser was aimed elsewhere meanwhile: it stays so.
    if borrowed || before != (target, empty_only) {
        (app.plugin_browser.target, app.plugin_browser.empty_only) = before;
    }
}

/// Why this pick can't go in whatever its plugin's try says.
fn cannot_insert(app: &SoundApp, plugin: &Plugin, preset: Option<&str>, first: Option<soundcraft_model::TrackId>) -> Option<String> {
    let why = match (app.plugin_browser.target, plugin.instrument()) {
        (_, true) if preset.is_some() => {
            let why = "Presets for instruments aren't supported yet: the engine applies presets to inserts only.";
            return Some(crate::localization::text(why).to_string());
        }
        (Some(Target::Insert(..)), true) => "an instrument goes in an instrument slot",
        (Some(Target::Instrument(_)), false) => "an effect goes in an insert slot",
        (None, _) if first.is_none() => "select a track first",
        _ => return None,
    };
    Some(crate::localized_format!("{plugin} not inserted: {why}", plugin = plugin.name, why = crate::localization::text(why)))
}

/// [`insert`], with `first` the track for a browser aimed at no slot.
fn insert_now(app: &mut SoundApp, plugin: &Plugin, preset: Option<&str>, first: Option<soundcraft_model::TrackId>) -> bool {
    let instrument = plugin.instrument();
    // Handed over as an empty slot: filled meanwhile, a pick would replace what is there now.
    if let (Some(Target::Insert(t, slot)), false, true) = (app.plugin_browser.target, instrument, app.plugin_browser.empty_only) {
        let filled = app.engine.session().track(t).and_then(|tr| tr.mixer.inserts.get(slot)).is_some_and(Option::is_some);
        if filled {
            app.plugin_browser.note =
                crate::localized_format!("{plugin} not inserted: insert {slot} is no longer empty", plugin = plugin.name, slot = slot_letter(slot));
            app.ui.status.clone_from(&app.plugin_browser.note);
            return false;
        }
    }
    // With a preset the pick asks for other settings, so that one goes on.
    let held = match (app.plugin_browser.target, instrument) {
        (Some(Target::Insert(t, slot)), false) if preset.is_none() => Some((t, slot)),
        (Some(Target::Instrument(t)), true) => Some((t, soundcraft_mix::INSTRUMENT_SLOT)),
        // `mix.instrument` without a track takes the first of these.
        (None, true) => first.map(|t| (t, soundcraft_mix::INSTRUMENT_SLOT)),
        _ => None,
    };
    if let Some((t, slot)) = held
        && let Some(kept) = crate::mix_window::keep_held(app, t, slot, &plugin.id)
    {
        let track = app.engine.session().track(t).map(|t| t.name.clone()).unwrap_or_default();
        app.plugin_browser.note = kept_note(&kept, &plugin.name, &track, slot);
        app.ui.status.clone_from(&app.plugin_browser.note);
        if matches!(kept, crate::mix_window::Kept::Failed(_)) {
            return false;
        }
        app.plugin_browser.target = None;
        app.plugin_browser.empty_only = false;
        return true;
    }
    let command = if instrument { "mix.instrument" } else { "mix.insert" };
    let params = match (app.plugin_browser.target, first) {
        (Some(Target::Insert(t, slot)), _) => json!({"plugin": plugin.id, "track": t.0, "slot": slot}),
        (Some(Target::Instrument(t)), _) => json!({"plugin": plugin.id, "track": t.0}),
        (None, Some(t)) => json!({"plugin": plugin.id, "track": t.0}),
        (None, None) => json!({"plugin": plugin.id}),
    };
    let (result, mut warnings) = run_noted(app, command, params);
    let v = match result {
        Ok(v) => v,
        Err(e) => {
            app.plugin_browser.note =
                crate::localized_format!("{plugin} not inserted: {e}", plugin = plugin.name, e = crate::localization::error_text(&e));
            return false;
        }
    };
    let track = v["track"].as_u64().map(soundcraft_model::TrackId).or_else(|| app.engine.target_tracks().first().copied());
    let track_name = track.and_then(|t| app.engine.session().track(t).map(|t| t.name.clone())).unwrap_or_default();
    let mut note = crate::localized_format!("{plugin} inserted on {track}", plugin = plugin.name, track = track_name);
    if let (Some(name), Some(t), Some(slot)) = (preset, track, v["slot"].as_u64()) {
        note = match apply_preset(app, &plugin.id, t, slot, name) {
            Ok(()) => crate::localized_format!(
                "{plugin} inserted on {track} with {preset}",
                plugin = plugin.name,
                track = track_name,
                preset = preset_label(name)
            ),
            Err(e) => crate::localized_format!(
                "{plugin} inserted on {track}, but {preset} couldn't be loaded: {e}",
                plugin = plugin.name,
                track = track_name,
                preset = preset_label(name),
                e = e
            ),
        };
    }
    warnings.extend(reply_warnings(&v));
    let note = with_warnings(note, &warnings);
    app.ui.status.clone_from(&note);
    app.plugin_browser.note = note;
    // The slot is filled: the next pick goes to the selected track again.
    app.plugin_browser.target = None;
    app.plugin_browser.empty_only = false;
    // Recent changed.
    app.plugin_browser.stale = true;
    true
}

/// [`insert`] for another picker (the Slot panel), aimed at `target` (or the selected track with none): the Browser's
/// own target, and whether it waits on an empty slot, are borrowed for this insert and given back whatever happens,
/// so a pick made here never changes what the open Browser will do next.
pub(crate) fn insert_for(app: &mut SoundApp, target: Option<Target>, plugin: &Plugin, preset: Option<&str>) -> bool {
    let b = &mut app.plugin_browser;
    let before = (std::mem::replace(&mut b.target, target), std::mem::take(&mut b.empty_only));
    let done = insert_with(app, plugin, preset, true);
    (app.plugin_browser.target, app.plugin_browser.empty_only) = before;
    done
}

/// The stored name of the factory default, as the insert's preset menu stores it.
pub(crate) const FACTORY_DEFAULT: &str = "<factory default>";

fn preset_label(name: &str) -> &str {
    if name == FACTORY_DEFAULT { crate::localization::text("Default") } else { name }
}

/// Load a preset into an insert: the factory default, or one of the user's preset files.
fn apply_preset(app: &mut SoundApp, plugin: &str, track: soundcraft_model::TrackId, slot: u64, name: &str) -> Result<(), String> {
    let params: serde_json::Map<String, Value> = if name == FACTORY_DEFAULT {
        let info = soundcraft_dsp::plugins()
            .iter()
            .find(|p| p.id == plugin)
            .ok_or_else(|| crate::localization::text("no factory default for this plugin").to_string())?;
        info.params.iter().map(|p| (p.id.to_string(), json!(p.default))).collect()
    } else {
        let dir = crate::panels::preset_dir(app, plugin).ok_or_else(|| crate::localization::text("user presets need the desktop app").to_string())?;
        let file = crate::panels::preset_file(&dir, name, false).map_err(|e| e.to_string())?;
        let text = std::fs::read_to_string(file).map_err(|e| e.to_string())?;
        let v: Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
        // A file with no settings in it is not loaded as if it were (an empty settings object is).
        let params =
            v.get("params").and_then(Value::as_object).cloned().ok_or_else(|| crate::localization::text("the preset has no settings").to_string())?;
        // Old presets may carry settings a built-in plugin no longer has, or lack ones it has gained.
        match soundcraft_dsp::plugins().iter().find(|p| p.id == plugin) {
            Some(info) => crate::panels::recallable(info, &params),
            None => params,
        }
    };
    app.run("mix.insert_params", json!({"track": track.0, "slot": slot, "params": params, "preset": name}))
        .map(|_| ())
        .map_err(|e| crate::localization::error_text(&e))
}

/// The plugin's insert on the track the browser inserts into, for Save current.
/// Aimed at a slot, that slot's insert or none: never the same plugin in another slot, whose settings aren't these.
fn on_destination(app: &SoundApp, plugin: &str) -> Option<(soundcraft_model::TrackId, usize)> {
    let track = match app.plugin_browser.target {
        Some(Target::Insert(t, slot)) => {
            let here = app.engine.session().track(t)?.mixer.inserts.get(slot)?.as_ref()?;
            return (here.plugin == plugin).then_some((t, slot));
        }
        Some(Target::Instrument(t)) => t,
        None => *app.engine.target_tracks().first()?,
    };
    let inserts = &app.engine.session().track(track)?.mixer.inserts;
    inserts.iter().position(|i| i.as_ref().is_some_and(|i| i.plugin == plugin)).map(|slot| (track, slot))
}

/// Toggle a mark and read the list again.
pub(crate) fn mark(app: &mut SoundApp, plugin: &Plugin, command: &str) {
    app.plugin_browser.note.clear();
    let (result, warnings) = run_noted(app, command, json!({"plugin": plugin.id}));
    let (saved, now) = match result {
        Ok(v) => (v["saved"] == true, v[if command == "plugins.set_favorite" { "favorite" } else { "hidden" }] == true),
        Err(e) => {
            app.plugin_browser.note = crate::localization::error_text(&e);
            return;
        }
    };
    let done = match (command, now) {
        ("plugins.set_favorite", true) => crate::localized_format!("{plugin} is a favorite", plugin = plugin.name),
        ("plugins.set_favorite", false) => crate::localized_format!("{plugin} is no longer a favorite", plugin = plugin.name),
        (_, true) => crate::localized_format!("{plugin} hidden", plugin = plugin.name),
        _ => crate::localized_format!("{plugin} shown", plugin = plugin.name),
    };
    app.plugin_browser.note = match (saved, warnings.is_empty()) {
        (true, _) => done,
        (false, true) => crate::localized_format!("{done} for this session only", done = done),
        (false, false) => crate::localized_format!("{done} for this session only: {reason}", done = done, reason = warnings.join(" ")),
    };
    app.ui.status.clone_from(&app.plugin_browser.note);
    app.plugin_browser.stale = true;
}

/// Once per frame, whether the window is open or not: takes how far the background scan got, keeps frames coming while
/// it runs, and says what it found when it ends.
pub(crate) fn follow_scan(app: &mut SoundApp, ctx: &egui::Context) {
    let now = app.engine.plugin_scan_status();
    let before = std::mem::replace(&mut app.plugin_browser.scan, now.clone());
    if now.running {
        ctx.request_repaint_after(crate::mix_window::SCAN_REFRESH);
    }
    let _language = crate::localization::enter(app.ui.language);
    let b = &mut app.plugin_browser;
    // It may have closed since it was drawn.
    let drawn = std::mem::take(&mut b.drawn) && app.ui.show_plugin_browser;
    // Said in one place: by the Plugin Manager when the scan was started there, else here, else by the Manager.
    let manager = app.plugin_manager.takes_scan(app.ui.show_plugins, drawn);
    if let Some(result) = now.last.as_ref().filter(|_| now.finished != before.finished) {
        let said = with_warnings(scan_result(result), &std::mem::take(&mut b.scan_warnings));
        // Read before the live region counts the matches, also when nothing new was found.
        (b.stale, b.scan_said) = (true, drawn && !manager);
        app.plugin_manager.scan_ended();
        if manager {
            b.note.clear();
            app.plugin_manager.say_scan_result(said.clone());
            app.ui.status = said;
        } else if drawn {
            b.note.clone_from(&said);
            app.ui.status = said;
        } else {
            // Said now by the status line, not at the browser's next opening.
            b.note.clear();
            app.ui.say(said);
        }
        ctx.request_repaint();
    } else if now.running && !before.running {
        // Said once: the count that moves is drawn in its place, outside the live region.
        let started = crate::mix_window::scanning_text(0, 0);
        if manager {
            app.plugin_manager.say_scan_progress(started);
        } else {
            b.note = started;
            b.scan_progress_said.clone_from(&b.note);
        }
    }
}

/// A finished scan in words.
fn scan_result(r: &PluginScanResult) -> String {
    if let Some(why) = &r.reason {
        return crate::localized_format!("Couldn't load the file: {reason}", reason = why);
    }
    if r.mode != ScanMode::New {
        return if r.incomplete {
            crate::localized_format!(
                "The scan stopped early: {count} plugins, {failed} files couldn't be loaded",
                count = r.scanned,
                failed = r.failures
            )
        } else {
            crate::localized_format!("Scan finished: {count} plugins, {failed} files couldn't be loaded", count = r.scanned, failed = r.failures)
        };
    }
    if r.incomplete {
        crate::localized_format!(
            "The scan stopped early: {count} new or changed plugins found, {failed} files couldn't be loaded",
            count = r.scanned,
            failed = r.failures
        )
    } else {
        crate::localized_format!(
            "Scan finished: {count} new or changed plugins found, {failed} files couldn't be loaded",
            count = r.scanned,
            failed = r.failures
        )
    }
}

/// What the panes asked for this frame, done once they are drawn.
enum Ask {
    Scan,
    Manager,
    Select(usize, Option<String>),
    Insert(usize, Option<String>),
    Mark(usize, &'static str),
    SavePreset(usize, String),
    RenamePreset(usize, String, String),
    DeletePreset(usize, String),
}

/// The window's contents: the three panes.
pub(crate) fn show(app: &mut SoundApp, ui: &mut Ui) {
    app.plugin_browser.drawn = true;
    refresh(app);
    let t = Tokens::current();
    let mut asks: Vec<Ask> = Vec::new();
    let rect = ui.available_rect_before_wrap();
    let left = Rect::from_min_size(rect.min, vec2(190.0, rect.height()));
    let right = Rect::from_min_max(pos2(rect.max.x - 280.0, rect.min.y), rect.max);
    let middle = Rect::from_min_max(pos2(left.max.x, rect.min.y), pos2(right.min.x, rect.max.y));
    ui.painter().rect_filled(left, 0.0, t.panel_bg2);
    ui.painter().rect_filled(right, 0.0, t.panel_bg2);
    ui.painter().vline(left.max.x, rect.y_range(), egui::Stroke::new(1.0, t.border));
    ui.painter().vline(right.min.x, rect.y_range(), egui::Stroke::new(1.0, t.border));
    ui.scope_builder(egui::UiBuilder::new().max_rect(left.shrink2(vec2(0.0, 6.0))), |ui| sidebar(app, ui, &t));
    ui.scope_builder(egui::UiBuilder::new().max_rect(middle.shrink(8.0)), |ui| list(app, ui, &t, &mut asks));
    ui.scope_builder(egui::UiBuilder::new().max_rect(right.shrink(10.0)), |ui| details(app, ui, &t, &mut asks));
    ui.allocate_rect(rect, Sense::hover());
    for ask in asks {
        act(app, ask);
    }
    if std::mem::take(&mut app.plugin_browser.named) {
        egui::Popup::close_all(ui.ctx());
        ui.memory_mut(egui::Memory::stop_text_input);
    }
    drag_label(ui.ctx());
}

/// The left pane: Favorites and Recent, the instruments, the effect categories and the makers, with counts.
fn sidebar(app: &mut SoundApp, ui: &mut Ui, t: &Tokens) {
    let b = &app.plugin_browser;
    let count = |s: &Side| in_side(b, s).len();
    let mut entries: Vec<(Option<Side>, String, usize)> = vec![
        (Some(Side::Favorites), crate::localization::text("★ Favorites").to_string(), count(&Side::Favorites)),
        (Some(Side::Recent), crate::localization::text("Recent").to_string(), count(&Side::Recent)),
        (Some(Side::All), crate::localization::text("All plugins").to_string(), count(&Side::All)),
        (None, crate::localization::text("Instruments").to_string(), 0),
        (Some(Side::Instruments), crate::localization::text("All instruments").to_string(), count(&Side::Instruments)),
        (None, crate::localization::text("Effects").to_string(), 0),
    ];
    for c in CATEGORIES.iter().filter(|c| **c != "instrument") {
        let side = Side::Effects((*c).to_string());
        let n = count(&side);
        if n > 0 {
            entries.push((Some(side), crate::localization::text(category_label(c)).to_string(), n));
        }
    }
    entries.push((None, crate::localization::text("Makers").to_string(), 0));
    // Each maker's count in one pass over the catalog, not one pass per maker.
    let mut makers: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
    for p in b.plugins.iter().filter(|p| !p.hidden && !p.vendor.is_empty()) {
        *makers.entry(p.vendor.as_str()).or_default() += 1;
    }
    let mut makers: Vec<(&str, usize)> = makers.into_iter().collect();
    makers.sort_by_cached_key(|(m, _)| m.to_lowercase());
    for (m, n) in makers {
        entries.push((Some(Side::Maker(m.to_string())), m.to_string(), n));
    }
    entries.push((None, String::new(), 0));
    entries.push((Some(Side::Hidden), crate::localization::text("Hidden").to_string(), count(&Side::Hidden)));
    let current = b.side.clone();
    let mut chosen = None;
    egui::ScrollArea::vertical().id_salt("soundcraft-plugin-browser-side").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        ui.set_width(ui.available_width());
        for (side, label, n) in entries {
            let Some(side) = side else {
                ui.add_space(8.0);
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
                ui.painter().text(r.left_center() + vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, label.to_uppercase(), bold(10.5), t.text_dim);
                continue;
            };
            let on = side == current;
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::click());
            let fg = if on { t.on_selection } else { t.text };
            if on {
                ui.painter().rect_filled(r, 0.0, t.accent);
            } else if resp.hovered() {
                ui.painter().rect_filled(r, 0.0, t.button_hi);
            }
            if resp.has_focus() {
                ui.painter().rect_stroke(
                    r.shrink(1.0),
                    2.0,
                    egui::Stroke::new(1.5, if on { t.on_selection } else { t.accent }),
                    egui::StrokeKind::Inside,
                );
            }
            let p = ui.painter().with_clip_rect(r);
            p.text(r.left_center() + vec2(12.0, 0.0), egui::Align2::LEFT_CENTER, &label, if on { bold(12.0) } else { regular(12.0) }, fg);
            p.text(
                r.right_center() - vec2(10.0, 0.0),
                egui::Align2::RIGHT_CENTER,
                n.to_string(),
                regular(11.0),
                if on { t.on_selection } else { t.text_dim },
            );
            let spoken = crate::localized_format!("{label}, {count} plugins", label = label, count = n);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, on, &spoken));
            if resp.clicked() {
                chosen = Some(side);
            }
        }
    });
    if let Some(side) = chosen {
        app.plugin_browser.side = side;
    }
}

/// A button that asks for the scan. It keeps the keyboard while a scan runs, when pressing it says how far it got.
fn scan_button(ui: &mut Ui, label: &str, name: &str, enabled: bool, asks: &mut Vec<Ask>) -> egui::Response {
    let resp = ui.add_enabled(enabled, egui::Button::new(label).min_size(vec2(0.0, 24.0)));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
    let resp = resp.on_hover_text(crate::localization::text("Read only plugin files that are new or changed"));
    if resp.clicked() {
        asks.push(Ask::Scan);
        // The scan is followed from the next frame on.
        ui.ctx().request_repaint();
    }
    resp
}

/// Scan, the way to the Plugin Manager and how far a scan got, then why a scan can't run or would stop the window.
/// Says whether one of the buttons has the keyboard.
fn toolbar(b: &PluginBrowser, ui: &mut Ui, t: &Tokens, asks: &mut Vec<Ask>) -> bool {
    let focused = ui
        .horizontal_wrapped(|ui| {
            let (label, name) = (crate::localization::text("Scan for new"), crate::localization::text("Scan for new plugins"));
            let scan = scan_button(ui, label, name, b.scan_blocked.is_none(), asks);
            let manager = ui
                .add(egui::Button::new(crate::localization::text("Plugin Manager…")).min_size(vec2(0.0, 24.0)))
                .on_hover_text(crate::localization::text("Formats, extra folders and the files that couldn't be loaded"));
            if manager.clicked() {
                asks.push(Ask::Manager);
            }
            // Beside the button only while something else is said in the row below, where it usually goes.
            if b.scan.running && !b.says_progress() {
                let progress = crate::mix_window::scanning_text(b.scan.done, b.scan.total);
                ui.add(egui::Label::new(egui::RichText::new(progress).color(t.text).font(regular(11.5))).extend());
            }
            scan.has_focus() || manager.has_focus()
        })
        .inner;
    let why = match b.scan_blocked {
        Some(ScanBlocked::Unavailable) => Some(crate::localization::text(crate::plugin_manager::SCAN_UNAVAILABLE)),
        Some(ScanBlocked::Confined) => Some(crate::localization::text("Scanning isn't available while automation is limited to its own folders.")),
        Some(ScanBlocked::FormatsOff) => {
            Some(crate::localization::text("CLAP and VST3 are switched off. Switch one on in the Plugin Manager to scan."))
        }
        None if soundcraft_clap_host::scans_in_process() || soundcraft_vst3_host::scans_in_process() => {
            Some(crate::mix_window::in_process_scan_note())
        }
        None => None,
    };
    if let Some(why) = why {
        ui.label(egui::RichText::new(why).color(t.text_dim).font(regular(11.0)));
    }
    focused
}

/// The middle pane: the search, the scan, the column heads and the list of plugins and matching presets.
fn list(app: &mut SoundApp, ui: &mut Ui, t: &Tokens, asks: &mut Vec<Ask>) {
    const STAR: f32 = 26.0;
    const MAKER: f32 = 130.0;
    const FORMAT: f32 = 66.0;
    const ROW: f32 = 30.0;
    let focus = app.plugin_browser.focus.take(ui.ctx());
    ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
    let field = egui::TextEdit::singleline(&mut app.plugin_browser.search)
        .id(search_id())
        .hint_text(crate::localization::text("Search plugins and presets"))
        .desired_width(f32::INFINITY);
    let search = crate::widgets::named_text_field(ui.add(field), crate::localization::text("Search plugins and presets"));
    if focus {
        search.request_focus();
    }
    let scan_said = std::mem::take(&mut app.plugin_browser.scan_said);
    let recount = app.plugin_browser.recount.take().filter(|_| !app.plugin_browser.search.trim().is_empty());
    if search.changed() || recount.is_some() {
        // The list changes away from the field that has the keyboard (a search typed, or a change from elsewhere):
        // say how many match, beside what the read that recounted warned.
        let n = lines(&app.plugin_browser).len();
        let mut note = crate::plugin_manager::match_count(n);
        for w in recount.into_iter().flatten() {
            note.push(' ');
            note.push_str(&w);
        }
        let b = &mut app.plugin_browser;
        b.note = if scan_said { format!("{}. {note}", b.note) } else { note };
    } else if scan_said && !app.plugin_browser.search.trim().is_empty() {
        let n = lines(&app.plugin_browser).len();
        let b = &mut app.plugin_browser;
        b.note = format!("{}. {}", b.note, crate::plugin_manager::match_count(n));
    }
    let tools_focused = toolbar(&app.plugin_browser, ui, t, asks);
    let b = &app.plugin_browser;
    let lines = lines(b);
    let plugins = Arc::clone(&b.plugins);
    let selected_at = lines.iter().position(|l| Some(&plugins[l.plugin].id) == b.selected.as_ref() && l.preset == b.selected_preset);

    // The live region: results and warnings are read out when they change.
    // It draws only what isn't on screen elsewhere (the scan's progress, the list's own "No plugins match."), and keeps
    // its height when that leaves nothing, so the list stays where it is.
    let said_by_list = crate::localization::text("No plugins match.");
    let progress = b.says_progress();
    let drawn = if progress {
        String::new()
    } else if lines.is_empty() && b.side != Side::Recent {
        b.note.replace(said_by_list, "").trim().to_string()
    } else {
        b.note.clone()
    };
    let note = ui.add(crate::controls::report_text(egui::RichText::new(drawn).color(t.text_dim).font(regular(11.0))));
    ui.ctx().accesskit_node_builder(note.id, |node| {
        node.set_value(b.note.as_str());
        node.set_live(egui::accesskit::Live::Polite);
    });
    if progress {
        let row = egui::Rect::from_min_size(note.rect.min, vec2(ui.available_width(), note.rect.height()));
        ui.scope_builder(egui::UiBuilder::new().max_rect(row), |ui| {
            let count = crate::mix_window::scanning_text(b.scan.done, b.scan.total);
            ui.add(crate::controls::report_text(egui::RichText::new(count).color(t.text).font(regular(11.0))).truncate());
        });
    }
    if !b.saved {
        ui.caption(
            egui::RichText::new(crate::localization::text("Favorites and hidden plugins are kept for this run only."))
                .color(t.text_dim)
                .font(regular(11.0)),
        );
    }

    let (head, _) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::hover());
    let name_x = head.min.x + STAR;
    // Docked narrow, the Maker column gives its room to the names; the details pane still says the maker.
    let with_maker = head.max.x - FORMAT - MAKER >= name_x + 160.0;
    let maker_x = if with_maker { head.max.x - FORMAT - MAKER } else { head.max.x - FORMAT };
    let format_x = head.max.x - FORMAT;
    for (x, label) in [(name_x, "Name"), (maker_x, "Maker"), (format_x, "Format")].into_iter().filter(|(_, l)| with_maker || *l != "Maker") {
        ui.painter().text(
            pos2(x, head.center().y),
            egui::Align2::LEFT_CENTER,
            crate::localization::text(label).to_uppercase(),
            bold(10.5),
            t.text_dim,
        );
    }
    ui.painter().hline(head.x_range(), head.max.y, egui::Stroke::new(1.0, t.border));
    if lines.is_empty() {
        let why = if b.side == Side::Recent { "Nothing inserted lately." } else { "No plugins match." };
        ui.caption(egui::RichText::new(crate::localization::text(why)).color(t.text_dim));
    }
    // Not where a scan adds nothing: what is there was inserted, starred or hidden by the user.
    let offered = lines.is_empty() && b.scan_blocked.is_none() && !matches!(b.side, Side::Recent | Side::Favorites | Side::Hidden);
    let offer = offered.then(|| {
        ui.label(egui::RichText::new(crate::localization::text("Not seeing your plugin? Scan for new ones.")).color(t.text));
        let label = crate::localization::text("Scan for new");
        scan_button(ui, label, label, true, asks)
    });

    // Keys while the list has the keyboard.
    let focused_line = ui.ctx().memory(|m| lines.iter().position(|l| m.has_focus(line_id(&plugins[l.plugin].id, l.preset.as_deref()))));
    let (down, up, enter, f, h, esc) = ui.input(|i| {
        (
            i.key_pressed(Key::ArrowDown),
            i.key_pressed(Key::ArrowUp),
            i.key_pressed(Key::Enter),
            i.key_pressed(Key::F),
            i.key_pressed(Key::H),
            i.key_pressed(Key::Escape),
        )
    });
    let mut want = None;
    if search.has_focus() && down && !lines.is_empty() {
        want = Some(selected_at.unwrap_or(0));
    }
    if let Some(offer) = offer.as_ref().filter(|_| search.has_focus() && down) {
        offer.request_focus();
    }
    // Up and Down move along the list here, not by egui's nearest-widget search: that only finds lines drawn, and
    // the list draws only those in view.
    if let Some(at) = focused_line
        && (up || down)
    {
        ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        let to = if down { (at + 1).min(lines.len() - 1) } else { at.saturating_sub(1) };
        if to != at {
            want = Some(to);
        }
    }
    if let Some(at) = focused_line {
        let l = &lines[at];
        // egui moves the focus with Up and Down itself; the selection follows the focus.
        if Some(at) != selected_at {
            asks.push(Ask::Select(l.plugin, l.preset.clone()));
        } else if enter {
            asks.push(Ask::Insert(l.plugin, l.preset.clone()));
        } else if f {
            asks.push(Ask::Mark(l.plugin, "plugins.set_favorite"));
        } else if h {
            asks.push(Ask::Mark(l.plugin, "plugins.set_hidden"));
        }
    }
    let offer_focused = offer.as_ref().filter(|o| o.has_focus()).map(|o| o.id);
    let ours_focused = focused_line.is_some() || tools_focused || offer_focused.is_some();
    if esc && (ours_focused || app.plugin_browser.line_focused) {
        app.plugin_browser.focus.here(ui.ctx());
    }
    app.plugin_browser.line_focused = ours_focused;
    // The scan filled the list its button was on: the keyboard goes back to the search, unless it moved on itself.
    if let Some(gone) = std::mem::replace(&mut app.plugin_browser.offer_focused, offer_focused)
        && offer.is_none()
        && ui.memory(|m| m.focused().is_none_or(|id| id == gone))
    {
        app.plugin_browser.focus.here(ui.ctx());
        ui.ctx().request_repaint();
    }
    let line = focused_line.map(|i| (line_id(&plugins[lines[i].plugin].id, lines[i].preset.as_deref()), i));
    let before = std::mem::replace(&mut app.plugin_browser.line_at, line);
    if let Some(i) = want {
        let l = &lines[i];
        asks.push(Ask::Select(l.plugin, l.preset.clone()));
    }

    // Rows touch: the spacing `show_rows` measures with is the one they are drawn with.
    ui.spacing_mut().item_spacing.y = 0.0;
    let mut area = egui::ScrollArea::vertical().id_salt("soundcraft-plugin-browser-list").auto_shrink([false, false]);
    let last = app.plugin_browser.shown.clone();
    // The line the keyboard goes to, or the one that has it when the list was read again with more or fewer lines above.
    let moved = focused_line.filter(|_| line.map(|l| l.0) == before.map(|b| b.0) && line != before);
    let in_view = want.or(moved);
    if let Some(i) = in_view
        && !last.contains(&i)
    {
        // It is scrolled away, where `show_rows` wouldn't draw it to take or keep the focus: it comes in at the edge it
        // was past. The room counts, not the lines drawn last: those include the ones cut off at an edge.
        let room = (ui.available_height() / ROW) as usize;
        let top = if i < last.start { i } else { (i + 1).saturating_sub(room.max(1)) };
        area = area.vertical_scroll_offset(top as f32 * ROW);
    }
    let mut shown = 0..0;
    area.show_rows(ui, ROW, lines.len(), |ui, range| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        shown = range.clone();
        for i in range {
            let l = &lines[i];
            let p = &plugins[l.plugin];
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::hover());
            // A plugin's line also drags out onto a slot or a track; a preset line only clicks.
            let sense = if l.preset.is_none() { Sense::click_and_drag() } else { Sense::click() };
            let resp = ui.interact(r, line_id(&p.id, l.preset.as_deref()), sense);
            if l.preset.is_none() {
                resp.dnd_set_drag_payload(PluginDrag { plugin: p.id.clone(), name: p.name.clone(), instrument: p.instrument() });
            }
            if want == Some(i) {
                resp.request_focus();
            }
            if in_view == Some(i) {
                resp.scroll_to_me(None);
            }
            let on = Some(i) == selected_at;
            let (fg, dim) = if on { (t.on_selection, t.on_selection) } else { (t.text, t.text_dim) };
            if on {
                ui.painter().rect_filled(r, 0.0, t.accent);
            } else if resp.hovered() {
                ui.painter().rect_filled(r, 0.0, t.button_hi);
            }
            ui.painter().hline(r.x_range(), r.max.y - 0.5, egui::Stroke::new(1.0, t.border));
            if resp.has_focus() {
                ui.painter().rect_stroke(
                    r.shrink(1.0),
                    2.0,
                    egui::Stroke::new(1.5, if on { t.on_selection } else { t.accent }),
                    egui::StrokeKind::Inside,
                );
            }
            let painter = ui.painter().with_clip_rect(r);
            let star = Rect::from_center_size(pos2(r.min.x + STAR / 2.0, r.center().y), vec2(STAR, ROW));
            if l.preset.is_none() {
                let colour = if p.favorite && !on { t.meter_yellow } else { dim };
                painter.text(star.center(), egui::Align2::CENTER_CENTER, if p.favorite { "★" } else { "☆" }, regular(14.0), colour);
            }
            let swatch = Rect::from_center_size(pos2(name_x + 5.0, r.center().y), vec2(10.0, 10.0));
            painter.rect_filled(swatch, 2.0, tint(t, &p.category));
            let name_clip = ui.painter().with_clip_rect(Rect::from_min_max(r.min, pos2(maker_x - 8.0, r.max.y)));
            let name_rect = name_clip.text(pos2(swatch.max.x + 8.0, r.center().y), egui::Align2::LEFT_CENTER, &p.name, bold(12.0), fg);
            if let Some(preset) = &l.preset {
                let sub = crate::localized_format!("· preset: {preset}", preset = preset);
                name_clip.text(pos2(name_rect.max.x + 8.0, r.center().y), egui::Align2::LEFT_CENTER, sub, regular(11.5), dim);
            }
            if with_maker {
                ui.painter().with_clip_rect(Rect::from_min_max(pos2(maker_x, r.min.y), pos2(format_x - 6.0, r.max.y))).text(
                    pos2(maker_x, r.center().y),
                    egui::Align2::LEFT_CENTER,
                    &p.vendor,
                    regular(12.0),
                    fg,
                );
            }
            painter.text(
                pos2(format_x, r.center().y),
                egui::Align2::LEFT_CENTER,
                crate::localization::text(format_label(&p.format)).to_uppercase(),
                bold(10.5),
                fg,
            );
            let spoken = match &l.preset {
                Some(preset) => {
                    crate::localized_format!("{plugin} preset {preset}, {details}", plugin = p.name, preset = preset, details = p.details())
                }
                None if p.favorite => crate::localized_format!("{plugin}, {details}, favorite", plugin = p.name, details = p.details()),
                None => crate::localized_format!("{plugin}, {details}", plugin = p.name, details = p.details()),
            };
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, on, &spoken));
            // The star is its own click target on plugin lines.
            let star_hit = l.preset.is_none() && resp.clicked() && resp.interact_pointer_pos().is_some_and(|pos| star.contains(pos));
            if star_hit {
                asks.push(Ask::Mark(l.plugin, "plugins.set_favorite"));
            } else if resp.double_clicked() {
                asks.push(Ask::Insert(l.plugin, l.preset.clone()));
            } else if resp.clicked() {
                asks.push(Ask::Select(l.plugin, l.preset.clone()));
            }
            resp.context_menu(|ui| {
                if ui.action(crate::localization::text("Insert")).clicked() {
                    asks.push(Ask::Insert(l.plugin, l.preset.clone()));
                    ui.close();
                }
                let fav = if p.favorite { "Remove from Favorites" } else { "Add to Favorites" };
                if ui.action(crate::localization::text(fav)).clicked() {
                    asks.push(Ask::Mark(l.plugin, "plugins.set_favorite"));
                    ui.close();
                }
                let hide = if p.hidden { "Show" } else { "Hide" };
                if ui.action(crate::localization::text(hide)).clicked() {
                    asks.push(Ask::Mark(l.plugin, "plugins.set_hidden"));
                    ui.close();
                }
            });
        }
    });
    app.plugin_browser.shown = shown;
}

/// The picture's height in the right pane, the least it shrinks to, and the pane height beyond which it keeps its
/// height (the window's old minimum, less the pane's padding).
const TILE_HEIGHT: f32 = 110.0;
const TILE_MIN: f32 = 28.0;
const TILE_SPARE: f32 = 230.0;

/// The right pane: the selected plugin's tile, details, Insert and favorite buttons, and its presets.
fn details(app: &mut SoundApp, ui: &mut Ui, t: &Tokens, asks: &mut Vec<Ask>) {
    ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
    let plugins = Arc::clone(&app.plugin_browser.plugins);
    let Some((at, p)) = app.plugin_browser.selected.as_ref().and_then(|s| plugins.iter().enumerate().find(|(_, p)| &p.id == s)) else {
        ui.caption(egui::RichText::new(crate::localization::text("Select a plugin to see its details and presets.")).color(t.text_dim));
        return;
    };
    // A pane too short for what follows (a window made low) gives the tile less room, not the presets.
    let tile_height = (ui.available_height() - TILE_SPARE).clamp(TILE_MIN, TILE_HEIGHT);
    let (tile, _) = ui.allocate_exact_size(vec2(ui.available_width(), tile_height), Sense::hover());
    let fill = tint(t, &p.category);
    // The plugin's own window, when a thumbnail was captured; else the category's colour and name.
    let picture = p.thumbnail.as_deref().and_then(|path| app.plugin_browser.thumbs.get(ui.ctx(), path));
    match picture {
        Some(tex) => crate::plugin_thumbnails::paint(ui.painter(), tile, &tex, 6.0),
        None => {
            ui.painter().rect_filled(tile, 6.0, fill);
            let label = crate::localization::text(category_label(&p.category));
            ui.painter().text(tile.center(), egui::Align2::CENTER_CENTER, label, bold(18.0), t.text_on(fill));
        }
    }
    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.add(crate::controls::report_text(egui::RichText::new(&p.name).font(bold(15.0)).color(t.text)));
        ui.add(crate::controls::report_text(egui::RichText::new(p.details()).font(regular(11.5)).color(t.text_dim)));
    });
    let destination = destination(app, p.instrument());
    ui.horizontal(|ui| {
        let label = match &destination {
            Some(d) => crate::localized_format!("Insert on {track}", track = d),
            None => crate::localization::text("Insert").to_string(),
        };
        let insert = crate::controls::Action::new(egui::RichText::new(label).font(bold(12.0)).color(t.on_selection))
            .fill(t.accent)
            .min_size(vec2(ui.available_width() - 40.0, 28.0));
        let resp = ui.add_enabled_control(destination.is_some(), insert);
        if resp.on_disabled_hover_text(crate::localization::text("Select a track first")).clicked() {
            asks.push(Ask::Insert(at, app.plugin_browser.selected_preset.clone()));
        }
        let star = crate::controls::Action::new(egui::RichText::new(if p.favorite { "★" } else { "☆" }).font(regular(15.0)).color(if p.favorite {
            t.meter_yellow
        } else {
            t.text
        }))
        .min_size(vec2(32.0, 28.0));
        let resp = ui.add(star);
        let name = crate::localization::text("Favorite");
        resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, p.favorite, name));
        if resp.clicked() {
            asks.push(Ask::Mark(at, "plugins.set_favorite"));
        }
    });
    ui.rule();
    presets(app, ui, t, at, p, asks);
}

/// The selected plugin's presets: the user's own (with save, rename and delete), then the factory ones.
fn presets(app: &mut SoundApp, ui: &mut Ui, t: &Tokens, at: usize, p: &Plugin, asks: &mut Vec<Ask>) {
    // A hosted plugin keeps settings of its own beside its parameters, which a preset doesn't hold yet: saving one
    // would bring back only part of what it had.
    let hosted = p.format != "builtin";
    let can_save = !hosted && on_destination(app, &p.id).is_some() && !p.instrument() && crate::panels::preset_dir(app, &p.id).is_some();
    let why_not = if hosted {
        "Saving a hosted plugin's settings as a preset isn't supported yet: its own state wouldn't be kept."
    } else {
        "Insert the plugin on the track first: Save current keeps its settings there."
    };
    ui.horizontal(|ui| {
        ui.caption(egui::RichText::new(crate::localization::text("Presets")).font(bold(13.0)).color(t.text));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.add_enabled_ui(can_save, |ui| {
                let b = &mut app.plugin_browser;
                let menu = crate::widgets::menu_with_a_field(ui, crate::localization::text("Save current"), |ui| {
                    b.name_from(None, ui.ctx(), || crate::localized_format!("{plugin} preset", plugin = p.name));
                    let field = crate::widgets::named_text_field(
                        ui.add(crate::controls::Input::new(&mut b.preset_name).desired_width(160.0)),
                        crate::localization::text("Preset name"),
                    );
                    let enter = crate::widgets::entered(&field);
                    crate::widgets::menu_field_has_keys(&field);
                    if ui.action(crate::localization::text("Save")).clicked() || enter {
                        asks.push(Ask::SavePreset(at, b.preset_name.clone()));
                        // The menu closes once the name is taken ([`PluginBrowser::named`]); until then the keys stay here.
                        crate::controls::take_input_focus(&field);
                    }
                });
                menu.response.on_disabled_hover_text(crate::localization::text(why_not));
            });
        });
    });
    let section = |ui: &mut Ui, title: &str| {
        ui.add_space(4.0);
        ui.caption(egui::RichText::new(crate::localization::text(title).to_uppercase()).font(bold(10.5)).color(t.text_dim));
    };
    let selected = app.plugin_browser.selected_preset.clone();
    let own = app.plugin_browser.presets.get(&p.id).cloned().unwrap_or_default();
    egui::ScrollArea::vertical().id_salt("soundcraft-plugin-browser-presets").auto_shrink([false, false]).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        // A picked preset's text on the accent, as on every selected item here.
        ui.visuals_mut().selection.stroke.color = t.on_selection;
        // Re-read the host interaction only on passes that could open a menu.
        let context_press = ui.input(|i| i.pointer.secondary_released() || i.any_touches());
        let mut line = |ui: &mut Ui, name: &str, own: bool| {
            let on = selected.as_deref() == Some(name);
            let shown = preset_label(name);
            let resp = ui
                .add(crate::controls::Action::choice(on, egui::RichText::new(shown).font(regular(12.0))).min_size(vec2(ui.available_width(), 24.0)));
            let spoken = crate::localized_format!("{preset}, preset", preset = shown);
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, on, &spoken));
            let resp = resp.on_hover_text(crate::localization::text("Click to select, double-click to insert with this preset"));
            let context_key = |key: egui::Key, mods: egui::Modifiers| {
                (key == egui::Key::F10 && mods.matches_logically(egui::Modifiers::SHIFT)) || (key == egui::Key::Menu && mods.is_none())
            };
            let by_key = own
                && resp.has_focus()
                && (crate::widgets::fresh_press(ui.ctx(), context_key)
                    || ui.input_mut(|i| {
                        i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10) || i.consume_key(egui::Modifiers::NONE, egui::Key::Menu)
                    }));
            let keyed_menu = by_key || (own && crate::widgets::context_menu_by_key(&resp));
            if !keyed_menu {
                if resp.double_clicked() {
                    asks.push(Ask::Insert(at, Some(name.to_string())));
                } else if resp.clicked() {
                    asks.push(Ask::Select(at, Some(name.to_string())));
                }
            }
            if own {
                // Craft handles the primary action. Ask the host for the same
                // row's secondary click or long touch, including the press origin.
                let row = if context_press { ui.ctx().read_response(resp.id).unwrap_or(resp) } else { resp };
                let popup_id = egui::Popup::default_response_id(&row);
                if by_key {
                    egui::Popup::open_id(ui.ctx(), popup_id);
                }
                let close = if crate::framework::craft_popup_open(ui.ctx()) {
                    egui::PopupCloseBehavior::IgnoreClicks
                } else {
                    egui::PopupCloseBehavior::CloseOnClickOutside
                };
                let mut menu = egui::Popup::context_menu(&row).close_behavior(close);
                if keyed_menu {
                    menu = menu.open_memory(None);
                }
                if egui::Popup::is_id_open(ui.ctx(), popup_id) && egui::Popup::position_of_id(ui.ctx(), popup_id).is_none() {
                    menu = menu.anchor(row.rect);
                }
                let was_open = egui::Popup::is_id_open(ui.ctx(), popup_id);
                menu.show(|ui| {
                    let b = &mut app.plugin_browser;
                    b.name_from(Some(name), ui.ctx(), || name.to_string());
                    let field = crate::widgets::named_text_field(
                        ui.add(crate::controls::Input::new(&mut b.preset_name).desired_width(160.0)),
                        crate::localization::text("New name"),
                    );
                    let enter = crate::widgets::entered(&field);
                    crate::widgets::menu_field_has_keys(&field);
                    if ui.action(crate::localization::text("Rename")).clicked() || enter {
                        asks.push(Ask::RenamePreset(at, name.to_string(), b.preset_name.clone()));
                        // The menu closes once the name is taken ([`PluginBrowser::named`]); until then the keys stay here.
                        crate::controls::take_input_focus(&field);
                    }
                    if ui.action(crate::localization::text("Delete")).clicked() {
                        asks.push(Ask::DeletePreset(at, name.to_string()));
                        ui.close();
                    }
                });
                let escaped = crate::framework::escape_pressed(ui.ctx())
                    || crate::widgets::fresh_press(ui.ctx(), |key, mods| key == egui::Key::Escape && mods.is_none());
                if was_open && !egui::Popup::is_id_open(ui.ctx(), popup_id) && escaped {
                    row.request_focus();
                }
            }
        };
        section(ui, "Your presets");
        if own.is_empty() {
            ui.caption(egui::RichText::new(crate::localization::text("None yet")).font(regular(11.5)).color(t.text_dim));
        }
        for name in &own {
            line(ui, name, true);
        }
        section(ui, "Factory");
        if p.instrument() {
            ui.caption(
                egui::RichText::new(crate::localization::text("Presets for instruments aren't supported yet.")).font(regular(11.5)).color(t.text_dim),
            );
        } else if p.format == "builtin" {
            line(ui, FACTORY_DEFAULT, false);
        } else {
            ui.caption(
                egui::RichText::new(crate::localization::text("This plugin's own presets aren't read yet.")).font(regular(11.5)).color(t.text_dim),
            );
        }
    });
}

fn act(app: &mut SoundApp, ask: Ask) {
    let plugins = Arc::clone(&app.plugin_browser.plugins);
    match ask {
        Ask::Scan if app.plugin_browser.scan.running => {
            let b = &mut app.plugin_browser;
            b.note = crate::mix_window::scanning_text(b.scan.done, b.scan.total);
            b.scan_progress_said.clone_from(&b.note);
        }
        Ask::Scan => {
            app.plugin_browser.note.clear();
            // Its result is said when it ends ([`follow_scan`]).
            let (result, warnings) = run_noted(app, "plugins.scan", json!({"background": true}));
            match result {
                Ok(_) => app.plugin_browser.scan_warnings = warnings,
                // A refused scan's warnings are said with it, never with the result of another one.
                Err(e) => {
                    app.plugin_browser.note = with_warnings(crate::localization::error_text(&e), &warnings);
                    app.ui.status.clone_from(&app.plugin_browser.note);
                }
            }
        }
        Ask::Manager => {
            // The command would close it when it is open: then it only comes to the front, with the keyboard.
            if app.ui.show_plugins {
                app.plugin_manager.come_forward();
            } else if let (Err(e), _) = run_noted(app, "window.plugins", json!({})) {
                app.plugin_browser.note = crate::localization::error_text(&e);
            }
        }
        Ask::Select(i, preset) => {
            let Some(p) = plugins.get(i) else { return };
            let b = &mut app.plugin_browser;
            b.selected = Some(p.id.clone());
            b.selected_preset = preset;
        }
        Ask::Insert(i, preset) => {
            let Some(p) = plugins.get(i) else { return };
            let b = &mut app.plugin_browser;
            b.selected = Some(p.id.clone());
            b.selected_preset.clone_from(&preset);
            insert(app, p, preset.as_deref());
        }
        Ask::Mark(i, command) => {
            if let Some(p) = plugins.get(i) {
                mark(app, p, command);
            }
        }
        Ask::SavePreset(i, name) => {
            let Some(p) = plugins.get(i) else { return };
            let done = save_current(app, p, &name);
            app.plugin_browser.named = done.is_ok();
            app.plugin_browser.note = done.unwrap_or_else(|e| crate::localized_format!("Could not save the preset: {e}", e = e));
            app.plugin_browser.stale = true;
        }
        Ask::RenamePreset(i, from, to) => {
            let Some(p) = plugins.get(i) else { return };
            let name = crate::panels::typed_preset_name(&to);
            let to = name.clone().unwrap_or(to);
            let done = name
                .and_then(|_| crate::panels::preset_dir(app, &p.id).ok_or_else(|| crate::localization::text("no presets folder").to_string()))
                .and_then(|dir| {
                    let source = crate::panels::preset_file(&dir, &from, true).map_err(|e| e.to_string())?;
                    let target = dir.join(format!("{to}.json"));
                    if std::fs::symlink_metadata(&target).is_ok() {
                        return Err(crate::localized_format!("{preset} already exists", preset = to));
                    }
                    rename_without_replacing(&source, &target).map_err(|e| match e.kind() {
                        std::io::ErrorKind::AlreadyExists => crate::localized_format!("{preset} already exists", preset = to),
                        _ => e.to_string(),
                    })
                });
            app.plugin_browser.named = done.is_ok();
            app.plugin_browser.note = match &done {
                Ok(()) => crate::localized_format!("{from} renamed to {to}", from = from, to = to),
                Err(e) => crate::localized_format!("Could not rename the preset: {e}", e = e),
            };
            // Only a rename that happened moves the selection: a refused one leaves the preset Insert applies.
            // Only for this plugin's preset: another plugin's of the same name, selected meanwhile, stays as it is.
            let ours = app.plugin_browser.selected.as_deref() == Some(p.id.as_str());
            if done.is_ok() && ours && app.plugin_browser.selected_preset.as_deref() == Some(from.as_str()) {
                app.plugin_browser.selected_preset = Some(to);
            }
            app.plugin_browser.stale = true;
        }
        Ask::DeletePreset(i, name) => {
            let Some(p) = plugins.get(i) else { return };
            let done = crate::panels::preset_dir(app, &p.id)
                .ok_or_else(|| crate::localization::text("no presets folder").to_string())
                .and_then(|dir| crate::panels::preset_file(&dir, &name, true).map_err(|e| e.to_string()))
                .and_then(|file| std::fs::remove_file(file).map_err(|e| e.to_string()));
            app.plugin_browser.note = match &done {
                Ok(()) => crate::localized_format!("{preset} deleted", preset = name),
                Err(e) => crate::localized_format!("Could not delete the preset: {e}", e = e),
            };
            // Only a preset that is gone leaves the selection: one that couldn't be deleted is still what Insert applies.
            let ours = app.plugin_browser.selected.as_deref() == Some(p.id.as_str());
            if done.is_ok() && ours && app.plugin_browser.selected_preset.as_deref() == Some(name.as_str()) {
                app.plugin_browser.selected_preset = None;
            }
            app.plugin_browser.stale = true;
        }
    }
}

/// Moves `source` to `target` and never replaces a file that is already there, also one created after the caller looked
/// (see [`crate::panels::rename_preset`]).
fn rename_without_replacing(source: &std::path::Path, target: &std::path::Path) -> std::io::Result<()> {
    crate::panels::rename_preset(source, target)
}

/// Save the settings of the plugin's insert on the destination track as a user preset.
fn save_current(app: &mut SoundApp, p: &Plugin, name: &str) -> Result<String, String> {
    if p.format != "builtin" {
        return Err(crate::localization::text("saving a hosted plugin's settings as a preset isn't supported yet").to_string());
    }
    let (track, slot) = on_destination(app, &p.id).ok_or_else(|| crate::localization::text("the plugin isn't on the track").to_string())?;
    let params = app.engine.session().track(track).and_then(|t| t.mixer.inserts.get(slot)?.as_ref().map(|i| json!(i.params))).unwrap_or_default();
    let dir = crate::panels::preset_dir(app, &p.id).ok_or_else(|| crate::localization::text("user presets need the desktop app").to_string())?;
    let body = json!({"format": "soundcraft-plugin-preset", "plugin": p.id, "params": params});
    let clean = crate::panels::save_preset_as(&dir, name, &body)?;
    let _ = app.run("mix.insert_params", json!({"track": track.0, "slot": slot, "params": {}, "preset": clean}));
    Ok(crate::localized_format!("Saved preset {clean}", clean = clean))
}

#[cfg(test)]
mod tests {
    use crate::theme::Tokens;
    use serde_json::json;

    /// A host scan started outside the engine (the quick menu scans a host itself) has the open list read again.
    #[test]
    fn a_host_scan_started_outside_the_engine_reads_the_list_again() {
        // Adding a folder with no cached scan scans every root: of the test folders only, never the installed plugins.
        soundcraft_vst3_host::set_system_folders(false);
        let dir = std::env::temp_dir().join(format!("sc-browser-host-scan-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        super::refresh(&mut app);
        let read = app.plugin_browser.reads;
        super::refresh(&mut app);
        assert_eq!(app.plugin_browser.reads, read, "idle while nothing changed");
        soundcraft_vst3_host::add_search_dir(&dir);
        super::refresh(&mut app);
        assert!(app.plugin_browser.reads > read, "the scan has it read again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A first read under an agent's roots that leave the presets folder out isn't what the desktop keeps: the first
    /// read outside them lists the user's presets again, then stays idle.
    #[test]
    fn presets_hidden_by_an_agents_roots_come_back_on_the_desktop() {
        use soundcraft_engine::file_access::{AutomationRoots, confine};
        let base = std::env::temp_dir().join(format!("sc-browser-scoped-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (presets, elsewhere) = (base.join("presets"), base.join("agent"));
        let effect = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().id;
        let folder = presets.join(crate::preset_folder_name(effect));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(folder.join("Hall.json"), b"{\"params\": {}}").unwrap();
        let roots = AutomationRoots::new(&[elsewhere.as_path()], &[elsewhere.as_path()]).unwrap().unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(presets.clone());
        confine(Some(&roots), || super::refresh(&mut app));
        assert!(app.plugin_browser.presets.get(effect).is_none(), "the agent's roots leave the presets out");
        super::refresh(&mut app);
        let shown = app.plugin_browser.presets.get(effect).cloned().unwrap_or_default();
        assert!(shown.iter().any(|n| n == "Hall"), "the desktop lists the preset again: {shown:?}");
        let reads = app.plugin_browser.lists_read();
        super::refresh(&mut app);
        assert_eq!(app.plugin_browser.lists_read(), reads, "then idle");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// Two agents' roots aren't one scope: after a read under roots that leave the presets folder out, the first read
    /// under other roots that hold it lists the user's presets, then stays idle while those roots stay.
    #[test]
    fn a_second_agents_roots_list_the_presets_they_reach() {
        use soundcraft_engine::file_access::{AutomationRoots, confine};
        let base = std::env::temp_dir().join(format!("sc-browser-two-roots-presets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (presets, elsewhere) = (base.join("presets"), base.join("agent"));
        let effect = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().id;
        let folder = presets.join(crate::preset_folder_name(effect));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(folder.join("Hall.json"), b"{\"params\": {}}").unwrap();
        let first = AutomationRoots::new(&[elsewhere.as_path()], &[elsewhere.as_path()]).unwrap().unwrap();
        let second = AutomationRoots::new(&[presets.as_path()], &[elsewhere.as_path()]).unwrap().unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(presets.clone());
        confine(Some(&first), || super::refresh(&mut app));
        assert!(app.plugin_browser.presets.get(effect).is_none(), "the first agent's roots leave the presets out");
        confine(Some(&second), || super::refresh(&mut app));
        let shown = app.plugin_browser.presets.get(effect).cloned().unwrap_or_default();
        assert!(shown.iter().any(|n| n == "Hall"), "the second agent's roots reach the preset: {shown:?}");
        let reads = app.plugin_browser.lists_read();
        confine(Some(&second), || super::refresh(&mut app));
        assert_eq!(app.plugin_browser.lists_read(), reads, "then idle under the same roots");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// An insert, picked or dropped, whose Recent list couldn't be saved says so beside the result.
    #[test]
    fn an_insert_whose_recent_list_isnt_saved_says_so() {
        let base = std::env::temp_dir().join(format!("sc-browser-recent-unsaved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("a-file"), b"").unwrap();
        let mut engine = soundcraft_engine::Engine::default();
        // A settings folder that can't be made: its path runs through a file.
        engine.set_settings_dir(&base.join("a-file").join("settings"));
        let mut app = crate::SoundApp::new(engine, None, crate::Services::default());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        super::refresh(&mut app);
        let p = app.plugin_browser.plugins.iter().find(|p| !p.instrument()).unwrap().clone();
        assert!(super::insert(&mut app, &p, None));
        let note = app.plugin_browser.note.clone();
        assert!(note.contains("inserted") && note.contains("not saved"), "picked: {note}");
        let drag = super::PluginDrag { plugin: p.id.clone(), name: p.name.clone(), instrument: false };
        super::drop_plugin(&mut app, &drag, super::DropTarget::Track(soundcraft_model::TrackId(t)));
        let note = app.plugin_browser.note.clone();
        assert!(note.contains("inserted") && note.contains("not saved"), "dropped: {note}");
        assert_eq!(app.ui.status, note, "the status line says the same");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A preset setting that isn't a number is left out, as the insert menu leaves it out, and the rest still apply.
    #[test]
    fn a_preset_setting_that_isnt_a_number_is_left_out_and_the_rest_apply() {
        let dir = std::env::temp_dir().join(format!("sc-browser-preset-mixed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let info = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument && p.params.len() >= 2).unwrap();
        let (good, bad) = (&info.params[0], &info.params[1]);
        let value = f64::from(good.min + (good.max - good.min) / 2.0);
        let folder = dir.join(crate::preset_folder_name(info.id));
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("Mixed.json"), json!({"params": {good.id: value, bad.id: "loud"}}).to_string()).unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(dir.clone());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("mix.insert", json!({"track": t, "slot": 0, "plugin": info.id})).unwrap();
        let track = soundcraft_model::TrackId(t);
        assert!(super::apply_preset(&mut app, info.id, track, 0, "Mixed").is_ok(), "the number setting applies");
        let got = app.engine.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap().params[good.id];
        assert!((f64::from(got) - value).abs() < 1e-3, "{got} vs {value}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Save current refuses a hosted plugin and says why: a preset of its parameters alone would lose its own state.
    #[test]
    fn save_current_says_a_hosted_plugins_preset_isnt_supported() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let p = super::Plugin::from_value(&json!({"id": "clap:x", "name": "X", "format": "clap", "kind": "effect", "category": "eq"})).unwrap();
        let err = super::save_current(&mut app, &p, "Mine").unwrap_err();
        assert!(err.contains("isn't supported"), "{err}");
    }

    #[test]
    fn a_folder_named_like_a_preset_isnt_listed_as_one() {
        let dir = std::env::temp_dir().join(format!("sc-browser-preset-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let effect = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().id;
        let folder = dir.join(crate::preset_folder_name(effect));
        std::fs::create_dir_all(folder.join("Room.json")).unwrap();
        std::fs::write(folder.join("Hall.json"), b"{\"params\": {}}").unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(dir.clone());
        assert_eq!(super::user_presets(&app, effect), vec!["Hall".to_string()], "the Room.json folder is no preset");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_preset_of_a_built_in_plugin_loads_or_is_refused() {
        let dir = std::env::temp_dir().join(format!("sc-browser-damaged-preset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let info = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument && p.params.len() > 2).unwrap();
        let folder = dir.join(crate::preset_folder_name(info.id));
        std::fs::create_dir_all(&folder).unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(dir.clone());
        let track = app.run("track.new", json!({"kind": "audio"})).unwrap();
        let track = app.engine.session().tracks.last().map(|t| t.id).unwrap_or_else(|| panic!("no track: {track}"));
        app.run("mix.insert", json!({"track": track.0, "slot": 0, "plugin": info.id})).unwrap();
        let insert =
            |app: &crate::SoundApp| serde_json::to_value(app.engine.session().track(track).unwrap().mixer.inserts[0].as_ref().unwrap()).unwrap();
        let good: serde_json::Map<String, serde_json::Value> = info.params.iter().map(|p| (p.id.to_string(), json!(p.max))).collect();
        let good = json!({"params": good});
        // Without this, every file could be refused (a wrong folder, say) and the checks below would never run.
        std::fs::write(folder.join("Hall.json"), good.to_string()).unwrap();
        super::apply_preset(&mut app, info.id, track, 0, "Hall").unwrap();
        let before = insert(&app);
        let mut files: Vec<String> = Vec::new();
        let text = good.to_string();
        files.extend((0..text.len()).step_by(7).map(|n| text[..n].to_string()));
        let refused_from_here = files.len();
        for value in [json!(1e300), json!(-1e300), json!(null), json!("loud"), json!([])] {
            for p in info.params {
                let mut v = good.clone();
                v["params"][p.id] = value.clone();
                files.push(v.to_string());
            }
        }
        for (i, text) in files.iter().enumerate() {
            std::fs::write(folder.join("Hall.json"), text).unwrap();
            let loaded = super::apply_preset(&mut app, info.id, track, 0, "Hall");
            if i < refused_from_here {
                assert!(loaded.is_err(), "a preset cut short is refused: {text}");
                assert_eq!(insert(&app), before, "and leaves the plugin's settings alone");
            } else {
                // A value that isn't a number is replaced by the default, so none of these is refused.
                assert!(loaded.is_ok(), "a preset with a damaged value loads: {loaded:?} from {text}");
                let session = app.engine.session();
                let insert = session.track(track).unwrap().mixer.inserts[0].as_ref().unwrap();
                for p in info.params {
                    if let Some(v) = insert.params.get(p.id) {
                        assert!((p.min..=p.max).contains(v), "{} = {v} from {text}", p.id);
                    }
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_onto_an_existing_preset_keeps_the_one_selected() {
        let dir = std::env::temp_dir().join(format!("sc-browser-rename-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let plugin = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().id;
        let folder = dir.join(crate::preset_folder_name(plugin));
        std::fs::create_dir_all(&folder).unwrap();
        for name in ["Alpha", "Beta"] {
            std::fs::write(folder.join(format!("{name}.json")), b"{}").unwrap();
        }
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(dir.clone());
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        let i = app.plugin_browser.plugins.iter().position(|p| p.id == plugin).unwrap();
        app.plugin_browser.selected = Some(plugin.to_string());
        app.plugin_browser.selected_preset = Some("Alpha".into());
        super::act(&mut app, super::Ask::RenamePreset(i, "Alpha".into(), "Beta".into()));
        assert!(app.plugin_browser.note.contains("already exists"), "{}", app.plugin_browser.note);
        assert_eq!(app.plugin_browser.selected_preset.as_deref(), Some("Alpha"), "Insert still applies Alpha, not Beta");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rename_never_replaces_a_file_that_is_already_there() {
        let dir = std::env::temp_dir().join(format!("sc-browser-rename-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (from, to) = (dir.join("Alpha.json"), dir.join("Beta.json"));
        std::fs::write(&from, b"alpha").unwrap();
        std::fs::write(&to, b"beta").unwrap();
        let e = super::rename_without_replacing(&from, &to).unwrap_err();
        assert_eq!(e.kind(), std::io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&to).unwrap(), b"beta");
        assert!(from.exists(), "the refused rename leaves the old file");
        std::fs::remove_file(&to).unwrap();
        super::rename_without_replacing(&from, &to).unwrap();
        assert_eq!(std::fs::read(&to).unwrap(), b"alpha");
        assert!(!from.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn inserting_another_plugin_drops_the_preset_chosen_for_the_first() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        let first = app.plugin_browser.plugins.iter().position(|p| !p.instrument()).unwrap();
        let second = app.plugin_browser.plugins.iter().rposition(|p| !p.instrument()).unwrap();
        assert_ne!(first, second);
        super::act(&mut app, super::Ask::Select(first, Some("Alpha".into())));
        super::act(&mut app, super::Ask::Insert(second, None));
        assert_eq!(app.plugin_browser.selected_preset, None);
    }

    #[test]
    fn saved_marks_stay_in_the_window_when_a_refresh_cant_read_the_settings() {
        use serde_json::json;
        use soundcraft_engine::file_access::{AutomationRoots, confine};
        let dir = std::env::temp_dir().join(format!("sc-browser-held-marks-{}", std::process::id()));
        let agent = std::env::temp_dir().join(format!("sc-browser-held-marks-agent-{}", std::process::id()));
        for d in [&dir, &agent] {
            let _ = std::fs::remove_dir_all(d);
            std::fs::create_dir_all(d).unwrap();
        }
        let effect = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument).unwrap().id;
        std::fs::write(dir.join(soundcraft_engine::plugin_catalog::PREFS_FILE), json!({"favorites": [effect]}).to_string()).unwrap();
        let mut engine = soundcraft_engine::Engine::default();
        engine.set_settings_dir(&dir);
        let mut app = crate::SoundApp::new(engine, None, crate::Services::default());
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        let fav = |app: &crate::SoundApp| app.plugin_browser.plugins.iter().find(|p| p.id == effect).is_some_and(|p| p.favorite);
        assert!(fav(&app), "read unconfined, the favorite shows");
        let roots = AutomationRoots::new(&[agent.as_path()], &[agent.as_path()]).unwrap().unwrap();
        app.plugin_browser.stale = true;
        confine(Some(&roots), || super::refresh(&mut app));
        assert!(fav(&app), "a refresh during an agent's turn keeps the window's favorite");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&agent);
    }

    /// What a read under an agent's roots got isn't kept: the first frame outside them reads again, then stays idle.
    #[test]
    fn a_read_under_an_agents_roots_is_read_again_outside_them() {
        use soundcraft_engine::file_access::{AutomationRoots, confine};
        let dir = std::env::temp_dir().join(format!("sc-browser-scoped-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let roots = AutomationRoots::new(&[dir.as_path()], &[dir.as_path()]).unwrap().unwrap();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        confine(Some(&roots), || super::refresh(&mut app));
        let agents = app.plugin_browser.reads;
        super::refresh(&mut app);
        assert!(app.plugin_browser.reads > agents, "read again outside the roots");
        let again = app.plugin_browser.reads;
        super::refresh(&mut app);
        assert_eq!(app.plugin_browser.reads, again, "then idle");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_current_saves_the_aimed_slot_not_the_first_like_it() {
        use serde_json::json;
        let dir = std::env::temp_dir().join(format!("sc-browser-save-aimed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let info = soundcraft_dsp::plugins().iter().find(|p| !p.is_instrument && !p.params.is_empty()).unwrap();
        let param = info.params[0].id;
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(dir.clone());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [t], "start": 0, "end": 48_000})).unwrap();
        // The same effect in A and B, B's setting moved away from A's.
        for slot in [0, 1] {
            app.run("mix.insert", json!({"track": t, "plugin": info.id, "slot": slot})).unwrap();
        }
        let track = app.engine.session().tracks.iter().find(|tr| tr.name == "Voice").unwrap().id;
        let a = app.engine.session().track(track).unwrap().mixer.inserts[0]
            .as_ref()
            .unwrap()
            .params
            .get(param)
            .copied()
            .unwrap_or(info.params[0].default);
        let pi = &info.params[0];
        let moved = if (a - pi.max).abs() > 1e-3 { pi.max } else { pi.min };
        app.run("mix.insert_params", json!({"track": t, "slot": 1, "params": {param: moved}})).unwrap();
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        let p = app.plugin_browser.plugins.iter().find(|p| p.id == info.id).unwrap().clone();
        app.plugin_browser.open_for(super::Target::Insert(track, 1));
        super::save_current(&mut app, &p, "From B").unwrap();
        let text = std::fs::read_to_string(dir.join(crate::preset_folder_name(info.id)).join("From B.json")).unwrap();
        let saved: serde_json::Value = serde_json::from_str(&text).unwrap();
        let got = saved["params"][param].as_f64().unwrap() as f32;
        assert!((got - moved).abs() < 1e-4, "B's setting was saved, not A's: {got} vs {moved}");
        let a_slot = app.engine.session().track(track).unwrap().mixer.inserts[0].clone().unwrap();
        assert_ne!(a_slot.preset, "From B", "and A's preset label is untouched");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_browser_never_read_reads_on_its_first_refresh() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        // As when the layout restores the window open: nothing marked it stale, and the engine's count is unmoved.
        super::refresh(&mut app);
        assert!(!app.plugin_browser.plugins.is_empty(), "the first refresh lists the plugins");
        let reads = app.plugin_browser.lists_read();
        super::refresh(&mut app);
        assert_eq!(app.plugin_browser.lists_read(), reads, "and later idle refreshes stay cached");
    }

    /// An app with a selected track named Voice, the browser's list read.
    fn voice_app() -> (crate::SoundApp, soundcraft_model::TrackId) {
        use serde_json::json;
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.run("edit.select", json!({"tracks": [t], "start": 0, "end": 48_000})).unwrap();
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        (app, soundcraft_model::TrackId(t))
    }

    #[test]
    fn an_instrument_isnt_offered_a_destination_on_an_effect_slot_and_its_refusal_reaches_the_status_line() {
        let (mut app, t) = voice_app();
        app.plugin_browser.open_for(super::Target::Insert(t, 0));
        assert!(super::destination(&app, true).is_none(), "an instrument can't go in an insert slot: no Insert on…");
        assert!(super::destination(&app, false).is_some(), "an effect can");
        let synth = app.plugin_browser.plugins.iter().find(|p| p.instrument()).unwrap().clone();
        app.ui.status = "older message".into();
        assert!(!super::insert(&mut app, &synth, None));
        assert_eq!(app.ui.status, app.plugin_browser.note, "the refusal is in both places");
    }

    #[test]
    fn a_held_plugin_that_cant_be_loaded_again_keeps_the_browsers_target() {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &serde_json::json!({"name": "Voice"})).unwrap();
        engine.execute("track.new", &serde_json::json!({"name": "Keys", "kind": "instrument"})).unwrap();
        let [voice, keys] = [0, 1].map(|i| engine.session().tracks[i].id);
        engine.execute("mix.insert", &serde_json::json!({"track": voice.0, "slot": 2, "plugin": "gain"})).unwrap();
        engine.execute("mix.instrument", &serde_json::json!({"track": keys.0, "plugin": "sampler"})).unwrap();
        let missing = "au:no.such.plugin";
        let set_state = |engine: &mut soundcraft_engine::Engine, state: &str| {
            let s = engine.session_mut();
            let insert = s.track_mut(voice).unwrap().mixer.inserts[2].as_mut().unwrap();
            (insert.plugin, insert.state) = (missing.into(), Some(state.into()));
            let instrument = s.track_mut(keys).unwrap().instrument.as_mut().unwrap();
            (instrument.plugin, instrument.state) = (missing.into(), Some(state.into()));
        };
        set_state(&mut engine, "not base64!");
        let player = soundcraft_playback::Player::with_generations(engine.session_arc(), engine.state_generations(), &Default::default());
        let mut app = crate::SoundApp::new(engine, Some(player), crate::Services::default());
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        for (instrument, aimed) in [(false, super::Target::Insert(voice, 2)), (true, super::Target::Instrument(keys))] {
            let like = app.plugin_browser.plugins.iter().find(|p| p.instrument() == instrument).unwrap().clone();
            let held = super::Plugin { id: missing.into(), ..like };
            for (state, inserted, target) in [("not base64!", false, Some(aimed)), ("c3RhdGU=", true, None)] {
                set_state(&mut app.engine, state);
                app.plugin_browser.target = Some(aimed);
                assert_eq!(super::insert(&mut app, &held, None), inserted, "{state}: {}", app.plugin_browser.note);
                assert_eq!(app.plugin_browser.target, target, "{aimed:?}, {state}");
            }
        }
    }

    #[test]
    fn inserting_a_plain_line_clears_the_preset_picked_before() {
        let (mut app, _) = voice_app();
        let i = app.plugin_browser.plugins.iter().position(|p| !p.instrument()).unwrap();
        app.plugin_browser.selected_preset = Some("Alpha".into());
        super::act(&mut app, super::Ask::Insert(i, None));
        assert_eq!(app.plugin_browser.selected_preset, None, "the details button no longer carries Alpha");
    }

    #[test]
    fn a_rename_in_one_plugins_folder_leaves_another_plugins_selection() {
        let dir = std::env::temp_dir().join(format!("sc-browser-rename-scope-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let effects: Vec<&str> = soundcraft_dsp::plugins().iter().filter(|p| !p.is_instrument).map(|p| p.id).take(2).collect();
        for id in &effects {
            let folder = dir.join(crate::preset_folder_name(id));
            std::fs::create_dir_all(&folder).unwrap();
            std::fs::write(folder.join("Alpha.json"), b"{\"params\": {}}").unwrap();
        }
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.preset_dir = Some(dir.clone());
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        let first = app.plugin_browser.plugins.iter().position(|p| p.id == effects[0]).unwrap();
        // The other plugin, with a preset of the same name, is what is selected now.
        app.plugin_browser.selected = Some(effects[1].to_string());
        app.plugin_browser.selected_preset = Some("Alpha".into());
        super::act(&mut app, super::Ask::RenamePreset(first, "Alpha".into(), "Beta".into()));
        assert!(app.plugin_browser.note.contains("renamed"), "{}", app.plugin_browser.note);
        assert_eq!(app.plugin_browser.selected_preset.as_deref(), Some("Alpha"), "the other plugin's Alpha is still the one selected");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Text on a category colour stays readable in both themes.
    #[test]
    fn colours_stay_readable_in_both_themes() {
        for dark in [true, false] {
            let t = if dark { Tokens::DARK } else { Tokens::LIGHT };
            for c in super::CATEGORIES {
                let fill = super::tint(&t, c);
                let text = t.text_on(fill);
                assert!(
                    crate::theme::contrast_ratio(text, fill) >= 4.5,
                    "dark {dark}: {c} tile text {:.2}",
                    crate::theme::contrast_ratio(text, fill)
                );
            }
        }
    }

    /// In Light, the selected result's name is painted in the on-selection colour, the light text the accent needs.
    #[test]
    fn the_selected_line_is_painted_in_the_on_selection_colour_in_light() {
        use egui::epaint::Shape;
        let _palette = crate::theme::lock_test_palette();
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.run("ui.theme", serde_json::json!({"mode": "light"})).unwrap();
        app.run("window.plugin_browser", serde_json::json!({})).unwrap();
        // With no track to aim at, the browser opens on its instruments.
        let plugin = soundcraft_dsp::plugins().iter().find(|p| p.is_instrument).unwrap();
        app.plugin_browser.selected = Some(plugin.id.to_string());
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut crate::SoundApp| {
                    let ctx = ui.ctx().clone();
                    app.logic(&ctx);
                    app.ui(ui);
                },
                app,
            );
        h.run_steps(6);
        assert!(crate::theme::is_light());
        let painted: Vec<egui::Color32> = h
            .output()
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                Shape::Text(text) if text.galley.job.text == plugin.name => text.galley.job.sections.first().map(|f| f.format.color),
                _ => None,
            })
            .collect();
        let want = Tokens::LIGHT.on_selection;
        h.state_mut().run("ui.theme", serde_json::json!({"mode": "dark"})).unwrap();
        h.run_steps(2);
        assert!(painted.contains(&want), "the selected line's name is drawn in {want:?}; painted {painted:?}");
    }

    /// A running scan shows how far it got, and pressing Scan meanwhile says it instead of starting another.
    #[test]
    fn a_running_scan_shows_its_progress_and_isnt_started_twice() {
        use egui_kittest::kittest::Queryable;
        let app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        // Drawn without the app's own frame, which would take the engine's word that nothing runs.
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, false);
            })
            .with_size(egui::vec2(560.0, 600.0))
            .build_ui_state(|ui, app: &mut crate::SoundApp| super::show(app, ui), app);
        // Installed plugins can push a line out of view, where it has no node: search for the one measured below.
        h.state_mut().plugin_browser.search = "Drum Synth".into();
        h.state_mut().plugin_browser.scan = super::PluginScanStatus { running: true, done: 3, total: 10, ..Default::default() };
        h.run_steps(2);
        let progress = crate::mix_window::scanning_text(3, 10);
        assert!(h.query_by_label(&progress).is_some(), "shown, though the live region says nothing yet");
        h.get_by_label("Scan for new plugins").click();
        h.run_steps(2);
        assert_eq!(h.state().plugin_browser.note, progress, "said on asking");
        assert_eq!(h.query_all_by_label(&progress).count(), 2, "in the live region too");
        let drawn = |s: &egui::epaint::ClippedShape| matches!(&s.shape, egui::epaint::Shape::Text(t) if t.galley.job.text == progress);
        assert_eq!(h.output().shapes.iter().filter(|s| drawn(s)).count(), 1, "but drawn once");
        let head = |h: &egui_kittest::Harness<'_, crate::SoundApp>| h.get_by_label_contains("Drum Synth").rect().top();
        let during = head(&h);
        h.state_mut().plugin_browser.scan.running = false;
        h.state_mut().plugin_browser.note.clear();
        h.run_steps(2);
        assert_eq!(head(&h), during, "the list doesn't move when the progress goes");
        assert_eq!(h.state_mut().engine.plugin_scan_status().finished, 0, "no other scan ran");
    }

    /// A deferred Slot panel insert (`borrowed == true`) always restores the Browser's target even when both aimed at
    /// the same empty slot with `empty_only == false`, while the Browser's own pick still clears it.
    #[test]
    fn a_deferred_slot_panel_insert_keeps_the_browsers_matching_target() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", serde_json::json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(t);
        app.plugin_browser.stale = true;
        super::refresh(&mut app);
        let gain = app.plugin_browser.plugins.iter().find(|p| !p.instrument()).unwrap().clone();

        app.plugin_browser.target = Some(super::Target::Insert(track, 0));
        app.plugin_browser.empty_only = false;
        super::finish_deferred_insert(&mut app, Some(super::Target::Insert(track, 0)), false, true, &gain, None, Some(track));
        assert!(app.engine.session().track(track).unwrap().mixer.inserts[0].is_some());
        assert_eq!(app.plugin_browser.target, Some(super::Target::Insert(track, 0)));
        assert!(!app.plugin_browser.empty_only);

        app.plugin_browser.target = Some(super::Target::Insert(track, 1));
        app.plugin_browser.empty_only = false;
        super::finish_deferred_insert(&mut app, Some(super::Target::Insert(track, 1)), false, false, &gain, None, Some(track));
        assert!(app.engine.session().track(track).unwrap().mixer.inserts[1].is_some());
        assert_eq!(app.plugin_browser.target, None);
    }
}
