//! SoundCraft desktop app.
//!
//! Usage: `soundcraft [--demo] [--control <port>] [--no-audio] [session.scraft | audio files…]`; `soundcraft --help` lists the flags and `SOUNDCRAFT_CONTROL_PORT`.
//!
//! `--control <port>` (or `SOUNDCRAFT_CONTROL_PORT`) starts a localhost JSON-lines control server
//! (`0` picks a free port and prints it): `{"id":1,"method":"ui.inspect","params":{}}` →
//! `{"id":1,"ok":true,"result":…}`. See `soundcraft_ui_egui::control` for the methods.
//!
//! `log` records go to standard error and `<settings dir>/logs/soundcraft.log` (`RUST_LOG` sets the
//! levels); see [`logging`].
#![cfg_attr(all(target_os = "windows", not(debug_assertions)), windows_subsystem = "windows")]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

#[cfg(test)]
mod build_channel;
mod build_flavor;
mod config;
mod control_server;
mod env;
mod gpu_recovery;
#[cfg(any(target_os = "windows", test))]
mod graphics;
mod launch_args;
mod launch_profile;
mod logging;
#[cfg(target_os = "macos")]
mod native_menu;
mod nightly_session;
mod process_identity;
mod switch;

use env::Env;
use soundcraft_engine::Engine;
use soundcraft_ui_egui::{GraphicsRestartSave, Services, SoundApp, UiState, dialogs, os_window};
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// The session and engine live outside any one eframe window, so closing a window after a graphics
/// device loss does not close the document or stop playback.
type SharedApp = Rc<RefCell<Option<SoundApp>>>;

struct App {
    app: SharedApp,
    logger: Option<&'static logging::AppLogger>,
    env: Env,
    gpu: gpu_recovery::Watch,
    #[cfg(target_os = "macos")]
    menu: Option<native_menu::NativeMenu>,
}

/// Sends the title only when it changes, remembered here as X11 and Wayland can't read it back.
fn set_title(ctx: &egui::Context, title: String) {
    let id = egui::Id::unique("window_title");
    if ctx.data(|d| d.get_temp::<String>(id)).as_deref() != Some(title.as_str()) {
        ctx.data_mut(|d| d.insert_temp(id, title.clone()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }
}

impl eframe::App for App {
    /// Per-frame app logic: report audio-thread logs, run the shared app logic with the macOS menu driven around it,
    /// then handle dropped paths, quit/close requests, window geometry, recent-list persistence and the window title.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // What the realtime audio thread logged is written here, off that thread.
        if let Some(logger) = self.logger {
            logger.report_audio_thread();
        }
        if self.gpu.is_lost() {
            // No drawing on the dead device: save what can be saved, close plugin editor windows,
            // and close this window without the unsaved-changes close guard. The outer shell recreates it.
            if self.gpu.begin_close() {
                log::error!("{}", self.gpu.detail());
                if let Some(app) = self.app.borrow_mut().as_mut() {
                    let saved = app.prepare_graphics_restart();
                    if saved == GraphicsRestartSave::Written
                        && let Some(file) = app.latest_autosave()
                        && let Some(dir) = file.parent()
                    {
                        self.gpu.set_autosave_dir(dir.to_path_buf());
                    }
                    let key = match saved {
                        GraphicsRestartSave::Written => {
                            "The graphics device was reset. Your changes were autosaved; SoundCraft is reopening its window."
                        }
                        GraphicsRestartSave::NoChanges => "The graphics device was reset. SoundCraft is reopening its window.",
                        GraphicsRestartSave::Unavailable | GraphicsRestartSave::Failed => {
                            "The graphics device was reset. SoundCraft is reopening its window, but the latest changes could not be autosaved."
                        }
                    };
                    app.ui.status = app.ui.language.text(key).to_owned();
                }
            }
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            ctx.request_repaint();
            return;
        }

        let mut shared = self.app.borrow_mut();
        let Some(app) = shared.as_mut() else { return };
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.menu {
            menu.process(app);
        }
        app.guarded(|app| app.logic(ctx));
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.menu {
            menu.sync(app);
        }
        // Files dropped on the window: audio on an instrument track or a Sampler window loads
        // the sampler; otherwise sessions open and audio/MIDI import.
        for f in app.take_dropped_files() {
            if !f.path().as_os_str().is_empty() {
                dialogs::open_path(app, f.path());
            }
        }
        if app.quit_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        soundcraft_ui_egui::fit_window_to_screen(ctx);
        let (inner, maximized) = ctx.input(|i| (i.viewport().inner_rect, i.viewport().maximized.unwrap_or(false)));
        app.ui.window_maximized = maximized;
        if let Some(r) = inner.filter(|_| !maximized) {
            app.ui.window_size = (r.size() * ctx.zoom_factor()).round().into();
        }
        app.ui.ui_scale = app.extra.ui_scale;
        // Saved now rather than at exit: the recent list matters most after a crash.
        if app.take_recent_changed() {
            save_prefs(&self.env, &app.ui);
        }
        // With the system menu bar there is no egui bar showing the window and dirty state, so the
        // title carries them; elsewhere the egui menu bar already does.
        let app_name = os_window::name_for(os_window::identity());
        let document = (app.engine.session().name.as_str(), app.engine.is_dirty());
        let title = if app.native_menu_bar {
            let section = if app.ui.window == soundcraft_ui_egui::MainWindow::Edit { "Edit" } else { "Mix" };
            soundcraft_ui_egui::os_title_with_section(app_name, Some(document), section)
        } else {
            soundcraft_ui_egui::os_title(app_name, Some(document.0))
        };
        set_title(ctx, title);
        // Last: the runtime's close path, which asks about unsaved changes before the window closes.
        app.close_path(ctx);
    }
    /// Forward raw input to the shared app hook so scripted gestures and host-key protection behave like the desktop
    /// shell.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        if let Some(app) = self.app.borrow_mut().as_mut() {
            app.raw_input_hook(ctx, raw);
            app.before_input(ctx);
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        soundcraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        // The close requested from `logic` cannot take effect before this paint, so the lost-device
        // frame must stay empty: egui-wgpu panics when asked to stage real geometry on a dead device.
        if self.gpu.is_lost() {
            return;
        }
        if let Some(app) = self.app.borrow_mut().as_mut() {
            app.guarded(|app| app.ui(ui));
        }
    }
    fn on_exit(&mut self) {
        let recovering = self.gpu.is_lost();
        if let Some(app) = self.app.borrow_mut().as_mut() {
            // A recovery close is not the end of the session: the autosave folder stays locked by
            // this process, plugin hosting stays up, and no update or exit hook runs yet.
            if !recovering {
                self.gpu.disarm();
                app.close_autosave();
            }
            save_prefs(&self.env, &app.ui);
            if let Some(logger) = self.logger {
                logger.report_audio_thread();
            }
            if !recovering {
                // The system Quit (⌘Q) ends the process from inside the event loop, so `run_native` never
                // returns: release the player's plugin instances and shut plugin hosting down here, and
                // start the helper of an update that waits for the app to close.
                app.player = None;
                soundcraft_engine::shutdown_plugin_hosts();
                app.start_pending_update();
                // The binary's last step: on Nightly, finishing the session-health record. macOS ends the
                // process from inside AppKit's terminate, so this is that channel's only exit path.
                app.services.run_exit_hook();
            }
        }
    }
}

fn prefs_path(env: &Env) -> Option<std::path::PathBuf> {
    env.config_dir.as_ref().map(|b| b.join("ui.json"))
}

/// Runs without preferences (`SOUNDCRAFT_NO_PREFS`, agents' test runs) neither read nor write them.
fn load_prefs(env: &Env) -> Option<UiState> {
    if !env.prefs_enabled() {
        return None;
    }
    let path = prefs_path(env)?;
    match config::load_ui(&path) {
        Ok(state) => state,
        Err(error) => {
            log::warn!("{error}");
            None
        }
    }
}

fn save_prefs(env: &Env, ui: &UiState) {
    if !env.prefs_enabled() {
        return;
    }
    if let Some(path) = prefs_path(env)
        && let Err(error) = config::save_ui(&path, ui)
    {
        log::warn!("{error}");
    }
}

fn services() -> Services {
    Services {
        pick_open: Some(Box::new(|purpose: &str, _exts: &[&str]| {
            let d = rfd::FileDialog::new();
            let d = match purpose {
                "session.open" => d.add_filter("SoundCraft Session", &["scraft"]),
                "file.import_aaf" => d.add_filter("AAF session data", &["aaf"]),
                "file.import_midi" => d.add_filter("MIDI", &["mid", "midi", "smf"]),
                _ => d.add_filter("Audio", craft_audio::DECODE_EXTENSIONS),
            };
            d.pick_file()
        })),
        pick_open_many: Some(Box::new(|_purpose: &str| {
            rfd::FileDialog::new().add_filter("Audio", craft_audio::DECODE_EXTENSIONS).pick_files().unwrap_or_default()
        })),
        pick_save: Some(Box::new(|purpose: &str, path: &std::path::Path| {
            let mut d = match purpose {
                "file.bounce_mix" => rfd::FileDialog::new().add_filter("Audio", craft_audio::ENCODE_EXTENSIONS),
                _ => rfd::FileDialog::new().add_filter("SoundCraft Session", &["scraft"]),
            };
            if let Some(dir) = path.parent().filter(|dir| dir.is_dir()) {
                d = d.set_directory(dir);
            }
            if let Some(n) = path.file_name().and_then(std::ffi::OsStr::to_str) {
                d = d.set_file_name(n);
            }
            d.save_file()
        })),
        pick_folder: Some(Box::new(|start: &std::path::Path| rfd::FileDialog::new().set_directory(start).pick_folder())),
        ..Services::default()
    }
}

/// The window, Dock, taskbar and Alt-Tab icon. macOS gets Apple's icon grid (transparent margin);
/// elsewhere the full tile. Regenerate with `packaging/icons.sh`.
fn app_icon() -> Option<egui::IconData> {
    let nightly = build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1;
    #[cfg(target_os = "macos")]
    let png: &[u8] = if nightly {
        include_bytes!("../../../assets/app-icon/soundcraft-nightly-macos-512.png")
    } else {
        include_bytes!("../../../assets/app-icon/soundcraft-macos-512.png")
    };
    #[cfg(not(target_os = "macos"))]
    let png: &[u8] = if nightly {
        include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.soundcraft-nightly.png")
    } else {
        include_bytes!("../../../assets/app-icon/hicolor/256x256/apps/ai.storyteller.soundcraft.png")
    };
    eframe::icon_data::from_png_bytes(png).map_err(|e| log::warn!("app icon: {e}")).ok()
}

/// Set the immutable Windows AUMID for the Nightly flavor before any window or COM service.
fn initialize_nightly_process_identity() -> Result<(), process_identity::IdentityError> {
    process_identity::initialize(
        build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1,
        os_window::id_for(os_window::LaunchIdentity::NightlyV1),
    )
}

/// Whether a refusal may also open a native message box. Standard error always carries the reason;
/// this only adds a box where one renders without the app's event loop. Never on macOS: rfd's alert
/// there needs the AppKit run loop this start has not reached, so a refused nightly launch hung in
/// an invisible modal instead of exiting (GridCraft Mac smoke, 2026-11-26).
fn refusal_dialog(flavor: build_flavor::BuildFlavor, desktop_session: bool, macos: bool) -> bool {
    build_flavor::needs_native_error(flavor, desktop_session) && !macos
}

/// Report a refused launch profile on standard error, and in a dialog on a Windows or X11/Wayland
/// desktop session: a Nightly build started from a file manager has no console to read. macOS keeps
/// the console line, because a modal before its event loop never appears.
fn report_launch_profile_error(error: &str) {
    eprintln!("SoundCraft launch profile: {error}");
    let desktop_session = cfg!(windows)
        || cfg!(target_os = "macos")
        || (cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].into_iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty())));
    if refusal_dialog(build_flavor::COMPILED, desktop_session, cfg!(target_os = "macos")) {
        if let Err(error) = initialize_nightly_process_identity() {
            eprintln!("SoundCraft launch profile: {error}");
            return;
        }
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        let _ = rfd::MessageDialog::new()
            .set_title("SoundCraft Nightly")
            .set_description(error)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

/// Select the immutable launch profile before any start-up service or side effect. `None` means
/// this process is done: a version query already answered, or a refused profile (exit status 2).
fn prepare_launch() -> Option<Vec<std::ffi::OsString>> {
    // The trusted Launcher protocol is decided before the logger, updates, fonts or saved state.
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    // Plain `--version` / `-V` on Nightly: answered before canonical root resolution, validation,
    // process identity, IPC or any window, even in environments without HOME/LOCALAPPDATA.
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && build_flavor::version_query(&argv) {
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "SoundCraft {}", build_flavor::version(build_flavor::COMPILED, env!("SOUNDCRAFT_BUILT_VERSION")));
        return None;
    }
    let early = launch_profile::prepare(argv).unwrap_or_else(|error| {
        report_launch_profile_error(&error.to_string());
        std::process::exit(2)
    });
    // Launcher's `--launch-profile nightly-v1 --profile-root <dir> [--] --version`:
    // `craft_nightly::prepare_launch` skips root validation and profile installation for version queries.
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && early.is_version_query() {
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "SoundCraft {}", build_flavor::version(build_flavor::COMPILED, env!("SOUNDCRAFT_BUILT_VERSION")));
        return None;
    }
    if let Err(error) = initialize_nightly_process_identity() {
        report_launch_profile_error(&error.to_string());
        std::process::exit(2);
    }
    let identity = if early.profile.is_nightly() { os_window::LaunchIdentity::NightlyV1 } else { os_window::LaunchIdentity::Stable };
    if let Err(error) = os_window::select_identity(identity) {
        report_launch_profile_error(&error);
        std::process::exit(2);
    }
    Some(early.passthrough_args)
}

/// Everything consumed creating the session app the first time. Later graphics restarts reuse the
/// app itself; only the window, egui-wgpu painter and wgpu device are new.
struct Startup {
    engine: Engine,
    prefs: UiState,
    files: Vec<PathBuf>,
    no_audio: bool,
    control_port: Option<u16>,
    recover_autosave: Option<PathBuf>,
}

/// Window options for one eframe run. They are rebuilt after a graphics restart because the shared
/// app's live window state may be newer than the preferences read at process start.
fn native_options(window_size: [f32; 2], maximized: bool, _forced_x11: bool) -> eframe::NativeOptions {
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(os_window::name_for(os_window::identity()))
            .with_inner_size(sane_window_size(window_size))
            .with_maximized(maximized)
            .with_min_inner_size([960.0, 600.0])
            .with_drag_and_drop(true)
            .with_app_id(os_window::app_id()),
        ..Default::default()
    };
    if let Some(icon) = app_icon() {
        options.viewport = options.viewport.with_icon(icon);
    }
    // Before eframe creates the wgpu instance: default Windows to DirectX 12 with FXC (see graphics.rs).
    #[cfg(target_os = "windows")]
    graphics::configure(&mut options, eframe::wgpu::Backends::from_env(), eframe::wgpu::Dx12Compiler::from_env());
    #[cfg(all(unix, not(target_os = "macos")))]
    if _forced_x11 {
        options.event_loop_builder = Some(Box::new(|b| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            b.with_x11();
        }));
    }
    options
}

/// The final process cleanup after recovery has decided not to open another window in this
/// process. This is the normal `App::on_exit` cleanup, delayed because recovery closes are not exits.
fn finish_after_recovery(shared: &SharedApp, env: &Env, logger: Option<&'static logging::AppLogger>) {
    if let Some(app) = shared.borrow_mut().as_mut() {
        app.close_autosave();
        save_prefs(env, &app.ui);
        if let Some(logger) = logger {
            logger.report_audio_thread();
        }
        app.player = None;
        soundcraft_engine::shutdown_plugin_hosts();
        app.start_pending_update();
        app.services.run_exit_hook();
    }
}

fn recovery_text(shared: &SharedApp, key: &str) -> String {
    shared.borrow().as_ref().map_or_else(|| key.to_owned(), |app| app.ui.language.text(key).to_owned())
}

fn graphics_error(message: String) -> eframe::Error {
    eframe::Error::AppCreation(Box::new(std::io::Error::other(message)))
}

/// Report a terminal graphics failure. There may be no usable graphics device left to draw an
/// in-window error, so this is stderr plus a native box where one can be shown without the app loop.
fn report_graphics_failure(message: &str) {
    eprintln!("SoundCraft graphics: {message}");
    log::error!("{message}");
    let desktop_session = cfg!(windows)
        || (cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].into_iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty())));
    if desktop_session {
        #[cfg(any(windows, target_os = "linux"))]
        let _ = rfd::MessageDialog::new()
            .set_title("SoundCraft")
            .set_description(message)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

const RECOVERY_RELAUNCH_FAILED: &str = "SoundCraft could not reopen its window after the graphics device was lost. Unsaved changes were autosaved when possible and will be offered for recovery the next time SoundCraft starts.";
const RECOVERY_REPEATED_LOSS: &str = "SoundCraft's graphics device was lost repeatedly, so SoundCraft must close. Unsaved changes were autosaved when possible and will be offered for recovery the next time SoundCraft starts.";
const RECOVERY_RECREATE_FAILED: &str = "SoundCraft could not recreate its graphics device, so SoundCraft must close. Unsaved changes were autosaved when possible and will be offered for recovery the next time SoundCraft starts.";

/// The user-facing terminal graphics failure, translated when the session app is still there.
fn graphics_terminal_error(shared: &SharedApp, key: &str) -> eframe::Error {
    let message = recovery_text(shared, key);
    report_graphics_failure(&message);
    graphics_error(message)
}

/// Finish this process after its recovery decision: either a replacement process carries the
/// autosave on, or this process reports why no further window opens.
fn relaunch_recovery_process(
    shared: &SharedApp,
    env: &Env,
    logger: Option<&'static logging::AppLogger>,
    arguments: &[OsString],
    autosave_dir: Option<&std::path::Path>,
    relaunch_key: &str,
) -> eframe::Result {
    finish_after_recovery(shared, env, logger);
    log::warn!("starting a replacement process for the graphics-device recovery");
    match relaunch_after_gpu_loss(arguments, autosave_dir) {
        Ok(()) => Ok(()),
        Err(error) => {
            log::error!("graphics-recovery relaunch failed: {error}");
            Err(graphics_terminal_error(shared, relaunch_key))
        }
    }
}

fn flag(arg: &OsString, name: &str) -> bool {
    arg.to_str() == Some(name)
}

fn flag_with_value(arg: &OsString, name: &str) -> bool {
    arg.to_str().is_some_and(|arg| arg.starts_with(&format!("{name}=")))
}

/// Arguments for the one process fallback. Internal recovery and simulation flags are replaced,
/// never duplicated; everything after `--` remains a file name even when it looks like one.
fn relaunch_arguments(arguments: &[OsString], autosave_dir: Option<&std::path::Path>) -> Vec<OsString> {
    let mut out = vec![OsString::from("--gpu-restarted")];
    if let Some(dir) = autosave_dir {
        out.push(OsString::from("--gpu-recover"));
        out.push(dir.as_os_str().to_os_string());
    }
    let mut options = true;
    let mut skip_value = false;
    for arg in arguments {
        if skip_value {
            skip_value = false;
            continue;
        }
        if options && flag(arg, "--") {
            options = false;
            out.push(arg.clone());
            continue;
        }
        if options {
            if flag(arg, "--gpu-restarted") {
                continue;
            }
            if flag(arg, "--gpu-recover") || flag(arg, "--simulate-device-loss") {
                skip_value = true;
                continue;
            }
            if flag_with_value(arg, "--gpu-recover") || flag_with_value(arg, "--simulate-device-loss") {
                continue;
            }
        }
        out.push(arg.clone());
    }
    out
}

/// The replacement process's full arguments. A Nightly profile header must stay first in the
/// process command line; the internal recovery flags are application arguments after its `--`.
fn recovery_process_arguments(
    profile_root: Option<&std::path::Path>,
    arguments: &[OsString],
    autosave_dir: Option<&std::path::Path>,
) -> Vec<OsString> {
    let args = relaunch_arguments(arguments, autosave_dir);
    match profile_root {
        Some(root) => craft_nightly::launch_arguments(root, &args),
        None => args,
    }
}

/// Start the process fallback for a graphics device this process could not recreate.
fn relaunch_after_gpu_loss(arguments: &[OsString], autosave_dir: Option<&std::path::Path>) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|error| format!("the current executable is unavailable: {error}"))?;
    let args = recovery_process_arguments(launch_profile::current().root(), arguments, autosave_dir);
    std::process::Command::new(exe).args(args).spawn().map(|_| ()).map_err(|error| format!("the replacement process could not be started: {error}"))
}

fn main() -> eframe::Result {
    let Some(arguments) = prepare_launch() else { return Ok(()) };
    // Keep the application arguments, without the Nightly launch-profile header, for the one
    // graphics-recovery process fallback. That header is reconstructed around them when needed.
    let recovery_arguments = arguments.clone();
    // The compiled identity, so About and diagnostics report the Nightly feed version verbatim.
    soundcraft_ui_egui::set_build_version(env!("SOUNDCRAFT_BUILT_VERSION").to_owned());
    // Windows: the update helper is a copy of this program started with `--finish-update`.
    // Nightly has no updater of its own: ArtCraft Launcher carries the next build.
    #[cfg(windows)]
    if !launch_profile::current().is_nightly()
        && let Some(result) = craft_update::self_update::finish(&soundcraft_ui_egui::UPDATE_APP, &std::env::args_os().skip(1).collect::<Vec<_>>())
    {
        std::process::exit(i32::from(result.is_err()));
    }
    // First, so every start-up record (and the engine's panic hook, installed with the first
    // Engine) is captured; see `logging`.
    let logger = logging::install(env::rust_log().as_deref());
    // Help, version and usage errors print and exit here, before a window or a log file exists.
    let launch = launch_args::parse(launch_args::command_for_profile(launch_profile::current().is_nightly()), arguments).unwrap_or_else(|e| e.exit());
    // After the arguments and the logger: reading resolves the settings folder, which creates it,
    // and a malformed switch is logged.
    let env = Env::read();
    let (demo, no_audio, control_port) = (launch.demo, launch.no_audio, launch.control_port);
    let files = launch.files;
    let simulate_device_loss = launch.simulate_device_loss;
    let mut recovery = gpu_recovery::Recovery::new(launch.gpu_restarted);
    log::info!("SoundCraft {}", soundcraft_automation::args::long_version());
    // The log file lives in the settings directory; opened after the arguments, so `--version`
    // leaves no file behind. Records logged until now are written to it first. Runs without
    // preferences (agents' test runs) log to standard error only, so they don't rotate away the
    // user's own logs.
    if let Some(logger) = logger {
        match env.config_dir.as_deref() {
            _ if !env.prefs_enabled() => logger.no_file(),
            Some(dir) => match logger.attach_dir(&dir.join(logging::LOG_DIR)) {
                Ok(path) => log::info!("log file {}", path.display()),
                Err(e) => log::warn!("no log file: {e}"),
            },
            None => {
                logger.no_file();
                log::warn!("no log file: no settings directory (profile override is empty or platform configuration is unavailable)");
            }
        }
    }

    let engine = if demo { soundcraft_engine::demo::demo_engine() } else { Engine::default() };
    let prefs = load_prefs(&env).unwrap_or_default();
    let initial_window = (prefs.window_size, prefs.window_maximized);
    // winit has no file drag-and-drop on Wayland (only on X11), so dropping files from the file
    // manager showed a "no" cursor. Run through XWayland when it's there; SOUNDCRAFT_WAYLAND=1
    // keeps the native Wayland backend.
    #[cfg(all(unix, not(target_os = "macos")))]
    let forced_x11 = env.use_xwayland(std::env::var_os("DISPLAY").as_ref());
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let forced_x11 = false;
    // Nightly session health: an owned lease plus a record removed only by a clean exit, so the
    // next start can say when the previous one did not finish. Stable and a secondary window keep
    // their existing behaviour and touch nothing. No document names or paths are collected.
    let (nightly_session, session_health_warning) =
        match nightly_session::Session::begin_with_health(launch_profile::current().root(), env!("SOUNDCRAFT_BUILT_VERSION"), None) {
            Ok(state) => state,
            Err(error) => {
                log::warn!("Nightly session health is unavailable: {error}");
                (None, true)
            }
        };
    let previous_nightly_unclean = nightly_session.as_ref().is_some_and(nightly_session::Session::previous_unclean);
    // Set once a window has posted the interruption notice; until then the record must survive.
    let unclean_notice_shown = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let nightly_session: nightly_session::Shared = std::sync::Arc::new(std::sync::Mutex::new(nightly_session));

    let startup = Rc::new(RefCell::new(Some(Startup { engine, prefs, files, no_audio, control_port, recover_autosave: launch.gpu_recover })));
    let shared_app: SharedApp = Rc::new(RefCell::new(None));
    // Every window gets a fresh egui context: texture deltas already consumed by the dead painter
    // cannot be replayed into the replacement one. The long-lived control server is instead pointed
    // at each new context, and the craft-ui runtime is installed on it again.
    let control_repaint = control_server::RepaintTarget::default();
    // A diagnostic loss is one shot: without it, every recreated window would immediately fail again
    // and a basic recovery check would exercise only the give-up path.
    let simulation_armed = Rc::new(Cell::new(true));

    let result = loop {
        let watch = recovery.begin_run();
        let (window_size, window_maximized) =
            shared_app.borrow().as_ref().map_or(initial_window, |app| (app.ui.window_size, app.ui.window_maximized));
        let options = native_options(window_size, window_maximized, forced_x11);
        let creation_complete = Rc::new(Cell::new(false));
        let created_in_callback = creation_complete.clone();
        let startup_in_callback = startup.clone();
        let shared_in_callback = shared_app.clone();
        let control_repaint_in_callback = control_repaint.clone();
        let env_in_callback = env.clone();
        let watch_in_callback = watch.clone();
        let simulation_in_callback = simulation_armed.clone();
        #[cfg(target_os = "macos")]
        let nightly_in_callback = nightly_session.clone();
        let notice_in_callback = unclean_notice_shown.clone();
        let run = eframe::run_native(
            os_window::name_for(os_window::identity()),
            options,
            Box::new(move |cc| {
                soundcraft_ui_egui::framework::install(&cc.egui_ctx, forced_x11)?;
                control_repaint_in_callback.replace(&cc.egui_ctx);
                if let Some(render_state) = cc.wgpu_render_state.as_ref() {
                    watch_in_callback.install(&render_state.device, cc.egui_ctx.clone());
                }
                if let Some(seconds) = simulate_device_loss {
                    if !(0.0..=3600.0).contains(&seconds) {
                        log::warn!("ignoring --simulate-device-loss={seconds}: use 0 to 3600 seconds");
                    } else if simulation_in_callback.replace(false) {
                        watch_in_callback.simulate_after(std::time::Duration::from_secs_f64(seconds), cc.egui_ctx.clone());
                    }
                }
                if shared_in_callback.borrow().is_none() {
                    let Some(start) = startup_in_callback.borrow_mut().take() else {
                        return Err(Box::new(std::io::Error::other("the SoundCraft session startup state was already consumed")));
                    };
                    let player = if start.no_audio {
                        None
                    } else {
                        Some(soundcraft_playback::Player::with_config(Arc::new(start.engine.session().clone()), &start.prefs.audio))
                    };
                    let mut app = SoundApp::new(start.engine, player, services());
                    // Nightly is updated by ArtCraft Launcher only, never from inside the app.
                    app.set_startup_update_check(!launch_profile::current().is_nightly());
                    app.set_system_fonts(env_in_callback.system_fonts());
                    app.autosave_dir = env_in_callback.config_dir.as_ref().map(|d| d.join("Autosave"));
                    app.leftovers = app.autosave_dir.as_deref().map(soundcraft_engine::autosave::leftovers).unwrap_or_default();
                    app.preset_dir = env_in_callback.config_dir.as_ref().map(|d| d.join("Presets"));
                    app.extra.ui_scale = start.prefs.ui_scale;
                    app.ui = start.prefs;
                    // The Nightly window has no control server: no inherited port, no stable token file.
                    if let Some(port) = start.control_port.filter(|_| !launch_profile::current().is_nightly()) {
                        let rx = control_server::start(port, control_repaint_in_callback.clone());
                        app = app.with_control(rx);
                    }
                    if previous_nightly_unclean || session_health_warning {
                        app.ui.status = if previous_nightly_unclean {
                            "The previous SoundCraft Nightly session did not finish normally. You can report a problem from About. No diagnostics have been sent.".to_owned()
                        } else {
                            "SoundCraft Nightly could not record session health in its private profile; abnormal-exit detection is unavailable."
                                .to_owned()
                        };
                        notice_in_callback.store(previous_nightly_unclean, std::sync::atomic::Ordering::Relaxed);
                    }
                    #[cfg(target_os = "macos")]
                    {
                        let shared = nightly_in_callback.clone();
                        let shown = notice_in_callback.clone();
                        app.services.at_exit = Some(Box::new(move || {
                            nightly_session::finish_once(&shared, shown.load(std::sync::atomic::Ordering::Relaxed));
                        }));
                    }
                    for f in &start.files {
                        dialogs::open_path(&mut app, f);
                    }
                    if let Some(dir) = &start.recover_autosave {
                        if let Some(index) = app.leftovers.iter().position(|left| &left.dir == dir) {
                            let left = app.leftovers[index].clone();
                            if app.recover(&left) {
                                app.leftovers.retain(|other| other != &left);
                            }
                        } else {
                            log::warn!("graphics-recovery autosave is not recoverable: {}", dir.display());
                        }
                    }
                    *shared_in_callback.borrow_mut() = Some(app);
                }

                // If the system menu bar cannot be built, keep the egui menu bar rather than fail to start.
                #[cfg(target_os = "macos")]
                let menu = {
                    let shared = shared_in_callback.borrow();
                    let Some(app) = shared.as_ref() else {
                        return Err(Box::new(std::io::Error::other("the SoundCraft session app was not created")));
                    };
                    match native_menu::NativeMenu::new(app, &cc.egui_ctx) {
                        Ok(menu) => {
                            drop(shared);
                            if let Some(app) = shared_in_callback.borrow_mut().as_mut() {
                                app.native_menu_bar = true;
                            }
                            Some(menu)
                        }
                        Err(e) => {
                            log::warn!("system menu bar unavailable, using the in-window menu bar: {e}");
                            None
                        }
                    }
                };
                created_in_callback.set(true);
                Ok(Box::new(App {
                    app: shared_in_callback.clone(),
                    logger,
                    env: env_in_callback,
                    gpu: watch_in_callback,
                    #[cfg(target_os = "macos")]
                    menu,
                }))
            }),
        );

        let creation_failed = run.is_err() && !creation_complete.get();
        if watch.is_lost() {
            match recovery.device_lost() {
                gpu_recovery::Action::RetryInProcess => {
                    log::warn!("recreating the window and graphics device in this process");
                    continue;
                }
                gpu_recovery::Action::Relaunch => {
                    break relaunch_recovery_process(
                        &shared_app,
                        &env,
                        logger,
                        &recovery_arguments,
                        watch.autosave_dir().as_deref(),
                        RECOVERY_RELAUNCH_FAILED,
                    );
                }
                gpu_recovery::Action::GiveUp => {
                    finish_after_recovery(&shared_app, &env, logger);
                    break Err(graphics_terminal_error(&shared_app, RECOVERY_REPEATED_LOSS));
                }
            }
        }
        if creation_failed && recovery.is_retry() {
            match recovery.restart_failed() {
                gpu_recovery::Action::Relaunch => {
                    break relaunch_recovery_process(
                        &shared_app,
                        &env,
                        logger,
                        &recovery_arguments,
                        watch.autosave_dir().as_deref(),
                        RECOVERY_RELAUNCH_FAILED,
                    );
                }
                gpu_recovery::Action::GiveUp => {
                    finish_after_recovery(&shared_app, &env, logger);
                    break Err(graphics_terminal_error(&shared_app, RECOVERY_RECREATE_FAILED));
                }
                gpu_recovery::Action::RetryInProcess => break run,
            }
        }
        break run;
    };
    // A controlled return, even for a handled start-up error. On macOS a window that was created
    // has already finished in its exit hook, so this is then a no-op.
    nightly_session::finish_once(&nightly_session, unclean_notice_shown.load(std::sync::atomic::Ordering::Relaxed));
    result
}

/// A saved window size, or the default when the prefs file holds nonsense (NaN, negative, tiny).
fn sane_window_size([w, h]: [f32; 2]) -> [f32; 2] {
    if w.is_finite() && h.is_finite() && w >= 960.0 && h >= 600.0 { [w.min(16_384.0), h.min(16_384.0)] } else { [1600.0, 1000.0] }
}

#[cfg(test)]
mod tests {
    use super::{recovery_process_arguments, relaunch_arguments, set_title};
    use std::ffi::OsString;
    use std::path::Path;

    #[test]
    fn relaunch_args_replace_internal_flags_without_touching_file_names() {
        let args = ["--demo", "--simulate-device-loss", "1", "--gpu-recover", "old", "--control", "4444", "--", "--gpu-recover"]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        let out = relaunch_arguments(&args, Some(Path::new("new autosave")));
        let text = out.iter().map(|arg| arg.to_string_lossy()).collect::<Vec<_>>();
        assert_eq!(text.iter().filter(|arg| arg.as_ref() == "--gpu-restarted").count(), 1);
        assert!(!text.iter().any(|arg| arg.as_ref() == "--simulate-device-loss"));
        assert!(!text.iter().any(|arg| arg.as_ref() == "old"));
        assert!(text.windows(2).any(|pair| pair == ["--", "--gpu-recover"]), "a file name after -- is not a flag: {text:?}");
        assert!(text.windows(2).any(|pair| pair == ["--gpu-recover", "new autosave"]), "{text:?}");
        let internal = text.iter().position(|arg| arg.as_ref() == "--gpu-restarted");
        let positional = text.iter().position(|arg| arg.as_ref() == "--");
        assert!(internal < positional, "internal flags must come before the positional separator: {text:?}");
        assert!(text.contains(&"--demo".into()) && text.contains(&"4444".into()));
    }

    #[test]
    fn a_nightly_relaunch_keeps_its_profile_header_first() {
        let args = ["--demo", "song.scraft"].into_iter().map(OsString::from).collect::<Vec<_>>();
        let out = recovery_process_arguments(Some(Path::new("nightly profile")), &args, Some(Path::new("autosave dir")));
        let text = out.iter().map(|arg| arg.to_string_lossy()).collect::<Vec<_>>();
        assert_eq!(
            text[..5],
            ["--launch-profile", "nightly-v1", "--profile-root", "nightly profile", "--"],
            "the launcher protocol only parses its header at the front: {text:?}"
        );
        let internal = text.iter().position(|arg| arg.as_ref() == "--gpu-restarted");
        let separator = text.iter().position(|arg| arg.as_ref() == "--");
        assert!(matches!((separator, internal), (Some(separator), Some(internal)) if internal > separator), "{text:?}");
        assert!(text.windows(2).any(|pair| pair == ["--gpu-recover", "autosave dir"]), "{text:?}");
    }

    #[test]
    fn the_title_is_sent_only_when_it_changes() {
        let ctx = egui::Context::default();
        let titles = |title: &str| {
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| set_title(ui.ctx(), title.to_string()));
            out.textures_delta.clear();
            out.viewport_output.values().flat_map(|v| &v.commands).filter(|c| matches!(c, egui::ViewportCommand::Title(_))).count()
        };
        assert_eq!(titles("Song — SoundCraft"), 1);
        assert_eq!(titles("Song — SoundCraft"), 0);
        assert_eq!(titles("Song * — SoundCraft"), 1);
    }
}

#[cfg(test)]
mod refusal_dialog_tests {
    use super::refusal_dialog;
    use crate::build_flavor::BuildFlavor;

    #[test]
    fn a_refusal_never_blocks_on_a_modal_before_the_event_loop_on_macos() {
        assert!(refusal_dialog(BuildFlavor::NightlyV1, true, false), "a desktop refusal still shows the box where one renders");
        assert!(!refusal_dialog(BuildFlavor::NightlyV1, true, true), "macOS has no run loop yet: the modal would hang");
        assert!(!refusal_dialog(BuildFlavor::NightlyV1, false, false), "a headless session has no box");
        assert!(!refusal_dialog(BuildFlavor::Stable, true, false), "only a nightly refusal explains itself in a box");
    }
}
