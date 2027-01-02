//! SoundCraft's egui user interface.
//!
//! The UI is a thin shell over [`soundcraft_engine::Engine`]: it draws engine state and acts by
//! executing commands. It can be replaced without touching anything below it.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

/// SoundCraft as craft-update knows it, with its 128 px icon and accent colour: the update
/// prompt shows both, and an AppImage's menu entry gets the icon.
#[cfg(not(target_arch = "wasm32"))]
pub const UPDATE_APP: craft_update::app::App = craft_update::app::App {
    icon_png: Some(include_bytes!("../../../assets/app-icon/hicolor/128x128/apps/ai.storyteller.soundcraft.png")),
    accent: Some([0x1f, 0xa5, 0xc9]),
    ..craft_update::suite::SOUNDCRAFT
};

pub mod aaf_import;
#[cfg(not(target_arch = "wasm32"))]
pub mod agents;
pub mod appearance;
mod batch_rename;
pub mod bounce;
pub mod channel_titles;
#[cfg(not(target_arch = "wasm32"))]
pub mod clip_export;
pub mod control;
mod controls;
pub mod credits;
pub mod dialogs;
pub mod docking;
pub mod edit_window;
mod export;
mod fader;
pub mod fonts;
pub mod framework;
mod freeze;
pub mod icons;
pub mod import;
pub mod input_offsets;
pub mod input_quantize;
pub mod keymap;
mod knob;
pub mod localization;
pub mod look;
#[cfg(any(unix, windows))]
pub mod media_catalog;
pub mod menubar;
pub mod menus;
pub mod midi_sync;
pub mod mix_window;
mod name_fit;
pub mod opening;
mod os_dialog;
pub use os_dialog::{main_window_blocked, text_focused as dialog_text_focused};
pub mod os_window;
pub mod palette;
pub mod panels;
pub mod plugin_browser;
pub mod plugin_manager;
pub mod plugin_slot;
pub mod plugin_thumbnails;
pub mod plugin_windows;
pub mod preferences;
pub mod shortcuts;
pub mod skin;
pub mod system_usage;
pub mod theme;
pub mod toolbar;
mod track_bounce;
mod track_presets;
pub mod updates_ui;
pub mod video_track;
pub mod waveform;
pub mod widgets;
pub mod work;

use serde_json::{Value, json};
use soundcraft_engine::{Engine, TransportRequest};
use soundcraft_model::TrackId;
use soundcraft_playback::record::Trouble;
use soundcraft_playback::{OutputTrouble, Player};
use soundcraft_time::{Range, Samples};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Receiver;

pub use control::ControlRequest;
pub use dialogs::ops_windows;
use dialogs::plugin_crash;
use dialogs::recent;
pub use dialogs::recovery;
pub use dialogs::spot;
pub use panels::extra_windows;
pub use panels::midi_editor;
pub use panels::sampler_window;
pub use panels::score_editor;
pub use panels::video_window;
pub use panels::windows;

mod app;
mod capture;
mod scan_overlay;
mod services;
mod solo_mute;
mod state;
mod track_reorder;

#[cfg(test)]
mod exit_hook_tests;

use app::{OutputOpen, OutputOpener};
#[cfg(test)]
use app::{automation_step_due, editor_changes, editor_states_due, failed_plugin_status};
pub use channel_titles::{os_title, os_title_with_section};
pub use services::{MidiStudioError, OpenMidiStudioFn, Services};
pub use state::{DragSource, InsertDrag, InstrumentDrag, MainWindow, SendDrag};
pub use track_reorder::DROP_MARKER_WIDTH;

pub(crate) use soundcraft_engine::RECORD_OFFSET_LIMIT;

/// The version line this build reports: the app binary sets the compiled identity once at start-up
/// (a Nightly build's exact feed version), so About and diagnostics never guess it.
static BUILD_VERSION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Record the compiled version. Later calls are ignored: the first value is the process's build.
pub fn set_build_version(version: String) {
    let _ = BUILD_VERSION.set(version);
}

/// The compiled version, or the crate's own when no binary recorded one (tests, the web build).
pub fn build_version() -> &'static str {
    BUILD_VERSION.get().map_or(env!("CARGO_PKG_VERSION"), String::as_str)
}

/// UI state (serde, so agents can read and set it).
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct UiState {
    /// File › Open Recent, newest first (see `recent`).
    pub recent_sessions: Vec<String>,
    /// The shortcuts the person changed, by command id (see `keymap`).
    pub shortcuts: keymap::Rebinds,
    /// The named sets of shortcuts the person keeps, and the one in use (see `keymap::sets`).
    pub shortcut_sets: keymap::Sets,
    /// While the Keyboard Shortcuts dialog is open: what Cancel there goes back to. Not saved.
    #[serde(skip)]
    pub shortcut_edit: Option<keymap::Before>,
    pub docking: docking::Workspace,
    #[serde(default = "docking::mix_default")]
    pub mix_docking: docking::Workspace,
    /// [`docking::LAYOUT_VERSION`] of `docking` and `mix_docking`; 0 in settings saved before it.
    #[serde(default)]
    pub docking_version: u32,
    pub window: MainWindow,
    pub show_tracks_list: bool,
    pub show_clip_list: bool,
    pub clip_list_files: bool,
    pub clip_list_clips: bool,
    pub show_transport: bool,
    pub show_memory_locations: bool,
    pub show_big_counter: bool,
    pub show_undo_history: bool,
    /// The Plugin Manager window.
    pub show_plugins: bool,
    /// The Plugin Browser window.
    pub show_plugin_browser: bool,
    /// The slot panel, filling an empty insert slot.
    pub show_plugin_slot: bool,
    pub show_session_info: bool,
    pub show_audio_health: bool,
    pub show_about: bool,
    pub show_midi_editor: bool,
    pub show_universe: bool,
    pub narrow_mix: bool,
    /// Mix window sections: those of `INSERT_SECTIONS` (inserts_ae, inserts_fj…), sends_ae, sends_fj, io, comments, eq_curve, color.
    pub mix_views: Vec<String>,
    /// Edit window track-header columns: io, inserts_ae, sends_ae, comments, color.
    pub edit_views: Vec<String>,
    /// Open plugin windows (track, slot), kept and reusable alike.
    pub plugin_windows: Vec<(TrackId, usize)>,
    /// Which of `plugin_windows` is the reusable one: a plain click on another insert shows that
    /// plugin in it instead of opening another window. The rest are kept (#2242).
    #[serde(default)]
    pub reusable_plugin_window: Option<(TrackId, usize)>,
    /// Where focus and the front of the stack go next frame for plugin windows (#2242).
    #[serde(skip)]
    pub plugin_window_focus: plugin_windows::FocusRequests,
    /// The send in the Send window (track, slot).
    #[serde(skip)]
    pub send_window: Option<(TrackId, usize)>,
    /// The track in the Output window.
    #[serde(skip)]
    pub output_window: Option<TrackId>,
    pub audiosuite: Option<String>,
    pub status: String,
    /// The command whose error `status` was set to, with that error, so the command's next success
    /// can take the error away. See [`SoundApp::show_command_error`].
    #[serde(skip)]
    pub status_error: Option<(String, String)>,
    /// A status message screen readers should hear: published as a live region while the status
    /// line still shows it (see `app::status_live_region`).
    #[serde(skip)]
    pub announcement: String,
    /// How many announcements were made: each gets a live region of its own, so a message the same
    /// as the last one is heard again.
    #[serde(skip)]
    pub announcements: u64,
    /// The status line text the last Merge Markers that skipped markers left, so a later one that
    /// skips none can take it back without touching another message.
    #[serde(skip)]
    pub merge_markers_warning: String,
    /// Announcements that stay a live region for a while even when the status line moves on
    /// ([`UiState::say_for_sure`]).
    #[serde(skip)]
    pub kept_announcements: Vec<KeptAnnouncement>,
    pub show_automation: bool,
    pub show_color_palette: bool,
    /// Color Palette's Hold: the swatch marked as chosen stays on `color_palette_held` while the selection changes.
    #[serde(skip)]
    pub color_palette_hold: bool,
    /// The colour Hold keeps marked: the selected track's when Hold went on, then whatever the palette applies.
    #[serde(skip)]
    pub color_palette_held: Option<[u8; 3]>,
    /// What the Color Palette colours.
    #[serde(skip)]
    pub color_palette_target: crate::panels::PaletteTarget,
    /// The group or memory location id the Color Palette colours, when it colours one.
    #[serde(skip)]
    pub color_palette_item: Option<u64>,
    pub show_disk_usage: bool,
    pub show_system_usage: bool,
    /// Window › Tuner. Not saved: a restart would open the audio input without being asked.
    #[serde(skip)]
    pub show_tuner: bool,
    /// The device channel the tuner hears, from 0, and what its A4 is in Hz.
    pub tuner_input: usize,
    pub tuner_a4: f64,
    /// The status bar shows the UI frame time, a readout for debugging, at any value (idle gaps between frames count
    /// too); Window › System Usage always shows it. A preference, not part of the layout: recalling a window
    /// configuration keeps the current one.
    pub show_frame_time: bool,
    pub show_task_manager: bool,
    pub show_metadata: bool,
    pub show_event_list: bool,
    pub show_midi_keyboard: bool,
    /// The Event menu asked for the Step Sequencer: its grid takes the keyboard focus on its next frame.
    #[serde(skip)]
    pub focus_step_grid: bool,
    /// The MIDI Editor was asked for while it may be a tab behind another panel: brought to the front on the next layout sync.
    #[serde(skip)]
    pub reveal_midi_editor: bool,
    pub show_workspace: bool,
    pub show_configurations: bool,
    pub show_playback_engine: bool,
    /// Setup › Preferences. The selected page is kept per machine; the search and staged values
    /// live in [`preferences::PreferencesState`] and are discarded when the window closes.
    pub show_preferences: bool,
    pub preferences_page: preferences::PreferencesPage,
    /// Includes disabled controls in Preferences when explicitly enabled.
    pub show_unavailable_preferences: bool,
    pub preferences_window_pos: Option<[f32; 2]>,
    pub reduce_visual_effects: preferences::ReduceVisualEffects,
    /// Insert slots in sections, or in one scrolling list per track.
    pub insert_slots: mix_window::InsertLayout,
    pub undo_levels: usize,
    /// The level a send made in the Mix window starts at (Preferences › Mixing).
    pub sends_default: preferences::SendsDefault,
    /// F11 turns Wait for Note on and off (Preferences › MIDI). Off by default: on macOS F11 is
    /// the system's Show Desktop key.
    pub f11_wait_for_note: bool,
    /// Preferences › Operation › Link Record and Play Faders: one fader level for recording and
    /// playback. Off by default: an armed audio track has its own record level.
    pub link_record_play_faders: bool,
    /// Loop Record also copies each take but the last to a new playlist (Preferences › Operation › Create New
    /// Playlists when Loop Recording). Off by default: the takes stay in the Clip List, with only
    /// the last on the track.
    pub loop_record_new_playlists: bool,
    /// This computer's Media Folders (Preferences › Operation).
    #[cfg(any(unix, windows))]
    pub media_catalog: soundcraft_engine::managed::Settings,
    /// The audio device choice (Setup › Playback Engine), kept with the preferences: per machine.
    pub audio: soundcraft_playback::AudioConfig,
    /// The MIDI output ports' native bindings and delay compensation, kept per machine.
    pub midi_sync: midi_sync::MidiSync,
    /// Record offset in session samples (Setup › Playback Engine): added to where every audio take
    /// is placed, for a driver whose reported latency is off. Positive places takes later.
    /// Within ±[`RECORD_OFFSET_LIMIT`].
    pub record_offset: i64,
    /// Offsets for ranges of hardware inputs (Setup › I/O), added to where a take recorded from
    /// one of them is placed: for inputs whose delay differs from the one the driver reports.
    pub input_offsets: Vec<input_offsets::InputOffset>,
    /// Last explicitly saved measurement, in ui.json on this machine only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub loopback_profile: Option<soundcraft_playback::loopback::Profile>,
    /// The Mix window lives in its own native window (Window › Mix in Separate Window); the main
    /// window then always shows Edit.
    pub mix_separate: bool,
    /// Plugin windows are native windows of their own (Window › Plugins in Separate Windows).
    pub plugins_separate: bool,
    pub show_io_setup: bool,
    /// The AFL or PFL level window a Command-click on a Solo button opens.
    pub show_listen_level: bool,
    pub show_shortcuts: bool,
    pub show_clip_effects: bool,
    pub show_beat_detective: bool,
    pub show_tempo_ops: bool,
    pub show_time_ops: bool,
    pub show_midi_ops: bool,
    pub show_input_quantize: bool,
    pub show_rtp: bool,
    pub show_midi_offsets: bool,
    pub show_score: bool,
    pub show_search: bool,
    /// Window › Video, Window › Video Universe, timecode burn-in in the Video window.
    pub show_video: bool,
    pub show_video_universe: bool,
    pub video_burn_in: bool,
    /// The Video window is an OS window of its own (Window › Video in Separate Window), full screen or not,
    /// at the place it was last left: `[x, y, width, height]` in points.
    pub video_separate: bool,
    pub video_fullscreen: bool,
    pub video_window_rect: Option<[f32; 4]>,
    pub workspace_dir: String,
    /// The folder of impulse responses that the Convolution Reverb's window goes through: one for all
    /// sessions, and not part of the layout.
    pub impulse_folder: String,
    /// Whether the Convolution Reverb's window shows its graph in the picture's place.
    pub reverb_advanced: bool,
    /// Where the pictures of impulse responses are, by the response: a saved session has its own copy of the response, and
    /// none of the picture.
    pub impulse_pictures: std::collections::BTreeMap<String, String>,
    /// The Workspace window's list: the column it is sorted by, and whether from the largest down.
    pub workspace_sort: panels::workspace::Column,
    pub workspace_descending: bool,
    /// How files are listened to there: the level in dB, whether one starts over at its end, and
    /// whether choosing one plays it.
    pub workspace_volume: f64,
    pub workspace_loop: bool,
    pub workspace_auto_play: bool,
    /// The folders the user keeps at hand there.
    pub workspace_favorites: Vec<std::path::PathBuf>,
    pub configurations: Vec<(String, Value)>,
    /// Interface language (`ui.language`).
    pub language: localization::Language,
    /// Appearance (`ui.theme`): dark by default, light or follow the system on request.
    pub theme: theme::ThemeMode,
    /// The user's own colours over SoundCraft's theme (`ui.theme.color`, Window › UI Customization).
    pub custom_look: look::CustomLook,
    /// The ready-made look `custom_look` was taken from (`ui.theme.look`); `None` once the user changes a colour of it.
    pub look_id: Option<String>,
    /// The user's own colours that `ui.theme.look` last replaced, which it offers again as `custom`.
    pub kept_look: Option<look::CustomLook>,
    /// How the windows of the built-in plugins look (`ui.plugin_skin`).
    pub plugin_skins: skin::PluginSkins,
    /// The presets with a star in the plugin windows' lists, by plugin id.
    pub preset_favorites: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    /// The main window's size (logical points) and maximized state, and the interface scale, as
    /// the desktop app last saw them; it restores them at launch.
    pub window_size: [f32; 2],
    pub window_maximized: bool,
    pub ui_scale: f32,
    /// MIDI input ports switched off in Setup, by name (all others are used).
    pub midi_inputs_off: Vec<String>,
    /// Preferences › Processing › Sample Rate Conversion Quality, by id (`ui.src_quality`): how
    /// audio imported or recorded at another rate is converted to the session's.
    pub src_quality: String,
}

/// An announcement of [`UiState::say_for_sure`], or of an import's warning, which another file of the same frame must
/// not silence.
#[derive(Clone, Debug)]
pub struct KeptAnnouncement {
    /// Its count in `UiState::announcements`.
    pub number: u64,
    pub message: String,
    /// When it goes (egui's time), known once it was published.
    pub until: Option<f64>,
}

impl UiState {
    /// Has screen readers hear the status line's current message (see `app::status_live_region`),
    /// again even when it is the same as the last one.
    pub(crate) fn announce_status(&mut self) {
        self.announcement.clone_from(&self.status);
        self.announcements += 1;
    }

    /// Puts `message` on the status line and has screen readers hear it ([`Self::announce_status`]);
    /// the same message again is heard again.
    pub fn say(&mut self, message: String) {
        self.status = message;
        self.announce_status();
    }

    /// [`Self::say`] for a message said only once: screen readers hear it even when another message
    /// takes its place on the status line, or the line is cleared, before the pass is over.
    pub(crate) fn say_for_sure(&mut self, message: String) {
        self.say(message.clone());
        self.kept_announcements.push(KeptAnnouncement { number: self.announcements, message, until: None });
    }
}

impl Default for UiState {
    fn default() -> Self {
        UiState {
            recent_sessions: Vec::new(),
            shortcuts: keymap::Rebinds::default(),
            shortcut_sets: keymap::Sets::default(),
            shortcut_edit: None,
            docking: docking::edit_default(),
            mix_docking: docking::mix_default(),
            docking_version: docking::LAYOUT_VERSION,
            window: MainWindow::Edit,
            show_tracks_list: true,
            show_clip_list: true,
            clip_list_files: true,
            clip_list_clips: true,
            show_transport: false,
            show_memory_locations: false,
            show_big_counter: false,
            show_undo_history: false,
            show_plugins: false,
            show_plugin_browser: false,
            show_plugin_slot: false,
            show_session_info: false,
            show_audio_health: false,
            show_about: false,
            show_midi_editor: false,
            show_universe: false,
            narrow_mix: false,
            mix_views: vec!["inserts_ae".into(), "sends_ae".into(), "io".into(), "color".into()],
            edit_views: vec!["color".into()],
            plugin_windows: Vec::new(),
            reusable_plugin_window: None,
            plugin_window_focus: plugin_windows::FocusRequests::default(),
            send_window: None,
            output_window: None,
            audiosuite: None,
            status: String::new(),
            status_error: None,
            announcement: String::new(),
            announcements: 0,
            merge_markers_warning: String::new(),
            kept_announcements: Vec::new(),
            show_automation: false,
            show_color_palette: false,
            color_palette_hold: false,
            color_palette_held: None,
            color_palette_target: crate::panels::PaletteTarget::Tracks,
            color_palette_item: None,
            show_disk_usage: false,
            show_system_usage: false,
            show_tuner: false,
            tuner_input: 0,
            tuner_a4: 440.0,
            show_frame_time: false,
            show_task_manager: false,
            show_metadata: false,
            show_event_list: false,
            show_midi_keyboard: false,
            focus_step_grid: false,
            reveal_midi_editor: false,
            show_workspace: false,
            show_configurations: false,
            show_playback_engine: false,
            show_preferences: false,
            preferences_page: preferences::PreferencesPage::default(),
            show_unavailable_preferences: false,
            preferences_window_pos: None,
            reduce_visual_effects: preferences::ReduceVisualEffects::default(),
            insert_slots: mix_window::InsertLayout::default(),
            undo_levels: 64,
            sends_default: preferences::SendsDefault::default(),
            f11_wait_for_note: false,
            link_record_play_faders: false,
            loop_record_new_playlists: false,
            #[cfg(any(unix, windows))]
            media_catalog: Default::default(),
            audio: soundcraft_playback::AudioConfig::default(),
            midi_sync: Default::default(),
            record_offset: 0,
            input_offsets: Vec::new(),
            loopback_profile: None,
            mix_separate: false,
            plugins_separate: false,
            show_io_setup: false,
            show_listen_level: false,
            show_shortcuts: false,
            show_clip_effects: false,
            show_beat_detective: false,
            show_tempo_ops: false,
            show_time_ops: false,
            show_midi_ops: false,
            show_input_quantize: false,
            show_rtp: false,
            show_midi_offsets: false,
            show_score: false,
            show_search: false,
            show_video: false,
            show_video_universe: false,
            video_burn_in: false,
            video_separate: false,
            video_fullscreen: false,
            video_window_rect: None,
            workspace_dir: String::new(),
            impulse_folder: String::new(),
            reverb_advanced: false,
            impulse_pictures: Default::default(),
            workspace_sort: Default::default(),
            workspace_descending: false,
            workspace_volume: 0.0,
            workspace_loop: false,
            workspace_auto_play: false,
            workspace_favorites: Vec::new(),
            configurations: Vec::new(),
            language: localization::Language::default(),
            theme: theme::ThemeMode::Dark,
            custom_look: look::CustomLook::default(),
            look_id: None,
            kept_look: None,
            plugin_skins: skin::PluginSkins::default(),
            preset_favorites: std::collections::BTreeMap::new(),
            window_size: [1600.0, 1000.0],
            window_maximized: false,
            ui_scale: 1.0,
            midi_inputs_off: Vec::new(),
            src_quality: soundcraft_dsp::offline::SrcQuality::default().id().into(),
        }
    }
}

/// The presets in a preset folder: its regular `.json` files, not hidden ones, by name, sorted ignoring
/// case. Empty while the folder doesn't exist; an error when it can't be read in full, rather than a list
/// missing presets, or is one [`panels::preset_folder_ok`] refuses.
fn preset_names(dir: &std::path::Path) -> Result<Vec<String>, String> {
    let unreadable = |e: std::io::Error| crate::localized_format!("Couldn't read {folder}: {error}", folder = dir.display(), error = e);
    let entries = match panels::preset_folder_ok(dir, false).and_then(|()| std::fs::read_dir(dir)) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(unreadable(e)),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(unreadable)?;
        if !entry.file_type().map_err(unreadable)?.is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension().is_some_and(|x| x == "json")
            && let Some(name) = path.file_stem().and_then(|n| n.to_str())
            && !name.starts_with('.')
        {
            names.push(name.to_string());
        }
    }
    names.sort_by_cached_key(|n| n.to_lowercase());
    Ok(names)
}

type Listed = Result<std::sync::Arc<[String]>, std::sync::Arc<str>>;

/// `preset_names` for a menu: read when the menu opens, not on every frame it stays open. Each window
/// counts its own frames, so each keeps its own list.
pub(crate) fn listed_presets(ui: &egui::Ui, dir: &std::path::Path) -> Listed {
    let id = egui::Id::unique(("listed_presets", dir, ui.ctx().viewport_id()));
    let frame = ui.ctx().cumulative_frame_nr();
    let shown = ui.ctx().data(|d| d.get_temp::<(u64, Listed)>(id));
    let listed = shown
        .filter(|(seen, _)| seen.saturating_add(1) >= frame)
        .map_or_else(|| preset_names(dir).map(Into::into).map_err(Into::into), |(_, listed)| listed);
    ui.ctx().data_mut(|d| d.insert_temp(id, (frame, listed.clone())));
    listed
}

/// Which part of the still-combined audio setup window a menu entry opens.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum PlaybackEngineSection {
    /// Preserve the existing default route for direct window and control calls.
    #[default]
    Combined,
    Hardware,
    PlaybackEngine,
    MidiInputs,
}

/// File-system-safe folder name for a plugin id (`clap:com.x.y` → `clap_com.x.y`).
pub fn preset_folder_name(plugin: &str) -> String {
    plugin.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' }).collect()
}

/// On the first frame, maximizes a window too big for the screen it opened on (sized on a larger
/// monitor) instead of letting it run off the edge; its saved size is kept for that monitor.
pub fn fit_window_to_screen(ctx: &egui::Context) {
    let (inner, monitor) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().monitor_size));
    if ctx.cumulative_pass_nr() == 0 && inner.zip(monitor).is_some_and(|(r, m)| (r.size() - m).max_elem() > 0.0) {
        ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
    }
}

/// The most bars a level meter has. The 25 to 64 of a 4th- to 7th-order Ambisonics strip would not fit a header.
pub const METER_BARS: usize = 16;

/// Ballistic meter display state per strip, one level and peak hold per channel. Channels 0 and 1
/// are the stereo pair (a mono strip repeats channel 0 in 1); a surround or immersive strip fills
/// as many as it has, up to [`METER_BARS`], where the last one shows the loudest of the channels left.
#[derive(Debug, Clone, Copy, Default)]
pub struct MeterDisplay {
    pub level: [f32; METER_BARS],
    pub hold: [f32; METER_BARS],
    /// Seconds since each channel's peak hold was last set.
    pub hold_age: [f32; METER_BARS],
    pub clip: bool,
    pub gr: f32,
    /// Gain reduction of each insert, dB, by slot.
    pub insert_gr: [f32; soundcraft_model::INSERT_SLOTS],
    /// The peaks going into and coming out of each insert whose window is open (linear), by slot: the first channel's and
    /// the loudest of the others'.
    pub insert_levels: [[[f32; 2]; 2]; soundcraft_model::INSERT_SLOTS],
    /// [`soundcraft_mix::PluginFailures::count`] as last seen.
    pub plugin_failures: u32,
}

impl MeterDisplay {
    /// Whether any channel still shows a level or a peak hold, or an insert its levels or gain reduction, so the
    /// meter keeps falling (or its hold has yet to expire) and needs repainting.
    pub fn is_moving(&self) -> bool {
        self.level.iter().chain(&self.hold).any(|v| *v > 0.0001)
            || self.insert_gr.iter().chain(self.insert_levels.as_flattened().as_flattened()).any(|v| *v > 0.0)
    }
}

/// What an automation pass needs to end a stretch of writing: the curve each lane had before the
/// pass wrote it, to step or glide back to, and the levels the pass started with.
#[derive(Default)]
pub(crate) struct WritePass {
    /// Lanes being written now, by track and lane id, with the curve they had before.
    pub(crate) writing: std::collections::HashMap<(TrackId, String), soundcraft_model::AutomationLane>,
    /// The curve each lane had before this pass first wrote it, in whichever round of a loop: what Undo of all of the
    /// pass's rides brings back.
    pub(crate) first: std::collections::HashMap<(TrackId, String), soundcraft_model::AutomationLane>,
    /// Each track's fader and send levels when the pass started: what a lane with no points played.
    pub(crate) levels: std::collections::HashMap<(TrackId, String), f32>,
    /// Where each lane being written started: its pin to the old curve sits one sample before.
    pub(crate) began: std::collections::HashMap<(TrackId, String), soundcraft_time::Samples>,
    /// Which plugin had last brought its lanes to the slot of each plugin lane when the pass started
    /// writing it (see [`soundcraft_engine::Engine::lanes_moved`]): with another since, the lane is
    /// not the one this pass rides.
    pub(crate) lanes_moved: std::collections::HashMap<(TrackId, String), u64>,
    /// Where the newest point of each lane being written sits. The player's copy of the lane ends there, also when the
    /// track's sound has become more or less late since. With no point there, someone else has rewritten the lane since.
    pub(crate) newest: std::collections::HashMap<(TrackId, String), soundcraft_time::Samples>,
    /// A fader still held when the loop wrapped writes nothing until it is let go and grabbed again.
    pub(crate) held_over_wrap: bool,
    /// Lanes let go of in Touch this round: the curve they had before, and where their glide back
    /// to it ends. Stop or the loop end cuts a glide still running, and a lane grabbed again
    /// returns to that same curve.
    pub(crate) returning: Vec<((TrackId, String), soundcraft_model::AutomationLane, soundcraft_time::Samples)>,
    /// Each send slot's `Engine::send_generation` as the pass last saw a send in it: a different one is another send.
    pub(crate) send_gens: std::collections::HashMap<(TrackId, usize), u64>,
    /// What the pass held for a send that another send took the slot of, by track, slot and the generation the send
    /// had: Undo can bring that send back, and the pass then goes on with it.
    pub(crate) parked: std::collections::HashMap<(TrackId, usize, u64), SendPass>,
    /// Lanes touched only because a held control of their group carried them along: Undo of the ride ends it for them.
    pub(crate) carried: HashSet<(TrackId, String)>,
    /// The pass has written a point: the pass and what is dragged during it stay one undo step
    /// until Stop, through rounds where nothing is touched.
    pub(crate) wrote: bool,
    /// The transport was playing at some write of this pass: a gesture made in it but not written yet still has Stop to
    /// finish it. One made while stopped is no pass.
    pub(crate) running: bool,
}

/// What an automation pass holds for one send: its entries in [`WritePass`] and whether Latch has it touched.
#[derive(Default)]
pub(crate) struct SendPass {
    pub(crate) writing: Option<soundcraft_model::AutomationLane>,
    pub(crate) first: Option<soundcraft_model::AutomationLane>,
    pub(crate) level: Option<f32>,
    pub(crate) began: Option<soundcraft_time::Samples>,
    pub(crate) returning: Vec<(soundcraft_model::AutomationLane, soundcraft_time::Samples)>,
    pub(crate) touched: Option<soundcraft_model::Route>,
    pub(crate) carried: bool,
}

impl SendPass {
    pub(crate) fn is_empty(&self) -> bool {
        self.writing.is_none() && self.level.is_none() && self.began.is_none() && self.returning.is_empty() && self.touched.is_none()
    }
}

/// An in-progress mouse gesture in the Edit window.
///
/// `GainPoint` drags a clip gain breakpoint (`at` is its offset from the clip start); `GainLine` drags the
/// clip gain line away from its breakpoints. In both, the level follows the pointer's vertical travel from
/// `anchor_y`, starting at `start_db`.
#[derive(Debug, Clone)]
pub enum Gesture {
    Select {
        track: TrackId,
        anchor: Samples,
        tracks: Vec<TrackId>,
        /// Tracks a Shift-press drag keeps selected besides the rows it spans.
        kept: Vec<TrackId>,
        /// A range a Shift-press inside the selection keeps: the drag only grows it.
        hold: Option<soundcraft_time::Range>,
    },
    /// A range dragged out on an alternate playlist's lane, which the main playlist takes on release.
    Comp {
        track: TrackId,
        /// The main playlist's index, and the take's index and clips, as the drag began: a command may change them.
        main: usize,
        playlist: usize,
        clips: Vec<soundcraft_model::ClipId>,
        /// Where the press was on the screen, until the pointer has gone too far to the side of it for a click.
        from_x: Option<f32>,
        /// Where the press was in the song. That near to it there is no range.
        from: Samples,
        anchor: Samples,
        to: Option<Samples>,
    },
    MoveClips(edit_window::ClipDrag),
    /// A block on a closed folder's lane, or one of its edges.
    Block(edit_window::BlockDrag),
    TrimStart {
        clip: soundcraft_model::ClipId,
        track: TrackId,
        to: Samples,
    },
    TrimEnd {
        clip: soundcraft_model::ClipId,
        track: TrackId,
        to: Samples,
    },
    Fade {
        clip: soundcraft_model::ClipId,
        track: TrackId,
        fade_in: bool,
        to: Samples,
    },
    /// The Smart Tool moving a lane's automation up or down, all of it or what is selected.
    TrimAutomation {
        track: TrackId,
        param: soundcraft_model::AutoParam,
        range: Option<soundcraft_time::Range>,
        /// What was pressed: the drag ends when something else is in its place.
        was: Option<edit_window::TrimSource>,
        /// Where the press was, down the window.
        from: f32,
        delta: f32,
    },
    /// A crossfade pulled out from the boundary between two clips that touch.
    Crossfade {
        track: TrackId,
        /// The clips before and after the boundary.
        clips: (soundcraft_model::ClipId, soundcraft_model::ClipId),
        to: Samples,
    },
    FadeCurve {
        clip: soundcraft_model::ClipId,
        fade_in: bool,
        curvature: f32,
        anchor: (f32, f32),
        height: f32,
    },
    Scrub {
        last: Samples,
    },
    Fader {
        track: TrackId,
        start_db: f32,
        /// Pressed on the record level of a record-enabled audio track: the drag sets that level, not the play level.
        record: bool,
    },
    SendFader {
        track: TrackId,
        slot: usize,
    },
    Pan {
        track: TrackId,
        index: usize,
    },
    ClipGain {
        clip: soundcraft_model::ClipId,
        track: TrackId,
        pos: f32,
        anchor: (f32, f32),
        fine: bool,
        fader_bottom: egui::Pos2,
    },
    Pencil {
        track: TrackId,
        points: Vec<(Samples, f32)>,
    },
    /// `start` is the value the point was grabbed at. `slid` turns on once the pointer has moved sideways from
    /// `anchor`; until then the point keeps its time.
    Breakpoint {
        track: TrackId,
        param: soundcraft_model::AutoParam,
        at: Samples,
        start: f32,
        anchor: egui::Pos2,
        slid: bool,
    },
    /// `slid` turns on once the pointer has moved sideways from `anchor_x`; until then the point keeps its time.
    GainPoint {
        clip: soundcraft_model::ClipId,
        track: TrackId,
        at: Samples,
        start_db: f32,
        anchor_x: f32,
        anchor_y: f32,
        slid: bool,
    },
    GainLine {
        clip: soundcraft_model::ClipId,
        track: TrackId,
        start_db: f32,
        anchor_y: f32,
    },
    MidiClip {
        track: TrackId,
        from: Samples,
        to: Samples,
    },
    ZoomBox {
        start: f32,
    },
}

/// What a Zoom drag (a [`Gesture::ZoomBox`]) keeps besides where it started: kept here, not in the public
/// [`Gesture`], so that enum keeps its shape. Only read while the gesture is a `ZoomBox`, and set when one begins.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ZoomDrag {
    /// A zoom-out drag (chosen by Alt at the press): it draws no box and zooms out on release.
    pub(crate) out: bool,
    /// The pointer's latest x, clamped to the timeline.
    pub(crate) current: f32,
    /// The top and bottom of the track the box is drawn over.
    pub(crate) lane_y: [f32; 2],
}

/// One instrument parameter edited in the plugin's own editor, held until the gesture ends.
///
/// `session_at_queue` is the value in the instrument's `params` map when this parameter was
/// first queued (`None` when the map did not hold it). [`SoundApp::logic`] drains control
/// commands before it polls editor edits, so a command can change that stored value before the
/// flush. The flush drops the entry when the stored value no longer matches: the command owns
/// the parameter. Queueing the same parameter again replaces `value` and keeps this first snapshot,
/// but only while the instrument has not been replaced.
/// `generation` is the slot's state generation then: another one means the instrument the value
/// came from has been replaced, and the entry is dropped too (a new edit of the parameter then
/// starts a fresh snapshot).
#[derive(Debug, Clone)]
pub(crate) struct QueuedInstrumentParam {
    pub(crate) track: TrackId,
    pub(crate) param: String,
    pub(crate) value: f32,
    pub(crate) session_at_queue: Option<f32>,
    pub(crate) generation: u64,
}

/// The tracks of a pick for several. One that is given another plugin while the pick waits is taken out.
pub(crate) type PickTracks = std::rc::Rc<std::cell::RefCell<Vec<TrackId>>>;

/// A plugin picked for a slot while a helper process still tries it (`SoundApp::pick_tried`).
pub(crate) struct WaitingPick {
    pub plugin: String,
    /// The slot it was picked for, and the plugin that held it then.
    pub slot: Option<(TrackId, usize)>,
    /// The tracks it goes on in that slot, when it was picked for more than the slot's own.
    pub tracks: Option<PickTracks>,
    pub held: Option<String>,
    /// The state generation of the slot then: another one means that its plugin was replaced, by the same one too.
    pub generation: u64,
    /// The folders its script may use. `None` for what the user picked in the window.
    pub roots: Option<std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>>,
    /// The session it was picked in.
    pub epoch: u64,
    /// The newest Undo step then ([`Engine::newest_step`]).
    pub step: Option<u64>,
    /// Not a pick, but a render started after one, which waits for its plugin.
    pub render: bool,
    /// The file of the bounce that waits, when it is one: it shows its progress window meanwhile.
    pub bounce: Option<std::path::PathBuf>,
    /// Why it didn't go in, once that is known.
    pub lost: std::rc::Rc<std::cell::OnceCell<String>>,
    /// `lost` of the picks that waited when this was asked for.
    pub after: Vec<std::rc::Rc<std::cell::OnceCell<String>>>,
    /// The reusable plugin window then.
    pub window: Option<(TrackId, usize)>,
    pub run: Box<dyn FnOnce(&mut SoundApp)>,
}

/// A plugin window (or a hosted plugin's own editor) to open once the audio engine has the
/// instance a command just gave `key`. The request holds for that instance only: once the document
/// is replaced, or the slot is given another state (an Undo, another move onto it), it is dropped.
pub(crate) struct DeferredOpen {
    pub(crate) key: (TrackId, usize),
    /// Whether the SoundCraft window opens (a kept one when `kept`), or only the plugin's own
    /// editor, which was open without a window.
    pub(crate) window: bool,
    pub(crate) kept: bool,
    /// Its plugin was tried first, so it opens a while after the pick.
    pub(crate) late: bool,
    epoch: u64,
    generation: u64,
}

/// What a test puts in place of making the audio input ready for a record pass.
#[cfg(test)]
type ArmInTest = Box<dyn FnOnce() -> Result<Vec<soundcraft_engine::io::Take>, String>>;

/// A punch whose transport stopped while its input still takes in what the output played up to the
/// punch-out: the take is finished at `until` (app clock), as it would have been after waiting.
struct TakeTail {
    /// After the input stops, wait for post-roll to end before placing a large take.
    defer: bool,
    until: web_time::Instant,
    /// The input frames the take must hold to cover the punch as it is placed, and how long past
    /// `until` the tail waits for them at most (see `SoundApp::poll_take_tail`).
    frames: Option<u64>,
    bound: web_time::Instant,
    end: TakeEnd,
}

/// A take an automatic punch-out has placed while its post-roll still plays: until the transport stops or goes
/// elsewhere, Cancel Take takes it back.
struct PostRollTake {
    /// Its "Record" step, when it put anything in the session.
    step: Option<u64>,
    /// One take of this pass, to distinguish Undo from eviction of a live Record step.
    number: Option<u64>,
    files: Vec<std::path::PathBuf>,
}

/// How a record pass ended, as it was at that moment: a punch in its tail is finished on a later
/// frame, when the transport may be elsewhere.
struct TakeEnd {
    /// The MIDI pass the stop ended, and the loop the transport was playing round.
    midi_pass: Option<u64>,
    play_loop: Option<Range>,
    /// The record offset at the punch-out, which sized the tail: the take is placed by it, so a
    /// record offset changed during the tail cannot place the take earlier than its input covers.
    record_offset: Samples,
    /// The record offset as the user set it then, for the status: a take recorded at half speed is
    /// placed by half of it.
    offset_set: Samples,
    /// A jump ended the pass: the takes of a pass in a line are trimmed at `stopped_at` too.
    cut: bool,
    /// The pass got to the start of its punch or loop range (see `SoundApp::punch_reached`).
    reached: bool,
    /// Where the transport was.
    stopped_at: Samples,
    /// No Stop the user asked for ended the pass (the device went, the disk failed, the session
    /// closes): every loop pass it reached is kept.
    unasked: bool,
    /// What the pass does with a take that would change an edit-locked clip.
    over_edit_locked: soundcraft_engine::io::OverEditLocked,
    /// Stop moved the selection along before the take was placed: the edit and timeline selections of the pass, and where
    /// they went.
    followed: Option<((Range, Range), Range)>,
}

/// The recovery copy in the autosave folder that was made while a plugin didn't give its settings, once it has.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum LateCopy {
    #[default]
    None,
    /// It is there, with older settings and a note about the plugin.
    Stands,
    /// What replaces it was handed to the autosaver, and may still fail.
    Replacing,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RecoveryRetention {
    Normal,
    /// Keep work opened by `session.recovery.open` until the first save, even on a scripted discard.
    UnsavedCommand,
    /// A scoped save succeeded, but the writer still holds the only confirmed recovery copy.
    PendingSave,
}

pub struct SoundApp {
    pub engine: Engine,
    /// The Plugin Manager.s table, search and settings.
    pub plugin_manager: plugin_manager::PluginManager,
    /// The Plugin Browser's filters, cards and keyboard place.
    pub plugin_browser: plugin_browser::PluginBrowser,
    pub plugin_slot: plugin_slot::SlotPanel,
    /// The Workspace window's chosen file and the one being listened to.
    pub workspace: panels::workspace::WorkspacePanel,
    /// The session path as of the last frame, and whether the recent list changed since the host
    /// last saved it (see `recent`).
    recent_seen: Option<String>,
    recent_changed: bool,
    /// When the recent sessions were last checked for existence (or no thread could be started to check), which list, and
    /// each path's answer, if it has one that still counts.
    recent_checked: Option<(web_time::Instant, Vec<String>, Vec<Option<bool>>)>,
    /// The check still running on its own thread; it sends the list it looked for and the result.
    recent_checking: Option<std::sync::mpsc::Receiver<(Vec<String>, Vec<bool>)>>,
    /// Sessions opened or saved since the running check began: what it says of them is out of date.
    recent_opened_since: Vec<String>,
    /// Where the running check repaints when it answers: the context and viewport of the latest caller that gave one,
    /// so a check a menu bar started still wakes the window that waits on it.
    recent_repaint: std::sync::Arc<std::sync::Mutex<Option<(egui::Context, egui::ViewportId)>>>,
    /// The last frame that showed the empty session's hint, to announce it when it comes up.
    start_hint_frame: Option<u64>,
    /// The in-window menu bar's model as last built (`menubar::show`).
    menu_model: Option<menubar::ModelCache>,
    /// The edit commands' state for the runtime as last sent, with what it was built from (`menubar::edit_states`).
    edit_states: Option<menubar::KeptEditStates>,
    player: Option<Player>,
    /// Input capture, opened on first record.
    pub recorder: Option<soundcraft_playback::record::Recorder>,
    /// The takes of busses in the record pass under way.
    bus_recorders: Vec<soundcraft_playback::record::Recorder>,
    pub tuner: panels::tuner::Tuner,
    pub(crate) loopback: panels::loopback::Panel,
    /// The open input was opened for the tuner alone: it closes with the tuner, once nothing else uses it.
    tuner_opened_input: bool,
    /// No track or take has asked for the input since the tuner did, whether it opened or not.
    tuner_only_input: bool,
    /// The window was hidden or minimised at the latest frame: nothing is drawn then, and the Tuner doesn't listen.
    window_hidden: bool,
    record_start: Samples,
    /// The separate Mix window is being drawn now, natively or floating inside the main one.
    drawing_separate_mix: bool,
    /// How far behind `record_start` the player was hearing when the pass was punched in on the
    /// fly (the output latency, see `Player::heard_lag`); 0 for a pass started from stop. The
    /// MIDI take (and its preview while the pass records) starts that much earlier: MIDI is
    /// placed where it was heard.
    record_heard_lag: Samples,
    /// Whether a Stop the user asked for kept `take_plan` (a take Stop couldn't read), so recovery
    /// places it by the Stop's rule; false for a plan a stop nobody asked for kept.
    take_plan_stopped: bool,
    /// Whether the pass that ended last left anything: a clip, a take waiting to be placed, or a
    /// file that couldn't be read. Read by the status of a stop nobody asked for.
    last_take_kept: bool,
    /// Punch range to trim the take to (pre/post-roll recordings), or the loop range the passes
    /// start at when loop recording.
    punch: Option<Range>,
    /// Why the audio input did not open, or was lost: it is not opened again until the devices
    /// are reopened, and Record gives this reason.
    input_error: Option<String>,
    /// When a device loss last stopped a recording (uptime), and what was lost: the other side of
    /// the same interface, lost a moment later, is named beside it ([`SoundApp::device_lost`]).
    record_loss: Option<(f64, String)>,
    /// A WASAPI Exclusive output opening on a thread of its own after Apply or Reconnect (#1963):
    /// the open can take seconds when the driver does not keep up, so it must not hold the UI.
    output_open: Option<OutputOpen>,
    /// How the output opens, and whether off the UI thread (tests swap in a fake device).
    output_opener: OutputOpener,
    /// The selection that is played was moved during the record pass (a marker recall, Tab): Stop leaves
    /// the insertion there instead of where the transport stopped.
    selection_cued: bool,
    /// [`soundcraft_engine::playback_range`] when the record pass started. One changed by the end of the pass (a
    /// drag in the track area) counts as moved: Stop leaves it there too.
    record_selection: Option<Range>,
    /// The punch range as it was before a Stop inside it ended `punch` there, for the MIDI take.
    midi_punch: Option<Range>,
    /// The transport jumped (PlayFrom, Locate) or started again (Play Edit, Half-Speed Playback)
    /// while the pass recorded: its position no longer tells where in the take a punch-out falls.
    pass_moved: bool,
    /// The recording pass played to its end and stopped by itself: no punch-out ends its range.
    pass_ended: bool,
    /// Where the playing pass stops by itself: the end of its play range, `None` without one.
    play_end: Option<Samples>,
    /// The record pass got to the start of `punch` at some time, also when the playhead was moved
    /// back before it later: the pass ran through its range, so a take it couldn't read waits.
    punch_reached: bool,
    recorder_failed: bool,
    /// The input opened first with the output (at launch, Apply or Reconnect) and the system
    /// default input has not been checked against it since: with no input chosen, the first record
    /// or monitor reopens the input when the default is another device now (see
    /// `SoundApp::recheck_default_input`).
    default_input_unchecked: bool,
    /// The tuner, shown with no track or take asking, has looked at that default for itself: it
    /// does not ask again while it is shown, and the record's check stays due
    /// (`default_input_unchecked`).
    default_input_tuner_checked: bool,
    /// What the status line said for want of an audio input, to go once an input opens (see
    /// `SoundApp::input_back`).
    input_problem: Option<String>,
    /// When the audio devices were last reopened automatically after a device reset, so a device
    /// that keeps resetting is left to the user (see `SoundApp::reopen_after_reset`). Cleared by
    /// a user's open (Apply, Reconnect).
    auto_reopened: Option<std::time::Instant>,
    /// A reopen pending after a device reset, done on the next frame: what to report once it is
    /// done (the cause, which side asked, and what the transport was doing).
    reopen_pending: Option<app::PendingReopen>,
    /// What the transport was doing (recording, playing) when a clock failure, stall or lost
    /// device stopped it, and when, for the idle recovery's status to keep saying so (see
    /// `SoundApp::watch_output`).
    clock_stop: Option<(bool, bool, std::time::Instant)>,
    /// How many channels the audio input of the open player has, probed off the UI thread only when
    /// `track.new` (or the New Tracks dialog) asks for audio tracks with no recorder open.
    input_width: app::InputWidth,
    /// What the status line last said about Low Latency Monitoring, while that still holds.
    low_latency_said: Option<app::LowLatency>,
    /// What the last Stop found wrong with a take's files, or met writing it (each as the status shows it, and the
    /// words that say it), for the status of a stop the app makes on its own.
    stop_note: Vec<(String, String)>,
    /// The status of the last stop the app made on its own during a take, until the next take ends.
    stopped_take: Option<String>,
    /// The refusal of Play or Record on a lost output last shown, and whether a Record was refused
    /// since the last Stop (a Play then is the same record attempt: Record, then Play).
    lost_refusal: Option<(String, bool)>,
    /// The output stopped asking for audio, and whether Reconnect reopened it since, and when
    /// (see `app::Stall`).
    stall: Option<app::Stall>,
    /// The audio output was lost, and none has run since (see `panels::lost_output` and
    /// `SoundApp::watch_output`).
    lost_output: bool,
    /// What the status line was told when the output was lost, to be taken away once one runs again.
    loss_said: Option<String>,
    /// The status line has said that the open player's output device has not answered yet.
    output_wait_said: bool,
    /// What the status line was told when the audio output or input device stopped or did not
    /// open, and whether it says that a recording stopped, until the user acts on it: the devices
    /// are opened again (Apply, Reconnect), Play, or a record pass starts. MIDI news leaves the line
    /// alone while it still says this.
    audio_problem: Option<(String, bool)>,
    /// Key presses of this pass that wait for the panels (`shortcuts::run_after_panels`).
    presses_after_panels: Vec<shortcuts::Press>,
    /// No frame has looked for the output device's answer yet: the status line may hold notices
    /// from before the first frame.
    before_first_frame: bool,
    /// What SoundCraft measured about the input's signal (see `SoundApp::watch_signal`).
    signal: app::SignalWatch,
    /// MIDI device input, opened on the first frame of an app that has an audio engine.
    pub midi_inputs: Option<soundcraft_playback::midi::MidiInputs>,
    midi_route_revision: Option<u64>,
    midi_moves: Vec<(soundcraft_engine::midi_learn::Target, f64)>,
    /// When the latest continuous CC movement arrived, on the MIDI feed's clock.
    midi_moved_at: i64,
    touched_pans: std::collections::HashSet<(TrackId, usize)>,
    midi_learn_mode: soundcraft_engine::midi_learn::ControlMode,
    midi_learn_target: Option<soundcraft_engine::midi_learn::Target>,
    /// This pass carries the Escape that `ui` cancels MIDI Learn with, so nothing is bound.
    midi_learn_escape: bool,
    /// Input time of the last pass `ui` got: a logic-only tick still holds that pass's input.
    ui_input_time: Option<f64>,
    /// When the MIDI ports were last looked for (app uptime, seconds).
    midi_scan_at: f64,
    /// The MIDI output ports tracks can play to, once listed (an error where there are none to
    /// list), and when they were last listed (app uptime, seconds).
    pub midi_output_ports: Option<Result<Vec<String>, String>>,
    midi_output_scan_at: f64,
    /// A MIDI output menu was shown this frame: the port list is kept fresh for it.
    midi_output_menu_open: bool,
    /// Lists the MIDI output ports with one MIDI client kept between listings.
    midi_output_scanner: soundcraft_playback::MidiOutputScanner,
    /// The ports and compensation the audio engine's MIDI output last accepted.
    applied_midi_output: Option<(Vec<String>, bool)>,
    /// The MIDI output failure shown in the status line: the untranslated message, and the
    /// text inserted for it in the language of that moment, which is what a later update removes.
    last_midi_sync_error: Option<(String, String)>,
    /// MIDI played during the current record pass.
    midi_take: Vec<soundcraft_playback::midi::RecordedMidi>,
    /// The bytes of the SysEx messages in `midi_take`.
    midi_take_sysex: soundcraft_playback::midi::RecordedSysex,
    /// Recorded MIDI events of the current pass that were dropped before they got here.
    midi_take_lost: u64,
    /// What the current pass has recorded so far, as the Edit window draws it.
    midi_preview: app::MidiPreview,
    /// Per-track routes, MIDI outputs and the recording filter captured when this pass started.
    midi_take_inputs: Vec<soundcraft_engine::io::MidiRecordInput>,
    /// The MIDI takes of the current pass that start or end during it: a track put in or taken
    /// out of record, or given another input.
    midi_take_changes: app::MidiTakeChanges,
    /// What was played outside record passes, for Retrospective Record (see `app::midi`).
    pub(crate) retro: app::RetroBuffer,
    /// The loop the transport is playing round, when it was started with one.
    play_loop: Option<Range>,
    /// The edit selection as it stood when Pause was pressed, before Insertion Follows Playback
    /// could turn it into a point. A resume plays this range (its loop or end), not the point.
    /// A locate that keeps the pause on the current selection sets it to that selection.
    /// It matters only while the engine reports the transport as paused.
    paused_play_range: Option<Range>,
    /// This pass must leave the edit selection alone when it stops.
    auditioning: bool,
    /// Input this take lost to a slow disk, as last reported (ms).
    lost_shown: u64,
    /// Where the takes being recorded go, autosaved with the session so a crash can't lose them.
    /// After Stop, the plan of the takes in a Media Folder it couldn't read, for recovery to place.
    take_plan: Option<soundcraft_engine::io::Recording>,
    /// The hardware inputs of each audio take armed for this pass, in `take_plan`'s order: the plan
    /// follows the input offsets of these while the pass records, as it follows the record offset.
    take_inputs: Vec<Vec<usize>>,
    /// The take on the pass in `take_plan` is placed by the ASIO output's callback clock the input shares, once measured.
    record_alignment_pending: bool,
    /// When a punch aligned by it stops waiting for the rest of its capture after playback ended.
    punch_tail_deadline: Option<f64>,
    /// The output's dropout count ([`soundcraft_playback::Player::dropouts`]) when the record
    /// pass began, and whether the audio device skipped during the pass that ended last.
    pass_dropouts: u64,
    take_skipped: bool,
    /// Stands in for opening the audio input and making the take files at the next Record.
    #[cfg(test)]
    arm_in_test: Option<ArmInTest>,
    /// A punch stopped but still taking in its tail (see `punch_tail`): finished on a later frame.
    take_tail: Option<TakeTail>,
    post_roll_take: Option<PostRollTake>,
    /// The last Stop couldn't read a take back, and its status says what becomes of it.
    take_unread: bool,
    /// The status Stop (or the failure that ended the recording) left about that take: a later fault
    /// is said after it, replacing what an earlier one said there. Cleared with `take_unread`.
    take_notice: Option<String>,
    /// The recording that ended with `take_unread`, or whose takes are still being finished, ended
    /// since the input was last checked: a fault of its disk that the recorder reports now is that
    /// recording's, and the status already says what becomes of a take it couldn't read back.
    /// Cleared by the first check of the input after that.
    take_just_ended: bool,
    /// The plan in `take_plan` isn't known to be in an autosave: the last write of it failed.
    take_unsaved: bool,
    /// The pass Stop ended whose takes aren't placed yet: their files are still being finished.
    finishing: Option<app::playback::FinishingPass>,
    /// The session as it was before a take was placed that the Edit window hasn't drawn yet.
    before_unshown_take: Option<std::sync::Arc<soundcraft_model::Session>>,
    pub ui: UiState,
    /// The selected section of the combined audio setup window. This is transient menu intent.
    playback_engine_section: PlaybackEngineSection,
    /// A menu selection to scroll to on the next frame, if the window is open.
    playback_engine_section_request: Option<PlaybackEngineSection>,
    /// The status text of the last invalid-parameter error from a document edit command, or about
    /// the session's plugins, or both, which a session replacement should clear. A later command
    /// error, an explicit status or a replacement resets it.
    document_command_status: Option<String>,
    /// The status text of the last Separate that left locked clips whole, so a later Separate that
    /// leaves none can take it back while it is still shown.
    separate_status: Option<String>,
    /// The status line at the last frame's [`Self::tell_plugin_trouble`], which puts what it says behind anything newer,
    /// and [`UiState::announcements`] then: a warning announced again in the same words is newer, too.
    status_seen: (String, u64),
    /// The status text of the last Copy to Send that skipped tracks: a later copy that skips none clears the line only
    /// while it still shows this, so an unrelated message stays.
    copy_to_send_status: Option<String>,
    /// What the last save said about plugin settings it couldn't read, taken off the status line by one that reads them.
    save_note: Option<String>,
    /// The last unread-settings notice from a stems export. A later successful
    /// export may clear it only if nothing else has been announced since.
    stems_note: Option<(u64, String)>,
    /// Unread plugin names held for the completion of a background Bounce Mix.
    bounce_settings_warning: Option<String>,
    pub audio_health_report: Option<Result<Value, String>>,
    pub services: Services,
    /// Set only by a desktop host after installing an OS menu bar.
    pub native_menu_bar: bool,
    /// Folder for crash-recovery autosaves (native apps set it).
    pub autosave_dir: Option<std::path::PathBuf>,
    /// Where the takes of a session never saved go without an autosave folder: made once per run, under the temporary folder.
    fallback_take_dir: Option<std::path::PathBuf>,
    /// Writes the open session's autosaves in the background, once there is something to write.
    autosaver: Option<soundcraft_engine::autosave::Autosaver>,
    /// The ids of the plugins that never came back from giving their settings, once they are looked up.
    unanswering: Option<std::collections::BTreeSet<String>>,
    /// Such plugins whose settings would have been read since that was last told, each by name and track.
    unasked: Vec<String>,
    /// Those that a save on the way out has kept this session open for, to say it.
    stayed_open_for: std::collections::BTreeSet<String>,
    /// What to say about them when the running bounce is done.
    bounce_unasked: Option<String>,
    /// The document revision last handed to the autosaver (0 once that autosave is stale).
    autosaved_rev: u64,
    late_copy: LateCopy,
    recovery_retention: RecoveryRetention,
    /// Unsaved work that earlier runs left in the autosave folder, offered for recovery.
    pub leftovers: Vec<soundcraft_engine::autosave::Leftover>,
    /// Plugins an earlier run was inside when it ended unexpectedly, still to be shown.
    pub plugin_crash_notices: Vec<soundcraft_dsp::plugin_activity::Note>,
    /// The session that was playing through installed plugins when an earlier run ended unexpectedly, until the person
    /// has chosen how to go on. Every installed plugin is kept switched off meanwhile.
    pub playback_crash: Option<String>,
    /// What was last put on record about playback: whether audio was live, the document revision and the count of
    /// plugins let go again (see `note_playback`).
    playback_noted: (bool, u64, u64),
    /// Files given at launch or dropped on the window, opened once those notices were seen: a session among them may load the same
    /// plugin and crash again. A session being opened or asked about goes first, and drops them if it opens.
    /// Each with the roots it was given with, as in `Opening::after`.
    pub open_after_crash_notice: Vec<(std::path::PathBuf, Option<std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>>)>,
    /// The document revision last autosaved after a caught panic.
    panic_rev: u64,
    /// Screen readers were told that autosave fails, and no autosave has worked since.
    autosave_failure_heard: bool,
    /// Folder for user plugin presets and the Track Presets folder (native apps set it).
    pub preset_dir: Option<std::path::PathBuf>,
    last_autosave: Option<std::time::Instant>,
    pub dialogs: dialogs::Dialogs,
    pub aaf_import: aaf_import::ImportState,
    pub(crate) updates_rt: updates_ui::Runtime,
    pub meters: HashMap<TrackId, MeterDisplay>,
    pub main_meter: MeterDisplay,
    /// The AFL/PFL listen bus's meter, with the same fall and peak hold as the others.
    pub(crate) listen_meter: MeterDisplay,
    /// The pointer press still going on closed the AFL/PFL level window: the click it ends (a
    /// Command-click on a Solo button) leaves the window closed rather than opening it again.
    pub(crate) listen_level_closed_by_press: bool,
    /// The solo mode the status line last said ([`SoundApp::follow_solo_mode`]), whether a switch
    /// into PFL just cleared the solos, and whether a session was just opened.
    pub(crate) solo_seen: Option<crate::panels::io_listen_paths::SoloSeen>,
    /// The announcement count when the solo mode was last said, and at the end of the last frame:
    /// its line joins only one said since, not its own.
    pub(crate) solo_said_at: u64,
    pub(crate) solo_frame_mark: u64,
    pub(crate) solos_cleared: bool,
    pub(crate) solo_after_open: bool,
    /// The AFL/PFL Path row of I/O Setup takes the keyboard focus the next time it is drawn.
    pub(crate) focus_afl_pfl_path: bool,
    /// A Command-press on a Solo button the AFL/PFL level window follows, where it opened, and
    /// whether its fader takes the keyboard focus next.
    pub(crate) level_press: Option<crate::panels::io_listen_paths::LevelPress>,
    pub(crate) listen_level_at: Option<egui::Pos2>,
    pub(crate) focus_listen_level: bool,
    /// Reused meter snapshot, taken from the player at an adaptive rate by `logic`: the highest
    /// peaks since the previous take. The only reader of the player's meters; windows read this.
    pub(crate) meter_snapshot: soundcraft_playback::MeterSnapshot,
    pub gesture: Option<Gesture>,
    /// The live state of a Zoom drag, read only while `gesture` is a [`Gesture::ZoomBox`].
    pub(crate) zoom_drag: ZoomDrag,
    /// Whether a fader gesture was last set in the separate Mix window's pass, not in the main window's. A touch that the
    /// system takes back there ends only a gesture of its own window.
    pub(crate) fader_gesture_in_mix: bool,
    /// Tracks whose static fader value should remain visible while stopped. Playback clears
    /// these so Read automation takes control again.
    pub(crate) stopped_volume_overrides: mix_window::StoppedLevels<TrackId>,
    /// Sends moved while stopped, by hand or along with a linked one: the next move of a linked send takes them on from
    /// the level they were left at, not from their curve. Cleared with `stopped_volume_overrides`.
    /// Keyed by track, slot and the slot's `Engine::send_generation`: a send that takes the slot is another send, and
    /// does not inherit the choice made for the one before it.
    pub(crate) stopped_send_overrides: mix_window::StoppedLevels<(TrackId, usize, u64)>,
    /// The group members the held fader's or send's moves carry along, each with the `Engine::send_generation` of the
    /// send moved (0 for a fader). Only these are held with it: a member that joins or comes back during the gesture, or
    /// a send that replaces one, waits for the next move, which takes it on from the level it plays. For a send, the held
    /// send itself is listed as well: with it removed or replaced, nobody is carried until the next move,
    /// or until Undo brings it back.
    pub(crate) carried: std::collections::HashMap<TrackId, u64>,
    pub edit_layout: edit_window::EditLayout,
    pub midi: midi_editor::MidiEditorState,
    pub ops: ops_windows::OpsState,
    pub extra: extra_windows::ExtraState,
    pub palette: palette::PaletteState,
    pub preferences: preferences::PreferencesState,
    /// The window to bring to the front next, while Mix has a window of its own.
    pub(crate) forward: Option<mix_window::Forward>,
    /// An Escape pressed in a native plugin window that the main window's dialog is to take: the next input of the
    /// main window gets it, as that window sees only its own keys.
    pub(crate) escape_for_main: bool,
    /// Whether a text field had the keyboard in the separate Mix window when it last drew. egui
    /// keeps keyboard focus per window, so the main window's `text_edit_focused` can't see it,
    /// and the macOS menu bar needs to. Counts only while Mix is in its own window.
    pub text_focused_in_other_window: bool,
    pub(crate) video_window: video_window::SeparateState,
    pub(crate) native_plugins: panels::plugin_native::NativeWindows,
    /// The first PRE value per changed send, to speak only its final state on the next focused draw.
    pending_send_pre_fader: HashMap<(TrackId, usize), bool>,
    /// The document a Move Song Start that lost changes left behind: its changes-lost warning on the status line tells
    /// the user Undo brings them back, which holds only while that move is still the next Undo.
    song_start_warning_doc: Option<std::sync::Arc<soundcraft_model::Session>>,
    /// Scroll Into View: the track each window brings to its top (Edit) or left (Mix) when it
    /// next draws, so a window not on screen catches up when it is shown. A window has a request only for a track
    /// it has a row or strip for, and a replaced session drops both.
    pub(crate) edit_scroll_into_view: Option<TrackId>,
    /// The marker a command just went to and brought into view, until its jump is made: a Stop before it may scroll
    /// the view back first.
    pub(crate) marker_shown: Option<soundcraft_time::Samples>,
    pub(crate) mix_scroll_into_view: Option<TrackId>,
    /// The strips the Mix window is narrowed to.
    pub(crate) mix_find: mix_window::MixFind,
    pub synthetic: Vec<egui::Event>,
    /// The one synthetic batch handed to egui and not yet applied by a settled UI pass. Hidden
    /// logic-only ticks neither apply nor drop it.
    synthetic_batch: Option<Vec<egui::Event>>,
    /// A scripted press was injected and its release has not been applied by a UI pass yet.
    synthetic_pointer_active: bool,
    synthetic_modifiers: Option<egui::Modifiers>,
    host_modifiers: egui::Modifiers,
    /// Cancel that press before the next egui input pass, without a release click/drop.
    cancel_synthetic_pointer: bool,
    held_press: app::HeldPress,
    /// `ui.key` requests waiting for the framework's injected input to run.
    injected_acks: VecDeque<control::InjectedAck>,
    /// A key/text batch crossed its deadline after [`Self::raw_input_hook`] had already appended it
    /// to the pass. Do not dispatch that stale copy through shortcuts or widgets.
    cancel_synthetic_keys: bool,
    /// A scroll/zoom batch crossed its deadline after [`Self::raw_input_hook`] appended it to the
    /// pass. Removing the event is not enough: egui has already folded it into
    /// `InputState.smooth_scroll_delta`/`zoom_delta` and its frame-to-frame wheel smoothing.
    /// [`Self::ui`] rebuilds the pass input from [`Self::input_before_scroll`].
    cancel_synthetic_scroll: bool,
    /// The input state and the host's own raw input from before the hook appended a scroll/zoom
    /// batch. Replaying that raw from here drops the batch's wheel/zoom contribution without
    /// losing real input.
    input_before_scroll: Option<(egui::InputState, egui::RawInput)>,
    /// The exact events (the batch plus the hover `PointerMoved`s added for it) [`Self::raw_input_hook`]
    /// appended to the retained raw input. A host such as eframe hands the hook-mutated input back on
    /// the next tick, so that copy is removed before the batch is appended again: one pending batch
    /// must never grow into two copies per hidden tick.
    injected_events: Vec<egui::Event>,
    /// Where [`Self::injected_events`] starts in that retained input, when that is known. Shortcut
    /// handling and batch acknowledgement use this position to identify the injected events by
    /// provenance instead of by their (host-collidable) key values.
    injected_at: usize,
    /// The host's physical `keys_down` after the key events in this frame's raw input, before the
    /// synthetic batch was appended. `ui` restores this after egui processed the scripted release,
    /// so a scripted press while the user holds the same key does not report the key as up.
    host_keys_down: Option<std::collections::HashSet<egui::Key>>,
    /// The pointer/keyboard state of the last known UI phase. A hidden logic-only tick must not act
    /// on the previous pass's stale input.
    pointer_down: bool,
    /// An Edit track's volume readout held a press at the end of the last pass. A release and a press in one pass then leave the
    /// undo step open for that readout, which commits the release position into it before ending it.
    edit_volume_press: bool,
    wants_keyboard: bool,
    /// Where a dropped audio file becomes a Convolution Reverb's response: its window, track and slot (last frame's rects).
    pub impulse_drop_targets: Vec<(egui::Rect, TrackId, usize)>,
    /// Where a dropped audio file loads into a track's sampler (last frame's rects).
    pub sample_drop_targets: Vec<(egui::Rect, TrackId)>,
    /// Where audio files dragged in from outside land in the Edit window, and the one hovering.
    pub(crate) file_drops: edit_window::file_drop::FileDrops,
    /// How far to the front each of `sample_drop_targets` and `impulse_drop_targets` is drawn, in
    /// their order: of targets that overlap, the one in front takes a drop.
    pub(crate) sample_drop_fronts: Vec<usize>,
    pub(crate) impulse_drop_fronts: Vec<usize>,
    /// Files dropped on the window, captured at the start of the UI pass before the font gate.
    pending_drops: Vec<(egui::DroppedFileHandle, Option<egui::Pos2>)>,
    /// Dropped files the side panels did not claim, for the native/browser shell to open or import.
    host_drops: Vec<egui::DroppedFileHandle>,
    sample_reads: Vec<sampler_window::SampleRead>,
    synthetic_grace: u32,
    control_rx: Option<Receiver<ControlRequest>>,
    /// Agents in the open window through the shared agent link ([`agents::Agents`]).
    #[cfg(not(target_arch = "wasm32"))]
    agents: Option<agents::Agents>,
    /// The folders of the agent whose queued input is still being applied: what that input runs is
    /// the agent's, and stays inside them ([`SoundApp::ui`]).
    agent_input_roots: Option<std::sync::Arc<soundcraft_engine::file_access::AutomationRoots>>,
    /// The agent's input has not been through a UI pass yet, so `agent_input_roots` stay. After that pass they stay
    /// only until the next frame has run a menu bar row the input picked (`menubar::take_fired`).
    agent_input_hold: bool,
    /// The frame whose UI pass last applied a scripted gesture. A menu bar row it picked runs at the start of the next
    /// frame, so `control::drain` starts no request in a later pass of this one.
    gesture_frame: Option<u64>,
    /// A control request (an agent's, or `--control`'s) is running: it may not change who lets
    /// agents in (`ui.agent_settings`).
    remote_request: bool,
    /// Gestures whose reply waits for their events to be applied by a UI pass, in request order.
    gesture_acks: VecDeque<control::GestureAck>,
    pending_shots: Vec<control::PendingShot>,
    /// Session identity for screenshot/request binding; changes when the open session is replaced.
    doc_epoch: u64,
    /// What the plugin windows' top rows keep between frames.
    pub(crate) plugin_header: panels::plugin_header::HeaderState,
    /// Hosted plugins' own editors inside a plugin window.
    pub(crate) plugin_docks: panels::plugin_dock::Docks,
    /// Fresh viewport geometry from the host's raw input, including hidden logic-only ticks.
    host_geometry: Option<control::CaptureGeometry>,
    /// Monotonic host clock for transport simulation and frame pacing (never the UI input time).
    last_tick: Option<web_time::Instant>,
    /// Test-only offset added to the monotonic clock.
    clock_offset: std::time::Duration,
    /// Test-only frozen clock. Once a test advances time, `clock_now` returns this instead of the
    /// wall clock, so frame pacing and transport assertions do not depend on how long the test
    /// host took to lay the frame out.
    test_clock: Option<web_time::Instant>,
    /// Monotonic seconds since the app started, accumulated from [`Self::last_tick`].
    uptime: f64,
    /// When the last settled UI pass (a rendered frame) ran. Frame statistics describe rendered
    /// frames, not layout passes or hidden logic ticks.
    last_rendered_tick: Option<web_time::Instant>,
    /// A plugin just picked or moved, opened once the audio engine has its instance (see
    /// [`DeferredOpen`]).
    pub(crate) pending_open: Option<DeferredOpen>,
    /// Plugins picked that a helper process tries first (`follow_tries`).
    pub(crate) waiting_picks: Vec<WaitingPick>,
    /// Whether a text field had the keyboard in the last pass.
    typing: bool,
    /// Tries ended whose picks haven't been carried out yet.
    picks_due: bool,
    /// How many tries had ended when `follow_tries` last looked.
    pub(crate) tries_ended: u64,
    /// The player gets the session again though it didn't change: a plugin it was missing can be made now.
    pub(crate) player_due: bool,
    /// How many of the player's plugins are loaded and how many there are to load, while some aren't yet.
    pub(crate) loading_plugins: Option<(usize, usize)>,
    /// Plugin editors a loaded preset closes, to open again.
    pub(crate) reopening: Vec<DeferredOpen>,
    /// Slots whose window was shown before the audio engine had their plugin's instance: the
    /// plugin's own editor opens once it does, if the window is still open.
    pub(crate) pending_editors: Vec<(TrackId, usize)>,
    /// The document epoch, and what the source held, when the current insert drag
    /// started: a drop after either changed (another session opened, an Undo
    /// mid-drag) moves nothing.
    pub(crate) drag_origin: Option<(u64, String)>,
    last_rev: u64,
    /// The auditions playback was last given (`Engine::auditions_rev`).
    last_audition_rev: u64,
    /// The auditions a plugin editor started while a button is down (their ids); they stop in the
    /// first frame with no button down, even if the editor is gone or the insert moved.
    pub(crate) held_auditions: Vec<u64>,
    /// The plugin windows open last frame, so one that closed stops its audition.
    shown_plugin_windows: Vec<(TrackId, usize)>,
    /// `Engine::state_generation_count` as of the last session handed to the player.
    last_gen_count: u64,
    /// The player was last given the session with this many crashed plugins switched on again.
    last_releases: u64,
    fonts_ready: bool,
    fonts_installed: bool,
    /// The interface language the fonts were installed for; a switch reorders the CJK fallbacks
    /// (Han before Hangul except under Korean), so the fonts are installed again.
    font_language: localization::Language,
    /// Whether the system fonts are loaded next to the bundled ones; set before the first frame.
    system_fonts: bool,
    /// The palette last applied to the context (light?, and the custom look's generation), so visuals are set only
    /// on a change.
    theme_applied: Option<(bool, u64)>,
    /// The custom look this app last put in force; see [`SoundApp::sync_look`].
    look_applied: look::CustomLook,
    /// The OS theme Follow System uses, as `before_input` read it, and the frame (`cumulative_frame_nr`) it is for. None
    /// when that hook ran in Dark or Light, which read no OS theme.
    frame_os_theme: Option<(u64, Option<egui::Theme>)>,
    /// Last panel host context, used to cancel renderer-owned gestures on explicit replacement.
    pub(crate) docking_context: Option<egui::Context>,
    /// The workspaces and panel specs the Edit and Mix docks show.
    pub(crate) docks: docking::LiveDocks,
    /// The framework dialogs (update check and prompt); they run once per pass after the app's own UI.
    pub framework_dialogs: craft_ui::dialog::DialogHost,
    /// Who SoundCraft is to the framework's components.
    pub(crate) framework_host: std::sync::Arc<craft_host::Host>,
    /// Transport simulation when there is no player (tests, offscreen renders).
    sim: Option<(Samples, Option<Samples>, Option<Range>)>,
    /// When Record last found nothing to record on, and why: the Record buttons show it for a moment.
    record_hint: Option<(f64, &'static str)>,
    /// When a lost device last cancelled Record Ready (uptime), and what was lost: the other side of
    /// the same device, lost a moment later, adds itself to that message instead of replacing it.
    /// Cleared when the transport starts or the devices reopen.
    record_ready_lost: Option<(f64, String)>,
    /// Wait for Note: the transport was waiting for a MIDI event last frame (the inputs that
    /// count are handed to the MIDI feed every frame while it waits).
    note_wait: bool,
    /// Wait for Note: while the pass that a MIDI event started is set up, when that event
    /// arrived (the clock of the MIDI feed). The pass begins from it and the playhead is placed
    /// by it.
    note_start: Option<i64>,
    /// The selection a Record that only armed the transport (Wait for Note) was asked with, when
    /// that is not the one played (a Return to Zero in its frame moved that), and the one played
    /// then ([`soundcraft_engine::playback_range`]). The pass records into it while that stays as
    /// it was.
    record_ready_asked: Option<(Range, Range)>,
    /// Wait for Note: a pass that a MIDI event started, whose audio takes wait to be placed
    /// until the audio engine says how far past the start point it started the playhead.
    /// Holds the delay measured here, for a pass stopped before that.
    note_lead: Option<i64>,
    pub quit_requested: bool,
    /// A take was still recording, or in its punch tail, when Quit was asked for: it stays in the
    /// autosave also when its tail ends, and the take is placed, before the window closes.
    take_at_quit: bool,
    /// The quit came over the control channel, where nobody is asked to save: unsaved work stays in its autosave.
    pub(crate) quit_keeps_work: bool,
    pub(crate) bounce_close_pending: bool,
    /// The held close was answered in Save Changes (Don't Save): it quits without asking again.
    pub(crate) bounce_close_decided: bool,
    /// Reset floating-window positions next frame (Window › Arrange).
    pub arrange_request: bool,
    /// Where playback started, was moved to or came round to: an automation pass writes nothing before it.
    write_start: Samples,
    /// Tracks whose automation was touched during this pass (Touch/Latch writing).
    touched: std::collections::HashSet<TrackId>,
    /// Set by a panel for each frame a gesture with no button held (a run of wheel turns) is
    /// live, so the next frame keeps it one undo step; taken every frame, so it lapses by itself.
    keep_merge: bool,
    /// The fader that the keyboard or assistive technology holds, until its keys rest.
    key_hold: Option<mix_window::KeyHold>,
    /// The fader or pan knob whose arrow keys made an undo step, and that step (the engine's `merge_step`).
    key_visit: Option<(egui::Id, u64)>,
    /// Destination touched in each send slot during this pass. Retargeting a send releases the latch.
    touched_sends: std::collections::HashMap<(TrackId, usize), soundcraft_model::Route>,
    /// Plugin parameters moved by hand, for the same passes.
    touched_params: app::ParamTouches,
    /// The pass's last point; `i64::MIN` after a stop or a jump, so the next point erases nothing it skipped.
    last_write_at: Samples,
    /// How the lanes an automation pass writes end: the curve each had before it was written.
    write_pass: WritePass,
    /// Plugins changed in their editors whose state the session hasn't taken yet (see `editor_states_due`).
    editor_states: Vec<(TrackId, usize)>,
    /// Plugins whose last change the session doesn't hold: their settings couldn't be read or stored. Leaving the
    /// session asks about them.
    unstored_plugins: Vec<(TrackId, usize)>,
    /// The states width changes stored in each plugin slot, oldest first, each with the one it replaced (see
    /// `update_player_session`).
    replaced_states: std::collections::BTreeMap<(TrackId, usize), Vec<(Vec<u8>, Option<Vec<u8>>)>>,
    /// Values linked plugin-control edits just gave other group members (see `LinkEchoes`).
    linked_echoes: app::LinkEchoes,
    /// The plugins whose values Undo or Redo just changed, one entry per plugin and step.
    history_moves: Vec<app::HistoryMove>,
    /// The turn of a plugin's knob that its newest undo step holds.
    plugin_turn: Option<app::PluginTurn>,
    /// The instrument last set in its own panel in SoundCraft, with the undo step that edit is in.
    instrument_panel_step: Option<(TrackId, u64)>,
    /// Source controls updated by the panel since the last editor poll.
    panel_corrections: std::collections::HashSet<(TrackId, usize, String)>,
    /// One editor poll per host raw-input iteration, including a hidden logic-only iteration.
    /// A discarded layout pass must not mistake its already-drained queue for a gesture end.
    editor_poll_due: bool,
    /// Plugins whose own window is open, compared for changes they don't report (see `watch_plugin_windows`).
    watched_plugins: std::collections::BTreeMap<(TrackId, usize), app::plugin_watch::Watched>,
    /// Reports drained by a detached export, still owed to the next ordinary editor poll.
    export_edits: Vec<export::PendingEdit>,
    /// Tests supply drained editor reports at the native polling boundary without an audio device.
    #[cfg(test)]
    editor_poll_fixture: Option<EditorPollFixture>,
    /// Tests read which plugin values were sent again.
    #[cfg(test)]
    resent_params: Vec<(TrackId, usize, &'static str)>,
    /// Tests stand in for the player's live instances: the state generation they were made for.
    #[cfg(test)]
    live_generation_fixture: Option<u64>,
    /// Tests read the session a player opened on a device (Apply, Reconnect) started with.
    #[cfg(test)]
    opened_player_session: Option<std::sync::Arc<soundcraft_model::Session>>,
    /// Instrument parameters changed in their editors that the session also holds (set by
    /// command): stored with the instrument's state (see `store_plugin_states`), or by
    /// `mix.insert_params` when a due capture returns no state. Each entry remembers the
    /// session value at queue time so a later command is not overwritten (see
    /// [`QueuedInstrumentParam`]).
    editor_instrument_params: Vec<QueuedInstrumentParam>,
    /// Tests stand in for an editor that shows host values: the corrections it was given.
    #[cfg(test)]
    editor_corrections: Option<Vec<(TrackId, usize, String, f32)>>,
    /// The plugin parameters given their own value back, for tests.
    #[cfg(test)]
    given_own: Vec<(TrackId, usize, &'static str)>,
    pub frame_ms: f32,
    last_frame: Option<f64>,
    /// Plugin scans started from the native menu bar that have not finished (#2632).
    menu_scans: crate::menus::dynamic::MenuScans,
    /// The Track Presets folder as the native menu bar last listed it, and when: the bar refreshes
    /// several times a second, so the folder is read again only after a short while
    /// (`track_presets::native_listing`).
    native_presets: Option<(std::path::PathBuf, web_time::Instant, Listed)>,
    last_meter_poll: f64,
    /// When a meter take last brought new audio blocks (uptime, seconds).
    last_meter_block: f64,
    /// Movies for the Video window and Video track (decoded in the background).
    pub video: video_track::VideoPool,
    /// The Bounce Mix in progress, rendered a slice per frame.
    pub bounce: Option<soundcraft_engine::io::Bounce>,
    #[cfg(not(target_arch = "wasm32"))]
    track_bounce: Option<track_bounce::Running>,
    /// The Freeze in progress, rendered a slice per frame, and what it was asked for.
    pub(crate) freeze: Option<(soundcraft_engine::freeze::FreezeJob, serde_json::Value)>,
    /// That Freeze is rendered and being stored: the only `track.freeze` that may run beside it.
    pub(crate) freeze_storing: bool,
    /// What to say when that Freeze is done about plugins that weren't asked for their settings.
    pub(crate) freeze_unasked: Option<String>,
    /// The stems bounce that [`Self::bounce`] renders one stem of.
    pub(crate) stems: Option<bounce::StemsExport>,
    /// Audio files importing in the background (issue #597).
    pub imports: import::Imports,
    #[cfg(not(target_arch = "wasm32"))]
    clip_export: clip_export::ClipExportState,
    /// The command rendering audio in the background.
    pub work: work::Works,
    /// The session being read in the background, to open next.
    pub opening: opening::Opening,
    #[cfg(any(unix, windows))]
    pub media: media_catalog::MediaCatalog,
    /// Test-only: owns the process-wide palette lock while this app exists, so frames painted
    /// and colour assertions in one test can never straddle another test's palette change.
    #[cfg(test)]
    _palette_lock: theme::TestPaletteGuard,
    #[cfg(test)]
    captured_states_for_test: Option<soundcraft_playback::PluginStates>,
    #[cfg(test)]
    captured_generation_for_test: Option<(TrackId, usize, u64)>,
    /// Test-only count of synthetic batches acknowledged by a pass that received their events.
    #[cfg(test)]
    synthetic_applied_batches: u32,
    /// The playback speed when the last take was finished (tests only, with a player).
    #[cfg(test)]
    take_finished_at_speed: Option<f32>,
}

#[cfg(test)]
type EditorPollFixture =
    Box<dyn FnMut(&mut Vec<(TrackId, usize)>) -> (Vec<soundcraft_playback::EditorEdit>, soundcraft_playback::PluginStates, Vec<TrackId>)>;

#[cfg(test)]
mod tests;
