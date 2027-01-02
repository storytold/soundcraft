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

#[cfg(target_os = "macos")]
mod apple_events;
#[cfg(test)]
mod build_channel;
mod build_flavor;
mod config;
mod control_server;
#[cfg(any(target_os = "macos", windows))]
mod drag_pointer;
mod env;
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
mod start_failure;
mod switch;
#[cfg(all(unix, not(target_os = "macos")))]
mod x11_errors;

use env::Env;
use soundcraft_dsp::plugin_activity;
use soundcraft_engine::Engine;
use soundcraft_ui_egui::localization::{self, Language};
use soundcraft_ui_egui::{Services, SoundApp, UiState, dialogs, os_window, video_window};

/// The window's app, its logger, the environment, the settings notice that a file still loading at
/// launch may have replaced on the status line (put back once it is done), on macOS the menu, the
/// queue of Apple events and the held window, and on Windows what sends for overdue frames.
struct App(
    SoundApp,
    Option<&'static logging::AppLogger>,
    Env,
    Option<String>,
    #[cfg(target_os = "macos")] Option<native_menu::NativeMenu>,
    #[cfg(target_os = "macos")] apple_events::AppleEvents,
    #[cfg(target_os = "macos")] Option<HeldWindow>,
    #[cfg(windows)] Option<overdue::Overdue>,
);

/// The windows eframe has open, and what it can't do itself for those of immediate viewports. Such as the Mix window's
/// say about a finger that the system takes back (Wayland), and the plugin windows' handles.
#[cfg(not(target_os = "macos"))]
#[derive(Default)]
struct OpenWindows(std::sync::Mutex<Vec<(eframe::ViewportWindowKey, std::sync::Weak<winit::window::Window>)>>);

#[cfg(not(target_os = "macos"))]
impl OpenWindows {
    fn list(&self) -> std::sync::MutexGuard<'_, Vec<(eframe::ViewportWindowKey, std::sync::Weak<winit::window::Window>)>> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn native(&self, viewport: egui::ViewportId) -> Option<usize> {
        let window = self.list().iter().find(|(key, _)| key.viewport_id() == viewport)?.1.upgrade()?;
        native_window(&*window)
    }
}

/// The system's name for `window`: an `HWND` or an X11 window id. `None` on Wayland, where no other window can go
/// inside it.
#[cfg(not(target_os = "macos"))]
fn native_window(window: &impl winit::raw_window_handle::HasWindowHandle) -> Option<usize> {
    use winit::raw_window_handle::RawWindowHandle;
    match window.window_handle().ok()?.as_raw() {
        RawWindowHandle::Win32(handle) => usize::try_from(handle.hwnd.get()).ok(),
        RawWindowHandle::Xlib(handle) => usize::try_from(handle.window).ok(),
        RawWindowHandle::Xcb(handle) => usize::try_from(handle.window.get()).ok(),
        _ => None,
    }
}

#[cfg(not(target_os = "macos"))]
impl eframe::ViewportHooks for OpenWindows {
    fn raw_input(&self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        soundcraft_ui_egui::mix_window::separate_raw_input(ctx, raw);
    }

    fn window_attached(&self, key: eframe::ViewportWindowKey, window: std::sync::Weak<winit::window::Window>) {
        self.list().push((key, window));
    }

    fn window_detached(&self, key: eframe::ViewportWindowKey) {
        self.list().retain(|(open, _)| *open != key);
    }
}

/// Adds `notice` after what the status line says and has screen readers hear the whole line.
fn say_notice(ui: &mut UiState, notice: &str) {
    let line = if ui.status.is_empty() { notice.to_owned() } else { format!("{} {notice}", ui.status) };
    ui.say(line);
}

/// Whether a session or audio file given at launch is still waiting for the notice about a plugin
/// that crashed, is being read or decoded, or waits for the answer about the open session's changes.
fn launch_files_busy(app: &SoundApp) -> bool {
    !app.open_after_crash_notice.is_empty() || app.opening.pending() || app.dialogs.deciding_save() || app.imports.busy()
}

/// Sends the title only when it changes, remembered here as X11 and Wayland can't read it back.
fn set_title(ctx: &egui::Context, title: String) {
    let id = egui::Id::unique("window_title");
    if ctx.data(|d| d.get_temp::<String>(id)).as_deref() != Some(title.as_str()) {
        ctx.data_mut(|d| d.insert_temp(id, title.clone()));
        ctx.send_viewport_cmd(egui::ViewportCommand::Title(title));
    }
}

#[cfg(target_os = "macos")]
type HeldWindow = (objc2::rc::Weak<objc2_app_kit::NSWindow>, bool);

/// A title change can still be queued when the modal opens. Match the root's content view instead.
#[cfg(target_os = "macos")]
fn hold_still(held: &mut Option<HeldWindow>, blocked: bool, frame: &eframe::Frame) {
    use eframe::wgpu::rwh::{HasWindowHandle, RawWindowHandle};
    if !blocked {
        if let Some((window, movable)) = held.take()
            && let Some(window) = window.load()
        {
            window.setMovable(movable);
        }
        return;
    }
    if held.is_some() {
        return;
    }
    let Some(mtm) = objc2::MainThreadMarker::new() else { return };
    let Ok(handle) = frame.window_handle() else { return };
    let RawWindowHandle::AppKit(root) = handle.as_raw() else { return };
    for window in objc2_app_kit::NSApplication::sharedApplication(mtm).windows() {
        if window.contentView().is_some_and(|view| std::ptr::eq(objc2::rc::Retained::as_ptr(&view).cast(), root.ns_view.as_ptr())) {
            *held = Some((objc2::rc::Weak::from_retained(&window), window.isMovable()));
            window.setMovable(false);
            break;
        }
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
        if let Some(logger) = self.1 {
            logger.report_audio_thread();
        }
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.4 {
            menu.process(&mut self.0);
        }
        #[cfg(windows)]
        watch(self.4.as_ref(), false);
        hand_over_monitors(&mut self.0, frame);
        self.0.guarded(|app| app.logic(ctx));
        // The files given at launch are done: a session opening or an import placed replaced the
        // status line, so the settings notice goes back on it unless it is still there.
        if self.3.is_some()
            && !launch_files_busy(&self.0)
            && let Some(notice) = self.3.take().filter(|notice| !self.0.ui.status.contains(notice.as_str()))
        {
            say_notice(&mut self.0.ui, &notice);
        }
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.4 {
            menu.sync(&mut self.0);
        }
        // Files dropped on the window: audio on an instrument track or a Sampler window loads
        // the sampler; otherwise sessions open and audio/MIDI import.
        dialogs::open_dropped_files(&mut self.0);
        // Files opened from Finder and the Dock's Quit (see `apple_events`).
        #[cfg(target_os = "macos")]
        apple_events::apply(&mut self.0, ctx, self.5.pending());
        if self.0.quit_requested {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        soundcraft_ui_egui::fit_window_to_screen(ctx);
        self.0.ui.ui_scale = self.0.extra.ui_scale;
        // Saved now rather than at exit: the recent list matters most after a crash.
        if self.0.take_recent_changed() {
            save_prefs(&self.2, &self.0.ui);
        }
        // With the system menu bar there is no egui bar showing the window and dirty state, so the
        // title carries them; elsewhere the egui menu bar already does.
        let app_name = os_window::name_for(os_window::identity());
        let document = (self.0.engine.session().name.as_str(), self.0.engine.is_dirty());
        let title = if self.0.native_menu_bar {
            // With Mix in its own window, the main window shows Edit whatever `ui.window` holds.
            let section = if self.0.ui.window == soundcraft_ui_egui::MainWindow::Edit || self.0.ui.mix_separate { "Edit" } else { "Mix" };
            soundcraft_ui_egui::os_title_with_section(app_name, Some(document), section)
        } else {
            soundcraft_ui_egui::os_title(app_name, Some(document.0))
        };
        set_title(ctx, title);
        // Last: the runtime's close path, which asks about unsaved changes before the window closes.
        self.0.close_path(ctx);
        // `ui` doesn't follow while the window is hidden.
        #[cfg(windows)]
        watch_for_overdue_frames(&self.0, &mut self.4, ctx, frame);
    }
    /// Forward raw input to the shared app hook so scripted gestures and host-key protection behave like the desktop
    /// shell.
    fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        // First: the app's hook finds its scripted keys by their place after the host's input.
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.4 {
            menu.raw_input(raw);
        }
        #[cfg(any(target_os = "macos", windows))]
        drag_pointer::feed(ctx, raw);
        // egui-winit measured the window at this zoom. Capture it before a UI pass can change zoom.
        remember_root_window(&mut self.0.ui, raw, ctx.zoom_factor());
        self.0.raw_input_hook(ctx, raw);
        self.0.before_input(ctx, raw);
    }
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        #[cfg(windows)]
        watch(self.4.as_ref(), false);
        soundcraft_ui_egui::framework::before_ui(ui.ctx(), &*frame);
        #[cfg(target_os = "macos")]
        hold_still(&mut self.6, soundcraft_ui_egui::main_window_blocked(ui.ctx()), frame);
        #[cfg(target_os = "macos")]
        let mix_separate = self.0.ui.mix_separate;
        self.0.guarded(|app| app.ui(ui));
        // The system menu bar syncs in `logic`, before this pass: ask for another pass when the
        // Mix window was opened or closed here, so the menu's tick follows at once.
        #[cfg(target_os = "macos")]
        if self.0.ui.mix_separate != mix_separate {
            ui.ctx().request_repaint();
        }
        #[cfg(target_os = "macos")]
        if let Some(menu) = &mut self.4 {
            menu.after_ui(&mut self.0);
        }
        #[cfg(windows)]
        watch_for_overdue_frames(&self.0, &mut self.4, ui.ctx(), frame);
    }
    fn on_exit(&mut self) {
        let started = std::time::Instant::now();
        #[cfg(windows)]
        watch(self.4.as_ref(), false);
        if let Some(mut bounce) = self.0.bounce.take()
            && let Err(error) = bounce.wait_for_publication()
        {
            log::warn!("bounce publication on exit: {error}");
        }
        self.0.close_autosave();
        self.0.wait_for_clip_export();
        save_prefs(&self.2, &self.0.ui);
        // Unloading plugins below can take seconds on this thread, during which the window would
        // read "Not responding": it goes first, the process ends when the plugins are gone.
        soundcraft_vst3_host::hide_windows_for_exit();
        if let Some(logger) = self.1 {
            logger.report_audio_thread();
        }
        // The system Quit (⌘Q) ends the process from inside the event loop, so `run_native` never
        // returns: release the plugin instances of a running render and of the player, shut plugin
        // hosting down here, and start the helper of an update that waits for the app to close.
        let unloading = std::time::Instant::now();
        self.0.stop_background_work();
        self.0.set_player(None);
        let player_stopped = unloading.elapsed();
        soundcraft_engine::shutdown_plugin_hosts();
        log::info!(
            "exit: saved in {:?}, player and plugin instances released in {player_stopped:?}, plugin modules unloaded in {:?}",
            unloading.duration_since(started),
            unloading.elapsed().saturating_sub(player_stopped)
        );
        self.0.start_pending_update();
        // The binary's last step: on Nightly, finishing the session-health record. macOS ends the
        // process from inside AppKit's terminate, so this is that channel's only exit path.
        self.0.services.run_exit_hook();
    }
}

fn prefs_path(env: &Env) -> Option<std::path::PathBuf> {
    env.config_dir.as_ref().map(|b| b.join("ui.json"))
}

/// A run with no saved profile starts in the language the desktop asks for, so a Chinese
/// desktop opens in Chinese instead of English; the choice is then saved with the rest of the UI
/// state and changes only through the menu or `ui.language`.
fn fresh_state(language: Language) -> UiState {
    log::info!("no saved settings: interface language `{}` from the desktop locale", language.id());
    UiState { language, ..UiState::default() }
}

/// Runs without preferences (`SOUNDCRAFT_NO_PREFS`, agents' test runs) neither read nor write them.
fn load_prefs(env: &Env) -> Option<config::Start> {
    load_prefs_from(env, localization::desktop_language)
}

/// [`load_prefs`] with the desktop's language passed in, so a test can stand in for the desktop.
fn load_prefs_from(env: &Env, desktop: impl FnOnce() -> Language) -> Option<config::Start> {
    if !env.prefs_enabled() {
        return None;
    }
    let path = prefs_path(env)?;
    let first_run = matches!(path.try_exists(), Ok(false));
    let mut start = config::start_ui(&path);
    if first_run {
        start.ui = fresh_state(desktop());
    }
    Some(start)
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
        "window.shortcuts" => ("Keyboard Shortcuts", &["json"]),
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
        open_midi_studio: open_midi_studio(),
        ..Services::default()
    }
}

/// Setup › MIDI › MIDI Studio: on macOS, Audio MIDI Setup, where MIDI devices are named (Pro Tools
/// Reference Guide p.196). Other systems have no such app.
fn open_midi_studio() -> Option<soundcraft_ui_egui::OpenMidiStudioFn> {
    if cfg!(target_os = "macos") {
        Some(Box::new(|| {
            // `open -b` launches the app by bundle id, or brings it forward if it is running.
            let status = std::process::Command::new("/usr/bin/open").args(["-b", "com.apple.audio.AudioMIDISetup"]).status()?;
            if status.success() { Ok("Audio MIDI Setup".to_string()) } else { Err(soundcraft_ui_egui::MidiStudioError::Exited(status)) }
        }))
    } else {
        None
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
        "window.shortcuts" => Some(("Keyboard Shortcuts", &["json"])),
        "file.export_aaf" => Some(("AAF", &["aaf"])),
        "track.save_preset" => None,
        "ui.theme.export" => Some(("Theme", &["json"])),
        _ => Some(("SoundCraft Session", &["scraft"])),
    }
}

/// The window's agents link: the ArtCraft Launcher's switch (with the suite's `AI-MCP` flag) or
/// SoundCraft's own consent (without it), the agent settings saved in the
/// settings folder `dir` (where `soundcraft-cli mcp` reads them) and the folders agent requests run
/// in. With `--control` the launch options manage the control channel for the whole run instead.
fn agents(ctx: &egui::Context, dir: Option<std::path::PathBuf>, control_port: Option<u16>) -> soundcraft_ui_egui::agents::Agents {
    use soundcraft_automation::agents as cli;
    // A file a crashed (or, on macOS, quit) launch left behind names a port nothing serves.
    if let Some(dir) = &dir {
        craft_control::agents::remove_stale_connection(dir);
    }
    let switch = craft_control::agents::AgentSwitch::watch(cli::LAUNCHER_APP_ID, {
        let ctx = ctx.clone();
        move || ctx.request_repaint()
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

/// For a helper that tries a plugin: macOS lists it as an app of its own once the plugin touches the window system. As an
/// accessory it gets no Dock icon, and a window the plugin opens (a licence dialog, say) can still be used.
#[cfg(target_os = "macos")]
fn stay_out_of_the_dock() {
    use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
    if let Some(main_thread) = objc2::MainThreadMarker::new() {
        NSApplication::sharedApplication(main_thread).setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    }
}

fn main() -> eframe::Result {
    // A plugin-scan helper, started by the app itself to load one plugin file out of process
    // (`soundcraft_vst3_host::isolated`): answer and exit before anything else, so it never opens
    // a window, the user's log file or a launch profile.
    let helper_args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    #[cfg(target_os = "macos")]
    if helper_args.get(2).is_some_and(|arg| arg == soundcraft_clap_host::isolated::TRY_ARG) {
        stay_out_of_the_dock();
    }
    if let Some(code) =
        soundcraft_vst3_host::isolated::worker_main(&helper_args).or_else(|| soundcraft_clap_host::isolated::worker_main(&helper_args))
    {
        std::process::exit(code);
    }
    soundcraft_engine::register_plugin_ui_thread();
    let Some(arguments) = prepare_launch() else { return Ok(()) };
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
    soundcraft_engine::open_files::allow_many();
    // Help, version and usage errors print and exit here, before a window or a log file exists.
    let launch = launch_args::parse(launch_args::command_for_profile(launch_profile::current().is_nightly()), arguments).unwrap_or_else(|e| e.exit());
    // After the arguments and the logger: reading resolves the settings folder, which creates it,
    // and a malformed switch is logged.
    let mut env = Env::read();
    let (demo, no_audio, no_update_check, control_port) = (launch.demo, launch.no_audio, launch.no_update_check, launch.control_port);
    let files = launch.files;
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

    // Before the event loop starts: the Finder double-click that launched the app arrives as an
    // Apple event while it finishes launching, before the first frame.
    #[cfg(target_os = "macos")]
    let apple_events = apple_events::AppleEvents::install();
    let mut engine = if demo { soundcraft_engine::demo::demo_engine() } else { Engine::default() };
    // Plugin favorites and hidden plugins are kept per user, beside `ui.json`; with saved
    // preferences turned off they last for this run only.
    if let Some(dir) = env.config_dir.as_ref().filter(|_| env.prefs_enabled()) {
        engine.set_settings_dir(dir);
    }
    // Early, so the scan has a head start: in helper processes it runs off this thread, reusing
    // what the plugin-scan cache holds for files that have not changed. Without them the scan
    // would run here and hold the window back, so it waits until a plugin is actually wanted.
    if soundcraft_vst3_host::isolated::enabled() {
        let _ = soundcraft_vst3_host::scan_in_background();
    } else {
        log::info!("VST3: plugins are scanned when they are first needed, not at start-up");
    }
    let config::Start { ui: prefs, notice: settings_notice, save } = load_prefs(&env).unwrap_or_default();
    env.keep_settings_file = !save;
    // The start-up failure dialog speaks the user's language, even when the window never opens.
    let language = prefs.language;
    #[cfg(any(unix, windows))]
    {
        engine.set_media_catalog(prefs.media_catalog.clone());
        engine.catalog_index = env.config_dir.as_ref().map(|d| d.join("media-catalog.sqlite"));
    }
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(os_window::name_for(os_window::identity()))
            .with_inner_size(sane_window_size(prefs.window_size))
            .with_maximized(prefs.window_maximized)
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
    // The menu bar's key equivalents for the Mix window, whose input the app's hook doesn't see.
    #[cfg(target_os = "macos")]
    let other_viewports = std::sync::Arc::new(native_menu::OtherViewports::default());
    #[cfg(target_os = "macos")]
    {
        options.viewport_hooks = Some(other_viewports.clone());
    }
    // Elsewhere the Mix window's input has the app's say about a finger that the system takes back (Wayland).
    #[cfg(not(target_os = "macos"))]
    let open_windows = std::sync::Arc::new(OpenWindows::default());
    #[cfg(not(target_os = "macos"))]
    {
        options.viewport_hooks = Some(open_windows.clone());
    }
    // Before eframe creates the wgpu instance: on Windows DirectX 12 with FXC, or wgpu's OpenGL
    // backend when no DirectX 12 adapter but Windows' software renderer exists (see graphics.rs).
    #[cfg(target_os = "windows")]
    let renderer = graphics::prepare(&mut options);
    #[cfg(target_os = "windows")]
    let fallback_options = options.clone();
    // Set when OpenGL could not start and DirectX 12 draws on Windows' software renderer instead.
    #[cfg(target_os = "windows")]
    let software_notice = &std::cell::Cell::new(false);
    // winit has no file drag-and-drop on Wayland (only on X11), so dropping files from the file
    // manager showed a "no" cursor. Run through XWayland when it's there; SOUNDCRAFT_WAYLAND=1
    // keeps the native Wayland backend.
    #[cfg(all(unix, not(target_os = "macos")))]
    let forced_x11 = env.use_xwayland(std::env::var_os("DISPLAY").as_ref());
    #[cfg(not(all(unix, not(target_os = "macos"))))]
    let forced_x11 = false;
    #[cfg(all(unix, not(target_os = "macos")))]
    if forced_x11 {
        options.event_loop_builder = Some(Box::new(|b| {
            use winit::platform::x11::EventLoopBuilderExtX11;
            b.with_x11();
        }));
    }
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
    let notice_shown_in_callback = unclean_notice_shown.clone();
    let nightly_session: nightly_session::Shared = std::sync::Arc::new(std::sync::Mutex::new(nightly_session));
    // The app's exit hook is the controlled return on macOS, where every quit ends the process
    // inside AppKit's terminate and `run_native` never returns.
    #[cfg(target_os = "macos")]
    let finish_at_exit = {
        let shared = nightly_session.clone();
        let shown = unclean_notice_shown.clone();
        move || {
            plugin_activity::finish();
            control_server::remove_token();
            nightly_session::finish_once(&shared, shown.load(std::sync::atomic::Ordering::Relaxed));
        }
    };
    let plugin_activity_dir = env.config_dir.as_ref().filter(|_| env.prefs_enabled()).map(|d| d.join("plugin-activity"));
    let create_app = move |cc: &eframe::CreationContext<'_>| -> Result<Box<dyn eframe::App>, Box<dyn std::error::Error + Send + Sync>> {
        soundcraft_ui_egui::framework::install(&cc.egui_ctx, forced_x11)?;
        #[cfg(all(unix, not(target_os = "macos")))]
        x11_errors::ignore_other_connections(cc);
        // Before anything loads a plugin, and only once there is a window to say it in.
        if let Some(dir) = &plugin_activity_dir {
            let previous = plugin_activity::take_previous(dir);
            engine.plugin_crashes = previous.notes;
            engine.crashed_playing = previous.playing;
            if let Err(e) = plugin_activity::start(dir) {
                log::warn!("a plugin that crashes SoundCraft won't be named at the next launch: {e}");
            }
        }
        plugin_activity::hold(&engine.plugin_crashes);
        for n in &engine.plugin_crashes {
            log::warn!("the last run ended inside plugin {} ({}): {:?}", n.plugin, n.format, n.action);
        }
        // Which plugin it was isn't known: all of them stay off until the person has chosen. When one can be named, only
        // that one is held.
        let playback_crash = engine.crashed_playing.clone().filter(|_| engine.plugin_crashes.is_empty());
        if let Some(session) = &playback_crash {
            log::warn!("the last run ended while \"{session}\" played through installed plugins");
            plugin_activity::hold_all();
        }
        let plugin_crash_notices = engine.plugin_crashes.clone();
        let player = if no_audio {
            None
        } else {
            // Where the input is the output's own device on ASIO or Core Audio, it opens before the
            // output (see `Player::with_input`); otherwise on the first record or monitor.
            Some(soundcraft_playback::Player::with_input(engine.session_arc(), engine.state_generations(), &prefs.audio))
        };
        let mut app = SoundApp::new(engine, player, services());
        app.plugin_crash_notices = plugin_crash_notices;
        app.playback_crash = playback_crash;
        // A hosted plugin's editor goes inside its window where the system can put one window in another.
        #[cfg(not(target_os = "macos"))]
        if native_window(cc).is_some() {
            app.services.native_window = Some(Box::new(move |viewport| open_windows.native(viewport)));
        }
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
        app.extra.ui_scale = prefs.ui_scale;
        app.set_ui_state(prefs);
        // The Nightly window has no control server: no inherited port, no stable token file.
        if let Some(port) = control_port.filter(|_| !launch_profile::current().is_nightly()) {
            let rx = control_server::start(port, cc.egui_ctx.clone(), env.config_dir.as_deref());
            app = app.with_control(rx);
        }
        // Agents in the open window: while agents may use SoundCraft (Let AI agents use this window on
        // Preferences › AI Agents; with the `AI-MCP` flag, the ArtCraft Launcher's switch), the
        // window serves agents and publishes where. Not in a Nightly
        // session, which the launcher doesn't list, nor in a run without preferences.
        if !launch_profile::current().is_nightly() && env.prefs_enabled() {
            app = app.with_agents(agents(&cc.egui_ctx, env.config_dir.clone(), control_port));
        }
        if previous_nightly_unclean || session_health_warning {
            app.ui.status = if previous_nightly_unclean && app.playback_crash.is_some() {
                // The question already says so.
                String::new()
            } else if previous_nightly_unclean {
                "The previous SoundCraft Nightly session did not finish normally. You can report a problem from About. No diagnostics have been sent."
                    .to_owned()
            } else {
                "SoundCraft Nightly could not record session health in its private profile; abnormal-exit detection is unavailable.".to_owned()
            };
            notice_shown_in_callback.store(previous_nightly_unclean, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(target_os = "macos")]
        {
            app.services.at_exit = Some(Box::new(finish_at_exit));
        }
        // While a crash notice is up they wait until it is closed.
        for f in &files {
            dialogs::open_path(&mut app, f);
        }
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
        let mut settings_notice = settings_notice;
        if let Some(notice) = &settings_notice {
            say_notice(&mut app.ui, notice);
            if !launch_files_busy(&app) {
                settings_notice = None;
            }
        }
        #[cfg(target_os = "macos")]
        apple_events.connect(&cc.egui_ctx);
        // If the system menu bar cannot be built, keep the egui menu bar rather than fail to start.
        #[cfg(target_os = "macos")]
        let menu = match native_menu::NativeMenu::new(&app, &cc.egui_ctx, other_viewports) {
            Ok(m) => {
                app.native_menu_bar = true;
                Some(m)
            }
            Err(e) => {
                log::warn!("system menu bar unavailable, using the in-window menu bar: {e}");
                None
            }
        };
        Ok(Box::new(App(
            app,
            logger,
            env,
            settings_notice,
            #[cfg(target_os = "macos")]
            menu,
            #[cfg(target_os = "macos")]
            apple_events,
            #[cfg(any(target_os = "macos", windows))]
            None,
        )))
    };
    // Kept outside eframe, so a window whose graphics did not start can be opened again.
    let create_app = std::cell::RefCell::new(Some(create_app));
    let open_window = |options| {
        eframe::run_native(
            os_window::name_for(os_window::identity()),
            options,
            Box::new(|cc| match create_app.borrow_mut().take() {
                Some(create_app) => create_app(cc),
                None => Err("SoundCraft's window was already created".into()),
            }),
        )
    };
    let result = open_window(options);
    // OpenGL failed before SoundCraft was created (for example, when only Windows' own OpenGL 1.1
    // is there): open the window again on DirectX 12, which then draws on Windows' software
    // renderer, and say so once.
    #[cfg(target_os = "windows")]
    let result = match result {
        Err(eframe::Error::Wgpu(error)) if renderer == graphics::Renderer::Gl && create_app.borrow().is_some() => {
            log::warn!("Windows graphics: OpenGL could not start ({error}); falling back to DirectX 12 on the software renderer");
            software_notice.set(true);
            let mut options = fallback_options;
            graphics::configure(&mut options, &graphics::Renderer::Dx12, eframe::wgpu::Dx12Compiler::from_env());
            open_window(options)
        }
        result => result,
    };
    // A controlled return, even for a handled start-up error. On macOS a window that was created
    // has already finished in its exit hook, so this is then a no-op.
    plugin_activity::finish();
    control_server::remove_token();
    nightly_session::finish_once(&nightly_session, unclean_notice_shown.load(std::sync::atomic::Ordering::Relaxed));
    // Say why instead of exiting silently (`start_failure`). The session has finished first: the
    // process may be ended from outside while the dialog is up, and the next start should not
    // then report this one as interrupted. The wait on the dialog is bounded, so a run with no
    // desktop to show it on still returns the error.
    if let Err(e) = &result {
        start_failure::report(e, language);
    }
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
    use super::{UiState, config, fresh_state, remember_root_window, sane_window_size, set_title};
    use crate::launch_profile::tests::TempDir;
    use egui::{Pos2, RawInput, Rect, ViewportId, ViewportInfo, pos2, vec2};
    use soundcraft_ui_egui::localization::Language;

    fn window_input(window: ViewportInfo, screen_rect: Option<Rect>) -> RawInput {
        RawInput { screen_rect, viewports: [(ViewportId::ROOT, window)].into_iter().collect(), ..Default::default() }
    }

    #[test]
    fn a_profile_without_saved_settings_starts_in_the_desktop_language() {
        let state = fresh_state(Language::SimplifiedChinese);
        assert_eq!(state.language, Language::SimplifiedChinese);
        // Only the language follows the locale; the rest is the ordinary default.
        assert_eq!(state.show_tracks_list, UiState::default().show_tracks_list);
    }

    #[test]
    fn a_saved_profile_keeps_its_language_over_the_desktop_locale() {
        let directory = std::env::temp_dir().join(format!("soundcraft-language-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        let env = super::Env { config_dir: Some(directory.clone()), ..Default::default() };
        let chinese_desktop = || Language::SimplifiedChinese;
        // A profile with no ui.json yet follows the desktop...
        assert_eq!(super::load_prefs_from(&env, chinese_desktop).map(|start| start.ui.language), Some(Language::SimplifiedChinese));
        // ...and once settings exist their saved choice wins, including English on a Chinese desktop.
        std::fs::write(directory.join("ui.json"), br#"{"language":"en"}"#).unwrap();
        assert_eq!(super::load_prefs_from(&env, chinese_desktop).map(|start| start.ui.language), Some(Language::English));
        std::fs::remove_dir_all(&directory).unwrap();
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

    /// A launch file that stops at the question about the open session's changes is not done: the
    /// settings notice waits for the session that replaces it on the status line.
    #[test]
    fn a_launch_file_holding_the_save_question_keeps_the_settings_notice_pending() {
        let directory = TempDir::new("soundcraft-save-question-notice");
        let path = directory.path().join("Song.scraft").to_string_lossy().into_owned();
        let mut app = soundcraft_ui_egui::SoundApp::new(soundcraft_engine::demo::demo_engine(), None, super::Services::default());
        app.run("session.save_as", serde_json::json!({"path": path})).unwrap();
        app.run("track.new", serde_json::json!({"name": "Vocal"})).unwrap();
        assert!(!super::launch_files_busy(&app), "nothing of a launch file is under way yet");
        soundcraft_ui_egui::dialogs::run_or_ask(&mut app, "session.open", serde_json::json!({"path": path})).unwrap();
        // A small session can be read in the same call, which then leaves the question up.
        while app.opening.busy() && app.dialogs.open_name().is_none() {
            std::thread::sleep(std::time::Duration::from_millis(5));
            soundcraft_ui_egui::opening::step(&mut app);
        }
        assert_eq!(app.dialogs.open_name(), Some("save_changes"));
        assert!(!app.opening.busy(), "no read is in flight while the question is up");
        assert!(super::launch_files_busy(&app), "the launch file still waits for the answer");
        // With the question gone, nothing of the launch file is left to wait for.
        app.dialogs.open = None;
        assert!(!super::launch_files_busy(&app));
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
