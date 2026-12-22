//! Integration tests, built as one test binary: each file is a module.

#[path = "../../../clap-host/tests/common/mod.rs"]
mod clap_fixture;
#[path = "../common/mod.rs"]
mod common;

mod fixture_e2e;
mod scanner_independence;
