//! Import Audio reads and decodes on a worker thread, so the app keeps drawing and stays usable
//! while a long file loads (issue #597). When the audio is ready it is handed to the engine
//! (`Engine::offer_import`) and `file.import_audio` runs as before, now only placing the clip:
//! undo, the journal, the CLI, MCP and the control channel see the same command, and calls from
//! the control channel still run synchronously. Import Video goes the same way (issue #2252): the movie is read and
//! its soundtrack decoded on the worker (`prepare_movie`, `Engine::offer_movie`), and `file.import_video` places.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use serde_json::Value;
use soundcraft_engine::file_access;
use soundcraft_engine::io::same_bounce_file;
use std::collections::VecDeque;
use std::path::Path;

/// What the status line says when a MIDI import replaced the session's tempo or meter map
/// (#1702). The desktop command path and the browser's import both use it.
pub fn midi_tempo_replaced() -> &'static str {
    crate::localization::text("The MIDI file's tempo and meter replaced the session's.")
}

/// Imports waiting and the one decoding now. One file decodes at a time: each can take gigabytes.
#[derive(Default)]
pub struct Imports {
    queue: VecDeque<Queued>,
    /// What the files of this batch could not do (one that failed, a damaged one), with the session each went into:
    /// said until the batch is over ([`end_batch`]), not only until the next file lands.
    warnings: Vec<(u64, String)>,
    /// More files of the same drop follow the one being placed now, so it isn't the last yet.
    pub(crate) more_dropped: bool,
    #[cfg(not(target_arch = "wasm32"))]
    running: Option<Running>,
    /// Cancelled imports whose workers are still stopping: closing the app waits for them, so a
    /// conversion removes its part file instead of being cut off mid-write. Each is kept with the
    /// folder it converts into: a file it has written there is removed when its result is dropped.
    #[cfg(not(target_arch = "wasm32"))]
    stopping: Vec<(Worker, Option<std::path::PathBuf>)>,
    /// How many files this queue started reading itself.
    #[cfg(test)]
    pub(crate) spawned: usize,
}

/// What a caller of [`place`] already has of the file.
pub(crate) enum Prepared {
    /// Nothing: the file is read in its turn.
    No,
    /// The audio, decoded for this session's rate.
    Ready(Box<soundcraft_engine::io::DecodedImport>),
    /// A worker that is decoding it for `rate` and will send it here.
    #[cfg(not(target_arch = "wasm32"))]
    Decoding { rate: u32, rx: Decoding },
}

/// Where a worker sends the file it decoded.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Decoding = std::sync::mpsc::Receiver<Result<soundcraft_engine::io::DecodedImport, String>>;

/// How long closing the app waits for import workers to stop. A conversion stops within a block;
/// an in-memory decode can't stop early, and is left to finish on its own after this.
#[cfg(not(target_arch = "wasm32"))]
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// An import waiting its turn, with the folders in force when it was asked for: an agent's import
/// stays inside the agent's folders when it runs later, outside the agent's input.
struct Queued {
    kind: Kind,
    params: Value,
    roots: Option<Roots>,
    /// The document (`SoundApp::doc_epoch`) the import is for: the one a movie was chosen in with File › Import ›
    /// Video, or the one a file was aimed at a place in (a track it was dropped on) or waited for to open. It is
    /// dropped rather than placed in a session opened meanwhile, whose tracks can have the same ids. `None` goes to
    /// whichever session is open, as a picked audio file always did, and a movie that was opened ([`open_movie`]).
    doc: Option<u64>,
    /// The file's audio, when it was decoded already (while it hovered) but an earlier import was still running or
    /// waiting: it is placed in its turn, without reading the file again.
    ready: Option<Box<soundcraft_engine::io::DecodedImport>>,
    /// How often a movie was read again because its file changed while it was read.
    tries: u8,
}

/// How often a movie whose file changed while it was read is read again before the import gives up.
const MOVIE_RETRIES: u8 = 2;

impl Queued {
    #[cfg(any(unix, windows))]
    fn external(&self) -> bool {
        linking(&self.params) || self.params.get("media_folder").is_some_and(Value::is_string)
    }

    fn new(app: &SoundApp, kind: Kind, params: Value) -> Self {
        let doc = (kind != Kind::Audio).then_some(app.doc_epoch);
        Self { kind, params, roots: file_access::current(), doc, ready: None, tries: 0 }
    }

    /// An audio file aimed at a place in the open document.
    fn aimed(app: &SoundApp, params: Value) -> Self {
        Self { doc: Some(app.doc_epoch), ..Self::new(app, Kind::Audio, params) }
    }
}

/// What a queued file is imported as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `file.import_audio`.
    Audio,
    /// `file.import_video`: the picture and the soundtrack.
    Movie,
    /// `file.import_dawproject`: the tracks of another program's song.
    Dawproject,
}

impl Kind {
    fn command(self) -> &'static str {
        match self {
            Kind::Audio => "file.import_audio",
            Kind::Movie => "file.import_video",
            Kind::Dawproject => "file.import_dawproject",
        }
    }
}

/// What the worker made of a file.
#[cfg(not(target_arch = "wasm32"))]
enum Ready {
    Audio(Box<soundcraft_engine::io::DecodedImport>),
    Movie(Box<soundcraft_engine::io::PreparedMovie>),
    Dawproject(Box<soundcraft_engine::dawproject::DawprojectRead>),
}

type Roots = std::sync::Arc<file_access::AutomationRoots>;

/// The worker reading a file, by who started it.
#[cfg(not(target_arch = "wasm32"))]
enum Worker {
    /// This queue, in the file's turn.
    Queue(std::sync::mpsc::Receiver<Result<Ready, String>>),
    /// The Edit window, while the file hovered over it, before it was dropped ([`Prepared::Decoding`]). It holds
    /// the audio in memory and so refuses a file too long for that, or for the room the session has for audio that
    /// could play from disk: when it fails, the file is read again in its turn, as a picked file is, which converts
    /// such a file instead.
    Hover(Decoding),
}

#[cfg(not(target_arch = "wasm32"))]
impl Worker {
    /// What it made of the file, once it has.
    fn try_recv(&self) -> Result<Result<Ready, String>, std::sync::mpsc::TryRecvError> {
        match self {
            Worker::Queue(rx) => rx.try_recv(),
            Worker::Hover(rx) => rx.try_recv().map(|done| done.map(|audio| Ready::Audio(Box::new(audio)))),
        }
    }

    /// Waits until it has stopped, at most until `deadline`. What it sends is dropped unplaced, which removes a
    /// converted file.
    fn wait(self, deadline: std::time::Instant) {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match self {
            Worker::Queue(rx) => drop(rx.recv_timeout(left)),
            Worker::Hover(rx) => drop(rx.recv_timeout(left)),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
struct Running {
    job: Queued,
    /// A Link cancelled because another document opened: its slot is kept until the decoder
    /// returns, and what it sends is dropped.
    cancelled: bool,
    name: String,
    /// The session rate the audio is decoded for.
    rate: u32,
    /// The session it is decoded for ([`soundcraft_engine::Engine::session_serial`]): a file
    /// converted into that session's folder belongs to no other.
    session: u64,
    /// Where it writes a file too long to hold in memory; none for a link or a Media Folder copy.
    converts_into: Option<std::path::PathBuf>,
    /// How many samples the session could still hold when this queue's worker started reading
    /// ([`soundcraft_engine::io::remaining_decoded_audio`]); 0 for a hover decode, which [`needs_reading`] judges.
    room: u64,
    rx: Worker,
    /// A song that is read and waits for its place ([`finish`]).
    ready: Option<Ready>,
    /// Stops a conversion ([`soundcraft_engine::io::LargeImport::cancel`]).
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Imports {
    /// The app is closing: stop the running import and wait a little for the workers, so no
    /// conversion is cut off with its part file still in a session's folder.
    fn drop(&mut self) {
        self.cancel();
        let deadline = std::time::Instant::now() + STOP_WAIT;
        for (rx, _) in self.stopping.drain(..) {
            rx.wait(deadline);
        }
    }
}

impl Imports {
    /// A link or Media Folder copy belongs to the document where it was requested.
    #[cfg(any(unix, windows))]
    pub(crate) fn cancel_links(&mut self) {
        self.queue.retain(|q| !q.external());
        // A decoder may still own a large buffer. Keep its slot until it returns,
        // even if the new document immediately queues another import.
        if let Some(r) = self.running.as_mut()
            && r.job.external()
        {
            r.cancelled = true;
        }
    }

    /// Whether a file is decoding or waiting.
    pub fn busy(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.running.is_some() {
            return true;
        }
        !self.queue.is_empty()
    }

    /// How many files wait their turn.
    pub(crate) fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// Aims the files queued after the first `from` at the document `doc`.
    pub(crate) fn aim_from(&mut self, from: usize, doc: u64) {
        for job in self.queue.iter_mut().skip(from) {
            job.doc = Some(doc);
        }
    }

    /// Whether writing `destination` could meet an import: a file the running or a waiting one
    /// reads, or a WAV in the folder the running one, or a cancelled one still stopping, converts
    /// into (a cancelled one removes what it wrote when its result is dropped). A Media Folder copy
    /// takes a new, unique name and never replaces a file, so only what it reads counts.
    pub(crate) fn uses(&self, destination: &Path) -> bool {
        let reads = |job: &Queued| reads_file(&job.params, destination);
        #[cfg(not(target_arch = "wasm32"))]
        {
            let wav = destination.extension().is_some_and(|e| e.eq_ignore_ascii_case("wav"));
            let converts = |dir: &Option<std::path::PathBuf>| {
                wav && dir.as_deref().zip(destination.parent()).is_some_and(|(dir, parent)| same_bounce_file(parent, dir))
            };
            if self.stopping.iter().any(|(_, dir)| converts(dir)) {
                return true;
            }
            if let Some(r) = &self.running
                && !r.cancelled
                && (converts(&r.converts_into) || reads(&r.job))
            {
                return true;
            }
        }
        self.queue.iter().any(reads)
    }

    /// Stops the file importing now and drops the ones waiting. A conversion stops and removes
    /// its part file; anything the worker still sends is dropped unplaced.
    pub fn cancel(&mut self) {
        self.queue.clear();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(r) = self.running.take() {
            r.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.stopping.push((r.rx, r.converts_into));
        }
    }

    /// The file decoding now (or next, while a cancelled one stops) and how many wait after it.
    fn label(&self) -> Option<(String, usize)> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(r) = &self.running {
            return Some((r.name.clone(), self.queue.len()));
        }
        let next = self.queue.front()?.params.get("path").and_then(Value::as_str)?;
        Some((file_name(next), self.queue.len() - 1))
    }
}

/// Whether an import asked for with `params` reads `destination`.
fn reads_file(params: &Value, destination: &Path) -> bool {
    let one = params.get("path");
    let several = params.get("paths").and_then(Value::as_array);
    one.into_iter().chain(several.into_iter().flatten()).filter_map(Value::as_str).any(|p| same_bounce_file(destination, Path::new(p)))
}

/// Whether a bounce is on its way to replacing a file `params` asks to import: it would read the
/// mix, not the file it was asked for. The status line says so.
fn refuse_bounce_destination(app: &mut SoundApp, params: &Value) -> bool {
    let file = app.bounce.as_ref().map(|job| job.path()).or_else(|| app.waiting_bounce().map(|(_, file)| file));
    let conflict = file.is_some_and(|file| reads_file(params, file));
    if conflict {
        app.ui.say(crate::localization::text("A bounce is writing that file: import it when the bounce has finished").to_owned());
    }
    conflict
}

/// Imports the audio file `params["path"]` names (the `file.import_audio` params) in the
/// background; several `paths` queue one import each. Anything else (no path, the browser) runs the command now.
pub fn start(app: &mut SoundApp, params: Value) {
    // While a bounce renders the file waits in the queue ([`step`]); publication holds it off.
    if crate::bounce::refuse_during_publication(app) || refuse_bounce_destination(app, &params) {
        return;
    }
    // Several picked files: one queue entry each, so they decode one at a time and the app stays responsive.
    if !cfg!(target_arch = "wasm32")
        && params.get("path").is_none()
        && let Some(paths) = params.get("paths").and_then(Value::as_array)
    {
        let singles: Vec<Queued> = paths
            .iter()
            .filter_map(Value::as_str)
            .map(|p| {
                let mut one = params.clone();
                if let Some(o) = one.as_object_mut() {
                    o.remove("paths");
                    o.insert("path".into(), Value::from(p));
                }
                Queued::new(app, Kind::Audio, one)
            })
            .collect();
        if !singles.is_empty() {
            app.imports.queue.extend(singles);
            return;
        }
    }
    queue(app, Kind::Audio, params);
}

/// Imports the movie `params["path"]` names (the `file.import_video` params) in the background, in the same queue
/// as audio files: its picture on the Video track and its soundtrack on a new audio track. Without a path, or in
/// the browser, the command runs now.
pub fn start_video(app: &mut SoundApp, params: Value) {
    queue(app, Kind::Movie, params);
}

/// Imports the tracks of the DAWproject file `params["path"]` names (the `file.import_dawproject` params) in the background, in
/// the same queue as audio files.
pub fn start_dawproject(app: &mut SoundApp, params: Value) {
    if crate::bounce::refuse_during_publication(app) {
        return;
    }
    queue(app, Kind::Dawproject, params);
}

/// [`start_dawproject`] for a file opened as [`open_movie`] opens one: the session given with it gets the tracks.
pub(crate) fn open_dawproject(app: &mut SoundApp, params: Value) {
    let from = app.imports.waiting();
    start_dawproject(app, params);
    if let Some(job) = app.imports.queue.get_mut(from) {
        job.doc = None;
    }
}

/// [`start_video`] for a movie opened as a file ([`crate::dialogs::open_path`]) rather than chosen in the open
/// session: as an opened audio file, it goes to whichever session is open when it is placed. A session file given
/// after it on the command line, or dropped with it, gets it. As with an audio file, one that a bounce is writing is
/// refused.
pub(crate) fn open_movie(app: &mut SoundApp, params: Value) {
    if crate::bounce::refuse_during_publication(app) || refuse_bounce_destination(app, &params) {
        return;
    }
    let from = app.imports.waiting();
    start_video(app, params);
    if let Some(job) = app.imports.queue.get_mut(from) {
        job.doc = None;
    }
}

fn queue(app: &mut SoundApp, kind: Kind, params: Value) {
    if cfg!(target_arch = "wasm32") || params.get("path").and_then(Value::as_str).is_none() {
        run_now(app, kind, params);
        return;
    }
    let queued = Queued::new(app, kind, params);
    app.imports.queue.push_back(queued);
}

/// Imports the file of `params` at a place in the open session (a track, a position under the pointer), using what
/// is `prepared` of it: audio that is ready is placed now, a decode under way is waited for instead of starting
/// another, and otherwise the file is read in its turn. Files are placed in the order they were released: while an
/// import is running or waiting, a file whose audio is ready waits behind it (keeping its audio) rather than being
/// placed ahead of it. If another session is opened before the audio is placed, the import is dropped.
pub(crate) fn place(app: &mut SoundApp, params: Value, prepared: Prepared) {
    let mut job = Queued::aimed(app, params);
    let has_path = job.params.get("path").and_then(Value::as_str).is_some();
    let idle = !app.imports.busy();
    match prepared {
        // Read again in its turn, which copies or converts it into the session.
        Prepared::Ready(decoded) if needs_reading(app, &decoded) => app.imports.queue.push_back(job),
        Prepared::Ready(decoded) if idle => place_ready(app, job, *decoded),
        Prepared::Ready(decoded) => {
            job.ready = Some(decoded);
            app.imports.queue.push_back(job);
        }
        #[cfg(not(target_arch = "wasm32"))]
        Prepared::Decoding { rate, rx } if idle && has_path => {
            // Cancel lets go of it as of any other import; the worker, which holds the audio in memory and can't
            // stop early, is waited for before the next file is read.
            let name = file_name(job.params.get("path").and_then(Value::as_str).unwrap_or_default());
            let (session, cancel) = (app.engine.session_serial(), Default::default());
            app.imports.running = Some(Running {
                job,
                name,
                rate,
                session,
                converts_into: None,
                room: 0,
                rx: Worker::Hover(rx),
                cancel,
                cancelled: false,
                ready: None,
            });
        }
        _ if cfg!(target_arch = "wasm32") || !has_path => {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.kind, job.params));
        }
        _ => app.imports.queue.push_back(job),
    }
}

/// Whether the file of `decoded`, read while it hovered, is to be read again in its turn, as a picked file is.
/// Either it holds a long file in memory, or it plays the original although the open session would have its own
/// copy of a picked file (the original may be on a card about to be ejected), or the session has filled up since
/// and its audio would now take the memory kept for what can't play from disk.
fn needs_reading(app: &SoundApp, decoded: &soundcraft_engine::io::DecodedImport) -> bool {
    decoded.long_in_memory() || decoded.lacks_copy(app.engine.path.is_some()) || !decoded.fits_beside_disk(app.engine.session())
}

/// Places `job`'s file from its audio, decoded already.
fn place_ready(app: &mut SoundApp, job: Queued, decoded: soundcraft_engine::io::DecodedImport) {
    app.engine.offer_import(decoded);
    run_job(app, job);
    app.engine.drop_offered_imports();
}

/// Starts the next import, and places a finished one. Called every frame from `logic`.
pub fn step(app: &mut SoundApp, ctx: &egui::Context) {
    if crate::bounce::under_way(app) {
        return;
    }
    // What finishes now belongs to the session about to open, not the one it replaces.
    if app.opening.pending() {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let said = app.ui.announcements;
        finish(app);
        // An import aimed at a session that is no longer open is not read at all. That takes in one that was
        // decoding when the other session opened and was put back in the queue above.
        let open = app.doc_epoch;
        app.imports.queue.retain(|q| q.doc.is_none_or(|doc| doc == open));
        // A cancelled decode still running holds its memory (an in-memory one can't stop early):
        // the next waits for it, so cancelling and importing again never runs two at once.
        // A file whose audio is ready is placed at once, so the ones behind it need not wait a frame.
        // After a message the next waits a frame: placed in the same one, it would take the message's place unheard.
        while app.ui.announcements == said
            && app.imports.running.is_none()
            && app.imports.stopping.is_empty()
            && let Some(mut job) = app.imports.queue.pop_front()
        {
            match job.ready.take() {
                // Not when the session was saved or filled up while this file waited: it is then read again.
                Some(decoded) if !needs_reading(app, &decoded) => place_ready(app, job, *decoded),
                _ => {
                    spawn(app, job, ctx);
                    break;
                }
            }
        }
        if app.ui.announcements != said && app.imports.busy() {
            ctx.request_repaint();
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        while let Some(mut job) = app.imports.queue.pop_front() {
            match job.ready.take() {
                Some(decoded) => place_ready(app, job, *decoded),
                None => {
                    file_access::confine(job.roots.as_ref(), || run_now(app, job.kind, job.params));
                }
            }
        }
    }
    // Here, after the files were placed: the last of the queue can be placed at once, and another can be asked for
    // before the next step.
    end_batch(app);
}

/// Forgets what the files of a batch could not do, once nothing is imported or waiting. Not as soon as a file is placed:
/// several dropped together, with their audio ready, are placed one by one, and those the window left to the shell
/// ([`SoundApp::take_dropped_files`]) are part of the drop until the shell has opened them.
pub(crate) fn end_batch(app: &mut SoundApp) {
    if !app.imports.busy() && app.host_drops.is_empty() {
        app.imports.warnings.clear();
    }
}

/// The shell has opened the files of a drop the window left to it ([`crate::dialogs::open_dropped_files`]). What one
/// said of itself at once does not hide what a file the window placed from the same drop could not do.
pub(crate) fn drop_opened(app: &mut SoundApp) {
    keep_warnings(app);
    end_batch(app);
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(app: &mut SoundApp, job: Queued, ctx: &egui::Context) {
    let kind = job.kind;
    let params = &job.params;
    let roots = job.roots.clone();
    let path = params.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
    let name = file_name(&path);
    #[cfg(test)]
    {
        app.imports.spawned += 1;
    }
    let rate = app.engine.session().sample_rate.hz();
    let room = soundcraft_engine::io::remaining_decoded_audio(app.engine.session());
    // Taken now: the worker converts at the quality set when the import started.
    let quality = app.engine.src_quality();
    let session = app.engine.session_serial();
    // A long file that can't play from disk as it is gets converted into the session's media folder (#675).
    // When that folder can't be made, a file that fits in memory still imports; one that doesn't
    // is refused as too large, with the reason there is nowhere to convert it. A movie's soundtrack is
    // converted the same way, and without the folder the movie comes in without one that doesn't fit.
    // An import linked, or copied into a Media Folder, is never converted.
    let into_media_folder = params.get("media_folder").is_some_and(Value::is_string);
    let (unsaved, no_folder) = if app.engine.path.is_some() || linking(params) || into_media_folder || kind == Kind::Dawproject {
        (None, None)
    } else {
        match app.unsaved_media_dir() {
            Ok(dir) => (Some(dir), None),
            Err(why) => (None, Some(why)),
        }
    };
    let large = file_access::confine(roots.as_ref(), || soundcraft_engine::io::LargeImport::for_session(&app.engine, unsaved.as_deref()));
    let cancel = large.as_ref().map_or_else(Default::default, |l| std::sync::Arc::clone(&l.cancel));
    let converts_into = large.as_ref().filter(|_| !linking(params) && !into_media_folder && kind != Kind::Dawproject).map(|l| l.dir.clone());
    let (into, wanted, stop) = (soundcraft_engine::dawproject::Target::of(&app.engine), params.clone(), std::sync::Arc::clone(&cancel));
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    #[cfg(any(unix, windows))]
    let (folders, link) = (app.engine.media_catalog.clone(), linking(params));
    #[cfg(any(unix, windows))]
    let media_folder = params.get("media_folder").and_then(Value::as_str).map(std::path::PathBuf::from);
    let work = move || {
        // Reading the file, writing a conversion and removing it all stay inside the folders the
        // import was asked for in, and the file is asked for before it is opened, as the command asks when it
        // reads the file itself.
        let r = file_access::confine(roots.as_ref(), || {
            file_access::check_read(&path)?;
            let ready = match kind {
                Kind::Audio => {
                    #[cfg(any(unix, windows))]
                    let decoded = match &media_folder {
                        Some(folder) => soundcraft_engine::io::decode_into(&path, rate, quality, room, &folders, folder),
                        None if link => soundcraft_engine::io::decode_link(&path, rate, quality, room, &folders),
                        None => soundcraft_engine::io::decode_import_into(&path, rate, quality, room, large.as_ref()),
                    };
                    #[cfg(not(any(unix, windows)))]
                    let decoded = soundcraft_engine::io::decode_import_into(&path, rate, quality, room, large.as_ref());
                    decoded.map(|d| {
                        Ready::Audio(Box::new(match &no_folder {
                            Some(why) => d.without_a_folder(why),
                            None => d,
                        }))
                    })
                }
                Kind::Movie => soundcraft_engine::io::prepare_movie(&path, rate, quality, room, large.as_ref()).map(|m| {
                    Ready::Movie(Box::new(match &no_folder {
                        Some(why) => m.without_a_folder(why),
                        None => m,
                    }))
                }),
                Kind::Dawproject => {
                    let stopped = || stop.load(std::sync::atomic::Ordering::Relaxed);
                    soundcraft_engine::dawproject::DawprojectRead::new(into, &wanted, &stopped).map(|read| Ready::Dawproject(Box::new(read)))
                }
            };
            ready.map_err(|e| e.to_string())
        });
        let r = r.map_err(|e| match &no_folder {
            Some(why) if e.contains("too large") => format!("{e} (nowhere to convert it to: {why})"),
            _ => e,
        });
        let _ = tx.send(r);
        ctx.request_repaint();
    };
    match worker(work) {
        // No status line here: it may hold the previous file's failure, and the progress note names this file.
        Ok(_) => {
            app.imports.running =
                Some(Running { job, name, rate, session, converts_into, room, rx: Worker::Queue(rx), cancel, cancelled: false, ready: None })
        }
        // No thread to spare. A movie is read on a worker or not at all: decoding its soundtrack here would hold
        // the window up. The same goes for a song.
        Err(why) if kind != Kind::Audio => {
            say_problem(app, crate::localized_format!("{name}: could not start reading it ({why})", name = name, why = why));
            keep_warnings(app);
        }
        // An audio file is imported the old way rather than not at all.
        Err(_) => {
            run_job(app, job);
        }
    }
}

/// Starts the import worker `work` on a thread of its own.
#[cfg(not(target_arch = "wasm32"))]
fn worker(work: impl FnOnce() + Send + 'static) -> std::io::Result<()> {
    #[cfg(test)]
    if NO_WORKER.get() {
        return Err(std::io::Error::other("no thread to spare"));
    }
    std::thread::Builder::new().name("audio-import".into()).spawn(work).map(drop)
}

#[cfg(test)]
thread_local! {
    /// Set by a test: no worker thread can start, as on a system with none to spare.
    static NO_WORKER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(not(target_arch = "wasm32"))]
fn finish(app: &mut SoundApp) {
    // Workers that were cancelled: drop what they sent (unplaced), once they have stopped.
    app.imports.stopping.retain(|(rx, _)| matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
    // Another session was opened meanwhile, or the rate changed: what is running is for a session
    // that is gone. Stop it now (a conversion stops within a block and removes its file) and
    // queue it first again, to decode for the session open now once the worker has stopped.
    if app
        .imports
        .running
        .as_ref()
        .is_some_and(|r| !r.cancelled && (r.session != app.engine.session_serial() || r.rate != app.engine.session().sample_rate.hz()))
    {
        if let Some(r) = app.imports.running.take() {
            r.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            app.imports.queue.push_front(r.job);
            app.imports.stopping.push((r.rx, r.converts_into));
        }
        return;
    }
    // A command rendering in the background holds the session as it is: place the import after it.
    if app.work.busy() {
        return;
    }
    // Its tracks are added once playback has stopped, the take is written, and a drag has ended, which holds the session for Undo.
    let taking = app.engine.transport.recording || app.take_tail.is_some() || app.finishing.is_some();
    let held = app.engine.transport.playing || taking || app.gesture.is_some();
    let Some(r) = &mut app.imports.running else { return };
    let held = held && r.job.kind == Kind::Dawproject;
    if held && r.ready.is_some() {
        return;
    }
    let done = match r.ready.take().map_or_else(|| r.rx.try_recv(), |ready| Ok(Ok(ready))) {
        // What could not be read is told at once.
        Ok(Ok(ready)) if held => {
            r.ready = Some(ready);
            return;
        }
        Ok(done) => done,
        Err(std::sync::mpsc::TryRecvError::Empty) => return,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(format!("{}: the import stopped", r.name)),
    };
    let Some(Running { job, rx, converts_into, room, cancelled: false, .. }) = app.imports.running.take() else { return };
    // Meant for a session that is no longer open: not placed in the one that is.
    if job.doc.is_some_and(|doc| doc != app.doc_epoch) {
        return;
    }
    // What the decode started while hovering could not do, reading the file in its turn may: a file too long
    // for memory, or long enough to play from disk, is converted there, and one that plays from disk is copied
    // into a saved session. Its failure is the one that is shown. The session can also fill up while the queue
    // reads a file in its turn: audio or a movie's soundtrack that would now take the memory kept for what can't
    // play from disk is read again too, when there is a folder to convert it into.
    let filled_up = || converts_into.is_some() && soundcraft_engine::io::remaining_decoded_audio(app.engine.session()) < room;
    let read_in_turn = match &done {
        Ok(Ready::Audio(decoded)) if matches!(rx, Worker::Hover(_)) => needs_reading(app, decoded),
        Ok(Ready::Audio(decoded)) => filled_up() && !decoded.fits_beside_disk(app.engine.session()),
        Ok(Ready::Movie(movie)) => filled_up() && !movie.fits_beside_disk(app.engine.session()),
        Ok(Ready::Dawproject(_)) => false,
        Err(_) => matches!(rx, Worker::Hover(_)),
    };
    if read_in_turn {
        app.imports.queue.push_front(job);
        return;
    }
    match done {
        Ok(Ready::Audio(decoded)) => place_ready(app, job, *decoded),
        // With a movie handed over, the command places that one or none: it reads no file on this thread.
        Ok(Ready::Movie(movie)) => {
            app.engine.offer_movie(*movie);
            run_job(app, job);
            app.engine.drop_offered_imports();
        }
        // A track was added to the empty session meanwhile, or the like: read it again for the session as it is now.
        Ok(Ready::Dawproject(read)) if !read.fits(&app.engine) => app.imports.queue.push_front(job),
        Ok(Ready::Dawproject(read)) => {
            app.engine.offer_dawproject(*read);
            run_job(app, job);
            app.engine.drop_offered_imports();
        }
        Err(e) => {
            say_problem(app, crate::localization::error_text(&e));
            keep_warnings(app);
        }
    }
}

/// Imports the file of `job` and says how that went. Placed under the caller's folders too: the command checks
/// the path again.
fn run_job(app: &mut SoundApp, job: Queued) {
    let name = file_name(job.params.get("path").and_then(Value::as_str).unwrap_or_default());
    let before = app.ui.announcements;
    let result = file_access::confine(job.roots.as_ref(), || run_now(app, job.kind, job.params.clone()));
    // The command announced what it had to say itself, a refusal or a warning.
    let placed = result.is_some() && app.ui.announcements == before;
    let mut in_part = false;
    match result {
        Some(result) if job.kind == Kind::Movie => match movie_status(&name, &result) {
            Ok(done) => app.ui.status = done,
            Err(problem) => {
                app.imports.warnings.push((app.engine.session_serial(), problem.clone()));
                app.ui.status = problem;
                in_part = true;
            }
        },
        Some(result) if job.kind == Kind::Dawproject => {
            app.ui.status = dawproject_status(&name, &result);
            in_part = app.ui.status != imported(&name);
            if in_part {
                app.imports.warnings.push((app.engine.session_serial(), app.ui.status.clone()));
            }
        }
        // The status line has the warning.
        Some(result) if !result["warning"].is_null() => app.imports.warnings.push((app.engine.session_serial(), app.ui.status.clone())),
        Some(_) if linking(&job.params) => app.ui.status = crate::localized_format!("Linked {name}", name = name),
        Some(_) => app.ui.status = imported(&name),
        #[cfg(not(target_arch = "wasm32"))]
        None if app.engine.offered_movie_was_refused() => read_again(app, job, &name),
        // The status line has the failure.
        None => app.imports.warnings.push((app.engine.session_serial(), app.ui.status.clone())),
    }
    keep_warnings(app);
    // Heard for the last file waiting: with a folder full, one message per file would keep a screen reader talking.
    // A movie that came in only in part is heard at once.
    if placed && (in_part || !(app.imports.busy() || app.imports.more_dropped)) {
        app.ui.announce_status();
    }
}

/// Says what an import could not do, and keeps it for the rest of the queue ([`keep_warnings`]).
fn say_problem(app: &mut SoundApp, problem: String) {
    app.imports.warnings.push((app.engine.session_serial(), problem.clone()));
    app.ui.say(problem);
}

/// The command refused what the worker made of a movie: its file changed since, or the path names another file now.
/// Reading that one here, on the UI thread, would hold the window up. It goes back to the head of the queue, to be read
/// again on the worker with the document and the folders it was asked for with. A file that keeps changing is
/// given up on, with the reason.
#[cfg(not(target_arch = "wasm32"))]
fn read_again(app: &mut SoundApp, mut job: Queued, name: &str) {
    if job.tries < MOVIE_RETRIES {
        job.tries += 1;
        app.ui.say(crate::localized_format!("{name}: the file changed while it was read. Reading it again.", name = name));
        app.imports.queue.push_front(job);
    } else {
        say_problem(
            app,
            crate::localized_format!("{name}: the file kept changing while it was read. Import it again when it is complete.", name = name),
        );
    }
}

/// Shows what earlier files of the batch could not do again after the status line of the latest one,
/// and forgets it with the session. [`end_batch`] forgets it once the batch is over.
fn keep_warnings(app: &mut SoundApp) {
    let session = app.engine.session_serial();
    app.imports.warnings.retain(|(s, _)| *s == session);
    // (compared whole: the name of one file can end like another's)
    let mut earlier: Vec<&str> = Vec::new();
    for (_, w) in &app.imports.warnings {
        if !says(&app.ui.status, w) && !earlier.contains(&w.as_str()) {
            earlier.push(w);
        }
    }
    // A status line just announced is announced as it now reads: another text would silence it.
    let announced = app.ui.announcement == app.ui.status;
    if !earlier.is_empty() {
        app.ui.status = format!("{} · {}", app.ui.status, earlier.join(" · "));
        if announced {
            app.ui.announce_status();
        }
    }
    if announced && !app.imports.warnings.is_empty() {
        keep_announcement(&mut app.ui);
    }
}

/// Whether the status line `line` says `part`, whole: alone, or among what is joined with " · " (the name of one file
/// can end like another's).
fn says(line: &str, part: &str) -> bool {
    format!(" · {line} · ").contains(&format!(" · {part} · "))
}

/// Keeps the announcement just made until a UI pass has published it: another file placed in the same frame takes the
/// status line before then. It takes the place of those not published yet that it says again.
fn keep_announcement(ui: &mut crate::UiState) {
    let (number, message) = (ui.announcements, ui.announcement.clone());
    if ui.kept_announcements.iter().any(|kept| kept.number == number && kept.until.is_some()) {
        return;
    }
    ui.kept_announcements.retain(|kept| kept.until.is_some() || !kept.message.split(" · ").all(|part| says(&message, part)));
    ui.kept_announcements.push(crate::KeptAnnouncement { number, message, until: None });
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Whether the file is to be played from where it is, not copied into the session.
fn linking(params: &Value) -> bool {
    params.get("link").and_then(Value::as_bool) == Some(true)
}

/// Runs the import command on this thread; the status line shows a failure. The command's result on success.
fn run_now(app: &mut SoundApp, kind: Kind, params: Value) -> Option<Value> {
    match app.run(kind.command(), params) {
        Ok(result) => Some(result),
        Err(e) => {
            app.ui.status = crate::localization::error_text(&e);
            None
        }
    }
}

/// The status line for a movie the command placed (`file.import_video`'s result): a movie that came in only in part, or
/// with a damaged soundtrack, has a problem that says which part and why, instead of plainly "Imported". A movie that
/// has no soundtrack to begin with is no problem.
fn movie_status(name: &str, result: &Value) -> Result<String, String> {
    let mut problems = Vec::new();
    let has_audio = result.pointer("/video/info/has_audio").and_then(Value::as_bool) == Some(true);
    if let Some(why) = result.get("video_error").and_then(Value::as_str) {
        problems.push(only_sound_status(name, why));
    } else if let Some(why) = result.get("audio_error").and_then(Value::as_str).filter(|_| has_audio) {
        problems.push(crate::localized_format!("{name}: imported without its soundtrack, which could not be used: {why}", name = name, why = why));
    }
    problems.extend(result.pointer("/audio/warning").and_then(Value::as_str).map(crate::localization::error_text));
    if problems.is_empty() { Ok(imported(name)) } else { Err(problems.join("; ")) }
}

/// The status line for the song of a DAWproject file: what kinds of things didn't come along. Their names are in the command's result.
fn dawproject_status(name: &str, result: &Value) -> String {
    let warnings = || result["warnings"].as_array().into_iter().flatten().filter_map(Value::as_str);
    let kind = |line: &str| line.split_once(": ").map_or(line, |(kind, _)| kind).to_owned();
    let left_out: Vec<_> = warnings().filter_map(|w| w.strip_prefix("Left out: ")).map(kind).collect();
    let mut said = vec![imported(name)];
    if !left_out.is_empty() {
        said.push(crate::localized_format!("Left out: {what}", what = left_out.join(", ")));
    }
    // The files that are missing are named: without them the song is not whole.
    let told = |w: &str| if w.starts_with(soundcraft_engine::dawproject::MISSING) { w.to_owned() } else { kind(w) };
    said.extend(warnings().filter(|w| !w.starts_with("Left out: ")).map(told));
    said.join(". ")
}

fn imported(name: &str) -> String {
    crate::localized_format!("Imported {name}", name = name)
}

/// The status line for a movie whose picture could not be used, because of `why`.
fn only_sound_status(name: &str, why: &str) -> String {
    crate::localized_format!("{name}: only the sound was imported. The picture could not be used: {why}", name = name, why = why)
}

/// A small, non-blocking note while files import, with Cancel: the rest of the app stays usable.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some((name, waiting)) = app.imports.label() else { return };
    let mut cancel = false;
    egui::Area::new(egui::Id::unique("audio_import_progress")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -40.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.busy();
                let more = if waiting > 0 { format!(" ({waiting} more)") } else { String::new() };
                ui.caption(crate::localized_format!("Importing {name}{more}", name = name, more = more));
                cancel = ui.action(crate::localization::text("Cancel")).clicked();
            });
        });
    });
    if cancel {
        cancel_imports(app);
    }
}

/// Cancels the running import and the ones waiting, saying so on the status line.
pub fn cancel_imports(app: &mut SoundApp) {
    if app.imports.busy() {
        app.imports.cancel();
        app.ui.say(crate::localization::text("Import cancelled").into());
        keep_warnings(app);
        // The queue ends here, also when another file is queued before the next step.
        app.imports.warnings.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Services, SoundApp};
    use serde_json::json;

    fn tone_wav(name: &str) -> String {
        let dir = std::env::temp_dir().join(format!("sc-ui-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] };
        let bytes = craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }

    fn settle(app: &mut SoundApp, ctx: &egui::Context) {
        for _ in 0..2_000 {
            step(app, ctx);
            if !app.imports.busy() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("import never finished");
    }

    /// Files imported together are heard once, when the last one is in; so is Cancel.
    #[test]
    fn the_last_of_several_imports_is_heard() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        for name in ["first.wav", "last.wav"] {
            start(&mut app, json!({"path": tone_wav(name)}));
        }
        settle(&mut app, &ctx);
        assert_eq!((app.ui.announcement.as_str(), app.ui.announcements), ("Imported last.wav", 1));

        start(&mut app, json!({"path": tone_wav("first.wav")}));
        cancel_imports(&mut app);
        assert_eq!((app.ui.announcement.as_str(), app.ui.announcements), ("Import cancelled", 2));
    }

    /// A movie of which only the sound came in is heard, also with another file after it.
    #[test]
    fn a_movie_imported_in_part_is_heard_before_the_last_file() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mkv = movie("heard-in-part.mkv", soundcraft_video::synth::h264_mkv(0, Some(20_000_000)).unwrap());
        start_video(&mut app, json!({"path": mkv}));
        start(&mut app, json!({"path": tone_wav("last.wav")}));
        settle(&mut app, &ctx);
        // What the movie could not do stays on the status line until the batch is over.
        assert!(app.ui.announcement.starts_with("Imported last.wav") && app.ui.announcement.contains("only the sound was imported"));
        assert_eq!(app.ui.announcements, 2);
    }

    #[cfg(any(unix, windows))]
    #[test]
    fn a_cancelled_link_keeps_its_slot_until_the_decoder_returns() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let (tx, rx) = std::sync::mpsc::channel();
        let job = Queued::new(&app, Kind::Audio, json!({"path":"old.wav","link":true}));
        app.imports.running = Some(Running {
            job,
            name: "old.wav".into(),
            rate: 48_000,
            session: app.engine.session_serial(),
            converts_into: None,
            room: 0,
            rx: Worker::Queue(rx),
            cancel: Default::default(),
            cancelled: false,
            ready: None,
        });
        app.run("session.new", json!({"sample_rate":96000})).unwrap();
        let wav = tone_wav("next.wav");
        start(&mut app, json!({"path":wav}));
        step(&mut app, &ctx);
        assert_eq!(app.imports.queue.len(), 1, "the next decoder must wait");
        assert!(app.imports.running.as_ref().unwrap().cancelled);
        tx.send(Err("stale error".into())).unwrap();
        step(&mut app, &ctx);
        assert!(app.imports.queue.is_empty(), "the rate change must not requeue a cancelled job");
        assert_eq!(app.imports.running.as_ref().unwrap().name, "next.wav");
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().sources.len(), 1);
        assert!(app.ui.status.starts_with("Imported next.wav"));
    }

    /// A file dropped while the decode started for its ghost is still running waits for that decode. That one
    /// holds the audio in memory and refuses a file too long for it: the file is then read in its turn, as a
    /// picked file is (which converts such a file), and lands where it was dropped.
    #[test]
    fn a_dropped_file_whose_hover_decode_fails_is_read_again_in_its_turn() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"kind": "audio", "format": "stereo", "name": "FX"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let wav = tone_wav("hover-refused.wav");
        let rate = app.engine.session().sample_rate.hz();
        let (tx, rx) = std::sync::mpsc::channel();
        place(&mut app, json!({"path": wav, "at": 480, "track": track.0, "new_tracks": false}), Prepared::Decoding { rate, rx });
        step(&mut app, &ctx);
        assert_eq!(app.imports.spawned, 0, "it waits for the decode under way");
        tx.send(Err("hover-refused.wav: too large to import".into())).unwrap();
        settle(&mut app, &ctx);
        assert_eq!(app.imports.spawned, 1, "read again in its turn");
        assert!(app.ui.status.starts_with("Imported hover-refused.wav"), "{}", app.ui.status);
        let s = app.engine.session();
        assert_eq!((s.tracks.len(), s.track(track).unwrap().clips().len()), (1, 1), "on the track it was dropped on");
    }

    /// A file long enough to play from disk is copied into a saved session when it is dropped, as when it is
    /// picked, whether or not the decode started for its ghost is done: the original can go right after.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_long_file_dropped_on_a_saved_session_is_copied_into_it() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9_000_000]] };
        let wav = dir.path().join("long.wav");
        std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let wav = wav.to_str().unwrap();
        for ready in [true, false] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            let folder = dir.path().join(format!("session-{ready}"));
            std::fs::create_dir(&folder).unwrap();
            app.run("session.save", json!({"path": folder.join("s.soundcraft")})).unwrap();
            let rate = app.engine.session().sample_rate.hz();
            let decoded = soundcraft_engine::io::decode_import(wav, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).unwrap();
            assert!(decoded.plays_original(), "long enough to play from disk");
            let prepared = if ready {
                Prepared::Ready(Box::new(decoded))
            } else {
                let (tx, rx) = std::sync::mpsc::channel();
                tx.send(Ok(decoded)).unwrap();
                Prepared::Decoding { rate, rx }
            };
            place(&mut app, json!({"path": wav, "at": 480}), prepared);
            settle(&mut app, &ctx);
            assert!(app.ui.status.starts_with("Imported long.wav"), "{}", app.ui.status);
            let s = app.engine.session();
            let played = soundcraft_mix::streamed(s.pool.get(s.sources[0].id).unwrap()).expect("plays from disk");
            assert!(played.path().starts_with(&folder), "plays {}", played.path().display());
        }
    }

    /// A long file dropped while another import runs waits, audio ready, for its turn. If the session is saved
    /// before then, it is read again in its turn and copied into the session, as a file picked after the save is,
    /// and not placed playing its original.
    #[test]
    fn a_long_file_that_waited_in_the_queue_is_copied_when_the_session_was_saved_meanwhile() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9_000_000]] };
        let long = dir.path().join("long.wav");
        std::fs::write(&long, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let long = long.to_str().unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let rate = app.engine.session().sample_rate.hz();
        let first = tone_wav("queue-first.wav");
        let (tx, rx) = std::sync::mpsc::channel();
        place(&mut app, json!({"path": first, "at": 480}), Prepared::Decoding { rate, rx });
        let decoded = soundcraft_engine::io::decode_import(long, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).unwrap();
        assert!(decoded.plays_original(), "long enough to play from disk");
        place(&mut app, json!({"path": long, "at": 48_000}), Prepared::Ready(Box::new(decoded)));
        assert_eq!(app.imports.queue.len(), 1, "it waits behind the file being read");
        let folder = dir.path().join("session");
        std::fs::create_dir(&folder).unwrap();
        app.run("session.save", json!({"path": folder.join("s.soundcraft")})).unwrap();
        tx.send(soundcraft_engine::io::decode_import(&first, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).map_err(|e| e.to_string()))
            .unwrap();
        settle(&mut app, &ctx);
        assert_eq!(app.imports.spawned, 1, "read again in its turn");
        assert!(app.ui.status.starts_with("Imported long.wav"), "{}", app.ui.status);
        assert!(!app.ui.status.contains("during the last save"), "{}", app.ui.status);
        let s = app.engine.session();
        let played: Vec<_> = s.sources.iter().filter_map(|src| soundcraft_mix::streamed(s.pool.get(src.id)?)).collect();
        assert_eq!(played.len(), 1, "only the long file plays from disk");
        assert!(played[0].path().starts_with(&folder), "plays {}", played[0].path().display());
    }

    /// Save Session Copy In is run apart from the open document, and still tells when it had to link an import
    /// whose original is gone: the copy is the one a person trusts before wiping a card.
    #[test]
    fn a_session_copy_says_when_a_long_imports_original_is_gone() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9_000_000]] };
        let wav = dir.path().join("long.wav");
        std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        start(&mut app, json!({"path": wav.to_str().unwrap()}));
        settle(&mut app, &ctx);
        assert!(app.ui.status.starts_with("Imported long.wav"), "{}", app.ui.status);
        std::fs::write(&wav, b"gone").unwrap();
        app.ui.status.clear();
        let copy = dir.path().join("Copy").join("Copy.soundcraft");
        let result = app.run("session.save_copy", json!({"path": copy})).unwrap();
        assert!(result["warning"].as_str().is_some_and(|w| w.contains("long.wav")), "{result}");
        assert!(app.ui.status.contains("long.wav") && app.ui.status.contains("saved without a copy"), "the status line tells it: {}", app.ui.status);
    }

    /// An import that plays its original in a session never saved has its autosave's copy as the only other one.
    /// Undo back to the saved state and a save with the import undone must leave that autosave, as Redo can bring
    /// the import back after its original is gone.
    #[test]
    fn undoing_a_long_import_keeps_the_autosave_copy_for_redo() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.25; 9_000_000]] };
        let wav = dir.path().join("long.wav");
        std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        for save_while_undone in [false, true] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            app.autosave_dir = Some(dir.path().join(format!("Autosave-{save_while_undone}")));
            std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
            start(&mut app, json!({"path": wav.to_str().unwrap()}));
            settle(&mut app, &ctx);
            app.autosave_changes();
            app.autosaver.as_ref().unwrap().flush().unwrap();
            assert!(app.latest_autosave().is_some(), "the import is autosaved");
            std::fs::write(&wav, b"gone").unwrap();
            app.run("edit.undo", json!({})).unwrap();
            if save_while_undone {
                app.run("session.save_as", json!({"path": dir.path().join("Song").join("Song.soundcraft")})).unwrap();
            }
            app.autosave_changes();
            app.autosaver.as_ref().unwrap().flush().unwrap();
            let copies = |app: &SoundApp| {
                let folders = std::fs::read_dir(app.autosave_dir.as_ref().unwrap()).unwrap().flatten();
                folders.flat_map(|d| std::fs::read_dir(d.path().join("Audio Files")).into_iter().flatten().flatten()).count()
            };
            assert_eq!(copies(&app), 1, "the autosave's copy stays while Redo can bring the import back (saved: {save_while_undone})");
            app.run("edit.redo", json!({})).unwrap();
            let saved = app
                .run(
                    "session.save_as",
                    json!({"path": dir.path().join(format!("Redone-{save_while_undone}")).join("Redone.soundcraft"), "overwrite": true}),
                )
                .unwrap();
            assert!(saved.get("warning").is_none_or(Value::is_null), "the audio is saved, not linked: {saved}");
        }
    }

    /// Cancel lets go of a dropped file that is waiting for the decode started for its ghost, as of any other
    /// import: what that decode sends afterwards is not placed, and the next import waits until it has ended.
    #[test]
    fn cancel_lets_go_of_a_dropped_file_waiting_for_its_hover_decode() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let wav = tone_wav("hover-cancelled.wav");
        let rate = app.engine.session().sample_rate.hz();
        let (tx, rx) = std::sync::mpsc::channel();
        place(&mut app, json!({"path": wav, "at": 480}), Prepared::Decoding { rate, rx });
        assert!(app.imports.busy());
        cancel_imports(&mut app);
        assert!(!app.imports.busy());
        start(&mut app, json!({"path": tone_wav("after-cancel.wav")}));
        step(&mut app, &ctx);
        assert_eq!(app.imports.spawned, 0, "the next file waits for the cancelled decode to end");
        tx.send(soundcraft_engine::io::decode_import(&wav, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).map_err(|e| e.to_string()))
            .unwrap();
        settle(&mut app, &ctx);
        let s = app.engine.session();
        assert_eq!(s.sources.len(), 1, "only the file imported after the cancel");
        assert!(app.ui.status.starts_with("Imported after-cancel.wav"), "{}", app.ui.status);
    }

    /// A long file that can't play from disk as it is, is converted when it is dropped too, as when it is picked:
    /// the decode started for its ghost holds it in memory.
    #[cfg(any(unix, windows))]
    #[test]
    fn a_long_file_dropped_is_converted_as_a_picked_one_is() {
        let ctx = egui::Context::default();
        let dir = tempfile::tempdir().unwrap();
        let buf = craft_audio::AudioBuffer { sample_rate: 44_100, channels: vec![vec![0.25; 9_000_000]] };
        let flac = craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac);
        let mut held = Vec::new();
        for (name, options) in [("long.wav", craft_audio::EncodeOptions::default()), ("long.flac", flac)] {
            let file = dir.path().join(name);
            std::fs::write(&file, craft_audio::encode(&buf, &options).unwrap()).unwrap();
            let file = file.to_str().unwrap();
            for how in ["picked", "dropped, read while hovering", "dropped, still being read"] {
                let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
                let folder = dir.path().join(format!("{name} {how}"));
                std::fs::create_dir(&folder).unwrap();
                app.run("session.save", json!({"path": folder.join("s.soundcraft")})).unwrap();
                let rate = app.engine.session().sample_rate.hz();
                assert_eq!(rate, 48_000);
                let hover = || soundcraft_engine::io::decode_import(file, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).unwrap();
                let prepared = match how {
                    "picked" => Prepared::No,
                    "dropped, read while hovering" => Prepared::Ready(Box::new(hover())),
                    _ => {
                        let (tx, rx) = std::sync::mpsc::channel();
                        tx.send(Ok(hover())).unwrap();
                        Prepared::Decoding { rate, rx }
                    }
                };
                place(&mut app, json!({"path": file, "at": 480}), prepared);
                settle(&mut app, &ctx);
                assert!(app.ui.status.starts_with("Imported long."), "{}", app.ui.status);
                let s = app.engine.session();
                if soundcraft_mix::streamed(s.pool.get(s.sources[0].id).unwrap()).is_none() {
                    held.push(format!("{name} {how}"));
                }
            }
        }
        assert!(held.is_empty(), "held in memory: {held:?}");
    }

    /// Files are placed in the order they were released: one whose audio is ready (decoded while it hovered) waits
    /// behind a drop still being read, and is placed right after it without reading the file again, so the undo
    /// steps run in the opposite order of the drops.
    #[test]
    fn a_dropped_file_with_ready_audio_waits_behind_an_earlier_drop() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"kind": "audio", "format": "stereo", "name": "FX"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let rate = app.engine.session().sample_rate.hz();
        let (first, second) = (tone_wav("order-first.wav"), tone_wav("order-second.wav"));
        let (tx, rx) = std::sync::mpsc::channel();
        place(&mut app, json!({"path": first, "at": 480, "track": track.0, "new_tracks": false}), Prepared::Decoding { rate, rx });
        let ready = soundcraft_engine::io::decode_import(&second, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).unwrap();
        place(&mut app, json!({"path": second, "at": 48_000, "track": track.0, "new_tracks": false}), Prepared::Ready(Box::new(ready)));
        assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "the later drop is not placed ahead of the earlier one");
        assert_eq!(app.imports.queue.len(), 1);
        tx.send(soundcraft_engine::io::decode_import(&first, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).map_err(|e| e.to_string()))
            .unwrap();
        settle(&mut app, &ctx);
        assert_eq!(app.imports.spawned, 0, "neither file was read again");
        let starts = |app: &SoundApp| app.engine.session().track(track).unwrap().clips().iter().map(|c| c.start).collect::<Vec<_>>();
        assert_eq!(starts(&app), vec![480, 48_000]);
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(starts(&app), vec![480], "the file released last was placed last");
    }

    /// Issue #597: starting an import returns at once; the clip lands, as one undo step, later.
    #[test]
    fn import_runs_in_the_background_and_places_one_undoable_clip() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let wav = tone_wav("bg.wav");
        start(&mut app, json!({"path": wav, "at": 480}));
        assert!(app.imports.busy());
        assert!(app.engine.session().tracks.is_empty(), "nothing is placed before the audio is ready");
        settle(&mut app, &ctx);
        let s = app.engine.session();
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.tracks[0].clips()[0].start, 480);
        assert_eq!(s.sources[0].frames, 9_600);
        assert!(app.ui.status.starts_with("Imported bg.wav"), "{}", app.ui.status);
        app.run("edit.undo", json!({})).unwrap();
        assert!(app.engine.session().tracks.is_empty());
    }

    /// Issue #550: the status line keeps the warning that a file is damaged instead of reporting a
    /// plain import, and an intact file gets no warning.
    #[test]
    fn a_damaged_file_warns_on_the_status_line_and_an_intact_one_does_not() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let path = tone_wav("take.flac");
        let buf = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap().1;
        let mut bytes = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
        std::fs::write(&path, &bytes).unwrap();
        start(&mut app, json!({"path": path}));
        settle(&mut app, &ctx);
        assert_eq!(app.ui.status, "Imported take.flac");
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        std::fs::write(&path, &bytes).unwrap();
        start(&mut app, json!({"path": path}));
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 2, "what can be read is still imported");
        assert!(app.ui.status.contains("take.flac") && app.ui.status.contains("damaged"), "{}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status, "screen readers hear the warning");
    }

    /// `tone_wav` as FLAC with a byte in the middle of its audio flipped.
    fn damaged_flac(name: &str) -> String {
        let path = tone_wav(name);
        let buf = craft_audio::decode(&std::fs::read(&path).unwrap(), None).unwrap().1;
        let mut bytes = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
        let mid = bytes.len() / 2;
        bytes[mid] ^= 0xFF;
        std::fs::write(&path, &bytes).unwrap();
        path
    }

    /// Issue #550: in a batch of several files, an intact file after a damaged one does not
    /// replace the warning on the status line; the next batch starts clean.
    #[test]
    fn a_damaged_files_warning_stays_on_the_status_line_until_its_batch_is_done() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let (damaged, intact) = (damaged_flac("batch-damaged.flac"), tone_wav("batch-intact.wav"));
        start(&mut app, json!({"paths": [damaged, intact]}));
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 2, "both files are imported");
        assert!(app.ui.status.contains("batch-damaged.flac") && app.ui.status.contains("damaged"), "{}", app.ui.status);
        start(&mut app, json!({"paths": [tone_wav("batch-next.wav")]}));
        settle(&mut app, &ctx);
        assert_eq!(app.ui.status, "Imported batch-next.wav");
    }

    /// Issue #550: cancelling a batch drops its warnings with it, also when the next batch is
    /// queued before the app's next frame.
    #[test]
    fn a_cancelled_batch_leaves_no_warning_for_the_next_one() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        start(&mut app, json!({"paths": [damaged_flac("cancelled-damaged.flac"), tone_wav("cancelled-intact.wav")]}));
        for _ in 0..400 {
            if !app.imports.warnings.is_empty() {
                break;
            }
            step(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.ui.status.contains("cancelled-damaged.flac"), "{}", app.ui.status);
        cancel_imports(&mut app);
        start(&mut app, json!({"paths": [tone_wav("after-cancel.wav")]}));
        settle(&mut app, &ctx);
        assert_eq!(app.ui.status, "Imported after-cancel.wav");
    }

    /// Issue #550: a file imported on the app's own thread, as when no worker thread can start,
    /// keeps its warning on the status line until the batch is done, as one a worker decoded does.
    #[test]
    fn a_warning_from_an_import_without_a_worker_stays_until_its_batch_is_done() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        start(&mut app, json!({"paths": [damaged_flac("threadless-damaged.flac"), tone_wav("threadless-intact.wav")]}));
        NO_WORKER.set(true);
        step(&mut app, &ctx);
        NO_WORKER.set(false);
        assert_eq!(app.engine.session().tracks.len(), 1, "the damaged file is imported at once");
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 2);
        assert!(app.ui.status.contains("threadless-damaged.flac") && app.ui.status.contains("damaged"), "{}", app.ui.status);
        // The queue can end in such a file: a batch asked for before the next step starts clean.
        start(&mut app, json!({"path": damaged_flac("threadless-last.flac")}));
        NO_WORKER.set(true);
        step(&mut app, &ctx);
        NO_WORKER.set(false);
        assert!(!app.imports.busy() && app.ui.status.contains("threadless-last.flac"), "{}", app.ui.status);
        start(&mut app, json!({"path": tone_wav("threadless-next.wav")}));
        settle(&mut app, &ctx);
        assert_eq!(app.ui.status, "Imported threadless-next.wav");
    }

    /// What screen readers find in the status line's live region in the next frame.
    fn heard(app: &mut SoundApp) -> Vec<String> {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut out = ctx.run_ui(Default::default(), |ui| crate::app::status_live_region(ui, &mut app.ui, false));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.into_iter().flat_map(|update| update.nodes);
        nodes.filter_map(|(_, node)| node.label().map(str::to_owned)).collect()
    }

    /// Issue #550: a damaged file a worker finished and a clean one whose audio waited behind it are placed in
    /// successive steps. Screen readers hear the warning, and a batch asked for before the next step starts clean.
    #[test]
    fn a_ready_file_placed_in_the_same_step_does_not_silence_a_warning() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let rate = app.engine.session().sample_rate.hz();
        let decode = |path: &str| soundcraft_engine::io::decode_import(path, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).unwrap();
        let (damaged, intact) = (damaged_flac("same-step-damaged.flac"), tone_wav("same-step-intact.wav"));
        let (tx, rx) = std::sync::mpsc::channel();
        place(&mut app, json!({"path": damaged}), Prepared::Decoding { rate, rx });
        place(&mut app, json!({"path": intact}), Prepared::Ready(Box::new(decode(&intact))));
        tx.send(Ok(decode(&damaged))).unwrap();
        step(&mut app, &ctx);
        // After a message the next file waits a frame, so the clean one is placed in the next step.
        assert!(app.imports.busy(), "the clean file waits a frame");
        assert!(app.ui.status.contains("same-step-damaged.flac: damaged"), "{}", app.ui.status);
        let first = heard(&mut app);
        assert_eq!(first.iter().filter(|line| line.contains("same-step-damaged.flac: damaged")).count(), 1, "{first:?}");
        step(&mut app, &ctx);
        assert!(!app.imports.busy(), "both were placed");
        assert!(app.ui.status.contains("same-step-damaged.flac: damaged"), "{}", app.ui.status);
        let said = heard(&mut app);
        assert!(
            said.iter().any(|line| line.contains("same-step-intact.wav") && line.contains("same-step-damaged.flac: damaged")),
            "the warning is heard again with the last file: {said:?}"
        );
        start(&mut app, json!({"path": tone_wav("same-step-next.wav")}));
        settle(&mut app, &ctx);
        assert_eq!(app.ui.status, "Imported same-step-next.wav");
    }

    /// Issue #550: a damaged file whose audio was ready when it was dropped warns too, and an intact one
    /// placed after it in the same batch does not hide that.
    #[test]
    fn a_damaged_file_dropped_with_ready_audio_warns() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let rate = app.engine.session().sample_rate.hz();
        let ready = |path: &str| {
            Prepared::Ready(Box::new(soundcraft_engine::io::decode_import(path, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).unwrap()))
        };
        let (damaged, intact) = (damaged_flac("ready-damaged.flac"), tone_wav("ready-intact.wav"));
        place(&mut app, json!({"path": damaged}), ready(&damaged));
        assert!(app.ui.status.contains("ready-damaged.flac") && app.ui.status.contains("damaged"), "{}", app.ui.status);
        place(&mut app, json!({"path": intact}), ready(&intact));
        assert!(app.ui.status.contains("ready-damaged.flac"), "{}", app.ui.status);
        settle(&mut app, &ctx);
        step(&mut app, &ctx);
        place(&mut app, json!({"path": intact}), ready(&intact));
        assert_eq!(app.ui.status, "Imported ready-intact.wav");
    }

    #[test]
    fn imports_queue_and_a_bad_file_reports_without_stopping_the_rest() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let junk = tone_wav("junk.wav");
        std::fs::write(&junk, b"not audio").unwrap();
        let good = tone_wav("good.wav");
        start(&mut app, json!({"path": junk}));
        start(&mut app, json!({"path": good}));
        step(&mut app, &ctx);
        assert_eq!(app.imports.label().map(|l| l.1), Some(1), "the second waits for the first");
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 1, "the good file still imports");
    }

    /// A warning about one file stays on the status line when the ones after it import well.
    #[test]
    fn a_warning_is_still_shown_after_the_rest_of_the_queue() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.imports.warnings.push((app.engine.session_serial(), "first.wav couldn't be copied.".into()));
        start(&mut app, json!({"paths": [tone_wav("after-a.wav"), tone_wav("after-b.wav")]}));
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 2);
        assert_eq!(app.ui.status, "Imported after-b.wav · first.wav couldn't be copied.");
        start(&mut app, json!({"path": tone_wav("after-c.wav")}));
        settle(&mut app, &ctx);
        assert_eq!(app.ui.status, "Imported after-c.wav", "it was said");
        app.imports.warnings.push((app.engine.session_serial(), "old.wav couldn't be copied.".into()));
        app.run("session.new", json!({"replace": true})).unwrap();
        start(&mut app, json!({"path": tone_wav("after-d.wav")}));
        settle(&mut app, &ctx);
        assert_eq!(app.ui.status, "Imported after-d.wav", "that was about another session");
    }

    /// Two files of one queue that couldn't be copied into the session are both named, and announced.
    #[test]
    fn every_file_of_the_queue_that_warns_is_named() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let (a, b) = (tone_wav("Rain.wav"), tone_wav("Heavy Rain.wav"));
        for (path, name) in [(&a, "Rain.wav"), (&b, "Heavy Rain.wav")] {
            app.ui.say(format!("{name} couldn't be copied."));
            app.imports.warnings.push((app.engine.session_serial(), app.ui.status.clone()));
            let job = Queued::new(&app, Kind::Audio, json!({"path": path}));
            app.imports.queue.push_back(job);
            keep_warnings(&mut app);
        }
        assert_eq!(app.ui.status, "Heavy Rain.wav couldn't be copied. · Rain.wav couldn't be copied.");
        assert_eq!(app.ui.announcement, app.ui.status);
        settle(&mut app, &ctx);
        assert!(app.ui.status.starts_with("Imported Heavy Rain.wav · "), "{}", app.ui.status);
    }

    /// Issue #1089: several files picked in one Browse go to the queue, one entry each.
    #[test]
    fn several_paths_import_one_after_another() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let (a, b, c) = (tone_wav("many-a.wav"), tone_wav("many-b.wav"), tone_wav("many-c.wav"));
        start(&mut app, json!({"paths": [a, b, c]}));
        assert_eq!(app.imports.queue.len(), 3);
        step(&mut app, &ctx);
        assert_eq!(app.imports.label().map(|l| l.1), Some(2), "the other two wait for the first");
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 3);
    }

    /// Issue #675: Cancel stops the running import and drops the waiting ones; nothing lands later.
    #[test]
    fn cancel_stops_the_running_import_and_the_waiting_ones() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        start(&mut app, json!({"paths": [tone_wav("cancel-a.wav"), tone_wav("cancel-b.wav")]}));
        step(&mut app, &ctx);
        assert!(app.imports.label().is_some(), "the first import is running");
        cancel_imports(&mut app);
        assert!(!app.imports.busy());
        assert_eq!(app.ui.status, "Import cancelled");
        for _ in 0..40 {
            step(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.engine.session().tracks.is_empty(), "a cancelled import was placed");
    }

    /// An import asked for inside an agent's folders runs (decoding, converting, placing) inside
    /// them, though it runs later, outside the agent's input.
    #[test]
    fn a_queued_import_stays_inside_the_folders_it_was_asked_in() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let none = soundcraft_engine::file_access::AutomationRoots::none();
        let wav = tone_wav("confined.wav");
        soundcraft_engine::file_access::confine(Some(&none), || start(&mut app, json!({"path": wav})));
        settle(&mut app, &ctx);
        assert!(app.engine.session().tracks.is_empty(), "the file outside the folders was imported");
        assert!(!app.ui.status.is_empty());
    }

    /// A cancelled decode that is still running holds back the next import, so cancelling and
    /// importing again never decodes two files at once.
    #[test]
    fn the_next_import_waits_for_a_cancelled_one_to_stop() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let (still_running, rx) = std::sync::mpsc::channel();
        app.imports.stopping.push((Worker::Queue(rx), None));
        start(&mut app, json!({"path": tone_wav("after-cancel.wav")}));
        step(&mut app, &ctx);
        assert!(app.imports.running.is_none(), "a second decode started");
        assert_eq!(app.imports.label().map(|l| l.0), Some("after-cancel.wav".to_string()), "the waiting import still shows");
        drop(still_running);
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 1);
    }

    #[test]
    fn a_running_conversion_reserves_the_wavs_in_its_folder() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let folder = std::env::temp_dir().join("Audio Files");
        let (_tx, rx) = std::sync::mpsc::channel();
        app.imports.running = Some(Running {
            job: Queued::new(&app, Kind::Audio, json!({"path":"long.flac"})),
            name: "long.flac".into(),
            rate: 48_000,
            session: app.engine.session_serial(),
            converts_into: Some(folder.clone()),
            room: 0,
            rx: Worker::Queue(rx),
            cancel: Default::default(),
            cancelled: false,
            ready: None,
        });
        assert!(app.imports.uses(&folder.join("long.wav")));
        assert!(!app.imports.uses(&folder.join("long.mp3")));
        assert!(!app.imports.uses(&std::env::temp_dir().join("long.wav")));
    }

    /// A cancelled conversion that has written its file removes it when its result is dropped, so
    /// the folder stays reserved until it is gone.
    #[test]
    fn a_cancelled_conversion_still_reserves_the_wavs_in_its_folder() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let folder = std::env::temp_dir().join("Audio Files");
        let (_tx, rx) = std::sync::mpsc::channel();
        app.imports.stopping.push((Worker::Queue(rx), Some(folder.clone())));
        assert!(app.imports.uses(&folder.join("long.wav")));
        assert!(!app.imports.uses(&folder.join("long.mp3")));
        assert!(!app.imports.uses(&std::env::temp_dir().join("long.wav")));
    }

    /// An import asked for while a bounce renders would read the mix, not its file, if the bounce
    /// replaces it before the import starts.
    #[test]
    fn a_file_a_bounce_is_writing_is_not_queued_for_import() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let dir = tempfile::tempdir().unwrap();
        let (mix, other) = (dir.path().join("Mix.wav"), dir.path().join("Other.wav"));
        assert!(crate::bounce::start(&mut app, &json!({"path": mix, "start": 0, "end": 1024})));
        assert!(app.bounce.is_some(), "{}", app.ui.status);
        start(&mut app, json!({"path": mix}));
        start(&mut app, json!({"paths": [other.clone(), mix]}));
        assert!(!app.imports.busy(), "a file the bounce writes was queued");
        start(&mut app, json!({"path": other}));
        assert!(app.imports.busy(), "a file the bounce leaves alone waits in the queue");
    }

    /// The same for a movie opened as a file: a bounce can write under a movie's name.
    #[test]
    fn a_movie_name_a_bounce_is_writing_is_not_queued_when_it_is_opened() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let dir = tempfile::tempdir().unwrap();
        let (mix, other) = (dir.path().join("Mix.mp4"), dir.path().join("Other.mp4"));
        assert!(crate::bounce::start(&mut app, &json!({"path": mix, "format": "wav", "start": 0, "end": 1024})), "{}", app.ui.status);
        open_movie(&mut app, json!({"path": mix}));
        assert!(!app.imports.busy(), "a file the bounce writes was queued");
        assert!(app.ui.status.starts_with("A bounce is writing that file"), "{}", app.ui.status);
        open_movie(&mut app, json!({"path": other}));
        assert!(app.imports.busy(), "a file the bounce leaves alone waits in the queue");
    }

    #[test]
    fn a_failed_import_stays_on_the_status_line_while_the_next_one_starts() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let junk = tone_wav("junk-status.wav");
        std::fs::write(&junk, b"not audio").unwrap();
        start(&mut app, json!({"path": junk}));
        start(&mut app, json!({"path": tone_wav("next-status.wav")}));
        for _ in 0..2_000 {
            step(&mut app, &ctx);
            if app.imports.label().is_some_and(|(name, _)| name == "next-status.wav") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.imports.label().is_some_and(|(name, _)| name == "next-status.wav"), "the second import never started");
        assert!(!app.ui.status.is_empty() && !app.ui.status.starts_with("Importing"), "the failure was overwritten: {}", app.ui.status);
        settle(&mut app, &ctx);
    }

    #[test]
    fn a_failure_is_heard_together_with_an_earlier_warning() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.imports.warnings.push((app.engine.session_serial(), "first.wav couldn't be copied.".into()));
        let path = tone_wav("not-audio.wav");
        std::fs::write(&path, b"no audio here").unwrap();
        start(&mut app, json!({"path": path}));
        settle(&mut app, &egui::Context::default());
        assert!(app.ui.status.contains("not-audio.wav") && app.ui.status.contains("first.wav"), "{}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status);
    }

    #[test]
    fn a_file_without_audio_is_reported_in_the_language_of_the_window() {
        let _language = crate::localization::enter(crate::localization::Language::Spanish);
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let path = tone_wav("sin-nada.wav");
        let nothing = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![Vec::new()] };
        std::fs::write(&path, craft_audio::encode(&nothing, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        start(&mut app, json!({"path": path}));
        settle(&mut app, &egui::Context::default());
        assert_eq!((app.ui.status.as_str(), app.ui.announcement.as_str()), ("sin-nada.wav: sin audio", "sin-nada.wav: sin audio"));
    }

    fn movie(name: &str, bytes: Vec<u8>) -> String {
        let dir = std::env::temp_dir().join(format!("sc-ui-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// Issue #2252: a movie is read off the UI thread too. Starting the import returns at once, the picture lands
    /// at the position given, as one undo step, and the movie waits its turn behind an audio file.
    #[test]
    fn a_movie_imports_in_the_background_and_places_one_undoable_picture() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mp4 = movie("bg.mp4", soundcraft_video::synth::h264_mp4(30, 10).unwrap());
        start(&mut app, json!({"path": tone_wav("before-movie.wav")}));
        start_video(&mut app, json!({"path": mp4, "at": 4_800}));
        assert!(app.imports.busy());
        assert!(app.engine.session().tracks.is_empty(), "nothing is placed before the files are read");
        step(&mut app, &ctx);
        assert_eq!(app.imports.label().map(|l| l.1), Some(1), "the movie waits for the audio file");
        settle(&mut app, &ctx);
        let s = app.engine.session();
        let video = s.tracks.iter().find(|t| t.kind == soundcraft_model::TrackKind::Video).expect("a Video track");
        assert_eq!(video.clips()[0].start, 4_800);
        assert_eq!(s.videos.len(), 1);
        assert!(app.ui.status.starts_with("Imported bg.mp4"), "{}", app.ui.status);
        let tracks = s.tracks.len();
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!(app.engine.session().tracks.len(), tracks - 1, "one undo step takes the movie away");
        assert!(app.engine.session().videos.is_empty());
    }

    /// Files are placed in the order they were asked for, movies too: a dropped file whose audio is ready (decoded
    /// while it hovered) waits behind a movie still being read and is placed right after it, where it was dropped.
    #[test]
    fn a_dropped_file_with_ready_audio_waits_behind_a_movie_being_read() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"kind": "audio", "format": "stereo", "name": "FX"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        let rate = app.engine.session().sample_rate.hz();
        start_video(&mut app, json!({"path": movie("before-drop.mp4", soundcraft_video::synth::h264_mp4(30, 10).unwrap())}));
        step(&mut app, &ctx);
        let wav = tone_wav("behind-movie.wav");
        let ready = soundcraft_engine::io::decode_import(&wav, rate, soundcraft_engine::SrcQuality::Better, u64::MAX).unwrap();
        place(&mut app, json!({"path": wav, "at": 480, "track": track.0, "new_tracks": false}), Prepared::Ready(Box::new(ready)));
        let starts = |app: &SoundApp| app.engine.session().track(track).unwrap().clips().iter().map(|c| c.start).collect::<Vec<_>>();
        assert!(starts(&app).is_empty(), "the drop is not placed ahead of the movie");
        settle(&mut app, &ctx);
        assert_eq!(app.imports.spawned, 1, "only the movie was read: the dropped file had its audio");
        assert_eq!((app.engine.session().videos.len(), starts(&app)), (1, vec![480]));
        app.run("edit.undo", json!({})).unwrap();
        assert_eq!((app.engine.session().videos.len(), starts(&app)), (1, vec![]), "the file dropped last was placed last");
    }

    /// A movie with a soundtrack: the sound is decoded off the UI thread with the picture, both land at the position
    /// given, the sound on an audio track of its own, and one undo takes both away.
    #[test]
    fn a_movie_with_a_soundtrack_imports_in_the_background_as_one_undo_step() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let sound: Vec<[i16; 2]> = (0..24_000).map(|i| [((i as f32 * 0.05).sin() * 8_000.0) as i16; 2]).collect();
        let mp4 = movie("with-sound.mp4", soundcraft_video::synth::h264_mp4_with_sound(30, 10, &sound).unwrap());
        start_video(&mut app, json!({"path": mp4, "at": 4_800}));
        assert!(app.engine.session().tracks.is_empty(), "nothing is placed before the movie is read");
        settle(&mut app, &ctx);
        assert!(app.ui.status.starts_with("Imported with-sound.mp4"), "{}", app.ui.status);
        let s = app.engine.session();
        let video = s.tracks.iter().find(|t| t.kind == soundcraft_model::TrackKind::Video).expect("a Video track");
        assert_eq!(video.clips()[0].start, 4_800);
        let audio = s.tracks.iter().find(|t| t.kind != soundcraft_model::TrackKind::Video).expect("an audio track for the soundtrack");
        assert_eq!(audio.clips()[0].start, 4_800);
        assert_eq!(s.sources[0].frames, 24_000, "the whole soundtrack");
        assert_eq!((s.videos.len(), s.sources.len(), s.tracks.len()), (1, 1, 2));
        app.run("edit.undo", json!({})).unwrap();
        let s = app.engine.session();
        assert!(s.tracks.is_empty() && s.videos.is_empty(), "one undo step takes the picture and the sound away");
    }

    /// A movie that comes in only in part is not reported as plainly imported: here the picture starts after the
    /// sound and cannot be used, so only the sound is placed, and the status line says so with the reason.
    #[test]
    fn a_movie_whose_picture_cannot_be_used_says_that_only_the_sound_was_imported() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mkv = movie("sound-only.mkv", soundcraft_video::synth::h264_mkv(0, Some(20_000_000)).unwrap());
        start_video(&mut app, json!({"path": mkv}));
        settle(&mut app, &ctx);
        let s = app.engine.session();
        assert!(s.videos.is_empty() && !s.tracks.is_empty(), "only the sound is placed");
        let status = &app.ui.status;
        assert!(status.starts_with("sound-only.mkv: only the sound was imported"), "{status}");
        assert!(status.contains("start together"), "the reason is shown: {status}");
    }

    /// Issue #550: Import Video says that a soundtrack is damaged, as Import Audio does, and the file after it in the
    /// queue does not hide that.
    #[test]
    fn a_movie_with_a_damaged_soundtrack_warns_on_the_status_line() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        start_video(&mut app, json!({"path": damaged_flac("hurt-movie.flac")}));
        start(&mut app, json!({"path": tone_wav("after-hurt-movie.wav")}));
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 2);
        let status = &app.ui.status;
        assert!(status.contains("hurt-movie audio.flac: damaged"), "{status}");
        assert!(app.ui.announcement.contains("hurt-movie audio.flac: damaged"), "screen readers hear the warning");
    }

    /// What the status line says of the result `file.import_video` gives: a soundtrack that could not be used is a
    /// problem only when the movie has one; a movie without sound is imported plainly.
    #[test]
    fn the_status_of_a_movie_names_what_could_not_be_imported() {
        let lost = json!({"video": {"info": {"has_audio": true}}, "audio": null, "audio_error": "too long to hold in memory"});
        let status = movie_status("long.mp4", &lost).unwrap_err();
        assert_eq!(status, "long.mp4: imported without its soundtrack, which could not be used: too long to hold in memory");
        let silent = json!({"video": {"info": {"has_audio": false}}, "audio": null, "audio_error": "no audio"});
        assert_eq!(movie_status("silent.mp4", &silent).unwrap(), "Imported silent.mp4");
        let whole = json!({"video": {"info": {"has_audio": true}}, "audio": {}, "audio_error": null});
        assert_eq!(movie_status("whole.mp4", &whole).unwrap(), "Imported whole.mp4");
        let damaged =
            json!({"video": {"info": {"has_audio": true}}, "audio": {"warning": "hurt audio.mp4: damaged in 2 place(s)"}, "audio_error": null});
        assert_eq!(movie_status("hurt.mp4", &damaged).unwrap_err(), "hurt audio.mp4: damaged in 2 place(s)");
    }

    /// A movie written again while the worker read it: what the worker hands over is of a file that is gone.
    /// Nothing is placed and the file is not read on this thread; the movie goes back to the worker, and what is
    /// placed is the file as it is now.
    #[test]
    fn a_movie_changed_while_it_was_read_is_read_again_on_the_worker() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mp4 = movie("changed.mp4", soundcraft_video::synth::h264_mp4(30, 10).unwrap());
        let rate = app.engine.session().sample_rate.hz();
        let read = soundcraft_engine::io::prepare_movie(&mp4, rate, soundcraft_engine::SrcQuality::Better, u64::MAX, None).unwrap();
        std::fs::write(&mp4, soundcraft_video::synth::h264_mp4(60, 10).unwrap()).unwrap();
        let hand_over = |app: &mut SoundApp, tries: u8| {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut job = Queued::new(app, Kind::Movie, json!({"path": mp4}));
            job.tries = tries;
            let session = app.engine.session_serial();
            app.imports.running = Some(Running {
                job,
                name: "changed.mp4".into(),
                rate,
                session,
                converts_into: None,
                room: 0,
                rx: Worker::Queue(rx),
                cancel: Default::default(),
                cancelled: false,
                ready: None,
            });
            tx.send(Ok(Ready::Movie(Box::new(read.clone())))).unwrap();
            // The handoff alone: no worker is started here, so anything placed was read on this thread.
            finish(app);
        };
        hand_over(&mut app, 0);
        assert!(app.engine.session().videos.is_empty() && app.engine.session().tracks.is_empty(), "placed on the UI thread");
        assert_eq!(app.imports.queue.front().map(|q| q.tries), Some(1), "it waits to be read again");
        assert!(app.ui.status.contains("Reading it again"), "{}", app.ui.status);
        settle(&mut app, &ctx);
        assert!(app.ui.status.starts_with("Imported changed.mp4"), "{}", app.ui.status);
        let s = app.engine.session();
        let video = s.tracks.iter().find(|t| t.kind == soundcraft_model::TrackKind::Video).expect("a Video track");
        assert_eq!(video.clips()[0].length, 120_000, "the 60 frames the file holds now");
        assert_eq!(s.videos.len(), 1);

        // A file that changed every time is given up on, still without being read here.
        hand_over(&mut app, MOVIE_RETRIES);
        assert!(!app.imports.busy());
        assert!(app.ui.status.contains("kept changing"), "{}", app.ui.status);
        assert_eq!(app.engine.session().videos.len(), 1);
    }

    /// A link that is pointed at another movie while the first one is read names a file nothing was prepared
    /// for. The movie it names now is not read on the UI thread either: it goes back to the worker.
    #[cfg(unix)]
    #[test]
    fn a_link_pointed_at_another_movie_while_it_was_read_is_read_again_on_the_worker() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let first = movie("link-first.mp4", soundcraft_video::synth::h264_mp4(30, 10).unwrap());
        let second = movie("link-second.mp4", soundcraft_video::synth::h264_mp4(60, 10).unwrap());
        let link = std::path::Path::new(&first).with_file_name(format!("link-{}.mp4", std::process::id()));
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink(&first, &link).unwrap();
        let path = link.to_string_lossy().into_owned();
        let rate = app.engine.session().sample_rate.hz();
        let read = soundcraft_engine::io::prepare_movie(&path, rate, soundcraft_engine::SrcQuality::Better, u64::MAX, None).unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let job = Queued::new(&app, Kind::Movie, json!({"path": path}));
        let session = app.engine.session_serial();
        app.imports.running = Some(Running {
            job,
            name: "link.mp4".into(),
            rate,
            session,
            converts_into: None,
            room: 0,
            rx: Worker::Queue(rx),
            cancel: Default::default(),
            cancelled: false,
            ready: None,
        });
        tx.send(Ok(Ready::Movie(Box::new(read)))).unwrap();
        // The handoff alone: no worker is started here, so anything placed was read on this thread.
        finish(&mut app);
        assert!(app.engine.session().videos.is_empty() && app.engine.session().tracks.is_empty(), "placed on the UI thread");
        assert_eq!(app.imports.queue.front().map(|q| q.tries), Some(1), "it waits to be read again");
        settle(&mut app, &ctx);
        let s = app.engine.session();
        let video = s.tracks.iter().find(|t| t.kind == soundcraft_model::TrackKind::Video).expect("a Video track");
        assert_eq!(video.clips()[0].length, 120_000, "the 60 frames of the movie the link names now");
        let _ = std::fs::remove_file(&link);
    }

    /// A movie is chosen for the session that was open: opened meanwhile, another session does not get it, whether
    /// the movie was still waiting or already being read. An audio file queued with it still imports.
    #[test]
    fn a_movie_is_not_placed_in_a_session_opened_after_it_was_chosen() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mp4 = movie("other-session.mp4", soundcraft_video::synth::h264_mp4(30, 10).unwrap());
        start_video(&mut app, json!({"path": mp4.clone()}));
        step(&mut app, &ctx);
        assert!(app.imports.label().is_some(), "the first movie is being read");
        start_video(&mut app, json!({"path": mp4}));
        start(&mut app, json!({"path": tone_wav("after-other-session.wav")}));
        app.document_replaced();
        settle(&mut app, &ctx);
        let s = app.engine.session();
        assert!(s.videos.is_empty(), "no movie was placed");
        assert_eq!(s.tracks.len(), 1, "the audio file still imports");
    }

    /// An agent is held to its folders on the thread its command runs on. A queued import is read on a worker
    /// and placed in a later frame: the folders in force when it was asked for still decide, for a movie and for
    /// an audio file, and a file inside them imports as ever.
    #[test]
    fn a_queued_import_is_held_to_the_folders_its_caller_was_held_to() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let allowed = std::env::temp_dir().join(format!("sc-ui-import-roots-{}", std::process::id()));
        std::fs::create_dir_all(&allowed).unwrap();
        let roots = file_access::AutomationRoots::new(&[allowed.as_path()], &[]).unwrap().unwrap();
        // Outside the agent's folder.
        let secret_movie = movie("outside-roots.mp4", soundcraft_video::synth::h264_mp4(30, 10).unwrap());
        let secret_wav = tone_wav("outside-roots.wav");
        file_access::confine(Some(&roots), || {
            start_video(&mut app, json!({"path": secret_movie}));
            start(&mut app, json!({"path": secret_wav}));
        });
        // The frames that read and place them run with no folders in force, like the app's own.
        for _ in 0..2_000 {
            step(&mut app, &ctx);
            if app.imports.label().is_some_and(|(name, _)| name == "outside-roots.wav") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.ui.status.contains("outside-roots.mp4") && !app.ui.status.starts_with("Imported"), "{}", app.ui.status);
        settle(&mut app, &ctx);
        assert!(app.ui.status.contains("outside-roots.wav") && !app.ui.status.starts_with("Imported"), "{}", app.ui.status);
        let s = app.engine.session();
        assert!(s.tracks.is_empty() && s.videos.is_empty() && s.sources.is_empty(), "nothing outside the folder was imported");

        let inside = allowed.join("inside-roots.wav");
        std::fs::copy(&secret_wav, &inside).unwrap();
        file_access::confine(Some(&roots), || start(&mut app, json!({"path": inside.to_string_lossy()})));
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 1, "{}", app.ui.status);
        // The person at the keyboard is held to nothing.
        start(&mut app, json!({"path": secret_wav}));
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 2, "{}", app.ui.status);
        let _ = std::fs::remove_dir_all(&allowed);
    }

    /// A file whose header promises 12 hours of sound, and no picture.
    fn long_talk(name: &str) -> String {
        let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone.clone(), tone] };
        let mut long = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
        // The header's 36-bit sample count, at byte 21 after "fLaC" and the block header.
        assert_eq!(&long[..4], b"fLaC");
        long[21] &= 0xF0;
        long[22..26].copy_from_slice(&(12 * 3_600 * 48_000_u32).to_be_bytes());
        movie(name, long)
    }

    /// Issue #2237: a recording of hours saved as .mp4 holds more sound than fits in memory, and no picture. Opened as a
    /// file or chosen in File › Import › Video, it comes in as sound played from disk, where it was asked for.
    #[test]
    fn a_movie_file_with_only_long_sound_is_imported_and_played_from_disk() {
        let ctx = egui::Context::default();
        let path = long_talk("long talk.mp4");
        for import in [start_video, open_movie] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            import(&mut app, json!({"path": path, "at": 4_800}));
            settle(&mut app, &ctx);
            let s = app.engine.session();
            assert_eq!(s.tracks.len(), 1, "{}", app.ui.status);
            assert_eq!(s.tracks[0].clips()[0].start, 4_800);
            assert_ne!(s.sources[0].path, path, "it plays from a file of the session");
            assert!(app.ui.status.starts_with("long talk.mp4: only the sound was imported."), "{}", app.ui.status);
            assert_eq!(app.imports.spawned, 1, "the file is read once");
        }
    }

    #[test]
    fn a_file_that_is_no_movie_reports_and_the_next_import_still_runs() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        start_video(&mut app, json!({"path": movie("junk.mov", b"not a movie at all".to_vec())}));
        start(&mut app, json!({"path": tone_wav("after-junk-movie.wav")}));
        for _ in 0..2_000 {
            step(&mut app, &ctx);
            if app.imports.label().is_some_and(|(name, _)| name == "after-junk-movie.wav") {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.ui.status.contains("junk.mov"), "the failure names the file: {}", app.ui.status);
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 1, "the audio file still imports");
        assert!(app.engine.session().videos.is_empty());
    }

    /// A failure, or a movie that came in only in part, is heard although the next file's audio is ready.
    #[test]
    fn what_went_wrong_is_heard_before_a_file_with_ready_audio() {
        let ctx = egui::Context::default();
        let junk = tone_wav("heard-junk.wav");
        std::fs::write(&junk, b"not audio").unwrap();
        let mkv = movie("heard-part.mkv", soundcraft_video::synth::h264_mkv(0, Some(20_000_000)).unwrap());
        for (kind, first) in [(Kind::Audio, junk), (Kind::Movie, mkv)] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            queue(&mut app, kind, json!({"path": first}));
            let last = tone_wav("heard-last.wav");
            let decoded =
                soundcraft_engine::io::decode_import(&last, app.engine.session().sample_rate.hz(), soundcraft_engine::SrcQuality::Better, u64::MAX)
                    .unwrap();
            place(&mut app, json!({"path": last, "at": 480}), Prepared::Ready(Box::new(decoded)));
            // What the live region holds when the window is drawn after each step.
            let mut heard: Vec<String> = Vec::new();
            for _ in 0..2_000 {
                step(&mut app, &ctx);
                if !app.ui.announcement.is_empty() && heard.last() != Some(&app.ui.announcement) {
                    heard.push(app.ui.announcement.clone());
                }
                if !app.imports.busy() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            assert!(heard.len() == 2 && heard[0].starts_with(&file_name(&first)), "{heard:?}");
        }
    }

    /// The audio of a song from another program can be long: it is read off the UI thread, and its tracks are added in one
    /// step once playback has stopped.
    #[test]
    fn a_dawproject_imports_in_the_background_from_its_menu_item() {
        use std::io::Write as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Song.dawproject");
        let xml = r#"<Project version="1.0"><Application name="Test" version="1"/><Structure><Track contentType="audio" id="a" name="Vox"/>
            <Track contentType="notes" id="b" name="Bass"/></Structure><Arrangement><Lanes timeUnit="beats"><Lanes track="a"><Clips>
            <Clip time="0" duration="1" contentTimeUnit="seconds"><Audio channels="1" duration="0.1" sampleRate="48000"><File path="a.wav"/></Audio></Clip>
            </Clips></Lanes></Lanes></Arrangement></Project>"#;
        let mut zip = zip::ZipWriter::new(std::fs::File::create(&path).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [("project.xml", xml.as_bytes().to_vec()), ("a.wav", std::fs::read(tone_wav("dawproject.wav")).unwrap())] {
            zip.start_file(name, stored).unwrap();
            zip.write_all(&bytes).unwrap();
        }
        zip.finish().unwrap();

        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        crate::menus::invoke_menu(&mut app, "file.import_dawproject", "File > Import > Session Data (DAWproject)...");
        assert_eq!(app.dialogs.open_name(), Some("path"), "it asks for the file");
        // Saved, it has an Audio Files folder. The song converts nothing into it, so a bounce may go there.
        app.engine.path = Some(dir.path().join("Mine.scraft").to_string_lossy().into_owned());
        assert!(crate::dialogs::open_path(&mut app, &path));
        assert!(app.imports.busy() && app.engine.session().tracks.is_empty(), "nothing is placed before the file is read");
        app.engine.transport.playing = true;
        step(&mut app, &ctx);
        assert!(app.imports.running.is_some(), "the file is being read");
        assert!(!app.imports.uses(&dir.path().join("Audio Files/Mix.wav")), "a bounce beside the song's audio is free to go");
        app.engine.path = None;
        std::thread::sleep(std::time::Duration::from_millis(300));
        step(&mut app, &ctx);
        assert!(app.imports.busy() && app.engine.session().tracks.is_empty(), "it waits for playback to stop");
        app.engine.transport.playing = false;
        // A punch that still takes in its end: placing the song would wait for it and hold the window up.
        let soon = app.clock_now() + std::time::Duration::from_secs(5);
        app.take_tail = Some(crate::TakeTail { until: soon, frames: None, bound: soon, defer: false, end: app.take_end(None, false) });
        step(&mut app, &ctx);
        assert!(app.take_tail.is_some() && app.imports.busy() && app.engine.session().tracks.is_empty(), "it waits for the take");
        app.take_tail = None;
        settle(&mut app, &ctx);
        let s = app.engine.session();
        assert_eq!((s.tracks.len(), s.tracks[0].name.as_str(), s.tracks[0].clips().len()), (1, "Vox", 1));
        assert_eq!(app.ui.status, "Imported Song.dawproject. Left out: MIDI and instrument tracks");
        assert_eq!(app.ui.announcement, app.ui.status);
        app.run("edit.undo", json!({})).unwrap();
        assert!(app.engine.session().tracks.is_empty(), "one undo step");

        // What didn't come in stays on the line behind a file that follows. The session opened with the song gets both.
        assert!(crate::dialogs::open_path(&mut app, &path));
        start(&mut app, json!({"path": tone_wav("after-dawproject.wav")}));
        app.doc_epoch += 1;
        settle(&mut app, &ctx);
        assert!(app.engine.session().tracks.iter().any(|t| t.name == "Vox"));
        assert!(app.ui.status.contains("Left out: MIDI and instrument tracks"), "{}", app.ui.status);

        // A file that can't be read is told while playback goes on, and doesn't keep the next one waiting.
        std::fs::write(&path, b"not a song").unwrap();
        app.engine.transport.playing = true;
        assert!(crate::dialogs::open_path(&mut app, &path));
        settle(&mut app, &ctx);
        assert!(!app.imports.busy() && app.ui.status.contains("not a DAWproject file"), "{}", app.ui.status);
    }
}
