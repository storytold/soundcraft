//! One or more independent New Tracks rows, submitted as a single engine command.

use crate::dashboard;
use crate::theme::Tokens;
use egui::{Color32, Event, Key, Rect, Sense, Stroke, TextStyle, Ui, vec2};
use serde_json::{Value, json};
use soundcraft_model::{ChannelFormat, TrackKind};

const MAX_TRACKS: usize = 128;
const NAME_WIDTH: f32 = 260.0;
/// The narrowest the Name field gets to keep the row on a small screen.
const MIN_NAME_WIDTH: f32 = 80.0;
/// What the dialog window adds around a row, with a little air on both sides.
const WINDOW_MARGIN: f32 = 64.0;
/// The space around the rows inside the dialog, and inside the well they are in.
const SIDE: f32 = 16.0;
const WELL: f32 = 8.0;
/// The height of the band with the logo.
const BAND: f32 = 92.0;
const ROW_BUTTON_WIDTH: f32 = 22.0;

/// Track kinds in the order the picker lists them, one slice per separated group: folders,
/// then the tracks that carry audio and MIDI, then the special kinds.
const KIND_GROUPS: [&[TrackKind]; 3] = [
    &[TrackKind::Folder],
    &[TrackKind::Audio, TrackKind::Aux, TrackKind::Master, TrackKind::Midi, TrackKind::Instrument],
    &[TrackKind::Vca, TrackKind::Video],
];

/// Every track kind in picker order, each with its group; kinds missing from `KIND_GROUPS`
/// form a last group so a newly added kind still appears.
fn picker_kinds() -> impl Iterator<Item = (usize, TrackKind)> {
    let listed = KIND_GROUPS.iter().enumerate().flat_map(|(group, kinds)| kinds.iter().map(move |k| (group, *k)));
    let rest = TrackKind::ALL.into_iter().filter(|k| !KIND_GROUPS.iter().any(|g| g.contains(k))).map(|k| (KIND_GROUPS.len(), k));
    listed.chain(rest)
}

/// The dialog's frame: its content paints its own band and foot to the edges.
pub(super) fn frame() -> egui::Frame {
    let t = Tokens::current();
    let shadow = egui::Shadow { offset: [0, 10], blur: 32, spread: 2, color: Color32::from_black_alpha(150) };
    egui::Frame::NONE.fill(t.panel_bg).stroke(Stroke::new(1.0, t.border_light)).corner_radius(dashboard::ROUND).shadow(shadow)
}

#[derive(Debug, Clone)]
/// One independently configured row in the New Tracks dialog.
pub struct NewTrackRow {
    key: u64,
    pub count: u32,
    pub format: String,
    pub kind: String,
    pub timebase: String,
    pub name: String,
}

impl Default for NewTrackRow {
    /// Starts one mono audio row with the program defaults.
    fn default() -> Self {
        Self { key: 0, count: 1, format: "Mono".into(), kind: "audio".into(), timebase: "samples".into(), name: "Audio".into() }
    }
}

impl NewTrackRow {
    /// Changes the row's kind. A timebase that is the old kind's default becomes the new kind's; another one was chosen
    /// and stays.
    fn set_kind(&mut self, next: TrackKind) {
        if TrackKind::from_id(&self.kind).is_some_and(|old| self.timebase == default_timebase(old)) {
            self.timebase = default_timebase(next).to_string();
        }
        set_new_track_kind(&mut self.kind, &mut self.name, next);
    }

    /// Builds one `track.new` row without values belonging to hidden controls.
    fn params(&self) -> Value {
        let mut params = json!({"count": self.count, "kind": self.kind, "name": self.name});
        if has_format(&self.kind) {
            params["format"] = json!(self.format);
        }
        if has_timebase(&self.kind) {
            params["timebase"] = json!(self.timebase);
        }
        params
    }
}

#[derive(Debug, Clone)]
/// State for the multi-row New Tracks dialog.
pub struct NewTracks {
    pub rows: Vec<NewTrackRow>,
    active: usize,
    next_key: u64,
    focus_count: bool,
}

impl Default for NewTracks {
    /// Starts the dialog with one row whose count field receives focus.
    fn default() -> Self {
        Self { rows: vec![NewTrackRow::default()], active: 0, next_key: 1, focus_count: true }
    }
}

impl NewTracks {
    /// Returns the row currently targeted by keyboard shortcuts.
    pub fn active_row(&self) -> Option<&NewTrackRow> {
        self.rows.get(self.active)
    }

    /// Inserts a default row after `index` and moves focus to its count.
    fn insert_after(&mut self, index: usize) {
        if self.rows.len() >= MAX_TRACKS || self.rows.get(index).is_none() {
            return;
        }
        let Some(next) = self.next_key.checked_add(1) else { return };
        self.rows.insert(index + 1, NewTrackRow { key: self.next_key, ..NewTrackRow::default() });
        self.next_key = next;
        self.active = index + 1;
        self.focus_count = true;
    }

    /// Removes `index` while retaining at least one row and a valid active row.
    fn remove(&mut self, index: usize) {
        if self.rows.len() <= 1 || self.rows.get(index).is_none() {
            return;
        }
        self.rows.remove(index);
        if index == self.active {
            self.active = index.min(self.rows.len().saturating_sub(1));
            self.focus_count = true;
        } else if index < self.active {
            self.active = self.active.saturating_sub(1);
        }
    }

    /// Handles the row, format, type and timebase shortcuts and reports a row action.
    fn keys(&mut self, ctx: &egui::Context) -> bool {
        let mac = ctx.os() == egui::os::OperatingSystem::Mac;
        let mut row_action = false;
        ctx.input_mut(|i| {
            i.events.retain(|event| {
                let Event::Key { key, pressed: true, modifiers: m, .. } = event else { return true };
                if !m.command {
                    return true;
                }
                if m.shift {
                    match key {
                        Key::ArrowDown => self.insert_after(self.active),
                        Key::ArrowUp => self.remove(self.active),
                        _ => return true,
                    }
                    row_action = true;
                    return false;
                }
                if m.alt && m.ctrl && mac {
                    return true;
                }
                let Some(row) = self.rows.get_mut(self.active) else { return true };
                let forward = matches!(key, Key::ArrowRight | Key::ArrowDown);
                match key {
                    Key::ArrowLeft | Key::ArrowRight if !m.alt => {
                        if has_format(&row.kind) {
                            let index = ChannelFormat::ALL.iter().position(|f| f.label() == row.format).unwrap_or(0);
                            if let Some(next) = ChannelFormat::ALL.get(cycle_index(index, ChannelFormat::ALL.len(), forward)) {
                                row.format = next.label().to_string();
                            }
                        }
                    }
                    Key::ArrowUp | Key::ArrowDown if m.alt => {
                        if has_timebase(&row.kind) {
                            row.timebase = if row.timebase == "ticks" { "samples" } else { "ticks" }.to_string();
                        }
                    }
                    Key::ArrowUp | Key::ArrowDown => {
                        let kinds: Vec<TrackKind> = picker_kinds().map(|(_, k)| k).collect();
                        let index = kinds.iter().position(|k| k.id() == row.kind).unwrap_or(0);
                        if let Some(next) = kinds.get(cycle_index(index, kinds.len(), forward)) {
                            row.set_kind(*next);
                        }
                    }
                    _ => return true,
                }
                false
            });
        });
        row_action
    }

    /// Draws the band, every creation row and the foot, and returns one atomic `track.new` request when submitted.
    pub(crate) fn show(&mut self, ui: &mut Ui, enter: bool) -> Option<Value> {
        let row_action = self.keys(ui.ctx());
        ui.spacing_mut().interact_size.y = 24.0;
        let widths = RowWidths::new(ui);
        let width = widths.total(ui) + 2.0 * (SIDE + WELL + 1.0);
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 0.0;
        let (band, _) = ui.allocate_exact_size(vec2(width, BAND), Sense::hover());
        let row_action = egui::Frame::NONE.inner_margin(SIDE).show(ui, |ui| self.rows(ui, &widths) || row_action).inner;
        let total = self.rows.iter().fold(0_u32, |total, row| total.saturating_add(row.count));
        let can_create = !self.rows.is_empty() && total <= MAX_TRACKS as u32;
        let t = Tokens::current();
        let foot = egui::Frame::NONE
            .fill(t.toolbar_bg)
            .corner_radius(egui::CornerRadius { nw: 0, ne: 0, sw: dashboard::ROUND, se: dashboard::ROUND })
            .inner_margin(egui::Margin::symmetric(SIDE as i8, 10));
        let foot = foot.show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.horizontal(|ui| {
                if !can_create {
                    ui.colored_label(ui.visuals().error_fg_color, crate::localization::text("Create up to 128 tracks at a time."));
                }
                // Enter on a focused row button changes that row only; it must not also submit the dialog.
                crate::dialogs::foot_buttons(ui, "Create", enter && !row_action, can_create)
            })
            .inner
        });
        ui.painter().hline(foot.response.rect.x_range(), foot.response.rect.min.y, Stroke::new(1.0, t.border));
        // As wide as the rows made the dialog.
        self.band(ui, Rect::from_x_y_ranges(foot.response.rect.x_range(), band.y_range()));
        (foot.inner && !row_action).then(|| json!({"rows": self.rows.iter().map(NewTrackRow::params).collect::<Vec<_>>()}))
    }

    /// The band with the logo and the title. Drawn after the rest, so that its cross is the last stop of the keyboard.
    fn band(&self, ui: &mut Ui, band: Rect) {
        let p = ui.painter().clone();
        let at = dashboard::title_band(&p, band, crate::localization::text("New Tracks"));
        let (resp, lit) = dashboard::button(ui, at, "cross", crate::localization::text("Close"), true);
        dashboard::cross(&p, at, lit);
        if resp.clicked() {
            ui.ctx().memory_mut(|m| m.data.insert_temp(egui::Id::unique("dlg_cancel"), true));
        }
    }

    /// Draws the creation rows and says whether one was added or removed.
    fn rows(&mut self, ui: &mut Ui, widths: &RowWidths) -> bool {
        // The old row must not consume text on the first frame after adding a new one.
        if self.focus_count && ui.is_enabled() && !ui.is_sizing_pass() {
            ui.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        let mut insert = None;
        let mut remove = None;
        let len = self.rows.len();
        let t = Tokens::current();
        let well = egui::Frame::NONE.fill(t.playlist_bg).stroke(Stroke::new(1.0, t.border)).corner_radius(4).inner_margin(WELL);
        well.show(ui, |ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 6.0);
            egui::ScrollArea::vertical().id_salt("new_tracks_rows").max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                for (index, row) in self.rows.iter_mut().enumerate() {
                    // Explicit row IDs keep editing state with the row when rows above it are removed.
                    let id = egui::Id::unique(("new_tracks_row", row.key));
                    let rect =
                        egui::Rect::from_min_size(ui.available_rect_before_wrap().min, vec2(ui.available_width(), ui.spacing().interact_size.y));
                    ui.scope_builder(
                        egui::UiBuilder::new().scope_id(id).max_rect(rect).layout(egui::Layout::left_to_right(egui::Align::Center)),
                        |ui| {
                            let label = ui.label(crate::localization::text("Create"));
                            let counter = ui
                                .scope_builder(egui::UiBuilder::new().scope_id(id.with("count")), |ui| {
                                    ui.spacing_mut().interact_size.x = widths.count;
                                    if self.focus_count && index == self.active && ui.is_enabled() && !ui.is_sizing_pass() {
                                        ui.memory_mut(|m| m.request_focus(ui.next_auto_id()));
                                        self.focus_count = false;
                                    }
                                    ui.add(egui::DragValue::new(&mut row.count).speed(1.0).range(1..=128)).labelled_by(label.id)
                                })
                                .inner;
                            row.count = row.count.clamp(1, 128);
                            if counter.has_focus() || counter.clicked() {
                                self.active = index;
                            }
                            if counter.gained_focus() {
                                counter.scroll_to_me(Some(egui::Align::Center));
                            }
                            ui.label(crate::localization::text("new"));
                            let format = if has_format(&row.kind) {
                                Some(
                                    egui::ComboBox::from_id_salt("nt_fmt")
                                        .width(widths.format)
                                        .selected_text(crate::localization::text(&row.format))
                                        .show_ui(ui, |ui| {
                                            for f in ChannelFormat::ALL {
                                                ui.selectable_value(&mut row.format, f.label().to_string(), crate::localization::text(f.label()));
                                            }
                                        })
                                        .response
                                        .accessible_name(crate::localization::text("Channel format")),
                                )
                            } else {
                                ui.allocate_space(vec2(widths.format, ui.spacing().interact_size.y));
                                None
                            };
                            let kind = egui::ComboBox::from_id_salt("nt_kind")
                                .width(widths.kind)
                                .selected_text(crate::localization::text(TrackKind::from_id(&row.kind).map_or("Audio Track", |k| k.label())))
                                .show_ui(ui, |ui| {
                                    let mut previous = None;
                                    for (group, k) in picker_kinds() {
                                        if previous.is_some_and(|p| p != group) {
                                            ui.separator();
                                        }
                                        previous = Some(group);
                                        if ui.selectable_label(row.kind == k.id(), crate::localization::text(k.label())).clicked() {
                                            row.set_kind(k);
                                        }
                                    }
                                })
                                .response
                                .accessible_name(crate::localization::text("Track kind"));
                            let timebase = if has_timebase(&row.kind) {
                                ui.label(crate::localization::text("in"));
                                Some(
                                    egui::ComboBox::from_id_salt("nt_tb")
                                        .width(widths.timebase)
                                        .selected_text(crate::localization::text(if row.timebase == "ticks" { "Ticks" } else { "Samples" }))
                                        .show_ui(ui, |ui| {
                                            ui.selectable_value(&mut row.timebase, "samples".to_string(), crate::localization::text("Samples"));
                                            ui.selectable_value(&mut row.timebase, "ticks".to_string(), crate::localization::text("Ticks"));
                                        })
                                        .response
                                        .accessible_name(crate::localization::text("Timebase")),
                                )
                            } else {
                                ui.allocate_space(vec2(text_width(ui, crate::localization::text("in")), ui.spacing().interact_size.y));
                                ui.allocate_space(vec2(widths.timebase, ui.spacing().interact_size.y));
                                None
                            };
                            let label = ui.label(crate::localization::text("Name:"));
                            let name = crate::widgets::named_text_field(
                                ui.add(
                                    egui::TextEdit::singleline(&mut row.name)
                                        .id(id.with("name"))
                                        .desired_width(widths.name)
                                        .min_size(vec2(0.0, ui.spacing().interact_size.y))
                                        .align(egui::Align2::LEFT_CENTER),
                                )
                                .labelled_by(label.id),
                                crate::localization::text("Name:"),
                            );
                            if format.iter().chain(timebase.iter()).chain([&kind, &name]).any(|r| r.clicked() || r.has_focus()) {
                                self.active = index;
                            }
                            let size = vec2(ROW_BUTTON_WIDTH, ui.spacing().interact_size.y);
                            if ui
                                .add_enabled(len > 1, egui::Button::new(crate::localization::text("−")).min_size(size))
                                .on_hover_text(crate::localization::text("Remove this row"))
                                .clicked()
                            {
                                remove = Some(index);
                            }
                            if ui
                                .add_enabled(len < MAX_TRACKS, egui::Button::new(crate::localization::text("+")).min_size(size))
                                .on_hover_text(crate::localization::text("Add a row below"))
                                .clicked()
                            {
                                insert = Some(index);
                            }
                        },
                    );
                }
            });
        });
        let changed = remove.is_some() || insert.is_some();
        if let Some(index) = remove {
            self.active = index;
            self.remove(index);
            ui.ctx().request_repaint();
        } else if let Some(index) = insert {
            self.insert_after(index);
            ui.ctx().request_repaint();
        }
        changed
    }
}

/// Measure all choices with the current UI font, rather than the selected label.
struct RowWidths {
    count: f32,
    format: f32,
    kind: f32,
    timebase: f32,
    name: f32,
}

impl RowWidths {
    /// Measures every possible choice so row columns stay fixed while values change.
    /// The Name field gives way on a screen too narrow for the whole row.
    fn new(ui: &Ui) -> Self {
        let mut widths = Self {
            count: (styled_text_width(ui, "128", &ui.style().drag_value_text_style) + 2.0 * ui.spacing().button_padding.x)
                .ceil()
                .max(ui.spacing().interact_size.x),
            format: combo_width(ui, ChannelFormat::ALL.iter().map(|f| f.label())),
            kind: combo_width(ui, TrackKind::ALL.iter().map(|k| k.label())),
            timebase: combo_width(ui, ["Samples", "Ticks"].into_iter()),
            name: NAME_WIDTH,
        };
        let over = widths.total(ui) + WINDOW_MARGIN - ui.ctx().content_rect().width();
        widths.name = (NAME_WIDTH - over.max(0.0)).max(MIN_NAME_WIDTH);
        widths
    }

    /// Returns the complete width required by one row, including labels and buttons.
    fn total(&self, ui: &Ui) -> f32 {
        let labels: f32 = ["Create", "new", "in", "Name:"].iter().map(|s| text_width(ui, s)).sum();
        labels + self.count + self.format + self.kind + self.timebase + self.name + 2.0 * ROW_BUTTON_WIDTH + 10.0 * ui.spacing().item_spacing.x + 8.0
    }
}

/// Measures ordinary button text with the current theme and font scale.
fn text_width(ui: &Ui, text: &str) -> f32 {
    styled_text_width(ui, text, &TextStyle::Button)
}

/// Measures one string using the supplied egui text style.
fn styled_text_width(ui: &Ui, text: &str, style: &TextStyle) -> f32 {
    let font = style.resolve(ui.style());
    ui.fonts_mut(|f| f.layout_no_wrap(text.to_string(), font, ui.visuals().text_color()).size().x)
}

/// Computes a stable ComboBox width from all labels it may display.
fn combo_width<'a>(ui: &Ui, labels: impl Iterator<Item = &'a str>) -> f32 {
    let longest = labels.map(|s| text_width(ui, s)).fold(0.0, f32::max);
    (longest + ui.spacing().icon_width + ui.spacing().icon_spacing + 2.0 * ui.spacing().button_padding.x + 2.0).ceil()
}

/// Changes kind and updates the default name without replacing a custom name.
pub(crate) fn set_new_track_kind(kind: &mut String, name: &mut String, next: TrackKind) {
    if TrackKind::from_id(kind).is_some_and(|old| name == old.default_name()) {
        *name = next.default_name().to_string();
    }
    *kind = next.id().to_string();
}

/// Reports whether a track kind exposes a channel-format control.
fn has_format(kind: &str) -> bool {
    !matches!(TrackKind::from_id(kind), Some(TrackKind::Midi | TrackKind::Vca | TrackKind::Video))
}

/// Reports whether a track kind exposes a samples/ticks control.
fn has_timebase(kind: &str) -> bool {
    !matches!(TrackKind::from_id(kind), Some(TrackKind::Video))
}

/// The timebase a new track of this kind has when `track.new` is given none.
fn default_timebase(kind: TrackKind) -> &'static str {
    if kind.is_midi() { "ticks" } else { "samples" }
}

/// Moves one position through a circular choice list in either direction.
fn cycle_index(index: usize, len: usize, forward: bool) -> usize {
    if forward {
        if index.saturating_add(1) < len { index.saturating_add(1) } else { 0 }
    } else {
        index.checked_sub(1).unwrap_or(len.saturating_sub(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, SoundApp, dialogs::Dialog};
    use egui::{Modifiers, accesskit::Role};
    use egui_kittest::{Harness, kittest::Queryable};

    /// Opens a settled New Tracks dialog in a macOS UI harness.
    fn harness() -> Harness<'static, SoundApp> {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert!(app.dialogs.open_for_command(&app.engine, "track.new"));
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.ctx.set_os(egui::os::OperatingSystem::Mac);
        h.run_steps(4);
        h
    }

    /// Borrows the dialog model from a test harness.
    fn tracks<'a>(h: &'a Harness<'_, SoundApp>) -> &'a NewTracks {
        let Some(Dialog::NewTracks(tracks)) = &h.state().dialogs.open else { panic!("missing New Tracks dialog") };
        tracks
    }

    /// Mutably borrows the dialog model from a test harness.
    fn tracks_mut<'a>(h: &'a mut Harness<'_, SoundApp>) -> &'a mut NewTracks {
        let Some(Dialog::NewTracks(tracks)) = &mut h.state_mut().dialogs.open else { panic!("missing New Tracks dialog") };
        tracks
    }

    /// Sends one keyboard chord and lets a resized dialog settle.
    fn chord(h: &mut Harness<SoundApp>, m: Modifiers, key: Key) {
        h.key_press_modifiers(m, key);
        // A centered window needs another frame to settle after its row count changes.
        h.run_steps(4);
    }

    /// The order and groups #2203 asks for, written out apart from `KIND_GROUPS`.
    const EXPECTED_GROUPS: [&[TrackKind]; 3] = [
        &[TrackKind::Folder],
        &[TrackKind::Audio, TrackKind::Aux, TrackKind::Master, TrackKind::Midi, TrackKind::Instrument],
        &[TrackKind::Vca, TrackKind::Video],
    ];

    /// Every kind in the expected order: the named groups, then any kind they leave out.
    fn expected_order() -> Vec<TrackKind> {
        let named = EXPECTED_GROUPS.concat();
        let rest = TrackKind::ALL.into_iter().filter(|k| !named.contains(k));
        named.iter().copied().chain(rest).collect()
    }

    /// The kind picker lists every kind exactly once, in the issue's order and groups.
    #[test]
    fn kind_picker_lists_every_kind_once_in_the_issue_order_and_groups() {
        let listed: Vec<TrackKind> = picker_kinds().map(|(_, k)| k).collect();
        for k in TrackKind::ALL {
            assert_eq!(listed.iter().filter(|other| **other == k).count(), 1, "{}", k.label());
        }
        assert_eq!(listed, expected_order());

        // A new group starts exactly where the issue puts a separator.
        let groups: Vec<usize> = picker_kinds().map(|(g, _)| g).collect();
        let named = EXPECTED_GROUPS.iter().map(|g| g.len()).sum::<usize>();
        let starts: Vec<usize> = (1..named).filter(|&i| groups[i] != groups[i - 1]).collect();
        let expected_starts: Vec<usize> = EXPECTED_GROUPS
            .iter()
            .scan(0, |at, g| {
                *at += g.len();
                Some(*at)
            })
            .take(EXPECTED_GROUPS.len() - 1)
            .collect();
        assert_eq!(starts, expected_starts, "{groups:?}");
    }

    /// The open list draws the kinds top to bottom in the issue's order, with a separator's extra
    /// space at each group boundary and none inside a group.
    #[test]
    fn open_kind_list_follows_the_order_with_separators_between_groups() {
        let mut h = harness();
        h.get_by_value("Audio Track").click();
        h.run_steps(2);
        let tops: Vec<f32> = EXPECTED_GROUPS.concat().iter().map(|k| h.get_by_role_and_label(Role::Button, k.label()).rect().min.y).collect();
        let gaps: Vec<f32> = tops.windows(2).map(|w| w[1] - w[0]).collect();
        assert!(gaps.iter().all(|g| *g > 0.0), "the list follows the order: {tops:?}");
        let boundaries = [EXPECTED_GROUPS[0].len() - 1, EXPECTED_GROUPS[0].len() + EXPECTED_GROUPS[1].len() - 1];
        let widest_inside = gaps.iter().enumerate().filter(|(i, _)| !boundaries.contains(i)).map(|(_, g)| *g).fold(0.0, f32::max);
        for b in boundaries {
            assert!(gaps[b] > widest_inside + 1.0, "a separator after {:?}: {gaps:?}", EXPECTED_GROUPS.concat()[b]);
        }
    }

    /// The kind shortcut steps through every kind in the issue's order, both ways, wrapping at the
    /// ends, and each step gives the row that kind's default name.
    #[test]
    fn kind_shortcut_cycles_every_kind_in_order_both_ways() {
        let mut h = harness();
        let order = expected_order();
        let n = order.len();
        let start = order.iter().position(|k| *k == TrackKind::Audio).unwrap();
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        for (key, step) in [(Key::ArrowDown, 1), (Key::ArrowUp, n - 1)] {
            for i in 1..=n {
                chord(&mut h, cmd, key);
                let want = order[(start + i * step) % n];
                let row = &tracks(&h).rows[0];
                assert_eq!((row.kind.as_str(), row.name.as_str()), (want.id(), want.default_name()), "{key:?} step {i}");
            }
        }
    }

    /// A track made in this window has the timebase that `track.new` gives its kind by itself: ticks for MIDI and
    /// instrument tracks.
    #[test]
    fn a_kind_chosen_in_the_list_or_with_the_keys_brings_its_own_timebase() {
        for (kind, keys) in TrackKind::ALL.into_iter().flat_map(|kind| [(kind, false), (kind, true)]) {
            let mut h = harness();
            if keys {
                let steps = expected_order().iter().cycle().skip_while(|k| **k != TrackKind::Audio).position(|k| *k == kind).unwrap();
                for _ in 0..steps {
                    chord(&mut h, Modifiers { command: true, mac_cmd: true, ..Default::default() }, Key::ArrowDown);
                }
            } else {
                h.get_by_value("Audio Track").click();
                h.run_steps(2);
                // Where the list is shorter than its rows, a click on a row that is cut off misses.
                h.get_by_role_and_label(Role::Button, kind.label()).scroll_to_me();
                h.run_steps(4);
                h.get_by_role_and_label(Role::Button, kind.label()).click();
                h.run_steps(2);
            }
            h.get_by_role_and_label(Role::Button, "Create").click();
            h.run_steps(2);
            h.state_mut().engine.execute("track.new", &json!({"kind": kind.id()})).unwrap();
            let made: Vec<_> = h.state().engine.session().tracks.iter().map(|t| (t.kind, t.ticks_timebase)).collect();
            assert_eq!(made[0], made[1], "{}, with the keys: {keys}", kind.label());
        }
    }

    /// A timebase chosen for the row stays when its kind changes.
    #[test]
    fn a_chosen_timebase_stays_when_the_kind_changes() {
        let mut h = harness();
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        chord(&mut h, Modifiers { alt: true, ..cmd }, Key::ArrowDown);
        assert_eq!(tracks(&h).rows[0].timebase, "ticks", "chosen for an audio track");
        chord(&mut h, cmd, Key::ArrowDown);
        assert_eq!((tracks(&h).rows[0].kind.as_str(), tracks(&h).rows[0].timebase.as_str()), ("aux", "ticks"));
    }

    /// Every selectable label retains its column's maximum measured width.
    #[test]
    fn every_choice_keeps_the_same_field_widths_and_name_position() {
        let mut h = harness();
        let format = h.get_by_value("Mono").rect();
        let kind = h.get_by_value("Audio Track").rect();
        let timebase = h.get_by_value("Samples").rect();
        let name = h.get_by_role_and_label(Role::TextInput, "Name:").rect();
        assert!(name.width() >= NAME_WIDTH);
        for f in ChannelFormat::ALL {
            tracks_mut(&mut h).rows[0].format = f.label().to_string();
            h.run_steps(2);
            assert_eq!(h.get_by_value(f.label()).rect().width(), format.width(), "{}", f.label());
            assert_eq!(h.get_by_role_and_label(Role::TextInput, "Name:").rect(), name);
        }
        for k in TrackKind::ALL {
            tracks_mut(&mut h).rows[0].kind = k.id().to_string();
            h.run_steps(2);
            assert_eq!(h.get_by_value(k.label()).rect().width(), kind.width(), "{}", k.label());
            let current_name = h.get_by_role_and_label(Role::TextInput, "Name:").rect();
            assert_eq!((current_name.min.x, current_name.width()), (name.min.x, name.width()));
        }
        tracks_mut(&mut h).rows[0].kind = "audio".to_string();
        tracks_mut(&mut h).rows[0].timebase = "ticks".to_string();
        tracks_mut(&mut h).rows[0].count = 128;
        h.run_steps(2);
        assert_eq!(h.get_by_value("Ticks").rect().width(), timebase.width());
        assert_eq!(h.get_by_role_and_label(Role::TextInput, "Name:").rect(), name);
        h.ctx.global_style_mut(|s| s.drag_value_text_style = TextStyle::Heading);
        tracks_mut(&mut h).rows[0].count = 1;
        h.run_steps(4);
        let larger_font_name = h.get_by_role_and_label(Role::TextInput, "Name:").rect();
        tracks_mut(&mut h).rows[0].count = 128;
        h.run_steps(2);
        assert_eq!(h.get_by_role_and_label(Role::TextInput, "Name:").rect(), larger_font_name);
    }

    /// Hidden controls retain their layout space for kinds that do not use them.
    #[test]
    fn inapplicable_fields_are_hidden_without_moving_the_other_columns() {
        let mut h = harness();
        let name = h.get_by_role_and_label(Role::TextInput, "Name:").rect();
        let all_fields = h.get_all_by_role(Role::ComboBox).count();

        for kind in [TrackKind::Midi, TrackKind::Vca] {
            tracks_mut(&mut h).rows[0].kind = kind.id().to_string();
            h.run_steps(2);
            assert_eq!(h.get_all_by_role(Role::ComboBox).count(), all_fields - 1, "{}", kind.label());
            let current_name = h.get_by_role_and_label(Role::TextInput, "Name:").rect();
            assert_eq!((current_name.min.x, current_name.width()), (name.min.x, name.width()));
        }

        tracks_mut(&mut h).rows[0].kind = TrackKind::Video.id().to_string();
        h.run_steps(2);
        assert_eq!(h.get_all_by_role(Role::ComboBox).count(), all_fields - 2);
        let current_name = h.get_by_role_and_label(Role::TextInput, "Name:").rect();
        assert_eq!((current_name.min.x, current_name.width()), (name.min.x, name.width()));
    }

    /// Submitted rows omit controls that are hidden for their selected track kind.
    #[test]
    fn inapplicable_fields_are_omitted_from_row_parameters() {
        let row = NewTrackRow {
            count: 2,
            format: "Stereo".into(),
            kind: TrackKind::Midi.id().into(),
            timebase: "ticks".into(),
            name: "MIDI".into(),
            ..NewTrackRow::default()
        };
        assert_eq!(row.params(), json!({"count": 2, "kind": "midi", "timebase": "ticks", "name": "MIDI"}));

        let row = NewTrackRow { kind: TrackKind::Vca.id().into(), name: "VCA".into(), ..row };
        assert_eq!(row.params(), json!({"count": 2, "kind": "vca", "timebase": "ticks", "name": "VCA"}));

        let row = NewTrackRow { kind: TrackKind::Video.id().into(), name: "Video".into(), ..row };
        assert_eq!(row.params(), json!({"count": 2, "kind": "video", "name": "Video"}));
    }

    /// Both supported add/remove shortcut variants preserve independent row state.
    #[test]
    fn both_requested_row_chords_focus_the_new_count_and_preserve_other_rows() {
        for alt in [false, true] {
            let mut h = harness();
            let row_chord = Modifiers { command: true, mac_cmd: true, ctrl: true, shift: true, alt };
            tracks_mut(&mut h).rows[0].name = "Dialogue".into();
            chord(&mut h, row_chord, Key::ArrowDown);
            assert_eq!(tracks(&h).rows.len(), 2);
            assert_eq!(tracks(&h).active, 1);
            h.event(Event::Text("7".into()));
            h.run_steps(2);
            assert_eq!(tracks(&h).rows[1].count, 7);
            assert_eq!(tracks(&h).rows[0].count, 1);
            assert_eq!(tracks(&h).rows[0].name, "Dialogue");
            chord(&mut h, Modifiers { command: true, mac_cmd: true, ..Default::default() }, Key::ArrowDown);
            assert_eq!(tracks(&h).rows[1].kind, "aux");
            assert_eq!(tracks(&h).rows[0].kind, "audio");
            chord(&mut h, row_chord, Key::ArrowUp);
            assert_eq!(tracks(&h).rows.len(), 1);
            assert_eq!(tracks(&h).rows[0].name, "Dialogue");
            chord(&mut h, row_chord, Key::ArrowUp);
            assert_eq!(tracks(&h).rows.len(), 1, "the last row cannot be removed");
            assert!(h.state().engine.session().tracks.is_empty());
        }
    }

    /// Each row's add and remove buttons act at that row's position.
    #[test]
    fn plus_and_minus_buttons_operate_on_their_own_row() {
        let mut h = harness();
        h.get_by_role_and_label(Role::Button, "+").click();
        h.run_steps(4);
        let names: Vec<_> = h.get_all_by_role_and_label(Role::TextInput, "Name:").map(|n| n.rect()).collect();
        assert_eq!(names.len(), 2);
        assert_eq!(names[0].min.x, names[1].min.x);
        assert_eq!(names[0].width(), names[1].width());
        assert!(names[1].min.y - names[0].min.y <= 32.0, "rows must stay compact: {names:?}");
        tracks_mut(&mut h).rows[0].name = "Dialogue".into();
        tracks_mut(&mut h).rows[1].name = "Effects".into();
        h.get_all_by_role_and_label(Role::Button, "+").next().unwrap().click();
        h.run_steps(4);
        assert_eq!(tracks(&h).rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Dialogue", "Audio", "Effects"]);
        h.get_all_by_role_and_label(Role::Button, "−").nth(1).unwrap().click();
        h.run_steps(4);
        assert_eq!(tracks(&h).rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Dialogue", "Effects"]);
    }

    /// Enter on a focused row button changes the rows without also creating tracks.
    #[test]
    fn enter_on_row_buttons_does_not_submit_the_dialog() {
        let mut h = harness();
        h.get_by_role_and_label(Role::Button, "+").focus();
        chord(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(tracks(&h).rows.len(), 2);
        assert!(h.state().engine.session().tracks.is_empty());

        h.get_all_by_role_and_label(Role::Button, "−").next().unwrap().focus();
        chord(&mut h, Modifiers::NONE, Key::Enter);
        assert_eq!(tracks(&h).rows.len(), 1);
        assert!(h.state().engine.session().tracks.is_empty());
    }

    /// Enter on the focused Cancel button closes the dialog without creating tracks.
    #[test]
    fn enter_on_cancel_does_not_submit_the_dialog() {
        let mut h = harness();
        h.get_by_role_and_label(Role::Button, "Cancel").focus();
        chord(&mut h, Modifiers::NONE, Key::Enter);
        assert!(h.state().dialogs.open.is_none());
        assert!(h.state().engine.session().tracks.is_empty());
    }

    /// Removing a preceding row does not transfer widget state to another row.
    #[test]
    fn removing_an_earlier_row_keeps_editing_state_with_the_surviving_row() {
        let mut h = harness();
        chord(&mut h, Modifiers { command: true, mac_cmd: true, shift: true, ctrl: true, ..Default::default() }, Key::ArrowDown);
        h.event(Event::Text("42".into()));
        h.run_steps(2);
        let focused = h.ctx.memory(|m| m.focused());
        let key = tracks(&h).rows[1].key;
        tracks_mut(&mut h).remove(0);
        h.run_steps(2);
        assert_eq!(tracks(&h).rows[0].key, key);
        assert_eq!(tracks(&h).rows[0].count, 42);
        assert_eq!(h.ctx.memory(|m| m.focused()), focused);
        chord(&mut h, Modifiers::NONE, Key::ArrowUp);
        assert_eq!(tracks(&h).rows[0].count, 43);
    }

    /// A clicked row receives later shortcuts without altering its custom name.
    #[test]
    fn clicking_a_different_row_targets_its_chords_and_keeps_its_custom_name() {
        let mut h = harness();
        chord(&mut h, Modifiers { command: true, mac_cmd: true, shift: true, ctrl: true, ..Default::default() }, Key::ArrowDown);
        tracks_mut(&mut h).rows[0].name = "Dialogue".into();
        h.get_all_by_role_and_label(Role::TextInput, "Name:").next().unwrap().click();
        h.run_steps(2);
        let cmd = Modifiers { command: true, mac_cmd: true, ..Default::default() };
        chord(&mut h, cmd, Key::ArrowDown);
        chord(&mut h, cmd, Key::ArrowRight);
        chord(&mut h, Modifiers { alt: true, ..cmd }, Key::ArrowUp);
        let rows = &tracks(&h).rows;
        assert_eq!(
            (&rows[0].kind, &rows[0].format, &rows[0].timebase, &rows[0].name),
            (&"aux".to_string(), &"Stereo".to_string(), &"ticks".to_string(), &"Dialogue".to_string())
        );
        assert_eq!((&rows[1].kind, &rows[1].format, &rows[1].timebase), (&"audio".to_string(), &"Mono".to_string(), &"samples".to_string()));
        assert_eq!((rows[0].count, rows[1].count), (1, 1));
    }

    /// Submitting several rows creates and undoes them as one engine action.
    #[test]
    fn create_submits_every_row_and_undo_removes_the_whole_creation() {
        let mut h = harness();
        tracks_mut(&mut h).rows[0].count = 2;
        chord(&mut h, Modifiers { command: true, mac_cmd: true, shift: true, ctrl: true, ..Default::default() }, Key::ArrowDown);
        let row = &mut tracks_mut(&mut h).rows[1];
        row.kind = "aux".into();
        row.format = "Stereo".into();
        row.name = "Reverb".into();
        chord(&mut h, Modifiers::NONE, Key::Enter);
        assert!(h.state().dialogs.open.is_none());
        assert_eq!(
            h.state().engine.session().tracks.iter().map(|t| t.kind).collect::<Vec<_>>(),
            [TrackKind::Audio, TrackKind::Audio, TrackKind::Aux]
        );
        assert_eq!(h.state().engine.session().tracks[2].name, "Reverb");
        assert!(h.state().engine.session().markers.is_empty());
        assert!(h.state_mut().engine.undo());
        assert!(h.state().engine.session().tracks.is_empty());
        assert!(!h.state().engine.can_undo());
    }

    /// The aggregate 128-track limit disables creation while leaving cancellation usable.
    #[test]
    fn too_many_tracks_disable_create_but_leave_cancel_available() {
        let mut h = harness();
        tracks_mut(&mut h).rows[0].count = 128;
        chord(&mut h, Modifiers { command: true, mac_cmd: true, shift: true, ctrl: true, ..Default::default() }, Key::ArrowDown);
        chord(&mut h, Modifiers::NONE, Key::Enter);
        assert!(h.state().dialogs.open.is_some());
        assert!(h.state().engine.session().tracks.is_empty());
        h.get_by_role_and_label(Role::Button, "Cancel").click();
        h.run_steps(2);
        assert!(h.state().dialogs.open.is_none());
    }
}
