//! `soundcraft-cli`: SoundCraft without a window. `run` is the whole program, so it can be tested
//! in-process as well as through the binary. `soundcraft-cli --help` lists the subcommands.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

::core::cfg_select! { craft_wingman => { ::craft_ai_agents::wingman::host!(); } _ => {
#[macro_use]
mod output;

mod app;
mod args;
mod catalog;
mod convert;
mod error;
mod info;
pub mod logger;
mod mcp;
mod session;

use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};

use clap::CommandFactory;

use app::app;
use args::{Cli, Command, parse};
use catalog::{commands, describe, parity};
use convert::convert;
use error::CliError;
use info::info;
use mcp::mcp;
use session::{run_cmds, script};

/// A Launcher-only protocol argument, in either the separate or the `=` form. Everything after
/// `--` is a file name, so it is not inspected.
fn launcher_protocol_flag(args: &[OsString]) -> Option<&'static str> {
    for arg in args {
        if arg == "--" {
            break;
        }
        let text = arg.to_string_lossy();
        if text == "--launch-profile" || text.starts_with("--launch-profile=") {
            return Some("--launch-profile");
        }
        if text == "--profile-root" || text.starts_with("--profile-root=") {
            return Some("--profile-root");
        }
    }
    None
}

/// The command line's clap definition.
pub fn command() -> clap::Command {
    Cli::command()
}

/// Run the CLI on its arguments (without the program name), writing results to `out` and
/// diagnostics to `err`. Returns the process exit code: 0 on success, 1 on failure, 2 for a usage
/// error. Help and the version go to `out`, exit 0. Plugin hosts are shut down by the caller once
/// the process is done with every engine (see `main`).
pub fn run<I, T>(args: I, out: &mut dyn Write, err: &mut dyn Write) -> i32
where
    I: IntoIterator<Item = T>,
    T: Into<OsString>,
{
    let args: Vec<OsString> = args.into_iter().map(Into::into).collect();
    run_with_scanner(&args, out, err, |_| {})
}

/// Like [`run`], letting the binary configure its process-wide plugin scanners before dispatch.
/// A scanner with no cache folder still runs in a helper process.
pub fn run_with_scanner(args: &[OsString], out: &mut dyn Write, err: &mut dyn Write, enable: impl FnOnce(Option<PathBuf>)) -> i32 {
    // The Launcher's Nightly protocol belongs to the GUI alone. Refuse it here, with a usage error,
    // before the subcommand is parsed: `soundcraft-cli` never opens a profile root or a window.
    if let Some(flag) = launcher_protocol_flag(args) {
        let _ = writeln!(err, "soundcraft-cli: {flag} belongs to SoundCraft Nightly; this is the command-line tool");
        return 2;
    }
    // Help and the version (`help`, `-h`, `<subcommand> --help`, `-V`) come back as errors too.
    let cli = match parse(args) {
        Ok(cli) => cli,
        Err(e) => {
            let to: &mut dyn Write = if e.use_stderr() { err } else { out };
            let _ = write!(to, "{}", e.render());
            return e.exit_code();
        }
    };
    let settings = session_settings(&cli.command, session::settings_dir);
    // A scan replaces the catalog it writes. Keep the CLI's searches separate from the desktop's.
    enable(settings.as_ref().map(|dir| dir.join("cli-plugin-scan")));
    match dispatch(cli.command, settings.as_deref(), out, err) {
        Ok(()) => 0,
        Err(e) => {
            outln!(err, "error: {e}");
            1
        }
    }
}

/// Only these local commands have a settings folder for the whole run. MCP applies its roots
/// per call, so it must never give the process-wide scanners access to that folder.
fn session_settings(command: &Command, resolve: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    match command {
        Command::Run(_) | Command::Script(_) => resolve(),
        _ => None,
    }
}

fn dispatch(command: Command, settings: Option<&Path>, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), CliError> {
    match command {
        Command::Info(a) => info(&a, out, err)?,
        Command::Convert(a) => convert(&a, out)?,
        Command::Run(a) => run_cmds(&a, settings, out, err)?,
        Command::Script(a) => script(&a, settings, out, err)?,
        Command::Commands(a) => commands(&a, out),
        Command::Describe(a) => describe(&a, out)?,
        Command::App(a) => app(&a, out)?,
        Command::Mcp(a) => mcp(&a, err)?,
        Command::Parity(a) => parity(&a, out)?,
        Command::Plugins => {
            for p in soundcraft_dsp::plugins() {
                outln!(out, "{:<20} {:<22} {:?}{}", p.id, p.name, p.category, if p.is_instrument { " (instrument)" } else { "" });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod scan_tests {
    use super::*;

    #[test]
    fn only_local_sessions_resolve_persistent_scan_settings() -> Result<(), clap::Error> {
        // Even looking up the directory can write a probe beside a portable executable.
        let cases: &[(&[&str], bool)] = &[
            (&["run"], true),
            (&["script", "commands.txt"], true),
            (&["mcp", "--headless"], false),
            (&["mcp", "--connect", "1"], false),
            (&["app", "--port", "1", "engine.vst3_plugins"], false),
            (&["plugins"], false),
        ];
        for &(args, local) in cases {
            let cli = parse(&args.iter().map(OsString::from).collect::<Vec<_>>())?;
            let settings = session_settings(&cli.command, || {
                assert!(local, "{args:?} must not probe a profile for scans");
                Some(PathBuf::from("profile"))
            });
            assert_eq!(settings.is_some(), local, "{args:?}");
            assert_eq!(session_settings(&cli.command, || None), None, "no settings folder: {args:?}");
        }
        Ok(())
    }
}

#[cfg(test)]
mod launcher_protocol_tests {
    use super::*;

    #[test]
    fn the_launcher_only_protocol_is_a_usage_error_not_a_file() {
        for args in [
            vec!["--launch-profile", "nightly-v1", "--profile-root", "/tmp/profile", "--", "song.scraft"],
            vec!["--launch-profile=nightly-v1"],
            vec!["--profile-root=/tmp/profile"],
            vec!["convert", "in.wav", "--launch-profile", "nightly-v1"],
        ] {
            let (mut out, mut err) = (Vec::new(), Vec::new());
            let code = run(args.iter().map(OsString::from), &mut out, &mut err);
            assert_eq!(code, 2, "{args:?}");
            let message = String::from_utf8_lossy(&err);
            assert!(message.contains("SoundCraft Nightly"), "{args:?}: {message}");
        }
    }

    #[test]
    fn everything_after_the_delimiter_is_a_file_name() {
        let args: Vec<OsString> = ["convert", "--", "--launch-profile", "--profile-root=./x"].map(OsString::from).to_vec();
        assert_eq!(launcher_protocol_flag(&args), None);
        assert_eq!(launcher_protocol_flag(&[OsString::from("--profile-root"), OsString::from("/p")]), Some("--profile-root"));
    }
}
}} // wingman:host
