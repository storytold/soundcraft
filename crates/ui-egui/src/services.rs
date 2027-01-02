use std::path::{Path, PathBuf};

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
    /// Opens the system's MIDI studio setup, where MIDI devices are named (macOS: Audio MIDI Setup,
    /// Pro Tools Reference Guide p.196). Returns the name of what it opened. Absent where the system
    /// has none.
    pub open_midi_studio: Option<OpenMidiStudioFn>,
    /// The system's name for a viewport's open window (an `HWND`, or an X11 window id), for a hosted plugin's
    /// editor to go inside ([`soundcraft_dsp::Dock`]). Absent where one window can't go inside another.
    pub native_window: Option<NativeWindowFn>,
    /// The app binary's last step as the app leaves, run once at the end of its `on_exit`. On
    /// macOS every quit ends the process inside AppKit's terminate, after eframe's `on_exit`, so
    /// code after `eframe::run_native` never runs there.
    pub at_exit: Option<AtExitFn>,
    /// Lists the templates in a folder for New Session, off the UI thread; absent, the engine's `session.templates`
    /// does. Tests use it to hold a listing back.
    pub list_templates: Option<ListTemplatesFn>,
}

/// Opens the system's MIDI studio setup ([`Services::open_midi_studio`]).
pub type OpenMidiStudioFn = Box<dyn Fn() -> Result<String, MidiStudioError>>;

/// Why the system's MIDI studio setup did not open.
#[derive(Debug)]
pub enum MidiStudioError {
    /// The program that opens it could not run.
    Launch(std::io::Error),
    /// The program ran and exited with a failure status.
    Exited(std::process::ExitStatus),
}

impl std::fmt::Display for MidiStudioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Launch(error) => error.fmt(f),
            Self::Exited(status) => write!(f, "open exited with {status}"),
        }
    }
}

impl std::error::Error for MidiStudioError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Launch(error) => Some(error),
            Self::Exited(_) => None,
        }
    }
}

impl From<std::io::Error> for MidiStudioError {
    fn from(error: std::io::Error) -> Self {
        Self::Launch(error)
    }
}

/// Finds a viewport's window ([`Services::native_window`]).
pub type NativeWindowFn = Box<dyn Fn(egui::ViewportId) -> Option<usize>>;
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
