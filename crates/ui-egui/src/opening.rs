//! Opening a session from the window reads it on a worker thread, so a big one doesn't freeze the
//! app: a progress window with Cancel shows how far it got. When it is read it is handed to the
//! engine (`Engine::offer_session`) and `session.open` (or `session.revert`) runs as before, now
//! only putting it in place. A session read within [`QUICK`] opens at once, with no window.
//! `session.open` from the CLI, MCP and the control channel still answers once it is open.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold};
use serde_json::{Value, json};
use soundcraft_engine::file_access::{self, AutomationRoots};
use soundcraft_engine::io::{LoadedSession, OpenProgress, OpenRequest};
use soundcraft_model::Session;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

/// How long opening waits for the worker before it shows the progress window.
const QUICK: Duration = Duration::from_millis(150);
/// How often the progress window is redrawn.
const REDRAW: Duration = Duration::from_millis(50);

type Worker = Receiver<Result<LoadedSession, String>>;

/// The session being read, and what waits for it.
#[derive(Default)]
pub struct Opening {
    job: Option<Job>,
    /// Cancelled reads still in the middle of a file: the next one waits for them, so two big
    /// sessions are never read at once.
    stopping: Vec<Worker>,
    /// Files opened meanwhile (given on the command line or dropped), for after it, with the
    /// folders in force when each was asked for.
    after: Vec<(PathBuf, Option<Arc<AutomationRoots>>)>,
    /// The session the last read was opened as ([`soundcraft_engine::Engine::session_serial`]), for
    /// the files in `after` to follow it into. `None` while it is read or asked about.
    installed: Option<u64>,
    /// The session read last, while a question about the open one's changes holds it back.
    asked: Option<Asked>,
}

/// A read session that waits for the answer about the open one, so it isn't read twice.
struct Asked {
    id: String,
    path: PathBuf,
    /// An answer lets the command go on, but not outside the folders it was asked for with.
    roots: Option<Arc<AutomationRoots>>,
    loaded: Option<LoadedSession>,
    /// The file as it was before the read ([`stamp`]): Save, or another program, can have written to it since.
    stamp: Option<Stamp>,
}

type Stamp = (std::time::SystemTime, u64);

/// When `path` last changed, and its size. A path that may not be read is not looked up: looking
/// up a network path would contact that host.
fn stamp(path: &Path) -> Option<Stamp> {
    file_access::check_read(path).ok()?;
    let file = std::fs::metadata(path).ok()?;
    Some((file.modified().ok()?, file.len()))
}

struct Job {
    /// `session.open` or `session.revert`, and its parameters.
    id: String,
    params: Value,
    path: PathBuf,
    /// The file as it was when the read was asked for ([`stamp`]).
    stamp: Option<Stamp>,
    roots: Option<Arc<AutomationRoots>>,
    /// The open session as it was when the read was asked for: its changes are saved, or may go.
    leaving: Arc<Session>,
    progress: Arc<OpenProgress>,
    /// `None` until a cancelled read lets this one start.
    worker: Option<Worker>,
    /// Plugins whose unread change the answer about the open session let go: they are not asked about again.
    let_go: Vec<(soundcraft_model::TrackId, usize)>,
}

impl Opening {
    pub fn busy(&self) -> bool {
        self.job.is_some()
    }

    /// Whether a session is being read, or was and waits for an answer: files opened now are for that one.
    pub(crate) fn pending(&self) -> bool {
        self.busy() || self.asked.is_some()
    }

    /// What `ui.inspect` reports: null, or how far the session being opened got.
    pub(crate) fn inspect(&self) -> Value {
        if let Some(asked) = &self.asked {
            return json!({"path": asked.path, "phase": "save_question", "files_done": null, "files": null, "progress": 1.0});
        }
        let Some(job) = &self.job else { return Value::Null };
        let sources = job.progress.sources();
        json!({
            "path": job.path,
            "phase": if sources.is_some() { "audio" } else { "session" },
            "files_done": sources.map(|s| s.0),
            "files": sources.map(|s| s.1),
            "progress": job.progress.fraction(),
        })
    }

    /// Keeps `path` for when the session being read is open. False when none is.
    pub(crate) fn hold(&mut self, path: &Path) -> bool {
        if self.pending() {
            self.after.push((path.to_path_buf(), file_access::current()));
        }
        self.pending()
    }
}

/// Runs `id`, reading the session on a worker when it opens one. Null when it is still being read:
/// [`step`] finishes it. Any other command runs as [`crate::work::run`] does.
pub(crate) fn run(app: &mut SoundApp, id: &str, params: Value) -> Result<Value, String> {
    start_opening(app, id, params, Going::Unasked)
}

/// As [`run`], for what the question about the open session's changes carries on with when they may
/// go: only this and [`after_save`] take the session read before the question, and the folders it was
/// asked for with.
pub(crate) fn answer(app: &mut SoundApp, id: &str, params: Value) -> Result<Value, String> {
    start_opening(app, id, params, Going::WithoutSaving)
}

/// As [`answer`], when the changes were saved: one made since then is asked about.
pub(crate) fn after_save(app: &mut SoundApp, id: &str, params: Value) -> Result<Value, String> {
    start_opening(app, id, params, Going::Saved)
}

/// What the question about the open session's changes was answered with, if it was asked.
#[derive(Clone, Copy, PartialEq)]
enum Going {
    Unasked,
    Saved,
    WithoutSaving,
}

fn start_opening(app: &mut SoundApp, id: &str, params: Value, going: Going) -> Result<Value, String> {
    let path = match id {
        "session.open" => params.get("path").and_then(Value::as_str).map(PathBuf::from),
        "session.revert" => app.engine.path.clone().map(PathBuf::from),
        _ => None,
    };
    // The browser has no threads. Without a path, or while recording, the command says why not.
    let Some(path) = path.filter(|_| !cfg!(target_arch = "wasm32") && !app.engine.transport.recording) else {
        return crate::work::run(app, id, params);
    };
    if crate::bounce::refuses_session_switch(app) {
        return Err(app.ui.status.clone());
    }
    let asked = app.opening.asked.take().filter(|a| going != Going::Unasked && a.id == id && a.path == path);
    let answered = asked.is_some();
    // Files still waiting were for an open this one takes the place of.
    if !answered {
        app.opening.after.clear();
    }
    // An agent's click on the question lends it no folders but the agent's own: it reads afresh.
    let (roots, held) = match asked.filter(|_| file_access::current().is_none()) {
        Some(a) => (a.roots, a.loaded.zip(a.stamp)),
        None => (file_access::current(), None),
    };
    let now = file_access::confine(roots.as_ref(), || stamp(&path));
    let worker = held.filter(|(_, was)| Some(*was) == now).map(|(loaded, _)| already_read(loaded));
    app.opening.installed = None;
    if going == Going::WithoutSaving {
        // What a plugin's window still reports goes with the other changes, so it isn't a new one once the read ends.
        app.capture_plugin_states();
    }
    let leaving = app.engine.session_arc();
    // A record pass still waiting to be armed belongs to the session that is being left: it never
    // starts while the new one is read.
    app.cancel_arming();
    let let_go = if going == Going::WithoutSaving { app.unstored_plugins.clone() } else { Vec::new() };
    app.opening.job = Some(Job { id: id.to_owned(), params, path, stamp: now, roots, leaving, progress: Arc::default(), worker, let_go });
    if let Some(done) = advance(app, QUICK) {
        if done.is_err() {
            app.opening.after.clear();
        }
        return done;
    }
    if let Some(job) = &app.opening.job {
        // Heard, not shown: the status line may hold a notice, and the progress window says it.
        app.ui.announcement = crate::localized_format!("Opening {name}", name = file_name(&job.path));
        app.ui.announcements += 1;
    }
    Ok(Value::Null)
}

/// A worker that is done.
fn already_read(loaded: LoadedSession) -> Worker {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = tx.send(Ok(loaded));
    rx
}

/// Whether a dialog waits for an answer about the open session. A window that floats over it asks nothing.
pub(crate) fn asking(app: &SoundApp) -> bool {
    app.dialogs.open.as_ref().is_some_and(|d| !d.floats())
}

/// Starts a waiting read and opens a finished one. Called every frame from `logic`.
pub fn step(app: &mut SoundApp) {
    // The new session waits for the answer: a question (to save before quitting, say) is about the
    // one that is open, and would be answered for the other.
    if asking(app) {
        return;
    }
    // What went wrong is on the status line. The files that waited were for the session that didn't
    // open, not for the one that stays.
    if matches!(advance(app, Duration::ZERO), Some(Err(_))) {
        app.opening.after.clear();
    }
    // A session with changes made meanwhile asks about them, and where to save them, first: the
    // files wait for the answer.
    if app.opening.busy() || asking(app) {
        return;
    }
    // (an answer that lets the session in has taken it by now)
    app.opening.asked = None;
    let installed = app.opening.installed.take();
    if app.opening.after.is_empty() {
        return;
    }
    let after = std::mem::take(&mut app.opening.after);
    // The question was cancelled, so the new session didn't open: they were for that one too.
    let Some(installed) = installed else {
        app.ui.say(cancelled().into());
        return;
    };
    // Another session has replaced it already: they are not for that one.
    if installed != app.engine.session_serial() {
        return;
    }
    for (path, roots) in after {
        let open = app.engine.session_serial();
        let queued = app.imports.waiting();
        file_access::confine(roots.as_ref(), || crate::dialogs::open_path(app, &path));
        // An import that has to wait its turn stays with this session.
        app.imports.aim_from(queued, app.doc_epoch);
        // The rest were for a session that didn't open. (One that waits for a crash notice hasn't failed: they wait
        // behind it.)
        let session = path.extension().is_some_and(|e| e.eq_ignore_ascii_case("scraft"));
        if session && !crate::dialogs::plugin_crash::asking(app) && !app.opening.pending() && !asking(app) && app.engine.session_serial() == open {
            return;
        }
    }
}

/// Moves the read along, waiting up to `wait` for it to end. Returns what the command did once it
/// has run, or why it couldn't.
fn advance(app: &mut SoundApp, wait: Duration) -> Option<Result<Value, String>> {
    app.opening.stopping.retain(|rx| matches!(rx.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)));
    let blocked = !app.opening.stopping.is_empty();
    let job = app.opening.job.as_mut()?;
    if job.worker.is_none() {
        if blocked {
            return None;
        }
        job.worker = spawn(&app.engine, job);
    }
    let read = match &job.worker {
        Some(rx) => match rx.recv_timeout(wait) {
            Ok(read) => Some(read),
            Err(RecvTimeoutError::Timeout) => return None,
            Err(RecvTimeoutError::Disconnected) => Some(Err("reading the session stopped".to_owned())),
        },
        // No thread to spare: open it on this one rather than not at all.
        None => None,
    };
    let Job { id, params, path, stamp, roots, leaving, let_go, .. } = app.opening.job.take()?;
    let name = file_name(&path);
    let mut loaded = None;
    match read {
        Some(Ok(read)) => loaded = Some(read),
        Some(Err(e)) => {
            log::warn!("{}: {e}", path.display());
            app.ui.say(crate::localized_format!("Could not open {path}: {e}", path = name, e = crate::localization::error_text(&e)));
            return Some(Err(e));
        }
        None => {}
    }
    // A knob still held in a plugin's own window: the session takes what it changed so far.
    let mut unread = false;
    // Also one let go before the read ended whose state couldn't be read or stored then.
    if !app.editor_states.is_empty() || !app.unstored_plugins.is_empty() || !app.editor_instrument_params.is_empty() {
        app.capture_plugin_states();
        // Its change is in no document to compare, so it is asked about all the same. (The capture
        // keeps in `unstored_plugins` only the slots that still fail.)
        unread = app.unstored_plugins.iter().any(|slot| !let_go.contains(slot));
    }
    // Changes made since it was asked for (by a plugin's own window, an agent) are not lost.
    if (unread || app.engine.edited_since(&leaving)) && crate::dialogs::ask_to_save(app, &id, &params) {
        app.opening.asked = Some(Asked { id, path, roots, loaded, stamp });
        return Some(Ok(Value::Null));
    }
    if let Some(loaded) = loaded {
        app.engine.offer_session(loaded);
    }
    // What this module said about opening one is over.
    if [wait_for_it(), cancelled()].contains(&app.ui.status.as_str()) {
        app.ui.status.clear();
    }
    let done = file_access::confine(roots.as_ref(), || app.run(&id, params));
    app.engine.drop_offered_session();
    if done.is_ok() {
        app.opening.installed = Some(app.engine.session_serial());
    }
    Some(done)
}

fn spawn(engine: &soundcraft_engine::Engine, job: &Job) -> Option<Worker> {
    let request = OpenRequest::new(engine, &job.path);
    let (roots, progress) = (job.roots.clone(), Arc::clone(&job.progress));
    let (tx, rx) = std::sync::mpsc::channel();
    let work = move || {
        let read = file_access::confine(roots.as_ref(), || request.read(&progress));
        let _ = tx.send(read.map_err(|e| e.to_string()));
    };
    // The main thread's usual stack: a session file can be deeply nested.
    std::thread::Builder::new().name("session-open".into()).stack_size(8 << 20).spawn(work).ok()?;
    Some(rx)
}

/// Stops opening the session, also one that is read and asked about: the open one stays. False
/// when none is being opened.
pub fn cancel(app: &mut SoundApp) -> bool {
    if let Some(job) = app.opening.job.take() {
        job.progress.cancel();
        app.opening.stopping.extend(job.worker);
    } else if let Some(asked) = app.opening.asked.take() {
        app.dialogs.drop_question(&asked.id);
    } else {
        return false;
    }
    // They were for the session that no longer opens.
    app.opening.after.clear();
    app.ui.say(cancelled().into());
    true
}

/// Shows how far the read got, with Cancel (or Esc). Out of the way while a dialog asks something.
/// `esc_taken` when another window was open in this pass: an Esc then closed that one.
pub fn show(app: &mut SoundApp, ctx: &egui::Context, esc_taken: bool) {
    let Some(job) = &app.opening.job else { return };
    ctx.request_repaint_after(REDRAW);
    if asking(app) {
        return;
    }
    let mut stop = !esc_taken && crate::framework::escape_pressed(ctx);
    egui::Modal::new(egui::Id::unique("open_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        let title = ui.caption(egui::RichText::new(crate::localized_format!("Opening {name}", name = file_name(&job.path))).font(bold(13.0)));
        ui.progress(job.progress.fraction()).labelled_by(title.id);
        ui.horizontal(|ui| {
            stop |= ui.action(crate::localization::text("Cancel")).clicked();
            let phase = match job.progress.sources() {
                Some((done, all)) => crate::localized_format!("{done} of {all} audio files", done = done, all = all),
                None => crate::localization::text("Reading the session").to_owned(),
            };
            ui.caption(egui::RichText::new(phase).color(Tokens::current().text_dim));
        });
    });
    if stop {
        cancel(app);
    }
}

/// Why something that can't run while a session is being opened didn't.
pub(crate) fn wait_for_it() -> &'static str {
    crate::localization::text("Another session is being opened: wait for it or cancel it first")
}

fn cancelled() -> &'static str {
    crate::localization::text("Opening the session was cancelled")
}

fn file_name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use soundcraft_engine::Engine;
    use std::sync::mpsc::Sender;

    /// A folder with the demo session saved in it as `Song.scraft`, removed when the test ends.
    struct Saved(PathBuf);

    impl Saved {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("sc-ui-opening-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            soundcraft_engine::demo::demo_engine().execute("session.save", &json!({"path": dir.join("Song.scraft")})).unwrap();
            Self(dir)
        }

        fn song(&self) -> PathBuf {
            self.0.join("Song.scraft")
        }

        fn read(&self) -> Result<LoadedSession, String> {
            OpenRequest::new(&Engine::default(), self.song()).read(&OpenProgress::default()).map_err(|e| e.to_string())
        }
    }

    impl Drop for Saved {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn app() -> SoundApp {
        SoundApp::new(Engine::default(), None, Services::default())
    }

    /// `app` in the middle of opening `song`, read by whoever holds the sender.
    fn start(app: &mut SoundApp, song: &Path) -> Sender<Result<LoadedSession, String>> {
        let (tx, rx) = std::sync::mpsc::channel();
        app.opening.job = Some(Job {
            id: "session.open".into(),
            // A session with changes was asked about first, and what the question carries on with discards them.
            params: if app.engine.is_dirty() { json!({"path": song, "replace": true}) } else { json!({"path": song}) },
            path: song.to_path_buf(),
            stamp: stamp(song),
            roots: None,
            leaving: app.engine.session_arc(),
            progress: Arc::default(),
            worker: Some(rx),
            let_go: Vec::new(),
        });
        tx
    }

    fn settle(app: &mut SoundApp) {
        let ctx = egui::Context::default();
        for _ in 0..2_000 {
            step(app);
            crate::import::step(app, &ctx);
            if !app.opening.busy() && app.opening.after.is_empty() && !app.imports.busy() {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the session never opened");
    }

    /// The menu bar of macOS stays in reach while the progress window is up.
    #[test]
    fn a_bounce_started_while_a_session_is_read_does_not_lose_that_session() {
        let saved = Saved::new("bounce");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let tx = start(&mut app, &saved.song());
        crate::menus::invoke_menu(&mut app, "file.bounce_mix", "File > Bounce Mix...");
        assert_eq!(app.dialogs.open_name(), Some("bounce"));
        // Bounce in that dialog.
        app.dialogs.open = None;
        crate::bounce::start(&mut app, &json!({"path": saved.0.join("mix.wav")}));
        tx.send(saved.read()).unwrap();
        let ctx = egui::Context::default();
        for _ in 0..100_000 {
            crate::bounce::step(&mut app, &ctx);
            step(&mut app);
            if app.bounce.is_none() && !app.opening.busy() {
                break;
            }
        }
        assert_eq!(app.engine.path.as_deref(), saved.song().to_str(), "{}", app.ui.status);
    }

    /// Its stems render over many frames, and a session can't take over while they do.
    #[test]
    fn a_stems_bounce_asked_for_while_a_session_is_read_does_not_lose_that_session() {
        let saved = Saved::new("stems");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let tx = start(&mut app, &saved.song());
        let (reply, _answer) = std::sync::mpsc::channel();
        assert!(crate::bounce::start_stems(&mut app, &json!({"dir": saved.0.join("Stems")}), reply).is_err());
        tx.send(saved.read()).unwrap();
        settle(&mut app);
        assert_eq!(app.engine.path.as_deref(), saved.song().to_str(), "{}", app.ui.status);

        // Nor while it is read and waits for the answer about unsaved changes.
        let mut app = asked(&saved);
        let (reply, _answer) = std::sync::mpsc::channel();
        assert!(crate::bounce::start_stems(&mut app, &json!({"dir": saved.0.join("Stems")}), reply).is_err());
        app.dialogs.open = None;
        answer(&mut app, "session.open", json!({"path": saved.song(), "replace": true})).unwrap();
        settle(&mut app);
        assert_eq!(app.engine.path.as_deref(), saved.song().to_str(), "{}", app.ui.status);
    }

    #[test]
    fn a_session_opens_once_it_is_read_and_the_open_one_stays_until_then() {
        let saved = Saved::new("reads");
        let mut app = app();
        let tx = start(&mut app, &saved.song());
        step(&mut app);
        assert!(app.opening.busy());
        assert!(app.engine.session().tracks.is_empty());
        assert_eq!(app.opening.inspect()["phase"], "session");
        assert!(!crate::menus::item_state(&app, "Setup > Preferences...", Some("setup.preferences")).0);
        assert!(app.run("setup.preferences", json!({"value": true})).is_err());
        assert!(!app.ui.show_preferences);
        // An agent's edit would be lost with the session it goes to; its other commands run.
        app.remote_request = true;
        assert!(app.run("track.new", json!({})).unwrap_err().contains("being opened"));
        for no_undo_step in ["track.folder_toggle", "setup.current_feet_frames", "options.link_track_edit", "video.online"] {
            assert!(app.run(no_undo_step, json!({"feet_frames": "12+08"})).unwrap_err().contains("being opened"), "{no_undo_step}");
        }
        app.run("transport.stop", json!({})).unwrap();
        // Nor does one start in the background, to end up in the new session or be lost.
        assert!(crate::work::run(&mut app, "audiosuite.process", json!({"process": "reverse"})).is_err() && !app.work.busy());
        // The new session would cut a take short, and a save could replace the file being read.
        assert!(app.run("transport.record", json!({})).is_err());
        assert!(app.run("session.save", json!({"path": saved.song(), "replace": true})).is_err());
        app.remote_request = false;
        assert!(app.run("session.new", json!({})).is_err(), "another session replaced the one being opened");
        let recover = app.run("session.recovery.open", json!({"dir": "/nowhere"})).unwrap_err();
        assert!(recover.contains("being opened"), "recovered work took its place: {recover}");
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert!(!app.opening.busy());
        assert!(app.engine.session().track_by_name("Kick").is_some());
        assert_eq!(app.engine.path.as_deref(), saved.song().to_str());
        assert_eq!(app.ui.status, "Opened Song");
        assert!(app.opening.inspect().is_null());
    }

    /// Record is refused while a session is read: so are the Record button, and Play in Record Ready.
    #[test]
    fn no_pass_starts_from_record_ready_while_a_session_is_read() {
        let saved = Saved::new("record-ready");
        let mut app = app();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app.run("track.new", json!({"name": "Mine", "kind": "instrument"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        let send = |app: &mut SoundApp, id: &str| {
            app.run(id, json!({})).unwrap();
            app.handle_transport(0.0);
        };
        send(&mut app, "transport.record_ready");
        assert!(app.record_ready(), "{}", app.ui.status);
        let tx = start(&mut app, &saved.song());
        step(&mut app);
        assert!(app.opening.busy());
        send(&mut app, "transport.play");
        assert!(app.record_ready() && !app.is_playing() && !app.engine.transport.recording);
        assert_eq!(app.ui.status, wait_for_it());
        send(&mut app, "transport.record_ready");
        assert!(!app.record_ready(), "Record again still leaves Record Ready");
        send(&mut app, "transport.record_ready");
        assert!(!app.record_ready(), "not armed for a pass that can't start");
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert_eq!(app.ui.status, "Opened Song");
    }

    /// Nor does the Record button punch in while playing: `transport.record` is refused then too.
    #[test]
    fn the_record_button_does_not_punch_in_while_a_session_is_read() {
        let saved = Saved::new("record-button-playing");
        let mut app = app();
        app.midi_inputs = Some(soundcraft_playback::midi::MidiInputs::with_port_names(Vec::new(), vec!["Keys".into()]));
        app.run("track.new", json!({"name": "Mine", "kind": "instrument"})).unwrap();
        app.run("mix.record_arm", json!({"value": true})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(app.is_playing(), "{}", app.ui.status);
        let tx = start(&mut app, &saved.song());
        step(&mut app);
        assert!(app.opening.busy());
        app.run("transport.record_ready", json!({})).unwrap();
        app.handle_transport(0.0);
        assert!(!app.engine.transport.recording && app.is_playing(), "{}", app.ui.status);
        assert_eq!(app.ui.status, wait_for_it());
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert_eq!(app.ui.status, "Opened Song");
    }

    #[test]
    fn a_session_that_cannot_be_read_says_so_and_changes_nothing() {
        let saved = Saved::new("broken");
        std::fs::write(saved.song(), b"{").unwrap();
        let mut app = app();
        app.run("track.new", json!({"name": "Mine"})).unwrap();
        let _ = run(&mut app, "session.open", json!({"path": saved.song()}));
        settle(&mut app);
        assert!(app.engine.session().track_by_name("Mine").is_some());
        assert!(app.ui.status.starts_with("Could not open Song.scraft"), "{}", app.ui.status);
        app.ui.status.clear();
        // A worker that panics is a failure too, not a wait without end.
        drop(start(&mut app, &saved.song()));
        step(&mut app);
        assert!(!app.opening.busy());
        assert!(app.ui.status.starts_with("Could not open Song.scraft"), "{}", app.ui.status);
    }

    #[test]
    fn changes_made_while_a_session_is_read_are_asked_about() {
        let saved = Saved::new("changed");
        let mut app = app();
        let tx = start(&mut app, &saved.song());
        app.run("track.new", json!({"name": "Mine"})).unwrap();
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
        assert!(app.engine.session().track_by_name("Mine").is_some());
        // Don't Save opens what was read, without reading it again: its audio is gone from the disk by now.
        std::fs::remove_dir_all(saved.0.join("Audio Files")).unwrap();
        app.dialogs.open = None;
        let opened = answer(&mut app, "session.open", json!({"path": saved.song(), "replace": true})).unwrap();
        assert_eq!(opened["missing"], json!([]));
        assert!(app.engine.session().track_by_name("Kick").is_some());
    }

    /// Between the read and the answer the file can change (Save As over it), and the answer is the person's, not
    /// the agent's that asked for the session.
    #[test]
    fn an_answer_reads_a_changed_file_again_and_stays_in_the_folders_it_was_asked_for_with() {
        let saved = Saved::new("answer");
        let question = |roots| {
            let mut app = app();
            let tx = start(&mut app, &saved.song());
            app.opening.job.as_mut().unwrap().roots = roots;
            app.run("track.new", json!({"name": "Mine"})).unwrap();
            tx.send(saved.read()).unwrap();
            step(&mut app);
            app
        };
        let elsewhere = saved.0.join("agent");
        std::fs::create_dir_all(&elsewhere).unwrap();
        let mut app = question(AutomationRoots::new(&[elsewhere.as_path()], &[elsewhere.as_path()]).unwrap());
        app.dialogs.open = None;
        let _ = answer(&mut app, "session.open", json!({"path": saved.song(), "replace": true}));
        settle(&mut app);
        assert!(app.engine.session().track_by_name("Mine").is_some(), "an answer let an agent out of its folders");

        let mut app = question(None);
        app.run("session.save", json!({"path": saved.song(), "replace": true})).unwrap();
        app.dialogs.open = None;
        answer(&mut app, "session.open", json!({"path": saved.song(), "replace": true})).unwrap();
        settle(&mut app);
        assert!(app.engine.session().track_by_name("Mine").is_some(), "the file from before the save was opened");

        // Another program wrote the file while it was being read.
        let mut app = self::app();
        let tx = start(&mut app, &saved.song());
        app.run("track.new", json!({"name": "Edit"})).unwrap();
        tx.send(saved.read()).unwrap();
        let text = std::fs::read_to_string(saved.song()).unwrap();
        std::fs::write(saved.song(), text.replace("\"Mine\"", "\"Theirs\"")).unwrap();
        step(&mut app);
        app.dialogs.open = None;
        answer(&mut app, "session.open", json!({"path": saved.song(), "replace": true})).unwrap();
        settle(&mut app);
        assert!(app.engine.session().track_by_name("Theirs").is_some(), "the file from before the other program's save was opened");
    }

    /// `app` with a change made while `saved` was read, so it asks about it before opening.
    fn asked(saved: &Saved) -> SoundApp {
        let mut app = app();
        let tx = start(&mut app, &saved.song());
        app.run("track.new", json!({"name": "Mine"})).unwrap();
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
        app
    }

    /// The switch is still to come while the question is up, so agents wait, and can call it off.
    #[test]
    fn an_agent_cannot_edit_while_the_question_about_the_open_session_is_up() {
        let saved = Saved::new("asked-agent");
        let mut app = asked(&saved);
        assert_eq!(app.opening.inspect()["phase"], "save_question");
        app.remote_request = true;
        for edit in ["track.new", "edit.undo", "session.new", "transport.record", "transport.record_ready"] {
            assert!(app.run(edit, json!({})).unwrap_err().contains("being opened"), "{edit}");
        }
        // Play in Record Ready starts a take as Record does.
        app.engine.transport.record_ready = true;
        for play in ["transport.play", "transport.toggle"] {
            assert!(app.run(play, json!({})).unwrap_err().contains("being opened"), "{play}");
        }
        app.engine.transport.record_ready = false;
        app.remote_request = false;
        // Nor by the input it queued, which runs in a later pass.
        app.synthetic_batch = Some(Vec::new());
        assert!(app.run("track.new", json!({})).unwrap_err().contains("being opened"));
        app.synthetic_batch = None;
        app.remote_request = true;
        assert_eq!(app.run("session.open.cancel", json!({})).unwrap()["cancelled"], true);
        assert!(app.dialogs.open.is_none() && app.opening.inspect().is_null());
        app.run("track.new", json!({})).unwrap();
    }

    /// The OK an agent presses in a position form meanwhile is refused with the reason, not with what the status line said
    /// before, and closing the form takes only the reason away.
    #[test]
    fn a_position_form_an_agent_answers_meanwhile_says_why_it_is_refused() {
        use egui_kittest::kittest::Queryable;
        let saved = Saved::new("position-form");
        let mut app = app();
        crate::menus::invoke_menu(&mut app, "setup.video_sync_offset", "Setup > Video Sync Offset...");
        let mut h = harness(app);
        h.run_steps(4);
        assert_eq!(h.state().dialogs.open_name(), Some("video_sync_offset"));
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
        h.event(egui::Event::Text("3".into()));
        h.run_steps(2);
        let _reading = start(h.state_mut(), &saved.song());
        h.state_mut().ui.status = "Saved Song".into();
        h.state_mut().remote_request = true;
        h.get_by_role_and_label(egui::accesskit::Role::Button, "OK").click_accesskit();
        h.run_steps(4);
        let app = h.state_mut();
        app.remote_request = false;
        assert_eq!(app.dialogs.open_name(), Some("video_sync_offset"), "the form stays");
        assert!(app.ui.status.contains("being opened"), "{}", app.ui.status);
        assert_eq!(app.ui.announcement, app.ui.status);
        app.dialogs.open = None;
        h.run_steps(2);
        assert_eq!(h.state().ui.status, "", "the reason went with the form");
    }

    /// A record pass waiting for its input to be armed when a session is opened in the background
    /// is given up: it never starts while the new session is read (the new one would then drop it).
    #[test]
    fn opening_a_session_gives_up_a_pass_waiting_to_be_armed() {
        let saved = Saved::new("waiting-pass");
        let mut app = SoundApp::new(Engine::default(), None, crate::Services::default());
        app.record_arming = Some(crate::WaitingPass { takes: Vec::new(), asked: None, from_stop: true, inputs: app.armed_audio_inputs() });
        let _ = run(&mut app, "session.open", json!({"path": saved.song()}));
        assert!(app.record_arming.is_none(), "the waiting pass is given up");
        app.handle_transport(0.0);
        assert!(!app.engine.transport.recording);
    }

    /// A new request, not the answer to the question, reads the session for itself.
    #[test]
    fn only_the_answer_takes_the_session_read_before_the_question() {
        let saved = Saved::new("only-answer");
        let mut app = asked(&saved);
        std::fs::remove_dir_all(saved.0.join("Audio Files")).unwrap();
        app.dialogs.open = None;
        app.run("edit.undo", json!({})).unwrap();
        let opened = run(&mut app, "session.open", json!({"path": saved.song()})).unwrap();
        assert_ne!(opened["missing"], json!([]), "what was read for the question was used");
    }

    #[test]
    fn a_file_held_for_a_session_goes_into_no_other() {
        let saved = Saved::new("no-other");
        let wav = extra(&saved);
        // The question is cancelled, and another session opens before the next frame.
        let mut app = asked(&saved);
        crate::dialogs::open_path(&mut app, &wav);
        app.dialogs.open = None;
        app.run("session.new", json!({"replace": true})).unwrap();
        settle(&mut app);
        assert!(app.engine.session().sources.is_empty(), "it followed a cancelled open");
        // It did open, and is replaced while the file still waits to be imported.
        let mut app = self::app();
        let tx = start(&mut app, &saved.song());
        crate::dialogs::open_path(&mut app, &wav);
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert!(app.imports.busy());
        app.run("session.new", json!({})).unwrap();
        settle(&mut app);
        assert!(app.engine.session().sources.is_empty(), "it followed its session into the next");
    }

    /// Space and Quit work while a session is read; the editing shortcuts don't.
    #[test]
    fn playback_can_be_stopped_and_quit_asked_for_while_a_session_is_read() {
        let mut app = app();
        app.run("track.new", json!({"name": "Mine"})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        let _tx = start(&mut app, Path::new("Song.scraft"));
        let mut h = harness(app);
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
        h.key_press(egui::Key::Space);
        h.run_steps(2);
        assert!(!h.state().engine.transport.playing && h.state().opening.busy());
        assert!(h.state().engine.session().track_by_name("Mine").is_some());
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Q);
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open_name(), Some("save_changes"));
    }

    /// The keys the person gave stop playback and ask to quit while a session is read; the defaults no longer do.
    #[test]
    fn keys_the_person_gave_stop_playback_and_quit_while_a_session_is_read() {
        let mut app = app();
        app.run("ui.shortcut", json!({"command": "transport.toggle", "shortcut": "F9"})).unwrap();
        app.run("ui.shortcut", json!({"command": "view.zoom_in", "shortcut": "Space"})).unwrap();
        app.run("ui.shortcut", json!({"command": "app.quit", "shortcut": "Cmd+Alt+K"})).unwrap();
        app.run("transport.play", json!({})).unwrap();
        let _tx = start(&mut app, Path::new("Song.scraft"));
        let mut h = harness(app);
        h.run_steps(2);
        h.key_press(egui::Key::Space);
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Q);
        h.run_steps(2);
        assert!(h.state().engine.transport.playing, "space");
        assert!(h.state().dialogs.open_name().is_none() && !h.state().quit_requested, "quit {:?}", h.state().dialogs.open_name());
        h.key_press(egui::Key::F9);
        h.run_steps(2);
        assert!(!h.state().engine.transport.playing && h.state().opening.busy());
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::K);
        h.run_steps(2);
        assert!(h.state().dialogs.open_name() == Some("save_changes") || h.state().quit_requested);
    }

    /// Backing out of Save As is backing out of quitting: the session being read opens after all.
    #[test]
    fn quitting_can_be_given_up_in_save_as() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let saved = Saved::new("save-as");
        let mut app = app();
        app.run("track.new", json!({"name": "Mine"})).unwrap();
        let tx = start(&mut app, &saved.song());
        crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        let mut h = harness(app);
        h.run_steps(2);
        h.get_by_role_and_label(Role::Button, "Save").click();
        h.run_steps(2);
        assert_eq!(h.state().dialogs.open_name(), Some("path"));
        tx.send(saved.read()).unwrap();
        h.key_press(egui::Key::Escape);
        h.run_steps(4);
        assert!(!h.state().quit_requested);
        assert!(h.state().engine.session().track_by_name("Kick").is_some());
    }

    fn harness(app: SoundApp) -> egui_kittest::Harness<'static, SoundApp> {
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.close_path(&ctx);
                app.ui(ui);
            },
            app,
        )
    }

    #[test]
    fn a_session_whose_changes_may_go_is_not_asked_about_twice() {
        let saved = Saved::new("discard");
        let mut app = app();
        app.run("track.new", json!({"name": "Mine"})).unwrap();
        let tx = start(&mut app, &saved.song());
        // Moves the document on, but is no change to save.
        app.run("edit.select", json!({"start": 0, "end": 48_000})).unwrap();
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert!(app.dialogs.open.is_none());
        assert!(app.engine.session().track_by_name("Kick").is_some());
    }

    #[test]
    fn cancelling_keeps_the_open_session_and_the_next_read_waits_for_the_stopped_one() {
        let saved = Saved::new("cancel");
        let mut app = app();
        let tx = start(&mut app, &saved.song());
        assert!(cancel(&mut app));
        assert!(!cancel(&mut app));
        assert!(run(&mut app, "session.open", json!({"path": saved.song()})).unwrap().is_null());
        assert!(app.opening.job.as_ref().unwrap().worker.is_none(), "two sessions were read at once");
        tx.send(saved.read()).unwrap();
        step(&mut app);
        settle(&mut app);
        assert!(app.engine.session().track_by_name("Kick").is_some());
    }

    /// A key bound to Revert to Saved reads the session on a worker, so a big one doesn't freeze the window.
    /// A stopped read still holds the thread, so the revert can't have been done at once.
    #[test]
    fn revert_to_saved_by_a_key_is_read_by_a_worker() {
        let saved = Saved::new("revert-key");
        let mut app = app();
        app.run("session.open", json!({"path": saved.song()})).unwrap();
        assert!(!app.engine.is_dirty());
        app.run("ui.shortcut", json!({"command": "session.revert", "shortcut": "Cmd+Alt+K"})).unwrap();
        let tx = start(&mut app, &saved.song());
        assert!(cancel(&mut app));
        let mut h = harness(app);
        h.run_steps(2);
        h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::K);
        h.run_steps(2);
        assert!(h.state().opening.busy(), "the session was read on the window's thread");
        assert!(h.state().opening.job.as_ref().unwrap().worker.is_none(), "the read did not wait for the stopped one");
        drop(tx);
        settle(h.state_mut());
        assert!(h.state().engine.session().track_by_name("Kick").is_some());
    }

    /// *Revert Session to Saved* asks in the window, and its Revert button goes ahead. A script that
    /// doesn't say `replace: true` is refused.
    #[test]
    fn the_revert_question_goes_back_to_the_saved_session() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let saved = Saved::new("revert-asks");
        let mut app = app();
        app.run("session.open", json!({"path": saved.song()})).unwrap();
        app.run("track.new", json!({"name": "Late"})).unwrap();
        app.run("session.revert", json!({})).unwrap_err();
        let mut h = harness(app);
        for answer in ["Cancel", "Revert"] {
            crate::menus::invoke_menu(h.state_mut(), "session.revert", "File > Revert Session to Saved...");
            h.run_steps(3);
            assert!(h.state().engine.session().track_by_name("Late").is_some(), "{answer}: it asks first");
            h.get_by_role_and_label(Role::Button, answer).click();
            h.run_steps(3);
            settle(h.state_mut());
            assert_eq!(h.state().engine.session().track_by_name("Late").is_some(), answer == "Cancel", "{answer}: {}", h.state().ui.status);
        }
        assert!(!h.state().engine.is_dirty());
    }

    /// The question to save before quitting is about the open session: the one being read waits for
    /// the answer, Save saves the open one, and only Cancel lets the other in.
    #[test]
    fn quitting_while_a_session_is_read_asks_about_the_open_one() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::Queryable;
        let saved = Saved::new("quit");
        let mine = saved.0.join("Mine.scraft");
        let on_disk = || Session::from_json(&std::fs::read_to_string(&mine).unwrap()).unwrap().track_by_name("Late").is_some();
        for by_window in [false, true] {
            for answer in ["Save", "Don't Save", "Cancel", "Esc"] {
                let case = format!("closed by the window: {by_window}, {answer}");
                let mut app = app();
                app.run("session.save", json!({"path": mine, "replace": true})).unwrap();
                app.run("track.new", json!({"name": "Late"})).unwrap();
                let tx = start(&mut app, &saved.song());
                let mut h = harness(app);
                h.run_steps(2);
                if by_window {
                    h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
                } else {
                    crate::dialogs::run_or_ask(h.state_mut(), "app.quit", json!({})).unwrap();
                }
                h.run_steps(1);
                h.input_mut().viewports.entry(egui::ViewportId::ROOT).or_default().events.clear();
                tx.send(saved.read()).unwrap();
                h.run_steps(3);
                assert_eq!(h.state().dialogs.open_name(), Some("save_changes"), "{case}");
                assert!(h.state().engine.session().track_by_name("Late").is_some(), "{case}: the session went from under the question");
                if answer == "Esc" {
                    h.key_press(egui::Key::Escape);
                } else {
                    h.get_by_role_and_label(Role::Button, answer).click();
                }
                h.run_steps(4);
                let stays = ["Cancel", "Esc"].contains(&answer);
                let app = h.state();
                assert!(app.dialogs.open.is_none() && !app.opening.busy(), "{case}");
                assert_eq!(app.quit_requested, !stays, "{case}");
                assert_eq!(app.engine.session().track_by_name("Kick").is_some(), stays, "{case}: which session is open");
                assert_eq!(on_disk(), answer == "Save", "{case}: what was saved");
            }
        }
    }

    /// A short audio file beside the saved session.
    fn extra(saved: &Saved) -> PathBuf {
        let wav = saved.0.join("extra.wav");
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 4_800]] };
        std::fs::write(&wav, craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        wav
    }

    /// The files dropped meanwhile were for the session that didn't open after all.
    #[test]
    fn a_file_opened_meanwhile_stays_out_of_the_session_that_stays() {
        let saved = Saved::new("stays");
        let wav = extra(&saved);
        for asked in [false, true] {
            let mut app = app();
            let tx = start(&mut app, &saved.song());
            crate::dialogs::open_path(&mut app, &wav);
            if asked {
                app.run("track.new", json!({"name": "Mine"})).unwrap();
                tx.send(saved.read()).unwrap();
                step(&mut app);
                assert!(!app.opening.after.is_empty(), "it waits for the answer");
                // One dropped while the question is up waits too.
                crate::dialogs::open_path(&mut app, &wav);
                assert!(!app.imports.busy());
                // Cancel in the question.
                app.dialogs.open = None;
            } else {
                tx.send(Err("broken".into())).unwrap();
            }
            settle(&mut app);
            assert!(app.engine.session().sources.is_empty(), "asked {asked}: the file went into the open session");
        }
    }

    /// A file that came after a session that doesn't open was for that one.
    #[test]
    fn a_file_after_a_broken_session_stays_out_of_the_open_one() {
        let saved = Saved::new("after-broken");
        let (wav, broken) = (extra(&saved), saved.0.join("Broken.scraft"));
        std::fs::write(&broken, b"{").unwrap();
        let mut app = app();
        let tx = start(&mut app, &saved.song());
        crate::dialogs::open_path(&mut app, &broken);
        crate::dialogs::open_path(&mut app, &wav);
        tx.send(saved.read()).unwrap();
        settle(&mut app);
        let s = app.engine.session();
        assert!(s.track_by_name("Kick").is_some() && !s.sources.iter().any(|x| x.name.contains("extra")));
        assert!(app.ui.status.starts_with("Could not open Broken.scraft"), "{}", app.ui.status);
    }

    #[test]
    fn a_plugin_knob_still_held_when_a_session_is_read_is_asked_about() {
        let saved = Saved::new("held");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let track = app.engine.session().track_by_name("Keys").unwrap().id;
        app.run("mix.instrument_param", json!({"track": track.0, "param": "cutoff", "value": 1000})).unwrap();
        let tx = start(&mut app, &saved.song());
        app.editor_instrument_params.push(crate::QueuedInstrumentParam {
            track,
            param: "cutoff".into(),
            value: 1234.0,
            session_at_queue: Some(1000.0),
            generation: app.engine.state_generation(track, soundcraft_mix::INSTRUMENT_SLOT),
        });
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
    }

    #[test]
    fn a_plugin_edit_let_go_before_the_read_ended_without_its_state_is_asked_about() {
        let saved = Saved::new("let-go");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let track = app.engine.session().track_by_name("Keys").unwrap().id;
        let tx = start(&mut app, &saved.song());
        // The gesture ends and the plugin gives no state, so the session never holds the edit.
        app.editor_states.push((track, soundcraft_mix::INSTRUMENT_SLOT));
        app.editor_poll_fixture = Some(Box::new(|pending| crate::editor_changes(pending, Vec::new(), Vec::new(), |_| false, |_| Vec::new())));
        app.editor_poll_due = true;
        app.apply_editor_edits();
        assert!(app.editor_states.is_empty() && !app.engine.is_dirty());
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
    }

    /// The plugin on a frozen track is read when its window closes, in case something changed there. One that gives no
    /// settings is asked about only when it said that something did.
    #[test]
    fn a_look_at_a_frozen_plugin_that_gives_no_settings_is_not_asked_about() {
        struct Window {
            open: bool,
            changed: bool,
        }
        impl soundcraft_dsp::PluginEditor for Window {
            fn open(&mut self) -> Result<(), String> {
                self.open = true;
                Ok(())
            }
            fn close(&mut self) {
                self.open = false;
            }
            fn is_open(&self) -> bool {
                self.open
            }
            fn idle(&mut self) -> Vec<(String, f32)> {
                Vec::new()
            }
            fn state_changed(&mut self) -> bool {
                self.open && std::mem::take(&mut self.changed)
            }
        }
        let saved = Saved::new("looked-at");
        for changed in [false, true] {
            let mut e = soundcraft_engine::demo::demo_engine();
            e.execute("track.freeze", &json!({"tracks": ["Kick"], "value": true})).unwrap();
            e.execute("session.save", &json!({"path": saved.0.join("Mine.scraft"), "replace": true})).unwrap();
            let kick = e.session().track_by_name("Kick").unwrap().id;
            let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
            player.set_state_reader(kick, 0, Box::new(|| None));
            player.set_editor(kick, 0, Box::new(Window { open: false, changed }));
            let mut app = SoundApp::new(e, Some(player), Services::default());
            let poll = |app: &mut SoundApp| {
                app.editor_poll_due = true;
                app.apply_editor_edits();
            };
            app.player().unwrap().open_editor(kick, 0).unwrap();
            poll(&mut app);
            app.player().unwrap().close_editor(kick, 0);
            (0..8).for_each(|_| poll(&mut app));
            assert!(!app.engine.is_dirty() && app.engine.session().track(kick).unwrap().frozen);
            let tx = start(&mut app, &saved.song());
            tx.send(saved.read()).unwrap();
            step(&mut app);
            assert_eq!(app.dialogs.open_name(), changed.then_some("save_changes"));
        }
    }

    /// Leaving a session whose plugin change can't be read is asked about once, not again when the new one is read.
    #[test]
    fn a_change_that_can_not_be_read_is_asked_about_once() {
        let saved = Saved::new("asked-once");
        let (mut app, _) = crate::tests::app_with_an_unread_change();
        let path = saved.song().to_string_lossy().into_owned();
        crate::dialogs::run_or_ask(&mut app, "session.open", json!({"path": path})).unwrap();
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
        // Don't Save.
        app.dialogs.open = None;
        answer(&mut app, "session.open", json!({"path": path, "replace": true})).unwrap();
        settle(&mut app);
        assert_eq!(app.dialogs.open_name(), None, "asked twice");
        assert_eq!(app.engine.path.as_deref().map(Path::new), Some(saved.song().as_path()));
        assert!(!crate::dialogs::ask_to_save(&mut app, "app.quit", &json!({})), "the change went with its session");
    }

    /// The same with other changes in the session, and the plugin's window still reporting its change at the answer.
    #[test]
    fn a_change_still_being_made_is_asked_about_once() {
        let saved = Saved::new("asked-once-held");
        let (mut app, _) = crate::tests::app_with_an_unread_change();
        app.run("track.new", json!({"count": 1, "format": "mono", "name": "New"})).unwrap();
        app.editor_states = std::mem::take(&mut app.unstored_plugins);
        let path = saved.song().to_string_lossy().into_owned();
        crate::dialogs::run_or_ask(&mut app, "session.open", json!({"path": path})).unwrap();
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
        // Don't Save.
        app.dialogs.open = None;
        answer(&mut app, "session.open", json!({"path": path, "replace": true})).unwrap();
        settle(&mut app);
        assert_eq!(app.dialogs.open_name(), None, "asked twice");
        assert_eq!(app.engine.path.as_deref().map(Path::new), Some(saved.song().as_path()));
    }

    /// The same when the plugin's settings can be read at the answer: they go with the rest.
    #[test]
    fn a_change_that_can_be_read_at_the_answer_is_asked_about_once() {
        let saved = Saved::new("asked-once-readable");
        let (mut app, readable) = crate::tests::app_with_an_unread_change();
        app.run("track.new", json!({"count": 1, "format": "mono", "name": "New"})).unwrap();
        app.editor_states = std::mem::take(&mut app.unstored_plugins);
        readable.store(true, std::sync::atomic::Ordering::Relaxed);
        let path = saved.song().to_string_lossy().into_owned();
        crate::dialogs::run_or_ask(&mut app, "session.open", json!({"path": path})).unwrap();
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
        // Don't Save.
        app.dialogs.open = None;
        answer(&mut app, "session.open", json!({"path": path, "replace": true})).unwrap();
        settle(&mut app);
        assert_eq!(app.dialogs.open_name(), None, "asked twice");
        assert_eq!(app.engine.path.as_deref().map(Path::new), Some(saved.song().as_path()));
    }

    /// Save kept what there was. A change the plugin's window reports after it, and that can't be read, is asked about.
    #[test]
    fn a_change_made_after_the_save_is_asked_about() {
        let saved = Saved::new("after-save");
        let (mut app, readable) = crate::tests::app_with_an_unread_change();
        let slots = app.unstored_plugins.clone();
        readable.store(true, std::sync::atomic::Ordering::Relaxed);
        app.run("session.save", json!({"path": saved.0.join("Mine.scraft"), "replace": true})).unwrap();
        assert!(app.unstored_plugins.is_empty() && !app.engine.is_dirty());
        readable.store(false, std::sync::atomic::Ordering::Relaxed);
        app.editor_states = slots;
        after_save(&mut app, "session.open", json!({"path": saved.song()})).unwrap();
        settle(&mut app);
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
    }

    /// The edit is in the session as the instrument's parameters: no question follows. With nothing holding it, one does.
    #[test]
    fn a_plugin_edit_the_session_holds_in_its_parameters_is_not_asked_about() {
        let saved = Saved::new("let-go-held");
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let track = app.engine.session().track_by_name("Keys").unwrap().id;
        let slot = soundcraft_mix::INSTRUMENT_SLOT;
        let ends_without_state = |app: &mut SoundApp| {
            app.editor_states.push((track, slot));
            app.editor_poll_fixture = Some(Box::new(|pending| crate::editor_changes(pending, Vec::new(), Vec::new(), |_| false, |_| Vec::new())));
            app.editor_poll_due = true;
            app.apply_editor_edits();
        };
        app.run("mix.instrument_param", json!({"track": track.0, "param": "cutoff", "value": 1000})).unwrap();
        app.run("session.save", json!({"path": saved.0.join("Mine.scraft"), "replace": true})).unwrap();
        app.editor_instrument_params.push(crate::QueuedInstrumentParam {
            track,
            param: "cutoff".into(),
            value: 1234.0,
            session_at_queue: Some(1000.0),
            generation: app.engine.state_generation(track, slot),
        });
        ends_without_state(&mut app);
        assert!(app.editor_instrument_params.is_empty() && app.unstored_plugins.is_empty(), "the parameters were stored instead");
        // With nothing else to hold the edit it stays remembered, also after a save that could not read it.
        app.run("session.save", json!({"path": saved.0.join("Mine.scraft"), "replace": true})).unwrap();
        ends_without_state(&mut app);
        assert_eq!(app.unstored_plugins, [(track, slot)]);
        app.run("session.save", json!({"path": saved.0.join("Mine.scraft"), "replace": true})).unwrap();
        assert_eq!(app.unstored_plugins, [(track, slot)]);
    }

    /// The plugin that isn't asked for its settings belongs to the session that goes: the one that opens says nothing of it.
    #[test]
    fn a_plugin_that_is_left_alone_is_not_named_in_the_session_that_opens() {
        let saved = Saved::new("left-alone");
        let e = soundcraft_engine::demo::demo_engine();
        let (track, slot) = (e.session().track_by_name("Keys").unwrap().id, soundcraft_mix::INSTRUMENT_SLOT);
        let player = soundcraft_playback::Player::with_generations(e.session_arc(), e.state_generations(), &Default::default());
        player.set_state_reader(track, slot, Box::new(|| Some(vec![1])));
        let root = saved.0.join("Autosave");
        std::fs::create_dir_all(&root).unwrap();
        // (empty for a plugin of SoundCraft's own, which stands in for an installed one here)
        let id = player.live_plugin(track, slot).unwrap_or_default();
        std::fs::write(root.join("plugins-that-never-answer.json"), json!([id]).to_string()).unwrap();
        let mut app = SoundApp::new(e, Some(player), Services::default());
        app.autosave_dir = Some(root);
        // Changed in its own window, and Don't Save was the answer.
        app.unstored_plugins.push((track, slot));
        let tx = start(&mut app, &saved.song());
        app.opening.job.as_mut().unwrap().let_go = vec![(track, slot)];
        tx.send(saved.read()).unwrap();
        step(&mut app);
        assert!(app.engine.session().track_by_name("Kick").is_some() && app.dialogs.open_name().is_none());
        assert!(app.unasked.is_empty() && !app.ui.status.contains("Keys"), "{}", app.ui.status);
    }

    #[test]
    fn a_file_opened_meanwhile_goes_into_the_new_session() {
        let saved = Saved::new("after");
        let wav = extra(&saved);
        let mut app = app();
        // It floats over the session and has nothing to do with opening one.
        app.dialogs.open = Some(crate::dialogs::Dialog::StripSilence { threshold: -40.0, min_ms: 100.0, pre_ms: 0.0, post_ms: 0.0 });
        let tx = start(&mut app, &saved.song());
        crate::dialogs::open_path(&mut app, &wav);
        tx.send(saved.read()).unwrap();
        settle(&mut app);
        let s = app.engine.session();
        assert!(s.track_by_name("Kick").is_some());
        assert!(s.sources.iter().any(|x| x.name.contains("extra")), "the file did not follow the session");
    }

    /// Revert to Saved reads the session away from the window, from the menu and by a key it was given.
    #[test]
    fn revert_is_read_away_from_the_window() {
        let saved = Saved::new("revert");
        for by_key in [false, true] {
            let mut app = app();
            app.run("session.open", json!({"path": saved.song()})).unwrap();
            app.ui.shortcuts.set("session.revert", Some("Cmd+Alt+F9")).unwrap();
            // A cancelled read that hasn't ended: the next one waits for it.
            let (_tx, rx) = std::sync::mpsc::channel();
            app.opening.stopping.push(rx);
            let mut h = harness(app);
            h.run_steps(2);
            if by_key {
                h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::F9);
            } else {
                crate::menus::invoke_menu(h.state_mut(), "session.revert", "File > Revert to Saved...");
            }
            h.run_steps(2);
            assert!(h.state().opening.busy(), "by a key: {by_key}");
        }
    }

    /// Puts up a notice about the last run: one that names a plugin, or the question after a crash during playback.
    fn crash_notice(app: &mut SoundApp, during_playback: bool) {
        use soundcraft_dsp::plugin_activity::{Action, Note};
        if during_playback {
            app.playback_crash = Some("Night Drive".to_owned());
        } else {
            app.plugin_crash_notices = vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::SetUp }];
        }
    }

    /// A session that opens drops the files that wait for a crash notice. One given while it is read belongs to it.
    #[test]
    fn a_file_opened_meanwhile_under_a_crash_notice_waits_for_the_new_session_first() {
        for during_playback in [false, true] {
            let saved = Saved::new("after-notice");
            let wav = extra(&saved);
            let mut app = app();
            crash_notice(&mut app, during_playback);
            let tx = start(&mut app, &saved.song());
            // A session among them waits for the notice too, and what was given after it stays behind it.
            crate::dialogs::open_path(&mut app, &saved.song());
            crate::dialogs::open_path(&mut app, &wav);
            tx.send(saved.read()).unwrap();
            settle(&mut app);
            assert!(app.engine.session().track_by_name("Kick").is_some());
            assert!(app.open_after_crash_notice.iter().map(|(path, _)| path).eq([&saved.song(), &wav]), "they open once the notice is closed");
        }
    }

    /// A session chosen after the files that wait for the notice comes first, also while it is still being read.
    #[test]
    fn a_session_being_opened_comes_before_the_files_that_wait_for_the_crash_notice() {
        let (launch, later) = (Saved::new("notice-launch"), Saved::new("notice-later"));
        for (opens, during_playback) in [(true, false), (false, false), (true, true), (false, true)] {
            let mut app = app();
            crash_notice(&mut app, during_playback);
            crate::dialogs::open_path(&mut app, &launch.song());
            let tx = start(&mut app, &later.song());
            let mut h = harness(app);
            h.run_steps(3);
            // The progress window is modal: Esc is what still reaches the notice.
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            assert!(!crate::dialogs::plugin_crash::asking(h.state()) && h.state().opening.busy());
            tx.send(if opens { later.read() } else { Err("gone".to_owned()) }).unwrap();
            h.run_steps(3);
            settle(h.state_mut());
            // The one chosen later opened, or the waiting one does after all.
            let want = if opens { later.song() } else { launch.song() };
            assert_eq!(h.state().engine.path.as_deref(), want.to_str(), "{}", h.state().ui.status);
            assert!(h.state().open_after_crash_notice.is_empty());
        }
    }

    /// A file that waited for the notice is opened as it was given, whoever closes the notice.
    #[test]
    fn a_file_waiting_for_the_crash_notice_is_opened_as_it_was_given() {
        use egui_kittest::kittest::Queryable;
        use soundcraft_dsp::plugin_activity::{Action, Note};
        let (saved, own) = (Saved::new("notice-roots"), Saved::new("notice-own"));
        let roots = AutomationRoots::new(&[own.0.as_path()], &[]).unwrap();
        let mut app = app();
        app.plugin_crash_notices = vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::SetUp }];
        file_access::confine(roots.as_ref(), || crate::dialogs::open_path(&mut app, &saved.song()));
        let mut h = harness(app);
        h.run_steps(3);
        h.get_by_label("OK").click();
        h.run_steps(3);
        assert!(h.state().plugin_crash_notices.is_empty());
        settle(h.state_mut());
        assert!(h.state().engine.path.is_none(), "{:?}", h.state().engine.path);
    }

    /// The Esc that closes the notice doesn't also call off opening the session that waited for it.
    #[test]
    fn escape_closes_the_crash_notice_and_not_the_session_being_opened() {
        use soundcraft_dsp::plugin_activity::{Action, Note};
        let mut app = app();
        app.plugin_crash_notices = vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::SetUp }];
        let _tx = start(&mut app, Path::new("Song.scraft"));
        let mut h = harness(app);
        h.run_steps(3);
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        assert!(h.state().plugin_crash_notices.is_empty() && h.state().opening.busy(), "{}", h.state().ui.status);
    }

    /// The question about the open session's changes is about the session picked: the launch file leaves it up.
    #[test]
    fn the_launch_file_waits_for_the_question_about_another_session() {
        use soundcraft_dsp::plugin_activity::{Action, Note};
        let (launch, picked) = (Saved::new("notice-asked-launch"), Saved::new("notice-asked-picked"));
        let mut app = app();
        app.run("track.new", json!({"name": "Vocal"})).unwrap();
        app.plugin_crash_notices = vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::SetUp }];
        crate::dialogs::open_path(&mut app, &launch.song());
        crate::dialogs::run_or_ask(&mut app, "session.open", json!({"path": picked.song()})).unwrap();
        assert!(asking(&app));
        let mut h = harness(app);
        h.run_steps(3);
        h.state_mut().plugin_crash_notices.clear();
        h.run_steps(3);
        assert_eq!(h.state().open_after_crash_notice.len(), 1, "it still waits");
        let asked = format!("{:?}", h.state().dialogs.open);
        let path = format!("{:?}", picked.song().to_string_lossy());
        assert!(asked.contains(&path), "{asked}");
    }

    /// Escape cancels the question on top of the notice, and the notice stays for the next one: the launch file doesn't
    /// take the question's place on the same key.
    #[test]
    fn escape_on_a_question_over_the_crash_notice_leaves_the_notice_up() {
        let (launch, picked) = (Saved::new("notice-esc-launch"), Saved::new("notice-esc-picked"));
        for during_playback in [false, true] {
            let mut app = app();
            app.run("track.new", json!({"name": "Vocal"})).unwrap();
            crash_notice(&mut app, during_playback);
            crate::dialogs::open_path(&mut app, &launch.song());
            crate::dialogs::run_or_ask(&mut app, "session.open", json!({"path": picked.song()})).unwrap();
            let mut h = harness(app);
            h.run_steps(3);
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            assert!(h.state().dialogs.open.is_none(), "{:?}", h.state().dialogs.open);
            assert!(crate::dialogs::plugin_crash::asking(h.state()), "the notice stays");
            assert_eq!(h.state().open_after_crash_notice.len(), 1);
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            assert!(!crate::dialogs::plugin_crash::asking(h.state()), "the next Escape closes the notice");
        }
    }

    /// The Escape that closes the notice doesn't answer the question the session that waited for it asks.
    #[test]
    fn escape_on_the_crash_notice_leaves_the_question_of_the_waiting_session_up() {
        for during_playback in [false, true] {
            let launch = Saved::new("notice-esc-asks");
            let mut app = app();
            app.run("track.new", json!({"name": "Vocal"})).unwrap();
            crash_notice(&mut app, during_playback);
            crate::dialogs::open_path(&mut app, &launch.song());
            let mut h = harness(app);
            h.run_steps(3);
            h.key_press(egui::Key::Escape);
            h.run_steps(3);
            assert!(!crate::dialogs::plugin_crash::asking(h.state()) && h.state().open_after_crash_notice.is_empty());
            assert_eq!(h.state().dialogs.open_name(), Some("save_changes"), "the launch file asks about the changes");
        }
    }
}
