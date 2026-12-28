//! macOS: sessions and media opened from Finder (double-click, Open With, a drop on the Dock icon)
//! or with `open -a SoundCraft file.scraft`.
//!
//! macOS doesn't put these paths on the command line. LaunchServices sends the app a
//! `kAEOpenDocuments` ('odoc') Apple event. winit 0.30 owns the application delegate and doesn't
//! answer it, so AppKit hands the files to `NSDocumentController`, which fails with "The document
//! … could not be opened. SoundCraft cannot open files in the "SoundCraft Session" format." when
//! the double-click starts SoundCraft, and does nothing when SoundCraft is already running.
//!
//! Handling the event takes Objective-C class declarations, i.e. `unsafe`, which this workspace
//! forbids. The `fmv-macos-events` crate (PhotoCraft, PdfCraft, EffectCraft and DesignCraft use the
//! same pinned version) wraps exactly that behind a safe main-thread queue: an
//! `NSAppleEventManager` handler registered before the launch event arrives, leaving winit's
//! delegate alone. The app drains the queue every frame ([`AppleEvents::pending`]) and runs what
//! arrived in order ([`apply`]), opening each path the way a file dropped on the window opens.
//!
//! The crate answers the 'quit' Apple event too (the Dock's Quit, logging out). [`apply`] runs it
//! as SoundCraft's own Quit: unsaved changes are asked about first (a take still recording is
//! stopped). AppKit's handler ended the process at once and left the changes to autosave recovery.
//! While a Save Changes question waits for its answer, what arrived after it waits too, so a later
//! open or quit can't take the place of the action the question belongs to; when the question is
//! canceled, what waited behind it is dropped. Requests wait as well while an audio file is still
//! importing, so it lands in the session it was opened for. A minimized window is restored and brought to the
//! front when a request asks such a question.
//! A hidden SoundCraft (⌘H) is unhidden when either event arrives, so that it can come to the front
//! to ask; with nothing unsaved, the window shows for a moment before the app quits.

use std::collections::VecDeque;
use std::path::PathBuf;

use fmv_macos_events::{Event, Inbox, Registration};
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;
use serde_json::json;
use soundcraft_ui_egui::{SoundApp, dialogs};

/// Keeps the Apple-event handlers registered; hold it until the event loop returns.
pub(crate) struct AppleEvents {
    _registration: Registration,
    inbox: Inbox,
    /// What arrived and hasn't run yet.
    waiting: Requests,
}

impl AppleEvents {
    /// Register the handlers. Call on the main thread before the event loop starts, so the event
    /// that launched the app (a Finder double-click) is caught too.
    pub(crate) fn install() -> Self {
        let (registration, inbox) = Registration::install();
        Self { _registration: registration, inbox, waiting: Requests::default() }
    }

    /// Repaint `ctx` when an event arrives while the app runs, so the next frame takes it.
    pub(crate) fn connect(&self, ctx: &egui::Context) {
        let ctx = ctx.clone();
        self.inbox.set_wake(move || {
            // A hidden app (⌘H) that only asks for focus comes back without becoming the active
            // app: the save question of a Dock Quit sat behind whatever the user was in.
            if let Some(mtm) = MainThreadMarker::new() {
                let app = NSApplication::sharedApplication(mtm);
                if app.isHidden() {
                    app.unhideWithoutActivation();
                }
            }
            ctx.request_repaint();
        });
    }

    /// What arrived since the last call, after what is still waiting from earlier frames.
    pub(crate) fn pending(&mut self) -> &mut Requests {
        self.waiting.extend(self.inbox.drain());
        &mut self.waiting
    }
}

/// One thing macOS asked of the app.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Request {
    /// A file to open.
    Open(PathBuf),
    /// The Dock's Quit or a log-out.
    Quit,
}

/// What macOS asked of the app and hasn't run yet, in the order it arrived.
#[derive(Debug, Default, PartialEq)]
pub(crate) struct Requests {
    queue: VecDeque<Request>,
    /// Set when a request put up a Save Changes question: the number of declined save decisions
    /// then (`Dialogs::save_declined`). A higher number once the question is gone means it was
    /// canceled, and the requests that waited behind it are dropped.
    asked_at: Option<u64>,
    /// How many requests wait behind that question: the count at the last frame it was up. Those
    /// that arrive after it (such as in the frame it is canceled in) are not dropped with it.
    behind: usize,
}

impl Requests {
    #[cfg(test)]
    fn from_events(events: Vec<Event>) -> Self {
        let mut requests = Self::default();
        requests.extend(events);
        requests
    }

    /// Adds `events` after the requests already waiting, keeping their order.
    fn extend(&mut self, events: Vec<Event>) {
        for event in events {
            match event {
                Event::Open(paths) => self.queue.extend(paths.into_iter().map(Request::Open)),
                Event::Quit => self.queue.push_back(Request::Quit),
            }
        }
    }
}

/// Runs the waiting requests in the order they arrived. A file opens like a file dropped on the
/// window (a session replaces the open one, asking first when it has changes; audio and MIDI
/// import); a quit runs the way the Quit menu item does. When a request asks to save, the window
/// is restored if minimized and comes to the front, so the question isn't left behind other apps
/// or out of sight. (A hidden SoundCraft was already unhidden when the request arrived, see
/// [`AppleEvents::connect`].)
///
/// While a Save Changes question waits for its answer (one a request asked, or one already up),
/// the rest wait in `requests` for a later frame: the question keeps only one action to carry on
/// with, and a later request would replace it. After Save or Don't Save they run on the session
/// that is open then; when the question a request asked is canceled, those that waited behind it
/// are dropped, and ones that arrived since still run. The rest wait as well while an audio file
/// is still importing (success or failure), so it is placed in the session it was opened for.
/// Once the app quits, nothing more runs.
pub(crate) fn apply(app: &mut SoundApp, ctx: &egui::Context, requests: &mut Requests) {
    if app.dialogs.deciding_save() {
        requests.behind = requests.queue.len();
        return;
    }
    if let Some(asked_at) = requests.asked_at.take() {
        let behind = std::mem::take(&mut requests.behind).min(requests.queue.len());
        if app.dialogs.save_declined() != asked_at {
            requests.queue.drain(..behind);
        }
    }
    // A file still importing belongs to the session that is open now: a session opened before it
    // is placed would receive it, and a quit would drop it.
    while !app.quit_requested && !app.dialogs.deciding_save() && !app.imports.busy() {
        let Some(request) = requests.queue.pop_front() else { break };
        match request {
            // A URL without a path.
            Request::Open(path) if path.as_os_str().is_empty() => continue,
            Request::Open(path) => dialogs::open_path(app, &path),
            Request::Quit => {
                if let Err(e) = dialogs::run_or_ask(app, "app.quit", json!({})) {
                    log::warn!("quit: {e}");
                }
            }
        }
        if app.dialogs.deciding_save() {
            requests.asked_at = Some(app.dialogs.save_declined());
            requests.behind = requests.queue.len();
            // `Focus` does nothing for a minimized window, which isn't drawn either.
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_engine::Engine;
    use soundcraft_ui_egui::dialogs::Dialog;

    /// A scratch folder of this test's own; created exclusively, so a folder left there (someone
    /// else's) can't redirect the writes through a link inside it.
    fn scratch(name: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        let dir = std::env::temp_dir().join(format!("soundcraft-apple-events-{name}-{}-{nanos}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn events_become_requests_in_arrival_order() {
        let open = |p: &str| Request::Open(PathBuf::from(p));
        let events = vec![
            Event::Open(vec![PathBuf::from("/a/Song.scraft")]),
            Event::Quit,
            Event::Open(vec![PathBuf::from("/a/kick.wav"), PathBuf::from("/a/groove.mid")]),
        ];
        let mut requests = Requests::from_events(events);
        assert_eq!(requests.queue, [open("/a/Song.scraft"), Request::Quit, open("/a/kick.wav"), open("/a/groove.mid")]);
        // What arrives later goes after what is still waiting.
        requests.extend(vec![Event::Open(vec![PathBuf::from("/a/Later.scraft")])]);
        assert_eq!(requests.queue.back(), Some(&open("/a/Later.scraft")));
        assert_eq!(Requests::from_events(vec![Event::Quit, Event::Quit]).queue, [Request::Quit, Request::Quit]);
        assert_eq!(Requests::from_events(Vec::new()), Requests::default());
    }

    /// The Finder double-click: the session named by the event opens, as if dropped on the window.
    #[test]
    fn an_opened_session_replaces_the_untitled_one() {
        let dir = scratch("open");
        let path = dir.join("Finder Song.scraft");
        let mut saved = Engine::default();
        saved.execute("track.new", &json!({"count": 3, "format": "mono"})).unwrap();
        saved.execute("session.save_as", &json!({"path": path})).unwrap();

        let mut app = SoundApp::new(Engine::default(), None, soundcraft_ui_egui::Services::default());
        let mut requests = Requests::from_events(vec![Event::Open(vec![path.clone()])]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(requests, Requests::default());
        assert_eq!(app.engine.path.as_deref(), path.to_str());
        assert_eq!(app.engine.session().tracks.len(), 3);
        assert!(!app.quit_requested);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A missing file is reported, and an empty path (a URL without one) is skipped; neither quits.
    #[test]
    fn a_missing_file_leaves_the_session_alone() {
        let mut app = SoundApp::new(Engine::default(), None, soundcraft_ui_egui::Services::default());
        let mut requests = Requests::from_events(vec![Event::Open(vec![PathBuf::new(), PathBuf::from("/nonexistent/Gone.scraft")])]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(requests, Requests::default());
        assert!(app.engine.path.is_none());
        assert!(app.engine.session().tracks.is_empty());
        assert!(!app.quit_requested);
    }

    /// Runs `requests` in a frame; the viewport commands it sent.
    fn commands(app: &mut SoundApp, requests: &mut Requests) -> Vec<egui::ViewportCommand> {
        let ctx = egui::Context::default();
        let mut ran = false;
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            if !std::mem::replace(&mut ran, true) {
                apply(app, ui.ctx(), requests);
            }
        });
        out.textures_delta.clear();
        out.viewport_output.values().flat_map(|v| v.commands.clone()).collect()
    }

    /// Whether `commands` restore the window and then bring it to the front.
    fn in_front(commands: &[egui::ViewportCommand]) -> bool {
        let restore = commands.iter().position(|c| matches!(c, egui::ViewportCommand::Minimized(false)));
        let focus = commands.iter().position(|c| matches!(c, egui::ViewportCommand::Focus));
        matches!((restore, focus), (Some(r), Some(f)) if r < f)
    }

    /// Draws the dialog for a few frames, then presses Escape in it: Cancel.
    fn cancel(app: &mut SoundApp) {
        let ctx = egui::Context::default();
        for escape in [false, false, false, true] {
            let events = if escape {
                vec![egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE }]
            } else {
                Vec::new()
            };
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 1000.0))),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| dialogs::show(app, ui.ctx()));
            out.textures_delta.clear();
        }
        assert!(app.dialogs.open.is_none());
    }

    /// The Dock's Quit with nothing unsaved quits, like the Quit menu item.
    #[test]
    fn quit_without_changes_quits() {
        let mut app = SoundApp::new(Engine::default(), None, soundcraft_ui_egui::Services::default());
        let sent = commands(&mut app, &mut Requests::from_events(vec![Event::Quit]));
        assert!(!sent.iter().any(|c| matches!(c, egui::ViewportCommand::Minimized(_) | egui::ViewportCommand::Focus)));
        assert!(app.quit_requested);
        assert!(app.dialogs.open.is_none());
    }

    /// With unsaved changes it asks first, with the window restored from the Dock and in front,
    /// and doesn't quit yet: quitting without the
    /// question would also drop the changes' autosave, which the Quit menu item only does after
    /// "Don't Save".
    #[test]
    fn quit_with_changes_asks_to_save_in_front() {
        let mut engine = Engine::default();
        engine.execute("track.new", &json!({"count": 1, "format": "mono"})).unwrap();
        assert!(engine.is_dirty());
        let mut app = SoundApp::new(engine, None, soundcraft_ui_egui::Services::default());
        assert!(in_front(&commands(&mut app, &mut Requests::from_events(vec![Event::Quit]))));
        assert!(!app.quit_requested);
        assert_eq!(asked(&app), Some("app.quit"));
    }

    /// A session opened from Finder over unsaved changes asks the same way, so the question isn't
    /// left behind a minimized window either.
    #[test]
    fn open_with_changes_asks_to_save_in_front() {
        let (mut app, dir, path) = dirty_app_and_saved_session("open-front");
        assert!(in_front(&commands(&mut app, &mut Requests::from_events(vec![Event::Open(vec![path])]))));
        assert_eq!(asked(&app), Some("session.open"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A session with unsaved changes, and a saved three-track session to open from Finder.
    fn dirty_app_and_saved_session(name: &str) -> (SoundApp, PathBuf, PathBuf) {
        let dir = scratch(name);
        let path = dir.join("Finder Song.scraft");
        let mut saved = Engine::default();
        saved.execute("track.new", &json!({"count": 3, "format": "mono"})).unwrap();
        saved.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut engine = Engine::default();
        engine.execute("track.new", &json!({"count": 1, "format": "mono"})).unwrap();
        assert!(engine.is_dirty());
        (SoundApp::new(engine, None, soundcraft_ui_egui::Services::default()), dir, path)
    }

    /// The command the open Save Changes question carries on with.
    fn asked(app: &SoundApp) -> Option<&str> {
        match &app.dialogs.open {
            Some(Dialog::SaveChanges { then }) => Some(then.0.as_str()),
            _ => None,
        }
    }

    /// Answers the Save Changes question with Don't Save, as its button does: the action it
    /// carries on with runs.
    fn dont_save(app: &mut SoundApp) {
        let Some(Dialog::SaveChanges { then: (cmd, params) }) = app.dialogs.open.take() else { panic!("no Save Changes question") };
        app.run(&cmd, params).unwrap();
    }

    /// Open, then Quit, with unsaved changes: the question asked for the open keeps the open, and
    /// the quit waits for it. After Don't Save the session opens, and then the quit runs.
    #[test]
    fn open_then_quit_with_changes_opens_and_then_quits() {
        let (mut app, dir, path) = dirty_app_and_saved_session("open-quit");
        let mut requests = Requests::from_events(vec![Event::Open(vec![path.clone()]), Event::Quit]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(asked(&app), Some("session.open"));
        assert_eq!(requests.queue, [Request::Quit]);
        // Later frames while the question is up change nothing.
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(asked(&app), Some("session.open"));
        assert_eq!(requests.queue, [Request::Quit]);
        assert!(!app.quit_requested);

        dont_save(&mut app);
        assert_eq!(app.engine.path.as_deref(), path.to_str());
        assert_eq!(app.engine.session().tracks.len(), 3);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert!(app.quit_requested);
        assert_eq!(requests, Requests::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Quit, then Open, with unsaved changes: the question asked for the quit keeps the quit, and
    /// the open waits for it. Cancel drops the open that waited behind the quit (nothing quits,
    /// nothing opens); an open that arrives afterwards runs and asks for itself.
    #[test]
    fn quit_then_open_with_changes_keeps_the_quit_and_then_opens() {
        let (mut app, dir, path) = dirty_app_and_saved_session("quit-open");
        let mut requests = Requests::from_events(vec![Event::Quit, Event::Open(vec![path.clone()])]);
        assert!(in_front(&commands(&mut app, &mut requests)));
        assert_eq!(asked(&app), Some("app.quit"));
        assert_eq!(requests.queue, [Request::Open(path.clone())]);
        assert!(!in_front(&commands(&mut app, &mut requests)));
        assert_eq!(asked(&app), Some("app.quit"));
        assert!(app.engine.path.is_none());

        cancel(&mut app);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert!(!app.quit_requested);
        assert!(app.dialogs.open.is_none());
        assert!(app.engine.path.is_none());
        assert_eq!(requests, Requests::default());

        requests.extend(vec![Event::Open(vec![path.clone()])]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(asked(&app), Some("session.open"));
        dont_save(&mut app);
        assert_eq!(app.engine.path.as_deref(), path.to_str());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Open, then Quit, with unsaved changes, canceled: the session stays and the quit is dropped.
    #[test]
    fn open_then_quit_with_changes_is_dropped_by_cancel() {
        let (mut app, dir, path) = dirty_app_and_saved_session("open-quit-cancel");
        let mut requests = Requests::from_events(vec![Event::Open(vec![path]), Event::Quit]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(asked(&app), Some("session.open"));
        cancel(&mut app);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert!(!app.quit_requested);
        assert!(app.dialogs.open.is_none());
        assert!(app.engine.path.is_none());
        assert_eq!(app.engine.session().tracks.len(), 1);
        assert_eq!(requests, Requests::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Requests that arrive after a canceled question, before the next frame runs them, are not
    /// dropped with the ones that waited behind it.
    #[test]
    fn requests_after_a_canceled_question_run() {
        let (mut app, dir, path) = dirty_app_and_saved_session("after-cancel");
        let mut requests = Requests::from_events(vec![Event::Quit, Event::Open(vec![PathBuf::from("/nonexistent/Waited.scraft")])]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        cancel(&mut app);
        requests.extend(vec![Event::Open(vec![path.clone()])]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert!(matches!(&app.dialogs.open, Some(Dialog::SaveChanges { then }) if then.0 == "session.open" && then.1["path"] == json!(path)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A file still importing holds the requests behind it: a session opened before the import is
    /// placed would receive it. They go on once it has finished.
    #[test]
    fn requests_wait_for_an_import_in_progress() {
        let dir = scratch("import");
        let path = dir.join("Finder Song.scraft");
        let mut saved = Engine::default();
        saved.execute("track.new", &json!({"count": 3, "format": "mono"})).unwrap();
        saved.execute("session.save_as", &json!({"path": path})).unwrap();
        let mut app = SoundApp::new(Engine::default(), None, soundcraft_ui_egui::Services::default());
        let ctx = egui::Context::default();
        let mut requests = Requests::from_events(vec![Event::Open(vec![dir.join("kick.wav"), path.clone()]), Event::Quit]);
        apply(&mut app, &ctx, &mut requests);
        assert!(app.imports.busy());
        assert_eq!(requests.queue, [Request::Open(path.clone()), Request::Quit]);
        assert!(app.engine.path.is_none());
        // The file isn't there: the import fails, which also lets the requests go on.
        for _ in 0..500 {
            if !app.imports.busy() {
                break;
            }
            soundcraft_ui_egui::import::step(&mut app, &ctx);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!app.imports.busy());
        apply(&mut app, &ctx, &mut requests);
        assert_eq!(app.engine.path.as_deref(), path.to_str());
        assert!(app.quit_requested);
        assert_eq!(requests, Requests::default());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A session and a MIDI file in one event, with unsaved changes: the MIDI file waits for the
    /// question about the session, then goes into the session that opened, not the old one.
    #[test]
    fn a_file_after_a_session_waits_for_the_question() {
        let (mut app, dir, path) = dirty_app_and_saved_session("session-midi");
        let midi = dir.join("groove.mid");
        // Format 0, one track with one note.
        let smf = [b"MThd".as_slice(), &[0, 0, 0, 6, 0, 0, 0, 1, 0, 96], b"MTrk", &[0, 0, 0, 12, 0, 0x90, 60, 64, 96, 0x80, 60, 0, 0, 0xFF, 0x2F, 0]]
            .concat();
        std::fs::write(&midi, smf).unwrap();
        let mut requests = Requests::from_events(vec![Event::Open(vec![path.clone(), midi.clone()])]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(asked(&app), Some("session.open"));
        assert_eq!(requests.queue, [Request::Open(midi)]);
        assert_eq!(app.engine.session().tracks.len(), 1);
        assert!(app.engine.is_dirty());

        dont_save(&mut app);
        assert_eq!(app.engine.path.as_deref(), path.to_str());
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(requests, Requests::default());
        assert!(app.engine.session().tracks.len() > 3, "the MIDI file is imported into the opened session");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Quit, then Open, with unsaved changes, answered Don't Save: the app quits, and the open
    /// that came after the quit doesn't run.
    #[test]
    fn quit_then_open_with_changes_quits_after_dont_save() {
        let (mut app, dir, path) = dirty_app_and_saved_session("quit-open-dont-save");
        let mut requests = Requests::from_events(vec![Event::Quit, Event::Open(vec![path])]);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert_eq!(asked(&app), Some("app.quit"));
        dont_save(&mut app);
        assert!(app.quit_requested);
        apply(&mut app, &egui::Context::default(), &mut requests);
        assert!(app.engine.path.is_none());
        assert!(app.dialogs.open.is_none());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
