#[cfg(test)]
use super::import::add_source;
use super::import::{Link, MAX_IMPORT_SAMPLES, add_source_audio};
#[cfg(test)]
use super::locked_take::LockedTakes;
use super::locked_take::{TakesOverLocked, place_take_clips};
#[cfg(test)]
use super::session::{save_copy, save_session};
use super::{
    Arc, AudioBuffer, BusId, ChannelFormat, Clip, Engine, EngineError, FileFormat, OsStr, Path, PathBuf, Range, Samples, Session, SourceAudio,
    TrackId, TrackKind, probe_file, read_file,
};
use crate::SrcQuality;
use soundcraft_model::{Bus, Route, SourceId, Track};

/// A recording's plan, made when it starts: each record-enabled track's take file, where the
/// capture starts on the timeline, the loop length they split into when loop recording, and the
/// selected range. The range trims a punch or locates the first loop pass after pre-roll.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Recording {
    pub start: Samples,
    pub pass: Option<Samples>,
    /// Selected punch or loop range, stored as `punch` in autosave plans.
    pub punch: Option<Range>,
    /// Session samples the take's first sample precedes `start` by: the time between the first
    /// captured sample and the moment the sample at `start` was heard, less the record offset (a
    /// positive record offset places the take later). Negative when capture began after that
    /// moment. Older plans have none.
    #[serde(default)]
    pub placement_offset: Samples,
    /// The record offset `placement_offset` includes (it is the measured offset less this). A
    /// take that keeps nothing keeps its files when it would have kept something without it: an
    /// offset set wrong must not cost the recording. Older plans have none.
    #[serde(default)]
    pub record_offset: Samples,
    /// The sample rate the input's take files are written at: the input's, or twice that for takes
    /// recorded at half speed. Those of busses are written at the session's, which this is when no
    /// input is open.
    pub rate: u32,
    pub takes: Vec<Take>,
    /// Loop recording also copies each take but the last to a new playlist of its track
    /// (Preferences › Operation › Create New Playlists when Loop Recording, as it was when
    /// recording started); the last one is on the track's playlist.
    /// Autosave plans written before this field read as off.
    #[serde(default)]
    pub new_playlists: bool,
    /// The files of `takes` Stop placed before the one it couldn't read: recovery places only the
    /// rest. Empty in a plan whose recording is still running.
    #[serde(default)]
    pub placed: Vec<PlacedFile>,
}

/// A take file Stop placed, by the name it was recorded under, and the source it became. The length
/// and time stamp tell that source from another one that got its ID and name after an Undo.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PlacedFile {
    pub path: PathBuf,
    pub source: SourceId,
    #[serde(default)]
    pub frames: u64,
    #[serde(default)]
    pub time_reference: u64,
}

impl Recording {
    /// Whether a take of it is recorded into a Media Folder, rather than the session's own folder.
    pub fn in_media_folder(&self) -> bool {
        self.takes.iter().any(|t| take_file(&t.path).1)
    }
}

impl Recording {
    /// Where the take's first sample belongs on the timeline, after the measured delay.
    pub fn origin(&self) -> Samples {
        self.start.saturating_sub(self.placement_offset)
    }

    /// Keep leading capture from replacing material before the requested start.
    pub fn crop(&self) -> Option<Range> {
        self.punch.or_else(|| (self.placement_offset > 0).then(|| Range::new(self.start, soundcraft_time::MAX_POSITION)))
    }
}

/// One track's take file.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Take {
    pub track: TrackId,
    pub path: PathBuf,
    pub channels: usize,
    /// Session samples this take is placed later by, on top of the plan's placement offset: the
    /// offset set for the hardware input it records from, for an input whose delay differs from
    /// the one the driver reports for every input (a digital input has no converter delay).
    /// Negative places it earlier. Older plans have none.
    #[serde(default)]
    pub input_offset: Samples,
    /// A bus is already on the session clock. The input can change before Stop or recovery.
    #[serde(default)]
    pub bus: bool,
}

/// What a take is recorded from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TakePlan {
    /// The audio input: the input channel that each channel of the take records.
    Input(Vec<usize>),
    /// A bus, as a track of this format hears it.
    Bus(BusId, ChannelFormat),
}

impl TakePlan {
    /// The channels of the take.
    pub fn channels(&self) -> usize {
        match self {
            TakePlan::Input(channels) => channels.len(),
            TakePlan::Bus(_, format) => format.channels().min(soundcraft_mix::MAX_CHANNELS),
        }
    }
}

/// The audio tracks that are to be recorded.
pub(super) fn audio_takes(s: &Session) -> impl Iterator<Item = &Track> {
    s.tracks.iter().filter(|t| t.mixer.record_arm && t.kind == TrackKind::Audio && !t.inactive)
}

/// The bus that `t` has as its input, if its own output or a send of it leads back into that bus: a take of it would hold
/// the track itself.
pub(super) fn recorded_loop<'a>(s: &'a Session, t: &Track) -> Option<&'a Bus> {
    let Route::Bus(input) = &t.mixer.input else { return None };
    soundcraft_mix::feeds_itself(s, t).then(|| s.bus(*input)).flatten()
}

/// What each record-enabled audio track records: the bus that is its input, or the input channels its input route names,
/// "In 3" → 2, whether or not the device's `input_channels` reach that far (only a one-channel input goes to every channel
/// of a track that starts at In 1); with no input, [`NO_INPUT_CHANNEL`](crate::no_input::NO_INPUT_CHANNEL), which records
/// silence. A track that would record its own output is left out ([`refused_takes`]).
pub fn take_inputs(s: &Session, input_channels: usize) -> impl Iterator<Item = (&Track, TakePlan)> {
    audio_takes(s).filter(|t| recorded_loop(s, t).is_none()).map(move |t| {
        let first = super::input_start(t);
        let from = match &t.mixer.input {
            Route::Bus(bus) if s.bus(*bus).is_some() => TakePlan::Bus(*bus, t.format),
            // A bus that is gone is no input either.
            Route::None | Route::Bus(_) => TakePlan::Input(vec![crate::no_input::NO_INPUT_CHANNEL; t.channels()]),
            // A one-channel microphone goes to every channel of the track.
            _ if input_channels == 1 && first == 0 => TakePlan::Input(vec![0; t.channels()]),
            _ => TakePlan::Input((0..t.channels()).map(|k| first.saturating_add(k)).collect()),
        };
        (t, from)
    })
}

/// Why record-enabled audio tracks can't be recorded, one line for each ([`plan_takes`](super::plan_takes) leaves them out).
pub fn refused_takes(s: &Session) -> Vec<String> {
    let line = |t: &Track| {
        let bus = &recorded_loop(s, t)?.name;
        Some(format!("“{}” can't record “{bus}”: its output or a send leads back into that bus", t.name))
    };
    audio_takes(s).filter_map(line).collect()
}

impl Recording {
    /// Whether decoding all armed tracks together would reach the disk streaming threshold. The longest take has
    /// `input_frames` at the input's rate or `session_frames` at the session's, which a bus records at.
    pub fn large_capture(&self, input_frames: u64, session_frames: u64, session_rate: u32) -> bool {
        // Allow for upsampling a device take.
        let input_frames = if self.rate != 0 && self.rate < session_rate {
            input_frames.saturating_mul(u64::from(session_rate)).div_ceil(u64::from(self.rate))
        } else {
            input_frames
        };
        let frames = input_frames.max(session_frames);
        let channels = self.takes.iter().fold(0_u64, |n, t| n.saturating_add(t.channels as u64));
        frames.saturating_mul(channels) >= super::session::stream_min_samples()
    }
}

/// The `part`-th file (2, 3, …) of a take whose first file is `first`: a take recorded into
/// `Vox_01.wav` goes on in `Vox_01-2.wav`, `Vox_01-3.wav` and so on once a file holds
/// [`take_file_samples`]. The name is the first file's stem with `-part` and `.wav`, in its
/// folder (a first file without a stem gives `-2.wav`); `part` is taken as given, the recorder
/// asks for 2 and up.
///
/// A take recorded into a Media Folder ([`take_into`]) goes on as more recordings there.
pub fn take_part(first: &Path, part: usize) -> PathBuf {
    #[cfg(any(unix, windows))]
    if let (Some(wave), Some(folder)) = (capture(first), first.parent()) {
        return wave.part(part).capture_path(folder);
    }
    let mut name = first.file_stem().unwrap_or_default().to_os_string();
    name.push(format!("-{part}.wav"));
    first.with_file_name(name)
}

/// The Media Folder takes are recorded into now; `None`: the session's own folder. An error when
/// that Media Folder can't be written to.
pub fn record_folder(e: &Engine) -> Result<Option<PathBuf>, EngineError> {
    #[cfg(any(unix, windows))]
    if let Some(folder) = e.media_catalog.record_to.as_deref().filter(|_| e.media_catalog.enabled) {
        e.media_catalog.check_destination(folder)?;
        return Ok(Some(folder.to_owned()));
    }
    let _ = e;
    Ok(None)
}

/// `take`, the first file of a take in the session's folder, recorded into Media Folder `folder`
/// instead: a file searches don't see until the take is placed, which gives it its name there.
pub fn take_into(folder: &Path, take: &Path) -> PathBuf {
    #[cfg(any(unix, windows))]
    {
        let stem = take.file_stem().and_then(OsStr::to_str).unwrap_or("Take");
        craft_media_catalog::ManagedWave::new(stem).capture_path(folder)
    }
    #[cfg(not(any(unix, windows)))]
    folder.join(take)
}

/// The header of the take file at `path` while it holds `frames`: 32-bit float, RIFF or RF64 by
/// size, and as long whatever the size. One in a Media Folder holds its recording's identity.
pub fn take_header(path: &Path, rate: u32, channels: u16, frames: u64) -> std::io::Result<Vec<u8>> {
    #[cfg(any(unix, windows))]
    if let Some(wave) = capture(path) {
        return wave.capture_header(rate, channels, frames);
    }
    let _ = path;
    craft_audio::wav_float_header(rate, channels, frames).map_err(std::io::Error::other)
}

/// The recording being made at `path`, when it is one in a Media Folder ([`take_into`]).
#[cfg(any(unix, windows))]
fn capture(path: &Path) -> Option<craft_media_catalog::ManagedWave> {
    craft_media_catalog::ManagedWave::from_capture(path)
}

/// Whether `src` is the take file `done`, which Stop placed. In a Media Folder, by the identity the
/// recording got before it began: `src` plays it under the name it was published under there, or keeps
/// its audio with the session because it couldn't be published ([`recording_identity`]). One in the
/// session's own folder has no identity: `src` must have the name, length and time stamp Stop gave it.
/// Its file isn't asked: it can be away, cut off or gone while the session has the audio.
pub(crate) fn is_take(src: &soundcraft_model::Source, done: &PlacedFile) -> bool {
    let recorded = recording_identity(&done.path);
    if recorded.is_some() {
        return src.media_identity == recorded || src.original_media_identity == recorded;
    }
    src.name == take_name(&done.path) && (src.frames, src.time_reference) == (done.frames, done.time_reference)
}

/// The identity of the recording at `path`, when it is one in a Media Folder. A source that keeps the
/// audio of a take that couldn't be published there holds it as its original's.
fn recording_identity(path: &Path) -> Option<soundcraft_model::MediaIdentity> {
    #[cfg(any(unix, windows))]
    return capture(path).map(|wave| soundcraft_model::MediaIdentity::BroadcastWave(wave.umid()));
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        None
    }
}

/// Every name the take recorded at `path` can have: `path` itself and, for one in a Media Folder,
/// the name it is published under, whether or not either can be seen now.
pub(crate) fn take_names(path: &Path) -> Vec<PathBuf> {
    let mut names = vec![path.to_owned()];
    #[cfg(any(unix, windows))]
    if let (Some(wave), Some(folder)) = (capture(path), path.parent()) {
        names.push(wave.path(folder));
    }
    names
}

/// Whether the take recorded at `path` (at `file` now) was deleted from its Media Folder: it is
/// missing under every name while the folder is connected and holds other files, so no later
/// look will find it. An empty folder may be the mount point of a drive that is away, which a
/// later look can still find it on. A folder that came back after the first look holds the take
/// again, so the take must still be missing under both its names once the folder is seen.
pub(crate) fn deleted_from_connected_folder(path: &Path, file: &Path) -> bool {
    // The folder first, the names after: a drive that comes back between the two looks holds the
    // take again, which the names then show.
    file.parent().is_some_and(super::folder_holds_other_files)
        && take_names(path).iter().map(PathBuf::as_path).chain([file]).all(|f| matches!(f.try_exists(), Ok(false)))
}

/// Where the take recorded at `path` is now, and whether that is a Media Folder, where it has
/// another name once it was placed.
pub(crate) fn take_file(path: &Path) -> (PathBuf, bool) {
    #[cfg(any(unix, windows))]
    if let (Some(wave), Some(folder)) = (capture(path), path.parent()) {
        let placed = wave.path(folder);
        return (if super::file_found(&placed) && !super::file_found(path) { placed } else { path.to_owned() }, true);
    }
    (path.to_owned(), false)
}

/// Give a take recorded into a Media Folder its name there, for the session to play it from
/// there: the link to it and its name in the session. `None` for any other take. A name a session
/// couldn't link to is refused before the take gets it, so the capture keeps its own.
#[cfg(any(unix, windows))]
fn publish_take(path: &Path) -> Result<Option<Link>, EngineError> {
    let (Some(wave), Some(folder)) = (capture(path), path.parent()) else { return Ok(None) };
    Link::storable(&wave.path(folder))?;
    injected_publish_refusal()?;
    let published = wave.publish_capture(folder).map_err(|err| EngineError::Io(err.to_string()))?;
    Link::to_wave(&published).map(Some)
}

#[cfg(not(any(unix, windows)))]
fn publish_take(_: &Path) -> Result<Option<Link>, EngineError> {
    Ok(None)
}

/// Takes that got their names in their Media Folder ahead of being placed ([`publish_takes`]).
#[derive(Default)]
pub struct PublishedTakes {
    /// By the names they were recorded under.
    links: std::collections::HashMap<PathBuf, Result<Option<Link>, EngineError>>,
    /// The files whose headers couldn't be brought up to date before that.
    not_covered: Vec<Unread>,
}

/// Gives `takes`, recorded as `plan` says into a session at `session_rate`, their names in their
/// Media Folder, which reads each of those files whole for its digest: slow for a long take, so an
/// app does it off its UI thread and hands the result to [`finish_recording_published`]. Other
/// takes are left as they are.
pub fn publish_takes(plan: &Recording, takes: &[(TrackId, PathBuf)], session_rate: u32) -> PublishedTakes {
    // A file's name goes by all it holds: a header left short is brought up to date first.
    // Only Media Folder files have a managed name. Other files must wait for the
    // destination check on the session thread before even their headers can change.
    let managed = takes.iter().filter(|(_, path)| take_file(path).1);
    let not_covered = cover_unfinished(plan, managed.clone(), session_rate);
    PublishedTakes { links: managed.map(|(_, path)| (path.clone(), publish_take(path))).collect(), not_covered }
}

/// How many bytes [`publish_takes`] has to read for `takes`.
pub fn bytes_to_publish(takes: &[(TrackId, PathBuf)]) -> u64 {
    let managed = takes.iter().filter(|(_, path)| take_file(path).1);
    managed.filter_map(|(_, path)| super::file_stamp(path).ok().flatten()).map(|(len, _)| len).sum()
}

/// The most samples (frames × channels) one take file recorded at `rate` holds in a session at
/// `session_rate`, so that each file can be placed and the saved session opened again: no more
/// than an import ([`MAX_IMPORT_SAMPLES`]), and, when the take is converted to the session's rate,
/// no more than a conversion keeps per channel. The recorder goes on in the take's next file
/// ([`take_part`]) before one holds more. A `session_rate` of 0 gives the import limit.
pub fn take_file_samples(rate: u32, session_rate: u32) -> u64 {
    let import = MAX_IMPORT_SAMPLES as u64;
    if rate == session_rate {
        return import;
    }
    let converted = import.min(soundcraft_dsp::offline::MAX_OFFLINE_SAMPLES as u64);
    converted.saturating_mul(u64::from(rate)).checked_div(u64::from(session_rate)).map_or(import, |n| n.min(import))
}

/// What [`place_recording`] and [`finish_recording`] placed: the clips, what went wrong reading or
/// decoding a take file or bringing its header up to date at Stop, and what went wrong writing a
/// loop take's own file (each also goes to the engine's messages). A take whose file couldn't be
/// read ends at that file; a loop take that could not be written is still placed, kept in memory
/// until a save writes it into Audio Files.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct PlacedRecording {
    pub clips: Vec<soundcraft_model::ClipId>,
    pub load_errors: Vec<String>,
    pub write_errors: Vec<String>,
    /// The numbered takes a loop recording placed: the most any one track placed (one per kept
    /// pass, however many files each is kept in).
    pub loop_takes: usize,
    /// The numbered takes a loop recording added to the Clip List, by track: one source per kept
    /// pass, more for a pass kept in several files. Together they hold all the audio each track's
    /// takes keep.
    pub take_sources: Vec<(TrackId, SourceId)>,
    /// The new playlists a loop recording with [`Recording::new_playlists`] adds, each track's in
    /// order, one per take but the last: not added yet after [`finish_recording`], which leaves
    /// them to [`add_loop_playlists`]. Their clips join [`PlacedRecording::clips`] once added.
    pub new_playlists: Vec<(TrackId, Vec<Clip>)>,
    /// The first file of each take that held audio and would have kept some without the record
    /// offset and its input's offset, but kept none with them: the offsets moved it before the
    /// record start, outside the punch range, or past the loop passes. Nothing was placed from it,
    /// and its files stay on disk: an offset may have been set wrong, and Undo can't bring back a
    /// deleted take.
    pub kept_for_offset: Vec<PathBuf>,
}

/// What [`place_take`] placed from one track's take.
#[derive(Debug, Default)]
struct PlacedTake {
    clips: Vec<soundcraft_model::ClipId>,
    /// The take's files nothing was placed from.
    unused: Vec<PathBuf>,
    /// The take's files that couldn't be read, with what went wrong.
    problems: Vec<(PathBuf, String)>,
    write_errors: Vec<String>,
    /// Loop recording: the numbered takes placed.
    loop_takes: usize,
    /// Loop recording: the sources of the numbered takes.
    take_sources: Vec<SourceId>,
    /// Loop recording: the sources of the recorder's files, which the clips are cut from.
    recorder_sources: Vec<SourceId>,
    /// Loop recording with new playlists: the clips of each one, to add as a step of their own.
    playlists: Vec<Vec<Clip>>,
    /// The files placed.
    placed: Vec<PlacedFile>,
}

/// Place recorded take files as `plan` says, as one undo step ("Record"), and then the new
/// playlists of a loop recording, if any, as a second one ([`add_loop_playlists`]). A recording
/// that places no clip (a loop take stopped before the middle of its first pass, or one whose file
/// could not be read) adds no step.
pub fn place_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> PlacedRecording {
    let mut placed = add_recording_in(e, plan, takes, None, Ended::Stopped, PublishedTakes::default()).recording();
    add_loop_playlists(e, &mut placed);
    placed
}

/// How a pass ended, which decides what a partial last loop pass keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// The user stopped it: a partial last pass is kept only past its middle.
    Stopped,
    /// Something else ended it (the device went, the disk failed, the session closed, a crash):
    /// every partial pass is kept, however short.
    CutOff,
}

/// Add the new playlists a loop recording left in `placed` ([`PlacedRecording::new_playlists`]),
/// as an undo step of their own ("New Playlists") after the recording's: the first Undo removes
/// just them, and the track's playlist keeps the last take until the next Undo ("Record"). Each is
/// named after its track, `<track>.NN`, as a new playlist is.
pub fn add_loop_playlists(e: &mut Engine, placed: &mut PlacedRecording) {
    if placed.new_playlists.is_empty() {
        return;
    }
    let before = e.session_arc();
    for (tid, clips) in std::mem::take(&mut placed.new_playlists) {
        let s = e.session_mut();
        let Some(t) = s.track_mut(tid) else { continue };
        let mut playlist = soundcraft_model::Playlist::new(crate::cmd::more_util::new_playlist_name(t));
        placed.clips.extend(clips.iter().map(|c| c.id));
        playlist.clips = clips;
        t.playlists.push(playlist);
    }
    e.push_undo("New Playlists", before);
}

/// A take file that couldn't be read as its take was placed, which ended that take there, or whose
/// header Stop couldn't bring up to date.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Unread {
    pub track: TrackId,
    /// The take was recorded into a Media Folder.
    pub managed: bool,
    /// The take was recorded into the session's own folder, and may be there to read later.
    pub away: bool,
    /// The file, where it was then: one of its [`take_names`].
    pub path: PathBuf,
    /// What went wrong, naming the file.
    pub error: String,
}

/// [`place_recording`] for recovery, also returning the take files that couldn't be read. A crash
/// is no choice to discard a take: every loop pass it reached is placed, as [`finish_recording_cut_off`]
/// does, unless the plan is one a Stop kept (`stopped`, a take Stop couldn't read), which keeps the
/// Stop's rule. A file left out because the pre-roll, a punch or a loop keeps none of it isn't one of them. The files of
/// `takes` in `placed` are already in the session, each with the length its audio has there: they
/// only hold their place in their take, so the files after them go where they were recorded.
pub(crate) fn place_recording_reporting(
    e: &mut Engine,
    plan: &Recording,
    takes: Vec<(TrackId, PathBuf)>,
    placed: &[(PathBuf, Samples)],
    stopped: bool,
) -> (Vec<soundcraft_model::ClipId>, Vec<Unread>) {
    let ended = if stopped { Ended::Stopped } else { Ended::CutOff };
    let resumed = (!plan.placed.is_empty() || !placed.is_empty()).then_some(placed);
    let mut placed = add_recording_in(e, plan, takes, resumed, ended, PublishedTakes::default());
    let unread = std::mem::take(&mut placed.unread);
    let mut placed = placed.recording();
    add_loop_playlists(e, &mut placed);
    (placed.clips, unread)
}

/// [`place_recording`] at the end of a pass, which then deletes the files of each take nothing was
/// placed from: a pass stopped in the pre-roll, before the punch range, leaves no file behind. A
/// take with a placed clip keeps all its files, even those that hold only pre-roll: until the
/// finished session is saved, recovering an interrupted session finds the take from its first
/// file on. A take that keeps nothing only because of the record offset keeps its files
/// ([`PlacedRecording::kept_for_offset`]). A take with a file that couldn't be read, or whose
/// header couldn't be brought up to date (both are reported), is kept, and so is a file a source
/// names, in the session, in a document Undo or Redo can bring back, or in the session as last saved.
/// The new playlists of a loop recording are left in the result, for the caller to add once
/// anything else the pass recorded has joined the "Record" step ([`add_loop_playlists`]).
pub fn finish_recording(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> PlacedRecording {
    finish_recording_keeping(e, plan, takes).0
}

/// [`finish_recording`], also returning the part of `plan` recovery still has to place: the takes
/// that ended at a file Stop couldn't read (its drive went away, say),
/// with the plan's start, loop and punch, and which of their files were placed. `None` when there
/// are none. A take nothing was placed from because the pre-roll, a punch or a loop keeps none of
/// it isn't one of them, nor is one whose file was deleted from its connected Media Folder
/// ([`deleted_from_connected_folder`]) while another file of the recording is still there, or from
/// the session's own folder.
pub fn finish_recording_keeping(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> (PlacedRecording, Option<Recording>) {
    finish_recording_published(e, plan, takes, false, PublishedTakes::default())
}

/// [`finish_recording_keeping`] for a pass that something other than a Stop ended: the audio
/// device went, the disk failed, or the session closed. The rule that a loop take stopped before
/// the middle of its first pass is discarded is for a Stop only; here every pass the take reached
/// is placed, however short, and its files stay. A take cut off in the pre-roll reached none.
pub fn finish_recording_cut_off(e: &mut Engine, plan: &Recording, takes: Vec<(TrackId, PathBuf)>) -> (PlacedRecording, Option<Recording>) {
    finish_recording_published(e, plan, takes, true, PublishedTakes::default())
}

/// [`finish_recording_cut_off`] when `cut_off`, else [`finish_recording_keeping`], for takes
/// [`publish_takes`] was given first: none of those files is read whole here for its digest.
pub fn finish_recording_published(
    e: &mut Engine,
    plan: &Recording,
    takes: Vec<(TrackId, PathBuf)>,
    cut_off: bool,
    published: PublishedTakes,
) -> (PlacedRecording, Option<Recording>) {
    let ended = if cut_off { Ended::CutOff } else { Ended::Stopped };
    let (placed, kept, unused) = place_before_cleanup(e, plan, takes, ended, published);
    for err in delete_takes(e, &unused) {
        log::warn!("recording: couldn't remove the unused take: {err}");
    }
    (placed, kept)
}

/// As for [`finish_recording_keeping`] or [`finish_recording_cut_off`], leaving unused files to the caller.
/// A shared recording folder must keep names occupied until the autosave
/// no longer identifies those files as a recording in progress.
pub fn place_before_cleanup(
    e: &mut Engine,
    plan: &Recording,
    takes: Vec<(TrackId, PathBuf)>,
    ended: Ended,
    mut published: PublishedTakes,
) -> (PlacedRecording, Option<Recording>, Vec<PathBuf>) {
    // Those files have the names they keep, and their headers were brought up to date before that.
    let left = takes.iter().filter(|(_, path)| !published.links.contains_key(path) && !e.take_destinations.drive_away_for_part(path));
    let mut not_covered = std::mem::take(&mut published.not_covered);
    not_covered.extend(cover_unfinished(plan, left, e.session().sample_rate.hz()));
    let mut placed = add_recording_in(e, plan, takes, None, ended, published);
    for take in not_covered {
        // What a pass or the punch keeps of it isn't known: none of its files is unused for certain.
        placed.unused.retain(|(track, _)| *track != take.track);
        // (a file that couldn't be read either is reported already, by the name it had by then)
        let names = take_names(&take.path);
        if !placed.unread.iter().any(|u| names.contains(&u.path)) {
            e.message(take.error.clone());
            placed.unread.push(take);
        }
    }
    let unused = std::mem::take(&mut placed.unused);
    let retry = std::mem::take(&mut placed.retry);
    let files = std::mem::take(&mut placed.placed);
    let placed = placed.recording();
    let kept: Vec<Take> = plan.takes.iter().filter(|t| retry.contains(&t.track)).cloned().collect();
    let kept = (!kept.is_empty()).then(|| Recording { takes: kept, placed: files, ..plan.clone() });
    (placed, kept, unused.into_iter().map(|(_, path)| path).collect())
}

/// Deletes `files`, take files nothing was placed from, and leaves those a source names, in the session, in a document
/// Undo or Redo can bring back, or in the session as last saved, and the linked ones a copied clip would play once pasted. Returns those that couldn't be deleted, with the reason;
/// a file that is already gone isn't one of them.
pub fn delete_takes(e: &Engine, files: &[PathBuf]) -> Vec<String> {
    if files.is_empty() {
        return Vec::new();
    }
    // Each path a source names, resolved once, so a Stop with many takes, sources and undo steps
    // stays cheap. A relative path is taken both ways: a saved source's is relative to the session
    // folder, an import's since the last save to the working folder.
    let dir = e.path.as_deref().and_then(|p| Path::new(p).parent()).map(Path::to_path_buf);
    let named: std::collections::HashSet<&str> =
        std::iter::once(e.session()).chain(e.kept_docs()).flat_map(|s| s.sources.iter().map(|src| src.path.as_str())).collect();
    let copied = e.clipboard.sources.iter().filter(|c| super::linked(&c.source)).map(|c| c.source.path.as_str());
    let mut used = std::collections::HashSet::new();
    for path in named.into_iter().chain(copied) {
        let path = Path::new(path);
        used.insert(super::resolved(path));
        if let Some(d) = dir.as_deref().filter(|_| path.is_relative()) {
            used.insert(super::resolved(&d.join(path)));
        }
    }
    // A file that is already gone (the recorder removed it) is not a failure; one that can't be looked at (its folder
    // can't be searched, say) is, so it is named.
    files
        .iter()
        // A take already given its name in a Media Folder is deleted under that name.
        .map(|path| take_file(path).0)
        .filter(|path| !used.contains(&super::resolved(path)))
        .filter_map(|path| {
            if e.take_destinations.drive_away_for_part(&path) {
                return Some(format!("{}: recording folder is unavailable", path.display()));
            }
            super::remove_file(&path).err().filter(|_| !super::is_gone(&path)).map(|err| err.to_string())
        })
        .collect()
}

/// Makes the header of each take file that holds more audio than its header says cover all of it, as
/// recovery does: the take writer hit a bug before it wrote the last one. Placed by the old length,
/// the take would lose its end, and a file no pass or punch keeps any of would be removed with
/// that audio in it. Returns the files this couldn't be done for, or couldn't be told for.
fn cover_unfinished<'a>(plan: &Recording, takes: impl Iterator<Item = &'a (TrackId, PathBuf)>, session_rate: u32) -> Vec<Unread> {
    let mut not_covered = Vec::new();
    for (track, path) in takes {
        let Some(take) = plan.takes.iter().find(|t| t.track == *track) else { continue };
        let (file, managed) = take_file(path);
        let covered = probe_file(&file).map_err(|err| err.to_string()).and_then(|info| {
            // Bus takes use the session rate even when the input runs at another rate.
            let rate = if info.sample_rate == session_rate { session_rate } else { plan.rate };
            crate::autosave::cover_take(path, &file, info.frames, take.channels, rate).map_err(|err| err.to_string())
        });
        if let Err(err) = covered {
            let error = format!("{}: the end of this take may be missing from the session, so its file is kept: {err}", file.display());
            not_covered.push(Unread { track: *track, managed, away: false, path: file, error });
        }
    }
    not_covered
}

/// Turn recorded take files into clips at `start`, as one undo step ("Record"); each file is the
/// source of its clips. `takes` are grouped by track; a track's files, in the order given (the
/// recorder's order: first file, then [`take_part`] 2, 3, …), are one take that went on in a new
/// file when one was full, and its clips are cut where one file ends and the next begins. A file
/// that can't be read ends its take there: where the files after it go depends on its length. With
/// `pass` (loop recording), a take becomes one numbered take per complete pass plus a final
/// partial pass past its midpoint (at most 1000), each a file of its own in the Clip List (more
/// than one for a pass longer than the session loads from one file), and the last one goes on the
/// track's playlist, cut from the take's files (`place_loop_takes`).
/// A take never overlaps a time- or edit-locked clip: it cuts the clip
/// around itself, or is held off the timeline when the clip is edit-locked and
/// [`Engine::over_edit_locked`] does not allow that (see [`super::OverEditLocked`]); what happened
/// is in [`Engine::locked_takes`].
pub fn add_recording(e: &mut Engine, start: Samples, takes: Vec<(TrackId, PathBuf)>, pass: Option<Samples>) -> Vec<soundcraft_model::ClipId> {
    let rate = e.session().sample_rate.hz();
    let plan = Recording {
        start,
        pass,
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate,
        takes: Vec::new(),
        new_playlists: false,
        placed: Vec::new(),
    };
    add_recording_in(e, &plan, takes, None, Ended::Stopped, PublishedTakes::default()).clips
}

/// What [`add_recording_in`] placed and left.
struct Placed {
    clips: Vec<soundcraft_model::ClipId>,
    /// The files of the takes nothing was placed from because the pre-roll, a punch or a loop kept
    /// none of them, whose files could all be read, and that would have kept none without the
    /// record offset and their input's offset either.
    unused: Vec<(TrackId, PathBuf)>,
    /// The first file of each take kept on disk because only the record offset and its input's
    /// offset made it keep nothing (see [`PlacedRecording::kept_for_offset`]).
    kept_for_offset: Vec<PathBuf>,
    /// The files that couldn't be read, each of which ended its take.
    unread: Vec<Unread>,
    /// The tracks whose take ended at a file that couldn't be read, in a Media Folder or in the
    /// session's folder: recovery can place the rest of it from the plan. Not one whose file was
    /// deleted there.
    retry: Vec<TrackId>,
    /// What went wrong writing a loop take's own file.
    write_errors: Vec<String>,
    /// The numbered takes a loop recording placed: the most any one track placed.
    loop_takes: usize,
    /// The sources of those takes, by track ([`PlacedRecording::take_sources`]).
    take_sources: Vec<(TrackId, SourceId)>,
    /// The new playlists of a loop recording, each track's in order ([`PlacedRecording::new_playlists`]).
    new_playlists: Vec<(TrackId, Vec<Clip>)>,
    /// The files placed of the takes in `retry`.
    placed: Vec<PlacedFile>,
}

impl Placed {
    /// What a [`PlacedRecording`] tells of it: the clips, every read failure still in
    /// [`Placed::unread`], the loop takes and what went wrong writing them, the new playlists still
    /// to add, and the files kept because only the record offset left nothing of their take.
    fn recording(self) -> PlacedRecording {
        let load_errors = self.unread.into_iter().map(|u| u.error).collect();
        PlacedRecording {
            clips: self.clips,
            load_errors,
            write_errors: self.write_errors,
            loop_takes: self.loop_takes,
            take_sources: self.take_sources,
            new_playlists: self.new_playlists,
            kept_for_offset: self.kept_for_offset,
        }
    }
}

/// [`add_recording`] with an optional selection: a punch cuts each clip to it, so the material
/// around the punch isn't overwritten; a loop's passes start at it, after any pre-roll. Also tells
/// which takes nothing was placed from, and which files couldn't be read ([`Placed`]). The files in
/// `placed` are already in the session ([`place_recording_reporting`]); it is `None` unless Stop placed part
/// of the recording before. `ended` says how the pass ended, which decides whether a partial last loop pass is
/// kept whatever its length. The files in `published` have their names in their Media Folder already, or were
/// refused one.
fn add_recording_in(
    e: &mut Engine,
    plan: &Recording,
    takes: Vec<(TrackId, PathBuf)>,
    placed: Option<&[(PathBuf, Samples)]>,
    ended: Ended,
    mut published: PublishedTakes,
) -> Placed {
    let Recording { start, pass, punch, new_playlists, .. } = *plan;
    let before = e.session_arc();
    let hz = e.session().sample_rate.hz();
    // A take placed while the transport runs on (a punch-out) is decoded into memory: opening a
    // stream registers it under the lock the audio thread reads every stream through, and a
    // buffer it can't take that lock for plays silence. Once stopped, a long take streams.
    let load = TakeLoad { quality: e.src_quality(), stream: !e.transport.playing };
    let recorded: Vec<PathBuf> = takes.iter().map(|(_, path)| path.clone()).collect();
    let mut tracks: Vec<(TrackId, Vec<PathBuf>)> = Vec::new();
    for (tid, path) in takes {
        match tracks.iter_mut().find(|(t, _)| *t == tid) {
            Some((_, files)) => files.push(path),
            None => tracks.push((tid, vec![path])),
        }
    }
    let mut report = std::mem::take(&mut e.locked_takes);
    let held_before = report.held.len();
    let mut locks = TakesOverLocked { over: e.over_edit_locked, report: &mut report };
    // What a drive that is away left at its path can hold files too: only another file of this
    // recording shows that the folder is the one a missing take was made in.
    let was_deleted = |path: &Path, file: &Path| {
        let beside = |p: &PathBuf| p != path && p.parent() == path.parent() && super::file_found(take_file(p).0);
        deleted_from_connected_folder(path, file) && recorded.iter().any(beside)
    };
    let mut out = Vec::new();
    let mut unused = Vec::new();
    let mut kept_for_offset = Vec::new();
    let mut unread = Vec::new();
    let mut retry = Vec::new();
    let mut write_errors = Vec::new();
    let mut loop_takes = 0;
    let mut take_sources = Vec::new();
    // Every source a loop recording added: its takes aren't all on the playlist.
    let mut loop_sources = Vec::new();
    let mut new_playlists_out = Vec::new();
    let mut kept = Vec::new();
    for (tid, paths) in tracks {
        // The mixer has already lined up a bus. Only device input needs the timing correction: the
        // plan's, and the offset the user set for the take's input, which moves it later and so
        // counts with the record offset.
        let take = plan.takes.iter().find(|take| take.track == tid);
        let (shift, record_offset) = if take.is_some_and(|take| take.bus) {
            (0, 0)
        } else {
            let later = take.map_or(0, |take| take.input_offset);
            (plan.placement_offset.saturating_sub(later), plan.record_offset.saturating_add(later))
        };
        // Without a loop, a punch or a positive shift every file is placed whole, so each is loaded
        // once, here. With one, each file's length is read from its header first; a file is loaded
        // once the take is laid out and it holds a kept span, one file at a time, so a punch on a take
        // of several files loads no more than the files it keeps. A file long enough to stream, at
        // the session's rate, plays from disk when `load.stream` allows ([`load_take`]); any other is
        // decoded into memory.
        let every_file_placed = pass.is_none() && punch.is_none() && shift <= 0;
        let mut files = Vec::new();
        let count = paths.len();
        let allocation =
            paths.first().and_then(|first| e.take_destinations.get(tid, first)).cloned().unwrap_or_else(|| super::allocation(e.session(), tid));
        let managed = paths.iter().any(|p| take_file(p).1);
        // A relative folder of an unsaved session is temporary. Its first Save
        // must gather the recording before the temporary directory goes away.
        let temporary = paths.first().is_some_and(|first| e.take_destinations.temporary(tid, first));
        let allocated = !temporary && allocation.as_ref().is_some_and(|p| p.is_absolute() || e.path.is_some());
        // Bind local ownership to the session that still owns this recording,
        // never to a later Save As destination or an unsaved temporary folder.
        let home = e.path.as_deref().and_then(|p| Path::new(p).parent()).filter(|d| !d.as_os_str().is_empty());
        let home = home.filter(|d| allocated && e.session().folder.as_deref() == Some(*d)).map(Path::to_path_buf);
        let first_source = e.session().sources.len();
        let mut problems = Vec::new();
        if allocated
            && let Some(first) = paths.first()
            && let Some(folder) = first.parent()
            && e.take_destinations.original_drive_away(tid, first, folder)
        {
            let error = format!("{}: recording folder is unavailable", folder.display());
            e.message(error.clone());
            unread.push(Unread { track: tid, managed, away: false, path: first.clone(), error });
            retry.push(tid);
            continue;
        }
        // The file that couldn't be read was deleted from its connected Media Folder: no recovery
        // will find it again.
        let mut deleted = false;
        // A file of it in the session's folder couldn't be read, but may be later.
        let mut away = false;
        let first_recorded = paths.first().cloned();
        for path in paths {
            // Where the take recorded at `path` is now: its file's published name once it has one.
            let (file, in_media) = take_file(&path);
            if let Some((_, len)) = placed.into_iter().flatten().find(|(done, _)| *done == path) {
                // Already in the session: only its length is needed, for where the next file goes.
                // The file itself may be gone by now.
                let len = measure_take_file(&file, hz).map_or(*len, |file| file.len.max(*len));
                files.push(TakeFile { name: take_name(&path), recorded: path, placed: true, ..TakeFile::new(&file, len, false, None) });
                continue;
            }
            // Asked before the take is published, while its folder is as the recorder left it.
            let gone = in_media && was_deleted(&path, &file);
            let local = !in_media && home.as_deref().is_some_and(|d| super::session_relative_take(d, &file).is_some());
            // A take that can't be named in its Media Folder is kept like any unsaved audio, read
            // from where it is.
            let link = published
                .links
                .remove(&path)
                .unwrap_or_else(|| publish_take(&path))
                .and_then(|link| {
                    #[cfg(any(unix, windows))]
                    if !in_media && allocated && !local {
                        return Link::allocated_take(&path).map(Some);
                    }
                    Ok(link)
                })
                .unwrap_or_else(|err| {
                    e.message(format!("{}: save the session to keep this recording, which couldn't be finished there ({err})", path.display()));
                    None
                });
            let in_place = link.is_some() || !in_media;
            let name = take_name(&path);
            let recorded = path;
            // Without a link, the file as it is now: a capture recovery finds already published
            // is under its published name, not the capture's.
            let read_at = link.as_ref().map_or_else(|| take_file(&recorded).0, |l| PathBuf::from(&l.path));
            let read = if every_file_placed {
                read_take_file(&read_at, hz, TakeLoad { stream: load.stream && in_place, ..load })
            } else {
                measure_take_file(&read_at, hz)
            };
            // Where the files after an unreadable one go depends on its length: the take ends there.
            match read {
                Ok(file) => {
                    files.push(TakeFile { recorded, name, link, unsaved: file.unsaved || !in_place, ..file });
                }
                Err(err) => {
                    away = !in_media && crate::autosave::may_come_back(&recorded);
                    problems.push((recorded, err.to_string()));
                    deleted = gone;
                    break;
                }
            }
        }
        let all_read = files.len() == count;
        // Recovery goes on after what is placed now, so all of it is. It never finds a deleted file.
        if (managed || away)
            && !deleted
            && !problems.is_empty()
            && let Some(last) = files.last_mut()
        {
            last.goes_on = true;
        }
        if let Some(first) = files.first_mut() {
            first.resumes = placed.is_some();
        }
        // What the take would keep with the record offset and its input's offset taken out: a
        // take that keeps nothing but would have kept audio without them was moved out by the
        // offsets, not stopped in the pre-roll or before the punch, and keeps its files.
        let held = files.iter().fold(0, |n: Samples, f| n.saturating_add(f.len));
        let first = files.first().map(|f| f.path.clone());
        // A pass stopped in the pre-roll arrives with its punch range cut to nothing at the
        // punch-in, so neither way keeps the audio a negative offset's tail took in after it.
        let unshifted = shift.saturating_add(record_offset);
        let kept_without_offset = record_offset != 0 && held > 0 && !kept_spans(start, unshifted, held, pass, punch, ended).is_empty();
        let kept_without_offset = kept_without_offset && all_read && e.session().track(tid).is_some();
        // A temporary split take has no stable link for matching a prefix
        // after Save gathers it. Publish the track together or retry it as
        // a whole, without duplicating earlier parts or consuming an Undo.
        let PlacedTake {
            clips,
            unused: skipped,
            problems: placing,
            write_errors: written,
            loop_takes: taken,
            take_sources: numbered,
            recorder_sources,
            playlists,
            placed: sources,
        } = if temporary && count > 1 {
            if all_read {
                let mut candidate = e.session().clone();
                // A failed part must not leave a held clip pointing to a source we roll back.
                let mut staged = locks.report.clone();
                let mut staged_locks = TakesOverLocked { over: locks.over, report: &mut staged };
                let result = place_take(&mut candidate, tid, files, start, shift, pass, punch, load, new_playlists, ended, &mut staged_locks);
                if result.problems.is_empty() {
                    *e.session_mut() = candidate;
                    *locks.report = staged;
                    result
                } else {
                    PlacedTake { problems: result.problems, ..PlacedTake::default() }
                }
            } else {
                PlacedTake::default()
            }
        } else {
            place_take(e.session_mut(), tid, files, start, shift, pass, punch, load, new_playlists, ended, &mut locks)
        };
        if let Some(home) = &home {
            for source in e.session_mut().sources.iter_mut().skip(first_source).filter(|src| !src.unsaved && !super::linked(src)) {
                if let Some(relative) = super::session_relative_take(home, Path::new(&source.path)) {
                    source.path = relative;
                }
            }
        }
        let failed = !problems.is_empty() || !placing.is_empty();
        // Its folder can also go away between measuring a file and loading what a punch or loop keeps.
        away |= !managed && !placing.is_empty() && first_recorded.is_some_and(|p| crate::autosave::may_come_back(&p));
        if (temporary || managed || away) && failed && !deleted {
            retry.push(tid);
            kept.extend(sources);
        }
        for (path, error) in problems.into_iter().chain(placing) {
            e.message(error.clone());
            unread.push(Unread { track: tid, managed, away, path, error });
        }
        // A take the offset alone threw away keeps its files: only a pre-roll, punch or loop
        // that keeps none of a take makes them unused.
        let thrown_away = kept_without_offset && clips.is_empty();
        if thrown_away {
            kept_for_offset.extend(first);
        }
        for error in &written {
            e.message(error.clone());
        }
        write_errors.extend(written);
        loop_takes = loop_takes.max(taken);
        loop_sources.extend(numbered.iter().copied().chain(recorder_sources));
        take_sources.extend(numbered.into_iter().map(|source| (tid, source)));
        new_playlists_out.extend(playlists.into_iter().map(|clips| (tid, clips)));
        out.extend(clips);
        if all_read && !thrown_away {
            unused.extend(skipped.into_iter().map(|path| (tid, path)));
        }
    }
    e.locked_takes = report;
    soundcraft_mix::forget_recorded(&recorded);
    if !out.is_empty() {
        e.push_undo("Record", before);
        e.note_recorded(&out);
        e.note_recorded_sources(&loop_sources);
    }
    // A take held off the timeline is a recording too, though it adds no undo step: closing without saving loses it.
    let held: Vec<SourceId> = e.locked_takes.held.iter().skip(held_before).filter_map(|h| h.clip.source()).collect();
    e.note_recorded_sources(&held);
    Placed {
        clips: out,
        unused,
        kept_for_offset,
        unread,
        retry,
        write_errors,
        loop_takes,
        take_sources,
        new_playlists: new_playlists_out,
        placed: kept,
    }
}

/// One file of a take: its length at the session's rate (`hz`), whether it is recorded at
/// another rate, and its audio at the session's rate once loaded.
struct TakeFile {
    path: PathBuf,
    /// Its path as the recorder named it: one recorded into a Media Folder has another
    /// [`path`](Self::path) once it is published there.
    recorded: PathBuf,
    len: Samples,
    /// Its audio was resampled or the Media Folder refused publication: it is loaded rather than
    /// streamed, and its source keeps it in memory for Save. A take with a [`link`](Self::link)
    /// (published, resampled or not) plays from that file instead ([`Link::attach`]).
    unsaved: bool,
    audio: Option<Arc<SourceAudio>>,
    /// What its source is called.
    name: String,
    /// The file in a Media Folder its source plays.
    link: Option<Link>,
    /// It is in the session already: it only holds its place in the take.
    placed: bool,
    /// It is the first of a take Stop placed part of before.
    resumes: bool,
    /// The take goes on after it in a file that couldn't be read, which recovery can place later.
    goes_on: bool,
}

impl TakeFile {
    /// The file at `path`, still under the name it was recorded under.
    fn new(path: &Path, len: Samples, unsaved: bool, audio: Option<Arc<SourceAudio>>) -> TakeFile {
        let (path, recorded, name) = (path.to_path_buf(), path.to_path_buf(), take_name(path));
        TakeFile { path, recorded, len, unsaved, audio, name, link: None, placed: false, resumes: false, goes_on: false }
    }
}

/// What the source of the take recorded at `path` is called.
pub(crate) fn take_name(path: &Path) -> String {
    #[cfg(any(unix, windows))]
    if let Some(wave) = capture(path) {
        return wave.stem().to_owned();
    }
    path.file_stem().and_then(OsStr::to_str).unwrap_or("Take").to_owned()
}

/// How a take's files are loaded: converted at `quality` when recorded at another rate, and played
/// from disk when `stream` allows ([`load_take`]).
#[derive(Clone, Copy)]
struct TakeLoad {
    quality: SrcQuality,
    stream: bool,
}

/// A take file's audio at the session's rate `hz` (converted at `quality`), and what the file says about itself.
fn decode_take(path: &Path, hz: u32, quality: SrcQuality) -> Result<(AudioBuffer, craft_audio::AudioInfo), EngineError> {
    #[cfg(test)]
    crate::autosave::drive_goes_away_at(path, true);
    let bytes = read_file(path)?;
    let (info, mut buf) = craft_audio::decode(&bytes, None).map_err(|err| EngineError::Io(format!("{}: {err}", path.display())))?;
    if buf.sample_rate != hz && buf.sample_rate > 0 {
        buf.channels = soundcraft_dsp::offline::resample_with(&buf.channels, buf.sample_rate, hz, quality);
        buf.sample_rate = hz;
    }
    Ok((buf, info))
}

/// A take file's audio at the session's rate `hz`, and whether it was recorded at another rate.
/// A file at the session's rate that holds enough to stream (a PCM WAV or AIFF, as a saved
/// session's long files are opened) plays from disk, so a long take is not held in memory once
/// it is placed; any other is decoded whole, converted to `hz` when it was recorded at another
/// rate (at `load.quality`). Without `load.stream` every file is decoded.
fn load_take(path: &Path, hz: u32, load: TakeLoad) -> Result<(Arc<SourceAudio>, bool), EngineError> {
    injected_read_failure(path)?;
    // (a file that can't be streamed, or opened, is decoded: that reports what is wrong with it)
    if load.stream
        && crate::file_access::check_read(path).is_ok()
        && let Ok(Some(audio)) = super::session::stream_file(path, hz, super::session::stream_min_samples(), None)
    {
        return Ok((audio, false));
    }
    let (buf, info) = decode_take(path, hz, load.quality)?;
    let audio = Arc::new(SourceAudio::new(buf));
    super::in_memory::note(&audio, &info, hz);
    Ok((audio, info.sample_rate != hz && info.sample_rate > 0))
}

#[cfg(test)]
thread_local! {
    /// While set, reading any take file to place it fails on this thread, as a drive that goes
    /// away after recovery repaired a take would make it.
    pub(crate) static FAIL_TAKE_READS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
thread_local! {
    /// While set, reading a take file to place it fails on this thread when its name contains this
    /// text, as a drive that goes away at that file, while its folder still lists the others.
    pub(crate) static FAIL_TAKE_READ_OF: std::cell::RefCell<Option<&'static str>> = const { std::cell::RefCell::new(None) };
}

/// The read failure a test injects into placing the take file at `path` ([`FAIL_TAKE_READS`],
/// [`FAIL_TAKE_READ_OF`]).
#[cfg(test)]
fn injected_read_failure(path: &Path) -> Result<(), EngineError> {
    crate::autosave::drive_goes_away_at(path, false);
    let named = FAIL_TAKE_READ_OF.with_borrow(|name| name.is_some_and(|name| path.file_name().is_some_and(|f| f.to_string_lossy().contains(name))));
    if FAIL_TAKE_READS.get() || named {
        let err = std::io::Error::other("injected read failure");
        return Err(EngineError::Io(format!("{}: {err}", path.display())));
    }
    Ok(())
}

#[cfg(not(test))]
fn injected_read_failure(_: &Path) -> Result<(), EngineError> {
    Ok(())
}

#[cfg(test)]
thread_local! {
    /// While set, giving a take its name in its Media Folder fails on this thread, as a folder
    /// that refuses it would make it.
    pub(crate) static REFUSE_PUBLICATION: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The refusal a test injects into publishing a take ([`REFUSE_PUBLICATION`]).
#[cfg(all(test, any(unix, windows)))]
fn injected_publish_refusal() -> Result<(), EngineError> {
    if REFUSE_PUBLICATION.get() {
        return Err(EngineError::Io("injected refusal".into()));
    }
    Ok(())
}

#[cfg(all(not(test), any(unix, windows)))]
fn injected_publish_refusal() -> Result<(), EngineError> {
    Ok(())
}

/// A take file loaded ([`load_take`]), at the session's rate `hz`.
fn read_take_file(path: &Path, hz: u32, load: TakeLoad) -> Result<TakeFile, EngineError> {
    let (audio, resampled) = load_take(path, hz, load)?;
    let len = i64::try_from(soundcraft_mix::source_frames(&audio)).unwrap_or(0);
    Ok(TakeFile::new(path, len, resampled, Some(audio)))
}

/// A take file's length at the session's rate `hz`, from its header alone ([`probe_file`]).
fn measure_take_file(path: &Path, hz: u32) -> Result<TakeFile, EngineError> {
    injected_read_failure(path)?;
    let info = probe_file(path)?;
    let resampled = info.sample_rate != hz && info.sample_rate > 0;
    let frames = usize::try_from(info.frames).unwrap_or(usize::MAX);
    let len = if resampled { soundcraft_dsp::offline::resampled_len(frames, info.sample_rate, hz) } else { frames };
    let len = i64::try_from(len).unwrap_or(i64::MAX);
    Ok(TakeFile::new(path, len, resampled, None))
}

/// Place one track's take, from its files in order, as [`add_recording_in`] says. A file that
/// holds a kept span and isn't loaded yet is loaded now; one that can't be ends the take there,
/// as an unreadable file does, and that file and what went wrong are returned beside the clips, with
/// the take's files when nothing at all was placed from it. What goes on the playlist goes over
/// locked clips as `locks` says ([`place_take_clips`]).
#[allow(clippy::too_many_arguments)]
fn place_take(
    s: &mut Session,
    tid: TrackId,
    files: Vec<TakeFile>,
    start: Samples,
    shift: Samples,
    pass: Option<Samples>,
    punch: Option<Range>,
    load: TakeLoad,
    new_playlists: bool,
    ended: Ended,
    locks: &mut TakesOverLocked<'_>,
) -> PlacedTake {
    let mut problems: Vec<(PathBuf, String)> = Vec::new();
    // A track deleted while it recorded gets nothing: none of its files is placed from.
    if s.track(tid).is_none() {
        return PlacedTake { unused: files.into_iter().map(|f| f.path).collect(), ..PlacedTake::default() };
    }
    let hz = s.sample_rate.hz();
    let goes_on = files.last().is_some_and(|f| f.goes_on);
    // The span of the take each file holds.
    let mut len: i64 = 0;
    let files: Vec<_> = files
        .into_iter()
        .map(|f| {
            let from = len;
            len = len.saturating_add(f.len);
            (f, Range::new(from, len))
        })
        .collect();
    // Work out what each pass keeps first, so a file nothing is placed from isn't read or registered:
    // what each pass keeps, as a span of the take, and where that span starts on the timeline.
    let ended = if goes_on { Ended::CutOff } else { ended };
    let kept_of = |len, ended| kept_spans(start, shift, len, pass, punch, ended);
    if pass.is_some() {
        return place_loop_take(s, tid, files, &kept_of, ended, load, LoopOver { new_playlists, locks });
    }
    let kept_passes = kept_of(len, ended);
    let mut sources = Vec::new();
    let mut placed = Vec::new();
    let mut unused = Vec::new();
    for (file, span) in files {
        if file.placed {
            continue;
        }
        if !kept_passes.iter().any(|(_, kept, _)| kept.intersect(&span).is_some()) {
            unused.push(file.path);
            continue;
        }
        let read = match file.audio {
            Some(audio) => Ok(audio),
            None => load_take(&file.path, hz, TakeLoad { stream: load.stream && !file.unsaved, ..load }).map(|(audio, _)| audio),
        };
        let audio = match read {
            Ok(audio) => audio,
            Err(err) => {
                problems.push((file.path, err.to_string()));
                break;
            }
        };
        // (its clips stay within what it holds, should the header have said more)
        let frames = i64::try_from(soundcraft_mix::source_frames(&audio)).unwrap_or(0);
        let span = Range::new(span.start, span.start.saturating_add(frames.min(span.len())));
        let name = file.name;
        // (where the file's first sample belongs, moved like its clips: a clip cut from it counts on from there)
        let stamp = super::time_stamp(s, start.saturating_sub(shift).saturating_add(span.start), s.sample_rate);
        let src = add_source_audio(s, &name, audio, Some(&file.path.to_string_lossy()), FileFormat::Wav);
        if let Some(x) = s.sources.last_mut() {
            x.unsaved = file.unsaved;
            x.time_reference = stamp.time_reference;
            // (whole, also where it holds a dot: recovery looks for it)
            x.name.clone_from(&name);
            match file.link {
                Some(link) => link.attach(x),
                None => x.original_media_identity = recording_identity(&file.recorded),
            }
            placed.push(PlacedFile { path: file.recorded, source: src, frames: x.frames, time_reference: x.time_reference });
        }
        sources.push((src, name, span));
    }
    let mut out = Vec::new();
    for (_, kept, clip_start) in kept_passes {
        let mut clips = Vec::new();
        for (src, name, span) in &sources {
            let Some(piece) = kept.intersect(span) else { continue };
            let cid = s.new_clip_id();
            let at = clip_start.saturating_add(piece.start - kept.start);
            clips.push(Clip::audio(cid, name.as_str(), *src, piece.start - span.start, at, piece.len()));
        }
        out.extend(place_take_clips(s, tid, clips, locks));
    }
    // Only a take nothing at all is placed from, whose files could all be read, is unused: a kept
    // take's other files stay with it.
    let unused = if sources.is_empty() && problems.is_empty() { unused } else { Vec::new() };
    PlacedTake { clips: out, unused, problems, placed, ..PlacedTake::default() }
}

/// [`place_take`] for a loop recording: the take's files that hold a kept pass (`kept_of` the
/// take's length, as measured from the headers; `shift` is where its first sample belongs, see
/// [`kept_spans`]) are decoded (each pass is copied out of them), and
/// the passes are placed as numbered takes ([`place_loop_takes`]). A file that can't be decoded,
/// or holds less than its header said, ends the take there, and the passes are worked out again
/// from what was decoded: a pass it cuts short is kept only past its middle, as when recording
/// stops (of any length when the pass was cut off). When no pass is kept (a loop take stopped before the middle of its first pass), the
/// take's files are returned as unused, so a finished recording removes them; a kept take keeps
/// them all. A take that ends at a file that can't be read now, but may be later, keeps every pass it
/// reached, since recovery goes on after what is placed now. In that recovery, the files placed
/// before hold their place in the take, and only what the others hold of each pass is placed.
fn place_loop_take(
    s: &mut Session,
    tid: TrackId,
    files: Vec<(TakeFile, Range)>,
    kept_of: &dyn Fn(Samples, Ended) -> Vec<(Samples, Range, Samples)>,
    ended: Ended,
    load: TakeLoad,
    LoopOver { new_playlists, locks }: LoopOver<'_, '_>,
) -> PlacedTake {
    let hz = s.sample_rate.hz();
    let mut problems = Vec::new();
    let mut kept_passes = kept_of(files.last().map_or(0, |(_, span)| span.end), ended);
    let managed = files.first().is_some_and(|(f, _)| take_file(&f.recorded).1);
    let goes_on = files.last().is_some_and(|(f, _)| f.goes_on);
    let resumed = files.first().is_some_and(|(f, _)| f.resumes);
    // The takes are named after the take's first file, even one that holds only pre-roll.
    let stem = files.first().map_or("Take", |(f, _)| f.name.as_str()).to_string();
    let linked = files.iter().any(|(f, _)| f.link.is_some());
    let store = take_store(files.first().map_or(Path::new(""), |(f, _)| f.recorded.as_path()), linked);
    let mut decoded = Vec::new();
    let mut unused = Vec::new();
    // The spans of the files in the session already, and of all that hold their place in the take.
    let (mut done, mut held) = (Vec::new(), Vec::new());
    for (file, span) in files {
        if file.placed {
            done.push(span);
            held.push(span);
            continue;
        }
        if !kept_passes.iter().any(|(_, kept, _)| kept.intersect(&span).is_some()) {
            unused.push(file.path);
            continue;
        }
        let buf = match decode_take(&file.path, hz, load.quality) {
            Ok((buf, _)) => buf,
            Err(err) => {
                problems.push((file.path, err.to_string()));
                break;
            }
        };
        // (its passes stay within what it holds, should the header have said more)
        let span = Range::new(span.start, span.start.saturating_add(i64::try_from(buf.frames()).unwrap_or(0).min(span.len())));
        held.push(span);
        decoded.push(LoopFile { path: file.path, recorded: file.recorded, buf, span, name: file.name, link: file.link, unsaved: file.unsaved });
    }
    // How far the files run on from one to the next without a gap.
    let mut covered = held.first().map_or(0, |span| span.start);
    for span in &held {
        if span.start != covered {
            break;
        }
        covered = span.end;
    }
    // (the drive of a take in the session's folder can also go after a file's length was read)
    let goes_on = goes_on || problems.iter().any(|(path, _)| managed || crate::autosave::may_come_back(path));
    if kept_passes.last().is_some_and(|(_, kept, _)| kept.end > covered) {
        kept_passes = kept_of(covered, if goes_on { Ended::CutOff } else { ended });
    }
    let kept_passes = without(kept_passes, &done);
    let unused = if decoded.is_empty() && problems.is_empty() { unused } else { Vec::new() };
    let placed = place_loop_takes(
        s,
        tid,
        &stem,
        &store,
        decoded,
        &kept_passes,
        LoopPlacing { new_playlists, goes_on, resumed },
        load.stream,
        MAX_IMPORT_SAMPLES,
        locks,
    );
    PlacedTake { unused, problems, ..placed }
}

/// `kept` (pass index, span of the take, timeline start) without what the files at `done` hold,
/// which is in the session already: a pass one of them holds the middle of becomes two.
fn without(mut kept: Vec<(Samples, Range, Samples)>, done: &[Range]) -> Vec<(Samples, Range, Samples)> {
    for done in done {
        let rest = |(index, span, at): (Samples, Range, Samples)| {
            let left = move |from: Samples, to: Samples| (from < to).then(|| (index, Range::new(from, to), at.saturating_add(from - span.start)));
            [left(span.start, span.end.min(done.start)), left(span.start.max(done.end), span.end)].into_iter().flatten()
        };
        kept = kept.into_iter().flat_map(rest).collect();
    }
    kept
}

/// What a loop take's passes go over: whether each earlier take also goes on a playlist of its own, and what is
/// done with a take that would change an edit-locked clip.
struct LoopOver<'a, 'b> {
    new_playlists: bool,
    locks: &'a mut TakesOverLocked<'b>,
}

/// How a loop take's passes go on playlists.
#[derive(Clone, Copy)]
struct LoopPlacing {
    /// Each take but the last also goes on a new playlist of its own.
    new_playlists: bool,
    /// The take goes on in a file that couldn't be read, which recovery can place later: every file
    /// placed from now becomes a source, which tells recovery that it is in the session.
    goes_on: bool,
    /// Part of the take was placed before. That can have been edited since, or undone and something
    /// else put there: the last take goes on a playlist of its own, and the numbers go on after those
    /// in the session.
    resumed: bool,
}

/// The highest number a take named after `stem` has in `s` ([`place_loop_takes`]).
fn last_take_number(s: &Session, stem: &str) -> usize {
    let number = |name: &str| {
        let digits = name.strip_prefix(stem)?.strip_prefix('-')?.split('-').next()?;
        digits.parse().ok().filter(|n| format!("{n:02}") == digits)
    };
    s.sources.iter().filter_map(|src| number(&src.name)).max().unwrap_or(0)
}

/// One decoded file of a loop take: its audio at the session's rate, the span of the take it
/// holds, and how its source is registered (as its [`TakeFile`] says).
struct LoopFile {
    path: PathBuf,
    recorded: PathBuf,
    buf: AudioBuffer,
    span: Range,
    name: String,
    link: Option<Link>,
    unsaved: bool,
}

/// What a clip of a loop pass plays from one of the take's files: `len` samples from `offset` in
/// file number `file`, at `at` on the timeline.
struct Piece {
    file: usize,
    offset: Samples,
    at: Samples,
    len: Samples,
}

/// Where a loop recording's numbered takes are written.
enum TakeStore {
    /// Beside the take's files.
    Beside,
    /// Into the Media Folder the take was recorded into, each as a recording with an identity of
    /// its own, made from the identity of the take.
    #[cfg(any(unix, windows))]
    MediaFolder(PathBuf, craft_media_catalog::ManagedWave),
    /// Nowhere: the Media Folder refused the take, so its numbered takes are held in memory, as
    /// the take is, until a save.
    #[cfg(any(unix, windows))]
    Memory,
}

/// Where the numbered takes of the recording made at `recorded` go; `linked`: a file of it plays
/// from its Media Folder.
fn take_store(recorded: &Path, linked: bool) -> TakeStore {
    #[cfg(any(unix, windows))]
    if let (Some(wave), Some(folder)) = (capture(recorded), recorded.parent()) {
        return if linked { TakeStore::MediaFolder(folder.to_owned(), wave) } else { TakeStore::Memory };
    }
    let _ = (recorded, linked);
    TakeStore::Beside
}

/// Place a loop recording's passes (`kept`: pass index, span of the take, timeline start) from the
/// take's decoded files, as numbered takes. Each pass becomes a take of its own in the Clip List,
/// named after the take's first file (`stem`) and numbered in order (`Vox_01-01`, `Vox_01-02`, …),
/// holding just that pass's audio; the take's files on disk keep all of it, pre-roll included. The
/// most recent take goes on the track's active playlist, over the loop range, among the rest of the
/// track's material, and that playlist stays active; the earlier takes are left in the Clip List.
/// With `new_playlists`, each earlier take is also copied to a new playlist of its own, returned
/// to be added as a step of its own ([`add_loop_playlists`]); the last take is on the track's
/// playlist only, and a final pass not kept gets none. The clips on playlists are named after
/// their take but cut from the take's own files, which become sources too, so a clip can be
/// trimmed out over the audio recorded around its pass, and crossfaded. The session has no
/// Clip List entry for a clip on no playlist, so each take is its own audio file, `<name>.wav`,
/// where `store` says: beside the take's files, or a recording of its own in their Media Folder.
/// A take longer than one file the session can load again (`limit` samples, frames × channels)
/// goes on in more, `<name>-2.wav`, `<name>-3.wav`, …, as the recorder's files do
/// ([`take_part`]). A take file long enough to stream plays from disk when `stream` allows, as a
/// finished recording does ([`load_take`]), so a long loop recording is not held in memory once
/// placed.
/// Returns the clips placed, what went wrong writing a take's files, how many takes it placed,
/// their sources, the sources of the take's files and the new playlists' clips.
#[allow(clippy::too_many_arguments)]
fn place_loop_takes(
    s: &mut Session,
    tid: TrackId,
    stem: &str,
    store: &TakeStore,
    decoded: Vec<LoopFile>,
    kept: &[(Samples, Range, Samples)],
    LoopPlacing { new_playlists, goes_on, resumed }: LoopPlacing,
    stream: bool,
    limit: usize,
    locks: &mut TakesOverLocked<'_>,
) -> PlacedTake {
    let mut problems = Vec::new();
    let hz = s.sample_rate.hz();
    let channels = decoded.first().map_or(0, |f| usize::from(f.buf.num_channels()));
    let dir = decoded.first().and_then(|f| f.path.parent());
    #[cfg(any(unix, windows))]
    let external = decoded.iter().any(|f| f.link.is_some());
    let mut takes = Vec::new();
    let mut take_sources = Vec::new();
    let mut number = if resumed { last_take_number(s, stem) } else { 0 };
    for (_, pass, at) in kept {
        let mut audio = vec![Vec::new(); channels];
        let mut pieces = Vec::new();
        let mut end = pass.start;
        for (file, f) in decoded.iter().enumerate() {
            let Some(piece) = pass.intersect(&f.span) else { continue };
            // A pass runs on from one file into the next; past a file that couldn't be read it ends.
            if piece.start != end {
                break;
            }
            let offset = piece.start - f.span.start;
            let from = usize::try_from(offset).unwrap_or(0);
            let to = from.saturating_add(usize::try_from(piece.len()).unwrap_or(0));
            for (out, channel) in audio.iter_mut().zip(&f.buf.channels) {
                out.extend_from_slice(channel.get(from..to).unwrap_or_default());
            }
            pieces.push(Piece { file, offset, at: at.saturating_add(piece.start - pass.start), len: piece.len() });
            end = piece.end;
        }
        if end - pass.start <= 0 {
            continue;
        }
        number += 1;
        let mut take = format!("{stem}-{number:02}");
        // At most this many frames to a file, so each loads again; the last file holds the rest.
        let most = (limit / channels.max(1)).max(1);
        let mut part = 0;
        let mut from = 0;
        while from < audio.first().map_or(0, Vec::len) {
            let to = from.saturating_add(most);
            part += 1;
            let mut name = if part == 1 { take.clone() } else { format!("{take}-{part}") };
            let buf =
                AudioBuffer { sample_rate: hz, channels: audio.iter().map(|c| c.get(from..to.min(c.len())).unwrap_or_default().to_vec()).collect() };
            // (where the take's first sample belongs, as the stamp of a take file says)
            let stamp = super::time_stamp(s, at.saturating_add(i64::try_from(from).unwrap_or(i64::MAX)), s.sample_rate);
            let time_reference = stamp.time_reference;
            // The take is written out, so the session (and its autosaves) use it in place; should
            // that fail, it is written into Audio Files on the next save instead.
            let (stored, link): (Option<String>, Option<Link>) = match store {
                TakeStore::Beside => {
                    let written = dir.and_then(|dir| write_take_audio(dir, &name, &buf).inspect_err(|err| problems.push(err.to_string())).ok());
                    // A numbered pass beside an external allocated take stays on that drive too.
                    #[cfg(any(unix, windows))]
                    let link = written
                        .as_deref()
                        .filter(|_| external)
                        .and_then(|path| Link::allocated_take(Path::new(path)).inspect_err(|err| problems.push(err.to_string())).ok());
                    #[cfg(not(any(unix, windows)))]
                    let link = None;
                    (written, link)
                }
                #[cfg(any(unix, windows))]
                TakeStore::MediaFolder(folder, wave) => {
                    let mut link = publish_loop_take(folder, wave, (number, part), &name, &buf, stamp.clone());
                    // A take of the part that was undone can have the number, with other audio.
                    while resumed && part == 1 && link.is_err() && super::file_found(loop_take_wave(folder, wave, (number, part), &name).path(folder))
                    {
                        number += 1;
                        take = format!("{stem}-{number:02}");
                        name.clone_from(&take);
                        link = publish_loop_take(folder, wave, (number, part), &name, &buf, stamp.clone());
                    }
                    let link = link.inspect_err(|err| problems.push(err.to_string())).ok();
                    (link.as_ref().map(|l| l.path.clone()), link)
                }
                #[cfg(any(unix, windows))]
                TakeStore::Memory => (None, None),
            };
            // A written file long enough to stream plays from it; any other take is kept in memory.
            let streamed = stored.as_deref().filter(|_| stream).and_then(|path| streamed_take(Path::new(path), hz));
            let audio = streamed.unwrap_or_else(|| Arc::new(SourceAudio::new(buf)));
            // Registered by its file name: the source keeps the name's stem, which for a bare name
            // would end at a period in the track's name (`Vox.Main_01-01` would become `Vox`).
            let src = add_source_audio(s, &format!("{name}.wav"), audio, stored.as_deref(), FileFormat::Wav);
            if let Some(x) = s.sources.last_mut() {
                x.unsaved = stored.is_none();
                x.time_reference = time_reference;
                if let Some(link) = link {
                    link.attach(x);
                }
            }
            take_sources.push(src);
            from = to;
        }
        takes.push((take, pieces));
    }
    // The takes whose files become sources: every one with new playlists or when the take goes on, the
    // last one otherwise.
    let first_on_playlist = if new_playlists || goes_on { 0 } else { takes.len().saturating_sub(1) };
    let mut recorder = Vec::new();
    let mut placed = Vec::new();
    for (file, f) in decoded.into_iter().enumerate() {
        // Stamped so that the latest pass cut from it goes back to where it was played.
        let cut = takes.get(first_on_playlist..).unwrap_or_default().iter().flat_map(|(_, pieces)| pieces).rfind(|p| p.file == file);
        recorder.push(cut.map(|piece| {
            let streamed = (stream && !f.unsaved).then(|| streamed_take(&f.path, hz)).flatten();
            let audio = streamed.unwrap_or_else(|| Arc::new(SourceAudio::new(f.buf)));
            let stamp = super::time_stamp(s, piece.at.saturating_sub(piece.offset), s.sample_rate);
            let src = add_source_audio(s, &f.name, audio, Some(&f.path.to_string_lossy()), FileFormat::Wav);
            if let Some(x) = s.sources.last_mut() {
                x.name = f.name;
                x.unsaved = f.unsaved;
                x.time_reference = stamp.time_reference;
                match f.link {
                    Some(link) => link.attach(x),
                    None => x.original_media_identity = recording_identity(&f.recorded),
                }
                placed.push(PlacedFile { path: f.recorded, source: src, frames: x.frames, time_reference: x.time_reference });
            }
            src
        }));
    }
    let clips_of = |s: &mut Session, name: &str, pieces: &[Piece]| -> Vec<Clip> {
        let cut = |p: &Piece| {
            let src = recorder.get(p.file).copied().flatten()?;
            Some(Clip::audio(s.new_clip_id(), name, src, p.offset, p.at, p.len))
        };
        pieces.iter().filter_map(cut).collect()
    };
    let mut out = Vec::new();
    let mut playlists = Vec::new();
    if let Some(((last, pieces), earlier)) = takes.split_last() {
        if resumed && let Some(t) = s.track_mut(tid) {
            t.playlists.push(soundcraft_model::Playlist::new(crate::cmd::more_util::new_playlist_name(t)));
            let last = t.playlists.len() - 1;
            crate::cmd::more_util::activate_playlist(s, tid, last);
        }
        let clips = clips_of(s, last, pieces);
        out.extend(place_take_clips(s, tid, clips, locks));
        if new_playlists {
            for (name, pieces) in earlier {
                playlists.push(clips_of(s, name, pieces));
            }
        }
    }
    PlacedTake {
        clips: out,
        write_errors: problems,
        loop_takes: takes.len(),
        take_sources,
        recorder_sources: recorder.into_iter().flatten().collect(),
        playlists,
        placed,
        ..PlacedTake::default()
    }
}

/// `path`, a take file at the session's rate `hz`, played from disk, when it holds enough to
/// stream and may be read.
fn streamed_take(path: &Path, hz: u32) -> Option<Arc<SourceAudio>> {
    crate::file_access::check_read(path).ok()?;
    super::session::stream_file(path, hz, super::session::stream_min_samples(), None).ok().flatten()
}

/// What [`publish_loop_take`] writes: file `part` of take `number` of the one recorded as `wave`, named `name`.
#[cfg(any(unix, windows))]
fn loop_take_wave(
    folder: &Path,
    wave: &craft_media_catalog::ManagedWave,
    (number, part): (usize, usize),
    name: &str,
) -> craft_media_catalog::ManagedWave {
    let own = wave.part(number).part(part);
    // Its file is named as the take is: a capture's name holds an identity and a stem, so the
    // stem is swapped there.
    let capture_path = own.capture_path(folder);
    capture_path
        .file_name()
        .and_then(OsStr::to_str)
        .and_then(|file| file.strip_suffix(&format!("{}.wav", own.stem())))
        .and_then(|identity| craft_media_catalog::ManagedWave::from_capture(&folder.join(format!("{identity}{name}.wav"))))
        .unwrap_or(own)
}

/// Write a loop take into Media Folder `folder` as a recording: file `part` of take `number` of
/// the one recorded as `wave`, named `name`. Its identity follows from those, so placing the same
/// recording again (recovery after a crash) reuses the file. Returns the link to it.
#[cfg(any(unix, windows))]
fn publish_loop_take(
    folder: &Path,
    wave: &craft_media_catalog::ManagedWave,
    (number, part): (usize, usize),
    name: &str,
    buf: &AudioBuffer,
    stamp: craft_audio::BwfInfo,
) -> Result<Link, EngineError> {
    let named = loop_take_wave(folder, wave, (number, part), name);
    let path = named.path(folder);
    Link::storable(&path)?;
    crate::file_access::check_write(&path).map_err(EngineError::Io)?;
    let pending = named.prepare(folder, buf, stamp, None).map_err(|err| EngineError::Io(err.to_string()))?;
    let link = Link::to_wave(pending.output())?;
    pending.publish().map_err(|err| EngineError::Io(err.to_string()))?;
    Ok(link)
}

/// Write a loop take's audio as `<name>.wav` in `dir` (32-bit float, as a save writes audio), never
/// over another file: an existing one is used only if it holds these very samples (a recovered
/// recording placed again). Returns the file's path.
fn write_take_audio(dir: &Path, name: &str, buf: &AudioBuffer) -> Result<String, EngineError> {
    let (file, _) = super::store_wav(dir, name, buf, &|_| false, &mut |_, _| ())?;
    Ok(dir.join(file).to_string_lossy().into_owned())
}

/// What a take of `len` samples keeps, as (pass index, span of the take, timeline start of that
/// span). The take's first sample belongs `shift` samples before `start` (after it when negative).
/// Without `pass` the take is one span, cut to `selection` (a punch), or to `start` onwards when it
/// began early. With `pass` (loop recording), passes start at the selection, after any pre-roll;
/// each complete pass is kept, and a partial final pass only past its midpoint (of any length when
/// the pass was cut off, `ended`). The first pass is
/// short at its front when capture began late, and passes that ended before capture began are
/// skipped: at most 1000 are kept from the first one it reached. An empty selection (a pass stopped
/// before it) keeps nothing. The take's files keep all the audio.
fn kept_spans(
    start: Samples,
    shift: Samples,
    len: Samples,
    pass: Option<Samples>,
    selection: Option<Range>,
    ended: Ended,
) -> Vec<(Samples, Range, Samples)> {
    let origin = start.saturating_sub(shift);
    let audio = Range::new(origin, origin.saturating_add(len));
    let span = |on: Range| Range::new(on.start.saturating_sub(origin), on.end.saturating_sub(origin));
    let Some(pass) = pass.filter(|p| *p > 0) else {
        let crop = selection.or_else(|| (shift > 0).then(|| Range::new(start, Samples::MAX)));
        let on = crop.map_or(Some(audio), |c| audio.intersect(&c)).filter(|r| !r.is_empty());
        return on.map(|on| (0, span(on), on.start)).into_iter().collect();
    };
    if selection.is_some_and(|range| range.is_empty()) {
        return Vec::new();
    }
    let loop_start = selection.map_or(start, |range| range.start);
    // Passes that ended before the take's first sample hold nothing and don't count to the limit.
    let first = origin.saturating_sub(loop_start).max(0) / pass;
    let mut kept = Vec::new();
    for index in first..first.saturating_add(1_000) {
        let Some(elapsed) = pass.checked_mul(index) else { break };
        let from = loop_start.saturating_add(elapsed);
        let least = if ended == Ended::Stopped { pass / 2 } else { 0 };
        if audio.end.saturating_sub(from) <= least {
            break;
        }
        if let Some(on) = audio.intersect(&Range::new(from, from.saturating_add(pass))) {
            let clip_start = on.start.saturating_sub(elapsed);
            let trim = clip_start.saturating_neg().max(0);
            if on.len() > trim {
                kept.push((index, span(Range::new(on.start.saturating_add(trim), on.end)), clip_start.max(0)));
            }
        }
    }
    kept
}

/// Where a take recording from `start` shows while it holds `len` samples, as it would be placed
/// without device timing or the record offset (the placement offset is applied when the take is
/// finished): just the pass under way when loop recording in passes of `pass` (which start at the
/// selection `punch`, after any pre-roll), within the `punch` range otherwise.
/// Returns the timeline position of its first sample and the span it covers.
pub fn live_span(start: Samples, pass: Option<Samples>, punch: Option<Range>, len: Samples) -> Option<(Samples, Range)> {
    let loop_start = punch.map_or(start, |range| range.start);
    let elapsed = start.saturating_add(len).saturating_sub(loop_start).max(0);
    let wrapped = pass.filter(|p| *p > 0).map_or(0, |p| elapsed / p * p);
    let origin = start.saturating_sub(wrapped);
    let span = Range::new(origin, origin.saturating_add(len));
    let range = punch.unwrap_or_else(|| Range::new(if pass.is_some() { loop_start.max(0) } else { 0 }, span.end.max(0)));
    Some((origin, span.intersect(&range)?))
}

/// [`live_span`] for a take placed with a measured `lead` (the take's first sample precedes `start` by
/// that much, or follows it when negative): just the pass under way when loop recording in passes of
/// `pass` that start at `start`, within the `punch` range. `lead` is [`Recording::placement_offset`],
/// plus any pre-roll when `start` is a loop's start rather than the record start.
/// Returns the timeline position of its first captured sample and the span it covers.
pub fn live_span_placed(start: Samples, lead: Samples, pass: Option<Samples>, punch: Option<Range>, len: Samples) -> Option<(Samples, Range)> {
    let pass = pass.filter(|p| *p > 0);
    let skip = lead.clamp(0, len.max(0));
    let delay = lead.saturating_neg().max(0);
    let delay = pass.map_or(delay, |p| delay % p);
    // How far the placed frames reach from `start`, counting the late start of the first pass.
    let reach = len.saturating_sub(skip).saturating_add(delay);
    let pass_start = start.saturating_sub(pass.map_or(0, |p| reach / p * p));
    let span = Range::new(start.max(pass_start.saturating_add(delay)), pass_start.saturating_add(reach));
    Some((pass_start.saturating_add(delay).saturating_sub(skip), span.intersect(&punch.unwrap_or(span))?))
}

#[cfg(test)]
mod record_tests {
    use super::super::{plan_takes, track_beyond_input};
    use super::*;
    use serde_json::json;

    #[test]
    fn a_take_that_began_before_playback_is_moved_earlier_and_cut_at_the_start() {
        // Capture began 128 samples before the sample at 1_000 was heard: the take's sample 128
        // belongs at 1_000, and what came before the start is not placed.
        assert_eq!(kept_spans(1_000, 128, 480, None, None, Ended::Stopped), [(0, Range::new(128, 480), 1_000)]);
        // Without an offset the whole take starts at `start`, as before.
        assert_eq!(kept_spans(1_000, 0, 480, None, None, Ended::Stopped), [(0, Range::new(0, 480), 1_000)]);
        // Capture that began after that moment places the whole take later.
        assert_eq!(kept_spans(1_000, -64, 480, None, None, Ended::Stopped), [(0, Range::new(0, 480), 1_064)]);
    }

    #[test]
    fn a_punch_cuts_the_moved_take_on_the_timeline() {
        // The take covers 872..1_352 on the timeline; the punch keeps 1_100..1_200 of it.
        let punch = Some(Range::new(1_100, 1_200));
        assert_eq!(kept_spans(1_000, 128, 480, None, punch, Ended::Stopped), [(0, Range::new(228, 328), 1_100)]);
        // A punch the moved take does not reach keeps nothing.
        assert_eq!(kept_spans(1_000, 128, 100, None, punch, Ended::Stopped), []);
    }

    #[test]
    fn a_take_may_begin_before_the_session_start_and_is_cut_at_the_record_start() {
        assert_eq!(kept_spans(50, 128, 480, None, None, Ended::Stopped), [(0, Range::new(128, 480), 50)]);
    }

    #[test]
    fn loop_passes_follow_the_moved_take() {
        // Passes of 400 from 1_000; the take's sample 100 is the loop start.
        let passes = kept_spans(1_000, 100, 1_300, Some(400), None, Ended::Stopped);
        assert_eq!(passes, [(0, Range::new(100, 500), 1_000), (1, Range::new(500, 900), 1_000), (2, Range::new(900, 1_300), 1_000)]);
        // A last pass that doesn't get past its middle is dropped, as without an offset.
        assert_eq!(kept_spans(1_000, 100, 1_500, Some(400), None, Ended::Stopped).len(), 3);
        assert_eq!(kept_spans(1_000, 100, 1_501, Some(400), None, Ended::Stopped).len(), 4);
        // Capture that began late leaves the first pass short at its front.
        assert_eq!(kept_spans(1_000, -40, 800, Some(400), None, Ended::Stopped)[0], (0, Range::new(0, 360), 1_040));
    }

    #[test]
    fn loop_passes_of_a_moved_take_start_at_the_loop_after_the_pre_roll() {
        // Pre-roll from 700, the loop 1_000..1_400; the take's sample 100 was played at 700.
        let selection = Some(Range::new(1_000, 1_400));
        let passes = kept_spans(700, 100, 1_200, Some(400), selection, Ended::Stopped);
        assert_eq!(passes, [(0, Range::new(400, 800), 1_000), (1, Range::new(800, 1_200), 1_000)]);
        // Capture that began 350 samples late missed the front of the first pass.
        assert_eq!(kept_spans(700, -350, 350, Some(400), selection, Ended::Stopped), [(0, Range::new(0, 350), 1_050)]);
        // Stopped in the pre-roll: the range is cut to nothing, whatever the offset moves into it.
        assert_eq!(kept_spans(700, -900, 1_200, Some(400), Some(Range::new(1_000, 1_000)), Ended::Stopped), []);
    }

    #[test]
    fn the_pass_limit_counts_from_the_first_pass_that_reaches_the_take() {
        // A 65-sample loop and capture 96 000 samples late (record offset at its limit, no device
        // timing): the first 1476 rounds end before the take's first sample. The 1000-pass limit
        // counts from the round the take reaches, so the take is still placed.
        let passes = kept_spans(0, -96_000, 650, Some(65), None, Ended::Stopped);
        assert_eq!(passes.first(), Some(&(1_476, Range::new(0, 5), 60)));
        assert_eq!(passes.len(), 11);
        assert_eq!(passes.last().map(|p| p.1), Some(Range::new(590, 650)));
    }

    #[test]
    fn capture_that_began_over_a_pass_late_keeps_its_first_pass_on_the_playlist_in_use() {
        // Passes of 400 from 1_000, capture 500 samples late: pass 0 holds nothing, pass 1 is the
        // take's first 300 samples and pass 2 the rest.
        assert_eq!(kept_spans(1_000, -500, 700, Some(400), None, Ended::Stopped), [(1, Range::new(0, 300), 1_100), (2, Range::new(300, 700), 1_000)]);
        let dir = std::env::temp_dir().join(format!("soundcraft-late-loop-take-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = dir.join("Audio Files/Vox_01.wav");
        write_take(&take, 700);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = Recording {
            start: 1_000,
            pass: Some(400),
            punch: None,
            placement_offset: -500,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        let t = |n: &str, start, len, at| (n.to_string(), start, len, at);
        assert_eq!(passes(&e, vox), [vec![t("Vox_01-02", 1_000, 400, 300)]], "the last take is on the playlist in use");
        let takes: Vec<_> = loop_takes(&e, "Vox_01").into_iter().map(|(n, a)| (n, a.len())).collect();
        assert_eq!(takes, [("Vox_01-01".to_string(), 300), ("Vox_01-02".to_string(), 400)], "the short first pass is a take of its own");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file in a folder that can't be searched any more is still there: it is reported, not
    /// passed over as missing. One that is gone already is passed over.
    #[cfg(unix)]
    #[test]
    fn a_take_file_that_cannot_be_reached_is_reported_not_passed_over() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Takes");
        std::fs::create_dir(&folder).unwrap();
        let take = folder.join("Vox_01.wav");
        std::fs::write(&take, b"RIFF").unwrap();
        let e = Engine::default();
        assert!(delete_takes(&e, &[folder.join("gone.wav")]).is_empty(), "a file that is gone is not a failure");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o600)).unwrap();
        // Root reaches it all the same: then there is nothing to test here.
        let reachable = std::fs::metadata(&take).is_ok();
        let left = if reachable { Vec::new() } else { delete_takes(&e, std::slice::from_ref(&take)) };
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        if reachable {
            return;
        }
        assert!(take.exists());
        assert!(left.len() == 1 && left[0].contains("Vox_01.wav"), "{left:?}");
    }

    fn armed(e: &mut Engine, name: &str, format: &str, input: &str) -> TrackId {
        let id = e.execute("track.new", &json!({"name": name, "format": format})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("track.input", &json!({"tracks": [id], "input": input, "create_bus": true})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        TrackId(id)
    }

    fn write_take(path: &Path, frames: usize) {
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    fn record_allocated_take(e: &mut Engine, track: TrackId, temporary: &Path, pass: Option<Samples>, frames: usize) -> PathBuf {
        let path = plan_takes(e, temporary, 1).unwrap()[0].2.clone();
        let plan = Recording {
            start: 0,
            pass,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: path.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        super::super::bind_take_destinations(e, &plan.takes, temporary);
        write_take(&path, frames);
        let result = finish_recording(e, &plan, vec![(track, path.clone())]);
        assert!(!result.clips.is_empty() && result.load_errors.is_empty() && result.write_errors.is_empty(), "{result:?}");
        path
    }

    #[test]
    fn allocated_take_inside_session_survives_move_and_detached_copy() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join("Film");
        let song = first.join("Song.scraft");
        let copy = temp.path().join("Copy/Song.scraft");
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path": "Reel 1"})).unwrap();
        save_session(&mut e, song.to_str().unwrap()).unwrap();
        let take = record_allocated_take(&mut e, track, temp.path(), None, 480);
        assert_eq!(take, first.join("Reel 1/Vox_01.wav"));
        assert_eq!(e.session().sources[0].path, "Reel 1/Vox_01.wav");
        assert!(!super::super::linked(&e.session().sources[0]));
        assert_eq!(save_session(&mut e, song.to_str().unwrap()).unwrap(), 0);
        assert!(!first.join("Audio Files").exists());
        let (_, warnings) = super::super::session::save_session_copy(&mut e, copy.to_str().unwrap()).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let moved = temp.path().join("Moved");
        std::fs::rename(&first, &moved).unwrap();
        for saved in [copy, moved.join("Song.scraft")] {
            let mut reopened = Engine::default();
            assert!(super::super::open_session(&mut reopened, &saved).unwrap().is_empty());
            assert_eq!(reopened.session().pool.get(reopened.session().sources[0].id).unwrap().buffer.frames(), 480);
        }
    }

    #[cfg(unix)]
    #[test]
    fn allocated_symlink_outside_session_remains_external() {
        let temp = tempfile::tempdir().unwrap();
        let session = temp.path().join("Session");
        let target = temp.path().join("External");
        std::fs::create_dir_all(&session).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        std::os::unix::fs::symlink(&target, session.join("Linked")).unwrap();
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path": "Linked"})).unwrap();
        let song = session.join("Song.scraft");
        save_session(&mut e, song.to_str().unwrap()).unwrap();
        record_allocated_take(&mut e, track, temp.path(), None, 48);
        assert!(super::super::linked(&e.session().sources[0]));
        assert!(target.join("Vox_01.wav").is_file());
    }

    #[test]
    fn numbered_loop_takes_stay_in_external_allocation() {
        let temp = tempfile::tempdir().unwrap();
        let drive = temp.path().join("Drive");
        std::fs::create_dir_all(&drive).unwrap();
        let song = temp.path().join("Session/Song.scraft");
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path": drive})).unwrap();
        save_session(&mut e, song.to_str().unwrap()).unwrap();
        record_allocated_take(&mut e, track, temp.path(), Some(400), 1200);
        assert_eq!(e.session().sources.len(), 4);
        assert!(e.session().sources.iter().all(|src| super::super::linked(src) && Path::new(&src.path).starts_with(&drive)));
        for name in ["Vox_01.wav", "Vox_01-01.wav", "Vox_01-02.wav", "Vox_01-03.wav"] {
            assert!(drive.join(name).is_file(), "{name}");
        }
        assert_eq!(save_session(&mut e, song.to_str().unwrap()).unwrap(), 0);
        assert!(!song.parent().unwrap().join("Audio Files").exists());
    }

    #[test]
    fn recording_folder_changes_survive_undo_and_redo() {
        for per_track in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let drive = temp.path().join("Drive");
            std::fs::create_dir_all(&drive).unwrap();
            let mut e = Engine::default();
            let track = armed(&mut e, "Vox", "mono", "In 1");
            save_session(&mut e, temp.path().join("Song.scraft").to_str().unwrap()).unwrap();
            record_allocated_take(&mut e, track, temp.path(), None, 48);
            let mut params = json!({"path": drive});
            if per_track {
                params["track"] = json!(track.0);
            }
            e.execute("setup.disk_allocation", &params).unwrap();
            assert!(e.undo());
            assert_eq!(super::super::allocation(e.session(), track).as_deref(), Some(drive.as_path()));
            assert!(e.redo());
            assert_eq!(super::super::allocation(e.session(), track).as_deref(), Some(drive.as_path()));
        }
    }

    #[test]
    fn freed_track_id_does_not_inherit_recording_folder() {
        let temp = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let first = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"track":first.0,"path":temp.path()})).unwrap();
        while e.undo() {}
        let new = armed(&mut e, "Gtr", "mono", "In 1");
        assert_eq!(new, first);
        assert!(super::super::allocation(e.session(), new).is_none());
    }

    /// A take file already gone is not a failure; one that can't be looked at is reported, not taken for gone.
    #[test]
    fn deleting_takes_ignores_only_what_is_gone() {
        let dir = std::env::temp_dir().join(format!("soundcraft-delete-takes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let e = Engine::default();
        let (kept, gone) = (dir.join("kept.wav"), dir.join("gone.wav"));
        write_take(&kept, 10);
        assert!(delete_takes(&e, &[kept.clone(), gone]).is_empty(), "a missing file is not an error");
        assert!(!kept.exists());
        // Below a file, not a folder: not "not found", whoever runs the test.
        #[cfg(unix)]
        {
            write_take(&kept, 10);
            let left = delete_takes(&e, &[kept.join("take.wav")]);
            assert_eq!(left.len(), 1, "{left:?}");
            assert!(left[0].contains("take.wav"), "{left:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A replacement input (a fallback) must be refused for a track on a channel it does not have,
    /// and so does `plan_takes` for any other input.
    #[test]
    fn a_track_on_a_channel_the_input_lacks_is_found() {
        let mut e = Engine::default();
        assert_eq!(track_beyond_input(&e, 1), None, "no track is armed");
        let vox = armed(&mut e, "Vox", "mono", "In 3");
        assert!(plan_takes(&e, &std::env::temp_dir(), 1).is_err(), "refused, not recorded from another channel");
        assert_eq!(track_beyond_input(&e, 1), Some(("Vox".to_string(), 3)));
        assert_eq!(track_beyond_input(&e, 2), Some(("Vox".to_string(), 3)));
        assert_eq!(track_beyond_input(&e, 3), None, "exactly the channels it needs");
        // A stereo track on In 2-3 needs three channels too.
        e.execute("mix.record_arm", &json!({"tracks": [vox.0], "value": false})).unwrap();
        armed(&mut e, "Gtr", "stereo", "In 2-3");
        assert_eq!(track_beyond_input(&e, 2), Some(("Gtr".to_string(), 3)));
        assert_eq!(track_beyond_input(&e, 3), None);
        // A track with no input records silence and needs no channel.
        let silent = armed(&mut e, "Quiet", "mono", "In 1");
        let gtr = e.session().tracks[1].id;
        e.execute("mix.record_arm", &json!({"tracks": [gtr.0], "value": false})).unwrap();
        e.execute("track.input", &json!({"tracks": [silent.0], "input": "none"})).unwrap();
        armed(&mut e, "Print", "stereo", "Mix");
        assert_eq!(track_beyond_input(&e, 1), None);
    }

    #[test]
    fn disk_allocation_routes_distinct_takes_and_survives_session_save() {
        let dir = std::env::temp_dir().join(format!("soundcraft-allocation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let drive_a = dir.join("drive-a");
        let drive_b = dir.join("drive-b");
        std::fs::create_dir_all(&drive_a).unwrap();
        std::fs::create_dir_all(&drive_b).unwrap();
        let mut e = Engine::default();
        let a = armed(&mut e, "A", "mono", "In 1");
        let b = armed(&mut e, "B", "mono", "In 2");
        e.execute("setup.disk_allocation", &json!({"path": drive_a})).unwrap();
        e.execute("setup.disk_allocation", &json!({"track": b.0, "path": drive_b})).unwrap();
        let session = dir.join("session/Song.scraft");
        save_session(&mut e, &session.to_string_lossy()).unwrap();
        let mut reopened = Engine::default();
        super::super::open_session(&mut reopened, &session).unwrap();
        // Record enable is deliberately runtime-only. Re-arm without changing
        // the persisted input routes or either recording destination.
        assert!(plan_takes(&reopened, &dir, 2).unwrap().is_empty());
        reopened.execute("mix.record_arm", &json!({"tracks":[a.0,b.0],"value":true})).unwrap();
        let takes = plan_takes(&reopened, &dir.join("unsaved"), 2).unwrap();
        assert_eq!(takes, vec![(a, TakePlan::Input(vec![0]), drive_a.join("A_01.wav")), (b, TakePlan::Input(vec![1]), drive_b.join("B_01.wav"))]);
        for (index, (_, _, path)) in takes.iter().enumerate() {
            write_take(path, 48 * (index + 1));
        }
        let armed_files: Vec<_> =
            takes.iter().map(|(track, _, path)| Take { track: *track, path: path.clone(), channels: 1, bus: false, input_offset: 0 }).collect();
        super::super::bind_take_destinations(&mut reopened, &armed_files, &dir);
        reopened.execute("setup.disk_allocation", &json!({"path":null})).unwrap();
        let clips = add_recording(&mut reopened, 96, takes.iter().map(|(id, _, path)| (*id, path.clone())).collect(), None);
        assert_eq!(clips.len(), 2);
        assert_eq!(reopened.session().sources.iter().map(|s| s.frames).collect::<Vec<_>>(), vec![48, 96]);
        save_session(&mut reopened, &session.to_string_lossy()).unwrap();
        let mut saved = Engine::default();
        assert!(super::super::open_session(&mut saved, &session).unwrap().is_empty());
        assert_eq!(PathBuf::from(&saved.session().sources[0].path), drive_a.join("A_01.wav"));
        assert!(drive_a.join("A_01.wav").is_file());
        assert!(drive_b.join("B_01.wav").is_file());
        assert!(!dir.join("session/Audio Files").exists());
        assert_eq!(plan_takes(&reopened, &dir, 2).unwrap()[0].2, dir.join("session/Audio Files/A_03.wav"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn disk_allocation_inherits_resolves_and_resets_without_shortening_paths() {
        let mut e = Engine::default();
        let id = armed(&mut e, "A", "mono", "In 1");
        let base = std::env::temp_dir().join("soundcraft-relative-allocation");
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join("Audio Files/A_01.wav"));
        let long_path = ["a".repeat(80), "b".repeat(80), "c".repeat(80)].join("/");
        e.execute("setup.disk_allocation", &json!({"path": long_path})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join(&long_path).join("A_01.wav"));
        e.execute("setup.disk_allocation", &json!({"track": id.0, "path": "Custom Takes"})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join("Custom Takes/A_01.wav"));
        e.execute("setup.disk_allocation", &json!({"track": id.0, "path": null})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join(&long_path).join("A_01.wav"));
        e.execute("setup.disk_allocation", &json!({"path": null})).unwrap();
        assert_eq!(plan_takes(&e, &base, 1).unwrap()[0].2, base.join("Audio Files/A_01.wav"));
        let before = e.session().clone();
        for path in [json!(true), json!("bad\u{0}path"), json!("x".repeat(32_769))] {
            assert!(e.execute("setup.disk_allocation", &json!({"path": path})).is_err());
            assert_eq!(e.session(), &before);
        }
        // Neither the root of the current drive nor a drive's working directory is a fixed destination.
        #[cfg(windows)]
        for path in ["/Volumes/Keys", "C:Takes"] {
            assert!(e.execute("setup.disk_allocation", &json!({"track": id.0, "path": path})).is_err());
            assert_eq!(e.session(), &before);
        }
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn disk_allocation_yields_to_a_media_folder_and_resets() {
        let root = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let id = armed(&mut e, "Vox", "mono", "In 1");
        let unavailable = root.path().join("Offline");
        e.execute("setup.disk_allocation", &json!({"path":unavailable})).unwrap();
        e.media_catalog.enabled = true;
        e.media_catalog.folders = vec![root.path().to_owned()];
        e.media_catalog.record_to = Some(root.path().to_owned());
        let plan = plan_takes(&e, root.path(), 1).unwrap();
        let path = take_into(&record_folder(&e).unwrap().unwrap(), &plan[0].2);
        assert_eq!(path.parent(), Some(root.path()));
        assert!(!unavailable.exists());
        e.media_catalog.enabled = false;
        assert!(plan_takes(&e, root.path(), 1).is_err());
        e.execute("setup.disk_allocation", &json!({"path":" "})).unwrap();
        let plan = plan_takes(&e, root.path(), 1).unwrap();
        super::super::prepare_take_folder(&e, id, &plan[0].2).unwrap();
        assert!(root.path().join("Audio Files").is_dir());
    }

    #[test]
    fn confined_allocation_checks_the_session_and_stays_bound_after_save_as() {
        let root = tempfile::tempdir().unwrap();
        let dest = root.path().join("Takes");
        std::fs::create_dir(&dest).unwrap();
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        e.path = Some(root.path().join("First.scraft").to_string_lossy().into_owned());
        let roots = crate::file_access::AutomationRoots::new(&[], &[root.path()]).unwrap();
        crate::file_access::confine(roots.as_ref(), || e.execute("setup.disk_allocation", &json!({"path":"Takes"}))).unwrap();
        e.path = Some(root.path().join("other/Second.scraft").to_string_lossy().into_owned());
        assert_eq!(plan_takes(&e, root.path(), 1).unwrap()[0].2, dest.join("Vox_01.wav"));
    }

    #[test]
    fn first_save_gathers_relative_allocations_out_of_temporary_storage() {
        for save_while_recording in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let mut e = Engine::default();
            let track = armed(&mut e, "Vox", "mono", "In 1");
            e.execute("setup.disk_allocation", &json!({"path":"Takes"})).unwrap();
            let path = plan_takes(&e, root.path(), 1).unwrap()[0].2.clone();
            let take = Take { track, path: path.clone(), channels: 1, bus: false, input_offset: 0 };
            super::super::bind_take_destinations(&mut e, &[take], root.path());
            write_take(&path, 48);
            if save_while_recording {
                save_session(&mut e, root.path().join("Saved/Song.scraft").to_str().unwrap()).unwrap();
            }
            assert_eq!(add_recording(&mut e, 0, vec![(track, path.clone())], None).len(), 1);
            let song = root.path().join("Saved/Song.scraft");
            save_session(&mut e, song.to_str().unwrap()).unwrap();
            std::fs::remove_file(path).unwrap();
            let mut saved = Engine::default();
            assert!(super::super::open_session(&mut saved, &song).unwrap().is_empty());
            assert_eq!(saved.session().sources[0].frames, 48);
        }
    }

    #[test]
    fn a_temporary_take_unreadable_at_stop_after_first_save_keeps_its_plan() {
        let root = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path":"Takes"})).unwrap();
        let path = plan_takes(&e, root.path(), 1).unwrap()[0].2.clone();
        let plan = Recording {
            start: 100,
            pass: None,
            new_playlists: false,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48000,
            takes: vec![Take { track, path: path.clone(), channels: 1, bus: false, input_offset: 0 }],
            placed: Vec::new(),
        };
        super::super::bind_take_destinations(&mut e, &plan.takes, root.path());
        save_session(&mut e, root.path().join("Saved/Song.scraft").to_str().unwrap()).unwrap();
        let (_, retry) = finish_recording_keeping(&mut e, &plan, vec![(track, path.clone())]);
        assert_eq!(retry.as_ref(), Some(&plan));
        write_take(&path, 48);
        let second = take_part(&path, 2);
        let parts = vec![(track, path.clone()), (track, second.clone())];
        let (placed, retry) = finish_recording_keeping(&mut e, &plan, parts.clone());
        assert!(placed.clips.is_empty() && e.session().sources.is_empty() && path.is_file());
        assert_eq!(retry.as_ref(), Some(&plan));
        write_take(&second, 24);
        let (placed, retry) = finish_recording_keeping(&mut e, &plan, parts);
        assert!(retry.is_none());
        assert_eq!(placed.clips.len(), 2);
        assert_eq!(e.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect::<Vec<_>>(), [(100, 48), (148, 24)]);
    }

    #[test]
    fn a_temporary_split_take_is_held_together_over_an_edit_locked_clip() {
        let root = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        let base = root.path().join("Audio Files/Base.wav");
        write_take(&base, 900);
        let locked = add_recording(&mut e, 0, vec![(track, base)], None)[0];
        e.execute("clip.edit_lock", &json!({"clips": [locked.0]})).unwrap();
        e.execute("setup.disk_allocation", &json!({"path": "Takes"})).unwrap();
        let first = plan_takes(&e, root.path(), 1).unwrap()[0].2.clone();
        let second = take_part(&first, 2);
        let plan = Recording {
            start: 100,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track, path: first.clone(), channels: 1, bus: false, input_offset: 37 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        super::super::bind_take_destinations(&mut e, &plan.takes, root.path());
        let parts = vec![(track, first.clone()), (track, second.clone())];
        write_take(&first, 48);
        let (_, retry) = finish_recording_keeping(&mut e, &plan, parts.clone());
        assert_eq!(retry.as_ref(), Some(&plan));
        assert!(e.locked_takes.held.is_empty());
        write_take(&second, 24);
        let (placed, retry) = finish_recording_keeping(&mut e, &plan, parts);
        assert!(retry.is_none() && placed.clips.is_empty());
        assert_eq!(e.session().track(track).unwrap().clips()[0].id, locked);
        let held = &e.locked_takes.held;
        assert_eq!(held.iter().map(|h| (h.clip.start, h.clip.length)).collect::<Vec<_>>(), [(137, 48), (185, 24)]);
        assert_eq!(held[0].take, held[1].take);
        assert!(held.iter().all(|h| e.session().source(h.clip.source().unwrap()).is_some()));
    }

    #[cfg(unix)]
    #[test]
    fn an_allocation_on_an_absent_mount_refuses_the_folder_left_behind() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("Drive");
        std::fs::create_dir(&folder).unwrap();
        let mut e = Engine::default();
        let track = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path": folder})).unwrap();
        let planned = plan_takes(&e, dir.path(), 1).unwrap();
        // The session last saw a volume mounted on this directory. The empty
        // directory itself is still writable, but now lives on its parent's disk.
        let flags = &mut e.session_mut().edit.flags;
        flags.retain(|f| !f.starts_with("disk.root.mount="));
        flags.insert(format!("disk.root.mount={}", folder.display()));
        let error = plan_takes(&e, dir.path(), 1).unwrap_err().to_string();
        assert!(error.contains("Vox") && error.contains("Drive"), "{error}");
        assert!(crate::io::prepare_take_folder(&e, track, &planned[0].2).is_err());
        assert!(std::fs::read_dir(&folder).unwrap().next().is_none());
        e.execute("setup.disk_allocation", &json!({"track":track.0,"path":folder})).unwrap();
        assert!(plan_takes(&e, dir.path(), 1).is_ok(), "a track override uses its own drive");
        e.execute("setup.disk_allocation", &json!({"track":track.0,"path":null})).unwrap();
        assert!(plan_takes(&e, dir.path(), 1).is_err());
        e.execute("setup.disk_allocation", &json!({"path":folder})).unwrap();
        assert!(plan_takes(&e, dir.path(), 1).is_ok(), "reselection accepts the current drive");
    }

    #[cfg(unix)]
    #[test]
    fn undo_and_redo_keep_the_mount_with_its_track_folder() {
        let root = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Vox", "kind": "audio"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("setup.disk_allocation", &json!({"track": id, "path": root.path()})).unwrap();
        // This folder used to be a mount point. Now it is on its parent's disk.
        let hint = format!("disk.track.{id}.mount=");
        e.session_mut().edit.flags.retain(|f| !f.starts_with(&hint));
        e.session_mut().edit.flags.insert(format!("{hint}{}", root.path().display()));

        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().track(TrackId(id)).is_none());
        assert!(!e.session().edit.flags.iter().any(|f| f.starts_with(&hint)), "a missing track left its mount in the session");
        e.execute("edit.redo", &json!({})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        assert!(plan_takes(&e, root.path(), 1).is_err(), "the restored track must still wait for its drive");
        e.execute("setup.disk_allocation", &json!({"track": id, "path": null})).unwrap();
        assert_eq!(plan_takes(&e, root.path(), 1).unwrap()[0].2, root.path().join("Audio Files/Vox_01.wav"));
    }

    #[test]
    fn a_missing_allocation_can_be_created_but_a_blocked_one_cannot_be_planned() {
        let root = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path": "Band/Takes"})).unwrap();
        let folder = root.path().join("Band/Takes");
        let first = plan_takes(&e, root.path(), 1).unwrap();
        assert_eq!(first[0].2, folder.join("Vox_01.wav"));
        assert!(!folder.exists(), "planning alone creates nothing");
        std::fs::write(root.path().join("Band"), b"keep").unwrap();
        // The parent may change between the scan and making the folder.
        let err = crate::io::prepare_take_folder(&e, first[0].0, &first[0].2).unwrap_err().to_string();
        assert!(err.contains("Vox") && err.contains(&folder.display().to_string()), "{err}");
        let err = plan_takes(&e, root.path(), 1).unwrap_err().to_string();
        assert!(err.contains("Vox") && err.contains(&folder.display().to_string()), "{err}");
        assert_eq!(std::fs::read(root.path().join("Band")).unwrap(), b"keep");
    }

    #[cfg(unix)]
    #[test]
    fn an_unlistable_allocation_cannot_hide_a_later_part_of_a_take() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Takes");
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        std::fs::create_dir(&folder).unwrap();
        e.execute("setup.disk_allocation", &json!({"path": folder})).unwrap();
        let part = folder.join("Vox_01-2.wav");
        std::fs::write(&part, b"keep").unwrap();
        // The first file could be made here, but its second part would fail mid-take.
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o300)).unwrap();
        let readable = std::fs::read_dir(&folder).is_ok();
        let plan = plan_takes(&e, root.path(), 1);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        if readable {
            // A privileged process can still see the part.
            assert_eq!(plan.unwrap()[0].2, folder.join("Vox_02.wav"));
        } else {
            let err = plan.unwrap_err().to_string();
            assert!(err.contains("Vox") && err.contains(&folder.display().to_string()), "{err}");
        }
        assert_eq!(plan_takes(&e, root.path(), 1).unwrap()[0].2, folder.join("Vox_02.wav"));
        assert!(!folder.join("Vox_01.wav").exists());
        assert_eq!(std::fs::read(part).unwrap(), b"keep");
    }

    #[test]
    fn only_the_selected_allocation_reserves_names_from_undo_and_redo() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("Takes");
        std::fs::create_dir(&folder).unwrap();
        let mut e = Engine { path: Some(root.path().join("Band.scraft").to_string_lossy().into_owned()), ..Default::default() };
        e.session_mut().folder = Some(root.path().to_path_buf());
        armed(&mut e, "Vox", "mono", "In 1");
        e.execute("setup.disk_allocation", &json!({"path": "Takes"})).unwrap();
        let before = e.session_arc();
        let add = |s: &mut Session, path: &str| {
            add_source(s, "Vox", AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0]] }, Some(path), FileFormat::Wav);
        };
        for i in 1..=1_000 {
            add(e.session_mut(), &format!("Elsewhere/Vox_{i:02}.wav"));
        }
        add(e.session_mut(), "Takes/VOX_01.wav");
        add(e.session_mut(), &folder.join("Vox_02-2.wav").to_string_lossy());
        e.session_mut().sources.last_mut().unwrap().reference.external = true;
        e.push_undo("Import", before);
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().sources.is_empty());
        assert_eq!(plan_takes(&e, root.path(), 1).unwrap()[0].2, folder.join("Vox_03.wav"), "Redo can restore both missing files");
        e.execute("edit.redo", &json!({})).unwrap();
        let before = e.session_arc();
        e.session_mut().sources.clear();
        e.push_undo("Clear", before);
        assert_eq!(plan_takes(&e, root.path(), 1).unwrap()[0].2, folder.join("Vox_03.wav"), "Undo can restore both missing files");
        #[cfg(unix)]
        {
            let alias = root.path().join("Another name");
            std::os::unix::fs::symlink(&folder, &alias).unwrap();
            e.execute("setup.disk_allocation", &json!({"path": alias})).unwrap();
            assert_eq!(plan_takes(&e, root.path(), 1).unwrap()[0].2, alias.join("Vox_03.wav"));
        }
    }

    #[test]
    fn unavailable_allocated_folder_refuses_the_whole_recording_plan() {
        let dir = std::env::temp_dir().join(format!("soundcraft-offline-allocation-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Available", "mono", "In 1");
        let offline = armed(&mut e, "Offline", "mono", "In 2");
        e.execute("setup.disk_allocation", &json!({"track": offline.0, "path": dir})).unwrap();
        let error = plan_takes(&e, &dir.join("session"), 2).unwrap_err().to_string();
        assert!(error.contains("Offline") && error.contains("recording folder is unavailable"), "{error}");
        assert!(!dir.exists(), "planning must not recreate an unavailable allocated folder");
    }
    #[test]
    fn armed_tracks_get_new_take_files_used_in_place() {
        let dir = std::env::temp_dir().join(format!("soundcraft-takes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 2");
        let gtr = armed(&mut e, "Gtr", "stereo", "In 3-4");
        write_take(&dir.join("Audio Files/Vox_01.wav"), 10);
        let plan = plan_takes(&e, &dir, 4).unwrap();
        let input = |channels: &[usize]| TakePlan::Input(channels.to_vec());
        assert_eq!(plan, vec![(vox, input(&[1]), dir.join("Audio Files/Vox_02.wav")), (gtr, input(&[2, 3]), dir.join("Audio Files/Gtr_01.wav"))]);
        // In 3-4 on a 2-channel input is refused: it never records In 1-2 again (#1942).
        let refused = |channels| match plan_takes(&e, &dir, channels) {
            Err(crate::EngineError::MissingInput(m)) => (m.track, m.missing, m.available),
            other => panic!("{other:?}"),
        };
        assert_eq!(refused(2), ("Gtr".into(), vec![2, 3], 2));
        assert_eq!(refused(3).1, vec![3], "only the channel beyond the input");

        let session = dir.join("Song.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        write_take(&plan[0].2, 4_800);
        let clips = add_recording(&mut e, 96_000, vec![(vox, plan[0].2.clone())], None);
        let clip = e.session().find_clip(clips[0]).unwrap().1.clone();
        assert_eq!((clip.start, clip.length), (96_000, 4_800));
        assert_eq!(save_session(&mut e, &session).unwrap(), 0);
        let src = e.session().sources.last().unwrap().clone();
        assert_eq!((src.name.as_str(), src.path.as_str(), src.unsaved, src.frames), ("Vox_02", "Audio Files/Vox_02.wav", false, 4_800));
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.session().find_clip(clips[0]).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What each record-enabled audio track is to record.
    fn planned(e: &Engine) -> Vec<(TrackId, TakePlan)> {
        plan_takes(e, Path::new("."), 2).unwrap().into_iter().map(|(track, from, _)| (track, from)).collect()
    }

    /// The bus called `name`.
    fn bus(e: &Engine, name: &str) -> BusId {
        e.session().busses.iter().find(|b| b.name == name).unwrap().id
    }

    /// A stereo track for each of `kinds`, `Vox` first, which records the bus `Mix`. Each gets its input and its output.
    fn routed(kinds: &[(&str, &str, &str)]) -> (Engine, TrackId) {
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "stereo", "Mix");
        for (n, (kind, input, output)) in kinds.iter().enumerate() {
            let id = e.execute("track.new", &json!({"name": format!("T{n}"), "kind": kind, "format": "stereo"})).unwrap()["tracks"][0].clone();
            e.execute("track.input", &json!({"tracks": [id], "input": input, "create_bus": true})).unwrap();
            e.execute("track.output", &json!({"tracks": [id], "output": output, "create_bus": true})).unwrap();
        }
        (e, vox)
    }

    #[test]
    fn a_device_offset_moves_only_the_input_in_a_mixed_pass() {
        let dir = tempfile::tempdir().unwrap();
        let mut e = Engine::default();
        let mic = armed(&mut e, "Mic", "mono", "In 1");
        let print = armed(&mut e, "Print", "mono", "Mix");
        let takes = [(mic, "Mic.wav", false), (print, "Print.wav", true)]
            .into_iter()
            .map(|(track, name, bus)| {
                let path = dir.path().join(name);
                write_take(&path, 1_000);
                Take { track, path, channels: 1, bus, input_offset: 0 }
            })
            .collect();
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: None,
            placement_offset: 100,
            record_offset: 50,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        let files = plan.takes.iter().map(|t| (t.track, t.path.clone())).collect();
        finish_recording(&mut e, &plan, files);
        let placed = |track| {
            let clip = &e.session().track(track).unwrap().clips()[0];
            (clip.start, clip.length, clip.source_offset())
        };
        assert_eq!(placed(mic), (1_000, 900, 100));
        assert_eq!(placed(print), (1_000, 1_000, 0));
    }

    /// It recorded hardware input 1.
    #[test]
    fn a_track_whose_input_is_a_bus_records_that_bus_in_its_own_format() {
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "stereo", "Mix");
        let mono = armed(&mut e, "Mono", "mono", "Mix");
        let mic = armed(&mut e, "Mic", "mono", "In 2");
        let mix = bus(&e, "Mix");
        let takes =
            [(vox, TakePlan::Bus(mix, ChannelFormat::Stereo)), (mono, TakePlan::Bus(mix, ChannelFormat::Mono)), (mic, TakePlan::Input(vec![1]))];
        assert_eq!(planned(&e), takes);
        assert_eq!(takes.map(|(_, from)| from.channels()), [2, 1, 1]);
        assert_eq!(TakePlan::Bus(mix, ChannelFormat::Ambisonics(8)).channels(), soundcraft_mix::MAX_CHANNELS, "as many as the mixer makes");
    }

    /// Only a damaged session has such an input: deleting a bus takes its tracks off it.
    #[test]
    fn a_track_whose_input_bus_is_gone_records_no_input() {
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "stereo", "Mix");
        e.session_mut().busses.clear();
        assert_eq!(planned(&e), [(vox, TakePlan::Input(vec![crate::no_input::NO_INPUT_CHANNEL; 2]))]);
    }

    /// Its take would hold the track itself, however many tracks its sound passes on the way.
    #[test]
    fn a_track_that_leads_back_into_the_bus_it_records_gets_no_take() {
        let ways: [&[(&str, &str, &str)]; 4] =
            [&[], &[("aux", "Back", "Mix")], &[("aux", "Back", "Further"), ("folder", "Further", "Mix")], &[("audio", "Back", "Mix")]];
        for way in ways {
            let (mut e, vox) = routed(way);
            let mic = armed(&mut e, "Mic", "mono", "In 1");
            assert_eq!(planned(&e).len(), 2, "{way:?}: its output is the main output so far");
            assert_eq!(refused_takes(e.session()), [""; 0], "{way:?}");
            let back = if way.is_empty() { "Mix" } else { "Back" };
            e.execute("track.output", &json!({"tracks": [vox.0], "output": back})).unwrap();
            assert_eq!(planned(&e), [(mic, TakePlan::Input(vec![0]))], "{way:?}: the other track is still recorded");
            assert_eq!(refused_takes(e.session()), ["“Vox” can't record “Mix”: its output or a send leads back into that bus"], "{way:?}");
        }
    }

    #[test]
    fn a_track_with_a_send_into_the_bus_it_records_gets_no_take() {
        let (mut e, vox) = routed(&[]);
        e.execute("mix.send", &json!({"tracks": [vox.0], "slot": 3, "bus": "Mix"})).unwrap();
        assert_eq!(planned(&e), []);
        assert_eq!(refused_takes(e.session()).len(), 1);
    }

    /// Two tracks may record one bus, and what a track records may go on to another bus.
    #[test]
    fn a_track_that_only_shares_busses_with_others_is_recorded() {
        let (mut e, vox) = routed(&[("audio", "In 1", "Mix"), ("aux", "Next", "main")]);
        e.execute("track.output", &json!({"tracks": [vox.0], "output": "Next"})).unwrap();
        let other = armed(&mut e, "Other", "stereo", "Mix");
        let mix = TakePlan::Bus(bus(&e, "Mix"), ChannelFormat::Stereo);
        assert_eq!(planned(&e), [(vox, mix.clone()), (other, mix)]);
        assert_eq!(refused_takes(e.session()), [""; 0]);
    }

    /// A new stereo track, armed with the input it gets by itself, records a one-channel microphone
    /// (a laptop's, many USB ones) on both its channels.
    #[test]
    fn a_stereo_track_records_a_one_channel_microphone() {
        let mut e = Engine::default();
        let id = e.execute("track.new", &json!({"name": "Vox", "format": "stereo"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [id], "value": true})).unwrap();
        let plan = plan_takes(&e, &std::env::temp_dir().join("soundcraft-one-channel"), 1).unwrap();
        assert_eq!(plan[0].1, TakePlan::Input(vec![0, 0]));
    }

    /// The samples [`write_take`] writes into a file of `frames`.
    fn ramp(frames: usize) -> Vec<f32> {
        (0..frames).map(|i| i as f32 / frames as f32 - 0.5).collect()
    }

    /// The loop takes in the Clip List: each take's own entry, by name, with its audio.
    fn loop_takes(e: &Engine, take: &str) -> Vec<(String, Vec<f32>)> {
        let s = e.session();
        let prefix = format!("{take}-");
        s.sources
            .iter()
            .filter(|x| x.name.strip_prefix(&prefix).is_some_and(|n| n.len() == 2 && n.bytes().all(|b| b.is_ascii_digit())))
            .map(|x| (x.name.clone(), s.pool.get(x.id).map(|a| a.buffer.channels[0].clone()).unwrap_or_default()))
            .collect()
    }

    /// The session file holds a take only once it is saved after the take was placed.
    #[test]
    fn a_recording_is_unsaved_until_the_session_is_saved_with_it() {
        let dir = std::env::temp_dir().join(format!("soundcraft-unsaved-take-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let session = dir.join("Song.scraft").to_string_lossy().into_owned();
        std::fs::create_dir_all(&dir).unwrap();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        e.execute("mix.mute", &json!({"tracks": [vox.0]})).unwrap();
        assert!(!e.has_unsaved_recording(), "another change isn't a recording");

        let take = dir.join("Audio Files/Vox_01.wav");
        write_take(&take, 4_800);
        add_recording(&mut e, 0, vec![(vox, take)], None);
        assert!(e.has_unsaved_recording());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(!e.has_unsaved_recording(), "undone, there is no take to lose");
        e.execute("edit.redo", &json!({})).unwrap();
        assert!(e.has_unsaved_recording());
        save_session(&mut e, &session).unwrap();
        assert!(!e.has_unsaved_recording());
        e.execute("mix.mute", &json!({"tracks": [vox.0]})).unwrap();
        assert!(e.is_dirty() && !e.has_unsaved_recording(), "a later change leaves the saved take alone");

        // Saved without the take, which Undo then brings back.
        let sources: Vec<u64> = e.session().sources.iter().map(|s| s.id.0).collect();
        e.execute("clip.clear", &json!({"sources": sources, "with_clips": true})).unwrap();
        save_session(&mut e, &session).unwrap();
        assert!(!e.has_unsaved_recording());
        e.execute("edit.undo", &json!({})).unwrap();
        assert!(e.has_unsaved_recording(), "the file was saved without it");
        save_session(&mut e, &session).unwrap();
        assert!(!e.has_unsaved_recording());

        // Undo takes back the ids too, and the next take gets them again.
        while !e.session().sources.is_empty() {
            assert!(e.undo());
        }
        let next = dir.join("Audio Files/Vox_02.wav");
        write_take(&next, 4_800);
        add_recording(&mut e, 0, vec![(vox, next)], None);
        assert!(e.has_unsaved_recording(), "taken for the one saved before");
        assert!(e.undo());
        e.execute("file.import_audio", &json!({"path": dir.join("Audio Files/Vox_01.wav")})).unwrap();
        assert!(e.is_dirty() && !e.has_unsaved_recording(), "an import isn't a recording");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loop_take_becomes_one_numbered_take_per_pass_and_autosaves_in_place() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-{}", std::process::id()));
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 1_050);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        assert_eq!(add_recording(&mut e, 1_000, vec![(vox, path.clone())], Some(400)).len(), 1, "only the last take is on the track");
        assert_eq!(save_copy(&e, &dir.join("Untitled.scraft").to_string_lossy()).unwrap(), 0);
        let t = e.session().track(vox).unwrap();
        assert_eq!((t.playlists.len(), t.active_playlist), (1, 0), "no playlist is added");
        assert_eq!(passes(&e, vox), [vec![("Vox_01-03".to_string(), 1_000, 250, 800)]]);
        let takes: Vec<_> = loop_takes(&e, "Vox_01").into_iter().map(|(n, a)| (n, a.len())).collect();
        assert_eq!(takes, [("Vox_01-01".to_string(), 400), ("Vox_01-02".to_string(), 400), ("Vox_01-03".to_string(), 250)]);
        for src in &e.session().sources {
            // Each take is a file of its own; the clip on the track is cut from the recorder's.
            assert!(!src.unsaved && Path::new(&src.path).is_file(), "{} plays from a file", src.name);
            assert_eq!(Path::new(&src.path) == path, src.name == "Vox_01", "{}", src.name);
        }
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().track(vox).unwrap().playlists.len(), 1);
        assert!(e.session().track(vox).unwrap().clips().is_empty());
        assert!(e.session().sources.is_empty(), "one undo takes every take out of the Clip List");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track with material around the loop, three passes after a pre-roll and a fourth stopped
    /// before its middle. Each call has a directory of its own, so tests running at once don't
    /// remove each other's files.
    fn loop_over_material(new_playlists: bool) -> (Engine, TrackId, Vec<f32>, std::path::PathBuf) {
        loop_rounds_over_material(new_playlists, 3)
    }

    /// [`loop_over_material`] with `rounds` complete passes, then a last one stopped before its middle.
    fn loop_rounds_over_material(new_playlists: bool, rounds: usize) -> (Engine, TrackId, Vec<f32>, std::path::PathBuf) {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let call = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-main-{new_playlists}-{}-{call}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let base = dir.join("Audio Files/Base.wav");
        write_take_of(&base, 3_000, 0.5);
        add_recording(&mut e, 0, vec![(vox, base)], None);
        let take = dir.join("Audio Files/Vox_01.wav");
        // 300 samples of pre-roll, the passes, and 50 samples of the next one.
        let len = 300 + 400 * rounds + 50;
        write_take(&take, len);
        let plan = Recording {
            start: 700,
            pass: Some(400),
            punch: Some(Range::new(1_000, 1_400)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        (e, vox, ramp(len), dir)
    }

    /// After loop recording, the most recent take is on the active playlist, which keeps the rest
    /// of the track's material; the earlier takes stay in the Clip List, numbered in order, each
    /// holding its own pass. One undo takes them all back out.
    #[test]
    fn loop_takes_go_to_the_tracks_playlist_and_the_clip_list() {
        let (mut e, vox, recorded, dir) = loop_over_material(false);
        let t = e.session().track(vox).unwrap();
        assert_eq!((t.playlists.len(), t.active_playlist), (1, 0), "no playlist is added");
        let base = |start, len| ("Base".to_string(), start, len, start);
        assert_eq!(passes(&e, vox), [vec![base(0, 1_000), ("Vox_01-03".to_string(), 1_000, 400, 1_100), base(1_400, 1_600)]]);
        assert!(t.clips().iter().any(|c| c.name == "Vox_01-03"), "the clip is named after its take");
        let takes = loop_takes(&e, "Vox_01");
        assert_eq!(takes.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(), ["Vox_01-01", "Vox_01-02", "Vox_01-03"]);
        // Each take holds its own pass, after the 300-sample pre-roll.
        for (k, (_, audio)) in takes.iter().enumerate() {
            assert_eq!(audio.as_slice(), &recorded[300 + 400 * k..700 + 400 * k], "take {}", k + 1);
        }
        // (the base clip was one "Record" step; the loop recording adds just one more)
        assert_eq!(e.undo_history()[1..], ["Record", "Record"], "one step");
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(passes(&e, vox), [vec![("Base".to_string(), 0, 3_000, 0)]], "one undo restores the playlist");
        assert!(loop_takes(&e, "Vox_01").is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take's clip is cut from the recorded file, so it can be trimmed out over what was
    /// recorded around its pass: the pre-roll before it and the part of the next round after it.
    #[test]
    fn a_loop_takes_clip_can_be_trimmed_out_over_the_audio_around_its_pass() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-trim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = dir.join("Audio Files/Vox_01.wav");
        // 300 samples of pre-roll, one pass, and 150 samples of the next round.
        write_take(&take, 850);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = Recording {
            start: 700,
            pass: Some(400),
            punch: Some(Range::new(1_000, 1_400)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        assert_eq!(passes(&e, vox), [vec![("Vox_01-01".to_string(), 1_000, 400, 300)]]);
        let s = e.session();
        let trimmed = crate::edit::trimmed_clip(s, placed.clips[0], Some(0), Some(3_000), false).unwrap();
        assert_eq!((trimmed.start, trimmed.length, trimmed.source_offset()), (700, 850, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The earlier takes of a loop recording are unsaved too: the warning stays when the last take
    /// and the clip on the track are cleared from the Clip List.
    #[test]
    fn clearing_the_last_loop_take_keeps_the_others_unsaved() {
        let (mut e, _, _, dir) = loop_over_material(false);
        let cleared: Vec<_> = e.session().sources.iter().filter(|x| x.name == "Vox_01-03" || x.name == "Vox_01").map(|x| x.id.0).collect();
        e.execute("clip.clear", &json!({"sources": cleared, "with_clips": true})).unwrap();
        assert_eq!(loop_takes(&e, "Vox_01").len(), 2);
        assert!(e.has_unsaved_recording());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With Create New Playlists when Loop Recording on, each take but the last is also copied to
    /// a new playlist of its own, and a final pass stopped before its middle gets none; the
    /// playlist that was active keeps the last take and stays active. The new playlists are an
    /// undo step of their own after the recording's: the first Undo removes just them, the second
    /// takes the recording back, and Redo brings back each in turn.
    #[test]
    fn earlier_loop_takes_are_also_copied_to_new_playlists_when_asked() {
        for rounds in [3, 4] {
            let (mut e, vox, _, dir) = loop_rounds_over_material(true, rounds);
            let (main, _, _, main_dir) = loop_rounds_over_material(false, rounds);
            let t = e.session().track(vox).unwrap();
            assert_eq!(t.active_playlist, 0, "the main playlist stays active");
            let all = passes(&e, vox);
            let main_playlist = passes(&main, vox)[0].clone();
            assert_eq!(all[0], main_playlist, "the main playlist is as with the preference off");
            assert!(all[0].iter().any(|c| c.0 == format!("Vox_01-{rounds:02}")), "the last take is on the main playlist");
            let copies: Vec<_> = all[1..].iter().map(|p| p.iter().map(|c| (c.0.clone(), c.1, c.2)).collect::<Vec<_>>()).collect();
            let earlier: Vec<_> = (1..rounds).map(|k| vec![(format!("Vox_01-{k:02}"), 1_000, 400)]).collect();
            assert_eq!(copies, earlier, "{rounds} rounds: a new playlist for each round but the last");
            let names: std::collections::BTreeSet<_> = t.playlists.iter().map(|p| p.name.as_str()).collect();
            assert_eq!(names.len(), rounds, "each playlist has a name of its own");
            let takes = loop_takes(&e, "Vox_01").len();
            assert_eq!(takes, rounds, "no take for the pass stopped before its middle");
            assert_eq!(e.undo_history()[1..], ["Record", "Record", "New Playlists"]);
            // The first Undo removes just the new playlists: the main playlist keeps the take.
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), std::slice::from_ref(&main_playlist), "undo #1 removes only the new playlists");
            assert_eq!(loop_takes(&e, "Vox_01").len(), rounds, "the takes stay in the Clip List");
            assert_eq!(e.undo_label(), Some("Record"));
            // The second takes the recording back.
            e.execute("edit.undo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), [vec![("Base".to_string(), 0, 3_000, 0)]], "undo #2 restores the playlist");
            assert!(loop_takes(&e, "Vox_01").is_empty());
            // Redo brings back the recording, then the new playlists.
            e.execute("edit.redo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), std::slice::from_ref(&main_playlist), "redo #1: the recording, without the new playlists");
            e.execute("edit.redo", &json!({})).unwrap();
            assert_eq!(passes(&e, vox), all, "redo #2: the new playlists");
            assert_eq!(e.undo_history()[1..], ["Record", "Record", "New Playlists"]);
            let _ = std::fs::remove_dir_all(&dir);
            let _ = std::fs::remove_dir_all(&main_dir);
        }
    }

    /// A loop recording adds no playlist, so there is none to toggle to: the track stays on its
    /// playlist, with the last take on it.
    #[test]
    fn toggle_recent_playlist_shows_the_pass_before_the_last_of_a_loop_take() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-toggle-{}", std::process::id()));
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 1_050);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 1_000, vec![(vox, path)], Some(400));
        e.execute("track.toggle_recent_playlist", &json!({"tracks": [vox]})).unwrap();
        let t = e.session().track(vox).unwrap();
        assert_eq!((t.playlists.len(), t.active_playlist, t.clips().len()), (1, 0, 1));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn punching_in_keeps_the_material_around_the_punch_range() {
        let dir = std::env::temp_dir().join(format!("soundcraft-punch-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let base = dir.join("Audio Files/Base.wav");
        let take = dir.join("Audio Files/Take.wav");
        write_take(&base, 3_000);
        write_take(&take, 1_000);
        add_recording(&mut e, 0, vec![(vox, base)], None);
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(1_400, 1_600)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(vox, take)]);
        let clips: Vec<_> = e.session().track(vox).unwrap().clips().iter().map(|c| (c.start, c.length, c.source_offset())).collect();
        assert_eq!(clips, vec![(0, 1_400, 0), (1_400, 200, 400), (1_600, 1_400, 1_600)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// New Playlist, Record, and Undo during the pass: the take must not land on the playlist
    /// before it, over the take that is already there.
    #[test]
    fn an_undo_during_a_pass_keeps_the_take_off_the_previous_playlist() {
        let dir = std::env::temp_dir().join(format!("soundcraft-undo-playlist-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let (first, second) = (dir.join("Audio Files/Vox_01.wav"), dir.join("Audio Files/Vox_02.wav"));
        write_take(&first, 4_800);
        write_take(&second, 4_800);
        let kept = add_recording(&mut e, 0, vec![(vox, first)], None)[0];
        e.execute("track.playlist_new", &json!({"tracks": [vox.0]})).unwrap();
        e.transport.recording = true;
        let refused = e.execute("edit.undo", &json!({}));
        assert!(matches!(refused, Err(EngineError::Disabled(_, _))), "undoing New Playlist waits for Stop: {refused:?}");
        e.transport.recording = false;
        add_recording(&mut e, 0, vec![(vox, second)], None);
        let playlists = &e.session().track(vox).unwrap().playlists;
        let lengths: Vec<i64> = playlists.iter().flat_map(|p| p.clips.iter()).filter(|c| c.id == kept).map(|c| c.length).collect();
        assert_eq!(lengths, vec![4_800], "the first take is still on its playlist");
        // Choosing the first playlist again during the next pass, by name, with Toggle Recent
        // Playlist or Show Target Playlist, waits for Stop too.
        e.transport.recording = true;
        let one = json!({"tracks": [vox.0]});
        for (id, params) in [
            ("track.playlist_select", json!({"tracks": [vox.0], "index": 0})),
            ("track.toggle_recent_playlist", one.clone()),
            ("track.show_target_playlist", one.clone()),
        ] {
            assert!(e.blocked_while_recording(id), "{id}: the menu item is greyed out");
            assert!(matches!(e.execute(id, &params), Err(EngineError::Disabled(_, _))), "{id} waits for Stop");
        }
        let track = e.session().track(vox).unwrap();
        assert_eq!((track.active_playlist, track.playlists.len()), (1, 2));
        // New Playlist and Duplicate Playlist go on during a pass: each take lands on the new
        // playlist, and the takes before stay whole on theirs.
        let second_kept = e.session().track(vox).unwrap().playlists[1].clips[0].id;
        for (n, id) in ["track.playlist_new", "track.playlist_duplicate"].into_iter().enumerate() {
            e.transport.recording = true;
            assert!(!e.blocked_while_recording(id), "{id}");
            e.execute(id, &one).unwrap();
            e.transport.recording = false;
            let take = dir.join(format!("Audio Files/Vox_{:02}.wav", n + 3));
            write_take(&take, 2_400);
            let placed = add_recording(&mut e, 0, vec![(vox, take)], None);
            let track = e.session().track(vox).unwrap();
            assert_eq!((track.active_playlist, track.playlists.len()), (n + 2, n + 3), "{id}: the take is on the new playlist");
            assert!(track.playlists[n + 2].clips.iter().any(|c| placed.contains(&c.id)), "{id}");
            for (playlist, clip) in [(0, kept), (1, second_kept)] {
                let lengths: Vec<i64> = track.playlists[playlist].clips.iter().filter(|c| c.id == clip).map(|c| c.length).collect();
                assert_eq!(lengths, vec![4_800], "{id}: the take on playlist {playlist} is still whole");
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_punch_that_misses_the_take_leaves_the_session_alone() {
        let dir = std::env::temp_dir().join(format!("soundcraft-punch-miss-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = dir.join("Audio Files/Take.wav");
        write_take(&take, 1_000);
        let shared = add_source(
            e.session_mut(),
            "Take",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&take.to_string_lossy()),
            FileFormat::Wav,
        );
        let sources = e.session().sources.len();
        let pool = e.session().pool.len();
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(5_000, 6_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        assert!(placed.clips.is_empty());
        assert_eq!(e.session().sources.len(), sources);
        assert_eq!(e.session().pool.len(), pool);
        assert!(e.session().sources.iter().any(|x| x.id == shared));
        assert!(e.session().pool.contains(shared));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass stopped in the pre-roll leaves no take file behind; a pass that reached the punch
    /// keeps its file as the source of its clip, and a file the session already uses stays.
    #[test]
    fn finishing_a_pass_removes_only_the_take_files_it_keeps_nothing_from() {
        let dir = std::env::temp_dir().join(format!("soundcraft-pre-roll-stop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("session.save_as", &json!({"path": dir.join("Song.scraft").to_string_lossy()})).unwrap();
        let plan = |start: Samples, path: &Path| Recording {
            start,
            pass: None,
            punch: Some(Range::new(5_000, 6_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };

        // Stopped 2,000 samples into a pre-roll that runs from 1,000 to the punch-in at 5,000.
        let early = dir.join("Audio Files/Vox_01.wav");
        write_take(&early, 2_000);
        assert!(finish_recording(&mut e, &plan(1_000, &early), vec![(vox, early.clone())]).clips.is_empty());
        assert!(!early.exists(), "the pre-roll take is removed");

        // Stopped past the punch-in: the file is the source of the clip and stays.
        let kept = dir.join("Audio Files/Vox_02.wav");
        write_take(&kept, 4_500);
        assert_eq!(finish_recording(&mut e, &plan(1_000, &kept), vec![(vox, kept.clone())]).clips.len(), 1);
        assert!(kept.exists(), "a take with a clip stays");

        // Saved, the session names that file relative to its folder. A pass that keeps nothing
        // from it (it misses the punch) still leaves it, as the session uses it.
        e.execute("session.save", &json!({})).unwrap();
        assert!(finish_recording(&mut e, &plan(10_000, &kept), vec![(vox, kept.clone())]).clips.is_empty());
        assert!(kept.exists(), "a file the session uses as a source stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop pass cut off by something other than a Stop (the device went, the disk failed, the
    /// session closed) keeps every partial pass and its file. A Stop still discards a first pass
    /// stopped before its middle. A pass cut off in the pre-roll keeps nothing, as a Stop there.
    #[test]
    fn a_loop_pass_cut_off_keeps_its_partial_passes() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-cut-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("session.save_as", &json!({"path": dir.join("Song.scraft").to_string_lossy()})).unwrap();
        // A 1,000-sample loop from 5,000, with a pre-roll from 4,000.
        let plan = |path: &Path| Recording {
            start: 4_000,
            pass: Some(1_000),
            punch: Some(Range::new(5_000, 6_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let lengths = |e: &Engine| {
            e.session().track(vox).unwrap().playlists.iter().flat_map(|p| p.clips.iter().map(|c| (c.start, c.length))).collect::<Vec<_>>()
        };

        // 400 samples into the first pass: a Stop discards it.
        let stopped = dir.join("Audio Files/Vox_01.wav");
        write_take(&stopped, 1_400);
        assert!(finish_recording(&mut e, &plan(&stopped), vec![(vox, stopped.clone())]).clips.is_empty());
        assert!(!stopped.exists(), "a Stop before the middle of the first pass removes the take");

        // The same take cut off is placed, from the loop start, and its file stays.
        let cut = dir.join("Audio Files/Vox_02.wav");
        write_take(&cut, 1_400);
        let (placed, kept) = finish_recording_cut_off(&mut e, &plan(&cut), vec![(vox, cut.clone())]);
        assert_eq!((placed.clips.len(), kept), (1, None));
        assert_eq!(lengths(&e), [(5_000, 400)]);
        assert!(cut.exists(), "the cut-off take keeps its file");

        // Cut off 300 samples into the second round: both passes are placed.
        e.execute("edit.undo", &json!({})).unwrap();
        let later = dir.join("Audio Files/Vox_03.wav");
        write_take(&later, 2_300);
        let (placed, _) = finish_recording_cut_off(&mut e, &plan(&later), vec![(vox, later.clone())]);
        assert_eq!(placed.loop_takes, 2, "both passes are placed as takes");
        assert_eq!(lengths(&e), [(5_000, 300)], "the last one is on the playlist");

        // Cut off in the pre-roll: nothing reached the loop, so nothing is placed.
        let early = dir.join("Audio Files/Vox_04.wav");
        write_take(&early, 600);
        assert!(finish_recording_cut_off(&mut e, &plan(&early), vec![(vox, early.clone())]).0.clips.is_empty());
        assert!(!early.exists(), "a pass cut off in the pre-roll leaves no file, as after a Stop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take with a clip in its second file keeps its first, pre-roll-only file: recovering an
    /// interrupted session finds a take from its first file on.
    #[test]
    fn a_kept_take_keeps_its_pre_roll_only_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-part-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let first = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        let part = take_part(&first, 2);
        write_take(&first, 1_000);
        write_take(&part, 1_000);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(1_200, 1_800)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: first.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        assert_eq!(finish_recording(&mut e, &plan, vec![(vox, first.clone()), (vox, part.clone())]).clips.len(), 1);
        assert!(first.exists() && part.exists(), "both files of the kept take stay");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take outside a punch that the record offset moves wholly before the record start places
    /// nothing and says so, but its file stays on disk; one that keeps a sample, or held nothing,
    /// is not reported, and neither is one the measured timing alone moved there.
    #[test]
    fn a_take_the_offset_moves_before_the_record_start_is_told_apart() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-before-start-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        // The measured offset is `measured`; the placement offset is that less the record offset.
        let plan = |measured: Samples, record_offset: Samples, path: &Path| Recording {
            start: 1_000,
            pass: None,
            punch: None,
            placement_offset: measured - record_offset,
            record_offset,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        let early = dir.join("Vox_01.wav");
        write_take(&early, 1_000);
        let done = finish_recording(&mut e, &plan(0, -1_000, &early), vec![(vox, early.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == [early.clone()], "the whole take precedes the record start");
        assert!(early.exists(), "its file stays: a mistyped offset must not cost the recording, which Undo can't bring back");

        let kept = dir.join("Vox_02.wav");
        write_take(&kept, 1_000);
        let done = finish_recording(&mut e, &plan(0, -999, &kept), vec![(vox, kept.clone())]);
        assert!(done.clips.len() == 1 && done.kept_for_offset.is_empty(), "its last sample is kept");

        let empty = dir.join("Vox_03.wav");
        write_take(&empty, 0);
        let done = finish_recording(&mut e, &plan(0, -1_000, &empty), vec![(vox, empty.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty(), "a take that held nothing is not blamed on the offset");

        // The take's input offset counts with the record offset: -400 with -600 moves it all.
        let by_input = dir.join("Vox_05.wav");
        write_take(&by_input, 1_000);
        let mut moved = plan(0, -600, &by_input);
        moved.takes[0].input_offset = -400;
        let done = finish_recording(&mut e, &moved, vec![(vox, by_input.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == [by_input.clone()], "the two offsets moved the whole take before the record start");
        assert!(by_input.exists(), "its file stays: a mistyped pair of offsets must not cost the recording");

        // The devices' timing alone put it all before the start: it held only what came before
        // playback reached the record start, as a pre-roll stop does, and is removed.
        let measured = dir.join("Vox_04.wav");
        write_take(&measured, 1_000);
        let done = finish_recording(&mut e, &plan(1_000, 0, &measured), vec![(vox, measured.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!measured.exists(), "nothing the offset could have changed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A punch that a positive record offset (set wrong: +96,000, 2 s at 48 kHz) moves wholly past
    /// the punch range keeps nothing, but would have kept the punch without the offset: its file
    /// stays and the take is reported. A pass stopped in the pre-roll, which keeps nothing with
    /// or without the offset, still leaves no file.
    #[test]
    fn a_punch_the_offset_moves_past_its_range_keeps_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-punch-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = |start: Samples, record_offset: Samples, path: &Path| Recording {
            start,
            pass: None,
            punch: Some(Range::new(48_000, 96_000)),
            placement_offset: -record_offset,
            record_offset,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        // A 1 s punch from the punch-in.
        let punch = dir.join("Audio Files/Vox_01.wav");
        write_take(&punch, 48_000);
        let done = finish_recording(&mut e, &plan(48_000, 96_000, &punch), vec![(vox, punch.clone())]);
        assert!(done.clips.is_empty(), "the take lands after the punch range");
        assert_eq!(done.kept_for_offset, vec![punch.clone()]);
        assert!(punch.exists(), "the offset moved it out: the recording stays on disk");

        // Stopped 0.5 s before the punch-in (at 24,000, after a pre-roll from 0) with -96,000: the
        // punch tail kept the input open 96,000 samples longer, so the file holds 120,000, and
        // the Stop cut the punch range to nothing at the punch-in. Removed, not kept for the
        // offset.
        let before = dir.join("Audio Files/Vox_02.wav");
        write_take(&before, 120_000);
        let mut stopped = plan(0, -96_000, &before);
        stopped.punch = Some(Range::new(48_000, 48_000));
        let done = finish_recording(&mut e, &stopped, vec![(vox, before.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty(), "the tail the offset added is not counted");
        assert!(!before.exists(), "a pre-roll stop with a negative offset still cleans up");

        // Punched through with -96,000, but the input went away 4,000 samples into the tail: the
        // take holds the pre-roll, the whole punch and a little of the tail, which the offset
        // moves wholly before the punch-in. Without the offset it holds the punch: kept.
        let short = dir.join("Audio Files/Vox_04.wav");
        write_take(&short, 100_000);
        let done = finish_recording(&mut e, &plan(0, -96_000, &short), vec![(vox, short.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == vec![short.clone()] && short.exists());

        // Stopped 20,000 samples into a pre-roll from 0: before the punch-in with the offset or
        // without it, so the file is removed as before.
        let preroll = dir.join("Audio Files/Vox_03.wav");
        write_take(&preroll, 20_000);
        let done = finish_recording(&mut e, &plan(0, 10_000, &preroll), vec![(vox, preroll.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!preroll.exists(), "a pre-roll stop still cleans up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A punch moved out by its input's offset, alone or added to the record offset (192,000
    /// together, 4 s at 48 kHz), keeps its file; a pre-roll stop with an input offset is still
    /// removed. Only the take that lost its audio is reported.
    #[test]
    fn a_punch_moved_out_by_both_offsets_keeps_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-input-offset-kept-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let gtr = armed(&mut e, "Gtr", "mono", "In 2");
        let plan = |start: Samples, record_offset: Samples, takes: Vec<Take>| Recording {
            start,
            pass: None,
            punch: Some(Range::new(48_000, 240_000)),
            placement_offset: -record_offset,
            record_offset,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        let take = |track, path: &Path, input_offset| Take { track, path: path.to_path_buf(), channels: 1, bus: false, input_offset };
        // A 3 s punch from the punch-in, its input at +96,000 on top of a +96,000 record offset:
        // it lands 4 s late, past the punch range. The guitar's input has none and keeps its punch.
        let (v, g) = (dir.join("Audio Files/Vox_01.wav"), dir.join("Audio Files/Gtr_01.wav"));
        write_take(&v, 144_000);
        write_take(&g, 144_000);
        let both = plan(48_000, 96_000, vec![take(vox, &v, 96_000), take(gtr, &g, 0)]);
        let done = finish_recording(&mut e, &both, vec![(vox, v.clone()), (gtr, g.clone())]);
        assert_eq!(done.clips.len(), 1, "the guitar's take is placed");
        assert_eq!(done.kept_for_offset, vec![v.clone()], "only the vocal's is reported");
        assert!(v.exists() && g.exists());

        // The input offset alone moves a 1 s punch at the end of the range out.
        let alone = dir.join("Audio Files/Vox_02.wav");
        write_take(&alone, 48_000);
        let done = finish_recording(&mut e, &plan(192_000, 0, vec![take(vox, &alone, 96_000)]), vec![(vox, alone.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset == [alone.clone()] && alone.exists());

        // Stopped in the pre-roll: before the punch-in with the offsets or without them.
        let preroll = dir.join("Audio Files/Vox_03.wav");
        write_take(&preroll, 20_000);
        let done = finish_recording(&mut e, &plan(0, 5_000, vec![take(vox, &preroll, 5_000)]), vec![(vox, preroll.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!preroll.exists(), "a pre-roll stop still cleans up");

        // Stopped 0.5 s before the punch-in with the input at -96,000: the tail kept the input
        // open 96,000 samples longer, and the Stop cut the punch range to nothing at the
        // punch-in, so the tail doesn't count as audio the take would have kept without it.
        let tailed = dir.join("Audio Files/Vox_04.wav");
        write_take(&tailed, 120_000);
        let mut stopped = plan(0, 0, vec![take(vox, &tailed, -96_000)]);
        stopped.punch = Some(Range::new(48_000, 48_000));
        let done = finish_recording(&mut e, &stopped, vec![(vox, tailed.clone())]);
        assert!(done.clips.is_empty() && done.kept_for_offset.is_empty());
        assert!(!tailed.exists(), "a pre-roll stop with a negative input offset still cleans up");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop recording that a negative record offset (-96,000) moves past every pass it held keeps
    /// no pass, but would have kept one without the offset: its file stays and the take is
    /// reported.
    #[test]
    fn a_loop_the_offset_moves_past_its_passes_keeps_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-loop-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = |record_offset: Samples, path: &Path| Recording {
            start: 0,
            pass: Some(48_000),
            punch: None,
            placement_offset: -record_offset,
            record_offset,
            rate: 48_000,
            takes: vec![Take { track: vox, path: path.to_path_buf(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        // Stopped 1.9 s in: a pass and most of a second.
        let looped = dir.join("Audio Files/Vox_01.wav");
        write_take(&looped, 91_200);
        let done = finish_recording(&mut e, &plan(-96_000, &looped), vec![(vox, looped.clone())]);
        assert!(done.clips.is_empty(), "every pass the take held is before its first sample");
        assert_eq!(done.kept_for_offset, vec![looped.clone()]);
        assert!(looped.exists(), "the offset moved it out: the recording stays on disk");

        // Without the offset the same take keeps its passes.
        let plain = dir.join("Audio Files/Vox_02.wav");
        write_take(&plain, 91_200);
        let done = finish_recording(&mut e, &plan(0, &plain), vec![(vox, plain.clone())]);
        assert!(!done.clips.is_empty() && done.kept_for_offset.is_empty() && plain.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take name with a later part left on disk is not planned again: the recorder couldn't go
    /// on into the part that is still there. With every name taken, planning says so instead of
    /// handing out a name already in use.
    #[test]
    fn take_names_in_use_are_skipped_and_running_out_is_an_error() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-names-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        let first = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        write_take(&take_part(&first, 2), 10);
        let next = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        assert_ne!(next, first, "a name with a part left over is taken");
        assert!(!next.exists() && !take_part(&next, 2).exists());

        for n in 2..=1_000 {
            std::fs::write(dir.join(format!("Audio Files/Vox_{n:02}.wav")), b"").unwrap();
        }
        let err = plan_takes(&e, &dir, 2).unwrap_err().to_string();
        assert!(err.contains("Vox"), "the error names the track: {err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track whose name is longer than a file name can be on Linux records there, and its take can go on in more files.
    #[test]
    fn a_track_with_a_long_name_gets_take_files_that_can_be_made() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-long-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, &"か".repeat(100), "mono", "In 1");
        let first = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        for file in [take_part(&first, 100), first] {
            write_take(&file, 10);
            assert!(file.file_name().unwrap().len() <= 255, "{file:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two armed tracks whose names sanitize alike get different take files in one plan.
    #[test]
    fn tracks_whose_names_sanitize_alike_get_their_own_take_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-alike-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Vox?", "mono", "In 1");
        armed(&mut e, "Vox!", "mono", "In 2");
        let plan = plan_takes(&e, &dir, 2).unwrap();
        assert_eq!(plan.len(), 2);
        assert_ne!(plan[0].2, plan[1].2, "{plan:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Names that differ only in case would clash on a volume that ignores case, whatever the
    /// system: two tracks "Vox" and "vox" get take files that differ in more than case.
    #[test]
    fn tracks_whose_names_differ_only_in_case_get_their_own_take_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        armed(&mut e, "Vox", "mono", "In 1");
        armed(&mut e, "vox", "mono", "In 2");
        let plan = plan_takes(&e, &dir, 2).unwrap();
        let names: Vec<String> = plan.iter().map(|(_, _, p)| p.file_name().unwrap().to_string_lossy().to_lowercase()).collect();
        assert_ne!(names[0], names[1], "{plan:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A source spelled another way (`sub/../`) still names the take file it uses, which stays.
    #[test]
    fn a_take_file_a_source_names_by_another_spelling_stays() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-alias-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = dir.join("Audio Files/Take.wav");
        write_take(&take, 1_000);
        std::fs::create_dir_all(dir.join("Audio Files/sub")).unwrap();
        let alias = dir.join("Audio Files/sub/../Take.wav");
        add_source(
            e.session_mut(),
            "Take",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&alias.to_string_lossy()),
            FileFormat::Wav,
        );
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(5_000, 6_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(take.exists(), "the file the source names stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Takes of a track deleted while it recorded are placed nowhere, so they are removed too.
    #[test]
    fn the_takes_of_a_track_deleted_while_recording_are_removed() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-track-gone-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        write_take(&take, 1_000);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(!take.exists(), "the take of the deleted track is removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file a source named before a step that dropped it stays: Undo brings the source back.
    #[test]
    fn a_take_file_an_undo_step_still_names_stays() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-undo-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let take = plan_takes(&e, &dir, 2).unwrap()[0].2.clone();
        write_take(&take, 1_000);
        let linked = add_source(
            e.session_mut(),
            "Vox_01",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&take.to_string_lossy()),
            FileFormat::Wav,
        );
        let before = std::sync::Arc::new(e.session().clone());
        e.session_mut().sources.retain(|src| src.id != linked);
        e.push_undo("Clear", before);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(take.exists(), "the file a source in the undo history names stays");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file the saved session names stays after the step that dropped its source has left
    /// the Undo history; a pre-roll take that nothing names is still removed.
    #[test]
    fn a_take_file_the_saved_session_names_stays() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let bass = armed(&mut e, "Bass", "mono", "In 2");
        let named = dir.join("Audio Files/Linked.wav");
        write_take(&named, 1_000);
        let linked = add_source(
            e.session_mut(),
            "Linked",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&named.to_string_lossy()),
            FileFormat::Wav,
        );
        e.execute("session.save_as", &json!({"path": dir.join("Song.scraft").to_string_lossy()})).unwrap();
        // The file the saved session names for the source, wherever the save put it.
        let saved = e.session().sources.iter().find(|src| src.id == linked).map(|src| dir.join(&src.path)).unwrap();
        assert!(saved.exists());
        e.set_history_limit(1);
        let before = Arc::new(e.session().clone());
        e.session_mut().sources.retain(|src| src.id != linked);
        e.push_undo("Clear", before);
        let early = dir.join("Audio Files/Bass_01.wav");
        write_take(&early, 1_000);
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![
                Take { track: vox, path: saved.clone(), channels: 1, bus: false, input_offset: 0 },
                Take { track: bass, path: early.clone(), channels: 1, bus: false, input_offset: 0 },
            ],
            new_playlists: false,
            placed: Vec::new(),
        };
        // With one Undo level, deleting the tracks pushes the step that dropped the source out.
        e.execute("track.delete", &json!({"tracks": [vox.0, bass.0]})).unwrap();
        assert_eq!(e.undo_history().len(), 1);
        assert!(finish_recording(&mut e, &plan, vec![(vox, saved.clone()), (bass, early.clone())]).clips.is_empty());
        assert!(saved.exists(), "the file the saved session names stays");
        assert!(!early.exists(), "the take nothing names is removed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A source imported since the last save names its file relative to the working folder, not
    /// the session's: the take file it names stays.
    #[test]
    fn a_take_file_an_import_names_from_the_working_folder_stays() {
        let session = std::env::temp_dir().join(format!("soundcraft-take-cwd-session-{}", std::process::id()));
        let rel = PathBuf::from(format!("soundcraft-take-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&session);
        let _ = std::fs::remove_dir_all(&rel);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        e.execute("session.save_as", &json!({"path": session.join("Song.scraft").to_string_lossy()})).unwrap();
        let named = rel.join("Audio Files/Vox_01.wav");
        let take = std::env::current_dir().unwrap().join(&named);
        write_take(&take, 1_000);
        add_source(
            e.session_mut(),
            "Vox_01",
            AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.0; 100]] },
            Some(&named.to_string_lossy()),
            FileFormat::Wav,
        );
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![Take { track: vox, path: take.clone(), channels: 1, bus: false, input_offset: 0 }],
            new_playlists: false,
            placed: Vec::new(),
        };
        e.execute("track.delete", &json!({"tracks": [vox.0]})).unwrap();
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        let stayed = take.exists();
        let _ = std::fs::remove_dir_all(&session);
        let _ = std::fs::remove_dir_all(&rel);
        assert!(stayed, "the file the import names stays");
    }

    /// The clips on `vox`'s playlists, by playlist: (source file, start, length, offset in the file).
    fn passes(e: &Engine, vox: TrackId) -> Vec<Vec<(String, Samples, Samples, Samples)>> {
        let s = e.session();
        let t = s.track(vox).unwrap();
        t.playlists.iter().map(|p| p.clips.iter().map(|c| (c.name.clone(), c.start, c.length, c.source_offset())).collect()).collect()
    }

    /// A take the recorder went on with in more files lands end to end, every frame in place; a
    /// punch keeps the part of each file inside it, and a file it keeps nothing of isn't added.
    #[test]
    fn a_take_in_several_files_lands_end_to_end() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        assert_eq!(files[2], dir.join("Audio Files/Vox_01-3.wav"));
        for (f, frames) in files.iter().zip([1_000, 1_000, 500]) {
            write_take(f, frames);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let takes: Vec<_> = files.iter().map(|f| (vox, f.clone())).collect();
        assert_eq!(add_recording(&mut e, 1_000, takes.clone(), None).len(), 3);
        let all = |n: &str, start, len| (n.to_string(), start, len, 0);
        assert_eq!(passes(&e, vox), [vec![all("Vox_01", 1_000, 1_000), all("Vox_01-2", 2_000, 1_000), all("Vox_01-3", 3_000, 500)]]);
        e.execute("edit.undo", &json!({})).unwrap();

        let sources = e.session().sources.len();
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(1_800, 2_200)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, takes);
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 1_800, 200, 800), ("Vox_01-2".into(), 2_000, 200, 0)]]);
        assert_eq!(e.session().sources.len(), sources + 2, "the third file holds nothing inside the punch");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Each file of a take has the timecode its first sample was recorded at, so a clip moved away can
    /// go back: the stamp and the clip's place in the file give its position. This also holds after a
    /// pre-roll, where the file starts earlier than the clip, for the first pass of a loop, for an
    /// input at another rate than the session's, and for a take the placement or record offset moves.
    #[test]
    fn a_take_is_stamped_with_where_it_was_recorded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-stamp-{}", std::process::id()));
        let selection = Some(Range::new(96_300, 97_300));
        for (rate, pass, punch, placement_offset, record_offset) in [
            (48_000, None, None, 0, 0),
            (48_000, None, selection, 0, 0),
            (48_000, Some(1_000), selection, 0, 0),
            (44_100, None, None, 0, 0),
            (48_000, None, None, 142, 0),
            (48_000, None, None, -142, 0),
            (48_000, None, selection, 142, 30),
            (48_000, Some(1_000), selection, 142, -30),
        ] {
            let _ = std::fs::remove_dir_all(&dir);
            let first = dir.join("Audio Files/Vox_01.wav");
            let files = [first.clone(), take_part(&first, 2)];
            std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
            for f in &files {
                std::fs::write(f, [craft_audio::wav_float_header(rate, 1, 800).unwrap(), vec![0; 3_200]].concat()).unwrap();
            }
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            e.execute("setup.current_timecode", &json!({"timecode": "01:00:00:00"})).unwrap();
            let plan = Recording {
                start: 96_000,
                pass,
                punch,
                placement_offset,
                record_offset,
                rate,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            };
            place_recording(&mut e, &plan, files.iter().map(|f| (vox, f.clone())).collect());
            let s = e.session();
            assert_eq!(s.format_position(0, soundcraft_time::TimeFormat::Timecode), "01:00:00:00");
            let clips = &s.track(vox).unwrap().playlists[0].clips;
            // (a loop recording puts just its last take on the playlist, cut from the same files)
            assert_eq!(clips.len(), 2, "one from each file");
            for c in clips {
                let stamp = s.source(c.source().unwrap()).unwrap().time_reference;
                assert_eq!(stamp as i64 - s.timecode_start + c.source_offset(), c.start, "{} at {rate} Hz, {pass:?}, {punch:?}", c.name);
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Loop recording: the passes run on across the take's files, and a take that spans two
    /// files holds both parts, in order.
    #[test]
    fn loop_passes_run_on_across_a_takes_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        for (f, frames) in files.iter().zip([1_000, 1_000, 500]) {
            write_take(f, frames);
        }
        let recorded: Vec<f32> = [1_000, 1_000, 500].into_iter().flat_map(ramp).collect();
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 1_000, files.iter().map(|f| (vox, f.clone())).collect(), Some(800));
        // The last pass runs from the second file into the third: a clip from each.
        let last = |at, len, offset| ("Vox_01-03".to_string(), at, len, offset);
        assert_eq!(passes(&e, vox), [vec![last(1_000, 400, 600), last(1_400, 400, 0)]]);
        let takes = loop_takes(&e, "Vox_01");
        assert_eq!(takes.len(), 3);
        for (k, (_, audio)) in takes.iter().enumerate() {
            assert_eq!(audio.as_slice(), &recorded[800 * k..800 * (k + 1)], "take {}", k + 1);
        }
        // The last 100 of an 800-sample pass are not past its midpoint: no fourth take, and the
        // take's last file still holds them. The two files the clips are cut from are sources too.
        assert_eq!(e.session().sources.len(), 3 + 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take whose first file holds only pre-roll: nothing is placed from that file, and
    /// the takes are still named after the take's first file.
    #[test]
    fn loop_takes_are_named_after_the_takes_first_file_when_it_holds_only_preroll() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-preroll-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2)];
        for (f, frames) in files.iter().zip([300, 1_250]) {
            write_take(f, frames);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = Recording {
            start: 700,
            pass: Some(400),
            punch: Some(Range::new(1_000, 1_400)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, files.iter().map(|f| (vox, f.clone())).collect());
        assert_eq!(passes(&e, vox), [vec![("Vox_01-03".to_string(), 1_000, 400, 800)]]);
        let takes: Vec<_> = loop_takes(&e, "Vox_01").into_iter().map(|(n, a)| (n, a.len())).collect();
        assert_eq!(takes, [("Vox_01-01".to_string(), 400), ("Vox_01-02".to_string(), 400), ("Vox_01-03".to_string(), 400)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A track whose name holds a period keeps the whole numbered name for each take in the Clip
    /// List, not just what comes before the period.
    #[test]
    fn loop_takes_keep_their_numbered_names_when_the_track_name_has_a_period() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-period-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox.Main_01.wav");
        write_take(&path, 1_050);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox.Main", "mono", "In 1");
        add_recording(&mut e, 1_000, vec![(vox, path)], Some(400));
        let names: Vec<_> = e.session().sources.iter().map(|x| x.name.as_str()).collect();
        assert_eq!(names, ["Vox.Main_01-01", "Vox.Main_01-02", "Vox.Main_01-03", "Vox.Main_01"]);
        assert_eq!(passes(&e, vox), [vec![("Vox.Main_01-03".to_string(), 1_000, 250, 800)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A pass longer than one file the session can load (`limit` samples) is kept in files of
    /// its own that each fit, `<take>`, `<take>-2`, …, so the saved session opens again with all
    /// of it. The clips on the track are cut from the recorder's files, and run end to end.
    #[test]
    fn a_loop_take_longer_than_the_load_limit_is_kept_in_files_that_each_fit() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-limit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Audio Files")).unwrap();
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let recorded = ramp(1_200);
        let file = |name: &str, audio: &[f32], from| LoopFile {
            recorded: PathBuf::new(),
            path: dir.join("Audio Files").join(format!("{name}.wav")),
            buf: AudioBuffer { sample_rate: 48_000, channels: vec![audio.to_vec()] },
            span: Range::new(from, from + audio.len() as i64),
            name: name.to_string(),
            link: None,
            unsaved: false,
        };
        // Two recorder files, each within the limit; the pass runs across both.
        let decoded = vec![file("Vox_01", &recorded[..600], 0), file("Vox_01-2", &recorded[600..], 600)];
        let kept = [(0, Range::new(0, 1_000), 5_000)];
        let placed = place_loop_takes(
            e.session_mut(),
            vox,
            "Vox_01",
            &TakeStore::Beside,
            decoded,
            &kept,
            LoopPlacing { new_playlists: true, goes_on: false, resumed: false },
            false,
            400,
            &mut TakesOverLocked::keep(&mut LockedTakes::default()),
        );
        assert!(placed.write_errors.is_empty(), "{:?}", placed.write_errors);
        assert_eq!(placed.loop_takes, 1, "one pass is one take, however many files it is kept in");
        let s = e.session();
        let takes: Vec<_> = s.sources.iter().map(|x| (x.name.as_str(), s.pool.get(x.id).unwrap().buffer.channels[0].clone())).collect();
        assert_eq!(takes.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["Vox_01-01", "Vox_01-01-2", "Vox_01-01-3", "Vox_01", "Vox_01-2"]);
        for ((_, audio), part) in takes.iter().zip([0..400, 400..800, 800..1_000]) {
            assert_eq!(audio.as_slice(), &recorded[part], "each file holds its part of the pass");
        }
        for src in s.sources.iter().take(3) {
            assert!(!src.unsaved && Path::new(&src.path).is_file(), "{} is written", src.name);
        }
        let on = |at, len| ("Vox_01-01".to_string(), at, len, 0);
        let take = vec![on(5_000, 600), on(5_600, 400)];
        assert_eq!(passes(&e, vox), [take], "the only take is on the track's playlist");
        assert!(placed.playlists.is_empty(), "the last take gets no new playlist");
        assert_eq!(placed.clips.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A mono take file of `frames` samples that all hold `value`, so a test can tell which file a
    /// clip plays.
    fn write_take_of(path: &Path, frames: usize, value: f32) {
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|_| value.to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// The value the first sample of each clip on `vox`'s playlists plays, pass by pass.
    fn heard(e: &Engine, vox: TrackId) -> Vec<Vec<f32>> {
        let s = e.session();
        let t = s.track(vox).unwrap();
        let first = |c: &Clip| {
            let audio = c.source().and_then(|id| s.pool.get(id)).unwrap();
            audio.buffer.channels[0][usize::try_from(c.source_offset()).unwrap()]
        };
        t.playlists.iter().map(|p| p.clips.iter().map(first).collect()).collect()
    }

    /// Each clip plays the file it was cut from, at the right place in it, with or without a
    /// punch: three files of different lengths and contents in order.
    #[test]
    fn each_clip_of_a_take_plays_its_own_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-audio-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        for (f, (frames, v)) in files.iter().zip([(1_000, 0.1), (700, 0.2), (400, 0.3)]) {
            write_take_of(f, frames, v);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let takes: Vec<_> = files.iter().map(|f| (vox, f.clone())).collect();
        add_recording(&mut e, 0, takes.clone(), None);
        assert_eq!(heard(&e, vox), [vec![0.1, 0.2, 0.3]]);
        assert_eq!(passes(&e, vox)[0].iter().map(|c| (c.1, c.2)).collect::<Vec<_>>(), [(0, 1_000), (1_000, 700), (1_700, 400)]);
        e.execute("edit.undo", &json!({})).unwrap();
        // a punch over the second and third files: only they are read and placed
        let sources = e.session().sources.len();
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(1_500, 1_900)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, takes);
        assert_eq!(heard(&e, vox), [vec![0.2, 0.3]]);
        assert_eq!(passes(&e, vox), [vec![("Vox_01-2".into(), 1_500, 200, 500), ("Vox_01-3".into(), 1_700, 200, 0)]]);
        assert_eq!(e.session().sources.len(), sources + 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The take ends at a file that can't be read: the files after it are not placed, since where
    /// they go depends on its length. So with a punch, where only the files' lengths are read first.
    #[test]
    fn a_take_ends_at_a_file_that_cant_be_read() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        write_take_of(&files[0], 1_000, 0.1);
        std::fs::write(&files[1], b"not a wave file").unwrap();
        write_take_of(&files[2], 500, 0.3);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let takes: Vec<_> = files.iter().map(|f| (vox, f.clone())).collect();
        add_recording(&mut e, 0, takes.clone(), None);
        assert_eq!(heard(&e, vox), [vec![0.1]]);
        e.execute("edit.undo", &json!({})).unwrap();
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(500, 5_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, takes);
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 500, 500, 500)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop pass longer than a file runs on across three of them: one take holding all three
    /// parts, in order.
    #[test]
    fn a_pass_runs_on_across_three_files() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-three-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3), take_part(&first, 4)];
        for (f, v) in files.iter().zip([0.1, 0.2, 0.3, 0.4]) {
            write_take_of(f, 300, v);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 0, files.iter().map(|f| (vox, f.clone())).collect(), Some(800));
        let on = |at, len| ("Vox_01-01".to_string(), at, len, 0);
        assert_eq!(passes(&e, vox)[0], [on(0, 300), on(300, 300), on(600, 200)]);
        let takes = loop_takes(&e, "Vox_01");
        let expected: Vec<f32> = [(300, 0.1), (300, 0.2), (200, 0.3)].into_iter().flat_map(|(n, v)| std::iter::repeat_n(v, n)).collect();
        assert_eq!(takes, [("Vox_01-01".to_string(), expected)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With a punch, a file is decoded only if the punch keeps some of it: one outside it is never
    /// read (here it no longer exists, and nothing is reported). One inside it that can't be decoded
    /// ends the take there, as an unreadable file does, and says why.
    #[test]
    fn a_punch_decodes_only_the_files_it_keeps() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-lazy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = dir.join("Audio Files/Vox_01.wav");
        let files = [first.clone(), take_part(&first, 2), take_part(&first, 3)];
        for (f, v) in files.iter().zip([0.1, 0.2, 0.3]) {
            write_take_of(f, 300, v);
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let measured = |f: &PathBuf| measure_take_file(f, 48_000).unwrap();
        let mut take: Vec<_> = files.iter().map(measured).collect();
        std::fs::remove_file(&files[2]).unwrap();
        let placed = place_take(
            e.session_mut(),
            vox,
            std::mem::take(&mut take),
            0,
            0,
            None,
            Some(Range::new(100, 500)),
            TakeLoad { quality: SrcQuality::Better, stream: true },
            false,
            Ended::Stopped,
            &mut TakesOverLocked::keep(&mut LockedTakes::default()),
        );
        assert_eq!((placed.clips.len(), placed.problems), (2, Vec::new()), "the third file is outside the punch: never read");
        assert_eq!(heard(&e, vox), [vec![0.1, 0.2]]);

        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        write_take_of(&files[2], 300, 0.3);
        let take: Vec<_> = files.iter().map(measured).collect();
        std::fs::remove_file(&files[1]).unwrap();
        let placed = place_take(
            e.session_mut(),
            vox,
            take,
            0,
            0,
            None,
            Some(Range::new(100, 800)),
            TakeLoad { quality: SrcQuality::Better, stream: true },
            false,
            Ended::Stopped,
            &mut TakesOverLocked::keep(&mut LockedTakes::default()),
        );
        assert_eq!(placed.clips.len(), 1, "the take ends at the file that can't be decoded");
        let problems = placed.problems;
        assert!(problems.len() == 1 && problems[0].0 == files[1] && problems[0].1.contains("Vox_01-2.wav"), "{problems:?}");
        assert_eq!(heard(&e, vox), [vec![0.1]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take whose file can't be decoded ends at that file, and its passes are worked out
    /// from what was decoded: a pass the decoded audio cuts short is kept past its middle, as when
    /// recording stops there, and dropped before it, rather than placed as a short take.
    #[test]
    fn a_loop_pass_cut_short_by_an_unreadable_file_keeps_the_middle_rule() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-cut-short-{}", std::process::id()));
        // Two files of 1 000 samples, the second gone once measured: 1 000 samples decode.
        // 800-sample passes: the second pass would hold 200 of its 800 (dropped). 600-sample
        // passes: the second holds 400 of its 600 (kept).
        for (pass, expected) in
            [(800, vec![("Vox_01-01".to_string(), 800)]), (600, vec![("Vox_01-01".to_string(), 600), ("Vox_01-02".to_string(), 400)])]
        {
            let _ = std::fs::remove_dir_all(&dir);
            let first = dir.join("Audio Files/Vox_01.wav");
            let files = [first.clone(), take_part(&first, 2)];
            for f in &files {
                write_take(f, 1_000);
            }
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            let take: Vec<_> = files.iter().map(|f| measure_take_file(f, 48_000).unwrap()).collect();
            std::fs::remove_file(&files[1]).unwrap();
            let placed = place_take(
                e.session_mut(),
                vox,
                take,
                0,
                0,
                Some(pass),
                None,
                TakeLoad { quality: SrcQuality::Better, stream: false },
                false,
                Ended::Stopped,
                &mut TakesOverLocked::keep(&mut LockedTakes::default()),
            );
            assert!(placed.problems.len() == 1 && placed.problems[0].1.contains("Vox_01-2.wav"), "{:?}", placed.problems);
            let takes: Vec<_> = loop_takes(&e, "Vox_01").into_iter().map(|(n, a)| (n, a.len())).collect();
            assert_eq!(takes, expected, "passes of {pass}");
            assert_eq!(placed.loop_takes, expected.len());
            let (last, len) = expected.last().unwrap().clone();
            let offset = (expected.len() as i64 - 1) * pass;
            assert_eq!(passes(&e, vox), [vec![(last, 0, len as i64, offset)]], "the last take goes over the loop");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The take count a loop recording reports is one per kept pass of a track, not one per file:
    /// a pass kept in several files counts once, and a track whose take could not be read doesn't
    /// lower the count of the one that placed its takes.
    #[test]
    fn a_loop_recording_counts_its_takes_by_pass() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let vox_take = dir.join("Audio Files/Vox_01.wav");
        write_take(&vox_take, 1_250);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let gtr = armed(&mut e, "Gtr", "mono", "In 2");
        let plan = Recording {
            start: 0,
            pass: Some(400),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, vox_take), (gtr, dir.join("Audio Files/Gtr_01.wav"))]);
        assert_eq!(placed.loop_takes, 3, "Vox placed three takes; Gtr's file is missing");
        assert!(placed.load_errors.len() == 1 && placed.load_errors[0].contains("Gtr_01.wav"), "{placed:?}");
        assert!(placed.write_errors.is_empty(), "{placed:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A loop take that can't be written beside the take's files is still placed, and the write
    /// failure is reported apart from a read failure.
    #[cfg(unix)]
    #[test]
    fn a_loop_take_that_cannot_be_written_is_reported_as_a_write_error() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-unwritten-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let take = dir.join("Audio Files/Vox_01.wav");
        write_take(&take, 1_250);
        let folder = dir.join("Audio Files");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        // (a user who writes anywhere, such as root, can't be kept from writing it)
        if std::fs::write(folder.join("probe"), b"").is_ok() {
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
            let _ = std::fs::remove_dir_all(&dir);
            return;
        }
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let plan = Recording {
            start: 0,
            pass: Some(400),
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(placed.loop_takes, 3);
        assert!(placed.load_errors.is_empty(), "{placed:?}");
        assert_eq!(placed.write_errors.len(), 3, "{placed:?}");
        // (the recorded file, which the clip on the track is cut from, is there already)
        assert!(e.session().sources.iter().all(|x| x.unsaved == (x.name != "Vox_01")), "each take waits for a save to write it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The source of the last take placed, and whether it plays from its file.
    fn last_take(e: &Engine) -> (soundcraft_model::Source, bool) {
        let src = e.session().sources.last().unwrap().clone();
        let streamed = soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).is_some();
        (src, streamed)
    }

    /// A take long enough to stream plays from its file once placed, whole or punched, and sounds
    /// as the same take decoded into memory; a shorter one is decoded, as before.
    #[test]
    fn a_long_take_plays_from_its_file_and_sounds_as_decoded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        let range = Range::new(0, 25_000);
        let mut decoded = Engine::default();
        let vox = armed(&mut decoded, "Vox", "mono", "In 1");
        add_recording(&mut decoded, 1_000, vec![(vox, path.clone())], None);
        let (src, streamed) = last_take(&decoded);
        assert!(!streamed && !src.unsaved, "below the threshold a take is decoded");

        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 1_000, vec![(vox, path.clone())], None);
        let (src, streamed) = last_take(&e);
        assert!(streamed, "a long take plays from its file");
        assert!(!src.unsaved && src.frames == 20_000, "{src:?}");
        let heard = soundcraft_mix::render_range(e.session(), range, 1_024);
        assert!(heard[0].iter().any(|v| v.abs() > 0.1), "the take sounds");
        assert_eq!(heard, soundcraft_mix::render_range(decoded.session(), range, 1_024));

        e.execute("edit.undo", &json!({})).unwrap();
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(5_000, 9_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(vox, path.clone())]);
        assert!(last_take(&e).1, "a punched take plays from its file too");
        assert_eq!(passes(&e, vox), [vec![("Vox_01".into(), 5_000, 4_000, 4_000)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take's overview summed up while it was recorded is used when it is placed, and let go of
    /// when the file is too short to play from disk.
    #[test]
    fn a_placed_take_uses_the_overview_made_while_it_was_recorded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-recorded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let paths = ["Vox_01.wav", "Vox_01-2.wav"].map(|name| dir.join("Audio Files").join(name));
        for (path, frames) in paths.iter().zip([20_000, 1_000]) {
            write_take(path, frames);
            let samples = craft_audio::decode(&std::fs::read(path).unwrap(), None).unwrap().1.channels.remove(0);
            soundcraft_mix::RecordedOverview::new(1).unwrap().push(&samples).unwrap().keep(path, 48_000);
        }
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let placed = add_recording(&mut e, 1_000, paths.iter().map(|path| (vox, path.clone())).collect(), None);
        assert_eq!(placed.len(), 2);
        let used = |name: &str| {
            let src = e.session().sources.iter().find(|src| src.name == name).unwrap();
            soundcraft_mix::streamed(e.session().pool.get(src.id).unwrap()).map(|take| take.overview_loaded())
        };
        assert_eq!((used("Vox_01"), used("Vox_01-2")), (Some(true), None), "placing the long file read it again");
        let short = soundcraft_mix::open_streamed(&paths[1], 48_000, 1).unwrap().unwrap();
        assert!(!soundcraft_mix::streamed(&short).unwrap().overview_loaded(), "the short file's overview is still kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A long take moved by its placement offset (the device timing and the delay compensation)
    /// plays from its file where the offset puts it: captured early, it is cut at the record start
    /// (its file is read once laid out); captured late, it is placed whole, later.
    #[test]
    fn a_long_take_moved_by_its_placement_offset_plays_from_its_file() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-stream-moved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        for (offset, placed) in [(693, ("Vox_01".to_string(), 1_000, 19_307, 693)), (-300, ("Vox_01".to_string(), 1_300, 20_000, 0))] {
            let plan = Recording {
                start: 1_000,
                pass: None,
                punch: None,
                placement_offset: offset,
                record_offset: 0,
                rate: 48_000,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            };
            place_recording(&mut e, &plan, vec![(vox, path.clone())]);
            assert!(last_take(&e).1, "offset {offset}: the moved take plays from its file");
            assert_eq!(passes(&e, vox), [vec![placed]], "offset {offset}");
            e.execute("edit.undo", &json!({})).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Without device timing (WASAPI reports no output latency) a take is still moved by the
    /// main mix's delay compensation. Two 71-sample inserts on the playing track: with
    /// compensation on the mix delays what is heard by 142 samples, the input hears the pulse
    /// played at 5_000 at take sample 4_142, and the placement offset of 142 puts it back at
    /// 5_000; with compensation off nothing is compensated (offset 0) and the uncompensated
    /// inserts leave it 142 late. The take streams from its file either way.
    #[test]
    fn a_take_without_device_timing_is_moved_by_the_delay_compensation() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-untimed-pdc-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        let (frames, heard_at) = (20_000usize, 4_142usize);
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|i| if i == heard_at { 0.5f32 } else { 0.0 }.to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        // (compensation on: the 142 samples the stamp included; off: none) -> where the pulse lands
        for (offset, pulse) in [(142, 5_000), (0, 5_142)] {
            let plan = Recording {
                start: 1_000,
                pass: None,
                punch: None,
                placement_offset: offset,
                record_offset: 0,
                rate: 48_000,
                takes: Vec::new(),
                new_playlists: false,
                placed: Vec::new(),
            };
            place_recording(&mut e, &plan, vec![(vox, path.clone())]);
            assert!(last_take(&e).1, "offset {offset}: the take plays from its file");
            let (_, start, _, source_offset) = passes(&e, vox)[0][0].clone();
            assert_eq!(start + (heard_at as Samples - source_offset), pulse, "offset {offset}");
            e.execute("edit.undo", &json!({})).unwrap();
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file of `frames` samples, silent but for one pulse at `pulse`.
    fn write_pulse(path: &Path, frames: usize, pulse: usize) {
        let mut bytes = craft_audio::wav_float_header(48_000, 1, frames as u64).unwrap();
        bytes.extend((0..frames).flat_map(|i| if i == pulse { 0.5f32 } else { 0.0 }.to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    }

    /// Where the pulse in the first clip on `track` plays on the timeline.
    fn pulse_at(e: &Engine, track: TrackId, pulse: Samples) -> Samples {
        let (_, start, _, source_offset) = passes(e, track)[0][0].clone();
        start + pulse - source_offset
    }

    /// The same sound recorded on an analog and a digital input in one pass: the digital input
    /// has no converter delay, so its pulse is 42 samples earlier in its take. Its input offset
    /// of 42 places that take 42 samples later, on top of the pass's placement offset, and both
    /// pulses land where the sound was played; the analog take, with no input offset, is placed
    /// as it was. Without input offsets both takes are placed by the plan alone.
    #[test]
    fn an_input_offset_moves_only_the_takes_from_its_inputs() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-input-offset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (analog_file, digital_file) = (dir.join("Audio Files/Analog_01.wav"), dir.join("Audio Files/Digital_01.wav"));
        // Placement offset 600: the analog pulse at take sample 4_600 belongs at 5_000.
        write_pulse(&analog_file, 20_000, 4_600);
        write_pulse(&digital_file, 20_000, 4_558);
        let mut e = Engine::default();
        let analog = armed(&mut e, "Analog", "mono", "In 6");
        let digital = armed(&mut e, "Digital", "mono", "In 15");
        let take = |track, path: &PathBuf, input_offset| Take { track, path: path.clone(), channels: 1, bus: false, input_offset };
        let placed = |e: &mut Engine, digital_offset| {
            let takes = vec![take(analog, &analog_file, 0), take(digital, &digital_file, digital_offset)];
            let plan = Recording {
                start: 1_000,
                pass: None,
                punch: None,
                placement_offset: 600,
                record_offset: 0,
                rate: 48_000,
                takes,
                new_playlists: false,
                placed: Vec::new(),
            };
            place_recording(e, &plan, vec![(analog, analog_file.clone()), (digital, digital_file.clone())]);
            let at = (pulse_at(e, analog, 4_600), pulse_at(e, digital, 4_558));
            e.execute("edit.undo", &json!({})).unwrap();
            at
        };
        assert_eq!(placed(&mut e, 0), (5_000, 4_958), "one figure for both inputs: the digital take is 42 early");
        assert_eq!(placed(&mut e, 42), (5_000, 5_000), "the digital input's offset lines it up");
        // A negative input offset places the take earlier by as much.
        assert_eq!(placed(&mut e, -100), (5_000, 4_858));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two inputs with different offsets in one pass, a punch and a loop: each take moves by its
    /// own offset, cut to the punch where it was played, and every loop pass of a take moves with it.
    #[test]
    fn takes_with_different_input_offsets_land_each_by_its_own() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-input-offsets-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (a_file, b_file) = (dir.join("Audio Files/A_01.wav"), dir.join("Audio Files/B_01.wav"));
        write_take(&a_file, 2_000);
        write_take(&b_file, 2_000);
        let mut e = Engine::default();
        let a = armed(&mut e, "A", "mono", "In 1");
        let b = armed(&mut e, "B", "mono", "In 9");
        let takes = vec![
            Take { track: a, path: a_file.clone(), channels: 1, bus: false, input_offset: 30 },
            Take { track: b, path: b_file.clone(), channels: 1, bus: false, input_offset: -20 },
        ];
        let files = || vec![(a, a_file.clone()), (b, b_file.clone())];
        // A punch: take A covers 1_030.., take B 980..; the punch keeps 1_100..1_300 of each.
        let plan = Recording {
            start: 1_000,
            pass: None,
            punch: Some(Range::new(1_100, 1_300)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes,
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, files());
        assert_eq!(passes(&e, a), [vec![("A_01".into(), 1_100, 200, 70)]]);
        assert_eq!(passes(&e, b), [vec![("B_01".into(), 1_100, 200, 120)]]);
        e.execute("edit.undo", &json!({})).unwrap();
        // Loop passes of 800 from 1_000 and a placement offset of 100, each take on a playlist of
        // its own: each take's passes start at the loop start from its own sample (100 - 30 = 70
        // for A, 100 + 20 = 120 for B), and the second pass is 800 samples on in each.
        let plan = Recording { start: 1_000, pass: Some(800), punch: None, placement_offset: 100, new_playlists: true, ..plan };
        place_recording(&mut e, &plan, files());
        assert_eq!(passes(&e, a), [vec![("A_01-02".into(), 1_000, 800, 870)], vec![("A_01-01".into(), 1_000, 800, 70)]]);
        assert_eq!(passes(&e, b), [vec![("B_01-02".into(), 1_000, 800, 920)], vec![("B_01-01".into(), 1_000, 800, 120)]]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A plan autosaved before input offsets existed reads with none, and one saved with them
    /// keeps them, so a take recovered after a crash is placed as the finished pass would have.
    #[test]
    fn a_plan_keeps_its_input_offsets_and_an_older_one_has_none() {
        let take = Take { track: TrackId(3), path: PathBuf::from("Vox_01.wav"), channels: 2, bus: false, input_offset: 42 };
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        };
        let saved = serde_json::to_value(&plan).unwrap();
        assert_eq!(serde_json::from_value::<Recording>(saved.clone()).unwrap(), plan);
        let mut older = saved;
        older["takes"][0].as_object_mut().unwrap().remove("input_offset");
        assert_eq!(serde_json::from_value::<Recording>(older).unwrap().takes[0].input_offset, 0);
    }

    /// A take placed while the transport runs on (a punch-out) is decoded into memory, however
    /// long, so no stream is opened under the audio thread; the same take placed once stopped
    /// streams.
    #[test]
    fn a_take_placed_while_playing_is_decoded() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-playing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        e.transport.playing = true;
        let plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(5_000, 9_000)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(vox, path.clone())]);
        let (src, streamed) = last_take(&e);
        assert!(!streamed && !src.unsaved && src.frames == 20_000, "{src:?}");
        e.execute("edit.undo", &json!({})).unwrap();
        e.transport.playing = false;
        place_recording(&mut e, &plan, vec![(vox, path)]);
        assert!(last_take(&e).1, "once stopped the take streams");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A streamed take survives a save where it is (its file is not written again) and a save
    /// to another folder: both open again to the same audio.
    #[test]
    fn a_streamed_take_opens_again_after_a_save() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-reopen-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let session = dir.join("Song/Song.scraft").to_string_lossy().into_owned();
        e.execute("session.save_as", &json!({"path": session})).unwrap();
        let path = dir.join("Song/Audio Files/Vox_01.wav");
        write_take(&path, 20_000);
        add_recording(&mut e, 1_000, vec![(vox, path)], None);
        assert!(last_take(&e).1);
        let range = Range::new(0, 25_000);
        let heard = soundcraft_mix::render_range(e.session(), range, 1_024);
        assert_eq!(save_session(&mut e, &session).unwrap(), 0, "the take is saved where it was recorded");
        let copy = dir.join("Copy/Song.scraft").to_string_lossy().into_owned();
        super::super::session::save_session_copy(&mut e, &copy).unwrap();
        for saved in [&session, &copy] {
            let mut back = Engine::default();
            assert_eq!(super::super::session::open_session(&mut back, saved).unwrap(), Vec::<String>::new());
            let (src, streamed) = last_take(&back);
            assert!(streamed && src.frames == 20_000, "{saved}: {src:?}");
            assert_eq!(soundcraft_mix::render_range(back.session(), range, 1_024), heard, "{saved}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take long enough to stream that is held over an edit-locked clip keeps its file, streamed,
    /// through Undo, Redo, Save and Save As, and Place Held Takes places that audio: what plays is
    /// what the same take placed over the clip at the end of its pass plays.
    #[test]
    fn a_held_long_take_streams_through_undo_redo_and_saves() {
        use super::super::{OverEditLocked, place_held_takes};
        let dir = std::env::temp_dir().join(format!("soundcraft-held-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let range = Range::new(0, 40_000);
        let mut heard = Vec::new();
        for over in [OverEditLocked::Place, OverEditLocked::Keep] {
            let song = dir.join(over.name());
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            let session = song.join("Song/Song.scraft").to_string_lossy().into_owned();
            e.execute("session.save_as", &json!({"path": session})).unwrap();
            let base = song.join("Song/Audio Files/Vox_01.wav");
            write_take_of(&base, 30_000, 0.1);
            add_recording(&mut e, 0, vec![(vox, base)], None);
            let locked = e.session().track(vox).unwrap().clips()[0].id.0;
            e.execute("clip.edit_lock", &json!({"clips": [locked]})).unwrap();
            let path = song.join("Song/Audio Files/Vox_02.wav");
            write_take(&path, 20_000);
            e.over_edit_locked = over;
            add_recording(&mut e, 5_000, vec![(vox, path)], None);
            let (src, streamed) = last_take(&e);
            assert!(streamed && src.frames == 20_000, "{over:?}: the take plays from its file: {src:?}");
            if over == OverEditLocked::Keep {
                assert_eq!(e.locked_takes.held.len(), 1, "the take is held");
                for step in ["edit.undo", "edit.redo"] {
                    e.execute(step, &json!({})).unwrap();
                }
                assert_eq!(save_session(&mut e, &session).unwrap(), 0, "the take is saved where it was recorded");
                let copy = song.join("Copy/Song.scraft").to_string_lossy().into_owned();
                e.execute("session.save_as", &json!({"path": copy})).unwrap();
                let done = place_held_takes(&mut e);
                assert_eq!((done.clips.len(), done.left_out), (1, 0), "{done:?}");
                let s = e.session();
                let placed = s.track(vox).unwrap().clips().iter().find(|c| c.start == 5_000).and_then(Clip::source).unwrap();
                assert!(soundcraft_mix::streamed(s.pool.get(placed).unwrap()).is_some(), "the placed take still plays from its file");
            }
            heard.push(soundcraft_mix::render_range(e.session(), range, 1_024));
        }
        assert!(heard[1][0][10_000].abs() > 0.0, "the take sounds");
        assert_eq!(heard[0], heard[1], "the held take placed plays as the take placed at the end of its pass");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stop_repairs_a_bus_take_at_the_session_rate_when_the_input_rate_differs() {
        let mut e = Engine::default();
        let track = armed(&mut e, "Print", "mono", "Mix");
        let path = std::env::temp_dir().join(format!("soundcraft-bus-header-{}.wav", std::process::id()));
        let header = take_header(&path, e.session().sample_rate.hz(), 1, 100).unwrap();
        std::fs::write(&path, [header, vec![0; 480 * 4]].concat()).unwrap();
        let take = Take { track, path: path.clone(), channels: 1, bus: true, input_offset: 0 };
        let plan = Recording {
            start: 0,
            pass: None,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 44_100,
            takes: vec![take],
            new_playlists: false,
            placed: Vec::new(),
        };
        let placed = finish_recording(&mut e, &plan, vec![(track, path.clone())]);
        assert!(placed.load_errors.is_empty(), "{:?}", placed.load_errors);
        assert_eq!(e.session().track(track).unwrap().clips()[0].length, 480);
        let _ = std::fs::remove_file(path);
    }

    /// A take recorded at another rate than the session's is converted into memory, however long.
    #[test]
    fn a_take_at_another_rate_is_still_converted() {
        let dir = std::env::temp_dir().join(format!("soundcraft-take-rate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        let frames = 20_000;
        let mut bytes = craft_audio::wav_float_header(44_100, 1, frames).unwrap();
        bytes.extend((0..frames).flat_map(|i| (i as f32 / frames as f32 - 0.5).to_le_bytes()));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        let _threshold = super::super::session::StreamThreshold::set(1 << 12);
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        add_recording(&mut e, 0, vec![(vox, path)], None);
        let (src, streamed) = last_take(&e);
        assert!(!streamed && src.unsaved, "{src:?}");
        assert!(src.frames > frames, "converted up to the session's rate: {}", src.frames);
        let audio = e.session().pool.get(src.id).expect("its audio");
        assert_eq!(crate::io::noted(audio), Some(crate::io::InMemory::Rate { file: 44_100, session: 48_000 }), "and the report says so");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A take file holds what can be placed and opened again: the import limit at the session's
    /// rate, and at another rate also no more than a conversion keeps per channel.
    #[test]
    fn a_take_file_holds_what_the_session_can_read_back() {
        let (import, converted) = (MAX_IMPORT_SAMPLES as u64, soundcraft_dsp::offline::MAX_OFFLINE_SAMPLES as u64);
        assert_eq!(take_file_samples(48_000, 48_000), import);
        assert_eq!(take_file_samples(96_000, 48_000), converted * 2);
        assert_eq!(take_file_samples(44_100, 48_000), converted * 44_100 / 48_000);
        assert_eq!(take_file_samples(192_000, 8_000), import);
        assert_eq!(take_part(Path::new("/s/Audio Files/Gtr_12.wav"), 2), Path::new("/s/Audio Files/Gtr_12-2.wav"));
    }

    #[test]
    fn a_take_shows_the_pass_under_way_within_the_punch_while_it_records() {
        assert_eq!(live_span(1_000, None, None, 0), None);
        assert_eq!(live_span(1_000, None, None, 500), Some((1_000, Range::new(1_000, 1_500))));
        assert_eq!(live_span(1_000, Some(400), None, 900), Some((200, Range::new(1_000, 1_100))));
        assert_eq!(live_span(1_000, Some(400), None, 800), None);
        let punch = Some(Range::new(1_200, 1_400));
        assert_eq!(live_span(1_000, None, punch, 150), None);
        assert_eq!(live_span(1_000, None, punch, 500), Some((1_000, Range::new(1_200, 1_400))));
    }

    #[test]
    fn compensated_origin_is_used_before_punch_crop_and_can_precede_session_zero() {
        let dir = std::env::temp_dir().join(format!("soundcraft-compensated-{}", std::process::id()));
        let path = dir.join("Take.wav");
        write_take(&path, 1_500);
        let mut e = Engine::default();
        let track = armed(&mut e, "Take", "mono", "In 1");
        let mut plan = Recording {
            start: 0,
            pass: None,
            punch: Some(Range::new(400, 1000)),
            placement_offset: 128,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        place_recording(&mut e, &plan, vec![(track, path.clone())]);
        let clip = &e.session().track(track).unwrap().clips()[0];
        assert_eq!((clip.start, clip.source_offset(), clip.length), (400, 528, 600));
        e.execute("edit.undo", &json!({})).unwrap();
        plan.punch = None;
        place_recording(&mut e, &plan, vec![(track, path)]);
        let clip = &e.session().track(track).unwrap().clips()[0];
        assert_eq!((clip.start, clip.source_offset(), clip.length), (0, 128, 1372));
        assert_eq!(live_span_placed(plan.start, plan.placement_offset, None, plan.crop(), 1500), Some((-128, Range::new(0, 1372))));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Loop recording with a measured delay: the delay is taken off the head once, and every pass
    /// after it is whole.
    #[test]
    fn compensated_loop_passes_stay_whole() {
        let passes = kept_spans(1_000, 128, 128 + 3 * 400 + 40, Some(400), None, Ended::Stopped);
        let kept: Vec<_> = passes.iter().map(|(_, span, at)| (*at, span.start, span.len())).collect();
        assert_eq!(kept, [(1_000, 128, 400), (1_000, 528, 400), (1_000, 928, 400)], "the 40-frame tail is under half a pass");
    }

    /// Loop recording whose take starts late (a negative correction): the first pass starts late
    /// and ends at the loop end; every pass after it starts at the loop start.
    #[test]
    fn a_late_loop_take_keeps_its_passes_on_the_loop() {
        let passes = kept_spans(1_000, -128, 272 + 2 * 400 + 40, Some(400), None, Ended::Stopped);
        let kept: Vec<_> = passes.iter().map(|(_, span, at)| (*at, span.start, span.len())).collect();
        assert_eq!(kept, [(1_128, 0, 272), (1_000, 272, 400), (1_000, 672, 400)], "the 40-frame tail is under half a pass");
    }

    /// The live take shows what placement keeps when the correction moves a loop take.
    #[test]
    fn a_compensated_loop_take_shows_the_pass_placement_keeps() {
        // 128 frames early: the first 128 are dropped, so 500 captured frames fill [1000, 1372).
        let crop = Some(Range::new(1_000, soundcraft_time::MAX_POSITION));
        assert_eq!(live_span_placed(1_000, 128, Some(400), crop, 500), Some((872, Range::new(1_000, 1_372))));
        assert_eq!(live_span_placed(1_000, 128, Some(400), crop, 600), Some((472, Range::new(1_000, 1_072))));
        // 128 frames late: the first pass holds 272 frames from 1128, then the loop starts over.
        assert_eq!(live_span_placed(1_000, -128, Some(400), None, 200), Some((1_128, Range::new(1_128, 1_328))));
        assert_eq!(live_span_placed(1_000, -128, Some(400), None, 500), Some((728, Range::new(1_000, 1_228))));
        // Without a loop a late take just starts late.
        assert_eq!(live_span_placed(1_000, -128, None, None, 500), Some((1_128, Range::new(1_128, 1_628))));
    }

    /// A loop take long enough to stream plays from its own file once it is placed with the
    /// transport stopped, and sounds as the same take held in memory; a shorter take of the same
    /// recording, and every take placed while the transport runs on, is held in memory.
    #[test]
    fn a_long_loop_take_plays_from_its_file_once_stopped() {
        let dir = std::env::temp_dir().join(format!("soundcraft-loop-take-stream-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("Audio Files/Vox_01.wav");
        // Two passes of 8,000 and a last one of 4,500, past its middle.
        write_take(&path, 20_500);
        let _threshold = super::super::session::StreamThreshold::set(5_000);
        let mut heard = Vec::new();
        for playing in [false, true] {
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            e.transport.playing = playing;
            assert_eq!(add_recording(&mut e, 0, vec![(vox, path.clone())], Some(8_000)).len(), 1);
            let s = e.session();
            let takes: Vec<_> =
                s.sources.iter().map(|x| (x.name.as_str(), soundcraft_mix::streamed(s.pool.get(x.id).unwrap()).is_some(), x.frames)).collect();
            let stopped = !playing;
            // (the recorded file, which the clip on the track is cut from, streams as any take does)
            let expected = [("Vox_01-01", stopped, 8_000), ("Vox_01-02", stopped, 8_000), ("Vox_01-03", false, 4_500), ("Vox_01", stopped, 20_500)];
            assert_eq!(takes, expected, "playing: {playing}");
            for src in &s.sources {
                assert!(!src.unsaved && Path::new(&src.path).is_file(), "{} plays from a file", src.name);
                assert_eq!(Path::new(&src.path) == path, src.name == "Vox_01", "{}", src.name);
            }
            // The first take, on a playlist of its own, as the track would play it.
            e.execute("edit.undo", &json!({})).unwrap();
            let plan = Recording {
                start: 0,
                pass: Some(8_000),
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![],
                new_playlists: true,
                placed: Vec::new(),
            };
            place_recording(&mut e, &plan, vec![(vox, path.clone())]);
            e.session_mut().track_mut(vox).unwrap().active_playlist = 1;
            assert_eq!(passes(&e, vox)[1], [("Vox_01-01".to_string(), 0, 8_000, 0)]);
            heard.push(soundcraft_mix::render_range(e.session(), Range::new(0, 8_000), 1_024));
        }
        assert!(heard[0][0].iter().any(|v| v.abs() > 0.1), "the take sounds");
        assert_eq!(heard[0], heard[1], "a streamed take sounds as one held in memory");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loop_take_stopped_before_the_middle_of_its_first_pass_is_discarded() {
        // Stopped before the middle of the first pass: the take is discarded, so nothing goes on
        // the track or into the Clip List, and there is nothing to undo. Once the recording is
        // finished, its file is removed, as a pass stopped in the pre-roll leaves none.
        let dir = std::env::temp_dir().join(format!("soundcraft-short-loop-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let undo_before = e.undo_label().map(str::to_string);
        let take = dir.join("Audio Files/Short Loop.wav");
        write_take(&take, 499);
        let plan = Recording {
            start: 700,
            pass: Some(400),
            punch: Some(Range::new(1_000, 1_400)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        assert!(place_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(e.session().sources.is_empty(), "the take is not in the Clips list");
        assert_eq!(e.undo_label().map(str::to_string), undo_before, "nothing to undo");
        assert!(take.exists(), "placing alone leaves the file");
        assert!(finish_recording(&mut e, &plan, vec![(vox, take.clone())]).clips.is_empty());
        assert!(!take.exists(), "the discarded take's file is removed");
        // A kept loop take keeps the recorder's file beside its numbered takes.
        let kept = dir.join("Audio Files/Long Loop.wav");
        write_take(&kept, 800);
        assert_eq!(finish_recording(&mut e, &plan, vec![(vox, kept.clone())]).clips.len(), 1);
        assert!(kept.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What is kept beside the clips a take covers, their Clip Effects and what Step Swing remembers, comes back with them.
    #[test]
    fn discarding_a_take_gives_back_the_settings_of_the_clips_it_covered() {
        use super::super::midi_take::{MidiTakeEvent, add_midi_recording};
        let dir = std::env::temp_dir().join(format!("soundcraft-discard-effects-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let base = dir.join("Audio Files/Base.wav");
        write_take(&base, 1_000);
        let clip = add_recording(&mut e, 5_000, vec![(vox, base)], None)[0];
        e.execute("clip.effects_set", &json!({"clip": clip.0, "params": {"gain": 6.0}})).unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [vox.0], "value": false})).unwrap();
        let keys = e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap();
        e.execute("mix.record_arm", &json!({"tracks": [keys], "value": true})).unwrap();
        let ev = |at, status, data1| MidiTakeEvent { at, device: 0, status, data1, data2: 100, echo: false };
        // One note on each sixteenth of a bar.
        let notes: Vec<_> = (0..16).flat_map(|i| [ev(i * 6_000, 0x90, 60), ev(i * 6_000 + 3_000, 0x80, 60)]).collect();
        let part = add_midi_recording(&mut e, Range::new(0, 96_000), &notes, &[], false).clips[0];
        e.execute("midi.step_swing", &json!({"clip": part.0, "amount": 50})).unwrap();
        let before = e.session_arc();
        let kept = |s: &Session| (s.edit.values.clone(), s.edit.flags.clone(), s.tracks.clone());

        let take = dir.join("Audio Files/Vox_01.wav");
        write_take(&take, 3_000);
        finish_recording(
            &mut e,
            &Recording {
                start: 4_000,
                pass: None,
                punch: None,
                placement_offset: 0,
                record_offset: 0,
                rate: 48_000,
                takes: vec![],
                new_playlists: false,
                placed: Vec::new(),
            },
            vec![(vox, take)],
        );
        let step = e.undo_step().unwrap();
        assert!(!e.session().edit.values.keys().any(|key| key.starts_with("clip_fx.")), "the covered clip's went with it");
        assert!(e.discard_take(step));
        assert_eq!(kept(e.session()), kept(&before), "an audio take over a whole clip");

        add_midi_recording(&mut e, Range::new(48_000, 96_000), &[ev(60_000, 0x90, 64), ev(70_000, 0x80, 64)], &[], false);
        let step = e.undo_step().unwrap();
        assert_ne!(e.session().edit.flags, before.edit.flags, "what the cut took from the swing is forgotten");
        assert!(e.discard_take(step));
        assert_eq!(kept(e.session()), kept(&before), "a MIDI take over half a clip");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The room tone and a plugin's sample play the take's audio without changing any clip.
    #[test]
    fn cancel_take_keeps_a_take_the_room_tone_or_a_plugin_plays() {
        let dir = std::env::temp_dir().join(format!("soundcraft-discard-played-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for plugin in [false, true] {
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            let take = dir.join(format!("Audio Files/Vox-{plugin}.wav"));
            write_take(&take, 24_000);
            let clip = add_recording(&mut e, 0, vec![(vox, take)], None)[0];
            let step = e.undo_step().unwrap();
            let source = e.session().find_clip(clip).unwrap().1.source().unwrap();
            if plugin {
                let keys = e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap()["tracks"][0].as_u64().unwrap();
                e.session_mut().track_mut(TrackId(keys)).unwrap().instrument.as_mut().unwrap().sample = Some(source);
            } else {
                e.execute("edit.room_tone_set", &json!({"clip": clip.0})).unwrap();
                assert_eq!(e.session().room_tone.map(|t| t.source), Some(source));
            }
            // No clip changed: only the room tone or the plugin plays the audio besides the take.
            let doc = e.session_arc();
            assert!(!e.discard_take(step), "plugin: {plugin}");
            assert!(Arc::ptr_eq(&doc, &e.session_arc()) && e.session().sources.iter().any(|s| s.id == source));
            assert!(e.session().pool.get(source).is_some());
            // Redo and Undo still hold what plays it.
            assert!(e.undo());
            assert!(!e.discard_take(step), "plugin: {plugin}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Only the left piece keeps its id. A setting on the other piece has nowhere to go after Cancel Take.
    #[test]
    fn cancel_take_protects_later_clip_settings_on_either_side_of_the_punch() {
        let dir = std::env::temp_dir().join(format!("soundcraft-discard-pieces-{}", std::process::id()));
        let base = dir.join("Audio Files/Base.wav");
        write_take(&base, 6_000);
        for (right, conform) in [(false, false), (true, false), (true, true)] {
            let mut e = Engine::default();
            let vox = armed(&mut e, "Vox", "mono", "In 1");
            let clip = add_recording(&mut e, 0, vec![(vox, base.clone())], None)[0];
            let take = dir.join(format!("Audio Files/Vox-{right}-{conform}.wav"));
            write_take(&take, 1_000);
            add_recording(&mut e, 2_000, vec![(vox, take)], None);
            let step = e.undo_step().unwrap();
            let start = if right { 3_000 } else { 0 };
            let piece = e.session().track(vox).unwrap().clips().iter().find(|c| c.start == start).unwrap().id;
            assert_eq!(piece == clip, !right);
            let placed = e.session_arc();
            if conform {
                // At the current speed this only records the clip's tempo and lengths.
                e.execute("clip.conform_to_tempo", &json!({"clip": piece.0})).unwrap();
            } else {
                e.execute("clip.effects_set", &json!({"clip": piece.0, "params": {"gain": 6.0}})).unwrap();
            }
            assert_eq!(placed.track(vox).unwrap().clips(), e.session().track(vox).unwrap().clips());
            let set = e.session().edit.values.clone();
            assert_ne!(set, placed.edit.values);
            assert_eq!(e.discard_take(step), !right);
            assert_eq!(e.session().edit.values, set);
            assert!(e.undo());
            assert_ne!(e.session().edit.values, set);
            if right {
                assert!(!e.discard_take(step), "Redo still holds the edit to the right piece");
            }
            assert!(e.redo());
            assert_eq!(e.session().edit.values, set);
            assert_eq!(e.session().track(vox).unwrap().clips().len(), if right { 3 } else { 1 });
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_loop_take_whose_file_cannot_be_read_reports_it_beside_no_clips() {
        // Past the middle of the first pass, but the take's file is missing: placement says the
        // file failed, so the caller does not report an early stop.
        let dir = std::env::temp_dir().join(format!("soundcraft-unreadable-loop-{}", std::process::id()));
        let mut e = Engine::default();
        let vox = armed(&mut e, "Vox", "mono", "In 1");
        let undo_before = e.undo_label().map(str::to_string);
        let plan = Recording {
            start: 700,
            pass: Some(400),
            punch: Some(Range::new(1_000, 1_400)),
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: vec![],
            new_playlists: false,
            placed: Vec::new(),
        };
        let placed = place_recording(&mut e, &plan, vec![(vox, dir.join("Audio Files/Gone.wav"))]);
        assert!(placed.clips.is_empty());
        assert_eq!(placed.load_errors.len(), 1, "{placed:?}");
        assert!(placed.load_errors[0].contains("Gone.wav"), "{placed:?}");
        assert_eq!(e.undo_label().map(str::to_string), undo_before, "nothing to undo");
        // A take that was read and stopped early has no load error.
        let take = dir.join("Audio Files/Short Loop.wav");
        write_take(&take, 499);
        let placed = place_recording(&mut e, &plan, vec![(vox, take)]);
        assert_eq!(placed, PlacedRecording::default());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn loop_passes_start_after_preroll_and_keep_only_a_majority_tail() {
        let selection = Some(Range::new(1_000, 1_400));
        let clips = |len| kept_spans(700, 0, len, Some(400), selection, Ended::Stopped);
        assert!(clips(499).is_empty(), "an early stop on the first pass places no clip");
        assert!(clips(500).is_empty(), "at the midpoint no majority was recorded");
        assert_eq!(clips(501), vec![(0, Range::new(300, 501), 1_000)]);
        let full = vec![(0, Range::new(300, 700), 1_000), (1, Range::new(700, 1_100), 1_000), (2, Range::new(1_100, 1_500), 1_000)];
        assert_eq!(clips(1_700), full);
        let mut with_tail = full;
        with_tail.push((3, Range::new(1_500, 1_701), 1_000));
        assert_eq!(clips(1_701), with_tail);
        let goes_on = kept_spans(700, 0, 499, Some(400), selection, Ended::CutOff);
        assert_eq!(goes_on, [(0, Range::new(300, 499), 1_000)], "the take goes on: recovery places the rest");
        assert_eq!(live_span(700, Some(400), selection, 200), None);
        assert_eq!(live_span(700, Some(400), selection, 310), Some((700, Range::new(1_000, 1_010))));
        assert_eq!(live_span(700, Some(400), selection, 700), None);
        assert_eq!(live_span(700, Some(400), selection, 730), Some((300, Range::new(1_000, 1_030))));
    }
}
