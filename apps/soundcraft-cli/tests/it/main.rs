//! Integration tests, built as one test binary: each file is a module.

#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[path = "../../../../crates/clap-host/tests/common/mod.rs"]
mod clap_fixture;
#[path = "../common.rs"]
mod common;

#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod behaviour;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod cli;
mod closed_stdout;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod man_and_completions;
#[cfg(unix)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod open_files;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod run;
mod script_status;
#[cfg(all(unix, feature = "devices"))]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod stop_signals;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod typical_project;
mod typical_session;
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod waveform_cache;
