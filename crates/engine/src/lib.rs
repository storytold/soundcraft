//! The SoundCraft command engine.
//!
//! Every user-visible action is a registered command ([`cmd::CommandSpec`]): menus, shortcuts, the
//! CLI, the JSON control channel and MCP all dispatch the same commands by id with JSON params.
//! The engine owns the [`Session`] behind an `Arc` (copy-on-write), so undo snapshots are cheap.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod aaf;
mod audition;
pub mod autosave;
pub mod catalog;
pub mod catalog_more;
mod clip_effects;
pub mod clip_group_file;
pub mod cmd;
pub mod dawproject;
pub mod demo;
mod dirty;
mod disk_cache;
pub mod edit;
pub mod feature_names;
pub mod file_access;
pub mod folders;
pub mod freeze;
pub mod hosted;
pub mod input_offsets;
pub mod inspect;
pub mod io;
pub mod keys;
#[cfg(test)]
mod live;
#[cfg(any(unix, windows))]
pub use io::managed;
pub mod midi_learn;
pub mod no_input;
pub mod open_files;
pub mod plugin_catalog;
pub mod plugin_scan;
pub mod plugin_thumbnails;
pub mod record_level;
pub mod record_safe;
pub mod recovery;
pub mod score;
mod selection_repeat;
mod undo_options;
pub mod work;

use serde_json::{Value, json};
use soundcraft_model::{BusId, Clip, ClipId, Route, Session, SourceId, Tool, Track, TrackHeight, TrackId, ZoomState};
use soundcraft_time::{Range, Samples};
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use dirty::same_document;

/// The plugins of a track: its instrument, then what is in its insert slots.
pub(crate) fn track_plugins(t: &Track) -> impl Iterator<Item = &soundcraft_model::Insert> {
    t.instrument.iter().chain(t.mixer.inserts.iter().flatten())
}

/// [`track_plugins`], to change them.
pub(crate) fn track_plugins_mut(t: &mut Track) -> impl Iterator<Item = &mut soundcraft_model::Insert> {
    t.instrument.iter_mut().chain(t.mixer.inserts.iter_mut().flatten())
}

/// The plugins that play one of `files`, each with its track. `clip.clear` takes the file from them.
pub fn plugins_playing<'a>(
    s: &'a Session,
    files: &'a BTreeSet<soundcraft_model::SourceId>,
) -> impl Iterator<Item = (&'a Track, &'a soundcraft_model::Insert)> {
    s.tracks
        .iter()
        .flat_map(|t| track_plugins(t).map(move |plugin| (t, plugin)))
        .filter(|(_, plugin)| plugin.sample.is_some_and(|f| files.contains(&f)))
}

/// Every source a track's plugins play: a Sampler's sample, a Convolution Reverb's impulse response. What
/// copies, strips or reads a track's audio goes by this, so no plugin is left naming a source of
/// another session.
pub(crate) fn plugin_sources(t: &Track) -> impl Iterator<Item = soundcraft_model::SourceId> + '_ {
    track_plugins(t).filter_map(|plugin| plugin.sample)
}

pub use clip_effects::ClipEffects;
pub use cmd::{CommandInfo, CommandSpec, WAIT_FOR_NOTE, command_specs, find_command};
pub use soundcraft_dsp::offline::SrcQuality;
pub use soundcraft_model as model;
pub use soundcraft_model::{LivePlugins, LiveSlot, ZoomMode};

/// Where a command may read a hosted plugin's parameter text: the app's live instance, and
/// whether a temporary instance may be loaded ([`Engine::set_temporary_plugins`]).
pub(crate) struct PluginSources<'a> {
    pub(crate) live: Option<&'a mut dyn LivePlugins>,
    pub(crate) temporary: bool,
}

/// The record offset's range in session samples, either way: two seconds at 48 kHz. The desktop
/// app applies it; `setup.hardware` and `setup.playback_engine` check it headless too.
pub const RECORD_OFFSET_LIMIT: i64 = 96_000;

/// Upper bound on journaled commands, so a long session cannot grow memory without limit.
const MAX_JOURNAL_ENTRIES: usize = 10_000;
/// Upper bound on a single journaled entry's params (serialized), so junk fields from MCP or the
/// control channel cannot keep a huge blob alive for the life of the process.
const MAX_JOURNAL_ENTRY_BYTES: usize = 64 * 1024; // 64 KiB

/// Registers the calling thread as the UI thread for third-party plugin callbacks. Call it at
/// the start of `main`, before plugins are scanned or instantiated; offline renders driven on
/// that thread can then deliver UI-thread plugin messages between blocks.
pub fn register_plugin_ui_thread() {
    soundcraft_vst3_host::register_ui_thread();
}

/// Lets go of the third-party plugins that were dropped on another thread, such as that of an audio
/// stream that ended late: they wait for the UI thread. Call it there, once per frame.
pub fn release_dropped_plugins() {
    soundcraft_clap_host::release_dropped();
    soundcraft_vst3_host::release_dropped();
}

/// Shuts the third-party plugin hosts down, running the module exit of every plugin binary they
/// loaded. Call it at the end of `main`, once every plugin instance (mixer, player) is gone: a
/// plugin that has been used can crash when its module exit only runs from an exit handler. It also
/// stops the CLAP and VST3 scan helper processes that are still running and starts no more, so a
/// scan the user began just before quitting leaves no helper behind.
pub fn shutdown_plugin_hosts() {
    soundcraft_clap_host::shutdown();
    soundcraft_vst3_host::shutdown();
}

/// The number a new memory location gets: one past the highest, or the lowest free one when that
/// is taken (the highest is `u32::MAX`), so no two locations share a number.
pub fn free_marker_number(s: &Session) -> u32 {
    let used = |n: u32| s.markers.iter().any(|m| m.number == n);
    let next = s.markers.iter().map(|m| m.number).max().unwrap_or(0).checked_add(1).filter(|n| !used(*n));
    // A session cannot hold u32::MAX locations, so a free number exists.
    next.or_else(|| (1..=u32::MAX).find(|n| !used(*n))).unwrap_or(1)
}

/// Where Play and Record start while stopped, and the range they cover if there is one: the timeline selection, which is
/// the edit selection while the two are linked.
pub fn playback_range(s: &Session) -> soundcraft_time::Range {
    if s.edit.link_timeline_edit { s.edit.selection } else { s.edit.timeline_selection }
}

/// A new [`soundcraft_model::AutoName::id`] for a scheme in `s`: a hash of a counter, never 0 and
/// not held by another scheme in `s`. Native builds seed the hash from the system, so each run of
/// the app gives other ids.
pub fn new_scheme_id(s: &Session) -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    loop {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        let id = h.finish();
        if id != 0 && !s.auto_names.values().any(|a| a.id == id) {
            return id;
        }
    }
}

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum EngineError {
    #[error("unknown command `{0}`")]
    UnknownCommand(String),
    #[error("`{0}` is not available: {1}")]
    Disabled(String, String),
    #[error("bad parameters for `{0}`: {1}")]
    BadParams(String, String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Io(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("internal error in `{0}`: {1}")]
    Internal(String, String),
    #[error("{0}")]
    MissingInput(io::MissingInput),
}

impl EngineError {
    /// Why `mix.record_arm` leaves an audio track as it is during a record pass. A refused call
    /// returns it; a host shows it too when a call changed other tracks and left audio ones.
    pub fn audio_record_arm_locked() -> Self {
        Self::Disabled("mix.record_arm".into(), "an audio track's record enable can't change while recording".into())
    }
}

pub type Result<T> = std::result::Result<T, EngineError>;

/// Whether `track` keeps its input while a record pass runs: a record-enabled audio track, or one
/// Record Safe took out of record during the pass (in `safe_takes`, [`Engine::safe_takes`]), whose
/// take file holds that input. (A MIDI or instrument track may change: its take ends there.)
pub(crate) fn keeps_input_in_pass(track: &soundcraft_model::Track, safe_takes: &[TrackId]) -> bool {
    track.kind.has_playlist() && !track.kind.is_midi() && (track.mixer.record_arm || safe_takes.contains(&track.id))
}

/// Why `transport.half_speed` is refused in Record Ready: the pass would record at half speed,
/// which is not available yet. Record Ready stays on.
pub const HALF_SPEED_RECORD_REFUSED: &str =
    "half-speed recording is not available yet. Record Ready stays on: press Play or Space to record at normal speed; Record again or Stop cancels.";

/// Requests for the transport/audio engine, drained by the host app each frame.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum TransportRequest {
    /// Stop the old session's transport without applying stop-time edits to the new document.
    ResetSession,
    Play,
    /// Start playing at this position (or move there if already playing), ignoring the selection.
    PlayFrom(Samples),
    Stop,
    TogglePlay,
    /// Record, or punch out of the running pass. A Record that starts a pass gives it this choice
    /// over edit-locked clips ([`Engine::over_edit_locked`]); one that ends a pass keeps the pass's.
    Record(io::OverEditLocked),
    /// Cmd+. (Ctrl+. off macOS): while recording, or in the post-roll after an automatic punch-out,
    /// stop and discard the take (in Loop Record every pass of it), leaving no clip, file or undo
    /// step; otherwise Stop.
    CancelTake,
    /// Record, into this selection: the one that was played ([`playback_range`]) when the Record was asked. A command
    /// after it (Return to Zero) moved the selection before the host started the pass. It carries that Record's choice
    /// over edit-locked clips.
    RecordInto(soundcraft_time::Range, io::OverEditLocked),
    /// Move the transport here. A move during a record pass (a loop pass too) ends the pass at
    /// the moment of the move, and the transport plays on from here in a line, without recording.
    Locate(Samples),
    /// Rewind or Fast Forward: a step of the transport to here. One that ends a record pass also
    /// stops the transport here; otherwise it is a locate.
    Step(Samples),
    /// Go to End: a locate to the end of the session. One that ends a loop pass also stops the
    /// transport there; after a pass in a line the transport plays on, as on any locate.
    GoToEnd(Samples),
    /// Move the transport to the selection that is played ([`playback_range`]), just moved here. During a record pass the
    /// transport stays put and recording goes on; the selection applies once the transport stops.
    Cue(Samples),
    /// A locate to zero that also stops the transport when it ends a record pass (a loop pass
    /// too). The host decides when it handles the request, so a pass that a Record queued just
    /// before is ended too.
    /// A host whose transport is stopped once it has handled this also brings the timeline start
    /// into view.
    ReturnToZero,
    PlaySelection,
    /// Audition captured bounds once without moving the edit selection on stop.
    AuditionRange(soundcraft_time::Range),
    /// Play this range the way `Play` plays the selection ([`playback_range`]), also while playing: a running transport
    /// starts over with the range's end or loop.
    PlayRange(soundcraft_time::Range),
    Pause,
    HalfSpeed,
    /// The Record button: from stop, arm the transport (Record Ready) or disarm it again; while
    /// the transport runs, the same as [`TransportRequest::Record`]. `Record` itself records now:
    /// from stop it starts the pass at once (F12, Cmd+Space), while playing it punches in.
    RecordReady,
    Scrub(Samples),
    AllNotesOff,
    /// Sound (`velocity` 1..=127) or release (`velocity` 0) `note` on `track`'s instrument, whether
    /// or not the track is armed or monitored; `note: None` releases every auditioned note on the
    /// track. See `midi.audition`.
    Audition {
        track: TrackId,
        note: Option<u8>,
        velocity: u8,
    },
    /// Play this file, which is not in the session, from second `at` of it on, past the session's mix
    /// ([`Engine::take_preview`] has it open). See `file.preview_audio`.
    Preview {
        path: String,
        at: f64,
    },
    PreviewStop,
}

impl TransportRequest {
    /// Whether it moves the playhead to a place of its own, as a locate does.
    pub fn moves_playhead(&self) -> bool {
        matches!(self, Self::Locate(_) | Self::Step(_) | Self::GoToEnd(_) | Self::Cue(_) | Self::ReturnToZero)
    }
}

/// Snapshot of the transport reported back by the host (playback position etc.).
#[derive(Debug, Clone, Copy, PartialEq, Default, serde::Serialize)]
pub struct TransportStatus {
    pub playing: bool,
    pub recording: bool,
    /// Record Ready: Record was pressed with the transport stopped, and Play starts the pass. Only
    /// while stopped; the host clears it when a pass or playback starts.
    pub record_ready: bool,
    /// Record Ready with Wait for Note on: the first MIDI event a record-enabled MIDI or
    /// instrument track listens to starts the pass. The host sets it.
    pub waiting_for_note: bool,
    pub position: Samples,
    /// True after Pause: the next Play continues from `position` instead of the edit selection.
    /// It holds only while the edit selection is still the one Pause left ([`Engine::is_paused`]);
    /// `edit.select` with a start or clips clears it, even onto the same selection. So does a
    /// locate that lands on the start of the edit selection (the usual locate, which moves the
    /// insertion there): Play then starts at that point in the normal way, with its pre-roll.
    /// A locate inside a range that stays selected keeps the pause and moves the playhead.
    pub paused: bool,
    /// The edit selection at the moment of Pause, updated by a locate that keeps the pause. A
    /// different selection since then ends the pause. The host clears it with `paused`.
    #[serde(skip)]
    pub paused_selection: Option<soundcraft_time::Range>,
}

/// Clipboard contents: per-track clip copies relative to the copied range start.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Clipboard {
    pub length: Samples,
    pub tracks: Vec<Vec<Clip>>,
    /// Visible duration at copy time. An ordinary paste keeps the underlying clip's trim handles,
    /// whereas merging materializes only its selected MIDI events, even after a tempo change.
    pub midi_tick_lengths: std::collections::BTreeMap<soundcraft_model::ClipId, i64>,
    /// The Clip Effects and recorded tempos of the copied clips that have any, as they were at the copy.
    pub effects: std::collections::BTreeMap<soundcraft_model::ClipId, ClipEffects>,
    /// Where the copied MIDI clips were in musical time, from the start of the copied range: a paste where the tempo is
    /// another one fits them to it.
    pub midi_places: std::collections::BTreeMap<soundcraft_model::ClipId, edit::TickSpan>,
    /// The tempos at copy time and where the copied range started: automation pasted with MIDI clips stays with their notes.
    pub copied_at: Option<(soundcraft_time::TempoMap, soundcraft_time::SampleRate, Samples)>,
    pub automation: Vec<Vec<soundcraft_model::AutomationLane>>,
    /// Per track, the curve of each lane with breakpoints as it played over the copied range, its
    /// edge values included (Cut and Copy only). Automation Follows Edit pastes it outside Shuffle;
    /// Shuffle pastes and the other automation pastes use `automation`, which holds only the
    /// breakpoints inside the range.
    pub automation_curves: Vec<Vec<soundcraft_model::AutomationLane>>,
    /// Copy Special › Clip Gain: per track, (offset from the copied range start, dB) breakpoints.
    pub clip_gain: Vec<Vec<(Samples, f32)>>,
    /// Copy Special › Clip Effects: clip-effect settings (`param` → value) of the first copied clip.
    pub clip_effects: Vec<(String, f64)>,
    /// Markers inside the copied range (starts relative to it), for Paste Special › Merge Markers.
    pub markers: Vec<soundcraft_model::MemoryLocation>,
    /// Copied track markers that left [`markers`](Self::markers) for good, because the session
    /// changed or their track's ID went to another track: Merge Markers reports them as skipped.
    pub dropped_markers: usize,
    /// Tracks of the copied track markers that are not in the document now. Undo can bring one back.
    pub gone_tracks: Vec<soundcraft_model::TrackId>,
    /// How far the copied range started after a grid line; Relative Grid pastes keep it.
    pub grid_offset: Samples,
    /// Original insertion point when the clipboard was populated by Cut.
    pub cut_from: Option<Samples>,
    /// Copy Special › Automation: pasting it leaves the clips alone, in Shuffle mode too.
    pub automation_only: bool,
    /// The Auto Rename schemes of the copied clips, keyed as in their `auto_name`.
    pub auto_names: std::collections::BTreeMap<u64, soundcraft_model::AutoName>,
    /// The audio sources of the copied clips, as the session they came from held them.
    pub sources: Vec<CopiedSource>,
    /// The sample rate of the session the audio clips were copied from, which their positions count in.
    pub source_rate: Option<u32>,
    /// The movies of the copied video clips, as the session they came from held them.
    pub videos: Vec<soundcraft_model::VideoSource>,
}

/// A source of a copied clip: its entry in the session and its audio, if it was loaded.
#[derive(Debug, Clone)]
pub struct CopiedSource {
    pub source: soundcraft_model::Source,
    pub audio: Option<soundcraft_model::PoolAudio>,
}

/// Whether both are the same decoded audio (not just equal-looking).
fn same_audio(a: &soundcraft_model::PoolAudio, b: &soundcraft_model::PoolAudio) -> bool {
    use soundcraft_model::PoolAudio::{Paged, Resident};
    match (a, b) {
        (Resident(x), Resident(y)) => Arc::ptr_eq(x, y),
        (Paged(x), Paged(y)) => Arc::ptr_eq(x, y),
        _ => false,
    }
}

/// Whether `s` already holds the copied source under its number: the very same audio, or, offline,
/// the same recording at the same path.
fn held_in(copied: &CopiedSource, s: &Session) -> bool {
    let old = copied.source.id;
    s.source(old).is_some_and(|h| match &copied.audio {
        Some(audio) => s.pool.media(old).is_some_and(|a| same_audio(a, audio)),
        None => {
            let c = &copied.source;
            h.name == c.name
                && h.channels == c.channels
                && h.frames == c.frames
                && h.media_identity == c.media_identity
                && h.reference.digest == c.reference.digest
                && anchored(h, s).path == c.path
        }
    })
}

impl PartialEq for CopiedSource {
    fn eq(&self, other: &Self) -> bool {
        let audio = match (&self.audio, &other.audio) {
            (Some(a), Some(b)) => same_audio(a, b),
            (None, None) => true,
            _ => false,
        };
        self.source == other.source && audio
    }
}

/// `src` of `s` as the clipboard keeps it. A saved source's relative path means `s`'s folder, not
/// the folder of the session a paste goes into, so it is made absolute, loaded or not.
fn anchored(src: &soundcraft_model::Source, s: &Session) -> soundcraft_model::Source {
    let mut source = src.clone();
    anchor(&mut source.path, s);
    source
}

/// `path` as `s` holds it, made absolute when it is relative to `s`'s folder.
fn anchor(path: &mut String, s: &Session) {
    if std::path::Path::new(path.as_str()).is_relative()
        && let Some(folder) = &s.folder
    {
        // The folder itself is relative when the session was opened by a relative path.
        let joined = folder.join(&*path);
        *path = std::path::absolute(&joined).unwrap_or(joined).to_string_lossy().into_owned();
    }
}

/// The movie `id` of `s` as the clipboard keeps it: with an absolute path, as in [`anchored`].
fn anchored_video(id: soundcraft_model::SourceId, s: &Session) -> Option<soundcraft_model::VideoSource> {
    let mut video = s.video(id)?.clone();
    anchor(&mut video.path, s);
    Some(video)
}

/// The number under which `s` holds the copied movie: its own, or that of another entry for the same
/// file. Only the path says which file it is: what else an entry records about the movie, and whether
/// the file was found, don't count.
fn video_held_in(copied: &soundcraft_model::VideoSource, s: &Session) -> Option<soundcraft_model::SourceId> {
    let same = |id: &soundcraft_model::SourceId| anchored_video(*id, s).is_some_and(|v| v.path == copied.path);
    std::iter::once(copied.id).chain(s.videos.iter().map(|v| v.id)).find(same)
}

impl Clipboard {
    /// Store one track of range-relative clips and capture the source tempo before a paste.
    pub(crate) fn push_clips(&mut self, session: &Session, range_start: Samples, clips: Vec<Clip>) {
        for clip in &clips {
            let effects = ClipEffects::of_copy(session, clip, range_start);
            if effects != ClipEffects::default() {
                self.effects.insert(clip.id, effects);
            }
            if matches!(clip.content, soundcraft_model::ClipContent::Midi { .. }) {
                let start = range_start.saturating_add(clip.start);
                let end = start.saturating_add(clip.length);
                let ticks = |at| session.tempo.samples_to_ticks(at, session.sample_rate);
                self.midi_tick_lengths.insert(clip.id, ticks(end).saturating_sub(ticks(start)));
                self.midi_places.insert(clip.id, edit::TickSpan::of(session, soundcraft_time::Range::new(start, end), range_start));
            }
        }
        self.tracks.push(clips);
    }

    /// Give each clip of `s` pasted from one of `copied` the Clip Effects and tempo that one was copied with.
    pub(crate) fn give_effects(&self, s: &mut Session, copied: &[Clip], pasted: &[soundcraft_model::ClipId]) {
        for (clip, new) in copied.iter().zip(pasted) {
            if let Some(effects) = self.effects.get(&clip.id) {
                effects.give(s, *new);
            }
        }
    }

    /// An empty clipboard for material copied from `range`.
    pub fn of_range(s: &Session, range: soundcraft_time::Range) -> Clipboard {
        let line = s.grid_line_at_or_before(range.start);
        Clipboard {
            length: range.len(),
            copied_at: Some((s.tempo.clone(), s.sample_rate, range.start)),
            grid_offset: range.start.saturating_sub(line),
            ..Clipboard::default()
        }
    }

    /// How long the copied range is in `s` from `at` on when it keeps its length in ticks, as MIDI does.
    pub(crate) fn range_at(&self, s: &Session, at: Samples) -> Samples {
        self.copied_at.as_ref().map_or(self.length, |(tempo, sr, start)| {
            let copied = soundcraft_time::Range::new(*start, start.saturating_add(self.length));
            edit::TickSpan::between(edit::TimeCtx { tempo, sr: *sr }, copied).length_at(s, at, self.length)
        })
    }

    /// Drop every copied track marker. Track IDs only name a track inside one session.
    pub(crate) fn drop_track_markers(&mut self) {
        let before = self.markers.len();
        self.markers.retain(|m| m.track.is_none());
        self.dropped_markers += before - self.markers.len();
        self.gone_tracks.clear();
    }

    /// The copied markers with the counts that go with them, for [`restore_track_markers`](Self::restore_track_markers).
    pub(crate) fn marker_state(&self) -> (Vec<soundcraft_model::MemoryLocation>, usize, Vec<soundcraft_model::TrackId>) {
        (self.markers.clone(), self.dropped_markers, self.gone_tracks.clone())
    }

    /// Put back the copied markers `state` held before Revert to Saved reloaded the same session
    /// ([`marker_state`](Self::marker_state)). The saved session keeps the IDs of the tracks it
    /// has, so a copied track marker whose track is still there can be pasted; one whose track the
    /// saved session lacks is left out, as when a track is deleted. A track marker whose track ID
    /// `same_track` does not vouch for as the saved session's track of that ID (the ID may have gone
    /// to another track since) is dropped for good and counted as skipped.
    pub(crate) fn restore_track_markers(
        &mut self,
        state: (Vec<soundcraft_model::MemoryLocation>, usize, Vec<soundcraft_model::TrackId>),
        now: &Session,
        same_track: impl Fn(soundcraft_model::TrackId) -> bool,
    ) {
        (self.markers, self.dropped_markers, self.gone_tracks) = state;
        let before = self.markers.len();
        self.markers.retain(|m| m.track.is_none_or(&same_track));
        self.dropped_markers += before - self.markers.len();
        let kept = &self.markers;
        self.gone_tracks.retain(|g| kept.iter().any(|m| m.track == Some(*g)));
        self.forget_gone_tracks(now, true);
    }

    /// After the document changed to `now`, by Undo or Redo (`by_history`) or by a command: keep
    /// track of which copied markers' tracks are gone. A track that comes back through Undo or Redo
    /// is the one that left, so its markers can be pasted again. A track that comes back through a
    /// command was made after the original left and may reuse its ID (Undo rewinds the ID counter),
    /// so its copied markers are dropped for good.
    pub(crate) fn forget_gone_tracks(&mut self, now: &Session, by_history: bool) {
        if self.markers.iter().all(|m| m.track.is_none()) {
            return;
        }
        let tracks: std::collections::BTreeSet<_> = self.markers.iter().filter_map(|m| m.track).collect();
        for t in tracks {
            if now.track(t).is_none() {
                if !self.gone_tracks.contains(&t) {
                    self.gone_tracks.push(t);
                }
            } else if let Some(i) = self.gone_tracks.iter().position(|g| *g == t) {
                self.gone_tracks.remove(i);
                if !by_history {
                    let before = self.markers.len();
                    self.markers.retain(|m| m.track != Some(t));
                    self.dropped_markers += before - self.markers.len();
                }
            }
        }
    }

    /// The clips a paste at `at` puts on each of `tracks`, relative to `at`, and how much time they take: MIDI clips fit
    /// the tempo there, and so does the copied range when it holds nothing but MIDI.
    pub(crate) fn clips_at(&self, s: &Session, tracks: &[TrackId], at: Samples) -> (Vec<Vec<Clip>>, Samples) {
        let placed: Vec<Vec<Clip>> = tracks
            .iter()
            .zip(&self.tracks)
            .map(|(t, clips)| {
                let mut clips = clips.clone();
                for (c, place) in clips.iter_mut().filter_map(|c| self.midi_places.get(&c.id).map(|place| (c, place))) {
                    c.start = c.start.saturating_add(at);
                    place.fit(s, *t, c, at);
                    c.start = c.start.saturating_sub(at);
                }
                clips
            })
            .collect();
        let only_midi = !self.midi_places.is_empty() && self.tracks.iter().flatten().all(|c| self.midi_places.contains_key(&c.id));
        let range = if only_midi { self.range_at(s, at) } else { self.length };
        let length = placed.iter().flatten().map(Clip::end).fold(range, Samples::max);
        (placed, length)
    }

    /// Keep a copy of the Auto Rename schemes that the copied clips use, as `s` holds them.
    pub fn keep_auto_names(&mut self, s: &Session) {
        self.auto_names = self.tracks.iter().flatten().filter_map(|c| c.auto_name).filter_map(|k| Some((k, s.auto_names.get(&k)?.clone()))).collect();
    }

    /// Keep a copy of the audio sources that the copied audio clips play, as `s` holds them, loaded
    /// or offline, and the sample rate of `s`.
    pub fn keep_sources(&mut self, s: &Session) {
        self.sources.clear();
        self.source_rate = self.tracks.iter().flatten().any(|c| c.source().is_some()).then(|| s.sample_rate.hz());
        for id in self.tracks.iter().flatten().filter_map(Clip::source) {
            if self.sources.iter().any(|c| c.source.id == id) {
                continue;
            }
            let Some(src) = s.source(id) else { continue };
            let audio = s.pool.media(id).cloned();
            self.sources.push(CopiedSource { source: anchored(src, s), audio });
        }
    }

    /// Keep a copy of the movies that the copied video clips show, as `s` holds them.
    pub fn keep_videos(&mut self, s: &Session) {
        let shown: std::collections::BTreeSet<_> = self.tracks.iter().flatten().filter_map(Clip::video_source).collect();
        self.videos = shown.into_iter().filter_map(|id| anchored_video(id, s)).collect();
    }

    /// The numbers of the copied sources whose audio `s` holds as it is ([`held_in`]).
    pub(crate) fn held_sources(&self, s: &Session) -> Vec<soundcraft_model::SourceId> {
        self.sources.iter().filter(|c| c.audio.is_some() && held_in(c, s)).map(|c| c.source.id).collect()
    }

    /// Keep the audio of the copied sources `held` (from [`Clipboard::held_sources`]) as `s` holds
    /// it now, after it replaced the audio handles (a save that moved streamed audio), so a paste
    /// into the session still finds them held.
    pub(crate) fn rehold(&mut self, s: &Session, held: &[soundcraft_model::SourceId]) {
        for c in self.sources.iter_mut().filter(|c| held.contains(&c.source.id)) {
            if let Some(audio) = s.pool.media(c.source.id) {
                c.audio = Some(audio.clone());
            }
        }
    }

    /// The clipboard tracks that a paste onto `dest` tracks places clips from: they go to the
    /// destination tracks one to one.
    fn placed_tracks(&self, dest: usize) -> std::ops::Range<usize> {
        0..dest.min(self.tracks.len())
    }

    /// The sources of the audio clips that a paste onto `dest` tracks places, of those that start
    /// less than `until` after the paste point.
    fn placed_sources(&self, dest: usize, until: Samples) -> std::collections::BTreeSet<soundcraft_model::SourceId> {
        self.placed_tracks(dest).flat_map(|i| self.tracks[i].iter().filter(|c| c.start < until).filter_map(Clip::source)).collect()
    }

    /// Why the audio that a paste onto `dest` tracks places can't go into `s`, the session of the
    /// file `file`: it was copied at another sample rate (positions count samples, and a paste
    /// doesn't convert them or the audio), or it is a linked file whose stored path `s` would
    /// refuse to open again ([`crate::io::stored_path`]) and that reopening couldn't find another
    /// way: a recording with an identity is looked for in the Media Folders then, which `in_folders`
    /// says whether they hold; one without an identity has no other way. Audio on tracks that the
    /// paste doesn't reach, clips that start `until` or later, and sources `s` already holds don't
    /// count.
    pub fn paste_refusal(
        &self,
        s: &Session,
        file: Option<&str>,
        dest: usize,
        until: Samples,
        in_folders: &dyn Fn(&soundcraft_model::Source) -> bool,
    ) -> Option<String> {
        let placed = self.placed_sources(dest, until);
        if placed.is_empty() {
            return None;
        }
        let rate = s.sample_rate.hz();
        if let Some(from) = self.source_rate.filter(|from| *from != rate) {
            return Some(format!("the audio was copied at {from} Hz and this session is at {rate} Hz"));
        }
        self.sources.iter().filter(|c| placed.contains(&c.source.id) && c.audio.is_some() && !held_in(c, s)).find_map(|c| {
            if !crate::io::linked(&c.source) {
                return None;
            }
            let why = crate::io::stored_path(&c.source.path, std::path::Path::new(file.unwrap_or_default())).err()?;
            if c.source.media_identity.is_none() {
                return Some(format!("this session couldn't open {} again ({why}): import it instead of pasting it", c.source.path));
            }
            (!in_folders(&c.source)).then(|| {
                format!(
                    "this session couldn't open {} again ({why}) and the Media Folders don't hold it: import it instead of pasting it",
                    c.source.path
                )
            })
        })
    }

    /// Before a paste onto `dest` tracks into `s`: point the copied audio clips at sources that `s`
    /// holds. A source numbered the same in `s` that has the very same audio (or, offline, names the
    /// same recording) is used as it is; any other goes into `s` under a new number, because a
    /// number only means something in the session it came from. Only the sources of clips that the
    /// paste places (those starting less than `until` after the paste point) go into `s`; the other
    /// clips get numbers `s` doesn't hold, so a later paste of them adds their sources then. A clip
    /// whose source had no entry to copy gets such a number too, and stays silent.
    pub fn adopt_sources(&mut self, s: &mut Session, dest: usize, until: Samples) {
        let placed = self.placed_sources(dest, until);
        let mut ids = std::collections::BTreeMap::new();
        for copied in &mut self.sources {
            let old = copied.source.id;
            if !held_in(copied, s) {
                let id = soundcraft_model::SourceId(s.alloc());
                copied.source.id = id;
                if placed.contains(&old) {
                    let mut src = copied.source.clone();
                    // A linked file stays linked; other loaded audio is copied into this session on Save.
                    src.unsaved = copied.audio.is_some() && !crate::io::linked(&src);
                    s.sources.push(src);
                    if let Some(audio) = &copied.audio {
                        s.pool.insert(id, audio.clone());
                    }
                }
            }
            ids.insert(old, copied.source.id);
        }
        for c in self.tracks.iter_mut().flatten() {
            if let soundcraft_model::ClipContent::Audio { source, .. } = &mut c.content {
                *source = *ids.entry(*source).or_insert_with(|| soundcraft_model::SourceId(s.alloc()));
            }
        }
    }

    /// Before a paste onto `dest` tracks into `s`: point the copied video clips at movies that `s`
    /// holds, as [`Clipboard::adopt_sources`] does for audio. A movie that `s` doesn't hold goes into
    /// it under a new number when the paste places a clip that shows it, marked offline when `s`, the
    /// session of the file `file`, would refuse to open its path again ([`crate::io::stored_path`], as
    /// reopening does), so the paste doesn't make it playable until then.
    pub fn adopt_videos(&mut self, s: &mut Session, file: Option<&str>, dest: usize, until: Samples) {
        let placed: std::collections::BTreeSet<_> = self
            .placed_tracks(dest)
            .into_iter()
            .flat_map(|i| self.tracks[i].iter().filter(|c| c.start < until).filter_map(Clip::video_source))
            .collect();
        let mut ids = std::collections::BTreeMap::new();
        for copied in &mut self.videos {
            let old = copied.id;
            copied.id = video_held_in(copied, s).unwrap_or_else(|| {
                let id = soundcraft_model::SourceId(s.alloc());
                if placed.contains(&old) {
                    let mut video = soundcraft_model::VideoSource { id, ..copied.clone() };
                    if video.offline.is_none() {
                        video.offline = crate::io::stored_path(&video.path, std::path::Path::new(file.unwrap_or_default())).err();
                    }
                    s.videos.push(video);
                }
                id
            });
            ids.insert(old, copied.id);
        }
        for c in self.tracks.iter_mut().flatten() {
            if let soundcraft_model::ClipContent::Video { source, .. } = &mut c.content {
                *source = *ids.entry(*source).or_insert_with(|| soundcraft_model::SourceId(s.alloc()));
            }
        }
    }

    /// Before a paste into `s`: point the copied clips at schemes that `s` holds. A scheme that `s`
    /// holds with the same [`AutoName::id`](soundcraft_model::AutoName::id), name, zeros and suffix
    /// is used as it is, and its numbers count on. Any other goes into `s` under a new key, counting
    /// on from where it was when it was copied.
    pub fn adopt_auto_names(&mut self, s: &mut Session) {
        let mut keys = std::collections::BTreeMap::new();
        for (k, a) in &self.auto_names {
            let held = s
                .auto_names
                .iter()
                .find(|(_, h)| a.id != 0 && h.id == a.id && h.name == a.name && h.zeros == a.zeros && h.suffix == a.suffix)
                .map(|(key, _)| *key);
            let key = match held {
                Some(key) => key,
                None => {
                    let key = s.alloc();
                    s.auto_names.insert(key, a.clone());
                    key
                }
            };
            keys.insert(*k, key);
        }
        for c in self.tracks.iter_mut().flatten() {
            c.auto_name = c.auto_name.and_then(|k| keys.get(&k).copied());
        }
        self.auto_names = keys.values().filter_map(|k| Some((*k, s.auto_names.get(k)?.clone()))).collect();
    }
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    label: String,
    /// Tells this step from every other one of this engine (see [`Engine::undo_step`]).
    step: u64,
    doc: Arc<Session>,
    /// Each setting spans the changes made by this step since its last manual override.
    before: undo_options::Options,
    after: undo_options::Options,
    /// The tracks' MIDI settings the step itself changed, by name. Undo and Redo replace `before` and
    /// `after` with what they found, so once one has run, the two no longer tell.
    midi_moved: undo_options::MidiNames,
    /// The plugin-state generations that went with `doc` (see [`Engine::state_generations`]).
    gens: Arc<SlotMarks>,
    /// The takes that went with `doc` (see [`Engine::note_recorded`]).
    takes: Arc<Vec<RecordedTake>>,
    /// Tracks whose height edit separates this snapshot from its neighbor.
    /// A cancelled fit can make the heights equal without removing the edit.
    height_boundaries: Vec<TrackId>,
    /// Of a take or an automation pass: the timeline selection as playback left it (see [`Engine::note_pass`]).
    played_to: Option<Range>,
}

impl HistoryEntry {
    /// Whether the plugin slot `at` had state generation `generation` in this step's document.
    fn has_generation(&self, at: (TrackId, usize), generation: u64) -> bool {
        self.gens.states.get(&at).copied().unwrap_or(0) == generation
    }
}

/// The plugin in a slot: an insert, or the instrument at `soundcraft_mix::INSTRUMENT_SLOT`.
fn plugin_at(s: &Session, (track, slot): (TrackId, usize)) -> Option<&soundcraft_model::Insert> {
    let t = s.track(track)?;
    if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() }
}

fn plugin_at_mut(s: &mut Session, (track, slot): (TrackId, usize)) -> Option<&mut soundcraft_model::Insert> {
    let t = s.track_mut(track)?;
    if slot == soundcraft_mix::INSTRUMENT_SLOT { t.instrument.as_mut() } else { t.mixer.inserts.get_mut(slot)?.as_mut() }
}

/// Per plugin slot (track, insert index or `soundcraft_mix::INSTRUMENT_SLOT`), the generation of
/// the plugin state the document holds for it. Absent means 0. A send slot has an entry too, past any
/// plugin slot (see [`Engine::send_generation`]).
pub type StateGenerations = std::collections::BTreeMap<(TrackId, usize), u64>;

/// What goes with a document's plugin slots, brought back by Undo and Redo.
#[derive(Debug, Clone, Default)]
struct SlotMarks {
    states: StateGenerations,
    /// See [`Engine::lanes_moved`].
    lanes: StateGenerations,
}

/// What a merged gesture's undo step displaced when it was pushed, so cancelling the gesture
/// (see [`Engine::cancel_merge`]) can put the history back as it was.
#[derive(Debug)]
struct MergeStart {
    /// The gesture's key, which only that gesture can cancel it by.
    key: String,
    /// The journal entries the gesture's own ticks made, by their number (see `Engine::journaled`),
    /// so a cancel takes out those and nothing else.
    ticks: std::collections::VecDeque<u64>,
    /// Where the gesture's step is in the Undo list.
    at: usize,
    /// The Redo list the step cleared.
    redo: Vec<HistoryEntry>,
    /// The oldest Undo entries the step pushed out at the history limit.
    evicted: Vec<HistoryEntry>,
    /// Undo snapshots before a merged Zoom Toggle Cancel rewrote their saved heights.
    undo_before_zoom_cancel: Option<Vec<HistoryEntry>>,
}

/// Most decoded imports [`Engine::offer_import`] holds at once (each can be gigabytes).
const MAX_OFFERED_IMPORTS: usize = 4;

/// A deferred command owns the token until its write succeeds or the job is dropped.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct DeferredJournalEntry {
    token: Arc<()>,
    params: Value,
}

/// What the history has where Undo or Redo during a record pass left the current document
/// otherwise ([`Engine::keep_recording_inputs`]).
#[derive(Default)]
struct HeldInputs {
    /// Tracks and the input the history has for each.
    inputs: Vec<(TrackId, Route)>,
    /// Busses kept for those inputs that the history does not have.
    busses: Vec<BusId>,
    /// The next id the history has, and the one it was raised to so that a kept bus's id is not
    /// handed out again: the history gets its own back while the document still has the raised one.
    next_id: Option<(u64, u64)>,
}

pub use cmd::midi_clipboard::NoteClipboard;
pub use cmd::view::{MIDI_ZOOM_KEY, midi_zoom};
/// A take recording placed. Undo hands out the ids of what it takes back again, so a take goes by a
/// number of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct RecordedTake {
    number: u64,
    /// The source of an audio take. It stays in the session when its clip is split, consolidated or
    /// cleared, and once it is gone there is nothing left to save. Notes have none: editing gives
    /// them to other clips.
    source: Option<SourceId>,
}

/// What the MIDI of `clips` holds, without when: how many of each note, and which controller values.
/// Cutting, joining and moving clips keeps that.
fn midi_material<'a>(clips: impl Iterator<Item = &'a Clip>) -> std::collections::BTreeMap<(u8, u8, u8, i32), usize> {
    use soundcraft_midi::CtrlKind;
    let mut out = std::collections::BTreeMap::new();
    for clip in clips {
        let soundcraft_model::ClipContent::Midi { sequence } = &clip.content else { continue };
        for n in &sequence.notes {
            *out.entry((0, n.channel, n.pitch, i32::from(n.velocity))).or_default() += 1;
        }
        // Each controller value counts like a note, so another clip's equal value doesn't stand for it.
        for c in &sequence.ctrls {
            let (kind, number) = match c.kind {
                CtrlKind::Cc(n) => (1, n),
                CtrlKind::PitchBend => (2, 0),
                CtrlKind::ChannelPressure => (3, 0),
                CtrlKind::PolyPressure(n) => (4, n),
                CtrlKind::Program => (5, 0),
            };
            *out.entry((kind, c.channel, number, c.value)).or_default() += 1;
        }
        for x in &sequence.sysex {
            *out.entry((6, x.status, 0, i32::try_from(x.data.len()).unwrap_or(i32::MAX))).or_default() += 1;
        }
    }
    out
}

/// Where send slot 0 sits in [`StateGenerations`]: past every plugin slot, below `soundcraft_mix::INSTRUMENT_SLOT`.
const SEND_GENERATION_BASE: usize = 1 << 20;

type KnownStates = std::collections::HashMap<u64, std::collections::HashSet<u64>>;

fn hash_of(value: impl std::hash::Hash) -> u64 {
    use std::hash::Hasher;
    let mut h = std::hash::DefaultHasher::new();
    value.hash(&mut h);
    h.finish()
}

/// The parameters and the state stored for a plugin, as hashes.
fn plugin_settings(plugin: &soundcraft_model::Insert) -> (u64, u64) {
    let params: Vec<(&str, u32)> = plugin.params.iter().map(|(k, v)| (k.as_str(), v.to_bits())).collect();
    (hash_of(params), hash_of(plugin.state_bytes().unwrap_or_default().as_slice()))
}

/// Whether an instance whose `known` states these are holds the settings stored as `state` with
/// `params`. With parameters it had at no read, a state from any of them will do: the host sets them.
fn holds(known: &KnownStates, params: u64, state: u64) -> bool {
    known.get(&params).map_or_else(|| known.values().any(|s| s.contains(&state)), |s| s.contains(&state))
}

/// A track an edit unfroze.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfrozen {
    /// Its name.
    pub track: String,
    /// The plugin that may have changed without saying what, when that is the reason.
    pub plugin: Option<String>,
}

/// Engine state: the document, history, clipboard and transport plumbing.
pub struct Engine {
    /// This computer's Media Folders, from its preferences.
    #[cfg(any(unix, windows))]
    pub media_catalog: managed::Settings,
    /// `media_catalog` for the thread that writes waveform overviews.
    #[cfg(any(unix, windows))]
    media_folders: io::MediaFolders,
    /// The file that keeps what the last search of the Media Folders found. Without one (the CLI),
    /// they are searched whenever they are needed.
    #[cfg(any(unix, windows))]
    pub catalog_index: Option<std::path::PathBuf>,
    /// The host searches for missing recordings in the background after opening a session.
    #[cfg(any(unix, windows))]
    pub defer_catalog: bool,
    /// How audio at another sample rate is converted to the session's as it comes in (imports,
    /// opened sessions, sampler loads, recorded takes): this computer's preference, not saved in
    /// the session. See [`Engine::set_src_quality`].
    src_quality: SrcQuality,
    /// What plugins were doing when an earlier run ended without quitting (`plugins.last_crash`). The desktop
    /// app fills it at launch.
    pub plugin_crashes: Vec<soundcraft_dsp::plugin_activity::Note>,
    /// The session that was playing through installed plugins when an earlier run ended without quitting, for
    /// `plugins.last_crash`. The desktop app fills it at launch.
    pub crashed_playing: Option<String>,
    doc: Arc<Session>,
    zoom_mode: ZoomMode,
    zoom_return_tool: Option<Tool>,
    undo: Vec<HistoryEntry>,
    /// How many undo steps were ever made.
    steps_made: u64,
    redo: Vec<HistoryEntry>,
    held_inputs: HeldInputs,
    /// The tracks Record Safe took out of record during the pass under way, whose takes go on to
    /// its end. See [`Engine::safe_takes`].
    safe_takes: Vec<TrackId>,
    /// See [`Engine::state_generations`].
    state_gens: Arc<SlotMarks>,
    /// The generation the next intentional state change gets; never reused, even after Undo.
    next_state_gen: u64,
    /// The generations Undo gave to steps that had `value` before (see [`Engine::part_undone_states`]).
    parted_gens: std::collections::BTreeMap<u64, u64>,
    pub history_limit: usize,
    pub clipboard: Clipboard,
    pub note_clipboard: NoteClipboard,
    pub transport_requests: Vec<TransportRequest>,
    pub transport: TransportStatus,
    /// The host plays live notes on an audio output: a window with an open device, not the silent
    /// clock. The window sets it; the CLI, headless MCP and tests leave it false, and
    /// `midi.audition` then says that nothing was sent.
    pub live_audio: bool,
    /// That output has stopped asking for audio, and has not asked since: `file.preview_audio` then
    /// says that nothing was sent. The window sets it.
    pub output_stalled: bool,
    /// The file `file.preview_audio` opened, for the host to play.
    #[cfg(not(target_arch = "wasm32"))]
    preview: Option<io::PreviewSource>,
    /// Document revision at the last stopped Main Counter step that kept its Edit range.
    stopped_step_revision: Option<u64>,
    /// How many inputs the audio interface has: new tracks take only those. The window sets it; `None` when not known
    /// (the CLI, headless MCP, no device), and new tracks then take In 1 to In 8.
    pub device_inputs: Option<usize>,
    /// Command journal (id, params) for macro recording / agents. Ring buffer: capped at
    /// [`MAX_JOURNAL_ENTRIES`] entries of up to [`MAX_JOURNAL_ENTRY_BYTES`] params each.
    pub journal: std::collections::VecDeque<(String, Value)>,
    /// Sequence number of each entry in `journal` (`None` for a deferred entry inserted in place),
    /// so cancelling a merged gesture removes only that gesture's ticks even after an export lands.
    journal_seqs: std::collections::VecDeque<Option<u64>>,
    /// Invocation-ordered positions between completed entries. Weak tokens let abandoned jobs
    /// release their reservation without a callback or a placeholder in the public journal.
    #[cfg(not(target_arch = "wasm32"))]
    deferred_journal: Vec<(std::sync::Weak<()>, usize)>,
    /// Path of the session file, if saved.
    pub path: Option<String>,
    /// Autosave without a window, and where unsaved work is recovered from.
    pub recovery: recovery::Recovery,
    /// Revision counter; bumps on every document change but zoom/scroll (UI caches key on it).
    pub revision: u64,
    dirty: bool,
    /// The document as last opened or saved, for `is_dirty`.
    saved: Arc<Session>,
    /// The sources of the session file at `path` after a crash recovery, until the next save: `saved`
    /// is empty then, and the file still plays them when it is opened again.
    recovered_over: Option<Arc<Session>>,
    /// Protect recovered audio even when opening an earlier version or
    /// keeping an incomplete recording plan rules out retiring the history.
    pub(crate) protect_recovered_streams: bool,
    pub(crate) recovered: Option<autosave::Recovery>,
    /// What recording placed in the document since the session was opened, saved or not. Undo and
    /// Redo move it with the document.
    takes: Arc<Vec<RecordedTake>>,
    /// The `takes` of `saved`.
    saved_takes: Arc<Vec<RecordedTake>>,
    next_take: u64,
    /// Whether the session's file no longer holds `saved`: a command replaced it with something else.
    file_replaced: bool,
    /// The lowest ID counter (`Session::next_id`) the document had when it was changed while that was
    /// below the saved file's, since the session was opened or saved, `u64::MAX` if never. Undo takes
    /// the counter back with the document, so what is made next can take the ID of a track the saved
    /// file has: a track ID from here up may no longer be the saved file's track of that ID. Undo and
    /// Redo alone change nothing here. Recovered work starts at 0: its file is an older session.
    id_floor: u64,
    /// Something of the session changed that the document can't hold ([`Self::changed_outside`]).
    changed_outside: bool,
    /// What the session's file held when this session was last opened from it or saved to it, for
    /// [`io::changed_on_disk`].
    pub(crate) file_seen: Option<blake3::Hash>,
    /// `is_dirty` as of a revision.
    dirty_at: Cell<(u64, bool)>,
    /// Gesture key for undo coalescing (see `execute_merged`).
    merge_key: Option<String>,
    /// The key every merged gesture takes while held (see `hold_merge`).
    merge_hold: Option<String>,
    /// Bands held soloed for listening, beside the session (see `audition`).
    auditions: Vec<audition::Held>,
    auditions_rev: u64,
    next_audition: u64,
    /// How many times a new session may have changed every insert, and per track and slot how many
    /// times Undo, Redo, a cancelled gesture or a command other than an in-place edit changed or
    /// replaced its insert (see [`Engine::inserts_retaken`]).
    inserts_retaken: u64,
    slots_retaken: HashMap<(TrackId, usize), u64>,
    /// The values in-place parameter commands set, newest last (see [`Engine::insert_edits_since`]).
    insert_edits: std::collections::VecDeque<InsertEdit>,
    insert_edit_seq: u64,
    /// The number of the newest edit dropped from `insert_edits`.
    insert_edits_dropped: u64,
    /// What the command running now set, logged only if it succeeds.
    staged_insert_edits: Vec<InsertEdit>,
    /// True while `execute_merged` runs a command that continues the current gesture, whose
    /// step it will drop (see `update_merge_snapshot`).
    merge_continuing: bool,
    /// Where linked controls held at the end of their range would be (see [`Engine::linked_moves`]).
    linked_moves: cmd::LinkedMoves,
    /// While such a command runs, the gesture's `undo_before_zoom_cancel` backup, moved out of the
    /// gesture's saved start so the command can patch it along with the live snapshot.
    merge_backup: Option<Vec<HistoryEntry>>,
    /// Times (ms) of the current tap-tempo series, oldest first (see `event.tap_tempo`).
    tap_times: Vec<f64>,
    /// The document the tap series' undo step restores and the one its last change left: later taps join that step
    /// while it is the last one and the document hasn't changed since, apart from navigation.
    tap_step: Option<(Arc<Session>, Arc<Session>)>,
    /// The notes being moved step by step (see `midi.notes_move`).
    note_steps: Option<cmd::NoteSteps>,
    /// The tick of the tempo change the current tap series sets; a tap that lands on another one starts a new series.
    tap_event: Option<i64>,
    /// The run of impulse responses the last `mix.impulse_step` belongs to: later steps join its undo step.
    impulse_run: Option<cmd::ImpulseRun>,
    /// The responses that steps brought into the session, by the audio they had: one that is replaced leaves again.
    impulses_tried: HashMap<soundcraft_model::SourceId, std::sync::Weak<soundcraft_model::SourceAudio>>,
    /// The undo label the running command chose for this call (see [`Engine::name_undo`]).
    undo_name: Option<&'static str>,
    /// What the current gesture's step displaced; dropped when the gesture ends or the history
    /// changes otherwise.
    merge_start: Option<MergeStart>,
    /// How many gestures had an undo step so far (see [`Engine::merge_step`]).
    merge_steps: u64,
    /// While a gesture's first tick runs, its key: the step that tick pushes records what it
    /// displaced, in `merge_start`.
    merge_capture: Option<String>,
    /// Journal entries made since the engine started (the journal itself drops its oldest).
    journaled: u64,
    /// Messages for the UI status line / agents.
    pub messages: Vec<String>,
    /// How many messages were ever queued; `messages` keeps the newest only (see `messages_since`).
    messages_total: u64,
    /// The edit selection (range, tracks) before the last change, for Restore Last Selection.
    /// Kept out of the document so selecting never marks the session modified.
    pub last_selection: Option<(soundcraft_time::Range, Vec<TrackId>)>,
    /// Audio decoded off the UI thread, waiting for its `file.import_audio` (see `offer_import`).
    imports: Vec<io::DecodedImport>,
    /// What a record pass does with a take that would change an edit-locked clip, as the last
    /// `transport.record` said.
    pub over_edit_locked: io::OverEditLocked,
    /// What placing the last record pass's takes did about locked clips, and the takes it held.
    pub locked_takes: io::LockedTakes,
    /// Preferences › Operation › Link Record and Play Faders (see [`record_level`]).
    link_record_play_faders: bool,
    /// The copy this engine saved last, kept only after [`Engine::keep_saved_copy`].
    saved_copy: Option<io::SavedCopy>,
    /// A session read off the UI thread, waiting for its `session.open` (see `offer_session`).
    offered_session: Option<io::LoadedSession>,
    /// Tracks rendered behind the app's progress window, waiting for their `track.freeze`.
    frozen: Option<freeze::RenderedFreeze>,
    /// The tracks an edit unfroze, until [`Engine::take_unfrozen`].
    unfrozen: Vec<Unfrozen>,
    /// The plugin whose settings the command now running stores, when they may have changed without
    /// the plugin saying what.
    maybe_changed: Option<String>,
    /// The slot whose change by the command now running is no change to its sound.
    same_sound: Option<(TrackId, usize)>,
    /// The document as a command left it that settled the frozen tracks itself: it opened another
    /// session, or went through the undo history. Only what changed since then can unfreeze them.
    settled: Option<Arc<Session>>,
    /// For each instance a slot had (its generation), the states read from it since it was last
    /// edited, by the parameters the session had for it then (both as hashes). A plugin may write the
    /// same settings differently after it loaded them.
    known_states: std::collections::HashMap<(TrackId, usize, u64), KnownStates>,
    /// The movie the app's import queue handed over for the `file.import_video` it runs next ([`Engine::offer_movie`]).
    movie: Option<MovieOffer>,
    /// Live plugin instances of the desktop player, when one is running. Empty for the CLI and MCP.
    live_plugins: Option<Box<dyn LivePlugins>>,
    /// Whether a command may load a temporary plugin instance to read parameter text (see
    /// [`Engine::set_temporary_plugins`]).
    temporary_plugins: bool,
    /// Which session this is ([`Engine::session_serial`]).
    serial: u64,
    /// [`soundcraft_mix::disk_trouble`] when this session opened ([`Engine::disk_trouble_at_open`]).
    disk_trouble_at_open: soundcraft_mix::DiskTrouble,
    /// The user's favorite and hidden plugins (`plugins.*`), kept beside the other per-user
    /// settings rather than in the session.
    pub(crate) plugin_marks: plugin_catalog::PluginMarks,
    /// The plugin scan running in the background, and what the last one read.
    pub(crate) plugin_scan: plugin_scan::PluginScan,
    /// The app's settings folder ([`Engine::set_settings_dir`]).
    settings_dir: Option<std::path::PathBuf>,
    /// The heights Zoom Toggle fits tracks to (see `shown_height`).
    pub(crate) zoom_fit: ZoomFit,
    /// The identity of a source's file as decoded at the file's own rate, kept for the audio it
    /// was found for, so a track preset doesn't decode the file again (see `cmd::track_more`).
    pub(crate) file_audio: std::cell::RefCell<HashMap<soundcraft_model::SourceId, Vec<cmd::track_more::FileAudio>>>,
    /// The fingerprint of a source the session plays from disk, kept for that audio in the same
    /// way: finding it takes reading the whole file.
    pub(crate) streamed_audio: std::cell::RefCell<HashMap<soundcraft_model::SourceId, cmd::track_more::Known<String>>>,
    /// A finished search of the Media Folders ([`Engine::offer_refresh`]).
    #[cfg(any(unix, windows))]
    refreshed: Option<managed::Refreshed>,
    /// An AAF import whose audio is read ([`Engine::offer_aaf`]). Boxed: it holds the whole song, and engines are
    /// built on the stack.
    aaf: Option<Box<aaf::AafRead>>,
    /// The same for a DAWproject import ([`Engine::offer_dawproject`]).
    dawproject: Option<Box<dawproject::DawprojectRead>>,
    /// What a command run on another thread made ([`Engine::offer_work`]).
    offered: Option<work::Offered>,
    /// Versions of the session the engine this one works for holds ([`work::Work`]).
    kept_elsewhere: Vec<Arc<Session>>,
}

/// The next [`Engine::session_serial`]: unique across engines, so no two sessions share one.
static NEXT_SESSION_SERIAL: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_session_serial() -> u64 {
    NEXT_SESSION_SERIAL.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Track heights Zoom Toggle shows in place of each track's own height. They are view state, like
/// the zoom and scroll: kept outside the document, so Undo and Redo never put them back, and never
/// saved. A height the user sets on a track ends its fit, and so does the track leaving the session.
#[derive(Debug, Default, Clone)]
pub(crate) struct ZoomFit {
    /// The fitted heights shown now.
    pub(crate) shown: HashMap<TrackId, TrackHeight>,
    /// The fitted heights before the round that is on, which turning it off shows again.
    pub(crate) before: HashMap<TrackId, TrackHeight>,
    /// The tracks the round that is on fitted.
    pub(crate) round: Vec<TrackId>,
}

impl ZoomFit {
    /// A height set by hand replaces the fit, now and after the round that is on.
    pub(crate) fn release(&mut self, tracks: &[TrackId]) {
        self.keep(|id| !tracks.contains(&id));
    }

    fn keep(&mut self, keep: impl Fn(TrackId) -> bool) {
        self.shown.retain(|id, _| keep(*id));
        self.before.retain(|id, _| keep(*id));
        self.round.retain(|id| keep(*id));
    }

    fn is_empty(&self) -> bool {
        self.shown.is_empty() && self.before.is_empty() && self.round.is_empty()
    }

    /// Drops the fit of every track `now` doesn't have, and of every track `now` made, which may
    /// reuse the ID of one that left (Undo rewinds the ID counter).
    fn forget_gone(&mut self, then: &Session, now: &Session) {
        let same = |a: &Track, b: &Track| a.id == b.id;
        if self.is_empty() || (then.tracks.len() == now.tracks.len() && then.tracks.iter().zip(&now.tracks).all(|(a, b)| same(a, b))) {
            return;
        }
        let ids = |s: &Session| s.tracks.iter().map(|t| t.id).collect::<std::collections::HashSet<_>>();
        let (then, now) = (ids(then), ids(now));
        self.keep(|id| now.contains(&id) && then.contains(&id));
    }
}

/// A session opens with Zoom Toggle off, at the zoom and track heights it would go back to: the
/// fitted heights aren't saved, and sessions from earlier versions saved them in the tracks. Only a
/// fitted height goes back; one the user set by hand while the toggle was on stays.
fn open_with_zoom_toggle_off(s: &mut Session) {
    let Some(back) = s.edit.zoom_toggle.take() else { return };
    // [`open_with_view_in_range`] runs next, so these need no limits of their own.
    (s.edit.zoom.samples_per_px, s.edit.zoom.scroll) = (back.samples_per_px, back.scroll);
    for (id, h) in back.heights {
        if let Some(t) = s.track_mut(id).filter(|t| matches!(t.height, TrackHeight::Fit(_))) {
            t.height = h;
        }
    }
}

/// A session opens at a zoom and scroll the view commands could have set. A damaged file can hold
/// others: far zoomed out, every clip falls on the same pixel, and at no height waveforms are flat.
fn open_with_view_in_range(s: &mut Session) {
    let z = &mut s.edit.zoom;
    z.samples_per_px = z.samples_per_px.clamp(cmd::view::MIN_SPP, cmd::view::MAX_SPP);
    z.waveform_zoom = z.waveform_zoom.clamp(cmd::view::MIN_WAVEFORM_ZOOM, cmd::view::MAX_WAVEFORM_ZOOM);
    z.scroll = z.scroll.clamp(0, soundcraft_time::MAX_POSITION);
    if let Some(m) = s.edit.values.get_mut(cmd::view::MIDI_ZOOM_KEY) {
        *m = f64::from(cmd::view::clamp_midi_zoom(*m));
    }
}

/// Options > Monitor Input on Record-Enabled Tracks always starts off: a saved "on" is ignored,
/// so opening a session made elsewhere never feeds armed inputs back to the speakers (#42). It
/// stays a session flag the audio code reads, and can be turned on again once the session is open.
fn open_with_armed_input_monitoring_off(s: &mut Session) {
    if s.edit.flag(soundcraft_mix::MONITOR_ARMED_INPUT) {
        s.edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, false);
    }
}

/// Pre-PR Mod Delay inserts store only the left side's settings and no `link` toggle. Copy each
/// stored left value into its missing right partner so the window and any `link` automation match
/// what already plays.
pub(crate) fn upgrade_legacy_mod_delays(s: &mut Session) {
    for t in &mut s.tracks {
        for ins in t.mixer.inserts.iter_mut().flatten() {
            if ins.params.contains_key("link") {
                continue;
            }
            for (left, right) in soundcraft_dsp::linked_side_pairs(&ins.plugin) {
                if let Some(&v) = ins.params.get(left) {
                    ins.params.entry(right.to_string()).or_insert(v);
                }
            }
        }
    }
}

impl Default for Engine {
    fn default() -> Self {
        let mut s = Session::default();
        new_session_view(&mut s);
        Engine::new(s)
    }
}

/// View settings a new session starts with on top of the session format's defaults: Clip Gain
/// Info is on, so every audio clip shows its clip gain fader from the start, and so is the
/// Transport window's counter. A saved session keeps the flags it was saved with (except Monitor
/// Input on Record-Enabled Tracks, which starts off on open: see
/// `open_with_armed_input_monitoring_off`), so this is only for sessions made here, never ones
/// opened.
pub fn new_session_view(s: &mut Session) {
    s.edit.set_flag("view.clip.gain_info", true);
    s.edit.set_flag("view.transport.counters", true);
}

/// The movie handed over with [`Engine::offer_movie`].
enum MovieOffer {
    Waiting(Box<io::PreparedMovie>),
    /// `file.import_video` did not place it: it is not of the file the command named, as that file is now.
    Refused,
}

/// How `file.import_video` gets its movie ([`Engine::take_movie`]).
pub(crate) enum OfferedMovie {
    /// Handed over, and prepared from the file as it still is: placed.
    Ready(Box<io::PreparedMovie>),
    /// Handed over, but for another rate, from another file or from a version of it that is gone: refused. The
    /// command runs on the UI thread then, and reads nothing.
    Stale,
    /// Nothing was handed over (the CLI, MCP, a script): the command reads the file itself.
    None,
}

impl Engine {
    pub fn new(mut session: Session) -> Self {
        install_panic_hook();
        no_input::upgrade_legacy_inputs(&mut session);
        upgrade_legacy_mod_delays(&mut session);
        folders::normalize_folder_order(&mut session);
        open_with_zoom_toggle_off(&mut session);
        open_with_view_in_range(&mut session);
        open_with_armed_input_monitoring_off(&mut session);
        let mut doc = Arc::new(session);
        freeze::settle(None, &mut doc);
        Engine {
            #[cfg(any(unix, windows))]
            media_catalog: Default::default(),
            #[cfg(any(unix, windows))]
            media_folders: Default::default(),
            #[cfg(any(unix, windows))]
            catalog_index: None,
            #[cfg(any(unix, windows))]
            defer_catalog: false,
            src_quality: SrcQuality::default(),
            plugin_crashes: Vec::new(),
            crashed_playing: None,
            saved: Arc::clone(&doc),
            recovered_over: None,
            protect_recovered_streams: false,
            recovered: None,
            takes: Arc::default(),
            saved_takes: Arc::default(),
            next_take: 0,
            doc,
            zoom_mode: ZoomMode::default(),
            zoom_return_tool: None,
            undo: Vec::new(),
            steps_made: 0,
            redo: Vec::new(),
            held_inputs: HeldInputs::default(),
            safe_takes: Vec::new(),
            state_gens: Arc::default(),
            next_state_gen: 1,
            parted_gens: Default::default(),
            history_limit: 200,
            clipboard: Clipboard::default(),
            note_clipboard: NoteClipboard::default(),
            transport_requests: Vec::new(),
            transport: TransportStatus::default(),
            live_audio: false,
            output_stalled: false,
            #[cfg(not(target_arch = "wasm32"))]
            preview: None,
            stopped_step_revision: None,
            journal: std::collections::VecDeque::new(),
            journal_seqs: std::collections::VecDeque::new(),
            #[cfg(not(target_arch = "wasm32"))]
            deferred_journal: Vec::new(),
            device_inputs: None,
            path: None,
            recovery: Default::default(),
            revision: 1,
            dirty: false,
            file_replaced: false,
            id_floor: u64::MAX,
            changed_outside: false,
            file_seen: None,
            dirty_at: Cell::new((0, false)),
            merge_key: None,
            merge_hold: None,
            auditions: Vec::new(),
            auditions_rev: 0,
            next_audition: 0,
            inserts_retaken: 0,
            slots_retaken: HashMap::new(),
            insert_edits: std::collections::VecDeque::new(),
            insert_edit_seq: 0,
            insert_edits_dropped: 0,
            staged_insert_edits: Vec::new(),
            merge_continuing: false,
            linked_moves: Default::default(),
            merge_backup: None,
            tap_times: Vec::new(),
            tap_step: None,
            note_steps: None,
            tap_event: None,
            impulse_run: None,
            impulses_tried: HashMap::new(),
            undo_name: None,
            merge_start: None,
            merge_steps: 0,
            merge_capture: None,
            journaled: 0,
            messages: Vec::new(),
            messages_total: 0,
            last_selection: None,
            imports: Vec::new(),
            over_edit_locked: io::OverEditLocked::default(),
            locked_takes: io::LockedTakes::default(),
            link_record_play_faders: false,
            saved_copy: None,
            offered_session: None,
            frozen: None,
            unfrozen: Vec::new(),
            same_sound: None,
            settled: None,
            maybe_changed: None,
            known_states: std::collections::HashMap::new(),
            movie: None,
            live_plugins: None,
            temporary_plugins: true,
            serial: next_session_serial(),
            disk_trouble_at_open: soundcraft_mix::disk_trouble(),
            plugin_marks: plugin_catalog::PluginMarks::default(),
            plugin_scan: plugin_scan::PluginScan::default(),
            settings_dir: None,
            zoom_fit: ZoomFit::default(),
            file_audio: Default::default(),
            streamed_audio: Default::default(),
            #[cfg(any(unix, windows))]
            refreshed: None,
            aaf: None,
            dawproject: None,
            offered: None,
            kept_elsewhere: Vec::new(),
        }
    }

    /// Installs (or removes) the desktop player's live plugin instances. Commands consult them
    /// before creating a temporary plugin to parse text or probe values.
    pub fn set_live_plugins(&mut self, live: Option<Box<dyn LivePlugins>>) {
        self.live_plugins = live;
    }

    /// Whether [`set_live_plugins`](Self::set_live_plugins) installed a source.
    pub fn has_live_plugins(&self) -> bool {
        self.live_plugins.is_some()
    }

    /// Whether commands may load a temporary plugin instance to read parameter text a live
    /// instance cannot answer. On by default (CLI, MCP without the app). The desktop app turns it
    /// off, which also covers MCP connected to the app:
    /// loading a large hosted plugin there would stall the window, so text for a plugin that is
    /// not running in its slot yet is refused with an error that says so.
    pub fn set_temporary_plugins(&mut self, allowed: bool) {
        self.temporary_plugins = allowed;
    }

    /// The live instances and whether a temporary one may be loaded, for one command.
    pub(crate) fn plugin_sources(&mut self) -> PluginSources<'_> {
        let temporary = self.temporary_plugins;
        PluginSources { live: self.live_plugins_mut(), temporary }
    }

    pub(crate) fn live_plugins_mut(&mut self) -> Option<&mut dyn LivePlugins> {
        // `&mut dyn Trait` is invariant in the trait object's lifetime, so `as_deref_mut` will not
        // hand back the `'static` object for this shorter borrow. The cast reborrows it.
        self.live_plugins.as_mut().map(|live| &mut **live as &mut dyn LivePlugins)
    }

    /// Points the per-user settings the engine keeps itself (the plugin favorites and hidden
    /// plugins of `plugins.*`, the memory limit of `setup.disk_cache`) at `dir`, the app's settings folder. The marks are read when a command needs
    /// them, under the automation roots in force for it; here only the folders the user added are read (where the
    /// roots in force allow, and without changing anything) and given to the plugin hosts, so the first scan of this
    /// run searches them. Nothing is scanned or loaded. Without a folder the marks last for this run only.
    pub fn set_settings_dir(&mut self, dir: &std::path::Path) {
        self.plugin_marks = plugin_catalog::PluginMarks::new(dir);
        self.plugin_marks.sync_saved_folders();
        disk_cache::load(dir);
        self.settings_dir = Some(dir.to_path_buf());
    }

    /// The settings folder given to [`Engine::set_settings_dir`], when there is one.
    pub fn settings_dir(&self) -> Option<&std::path::Path> {
        self.plugin_marks.dir()
    }

    /// Changes `plugins.*` commands (and inserts, which note recent plugins) have made through this engine, and the
    /// hosts' scans, wherever they were started (the quick menu scans a host directly). A window that shows the
    /// catalog reads it again when this moves, whoever made the change: a panel, a script or an agent.
    pub fn plugin_changes(&self) -> u64 {
        self.plugin_marks.changes().wrapping_add(soundcraft_clap_host::published_version()).wrapping_add(soundcraft_vst3_host::published_version())
    }

    /// How far the plugin scan `plugins.scan` runs in the background got, and what the last one read. Never waits.
    pub fn plugin_scan_status(&mut self) -> plugin_scan::PluginScanStatus {
        self.plugin_scan.status()
    }

    /// Why a background plugin scan can't start for this caller now, if it can't.
    pub fn plugin_scan_blocked(&self) -> Option<plugin_scan::ScanBlocked> {
        use plugin_catalog::Format;
        if cfg!(target_arch = "wasm32") {
            return Some(plugin_scan::ScanBlocked::Unavailable);
        }
        // Before the switches, which a confined caller may not be allowed to read.
        if file_access::current().is_some() {
            return Some(plugin_scan::ScanBlocked::Confined);
        }
        let marks = self.plugin_marks.in_force();
        let units = cfg!(target_os = "macos") && marks.format_on(Format::Au);
        let off = !marks.format_on(Format::Clap) && !marks.format_on(Format::Vst3) && !units;
        off.then_some(plugin_scan::ScanBlocked::FormatsOff)
    }

    /// Hands over audio [`io::decode_import`] made off the UI thread: the next `file.import_audio`
    /// of the same file at the session's rate places it instead of reading the file again. The
    /// command still checks the path may be read. Only the few newest are kept.
    pub fn offer_import(&mut self, d: io::DecodedImport) {
        self.imports.retain(|x| x.key != d.key || x.to() != d.to());
        self.imports.push(d);
        let extra = self.imports.len().saturating_sub(MAX_OFFERED_IMPORTS);
        self.imports.drain(..extra);
    }

    /// Hands over what a [`freeze::FreezeJob`] rendered: the `track.freeze` that asks for the same
    /// tracks next uses it instead of rendering them again, unless they changed since.
    pub fn offer_freeze(&mut self, rendered: freeze::RenderedFreeze) {
        self.frozen = Some(rendered);
    }

    /// The tracks edits unfroze since the last call, for the app to tell the user.
    pub fn take_unfrozen(&mut self) -> Vec<Unfrozen> {
        std::mem::take(&mut self.unfrozen)
    }

    /// The file the last [`TransportRequest::Preview`] is about, as `file.preview_audio`
    /// left it under the rules in force for whoever asked.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn take_preview(&mut self) -> Option<io::PreviewSource> {
        self.preview.take()
    }

    /// Hands over a search of the Media Folders run off the UI thread: the next `media.refresh`
    /// applies it instead of searching again.
    #[cfg(any(unix, windows))]
    pub fn offer_refresh(&mut self, found: managed::Refreshed) {
        self.refreshed = Some(found);
    }

    #[cfg(any(unix, windows))]
    pub(crate) fn take_refresh(&mut self) -> Option<managed::Refreshed> {
        self.refreshed.take()
    }

    /// Hands over an AAF import whose audio was read off the UI thread: the next `file.import_aaf`
    /// places it, if its parameters are the same, instead of reading the audio again.
    pub fn offer_aaf(&mut self, read: aaf::AafRead) {
        self.aaf = Some(Box::new(read));
    }

    pub(crate) fn take_aaf(&mut self) -> Option<aaf::AafRead> {
        self.aaf.take().map(|read| *read)
    }

    /// Hands over a song read off the UI thread: the next `file.import_dawproject` places it, if it was read for the same
    /// parameters and a session like the one open then, instead of reading it again.
    pub fn offer_dawproject(&mut self, read: dawproject::DawprojectRead) {
        self.dawproject = Some(Box::new(read));
    }

    pub(crate) fn take_dawproject(&mut self) -> Option<dawproject::DawprojectRead> {
        self.dawproject.take().map(|read| *read)
    }

    /// Drops what was offered for imports that never ran (the command failed or was not sent).
    pub fn drop_offered_imports(&mut self) {
        self.imports.clear();
        self.movie = None;
        self.aaf = None;
        self.dawproject = None;
    }

    /// Hands over a movie [`io::prepare_movie`] read off the UI thread. Until it is placed or dropped
    /// ([`Engine::drop_offered_imports`]), `file.import_video` only places: this movie, if it was prepared at the
    /// session's rate from the file the command names and that file was not written since, or none. Whatever the
    /// path names by then, no file is read. The command still checks the path may be read.
    pub fn offer_movie(&mut self, m: io::PreparedMovie) {
        self.movie = Some(MovieOffer::Waiting(Box::new(m)));
    }

    /// The movie handed over, if it is of the file at `path` as that is now. One that is not stays refused until it
    /// is dropped, so that a command which finds nothing to place never takes the call for a direct one.
    pub(crate) fn take_movie(&mut self, path: &std::path::Path) -> OfferedMovie {
        match self.movie.take() {
            None => OfferedMovie::None,
            // The clip plays the picture from the file: a movie read from another version of it is not placed.
            Some(MovieOffer::Waiting(movie))
                if movie.rate == self.session().sample_rate.hz() && movie.key == io::file_key(path) && movie.read_from_the_file_as_it_is(path) =>
            {
                OfferedMovie::Ready(movie)
            }
            Some(_) => {
                self.movie = Some(MovieOffer::Refused);
                OfferedMovie::Stale
            }
        }
    }

    /// Whether `file.import_video` refused the movie handed over, because the file is another one than was read or
    /// was written since. The app then reads the file again on its worker.
    pub fn offered_movie_was_refused(&self) -> bool {
        matches!(self.movie, Some(MovieOffer::Refused))
    }

    /// The offered audio of the file at `path`, if it was decoded for the session's current rate
    /// and the same use.
    pub(crate) fn take_import(&mut self, path: &std::path::Path, to: io::ImportTo<'_>) -> Option<io::DecodedImport> {
        let key = io::file_key(path);
        let rate = self.session().sample_rate.hz();
        let i = self.imports.iter().position(|d| d.key == key && d.rate == rate && d.to() == to)?;
        Some(self.imports.remove(i))
    }

    pub fn session(&self) -> &Session {
        &self.doc
    }

    /// Whether Play would continue from the paused playhead: Pause left the transport stopped and
    /// the selection that is played has not changed since and was not set again (`edit.select`). A click
    /// or new range makes the selection the place to play from again.
    pub fn is_paused(&self) -> bool {
        self.transport.paused && !self.transport.playing && self.transport.paused_selection == Some(playback_range(&self.doc))
    }

    /// Where the transport is: the playhead while playing or paused, else where Play starts.
    pub fn transport_position(&self) -> Samples {
        if self.transport.playing || self.is_paused() { self.transport.position } else { playback_range(&self.doc).start }
    }

    /// Position shown by the transport counters and used for the next Main Counter step.
    /// A stopped step inside the selection that is played moves the playhead without moving where Play starts.
    pub fn counter_position(&self) -> Samples {
        if self.transport.playing || self.is_paused() {
            self.transport.position
        } else if self.stopped_step_revision == Some(self.revision) {
            self.session().edit.playhead
        } else {
            playback_range(self.session()).start
        }
    }

    /// The height the Edit window draws `t` at: the height Zoom Toggle fitted it to, or its own.
    pub fn shown_height(&self, t: &Track) -> TrackHeight {
        self.zoom_fit.shown.get(&t.id).copied().unwrap_or(t.height)
    }

    /// The tracks the Zoom Toggle round that is on fitted.
    pub fn zoom_toggle_tracks(&self) -> &[TrackId] {
        &self.zoom_fit.round
    }

    pub fn session_arc(&self) -> Arc<Session> {
        Arc::clone(&self.doc)
    }

    /// Mutable access (copy-on-write). Callers outside commands should prefer `execute`.
    pub fn session_mut(&mut self) -> &mut Session {
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        // Undo took the ID counter back below the saved file's: what is made from here on can take the ID of a
        // track the file has.
        if self.doc.next_id < self.saved.next_id {
            self.id_floor = self.id_floor.min(self.doc.next_id);
        }
        Arc::make_mut(&mut self.doc)
    }

    /// Mutable access for live state that redraws and reaches playback but is not part of the
    /// saved document. Callers must also keep the fields out of serialization and Undo/Redo.
    pub(crate) fn runtime_session_mut(&mut self) -> &mut Session {
        self.revision = self.revision.wrapping_add(1);
        Arc::make_mut(&mut self.doc)
    }

    /// For an engine that runs an export in place of the open one: keeps what Save Session Copy In
    /// writes, for [`io::follow_saved_copy`].
    pub fn keep_saved_copy(&mut self) {
        self.saved_copy = Some(io::SavedCopy::default());
    }

    /// The versions of the session Undo and Redo can bring back.
    pub(crate) fn past_sessions(&mut self) -> impl Iterator<Item = &mut Arc<Session>> {
        let displaced =
            self.merge_start.iter_mut().flat_map(|m| m.redo.iter_mut().chain(&mut m.evicted).chain(m.undo_before_zoom_cancel.iter_mut().flatten()));
        self.undo.iter_mut().chain(&mut self.redo).chain(displaced).map(|entry| &mut entry.doc)
    }

    /// Changes what media is online, in the session and in every version of it Undo, Redo and the
    /// saved state hold: a recording found after the fact is not an edit, and undoing one must not
    /// lose it again.
    pub(crate) fn update_media(&mut self, waiting: impl Fn(&Session) -> bool, mut change: impl FnMut(&mut Session)) {
        let mut update = |doc: &mut Arc<Session>| {
            if !waiting(doc) {
                return false;
            }
            change(Arc::make_mut(doc));
            true
        };
        let clean = Arc::ptr_eq(&self.saved, &self.doc);
        for doc in self.past_sessions() {
            update(doc);
        }
        let changed = update(&mut self.doc);
        if clean {
            self.saved = Arc::clone(&self.doc);
        } else {
            update(&mut self.saved);
        }
        if changed {
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Like `session_mut`, for `edit.zoom` only and without bumping `revision`.
    pub fn zoom_mut(&mut self) -> &mut ZoomState {
        self.dirty = true;
        &mut Arc::make_mut(&mut self.doc).edit.zoom
    }

    /// Like `zoom_mut`, for view-only entries in `edit.values` without bumping `revision`.
    pub(crate) fn view_values_mut(&mut self) -> &mut std::collections::BTreeMap<String, f64> {
        self.dirty = true;
        &mut Arc::make_mut(&mut self.doc).edit.values
    }

    /// Replace the whole document (open / new); clears history. A session saved before "no
    /// input" existed is upgraded ([`no_input::upgrade_legacy_inputs`]), and one whose folder
    /// members don't directly follow their folder is put back in order
    /// ([`folders::normalize_folder_order`]). Earlier versions could save linked edit and timeline
    /// selections that differ: they open as one.
    pub fn replace_session(&mut self, mut s: Session) {
        self.zoom_mode = ZoomMode::default();
        self.zoom_return_tool = None;
        self.protect_recovered_streams = false;
        self.recovered = None;
        no_input::upgrade_legacy_inputs(&mut s);
        upgrade_legacy_mod_delays(&mut s);
        folders::normalize_folder_order(&mut s);
        open_with_zoom_toggle_off(&mut s);
        open_with_view_in_range(&mut s);
        open_with_armed_input_monitoring_off(&mut s);
        if s.edit.link_timeline_edit {
            s.edit.timeline_selection = s.edit.selection;
        }
        if self.transport.record_ready {
            log::info!("Record Ready off (the session was replaced)");
        }
        self.transport = TransportStatus { position: playback_range(&s).start.max(0), ..TransportStatus::default() };
        self.stopped_step_revision = None;
        self.transport_requests.clear();
        self.transport_requests.push(TransportRequest::ResetSession);
        // Track ids only mean something inside their own session: copied lane markers would land on
        // an unrelated track of the new one, so only the ruler markers stay on the clipboard.
        self.clipboard.drop_track_markers();
        self.doc = Arc::new(s);
        freeze::settle(None, &mut self.doc);
        self.frozen = None;
        self.settled = Some(Arc::clone(&self.doc));
        self.unfrozen.clear();
        self.known_states.clear();
        self.saved = Arc::clone(&self.doc);
        self.recovered_over = None;
        (self.takes, self.saved_takes) = Default::default();
        self.clear_auditions();
        self.inserts_retaken += 1;
        self.undo.clear();
        self.redo.clear();
        self.held_inputs = HeldInputs::default();
        self.safe_takes.clear();
        self.renew_state_generations();
        self.merge_key = None;
        self.merge_start = None;
        self.last_selection = None;
        // The held takes belong to the old session's tracks.
        self.locked_takes = io::LockedTakes::default();
        self.tap_times.clear();
        self.tap_step = None;
        self.note_steps = None;
        self.tap_event = None;
        self.impulse_run = None;
        self.impulses_tried.clear();
        self.zoom_fit = ZoomFit::default();
        self.file_audio.borrow_mut().clear();
        self.streamed_audio.borrow_mut().clear();
        self.revision = self.revision.wrapping_add(1);
        self.dirty = false;
        self.file_replaced = false;
        self.id_floor = u64::MAX;
        self.changed_outside = false;
        self.file_seen = None;
        self.serial = next_session_serial();
        self.disk_trouble_at_open = soundcraft_mix::disk_trouble();
    }

    /// The Zoom tool mode for the open session.
    pub fn zoom_mode(&self) -> ZoomMode {
        self.zoom_mode
    }

    /// The whole run's late samples and failed reads of files played from disk
    /// ([`soundcraft_mix::disk_trouble`]) when this session was opened or started, so a figure can
    /// count from then rather than from the start of the run.
    pub fn disk_trouble_at_open(&self) -> soundcraft_mix::DiskTrouble {
        self.disk_trouble_at_open
    }

    /// Gives each plugin slot of a document that takes the place of another a generation not used before: an instance
    /// that the last document had in the same slot doesn't hold the state stored there now.
    pub(crate) fn renew_state_generations(&mut self) {
        self.state_gens = Arc::default();
        self.parted_gens.clear();
        let tracks: Vec<TrackId> = self.doc.tracks.iter().map(|t| t.id).collect();
        self.new_plugin_instances(&tracks);
    }

    /// Gives each plugin slot of `tracks`, just made as copies, a generation not used before: Undo gives their numbers
    /// free, and the next track made can get the same.
    pub(crate) fn new_plugin_instances(&mut self, tracks: &[TrackId]) {
        let doc = Arc::clone(&self.doc);
        for t in doc.tracks.iter().filter(|t| tracks.contains(&t.id)) {
            let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(slot, ins)| ins.is_some().then_some(slot));
            for slot in inserts.chain(t.instrument.is_some().then_some(soundcraft_mix::INSTRUMENT_SLOT)) {
                self.replace_plugin_state(t.id, slot);
            }
        }
    }

    /// A number that changes whenever another session is opened or a new one started (and only
    /// then; saving keeps it): work begun for one session, such as an import converting into its
    /// folder, can tell whether that session is still the one open.
    pub fn session_serial(&self) -> u64 {
        self.serial
    }

    /// Whether the document changed since it was opened or saved. Selecting, locating and zooming
    /// don't count, and undoing back to the saved state makes it clean again, unless its file was
    /// replaced since ([`Self::wrote_other_session`]).
    pub fn is_dirty(&self) -> bool {
        if self.file_replaced || self.changed_outside {
            return true;
        }
        if !self.dirty {
            return false;
        }
        let (rev, dirty) = self.dirty_at.get();
        if rev == self.revision {
            return dirty;
        }
        let dirty = !same_document(&self.saved, &self.doc);
        self.dirty_at.set((self.revision, dirty));
        dirty
    }
    /// Remembers the clips recording just placed as takes of the document, for
    /// [`Self::has_unsaved_recording`]. Call it once their undo step is pushed: that keeps the takes
    /// there were before, which Undo brings back with its document.
    pub(crate) fn note_recorded(&mut self, clips: &[ClipId]) {
        for id in clips {
            let Some(clip) = self.doc.all_clips().find(|c| c.id == *id) else { continue };
            let source = clip.source();
            self.note_take(source);
        }
    }

    /// [`Self::note_recorded`] for the sources recording added, on a playlist or not: a loop
    /// recording's earlier takes are only in the Clip List.
    pub(crate) fn note_recorded_sources(&mut self, sources: &[SourceId]) {
        for id in sources {
            self.note_take(Some(*id));
        }
    }

    fn note_take(&mut self, source: Option<SourceId>) {
        let take = RecordedTake { number: self.next_take, source };
        self.next_take = self.next_take.wrapping_add(1);
        Arc::make_mut(&mut self.takes).push(take);
    }

    /// Takes in the current document's history, newest first. Unlike clip ids these numbers are
    /// never handed out again by Undo, and moving the history also moves the list.
    pub fn recorded_take_numbers(&self) -> impl Iterator<Item = u64> {
        self.takes.iter().rev().map(|t| t.number)
    }

    /// Whether the session holds a recording that the session as last saved doesn't, so closing
    /// without saving loses it. After another session was written over the session's file
    /// ([`Self::wrote_other_session`]), nothing of what the session holds is in it until a save.
    pub fn has_unsaved_recording(&self) -> bool {
        let there = |take: &RecordedTake| take.source.is_none_or(|id| self.doc.sources.iter().any(|src| src.id == id));
        let midi_back = std::cell::LazyCell::new(|| {
            let saved = midi_material(self.saved.all_clips());
            let file_lacks = |held: std::collections::BTreeMap<_, _>| held.iter().any(|(key, n)| saved.get(key).is_none_or(|have| have < n));
            // Only Undo past the save, or pasting what was cut before it, brings a take back. Notes
            // drawn since the save are no recording.
            let undone = !Arc::ptr_eq(&self.takes, &self.saved_takes);
            (undone || file_lacks(midi_material(self.clipboard.tracks.iter().flatten()))) && file_lacks(midi_material(self.doc.all_clips()))
        });
        // A save while the take was cleared didn't write it, and Undo can bring it back since.
        let back = |take: &RecordedTake| match take.source {
            Some(id) => !self.saved.sources.iter().any(|src| src.id == id),
            // Notes can be in any clip by now, so any the file lacks may be the take's: better the
            // warning once too often than a take lost without it.
            None => *midi_back,
        };
        self.takes.iter().any(|take| there(take) && (self.file_replaced || !self.saved_takes.contains(take) || back(take)))
    }

    /// Whether the document changed since `before`, by [`Engine::is_dirty`]'s measure: selecting,
    /// locating and zooming don't count.
    pub fn edited_since(&self, before: &Arc<Session>) -> bool {
        !Arc::ptr_eq(before, &self.doc) && !same_document(before, &self.doc)
    }
    /// Call after writing something other than this whole session to `file`. If that is the file
    /// this session was opened from or saved to, only a save brings the rest back.
    /// In the browser a save is a download, which replaces nothing.
    pub(crate) fn wrote_other_session(&mut self, file: &std::path::Path) {
        if self.saw_own_file(file) {
            self.file_replaced = true;
            // (the app autosaves on a new revision)
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Call when a plugin's settings changed and can't be read into the document: until it is saved it counts as
    /// changed, so closing it asks first.
    pub fn changed_outside(&mut self) {
        if !std::mem::replace(&mut self.changed_outside, true) {
            // (the app autosaves on a new revision)
            self.revision = self.revision.wrapping_add(1);
        }
    }

    /// Call after a command wrote `file`: when that is this session's own file, the next save doesn't
    /// take that for a change made elsewhere. Returns whether it is.
    pub(crate) fn saw_own_file(&mut self, file: &std::path::Path) -> bool {
        let own = !cfg!(target_arch = "wasm32") && self.path.as_ref().is_some_and(|own| io::same_path(std::path::Path::new(own), file));
        if own {
            self.file_seen = io::held_by(file);
        }
        own
    }
    pub fn mark_clean(&mut self) {
        self.dirty = false;
        self.file_replaced = false;
        self.id_floor = u64::MAX;
        // A list of its own, so a document from before this save is known by its older one.
        self.takes = Arc::new(self.takes.to_vec());
        self.saved_takes = Arc::clone(&self.takes);
        self.changed_outside = false;
        self.saved = Arc::clone(&self.doc);
        self.recovered_over = None;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }
    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().map(|h| h.label.as_str())
    }
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().map(|h| h.label.as_str())
    }
    /// The step the next Undo takes back. It keeps this number when it is undone and redone.
    pub fn undo_step(&self) -> Option<u64> {
        self.undo.last().map(|h| h.step)
    }

    /// The step the next Redo brings back: the one [`Engine::undo_step`] gave before it was undone.
    pub fn redo_step(&self) -> Option<u64> {
        self.redo.last().map(|h| h.step)
    }

    pub fn undo_history(&self) -> Vec<String> {
        self.undo.iter().map(|h| h.label.clone()).collect()
    }

    /// The names of the session's plugins that are kept switched off after a crash.
    pub fn switched_off_plugins(&self) -> Vec<String> {
        let names: std::collections::BTreeSet<String> = cmd::clap::held_by_track(&self.doc).into_iter().map(|(_, name)| name).collect();
        names.into_iter().collect()
    }

    /// Whether audio would run through an installed plugin of the session now: one that isn't inactive or kept
    /// switched off, on a track that isn't heard by its frozen render. A plugin that isn't installed counts too, nothing
    /// is loaded to find out.
    pub fn plays_installed_plugins(&self) -> bool {
        self.doc.tracks.iter().filter(|t| !t.inactive && !soundcraft_mix::plays_render(&self.doc, t)).any(|t| {
            let mut plugins = t.instrument.iter().chain(t.mixer.inserts.iter().flatten().filter(|i| i.active));
            plugins.any(|i| soundcraft_mix::is_third_party(&i.plugin) && cmd::clap::held_name(&i.plugin).is_none())
        })
    }

    /// Those of [`Engine::switched_off_plugins`] on one track, and whether each is its instrument. None for a track
    /// heard by its frozen render, which has their sound.
    pub fn switched_off_on(&self, track: TrackId) -> Vec<(String, bool)> {
        let live = self.doc.track(track).filter(|t| !soundcraft_mix::plays_render(&self.doc, t));
        live.map(cmd::clap::held_heard).unwrap_or_default()
    }

    /// Rebase a cancelled Zoom Toggle height over nearby history that didn't change that track's
    /// document height, stopping at the first height edit so Undo still restores it.
    pub(crate) fn preserve_track_heights_in_history(&mut self, heights: &[(TrackId, TrackHeight, TrackHeight)]) {
        fn rebase(entries: &mut [HistoryEntry], id: TrackId, before: TrackHeight, after: TrackHeight) {
            if before == after {
                return;
            }
            for entry in entries.iter_mut().rev() {
                if entry.height_boundaries.contains(&id) {
                    break;
                }
                let Some(height) = entry.doc.track(id).map(|track| track.height) else { break };
                if height != before {
                    entry.height_boundaries.push(id);
                    break;
                }
                if let Some(track) = Arc::make_mut(&mut entry.doc).track_mut(id) {
                    track.height = after;
                }
            }
        }

        for (id, before, after) in heights {
            rebase(&mut self.undo, *id, *before, *after);
            rebase(&mut self.redo, *id, *before, *after);
        }
    }

    /// Which plugin state each slot's live instance should hold. A captured state stored back on
    /// its insert keeps the slot's generation; a state given to a slot on purpose (a copied or
    /// moved insert, a new plugin, a state stored by a caller, a session opened) gets a new one,
    /// and Undo and Redo bring back the generation that went with the document they restore. The
    /// player makes a new instance from the stored state when its generation is not the one its
    /// instance was made for, even if those bytes were seen before.
    pub fn state_generations(&self) -> &StateGenerations {
        &self.state_gens.states
    }

    /// The state generation of one plugin slot (0 when it was never replaced on purpose).
    pub fn state_generation(&self, track: TrackId, slot: usize) -> u64 {
        self.state_gens.states.get(&(track, slot)).copied().unwrap_or(0)
    }

    /// Which plugin moved or copied into an insert slot last brought its automation along and
    /// replaced the slot's own: another number each time, 0 for none. Undo and Redo bring back the
    /// number that went with the lanes they restore.
    pub fn lanes_moved(&self, track: TrackId, slot: usize) -> u64 {
        self.state_gens.lanes.get(&(track, slot)).copied().unwrap_or(0)
    }

    pub(crate) fn note_lanes_moved(&mut self, track: TrackId, slot: usize) {
        let n = self.next_state_gen;
        self.next_state_gen = n.wrapping_add(1);
        Arc::make_mut(&mut self.state_gens).lanes.insert((track, slot), n);
    }

    /// Marks the state now stored for a slot as given on purpose: its live instance must take it.
    pub(crate) fn replace_plugin_state(&mut self, track: TrackId, slot: usize) {
        let g = self.next_state_gen;
        self.next_state_gen = g.wrapping_add(1);
        Arc::make_mut(&mut self.state_gens).states.insert((track, slot), g);
    }

    /// Marks the state of each hosted plugin that is made for another width than in `from`, the document before the
    /// command running now, as given on purpose. Its new instance is made from that state, which a host stores first
    /// (see [`Engine::plugin_slots_taken`]), and Undo makes one from the state the document had, not from the live one.
    pub(crate) fn replace_rewidened_states(&mut self, from: &Session) {
        let main = [from, &*self.doc].map(soundcraft_mix::main_channels);
        let mut slots = Vec::new();
        for t in &self.doc.tracks {
            let Some(was) = from.track(t.id) else { continue };
            let made_again = |slot| soundcraft_mix::instance_channels(was, main[0], slot) != soundcraft_mix::instance_channels(t, main[1], slot);
            let inserts = t.mixer.inserts.iter().enumerate().filter_map(|(slot, i)| Some((slot, i.as_ref()?)));
            let hosted = inserts.chain(t.instrument.iter().map(|i| (soundcraft_mix::INSTRUMENT_SLOT, i)));
            slots.extend(hosted.filter(|(slot, i)| soundcraft_mix::is_third_party(&i.plugin) && made_again(*slot)).map(|(slot, _)| (t.id, slot)));
        }
        for (t, slot) in slots {
            self.replace_plugin_state(t, slot);
        }
    }

    /// The plugin slots whose instance Undo makes again from older settings: a host stores their live state first, so
    /// Redo brings it back. Not after a step taken back since had other parameters there: a knob turned back need not
    /// leave the plugin with exactly the settings it had (see [`Engine::part_undone_states`]). So the slots whose
    /// knob Undo turns back are here too, when a later Undo would make their instance again.
    pub(crate) fn plugin_slots_undone(&self) -> Vec<(TrackId, usize)> {
        let made_again = self.plugins_made_again().into_iter().filter_map(|(at, as_made)| as_made.then_some(at));
        made_again.chain(self.plugins_turned_back()).collect()
    }

    /// The plugin slots whose instance Undo keeps with other parameters, and an earlier step makes again. Not after a
    /// step taken back since had other parameters there.
    fn plugins_turned_back(&self) -> Vec<(TrackId, usize)> {
        let Some(back) = self.undo.last() else { return Vec::new() };
        let turned_back = |at, generation: u64| {
            let now = plugin_at(&self.doc, at)?;
            let params = |s: &Session| plugin_at(s, at).filter(|i| i.plugin == now.plugin).map(|i| i.params == now.params);
            let turned = back.has_generation(at, generation) && params(&back.doc) == Some(false);
            let made_again = |h: &HistoryEntry| !h.has_generation(at, generation) && params(&h.doc).is_some();
            (turned && self.undo.iter().any(made_again) && self.undone_with(at, generation).all(|h| params(&h.doc) == Some(true))).then_some(at)
        };
        self.state_gens.states.iter().filter_map(|(at, g)| turned_back(*at, *g)).collect()
    }

    /// The plugin slots whose instance Undo makes again, each with whether the steps taken back since it was made had
    /// the parameters it has now.
    fn plugins_made_again(&self) -> Vec<((TrackId, usize), bool)> {
        let Some(back) = self.undo.last() else { return Vec::new() };
        let made_again = |at, generation: u64| {
            let now = plugin_at(&self.doc, at)?;
            let as_made = self.undone_with(at, generation).all(|h| plugin_at(&h.doc, at).is_some_and(|i| i.params == now.params));
            (!back.has_generation(at, generation) && plugin_at(&back.doc, at)?.plugin == now.plugin).then_some((at, as_made))
        };
        self.state_gens.states.iter().filter_map(|(at, g)| made_again(*at, *g)).collect()
    }

    /// The steps Redo brings back next, nearest first, as long as they go on with the instance `generation` of a slot.
    fn undone_with(&self, at: (TrackId, usize), generation: u64) -> impl Iterator<Item = &HistoryEntry> {
        self.redo.iter().rev().take_while(move |h| h.has_generation(at, generation))
    }

    /// For Undo about to make plugins again whose live state [`Engine::plugin_slots_undone`] leaves out: their next
    /// instance starts from the state the document has now, so each step Redo brings back with another state gets a
    /// generation of its own there, and with it an instance that has that state.
    fn part_undone_states(&mut self) {
        for (at, as_made) in self.plugins_made_again() {
            let Some(&made) = self.state_gens.states.get(&at) else { continue };
            if as_made {
                continue;
            }
            let steps = self.undone_with(at, made).count();
            let mut state = plugin_at(&self.doc, at).and_then(|i| i.state.clone());
            let mut generation = made;
            let origin = self.parted_from(made);
            for h in self.redo.iter_mut().rev().take(steps) {
                let its = plugin_at(&h.doc, at).and_then(|i| i.state.clone());
                if its != state {
                    generation = self.next_state_gen;
                    self.next_state_gen = generation.wrapping_add(1);
                    self.parted_gens.insert(generation, origin);
                    state = its;
                }
                if generation != made {
                    Arc::make_mut(&mut h.gens).states.insert(at, generation);
                }
            }
        }
    }

    /// A state read from the live instance of a slot is also what that instance held in the steps taken back since with
    /// the same parameters. They get it too, or Redo would make the plugin again from what they had stored before. A freeze
    /// in one of them only stays when its settings are the document's and `same_sound` says that `state` sounds like those.
    /// `settled` gives the note about what the state holds, for a session that has it stored.
    pub(crate) fn store_state_in_undone_steps(
        &mut self,
        at: (TrackId, usize),
        state: Option<&[u8]>,
        same_sound: bool,
        settled: impl Fn(&Session) -> Option<String>,
    ) {
        let doc = Arc::clone(&self.doc);
        let Some(now) = plugin_at(&doc, at) else { return };
        let state = state.filter(|b| !b.is_empty()).map(soundcraft_model::b64::encode);
        let steps = self.undone_with(at, self.state_generation(at.0, at.1));
        let steps = steps.take_while(|h| plugin_at(&h.doc, at).is_some_and(|i| i.plugin == now.plugin && i.params == now.params)).count();
        for h in self.redo.iter_mut().rev().take(steps) {
            let Some(its) = plugin_at(&h.doc, at).map(|i| &i.state).filter(|its| **its != state) else { continue };
            let as_rendered = same_sound && *its == now.state;
            let was = Arc::clone(&h.doc);
            if let Some(ins) = plugin_at_mut(Arc::make_mut(&mut h.doc), at) {
                ins.state.clone_from(&state);
            }
            if let Some(flag) = settled(&h.doc) {
                soundcraft_mix::note_settled(Arc::make_mut(&mut h.doc), &flag);
            }
            if !as_rendered {
                freeze::settle(Some(&was), &mut h.doc);
            }
        }
    }

    /// The generation that [`Engine::part_undone_states`] parted `generation` from, or `generation` itself.
    fn parted_from(&self, generation: u64) -> u64 {
        self.parted_gens.get(&generation).copied().unwrap_or(generation)
    }

    /// After Redo: where it made a plugin again only because its steps were parted, the steps before go on with the
    /// new instance, so undoing a knob keeps what else was chosen in the plugin's window since. Only as far back as
    /// the steps have a value for each parameter the document has now: without one, only an instance made again from
    /// the earlier settings turns the knob back.
    fn join_redone_states(&mut self) {
        let Some(from) = self.undo.last().map(|h| Arc::clone(&h.gens)) else { return };
        for (at, now) in self.state_gens.states.iter() {
            let Some(ins) = plugin_at(&self.doc, *at) else { continue };
            if from.states.get(at) == Some(now) || !self.parted_gens.contains_key(now) {
                continue;
            }
            let origin = self.parted_from(*now);
            let parted = &self.parted_gens;
            let goes_on = |h: &HistoryEntry| {
                let same = h.gens.states.get(at).is_some_and(|g| parted.get(g).unwrap_or(g) == &origin);
                same && plugin_at(&h.doc, *at).is_some_and(|i| i.plugin == ins.plugin && ins.params.keys().all(|k| i.params.contains_key(k)))
            };
            for h in self.undo.iter_mut().rev().take_while(|h| goes_on(h)) {
                Arc::make_mut(&mut h.gens).states.insert(*at, *now);
            }
        }
    }

    /// Which send a send slot holds: it changes when the send in the slot is taken out or replaced by another one (a
    /// removed send, a deleted bus, a preset that takes it out, a send moved or copied onto it), and not when the
    /// same send is given a level or another destination. Never reused, and Undo and Redo bring back the one that
    /// went with the document they restore, so a host that follows a send over time (an automation pass) can tell
    /// the send it knew from one that has taken its slot, even when the slot was never seen empty. 0 when it never
    /// changed.
    pub fn send_generation(&self, track: TrackId, slot: usize) -> u64 {
        self.state_generation(track, SEND_GENERATION_BASE.saturating_add(slot))
    }

    /// Marks the send now in a send slot as another one than the slot held before.
    pub(crate) fn replace_send(&mut self, track: TrackId, slot: usize) {
        self.replace_plugin_state(track, SEND_GENERATION_BASE.saturating_add(slot));
        self.linked_moves.forget_send(track, slot);
    }

    /// Moves whenever a slot is given a state on purpose. A state given again with the bytes the
    /// slot already holds changes no document, so `revision` stays: watch this as well to hand the
    /// player its new generations.
    pub fn state_generation_count(&self) -> u64 {
        self.next_state_gen
    }

    /// The plugin slots whose plugins command `id` would move, copy, replace or make again at another width with `params`, so a
    /// host can store their live state first and refuse the command when it can't (a replaced
    /// plugin's state is what Undo brings back): empty for any other command, or for params the
    /// command itself would refuse.
    pub fn plugin_slots_moved(&self, id: &str, params: &serde_json::Value) -> Vec<(TrackId, usize)> {
        cmd::plugin_slots_moved(self, id, params)
    }

    /// The plugin slots whose plugins command `id` would copy, replace, remove or make again at another width with
    /// `params` without moving them, so a host can store their live state first: a copy and an instance of another
    /// width are made from it, and Undo brings the plugin back with it. Empty for any other command.
    pub fn plugin_slots_taken(&self, id: &str, params: &serde_json::Value) -> Vec<(TrackId, usize)> {
        cmd::plugin_slots_taken(self, id, params)
    }

    /// The documents other than the live one that can still come back: those Undo and Redo hold
    /// (with those a gesture's step displaced, which cancelling it puts back), and the session as
    /// last saved, which reopening it brings back (after a crash recovery, the sources of its file).
    pub(crate) fn kept_docs(&self) -> impl Iterator<Item = &Session> {
        self.kept_doc_arcs().map(Arc::as_ref)
    }

    /// A scoped save can leave the document clean without confirming a
    /// replacement for the only remaining recovery copy in the active writer.
    pub fn needs_recovery_copy(&self) -> bool {
        matches!(self.recovered, Some(autosave::Recovery::Replaced(_)))
    }

    /// Whether the open session, or one Undo or Redo can bring back, has an import that plays its
    /// original from disk and is not saved yet: the autosave's copy may be all that is left of it
    /// once that file is gone, so the autosave is kept while this holds.
    pub fn plays_unsaved_original(&self) -> bool {
        std::iter::once(self.session()).chain(self.kept_docs()).any(|s| {
            s.sources
                .iter()
                .any(|src| src.unsaved && !io::linked(src) && s.pool.get(src.id).is_some_and(|audio| soundcraft_mix::streamed(audio).is_some()))
        })
    }

    /// [`Engine::kept_docs`], to hold on to them while the live one changes.
    pub(crate) fn kept_doc_arcs(&self) -> impl Iterator<Item = &Arc<Session>> {
        let displaced = self.merge_start.iter().flat_map(|m| m.redo.iter().chain(&m.evicted).chain(m.undo_before_zoom_cancel.iter().flatten()));
        let own = self.undo.iter().chain(&self.redo).chain(displaced).map(|h| &h.doc).chain(std::iter::once(&self.saved));
        own.chain(&self.recovered_over).chain(&self.kept_elsewhere)
    }

    /// The quality audio at another sample rate is converted at as it comes in.
    pub fn src_quality(&self) -> SrcQuality {
        self.src_quality
    }

    /// Converts audio that comes in at another sample rate at `quality` from now on (`setup.src_quality`).
    /// A conversion already running keeps the quality it started with. The session is not changed.
    pub fn set_src_quality(&mut self, quality: SrcQuality) {
        self.src_quality = quality;
    }

    /// Uses `settings` as this computer's Media Folders, for the thread that writes waveform
    /// overviews too: every way of changing them comes here, so that thread starts no job from
    /// older ones. A change waits up to two seconds for the overview being written, so it is
    /// not still writing in a Media Folder just turned on when this returns (a drive that hangs
    /// can leave that write under way; it still writes nothing under its real name there).
    #[cfg(any(unix, windows))]
    pub fn set_media_catalog(&mut self, settings: managed::Settings) {
        self.media_folders.activate(&settings);
        self.media_catalog = settings;
    }

    /// Bound Undo and Redo together, dropping farthest redo entries before oldest undo entries.
    pub fn set_history_limit(&mut self, limit: usize) {
        let limit = limit.max(1);
        let excess = self.undo.len().saturating_add(self.redo.len()).saturating_sub(limit);
        // The host sets the limit every frame: only a new limit, or a trim, makes what a gesture
        // displaced stale.
        if limit != self.history_limit || excess > 0 {
            self.merge_start = None;
        }
        self.history_limit = limit;
        let from_redo = excess.min(self.redo.len());
        self.redo.drain(..from_redo);
        self.undo.drain(..excess - from_redo);
    }

    /// Undo or Redo keeps the solo mode in effect: solos the document it restores held outside PFL
    /// (whose own mode was `restored`) don't come back into PFL, as a switch to PFL clears them.
    fn keep_pfl_clear(&mut self, restored: Option<soundcraft_mix::ListenMode>) {
        if cmd::afl_pfl::history_brings_solos_into_pfl(&self.doc, restored) {
            cmd::afl_pfl::clear_for_pfl(Arc::make_mut(&mut self.doc), restored);
        }
    }

    /// Restore the previous document while retaining current edit mode, tool, view, Options and Setup
    /// settings, tracks' MIDI settings and live input flags (and, during a record pass, the inputs of
    /// the audio tracks being recorded).
    pub fn undo(&mut self) -> bool {
        self.part_undone_states();
        let Some(mut h) = self.undo.pop() else { return false };
        // The newest step is now another edit's: the gesture's next tick starts a step of its own.
        self.merge_key = None;
        self.merge_start = None;
        // The next edit's step can restore this same document, so a later tap must not take it for the series' own.
        self.tap_step = None;
        // Nor may a later step through impulse responses.
        self.impulse_run = None;
        let cur = std::mem::replace(&mut self.doc, h.doc);
        let gens = std::mem::replace(&mut self.state_gens, h.gens);
        let takes = std::mem::replace(&mut self.takes, h.takes);
        let listen_restored = soundcraft_mix::listen_mode(&self.doc);
        self.zoom_fit.forget_gone(&cur, &self.doc);
        self.clipboard.forget_gone_tracks(&self.doc, true);
        self.keep_edit_mode(&cur);
        self.keep_view(&cur);
        self.forget_dropped_plugins(&cur, &gens.states);
        let restored = self.with_frozen_tracks();
        let (before, after) = self.keep_options(&cur, &h.before, &h.after, &mut h.midi_moved);
        self.keep_pfl_clear(listen_restored);
        if let Some(restored) = restored {
            self.settle_restored(restored);
        }
        let played_to = self.keep_timeline_selection(&cur, h.played_to);
        self.keep_runtime_track_states(&cur);
        self.locked_takes.follow_history(&cur, &self.doc, true);
        self.locked_takes.restore_cleared(&self.doc, Some(h.step));
        self.locked_takes.keep_files(&cur, &mut self.doc);
        let past = self.history_doc(Arc::clone(&cur));
        self.keep_recording_inputs(&cur);
        self.keep_armed_input_monitoring(&cur);
        self.keep_locators(&cur);
        self.follow_auditions(&cur, false);
        self.retake_changed_inserts(&cur);
        self.settled = Some(Arc::clone(&self.doc));
        self.redo.push(HistoryEntry { doc: past, gens, takes, before, after, played_to, ..h });
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Restore the next document while retaining current edit mode, tool, view, Options and Setup
    /// settings, tracks' MIDI settings and live input flags (and, during a record pass, the inputs of
    /// the audio tracks being recorded).
    pub fn redo(&mut self) -> bool {
        let Some(mut h) = self.redo.pop() else { return false };
        // The newest step is now another edit's: the gesture's next tick starts a step of its own.
        self.merge_key = None;
        self.merge_start = None;
        let cur = std::mem::replace(&mut self.doc, h.doc);
        let gens = std::mem::replace(&mut self.state_gens, h.gens);
        let takes = std::mem::replace(&mut self.takes, h.takes);
        let listen_restored = soundcraft_mix::listen_mode(&self.doc);
        self.zoom_fit.forget_gone(&cur, &self.doc);
        self.clipboard.forget_gone_tracks(&self.doc, true);
        self.keep_edit_mode(&cur);
        self.keep_view(&cur);
        self.forget_dropped_plugins(&cur, &gens.states);
        let restored = self.with_frozen_tracks();
        let (after, before) = self.keep_options(&cur, &h.after, &h.before, &mut h.midi_moved);
        self.keep_pfl_clear(listen_restored);
        if let Some(restored) = restored {
            self.settle_restored(restored);
        }
        let played_to = self.keep_timeline_selection(&cur, h.played_to);
        self.keep_runtime_track_states(&cur);
        self.locked_takes.follow_history(&cur, &self.doc, false);
        // Redo of a Clear clears again the takes whose files Undo of it brought back.
        self.locked_takes.redo_clear(h.step);
        self.locked_takes.restore_cleared(&self.doc, None);
        self.locked_takes.keep_files(&cur, &mut self.doc);
        let past = self.history_doc(Arc::clone(&cur));
        self.keep_recording_inputs(&cur);
        self.keep_armed_input_monitoring(&cur);
        self.keep_locators(&cur);
        self.follow_auditions(&cur, false);
        self.retake_changed_inserts(&cur);
        self.settled = Some(Arc::clone(&self.doc));
        self.undo.push(HistoryEntry { doc: past, gens, takes, before, after, played_to, ..h });
        self.join_redone_states();
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Takes back the take placed as step `step` ("Record", see [`Engine::undo_step`]) as if it had not been
    /// recorded, for a Cancel Take after a punch-out has placed it: the step goes, and the clips and sources it
    /// added leave the document and those Undo and Redo hold, while the edits made since stay. A take Undo has
    /// taken back leaves Redo, with what was undone after it. False, changing nothing, when the step has left the
    /// history, or a later edit changed the clips of a playlist the take went on, changed the stored timing of
    /// a MIDI clip the take cut or added, changed settings on a clip that would go, or used the audio
    /// elsewhere: on a clip, as the room tone, or in a plugin.
    pub fn discard_take(&mut self, step: u64) -> bool {
        if let Some(at) = self.redo.iter().position(|h| h.step == step) {
            // The last entry is the next Redo: those before it were undone earlier, so they come after the take.
            self.redo.drain(..=at);
            self.merge_start = None;
            return true;
        }
        let Some((at, entry)) = self.undo.iter().enumerate().find(|(_, h)| h.step == step) else { return false };
        let next = self.undo.get(at + 1);
        let before = Arc::clone(&entry.doc);
        let after = Arc::clone(next.map_or(&self.doc, |h| &h.doc));
        let takes: Vec<u64> = next.map_or(&self.takes, |h| &h.takes).iter().filter(|t| !entry.takes.contains(t)).map(|t| t.number).collect();
        let sources: BTreeSet<SourceId> = after.sources.iter().filter(|s| before.sources.iter().all(|had| had.id != s.id)).map(|s| s.id).collect();
        // The playlists the take went on, with what they held before it and right after.
        let mut lists = Vec::new();
        let mut added = HashMap::new();
        for track in &after.tracks {
            let Some(was) = before.track(track.id) else { continue };
            for (i, (was, now)) in was.playlists.iter().zip(&track.playlists).enumerate() {
                if was.clips != now.clips {
                    // Flatten Performance and Step Swing can change timing kept outside the playlist.
                    // Check both halves of a cut, including the piece that got a new id.
                    let mut timing = Vec::new();
                    let prior: HashMap<_, _> = was.clips.iter().map(|c| (c.id, c)).collect();
                    for c in &now.clips {
                        let old = prior.get(&c.id).copied();
                        if old.is_none() {
                            added.insert(c.id.0, track.id);
                        }
                        if matches!(c.content, soundcraft_model::ClipContent::Midi { .. }) && old != Some(c) {
                            timing.push((c.id.0, clip_effects::step_swing_key(c.id)));
                        }
                    }
                    lists.push((track.id, i, &was.clips, &now.clips, timing));
                }
            }
        }
        // The take and any new right-hand pieces have no clip to keep later edits on. Compare the
        // same settings Repeat copies, without cloning the values or swing states. A deleted track
        // has no settings to lose, but the history that can bring it back gets checked separately.
        let settings_match = |doc: &Session| {
            let would_go =
                |key: &str| selection_repeat::metadata_owner(key).and_then(|id| added.get(&id)).is_some_and(|&track| doc.track(track).is_some());
            after.edit.values.iter().filter(|(k, _)| would_go(k)).eq(doc.edit.values.iter().filter(|(k, _)| would_go(k)))
                && after.edit.flags.iter().filter(|k| would_go(k)).eq(doc.edit.flags.iter().filter(|k| would_go(k)))
        };
        let untouched = |doc: &Session| {
            // The room tone and a plugin's sample (a Sampler, a Convolution Reverb) play a source with no clip on it.
            let played = |source: &SourceId| {
                doc.room_tone.is_some_and(|tone| tone.source == *source) || doc.tracks.iter().any(|t| plugin_sources(t).any(|used| used == *source))
            };
            if sources.iter().any(played) {
                return false;
            }
            if !added.is_empty() && !std::ptr::eq(doc, after.as_ref()) && !settings_match(doc) {
                return false;
            }
            let kept = lists.iter().all(|(id, i, ..)| doc.track(*id).is_none_or(|t| t.playlists.len() > *i));
            kept && doc.tracks.iter().all(|t| {
                t.playlists.iter().enumerate().all(|(i, p)| match lists.iter().find(|(id, list, ..)| (*id, *list) == (t.id, i)) {
                    Some((.., now, timing)) => {
                        p.clips == **now
                            && timing.iter().all(|(id, key)| {
                                doc.midi_originals.get(id) == after.midi_originals.get(id) && doc.edit.values.get(key) == after.edit.values.get(key)
                            })
                    }
                    None => !p.clips.iter().any(|c| c.source().is_some_and(|source| sources.contains(&source))),
                })
            })
        };
        let mut later = self.undo.iter().skip(at + 1).chain(&self.redo).map(|h| &h.doc).chain(std::iter::once(&self.doc));
        if !later.all(|doc| untouched(doc)) {
            return false;
        }
        let strip = |arc: &mut Arc<Session>| {
            let with_take = Arc::clone(arc);
            let doc = Arc::make_mut(arc);
            for (id, i, was, now, _) in &lists {
                if let Some(playlist) = doc.track_mut(*id).and_then(|t| t.playlists.get_mut(*i)) {
                    playlist.clips.clone_from(was);
                }
                // The take's stored performance can outlive a deleted track. Remove it here too.
                // forget_gone below drops settings for clips that are still absent.
                clip_effects::bring_back(&before, doc, was, now);
            }
            doc.sources.retain(|s| !sources.contains(&s.id));
            for id in &sources {
                doc.pool.remove(*id);
            }
            clip_effects::forget_gone(&with_take, arc);
            with_take
        };
        for entry in self.undo.iter_mut().skip(at + 1).chain(&mut self.redo) {
            let with_take = strip(&mut entry.doc);
            // Undo and Redo must not restore a render that still plays the discarded take.
            freeze::settle(Some(&with_take), &mut entry.doc);
            Arc::make_mut(&mut entry.takes).retain(|t| !takes.contains(&t.number));
        }
        let with_take = strip(&mut self.doc);
        // A track frozen since holds the take in its render.
        self.settle_frozen(&with_take);
        Arc::make_mut(&mut self.takes).retain(|t| !takes.contains(&t.number));
        self.undo.remove(at);
        self.merge_start = None;
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Undo and Redo never change the Edit tool, the Edit mode or its settings (Shuffle Lock above all),
    /// nor the MIDI Editor's view, tool, scale, Snap to Scale, settings and the other tracks it shows, nor the settings of Input Quantize and Options › MIDI Thru.
    fn keep_edit_mode(&mut self, from: &Session) {
        use edit::{RELATIVE_GRID, SHUFFLE_LOCK, SNAP_TO_GRID};
        let flags = [SNAP_TO_GRID, SHUFFLE_LOCK, RELATIVE_GRID, "midi.input_quantize", soundcraft_mix::NO_MIDI_THRU, cmd::SCALE_SNAP];
        let values = [&cmd::MIDI_EDITOR_KEPT_BY_UNDO[..], &cmd::MIDI_OPTIONS_KEPT_BY_UNDO[..]].concat();
        let scale = cmd::scale_setting(&from.edit);
        let reference = cmd::midi_reference_kept_by_undo(from, &self.doc);
        let ed = &self.doc.edit;
        if (ed.tool, ed.edit_mode) != (from.edit.tool, from.edit.edit_mode)
            || flags.iter().any(|f| ed.flag(f) != from.edit.flag(f))
            || values.iter().any(|k| ed.values.get(*k) != from.edit.values.get(*k))
            || cmd::scale_setting(ed) != scale
            || !reference.is_empty()
        {
            let ed = &mut Arc::make_mut(&mut self.doc).edit;
            (ed.tool, ed.edit_mode) = (from.edit.tool, from.edit.edit_mode);
            for f in flags {
                ed.set_flag(f, from.edit.flag(f));
            }
            for k in values {
                match from.edit.values.get(k) {
                    Some(v) => ed.values.insert(k.to_string(), *v),
                    None => ed.values.remove(k),
                };
            }
            cmd::set_scale_setting(ed, scale.as_deref());
            for (flag, shown) in reference {
                ed.set_flag(&flag, shown);
            }
        }
    }

    /// The `options.*` commands, the MIDI and click setup, MIDI Track Offsets and MIDI Real-Time
    /// Properties make no undo step, so Undo and Redo keep each of these settings as it is now,
    /// unless the step itself changed it. Then it moves with the step: a track's MIDI settings
    /// always, the others (Create Click Track turns Click on) only while they are still as the step
    /// left them. The step goes from `from` to `to`; `midi_moved` collects the tracks' MIDI settings
    /// it changed.
    /// Return the actual destination and source so reversing this step only reverses settings
    /// it moved. A manual override preserved here must survive the return trip too.
    fn keep_options(
        &mut self,
        now: &Session,
        to: &undo_options::Options,
        from: &undo_options::Options,
        midi_moved: &mut undo_options::MidiNames,
    ) -> (undo_options::Options, undo_options::Options) {
        let current = undo_options::Options::of(&now.edit);
        let want = to.across(from, &current, midi_moved, now, &self.doc);
        // Copy only when some setting has to change, so shared snapshots stay shared.
        if undo_options::Options::of(&self.doc.edit) != want {
            want.apply(&mut Arc::make_mut(&mut self.doc).edit);
        }
        (want, current)
    }

    /// Unlinked, no edit moves the timeline selection, which Play and Record go by: Undo and Redo leave it as it is now. Only
    /// a take or an automation pass takes it along, while it is still as playback left it (`played_to`). Return what that is
    /// for the way back.
    fn keep_timeline_selection(&mut self, from: &Session, played_to: Option<Range>) -> Option<Range> {
        let (now, then) = (from.edit.timeline_selection, &self.doc.edit);
        if played_to == Some(now) {
            return Some(then.timeline_selection);
        }
        if !then.link_timeline_edit && then.timeline_selection != now {
            Arc::make_mut(&mut self.doc).edit.timeline_selection = now;
        }
        None
    }

    /// The newest undo step is a take or an automation pass. Its Undo goes back to the range it covered, although Stop moves
    /// the timeline selection ([`Engine::follow_playback`]). A place marked since the step began stays.
    pub fn note_pass(&mut self) {
        let covered = self.doc.edit.timeline_selection;
        if let Some(step) = self.undo.last_mut().filter(|step| step.doc.edit.timeline_selection == covered) {
            step.played_to = Some(covered);
        }
    }

    /// [`Engine::note_pass`] for a take that is placed only after Stop moved the selection to `left`
    /// ([`Engine::follow_playback`]): its Undo goes back to `covered`, the edit and timeline selections of the pass.
    pub fn note_late_pass(&mut self, covered: (Range, Range), left: Range) {
        if self.doc.edit.timeline_selection != left {
            return self.note_pass();
        }
        if let Some(step) = self.undo.last_mut().filter(|step| step.doc.edit.timeline_selection == left) {
            let edit = &mut Arc::make_mut(&mut step.doc).edit;
            // An edit selection made since Stop stays: unlinked, the timeline's doesn't move with it.
            if edit.selection == left {
                edit.selection = covered.0;
            }
            edit.timeline_selection = covered.1;
            step.played_to = Some(left);
        }
    }

    /// Insertion Follows Playback: the insertion point goes where playback stopped, and the timeline selection with it, also
    /// while the two aren't linked, as Play goes on from there.
    pub fn follow_playback(&mut self, at: Samples) {
        let (from, to) = (self.doc.edit.timeline_selection, Range::point(at));
        if let Some(left) = self.undo.iter_mut().rev().find_map(|step| step.played_to.as_mut()).filter(|left| **left == from) {
            *left = to;
        }
        let edit = &mut self.session_mut().edit;
        (edit.selection, edit.timeline_selection) = (to, to);
    }

    /// Undo and Redo revert edits, not the view: the horizontal zoom, the scroll, Zoom Toggle (with
    /// the heights it fitted, which live outside the document) and what the `view.*` commands
    /// without an undo step set stay as they are now. Track heights, the waveform zoom and zoom
    /// presets follow the restored document.
    fn keep_view(&mut self, from: &Session) {
        /// How the flags of the View menu's switches start.
        const SWITCHES: [&str; 4] = ["view.", "edit_view.", "expanded_send.", "waveform."];
        let is_switch = |flag: &String| SWITCHES.iter().any(|start| flag.starts_with(start));
        let (now, then) = (&from.edit, &self.doc.edit);
        let want = soundcraft_model::EditState {
            zoom: ZoomState { samples_per_px: now.zoom.samples_per_px, scroll: now.zoom.scroll, ..then.zoom },
            zoom_toggle: now.zoom_toggle.clone(),
            rulers: now.rulers.clone(),
            main_counter: now.main_counter,
            sub_counter: now.sub_counter,
            grid: now.grid,
            grid_lines: now.grid_lines,
            grid_clips_markers: now.grid_clips_markers,
            grid_follow_main: now.grid_follow_main,
            nudge: now.nudge,
            nudge_follow_main: now.nudge_follow_main,
            flags: then.flags.iter().filter(|f| !is_switch(f)).chain(now.flags.iter().filter(|f| is_switch(f))).cloned().collect(),
            ..then.clone()
        };
        // Copy only when some setting has to change, so shared snapshots stay shared.
        if want != *then {
            Arc::make_mut(&mut self.doc).edit = want;
        }
    }

    /// Undo and Redo of other edits leave the left and right locators where they are: setting one is
    /// no undo step, so a snapshot taken before it must not move it back (#1969).
    fn keep_locators(&mut self, from: &Session) {
        if cmd::locator_values(&self.doc.edit) != cmd::locator_values(&from.edit) {
            cmd::set_locator_values(&mut Arc::make_mut(&mut self.doc).edit, cmd::locator_values(&from.edit));
        }
    }

    /// Undo and Redo must not restore live input states captured in document snapshots. A track
    /// absent from the current document comes back safe rather than inheriting a historical arm, and
    /// one the restored document has in Record Safe leaves record (during a pass, its take goes on,
    /// as after `mix.record_safe`: [`Self::safe_takes`]).
    fn keep_runtime_track_states(&mut self, from: &Session) {
        let states: std::collections::HashMap<_, _> = from
            .tracks
            .iter()
            .filter(|track| track.mixer.record_arm || track.mixer.input_monitor)
            .map(|track| (track.id, (track.mixer.record_arm, track.mixer.input_monitor)))
            .collect();
        let safe: std::collections::HashSet<_> = states.keys().copied().filter(|id| record_safe::is_on(&self.doc, *id)).collect();
        // A take such a track is recording goes on to the end of the pass, as `mix.record_safe` leaves it.
        let disarmed: Vec<TrackId> = safe.iter().copied().filter(|id| states.get(id).is_some_and(|s| s.0) && self.doc.track(*id).is_some()).collect();
        self.note_safe_takes(disarmed);
        let state = |id| {
            let (armed, monitored) = states.get(&id).copied().unwrap_or((false, false));
            (armed && !safe.contains(&id), monitored)
        };
        // Keep shared snapshots untouched when the restored flags already match.
        if self.doc.tracks.iter().all(|track| (track.mixer.record_arm, track.mixer.input_monitor) == state(track.id)) {
            return;
        }
        for track in &mut Arc::make_mut(&mut self.doc).tracks {
            (track.mixer.record_arm, track.mixer.input_monitor) = state(track.id);
        }
    }

    /// Undo and Redo during a record pass leave the input of a record-enabled audio track, or one
    /// Record Safe took out of record during the pass, as it is, as `track.input` does: its take
    /// file holds that input. A bus it listens to stays too, also when the restored document is
    /// from before that bus was made. What the restored document had is noted, so that the history
    /// does not change ([`Self::history_doc`]).
    fn keep_recording_inputs(&mut self, from: &Session) {
        if !self.transport.recording {
            return;
        }
        let safe_takes = self.safe_takes().to_vec();
        for kept in from.tracks.iter().filter(|t| keeps_input_in_pass(t, &safe_takes)) {
            let input = &kept.mixer.input;
            if let Some(past) = self.doc.track(kept.id).map(|t| t.mixer.input.clone())
                && past != *input
                && let Some(t) = Arc::make_mut(&mut self.doc).track_mut(kept.id)
            {
                t.mixer.input = input.clone();
                self.held_inputs.inputs.push((kept.id, past));
            }
            if let Route::Bus(id) = *input
                && self.doc.track(kept.id).is_some()
                && self.doc.bus(id).is_none()
                && let Some(bus) = from.bus(id)
            {
                let doc = Arc::make_mut(&mut self.doc);
                doc.busses.push(bus.clone());
                // Its id must not be handed out again.
                let (history, raised) = (doc.next_id, doc.next_id.max(id.0.saturating_add(1)));
                doc.next_id = raised;
                // The first value the history had stays, whatever raises it after.
                let first = self.held_inputs.next_id.map_or(history, |(first, _)| first);
                self.held_inputs.next_id = Some((first, raised));
                self.held_inputs.busses.push(id);
            }
        }
    }

    /// `cur`, the current document on its way into the history, with what the history has where
    /// [`Self::keep_recording_inputs`] left it otherwise.
    fn history_doc(&mut self, mut cur: Arc<Session>) -> Arc<Session> {
        let held = std::mem::take(&mut self.held_inputs);
        if held.inputs.is_empty() && held.busses.is_empty() {
            return cur;
        }
        let doc = Arc::make_mut(&mut cur);
        // Not when something raised it since: those ids are in use.
        if let Some((history, _)) = held.next_id.filter(|&(_, raised)| raised == doc.next_id) {
            doc.next_id = history;
        }
        for (id, input) in held.inputs {
            if let Some(t) = doc.track_mut(id) {
                t.mixer.input = input;
            }
        }
        doc.busses.retain(|b| !held.busses.contains(&b.id));
        cur
    }

    /// Name the undo step of the command now running, where one command does two kinds of edit
    /// (`edit.move_clips` with `copy` is "Copy Clips"). Unnamed steps take the command's label.
    pub(crate) fn name_undo(&mut self, label: &'static str) {
        self.undo_name = Some(label);
    }

    /// Undo and Redo keep Options > Monitor Input on Record-Enabled Tracks as it is now: it
    /// decides whether armed tracks feed live input to the outputs, so a restored snapshot must
    /// not switch it back on after it was turned off (nor off after it was turned on).
    fn keep_armed_input_monitoring(&mut self, from: &Session) {
        let now = from.edit.flag(soundcraft_mix::MONITOR_ARMED_INPUT);
        if self.doc.edit.flag(soundcraft_mix::MONITOR_ARMED_INPUT) != now {
            Arc::make_mut(&mut self.doc).edit.set_flag(soundcraft_mix::MONITOR_ARMED_INPUT, now);
        }
    }

    /// Record an undo point manually (for interactive gestures committed by the UI). It is a step of
    /// its own: a gesture or automation pass still going on (a take placed by a punch-out while a
    /// fader is ridden) goes on in a new step after it, so undoing the rest of it leaves this one.
    pub fn push_undo(&mut self, label: &str, before: Arc<Session>) {
        if Arc::ptr_eq(&before, &self.doc) {
            return;
        }
        self.settle_frozen(&before);
        let gens = Arc::clone(&self.state_gens);
        self.push_history(label, before, gens);
        // Inside `execute_merged` that call decides which gesture goes on.
        self.merge_key = None;
    }

    /// The document as it is, if it has frozen tracks that a change to it may make wrong.
    fn with_frozen_tracks(&self) -> Option<Arc<Session>> {
        self.doc.tracks.iter().any(|t| t.frozen).then(|| Arc::clone(&self.doc))
    }

    /// Unfreezes the tracks whose render the edit since `before` made wrong, and says so.
    fn settle_frozen(&mut self, before: &Arc<Session>) {
        if Arc::ptr_eq(before, &self.doc) {
            return;
        }
        let mut before = Arc::clone(before);
        if let Some((track, slot)) = self.same_sound {
            freeze::take_plugin(Arc::make_mut(&mut before), &self.doc, track, slot);
        }
        for name in freeze::settle(Some(&before), &mut self.doc) {
            let plugin = self.maybe_changed.clone();
            self.message(match &plugin {
                Some(plugin) => format!("{name} was unfrozen, because {plugin} may have changed in its own window or while you played it"),
                None => format!("{name} was unfrozen, because what it plays changed"),
            });
            self.unfrozen.push(Unfrozen { track: name, plugin });
        }
    }

    /// The next command changes what the session stores for the plugin in `slot`, but not how it
    /// sounds: the plugin itself reported it, with nobody having touched it. Frozen tracks it is
    /// heard on stay frozen.
    pub fn keep_freeze_of(&mut self, track: TrackId, slot: usize) {
        self.same_sound = Some((track, slot));
    }

    /// The tracks whose insert in `slot` takes a value set on the one of `track`. With `same_sound` the plugin reported it
    /// by itself: it doesn't reach a track a freeze holds the sound of, which it would unfreeze.
    pub fn insert_followers(&self, track: TrackId, slot: usize, same_sound: bool) -> Vec<TrackId> {
        let Some(plugin) = freeze::plugin(&self.doc, track, slot) else { return Vec::new() };
        cmd::linked_inserts(&self.doc, track, slot, &plugin.plugin, same_sound).0
    }

    /// The command now running stores settings `plugin` may have changed without saying what: if that
    /// unfreezes tracks, this is why.
    pub(crate) fn maybe_changed(&mut self, plugin: String) {
        self.maybe_changed = Some(plugin);
    }

    /// Whether the command now running was announced with [`Engine::keep_freeze_of`] this slot.
    pub(crate) fn keeps_freeze_of(&self, track: TrackId, slot: usize) -> bool {
        self.same_sound == Some((track, slot))
    }

    /// Whether `now`, read from the live instance of `generation`, holds the same settings as the
    /// `stored` ones: it was read before (or loaded) since the plugin was last `edited`.
    pub(crate) fn same_plugin_state(
        &mut self,
        (track, slot): (TrackId, usize),
        generation: u64,
        stored: Option<&soundcraft_model::Insert>,
        now: Option<&[u8]>,
        edited: bool,
    ) -> bool {
        let (params, had) = stored.map(plugin_settings).unwrap_or_default();
        let now = hash_of(now.unwrap_or_default());
        // The first state read from an instance: it was made with the one stored.
        let known = self
            .known_states
            .entry((track, slot, generation))
            .or_insert_with(|| KnownStates::from([(params, std::collections::HashSet::from([had]))]));
        let mut same = holds(known, params, had);
        if edited && !known.get(&params).is_some_and(|states| states.contains(&now)) {
            known.clear();
            same = false;
        }
        known.entry(params).or_default().insert(now);
        same
    }

    /// Whether storing `state`, read from the live instance of the plugin in `slot`, would leave the
    /// tracks frozen that it is heard on. With `edited`, somebody may have changed it.
    pub fn plugin_state_keeps_freeze(&self, track: TrackId, slot: usize, state: &[u8], edited: bool) -> bool {
        let Some(plugin) = freeze::plugin(&self.doc, track, slot) else { return false };
        let ((params, had), now) = (plugin_settings(plugin), hash_of(state));
        match self.known_states.get(&(track, slot, self.state_generation(track, slot))) {
            Some(known) => holds(known, params, had) && (!edited || known.get(&params).is_some_and(|states| states.contains(&now))),
            None => !edited || now == had,
        }
    }

    /// Undo and Redo went from `cur`, with its `gens`, to the document as it is now. A plugin that
    /// `cur` didn't have is made again from what the document stores: that is all its instance holds,
    /// whatever the one before it was set to. One made again only for another width goes on from the
    /// settings of the one before it.
    fn forget_dropped_plugins(&mut self, cur: &Session, gens: &StateGenerations) {
        for (&(track, slot, generation), known) in &mut self.known_states {
            let now = self.state_gens.states.get(&(track, slot)).copied().unwrap_or(0);
            let Some(plugin) = freeze::plugin(&self.doc, track, slot).filter(|_| now == generation) else { continue };
            let kept = gens.get(&(track, slot)).copied().unwrap_or(0) == generation
                && freeze::plugin(cur, track, slot).is_some_and(|p| p.plugin == plugin.plugin);
            if !kept {
                let (params, state) = plugin_settings(plugin);
                *known = KnownStates::from([(params, std::collections::HashSet::from([state]))]);
            }
        }
    }

    /// Undo and Redo don't change what a plugin was set to in its own window. Unfreezes the tracks
    /// of the document they brought back whose render was made with other settings than it holds.
    fn settle_restored(&mut self, mut rendered: Arc<Session>) {
        for (&(track, slot, generation), known) in &self.known_states {
            if generation != self.state_generation(track, slot) {
                continue;
            }
            let Some(plugin) = freeze::plugin(&self.doc, track, slot) else { continue };
            let (params, had) = plugin_settings(plugin);
            if !holds(known, params, had) {
                freeze::forget_plugin(Arc::make_mut(&mut rendered), track, slot);
            }
        }
        self.settle_frozen(&rendered);
    }

    fn push_history(&mut self, label: &str, before: Arc<Session>, gens: Arc<SlotMarks>) {
        if Arc::ptr_eq(&before, &self.doc) {
            return;
        }
        // A new step starts from the current document as it is.
        self.held_inputs = HeldInputs::default();
        // The clips that the edit took out leave no Clip Effects behind. Undo has them in `before`.
        clip_effects::forget_gone(&before, &mut self.doc);
        // Nor do notes it took out or changed leave a swing history for others to inherit.
        clip_effects::forget_edited_swing(&before, &mut self.doc);
        cmd::forget_stale_scale_spans(&before, &mut self.doc);
        let (from, to) = (undo_options::Options::of(&before.edit), undo_options::Options::of(&self.doc.edit));
        let takes = Arc::clone(&self.takes);
        self.steps_made += 1;
        self.undo.push(HistoryEntry {
            label: label.to_string(),
            step: self.steps_made,
            doc: before,
            gens,
            takes,
            before: from,
            after: to,
            midi_moved: Default::default(),
            height_boundaries: Vec::new(),
            played_to: None,
        });
        let excess = self.undo.len().saturating_sub(self.history_limit);
        if let Some(key) = self.merge_capture.take() {
            // A gesture's first step: keep what it displaces, for a cancel to put back.
            let evicted = self.undo.drain(..excess).collect();
            if let Some(at) = self.undo.len().checked_sub(1) {
                let redo = std::mem::take(&mut self.redo);
                self.merge_start = Some(MergeStart { key, ticks: Default::default(), at, redo, evicted, undo_before_zoom_cancel: None });
            } else {
                // A history limit of 0 keeps not even this step, so there is nothing to cancel.
                self.redo.clear();
                self.merge_start = None;
            }
        } else {
            self.undo.drain(..excess);
            self.redo.clear();
            self.merge_start = None;
        }
    }

    /// Whether the transport plays once the requests already waiting for the host have run.
    pub fn will_play(&self) -> bool {
        cmd::midi::plays_on(self)
    }

    /// Whether command `id` must wait for the take being recorded: nothing may replace the
    /// session or quit under it, and the Track menu's commands that add, duplicate, delete or split
    /// tracks (New, Duplicate, Delete, Create Click Track, Split into Mono, Extract MIDI, Move to
    /// New Folder, Merge into Stereo, Commit, Bounce) wait for Stop. An import onto new tracks still adds tracks; none is taken away.
    /// An undo or redo that would take a track away waits for Stop too: it may be one being
    /// recorded, or one whose take ended during the pass. So does one that would change a track's
    /// active playlist (New Playlist, an earlier loop take), and choosing another playlist, Toggle
    /// Recent Playlist or Show Target Playlist: the take would land on the playlist shown then,
    /// over what is there. New Playlist and Duplicate Playlist go on: the take lands on the new
    /// playlist and the one before keeps what it holds. Any
    /// track counts, as the engine doesn't know which tracks the pass records. Undoing an earlier
    /// step that leaves the tracks and the playlist each one shows, such as the previous take, goes on.
    /// Play Edit, Play Timeline and Half-Speed Playback wait as well: they start playback over at a selection, and the take
    /// would stop at its end. They join the requests that still wait for the host, so a take that one of those ends doesn't
    /// hold them up.
    pub fn blocked_while_recording(&self, id: &str) -> bool {
        if matches!(id, "transport.play_selection" | "edit.play_timeline" | "transport.half_speed") {
            return self.records_on();
        }
        if !self.transport.recording {
            return false;
        }
        match id {
            "session.new" | "session.open" | "session.close" | "session.revert" | "session.recovery.open" | "app.quit" => true,
            "track.new" | "track.duplicate" | "track.delete" => true,
            "track.create_click" | "track.split_into_mono" | "track.extract_midi" | "track.move_to_new_folder" => true,
            "track.merge_to_stereo" | "track.commit" | "track.bounce" => true,
            "track.playlist_select" | "track.toggle_recent_playlist" | "track.show_target_playlist" => true,
            "edit.undo" => self.undo.last().is_some_and(|h| self.changes_a_take_target(&h.doc)),
            "edit.redo" => self.redo.last().is_some_and(|h| self.changes_a_take_target(&h.doc)),
            _ => false,
        }
    }

    /// Whether a take runs once the requests already waiting for the host have run. A Play or Space
    /// in Record Ready (on now, or turned on by a Record button waiting before it) starts one.
    pub fn records_on(&self) -> bool {
        self.after_requests().0
    }

    /// Whether the transport is in Record Ready once the requests already waiting for the host have run.
    pub fn record_ready_on(&self) -> bool {
        self.after_requests().1
    }

    /// (recording, Record Ready, playing) once the requests already waiting for the host have run.
    fn after_requests(&self) -> (bool, bool, bool) {
        let start = (self.transport.recording, self.transport.record_ready, self.transport.playing);
        self.transport_requests.iter().fold(start, |state, r| self.after_request(state, r))
    }

    /// The state (recording, Record Ready, playing) once the host has run `r` from `state`.
    pub(crate) fn after_request(&self, (recording, ready, playing): (bool, bool, bool), r: &TransportRequest) -> (bool, bool, bool) {
        use TransportRequest as R;
        let waits = self.session().edit.flag(WAIT_FOR_NOTE) && io::records_midi(self);
        match r {
            // With Wait for Note the record keys from stop arm the transport too: the first MIDI event
            // starts the pass. While the transport runs they record as usual.
            R::Record(_) | R::RecordInto(..) if waits && !recording && !playing => (false, !ready, false),
            R::Record(_) | R::RecordInto(..) => (!recording, false, playing || !recording),
            // The Record buttons from stop arm or disarm; otherwise they record as Record does.
            R::RecordReady if !recording && !playing => (false, !ready, false),
            R::RecordReady => (!recording, false, true),
            R::Play | R::PlayFrom(_) if ready => (true, false, true),
            R::Play | R::PlayFrom(_) => (recording, ready, true),
            R::TogglePlay if !playing && ready => (true, false, true),
            R::TogglePlay if !playing => (false, false, true),
            R::Stop | R::Pause | R::TogglePlay | R::ResetSession => (false, false, false),
            // Refused in Record Ready, which stays on (the host refuses one queued after a Record button).
            R::HalfSpeed if ready && !playing => (recording, ready, playing),
            // These play without recording: they end Record Ready.
            R::PlaySelection | R::PlayRange(_) | R::HalfSpeed => (recording, false, true),
            // Destructive Record refuses to cancel, so that take goes on.
            R::CancelTake => {
                let keeps = recording && self.session().edit.record_mode == "destructive";
                (keeps, ready, keeps)
            }
            // A jump ends the take. A cue leaves it running.
            R::Locate(_) | R::Step(_) | R::GoToEnd(_) | R::ReturnToZero => (false, ready, playing),
            _ => (recording, ready, playing),
        }
    }

    /// Whether a take runs that a request already waiting for the host ends, such as a Stop. Until the host has run
    /// it, [`Self::blocked_while_recording`] still refuses commands.
    pub fn take_is_ending(&self) -> bool {
        self.transport.recording && !self.records_on()
    }

    /// A record pass starts: the host calls it as the transport starts recording. The tracks the
    /// previous pass kept recording after Record Safe took them out of record no longer record.
    pub fn begin_record_pass(&mut self) {
        self.transport.recording = true;
        self.safe_takes.clear();
    }

    /// The tracks Record Safe took out of record during the pass under way (`mix.record_safe`, or
    /// Undo and Redo bringing it back): what a pass records is settled when it starts, so each
    /// goes on recording to its end. A MIDI or instrument track armed again and then taken out
    /// of record is no longer one; nor, outside a pass, is any.
    pub fn safe_takes(&self) -> &[TrackId] {
        if self.transport.recording { &self.safe_takes } else { &[] }
    }

    /// Note that Record Safe took `tracks` out of record during the pass under way.
    pub(crate) fn note_safe_takes(&mut self, tracks: impl IntoIterator<Item = TrackId>) {
        if !self.transport.recording {
            return;
        }
        for t in tracks {
            if !self.safe_takes.contains(&t) {
                self.safe_takes.push(t);
            }
        }
    }

    /// `mix.record_arm` changed the record enable of `tracks`: from here on that decides whether
    /// they record.
    pub(crate) fn forget_safe_takes(&mut self, tracks: &[TrackId]) {
        self.safe_takes.retain(|t| !tracks.contains(t));
    }

    /// Whether going to the document `to` would take away a track or change its active playlist.
    /// A playlist keeps no id: one at another index with the same name and the same clips (clip
    /// ids are unique) is the same playlist, moved by deleting an unused one before it.
    fn changes_a_take_target(&self, to: &Session) -> bool {
        self.doc.tracks.iter().any(|t| {
            to.track(t.id)
                .is_none_or(|x| x.active_playlist != t.active_playlist && x.playlists.get(x.active_playlist) != t.playlists.get(t.active_playlist))
        })
    }

    /// Whether command `spec` can run now with `params`.
    fn check_available(&self, spec: &CommandSpec, params: &Value) -> Result<()> {
        if self.blocked_while_recording(spec.id) {
            return Err(EngineError::Disabled(spec.id.to_string(), "stop recording first".into()));
        }
        if let Err(reason) = (spec.enabled)(self) {
            // A call that names its targets (tracks, clips, a range) does not need a selection;
            // the command itself validates them.
            let names_targets = ["track", "tracks", "clip", "clips", "sources", "start", "end", "at"].iter().any(|k| params.get(k).is_some());
            if !names_targets {
                return Err(EngineError::Disabled(spec.id.to_string(), reason));
            }
        }
        Ok(())
    }

    /// Run a command by id. Never panics: escaped panics become `EngineError::Internal` and the
    /// document is restored.
    pub fn execute(&mut self, id: &str, params: &Value) -> Result<Value> {
        self.execute_registered(id, params, true, |engine, spec, params, offered| {
            if let Some(made) = offered {
                return Ok(made.place(engine));
            }
            match spec.run {
                cmd::CommandRun::Immediate(run) => run(engine, params),
                cmd::CommandRun::ClipExport(prepare) => {
                    let export = prepare(engine, params)?;
                    let (written, clipped) = export.run()?;
                    Ok(json!({"written": written, "clipped": clipped, "dir": export.dir()}))
                }
            }
        })
    }

    /// Dispatch the registered native dialog export, leaving render and write for the worker.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn prepare_clip_export(&mut self, params: &Value) -> Result<io::PendingClipExport> {
        let id = io::ClipExport::COMMAND;
        self.execute_registered(id, params, false, |engine, spec, params, _| {
            let cmd::CommandRun::ClipExport(prepare) = spec.run else {
                return Err(EngineError::Internal(id.into(), "expected a clip export command".into()));
            };
            let export = prepare(engine, params)?;
            Ok(io::PendingClipExport { export, roots: file_access::current(), journal: spec.journal.then(|| engine.journal_reserve(params)) })
        })
    }

    fn execute_registered<T>(
        &mut self,
        id: &str,
        params: &Value,
        journal_on_success: bool,
        run: impl FnOnce(&mut Self, &CommandSpec, &Value, Option<work::Offered>) -> Result<T>,
    ) -> Result<T> {
        let same_sound = self.same_sound.take();
        self.maybe_changed = None;
        let params = &*cmd::without_null_targets(params);
        let offered = self.take_offered(id, params);
        let spec = find_command(id).ok_or_else(|| EngineError::UnknownCommand(id.to_string()))?;
        // (one whose result is here was available when it began: a selection moved since is no reason
        // to throw the result away)
        if offered.is_none() {
            self.check_available(spec, params)?;
        }
        let run = |engine: &mut Self, params: &Value| run(engine, spec, params, offered);
        if spec.view {
            return self.execute_view(spec, params, run);
        }
        let before = Arc::clone(&self.doc);
        let gens = Arc::clone(&self.state_gens);
        let rev = self.revision;
        let dirty = self.dirty;
        self.staged_insert_edits.clear();
        self.undo_name = None;
        let side_effects = (self.clipboard.clone(), self.messages.clone(), self.transport_requests.clone(), self.last_selection.clone());
        let messages_total = self.messages_total;
        self.same_sound = same_sound;
        self.settled = None;
        let rendered = io::begin_rendered();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(self, params)));
        // Asking for the document copies it, so a command that then finds nothing to do leaves an equal copy. That is no
        // change: its step would undo nothing, and making it would drop Redo. A plug-in given its state anew is one.
        // A drag that goes on drops the step of each tick itself, so its many ticks are spared the comparison. A new
        // selection is found first, before the tracks of a long session are gone through.
        let copied = !Arc::ptr_eq(&before, &self.doc);
        if copied && !self.merge_continuing && Arc::ptr_eq(&gens, &self.state_gens) && before.edit == self.doc.edit && before == self.doc {
            self.doc = Arc::clone(&before);
        }
        let result = match result {
            Ok(r) => r,
            Err(p) => {
                self.same_sound = None;
                self.doc = before;
                self.state_gens = gens;
                self.revision = rev.wrapping_add(1);
                self.dirty = dirty;
                (self.clipboard, self.messages, self.transport_requests, self.last_selection) = side_effects;
                self.messages_total = messages_total;
                io::end_rendered(rendered, true);
                return Err(EngineError::Internal(id.to_string(), panic_message(&*p)));
            }
        };
        // A locate that adds no undo step of its own, while a step is held (an automation pass),
        // leaves it to the host: the pass writes where the playhead leaves into the step it ends,
        // then calls `end_merge`. Ending it here would put those points in the step after.
        let locates = !spec.undoable
            && self.merge_hold.is_some()
            && self
                .transport_requests
                .get(side_effects.2.len()..)
                .is_some_and(|new| new.iter().any(|r| r.moves_playhead() || matches!(r, TransportRequest::PlayFrom(_))));
        if result.is_ok() && copied && !locates {
            // Only a command that asks for the document ends a gesture, so Stop doesn't split the pass it ends. One that
            // left it equal does too: it is in the journal, and a cancel must not go back to before it. One that fails
            // doesn't: what it did is taken back below.
            self.merge_key = None;
            self.merge_start = None;
        }
        match result {
            Ok(v) => {
                let settled = self.settled.take();
                self.settle_frozen(settled.as_ref().unwrap_or(&before));
                self.same_sound = None;
                self.maybe_changed = None;
                io::end_rendered(rendered, false);
                // A command that adds or reorders tracks may leave a folder apart from its members
                // (a new track inserted after a member, say): put the folder order back, in the same
                // step.
                if !Arc::ptr_eq(&before, &self.doc) && folders::tracks_changed(&before, &self.doc) && !folders::in_folder_order(&self.doc) {
                    folders::normalize_folder_order(Arc::make_mut(&mut self.doc));
                }
                if !Arc::ptr_eq(&before, &self.doc) {
                    // Only these edit an insert where it stands; anything else that changed the
                    // auditioned slot may have replaced it.
                    let in_place = matches!(id, "mix.insert_param" | "mix.insert_params" | "mix.insert_bypass" | "mix.insert_active");
                    self.follow_auditions(&before, in_place);
                    if in_place {
                        self.log_insert_edits();
                    } else {
                        for at in inserts_changed(&before, &self.doc) {
                            self.retake_insert(at.0, at.1);
                        }
                    }
                }
                // A new transport request or an explicit range selection starts navigation again,
                // even when the document and its selection did not change.
                if (id == "edit.select" && (params.get("start").is_some() || params.get("clips").is_some()))
                    || (self.transport_requests.len() != side_effects.2.len()
                        && !matches!(
                            id,
                            "transport.rewind" | "transport.fast_forward" | "midi.audition" | "file.preview_audio" | "file.preview_stop"
                        ))
                {
                    self.stopped_step_revision = None;
                }
                // Linked, the timeline selection is the edit selection after every command that moves either of them or links them.
                let (was, edit) = (&before.edit, &self.doc.edit);
                let moved = edit.selection != was.selection || edit.timeline_selection != was.timeline_selection || !was.link_timeline_edit;
                if edit.link_timeline_edit && moved && edit.timeline_selection != edit.selection {
                    let edit = &mut Arc::make_mut(&mut self.doc).edit;
                    edit.timeline_selection = edit.selection;
                }
                cmd::remember_selection(self, &before);
                cmd::hold_clip(self);
                if !Arc::ptr_eq(&before, &self.doc) {
                    self.zoom_fit.forget_gone(&before, &self.doc);
                    self.clipboard.forget_gone_tracks(&self.doc, false);
                }
                if spec.undoable && !Arc::ptr_eq(&before, &self.doc) {
                    let label = self.undo_name.take().unwrap_or(spec.label);
                    self.push_history(label, before, gens);
                }
                if journal_on_success && spec.journal {
                    self.journal_append(id, params);
                }
                Ok(v)
            }
            Err(e) => {
                // Commands must not leave half-applied edits behind.
                self.same_sound = None;
                self.state_gens = gens;
                if !Arc::ptr_eq(&before, &self.doc) {
                    let marked = io::still_write_again(Arc::clone(&before), &self.doc);
                    // Audio that has to be written again is a change only a save settles.
                    self.dirty = dirty || !Arc::ptr_eq(&before, &marked);
                    self.doc = marked;
                    self.revision = self.revision.wrapping_add(1);
                }
                io::end_rendered(rendered, true);
                Err(e)
            }
        }
    }

    fn execute_view<T>(&mut self, spec: &CommandSpec, params: &Value, run: impl FnOnce(&mut Self, &Value) -> Result<T>) -> Result<T> {
        let zoom = self.doc.edit.zoom;
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(self, params)))
            .unwrap_or_else(|p| Err(EngineError::Internal(spec.id.to_string(), panic_message(&*p))));
        if result.is_err() && self.doc.edit.zoom != zoom {
            Arc::make_mut(&mut self.doc).edit.zoom = zoom;
        }
        result
    }

    /// Execute as part of a continuous gesture (fader drag, knob turn, slider): consecutive calls
    /// with the same `key` collapse into a single undo step.
    pub fn execute_merged(&mut self, id: &str, params: &Value, key: &str) -> Result<Value> {
        let key = self.merge_hold.clone().unwrap_or_else(|| key.to_string());
        let continuing = self.merge_key.as_ref() == Some(&key);
        let before_len = self.undo.len();
        // No tick's push trims the oldest entry itself: a continuing tick's step is dropped again
        // below, and what a first tick's step pushes out is kept for a cancel.
        let limit = self.history_limit;
        if continuing && before_len > 0 {
            self.history_limit = limit.max(before_len.saturating_add(1));
        }
        // A continuing tick keeps the gesture's saved start. A first tick drops any other gesture's,
        // and its step, if it pushes one, records what that step displaced (see `push_undo`); a
        // tick that pushes none leaves nothing to cancel. A call that fails changes nothing (the
        // document stays as it was), so the gesture going on, if any, keeps its key and saved start.
        let (key_was, start_was) = (self.merge_key.clone(), if continuing { None } else { self.merge_start.take() });
        let mut start = if continuing {
            self.merge_start.take()
        } else {
            self.merge_capture = Some(key.clone());
            None
        };
        if id == "view.zoom_toggle_cancel"
            && self.doc.edit.zoom_toggle.is_some()
            && let Some(start) = &mut start
        {
            // Cancel writes through the live Undo snapshots. Rollback must restore their
            // saved heights along with the gesture's other document changes.
            start.undo_before_zoom_cancel.get_or_insert_with(|| self.undo.clone());
        }
        let journaled = self.journaled;
        // The linked movement kept is the gesture's: a call that starts another one begins with none.
        let linked_was = (!continuing).then(|| std::mem::take(&mut self.linked_moves));
        self.merge_continuing = continuing && before_len > 0;
        // The gesture's saved start is out of `self` while the command runs: hand the backup over.
        self.merge_backup = start.as_mut().and_then(|s| s.undo_before_zoom_cancel.take());
        let r = self.execute(id, params);
        if let (Some(s), Some(backup)) = (&mut start, self.merge_backup.take()) {
            s.undo_before_zoom_cancel = Some(backup);
        }
        self.merge_continuing = false;
        self.history_limit = limit;
        // The first tick's step, if it pushed one, took the capture.
        let pushed = !continuing && self.merge_capture.take().is_none();
        if r.is_err() {
            if let Some(moves) = linked_was {
                self.linked_moves = moves;
            }
            self.merge_key = key_was;
            self.merge_start = if continuing { start.filter(|_| self.undo.len() == before_len) } else { start_was };
            return r;
        }
        let start = if continuing {
            if self.undo.len() == before_len + 1 && before_len > 0 {
                // Drop the step just pushed; the earlier one still holds the pre-gesture document and
                // takes in the settings this tick changed.
                if let Some(step) = self.undo.pop()
                    && let Some(first) = self.undo.last_mut()
                {
                    first.after.fold(&mut first.before, &step.before, &step.after);
                }
            }
            // Only while the history is as the gesture left it (a tick that replaced the session
            // cleared it).
            start.filter(|_| self.undo.len() == before_len)
        } else {
            self.merge_start.take()
        };
        self.merge_start = start.map(|mut s| {
            s.ticks.extend(journaled..self.journaled);
            // Older ticks than the journal keeps are gone from it already.
            let over = s.ticks.len().saturating_sub(MAX_JOURNAL_ENTRIES);
            s.ticks.drain(..over);
            s
        });
        let r = r?;
        // A gesture goes on only once it has a step: a first tick that changed nothing leaves the
        // next one a first tick too, so that one's step is its own and not merged into an earlier one.
        self.merge_key = (continuing || pushed).then_some(key);
        self.merge_steps += u64::from(pushed);
        Ok(r)
    }

    /// While `key` is held, every `execute_merged` gesture takes it instead of its own, so they
    /// all join one undo step (an automation pass and whatever is dragged during it).
    pub fn hold_merge(&mut self, key: Option<&str>) {
        if self.merge_hold.as_deref() != key {
            self.merge_hold = key.map(str::to_string);
        }
    }

    /// The number of the open gesture's undo step, if any: no two gestures have the same, also when both
    /// have the held key (see [`Engine::hold_merge`]).
    pub fn merge_step(&self) -> Option<u64> {
        self.merge_key.as_ref().map(|_| self.merge_steps)
    }

    /// The gesture `execute_merged` is continuing, if any.
    pub fn merge_key(&self) -> Option<&str> {
        self.merge_key.as_deref()
    }

    /// The pre-gesture document of the merge the running command continues, if any: only inside
    /// an `execute_merged` call whose own undo step will be dropped. A plain `execute`, or a merged
    /// call that starts a new gesture, does nothing and returns false even while an earlier gesture's
    /// key is set. Otherwise `change` is applied to that document and to the same entry in the
    /// backup a Cancel Zoom Toggle tick in the gesture keeps for a rollback (see `cancel_merge`),
    /// so a rollback restores the change too, and the result is true.
    pub(crate) fn update_merge_snapshot(&mut self, mut change: impl FnMut(&mut Arc<Session>)) -> bool {
        if !self.merge_continuing {
            return false;
        }
        let Some(entry) = self.undo.last_mut() else { return false };
        change(&mut entry.doc);
        // The backup was copied from the history while this entry was its newest one.
        if let Some(backup) = self.merge_backup.as_mut().and_then(|b| b.last_mut()) {
            change(&mut backup.doc);
        }
        true
    }

    /// How far linked controls would have moved past the end of their range in the gesture the running command continues;
    /// nothing in any other command. Give it back with [`Engine::keep_linked_moves`].
    pub(crate) fn linked_moves(&mut self) -> cmd::LinkedMoves {
        if self.merge_continuing { std::mem::take(&mut self.linked_moves) } else { Default::default() }
    }

    /// A drag ended whose undo step stays open (an automation pass keeps it until Stop): the next one starts from where
    /// the linked controls are.
    pub fn end_linked_moves(&mut self) {
        self.linked_moves = Default::default();
    }

    pub(crate) fn keep_linked_moves(&mut self, moves: cmd::LinkedMoves) -> &Session {
        // Only `execute_merged` is part of a gesture (continuing one, or capturing a new one's first step): what a plain
        // command held at an end is not for a later drag to wait for.
        if self.merge_continuing || self.merge_capture.is_some() {
            self.linked_moves = moves;
        }
        self.session()
    }

    /// End a gesture started with `execute_merged`.
    pub fn end_merge(&mut self) {
        self.merge_key = None;
        self.merge_start = None;
    }

    /// Cancel the gesture `key`: the document goes back to how it was before the gesture, as Undo
    /// does (the view, the Edit mode, the locators, live input states and the files of held takes stay as they are now,
    /// see [`io::LockedTakes::keep_files`]), and the history
    /// as it was, the gesture's step gone and what it displaced (the Redo list, entries past the
    /// history limit) back. False, changing nothing, when `key` is not the gesture going on, it
    /// pushed no step, or it is joined into a held step (see `hold_merge`); the caller then puts the
    /// value back itself.
    pub fn cancel_merge(&mut self, key: &str) -> bool {
        let ours = self.merge_hold.is_none() && self.merge_key.as_deref() == Some(key);
        if !ours || !self.merge_start.as_ref().is_some_and(|m| m.key == key && m.at + 1 == self.undo.len()) {
            return false;
        }
        let Some(start) = self.merge_start.take() else { return false };
        if let Some(undo) = start.undo_before_zoom_cancel {
            self.undo = undo;
        }
        let Some(h) = self.undo.pop() else { return false };
        let cur = std::mem::replace(&mut self.doc, h.doc);
        self.state_gens = h.gens;
        let noted = std::mem::replace(&mut self.takes, h.takes);
        self.zoom_fit.forget_gone(&cur, &self.doc);
        self.keep_edit_mode(&cur);
        self.keep_view(&cur);
        self.keep_runtime_track_states(&cur);
        // As Undo: a held take's file stays (a pass that only held takes makes no step of its own, so the gesture's
        // step can come before it), and so does the note that it is a recording, so closing without saving still
        // warns. No gesture command adds or deletes the playlists a take is held on, so the takes' places stay as
        // they are; `follow_history` would note an Undo that a later Redo would wrongly take back.
        self.locked_takes.keep_files(&cur, &mut self.doc);
        let held = self.locked_takes.sources();
        let gone: Vec<RecordedTake> = noted
            .iter()
            .filter(|t| t.source.is_some_and(|id| held.contains(&id)) && !self.takes.iter().any(|k| k.number == t.number))
            .copied()
            .collect();
        if !gone.is_empty() {
            Arc::make_mut(&mut self.takes).extend(gone);
        }
        self.keep_locators(&cur);
        // As Undo: an insert the gesture changed is taken back.
        self.follow_auditions(&cur, false);
        self.retake_changed_inserts(&cur);
        let mut undo = start.evicted;
        undo.append(&mut self.undo);
        self.undo = undo;
        self.redo = start.redo;
        // A replay of the journal ends where the cancel left the value: the gesture's own ticks go,
        // newest first so the places of the older ones stay put.
        for seq in start.ticks.iter().rev() {
            let Some(i) = self.journal_seqs.iter().rposition(|s| *s == Some(*seq)) else { continue };
            self.journal.remove(i);
            self.journal_seqs.remove(i);
            #[cfg(not(target_arch = "wasm32"))]
            for (_, position) in &mut self.deferred_journal {
                if *position > i {
                    *position -= 1;
                }
            }
        }
        self.merge_key = None;
        self.revision = self.revision.wrapping_add(1);
        self.dirty = true;
        true
    }

    /// Bumps for `track`'s insert `slot` when Undo or Redo moves through history and changes that
    /// insert, a gesture is cancelled and changes it (see [`Engine::cancel_merge`]), a session is
    /// opened, or a command other than
    /// `mix.insert_param`, `mix.insert_params`, `mix.insert_bypass` or `mix.insert_active` changes or replaces that insert
    /// (adds, replaces, moves or removes it, even with one set alike). A view can then tell a value
    /// it set was taken back, or that the insert it was working on may not be the same one any more;
    /// other slots' changes leave it alone.
    pub fn inserts_retaken(&self, track: TrackId, slot: usize) -> u64 {
        self.inserts_retaken + self.slots_retaken.get(&(track, slot)).copied().unwrap_or(0)
    }

    /// Marks every insert that differs between `from` (the document before an Undo, Redo or
    /// cancel) and the current one as a new one; the other slots are left alone.
    fn retake_changed_inserts(&mut self, from: &Session) {
        for (t, k) in inserts_changed(from, &self.doc) {
            self.retake_insert(t, k);
        }
    }

    /// Marks `track`'s insert `slot` as a new one (see [`Engine::inserts_retaken`]).
    pub(crate) fn retake_insert(&mut self, track: TrackId, slot: usize) {
        *self.slots_retaken.entry((track, slot)).or_default() += 1;
    }

    /// The parameters `mix.insert_param` and `mix.insert_params` set on `track`'s insert `slot`
    /// after edit number `after`, each with the value it took, oldest first, and the newest edit's
    /// number to pass next time. The list is `None` when some of those edits were already dropped
    /// (the last [`MAX_INSERT_EDITS`] are kept). The insert as it stands can't show a value it only
    /// passed through: a band freed and filled again between two frames looks unchanged.
    pub fn insert_edits_since(&self, track: TrackId, slot: usize, after: u64) -> (u64, Option<Vec<(&str, f32)>>) {
        if self.insert_edits_dropped > after {
            return (self.insert_edit_seq, None);
        }
        let list =
            self.insert_edits.iter().filter(|x| x.seq > after && x.track == track && x.slot == slot).map(|x| (x.param.as_str(), x.value)).collect();
        (self.insert_edit_seq, Some(list))
    }

    /// Notes that the command running now set `param` of `track`'s insert `slot` to `value`, a
    /// change; logged if the command succeeds (see [`Engine::insert_edits_since`]).
    pub(crate) fn stage_insert_edit(&mut self, track: TrackId, slot: usize, param: String, value: f32) {
        self.staged_insert_edits.push(InsertEdit { seq: 0, track, slot, param, value });
    }

    /// Moves the edits the command that just succeeded staged into the log, oldest dropped first.
    fn log_insert_edits(&mut self) {
        for mut edit in std::mem::take(&mut self.staged_insert_edits) {
            if self.insert_edits.len() >= MAX_INSERT_EDITS
                && let Some(old) = self.insert_edits.pop_front()
            {
                self.insert_edits_dropped = old.seq;
            }
            self.insert_edit_seq += 1;
            edit.seq = self.insert_edit_seq;
            self.insert_edits.push_back(edit);
        }
    }

    /// Reserve a position in the engine's command stream. A session replacement keeps that stream,
    /// so a successful export from the outgoing document belongs before its replacement command.
    #[cfg(not(target_arch = "wasm32"))]
    fn journal_reserve(&mut self, params: &Value) -> DeferredJournalEntry {
        self.deferred_journal.retain(|(token, _)| token.strong_count() > 0);
        let token = Arc::new(());
        self.deferred_journal.push((Arc::downgrade(&token), self.journal.len()));
        DeferredJournalEntry { token, params: journal_params(params) }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn journal_finish(&mut self, id: &str, entry: DeferredJournalEntry) {
        let token = Arc::downgrade(&entry.token);
        let Some(reservation) = self.deferred_journal.iter().position(|(held, _)| held.ptr_eq(&token)) else { return };
        let (_, position) = self.deferred_journal.remove(reservation);
        if position > self.journal.len() || (position == 0 && self.journal.len() >= MAX_JOURNAL_ENTRIES) {
            return;
        }
        self.journal.insert(position, (id.into(), entry.params));
        self.journal_seqs.insert(position, None);
        // Later reservations follow this entry even if they originally shared its position.
        for (_, pos) in &mut self.deferred_journal[reservation..] {
            *pos += 1;
        }
        self.journal_trim();
    }

    /// Append a journaled command, clamping its params to [`MAX_JOURNAL_ENTRY_BYTES`] and the
    /// buffer to [`MAX_JOURNAL_ENTRIES`] entries (oldest are dropped).
    fn journal_append(&mut self, id: &str, params: &Value) {
        let clamped = (id.to_string(), journal_params(params));
        self.journal.push_back(clamped);
        self.journal_seqs.push_back(Some(self.journaled));
        self.journaled = self.journaled.wrapping_add(1);
        self.journal_trim();
    }

    fn journal_trim(&mut self) {
        let excess = self.journal.len().saturating_sub(MAX_JOURNAL_ENTRIES);
        drop(self.journal.drain(..excess));
        drop(self.journal_seqs.drain(..excess));
        #[cfg(not(target_arch = "wasm32"))]
        self.deferred_journal.retain_mut(|(token, position)| {
            if let Some(remaining) = position.checked_sub(excess) {
                *position = remaining;
                token.strong_count() > 0
            } else {
                false
            }
        });
    }

    /// Convenience: execute with `{}` params.
    pub fn run(&mut self, id: &str) -> Result<Value> {
        self.execute(id, &json!({}))
    }

    pub fn message(&mut self, m: impl Into<String>) {
        let m = m.into();
        log::info!("{m}");
        self.messages.push(m);
        self.messages_total += 1;
        if self.messages.len() > 100 {
            self.messages.remove(0);
        }
    }

    /// The plugin marks in force, as last read from the settings folder plus this run's unsaved
    /// changes. Nothing is read from disk: `plugins.list` and the mark commands do that.
    pub fn plugin_marks(&self) -> plugin_catalog::SavedMarks {
        self.plugin_marks.current()
    }

    /// A count that grows by one per message queued, for [`Engine::messages_since`].
    pub fn messages_total(&self) -> u64 {
        self.messages_total
    }

    /// The messages queued since `messages_total` read `total`, of those still kept.
    pub fn messages_since(&self, total: u64) -> &[String] {
        let new = usize::try_from(self.messages_total.saturating_sub(total)).unwrap_or(usize::MAX);
        &self.messages[self.messages.len().saturating_sub(new)..]
    }

    /// Tracks targeted by an edit: the selected tracks, or all tracks with playlists if none.
    pub fn target_tracks(&self) -> Vec<TrackId> {
        let s = self.session();
        if s.edit.selected_tracks.is_empty() {
            Vec::new()
        } else {
            s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id)).map(|t| t.id).collect()
        }
    }

    /// Clips targeted by an edit: the selected clips, or the ones the edit selection touches on the selected tracks if none.
    pub fn target_clips(&self) -> Vec<ClipId> {
        let s = self.session();
        if !s.edit.selected_clips.is_empty() {
            return s.edit.selected_clips.clone();
        }
        let r = s.edit.selection;
        s.tracks
            .iter()
            .filter(|t| s.edit.selected_tracks.contains(&t.id))
            .flat_map(|t| {
                t.clips().iter().filter(move |c| if r.is_empty() { c.range().contains(r.start) } else { c.range().overlaps(&r) }).map(|c| c.id)
            })
            .collect()
    }
}

/// How many in-place parameter edits [`Engine::insert_edits_since`] keeps.
pub const MAX_INSERT_EDITS: usize = 1024;

/// One parameter value an in-place command set (see [`Engine::insert_edits_since`]).
#[derive(Clone, Debug)]
struct InsertEdit {
    seq: u64,
    track: TrackId,
    slot: usize,
    param: String,
    value: f32,
}

/// The track and slot of every insert that differs between `a` and `b`, a track's removal
/// included; a track added with empty slots changes none.
fn inserts_changed(a: &Session, b: &Session) -> Vec<(TrackId, usize)> {
    fn slots(s: &Session, t: TrackId) -> &[Option<soundcraft_model::Insert>] {
        s.track(t).map_or(&[], |t| &t.mixer.inserts[..])
    }
    let ids = a.tracks.iter().chain(&b.tracks).map(|t| t.id);
    let mut out: Vec<(TrackId, usize)> = Vec::new();
    for t in ids {
        let (x, y) = (slots(a, t), slots(b, t));
        for k in 0..x.len().max(y.len()) {
            let (p, q) = (x.get(k).and_then(Option::as_ref), y.get(k).and_then(Option::as_ref));
            if p != q && !out.contains(&(t, k)) {
                out.push((t, k));
            }
        }
    }
    out
}

fn install_panic_hook() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            log::error!("panic: {info}\n{}", std::backtrace::Backtrace::force_capture());
            prev(info);
        }));
    });
}

fn panic_message(p: &(dyn std::any::Any + Send)) -> String {
    p.downcast_ref::<&str>().map(ToString::to_string).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_else(|| "panic".into())
}

/// The params to keep in the journal for a command: the value itself when it serializes within
/// [`MAX_JOURNAL_ENTRY_BYTES`], or a truncation marker when it is too large or unparseable.
///
/// Serializes into a [`std::io::Write`] sink that fails as soon as the cap is exceeded, so an
/// oversized `params` (a multi-MiB line from MCP or the control channel) is never fully
/// serialized, cloned, or allocated just to be discarded.
fn journal_params(params: &Value) -> Value {
    // Write through a bounded sink: serialization stops (WriteZero) the moment the cap is passed,
    // so an oversized value costs at most ~1× the cap, not its full serialized size.
    struct Bounded(Vec<u8>);
    impl std::io::Write for Bounded {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let room = MAX_JOURNAL_ENTRY_BYTES.saturating_sub(self.0.len());
            if room == 0 {
                return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "journal entry cap"));
            }
            let take = buf.len().min(room);
            self.0.extend_from_slice(&buf[..take]);
            if take < buf.len() {
                return Err(std::io::Error::new(std::io::ErrorKind::WriteZero, "journal entry cap"));
            }
            Ok(take)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut sink = Bounded(Vec::new());
    // Fails with WriteZero as soon as the cap is exceeded, so the allocation stays bounded even
    // for a multi-MiB params.
    let ok = serde_json::to_writer(&mut sink, params).is_ok();
    if !ok {
        return json!({"__truncated__": true});
    }
    params.clone()
}

#[cfg(test)]
mod journal_tests {
    use super::*;

    #[test]
    fn journal_is_bounded_to_max_entries() {
        let mut e = Engine::default();
        // Calling the private append helper directly exercises the ring buffer without the cost
        // of cloning the whole document on 10,000+ `track.new` calls.
        for i in 0..MAX_JOURNAL_ENTRIES + 500 {
            let n = format!("t{i}");
            e.journal_append("track.new", &json!({"name": n}));
        }
        assert_eq!(e.journal.len(), MAX_JOURNAL_ENTRIES);
        // The oldest entries were dropped, the newest kept: the first remaining is the 501st pushed,
        // and the newest still there.
        let first = e.journal.front().map(|(_, p)| p["name"].as_str().unwrap_or_default());
        assert_eq!(first, Some("t500"));
        let last = e.journal.back().map(|(_, p)| p["name"].as_str().unwrap_or_default());
        let last_name = format!("t{}", MAX_JOURNAL_ENTRIES + 499);
        assert_eq!(last, Some(last_name.as_str()));
        assert_eq!(e.journal.back().map(|(id, _)| id.as_str()), Some("track.new"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_journal_entries_follow_invocation_order_across_session_replacement() {
        for completions in [[2, 1, 0], [0, 2, 1]] {
            let mut e = Engine::default();
            let first = e.journal_reserve(&json!({"dir": "first"}));
            let second = e.journal_reserve(&json!({"dir": "second"}));
            let canceled = e.journal_reserve(&json!({"dir": "canceled"}));
            assert!(e.journal.is_empty());
            e.execute("session.new", &json!({"name": "Replacement"})).unwrap();
            let third = e.journal_reserve(&json!({"dir": "third"}));
            drop(canceled);

            let mut jobs = [Some(first), Some(second), Some(third)];
            for at in completions {
                e.journal_finish(io::ClipExport::COMMAND, jobs[at].take().unwrap());
            }
            let order: Vec<_> = e.journal.iter().map(|(id, args)| args["dir"].as_str().unwrap_or(id.as_str())).collect();
            assert_eq!(order, ["first", "second", "session.new", "third"]);
            assert_eq!(e.session().name, "Replacement");
            assert!(e.deferred_journal.is_empty());
            assert_eq!(e.journal.len(), e.journal_seqs.len());
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_journal_entries_cannot_displace_newer_entries_or_join_another_engine() {
        let mut e = Engine::default();
        let expired = e.journal_reserve(&json!({"dir": "expired"}));
        for _ in 0..MAX_JOURNAL_ENTRIES {
            e.journal_append("track.new", &json!({}));
        }
        let kept = e.journal_reserve(&json!({"dir": "kept"}));
        e.journal_append("track.rename", &json!({}));
        e.journal_finish(io::ClipExport::COMMAND, expired);
        e.journal_finish(io::ClipExport::COMMAND, kept);
        assert_eq!(e.journal.len(), MAX_JOURNAL_ENTRIES);
        assert_eq!(e.journal.len(), e.journal_seqs.len());
        let exports: Vec<_> = e.journal.iter().filter(|(id, _)| id == io::ClipExport::COMMAND).collect();
        assert_eq!(exports.len(), 1);
        assert_eq!(exports[0].1["dir"], "kept");
        assert_eq!(e.journal.back().map(|(id, _)| id.as_str()), Some("track.rename"));

        let foreign = e.journal_reserve(&json!({"dir": "foreign"}));
        let mut other = Engine::default();
        other.journal_finish(io::ClipExport::COMMAND, foreign);
        assert!(other.journal.is_empty());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn deferred_journal_entries_survive_cancelled_drag_in_order() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        let before = e.journal_reserve(&json!({"dir": "before-drag"}));
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
        let between = e.journal_reserve(&json!({"dir": "mid-drag"}));
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        let after = e.journal_reserve(&json!({"dir": "after-drag"}));

        // Finish both exports while the drag is still active, then cancel the drag.
        e.journal_finish(io::ClipExport::COMMAND, between);
        e.journal_finish(io::ClipExport::COMMAND, before);
        assert!(e.cancel_merge("fader"));
        assert_eq!(e.session().track(t).unwrap().mixer.volume_db, 0.0);

        // A third reservation made before cancelling must still land after both earlier exports.
        e.journal_finish(io::ClipExport::COMMAND, after);
        let order: Vec<_> = e.journal.iter().map(|(id, args)| args["dir"].as_str().unwrap_or(id.as_str())).collect();
        assert_eq!(order, ["before-drag", "mid-drag", "after-drag"]);
        assert_eq!(e.journal.len(), e.journal_seqs.len());
    }

    #[test]
    fn oversized_params_are_truncated_in_the_journal() {
        let big = "x".repeat(MAX_JOURNAL_ENTRY_BYTES * 4);
        assert_eq!(journal_params(&json!({"name": big})), json!({"__truncated__": true}));
    }

    #[test]
    fn small_params_are_kept_whole() {
        let p = json!({"track": "Kick", "db": -6.0});
        assert_eq!(journal_params(&p), p);
    }

    #[test]
    fn cap_boundary_is_exact() {
        // A value just under the cap is kept whole; one just over is truncated. "Just" means the
        // bounded writer made at most ~two allocations of cap size, not a full multi-MiB buffer.
        // `{"n":"…"}` adds 9 bytes around the string.
        let small_str = MAX_JOURNAL_ENTRY_BYTES - 64;
        let small = json!({"n": "x".repeat(small_str)});
        assert_eq!(journal_params(&small), small);
        let big = json!({"n": "x".repeat(MAX_JOURNAL_ENTRY_BYTES)});
        assert_eq!(journal_params(&big), json!({"__truncated__": true}));
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;

    #[test]
    fn merged_gesture_is_one_undo_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        for db in [-1.0, -2.0, -3.0, -4.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
        }
        e.end_merge();
        assert_eq!(e.undo_history().len(), 1);
        e.undo();
        assert_eq!(e.session().track(t).unwrap().mixer.volume_db, 0.0);
    }

    fn volume(e: &Engine, t: TrackId) -> f32 {
        e.session().track(t).unwrap().mixer.volume_db
    }

    /// Cancelling a gesture puts the document and the history back as they were before it: no
    /// undo step is left, Redo still holds what it held, and a zoom made during the gesture stays.
    #[test]
    fn a_cancelled_gesture_puts_the_history_back_and_keeps_the_zoom() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -5.0})).unwrap();
        assert!(e.undo());
        let (undo, redo) = (e.undo_history(), e.redo_label().map(str::to_string));
        assert!(redo.is_some());
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        let zoom = e.session().edit.zoom.samples_per_px;
        e.execute("view.zoom_in", &json!({})).unwrap();
        let zoomed = e.session().edit.zoom.samples_per_px;
        assert_ne!(zoomed, zoom, "Zoom In did not zoom");
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        assert!(e.cancel_merge("fader"), "the gesture was not cancelled");
        assert_eq!(volume(&e, t), -1.0, "the volume did not come back");
        assert_eq!((e.undo_history(), e.redo_label().map(str::to_string)), (undo, redo), "the history is not as it was");
        assert_eq!(e.session().edit.zoom.samples_per_px, zoomed, "the cancel undid the zoom");
        assert!(e.merge_key().is_none());
        assert!(!e.cancel_merge("fader"), "a second cancel found a gesture");
    }

    /// At the history limit, a gesture's step pushes out the oldest entry; cancelling the gesture
    /// brings that entry back.
    #[test]
    fn a_cancelled_gesture_at_the_history_limit_keeps_the_oldest_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.set_history_limit(3);
        e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
        e.execute("mix.pan", &json!({"track": t.0, "pan": 0.5})).unwrap();
        e.execute("mix.mute", &json!({"track": t.0})).unwrap();
        let undo = e.undo_history();
        assert_eq!(undo.len(), 3);
        for db in [-2.0, -3.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
        }
        assert!(e.cancel_merge("fader"));
        assert_eq!(e.undo_history(), undo, "the oldest step was lost");
        while e.undo() {}
        assert_eq!(volume(&e, t), 0.0, "Undo no longer reaches the first step");
    }

    /// A gesture that ended, or one joined into a held step, is not cancelled: its step stays.
    #[test]
    fn an_ended_or_held_gesture_is_not_cancelled() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        e.end_merge();
        assert!(!e.cancel_merge("fader"), "an ended gesture was cancelled");
        assert_eq!(e.undo_history().len(), 1);
        e.hold_merge(Some("pass"));
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        assert!(!e.cancel_merge("pass"), "a held step was cancelled");
        assert_eq!(e.undo_history().len(), 2);
        assert_eq!(volume(&e, t), -3.0);
    }

    /// A tick that clears the history (a new session) does not bring back the Redo list it
    /// cleared, so Redo cannot swap in a document of the old session.
    #[test]
    fn a_tick_that_clears_the_history_brings_back_no_redo() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
        assert!(e.undo());
        assert!(e.can_redo());
        e.execute_merged("session.new", &json!({"replace": true}), "new").unwrap();
        assert!(!e.can_redo(), "Redo holds a document of the old session");
        assert!(!e.cancel_merge("new"));
    }

    /// A gesture whose tick pushed no step has nothing to cancel, and does not take on the step of
    /// the gesture before it.
    #[test]
    fn a_gesture_that_pushed_no_step_cancels_nothing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        // Stop leaves the document as it is, so this gesture pushes no step.
        e.execute_merged("transport.stop", &json!({}), "other").unwrap();
        assert!(e.merge_key().is_none(), "a gesture that changed nothing went on");
        assert!(!e.cancel_merge("other"), "a gesture that changed nothing was cancelled");
        assert_eq!((volume(&e, t), e.undo_history().len()), (-2.0, 1), "the earlier gesture was undone");
    }

    /// A gesture whose first tick changed nothing has no step yet: its next tick that changes
    /// something pushes a step of its own, which a cancel takes back alone, not one merged into an
    /// earlier step.
    #[test]
    fn a_gesture_after_a_tick_that_changed_nothing_gets_its_own_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        e.end_merge();
        let pan = |e: &Engine| e.session().track(t).unwrap().mixer.pan.clone();
        let centre = pan(&e);
        e.execute_merged("transport.stop", &json!({}), "gesture").unwrap();
        e.execute_merged("mix.pan", &json!({"track": t.0, "pan": 0.5}), "gesture").unwrap();
        assert_eq!(e.undo_history().len(), 2, "the pan joined the earlier volume step");
        assert!(e.cancel_merge("gesture"), "the pan's step could not be cancelled");
        assert_eq!((volume(&e, t), pan(&e), e.undo_history().len()), (-2.0, centre, 1));
    }

    /// A merged call that fails, under another key or its own, leaves the gesture going on as it
    /// was: its next tick still joins its step, and a cancel still takes the whole of it back.
    #[test]
    fn a_failed_merged_call_leaves_the_gesture_as_it_was() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        let journal = e.journal.clone();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        assert!(e.execute_merged("no.such.command", &json!({}), "other").is_err());
        assert!(e.execute_merged("mix.volume", &json!({"track": u64::MAX, "db": -9.0}), "other").is_err());
        assert!(e.execute_merged("mix.volume", &json!({"track": u64::MAX, "db": -9.0}), "fader").is_err());
        assert_eq!(e.merge_key(), Some("fader"));
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 1, "the gesture's next tick has a step of its own");
        assert!(e.cancel_merge("fader"), "the gesture can no longer be cancelled");
        assert_eq!((volume(&e, t), e.undo_history().len()), (0.0, 0));
        assert_eq!(e.journal, journal);
    }

    /// A history limit of 0 keeps no step, so a gesture has nothing to cancel, and runs without
    /// a panic.
    #[test]
    fn a_gesture_with_no_history_kept_cancels_nothing() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.history_limit = 0;
        for db in [-1.0, -2.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
        }
        assert!(!e.cancel_merge("fader"));
        assert_eq!((volume(&e, t), e.undo_history().len()), (-2.0, 0));
    }

    /// A cancel goes back to where the gesture's step began. A change in between (here a pan
    /// from elsewhere) begins a new step, so the cancel stops there; the caller puts the rest back.
    #[test]
    fn a_cancel_goes_back_to_where_the_step_began() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        e.execute("mix.pan", &json!({"track": t.0, "pan": 0.5})).unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        assert!(e.cancel_merge("fader"));
        assert_eq!(volume(&e, t), -2.0);
    }

    /// A cancelled gesture's ticks leave the journal, so a replay of it ends on the value from
    /// before the gesture; what was journaled before the gesture stays.
    #[test]
    fn a_cancelled_gesture_leaves_the_journal() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
        let journal = e.journal.clone();
        for db in [-2.0, -3.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
        }
        assert!(e.journal.len() > journal.len());
        assert!(e.cancel_merge("fader"));
        assert_eq!(e.journal, journal, "the cancelled ticks are still journaled");
    }

    /// Another command between two ticks ends the gesture, also when it sets what is set already: a cancel goes back to
    /// that command, and so does a replay of the journal.
    #[test]
    fn a_command_that_changes_nothing_still_ends_a_gesture() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        e.execute("mix.volume", &json!({"track": t.0, "db": -2.0})).unwrap();
        let journal = e.journal.clone();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        assert!(e.cancel_merge("fader"));
        assert_eq!((volume(&e, t), &e.journal), (-2.0, &journal));
    }

    /// A tick that sets what is set already is no step of its own: not as the first one of a drag, which leaves Redo
    /// alone, nor later, where the drag goes on and its cancel still goes back to the start.
    #[test]
    fn a_tick_that_changes_nothing_is_no_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.volume", &json!({"track": t.0, "db": -1.0})).unwrap();
        e.execute("mix.mute", &json!({"track": t.0})).unwrap();
        assert!(e.undo());
        let steps = e.undo_history();
        let mut tick = |db: f64| {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
            (e.undo_history().len() - steps.len(), e.can_redo())
        };
        assert_eq!([-1.0, -2.0, -2.0, -3.0].map(&mut tick), [(0, true), (1, false), (1, false), (1, false)]);
        assert!(e.cancel_merge("fader"));
        assert_eq!((volume(&e, t), e.undo_history(), e.can_redo()), (-1.0, steps, true));
    }

    /// A gesture whose ticks run different commands leaves none of them in the journal when it
    /// is cancelled.
    #[test]
    fn a_cancelled_gesture_of_several_commands_leaves_the_journal() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.pan", &json!({"track": t.0, "pan": 0.25})).unwrap();
        let journal = e.journal.clone();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "knob").unwrap();
        e.execute_merged("mix.pan", &json!({"track": t.0, "pan": 0.5}), "knob").unwrap();
        assert!(e.cancel_merge("knob"));
        assert_eq!(e.journal, journal, "a cancelled tick is still journaled, or an earlier entry went");
    }

    #[test]
    fn a_held_merge_joins_other_gestures_into_its_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.hold_merge(Some("pass"));
        for db in [-1.0, -2.0, -3.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
            e.execute_merged("mix.pan", &json!({"track": t.0, "pan": db / 4.0}), "pan").unwrap();
        }
        assert_eq!(e.undo_history().len(), 1);
        e.hold_merge(None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -6.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 2);
    }

    /// A take placed while a fader is ridden (a punch-out with playback going on) is its own step:
    /// undoing what was ridden after it must not remove the take.
    #[test]
    fn a_step_recorded_during_a_held_merge_is_undone_on_its_own() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        let volume = |e: &Engine| e.session().track(t).unwrap().mixer.volume_db;
        e.hold_merge(Some("pass"));
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
        let before = e.session_arc();
        e.session_mut().name = "with a take".into();
        e.push_undo("Record", before);
        for db in [-2.0, -3.0] {
            e.execute_merged("mix.volume", &json!({"track": t.0, "db": db}), "fader").unwrap();
        }
        e.undo();
        assert_eq!((e.session().name.as_str(), volume(&e)), ("with a take", -1.0), "only the ride after the take is undone");
        e.undo();
        assert_ne!(e.session().name, "with a take");
        assert_eq!(volume(&e), -1.0, "the ride before the take is still there");
        e.undo();
        assert_eq!(volume(&e), 0.0);
    }

    /// Undo inside a gesture hands the newest step back to history: the next tick starts a step.
    #[test]
    fn undo_mid_gesture_does_not_fold_the_next_tick_into_an_older_step() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("mix.mute", &json!({"track": t.0})).unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
        e.undo();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 2);
        e.undo();
        assert!(e.session().track(t).unwrap().mixer.mute, "the mute is still its own step");
    }

    /// Undo of a gesture takes back the settings its ticks changed, not ones set between ticks.
    #[test]
    fn undoing_a_gesture_moves_only_the_settings_its_ticks_changed() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.hold_merge(Some("pass"));
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
        e.execute_merged("options.loop_playback", &json!({"value": true}), "loop").unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        e.execute_merged("track.create_click", &json!({}), "click").unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        e.hold_merge(None);
        assert_eq!(e.undo_history().len(), 1);
        e.undo();
        let s = e.session();
        assert_eq!(s.track(t).unwrap().mixer.volume_db, 0.0);
        assert!(s.edit.loop_playback, "set between ticks: stays");
        assert!(!s.edit.click, "changed by a tick: goes back");
    }

    #[test]
    fn undoing_a_held_pass_restores_click_as_set_before_track_creation() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute("options.click", &json!({"value": true})).unwrap();
        e.hold_merge(Some("pass"));
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        e.execute_merged("options.click", &json!({"value": false}), "manual").unwrap();
        assert!(!e.session().edit.click);
        e.execute_merged("track.create_click", &json!({}), "click").unwrap();
        e.hold_merge(None);
        let tracks = e.session().tracks.len();
        assert!(e.session().edit.click);

        assert!(e.undo());
        assert!(e.session().tracks.len() < tracks);
        assert!(!e.session().edit.click, "Undo must respect Click off set during the pass");
        assert_eq!(e.session().track(t).unwrap().mixer.volume_db, 0.0);
        assert!(e.redo());
        assert_eq!(e.session().tracks.len(), tracks);
        assert!(e.session().edit.click);
    }

    #[test]
    fn only_a_change_to_the_document_ends_a_gesture() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
        e.execute("transport.stop", &json!({})).unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 1);
        e.execute("mix.mute", &json!({"track": t.0})).unwrap();
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -3.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 3);
    }

    /// A command that is refused in the middle of a drag, an agent's for one, changes nothing: the
    /// drag stays one step, and a cancel still takes the whole of it back.
    #[test]
    fn a_refused_command_does_not_end_a_gesture() {
        let mut e = Engine::default();
        let t = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -1.0}), "fader").unwrap();
        // Refused after it has edited: the first row's track is made before the second row is read.
        assert!(e.execute("track.new", &json!({"rows": [{"kind": "audio"}, {"kind": "no such kind"}]})).is_err());
        e.execute_merged("mix.volume", &json!({"track": t.0, "db": -2.0}), "fader").unwrap();
        assert_eq!(e.undo_history().len(), 1, "the drag has become two steps");
        assert!(e.cancel_merge("fader"), "the drag can no longer be cancelled");
        assert_eq!(volume(&e, t), 0.0);
    }
}

#[cfg(test)]
mod dirty_tests {
    use super::*;

    /// Lowering the cap immediately removes the oldest retained Undo steps.
    #[test]
    fn reducing_the_history_limit_drops_the_oldest_steps_immediately() {
        let mut e = Engine::default();
        for _ in 0..4 {
            e.execute("track.new", &json!({})).unwrap();
        }
        assert_eq!(e.undo_history().len(), 4);
        e.set_history_limit(2);
        assert_eq!(e.undo_history().len(), 2);
        assert!(e.undo());
        assert!(e.undo());
        assert!(!e.undo());
    }

    /// A shared history cap retains the closest redo steps without letting either direction exceed it.
    #[test]
    fn lowering_history_limit_bounds_undo_and_redo_together() {
        for (requested, past, future) in [(0, 1, 0), (1, 1, 0), (2, 2, 0), (3, 2, 1), (4, 2, 2), (5, 2, 3), (usize::MAX, 2, 3)] {
            let mut e = Engine::default();
            for _ in 0..5 {
                e.execute("track.new", &json!({})).unwrap();
            }
            for _ in 0..3 {
                assert!(e.undo());
            }
            e.mark_clean();
            e.set_history_limit(requested);
            let limit = requested.max(1);
            assert_eq!(e.history_limit, limit);
            assert_eq!((e.undo.len(), e.redo.len()), (past, future), "requested {requested}");
            assert!(!e.is_dirty(), "history capacity is not a document edit");
            assert_eq!(e.session().tracks.len(), 2);
            for step in 1..=future {
                assert!(e.redo());
                assert_eq!(e.session().tracks.len(), 2 + step, "keep the nearest redo entries");
                assert!(e.undo.len() + e.redo.len() <= limit);
            }
            assert!(!e.redo());
            for step in 1..=past + future {
                assert!(e.undo());
                assert_eq!(e.session().tracks.len(), 2 + future - step, "keep the nearest undo entries");
                assert!(e.undo.len() + e.redo.len() <= limit);
            }
            assert!(!e.undo());
            for _ in 0..past + future {
                assert!(e.redo());
                assert!(e.undo.len() + e.redo.len() <= limit);
            }
            assert!(!e.redo());
        }
    }

    /// A command that finds nothing to do, or sets what is set already, is no step: Undo would undo nothing, and
    /// what Redo could bring back would be gone.
    #[test]
    fn a_command_that_changes_nothing_leaves_undo_and_redo_alone() {
        let mut e = crate::demo::demo_engine();
        e.execute("edit.select", &json!({"tracks": ["Kick"], "start": 0, "end": 48_000})).unwrap();
        e.execute("mix.volume", &json!({"track": "Kick", "db": -3.0})).unwrap();
        e.execute("mix.mute", &json!({"track": "Kick"})).unwrap();
        assert!(e.undo());
        let steps = e.undo_history();
        for (id, params) in [
            ("clip.ungroup_all", json!({})),
            ("edit.clear_clip_gain", json!({})),
            ("edit.clear_all_automation", json!({})),
            ("event.remove_duplicate_notes", json!({})),
            ("mix.clear_mutes", json!({})),
            ("mix.volume", json!({"track": "Kick", "db": -3.0})),
            ("track.remove_from_folder", json!({})),
        ] {
            let before = e.session_arc();
            e.execute(id, &params).unwrap();
            assert_eq!(e.session_arc(), before, "{id} changed the session");
            assert_eq!(e.undo_history(), steps, "{id} left a step");
            assert!(e.can_redo(), "{id} dropped Redo");
        }
    }

    #[test]
    fn selecting_locating_and_zooming_leave_the_session_clean() {
        let mut e = crate::demo::demo_engine();
        for (id, p) in [
            ("edit.select", json!({"tracks": ["Kick"], "start": 0, "end": 48_000})),
            ("edit.select_none", json!({})),
            ("transport.locate", json!({"at": 96_000})),
            ("view.zoom_in", json!({})),
            ("view.scroll", json!({"to": 48_000})),
        ] {
            e.execute(id, &p).unwrap();
            assert!(!e.is_dirty(), "{id}");
        }
        e.execute("mix.mute", &json!({"track": "Kick"})).unwrap();
        assert!(e.is_dirty());
        e.undo();
        assert!(!e.is_dirty());
    }

    /// Unchanged runtime flags do not detach a shared document snapshot.
    #[test]
    fn matching_live_states_keep_the_document_shared() {
        let mut e = Engine::default();
        let track = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.runtime_session_mut().track_mut(track).unwrap().mixer.record_arm = true;
        let snapshot = e.session_arc();
        e.keep_runtime_track_states(&snapshot);
        assert!(Arc::ptr_eq(&snapshot, &e.session_arc()));
    }

    #[test]
    fn dirty_state_follows_save_undo_and_redo_after_navigation() {
        let mut e = Engine::default();
        let track = e.session_mut().add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
        e.mark_clean();
        e.execute("mix.volume", &json!({"track": track.0, "db": -6.0})).unwrap();
        assert!(e.is_dirty());
        // A repeated check uses the revision cache.
        assert!(e.is_dirty());
        e.mark_clean();
        assert!(!e.is_dirty());
        e.execute("edit.select", &json!({"tracks": [track.0], "start": 100, "end": 200})).unwrap();
        e.execute("transport.locate", &json!({"at": 300})).unwrap();
        e.execute("view.zoom_in", &json!({})).unwrap();
        assert!(!e.is_dirty());
        assert!(e.undo());
        assert!(e.is_dirty(), "undoing away from the saved fader value is dirty");
        assert!(e.redo());
        assert!(!e.is_dirty(), "redoing to the saved fader value is clean despite navigation changes");
        e.execute("mix.volume", &json!({"track": track.0, "db": -12.0})).unwrap();
        assert!(e.is_dirty());
        assert!(e.undo());
        assert!(!e.is_dirty());
        assert!(e.redo());
        assert!(e.is_dirty());
    }
}

#[cfg(test)]
mod panic_tests {
    use super::*;

    #[test]
    fn messages_since_counts_past_the_ones_dropped() {
        let mut e = Engine::default();
        for n in 0..120 {
            e.message(format!("old {n}"));
        }
        let before = e.messages_total();
        for n in 0..150 {
            e.message(format!("new {n}"));
        }
        let since = e.messages_since(before);
        assert!(!since.is_empty() && since.iter().all(|m| m.starts_with("new")), "only messages queued since, as many as are kept");
        assert_eq!(since.last().map(String::as_str), Some("new 149"));
        assert!(e.messages_since(e.messages_total()).is_empty());
    }

    #[test]
    fn a_panicking_command_restores_side_effect_state() {
        let mut e = Engine::default();
        // Non-default values, so clearing them instead of restoring them would fail.
        e.clipboard.length = 42;
        e.messages.push("prior".into());
        e.transport_requests.push(TransportRequest::Stop);
        e.last_selection = Some((soundcraft_time::Range::new(20, 30), Vec::new()));
        let (clipboard, messages, requests, selection) =
            (e.clipboard.clone(), e.messages.clone(), e.transport_requests.clone(), e.last_selection.clone());
        let r = e.execute("test.panic_probe", &json!({"panic": true}));
        assert!(matches!(r, Err(EngineError::Internal(..))));
        assert_eq!(e.clipboard, clipboard);
        assert_eq!(e.messages, messages);
        assert_eq!(e.transport_requests, requests);
        assert_eq!(e.last_selection, selection);
    }
}
