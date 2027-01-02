//! The MIDI Editor: a piano roll with a velocity lane, a step sequencer or a fretboard, docked under the Edit window.
//! Its piano keys, frets and notes sound on the track's instrument ([`audition`]).

mod audition;
mod follow;
mod fretboard;
pub(crate) mod patterns;
mod roll_focus;
mod toolbar;
use crate::controls::EditorUi as _;
pub(crate) use fretboard::has_keyboard as fret_has_keyboard;
pub(crate) use roll_focus::has_keyboard as roll_has_keyboard;

use crate::SoundApp;
use crate::shortcuts::{Press, deletes_notes, pressed_for_itself};
use crate::theme::{MidiRollTokens, Tokens, bold, regular};
use egui::{Align2, Color32, CursorIcon, Key, Modifiers, PointerButton, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2, pos2, vec2};
use serde_json::{Value, json};
use soundcraft_engine::cmd::{MidiEditorTool, MidiEditorView, MidiNoteColor, MidiNoteLength, midi_editor_scale, midi_editor_scale_snap};
use soundcraft_midi::{KeyScale, Note};
use soundcraft_model::{ClipContent, ClipId, Session, Tool, TrackId};
use soundcraft_time::TICKS_PER_QUARTER;
use std::collections::BTreeMap;

const KEY_W: f32 = 48.0;
/// The piano keys' width while some of them have names.
const NAMED_KEY_W: f32 = 104.0;
/// The key row height a new editor starts with; the vertical zoom runs from [`MIN_ROW_H`] to [`MAX_ROW_H`].
/// Drawing and hit tests use the view's own height, [`Roll::row_h`].
const DEFAULT_ROW_H: f32 = 9.0;
const MIN_ROW_H: f32 = 4.0;
const MAX_ROW_H: f32 = 40.0;
/// The closest horizontal zoom: a quarter note this many points wide (a 64th note is 128 pt).
const MAX_PX_PER_QUARTER: f32 = 2048.0;
const VEL_H: f32 = 64.0;
/// The footer under the velocity lane: the time scroll bar and the horizontal zoom slider.
const FOOT_H: f32 = 20.0;
/// The strip right of the roll that holds the vertical zoom slider.
const ZOOM_W: f32 = 18.0;
/// Row-height step of the vertical zoom keys.
const ROW_STEP: f32 = 1.25;
/// WCAG non-text minimum: reference-note outlines keep it against every roll row.
const REFERENCE_CONTRAST: f64 = 3.0;

mod clip_edges;
mod note_actions;
mod properties;
mod range;

#[derive(Debug, Clone, Default)]
pub struct MidiEditorState {
    pub selected: Vec<usize>,
    /// The note the keyboard is on in the piano roll (see [`roll_focus`]).
    pub note_cursor: usize,
    /// The edited clip's notes when `note_cursor` was last settled, to follow its note through a change.
    pub(crate) seen_notes: Vec<Note>,
    /// The notes published to assistive technology the last time the roll was drawn, and the index of the first: a
    /// request names a note by the place it had in that list.
    pub(crate) published: (usize, Vec<Note>),
    /// The note widget last registered as the roll's Tab stop, and its note. It stays through a change of clip, so egui
    /// can still be told to forget it.
    pub(crate) stop_note: Option<(egui::Id, Note)>,
    /// The pitch of the focused note when the roll last scrolled to it.
    pub(crate) revealed: Option<u8>,
    pub drag: Option<NoteDrag>,
    /// What the piano roll shows: zoom and scroll on both axes.
    pub view: MidiView,
    /// Playback follow state belongs to this editor and is reset on clip changes.
    follow: follow::State,
    /// When the wheel last moved in a run that began beside the notes, and where the pointer was beside them.
    pub(crate) wheel_beside: Option<(f64, egui::Pos2)>,
    pub clip: Option<ClipId>,
    /// The clip the other MIDI windows show. It is `clip`, unless the editor stays on its own.
    other_windows: Option<ClipId>,
    /// This pass's keys were not for the editor's notes when they arrived. A key that removes the selected clip can
    /// leave the selection on the editor's, and is still not for the notes there.
    pub(crate) keys_elsewhere: bool,
    /// The clip whose notes the piano roll last scrolled to. The other views open clips too.
    centred: Option<ClipId>,
    /// Rubber-band selection start (screen position).
    pub band: Option<egui::Pos2>,
    /// Why the Humanize popup's last Apply failed, shown in the popup until it reopens.
    pub humanize_error: Option<String>,
    /// Whether the Humanize popup was opened from the keyboard, from its focused button, so closing
    /// it gives the button the focus back. Opened with the mouse, the focus goes nowhere, even if
    /// the button had it, and Space stays with the transport.
    pub humanize_refocus: bool,
    /// The same for the Select… popup.
    pub select_refocus: bool,
    /// Whether the Select… popup was open when the toolbar was last drawn. The roll then shows its
    /// preview in place of the selection, so what edits the selected notes waits until it closes
    /// rather than act on notes the roll doesn't show as selected.
    pub select_open: bool,
    /// Where the roll was last right-clicked: what "here" means in its menu.
    pub menu_at: Option<egui::Pos2>,
    /// The keyboard asked for that menu.
    pub open_menu: bool,
    /// A clip end being dragged: whether it is the start, and the note tick it would move to.
    pub edge_drag: Option<(bool, i64)>,
    /// The Note Properties window, while open.
    pub properties: Option<properties::NoteProperties>,
    /// The velocity-lane drag in progress.
    pub vel_drag: Option<VelocityDrag>,
    /// Where the button last went down on the velocity lane, and whether Shift was held then,
    /// both read from the button-down event itself. A drag only starts once the pointer has moved,
    /// and egui forgets the press point on the frame the button comes up, so the gesture reads
    /// these rather than the pointer and keys by then. A press and release in one frame has them
    /// too: the release position and the frame's modifiers never stand in for them.
    pub vel_press: Option<(egui::Pos2, bool)>,
    /// What the editor last said through its live region (see [`live_region`]), and how many
    /// times it has spoken, which gives each announcement a node of its own.
    pub announcement: Option<(u64, String)>,
    /// Where the Fretboard view's cursor is.
    pub(crate) fret: fretboard::FretCursor,
    /// The string each note written from the Fretboard view went on, so the neck marks it there
    /// rather than at the lowest fret that plays it.
    pub(crate) fingering: Fingerings,
    /// The note the editor sounds on the track's instrument.
    pub(crate) audition: audition::AuditionState,
    /// The note in the roll the pointer went down on and has not dragged or let go of: it sounds.
    pub(crate) pressed: Option<Note>,
    /// The piano key the keyboard has chosen (`None`: middle C), which Enter sounds.
    pub(crate) key: Option<u8>,
    /// An Erase drag in progress: the notes it has crossed, deleted together when it ends.
    pub erasing: Option<EraseDrag>,
    /// The pattern menu's and the song map's state.
    pub(crate) patterns: patterns::PatternUi,
    /// The other tracks last shown behind `clip`, so a change to them is announced once; `None`
    /// until the clip has been drawn.
    pub reference: Option<Vec<TrackId>>,
}

/// A velocity-lane drag: the selected notes it changes and their velocities when it began. The
/// change is how far the pointer moved from the press, and every frame sets each note to its
/// starting velocity plus that change, so a note held at 1 or 127 on the way gets its own velocity
/// back, and returning to the press point leaves every note as it was.
#[derive(Debug, Clone, Default)]
pub struct VelocityDrag {
    /// Note indices; the grabbed note first. Empty once the drag has ended: it stays inert until
    /// the button is released.
    pub targets: Vec<usize>,
    pub start: Vec<u8>,
    /// The pointer's height at the press.
    pub press_y: f32,
    /// How many notes the clip had when the drag began. Notes added or deleted since (Delete,
    /// undo) shift indices, so the drag ends rather than edit whatever note moved into place.
    pub notes: usize,
    /// Each target note as the drag last left it. A target that no longer matches was changed by
    /// something else (an undo that re-sorts the notes or restores a velocity), so the drag ends.
    pub expect: Vec<soundcraft_midi::Note>,
    /// `targets` and the selection as they were when the drag's undo step began. Taking that step
    /// back puts the notes in the places they had then.
    pub step_places: (Vec<usize>, Vec<usize>),
}

/// What the pointer did to the velocity lane this frame.
#[derive(Debug, Clone, Copy)]
struct LanePointer {
    /// The lane is being dragged.
    held: bool,
    /// A drag ended on the lane this frame.
    released: bool,
    /// The button came up on the lane without a drag: a click, which only selects.
    click: bool,
    /// Where the button went down.
    press: egui::Pos2,
    /// Where the pointer is now.
    at: egui::Pos2,
    /// Shift was held: a pressed stem joins the selection.
    add: bool,
}

impl VelocityDrag {
    fn end(&mut self) {
        *self = VelocityDrag::default();
    }

    /// Whether every target note is still as the drag last left it.
    fn untouched(&self, notes: &[Note]) -> bool {
        notes.len() == self.notes
            && self.targets.len() == self.expect.len()
            && self.targets.iter().zip(&self.expect).all(|(&i, want)| notes.get(i) == Some(want))
    }
}

impl MidiEditorState {
    /// Resume playback follow after a stop or a scrolling-mode selection.
    pub(crate) fn resume_follow(&mut self) {
        self.follow = follow::State::default();
    }

    /// Start editing `id`. Note indices only mean something inside one clip, so the selection and
    /// any gesture in progress are dropped when the clip changes. So are the other tracks seen: the
    /// edited track is never among them, so they differ by clip without anyone changing them. The new
    /// clip is shown whole; its rows are centred when the roll first shows it ([`sync_view`]).
    pub(crate) fn switch_clip(&mut self, id: ClipId) {
        if self.clip != Some(id) {
            self.follow = follow::State::default();
            self.clear_note_interaction();
            self.note_cursor = 0;
            self.seen_notes.clear();
            self.published.1.clear();
            self.reference = None;
            self.menu_at = None;
            self.open_menu = false;
            self.edge_drag = None;
            self.properties = None;
            self.view.x_zoom = 1.0;
            self.view.left_tick = 0.0;
        }
        self.clip = Some(id);
    }

    /// Select the notes `indices` of clip `id`, which the editor takes over if it shows another.
    pub(crate) fn select_notes(&mut self, id: ClipId, indices: Vec<usize>) {
        self.switch_clip(id);
        self.clear_note_interaction();
        self.selected = indices;
    }

    /// Select every note of `id`, wherever in the editor the pointer is.
    pub(crate) fn select_all_notes(&mut self, s: &Session, id: ClipId) {
        self.switch_clip(id);
        if let Some(ClipContent::Midi { sequence }) = s.find_clip(id).map(|(_, c)| &c.content) {
            self.selected = (0..sequence.notes.len()).collect();
        }
    }

    fn clear_note_interaction(&mut self) {
        self.selected.clear();
        self.drag = None;
        self.band = None;
        self.vel_drag = None;
        self.erasing = None;
        self.pressed = None;
    }

    /// Move the selection to where a command put its notes: `new_of[old index]`, `None` for a
    /// note it deleted, which leaves the selection.
    fn renumber(&mut self, new_of: &[Option<usize>]) {
        self.selected = self.selected.iter().filter_map(|&i| new_of.get(i).copied().flatten()).collect();
        self.selected.sort_unstable();
        self.selected.dedup();
    }

    pub(crate) fn has_note_interaction(&self) -> bool {
        self.clip.is_some() && (!self.selected.is_empty() || self.drag.is_some() || self.band.is_some() || self.erasing.is_some())
    }
}

/// What the piano roll shows: its zoom on both axes and where it is scrolled to.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MidiView {
    /// Horizontal zoom: 1 fits the whole clip in the roll, 2 shows half of it.
    pub x_zoom: f32,
    /// The first tick on screen, counted from the clip's start.
    pub left_tick: f64,
    /// Key row height in points: the vertical zoom.
    pub row_h: f32,
    /// Points scrolled down from the top row (pitch 127).
    pub scroll: f32,
    /// The roll's size when last drawn, so a command between frames converts points the way the roll does.
    pub roll: Vec2,
    /// The clip's length in ticks when last drawn.
    pub len_ticks: i64,
    /// The same length, not rounded: a clip can end between two ticks. What is drawn and zoomed goes by this.
    pub span_ticks: f64,
    /// Pitches `lo..=hi` to centre the rows on once the roll has a height: a clip opened before the
    /// editor was ever drawn is centred on its first draw.
    pub centre_on: Option<(i32, i32)>,
}

impl Default for MidiView {
    fn default() -> Self {
        Self { x_zoom: 1.0, left_tick: 0.0, row_h: DEFAULT_ROW_H, scroll: 0.0, roll: Vec2::ZERO, len_ticks: 1, span_ticks: 1.0, centre_on: None }
    }
}

impl MidiView {
    fn len(&self) -> f64 {
        if self.span_ticks > 0.0 { self.span_ticks } else { 1.0 }
    }

    /// The closest horizontal zoom, where a quarter note is [`MAX_PX_PER_QUARTER`] wide; never below fitting the clip.
    pub fn max_x_zoom(&self) -> f32 {
        let fit_px_per_tick = f64::from(self.roll.x.max(1.0)) / self.len();
        let max = f64::from(MAX_PX_PER_QUARTER) / TICKS_PER_QUARTER as f64 / fit_px_per_tick;
        (max as f32).clamp(1.0, f32::MAX)
    }

    /// Points per tick on screen.
    pub fn px_per_tick(&self) -> f32 {
        (f64::from(self.roll.x) * f64::from(self.x_zoom) / self.len()) as f32
    }

    /// Ticks on screen.
    fn visible_ticks(&self) -> f64 {
        self.len() / f64::from(self.x_zoom.max(1.0))
    }

    /// The pitch whose row is at the top of the roll.
    pub fn top_pitch(&self) -> i32 {
        127 - (self.scroll / self.row_h).floor() as i32
    }

    /// Bring every value into range: the zoom between fitting the clip and the closest zoom, and the
    /// view inside the clip and the 128 rows. A value that isn't finite goes back to its default.
    pub fn clamp(&mut self) {
        self.x_zoom = if self.x_zoom.is_finite() { self.x_zoom.clamp(1.0, self.max_x_zoom()) } else { 1.0 };
        let max_left = (self.len() - self.visible_ticks()).max(0.0);
        self.left_tick = if self.left_tick.is_finite() { self.left_tick.clamp(0.0, max_left) } else { 0.0 };
        self.row_h = if self.row_h.is_finite() { self.row_h.clamp(MIN_ROW_H, MAX_ROW_H) } else { DEFAULT_ROW_H };
        let max_scroll = (128.0 * self.row_h - self.roll.y).max(0.0);
        self.scroll = if self.scroll.is_finite() { self.scroll.clamp(0.0, max_scroll) } else { 0.0 };
    }

    /// Zoom time by `factor` (above 1 zooms in), keeping the tick `anchor_px` points into the roll in place.
    /// A factor that isn't positive and finite changes nothing.
    pub fn zoom_x(&mut self, factor: f32, anchor_px: f32) {
        if !(factor.is_finite() && factor > 0.0 && anchor_px.is_finite()) {
            return;
        }
        let frac = if self.roll.x > 0.0 { f64::from((anchor_px / self.roll.x).clamp(0.0, 1.0)) } else { 0.5 };
        let at = self.left_tick + frac * self.visible_ticks();
        self.x_zoom = (self.x_zoom * factor).clamp(1.0, self.max_x_zoom());
        self.left_tick = at - frac * self.visible_ticks();
        self.clamp();
    }

    /// Zoom pitch by `factor` (above 1 makes the rows taller), keeping the row `anchor_y` points below the
    /// roll's top in place. A factor that isn't positive and finite changes nothing.
    pub fn zoom_y(&mut self, factor: f32, anchor_y: f32) {
        if !(factor.is_finite() && factor > 0.0 && anchor_y.is_finite()) {
            return;
        }
        let anchor_y = anchor_y.clamp(0.0, self.roll.y.max(0.0));
        let rows = (self.scroll + anchor_y) / self.row_h;
        self.row_h = (self.row_h * factor).clamp(MIN_ROW_H, MAX_ROW_H);
        self.scroll = rows * self.row_h - anchor_y;
        self.clamp();
    }

    /// Centre the rows on the pitches `lo..=hi`. Before the roll has a height this is a first guess,
    /// and the rows are centred again when it gets one.
    fn centre_rows(&mut self, lo: i32, hi: i32) {
        self.centre_on = (self.roll.y <= 0.0).then_some((lo, hi));
        let rows = (self.roll.y / self.row_h).floor() as i32;
        self.scroll = (127 - (hi + lo) / 2 - rows / 2) as f32 * self.row_h;
        self.clamp();
    }

    /// The time scroll bar's thumb on a bar `bar_w` points wide: its width, its offset from the bar's
    /// left edge, and the ticks one point of thumb travel scrolls. The thumb is at least 24 pt wide, and
    /// its travel spans the scrollable ticks; when the whole clip fits it neither moves nor scrolls.
    fn scroll_thumb(&self, bar_w: f32) -> (f32, f32, f64) {
        let w = (bar_w / self.x_zoom.max(1.0)).max(24.0).min(bar_w);
        let travel = bar_w - w;
        let max_left = (self.len() - self.visible_ticks()).max(0.0);
        if travel <= 0.0 || max_left <= 0.0 {
            return (w, 0.0, 0.0);
        }
        let off = (self.left_tick / max_left).clamp(0.0, 1.0) as f32 * travel;
        (w, off, max_left / f64::from(travel))
    }

    /// Show the whole clip, with the rows centred on `lo..=hi`.
    fn fit(&mut self, lo: i32, hi: i32) {
        self.x_zoom = 1.0;
        self.left_tick = 0.0;
        self.centre_rows(lo, hi);
    }

    fn to_json(self) -> Value {
        json!({
            "x_zoom": self.x_zoom,
            "max_x_zoom": self.max_x_zoom(),
            "row_height": self.row_h,
            "left_tick": self.left_tick,
            "scroll": self.scroll,
            "top_pitch": self.top_pitch(),
        })
    }
}

/// The lowest and highest pitch in `sequence`, or a middle range when it has no notes.
fn pitch_span(sequence: &soundcraft_midi::Sequence) -> (i32, i32) {
    let hi = sequence.notes.iter().map(|n| i32::from(n.pitch)).max().unwrap_or(72);
    let lo = sequence.notes.iter().map(|n| i32::from(n.pitch)).min().unwrap_or(48);
    (lo, hi)
}

/// The clip's length in ticks on the session's tempo map, at least 1.
fn clip_len_ticks(app: &SoundApp, clip: &soundcraft_model::Clip) -> i64 {
    let s = app.engine.session();
    let base = s.tempo.samples_to_ticks(clip.start, s.sample_rate);
    (s.tempo.samples_to_ticks(clip.end(), s.sample_rate) - base).max(1)
}

/// Where the clip starts and how long it is, in ticks on the session's tempo map, not rounded.
fn clip_span_ticks(app: &SoundApp, clip: &soundcraft_model::Clip) -> (f64, f64) {
    let s = app.engine.session();
    let start = s.tempo.samples_to_ticks_f(clip.start, s.sample_rate);
    let end = s.tempo.samples_to_ticks_f(clip.end(), s.sample_rate);
    (start, if end > start { end - start } else { 1.0 })
}

/// Point the view at clip `cid`, `len_ticks` long (`span_ticks` when not rounded), in a roll of `size`: a clip
/// the roll has not shown since another one starts whole, with the rows centred on its notes. The clip can already be the editor's by
/// then ([`show`] switches before its toolbar reads the selection, and the other views open clips too), so
/// `centred`, not `clip`, says whether its rows still have to be centred.
fn sync_view(app: &mut SoundApp, cid: ClipId, sequence: &soundcraft_midi::Sequence, (len_ticks, span_ticks): (i64, f64), size: Option<Vec2>) {
    app.midi.switch_clip(cid);
    let first = app.midi.centred.replace(cid) != Some(cid);
    let v = &mut app.midi.view;
    v.len_ticks = len_ticks;
    v.span_ticks = span_ticks;
    if let Some(size) = size {
        v.roll = size;
    }
    if let Some((lo, hi)) = if first { Some(pitch_span(sequence)) } else { v.centre_on } {
        v.centre_rows(lo, hi);
    }
    v.clamp();
}

/// A view command's parameters, read and checked before the view changes.
enum ViewRequest {
    Set { x_zoom: Option<f32>, row_h: Option<f32>, left: Option<f64>, scroll: Option<f32>, top: Option<f32> },
    Zoom { x: Option<f32>, y: Option<f32>, anchor_px: Option<f32>, anchor_y_px: Option<f32> },
    Fit,
    ZoomX(f32),
    ZoomY(f32),
}

/// End of a UI pass: release an auditioned note nobody holds any more (see [`audition`]).
pub(crate) fn settle_audition(app: &mut SoundApp, ctx: &egui::Context) {
    audition::settle(app, ctx);
}

/// A logic tick, which runs while the window is hidden too: end a timed note whose time is up,
/// and every note while the window is hidden (see [`audition`]).
pub(crate) fn tick_audition(app: &mut SoundApp, hidden: bool) {
    audition::tick(app, hidden);
}

/// A Play, Stop or Locate cancelled the auditions still waiting; `later` were asked for after it (see
/// [`audition`]).
pub(crate) fn audition_cancelled(app: &mut SoundApp, later: &[soundcraft_engine::TransportRequest]) {
    audition::cancelled(app, later);
}

/// A Locate while stopped ends a note the pointer holds; its release joins `waiting` (see
/// [`audition`]).
pub(crate) fn audition_located(
    app: &mut SoundApp,
    waiting: &mut Vec<soundcraft_engine::TransportRequest>,
    later: &[soundcraft_engine::TransportRequest],
) {
    audition::located(app, waiting, later);
}

/// The frame's waiting auditions did not fit in the player's queue (see [`audition`]).
pub(crate) fn audition_dropped(app: &mut SoundApp) {
    audition::dropped(app);
}

/// An Erase drag: the notes crossed so far, each with its index and the note itself so a change to
/// the clip during the drag is noticed, and where the pointer was last frame, so a fast drag takes
/// the notes between two frames too.
#[derive(Debug, Clone)]
pub struct EraseDrag {
    pub notes: Vec<(usize, Note)>,
    pub last: egui::Pos2,
}

/// The end of a note a drag trims.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoteEnd {
    Start,
    End,
}

#[derive(Debug, Clone)]
pub struct NoteDrag {
    pub index: usize,
    /// The end being trimmed, or `None` when the drag moves the notes.
    pub trim: Option<NoteEnd>,
    pub start: egui::Pos2,
    pub dx_ticks: i64,
    pub dy_semi: i64,
    /// The pitch of the row the pointer is on: where a move with Snap to Scale aims.
    pub pointer_pitch: i32,
    /// Alt (Option on macOS) is held: the move copies the notes and leaves them in place.
    pub copy: bool,
}

/// The MIDI clip being edited (see [`soundcraft_engine::cmd::open_midi_clip`]). The one that is open
/// stays while the selection reaches it, so Select All doesn't swap it for another clip under the next key.
pub fn target_clip(app: &SoundApp) -> Option<ClipId> {
    soundcraft_engine::cmd::open_midi_clip(app.engine.session(), app.midi.clip)
}

/// The MIDI clip the Score Editor, the MIDI Event List and the MIDI Keyboard work on. They have no
/// switch to stay on a clip, so they follow the track selection also while the editor doesn't.
pub(crate) fn selected_clip(app: &SoundApp) -> Option<ClipId> {
    let s = app.engine.session();
    let open = if soundcraft_engine::cmd::midi_follows_track(s) { app.midi.clip } else { app.midi.other_windows.or(app.midi.clip) };
    soundcraft_engine::cmd::selected_midi_clip(s, open)
}

/// [`selected_clip`] for a window that draws it, which stays on it while the selection reaches it (after
/// Select All, say), as the editor stays on its own.
pub(crate) fn show_selected_clip(app: &mut SoundApp) -> Option<ClipId> {
    app.midi.other_windows = selected_clip(app);
    app.midi.other_windows
}

/// The notes of the editor's clip, when the selection or a gesture names some of them by index:
/// what [`follow_notes`] compares with after a command ran. `None` for the notes when the clip
/// is not there.
pub(crate) fn notes_in_use(app: &SoundApp) -> Option<(ClipId, Option<Vec<Note>>)> {
    let id = app.midi.clip.filter(|_| app.midi.has_note_interaction())?;
    Some((id, clip_notes(app.engine.session(), id).map(<[Note]>::to_vec)))
}

/// The notes of the editor's clip, when the piano roll has been on one of them: what [`follow_focused_note`] compares
/// with after a command ran.
pub(crate) fn notes_under_focus(app: &SoundApp) -> Option<(ClipId, Vec<Note>)> {
    let id = app.midi.clip.filter(|_| !app.midi.seen_notes.is_empty())?;
    Some((id, clip_notes(app.engine.session(), id)?.to_vec()))
}

/// Keep the piano roll's keyboard on the same note after any command, the editor's own included. `before` is what
/// [`notes_under_focus`] gave before the command ran, `reply` the command's answer.
pub(crate) fn follow_focused_note(app: &mut SoundApp, before: Option<(ClipId, Vec<Note>)>, reply: &Value) {
    let Some((id, before)) = before else { return };
    if let Some(now) = clip_notes(app.engine.session(), id) {
        app.midi.follow_command(id, &before, now, reply);
    }
}

/// Keep the selection on the same notes after a command that did not come from the editor.
/// `before` is what [`notes_in_use`] gave before the command ran, `reply` the command's answer.
/// A command that leaves the notes as they were changes nothing here.
///
/// A command that changes the notes says where each one went (`note_map`), and the selection
/// follows that. Values alone cannot tell the notes apart: a transpose can land one note of a
/// chord on another's old pitch. A command that changes the notes without a map clears the
/// selection. Undo and Redo restore a snapshot, which carries no map: as before, a selected note
/// keeps its place only if its exact value identifies a single note in both snapshots, and the
/// selection ends when the editor no longer shows the clip.
pub(crate) fn follow_notes(app: &mut SoundApp, id: ClipId, before: Option<&[Note]>, reply: &Value) {
    if app.midi.clip != Some(id) {
        return;
    }
    if reply["undone"] == true || reply["redone"] == true {
        follow_notes_by_value(app, id, before);
        return;
    }
    let now = clip_notes(app.engine.session(), id);
    // Notes can trade places and still sort back to the same values (two notes alike but for
    // pitch, swapping pitches): the map says so even when the values do not.
    let map = before.zip(now).and_then(|(old, new)| note_map_for(reply, id, old.len(), new.len()));
    let reordered = map.as_ref().is_some_and(|m| m.iter().enumerate().any(|(i, to)| *to != Some(i)));
    if before == now && !reordered {
        return;
    }
    if before.is_none() || now.is_none() || target_clip(app) != Some(id) {
        drop_erase_drag(app);
        app.midi.clear_note_interaction();
        return;
    }
    drop_erase_drag(app);
    app.midi.end_layout_gestures();
    match map {
        Some(new_of) => app.midi.renumber(&new_of),
        None => app.midi.selected.clear(),
    }
}

/// [`follow_notes`] for Undo, Redo and the edits that carry no `note_map`.
pub(crate) fn follow_notes_by_value(app: &mut SoundApp, id: ClipId, before: Option<&[Note]>) {
    if app.midi.clip != Some(id) {
        return;
    }
    let now = clip_notes(app.engine.session(), id);
    let Some((old, new)) = before.zip(now).filter(|_| target_clip(app) == Some(id)) else {
        if before != now {
            drop_erase_drag(app);
        }
        app.midi.clear_note_interaction();
        return;
    };
    let marked = old != new && app.midi.erasing.as_ref().is_some_and(|d| !d.notes.is_empty());
    app.midi.notes_changed(old, new);
    if marked {
        say_erase_dropped(app);
    }
}

impl MidiEditorState {
    /// End the gestures that started on the old note layout. An Erase drag goes too: it marked
    /// notes by index, and a command can leave a different note, or an identical replacement, at
    /// a marked index, which the drag's check at draw time cannot tell from the note it marked.
    fn end_layout_gestures(&mut self) {
        self.drag = None;
        self.band = None;
        self.erasing = None;
        // The velocity drag ends but stays until the button comes up, so the held press cannot
        // start a new one on notes the selection no longer holds.
        if let Some(drag) = self.vel_drag.as_mut() {
            drag.end();
        }
    }

    /// Undo, Redo or an edit without a `note_map` took the edited clip's notes from `old` to `new`. A gesture started on the
    /// old note layout is dropped, and a selected note keeps its identity only if its exact value
    /// identifies a single note in both lists.
    fn notes_changed(&mut self, old: &[Note], new: &[Note]) {
        if old == new {
            return;
        }
        self.end_layout_gestures();
        if !old.is_sorted_by_key(note_position) || !new.is_sorted_by_key(note_position) {
            self.selected.clear();
            return;
        }
        self.selected.retain_mut(|index| {
            let Some(note) = old.get(*index) else { return false };
            if unique_note_index(old, note) != Some(*index) {
                return false;
            }
            let Some(current) = unique_note_index(new, note) else { return false };
            *index = current;
            true
        });
        self.selected.sort_unstable();
    }
}

/// A note as the Fretboard view knows it: its clip, start tick and pitch, and which of the notes
/// with that start and pitch it is, in the clip's order. A note that Undo takes back and Redo
/// brings again has the same key, and so has one whose velocity or length is edited; another
/// note of the same pitch at the same tick has another.
pub(crate) type FingerKey = (u64, i64, u8, u32);

/// How many written notes keep their string; past that the one written longest ago is forgotten.
const MAX_FINGERINGS: usize = 4096;

/// The string each note written from the Fretboard view went on. Nothing is dropped when a note
/// goes (Undo, delete), so Redo finds it again; the store is bounded instead.
#[derive(Debug, Clone, Default)]
pub(crate) struct Fingerings {
    strings: std::collections::HashMap<FingerKey, usize>,
    /// Oldest first.
    order: std::collections::VecDeque<FingerKey>,
}

impl Fingerings {
    /// The keys of `notes` in `clip`, in order, in one pass.
    pub(crate) fn keys(clip: ClipId, notes: &[Note]) -> impl Iterator<Item = FingerKey> + '_ {
        let mut seen: std::collections::HashMap<(i64, u8), u32> = std::collections::HashMap::new();
        notes.iter().map(move |n| {
            let k = seen.entry((n.start, n.pitch)).or_insert(0);
            let key = (clip.0, n.start, n.pitch, *k);
            *k = k.saturating_add(1);
            key
        })
    }

    /// The key of `notes[i]` in `clip`, for one note.
    pub(crate) fn key(clip: ClipId, notes: &[Note], i: usize) -> Option<FingerKey> {
        let n = notes.get(i)?;
        let before = notes[..i].iter().filter(|m| (m.start, m.pitch) == (n.start, n.pitch)).count();
        Some((clip.0, n.start, n.pitch, u32::try_from(before).unwrap_or(u32::MAX)))
    }

    pub(crate) fn get(&self, key: &FingerKey) -> Option<usize> {
        self.strings.get(key).copied()
    }

    /// The key of the note just added to `clip` whose reply named `index`: that is the first
    /// note equal to it, and a new note goes after the notes equal to it.
    pub(crate) fn added_key(s: &Session, clip: ClipId, index: u64) -> Option<FingerKey> {
        let notes = clip_notes(s, clip)?;
        let n = notes.get(usize::try_from(index).ok()?)?;
        let at = notes.iter().rposition(|m| m == n)?;
        Self::key(clip, notes, at)
    }

    /// A note was added to `clip` (by the piano roll, a command or a fret write): the sequence is
    /// sorted again, so a note that sorts ahead of same-pitch notes at its tick moves them one
    /// place on, and their strings move with them. The new note's own place is left without a
    /// string, so it does not take that of a note that was there before (taken back by Undo,
    /// deleted). Returns the new note's key.
    pub(crate) fn note_added(&mut self, s: &Session, clip: ClipId, index: u64) -> Option<FingerKey> {
        let key = Self::added_key(s, clip, index)?;
        let (c, start, pitch, at) = key;
        let notes = clip_notes(s, clip)?;
        let now = notes.iter().filter(|m| (m.start, m.pitch) == (start, pitch)).count();
        // The notes at this tick and pitch before the add; the strings at their places and past
        // are the ones of notes now gone, which stay where they are for Redo.
        let before = u32::try_from(now.saturating_sub(1)).unwrap_or(u32::MAX);
        let mut moving: Vec<u32> =
            self.order.iter().filter(|k| (k.0, k.1, k.2) == (c, start, pitch) && (at..before).contains(&k.3)).map(|k| k.3).collect();
        // Highest first, so a string never lands on one that has not moved yet.
        moving.sort_unstable_by(|a, b| b.cmp(a));
        for place in moving {
            let (from, to) = ((c, start, pitch, place), (c, start, pitch, place + 1));
            let Some(string) = self.strings.remove(&from) else { continue };
            if self.strings.insert(to, string).is_some() {
                self.order.retain(|k| *k != to);
            }
            if let Some(i) = self.order.iter().position(|k| *k == from) {
                self.order[i] = to;
            }
        }
        if self.strings.remove(&key).is_some() {
            self.order.retain(|k| *k != key);
        }
        Some(key)
    }

    /// Notes were added to `clip` at `indices` (ascending) by one command: see [`Self::note_added`]. Only those that
    /// share a tick and pitch with a remembered string matter.
    pub(crate) fn notes_added(&mut self, s: &Session, clip: ClipId, indices: impl Iterator<Item = u64>) {
        let known: std::collections::HashSet<(i64, u8)> = self.order.iter().filter(|k| k.0 == clip.0).map(|k| (k.1, k.2)).collect();
        if known.is_empty() {
            return;
        }
        let Some(notes) = clip_notes(s, clip) else { return };
        for index in indices {
            let note = usize::try_from(index).ok().and_then(|i| notes.get(i));
            if note.is_some_and(|n| known.contains(&(n.start, n.pitch))) {
                self.note_added(s, clip, index);
            }
        }
    }

    /// Remember `string` for `key`, as the newest entry.
    pub(crate) fn remember(&mut self, key: FingerKey, string: usize) {
        if self.strings.insert(key, string).is_some()
            && let Some(at) = self.order.iter().position(|k| *k == key)
        {
            self.order.remove(at);
        }
        self.order.push_back(key);
        while self.order.len() > MAX_FINGERINGS {
            if let Some(old) = self.order.pop_front() {
                self.strings.remove(&old);
            }
        }
    }
}

/// Move the selection to where the command's `note_map` for clip `id` put its notes; a selected
/// note the command deleted leaves the selection. `false`, changing nothing, when the reply has no
/// map for the clip, or one that does not fit the clip's notes before (`old_len`) and after
/// (`new_len`).
fn follow_note_map(app: &mut SoundApp, id: ClipId, reply: &Value, old_len: usize, new_len: usize) -> bool {
    let Some(new_of) = note_map_for(reply, id, old_len, new_len) else { return false };
    app.midi.renumber(&new_of);
    true
}

/// The command's `note_map` for clip `id`, if it has exactly one that fits the clip's notes
/// before (`old_len`) and after (`new_len`). Two maps for one clip would each be only a step of
/// the change, so neither is taken.
fn note_map_for(reply: &Value, id: ClipId, old_len: usize, new_len: usize) -> Option<Vec<Option<usize>>> {
    let mut maps = reply["note_map"].as_array()?.iter().filter(|m| m["clip"].as_u64() == Some(id.0));
    let map = maps.next()?;
    if maps.next().is_some() {
        return None;
    }
    let new_of: Vec<Option<usize>> = serde_json::from_value(map["new_of"].clone()).ok()?;
    (new_of.len() == old_len && new_of.iter().flatten().all(|&i| i < new_len)).then_some(new_of)
}

fn clip_notes(session: &Session, id: ClipId) -> Option<&[Note]> {
    let (_, clip) = session.find_clip(id)?;
    let ClipContent::Midi { sequence } = &clip.content else { return None };
    Some(&sequence.notes)
}

fn unique_note_index(notes: &[Note], note: &Note) -> Option<usize> {
    // Sequences are sorted by start and pitch. Compare the complete notes within that range.
    let key = note_position(note);
    let first = notes.partition_point(|n| note_position(n) < key);
    let mut matches = notes.iter().enumerate().skip(first).take_while(|(_, n)| note_position(n) == key).filter(|(_, n)| *n == note);
    let (index, _) = matches.next()?;
    matches.next().is_none().then_some(index)
}

fn note_position(note: &Note) -> (i64, u8) {
    (note.start, note.pitch)
}

/// A note from a reference track, in ticks from the edited clip's start, cut to the edited clip.
#[derive(Debug, Clone, Copy, PartialEq)]
struct RefNote {
    /// Its track's colour, kept visible on the roll.
    ink: Color32,
    start: i64,
    length: i64,
    pitch: u8,
}

/// A reference track's colour, moved away from the roll's where needed to keep `REFERENCE_CONTRAST`
/// against every row of the theme, with a scale highlighted or not. A theme's rows are all dark or all
/// light, so every step moves the ink the same way and keeps the contrast the steps before it gained.
fn reference_ink([r, g, b]: [u8; 3], m: &MidiRollTokens) -> Color32 {
    let craft_theme::Rgba([r, g, b, _]) = [m.row_white, m.row_black, m.row_in_scale, m.row_out_scale]
        .into_iter()
        .fold(craft_theme::Rgba::rgb(r, g, b), |ink, row| craft_theme::ensure_contrast(ink, row.into(), REFERENCE_CONTRAST));
    Color32::from_rgb(r, g, b)
}

/// The notes of the reference tracks' MIDI clips that sound inside the edited clip
/// (`edited` on `edited_track`, starting at `base_tick` and `len_ticks` long), placed at their own
/// time. The edited track adds nothing: its notes are the ones being edited. They are drawn every
/// frame, so they are yielded one by one rather than collected, and each track's ink is worked out
/// once.
fn reference_notes(s: &Session, edited: ClipId, edited_track: TrackId, base_tick: i64, len_ticks: i64) -> impl Iterator<Item = RefNote> + '_ {
    let range = s.find_clip(edited).map(|(_, c)| c.range());
    let sr = s.sample_rate;
    let roll = Tokens::current().midi;
    let clips = soundcraft_engine::cmd::midi_reference_tracks(s)
        .into_iter()
        .filter_map(move |id| s.track(id).filter(|t| t.id != edited_track))
        .flat_map(move |track| {
            let ink = reference_ink(track.color, &roll);
            track.clips().iter().filter(move |c| range.is_some_and(|r| c.range().overlaps(&r))).map(move |c| (ink, c))
        });
    clips.flat_map(move |(ink, other)| {
        let notes = match &other.content {
            ClipContent::Midi { sequence } => sequence.notes.as_slice(),
            _ => &[],
        };
        let start = s.tempo.samples_to_ticks(other.start, sr);
        let own_len = s.tempo.samples_to_ticks(other.end(), sr).saturating_sub(start);
        let offset = start.saturating_sub(base_tick);
        notes.iter().filter_map(move |n| {
            // Cut to the other clip, then to the edited one.
            let from = n.start.max(0).saturating_add(offset).max(0);
            let to = n.start.saturating_add(n.length).min(own_len).saturating_add(offset).min(len_ticks);
            (to > from).then_some(RefNote { ink, start: from, length: to - from, pitch: n.pitch })
        })
    })
}

/// Reference notes on the rows in view: outlines in their track's ink over a faint fill, so they
/// read as different from the edited notes' solid fill without relying on colour. `painter` is
/// clipped to the roll: scrolled along the clip, a note can start left of it.
fn draw_reference_notes(painter: &egui::Painter, g: &Roll<'_>, notes: impl Iterator<Item = RefNote>) {
    let rows = g.visible_pitches();
    for n in notes.filter(|n| rows.contains(&i32::from(n.pitch))) {
        let rect = g.note_body(n.start, n.length, i32::from(n.pitch));
        if rect.max.x < g.roll.min.x || rect.min.x > g.roll.max.x {
            continue;
        }
        painter.rect(rect, 2.0, n.ink.gamma_multiply(0.2), Stroke::new(1.5, n.ink), StrokeKind::Inside);
    }
}

fn is_black(p: i32) -> bool {
    matches!(p.rem_euclid(12), 1 | 3 | 6 | 8 | 10)
}

/// How far into a note `width` points wide each end's trim zone reaches: a third of the note, at
/// most 8 points. Wide notes get a zone easy to hit, and the middle third of every note still moves it.
fn trim_zone(width: f32) -> f32 {
    (width / 3.0).min(8.0)
}

/// A note's start and length after trimming `end` by `dx` ticks. The other end stays put, and the
/// note keeps at least a grid step (or its own length, when shorter). `room` is the span the note
/// may grow into: from the end of the previous note of its pitch (or 0) to the start of the next.
fn trimmed(start: i64, length: i64, end: NoteEnd, dx: i64, grid_ticks: i64, room: (i64, i64)) -> (i64, i64) {
    let min = grid_ticks.min(length).max(1);
    let stop = start.saturating_add(length);
    match end {
        NoteEnd::End => (start, length.saturating_add(dx).max(min).min(room.1.max(stop).saturating_sub(start))),
        NoteEnd::Start => {
            let s = start.saturating_add(dx).min(stop.saturating_sub(min)).max(room.0.min(start).max(0));
            (s, stop.saturating_sub(s))
        }
    }
}

/// The span note `i` may grow into by trimming: up to its neighbours of the same pitch and
/// channel, so a trim never makes two notes overlap. Notes that already overlap keep doing so.
fn trim_room(notes: &[soundcraft_midi::Note], i: usize) -> (i64, i64) {
    let Some(n) = notes.get(i) else { return (0, i64::MAX) };
    let same = notes.iter().enumerate().filter(|(j, m)| *j != i && m.pitch == n.pitch && m.channel == n.channel).map(|(_, m)| m);
    let (mut lo, mut hi) = (0, i64::MAX);
    for m in same {
        if m.start < n.start {
            lo = lo.max(m.start.saturating_add(m.length));
            // `m` covers all of `n`: growing the end would only add overlap.
            if m.start.saturating_add(m.length) > n.start.saturating_add(n.length) {
                hi = hi.min(n.start.saturating_add(n.length));
            }
        } else {
            hi = hi.min(m.start);
        }
    }
    (lo, hi)
}

/// The selection after the engine re-sorted the notes: the edited one at `edited`, and each of
/// `others` wherever it is now.
fn reselected(notes: &[soundcraft_midi::Note], others: &[soundcraft_midi::Note], edited: usize) -> Vec<usize> {
    let mut selected = vec![edited];
    for other in others {
        if let Some(i) = notes.iter().enumerate().position(|(i, n)| n == other && !selected.contains(&i)) {
            selected.push(i);
        }
    }
    selected.sort_unstable();
    selected
}

/// The MIDI Editor's view commands, `ui.midi_*`; `None` for any other id. Each acts on the clip the
/// editor shows ([`target_clip`]) and returns the view: `x_zoom` (1 shows the whole clip), `max_x_zoom`,
/// `row_height`, `left_tick`, `scroll` and `top_pitch`.
pub fn command(app: &mut SoundApp, id: &str, p: &Value) -> Option<Result<Value, String>> {
    if !matches!(
        id,
        "ui.midi_view"
            | "ui.midi_zoom"
            | "ui.midi_fit"
            | "ui.midi_zoom_in"
            | "ui.midi_zoom_out"
            | "ui.midi_zoom_in_vertical"
            | "ui.midi_zoom_out_vertical"
    ) {
        return None;
    }
    Some(view_command(app, id, p))
}

fn view_command(app: &mut SoundApp, id: &str, p: &Value) -> Result<Value, String> {
    let Some(cid) = target_clip(app) else {
        return Err(format!("{id}: the MIDI Editor has no clip; select a MIDI clip or a MIDI track"));
    };
    let Some(clip) = app.engine.session().find_clip(cid).map(|(_, c)| c.clone()) else {
        return Err(format!("{id}: the MIDI Editor's clip is gone"));
    };
    let ClipContent::Midi { sequence } = &clip.content else {
        return Err(format!("{id}: the MIDI Editor's clip is not a MIDI clip"));
    };
    // Points and factors are f32 on screen: a value that doesn't fit one is refused, not saturated.
    let wide = |key: &str| -> Result<Option<f64>, String> {
        match p.get(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| format!("{id}: {key} must be a finite number")),
        }
    };
    let number = |key: &str| -> Result<Option<f32>, String> {
        match wide(key)? {
            Some(x) if !(x as f32).is_finite() => Err(format!("{id}: {key} is out of range")),
            x => Ok(x.map(|x| x as f32)),
        }
    };
    let positive = |key: &str| -> Result<Option<f32>, String> {
        match number(key)? {
            Some(x) if x <= 0.0 => Err(format!("{id}: {key} must be a positive number")),
            x => Ok(x),
        }
    };
    // Every parameter is checked before the view syncs to the clip, so a refused request changes nothing.
    let request = match id {
        "ui.midi_view" => ViewRequest::Set {
            x_zoom: positive("x_zoom")?,
            row_h: positive("row_height")?,
            left: wide("left_tick")?,
            scroll: number("scroll")?,
            top: number("top_pitch")?,
        },
        "ui.midi_zoom" => {
            ViewRequest::Zoom { x: positive("x")?, y: positive("y")?, anchor_px: number("anchor_px")?, anchor_y_px: number("anchor_y_px")? }
        }
        "ui.midi_fit" => ViewRequest::Fit,
        "ui.midi_zoom_in" => ViewRequest::ZoomX(2.0),
        "ui.midi_zoom_out" => ViewRequest::ZoomX(0.5),
        "ui.midi_zoom_in_vertical" => ViewRequest::ZoomY(ROW_STEP),
        _ => ViewRequest::ZoomY(1.0 / ROW_STEP),
    };
    let length = (clip_len_ticks(app, &clip), clip_span_ticks(app, &clip).1);
    sync_view(app, cid, sequence, length, None);
    let v = &mut app.midi.view;
    let (centre_x, centre_y) = (v.roll.x / 2.0, v.roll.y / 2.0);
    match request {
        ViewRequest::Set { x_zoom, row_h, left, scroll, top } => {
            if let Some(z) = x_zoom {
                v.zoom_x(z / v.x_zoom, centre_x);
            }
            if let Some(h) = row_h {
                v.zoom_y(h / v.row_h, centre_y);
            }
            if let Some(left) = left {
                v.left_tick = left;
            }
            if let Some(scroll) = scroll {
                v.scroll = scroll;
            }
            if let Some(top) = top {
                // Clamped first: far past either end, the product would overflow to infinity. The low end is
                // -1, not 0: a roll shorter than one row (one not drawn yet) scrolls a row past pitch 0.
                v.scroll = (127.0 - top.round().clamp(-1.0, 127.0)) * v.row_h;
            }
            if scroll.is_some() || top.is_some() {
                // An explicit scroll wins over centring the rows on the first draw.
                v.centre_on = None;
            }
            v.clamp();
        }
        ViewRequest::Zoom { x, y, anchor_px, anchor_y_px } => {
            if let Some(x) = x {
                v.zoom_x(x, anchor_px.unwrap_or(centre_x));
            }
            if let Some(y) = y {
                v.zoom_y(y, anchor_y_px.unwrap_or(centre_y));
            }
        }
        ViewRequest::Fit => {
            let (lo, hi) = pitch_span(sequence);
            v.fit(lo, hi);
        }
        ViewRequest::ZoomX(factor) => v.zoom_x(factor, centre_x),
        ViewRequest::ZoomY(factor) => v.zoom_y(factor, centre_y),
    }
    Ok(app.midi.view.to_json())
}

/// Draw the MIDI editor for the target clip, with an empty-state prompt that adds a clip on the selected MIDI track.
/// The piano roll's geometry: where it is drawn and how ticks and pitches map onto it.
#[derive(Clone, Copy)]
struct Roll<'a> {
    sequence: &'a soundcraft_midi::Sequence,
    /// The Humanize popup's live preview: what its Apply would make of `sequence`'s notes, in the
    /// same order. Drawn in their place, over outlines of where they are now; never edited.
    preview: Option<&'a [soundcraft_midi::Note]>,
    /// The Select… popup's live preview: the notes its Select would pick, as sorted indices into
    /// `sequence`. Drawn as the selection in place of the real one.
    picked: Option<&'a [usize]>,
    roll: Rect,
    keys: Rect,
    vel: Rect,
    px_per_tick: f32,
    /// The first tick on screen.
    left_tick: f64,
    start_tick: f64,
    span_ticks: f64,
    len_ticks: i64,
    scroll: f32,
    row_h: f32,
    grid_ticks: i64,
    rows: i32,
    names: &'a BTreeMap<u8, String>,
    /// The scale new and moved notes snap to: set while Snap to Scale is on and a scale is shown.
    scale_snap: Option<KeyScale>,
}

/// How far a move takes notes up or down. The drag preview and the command it sends both come from
/// here, so notes land where they were shown.
#[derive(Debug, Clone, Copy)]
enum PitchMove {
    Semitones(i64),
    /// Steps of the scale, with Snap to Scale.
    Steps(KeyScale, i64),
}

impl PitchMove {
    /// Where a note of `pitch` ends up, as `midi.notes_move` moves it.
    fn apply(self, pitch: u8) -> u8 {
        match self {
            PitchMove::Semitones(n) => u8::try_from(i64::from(pitch).saturating_add(n).clamp(0, 127)).unwrap_or(pitch),
            PitchMove::Steps(k, n) => k.step_midi(pitch, n),
        }
    }

    fn is_none(self) -> bool {
        matches!(self, PitchMove::Semitones(0) | PitchMove::Steps(_, 0))
    }

    /// The parameters of a `midi.notes_move` of `indices` by `ticks` and this.
    fn params(self, cid: ClipId, indices: &[usize], ticks: i64) -> serde_json::Value {
        match self {
            PitchMove::Semitones(n) => json!({"clip": cid.0, "indices": indices, "ticks": ticks, "semitones": n}),
            PitchMove::Steps(_, n) => json!({"clip": cid.0, "indices": indices, "ticks": ticks, "scale_steps": n}),
        }
    }
}

/// Scale steps that move the selection when the grabbed note, at `pitch`, is dragged to a row
/// `rows` above its own: the grabbed note lands on the in-scale row nearest that one.
fn drag_scale_steps(k: KeyScale, pitch: u8, rows: i64) -> i64 {
    if rows == 0 {
        return 0;
    }
    let from = i64::from(pitch);
    let to = k.nearest(from.saturating_add(rows).clamp(0, 127));
    let steps = k.degree_floor(to) - k.degree_floor(from);
    // Down from an off-scale note, [`KeyScale::step`]'s first step reaches the scale pitch just
    // below it, which `degree_floor` already counts as the note's degree: one step more is needed.
    if !k.contains(i32::from(pitch)) && to < from { steps - 1 } else { steps }
}

impl<'a> Roll<'a> {
    /// Whether note `i` is drawn as selected: picked by the Select… preview while it shows, else
    /// in `selected`.
    fn shows_selected(&self, selected: &[usize], i: usize) -> bool {
        match self.picked {
            Some(picked) => picked.binary_search(&i).is_ok(),
            None => selected.contains(&i),
        }
    }

    /// The same roll over the notes `cid` has in `s`.
    fn with_notes_of(&self, s: &'a Session, cid: ClipId) -> Self {
        match s.find_clip(cid).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => Self { sequence, ..*self },
            _ => *self,
        }
    }

    fn x_of(&self, tick: i64) -> f32 {
        self.x_at_tick(tick as f64)
    }

    /// Map clip-relative ticks and horizontal positions using the current zoom/scroll.
    fn x_at_tick(&self, tick: f64) -> f32 {
        self.roll.min.x + ((tick - self.left_tick) * f64::from(self.px_per_tick)) as f32
    }

    /// The tick at screen `x`.
    fn tick_at(&self, x: f32) -> f64 {
        self.left_tick + f64::from(x - self.roll.min.x) / f64::from(self.px_per_tick.max(f32::MIN_POSITIVE))
    }

    fn tick_at_x(&self, x: f32) -> f64 {
        self.tick_at(x).clamp(0.0, self.span_ticks)
    }

    fn y_of(&self, pitch: i32) -> f32 {
        self.roll.min.y + (127 - pitch) as f32 * self.row_h - self.scroll
    }

    fn pitch_at(&self, y: f32) -> i32 {
        127 - ((y - self.roll.min.y + self.scroll) / self.row_h).floor() as i32
    }

    fn key_rect(&self, pitch: i32) -> Rect {
        Rect::from_min_size(pos2(self.keys.min.x, self.y_of(pitch)), vec2(self.keys.width() - 2.0, self.row_h - 1.0))
    }

    /// The pitches whose rows are at least partly in view.
    fn visible_pitches(&self) -> std::ops::RangeInclusive<i32> {
        self.pitch_at(self.roll.max.y)..=self.pitch_at(self.roll.min.y)
    }

    /// The rectangle a note of `pitch` from `start` for `length` ticks takes, at least 3 points wide.
    fn note_rect(&self, start: i64, length: i64, pitch: i32) -> Rect {
        let y = self.y_of(pitch);
        Rect::from_min_max(pos2(self.x_of(start), y), pos2(self.x_of(start.saturating_add(length)).max(self.x_of(start) + 3.0), y + self.row_h))
    }

    /// [`Self::note_rect`] as the note is painted: a point clear of its row's edges. Short rows give the
    /// whole row to the note, so its colour still shows inside the outline.
    fn note_body(&self, start: i64, length: i64, pitch: i32) -> Rect {
        self.note_rect(start, length, pitch).shrink2(vec2(0.0, if self.row_h >= 7.0 { 1.0 } else { 0.0 }))
    }

    /// The note under `pos`, and the end it trims when `pos` is in that end's zone ([`trim_zone`]).
    fn hit(&self, pos: egui::Pos2) -> Option<(usize, Option<NoteEnd>)> {
        self.sequence.notes.iter().enumerate().rev().find_map(|(i, n)| {
            let r = self.note_rect(n.start, n.length, i32::from(n.pitch));
            let zone = trim_zone(r.width());
            let end = if pos.x >= r.max.x - zone {
                Some(NoteEnd::End)
            } else if pos.x <= r.min.x + zone {
                Some(NoteEnd::Start)
            } else {
                None
            };
            r.contains(pos).then_some((i, end))
        })
    }

    /// How far the note move `d` takes the selection up or down: by the rows the pointer moved or,
    /// with Snap to Scale, by the scale steps that put the grabbed note on the in-scale row nearest
    /// the pointer's row. Either way a pointer moved less than half a row changes no pitch.
    fn pitch_move(&self, d: &NoteDrag) -> PitchMove {
        match self.scale_snap.zip(self.sequence.notes.get(d.index)) {
            Some((k, n)) => {
                let rows = if d.dy_semi == 0 { 0 } else { i64::from(d.pointer_pitch) - i64::from(n.pitch) };
                PitchMove::Steps(k, drag_scale_steps(k, n.pitch, rows))
            }
            None => PitchMove::Semitones(d.dy_semi),
        }
    }

    /// `tk` ticks, rounded to the grid.
    fn snap(&self, tk: f32) -> i64 {
        ((tk / self.grid_ticks as f32).round() as i64) * self.grid_ticks
    }
}

/// How far, in points, the pointer may slip while the wheel turns and still count as resting.
const POINTER_RESTS: f32 = 10.0;

/// The smallest size the editor draws at; a smaller panel scrolls it. The piano roll scrolls its own rows, so it goes
/// lower than the other views and its velocity lane stays in sight on a small screen, with the footer below it.
pub fn least_size(s: &Session) -> egui::Vec2 {
    let height = if MidiEditorView::current(s) == MidiEditorView::PianoRoll { 200.0 + FOOT_H } else { 260.0 };
    vec2(420.0, height)
}

pub fn show(app: &mut SoundApp, ui: &mut Ui) {
    // Painter-only contents do not advance the layout. Claim the resized
    // space, including the empty state, so the dock keeps its chosen height.
    ui.take_available_space();
    let t = Tokens::current();
    let full = ui.max_rect();
    ui.painter().rect_filled(full, 0.0, t.panel_bg);
    let header = Rect::from_min_size(full.min, vec2(full.width(), HEADER_H));
    ui.painter().rect_filled(header, 0.0, t.panel_bg2);
    let title = ui.painter().text(
        pos2(header.min.x + 8.0, header.center().y),
        Align2::LEFT_CENTER,
        crate::localization::text("MIDI EDITOR"),
        bold(11.5),
        t.header_text,
    );
    patterns::keys(app, ui, full);
    // Taken before the empty state too, so a request made without a clip cannot grab the focus later.
    let focus_grid = std::mem::take(&mut app.ui.focus_step_grid);
    live_region(app, ui, header);
    let grid_ticks = grid_ticks_of(app);
    let clip = target_clip(app).and_then(|id| app.engine.session().find_clip(id).map(|(t, c)| (id, t, c.clone())));
    let Some((cid, track, clip)) = clip else {
        let (top, _) = toolbar::show(app, ui, full, header.max.y, None, grid_ticks);
        empty_state(app, ui, full, top);
        return;
    };
    let ClipContent::Midi { sequence } = &clip.content else { return };
    let track_color = app.engine.session().track(track).map_or([120, 120, 200], |t| t.color);
    // Take over the new clip before anything reads the selection: the header count and the
    // toolbar's velocity steps would otherwise pair this clip with the old clip's note indices.
    app.midi.switch_clip(cid);
    let menu_x = patterns::menu(app, ui, header, title.max.x + SWITCH_GAP);
    if MidiEditorView::current(app.engine.session()) == MidiEditorView::StepGrid {
        // The Step Sequencer edits steps, not notes, and says how in its own help line.
        patterns::map_to_edge(app, ui, header, menu_x);
        let (top, _) = toolbar::show(app, ui, full, header.max.y, Some(cid), grid_ticks);
        let body = Rect::from_min_max(pos2(full.min.x + 6.0, top + 4.0), pos2(full.max.x - 4.0, full.max.y - 2.0));
        super::step_grid::show(app, &mut ui.new_child(egui::UiBuilder::new().id_salt("step_grid_view").max_rect(body)), focus_grid);
        return;
    }
    let shown = shown_tracks(app.engine.session(), track);
    let reference = reference_names(app.engine.session(), &shown);
    let roll_label = match &reference {
        Some(names) => crate::localized_format!("MIDI Editor: {clip}, also showing: {names}", clip = clip.name, names = names),
        None => crate::localized_format!("MIDI Editor: {clip}", clip = clip.name),
    };
    // The song map's room is measured with every note selected, so selecting notes never moves it.
    let count = note_count(app, sequence.notes.len(), sequence.notes.len());
    let count_width = ui.painter().layout_no_wrap(count, regular(11.0), t.text_dim).size().x;
    let map = patterns::map_width(header, menu_x, count_width);
    if let Some(width) = map {
        patterns::map(app, ui, header, menu_x, width);
    }
    let snapping = snapping_scale(app.engine.session(), clip.start).is_some();
    let hint_room = (menu_x + map.map_or(0.0, |width| width + SWITCH_GAP), header.max.x);
    let past = soundcraft_engine::cmd::notes_past_end(app.engine.session(), cid);
    draw_hint(app, ui, header, hint_room, sequence.notes.len(), (reference.as_deref(), snapping, past));
    let (body_top, preview) = toolbar::show(app, ui, full, header.max.y, Some(cid), grid_ticks);
    // A command of the toolbar may have put the notes in another order: from here on they are as it left them.
    let Some(clip) = app.engine.session().find_clip(cid).map(|(_, c)| c.clone()) else { return };
    let ClipContent::Midi { sequence } = &clip.content else { return };
    if MidiEditorView::current(app.engine.session()) == MidiEditorView::Fretboard {
        let at = {
            let s = app.engine.session();
            s.tempo.samples_to_ticks(s.edit.selection.start, s.sample_rate) - s.tempo.samples_to_ticks(clip.start, s.sample_rate)
        };
        fretboard::show(app, ui, Rect::from_min_max(pos2(full.min.x, body_top), full.max), (track, cid), &sequence.notes, at);
        return;
    }
    let s = app.engine.session_arc();
    let sr = s.sample_rate;
    let (start_tick, span_ticks) = clip_span_ticks(app, &clip);
    // The clip's whole length as the engine counts it, from the rounded ends; `span_ticks` only maps x.
    let base_tick = s.tempo.samples_to_ticks(clip.start, sr);
    let len_ticks = clip_len_ticks(app, &clip);
    let names = &soundcraft_engine::cmd::midi_key_names(&s.edit, track);
    let key_w = if names.is_empty() { KEY_W } else { NAMED_KEY_W };
    let foot = Rect::from_min_max(pos2(full.min.x, full.max.y - FOOT_H), full.max);
    let roll = Rect::from_min_max(pos2(full.min.x + key_w, body_top), pos2(full.max.x - 4.0 - ZOOM_W, foot.min.y - VEL_H - 4.0));
    let keys = Rect::from_min_max(pos2(full.min.x, roll.min.y), pos2(roll.min.x, roll.max.y));
    let vel = Rect::from_min_max(pos2(roll.min.x, roll.max.y + 4.0), pos2(roll.max.x, foot.min.y - 2.0));
    let zoom_strip = Rect::from_min_max(pos2(roll.max.x + 2.0, roll.min.y), pos2(full.max.x - 2.0, roll.max.y));
    // The first time the roll shows a clip, it is whole and its rows are centred on the notes.
    sync_view(app, cid, sequence, (len_ticks, span_ticks), Some(roll.size()));
    // Other tracks shown or hidden from the Tracks list, a command or automation change the roll
    // away from focus: say so once, through the live region.
    if app.midi.reference.as_ref().is_some_and(|seen| *seen != shown) {
        let text = if reference.is_some() {
            roll_label.clone()
        } else {
            crate::localized_format!("MIDI Editor: {clip}, no other tracks shown", clip = clip.name)
        };
        craft_ui::runtime::access::announce(ui.ctx(), text, craft_ui::runtime::access::Politeness::Polite);
    }
    app.midi.reference = Some(shown);
    follow::begin_frame(&mut app.midi.follow, &app.midi.view);
    scroll_and_zoom(app, ui, full, [roll, keys, vel]);
    // A click is handled on release, even if the pointer has left the editor.
    // Keep both event frames still, including a press and release in one frame.
    let (pointer_event, down, origin) =
        ui.input(|i| (i.pointer.any_pressed() || i.pointer.any_released(), i.pointer.any_down(), i.pointer.press_origin()));
    let pressed_in_editor = origin.is_some_and(|p| full.intersect(ui.clip_rect()).contains(p));
    let interacting = pointer_event
        || (down && (pressed_in_editor || ui.rect_contains_pointer(full)))
        || app.midi.drag.is_some()
        || app.midi.band.is_some()
        || app.midi.edge_drag.is_some()
        || app.midi.vel_drag.is_some()
        || app.midi.erasing.is_some();
    let playing = app.is_playing();
    let at = app.position();
    let play_tick = (playing && clip.start <= at && at < clip.end()).then(|| s.tempo.samples_to_ticks_f(at, sr) - start_tick);
    follow::update(&mut app.midi.follow, &mut app.midi.view, &s.edit.scrolling, playing, play_tick, interacting);
    let (humanized, picked) = match preview {
        Some(toolbar::Preview::Humanized(notes)) => (Some(notes).filter(|p| p.len() == sequence.notes.len()), None),
        Some(toolbar::Preview::Picked(indices)) => (None, Some(indices)),
        None => (None, None),
    };
    let scale = midi_editor_scale(&s).resolve(&s, clip.start);
    let scale_snap = snapping_scale(&s, clip.start);
    let g = roll_geometry(app, sequence, (humanized.as_deref(), picked.as_deref()), [roll, keys, vel], start_tick, grid_ticks, (names, scale_snap));
    let painter = ui.painter().with_clip_rect(roll.union(keys));
    draw_roll_background(&painter, &g, scale);
    // The rest is drawn in the roll only: scrolled along the clip, a note or the range can start left of the keys' edge.
    let painter = painter.with_clip_rect(roll);
    // The insertion point is shared with the Edit window.
    let cursor = s.edit.selection.start;
    if (clip.start..=clip.end()).contains(&cursor) {
        let cursor_tick = s.tempo.samples_to_ticks_f(cursor, sr);
        let x = g.x_at_tick((cursor_tick - g.start_tick).clamp(0.0, g.span_ticks));
        painter.line_segment([pos2(x, roll.min.y), pos2(x, roll.max.y)], Stroke::new(1.0, t.insertion));
    }
    // Other tracks' notes behind the edited ones; they take no part in editing.
    draw_reference_notes(&painter, &g, reference_notes(&s, cid, track, base_tick, len_ticks));
    // Notes.
    let base = egui::Color32::from_rgb(track_color[0], track_color[1], track_color[2]);
    range::draw(app, &painter, &g, cid);
    draw_notes(app, &painter, &g, base);
    let tool = MidiEditorTool::current(&s);
    roll_focus::settle(app, ui, cid, &sequence.notes);
    // The playhead's tick from the clip's start, while it plays inside the clip.
    let playhead =
        if app.is_playing() { playhead_tick(app.position(), (clip.start, clip.end()), |at| s.tempo.samples_to_ticks(at, sr)) } else { None };
    note_pointer(app, ui, &g, (track, cid), tool, s.edit.tool == Tool::Pencil, (&roll_label, playhead));
    piano_keys(app, ui, &g, track, scale);
    roll_focus::show(app, ui, &g, cid, base_tick, &roll_label);
    // A gesture or key that edits re-sorts the notes and remaps the selection, so each handler reads the notes as the
    // one before it left them.
    let after_pointer = app.engine.session_arc();
    let current = g.with_notes_of(&after_pointer, cid);
    if roll_focus::has_keyboard(ui.ctx()) {
        roll_focus::keys(app, ui, &current, cid, base_tick);
    } else {
        note_keys(app, ui, &current, cid);
    }
    let after_keys = app.engine.session_arc();
    note_actions::keys(app, ui, &g.with_notes_of(&after_keys, cid), cid);
    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::unique("soundcraft-midi-roll"), g.roll));
    clip_edges::show(app, ui, &g, cid);
    velocity_lane(app, ui, &g, cid, base, full.min.x + 6.0);
    row_height_slider(app, ui, zoom_strip);
    footer(app, ui, foot, roll, cid);
    // The playhead, over the roll and the velocity lane, while it is inside the clip.
    if let Some(tick) = playhead {
        let x = g.x_of(tick);
        let colour = crate::edit_window::playhead_colour(&t, app.engine.transport.recording);
        let (painter, line) = (ui.painter().with_clip_rect(roll.union(vel)), [pos2(x, roll.min.y), pos2(x, vel.max.y)]);
        // Notes and stems are painted in the raw track colour, which can match the line: a dark edge
        // on each side keeps it readable over them.
        painter.line_segment(line, Stroke::new(3.5, Color32::from_black_alpha(160)));
        painter.line_segment(line, Stroke::new(1.5, colour));
    }
    properties::window(app, ui.ctx(), cid);
}

/// How many notes the clip has and, where notes can be selected, how many are.
fn note_count(app: &SoundApp, notes: usize, selected: usize) -> String {
    if MidiEditorView::current(app.engine.session()) == MidiEditorView::Fretboard {
        crate::localized_format!("{notes} notes", notes = notes)
    } else {
        crate::localized_format!("{notes} notes · {selected} selected", notes = notes, selected = selected)
    }
}

/// The header's hint, from `left` to `end`: first, how many notes start `past` the clip's end, where the roll doesn't
/// draw them and they don't play, for as long as they do; then the other tracks shown (`reference`), the note count and
/// what the tool does. Where the whole of it doesn't fit, what the tool does is only in its tip and
/// in what a screen reader reads. While a note has the keyboard its keys come first, whatever the
/// tool, and the end is cut off where it doesn't fit.
fn draw_hint(
    app: &SoundApp,
    ui: &mut Ui,
    header: Rect,
    (left, end): (f32, f32),
    notes: usize,
    (reference, snapping, past): (Option<&str>, bool, usize),
) {
    let t = Tokens::current();
    let s = app.engine.session();
    let fretboard = MidiEditorView::current(s) == MidiEditorView::Fretboard;
    let keys = (notes > 0 && !fretboard && roll_focus::has_keyboard(ui.ctx())).then(|| roll_focus::key_help(ui.ctx()));
    let how = match MidiEditorTool::current(s) {
        MidiEditorTool::Erase if fretboard => crate::localization::text("Erase does nothing on the neck: choose Select or Draw to write a fret"),
        _ if fretboard => crate::localization::text("click a fret, or use the arrows and Enter, to write it at the insertion point"),
        MidiEditorTool::Erase => crate::localization::text("click or drag across notes: erase · Esc: cancel"),
        MidiEditorTool::Select if s.edit.tool != Tool::Pencil => {
            crate::localization::text("drag: move/select · drag an end: resize · arrows: move · Delete: remove")
        }
        _ => crate::localization::text("Pencil: add · drag: move/select · drag an end: resize · arrows: move · Delete: remove"),
    };
    let count = note_count(app, notes, app.midi.selected.len());
    // The tracks shown come first: a narrow header cuts the end of the hint off.
    let count = match reference {
        Some(names) => format!("{} · {count}", crate::localized_format!("Also showing: {names}", names = names)),
        None => count,
    };
    // Snapping is named in words too, so the toggle's colour is not its only sign.
    let count = if snapping { format!("{} · {count}", crate::localization::text("Snapping to scale")) } else { count };
    let whole = match &keys {
        Some(keys) => format!("{keys} · {count}"),
        None => format!("{count} · {how}"),
    };
    let whole = if fretboard {
        whole
    } else {
        let key = if ui.ctx().os().is_mac() { "Cmd" } else { "Ctrl" };
        format!("{whole} · {}", crate::localized_format!("{key}+wheel: zoom · Alt+wheel: row height", key = key))
    };
    // The roll ends at the clip's end, so notes past it aren't drawn: said first, where a narrow header still has room.
    let warning = (past > 0).then(|| {
        if past == 1 {
            crate::localized_format!("1 note starts past the clip's end and won't play")
        } else {
            crate::localized_format!("{count} notes start past the clip's end and won't play", count = past)
        }
    });
    let lead = warning.map(|w| format!("{w} · "));
    let (whole, count) = match &lead {
        Some(lead) => (format!("{lead}{whole}"), format!("{lead}{count}")),
        None => (whole, count),
    };
    // The hint stops short of the header's end.
    let room = Rect::from_min_max(pos2(left, header.min.y), pos2(end - 8.0, header.max.y));
    if room.width() <= 24.0 {
        return;
    }
    let fits = ui.painter().layout_no_wrap(whole.clone(), regular(11.0), t.text_dim).size().x <= room.width();
    let shown = if fits || keys.is_some() { whole.clone() } else { count };
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(room).layout(egui::Layout::left_to_right(egui::Align::Center)));
    let shortened = shown != whole;
    // The warning in the text colour, the rest dimmer.
    let mut job = egui::text::LayoutJob::default();
    let (head, rest) = lead.as_deref().and_then(|lead| shown.split_at_checked(lead.len())).unwrap_or(("", &shown));
    for (text, colour) in [(head, t.text), (rest, t.text_dim)] {
        job.append(text, 0.0, egui::TextFormat::simple(regular(11.0), colour));
    }
    let resp = c.add(egui::Label::new(job).truncate().selectable(false));
    if shortened {
        ui.ctx().accesskit_node_builder(resp.id, |node| node.set_value(whole.as_str()));
        resp.on_hover_text(whole);
    }
}

/// The roll's geometry from the view as it stands: `[roll, keys, vel]` are the piano roll, the keys left
/// of it and the velocity lane under it. `preview` and `picked` are Humanize's and Select…'s previews,
/// `names` the piano keys' names, `scale_snap` the scale Snap to Scale uses.
fn roll_geometry<'a>(
    app: &SoundApp,
    sequence: &'a soundcraft_midi::Sequence,
    (preview, picked): (Option<&'a [soundcraft_midi::Note]>, Option<&'a [usize]>),
    [roll, keys, vel]: [Rect; 3],
    start_tick: f64,
    grid_ticks: i64,
    (names, scale_snap): (&'a BTreeMap<u8, String>, Option<KeyScale>),
) -> Roll<'a> {
    let v = app.midi.view;
    let rows = (roll.height() / v.row_h).floor() as i32;
    Roll {
        sequence,
        preview,
        picked,
        roll,
        keys,
        vel,
        px_per_tick: v.px_per_tick(),
        left_tick: v.left_tick,
        start_tick,
        span_ticks: v.span_ticks,
        len_ticks: v.len_ticks,
        scroll: v.scroll,
        row_h: v.row_h,
        grid_ticks,
        rows,
        names,
        scale_snap,
    }
}

/// The scale new and moved notes snap to: set while Snap to Scale is on, a scale is shown and the
/// piano roll is the view, as the neck has no rows to snap to.
fn snapping_scale(s: &Session, clip_start: soundcraft_time::Samples) -> Option<KeyScale> {
    let on = MidiEditorView::current(s) != MidiEditorView::Fretboard && midi_editor_scale_snap(s);
    on.then(|| midi_editor_scale(s).resolve(s, clip_start)).flatten()
}

/// The wheel and trackpad over the editor, `full`. Over the roll, its keys and the velocity lane, Cmd/Ctrl+wheel
/// and pinch zoom time and Alt+wheel zooms pitch, both around the pointer. Over the notes the wheel scrolls the
/// rows, and there and over the velocity lane a sideways swipe (or Shift+wheel) moves along a zoomed clip.
fn scroll_and_zoom(app: &mut SoundApp, ui: &Ui, full: Rect, [roll, keys, vel]: [Rect; 3]) {
    if let Some(p) = ui.ctx().pointer_hover_pos().filter(|_| ui.rect_contains_pointer(roll.union(keys).union(vel))) {
        let (zoom, alt) = ui.input(|i| (i.zoom_delta(), i.modifiers.alt));
        if zoom != 1.0 {
            let _ = app.run("ui.midi_zoom", json!({"x": zoom, "anchor_px": p.x - roll.min.x}));
        }
        if alt {
            // Taken, so a panel that scrolls the whole editor stays still.
            let dy = ui.ctx().input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
            if dy != 0.0 {
                let _ = app.run("ui.midi_zoom", json!({"y": (dy / 200.0).exp(), "anchor_y_px": p.y - roll.min.y}));
            }
            return;
        }
    }
    let swipe =
        |e: &egui::Event| matches!(e, egui::Event::MouseWheel { phase: egui::TouchPhase::Start, source: egui::MouseWheelSource::Trackpad, .. });
    let (now, moves, begins, pointer) = ui.input(|i| (i.time, i.smooth_scroll_delta.y != 0.0, i.events.iter().any(swipe), i.pointer.latest_pos()));
    let over_notes = ui.rect_contains_pointer(roll);
    // The run lasts while the wheel moves on and the pointer rests where it began: then the panel has moved the notes
    // under it. A pointer taken to the notes, or a new swipe, starts a run of its own. The momentum of the last swipe,
    // which has a start too, goes on with that.
    let rests = |at: egui::Pos2| pointer.is_some_and(|p| p.distance(at) <= POINTER_RESTS);
    app.midi.wheel_beside = app.midi.wheel_beside.filter(|&(last, at)| !begins && now - last <= 0.4 && rests(at));
    let notes_turn = over_notes && app.midi.wheel_beside.is_none();
    let v = app.midi.view;
    let mut to = serde_json::Map::new();
    // A clip shown whole has nowhere to go sideways, and leaves that to the panel.
    if v.x_zoom > 1.0 && (notes_turn || ui.rect_contains_pointer(vel)) {
        let dx = ui.ctx().input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.x));
        if dx != 0.0 {
            to.insert("left_tick".into(), json!(v.left_tick - f64::from(dx) / f64::from(v.px_per_tick().max(f32::MIN_POSITIVE))));
        }
    }
    if notes_turn {
        // The wheel is the notes' here: a panel that scrolls the whole editor stays still.
        let dy = ui.ctx().input_mut(|i| std::mem::take(&mut i.smooth_scroll_delta.y));
        if dy != 0.0 {
            to.insert("scroll".into(), json!(v.scroll - dy));
        }
    } else if moves && ui.rect_contains_pointer(full) && !ui.clip_rect().contains_rect(full) {
        let at = app.midi.wheel_beside.filter(|_| over_notes).map(|(_, at)| at).or(pointer);
        app.midi.wheel_beside = at.map(|at| (now, at));
    }
    if !to.is_empty() {
        let _ = app.run("ui.midi_view", Value::Object(to));
    }
}

/// The vertical zoom slider right of the roll: taller rows at the top.
fn row_height_slider(app: &mut SoundApp, ui: &mut Ui, strip: Rect) {
    let name = crate::localization::text("Vertical zoom");
    let mut h = app.midi.view.row_h;
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(strip).layout(egui::Layout::top_down(egui::Align::Center)));
    c.spacing_mut().slider_width = (strip.height() - 8.0).max(16.0);
    let r = crate::widgets::add_slider(&mut c, egui::Slider::new(&mut h, MIN_ROW_H..=MAX_ROW_H).vertical().show_value(false)).on_hover_text(name);
    r.widget_info(|| egui::WidgetInfo::slider(true, f64::from(h), name));
    if r.changed() {
        let _ = app.run("ui.midi_view", json!({"row_height": h}));
    }
}

/// The footer: a scroll bar along the clip under the roll and the horizontal zoom slider at the right.
fn footer(app: &mut SoundApp, ui: &mut Ui, foot: Rect, roll: Rect, cid: ClipId) {
    let t = Tokens::current();
    ui.painter().rect_filled(foot, 0.0, t.panel_bg2);
    let name = crate::localization::text("Horizontal zoom");
    // Like the vertical slider, it has no visible label: its tooltip and accessible name say which axis.
    let slider =
        Rect::from_min_max(pos2((foot.max.x - 4.0 - ZOOM_W - 140.0).max(roll.min.x), foot.min.y), pos2(foot.max.x - 4.0 - ZOOM_W, foot.max.y));
    let v = app.midi.view;
    let mut z = v.x_zoom;
    let mut c = ui.new_child(egui::UiBuilder::new().max_rect(slider).layout(egui::Layout::left_to_right(egui::Align::Center)));
    c.spacing_mut().slider_width = slider.width();
    let r =
        crate::widgets::add_slider(&mut c, egui::Slider::new(&mut z, 1.0..=v.max_x_zoom()).logarithmic(true).show_value(false)).on_hover_text(name);
    r.widget_info(|| egui::WidgetInfo::slider(true, f64::from(z), name));
    if r.changed() {
        let _ = app.run("ui.midi_view", json!({"x_zoom": z}));
    }
    // The scroll bar: its thumb is the part of the clip on screen. Drag the thumb, click either side of it
    // to page, or focus it (Tab) and use the arrows to step and Home / End to go to the clip's ends.
    let bar = Rect::from_min_max(pos2(roll.min.x, foot.min.y + 4.0), pos2(slider.min.x - 8.0, foot.max.y - 4.0));
    if bar.width() < 24.0 {
        return;
    }
    ui.painter().rect_filled(bar, 3.0, t.panel_bg);
    let (w, off, ticks_per_pt) = v.scroll_thumb(bar.width());
    let thumb = Rect::from_min_size(pos2(bar.min.x + off, bar.min.y), vec2(w, bar.height()));
    ui.painter().rect_filled(thumb, 3.0, t.text_dim);
    let resp = ui.interact(bar, ui.scope_id().with(("midi-time-scroll", cid.0)), Sense::click_and_drag());
    let percent = if v.x_zoom > 1.0 { v.left_tick / (v.len() - v.visible_ticks()) * 100.0 } else { 0.0 };
    resp.widget_info(|| egui::WidgetInfo {
        value: Some(percent),
        ..egui::WidgetInfo::labeled(egui::Role::ScrollBar, true, crate::localization::text("Time scroll"))
    });
    let page = v.visible_ticks();
    let mut to = None;
    if resp.dragged() {
        to = Some(v.left_tick + f64::from(resp.drag_delta().x) * ticks_per_pt);
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        if p.x < thumb.min.x {
            to = Some(v.left_tick - page);
        } else if p.x > thumb.max.x {
            to = Some(v.left_tick + page);
        }
    }
    if resp.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { horizontal_arrows: true, ..Default::default() }));
        crate::widgets::focus_ring(ui.painter(), bar);
        let (left, right, home, end) = ui.input(|i| {
            (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight), i.key_pressed(egui::Key::Home), i.key_pressed(egui::Key::End))
        });
        if left || right {
            to = Some(v.left_tick + if left { -page / 8.0 } else { page / 8.0 });
        } else if home || end {
            to = Some(if home { 0.0 } else { v.len() });
        }
    }
    if let Some(left) = to {
        let _ = app.run("ui.midi_view", json!({"left_tick": left}));
    }
}

/// The playhead's tick from the start of the clip shown, or `None` while it is outside the clip.
/// `position` and the clip's `start` and `end` are samples, compared before `ticks` converts them:
/// the clip plays from its start up to, not including, its end, and a sample just outside it can
/// round to the clip's first or last tick.
fn playhead_tick<S: PartialOrd + Copy>(position: S, (start, end): (S, S), ticks: impl Fn(S) -> i64) -> Option<i64> {
    (start <= position && position < end).then(|| ticks(position) - ticks(start))
}

/// The playhead's place in the clip as bar and beat, counted from 1 at the clip's start in 4/4 as
/// the roll's grid is.
fn playhead_text(tick: i64) -> String {
    let (bar_ticks, beat_ticks) = (TICKS_PER_QUARTER * 4, TICKS_PER_QUARTER);
    let (bar, beat) = (tick.div_euclid(bar_ticks) + 1, tick.rem_euclid(bar_ticks) / beat_ticks + 1);
    crate::localized_format!("Playhead at bar {bar}, beat {beat} of the clip", bar = bar, beat = beat)
}

/// The reference tracks shown behind `edited_track`'s clip.
fn shown_tracks(s: &Session, edited_track: TrackId) -> Vec<TrackId> {
    soundcraft_engine::cmd::midi_reference_tracks(s).into_iter().filter(|id| *id != edited_track).collect()
}

/// The `shown` tracks by name, or `None` when there are none.
fn reference_names(s: &Session, shown: &[TrackId]) -> Option<String> {
    let names: Vec<&str> = shown.iter().filter_map(|id| s.track(*id).map(|t| t.name.as_str())).collect();
    (!names.is_empty()).then(|| names.join(", "))
}

/// The height of the editor's title strip.
const HEADER_H: f32 = 28.0;
/// The space between the editor's title, the pattern menu and what comes after it.
const SWITCH_GAP: f32 = 12.0;

/// Each view's icon and its translated name.
fn view_icon_and_name(view: MidiEditorView) -> (&'static str, &'static str) {
    match view {
        MidiEditorView::PianoRoll => ("piano_keys", crate::localization::text("Piano roll")),
        MidiEditorView::StepGrid => ("drum", crate::localization::text("Step Sequencer")),
        MidiEditorView::Fretboard => ("guitar", crate::localization::text("Fretboard")),
    }
}

/// Say `words` through the editor's live region: the result or refusal of something the editor
/// ran, which the focused control does not show itself.
pub(super) fn announce(app: &mut SoundApp, words: String) {
    let count = app.midi.announcement.as_ref().map_or(0, |(n, _)| n + 1);
    app.midi.announcement = Some((count, words));
}

/// The editor's live region: a node carrying the last announcement, so a screen reader speaks it.
/// The words also reach the status line, which is what sighted users read. Each announcement gets a
/// node id the tree has not had, so a screen reader speaks the same words again when they repeat
/// (a live node whose text doesn't change raises no event).
fn live_region(app: &SoundApp, ui: &mut Ui, header: Rect) {
    let Some((count, words)) = app.midi.announcement.as_ref() else { return };
    let id = ui.scope_id().with(("midi_editor_announcement", count));
    ui.interact(Rect::from_min_size(header.min, vec2(1.0, 1.0)), id, Sense::hover());
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(egui::accesskit::Role::Label);
        node.set_label(words.as_str());
        // Some platforms speak a label node's value, not its name.
        node.set_value(words.as_str());
        node.set_live(egui::accesskit::Live::Polite);
    });
}

/// One icon radio button of the toolbar, in `r`: the view switch's and the tool palette's. It is
/// reported disabled when not `available`, yet keeps the focus and the click, so the command it
/// runs can say why it was refused; that is why it is drawn here rather than with the shared icon
/// button.
fn header_radio(ui: &mut Ui, r: Rect, key: (&str, &str), icon: &str, name: &str, on: bool, available: bool) -> egui::Response {
    let t = Tokens::current();
    let resp = ui.interact(r, ui.scope_id().with(key), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::RadioButton, available, on, name));
    let color = toolbar::paint_button(ui, r, on, available && resp.hovered(), resp.has_focus());
    let icon_rect = Rect::from_center_size(r.center(), vec2(toolbar::ICON, toolbar::ICON));
    crate::icons::draw(ui.painter(), icon_rect, icon, if available || on { color } else { t.text_dim });
    if !available {
        // A slash over the icon, so "not available" is not told by colour alone.
        ui.painter().line_segment([icon_rect.left_top(), icon_rect.right_bottom()], Stroke::new(1.2, t.text_dim));
    }
    resp.on_hover_text(name)
}

/// Each tool's icon and its translated name.
fn tool_icon_and_name(tool: MidiEditorTool) -> (&'static str, &'static str) {
    match tool {
        MidiEditorTool::Select => ("arrow", crate::localization::text("Select")),
        MidiEditorTool::Draw => ("pencil", crate::localization::text("Draw")),
        MidiEditorTool::Erase => ("eraser", crate::localization::text("Erase")),
    }
}

/// The empty state: a prompt that adds a clip on the selected MIDI track when clicked.
fn empty_state(app: &mut SoundApp, ui: &mut Ui, full: Rect, top: f32) {
    // With no roll on screen, its shortcuts go back to the Edit window.
    ui.ctx().data_mut(|d| d.remove::<Rect>(egui::Id::unique("soundcraft-midi-roll")));
    let t = Tokens::current();
    let track = {
        let s = app.engine.session();
        s.tracks.iter().find(|t| t.kind.is_midi() && s.edit.selected_tracks.contains(&t.id)).map(|t| (t.id, t.name.clone()))
    };
    let msg = match &track {
        Some((_, name)) => crate::localized_format!("Click to add a MIDI clip to {name} at the insertion point.", name = name),
        None => crate::localization::text("Select a MIDI clip (or a MIDI track) to edit its notes.").into(),
    };
    let body = Rect::from_min_max(pos2(full.min.x, top), full.max);
    ui.painter().text(body.center(), Align2::CENTER_CENTER, msg, regular(13.0), t.text_dim);
    if let Some((id, _)) = track
        && ui.interact(body, ui.scope_id().with("new_clip"), Sense::click()).clicked()
    {
        let sel = app.engine.session().edit.selection;
        if let Ok(v) = app.run("midi.new_clip", json!({"track": id.0, "start": sel.start, "end": sel.end})) {
            let _ = app.run("edit.select", json!({"clips": [v["clip"]]}));
        }
    }
}

/// The grid step in ticks, from the Edit window's grid value.
fn grid_ticks_of(app: &SoundApp) -> i64 {
    match app.engine.session().edit.grid {
        soundcraft_time::GridValue::Note { value, dotted, triplet } => {
            let mut g = value.ticks();
            if dotted {
                g = g * 3 / 2;
            }
            if triplet {
                g = g * 2 / 3;
            }
            g.max(1)
        }
        _ => TICKS_PER_QUARTER / 4,
    }
}

/// The Humanize popup under its toolbar button: the shared form, New Variation, and Apply on the
/// selected notes (or every note in the clip). While it is open it returns a live preview of what
/// Apply would do, computed by the command's own code without touching the session. Opening it
/// puts the focus on its first slider. Apply, or Escape (which discards the preview), closes it and
/// gives the focus back to the button if the keyboard or an assistive technology opened the popup;
/// opened with the mouse, no widget keeps the focus, so Space plays rather than reopening it.
fn humanize_popup(app: &mut SoundApp, button: &egui::Response, cid: ClipId) -> Option<Vec<soundcraft_midi::Note>> {
    use crate::dialogs::ops_windows::{apply_humanize, humanize_controls, humanize_params};
    let ctx = button.ctx.clone();
    let popup = egui::Popup::default_response_id(button);
    let was_open = egui::Popup::is_id_open(&ctx, popup);
    let opening = button.clicked() && !was_open;
    if opening {
        app.midi.humanize_error = None;
        // `clicked_by` sees only the pointer. A keyboard or assistive technology's click still gets
        // the focus back, though the latter never gave the button the focus.
        app.midi.humanize_refocus = !button.clicked_by(egui::PointerButton::Primary);
    }
    let preview = egui::Popup::from_toggle_button_response(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .accessible_name(crate::localization::text("Humanize"))
        .show(|ui| {
            ui.set_min_width(280.0);
            let selected = app.midi.selected.len();
            let heading = if selected == 0 {
                crate::localization::text("Humanize all notes in the clip").to_string()
            } else {
                match selected {
                    1 => crate::localization::text("Humanize 1 selected note").to_string(),
                    n => crate::localized_format!("Humanize {n} selected notes", n = n),
                }
            };
            ui.caption(egui::RichText::new(heading).strong());
            let first = humanize_controls(ui, &mut app.ops);
            if opening {
                first.request_focus();
            }
            let mut target = json!({"clip": cid.0});
            if selected > 0 {
                target["indices"] = json!(app.midi.selected);
            }
            let ready = humanize_params(&app.ops, None).is_some();
            let (variation, apply) = ui
                .horizontal(|ui| {
                    let apply = ui
                        .add_enabled_control(ready, crate::controls::Action::new(crate::localization::text("Apply")))
                        .on_disabled_hover_text(crate::localization::text("Set velocity, timing or duration above 0."));
                    let variation = ui
                        .add_enabled_control(ready, crate::controls::Action::new(crate::localization::text("New Variation")))
                        .on_hover_text(crate::localization::text("Try another random pattern with the same amounts"));
                    (variation, apply)
                })
                .inner;
            if variation.clicked() {
                app.ops.humanize_seed = app.ops.humanize_seed.wrapping_add(1);
            }
            if apply.clicked() {
                match apply_humanize(app, &ctx, Some(target.clone())) {
                    Ok(v) => {
                        // The engine re-sorts the notes: keep the humanized ones selected where they went.
                        if selected > 0 {
                            app.midi.selected = serde_json::from_value(v["indices"].clone()).unwrap_or_default();
                        }
                        egui::Popup::close_id(ui.ctx(), popup);
                        if app.midi.humanize_refocus {
                            button.request_focus();
                        }
                        return None;
                    }
                    Err(e) => app.midi.humanize_error = Some(e),
                }
            }
            if let Some(e) = &app.midi.humanize_error {
                ui.add(crate::controls::report_text(egui::RichText::new(crate::localization::error_text(e)).small().color(Tokens::current().rec)));
            }
            let p = humanize_params(&app.ops, Some(target))?;
            soundcraft_engine::cmd::humanize_preview(app.engine.session(), cid, &p).ok()
        })
        .and_then(|r| r.inner);
    if app.midi.humanize_refocus && was_open && !egui::Popup::is_id_open(&ctx, popup) && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        button.request_focus();
    }
    preview.filter(|_| egui::Popup::is_id_open(&ctx, popup))
}

/// The Select… popup under its toolbar button: the Select/Split Notes form for this clip, with
/// Select, Delete, Move to New Track and Copy to New Track. While it is open it says how many
/// notes match and returns them as a live preview, found by the command's own code without running
/// it; with no criterion on it previews nothing and its actions are off. Opened from the keyboard
/// or by an assistive technology, it puts the focus on its first checkbox, and an action that
/// succeeds, or Escape (which discards the preview), closes it and gives the focus back to the
/// button. Opened with the mouse, no widget takes the focus, so Space plays rather than ticking a
/// box or reopening the popup.
fn select_popup(app: &mut SoundApp, button: &egui::Response, cid: ClipId) -> Option<Vec<usize>> {
    use crate::dialogs::ops_windows::{run_select_split, select_split_actions, select_split_controls, select_split_params, select_split_refusal};
    use craft_ui::runtime::access::{Politeness, announce};
    let ctx = button.ctx.clone();
    let popup = egui::Popup::default_response_id(button);
    let was_open = egui::Popup::is_id_open(&ctx, popup);
    let opening = button.clicked() && !was_open;
    if opening {
        // `clicked_by` sees only the pointer. A keyboard or assistive technology's click still gets
        // the focus back, though the latter never gave the button the focus.
        app.midi.select_refocus = !button.clicked_by(egui::PointerButton::Primary);
    }
    let picked = egui::Popup::from_toggle_button_response(button)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .accessible_name(crate::localization::text("Select Notes"))
        .show(|ui| {
            ui.set_min_width(300.0);
            let first = select_split_controls(ui, &mut app.ops);
            if opening && app.midi.select_refocus {
                first.request_focus();
            }
            let session = app.engine.session();
            let total = match session.find_clip(cid).map(|(_, c)| &c.content) {
                Some(ClipContent::Midi { sequence }) => sequence.notes.len(),
                _ => 0,
            };
            let preview = match select_split_refusal(&app.ops) {
                Some(why) => Err(why),
                None => soundcraft_engine::cmd::select_split_preview(session, cid, &select_split_params(&app.ops, "select"))
                    .map_err(|e| crate::localization::error_text(&e.to_string())),
            };
            // A refusal is said, not shown as no match, and keeps the actions from running.
            let (said, disabled) = match &preview {
                Ok(picked) => {
                    let count = crate::localized_format!("Matching notes: {count} of {total}.", count = picked.len(), total = total);
                    (count, picked.is_empty().then(|| crate::localization::text("No notes match.").to_owned()))
                }
                Err(why) => (why.clone(), Some(why.clone())),
            };
            // The preview changes in the roll, away from the focus: say how many it picks.
            let said = ui.caption(said);
            ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
            if let Some(action) = select_split_actions(ui, disabled.as_deref()) {
                match run_select_split(app, action, Some(json!({"clips": [cid.0]}))) {
                    Ok(done) => {
                        // The notes changed or were selected away from the focus, and the popup
                        // that would show it closes.
                        announce(&ctx, done, Politeness::Polite);
                        // The window's last result no longer describes the notes.
                        app.ops.split_result.clear();
                        egui::Popup::close_id(&ctx, popup);
                        if app.midi.select_refocus {
                            button.request_focus();
                        }
                        return None;
                    }
                    Err(e) => announce(&ctx, e, Politeness::Polite),
                }
            }
            preview.ok()
        })
        .and_then(|r| r.inner);
    let open = egui::Popup::is_id_open(&ctx, popup);
    if app.midi.select_refocus && was_open && !open && ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        button.request_focus();
    }
    app.midi.select_open = open;
    picked.filter(|_| open)
}

/// What Reverse Notes, Invert Pitches, Double Length and Halve Length do, for their hover text. `None` for every other
/// command: these alone work on the selected notes or, with none selected, on the whole clip.
fn note_op_hint(id: &str) -> Option<&'static str> {
    match id {
        "event.reverse_notes" => Some(crate::localization::text(
            "Reverse the selected notes (or the whole clip). Polyphonic aftertouch moves with its note. The sustain pedal and other controllers stay where they are.",
        )),
        "event.invert_pitches" => {
            Some(crate::localization::text("Turn the selected notes (or the whole clip) upside down: the highest and lowest pitches swap"))
        }
        "event.double_length" => Some(crate::localization::text(
            "Make the selected notes (or the whole clip) take twice as long. Controller data, such as the sustain pedal, moves only with the whole clip.",
        )),
        "event.halve_length" => Some(crate::localization::text(
            "Make the selected notes (or the whole clip) take half as long. Controller data, such as the sustain pedal, moves only with the whole clip.",
        )),
        _ => None,
    }
}

/// What Double Length or Halve Length left undone, from the command's `reply`: locked clips it left unchanged, and
/// notes it moved to or past a clip's end, where they don't play. Double Length stops at the next clip on the
/// track, and the track's MIDI delay can carry a note past the end, so no cause is named.
pub(crate) fn scale_result_words(reply: &Value) -> Option<String> {
    let count = |key: &str| reply.get(key).and_then(Value::as_u64).filter(|&n| n > 0);
    let locked = count("skipped").map(|n| {
        if n == 1 {
            crate::localized_format!("1 locked clip was left unchanged")
        } else {
            crate::localized_format!("{count} locked clips were left unchanged", count = n)
        }
    });
    let past = count("past_end").map(|n| {
        if n == 1 {
            crate::localized_format!("1 note now starts past the clip's end and won't play")
        } else {
            crate::localized_format!("{count} notes now start past the clip's end and won't play", count = n)
        }
    });
    let said: Vec<String> = [locked, past].into_iter().flatten().collect();
    (!said.is_empty()).then(|| said.join(" · "))
}

/// The notes selected on the piano roll, as `{clip, indices}`, while it shows them. The Step Sequencer and the
/// fretboard don't, so a command run from there works on the whole clip.
pub(crate) fn selected_notes(app: &SoundApp) -> Option<Value> {
    let cid = app.midi.clip.filter(|_| !app.midi.selected.is_empty() && crate::shortcuts::midi_editor_drawn(app))?;
    (target_clip(app) == Some(cid)).then(|| json!({"clip": cid.0, "indices": app.midi.selected}))
}

/// Width of the strip that marks an in-scale row at the roll's left edge.
const SCALE_STRIP_W: f32 = 4.0;

/// Background rows, piano keys and the grid. With a scale, rows in it are tinted and marked by a
/// strip at the left edge, and the root's rows are underlined and named on their key.
fn draw_roll_background(painter: &egui::Painter, g: &Roll<'_>, scale: Option<KeyScale>) {
    let m = Tokens::current().midi;
    let Roll { roll, px_per_tick, len_ticks, grid_ticks, rows, row_h, left_tick, .. } = *g;
    // Background rows and keys.
    let top = g.pitch_at(roll.min.y);
    for r in 0..=rows + 1 {
        let pitch = top - r;
        let y = g.y_of(pitch);
        let row = Rect::from_min_size(pos2(roll.min.x, y), vec2(roll.width(), row_h));
        let fill = match scale {
            Some(k) if k.contains(pitch) => m.row_in_scale,
            Some(_) => m.row_out_scale,
            None if is_black(pitch) => m.row_black,
            None => m.row_white,
        };
        painter.rect_filled(row, 0.0, fill);
        if scale.is_some_and(|k| k.contains(pitch)) {
            painter.rect_filled(Rect::from_min_size(row.min, vec2(SCALE_STRIP_W, row_h)), 0.0, m.scale_mark);
        }
        painter.rect_filled(g.key_rect(pitch), 1.0, if is_black(pitch) { m.key_black } else { m.key_white });
        let root = scale.is_some_and(|k| k.is_root(pitch));
        if let Some(key) = u8::try_from(pitch).ok().filter(|p| *p < 128) {
            let ink = if is_black(pitch) { m.key_label_on_black } else { m.key_label };
            draw_key_text(painter, g, key, root, ink);
        }
        if pitch.rem_euclid(12) == 0 && (0..=127).contains(&pitch) {
            painter.line_segment([pos2(roll.min.x, y + row_h), pos2(roll.max.x, y + row_h)], Stroke::new(1.0, m.octave_line));
        }
    }
    // Root rows are underlined inside their own row, after every row is filled.
    if let Some(k) = scale {
        for r in 0..=rows + 1 {
            let pitch = top - r;
            if k.is_root(pitch) && (0..=127).contains(&pitch) {
                let y = g.y_of(pitch) + row_h - 1.0;
                painter.line_segment([pos2(roll.min.x, y), pos2(roll.max.x, y)], Stroke::new(2.0, m.scale_mark));
            }
        }
    }
    // Grid: the lines on screen only, clipped to the roll. Scrolled along the clip, the first line is the
    // grid step at or before `left_tick`, left of the roll's edge, and must not cross the keys.
    let painter = painter.with_clip_rect(roll);
    let step = grid_stride(grid_ticks, px_per_tick);
    let last = (left_tick + f64::from(roll.width()) / f64::from(px_per_tick.max(f32::MIN_POSITIVE))).ceil().min(len_ticks as f64) as i64;
    let mut tick = (left_tick.max(0.0) as i64 / step) * step;
    while tick <= last {
        let bar = tick % (TICKS_PER_QUARTER * 4) == 0;
        let x = g.x_of(tick);
        painter.line_segment([pos2(x, roll.min.y), pos2(x, roll.max.y)], Stroke::new(1.0, if bar { m.bar_line } else { m.grid_line }));
        tick = tick.saturating_add(step);
    }
}

/// The writing on a piano key: its name, and the note of a C or of the scale's `root`. Rows too low to read have none.
fn draw_key_text(painter: &egui::Painter, g: &Roll<'_>, key: u8, root: bool, ink: Color32) {
    if g.row_h < 7.0 {
        return;
    }
    let font = regular((g.row_h - 1.0).min(11.0));
    let mut room = g.key_rect(i32::from(key)).shrink2(vec2(3.0, 0.0));
    if key.is_multiple_of(12) || root {
        let note = painter.text(room.right_center(), Align2::RIGHT_CENTER, soundcraft_midi::note_name(key), font.clone(), ink);
        room.max.x = note.min.x - 3.0;
    }
    if let Some(name) = g.names.get(&key) {
        let name = crate::widgets::elided(painter, name, font, ink, room.width());
        painter.galley(pos2(room.min.x, room.center().y - name.size().y / 2.0), name, ink);
    }
}

/// Closest lines the grid draws, in points.
const MIN_GRID_PX: f32 = 4.0;

/// Ticks between grid lines: the grid when its lines are more than [`MIN_GRID_PX`] apart, else
/// as few common multiples of the grid and a bar as keep that spacing (so every line is a snap
/// position and falls on a bar). The lines drawn are then bounded by the roll's width, however long
/// the clip, instead of by its length.
fn grid_stride(grid_ticks: i64, px_per_tick: f32) -> i64 {
    let bar_ticks = TICKS_PER_QUARTER * 4;
    if grid_ticks as f32 * px_per_tick > MIN_GRID_PX {
        return grid_ticks.max(1);
    }
    let grid = grid_ticks.max(1);
    let (mut a, mut b) = (grid, bar_ticks);
    while b != 0 {
        (a, b) = (b, a % b);
    }
    let common = (grid / a).saturating_mul(bar_ticks);
    // `as` saturates a huge or NaN quotient; a zero `px_per_tick` gives one common multiple.
    let n = (MIN_GRID_PX / (common as f32 * px_per_tick)).ceil().max(1.0) as i64;
    common.saturating_mul(n)
}

/// A note's color by the setting `by`; `base` is the track's.
fn note_color(t: &Tokens, by: MidiNoteColor, n: &Note, base: Color32) -> Color32 {
    let of = |i: u8| t.midi_notes.get(usize::from(i)).copied().unwrap_or(base);
    match by {
        MidiNoteColor::Track => base,
        MidiNoteColor::Velocity => {
            let [a, b, c, d] = t.midi_velocity;
            let v = f32::from(n.velocity.min(127)) / 127.0 * 3.0;
            if v < 1.0 {
                a.lerp_to_gamma(b, v)
            } else if v < 2.0 {
                b.lerp_to_gamma(c, v - 1.0)
            } else {
                c.lerp_to_gamma(d, v - 2.0)
            }
        }
        MidiNoteColor::Pitch => of(n.pitch % 12),
        MidiNoteColor::Channel => of(n.channel),
    }
}

/// The notes, with a drag in progress applied.
fn draw_notes(app: &SoundApp, painter: &egui::Painter, g: &Roll<'_>, base: Color32) {
    let Roll { sequence, preview, grid_ticks, .. } = *g;
    let (t, color) = (Tokens::current(), MidiNoteColor::current(app.engine.session()));
    let m = t.midi;
    // A Humanize preview: outlines where the notes it moves or resizes are now.
    if let Some(preview) = preview {
        let ghost = Stroke::new(1.0, t.text_dim);
        for (n, p) in sequence.notes.iter().zip(preview) {
            if (n.start, n.length) != (p.start, p.length) {
                painter.rect_stroke(g.note_rect(n.start, n.length, i32::from(n.pitch)).shrink2(vec2(0.0, 1.0)), 2.0, ghost, StrokeKind::Inside);
            }
        }
    }
    // Notes.
    let drag = app.midi.drag.clone();
    // A move shifts every selected note by one delta, held back so the earliest stops at tick 0, as
    // the engine applies it: draw the notes where the release will put them.
    let move_dx = drag.as_ref().filter(|d| d.trim.is_none()).map_or(0, |d| shared_delta(&sequence.notes, &app.midi.selected, d.dx_ticks));
    let names = soundcraft_engine::cmd::midi_editor_note_names(app.engine.session());
    for (i, n) in preview.unwrap_or(&sequence.notes).iter().enumerate() {
        let (mut st, mut ln, mut p) = (n.start, n.length, i32::from(n.pitch));
        let sel = g.shows_selected(&app.midi.selected, i);
        let k = 0.45 + 0.55 * f32::from(n.velocity) / 127.0;
        let fill = if sel {
            m.note_selected
        } else if color != MidiNoteColor::Track {
            note_color(&t, color, n, base)
        } else {
            Color32::from_rgb((f32::from(base.r()) * k) as u8, (f32::from(base.g()) * k) as u8, (f32::from(base.b()) * k) as u8)
        };
        if let Some(d) = &drag
            && (d.index == i || (d.trim.is_none() && sel && app.midi.selected.contains(&d.index)))
        {
            match d.trim {
                Some(end) => (st, ln) = trimmed(st, ln, end, d.dx_ticks, grid_ticks, trim_room(&sequence.notes, i)),
                None => {
                    // A copy leaves the note where it is: draw it there, and the copy where it lands.
                    if d.copy {
                        painter.rect(g.note_body(st, ln, p), 2.0, fill, Stroke::new(1.0, m.note_outline), StrokeKind::Inside);
                    }
                    st = (st + move_dx).max(0);
                    p = i32::from(g.pitch_move(d).apply(n.pitch));
                }
            }
        }
        let r = g.note_body(st, ln, p);
        painter.rect(r, 2.0, fill, Stroke::new(1.0, m.note_outline), StrokeKind::Inside);
        let named = names && u8::try_from(p).is_ok_and(|pitch| draw_note_name(painter, r, pitch, fill));
        // Unlike pitch and velocity, nothing else in the roll tells the channel, so it is written too: after the name
        // on a note that shows one, where there is room for both.
        if color == MidiNoteColor::Channel && r.width() >= if named { 44.0 } else { 12.0 } {
            let (at, align) = if named {
                (r.right_center() - vec2(2.5, 0.0), Align2::RIGHT_CENTER)
            } else {
                (r.left_center() + vec2(2.5, 0.0), Align2::LEFT_CENTER)
            };
            painter.text(at, align, u16::from(n.channel) + 1, bold(7.0), t.text_on(fill));
        }
    }
}

/// Smallest text of a note's name, in points, and the space at each end of it.
const NAME_SIZE: f32 = 8.0;
const NAME_PAD: f32 = 3.0;

/// The text size of a note's name, or `None` for a note too low for one. A whole row has exactly the room, which a
/// scrolled position can round down by a hair.
fn name_size(note: Rect) -> Option<f32> {
    let size = note.height() + 1.0;
    (size > NAME_SIZE - 0.01).then_some(size.clamp(NAME_SIZE, 12.0))
}

/// The pitch name of a note at the left of what is seen of it, in black or white, whichever reads on
/// `fill`. A note too low or too narrow for the whole name shows none, so close notes stay clear. Whether it shows one.
fn draw_note_name(painter: &egui::Painter, note: Rect, pitch: u8, fill: Color32) -> bool {
    let Some(size) = name_size(note) else { return false };
    let seen = note.intersect(painter.clip_rect());
    if seen.width() < NAME_PAD * 2.0 || !seen.is_positive() {
        return false;
    }
    let ink = crate::mix_window::ink_on(fill);
    let name = painter.layout_no_wrap(soundcraft_midi::note_name(pitch), regular(size), ink);
    let fits = name.size().x + NAME_PAD * 2.0 <= seen.width();
    if fits {
        painter.with_clip_rect(seen).galley(pos2(seen.min.x + NAME_PAD, note.center().y - name.size().y / 2.0), name, ink);
    }
    fits
}

/// `dx` ticks for the `selected` notes as one move shifts them: held back so the earliest selected
/// note stops at tick 0 and the notes keep their spacing (`midi.notes_move` does the same).
fn shared_delta(notes: &[soundcraft_midi::Note], selected: &[usize], dx: i64) -> i64 {
    selected.iter().filter_map(|&i| notes.get(i)).map(|n| n.start).min().map_or(dx, |earliest| dx.max(earliest.saturating_neg().min(0)))
}

/// Whether a copy drag of the selection by `dx` ticks and `by` in pitch adds any note, as the
/// engine adds them: a copy held back at tick 0 or at the pitch range's edges onto its own note, or
/// one that starts at or past the clip's end (`len_ticks`), is left out.
fn moves_any(notes: &[soundcraft_midi::Note], selected: &[usize], dx: i64, by: PitchMove, len_ticks: i64) -> bool {
    let dx = shared_delta(notes, selected, dx);
    selected.iter().filter_map(|&i| notes.get(i)).any(|n| (dx != 0 || by.apply(n.pitch) != n.pitch) && n.start.saturating_add(dx).max(0) < len_ticks)
}

/// Pointer interaction on the roll: note and band selection, drags and clicks.
fn note_pointer(
    app: &mut SoundApp,
    ui: &mut Ui,
    g: &Roll<'_>,
    (track, cid): (TrackId, ClipId),
    tool: MidiEditorTool,
    edit_pencil: bool,
    (label, playhead): (&str, Option<i64>),
) {
    let Roll { sequence, roll, px_per_tick, grid_ticks, .. } = *g;
    // Interaction.
    // With notes, the one the keyboard is on is the Tab stop.
    let sense = if sequence.notes.is_empty() { Sense::click_and_drag() } else { Sense::CLICK | Sense::DRAG };
    let resp = ui.interact(roll, roll_focus::roll_id(ui, cid), sense);
    note_actions::menu(app, &resp, g, cid);
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::Role::Canvas, true, label);
        // The playhead is state of the roll, read from its node; it is never announced.
        info.current_text_value = playhead.map(playhead_text);
        info
    });
    // The roll shows the Select… popup's preview in place of the selection, so a drag or a band
    // would act on notes it does not show as selected. A click closes the popup first.
    if app.midi.select_open {
        app.midi.drag = None;
        app.midi.band = None;
        app.midi.pressed = None;
        app.midi.erasing = None;
        return;
    }
    if tool == MidiEditorTool::Erase {
        // The tool changed during a Select move, trim or box: drop it, so it can't be committed later.
        app.midi.drag = None;
        app.midi.band = None;
        app.midi.pressed = None;
        erase_pointer(app, ui, g, cid, &resp);
        return;
    }
    // The tool changed (by a command, say) during an Erase drag: drop it.
    app.midi.erasing = None;
    let pencil = edit_pencil || tool == MidiEditorTool::Draw;
    // A drag starts only once the pointer has moved past egui's drag threshold, by when it may have
    // left a narrow note or its trim zone: hit-test where the button went down, not where it is now.
    if resp.drag_started()
        && let Some(p) = ui.input(|i| i.pointer.press_origin()).or_else(|| resp.interact_pointer_pos())
    {
        if let Some((i, trim)) = g.hit(p) {
            if !app.midi.selected.contains(&i) {
                app.midi.selected = vec![i];
            }
            app.midi.drag = Some(NoteDrag { index: i, trim, start: p, dx_ticks: 0, dy_semi: 0, pointer_pitch: g.pitch_at(p.y), copy: false });
        } else {
            app.midi.band = Some(p);
        }
    }
    // A drag that ended while the editor was hidden was never released here.
    if !resp.dragged() && !resp.drag_stopped() {
        app.midi.drag = None;
        app.midi.band = None;
    }
    // Rubber-band selection on empty space.
    if let (Some(a), Some(b)) = (app.midi.band, ui.ctx().pointer_interact_pos()) {
        let band = Rect::from_two_pos(a, b);
        let accent = Tokens::current().accent;
        ui.painter().rect(band, 0.0, accent.gamma_multiply(0.16), Stroke::new(1.0, accent), StrokeKind::Inside);
        if resp.drag_stopped() {
            app.midi.selected = sequence
                .notes
                .iter()
                .enumerate()
                .filter(|(_, n)| {
                    let r = Rect::from_min_max(
                        pos2(g.x_of(n.start), g.y_of(i32::from(n.pitch))),
                        pos2(g.x_of(n.start + n.length), g.y_of(i32::from(n.pitch)) + g.row_h),
                    );
                    r.intersects(band)
                })
                .map(|(i, _)| i)
                .collect();
            app.midi.band = None;
        }
    }
    if resp.dragged()
        && let (Some(d), Some(p)) = (&mut app.midi.drag, resp.interact_pointer_pos())
    {
        d.dx_ticks = g.snap((p.x - d.start.x) / px_per_tick);
        d.dy_semi = -((p.y - d.start.y) / g.row_h).round() as i64;
        d.pointer_pitch = g.pitch_at(p.y);
        d.copy = ui.input(|i| i.modifiers.alt);
    }
    // egui ends the drag on Escape as on a release: drop it first, so it isn't committed.
    if app.midi.drag.is_some() && crate::framework::escape_pressed(ui.ctx()) {
        app.midi.drag = None;
    }
    if resp.drag_stopped()
        && let Some(d) = app.midi.drag.take()
    {
        if let Some(end) = d.trim {
            if let Some(n) = sequence.notes.get(d.index)
                && d.dx_ticks != 0
            {
                let (start, length) = trimmed(n.start, n.length, end, d.dx_ticks, grid_ticks, trim_room(&sequence.notes, d.index));
                // A trim held back by a neighbour changes nothing: no command, so no empty undo step.
                if (start, length) != (n.start, n.length) {
                    let others: Vec<_> =
                        app.midi.selected.iter().filter(|&&i| i != d.index).filter_map(|&i| sequence.notes.get(i).copied()).collect();
                    // One command, so a start trim (which moves both fields) is one undo step. The
                    // engine re-sorts the notes: find the selected ones again.
                    let edited =
                        app.run_note_edit("midi.note_edit", json!({"clip": cid.0, "index": d.index, "start_ticks": start, "length_ticks": length}));
                    let at = edited.ok().and_then(|v| v["index"].as_u64()).and_then(|i| usize::try_from(i).ok());
                    app.midi.selected = match (at, app.engine.session().find_clip(cid).map(|(_, c)| &c.content)) {
                        (Some(at), Some(ClipContent::Midi { sequence })) => reselected(&sequence.notes, &others, at),
                        _ => Vec::new(),
                    };
                }
            }
        } else {
            let by = g.pitch_move(&d);
            let mut p = by.params(cid, &app.midi.selected, d.dx_ticks);
            // Alt as it is on release decides: the frame that ends a drag is not a dragged frame.
            if ui.input(|i| i.modifiers.alt) {
                // A copy drag that moves nothing sends no command, so no empty undo step.
                if moves_any(&sequence.notes, &app.midi.selected, d.dx_ticks, by, g.len_ticks) {
                    p["copy"] = json!(true);
                    let copied = app.run("midi.notes_move", p);
                    // The copies become the selection, at their indices after the engine's re-sort.
                    app.midi.selected = copied.ok().and_then(|v| serde_json::from_value(v["indices"].clone()).ok()).unwrap_or_default();
                }
            } else if d.dx_ticks != 0 || !by.is_none() {
                let _ = app.run_note_edit("midi.notes_move", p);
                app.midi.selected.clear();
            }
        }
    }
    note_sound(app, ui, g, track, &resp);
    trim_feedback(app, ui, g, &resp);
    if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos()
    {
        match g.hit(p) {
            Some((i, _)) => {
                if ui.input(|x| x.modifiers.shift) {
                    if !app.midi.selected.contains(&i) {
                        app.midi.selected.push(i);
                    }
                } else {
                    app.midi.selected = vec![i];
                }
            }
            None if pencil => {
                let pitch = g.pitch_at(p.y).clamp(0, 127);
                let length = MidiNoteLength::current(app.engine.session()).ticks().unwrap_or(grid_ticks);
                let start = (g.tick_at(p.x).max(0.0) as i64 / grid_ticks) * grid_ticks;
                let _ = app.run(
                    "midi.note_add",
                    json!({"clip": cid.0, "pitch": pitch, "start_ticks": start.max(0), "length_ticks": length, "velocity": 100, "to_scale": g.scale_snap.is_some()}),
                );
                app.midi.selected.clear();
            }
            None => {
                app.midi.selected.clear();
                let s = app.engine.session();
                if let Some((_, clip)) = s.find_clip(cid) {
                    let sr = s.sample_rate;
                    let position = g.start_tick + g.tick_at_x(p.x);
                    let tick = position.floor() as i64;
                    // Interpolate between ticks so Slip can place the cursor at sample precision.
                    let left = s.tempo.tick_to_samples(tick, sr);
                    let right = s.tempo.tick_to_samples(tick.saturating_add(1), sr);
                    let at = left.saturating_add(((right - left) as f64 * position.fract()).round() as i64);
                    let snap = s.edit.edit_mode.is_grid() || s.edit.flag(soundcraft_engine::edit::SNAP_TO_GRID);
                    let at = if snap { s.snap_to_grid(at) } else { at }.clamp(clip.start, clip.end().max(clip.start));
                    // Pin a track-selected target without changing the selected tracks or
                    // recording an intermediate selection for Restore Last Selection.
                    let mut clips: Vec<_> = s.edit.selected_clips.iter().map(|id| id.0).collect();
                    if !s.edit.selected_clips.contains(&cid) {
                        clips.push(cid.0);
                    }
                    let _ = app.run("edit.select", json!({"start": at, "clips": clips, "keep_clips": true}));
                }
            }
        }
    }
}

/// A held drag names its note by index, which an edit from the keyboard would make stale. The
/// roll starts drags with any button, so any held button counts.
fn note_drag_held(app: &SoundApp, ui: &Ui) -> bool {
    app.midi.drag.is_some() && ui.input(|i| i.pointer.any_down())
}

/// Whether the roll's note keys are off: a widget other than the roll has the keyboard, a popup is open, a note drag is
/// held, or the notes are behind Preferences, a dialog that holds back the shortcuts, or a modal.
fn note_keys_held(app: &SoundApp, ui: &Ui) -> bool {
    (crate::framework::widget_has_keyboard(ui.ctx()) && !roll_focus::has_keyboard(ui.ctx()))
        // A popup (the Humanize popup or an edit menu, say) has the keys, even once its widget lost the focus.
        || crate::framework::any_popup_open(ui.ctx())
        || note_drag_held(app, ui)
        || crate::shortcuts::shortcuts_held(app)
        || app.midi.keys_elsewhere
        || crate::shortcuts::keys_are_elsewhere(app)
        || crate::framework::modal_open(ui.ctx())
}

/// A note pressed in the roll sounds, at its velocity, until the button goes up. Dragged up or down,
/// it sounds each new pitch it reaches. One deleted or changed meanwhile stays silent until a new
/// press.
fn note_sound(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, track: TrackId, resp: &egui::Response) {
    let (went_down, origin) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.press_origin()));
    if went_down {
        app.midi.pressed = None;
        if resp.is_pointer_button_down_on()
            && let Some(n) = origin.and_then(|p| g.hit(p)).and_then(|(i, _)| g.sequence.notes.get(i))
        {
            app.midi.pressed = Some(*n);
            audition::press(app, track, n.pitch, n.velocity);
        } else if resp.clicked()
            && let Some(n) = resp.interact_pointer_pos().and_then(|p| g.hit(p)).and_then(|(i, _)| g.sequence.notes.get(i))
        {
            // A press and release in one frame: there is no holding it, so it sounds for a moment.
            audition::tap(app, track, n.pitch, n.velocity);
        }
        return;
    }
    let Some(n) = app.midi.pressed else { return };
    if !resp.is_pointer_button_down_on() || !g.sequence.notes.contains(&n) {
        app.midi.pressed = None;
        return;
    }
    // Where the drag would put the note now, as it is drawn; a trim leaves its pitch as it is.
    let pitch = app.midi.drag.as_ref().filter(|d| d.trim.is_none()).map_or(n.pitch, |d| g.pitch_move(d).apply(n.pitch));
    audition::follow(app, track, pitch, n.velocity);
}

/// End an Erase drag whose marked notes can no longer be trusted because the clip changed under
/// it, and say so when it had marked any: the release erases nothing.
fn drop_erase_drag(app: &mut SoundApp) {
    if app.midi.erasing.take().is_some_and(|drag| !drag.notes.is_empty()) {
        say_erase_dropped(app);
    }
}

/// [`drop_erase_drag`], if the clip's notes are no longer what they were in `before`.
pub(crate) fn drop_erase_if_changed(app: &mut SoundApp, before: &Session) {
    let Some(id) = app.midi.clip else { return };
    if clip_notes(before, id) != clip_notes(app.engine.session(), id) {
        drop_erase_drag(app);
    }
}

/// Tell the user, on the status line and to screen readers, that an Erase drag was dropped.
fn say_erase_dropped(app: &mut SoundApp) {
    let words = crate::localization::text("The notes changed during the drag; nothing was erased").to_string();
    app.ui.status.clone_from(&words);
    announce(app, words);
}

/// The Erase tool: a click deletes the note under the pointer; a drag marks every note it crosses
/// and deletes them all when it ends, as one undo step. Escape drops the drag without deleting. If
/// the clip changes during the drag (an undo, a command from elsewhere), the notes it marked may
/// have moved, so it is dropped and nothing is deleted.
fn erase_pointer(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId, resp: &egui::Response) {
    if resp.drag_started() {
        // A drag is reported only past egui's threshold: start from where the button went down.
        let origin = ui.input(|i| i.pointer.press_origin()).or(resp.interact_pointer_pos());
        app.midi.erasing = origin.map(|last| EraseDrag { notes: Vec::new(), last });
    }
    // A drag that ended while the editor wasn't drawn (hidden mid-drag, say) was never released here:
    // drop it rather than keep its marks.
    if app.midi.erasing.is_some() && !resp.dragged() && !resp.drag_stopped() {
        app.midi.erasing = None;
    }
    if let Some(drag) = &app.midi.erasing
        && drag.notes.iter().any(|(i, n)| g.sequence.notes.get(*i) != Some(n))
    {
        drop_erase_drag(app);
    }
    // The last stretch is taken on the frame the button comes up too.
    if (resp.dragged() || resp.drag_stopped())
        && let Some(drag) = app.midi.erasing.as_mut()
        && let Some(to) = resp.interact_pointer_pos().or_else(|| ui.input(|i| i.pointer.latest_pos()))
    {
        // Every note whose rectangle the path from the last frame crosses, inside the roll.
        if let Some((from, to)) = clip_segment(drag.last, to, g.roll) {
            for (i, n) in g.sequence.notes.iter().enumerate() {
                let r = g.note_rect(n.start, n.length, i32::from(n.pitch));
                if clip_segment(from, to, r).is_some() && !drag.notes.iter().any(|(j, _)| *j == i) {
                    drag.notes.push((i, *n));
                }
            }
        }
        drag.last = to;
    }
    if app.midi.erasing.is_some() && crate::framework::escape_pressed(ui.ctx()) {
        app.midi.erasing = None;
    }
    let t = Tokens::current();
    let painter = ui.painter().with_clip_rect(g.roll);
    for (_, n) in app.midi.erasing.iter().flat_map(|d| &d.notes) {
        painter.rect_stroke(g.note_rect(n.start, n.length, i32::from(n.pitch)), 0.0, Stroke::new(2.0, t.rec), StrokeKind::Outside);
    }
    let gone: Vec<usize> = if resp.drag_stopped() {
        app.midi.erasing.take().map(|d| d.notes.into_iter().map(|(i, _)| i).collect()).unwrap_or_default()
    } else if resp.clicked() {
        resp.interact_pointer_pos().and_then(|p| g.hit(p)).map(|(i, _)| vec![i]).unwrap_or_default()
    } else {
        Vec::new()
    };
    if !gone.is_empty() && app.run_note_edit("midi.note_delete", json!({"clip": cid.0, "indices": gone})).is_ok() {
        app.midi.selected.clear();
    }
}

/// The part of the segment `a`–`b` inside `r`, if any (Liang–Barsky clipping).
fn clip_segment(a: egui::Pos2, b: egui::Pos2, r: Rect) -> Option<(egui::Pos2, egui::Pos2)> {
    let d = b - a;
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [(-d.x, a.x - r.min.x), (d.x, r.max.x - a.x), (-d.y, a.y - r.min.y), (d.y, r.max.y - a.y)] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                t0 = t0.max(t);
            } else {
                t1 = t1.min(t);
            }
            if t0 > t1 {
                return None;
            }
        }
    }
    Some((a + d * t0, a + d * t1))
}

/// Over a note's trim zone, and through a trim drag, the pointer becomes a horizontal resize
/// cursor and a bracket marks the end being trimmed. The bracket's shape, not only its colour, says
/// which end it is.
fn trim_feedback(app: &SoundApp, ui: &Ui, g: &Roll<'_>, resp: &egui::Response) {
    let target = match &app.midi.drag {
        Some(d) => d.trim.map(|end| (d.index, end, d.dx_ticks)),
        None if app.midi.band.is_none() => resp.hover_pos().and_then(|p| g.hit(p)).and_then(|(i, end)| Some((i, end?, 0))),
        None => None,
    };
    let Some((i, end, dx)) = target else { return };
    let Some(n) = g.sequence.notes.get(i) else { return };
    ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
    let (start, length) = trimmed(n.start, n.length, end, dx, g.grid_ticks, trim_room(&g.sequence.notes, i));
    let r = g.note_rect(start, length, i32::from(n.pitch));
    // A square bracket on the end, its arms pointing into the note: `[` on the start, `]` on the end.
    let (x, inward) = match end {
        NoteEnd::Start => (r.min.x, 1.0),
        NoteEnd::End => (r.max.x, -1.0),
    };
    let arm = (4.0f32).min(r.width() / 2.0) * inward;
    let (top, bottom) = (r.min.y - 1.0, r.max.y + 1.0);
    let points = vec![pos2(x + arm, top), pos2(x, top), pos2(x, bottom), pos2(x + arm, bottom)];
    let t = Tokens::current();
    let painter = ui.painter().with_clip_rect(g.roll);
    // A halo in the window background keeps the bracket visible on light and dark notes alike.
    painter.add(Shape::line(points.clone(), Stroke::new(4.0, t.window_bg)));
    painter.add(Shape::line(points, Stroke::new(2.0, t.text)));
}

/// The piano keys left of the roll. Pressing one sounds its note on the track's instrument until the
/// button goes up or the pointer leaves the keys; sliding to another key plays that one instead.
/// The pointer does not give them the keyboard, which stays with the roll and the transport. They
/// are one stop in the Tab order: with the focus, Up and Down (Shift: an octave) choose a key, which
/// is announced, and Enter or Space sounds it for a moment. The key that sounds is lit, so the sound is
/// not the only sign that it played. Their menu, by a right-click or Shift+F10, names the chosen key.
fn piano_keys(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, track: TrackId, scale: Option<KeyScale>) {
    let t = Tokens::current();
    let id = ui.scope_id().with("midi_piano_keys");
    let cursor = app.midi.key.unwrap_or(60);
    let resp = ui.interact(g.keys, id, Sense::click_and_drag());
    let named = |key: u8| key_label(g.names.get(&key).map(String::as_str), key);
    let name = crate::localized_format!("Piano keys, {key}: press a key, or use Up, Down and Enter, to hear it", key = named(cursor));
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    if resp.has_focus() {
        // Up and Down choose a key here; they do not move egui's focus to another widget.
        let filter = egui::EventFilter { vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(id, filter));
        // Shift first: a plain binding also takes the key with Shift held (egui matches Shift
        // loosely), so Shift+Up would move a semitone.
        let moves = [
            (Modifiers::SHIFT, Key::ArrowUp, 12),
            (Modifiers::SHIFT, Key::ArrowDown, -12),
            (Modifiers::NONE, Key::ArrowUp, 1),
            (Modifiers::NONE, Key::ArrowDown, -1),
        ];
        if let Some(step) = moves.into_iter().find(|(m, k, _)| ui.input_mut(|i| i.consume_key(*m, *k))).map(|(.., step)| step) {
            let next = (i32::from(cursor) + step).clamp(0, 127);
            app.midi.key = u8::try_from(next).ok();
            // Keep the chosen key in view.
            let y = g.y_of(next);
            if y < g.roll.min.y {
                app.midi.view.scroll -= g.roll.min.y - y;
            } else if y + g.row_h > g.roll.max.y {
                app.midi.view.scroll += y + g.row_h - g.roll.max.y;
            }
            announce(app, named(u8::try_from(next).unwrap_or(60)));
        }
    }
    // The pointer holds a key while the primary button is down on the keys and the pointer is over them.
    if resp.is_pointer_button_down_on()
        && ui.input(|i| i.pointer.primary_down())
        && let Some(p) = resp.interact_pointer_pos().filter(|p| g.keys.contains(*p))
        && let Ok(pitch) = u8::try_from(g.pitch_at(p.y).clamp(0, 127))
    {
        app.midi.key = Some(pitch);
        audition::hold(app, track, pitch);
    } else if resp.clicked() && !resp.clicked_by(PointerButton::Primary) {
        // Enter or Space on the focused keys; right behind Shift+F10 it is for the menu.
        if !crate::widgets::context_menu_by_key(&resp) {
            audition::tap(app, track, cursor, 100);
        }
    } else if resp.clicked()
        && let Some(p) = resp.interact_pointer_pos().filter(|p| g.keys.contains(*p))
        && let Ok(pitch) = u8::try_from(g.pitch_at(p.y).clamp(0, 127))
    {
        // A press and release in one frame: no pass held the key, so the click sounds it.
        app.midi.key = Some(pitch);
        audition::clicked(app, track, pitch);
    } else if resp.secondary_clicked()
        && let Some(p) = resp.interact_pointer_pos().filter(|p| g.keys.contains(*p))
    {
        app.midi.key = u8::try_from(g.pitch_at(p.y).clamp(0, 127)).ok();
    }
    let chosen = g.key_rect(i32::from(app.midi.key.unwrap_or(60)));
    // The keyboard opens the menu beside the chosen key, or at the end of the keys where that one is out of sight.
    let beside = Rect::from_center_size(g.keys.clamp(chosen.center()), chosen.size());
    crate::widgets::context_menu(&resp.clone().with_new_rect(beside), app.dialogs.open.is_none(), |ui| key_menu(app, ui, g.names, track, resp.id));
    // Light the key that sounds, and ring the chosen one while the keys have the focus.
    let painter = ui.painter().with_clip_rect(g.keys);
    if let Some(pitch) = app.midi.audition.sounding(track) {
        painter.rect_filled(g.key_rect(i32::from(pitch)), 1.0, t.mode_on);
        let root = scale.is_some_and(|k| k.is_root(i32::from(pitch)));
        draw_key_text(&painter, g, pitch, root, t.mode_on_text);
    }
    if resp.has_focus() {
        // The ring is drawn outside its rect: here on the key's edge, off the writing, so also a point above the top key.
        // The panel's border covers the first point of the keys on the left.
        let painter = ui.painter().with_clip_rect(g.keys.with_min_y(g.keys.min.y - 1.0));
        // A low row's key is inset by less, so the ring's rect stays upright.
        let inset = 2.0f32.min(chosen.height() / 2.0);
        crate::widgets::focus_ring(&painter, Rect::from_min_max(chosen.min + vec2(4.0, inset), chosen.max - vec2(2.0, inset)));
    }
}

/// A key's note, after its name if it has one: "Kick (C1)".
pub(super) fn key_label(name: Option<&str>, key: u8) -> String {
    let note = soundcraft_midi::note_name(key);
    name.map_or_else(|| note.clone(), |name| format!("{name} ({note})"))
}

/// The menu of the chosen piano key: its name, and those of all the keys of `track`. The name dialog gives the focus
/// back to `keys` only after a choice by keyboard: after a click, Space must still play.
fn key_menu(app: &mut SoundApp, ui: &mut Ui, names: &BTreeMap<u8, String>, track: TrackId, keys: egui::Id) {
    let key = app.midi.key.unwrap_or(60);
    let note = soundcraft_midi::note_name(key);
    let name = ui.action(crate::localized_format!("Name {key}…", key = note));
    if name.clicked() {
        app.dialogs.open_name_key(track, key, names.get(&key).map_or("", String::as_str));
        if !name.clicked_by(PointerButton::Primary) {
            app.dialogs.return_focus_to(keys);
        }
        ui.close();
    }
    let of_one = (crate::localized_format!("Clear Name of {key}", key = note), names.contains_key(&key), json!({"names": {key.to_string(): null}}));
    let of_all = [
        (crate::localization::text("Add General MIDI Drum Names").to_owned(), true, json!({"general_midi": true})),
        (crate::localization::text("Clear All Key Names").to_owned(), !names.is_empty(), json!({"clear": true})),
    ];
    for (i, (label, enabled, mut params)) in std::iter::once(of_one).chain(of_all).enumerate() {
        if i == 1 {
            ui.rule();
        }
        if ui.add_enabled(enabled, crate::controls::Action::new(&label)).clicked() {
            ui.close();
            params["track"] = json!(track);
            if app.run("midi.key_names", params).is_ok() {
                announce(app, crate::localized_format!("Done: {action}", action = label));
            }
        }
    }
}

/// Whether Cmd+A was pressed, unless the person gave it to another command.
fn select_all_pressed(ui: &Ui) -> bool {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    crate::keymap::keeps_default("edit.select_all") && ui.input(|i| pressed_for_itself(i, Key::A, mac, |m| m.command).is_some())
}

/// What the plain arrows ask for, as ticks and a move in pitch: they transpose (Shift = octave) and move by the grid.
/// With Snap to Scale, Up and Down go by a step of the scale; Shift still by an octave.
fn nudge_pressed(ui: &Ui, g: &Roll<'_>) -> Option<(i64, PitchMove)> {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    ui.input(|i| {
        let press = |key, fits: fn(Modifiers) -> bool| pressed_for_itself(i, key, mac, fits);
        let arrow = |m: Modifiers| !m.alt && !m.command && !m.ctrl;
        let plain = |m: Modifiers| m.is_none();
        let step = |m: Modifiers| -> i64 { if m.shift { 12 } else { 1 } };
        let semitones = press(Key::ArrowUp, arrow).map(step).or(press(Key::ArrowDown, arrow).map(|m| -step(m))).unwrap_or(0);
        let ticks = if press(Key::ArrowRight, plain).is_some() {
            g.grid_ticks
        } else if press(Key::ArrowLeft, plain).is_some() {
            -g.grid_ticks
        } else {
            0
        };
        let by = match g.scale_snap {
            Some(k) if semitones.abs() == 1 => PitchMove::Steps(k, semitones),
            _ => PitchMove::Semitones(semitones),
        };
        (!by.is_none() || ticks != 0).then_some((ticks, by))
    })
}

/// Whether plain Delete or Backspace was pressed, unless the person gave it to a command other than Clear: Shift+Delete is
/// Windows' Cut chord (#1473). A held one counts once, or it would go on through the notes after the one it was pressed for.
fn delete_pressed(ui: &Ui) -> bool {
    let mac = ui.ctx().os() == egui::os::OperatingSystem::Mac;
    ui.input(|i| i.events.iter().filter_map(Press::of).any(|(press, repeat)| !repeat && deletes_notes(press, mac)))
}

/// Move the notes at `indices` and select them where they went: the engine re-sorts the notes, so the selection never
/// points at other notes and the arrows can keep nudging it.
fn move_notes(app: &mut SoundApp, cid: ClipId, indices: &[usize], ticks: i64, by: PitchMove) -> Result<Value, String> {
    let moved = app.run_note_edit("midi.notes_move", by.params(cid, indices, ticks));
    app.midi.selected = moved.as_ref().ok().and_then(|v| serde_json::from_value(v["indices"].clone()).ok()).unwrap_or_default();
    moved
}

/// The keys while nothing has the keyboard: select all and the arrows with the pointer over the roll, and Delete.
fn note_keys(app: &mut SoundApp, ui: &Ui, g: &Roll<'_>, cid: ClipId) {
    // The roll reads raw key events before egui draws a modal in the same frame.
    if app.dialogs.batch_rename_open() || note_keys_held(app, ui) {
        return;
    }
    // The held drag names its note by index, which a nudge or a Delete would shift to another note (#2849).
    let held = app.midi.drag.is_some();
    if ui.rect_contains_pointer(g.roll) {
        if select_all_pressed(ui) {
            app.midi.selected = (0..g.sequence.notes.len()).collect();
        }
        if let Some((ticks, by)) = nudge_pressed(ui, g)
            && !app.midi.selected.is_empty()
            && !held
        {
            let _ = move_notes(app, cid, &app.midi.selected.clone(), ticks, by);
        }
    }
    if !app.midi.selected.is_empty() && !held && delete_pressed(ui) {
        let _ = app.run_note_edit("midi.note_delete", json!({"clip": cid.0, "indices": app.midi.selected}));
        app.midi.selected.clear();
    }
}

/// The velocity lane under the roll.
fn velocity_lane(app: &mut SoundApp, ui: &mut Ui, g: &Roll<'_>, cid: ClipId, base: Color32, label_x: f32) {
    let Roll { sequence, preview, vel, .. } = *g;
    let t = Tokens::current();
    // Velocity lane.
    ui.painter().rect_filled(vel, 0.0, t.midi.lane_bg);
    ui.painter().text(pos2(label_x, vel.center().y), Align2::LEFT_CENTER, crate::localization::text("Velocity"), regular(10.0), t.text_dim);
    let color = MidiNoteColor::current(app.engine.session());
    // Not a Tab stop, as no key works in it: each note's name says its velocity, and the toolbar's buttons change it.
    let vresp = ui.interact(vel, ui.scope_id().with(("vel", cid.0)), Sense::CLICK | Sense::DRAG);
    vresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, crate::localization::text("Velocity")));
    let painter = ui.painter().with_clip_rect(vel);
    let height = |v: u8| (vel.height() - 4.0) * f32::from(v) / 127.0;
    // A Humanize preview: a ring where each velocity it changes is now.
    if let Some(preview) = preview {
        for (n, p) in sequence.notes.iter().zip(preview) {
            if n.velocity != p.velocity {
                let x = g.x_of(p.start);
                if x < vel.min.x - 4.0 || x > vel.max.x + 4.0 {
                    continue;
                }
                let at = pos2(x + 1.0, vel.max.y - 2.0 - height(n.velocity));
                painter.circle_stroke(at, 2.5, Stroke::new(1.0, t.text_dim));
            }
        }
    }
    // Each mark sits on an outline, as the notes do, so a track colour close to the lane's
    // (most of them on the light lane) still shows.
    let outline = |fill: Color32| {
        let [r, g, b, a] = craft_theme::identifiable_outline(t.midi.note_outline.into(), fill.into(), &[t.midi.lane_bg.into()], false).0;
        Color32::from_rgba_unmultiplied(r, g, b, a)
    };
    let (base_outline, selected_outline) = (outline(base), outline(t.midi.note_selected));
    for (i, n) in preview.unwrap_or(&sequence.notes).iter().enumerate() {
        let x = g.x_of(n.start);
        if x < vel.min.x - 4.0 || x > vel.max.x + 4.0 {
            continue;
        }
        let h = height(n.velocity);
        let (col, edge) = if g.shows_selected(&app.midi.selected, i) {
            (t.midi.note_selected, selected_outline)
        } else if color == MidiNoteColor::Track {
            (base, base_outline)
        } else {
            let col = note_color(&t, color, n, base);
            (col, outline(col))
        };
        let (foot, tip) = (pos2(x + 1.0, vel.max.y - 2.0), pos2(x + 1.0, vel.max.y - 2.0 - h));
        painter.line_segment([foot + vec2(0.0, 1.0), tip], Stroke::new(5.0, edge));
        painter.circle_filled(tip, 3.5, edge);
        painter.line_segment([foot, tip], Stroke::new(3.0, col));
        painter.circle_filled(tip, 2.5, col);
    }
    // As in the roll, the lane shows the Select… popup's preview as the selection.
    if app.midi.select_open {
        app.midi.vel_drag = None;
        app.midi.vel_press = None;
        return;
    }
    if let Some(down) = ui.input(|i| primary_press(&i.events)) {
        app.midi.vel_press = Some(down).filter(|(p, _)| vel.contains(*p));
    }
    // Escape takes the drag back. egui has ended its own drag on that Escape, so the rest of the press
    // does nothing; a release in the same frame still reads as the end of a drag, and finds this one
    // already ended.
    if app.midi.vel_drag.as_ref().is_some_and(|d| !d.targets.is_empty()) && crate::framework::take_escape(ui.ctx()) {
        cancel_velocity_drag(app, cid);
    }
    // Only the primary button edits, and only once the gesture can no longer be a click: egui marks
    // the lane dragged as soon as the pointer leaves it, even a few points past its top edge, so a
    // click that drifts out of it is still a click and only selects. A keyboard activation of the
    // focused lane is not a click on a stem.
    let primary = egui::PointerButton::Primary;
    // Once a drag has been decided it stays a drag to its release: egui forgets how long the
    // button was held on the frame it comes up, so a slow drag that ends near where it began would
    // otherwise read as a click there and lose its last update.
    let could_click = ui.input(|i| i.pointer.could_any_button_be_click());
    let dragging = app.midi.vel_drag.is_some();
    let stopped = vresp.drag_stopped_by(primary);
    let click = !dragging && (vresp.clicked_by(primary) || (stopped && could_click));
    let held = vresp.dragged_by(primary) && (dragging || !could_click);
    let released = stopped && !click;
    if !(held || released || click) {
        app.midi.vel_drag = None;
        return;
    }
    let Some(at) = vresp.interact_pointer_pos() else { return };
    // A click or the end of a drag uses up the press, so nothing later reuses it.
    let down = if click || released { app.midi.vel_press.take() } else { app.midi.vel_press };
    let (press, add) = match down {
        Some(down) => down,
        // A click only acts where the button went down; without that there is nothing to pick.
        None if click => return,
        None => (at, false),
    };
    let ptr = LanePointer { held, released, click, press, at, add };
    velocity_lane_input(app, cid, |t| g.x_of(t), vel, ptr);
}

/// The last primary button-down in `events`: where it went down and whether its own modifiers
/// held Shift. A press and release delivered in one frame leave no press origin behind, and the
/// frame's modifiers may be the release's, so the press event is the one record of both.
fn primary_press(events: &[egui::Event]) -> Option<(egui::Pos2, bool)> {
    events.iter().rev().find_map(|e| match e {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers } => Some((*pos, modifiers.shift)),
        _ => None,
    })
}

/// Runs one frame of the velocity lane's gesture and sends the edit. It checks the drag against
/// the clip's notes as they are now, not the copy the panel drew from: a key handled earlier in
/// the same frame (Delete, an arrow) may already have removed or moved notes.
fn velocity_lane_input(app: &mut SoundApp, cid: ClipId, x_of: impl Fn(i64) -> f32, vel: Rect, ptr: LanePointer) {
    let session = app.engine.session_arc();
    let Some(ClipContent::Midi { sequence }) = session.find_clip(cid).map(|(_, c)| &c.content) else {
        app.midi.vel_drag = None;
        return;
    };
    let key = velocity_merge_key(cid);
    // Each drag is an undo step of its own, so Escape can only take back the drag it ends: the app
    // does not end a merge between two drags while a widget has the keyboard.
    if app.midi.vel_drag.is_none() && !ptr.click && app.engine.merge_key() == Some(key.as_str()) {
        app.engine.end_merge();
    }
    let Some((targets, values)) = app.midi.velocity_gesture(&sequence.notes, x_of, vel, ptr) else { return };
    // This edit begins a new undo step: the drag's first, or one after another command's step.
    if app.engine.merge_key() != Some(key.as_str())
        && let Some(drag) = app.midi.vel_drag.as_mut()
    {
        drag.step_places = (targets.clone(), app.midi.selected.clone());
    }
    set_velocities(app, cid, &targets, &json!(values), &key);
}

/// The merge key of a velocity drag on the clip `cid`.
fn velocity_merge_key(cid: ClipId) -> String {
    format!("vel:{}", cid.0)
}

/// Sets the velocities of the notes at `targets` as part of the drag `key`, and keeps the selection
/// and the drag on their notes.
fn set_velocities(app: &mut SoundApp, cid: ClipId, targets: &[usize], values: &serde_json::Value, key: &str) {
    let params = json!({"clip": cid.0, "indices": targets, "values": values});
    // This goes past `run_note_edit`, which takes the keyboard's note along.
    let focus = notes_under_focus(app);
    if let Ok(reply) = app.engine.execute_merged("midi.notes_velocity", &params, key) {
        app.midi.follow_moves(&reply);
        follow_focused_note(app, focus, &reply);
    }
}

/// Cancels the velocity drag in progress, leaving an ended one in its place. Its undo step is taken
/// back, so the notes and the history are as they were before it. The starting velocities are set
/// again where that does not bring them back: an automation pass has the drag in its own
/// step, or another command split the drag into two steps.
fn cancel_velocity_drag(app: &mut SoundApp, cid: ClipId) {
    let Some(drag) = app.midi.vel_drag.replace(VelocityDrag::default()) else { return };
    // Something else changed the notes since the last frame, which ends the drag without a cancel.
    if !clip_notes(app.engine.session(), cid).is_some_and(|notes| drag.untouched(notes)) {
        return;
    }
    let key = velocity_merge_key(cid);
    let mut targets = drag.targets;
    if app.engine.cancel_merge(&key) {
        (targets, app.midi.selected) = drag.step_places;
    }
    let back = clip_notes(app.engine.session(), cid)
        .is_some_and(|notes| targets.iter().zip(&drag.start).all(|(&i, &v)| notes.get(i).is_some_and(|n| n.velocity == v)));
    if !back {
        set_velocities(app, cid, &targets, &json!(drag.start), &key);
    }
}

impl MidiEditorState {
    /// One frame of the velocity lane's gesture: the notes to change and their new velocities.
    /// The frame a drag ends still applies where the button came up, then ends the drag. A click
    /// only selects the stem it went down on: the pointer's drift within a click never sets a
    /// velocity.
    fn velocity_gesture(
        &mut self,
        notes: &[soundcraft_midi::Note],
        x_of: impl Fn(i64) -> f32,
        vel: Rect,
        ptr: LanePointer,
    ) -> Option<(Vec<usize>, Vec<i64>)> {
        if ptr.click {
            self.vel_drag = None;
            select_velocity_stem(&mut self.selected, notes, x_of, ptr.press, ptr.add);
            return None;
        }
        if !(ptr.held || ptr.released) {
            self.vel_drag = None;
            return None;
        }
        let selected = &mut self.selected;
        let drag = self.vel_drag.get_or_insert_with(|| begin_velocity_drag(selected, notes, x_of, ptr.press, ptr.add));
        let values = velocity_drag_step(drag, notes, vel, ptr.at.y);
        let targets = drag.targets.clone();
        if ptr.released {
            self.vel_drag = None;
        }
        values.map(|v| (targets, v))
    }
}

/// Starts a velocity drag pressed at `press`. The stem there is selected first when it wasn't (a
/// plain press makes it the only selected note, with `add` it joins the selection, as a click on a
/// note does), and the drag then changes the whole selection. A press away from every stem starts
/// an ended drag.
fn begin_velocity_drag(
    selected: &mut Vec<usize>,
    notes: &[soundcraft_midi::Note],
    x_of: impl Fn(i64) -> f32,
    press: egui::Pos2,
    add: bool,
) -> VelocityDrag {
    let Some(grab) = select_velocity_stem(selected, notes, x_of, press, add) else { return VelocityDrag::default() };
    let mut targets = velocity_targets(grab, selected);
    targets.retain(|&i| i < notes.len());
    let expect: Vec<soundcraft_midi::Note> = targets.iter().filter_map(|&i| notes.get(i).copied()).collect();
    let start = expect.iter().map(|n| n.velocity).collect();
    VelocityDrag { targets, start, press_y: press.y, notes: notes.len(), expect, ..Default::default() }
}

/// Selects the note whose stem is at `press`, when it isn't already: a plain press makes it the
/// only selected note, with `add` it joins the selection. Returns that note, or `None` when the
/// press is away from every stem.
fn select_velocity_stem(
    selected: &mut Vec<usize>,
    notes: &[soundcraft_midi::Note],
    x_of: impl Fn(i64) -> f32,
    press: egui::Pos2,
    add: bool,
) -> Option<usize> {
    let grab = velocity_stem_at(notes, selected, x_of, press.x)?;
    if !selected.contains(&grab) {
        if !add {
            selected.clear();
        }
        selected.push(grab);
        selected.sort_unstable();
    }
    Some(grab)
}

/// One frame of a velocity drag with the pointer at height `y` over the lane `vel`: the
/// velocities to set, when they differ from the notes' own. Ends the drag for good when the clip
/// gained or lost notes since the press, or a target note is no longer as the drag left it.
fn velocity_drag_step(drag: &mut VelocityDrag, notes: &[soundcraft_midi::Note], vel: Rect, y: f32) -> Option<Vec<i64>> {
    if drag.targets.is_empty() {
        return None;
    }
    if !drag.untouched(notes) {
        drag.end();
        return None;
    }
    let per_point = 127.0 / (vel.height() - 4.0).max(1.0);
    let delta = ((drag.press_y - y) * per_point).round() as i64;
    let values = drag_values(&drag.start, delta);
    if values.iter().zip(&drag.expect).all(|(&v, n)| v == i64::from(n.velocity)) {
        return None;
    }
    for (n, &v) in drag.expect.iter_mut().zip(&values) {
        n.velocity = u8::try_from(v).unwrap_or(n.velocity);
    }
    Some(values)
}

impl MidiEditorState {
    /// Follows the notes a `midi.notes_velocity` reply says changed places (none, unless the notes
    /// were stored out of order), so the selection and the drag keep their notes. The keyboard's note follows the
    /// command itself ([`follow_focused_note`]): moving it here too would take it to another note.
    pub(super) fn follow_moves(&mut self, reply: &serde_json::Value) {
        let Ok(mut moved) = serde_json::from_value::<Vec<[usize; 2]>>(reply["moved"].clone()) else { return };
        if moved.is_empty() {
            return;
        }
        moved.sort_unstable();
        let to = |i: &mut usize| {
            if let Ok(k) = moved.binary_search_by_key(i, |m| m[0])
                && let Some(m) = moved.get(k)
            {
                *i = m[1];
            }
        };
        self.selected.iter_mut().for_each(to);
        self.selected.sort_unstable();
        if let Some(d) = &mut self.vel_drag {
            d.targets.iter_mut().for_each(to);
        }
    }
}

/// Each note's velocity after a drag by `delta` from where it started, kept in 1–127.
fn drag_values(start: &[u8], delta: i64) -> Vec<i64> {
    start.iter().map(|&v| (i64::from(v) + delta).clamp(1, 127)).collect()
}

/// The note whose velocity stem is at `x`: within 8 points, the nearest, and a selected note over
/// an unselected one at the same distance (a chord's stems sit on top of each other). When the
/// note found isn't selected, the last note with its start and pitch stands in for it: a synth
/// plays that one, as the Step Sequencer shows it.
fn velocity_stem_at(notes: &[soundcraft_midi::Note], selected: &[usize], x_of: impl Fn(i64) -> f32, x: f32) -> Option<usize> {
    let found = notes
        .iter()
        .enumerate()
        .map(|(i, n)| (i, (x_of(n.start) - x).abs()))
        .filter(|&(_, d)| d < 8.0)
        .min_by(|a, b| a.1.total_cmp(&b.1).then_with(|| selected.contains(&b.0).cmp(&selected.contains(&a.0))))
        .map(|(i, _)| i)?;
    if selected.contains(&found) {
        return Some(found);
    }
    let heard = notes.get(found)?;
    notes.iter().rposition(|n| n.start == heard.start && n.pitch == heard.pitch).or(Some(found))
}

/// The notes a velocity drag on `grab`'s stem changes: the whole selection when `grab` is in it,
/// else `grab` alone. `grab` comes first.
fn velocity_targets(grab: usize, selected: &[usize]) -> Vec<usize> {
    if selected.contains(&grab) { std::iter::once(grab).chain(selected.iter().copied().filter(|&i| i != grab)).collect() } else { vec![grab] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_midi::Scale;

    /// A row keeps its names wherever a smooth scroll leaves it.
    #[test]
    fn a_whole_row_has_room_for_names_at_any_scroll_position() {
        let row = |y: f32, height: f32| Rect::from_min_max(pos2(0.0, y), pos2(100.0, y + height)).shrink2(vec2(0.0, 1.0));
        assert!((0..100_000).all(|i| name_size(row(i as f32 * 0.0137, DEFAULT_ROW_H)).is_some()));
        assert_eq!(name_size(row(0.0, DEFAULT_ROW_H - 1.0)), None, "a lower one has not");
    }

    #[test]
    fn a_snapped_drag_lands_the_grabbed_note_on_the_scale_row_nearest_the_pointer() {
        for root in 0..12 {
            for scale in Scale::ALL {
                let k = KeyScale::new(root, scale);
                for pitch in 0..=127u8 {
                    assert_eq!(drag_scale_steps(k, pitch, 0), 0, "no vertical movement, no step");
                    for rows in (-20..=20i64).filter(|r| *r != 0) {
                        let steps = drag_scale_steps(k, pitch, rows);
                        let pointer = (i64::from(pitch) + rows).clamp(0, 127);
                        // In or out of the scale, the grabbed note lands where the pointer is.
                        let landed = k.clamp_midi(k.step(i64::from(pitch), steps));
                        assert_eq!(landed, k.clamp_midi(k.nearest(pointer)), "{k:?} {pitch} {rows}");
                    }
                }
            }
        }
    }

    #[test]
    fn note_colors_tell_what_they_are_set_to_and_show_on_the_roll() {
        let n = |pitch, velocity, channel| Note { pitch, velocity, release_velocity: 64, channel, start: 0, length: 240 };
        let track = Color32::from_rgb(120, 120, 200);
        for t in [Tokens::DARK, Tokens::LIGHT] {
            let m = t.midi;
            let rows = [m.row_white, m.row_black, m.row_in_scale, m.row_out_scale, m.lane_bg];
            let steps = (0..=127).map(|v| note_color(&t, MidiNoteColor::Velocity, &n(60, v, 0), track));
            for c in steps.chain(t.midi_notes) {
                for row in rows {
                    assert!(crate::theme::contrast_ratio(c, row) >= 3.0, "{c:?} is too close to {row:?}");
                }
            }
            let by = |by, note| note_color(&t, by, &note, track);
            assert_eq!(by(MidiNoteColor::Track, n(60, 1, 0)), by(MidiNoteColor::Track, n(71, 127, 9)));
            assert_ne!(by(MidiNoteColor::Velocity, n(60, 30, 0)), by(MidiNoteColor::Velocity, n(60, 100, 0)));
            assert_eq!(by(MidiNoteColor::Pitch, n(60, 30, 0)), by(MidiNoteColor::Pitch, n(72, 100, 3)), "every C alike");
            let kinds = |by_: MidiNoteColor, notes: Vec<Note>| notes.into_iter().map(|n| by(by_, n)).collect::<std::collections::HashSet<_>>().len();
            assert_eq!(kinds(MidiNoteColor::Pitch, (60..72).map(|p| n(p, 90, 0)).collect()), 12);
            assert_eq!(kinds(MidiNoteColor::Channel, (0..16).map(|c| n(60, 90, c)).collect()), 16);
        }
    }

    #[test]
    fn notes_at_one_tick_get_their_keys_in_one_pass() {
        let n = |velocity| Note { pitch: 64, velocity, release_velocity: 64, channel: 0, start: 0, length: 240 };
        let notes: Vec<Note> = (0..10_000).map(|i| n((i % 127 + 1) as u8)).collect();
        let keys: Vec<FingerKey> = Fingerings::keys(ClipId(1), &notes).collect();
        // One key per note, each the note's place among those at its tick: no note looks back.
        assert!(keys.iter().enumerate().all(|(i, k)| k.3 as usize == i));
        assert_eq!(Fingerings::key(ClipId(1), &notes, 4321), Some(keys[4321]), "the one-note key agrees");
    }

    /// A pasted note may sort ahead of a fretted one of the same pitch and tick: the string stays with the fretted note.
    #[test]
    fn a_pasted_note_does_not_take_the_string_of_the_note_it_lands_on() {
        for shorter_by in [-10, 0, 10] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
            let track = app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].clone();
            let clip = app.run("midi.new_clip", json!({"track": track})).unwrap()["clip"].as_u64().unwrap();
            app.run("midi.fret_write", json!({"clip": clip, "string": 2, "fret": 5, "start_ticks": 0, "length_ticks": 480})).unwrap();
            app.run("midi.notes_copy", json!({"clip": clip, "indices": [0]})).unwrap();
            let fretted = clip_notes(app.engine.session(), ClipId(clip)).unwrap()[0];
            let copied = &mut app.engine.note_clipboard.notes[0];
            (copied.velocity, copied.length) = (1, fretted.length - shorter_by);
            app.run("midi.notes_paste", json!({"clip": clip, "at_ticks": 0})).unwrap();
            let notes = clip_notes(app.engine.session(), ClipId(clip)).unwrap();
            let strings: Vec<_> =
                notes.iter().zip(Fingerings::keys(ClipId(clip), notes)).map(|(n, k)| (n.velocity, app.midi.fingering.get(&k))).collect();
            assert!(strings.contains(&(fretted.velocity, Some(1))) && strings.contains(&(1, None)), "{shorter_by}: {strings:?}");
        }
    }

    /// Trim Clip to Range trims the clip open in the editor alone: an Edit group member's aligned
    /// clip, which the editor doesn't show, keeps its edges.
    #[test]
    fn trim_clip_to_range_leaves_an_edit_group_members_clip_alone() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        let tracks: Vec<u64> = (0..2).map(|_| app.run("track.new", json!({"kind": "instrument"})).unwrap()["tracks"][0].as_u64().unwrap()).collect();
        let clips: Vec<ClipId> = tracks
            .iter()
            .map(|t| ClipId(app.run("midi.new_clip", json!({"track": t, "start": 0, "end": 96_000})).unwrap()["clip"].as_u64().unwrap()))
            .collect();
        app.run("track.group", json!({"tracks": tracks, "edit": true, "mix": false})).unwrap();
        app.run("edit.select", json!({"tracks": [tracks[0]], "start": 24_000, "end": 72_000})).unwrap();
        let s = app.engine.session();
        let (_, c) = s.find_clip(clips[0]).unwrap();
        let ClipContent::Midi { sequence, .. } = &c.content else { panic!("a MIDI clip") };
        let base = s.tempo.samples_to_ticks(c.start, s.sample_rate);
        let len_ticks = s.tempo.samples_to_ticks(c.end(), s.sample_rate) - base;
        let sequence = sequence.clone();
        let g = Roll {
            sequence: &sequence,
            preview: None,
            picked: None,
            roll: Rect::NOTHING,
            keys: Rect::NOTHING,
            vel: Rect::NOTHING,
            px_per_tick: 1.0,
            left_tick: 0.0,
            start_tick: 0.0,
            span_ticks: len_ticks as f64,
            len_ticks,
            scroll: 0.0,
            row_h: DEFAULT_ROW_H,
            grid_ticks: 120,
            rows: 128,
            names: &BTreeMap::new(),
            scale_snap: None,
        };
        range::run(&mut app, &g, clips[0], range::RangeAction::TrimClip);
        let edges = |id| app.engine.session().find_clip(id).map(|(_, c)| (c.start, c.end())).unwrap();
        let (start, end) = edges(clips[0]);
        assert!(start > 0 && end < 96_000, "the open clip is trimmed to the range: {start}..{end}");
        assert_eq!(edges(clips[1]), (0, 96_000), "the member's clip keeps its edges");
    }

    #[test]
    fn a_rewritten_fingering_is_the_newest_and_outlives_the_next_eviction() {
        let mut f = Fingerings::default();
        let key = |i: usize| (1, i as i64, 60, 0);
        for i in 0..MAX_FINGERINGS {
            f.remember(key(i), 1);
        }
        // The oldest is written again: it becomes the newest.
        f.remember(key(0), 2);
        f.remember(key(MAX_FINGERINGS), 3);
        assert_eq!(f.get(&key(0)), Some(2), "the rewritten one is kept");
        assert_eq!(f.get(&key(1)), None, "the oldest other one goes");
        assert_eq!(f.order.len(), MAX_FINGERINGS);
    }

    #[test]
    fn an_erase_path_that_clips_a_note_corner_crosses_it() {
        // A short diagonal across a narrow note's corner, where points two apart along it all miss.
        let note = Rect::from_min_max(pos2(100.0, 100.0), pos2(103.0, 109.0));
        assert!(clip_segment(pos2(62.0, 139.0), pos2(104.0, 97.0), note).is_some());
        assert!(clip_segment(pos2(62.0, 139.0), pos2(98.0, 97.0), note).is_none(), "a path that passes by misses");
        assert!(clip_segment(pos2(90.0, 104.0), pos2(110.0, 104.0), note).is_some(), "straight through the middle");
    }

    #[test]
    fn grid_lines_are_bounded_by_the_roll_width_not_the_clip_length() {
        let sixteenth = TICKS_PER_QUARTER / 4;
        // A 1000 pt roll showing a 4-bar clip: every sixteenth is 16 pt apart and drawn.
        assert_eq!(grid_stride(sixteenth, 1000.0 / (16.0 * TICKS_PER_QUARTER as f32)), sixteenth);
        // The same roll over a clip a billion ticks long: at most a line every 4 pt.
        let (len, px_per_tick) = (1_000_000_000i64, 1000.0 / 1_000_000_000.0f32);
        let step = grid_stride(sixteenth, px_per_tick);
        assert_eq!(step % (TICKS_PER_QUARTER * 4), 0, "lines fall on bars");
        assert!((len / step) <= 251, "{} lines", len / step);
        // a dotted quarter grid (1440 ticks): every line is also a grid position
        let dotted = TICKS_PER_QUARTER * 3 / 2;
        let step = grid_stride(dotted, px_per_tick);
        assert_eq!((step % dotted, step % (TICKS_PER_QUARTER * 4)), (0, 0), "lines are snap positions on bars: {step}");
        assert!((len / step) <= 251, "{} lines", len / step);
        assert!(grid_stride(0, 0.0) >= TICKS_PER_QUARTER * 4, "a zero grid or width still advances");
    }

    #[test]
    fn a_trim_moves_only_the_dragged_end() {
        let (start, length, grid) = (960, 480, 120);
        for dx in [-2000, -240, 0, 240, 2000] {
            let (s, l) = trimmed(start, length, NoteEnd::Start, dx, grid, (0, i64::MAX));
            assert_eq!(s + l, start + length, "a start trim by {dx} keeps the end");
            assert!(s >= 0 && l >= grid, "a start trim by {dx} keeps the note on the timeline and at least a grid step long");
            let (s, l) = trimmed(start, length, NoteEnd::End, dx, grid, (0, i64::MAX));
            assert_eq!(s, start, "an end trim by {dx} keeps the start");
            assert!(l >= grid, "an end trim by {dx} keeps the note at least a grid step long");
        }
        // A note shorter than the grid can still be trimmed without growing past what was asked.
        let (s, l) = trimmed(100, 30, NoteEnd::Start, -50, 120, (0, i64::MAX));
        assert!(s < 100 && s + l == 130);
    }

    #[test]
    fn a_trim_stops_at_the_next_note_of_the_same_pitch() {
        let note = |pitch, start, length| soundcraft_midi::Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length };
        // C at 0–480, C at 960–1440, and a D across both that must not limit them.
        let notes = [note(60, 0, 480), note(60, 960, 480), note(62, 0, 2000)];
        let (s, l) = trimmed(0, 480, NoteEnd::End, 5000, 120, trim_room(&notes, 0));
        assert!(s + l <= 960, "the first C stops before the second: ends at {}", s + l);
        assert!(s + l > 480, "but still grows");
        let (s, _) = trimmed(960, 480, NoteEnd::Start, -5000, 120, trim_room(&notes, 1));
        assert!((480..960).contains(&s), "the second C stops after the first: starts at {s}");
        let (_, l) = trimmed(0, 2000, NoteEnd::End, 500, 120, trim_room(&notes, 2));
        assert!(l > 2000, "other pitches don't limit a trim");
        // A C inside a longer C can't grow at either end.
        let nested = [note(60, 0, 2000), note(60, 480, 480)];
        let (_, l) = trimmed(480, 480, NoteEnd::End, 500, 120, trim_room(&nested, 1));
        assert!(l <= 480, "a nested note's end adds no overlap: length {l}");
        let (s, _) = trimmed(480, 480, NoteEnd::Start, -500, 120, trim_room(&nested, 1));
        assert!(s >= 480, "nor does its start: starts at {s}");
    }

    #[test]
    fn the_other_selected_notes_stay_selected_after_a_re_sort() {
        let note = |start| soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 10 };
        // The note trimmed from 300 now sorts first; the selected note at 100 moved up a place.
        let notes = [note(50), note(100), note(200)];
        assert_eq!(reselected(&notes, &[note(200)], 0), [0, 2]);
    }

    #[test]
    fn a_velocity_drag_changes_the_selected_notes() {
        let note = |pitch, start| soundcraft_midi::Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length: 10 };
        // A C-major chord at 0 and single notes after it; one point per tick.
        let notes = [note(60, 0), note(64, 0), note(67, 0), note(60, 100), note(62, 200)];
        let x_of = |t: i64| t as f32;
        // Selecting the chord's middle note and grabbing the shared stem holds that note, not the first or last.
        assert_eq!(velocity_stem_at(&notes, &[1], x_of, 2.0), Some(1));
        assert_eq!(velocity_stem_at(&notes, &[], x_of, 98.0), Some(3), "with nothing selected the nearest stem wins");
        assert_eq!(velocity_stem_at(&notes, &[], x_of, 150.0), None, "no stem within reach");
        // Grabbing a selected note's stem changes every selected note, and only those.
        let mut t = velocity_targets(3, &[0, 3]);
        assert_eq!(t[0], 3, "the grabbed note leads");
        t.sort_unstable();
        assert_eq!(t, [0, 3]);
        assert_eq!(velocity_targets(4, &[0, 3]), [4], "an unselected stem changes only itself");
    }

    /// Notes at ticks 0, 100, 200, … with the given velocities, one point per tick.
    fn vel_notes(vels: &[u8]) -> Vec<soundcraft_midi::Note> {
        vels.iter()
            .enumerate()
            .map(|(i, &velocity)| soundcraft_midi::Note { pitch: 60, velocity, release_velocity: 64, channel: 0, start: 100 * i as i64, length: 10 })
            .collect()
    }

    /// Runs one drag frame at height `y` and applies what it sends, as the engine would.
    fn drag_to(drag: &mut VelocityDrag, notes: &mut [soundcraft_midi::Note], vel: Rect, y: f32) {
        if let Some(values) = velocity_drag_step(drag, notes, vel, y) {
            for (&i, v) in drag.targets.iter().zip(values) {
                notes[i].velocity = v as u8;
            }
        }
    }

    #[test]
    fn pressing_an_unselected_stem_selects_it_first() {
        let notes = vel_notes(&[100, 100, 100]);
        let x_of = |t: i64| t as f32;
        let mut selected = vec![0];
        let drag = begin_velocity_drag(&mut selected, &notes, x_of, pos2(200.0, 0.0), false);
        assert_eq!(selected, [2], "a plain press selects only the pressed note");
        assert_eq!(drag.targets, [2], "and the drag changes only the selection");
        let mut selected = vec![0];
        let drag = begin_velocity_drag(&mut selected, &notes, x_of, pos2(200.0, 0.0), true);
        assert_eq!(selected, [0, 2], "Shift adds it to the selection");
        assert!(drag.targets[0] == 2 && drag.targets.contains(&0));
        let mut selected = vec![0];
        let drag = begin_velocity_drag(&mut selected, &notes, x_of, pos2(150.0, 0.0), false);
        assert!(drag.targets.is_empty() && selected == [0], "a press between stems changes nothing");
    }

    #[test]
    fn pressing_the_shared_stem_of_two_stacked_notes_raises_the_one_a_synth_plays() {
        let vel = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 131.0));
        let note = |velocity| soundcraft_midi::Note { pitch: 60, velocity, release_velocity: 64, channel: 0, start: 0, length: 240 };
        let mut notes = vec![note(80), note(100)];
        let mut selected = Vec::new();
        let press = pos2(0.0, 90.0);
        let mut drag = begin_velocity_drag(&mut selected, &notes, |t| t as f32, press, false);
        assert_eq!(drag.targets, [1], "the press picks the last note of the stack, the one a synth plays");
        assert_eq!(selected, [1]);
        drag_to(&mut drag, &mut notes, vel, press.y - 60.0);
        assert_eq!((notes[0].velocity, notes[1].velocity), (80, 127), "the raised note is the last one in the sequence");
        // A chord's other pitches are not swept in: only the same start and pitch count.
        let chord = [soundcraft_midi::Note { pitch: 64, ..note(90) }, note(80), note(100)];
        assert_eq!(velocity_stem_at(&chord, &[], |t| t as f32, 0.0), Some(0), "the chord's first pitch stays the pick");
    }

    #[test]
    fn a_velocity_drag_back_to_its_press_point_changes_nothing() {
        // A lane where one point is one velocity step.
        let vel = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 131.0));
        let mut notes = vel_notes(&[80, 120]);
        let mut selected = vec![0, 1];
        // Pressed partway down the first stem, well below its top (velocity 80 sits at y = 49).
        let press = pos2(0.0, 90.0);
        let mut drag = begin_velocity_drag(&mut selected, &notes, |t| t as f32, press, false);
        drag_to(&mut drag, &mut notes, vel, press.y);
        assert_eq!((notes[0].velocity, notes[1].velocity), (80, 120), "the press alone changes nothing");
        drag_to(&mut drag, &mut notes, vel, press.y - 20.0);
        assert!(notes[0].velocity > 80 && notes[1].velocity == 127, "dragging up raises both, the louder held at the top");
        drag_to(&mut drag, &mut notes, vel, press.y);
        assert_eq!((notes[0].velocity, notes[1].velocity), (80, 120), "back at the press point, each note has its own velocity again");
    }

    #[test]
    fn deleting_notes_ends_the_velocity_drag() {
        let vel = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 131.0));
        let mut notes = vel_notes(&[100, 50]);
        let mut selected = vec![0];
        let mut drag = begin_velocity_drag(&mut selected, &notes, |t| t as f32, pos2(0.0, 60.0), false);
        drag_to(&mut drag, &mut notes, vel, 50.0);
        assert!(notes[0].velocity > 100, "the drag edits the selected note");
        // Delete it mid-drag: the other note moves into its index.
        notes.remove(0);
        for y in [40.0, 20.0, 60.0] {
            drag_to(&mut drag, &mut notes, vel, y);
        }
        assert_eq!(notes[0].velocity, 50, "the note that moved into place keeps its velocity");
        assert!(drag.targets.is_empty(), "the drag has ended");
    }

    #[test]
    fn releasing_the_button_applies_where_it_came_up() {
        let vel = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 131.0));
        let notes = vel_notes(&[80]);
        let mut st = MidiEditorState { selected: vec![0], ..Default::default() };
        let press = pos2(0.0, 90.0);
        let frame = |held, released, y| LanePointer { held, released, click: false, press, at: pos2(0.0, y), add: false };
        assert!(st.velocity_gesture(&notes, |t| t as f32, vel, frame(true, false, 90.0)).is_none(), "the press alone changes nothing");
        // The pointer moves up and the button comes up in the same frame.
        let sent = st.velocity_gesture(&notes, |t| t as f32, vel, frame(false, true, 70.0));
        assert!(matches!(&sent, Some((t, v)) if t == &[0] && v[0] > 80), "the release frame raises the note: {sent:?}");
        assert!(st.vel_drag.is_none(), "and then the drag ends");
    }

    #[test]
    fn an_undo_that_re_sorts_the_notes_ends_the_velocity_drag() {
        let vel = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 131.0));
        let note = |pitch, velocity| soundcraft_midi::Note { pitch, velocity, release_velocity: 64, channel: 0, start: 0, length: 10 };
        let mut notes = vec![note(60, 100), note(62, 50)];
        let mut selected = vec![0];
        let mut drag = begin_velocity_drag(&mut selected, &notes, |t| t as f32, pos2(0.0, 60.0), false);
        drag_to(&mut drag, &mut notes, vel, 50.0);
        assert!(notes[0].velocity > 100, "the drag edits the selected note");
        // An undo while the button is held moves the dragged note up to 64: it now sorts after the
        // other note, which takes its index. The count is unchanged.
        notes = vec![note(62, 50), note(64, 100)];
        for y in [40.0, 20.0, 60.0] {
            drag_to(&mut drag, &mut notes, vel, y);
        }
        assert_eq!(notes[0].velocity, 50, "the note that moved into place keeps its velocity");
        assert!(drag.targets.is_empty(), "the drag has ended");
    }

    #[test]
    fn a_release_in_the_frame_notes_are_deleted_leaves_the_other_notes_alone() {
        use soundcraft_model::{ChannelFormat, TrackKind};
        let mut e = soundcraft_engine::Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].clone();
        for (start, v) in [(0, 100), (480, 50)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": start, "velocity": v})).unwrap();
        }
        let cid = ClipId(clip.as_u64().unwrap() as _);
        let mut app = SoundApp::new(e, None, crate::Services::default());
        let vel = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 131.0));
        let x_of = |t: i64| t as f32 / 10.0;
        let press = pos2(0.0, 60.0);
        let frame = |held, released, y| LanePointer { held, released, click: false, press, at: pos2(0.0, y), add: false };
        let velocities = |app: &SoundApp| match app.engine.session().find_clip(cid).map(|(_, c)| &c.content) {
            Some(ClipContent::Midi { sequence }) => sequence.notes.iter().map(|n| n.velocity).collect::<Vec<_>>(),
            _ => Vec::new(),
        };
        velocity_lane_input(&mut app, cid, x_of, vel, frame(true, false, 60.0));
        velocity_lane_input(&mut app, cid, x_of, vel, frame(true, false, 50.0));
        assert!(velocities(&app)[0] > 100, "the drag raises the pressed note");
        // Delete is handled first in the frame the button comes up, as `note_keys` does it.
        app.run("midi.note_delete", json!({"clip": cid.0, "indices": app.midi.selected})).unwrap();
        app.midi.selected.clear();
        velocity_lane_input(&mut app, cid, x_of, vel, frame(false, true, 40.0));
        assert_eq!(velocities(&app), [50], "the note left at that index keeps its velocity");
        assert!(app.midi.vel_drag.is_none(), "and the drag is over");
    }

    /// Notes stored out of order are sorted by the drag's first edit, which the keyboard's note follows once.
    #[test]
    fn the_keyboards_note_stays_the_same_through_a_velocity_drag() {
        use soundcraft_model::{ChannelFormat, TrackKind};
        let mut e = soundcraft_engine::Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].clone();
        for (start, pitch) in [(0, 60), (480, 64)] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": pitch, "start_ticks": start})).unwrap();
        }
        let cid = ClipId(clip.as_u64().unwrap() as _);
        if let Some(ClipContent::Midi { sequence }) = e.session_mut().find_clip_mut(cid).map(|c| &mut c.content) {
            sequence.notes.reverse();
        }
        let mut app = SoundApp::new(e, None, crate::Services::default());
        app.midi.clip = Some(cid);
        app.midi.selected = vec![0, 1];
        app.midi.seen_notes = clip_notes(app.engine.session(), cid).unwrap().to_vec();
        set_velocities(&mut app, cid, &[0, 1], &json!([110, 90]), "vel");
        let now = clip_notes(app.engine.session(), cid).unwrap();
        assert!(now[0].start < now[1].start, "the notes were sorted");
        assert_eq!(now[app.midi.note_cursor].pitch, 64, "the keyboard went to the other note");
        assert_eq!(app.midi.seen_notes, now, "a later look at the notes would move it again");
    }

    #[test]
    fn a_cancelled_velocity_drag_that_shares_or_splits_its_undo_step_still_restores_the_velocity() {
        use soundcraft_model::{ChannelFormat, TrackKind};
        // An automation pass holds every edit in its own step; without one, the command below splits the drag in two.
        for hold in [Some("pass"), None] {
            let mut e = soundcraft_engine::Engine::default();
            let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
            let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].clone();
            // The quieter of two notes in one place is dragged past the other; they keep their places.
            for v in [80, 100] {
                e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "velocity": v})).unwrap();
            }
            let cid = ClipId(clip.as_u64().unwrap() as _);
            let mut app = SoundApp::new(e, None, crate::Services::default());
            app.midi.selected = vec![0];
            app.engine.hold_merge(hold);
            let vel = Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 131.0));
            let velocities = |app: &SoundApp| clip_notes(app.engine.session(), cid).unwrap().iter().map(|n| n.velocity).collect::<Vec<_>>();
            let drag = |app: &mut SoundApp, y| {
                let ptr = LanePointer { held: true, released: false, click: false, press: pos2(0.0, 60.0), at: pos2(0.0, y), add: false };
                velocity_lane_input(app, cid, |t| t as f32, vel, ptr);
            };
            drag(&mut app, 30.0);
            app.run("track.new", json!({"name": "Other"})).unwrap();
            drag(&mut app, 20.0);
            assert!(velocities(&app)[0] > 100, "the drag raises the quieter note past the other");
            cancel_velocity_drag(&mut app, cid);
            assert_eq!((velocities(&app), &app.midi.selected), (vec![80, 100], &vec![0]), "the note is back, and still selected (hold: {hold:?})");
            assert!(app.engine.session().track_by_name("Other").is_some(), "the other command's edit stays (hold: {hold:?})");
        }
    }

    #[test]
    fn the_selection_stays_on_a_note_a_velocity_edit_raises_past_another() {
        use soundcraft_model::{ChannelFormat, TrackKind};
        let mut e = soundcraft_engine::Engine::default();
        let t = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let clip = e.execute("midi.new_clip", &json!({"track": t.0})).unwrap()["clip"].clone();
        // Two notes identical except for velocity; the quieter is selected and raised past the other.
        // Velocity is no sort key, so both keep their places.
        for v in [80, 100] {
            e.execute("midi.note_add", &json!({"clip": clip, "pitch": 60, "start_ticks": 0, "velocity": v})).unwrap();
        }
        let mut st = MidiEditorState { selected: vec![0], ..Default::default() };
        st.vel_drag = Some(VelocityDrag { targets: vec![0], start: vec![80], press_y: 0.0, notes: 2, ..Default::default() });
        let reply = e.execute("midi.notes_velocity", &json!({"clip": clip, "indices": [0], "values": [110]})).unwrap();
        st.follow_moves(&reply);
        let notes = e.execute("midi.notes", &json!({"clip": clip})).unwrap();
        let vel = |i: usize| notes["notes"][i]["velocity"].as_i64();
        assert_eq!(st.selected.iter().map(|&i| vel(i)).collect::<Vec<_>>(), [Some(110)], "the selection is still the edited note");
        assert_eq!(st.vel_drag.as_ref().map(|d| vel(d.targets[0])), Some(Some(110)), "and so is the drag");
    }

    #[test]
    fn every_note_keeps_a_middle_that_moves_it() {
        for width in [3.0f32, 10.0, 40.0, 400.0] {
            assert!(2.0 * trim_zone(width) < width, "a {width} pt note has a middle outside its trim zones");
        }
        assert!(trim_zone(400.0) > trim_zone(3.0), "wide notes get a larger zone than narrow ones");
    }

    #[test]
    fn reference_notes_stand_out_on_every_row_of_both_themes() {
        for (name, m) in [("dark", Tokens::DARK.midi), ("light", Tokens::LIGHT.midi)] {
            for track in [[0, 0, 0], [40, 40, 42], [90, 140, 220], [230, 200, 60], [255, 255, 255]] {
                let ink = reference_ink(track, &m);
                for row in [m.row_white, m.row_black, m.row_in_scale, m.row_out_scale] {
                    let ratio = f64::from(crate::theme::contrast_ratio(ink, row));
                    assert!(ratio >= REFERENCE_CONTRAST, "{name}: {track:?} drawn as {ink:?} is {ratio:.2} on {row:?}");
                }
            }
        }
    }

    #[test]
    fn the_playhead_shows_only_inside_the_clip() {
        // Two samples a tick: the clip runs from tick 1920 up to, not including, tick 2880.
        let (clip, ticks) = ((3_840_i64, 5_760_i64), |at: i64| at / 2);
        assert!(playhead_tick(clip.0 - 1, clip, ticks).is_none(), "before the clip");
        assert_eq!(playhead_tick(clip.0, clip, ticks), Some(0));
        let mid = playhead_tick(4_800, clip, ticks).expect("inside the clip");
        assert!(mid > 0 && mid < 960);
        assert_eq!(playhead_tick(clip.1 - 1, clip, ticks), Some(959), "the last sample the clip plays");
        assert!(playhead_tick(clip.1, clip, ticks).is_none(), "at the clip's end, which it does not play");
    }

    #[test]
    fn the_roll_names_the_playhead_by_bar_and_beat() {
        let q = TICKS_PER_QUARTER;
        assert_eq!(playhead_text(0), playhead_text(q - 1), "one beat reads the same");
        assert_ne!(playhead_text(0), playhead_text(q), "the next beat reads differently");
        assert_ne!(playhead_text(0), playhead_text(q * 4), "the next bar reads differently");
        assert_ne!(playhead_text(q), playhead_text(q * 5), "the same beat of another bar reads differently");
    }

    #[test]
    fn a_move_preview_holds_back_at_tick_zero_as_the_engine_does() {
        let note = |start| soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 240 };
        let notes = [note(0), note(480), note(960)];
        assert_eq!(shared_delta(&notes, &[0, 1], -480), 0, "the earliest selected note is already at 0");
        let dx = shared_delta(&notes, &[1, 2], -960);
        assert!(dx < 0 && 480 + dx == 0, "held back so the earliest selected note stops at 0: {dx}");
        assert_eq!(shared_delta(&notes, &[1], 240), 240, "a move right is never held back");
    }

    #[test]
    fn a_drag_held_back_at_the_edges_moves_nothing() {
        let note = |pitch, start| soundcraft_midi::Note { pitch, velocity: 100, release_velocity: 64, channel: 0, start, length: 240 };
        let notes = [note(60, 0), note(127, 480)];
        assert!(!moves_any(&notes, &[0], -480, PitchMove::Semitones(0), 3840), "held at tick 0");
        assert!(!moves_any(&notes, &[1], 0, PitchMove::Semitones(3), 3840), "held at the top pitch");
        assert!(moves_any(&notes, &[0, 1], 0, PitchMove::Semitones(3), 3840), "one note still moves up");
        assert!(moves_any(&notes, &[1], 0, PitchMove::Semitones(-1), 3840));
        assert!(!moves_any(&notes, &[1], 3360, PitchMove::Semitones(0), 3840), "the copy would start at the clip's end");
        assert!(moves_any(&notes, &[0, 1], 3360, PitchMove::Semitones(0), 3840), "the first note's copy still lands in the clip");
        let c = KeyScale::new(0, Scale::Major);
        assert!(!moves_any(&notes, &[1], 0, PitchMove::Steps(c, 2), 3840), "held at the scale's top pitch");
        assert!(moves_any(&notes, &[0], 0, PitchMove::Steps(c, 1), 3840));
    }

    #[test]
    fn reference_notes_keep_their_time_inside_the_edited_clip_only() {
        use soundcraft_model::{ChannelFormat, TrackKind};
        let mut e = soundcraft_engine::Engine::default();
        let keys = e.session_mut().add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Keys"));
        let pad = e.session_mut().add_track(TrackKind::Midi, ChannelFormat::Stereo, Some("Pad"));
        let sr = e.session().sample_rate;
        let bar = e.session().tempo.tick_to_samples(TICKS_PER_QUARTER * 4, sr);
        let clip = |e: &mut soundcraft_engine::Engine, track: TrackId, start, end| {
            ClipId(e.execute("midi.new_clip", &json!({"track": track.0, "start": start, "end": end})).unwrap()["clip"].as_u64().unwrap())
        };
        // Keys edits bars 2–3; Pad's clip runs over bars 1–4.
        let edited = clip(&mut e, keys, bar, 3 * bar);
        let other = clip(&mut e, pad, 0, 4 * bar);
        let q = TICKS_PER_QUARTER;
        for (pitch, start) in [(60, 0), (64, 5 * q), (67, 11 * q), (72, 13 * q)] {
            e.execute("midi.note_add", &json!({"clip": other.0, "pitch": pitch, "start_ticks": start, "length_ticks": 2 * q})).unwrap();
        }
        e.execute("midi.note_add", &json!({"clip": edited.0, "pitch": 48, "start_ticks": 0})).unwrap();
        let s = e.session();
        let (base, len) = (s.tempo.samples_to_ticks(bar, sr), 8 * q);
        assert!(reference_notes(s, edited, keys, base, len).next().is_none(), "no reference tracks yet");
        e.execute("midi.reference_tracks", &json!({"tracks": [pad.0, keys.0]})).unwrap();
        let notes: Vec<_> = reference_notes(e.session(), edited, keys, base, len).collect();
        // Only Pad's notes: Keys is the edited track. The bar-1 and bar-4 notes fall outside.
        assert_eq!(notes.iter().map(|n| n.pitch).collect::<Vec<_>>(), [64, 67]);
        for n in &notes {
            assert!(n.start >= 0 && n.start + n.length <= len, "{n:?} is outside the edited clip");
        }
        // Each keeps its own time: a bar earlier relative to the edited clip than to its own.
        assert_eq!(notes[0].start, 5 * q - 4 * q);
        assert!(notes[1].length < 2 * q, "the note crossing the clip's end is cut short");
    }

    /// A 16-quarter clip in a 1000 x 300 pt roll.
    fn view() -> MidiView {
        MidiView { roll: vec2(1000.0, 300.0), len_ticks: 16 * TICKS_PER_QUARTER, span_ticks: 16.0 * TICKS_PER_QUARTER as f64, ..Default::default() }
    }

    #[test]
    fn time_zoom_keeps_the_tick_under_the_anchor() {
        let mut v = view();
        for (factor, anchor) in [(4.0, 500.0), (2.0, 250.0), (0.5, 750.0), (3.0, 0.0), (0.25, 1000.0)] {
            let at = |v: &MidiView| v.left_tick + f64::from(anchor) / f64::from(v.px_per_tick());
            let before = at(&v);
            let zoom = v.x_zoom;
            v.zoom_x(factor, anchor);
            assert!(v.x_zoom != zoom, "zoomed by {factor}");
            assert!((at(&v) - before).abs() < 1.0, "zoom {factor} at {anchor} moved the tick under it from {before} to {}", at(&v));
        }
    }

    /// The whole of a clip that ends between two ticks fills the roll, and zooming in keeps the tick under the
    /// anchor in place to a fraction of one.
    #[test]
    fn a_clip_that_ends_between_two_ticks_is_drawn_and_zoomed_by_its_exact_length() {
        let mut v = MidiView { span_ticks: 9600.4, ..view() };
        assert!((f64::from(v.px_per_tick()) * 9600.4 - 1000.0).abs() < 0.01, "{v:?}");
        let at = |v: &MidiView| v.left_tick + 750.0 / f64::from(v.px_per_tick());
        let before = at(&v);
        v.zoom_x(4.0, 750.0);
        assert!((at(&v) - before).abs() < 0.001, "moved the tick under the anchor from {before} to {}", at(&v));
    }

    #[test]
    fn time_zoom_stays_between_the_whole_clip_and_the_closest_zoom() {
        let mut v = view();
        v.zoom_x(8.0, 600.0);
        for _ in 0..40 {
            v.zoom_x(0.5, 600.0);
        }
        assert!(v.left_tick == 0.0 && v.visible_ticks() >= v.len(), "zoomed out past the whole clip: {v:?}");
        for _ in 0..80 {
            v.zoom_x(2.0, 600.0);
        }
        let quarter_px = v.px_per_tick() * TICKS_PER_QUARTER as f32;
        assert!(quarter_px <= MAX_PX_PER_QUARTER * 1.001, "a quarter note is {quarter_px} pt wide");
        assert!(v.left_tick + v.visible_ticks() <= v.len() + 1e-6, "the view runs past the clip's end: {v:?}");
    }

    #[test]
    fn pitch_zoom_keeps_the_row_under_the_anchor_and_stays_in_range() {
        let mut v = view();
        v.centre_rows(60, 72);
        for (factor, anchor) in [(2.0, 150.0), (1.5, 40.0), (0.5, 280.0)] {
            let at = |v: &MidiView| (v.scroll + anchor) / v.row_h;
            let before = at(&v);
            v.zoom_y(factor, anchor);
            assert!((at(&v) - before).abs() < 0.01, "zoom {factor} at {anchor} moved the row under it");
        }
        for factor in [100.0, 0.01] {
            v.zoom_y(factor, 150.0);
            assert!((MIN_ROW_H..=MAX_ROW_H).contains(&v.row_h), "row height {}", v.row_h);
            assert!(v.scroll >= 0.0 && v.scroll <= 128.0 * v.row_h - v.roll.y, "scrolled past the rows: {v:?}");
        }
    }

    #[test]
    fn the_scroll_thumb_reaches_the_bar_end_only_at_the_clip_end() {
        // Zoomed in far enough that the thumb is wider than its share of the bar.
        let bar_w = 240.0;
        let mut v = MidiView { x_zoom: 20.0, ..view() };
        let (w, _, ticks_per_pt) = v.scroll_thumb(bar_w);
        assert!(w > bar_w / v.x_zoom, "the thumb is held at its minimum width");
        let max_left = v.len() - v.visible_ticks();
        v.left_tick = max_left * 0.95;
        let (_, off, _) = v.scroll_thumb(bar_w);
        assert!(off + w < bar_w, "the thumb is at the bar's end before the view is at the clip's end");
        v.left_tick = max_left;
        let (_, off, _) = v.scroll_thumb(bar_w);
        assert!((off + w - bar_w).abs() < 0.01, "at the clip's end the thumb is at the bar's end");
        assert!((f64::from(bar_w - w) * ticks_per_pt - max_left).abs() < 1.0, "dragging the thumb across its travel scrolls the whole clip");
        let whole = MidiView { x_zoom: 1.0, ..view() };
        assert_eq!(whole.scroll_thumb(bar_w), (bar_w, 0.0, 0.0), "a fitted clip fills the bar and does not scroll");
    }

    #[test]
    fn bad_zoom_factors_leave_the_view_alone() {
        let mut v = view();
        v.zoom_x(4.0, 300.0);
        let before = v;
        for bad in [f32::NAN, f32::INFINITY, 0.0, -2.0] {
            v.zoom_x(bad, 300.0);
            v.zoom_y(bad, 100.0);
            v.zoom_x(2.0, f32::NAN);
            assert_eq!(v, before, "{bad}");
        }
    }

    #[test]
    fn switching_clip_drops_selection_and_gestures() {
        let mut st = MidiEditorState { selected: vec![0, 2], clip: Some(ClipId(1)), band: Some(pos2(1.0, 2.0)), view: view(), ..Default::default() };
        st.view.zoom_x(4.0, 500.0);
        st.switch_clip(ClipId(1));
        assert_eq!(st.selected, vec![0, 2]);
        assert!(st.view.x_zoom > 1.0, "the same clip keeps its zoom");
        st.switch_clip(ClipId(2));
        assert!(st.selected.is_empty());
        assert!(st.view.x_zoom == 1.0 && st.view.left_tick == 0.0, "another clip starts whole");
        assert!(st.drag.is_none() && st.band.is_none());
        assert_eq!(st.clip, Some(ClipId(2)));
    }

    /// The app with a MIDI clip of one note open in the editor, driven a frame at a time, and where
    /// the note is. Its player counts as a sounding output, so a note is sent as with a device.
    struct NoteRig {
        app: SoundApp,
        ctx: egui::Context,
        clip: u64,
        track: TrackId,
        at: egui::Pos2,
        time: f64,
        focused: bool,
    }

    impl NoteRig {
        fn new() -> NoteRig {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
            app.ui.show_midi_editor = true;
            let clip = app.run("midi.new_clip", json!({"track": "Keys", "start": 0, "length": 96000})).unwrap()["clip"].as_u64().unwrap();
            app.run("edit.select", json!({"clips": [clip]})).unwrap();
            app.run("edit.tool", json!({"tool": "grabber"})).unwrap();
            app.run("midi.editor_tool", json!({"tool": "draw"})).unwrap();
            let track = app.engine.session().find_clip(ClipId(clip)).unwrap().0;
            let mut player = soundcraft_playback::Player::new(app.engine.session_arc());
            player.silent = false;
            app.player = Some(player);
            let ctx = egui::Context::default();
            crate::framework::install_headless(&ctx);
            let mut rig = NoteRig { app, ctx, clip, track, at: egui::Pos2::ZERO, time: 0.0, focused: true };
            for _ in 0..6 {
                rig.frame(vec![]);
            }
            let body = rig.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
            rig.at = pos2(body.left() + 200.0, body.top() + 130.0);
            // Draw the note, then work on it with Select.
            rig.down();
            rig.up(rig.at);
            assert_eq!(rig.notes().len(), 1, "Draw added the note");
            rig.app.run("midi.editor_tool", json!({"tool": "select"})).unwrap();
            rig.app.run("midi.notes_velocity", json!({"clip": clip, "indices": [0], "set": 57})).unwrap();
            rig.time += 10.0;
            rig.frame(vec![]);
            assert_eq!(rig.sent(), (0, 0), "drawing a note sounds nothing");
            rig
        }

        fn frame(&mut self, events: Vec<egui::Event>) {
            self.time += 1.0 / 60.0;
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1600.0, 1000.0))),
                time: Some(self.time),
                focused: self.focused,
                events,
                ..Default::default()
            };
            let app = &mut self.app;
            let mut out = self.ctx.run_ui(raw, |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
            out.textures_delta.clear();
        }

        fn button(at: egui::Pos2, pressed: bool) -> egui::Event {
            egui::Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
        }

        fn down(&mut self) {
            self.frame(vec![egui::Event::PointerMoved(self.at)]);
            self.frame(vec![Self::button(self.at, true)]);
        }

        fn up(&mut self, at: egui::Pos2) {
            self.frame(vec![Self::button(at, false)]);
        }

        /// Hold still for `secs`, by egui's clock and the app's.
        fn wait(&mut self, secs: f64) {
            for _ in 0..4 {
                self.time += secs / 4.0;
                self.app.uptime += secs / 4.0;
                self.frame(vec![]);
            }
        }

        fn notes(&self) -> Vec<Note> {
            match self.app.engine.session().find_clip(ClipId(self.clip)).map(|(_, c)| &c.content) {
                Some(ClipContent::Midi { sequence }) => sequence.notes.clone(),
                _ => Vec::new(),
            }
        }

        fn sounding(&self) -> bool {
            self.app.midi.audition.sounding(self.track).is_some()
        }

        /// How many notes were asked to sound, and how many to end.
        fn sent(&self) -> (usize, usize) {
            let on = |want: bool| self.app.engine.journal.iter().filter(|(id, p)| id == "midi.audition" && (p["on"] == true) == want).count();
            (on(true), on(false))
        }
    }

    const VIEWS: [&str; 4] = ["piano_roll", "step_grid", "fretboard", "event_list"];

    /// A second clip on the track, with these notes, open in `view` with the pointer over it.
    fn second_clip_in(view: &str, notes: &[u8]) -> (NoteRig, ClipId) {
        let mut rig = NoteRig::new();
        let new = json!({"track": "Keys", "start": 96_000, "length": 96_000});
        let open = rig.app.run("midi.new_clip", new).unwrap()["clip"].as_u64().unwrap();
        for pitch in notes {
            rig.app.run("midi.note_add", json!({"clip": open, "pitch": pitch, "start_ticks": 0})).unwrap();
        }
        rig.app.run("edit.select", json!({"clips": [open]})).unwrap();
        if view == "event_list" {
            rig.app.ui.show_midi_editor = false;
            rig.app.ui.show_event_list = true;
        } else {
            rig.app.run("midi.editor_view", json!({"view": view})).unwrap();
        }
        rig.frame(vec![]);
        if view == "event_list" {
            rig.at = rig.ctx.memory(|m| m.area_rect(egui::Id::unique(crate::panels::windows::EVENT_LIST))).unwrap().center();
        }
        rig.frame(vec![egui::Event::PointerMoved(rig.at)]);
        (rig, ClipId(open))
    }

    fn press(rig: &mut NoteRig, key: egui::Key, modifiers: Modifiers) {
        for pressed in [true, false] {
            let press = egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers };
            rig.frame(vec![egui::Event::ModifiersChanged(modifiers), press]);
        }
    }

    /// Every clip but `open`, as it is.
    fn other_clips(rig: &NoteRig, open: ClipId) -> Vec<soundcraft_model::Clip> {
        rig.app.engine.session().tracks.iter().flat_map(|t| t.clips()).filter(|c| c.id != open).cloned().collect()
    }

    fn pitches(rig: &NoteRig, clip: ClipId) -> Option<Vec<u8>> {
        let (_, c) = rig.app.engine.session().find_clip(clip)?;
        if let ClipContent::Midi { sequence } = &c.content { Some(sequence.notes.iter().map(|n| n.pitch).collect()) } else { None }
    }

    /// The other clips are out of sight from a MIDI editor, so no key pressed over one may take them:
    /// not when everything was selected before, not in an empty clip and not when pressed again.
    #[test]
    fn select_all_delete_and_cut_over_a_midi_editor_reach_only_the_open_clip() {
        use egui::Key::{A, Backspace, Delete, X};
        let (none, cmd) = (Modifiers::NONE, Modifiers::COMMAND);
        let all_first = [(A, cmd), (Backspace, none), (Backspace, none), (Delete, none)];
        let runs = [&all_first[..], &all_first[1..], &[(A, cmd), (X, cmd), (X, cmd)], &[(X, cmd), (Delete, none)]];
        for view in VIEWS {
            for (keys, everything, notes) in runs.iter().flat_map(|k| [(k, false, &[60][..]), (k, true, &[60]), (k, true, &[])]) {
                let (mut rig, open) = second_clip_in(view, notes);
                if everything {
                    rig.app.run("edit.select_all", json!({})).unwrap();
                    rig.frame(vec![]);
                }
                let before = other_clips(&rig, open);
                for (key, modifiers) in *keys {
                    press(&mut rig, *key, *modifiers);
                }
                assert!(other_clips(&rig, open) == before, "{view}, everything selected {everything}, notes {notes:?}, {keys:?}");
                assert_eq!(pitches(&rig, open), None, "{view}: {keys:?} takes the open clip");
            }
        }
    }

    #[test]
    fn select_all_over_the_piano_roll_and_its_velocity_lane_selects_the_notes() {
        for lane in [false, true] {
            let (mut rig, open) = second_clip_in("piano_roll", &[60, 64]);
            if lane {
                let body = rig.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
                rig.frame(vec![egui::Event::PointerMoved(pos2(rig.at.x, body.max.y - FOOT_H - VEL_H / 2.0))]);
            }
            let before = other_clips(&rig, open);
            press(&mut rig, egui::Key::A, Modifiers::COMMAND);
            assert_eq!(rig.app.engine.session().edit.selected_clips, [open]);
            press(&mut rig, egui::Key::Backspace, Modifiers::NONE);
            assert_eq!(pitches(&rig, open), Some(vec![]), "lane {lane}: the notes go, the clip stays");
            assert!(other_clips(&rig, open) == before);
        }
    }

    /// With Commands Keyboard Focus on, a plain X is Cut too.
    #[test]
    fn the_single_key_cut_over_a_midi_editor_reaches_only_the_open_clip() {
        for view in VIEWS {
            let (mut rig, open) = second_clip_in(view, &[60]);
            rig.app.run("edit.select_all", json!({})).unwrap();
            rig.app.engine.session_mut().edit.keyboard_focus = "commands".into();
            rig.frame(vec![]);
            let before = other_clips(&rig, open);
            press(&mut rig, egui::Key::X, Modifiers::NONE);
            assert!(other_clips(&rig, open) == before, "{view}");
            assert_eq!(pitches(&rig, open), None, "{view}: the open clip is cut");
        }
    }

    /// With no MIDI clip to open, the editor says to select one: the audio selected in the tracks stays.
    #[test]
    fn delete_and_cut_over_a_midi_editor_without_a_clip_take_nothing() {
        for (view, clips) in VIEWS.iter().flat_map(|v| [(v, true), (v, false)]) {
            for (key, modifiers) in [(egui::Key::Backspace, Modifiers::NONE), (egui::Key::X, Modifiers::COMMAND)] {
                let (mut rig, _) = second_clip_in(view, &[60]);
                rig.app.run("track.new", json!({"name": "Take", "format": "mono"})).unwrap();
                let tone = json!({"process": "signal_generator", "tracks": ["Take"], "params": {"freq": 440.0}, "start": 0, "end": 48_000});
                rig.app.run("audiosuite.process", tone).unwrap();
                let audio = rig.app.engine.session().track_by_name("Take").unwrap().clips()[0].id;
                let select = if clips { json!({"clips": [audio]}) } else { json!({"tracks": ["Take"], "start": 0, "end": 24_000, "exact": true}) };
                rig.app.run("edit.select", select).unwrap();
                rig.frame(vec![]);
                assert_eq!(target_clip(&rig.app), None);
                let before = rig.app.engine.session().tracks.clone();
                press(&mut rig, key, modifiers);
                assert!(rig.app.engine.session().tracks == before, "{view}, {key:?}, a clip selected {clips}");
                assert_eq!(rig.app.ui.status, "Select a MIDI clip.", "{view}, {key:?}");
            }
        }
    }

    /// A locked clip stays, and stays selected: once it is unlocked, the same key takes it.
    #[test]
    fn delete_and_cut_over_a_midi_editor_keep_a_locked_clip_selected() {
        for (key, modifiers) in [(egui::Key::Backspace, Modifiers::NONE), (egui::Key::X, Modifiers::COMMAND)] {
            let (mut rig, open) = second_clip_in("step_grid", &[60]);
            rig.app.engine.session_mut().find_clip_mut(open).unwrap().edit_locked = true;
            press(&mut rig, key, modifiers);
            assert_eq!(rig.app.engine.session().edit.selected_clips, [open], "{key:?}");
            rig.app.engine.session_mut().find_clip_mut(open).unwrap().edit_locked = false;
            press(&mut rig, key, modifiers);
            assert_eq!(pitches(&rig, open), None, "{key:?}");
        }
    }

    /// Another clip that overlaps the open one on its own track is another clip all the same.
    #[test]
    fn delete_and_cut_over_a_midi_editor_leave_an_overlapping_clip_whole() {
        for (key, modifiers) in [(egui::Key::Backspace, Modifiers::NONE), (egui::Key::X, Modifiers::COMMAND)] {
            for part in [false, true] {
                let (mut rig, open) = second_clip_in("step_grid", &[60]);
                // The first clip now covers the first half of the open one.
                rig.app.engine.session_mut().find_clip_mut(ClipId(rig.clip)).unwrap().start = 48_000;
                if part {
                    rig.app.run("edit.select", json!({"tracks": ["Keys"], "start": 96_000, "end": 120_000})).unwrap();
                }
                rig.frame(vec![]);
                let before = other_clips(&rig, open);
                press(&mut rig, key, modifiers);
                let after = other_clips(&rig, open);
                assert!(before.iter().all(|c| after.contains(c)), "{key:?}, part {part}");
                let taken = rig.app.engine.session().track_by_name("Keys").unwrap().clips().iter().filter(|c| c.range().contains(100_000)).count();
                assert_eq!(taken, 1, "{key:?}, part {part}: only the open clip gave way");
            }
        }
    }

    /// The MIDI Event List over the piano roll: keys there are the list's, so Select All selects its clip,
    /// not the notes under it.
    #[test]
    fn select_all_over_an_event_list_in_front_of_the_piano_roll_is_the_lists() {
        let (mut rig, open) = second_clip_in("piano_roll", &[60, 64]);
        rig.app.ui.show_event_list = true;
        rig.frame(vec![]);
        rig.frame(vec![]);
        let list = rig.ctx.memory(|m| m.area_rect(egui::Id::unique(crate::panels::windows::EVENT_LIST))).unwrap();
        let body = rig.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-body"))).unwrap();
        // Onto the roll by its title bar, away from its close button.
        let grip = pos2(list.left() + 60.0, list.top() + 10.0);
        let to = grip + (body.center() - list.center());
        let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        rig.frame(vec![egui::Event::PointerMoved(grip)]);
        rig.frame(vec![button(grip, true)]);
        rig.frame(vec![egui::Event::PointerMoved(to)]);
        rig.frame(vec![button(to, false)]);
        let list = rig.ctx.memory(|m| m.area_rect(egui::Id::unique(crate::panels::windows::EVENT_LIST))).unwrap();
        let over = list.intersect(body).center();
        assert!(list.contains(over) && body.contains(over), "{list:?} {body:?}");
        rig.app.midi.selected.clear();
        rig.frame(vec![egui::Event::PointerMoved(over)]);
        press(&mut rig, egui::Key::A, Modifiers::COMMAND);
        assert_eq!(rig.app.engine.session().edit.selected_clips, [open]);
        assert!(rig.app.midi.selected.is_empty(), "no notes behind the list");
    }

    /// The list follows the track selection while the editor stays on its clip: it must not take the
    /// editor's notes out of the selection.
    #[test]
    fn an_event_list_on_another_clip_leaves_the_notes_selected_in_the_piano_roll() {
        let (mut rig, open) = second_clip_in("piano_roll", &[60, 64]);
        rig.app.run("midi.follow_track", json!({"on": false})).unwrap();
        rig.app.run("track.new", json!({"name": "Other", "kind": "midi"})).unwrap();
        rig.app.run("midi.new_clip", json!({"track": "Other", "start": 0, "length": 48_000})).unwrap();
        rig.app.run("edit.select", json!({"tracks": ["Other"], "start": 0})).unwrap();
        rig.app.ui.show_event_list = true;
        rig.frame(vec![]);
        assert_eq!(target_clip(&rig.app), Some(open));
        assert_ne!(selected_clip(&rig.app), Some(open));
        rig.app.midi.selected = vec![1];
        rig.frame(vec![]);
        rig.frame(vec![]);
        assert_eq!(rig.app.midi.selected, [1]);
    }

    /// The piano roll on a clip with notes 60 and 64, both selected, and the pointer over the MIDI Event List on
    /// another track's second clip. Returns the roll's clip and the list's.
    fn list_on_another_clip() -> (NoteRig, ClipId, ClipId) {
        let (mut rig, open) = second_clip_in("piano_roll", &[60, 64]);
        rig.app.run("midi.follow_track", json!({"on": false})).unwrap();
        rig.app.run("track.new", json!({"name": "Other", "kind": "midi"})).unwrap();
        rig.app.run("midi.new_clip", json!({"track": "Other", "start": 0, "length": 48_000})).unwrap();
        let new = json!({"track": "Other", "start": 96_000, "length": 48_000});
        let listed = rig.app.run("midi.new_clip", new).unwrap()["clip"].as_u64().unwrap();
        rig.app.run("midi.note_add", json!({"clip": listed, "pitch": 67, "start_ticks": 0})).unwrap();
        rig.app.run("edit.select", json!({"tracks": ["Other"], "start": 96_000})).unwrap();
        rig.app.ui.show_event_list = true;
        rig.frame(vec![]);
        rig.at = rig.ctx.memory(|m| m.area_rect(egui::Id::unique(crate::panels::windows::EVENT_LIST))).unwrap().center();
        rig.frame(vec![egui::Event::PointerMoved(rig.at)]);
        rig.app.midi.selected = vec![0, 1];
        rig.frame(vec![]);
        assert_eq!((target_clip(&rig.app), selected_clip(&rig.app)), (Some(open), Some(ClipId(listed))));
        (rig, open, ClipId(listed))
    }

    /// Delete and Cut take the clip the list shows. The list then falls back to the editor's own clip on the same
    /// track, and the same press must not go on to delete the notes selected there.
    #[test]
    fn clearing_the_event_lists_clip_does_not_go_on_to_the_piano_rolls_notes() {
        for (key, mods) in [(egui::Key::Backspace, Modifiers::NONE), (egui::Key::Delete, Modifiers::NONE), (egui::Key::X, Modifiers::COMMAND)] {
            let mut rig = NoteRig::new();
            rig.app.run("track.new", json!({"name": "Two", "kind": "midi"})).unwrap();
            let [open, listed] = [0, 200_000].map(|start| {
                let new = json!({"track": "Two", "start": start, "length": 48_000});
                ClipId(rig.app.run("midi.new_clip", new).unwrap()["clip"].as_u64().unwrap())
            });
            rig.app.run("midi.note_add", json!({"clip": open, "pitch": 60, "start_ticks": 0})).unwrap();
            rig.app.run("edit.select", json!({"clips": [open]})).unwrap();
            rig.frame(vec![]);
            rig.app.run("midi.follow_track", json!({"on": false})).unwrap();
            rig.app.run("edit.select", json!({"tracks": ["Two"], "start": 200_000, "end": 248_000, "exact": true})).unwrap();
            rig.app.ui.show_event_list = true;
            rig.frame(vec![]);
            rig.at = rig.ctx.memory(|m| m.area_rect(egui::Id::unique(crate::panels::windows::EVENT_LIST))).unwrap().center();
            rig.frame(vec![egui::Event::PointerMoved(rig.at)]);
            rig.app.midi.selected = vec![0];
            rig.frame(vec![]);
            assert_eq!((target_clip(&rig.app), selected_clip(&rig.app)), (Some(open), Some(listed)));
            press(&mut rig, key, mods);
            assert!(rig.app.engine.session().find_clip(listed).is_none(), "{key:?} takes the list's clip");
            assert_eq!(pitches(&rig, open), Some(vec![60]), "{key:?}");
        }
    }

    /// Over the list the keys are the list's: they must not change the notes selected in the piano roll.
    #[test]
    fn keys_over_an_event_list_on_another_clip_leave_the_piano_rolls_notes_alone() {
        use egui::Key::{Backspace, D, Delete, H, Plus, X};
        let (none, cmd) = (Modifiers::NONE, Modifiers::COMMAND);
        for (key, mods) in [(Backspace, none), (Delete, none), (X, cmd), (D, cmd), (H, cmd), (Plus, none)] {
            let (mut rig, open, _) = list_on_another_clip();
            let before = clip_notes(rig.app.engine.session(), open).unwrap().to_vec();
            press(&mut rig, key, mods);
            assert_eq!(clip_notes(rig.app.engine.session(), open), Some(&before[..]), "{key:?}");
        }
    }

    /// Follow track selection off, both notes of the kept clip selected, then an audio clip selected in the Edit window
    /// with the pointer there. The keys are for the audio clip.
    #[test]
    fn keys_after_selecting_an_audio_clip_leave_the_kept_clips_notes_alone() {
        use egui::Key::{Backspace, C, D, Delete, Plus, X};
        let (none, cmd) = (Modifiers::NONE, Modifiers::COMMAND);
        let mut wrong = Vec::new();
        for (key, mods) in [(Backspace, none), (Delete, none), (X, cmd), (D, cmd), (Plus, none), (C, cmd)] {
            let (mut rig, open) = second_clip_in("piano_roll", &[60, 64]);
            rig.app.run("midi.follow_track", json!({"on": false})).unwrap();
            rig.app.run("track.new", json!({"name": "Take", "format": "mono"})).unwrap();
            let tone = json!({"process": "signal_generator", "tracks": ["Take"], "params": {"freq": 440.0}, "start": 0, "end": 48_000});
            rig.app.run("audiosuite.process", tone).unwrap();
            let audio = rig.app.engine.session().track_by_name("Take").unwrap().clips()[0].id;
            rig.app.midi.selected = vec![0, 1];
            rig.app.run("edit.select", json!({"clips": [audio]})).unwrap();
            let [x0, y0, x1, _] = rig.app.edit_layout.timeline;
            rig.at = pos2((x0 + x1) / 2.0, y0 + 30.0);
            rig.frame(vec![egui::Event::PointerMoved(rig.at)]);
            let notes = |rig: &NoteRig| clip_notes(rig.app.engine.session(), open).unwrap().to_vec();
            let takes = |rig: &NoteRig| rig.app.engine.session().track_by_name("Take").unwrap().clips().iter().map(|c| c.start).collect::<Vec<_>>();
            let (before, was) = (notes(&rig), takes(&rig));
            press(&mut rig, key, mods);
            let took = if key == C { rig.app.engine.note_clipboard.is_empty() } else { takes(&rig) != was };
            if notes(&rig) != before || !took {
                wrong.push(format!("{key:?}: {} of {} notes left, the audio clip got the key: {took}", notes(&rig).len(), before.len()));
            }
        }
        assert!(wrong.is_empty(), "{wrong:#?}");
    }

    /// The Score Editor shows the selected track's clip too: keys over it are not for the notes selected in the roll.
    #[test]
    fn keys_over_a_score_editor_on_another_clip_leave_the_piano_rolls_notes_alone() {
        use egui::Key::{Backspace, D, Delete, Plus, X};
        let (none, cmd) = (Modifiers::NONE, Modifiers::COMMAND);
        let mut wrong = Vec::new();
        for (key, mods) in [(Backspace, none), (Delete, none), (X, cmd), (D, cmd), (Plus, none)] {
            let (mut rig, open, _) = list_on_another_clip();
            rig.app.ui.show_event_list = false;
            rig.app.ui.show_score = true;
            rig.frame(vec![]);
            rig.frame(vec![]);
            let score = rig.ctx.memory(|m| m.area_rect(egui::Id::unique("Score Editor"))).unwrap();
            rig.at = score.center();
            rig.frame(vec![egui::Event::PointerMoved(rig.at)]);
            let before = clip_notes(rig.app.engine.session(), open).unwrap().to_vec();
            press(&mut rig, key, mods);
            if clip_notes(rig.app.engine.session(), open) != Some(&before[..]) {
                wrong.push(key);
            }
        }
        assert!(wrong.is_empty(), "{wrong:?}");
    }

    /// Delete and Cut over the list take its clip, and the piano roll stays on the clip it was kept on.
    #[test]
    fn delete_over_an_event_list_leaves_the_editor_on_its_clip() {
        for (key, mods) in [(egui::Key::Backspace, Modifiers::NONE), (egui::Key::X, Modifiers::COMMAND)] {
            let (mut rig, open, listed) = list_on_another_clip();
            rig.app.run("edit.select_all", json!({})).unwrap();
            rig.frame(vec![]);
            assert_eq!((target_clip(&rig.app), selected_clip(&rig.app)), (Some(open), Some(listed)));
            press(&mut rig, key, mods);
            rig.frame(vec![]);
            assert!(rig.app.engine.session().find_clip(listed).is_none(), "{key:?} takes the list's clip");
            assert_eq!((target_clip(&rig.app), &rig.app.midi.selected[..]), (Some(open), &[0, 1][..]), "{key:?}");
        }
    }

    /// Select All reaches every clip, and the list stays on its own, as the editor does.
    #[test]
    fn select_all_keeps_the_clip_the_event_list_shows() {
        let (mut rig, open, listed) = list_on_another_clip();
        rig.app.run("edit.select_all", json!({})).unwrap();
        rig.frame(vec![]);
        rig.frame(vec![]);
        assert_eq!((target_clip(&rig.app), selected_clip(&rig.app)), (Some(open), Some(listed)));
    }

    /// With several clips under the selection the commands work on the one on screen, not on the first.
    #[test]
    fn follow_and_pattern_commands_mean_the_clip_on_screen() {
        for (id, params) in [("midi.follow_track", json!({"on": false})), ("midi.pattern_previous", Value::Null)] {
            let (mut rig, open) = second_clip_in("piano_roll", &[60]);
            rig.app.run("edit.select", json!({"tracks": ["Keys"], "start": 0, "end": 192_000})).unwrap();
            rig.app.run("edit.select", json!({"clips": []})).unwrap();
            rig.frame(vec![]);
            assert_eq!(target_clip(&rig.app), Some(open), "{id}");
            let first = ClipId(rig.clip);
            rig.app.run(id, params).unwrap();
            rig.frame(vec![]);
            let expected = if id == "midi.pattern_previous" { first } else { open };
            assert_eq!(target_clip(&rig.app), Some(expected), "{id}");
        }
    }

    /// In the Mix window the editor isn't on screen, whatever the pointer rests on.
    #[test]
    fn cut_in_the_mix_window_is_not_the_hidden_midi_editors() {
        let (mut rig, open) = second_clip_in("step_grid", &[60]);
        rig.app.run("edit.select_all", json!({})).unwrap();
        rig.app.run("window.mix", json!({"value": true})).unwrap();
        rig.frame(vec![]);
        press(&mut rig, egui::Key::X, Modifiers::COMMAND);
        assert!(other_clips(&rig, open).is_empty(), "everything that is selected is cut");
    }

    /// Over the tracks Select All is still everything, and the editor stays on the clip it has open.
    #[test]
    fn select_all_over_the_tracks_keeps_the_open_clip_in_the_editor() {
        for view in VIEWS {
            let (mut rig, open) = second_clip_in(view, &[60]);
            let [x0, y0, ..] = rig.app.edit_layout.timeline;
            rig.frame(vec![egui::Event::PointerMoved(pos2(x0 + 5.0, y0 + 5.0))]);
            press(&mut rig, egui::Key::A, Modifiers::COMMAND);
            let s = rig.app.engine.session();
            assert_eq!(s.edit.selected_tracks.len(), s.tracks.len(), "{view}: everything is selected");
            assert_eq!(target_clip(&rig.app), Some(open), "{view}");
            press(&mut rig, egui::Key::Backspace, Modifiers::NONE);
            assert!(other_clips(&rig, open).is_empty(), "{view}: Delete over the tracks clears it all");
        }
    }

    /// A Step Sequencer cell has the keyboard and the pointer is over the tracks.
    #[test]
    fn cut_from_a_focused_step_cell_reaches_only_the_open_clip() {
        let (mut rig, open) = second_clip_in("step_grid", &[60]);
        rig.app.run("window.step_grid", json!({"value": true})).ok();
        for _ in 0..3 {
            rig.frame(vec![]);
        }
        let [x0, y0, ..] = rig.app.edit_layout.timeline;
        rig.frame(vec![egui::Event::PointerMoved(pos2(x0 + 5.0, y0 + 5.0))]);
        assert!(crate::panels::step_grid_has_keyboard(&rig.ctx), "a cell has the keyboard");
        let before = other_clips(&rig, open);
        press(&mut rig, egui::Key::A, Modifiers::COMMAND);
        press(&mut rig, egui::Key::X, Modifiers::COMMAND);
        let after = other_clips(&rig, open);
        assert!(after == before, "{} of {} other clips left", after.len(), before.len());
    }

    /// A selected range takes its part of the open clip alone, and beside the clip it takes nothing.
    #[test]
    fn delete_over_a_midi_editor_takes_the_selected_part_of_the_open_clip() {
        let (mut rig, open) = second_clip_in("step_grid", &[60]);
        let before = other_clips(&rig, open);
        let mut delete = |start: i64, end: i64| {
            rig.app.run("edit.select", json!({"tracks": ["Keys", "Kick"], "start": start, "end": end})).unwrap();
            press(&mut rig, egui::Key::Backspace, Modifiers::NONE);
            rig.app.engine.session_arc()
        };
        let clips = |s: &Session| s.tracks.iter().flat_map(|t| t.clips()).filter(|c| c.id != open).cloned().collect::<Vec<_>>();
        // From the first clip's end to the middle of the open one.
        let s = delete(96_000, 144_000);
        let kept = clips(&s);
        assert!(before.iter().all(|c| kept.contains(c)), "the drums play on");
        let keys = s.track_by_name("Keys").unwrap();
        assert!(!keys.clips().iter().any(|c| c.range().contains(100_000)), "the selected half is gone");
        assert!(keys.clips().iter().any(|c| c.range().contains(150_000)), "the other half stays");
        // The gap it left: the editor shows another clip of the track, none of it selected.
        assert!(delete(97_000, 143_000).tracks == s.tracks);
    }

    /// In Shuffle the next clip closes the gap: pressed again, Delete leaves it.
    #[test]
    fn delete_twice_over_a_midi_editor_in_shuffle_takes_one_clip() {
        let (mut rig, second) = second_clip_in("step_grid", &[60]);
        let first = ClipId(rig.clip);
        rig.app.run("edit.mode", json!({"mode": "shuffle"})).unwrap();
        rig.app.run("edit.select", json!({"clips": [first]})).unwrap();
        rig.frame(vec![]);
        for _ in 0..2 {
            press(&mut rig, egui::Key::Backspace, Modifiers::NONE);
        }
        let s = rig.app.engine.session();
        assert!(s.find_clip(first).is_none());
        assert_eq!(s.find_clip(second).map(|(_, c)| c.start), Some(0), "it moved into the gap and stays");
    }

    /// Deleting only the end of the open clip in Shuffle also moves the next clip into the gap.
    #[test]
    fn delete_twice_at_the_end_of_the_open_clip_in_shuffle_leaves_the_next_clip_whole() {
        let (mut rig, second) = second_clip_in("step_grid", &[60]);
        let first = ClipId(rig.clip);
        rig.app.run("edit.mode", json!({"mode": "shuffle"})).unwrap();
        rig.app.run("edit.select", json!({"clips": [first]})).unwrap();
        rig.frame(vec![]);
        rig.app.run("edit.select", json!({"tracks": ["Keys"], "start": 48_000, "end": 96_000})).unwrap();
        for _ in 0..2 {
            press(&mut rig, egui::Key::Backspace, Modifiers::NONE);
        }
        let s = rig.app.engine.session();
        assert_eq!(s.find_clip(first).map(|(_, c)| c.length), Some(48_000), "its end is gone");
        assert_eq!(s.find_clip(second).map(|(_, c)| (c.start, c.length)), Some((48_000, 96_000)), "it moved into the gap, whole");
    }

    /// A clip opened in another view first is still scrolled to when the piano roll shows it.
    #[test]
    fn the_piano_roll_scrolls_to_the_notes_of_a_clip_opened_in_another_view() {
        let (mut rig, _) = second_clip_in("piano_roll", &[20]);
        let direct = rig.app.midi.view.scroll;
        rig.app.run("edit.select", json!({"clips": [rig.clip]})).unwrap();
        rig.frame(vec![]);
        assert_ne!(rig.app.midi.view.scroll, direct);
        for view in ["step_grid", "fretboard"] {
            let (mut rig, _) = second_clip_in(view, &[20]);
            rig.app.run("midi.editor_view", json!({"view": "piano_roll"})).unwrap();
            rig.frame(vec![]);
            assert_eq!(rig.app.midi.view.scroll, direct, "{view}");
        }
    }

    #[test]
    fn a_note_sounds_while_the_button_is_down_on_it_and_ends_when_it_goes_up() {
        let mut rig = NoteRig::new();
        let note = rig.notes()[0];
        rig.down();
        assert_eq!(rig.app.midi.audition.sounding(rig.track), Some(note.pitch), "it sounds as the button goes down");
        let velocity = rig.app.engine.journal.iter().rev().find(|(id, _)| id == "midi.audition").map(|(_, p)| p["velocity"].clone());
        assert_eq!(velocity, Some(json!(note.velocity)), "at its own velocity");
        // Past a tap's length, and past the time after which egui calls a still press a drag.
        rig.wait(audition::TAP_SECS * 10.0);
        assert!(rig.sounding(), "it is held for as long as the button is");
        assert_eq!(rig.sent(), (1, 0), "and struck once");
        rig.up(rig.at);
        assert!(!rig.sounding());
        assert_eq!(rig.sent(), (1, 1), "the button going up ends it");
        assert_eq!(rig.notes(), [note], "a long hold edits nothing");
        // A press and release in one frame has nothing to hold: the note sounds for a moment.
        rig.time += 10.0;
        rig.frame(vec![NoteRig::button(rig.at, true), NoteRig::button(rig.at, false)]);
        assert!(rig.sounding());
        rig.wait(audition::TAP_SECS * 2.0);
        assert_eq!((rig.sounding(), rig.sent()), (false, (2, 2)));
    }

    #[test]
    fn a_held_note_ends_with_the_focus_and_waits_for_a_new_press() {
        let mut rig = NoteRig::new();
        rig.down();
        rig.wait(audition::TAP_SECS * 2.0);
        assert!(rig.sounding());
        rig.focused = false;
        rig.frame(vec![]);
        assert_eq!((rig.sounding(), rig.sent()), (false, (1, 1)), "the window lost the focus");
        rig.focused = true;
        rig.wait(1.0);
        assert_eq!((rig.sounding(), rig.sent()), (false, (1, 1)), "not struck again with the button still down");
    }

    #[test]
    fn a_dragged_note_sounds_each_pitch_it_reaches_once() {
        let mut rig = NoteRig::new();
        let before = rig.notes()[0];
        let up = |rows: f32| rig.at - vec2(0.0, DEFAULT_ROW_H * rows);
        let (third, fourth) = (up(3.0), up(4.0));
        rig.down();
        rig.frame(vec![egui::Event::PointerMoved(third)]);
        assert_eq!(rig.app.midi.audition.sounding(rig.track), Some(before.pitch + 3));
        rig.wait(1.0);
        assert_eq!(rig.sent(), (2, 1), "held there, it is not struck again");
        rig.frame(vec![egui::Event::PointerMoved(fourth)]);
        assert_eq!(rig.app.midi.audition.sounding(rig.track), Some(before.pitch + 4));
        rig.up(fourth);
        assert_eq!((rig.sounding(), rig.sent()), (false, (3, 3)), "the button going up ends it");
        assert_eq!(rig.notes()[0].pitch, before.pitch + 4, "the drag still moves the note");
    }

    #[test]
    fn a_dragged_note_stays_silent_after_stop_cut_it() {
        let mut rig = NoteRig::new();
        let third = rig.at - vec2(0.0, DEFAULT_ROW_H * 3.0);
        rig.down();
        rig.app.run("transport.stop", json!({})).unwrap();
        rig.frame(vec![]);
        rig.frame(vec![egui::Event::PointerMoved(third)]);
        rig.wait(1.0);
        assert_eq!((rig.sounding(), rig.sent().0), (false, 1));
    }

    /// Space runs before the roll in a pass: a pitch the drag reaches in that same pass must not be
    /// struck behind the Play or Stop it asked for.
    #[test]
    fn a_dragged_note_stays_silent_when_space_comes_in_the_pass_that_reaches_a_new_pitch() {
        let mut rig = NoteRig::new();
        let up = |rig: &NoteRig, rows: f32| rig.at - vec2(0.0, DEFAULT_ROW_H * rows);
        rig.down();
        let space = egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE };
        let third = up(&rig, 3.0);
        rig.frame(vec![space, egui::Event::PointerMoved(third)]);
        rig.frame(vec![]);
        rig.wait(1.0);
        assert_eq!((rig.sounding(), rig.sent().0), (false, 1), "the new pitch is not struck after Space");
        let fourth = up(&rig, 4.0);
        rig.frame(vec![egui::Event::PointerMoved(fourth)]);
        rig.wait(1.0);
        assert_eq!((rig.sounding(), rig.sent().0), (false, 1), "and the rows after it stay silent");
        rig.up(fourth);
        assert_eq!(rig.sent().0, 1, "until a new press");
    }

    #[test]
    fn with_snap_to_scale_a_drag_and_its_alt_copy_keep_the_notes_in_the_scale() {
        for (alt, expected) in [(false, vec![2, 5]), (true, vec![0, 2, 4, 5])] {
            let mut rig = NoteRig::new();
            let root = rig.notes()[0];
            // The drawn note and its third, in the major scale on it.
            rig.app.run("midi.note_add", json!({"clip": rig.clip, "pitch": root.pitch + 4, "start_ticks": root.start})).unwrap();
            rig.app.run("midi.scale", json!({"scale": "major", "root": root.pitch % 12})).unwrap();
            rig.app.run("midi.scale_snap", json!({"on": true})).unwrap();
            rig.app.midi.selected = vec![0, 1];
            rig.frame(vec![egui::Event::ModifiersChanged(Modifiers { alt, ..Modifiers::NONE })]);
            // Three rows up lies between two notes of the scale: the grabbed note goes to the lower.
            let away = rig.at - vec2(0.0, DEFAULT_ROW_H * 3.0);
            rig.down();
            rig.frame(vec![egui::Event::PointerMoved(away)]);
            assert_eq!(rig.app.midi.audition.sounding(rig.track), Some(root.pitch + 2), "it sounds the pitch it lands on (copy: {alt})");
            rig.up(away);
            let mut above_root: Vec<u8> = rig.notes().iter().map(|n| n.pitch - root.pitch).collect();
            above_root.sort_unstable();
            assert_eq!(above_root, expected, "one scale step each (copy: {alt})");
        }
    }

    #[test]
    fn a_snapped_drag_goes_by_the_row_the_pointer_is_on_wherever_the_note_was_grabbed() {
        let mut rig = NoteRig::new();
        let root = rig.notes()[0].pitch;
        rig.app.run("midi.scale", json!({"scale": "major", "root": root % 12})).unwrap();
        rig.app.run("midi.scale_snap", json!({"on": true})).unwrap();
        // Grab the note just under its row's top edge.
        let roll = rig.ctx.data(|d| d.get_temp::<Rect>(egui::Id::unique("soundcraft-midi-roll"))).unwrap();
        let v = rig.app.midi.view;
        let top = roll.top() + f32::from(127 - root) * v.row_h - v.scroll;
        assert!((top..top + v.row_h).contains(&rig.at.y), "the row the note was drawn in");
        rig.at.y = top + 2.0;
        // The pointer ends two rows up, though it moved less than a row and a half.
        let away = rig.at - vec2(0.0, v.row_h * 1.4);
        rig.down();
        rig.frame(vec![egui::Event::PointerMoved(away)]);
        assert_eq!(rig.app.midi.audition.sounding(rig.track), Some(root + 2), "it sounds the pointer's row");
        rig.up(away);
        assert_eq!(rig.notes()[0].pitch, root + 2, "and lands on it");
    }

    #[test]
    fn a_held_note_ends_when_it_is_deleted_or_the_editor_closes_or_the_session_or_transport_changes() {
        type Act = fn(&mut NoteRig);
        let acts: [(&str, Act); 7] = [
            ("deleted", |r| {
                r.app.run("midi.note_delete", json!({"clip": r.clip, "indices": [0]})).unwrap();
            }),
            ("editor closed", |r| r.app.ui.show_midi_editor = false),
            ("session replaced", |r| {
                r.app.run("session.new", json!({"replace": true})).unwrap();
            }),
            ("play", |r| {
                r.app.run("transport.play", json!({})).unwrap();
            }),
            ("stop", |r| {
                r.app.run("transport.stop", json!({})).unwrap();
            }),
            ("locate", |r| {
                r.app.run("transport.locate", json!({"at": 4800})).unwrap();
            }),
            ("locate while playing", |r| {
                r.up(r.at);
                r.app.run("transport.play", json!({})).unwrap();
                r.frame(vec![]);
                r.time += 10.0;
                r.down();
                assert!(r.sounding(), "a note sounds during playback too");
                r.app.run("transport.locate", json!({"at": 4800})).unwrap();
            }),
        ];
        for (what, act) in acts {
            let mut rig = NoteRig::new();
            rig.down();
            assert!(rig.sounding(), "{what}");
            act(&mut rig);
            rig.wait(1.0);
            assert!(!rig.sounding(), "{what}: the note goes on sounding");
            let on = rig.sent().0;
            rig.wait(1.0);
            assert_eq!(rig.sent().0, on, "{what}: the button still down strikes it again");
        }
    }

    /// Stopped, a Locate reaches no player: the release has to go after a note-on still waiting,
    /// or the note would be left sounding.
    #[test]
    fn a_stopped_locate_releases_a_note_still_waiting_to_go_out() {
        use soundcraft_engine::TransportRequest as R;
        let mut rig = NoteRig::new();
        rig.app.last_rev = rig.app.engine.revision.wrapping_sub(1);
        audition::press(&mut rig.app, rig.track, 60, 100);
        rig.app.run("transport.locate", json!({"at": 4800})).unwrap();
        rig.app.handle_transport(0.0);
        let sent: Vec<bool> = rig
            .app
            .engine
            .transport_requests
            .iter()
            .filter(|r| matches!(r, R::Audition { note: Some(60), .. }))
            .map(|r| matches!(r, R::Audition { velocity: 1.., .. }))
            .collect();
        assert_eq!(sent, [true, false], "the note-on, then its release");
        assert!(!rig.sounding());
    }
}
