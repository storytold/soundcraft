//! Import Audio reads and decodes on a worker thread, so the app keeps drawing and stays usable
//! while a long file loads (issue #597). When the audio is ready it is handed to the engine
//! (`Engine::offer_import`) and `file.import_audio` runs as before, now only placing the clip:
//! undo, the journal, the CLI, MCP and the control channel see the same command, and calls from
//! the control channel still run synchronously.

use crate::SoundApp;
use serde_json::Value;
use soundcraft_engine::file_access;
use soundcraft_engine::io::same_bounce_file;
use std::collections::VecDeque;
use std::path::Path;

/// Imports waiting and the one decoding now. One file decodes at a time: each can take gigabytes.
#[derive(Default)]
pub struct Imports {
    queue: VecDeque<Queued>,
    #[cfg(not(target_arch = "wasm32"))]
    running: Option<Running>,
    /// Cancelled imports whose workers are still stopping: closing the app waits for them, so a
    /// conversion removes its part file instead of being cut off mid-write. Each is kept with the
    /// folder it converts into: a file it has written there is removed when its result is dropped.
    #[cfg(not(target_arch = "wasm32"))]
    stopping: Vec<(Worker, Option<std::path::PathBuf>)>,
}

/// How long closing the app waits for import workers to stop. A conversion stops within a block;
/// an in-memory decode can't stop early, and is left to finish on its own after this.
#[cfg(not(target_arch = "wasm32"))]
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// An import waiting its turn, with the folders in force when it was asked for: an agent's import
/// stays inside the agent's folders when it runs later, outside the agent's input.
struct Queued {
    params: Value,
    roots: Option<Roots>,
}

impl Queued {
    #[cfg(any(unix, windows))]
    fn external(&self) -> bool {
        linking(&self.params) || self.params.get("media_folder").is_some_and(Value::is_string)
    }

    fn new(params: Value) -> Self {
        Self { params, roots: file_access::current() }
    }
}

type Roots = std::sync::Arc<file_access::AutomationRoots>;

#[cfg(not(target_arch = "wasm32"))]
type Worker = std::sync::mpsc::Receiver<Result<soundcraft_engine::io::DecodedImport, String>>;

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
        for (rx, _) in self.stopping.drain(..) {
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
    let conflict = app.bounce.as_ref().is_some_and(|job| reads_file(params, job.path()));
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

/// Starts the next import, and places a finished one. Called every frame from `logic`.
pub fn step(app: &mut SoundApp, ctx: &egui::Context) {
    if app.bounce.is_some() {
        return;
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        finish(app);
        // A cancelled decode still running holds its memory (an in-memory one can't stop early):
        // the next waits for it, so cancelling and importing again never runs two at once.
        if app.imports.running.is_none()
            && app.imports.stopping.is_empty()
            && let Some(job) = app.imports.queue.pop_front()
        {
            spawn(app, job, ctx);
        }
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = ctx;
        while let Some(job) = app.imports.queue.pop_front() {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.params));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn spawn(app: &mut SoundApp, job: Queued, ctx: &egui::Context) {
    let params = &job.params;
    let roots = job.roots.clone();
    let path = params.get("path").and_then(Value::as_str).unwrap_or_default().to_string();
    let name = file_name(&path);
    let rate = app.engine.session().sample_rate.hz();
    let session = app.engine.session_serial();
    // A file too long to hold in memory is converted into the session's media folder (#675).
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
    let converts_into = large.as_ref().filter(|_| !linking(params) && !into_media_folder).map(|l| l.dir.clone());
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
        Ok(_) => app.imports.running = Some(Running { job, name, rate, session, converts_into, rx, cancel, cancelled: false }),
        // No thread to spare: import the old way rather than not at all.
        Err(_) => {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.params));
        }
    }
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
    let Some(r) = &app.imports.running else { return };
    let done = match r.rx.try_recv() {
        Ok(done) => done,
        Err(std::sync::mpsc::TryRecvError::Empty) => return,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(format!("{}: the import stopped", r.name)),
    };
    let Some(Running { job, name, cancelled: false, .. }) = app.imports.running.take() else { return };
    match done {
        Ok(decoded) => {
            app.engine.offer_import(decoded);
            let linking = linking(&job.params);
            if file_access::confine(job.roots.as_ref(), || run_now(app, job.params)) {
                app.ui.status = if linking {
                    crate::localized_format!("Linked {name}", name = name)
                } else {
                    crate::localized_format!("Imported {name}", name = name)
                };
            }
            app.engine.drop_offered_imports();
        }
        Err(e) => app.ui.status = e,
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

/// Runs `file.import_audio` on this thread; the status line shows a failure. True on success.
fn run_now(app: &mut SoundApp, params: Value) -> bool {
    match app.run("file.import_audio", params) {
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
        app.imports.running = Some(Running {
            job: Queued::new(json!({"path":"old.wav","link":true})),
            name: "old.wav".into(),
            rate: 48_000,
            session: app.engine.session_serial(),
            converts_into: None,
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
        app.imports.stopping.push((rx, None));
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
            job: Queued::new(json!({"path":"long.flac"})),
            name: "long.flac".into(),
            rate: 48_000,
            session: app.engine.session_serial(),
            converts_into: Some(folder.clone()),
            rx,
            cancel: Default::default(),
            cancelled: false,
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
        app.imports.stopping.push((rx, Some(folder.clone())));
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
