//! The slot panel: a narrow panel, docked as a tab beside Clips, that an empty insert slot brings to the front to fill
//! it. From the top:
//!
//! - the track and slot it fills (with no slot aimed at, it says so and inserts on the selected track's first free
//!   slot), and a close button;
//! - a search over plugin names, makers, categories and preset names, and chips for Favorites, Recent and one effect
//!   category;
//! - Group by (Category, Maker or A–Z) and the view (a list, or a grid two tiles across), both kept per user through
//!   `plugins.set_view`;
//! - the plugins in their groups, each group with a header that folds it and its count;
//! - Insert, and Full browser, which opens the Plugin Browser aimed at the same slot.
//!
//! It shares the Plugin Browser's list (read through `plugins.list` when either opens, never every frame), its marks
//! and its insert. Only effects are offered: an insert slot takes no instrument.
//!
//! Keyboard: the search field has focus when the panel opens. Down moves into the plugins; the arrows move between
//! them, Enter inserts, F marks a favorite, and Escape returns to the search. Results go to a live region.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::plugin_browser::{Plugin, Target, mark, refresh, slot_letter, tint};
use crate::plugin_manager::{category_label, chip, format_label};
use crate::theme::{Tokens, bold, regular};
use egui::{Color32, Key, Rect, Sense, Ui, pos2, vec2};
use serde_json::json;
use soundcraft_model::TrackId;
use std::collections::BTreeSet;
use std::sync::Arc;

/// How the plugins are grouped.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Group {
    #[default]
    Category,
    Maker,
    Az,
}

impl Group {
    const ALL: [Self; 3] = [Self::Maker, Self::Category, Self::Az];

    fn id(self) -> &'static str {
        match self {
            Self::Category => "category",
            Self::Maker => "maker",
            Self::Az => "az",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Category => "Category",
            Self::Maker => "Maker",
            Self::Az => "A–Z",
        }
    }
}

/// A list, or a grid two tiles across.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    List,
    Grid,
}

/// The panel's state. The grouping and view are the user's, read from `plugins.settings` when it opens.
#[derive(Debug, Clone, Default)]
pub struct SlotPanel {
    /// The slot being filled.
    pub slot: Option<(TrackId, usize)>,
    pub search: String,
    pub favorites: bool,
    pub recent: bool,
    /// One effect category, by catalog id.
    pub category: Option<String>,
    pub group: Group,
    pub view: View,
    /// Groups folded shut, by title.
    folded: BTreeSet<String>,
    didnt_load: crate::didnt_load::Fold,
    /// The selected plugin's id, and the preset line picked under it.
    pub selected: Option<String>,
    selected_preset: Option<String>,
    focus_search: crate::plugin_browser::SearchFocus,
    /// An item, a group heading or another control of the panel had egui's focus last frame: egui lets go of it on Escape
    /// before the panel sees the key.
    pub(crate) item_focused: bool,
    /// The last result or warning, read out by the live region.
    pub note: String,
    /// View settings this run couldn't save: the run-only warning stays until each is saved.
    unsaved: BTreeSet<String>,
    /// Aimed at a slot while docked behind another tab: the dock brings it to the front, in the window the click
    /// came from (`Some(Some(window))`), or the first that has the panel (`Some(None)`, a command with no pointer).
    pub(crate) reveal: Option<Option<egui::ViewportId>>,
    /// Incremented whenever the panel closes, opens, forgets its target, or changes target, so a failed queued pick
    /// does not restore an old target onto a newer panel state.
    target_gen: u64,
}

impl SlotPanel {
    /// Open the panel to fill a slot: read the list and the user's grouping and view, and put the keyboard in the
    /// search field.
    pub fn open_for(app: &mut SoundApp, track: TrackId, slot: usize) {
        Self::open(app, Some((track, slot)));
    }

    /// Open the panel from a click in the window drawing now: that window's panel comes forward and takes the keyboard.
    pub fn open_for_here(app: &mut SoundApp, ctx: &egui::Context, track: TrackId, slot: usize) {
        Self::open(app, Some((track, slot)));
        app.plugin_slot.reveal = Some(Some(ctx.viewport_id()));
        app.plugin_slot.focus_search.here(ctx);
    }

    pub(crate) fn bump_target_gen(&mut self) {
        self.target_gen = self.target_gen.wrapping_add(1);
    }

    /// Close the panel and clear its target so older queued picks cannot retarget a later opening.
    pub(crate) fn close(app: &mut SoundApp) {
        app.plugin_slot.slot = None;
        app.plugin_slot.bump_target_gen();
        app.ui.show_plugin_slot = false;
    }

    /// The document was replaced: the slot aimed at belongs to the old session.
    pub fn forget_target(&mut self) {
        self.slot = None;
        self.bump_target_gen();
        self.selected = None;
        self.selected_preset = None;
    }

    /// The panel was put back by docking (not opened for a slot): aimed at none, with the saved grouping and view.
    /// The dock already shows it, so nothing is brought to the front.
    pub(crate) fn put_back(app: &mut SoundApp) {
        Self::open(app, None);
        app.plugin_slot.reveal = None;
    }

    /// Open the panel aimed at `slot`, or at none (an insert then goes on the selected track's first free slot).
    pub fn open(app: &mut SoundApp, slot: Option<(TrackId, usize)>) {
        let s = &mut app.plugin_slot;
        s.slot = slot;
        s.bump_target_gen();
        s.reveal = Some(None);
        s.selected = None;
        s.selected_preset = None;
        s.note.clear();
        s.focus_search.anywhere();
        app.plugin_browser.stale = true;
        if let Ok(v) = app.run("plugins.settings", json!({})) {
            let s = &mut app.plugin_slot;
            s.group = match v["views"]["slot_group"].as_str() {
                Some("maker") => Group::Maker,
                Some("az") => Group::Az,
                _ => Group::Category,
            };
            s.view = if v["views"]["slot_view"] == "grid" { View::Grid } else { View::List };
        }
        app.ui.show_plugin_slot = true;
    }
}

/// The search field's id.
pub fn search_id() -> egui::Id {
    egui::Id::unique("soundcraft-plugin-slot-search")
}

/// A plugin's (or a preset line's) id in the panel.
pub fn item_id(plugin: &str, preset: Option<&str>) -> egui::Id {
    egui::Id::unique(("soundcraft-plugin-slot-item", plugin, preset))
}

/// One group: its title and its plugins (by index into the shared list), each with the presets the search matched.
struct Section {
    title: String,
    items: Vec<(usize, Vec<String>)>,
}

/// The effects the chips and the search let through, grouped.
fn sections(s: &SlotPanel, plugins: &[Plugin], recent: &[String], presets: &std::collections::BTreeMap<String, Vec<String>>) -> Vec<Section> {
    let needle = s.search.trim().to_lowercase();
    let mut kept: Vec<(usize, Vec<String>)> = Vec::new();
    for (i, p) in plugins.iter().enumerate() {
        if p.hidden || p.instrument() {
            continue;
        }
        if (s.favorites && !p.favorite) || (s.recent && !recent.contains(&p.id)) || s.category.as_ref().is_some_and(|c| c != &p.category) {
            continue;
        }
        let matched: Vec<String> = if needle.is_empty() {
            Vec::new()
        } else {
            presets.get(&p.id).into_iter().flatten().filter(|n| n.to_lowercase().contains(&needle)).cloned().collect()
        };
        if needle.is_empty() || p.matches(&needle) || !matched.is_empty() {
            kept.push((i, matched));
        }
    }
    let title = |p: &Plugin| match s.group {
        Group::Category => crate::localization::text(category_label(&p.category)).to_string(),
        Group::Maker => p.vendor.clone(),
        Group::Az => p.name.chars().next().filter(char::is_ascii_alphabetic).map_or_else(|| "#".to_string(), |c| c.to_ascii_uppercase().to_string()),
    };
    let mut out: Vec<Section> = Vec::new();
    for (i, matched) in kept {
        let t = title(&plugins[i]);
        match out.iter_mut().find(|g| g.title == t) {
            Some(g) => g.items.push((i, matched)),
            None => out.push(Section { title: t, items: vec![(i, matched)] }),
        }
    }
    out.sort_by_cached_key(|g| g.title.to_lowercase());
    out
}

/// What the panel asked for this frame, done once it is drawn.
enum Ask {
    Select(usize, Option<String>),
    Insert(usize, Option<String>),
    Favorite(usize),
    Group(Group),
    View(View),
    Fold(String),
    FullBrowser,
    /// The Plugin Manager, with the files that didn't load.
    Failed,
    ControlFocused,
    Close,
}

/// Where the panel was drawn: the window and the pass, so a closed panel is not taken for an open one.
type Shown = (egui::ViewportId, u64, Rect);

/// Where the panel is in this pass of the current window, if it is on show there.
pub(crate) fn shown_at(ctx: &egui::Context) -> Option<Rect> {
    let (viewport, pass, rect) = ctx.data(|d| d.get_temp::<Shown>(egui::Id::unique("plugin_slot_shown")))?;
    (viewport == ctx.viewport_id() && pass == ctx.cumulative_pass_nr()).then_some(rect)
}

/// The panel's contents.
pub(crate) fn show(app: &mut SoundApp, ui: &mut Ui) {
    let t = Tokens::current();
    let aim = app.plugin_slot.slot;
    refresh(app);
    let mut asks: Vec<Ask> = Vec::new();
    let rect = ui.available_rect_before_wrap();
    let shown: Shown = (ui.ctx().viewport_id(), ui.ctx().cumulative_pass_nr(), rect);
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("plugin_slot_shown"), shown));
    let header = Rect::from_min_size(rect.min, vec2(rect.width(), 40.0));
    let footer = Rect::from_min_max(pos2(rect.min.x, rect.max.y - 52.0), rect.max);
    let body = Rect::from_min_max(pos2(rect.min.x, header.max.y), pos2(rect.max.x, footer.min.y));
    let failed = Arc::clone(&app.plugin_browser.failed);
    let note = app.plugin_slot.didnt_load.area(body, &failed);
    let body = Rect::from_min_max(body.min, pos2(body.max.x, note.min.y));
    let p = ui.painter();
    p.rect_filled(header, 0.0, t.panel_bg2);
    p.hline(rect.x_range(), header.max.y, egui::Stroke::new(1.0, t.border));
    p.rect_filled(footer, 0.0, t.panel_bg2);
    p.hline(rect.x_range(), footer.min.y, egui::Stroke::new(1.0, t.border));
    ui.scope_builder(egui::UiBuilder::new().max_rect(header.shrink2(vec2(12.0, 4.0))), |ui| title_bar(app, ui, &t, aim, &mut asks));
    ui.scope_builder(egui::UiBuilder::new().max_rect(body.shrink2(vec2(12.0, 10.0))), |ui| contents(app, ui, &t, &mut asks));
    if !failed.is_empty() {
        ui.painter().hline(rect.x_range(), note.min.y, egui::Stroke::new(1.0, t.border));
        ui.scope_builder(egui::UiBuilder::new().max_rect(note.shrink2(vec2(12.0, 6.0))), |ui| {
            let (manager, controls) = app.plugin_slot.didnt_load.show(ui, &failed);
            controls.iter().for_each(|control| note_focus(&mut asks, control));
            if manager {
                asks.push(Ask::Failed);
            }
        });
    }
    ui.scope_builder(egui::UiBuilder::new().max_rect(footer.shrink2(vec2(12.0, 10.0))), |ui| buttons(app, ui, &t, &mut asks));
    app.plugin_slot.item_focused |= control_focused(ui, rect);
    ui.allocate_rect(rect, Sense::hover());
    for ask in asks {
        act(app, ask);
    }
}

/// The dock holds egui focus on behalf of its Craft controls. Its rectangle covers the whole
/// workspace, so remember the actual component before Escape releases the keyboard.
fn note_focus(asks: &mut Vec<Ask>, response: &egui::Response) {
    if craft_ui::runtime::focus::is_focused(&response.ctx, response.id) {
        asks.push(Ask::ControlFocused);
    }
}

/// Whether something in the panel's `rect` other than the search field has the keyboard.
fn control_focused(ui: &Ui, rect: Rect) -> bool {
    let focused = ui.ctx().memory(egui::Memory::focused).filter(|&id| id != search_id());
    focused.and_then(|id| ui.ctx().read_response(id)).is_some_and(|r| r.layer_id == ui.layer_id() && rect.contains(r.rect.center()))
}

/// The slot being filled (or where an insert goes with none aimed at), and the close button.
fn title_bar(app: &SoundApp, ui: &mut Ui, t: &Tokens, aim: Option<(TrackId, usize)>, asks: &mut Vec<Ask>) {
    let track_name = |id: TrackId| app.engine.session().track(id).map(|t| t.name.clone()).unwrap_or_default();
    ui.horizontal_centered(|ui| {
        match aim {
            Some((track, slot)) => {
                ui.caption(egui::RichText::new(track_name(track)).font(bold(13.0)).color(t.text));
                let where_ = crate::localized_format!("· Insert {slot}", slot = slot_letter(slot));
                ui.caption(egui::RichText::new(where_).font(regular(13.0)).color(t.text_dim));
            }
            None => {
                let note = match app.engine.target_tracks().first() {
                    Some(&id) => crate::localized_format!("No slot picked: inserts on {track}'s first free slot", track = track_name(id)),
                    None => crate::localization::text("No slot picked: select a track, or click an empty insert slot").to_string(),
                };
                ui.add(crate::controls::Caption::new(egui::RichText::new(note).font(regular(12.5)).color(t.text_dim)).truncate());
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let close = ui.add(crate::controls::Action::new(egui::RichText::new("×").font(regular(18.0))).frame(false).min_size(vec2(32.0, 32.0)));
            close.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localization::text("Close")));
            note_focus(asks, &close);
            if close.clicked() {
                asks.push(Ask::Close);
            }
        });
    });
}

/// A segmented switch: each choice a radio button, the chosen one filled.
fn segment(ui: &mut Ui, t: &Tokens, label: &str, on: bool, icon: Option<View>) -> egui::Response {
    let size = if icon.is_some() {
        vec2(30.0, 24.0)
    } else {
        vec2(ui.fonts_mut(|f| f.layout_no_wrap(label.to_string(), regular(12.0), t.text).size().x) + 20.0, 24.0)
    };
    let (r, resp) = ui.allocate_exact_size(size, Sense::click());
    let (fill, fg) = if on {
        (t.accent, t.on_selection)
    } else if resp.hovered() {
        (t.button_hi, t.text)
    } else {
        (Color32::TRANSPARENT, t.text)
    };
    ui.painter().rect_filled(r, 4.0, fill);
    match icon {
        Some(View::List) => {
            for k in 0..3 {
                let y = r.center().y - 4.0 + k as f32 * 4.0;
                ui.painter().hline(r.center().x - 6.0..=r.center().x + 6.0, y, egui::Stroke::new(1.6, fg));
            }
        }
        Some(View::Grid) => {
            for (dx, dy) in [(-3.5, -3.5), (3.5, -3.5), (-3.5, 3.5), (3.5, 3.5)] {
                let c = r.center() + vec2(dx, dy);
                ui.painter().rect_stroke(Rect::from_center_size(c, vec2(5.0, 5.0)), 1.0, egui::Stroke::new(1.4, fg), egui::StrokeKind::Middle);
            }
        }
        None => {
            ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, label, regular(12.0), fg);
        }
    }
    // On the selected segment's accent fill, the focus ring takes the on-selection colour so it still shows.
    if resp.has_focus() {
        ui.painter().rect_stroke(r, 4.0, egui::Stroke::new(1.5, if on { t.on_selection } else { t.accent }), egui::StrokeKind::Inside);
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, true, on, label));
    resp
}

/// The search, the chips, the switches and the grouped plugins.
fn contents(app: &mut SoundApp, ui: &mut Ui, t: &Tokens, asks: &mut Vec<Ask>) {
    ui.spacing_mut().item_spacing = vec2(6.0, 8.0);
    let field = egui::TextEdit::singleline(&mut app.plugin_slot.search)
        .id(search_id())
        .hint_text(crate::localization::text("Search plugins and presets"))
        .desired_width(f32::INFINITY);
    let search = crate::widgets::named_text_field(ui.add(field), crate::localization::text("Search plugins and presets"));
    if app.plugin_slot.focus_search.take(ui.ctx()) {
        search.request_focus();
    }
    let plugins = Arc::clone(&app.plugin_browser.plugins);
    let recent = Arc::clone(&app.plugin_browser.recent);
    let presets = Arc::clone(&app.plugin_browser.presets);
    if search.changed() {
        // The list changes away from the field that has the keyboard: say how many match.
        let n: usize = sections(&app.plugin_slot, &plugins, &recent, &presets).iter().map(|g| g.items.len()).sum();
        app.plugin_slot.note = crate::plugin_manager::match_count(n);
    }
    let s = &mut app.plugin_slot;
    // An entry of the open Category list has the keyboard: the list is drawn over the panel, on a layer of its own.
    let mut entry_focused = false;
    ui.horizontal(|ui| {
        if chip(ui, t, &format!("★ {}", crate::localization::text("Favorites")), s.favorites) {
            s.favorites = !s.favorites;
        }
        if chip(ui, t, crate::localization::text("Recent"), s.recent) {
            s.recent = !s.recent;
        }
        let shown = s
            .category
            .as_deref()
            .map_or_else(|| crate::localization::text("Effects").to_string(), |c| crate::localization::text(category_label(c)).to_string());
        let mut categories: Vec<&str> = plugins.iter().filter(|p| !p.hidden && !p.instrument()).map(|p| p.category.as_str()).collect();
        categories.sort_unstable();
        categories.dedup();
        let category = crate::controls::Picker::new("soundcraft-plugin-slot-category").selected_text(shown).show_ui(ui, |ui| {
            ui.visuals_mut().selection.stroke.color = t.on_selection;
            entry_focused |= ui.choose(&mut s.category, None, crate::localization::text("All effects")).has_focus();
            for c in categories {
                entry_focused |= ui.choose(&mut s.category, Some(c.to_string()), crate::localization::text(category_label(c))).has_focus();
            }
        });
        note_focus(asks, &category.response);
        category.response.accessible_name(crate::localization::text("Category"));
    });
    let (group, view) = (s.group, s.view);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = vec2(2.0, 0.0);
        ui.caption(egui::RichText::new(crate::localization::text("Group by")).font(regular(11.5)).color(t.text_dim));
        egui::Frame::new().fill(t.panel_bg2).corner_radius(6.0).inner_margin(2.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                for g in Group::ALL {
                    if segment(ui, t, crate::localization::text(g.label()), group == g, None).clicked() {
                        asks.push(Ask::Group(g));
                    }
                }
            });
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            egui::Frame::new().fill(t.panel_bg2).corner_radius(6.0).inner_margin(2.0).show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Laid out right to left inside: Grid first puts List on the left.
                    if segment(ui, t, crate::localization::text("Grid view"), view == View::Grid, Some(View::Grid)).clicked() {
                        asks.push(Ask::View(View::Grid));
                    }
                    if segment(ui, t, crate::localization::text("List view"), view == View::List, Some(View::List)).clicked() {
                        asks.push(Ask::View(View::List));
                    }
                });
            });
        });
    });

    // The live region: results and warnings are read out when they change.
    let note = ui.add(crate::controls::report_text(egui::RichText::new(app.plugin_slot.note.as_str()).color(t.text_dim).font(regular(11.0))));
    ui.ctx().accesskit_node_builder(note.id, |node| node.set_live(egui::accesskit::Live::Polite));
    ui.painter().hline(ui.max_rect().x_range(), ui.cursor().min.y - 4.0, egui::Stroke::new(1.0, t.border));

    let groups = sections(&app.plugin_slot, &plugins, &recent, &presets);
    // A search or filter that no longer shows the selected plugin (or the preset line picked under it) takes the pick
    // back: Insert only acts on what the panel shows.
    let s = &mut app.plugin_slot;
    let shown = s.selected.as_ref().and_then(|id| groups.iter().flat_map(|g| &g.items).find(|(i, _)| &plugins[*i].id == id));
    match shown {
        None => (s.selected, s.selected_preset) = (None, None),
        Some((_, matched)) if s.selected_preset.as_ref().is_some_and(|n| !matched.contains(n)) => s.selected_preset = None,
        Some(_) => {}
    }
    let s = &app.plugin_slot;
    if groups.is_empty() {
        let why = if s.recent { "Nothing inserted lately." } else { "No plugins match." };
        ui.caption(egui::RichText::new(crate::localization::text(why)).color(t.text_dim));
    }
    // The items in the order the keyboard walks them, as they are drawn: in the list each plugin then its matched
    // presets; in the grid a pair of tiles, then the presets of both.
    let mut order: Vec<(usize, Option<String>)> = Vec::new();
    for g in groups.iter().filter(|g| !s.folded.contains(&g.title)) {
        let per = if s.view == View::List { 1 } else { 2 };
        for run in g.items.chunks(per) {
            order.extend(run.iter().map(|(i, _)| (*i, None)));
            order.extend(run.iter().flat_map(|(i, presets)| presets.iter().map(move |n| (*i, Some(n.clone())))));
        }
    }
    let selected_at = order.iter().position(|(i, pr)| Some(&plugins[*i].id) == s.selected.as_ref() && pr == &s.selected_preset);
    let focused = ui.ctx().memory(|m| order.iter().position(|(i, pr)| m.has_focus(item_id(&plugins[*i].id, pr.as_deref()))));
    let (down, enter, f, esc) =
        ui.input(|i| (i.key_pressed(Key::ArrowDown), i.key_pressed(Key::Enter), i.key_pressed(Key::F), i.key_pressed(Key::Escape)));
    let mut want = None;
    if search.has_focus() && down && !order.is_empty() {
        want = Some(selected_at.unwrap_or(0));
        asks.push(Ask::Select(order[want.unwrap_or(0)].0, order[want.unwrap_or(0)].1.clone()));
    }
    if let Some(at) = focused {
        let (i, pr) = &order[at];
        if Some(at) != selected_at {
            asks.push(Ask::Select(*i, pr.clone()));
        } else if enter {
            asks.push(Ask::Insert(*i, pr.clone()));
        } else if f {
            asks.push(Ask::Favorite(*i));
        }
    }
    let panel_has_keys = focused.is_some() || app.plugin_slot.item_focused;
    if panel_has_keys && (esc || crate::widgets::fresh_press(ui.ctx(), |key, _| key == Key::Escape)) {
        app.plugin_slot.focus_search.here(ui.ctx());
    }
    app.plugin_slot.item_focused = entry_focused || focused.is_some() || ui.ctx().memory(|m| groups.iter().any(|g| m.has_focus(group_id(&g.title))));
    let s = &app.plugin_slot;
    let want = want.map(|w| item_id(&plugins[order[w].0].id, order[w].1.as_deref()));
    let thumbs = &mut app.plugin_browser.thumbs;
    let mut cx = Cx { t, s, want, asks, thumbs };
    // The items the keyboard has or asks for are always laid out, wherever they are scrolled to.
    let focused = focused.map(|at| item_id(&plugins[order[at].0].id, order[at].1.as_deref()));
    let kept = |id: egui::Id| want == Some(id) || focused == Some(id);
    egui::ScrollArea::vertical().id_salt("soundcraft-plugin-slot-list").auto_shrink([false, false]).show_viewport(ui, |ui, view| {
        ui.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let mut cull = Cull { top: view.min.y - CULL_MARGIN, bottom: view.max.y + CULL_MARGIN, y: 0.0, skipped: 0.0 };
        for g in &groups {
            let open = !s.folded.contains(&g.title);
            let head = group_id(&g.title);
            if cull.draw(ui, GROUP_HEIGHT, ui.ctx().memory(|m| m.has_focus(head))) {
                let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), GROUP_HEIGHT), Sense::hover());
                let resp = ui.interact(r, head, Sense::click());
                let count = crate::localized_format!("· {n}", n = g.items.len());
                let p = ui.painter();
                // The fold arrow, drawn: pointing down when the group is open, right when folded.
                let c = pos2(r.min.x + 5.0, r.max.y - 9.0);
                let arrow = if open {
                    vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 3.0)]
                } else {
                    vec![c + vec2(-2.5, -4.0), c + vec2(3.0, 0.0), c + vec2(-2.5, 4.0)]
                };
                p.add(egui::Shape::convex_polygon(arrow, t.text_dim, egui::Stroke::NONE));
                let title = p.text(pos2(r.min.x + 14.0, r.max.y - 9.0), egui::Align2::LEFT_CENTER, g.title.to_uppercase(), bold(11.0), t.text_dim);
                p.text(pos2(title.max.x + 6.0, r.max.y - 9.0), egui::Align2::LEFT_CENTER, count, regular(11.0), t.text_dim);
                if resp.has_focus() {
                    p.rect_stroke(r, 2.0, egui::Stroke::new(1.5, t.accent), egui::StrokeKind::Inside);
                }
                let spoken = crate::localized_format!("{group}, {n} plugins", group = g.title, n = g.items.len());
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &spoken));
                let _ = ui.ctx().accesskit_node_builder(resp.id, |node| node.set_expanded(open));
                if resp.clicked() {
                    cx.asks.push(Ask::Fold(g.title.clone()));
                }
            }
            if !open {
                continue;
            }
            cull.gap(4.0);
            match s.view {
                View::List => {
                    for (i, matched) in &g.items {
                        let p = &plugins[*i];
                        let sub = if s.group == Group::Maker {
                            crate::localization::text(category_label(&p.category)).to_string()
                        } else {
                            p.vendor.clone()
                        };
                        if cull.draw(ui, ROW_HEIGHT, kept(item_id(&p.id, None))) {
                            row(ui, &mut cx, p, *i, None, &sub);
                        }
                        for name in matched {
                            if cull.draw(ui, PRESET_HEIGHT, kept(item_id(&p.id, Some(name)))) {
                                row(ui, &mut cx, p, *i, Some(name), "");
                            }
                        }
                    }
                }
                View::Grid => {
                    for pair in g.items.chunks(2) {
                        if cull.draw(ui, TILE_HEIGHT, pair.iter().any(|(i, _)| kept(item_id(&plugins[*i].id, None)))) {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                                let w = (ui.available_width() - 8.0) / 2.0;
                                for (i, _) in pair {
                                    tile(ui, &mut cx, &plugins[*i], *i, w);
                                }
                            });
                        }
                        // The presets the search matched stay lines under their tiles, so they can still be picked.
                        // Named after their plugin, which isn't beside them as in the list.
                        for (i, matched) in pair {
                            for name in matched {
                                if cull.draw(ui, PRESET_HEIGHT, kept(item_id(&plugins[*i].id, Some(name)))) {
                                    row(ui, &mut cx, &plugins[*i], *i, Some(name), &plugins[*i].name);
                                }
                            }
                        }
                        cull.gap(8.0);
                    }
                }
            }
        }
        cull.finish(ui);
    });
}

/// How far past the visible part items are still laid out, so the keyboard's next item (a neighbouring tile, or a line
/// under it) is there to take the focus.
const CULL_MARGIN: f32 = 120.0;
const GROUP_HEIGHT: f32 = 28.0;
const ROW_HEIGHT: f32 = 32.0;
const PRESET_HEIGHT: f32 = 26.0;
const TILE_HEIGHT: f32 = 112.0;

/// A group heading's id.
fn group_id(title: &str) -> egui::Id {
    egui::Id::unique(("soundcraft-plugin-slot-group", title))
}

/// Lays out only the items in view. Everything is fixed in height and touches the next, so an item left out is a gap of
/// its height, and the scroll area measures the whole list without drawing it.
struct Cull {
    top: f32,
    bottom: f32,
    /// Where the next item starts, in the list's own coordinates.
    y: f32,
    /// Height of what was left out since the last item drawn.
    skipped: f32,
}

impl Cull {
    /// Whether to draw an item of height `h` (always when `keep`); the caller draws it only when this says so.
    fn draw(&mut self, ui: &mut Ui, h: f32, keep: bool) -> bool {
        let on = keep || (self.y + h >= self.top && self.y <= self.bottom);
        self.y += h;
        if on {
            self.finish(ui);
        } else {
            self.skipped += h;
        }
        on
    }

    /// Empty space of height `h` between items.
    fn gap(&mut self, h: f32) {
        self.y += h;
        self.skipped += h;
    }

    /// Spends the space left out so far.
    fn finish(&mut self, ui: &mut Ui) {
        if self.skipped > 0.0 {
            ui.add_space(self.skipped);
            self.skipped = 0.0;
        }
    }
}

/// Clicks and keys shared by a list row and a grid tile.
fn pointer(resp: &egui::Response, i: usize, preset: Option<&str>, star: Option<Rect>, asks: &mut Vec<Ask>) {
    let on_star = star.is_some_and(|s| resp.clicked() && resp.interact_pointer_pos().is_some_and(|pos| s.contains(pos)));
    if on_star {
        asks.push(Ask::Favorite(i));
    } else if resp.double_clicked() {
        asks.push(Ask::Insert(i, preset.map(str::to_string)));
    } else if resp.clicked() {
        asks.push(Ask::Select(i, preset.map(str::to_string)));
    }
}

/// What a screen reader hears for a plugin or a preset line.
fn spoken(p: &Plugin, preset: Option<&str>) -> String {
    match preset {
        Some(preset) => crate::localized_format!("{plugin} preset {preset}, {details}", plugin = p.name, preset = preset, details = p.details()),
        None if p.favorite => crate::localized_format!("{plugin}, {details}, favorite", plugin = p.name, details = p.details()),
        None => crate::localized_format!("{plugin}, {details}", plugin = p.name, details = p.details()),
    }
}

/// What a row or tile needs from the panel: the theme, the state, the item the keyboard asked for, and the asks.
struct Cx<'a> {
    t: &'a Tokens,
    s: &'a SlotPanel,
    want: Option<egui::Id>,
    asks: &'a mut Vec<Ask>,
    /// The plugins' kept pictures, for grid tiles.
    thumbs: &'a mut crate::plugin_thumbnails::Thumbs,
}

/// A list row: the category swatch, the name and `sub` (the maker or category). A preset line names the preset, and
/// its plugin when `sub` gives one (under a grid tile).
fn row(ui: &mut Ui, cx: &mut Cx<'_>, p: &Plugin, i: usize, preset: Option<&str>, sub: &str) {
    let (t, s, want) = (cx.t, cx.s, cx.want);
    let id = item_id(&p.id, preset);
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), if preset.is_some() { PRESET_HEIGHT } else { ROW_HEIGHT }), Sense::hover());
    let resp = ui.interact(r, id, Sense::click());
    if want == Some(id) {
        resp.request_focus();
    }
    if want == Some(id) || resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    let on = s.selected.as_ref() == Some(&p.id) && s.selected_preset.as_deref() == preset;
    let (fg, dim) = if on { (t.on_selection, t.on_selection) } else { (t.text, t.text_dim) };
    if on {
        ui.painter().rect_filled(r, 4.0, t.accent);
    } else if resp.hovered() {
        ui.painter().rect_filled(r, 4.0, t.button_hi);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(r.shrink(1.0), 4.0, egui::Stroke::new(1.5, if on { t.on_selection } else { t.accent }), egui::StrokeKind::Inside);
    }
    let painter = ui.painter().with_clip_rect(r);
    match preset {
        None => {
            let swatch = Rect::from_center_size(pos2(r.min.x + 13.0, r.center().y), vec2(10.0, 10.0));
            painter.rect_filled(swatch, 2.0, tint(t, &p.category));
            let sub_rect = painter.text(pos2(r.max.x - 8.0, r.center().y), egui::Align2::RIGHT_CENTER, sub, regular(12.0), dim);
            ui.painter().with_clip_rect(Rect::from_min_max(r.min, pos2(sub_rect.min.x - 8.0, r.max.y))).text(
                pos2(swatch.max.x + 8.0, r.center().y),
                egui::Align2::LEFT_CENTER,
                &p.name,
                bold(12.5),
                fg,
            );
        }
        Some(name) => {
            let label = preset_line((!sub.is_empty()).then_some(sub), name);
            painter.text(pos2(r.min.x + 26.0, r.center().y), egui::Align2::LEFT_CENTER, label, regular(12.0), dim);
        }
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, on, spoken(p, preset)));
    pointer(&resp, i, preset, None, cx.asks);
}

/// The text of a preset line: under its tile in grid view it names its plugin, which isn't beside it.
fn preset_line(plugin: Option<&str>, preset: &str) -> String {
    match plugin {
        Some(plugin) => crate::localized_format!("· {plugin} preset: {preset}", plugin = plugin, preset = preset),
        None => crate::localized_format!("· preset: {preset}", preset = preset),
    }
}

/// A grid tile: a block in the category's colour with the favorite star and the format, then the name and maker.
fn tile(ui: &mut Ui, cx: &mut Cx<'_>, p: &Plugin, i: usize, width: f32) {
    let (t, s, want) = (cx.t, cx.s, cx.want);
    let id = item_id(&p.id, None);
    let (r, _) = ui.allocate_exact_size(vec2(width, TILE_HEIGHT), Sense::hover());
    let resp = ui.interact(r, id, Sense::click());
    if want == Some(id) {
        resp.request_focus();
    }
    if want == Some(id) || resp.gained_focus() {
        resp.scroll_to_me(None);
    }
    let on = s.selected.as_ref() == Some(&p.id) && s.selected_preset.is_none();
    let block = Rect::from_min_size(r.min, vec2(width, 72.0));
    // Read only for a tile on screen: tiles scrolled out of view load nothing.
    let picture = p.thumbnail.as_deref().filter(|_| ui.is_rect_visible(block)).and_then(|path| cx.thumbs.get(ui.ctx(), path));
    let painter = ui.painter();
    let fill = tint(t, &p.category);
    // The plugin's own window when a thumbnail was captured, else the category's colour.
    match &picture {
        Some(tex) => crate::plugin_thumbnails::paint(painter, block, tex, 6.0),
        None => {
            painter.rect_filled(block, 6.0, fill);
        }
    }
    if on {
        painter.rect_stroke(block, 6.0, egui::Stroke::new(2.5, t.accent), egui::StrokeKind::Outside);
    } else if resp.hovered() {
        painter.rect_stroke(block, 6.0, egui::Stroke::new(1.5, t.button_hi), egui::StrokeKind::Outside);
    }
    if resp.has_focus() {
        painter.rect_stroke(block.expand(3.0), 8.0, egui::Stroke::new(1.5, t.text), egui::StrokeKind::Outside);
    }
    let star = Rect::from_center_size(pos2(block.max.x - 12.0, block.min.y + 12.0), vec2(22.0, 22.0));
    // Filled or hollow says whether it is a favorite; the colour only has to read on the tile. Over a
    // picture it sits on a chip of the panel's colour, as the format badge does.
    let star_on = if picture.is_some() {
        painter.circle_filled(star.center(), 10.0, t.panel_bg);
        t.text
    } else {
        t.text_on(fill)
    };
    painter.text(star.center(), egui::Align2::CENTER_CENTER, if p.favorite { "★" } else { "☆" }, regular(15.0), star_on);
    let badge_text = crate::localization::text(format_label(&p.format)).to_uppercase();
    let g = painter.layout_no_wrap(badge_text, bold(10.0), t.text);
    let badge = Rect::from_min_size(pos2(block.min.x + 6.0, block.max.y - 6.0 - g.size().y - 2.0), g.size() + vec2(10.0, 2.0));
    painter.rect_filled(badge, 3.0, t.panel_bg);
    painter.galley(badge.min + vec2(5.0, 1.0), g, t.text);
    let text = ui.painter().with_clip_rect(Rect::from_min_max(pos2(r.min.x, block.max.y), r.max));
    text.text(pos2(r.min.x, block.max.y + 14.0), egui::Align2::LEFT_CENTER, &p.name, bold(12.5), t.text);
    let sub = if s.group == Group::Maker { crate::localization::text(category_label(&p.category)).to_string() } else { p.vendor.clone() };
    text.text(pos2(r.min.x, block.max.y + 31.0), egui::Align2::LEFT_CENTER, sub, regular(11.5), t.text_dim);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, on, spoken(p, None)));
    pointer(&resp, i, None, Some(star), cx.asks);
}

/// The selection Insert puts in: only one the results still show (the plugin, and its preset line when one is
/// picked). A search that no longer matches it, a preset gone, or its group folded shut leaves nothing for Insert.
fn insertable(app: &SoundApp) -> Option<usize> {
    let s = &app.plugin_slot;
    let b = &app.plugin_browser;
    let listed = s.selected.as_ref().is_some_and(|id| {
        sections(s, &b.plugins, &b.recent, &b.presets)
            .iter()
            .filter(|g| !s.folded.contains(&g.title))
            .any(|g| g.items.iter().any(|(i, matched)| &b.plugins[*i].id == id && s.selected_preset.as_ref().is_none_or(|n| matched.contains(n))))
    });
    s.selected.as_ref().filter(|_| listed).and_then(|id| b.plugins.iter().position(|p| &p.id == id))
}

/// Insert and Full browser.
fn buttons(app: &SoundApp, ui: &mut Ui, t: &Tokens, asks: &mut Vec<Ask>) {
    let s = &app.plugin_slot;
    let picked = insertable(app);
    ui.horizontal_centered(|ui| {
        let full = crate::controls::Action::new(crate::localization::text("Full browser")).min_size(vec2(0.0, 32.0));
        let full_w = 110.0;
        let label = egui::RichText::new(crate::localization::text("Insert")).font(bold(13.0)).color(t.on_selection);
        let insert = ui.add_enabled_control(
            picked.is_some(),
            crate::controls::Action::new(label).fill(t.accent).min_size(vec2(ui.available_width() - full_w - 6.0, 32.0)),
        );
        if insert.clicked()
            && let Some(i) = picked
        {
            asks.push(Ask::Insert(i, s.selected_preset.clone()));
        }
        let full = ui.add_sized(vec2(full_w, 32.0), full);
        note_focus(asks, &insert);
        note_focus(asks, &full);
        if full.clicked() {
            asks.push(Ask::FullBrowser);
        }
    });
}

/// Shows here what the insert just made said. With `plugin` tried first that is only that it waits: then the result
/// follows once it is in, and the insert in `slot` opens. Returns whether it waits.
fn take_note(app: &mut SoundApp, plugin: &str, slot: Option<(TrackId, usize)>) -> bool {
    let target_gen = app.plugin_slot.target_gen;
    app.plugin_slot.note = std::mem::take(&mut app.plugin_browser.note);
    let waits = app.plugin_slot.note == crate::app::trying_note();
    if let Some(pick) = app.waiting_picks.last_mut().filter(|_| waits) {
        let insert = std::mem::replace(&mut pick.run, Box::new(|_| {}));
        let plugin = plugin.to_string();
        pick.run = Box::new(move |app| {
            insert(app);
            app.plugin_slot.note = std::mem::take(&mut app.plugin_browser.note);
            let Some(at) = slot else { return };
            match crate::plugin_windows::slot_plugin(app, at) {
                Some(held) if held == plugin => app.defer_open(at, true, false),
                // It didn't go in: the panel is aimed at the slot again, unless it was aimed elsewhere, closed, or reopened since.
                None if app.ui.show_plugin_slot
                    && app.plugin_slot.slot.is_none()
                    && app.plugin_slot.target_gen == target_gen
                    && app.engine.session().track(at.0).is_some() =>
                {
                    app.plugin_slot.slot = slot;
                }
                _ => {}
            }
        });
    }
    waits
}

fn act(app: &mut SoundApp, ask: Ask) {
    let plugins = Arc::clone(&app.plugin_browser.plugins);
    match ask {
        Ask::Select(i, preset) => {
            app.plugin_slot.selected = plugins.get(i).map(|p| p.id.clone());
            app.plugin_slot.selected_preset = preset;
        }
        Ask::Insert(i, preset) => {
            let Some(p) = plugins.get(i) else { return };
            let Some((track, slot)) = app.plugin_slot.slot else {
                // No slot aimed at: the selected track's first free insert, as the browser does with no target.
                crate::plugin_browser::insert_for(app, None, p, preset.as_deref());
                take_note(app, &p.id, None);
                return;
            };
            // Filled meanwhile (the quick menu, an agent): `mix.insert` would replace it, so say so instead.
            let filled = app.engine.session().track(track).and_then(|t| t.mixer.inserts.get(slot)).is_some_and(Option::is_some);
            if filled {
                let note = crate::localized_format!("Insert {slot} is no longer empty: pick another slot", slot = slot_letter(slot));
                app.ui.status.clone_from(&note);
                app.plugin_slot.note = note;
                return;
            }
            let done = crate::plugin_browser::insert_for(app, Some(Target::Insert(track, slot)), p, preset.as_deref());
            if done {
                // The slot is filled; the docked panel stays, aimed at none until another empty slot is clicked.
                app.plugin_slot.slot = None;
                app.plugin_slot.bump_target_gen();
            }
            let waits = take_note(app, &p.id, Some((track, slot)));
            if done && !waits {
                // The new insert opens, as a pick from the quick menu does: now, or once it is in.
                app.defer_open((track, slot), true, false);
            }
        }
        Ask::Favorite(i) => {
            if let Some(p) = plugins.get(i) {
                mark(app, p, "plugins.set_favorite");
                app.plugin_slot.note = std::mem::take(&mut app.plugin_browser.note);
            }
        }
        Ask::Group(g) => {
            app.plugin_slot.group = g;
            remember(app, "slot_group", g.id());
        }
        Ask::View(v) => {
            app.plugin_slot.view = v;
            remember(app, "slot_view", if v == View::Grid { "grid" } else { "list" });
        }
        Ask::Fold(title) => {
            let folded = &mut app.plugin_slot.folded;
            if !folded.remove(&title) {
                folded.insert(title);
            }
        }
        Ask::FullBrowser => {
            app.plugin_browser.search = std::mem::take(&mut app.plugin_slot.search);
            let taken = app.plugin_slot.slot.take();
            app.plugin_slot.bump_target_gen();
            if let Some((track, slot)) = taken {
                let filled = app.engine.session().track(track).and_then(|t| t.mixer.inserts.get(slot)).is_some_and(Option::is_some);
                if filled {
                    // Filled meanwhile: aimed at it, a pick would replace that insert. Open on the selected track instead.
                    app.plugin_browser.target = None;
                    app.plugin_browser.opened();
                    app.plugin_browser.note =
                        crate::localized_format!("Insert {slot} is no longer empty: a pick goes on the selected track", slot = slot_letter(slot));
                } else {
                    app.plugin_browser.open_for_empty(Target::Insert(track, slot));
                }
            } else {
                app.plugin_browser.target = None;
                app.plugin_browser.opened();
            }
            // The floating browser takes over the pick; the docked panel stays where it is.
            app.ui.show_plugin_browser = true;
        }
        Ask::Failed => crate::didnt_load::show_in_manager(app),
        Ask::ControlFocused => app.plugin_slot.item_focused = true,
        Ask::Close => {
            SlotPanel::close(app);
        }
    }
}

/// Keep a view choice through the engine; say so when it holds for this run only.
fn remember(app: &mut SoundApp, setting: &str, value: &str) {
    let unsaved = crate::localization::text("This view is kept for this run only.");
    match app.run_quietly("plugins.set_view", json!({"setting": setting, "value": value})) {
        // Saved now: an earlier "kept for this run only" no longer holds once every setting it was about is saved
        // (any other note stays).
        Ok(v) if v["saved"] == true => {
            app.plugin_slot.unsaved.remove(setting);
            if app.plugin_slot.unsaved.is_empty() && app.plugin_slot.note == unsaved {
                app.plugin_slot.note.clear();
            }
        }
        Ok(_) => {
            app.plugin_slot.unsaved.insert(setting.to_string());
            app.plugin_slot.note = unsaved.to_string();
        }
        Err(e) => app.plugin_slot.note = crate::localization::error_text(&e),
    }
}

#[cfg(test)]
mod tests {
    /// The Full browser waits on empty insert A while the Slot panel fills B: the Browser still refuses to replace
    /// what fills A meanwhile.
    #[test]
    fn a_slot_panel_insert_leaves_the_browsers_empty_slot_guard() {
        use serde_json::json;
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(t);
        app.plugin_browser.stale = true;
        crate::plugin_browser::refresh(&mut app);
        let effects: Vec<usize> = app.plugin_browser.plugins.iter().enumerate().filter(|(_, p)| !p.instrument()).map(|(i, _)| i).take(2).collect();
        app.plugin_browser.open_for_empty(crate::plugin_browser::Target::Insert(track, 0));
        app.plugin_slot.slot = Some((track, 1));
        super::act(&mut app, super::Ask::Insert(effects[0], None));
        assert!(app.engine.session().track(track).unwrap().mixer.inserts[1].is_some(), "the Slot panel filled B");
        let first = app.plugin_browser.plugins[effects[0]].id.clone();
        app.run("mix.insert", json!({"plugin": first, "track": t, "slot": 0})).unwrap();
        let other = app.plugin_browser.plugins[effects[1]].clone();
        assert!(!crate::plugin_browser::insert(&mut app, &other, None), "the Browser still waits on A only while it is empty");
        let a = app.engine.session().track(track).unwrap().mixer.inserts[0].clone().map(|i| i.plugin);
        assert_eq!(a, Some(first), "A keeps what filled it meanwhile");
    }

    /// The panel says that a plugin tried first waits only while it does: then what came of it, however it ended.
    #[test]
    fn the_panel_says_what_came_of_a_plugin_that_was_tried_first() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", serde_json::json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(t);
        app.plugin_browser.stale = true;
        crate::plugin_browser::refresh(&mut app);
        let plugin = app.plugin_browser.plugins.iter().find(|p| !p.instrument()).unwrap().clone();
        let pick = |app: &mut crate::SoundApp, slot: usize| {
            let (p, at) = (plugin.clone(), crate::plugin_browser::Target::Insert(track, slot));
            let insert = move |app: &mut crate::SoundApp| assert!(crate::plugin_browser::insert_for(app, Some(at), &p, None));
            app.queue_pick("clap:tried", Some((track, slot)), Box::new(insert));
            app.plugin_browser.note.clone_from(&app.ui.status);
            assert!(super::take_note(app, &plugin.id, Some((track, slot))));
            assert!(!app.plugin_slot.note.is_empty());
            app.plugin_slot.note.clone()
        };

        let waiting = pick(&mut app, 0);
        app.run_tried_picks(|_| true);
        assert_eq!(app.plugin_slot.note, waiting, "still being tried");
        app.run_tried_picks(|_| false);
        assert!(app.plugin_slot.note.contains(&plugin.name) && app.plugin_slot.note != waiting, "{}", app.plugin_slot.note);
        app.open_inserted();
        assert!(app.ui.plugin_windows.contains(&(track, 0)), "it opens, as one that wasn't tried does");

        pick(&mut app, 1);
        app.run_chosen("edit.undo", serde_json::json!({}));
        assert!(app.waiting_picks.is_empty());
        assert_ne!(app.plugin_slot.note, waiting, "Undo took it back");

        pick(&mut app, 1);
        app.run("mix.insert", serde_json::json!({"track": t, "slot": 1, "plugin": "gain"})).unwrap();
        app.run_tried_picks(|_| false);
        assert_ne!(app.plugin_slot.note, waiting, "the slot was filled meanwhile");

        pick(&mut app, 2);
        app.drop_waiting_picks();
        assert_ne!(app.plugin_slot.note, waiting, "a step in Undo History was chosen");

        pick(&mut app, 2);
        app.document_replaced();
        assert_eq!((app.plugin_slot.note.as_str(), app.ui.status == waiting), ("", false), "another session is open");
    }

    #[test]
    fn a_view_saved_after_a_failed_save_clears_the_run_only_warning() {
        let dir = std::env::temp_dir().join(format!("sc-slot-view-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut engine = soundcraft_engine::Engine::default();
        engine.set_settings_dir(&dir);
        let mut app = crate::SoundApp::new(engine, None, crate::Services::default());
        app.plugin_slot.note = crate::localization::text("This view is kept for this run only.").to_string();
        super::remember(&mut app, "slot_view", "grid");
        assert_eq!(app.plugin_slot.note, "", "saved now, the old warning no longer holds");
        app.plugin_slot.note = "Some other message".into();
        super::remember(&mut app, "slot_view", "list");
        assert_eq!(app.plugin_slot.note, "Some other message", "an unrelated note stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One view setting that couldn't be saved keeps the run-only warning when another is saved after it.
    #[test]
    fn the_run_only_warning_stays_while_another_view_setting_is_unsaved() {
        let base = std::env::temp_dir().join(format!("sc-slot-view-two-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("a-file"), b"").unwrap();
        let mut engine = soundcraft_engine::Engine::default();
        // A settings folder that can't be made: its path runs through a file.
        engine.set_settings_dir(&base.join("a-file").join("settings"));
        let mut app = crate::SoundApp::new(engine, None, crate::Services::default());
        super::remember(&mut app, "slot_group", "maker");
        let warning = app.plugin_slot.note.clone();
        assert!(!warning.is_empty(), "the failed save is announced");
        app.engine.set_settings_dir(&base.join("settings"));
        super::remember(&mut app, "slot_view", "grid");
        assert_eq!(app.plugin_slot.note, warning, "the grouping is still kept for this run only");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// A selection inside a folded group isn't shown, so Insert doesn't take it until the group opens again.
    #[test]
    fn insert_waits_while_the_selections_group_is_folded() {
        use serde_json::json;
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        app.plugin_slot.slot = Some((soundcraft_model::TrackId(t), 0));
        app.plugin_browser.stale = true;
        crate::plugin_browser::refresh(&mut app);
        let b = &app.plugin_browser;
        let groups = super::sections(&app.plugin_slot, &b.plugins, &b.recent, &b.presets);
        let (title, first) = groups.iter().find_map(|g| g.items.first().map(|(i, _)| (g.title.clone(), *i))).unwrap();
        app.plugin_slot.selected = Some(app.plugin_browser.plugins[first].id.clone());
        assert_eq!(super::insertable(&app), Some(first), "shown, so Insert takes it");
        app.plugin_slot.folded.insert(title);
        assert_eq!(super::insertable(&app), None, "folded away, Insert waits");
    }

    #[test]
    fn grid_preset_lines_of_the_same_name_say_whose_they_are() {
        let a = super::preset_line(Some("Chorus"), "Vocal");
        let b = super::preset_line(Some("Flanger"), "Vocal");
        assert_ne!(a, b);
        assert!(a.contains("Chorus") && b.contains("Flanger"));
    }

    /// A failed queued pick restores the panel's target when the panel stayed as it was, and leaves a closed and
    /// reopened untargeted panel alone.
    #[test]
    fn a_failed_queued_pick_does_not_retarget_a_reopened_slot_panel() {
        let mut app = crate::SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let t = app.run("track.new", serde_json::json!({"name": "Voice"})).unwrap()["tracks"][0].as_u64().unwrap();
        let track = soundcraft_model::TrackId(t);
        let queue_failed = |app: &mut crate::SoundApp| {
            let fail = Box::new(|app: &mut crate::SoundApp| {
                app.plugin_browser.note = "failed".into();
            });
            app.queue_pick("clap:tried", Some((track, 0)), fail);
            app.plugin_browser.note.clone_from(&app.ui.status);
            app.plugin_slot.slot = None;
            app.plugin_slot.bump_target_gen();
            assert!(super::take_note(app, "clap:tried", Some((track, 0))));
        };

        super::SlotPanel::open_for(&mut app, track, 0);
        queue_failed(&mut app);
        app.run_tried_picks(|_| false);
        assert_eq!(app.plugin_slot.slot, Some((track, 0)), "unchanged panel gets its target back");

        super::SlotPanel::open_for(&mut app, track, 0);
        queue_failed(&mut app);
        super::SlotPanel::close(&mut app);
        super::SlotPanel::open(&mut app, None);
        app.run_tried_picks(|_| false);
        assert_eq!(app.plugin_slot.slot, None, "reopened untargeted panel stays untargeted");
    }
}
