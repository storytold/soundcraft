//! The About window's credits: every contributor (GitHub login always; display and real names only
//! with recorded consent) and the AI models that helped. The tables are baked into the binary by
//! build.rs from contributors/contributors.json; nothing is
//! read at run time.

use crate::controls::EditorUi as _;
use std::cmp::Ordering;
use std::sync::Arc;

use egui::RichText;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contributor {
    pub login: &'static str,
    pub display_name: Option<&'static str>,
    pub real_name: Option<&'static str>,
    pub prs: u64,
    pub commits: u64,
    pub lines_added: u64,
    pub lines_deleted: u64,
    pub binary_added: u64,
    pub binary_deleted: u64,
    /// ISO 8601 UTC; empty for someone credited only through a merged PR.
    pub first_commit: &'static str,
    pub last_commit: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Model {
    pub company: &'static str,
    pub model: &'static str,
    pub version: &'static str,
    pub commits: u64,
    pub lines_added: u64,
    pub lines_deleted: u64,
}

include!(concat!(env!("OUT_DIR"), "/credits.rs"));

/// Which name to show. Display and real names fall back to the `@username` when not given.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NameMode {
    #[default]
    Username,
    DisplayName,
    RealName,
}

impl NameMode {
    pub const ALL: [NameMode; 3] = [NameMode::Username, NameMode::DisplayName, NameMode::RealName];

    pub fn label(self) -> &'static str {
        match self {
            NameMode::Username => "Username",
            NameMode::DisplayName => "Display name",
            NameMode::RealName => "Real name",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortKey {
    Name,
    Prs,
    Commits,
    LinesAdded,
    LinesDeleted,
    LinesDelta,
    BinaryAdded,
    BinaryDeleted,
    #[default]
    FirstCommit,
    LastCommit,
}

impl SortKey {
    pub const ALL: [SortKey; 10] = [
        SortKey::Name,
        SortKey::Prs,
        SortKey::Commits,
        SortKey::LinesAdded,
        SortKey::LinesDeleted,
        SortKey::LinesDelta,
        SortKey::BinaryAdded,
        SortKey::BinaryDeleted,
        SortKey::FirstCommit,
        SortKey::LastCommit,
    ];

    /// Menu label and table header.
    pub fn label(self) -> (&'static str, &'static str) {
        match self {
            SortKey::Name => ("Name (A–Z)", "Name"),
            SortKey::Prs => ("Merged PRs", "PRs"),
            SortKey::Commits => ("Commits", "Commits"),
            SortKey::LinesAdded => ("Lines added", "+LOC"),
            SortKey::LinesDeleted => ("Lines deleted", "−LOC"),
            SortKey::LinesDelta => ("Line delta", "ΔLOC"),
            SortKey::BinaryAdded => ("Binary assets added", "+Bin"),
            SortKey::BinaryDeleted => ("Binary assets removed", "−Bin"),
            SortKey::FirstCommit => ("First commit", "First"),
            SortKey::LastCommit => ("Last commit", "Last"),
        }
    }

    /// Names and dates read naturally oldest/A first; counts read biggest first.
    pub fn default_ascending(self) -> bool {
        matches!(self, SortKey::Name | SortKey::FirstCommit | SortKey::LastCommit)
    }
}

impl Contributor {
    pub fn name(&self, mode: NameMode) -> String {
        let chosen = match mode {
            NameMode::Username => None,
            NameMode::DisplayName => self.display_name,
            NameMode::RealName => self.real_name,
        };
        chosen.map_or_else(|| format!("@{}", self.login), str::to_string)
    }

    pub fn lines_delta(&self) -> i128 {
        i128::from(self.lines_added) - i128::from(self.lines_deleted)
    }

    /// One line with everything we know, for tooltips.
    pub fn summary(&self) -> String {
        crate::localized_format!(
            "@{}: {} PRs, {} commits, +{} / −{} lines (Δ {}), +{} / −{} binary assets, {} – {}",
            self.login,
            self.prs,
            self.commits,
            group(self.lines_added),
            group(self.lines_deleted),
            signed(self.lines_delta()),
            self.binary_added,
            self.binary_deleted,
            day(self.first_commit),
            day(self.last_commit),
        )
    }
}

/// Alphabetical key: case-insensitive, ignoring the `@` of usernames.
fn name_key(name: &str) -> String {
    name.trim_start_matches('@').to_lowercase()
}

fn compare(a: &Contributor, b: &Contributor, mode: NameMode, key: SortKey) -> Ordering {
    match key {
        SortKey::Name => name_key(&a.name(mode)).cmp(&name_key(&b.name(mode))),
        SortKey::Prs => a.prs.cmp(&b.prs),
        SortKey::Commits => a.commits.cmp(&b.commits),
        SortKey::LinesAdded => a.lines_added.cmp(&b.lines_added),
        SortKey::LinesDeleted => a.lines_deleted.cmp(&b.lines_deleted),
        SortKey::LinesDelta => a.lines_delta().cmp(&b.lines_delta()),
        SortKey::BinaryAdded => a.binary_added.cmp(&b.binary_added),
        SortKey::BinaryDeleted => a.binary_deleted.cmp(&b.binary_deleted),
        // A PR-only contributor (no commit date) sorts after everyone with a date.
        SortKey::FirstCommit => dated(a.first_commit).cmp(&dated(b.first_commit)),
        SortKey::LastCommit => dated(a.last_commit).cmp(&dated(b.last_commit)),
    }
}

fn dated(d: &str) -> (bool, &str) {
    (d.is_empty(), d)
}

/// Contributors in display order. Ties fall back to the name (A–Z) so the order is stable.
pub fn sorted(list: &[Contributor], mode: NameMode, key: SortKey, ascending: bool) -> Vec<&Contributor> {
    let mut v: Vec<&Contributor> = list.iter().collect();
    v.sort_by(|a, b| {
        let o = compare(a, b, mode, key);
        let o = if ascending { o } else { o.reverse() };
        o.then_with(|| compare(a, b, mode, SortKey::Name)).then_with(|| a.login.cmp(b.login))
    });
    v
}

fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn signed(n: i128) -> String {
    let g = group(u64::try_from(n.unsigned_abs()).unwrap_or(u64::MAX));
    if n < 0 { format!("−{g}") } else { format!("+{g}") }
}

fn day(iso: &str) -> &str {
    if iso.is_empty() { "—" } else { iso.get(..10).unwrap_or(iso) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct View {
    names: NameMode,
    key: SortKey,
    ascending: bool,
    table: bool,
}

impl Default for View {
    fn default() -> Self {
        View { names: NameMode::Username, key: SortKey::FirstCommit, ascending: true, table: false }
    }
}

/// Controls for name style, sort key and sort direction above the contributor table.
fn contributors_toolbar(ui: &mut egui::Ui, v: &mut View) {
    ui.horizontal_wrapped(|ui| {
        ui.caption(crate::localization::text("Show"));
        for m in NameMode::ALL {
            if ui.choice(v.names == m, crate::localization::text(m.label())).clicked() {
                v.names = m;
            }
        }
        ui.rule();
        let sort = ui.caption(crate::localization::text("Sort"));
        let combo = crate::controls::Picker::new("credits_sort").selected_text(crate::localization::text(v.key.label().0)).show_ui(ui, |ui| {
            for k in SortKey::ALL {
                if ui.choice(v.key == k, crate::localization::text(k.label().0)).clicked() {
                    v.key = k;
                    v.ascending = k.default_ascending();
                }
            }
        });
        combo.response.labelled_by(sort.id);
        if ui.action(if v.ascending { "⏶" } else { "⏷" }).on_hover_text(crate::localization::text("Reverse the order")).clicked() {
            v.ascending = !v.ascending;
        }
        ui.rule();
        if ui.choice(!v.table, crate::localization::text("Grab bag")).clicked() {
            v.table = false;
        }
        if ui.choice(v.table, crate::localization::text("Table")).clicked() {
            v.table = true;
        }
    });
}

fn contributors_grab_bag(ui: &mut egui::Ui, list: &[&Contributor], names: NameMode) {
    ui.horizontal_wrapped(|ui| {
        for (i, c) in list.iter().enumerate() {
            if i > 0 {
                ui.caption(RichText::new(crate::localization::text("·")).weak());
            }
            ui.web_link(c.name(names), format!("https://github.com/{}", c.login)).on_hover_text(c.summary());
        }
    });
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SortCacheKey {
    names: NameMode,
    key: SortKey,
    ascending: bool,
}

#[derive(Clone)]
struct SortedCache {
    key: SortCacheKey,
    list: Arc<Vec<&'static Contributor>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct FontCacheKey {
    family: egui::FontFamily,
    size_bits: u32,
    glyph_m_bits: u32,
    glyph_0_bits: u32,
    row_height_bits: u32,
    button_pad_x_bits: u32,
    scale_bits: u32,
    language: crate::localization::Language,
}

impl FontCacheKey {
    fn of(ui: &egui::Ui) -> Self {
        let font = egui::TextStyle::Body.resolve(ui.style());
        let (glyph_m, glyph_0, row_height) = ui.fonts_mut(|f| (f.glyph_width(&font, 'M'), f.glyph_width(&font, '0'), f.row_height(&font)));
        Self {
            family: font.family,
            size_bits: font.size.to_bits(),
            glyph_m_bits: glyph_m.to_bits(),
            glyph_0_bits: glyph_0.to_bits(),
            row_height_bits: row_height.to_bits(),
            button_pad_x_bits: ui.spacing().button_padding.x.to_bits(),
            scale_bits: ui.ctx().pixels_per_point().to_bits(),
            language: crate::localization::current_language(),
        }
    }
}

#[derive(Clone)]
struct ContributorTableCache {
    sort: SortCacheKey,
    font: FontCacheKey,
    rows: Arc<Vec<[String; 9]>>,
    widths: Arc<Vec<f32>>,
}

#[derive(Clone)]
struct ModelsTableCache {
    font: FontCacheKey,
    rows: Arc<Vec<[String; 6]>>,
    widths: Arc<Vec<f32>>,
}

fn cached_sorted(ui: &egui::Ui, key: SortCacheKey) -> Arc<Vec<&'static Contributor>> {
    let cache_id = egui::Id::unique("credits_sorted_cache");
    if let Some(cached) = ui.data(|d| d.get_temp::<SortedCache>(cache_id))
        && cached.key == key
    {
        return cached.list;
    }
    let list = Arc::new(sorted(CONTRIBUTORS, key.names, key.key, key.ascending));
    ui.data_mut(|d| d.insert_temp(cache_id, SortedCache { key, list: Arc::clone(&list) }));
    list
}

fn cached_contributor_table(ui: &egui::Ui, sort: SortCacheKey, list: &[&'static Contributor]) -> ContributorTableCache {
    let font = FontCacheKey::of(ui);
    let cache_id = egui::Id::unique("credits_contributor_table_cache");
    if let Some(cached) = ui.data(|d| d.get_temp::<ContributorTableCache>(cache_id))
        && cached.sort == sort
        && cached.font == font
    {
        return cached;
    }
    let rows: Vec<[String; 9]> = list.iter().map(|c| cells(c)).collect();
    let widths: Vec<f32> = SortKey::ALL
        .iter()
        .enumerate()
        .map(|(i, &k)| match i.checked_sub(1) {
            None => natural(ui, header_text(k), list.iter().map(|c| c.name(sort.names))),
            Some(col) => natural(ui, header_text(k), rows.iter().filter_map(|r| r.get(col).cloned())),
        })
        .collect();
    let built = ContributorTableCache { sort, font, rows: Arc::new(rows), widths: Arc::new(widths) };
    ui.data_mut(|d| d.insert_temp(cache_id, built.clone()));
    built
}

fn cached_models_table(ui: &egui::Ui, titles: [&str; 6]) -> ModelsTableCache {
    let font = FontCacheKey::of(ui);
    let cache_id = egui::Id::unique("credits_models_table_cache");
    if let Some(cached) = ui.data(|d| d.get_temp::<ModelsTableCache>(cache_id))
        && cached.font == font
    {
        return cached;
    }
    let assisted: u64 = MODELS.iter().map(|m| m.commits).max().unwrap_or(0).max(1);
    let rows: Vec<[String; 6]> = MODELS
        .iter()
        .map(|m| {
            [
                m.company.to_string(),
                m.model.to_string(),
                m.version.to_string(),
                group(m.commits),
                format!("{:.0}%", 100.0 * m.commits as f64 / TOTAL_COMMITS.max(assisted) as f64),
                format!("+{} / −{}", group(m.lines_added), group(m.lines_deleted)),
            ]
        })
        .collect();
    let widths: Vec<f32> = titles
        .iter()
        .enumerate()
        .map(|(i, title)| natural(ui, RichText::new(crate::localization::text(title)).strong(), rows.iter().filter_map(|r| r.get(i).cloned())))
        .collect();
    let built = ModelsTableCache { font, rows: Arc::new(rows), widths: Arc::new(widths) };
    ui.data_mut(|d| d.insert_temp(cache_id, built.clone()));
    built
}

/// About › Contributors: a name toggle, a sort, and the list as a grab bag or a table.
pub fn contributors_ui(ui: &mut egui::Ui) {
    let id = egui::Id::unique("credits_view");
    let mut v = ui.data_mut(|d| d.get_temp::<View>(id)).unwrap_or_default();
    contributors_toolbar(ui, &mut v);
    let sort_key = SortCacheKey { names: v.names, key: v.key, ascending: v.ascending };
    let list = cached_sorted(ui, sort_key);
    ui.add(crate::controls::report_text(
        RichText::new(crate::localized_format!("{} contributors · {} commits", list.len(), group(TOTAL_COMMITS))).small().weak(),
    ));
    ui.rule();
    if list.is_empty() {
        ui.caption(crate::localization::text("No contributor data was built into this copy."));
    } else if v.table {
        // The table scrolls vertically itself, under a fixed header; it only scrolls sideways
        // once its columns are dragged wider than the dialog.
        egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| table(ui, sort_key, &list, &mut v));
    } else {
        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
            contributors_grab_bag(ui, &list, v.names);
        });
    }
    ui.data_mut(|d| d.insert_temp(id, v));
}

/// How the contributor table's spare width is shared out: all of it to Name.
const CONTRIBUTOR_GROW: [f32; 10] = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];

/// How the model table's spare width is shared out: to Company and Model, the text columns.
const MODEL_GROW: [f32; 6] = [1.0, 2.0, 0.0, 0.0, 0.0, 0.0];

/// The narrowest a column can be dragged.
const MIN_COLUMN: f32 = 28.0;

/// The width a column needs for its header and its widest cell.
fn natural(ui: &egui::Ui, header: RichText, cells: impl Iterator<Item = String>) -> f32 {
    let measure = |text: egui::WidgetText| text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x;
    let widest = cells.map(|c| measure(c.into())).fold(measure(header.into()), f32::max);
    widest + 2.0 * ui.spacing().button_padding.x
}

/// Opening column widths: each column's natural width, with the spare room shared out by `grow`,
/// so the columns fill `room` exactly. When there is too little room, only the growing columns
/// give way, each in proportion to its width above [`MIN_COLUMN`], and none goes below that.
fn fit_widths(natural: &[f32], grow: &[f32], room: f32) -> Vec<f32> {
    let spare = room - natural.iter().sum::<f32>();
    let weight = grow.iter().sum::<f32>();
    let slack = |w: f32| (w - MIN_COLUMN).max(0.0);
    let flexible: f32 = natural.iter().zip(grow).filter(|(_, g)| **g > 0.0).map(|(w, _)| slack(*w)).sum();
    natural
        .iter()
        .zip(grow)
        .map(|(w, g)| {
            if *g > 0.0 && spare >= 0.0 {
                w + spare * g / weight
            } else if *g > 0.0 && flexible > 0.0 {
                w - (-spare).min(flexible) * slack(*w) / flexible
            } else {
                *w
            }
        })
        .collect()
}

/// A striped table whose columns open at [`fit_widths`], so it fills the width and nothing scrolls
/// sideways. Every column, the last included, can be dragged wider or narrower at its right edge:
/// only a table dragged wider than the window scrolls sideways. Text too long for its column is
/// clipped. When a column's natural width or the window changes, the columns go back to a new fit,
/// dropping any dragged widths.
fn fitted_table<'a>(ui: &'a mut egui::Ui, id: &str, natural: &[f32], grow: &[f32]) -> egui_extras::TableBuilder<'a> {
    // Every cell is followed by the item gap, and the vertical scrollbar keeps its margins.
    let s = ui.spacing();
    let gaps = s.item_spacing.x * natural.len() as f32;
    let bar = s.scroll.bar_width + s.scroll.bar_inner_margin + s.scroll.bar_outer_margin;
    let widths = fit_widths(natural, grow, (ui.available_width() - gaps - bar).max(0.0));
    // The table keeps its own column widths, so a change in what they were fitted to has to clear
    // them. A longer name can leave the fit itself unchanged, and scrolling can nudge the available
    // width, so this compares the natural widths and the clip rect, which scrolling never moves.
    let fit = egui::Id::unique(("credits_fit", id));
    let measured = (natural.to_vec(), ui.clip_rect().width());
    let refit = ui.data_mut(|d| d.get_temp::<(Vec<f32>, f32)>(fit)).as_ref() != Some(&measured);
    ui.data_mut(|d| d.insert_temp(fit, measured));
    let resize_id = ui.scope_id().with(egui::IdSalt::new(id)).with("resize_column");
    let auto_size: Vec<bool> = (0..widths.len()).map(|i| ui.ctx().read_response(resize_id.with(i)).is_some_and(|r| r.double_clicked())).collect();
    let mut t =
        egui_extras::TableBuilder::new(ui).id_salt(id).striped(true).resizable(true).auto_shrink([false, false]).max_scroll_height(f32::INFINITY);
    if refit {
        t.reset();
    }
    for (w, auto) in widths.into_iter().zip(auto_size) {
        t = t.column(egui_extras::Column::initial(w).at_least(MIN_COLUMN).clip(true).auto_size_this_frame(auto));
    }
    t
}

/// Add a cell's widget right-aligned (counts, dates) or left-aligned (names), vertically centred.
fn aligned<R>(ui: &mut egui::Ui, right: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let layout = if right { egui::Layout::right_to_left(egui::Align::Center) } else { egui::Layout::left_to_right(egui::Align::Center) };
    ui.with_layout(layout, add).inner
}

fn row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body) + 6.0
}

/// One contributor's table cells after the name, in `SortKey::ALL` order.
fn cells(c: &Contributor) -> [String; 9] {
    [
        group(c.prs),
        group(c.commits),
        group(c.lines_added),
        group(c.lines_deleted),
        signed(c.lines_delta()),
        group(c.binary_added),
        group(c.binary_deleted),
        day(c.first_commit).to_string(),
        day(c.last_commit).to_string(),
    ]
}

/// A contributor-table header. The sorted column is highlighted; its direction shows on the
/// toolbar's sort-order button, so no arrow widens the column.
fn header_text(k: SortKey) -> RichText {
    RichText::new(crate::localization::text(k.label().1)).strong()
}

fn table(ui: &mut egui::Ui, sort_key: SortCacheKey, list: &[&'static Contributor], v: &mut View) {
    let h = row_height(ui);
    let cached = cached_contributor_table(ui, sort_key, list);
    let names = v.names;
    fitted_table(ui, "credits_table", &cached.widths, &CONTRIBUTOR_GROW)
        .header(h + 4.0, |mut header| {
            for (k, &width) in SortKey::ALL.into_iter().zip(cached.widths.iter()) {
                header.col(|ui| {
                    // The body draws its cells outside the table's width measurement.
                    if ui.is_sizing_pass() {
                        ui.set_min_width(width);
                    }
                    let r = aligned(ui, k != SortKey::Name, |ui| ui.choice(v.key == k, header_text(k)))
                        .on_hover_text(crate::localization::text(k.label().0));
                    crate::widgets::follow_focus(&r);

                    if r.clicked() {
                        if v.key == k {
                            v.ascending = !v.ascending;
                        } else {
                            v.key = k;
                            v.ascending = k.default_ascending();
                        }
                    }
                });
            }
        })
        .body(|mut body| {
            let widths = body.widths().to_vec();
            let ui = body.ui_mut();
            let spacing = ui.spacing().item_spacing;
            let step = h + spacing.y;
            let total_w = widths.iter().sum::<f32>() + spacing.x * widths.len().saturating_sub(1) as f32;
            let total_h = (step * list.len() as f32 - spacing.y).max(0.0);
            let (_, area) = ui.allocate_space(egui::vec2(total_w, total_h));
            let key = ui.scope_id().with("focused_rows");
            let view = ui.clip_rect();
            let first = ((view.min.y - area.top()) / step).floor().max(0.0) as usize;
            let last = (((view.max.y - area.top()) / step).ceil().max(0.0) as usize + 1).min(list.len());
            let mut rows: Vec<usize> = (first.min(last)..last).collect();
            // Keep the focused link and its neighbors built out of sight so Tab and Shift+Tab reach every row.
            for row in ui.data(|d| d.get_temp::<Vec<usize>>(key)).unwrap_or_default() {
                rows.extend(row.saturating_sub(1)..row.saturating_add(2).min(list.len()));
            }
            rows.sort_unstable();
            rows.dedup();
            let mut focused = Vec::new();
            for index in rows {
                let c = list[index];
                let cells = &cached.rows[index];
                let y = area.top() + index as f32 * step;
                let row_rect = egui::Rect::from_min_size(egui::pos2(area.left(), y), egui::vec2(total_w, h));
                if index.is_multiple_of(2) && ui.is_rect_visible(row_rect) {
                    let stripe = egui::emath::GuiRounding::round_ui(row_rect.expand2(0.5 * spacing));
                    ui.painter().rect_filled(stripe, egui::CornerRadius::ZERO, ui.visuals().faint_bg_color);
                }
                let mut x = area.left();
                let mut draw_cell = |col: usize, add: &mut dyn FnMut(&mut egui::Ui)| {
                    let Some(&w) = widths.get(col) else { return };
                    let rect = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h));
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .scope_id(ui.scope_id().with((index, col)))
                            .ui_stack_info(egui::UiStackInfo::new(egui::UiKind::TableCell))
                            .max_rect(rect),
                    );
                    child.shrink_clip_rect(rect);
                    if !child.is_sizing_pass() {
                        child.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                    }
                    add(&mut child);
                    x += w + spacing.x;
                };
                let mut row_focused = false;
                draw_cell(0, &mut |ui| {
                    let link =
                        aligned(ui, false, |ui| ui.web_link(c.name(names), format!("https://github.com/{}", c.login))).on_hover_text(c.summary());
                    row_focused |= crate::widgets::follow_focus(&link);
                });
                for (offset, text) in cells.iter().enumerate() {
                    draw_cell(offset + 1, &mut |ui| {
                        aligned(ui, true, |ui| ui.add(crate::controls::report_text(text.as_str())));
                    });
                }
                if row_focused {
                    focused.push(index);
                }
            }
            ui.data_mut(|d| if focused.is_empty() { d.remove::<Vec<usize>>(key) } else { _ = d.insert_temp(key, focused) });
        });
}

/// About ▸ Models: AI models credited in Co-Authored-By trailers.
pub fn models_ui(ui: &mut egui::Ui) {
    if MODELS.is_empty() {
        ui.caption(crate::localization::text("No model credits were built into this copy."));
        return;
    }
    let h = row_height(ui);
    let titles = ["Company", "Model", "Version", "Commits", "% of all commits", "Lines +/−"];
    // Company, Model and Version read as text; the counts line up on the right.
    let right = [false, false, false, true, true, true];
    let cached = cached_models_table(ui, titles);
    egui::ScrollArea::horizontal().id_salt("credits_models").auto_shrink([false, false]).show(ui, |ui| {
        fitted_table(ui, "credits_models", &cached.widths, &MODEL_GROW)
            .header(h + 4.0, |mut header| {
                for ((title, r), &width) in titles.into_iter().zip(right).zip(cached.widths.iter()) {
                    header.col(|ui| {
                        // The body builds only the rows in view, so a double-click auto-size needs the cached widest width.
                        if ui.is_sizing_pass() {
                            ui.set_min_width(width);
                        }
                        aligned(ui, r, |ui| ui.caption(RichText::new(crate::localization::text(title)).strong()));
                    });
                }
            })
            .body(|body| {
                body.rows(h, cached.rows.len(), |mut row| {
                    let cells = &cached.rows[row.index()];
                    for (text, r) in cells.iter().zip(right) {
                        row.col(|ui| {
                            aligned(ui, r, |ui| ui.add(crate::controls::report_text(text.as_str())));
                        });
                    }
                });
            });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(
        login: &'static str,
        display: Option<&'static str>,
        real: Option<&'static str>,
        added: u64,
        deleted: u64,
        first: &'static str,
    ) -> Contributor {
        Contributor {
            login,
            display_name: display,
            real_name: real,
            prs: 0,
            commits: 1,
            lines_added: added,
            lines_deleted: deleted,
            binary_added: 0,
            binary_deleted: 0,
            first_commit: first,
            last_commit: first,
        }
    }

    fn people() -> [Contributor; 4] {
        [
            c("zed", None, None, 5, 50, "2026-01-02T00:00:00Z"),
            c("Bob", Some("Ann"), None, 10, 0, "2026-01-01T00:00:00Z"),
            c("alice", None, None, 7, 1, ""),
            c("carol", None, Some("Dana"), 1, 0, "2026-01-03T00:00:00Z"),
        ]
    }

    fn logins(v: &[&Contributor]) -> Vec<&'static str> {
        v.iter().map(|c| c.login).collect()
    }

    #[test]
    fn names_fall_back_to_the_username() {
        let p = c("bob", Some("Bobby"), None, 0, 0, "");
        assert_eq!(p.name(NameMode::Username), "@bob");
        assert_eq!(p.name(NameMode::DisplayName), "Bobby");
        assert_eq!(p.name(NameMode::RealName), "@bob");
    }

    #[test]
    fn alphabetical_ignores_at_and_case() {
        let all = people();
        let v = sorted(&all, NameMode::Username, SortKey::Name, true);
        assert_eq!(logins(&v), ["alice", "Bob", "carol", "zed"]);
        let v = sorted(&all, NameMode::DisplayName, SortKey::Name, true);
        assert_eq!(logins(&v), ["alice", "Bob", "carol", "zed"]); // "Ann" sorts with the @usernames
        let v = sorted(&all, NameMode::RealName, SortKey::Name, false);
        assert_eq!(logins(&v), ["zed", "carol", "Bob", "alice"]); // "Dana" between bob and zed
    }

    #[test]
    fn delta_and_dates() {
        let all = people();
        let v = sorted(&all, NameMode::Username, SortKey::LinesDelta, false);
        assert_eq!(logins(&v), ["Bob", "alice", "carol", "zed"]);
        let v = sorted(&all, NameMode::Username, SortKey::FirstCommit, true);
        assert_eq!(logins(&v), ["Bob", "zed", "carol", "alice"]); // undated last
    }

    #[test]
    fn formatting() {
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(group(12), "12");
        assert_eq!(signed(-1000), "−1,000");
        assert_eq!(day("2026-10-07T18:45:23Z"), "2026-10-07");
        assert_eq!(day(""), "—");
    }

    #[test]
    fn columns_fill_the_room_and_spare_width_goes_to_growing_columns() {
        assert_eq!(fit_widths(&[100.0, 40.0, 60.0], &[1.0, 0.0, 0.0], 300.0), [200.0, 40.0, 60.0]);
        assert_eq!(fit_widths(&[100.0, 40.0, 60.0], &[1.0, 2.0, 0.0], 230.0), [110.0, 60.0, 60.0]);
        let w = fit_widths(&[123.0, 45.5, 67.25], &[1.0, 0.0, 2.0], 512.0);
        assert!((w.iter().sum::<f32>() - 512.0).abs() < 0.01, "a fitted table neither scrolls nor leaves a gap: {w:?}");
    }

    #[test]
    fn too_little_room_shrinks_only_growing_columns() {
        assert_eq!(fit_widths(&[100.0, 40.0, 60.0], &[1.0, 0.0, 0.0], 150.0), [50.0, 40.0, 60.0]);
        assert_eq!(fit_widths(&[100.0, 40.0, 60.0], &[1.0, 0.0, 0.0], 0.0), [MIN_COLUMN, 40.0, 60.0]);
        assert_eq!(fit_widths(&[100.0, 40.0], &[0.0, 0.0], 50.0), [100.0, 40.0]);
    }

    #[test]
    fn a_column_at_the_minimum_leaves_the_shortfall_to_the_others() {
        let w = fit_widths(&[100.0, 300.0, 50.0], &[1.0, 1.0, 0.0], 140.0);
        assert!((w.iter().sum::<f32>() - 140.0).abs() < 0.01, "the columns still fit the room: {w:?}");
        assert!(w.iter().all(|c| *c >= MIN_COLUMN), "no column goes below the minimum: {w:?}");
        assert_eq!(fit_widths(&[100.0, 300.0, 50.0], &[1.0, 1.0, 0.0], 0.0), [MIN_COLUMN, MIN_COLUMN, 50.0]);
    }

    const WINDOW: f32 = 640.5;
    const NATURAL: [f32; 3] = [120.0, 80.0, 80.0];
    const GROW: [f32; 3] = [1.0, 0.0, 0.0];

    /// One frame of a table long enough to scroll; the rects of its header cells.
    fn table_frame(ctx: &egui::Context, width: f32, natural: &[f32], events: Vec<egui::Event>) -> Vec<egui::Rect> {
        scrolled_frame(ctx, width, natural, 0.0, events)
    }

    /// [`table_frame`], scrolled `offset` points sideways.
    fn scrolled_frame(ctx: &egui::Context, width: f32, natural: &[f32], offset: f32, events: Vec<egui::Event>) -> Vec<egui::Rect> {
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 300.0)));
        let raw = egui::RawInput { screen_rect, events, ..Default::default() };
        let mut cells = Vec::new();
        let out = ctx.run_ui(raw, |ui| {
            cells.clear();
            egui::ScrollArea::horizontal().auto_shrink([false, false]).horizontal_scroll_offset(offset).show(ui, |ui| {
                fitted_table(ui, "test", natural, &GROW)
                    .header(20.0, |mut header| {
                        for _ in natural {
                            header.col(|ui| cells.push(ui.max_rect()));
                        }
                    })
                    .body(|mut body| {
                        for _ in 0..40 {
                            body.row(20.0, |mut row| {
                                for _ in natural {
                                    row.col(|ui| {
                                        ui.label("x");
                                    });
                                }
                            });
                        }
                    });
            });
        });
        out.drop_without_applying_deltas();
        cells
    }

    /// A new context with the table open and settled, and the rects of its header cells.
    fn opened_table() -> (egui::Context, Vec<egui::Rect>) {
        let ctx = egui::Context::default();
        table_frame(&ctx, WINDOW, &NATURAL, Vec::new());
        let cells = table_frame(&ctx, WINDOW, &NATURAL, Vec::new());
        (ctx, cells)
    }

    /// Drags a column's right edge, which runs midway through the gap after `cell`, then lets go.
    fn drag_edge(ctx: &egui::Context, cell: egui::Rect, by: f32) {
        use egui::{Event, Modifiers, PointerButton};
        let start = egui::pos2(cell.right() + 4.0, cell.center().y);
        let halfway = start + egui::vec2(by / 2.0, 0.0);
        let end = start + egui::vec2(by, 0.0);
        let moved = Event::PointerMoved;
        let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for event in [moved(start), button(start, true), moved(halfway), moved(end), button(end, false)] {
            table_frame(ctx, WINDOW, &NATURAL, vec![event]);
        }
    }

    #[test]
    fn every_column_can_be_dragged_at_its_right_edge_and_stays_there() {
        let (_, opened) = opened_table();
        for (dragged, cell) in opened.iter().enumerate() {
            let (ctx, _) = opened_table();
            drag_edge(&ctx, *cell, -30.0);
            table_frame(&ctx, WINDOW, &NATURAL, Vec::new());
            let after = table_frame(&ctx, WINDOW, &NATURAL, Vec::new());
            for (column, (was, now)) in opened.iter().zip(&after).enumerate() {
                let want = if column == dragged { was.width() - 30.0 } else { was.width() };
                assert!((now.width() - want).abs() < 1.0, "dragging column {dragged}: column {column} is {now:?}, was {was:?}");
            }
        }
    }

    #[test]
    fn a_changed_fit_replaces_the_column_widths() {
        let (ctx, opened) = opened_table();
        drag_edge(&ctx, opened[0], -30.0);
        let longer_name = table_frame(&ctx, WINDOW, &[200.0, 80.0, 80.0], Vec::new());
        assert!((longer_name[0].width() - opened[0].width()).abs() < 1.0, "a longer name drops a dragged width: {longer_name:?}");
        let wider = table_frame(&ctx, WINDOW, &[120.0, 200.0, 80.0], Vec::new());
        let widths: Vec<f32> = wider.iter().map(|c| c.width().round()).collect();
        assert!(widths.ends_with(&[200.0, 80.0]), "a longer cell widens its column: {widths:?}");
        assert!(wider[2].right() < WINDOW, "the table still fits the window: {wider:?}");
        let narrower = table_frame(&ctx, 400.0, &NATURAL, Vec::new());
        assert!(narrower[2].right() < 400.0, "a narrower window refits the table: {narrower:?}");
    }

    #[test]
    fn scrolling_sideways_keeps_dragged_widths() {
        let (ctx, opened) = opened_table();
        drag_edge(&ctx, opened[0], 100.0);
        table_frame(&ctx, WINDOW, &NATURAL, Vec::new());
        let dragged = table_frame(&ctx, WINDOW, &NATURAL, Vec::new());
        assert!((dragged[0].width() - opened[0].width() - 100.0).abs() < 1.0, "the drag took: {dragged:?}");
        for offset in [13.3, 27.77, 41.1, 0.6] {
            scrolled_frame(&ctx, WINDOW, &NATURAL, offset, Vec::new());
            let scrolled = scrolled_frame(&ctx, WINDOW, &NATURAL, offset, Vec::new());
            assert!((scrolled[0].width() - dragged[0].width()).abs() < 1.0, "scrolled {offset}: {scrolled:?}");
        }
    }

    #[test]
    fn contributor_sort_and_table_widths_are_cached_until_inputs_change() {
        let ctx = egui::Context::default();
        let mut sort_key = SortCacheKey { names: NameMode::Username, key: SortKey::FirstCommit, ascending: true };
        let mut scale = 1.0_f32;
        let mut font_bump = 0.0_f32;
        let run = |ctx: &egui::Context, sort_key: SortCacheKey, scale: f32, font_bump: f32| {
            let mut list_ptr = 0usize;
            let mut widths_ptr = 0usize;
            let raw =
                egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 400.0))), ..Default::default() };
            ctx.set_pixels_per_point(scale);
            let out = ctx.run_ui(raw, |ui| {
                if font_bump > 0.0
                    && let Some(font) = ui.style_mut().text_styles.get_mut(&egui::TextStyle::Body)
                {
                    font.size += font_bump;
                }
                let list = cached_sorted(ui, sort_key);
                let table = cached_contributor_table(ui, sort_key, &list);
                list_ptr = Arc::as_ptr(&list) as usize;
                widths_ptr = Arc::as_ptr(&table.widths) as usize;
            });
            out.drop_without_applying_deltas();
            (list_ptr, widths_ptr)
        };
        let first = run(&ctx, sort_key, scale, font_bump);
        let second = run(&ctx, sort_key, scale, font_bump);
        assert_eq!(first, second, "steady frames reuse cached sorted list and measured widths");

        // Changing name style rebuilds both.
        sort_key.names = NameMode::DisplayName;
        let third = run(&ctx, sort_key, scale, font_bump);
        assert_ne!(third.0, second.0, "name style change rebuilds sorted list");
        assert_ne!(third.1, second.1, "name style change rebuilds measured widths");

        // Changing sort order rebuilds both.
        sort_key.ascending = false;
        let reordered = run(&ctx, sort_key, scale, font_bump);
        assert_ne!(reordered.0, third.0, "sort order change rebuilds sorted list");
        assert_ne!(reordered.1, third.1, "sort order change rebuilds measured widths");

        // Changing font size keeps the sorted list but rebuilds widths.
        font_bump = 2.0;
        let resized = run(&ctx, sort_key, scale, font_bump);
        assert_eq!(resized.0, reordered.0, "font change keeps sorted list");
        assert_ne!(resized.1, reordered.1, "font change rebuilds measured widths");

        // Changing scale keeps the sorted list but rebuilds widths.
        scale = 1.5;
        let fourth = run(&ctx, sort_key, scale, font_bump);
        assert_eq!(fourth.0, resized.0, "scale change keeps sorted list");
        assert_ne!(fourth.1, resized.1, "scale change rebuilds measured widths");
    }

    #[test]
    fn tab_reaches_every_name_in_the_contributors_table() {
        use egui::{Key, Modifiers, accesskit::Role};
        use egui_kittest::{Harness, kittest::Queryable};

        let people: Vec<&'static Contributor> = (0..30)
            .map(|i| {
                let login: &'static str = Box::leak(format!("person-{i:02}").into_boxed_str());
                &*Box::leak(Box::new(c(login, None, None, i as u64 + 1, 0, "2026-01-01T00:00:00Z")))
            })
            .collect();
        let sort_key = SortCacheKey { names: NameMode::Username, key: SortKey::Name, ascending: true };
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(820.0, 140.0)).build_ui_state(
            move |ui, view: &mut View| {
                egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                    table(ui, sort_key, &people, view);
                });
            },
            View::default(),
        );
        h.run_steps(4);

        let initial_links = h.query_all_by_role(Role::Link).count();
        assert!(initial_links > 0 && initial_links < 30, "only visible rows are built initially, built {initial_links} of 30");

        h.get_by_role_and_label(Role::Link, "@person-00").focus();
        h.run_steps(3);
        assert!(h.get_by_role_and_label(Role::Link, "@person-00").is_focused());

        for i in 1..30 {
            h.key_press(Key::Tab);
            h.run_steps(3);
            let label = format!("@person-{i:02}");
            assert!(h.query_by_role_and_label(Role::Link, label.as_str()).is_some_and(|n| n.is_focused()), "Tab should reach row {i} ({label})");
        }
        for i in (0..29).rev() {
            h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
            h.run_steps(3);
            let label = format!("@person-{i:02}");
            assert!(
                h.query_by_role_and_label(Role::Link, label.as_str()).is_some_and(|n| n.is_focused()),
                "Shift+Tab should reach row {i} ({label})"
            );
        }
    }

    #[test]
    fn a_narrow_name_is_elided_until_its_column_edge_is_double_clicked() {
        use egui::accesskit::Role;
        use egui_kittest::{Harness, kittest::Queryable};

        let full = "Ada Byron Lovelace Countess of Lovelace";
        let person: &'static Contributor = Box::leak(Box::new(c("adalovelace", Some(full), None, 10, 0, "2026-01-01T00:00:00Z")));
        let list: Vec<&'static Contributor> = vec![person];
        let sort_key = SortCacheKey { names: NameMode::DisplayName, key: SortKey::Name, ascending: true };
        let view = View { names: NameMode::DisplayName, ..View::default() };
        // Narrow enough that Name (the only growing column) shrinks below the full display name.
        let mut h = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(520.0, 140.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui_state(
                move |ui, view: &mut View| {
                    egui::ScrollArea::horizontal().auto_shrink([false, false]).show(ui, |ui| {
                        table(ui, sort_key, &list, view);
                    });
                },
                view,
            );
        h.run_steps(4);

        let link = h.get_by_role_and_label(Role::Link, full);
        let painted = h
            .output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(t) if link.rect().contains(t.visual_bounding_rect().center()) => {
                    Some((t.galley.text().to_owned(), t.visual_bounding_rect()))
                }
                _ => None,
            })
            .expect("contributor link paints its name");
        assert!(
            painted.0.ends_with('…') && painted.0.len() < full.len(),
            "narrow Name column should truncate with ellipsis, painted {:?}",
            painted.0
        );
        assert!(painted.1.right() <= link.rect().right() + 1.0, "elided link {:?} should fit inside {:?}", painted.1, link.rect());

        let edge = egui::pos2(link.rect().right() + 4.0, h.get_by_label("Name").rect().center().y);
        h.hover_at(edge);
        h.step();
        for pressed in [true, false, true, false] {
            h.event(egui::Event::PointerButton { pos: edge, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        h.run_steps(4);
        let link = h.get_by_role_and_label(Role::Link, full).rect();
        let fits = h.output().shapes.iter().any(|s| {
            let egui::Shape::Text(t) = &s.shape else { return false };
            t.galley.text() == full && !t.galley.elided && link.intersect(s.clip_rect).expand(1.0).contains_rect(t.visual_bounding_rect())
        });
        assert!(fits, "the fitted column shows the full name");
    }

    #[test]
    fn double_clicking_models_column_edge_after_scrolling_keeps_widest_first_row_unelided() {
        use egui_kittest::{Harness, kittest::Queryable};

        assert!(MODELS.len() > 6, "fixture needs enough model rows to scroll past the first row");
        let first_lines = format!("+{} / −{}", group(MODELS[0].lines_added), group(MODELS[0].lines_deleted));
        let mut h = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(760.0, 120.0))
            .with_step_dt(1.0 / 60.0)
            .build_ui(models_ui);
        h.run_steps(4);

        let first_fits = |h: &Harness<'_, ()>| {
            h.output().shapes.iter().any(|s| {
                let egui::Shape::Text(t) = &s.shape else { return false };
                t.galley.text() == first_lines && !t.galley.elided && s.clip_rect.expand(1.0).contains_rect(t.visual_bounding_rect())
            })
        };
        assert!(first_fits(&h), "widest first row {first_lines:?} should fit initially");

        // Scroll past the first row so only shorter later rows are in view.
        let header = h.get_by_label("Lines +/−").rect();
        let body_point = egui::pos2(header.center().x, header.bottom() + 24.0);
        h.hover_at(body_point);
        h.step();
        for _ in 0..8 {
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, -120.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(2);
        }
        assert!(
            !h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text() == first_lines)),
            "first row {first_lines:?} should be scrolled out of view before auto-sizing"
        );

        // Double-click the right edge of the "Lines +/−" column while the widest first row is offscreen.
        let hdr_rect = h.get_by_label("Lines +/−").rect();
        let edge = egui::pos2(hdr_rect.right() + 4.0, hdr_rect.center().y);
        // Drag it narrower first, then double-click to auto-size.
        let narrow = edge - egui::vec2(70.0, 0.0);
        for ev in [
            egui::Event::PointerMoved(edge),
            egui::Event::PointerButton { pos: edge, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerMoved(edge - egui::vec2(35.0, 0.0)),
            egui::Event::PointerMoved(narrow),
            egui::Event::PointerButton { pos: narrow, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
        ] {
            h.event(ev);
            h.step();
        }
        h.run_steps(4);
        let after_drag = h.get_by_label("Lines +/−").rect();
        let edge2 = egui::pos2(after_drag.right() + 4.0, after_drag.center().y);
        h.hover_at(edge2);
        h.step();
        for pressed in [true, false, true, false] {
            h.event(egui::Event::PointerButton { pos: edge2, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        h.run_steps(4);

        // Scroll back to the top and confirm the first row's widest value still fits without elision.
        h.hover_at(body_point);
        h.step();
        for _ in 0..10 {
            h.event(egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0.0, 120.0),
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
                modifiers: egui::Modifiers::NONE,
            });
            h.run_steps(2);
        }
        assert!(first_fits(&h), "widest first row {first_lines:?} should still fit without elision after auto-sizing while scrolled down");
    }
}
