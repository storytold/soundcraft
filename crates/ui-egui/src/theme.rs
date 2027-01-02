//! Design tokens. Colours were chosen by eye to give a dark, studio-style look; they are ours.

use craft_theme::{
    Appearance, ColorToken, ColorTokens, Contrast, ContrastIntent, Mode, ModePins, ModeSeeds, Pins, Rgba, SeedOverrides, Seeds, Size, Status,
    TextSize, ThemeDef, ThemeId, Variants,
};
use egui::class::HasClasses;
use egui::widget_style::{ButtonStyle, CheckboxStyle, StyleArgs, TextEditStyle, WidgetState};
use egui::{Color32, FontFamily, FontId};
use soundcraft_model::EditMode;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, PoisonError, RwLock};

/// Whether the Light palette is active. Dark is the default (the incumbent is dark-only).
static LIGHT_THEME: AtomicBool = AtomicBool::new(false);

/// Unit tests that change or read the process-wide palette must own it until their assertions
/// finish. The lock is re-entrant per thread, so a test may hold it and still build apps
/// (`SoundApp::new` takes it too) without deadlocking itself.
#[cfg(test)]
pub(crate) fn lock_test_palette() -> TestPaletteGuard {
    TestPaletteGuard::acquire()
}

/// RAII handle for the re-entrant, per-thread test palette lock; see [`lock_test_palette`].
#[cfg(test)]
pub(crate) struct TestPaletteGuard;

#[cfg(test)]
impl TestPaletteGuard {
    fn acquire() -> Self {
        palette_lock::acquire();
        Self
    }
}

#[cfg(test)]
impl Drop for TestPaletteGuard {
    fn drop(&mut self) {
        palette_lock::release();
    }
}

#[cfg(test)]
mod palette_lock {
    use std::cell::{Cell, RefCell};
    use std::sync::{Mutex, MutexGuard, PoisonError};

    static PALETTE: Mutex<()> = Mutex::new(());

    thread_local! {
        /// How many guards this thread holds; the OS lock is taken on 0→1 and released on 1→0.
        static DEPTH: Cell<usize> = const { Cell::new(0) };
        static GUARD: RefCell<Option<MutexGuard<'static, ()>>> = const { RefCell::new(None) };
    }

    pub(super) fn acquire() {
        DEPTH.with(|depth| {
            if depth.get() == 0 {
                GUARD.with(|guard| *guard.borrow_mut() = Some(PALETTE.lock().unwrap_or_else(PoisonError::into_inner)));
            }
            depth.set(depth.get() + 1);
        });
    }

    pub(super) fn release() {
        DEPTH.with(|depth| {
            let left = depth.get().saturating_sub(1);
            depth.set(left);
            if left == 0 {
                GUARD.with(|guard| *guard.borrow_mut() = None);
            }
        });
    }
}

/// The Appearance setting (`ui.theme {mode}`). Dark by default; System and Light are opt-in.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    System,
    Light,
    #[default]
    Dark,
}

impl ThemeMode {
    pub const ALL: [Self; 3] = [Self::Dark, Self::Light, Self::System];

    pub const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }

    /// The id used in `ui.theme {"mode": …}` and in the saved UI prefs.
    pub const fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|m| m.id().eq_ignore_ascii_case(s.trim()))
    }
}

/// The small joined keys inside the counter panels, dimmer than the toolbar's other keys: the faces and what is on them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PanelKeyTokens {
    /// Around the keys, and between them.
    pub line: Color32,
    /// Off: the face, then the ink. As in the pairs below.
    pub off: [Color32; 2],
    pub on: [Color32; 2],
    /// The keys that clear every solo, mute and freeze, while there is one.
    pub solo: [Color32; 2],
    pub mute: [Color32; 2],
    pub freeze: [Color32; 2],
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tokens {
    pub window_bg: Color32,
    pub panel_bg: Color32,
    pub panel_bg2: Color32,
    pub toolbar_bg: Color32,
    pub toolbar_group: Color32,
    pub border: Color32,
    pub border_light: Color32,
    /// The lit top/left edge of raised panels: track headers and Mix strips.
    pub edge_light: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub text_dark: Color32,
    pub header_text: Color32,
    pub counter_bg: Color32,
    pub counter_text: Color32,
    pub counter_label: Color32,
    /// A value and its label straight on a toolbar box (`toolbar_group`): Grid, Nudge, count-off and tempo.
    pub group_text: Color32,
    pub group_label: Color32,
    pub accent: Color32,
    pub accent_dark: Color32,
    /// Text and marks on a selected item filled with `accent`: a picked row, chip, tile or list line.
    pub on_selection: Color32,
    pub mode_on: Color32,
    pub mode_on_text: Color32,
    pub mode_off_text: Color32,
    /// The Play key while playing and the mark on it, and the Record key while recording.
    pub play_on: Color32,
    pub play_on_mark: Color32,
    pub record_on: Color32,
    pub button: Color32,
    pub button_hi: Color32,
    pub button_border: Color32,
    pub name_field: Color32,
    pub name_field_sel: Color32,
    pub ruler_bg: Color32,
    pub ruler_label_bg: Color32,
    pub ruler_text: Color32,
    pub ruler_tick: Color32,
    pub tempo_ruler: Color32,
    pub meter_ruler: Color32,
    pub marker_ruler: Color32,
    /// The small readouts and the clip gain fader (see [`ReadoutColours`]).
    pub readouts: ReadoutColours,
    /// The label on a clip whose file is missing, and its text.
    pub missing: Color32,
    pub missing_text: Color32,
    /// The unlit dot on a track's Record button, from its top to its bottom.
    pub rec_light: Color32,
    pub rec_deep: Color32,
    /// The surround panner and the Renderer window, the Score Editor's page, and what surrounds the video picture.
    pub surround: SurroundColours,
    pub score: ScoreColours,
    pub video: VideoColours,
    /// The rulers' own colours: the tempo flags, the tempo graph and the chords row (see [`RulerColours`]).
    pub rulers: RulerColours,
    pub playlist_bg: Color32,
    pub playlist_alt: Color32,
    pub grid_line: Color32,
    pub bar_line: Color32,
    /// The neutral veil over empty lane inside a time selection on a selected track.
    pub selection_veil: Color32,
    /// The 1 px edge around a time selection on a selected track; it contrasts with the lane.
    pub selection_edge: Color32,
    /// The 1 px line just inside `selection_edge`, in the opposite tone, so one of the two reads on
    /// any clip body: on the dark theme the inner line is the dark one, on the light theme the
    /// edge is.
    pub selection_edge_inner: Color32,
    pub playhead: Color32,
    pub insertion: Color32,
    /// The playback line while the transport runs without recording: a mid grey, set well apart
    /// from `insertion` (the edit cursor stands beside it while playing) in both themes.
    pub playback: Color32,
    pub solo: Color32,
    pub mute: Color32,
    /// The name of a muted send, on its slot.
    pub muted_send: Color32,
    pub rec: Color32,
    pub input: Color32,
    pub auto_read: Color32,
    pub auto_write: Color32,
    pub auto_touch: Color32,
    pub auto_latch: Color32,
    /// Write, Touch and Latch while the pointer is on their selector, whose face is lighter then.
    pub auto_write_hover: Color32,
    pub auto_touch_hover: Color32,
    pub auto_latch_hover: Color32,
    pub meter_green: Color32,
    pub meter_yellow: Color32,
    pub meter_red: Color32,
    pub fader_track: Color32,
    pub strip_bg: Color32,
    pub strip_section: Color32,
    /// The dark parts of a strip in Light. Without them those parts take the strip's own colours: see [`Tokens::rack`].
    pub dark_rack: Option<RackColours>,
    pub slot_bg: Color32,
    pub automation_line: Color32,
    /// Menu bar background.
    pub menu_bar: Color32,
    /// Outline of toolbar groups.
    pub group_border: Color32,
    /// Edit-mode cell, not selected.
    pub mode_off: Color32,
    /// Edit-mode cell, selected: one colour per mode so the active mode reads at a glance
    /// (see [`Tokens::edit_mode_on`]). The label on them is `mode_on_text`.
    pub mode_shuffle: Color32,
    pub mode_spot: Color32,
    pub mode_slip: Color32,
    pub mode_grid: Color32,
    pub mode_grid_relative: Color32,
    /// Counter-panel toggle (Grid), off.
    pub counter_off: Color32,
    pub panel_keys: PanelKeyTokens,
    /// Outline of the counter panels.
    pub counter_border: Color32,
    /// Divider inside the counter panels.
    pub counter_rule: Color32,
    /// Smart-tool bracket, off.
    pub tool_bracket_off: Color32,
    /// Selected row in the Tracks, Groups and Clips lists.
    pub row_selected: Color32,
    /// Track-visible dot in the Tracks list.
    pub visible_dot: Color32,
    /// Big Counter background.
    pub big_counter_bg: Color32,
    /// Mix-window strip, selected.
    pub strip_selected: Color32,
    /// Marker names on the marker ruler.
    pub marker_text: Color32,
    /// Alternate-playlist lanes.
    pub playlist_lane: Color32,
    /// The ground of the waveforms in the sampler, impulse and Workspace displays.
    pub waveform_ground: Color32,
    /// Universe overview background.
    pub universe_bg: Color32,
    /// Universe visible-area outline.
    pub universe_view: Color32,
    /// Meter background.
    pub meter_bg: Color32,
    /// Meter clip indicator, not clipped.
    pub meter_clip_off: Color32,
    /// Pan knob body.
    pub knob_bg: Color32,
    /// Pan knob outline.
    pub knob_ring: Color32,
    /// Pan knob pointer.
    pub knob_pointer: Color32,
    /// Mix-window section captions (INSERTS A-E, I/O…).
    pub section_label: Color32,
    /// An Edit window track header, and in Light the bar its name sits on with the name's ink. Dark has no bar: it is
    /// the header's own colour.
    pub track_head: Color32,
    pub name_bar: Color32,
    pub name_bar_text: Color32,
    /// The name on the selected plate.
    pub name_sel_text: Color32,
    /// The Edit window's track columns: their ground, the lines around them, an empty slot, the marks and letters on it,
    /// and the row of titles.
    pub column_bg: Color32,
    pub column_line: Color32,
    pub column_slot: Color32,
    pub column_mark: Color32,
    pub column_text: Color32,
    pub column_title_bg: Color32,
    pub column_title_text: Color32,
    /// The comments column's field while it is not edited.
    pub comment_bg: Color32,
    /// Plugin slots, as Pro Tools draws them: the well they sit in, an empty slot, a used slot's
    /// face (top, bottom), a bypassed one's, and the dots, letters and arrows on them.
    pub slot_well: Color32,
    pub slot_empty: Color32,
    pub slot_face: [Color32; 2],
    /// The face of a used insert, send or instrument slot, top and bottom: quieter than the other keys on a dark
    /// strip, so a full chain doesn't glare.
    pub insert_face: [Color32; 2],
    /// The marker behind a pre-fader send letter or under its compact arrow.
    pub slot_pre_fader: Color32,
    pub slot_bypassed: [Color32; 2],
    pub slot_mark: Color32,
    /// CleanQ's editor: its own ground and band colours (see [`CleanQColours`]).
    pub cleanq: CleanQColours,
    /// The MIDI Editor's Fretboard view: the neck's wood, its metal fret wires, the strings, the
    /// pearl inlays and nut, the marker of a note written in the clip with its label, and the
    /// cursor's marker with its label.
    pub fretboard: Color32,
    pub fret_wire: Color32,
    pub fret_string: Color32,
    pub fret_inlay: Color32,
    pub fret_note: Color32,
    pub fret_note_text: Color32,
    pub fret_cursor: Color32,
    pub fret_cursor_text: Color32,
    /// The outline of an idle control on a panel, quieter than text but still 3:1 on `panel_bg2`.
    pub control_outline: Color32,
    /// The MIDI Editor's notes when they are colored by velocity, from the softest to the loudest.
    pub midi_velocity: [Color32; 4],
    /// The same colored by pitch (the first twelve, from C) and by MIDI channel.
    pub midi_notes: [Color32; 16],
    /// The MIDI Editor's piano roll.
    pub midi: MidiRollTokens,
    /// EQ 7-Band's bands, low to high: a band's circle and area on the graph and its knobs are one colour. `text_on`
    /// gives the text on them.
    pub eq_bands: [Color32; 7],
}

/// The colours of the small readouts beside a track and of the clip gain fader, which are dark in both modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReadoutColours {
    /// A track header's volume and pan readout: its edge, ground and text, the line between its rows and a row
    /// under the pointer or with the keyboard focus.
    pub edge: Color32,
    pub ground: Color32,
    pub text: Color32,
    pub rule: Color32,
    pub hover: Color32,
    /// A send's small level icon: its ground and the part the level fills.
    pub level: Color32,
    pub level_fill: Color32,
    /// The marks of a track's timebase: ticks and samples.
    pub ticks: Color32,
    pub samples: Color32,
    /// The clip gain fader: its panel and edge, the mark at 0 dB, and its cap and edge.
    pub fader_panel: Color32,
    pub fader_panel_edge: Color32,
    pub fader_zero: Color32,
    pub fader_cap: Color32,
    pub fader_cap_edge: Color32,
}

impl ReadoutColours {
    pub const DARK: ReadoutColours = ReadoutColours {
        edge: Color32::from_gray(15),
        ground: Color32::BLACK,
        text: Color32::from_rgb(104, 220, 120),
        rule: Color32::from_gray(35),
        hover: Color32::from_gray(38),
        level: Color32::from_rgb(36, 38, 8),
        level_fill: Color32::from_rgb(51, 49, 11),
        ticks: Color32::from_rgb(86, 172, 103),
        samples: Color32::from_rgb(100, 184, 249),
        fader_panel: Color32::from_rgb(38, 38, 40),
        fader_panel_edge: Color32::from_rgb(10, 10, 10),
        fader_zero: Color32::from_rgb(150, 150, 150),
        fader_cap: Color32::from_rgb(210, 210, 210),
        fader_cap_edge: Color32::from_rgb(20, 20, 20),
    };

    /// The same as Dark: they are dark in both modes.
    pub const LIGHT: ReadoutColours = Self::DARK;
}

/// What a fader, its scales and a pan knob take from the ground they stand on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FaderColours {
    /// The numbers and ticks of the scales.
    pub text: Color32,
    /// The slot the cap runs in.
    pub slot: Color32,
    /// The lit part of the arc round a pan knob.
    pub arc: Color32,
}

/// The colours of a Mix strip. The sections from the preamp down to the automation mode and the name are dark in Light
/// too, as the Edit window's track columns are, and the fader and pan controls between them stand on a mid grey.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RackColours {
    /// What they stand on, and what is written on it: the name and the letters of empty slots.
    pub ground: Color32,
    pub text: Color32,
    /// The panel of a section, and its caption.
    pub panel: Color32,
    pub caption: Color32,
    /// An empty insert or send slot, an empty instrument slot on its panel, and the marks on them.
    pub slot: Color32,
    pub panel_slot: Color32,
    pub mark: Color32,
    /// The comments box.
    pub comments: Color32,
    /// What the fader and pan controls stand on, and their colours there.
    pub body: Color32,
    pub fader: FaderColours,
}

impl RackColours {
    pub const LIGHT: RackColours = RackColours {
        ground: Color32::from_rgb(50, 50, 50),
        text: Color32::from_rgb(236, 236, 236),
        panel: Color32::from_rgb(40, 40, 40),
        caption: Color32::from_rgb(226, 226, 226),
        slot: Color32::from_rgb(70, 70, 70),
        panel_slot: Color32::from_rgb(70, 70, 70),
        mark: Color32::from_rgb(168, 168, 168),
        comments: Self::LIGHT_BODY,
        body: Self::LIGHT_BODY,
        fader: FaderColours { text: Color32::from_rgb(246, 246, 246), slot: Color32::from_rgb(30, 30, 30), arc: Color32::from_rgb(140, 240, 155) },
    };
    /// One grey for the comments box and the fader's part of the strip.
    const LIGHT_BODY: Color32 = Color32::from_rgb(112, 112, 112);
}

/// The colours of the surround panner and of the Renderer window's room, which are dark in both modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SurroundColours {
    /// The panner: its ground, edge and grid, the mark for the front, ear-level and height speakers, the puck, the
    /// spread round it and its edge, and the rails of the sliders below.
    pub panner: Color32,
    pub panner_edge: Color32,
    pub panner_grid: Color32,
    pub front: Color32,
    pub speaker_mark: Color32,
    pub height_mark: Color32,
    pub puck: Color32,
    pub spread: Color32,
    pub spread_edge: Color32,
    pub rail: Color32,
    /// The room: its ground, the rings of ear-level and height speakers, and its text.
    pub room: Color32,
    pub ring: Color32,
    pub height_ring: Color32,
    pub text: Color32,
    /// A speaker in the room when silent and at full level, its edge and its name.
    pub speaker: Color32,
    pub speaker_loud: Color32,
    pub speaker_edge: Color32,
    pub speaker_text: Color32,
    /// An object in the room and its name.
    pub object: Color32,
    pub object_text: Color32,
}

impl SurroundColours {
    pub const DARK: SurroundColours = SurroundColours {
        panner: Color32::from_rgb(14, 18, 22),
        panner_edge: Color32::from_rgb(70, 74, 80),
        panner_grid: Color32::from_rgb(38, 44, 50),
        front: Color32::from_rgb(90, 110, 130),
        speaker_mark: Color32::from_rgb(170, 170, 176),
        height_mark: Color32::from_rgb(150, 150, 170),
        puck: Color32::from_rgb(104, 220, 120),
        spread: Color32::from_rgba_unmultiplied_const(80, 160, 230, 28),
        spread_edge: Color32::from_rgb(70, 130, 190),
        rail: Color32::from_rgb(24, 26, 30),
        room: Color32::from_rgb(16, 19, 23),
        ring: Color32::from_rgb(60, 68, 78),
        height_ring: Color32::from_rgb(44, 50, 58),
        text: Color32::from_rgb(178, 178, 180),
        speaker: Color32::from_rgb(40, 90, 70),
        speaker_loud: Color32::from_rgb(100, 230, 110),
        speaker_edge: Color32::from_rgb(150, 160, 170),
        speaker_text: Color32::WHITE,
        object: Color32::from_rgb(240, 180, 60),
        object_text: Color32::from_rgb(240, 200, 120),
    };

    /// The same as Dark, but for the puck: they are dark in both modes.
    pub const LIGHT: SurroundColours = SurroundColours { puck: Color32::from_rgb(18, 108, 40), ..Self::DARK };

    /// A speaker's colour at `level`, 0 to 1.
    pub fn speaker_at(&self, level: f32) -> Color32 {
        let mix = |quiet: u8, loud: u8| (f32::from(quiet) + (f32::from(loud) - f32::from(quiet)) * level) as u8;
        let (a, b) = (self.speaker, self.speaker_loud);
        Color32::from_rgb(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()))
    }
}

/// The colours of the Score Editor's page, which is paper in both modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScoreColours {
    pub paper: Color32,
    /// The staves, clefs and notes.
    pub ink: Color32,
    pub bar_number: Color32,
}

impl ScoreColours {
    pub const DARK: ScoreColours =
        ScoreColours { paper: Color32::from_rgb(246, 243, 236), ink: Color32::from_rgb(20, 20, 24), bar_number: Color32::from_rgb(120, 110, 100) };

    /// The same as Dark: paper is light in both modes.
    pub const LIGHT: ScoreColours = Self::DARK;
}

/// The colours around the picture in the Video window, the Video Universe window and a Video track, which are dark in
/// both modes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoColours {
    /// A message in place of the picture, and one in the Video Universe window.
    pub message: Color32,
    pub status: Color32,
    /// A frame that is still loading, on a Video track.
    pub thumb: Color32,
    /// The Video Universe window: its ground, a clip, the part the Edit window shows, and the playhead.
    pub strip: Color32,
    pub strip_clip: Color32,
    pub view: Color32,
    pub playhead: Color32,
}

impl VideoColours {
    pub const DARK: VideoColours = VideoColours {
        message: Color32::from_gray(170),
        status: Color32::from_gray(150),
        thumb: Color32::from_rgb(24, 24, 26),
        strip: Color32::from_rgb(14, 14, 15),
        strip_clip: Color32::from_rgb(30, 30, 34),
        view: Color32::from_rgb(230, 200, 80),
        playhead: Color32::from_rgb(240, 240, 240),
    };

    /// The same as Dark: they are dark in both modes.
    pub const LIGHT: VideoColours = Self::DARK;
}

/// The colours of the rulers that keep a look of their own.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RulerColours {
    /// The flag at each tempo change on the tempo ruler.
    pub tempo_flag: Color32,
    /// The tempo graph's ground, its line and points, and the tempos at its top and bottom.
    pub tempo_graph: Color32,
    pub tempo_graph_line: Color32,
    pub tempo_graph_text: Color32,
    /// The chords row's ground.
    pub chords: Color32,
}

impl RulerColours {
    pub const DARK: RulerColours = RulerColours {
        tempo_flag: Color32::from_rgb(220, 60, 50),
        tempo_graph: Color32::from_rgb(24, 40, 32),
        tempo_graph_line: Color32::from_rgb(140, 230, 160),
        tempo_graph_text: Color32::from_rgb(120, 160, 130),
        chords: Color32::from_rgb(40, 56, 60),
    };

    /// The same as Dark: these rows are dark in both modes.
    pub const LIGHT: RulerColours = Self::DARK;
}

/// Hues for the MIDI Editor's notes, ordered so that neighbours differ, on the dark roll.
const MIDI_NOTES: [Color32; 16] = [
    Color32::from_rgb(240, 98, 88),
    Color32::from_rgb(96, 190, 236),
    Color32::from_rgb(246, 166, 62),
    Color32::from_rgb(128, 138, 248),
    Color32::from_rgb(238, 222, 84),
    Color32::from_rgb(196, 122, 240),
    Color32::from_rgb(158, 214, 78),
    Color32::from_rgb(244, 118, 186),
    Color32::from_rgb(70, 194, 118),
    Color32::from_rgb(206, 138, 96),
    Color32::from_rgb(64, 206, 192),
    Color32::from_rgb(188, 176, 236),
    Color32::from_rgb(214, 214, 214),
    Color32::from_rgb(150, 160, 104),
    Color32::from_rgb(250, 186, 166),
    Color32::from_rgb(140, 156, 176),
];
const MIDI_VELOCITY: [Color32; 4] =
    [Color32::from_rgb(84, 126, 232), Color32::from_rgb(76, 200, 132), Color32::from_rgb(240, 212, 70), Color32::from_rgb(250, 84, 58)];
/// The same hues in ink dark enough for the light roll.
const MIDI_NOTES_LIGHT: [Color32; 16] = [
    Color32::from_rgb(184, 38, 32),
    Color32::from_rgb(20, 104, 156),
    Color32::from_rgb(156, 86, 0),
    Color32::from_rgb(72, 78, 196),
    Color32::from_rgb(118, 104, 0),
    Color32::from_rgb(136, 56, 188),
    Color32::from_rgb(70, 114, 8),
    Color32::from_rgb(176, 40, 118),
    Color32::from_rgb(12, 118, 60),
    Color32::from_rgb(138, 80, 44),
    Color32::from_rgb(0, 114, 108),
    Color32::from_rgb(104, 92, 158),
    Color32::from_rgb(94, 94, 94),
    Color32::from_rgb(94, 102, 50),
    Color32::from_rgb(166, 82, 66),
    Color32::from_rgb(72, 90, 116),
];
const MIDI_VELOCITY_LIGHT: [Color32; 4] =
    [Color32::from_rgb(44, 84, 188), Color32::from_rgb(12, 118, 68), Color32::from_rgb(134, 100, 0), Color32::from_rgb(188, 40, 24)];

/// Colours of the MIDI Editor's piano roll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MidiRollTokens {
    /// Rows of white and black keys when no scale is highlighted.
    pub row_white: Color32,
    pub row_black: Color32,
    /// Rows of pitches in the highlighted scale, and outside it: neutral greys, so any track colour
    /// reads on them, a mild difference that is not the only signal.
    pub row_in_scale: Color32,
    pub row_out_scale: Color32,
    /// The strip marking each in-scale row and the line under the root's rows (at least 3:1
    /// against the rows they are drawn on).
    pub scale_mark: Color32,
    pub key_white: Color32,
    pub key_black: Color32,
    /// Note names on white and black keys.
    pub key_label: Color32,
    pub key_label_on_black: Color32,
    /// The line under each C, and the grid's beat and bar lines.
    pub octave_line: Color32,
    pub grid_line: Color32,
    pub bar_line: Color32,
    /// The velocity lane's background.
    pub lane_bg: Color32,
    /// Selected notes and velocity stems, and every note's outline.
    pub note_selected: Color32,
    pub note_outline: Color32,
}

/// The colours of CleanQ's editor. Its graph and cards keep a look of their own, so they have their
/// own tokens; the Light set keeps the same roles with ink dark enough for a light ground.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CleanQColours {
    /// The editor's ground.
    pub ground: Color32,
    /// The top bar's gradient, top and bottom, and its lit and shaded edges.
    pub bar: [Color32; 2],
    pub bar_edge: [Color32; 2],
    /// The boxes in the bar (Out) and the value fields.
    pub panel: Color32,
    pub field: Color32,
    /// The band card's ground and edge.
    pub card: Color32,
    pub card_edge: Color32,
    pub border: Color32,
    pub border_hover: Color32,
    /// The accent (the Q of the title, a lit button) and the ink on it.
    pub accent: Color32,
    pub on_accent: Color32,
    /// Bypass and polarity when lit, the solo ring and the warnings.
    pub warn: Color32,
    pub text_bright: Color32,
    pub text_dim: Color32,
    pub text_faint: Color32,
    /// The remove button's cross while hovered.
    pub danger: Color32,
    /// The graph's ground, from the bottom to the top.
    pub graph: [Color32; 3],
    /// The graph's grid lines and their labels (the lines take a share of it).
    pub grid: Color32,
    /// The summed curve.
    pub sum: Color32,
    /// The band colours, in turn by band number.
    pub bands: [Color32; 8],
    /// The marks of the places: Stereo, Left, Right, Mid, Side.
    pub places: [Color32; 5],
}

impl CleanQColours {
    const fn hex(v: u32) -> Color32 {
        Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
    }

    pub const DARK: CleanQColours = CleanQColours {
        ground: Self::hex(0x101317),
        bar: [Self::hex(0x1C2128), Self::hex(0x161A1F)],
        bar_edge: [Self::hex(0x262C34), Self::hex(0x06080A)],
        panel: Self::hex(0x12161B),
        field: Self::hex(0x0E1115),
        card: Self::hex(0x14181D),
        card_edge: Self::hex(0x2F3842),
        // Control edges at 3:1 on the field and the surfaces around it.
        border: Self::hex(0x657383),
        border_hover: Self::hex(0x8A98A8),
        accent: Self::hex(0x5ED1FF),
        on_accent: Self::hex(0x08121A),
        warn: Self::hex(0xFFD166),
        text_bright: Self::hex(0xEEF1F4),
        text_dim: Self::hex(0x8FA1B3),
        // Lighter than the FreeDAWm version's faint grey, for 4.5:1 on the ground.
        text_faint: Self::hex(0x8893A0),
        danger: Self::hex(0xFFB4B4),
        graph: [Self::hex(0x1A2530), Self::hex(0x12161B), Self::hex(0x0D1013)],
        grid: Self::hex(0xFFFFFF),
        sum: Self::hex(0xF3F6F8),
        bands: [
            Self::hex(0x5ED1FF),
            Self::hex(0xFF7A59),
            Self::hex(0x8DFF8A),
            Self::hex(0xFFD166),
            Self::hex(0xD38CFF),
            Self::hex(0xFF6FB1),
            Self::hex(0x5EFFD4),
            Self::hex(0xFFA94D),
        ],
        places: [Self::hex(0xF3F6F8), Self::hex(0x5EA8FF), Self::hex(0xFF6B6B), Self::hex(0x7BE0B0), Self::hex(0xC9A2FF)],
    };

    pub const LIGHT: CleanQColours = CleanQColours {
        ground: Self::hex(0xE9EDF1),
        bar: [Self::hex(0xF4F6F8), Self::hex(0xE2E6EB)],
        bar_edge: [Self::hex(0xFFFFFF), Self::hex(0xB8C1CB)],
        panel: Self::hex(0xF7F8FA),
        field: Self::hex(0xFFFFFF),
        card: Self::hex(0xFBFCFD),
        card_edge: Self::hex(0x9AA6B2),
        border: Self::hex(0x6F7B88),
        border_hover: Self::hex(0x4E5966),
        accent: Self::hex(0x006D99),
        on_accent: Self::hex(0xFFFFFF),
        // Dark enough for 4.5:1 as text on the graph's lightest-to-darkest ground.
        warn: Self::hex(0x8A5100),
        text_bright: Self::hex(0x14181D),
        text_dim: Self::hex(0x3F4A56),
        text_faint: Self::hex(0x505B67),
        danger: Self::hex(0xB3261E),
        graph: [Self::hex(0xD5DEE7), Self::hex(0xE6EBF0), Self::hex(0xF3F5F8)],
        grid: Self::hex(0x14181D),
        sum: Self::hex(0x14181D),
        bands: [
            Self::hex(0x006D99),
            Self::hex(0xC8401A),
            Self::hex(0x2B7A27),
            Self::hex(0x8F6800),
            Self::hex(0x7E36B8),
            Self::hex(0xB82A68),
            Self::hex(0x0B7A65),
            Self::hex(0xB25A08),
        ],
        places: [Self::hex(0x2A2F35), Self::hex(0x2D63C2), Self::hex(0xC23535), Self::hex(0x1C7A4F), Self::hex(0x7346BD)],
    };
}

impl Tokens {
    /// An inactive track's name while it is selected: dimmed, but still readable on its plate.
    pub fn name_sel_inactive(&self) -> Color32 {
        self.name_sel_text.lerp_to_gamma(self.name_field_sel, 0.15)
    }

    /// The fill and the text of the main timebase ruler: its row is lit, and its text stands out more than the others'.
    pub fn main_ruler(&self) -> (Color32, Color32) {
        let fill = self.ruler_bg.lerp_to_gamma(self.text, 0.12);
        // Custom colours can have dark numbers beside light text, and the mix of the two reads on neither.
        (fill, legible(self.ruler_text.lerp_to_gamma(self.text, 0.45), &[fill], 4.5))
    }

    /// Text drawn on a coloured fill (the accent, a category colour): of the theme's text colours, the one that
    /// reads best on it.
    pub fn text_on(&self, fill: Color32) -> Color32 {
        let mut best = self.text;
        for c in [self.text_dark, self.mode_on_text] {
            if contrast_ratio(c, fill) > contrast_ratio(best, fill) {
                best = c;
            }
        }
        best
    }

    /// `ink` for something drawn on a selected list row, or the text colour, black or white where the row colour hides `ink`:
    /// below `least` to 1 on the row, over a panel or in a window.
    pub fn on_row(&self, ink: Color32, least: f32) -> Color32 {
        let rows = [self.panel_bg, self.panel_bg2].map(|under| composite(self.row_selected, under));
        // A translucent colour counts as it looks on the row.
        let worst = |c: Color32| rows.map(|row| contrast_ratio(composite(c, row), row)).into_iter().fold(f32::INFINITY, f32::min);
        // The text colour comes first: dim text must not stand out more than normal text.
        let inks = [ink, self.text, Color32::BLACK, Color32::WHITE];
        // On a translucent row over panels far apart none may reach `least` on both: then the one that reads best.
        let best = || inks.into_iter().max_by(|a, b| worst(*a).total_cmp(&worst(*b)));
        inks.into_iter().find(|c| worst(*c) >= least).or_else(best).unwrap_or(ink)
    }

    /// The thumb of a scroll bar drawn on `bg`: `bg` mixed toward the text colour just far enough to read as a
    /// control (3:1), and further (4.5:1) while the pointer is on the bar or drags it (`active`). When custom colours
    /// leave the text too close to `bg`, it mixes toward the better of the theme's light and dark selection edges, or
    /// of black and white when neither of those is far enough. Both states mix toward the same colour.
    pub fn scroll_thumb(&self, bg: Color32, active: bool) -> Color32 {
        const REST: f32 = 3.0;
        const ACTIVE: f32 = 4.5;
        let mut ink = self.text;
        for pair in [[self.selection_edge, self.selection_edge_inner], [Color32::BLACK, Color32::WHITE]] {
            // Whatever the state is, so that hovering never switches the colour.
            if contrast_ratio(ink, bg) >= ACTIVE {
                break;
            }
            for c in pair {
                if contrast_ratio(c, bg) > contrast_ratio(ink, bg) {
                    ink = c;
                }
            }
        }
        let target = if active { ACTIVE } else { REST };
        // Halve toward the least mix that reaches the target.
        let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
        for _ in 0..8 {
            let mid = (lo + hi) / 2.0;
            if contrast_ratio(bg.lerp_to_gamma(ink, mid), bg) >= target { hi = mid } else { lo = mid }
        }
        bg.lerp_to_gamma(ink, hi)
    }

    /// The text of an error message on a window: the meter red, mixed toward the text colour just
    /// enough to read at 4.5:1 on `panel_bg2`.
    pub(crate) fn error_ink(&self) -> Color32 {
        (0..=20u8)
            .map(|i| self.meter_red.lerp_to_gamma(self.text, f32::from(i) / 20.0))
            .find(|c| contrast_ratio(*c, self.panel_bg2) >= 4.5)
            .unwrap_or(self.text)
    }

    /// The scroll gutter beside the Tracks and Groups lists: a step off the panel, toward the dim text.
    pub fn list_gutter(&self) -> Color32 {
        self.panel_bg.lerp_to_gamma(self.text_dim, 0.15)
    }

    pub const DARK: Tokens = Tokens {
        window_bg: Color32::from_rgb(30, 30, 30),
        panel_bg: Color32::from_rgb(37, 37, 38),
        panel_bg2: Color32::from_rgb(44, 44, 45),
        toolbar_bg: Color32::from_rgb(30, 30, 31),
        toolbar_group: Color32::from_rgb(24, 24, 25),
        border: Color32::from_rgb(14, 14, 14),
        border_light: Color32::from_rgb(64, 64, 66),
        edge_light: Color32::from_rgba_premultiplied(20, 20, 20, 20),
        text: Color32::from_rgb(214, 214, 214),
        text_dim: Color32::from_rgb(178, 178, 180),
        text_dark: Color32::from_rgb(8, 8, 8),
        header_text: Color32::from_rgb(196, 196, 198),
        counter_bg: Color32::from_rgb(4, 4, 4),
        counter_text: Color32::from_rgb(104, 220, 120),
        counter_label: Color32::from_rgb(200, 200, 200),
        group_text: Color32::from_rgb(104, 220, 120),
        group_label: Color32::from_rgb(200, 200, 200),
        accent: Color32::from_rgb(64, 132, 196),
        accent_dark: Color32::from_rgb(40, 92, 146),
        on_selection: Color32::from_rgb(16, 16, 16),
        mode_on: Color32::from_rgb(92, 196, 108),
        mode_on_text: Color32::from_rgb(10, 30, 12),
        mode_off_text: Color32::from_rgb(98, 196, 112),
        play_on: Color32::from_rgb(40, 90, 50),
        play_on_mark: Color32::from_rgb(120, 255, 140),
        record_on: Color32::from_rgb(110, 30, 30),
        button: Color32::from_rgb(58, 58, 60),
        button_hi: Color32::from_rgb(78, 78, 80),
        button_border: Color32::from_rgb(20, 20, 20),
        name_field: Color32::from_rgb(208, 208, 208),
        name_field_sel: Color32::from_rgb(255, 255, 255),
        ruler_bg: Color32::from_rgb(40, 40, 41),
        ruler_label_bg: Color32::from_rgb(40, 40, 41),
        ruler_text: Color32::from_rgb(150, 150, 152),
        ruler_tick: Color32::from_rgb(96, 96, 98),
        tempo_ruler: Color32::from_rgb(38, 100, 66),
        meter_ruler: Color32::from_rgb(36, 94, 122),
        marker_ruler: Color32::from_rgb(46, 46, 48),
        readouts: ReadoutColours::DARK,
        missing: Color32::from_rgb(190, 42, 38),
        missing_text: Color32::WHITE,
        rec_light: Color32::from_rgb(218, 112, 106),
        rec_deep: Color32::from_rgb(176, 76, 72),
        surround: SurroundColours::DARK,
        score: ScoreColours::DARK,
        video: VideoColours::DARK,
        rulers: RulerColours::DARK,
        playlist_bg: Color32::from_rgb(84, 84, 85),
        playlist_alt: Color32::from_rgb(91, 91, 92),
        grid_line: Color32::from_rgb(101, 101, 112),
        bar_line: Color32::from_rgb(128, 128, 154),
        selection_veil: Color32::from_rgba_premultiplied(20, 20, 20, 20),
        selection_edge: Color32::from_rgb(236, 236, 238),
        selection_edge_inner: Color32::from_rgb(16, 16, 18),
        playhead: Color32::from_rgb(232, 60, 50),
        insertion: Color32::from_rgb(255, 255, 255),
        playback: Color32::from_rgb(163, 163, 164),
        solo: Color32::from_rgb(222, 196, 52),
        mute: Color32::from_rgb(232, 148, 40),
        muted_send: Color32::from_rgb(232, 148, 40),
        rec: Color32::from_rgb(214, 52, 46),
        input: Color32::from_rgb(70, 170, 90),
        auto_read: Color32::from_rgb(136, 226, 150),
        auto_write: Color32::from_rgb(255, 150, 138),
        auto_touch: Color32::from_rgb(230, 170, 50),
        auto_latch: Color32::from_rgb(190, 160, 242),
        auto_write_hover: Color32::from_rgb(255, 172, 162),
        auto_touch_hover: Color32::from_rgb(240, 188, 84),
        auto_latch_hover: Color32::from_rgb(206, 182, 248),
        meter_green: Color32::from_rgb(60, 200, 80),
        meter_yellow: Color32::from_rgb(230, 210, 60),
        meter_red: Color32::from_rgb(230, 50, 40),
        fader_track: Color32::from_rgb(12, 12, 12),
        strip_bg: Color32::from_rgb(47, 47, 49),
        strip_section: Color32::from_rgb(36, 36, 37),
        dark_rack: None,
        slot_bg: Color32::from_rgb(28, 28, 29),
        automation_line: Color32::from_rgb(240, 240, 240),
        menu_bar: Color32::from_rgb(22, 22, 23),
        group_border: Color32::from_rgb(8, 8, 8),
        mode_off: Color32::from_rgb(20, 36, 22),
        mode_shuffle: Color32::from_rgb(246, 112, 102),
        mode_spot: Color32::from_rgb(236, 148, 38),
        mode_slip: Color32::from_rgb(92, 196, 108),
        mode_grid: Color32::from_rgb(86, 162, 238),
        mode_grid_relative: Color32::from_rgb(176, 134, 238),
        counter_off: Color32::from_rgb(30, 50, 32),
        panel_keys: PanelKeyTokens {
            line: Color32::from_rgb(28, 38, 30),
            off: [Color32::from_rgb(11, 18, 12), Color32::from_rgb(80, 154, 92)],
            on: [Color32::from_rgb(43, 99, 56), Color32::from_rgb(180, 245, 191)],
            solo: [Color32::from_rgb(55, 49, 15), Color32::from_rgb(230, 205, 72)],
            mute: [Color32::from_rgb(59, 38, 13), Color32::from_rgb(240, 160, 70)],
            freeze: [Color32::from_rgb(18, 41, 61), Color32::from_rgb(116, 185, 240)],
        },
        counter_border: Color32::from_rgb(50, 50, 50),
        counter_rule: Color32::from_rgb(40, 40, 40),
        tool_bracket_off: Color32::from_rgb(64, 64, 66),
        row_selected: Color32::from_rgb(52, 70, 96),
        visible_dot: Color32::from_rgb(200, 200, 200),
        big_counter_bg: Color32::from_rgb(0, 0, 0),
        strip_selected: Color32::from_rgb(55, 59, 65),
        marker_text: Color32::from_rgb(236, 236, 236),
        playlist_lane: Color32::from_rgb(30, 30, 31),
        waveform_ground: Color32::from_rgb(30, 30, 31),
        universe_bg: Color32::from_rgb(18, 18, 19),
        universe_view: Color32::from_rgb(255, 255, 255),
        meter_bg: Color32::from_rgb(8, 8, 8),
        meter_clip_off: Color32::from_rgb(60, 20, 20),
        knob_bg: Color32::from_rgb(26, 26, 28),
        knob_ring: Color32::from_rgb(150, 150, 154),
        knob_pointer: Color32::from_rgb(230, 230, 230),
        section_label: Color32::from_rgb(200, 200, 200),
        track_head: Color32::from_rgb(44, 44, 45),
        name_bar: Color32::from_rgb(44, 44, 45),
        name_bar_text: Color32::from_rgb(214, 214, 214),
        name_sel_text: Color32::from_rgb(8, 8, 8),
        column_bg: Color32::from_rgb(43, 43, 43),
        column_line: Color32::from_rgb(14, 14, 14),
        column_slot: Color32::from_rgb(39, 39, 39),
        column_mark: Color32::from_rgb(159, 159, 159),
        column_text: Color32::from_rgb(189, 189, 189),
        column_title_bg: Color32::from_rgb(44, 44, 45),
        column_title_text: Color32::from_rgb(200, 200, 200),
        comment_bg: Color32::from_rgb(43, 43, 43),
        slot_well: Color32::from_rgb(43, 43, 43),
        slot_empty: Color32::from_rgb(32, 32, 33),
        slot_face: [Color32::from_rgb(74, 74, 74), Color32::from_rgb(58, 58, 58)],
        insert_face: [Color32::from_rgb(56, 56, 56), Color32::from_rgb(44, 44, 44)],
        slot_pre_fader: Color32::from_rgb(132, 190, 231),
        slot_bypassed: [Color32::from_rgb(50, 72, 110), Color32::from_rgb(38, 57, 90)],
        slot_mark: Color32::from_rgb(159, 159, 159),
        cleanq: CleanQColours::DARK,
        fretboard: Color32::from_rgb(160, 112, 70),
        fret_wire: Color32::from_rgb(205, 207, 212),
        fret_string: Color32::from_rgb(232, 230, 222),
        fret_inlay: Color32::from_rgb(240, 236, 224),
        fret_note: Color32::from_rgb(24, 26, 32),
        fret_note_text: Color32::from_rgb(255, 255, 255),
        fret_cursor: Color32::from_rgb(236, 186, 40),
        fret_cursor_text: Color32::from_rgb(20, 20, 20),
        control_outline: Color32::from_rgb(120, 120, 123),
        midi_velocity: MIDI_VELOCITY,
        midi_notes: MIDI_NOTES,
        midi: MidiRollTokens {
            row_white: Color32::from_rgb(40, 40, 42),
            row_black: Color32::from_rgb(30, 30, 32),
            row_in_scale: Color32::from_rgb(44, 44, 48),
            row_out_scale: Color32::from_rgb(27, 27, 30),
            scale_mark: Color32::from_rgb(150, 150, 158),
            key_white: Color32::from_rgb(225, 225, 225),
            key_black: Color32::from_rgb(20, 20, 20),
            key_label: Color32::from_rgb(40, 40, 40),
            key_label_on_black: Color32::from_rgb(232, 232, 232),
            octave_line: Color32::from_rgb(64, 64, 68),
            grid_line: Color32::from_rgb(50, 50, 54),
            bar_line: Color32::from_rgb(80, 80, 86),
            lane_bg: Color32::from_rgb(28, 28, 30),
            note_selected: Color32::WHITE,
            note_outline: Color32::BLACK,
        },
        eq_bands: [
            Color32::from_rgb(163, 174, 189),
            Color32::from_rgb(169, 150, 245),
            Color32::from_rgb(85, 168, 247),
            Color32::from_rgb(63, 203, 176),
            Color32::from_rgb(240, 184, 73),
            Color32::from_rgb(247, 127, 99),
            Color32::from_rgb(211, 163, 187),
        ],
    };

    pub const LIGHT: Tokens = Tokens {
        window_bg: Color32::from_rgb(184, 186, 190),
        panel_bg: Color32::from_rgb(204, 206, 210),
        panel_bg2: Color32::from_rgb(216, 218, 222),
        toolbar_bg: Color32::from_rgb(194, 196, 200),
        toolbar_group: Color32::from_rgb(208, 210, 214),
        border: Color32::from_rgb(100, 103, 109),
        border_light: Color32::from_rgb(150, 153, 159),
        edge_light: Color32::from_rgba_premultiplied(150, 150, 150, 150),
        text: Color32::from_rgb(24, 25, 28),
        text_dim: Color32::from_rgb(68, 70, 76),
        text_dark: Color32::from_rgb(16, 17, 20),
        header_text: Color32::from_rgb(30, 32, 36),
        counter_bg: Color32::from_rgb(224, 226, 228),
        counter_text: Color32::from_rgb(14, 100, 36),
        counter_label: Color32::from_rgb(54, 57, 63),
        group_text: Color32::from_rgb(14, 100, 36),
        group_label: Color32::from_rgb(54, 57, 63),
        accent: Color32::from_rgb(62, 116, 180),
        accent_dark: Color32::from_rgb(43, 88, 145),
        on_selection: Color32::from_rgb(255, 255, 255),
        mode_on: Color32::from_rgb(48, 128, 64),
        mode_on_text: Color32::from_rgb(255, 255, 255),
        mode_off_text: Color32::from_rgb(20, 84, 34),
        play_on: Color32::from_rgb(40, 90, 50),
        play_on_mark: Color32::from_rgb(120, 255, 140),
        record_on: Color32::from_rgb(110, 30, 30),
        button: Color32::from_rgb(214, 216, 220),
        button_hi: Color32::from_rgb(200, 203, 208),
        button_border: Color32::from_rgb(108, 111, 117),
        name_field: Color32::from_rgb(236, 237, 239),
        name_field_sel: Color32::from_rgb(255, 255, 255),
        ruler_bg: Color32::from_rgb(198, 200, 204),
        ruler_label_bg: Color32::from_rgb(198, 200, 204),
        ruler_text: Color32::from_rgb(48, 50, 56),
        ruler_tick: Color32::from_rgb(108, 111, 118),
        tempo_ruler: Color32::from_rgb(92, 156, 112),
        meter_ruler: Color32::from_rgb(80, 144, 172),
        marker_ruler: Color32::from_rgb(186, 189, 194),
        readouts: ReadoutColours::LIGHT,
        missing: Color32::from_rgb(190, 42, 38),
        missing_text: Color32::WHITE,
        rec_light: Color32::from_rgb(218, 112, 106),
        rec_deep: Color32::from_rgb(176, 76, 72),
        surround: SurroundColours::LIGHT,
        score: ScoreColours::LIGHT,
        video: VideoColours::LIGHT,
        rulers: RulerColours::LIGHT,
        playlist_bg: Color32::from_rgb(190, 190, 190),
        playlist_alt: Color32::from_rgb(181, 181, 181),
        grid_line: Color32::from_rgb(172, 179, 190),
        bar_line: Color32::from_rgb(116, 137, 168),
        selection_veil: Color32::from_rgba_premultiplied(110, 110, 110, 110),
        selection_edge: Color32::from_rgb(28, 29, 33),
        selection_edge_inner: Color32::from_rgb(250, 250, 252),
        playhead: Color32::from_rgb(210, 48, 42),
        insertion: Color32::from_rgb(35, 36, 40),
        playback: Color32::from_rgb(98, 101, 107),
        solo: Color32::from_rgb(178, 145, 20),
        mute: Color32::from_rgb(194, 106, 22),
        muted_send: Color32::from_rgb(194, 106, 22),
        rec: Color32::from_rgb(190, 42, 38),
        input: Color32::from_rgb(45, 126, 64),
        auto_read: Color32::from_rgb(16, 92, 34),
        auto_write: Color32::from_rgb(160, 30, 26),
        auto_touch: Color32::from_rgb(116, 72, 0),
        auto_latch: Color32::from_rgb(98, 62, 150),
        auto_write_hover: Color32::from_rgb(160, 30, 26),
        auto_touch_hover: Color32::from_rgb(116, 72, 0),
        auto_latch_hover: Color32::from_rgb(98, 62, 150),
        meter_green: Color32::from_rgb(36, 160, 58),
        meter_yellow: Color32::from_rgb(190, 162, 20),
        meter_red: Color32::from_rgb(195, 42, 35),
        fader_track: Color32::from_rgb(120, 123, 129),
        strip_bg: Color32::from_rgb(198, 200, 204),
        strip_section: Color32::from_rgb(210, 212, 216),
        dark_rack: Some(RackColours::LIGHT),
        slot_bg: Color32::from_rgb(194, 196, 201),
        automation_line: Color32::from_rgb(30, 32, 38),
        menu_bar: Color32::from_rgb(204, 206, 210),
        group_border: Color32::from_rgb(118, 121, 127),
        mode_off: Color32::from_rgb(202, 212, 204),
        mode_shuffle: Color32::from_rgb(188, 48, 42),
        mode_spot: Color32::from_rgb(176, 94, 4),
        mode_slip: Color32::from_rgb(44, 128, 62),
        mode_grid: Color32::from_rgb(62, 116, 180),
        mode_grid_relative: Color32::from_rgb(124, 82, 178),
        counter_off: Color32::from_rgb(192, 212, 198),
        panel_keys: PanelKeyTokens {
            line: Color32::from_rgb(169, 179, 172),
            off: [Color32::from_rgb(216, 222, 218), Color32::from_rgb(71, 101, 77)],
            on: [Color32::from_rgb(143, 196, 155), Color32::from_rgb(6, 51, 15)],
            solo: [Color32::from_rgb(230, 217, 154), Color32::from_rgb(87, 69, 0)],
            mute: [Color32::from_rgb(239, 203, 164), Color32::from_rgb(107, 52, 0)],
            freeze: [Color32::from_rgb(181, 208, 232), Color32::from_rgb(15, 68, 112)],
        },
        counter_border: Color32::from_rgb(118, 121, 127),
        counter_rule: Color32::from_rgb(188, 191, 196),
        tool_bracket_off: Color32::from_rgb(172, 175, 181),
        row_selected: Color32::from_rgb(174, 196, 226),
        visible_dot: Color32::from_rgb(86, 89, 96),
        big_counter_bg: Color32::from_rgb(224, 226, 228),
        strip_selected: Color32::from_rgb(184, 200, 224),
        marker_text: Color32::from_rgb(24, 25, 28),
        playlist_lane: Color32::from_rgb(181, 181, 181),
        waveform_ground: Color32::from_rgb(210, 212, 216),
        universe_bg: Color32::from_rgb(198, 200, 204),
        universe_view: Color32::from_rgb(40, 42, 48),
        meter_bg: Color32::from_rgb(52, 54, 58),
        meter_clip_off: Color32::from_rgb(92, 54, 54),
        knob_bg: Color32::from_rgb(232, 233, 236),
        knob_ring: Color32::from_rgb(116, 120, 128),
        knob_pointer: Color32::from_rgb(30, 32, 38),
        section_label: Color32::from_rgb(56, 58, 64),
        track_head: Color32::from_rgb(150, 150, 150),
        name_bar: Color32::from_rgb(46, 46, 46),
        name_bar_text: Color32::from_rgb(236, 236, 236),
        name_sel_text: Color32::from_rgb(43, 88, 145),
        column_bg: Color32::from_rgb(44, 44, 44),
        column_line: Color32::from_rgb(26, 26, 26),
        column_slot: Color32::from_rgb(66, 66, 66),
        column_mark: Color32::from_rgb(160, 160, 160),
        column_text: Color32::from_rgb(206, 206, 206),
        column_title_bg: Color32::from_rgb(72, 72, 72),
        column_title_text: Color32::from_rgb(232, 232, 232),
        comment_bg: Color32::from_rgb(148, 148, 148),
        slot_well: Color32::from_rgb(212, 214, 218),
        slot_empty: Color32::from_rgb(198, 200, 205),
        slot_face: [Color32::from_rgb(230, 230, 230), Color32::from_rgb(200, 200, 200)],
        insert_face: [Color32::from_rgb(230, 230, 230), Color32::from_rgb(200, 200, 200)],
        slot_pre_fader: Color32::from_rgb(151, 200, 237),
        slot_bypassed: [Color32::from_rgb(190, 210, 240), Color32::from_rgb(160, 186, 228)],
        slot_mark: Color32::from_rgb(92, 95, 102),
        cleanq: CleanQColours::LIGHT,
        fretboard: Color32::from_rgb(120, 80, 48),
        fret_wire: Color32::from_rgb(200, 202, 206),
        fret_string: Color32::from_rgb(232, 230, 222),
        fret_inlay: Color32::from_rgb(240, 236, 224),
        fret_note: Color32::from_rgb(24, 26, 32),
        fret_note_text: Color32::from_rgb(255, 255, 255),
        fret_cursor: Color32::from_rgb(236, 186, 40),
        fret_cursor_text: Color32::from_rgb(20, 20, 20),
        control_outline: Color32::from_rgb(116, 119, 125),
        midi_velocity: MIDI_VELOCITY_LIGHT,
        midi_notes: MIDI_NOTES_LIGHT,
        midi: MidiRollTokens {
            row_white: Color32::from_rgb(236, 236, 238),
            row_black: Color32::from_rgb(222, 222, 226),
            row_in_scale: Color32::from_rgb(220, 220, 224),
            row_out_scale: Color32::from_rgb(242, 242, 243),
            scale_mark: Color32::from_rgb(112, 112, 120),
            key_white: Color32::from_rgb(250, 250, 250),
            key_black: Color32::from_rgb(60, 60, 64),
            key_label: Color32::from_rgb(60, 60, 60),
            key_label_on_black: Color32::from_rgb(240, 240, 240),
            octave_line: Color32::from_rgb(168, 168, 176),
            grid_line: Color32::from_rgb(200, 200, 208),
            bar_line: Color32::from_rgb(160, 160, 170),
            lane_bg: Color32::from_rgb(226, 226, 230),
            note_selected: Color32::from_rgb(36, 36, 44),
            note_outline: Color32::from_rgb(40, 40, 48),
        },
        eq_bands: [
            Color32::from_rgb(86, 98, 115),
            Color32::from_rgb(101, 70, 184),
            Color32::from_rgb(21, 100, 179),
            Color32::from_rgb(11, 114, 99),
            Color32::from_rgb(138, 90, 0),
            Color32::from_rgb(185, 58, 30),
            Color32::from_rgb(132, 80, 106),
        ],
    };

    /// The active palette, resolved from SoundCraft's craft-theme definition with the user's custom look on top.
    pub fn current() -> Tokens {
        OWN.get().unwrap_or_else(|| active().resolved[usize::from(is_light())])
    }

    /// The colours of a Mix strip's sections, name and comments.
    pub fn rack(&self) -> RackColours {
        self.dark_rack.unwrap_or(RackColours {
            ground: self.strip_bg,
            text: self.text,
            panel: self.strip_section,
            caption: self.section_label,
            slot: self.strip_section,
            panel_slot: self.slot_empty,
            mark: self.slot_mark,
            comments: self.slot_bg,
            body: self.strip_bg,
            fader: self.fader_colours(),
        })
    }

    /// The colours of a fader and a pan knob that stand on a panel.
    pub fn fader_colours(&self) -> FaderColours {
        FaderColours { text: self.text_dim, slot: self.fader_track, arc: self.counter_text }
    }

    /// Fill of the edit-mode key while `mode` is the active one.
    // ponytail: one label colour (`mode_on_text`) serves the five fills; Light needs fills dark enough for
    // white text, so Spot is a deep orange. A per-mode label token is the way out if a fill must go lighter.
    pub fn edit_mode_on(&self, mode: EditMode) -> Color32 {
        match mode {
            EditMode::Shuffle => self.mode_shuffle,
            EditMode::Spot => self.mode_spot,
            EditMode::Slip => self.mode_slip,
            EditMode::Grid => self.mode_grid,
            EditMode::GridRelative => self.mode_grid_relative,
        }
    }
}

/// The `Tokens` fields that are craft-theme semantic tokens. [`builtin_theme`] pins each token to the field's value
/// in `Tokens::DARK` / `Tokens::LIGHT`, and [`Tokens::current`] reads the field back from the resolved theme. The
/// other fields are SoundCraft's own colours, which a theme cannot carry yet, so they keep the tables' values.
pub(crate) const SEMANTIC: [(ColorToken, fn(&mut Tokens) -> &mut Color32); 16] = [
    (ColorToken::SurfaceBackground, |t| &mut t.window_bg),
    (ColorToken::SurfacePanel, |t| &mut t.panel_bg),
    (ColorToken::SurfaceRaised, |t| &mut t.panel_bg2),
    (ColorToken::SurfaceChrome, |t| &mut t.toolbar_bg),
    (ColorToken::SurfaceLane, |t| &mut t.playlist_bg),
    (ColorToken::SurfaceSunken, |t| &mut t.slot_bg),
    (ColorToken::SurfaceControl, |t| &mut t.button),
    (ColorToken::StateHover, |t| &mut t.button_hi),
    (ColorToken::StateSelected, |t| &mut t.row_selected),
    (ColorToken::LineBorder, |t| &mut t.border),
    (ColorToken::LineControlEdge, |t| &mut t.button_border),
    (ColorToken::TextNormal, |t| &mut t.text),
    (ColorToken::TextMuted, |t| &mut t.text_dim),
    (ColorToken::AccentIndicator, |t| &mut t.accent),
    (ColorToken::OverlayGrid, |t| &mut t.grid_line),
    (ColorToken::OverlayCaret, |t| &mut t.insertion),
];

/// craft-theme tokens no `Tokens` field names, pinned to the values SoundCraft's entry in craft-theme's suite theme
/// gave them before SoundCraft had its own theme: accent-coloured text (links, accent-ink buttons) and the marks on the
/// accent (check boxes), which would otherwise be derived, and change. Fills with text on them (key tips, menu rows)
/// stay derived: craft-theme darkens them until white text on them has its contrast.
fn accent_ink(mode: Mode) -> [(ColorToken, Rgba); 2] {
    let accent_text = if mode == Mode::Light { [0x3b, 0x6e, 0xab, 0xff] } else { [0xc4, 0xd9, 0xed, 0xff] };
    [(ColorToken::AccentText, Rgba(accent_text)), (ColorToken::TextOnAccentIndicator, Rgba([0xff; 4]))]
}

/// The theme in force and both palettes resolved from it: SoundCraft's built-in theme with a custom look's colours
/// pinned on top. Rebuilt only when the look changes ([`set_custom_look`]), never per frame: `Tokens::current` runs
/// many times a frame and resolving derives ramps.
struct Active {
    look: crate::look::CustomLook,
    /// One allocation per look: the craft-ui runtime is handed it ([`shared_theme`]) and its token cache finds the
    /// theme by pointer, so a new look is a new `Arc` and craft-ui resolves again.
    theme: Arc<ThemeDef>,
    resolved: [Tokens; 2],
    /// Per mode, the contrast pairs the custom look makes fail (those SoundCraft's own theme already reports left
    /// out), for the window to show next to the colours.
    warnings: [Vec<craft_theme::ContrastCheck>; 2],
}

impl Active {
    fn of(look: crate::look::CustomLook) -> Self {
        let base = theme_in_force(&look);
        let (dark, dark_warnings) = resolve_palette(&base, Mode::Dark);
        let (light, light_warnings) = resolve_palette(&base, Mode::Light);
        let warnings = [crate::look::new_warnings(Mode::Dark, dark_warnings), crate::look::new_warnings(Mode::Light, light_warnings)];
        let theme = Arc::new(shared_control_outlines(base, &dark, &light));
        Active { look, theme, resolved: [dark, light], warnings }
    }
}

/// Pins `LineControlEdge` (and `LineFocus` when custom colours hide it) on the theme handed to craft-ui, so Craft's
/// fields, number boxes and pickers keep a visible 3:1 outline on both the built-in palettes and custom panel colours
/// without altering SoundCraft's own `Tokens::button_border` or look warnings.
fn shared_control_outlines(mut theme: ThemeDef, dark: &Tokens, light: &Tokens) -> ThemeDef {
    for (mode, t) in [(Mode::Dark, dark), (Mode::Light, light)] {
        let v = visuals(t, mode == Mode::Light);
        let edge = control_edge(&v);
        if let Ok(next) = crate::look::pinned(&theme, mode, ColorToken::LineControlEdge, edge) {
            theme = next;
        }
        let appearance = Appearance { mode, contrast: Contrast::Standard, size: Size::Compact, text_size: TextSize::Small, reduced_motion: false };
        let [r, g, b, a] = craft_theme::resolve(&theme, appearance, None).tokens.color.get(ColorToken::LineFocus).0;
        let current_focus = Color32::from_rgba_unmultiplied(r, g, b, a);
        let visible_focus = seen(&v, egui::Stroke::new(2.0, current_focus)).color;
        if visible_focus != current_focus
            && let Ok(next) = crate::look::pinned(&theme, mode, ColorToken::LineFocus, visible_focus)
        {
            theme = next;
        }
    }
    theme
}

static ACTIVE: LazyLock<RwLock<Arc<Active>>> = LazyLock::new(|| RwLock::new(Arc::new(Active::of(crate::look::CustomLook::default()))));

/// Counts look changes, so the app re-applies egui's visuals (built from the tokens) after one.
static LOOK_GENERATION: AtomicU64 = AtomicU64::new(0);

fn active() -> Arc<Active> {
    Arc::clone(&ACTIVE.read().unwrap_or_else(PoisonError::into_inner))
}

/// Make `look` the custom look in force. Does nothing when it already is.
pub(crate) fn set_custom_look(look: &crate::look::CustomLook) {
    if active().look == *look {
        return;
    }
    let next = Arc::new(Active::of(look.clone()));
    *ACTIVE.write().unwrap_or_else(PoisonError::into_inner) = next;
    LOOK_GENERATION.fetch_add(1, Ordering::Relaxed);
}

/// SoundCraft's own palette for `mode`, without the custom look: for what must stay readable whatever the look,
/// such as the warning that a custom pair is hard to read.
pub(crate) fn builtin_tokens(mode: Mode) -> Tokens {
    static BUILTIN: LazyLock<[Tokens; 2]> = LazyLock::new(|| {
        let theme = builtin_theme();
        [resolve_palette(&theme, Mode::Dark).0, resolve_palette(&theme, Mode::Light).0]
    });
    BUILTIN[usize::from(mode == Mode::Light)]
}

/// The contrast pairs the look in force makes fail in `mode`; see [`Active::warnings`].
pub(crate) fn look_warnings(mode: Mode) -> Vec<craft_theme::ContrastCheck> {
    active().warnings[usize::from(mode == Mode::Light)].clone()
}

/// Changes on every new custom look; see [`LOOK_GENERATION`].
pub(crate) fn look_generation() -> u64 {
    LOOK_GENERATION.load(Ordering::Relaxed)
}

/// SoundCraft's theme for the craft-ui runtime's root (`RootEnv::library_theme`), so craft-ui's own widgets draw with
/// the colours [`Tokens::current`] gives SoundCraft's, in both modes and with the custom look.
pub(crate) fn shared_theme() -> Arc<ThemeDef> {
    Arc::clone(&active().theme)
}

/// [`shared_theme`] with `ColorToken::TextNormal` pinned to `color` in both modes, cached per look generation and
/// colour so a scoped Craft control (such as a search-matched Preferences checkbox) resolves its tokens once and
/// reuses the same `Arc` across frames.
pub(crate) fn theme_with_text_color(color: Color32) -> Arc<ThemeDef> {
    use craft_theme::edit::{Edit, PinSlot};
    type Cache = (u64, std::collections::HashMap<Color32, Arc<ThemeDef>>);
    thread_local! {
        static CACHE: std::cell::RefCell<Cache> = std::cell::RefCell::new((u64::MAX, std::collections::HashMap::new()));
    }
    let generation = look_generation();
    CACHE.with_borrow_mut(|(cached_generation, map)| {
        if *cached_generation != generation {
            map.clear();
            *cached_generation = generation;
        }
        Arc::clone(map.entry(color).or_insert_with(|| {
            let mut def = (*shared_theme()).clone();
            let rgba = to_rgba(color);
            for mode in [Mode::Dark, Mode::Light] {
                if let Ok(next) =
                    craft_theme::edit::apply(&def, &Edit::SetPin { slot: PinSlot::theme(), mode, token: ColorToken::TextNormal, color: rgba })
                {
                    def = next;
                }
            }
            Arc::new(def)
        }))
    })
}

pub(crate) fn to_rgba(c: Color32) -> Rgba {
    Rgba(c.to_srgba_unmultiplied())
}

/// SoundCraft's look as a craft-theme definition: one theme with a dark and a light mode, each semantic token
/// SoundCraft reads pinned to its table value, and the accent ink craft-ui reads ([`accent_ink`]), seeded from
/// SoundCraft's own panel, accent and meter colours.
pub(crate) fn builtin_theme() -> ThemeDef {
    let pins = |palette: Tokens, mode: Mode| -> Pins {
        SEMANTIC
            .iter()
            .map(|(token, field)| {
                let mut t = palette;
                (*token, to_rgba(*field(&mut t)))
            })
            .chain(accent_ink(mode))
            .collect()
    };
    let (d, l) = (Tokens::DARK, Tokens::LIGHT);
    let status =
        |t: &Tokens| Status { good: to_rgba(t.meter_green), warn: to_rgba(t.meter_yellow), bad: to_rgba(t.meter_red), info: to_rgba(t.accent) };
    let light_status = status(&l);
    ThemeDef {
        id: ThemeId::parse("soundcraft").unwrap_or_else(|_| ThemeId::suite_default()),
        name: "SoundCraft".to_owned(),
        version: 1,
        based_on: None,
        author: None,
        description: None,
        seeds: Seeds { neutral: to_rgba(d.panel_bg), accent: to_rgba(d.accent), status: status(&d) },
        mode_seeds: ModeSeeds {
            light: SeedOverrides { neutral: Some(to_rgba(l.panel_bg)), accent: Some(to_rgba(l.accent)), status: light_status.map(|c| Some(*c)) },
            dark: SeedOverrides::default(),
        },
        shape: Some(craft_theme::ShapeSeed {
            radius: Some(craft_theme::RadiusSeed { button: Some(3.0), ..Default::default() }),
            radius_offset: None,
            edge: None,
            knob: None,
            wells: None,
        }),
        variants: Variants::Both,
        pins: ModePins { light: pins(l, Mode::Light), dark: pins(d, Mode::Dark) },
        high_contrast: ModePins::default(),
        contrast_intent: ContrastIntent::Standard,
        icon_pack: None,
        app_icons: None,
        apps: Default::default(),
    }
}

/// A surface as far from `picked` as the built-in `ours` is from the built-in `base`: it keeps its own step lighter or
/// darker beside a surface the user picked a colour for, and is exactly `ours` while they haven't.
fn beside(picked: Color32, base: Color32, ours: Color32) -> Color32 {
    let step = |picked: u8, base: u8, ours: u8| (i16::from(picked) + i16::from(ours) - i16::from(base)).clamp(0, 255) as u8;
    Color32::from_rgb(step(picked.r(), base.r(), ours.r()), step(picked.g(), base.g(), ours.g()), step(picked.b(), base.b(), ours.b()))
}

/// The largest difference in one colour channel between a strip's body and its selected body.
fn selected_step([plain, selected, _]: [Color32; 3]) -> u32 {
    (0..3).map(|i| u32::from(plain[i].abs_diff(selected[i]))).max().unwrap_or(0)
}

/// The body, the selected body and the sections of a strip, `ours`, each [`beside`] a picked panel. Close to white or
/// black there is no room for their steps: where the selected body would lose its own, each channel moves back by as
/// much as it went over.
fn strips_beside(picked: Color32, base: Color32, ours: [Color32; 3]) -> [Color32; 3] {
    let strips = ours.map(|c| beside(picked, base, c));
    if 4 * selected_step(strips) >= 3 * selected_step(ours) {
        return strips;
    }
    let steps = ours.map(|c| [0, 1, 2].map(|i| i16::from(picked[i]) + i16::from(c[i]) - i16::from(base[i])));
    let back = [0, 1, 2].map(|i| {
        let (least, most) = steps.iter().fold((0, 255), |(lo, hi), c| (lo.min(c[i]), hi.max(c[i])));
        most - 255 + least
    });
    steps.map(|c| rgb([0, 1, 2].map(|i| (c[i] - back[i]).clamp(0, 255) as u8)))
}

/// `strips` moved until `ink` reads on them ([`readable`]). Where that would leave the selected strip looking like the
/// others, as on a panel with a colour channel at its end, they move only as far as it still stands out, to where `ink`
/// reads best.
fn readable_strips(strips: [Color32; 3], ink: Color32, panel: Color32) -> [Color32; 3] {
    let top = crate::mix_window::BODY_SHADE;
    let read = readable(strips, &[ink], panel, top);
    let stands_out = |moved: &[Color32; 3]| 3 * selected_step(*moved) >= selected_step(strips);
    if stands_out(&read) {
        return read;
    }
    let away = if is_light_under(ink, panel) { Color32::WHITE } else { Color32::BLACK };
    let reads = |moved: &[Color32; 3]| {
        let faces = moved.iter().flat_map(|c| [*c, crate::widgets::shade(*c, top)]);
        faces.map(|bg| contrast_ratio(ink, bg)).fold(f32::MAX, f32::min)
    };
    let mut best = strips;
    for moved in (0..=60u8).map(|i| strips.map(|c| c.lerp_to_gamma(away, f32::from(i) / 100.0))).take_while(stands_out) {
        if moved.iter().all(|c| reads_as_on(panel, &[ink], *c, top)) {
            return moved;
        }
        if reads(&moved) > reads(&best) {
            best = moved;
        }
    }
    best
}

/// `surfaces` moved together, away from the first of `inks`, until each ink reads on all of them, their tops lightened
/// by `top` too, as far as it does on `panel`: on a mid-tone panel the step up to a strip would otherwise hide the
/// numbers beside the fader. Where one ink is dark and another light there may be no such place, and they move back
/// toward the panel.
fn readable<const N: usize>(surfaces: [Color32; N], inks: &[Color32], panel: Color32, top: f32) -> [Color32; N] {
    let ink = inks[0];
    let away = if contrast_ratio(ink, Color32::BLACK) > contrast_ratio(ink, Color32::WHITE) { Color32::BLACK } else { Color32::WHITE };
    let moved = |end: Color32, i: u8| surfaces.map(|c| c.lerp_to_gamma(end, f32::from(i) / 100.0));
    let all_read = |surfaces: &[Color32; N]| surfaces.iter().all(|c| reads_as_on(panel, inks, *c, top));
    let apart = (0..=60u8).map(|i| moved(away, i)).find(all_read);
    apart.or_else(|| (0..=100u8).map(|i| moved(panel, i)).find(all_read)).unwrap_or([panel; N])
}

/// Whether each of `inks` reads on `surface`, its top lightened by `top` too, as far as it does on `panel`.
fn reads_as_on(panel: Color32, inks: &[Color32], surface: Color32, top: f32) -> bool {
    let faces = [surface, crate::widgets::shade(surface, top)];
    inks.iter().all(|ink| faces.iter().all(|bg| contrast_ratio(*ink, *bg) >= contrast_ratio(*ink, panel).min(4.5)))
}

/// About how much lighter than its colour a button is behind the upper part of its text.
const KEY_TOP: f32 = 0.06;

/// `ink`, moved toward black or white just far enough to have `goal` contrast on each of `surfaces`.
pub(crate) fn legible(ink: Color32, surfaces: &[Color32], goal: f32) -> Color32 {
    let worst = |c: Color32| surfaces.iter().map(|bg| contrast_ratio(c, *bg)).fold(f32::MAX, f32::min);
    let end = if worst(Color32::BLACK) > worst(Color32::WHITE) { Color32::BLACK } else { Color32::WHITE };
    (0..=100u8).map(|i| ink.lerp_to_gamma(end, f32::from(i) / 100.0)).find(|c| worst(*c) >= goal).unwrap_or(end)
}

/// The mute colour of a letter on a black field. Where the control can't be used it is dimmed like the rest of it, as far
/// as it still reads there.
pub(crate) fn mute_on_black(t: &Tokens, enabled: bool) -> Color32 {
    if enabled { t.mute } else { legible(crate::mix_window::dimmed(t.mute, t.text_dim, false), &[Color32::BLACK], 4.5) }
}

/// The Video window's status text on `behind`: in SoundCraft's own Dark a shade quieter than dim text, elsewhere dim text.
/// A dim colour the user picked is used as it is.
pub(crate) fn quiet_caption(t: &Tokens, behind: Color32) -> Color32 {
    const QUIET: Color32 = Color32::from_gray(150);
    let dim = caption(t.text_dim, t.text, &[behind]);
    if t.text_dim == Tokens::DARK.text_dim { caption(QUIET, dim, &[behind]) } else { dim }
}

/// The fill of a field in a toolbar box while a value is typed there: a text field's own, or the box's where the value
/// doesn't read on that, as with a colour picked for only the panels or only the toolbars.
pub(crate) fn group_field(t: &Tokens) -> Color32 {
    let own = [Tokens::DARK, Tokens::LIGHT].iter().any(|o| (o.group_text, o.slot_bg) == (t.group_text, t.slot_bg));
    if own || contrast_ratio(t.group_text, t.slot_bg) >= 4.5 { t.slot_bg } else { t.toolbar_group }
}

/// Whether `surface` is a light one under `text`, whichever mode it was picked in.
fn is_light_under(text: Color32, surface: Color32) -> bool {
    relative_luminance(surface) > relative_luminance(text)
}

/// SoundCraft's own palette for a picked `surface`: Light's steps suit a light one and Dark's a dark one, also when it
/// was picked in the other mode.
fn steps_for(text: Color32, surface: Color32) -> Tokens {
    if is_light_under(text, surface) { Tokens::LIGHT } else { Tokens::DARK }
}

/// SoundCraft's theme with `look` applied, and the shades that follow it.
pub(crate) fn theme_in_force(look: &crate::look::CustomLook) -> ThemeDef {
    controls_follow_panel(crate::look::theme_with(builtin_theme(), look), look)
}

/// A button's face beside the picked Panel colour of `t`: dim and normal text read on it, and it stands out from the panels and
/// the windows, as far as SoundCraft's own (`base`) does or 1.1 to 1. Where there is no room for that away from the
/// text, as on a white panel, it moves toward it.
fn button_beside(t: &Tokens, base: &Tokens) -> Color32 {
    let (ink, face) = (t.text_dim, beside(t.panel_bg, base.panel_bg, base.button));
    let inks = [ink, t.text];
    let grounds = [(t.panel_bg, base.panel_bg), (t.panel_bg2, base.panel_bg2)];
    let reads = |c: Color32| reads_as_on(t.panel_bg, &inks, c, KEY_TOP);
    let shows = |c: Color32| grounds.iter().all(|(on, own)| contrast_ratio(c, *on) >= contrast_ratio(base.button, *own).min(1.1));
    let (away, toward) = if contrast_ratio(ink, Color32::BLACK) > contrast_ratio(ink, Color32::WHITE) {
        (Color32::BLACK, Color32::WHITE)
    } else {
        (Color32::WHITE, Color32::BLACK)
    };
    let moved = |end: Color32| (0..=60u8).map(move |i| face.lerp_to_gamma(end, f32::from(i) / 100.0));
    moved(away).chain(moved(toward)).find(|c| reads(*c) && shows(*c)).unwrap_or_else(|| readable([face], &inks, t.panel_bg, KEY_TOP)[0])
}

/// `theme` with buttons and text fields in a shade of a picked Panel colour. They are craft-theme tokens the
/// customization window doesn't offer, so they are pinned here, where craft-ui's widgets get them too. A mode whose
/// Panel colour is SoundCraft's own stays exactly as it is.
fn controls_follow_panel(mut theme: ThemeDef, look: &crate::look::CustomLook) -> ThemeDef {
    for (mode, table) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
        let (t, _) = resolve_palette(&theme, mode);
        if t.panel_bg == table.panel_bg {
            continue;
        }
        let base = steps_for(t.text, t.panel_bg);
        let step = |ours| beside(t.panel_bg, base.panel_bg, ours);
        let button = button_beside(&t, &base);
        let [hover] = readable([step(base.button_hi)], &[t.text], t.panel_bg, KEY_TOP);
        let [field] = readable([step(base.slot_bg)], &[t.text_dim, t.text], t.panel_bg, 0.0);
        let mut shades = vec![
            (ColorToken::SurfaceControl, button),
            (ColorToken::StateHover, hover),
            (ColorToken::SurfaceSunken, field),
            (ColorToken::LineControlEdge, step(base.button_border)),
        ];
        // A light panel in Dark, or a dark one in Light, needs the other mode's selected rows too, unless they are picked.
        if look.color(mode, ColorToken::StateSelected).is_none() && base.row_selected != table.row_selected {
            let [row] = readable([base.row_selected], &[t.text_dim, t.text], t.panel_bg, 0.0);
            // On a panel of about the row's own colour the row would not show: there it is a shade of the panel.
            let hidden = contrast_ratio(row, t.panel_bg) < 1.1;
            shades.push((ColorToken::StateSelected, if hidden { selected_lane(t.panel_bg, t.text_dim, mode) } else { row }));
        }
        for (token, color) in shades {
            match crate::look::pinned(&theme, mode, token, color) {
                Ok(next) => theme = next,
                Err(e) => log::warn!("the shade for {} left out: {e}", token.path()),
            }
        }
    }
    theme
}

/// The insert and send slots, pan knobs, rulers and counters of `t`, which no theme token carries, in shades of its
/// picked Panel colour. What is written on them keeps its hue and moves as far as it must to be read.
fn surfaces_follow_panel(t: &mut Tokens) {
    let base = steps_for(t.text, t.panel_bg);
    let (panel, text, dim) = (t.panel_bg, t.text, t.text_dim);
    let step = |ours| beside(panel, base.panel_bg, ours);

    let [top, bottom] = base.slot_face;
    [t.slot_face[0], t.slot_face[1], t.slot_empty, t.slot_well] =
        readable([top, bottom, base.slot_empty, base.slot_well].map(step), &[dim, text], panel, 0.0);
    t.insert_face = readable(base.insert_face.map(step), &[dim, text], panel, 0.0);
    t.slot_bypassed = readable(base.slot_bypassed, &[text], panel, 0.0);
    t.slot_mark = legible(base.slot_mark, &[t.insert_face[0], t.insert_face[1], t.slot_empty, t.strip_section], 3.0);
    // The Edit window's track columns have grounds of their own only beside SoundCraft's own panels.
    (t.column_bg, t.comment_bg, t.column_line) = (t.slot_well, t.slot_well, t.border);
    (t.column_slot, t.column_mark, t.column_text) = (t.slot_empty, t.slot_mark, dim);
    t.muted_send = legible(base.mute, &t.insert_face, 4.5);
    // The automation mode is written on the button that picks it.
    let picker = [t.slot_face[0], t.slot_face[1], t.button];
    [t.auto_read, t.auto_write, t.auto_touch, t.auto_latch] =
        [base.auto_read, base.auto_write, base.auto_touch, base.auto_latch].map(|ink| legible(ink, &picker, 4.5));
    // Under the pointer the button is lighter.
    let hovered = [t.slot_face[0], t.slot_face[1]].map(|c| crate::widgets::shade(c, KEY_TOP));
    // The timebase key's marks, the only place these two are drawn, are on the slot's face.
    let key = [t.slot_face[0], t.slot_face[1], hovered[0], hovered[1]];
    [t.readouts.samples, t.readouts.ticks] = [base.readouts.samples, base.readouts.ticks].map(|ink| legible(ink, &key, 3.0));
    let hovered = [hovered[0], hovered[1], t.button_hi];
    [t.auto_write_hover, t.auto_touch_hover, t.auto_latch_hover] =
        [base.auto_write_hover, base.auto_touch_hover, base.auto_latch_hover].map(|ink| legible(ink, &hovered, 4.5));
    t.knob_bg = step(base.knob_bg);
    t.knob_ring = legible(base.knob_ring, &[t.knob_bg, t.strip_bg], 3.0);
    t.knob_pointer = legible(base.knob_pointer, &[t.knob_bg, t.slot_face[0]], 4.5);

    [t.ruler_bg, t.ruler_label_bg, t.ruler_tick] = [base.ruler_bg, base.ruler_label_bg, base.ruler_tick].map(step);
    // The tempo and meter rulers keep their colours, and the markers in the tracks share their ink.
    (t.tempo_ruler, t.meter_ruler, t.marker_text) = (base.tempo_ruler, base.meter_ruler, base.marker_text);
    [t.marker_ruler] = readable([step(base.marker_ruler)], &[t.marker_text], panel, 0.0);
    t.ruler_text = legible(base.ruler_text, &[t.ruler_bg, t.ruler_label_bg], 4.5);

    [t.counter_bg, t.big_counter_bg, t.counter_border, t.counter_rule] =
        [base.counter_bg, base.big_counter_bg, base.counter_border, base.counter_rule].map(step);
    [t.counter_off, t.mode_off] = [base.counter_off, base.mode_off].map(step);
    t.counter_text = legible(base.counter_text, &[t.counter_bg, t.big_counter_bg], 4.5);
    t.counter_label = legible(base.counter_label, &[t.counter_bg], 4.5);
    t.eq_bands = base.eq_bands.map(|c| legible(c, &[t.slot_bg, t.panel_bg], 3.0));
    t.mode_off_text = legible(base.mode_off_text, &[t.counter_off, t.mode_off].map(|c| crate::widgets::shade(c, KEY_TOP)), 4.5);
}

/// `ours`, or `text` where `ours` does not read on one of `surfaces` and `text` reads better there.
pub(crate) fn caption(ours: Color32, text: Color32, surfaces: &[Color32]) -> Color32 {
    let worst = |ink: Color32| surfaces.iter().map(|bg| contrast_ratio(ink, *bg)).fold(f32::MAX, f32::min);
    if worst(ours) < 4.5 && worst(text) > worst(ours) { text } else { ours }
}

/// `theme` resolved for `mode`: the table's values with each [`SEMANTIC`] field taken from the resolved tokens, and
/// the contrast pairs below their minimum ([`crate::look::failing_pairs`]).
fn resolve_palette(theme: &ThemeDef, mode: Mode) -> (Tokens, Vec<craft_theme::ContrastCheck>) {
    // Only colours are read, so size and text size do not matter.
    let appearance = Appearance { mode, contrast: Contrast::Standard, size: Size::Compact, text_size: TextSize::Small, reduced_motion: false };
    let resolved = craft_theme::resolve(theme, appearance, None);
    let colors: ColorTokens = resolved.tokens.color;
    let table = if mode == Mode::Light { Tokens::LIGHT } else { Tokens::DARK };
    let mut t = table;
    for (token, field) in SEMANTIC {
        let [r, g, b, a] = colors.get(token).0;
        *field(&mut t) = Color32::from_rgba_unmultiplied(r, g, b, a);
    }
    // SoundCraft's own header and title colours go with its own raised panel; a custom one takes their place.
    if t.panel_bg2 != table.panel_bg2 {
        (t.track_head, t.name_bar, t.name_bar_text) = (t.panel_bg2, t.panel_bg2, t.text);
        (t.column_title_bg, t.column_title_text) = (t.panel_bg2, t.text);
    }
    if t.playlist_bg != table.playlist_bg {
        t.playlist_alt = selected_lane(t.playlist_bg, t.text, mode);
        t.waveform_ground = t.playlist_bg;
    }
    // Text on the accent has no token the look sets, so on a custom accent it is black or white where SoundCraft's own
    // colour stops reading. A see-through accent shows what is behind it: the panel, or the window's own fill, so the
    // text is measured against the accent over both and has to read on the worse of the two.
    let fills = [composite(t.accent, t.panel_bg), composite(t.accent, t.panel_bg2)];
    let ink = |c| fills.iter().map(|&fill| contrast_ratio(c, fill)).fold(f32::INFINITY, f32::min);
    if ink(t.on_selection) < 4.5 {
        t.on_selection = if ink(Color32::BLACK) > ink(Color32::WHITE) { Color32::BLACK } else { Color32::WHITE };
    }
    if t.accent != table.accent {
        // A see-through accent shows the panel behind it. Links are read on panels and, in windows, on raised ones.
        let accent = composite(t.accent, t.panel_bg);
        let pages = [t.panel_bg, t.panel_bg2];
        t.accent_dark = dark_accent(accent, if mode == Mode::Light { &pages } else { &[] });
    }
    if t.panel_bg != table.panel_bg {
        let base = steps_for(t.text, t.panel_bg);
        let strips = strips_beside(t.panel_bg, base.panel_bg, [base.strip_bg, base.strip_selected, base.strip_section]);
        [t.strip_bg, t.strip_selected, t.strip_section] = readable_strips(strips, t.text_dim, t.panel_bg);
        // Dark parts are made for SoundCraft's own strips: beside a picked panel a strip is of one piece.
        t.dark_rack = None;
        surfaces_follow_panel(&mut t);
    }
    if t.text != table.text {
        [t.comment_bg] = readable([t.comment_bg], &[t.text], t.panel_bg, 0.0);
    }
    if t.toolbar_bg != table.toolbar_bg {
        let base = steps_for(t.text, t.toolbar_bg);
        let step = |ours| beside(t.toolbar_bg, base.toolbar_bg, ours);
        [t.toolbar_group, t.group_border, t.tool_bracket_off] = [base.toolbar_group, base.group_border, base.tool_bracket_off].map(step);
        [t.group_text, t.group_label] = [base.group_text, base.group_label].map(|ink| legible(ink, &[t.toolbar_group], 4.5));
    }
    t.menu_bar = beside(t.toolbar_bg, table.toolbar_bg, table.menu_bar);
    // The captions have no token the look sets either: they take the text's colour where a picked surface hides them.
    if [t.panel_bg, t.panel_bg2] != [table.panel_bg, table.panel_bg2] {
        t.header_text = caption(t.header_text, t.text, &[t.panel_bg2]);
        // On a mid-tone panel the strips move away from the dim text, so that one can read where normal text doesn't.
        let strip = [t.strip_section, t.strip_bg, crate::widgets::shade(t.strip_bg, crate::mix_window::BODY_SHADE)];
        t.section_label = caption(caption(t.section_label, t.text, &strip), t.text_dim, &strip);
    }
    let failing = crate::look::failing_pairs(&resolved);
    (t, failing)
}

/// The dark shade of a custom accent, which no theme token carries: about as far below it as SoundCraft's own is, and
/// further where white text would not read on it (the open tab under the tracks, the copy badge) or it would not read as
/// a link on one of `pages`.
fn dark_accent(accent: Color32, pages: &[Color32]) -> Color32 {
    let shades = || (30..=100u8).map(|i| accent.lerp_to_gamma(Color32::BLACK, f32::from(i) / 100.0));
    let on_white = |c: &Color32| contrast_ratio(Color32::WHITE, *c) >= 4.5;
    // On pages picked darker than any link can be, the tab's text still counts.
    let link = shades().find(|c| on_white(c) && pages.iter().all(|page| contrast_ratio(*page, *c) >= 4.5));
    link.or_else(|| shades().find(on_white)).unwrap_or(Color32::BLACK)
}

/// The contrast ratio between a custom lane colour and the selected lane made from it.
const SELECTED_LANE_STEP: f32 = 1.25;

/// A selected track's lane for a custom lane colour, which no theme token carries: `lane` moved just far enough to
/// tell the two apart. It moves as SoundCraft's own lanes do, lighter in Dark and darker in Light, unless `text`
/// would stop reading on it or there is no room that way; then it moves the other way.
fn selected_lane(lane: Color32, text: Color32, mode: Mode) -> Color32 {
    let toward =
        |end: Color32| (1..=100u8).map(|i| lane.lerp_to_gamma(end, f32::from(i) / 100.0)).find(|c| contrast_ratio(*c, lane) >= SELECTED_LANE_STEP);
    let (usual, other) = if mode == Mode::Light { (Color32::BLACK, Color32::WHITE) } else { (Color32::WHITE, Color32::BLACK) };
    match (toward(usual), toward(other)) {
        (Some(u), Some(o)) if contrast_ratio(text, u) < 4.5 && contrast_ratio(text, o) > contrast_ratio(text, u) => o,
        (Some(c), _) | (None, Some(c)) => c,
        (None, None) => lane,
    }
}

/// Whether the Light palette is the active one.
pub fn is_light() -> bool {
    LIGHT_THEME.load(Ordering::Relaxed) && !IN_DARK.get()
}

thread_local! {
    /// Set while a dark display draws itself in a light window.
    static IN_DARK: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The colours of a window that has its own, while it draws itself.
    static OWN: std::cell::Cell<Option<Tokens>> = const { std::cell::Cell::new(None) };
}

/// Runs `draw` with `t` in place of the theme's colours, in `ui`'s own controls too.
pub(crate) fn in_colors<R>(ui: &mut egui::Ui, t: Tokens, draw: impl FnOnce(&mut egui::Ui) -> R) -> R {
    struct Before(Option<Tokens>);
    impl Drop for Before {
        fn drop(&mut self) {
            OWN.set(self.0);
        }
    }
    let own = visuals(&t, is_light());
    let v = ui.visuals_mut();
    (v.widgets, v.extreme_bg_color, v.window_fill, v.panel_fill) = (own.widgets, own.extreme_bg_color, own.window_fill, own.panel_fill);
    let _before = Before(OWN.replace(Some(t)));
    draw(ui)
}

/// Runs `draw` with SoundCraft's own Dark palette whatever the theme.
pub(crate) fn in_dark<R>(draw: impl FnOnce() -> R) -> R {
    struct Before(bool, Option<Tokens>);
    impl Drop for Before {
        fn drop(&mut self) {
            IN_DARK.set(self.0);
            OWN.set(self.1);
        }
    }
    let _before = Before(IN_DARK.replace(true), OWN.replace(Some(builtin_tokens(Mode::Dark))));
    draw()
}

/// The OS theme Follow System uses: the one `reported` for the coming pass, or with none reported (Linux) the
/// desktop's setting. A frame's raw input carries the report and egui stores it only when the pass begins, so code
/// that runs before the pass reads it from the input. The desktop's setting can change at any moment, so read this
/// once per frame and give every user of that frame the same value ([`crate::SoundApp::before_input`]).
pub fn os_theme(ctx: &egui::Context, reported: Option<egui::Theme>) -> Option<egui::Theme> {
    crate::appearance::resolve(reported, || crate::appearance::desktop_theme(ctx))
}

/// Whether `mode` shows the Light palette when the OS theme is `os`. Unknown uses Dark.
pub fn wants_light(mode: ThemeMode, os: Option<egui::Theme>) -> bool {
    match mode {
        ThemeMode::Light => true,
        ThemeMode::Dark => false,
        ThemeMode::System => os == Some(egui::Theme::Light),
    }
}

/// Track colours tinted for clip bodies: (body, bar, waveform).
///
/// Unselected clips are muted; selected ones show the clip's own colour at full strength with a
/// dark waveform, in both themes. A colour too dark for that waveform to read on is lifted first.
pub fn clip_colors(rgb: [u8; 3], selected: bool) -> (Color32, Color32, Color32) {
    let [r, g, b] = rgb;
    let shade = |k: f32| Color32::from_rgb((f32::from(r) * k) as u8, (f32::from(g) * k) as u8, (f32::from(b) * k) as u8);
    let tint = |k: f32| {
        let t = |c: u8| (f32::from(c) + (255.0 - f32::from(c)) * k) as u8;
        Color32::from_rgb(t(r), t(g), t(b))
    };
    let bar = shade(0.9);
    if selected {
        return (lift_to_luminance(rgb, SELECTED_BODY_LUMINANCE, |c| c), bar, SELECTED_WAVE);
    }
    if is_light() {
        // A paler body and a waveform in a deep shade of the clip's own colour.
        return (tint(0.45), bar, shade(0.32));
    }
    // A dark body and a light waveform in the clip's own colour.
    (shade(0.34), bar, tint(0.35))
}

/// The waveform of the clip a crossfade overlaps, drawn over this clip's body: fainter than the
/// clip's own so it reads as the neighbour's. Over a selected body it stays dark enough to keep
/// 3:1 on the darkest one `clip_colors` gives.
pub fn crossfade_tail(rgb: [u8; 3], selected: bool) -> Color32 {
    if selected { SELECTED_WAVE.gamma_multiply(0.75) } else { clip_colors(rgb, false).2.gamma_multiply(0.6) }
}

/// The waveform of a selected clip: near black, on the clip's full colour.
const SELECTED_WAVE: Color32 = Color32::from_rgb(16, 16, 18);

/// The least relative luminance a selected clip body has, so `SELECTED_WAVE` keeps 4.5:1 on it.
const SELECTED_BODY_LUMINANCE: f32 = 0.2;

/// WCAG relative luminance of an sRGB colour (0 black, 1 white).
fn relative_luminance(c: Color32) -> f32 {
    let lin = |v: u8| {
        let v = f32::from(v) / 255.0;
        if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
}

/// `rgb`, mixed toward white just enough that `shown` of it reaches `floor` relative luminance;
/// colours already bright enough are kept. `shown` is how the body looks once painted.
fn lift_to_luminance(rgb: [u8; 3], floor: f32, shown: impl Fn(Color32) -> Color32) -> Color32 {
    let mix = |k: f32| {
        let t = |c: u8| (f32::from(c) + (255.0 - f32::from(c)) * k).round() as u8;
        Color32::from_rgb(t(rgb[0]), t(rgb[1]), t(rgb[2]))
    };
    if relative_luminance(shown(mix(0.0))) >= floor {
        return mix(0.0);
    }
    // Luminance rises with the mix: halve toward the least mix that reaches the floor.
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..12 {
        let mid = (lo + hi) / 2.0;
        if relative_luminance(shown(mix(mid))) >= floor { hi = mid } else { lo = mid }
    }
    mix(hi)
}

/// The body of a selected clip drawn see-through at `alpha` over `backdrop`, ready to paint
/// (premultiplied): lifted so that what shows, the body over the backdrop, keeps
/// `SELECTED_WAVE` at 4.5:1.
pub fn selected_body_over(rgb: [u8; 3], backdrop: Color32, alpha: f32) -> Color32 {
    let over = |c: Color32| composite(c.gamma_multiply(alpha), backdrop);
    lift_to_luminance(rgb, SELECTED_BODY_LUMINANCE, over).gamma_multiply(alpha)
}

/// `top` (premultiplied) painted over the opaque `under`, blended as the painter blends.
pub fn composite(top: Color32, under: Color32) -> Color32 {
    let k = 1.0 - f32::from(top.a()) / 255.0;
    let ch = |t: u8, u: u8| (f32::from(t) + f32::from(u) * k).round().min(255.0) as u8;
    Color32::from_rgb(ch(top.r(), under.r()), ch(top.g(), under.g()), ch(top.b(), under.b()))
}

pub fn rgb(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}

pub fn regular(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}

/// The size of the `|` between the numbers of a position, of the digits' size: Inter's bar is far taller than its digits,
/// and at this size about as tall as they are.
const BAR_SCALE: f32 = 0.75;

/// Lays `text` out in the interface face with digits of one width, so a running counter does not shift, and with the
/// `|` between numbers about as tall as the digits.
pub fn numerals(painter: &egui::Painter, text: impl Into<String>, size: f32, color: Color32) -> std::sync::Arc<egui::Galley> {
    let mut format = egui::TextFormat::simple(regular(size), color);
    format.font_features = egui::epaint::text::FontFeatures::new([(b"tnum", 1)]);
    let bar = egui::TextFormat { font_id: regular(size * BAR_SCALE), valign: egui::Align::Center, ..format.clone() };
    let mut job = egui::text::LayoutJob::default();
    for part in text.into().split_inclusive('|') {
        let digits = part.trim_end_matches('|');
        if !digits.is_empty() {
            job.append(digits, 0.0, format.clone());
        }
        if digits.len() < part.len() {
            job.append(&part[digits.len()..], 0.0, bar.clone());
        }
    }
    painter.layout_job(job)
}

/// Paints `text` as [`numerals`], its right edge and vertical centre at `at`.
pub fn paint_numerals(painter: &egui::Painter, at: egui::Pos2, text: impl Into<String>, size: f32, color: Color32) {
    let galley = numerals(painter, text, size, color);
    let rect = egui::Align2::RIGHT_CENTER.anchor_size(at, galley.size());
    painter.galley(rect.min, galley, color);
}

pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

/// Gives the native windows the appearance of `mode` on macOS, so a Dark SoundCraft has dark title bars on a light Mac.
/// egui passes its preference on to every window, also to one that opens later. Elsewhere the windows follow the OS:
/// winit's Windows backend puts the OS's title bar back at the next OS change.
pub(crate) fn dress_windows(ctx: &egui::Context, mode: ThemeMode) {
    let want = match mode {
        ThemeMode::Dark if cfg!(target_os = "macos") => egui::ThemePreference::Dark,
        ThemeMode::Light if cfg!(target_os = "macos") => egui::ThemePreference::Light,
        _ => egui::ThemePreference::System,
    };
    if ctx.options(|options| options.theme_preference) == want {
        return;
    }
    // A window with an appearance of its own hears of no OS change. As it gives that up, winit reports the OS's theme
    // only if it differs from the window's: so the window first takes the theme last heard of, and egui lets go of it
    // at the end of the pass. A change missed in between is then reported.
    if want == egui::ThemePreference::System
        && let Some(heard) = ctx.system_theme()
    {
        let heard = if heard == egui::Theme::Light { egui::SystemTheme::Light } else { egui::SystemTheme::Dark };
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::SetTheme(heard));
    }
    ctx.set_theme(want);
}

/// Make `light` (or dark) the active palette and apply its visuals. Call only when it changes.
pub fn apply(ctx: &egui::Context, light: bool) {
    LIGHT_THEME.store(light, Ordering::Relaxed);
    let v = visuals(&Tokens::current(), light);
    // Both egui style branches must use our resolved palette: egui can select either branch
    // as the OS changes, including while SoundCraft's manual Light/Dark choice stays fixed.
    ctx.all_styles_mut(|s| {
        s.visuals = v.clone();
        s.spacing.item_spacing = egui::vec2(6.0, 4.0);
        s.spacing.button_padding = egui::vec2(6.0, 2.0);
        s.interaction.tooltip_delay = 0.4;
    });
    ctx.replace_widget_theme::<TextEditStyle>(FieldStyle);
    ctx.replace_widget_theme::<CheckboxStyle>(BoxStyle);
    ctx.replace_widget_theme::<ButtonStyle>(ValueStyle);
}

/// egui's visuals in the colours of `t`.
fn visuals(t: &Tokens, light: bool) -> egui::Visuals {
    // What egui adds of its own (the shade of a held button, a tick, an open list) suits the panels, not the mode.
    let mut v = if is_light_under(t.text, t.panel_bg) { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.dark_mode = !light;
    v.panel_fill = t.panel_bg;
    v.window_fill = t.panel_bg2;
    v.extreme_bg_color = t.slot_bg;
    v.faint_bg_color = t.panel_bg2;
    v.selection.bg_fill = t.accent;
    v.selection.stroke.color = t.on_selection;
    v.weak_text_color = Some(t.text_dim);
    if is_light_under(t.text, t.panel_bg) {
        // egui's own light blue is made for a white page.
        v.hyperlink_color = t.accent_dark;
    }
    v.widgets.inactive.weak_bg_fill = t.button;
    v.widgets.inactive.bg_fill = t.button;
    v.widgets.hovered.weak_bg_fill = t.button_hi;
    v.widgets.noninteractive.fg_stroke.color = t.text;
    v.widgets.inactive.fg_stroke.color = t.text;
    v.window_corner_radius = egui::CornerRadius::same(6);
    v.menu_corner_radius = egui::CornerRadius::same(4);
    v.widgets.hovered.bg_stroke = seen(&v, v.widgets.hovered.bg_stroke);
    v
}

/// egui's visuals in SoundCraft's own colours for `mode`; see [`builtin_tokens`].
pub(crate) fn builtin_visuals(mode: Mode) -> egui::Visuals {
    visuals(&builtin_tokens(mode), mode == Mode::Light)
}

/// What a control's outline needs against everything it can stand on.
const EDGE_CONTRAST: f32 = 3.0;

/// The least contrast of an outline in `c` with the panels and the control's own fill.
fn edge_contrast(v: &egui::Visuals, c: Color32) -> f32 {
    [v.panel_fill, v.window_fill, v.extreme_bg_color].into_iter().map(|bg| contrast_ratio(c, bg)).fold(f32::MAX, f32::min)
}

/// `own`, egui's fixed outline for a control in use, or one in the text's colour where custom panels leave `own` too
/// faint: it must not fade when the pointer or the keyboard comes to the control.
fn seen(v: &egui::Visuals, own: egui::Stroke) -> egui::Stroke {
    if edge_contrast(v, own.color) >= EDGE_CONTRAST {
        return own;
    }
    let text = composite(v.widgets.inactive.fg_stroke.color, v.panel_fill);
    egui::Stroke::new(own.width, if edge_contrast(v, text) >= EDGE_CONTRAST { text } else { control_edge(v) })
}

/// The outline of a control at rest, and a slider's rail: the panel mixed toward the text just far enough to stand
/// out (3:1) from the panels and from the control's own fill. Taken from the visuals in force, so it also fits a
/// window that keeps SoundCraft's own colours. When custom colours leave the text too close to the panels, it mixes
/// toward the gray that stands out most instead: black or white, or one in between where some panels are light and
/// others dark.
pub(crate) fn control_edge(v: &egui::Visuals) -> Color32 {
    let apart = |c| edge_contrast(v, c);
    // See-through text shows the panel behind it.
    let mut ink = composite(v.widgets.inactive.fg_stroke.color, v.panel_fill);
    if apart(ink) < EDGE_CONTRAST {
        ink = (0..=255).step_by(3).map(Color32::from_gray).max_by(|a, b| apart(*a).total_cmp(&apart(*b))).unwrap_or(ink);
    }
    // Halve toward the least mix that reaches the target. `hi` always does, if `ink` can.
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..8 {
        let mid = (lo + hi) / 2.0;
        if apart(v.panel_fill.lerp_to_gamma(ink, mid)) >= EDGE_CONTRAST { hi = mid } else { lo = mid }
    }
    v.panel_fill.lerp_to_gamma(ink, hi)
}

/// The outline of the text field or colour swatch that has the keyboard: egui's own colour where it can be [`seen`], but
/// wider than the outline at rest, which it would hardly differ from in Light.
pub(crate) fn focus_edge(v: &egui::Visuals) -> egui::Stroke {
    let own = if v.dark_mode { egui::Visuals::dark() } else { egui::Visuals::light() };
    seen(v, egui::Stroke::new(2.0, own.selection.stroke.color))
}

/// egui's own tick box style, with an outline where egui draws none.
struct BoxStyle;

impl egui::theme::StyleProvider<CheckboxStyle> for BoxStyle {
    fn style(&mut self, args: &StyleArgs<'_>) -> CheckboxStyle {
        let mut style: CheckboxStyle = egui::theme::DefaultStyle.style(args);
        if style.checkbox_frame.stroke.width == 0.0 {
            style.checkbox_frame.fill = args.style.visuals.extreme_bg_color;
            style.checkbox_frame.stroke = egui::Stroke::new(1.0, control_edge(&args.style.visuals));
        }
        style
    }
}

/// Marks a number box or a drop-down list, which egui styles as a button; see [`crate::widgets::value_box`].
pub(crate) const VALUE_BOX: egui::class::ClassName = egui::class::ClassName::from_static("soundcraft::value_box");

/// egui's own button style, with an outline around a [`VALUE_BOX`]: at rest, whether or not a window already gives its
/// controls a line, and while its list is open, where egui's is faint.
struct ValueStyle;

impl egui::theme::StyleProvider<ButtonStyle> for ValueStyle {
    fn style(&mut self, args: &StyleArgs<'_>) -> ButtonStyle {
        let mut style: ButtonStyle = egui::theme::DefaultStyle.style(args);
        if !args.classes.has_class(&VALUE_BOX) {
            return style;
        }
        let edge = egui::Stroke::new(1.0, control_edge(&args.style.visuals));
        let frame = &mut style.atom_layout.frame;
        if frame.stroke.width == 0.0 {
            *frame = frame.apply_stroke_and_expansion_without_layout_shift(edge, 0.0);
        } else if args.state == WidgetState::Inactive || args.classes.has_class(&egui::ComboBox::CLASS_OPEN) {
            // A window may give its controls a line of its own at rest (the MIDI track offsets do): the outline
            // replaces its colour and keeps its width. Hovered and pressed boxes keep their own.
            frame.stroke.color = edge.color;
        }
        style
    }
}

/// egui's own text field style, but for its outline. egui draws none at rest, and draws the focused field's in the
/// colour of text on the selection fill, which reads on the accent and is lost on a panel.
struct FieldStyle;

impl egui::theme::StyleProvider<TextEditStyle> for FieldStyle {
    fn style(&mut self, args: &StyleArgs<'_>) -> TextEditStyle {
        let mut style: TextEditStyle = egui::theme::DefaultStyle.style(args);
        if args.classes.has_class(&egui::TextEdit::CLASS_READ_ONLY) {
            return style;
        }
        let frame = &mut style.atom_layout.frame;
        if args.state == WidgetState::Active {
            *frame = frame.apply_stroke_and_expansion_without_layout_shift(focus_edge(&args.style.visuals), 0.0);
        } else if frame.stroke.width == 0.0 {
            let edge = egui::Stroke::new(1.0, control_edge(&args.style.visuals));
            *frame = frame.apply_stroke_and_expansion_without_layout_shift(edge, 0.0);
        }
        style
    }
}

/// The WCAG contrast ratio of two colours.
pub fn contrast_ratio(a: Color32, b: Color32) -> f32 {
    let l = |c: Color32| {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.040_45 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    };
    let (x, y) = (l(a), l(b));
    (x.max(y) + 0.05) / (x.min(y) + 0.05)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, SoundApp, UiState};
    use serde_json::json;

    #[test]
    fn the_selected_strip_stands_out_on_a_white_and_a_black_panel() {
        // The steps are those of the palette made for such a surface, whichever mode it was picked in.
        for (mode, own, panel) in [(Mode::Dark, Tokens::LIGHT, 255), (Mode::Light, Tokens::DARK, 0)] {
            let mut look = crate::look::CustomLook::default();
            look.set(mode, ColorToken::SurfacePanel, Some(Color32::from_gray(panel)));
            look.set(mode, ColorToken::TextMuted, Some(Color32::from_gray(255 - panel)));
            let t = resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0;
            let step = |a: Color32, b: Color32| (0..3).map(|i| a[i].abs_diff(b[i])).max();
            assert_eq!(step(t.strip_bg, t.strip_selected), step(own.strip_bg, own.strip_selected), "{mode:?}");
        }
    }

    #[test]
    fn test_palette_lock_is_reentrant_and_excludes_other_threads() {
        // Regression for the parallel-run flakes: the process-wide palette must be owned for a
        // whole test, re-entrant on the owning thread (so `SoundApp::new` can take it too), and
        // exclusive against other threads (so a frame cannot flip it mid-test).
        let outer = lock_test_palette();
        let inner = lock_test_palette();
        let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _held = lock_test_palette();
            let _ = tx.send(());
        });
        assert!(rx.recv_timeout(std::time::Duration::from_millis(100)).is_err(), "another thread must wait for the palette lock");
        drop(inner);
        drop(outer);
        drop(app);
        // Other tests compete for the lock too, and some hold it for seconds: allow for a queue.
        assert!(rx.recv_timeout(std::time::Duration::from_secs(120)).is_ok(), "the palette lock must be released when every holder drops it");
    }

    #[test]
    fn error_text_reads_on_a_window_in_both_palettes() {
        for t in [Tokens::DARK, Tokens::LIGHT] {
            assert!(contrast_ratio(t.error_ink(), t.panel_bg2) >= 4.5, "{:?}", t.error_ink());
        }
    }

    #[test]
    fn scroll_thumbs_stand_out_from_their_bar_in_every_palette() {
        // Custom colours: a panel and text of any brightness, close to each other or the same too.
        let grays = || (0..=255).step_by(15).map(Color32::from_gray);
        let custom = grays()
            .flat_map(|panel_bg| grays().flat_map(move |text| [Tokens::DARK, Tokens::LIGHT].map(|t| Tokens { panel_bg, text, text_dim: text, ..t })));
        let brightness = |c: Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
        for t in [Tokens::DARK, Tokens::LIGHT].into_iter().chain(custom) {
            for bg in [t.panel_bg, t.list_gutter()] {
                let (rest, active) = (t.scroll_thumb(bg, false), t.scroll_thumb(bg, true));
                assert!(contrast_ratio(rest, bg) >= 3.0, "{rest:?} on {bg:?}");
                assert!(contrast_ratio(active, bg) >= 4.5, "{active:?} on {bg:?}");
                assert!(contrast_ratio(active, bg) > contrast_ratio(rest, bg), "{active:?} must stand out more than {rest:?} on {bg:?}");
                let lighter = |c| brightness(c) > brightness(bg);
                assert_eq!(lighter(rest), lighter(active), "hovering turns {rest:?} into {active:?} on {bg:?}");
            }
        }
    }

    #[test]
    fn builtin_theme_resolves_to_todays_tokens() {
        // This departs from AGENTS.md rule 28 (assert relations, not exact values) on purpose: the claim under test is
        // that moving the source to craft-theme left the look unchanged, which is a "did not change" relation between
        // the resolved palette and today's. `Tokens::DARK` / `Tokens::LIGHT` hold today's values; every pinned field
        // must come back from resolution exactly as pinned, in both modes.
        let theme = builtin_theme();
        assert_eq!(resolve_palette(&theme, Mode::Dark).0, Tokens::DARK);
        assert_eq!(resolve_palette(&theme, Mode::Light).0, Tokens::LIGHT);
    }

    #[test]
    fn the_mixer_and_the_menu_bar_follow_the_picked_surfaces() {
        for (mode, own) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
            let with = |token, color| {
                let mut look = crate::look::CustomLook::default();
                look.set(mode, token, Some(color));
                resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0
            };
            let greener = |c: Color32, than: Color32| c.g() > than.g() && c.r() < than.r() && c.b() < than.b();
            let green = Color32::from_rgb(own.panel_bg.r() - 30, own.panel_bg.g() + 30, own.panel_bg.b() - 30);
            let t = with(ColorToken::SurfacePanel, green);
            for (new, old) in [(t.strip_bg, own.strip_bg), (t.strip_section, own.strip_section), (t.strip_selected, own.strip_selected)] {
                assert!(greener(new, old), "{mode:?}: a strip stayed {new:?}");
            }
            assert_ne!(t.strip_bg, t.strip_selected, "{mode:?}: the selected strip still differs");
            let green = Color32::from_rgb(own.toolbar_bg.r() - 20, own.toolbar_bg.g() + 20, own.toolbar_bg.b() - 20);
            assert!(greener(with(ColorToken::SurfaceChrome, green).menu_bar, own.menu_bar), "{mode:?}: the menu bar stayed");
        }
    }

    /// Only the Panel colour is picked: a channel at its end, or text that doesn't read there, must not cost the
    /// selected strip its step or the strips' captions their contrast.
    #[test]
    fn a_selected_strip_stands_out_on_any_picked_panel() {
        let panels = [[0, 255, 255], [255, 0, 0], [255, 255, 0], [0, 0, 255], [255; 3], [0; 3]];
        for (mode, own) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
            for panel in panels.map(rgb) {
                let t = picked(mode, &[(ColorToken::SurfacePanel, panel)]).0;
                let apart = |a: Color32, b: Color32| (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
                let (step, own) = (apart(t.strip_bg, t.strip_selected), apart(own.strip_bg, own.strip_selected));
                assert!(3 * step >= own, "{mode:?}, {panel:?}: the selected strip is {step} away, not {own}");
                let (on_panel, on_strip) = (contrast_ratio(t.section_label, panel), contrast_ratio(t.section_label, t.strip_section));
                assert!(on_strip >= on_panel.min(4.5) - 0.1, "{mode:?}, {panel:?}: captions fall from {on_panel:.2} to {on_strip:.2}");
            }
        }
    }

    /// Where the dim text can't read fully on strips that also keep the selected one apart, they still move toward the
    /// readable end as far as they may.
    #[test]
    fn strips_that_cant_read_fully_still_get_as_readable_as_they_may() {
        for [panel, ink, dim] in [["#ffffff", "#000000", "#757575"], ["#330033", "#ffffff", "#818181"]] {
            let [panel, ink, dim] = [panel, ink, dim].map(|c| crate::look::parse_color(c).unwrap());
            for mode in [Mode::Dark, Mode::Light] {
                let t = picked(mode, &[(ColorToken::SurfacePanel, panel), (ColorToken::TextNormal, ink), (ColorToken::TextMuted, dim)]).0;
                let own = steps_for(ink, panel);
                let still = strips_beside(panel, own.panel_bg, [own.strip_bg, own.strip_selected, own.strip_section]);
                let worst = |strips: [Color32; 3]| strips.map(|c| contrast_ratio(dim, c)).into_iter().fold(f32::MAX, f32::min);
                let (now, before) = (worst([t.strip_bg, t.strip_selected, t.strip_section]), worst(still));
                assert!(now > before + 0.1, "{mode:?} {panel:?}: {now:.2} to 1, and {before:.2} where they started");
                assert_ne!(t.strip_bg, t.strip_selected, "{mode:?} {panel:?}: the selected strip still differs");
            }
        }
    }

    /// Panels and Toolbars are picked on their own, so what is written on a toolbar box can't share the counters' ink.
    #[test]
    fn toolbar_values_read_when_only_panels_or_only_toolbars_are_picked() {
        for (mode, far) in [(Mode::Dark, 255), (Mode::Light, 0)] {
            let (far, ink) = (Color32::from_gray(far), Color32::from_gray(255 - far));
            let panel = [(ColorToken::SurfacePanel, far), (ColorToken::TextNormal, ink), (ColorToken::TextMuted, ink)];
            for picks in [&panel[..], &[(ColorToken::SurfaceChrome, far)]] {
                let t = picked(mode, picks).0;
                for (what, ink, on) in [
                    ("value", t.group_text, t.toolbar_group),
                    ("label", t.group_label, t.toolbar_group),
                    ("counter", t.counter_text, t.counter_bg),
                    ("counter's label", t.counter_label, t.counter_bg),
                ] {
                    let ratio = contrast_ratio(ink, on);
                    assert!(ratio >= 4.5, "{mode:?}, {what}: {ink:?} on {on:?} is {ratio:.2}");
                }
            }
        }
    }

    /// The palette the app draws with when `picks` are set in `mode`, and the theme it comes from.
    fn picked(mode: Mode, picks: &[(ColorToken, Color32)]) -> (Tokens, ThemeDef) {
        let mut look = crate::look::CustomLook::default();
        for (token, color) in picks {
            look.set(mode, *token, Some(*color));
        }
        let theme = theme_in_force(&look);
        (resolve_palette(&theme, mode).0, theme)
    }

    /// What people write on the controls and rulers, on what it stands on.
    fn control_pairs(t: &Tokens) -> Vec<(&'static str, Color32, Color32)> {
        let mut pairs = vec![
            ("button", t.text, t.button),
            ("dim text on a button", t.text_dim, t.button),
            ("hovered button", t.text, t.button_hi),
            ("text field", t.text, t.slot_bg),
            ("hint in a text field", t.text_dim, t.slot_bg),
            ("insert", t.text, t.insert_face[0]),
            ("insert's lower half", t.text, t.insert_face[1]),
            ("muted send", t.muted_send, t.insert_face[0]),
            ("muted send's lower half", t.muted_send, t.insert_face[1]),
            ("bypassed insert", t.text, t.slot_bypassed[0]),
            ("empty slot's letter", t.text_dim, t.slot_empty),
            ("empty slot's letter in a track column", t.column_text, t.column_slot),
            ("comment", t.text, t.comment_bg),
            ("ruler number", t.ruler_text, t.ruler_bg),
            ("ruler name", t.ruler_text, t.ruler_label_bg),
            ("main ruler", t.main_ruler().1, t.main_ruler().0),
            ("tempo", t.marker_text, t.tempo_ruler),
            ("meter", t.marker_text, t.meter_ruler),
            ("marker in a track", t.marker_text, t.marker_ruler),
            ("counter", t.counter_text, t.counter_bg),
            ("big counter", t.counter_text, t.big_counter_bg),
            ("counter's label", t.counter_label, t.counter_bg),
            ("edit mode that is off", t.mode_off_text, t.mode_off),
        ];
        let modes = [t.auto_read, t.auto_write, t.auto_touch, t.auto_latch];
        pairs.extend(modes.iter().flat_map(|ink| [t.button, t.slot_face[0], t.slot_face[1]].map(|on| ("automation mode", *ink, on))));
        pairs
    }

    #[test]
    fn controls_rulers_and_the_counter_follow_a_picked_panel_colour() {
        for (mode, own) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
            let green = Color32::from_rgb(own.panel_bg.r() - 25, own.panel_bg.g() + 25, own.panel_bg.b() - 25);
            let (t, theme) = picked(mode, &[(ColorToken::SurfacePanel, green)]);
            let tint = |c: Color32| i32::from(c.g()) * 2 - i32::from(c.r()) - i32::from(c.b());
            for (what, new, old) in [
                ("button", t.button, own.button),
                ("hovered button", t.button_hi, own.button_hi),
                ("text field", t.slot_bg, own.slot_bg),
                ("insert", t.insert_face[0], own.insert_face[0]),
                ("empty slot", t.slot_empty, own.slot_empty),
                ("track column", t.column_bg, own.column_bg),
                ("ruler", t.ruler_bg, own.ruler_bg),
                ("counter", t.counter_bg, own.counter_bg),
            ] {
                assert!(tint(new) > tint(old), "{mode:?}: the {what} stayed {new:?}");
            }
            assert_ne!(t.button, t.button_hi, "{mode:?}: a hovered button still differs");
            assert_ne!(t.button, t.panel_bg, "{mode:?}: a button still stands out");
            let other = if mode == Mode::Dark { (Mode::Light, Tokens::LIGHT) } else { (Mode::Dark, Tokens::DARK) };
            assert_eq!(resolve_palette(&theme, other.0).0, other.1, "{mode:?}: the other mode changed");
        }
    }

    #[test]
    fn controls_read_on_any_panel_the_picked_text_reads_on() {
        let looks = [
            ("mid-grey", [102; 3], [255; 3]),
            ("near-black", [7, 4, 15], [216, 255, 216]),
            ("cream", [243, 227, 195], [51, 34, 15]),
            ("white", [255; 3], [0; 3]),
            ("black", [0; 3], [255; 3]),
        ];
        for mode in [Mode::Dark, Mode::Light] {
            for (name, panel, text) in looks {
                let picks = [(ColorToken::SurfacePanel, panel), (ColorToken::TextNormal, text), (ColorToken::TextMuted, text)];
                let (t, _) = picked(mode, &picks.map(|(token, c)| (token, rgb(c))));
                for (what, ink, on) in control_pairs(&t) {
                    let ratio = contrast_ratio(ink, on);
                    assert!(ratio >= 4.5, "{name} in {mode:?}, {what}: {ink:?} on {on:?} is {ratio:.2}");
                }
                for on in [t.rack().slot, t.rack().panel_slot] {
                    let ratio = contrast_ratio(t.rack().mark, on);
                    assert!(ratio >= 3.0, "{name} in {mode:?}, mark of an empty Mix slot on {on:?} is {ratio:.2}");
                }
                // One ink serves all three faces, and on a mid-grey panel none reaches 4.5 on each. Then the name reads as
                // well as the picked text does there.
                let faces = [t.button_hi, crate::widgets::shade(t.slot_face[0], KEY_TOP), crate::widgets::shade(t.slot_face[1], KEY_TOP)];
                for on in faces {
                    for ink in [t.auto_write_hover, t.auto_touch_hover, t.auto_latch_hover] {
                        let (ratio, goal) = (contrast_ratio(ink, on), contrast_ratio(t.text, on).min(4.5));
                        assert!(ratio >= goal, "{name} in {mode:?}, automation mode under the pointer: {ink:?} on {on:?} is {ratio:.2}");
                    }
                }
            }
        }
    }

    /// Dark dim text and light normal text both read on a mid-tone panel, and neither may be lost on what is beside it.
    #[test]
    fn dark_and_light_text_both_read_on_controls_beside_a_mid_tone_panel() {
        for mode in [Mode::Dark, Mode::Light] {
            for (text, dim) in [(Color32::WHITE, Color32::BLACK), (Color32::BLACK, Color32::WHITE)] {
                let picks = [(ColorToken::SurfacePanel, rgb([117; 3])), (ColorToken::TextNormal, text), (ColorToken::TextMuted, dim)];
                let (t, _) = picked(mode, &picks);
                for (what, ink, on) in control_pairs(&t).into_iter().filter(|(_, ink, _)| [text, dim].contains(ink)) {
                    let (ratio, goal) = (contrast_ratio(ink, on), contrast_ratio(ink, t.panel_bg).min(4.5));
                    assert!(ratio >= goal, "{mode:?}, {what}: {ink:?} on {on:?} is {ratio:.2}");
                }
            }
            let picks =
                [(ColorToken::SurfacePanel, rgb([117; 3])), (ColorToken::TextNormal, Color32::WHITE), (ColorToken::TextMuted, Color32::WHITE)];
            let (fill, ink) = picked(mode, &picks).0.main_ruler();
            assert!(contrast_ratio(ink, fill) >= 4.5, "{mode:?}, main ruler: {ink:?} on {fill:?}");
        }
    }

    #[test]
    fn the_timebase_keys_marks_show_on_a_panel_of_their_own_colour() {
        for mode in [Mode::Dark, Mode::Light] {
            for panel in [Tokens::DARK.readouts.samples, Tokens::DARK.readouts.ticks, Tokens::LIGHT.readouts.samples, Tokens::LIGHT.readouts.ticks] {
                let picks = [(ColorToken::SurfacePanel, panel), (ColorToken::TextNormal, Color32::BLACK), (ColorToken::TextMuted, Color32::BLACK)];
                let (t, _) = picked(mode, &picks);
                for (mark, on) in [t.readouts.samples, t.readouts.ticks].into_iter().flat_map(|mark| t.slot_face.map(|on| (mark, on))) {
                    let ratio = contrast_ratio(mark, on);
                    assert!(ratio >= 3.0, "{panel:?} in {mode:?}: {mark:?} on {on:?} is {ratio:.2}");
                }
            }
        }
    }

    #[test]
    fn a_selected_row_reads_on_a_panel_made_for_the_other_mode() {
        for (mode, own, other) in [(Mode::Dark, Tokens::DARK, Tokens::LIGHT), (Mode::Light, Tokens::LIGHT, Tokens::DARK)] {
            let picks = [(ColorToken::SurfacePanel, other.panel_bg), (ColorToken::TextNormal, other.text), (ColorToken::TextMuted, other.text_dim)];
            let (t, theme) = picked(mode, &picks);
            for ink in [t.text, t.text_dim] {
                let ratio = contrast_ratio(ink, t.row_selected);
                assert!(ratio >= 4.5, "{mode:?}: {ink:?} on a selected row is {ratio:.2}");
            }
            assert_ne!(t.row_selected, t.panel_bg, "{mode:?}: a selected row still stands out");
            let on_row = |w: &craft_theme::ContrastCheck| w.bg == ColorToken::StateSelected;
            assert!(!resolve_palette(&theme, mode).1.iter().any(on_row), "{mode:?}: nothing left to warn about");

            let mine = rgb([200, 40, 40]);
            let (t, _) = picked(mode, &[picks[0], picks[1], picks[2], (ColorToken::StateSelected, mine)]);
            assert_eq!(t.row_selected, mine, "{mode:?}: a picked row colour stays");
            let (t, _) = picked(mode, &[picks[0], picks[1], picks[2], (ColorToken::StateSelected, own.row_selected)]);
            assert_eq!(t.row_selected, own.row_selected, "{mode:?}: also when it is SoundCraft's own");
            let near = Color32::from_rgb(own.panel_bg.r(), own.panel_bg.g() + 6, own.panel_bg.b());
            let (t, _) = picked(mode, &[(ColorToken::SurfacePanel, near)]);
            assert_eq!(t.row_selected, own.row_selected, "{mode:?}: a panel of the mode's own kind keeps its rows");
        }
    }

    #[test]
    fn a_selected_row_reads_in_every_ready_made_look() {
        for (mode, own) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
            for (ink, least) in [(own.text, 4.5), (own.text_dim, 4.5), (own.visible_dot, 3.0)] {
                assert_eq!(own.on_row(ink, least), ink, "{mode:?}: SoundCraft's own rows keep their colours");
            }
            for look in crate::look::PRESETS.iter() {
                let t = resolve_palette(&theme_in_force(&look.look), mode).0;
                let row = composite(t.row_selected, t.panel_bg);
                for (ink, least) in [(t.text, 4.5), (t.text_dim, 4.5), (t.visible_dot, 3.0)] {
                    let ratio = contrast_ratio(t.on_row(ink, least), row);
                    assert!(ratio >= least, "{}, {mode:?}: {ink:?} on {row:?} is {ratio:.2}", look.id);
                }
                let [dim, text] = [t.text_dim, t.text].map(|ink| contrast_ratio(t.on_row(ink, 4.5), row));
                assert!(dim <= text, "{}, {mode:?}: dim text stands out more ({dim:.2}) than normal text ({text:.2})", look.id);
            }
        }
    }

    #[test]
    fn a_translucent_text_or_row_color_still_reads_on_a_selected_row() {
        let half = Color32::from_black_alpha(128);
        let faint = Tokens { text: half, ..Tokens::LIGHT };
        assert_eq!(faint.on_row(faint.text, 4.5), Color32::BLACK, "half black is 3.5:1 on the row");
        // The row is grey over one panel and black over the other: nothing reads at 4.5:1 on both.
        let apart = Tokens { panel_bg: Color32::WHITE, panel_bg2: Color32::BLACK, row_selected: half, ..Tokens::LIGHT };
        assert_eq!(apart.on_row(apart.text, 4.5), Color32::WHITE, "the one that reads best");
    }

    #[test]
    fn a_selected_row_shows_on_a_panel_of_its_own_color() {
        for (mode, panel, other) in [(Mode::Dark, "#b0c4de", Tokens::LIGHT), (Mode::Light, "#3a4a66", Tokens::DARK)] {
            let panel = crate::look::parse_color(panel).unwrap();
            let (t, _) =
                picked(mode, &[(ColorToken::SurfacePanel, panel), (ColorToken::TextNormal, other.text), (ColorToken::TextMuted, other.text_dim)]);
            let ratio = contrast_ratio(t.row_selected, panel);
            assert!(ratio >= 1.1, "{mode:?}: the selected row is {ratio:.2} from the panel");
            assert!(contrast_ratio(t.text, t.row_selected) >= 4.5, "{mode:?}: its name reads");
        }
    }

    #[test]
    fn captions_and_strip_numbers_read_wherever_the_picked_text_reads() {
        for mode in [Mode::Dark, Mode::Light] {
            for (panel, raised, text) in
                [([102; 3], [110; 3], [255; 3]), ([243, 227, 195], [251, 240, 216], [51, 34, 15]), ([7, 4, 15], [18, 10, 36], [216, 255, 216])]
            {
                let mut look = crate::look::CustomLook::default();
                let picks = [
                    (ColorToken::SurfacePanel, panel),
                    (ColorToken::SurfaceRaised, raised),
                    (ColorToken::TextNormal, text),
                    (ColorToken::TextMuted, text),
                ];
                for (token, color) in picks {
                    look.set(mode, token, Some(rgb(color)));
                }
                let t = resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0;
                let top = |c| crate::widgets::shade(c, crate::mix_window::BODY_SHADE);
                let pairs = [
                    ("panel title", t.header_text, t.panel_bg2),
                    ("strip caption", t.section_label, t.strip_section),
                    ("column title", t.column_title_text, t.column_title_bg),
                    ("strip number", t.text_dim, top(t.strip_bg)),
                    ("selected strip number", t.text_dim, top(t.strip_selected)),
                ];
                for (what, ink, on) in pairs {
                    let ratio = contrast_ratio(ink, on);
                    assert!(ratio >= 4.5, "{mode:?}, {what}: {ink:?} on {on:?} is {ratio:.2}");
                }
            }
        }
    }

    /// The captions of the inserts and the sends stand on the strip itself.
    #[test]
    fn strip_captions_read_on_the_strip_in_every_ready_made_look() {
        for mode in [Mode::Dark, Mode::Light] {
            for look in crate::look::PRESETS.iter() {
                let rack = resolve_palette(&theme_in_force(&look.look), mode).0.rack();
                for on in [rack.ground, rack.panel] {
                    let ratio = contrast_ratio(rack.caption, on);
                    assert!(ratio >= 4.5, "{}, {mode:?}: {:?} on {on:?} is {ratio:.2}", look.id, rack.caption);
                }
            }
        }
    }

    /// Both windows of the Video window have their own background, and a picked colour can change either.
    #[test]
    fn the_quiet_caption_reads_and_steps_back_for_picked_colors() {
        let read = |t: &Tokens| {
            for behind in [t.panel_bg, t.panel_bg2] {
                let ratio = contrast_ratio(quiet_caption(t, behind), behind);
                assert!(ratio >= 4.5, "{ratio:.2} on {behind:?}");
            }
        };
        let (dark, light) = (Tokens::DARK, Tokens::LIGHT);
        read(&dark);
        read(&light);
        assert!(contrast_ratio(quiet_caption(&dark, dark.panel_bg), dark.panel_bg) < contrast_ratio(dark.text_dim, dark.panel_bg));
        assert_eq!(quiet_caption(&light, light.panel_bg), light.text_dim);
        // A panel the quiet shade doesn't read on, and a dim colour of the user's own.
        read(&Tokens { panel_bg: rgb([80; 3]), panel_bg2: rgb([80; 3]), ..dark });
        let own = Tokens { text_dim: rgb([200, 220, 255]), ..dark };
        assert_eq!(quiet_caption(&own, own.panel_bg), own.text_dim);
    }

    /// Raised panels keep their colour when only the panels are picked, and the column titles keep theirs with them.
    #[test]
    fn strip_captions_and_column_titles_read_when_only_the_panels_are_picked() {
        for (mode, far) in [(Mode::Dark, 255), (Mode::Light, 0)] {
            let (far, ink) = (Color32::from_gray(far), Color32::from_gray(255 - far));
            let t = picked(mode, &[(ColorToken::SurfacePanel, far), (ColorToken::TextNormal, ink), (ColorToken::TextMuted, ink)]).0;
            for (what, ink, on) in [("strip caption", t.section_label, t.strip_section), ("column title", t.column_title_text, t.column_title_bg)] {
                let ratio = contrast_ratio(ink, on);
                assert!(ratio >= 4.5, "{mode:?}, {what}: {ink:?} on {on:?} is {ratio:.2}");
            }
        }
    }

    #[test]
    fn a_strip_caption_reads_where_only_the_dim_text_does() {
        let gray = rgb([117; 3]);
        for mode in [Mode::Dark, Mode::Light] {
            for (text, dim) in [(Color32::BLACK, Color32::WHITE), (Color32::WHITE, Color32::BLACK)] {
                let picks = [
                    (ColorToken::SurfacePanel, gray),
                    (ColorToken::SurfaceRaised, gray),
                    (ColorToken::TextNormal, text),
                    (ColorToken::TextMuted, dim),
                ];
                let t = picked(mode, &picks).0;
                let ratio = contrast_ratio(t.section_label, t.strip_section);
                assert!(ratio >= 4.5, "{mode:?}: {:?} on {:?} is {ratio:.2}", t.section_label, t.strip_section);
            }
        }
    }

    #[test]
    fn a_custom_lane_colour_shows_on_selected_tracks_too() {
        let look = |token, mode, color| {
            let mut look = crate::look::CustomLook::default();
            look.set(mode, token, Some(color));
            resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0
        };
        for (mode, own) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
            assert_eq!(look(ColorToken::SurfacePanel, mode, rgb([64, 80, 96])).playlist_alt, own.playlist_alt, "only a lane colour moves it");
            for lane in [[255, 0, 0], [0, 0, 0], [255, 255, 255], [32, 48, 64], [128, 128, 128], [250, 240, 200]].map(rgb) {
                let t = look(ColorToken::SurfaceLane, mode, lane);
                assert_ne!(t.playlist_alt, own.playlist_alt, "{mode:?} {lane:?}: the selected lane must follow the custom colour");
                let (ours, apart) = (contrast_ratio(own.playlist_alt, own.playlist_bg), contrast_ratio(t.playlist_alt, t.playlist_bg));
                assert!(apart > ours, "{mode:?} {lane:?}: selected and unselected lanes must be told apart ({apart:.2} to 1)");
                if contrast_ratio(t.text, lane) >= 4.5 {
                    let reads = contrast_ratio(t.text, t.playlist_alt);
                    assert!(reads >= 4.5, "{mode:?} {lane:?}: text that reads on the lane must read on the selected one ({reads:.2} to 1)");
                }
            }
        }
    }

    #[test]
    fn a_custom_accent_shows_on_the_open_tab_too() {
        for (mode, own) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
            for accent in [[0, 200, 60], [255, 220, 0], [120, 0, 0], [255, 255, 255]].map(rgb) {
                let mut look = crate::look::CustomLook::default();
                look.set(mode, ColorToken::AccentIndicator, Some(accent));
                let t = resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0;
                assert_ne!(t.accent_dark, own.accent_dark, "{mode:?} {accent:?}: the open tab must follow the picked accent");
                let reads = contrast_ratio(Color32::WHITE, t.accent_dark);
                assert!(reads >= 4.5, "{mode:?} {accent:?}: its white text must read ({reads:.2} to 1)");
                let link = contrast_ratio(t.panel_bg, t.accent_dark);
                assert!(mode == Mode::Dark || link >= 4.5, "{accent:?}: a link must read on the light panels ({link:.2} to 1)");
            }
        }
    }

    #[test]
    fn the_open_tab_and_links_read_with_a_see_through_accent_and_picked_windows() {
        let with = |mode, picks: &[(ColorToken, &str)]| {
            let mut look = crate::look::CustomLook::default();
            for (token, color) in picks {
                look.set(mode, *token, crate::look::parse_color(color));
            }
            resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0
        };
        for accent in ["#3e74b440", "#fadc3c80", "#ffffff80"] {
            for mode in [Mode::Dark, Mode::Light] {
                let t = with(mode, &[(ColorToken::AccentIndicator, accent)]);
                let ratio = contrast_ratio(Color32::WHITE, composite(t.accent_dark, t.panel_bg2));
                assert!(ratio >= 4.5, "{mode:?} {accent}: white on the open tab is {ratio:.2}");
            }
        }
        let t = with(Mode::Light, &[(ColorToken::AccentIndicator, "#00c83c"), (ColorToken::SurfaceRaised, "#a0a0a0")]);
        let ratio = contrast_ratio(t.accent_dark, t.panel_bg2);
        assert!(ratio >= 4.5, "a link in a window is {ratio:.2}");
    }

    #[test]
    fn mapped_fields_are_read_from_the_resolved_theme() {
        // Resolution starts from the tables, so the parity test above would still pass if a field stopped being
        // read from craft-theme. This list is kept apart from `SEMANTIC` on purpose: pin each token to a colour no
        // table uses and check the field follows it, in both modes.
        let expected: [(ColorToken, fn(&Tokens) -> Color32); 16] = [
            (ColorToken::SurfaceBackground, |t| t.window_bg),
            (ColorToken::SurfacePanel, |t| t.panel_bg),
            (ColorToken::SurfaceRaised, |t| t.panel_bg2),
            (ColorToken::SurfaceChrome, |t| t.toolbar_bg),
            (ColorToken::SurfaceLane, |t| t.playlist_bg),
            (ColorToken::SurfaceSunken, |t| t.slot_bg),
            (ColorToken::SurfaceControl, |t| t.button),
            (ColorToken::StateHover, |t| t.button_hi),
            (ColorToken::StateSelected, |t| t.row_selected),
            (ColorToken::LineBorder, |t| t.border),
            (ColorToken::LineControlEdge, |t| t.button_border),
            (ColorToken::TextNormal, |t| t.text),
            (ColorToken::TextMuted, |t| t.text_dim),
            (ColorToken::AccentIndicator, |t| t.accent),
            (ColorToken::OverlayGrid, |t| t.grid_line),
            (ColorToken::OverlayCaret, |t| t.insertion),
        ];
        let marker = |i: usize, mode: Mode| {
            let i = u8::try_from(i).unwrap_or(u8::MAX);
            Rgba([1 + i * 13, if mode == Mode::Light { 3 } else { 251 }, 255 - i * 7, 255])
        };
        let pins = |mode| -> Pins { expected.iter().enumerate().map(|(i, (token, _))| (*token, marker(i, mode))).collect() };
        let mut theme = builtin_theme();
        theme.pins = ModePins { light: pins(Mode::Light), dark: pins(Mode::Dark) };
        for mode in [Mode::Dark, Mode::Light] {
            let resolved = resolve_palette(&theme, mode).0;
            for (i, (token, field)) in expected.iter().enumerate() {
                let [r, g, b, _] = marker(i, mode).0;
                assert_eq!(field(&resolved), Color32::from_rgb(r, g, b), "{token:?} in {mode:?} must come from craft-theme");
            }
        }
    }

    #[test]
    fn craft_ui_widgets_draw_with_soundcrafts_colours() {
        // The hand-off under test: the root SoundCraft gives the craft-ui runtime carries SoundCraft's theme, so a
        // craft-ui check box paints its label, its checked fill and its empty well with SoundCraft's text, accent and
        // well colours in each mode. The label and well colours are SoundCraft's own; the accent is the one craft-theme's
        // suite theme already gives SoundCraft, so the label and well checks are the ones that catch a lost hand-off.
        use craft_ui::contract::{Bind, Props as _, Show as _};
        fn collect(shape: &egui::Shape, out: &mut Vec<Color32>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| collect(shape, out)),
                egui::Shape::Rect(rect) => out.extend([rect.fill, rect.stroke.color]),
                egui::Shape::Path(path) => {
                    out.push(path.fill);
                    if let egui::epaint::ColorMode::Solid(color) = path.stroke.color {
                        out.push(color);
                    }
                }
                egui::Shape::Circle(circle) => out.extend([circle.fill, circle.stroke.color]),
                egui::Shape::LineSegment { stroke, .. } => out.push(stroke.color),
                egui::Shape::Text(text) => {
                    out.push(text.fallback_color);
                    out.extend(text.galley.job.sections.iter().map(|section| section.format.color));
                }
                _ => {}
            }
        }
        let _palette = lock_test_palette();
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        // What one box paints, alone in the window, a frame at a time as the app runs: the root, then `logic`.
        let paint = |app: &mut SoundApp, on: bool| {
            let mut painted = Vec::new();
            // The first passes measure; the last one's shapes are what the window shows.
            for _ in 0..3 {
                app.before_input(&ctx, &egui::RawInput::default());
                let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                    app.logic(ui.ctx());
                    ui.push_id(on, |ui| {
                        let mut value = on;
                        craft_ui::choice::Checkbox::new(Bind::bound(&mut value)).label("Loop".to_owned()).show(ui);
                    });
                });
                output.textures_delta.clear();
                painted.clear();
                output.shapes.iter().for_each(|clipped| collect(&clipped.shape, &mut painted));
            }
            painted
        };
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            app.ui.theme = mode;
            let checked = paint(&mut app, true);
            let empty = paint(&mut app, false);
            let t = Tokens::current();
            assert_eq!(is_light(), mode == ThemeMode::Light);
            for (what, painted) in [("checked", &checked), ("empty", &empty)] {
                assert!(painted.contains(&t.text), "the {what} box's label must be SoundCraft's text ({mode:?}); painted {painted:?}");
            }
            assert!(checked.contains(&t.accent), "the checked box must fill with SoundCraft's accent ({mode:?}); painted {checked:?}");
            assert!(!checked.contains(&t.slot_bg), "the checked box must not show the empty well ({mode:?}); painted {checked:?}");
            assert!(empty.contains(&t.slot_bg), "the empty box must show SoundCraft's well ({mode:?}); painted {empty:?}");
            assert!(!empty.contains(&t.accent), "the empty box must not fill with the accent ({mode:?}); painted {empty:?}");
        }
    }

    #[test]
    fn craft_ui_accent_ink_reads_as_it_did_in_the_suite_theme() {
        // Before SoundCraft gave craft-ui its own theme, the runtime resolved the suite theme with SoundCraft's entry in
        // it. Accent-coloured text and the marks on the accent must read the same with SoundCraft's own theme.
        let suite = craft_theme::builtins().iter().find(|t| t.id.as_str() == "craft.artcraft").expect("the suite theme is built in");
        let app = craft_theme::AppId::parse("soundcraft").unwrap();
        let ours = builtin_theme();
        for mode in [Mode::Dark, Mode::Light] {
            let appearance =
                Appearance { mode, contrast: Contrast::Standard, size: Size::Compact, text_size: TextSize::Small, reduced_motion: false };
            let before = craft_theme::resolve(suite, appearance, Some(&app)).tokens.color;
            let now = craft_theme::resolve(&ours, appearance, Some(&app)).tokens.color;
            for token in [ColorToken::AccentText, ColorToken::TextOnAccentIndicator] {
                assert_eq!(now.get(token), before.get(token), "{token:?} in {mode:?}");
            }
        }
    }

    #[test]
    fn craft_ui_chrome_switches_mode_in_the_frame_soundcrafts_painting_does() {
        // The root is built in the raw-input hook, before `logic` applies a new palette: it must name the palette that
        // frame applies, not the last frame's, or craft-ui's chrome lags SoundCraft's own painting by a frame.
        let _palette = lock_test_palette();
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let frame = |app: &mut SoundApp| {
            app.before_input(&ctx, &egui::RawInput::default());
            let mut panel = None;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                app.logic(ui.ctx());
                panel = Some(craft_ui::runtime::env::Env::of(ui).tokens.color.get(ColorToken::SurfacePanel));
            });
            output.textures_delta.clear();
            panel
        };
        for (from, to) in [(ThemeMode::Dark, ThemeMode::Light), (ThemeMode::Light, ThemeMode::Dark)] {
            app.ui.theme = from;
            frame(&mut app);
            frame(&mut app);
            // As `ui.theme` sets it: the next frame is the first that shows the new mode.
            app.ui.theme = to;
            let panel = frame(&mut app);
            assert_eq!(panel, Some(to_rgba(Tokens::current().panel_bg)), "craft-ui's panel must switch with SoundCraft's ({from:?} to {to:?})");
            assert_eq!(is_light(), to == ThemeMode::Light);
        }
    }

    #[test]
    fn follow_system_switches_craft_ui_in_the_frame_the_os_theme_changes() {
        // With Follow System the new OS theme arrives in the frame's raw input, which egui stores only when the pass
        // begins: the root, built in the raw-input hook before that, must read it from the input as `logic` will see
        // it, or the shared controls keep the old mode for a frame while SoundCraft's own painting switches.
        let _palette = lock_test_palette();
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.theme = ThemeMode::System;
        let frame = |app: &mut SoundApp, os: egui::Theme| {
            let raw = egui::RawInput { system_theme: Some(os), ..Default::default() };
            app.before_input(&ctx, &raw);
            let mut seen = None;
            let mut output = ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                let shared = craft_ui::runtime::env::Env::of(ui).tokens.color.get(ColorToken::SurfacePanel);
                // `SoundApp::ui` gives its root egui's style as `logic` left it.
                seen = Some((shared, ui.ctx().global_style().visuals.dark_mode));
            });
            output.textures_delta.clear();
            seen
        };
        for (from, to) in [(egui::Theme::Dark, egui::Theme::Light), (egui::Theme::Light, egui::Theme::Dark)] {
            frame(&mut app, from);
            frame(&mut app, from);
            // The first frame whose input reports the new OS theme.
            let seen = frame(&mut app, to);
            let light = to == egui::Theme::Light;
            assert_eq!(is_light(), light, "SoundCraft's palette must follow the OS ({from:?} to {to:?})");
            let (shared, dark_mode) = seen.expect("the pass ran");
            assert_eq!(dark_mode, !light, "egui's own controls must follow the OS in that frame ({from:?} to {to:?})");
            assert_eq!(shared, to_rgba(Tokens::current().panel_bg), "craft-ui's panel must follow the OS in that frame ({from:?} to {to:?})");
        }
    }

    #[test]
    fn follow_system_reads_the_desktop_setting_once_per_frame() {
        // No OS theme in the input (Linux): Follow System falls back to the desktop's setting, which can change between
        // two reads. The root (built before the pass) and `logic` must use one reading, or craft-ui's controls and
        // SoundCraft's own painting show different modes in that frame.
        let _palette = lock_test_palette();
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.theme = ThemeMode::System;
        let reads = std::rc::Rc::new(std::cell::Cell::new(0u32));
        let counted = std::rc::Rc::clone(&reads);
        // Flips on every read.
        crate::appearance::tests::set_desktop(Some(Box::new(move || {
            counted.set(counted.get() + 1);
            Some(if counted.get().is_multiple_of(2) { egui::Theme::Light } else { egui::Theme::Dark })
        })));
        for n in 0..4 {
            let raw = egui::RawInput::default();
            app.before_input(&ctx, &raw);
            let mut seen = None;
            let mut output = ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                let shared = craft_ui::runtime::env::Env::of(ui).tokens.color.get(ColorToken::SurfacePanel);
                seen = Some((shared, ui.ctx().global_style().visuals.dark_mode));
            });
            output.textures_delta.clear();
            let (shared, dark_mode) = seen.expect("the pass ran");
            assert_eq!(dark_mode, !is_light(), "frame {n}: egui's controls and SoundCraft's palette disagree");
            assert_eq!(shared, to_rgba(Tokens::current().panel_bg), "frame {n}: craft-ui's panel and SoundCraft's palette disagree");
        }
        assert!(reads.get() >= 2, "the desktop's setting was not read");
        crate::appearance::tests::set_desktop(None);
    }

    #[test]
    fn dark_is_the_default() {
        assert_eq!(ThemeMode::default(), ThemeMode::Dark);
        assert_eq!(UiState::default().theme, ThemeMode::Dark);
        assert_eq!(UiState::default().language, crate::localization::Language::English);
        // Prefs saved before the setting existed load as Dark.
        let old: UiState = serde_json::from_value(json!({"show_tracks_list": false})).unwrap();
        assert_eq!(old.theme, ThemeMode::Dark);
        assert_eq!(old.language, crate::localization::Language::English);
        assert!(!old.show_tracks_list);
    }

    #[test]
    fn modes_round_trip_through_prefs() {
        for mode in ThemeMode::ALL {
            assert_eq!(ThemeMode::parse(mode.id()), Some(mode));
            let ui = UiState { theme: mode, ..UiState::default() };
            let back: UiState = serde_json::from_value(serde_json::to_value(&ui).unwrap_or_default()).unwrap_or_default();
            assert_eq!(back.theme, mode);
        }
        assert_eq!(ThemeMode::parse(" Light "), Some(ThemeMode::Light));
        assert_eq!(ThemeMode::parse("sepia"), None);
    }

    #[test]
    fn theme_command_sets_and_reports_the_mode() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert_eq!(app.run("ui.theme", json!({})), Ok(json!({"mode": "dark"})));
        assert_eq!(app.run("ui.theme", json!({"mode": "light"})), Ok(json!({"mode": "light"})));
        assert_eq!(app.ui.theme, ThemeMode::Light);
        assert!(app.run("ui.theme", json!({"mode": "sepia"})).is_err());
        assert_eq!(app.ui.theme, ThemeMode::Light);
        assert_eq!(app.run("ui.theme", json!({"mode": "system"})), Ok(json!({"mode": "system"})));
        assert!(crate::menus::UI_COMMANDS.iter().any(|c| c.0 == "ui.theme"));
    }

    #[test]
    fn language_command_sets_reports_and_validates_the_language() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        assert_eq!(app.run("ui.language", json!({})), Ok(json!({"language": "en"})));
        assert_eq!(app.run("ui.language", json!({"language": "pt-BR"})), Ok(json!({"language": "pt-BR"})));
        assert_eq!(app.ui.language, crate::localization::Language::PortugueseBrazil);
        let error = app.run("ui.language", json!({"language": "xx"})).unwrap_err();
        for language in crate::localization::Language::ALL {
            assert!(error.contains(language.id()), "{error} does not list {}", language.id());
        }
        assert_eq!(app.ui.language, crate::localization::Language::PortugueseBrazil);
        assert!(crate::menus::UI_COMMANDS.iter().any(|command| command.0 == "ui.language"));
        assert_eq!(app.run("ui.language", json!({"language": "zh-Hans"})), Ok(json!({"language": "zh-Hans"})));
        assert_eq!(app.ui.language, crate::localization::Language::SimplifiedChinese);
        assert_eq!(app.run("ui.language", json!({"language": "cs"})), Ok(json!({"language": "cs"})));
        assert_eq!(app.ui.language, crate::localization::Language::Czech);
    }

    #[test]
    fn language_survives_state_round_trip_and_configuration_recall() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let _ = app.run("ui.language", json!({"language": "pt-BR"}));
        let saved = serde_json::to_value(&app.ui).unwrap_or_default();
        assert_eq!(saved["language"], "pt-BR");
        let restored: crate::UiState = serde_json::from_value(saved.clone()).unwrap_or_default();
        assert_eq!(restored.language, crate::localization::Language::PortugueseBrazil);
        // Language is a global preference like the theme: a saved configuration never changes it.
        let mut snapshot = saved;
        snapshot["language"] = json!("en");
        assert_eq!(crate::panels::windows::recall_configuration(&mut app, &snapshot), Ok(()));
        assert_eq!(app.ui.language, crate::localization::Language::PortugueseBrazil);
    }

    /// The native window's title bar follows a picked mode, and Follow System lets the OS decide again, after the window
    /// took the theme last heard of: without that a change of the OS missed in Dark or Light would never be reported.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_native_window_takes_the_picked_mode() {
        use egui::SystemTheme;
        let _palette = lock_test_palette();
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mut sent = |mode: ThemeMode| {
            app.ui.theme = mode;
            let raw = egui::RawInput { system_theme: Some(egui::Theme::Light), ..Default::default() };
            let mut output = ctx.run_ui(raw, |ui| app.logic(ui.ctx()));
            output.textures_delta.clear();
            let commands = &output.viewport_output[&egui::ViewportId::ROOT].commands;
            commands
                .iter()
                .filter_map(|command| if let egui::ViewportCommand::SetTheme(theme) = command { Some(*theme) } else { None })
                .collect::<Vec<_>>()
        };
        assert_eq!(sent(ThemeMode::Dark), [SystemTheme::Dark]);
        assert_eq!(sent(ThemeMode::Dark), []);
        assert_eq!(sent(ThemeMode::System), [SystemTheme::Light, SystemTheme::SystemDefault]);
        assert_eq!(sent(ThemeMode::Light), [SystemTheme::Light]);
    }

    #[test]
    fn application_frames_follow_system_appearance_and_preserve_manual_palettes() {
        // Mixer rendering tests also change the process-wide custom-painted palette.
        let _palette = lock_test_palette();
        fn frame(app: &mut SoundApp, ctx: &egui::Context, system_theme: Option<egui::Theme>, light: bool) {
            let mode = app.ui.theme;
            let colors = |app: &SoundApp| {
                app.engine
                    .session()
                    .tracks
                    .iter()
                    .map(|track| {
                        (track.color, track.playlists.iter().flat_map(|playlist| &playlist.clips).map(|clip| clip.color).collect::<Vec<_>>())
                    })
                    .collect::<Vec<_>>()
            };
            let before = colors(app);
            let mut output = ctx.run_ui(egui::RawInput { system_theme, ..Default::default() }, |ui| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                let tokens = if light { Tokens::LIGHT } else { Tokens::DARK };
                assert_eq!(is_light(), light, "custom palette for {mode:?} with {system_theme:?}");
                assert_eq!(Tokens::current().panel_bg, tokens.panel_bg);
                for theme in [egui::Theme::Light, egui::Theme::Dark] {
                    let style = ctx.style_of(theme);
                    assert_eq!(style.visuals.dark_mode, !light);
                    assert_eq!(style.visuals.panel_fill, tokens.panel_bg);
                    assert_eq!(style.visuals.widgets.inactive.bg_fill, tokens.button);
                    assert_eq!(style.visuals.widgets.inactive.fg_stroke.color, tokens.text);
                    assert_eq!(style.spacing.button_padding, egui::vec2(6.0, 2.0));
                }
                app.ui(ui);
                assert_eq!(ui.visuals().panel_fill, tokens.panel_bg);
                assert_eq!(ui.visuals().widgets.inactive.bg_fill, tokens.button);
            });
            output.textures_delta.clear();
            assert_eq!(app.ui.theme, mode);
            assert_eq!(serde_json::to_value(&app.ui).unwrap()["theme"], mode.id());
            assert_eq!(colors(app), before, "appearance must preserve track and clip colors");
        }

        let appearances = [Some(egui::Theme::Light), Some(egui::Theme::Dark), Some(egui::Theme::Light), None];
        for initial in [Some(egui::Theme::Light), Some(egui::Theme::Dark), None] {
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            app.ui = serde_json::from_value(json!({"theme": "system"})).unwrap();
            frame(&mut app, &ctx, initial, initial == Some(egui::Theme::Light));
        }

        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut engine = soundcraft_engine::demo::demo_engine();
        let track = engine.session_mut().tracks.first_mut().unwrap();
        track.color = [19, 83, 147];
        track.playlists.iter_mut().flat_map(|playlist| &mut playlist.clips).next().unwrap().color = Some([211, 57, 99]);
        let mut app = SoundApp::new(engine, None, Services::default());
        for mode in [ThemeMode::System, ThemeMode::Light, ThemeMode::Dark] {
            app.run("ui.theme", json!({"mode": mode.id()})).unwrap();
            for appearance in appearances {
                let light = mode == ThemeMode::Light || (mode == ThemeMode::System && appearance == Some(egui::Theme::Light));
                frame(&mut app, &ctx, appearance, light);
            }
            if mode != ThemeMode::System {
                let latest = if mode == ThemeMode::Light { egui::Theme::Dark } else { egui::Theme::Light };
                frame(&mut app, &ctx, Some(latest), mode == ThemeMode::Light);
                app.run("ui.theme", json!({"mode": "system"})).unwrap();
                // Resolve the current context immediately, without another OS appearance event.
                app.logic(&ctx);
                assert_eq!(is_light(), latest == egui::Theme::Light);
                assert_eq!(ctx.global_style().visuals.dark_mode, latest != egui::Theme::Light);
                frame(&mut app, &ctx, Some(latest), latest == egui::Theme::Light);
            }
        }
    }

    #[test]
    fn the_fretboard_reads_against_the_panel_and_its_markers_against_the_wood() {
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            assert!(contrast(t.fretboard, t.panel_bg) >= 3.0, "{name}: the neck against the panel");
            for (part, c) in [("strings", t.fret_string), ("inlays", t.fret_inlay)] {
                assert!(contrast(c, t.fretboard) >= 3.0, "{name}: {part} against the wood");
            }
            // Markers are ringed in the note colour and the string colour: one of them stands out on the wood.
            assert!(contrast(t.fret_note, t.fretboard).max(contrast(t.fret_string, t.fretboard)) >= 3.0, "{name}: marker rings");
            assert!(contrast(t.fret_note_text, t.fret_note) >= 4.5, "{name}: a written note's name");
            assert!(contrast(t.fret_cursor_text, t.fret_cursor) >= 4.5, "{name}: the cursor's note name");
        }
    }

    #[test]
    fn the_equalizers_band_colours_read_on_the_graph_and_the_panels() {
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            for (n, c) in t.eq_bands.into_iter().enumerate() {
                assert!(contrast(c, t.slot_bg) >= 3.0, "{name}: band {} on the graph", n + 1);
                assert!(contrast(c, t.panel_bg2) >= 3.0, "{name}: band {} on its panel", n + 1);
                assert!(contrast(t.text_on(c), c) >= 4.5, "{name}: band {}'s name on its colour", n + 1);
            }
        }
    }

    /// WCAG relative luminance.
    fn lum(c: Color32) -> f64 {
        let lin = |v: u8| {
            let v = f64::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    }

    /// WCAG contrast ratio.
    fn contrast(a: Color32, b: Color32) -> f64 {
        let (a, b) = (lum(a), lum(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn midi_scale_rows_are_marked_by_more_than_their_tint() {
        let ratio = contrast_ratio;
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let m = t.midi;
            assert_ne!(m.row_in_scale, m.row_out_scale, "{name}");
            // The in-scale strip and the root line are drawn on in-scale rows.
            let mark = ratio(m.scale_mark, m.row_in_scale);
            assert!(mark >= 3.0, "{name}: scale mark against in-scale rows {mark:.2} is below 3:1");
            let label = ratio(m.key_label_on_black, m.key_black);
            assert!(label >= 4.5, "{name}: a root's name on a black key {label:.2} is below 4.5:1");
        }
    }

    #[test]
    fn the_midi_roll_is_readable_in_both_themes() {
        let ratio = contrast_ratio;
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            let m = t.midi;
            let label = ratio(m.key_label, m.key_white);
            assert!(label >= 4.5, "{name}: note names on the keys {label:.2} is below 4.5:1");
            for (row, bg) in [("white", m.row_white), ("black", m.row_black)] {
                let selected = ratio(m.note_selected, bg);
                assert!(selected >= 3.0, "{name}: a selected note on a {row}-key row {selected:.2} is below 3:1");
            }
        }
    }

    #[test]
    fn cleanq_control_edges_stand_out_in_both_palettes() {
        for (name, c) in [("dark", CleanQColours::DARK), ("light", CleanQColours::LIGHT)] {
            for (what, ground) in [("field", c.field), ("card", c.card), ("panel", c.panel), ("ground", c.ground)] {
                for (edge, colour) in [("edge", c.border), ("hovered edge", c.border_hover)] {
                    let ratio = contrast(colour, ground);
                    assert!(ratio >= 3.0, "{name}: a control's {edge} on the {what} is {ratio:.2}:1, below 3:1");
                }
            }
        }
    }

    #[test]
    fn cleanq_text_on_its_graph_reads_in_both_palettes() {
        for (name, c) in [("dark", CleanQColours::DARK), ("light", CleanQColours::LIGHT)] {
            for (i, ground) in c.graph.into_iter().enumerate() {
                for (what, ink) in [("scale label", c.text_faint), ("warning", c.warn)] {
                    let ratio = contrast(ink, ground);
                    assert!(ratio >= 4.5, "{name}: a {what} on graph stop {i} is {ratio:.2}:1, below 4.5:1");
                }
            }
            let lit = contrast(c.on_accent, c.warn);
            assert!(lit >= 4.5, "{name}: a lit warning button's label is {lit:.2}:1");
        }
    }

    #[test]
    fn each_edit_mode_has_its_own_readable_active_colour() {
        let modes = [EditMode::Shuffle, EditMode::Spot, EditMode::Slip, EditMode::Grid, EditMode::GridRelative];
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            for (i, a) in modes.into_iter().enumerate() {
                let fill = t.edit_mode_on(a);
                assert_ne!(fill, t.mode_off, "{name}: {a:?} active must differ from inactive");
                // Small bold label: WCAG AA wants 4.5:1, at rest and at both ends of the pressed gradient.
                let pressed = crate::widgets::PRESSED_SHADE.map(|k| crate::widgets::shade(fill, k));
                for (state, face) in [("active", fill), ("pressed top", pressed[0]), ("pressed bottom", pressed[1])] {
                    let ratio = contrast(face, t.mode_on_text);
                    assert!(ratio >= 4.5, "{name}: {a:?} {state} label contrast {ratio:.2} is below 4.5");
                }
                for b in &modes[i + 1..] {
                    assert_ne!(fill, t.edit_mode_on(*b), "{name}: {a:?} and {b:?} share an active colour");
                }
            }
        }
    }

    /// A selected item's text reads on the accent fill in both themes, and in Light it is the light text, not the dark.
    #[test]
    fn selected_item_text_reads_on_the_accent() {
        for t in [Tokens::DARK, Tokens::LIGHT] {
            let ratio = contrast_ratio(t.on_selection, t.accent);
            assert!(ratio >= 4.5, "selected text on the accent: {ratio:.2}");
        }
        let light = |c: Color32| u32::from(c.r()) + u32::from(c.g()) + u32::from(c.b());
        assert!(light(Tokens::LIGHT.on_selection) > light(Tokens::LIGHT.accent), "Light puts light text on the accent, not dark");
    }

    /// The shapes `add` paints with `light`'s visuals, once focus has settled.
    fn painted(light: bool, mut add: impl FnMut(&mut egui::Ui)) -> Vec<egui::Shape> {
        let ctx = egui::Context::default();
        apply(&ctx, light);
        let mut shapes = Vec::new();
        for _ in 0..3 {
            let mut out = ctx.run_ui(egui::RawInput::default(), &mut add);
            out.textures_delta.clear();
            shapes = out.shapes.into_iter().map(|s| s.shape).collect();
        }
        shapes
    }

    /// egui's own selected rows (tabs, page lists, menus of choices) in every window.
    #[test]
    fn a_selected_rows_text_reads_on_its_fill() {
        let _palette = lock_test_palette();
        for light in [false, true] {
            let shapes = painted(light, |ui| {
                let _ = ui.selectable_label(true, "Selected");
            });
            let text =
                shapes.iter().find_map(|s| if let egui::Shape::Text(t) = s { Some(t.override_text_color.unwrap_or(t.fallback_color)) } else { None });
            let ratio = contrast_ratio(text.expect("the row's text"), Tokens::current().accent);
            assert!(ratio >= 4.5, "light {light}: {ratio:.2}");
        }
        apply(&egui::Context::default(), false);
    }

    /// The button that carries out a dialog: its label on the accent.
    #[test]
    fn a_dialogs_ok_reads_on_its_fill() {
        let _palette = lock_test_palette();
        for light in [false, true] {
            let shapes = painted(light, |ui| {
                ui.add(crate::widgets::primary_button("OK"));
            });
            let text =
                shapes.iter().find_map(|s| if let egui::Shape::Text(t) = s { t.galley.job.sections.first().map(|s| s.format.color) } else { None });
            let ratio = contrast_ratio(text.expect("the button's text"), Tokens::current().accent);
            assert!(ratio >= 4.5, "light {light}: {ratio:.2}");
        }
        apply(&egui::Context::default(), false);
    }

    /// Text and the faces SoundCraft paints under it, in both palettes. A face with light from above is measured at
    /// its middle, where the text sits.
    #[test]
    fn small_text_reads_on_the_faces_it_is_painted_on() {
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            for empty in [t.rack().slot, t.rack().panel_slot] {
                assert!(contrast_ratio(t.rack().mark, empty) >= 3.0, "{name}: the mark on an empty Mix slot, {empty:?}");
            }
            let slot = t.slot_face[0].lerp_to_gamma(t.slot_face[1], 0.5);
            let track_marker = composite(crate::edit_window::marker_band(rgb(crate::edit_window::DEFAULT_MARKER_COLOR)), t.marker_ruler);
            let mut pairs = vec![
                ("dimmed text on a panel", t.text_dim, t.panel_bg2),
                ("dimmed text on a selected strip", t.text_dim, t.strip_selected),
                ("a fader's scale on a Mix strip", t.rack().fader.text, t.rack().body),
                ("a Mix strip's name", t.rack().text, t.rack().ground),
                ("a Mix section's caption on its panel", t.rack().caption, t.rack().panel),
                ("a Mix section's caption on the strip", t.rack().caption, t.rack().ground),
                ("dimmed text on a selector", t.text_dim, slot),
                ("an active counter key", t.mode_on_text, t.mode_on),
                ("an idle counter key", t.mode_off_text, t.counter_off),
                ("the name on an automation lane", t.text, t.playlist_bg),
                ("a prompt where a waveform goes", t.text_dim, t.waveform_ground),
                ("a track's name", t.name_bar_text, t.name_bar),
                ("a selected track's name", t.name_sel_text, t.name_field_sel),
                ("a selected inactive track's name", t.name_sel_inactive(), t.name_field_sel),
                ("a folder's or an alternate playlist's name", t.text, t.track_head),
                ("a comment", t.text, t.comment_bg),
                ("a track column's title", t.column_title_text, t.column_title_bg),
                ("an empty send's letter", t.column_text, t.column_slot),
                ("a track's readout", t.readouts.text, t.readouts.ground),
                ("a track's readout under the pointer", t.readouts.text, t.readouts.hover),
                ("the tempo ruler", t.text, t.tempo_ruler),
                ("the label on a clip whose file is missing", t.missing_text, t.missing),
                ("the Renderer window's text", t.surround.text, t.surround.room),
                ("an object's name in the Renderer window", t.surround.object_text, t.surround.room),
                ("the Video Universe window's message", t.video.status, t.video.strip),
                ("a message in the Video window", t.video.message, Color32::BLACK),
                ("the tempo graph", t.rulers.tempo_graph_text, t.rulers.tempo_graph),
                ("the meter ruler", t.text, t.meter_ruler),
                ("a ruler's name", t.ruler_text, t.panel_bg),
                ("a ruler's numbers", t.ruler_text, t.ruler_bg),
                ("the main ruler's name and numbers", t.main_ruler().1, t.main_ruler().0),
                ("a track marker's name on its band", t.marker_text, track_marker),
            ];
            for mode in [t.auto_read, t.auto_write, t.auto_touch, t.auto_latch] {
                pairs.extend([("an automation mode in Edit", mode, slot), ("an automation mode in Mix", mode, t.button)]);
            }
            for mode in [t.auto_read, t.auto_write_hover, t.auto_touch_hover, t.auto_latch_hover] {
                pairs.push(("an automation mode under the pointer", mode, t.button_hi));
            }
            for lit in [t.solo, t.mute, t.input, t.accent] {
                pairs.push(("a lit key", t.text_on(lit), lit));
            }
            pairs.extend([("a value on a counter", t.counter_text, t.counter_bg), ("a value on a grey panel", t.group_text, t.toolbar_group)]);
            let keys = t.panel_keys;
            pairs.extend([keys.off, keys.on, keys.solo, keys.mute, keys.freeze].map(|[fill, ink]| ("a small key in a counter panel", ink, fill)));
            for (what, ink, fill) in pairs {
                let ratio = contrast_ratio(ink, fill);
                assert!(ratio >= 4.5, "{name}, {what}: {ink:?} on {fill:?} is {ratio:.2}");
            }
        }
    }

    #[test]
    fn text_on_a_custom_accent_reads() {
        for (mode, own) in [(Mode::Dark, Tokens::DARK), (Mode::Light, Tokens::LIGHT)] {
            assert_eq!(resolve_palette(&builtin_theme(), mode).0.on_selection, own.on_selection, "SoundCraft's own accent keeps its text");
            for accent in [[0, 0, 0], [255, 255, 255], [192, 64, 0], [250, 220, 60], [40, 20, 90], [119, 119, 119]].map(rgb) {
                let mut look = crate::look::CustomLook::default();
                look.set(mode, ColorToken::AccentIndicator, Some(accent));
                let t = resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0;
                let ratio = contrast_ratio(t.on_selection, t.accent);
                assert!(ratio >= 4.5, "{mode:?} {accent:?}: {ratio:.2} to 1");
            }
        }
    }

    /// An accent the picker made see-through: what shows is the accent over the panel.
    #[test]
    fn text_on_a_translucent_accent_reads() {
        for (mode, accent) in [(Mode::Light, "#3e74b440"), (Mode::Light, "#3e74b480"), (Mode::Light, "#fadc3c80"), (Mode::Dark, "#4084c480")] {
            let mut look = crate::look::CustomLook::default();
            look.set(mode, ColorToken::AccentIndicator, crate::look::parse_color(accent));
            let t = resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0;
            assert!(t.accent.a() < 255, "{mode:?} {accent}: the accent stays see-through");
            let ratio = contrast_ratio(t.on_selection, composite(t.accent, t.panel_bg));
            assert!(ratio >= 4.5, "{mode:?} {accent}: {ratio:.2} to 1");
        }
    }

    /// A lit "a-z" or "PRE" key takes the accent. With a see-through one, its letters read on what shows there, also in
    /// the Edit toolbar, whose colour can be far from the panels'.
    #[test]
    fn a_lit_keys_letters_read_on_a_translucent_accent() {
        let _palette = lock_test_palette();
        for (light, mode) in [(false, Mode::Dark), (true, Mode::Light)] {
            for accent in ["#3e74b440", "#3e74b480", "#fadc3c80", "#000000a0", "#ffffff60"] {
                for panel in [None, Some("#101010"), Some("#f0f0f0")] {
                    let mut look = crate::look::CustomLook::default();
                    look.set(mode, ColorToken::AccentIndicator, crate::look::parse_color(accent));
                    look.set(mode, ColorToken::SurfacePanel, panel.and_then(crate::look::parse_color));
                    set_custom_look(&look);
                    let shapes = painted(light, |ui| {
                        crate::widgets::text_toggle(ui, egui::vec2(24.0, 16.0), "a-z", true, Tokens::current().accent, "Focus");
                    });
                    let t = Tokens::current();
                    set_custom_look(&crate::look::CustomLook::default());
                    let ink = shapes.iter().find_map(|s| if let egui::Shape::Text(s) = s { Some(s.fallback_color) } else { None });
                    let face = shapes.iter().find_map(|s| if let egui::Shape::Rect(s) = s { Some(s.fill) } else { None });
                    for ground in [t.panel_bg, t.toolbar_bg] {
                        let fill = composite(face.expect("the key's face"), ground);
                        let ratio = contrast_ratio(ink.expect("the key's letters"), fill);
                        let best = [t.text, t.text_dark, t.mode_on_text].map(|c| contrast_ratio(c, fill)).into_iter().fold(0.0, f32::max);
                        assert!(ratio >= best, "{mode:?} {accent} {panel:?}: {ratio:.2} to 1, and {best:.2} is possible");
                    }
                }
            }
        }
        apply(&egui::Context::default(), false);
    }

    /// Selected rows in a window show the accent over the window's fill, not the panel's. With the two far apart no ink
    /// reads on both, so the text takes the one that reads better on the worse of them.
    #[test]
    fn text_on_a_translucent_accent_reads_on_the_window_fill_too() {
        let mode = Mode::Light;
        let mut look = crate::look::CustomLook::default();
        look.set(mode, ColorToken::AccentIndicator, crate::look::parse_color("#b2b2b280"));
        look.set(mode, ColorToken::SurfacePanel, crate::look::parse_color("#000000"));
        look.set(mode, ColorToken::SurfaceRaised, crate::look::parse_color("#ffffff"));
        let t = resolve_palette(&crate::look::theme_with(builtin_theme(), &look), mode).0;
        assert_eq!((t.panel_bg, t.panel_bg2), (Color32::BLACK, Color32::WHITE), "the look's surfaces apply");
        let worst =
            |ink| [t.panel_bg, t.panel_bg2].map(|behind| contrast_ratio(ink, composite(t.accent, behind))).into_iter().fold(f32::INFINITY, f32::min);
        assert!(worst(t.on_selection) >= worst(Color32::BLACK).max(worst(Color32::WHITE)), "{:?}", t.on_selection);
        assert_eq!(t.on_selection, Color32::BLACK, "white reads on the panel but not in a window");
    }

    /// The text colour on the accent is close to the panels' own, so the focused field is not outlined in it.
    #[test]
    fn a_focused_text_fields_outline_stands_out() {
        let _palette = lock_test_palette();
        for light in [false, true] {
            let shapes = painted(light, |ui| ui.text_edit_singleline(&mut String::new()).request_focus());
            let t = Tokens::current();
            let edge = shapes.iter().find_map(|s| if let egui::Shape::Rect(r) = s { Some(r.stroke.color).filter(|c| c.a() > 0) } else { None });
            let edge = edge.expect("the field's outline");
            for behind in [t.panel_bg, t.panel_bg2, t.slot_bg] {
                assert!(contrast_ratio(edge, behind) >= 3.0, "light {light}: {edge:?} on {behind:?}");
            }
        }
        apply(&egui::Context::default(), false);
    }

    /// Tick boxes, radio buttons, text fields, sliders, number boxes and drop-down lists, in both looks.
    #[test]
    fn a_controls_edge_stands_out_from_the_panels() {
        type Add = fn(&mut egui::Ui);
        let controls: [(&str, Add); 8] = [
            ("tick box", |ui| {
                ui.checkbox(&mut false, "Hide");
            }),
            ("radio button", |ui| {
                crate::widgets::radio(ui, false, "Fill");
            }),
            ("text field", |ui| {
                ui.text_edit_singleline(&mut String::new());
            }),
            ("slider rail", |ui| {
                crate::widgets::add_slider(ui, egui::Slider::new(&mut 0.5, 0.0..=1.0).show_value(false));
            }),
            ("number box", |ui| {
                ui.add(crate::widgets::value_box(egui::DragValue::new(&mut 4)));
            }),
            ("number box in a window with a line of its own", |ui| {
                // As the MIDI track offsets window: the line is already there, and has the colour of the panel.
                ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1.0, Tokens::current().panel_bg);
                ui.add(crate::widgets::value_box(egui::DragValue::new(&mut 4)));
            }),
            ("drop-down list", |ui| {
                crate::widgets::value_box(egui::ComboBox::from_id_salt("list")).show_ui(ui, |_| {});
            }),
            ("open drop-down list", |ui| {
                let list = crate::widgets::value_box(egui::ComboBox::from_id_salt("list"));
                list.with_class(egui::ComboBox::CLASS_OPEN).show_ui(ui, |_| {});
            }),
        ];
        let _palette = lock_test_palette();
        for light in [false, true] {
            for (name, add) in controls {
                // The first visible shape is the box, the field or the rail: its line, or its fill when it has none.
                let edge = painted(light, add).iter().find_map(|s| {
                    let (stroke, fill) = match s {
                        egui::Shape::Rect(r) => (r.stroke, r.fill),
                        egui::Shape::Circle(c) => (c.stroke, c.fill),
                        _ => return None,
                    };
                    Some(if stroke.width > 0.0 { stroke.color } else { fill }).filter(|c| c.a() > 0)
                });
                let edge = edge.expect(name);
                let t = Tokens::current();
                for behind in [t.panel_bg, t.panel_bg2] {
                    let ratio = contrast_ratio(edge, behind);
                    assert!(ratio >= 3.0, "{name}, light {light}: {edge:?} on {behind:?} is {ratio:.2}");
                }
            }
        }
        apply(&egui::Context::default(), false);
    }

    /// The number box beside a slider is outlined by the slider's own style, not by the rail's fill. The rail is the
    /// first rectangle and the handle sits on it, so the box is the first one that begins past the rail's end.
    #[test]
    fn a_sliders_number_box_edge_stands_out_from_the_panels() {
        let _palette = lock_test_palette();
        for light in [false, true] {
            let shapes = painted(light, |ui| {
                crate::widgets::add_slider(ui, egui::Slider::new(&mut 0.5, 0.0..=1.0).show_value(true));
            });
            let mut rects = shapes.iter().filter_map(|s| if let egui::Shape::Rect(r) = s { Some(r) } else { None });
            let rail = rects.next().expect("the rail").rect;
            let number_box = rects.find(|r| r.rect.min.x >= rail.max.x).expect("the number box");
            // Its line, or its fill when it has none.
            let edge = if number_box.stroke.width > 0.0 { number_box.stroke.color } else { number_box.fill };
            let t = Tokens::current();
            for behind in [t.panel_bg, t.panel_bg2] {
                let ratio = contrast_ratio(edge, behind);
                assert!(ratio >= 3.0, "light {light}: {edge:?} on {behind:?} is {ratio:.2}");
            }
        }
        apply(&egui::Context::default(), false);
    }

    #[test]
    fn a_controls_edge_stands_out_with_custom_colours() {
        let grays = || (0..=255).step_by(15).map(Color32::from_gray);
        for (panel, text) in grays().flat_map(|panel| grays().map(move |text| (panel, text))) {
            let t = Tokens { panel_bg: panel, panel_bg2: panel, slot_bg: panel, text, ..Tokens::DARK };
            let edge = control_edge(&visuals(&t, false));
            assert!(contrast_ratio(edge, panel) >= 3.0, "{edge:?} on {panel:?} with {text:?} text");
        }
    }

    /// Mid-gray panels, on which the text still reads: a control's outline must not fade when the pointer comes to it,
    /// or while a text field is typed in.
    #[test]
    fn a_controls_edge_does_not_fade_in_use() {
        type Add = fn(&mut egui::Ui) -> egui::Response;
        let controls: [(&str, Add); 5] = [
            ("tick box", |ui| ui.checkbox(&mut false, "Hide")),
            ("text field", |ui| ui.text_edit_singleline(&mut String::new())),
            ("number box", |ui| ui.add(crate::widgets::value_box(egui::DragValue::new(&mut 4)))),
            ("drop-down list", |ui| crate::widgets::value_box(egui::ComboBox::from_id_salt("list")).show_ui(ui, |_| {}).response),
            ("text field with the keyboard", |ui| {
                let field = ui.text_edit_singleline(&mut String::new());
                field.request_focus();
                field
            }),
        ];
        let _palette = lock_test_palette();
        let mut faint = Vec::new();
        for (mode, gray) in [(Mode::Light, 140), (Mode::Dark, 90)] {
            let panel = Color32::from_gray(gray);
            let mut look = crate::look::CustomLook::default();
            look.set(mode, ColorToken::SurfacePanel, Some(panel));
            look.set(mode, ColorToken::SurfaceRaised, Some(panel));
            for (name, add) in controls {
                let ctx = egui::Context::default();
                set_custom_look(&look);
                apply(&ctx, mode == Mode::Light);
                set_custom_look(&crate::look::CustomLook::default());
                let (mut at, mut edge) = (None, None);
                for _ in 0..4 {
                    let events = at.map(egui::Event::PointerMoved).into_iter().collect();
                    let mut out = ctx
                        .run_ui(egui::RawInput { events, ..Default::default() }, |ui| at = Some(add(ui).rect.left_center() + egui::vec2(8.0, 0.0)));
                    out.textures_delta.clear();
                    edge = out
                        .shapes
                        .iter()
                        .find_map(|s| if let egui::Shape::Rect(r) = &s.shape { Some(r.stroke.color).filter(|c| c.a() > 0) } else { None });
                }
                let ratio = contrast_ratio(edge.expect(name), panel);
                if ratio < 3.0 {
                    faint.push(format!("{name}, {mode:?}: {ratio:.2}"));
                }
            }
        }
        apply(&egui::Context::default(), false);
        assert!(faint.is_empty(), "{faint:?}");
    }

    #[test]
    fn an_outline_in_use_stands_out_with_see_through_text() {
        for (panel, ink) in [(255, 255), (205, 0), (90, 255)] {
            let panel = Color32::from_gray(panel);
            for alpha in (0..=255).step_by(15) {
                let text = Color32::from_rgba_unmultiplied(ink, ink, ink, alpha);
                let t = Tokens { panel_bg: panel, panel_bg2: panel, slot_bg: panel, text, ..Tokens::DARK };
                let edge = composite(seen(&visuals(&t, false), egui::Stroke::new(1.0, panel)).color, panel);
                assert!(contrast_ratio(edge, panel) >= 3.0, "{edge:?} on {panel:?} with {text:?} text");
            }
        }
    }

    /// SoundCraft's own colours keep the colours of egui's outlines.
    #[test]
    fn the_built_in_looks_keep_eguis_outlines_in_use() {
        for (mode, own) in [(Mode::Dark, egui::Visuals::dark()), (Mode::Light, egui::Visuals::light())] {
            let v = builtin_visuals(mode);
            assert_eq!((v.widgets.hovered.bg_stroke, focus_edge(&v).color), (own.widgets.hovered.bg_stroke, own.selection.stroke.color), "{mode:?}");
        }
    }

    #[test]
    fn a_button_stands_out_from_a_picked_panel_and_in_a_window() {
        for (mode, panel) in [(Mode::Dark, "#262626"), (Mode::Dark, "#2d2d2e"), (Mode::Dark, "#322846"), (Mode::Light, "#ffffff")] {
            let color = crate::look::parse_color(panel).unwrap();
            for picks in [&[(ColorToken::SurfacePanel, color)][..], &[(ColorToken::SurfacePanel, color), (ColorToken::SurfaceRaised, color)]] {
                let (t, _) = picked(mode, picks);
                for (what, on) in [("panel", t.panel_bg), ("window", t.panel_bg2)] {
                    let ratio = contrast_ratio(t.button, on);
                    assert!(ratio >= 1.09, "{panel} in {mode:?}: a button in a {what} is {ratio:.2}");
                }
            }
        }
    }

    /// Panels, windows and fields each have a colour of their own to pick, so one can be light and another dark: then
    /// neither black nor white shows on all of them, but a gray in between does.
    #[test]
    fn a_controls_edge_stands_out_on_light_and_dark_panels_at_once() {
        let grays = || (0..=255).step_by(15).map(Color32::from_gray);
        let worst = |c: Color32, on: [Color32; 3]| on.into_iter().map(|bg| contrast_ratio(c, bg)).fold(f32::MAX, f32::min);
        let mut between = 0;
        for on in grays().flat_map(|a| grays().flat_map(move |b| [Color32::BLACK, Color32::from_gray(60), Color32::WHITE].map(|c| [a, b, c]))) {
            let [panel_bg, panel_bg2, slot_bg] = on;
            if !grays().any(|c| worst(c, on) >= 3.0) {
                continue;
            }
            between += usize::from(worst(Color32::BLACK, on).max(worst(Color32::WHITE, on)) < 3.0);
            let edge = control_edge(&visuals(&Tokens { panel_bg, panel_bg2, slot_bg, ..Tokens::DARK }, false));
            assert!(worst(edge, on) >= 3.0, "{edge:?} on {on:?}");
        }
        assert!(between > 0);
    }

    #[test]
    fn a_controls_edge_stands_out_with_see_through_text() {
        for (panel, ink) in [(255, 255), (255, 0), (205, 0), (0, 255), (44, 255)] {
            let panel = Color32::from_gray(panel);
            for alpha in (0..=255).step_by(15) {
                let text = Color32::from_rgba_unmultiplied(ink, ink, ink, alpha);
                let t = Tokens { panel_bg: panel, panel_bg2: panel, slot_bg: panel, text, ..Tokens::DARK };
                let edge = composite(control_edge(&visuals(&t, false)), panel);
                assert!(contrast_ratio(edge, panel) >= 3.0, "{edge:?} on {panel:?} with {text:?} text");
            }
        }
    }

    /// The focus outline Craft's controls get stands out from a custom Panel colour too light for the dark mode's
    /// outline or too dark for the light mode's.
    #[test]
    fn craft_focus_outline_stands_out_on_a_panel_of_the_other_brightness() {
        for (mode, panel) in [(Mode::Dark, "#6aa0d8"), (Mode::Dark, "#ffffff"), (Mode::Light, "#1e4a7a")] {
            let mut look = crate::look::CustomLook::default();
            let c = crate::look::parse_color(panel);
            look.set(mode, ColorToken::SurfacePanel, c);
            look.set(mode, ColorToken::SurfaceRaised, c);
            let active = Active::of(look);
            let t = &active.resolved[usize::from(mode == Mode::Light)];
            let appearance =
                Appearance { mode, contrast: Contrast::Standard, size: Size::Compact, text_size: TextSize::Small, reduced_motion: false };
            let [r, g, b, a] = craft_theme::resolve(&active.theme, appearance, None).tokens.color.get(ColorToken::LineFocus).0;
            let focus = Color32::from_rgba_unmultiplied(r, g, b, a);
            for (where_, bg) in [("panel", t.panel_bg), ("window", t.panel_bg2), ("well", t.slot_bg)] {
                let ratio = contrast_ratio(composite(focus, bg), bg);
                assert!(ratio >= 3.0, "focus outline {focus:?} on {where_} {bg:?} is {ratio:.2}:1 ({mode:?}, panel={panel})");
            }
        }
    }

    /// Craft's Picker, Number and Input controls paint a visible 3:1 outline at rest in both built-in palettes and
    /// with custom Panel colours (dark, light, mid-tone and tinted).
    #[test]
    fn craft_picker_and_number_outlines_stand_out_on_default_and_custom_panels() {
        fn stroke_in(shapes: &[egui::epaint::ClippedShape], rect: egui::Rect) -> Option<Color32> {
            fn find(shape: &egui::Shape, rect: egui::Rect) -> Option<Color32> {
                match shape {
                    egui::Shape::Vec(list) => list.iter().find_map(|s| find(s, rect)),
                    egui::Shape::Rect(r)
                        if r.stroke.width > 0.0
                            && r.stroke.color.a() > 0
                            && r.rect.intersects(rect)
                            && (r.rect.width() - rect.width()).abs() <= 4.0 =>
                    {
                        Some(r.stroke.color)
                    }
                    _ => None,
                }
            }
            shapes.iter().find_map(|c| find(&c.shape, rect))
        }
        let _palette = lock_test_palette();
        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let cases: &[(ThemeMode, Mode, Option<&str>)] = &[
            (ThemeMode::Dark, Mode::Dark, None),
            (ThemeMode::Light, Mode::Light, None),
            (ThemeMode::Dark, Mode::Dark, Some("#000000")),
            (ThemeMode::Dark, Mode::Dark, Some("#5a5a5a")),
            (ThemeMode::Dark, Mode::Dark, Some("#322846")),
            (ThemeMode::Light, Mode::Light, Some("#ffffff")),
            (ThemeMode::Light, Mode::Light, Some("#8c8c8c")),
        ];
        for &(theme_mode, mode, panel_hex) in cases {
            app.ui.theme = theme_mode;
            let mut look = crate::look::CustomLook::default();
            if let Some(hex) = panel_hex {
                let c = crate::look::parse_color(hex);
                look.set(mode, ColorToken::SurfacePanel, c);
                look.set(mode, ColorToken::SurfaceRaised, c);
            }
            app.ui.custom_look = look;
            let mut value = 120u32;
            let mut text = String::from("Song");
            let mut rects = [egui::Rect::NOTHING; 3];
            let mut shapes = Vec::new();
            for _ in 0..4 {
                app.before_input(&ctx, &egui::RawInput::default());
                let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                    app.logic(ui.ctx());
                    rects[0] = crate::controls::Picker::new("outline-picker").selected_text("48 kHz").show_ui(ui, |_| {}).response.rect;
                    rects[1] = ui.add(crate::controls::Number::new(&mut value).range(1..=999).label("Tempo")).rect;
                    rects[2] = ui.add(crate::controls::Input::new(&mut text)).rect;
                });
                out.textures_delta.clear();
                shapes = out.shapes;
            }
            let t = Tokens::current();
            for (name, rect) in [("Picker", rects[0]), ("Number", rects[1]), ("Input", rects[2])] {
                let edge = stroke_in(&shapes, rect).unwrap_or_else(|| panic!("{name} has no outline ({theme_mode:?}, panel={panel_hex:?})"));
                for (where_, bg) in [("panel", t.panel_bg), ("window", t.panel_bg2), ("well", t.slot_bg)] {
                    let ratio = contrast_ratio(composite(edge, bg), bg);
                    assert!(ratio >= 3.0, "{name} outline {edge:?} on {where_} {bg:?} is {ratio:.2}:1 ({theme_mode:?}, panel={panel_hex:?})");
                }
            }
        }
        set_custom_look(&crate::look::CustomLook::default());
        apply(&egui::Context::default(), false);
    }
}
