//! Import Audio reads and decodes on a worker thread, so the app keeps drawing and stays usable
//! while a long file loads (issue #597). When the audio is ready it is handed to the engine
//! (`Engine::offer_import`) and `file.import_audio` runs as before, now only placing the clip:
//! undo, the journal, the CLI, MCP and the control channel see the same command, and calls from
//! the control channel still run synchronously.

use crate::SoundApp;
use serde_json::Value;
use soundcraft_engine::file_access;
use std::collections::VecDeque;

/// Imports waiting and the one decoding now. One file decodes at a time: each can take gigabytes.
#[derive(Default)]
pub struct Imports {
    queue: VecDeque<Queued>,
    /// What the files imported since the queue was last empty could not do, with the session each
    /// went into: said until the queue is empty again, not only until the next file lands.
    warnings: Vec<(u64, String)>,
    #[cfg(not(target_arch = "wasm32"))]
    running: Option<Running>,
    /// Cancelled imports whose workers are still stopping: closing the app waits for them, so a
    /// conversion removes its part file instead of being cut off mid-write.
    #[cfg(not(target_arch = "wasm32"))]
    stopping: Vec<Worker>,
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
    params: Value,
    roots: Option<Roots>,
    /// The document (`SoundApp::doc_epoch`) the import was aimed at, when it names a place in it (a track a file
    /// was dropped on): it is dropped rather than placed in a session opened meanwhile, whose tracks can have
    /// the same ids. `None` goes to whichever session is open, as a picked file always did.
    doc: Option<u64>,
    /// The file's audio, when it was decoded already (while it hovered) but an earlier import was still running or
    /// waiting: it is placed in its turn, without reading the file again.
    ready: Option<Box<soundcraft_engine::io::DecodedImport>>,
}

impl Queued {
    #[cfg(any(unix, windows))]
    fn external(&self) -> bool {
        linking(&self.params) || self.params.get("media_folder").is_some_and(Value::is_string)
    }

    fn new(params: Value) -> Self {
        Self { params, roots: file_access::current(), doc: None, ready: None }
    }

    /// An import aimed at a place in the document `doc`.
    fn aimed(params: Value, doc: u64) -> Self {
        Self { doc: Some(doc), ..Self::new(params) }
    }
}

type Roots = std::sync::Arc<file_access::AutomationRoots>;

#[cfg(not(target_arch = "wasm32"))]
type Worker = Decoding;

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
    /// The decode was started while the file hovered over the Edit window, before it was dropped
    /// ([`Prepared::Decoding`]). It holds the audio in memory and so refuses a file too long for that: when it
    /// fails, the file is read again in its turn, as a picked file is, which converts such a file instead.
    hovered: bool,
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
        let singles: Vec<Value> = paths
            .iter()
            .filter_map(Value::as_str)
            .map(|p| {
                let mut one = params.clone();
                if let Some(o) = one.as_object_mut() {
                    o.remove("paths");
                    o.insert("path".into(), Value::from(p));
                }
                one
            })
            .collect();
        if !singles.is_empty() {
            app.imports.queue.extend(singles.into_iter().map(Queued::new));
            return;
        }
    }
    if cfg!(target_arch = "wasm32") || params.get("path").and_then(Value::as_str).is_none() {
        run_now(app, params);
        return;
    }
    app.imports.queue.push_back(Queued::new(params));
}

/// Imports the file of `params` at a place in the open session (a track, a position under the pointer), using what
/// is `prepared` of it: audio that is ready is placed now, a decode under way is waited for instead of starting
/// another, and otherwise the file is read in its turn. Files are placed in the order they were released: while an
/// import is running or waiting, a file whose audio is ready waits behind it (keeping its audio) rather than being
/// placed ahead of it. If another session is opened before the audio is placed, the import is dropped.
pub(crate) fn place(app: &mut SoundApp, params: Value, prepared: Prepared) {
    let mut job = Queued::aimed(params, app.doc_epoch);
    let has_path = job.params.get("path").and_then(Value::as_str).is_some();
    let idle = !app.imports.busy();
    match prepared {
        // Read again in its turn, which copies or converts it into the session.
        Prepared::Ready(decoded) if lacks_copy(app, &decoded) => app.imports.queue.push_back(job),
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
            app.imports.running = Some(Running { job, name, rate, session, rx, cancel, hovered: true, cancelled: false });
        }
        _ if cfg!(target_arch = "wasm32") || !has_path => {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.params));
        }
        _ => app.imports.queue.push_back(job),
    }
}

/// Whether `decoded`, read while its file hovered, would have a file of its own to play from had it been picked:
/// it holds a long file in memory, or it plays the original although the open session is saved (the original
/// may be on a card about to be ejected).
fn lacks_copy(app: &SoundApp, decoded: &soundcraft_engine::io::DecodedImport) -> bool {
    decoded.long_in_memory() || decoded.plays_original() && app.engine.path.is_some()
}

/// Places `job`'s file from its audio, decoded already.
fn place_ready(app: &mut SoundApp, job: Queued, decoded: soundcraft_engine::io::DecodedImport) {
    app.engine.offer_import(decoded);
    run_job(app, job);
    app.engine.drop_offered_imports();
}

/// Starts the next import, and places a finished one. Called every frame from `logic`.
pub fn step(app: &mut SoundApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        finish(app);
        // An import aimed at a session that is no longer open is not read at all. That takes in one that was
        // decoding when the other session opened and was put back in the queue above.
        let open = app.doc_epoch;
        app.imports.queue.retain(|q| q.doc.is_none_or(|doc| doc == open));
        // A cancelled decode still running holds its memory (an in-memory one can't stop early):
        // the next waits for it, so cancelling and importing again never runs two at once.
        // A file whose audio is ready is placed at once, so the ones behind it need not wait a frame.
        while app.imports.running.is_none()
            && app.imports.stopping.is_empty()
            && let Some(mut job) = app.imports.queue.pop_front()
        {
            match job.ready.take() {
                Some(decoded) => place_ready(app, job, *decoded),
                None => {
                    spawn(app, job, ctx);
                    break;
                }
            }
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        while let Some(mut job) = app.imports.queue.pop_front() {
            match job.ready.take() {
                Some(decoded) => place_ready(app, job, *decoded),
                None => {
                    file_access::confine(job.roots.as_ref(), || run_now(app, job.params));
                }
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(app: &mut SoundApp, job: Queued, ctx: &egui::Context) {
    let params = &job.params;
    let roots = job.roots.clone();
    let path = params.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
    let name = file_name(&path);
    #[cfg(test)]
    {
        app.imports.spawned += 1;
    }
    let rate = app.engine.session().sample_rate.hz();
    let session = app.engine.session_serial();
    // A long file that can't play from disk as it is gets converted into the session's media folder (#675).
    // When that folder can't be made, a file that fits in memory still imports; one that doesn't
    // is refused as too large, with the reason there is nowhere to convert it.
    // An import linked, or copied into a Media Folder, is never converted.
    let into_media_folder = params.get("media_folder").is_some_and(Value::is_string);
    let (unsaved, no_folder) = if app.engine.path.is_some() || linking(params) || into_media_folder {
        (None, None)
    } else {
        match app.unsaved_media_dir() {
            Ok(dir) => (Some(dir), None),
            Err(why) => (None, Some(why)),
        }
    };
    let large = soundcraft_engine::io::LargeImport::for_session(&app.engine, unsaved.as_deref());
    let cancel = large.as_ref().map_or_else(Default::default, |l| std::sync::Arc::clone(&l.cancel));
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    #[cfg(any(unix, windows))]
    let (folders, link) = (app.engine.media_catalog.clone(), linking(params));
    #[cfg(any(unix, windows))]
    let media_folder = params.get("media_folder").and_then(Value::as_str).map(std::path::PathBuf::from);
    let work = move || {
        // Reading the file, writing a conversion and removing it all stay inside the folders the
        // import was asked for in.
        let r = file_access::confine(roots.as_ref(), || {
            #[cfg(any(unix, windows))]
            match &media_folder {
                Some(folder) => return soundcraft_engine::io::decode_into(&path, rate, &folders, folder),
                None if link => return soundcraft_engine::io::decode_link(&path, rate, &folders),
                None => {}
            }
            soundcraft_engine::io::decode_import_into(&path, rate, large.as_ref())
        });
        let r = r.map_err(|e| match (&no_folder, e.to_string()) {
            (Some(why), e) if e.contains("too large") => format!("{e} (nowhere to convert it to: {why})"),
            (_, e) => e,
        });
        let _ = tx.send(r);
        ctx.request_repaint();
    };
    match std::thread::Builder::new().name("audio-import".into()).spawn(work) {
        // No status line here: it may hold the previous file's failure, and the progress note names this file.
        Ok(_) => app.imports.running = Some(Running { job, name, rate, session, rx, cancel, hovered: false, cancelled: false }),
        // No thread to spare: import the old way rather than not at all.
        Err(_) => {
            run_job(app, job);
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
    let Some(Running { job, hovered, cancelled: false, .. }) = app.imports.running.take() else { return };
    // Aimed at a place in a session that is no longer open: not placed in the one that is.
    if job.doc.is_some_and(|doc| doc != app.doc_epoch) {
        return;
    }
    // What the decode started while hovering could not do, reading the file in its turn may: a file too long
    // for memory, or long enough to play from disk, is converted there, and one that plays from disk is copied
    // into a saved session. Its failure is the one that is shown.
    if hovered && done.as_ref().map_or(true, |decoded| lacks_copy(app, decoded)) {
        app.imports.queue.push_front(job);
        return;
    }
    match done {
        Ok(decoded) => place_ready(app, job, decoded),
        Err(e) => {
            app.ui.status = e;
            keep_warnings(app);
        }
    }
}

/// Imports the file of `job` and says how that went.
fn run_job(app: &mut SoundApp, job: Queued) {
    let name = file_name(job.params.get("path").and_then(Value::as_str).unwrap_or_default());
    let linking = linking(&job.params);
    match file_access::confine(job.roots.as_ref(), || run_now(app, job.params)) {
        Placed::Fully if linking => app.ui.status = crate::localized_format!("Linked {name}", name = name),
        Placed::Fully => app.ui.status = crate::localized_format!("Imported {name}", name = name),
        Placed::Warned => app.imports.warnings.push((app.engine.session_serial(), app.ui.status.clone())),
        Placed::Failed => {}
    }
    keep_warnings(app);
}

/// Shows what earlier files of the queue could not do again after the status line of the latest one,
/// and forgets it with the last file, or with the session.
fn keep_warnings(app: &mut SoundApp) {
    let session = app.engine.session_serial();
    app.imports.warnings.retain(|(s, _)| *s == session);
    // (compared whole: the name of one file can end like another's)
    let mut earlier: Vec<&str> = Vec::new();
    for (_, w) in &app.imports.warnings {
        if *w != app.ui.status && !earlier.contains(&w.as_str()) {
            earlier.push(w);
        }
    }
    if !earlier.is_empty() {
        // A status line just announced is announced as it now reads: another text would silence it.
        let announced = app.ui.announcement == app.ui.status;
        app.ui.status = format!("{} · {}", app.ui.status, earlier.join(" · "));
        if announced {
            app.ui.announce_status();
        }
    }
    if !app.imports.busy() {
        app.imports.warnings.clear();
    }
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Whether the file is to be played from where it is, not copied into the session.
fn linking(params: &Value) -> bool {
    params.get("link").and_then(Value::as_bool) == Some(true)
}

/// How an import went.
enum Placed {
    Fully,
    Warned,
    Failed,
}

/// Runs `file.import_audio` on this thread; the status line shows a failure or a warning.
fn run_now(app: &mut SoundApp, params: Value) -> Placed {
    match app.run("file.import_audio", params) {
        Ok(v) => {
            if v["warning"].is_null() {
                Placed::Fully
            } else {
                Placed::Warned
            }
        }
        Err(e) => {
            app.ui.status = crate::localization::error_text(&e);
            Placed::Failed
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
        keep_warnings(app);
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
        app.imports.running = Some(Running {
            job: Queued::new(json!({"path":"old.wav","link":true})),
            name: "old.wav".into(),
            rate: 48_000,
            session: app.engine.session_serial(),
            rx,
            cancel: Default::default(),
            hovered: false,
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
            let decoded = soundcraft_engine::io::decode_import(wav, rate).unwrap();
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
        tx.send(soundcraft_engine::io::decode_import(&wav, rate).map_err(|e| e.to_string())).unwrap();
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
                let hover = || soundcraft_engine::io::decode_import(file, rate).unwrap();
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
        let ready = soundcraft_engine::io::decode_import(&second, rate).unwrap();
        place(&mut app, json!({"path": second, "at": 48_000, "track": track.0, "new_tracks": false}), Prepared::Ready(Box::new(ready)));
        assert!(app.engine.session().track(track).unwrap().clips().is_empty(), "the later drop is not placed ahead of the earlier one");
        assert_eq!(app.imports.queue.len(), 1);
        tx.send(soundcraft_engine::io::decode_import(&first, rate).map_err(|e| e.to_string())).unwrap();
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
        app.run("session.new", json!({})).unwrap();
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
            app.imports.queue.push_back(Queued::new(json!({"path": path})));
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
}
