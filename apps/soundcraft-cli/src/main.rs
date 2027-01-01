//! `soundcraft-cli`: SoundCraft without a window. See the library crate for the commands.

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

fn main() {
    let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
    // A plugin-scan helper started by this program (`soundcraft_vst3_host::isolated`): answer and exit.
    if let Some(code) = soundcraft_vst3_host::isolated::worker_main(&args).or_else(|| soundcraft_clap_host::isolated::worker_main(&args)) {
        std::process::exit(code);
    }
    soundcraft_engine::register_plugin_ui_thread();
    soundcraft_cli::logger::install();
    soundcraft_cli::stop_on_ctrl_c();
    soundcraft_engine::open_files::allow_many();
    // `args_os`, not `args`: a non-Unicode argument must reach clap, not panic before anything is printed.
    let code = soundcraft_cli::run_with_scanner(&args, &mut std::io::stdout(), &mut std::io::stderr(), enable_plugin_scans);
    // The subcommand's engine and its plugin instances are gone by now. This is process teardown,
    // so it lives here and not in `run`, which tests call many times in one process.
    soundcraft_engine::shutdown_plugin_hosts();
    // A short command can be done before the waveform overviews of the takes it opened are saved.
    if !soundcraft_engine::io::finish_overviews(std::time::Duration::from_secs(10)) {
        log::warn!("some waveform overviews were not saved in time; the next open builds them again");
    }
    std::process::exit(code);
}

/// Scan in helper copies of this program so a plugin crash does not abort the command. Runs after
/// `logger::install()`, so the warning below reaches stderr and leaves results and MCP stdio clean.
fn enable_plugin_scans(cache: Option<std::path::PathBuf>) {
    match std::env::current_exe() {
        Ok(exe) => {
            soundcraft_vst3_host::isolated::enable_for_cli(exe.clone(), cache.as_ref().map(|dir| dir.join("vst3.json")));
            soundcraft_clap_host::isolated::enable_for_cli(exe, cache.map(|dir| dir.join("clap.json")));
        }
        // Said as the app says it: without helpers a crashing plugin ends the command, and a scan
        // takes as long as loading every plugin in this process.
        Err(e) => log::warn!("plugins are scanned in-process: cannot find this program's path: {e}"),
    }
}
