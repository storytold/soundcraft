//! Commands that go through a lot of audio (Consolidate, AudioSuite, Commit) run on a worker thread behind a
//! progress window, so the app keeps drawing and playing and the command can be cancelled. The worker
//! works on its own copy of the session, which shares the audio. When it is done the command runs as
//! it always does ([`soundcraft_engine::Engine::offer_work`]), only putting the result in place: until
//! then the session is untouched, so Cancel, an error, Quit or a crash leaves it as it was. A command
//! that is done at once shows no window, and calls from the control channel return when it is done.
//! Hosted plugins stay on this thread: a Commit through one is rendered here, a slice per frame as
//! Bounce Mix is, while the worker writes the file ([`HostedRender`]).

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use serde_json::Value;
use soundcraft_dsp::follow::Follow;
use soundcraft_engine::file_access;
use soundcraft_engine::hosted::HostedRender;
use soundcraft_engine::work::Done;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// How long a command may take before the progress window shows. The app waits for it that long, too
/// short to be seen, so a short command is done when the call returns, as ever.
const AT_ONCE: Duration = Duration::from_millis(100);

/// How long closing the app waits for a cancelled command to stop. Most stop within a block.
const STOP_WAIT: Duration = Duration::from_secs(5);

type Worker = mpsc::Receiver<Result<Done, String>>;

/// The command running in the background.
pub struct Works {
    running: Option<Running>,
    /// Cancelled commands whose workers are still stopping: closing the app waits for them, so they
    /// remove the files they were writing.
    stopping: Vec<Worker>,
    /// Commands run at once: for a caller that takes the end of the call for the end of the command.
    at_once: bool,
    /// See [`AT_ONCE`].
    pub wait: Duration,
}

struct Running {
    id: String,
    params: Value,
    name: String,
    /// The folders in force when it was asked for: an agent's command stays inside the agent's folders.
    roots: Option<Arc<file_access::AutomationRoots>>,
    follow: Arc<Follow>,
    /// Renders its hosted plugins, on this thread.
    hosted: Option<HostedRender>,
    rx: Worker,
}

impl Running {
    /// Waits for the command to be done, for `wait` at most, and renders its hosted plugins meanwhile.
    fn wait(&mut self, wait: Duration) -> Result<Result<Done, String>, mpsc::RecvTimeoutError> {
        let Some(hosted) = &mut self.hosted else { return self.rx.recv_timeout(wait) };
        let until = Instant::now() + wait;
        loop {
            hosted.step(|| Instant::now() < until);
            // (in short waits: the worker may ask for the next track)
            let left = until.saturating_duration_since(Instant::now());
            match self.rx.recv_timeout(left.min(Duration::from_millis(1))) {
                Err(mpsc::RecvTimeoutError::Timeout) if !left.is_zero() => {}
                done => return done,
            }
        }
    }
}

impl Default for Works {
    fn default() -> Self {
        Works { running: None, stopping: Vec::new(), at_once: false, wait: AT_ONCE }
    }
}

impl Drop for Works {
    fn drop(&mut self) {
        self.stop();
        if self.stopping.is_empty() {
            return;
        }
        let deadline = Instant::now() + STOP_WAIT;
        for rx in self.stopping.drain(..) {
            let _ = rx.recv_timeout(deadline.saturating_duration_since(Instant::now()));
        }
    }
}

impl Works {
    pub fn busy(&self) -> bool {
        self.running.is_some()
    }

    /// The running command's name, and how far it is (0 to 1).
    pub(crate) fn progress(&self) -> Option<(&str, f32)> {
        self.running.as_ref().map(|r| (r.name.as_str(), r.follow.progress()))
    }

    /// Stops the running command. The session stays as it was.
    fn stop(&mut self) {
        if let Some(r) = self.running.take() {
            r.follow.cancel();
            // (its worker may be waiting for audio that no longer comes)
            drop(r.hosted);
            self.stopping.push(r.rx);
        }
    }
}

/// Runs command `id` as [`SoundApp::run`] does. One that renders a lot of audio goes on in the
/// background when it isn't done in a moment; the answer is then null.
pub(crate) fn run(app: &mut SoundApp, id: &str, params: Value) -> Result<Value, String> {
    // The browser has no threads. A take being recorded is placed in the session when it stops, and an
    // import when it is read: neither can wait for the command, so it runs the old way then.
    let now = cfg!(target_arch = "wasm32")
        || app.work.at_once
        || app.work.busy()
        || app.engine.transport.recording
        || !soundcraft_engine::work::runs_apart(id);
    if now {
        return app.run(id, params);
    }
    if crate::app::commands::stores_plugin_settings(id) {
        app.capture_plugin_states();
    }
    // (when the command isn't available, running it says why)
    let Ok(mut work) = app.engine.work(id, &params) else { return app.run(id, params) };
    let (roots, follow, hosted) = (file_access::current(), work.follow(), work.hosted());
    let (tx, rx) = mpsc::channel();
    let confined = roots.clone();
    let job = move || {
        let _ = tx.send(file_access::confine(confined.as_ref(), || work.run()).map_err(|e| e.to_string()));
    };
    if std::thread::Builder::new().name("session-work".into()).spawn(job).is_err() {
        return app.run(id, params);
    }
    let name = name(id, &params);
    let mut running = Running { id: id.into(), params, name, roots, follow, hosted, rx };
    match running.wait(app.work.wait) {
        Err(mpsc::RecvTimeoutError::Timeout) => {
            app.work.running = Some(running);
            Ok(Value::Null)
        }
        done => finish(app, running, done.unwrap_or_else(|_| Err(STOPPED.into()))),
    }
}

const STOPPED: &str = "the command stopped";

/// What the progress window calls the command: its menu name, or the AudioSuite process.
fn name(id: &str, params: &Value) -> String {
    match params.get("process").and_then(Value::as_str) {
        Some(process) if id == "audiosuite.process" => crate::dialogs::audiosuite_title(process),
        // (two menus have an item that is called just Render)
        _ if id == "clip.effects_render" => crate::localization::text("Render Clip Effects").to_owned(),
        _ if id == "clip.gain_render" => crate::localization::text("Render Clip Gain").to_owned(),
        _ => crate::localization::text(soundcraft_engine::find_command(id).map_or("", |c| c.label)).trim_end_matches(['.', '…']).to_owned(),
    }
}

/// Puts the result in the session, by running the command.
fn finish(app: &mut SoundApp, r: Running, done: Result<Done, String>) -> Result<Value, String> {
    let done = done.inspect_err(|e| app.ui.say(crate::localization::error_text(e)))?;
    if !app.engine.offer_work(done) {
        let name = &r.name;
        app.ui.say(crate::localized_format!("The session changed while {name} ran, so nothing was done. Run it again.", name = name));
        return Err(app.ui.status.clone());
    }
    file_access::confine(r.roots.as_ref(), || app.run(&r.id, r.params))
}

/// Finishes the running command once it is done. Called every frame from `logic`.
pub(crate) fn step(app: &mut SoundApp, ctx: &egui::Context) {
    app.work.stopping.retain(|rx| matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    let Some(r) = &mut app.work.running else { return };
    let rendering = r.hosted.as_mut().is_some_and(|h| h.step(crate::bounce::slice()));
    let done = match r.rx.try_recv() {
        Ok(done) => done,
        Err(mpsc::TryRecvError::Empty) => {
            // The worker is looked at once a frame.
            ctx.request_repaint_after(if rendering { Duration::ZERO } else { Duration::from_millis(50) });
            return;
        }
        Err(mpsc::TryRecvError::Disconnected) => Err(STOPPED.into()),
    };
    let Some(r) = app.work.running.take() else { return };
    let (name, before) = (r.name.clone(), app.ui.announcements);
    // (a command with something of its own to say has said it)
    if finish(app, r, done).is_ok() && app.ui.announcements == before {
        app.ui.say(crate::localized_format!("{name} finished", name = name));
    }
    ctx.request_repaint();
}

/// Runs `f` with every command it runs done when `f` returns.
pub(crate) fn at_once<T>(app: &mut SoundApp, f: impl FnOnce(&mut SoundApp) -> T) -> T {
    let before = std::mem::replace(&mut app.work.at_once, true);
    let result = f(app);
    app.work.at_once = before;
    result
}

/// While a command renders, the session it is for stays as it is: true when `id` would change it, and
/// the status line says why it doesn't run. Playback, the view and questions go on.
pub(crate) fn refuses(app: &mut SoundApp, id: &str) -> bool {
    let changes = |id: &str| {
        // (what makes no undo step but still writes to the session or its tracks counts too)
        let writes = ["session.", "track.", "clip.", "mix.", "midi.", "event."].iter().any(|group| id.starts_with(group));
        matches!(id, "edit.undo" | "edit.redo" | "transport.record")
            || soundcraft_engine::find_command(id).is_some_and(|c| c.undoable || (c.journal && writes))
    };
    let Some(r) = &app.work.running else { return false };
    if !changes(id) {
        return false;
    }
    let name = &r.name;
    let why = crate::localized_format!("Finish or cancel {name} first", name = name);
    app.ui.say(why);
    true
}

/// Stops the running command, if there is one: for Cancel, and for Quit.
pub(crate) fn cancel(app: &mut SoundApp) {
    let Some((name, _)) = app.work.progress() else { return };
    let said = crate::localized_format!("{name} cancelled", name = name);
    app.work.stop();
    app.ui.say(said);
}

/// Shows how far the running command got, with Cancel (or Esc). True when it is showing: Esc is then
/// its own, not that of a window behind it.
pub(crate) fn show(app: &mut SoundApp, ctx: &egui::Context) -> bool {
    let Some((name, progress)) = app.work.progress() else { return false };
    let mut stop = crate::framework::escape_pressed(ctx);
    egui::Modal::new(egui::Id::unique("work_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        ui.label(egui::RichText::new(name).font(bold(13.0)));
        ui.add(egui::ProgressBar::new(progress));
        ui.horizontal(|ui| {
            stop |= ui.button(crate::localization::text("Cancel")).clicked();
            ui.label(egui::RichText::new(format!("{:.0}%", progress * 100.0)).color(Tokens::current().text_dim));
        });
    });
    if stop {
        cancel(app);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;
    use soundcraft_model::{ChannelFormat, Clip, FileFormat, TrackKind};

    /// The app with one selected clip, that shows the progress window at once.
    fn app_with_a_clip() -> SoundApp {
        app_with_a_clip_of(96_000)
    }

    fn app_with_a_clip_of(len: i64) -> SoundApp {
        let mut e = soundcraft_engine::Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
        let tone = (0..len).map(|i| (i as f32 * 0.03).sin() * 0.5).collect();
        let src = soundcraft_engine::io::add_source(s, "Vox", AudioBuffer { sample_rate: 48_000, channels: vec![tone] }, None, FileFormat::Wav);
        let id = s.new_clip_id();
        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Vox", src, 0, 0, len));
        s.edit.selected_clips = vec![id];
        s.edit.selected_tracks = vec![t];
        e.mark_clean();
        let mut app = SoundApp::new(e, None, crate::Services::default());
        app.work.wait = Duration::ZERO;
        app
    }

    fn shift() -> Value {
        json!({"process": "pitch_shift", "params": {"semitones": 3.0}})
    }

    fn start(app: &mut SoundApp) {
        assert_eq!(run(app, "audiosuite.process", shift()), Ok(Value::Null), "{}", app.ui.status);
        assert!(app.work.busy());
    }

    fn wait(app: &mut SoundApp) {
        while app.work.busy() {
            step(app, &egui::Context::default());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Edits, Undo, a save and another session wait for it; the mixer moved meanwhile (by a plugin's
    /// window, say) stays moved. The result comes in as one step, the same as run at once.
    #[test]
    fn a_long_command_goes_on_in_the_background_and_is_one_step() {
        let mut at_once = app_with_a_clip();
        at_once.run("audiosuite.process", shift()).unwrap();
        let mut app = app_with_a_clip();
        let before = app.engine.session_arc();
        start(&mut app);
        for id in ["edit.clear", "edit.undo", "session.save", "session.new", "transport.record", "edit.consolidate"] {
            assert!(app.run(id, json!({})).is_err_and(|e| e.contains("Pitch Shift") || e.contains("pitch shift")), "{id}: {}", app.ui.status);
        }
        assert!(app.run("track.folder_toggle", json!({})).is_err_and(|e| e.contains("first")));
        assert!(app.run("session.inspect", json!({})).is_ok(), "{}", app.ui.status);
        assert!(app.run("transport.play", json!({})).is_ok() && app.run("view.scroll", json!({"to": 100})).is_ok());
        assert!(app.engine.session().tracks == before.tracks && !app.engine.is_dirty());
        app.engine.session_mut().tracks[0].mixer.volume_db = -5.0;
        wait(&mut app);
        assert_eq!(app.engine.undo_history(), at_once.engine.undo_history());
        let track = &app.engine.session().tracks[0];
        assert!(track.playlists == at_once.engine.session().tracks[0].playlists && track.mixer.volume_db == -5.0);
        assert!(app.ui.announcement.contains("finished"), "{}", app.ui.announcement);
        app.run("edit.undo", json!({})).unwrap();
        assert!(app.engine.session().tracks[0].playlists == before.tracks[0].playlists);
    }

    /// A session changed in a way the result doesn't fit is left as it is, and the person is told.
    #[test]
    fn a_result_that_no_longer_fits_is_not_used() {
        let mut app = app_with_a_clip();
        start(&mut app);
        app.engine.session_mut().tracks[0].name = "Lead".into();
        let changed = app.engine.session_arc();
        wait(&mut app);
        assert!(Arc::ptr_eq(&changed, &app.engine.session_arc()) && !app.engine.can_undo());
        assert!(app.ui.status.contains("Run it again"), "{}", app.ui.status);
    }

    #[test]
    fn quit_stops_it_and_leaves_the_session_as_it_was() {
        let mut app = app_with_a_clip();
        let before = app.engine.session_arc();
        start(&mut app);
        crate::dialogs::run_or_ask(&mut app, "app.quit", json!({})).unwrap();
        assert!(app.quit_requested && !app.work.busy() && Arc::ptr_eq(&before, &app.engine.session_arc()));
        // It can be started again right away.
        start(&mut app);
        wait(&mut app);
        assert!(app.engine.can_undo());
    }

    /// macOS can end the app without Quit, and the plugin hosts shut down right after.
    #[test]
    fn the_app_ending_without_quit_stops_what_runs() {
        let mut app = app_with_a_clip();
        let before = app.engine.session_arc();
        start(&mut app);
        app.stop_background_work();
        assert!(!app.work.busy() && app.bounce.is_none() && Arc::ptr_eq(&before, &app.engine.session_arc()));
    }

    #[test]
    fn a_short_command_and_one_asked_for_at_once_are_done_when_they_return() {
        let mut app = app_with_a_clip();
        app.work.wait = Duration::from_secs(60);
        assert_eq!(run(&mut app, "audiosuite.process", shift()).unwrap()["processed"], 1);
        assert!(!app.work.busy() && app.engine.can_undo());
        let mut app = app_with_a_clip();
        assert_eq!(at_once(&mut app, |app| run(app, "audiosuite.process", shift())).unwrap()["processed"], 1);
        // One that can't run says why, as it does run at once.
        app.engine.session_mut().edit.selected_clips.clear();
        app.engine.session_mut().edit.selection = soundcraft_time::Range::point(0);
        let why = app.run("edit.consolidate", json!({})).unwrap_err();
        assert_eq!(run(&mut app, "edit.consolidate", json!({})), Err(why));
    }

    fn window(app: SoundApp) -> egui_kittest::Harness<'static, SoundApp> {
        egui_kittest::Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1400.0, 900.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        )
    }

    /// The Clip Effects window's own button renders in the background too, and the progress window
    /// says what is rendered.
    #[test]
    fn the_clip_effects_window_renders_in_the_background() {
        let mut app = app_with_a_clip_of(48_000 * 120);
        app.ui.show_clip_effects = true;
        let clip = app.engine.session().edit.selected_clips[0].0;
        let effects = json!({"clips": [clip], "params": {"eq.b1_gain": 6.0, "comp.threshold": -30.0}});
        app.engine.execute("clip.effects_set", &effects).unwrap();
        let mut h = window(app);
        h.run_steps(4);
        h.get_by_label("Render").click();
        h.run_steps(3);
        assert!(h.state().work.busy(), "{}", h.state().ui.status);
        assert!(h.query_by_label("Render Clip Effects").is_some());
        wait(h.state_mut());
        let e = &h.state().engine;
        assert_eq!(e.undo_history().last().map(AsRef::as_ref), Some("Render"));
        assert!(!e.session().edit.values.keys().any(|k| k.starts_with("clip_fx.")), "{:?}", e.session().edit.values);
    }

    /// The window names the command, and both its button and Esc stop it. Strip Silence behind it stays open.
    #[test]
    fn the_progress_window_cancels_by_mouse_and_keyboard() {
        for escape in [false, true] {
            // (long enough not to be done before it is cancelled)
            let mut h = window(app_with_a_clip_of(48_000 * 120));
            let state = h.state_mut();
            assert!(!escape || state.dialogs.open_for_command(&state.engine, "edit.strip_silence"));
            h.run_steps(4);
            let before = h.state().engine.session_arc();
            start(h.state_mut());
            h.run_steps(3);
            assert!(h.query_by_label("AudioSuite · pitch shift").is_some());
            if escape {
                h.key_press(egui::Key::Escape);
            } else {
                h.get_by_label("Cancel").click();
            }
            h.run_steps(3);
            assert!(!h.state().work.busy() && Arc::ptr_eq(&before, &h.state().engine.session_arc()), "Esc: {escape}");
            assert!(h.state().ui.announcement.contains("cancelled"), "{}", h.state().ui.announcement);
            assert_eq!(h.state().dialogs.open_name().is_some(), escape, "Strip Silence stays open");
        }
    }
}
