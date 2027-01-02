use super::{Arc, Pos2, Rect, Samples, Session, Track, Ui, pos2};
use soundcraft_engine::Engine;
use soundcraft_engine::cmd::INSERT_SECTIONS;
use soundcraft_model::{TrackId, ZoomState};

pub const HEADER_W: f32 = 136.0;

pub const COLUMN_W: f32 = 112.0;

/// Insert, send and instrument columns: Pro Tools' narrow stacks of slots.
const PLUGIN_COLUMN_W: f32 = 75.0;

/// The track colour strip at the left of each track header.
pub(super) const STRIP_W: f32 = 14.0;

/// The strip under the rulers that holds the view selector and the column titles.
pub(super) const COLUMN_TITLES_H: f32 = 16.0;

/// An optional Edit-window column: view id, menu label, title and width.
pub(super) type Column = (&'static str, &'static str, &'static str, f32);

/// Every optional column, left to right.
pub(super) fn columns() -> impl Iterator<Item = Column> {
    let inserts = INSERT_SECTIONS.iter().map(|s| (s.id, s.label, s.title, PLUGIN_COLUMN_W));
    [("comments", "Comments", "COMMENTS", COLUMN_W), ("instruments", "Instruments", "INSTRUMENT", PLUGIN_COLUMN_W)].into_iter().chain(inserts).chain(
        [
            ("sends_ae", "Sends A-E", "SENDS A-E", PLUGIN_COLUMN_W),
            ("sends_fj", "Sends F-J", "SENDS F-J", PLUGIN_COLUMN_W),
            ("io", "I/O", "I/O", 94.0),
        ],
    )
}

/// Whether column `id` holds insert slots.
pub(super) fn is_insert_column(id: &str) -> bool {
    INSERT_SECTIONS.iter().any(|s| s.id == id)
}

/// Optional Edit-window columns (View › Edit Window Views) that are switched on, left to right.
pub fn edit_columns(s: &Session) -> Vec<Column> {
    let all = s.edit.flag("edit_view.all");
    columns().filter(|c| all || s.edit.flag(&format!("edit_view.{}", c.0))).collect()
}

/// The meter at the right of a track header: one bar per channel as Pro Tools draws it, at the
/// density of the stereo meter (2.5 pt bars, 1 pt apart, inside a 1 pt rim). Mono and stereo
/// meters share the stereo width.
pub(super) const METER_W: f32 = 8.0;

/// The width of a track header's meter for `channels` channels.
pub fn meter_width(channels: usize) -> f32 {
    let n = channels.clamp(1, crate::METER_BARS) as f32;
    (2.0 + 2.5 * n + (n - 1.0)).max(METER_W)
}

/// How many bars a track's header meter has: its own channels, or the main output's for the
/// master fader (as on its Mix window strip), up to [`crate::METER_BARS`].
pub fn meter_channels(s: &Session, t: &Track) -> usize {
    let format = if t.kind == soundcraft_model::TrackKind::Master { s.main_format() } else { t.format };
    format.channels().clamp(1, crate::METER_BARS)
}

/// The width of the track headers (without the optional columns). Like Pro Tools, it widens to fit
/// the widest meter of the tracks shown, and the deepest nested one, so a track in folders has as much room as any other.
pub fn track_header_width(s: &Session) -> f32 {
    track_header_width_with_folders(s, true)
}

pub(super) fn track_header_width_with_folders(s: &Session, folder_spacing: bool) -> f32 {
    let shown = s.tracks.iter().filter(|t| super::tracks::in_edit_window(s, t));
    let extra = shown.map(|t| super::tracks::nest_inset(s, t, folder_spacing) + meter_width(meter_channels(s, t)) - METER_W);
    HEADER_W + extra.fold(0.0, f32::max)
}

pub fn header_width(s: &Session, cols: &[Column]) -> f32 {
    track_header_width(s) + cols.iter().map(|c| c.3).sum::<f32>()
}

pub const RULER_H: f32 = 17.0;

/// Geometry of the last frame, for hit testing and agents (`ui.inspect`).
#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct EditLayout {
    /// The Edit window's body the last frame laid out, from which [`super::track_area`] places the track area.
    #[serde(skip)]
    pub body: [f32; 4],
    pub timeline: [f32; 4],
    pub rows: Vec<(u64, [f32; 4])>,
    pub scroll_y: f32,
    pub content_h: f32,
    /// While Zoom Toggle is on: the vertical scroll to go back to.
    pub(super) zoom_back: Option<f32>,
    /// Follow-hold: the view was moved by something other than the playhead
    /// follow (a manual pan, scrollbar, universe jump, or programmatic
    /// scroll) during playback, so timeline auto-scroll stays paused until
    /// the transport stops/starts or a scrolling mode is re-selected; in Page
    /// (and Center Playhead) scrolling the playhead back into view ends it
    /// too, and in Continuous the playhead catching up with the middle of the
    /// window does. Lets the timeline be inspected anywhere while playing.
    pub follow_hold: bool,
    /// Session `zoom.scroll` seen by the last follow frame, for telling our
    /// own follow jumps apart from outside view moves.
    pub last_scroll: Samples,
    /// Follow target issued by the last follow frame (`None` when none).
    pub last_follow_to: Option<Samples>,
    /// Session `zoom.samples_per_px` seen by the last follow frame: a zoom (pointer, key or
    /// command) moves the scroll too, and that is no manual pan of Continuous scrolling.
    #[serde(skip)]
    pub(crate) followed_spp: Option<f64>,
    /// Whether the playhead was left of the window's middle at the last follow frame: Continuous
    /// scrolling resumes after a pan when it has caught up with the middle.
    #[serde(skip)]
    pub(crate) followed_behind: bool,
    #[serde(skip)]
    pub scroll_carry: f64,
    /// Last pointer position while the middle button owns timeline navigation.
    #[serde(skip)]
    pub(super) middle_pan: Option<egui::Pos2>,
    /// Also suppress lane gestures on the release or cancellation frame.
    #[serde(skip)]
    pub(super) middle_pan_frame: bool,
    /// The view, with `scroll_y`, in which a button held on the timeline went down.
    #[serde(skip)]
    pub(crate) press_view: Option<(ZoomState, f32)>,
    /// After Playback: where the view and the playhead were at a stop, until the view shows the playhead.
    #[serde(skip)]
    pub(crate) stopped: Option<(Samples, Samples)>,
    /// The locator Left/Right Arrow last brought to the middle of the view, with the edit selection's start and end at
    /// that moment: zoom holds it there only while that selection is unchanged. None once an arrow has centred the
    /// selection instead, for a locator never set.
    #[serde(skip)]
    pub(crate) centred_locator: Option<(Samples, Samples, Samples)>,
    /// The current swipe's movement per axis until either passes 6 points; it scrolls only along the larger.
    #[serde(skip)]
    pub(super) swipe: egui::Vec2,
    /// The fingers on a touch screen that went down on the timeline.
    #[serde(skip)]
    pub(super) fingers: super::scroll::Fingers,
    /// What was selected before the press on the timeline that goes on, and whether a pinch takes that press back.
    #[serde(skip)]
    pub(crate) selected_before: Option<(Vec<serde_json::Value>, bool)>,
    /// This frame's marker lines, worked out once for the window and every lane.
    #[serde(skip)]
    pub(super) marker_lines: super::overlay::MarkerLines,
    /// Which zoom axis the active Option/Alt wheel/trackpad gesture owns.
    #[serde(skip)]
    pub(super) wheel_zoom: super::scroll::WheelZoom,
    /// Which zoom axis the last finger swipe owned, kept through its OS inertia.
    #[serde(skip)]
    pub(super) wheel_zoom_swipe: super::scroll::WheelZoom,
    /// Between the `Start` and `End` of a wheel/trackpad gesture (a mouse wheel has neither).
    #[serde(skip)]
    pub(super) in_touch: bool,
    /// The normalized command zoom modifier held by a live wheel gesture.
    #[serde(skip)]
    pub(super) coarse_zoom_command: bool,
    /// Whether the active scroll gesture switched to Shift horizontal panning mid-gesture.
    #[serde(skip)]
    pub(super) shift_pan: bool,
}

impl EditLayout {
    pub(crate) fn cancel_middle_pan(&mut self) {
        self.middle_pan = None;
        self.middle_pan_frame = false;
        self.fingers.clear();
    }

    /// What is held down, and where a stop left the view, belong to the session that was replaced.
    pub(crate) fn forget_presses(&mut self) {
        (self.press_view, self.stopped, self.selected_before) = (None, None, None);
        self.fingers.clear();
    }

    /// Drops the press once no button is held any more: a drag goes on while any button is down, also one pressed
    /// elsewhere, and also after the window lost its focus. The frame of a release counts too: a click on a ruler moves
    /// the playhead only in the next one. A new gesture ends the press.
    pub(crate) fn release_presses(&mut self, input: &egui::InputState) {
        if !(input.pointer.any_down() || input.pointer.any_released()) || crate::app::starts_gesture(input) {
            self.press_view = None;
        }
    }

    pub(super) fn note_press(&mut self, ui: &Ui, s: &Session, area: Rect) {
        ui.input(|i| self.release_presses(i));
        let pressed = ui.input(|i| i.pointer.press_origin().filter(|_| i.pointer.any_pressed()));
        let on_top = |p: Pos2| ui.clip_rect().contains(p) && ui.ctx().layer_id_at(p).is_none_or(|layer| layer == ui.layer_id());
        if pressed.is_some_and(|p| area.contains(p) && on_top(p)) {
            self.press_view = Some((s.edit.zoom, self.scroll_y));
        }
    }

    /// The session in the view of the press, and how far the tracks have gone up since: the view may change before the drag begins.
    pub(super) fn at_press(&self, engine: &Engine) -> (Arc<Session>, f32) {
        let mut s = engine.session_arc();
        let Some((zoom, scroll_y)) = self.press_view else { return (s, 0.0) };
        if zoom != s.edit.zoom {
            Arc::make_mut(&mut s).edit.zoom = zoom;
        }
        (s, self.scroll_y - scroll_y)
    }

    pub(super) fn max_scroll_y(&self, view_h: f32) -> f32 {
        (self.content_h - view_h + 40.0).max(0.0)
    }

    pub fn scroll_by(&mut self, dy: f32, view_h: f32) {
        self.scroll_y = (self.scroll_y + dy).clamp(0.0, self.max_scroll_y(view_h));
    }

    /// Clears the vertical scroll position Zoom Toggle would restore, so Cancel Zoom Toggle keeps the current scroll.
    pub(crate) fn forget_zoom_back(&mut self) {
        self.zoom_back = None;
    }
}

pub fn rect([x0, y0, x1, y1]: [f32; 4]) -> Rect {
    Rect::from_min_max(pos2(x0, y0), pos2(x1, y1))
}

/// The main lane of a track's row: the row without the marker lane and the playlist lanes under it.
pub(super) fn lane_rect(s: &Session, track: &Track, row: Rect, tl: Rect) -> Rect {
    let below = super::track_markers::marker_lane_height(s, track) + playlist_lanes_h(track);
    Rect::from_min_max(pos2(tl.min.x, row.min.y), pos2(tl.max.x, row.max.y - below))
}

pub fn x_of(s: &Session, tl: Rect, at: Samples) -> f32 {
    tl.min.x + ((at - s.edit.zoom.scroll) as f64 / s.edit.zoom.samples_per_px.max(0.01)) as f32
}

pub fn sample_at(s: &Session, tl: Rect, x: f32) -> Samples {
    s.edit.zoom.scroll + soundcraft_time::to_samples(f64::from(x - tl.min.x) * s.edit.zoom.samples_per_px)
}

pub const LANE_H: f32 = 46.0;

/// The gutter between two tracks.
pub(super) const GUTTER: f32 = 1.0;

/// The gutter around an outermost folder and everything inside it, so the whole of it reads as a block.
pub(super) const FOLDER_GUTTER: f32 = 7.0;

/// The gutters of `rows` (the tracks the Edit window shows, top to bottom): the one above the first row, then the one
/// below each row. A gutter is [`FOLDER_GUTTER`] where an outermost folder's block starts or ends, and [`GUTTER`]
/// between other rows, those inside one block included. Nothing goes above a first row outside folders.
pub(super) fn gutters(s: &Session, rows: &[&Track], folder_spacing: bool) -> (f32, Vec<f32>) {
    let parents: std::collections::HashMap<_, _> = s.tracks.iter().map(|t| (t.id, t.folder)).collect();
    if !folder_spacing {
        return legacy_gutters(s, rows, &parents);
    }
    // The outermost folder a track is or sits in. Bounded by the track count, so a folder chain that loops can't hang
    // the frame.
    let block = |t: &Track| {
        let mut outermost = t.is_folder().then_some(t.id);
        let mut current = t.folder;
        for _ in 0..s.tracks.len() {
            let Some(f) = current.filter(|f| parents.contains_key(f)) else { break };
            outermost = Some(f);
            current = parents.get(&f).copied().flatten();
        }
        outermost
    };
    let Some(first) = rows.first() else { return (0.0, Vec::new()) };
    let mut this = block(first);
    let above = if this.is_some() { FOLDER_GUTTER } else { 0.0 };
    let mut below = Vec::with_capacity(rows.len());
    for after in rows.iter().skip(1).map(|t| block(t)).chain([None]) {
        below.push(if this == after { GUTTER } else { FOLDER_GUTTER });
        this = after;
    }
    (above, below)
}

/// The pre-#4455 layout marked the entrance and exit of every folder, including nested folders.
fn legacy_gutters(s: &Session, rows: &[&Track], parents: &std::collections::HashMap<TrackId, Option<TrackId>>) -> (f32, Vec<f32>) {
    let folders = |t: &Track, chain: &mut Vec<TrackId>| {
        chain.clear();
        chain.extend(t.is_folder().then_some(t.id));
        let mut current = t.folder;
        while let Some(f) = current.filter(|f| chain.len() <= s.tracks.len() && parents.contains_key(f)) {
            chain.push(f);
            current = parents.get(&f).copied().flatten();
        }
    };
    let (mut this, mut next) = (Vec::new(), Vec::new());
    let Some(first) = rows.first() else { return (0.0, Vec::new()) };
    folders(first, &mut this);
    let above = if this.is_empty() { 0.0 } else { FOLDER_GUTTER };
    let mut below = Vec::with_capacity(rows.len());
    for after in rows.iter().skip(1).map(Some).chain([None]) {
        below.push(match after {
            Some(after) => {
                folders(after, &mut next);
                let wide = after.is_folder() || this.iter().any(|f| !next.contains(f)) || next.iter().any(|f| !this.contains(f));
                std::mem::swap(&mut this, &mut next);
                if wide { FOLDER_GUTTER } else { GUTTER }
            }
            None if this.is_empty() => GUTTER,
            None => FOLDER_GUTTER,
        });
    }
    (above, below)
}

fn playlist_lanes_h(t: &Track) -> f32 {
    if t.view == "playlists" { t.playlists.len().saturating_sub(1) as f32 * LANE_H } else { 0.0 }
}

/// A track row's full height: its shown track height, marker lane, and alternate playlists.
pub fn track_height(e: &Engine, t: &Track) -> f32 {
    e.shown_height(t).points() + super::track_markers::marker_lane_height(e.session(), t) + playlist_lanes_h(t)
}
