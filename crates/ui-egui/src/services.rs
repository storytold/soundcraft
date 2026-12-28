use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError};

/// A file dialog to show: [`Services::ask`].
#[derive(Clone, Debug)]
pub enum Pick {
    /// The purpose (a command id).
    Open(String),
    /// Like `Open`, with the caller's own extensions (a plugin preset: they depend on the plugin's format).
    OpenWith(String, Vec<&'static str>),
    /// Like `Open`, but the user may select several files (Import Audio).
    OpenMany(String),
    /// The purpose and the file to start from.
    Save(String, PathBuf),
    /// The folder to start in.
    Folder(PathBuf),
}

/// Shows a file dialog without waiting for it → the receiver of the paths picked (empty: cancelled).
/// `None` when no dialog could be shown.
pub type StartPick = Box<dyn Fn(Pick) -> Option<Receiver<Vec<PathBuf>>>>;

/// Host services (file dialogs) injected by the app; absent in tests and on the web. They return
/// paths as picked: the caller converts one to text where a command takes it ([`crate::dialogs::unicode`]).
#[derive(Default)]
pub struct Services {
    pub pick_open: Option<Box<dyn Fn(&str, &[&str]) -> Option<PathBuf>>>,
    /// Like `pick_open`, but the user may select several files (Import Audio). Empty when cancelled.
    pub pick_open_many: Option<Box<dyn Fn(&str) -> Vec<PathBuf>>>,
    /// The purpose and the file to start from.
    pub pick_save: Option<Box<dyn Fn(&str, &Path) -> Option<PathBuf>>>,
    /// The folder to start in.
    pub pick_folder: Option<Box<dyn Fn(&Path) -> Option<PathBuf>>>,
    /// Where set, [`Self::ask`] shows dialogs with this and the answer arrives in a later frame.
    /// macOS needs it: a panel run modally inside the window's event handler gets the window events
    /// of its own resizing sent back into that handler, and winit aborts the app.
    pub start_pick: Option<StartPick>,
    /// (Hosts leave the next two to `..Default::default()`.) The dialog that is open, with the tag of what asked for it.
    pub pending: Option<(String, Receiver<Vec<PathBuf>>)>,
    /// The paths picked, for the `tag` that asked for them to [`Self::take`].
    pub picked: Option<(String, Vec<PathBuf>)>,
    /// A dialog that could not be shown; the app moves it to the status line.
    pub error: Option<String>,
    /// The app binary's last step as the app leaves, run once at the end of its `on_exit`. On
    /// macOS every quit ends the process inside AppKit's terminate, after eframe's `on_exit`, so
    /// code after `eframe::run_native` never runs there.
    pub at_exit: Option<AtExitFn>,
    /// Lists the templates in a folder for New Session, off the UI thread; absent, the engine's `session.templates`
    /// does. Tests use it to hold a listing back.
    pub list_templates: Option<ListTemplatesFn>,
}

/// Runs once when the app leaves ([`Services::at_exit`]).
pub type AtExitFn = Box<dyn FnOnce()>;
/// The folder's templates as `session.templates` lists them, or why the folder could not be read
/// ([`Services::list_templates`]).
pub type ListTemplatesFn = std::sync::Arc<dyn Fn(&str) -> Result<Vec<serde_json::Value>, String> + Send + Sync>;

impl Services {
    /// Run [`Services::at_exit`] at most once: a second exit, or a hook that already ran from the
    /// app's own exit path, does nothing.
    pub fn run_exit_hook(&mut self) {
        if let Some(at_exit) = self.at_exit.take() {
            at_exit();
        }
    }
}

impl Services {
    /// Shows `pick` for `tag` (one dialog at a time). The path picked is then [`Self::take`]n with
    /// the same tag: at once with the blocking pickers, in a later frame with `start_pick`.
    pub fn ask(&mut self, tag: &str, pick: Pick) {
        if self.pending.is_some() {
            return;
        }
        // A path nobody took must not answer this request.
        self.picked = None;
        if let Some(start) = &self.start_pick {
            match start(pick) {
                Some(answer) => self.pending = Some((tag.to_string(), answer)),
                // No blocking fallback: on macOS that is what crashed
                None => self.error = Some("The file dialog could not be shown".into()),
            }
            return;
        }
        let paths = match &pick {
            Pick::Open(purpose) => self.pick_open.as_ref().and_then(|f| f(purpose, &[])).into_iter().collect(),
            Pick::OpenWith(purpose, exts) => self.pick_open.as_ref().and_then(|f| f(purpose, exts)).into_iter().collect(),
            Pick::OpenMany(purpose) => self.pick_open_many.as_ref().map(|f| f(purpose)).unwrap_or_default(),
            Pick::Save(purpose, start) => self.pick_save.as_ref().and_then(|f| f(purpose, start)).into_iter().collect(),
            Pick::Folder(start) => self.pick_folder.as_ref().and_then(|f| f(start)).into_iter().collect(),
        };
        self.answer(tag.to_string(), paths);
    }

    /// Collects the answer of the open dialog, once it has one.
    pub fn poll(&mut self) {
        let Some((tag, answer)) = &self.pending else { return };
        match answer.try_recv() {
            Err(TryRecvError::Empty) => {}
            Ok(paths) => {
                let tag = tag.clone();
                self.answer(tag, paths);
                self.pending = None;
            }
            Err(TryRecvError::Disconnected) => self.pending = None,
        }
    }

    /// Forgets what `tag` asked for: its open dialog's answer, or a path it never took, is dropped.
    pub fn discard(&mut self, tag: &str) {
        if let Some((t, _)) = self.pending.as_mut().filter(|(t, _)| t == tag) {
            t.clear();
        }
        if self.picked.as_ref().is_some_and(|(t, _)| t == tag) {
            self.picked = None;
        }
    }

    fn answer(&mut self, tag: String, paths: Vec<PathBuf>) {
        self.picked = Some((tag, paths)).filter(|(_, p)| !p.is_empty());
    }

    /// The path picked for `tag`, once.
    pub fn take(&mut self, tag: &str) -> Option<PathBuf> {
        self.take_many(tag).into_iter().next()
    }

    /// The paths picked for `tag` ([`Pick::OpenMany`]), once.
    pub fn take_many(&mut self, tag: &str) -> Vec<PathBuf> {
        if self.picked.as_ref().is_some_and(|(t, _)| t == tag) { self.picked.take().map(|(_, p)| p).unwrap_or_default() } else { Vec::new() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use std::rc::Rc;
    use std::sync::mpsc;

    /// With `start_pick` (macOS sheets) the blocking pickers are never called, and the path is taken
    /// only once the dialog has answered.
    #[test]
    fn a_sheet_answers_later_and_never_blocks() {
        let blocked = Rc::new(Cell::new(false));
        let b = Rc::clone(&blocked);
        let (tx, rx) = mpsc::channel();
        let rx = Rc::new(Cell::new(Some(rx)));
        let mut services = Services {
            pick_open: Some(Box::new(move |_, _| {
                b.set(true);
                None
            })),
            start_pick: Some(Box::new(move |_| rx.take())),
            ..Default::default()
        };
        services.ask("a", Pick::Open("session.open".into()));
        services.ask("b", Pick::Open("session.open".into()));
        services.poll();
        assert_eq!(services.take("a"), None, "no answer yet");
        tx.send(vec![PathBuf::from("/tmp/x.scraft")]).unwrap();
        services.poll();
        assert_eq!(services.take("b"), None, "another tag's answer is not taken");
        assert_eq!(services.take("a"), Some(PathBuf::from("/tmp/x.scraft")));
        assert_eq!(services.take("a"), None, "taken once");
        assert!(!blocked.get(), "the blocking picker was never called");
        services.picked = Some(("a".into(), vec![PathBuf::from("/tmp/old")]));
        services.ask("a", Pick::Open("session.open".into()));
        assert_eq!(services.take("a"), None, "a new request drops an untaken path");
    }

    /// A closed prompt's answer is dropped, an open one's kept.
    #[test]
    fn discard_drops_a_dialogs_answer_and_a_failed_start_is_reported() {
        let (tx, rx) = mpsc::channel();
        let rx = Rc::new(Cell::new(Some(rx)));
        let mut services = Services { start_pick: Some(Box::new(move |_| rx.take())), ..Default::default() };
        services.ask("prompt", Pick::Open("session.open".into()));
        services.discard("prompt");
        tx.send(vec![PathBuf::from("/tmp/x")]).unwrap();
        services.poll();
        assert_eq!(services.take("prompt"), None);
        services.ask("again", Pick::Open("session.open".into()));
        assert!(services.error.is_some(), "the slot was used up, start returns None");
    }

    /// Without `start_pick` the blocking picker answers at once.
    #[test]
    fn the_blocking_picker_answers_at_once() {
        let mut services = Services { pick_folder: Some(Box::new(|_| Some(PathBuf::from("/tmp")))), ..Default::default() };
        services.ask("dir", Pick::Folder(PathBuf::from("/")));
        assert_eq!(services.take("dir"), Some(PathBuf::from("/tmp")));
    }

    /// A caller's own extensions reach the picker.
    #[test]
    fn the_callers_extensions_reach_the_picker() {
        let mut services = Services { pick_open: Some(Box::new(|_, exts| Some(PathBuf::from(exts.join("+"))))), ..Default::default() };
        services.ask("preset", Pick::OpenWith("mix.load_plugin_preset".into(), vec!["vstpreset"]));
        assert_eq!(services.take("preset"), Some(PathBuf::from("vstpreset")));
    }

    /// A cancelled or abandoned sheet frees the slot for the next dialog.
    #[test]
    fn a_cancelled_or_dropped_sheet_does_not_block_later_dialogs() {
        let (tx, rx) = mpsc::channel();
        let rx = Rc::new(Cell::new(Some(rx)));
        let mut services = Services { start_pick: Some(Box::new(move |_| rx.take())), ..Default::default() };
        services.ask("a", Pick::Open("session.open".into()));
        tx.send(Vec::new()).unwrap();
        services.poll();
        assert!(services.pending.is_none() && services.take("a").is_none(), "cancel answers nothing");

        let (tx, rx) = mpsc::channel::<Vec<PathBuf>>();
        let rx = Rc::new(Cell::new(Some(rx)));
        services.start_pick = Some(Box::new(move |_| rx.take()));
        services.ask("b", Pick::Open("session.open".into()));
        drop(tx);
        services.poll();
        assert!(services.pending.is_none(), "a dropped sheet frees the slot");

        let (tx, rx) = mpsc::channel();
        let rx = Rc::new(Cell::new(Some(rx)));
        services.start_pick = Some(Box::new(move |_| rx.take()));
        services.ask("c", Pick::Open("session.open".into()));
        tx.send(vec![PathBuf::from("/tmp/c")]).unwrap();
        services.poll();
        assert_eq!(services.take("c"), Some(PathBuf::from("/tmp/c")));
    }

    /// A sheet that cannot start leaves nothing pending and never falls back to the blocking picker.
    #[test]
    fn a_sheet_that_cannot_start_does_not_block() {
        let blocked = Rc::new(Cell::new(false));
        let b = Rc::clone(&blocked);
        let mut services = Services {
            pick_open: Some(Box::new(move |_, _| {
                b.set(true);
                None
            })),
            start_pick: Some(Box::new(|_| None)),
            ..Default::default()
        };
        services.ask("a", Pick::Open("session.open".into()));
        assert!(services.pending.is_none() && services.take("a").is_none());
        assert!(!blocked.get());
        services.ask("a", Pick::Open("session.open".into()));
        assert!(services.pending.is_none(), "a retry is possible");
    }

    /// Several files picked in one sheet are taken together.
    #[test]
    fn several_files_are_taken_together() {
        let (tx, rx) = mpsc::channel();
        let rx = Rc::new(Cell::new(Some(rx)));
        let mut services = Services { start_pick: Some(Box::new(move |_| rx.take())), ..Default::default() };
        services.ask("prompt", Pick::OpenMany("file.import_audio".into()));
        tx.send(vec![PathBuf::from("/tmp/a.wav"), PathBuf::from("/tmp/b.wav")]).unwrap();
        services.poll();
        assert_eq!(services.take_many("prompt"), vec![PathBuf::from("/tmp/a.wav"), PathBuf::from("/tmp/b.wav")]);
        assert!(services.take_many("prompt").is_empty(), "taken once");
    }
}
