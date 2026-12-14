# 0002. Unsafe code

- **Status:** Proposed
- **Date:** 2026-12-14
- **Cites:** [0001](0001-decision-records.md)

## Context

SoundCraft promises an audio callback that never blocks, allocates in steady state or panics,
and a session that a crash cannot corrupt. Safe Rust gives most of that by construction.
`unsafe` code is where those guarantees stop being checked by the compiler, so where it may
appear is an architectural decision, not a convenience.

SoundCraft must still talk to code it does not control, through interfaces defined in C or in a
C-compatible object model:

- **CLAP plugins**: shared libraries exposing a C ABI of function-pointer tables.
- **VST3 plugins**: shared libraries exposing a COM-style ABI of reference-counted interfaces
  and vtables, plus native editor windows on each desktop platform.
- **Audio Units (macOS)**: components loaded through the Audio Unit and CoreAudio C APIs.

None of these can be called from safe Rust.

### Facts today (upstream `main` at 25ef71af)

- The workspace sets `unsafe_code = "forbid"` in `[workspace.lints.rust]`. Every workspace
  crate and app inherits it with `[lints] workspace = true`, except the three plugin-host crates.
- `crates/clap-host`, `crates/vst3-host` and `crates/au-host` instead set
  `unsafe_code = "deny"` and copy the workspace clippy lints. Each `lib.rs` puts
  `#[allow(unsafe_code)]` on `mod ffi`, so the whole `ffi` module tree may use `unsafe`.
- `crates/clap-host/src/isolated.rs` and `crates/vst3-host/src/isolated.rs` also allow
  `unsafe` on three functions each, outside `ffi`: `poll` and `waitpid` (Unix) and
  `PeekNamedPipe` (Windows), used to supervise the out-of-process plugin scanner. The
  `Cargo.toml` comments in both crates say `unsafe` is allowed "solely on the FFI module",
  which is no longer accurate.
- `crates/vst3-host/tests/common/mod.rs` allows `unsafe` on three test helpers that look up
  symbols in the test fixture plugin.
- The test fixture plugins (`crates/clap-host/tests/fixture`, `crates/vst3-host/tests/fixture`)
  are separate cargo workspaces, not members of SoundCraft's, so no workspace lint applies to
  them. They implement the plugin side of each ABI, are built only by tests and are never shipped.
- No other workspace crate contains `unsafe` code.
- Every `unsafe { }` block in the three crates has a `// SAFETY:` comment just above it (a
  text search found none without), but no lint requires one.
- CLAP and VST3 types come from binding crates (`clap-sys`, `vst3`). The Audio Unit host
  declares its own `#[repr(C)]` structs in `crates/au-host/src/ffi.rs` (five of them), with no
  layout assertions.

## Constraints

- No `unsafe` in the engine, model, mix, playback, DSP, automation or UI crates: these hold the
  realtime path and the session document.
- Plugin hosting must keep working on every platform it ships on today.
- A plugin's own bugs must stay contained; isolation helpers may need OS calls with no safe
  wrapper in the standard library.
- The rule must be checkable by the compiler, not by review alone.

## Decision

1. **Forbidden by default.** `unsafe_code = "forbid"` stays the workspace setting. A crate that
   inherits it cannot opt out in code.
2. **Exceptions follow architectural responsibility.** A crate may use `unsafe` only if its job
   is to sit on a foreign ABI that safe Rust cannot reach, and only for that job. Convenience,
   speed or avoiding a dependency is not a reason. Each exception is listed below and changed
   only by amending this record.
3. **Shape of an exception.** The crate sets `unsafe_code = "deny"`, keeps the workspace
   clippy lints, and allows `unsafe` only on the modules or functions listed for it below.
4. **Every `unsafe` block carries a `// SAFETY:` comment** saying why the call is sound: which
   pointer is valid, for how long, and which thread may use it.
5. **ABI layouts.** Where a crate declares its own `#[repr(C)]` struct for a foreign ABI, it
   asserts that struct's size and alignment at compile time (`const _: () = assert!(...)`),
   wherever the expected values are known for each target.
6. **New native backends get their own crate.** A future native audio-device backend (for
   example ASIO) needs its own crate and its own amendment to this record. It must not live
   inside a plugin-host crate, because its responsibility, platforms and failure modes differ.
7. **Tests and fixtures.** Integration tests of an excepted crate may allow `unsafe` on
   individual helpers that load fixture libraries. Fixture plugins outside the workspace may use
   `unsafe` freely, since implementing the plugin side of an ABI requires it; they are never
   shipped.
8. **Dependencies are out of scope.** `unsafe` inside third-party crates is weighed when the
   dependency is added, not here.

### Current exceptions

| Crate | Responsibility | Why `unsafe` | Where |
|---|---|---|---|
| `soundcraft-clap-host` | Load and run CLAP plugins; scan them out of process | CLAP's C ABI: raw function-pointer tables, host callbacks, native editor windows | `src/ffi` tree; three OS calls in `src/isolated.rs` |
| `soundcraft-vst3-host` | Load and run VST3 plugins; scan them out of process | VST3's COM-style ABI: vtables, reference counting, host interfaces, native editor windows | `src/ffi` tree; three OS calls in `src/isolated.rs` |
| `soundcraft-au-host` | List, load and run Audio Units (macOS only) | Audio Unit and CoreAudio C APIs, render callbacks, hand-declared `#[repr(C)]` structs | `src/ffi.rs` |

## Alternatives considered

- **Allow `unsafe` per crate wherever convenient.** Spreads the audit surface into crates that
  hold the realtime path and the session.
- **One shared `unsafe` crate for all FFI.** Mixes three ABIs with different lifetimes and
  threading rules in one place, and makes each exception harder to review.
- **Only out-of-process hosting, no `unsafe` in SoundCraft.** The plugin process itself still
  has to call the ABI, so the `unsafe` moves rather than disappears, and in-process hosting is
  needed for latency.

## Verification

Enforced today:

- The workspace `forbid` makes any `unsafe` in an inheriting crate a compile error.
- In the three host crates, `deny` makes any `unsafe` outside an `allow` a compile error.
- `cargo xtask layers` keeps the host crates at L1, below the engine and UI.

Not enforced today (proposed, not implemented here):

- Enable `clippy::undocumented_unsafe_blocks = "deny"` in the three host crates, so a missing
  `// SAFETY:` comment fails `cargo clippy`.
- Add compile-time size and alignment assertions for the five `#[repr(C)]` structs in
  `crates/au-host/src/ffi.rs`.
- A test or xtask check that the set of crates not inheriting the workspace `unsafe_code`
  setting is exactly the table above, so a new exception cannot appear without amending this
  record.

## Consequences

- Reviewers know where to look hardest: the three `ffi` trees and the listed functions.
- A new native integration costs a crate and a record amendment, which is deliberate.
- Follow-ups: move the scanner OS calls in `isolated.rs` into a small allowed module, or keep
  them listed as above; correct the `Cargo.toml` comments either way; then the enforcement
  items above, each in its own PR citing this record.

## Amendments

None.
