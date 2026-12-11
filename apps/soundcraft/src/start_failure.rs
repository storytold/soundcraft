//! A window that can't start, or stops, says why instead of the app quitting silently.
//!
//! Without a usable GPU, graphics driver or desktop (a broken or very old driver, a remote or
//! virtual machine, a program started by a service or a test harness), the window's surface
//! can't be configured and eframe returns an error. SoundCraft used to log it and exit with no
//! window, which looks like "the app doesn't open".
//! The Windows package manager's validation starts installed programs without a desktop, so it
//! rejected every SoundCraft version since 0.11 as an executable error.
//!
//! Now the reason also goes to an error dialog, as FilmCraft does since 0.14.0. The dialog keeps
//! the process alive until it is dismissed; the exit code afterwards is still the error's.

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

/// Logs the failure and shows it in a dialog, which stays until the user closes it, in the
/// interface language the user chose (`language`, from the saved settings, which are read before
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
    let _ = rfd::MessageDialog::new().set_title("SoundCraft").set_description(&message).set_level(rfd::MessageLevel::Error).show();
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

    #[test]
    fn an_app_start_up_error_does_not_blame_the_graphics() {
        let text = message(&eframe::Error::AppCreation("can't write the control file".into()));
        assert!(text.starts_with("SoundCraft could not start"), "{text}");
        assert!(text.contains("can't write the control file"), "{text}");
        assert!(!text.contains("graphics"), "{text}");
    }
}
