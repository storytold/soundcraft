//! Import Audio reads and decodes on a worker thread, so the app keeps drawing and stays usable
//! while a long file loads (issue #597). When the audio is ready it is handed to the engine
//! (`Engine::offer_import`) and `file.import_audio` runs as before, now only placing the clip:
//! undo, the journal, the CLI, MCP and the control channel see the same command, and calls from
//! the control channel still run synchronously.

use crate::SoundApp;
use serde_json::Value;
use soundcraft_engine::file_access;
use std::collections::VecDeque;

/// One import waiting its turn.
struct Queued {
    params: Value,
    roots: Option<std::sync::Arc<file_access::AutomationRoots>>,
    /// The document (`SoundApp::doc_epoch`) the import was aimed at, when it names a place in it (a track a file
    /// was dropped on): it is dropped rather than placed in a session opened meanwhile, whose tracks can have
    /// the same ids. `None` goes to whichever session is open, as a picked file always did.
    doc: Option<u64>,
}

impl Queued {
    fn new(params: Value) -> Self {
        Self { params, roots: file_access::current(), doc: None }
    }

    /// An import aimed at a place in the document `doc`.
    fn aimed(params: Value, doc: u64) -> Self {
        Self { doc: Some(doc), ..Self::new(params) }
    }
}

/// Imports waiting and the one decoding now. One file decodes at a time: each can take gigabytes.
#[derive(Default)]
pub struct Imports {
    queue: VecDeque<Queued>,
    #[cfg(not(target_arch = "wasm32"))]
    running: Option<Running>,
    /// How many files this queue started reading itself.
    #[cfg(test)]
    pub(crate) spawned: usize,
}

/// What a caller of [`place`] already has of the file.
pub(crate) enum Prepared {
    /// Nothing: the file is read in its turn.
    No,
    /// The audio, decoded for this session's rate.
    Ready(soundcraft_engine::io::DecodedImport),
    /// A worker that is decoding it for `rate` and will send it here.
    #[cfg(not(target_arch = "wasm32"))]
    Decoding { rate: u32, rx: Decoding },
}

/// Where a worker sends the file it decoded.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) type Decoding = std::sync::mpsc::Receiver<Result<soundcraft_engine::io::DecodedImport, String>>;

#[cfg(not(target_arch = "wasm32"))]
struct Running {
    cancelled: bool,
    job: Queued,
    name: String,
    /// The session rate the audio is decoded for.
    rate: u32,
    rx: Decoding,
}

impl Imports {
    /// A queued Link belongs to the document where it was requested.
    #[cfg(any(unix, windows))]
    pub(crate) fn cancel_links(&mut self) {
        self.queue.retain(|q| !linking(&q.params));
        // A decoder may still own a large buffer. Keep its slot until it returns,
        // even if the new document immediately queues another import.
        if let Some(r) = self.running.as_mut()
            && linking(&r.job.params)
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

    /// The file decoding now and how many wait after it.
    fn label(&self) -> Option<(String, usize)> {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(r) = &self.running {
            return Some((r.name.clone(), self.queue.len()));
        }
        None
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

fn file_name(params: &Value) -> String {
    let path = params.get("path").and_then(Value::as_str).unwrap_or_default();
    std::path::Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// Imports the file of `params` at a place in the open session (a track, a position under the pointer), using what
/// is `prepared` of it: audio that is ready is placed now, a decode under way is waited for instead of starting
/// another, and otherwise the file is read in its turn. If another session is opened before the audio is placed,
/// the import is dropped.
pub(crate) fn place(app: &mut SoundApp, params: Value, prepared: Prepared) {
    let job = Queued::aimed(params, app.doc_epoch);
    let has_path = job.params.get("path").and_then(Value::as_str).is_some();
    let decoded = match prepared {
        Prepared::Ready(decoded) => decoded,
        #[cfg(not(target_arch = "wasm32"))]
        Prepared::Decoding { rate, rx } if app.imports.running.is_none() && has_path => {
            app.imports.running = Some(Running { name: file_name(&job.params), job, rate, rx, cancelled: false });
            return;
        }
        _ if cfg!(target_arch = "wasm32") || !has_path => {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.params));
            return;
        }
        _ => {
            app.imports.queue.push_back(job);
            return;
        }
    };
    let name = file_name(&job.params);
    app.engine.offer_import(decoded);
    if file_access::confine(job.roots.as_ref(), || run_now(app, job.params)) {
        app.ui.status = crate::localized_format!("Imported {name}", name = name);
    }
    app.engine.drop_offered_imports();
}

/// Starts the next import, and places a finished one. Called every frame from `logic`.
pub fn step(app: &mut SoundApp, ctx: &egui::Context) {
    #[cfg(not(target_arch = "wasm32"))]
    {
        finish(app);
        // An import aimed at a session that is no longer open is not read at all.
        let open = app.doc_epoch;
        app.imports.queue.retain(|q| q.doc.is_none_or(|doc| doc == open));
        if app.imports.running.is_none()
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
    let name = file_name(params);
    #[cfg(test)]
    {
        app.imports.spawned += 1;
    }
    let rate = app.engine.session().sample_rate.hz();
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    #[cfg(any(unix, windows))]
    let folders = linking(params).then(|| app.engine.media_catalog.clone());
    let work = move || {
        file_access::confine(roots.as_ref(), || {
            #[cfg(any(unix, windows))]
            let r = match &folders {
                Some(folders) => soundcraft_engine::io::decode_link(&path, rate, folders),
                None => soundcraft_engine::io::decode_import(&path, rate),
            };
            #[cfg(not(any(unix, windows)))]
            let r = soundcraft_engine::io::decode_import(&path, rate);
            let r = r.map_err(|e| e.to_string());
            let _ = tx.send(r);
            ctx.request_repaint();
        })
    };
    match std::thread::Builder::new().name("audio-import".into()).spawn(work) {
        // No status line here: it may hold the previous file's failure, and the progress note names this file.
        Ok(_) => app.imports.running = Some(Running { job, name, rate, rx, cancelled: false }),
        // No thread to spare: import the old way rather than not at all.
        Err(_) => {
            file_access::confine(job.roots.as_ref(), || run_now(app, job.params));
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn finish(app: &mut SoundApp) {
    let Some(r) = &app.imports.running else { return };
    let done = match r.rx.try_recv() {
        Ok(done) => done,
        Err(std::sync::mpsc::TryRecvError::Empty) => return,
        Err(std::sync::mpsc::TryRecvError::Disconnected) => Err(format!("{}: the import stopped", r.name)),
    };
    let Some(Running { job, name, rate, cancelled: false, .. }) = app.imports.running.take() else { return };
    // Aimed at a place in a session that is no longer open: not placed in the one that is.
    if job.doc.is_some_and(|doc| doc != app.doc_epoch) {
        return;
    }
    // The session changed rate meanwhile (another session was opened): decode again for it.
    if rate != app.engine.session().sample_rate.hz() {
        app.imports.queue.push_front(job);
        return;
    }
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
            app.ui.status = e;
            false
        }
    }
}

/// A small, non-blocking note while files import: the rest of the app stays usable.
pub fn show(app: &SoundApp, ctx: &egui::Context) {
    let Some((name, waiting)) = app.imports.label() else { return };
    egui::Area::new(egui::Id::unique("audio_import_progress")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, -40.0)).interactable(false).show(
        ctx,
        |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add(egui::Spinner::new());
                    let more = if waiting > 0 { format!(" ({waiting} more)") } else { String::new() };
                    ui.label(crate::localized_format!("Importing {name}{more}", name = name, more = more));
                });
            });
        },
    );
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
        app.imports.running =
            Some(Running { job: Queued::new(json!({"path":"old.wav","link":true})), name: "old.wav".into(), rate: 48_000, rx, cancelled: false });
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
