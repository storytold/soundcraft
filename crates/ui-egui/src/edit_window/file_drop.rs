//! Audio files dragged in from outside the app (a file manager, a sound library): while they
//! hover over the Edit window a ghost clip shows where the first one would land, and releasing
//! them places them there. Over an audio track's lane that is on that track at the pointer;
//! below the last track it is on new tracks at the pointer. Anywhere else the drop is left to the
//! shell, which imports at the edit selection as before.

use super::drag::drag_snap;
use super::layout::{sample_at, x_of};
use crate::SoundApp;
use crate::import::Prepared;
use crate::theme::{Tokens, regular};
use egui::{Align2, Pos2, Rect, Stroke, StrokeKind, pos2};
use serde_json::json;
use soundcraft_engine::io::DecodedImport;
use soundcraft_model::{Track, TrackId, TrackKind};
use soundcraft_time::{MAX_POSITION, Range, Samples};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::Receiver;

/// The height of the ghost of a clip that would make a new track.
const NEW_TRACK_GHOST_H: f32 = 56.0;
/// The ghost's width while the file's length is not known yet.
const UNKNOWN_LENGTH_W: f32 = 64.0;

/// Where files dragged in from outside can land, and the file hovering now.
#[derive(Default)]
pub struct FileDrops {
    /// This frame's timeline rect, when the Edit window is drawn.
    tl: Option<Rect>,
    /// The part of `tl` that is on screen: all of it, unless the Edit window is squeezed below its smallest
    /// layout and scrolls inside its panel. Files land only there.
    seen: Option<Rect>,
    /// This frame's audio lanes: where the pointer counts as over the track, the track, and the lane its active
    /// playlist is drawn in, which is where a file lands and so where its ghost is shown.
    lanes: Vec<(Rect, TrackId, Rect)>,
    /// The bottom of the lowest track row (marker and playlist lanes included) or lane of any kind.
    bottom: f32,
    /// A file of this drop already went onto the lane under the pointer: the rest make tracks.
    lane_used: bool,
    /// Where the pointer was last reported while files hovered: where the ghost is. `None` while nothing hovers,
    /// and on a system that reports no pointer during a file drag, where egui's own position is the one from
    /// before the drag.
    pointer: Option<Pos2>,
    /// The time under `pointer` when the ghost was last drawn, before snapping; `None` while no ghost is shown.
    shown_time: Option<Samples>,
    /// Where the files waiting to be routed were released ([`FileDrops::released`]).
    release: Option<Pos2>,
    /// The time the ghost stood for at the release, before snapping, when the files were released on their ghost.
    /// They land there even if the timeline scrolled since (playback turning the page in the pass of the release),
    /// when the same point on screen has become another time.
    release_time: Option<Samples>,
    hover: Option<Hover>,
    /// The file being dragged from one of the app's own lists.
    dragged: Option<PathBuf>,
    /// That file is, or may be, kept online: its length isn't looked up for the ghost, which would download it.
    dragged_online: bool,
    /// Held by the worker decoding a hovering file for as long as it runs: one at a time, however often files
    /// are dragged in and out.
    decoding: std::sync::Arc<()>,
    /// How many hover decodes were started.
    #[cfg(test)]
    pub(crate) hover_starts: usize,
}

/// The first hovering audio file, decoded in the background for its length. A drop that comes
/// after the decode places that audio at once instead of reading the file again.
struct Hover {
    path: PathBuf,
    rate: u32,
    /// How a file at another rate is converted, as set when the decode started.
    quality: soundcraft_engine::SrcQuality,
    /// The file's size and modification time when the decode started. A drop reuses the decode only if the file
    /// still has them: one written to meanwhile is read again. `None` when they could not be read.
    stamp: Option<Stamp>,
    /// The worker's answer to come; `None` once it came (or the worker is gone), and for a file kept online.
    rx: Option<Receiver<Result<DecodedImport, String>>>,
    decoded: Option<DecodedImport>,
    /// The length of a file that is not decoded before it is dropped, once it is known (0 until then).
    length: Arc<AtomicUsize>,
}

/// What tells that a file was written to: its size and modification time.
type Stamp = (u64, std::time::SystemTime);

fn stamp(path: &Path) -> Option<Stamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// Whether the pointer's position was reported in this pass (not carried over from an earlier one).
fn pointer_reported(i: &egui::InputState) -> bool {
    i.events.iter().any(|e| matches!(e, egui::Event::PointerMoved(_)))
}

impl FileDrops {
    /// Files were released in this pass. Where: where their ghost was last shown, so that they land where the
    /// preview said, or else the pointer if this pass reports it. Neither known, they are not placed at a point:
    /// a position from before the drag says nothing of where they were let go, and the shell imports them as
    /// before.
    pub(crate) fn released(&mut self, i: &egui::InputState) {
        self.release = self.pointer.or_else(|| i.pointer.latest_pos().filter(|_| pointer_reported(i)));
        self.release_time = self.pointer.and(self.shown_time);
    }

    /// The session on screen was replaced: a time shown in the last one means nothing in this one.
    pub(crate) fn forget_times(&mut self) {
        self.shown_time = None;
        self.release_time = None;
    }

    /// Where the files being routed were released, if that is known.
    pub(crate) fn release_point(&self) -> Option<Pos2> {
        self.release
    }
}

/// Starts dragging the audio file at `path` from one of the app's own lists. It goes where a file dragged in
/// from outside would, and nowhere when it is released anywhere else. One kept `online` is downloaded only then.
pub(crate) fn drag(app: &mut SoundApp, path: &Path, online: bool) {
    if placeable(path) {
        app.file_drops.dragged = Some(path.to_path_buf());
        app.file_drops.dragged_online = online;
    } else if is_movie(path) {
        // A double-click reads a movie's sound, so it doesn't help with one that has none.
        app.ui.say(crate::localization::text("Only audio files can be dragged onto a track.").to_owned());
    } else {
        app.ui.say(crate::localization::text("Only audio files can be dragged onto a track. Double-click this one instead.").to_owned());
    }
}

/// Escape lets go of a file dragged from one of the app's own lists, and does nothing else then.
pub(crate) fn cancel_on_escape(app: &mut SoundApp, ctx: &egui::Context) {
    if app.file_drops.dragged.is_some() && crate::framework::take_escape(ctx) {
        app.file_drops.dragged = None;
    }
}

/// Whether the system took a touch away, for a gesture of its own. egui still counts the button as down then, and the
/// next tap would let go of what was dragged.
pub(crate) fn touch_cancelled(ctx: &egui::Context) -> bool {
    ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Touch { phase: egui::TouchPhase::Cancel, .. })))
}

/// Releases the file dragged from one of the app's own lists once the button is up.
fn release_dragged(app: &mut SoundApp, ctx: &egui::Context, flip: bool) {
    if touch_cancelled(ctx) {
        app.file_drops.dragged = None;
        return;
    }
    // Where it was let go: in the same input the pointer may have moved on, gone (a finger) or been pressed again.
    let released = super::drag::released_at(ctx);
    if released.is_none() && ctx.input(|i| i.pointer.primary_down()) {
        return;
    }
    let Some(path) = app.file_drops.dragged.take() else { return };
    let at = released.or_else(|| ctx.input(|i| i.pointer.latest_pos()));
    // Released on its ghost it lands at the time the ghost stood for, also when the timeline moved since.
    app.file_drops.release_time = app.file_drops.shown_time.filter(|_| at == app.file_drops.pointer);
    if take(app, ctx, &path, at, flip) {
        crate::panels::workspace::stop(app);
    }
}

/// The name of the dragged file beside the pointer, and a pointer that says whether it can be released there.
fn follow_pointer(app: &SoundApp, ctx: &egui::Context, path: &Path, p: Pos2, lands: bool) {
    let home = app.ui.show_workspace && ctx.layer_id_at(p).is_some_and(|l| l.order != egui::Order::Background);
    ctx.set_cursor_icon(if lands || home { egui::CursorIcon::Grabbing } else { egui::CursorIcon::NoDrop });
    let Some(name) = path.file_name().map(|n| n.to_string_lossy().into_owned()) else { return };
    let t = Tokens::current();
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("file_drag_name")));
    let line = painter.layout_no_wrap(name, regular(11.0), t.text);
    let tag = Rect::from_min_size(p + egui::vec2(14.0, 10.0), line.size()).expand2(egui::vec2(6.0, 3.0));
    painter.rect(tag, 3.0, t.panel_bg2, Stroke::new(1.0, t.accent), StrokeKind::Inside);
    painter.galley(tag.min + egui::vec2(6.0, 3.0), line, t.text);
}

/// Where a file released at the pointer goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Landing {
    /// The audio track under the pointer and the lane of its active playlist; `None` below the last track (new
    /// tracks).
    pub(crate) track: Option<(TrackId, Rect)>,
    pub(crate) at: Samples,
}

impl FileDrops {
    /// Forget last frame's lanes.
    pub(crate) fn begin_frame(&mut self) {
        self.tl = None;
        self.seen = None;
        self.lanes.clear();
        self.bottom = f32::NEG_INFINITY;
        self.lane_used = false;
    }

    /// The Edit window's timeline is drawn in `tl` this frame, and what lies outside `clip` is not on screen.
    pub(super) fn timeline(&mut self, tl: Rect, clip: Rect) {
        self.tl = Some(tl);
        self.seen = Some(tl.intersect(clip));
        self.bottom = self.bottom.max(tl.min.y);
    }

    /// A track's whole row, marker lane and alternate playlists included, ends at `bottom` this frame: only what
    /// lies below the last row is room for new tracks.
    pub(super) fn row(&mut self, bottom: f32) {
        self.bottom = self.bottom.max(bottom);
    }

    /// `track`'s lane is drawn at `lane` this frame.
    pub(super) fn lane(&mut self, track: &Track, lane: Rect) {
        self.bottom = self.bottom.max(lane.max.y);
        if track.kind == TrackKind::Audio {
            self.lanes.push((lane, track.id, lane));
        }
    }

    /// One of `track`'s alternate playlists is drawn at `lane` this frame. A file released there lands on the
    /// track, which means on its active playlist: the import has no other. So the ghost and the outline are
    /// shown on the active playlist's lane, where the file will be and where a clip already there would give way.
    pub(super) fn alternate_lane(&mut self, track: &Track, lane: Rect) {
        self.bottom = self.bottom.max(lane.max.y);
        if let Some(active) = self.lanes.iter().find(|(_, id, _)| *id == track.id).map(|(.., active)| *active) {
            self.lanes.push((lane, track.id, active));
        }
    }
}

#[cfg(test)]
impl FileDrops {
    /// The length of the hovering file, once it is known.
    pub(crate) fn hover_frames(&self) -> Option<usize> {
        self.hover.as_ref().and_then(Hover::frames)
    }

    /// Stands in for a hover decode that is still running, until the returned value is dropped.
    pub(crate) fn hold_decoder(&self) -> std::sync::Arc<()> {
        self.decoding.clone()
    }
}

/// Whether something lies over the Edit window at `p`: a modal, a dialog, a floating window or a menu. A file
/// released there was not aimed at the track underneath.
fn covered(app: &SoundApp, ctx: &egui::Context, p: Pos2) -> bool {
    crate::framework::overlay_open(app, ctx) || ctx.layer_id_at(p).is_some_and(|layer| layer.order != egui::Order::Background)
}

/// Where a file released at `p` would land, if the Edit window takes it there. `flip` reverses
/// grid snapping, as Command/Ctrl does for other drags.
pub(crate) fn landing(app: &SoundApp, p: Pos2, flip: bool) -> Option<Landing> {
    landing_at(app, p, None, flip)
}

/// [`landing`], with the time `p` stands for given by `time` (before snapping) when it is known from an earlier
/// frame, instead of read from the timeline as it is scrolled now.
fn landing_at(app: &SoundApp, p: Pos2, time: Option<Samples>, flip: bool) -> Option<Landing> {
    let d = &app.file_drops;
    // A point in a part of the timeline that is scrolled out of its panel is over something else on screen.
    let tl = d.tl.filter(|_| d.seen.is_some_and(|seen| seen.contains(p)))?;
    let s = app.engine.session();
    let at = drag_snap(s, time.unwrap_or_else(|| sample_at(s, tl, p.x)).max(0), flip);
    if let Some((_, track, active)) = d.lanes.iter().rev().find(|(over, ..)| over.contains(p)) {
        return Some(Landing { track: Some((*track, *active)), at });
    }
    (p.y >= d.bottom).then_some(Landing { track: None, at })
}

/// Containers that usually hold a picture: the shell decides what a dropped one is, so that a movie is not
/// taken for its soundtrack (the audio decoder reads these too).
const MOVIE_CONTAINERS: [&str; 5] = ["mp4", "mov", "m4v", "mkv", "webm"];

/// Whether `path` is named as a movie, in any case.
pub(crate) fn is_movie(path: &Path) -> bool {
    path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| MOVIE_CONTAINERS.iter().any(|m| e.eq_ignore_ascii_case(m)))
}

/// A file this app can place from its path: audio by its name, named in full. Movies are left to the shell.
pub(crate) fn placeable(path: &Path) -> bool {
    path.is_absolute() && !is_movie(path) && crate::sampler_window::is_audio_name(path)
}

/// Place the dropped audio file at `path`, released at `pos`, where [`landing`] says. False when
/// the Edit window does not take it there: the shell imports it as before.
pub(crate) fn take(app: &mut SoundApp, ctx: &egui::Context, path: &Path, pos: Option<Pos2>, flip: bool) -> bool {
    if !placeable(path) {
        return false;
    }
    let shown = app.file_drops.release_time;
    let Some(land) = pos.filter(|p| !covered(app, ctx, *p)).and_then(|p| landing_at(app, p, shown, flip)) else { return false };
    let Ok(text) = crate::dialogs::unicode(path) else { return false };
    let mut params = json!({"path": text, "at": land.at});
    // Several files dropped on a lane: the first goes on that track, the others beside it.
    let lane = land.track.filter(|_| !app.file_drops.lane_used).map(|(track, _)| track);
    if let Some(track) = lane
        && let Some(o) = params.as_object_mut()
    {
        o.insert("track".into(), json!(track.0));
        o.insert("new_tracks".into(), json!(false));
    }
    let rate = app.engine.session().sample_rate.hz();
    // What hovering already has of this file: its audio, or the decode under way, which the import waits for.
    let prepared = match app.file_drops.hover.take() {
        // A file that changed since the decode started (or whose state is unknown) is read again.
        Some(mut h) if h.path == path && (h.rate, h.quality) == (rate, app.engine.src_quality()) && h.stamp.is_some() && h.stamp == stamp(path) => {
            h.poll();
            match (h.decoded, h.rx) {
                (Some(decoded), _) => Prepared::Ready(Box::new(decoded)),
                #[cfg(not(target_arch = "wasm32"))]
                (None, Some(rx)) => Prepared::Decoding { rate, rx },
                _ => Prepared::No,
            }
        }
        _ => Prepared::No,
    };
    // On a lane the file goes over what lies there, as far as it is long: to the end of the timeline while that
    // isn't known.
    if let Some(track) = lane {
        let end = match &prepared {
            Prepared::Ready(decoded) => land.at.saturating_add(Samples::try_from(decoded.frames()).unwrap_or(Samples::MAX)),
            _ => MAX_POSITION,
        };
        if app.would_cover_unshown_take(&[(track, Range::new(land.at, end))]) {
            super::drag::refuse_changed_drop(app);
            return true;
        }
        app.file_drops.lane_used = true;
    }
    crate::import::place(app, params, prepared);
    true
}

impl Hover {
    #[cfg(not(target_arch = "wasm32"))]
    /// Starts decoding `path` on a worker that holds `running` until it is done (converting at `quality`), holding
    /// at most `room` samples in memory ([`soundcraft_engine::io::remaining_beside_disk`]): a longer file fails
    /// here, and is read again in its turn once dropped, which can convert it to disk. A `saved` session gets its
    /// own copy of a file long enough to play from disk, made when it is dropped: until then only its header is read.
    /// A file kept online is left alone: reading it would download it, and it may never be released here.
    fn start(
        path: &Path,
        rate: u32,
        quality: soundcraft_engine::SrcQuality,
        room: u64,
        saved: bool,
        ctx: &egui::Context,
        running: std::sync::Arc<()>,
    ) -> Option<Hover> {
        let text = crate::dialogs::unicode(path).ok()?.to_string();
        // Taken before the file is read, so a write during the decode shows.
        let stamp = stamp(path);
        if std::fs::metadata(path).is_ok_and(|m| soundcraft_engine::io::kept_online(&m)) {
            return Some(Hover { path: path.to_path_buf(), rate, quality, stamp, rx: None, decoded: None, length: Arc::default() });
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = ctx.clone();
        let length = Arc::new(AtomicUsize::new(0));
        let known = Arc::clone(&length);
        let work = move || {
            let frames = if saved { soundcraft_engine::io::frames_on_disk(Path::new(&text), rate) } else { None };
            let _ = tx.send(match frames {
                Some(frames) => {
                    known.store(frames, Ordering::Relaxed);
                    Err("read when it is dropped".to_owned())
                }
                None => soundcraft_engine::io::decode_import(&text, rate, quality, room).map_err(|e| e.to_string()),
            });
            drop(running);
            ctx.request_repaint();
        };
        std::thread::Builder::new().name("audio-hover".into()).spawn(work).ok()?;
        Some(Hover { path: path.to_path_buf(), rate, quality, stamp, rx: Some(rx), decoded: None, length })
    }

    #[cfg(target_arch = "wasm32")]
    fn start(_: &Path, _: u32, _: soundcraft_engine::SrcQuality, _: u64, _: bool, _: &egui::Context, _: std::sync::Arc<()>) -> Option<Hover> {
        None
    }

    /// The file's length, once it is known.
    fn frames(&self) -> Option<usize> {
        let header = Some(self.length.load(Ordering::Relaxed)).filter(|frames| *frames > 0);
        self.decoded.as_ref().map(DecodedImport::frames).or(header)
    }

    fn poll(&mut self) {
        let Some(rx) = &self.rx else { return };
        match rx.try_recv() {
            Ok(done) => {
                self.decoded = done.ok();
                self.rx = None;
            }
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.rx = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
}

/// Draw the ghost of the file hovering over the Edit window, and keep its length ready. Places a file dragged
/// from one of the app's own lists when it is released. Call it once a frame, after the drops of the frame were
/// routed.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let (path, reported, flip) = ctx.input(|i| {
        let path = i.raw.hovered_files.iter().filter_map(|f| f.path.clone()).find(|p| placeable(p));
        (path, i.pointer.latest_pos().filter(|_| pointer_reported(i)), i.modifiers.command)
    });
    release_dragged(app, ctx, flip);
    let dragged = app.file_drops.dragged.clone();
    let inside = path.is_none() && dragged.is_some();
    // The app sees the pointer all through a drag of its own.
    let reported = if inside { ctx.input(|i| i.pointer.latest_pos()) } else { reported };
    let Some(path) = path.or(dragged) else {
        app.file_drops.pointer = None;
        app.file_drops.shown_time = None;
        // Nothing hovers any more (dropped or taken away). Audio that is ready is let go; a decode still running
        // is kept until it ends, so the same file dragged back in does not start another.
        if let Some(h) = &mut app.file_drops.hover {
            h.poll();
            if h.rx.is_none() {
                app.file_drops.hover = None;
            }
        }
        return;
    };
    // Only a position reported during the drag: no ghost at a place the pointer left before it.
    if reported.is_some() {
        app.file_drops.pointer = reported;
    }
    let p = app.file_drops.pointer;
    let rate = app.engine.session().sample_rate.hz();
    if app.file_drops.hover.as_ref().is_some_and(|h| h.path != path || h.rate != rate) {
        // Another file: a decode of the last one ends unheard, and this one's waits for it.
        app.file_drops.hover = None;
    }
    let land = p.filter(|p| !covered(app, ctx, *p)).and_then(|p| landing(app, p, flip));
    if let Some(p) = p.filter(|_| inside) {
        follow_pointer(app, ctx, &path, p, land.is_some());
    }
    // What the ghost drawn below stands for, kept for the release.
    app.file_drops.shown_time = match (land, p, app.file_drops.tl) {
        (Some(_), Some(p), Some(tl)) => Some(sample_at(app.engine.session(), tl, p.x)),
        _ => None,
    };
    // Decoded only over a place that would take it, and one file at a time.
    let looked_into = !(inside && app.file_drops.dragged_online);
    if land.is_some() && looked_into && app.file_drops.hover.is_none() && std::sync::Arc::strong_count(&app.file_drops.decoding) == 1 {
        let room = soundcraft_engine::io::remaining_beside_disk(app.engine.session());
        app.file_drops.hover =
            Hover::start(&path, rate, app.engine.src_quality(), room, app.engine.path.is_some(), ctx, app.file_drops.decoding.clone());
        #[cfg(test)]
        if app.file_drops.hover.as_ref().is_some_and(|h| h.rx.is_some()) {
            app.file_drops.hover_starts += 1;
        }
    }
    let frames = app.file_drops.hover.as_mut().and_then(|h| {
        h.poll();
        h.frames()
    });
    let Some(land) = land else { return };
    let Some(tl) = app.file_drops.tl else { return };
    let s = app.engine.session();
    let t = Tokens::current();
    let row = match land.track {
        Some((_, lane)) => lane,
        None => Rect::from_min_max(pos2(tl.min.x, app.file_drops.bottom), pos2(tl.max.x, app.file_drops.bottom + NEW_TRACK_GHOST_H)),
    };
    let x0 = x_of(s, tl, land.at);
    let x1 = frames.map_or(x0 + UNKNOWN_LENGTH_W, |n| x_of(s, tl, land.at + Samples::try_from(n).unwrap_or(Samples::MAX)));
    let ghost = Rect::from_min_max(pos2(x0, row.min.y), pos2(x1.max(x0 + 2.0), row.max.y)).intersect(tl);
    let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::unique("file_drop_ghost"))).with_clip_rect(tl);
    if land.track.is_some() {
        painter.rect_stroke(row.intersect(tl), 0.0, Stroke::new(2.0, super::drop_mark(&t)), StrokeKind::Inside);
    }
    painter.rect_filled(ghost, 3.0, t.accent.gamma_multiply(0.35));
    painter.rect_stroke(ghost, 3.0, Stroke::new(1.0, super::drop_mark(&t)), StrokeKind::Inside);
    if let Some(name) = path.file_stem().and_then(std::ffi::OsStr::to_str) {
        painter.with_clip_rect(ghost).text(pos2(ghost.min.x + 4.0, ghost.min.y + 3.0), Align2::LEFT_TOP, name, regular(10.0), t.text);
    }
}

#[cfg(test)]
mod tests {
    use super::{Hover, placeable};
    use std::path::Path;

    #[test]
    fn audio_is_placed_at_the_pointer_and_movies_are_left_to_the_shell() {
        let root = if cfg!(windows) { "C:\\drops\\" } else { "/drops/" };
        for name in ["door.wav", "door.AIF", "door.flac", "door.m4a"] {
            assert!(placeable(Path::new(&format!("{root}{name}"))), "{name}");
        }
        for name in ["reel.mp4", "reel.MOV", "reel.m4v", "reel.mkv", "reel.webm", "notes.txt"] {
            assert!(!placeable(Path::new(&format!("{root}{name}"))), "{name}");
        }
        assert!(!placeable(Path::new("door.wav")), "a bare name cannot be read");
    }

    /// A saved session copies a long file when it is dropped, which reads it: while it hovers its header is enough.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_long_file_over_a_saved_session_is_not_read_before_it_is_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("long.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9_000_000]] };
        std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        for saved in [false, true] {
            let mut h =
                Hover::start(&wav, 48_000, soundcraft_engine::SrcQuality::Better, u64::MAX, saved, &egui::Context::default(), Default::default())
                    .unwrap();
            while h.rx.is_some() {
                std::thread::sleep(std::time::Duration::from_millis(5));
                h.poll();
            }
            assert_eq!((h.frames(), h.decoded.is_some()), (Some(9_000_000), !saved), "saved: {saved}");
        }
    }
}
