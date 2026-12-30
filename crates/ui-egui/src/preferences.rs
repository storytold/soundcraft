//! Orion-Studio / Setup › Preferences.

use crate::SoundApp;
use crate::pref_hooks::{Act, act};
use crate::theme::{ThemeMode, Tokens};
use egui::{Key, Modifiers, RichText, Stroke, vec2};
use serde_json::json;
use soundcraft_engine::prefs::{Kind, Prefs, pref};
use std::collections::BTreeMap;

const PREFERENCES_WINDOW_WIDTH: f32 = 900.0;
const PREFERENCES_WINDOW_HEIGHT: f32 = 760.0;
const PREFERENCES_BODY_HEIGHT: f32 = 640.0;
const PREFERENCES_SCREEN_MARGIN: f32 = 24.0;
const PREFERENCES_MIN_HEIGHT: f32 = 320.0;

/// One of the pages exposed by the Preferences window, in shortcut order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferencesPage {
    // Pages that are no longer there were saved as `agents` and `collaboration`.
    #[default]
    #[serde(alias = "agents", alias = "collaboration")]
    Display,
    Operation,
    Editing,
    Mixing,
    Metering,
    Processing,
    Midi,
    Synchronization,
}

/// Controls when optional interface animation and decoration are reduced.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReduceVisualEffects {
    #[default]
    Never,
    Playback,
    Always,
}

impl ReduceVisualEffects {
    pub const ALL: [Self; 3] = [Self::Never, Self::Playback, Self::Always];

    /// Returns the text shown for this mode in preference selectors.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Never => "Never",
            Self::Playback => "Only During Playback",
            Self::Always => "Always",
        }
    }

    /// Returns the stable command and persistence identifier for this mode.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Never => "never",
            Self::Playback => "playback",
            Self::Always => "always",
        }
    }

    /// Parses a command or persistence identifier into a visual-effects mode.
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "never" => Some(Self::Never),
            "playback" => Some(Self::Playback),
            "always" => Some(Self::Always),
            _ => None,
        }
    }
}

/// The level a send made in the Mix window starts at (Mixing › Sends Default to).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SendsDefault {
    // Stored and set (`ui.set`) with the same ids as `ui.sends_default` takes.
    #[default]
    #[serde(rename = "-inf")]
    NegativeInfinity,
    #[serde(rename = "0")]
    Unity,
}

impl SendsDefault {
    pub const ALL: [Self; 2] = [Self::NegativeInfinity, Self::Unity];

    /// Returns the text shown for this level in the preference selector.
    pub const fn label(self) -> &'static str {
        match self {
            Self::NegativeInfinity => "−∞ dB",
            Self::Unity => "0 dB",
        }
    }

    /// Returns the stable command and persistence identifier for this level.
    pub const fn id(self) -> &'static str {
        match self {
            Self::NegativeInfinity => "-inf",
            Self::Unity => "0",
        }
    }

    /// Parses a command or persistence identifier into a default send level.
    pub fn parse(id: &str) -> Option<Self> {
        match id {
            "-inf" => Some(Self::NegativeInfinity),
            "0" => Some(Self::Unity),
            _ => None,
        }
    }

    /// The send level in dB; −∞ is the mixer's -144 dB floor.
    pub const fn level_db(self) -> f32 {
        match self {
            Self::NegativeInfinity => -144.0,
            Self::Unity => 0.0,
        }
    }
}

impl PreferencesPage {
    pub const ALL: [Self; 8] =
        [Self::Display, Self::Operation, Self::Editing, Self::Mixing, Self::Metering, Self::Processing, Self::Midi, Self::Synchronization];

    /// Returns the page title shown in the tab strip.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Display => "Display",
            Self::Operation => "Operation",
            Self::Editing => "Editing",
            Self::Mixing => "Mixing",
            Self::Metering => "Metering",
            Self::Processing => "Processing",
            Self::Midi => "MIDI",
            Self::Synchronization => "Synchronization",
        }
    }

    /// Returns the static section catalog belonging to this page.
    const fn sections(self) -> &'static [Section] {
        match self {
            Self::Display => DISPLAY,
            Self::Operation => OPERATION,
            Self::Editing => EDITING,
            Self::Mixing => MIXING,
            Self::Metering => METERING,
            Self::Processing => PROCESSING,
            Self::Midi => MIDI,
            Self::Synchronization => SYNCHRONIZATION,
        }
    }
}

/// Values edited in the window before the user applies or cancels them.
#[derive(Debug, Clone)]
struct PreferencesDraft {
    theme: ThemeMode,
    reduce_visual_effects: ReduceVisualEffects,
    undo_levels: usize,
    sends_default: SendsDefault,
    prefs: Prefs,
    language: crate::localization::Language,
    dashboard_at_start: bool,
    delays_in_ms: bool,
    /// The session's own settings that were switched here, by command.
    session: BTreeMap<&'static str, bool>,
    theme_edited: bool,
    reduce_visual_effects_edited: bool,
    undo_levels_edited: bool,
    sends_default_edited: bool,
}

impl PreferencesDraft {
    /// Starts a clean draft from the current live, per-machine settings.
    fn from_live(app: &SoundApp) -> Self {
        Self {
            theme: app.ui.theme,
            reduce_visual_effects: app.ui.reduce_visual_effects,
            undo_levels: app.ui.undo_levels,
            sends_default: app.ui.sends_default,
            prefs: app.ui.prefs.clone(),
            language: app.ui.language,
            dashboard_at_start: app.ui.dashboard_at_start,
            delays_in_ms: app.ui.delays_in_ms,
            session: BTreeMap::new(),
            theme_edited: false,
            reduce_visual_effects_edited: false,
            undo_levels_edited: false,
            sends_default_edited: false,
        }
    }

    /// Pulls in scripted setting changes while retaining fields edited in this window.
    fn sync_unedited_from_live(&mut self, app: &SoundApp) {
        if !self.theme_edited {
            self.theme = app.ui.theme;
        }
        if !self.reduce_visual_effects_edited {
            self.reduce_visual_effects = app.ui.reduce_visual_effects;
        }
        if !self.undo_levels_edited {
            self.undo_levels = app.ui.undo_levels;
        }
        if !self.sends_default_edited {
            self.sends_default = app.ui.sends_default;
        }
    }

    /// Remembers which values the user changed during the current UI frame.
    fn remember_user_edits(&mut self, before: Self) {
        self.theme_edited |= self.theme != before.theme;
        self.reduce_visual_effects_edited |= self.reduce_visual_effects != before.reduce_visual_effects;
        self.undo_levels_edited |= self.undo_levels != before.undo_levels;
        self.sends_default_edited |= self.sends_default != before.sends_default;
    }
}

/// Transient Preferences-window state that is never stored in a session.
#[derive(Debug, Default)]
pub struct PreferencesState {
    search: String,
    draft: Option<PreferencesDraft>,
    popup_open: bool,
}

impl PreferencesState {
    /// Drops unapplied values and search text when the window is closed by any route.
    pub(crate) fn discard_draft(&mut self) {
        self.draft = None;
        self.search.clear();
        self.popup_open = false;
    }
}

/// A control of the window.
#[derive(Clone, Copy)]
enum Control {
    /// One of [`soundcraft_engine::prefs`], by its key.
    Pref(&'static str),
    /// A setting of the session, that a command and a menu also switch: the command, its flag and its name.
    Session(&'static str, &'static str, &'static str),
    /// A button that acts at once.
    Act(Act, &'static str),
    Theme,
    Language,
    ReduceVisualEffects,
    UndoLevels,
    SendsDefault,
    DashboardAtStart,
    DelaysInMs,
}

impl Control {
    /// Returns the user-facing name used by the control and search index.
    fn label(self) -> &'static str {
        match self {
            Self::Pref(key) => pref(key).map_or("", |p| p.label),
            Self::Session(_, _, label) | Self::Act(_, label) => label,
            Self::Theme => "UI Theme",
            Self::Language => "Language",
            Self::ReduceVisualEffects => "Reduce Visual Effects",
            Self::UndoLevels => "Levels of Undo",
            Self::SendsDefault => "Sends Default to",
            Self::DashboardAtStart => "Show Dashboard Window at Startup",
            Self::DelaysInMs => "Delays in Milliseconds",
        }
    }

    const fn description(self) -> Option<&'static str> {
        match self {
            Self::Theme => Some("Choose the app's light or dark appearance, or follow the system setting."),
            Self::ReduceVisualEffects => Some("Reduce optional animation and decoration during playback or all the time."),
            Self::UndoLevels => Some("Set how many recent edits can be undone."),
            Self::SendsDefault => Some("Choose the starting level for new sends in the Mix window."),
            _ => None,
        }
    }

    /// Builds the searchable text from a control's label, value and available choices.
    fn search_text(self) -> String {
        let both = bilingual;
        let options = |labels: Vec<&'static str>| labels.into_iter().map(both).collect::<Vec<_>>().join(" ");
        let mut text = both(self.label());
        let more = match self {
            Self::Pref(key) => match pref(key).map(|p| p.kind) {
                Some(Kind::Choice(labels, _)) => options(labels.to_vec()),
                _ => String::new(),
            },
            Self::ReduceVisualEffects => options(ReduceVisualEffects::ALL.map(ReduceVisualEffects::label).to_vec()),
            Self::SendsDefault => options(SendsDefault::ALL.map(SendsDefault::label).to_vec()),
            _ => String::new(),
        };
        for part in [more, self.description().map(both).unwrap_or_default()].iter().filter(|part| !part.is_empty()) {
            text.push(' ');
            text.push_str(part);
        }
        text
    }
}

/// A titled group of controls within a preference page.
#[derive(Clone, Copy)]
struct Section {
    title: &'static str,
    controls: &'static [Control],
}

const DISPLAY: &[Section] = &[
    Section {
        title: "Basics",
        controls: &[
            Control::Pref("track_numbers_with_hidden"),
            Control::Pref("opening_animation"),
            Control::Pref("tool_tips"),
            Control::Pref("tool_tip_delay"),
            Control::Pref("edit_length"),
            Control::Pref("plugin_menus"),
            Control::Language,
            Control::Theme,
            Control::ReduceVisualEffects,
        ],
    },
    Section {
        title: "General Color",
        controls: &[Control::Pref("note_velocity_colors"), Control::Pref("track_colors"), Control::Pref("clip_colors")],
    },
    Section {
        title: "Warnings & Dialogs",
        controls: &[
            Control::Act(Act::ResetHints, "Reset “Don’t Show This Again” Settings"),
            Control::DashboardAtStart,
            Control::Pref("dashboard_after_close"),
        ],
    },
    Section {
        title: "Marker Colors",
        controls: &[
            Control::Pref("marker_random_colors"),
            Control::Session("view.marker_ruler_lane_color", "view.marker.ruler_lane_color", "Show Marker Lane Colors in Timeline Rulers"),
            Control::Session("view.marker_track_lane_color", "view.marker.track_lane_color", "Show Marker Lane Colors in Tracks"),
        ],
    },
    Section {
        title: "Pinned Tracks",
        controls: &[
            Control::Session("view.edit_pinned_tracks", "edit_view.pinned_tracks", "Pinned Tracks"),
            Control::Pref("pinned_auto"),
            Control::Pref("pinned_height"),
        ],
    },
];

const OPERATION: &[Section] = &[
    Section {
        title: "Transport",
        controls: &[
            Control::Session("options.insertion_follows_playback", "insertion_follows_playback", "Timeline Insertion and Play Start Follow Playback"),
            Control::Pref("scrub_moves_insertion"),
            Control::Pref("wind_audio"),
            Control::Pref("wind_latch"),
            Control::Pref("wind_speed"),
            Control::Pref("step_seconds"),
            Control::Session("options.dynamic_transport", "options.dynamic_transport", "Dynamic Transport"),
            Control::Session("options.link_timeline_edit", "link_timeline_edit", "Link Timeline and Edit Selection"),
        ],
    },
    Section {
        title: "Record",
        controls: &[
            Control::Pref("arm_buttons"),
            Control::Pref("arm_automation"),
            Control::Pref("link_record_faders"),
            Control::Pref("mute_armed_stopped"),
            Control::Pref("track_record_lock"),
            Control::Pref("transport_record_lock"),
            Control::Pref("disarm_input"),
        ],
    },
    Section { title: "Auto Backup", controls: &[Control::Pref("backups"), Control::Pref("backups_kept"), Control::Pref("backup_minutes")] },
    Section { title: "Miscellaneous", controls: &[Control::Pref("wheel_snaps"), Control::Pref("auto_fade_ms")] },
    Section { title: "Logging", controls: &[Control::Act(Act::SaveLogs, "Save Logs")] },
];

const EDITING: &[Section] = &[
    Section { title: "Clips", controls: &[Control::Pref("gain_nudge_db"), Control::Pref("number_keys"), Control::Pref("audio_double_click")] },
    Section {
        title: "Fades",
        controls: &[Control::Pref("fade_corners"), Control::Pref("fade_in_shape"), Control::Pref("fade_out_shape"), Control::Pref("crossfade_shape")],
    },
    Section { title: "Tracks", controls: &[Control::Pref("tick_tracks"), Control::Pref("playlists_at")] },
    Section {
        title: "Zoom Toggle",
        controls: &[Control::Pref("zoom_toggle_horizontal"), Control::Pref("zoom_toggle_height"), Control::Pref("zoom_toggle_clears")],
    },
    Section {
        title: "Memory Locations",
        controls: &[
            Control::Pref("recall_marker_track"),
            Control::Session(
                "options.marker_target_follows_selection",
                "options.marker_target_follows_first_selected_track",
                "Marker Target Follows First Selected Track",
            ),
        ],
    },
    Section { title: "Undo", controls: &[Control::UndoLevels] },
];

const MIXING: &[Section] = &[
    Section {
        title: "Setup",
        controls: &[
            Control::SendsDefault,
            Control::Pref("default_eq"),
            Control::Pref("default_eq_slot"),
            Control::Pref("default_dynamics"),
            Control::Pref("default_dynamics_slot"),
        ],
    },
    Section { title: "Windows", controls: &[Control::Pref("edit_follows_selection"), Control::Pref("mix_follows_selection")] },
    Section {
        title: "Automation",
        controls: &[
            Control::Pref("thin_after_pass"),
            Control::Pref("thin_degree"),
            Control::Pref("after_write"),
            Control::Pref("match_ms"),
            Control::Session("options.automation_follows_edit", "automation_follows_edit", "Automation Follows Edit"),
        ],
    },
    Section {
        title: "Delay Compensation",
        controls: &[Control::Session("options.delay_compensation", "delay_compensation", "Delay Compensation"), Control::DelaysInMs],
    },
    Section {
        title: "Routing Coefficients",
        controls: &[
            Control::Pref("fold_matrix"),
            Control::Pref("fold_surround"),
            Control::Pref("fold_height"),
            Control::Pref("fold_center"),
            Control::Pref("fold_lfe"),
            Control::Pref("fold_51"),
            Control::Pref("fold_71"),
            Control::Act(Act::CurrentFold, "Current Session Fold Down…"),
        ],
    },
];

const METERING: &[Section] = &[
    Section {
        title: "Track and Master Meter Types",
        controls: &[Control::Pref("meters_linked"), Control::Pref("track_meters"), Control::Pref("master_meters")],
    },
    Section {
        title: "Advanced Meter Type Settings",
        controls: &[
            Control::Pref("meter_decay"),
            Control::Pref("meter_high"),
            Control::Pref("meter_low"),
            Control::Act(Act::ResetMeters, "Reset Advanced Meter Settings"),
        ],
    },
    Section { title: "Peak / Clip", controls: &[Control::Pref("peak_hold"), Control::Pref("clip_hold")] },
    Section { title: "Display", controls: &[Control::Session("options.pre_fader_metering", "pre_fader_metering", "Pre-Fader Metering")] },
];

const PROCESSING: &[Section] = &[
    Section { title: "Offline Processing", controls: &[Control::Pref("handles"), Control::Pref("handle_seconds")] },
    Section { title: "Import", controls: &[Control::Pref("import_copies")] },
    Section { title: "Elastic Audio", controls: &[Control::Pref("elastic_method")] },
];

const MIDI: &[Section] = &[
    Section {
        title: "Basics",
        controls: &[
            Control::Pref("close_range_on_open"),
            Control::Pref("click_in_new_sessions"),
            Control::Pref("midi_double_click"),
            Control::Session("options.midi_thru", "options.midi_thru", "MIDI Thru"),
            Control::Session("options.midi_live_mode", "options.midi_live_mode", "MIDI Input Monitoring Follows Selected Track"),
            Control::Session("options.mirrored_midi", "mirrored_midi", "Mirrored MIDI Editing"),
        ],
    },
    Section { title: "Note Display", controls: &[Control::Pref("middle_c")] },
];

const SYNCHRONIZATION: &[Section] = &[
    Section { title: "Machine Control", controls: &[Control::Pref("machine_chases"), Control::Pref("machine_follows_edit")] },
    Section {
        title: "Synchronization",
        controls: &[Control::Session("options.transport_online", "options.transport_online", "Transport Online"), Control::Pref("sync_delay_frames")],
    },
];

enum Action {
    Apply,
    Cancel,
}

/// Draws the modal Preferences window and applies or discards its staged values.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_preferences;
    if !open {
        discard_drafts(app);
        return;
    }

    let mut draft = app.preferences.draft.take().unwrap_or_else(|| PreferencesDraft::from_live(app));
    draft.sync_unedited_from_live(app);
    let draft_before_ui = draft.clone();
    let mut search = std::mem::take(&mut app.preferences.search);
    let mut requested_page = app.ui.preferences_page;
    let mut action = None;
    select_page_from_keyboard(ctx, &mut requested_page);
    // A single-line text edit releases focus on Enter in the frame that receives the key. Capture
    // ownership before drawing so Enter in Search cannot also apply and close the window.
    let typing = crate::framework::widget_has_keyboard(ctx);
    // egui closes a ComboBox before this window observes Escape, so preserve the previous frame's
    // popup state to keep the same key from also canceling the complete Preferences window.
    let popup_was_open = app.preferences.popup_open;

    // A transparent middle-layer area makes this a modal window without borrowing the app while
    // the window body is drawn. The Preferences window itself is on the foreground layer.
    let screen = ctx.content_rect();
    let window_height = preferences_window_height(screen.height());
    let body_height = (PREFERENCES_BODY_HEIGHT - 24.0 - (PREFERENCES_WINDOW_HEIGHT - window_height)).max(136.0);
    egui::Area::new(egui::Id::unique("preferences_modal_blocker")).order(egui::Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
        ui.allocate_exact_size(screen.size(), egui::Sense::CLICK | egui::Sense::DRAG);
    });

    let mut window = crate::window_style::window(crate::localization::text("Orion-Studio Preferences"))
        .id(egui::Id::unique("preferences_window"))
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .fixed_size(vec2(PREFERENCES_WINDOW_WIDTH, window_height));
    if let Some([x, y]) = app.ui.preferences_window_pos {
        window = window.default_pos(egui::pos2(x, y));
    }

    let shown = window.show(ctx, |ui| {
        ui.horizontal(|ui| {
            let (icon_rect, _) = ui.allocate_exact_size(vec2(18.0, 18.0), egui::Sense::hover());
            crate::icons::draw(ui.painter(), icon_rect.shrink(1.0), "zoom", Tokens::current().text_dim);
            let search_label = ui.label(crate::localization::text("Search"));
            let edit = egui::TextEdit::singleline(&mut search)
                .id(egui::Id::unique("preferences_search"))
                .hint_text(crate::localization::text("Type to search preferences"))
                .desired_width(f32::INFINITY);
            ui.add(edit).labelled_by(search_label.id);
            if !search.is_empty() && ui.small_button(crate::localization::text("Clear")).clicked() {
                search.clear();
            }
        });
        let page = tabs(ui, &mut requested_page, &search);
        ui.separator();

        // Reserve the same body height on every page. Only screens shorter than the normal window
        // get an emergency scroll area, keeping the footer reachable without changing tall-screen
        // layout or making the window resizable.
        let body_top = ui.cursor().top();
        if window_height < PREFERENCES_WINDOW_HEIGHT || page == PreferencesPage::Operation {
            egui::ScrollArea::vertical()
                .id_salt("preferences_body")
                .max_height(body_height)
                .min_scrolled_height(body_height)
                .auto_shrink([false, false])
                .show(ui, |ui| page_body(app, ui, page, &search, &mut draft));
        } else {
            page_body(app, ui, page, &search, &mut draft);
        }
        let used_height = ui.cursor().top() - body_top;
        ui.add_space((body_height - used_height).max(0.0));

        ui.separator();
        ui.horizontal(|ui| {
            ui.add_space(ui.available_width() - 176.0);
            if ui.add_sized([80.0, 24.0], egui::Button::new(crate::localization::text("Cancel"))).clicked() {
                action = Some(Action::Cancel);
            }
            if ui.add_sized([80.0, 24.0], crate::widgets::primary_button(crate::localization::text("OK"))).clicked() {
                action = Some(Action::Apply);
            }
        });
    });
    if let Some(shown) = shown {
        let rect = shown.response.rect;
        if rect.min.x.is_finite() && rect.min.y.is_finite() {
            app.ui.preferences_window_pos = Some([rect.min.x, rect.min.y]);
        }
    }
    draft.remember_user_edits(draft_before_ui);
    app.preferences.popup_open = ctx.any_popup_open();

    if crate::framework::escape_pressed(ctx) && !popup_was_open {
        action = Some(Action::Cancel);
    } else if action.is_none() && ctx.input(|i| i.key_pressed(Key::Enter)) && !typing {
        action = Some(Action::Apply);
    }

    if !open && action.is_none() {
        action = Some(Action::Cancel);
    }
    match action {
        #[cfg(any(unix, windows))]
        Some(Action::Apply) if !crate::media_catalog::apply_draft(app) => {
            open = true;
            app.preferences.draft = Some(draft);
            app.preferences.search = search;
        }
        Some(Action::Apply) => {
            let _ = app.run("ui.theme", json!({"mode": draft.theme.id()}));
            let _ = app.run("ui.reduce_visual_effects", json!({"mode": draft.reduce_visual_effects.id()}));
            let _ = app.run("ui.undo_levels", json!({"levels": draft.undo_levels}));
            let _ = app.run("ui.sends_default", json!({"level": draft.sends_default.id()}));
            if draft.language != app.ui.language {
                let _ = app.run("ui.language", json!({"language": draft.language.id()}));
            }
            app.ui.prefs = draft.prefs.clone();
            app.ui.dashboard_at_start = draft.dashboard_at_start;
            app.ui.delays_in_ms = draft.delays_in_ms;
            for (command, on) in &draft.session {
                let _ = app.run(command, json!({"value": on}));
            }
            open = false;
            discard_drafts(app);
        }
        Some(Action::Cancel) => {
            open = false;
            discard_drafts(app);
        }
        None => {
            app.preferences.draft = Some(draft);
            app.preferences.search = search;
        }
    }
    app.ui.preferences_page = requested_page;
    app.ui.show_preferences = open;
}

/// Drops what was edited and not applied.
pub(crate) fn discard_drafts(app: &mut SoundApp) {
    app.preferences.discard_draft();
    #[cfg(any(unix, windows))]
    app.media.discard_draft();
}

/// Caps the normal fixed window height so its frame and footer remain inside short screens.
fn preferences_window_height(screen_height: f32) -> f32 {
    (screen_height - PREFERENCES_SCREEN_MARGIN).clamp(PREFERENCES_MIN_HEIGHT, PREFERENCES_WINDOW_HEIGHT)
}

/// Draws the fixed-order page tabs and highlights pages containing a search match. Returns the page to render, keeping a hidden request
/// until the user explicitly picks a tab or the requested page is visible again.
fn tabs(ui: &mut egui::Ui, requested_page: &mut PreferencesPage, search: &str) -> PreferencesPage {
    let mut shown_page = *requested_page;
    let t = Tokens::current();
    egui::ScrollArea::horizontal().id_salt("preferences_tabs").show(ui, |ui| {
        ui.horizontal(|ui| {
            for candidate in PreferencesPage::ALL {
                let hit = page_matches(candidate, search);
                let text = if !search.is_empty() && hit {
                    RichText::new(crate::localization::text(candidate.label())).color(t.meter_yellow)
                } else {
                    RichText::new(crate::localization::text(candidate.label()))
                };
                if ui.selectable_label(shown_page == candidate, text).clicked() {
                    *requested_page = candidate;
                    shown_page = candidate;
                }
            }
        });
    });
    shown_page
}

/// Draws one page using its standard two-column section layout.
fn page_body(app: &mut SoundApp, ui: &mut egui::Ui, page: PreferencesPage, search: &str, draft: &mut PreferencesDraft) {
    let sections = page.sections();
    ui.columns(2, |columns| {
        for (index, section) in sections.iter().copied().enumerate() {
            let column = index % 2;
            section_ui(app, &mut columns[column], page, section, search, draft);
            columns[column].add_space(6.0);
        }
        #[cfg(any(unix, windows))]
        if page == PreferencesPage::Operation {
            let section = Section { title: "Media Catalog", controls: &[] };
            // At the end of the shorter column.
            let shorter = usize::from(columns[1].cursor().top() < columns[0].cursor().top());
            section_frame(&mut columns[shorter], section, search, |ui| crate::media_catalog::preferences(app, ui));
        }
    });
}

/// Draws every control in one section inside its shared frame.
fn section_ui(app: &mut SoundApp, ui: &mut egui::Ui, page: PreferencesPage, section: Section, search: &str, draft: &mut PreferencesDraft) {
    section_frame(ui, section, search, |ui| {
        for (index, control) in section.controls.iter().copied().enumerate() {
            control_ui(app, ui, (page, section.title, index), control, search, draft);
        }
    });
}

/// Draws a section's title and border, including search-match highlighting.
fn section_frame(ui: &mut egui::Ui, section: Section, search: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    let t = Tokens::current();
    let section_hit = text_matches(&bilingual(section.title), search);
    let stroke = if !search.is_empty() && section_hit { Stroke::new(1.5, t.meter_yellow) } else { Stroke::new(1.0, t.border) };
    egui::Frame::new().fill(t.panel_bg2).stroke(stroke).corner_radius(3.0).inner_margin(egui::Margin::same(6)).show(ui, |ui| {
        ui.set_min_width((ui.available_width() - 12.0).max(280.0));
        egui::Frame::new().fill(t.toolbar_group).inner_margin(egui::Margin::symmetric(6, 3)).show(ui, |ui| {
            let title = if !search.is_empty() && section_hit {
                RichText::new(crate::localization::text(section.title)).strong().color(t.meter_yellow)
            } else {
                RichText::new(crate::localization::text(section.title)).strong()
            };
            ui.label(title);
        });
        ui.add_space(3.0);
        add_contents(ui);
    });
}

/// Draws one control, which edits the draft; a button acts at once.
fn control_ui(
    app: &mut SoundApp,
    ui: &mut egui::Ui,
    at: (PreferencesPage, &str, usize),
    control: Control,
    search: &str,
    draft: &mut PreferencesDraft,
) {
    let t = Tokens::current();
    let hit = text_matches(&control.search_text(), search);
    let label = |text: &'static str| {
        let text = crate::localization::text(text);
        if !search.is_empty() && hit { RichText::new(text).color(t.meter_yellow) } else { RichText::new(text) }
    };
    let id = ("preference", at.0, at.1, at.2);
    match control {
        Control::Theme => {
            egui::ComboBox::new(id, label("UI Theme")).selected_text(crate::localization::text(draft.theme.label())).show_ui(ui, |ui| {
                for mode in ThemeMode::ALL {
                    ui.selectable_value(&mut draft.theme, mode, crate::localization::text(mode.label()));
                }
            });
        }
        Control::ReduceVisualEffects => {
            egui::ComboBox::new(id, label("Reduce Visual Effects"))
                .selected_text(crate::localization::text(draft.reduce_visual_effects.label()))
                .show_ui(ui, |ui| {
                    for mode in ReduceVisualEffects::ALL {
                        ui.selectable_value(&mut draft.reduce_visual_effects, mode, crate::localization::text(mode.label()));
                    }
                });
        }
        Control::UndoLevels => {
            ui.horizontal(|ui| {
                let caption = ui.label(label("Levels of Undo"));
                ui.add(egui::DragValue::new(&mut draft.undo_levels).range(1..=64)).labelled_by(caption.id);
            });
        }
        Control::SendsDefault => {
            egui::ComboBox::new(id, label("Sends Default to")).selected_text(crate::localization::text(draft.sends_default.label())).show_ui(
                ui,
                |ui| {
                    for level in SendsDefault::ALL {
                        ui.selectable_value(&mut draft.sends_default, level, crate::localization::text(level.label()));
                    }
                },
            );
        }
        Control::Language => {
            egui::ComboBox::new(id, label("Language")).selected_text(crate::localization::text(draft.language.native_name())).show_ui(ui, |ui| {
                for language in crate::localization::Language::ALL {
                    ui.selectable_value(&mut draft.language, language, crate::localization::text(language.native_name()));
                }
            });
        }
        Control::DashboardAtStart => {
            ui.checkbox(&mut draft.dashboard_at_start, label(control.label()));
        }
        Control::DelaysInMs => {
            ui.checkbox(&mut draft.delays_in_ms, label(control.label()));
        }
        Control::Session(command, flag, name) => {
            let now = session_switch(&app.engine.session().edit, flag);
            let mut on = draft.session.get(command).copied().unwrap_or(now);
            if ui.checkbox(&mut on, label(name)).changed() {
                draft.session.insert(command, on);
            }
        }
        Control::Act(what, name) => {
            if ui.button(label(name)).clicked() {
                act(app, what);
                draft.prefs = app.ui.prefs.clone();
            }
        }
        Control::Pref(key) => pref_ui(ui, id, key, label, &mut draft.prefs),
    }
    if let Some(description) = control.description() {
        ui.label(crate::localization::text(description));
    }
}

/// The control of one of the preferences.
fn pref_ui(ui: &mut egui::Ui, id: impl std::hash::Hash + std::fmt::Debug, key: &str, label: impl Fn(&'static str) -> RichText, prefs: &mut Prefs) {
    let Some(p) = pref(key) else { return };
    let mut value = prefs.number(key);
    match p.kind {
        Kind::Check(_) => {
            let mut on = value != 0.0;
            ui.checkbox(&mut on, label(p.label));
            value = f64::from(u8::from(on));
        }
        Kind::Choice(options, _) => {
            let mut at = prefs.choice(key);
            let shown = crate::localization::text(options.get(at).copied().unwrap_or_default());
            egui::ComboBox::new(id, label(p.label)).selected_text(shown).show_ui(ui, |ui| {
                for (n, option) in options.iter().enumerate() {
                    ui.selectable_value(&mut at, n, crate::localization::text(option));
                }
            });
            value = at as f64;
        }
        Kind::Number { min, max, step, unit, .. } => {
            ui.horizontal(|ui| {
                let caption = ui.label(label(p.label));
                let decimals = usize::from(step.fract() != 0.0);
                let suffix = if unit.is_empty() { String::new() } else { format!(" {}", crate::localization::text(unit)) };
                let field = egui::DragValue::new(&mut value).range(min..=max).speed(step).max_decimals(decimals).suffix(suffix);
                ui.add(field).labelled_by(caption.id);
            });
        }
    }
    prefs.set(key, value);
}

/// Whether a setting of the session is on.
fn session_switch(edit: &soundcraft_model::EditState, name: &str) -> bool {
    match name {
        "insertion_follows_playback" => edit.insertion_follows_playback,
        "link_timeline_edit" => edit.link_timeline_edit,
        "automation_follows_edit" => edit.automation_follows_edit,
        "delay_compensation" => edit.delay_compensation,
        "pre_fader_metering" => edit.pre_fader_metering,
        "mirrored_midi" => edit.mirrored_midi,
        "options.midi_thru" => !edit.flag(soundcraft_mix::NO_MIDI_THRU),
        flag => edit.flag(flag),
    }
}

/// Selects a page from the platform's primary-modifier plus number shortcuts.
fn select_page_from_keyboard(ctx: &egui::Context, page: &mut PreferencesPage) {
    let mac = ctx.os() == egui::os::OperatingSystem::Mac;
    let selected = ctx.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if page_modifiers(*modifiers, mac) => {
                PAGE_KEYS.iter().position(|candidate| candidate == key)
            }
            _ => None,
        })
    });
    if let Some(candidate) = selected.and_then(|index| PreferencesPage::ALL.get(index).copied()) {
        *page = candidate;
    }
}

/// Whether the open Preferences window takes this chord to select a page (⌘1 to ⌘9 on macOS). The macOS
/// menu bar keeps an item with such a key equivalent enabled while Preferences is open, as AppKit would
/// otherwise take the key of a disabled item and the page switcher would never see it.
pub fn takes_page_chord(app: &SoundApp, key: Key, modifiers: Modifiers, mac: bool) -> bool {
    app.ui.show_preferences && page_modifiers(modifiers, mac) && PAGE_KEYS.contains(&key)
}

/// The keys that select a page: the digit at a page's place in [`PreferencesPage::ALL`].
const PAGE_KEYS: [Key; 8] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8];

/// Reports whether modifiers represent the platform-specific page shortcut chord.
fn page_modifiers(modifiers: Modifiers, mac: bool) -> bool {
    !modifiers.alt && !modifiers.shift && if mac { modifiers.command && !modifiers.ctrl } else { modifiers.command && modifiers.ctrl }
}

/// Reports whether a page title, section or control matches the search terms.
fn page_matches(page: PreferencesPage, search: &str) -> bool {
    #[cfg(any(unix, windows))]
    if page == PreferencesPage::Operation && crate::media_catalog::matches(search, |label, search| text_matches(&bilingual(label), search)) {
        return true;
    }
    text_matches(&bilingual(page.label()), search)
        || page.sections().iter().any(|section| {
            text_matches(&bilingual(section.title), search)
                || section.controls.iter().copied().any(|control| text_matches(&control.search_text(), search))
        })
}

/// A source string followed by its translation, so a search finds either language.
fn bilingual(source: &str) -> String {
    let translated = crate::localization::text(source);
    if translated == source { source.to_owned() } else { format!("{source} {translated}") }
}

/// Performs a case-insensitive AND match over whitespace-separated search terms.
fn text_matches(text: &str, search: &str) -> bool {
    let search = search.trim();
    if search.is_empty() {
        return false;
    }
    let text = text.to_lowercase();
    search.split_whitespace().all(|term| text.contains(&term.to_lowercase()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    use egui_kittest::kittest::{NodeT, Queryable};
    use soundcraft_engine::Engine;

    /// AGENTS.md rule 16: a feature PR adds English only, translations are added in
    /// storytold/craft-i18n, and a string without one shows in English. So a preference text the
    /// pt-BR catalog lacks is reported here, not a failure.
    /// Settings saved while the page of the AI agents was open still load.
    #[test]
    fn a_page_that_is_gone_opens_the_first_one() {
        let saved = json!({"preferences_page": "agents", "record_offset": 7});
        let ui: crate::UiState = serde_json::from_value(saved).unwrap_or_default();
        assert_eq!((ui.preferences_page, ui.record_offset), (PreferencesPage::Display, 7));
    }

    #[test]
    fn sends_default_is_found_by_its_label_and_levels_in_both_languages() {
        let _scope = crate::localization::enter(crate::localization::Language::PortugueseBrazil);
        let text = Control::SendsDefault.search_text();
        assert!(text_matches(&text, "sends default"), "English label");
        assert!(text_matches(&text, crate::localization::Language::PortugueseBrazil.text("Sends Default to")), "pt-BR label");
        assert!(text_matches(&text, "0 dB"), "a level");
        assert!(!text_matches(&text, "mixagem"));
    }

    /// Every preference there is has one place in the window, and nothing in it is out of reach.
    #[test]
    fn every_preference_is_offered_once_and_can_be_changed() {
        let mut keys: Vec<_> = PreferencesPage::ALL
            .iter()
            .flat_map(|page| page.sections())
            .flat_map(|section| section.controls)
            .filter_map(|control| if let Control::Pref(key) = control { Some(*key) } else { None })
            .collect();
        let mut all: Vec<_> = soundcraft_engine::prefs::PREFS.iter().map(|p| p.key).collect();
        keys.sort_unstable();
        all.sort_unstable();
        assert_eq!(keys, all);
        for page in PreferencesPage::ALL {
            let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
            harness.state_mut().ui.preferences_page = page;
            harness.run_steps(4);
            for control in page.sections().iter().flat_map(|section| section.controls) {
                let shown: Vec<_> = harness.query_all_by_label(control.label()).collect();
                assert!(!shown.is_empty(), "{page:?}: {}", control.label());
                assert!(shown.iter().all(|node| !node.accesskit_node().is_disabled()), "{page:?}: {}", control.label());
            }
        }
    }

    #[test]
    fn the_settings_of_the_session_are_those_their_commands_switch() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        for control in PreferencesPage::ALL.iter().flat_map(|page| page.sections()).flat_map(|section| section.controls) {
            let Control::Session(command, flag, _) = *control else { continue };
            for on in [true, false] {
                app.run(command, json!({"value": on})).unwrap();
                assert_eq!(session_switch(&app.engine.session().edit, flag), on, "{command}");
            }
        }
    }

    #[test]
    fn a_preference_applies_on_ok_and_not_on_cancel() {
        for (button, expected) in [("OK", true), ("Cancel", false)] {
            let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
            harness.state_mut().ui.preferences_page = PreferencesPage::Editing;
            harness.run_steps(4);
            harness.get_by_label("New Tracks Default to Tick Timebase").click();
            harness.run_steps(2);
            assert!(!harness.state().engine.prefs.on("tick_tracks"), "staged until {button}");
            harness.get_by_label(button).click();
            harness.run_steps(2);
            assert_eq!(harness.state().engine.prefs.on("tick_tracks"), expected, "after {button}");
        }
    }

    /// Creates a complete application harness with Preferences already open.
    fn preferences_harness(size: egui::Vec2) -> Harness<'static, SoundApp> {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.ui.show_preferences = true;
        Harness::builder().with_context_setup(crate::framework::install_headless).with_size(size).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        )
    }

    /// Implemented preferences use commands without becoming document edits.
    #[test]
    fn applying_live_preferences_uses_ui_commands_without_dirtying_the_session() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        assert_eq!(app.ui.theme, ThemeMode::Dark);
        assert!(app.run("ui.theme", json!({"mode": ThemeMode::Light.id()})).is_ok());
        assert!(app.run("ui.reduce_visual_effects", json!({"mode": "playback"})).is_ok());
        assert!(app.run("ui.undo_levels", json!({"levels": 32})).is_ok());
        assert!(app.run("ui.sends_default", json!({"level": "0"})).is_ok());
        assert_eq!(app.ui.theme, ThemeMode::Light);
        assert_eq!(app.ui.reduce_visual_effects, ReduceVisualEffects::Playback);
        assert_eq!((app.ui.undo_levels, app.engine.history_limit), (32, 32));
        assert_eq!(app.ui.sends_default, SendsDefault::Unity);
        assert!(!app.engine.is_dirty());
    }

    /// An unchanged open draft follows newer scripted values instead of restoring stale ones.
    #[test]
    fn unchanged_draft_tracks_live_commands_before_apply() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        {
            let app = harness.state_mut();
            assert!(app.run("ui.theme", json!({"mode": ThemeMode::Light.id()})).is_ok());
            assert!(app.run("ui.reduce_visual_effects", json!({"mode": "always"})).is_ok());
            assert!(app.run("ui.undo_levels", json!({"levels": 17})).is_ok());
            assert!(app.run("ui.sends_default", json!({"level": "0"})).is_ok());
        }
        harness.run_steps(2);
        harness.get_by_label("OK").click();
        harness.run_steps(2);

        let app = harness.state();
        assert_eq!(app.ui.theme, ThemeMode::Light);
        assert_eq!(app.ui.reduce_visual_effects, ReduceVisualEffects::Always);
        assert_eq!((app.ui.undo_levels, app.engine.history_limit), (17, 17));
        assert_eq!(app.ui.sends_default, SendsDefault::Unity);
        assert!(!app.ui.show_preferences);
    }

    /// Fields edited in the window win over later live changes while untouched fields follow them.
    #[test]
    fn draft_sync_preserves_only_user_edited_fields() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        let mut draft = PreferencesDraft::from_live(&app);
        let before = draft.clone();
        draft.theme = ThemeMode::Light;
        draft.remember_user_edits(before);

        app.ui.theme = ThemeMode::System;
        app.ui.reduce_visual_effects = ReduceVisualEffects::Always;
        app.ui.undo_levels = 17;
        app.ui.sends_default = SendsDefault::Unity;
        draft.sync_unedited_from_live(&app);

        assert_eq!(draft.theme, ThemeMode::Light);
        assert_eq!(draft.reduce_visual_effects, ReduceVisualEffects::Always);
        assert_eq!(draft.undo_levels, 17);
        assert_eq!(draft.sends_default, SendsDefault::Unity);
    }

    /// Command inputs reject unknown modes and bound undo depth safely.
    #[test]
    fn live_preferences_reject_or_clamp_hostile_values() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        assert!(app.run("ui.reduce_visual_effects", json!({"mode": "sometimes"})).is_err());
        assert_eq!(app.run("ui.undo_levels", json!({"levels": 10_000})).unwrap()["levels"], 64);
    }

    /// The Setup menu maps to the same scriptable command as every other entry point.
    #[test]
    fn setup_menu_opens_preferences_through_the_catalog_command() {
        let aliases = crate::menus::ui_aliases();
        assert_eq!(crate::menus::command_for_path("Setup > Preferences...", &aliases).as_deref(), Some("setup.preferences"));
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        assert_eq!(app.run("setup.preferences", json!({"value": true})), Ok(json!({"value": true})));
        assert!(app.ui.show_preferences);
    }

    /// Closing by command cannot leak staged values into a later window instance.
    #[test]
    fn command_closes_discard_staged_preferences_before_a_reopen() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.ui.show_preferences = true;
        app.preferences.search = "theme".into();
        let mut draft = PreferencesDraft::from_live(&app);
        draft.theme = ThemeMode::Light;
        draft.reduce_visual_effects = ReduceVisualEffects::Always;
        draft.undo_levels = 1;
        app.preferences.draft = Some(draft.clone());

        assert_eq!(app.run("setup.preferences", json!({})), Ok(json!({"value": false})));
        assert!(app.preferences.draft.is_none());
        assert!(app.preferences.search.is_empty());
        assert_eq!(app.run("setup.preferences", json!({})), Ok(json!({"value": true})));

        app.preferences.search = "undo".into();
        app.preferences.draft = Some(draft);
        assert!(app.run("window.close", json!({})).is_ok());
        assert!(app.preferences.draft.is_none());
        assert!(app.preferences.search.is_empty());
    }

    /// A broad scripted UI-state replacement also discards the closed window before another
    /// command can reopen it, even when no UI frame runs between the two commands.
    #[test]
    fn ui_set_close_then_immediate_reopen_starts_without_the_canceled_draft() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.ui.show_preferences = true;
        app.preferences.search = "undo".into();
        let mut draft = PreferencesDraft::from_live(&app);
        draft.theme = ThemeMode::Light;
        draft.undo_levels = 1;
        app.preferences.draft = Some(draft);

        assert!(app.run("ui.set", json!({"show_preferences": false})).is_ok());
        assert_eq!(app.run("setup.preferences", json!({"value": true})), Ok(json!({"value": true})));

        assert!(app.ui.show_preferences);
        assert!(app.preferences.draft.is_none());
        assert!(app.preferences.search.is_empty());
        assert_eq!(app.ui.theme, ThemeMode::Dark);
        assert_eq!(app.ui.undo_levels, 64);
    }

    /// Window-layout recall preserves live preferences and drafts, including with legacy snapshots.
    #[test]
    fn configuration_recall_preserves_live_preferences_and_draft() {
        for open in [false, true] {
            for legacy in [false, true] {
                let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
                app.ui.show_preferences = !open;
                app.ui.preferences_page = PreferencesPage::Midi;
                app.ui.preferences_window_pos = Some([600.0, 100.0]);
                app.ui.theme = ThemeMode::Light;
                app.ui.undo_levels = 1;
                app.ui.narrow_mix = true;
                app.run("window.config_new", json!({})).unwrap();
                let mut saved = app.ui.configurations[0].1.clone();
                if legacy {
                    let fields = saved.as_object_mut().unwrap();
                    for key in ["show_preferences", "preferences_page", "preferences_window_pos", "reduce_visual_effects", "undo_levels"] {
                        fields.remove(key);
                    }
                }

                app.ui.show_preferences = open;
                app.ui.preferences_page = PreferencesPage::Editing;
                app.ui.preferences_window_pos = Some([123.0, 45.0]);
                app.ui.theme = ThemeMode::System;
                app.ui.reduce_visual_effects = ReduceVisualEffects::Always;
                app.ui.undo_levels = 3;
                app.ui.narrow_mix = false;
                if open {
                    let mut draft = PreferencesDraft::from_live(&app);
                    draft.theme = ThemeMode::Dark;
                    draft.theme_edited = true;
                    app.preferences.draft = Some(draft);
                    app.preferences.search = "current draft".into();
                    app.preferences.popup_open = true;
                }
                for _ in 0..5 {
                    app.engine.execute("track.new", &json!({})).unwrap();
                }
                assert!(app.engine.undo());
                assert!(app.engine.undo());
                app.engine.mark_clean();
                let document = app.engine.session_arc();

                crate::windows::recall_configuration(&mut app, &saved).unwrap();
                assert_eq!(app.ui.show_preferences, open);
                assert_eq!(app.ui.preferences_page, PreferencesPage::Editing);
                assert_eq!(app.ui.preferences_window_pos, Some([123.0, 45.0]));
                assert_eq!(app.ui.theme, ThemeMode::System);
                assert_eq!(app.ui.reduce_visual_effects, ReduceVisualEffects::Always);
                assert_eq!((app.ui.undo_levels, app.engine.history_limit), (3, 3));
                assert_eq!(app.engine.undo_history().len(), 3);
                assert!(!app.engine.can_redo(), "the current history cap applies immediately");
                assert!(std::sync::Arc::ptr_eq(&document, &app.engine.session_arc()));
                assert!(!app.engine.is_dirty());
                assert!(app.ui.narrow_mix, "window layout itself is still recalled");
                assert_eq!(app.ui.configurations.len(), 1);
                assert_eq!(app.preferences.draft.is_some(), open);
                assert_eq!(app.preferences.popup_open, open);
                assert_eq!(app.preferences.search, if open { "current draft" } else { "" });
                if open {
                    let draft = app.preferences.draft.as_ref().unwrap();
                    assert_eq!(draft.theme, ThemeMode::Dark);
                    assert!(draft.theme_edited);
                    assert_eq!(draft.reduce_visual_effects, ReduceVisualEffects::Always);
                    assert_eq!(draft.undo_levels, 3);
                }
            }
        }
    }

    /// Recalling a layout keeps the current frame-time option, whether the snapshot saved it or predates it.
    #[test]
    fn configuration_recall_keeps_the_frame_time_option() {
        for current in [false, true] {
            for legacy in [false, true] {
                let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
                let mut saved = serde_json::to_value(crate::UiState { show_frame_time: !current, ..Default::default() }).unwrap();
                if legacy {
                    saved.as_object_mut().unwrap().remove("show_frame_time");
                }
                app.ui.show_frame_time = current;
                crate::windows::recall_configuration(&mut app, &saved).unwrap();
                assert_eq!(app.ui.show_frame_time, current, "legacy snapshot: {legacy}");
            }
        }
    }

    /// Recalling a layout keeps the sessions opened since it was saved, the audio device and MIDI inputs in use now,
    /// the Workspace window's folder and the status line's message.
    #[test]
    fn configuration_recall_keeps_recent_sessions_and_devices() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.ui.recent_sessions = vec!["/old.scraft".into()];
        app.ui.audio.output = Some("Old interface".into());
        app.ui.midi_inputs_off = vec!["Old keyboard".into()];
        app.ui.workspace_dir = "/old".into();
        app.ui.status = "Old message".into();
        app.ui.narrow_mix = true;
        app.run("window.config_new", json!({})).unwrap();
        let saved = app.ui.configurations[0].1.clone();

        app.ui.recent_sessions = vec!["/new.scraft".into(), "/old.scraft".into()];
        app.ui.audio.output = Some("New interface".into());
        app.ui.midi_inputs_off = vec!["New keyboard".into()];
        app.ui.workspace_dir = "/new".into();
        app.ui.status = "New message".into();
        app.ui.narrow_mix = false;
        let (recent, audio, inputs) = (app.ui.recent_sessions.clone(), app.ui.audio.clone(), app.ui.midi_inputs_off.clone());

        crate::windows::recall_configuration(&mut app, &saved).unwrap();
        assert!(app.ui.narrow_mix, "the window layout itself is recalled");
        assert_eq!(app.ui.recent_sessions, recent);
        assert_eq!(app.ui.audio, audio);
        assert_eq!(app.ui.midi_inputs_off, inputs);
        assert_eq!((app.ui.workspace_dir.as_str(), app.ui.status.as_str()), ("/new", "New message"));
    }

    /// Recalling a layout clamps hostile current history settings before synchronizing the engine.
    #[test]
    fn configuration_recall_bounds_the_current_history_limit() {
        let saved = serde_json::to_value(crate::UiState::default()).unwrap();
        for (requested, expected) in [(0, 1), (usize::MAX, 64)] {
            let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
            app.ui.undo_levels = requested;
            crate::windows::recall_configuration(&mut app, &saved).unwrap();
            assert_eq!((app.ui.undo_levels, app.engine.history_limit), (expected, expected));
        }
    }

    /// The record offset calibrates the interface: recalling a layout saved before or without it
    /// keeps the current one.
    #[test]
    fn configuration_recall_keeps_the_record_offset() {
        let mut older = serde_json::to_value(crate::UiState::default()).unwrap();
        older.as_object_mut().unwrap().remove("record_offset");
        let saved = crate::UiState { record_offset: 64, ..crate::UiState::default() };
        for saved in [older, serde_json::to_value(saved).unwrap()] {
            let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
            app.ui.record_offset = -300;
            crate::windows::recall_configuration(&mut app, &saved).unwrap();
            assert_eq!(app.ui.record_offset, -300);
        }
    }

    /// `ui.set` holds the record offset to the range Setup > Playback Engine allows: a punch
    /// waits a negative offset out, so an unbounded one would never finish.
    #[test]
    fn ui_set_refuses_a_record_offset_out_of_range() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        assert!(app.run("ui.set", json!({"record_offset": i64::MIN})).is_err());
        assert!(app.run("ui.set", json!({"record_offset": crate::RECORD_OFFSET_LIMIT + 1})).is_err());
        assert_eq!(app.ui.record_offset, 0);
        assert!(app.run("ui.set", json!({"record_offset": -crate::RECORD_OFFSET_LIMIT})).is_ok());
        assert_eq!(app.ui.record_offset, -crate::RECORD_OFFSET_LIMIT);
    }

    /// Enter belongs to the focused search field and must not apply its window.
    #[test]
    fn enter_in_search_does_not_apply_or_close_preferences() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        harness.ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique("preferences_search")));
        harness.run_steps(1);
        assert!(harness.ctx.memory(|memory| memory.has_focus(egui::Id::unique("preferences_search"))));
        let state = harness.state_mut();
        state.preferences.draft.as_mut().unwrap().theme = ThemeMode::Light;

        harness.key_press(Key::Enter);
        harness.run_steps(2);

        assert!(harness.state().ui.show_preferences);
        assert_eq!(harness.state().ui.theme, ThemeMode::Dark);
    }

    /// Enter cannot replace a Cancel button action received in the same frame.
    #[test]
    fn enter_and_cancel_in_the_same_frame_discard_the_draft() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        harness.state_mut().preferences.draft.as_mut().unwrap().theme = ThemeMode::Light;

        harness.get_by_label("Cancel").click();
        harness.key_press(Key::Enter);
        harness.run_steps(2);

        assert!(!harness.state().ui.show_preferences);
        assert_eq!(harness.state().ui.theme, ThemeMode::Dark);
    }

    /// Choosing 0 dB for Sends Default to applies on OK and is discarded on Cancel (#1423).
    #[test]
    fn sends_default_choice_applies_on_ok_and_not_on_cancel() {
        for (button, expected) in [("OK", SendsDefault::Unity), ("Cancel", SendsDefault::NegativeInfinity)] {
            let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
            harness.state_mut().ui.preferences_page = PreferencesPage::Mixing;
            harness.run_steps(4);
            harness.get_by_value("−∞ dB").click();
            harness.run_steps(2);
            harness.get_by_label("0 dB").click();
            harness.run_steps(2);
            assert_eq!(harness.state().ui.sends_default, SendsDefault::NegativeInfinity, "staged until {button}");
            harness.get_by_label(button).click();
            harness.run_steps(2);
            assert_eq!(harness.state().ui.sends_default, expected, "after {button}");
            assert!(!harness.state().ui.show_preferences);
        }
    }

    /// Escape closes an open choice popup before it can cancel the complete window.
    #[test]
    fn escape_closes_a_choice_popup_before_preferences() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        harness.get_by_value("Dark").click();
        harness.run_steps(2);
        assert!(harness.ctx.any_popup_open());

        harness.key_press(Key::Escape);
        harness.run_steps(2);

        assert!(!harness.ctx.any_popup_open());
        assert!(harness.state().ui.show_preferences);
    }

    /// The adaptive fixed height keeps both footer buttons inside a short viewport.
    #[test]
    fn short_screens_keep_the_preferences_footer_reachable() {
        assert_eq!(preferences_window_height(1000.0), PREFERENCES_WINDOW_HEIGHT);
        assert_eq!(preferences_window_height(700.0), 676.0);

        let mut harness = preferences_harness(egui::vec2(1280.0, 700.0));
        harness.run_steps(4);
        let ok = harness.get_by_label("OK").rect();
        let cancel = harness.get_by_label("Cancel").rect();
        assert!(ok.max.y <= 700.0, "OK button is outside the screen: {ok:?}");
        assert!(cancel.max.y <= 700.0, "Cancel button is outside the screen: {cancel:?}");
    }

    /// The application menu invokes the same Preferences command as Setup.
    #[test]
    fn soundcraft_menu_opens_preferences_through_the_same_command() {
        let app = SoundApp::new(Engine::default(), None, crate::Services::default());
        let mut harness =
            Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        harness.run_steps(4);
        harness.get_by_label("Orion-Studio").click();
        harness.run_steps(2);
        harness.get_by_label("Preferences...").click();
        harness.run_steps(2);
        assert!(harness.state().ui.show_preferences);
    }

    /// The in-window application menu visibly disables Preferences during playback.
    #[test]
    fn soundcraft_menu_disables_preferences_during_playback() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.engine.transport.playing = true;
        let mut harness =
            Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        harness.run_steps(4);
        harness.get_by_label("Orion-Studio").click();
        harness.run_steps(2);
        assert!(harness.get_by_label("Preferences...").accesskit_node().is_disabled());
    }

    /// Page declaration order remains identical to number-shortcut order.
    #[test]
    fn page_order_matches_the_platform_shortcuts() {
        assert_eq!(PreferencesPage::ALL[0], PreferencesPage::Display);
        assert_eq!(PreferencesPage::ALL[4], PreferencesPage::Metering);
        assert_eq!(PreferencesPage::ALL[7], PreferencesPage::Synchronization);
    }

    /// An empty query does not mark every page and section as a hit.
    #[test]
    fn empty_search_does_not_highlight_everything() {
        assert!(!text_matches("Display", ""));
        assert!(!text_matches("Display", "   "));
    }

    /// Page shortcuts accept only the documented primary modifier for each platform.
    #[test]
    fn page_shortcuts_require_the_platform_primary_modifier_only() {
        let command = Modifiers { command: true, ..Modifiers::NONE };
        let off_mac_control = Modifiers { command: true, ctrl: true, ..Modifiers::NONE };
        assert!(page_modifiers(command, true));
        assert!(!page_modifiers(command, false));
        assert!(page_modifiers(off_mac_control, false));
        assert!(!page_modifiers(off_mac_control, true));
    }

    /// The macOS menu bar keeps ⌘1 to ⌘9 items enabled only while Preferences is open to take them.
    #[test]
    fn page_chord_is_taken_only_while_preferences_is_open() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        let command = Modifiers { command: true, mac_cmd: true, ..Modifiers::NONE };
        assert!(!takes_page_chord(&app, Key::Num1, command, true), "closed");
        app.ui.show_preferences = true;
        for key in PAGE_KEYS {
            assert!(takes_page_chord(&app, key, command, true), "{key:?}");
        }
        assert!(!takes_page_chord(&app, Key::Num0, command, true), "no page for 0");
        assert!(!takes_page_chord(&app, Key::C, command, true), "a letter is no page");
        assert!(!takes_page_chord(&app, Key::Num1, Modifiers::NONE, true), "a bare digit");
        assert!(!takes_page_chord(&app, Key::Num1, Modifiers { shift: true, ..command }, true), "⌘⇧1");
    }
}
