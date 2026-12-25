//! A window that can't start, or stops, says why instead of the app quitting silently.
//!
//! Without a usable GPU, graphics driver or desktop (a broken or very old driver, a remote or
//! virtual machine, a program started by a service or a test harness), the window's surface
//! can't be configured and eframe returns an error. SoundCraft used to log it and exit with no
//! window, which looks like "the app doesn't open".
//! The Windows package manager's validation starts installed programs without a desktop, so it
//! rejected every SoundCraft version since 0.11 as an executable error.
//!
//! Now the reason also goes to an error dialog, as FilmCraft does since 0.14.0. The app waits for
//! the dialog to be closed, but only for two minutes (`DIALOG_WAIT`): with no interactive desktop the
//! dialog can't be seen or closed, and the app must still exit. The exit code is the error's
//! either way, so the caller sees the failure.

#[cfg(any(not(target_os = "macos"), test))]
use std::time::Duration;

/// How long the app waits for the error dialog to be closed before it exits anyway. Long enough to
/// read the dialog on a desktop; without one (a service, a scheduled task, an installer's check)
/// nobody can close it, and the app must not wait forever. The log keeps the reason.
#[cfg(not(target_os = "macos"))]
const DIALOG_WAIT: Duration = Duration::from_secs(120);

/// What the dialog and the log say. Any error `run_native` returns lands here. One from the app's
/// own start-up (`AppCreation`, e.g. a `--control` file it can't write) says only that it couldn't
/// start. One from winit, the windowing layer (on Linux, for example, no display session), says
/// the window couldn't start or stopped, without driver advice, which can't help there. Any other
/// comes from graphics, possibly after the window was up, so graphics is named as the likely
/// cause, not the certain one.
pub(crate) fn message(error: &eframe::Error) -> String {
    use soundcraft_ui_egui::localized_format;
    let window = || localized_format!("SoundCraft's window could not start or stopped with an error: {}", error.to_string());
    match error {
        eframe::Error::AppCreation(_) => localized_format!("SoundCraft could not start: {}", error.to_string()),
        eframe::Error::Winit(_) | eframe::Error::WinitEventLoop(_) => window(),
        _ => format!("{}\n\n{}", window(), localized_format!("If this keeps happening, updating the graphics driver often fixes it.")),
    }
}

/// Logs the failure and shows it in a dialog, which the app waits on until the user closes it or
/// `DIALOG_WAIT` passes, in the interface language the user chose (`language`, from the saved settings, which are read before
/// the window starts; the error itself comes from a library and stays in English). Where no dialog
/// can be shown (on Linux, without zenity or a display), the log record is all there is and the
/// process exits at once, as it did before. On macOS the log record is all there is too: rfd's
/// alert needs an AppKit run loop, and once the window's event loop has failed there may be none,
/// so the alert would wait unseen and the app would hang instead of exiting (the launch-profile
/// refusal in `main.rs` keeps macOS to standard error for the same reason).
pub(crate) fn report(error: &eframe::Error, language: soundcraft_ui_egui::localization::Language) {
    let _language = soundcraft_ui_egui::localization::enter(language);
    let message = message(error);
    log::error!("{message}");
    #[cfg(not(target_os = "macos"))]
    {
        let text = message.clone();
        let show = move || {
            let _ = rfd::MessageDialog::new().set_title("SoundCraft").set_description(&text).set_level(rfd::MessageLevel::Error).show();
        };
        match wait_for_dialog(show, DIALOG_WAIT) {
            Dialog::Closed => {}
            Dialog::NotClosed => log::error!(
                "The error dialog was not closed within {} seconds (there may be no desktop to show it on); exiting with the error.",
                DIALOG_WAIT.as_secs()
            ),
            Dialog::NotShown(why) => log::error!("The error dialog could not be shown ({why}); exiting with the error."),
        }
    }
}

/// What became of the dialog.
#[cfg(any(not(target_os = "macos"), test))]
#[derive(Debug, PartialEq, Eq)]
enum Dialog {
    /// Closed in time.
    Closed,
    /// Still up when the wait ran out.
    NotClosed,
    /// Never shown, or gone without being closed, and why: the app need not wait at all.
    NotShown(String),
}

/// Runs `show`, a dialog that returns once it is closed, on its own thread and waits for it at
/// most `wait`. A dialog still up then is left to the process exit, which ends it.
#[cfg(any(not(target_os = "macos"), test))]
fn wait_for_dialog(show: impl FnOnce() + Send + 'static, wait: Duration) -> Dialog {
    let (closed, done) = std::sync::mpsc::channel();
    let started = std::thread::Builder::new().name("start-failure dialog".into()).spawn(move || {
        show();
        let _ = closed.send(());
    });
    outcome(started.map(drop), &done, wait)
}

/// The dialog's fate, given whether its thread `started` and the channel it reports closing on.
#[cfg(any(not(target_os = "macos"), test))]
fn outcome(started: std::io::Result<()>, done: &std::sync::mpsc::Receiver<()>, wait: Duration) -> Dialog {
    if let Err(e) = started {
        return Dialog::NotShown(format!("its thread could not start: {e}"));
    }
    match done.recv_timeout(wait) {
        Ok(()) => Dialog::Closed,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => Dialog::NotClosed,
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Dialog::NotShown("it failed before it was closed".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_or_graphics_error_names_the_driver_as_the_likely_fix() {
        let text = message(&eframe::Error::Wgpu(eframe::egui_wgpu::WgpuError::NoSurfaceFormatsAvailable));
        assert!(text.starts_with("SoundCraft's window could not start or stopped"), "{text}");
        assert!(text.contains("no valid format for the surface"), "{text}");
        assert!(text.contains("graphics driver"), "{text}");
    }

    /// winit is a direct dependency only on Linux and the BSDs, so only there can a test name its
    /// error; the match arm itself compiles everywhere.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn a_windowing_error_does_not_blame_the_graphics_driver() {
        let text = message(&eframe::Error::WinitEventLoop(winit::error::EventLoopError::RecreationAttempt));
        assert!(text.starts_with("SoundCraft's window could not start or stopped"), "{text}");
        assert!(!text.contains("graphics"), "{text}");
    }

    /// A dialog nobody can close (no desktop to show it on) does not keep the app from exiting.
    #[test]
    fn a_dialog_nobody_closes_does_not_hold_the_app() {
        let (keep_open, open) = std::sync::mpsc::channel::<()>();
        let shown = wait_for_dialog(
            move || {
                let _ = open.recv();
            },
            Duration::from_millis(50),
        );
        assert_eq!(shown, Dialog::NotClosed);
        drop(keep_open);
    }

    #[test]
    fn a_closed_dialog_ends_the_wait() {
        assert_eq!(wait_for_dialog(|| {}, Duration::from_secs(60)), Dialog::Closed);
    }

    /// A dialog thread that can't start is reported as not shown, at once, not as a dialog left open.
    #[test]
    fn a_dialog_thread_that_cannot_start_is_not_a_timeout() {
        let (_keep, done) = std::sync::mpsc::channel::<()>();
        let shown = outcome(Err(std::io::Error::other("no threads left")), &done, Duration::from_secs(60));
        assert!(matches!(&shown, Dialog::NotShown(why) if why.contains("no threads left")), "{shown:?}");
    }

    /// A dialog thread that ends without the dialog being closed (it failed) doesn't count as a timeout either.
    #[test]
    fn a_dialog_that_fails_is_not_a_timeout() {
        let (gone, done) = std::sync::mpsc::channel::<()>();
        drop(gone);
        assert!(matches!(outcome(Ok(()), &done, Duration::from_secs(60)), Dialog::NotShown(_)));
    }

    #[test]
    fn an_app_start_up_error_does_not_blame_the_graphics() {
        let text = message(&eframe::Error::AppCreation("can't write the control file".into()));
        assert!(text.starts_with("SoundCraft could not start"), "{text}");
        assert!(text.contains("can't write the control file"), "{text}");
        assert!(!text.contains("graphics"), "{text}");
    }
}
