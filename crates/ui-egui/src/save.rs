//! Save, Save As, Save Copy In and the export of the selected tracks as a session write long audio
//! on a worker thread first, so the app keeps drawing and stays usable while hours of audio are copied. When all of it is on disk the save
//! command runs as it always does (undo, the CLI, MCP and the control channel see the same
//! command), finds the audio written and only has the session file to write. So edits made
//! meanwhile are saved whole, nothing says "saved" before everything is on disk, and until that
//! last step the session last saved is untouched: a full disk, Cancel or a crash leaves it as it
//! was. Saves with little to write, and calls from the control channel, run at once.

use crate::SoundApp;
use serde_json::Value;
use soundcraft_engine::file_access;
use soundcraft_engine::io::SaveAhead;
use soundcraft_model::Session;
use std::sync::{Arc, Weak, mpsc};

/// Saves the selected tracks as a session of their own.
const EXPORT_TRACKS: &str = "file.export_selected_tracks_as_session";

/// The least audio, in bytes, worth a worker thread: less is written before the window misses a
/// beat, even on a slow disk.
const LONG: u64 = 32 << 20;

/// How long closing the app waits for a cancelled save to stop. Long audio stops within a block.
const STOP_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

type Roots = Option<Arc<file_access::AutomationRoots>>;

/// The save whose audio is being written, and the ones waiting for it.
pub struct Saves {
    running: Option<Running>,
    /// Cancelled saves whose workers are still stopping.
    stopping: Vec<Worker>,
    queue: std::collections::VecDeque<Job>,
    /// Why saves failed since the queue was last empty: said until it is empty again, so the next
    /// save's success doesn't hide it.
    failed: Vec<String>,
    /// Saves run at once: for a caller that takes the end of the call for the end of the save.
    at_once: bool,
    /// Saves with less audio than this to write run at once ([`LONG`]).
    pub at_least: u64,
}

impl Default for Saves {
    fn default() -> Self {
        Saves { running: None, stopping: Vec::new(), queue: std::collections::VecDeque::new(), failed: Vec::new(), at_once: false, at_least: LONG }
    }
}

type Worker = mpsc::Receiver<Result<(), String>>;

struct Job {
    id: String,
    params: Value,
    /// Whether its `tracks` are those that were selected when it was asked for.
    selected: bool,
    /// The folders in force when it was asked for: an agent's save stays inside the agent's
    /// folders when it runs later, outside the agent's input.
    roots: Roots,
    /// The session it was asked for ([`soundcraft_engine::Engine::session_serial`]).
    session: u64,
    /// The file a Save without a path was asked to write.
    file: Option<String>,
    /// What waits for the save (Quit, or opening another session).
    then: Option<Then>,
    /// Audio a worker has been through: what it couldn't copy is the command's to report.
    tried: Vec<Weak<soundcraft_model::SourceAudio>>,
}

struct Then {
    cmd: String,
    params: Value,
    roots: Roots,
    /// The session whose unsaved changes may go: the person said Don't Save. Not what is edited after that.
    confirmed: Option<Arc<Session>>,
}

impl Then {
    fn new((cmd, params): (String, Value)) -> Self {
        Then { cmd, params, roots: file_access::current(), confirmed: None }
    }
}

struct Running {
    job: Job,
    ahead: Arc<SaveAhead>,
    rx: Worker,
}

impl Job {
    fn new(app: &SoundApp, id: &str, params: &Value) -> Self {
        let mut params = params.clone();
        // The tracks selected now, whatever is selected once their audio is written.
        let selected = id == EXPORT_TRACKS && params.get("tracks").is_none() && params.get("track").is_none();
        if selected {
            params["tracks"] = app.engine.target_tracks().iter().map(|t| t.0).collect();
        }
        Job {
            id: id.into(),
            file: (id == "session.save" && params.get("path").is_none()).then(|| app.engine.path.clone()).flatten(),
            params,
            selected,
            roots: file_access::current(),
            session: app.engine.session_serial(),
            then: None,
            tried: Vec::new(),
        }
    }

    /// Leaves out the selected tracks deleted since: that is an edit like any other.
    fn drop_deleted(&mut self, app: &SoundApp) {
        if self.selected
            && let Some(tracks) = self.params["tracks"].as_array_mut()
        {
            let there = |id: u64| app.engine.session().tracks.iter().any(|t| t.id.0 == id);
            tracks.retain(|t| t.as_u64().is_some_and(there));
        }
    }

    /// Whether it saves the open session itself, not a copy of it.
    fn saves_session(&self) -> bool {
        !matches!(self.id.as_str(), "session.save_copy" | EXPORT_TRACKS)
    }
}

impl Drop for Saves {
    /// The app is closing: the copy stops and removes its part file instead of being cut off.
    fn drop(&mut self) {
        self.cancel();
        let deadline = std::time::Instant::now() + STOP_WAIT;
        for rx in self.stopping.drain(..) {
            let _ = rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()));
        }
    }
}

impl Saves {
    fn jobs(&self) -> impl Iterator<Item = &Job> {
        let running = self.running.as_ref().map(|r| &r.job);
        running.into_iter().chain(&self.queue)
    }

    fn last_mut(&mut self) -> Option<&mut Job> {
        let running = self.running.as_mut().map(|r| &mut r.job);
        self.queue.back_mut().or(running)
    }

    /// Whether a save is writing audio or waiting to.
    pub fn busy(&self) -> bool {
        self.jobs().next().is_some()
    }

    /// Stops the save and drops the ones waiting. The session last saved stays as it was.
    fn cancel(&mut self) {
        self.queue.clear();
        if let Some(r) = self.running.take() {
            r.ahead.cancel();
            self.stopping.push(r.rx);
        }
    }
}

/// Starts the save command `id` in the background when it has long audio to write, or when
/// another save is still at it. False when it is to run now instead, as it is for any other
/// command. The action waiting for a save dialog's answer then waits for this save.
pub(crate) fn start(app: &mut SoundApp, id: &str, params: &Value) -> bool {
    // (While a bounce is being published the command itself refuses, and says so.)
    if app.saves.at_once || crate::bounce::publishing(app) || !matches!(id, "session.save" | "session.save_as" | "session.save_copy" | EXPORT_TRACKS)
    {
        return false;
    }
    let mut job = Job::new(app, id, params);
    if job.selected && app.engine.target_tracks().is_empty() {
        // The command says so at once, also when a save is running.
        return false;
    }
    // A cancelled save still removing its part file goes first, or the new one would meet that file.
    if !app.saves.busy() && app.saves.stopping.is_empty() {
        match begin(app, job) {
            None => {
                if let (Some(then), Some(last)) = (app.dialogs.take_after_save(), app.saves.last_mut()) {
                    last.then = Some(Then::new(then));
                }
                return true;
            }
            Some(_) => return false,
        }
    }
    // What waited for the save before now waits for this one too.
    let waiting = app.saves.last_mut().and_then(|last| last.then.take());
    job.then = app.dialogs.take_after_save().map(Then::new).or(waiting);
    app.saves.queue.push_back(job);
    true
}

/// Save (not Save As) while a save of the session is still at it: that one takes in every edit
/// made until it is done, so there is nothing to add, nor to ask when it is the first.
pub(crate) fn already_saving(app: &mut SoundApp, id: &str) -> bool {
    let saving = id == "session.save" && !app.saves.at_once && app.saves.jobs().any(Job::saves_session);
    if saving {
        app.ui.say(crate::localization::text("Still saving. Changes made until it finishes are saved too.").into());
    }
    saving
}

/// Before `cmd` (Quit, or another command that leaves the session): when a save is at it that
/// leaves nothing unsaved, `cmd` waits for it, and this is true.
pub(crate) fn wait_for(app: &mut SoundApp, cmd: &str, params: &Value) -> bool {
    if !app.saves.busy() || (app.engine.is_dirty() && !app.saves.jobs().any(Job::saves_session)) {
        return false;
    }
    wait(app, Then::new((cmd.into(), params.clone())));
    true
}

/// Quit without asking (Don't Save, or an agent's `app.quit`) while a save is at it: the app quits
/// once the save is done, and this is true. Quitting now would cut the save off.
pub(crate) fn quit_waits(app: &mut SoundApp) -> bool {
    let busy = app.saves.busy();
    if busy {
        let confirmed = Some(app.engine.session_arc());
        wait(app, Then { confirmed, ..Then::new(("app.quit".into(), Value::Null)) });
    }
    busy
}

fn wait(app: &mut SoundApp, then: Then) {
    if let Some(last) = app.saves.last_mut() {
        last.then = Some(then);
    }
    app.ui.say(crate::localization::text("Waiting for the save to finish").into());
}

/// Runs `f` with every save it makes run at once, done when `f` returns.
pub(crate) fn at_once<T>(app: &mut SoundApp, f: impl FnOnce(&mut SoundApp) -> T) -> T {
    let before = std::mem::replace(&mut app.saves.at_once, true);
    let result = f(app);
    app.saves.at_once = before;
    result
}

/// While a save is at it the session it saves stays open.
pub(crate) fn refuses_session_switch(app: &mut SoundApp) -> bool {
    if app.saves.busy() {
        app.ui.status = crate::localization::text("Finish or cancel the save first").into();
    }
    app.saves.busy()
}

/// Starts writing the audio `job` has to write. Gives it back when there is too little left.
fn begin(app: &mut SoundApp, mut job: Job) -> Option<Job> {
    job.drop_deleted(app);
    let ahead = file_access::confine(job.roots.as_ref(), || {
        soundcraft_engine::cmd::save_ahead(&app.engine, &job.id, &job.params, app.saves.at_least, &job.tried)
    });
    let Some(ahead) = ahead.map(Arc::new) else { return Some(job) };
    let (tx, rx) = mpsc::channel();
    let (worker, roots) = (Arc::clone(&ahead), job.roots.clone());
    let work = move || {
        let _ = tx.send(file_access::confine(roots.as_ref(), || worker.run()).map_err(|e| e.to_string()));
    };
    // With no thread to spare the save runs the old way rather than not at all.
    if std::thread::Builder::new().name("session-save".into()).spawn(work).is_err() {
        return Some(job);
    }
    if job.tried.is_empty() {
        let name = job_name(app, &job);
        app.ui.say(crate::localized_format!("Saving {name}", name = name));
    }
    app.saves.running = Some(Running { job, ahead, rx });
    None
}

/// Finishes a save whose audio is written, and starts the next. Called every frame from `logic`.
pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    app.saves.stopping.retain(|rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    // No command runs while a bounce is being published: the save is finished after it, not refused.
    if app.saves.busy() && crate::bounce::publishing(app) {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
        return;
    }
    if let Some(r) = &app.saves.running {
        let done = match r.rx.try_recv() {
            Ok(done) => done,
            Err(mpsc::TryRecvError::Empty) if r.job.session == app.engine.session_serial() => return,
            Err(mpsc::TryRecvError::Empty) => Ok(()),
            Err(mpsc::TryRecvError::Disconnected) => Err("the save stopped".to_owned()),
        };
        let Some(Running { mut job, ahead, rx }) = app.saves.running.take() else { return };
        if job.session != app.engine.session_serial() {
            // Another session is open (nothing in the app does this): never save it as this one.
            ahead.cancel();
            app.saves.stopping.push(rx);
            failed(app, &job, "another session was opened");
        } else {
            match done {
                Ok(()) => {
                    // Audio that came with an edit made meanwhile goes the same way first.
                    job.tried.extend(ahead.audio());
                    app.engine.offer_saved(&ahead);
                    drop(ahead);
                    if let Some(job) = begin(app, job) {
                        finish(app, job);
                    }
                }
                Err(e) => {
                    app.engine.drop_offered_saves();
                    failed(app, &job, &e);
                }
            }
        }
    }
    if app.saves.running.is_none()
        && app.saves.stopping.is_empty()
        && let Some(job) = app.saves.queue.pop_front()
        && let Some(job) = begin(app, job)
    {
        finish(app, job);
    }
    if app.saves.busy() {
        // The worker is looked at once a frame.
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// Runs the save command itself, then what waited for it.
fn finish(app: &mut SoundApp, job: Job) {
    if job.session != app.engine.session_serial() {
        return failed(app, &job, "another session was opened");
    }
    if job.file.is_some() && job.file != app.engine.path {
        return failed(app, &job, "the session was saved as another file meanwhile");
    }
    let saved = file_access::confine(job.roots.as_ref(), || app.run(&job.id, job.params.clone()));
    app.engine.drop_offered_saves();
    match saved {
        // The command has put the warning on the status line.
        Ok(v) if v["warning"].is_string() => {}
        Ok(v) => {
            let name = v["path"].as_str().map(file_name).unwrap_or_default();
            app.ui.say(crate::localized_format!("Saved {name}", name = name));
        }
        Err(e) => return failed(app, &job, &e),
    }
    if !app.saves.failed.is_empty() {
        // An earlier save failed: nothing leaves the session before the person has seen that.
        let last = app.ui.status.clone();
        let earlier = app.saves.failed.join(" · ");
        app.ui.say(format!("{earlier} · {last}"));
        forget_failures(app);
        return;
    }
    let Some(Then { cmd, params, roots, confirmed }) = job.then else { return };
    file_access::confine(roots.as_ref(), || {
        // An edit made since, or work the save had to leave out: ask, as without a save.
        let ask = confirmed.is_none_or(|before| app.engine.edited_since(&before));
        if ask && crate::dialogs::ask_to_save(app, &cmd, &params) {
            return;
        }
        if let Err(e) = crate::dialogs::run_then(app, &cmd, params) {
            app.ui.status = crate::localization::error_text(&e);
        }
    });
}

/// Says that `job` failed. What waited for it is dropped, so that nothing leaves the session.
fn failed(app: &mut SoundApp, job: &Job, why: &str) {
    let name = job_name(app, job);
    let why = crate::localization::error_text(why);
    app.saves.failed.push(crate::localized_format!("{name} not saved: {why}", name = name, why = why));
    app.ui.say(app.saves.failed.join(" · "));
    forget_failures(app);
}

/// Failures are said again until the last save waiting is done.
fn forget_failures(app: &mut SoundApp) {
    if !app.saves.busy() {
        app.saves.failed.clear();
    }
}

fn job_name(app: &SoundApp, job: &Job) -> String {
    job.params.get("path").and_then(Value::as_str).map_or_else(|| app.engine.session().name.clone(), file_name)
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_stem().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// The note Import Audio shows, for a save: how far it is, with Cancel.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(r) = &app.saves.running else { return };
    let name = job_name(app, &r.job);
    let percent = (r.ahead.progress() * 100.0).floor();
    let mut cancel = false;
    // Above the import's note, when both show.
    let up = if app.imports.busy() { -84.0 } else { -40.0 };
    egui::Area::new(egui::Id::unique("session_save_progress")).anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-16.0, up)).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add(egui::Spinner::new());
                ui.label(crate::localized_format!("Saving {name}: {percent}%", name = name, percent = percent));
                cancel = ui.button(crate::localization::text("Cancel")).clicked();
            });
        });
    });
    if cancel {
        cancel_saves(app);
    }
}

/// Cancels the save at it, saying so. The saves waiting behind it still run: the note named only this one. What waited
/// for any of them is dropped, so a Quit doesn't go on after a Cancel.
pub(crate) fn cancel_saves(app: &mut SoundApp) {
    if app.saves.busy() {
        let mut waiting = if app.saves.running.is_some() { std::mem::take(&mut app.saves.queue) } else { Default::default() };
        waiting.iter_mut().for_each(|job| job.then = None);
        app.saves.cancel();
        app.saves.queue = waiting;
        app.saves.failed.clear();
        app.engine.drop_offered_saves();
        app.ui.say(crate::localization::text("Save cancelled").into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use crate::dialogs::{Dialog, run_or_ask};
    use serde_json::json;
    use std::path::{Path, PathBuf};

    /// An app whose session has one short import, and which writes any audio in the background.
    fn app_with_audio(tag: &str) -> (SoundApp, PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("sc-ui-save-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.saves.at_least = 0;
        import(&mut app, &dir, "one.wav");
        let song = dir.join("Song").join("Song.scraft").to_string_lossy().into_owned();
        (app, dir, song)
    }

    fn import(app: &mut SoundApp, dir: &Path, name: &str) {
        let tone: Vec<f32> = (0..9_600).map(|i| (i as f32 * 0.05).sin() * 0.2).collect();
        let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![tone] };
        std::fs::write(dir.join(name), craft_audio::encode(&buf, &craft_audio::EncodeOptions::default()).unwrap()).unwrap();
        app.run("file.import_audio", json!({"path": dir.join(name)})).unwrap();
    }

    fn settle(app: &mut SoundApp) {
        let ctx = egui::Context::default();
        for _ in 0..2_000 {
            step(app, &ctx);
            if !app.saves.busy() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("save never finished");
    }

    fn opened(song: &str) -> soundcraft_engine::Engine {
        let mut e = soundcraft_engine::Engine::default();
        assert!(soundcraft_engine::io::open_session(&mut e, song).unwrap().is_empty());
        e
    }

    #[test]
    fn edits_made_while_a_save_writes_its_audio_are_saved_whole() {
        let (mut app, dir, song) = app_with_audio("edits");
        assert!(start(&mut app, "session.save_as", &json!({"path": song})));
        app.run("track.new", json!({"kind": "audio", "name": "Meanwhile"})).unwrap();
        import(&mut app, &dir, "two.wav");
        assert!(app.engine.is_dirty() && app.engine.path.is_none() && !Path::new(&song).exists(), "nothing is saved yet");
        assert_eq!(app.ui.status, "Saving Song");
        assert!(crate::menus::invoke_shortcut_dialog(&mut app, "session.save"));
        assert!(app.dialogs.open.is_none(), "Save doesn't ask where to while the first save is at it");
        settle(&mut app);
        assert!(!app.engine.is_dirty());
        assert_eq!(app.ui.status, "Saved Song");
        let back = opened(&song);
        assert!(back.session().tracks.iter().any(|t| t.name == "Meanwhile"));
        assert_eq!(back.session().sources.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_whose_audio_is_written_while_a_bounce_is_published_is_finished_after_it() {
        let (mut app, dir, song) = app_with_audio("publishing");
        let ctx = egui::Context::default();
        assert!(start(&mut app, "session.save_as", &json!({"path": song})));
        crate::bounce::start(&mut app, &json!({"path": dir.join("Mix.wav"), "start": 0, "end": 1024}));
        while !crate::bounce::publishing(&app) {
            assert!(app.bounce.is_some(), "{}", app.ui.status);
            crate::bounce::step(&mut app, &ctx);
        }
        for _ in 0..40 {
            step(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(app.saves.busy() && !Path::new(&song).exists(), "{}", app.ui.status);
        while app.bounce.is_some() {
            crate::bounce::step(&mut app, &ctx);
        }
        settle(&mut app);
        assert_eq!(app.ui.status, "Saved Song");
        assert_eq!(opened(&song).session().sources.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_cancelled_or_failing_leaves_the_session_last_saved_as_it_was() {
        let (mut app, dir, song) = app_with_audio("cancel");
        app.run("session.save_as", json!({"path": song})).unwrap();
        let before = std::fs::read(&song).unwrap();
        import(&mut app, &dir, "two.wav");
        crate::menus::invoke_menu(&mut app, "session.save", "File > Save Session");
        assert!(app.saves.busy());
        app.run("session.save.cancel", json!({})).unwrap();
        settle(&mut app);
        assert!(app.engine.is_dirty());
        assert_eq!(std::fs::read(&song).unwrap(), before);

        // The audio can't be written: a file is where its folder should be.
        let elsewhere = dir.join("Elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("Audio Files"), b"in the way").unwrap();
        let other = elsewhere.join("Other.scraft").to_string_lossy().into_owned();
        assert!(start(&mut app, "session.save_as", &json!({"path": other})));
        assert!(wait_for(&mut app, "app.quit", &json!({})));
        settle(&mut app);
        assert!(app.engine.is_dirty() && !app.quit_requested, "{}", app.ui.status);
        assert!(app.ui.status.starts_with("Other not saved"), "{}", app.ui.status);
        assert!(!Path::new(&other).exists());
        assert_eq!(app.engine.path.as_deref(), Some(song.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn quitting_and_opening_wait_for_the_save() {
        let (mut app, dir, song) = app_with_audio("quit");
        assert!(start(&mut app, "session.save_as", &json!({"path": song})));
        assert!(app.run("session.new", json!({})).is_err(), "the session being saved stays open");
        run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        assert!(!app.quit_requested && app.dialogs.open.is_none());
        settle(&mut app);
        assert!(app.quit_requested);
        assert_eq!(opened(&song).session().sources.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Neither an agent's `app.quit` nor Don't Save cuts a save off.
    #[test]
    fn quitting_without_asking_waits_for_the_save_too() {
        let (mut app, dir, song) = app_with_audio("quit-now");
        assert!(start(&mut app, "session.save_as", &json!({"path": song})));
        app.run("app.quit", json!({})).unwrap();
        assert!(!app.quit_requested);
        settle(&mut app);
        assert!(app.quit_requested);
        assert_eq!(opened(&song).session().sources.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Quit found nothing unsaved and waited for a copy; an edit made since is asked about.
    #[test]
    fn an_edit_made_while_quit_waits_for_a_copy_is_asked_about() {
        let (mut app, dir, _) = app_with_audio("quit-edit");
        app.engine.mark_clean();
        assert!(start(&mut app, "session.save_copy", &json!({"path": dir.join("Copy.scraft")})));
        run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        settle(&mut app);
        assert!(!app.quit_requested);
        assert!(matches!(&app.dialogs.open, Some(Dialog::SaveChanges { then }) if then.0 == "app.quit"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Don't Save is about the changes there were when it was answered.
    #[test]
    fn an_edit_made_after_dont_save_is_asked_about() {
        for edited in [false, true] {
            let (mut app, dir, _) = app_with_audio("dont-save");
            assert!(app.engine.is_dirty() && start(&mut app, "session.save_copy", &json!({"path": dir.join("Copy.scraft")})));
            app.run("app.quit", json!({})).unwrap();
            if edited {
                app.run("track.new", json!({"kind": "audio"})).unwrap();
            } else {
                app.run("edit.select", json!({"start": 0, "end": 100})).unwrap();
            }
            settle(&mut app);
            assert_eq!(app.quit_requested, !edited);
            let asks = matches!(&app.dialogs.open, Some(Dialog::SaveChanges { then }) if then.0 == "app.quit");
            assert_eq!(asks, edited);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_failed_save_is_still_said_after_the_next_one() {
        let (mut app, dir, song) = app_with_audio("failed");
        std::fs::write(dir.join("Audio Files"), b"in the way").unwrap();
        assert!(start(&mut app, "session.save_copy", &json!({"path": dir.join("Bad.scraft")})));
        assert!(start(&mut app, "session.save_as", &json!({"path": song})));
        assert!(wait_for(&mut app, "app.quit", &json!({})));
        settle(&mut app);
        assert!(app.ui.status.contains("Bad not saved") && app.ui.status.contains("Saved Song"), "{}", app.ui.status);
        assert!(!app.quit_requested && !app.engine.is_dirty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An agent saved the session as another file: Save doesn't write there in place of its own.
    #[test]
    fn a_save_does_not_follow_the_session_to_another_file() {
        let (mut app, dir, song) = app_with_audio("moved");
        app.run("session.save_as", json!({"path": song})).unwrap();
        import(&mut app, &dir, "two.wav");
        assert!(start(&mut app, "session.save", &json!({})));
        let other = dir.join("Other").join("Other.scraft").to_string_lossy().into_owned();
        app.run("session.save_as", json!({"path": other})).unwrap();
        app.run("track.new", json!({"kind": "audio"})).unwrap();
        settle(&mut app);
        assert!(app.engine.is_dirty() && app.ui.status.contains("not saved"), "{}", app.ui.status);
        assert_eq!(opened(&song).session().sources.len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `ui.menu.invoke` answers once the save is done.
    #[test]
    fn a_save_made_at_once_is_done_when_it_returns() {
        let (mut app, dir, song) = app_with_audio("at-once");
        app.run("session.save_as", json!({"path": song})).unwrap();
        import(&mut app, &dir, "two.wav");
        at_once(&mut app, |app| crate::menus::invoke_menu(app, "session.save", "File > Save Session"));
        assert!(!app.engine.is_dirty() && !app.saves.busy());
        assert_eq!(opened(&song).session().sources.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The tracks exported are those selected when it was asked for, with the edits made meanwhile,
    /// and the open session is neither saved nor renamed by it.
    #[test]
    fn an_export_of_the_selected_tracks_keeps_to_them() {
        let (mut app, dir, _) = app_with_audio("export");
        import(&mut app, &dir, "two.wav");
        let ids: Vec<_> = app.engine.session().tracks.iter().map(|t| (t.id, t.name.clone())).collect();
        let named = |name: &str| ids.iter().find(|(_, n)| n == name).unwrap().0;
        let (one, two) = (named("one"), named("two"));
        app.run("track.new", json!({"kind": "audio", "name": "Deleted"})).unwrap();
        let deleted = app.engine.session().tracks.iter().find(|t| t.name == "Deleted").unwrap().id;
        app.engine.session_mut().edit.selected_tracks = [one, deleted].into_iter().collect();
        let part = dir.join("Part").join("Part.scraft").to_string_lossy().into_owned();
        assert!(start(&mut app, EXPORT_TRACKS, &json!({"path": part})));
        app.engine.session_mut().edit.selected_tracks = [two].into_iter().collect();
        app.run("mix.mute", json!({"tracks": [one.0], "value": true})).unwrap();
        app.run("track.delete", json!({"tracks": [deleted.0]})).unwrap();
        app.engine.session_mut().edit.selected_tracks.clear();
        assert!(!start(&mut app, EXPORT_TRACKS, &json!({"path": dir.join("None.scraft")})), "nothing selected: said at once");
        assert!(!Path::new(&part).exists());
        settle(&mut app);
        assert_eq!(app.ui.status, "Saved Part");
        assert!(app.engine.is_dirty() && app.engine.path.is_none());
        let back = opened(&part);
        let tracks: Vec<_> = back.session().tracks.iter().map(|t| (t.name.as_str(), t.mixer.mute)).collect();
        assert!(tracks.contains(&("one", true)) && tracks.iter().all(|(name, _)| !["two", "Deleted"].contains(name)), "{tracks:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cancel stops the copy it is shown for, not a Save of the session asked for meanwhile.
    #[test]
    fn cancelling_a_copy_keeps_the_save_waiting_for_it() {
        let (mut app, dir, song) = app_with_audio("cancel-copy");
        app.run("session.save_as", json!({"path": song})).unwrap();
        app.run("track.new", json!({"kind": "audio", "name": "Meanwhile"})).unwrap();
        let copy = dir.join("Copy").join("Copy.scraft").to_string_lossy().into_owned();
        assert!(start(&mut app, "session.save_copy", &json!({"path": copy})));
        crate::menus::invoke_menu(&mut app, "session.save", "File > Save Session");
        assert!(wait_for(&mut app, "app.quit", &json!({})));
        app.run("session.save.cancel", json!({})).unwrap();
        settle(&mut app);
        assert!(!app.engine.is_dirty(), "the session is still unsaved: {}", app.ui.status);
        assert!(!Path::new(&copy).exists());
        assert!(opened(&song).session().tracks.iter().any(|t| t.name == "Meanwhile"));
        assert!(!app.quit_requested, "Cancel also stops the Quit");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A copy leaves the open session unsaved, so quitting still asks; Save then follows the copy.
    #[test]
    fn a_save_asked_for_during_a_copy_runs_after_it() {
        let (mut app, dir, song) = app_with_audio("copy");
        app.run("session.save_as", json!({"path": song})).unwrap();
        import(&mut app, &dir, "two.wav");
        let copy = dir.join("Copy").join("Copy.scraft").to_string_lossy().into_owned();
        assert!(start(&mut app, "session.save_copy", &json!({"path": copy})));
        run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        assert!(matches!(app.dialogs.open, Some(Dialog::SaveChanges { .. })));
        app.dialogs.open = None;
        assert!(start(&mut app, "session.save", &json!({})));
        assert!(wait_for(&mut app, "app.quit", &json!({})));
        settle(&mut app);
        assert!(app.quit_requested && !app.engine.is_dirty());
        for saved in [&copy, &song] {
            assert_eq!(opened(saved).session().sources.len(), 2);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
