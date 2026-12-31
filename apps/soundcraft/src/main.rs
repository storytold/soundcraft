//! SoundCraft desktop app.
//!
//! Usage: `soundcraft [--demo] [--control <port>] [--no-audio] [--no-update-check] [session.scraft | audio files…]`; `soundcraft --help` lists the flags and `SOUNDCRAFT_CONTROL_PORT`.
//!
//! `--control <port>` (or `SOUNDCRAFT_CONTROL_PORT`) starts a localhost JSON-lines control server
//! (`0` picks a free port and prints it): `{"id":1,"method":"ui.inspect","params":{}}` →
//! `{"id":1,"ok":true,"result":…}`, after signing in with the run's token (see [`control_server`]).
//! See `soundcraft_ui_egui::control` for the methods.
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
#[cfg(any(target_os = "macos", windows))]
mod drag_pointer;
mod env;
mod gpu_recovery;
#[cfg(any(target_os = "windows", test))]
mod graphics;
mod launch_args;
mod launch_profile;
mod logging;
#[cfg(target_os = "macos")]
mod native_menu;
#[cfg(all(test, target_os = "macos"))]
mod native_menu_tests;
mod nightly_session;
#[cfg(any(windows, test))]
mod overdue;
mod process_identity;
mod switch;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11_errors;

use env::Env;
use soundcraft_dsp::plugin_activity;
use soundcraft_engine::Engine;
use soundcraft_ui_egui::{GraphicsRestartSave, Services, SessionHandover, SoundApp, UiState, dialogs, os_window, video_window};
use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;

/// The session and engine live outside any one eframe window, so closing a window after a graphics
/// device loss does not close the document or stop playback.
type SharedApp = Rc<RefCell<Option<SoundApp>>>;

/// One window's app shell. `app` is shared across graphics restarts; the other state belongs to
/// this window (or, for the launch notice, is carried by whichever window is open).
struct App {
    app: SharedApp,
    logger: Option<&'static logging::AppLogger>,
    env: Env,
    /// The settings notice that a file still loading at launch may have replaced on the status line.
    settings_notice: Option<String>,
    gpu: gpu_recovery::Watch,
    #[cfg(target_os = "macos")]
    menu: Option<native_menu::NativeMenu>,
    #[cfg(windows)]
    overdue: Option<overdue::Overdue>,
}

/// Adds `notice` after what the status line says and has screen readers hear the whole line.
fn say_notice(ui: &mut UiState, notice: &str) {
    let line = if ui.status.is_empty() { notice.to_owned() } else { format!("{} {notice}", ui.status) };
    ui.say(line);
}

/// Whether a session or audio file given at launch is still waiting for the notice about a plugin
/// that crashed, or is being read or decoded.
fn launch_files_busy(app: &SoundApp) -> bool {
    !app.open_after_crash_notice.is_empty() || app.opening.busy() || app.imports.busy()
}

/// Sends the title only when it changes, remembered here as X11 and Wayland can't read it back.
fn set_title(ctx: &egui::Context, title: String) {
    let id = egui::Id::unique("window_title");
    if ctx.data(|d| d.get_temp::<String>(id)).as_deref() != Some(title.as_str()) {
        ctx.data_mut(|d| d.insert_temp(id, title.clone()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }
}

/// Whether a frame may be sent for from now on: not while one runs, nor once the app ends.
#[cfg(windows)]
fn watch(overdue: Option<&overdue::Overdue>, on: bool) {
    if let Some(overdue) = overdue {
        soundcraft_vst3_host::Repainter::allow(on);
        overdue.watch(on);
    }
}

/// While a plugin window is open, a frame that doesn't come by itself is sent for (see [`overdue`]).
#[cfg(windows)]
fn watch_for_overdue_frames(app: &SoundApp, overdue: &mut Option<overdue::Overdue>, ctx: &egui::Context, frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let open = app.player().is_some_and(soundcraft_playback::Player::any_editor_open);
    if open
        && overdue.is_none()
        && let Ok(RawWindowHandle::Win32(window)) = frame.window_handle().map(|h| h.as_raw())
    {
        let (ctx, hwnd) = (ctx.clone(), window.hwnd.get());
        let Some(painter) = soundcraft_vst3_host::Repainter::new(hwnd) else { return };
        *overdue = overdue::Overdue::new(move || {
            // A hidden window isn't painted, but its work goes on when a repaint is asked for.
            ctx.request_repaint();
            painter.ask();
        });
    }
    watch(overdue.as_ref(), open);
}

/// Tells the Video window where the connected monitors are, when it wants to know: only the real window can say.
fn hand_over_monitors(app: &mut SoundApp, frame: &eframe::Frame) {
    if video_window::wants_monitors(app)
        && let Some(window) = frame.winit_window()
    {
        let monitors = window.available_monitors().map(|m| {
            let (at, size) = (m.position(), m.size());
            video_window::monitor([at.x as f32, at.y as f32], [size.width as f32, size.height as f32], m.scale_factor() as f32)
        });
        video_window::set_monitors(app, monitors.collect());
    }
}

impl eframe::App for App {
    /// Per-frame app logic: report audio-thread logs, run the shared app logic with the macOS menu driven around it,
    /// then handle dropped paths, quit/close requests, recent-list persistence and the window title.
    fn logic(&mut self, ctx: &egui::Context, frame: &mut eframe::Frame) {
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
                    let key = match app.prepare_graphics_restart() {
                        GraphicsRestartSave::Written => {
                            "The graphics device was reset, so SoundCraft reopened its window. Your changes were autosaved."
                        }
                        GraphicsRestartSave::NoChanges => "The graphics device was reset, so SoundCraft reopened its window.",
                        GraphicsRestartSave::Unavailable | GraphicsRestartSave::Failed => CHANGES_NOT_AUTOSAVED,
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
        #[cfg(windows)]
        watch(self.overdue.as_ref(), false);
        hand_over_monitors(app, frame);
        app.guarded(|app| app.logic(ctx));
        // The files given at launch are done: a session opening or an import placed replaced the
        // status line, so the settings notice goes back on it unless it is still there.
        if self.settings_notice.is_some()
            && !launch_files_busy(app)
            && let Some(notice) = self.settings_notice.take().filter(|notice| !app.ui.status.contains(notice.as_str()))
        {
            say_notice(&mut app.ui, &notice);
        }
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
            // With Mix in its own window, the main window shows Edit whatever `ui.window` holds.
            let section = if app.ui.window == soundcraft_ui_egui::MainWindow::Edit || app.ui.mix_separate { "Edit" } else { "Mix" };
            soundcraft_ui_egui::os_title_with_section(app_name, Some(document), section)
        } else {
            soundcraft_ui_egui::os_title(app_name, Some(document.0))
        };
        set_title(ctx, title);
        // Last: the runtime's close path, which asks about unsaved changes before the window closes.
        app.close_path(ctx);
        // `ui` doesn't follow while the window is hidden.
        #[cfg(windows)]
        watch_for_overdue_frames(app, &mut self.overdue, ctx, frame);
    }
    /// Forward raw input to the shared app hook so scripted gestures and host-key protection behave like the desktop
    /// shell.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // First: the app's hook finds its scripted keys by their place after the host's input.
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.menu {
            menu.raw_input(raw);
        }
        #[cfg(any(target_os = "macos", windows))]
        drag_pointer::feed(ctx, raw);
        if let Some(app) = self.app.borrow_mut().as_mut() {
            // egui-winit measured the window at this zoom. Capture it before a UI pass can change zoom.
            remember_root_window(&mut app.ui, raw, ctx.zoom_factor());
            app.raw_input_hook(ctx, raw);
            app.before_input(ctx, raw);
        }
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        watch(self.overdue.as_ref(), false);
        soundcraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        // The close requested from `logic` cannot take effect before this paint, so the lost-device
        // frame must stay empty: egui-wgpu panics when asked to stage real geometry on a dead device.
        if self.gpu.is_lost() {
            return;
        }
        let mut shared = self.app.borrow_mut();
        let Some(app) = shared.as_mut() else { return };
        #[cfg(target_os = "macos")]
        let mix_separate = app.ui.mix_separate;
        app.guarded(|app| app.ui(ui));
        // The system menu bar syncs in `logic`, before this pass: ask for another pass when the
        // Mix window was opened or closed here, so the menu's tick follows at once.
        #[cfg(target_os = "macos")]
        if app.ui.mix_separate != mix_separate {
            ui.ctx().request_repaint();
        }
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.menu {
            menu.after_ui(app);
        }
        #[cfg(windows)]
        watch_for_overdue_frames(app, &mut self.overdue, ui.ctx(), frame);
    }
    fn on_exit(&mut self) {
        #[cfg(windows)]
        watch(self.overdue.as_ref(), false);
        let recovering = self.gpu.is_lost();
        if let Some(app) = self.app.borrow_mut().as_mut() {
            // A recovery close is not the end of the session: the autosave folder stays locked by
            // this process, plugin hosting stays up, a bounce goes on in the next window, and no
            // update or exit hook runs yet.
            if !recovering {
                self.gpu.disarm();
                finish_bounce(app);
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
                app.set_player(None);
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
fn load_prefs(env: &Env) -> Option<config::Start> {
    if !env.prefs_enabled() {
        return None;
    }
    prefs_path(env).map(|path| config::start_ui(&path))
}

fn save_prefs(env: &Env, ui: &UiState) {
    if !env.prefs_enabled() || env.keep_settings_file {
        return;
    }
    if let Some(path) = prefs_path(env)
        && let Err(error) = config::save_ui(&path, ui)
    {
        log::warn!("{error}");
    }
}

// rfd sends the Linux portal a case-sensitive *.ext glob for each extension.
#[cfg(any(target_os = "linux", test))]
fn linux_open_extensions(extensions: &[&str]) -> Vec<String> {
    let mut patterns = Vec::new();
    for &ext in extensions {
        patterns.push(ext.to_owned());
        let upper = ext.to_ascii_uppercase();
        if upper != ext {
            patterns.push(upper);
        }
    }
    patterns
}

fn open_dialog(name: &str, extensions: &[&str]) -> rfd::FileDialog {
    #[cfg(target_os = "linux")]
    let extensions = &linux_open_extensions(extensions);
    rfd::FileDialog::new().add_filter(name, extensions)
}

/// The files an open dialog offers for `purpose`, a command that reads one: what they are called, and their extensions
/// (`exts`, the caller's, for a plugin preset: they depend on the plugin's format).
fn open_filter<'a>(purpose: &str, exts: &'a [&'a str]) -> (&'static str, &'a [&'a str]) {
    match purpose {
        "session.open" | "session.new" | "file.import_session_data" => ("SoundCraft Session", &["scraft"]),
        "file.import_aaf" => ("Session data (AAF, OMF)", &["aaf", "omf"]),
        "file.import_midi" => ("MIDI", &["mid", "midi", "smf"]),
        "file.import_video" => ("Video", &["mp4", "mov", "m4v", "mkv", "webm"]),
        "file.import_clip_groups" => ("Clip Groups", &[soundcraft_engine::clip_group_file::EXTENSION]),
        "ui.theme.import" => ("Theme", &["json"]),
        "mix.load_plugin_preset" => ("Plugin Preset", exts),
        _ => ("Audio", craft_audio::DECODE_EXTENSIONS),
    }
}

fn services() -> Services {
    Services {
        pick_open: Some(Box::new(|purpose: &str, exts: &[&str]| {
            let (name, extensions) = open_filter(purpose, exts);
            open_dialog(name, extensions).pick_file()
        })),
        pick_open_many: Some(Box::new(|_purpose: &str| open_dialog("Audio", craft_audio::DECODE_EXTENSIONS).pick_files().unwrap_or_default())),
        pick_save: Some(Box::new(|purpose: &str, path: &std::path::Path| {
            let mut d = rfd::FileDialog::new();
            if let Some((name, extensions)) = save_filter(purpose) {
                d = d.add_filter(name, extensions);
            }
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

/// The files `purpose`, a command that writes one, makes: what the save dialog calls them, and their extensions. A track
/// preset has no extension of its own.
fn save_filter(purpose: &str) -> Option<(&'static str, &'static [&'static str])> {
    match purpose {
        "file.bounce_mix" => Some(("Audio", craft_audio::ENCODE_EXTENSIONS)),
        "file.export_midi" => Some(("MIDI", &["mid", "midi", "smf"])),
        "file.export_sibelius" => Some(("MusicXML", &["musicxml"])),
        "file.print_score" => Some(("SVG", &["svg"])),
        "file.export_session_text" => Some(("Text", &["txt"])),
        "file.export_clip_groups" => Some(("Clip Groups", &[soundcraft_engine::clip_group_file::EXTENSION])),
        "track.save_preset" => None,
        "ui.theme.export" => Some(("Theme", &["json"])),
        _ => Some(("SoundCraft Session", &["scraft"])),
    }
}

/// The window's agents link: the ArtCraft Launcher's switch (with the suite's `AI-MCP` flag) or
/// SoundCraft's own consent (without it), the agent settings saved in the
/// settings folder `dir` (where `soundcraft-cli mcp` reads them) and the folders agent requests run
/// in. With `--control` the launch options manage the control channel for the whole run instead.
fn agents(repaint: &control_server::RepaintTarget, dir: Option<std::path::PathBuf>, control_port: Option<u16>) -> soundcraft_ui_egui::agents::Agents {
    use soundcraft_automation::agents as cli;
    // A file a crashed (or, on macOS, quit) launch left behind names a port nothing serves.
    if let Some(dir) = &dir {
        craft_control::agents::remove_stale_connection(dir);
    }
    let switch = craft_control::agents::AgentSwitch::watch(cli::LAUNCHER_APP_ID, {
        let repaint = repaint.clone();
        move || repaint.request_repaint()
    });
    // One read of the file, so the settings and the consent come from the same save.
    let (settings, connect_agents) = dir.as_deref().map(cli::read_agents).unwrap_or_default();
    let save_dir = dir.clone();
    let save: soundcraft_ui_egui::agents::SaveFn = Box::new(move |settings, connect_agents| match &save_dir {
        Some(dir) => cli::write_settings(dir, settings, connect_agents).map_err(|e| format!("couldn't save the agent settings: {e}")),
        None => Err("SoundCraft has no settings folder, so the agent settings can't be saved".into()),
    });
    let app = format!("SoundCraft {}", env!("SOUNDCRAFT_BUILT_VERSION"));
    let scope_dir = dir.clone();
    let scope: soundcraft_ui_egui::agents::ScopeFn = Box::new(move |folders| agent_scope(folders, scope_dir.as_deref()));
    let agents = soundcraft_ui_egui::agents::Agents::new(dir, app, switch, connect_agents, settings, save, scope);
    match control_port {
        Some(port) => agents.launched_with_control(port),
        None => agents,
    }
}

/// What agent requests in the window may do with `folders`: the folder checks a headless agent
/// session runs under (`soundcraft-cli mcp`), nothing writable in the settings folder `settings`.
fn agent_scope(
    folders: &craft_control::agents::AgentFolders,
    settings: Option<&std::path::Path>,
) -> Result<soundcraft_ui_egui::control::AgentScope, soundcraft_engine::file_access::RootError> {
    let roots = soundcraft_automation::agents::roots_for(folders, settings)?;
    Ok(soundcraft_ui_egui::control::AgentScope { folders: soundcraft_automation::agents::folders_answer(Some(&roots)), roots })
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
    settings_notice: Option<String>,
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
        // Cmd/Ctrl+X/C/V arrive as keys, for Edit › Cut, Copy and Paste on clips; text fields get
        // them back as clipboard events from `shortcuts::clipboard_keys` (#1473).
        clipboard_shortcuts: false,
        ..Default::default()
    };
    if let Some(icon) = app_icon() {
        options.viewport = options.viewport.with_icon(icon);
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    if _forced_x11 {
        options.event_loop_builder = Some(Box::new(|b| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            b.with_x11();
        }));
    }
    options
}

/// Let a bounce that is writing its file finish before this process ends.
fn finish_bounce(app: &mut SoundApp) {
    if let Some(mut bounce) = app.bounce.take()
        && let Err(error) = bounce.wait_for_publication()
    {
        log::warn!("bounce publication on exit: {error}");
    }
}

/// The final process cleanup after recovery has decided not to open another window in this
/// process. This is the normal `App::on_exit` cleanup, delayed because recovery closes are not exits.
/// The session was handed over before ([`SoundApp::hand_over_session`]) or can't be kept.
fn finish_after_recovery(shared: &SharedApp, env: &Env, logger: Option<&'static logging::AppLogger>) {
    if let Some(app) = shared.borrow_mut().as_mut() {
        finish_bounce(app);
        save_prefs(env, &app.ui);
        if let Some(logger) = logger {
            logger.report_audio_thread();
        }
        app.set_player(None);
        soundcraft_engine::shutdown_plugin_hosts();
        app.services.run_exit_hook();
    }
    plugin_activity::finish();
    // Before a replacement process starts: on the same port it writes its own token to that file.
    control_server::remove_token();
}

/// Start the helper of an update that waits for SoundCraft to close: only when no replacement
/// process follows, which would be open while the helper installs.
fn start_pending_update(shared: &SharedApp) {
    if let Some(app) = shared.borrow_mut().as_mut() {
        app.start_pending_update();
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

const CHANGES_NOT_AUTOSAVED: &str =
    "The graphics device was reset, so SoundCraft reopened its window. The latest changes could not be autosaved: save the session now.";
const RECOVERY_RELAUNCH_FAILED: &str = "SoundCraft could not reopen its window after the graphics device was lost.";
const RECOVERY_REPEATED_LOSS: &str = "SoundCraft's graphics device was lost repeatedly, so SoundCraft must close.";
const RECOVERY_RECREATE_FAILED: &str = "SoundCraft could not recreate its graphics device, so SoundCraft must close.";

/// What became of the session's unsaved work when no further window opens.
enum UnsavedWork {
    /// None, or it is in the autosave folder.
    Kept,
    /// Only copied to this session file.
    Copied(std::path::PathBuf),
    Lost,
}

/// The user-facing terminal graphics failure, translated when the session app is still there.
fn graphics_terminal_error(shared: &SharedApp, key: &str, work: &UnsavedWork) -> eframe::Error {
    let after = match work {
        UnsavedWork::Kept => {
            recovery_text(shared, "Any unsaved changes were autosaved and will be offered for recovery the next time SoundCraft starts.")
        }
        UnsavedWork::Copied(file) => recovery_text(
            shared,
            "Your unsaved changes could not be autosaved, so SoundCraft saved a copy of the session here. Open it and save it somewhere else:\n{file}",
        )
        .replace("{file}", &file.display().to_string()),
        UnsavedWork::Lost => recovery_text(shared, "Your latest unsaved changes could not be saved and are lost."),
    };
    let message = format!("{}\n\n{after}", recovery_text(shared, key));
    report_graphics_failure(&message);
    graphics_error(message)
}

/// Close the session for the end of this process; `None` when only this process holds its unsaved
/// work. Asked of the session itself, so it holds however many windows failed in between.
fn hand_over(shared: &SharedApp) -> Option<SessionHandover> {
    shared.borrow_mut().as_mut().map_or(Some(SessionHandover::Nothing), SoundApp::hand_over_session)
}

/// Finish this process after its recovery decision: either a replacement process carries the
/// session on, or this process reports why no further window opens. `finish` ends this process's
/// own records first, so the replacement can start its own.
fn relaunch_recovery_process(
    shared: &SharedApp,
    env: &Env,
    logger: Option<&'static logging::AppLogger>,
    arguments: &[OsString],
    handover: &SessionHandover,
    finish: impl FnOnce(),
) -> eframe::Result {
    finish_after_recovery(shared, env, logger);
    finish();
    log::warn!("starting a replacement process for the graphics-device recovery");
    match relaunch_after_gpu_loss(arguments, handover) {
        Ok(()) => Ok(()),
        Err(error) => {
            log::error!("graphics-recovery relaunch failed: {error}");
            start_pending_update(shared);
            Err(graphics_terminal_error(shared, RECOVERY_RELAUNCH_FAILED, &UnsavedWork::Kept))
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
fn relaunch_arguments(arguments: &[OsString], handover: &SessionHandover) -> Vec<OsString> {
    let mut out = vec![OsString::from("--gpu-restarted")];
    match handover {
        SessionHandover::Recover(dir) => out.extend(["--gpu-recover".into(), dir.into()]),
        SessionHandover::Open(file) => out.extend(["--gpu-reopen".into(), file.into()]),
        SessionHandover::Nothing => {}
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
            const WITH_VALUE: [&str; 3] = ["--gpu-recover", "--gpu-reopen", "--simulate-device-loss"];
            if WITH_VALUE.iter().any(|name| flag(arg, name)) {
                skip_value = true;
                continue;
            }
            if WITH_VALUE.iter().any(|name| flag_with_value(arg, name)) {
                continue;
            }
        }
        out.push(arg.clone());
    }
    out
}

/// The replacement process's full arguments. A Nightly profile header must stay first in the
/// process command line; the internal recovery flags are application arguments after its `--`.
fn recovery_process_arguments(profile_root: Option<&std::path::Path>, arguments: &[OsString], handover: &SessionHandover) -> Vec<OsString> {
    let args = relaunch_arguments(arguments, handover);
    match profile_root {
        Some(root) => craft_nightly::launch_arguments(root, &args),
        None => args,
    }
}

/// Start the process fallback for a graphics device this process could not recreate.
fn relaunch_after_gpu_loss(arguments: &[OsString], handover: &SessionHandover) -> std::io::Result<()> {
    let exe = std::env::current_exe()?;
    let args = recovery_process_arguments(launch_profile::current().root(), arguments, handover);
    std::process::Command::new(exe).args(args).spawn().map(|_| ())
}

fn main() -> eframe::Result {
    // A plugin-scan helper, started by the app itself to load one plugin file out of process
    // (`soundcraft_vst3_host::isolated`): answer and exit before anything else, so it never opens
    // a window, the user's log file or a launch profile.
    let helper_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    if let Some(code) =
        soundcraft_vst3_host::isolated::worker_main(&helper_args).or_else(|| soundcraft_clap_host::isolated::worker_main(&helper_args))
    {
        std::process::exit(code);
    }
    soundcraft_engine::register_plugin_ui_thread();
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
    let mut env = Env::read();
    let (demo, no_audio, no_update_check, control_port) = (launch.demo, launch.no_audio, launch.no_update_check, launch.control_port);
    // A replacement process opens what its parent had open, not the files of the original launch.
    let files = if launch.gpu_restarted { launch.gpu_reopen.into_iter().collect() } else { launch.files };
    // A diagnostic loss per window: each one given is used once, so a recreated window stays up.
    let simulated_losses = RefCell::new(launch.simulate_device_loss.into_iter());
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

    // Scan VST3 and CLAP plugins in helper copies of this program, so one that crashes while it loads
    // costs that plugin, not the session, and keep the results beside the log for next time.
    match std::env::current_exe() {
        Ok(exe) => {
            let dir = env.config_dir.as_deref().filter(|_| env.prefs_enabled()).map(|d| d.join("plugin-scan"));
            soundcraft_vst3_host::isolated::enable(exe.clone(), dir.as_ref().map(|d| d.join("vst3.json")));
            soundcraft_clap_host::isolated::enable(exe, dir.map(|d| d.join("clap.json")));
        }
        Err(e) => log::warn!("plugins are scanned in-process: cannot find this program's path: {e}"),
    }

    let mut engine = if demo { soundcraft_engine::demo::demo_engine() } else { Engine::default() };
    // Plugin favorites and hidden plugins are kept per user, beside `ui.json`; with saved
    // preferences turned off they last for this run only.
    if let Some(dir) = env.config_dir.as_ref().filter(|_| env.prefs_enabled()) {
        engine.set_settings_dir(dir);
    }
    let config::Start { ui: prefs, notice: settings_notice, save } = load_prefs(&env).unwrap_or_default();
    env.keep_settings_file = !save;
    #[cfg(any(unix, windows))]
    {
        engine.set_media_catalog(prefs.media_catalog.clone());
        engine.catalog_index = env.config_dir.as_ref().map(|d| d.join("media-catalog.sqlite"));
    }
    let initial_window = (prefs.window_size, prefs.window_maximized);
    // The menu bar's key equivalents for the Mix window, whose input the app's hook doesn't see.
    #[cfg(target_os = "macos")]
    let other_viewports = std::sync::Arc::new(native_menu::OtherViewports::default());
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
    let plugin_activity_dir = env.config_dir.as_ref().filter(|_| env.prefs_enabled()).map(|d| d.join("plugin-activity"));
    let startup = RefCell::new(Some(Startup { engine, prefs, files, no_audio, control_port, recover_autosave: launch.gpu_recover, settings_notice }));
    let shared_app: SharedApp = Rc::new(RefCell::new(None));
    // Every window gets a fresh egui context: texture deltas already consumed by the dead painter
    // cannot be replayed into the replacement one. The long-lived control server is instead pointed
    // at each new context, and the craft-ui runtime is installed on it again.
    let control_repaint = control_server::RepaintTarget::default();
    // Creates the session app for the first window; later windows show the same one.
    let create_session = |mut start: Startup| {
        // Before anything loads a plugin, and only once there is a window to say it in.
        if let Some(dir) = &plugin_activity_dir {
            start.engine.plugin_crashes = plugin_activity::take_previous(dir);
            if let Err(e) = plugin_activity::start(dir) {
                log::warn!("a plugin that crashes SoundCraft won't be named at the next launch: {e}");
            }
        }
        for n in &start.engine.plugin_crashes {
            log::warn!("the last run ended inside plugin {} ({}): {:?}", n.plugin, n.format, n.action);
        }
        let plugin_crash_notices = start.engine.plugin_crashes.clone();
        let player = if start.no_audio {
            None
        } else {
            Some(soundcraft_playback::Player::with_generations(start.engine.session_arc(), start.engine.state_generations(), &start.prefs.audio))
        };
        let mut app = SoundApp::new(start.engine, player, services());
        app.plugin_crash_notices = plugin_crash_notices;
        // Nightly is updated by ArtCraft Launcher only, never from inside the app.
        app.set_startup_update_check(!no_update_check && !launch_profile::current().is_nightly());
        app.set_system_fonts(env.system_fonts());
        app.autosave_dir = env.config_dir.as_ref().map(|d| d.join("Autosave"));
        app.engine.recovery.folder.clone_from(&app.autosave_dir);
        if app.autosave_dir.is_some() {
            app.engine.recovery.keeper = soundcraft_engine::recovery::Keeper::Window;
        }
        app.leftovers = app.autosave_dir.as_deref().map(soundcraft_engine::autosave::leftovers).unwrap_or_default();
        app.preset_dir = env.config_dir.as_ref().map(|d| d.join("Presets"));
        app.dialogs.template_dir = env.config_dir.as_ref().map(|d| d.join("Templates"));
        app.extra.ui_scale = start.prefs.ui_scale;
        app.ui = start.prefs;
        // The Nightly window has no control server: no inherited port, no stable token file.
        if let Some(port) = start.control_port.filter(|_| !launch_profile::current().is_nightly()) {
            let rx = control_server::start(port, control_repaint.clone(), env.config_dir.as_deref());
            app = app.with_control(rx);
        }
        // Agents in the open window: while agents may use SoundCraft (Let AI agents use this window on
        // Preferences › AI Agents; with the `AI-MCP` flag, the ArtCraft Launcher's switch), the
        // window serves agents and publishes where. Not in a Nightly
        // session, which the launcher doesn't list, nor in a run without preferences.
        if !launch_profile::current().is_nightly() && env.prefs_enabled() {
            app = app.with_agents(agents(&control_repaint, env.config_dir.clone(), start.control_port));
        }
        if previous_nightly_unclean || session_health_warning {
            app.ui.status = if previous_nightly_unclean {
                "The previous SoundCraft Nightly session did not finish normally. You can report a problem from About. No diagnostics have been sent."
                    .to_owned()
            } else {
                "SoundCraft Nightly could not record session health in its private profile; abnormal-exit detection is unavailable.".to_owned()
            };
            unclean_notice_shown.store(previous_nightly_unclean, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(target_os = "macos")]
        {
            // The app's exit hook is the controlled return on macOS, where every quit ends the process
            // inside AppKit's terminate and `run_native` never returns.
            let (session, shown) = (nightly_session.clone(), unclean_notice_shown.clone());
            app.services.at_exit = Some(Box::new(move || {
                plugin_activity::finish();
                control_server::remove_token();
                nightly_session::finish_once(&session, shown.load(std::sync::atomic::Ordering::Relaxed));
            }));
        }
        for f in &start.files {
            dialogs::open_path(&mut app, f);
        }
        if let Some(dir) = &start.recover_autosave {
            if let Some(left) = app.leftovers.iter().find(|left| &left.dir == dir).cloned() {
                if app.recover(&left) {
                    app.leftovers.retain(|other| other != &left);
                }
            } else {
                log::warn!("graphics-recovery autosave is not recoverable: {}", dir.display());
            }
        }
        app
    };

    let finish_nightly = || nightly_session::finish_once(&nightly_session, unclean_notice_shown.load(std::sync::atomic::Ordering::Relaxed));
    let result = loop {
        let watch = recovery.begin_run();
        let opened = std::time::Instant::now();
        let (window_size, window_maximized) =
            shared_app.borrow().as_ref().map_or(initial_window, |app| (app.ui.window_size, app.ui.window_maximized));
        let options = native_options(window_size, window_maximized, forced_x11);
        #[cfg(target_os = "macos")]
        let options = {
            let mut options = options;
            options.viewport_hooks = Some(other_viewports.clone());
            options
        };
        // Before eframe creates the wgpu instance: on Windows DirectX 12 with FXC, or wgpu's OpenGL
        // backend when no DirectX 12 adapter but Windows' software renderer exists (see graphics.rs).
        // Asked again for every window: the adapter that was lost may be gone.
        #[cfg(target_os = "windows")]
        let (options, renderer) = {
            let mut options = options;
            let renderer = graphics::prepare(&mut options);
            (options, renderer)
        };
        #[cfg(target_os = "windows")]
        let fallback_options = options.clone();
        // Set when OpenGL could not start and DirectX 12 draws on Windows' software renderer instead.
        #[cfg(target_os = "windows")]
        let software_notice = Cell::new(false);
        let created = Cell::new(false);
        let create_window = |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
            soundcraft_ui_egui::framework::install(&cc.egui_ctx, forced_x11)?;
            control_repaint.replace(&cc.egui_ctx);
            if let Some(render_state) = cc.wgpu_render_state.as_ref() {
                watch.install(&render_state.device, cc.egui_ctx.clone());
            }
            if let Some(seconds) = simulated_losses.borrow_mut().next() {
                if (0.0..=3600.0).contains(&seconds) {
                    watch.simulate_after(std::time::Duration::from_secs_f64(seconds), cc.egui_ctx.clone());
                } else {
                    log::warn!("ignoring --simulate-device-loss={seconds}: use 0 to 3600 seconds");
                }
            }
            let mut settings_notice = None;
            if let Some(mut start) = startup.borrow_mut().take() {
                // Once: every window of the run is on the same X11 connection.
                #[cfg(all(unix, not(target_os = "macos")))]
                x11_errors::ignore_other_connections(cc);
                settings_notice = start.settings_notice.take();
                let app = create_session(start);
                *shared_app.borrow_mut() = Some(app);
            }
            let mut shared = shared_app.borrow_mut();
            let Some(app) = shared.as_mut() else { return Err("the SoundCraft session was not created".into()) };
            #[cfg(target_os = "windows")]
            if software_notice.get() {
                let _language = soundcraft_ui_egui::localization::enter(app.ui.language);
                let notice = soundcraft_ui_egui::localization::text(
                    "Windows is drawing SoundCraft on the CPU, which is slow and keeps the processor busy. Updating the graphics driver should fix this.",
                );
                app.ui.status = if app.ui.status.is_empty() { notice.to_owned() } else { format!("{} {notice}", app.ui.status) };
            }
            // Last, so nothing written to the status line after it breaks the match with what screen
            // readers hear. A file given at launch that is still loading replaces the status line when it
            // is done, so the notice is kept to be put back then.
            if let Some(notice) = &settings_notice {
                say_notice(&mut app.ui, notice);
                if !launch_files_busy(app) {
                    settings_notice = None;
                }
            }
            // If the system menu bar cannot be built, keep the egui menu bar rather than fail to start.
            #[cfg(target_os = "macos")]
            let menu = match native_menu::NativeMenu::new(app, &cc.egui_ctx, other_viewports.clone()) {
                Ok(m) => {
                    app.native_menu_bar = true;
                    Some(m)
                }
                Err(e) => {
                    log::warn!("system menu bar unavailable, using the in-window menu bar: {e}");
                    app.native_menu_bar = false;
                    None
                }
            };
            created.set(true);
            Ok(Box::new(App {
                app: shared_app.clone(),
                logger,
                env: env.clone(),
                settings_notice,
                gpu: watch.clone(),
                #[cfg(target_os = "macos")]
                menu,
                #[cfg(windows)]
                overdue: None,
            }))
        };
        let open_window = |options| eframe::run_native(os_window::name_for(os_window::identity()), options, Box::new(|cc| create_window(cc)));
        let run = open_window(options);
        // OpenGL failed before the window was created (for example, when only Windows' own OpenGL 1.1
        // is there): open the window again on DirectX 12, which then draws on Windows' software
        // renderer, and say so once.
        #[cfg(target_os = "windows")]
        let run = match run {
            Err(eframe::Error::Wgpu(error)) if renderer == graphics::Renderer::Gl && !created.get() => {
                log::warn!("Windows graphics: OpenGL could not start ({error}); falling back to DirectX 12 on the software renderer");
                software_notice.set(true);
                let mut options = fallback_options;
                graphics::configure(&mut options, &graphics::Renderer::Dx12, eframe::wgpu::Dx12Compiler::from_env());
                open_window(options)
            }
            run => run,
        };

        let (action, gave_up) = if watch.is_lost() {
            (recovery.device_lost(opened.elapsed()), RECOVERY_REPEATED_LOSS)
        } else if run.is_err() && !created.get() && recovery.is_retry() {
            (recovery.restart_failed(), RECOVERY_RECREATE_FAILED)
        } else {
            break run;
        };
        // Asked before anything is shut down: work that can't be kept for later is only here.
        let handover = if action == gpu_recovery::Action::RetryInProcess { None } else { hand_over(&shared_app) };
        let action = if handover.is_some() || action == gpu_recovery::Action::RetryInProcess { action } else { recovery.work_not_kept() };
        if action == gpu_recovery::Action::RetryInProcess && recovery.is_keeping_work() {
            if let Some(app) = shared_app.borrow_mut().as_mut() {
                app.ui.status = app.ui.language.text(CHANGES_NOT_AUTOSAVED).to_owned();
            }
            // A driver that is still restarting, or a full disk, gets a moment.
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
        match (action, handover) {
            (gpu_recovery::Action::Relaunch, Some(handover)) => {
                break relaunch_recovery_process(&shared_app, &env, logger, &recovery_arguments, &handover, finish_nightly);
            }
            (gpu_recovery::Action::GiveUp, handover) => {
                let work = match shared_app.borrow_mut().as_mut().filter(|_| handover.is_none()) {
                    None => UnsavedWork::Kept,
                    Some(app) => app.save_unkept_session(&std::env::temp_dir()).map_or(UnsavedWork::Lost, UnsavedWork::Copied),
                };
                finish_after_recovery(&shared_app, &env, logger);
                start_pending_update(&shared_app);
                break Err(graphics_terminal_error(&shared_app, gave_up, &work));
            }
            _ => log::warn!("recreating the window and graphics device in this process"),
        }
    };
    // A controlled return, even for a handled start-up error. On macOS a window that was created
    // has already finished in its exit hook, so this is then a no-op.
    plugin_activity::finish();
    control_server::remove_token();
    finish_nightly();
    result
}

/// Retain the most recent valid normal client size, in logical points at interface zoom 1.
fn remember_root_window(ui: &mut UiState, raw: &egui::RawInput, zoom: f32) {
    if raw.viewport_id != egui::ViewportId::ROOT {
        return;
    }
    let Some(window) = raw.viewports.get(&egui::ViewportId::ROOT) else { return };
    if window.minimized == Some(true) || window.fullscreen == Some(true) {
        return;
    }
    if let Some(maximized) = window.maximized {
        ui.window_maximized = maximized;
    }
    if ui.window_maximized || !zoom.is_finite() || zoom <= 0.0 {
        return;
    }
    // Native Wayland reports no position, so egui has no inner rect. Its raw screen rect
    // still measures the client area. A missing sample must not replace the saved size.
    if let Some(rect) = window.inner_rect.or(raw.screen_rect).filter(|rect| rect.is_finite()) {
        let size = (rect.size() * zoom).round().into();
        if valid_window_size(size) {
            ui.window_size = size;
        }
    }
}

fn valid_window_size([w, h]: [f32; 2]) -> bool {
    w.is_finite() && h.is_finite() && w >= 960.0 && h >= 600.0
}

/// A saved window size, or the default when the prefs file holds nonsense (NaN, negative, tiny).
fn sane_window_size([w, h]: [f32; 2]) -> [f32; 2] {
    if valid_window_size([w, h]) { [w.min(16_384.0), h.min(16_384.0)] } else { [1600.0, 1000.0] }
}

#[cfg(test)]
mod tests {
    use super::{UiState, config, recovery_process_arguments, relaunch_arguments, remember_root_window, sane_window_size, set_title};
    use crate::launch_profile::tests::TempDir;
    use egui::{Pos2, RawInput, Rect, ViewportId, ViewportInfo, pos2, vec2};
    use soundcraft_ui_egui::SessionHandover;
    use std::ffi::OsString;
    use std::path::Path;

    fn window_input(window: ViewportInfo, screen_rect: Option<Rect>) -> RawInput {
        RawInput { screen_rect, viewports: [(ViewportId::ROOT, window)].into_iter().collect(), ..Default::default() }
    }

    #[test]
    fn window_size_without_position_survives_preferences_reload() -> Result<(), Box<dyn std::error::Error>> {
        let directory = TempDir::new("soundcraft-window-size");
        let path = directory.path().join("ui.json");
        std::fs::write(&path, br#"{"window_size":[1700,950],"preferences_window_pos":[40,80]}"#)?;
        let mut prefs = config::load_ui(&path).map_err(|error| error.to_string())?.ok_or("legacy preferences missing")?;
        assert_eq!(prefs.window_size, [1700.0, 950.0]);

        let window = ViewportInfo { native_pixels_per_point: Some(1.5), maximized: Some(false), ..Default::default() };
        let client = Rect::from_min_size(Pos2::ZERO, vec2(1056.0, 656.0));
        remember_root_window(&mut prefs, &window_input(window, Some(client)), 1.25);
        config::save_ui(&path, &prefs)?;
        let reopened = config::load_ui(&path).map_err(|error| error.to_string())?.ok_or("saved preferences missing")?;

        assert_eq!(reopened.window_size, [1320.0, 820.0]);
        assert_eq!(sane_window_size(reopened.window_size), [1320.0, 820.0]);
        assert_eq!(reopened.preferences_window_pos, Some([40.0, 80.0]));
        Ok(())
    }

    #[test]
    fn window_size_capture_prefers_the_inner_rect_and_keeps_the_last_normal_size() {
        let mut prefs = UiState::default();
        let inner = Rect::from_min_size(pos2(55.0, 35.0), vec2(1250.0, 760.0));
        let client = Rect::from_min_size(Pos2::ZERO, vec2(1920.0, 1080.0));
        let normal = ViewportInfo { maximized: Some(false), ..Default::default() };
        let positioned = ViewportInfo { inner_rect: Some(inner), ..normal.clone() };
        remember_root_window(&mut prefs, &window_input(positioned, Some(client)), 1.0);
        assert_eq!(prefs.window_size, [1250.0, 760.0]);

        let maximized = ViewportInfo { maximized: Some(true), ..normal.clone() };
        remember_root_window(&mut prefs, &window_input(maximized, Some(client)), 1.0);
        assert!(prefs.window_maximized);
        assert_eq!(prefs.window_size, [1250.0, 760.0]);

        let minimized = ViewportInfo { minimized: Some(true), ..normal.clone() };
        let fullscreen = ViewportInfo { fullscreen: Some(true), ..normal.clone() };
        let too_small = Rect::from_min_size(Pos2::ZERO, vec2(10.0, 10.0));
        let invalid = Rect::NOTHING;
        for (window, rect, zoom) in [
            (minimized, Some(client), 1.0),
            (fullscreen, Some(client), 1.0),
            (normal.clone(), None, 1.0),
            (normal.clone(), Some(too_small), 1.0),
            (normal.clone(), Some(invalid), 1.0),
            (normal, Some(client), f32::NAN),
        ] {
            remember_root_window(&mut prefs, &window_input(window, rect), zoom);
            assert_eq!(prefs.window_size, [1250.0, 760.0]);
        }
    }

    #[test]
    fn linux_open_filters_show_uppercase_files_without_adding_formats() {
        let extensions = ["scraft", "mid", "aaf", "wav", "mp3", "123"];
        let patterns = super::linux_open_extensions(&extensions);
        for ext in extensions {
            assert!(patterns.iter().any(|p| p == ext));
            assert!(patterns.contains(&ext.to_ascii_uppercase()));
        }
        assert_eq!(patterns.iter().filter(|p| *p == "123").count(), 1);
        assert!(patterns.iter().all(|p| extensions.iter().any(|ext| p.eq_ignore_ascii_case(ext))));
    }

    /// Browse in File > Import offers what the command reads: only Audio… reads any audio file (#728).
    #[test]
    fn each_import_offers_the_files_it_reads() {
        let imports: Vec<_> = soundcraft_engine::command_specs().iter().filter(|c| c.menu == ["File", "Import"]).map(|c| c.id).collect();
        for (id, ext) in [
            ("file.import_audio", "wav"),
            ("file.import_aaf", "omf"),
            ("file.import_midi", "mid"),
            ("file.import_video", "mov"),
            ("file.import_video", "mkv"),
            ("file.import_session_data", "scraft"),
            ("file.import_clip_groups", "scgrp"),
        ] {
            assert!(imports.contains(&id), "{id} is in the menu");
            assert!(super::open_filter(id, &[]).1.contains(&ext), "{id} offers .{ext} files");
        }
        for id in imports {
            assert_eq!(super::open_filter(id, &[]).1.contains(&"wav"), id == "file.import_audio", "{id}");
        }
        assert_eq!(super::open_filter("mix.load_plugin_preset", &["vstpreset"]).1, ["vstpreset"]);
    }

    /// Import and Export of a look are not menu commands, so the tests above and below don't reach them.
    #[test]
    fn a_look_is_picked_and_saved_as_a_theme_file() {
        assert_eq!(super::open_filter("ui.theme.import", &[]).1, ["json"]);
        assert_eq!(super::save_filter("ui.theme.export").map(|(_, extensions)| extensions), Some(&["json"][..]));
    }

    #[test]
    fn relaunch_args_replace_internal_flags_without_touching_file_names() {
        let args = ["--demo", "--simulate-device-loss", "1", "--gpu-recover", "old", "--control", "4444", "--", "--gpu-recover"]
            .into_iter()
            .map(OsString::from)
            .collect::<Vec<_>>();
        let out = relaunch_arguments(&args, &SessionHandover::Recover("new autosave".into()));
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
        let out = recovery_process_arguments(Some(Path::new("nightly profile")), &args, &SessionHandover::Recover("autosave dir".into()));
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

    /// The session open at the loss may not be the one the app was started with.
    #[test]
    fn a_relaunch_opens_the_saved_session_and_not_the_files_of_the_first_launch() {
        let parse = |args: Vec<OsString>| crate::launch_args::parse(crate::launch_args::command_for_profile(false), args).unwrap();
        let first = ["--no-audio", "started with.scraft"].map(OsString::from);
        let child = relaunch_arguments(&first, &SessionHandover::Open("opened later.scraft".into()));
        let args = parse(child.clone());
        assert!(args.gpu_restarted && args.no_audio && args.gpu_recover.is_none());
        assert_eq!(args.gpu_reopen.as_deref(), Some(Path::new("opened later.scraft")));
        let args = parse(relaunch_arguments(&child, &SessionHandover::Nothing));
        assert!(args.gpu_restarted && args.gpu_reopen.is_none(), "an earlier hand-over is not repeated");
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

    /// A file given at launch waits while the notice about a plugin that crashed is up: the settings
    /// notice is kept until it has been opened too, as its status line replaces the settings notice.
    #[test]
    fn a_file_waiting_for_the_crash_notice_keeps_the_settings_notice_pending() {
        use soundcraft_dsp::plugin_activity::{Action, Note};
        let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
        assert!(!super::launch_files_busy(&app));
        app.plugin_crash_notices = vec![Note { plugin: "Bad Reverb".into(), format: "VST3".into(), action: Action::SetUp }];
        soundcraft_ui_egui::dialogs::open_path(&mut app, std::path::Path::new("Launch.scraft"));
        assert!(super::launch_files_busy(&app));
    }

    /// The save dialog keeps the extension of the name its command suggests: a filter for other files would replace it.
    #[test]
    fn each_save_dialog_offers_the_kind_of_file_its_command_writes() {
        let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
        for id in [
            "session.save_as",
            "session.save_copy",
            "session.save_template",
            "file.export_selected_tracks_as_session",
            "file.export_session_text",
            "file.export_sibelius",
            "file.print_score",
            "file.export_clip_groups",
            "track.save_preset",
        ] {
            assert!(app.dialogs.open_for_command(&app.engine, id), "{id}");
            let Some(soundcraft_ui_egui::dialogs::Dialog::PathPrompt { path, .. }) = &app.dialogs.open else {
                panic!("{id}: {:?}", app.dialogs.open)
            };
            let suggested = std::path::Path::new(path).extension().and_then(std::ffi::OsStr::to_str);
            assert_eq!(super::save_filter(id).map_or(&[][..], |(_, extensions)| extensions), suggested.as_slice(), "{id}");
        }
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
