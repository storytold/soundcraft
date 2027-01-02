//! SoundCraft settings: working settings with optional disabled placeholders.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::skin::Look;
use crate::theme::{ThemeMode, Tokens};
use egui::{Key, Modifiers, RichText, Stroke, vec2};
use serde_json::json;

/// Preferences window positions at or beyond this distance from the origin are ignored: egui's arithmetic on them
/// can turn NaN and leave a window nobody can see or close.
pub const MAX_WINDOW_POSITION: f32 = 1.0e6;

const PREFERENCES_WINDOW_HEIGHT: f32 = 945.0;
/// The content width of Preferences: every tab shows in English.
const PREFERENCES_TABS_WIDTH: f32 = 780.0;
const PREFERENCES_WINDOW_WIDTH: f32 = PREFERENCES_TABS_WIDTH + 12.0;
/// The footer bar under the page: Show unavailable settings, Cancel and OK.
const PREFERENCES_FOOTER_HEIGHT: f32 = 24.0 + 2.0 * BAR_MARGIN as f32;
/// The dark ground showing between the search bar, the page and the footer bar.
const GROUND_GAP: f32 = 5.0;
/// Space inside the search and footer bars, and around the section cards on a page.
const BAR_MARGIN: i8 = 6;
/// Space inside a section card, beside and under its settings.
const CARD_MARGIN: f32 = 12.0;
const CARD_RADIUS: u8 = 4;
/// The text in the window: a little smaller than the app's, so that most labels keep to one line.
const TEXT_SIZE: f32 = 11.5;
/// The part of a card's width the right-aligned labels take; fields start at the same place under each other.
const LABEL_SHARE: f32 = 0.48;
const PREFERENCES_SCREEN_MARGIN: f32 = 24.0;
const PREFERENCES_MIN_HEIGHT: f32 = 320.0;
/// Minimum width and extra horizontal padding for disabled placeholder value fields.
const UNAVAILABLE_VALUE_MIN_WIDTH: f32 = 96.0;
const UNAVAILABLE_VALUE_EXTRA_WIDTH: f32 = 4.0;

/// One of the pages exposed by the Preferences window, in shortcut order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreferencesPage {
    #[default]
    Display,
    Operation,
    Editing,
    Mixing,
    Metering,
    Processing,
    Midi,
    Collaboration,
    Synchronization,
    /// AI Agents: the shared Agents page of the Craft apps, listed after the reference pages while
    /// this window takes agents. With the suite's `AI-MCP` flag the ArtCraft Launcher's switch
    /// decides; without it the page's *Let AI agents use this window* lets agents in. Not in [`Self::ALL`]: it has
    /// no page shortcut.
    Agents,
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
    pub const ALL: [Self; 9] = [
        Self::Display,
        Self::Operation,
        Self::Editing,
        Self::Mixing,
        Self::Metering,
        Self::Processing,
        Self::Midi,
        Self::Collaboration,
        Self::Synchronization,
    ];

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
            Self::Collaboration => "Collaboration",
            Self::Synchronization => "Synchronization",
            Self::Agents => "AI Agents",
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
            Self::Collaboration => COLLABORATION,
            Self::Synchronization => SYNCHRONIZATION,
            // Drawn whole by the shared Agents page (`agents_page`).
            Self::Agents => &[],
        }
    }

    fn visible(self, show_unavailable: bool, agents_shown: bool) -> bool {
        match self {
            Self::Agents => agents_shown,
            // The working Media Catalog settings are drawn there, outside `sections`.
            #[cfg(any(unix, windows))]
            Self::Operation => true,
            _ => self.sections().iter().any(|section| section.visible(show_unavailable)),
        }
    }
}

/// Values edited in the window before the user applies or cancels them.
/// The Sample Rate Conversion Quality stored as `id` (the default for an unknown one).
pub fn src_quality(id: &str) -> soundcraft_dsp::offline::SrcQuality {
    soundcraft_dsp::offline::SrcQuality::parse(id).unwrap_or_default()
}

/// The name Preferences gives a Sample Rate Conversion Quality.
const fn src_quality_label(q: soundcraft_dsp::offline::SrcQuality) -> &'static str {
    use soundcraft_dsp::offline::SrcQuality;
    match q {
        SrcQuality::Low => "Low (Fastest)",
        SrcQuality::Medium => "Medium",
        SrcQuality::Good => "Good",
        SrcQuality::Better => "Better",
        SrcQuality::Best => "Best (Slowest)",
    }
}

#[derive(Debug, Clone, Copy)]
struct PreferencesDraft {
    theme: ThemeMode,
    plugin_skin: Look,
    reduce_visual_effects: ReduceVisualEffects,
    undo_levels: usize,
    midi_note_compensation: bool,
    sends_default: SendsDefault,
    src_quality: soundcraft_dsp::offline::SrcQuality,
    loop_record_new_playlists: bool,
    /// The open session's global MIDI playback offset, in samples.
    midi_offset: i64,
    theme_edited: bool,
    plugin_skin_edited: bool,
    reduce_visual_effects_edited: bool,
    undo_levels_edited: bool,
    midi_note_compensation_edited: bool,
    sends_default_edited: bool,
    src_quality_edited: bool,
    loop_record_new_playlists_edited: bool,
    midi_offset_edited: bool,
}

impl PreferencesDraft {
    /// Starts a clean draft from the current live, per-machine settings.
    fn from_live(app: &SoundApp) -> Self {
        Self {
            theme: app.ui.theme,
            plugin_skin: app.ui.plugin_skins.preferred(),
            reduce_visual_effects: app.ui.reduce_visual_effects,
            undo_levels: app.ui.undo_levels,
            midi_note_compensation: app.ui.midi_sync.compensation.notes,
            sends_default: app.ui.sends_default,
            src_quality: src_quality(&app.ui.src_quality),
            loop_record_new_playlists: app.ui.loop_record_new_playlists,
            midi_offset: global_midi_offset(app),
            theme_edited: false,
            plugin_skin_edited: false,
            reduce_visual_effects_edited: false,
            undo_levels_edited: false,
            midi_note_compensation_edited: false,
            sends_default_edited: false,
            src_quality_edited: false,
            loop_record_new_playlists_edited: false,
            midi_offset_edited: false,
        }
    }

    /// Pulls in scripted setting changes while retaining fields edited in this window.
    fn sync_unedited_from_live(&mut self, app: &SoundApp) {
        if !self.theme_edited {
            self.theme = app.ui.theme;
        }
        if !self.plugin_skin_edited {
            self.plugin_skin = app.ui.plugin_skins.preferred();
        }
        if !self.reduce_visual_effects_edited {
            self.reduce_visual_effects = app.ui.reduce_visual_effects;
        }
        if !self.undo_levels_edited {
            self.undo_levels = app.ui.undo_levels;
        }
        if !self.midi_note_compensation_edited {
            self.midi_note_compensation = app.ui.midi_sync.compensation.notes;
        }
        if !self.sends_default_edited {
            self.sends_default = app.ui.sends_default;
        }
        if !self.src_quality_edited {
            self.src_quality = src_quality(&app.ui.src_quality);
        }
        if !self.loop_record_new_playlists_edited {
            self.loop_record_new_playlists = app.ui.loop_record_new_playlists;
        }
        if !self.midi_offset_edited {
            self.midi_offset = global_midi_offset(app);
        }
    }

    /// Remembers which values the user changed during the current UI frame.
    fn remember_user_edits(&mut self, before: Self) {
        self.theme_edited |= self.theme != before.theme;
        self.reduce_visual_effects_edited |= self.reduce_visual_effects != before.reduce_visual_effects;
        self.undo_levels_edited |= self.undo_levels != before.undo_levels;
        self.midi_note_compensation_edited |= self.midi_note_compensation != before.midi_note_compensation;
        self.sends_default_edited |= self.sends_default != before.sends_default;
        self.src_quality_edited |= self.src_quality != before.src_quality;
        self.loop_record_new_playlists_edited |= self.loop_record_new_playlists != before.loop_record_new_playlists;
        self.midi_offset_edited |= self.midi_offset != before.midi_offset;
    }
}

/// The open session's global MIDI playback offset, in samples (saved with the session, next to
/// the MIDI Track Offsets it adds to).
fn global_midi_offset(app: &SoundApp) -> i64 {
    app.engine.session().edit.value(soundcraft_mix::GLOBAL_MIDI_OFFSET, 0.0) as i64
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

/// A declarative preference control, including disabled placeholders without a backend yet.
#[derive(Clone, Copy)]
enum Control {
    Check(&'static str),
    Choice(&'static str, &'static str),
    ChoiceOptions(&'static str, &'static str, &'static [&'static str]),
    Value(&'static str, &'static str),
    Button(&'static str),
    Radios(&'static str, &'static [&'static str]),
    Theme,
    PluginSkin,
    ReduceVisualEffects,
    UndoLevels,
    SendsDefault,
    SrcQuality,
    LoopRecordNewPlaylists,
    GlobalMidiOffset,
    MidiNoteCompensation,
}

impl Control {
    /// Returns the user-facing name used by the control and search index.
    const fn label(self) -> &'static str {
        match self {
            Self::Check(label)
            | Self::Button(label)
            | Self::Choice(label, _)
            | Self::ChoiceOptions(label, _, _)
            | Self::Value(label, _)
            | Self::Radios(label, _) => label,
            Self::Theme => "UI Theme",
            Self::PluginSkin => "Plugin Skin",
            Self::ReduceVisualEffects => "Reduce Visual Effects",
            Self::UndoLevels => "Levels of Undo",
            Self::SendsDefault => "Sends Default to",
            Self::SrcQuality => "Sample Rate Conversion Quality",
            Self::LoopRecordNewPlaylists => "Create New Playlists when Loop Recording",
            Self::GlobalMidiOffset => "Global MIDI Playback Offset",
            Self::MidiNoteCompensation => "MIDI Notes and Controllers",
        }
    }

    /// Only settings with working behaviour have a description.
    const fn description(self) -> Option<&'static str> {
        match self {
            Self::Theme => Some("Choose the app's light or dark appearance, or follow the system setting."),
            Self::PluginSkin => Some("Choose how the windows of built-in plugins with a Skin menu look, unless that menu picks another."),
            Self::ReduceVisualEffects => Some("Reduce optional animation and decoration during playback or all the time."),
            Self::UndoLevels => Some("Set how many recent edits can be undone."),
            Self::SendsDefault => Some("Choose the starting level for new sends in the Mix window."),
            Self::SrcQuality => Some(
                "How audio imported or recorded at another sample rate is converted to the session's: higher keeps more of the top of the band and lets less alias through, and takes longer.",
            ),
            Self::LoopRecordNewPlaylists => Some("Loop Record also copies each take but the last to a new playlist of its track."),
            Self::GlobalMidiOffset => Some(
                "Every MIDI and instrument track plays this many samples later (earlier when negative), on top of its own MIDI Track Offset. Saved with the session; live MIDI input is not delayed.",
            ),
            Self::MidiNoteCompensation => Some(
                "Delay what the clips of MIDI and instrument tracks play to external MIDI outputs by the audio output latency and the mixer's plug-in delay, so it sounds with the audio. MIDI Thru is never delayed.",
            ),
            _ => None,
        }
    }

    const fn visible(self, show_unavailable: bool) -> bool {
        show_unavailable || self.description().is_some()
    }

    /// Builds the searchable text from a control's label, value and available choices.
    fn search_text(self) -> String {
        let both = bilingual;
        let mut text = match self {
            Self::Choice(label, value) | Self::Value(label, value) => format!("{} {}", both(label), both(value)),
            Self::ChoiceOptions(label, value, values) => {
                format!("{} {} {}", both(label), both(value), values.iter().map(|value| both(value)).collect::<Vec<_>>().join(" "))
            }
            Self::Radios(label, values) => format!("{} {}", both(label), values.iter().map(|value| both(value)).collect::<Vec<_>>().join(" ")),
            Self::PluginSkin => {
                let looks = Look::ALL.map(|look| both(look.label())).join(" ");
                format!("{} {looks}", both(self.label()))
            }
            Self::ReduceVisualEffects => {
                let modes = ReduceVisualEffects::ALL.map(|mode| both(mode.label())).join(" ");
                format!("{} {modes}", both(self.label()))
            }
            Self::SendsDefault => {
                let levels = SendsDefault::ALL.map(|level| both(level.label())).join(" ");
                format!("{} {levels}", both(self.label()))
            }
            Self::SrcQuality => {
                let choices = soundcraft_dsp::offline::SrcQuality::ALL.map(|q| both(src_quality_label(q))).join(" ");
                format!("{} {choices}", both(self.label()))
            }
            _ => both(self.label()),
        };
        if let Some(description) = self.description() {
            text.push(' ');
            text.push_str(&both(description));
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

impl Section {
    fn visible(&self, show_unavailable: bool) -> bool {
        self.controls.iter().any(|control| control.visible(show_unavailable))
    }
}

const DISPLAY: &[Section] = &[
    Section {
        title: "Basics",
        controls: &[
            Control::Check("Track Position Numbers Stay with Hidden Tracks"),
            Control::Check("Function Tool Tips"),
            Control::Check("Detailed Tool Tips"),
            Control::Value("Edit Window Default Length", "00:00:00:00"),
            Control::Choice("Organize Plugin Menus By", "Category & Manufacturer"),
            Control::Choice("Organize Track I/O Menus By", "Type"),
            Control::Check("Auto-Switch Input Language"),
            Control::Choice("Language", "English"),
            Control::Check("Default Automatic Naming to English"),
            Control::Theme,
            Control::PluginSkin,
            Control::ReduceVisualEffects,
        ],
    },
    Section {
        title: "General Color",
        controls: &[
            Control::Check("MIDI Note Color Shows Velocity"),
            Control::Choice("Default Track Color Coding", "Track Type"),
            Control::Choice("Default Clip Color Coding", "Track Color"),
        ],
    },
    Section {
        title: "Warnings & Dialogs",
        controls: &[
            Control::Button("Reset “Don’t Show This Again” Settings"),
            Control::Check("Show Dashboard Window at Startup"),
            Control::Check("Show Dashboard After Closing a Session"),
        ],
    },
    Section {
        title: "Marker Colors",
        controls: &[
            Control::Check("Randomize Marker Color Upon Creation"),
            Control::Check("Show Marker Lane Colors in Timeline Rulers"),
            Control::Check("Show Marker Lane Colors in Tracks"),
        ],
    },
    Section {
        title: "Pinned Tracks",
        controls: &[
            Control::Check("Auto-Adjust Pinned Area for Tracks"),
            Control::Check("Adjusting Pinned Area Resizes Tracks"),
            Control::Choice("Original Track Height While Pinned", "Small"),
        ],
    },
];

const OPERATION: &[Section] = &[
    Section {
        title: "Transport",
        controls: &[
            Control::Check("Timeline Insertion and Play Start Follow Playback"),
            Control::Check("Edit Insertion Follows Scrub and Shuttle"),
            Control::Check("Audio During Fast Forward and Rewind"),
            Control::Check("Latch Fast Forward and Rewind"),
            Control::Check("Play Start Follows Timeline Selection"),
            Control::Check("Dynamic Transport Follows Selection During Playback"),
            Control::Check("Reserve Voices for Preview in Context"),
            Control::Value("Custom Shuttle Lock Speed", "800 %"),
            Control::Value("Custom Fast Forward/Rewind Speed", "300 %"),
            Control::Value("Back/Forward Amount", "2|0|000"),
            Control::Choice("Back/Forward Time Scale", "Bars|Beats"),
            Control::Radios("Numeric Keypad", &["Classic", "Transport", "Shuttle"]),
            Control::Check("Use Separate Play and Stop Keys"),
        ],
    },
    Section {
        title: "Record",
        controls: &[
            Control::Choice("Record Enable Buttons", "Latch Audio Tracks"),
            Control::Check("Enable Automation in Record"),
            Control::Check("Link Record and Play Faders"),
            Control::Check("Audio Track Record Lock"),
            Control::Check("Transport Record Lock"),
            Control::Check("Disable Input Monitoring when Disarming a Stopped Track"),
            Control::Check("Mute Record-Armed Tracks While Stopped"),
            Control::Check("Enable DSP Mode for Record-Armed or Input-Monitored Tracks"),
            Control::Check("Disable DSP Mode when Disabling Record and Input"),
            Control::Check("Console-Style Input Monitoring Indicators"),
            Control::LoopRecordNewPlaylists,
            Control::Radios("Online Recording Starts", &["At Timecode Lock", "At Insertion or Selection"]),
            Control::Value("Destructive Punch File Length", "25 minutes"),
        ],
    },
    Section {
        title: "Auto Backup",
        controls: &[
            Control::Check("Enable Session File Auto Backup"),
            Control::Value("Keep Most Recent Session Backups", "10"),
            Control::Value("Backup Every", "5 minutes"),
        ],
    },
    Section {
        title: "Miscellaneous",
        controls: &[
            Control::Check("Mouse Wheel Scrolling Snaps to Track"),
            Control::Value("Clip Auto Fade In/Out Length", "0 ms"),
            Control::Value("Local Waveform Cache Versions", "0"),
        ],
    },
    Section {
        title: "User Media and Settings Location",
        controls: &[
            Control::Button("Change Documentation and Settings Location"),
            Control::Button("Change Project Media Cache Location"),
            Control::Button("Change Sound Libraries Location"),
            Control::Check("Show Sound Libraries in Workspace Locations"),
        ],
    },
    Section {
        title: "Video",
        controls: &[
            Control::Check("Enable GPU Processing"),
            Control::Check("Prevent Tearing"),
            Control::Choice("Play Start Latency", "1 — Shortest"),
            Control::Choice("Slewing", "Disabled While Looping"),
        ],
    },
    Section {
        title: "Data Collection and Personalization",
        controls: &[Control::Check("Anonymous Usage Data"), Control::Check("Personalize the Experience")],
    },
    Section {
        title: "Logging",
        controls: &[Control::Button("Save Logs"), Control::Button("Reset Logging"), Control::Check("Advanced Video Logging")],
    },
];

const EDITING: &[Section] = &[
    Section {
        title: "Clips",
        controls: &[
            Control::Check("Clip List Selection Follows Edit Selection"),
            Control::Check("Edit Selection Follows Clip List Selection"),
            Control::Check("Auto-Name Separated Clips"),
            Control::Check("Separate Clip Operates on All Related Takes"),
            Control::Check("Send Fully Overlapped Clips to a Playlist While Editing"),
            Control::Check("Send Fully Overlapped Clips to a Playlist While Recording"),
            Control::Check("Tab Respects Breakpoints in Automation Lanes"),
            Control::Check("Double-Click Selects Automation Breakpoints"),
            Control::Value("Clip Gain Nudge Value", "0.5 dB"),
            Control::Choice("Number Keys 1–5 Control", "Zoom Presets"),
            Control::Choice("Double-Clicking an Audio Clip Opens", "Name Dialog"),
        ],
    },
    Section {
        title: "Fades",
        controls: &[
            Control::Value("Fades Dialog Preview Pre-Roll", "3000 ms"),
            Control::Value("Fades Dialog Preview Post-Roll", "3000 ms"),
            Control::Value("Punch Recording Crossfade Length", "0 ms"),
            Control::Check("Preserve Fades when Editing"),
            Control::Check("Auto Accept Adjust Bounds"),
            Control::Choice("Smart Tool Fade Adjustment", "Always On"),
            Control::Button("Default Fade In"),
            Control::Button("Default Fade Out"),
            Control::Button("Default Crossfade"),
            Control::Button("Default Sliced-Loop Fade"),
        ],
    },
    Section {
        title: "Tracks",
        controls: &[
            Control::Check("New Tracks Default to Tick Timebase"),
            Control::Check("Suppress Name Dialog when Creating New Playlists"),
            Control::Check("Show Target Playlists after Sending a Clip Selection"),
            Control::Choice("Add New Playlists", "At Bottom"),
        ],
    },
    Section {
        title: "Zoom Toggle",
        controls: &[
            Control::Choice("Vertical MIDI Zoom", "Selection"),
            Control::Choice("Horizontal Zoom", "Selection"),
            Control::Check("Remove Range Selection after Zooming In"),
            Control::Choice("Track Height", "Fit to Window"),
            Control::Choice("Track View", "No Change"),
            Control::Check("Separate Grid Settings when Zoomed In"),
            Control::Check("Zoom Toggle Follows Edit Selection"),
        ],
    },
    Section {
        title: "Memory Locations",
        controls: &[
            Control::Check("Auto-Name Memory Locations when Playing"),
            Control::Check("Recall Memory Location at Original Track"),
            Control::Check("Marker Target Follows First Selected Track"),
        ],
    },
    Section { title: "Undo", controls: &[Control::UndoLevels] },
];

const MIXING: &[Section] = &[
    Section {
        title: "Setup",
        controls: &[
            Control::SendsDefault,
            Control::Check("Send Pans Default to Follow Main Pan"),
            Control::Check("Use Absolute Pan Linking"),
            Control::Check("Allow Sends to Persist During Low-Latency Monitoring"),
            Control::Choice("Default EQ", "None"),
            Control::Choice("Default EQ Insert Slot", "None"),
            Control::Choice("Default Dynamics", "None"),
            Control::Choice("Default Dynamics Insert Slot", "None"),
            Control::Check("Auto Insert Default Plugins from Control Surfaces"),
        ],
    },
    Section {
        title: "Controllers",
        controls: &[
            Control::Check("Edit Window Follows Banking"),
            Control::Check("Edit Window Follows Selection"),
            Control::Check("Mix Window Follows Banking"),
            Control::Check("Mix Window Follows Selection"),
            Control::Check("Scroll to Track Banks Controllers"),
            Control::Check("Always Fill Channel Strips when Banking"),
            Control::Check("Always Show Assignable Knob Highlight"),
            Control::Value("Touch Timeout", "1000 ms"),
            Control::Choice("EQ and Dynamics Cycling Starts at Insert", "None"),
        ],
    },
    Section {
        title: "Automation",
        controls: &[
            Control::Check("Smooth and Thin Data after Pass"),
            Control::Choice("Degree of Thinning", "Some"),
            Control::Check("Plugin Controls Default to Auto-Enabled"),
            Control::Check("Suppress Automation Write-To Warnings"),
            Control::Check("Latch Switch Controls in Touch Mode"),
            Control::Check("Allow Latch Prime in Stop"),
            Control::Check("Coalesce when Removing Members from a VCA Group"),
            Control::Check("Standard VCA Logic for Group Attributes"),
            Control::Check("Include Sends in Trim Mode"),
            Control::Check("Include Control Changes in Undo Queue"),
            Control::Check("Link Object and Audio Recording"),
            Control::Radios("After Write Pass, Switch To", &["Touch", "Latch", "No Change"]),
            Control::Radios("Coalesce Trim Automation", &["After Every Pass", "On Exiting Trim Mode", "Manually"]),
            Control::Value("Steep Breakpoint Smoothing Time", "0 ms"),
            Control::Value("Automation Match Time", "250 ms"),
            Control::Value("Automation Glide Time", "1000 ms"),
        ],
    },
    Section {
        title: "Delay Compensation",
        controls: &[Control::Choice("Time Mode", "Samples"), Control::Check("Compensate Side Chains"), Control::Check("Compensate Hardware Inputs")],
    },
    Section {
        title: "Routing Coefficients",
        controls: &[
            Control::Choice("New Session Fold Down", "Modern"),
            Control::Choice("New Session 5.x to 7.x/9.x", "Direct to Rear Surrounds"),
            Control::Choice("New Session 7.x/9.x to 5.x", "Downmix to Surrounds"),
            Control::Value("New Session Surround to Stereo", "−3.0 dB"),
            Control::Check("New Session Includes LFE in Fold Down"),
            Control::Choice("Current Session Fold Down", "Modern"),
            Control::Choice("Current Session 5.x to 7.x/9.x", "Direct to Rear Surrounds"),
            Control::Choice("Current Session 7.x/9.x to 5.x", "Downmix to Surrounds"),
            Control::Value("Current Session Surround to Stereo", "−3.0 dB"),
            Control::Check("Current Session Includes LFE in Fold Down"),
        ],
    },
];

const METER_TYPES: &[&str] = &[
    "Sample Peak",
    "Classic",
    "Linear",
    "Linear Extended",
    "RMS",
    "VU",
    "Digital VU",
    "PPM Digital",
    "PPM BBC",
    "PPM Nordic",
    "PPM EBU",
    "PPM DIN",
    "K-12",
    "K-14",
    "K-20",
    "Live Peak",
    "Live RMS",
];

const METERING: &[Section] = &[
    Section {
        title: "Track and Master Meter Types",
        controls: &[
            Control::Check("Track and Master Meter Types Linked"),
            Control::ChoiceOptions("Track Meters", "Digital VU", METER_TYPES),
            Control::ChoiceOptions("Master Meters", "Linear", METER_TYPES),
        ],
    },
    Section {
        title: "Advanced Meter Type Settings",
        controls: &[
            Control::Choice("Meter Type", "Digital VU"),
            Control::Value("Decay", "100 dB in 1.00 s"),
            Control::Value("0 dB Reference", "0 dBFS"),
            Control::Value("Integration Time", "— ms"),
            Control::Value("Color Break High", "−6 dB"),
            Control::Value("Color Break Low", "−20 dB"),
            Control::Button("Reset Advanced Meter Settings"),
        ],
    },
    Section {
        title: "Peak / Clip",
        controls: &[
            Control::Radios("Peak Hold", &["3 Seconds", "Infinite", "None"]),
            Control::Radios("Clip Indication", &["3 Seconds", "Infinite", "None"]),
            Control::Value("Calibration Reference Level", "−18 dB"),
        ],
    },
    Section {
        title: "Display",
        controls: &[
            Control::Check("Show Send Assignment Level Meter"),
            Control::Check("Show Insert Assignment Gain Reduction Meter"),
            Control::Check("Show Track Gain Reduction Meter"),
            Control::Radios(
                "Gain Reduction Meter Type",
                &["Compressor/Limiter Only", "Expander/Gate Only", "Priority Compressor/Limiter", "Priority Expander/Gate", "All — Summed"],
            ),
        ],
    },
];

const PROCESSING: &[Section] = &[
    Section {
        title: "Offline Processing",
        controls: &[Control::Radios("Default Handle Length", &["Whole File", "Length"]), Control::Value("Handle Length", "2.00 seconds")],
    },
    Section {
        title: "Time Compression / Expansion",
        controls: &[Control::Choice("Processor", "Time Stretch"), Control::Choice("Default Settings", "Factory Default")],
    },
    Section {
        title: "Import",
        controls: &[
            Control::Check("Convert Imported WAV Files to Broadcast Wave"),
            Control::Check("Automatically Copy Files on Import"),
            Control::Check("Convert Copied Files to Session Format"),
            Control::Check("Do Not Convert Sample Rate on Import"),
            Control::Check("Import Sliced Loops as Clip Groups"),
            Control::Check("Automatically Create Fades"),
            Control::Radios("Desktop Drag-and-Drop Conforms to Session Tempo", &["No Files", "Tagged Loop Files Only", "All Files"]),
            Control::SrcQuality,
        ],
    },
    Section {
        title: "Elastic Audio",
        controls: &[
            Control::Choice("Default Plugin", "Polyphonic"),
            Control::Value("Default Input Gain", "0.0 dB"),
            Control::Check("Enable Elastic Audio on New Tracks"),
        ],
    },
    Section { title: "Commit", controls: &[Control::Radios("Rendered File Bit Depth", &["Always Use 32-bit", "Follow Session Settings"])] },
    Section {
        title: "DSP Management",
        controls: &[Control::Check("Open Unresourced DSP Plugins as Native"), Control::Check("Enable Analog Console Processing in New Sessions")],
    },
    Section { title: "ARA", controls: &[Control::Check("Automatic Analysis on Tick-Based Tracks")] },
    Section {
        title: "Miscellaneous",
        controls: &[
            Control::Choice("Parallel Task Optimization", "High"),
            Control::Check("Display Waveforms in Low Resolution While Loading"),
            Control::Check("Noise Burst Peak Protection"),
        ],
    },
];

const MIDI: &[Section] = &[
    Section {
        title: "Basics",
        controls: &[
            Control::Check("Remove Range Selection after Opening a MIDI or Score Editor"),
            Control::Check("Use MIDI to Tap Tempo"),
            Control::Check("Display Events as Modified by Real-Time Properties"),
            Control::Check("Use F11 for Wait for Note"),
            Control::Check("Automatically Create Click Track in New Sessions"),
            Control::Check("MIDI Input Monitoring Follows Selected Track"),
            Control::Value("Pencil Resolution for Controller Data", "30 ms"),
            Control::GlobalMidiOffset,
            Control::Choice("Double-Clicking a MIDI Clip Opens", "Docked MIDI Editor"),
            Control::Choice("MIDI Merge Release Mode", "Latch Until Next Event"),
        ],
    },
    Section { title: "Note Display", controls: &[Control::Radios("Middle C", &["C3", "C4", "MIDI Note 60"])] },
    Section {
        title: "Delay Compensation for External Devices",
        controls: &[Control::Check("MIDI Beat Clock"), Control::Check("MIDI Timecode"), Control::MidiNoteCompensation],
    },
    Section { title: "MIDI / Score Editor Display", controls: &[Control::Value("Additional Empty Bars in the Score Editor", "8")] },
];

const COLLABORATION: &[Section] = &[
    Section {
        title: "Track Collaboration",
        controls: &[
            Control::Check("New Tracks Are Shared"),
            Control::Check("First Invite Shares All Tracks"),
            Control::Check("Joining a Project Downloads All Shared Tracks"),
            Control::Check("Enable Track Notes Dialog"),
            Control::Check("Automatically Download New Shared Tracks"),
        ],
    },
    Section {
        title: "Cloud Storage Services",
        controls: &[
            Control::Check("Prevent Others from Overwriting an Open Session"),
            Control::Choice("Lock File Extension", ".lock"),
            Control::Check("Keep Unused Folders on Session Close"),
        ],
    },
];

const SYNCHRONIZATION: &[Section] = &[
    Section {
        title: "Machine Control",
        controls: &[
            Control::Check("Machine Chases Memory Location"),
            Control::Check("Machine Follows Edit Insertion and Scrub"),
            Control::Choice("Controlled Device Type", "Non-Linear Device"),
            Control::Check("Machine Cues Intelligently"),
            Control::Check("Stop at Shuttle Speed Zero"),
            Control::Check("Non-Linear Transport Error Suppression"),
        ],
    },
    Section {
        title: "Remote Mode",
        controls: &[
            Control::Check("Ignore Track Arming"),
            Control::Check("Set Servo Lock at Play"),
            Control::Check("Allow External Track-Arm Commands in Local Mode"),
            Control::Check("Allow External Transport Commands in Local Mode"),
            Control::Value("Punch In Frame Offset", "0 frames"),
            Control::Value("Punch Out Frame Offset", "0 frames"),
            Control::Value("Delay after Play Command", "0 frames"),
        ],
    },
    Section {
        title: "Synchronization",
        controls: &[
            Control::Value("Minimum Sync Delay", "30 frames"),
            Control::Value("Delay before Locking to Longitudinal Timecode", "0 frames"),
            Control::Value("Delay before Locking to Serial Timecode", "0 frames"),
        ],
    },
    Section {
        title: "Linked Systems",
        controls: &[
            Control::Check("Transmit Solos"),
            Control::Check("Receive Solos"),
            Control::Check("Solo Independent of Linked State"),
            Control::Check("Audio Engine Errors Stop All Linked Systems"),
            Control::Check("Transmit Play Selections"),
            Control::Check("Receive Play Selections"),
        ],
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

    let mut draft = app.preferences.draft.unwrap_or_else(|| PreferencesDraft::from_live(app));
    draft.sync_unedited_from_live(app);
    let draft_before_ui = draft;
    let mut search = std::mem::take(&mut app.preferences.search);
    let agents_shown = agents_page_shown(app);
    let mut requested_page = app.ui.preferences_page;
    let mut show_unavailable = app.ui.show_unavailable_preferences;
    let mut action = None;
    // egui closes a ComboBox before this window observes Escape, so preserve the previous frame's
    // popup state to keep the same key from also canceling the complete Preferences window.
    let popup_was_open = app.preferences.popup_open;

    let screen = ctx.content_rect();
    let window_height = preferences_window_height(screen.height());
    // A transparent middle-layer area makes this a modal window without borrowing the app while
    // the window body is drawn. The Preferences window itself is on the foreground layer. In a
    // window of its own the app-modal window blocks the others instead.
    if !crate::os_dialog::native(ctx) {
        egui::Area::new(egui::Id::unique("preferences_modal_blocker")).order(egui::Order::Middle).fixed_pos(screen.min).show(ctx, |ui| {
            ui.allocate_exact_size(screen.size(), egui::Sense::CLICK | egui::Sense::DRAG);
        });
    }

    let mut window = egui::Window::new(crate::localization::text("Settings"))
        .id(egui::Id::unique("preferences_window"))
        .open(&mut open)
        .order(egui::Order::Foreground)
        .collapsible(false)
        .resizable(false)
        .frame(egui::Frame::window(&ctx.global_style()).fill(Tokens::current().window_bg))
        .fixed_size(vec2(PREFERENCES_WINDOW_WIDTH, window_height));
    // A damaged settings file can hold a position so far out that egui's arithmetic makes it NaN, and the window
    // could then not be seen or closed.
    if let Some([x, y]) = app.ui.preferences_window_pos.filter(|pos| pos.iter().all(|v| v.abs() < MAX_WINDOW_POSITION)) {
        window = window.default_pos(egui::pos2(x, y));
    }

    let mut esc = false;
    let mut enter = false;
    let title = "SoundCraft Preferences";
    // In a window of its own Preferences is as wide as its tabs and as tall as the user makes it; the page scrolls.
    let size = crate::os_dialog::Size::Height(vec2(PREFERENCES_WINDOW_WIDTH, window_height - 40.0));
    let closed = crate::os_dialog::show(ctx, window, title, true, size, |ui| {
        // The keys come from the window Preferences is in.
        let keys = ui.ctx().clone();
        select_page_from_keyboard(&keys, &mut requested_page, show_unavailable);
        // A single-line text edit releases focus on Enter in the frame that receives the key. Capture
        // ownership before drawing so Enter in Search cannot also apply and close the window.
        let typing = crate::framework::widget_has_keyboard(&keys);
        let craft_popup_was_open = crate::framework::craft_popup_open(&keys);
        let had_own_focus = keys.memory(|m| m.focused()).is_some_and(|id| keys.read_response(id).is_some_and(|r| r.layer_id == ui.layer_id()));
        let (_, own_focus) = craft_ui::runtime::focus::focus_in_run(&keys, || {
            for style in [egui::TextStyle::Body, egui::TextStyle::Button] {
                if let Some(font) = ui.style_mut().text_styles.get_mut(&style) {
                    font.size = TEXT_SIZE;
                }
            }
            let t = Tokens::current();
            // An OS window comes with the dialogs' own fill; the bars and the page lie on a darker ground.
            ui.painter().rect_filled(ui.max_rect().expand2(ui.spacing().window_margin.sum()), 0.0, t.window_bg);
            ui.spacing_mut().item_spacing.y = GROUND_GAP;
            bar(ui, |ui| {
                let edit = crate::controls::Input::search(&mut search)
                    .id(egui::Id::unique("preferences_search"))
                    .hint_text(crate::localization::text("Type to search preferences"))
                    .desired_width(ui.available_width());
                crate::widgets::named_text_field(ui.add(edit), crate::localization::text("Search"));
            });
            // The tabs stand on the page, with no ground between them.
            ui.scope(|ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let page = tabs(ui, &mut requested_page, &search, agents_shown, show_unavailable);
                let margin = egui::Margin::same(BAR_MARGIN);
                // Every page is as tall as what the footer leaves, and scrolls when its settings are taller.
                let body_height = (ui.available_height() - PREFERENCES_FOOTER_HEIGHT - GROUND_GAP - margin.sum().y).max(0.0);
                egui::Frame::new().fill(page_fill()).corner_radius(egui::CornerRadius { nw: 0, ne: 0, sw: 3, se: 3 }).inner_margin(margin).show(
                    ui,
                    |ui| {
                        // Keep scrolling a page from stepping a focused number field such as Levels of Undo.
                        craft_ui::runtime::env::with_env(
                            ui,
                            |env| {
                                env.wheel = Some(craft_ui::runtime::env::WheelScope::Scroll);
                                // Check boxes as small as the unavailable ones beside them.
                                env.size = Some(craft_theme::ControlSize::Sm);
                            },
                            |ui| {
                                egui::ScrollArea::vertical()
                                    .id_salt(("preferences_body", page))
                                    .max_height(body_height)
                                    .min_scrolled_height(body_height)
                                    .auto_shrink([false, false])
                                    .show(ui, |ui| {
                                        if page == PreferencesPage::Agents {
                                            agents_page(app, ui);
                                        } else {
                                            page_body(app, ui, page, &search, show_unavailable, &mut draft);
                                        }
                                    });
                            },
                        );
                    },
                );
            });
            bar(ui, |ui| {
                crate::widgets::checkbox(ui, &mut show_unavailable, crate::localization::text("Show unavailable settings"));
                // From the left, so that the Tab key takes them in the order they stand in.
                ui.add_space((ui.available_width() - 2.0 * 80.0 - ui.spacing().item_spacing.x).max(0.0));
                let cancel = ui.add_sized([80.0, 24.0], crate::controls::Action::new(crate::localization::text("Cancel")));
                outline(ui, &cancel);
                if cancel.clicked() {
                    action = Some(Action::Cancel);
                }
                if ui.add_sized([80.0, 24.0], crate::widgets::primary_button(crate::localization::text("OK"))).clicked() {
                    action = Some(Action::Apply);
                }
            });
        });
        let popup_open = keys.any_popup_open() || craft_popup_was_open;
        app.preferences.popup_open = keys.any_popup_open();
        // A focused Craft text or number field takes Escape before window intents see it (and may surrender focus during the pass).
        let own_field_escape = (own_focus.is_some() || had_own_focus || crate::controls::number_escaped_on_layer(&keys, ui.layer_id()))
            && !popup_open
            && !popup_was_open
            && !craft_ui::runtime::keys::escape_places(&keys).is_empty();
        esc = crate::framework::escape_pressed(&keys) || own_field_escape;
        if esc && !popup_was_open && !craft_popup_was_open {
            keys.memory_mut(egui::Memory::stop_text_input);
        }
        enter = keys.input(|i| i.key_pressed(Key::Enter)) && !typing;
    });
    if let Some(rect) = ctx.memory(|m| m.area_rect(egui::Id::unique("preferences_window")))
        && rect.min.x.is_finite()
        && rect.min.y.is_finite()
    {
        app.ui.preferences_window_pos = Some([rect.min.x, rect.min.y]);
    }
    draft.remember_user_edits(draft_before_ui);

    if esc && !popup_was_open {
        action = Some(Action::Cancel);
    } else if action.is_none() && enter {
        action = Some(Action::Apply);
    }
    open &= !closed;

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
            // Only a look that was picked here: one from a later SoundCraft shows as Metal and stays as it is.
            if draft.plugin_skin_edited {
                let _ = app.run("ui.plugin_skin", json!({"skin": draft.plugin_skin.id()}));
            }
            let _ = app.run("ui.reduce_visual_effects", json!({"mode": draft.reduce_visual_effects.id()}));
            let _ = app.run("ui.undo_levels", json!({"levels": draft.undo_levels}));
            let _ = app.run("ui.midi_output_compensation", json!({"value": draft.midi_note_compensation}));
            let _ = app.run("ui.sends_default", json!({"level": draft.sends_default.id()}));
            let _ = app.run("ui.src_quality", json!({"quality": draft.src_quality.id()}));
            let _ = app.run("ui.loop_record_new_playlists", json!({"value": draft.loop_record_new_playlists}));
            // A session setting: only an actual change is written, so OK alone leaves the session
            // as it was.
            if draft.midi_offset != global_midi_offset(app) {
                let _ = app.run("event.midi_track_offsets", json!({"global": draft.midi_offset}));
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
    app.ui.show_unavailable_preferences = show_unavailable;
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

/// Whether Preferences lists the AI Agents page: this window takes agents. With the suite's
/// `AI-MCP` flag the page names the launcher's switch; without it, it has *Let AI agents use this window* (the
/// consent), Allow Agent Control and the Control Port.
#[cfg(not(target_arch = "wasm32"))]
fn agents_page_shown(app: &SoundApp) -> bool {
    app.agents().is_some()
}

#[cfg(target_arch = "wasm32")]
fn agents_page_shown(_: &SoundApp) -> bool {
    false
}

/// The AI Agents page over the saved agent settings. A change runs `ui.agent_settings`, which saves
/// it where `soundcraft-cli mcp` reads it, at once: OK and Cancel don't apply to it, and the page
/// says so.
#[cfg(not(target_arch = "wasm32"))]
fn agents_page(app: &mut SoundApp, ui: &mut egui::Ui) {
    use craft_automation::agents::AgentSettings;
    use craft_automation::ui::agents::AgentsPage;
    use craft_ui::patterns::preferences::SettingsDraft;
    const KEY: &str = "agents";
    let Some(agents) = app.agents() else { return };
    let (settings, status, mcp_flag) = (agents.settings().clone(), agents.status().clone(), agents.mcp_flag());
    let connect_agents = agents.connect_agents();
    ui.caption(
        RichText::new(crate::localization::text("These settings are saved as you change them; Cancel doesn't undo them."))
            .color(Tokens::current().text_dim),
    );
    ui.add_space(4.0);
    if !mcp_flag {
        // SoundCraft's own consent (`connectAgents`, off by default): without the `AI-MCP` flag it
        // lets agents into this window, on the Control Port below (0 picks a free one).
        let mut on = connect_agents;
        if crate::widgets::checkbox(ui, &mut on, crate::localization::text("Let AI agents use this window")).changed()
            && let Err(e) = app.run(crate::agents::SETTINGS_COMMAND, json!({"connectAgents": on}))
        {
            app.ui.say(e);
            return;
        }
        ui.add_space(4.0);
    }
    let mut draft = SettingsDraft::default();
    if draft.replace(&json!({ KEY: &settings })).is_err() {
        return;
    }
    let out = AgentsPage::new(KEY, &mut draft, &status).mcp_flag(mcp_flag).show(ui);
    // The shared page says where the link stands only with the flag; without it, a link that can't
    // serve (a Control Port another program holds, a token file that can't be written) is named
    // here, in the shared page's words, rather than leaving agents refused without a word.
    if !mcp_flag
        && !status.launch_flags
        && let Some(problem) = status.problem.as_ref().filter(|p| !matches!(p, craft_automation::agents::LinkProblem::NotAllowed))
    {
        let words = craft_ui::runtime::env::Env::of(ui).words::<craft_automation::ui::agents::AgentsWords>();
        ui.add(crate::controls::report_text(RichText::new(words.problem(problem, "SoundCraft")).color(Tokens::current().text)));
    }
    if out.browsing.is_some() {
        // SoundCraft gives the shared page no file service: say so rather than do nothing.
        app.ui.say(crate::localization::text("Browse… isn't available on this page yet: type the folder's path.").to_owned());
    }
    if !out.changed {
        return;
    }
    let Some(next) = draft.get::<AgentSettings>(KEY).filter(|next| *next != settings) else { return };
    let params = json!({
        "allowAgentControl": next.allow_agent_control,
        "controlPort": next.control_port,
        "readRoot": next.read_root,
        "writeRoot": next.write_root,
        "whenAppClosed": next.when_app_closed,
    });
    if let Err(e) = app.run(crate::agents::SETTINGS_COMMAND, params) {
        app.ui.say(e);
    }
}

#[cfg(target_arch = "wasm32")]
fn agents_page(_: &mut SoundApp, _: &mut egui::Ui) {}

/// Draws the fixed-order page tabs and highlights pages containing a search match; the AI Agents
/// page follows them when `agents` is set. Returns the page to render, keeping a hidden request
/// until the user explicitly picks a tab or the requested page is visible again.
fn tabs(ui: &mut egui::Ui, requested_page: &mut PreferencesPage, search: &str, agents: bool, show_unavailable: bool) -> PreferencesPage {
    let mut shown_page = if requested_page.visible(show_unavailable, agents) { *requested_page } else { PreferencesPage::Display };
    let t = Tokens::current();
    let pages: Vec<_> = PreferencesPage::ALL
        .into_iter()
        .chain(agents.then_some(PreferencesPage::Agents))
        .filter(|candidate| candidate.visible(show_unavailable, agents))
        .collect();
    let labels = pages.iter().map(|candidate| {
        let text = RichText::new(crate::localization::text(candidate.label()));
        if !search.is_empty() && page_matches(*candidate, search, show_unavailable) { text.color(t.meter_yellow) } else { text }
    });
    let shown = pages.iter().position(|candidate| *candidate == shown_page).unwrap_or(0);
    if let Some(index) = page_tabs(ui, labels, shown) {
        *requested_page = pages[index];
        shown_page = pages[index];
    }
    shown_page
}

/// The gray of the page, its cards and the two bars: a step lighter than the app's panels, so the window stands out
/// from them and from its own dark ground.
fn page_fill() -> egui::Color32 {
    let t = Tokens::current();
    lighter(t.panel_bg2, 0.09, t.text)
}

/// The fill of a card's title band or of the tabs not shown, with `ink` on it: in a dark theme a step lighter than
/// `color`, so that they stand out less sharply from the page.
fn band_fill(color: egui::Color32, ink: egui::Color32) -> egui::Color32 {
    if crate::theme::is_light() { color } else { lighter(color, 0.05, ink) }
}

/// `color` lighter by `step`, or by as much of it as leaves `ink` readable: some looks have text close to their panels.
fn lighter(color: egui::Color32, step: f32, ink: egui::Color32) -> egui::Color32 {
    let ratio = |fill| crate::theme::contrast_ratio(ink, fill);
    let least = ratio(color).min(4.5);
    (1..=10u8).rev().map(|i| crate::widgets::shade(color, step * f32::from(i) / 10.0)).find(|fill| ratio(*fill) >= least).unwrap_or(color)
}

/// A bar of the page's gray on the window's dark ground, its contents in one row.
fn bar(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new().fill(page_fill()).corner_radius(3.0).inner_margin(egui::Margin::same(BAR_MARGIN)).show(ui, |ui| {
        ui.horizontal(add_contents);
    });
}

/// Outlines a push button that isn't the window's main one.
fn outline(ui: &egui::Ui, button: &egui::Response) {
    let line = ui.visuals().weak_text_color().gamma_multiply(if button.enabled() { 1.0 } else { 0.4 });
    ui.painter().rect_stroke(button.rect, 3.0, Stroke::new(1.0, line), egui::StrokeKind::Inside);
}

/// Preferences' page tabs: joined cells standing on the page, the shown one in its colour. They share out the window's
/// width up to a comfortable padding, and scroll when they don't fit. Returns the tab clicked.
fn page_tabs(ui: &mut egui::Ui, labels: impl IntoIterator<Item = RichText>, shown_index: usize) -> Option<usize> {
    const PADDING: egui::Rangef = egui::Rangef { min: 7.0, max: 15.0 };
    let t = Tokens::current();
    let font = crate::theme::bold(egui::TextStyle::Button.resolve(ui.style()).size);
    let galleys: Vec<_> = labels
        .into_iter()
        .map(|text| {
            egui::WidgetText::from(text.font(font.clone())).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button)
        })
        .collect();
    let text_width: f32 = galleys.iter().map(|galley| galley.size().x).sum();
    let padding = PADDING.clamp(((ui.available_width() - text_width) / (2.0 * galleys.len().max(1) as f32)).floor());
    let band = band_fill(t.panel_bg, t.text_dim);
    let behind = crate::theme::caption(t.text_dim, t.text, &[band]);
    let mut clicked = None;
    egui::ScrollArea::horizontal()
        .id_salt("preferences_tabs")
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                // The unused end of the strip is one more cell, behind the tabs.
                let rest = ui.painter().add(egui::Shape::Noop);
                let row = ui.max_rect();
                let mut bottom = row.top();
                for (index, galley) in galleys.into_iter().enumerate() {
                    let selected = index == shown_index;
                    let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(2.0 * padding, 12.0), egui::Sense::click());
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, galley.text()));
                    if response.clicked() {
                        clicked = Some(index);
                    }
                    bottom = rect.bottom();
                    if selected {
                        ui.painter().rect_filled(rect, egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, page_fill());
                    } else {
                        if response.hovered() {
                            ui.painter().rect_filled(rect, 0.0, ui.visuals().widgets.hovered.weak_bg_fill);
                        }
                        ui.painter().hline(rect.x_range(), rect.bottom() - 0.5, Stroke::new(1.0, t.border));
                    }
                    ui.painter().vline(rect.right() - 0.5, rect.y_range(), Stroke::new(1.0, t.border));
                    crate::widgets::show_focus(ui.painter(), rect.shrink(2.0), &response);
                    let color = if selected { t.text } else { behind };
                    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, color);
                }
                let end = ui.cursor().left();
                let strip = egui::Rect::from_min_max(row.min, egui::pos2(row.right().max(end), bottom));
                ui.painter().set(rest, egui::Shape::rect_filled(strip, egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, band));
                if end < strip.right() {
                    ui.painter().hline(end..=strip.right(), bottom - 0.5, Stroke::new(1.0, t.border));
                }
            });
        });
    clicked
}

/// Folder tabs over a page, the shown one open onto it; returns the tab clicked. Tabs wider than the window scroll.
pub(crate) fn folder_tabs(ui: &mut egui::Ui, salt: &str, labels: impl IntoIterator<Item = RichText>, shown_index: usize) -> Option<usize> {
    let mut clicked = None;
    let line = Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.6));
    let page_fill = ui.visuals().window_fill;
    let mut shown = None;
    let mut bottom = f32::NAN;
    // Tabs wider than the window scroll; the faded edges show it, a scroll bar would cover the page below.
    let strip =
        egui::ScrollArea::horizontal().id_salt(salt).scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 2.0;
                for (index, text) in labels.into_iter().enumerate() {
                    let selected = index == shown_index;
                    let galley =
                        egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button);
                    let (rect, response) = ui.allocate_exact_size(galley.size() + vec2(14.0, 8.0), egui::Sense::click());
                    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Tab, true, selected, galley.text()));
                    if response.clicked() {
                        clicked = Some(index);
                    }
                    bottom = rect.bottom();
                    // A folder tab: the shown one has the page's colour and opens onto it; the others sit behind.
                    let top = egui::CornerRadius { nw: 6, ne: 6, sw: 0, se: 0 };
                    if selected {
                        ui.painter().rect(rect, top, page_fill, line, egui::StrokeKind::Inside);
                        let gap = egui::Rect::from_min_max(
                            egui::pos2(rect.left() + line.width, rect.bottom() - line.width),
                            rect.right_bottom() - vec2(line.width, 0.0),
                        );
                        ui.painter().rect_filled(gap, 0.0, page_fill);
                        shown = Some(rect);
                    } else {
                        let fill =
                            if response.hovered() { ui.visuals().widgets.hovered.weak_bg_fill } else { ui.visuals().widgets.inactive.weak_bg_fill };
                        ui.painter().rect(rect.with_min_y(rect.top() + 2.0), top, fill, line, egui::StrokeKind::Inside);
                    }
                    if response.has_focus() {
                        ui.painter().rect_stroke(rect.shrink(2.0), 4.0, ui.visuals().selection.stroke, egui::StrokeKind::Inside);
                    }
                    let color = if selected { ui.visuals().strong_text_color() } else { ui.visuals().text_color() };
                    ui.painter().galley(rect.center() - galley.size() / 2.0 + vec2(0.0, 1.0), galley, color);
                }
            });
        });
    // The line the tabs stand on, open under the shown tab.
    let clip = strip.inner_rect;
    let y = bottom - line.width / 2.0;
    let full = ui.max_rect().x_range();
    match shown.map(|tab| tab.intersect(clip)).filter(|tab| tab.is_positive()) {
        Some(tab) => {
            ui.painter().hline(full.min..=tab.left(), y, line);
            ui.painter().hline(tab.right()..=full.max, y, line);
        }
        None => {
            ui.painter().hline(full, y, line);
        }
    }
    clicked
}

/// Draws one page: its section cards two by two, both cards of a row equally tall.
fn page_body(app: &mut SoundApp, ui: &mut egui::Ui, page: PreferencesPage, search: &str, show_unavailable: bool, draft: &mut PreferencesDraft) {
    #[cfg(not(any(unix, windows)))]
    let _ = app;
    ui.spacing_mut().item_spacing.y = BAR_MARGIN.into();
    if page == PreferencesPage::Mixing && show_unavailable {
        mixing_page_body(ui, search, draft);
        return;
    }

    let sections = page.sections().iter().copied().filter(|section| section.visible(show_unavailable));
    #[cfg(any(unix, windows))]
    let sections = sections.chain((page == PreferencesPage::Operation).then_some(MEDIA_CATALOG));
    let sections: Vec<Section> = sections.collect();
    for row in sections.chunks(2) {
        card_row(ui, |columns| {
            row.iter()
                .zip(columns)
                .map(|(section, ui)| {
                    #[cfg(any(unix, windows))]
                    if section.title == MEDIA_CATALOG.title {
                        return section_card(ui, *section, search, |ui| crate::media_catalog::preferences(app, ui));
                    }
                    section_ui(ui, page, *section, search, show_unavailable, draft)
                })
                .collect()
        });
    }
}

/// The working Media Catalog settings, drawn by `media_catalog` rather than from a list of controls.
#[cfg(any(unix, windows))]
const MEDIA_CATALOG: Section = Section { title: "Media Catalog", controls: &[] };

/// Draws the Mixing page whose larger sections use explicit column splits.
fn mixing_page_body(ui: &mut egui::Ui, search: &str, draft: &mut PreferencesDraft) {
    card_row(ui, |columns| {
        MIXING[..2].iter().zip(columns).map(|(section, ui)| section_ui(ui, PreferencesPage::Mixing, *section, search, true, draft)).collect()
    });
    for (section, split_at) in MIXING[2..].iter().zip([11, 1, 5]) {
        let card = section_ui_columns(ui, PreferencesPage::Mixing, *section, split_at, search, draft);
        paint_cards(ui, &[card]);
    }
}

/// Draws every control in one section inside its card, which the caller paints.
fn section_ui(
    ui: &mut egui::Ui,
    page: PreferencesPage,
    section: Section,
    search: &str,
    show_unavailable: bool,
    draft: &mut PreferencesDraft,
) -> Card {
    section_card(ui, section, search, |ui| {
        let visible: Vec<(usize, Control)> = section.controls.iter().copied().enumerate().filter(|(_, c)| c.visible(show_unavailable)).collect();
        controls_ui(ui, page, section, &visible, search, draft);
    })
}

/// Draws controls under each other.
fn controls_ui(
    ui: &mut egui::Ui,
    page: PreferencesPage,
    section: Section,
    controls: &[(usize, Control)],
    search: &str,
    draft: &mut PreferencesDraft,
) {
    for (index, control) in controls.iter().copied() {
        control_ui(ui, page, section.title, index, control, search, draft);
    }
}

/// A section laid out but not painted: its ground waits for the height of the row it is in.
struct Card {
    ground: egui::layers::ShapeIdx,
    rect: egui::Rect,
    title_bottom: f32,
    highlight: bool,
}

/// Lays out two columns of cards and paints them equally tall.
fn card_row(ui: &mut egui::Ui, add_cards: impl FnOnce(&mut [egui::Ui]) -> Vec<Card>) {
    let cards = ui
        .scope(|ui| {
            ui.spacing_mut().item_spacing.x = BAR_MARGIN.into();
            ui.columns(2, |columns| add_cards(columns))
        })
        .inner;
    paint_cards(ui, &cards);
}

/// Paints the grounds of a row's cards down to the lowest one, including search-match highlighting.
fn paint_cards(ui: &egui::Ui, cards: &[Card]) {
    let t = Tokens::current();
    let bottom = cards.iter().map(|card| card.rect.bottom()).fold(f32::NEG_INFINITY, f32::max);
    for card in cards {
        let rect = card.rect.with_max_y(bottom);
        let top = egui::CornerRadius { nw: CARD_RADIUS, ne: CARD_RADIUS, sw: 0, se: 0 };
        let line = if card.highlight { Stroke::new(1.5, t.meter_yellow) } else { Stroke::new(1.0, t.border) };
        let ground = vec![
            egui::Shape::rect_filled(rect, CARD_RADIUS, page_fill()),
            egui::Shape::rect_filled(rect.with_max_y(card.title_bottom), top, band_fill(t.window_bg, t.text)),
            egui::Shape::rect_stroke(rect, CARD_RADIUS, line, egui::StrokeKind::Inside),
        ];
        ui.painter().set(card.ground, egui::Shape::Vec(ground));
    }
}

/// Lays out a section's title band and contents.
fn section_card(ui: &mut egui::Ui, section: Section, search: &str, add_contents: impl FnOnce(&mut egui::Ui)) -> Card {
    let t = Tokens::current();
    let highlight = text_matches(&bilingual(section.title), search);
    let ground = ui.painter().add(egui::Shape::Noop);
    let spacing = ui.spacing().item_spacing;
    let shown = ui.scope(|ui| {
        ui.set_min_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 0.0;
        let title = egui::Frame::new().inner_margin(egui::Margin::symmetric(8, 5)).show(ui, |ui| {
            let size = egui::TextStyle::Body.resolve(ui.style()).size;
            let color = if highlight { t.meter_yellow } else { t.text };
            ui.caption(RichText::new(crate::localization::text(section.title)).font(crate::theme::bold(size)).color(color));
        });
        egui::Frame::new().inner_margin(CARD_MARGIN).show(ui, |ui| {
            ui.spacing_mut().item_spacing = spacing;
            ui.set_min_width(ui.available_width());
            add_contents(ui);
        });
        title.response.rect.bottom()
    });
    Card { ground, rect: shown.response.rect, title_bottom: shown.inner, highlight }
}

/// Draws one long section in two columns at a stable catalog index.
fn section_ui_columns(
    ui: &mut egui::Ui,
    page: PreferencesPage,
    section: Section,
    split_at: usize,
    search: &str,
    draft: &mut PreferencesDraft,
) -> Card {
    section_card(ui, section, search, |ui| {
        let controls: Vec<(usize, Control)> = section.controls.iter().copied().enumerate().collect();
        let (left, right) = controls.split_at(split_at.min(controls.len()));
        let gap = ui.spacing().item_spacing.x;
        ui.spacing_mut().item_spacing.x = 2.0 * CARD_MARGIN;
        ui.columns(2, |columns| {
            for (ui, controls) in columns.iter_mut().zip([left, right]) {
                ui.spacing_mut().item_spacing.x = gap;
                controls_ui(ui, page, section, controls, search, draft);
            }
        });
    })
}

/// A setting whose label stands to the left of its field: the label ends where the card's fields start. `add_field`
/// gets the width left for the field and returns its response, which the label names.
fn labelled_row(ui: &mut egui::Ui, label: RichText, add_field: impl FnOnce(&mut egui::Ui, f32) -> egui::Response) -> egui::Response {
    const COLON_WIDTH: f32 = 4.0;
    ui.horizontal(|ui| {
        let width = (ui.available_width() * LABEL_SHARE).floor();
        let text = egui::WidgetText::from(label).into_galley(ui, Some(egui::TextWrapMode::Wrap), width - COLON_WIDTH, egui::TextStyle::Body);
        let size = vec2(width, text.size().y.max(ui.spacing().interact_size.y));
        // A label of more than one line keeps to the right edge in each.
        let mut job = egui::text::LayoutJob::clone(&text.job);
        job.halign = egui::Align::RIGHT;
        let caption = ui
            .allocate_ui_with_layout(size, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.set_min_size(size);
                ui.spacing_mut().item_spacing.x = 0.0;
                // The colon is decoration: the label keeps the name that search, screen readers and translations use.
                let (colon, _) = ui.allocate_exact_size(vec2(COLON_WIDTH, text.size().y), egui::Sense::hover());
                let font = egui::TextStyle::Body.resolve(ui.style());
                let fade = if ui.is_enabled() { 1.0 } else { ui.visuals().disabled_alpha() };
                let ink = ui.visuals().text_color().gamma_multiply(fade);
                ui.painter().text(colon.left_bottom(), egui::Align2::LEFT_BOTTOM, ":", font, ink);
                ui.add(crate::controls::Caption::new(job).wrap())
            })
            .inner;
        let room = ui.available_width();
        add_field(ui, room).labelled_by(caption.id)
    })
    .inner
}

/// Draws a number field in the colour of the app's counters. The themed row runs `add_number` more than once: first to
/// measure, then to show.
fn readout(ui: &mut egui::Ui, mut add_number: impl FnMut(&mut egui::Ui) -> egui::Response) -> egui::Response {
    use craft_ui::contract::{Gap, ShowContainer as _, ThemeScope};
    let t = Tokens::current();
    // The theme makes that colour readable on a counter, which can be lighter than a field.
    let ink = crate::theme::legible(t.counter_text, &[t.slot_bg], 4.5);
    let scope = ThemeScope::new().theme(crate::theme::theme_with_text_color(ink));
    let mut response = None;
    let shown = craft_ui::layout_components::Row::new().gap(Gap::None).theme(scope).show(ui, |ui, _| response = Some(add_number(ui)));
    response.unwrap_or(shown.output)
}

/// A labelled row whose field is a drop-down list as wide as the column of fields.
fn choice_row(
    ui: &mut egui::Ui,
    id: impl egui::AsIdSalt,
    label: RichText,
    value: &'static str,
    add_choices: impl FnOnce(&mut egui::Ui),
) -> egui::Response {
    labelled_row(ui, label, |ui, width| {
        crate::controls::Picker::new(id).selected_text(crate::localization::text(value)).width(width).truncate().show_ui(ui, add_choices).response
    })
}

/// Draws one setting. What a working one does shows in a tooltip anywhere over it, its label included, and is its
/// field's description for screen readers.
fn control_ui(ui: &mut egui::Ui, page: PreferencesPage, section: &str, index: usize, control: Control, search: &str, draft: &mut PreferencesDraft) {
    let shown = ui.scope(|ui| field_ui(ui, page, section, index, control, search, draft));
    if let Some(description) = control.description() {
        let description = crate::localization::text(description);
        let field = &shown.inner;
        field.ctx.accesskit_node_builder(field.id, |node| node.set_description(description));
        // Over the setting's parts and only sensing the pointer's place, so it takes no click from them.
        let over = ui.interact(shown.response.rect, shown.response.id.with("description"), egui::Sense::hover());
        // The keyboard can't rest on a setting as the pointer does: it shows while the keyboard is on the field.
        if focused_by_key(ui, field) {
            over.show_tooltip_ui(|ui| {
                ui.set_max_width(ui.spacing().tooltip_width);
                ui.caption(description);
            });
        } else {
            over.on_hover_text(description);
        }
    }
}

/// Whether `field` has the keyboard focus and didn't get it by a press of the pointer.
fn focused_by_key(ui: &egui::Ui, field: &egui::Response) -> bool {
    // A number field's focus is on the text part inside it.
    let focused = field.has_focus() || craft_ui::runtime::focus::has(ui.ctx(), field.id);
    let slot = field.id.with("focused by a key");
    let (before, by_key) = ui.data(|data| data.get_temp::<(bool, bool)>(slot)).unwrap_or_default();
    let by_key = if focused == before { by_key } else { ui.input(|i| !i.pointer.any_down() && i.pointer.time_since_last_click() > 0.5) };
    ui.data_mut(|data| data.insert_temp(slot, (focused, by_key)));
    focused && by_key
}

/// Draws an implemented control, or a disabled placeholder for unavailable behavior, and returns its field.
fn field_ui(
    ui: &mut egui::Ui,
    page: PreferencesPage,
    section: &str,
    index: usize,
    control: Control,
    search: &str,
    draft: &mut PreferencesDraft,
) -> egui::Response {
    let t = Tokens::current();
    let hit = text_matches(&control.search_text(), search);
    let match_color = (!search.is_empty() && hit).then_some(t.meter_yellow);
    let label = |text: &'static str| {
        let text = crate::localization::text(text);
        if let Some(color) = match_color { RichText::new(text).color(color) } else { RichText::new(text) }
    };
    let id = ("preference", page, section, index);
    match control {
        Control::Theme => choice_row(ui, id, label("UI Theme"), draft.theme.label(), |ui| {
            for mode in ThemeMode::ALL {
                ui.choose(&mut draft.theme, mode, crate::localization::text(mode.label()));
            }
        }),
        Control::PluginSkin => {
            choice_row(ui, id, label("Plugin Skin"), draft.plugin_skin.label(), |ui| {
                for look in Look::ALL {
                    // The one shown counts as a pick too: it may stand in for a look only a later version knows.
                    let entry = ui.choose(&mut draft.plugin_skin, look, crate::localization::text(look.label()));
                    draft.plugin_skin_edited |= entry.clicked();
                }
            })
        }
        Control::ReduceVisualEffects => choice_row(ui, id, label("Reduce Visual Effects"), draft.reduce_visual_effects.label(), |ui| {
            for mode in ReduceVisualEffects::ALL {
                ui.choose(&mut draft.reduce_visual_effects, mode, crate::localization::text(mode.label()));
            }
        }),
        Control::UndoLevels => labelled_row(ui, label("Levels of Undo"), |ui, _| {
            readout(ui, |ui| ui.add(crate::controls::Number::new(&mut draft.undo_levels).range(1..=64)))
        }),
        Control::MidiNoteCompensation => crate::widgets::checkbox_colored(
            ui,
            &mut draft.midi_note_compensation,
            crate::localization::text("MIDI Notes and Controllers"),
            match_color,
        ),
        Control::SendsDefault => choice_row(ui, id, label("Sends Default to"), draft.sends_default.label(), |ui| {
            for level in SendsDefault::ALL {
                ui.choose(&mut draft.sends_default, level, crate::localization::text(level.label()));
            }
        }),
        Control::SrcQuality => choice_row(ui, id, label("Sample Rate Conversion Quality"), src_quality_label(draft.src_quality), |ui| {
            for q in soundcraft_dsp::offline::SrcQuality::ALL {
                ui.choose(&mut draft.src_quality, q, crate::localization::text(src_quality_label(q)));
            }
        }),
        Control::LoopRecordNewPlaylists => crate::widgets::checkbox_colored(
            ui,
            &mut draft.loop_record_new_playlists,
            crate::localization::text("Create New Playlists when Loop Recording"),
            match_color,
        ),
        Control::GlobalMidiOffset => {
            // Within ±10,000 samples, as `event.midi_track_offsets` keeps it.
            let limit = soundcraft_mix::GLOBAL_MIDI_OFFSET_LIMIT;
            labelled_row(ui, label("Global MIDI Playback Offset"), |ui, _| {
                readout(ui, |ui| {
                    ui.add(crate::controls::Number::new(&mut draft.midi_offset).range(-limit..=limit).unit(crate::localization::text(" samples")))
                })
            })
        }
        Control::Check(text) => {
            let mut value = false;
            ui.add_enabled(false, egui::Checkbox::new(&mut value, label(text)))
                .on_disabled_hover_text(crate::localization::text("This preference is not available yet."))
        }
        Control::Choice(text, value) | Control::ChoiceOptions(text, value, _) => crate::controls::enabled_ui(ui, false, |ui| {
            choice_row(ui, id, label(text), value, |_| {});
        })
        .response
        .on_disabled_hover_text(crate::localization::text("This preference is not available yet.")),
        Control::Value(text, value) => {
            crate::controls::enabled_ui(ui, false, |ui| {
                labelled_row(ui, label(text), |ui, _| {
                    let mut shown = crate::localization::text(value).to_string();
                    // The value can't be scrolled while it is off, so the field is wide enough to show it.
                    // Wide enough for all of the text and the field's own inset on both sides.
                    let font = egui::TextStyle::Body.resolve(ui.style());
                    let text = ui.painter().layout_no_wrap(shown.clone(), font, egui::Color32::PLACEHOLDER).size().x;
                    let width = UNAVAILABLE_VALUE_MIN_WIDTH.max(text + 4.0 * ui.spacing().button_padding.x + UNAVAILABLE_VALUE_EXTRA_WIDTH);
                    ui.add(crate::controls::Input::new(&mut shown).desired_width(width))
                });
            })
            .response
            .on_disabled_hover_text(crate::localization::text("This preference is not available yet."))
        }
        Control::Button(text) => {
            let button = ui.horizontal(|ui| ui.add_enabled_control(false, crate::controls::Action::new(label(text)))).inner;
            outline(ui, &button);
            button.on_disabled_hover_text(crate::localization::text("This preference is not available yet."))
        }
        Control::Radios(text, values) => crate::controls::enabled_ui(ui, false, |ui| {
            ui.caption(label(text));
            let mut selected = 0usize;
            egui::Frame::new().inner_margin(egui::Margin { left: 16, ..egui::Margin::ZERO }).show(ui, |ui| {
                crate::controls::options(
                    ui,
                    crate::localization::text(text),
                    &mut selected,
                    values.iter().map(|value| crate::localization::text(value)).enumerate(),
                );
            });
        })
        .response
        .on_disabled_hover_text(crate::localization::text("This preference is not available yet.")),
    }
}

/// Selects a page from the platform's primary-modifier plus number shortcuts.
fn select_page_from_keyboard(ctx: &egui::Context, page: &mut PreferencesPage, show_unavailable: bool) {
    let mac = ctx.os() == egui::os::OperatingSystem::Mac;
    let selected = ctx.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if page_modifiers(*modifiers, mac) => {
                PAGE_KEYS.iter().position(|candidate| candidate == key)
            }
            _ => None,
        })
    });
    // Hidden tabs keep their original digit slots; Agents has no number shortcut.
    if let Some(candidate) = selected.and_then(|index| PreferencesPage::ALL.get(index).copied())
        && candidate.visible(show_unavailable, false)
    {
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
const PAGE_KEYS: [Key; 9] = [Key::Num1, Key::Num2, Key::Num3, Key::Num4, Key::Num5, Key::Num6, Key::Num7, Key::Num8, Key::Num9];

/// Reports whether modifiers represent the platform-specific page shortcut chord.
fn page_modifiers(modifiers: Modifiers, mac: bool) -> bool {
    !modifiers.alt && !modifiers.shift && if mac { modifiers.command && !modifiers.ctrl } else { modifiers.command && modifiers.ctrl }
}

/// Reports whether a page title, section or control matches the search terms.
fn page_matches(page: PreferencesPage, search: &str, show_unavailable: bool) -> bool {
    #[cfg(any(unix, windows))]
    if page == PreferencesPage::Operation && crate::media_catalog::matches(search, |label, search| text_matches(&bilingual(label), search)) {
        return true;
    }
    text_matches(&bilingual(page.label()), search)
        || page.sections().iter().filter(|section| section.visible(show_unavailable)).any(|section| {
            text_matches(&bilingual(section.title), search)
                || section
                    .controls
                    .iter()
                    .copied()
                    .filter(|control| control.visible(show_unavailable))
                    .any(|control| text_matches(&control.search_text(), search))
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

    #[test]
    fn external_midi_note_compensation_is_a_working_checkbox_on_the_midi_page() {
        let app = SoundApp::new(Engine::default(), None, crate::Services::default());
        let draft = PreferencesDraft::from_live(&app);
        assert!(draft.midi_note_compensation, "on by default");
        let mut harness = Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                // Section titles are in the bold face.
                crate::fonts::install(ctx, false);
            })
            .with_size(egui::vec2(1000., 1200.))
            .build_ui_state(
                |ui, (app, draft, unavailable): &mut (SoundApp, PreferencesDraft, bool)| {
                    page_body(app, ui, PreferencesPage::Midi, "", *unavailable, draft);
                },
                (app, draft, false),
            );
        harness.run_steps(2);
        let node = harness.get_by_label("MIDI Notes and Controllers");
        assert!(!node.accesskit_node().is_disabled());
        node.click();
        harness.run_steps(2);
        assert!(!harness.state().1.midi_note_compensation);
        harness.state_mut().2 = true;
        harness.run_steps(2);
        assert!(harness.get_by_label("MIDI Beat Clock").accesskit_node().is_disabled(), "the clock options are not available yet");
    }

    /// Whether a preference value is a plain number or unit amount that needs no translation.
    fn is_numeric(value: &str) -> bool {
        value.chars().next().is_none_or(|c| c.is_ascii_digit() || matches!(c, '−' | '-' | '—' | '.' | ' ' | '|'))
    }

    /// AGENTS.md rule 16: a feature PR adds English only, translations are added in
    /// storytold/craft-i18n, and a string without one shows in English. So a preference text a
    /// catalog lacks is reported here, not a failure.
    #[test]
    fn preference_texts_without_a_translation_are_reported() {
        for (locale, language) in [("pt-BR", crate::localization::Language::PortugueseBrazil), ("cs", crate::localization::Language::Czech)] {
            let (mut total, mut missing) = (0usize, Vec::new());
            let mut check = |text: &str| {
                if is_numeric(text) {
                    return;
                }
                total += 1;
                if !crate::localization::has_entry(language, text) {
                    missing.push(text.to_owned());
                }
            };
            for page in PreferencesPage::ALL {
                check(page.label());
                for section in page.sections() {
                    check(section.title);
                    for control in section.controls {
                        check(control.label());
                        match *control {
                            Control::Choice(_, value) | Control::Value(_, value) => check(value),
                            Control::ChoiceOptions(_, value, values) => {
                                check(value);
                                values.iter().for_each(|v| check(v));
                            }
                            Control::Radios(_, values) => values.iter().for_each(|v| check(v)),
                            _ => {}
                        }
                    }
                }
            }
            assert!(missing.len() < total, "the {locale} catalog translates none of the {total} preference texts");
            if !missing.is_empty() {
                eprintln!("{locale}: {} of {total} preference texts have no entry and show in English: {missing:?}", missing.len());
            }
        }
    }

    #[test]
    fn preference_search_matches_both_languages() {
        for language in [crate::localization::Language::PortugueseBrazil, crate::localization::Language::Czech] {
            let _scope = crate::localization::enter(language);
            let control = Control::Check("Auto Backup");
            assert!(text_matches(&control.search_text(), language.text("Auto Backup")));
            assert!(text_matches(&control.search_text(), "auto backup"));
            assert!(!text_matches(&control.search_text(), "mixagem"));
        }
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

    /// Search includes page, section, control, choice and value text.
    #[test]
    fn search_matches_pages_sections_labels_and_values() {
        assert!(page_matches(PreferencesPage::Display, "theme", false));
        assert!(!page_matches(PreferencesPage::Display, "function tool tips", false));
        assert!(!page_matches(PreferencesPage::Display, "general color", false));
        assert!(page_matches(PreferencesPage::Display, "function tool tips", true));
        assert!(page_matches(PreferencesPage::Editing, "zoom selection", true));
        assert!(page_matches(PreferencesPage::Metering, "K-20", true));
        assert!(page_matches(PreferencesPage::Synchronization, "linked systems", true));
        assert!(!page_matches(PreferencesPage::Midi, "waveform cache", true));
    }

    /// Media Catalog works, so its page stays reachable while the placeholders are hidden.
    #[cfg(any(unix, windows))]
    #[test]
    fn the_media_catalog_shows_with_placeholders_hidden() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        harness.get_by_label("Operation").click();
        harness.run_steps(2);
        assert!(harness.query_all_by_label_contains("Media Catalog").next().is_some());
    }

    #[test]
    fn placeholder_visibility_is_shared_between_the_window_and_ui_set() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        assert!(harness.query_by_label("UI Theme").is_some());
        assert!(harness.query_by_label("Function Tool Tips").is_none());
        assert!(harness.query_by_label("General Color").is_none());
        assert!(harness.query_by_label("Metering").is_none());

        harness.get_by_label("Show unavailable settings").click();
        harness.run_steps(2);
        assert!(harness.state().ui.show_unavailable_preferences);
        assert!(harness.get_by_label("Function Tool Tips").accesskit_node().is_disabled());
        harness.get_by_label("Metering").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Metering);

        harness.state_mut().run("ui.set", json!({"show_unavailable_preferences": false})).unwrap();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Metering);
        assert!(harness.query_by_label("Metering").is_none());
        assert!(harness.query_by_label("UI Theme").is_some());

        harness.get_by_label("Show unavailable settings").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Metering);
        assert!(harness.get_by_label("Track and Master Meter Types Linked").accesskit_node().is_disabled());

        harness.get_by_role_and_label(egui::accesskit::Role::Tab, "Display").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Display);

        harness.state_mut().run("ui.set", json!({"show_unavailable_preferences": false, "preferences_page": "metering"})).unwrap();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Metering);
        assert!(harness.query_by_label("Metering").is_none());
        assert!(harness.query_by_label("UI Theme").is_some());

        // Explicitly choosing the already highlighted fallback replaces the hidden request.
        let display = harness.get_by_role_and_label(egui::accesskit::Role::Tab, "Display");
        assert_eq!(display.accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        display.click();
        harness.run_steps(2);
        harness.get_by_label("Show unavailable settings").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Display);
        assert!(harness.query_by_label("UI Theme").is_some());
        assert!(!harness.state().engine.is_dirty());
    }

    #[test]
    fn page_shortcuts_keep_their_digits_when_tabs_are_hidden() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.ctx.set_os(egui::os::OperatingSystem::Windows);
        harness.run_steps(4);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Display);
        assert!(harness.query_by_label("Metering").is_none());

        let modifiers = Modifiers::CTRL | Modifiers::COMMAND;
        harness.key_press_modifiers(modifiers, Key::Num5);
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Display);
        assert!(harness.query_by_label("UI Theme").is_some());

        harness.key_press_modifiers(modifiers, Key::Num4);
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Mixing);
        assert!(!harness.get_by_value("−∞ dB").accesskit_node().is_disabled());

        harness.get_by_label("Show unavailable settings").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Mixing);
        assert!(harness.query_by_label("Metering").is_some());

        harness.key_press_modifiers(modifiers, Key::Num5);
        harness.run_steps(2);
        assert_eq!(harness.state().ui.preferences_page, PreferencesPage::Metering);
        assert!(harness.get_by_label("Track and Master Meter Types Linked").accesskit_node().is_disabled());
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
        let before = draft;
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
        app.preferences.draft = Some(draft);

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

    /// Sample Rate Conversion Quality is a preference: recalling a layout, saved with another
    /// quality or before the preference existed, keeps the current one.
    #[test]
    fn configuration_recall_keeps_the_conversion_quality() {
        for legacy in [false, true] {
            let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
            app.ui.src_quality = "low".into();
            app.run("window.config_new", json!({})).unwrap();
            let mut saved = app.ui.configurations[0].1.clone();
            if legacy {
                saved.as_object_mut().unwrap().remove("src_quality");
            }
            app.run("ui.src_quality", json!({"quality": "best"})).unwrap();
            crate::windows::recall_configuration(&mut app, &saved).unwrap();
            assert_eq!(app.ui.src_quality, "best");
            assert_eq!(app.engine.src_quality(), soundcraft_dsp::offline::SrcQuality::Best, "the engine keeps it too");
        }
    }

    /// Two windows in one process (two test harnesses) each keep their own quality while both
    /// draw frames: nothing is shared between their engines.
    #[test]
    fn two_apps_keep_their_own_src_quality() {
        use soundcraft_dsp::offline::SrcQuality;
        let mut low = preferences_harness(egui::vec2(800.0, 600.0));
        let mut best = preferences_harness(egui::vec2(800.0, 600.0));
        low.state_mut().run("ui.src_quality", json!({"quality": "low"})).unwrap();
        best.state_mut().run("ui.src_quality", json!({"quality": "best"})).unwrap();
        for _ in 0..3 {
            low.run_steps(1);
            best.run_steps(1);
        }
        assert_eq!(low.state().engine.src_quality(), SrcQuality::Low);
        assert_eq!(best.state().engine.src_quality(), SrcQuality::Best);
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
                    let draft = app.preferences.draft.unwrap();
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

        app.run("ui.plugin_skin", json!({"plugin": "eq_7band", "skin": "stock"})).unwrap();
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
        assert_eq!(app.ui.plugin_skins.of("eq_7band"), Look::Stock);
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

    /// A window configuration saved with another audio device choice leaves the current one: it
    /// is a per-machine preference, and recalling a layout does not reopen the device.
    #[test]
    fn configuration_recall_keeps_the_audio_device_choice() {
        let mut saved_ui = crate::UiState::default();
        saved_ui.audio.system = Some("WASAPI".into());
        let saved = serde_json::to_value(saved_ui).unwrap();
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.ui.audio = soundcraft_playback::AudioConfig { system: Some("ASIO".into()), output: Some("Driver".into()), ..Default::default() };
        let before = app.ui.audio.clone();
        crate::windows::recall_configuration(&mut app, &saved).unwrap();
        assert_eq!(app.ui.audio, before);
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

    /// The X in the search field is there only with a query, and clears it without closing the window.
    #[test]
    fn the_search_fields_x_clears_the_query() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        assert!(harness.query_by_label("Clear").is_none(), "nothing to clear");
        harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").focus();
        harness.run_steps(3);
        harness.event(egui::Event::Text("undo".into()));
        harness.run_steps(3);
        assert_eq!(harness.state().preferences.search, "undo");
        harness.get_by_label("Clear").click();
        harness.run_steps(3);
        assert!(harness.state().preferences.search.is_empty());
        assert!(harness.query_by_label("Clear").is_none());
        assert!(harness.state().ui.show_preferences);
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

    /// Sample Rate Conversion Quality is a working choice, applied on OK to this app's engine,
    /// which converts at it; Cancel leaves both as they were.
    #[test]
    fn src_quality_applies_on_ok_and_sets_the_conversion() {
        use soundcraft_dsp::offline::SrcQuality;
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.state_mut().ui.preferences_page = PreferencesPage::Processing;
        harness.run_steps(4);
        harness.get_by_value("Better").click();
        harness.run_steps(2);
        harness.get_by_label("Low (Fastest)").click();
        harness.run_steps(2);
        harness.get_by_label("Cancel").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.src_quality, "better", "Cancel keeps the preference");
        assert_eq!(harness.state().engine.src_quality(), SrcQuality::Better, "Cancel keeps the engine's");
        harness.state_mut().ui.show_preferences = true;
        harness.state_mut().ui.preferences_page = PreferencesPage::Processing;
        harness.run_steps(4);
        harness.get_by_value("Better").click();
        harness.run_steps(2);
        harness.get_by_label("Best (Slowest)").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.src_quality, "better", "staged until OK");
        assert_eq!(harness.state().engine.src_quality(), SrcQuality::Better, "staged until OK");
        harness.get_by_label("OK").click();
        harness.run_steps(2);
        assert_eq!(harness.state().ui.src_quality, "best");
        assert_eq!(harness.state().engine.src_quality(), SrcQuality::Best, "imports convert at it");
        assert!(harness.state_mut().run("ui.src_quality", json!({"quality": "fastest"})).is_err());
        assert_eq!(harness.state().engine.src_quality(), SrcQuality::Best, "a refused quality changes nothing");
        assert_eq!(harness.state_mut().run("ui.src_quality", json!({"quality": "better"})).unwrap()["quality"], "better");
        assert_eq!(harness.state().engine.src_quality(), SrcQuality::Better);
        assert!(!harness.state().engine.is_dirty(), "a preference doesn't modify the session");
    }

    /// Create New Playlists when Loop Recording is a working checkbox, off by default: a click
    /// applies on OK, not on Cancel, and the window opens again showing the setting as it is.
    #[test]
    fn create_new_playlists_when_loop_recording_applies_on_ok_and_not_on_cancel() {
        const LABEL: &str = "Create New Playlists when Loop Recording";
        for (button, expected) in [("OK", true), ("Cancel", false)] {
            let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
            harness.state_mut().ui.preferences_page = PreferencesPage::Operation;
            harness.run_steps(4);
            assert!(!harness.state().ui.loop_record_new_playlists, "off by default");
            let check = harness.get_by_label(LABEL);
            assert!(!check.accesskit_node().is_disabled(), "the checkbox is not a placeholder");
            check.click();
            harness.run_steps(2);
            assert!(!harness.state().ui.loop_record_new_playlists, "staged until {button}");
            harness.get_by_label(button).click();
            harness.run_steps(2);
            assert_eq!(harness.state().ui.loop_record_new_playlists, expected, "after {button}");
            assert!(!harness.state().engine.is_dirty(), "a preference never modifies the session");
            harness.state_mut().ui.show_preferences = true;
            harness.run_steps(4);
            let toggled = harness.get_by_label(LABEL).accesskit_node().toggled();
            assert_eq!(
                toggled,
                Some(if expected { egui::accesskit::Toggled::True } else { egui::accesskit::Toggled::False }),
                "reopened after {button}"
            );
        }
    }

    /// The Global MIDI Playback Offset is typed in samples and written to the session on OK only.
    #[test]
    fn global_midi_offset_applies_on_ok_and_not_on_cancel() {
        for (button, expected) in [("OK", 480.0), ("Cancel", 0.0)] {
            let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
            harness.state_mut().ui.preferences_page = PreferencesPage::Midi;
            harness.run_steps(4);
            harness.get_by_label("Global MIDI Playback Offset").click();
            harness.run_steps(2);
            harness.event(egui::Event::Text("480".into()));
            harness.run_steps(1);
            harness.key_press(Key::Tab);
            harness.run_steps(2);
            let offset = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.value(soundcraft_mix::GLOBAL_MIDI_OFFSET, 0.0);
            assert_eq!(offset(&harness), 0.0, "staged until {button}");
            harness.get_by_label(button).click();
            harness.run_steps(2);
            assert_eq!(offset(&harness), expected, "after {button}");
            assert!(!harness.state().ui.show_preferences);
        }
    }

    /// OK without a change to the offset leaves the session as it was.
    #[test]
    fn ok_without_changing_the_midi_offset_does_not_touch_the_session() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.state_mut().ui.preferences_page = PreferencesPage::Midi;
        harness.run_steps(4);
        harness.get_by_label("OK").click();
        harness.run_steps(2);
        assert!(!harness.state().engine.is_dirty());
        assert!(!harness.state().engine.session().edit.values.contains_key(soundcraft_mix::GLOBAL_MIDI_OFFSET));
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

    /// One Escape closes Preferences and discards pending changes from its Search field, Levels of Undo,
    /// or Global MIDI Playback Offset (including with RootEnv::escape_leaves_fields enabled via before_input).
    #[test]
    fn escape_closes_preferences_from_search_and_levels_of_undo() {
        for with_before_input in [false, true] {
            let step = |h: &mut Harness<'_, SoundApp>, count: usize| {
                for _ in 0..count {
                    if with_before_input {
                        let raw = h.input().clone();
                        let ctx = h.ctx.clone();
                        h.state_mut().before_input(&ctx, &raw);
                    }
                    h.step();
                }
            };
            let build = |page: PreferencesPage| {
                let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
                harness.state_mut().ui.preferences_page = page;
                harness
            };

            let mut harness = build(PreferencesPage::Display);
            step(&mut harness, 4);
            harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").focus();
            step(&mut harness, 3);
            harness.event(egui::Event::Text("undo".into()));
            step(&mut harness, 2);
            harness.key_press(Key::Escape);
            step(&mut harness, 3);
            assert!(!harness.state().ui.show_preferences, "with_before_input={with_before_input}: Escape closes Preferences from Search");

            let mut harness = build(PreferencesPage::Editing);
            let before = harness.state().ui.undo_levels;
            step(&mut harness, 4);
            harness.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Levels of Undo").focus();
            step(&mut harness, 3);
            harness.event(egui::Event::Text("42".into()));
            step(&mut harness, 2);
            harness.key_press(Key::Escape);
            step(&mut harness, 3);
            assert!(!harness.state().ui.show_preferences, "with_before_input={with_before_input}: Escape closes Preferences from Levels of Undo");
            assert_eq!(harness.state().ui.undo_levels, before, "Escape discards staged undo levels");

            let mut harness = build(PreferencesPage::Midi);
            step(&mut harness, 4);
            harness.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Global MIDI Playback Offset").focus();
            step(&mut harness, 3);
            harness.event(egui::Event::Text("480".into()));
            step(&mut harness, 2);
            harness.key_press(Key::Escape);
            step(&mut harness, 3);
            assert!(
                !harness.state().ui.show_preferences,
                "with_before_input={with_before_input}: Escape closes Preferences from Global MIDI Playback Offset"
            );
            assert_eq!(harness.state().engine.session().edit.value(soundcraft_mix::GLOBAL_MIDI_OFFSET, 0.0), 0.0);
        }
    }

    /// Turning the mouse wheel over a focused Levels of Undo field scrolls Preferences without changing the number.
    #[test]
    fn mouse_wheel_does_not_change_focused_levels_of_undo() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.state_mut().ui.preferences_page = PreferencesPage::Editing;
        harness.run_steps(4);
        let field = harness.get_by_role_and_label(egui::accesskit::Role::SpinButton, "Levels of Undo");
        let center = field.rect().center();
        field.focus();
        harness.run_steps(3);
        let before = harness.state().preferences.draft.unwrap().undo_levels;
        harness.event(egui::Event::PointerMoved(center));
        harness.run_steps(1);
        harness.event(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            delta: egui::vec2(0.0, 3.0),
            phase: egui::TouchPhase::Move,
            source: egui::MouseWheelSource::Wheel,
            modifiers: Modifiers::NONE,
        });
        harness.run_steps(3);
        assert_eq!(harness.state().preferences.draft.unwrap().undo_levels, before, "WheelScope::Scroll keeps wheel steps off Levels of Undo");
    }

    /// The adaptive fixed height keeps both footer buttons inside a short viewport.
    #[test]
    fn short_screens_keep_the_preferences_footer_reachable() {
        assert_eq!(preferences_window_height(1000.0), PREFERENCES_WINDOW_HEIGHT);
        assert_eq!(preferences_window_height(800.0), 776.0);

        let mut harness = preferences_harness(egui::vec2(1280.0, 800.0));
        harness.run_steps(4);
        let ok = harness.get_by_label("OK").rect();
        let cancel = harness.get_by_label("Cancel").rect();
        assert!(ok.max.y <= 800.0, "OK button is outside the screen: {ok:?}");
        assert!(cancel.max.y <= 800.0, "Cancel button is outside the screen: {cancel:?}");
    }

    /// The application menu invokes the same Preferences command as Setup.
    #[test]
    fn soundcraft_menu_opens_preferences_through_the_same_command() {
        let app = SoundApp::new(Engine::default(), None, crate::Services::default());
        let mut harness = Harness::builder()
            .with_context_setup(|ctx| {
                ctx.set_os(egui::os::OperatingSystem::Mac);
                crate::framework::install_headless(ctx);
            })
            .with_size(egui::vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    ui.ctx().set_os(egui::os::OperatingSystem::Mac);
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        harness.run_steps(4);
        harness.get_by_label("SoundCraft").click();
        harness.run_steps(2);
        // A pointer press and release in frames of their own, as a mouse gives them; a picked menu row reaches the app
        // through the runtime's frame output, which `before_input` reads at the start of each frame, as the host does.
        let at = harness.get_by_label("Settings...").rect().center();
        let pressed =
            |pressed| egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        let events = [vec![egui::Event::PointerMoved(at)], vec![pressed(true)], vec![pressed(false)], vec![], vec![], vec![], vec![]];
        for frame in events {
            harness.input_mut().events.extend(frame);
            let mut raw = std::mem::take(harness.input_mut());
            let ctx = harness.ctx.clone();
            harness.state_mut().before_input(&ctx, &raw);
            harness.state_mut().raw_input_hook(&ctx, &mut raw);
            *harness.input_mut() = raw;
            harness.step();
        }
        assert!(harness.state().ui.show_preferences);
    }

    /// The in-window application menu visibly disables Preferences during playback.
    #[test]
    fn soundcraft_menu_disables_preferences_during_playback() {
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.engine.transport.playing = true;
        let mut harness = Harness::builder()
            .with_context_setup(|ctx| {
                ctx.set_os(egui::os::OperatingSystem::Mac);
                crate::framework::install_headless(ctx);
            })
            .with_size(egui::vec2(1600.0, 1000.0))
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    ui.ctx().set_os(egui::os::OperatingSystem::Mac);
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        harness.run_steps(4);
        harness.get_by_label("SoundCraft").click();
        harness.run_steps(2);
        assert!(harness.get_by_label("Settings...").accesskit_node().is_disabled());
    }

    /// Page declaration order remains identical to number-shortcut order.
    #[test]
    fn page_order_matches_the_platform_shortcuts() {
        assert_eq!(PreferencesPage::ALL[0], PreferencesPage::Display);
        assert_eq!(PreferencesPage::ALL[4], PreferencesPage::Metering);
        assert_eq!(PreferencesPage::ALL[8], PreferencesPage::Synchronization);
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

    /// What a setting does is off the page until the pointer rests on the setting, on its label as on its field, and is
    /// the field's description for a screen reader. Over the field the tooltip takes no click from it.
    #[test]
    fn a_description_shows_as_a_tooltip_over_the_whole_setting() {
        let about = Control::Theme.description().unwrap();
        let drawn = |h: &Harness<'_, SoundApp>| {
            h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().replace('\n', " ") == about))
        };
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        assert!(!drawn(&harness), "not on the page");
        let field = harness.get_by_value("Dark");
        assert_eq!(field.accesskit_node().description().as_deref(), Some(about));
        let field = field.rect();
        for (part, at) in [("label", field.left_center() - egui::vec2(20.0, 0.0)), ("field", field.center())] {
            harness.event(egui::Event::PointerMoved(egui::pos2(5.0, 5.0)));
            harness.run_steps(60);
            assert!(!drawn(&harness), "gone before the {part}");
            harness.event(egui::Event::PointerMoved(at));
            harness.run_steps(60);
            assert!(drawn(&harness), "over the {part}");
        }
        harness.get_by_value("Dark").click();
        harness.run_steps(2);
        assert!(harness.ctx.any_popup_open(), "the field still opens");
    }

    /// Every description shows while the Tab key is on its field, and goes when it moves on.
    #[test]
    fn a_description_shows_while_the_keyboard_is_on_its_field() {
        let pages = PreferencesPage::ALL.into_iter().filter(|page| page.visible(false, false));
        for page in pages {
            let texts: Vec<_> = page.sections().iter().flat_map(|section| section.controls).filter_map(|control| control.description()).collect();
            let drawn = |h: &Harness<'_, SoundApp>| -> Vec<&'static str> {
                let on = |about: &str| {
                    h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().replace('\n', " ") == about))
                };
                texts.iter().copied().filter(|about| on(about)).collect()
            };
            let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
            harness.state_mut().ui.preferences_page = page;
            harness.run_steps(4);
            harness.get_by_role_and_label(egui::accesskit::Role::TextInput, "Search").focus();
            harness.run_steps(2);
            let mut shown = Vec::new();
            for _ in 0..12 {
                harness.key_press(Key::Tab);
                harness.run_steps(4);
                let now = drawn(&harness);
                assert!(now.len() <= 1, "{page:?}: {now:?} at once");
                let focused = harness.root().children_recursive().find(|n| n.is_focused()).and_then(|n| n.accesskit_node().description());
                assert_eq!(now.first().copied(), focused.as_deref().filter(|about| texts.contains(about)), "{page:?}");
                shown.extend(now);
            }
            let missing: Vec<_> = texts.iter().filter(|about| !shown.contains(about)).collect();
            assert!(missing.is_empty(), "{page:?}: {missing:?}");
        }
    }

    /// A press puts the keyboard into a number field, which must not hold its description open over what is below.
    #[test]
    fn a_press_does_not_hold_a_description_open() {
        let about = Control::UndoLevels.description().unwrap();
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.state_mut().ui.preferences_page = PreferencesPage::Editing;
        harness.run_steps(4);
        let role = egui::accesskit::Role::SpinButton;
        let at = harness.get_by_role_and_label(role, "Levels of Undo").rect().center();
        for pressed in [true, false] {
            harness.event(egui::Event::PointerMoved(at));
            harness.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
            harness.run_steps(2);
        }
        harness.event(egui::Event::PointerMoved(egui::pos2(5.0, 5.0)));
        harness.run_steps(60);
        assert!(harness.get_by_role_and_label(role, "Levels of Undo").is_focused(), "the press counted");
        let on = harness.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if t.galley.text().replace('\n', " ") == about));
        assert!(!on);
    }

    /// The Tab key takes the two buttons in the order they stand in.
    #[test]
    fn tab_goes_from_cancel_to_ok() {
        let mut harness = preferences_harness(egui::vec2(1280.0, 1000.0));
        harness.run_steps(4);
        assert!(harness.get_by_label("Cancel").rect().right() < harness.get_by_label("OK").rect().left());
        harness.get_by_label("Cancel").focus();
        harness.run_steps(2);
        harness.key_press(Key::Tab);
        harness.run_steps(3);
        assert!(harness.get_by_label("OK").is_focused());
    }

    /// The page and its bands are lighter than a panel, but not where that would take contrast from the text.
    #[test]
    fn text_reads_on_the_page_as_on_a_panel_in_every_look() {
        let _palette = crate::theme::lock_test_palette();
        let ctx = egui::Context::default();
        let mut worse = Vec::new();
        for preset in crate::look::PRESETS.iter() {
            crate::theme::set_custom_look(&preset.look);
            for light in [false, true] {
                crate::theme::apply(&ctx, light);
                let t = Tokens::current();
                let grounds =
                    [(page_fill(), t.panel_bg2), (band_fill(t.panel_bg, t.text_dim), t.panel_bg), (band_fill(t.window_bg, t.text), t.window_bg)];
                for (fill, own) in grounds {
                    let [now, before] = [fill, own].map(|fill| crate::theme::contrast_ratio(t.text, fill));
                    if now < before.min(4.5) {
                        worse.push(format!("{}, light {light}: {now:.2} instead of {before:.2}", preset.id));
                    }
                }
            }
        }
        crate::theme::set_custom_look(&crate::look::CustomLook::default());
        crate::theme::apply(&ctx, false);
        assert!(worse.is_empty(), "{worse:?}");
    }

    /// A number in the counters' colour reads on a field, in both themes.
    #[test]
    fn a_number_reads_on_its_field() {
        let _palette = crate::theme::lock_test_palette();
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
            app.ui.theme = mode;
            app.ui.show_preferences = true;
            app.ui.preferences_page = PreferencesPage::Editing;
            let mut h =
                Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1280.0, 1000.0)).build_ui_state(
                    |ui, app: &mut SoundApp| {
                        app.logic(ui.ctx());
                        show(app, ui.ctx());
                    },
                    app,
                );
            for _ in 0..4 {
                let ctx = h.ctx.clone();
                h.state_mut().before_input(&ctx, &egui::RawInput::default());
                h.step();
            }
            let ink = h.output().shapes.iter().find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text() == "64" => {
                    let own = text.galley.job.sections.first().map(|sec| sec.format.color).filter(|c| *c != egui::Color32::PLACEHOLDER);
                    Some(text.override_text_color.or(own).unwrap_or(text.fallback_color))
                }
                _ => None,
            });
            let ratio = crate::theme::contrast_ratio(ink.expect("the number"), Tokens::current().slot_bg);
            assert!(ratio >= 4.5, "{mode:?}: {ink:?} is {ratio:.2} to 1");
        }
    }

    #[test]
    fn search_highlights_matching_checkbox_captions_in_dark_and_light_themes() {
        let _palette = crate::theme::lock_test_palette();
        let text_color = |shapes: &[egui::epaint::ClippedShape], wanted: &str| -> egui::Color32 {
            shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Text(text) if text.galley.text() == wanted => {
                        let section = text.galley.job.sections.first().map(|sec| sec.format.color).unwrap_or(egui::Color32::PLACEHOLDER);
                        Some(if section == egui::Color32::PLACEHOLDER { text.fallback_color } else { section })
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing painted text {wanted:?}"))
        };

        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
            app.ui.theme = mode;
            app.ui.show_preferences = true;
            app.ui.preferences_page = PreferencesPage::Midi;
            let mut h =
                Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1280.0, 1000.0)).build_ui_state(
                    |ui, app: &mut SoundApp| {
                        app.logic(ui.ctx());
                        show(app, ui.ctx());
                    },
                    app,
                );
            let step = |h: &mut Harness<'_, SoundApp>, n: usize| {
                for _ in 0..n {
                    let ctx = h.ctx.clone();
                    h.state_mut().before_input(&ctx, &egui::RawInput::default());
                    h.step();
                }
            };
            step(&mut h, 4);
            let normal_midi = text_color(&h.output().shapes, "MIDI Notes and Controllers");
            let t = Tokens::current();

            h.state_mut().preferences.search = "MIDI".into();
            step(&mut h, 4);
            let matched_checkbox = text_color(&h.output().shapes, "MIDI Notes and Controllers");
            let matched_offset = text_color(&h.output().shapes, "Global MIDI Playback Offset");
            assert_eq!(matched_checkbox, matched_offset, "{mode:?}: checkbox should match Global MIDI Playback Offset");
            assert_eq!(matched_checkbox, t.meter_yellow, "{mode:?}: checkbox should use the search highlight colour");
            assert_ne!(matched_checkbox, normal_midi, "{mode:?}: highlighted checkbox should differ from unmatched text");
            let before = h.state().preferences.draft.unwrap().midi_note_compensation;
            h.get_by_label("MIDI Notes and Controllers").click();
            step(&mut h, 3);
            assert_ne!(h.state().preferences.draft.unwrap().midi_note_compensation, before, "{mode:?}: highlighted MIDI checkbox still toggles");

            h.state_mut().preferences.search.clear();
            h.state_mut().ui.preferences_page = PreferencesPage::Operation;
            step(&mut h, 4);
            let normal_loop = text_color(&h.output().shapes, "Create New Playlists when Loop Recording");

            h.state_mut().preferences.search = "Loop Recording".into();
            step(&mut h, 4);
            let matched_loop = text_color(&h.output().shapes, "Create New Playlists when Loop Recording");
            assert_eq!(matched_loop, t.meter_yellow, "{mode:?}: Loop Recording checkbox should use the search highlight colour");
            assert_ne!(matched_loop, normal_loop, "{mode:?}: highlighted Loop Recording checkbox should differ from unmatched text");
            let before = h.state().preferences.draft.unwrap().loop_record_new_playlists;
            h.get_by_label("Create New Playlists when Loop Recording").click();
            step(&mut h, 3);
            assert_ne!(
                h.state().preferences.draft.unwrap().loop_record_new_playlists,
                before,
                "{mode:?}: highlighted Loop Recording checkbox still toggles"
            );
        }
    }
}
