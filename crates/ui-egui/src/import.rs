//! Import Audio reads and decodes on a worker thread, so the app keeps drawing and stays usable
//! while a long file loads (issue #597). When the audio is ready it is handed to the engine
//! (`Engine::offer_import`) and `file.import_audio` runs as before, now only placing the clip:
//! undo, the journal, the CLI, MCP and the control channel see the same command, and calls from
//! the control channel still run synchronously. Import Video goes the same way (issue #2252): the movie is read and
//! its soundtrack decoded on the worker (`prepare_movie`, `Engine::offer_movie`), and `file.import_video` places.

use crate::SoundApp;
use serde_json::Value;
use soundcraft_engine::file_access;
use std::collections::VecDeque;

/// Imports waiting and the one decoding now. One file decodes at a time: each can take gigabytes.
#[derive(Default)]
pub struct Imports {
    queue: VecDeque<Queued>,
    #[cfg(not(target_arch = "wasm32"))]
    running: Option<Running>,
    /// Cancelled imports whose workers are still stopping: closing the app waits for them, so a
    /// conversion removes its part file instead of being cut off mid-write.
    #[cfg(not(target_arch = "wasm32"))]
    stopping: Vec<Worker>,
}

/// How long closing the app waits for import workers to stop. A conversion stops within a block;
/// an in-memory decode can't stop early, and is left to finish on its own after this.
#[cfg(not(target_arch = "wasm32"))]
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// An import waiting its turn, with the folders in force when it was asked for: an agent's import
/// stays inside the agent's folders when it runs later, outside the agent's input.
struct Queued {
    kind: Kind,
    params: Value,
    /// The document (`SoundApp::doc_epoch`) a movie was chosen for: it is not placed in a session opened after
    /// that. `None` for audio, which goes to the session that is open.
    doc: Option<u64>,
    roots: Option<Roots>,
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
        Self { kind, params, doc: (kind == Kind::Movie).then_some(app.doc_epoch), roots: file_access::current(), tries: 0 }
    }
}

/// What a queued file is imported as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// `file.import_audio`.
    Audio,
    /// `file.import_video`: the picture and the soundtrack.
    Movie,
}

impl Kind {
    fn command(self) -> &'static str {
        match self {
            Kind::Audio => "file.import_audio",
            Kind::Movie => "file.import_video",
        }
    }
}

/// What the worker made of a file.
#[cfg(not(target_arch = "wasm32"))]
enum Ready {
    Audio(Box<soundcraft_engine::io::DecodedImport>),
    Movie(Box<soundcraft_engine::io::PreparedMovie>),
}

type Roots = std::sync::Arc<file_access::AutomationRoots>;

#[cfg(not(target_arch = "wasm32"))]
type Worker = std::sync::mpsc::Receiver<Result<Ready, String>>;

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
    rx: Worker,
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
        for rx in self.stopping.drain(..) {
            // What arrives is dropped unplaced, which removes a converted file.
            let _ = rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()));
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

    /// Stops the file importing now and drops the ones waiting. A conversion stops and removes
    /// its part file; anything the worker still sends is dropped unplaced.
    pub fn cancel(&mut self) {
        self.queue.clear();
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(r) = self.running.take() {
            r.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            self.stopping.push(r.rx);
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

/// Imports the audio file `params["path"]` names (the `file.import_audio` params) in the
/// background; several `paths` queue one import each. Anything else (no path, the browser) runs the command now.
pub fn start(app: &mut SoundApp, params: Value) {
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

fn queue(app: &mut SoundApp, kind: Kind, params: Value) {
    if cfg!(target_arch = "wasm32") || params.get("path").and_then(Value::as_str).is_none() {
        run_now(app, kind, params);
        return;
    }
    let queued = Queued::new(app, kind, params);
    app.imports.queue.push_back(queued);
}

/// Starts the next import, and places a finished one. Called every frame from `logic`.
pub fn step(app: &mut SoundApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        finish(app);
        // A cancelled decode still running holds its memory (an in-memory one can't stop early):
        // the next waits for it, so cancelling and importing again never runs two at once.
        if app.imports.running.is_none()
            && app.imports.stopping.is_empty()
            && let Some(job) = app.imports.queue.pop_front()
        {
            // A movie chosen in a session that is no longer open is not read at all.
            if job.doc.is_none_or(|doc| doc == app.doc_epoch) {
                spawn(app, job, ctx);
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        while let Some(job) = app.imports.queue.pop_front() {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.kind, job.params));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(app: &mut SoundApp, job: Queued, ctx: &egui::Context) {
    let kind = job.kind;
    let params = &job.params;
    let roots = job.roots.clone();
    let path = params.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
    let name = file_name(&path);
    let rate = app.engine.session().sample_rate.hz();
    let session = app.engine.session_serial();
    // A file too long to hold in memory is converted into the session's media folder (#675).
    // When that folder can't be made, a file that fits in memory still imports; one that doesn't
    // is refused as too large, with the reason there is nowhere to convert it. A movie's soundtrack is not
    // converted: it is decoded in memory, as the command decodes it.
    // An import linked, or copied into a Media Folder, is never converted.
    let into_media_folder = params.get("media_folder").is_some_and(Value::is_string);
    let (unsaved, no_folder) = if kind == Kind::Movie || app.engine.path.is_some() || linking(params) || into_media_folder {
        (None, None)
    } else {
        match app.unsaved_media_dir() {
            Ok(dir) => (Some(dir), None),
            Err(why) => (None, Some(why)),
        }
    };
    let large = if kind == Kind::Audio { soundcraft_engine::io::LargeImport::for_session(&app.engine, unsaved.as_deref()) } else { None };
    let cancel = large.as_ref().map_or_else(Default::default, |l| std::sync::Arc::clone(&l.cancel));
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
                        Some(folder) => soundcraft_engine::io::decode_into(&path, rate, &folders, folder),
                        None if link => soundcraft_engine::io::decode_link(&path, rate, &folders),
                        None => soundcraft_engine::io::decode_import_into(&path, rate, large.as_ref()),
                    };
                    #[cfg(not(any(unix, windows)))]
                    let decoded = soundcraft_engine::io::decode_import_into(&path, rate, large.as_ref());
                    decoded.map(|d| Ready::Audio(Box::new(d)))
                }
                Kind::Movie => soundcraft_engine::io::prepare_movie(&path, rate).map(|m| Ready::Movie(Box::new(m))),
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
    match std::thread::Builder::new().name("audio-import".into()).spawn(work) {
        // No status line here: it may hold the previous file's failure, and the progress note names this file.
        Ok(_) => app.imports.running = Some(Running { job, name, rate, session, rx, cancel, cancelled: false }),
        // No thread to spare. A movie is read on a worker or not at all: decoding its soundtrack here would hold
        // the window up.
        Err(why) if kind == Kind::Movie => {
            app.ui.status = crate::localized_format!("{name}: could not start reading it ({why})", name = name, why = why);
        }
        // An audio file is imported the old way rather than not at all.
        Err(_) => {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.kind, job.params));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn finish(app: &mut SoundApp) {
    // Workers that were cancelled: drop what they sent (unplaced), once they have stopped.
    app.imports.stopping.retain(|rx| matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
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
            app.imports.stopping.push(r.rx);
        }
        return;
    }
    let Some(r) = &app.imports.running else { return };
    let done = match r.rx.try_recv() {
        Ok(done) => done,
        Err(std::sync::mpsc::TryRecvError::Empty) => return,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(format!("{}: the import stopped", r.name)),
    };
    let Some(Running { job, name, cancelled: false, .. }) = app.imports.running.take() else { return };
    // A movie chosen for a session that is no longer open is not placed in the one that is.
    if job.doc.is_some_and(|doc| doc != app.doc_epoch) {
        return;
    }
    match done {
        Ok(Ready::Audio(decoded)) => app.engine.offer_import(*decoded),
        // With a movie handed over, the command places that one or none: it reads no file on this thread.
        Ok(Ready::Movie(movie)) => app.engine.offer_movie(*movie),
        Err(e) => {
            app.ui.status = e;
            return;
        }
    }
    let linking = job.kind == Kind::Audio && linking(&job.params);
    // Placed under the caller's folders too: the command checks the path again.
    if file_access::confine(job.roots.as_ref(), || run_now(app, job.kind, job.params.clone())) {
        app.ui.status =
            if linking { crate::localized_format!("Linked {name}", name = name) } else { crate::localized_format!("Imported {name}", name = name) };
    } else if app.engine.offered_movie_was_refused() {
        read_again(app, job, &name);
    }
    app.engine.drop_offered_imports();
}

/// The command refused what the worker made of a movie: its file changed since, or the path names another file now.
/// Reading that one here, on the UI thread, would hold the window up. It goes back to the head of the queue, to be read
/// again on the worker with the document and the folders it was asked for with. A file that keeps changing is
/// given up on, with the reason.
#[cfg(not(target_arch = "wasm32"))]
fn read_again(app: &mut SoundApp, mut job: Queued, name: &str) {
    if job.tries < MOVIE_RETRIES {
        job.tries += 1;
        app.ui.status = crate::localized_format!("{name}: the file changed while it was read. Reading it again.", name = name);
        app.imports.queue.push_front(job);
    } else {
        app.ui.status =
            crate::localized_format!("{name}: the file kept changing while it was read. Import it again when it is complete.", name = name);
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Whether the file is to be played from where it is, not copied into the session.
#[cfg(not(target_arch = "wasm32"))]
fn linking(params: &Value) -> bool {
    params.get("link").and_then(Value::as_bool) == Some(true)
}

/// Runs the import command on this thread; the status line shows a failure. True on success.
fn run_now(app: &mut SoundApp, kind: Kind, params: Value) -> bool {
    match app.run(kind.command(), params) {
        Ok(_) => true,
        Err(e) => {
            app.ui.status = crate::localization::error_text(&e);
            false
        }
    }
}

/// A small, non-blocking note while files import, with Cancel: the rest of the app stays usable.
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some((name, waiting)) = app.imports.label() else { return };
    let mut cancel = false;
    egui::Area::new(egui::Id::unique("audio_import_progress")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -40.0)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new());
                let more = if waiting > 0 { format!(" ({waiting} more)") } else { String::new() };
                ui.label(crate::localized_format!("Importing {name}{more}", name = name, more = more));
                cancel = ui.button(crate::localization::text("Cancel")).clicked();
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
        app.ui.status = crate::localization::text("Import cancelled").into();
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
            rx,
            cancel: Default::default(),
            cancelled: false,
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
        app.imports.stopping.push(rx);
        start(&mut app, json!({"path": tone_wav("after-cancel.wav")}));
        step(&mut app, &ctx);
        assert!(app.imports.running.is_none(), "a second decode started");
        assert_eq!(app.imports.label().map(|l| l.0), Some("after-cancel.wav".to_string()), "the waiting import still shows");
        drop(still_running);
        settle(&mut app, &ctx);
        assert_eq!(app.engine.session().tracks.len(), 1);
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

    /// A movie written again while the worker read it: what the worker hands over is of a file that is gone.
    /// Nothing is placed and the file is not read on this thread; the movie goes back to the worker, and what is
    /// placed is the file as it is now.
    #[test]
    fn a_movie_changed_while_it_was_read_is_read_again_on_the_worker() {
        let ctx = egui::Context::default();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        let mp4 = movie("changed.mp4", soundcraft_video::synth::h264_mp4(30, 10).unwrap());
        let rate = app.engine.session().sample_rate.hz();
        let read = soundcraft_engine::io::prepare_movie(&mp4, rate).unwrap();
        std::fs::write(&mp4, soundcraft_video::synth::h264_mp4(60, 10).unwrap()).unwrap();
        let hand_over = |app: &mut SoundApp, tries: u8| {
            let (tx, rx) = std::sync::mpsc::channel();
            let mut job = Queued::new(app, Kind::Movie, json!({"path": mp4}));
            job.tries = tries;
            let session = app.engine.session_serial();
            app.imports.running = Some(Running { job, name: "changed.mp4".into(), rate, session, rx, cancel: Default::default(), cancelled: false });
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
        let read = soundcraft_engine::io::prepare_movie(&path, rate).unwrap();
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&second, &link).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let job = Queued::new(&app, Kind::Movie, json!({"path": path}));
        let session = app.engine.session_serial();
        app.imports.running = Some(Running { job, name: "link.mp4".into(), rate, session, rx, cancel: Default::default(), cancelled: false });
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
}
