//! The session: the whole document.

use crate::clip::{bound, bound_sequence};
use crate::orion_time::{FrameRate, GridScale, GridValue, Range, SampleRate, Samples, TempoMap, TimeFormat};
use crate::{
    Bus, BusId, ChannelFormat, Clip, ClipId, Group, GroupId, MarkerId, MarkerKind, MemoryLocation, OutputPath, Route, Source, SourceId, SourcePool,
    TRACK_COLORS, Track, TrackId, TrackKind, VideoSource,
};

/// Native session file extension.
pub const SESSION_EXTENSION: &str = "orion";

/// The extensions of the sessions that open: the one they are saved with, and the one they had before.
pub const SESSION_EXTENSIONS: [&str; 2] = [SESSION_EXTENSION, "scraft"];

/// Whether `path` is named as a session is.
pub fn is_session_path(path: impl AsRef<std::path::Path>) -> bool {
    path.as_ref().extension().is_some_and(|x| SESSION_EXTENSIONS.iter().any(|known| x.eq_ignore_ascii_case(known)))
}

/// `EditState::values` key holding the feet+frames reading of sample 0, in frames.
pub const FEET_FRAMES_START: &str = "feet_frames.start";

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum SessionError {
    #[error("not a Orion-Studio session: {0}")]
    Format(String),
    #[error("session file version {0} is newer than this Orion-Studio supports")]
    Version(u32),
    #[error("{0}")]
    Invalid(String),
}

/// Session bit depth for recording/rendering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum BitDepthSetting {
    Int16,
    #[default]
    Int24,
    Float32,
}

/// Edit modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum EditMode {
    Shuffle,
    #[default]
    Slip,
    Spot,
    Grid,
    /// Relative grid: moves keep their offset from the grid.
    GridRelative,
}

impl EditMode {
    pub fn label(self) -> &'static str {
        match self {
            EditMode::Shuffle => "SHUFFLE",
            EditMode::Slip => "SLIP",
            EditMode::Spot => "SPOT",
            EditMode::Grid => "GRID",
            EditMode::GridRelative => "REL GRID",
        }
    }
    pub fn from_id(s: &str) -> Option<EditMode> {
        match s.to_ascii_lowercase().as_str() {
            "shuffle" => Some(EditMode::Shuffle),
            "slip" => Some(EditMode::Slip),
            "spot" => Some(EditMode::Spot),
            "grid" | "absolute_grid" => Some(EditMode::Grid),
            "relative_grid" | "rel_grid" | "grid_relative" => Some(EditMode::GridRelative),
            _ => None,
        }
    }
    pub fn is_grid(self) -> bool {
        matches!(self, EditMode::Grid | EditMode::GridRelative)
    }
}

/// Edit tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, serde::Serialize, serde::Deserialize)]
pub enum Tool {
    Zoom,
    Trim,
    #[default]
    Selector,
    Grabber,
    Scrubber,
    Pencil,
    Smart,
}

impl Tool {
    pub const ALL: [Tool; 7] = [Tool::Zoom, Tool::Trim, Tool::Selector, Tool::Grabber, Tool::Scrubber, Tool::Pencil, Tool::Smart];
    pub fn id(self) -> &'static str {
        match self {
            Tool::Zoom => "zoom",
            Tool::Trim => "trim",
            Tool::Selector => "selector",
            Tool::Grabber => "grabber",
            Tool::Scrubber => "scrubber",
            Tool::Pencil => "pencil",
            Tool::Smart => "smart",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Tool::Zoom => "Zoomer",
            Tool::Trim => "Trim",
            Tool::Selector => "Selector",
            Tool::Grabber => "Grabber",
            Tool::Scrubber => "Scrubber",
            Tool::Pencil => "Pencil",
            Tool::Smart => "Smart Tool",
        }
    }
    pub fn from_id(s: &str) -> Option<Tool> {
        Tool::ALL.into_iter().find(|t| t.id() == s.to_ascii_lowercase())
    }
    /// F-key shortcut (F5..F10) like the incumbent.
    pub fn fkey(self) -> Option<&'static str> {
        match self {
            Tool::Zoom => Some("F5"),
            Tool::Trim => Some("F6"),
            Tool::Selector => Some("F7"),
            Tool::Grabber => Some("F8"),
            Tool::Scrubber => Some("F9"),
            Tool::Pencil => Some("F10"),
            Tool::Smart => None,
        }
    }
}

/// Track view lanes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum TrackView {
    Waveform,
    Blocks,
    Volume,
    Pan,
    Mute,
}

/// Horizontal zoom + scroll.
#[derive(Debug, Clone, Copy, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZoomState {
    /// Samples per pixel (point).
    pub samples_per_px: f64,
    /// Left edge of the visible timeline.
    pub scroll: Samples,
    /// Waveform vertical zoom factor.
    pub waveform_zoom: f32,
    /// Zoom preset memories 1..5.
    pub presets: [f64; 5],
}

impl Default for ZoomState {
    /// Starts with a practical overview zoom and five reusable preset levels.
    fn default() -> Self {
        ZoomState { samples_per_px: 1024.0, scroll: 0, waveform_zoom: 1.0, presets: [64.0, 256.0, 1024.0, 4096.0, 16384.0] }
    }
}

/// The view Zoom Toggle goes back to.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ZoomToggle {
    pub samples_per_px: f64,
    pub scroll: Samples,
    pub heights: Vec<(TrackId, crate::TrackHeight)>,
}

/// Edit-window state saved with the session (selection, tools, modes, view settings).
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct EditState {
    pub tool: Tool,
    pub edit_mode: EditMode,
    /// The edit selection (a point = insertion position).
    pub selection: Range,
    /// Tracks in the edit selection.
    pub selected_tracks: Vec<TrackId>,
    /// Clips explicitly selected (Grabber selection).
    #[serde(default)]
    pub selected_clips: Vec<ClipId>,
    /// Audio files selected in the Clip List.
    #[serde(default)]
    pub selected_sources: Vec<SourceId>,
    /// Playhead position when stopped.
    pub playhead: Samples,
    pub grid: GridValue,
    pub nudge: GridValue,
    /// Grid/Nudge time scales follow the main counter when enabled.
    #[serde(default)]
    pub grid_follow_main: bool,
    #[serde(default)]
    pub nudge_follow_main: bool,
    /// Grid lines and snapping use visible clip boundaries and memory locations while the numeric
    /// Grid value is retained for when this mode is left.
    #[serde(default)]
    pub grid_clips_markers: bool,
    #[serde(default = "yes")]
    pub grid_lines: bool,
    pub main_counter: TimeFormat,
    pub sub_counter: Option<TimeFormat>,
    pub zoom: ZoomState,
    /// Set while Zoom Toggle is on.
    pub zoom_toggle: Option<ZoomToggle>,
    /// Visible rulers.
    pub rulers: Vec<String>,
    pub link_timeline_edit: bool,
    pub link_track_edit: bool,
    pub insertion_follows_playback: bool,
    pub loop_playback: bool,
    pub pre_post_roll: bool,
    pub pre_roll: Samples,
    pub post_roll: Samples,
    pub tab_to_transient: bool,
    pub automation_follows_edit: bool,
    pub markers_follow_edit: bool,
    pub layered_editing: bool,
    pub mirrored_midi: bool,
    pub click: bool,
    pub countoff: bool,
    pub countoff_bars: u32,
    pub midi_merge: bool,
    pub record_mode: String,
    pub loop_record: bool,
    pub quickpunch: bool,
    pub scrolling: String,
    pub solo_mode: String,
    pub pre_fader_metering: bool,
    pub delay_compensation: bool,
    pub keyboard_focus: String,
    /// Timeline selection when it is unlinked from the edit selection.
    pub timeline_selection: Range,
    /// Generic on/off view and option flags keyed by id (e.g. `view.clip.name`, `waveform.rectified`,
    /// `options.midi_thru`). Saved with the session so every view setting persists.
    #[serde(default)]
    pub flags: std::collections::BTreeSet<String>,
    /// Numeric settings keyed by id (e.g. `click.volume_db`, `engine.buffer_size`).
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, f64>,
}

impl EditState {
    pub fn flag(&self, id: &str) -> bool {
        self.flags.contains(id)
    }
    pub fn set_flag(&mut self, id: &str, on: bool) {
        if on {
            self.flags.insert(id.to_string());
        } else {
            self.flags.remove(id);
        }
    }
    pub fn value(&self, id: &str, default: f64) -> f64 {
        self.values.get(id).copied().filter(|v| v.is_finite()).unwrap_or(default)
    }
}

fn yes() -> bool {
    true
}

impl Default for EditState {
    /// Starts the Edit window in Slip mode with independent Grid and Nudge scales.
    fn default() -> Self {
        EditState {
            tool: Tool::Smart,
            edit_mode: EditMode::Slip,
            selection: Range::default(),
            selected_tracks: Vec::new(),
            selected_clips: Vec::new(),
            selected_sources: Vec::new(),
            playhead: 0,
            grid: GridValue::default(),
            nudge: GridValue::Seconds(1.0),
            grid_follow_main: false,
            nudge_follow_main: false,
            grid_clips_markers: false,
            grid_lines: true,
            main_counter: TimeFormat::MinSecs,
            sub_counter: Some(TimeFormat::Samples),
            zoom: ZoomState::default(),
            zoom_toggle: None,
            rulers: vec!["bars_beats".into(), "min_secs".into(), "tempo".into(), "meter".into(), "markers".into()],
            link_timeline_edit: true,
            link_track_edit: false,
            insertion_follows_playback: false,
            loop_playback: false,
            pre_post_roll: false,
            pre_roll: 96_000,
            post_roll: 96_000,
            tab_to_transient: false,
            automation_follows_edit: true,
            markers_follow_edit: false,
            layered_editing: false,
            mirrored_midi: false,
            click: false,
            countoff: false,
            countoff_bars: 2,
            midi_merge: false,
            record_mode: "normal".into(),
            loop_record: false,
            quickpunch: false,
            scrolling: "page".into(),
            solo_mode: "sip".into(),
            pre_fader_metering: false,
            delay_compensation: true,
            keyboard_focus: "commands".into(),
            timeline_selection: Range::default(),
            flags: ["view.clip.name", "view.clip.gain_line", "waveform.peak", "view.clip.overlap_shadows", "view.marker.ruler_lines"]
                .iter()
                .map(ToString::to_string)
                .collect(),
            values: std::collections::BTreeMap::new(),
        }
    }
}

/// Clip List › Auto Rename: the names that editing gives the clips it separates from a clip.
/// Each new clip is named `name`, then `zeros` zeros, then `number`, then `suffix`, and `number`
/// counts up by one for the next clip.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct AutoName {
    pub name: String,
    /// The number the next new clip gets.
    pub number: u64,
    pub zeros: usize,
    pub suffix: String,
    /// Tells this scheme from another one under the same key after an undo or in another session,
    /// for pastes from the clipboard. 0 matches no scheme.
    #[serde(default)]
    pub id: u64,
}

impl AutoName {
    /// The largest starting number.
    pub const MAX_NUMBER: u64 = 999_999_999;
    /// The most zeros before the number.
    pub const MAX_ZEROS: usize = 9;

    /// Room for `name` and `suffix` together: 29 characters stay free for 9 zeros and the 20
    /// digits of a u64, so a clip name never loses its number to [`MAX_NAME_CHARS`].
    pub const MAX_TEXT_CHARS: usize = MAX_NAME_CHARS - 29;

    /// Repair a scheme read from a file: names that can be drawn and at most [`Self::MAX_ZEROS`] zeros.
    pub fn sanitize(&mut self) {
        truncate_chars(&mut self.name, Self::MAX_TEXT_CHARS);
        truncate_chars(&mut self.suffix, Self::MAX_TEXT_CHARS - self.name.chars().count());
        self.zeros = self.zeros.min(Self::MAX_ZEROS);
    }
}

/// The document.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Session {
    pub format_version: u32,
    pub name: String,
    #[serde(deserialize_with = "sample_rate_or_default")]
    pub sample_rate: SampleRate,
    pub bit_depth: BitDepthSetting,
    pub frame_rate: FrameRate,
    /// Timecode of sample 0 (session start), as a sample count.
    pub timecode_start: Samples,
    pub tempo: TempoMap,
    #[serde(default)]
    pub key_signatures: Vec<(Samples, String)>,
    pub tracks: Vec<Track>,
    pub sources: Vec<Source>,
    /// Movies referenced by Video track clips.
    #[serde(default)]
    pub videos: Vec<VideoSource>,
    pub busses: Vec<Bus>,
    pub outputs: Vec<OutputPath>,
    pub markers: Vec<MemoryLocation>,
    pub groups: Vec<Group>,
    /// Clip List › Auto Rename schemes, keyed by the ids in [`Clip::auto_name`]. The clips separated
    /// from one clip share its scheme, so they count up one number sequence.
    #[serde(default)]
    pub auto_names: std::collections::BTreeMap<u64, crate::AutoName>,
    pub edit: EditState,
    pub next_id: u64,
    #[serde(default)]
    pub comments: String,
    /// Original MIDI performances keyed by clip id (Event › MIDI Operations › Restore/Flatten
    /// Performance). Independent of undo so a restore survives later edits.
    #[serde(default)]
    pub midi_originals: std::collections::BTreeMap<u64, crate::orion_midi::Sequence>,
    /// The recorded silence that `edit.room_tone_fill` fills gaps with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room_tone: Option<crate::RoomTone>,
    #[serde(skip)]
    pub pool: SourcePool,
    /// The folder relative source paths point into: where the session was opened or last saved.
    #[serde(skip)]
    pub folder: Option<std::path::PathBuf>,
}

/// Older Orion-Studio builds repaired an in-range but invalid sample rate after reading a session.
/// `craft-time` validates `SampleRate` during serde, so keep that file compatibility at this
/// domain boundary while retaining strict serde validation for direct `SampleRate` use.
fn sample_rate_or_default<'de, D>(deserializer: D) -> Result<SampleRate, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let hz = <u32 as serde::Deserialize>::deserialize(deserializer)?;
    Ok(SampleRate::new(hz).unwrap_or_default())
}

impl Default for Session {
    fn default() -> Self {
        Session::new("Untitled", SampleRate::HZ_48000)
    }
}

impl Session {
    /// Highest session version this build reads. Newer files get `SessionError::Version`,
    /// not a parse error.
    pub const FORMAT_VERSION: u32 = 3;

    /// The version a session declares when nothing in it needs a newer reader.
    const BASE_FORMAT_VERSION: u32 = 1;

    /// `Route::Instrument` (an instrument's auxiliary output bus) is unreadable to v1.
    const INSTRUMENT_ROUTE_VERSION: u32 = 2;

    /// A source in `FileFormat::Mxf` is unreadable to v1 and v2.
    const MXF_SOURCE_VERSION: u32 = 3;

    /// A source linked in place (`SourceReference::external`). v1 and v2 readers ignore the
    /// field and would drop it on save, so the file would reopen as managed media the host may
    /// rewrite or move.
    const EXTERNAL_SOURCE_VERSION: u32 = 3;

    pub fn new(name: impl Into<String>, sample_rate: SampleRate) -> Self {
        let mut s = Session {
            format_version: Self::BASE_FORMAT_VERSION,
            name: name.into(),
            sample_rate,
            bit_depth: BitDepthSetting::Int24,
            frame_rate: FrameRate::Fps30,
            timecode_start: 0,
            tempo: TempoMap::default(),
            key_signatures: Vec::new(),
            tracks: Vec::new(),
            sources: Vec::new(),
            videos: Vec::new(),
            busses: Vec::new(),
            outputs: vec![OutputPath { name: "Out 1-2".into(), first_channel: 0, format: ChannelFormat::Stereo }],
            markers: Vec::new(),
            groups: Vec::new(),
            auto_names: std::collections::BTreeMap::new(),
            edit: EditState::default(),
            next_id: 1,
            comments: String::new(),
            midi_originals: std::collections::BTreeMap::new(),
            room_tone: None,
            pool: SourcePool::default(),
            folder: None,
        };
        s.edit.pre_roll = sample_rate.samples(2.0);
        s.edit.post_roll = sample_rate.samples(2.0);
        s
    }

    /// Allocate a fresh id.
    pub fn alloc(&mut self) -> u64 {
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }

    // ---- lookups -------------------------------------------------------------------------

    pub fn track(&self, id: TrackId) -> Option<&Track> {
        self.tracks.iter().find(|t| t.id == id)
    }
    pub fn track_mut(&mut self, id: TrackId) -> Option<&mut Track> {
        self.tracks.iter_mut().find(|t| t.id == id)
    }
    pub fn track_index(&self, id: TrackId) -> Option<usize> {
        self.tracks.iter().position(|t| t.id == id)
    }
    pub fn track_by_name(&self, name: &str) -> Option<&Track> {
        self.tracks.iter().find(|t| t.name == name).or_else(|| self.tracks.iter().find(|t| t.name.eq_ignore_ascii_case(name)))
    }
    pub fn master(&self) -> Option<&Track> {
        self.tracks.iter().find(|t| t.kind == TrackKind::Master)
    }
    pub fn source(&self, id: SourceId) -> Option<&Source> {
        self.sources.iter().find(|s| s.id == id)
    }
    pub fn video(&self, id: SourceId) -> Option<&VideoSource> {
        self.videos.iter().find(|v| v.id == id)
    }
    pub fn bus(&self, id: BusId) -> Option<&Bus> {
        self.busses.iter().find(|b| b.id == id)
    }
    pub fn bus_by_name(&self, name: &str) -> Option<&Bus> {
        self.busses.iter().find(|b| b.name.eq_ignore_ascii_case(name))
    }
    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|g| g.id == id)
    }
    pub fn marker(&self, id: MarkerId) -> Option<&MemoryLocation> {
        self.markers.iter().find(|m| m.id == id)
    }

    /// Find a clip anywhere (active playlists).
    pub fn find_clip(&self, id: ClipId) -> Option<(TrackId, &Clip)> {
        self.tracks.iter().find_map(|t| t.clips().iter().find(|c| c.id == id).map(|c| (t.id, c)))
    }

    pub fn find_clip_mut(&mut self, id: ClipId) -> Option<&mut Clip> {
        self.tracks.iter_mut().find_map(|t| t.playlist_mut().and_then(|p| p.clip_mut(id)))
    }

    /// Clips on every playlist, alternates included.
    pub fn all_clips(&self) -> impl Iterator<Item = &Clip> {
        self.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| &p.clips))
    }

    pub fn clips_using(&self, src: SourceId) -> impl Iterator<Item = &Clip> {
        self.all_clips().filter(move |c| c.source() == Some(src))
    }

    /// End of the last clip on any track (session length).
    pub fn content_end(&self) -> Samples {
        self.tracks.iter().filter_map(|t| t.playlist().map(|p| p.end())).max().unwrap_or(0)
    }

    /// Feet+frames reading of sample 0, in frames (Setup › Current Feet+Frames Position).
    pub fn feet_frames_start(&self) -> i64 {
        self.edit.value(FEET_FRAMES_START, 0.0) as i64
    }

    /// Format a position against this session's timecode and feet+frames references.
    pub fn format_position(&self, at: Samples, fmt: TimeFormat) -> String {
        crate::orion_time::format_position(
            at,
            fmt,
            self.sample_rate,
            &self.tempo,
            self.frame_rate,
            self.timecode_start,
            self.feet_frames_start(),
        )
    }

    /// Parse a position typed in `fmt` against this session's references.
    pub fn parse_position(&self, text: &str, fmt: TimeFormat) -> Result<Samples, crate::orion_time::TimeError> {
        crate::orion_time::parse_position(
            text,
            fmt,
            self.sample_rate,
            &self.tempo,
            self.frame_rate,
            self.timecode_start,
            self.feet_frames_start(),
        )
    }

    /// Whether the Edit window shows a track: unhidden, with every parent folder open.
    pub fn track_shown(&self, track: &Track) -> bool {
        if track.hidden {
            return false;
        }
        let mut folder = track.folder;
        for _ in 0..64 {
            let Some(parent) = folder.and_then(|id| self.track(id)) else { return true };
            if !parent.folder_open {
                return false;
            }
            folder = parent.folder;
        }
        false
    }

    /// Collects unique visible active-playlist clip boundaries and memory-location boundaries.
    fn clip_marker_grid_points(&self, keep: impl Fn(Samples) -> bool, excluded: &[ClipId], include_zero: bool) -> Vec<Samples> {
        let mut points = Vec::new();
        let excluded: std::collections::HashSet<ClipId> = excluded.iter().copied().collect();
        if include_zero && keep(0) {
            points.push(0);
        }
        for clip in
            self.tracks.iter().filter(|track| self.track_shown(track)).flat_map(|track| track.clips()).filter(|clip| !excluded.contains(&clip.id))
        {
            points.extend([clip.start, clip.end()].into_iter().filter(|point| keep(*point)));
        }
        for marker in &self.markers {
            if keep(marker.start) {
                points.push(marker.start);
            }
            if marker.end != marker.start && keep(marker.end) {
                points.push(marker.end);
            }
        }
        points.sort_unstable();
        points.dedup();
        points
    }

    /// Sample-domain Timecode reference; Feet+Frames applies its origin in frames separately.
    fn grid_origin(&self) -> Samples {
        match self.edit.grid.scale() {
            GridScale::Timecode => self.timecode_start,
            _ => 0,
        }
    }

    /// Grid lines for the current Grid value, including clip and marker boundaries.
    pub fn grid_lines(&self, start: Samples, end: Samples, max: usize) -> Vec<Samples> {
        if !self.edit.grid_clips_markers {
            if let GridValue::FeetFrames(value) = self.edit.grid {
                return value.lines(start, end, self.sample_rate, self.frame_rate, self.feet_frames_start(), max);
            }
            let origin = self.grid_origin();
            return self
                .edit
                .grid
                .lines(start.saturating_add(origin), end.saturating_add(origin), self.sample_rate, &self.tempo, self.frame_rate, max)
                .into_iter()
                .map(|point| point.saturating_sub(origin))
                .collect();
        }
        let points = self.clip_marker_grid_points(|point| point >= start && point < end, &[], true);
        if points.len() <= max {
            return points;
        }
        match max {
            0 => Vec::new(),
            1 => points.first().copied().into_iter().collect(),
            _ => {
                let span = i128::from(end).saturating_sub(i128::from(start)).max(1);
                let mut bucket = None;
                points
                    .into_iter()
                    .filter(|point| {
                        let next = i128::from(*point).saturating_sub(i128::from(start)).saturating_mul(max as i128) / span;
                        if bucket == Some(next) {
                            false
                        } else {
                            bucket = Some(next);
                            true
                        }
                    })
                    .collect()
            }
        }
    }

    /// The current Grid line at or before `position`.
    pub fn grid_line_at_or_before(&self, position: Samples) -> Samples {
        self.grid_line_at_or_before_excluding(position, &[])
    }

    /// Find the current Grid line at or before `position` without boundaries of `excluded` clips.
    pub fn grid_line_at_or_before_excluding(&self, position: Samples, excluded: &[ClipId]) -> Samples {
        if !self.edit.grid_clips_markers {
            if let GridValue::FeetFrames(value) = self.edit.grid {
                return value.line_at_or_before(position, self.sample_rate, self.frame_rate, self.feet_frames_start());
            }
            let origin = self.grid_origin();
            return self
                .edit
                .grid
                .line_at_or_before(position.saturating_add(origin), self.sample_rate, &self.tempo, self.frame_rate)
                .saturating_sub(origin);
        }
        self.clip_marker_grid_points(|_| true, excluded, true).into_iter().take_while(|point| *point <= position).last().unwrap_or(position)
    }

    /// Snap to the nearest line in the current Grid.
    pub fn snap_to_grid(&self, position: Samples) -> Samples {
        self.snap_to_grid_excluding(position, &[])
    }

    /// Snap to the nearest current Grid line without using boundaries of `excluded` clips.
    pub fn snap_to_grid_excluding(&self, position: Samples, excluded: &[ClipId]) -> Samples {
        if !self.edit.grid_clips_markers {
            if let GridValue::FeetFrames(value) = self.edit.grid {
                return value.snap(position, self.sample_rate, self.frame_rate, self.feet_frames_start());
            }
            let origin = self.grid_origin();
            return self.edit.grid.snap(position.saturating_add(origin), self.sample_rate, &self.tempo, self.frame_rate).saturating_sub(origin);
        }
        let mut points = self.clip_marker_grid_points(|_| true, excluded, false);
        if !points.is_empty() {
            points.push(0);
        }
        points.into_iter().min_by_key(|point| i128::from(*point).saturating_sub(i128::from(position)).abs()).unwrap_or(position)
    }

    pub fn next_track_color(&self) -> [u8; 3] {
        let n = self.tracks.iter().filter(|t| t.kind != TrackKind::Master).count();
        TRACK_COLORS.get(n % TRACK_COLORS.len()).copied().unwrap_or([128, 128, 128])
    }

    /// A unique track name: `base`, or `base 1`, `base 2` … like the incumbent ("Audio 1").
    pub fn unique_track_name(&self, base: &str) -> String {
        let taken = |n: &str| self.tracks.iter().any(|t| t.name == n);
        if !base.is_empty() && !taken(base) && !matches!(base, "Audio" | "Aux" | "MIDI" | "Inst" | "VCA" | "Folder" | "Master") {
            return base.to_string();
        }
        let prefix = format!("{base} ");
        let used: std::collections::HashSet<u64> = self
            .tracks
            .iter()
            .filter_map(|t| t.name.strip_prefix(&prefix))
            .filter_map(|n| n.parse().ok().filter(|i: &u64| i.to_string() == n))
            .collect();
        let i = (1..).find(|i| !used.contains(i)).unwrap_or(1);
        format!("{base} {i}")
    }

    /// Add a track with defaults; returns its id.
    pub fn add_track(&mut self, kind: TrackKind, format: ChannelFormat, name: Option<&str>) -> TrackId {
        let id = TrackId(self.alloc());
        let name = self.unique_track_name(name.unwrap_or(kind.default_name()));
        let color = if kind == TrackKind::Master { [140, 140, 140] } else { self.next_track_color() };
        let mut t = Track::new(id, name, kind, format, color);
        if kind == TrackKind::Master {
            t.mixer.output = crate::Route::Main;
            t.mixer.input = crate::Route::Main;
        }
        // Master faders sit at the bottom like the incumbent; others go before any master.
        let pos = if kind == TrackKind::Master {
            self.tracks.len()
        } else {
            self.tracks.iter().position(|t| t.kind == TrackKind::Master).unwrap_or(self.tracks.len())
        };
        self.tracks.insert(pos, t);
        id
    }

    pub fn add_bus(&mut self, name: &str, format: ChannelFormat) -> BusId {
        if let Some(b) = self.bus_by_name(name) {
            return b.id;
        }
        let id = BusId(self.alloc());
        self.busses.push(Bus { id, name: name.to_string(), format });
        id
    }

    /// Add a memory location; returns its id.
    pub fn add_marker(&mut self, name: &str, kind: MarkerKind, start: Samples, end: Samples) -> MarkerId {
        let id = MarkerId(self.alloc());
        let number = self.markers.iter().map(|m| m.number).max().unwrap_or(0).saturating_add(1);
        self.markers.push(MemoryLocation {
            id,
            number,
            name: name.to_string(),
            kind,
            start,
            end: end.max(start),
            comments: String::new(),
            color: None,
            ruler: 1,
            track: None,
        });
        self.markers.sort_by_key(|m| m.start);
        id
    }

    pub fn new_clip_id(&mut self) -> ClipId {
        ClipId(self.alloc())
    }

    /// Drop the Auto Rename schemes that no clip on any playlist uses.
    pub fn prune_auto_names(&mut self) {
        let used: std::collections::BTreeSet<u64> = self.all_clips().filter_map(|c| c.auto_name).collect();
        self.auto_names.retain(|k, _| used.contains(k));
    }

    // ---- persistence ---------------------------------------------------------------------

    pub fn to_json(&self) -> Result<String, SessionError> {
        serde_json::to_string_pretty(&*self.as_saved()).map_err(|e| SessionError::Format(e.to_string()))
    }

    /// This session as it is written: borrowed when it already declares the version
    /// [`Self::saved_format_version`] picks, otherwise a copy that declares it. Every writer
    /// serializes this, so the version in the file is the one the content needs.
    pub(crate) fn as_saved(&self) -> std::borrow::Cow<'_, Session> {
        let version = self.saved_format_version();
        if version == self.format_version {
            std::borrow::Cow::Borrowed(self)
        } else {
            let mut session = self.clone();
            session.format_version = version;
            std::borrow::Cow::Owned(session)
        }
    }

    /// The lowest format version that can read this document back. `Route::Instrument` and
    /// `FileFormat::Mxf` write enum tags older readers do not know, so a file holding one
    /// declares the version that added it: an older reader then refuses it with
    /// `SessionError::Version` rather than a generic parse error. A linked source declares
    /// v3 too: an older reader would read it, but saving from it would drop the link.
    /// Identities and digests stay readable by older builds, which only lose them on save.
    fn saved_format_version(&self) -> u32 {
        let needs = |version: u32, used: bool| if used { version } else { Self::BASE_FORMAT_VERSION };
        needs(Self::MXF_SOURCE_VERSION, self.sources.iter().any(|s| s.format == crate::FileFormat::Mxf))
            .max(needs(Self::EXTERNAL_SOURCE_VERSION, self.sources.iter().any(|s| s.reference.external)))
            .max(needs(Self::INSTRUMENT_ROUTE_VERSION, self.uses_instrument_routes()))
    }

    /// Any `Route::Instrument` on a track's input, output or send.
    fn uses_instrument_routes(&self) -> bool {
        self.tracks.iter().any(|t| {
            matches!(t.mixer.input, Route::Instrument { .. })
                || matches!(t.mixer.output, Route::Instrument { .. })
                || t.mixer.sends.iter().flatten().any(|s| matches!(s.target, Route::Instrument { .. }))
        })
    }

    /// Parse a session; decoded audio must be attached separately (`pool`).
    ///
    /// The text is parsed straight into the document, never into a `serde_json::Value` tree
    /// first (which takes many times the file's size). Only the version is read before that.
    /// A field of the document given twice in one object is refused (`duplicate field`), as no
    /// writer repeats one. Keys of maps (plugin params, edit values, Auto Rename schemes, MIDI
    /// originals) and unknown keys keep the last value given, as before.
    pub fn from_json(text: &str) -> Result<Session, SessionError> {
        /// The version alone: every other field is skipped, not kept.
        #[derive(serde::Deserialize)]
        struct Head {
            format_version: Option<serde_json::Number>,
        }
        // `Head` would also take a JSON array as its fields in order: only an object has a version.
        let object = text.trim_start_matches([' ', '\t', '\n', '\r']).starts_with('{');
        let version = match object.then(|| serde_json::from_str::<Head>(text)) {
            Some(Ok(head)) => head.format_version,
            // A version given twice is that error, not a missing version.
            Some(Err(e)) if e.to_string().starts_with("duplicate field") => return Err(SessionError::Format(e.to_string())),
            // Valid JSON of another shape (not an object, or a version that is not a number)
            // has no version; anything else is not JSON.
            _ => {
                serde_json::from_str::<serde::de::IgnoredAny>(text).map_err(|e| SessionError::Format(e.to_string()))?;
                None
            }
        };
        let ver = version.and_then(|v| v.as_u64()).ok_or_else(|| SessionError::Format("missing format_version".into()))?;
        if ver > u64::from(Self::FORMAT_VERSION) {
            return Err(SessionError::Version(u32::try_from(ver).unwrap_or(u32::MAX)));
        }
        let mut s: Session = serde_json::from_str(text).map_err(|e| SessionError::Format(e.to_string()))?;
        s.sanitize();
        s.validate()?;
        Ok(s)
    }

    /// Repair invariants after loading untrusted data.
    pub fn sanitize(&mut self) {
        let max_id = self
            .tracks
            .iter()
            .map(|t| t.id.0)
            .chain(self.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.id.0))))
            .chain(self.sources.iter().map(|s| s.id.0))
            .chain(self.auto_names.keys().copied())
            .chain(self.videos.iter().map(|v| v.id.0))
            .chain(self.busses.iter().map(|b| b.id.0))
            .chain(self.markers.iter().map(|m| m.id.0))
            .chain(self.groups.iter().map(|g| g.id.0))
            .max()
            .unwrap_or(0);
        self.next_id = self.next_id.max(max_id.saturating_add(1));
        truncate_chars(&mut self.name, MAX_NAME_CHARS);
        truncate_chars(&mut self.comments, MAX_COMMENT_CHARS);
        for t in &mut self.tracks {
            t.mixer.sanitize();
            truncate_chars(&mut t.name, MAX_NAME_CHARS);
            truncate_chars(&mut t.comments, MAX_COMMENT_CHARS);
            if t.playlists.is_empty() {
                t.playlists.push(crate::Playlist::new(t.name.clone()));
            }
            if t.active_playlist >= t.playlists.len() {
                t.active_playlist = 0;
            }
            for p in &mut t.playlists {
                truncate_chars(&mut p.name, MAX_NAME_CHARS);
                p.clips.retain(|c| c.length > 0);
                p.clips.iter_mut().for_each(Clip::sanitize);
                p.sort();
            }
            for l in &mut t.automation {
                l.points.retain(|p| p.value.is_finite());
                let (lo, hi, _) = l.param.range();
                l.points.iter_mut().for_each(|p| p.value = p.value.clamp(lo, hi));
                l.points.iter_mut().for_each(|p| bound(&mut p.at));
                l.points.sort_by_key(|p| p.at);
            }
        }
        for m in &mut self.markers {
            bound(&mut m.start);
            bound(&mut m.end);
            truncate_chars(&mut m.name, MAX_NAME_CHARS);
            truncate_chars(&mut m.comments, MAX_COMMENT_CHARS);
        }
        for (at, key) in &mut self.key_signatures {
            bound(at);
            truncate_chars(key, MAX_NAME_CHARS);
        }
        self.midi_originals.values_mut().for_each(bound_sequence);
        let e = &mut self.edit;
        for at in [
            &mut e.selection.start,
            &mut e.selection.end,
            &mut e.timeline_selection.start,
            &mut e.timeline_selection.end,
            &mut e.playhead,
            &mut e.pre_roll,
            &mut e.post_roll,
            &mut e.zoom.scroll,
            &mut self.timecode_start,
        ] {
            bound(at);
        }
        for v in &mut self.videos {
            if !v.frame_rate.is_finite() || v.frame_rate < 0.0 {
                v.frame_rate = 0.0;
            }
            if !v.duration.is_finite() || v.duration < 0.0 {
                v.duration = 0.0;
            }
            truncate_chars(&mut v.name, MAX_NAME_CHARS);
        }
        self.busses.iter_mut().for_each(|b| truncate_chars(&mut b.name, MAX_NAME_CHARS));
        self.outputs.iter_mut().for_each(|o| truncate_chars(&mut o.name, MAX_NAME_CHARS));
        self.groups.iter_mut().for_each(|g| truncate_chars(&mut g.name, MAX_NAME_CHARS));
        self.sources.iter_mut().for_each(|s| truncate_chars(&mut s.name, MAX_NAME_CHARS));
        // A room tone must play part of a source the session still lists.
        self.room_tone = self.room_tone.and_then(|t| self.sources.iter().find(|s| s.id == t.source).and_then(|s| t.sanitized(s.frames)));
        // Drop performances whose clip no longer exists anywhere (any playlist).
        let clip_ids: std::collections::BTreeSet<u64> =
            self.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.id.0))).collect();
        self.midi_originals.retain(|id, _| clip_ids.contains(id));
        self.prune_auto_names();
        self.auto_names.values_mut().for_each(crate::AutoName::sanitize);
        if !self.edit.zoom.samples_per_px.is_finite() || self.edit.zoom.samples_per_px <= 0.0 {
            self.edit.zoom.samples_per_px = 1024.0;
        }
        if SampleRate::new(self.sample_rate.hz()).is_err() {
            self.sample_rate = SampleRate::default();
        }
        self.tempo.sanitize();
    }

    /// Reject a document whose ids are ambiguous or exhausted, run after [`Session::sanitize`] on
    /// untrusted data. Duplicate ids in a namespace make commands, selections and source
    /// associations act on an arbitrary one of the objects; a maximal `next_id` -- or a maximal
    /// existing id, which `sanitize` folds into `next_id` -- makes every later allocation return
    /// `u64::MAX` and repeat itself.
    fn validate(&self) -> Result<(), SessionError> {
        if self.next_id == u64::MAX {
            return Err(SessionError::Invalid("the session id space is exhausted".into()));
        }
        distinct("track", self.tracks.iter().map(|t| t.id.0))?;
        distinct("clip", self.tracks.iter().flat_map(|t| t.playlists.iter().flat_map(|p| p.clips.iter().map(|c| c.id.0))))?;
        distinct("source", self.sources.iter().map(|s| s.id.0))?;
        distinct("video", self.videos.iter().map(|v| v.id.0))?;
        distinct("bus", self.busses.iter().map(|b| b.id.0))?;
        distinct("marker", self.markers.iter().map(|m| m.id.0))?;
        distinct("group", self.groups.iter().map(|g| g.id.0))?;
        Ok(())
    }
}

/// The most characters kept of a name read from a file: longer ones can't be shown, and drawing
/// a name of a million characters overflows the renderer's buffers.
pub const MAX_NAME_CHARS: usize = 256;
/// The most characters kept of a comment read from a file.
pub const MAX_COMMENT_CHARS: usize = 4096;

/// Cut `s` to at most `max` characters.
pub fn truncate_chars(s: &mut String, max: usize) {
    if let Some((end, _)) = s.char_indices().nth(max) {
        s.truncate(end);
    }
}

/// Every id in `ids` distinct, or an error naming the namespace and the repeated id.
fn distinct(kind: &str, ids: impl Iterator<Item = u64>) -> Result<(), SessionError> {
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            return Err(SessionError::Invalid(format!("duplicate {kind} id {id}")));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_tracks_names_and_order() {
        let mut s = Session::default();
        let m = s.add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let a = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let b = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let v = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vocal"));
        assert_eq!(s.track(a).map(|t| t.name.as_str()), Some("Audio 1"));
        assert_eq!(s.track(b).map(|t| t.name.as_str()), Some("Audio 2"));
        assert_eq!(s.track(v).map(|t| t.name.as_str()), Some("Vocal"));
        assert_eq!(s.tracks.last().map(|t| t.id), Some(m));
        let v2 = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Vocal"));
        assert_eq!(s.track(v2).map(|t| t.name.as_str()), Some("Vocal 1"));
    }

    #[test]
    fn json_round_trip() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let cid = s.new_clip_id();
        if let Some(p) = s.track_mut(t).and_then(Track::playlist_mut) {
            p.clips.push(Clip::audio(cid, "c", SourceId(99), 0, 10, 100));
        }
        s.add_marker("Verse", MarkerKind::Marker, 48_000, 48_000);
        let text = s.to_json().unwrap();
        let back = Session::from_json(&text).unwrap();
        assert_eq!(back, s);
    }

    /// Clips/Markers mode snaps and draws at clip and memory-location boundaries.
    #[test]
    fn clips_markers_grid_uses_visible_clip_edges_and_memory_locations() {
        let mut s = Session::default();
        let track = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let clip = Clip::midi(s.new_clip_id(), "Notes", 1_000, 2_000, crate::orion_midi::Sequence::default());
        let clip_id = clip.id;
        s.track_mut(track).and_then(Track::playlist_mut).unwrap().clips.push(clip);
        let hidden = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let hidden_clip = Clip::midi(s.new_clip_id(), "Hidden", 3_200, 100, crate::orion_midi::Sequence::default());
        if let Some(track) = s.track_mut(hidden) {
            track.hidden = true;
            track.playlist_mut().unwrap().clips.push(hidden_clip);
        }
        s.add_marker("Cue", MarkerKind::Marker, 2_500, 2_500);
        s.add_marker("Selection", MarkerKind::Selection, 4_000, 4_500);
        s.edit.grid_clips_markers = true;

        assert_eq!(s.grid_lines(0, 5_000, 20), [0, 1_000, 2_500, 3_000, 4_000, 4_500]);
        assert_eq!(s.grid_line_at_or_before(2_800), 2_500);
        assert_eq!(s.snap_to_grid(2_800), 3_000);
        assert_eq!(s.snap_to_grid(3_700), 4_000);
        assert_eq!(s.grid_lines(2_400, 4_100, 2), [2_500, 4_000]);
        assert_eq!(s.snap_to_grid(3_200), 3_000);
        assert_eq!(s.snap_to_grid_excluding(2_800, &[clip_id]), 2_500);

        let folder = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        s.track_mut(track).unwrap().folder = Some(folder);
        s.track_mut(folder).unwrap().folder_open = false;
        assert_eq!(s.grid_lines(0, 5_000, 20), [0, 2_500, 4_000, 4_500]);
    }

    /// Open hidden folders keep their visible descendants eligible for lines and snapping.
    #[test]
    fn clips_markers_grid_keeps_visible_children_of_hidden_open_folders() {
        let mut s = Session::default();
        let outer = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let inner = s.add_track(TrackKind::Folder, ChannelFormat::Stereo, None);
        let child = s.add_track(TrackKind::Midi, ChannelFormat::Mono, None);
        let clip = Clip::midi(s.new_clip_id(), "Visible", 1_000, 2_000, crate::orion_midi::Sequence::default());
        s.track_mut(inner).unwrap().folder = Some(outer);
        s.track_mut(inner).unwrap().hidden = true;
        s.track_mut(child).unwrap().folder = Some(inner);
        s.track_mut(child).unwrap().playlist_mut().unwrap().clips.push(clip);
        s.edit.grid_clips_markers = true;

        assert_eq!(s.grid_lines(0, 5_000, 20), [0, 1_000, 3_000]);
        assert_eq!(s.snap_to_grid(2_800), 3_000);
        assert_eq!(s.grid_line_at_or_before(2_800), 1_000);

        s.track_mut(child).unwrap().hidden = true;
        assert_eq!(s.grid_lines(0, 5_000, 20), [0]);
        assert_eq!(s.snap_to_grid(2_800), 2_800);
        s.track_mut(child).unwrap().hidden = false;
        s.track_mut(inner).unwrap().folder_open = false;
        assert_eq!(s.grid_lines(0, 5_000, 20), [0]);
        s.track_mut(inner).unwrap().folder_open = true;
        s.track_mut(outer).unwrap().folder_open = false;
        assert_eq!(s.grid_lines(0, 5_000, 20), [0]);
    }

    /// With no real Clips/Markers boundaries, snapping leaves the position alone while drawing
    /// retains the session-start line.
    #[test]
    fn empty_clips_markers_grid_does_not_snap_everything_to_zero() {
        let mut s = Session::default();
        s.edit.grid_clips_markers = true;
        assert_eq!(s.grid_lines(0, 1_000, 10), [0]);
        assert_eq!(s.snap_to_grid(678), 678);
    }

    /// Frame-based grids share the same references as their displayed counters.
    #[test]
    fn frame_grids_apply_session_counter_origins() {
        let mut s = Session { sample_rate: SampleRate::HZ_48000, frame_rate: FrameRate::Fps30, timecode_start: 1_600, ..Session::default() };
        s.edit.grid = GridValue::Timecode(crate::orion_time::TimecodeValue::Second);
        assert_eq!(s.grid_line_at_or_before(47_000), 46_400);
        assert_eq!(s.snap_to_grid(46_400), 46_400);

        s.edit.grid = GridValue::FeetFrames(crate::orion_time::FeetFramesValue::Foot);
        s.edit.values.insert(FEET_FRAMES_START.into(), 1.0);
        assert_eq!(s.grid_line_at_or_before(25_000), 24_000);
        assert_eq!(s.snap_to_grid(24_000), 24_000);
    }

    /// Every Feet+Frames increment shares the parser's single rounding at fractional frame rates.
    #[test]
    fn feet_frames_grid_matches_parsed_positions_with_signed_frame_origins() {
        use crate::orion_time::FeetFramesValue;
        for rate in [FrameRate::Fps23_976, FrameRate::Fps29_97, FrameRate::Fps29_97Drop, FrameRate::Fps59_94Drop] {
            let mut s = Session { sample_rate: SampleRate::HZ_48000, frame_rate: rate, ..Session::default() };
            for origin in [-17, -1, 1, 17] {
                s.edit.values.insert(FEET_FRAMES_START.into(), origin as f64);
                for value in FeetFramesValue::ALL {
                    s.edit.grid = GridValue::FeetFrames(value);
                    for feet in [-64, -2, 0, 1, 2, 4, 7, 12, 128] {
                        let at = s.parse_position(&format!("{feet}+00"), TimeFormat::FeetFrames).unwrap();
                        assert_eq!(s.grid_line_at_or_before(at), at, "{rate:?} {value:?} origin {origin}, foot {feet}");
                        assert_eq!(s.snap_to_grid(at), at);
                        assert_eq!(s.grid_lines(at - 1, at + 2, 4), [at]);
                    }
                }
            }
        }
        let mut s = Session { sample_rate: SampleRate::HZ_48000, frame_rate: FrameRate::Fps29_97, ..Session::default() };
        s.edit.values.insert(FEET_FRAMES_START.into(), 1.0);
        s.edit.grid = GridValue::FeetFrames(FeetFramesValue::Foot);
        assert_eq!(s.snap_to_grid(49_649), 49_650);
        assert_eq!(s.format_position(49_650, TimeFormat::FeetFrames), "2+00");
    }

    /// Drop-frame minute boundaries keep their counter alignment with signed session origins.
    #[test]
    fn drop_frame_grids_apply_session_origins_at_minute_boundaries() {
        for (rate, minute_frame) in [(FrameRate::Fps29_97Drop, 1_800), (FrameRate::Fps59_94Drop, 3_600)] {
            for origin_frame in [-1, 1] {
                let sr = SampleRate::HZ_48000;
                let origin = rate.samples_at_frame(origin_frame, sr);
                let mut s = Session { sample_rate: sr, frame_rate: rate, timecode_start: origin, ..Session::default() };
                s.edit.grid = GridValue::Timecode(crate::orion_time::TimecodeValue::Second);
                for boundary in [-minute_frame, minute_frame] {
                    let at = rate.samples_at_frame(boundary, sr) - origin;
                    assert_eq!(s.grid_line_at_or_before(at), at, "{rate:?}, origin {origin_frame}");
                    assert_eq!(s.snap_to_grid(at + 1), at, "{rate:?}, origin {origin_frame}");
                    assert_eq!(s.grid_lines(at - 1, at + 2, 10), [at]);
                }
            }
        }
    }

    #[test]
    fn session_with_legacy_fit_height_loads() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        if let Some(track) = s.track_mut(t) {
            track.height = crate::TrackHeight::Large;
        }
        let text = s.to_json().unwrap().replace("\"height\": \"Large\"", "\"height\": \"Fit\"");
        assert!(text.contains("\"height\": \"Fit\""));
        let back = Session::from_json(&text).unwrap();
        assert_eq!(back.track(t).map(|tr| tr.height), Some(crate::TrackHeight::Medium));
    }

    /// Session JSON omits live flags and ignores their values in legacy documents.
    #[test]
    fn live_input_states_are_never_saved_or_restored() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let track = s.track_mut(t).unwrap();
        track.mixer.mute = true;
        track.mixer.record_arm = true;
        track.mixer.input_monitor = true;

        let mut value = serde_json::to_value(&s).unwrap();
        let mixer = value["tracks"][0]["mixer"].as_object_mut().unwrap();
        assert!(!mixer.contains_key("record_arm"));
        assert!(!mixer.contains_key("input_monitor"));

        // Files written by older versions may still contain these keys; ignore them on input.
        mixer.insert("record_arm".into(), serde_json::Value::Bool(true));
        mixer.insert("input_monitor".into(), serde_json::Value::Bool(true));
        let loaded = Session::from_json(&value.to_string()).unwrap();
        let track = loaded.track(t).unwrap();
        assert!(track.mixer.mute, "persistent mixer state still loads");
        assert!(!track.mixer.record_arm);
        assert!(!track.mixer.input_monitor);
    }

    #[test]
    fn video_clip_round_trips_and_old_sessions_load() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
        let vid = SourceId(s.alloc());
        s.videos.push(VideoSource {
            id: vid,
            name: "cut.mov".into(),
            path: "/films/cut.mov".into(),
            width: 1920,
            height: 1080,
            frame_rate: 23.976,
            duration: 12.5,
            codec: "prores".into(),
            offline: None,
        });
        let cid = s.new_clip_id();
        if let Some(p) = s.track_mut(t).and_then(Track::playlist_mut) {
            p.clips.push(Clip::video(cid, "cut", vid, 480, 0, 600_000));
        }
        let back = Session::from_json(&s.to_json().unwrap()).unwrap();
        assert_eq!(back, s);
        let c = &back.track(t).unwrap().clips()[0];
        assert_eq!((c.video_source(), c.source(), c.source_offset(), c.is_audio()), (Some(vid), None, 480, false));
        assert_eq!(back.track(t).unwrap().kind.label(), "Video Track");
        assert!(back.video(vid).is_some());
        // A session written before video support has no `videos` key.
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v.as_object_mut().unwrap().remove("videos");
        assert!(Session::from_json(&v.to_string()).unwrap().videos.is_empty());
        // Trimming the start keeps the picture anchored.
        let mut c = c.clone();
        c.trim_start_to(100);
        assert_eq!(c.source_offset(), 580);
    }

    #[test]
    fn unique_track_names_take_the_first_free_number() {
        let mut s = Session::default();
        for name in ["Piano", "Piano 1", "Piano 3", "Piano 02", "Pianos 2"] {
            s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        }
        assert_eq!(s.unique_track_name("Piano"), "Piano 2");
        assert_eq!(s.unique_track_name("Organ"), "Organ");
        assert_eq!(s.unique_track_name("Audio"), "Audio 1");
    }

    #[test]
    fn names_from_a_file_are_cut_to_a_length_that_can_be_drawn() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        if let Some(tr) = s.track_mut(t) {
            tr.name = "é".repeat(1_000);
        }
        s.comments = "c".repeat(10_000);
        let back = Session::from_json(&s.to_json().unwrap()).unwrap();
        assert_eq!(back.track(t).map(|tr| tr.name.chars().count()), Some(MAX_NAME_CHARS));
        assert_eq!(back.comments.len(), MAX_COMMENT_CHARS);
    }

    #[test]
    fn a_bad_sample_rate_or_tempo_is_repaired_on_load() {
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["sample_rate"] = serde_json::json!(0);
        v["tempo"]["tempos"] = serde_json::json!([{"tick": 0, "bpm": 4e9}]);
        let s = Session::from_json(&v.to_string()).unwrap();
        assert_eq!((s.sample_rate, s.tempo), (SampleRate::HZ_48000, TempoMap::default()));
    }

    #[test]
    fn a_meter_change_far_beyond_the_position_range_is_dropped_on_load() {
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["tempo"]["meters"] = serde_json::json!([
            {"tick": 0, "numerator": 4, "denominator": 4},
            {"tick": i64::MAX, "numerator": 3, "denominator": 4}
        ]);
        let s = Session::from_json(&v.to_string()).unwrap();
        assert_eq!(s.parse_position("2|1|000", TimeFormat::BarsBeats), Ok(96_000));
    }

    #[test]
    fn rejects_garbage_and_future_versions() {
        assert!(Session::from_json("not json").is_err());
        assert!(Session::from_json("{}").is_err());
        let mut v = serde_json::to_value(Session::default()).unwrap();
        v["format_version"] = serde_json::json!(999);
        assert!(matches!(Session::from_json(&v.to_string()), Err(SessionError::Version(999))));
    }

    /// `Route::Instrument` writes an enum tag a v1 reader cannot parse, so a file holding one
    /// declares v2: an older reader then refuses with `SessionError::Version`, not a generic
    /// parse error. Sessions without one stay v1 and open in older builds.
    #[test]
    fn a_session_with_an_instrument_route_saves_as_v2_and_round_trips() {
        let mut s = Session::default();
        let instrument_track = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let aux_track = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Keys Out"));
        s.track_mut(aux_track).unwrap().mixer.input = Route::Instrument { track: instrument_track, bus: 1 };

        let text = s.to_json().unwrap();
        let head: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(head["format_version"], serde_json::json!(Session::INSTRUMENT_ROUTE_VERSION), "v2 so a v1 reader refuses by version");
        let back = Session::from_json(&text).unwrap();
        assert_eq!(
            back.track(aux_track).map(|t| &t.mixer.input),
            Some(&Route::Instrument { track: instrument_track, bus: 1 }),
            "the route survives a full save/load"
        );

        let mut plain = Session::default();
        plain.add_track(TrackKind::Audio, ChannelFormat::Stereo, None);
        let head: serde_json::Value = serde_json::from_str(&plain.to_json().unwrap()).unwrap();
        assert_eq!(head["format_version"], serde_json::json!(Session::BASE_FORMAT_VERSION), "nothing v2-only stays v1");
    }

    #[test]
    fn the_version_is_checked_as_before() {
        // #892: the version is read without building the whole document as a tree; the errors
        // stay what they were.
        let format = |t: &str| match Session::from_json(t) {
            Err(SessionError::Format(m)) => m,
            other => panic!("{t}: {other:?}"),
        };
        for t in [
            "{}",
            "[]",
            "[5]",
            " \n[1, {}]",
            "\"x\"",
            "5",
            "null",
            r#"{"format_version":"1"}"#,
            r#"{"format_version":-1}"#,
            r#"{"format_version":1.5}"#,
            r#"{"format_version":null}"#,
            r#"{"format_version":[0,0,0]}"#,
            r#"{"name":"x","other":{"format_version":1}}"#,
        ] {
            assert_eq!(format(t), "missing format_version", "{t}");
        }
        for t in ["not json", r#"{"format_version":1"#, r#"{"format_version":1} x"#, r#"{"format_version":"1", ]"#] {
            let want = serde_json::from_str::<serde_json::Value>(t).unwrap_err().to_string();
            assert_eq!(format(t), want, "{t}");
        }
        let mut v = serde_json::to_value(Session::default()).unwrap();
        for (ver, want) in [(serde_json::json!(Session::FORMAT_VERSION + 1), Session::FORMAT_VERSION + 1), (serde_json::json!(1u64 << 40), u32::MAX)]
        {
            v["format_version"] = ver;
            assert_eq!(Session::from_json(&v.to_string()), Err(SessionError::Version(want)));
        }
        // A field given twice is refused by name, the version too.
        let twice = |key: &str| format(&format!(r#"{{"format_version":1,"{key}":"a","{key}":"b"}}"#));
        assert!(twice("name").starts_with("duplicate field `name` at line 1 column "), "{}", twice("name"));
        assert!(twice("format_version").starts_with("duplicate field `format_version` at line 1 column "), "{}", twice("format_version"));
        // A newer version is refused even when the rest would not parse.
        assert_eq!(Session::from_json(r#"{"format_version":7,"tracks":5}"#), Err(SessionError::Version(7)));
        // An older or the current version loads as it did.
        for ver in 0..=Session::FORMAT_VERSION {
            v["format_version"] = serde_json::json!(ver);
            assert_eq!(Session::from_json(&v.to_string()).map(|s| s.format_version), Ok(ver));
        }
    }

    #[test]
    fn duplicate_ids_are_rejected_on_load() {
        let mut s = Session::default();
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut v = serde_json::to_value(&s).unwrap();
        v["tracks"][1]["id"] = v["tracks"][0]["id"].clone();
        let err = Session::from_json(&v.to_string()).unwrap_err();
        assert!(matches!(&err, SessionError::Invalid(m) if m.contains("duplicate track id")), "{err}");
    }

    #[test]
    fn an_exhausted_id_space_is_rejected_on_load() {
        let mut s = Session::default();
        s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let mut v = serde_json::to_value(&s).unwrap();
        v["next_id"] = serde_json::json!(u64::MAX);
        let err = Session::from_json(&v.to_string()).unwrap_err();
        assert!(matches!(&err, SessionError::Invalid(m) if m.contains("exhausted")), "{err}");
        // A maximal existing id is exhausted too, however `next_id` was written: every later
        // allocation would return `u64::MAX` again.
        let mut v = serde_json::to_value(&s).unwrap();
        v["tracks"][0]["id"] = serde_json::json!(u64::MAX);
        let err = Session::from_json(&v.to_string()).unwrap_err();
        assert!(matches!(&err, SessionError::Invalid(m) if m.contains("exhausted")), "{err}");
    }

    #[test]
    fn sanitize_repairs() {
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        if let Some(tr) = s.track_mut(t) {
            tr.active_playlist = 7;
            tr.mixer.volume_db = f32::NAN;
        }
        s.next_id = 0;
        s.sanitize();
        let tr = s.track(t).unwrap();
        assert_eq!(tr.active_playlist, 0);
        assert_eq!(tr.mixer.volume_db, 0.0);
        assert!(s.next_id > t.0);
    }

    #[test]
    fn old_source_paths_and_managed_identities_round_trip() {
        let mut session = Session::default();
        let old = serde_json::json!({"id": 1, "name": "Dialogue", "path": "dialogue.wav",
            "channels": 1, "frames": 240, "sample_rate": 48000, "format": "Wav"});
        session.sources.push(serde_json::from_value(old).unwrap());
        let legacy = session.to_json().unwrap();
        assert!(!legacy.contains("media_identity"));
        let mut loaded = Session::from_json(&legacy).unwrap();
        assert_eq!(loaded.sources[0], session.sources[0]);
        loaded.sources[0].media_identity = Some(crate::MediaIdentity::BroadcastWave(craft_audio::BwfUmid::from_material_uuid([0x37; 16])));
        loaded.sources[0].original_media_identity = Some(crate::MediaIdentity::Mxf {
            file_package_umid: [0x42; 32],
            aaf_source_slot: Some(1),
            mxf_track_id: Some(7),
            material_package_umid: Some([0x39; 32]),
        });
        assert_eq!(Session::from_json(&loaded.to_json().unwrap()).unwrap().sources, loaded.sources);
    }

    /// A linked file's reference survives save and reopen, but the path resolved on open does
    /// not: it belongs to this machine and this open.
    #[test]
    fn a_source_reference_is_saved_without_its_resolved_location() {
        let mut session = Session::default();
        let old = serde_json::json!({"id": 1, "name": "Dialogue", "path": "/Volumes/Stage/dialogue.wav",
            "channels": 1, "frames": 240, "sample_rate": 48000, "format": "Wav"});
        session.sources.push(serde_json::from_value(old).unwrap());
        assert!(!session.to_json().unwrap().contains("\"reference\""), "a managed, unverified source writes nothing new");
        let declared = |s: &Session| serde_json::from_str::<serde_json::Value>(&s.to_json().unwrap()).unwrap()["format_version"].as_u64();
        session.sources[0].reference.digest = Some([0x5a; 32]);
        assert_eq!(declared(&session), Some(u64::from(Session::BASE_FORMAT_VERSION)), "a digest alone stays readable by older builds");
        let source = &mut session.sources[0];
        source.reference.external = true;
        source.reference.location = Some(Ok("/Volumes/Stage/dialogue.wav".into()));
        let text = session.to_json().unwrap();
        assert_eq!(declared(&session), Some(u64::from(Session::EXTERNAL_SOURCE_VERSION)), "an older build would drop the link on save");
        let back = Session::from_json(&text).unwrap();
        let reference = &back.sources[0].reference;
        assert!(reference.external);
        assert_eq!(reference.digest, session.sources[0].reference.digest);
        assert_eq!(reference.location, None, "set again on each open, never read from the file");
    }

    /// `FileFormat::Mxf` is a tag v1 and v2 readers do not know, so a session holding an MXF
    /// source declares the version that added it; one without stays readable by older builds.
    #[test]
    fn a_session_with_an_mxf_source_saves_as_the_version_that_reads_it() {
        let mut session = Session::default();
        let source = serde_json::json!({"id": 1, "name": "Boom", "path": "/Volumes/Stage/A001.mxf",
            "channels": 1, "frames": 240, "sample_rate": 48000, "format": "Wav"});
        session.sources.push(serde_json::from_value(source).unwrap());
        let version = |s: &Session| serde_json::from_str::<serde_json::Value>(&s.to_json().unwrap()).unwrap()["format_version"].clone();
        let before = version(&session);
        session.sources[0].format = crate::FileFormat::Mxf;
        let text = session.to_json().unwrap();
        assert!(version(&session).as_u64() > before.as_u64(), "an MXF source needs a newer reader");
        assert_eq!(version(&session), serde_json::json!(Session::FORMAT_VERSION));
        assert_eq!(Session::from_json(&text).unwrap().sources, session.sources);
    }

    #[test]
    fn a_loaded_room_tone_must_play_a_listed_source() {
        let mut s = Session::default();
        let id = SourceId(s.alloc());
        s.sources.push(crate::Source {
            id,
            name: "Tone".into(),
            path: "Tone.wav".into(),
            channels: 1,
            frames: 1000,
            sample_rate: 48_000,
            format: crate::FileFormat::Wav,
            media_identity: None,
            original_media_identity: None,
            reference: Default::default(),
            time_reference: 0,
            unsaved: false,
        });
        s.room_tone = Some(crate::RoomTone { source: id, offset: 400, length: 5000, gain_db: -3.0 });
        let loaded = Session::from_json(&s.to_json().unwrap()).unwrap();
        assert_eq!(loaded.room_tone, Some(crate::RoomTone { source: id, offset: 400, length: 600, gain_db: -3.0 }), "cut to the source");
        s.room_tone = Some(crate::RoomTone { source: SourceId(999), offset: 0, length: 10, gain_db: 0.0 });
        assert_eq!(Session::from_json(&s.to_json().unwrap()).unwrap().room_tone, None, "an unknown source is dropped");
        s.room_tone = None;
        assert!(!s.to_json().unwrap().contains("room_tone"), "sessions without one are written as before");
    }

    #[test]
    fn loaded_automation_is_clamped_to_its_range() {
        // #884: a session file can carry points outside a lane's range; load clamps them.
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
        let tr = s.track_mut(t).unwrap();
        for p in [crate::AutoParam::Volume, crate::AutoParam::SendLevel(0)] {
            tr.lane_mut(&p).points.push(crate::AutomationPoint { at: 0, value: 500.0 });
        }
        let s = Session::from_json(&serde_json::to_string(&s).unwrap()).unwrap();
        let tr = s.track(t).unwrap();
        for p in [crate::AutoParam::Volume, crate::AutoParam::SendLevel(0)] {
            assert_eq!(tr.lane(&p).unwrap().points[0].value, 12.0, "{p:?}");
        }
    }

    #[test]
    fn a_loaded_auto_name_scheme_leaves_room_for_its_number() {
        let mut scheme = crate::AutoName { name: "n".repeat(300), suffix: "s".repeat(300), ..Default::default() };
        scheme.sanitize();
        assert_eq!(scheme.name.chars().count() + scheme.suffix.chars().count(), crate::AutoName::MAX_TEXT_CHARS);
    }
}
