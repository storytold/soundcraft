# 0002. Unsafe code

- **Status:** Proposed
- **Date:** 2026-12-14 (revised after review on 2026-12-15, twice, on 2026-12-16 and twice on 2026-12-17; facts and compliance brought up to date on 2026-12-22; `soundcraft-winmm-midi` added on 2026-12-30)
- **Cites:** [0001](0001-decision-records.md)

## Context

Safe Rust guarantees memory safety: no use after free, no data races, no out-of-bounds access.
It does not stop code from allocating, blocking, panicking, missing an audio deadline or
writing a session in the wrong order. Realtime execution and session integrity need their own
contracts and verification; this record does not provide them.

`unsafe` code is where even memory safety stops being checked by the compiler. Where it may
appear, and what each place must document, is therefore an architectural decision.

SoundCraft must still talk to code it does not control, through interfaces defined in C or in a
C-compatible object model:

- **CLAP plugins**: shared libraries exposing a C ABI of function-pointer tables.
- **VST3 plugins**: shared libraries exposing a COM-style ABI of reference-counted interfaces
  and vtables, plus native editor windows on each desktop platform.
- **Audio Units (macOS)**: components loaded through the Audio Unit and CoreAudio C APIs.
- **MIDI input on Windows**: the WinMM C functions (`midiIn*`), which call back into SoundCraft
  on a thread of the system's.

None of these can be called from safe Rust.

### Facts today (upstream `main` at 2db96009, 2026-12-30)

- The workspace sets `unsafe_code = "forbid"` in `[workspace.lints.rust]`. Every workspace
  crate and app inherits it with `[lints] workspace = true`, except the three plugin-host
  crates and `crates/winmm-midi`.
- `crates/clap-host`, `crates/vst3-host`, `crates/au-host` and `crates/winmm-midi` instead set
  `unsafe_code = "deny"` and copy the workspace clippy lints. Each `lib.rs` puts
  `#[allow(unsafe_code)]` on `mod ffi`, so the whole `ffi` module tree may use `unsafe`.
- `crates/winmm-midi` came with [#4193](https://github.com/storytold/soundcraft/pull/4193) on
  2026-12-28, while this record was in review. All its `unsafe` is in `src/ffi.rs`, which is
  compiled on Windows only.
- `crates/clap-host/src/isolated.rs` and `crates/vst3-host/src/isolated.rs` also allow
  `unsafe` outside `ffi`, each with `#[allow(unsafe_code)]` on the single `let` statement that
  makes the call, inside two functions: `wait_readable` (`poll` on Unix, `PeekNamedPipe` on
  Windows) and `reaped` (`waitpid` on Unix), used to supervise the out-of-process plugin
  scanner. The `Cargo.toml` comments in both crates name these places (corrected in
  [#2579](https://github.com/storytold/soundcraft/pull/2579)).
- `crates/vst3-host/tests/common/mod.rs` allows `unsafe` on seven test helpers that look up
  symbols in the test fixture plugin. Three are in the "Current exceptions" table; the other four
  came with [#3195](https://github.com/storytold/soundcraft/pull/3195) (two),
  [#2682](https://github.com/storytold/soundcraft/pull/2682) and
  [#3706](https://github.com/storytold/soundcraft/pull/3706), and are under Compliance.
- Two Windows-only test functions allow `unsafe` to hand out the test thread's own window
  messages (`PeekMessageW`, `DispatchMessageW`): `hand_out_messages` in
  `crates/clap-host/tests/editor_main_thread.rs` and
  `a_plugin_that_goes_leaves_no_message_behind` in
  `crates/vst3-host/tests/editor_main_thread.rs`.
- The test fixture plugins (`crates/clap-host/tests/fixture`, `crates/vst3-host/tests/fixture`)
  are separate cargo workspaces, not members of SoundCraft's, so no workspace lint applies to
  them. They implement the plugin side of each ABI, are built only by tests and are never shipped.
- No other workspace crate contains `unsafe` code.
- `deny` alone does not say where `#[allow(unsafe_code)]` may appear inside an excepted crate: an
  `allow` or `expect` on any module or function overrides it, and a `warn` lowers it. `cargo xtask
  unsafe-locations` ([#2594](https://github.com/storytold/soundcraft/pull/2594), part of
  `cargo xtask ci`) now checks the locations. What it covers and what it does not is under
  Verification and Compliance.
- The four crates' `src` trees hold 782 `unsafe { }` blocks (83 in `au-host`, 281 in `clap-host`,
  398 in `vst3-host`, 20 in `winmm-midi`) and 22 `unsafe impl`s; the test helpers hold 23 more
  blocks. (Counted by a text search for the `unsafe` keyword followed by `{`, with comments and
  string literals ignored, counting every block on a line that holds more than one; the fixture
  plugins are not counted.)
- The three plugin-host crates set `clippy::undocumented_unsafe_blocks = "deny"`, so a block
  without a `// SAFETY:` comment fails clippy there. `crates/winmm-midi` does not set it. Its
  blocks all have the comment: clippy for Windows passes with the lint switched on by hand.
- CLAP and VST3 types come from binding crates (`clap-sys`, `vst3`). The Audio Unit host
  declares its own `#[repr(C)]` structs in `crates/au-host/src/ffi.rs`: thirteen. For all but one
  of them, compile-time assertions ([#2580](https://github.com/storytold/soundcraft/pull/2580)) check the
  size, the alignment and the offset of every field. `AudioUnitParameter` has only
  its size checked, by the unit test `struct_layouts_match_the_c_headers`. The module compiles on
  macOS only, so both kinds of check run only in macOS builds and tests.

## Guarantees and assumptions

What this record guarantees, once its verification is in place:

- No `unsafe` code outside the locations listed below.
- At each listed location, the reasoning for soundness is written down and refers to the
  interface's documented invariants.

What it assumes and cannot guarantee:

- That foreign code honours its interface contract. A native plugin running in SoundCraft's
  process shares its address space: it can corrupt memory, abort the process or block the audio
  thread, and no care in our bindings prevents that.
- That the binding crates (`clap-sys`, `vst3`) match the interfaces they describe.

Containing a faulty plugin at runtime (running it in another process, and what the renderer does
when a plugin misses its deadline, live and offline) is a separate decision; see 0001's open
questions.

## Constraints

- No `unsafe` in the engine, model, mix, playback, DSP, automation or UI crates: these hold the
  realtime path and the session document.
- Plugin hosting must keep working on every platform it ships on today.
- Helpers that supervise an out-of-process scanner may need OS calls with no safe wrapper in the
  standard library.
- The rule must be checkable by tools, not by review alone.

## Decision

1. **Forbidden by default.** `unsafe_code = "forbid"` stays the workspace setting. A crate that
   inherits it cannot opt out in code.
2. **Exceptions follow architectural responsibility.** A crate may use `unsafe` only if its job
   is to sit on a foreign interface that safe Rust cannot reach, and only for that job.
   Convenience, speed or avoiding a dependency is not a reason. Each exception is listed below
   and changed only by amending this record. An amendment that adds one names the module and
   function, gives its interface contract (decision 4), and says why safe Rust does not meet
   the need there.
3. **Permitted settings and locations.** Two kinds of `unsafe_code` setting are permitted, and
   they are kept apart:
   - **Baseline manifest entries.** The workspace `forbid`, and in each excepted crate's
     `Cargo.toml` exactly `unsafe_code = "deny"` under `[lints.rust]`, in place of
     `[lints] workspace = true`, with the workspace clippy lints copied alongside. These are
     listed under "Baseline manifest entries" below. They are baseline configuration, not
     exceptions: they grant no `unsafe` by themselves. Under `deny`, `unsafe` is a compile error
     unless a lint-level attribute in the source lowers or suppresses the lint there, which is
     what the next item restricts.
   - **Source-level exceptions.** Inside an excepted crate, an outer `#[allow(unsafe_code)]`
     attribute (alone or with other lints in the same `allow`) placed within a module or named
     function the "Current exceptions" table lists for it, test helpers included, and only for
     the operations listed. "Within" means on the listed item itself or on a statement or
     expression inside it: today the `mod ffi` items and the listed test helpers carry it on the
     item, and the scanner helpers in `isolated.rs` carry it on the `let` statement that makes
     the OS call. `allow` is the only permitted form: `expect(unsafe_code)` also suppresses the
     lint and `warn(unsafe_code)` lowers it to a warning, so neither is permitted anywhere.

   Any other lint-level setting of `unsafe_code` breaks this record, even inside an excepted
   crate and even if the number of exceptions stays the same: an `allow` outside a listed
   location, an `expect` or `warn` anywhere (a listed location included), an inner `#![...]`
   attribute, a `cfg_attr` that produces any of these, or a `[lints]` setting in any other
   manifest. A manifest change that weakens the lint (a baseline
   entry set to `allow` or `warn`, a baseline `deny` removed without inheriting the workspace
   `forbid` instead, a `[lints]` override added to another crate, or the workspace `forbid`
   lowered) is a change to this record: it needs an amendment through the decision process in
   0001, like a new exception. A host crate that drops its override and inherits the workspace
   `forbid` strengthens the lint and needs no amendment beyond removing its rows below.
4. **Interface contract.** Each exception documents, in its crate (for example in the `ffi`
   module's documentation):
   - the safety invariants the crate relies on;
   - what it assumes about the foreign code, and what happens when an assumption is broken;
   - resource ownership and lifetimes;
   - thread affinity and synchronisation requirements;
   - callback registration and teardown;
   - partial initialisation and failure recovery;
   - shutdown sequencing and operations still outstanding at shutdown.
5. **`// SAFETY:` comments.** Every `unsafe` block carries one, saying why the operation is
   sound and naming the invariant from the interface contract it depends on.
6. **ABI layouts.** Where a crate declares its own `#[repr(C)]` type for a foreign interface, it
   asserts that type's size, alignment and the offset of every field it reads or writes, at
   compile time wherever the expected values are known for each target.
7. **New native backends get their own crate.** A future native audio-device backend (for
   example ASIO) needs its own crate, its own interface contract and its own amendment to this
   record. It must not live inside a plugin-host crate, because its responsibility, threads and
   failure modes differ.
8. **Fixtures.** Fixture plugins outside the workspace may use `unsafe` freely, since
   implementing the plugin side of an interface requires it; they are never shipped.
9. **Dependencies are out of scope.** `unsafe` inside third-party crates is weighed when the
   dependency is added, not here.

### Current exceptions

| Crate | Responsibility | Why `unsafe` | Permitted locations |
|---|---|---|---|
| `soundcraft-clap-host` | Load and run CLAP plugins; scan them out of process | CLAP's C ABI: raw function-pointer tables, host callbacks, native editor windows | `src/ffi` tree; in `src/isolated.rs`: `wait_readable` (`poll` on Unix, `PeekNamedPipe` on Windows) and `reaped` (`waitpid` on Unix) |
| `soundcraft-vst3-host` | Load and run VST3 plugins; scan them out of process | VST3's COM-style ABI: vtables, reference counting, host interfaces, native editor windows | `src/ffi` tree; in `src/isolated.rs`: `wait_readable` (`poll` on Unix, `PeekNamedPipe` on Windows) and `reaped` (`waitpid` on Unix); in `tests/common/mod.rs`: `set_fixture_activation_mode`, `set_fixture_echo_memory` and `take_fixture_calls` (loading the fixture library and calling its test symbols) |
| `soundcraft-au-host` | List, load and run Audio Units (macOS only) | Audio Unit and CoreAudio C APIs, render callbacks, hand-declared `#[repr(C)]` structs | `src/ffi.rs` |
| `soundcraft-winmm-midi` | List, open and close MIDI input ports (Windows only) | WinMM's C functions (`midiIn*`) and the callback they call on a system thread; reason and interface contract below | `src/ffi.rs` |

### `soundcraft-winmm-midi`: reason and interface contract

**Why safe Rust does not meet the need.** The standard library has no MIDI input. SoundCraft
used `midir`, whose safe interface hides how a WinMM connection is closed. When a device goes
away, `midir` 0.11.1 does not check whether the handle closed, and frees the data its callback
uses while the driver can still call it. A port that came back stayed silent
([#1890](https://github.com/storytold/soundcraft/issues/1890)), and after two went away and came back
at once SoundCraft crashed on the next message ([#2068](https://github.com/storytold/soundcraft/issues/2068)). Closing safely
needs the result of each `midiIn*` call and control over when that memory is freed. `midir` offers
neither.

**Interface contract** (decision 4), as the crate stands at 2db96009:

- **Safety invariants.** The callback's `Context`, the SysEx buffer headers and their data stay
  at a fixed heap address from before `midiInOpen` until closing ends clean. Clean means three
  things: `midiInClose` succeeded, every prepared buffer was unprepared, and the callback got
  `MIM_CLOSE`. Buffer contents are read only after the driver gave that buffer back and before it
  is queued again.
- **Assumptions about WinMM and the driver.** `MIM_CLOSE` is the last callback on a handle. The
  driver writes only into buffers that are queued, and at most their length. A returned header
  is one of the connection's own, which is checked by address before it is used. A recorded
  length beyond the buffer is cut to it. If a driver breaks the first two, memory can be
  corrupted, and nothing in the crate prevents that. If a device never gives buffers back or
  `MIM_CLOSE` never comes, the memory is kept, not freed.
- **Ownership and lifetimes.** `Input` owns the handle and the `Context`. Dropping it closes the
  port. The `Context` is freed in two places only: when `midiInOpen` fails, so no handle exists,
  and after a clean close. Otherwise it stays allocated for the rest of the process.
- **Threads.** The callback runs on a thread of the system's. It shares the `Context` with the
  thread that owns the `Input` through atomics and one lock. `Input` may move to another thread
  (`Send`). The receiver passed to `Input::open` must not drop its own `Input`, because it is
  called with that lock held.
- **Callback registration and teardown.** `midiInOpen` registers the callback. Closing first
  takes the lock, so a message being passed on finishes; it then marks the connection closed and
  drops the receiver. After that the callback only notes returned buffers and `MIM_CLOSE`. A panic
  in the receiver is caught and does not unwind into WinMM.
- **Partial initialisation and failure recovery.** If preparing or queueing a buffer or starting
  input fails after the handle opened, the same closing path runs. It unprepares only the buffers
  that were prepared.
- **Shutdown and outstanding operations.** Closing stops and resets the handle, waits for
  buffers, unprepares them and closes. It tries again while the driver still holds buffers, for
  about half a second at most. A port whose handle does not close is marked and is not opened
  again in this process. That can still happen when a device goes away with SysEx buffers queued
  ([#4236](https://github.com/storytold/soundcraft/issues/4236)).

### Baseline manifest entries

Configuration, not exceptions (decision 3). These are the only `unsafe_code` settings permitted
in any `Cargo.toml`:

| Manifest | Table | Entry |
|---|---|---|
| `Cargo.toml` (workspace root) | `[workspace.lints.rust]` | `unsafe_code = "forbid"` |
| `crates/clap-host/Cargo.toml` | `[lints.rust]` | `unsafe_code = "deny"` |
| `crates/vst3-host/Cargo.toml` | `[lints.rust]` | `unsafe_code = "deny"` |
| `crates/au-host/Cargo.toml` | `[lints.rust]` | `unsafe_code = "deny"` |
| `crates/winmm-midi/Cargo.toml` | `[lints.rust]` | `unsafe_code = "deny"` |

## Alternatives considered

- **Allow `unsafe` per crate wherever convenient.** Spreads the audit surface into crates that
  hold the realtime path and the session.
- **One shared `unsafe` crate for all FFI.** Mixes four interfaces with different lifetimes and
  threading rules in one place, and makes each exception harder to review.
- **Only out-of-process hosting, no `unsafe` in SoundCraft.** The plugin process itself still
  has to call the interface, so the `unsafe` moves rather than disappears. Whether and when to
  isolate plugins is the separate decision named above.

## Verification

Enforced today:

- The workspace `forbid` makes any `unsafe` in an inheriting crate a compile error.
- In the four excepted crates, `deny` makes `unsafe` a compile error wherever no lint-level
  attribute (`allow` or `expect`, or a `warn` that lowers the level) covers it.
- In the three plugin-host crates, `clippy::undocumented_unsafe_blocks = "deny"` makes an `unsafe`
  block without a `// SAFETY:` comment fail clippy.
- `cargo xtask layers` keeps the four excepted crates at L1, below the engine and UI.
- `cargo xtask unsafe-locations`, a step of `cargo xtask ci`, checks most of the location check
  described below. In manifests, the root `forbid`, the four excepted crates' `deny` and every other
  member's inheritance must be in place. In source, an `allow`, `expect` or `warn` of `unsafe_code`
  (also through `cfg_attr`, an inner attribute or a macro body) fails outside the listed locations.
  In `isolated.rs` it accepts the attribute only on the `let` statements that make the listed OS
  calls, compared call by call. It also rejects `include!` in the four excepted crates and
  `#[path]` modules that lead outside the scanned sources or the `ffi` trees.
- In macOS builds, compile-time assertions check the size, alignment and every field offset of
  the Audio Unit structs, all but `AudioUnitParameter`. `struct_layouts_match_the_c_headers` checks
  the size of that one, in macOS tests.

Required by this record (tooling may follow in later PRs, each citing this record). Parts of this
exist now, as listed above; Compliance lists what is missing:

- **Location check.** A check with two parts, matching decision 3, over the crates that are
  members of the SoundCraft workspace (`members` in the root `Cargo.toml`). The fixture plugins
  `crates/clap-host/tests/fixture` and `crates/vst3-host/tests/fixture` each declare their own
  `[workspace]`, are not members, and are out of its scope (decision 8). In source, every
  lint-level attribute naming `unsafe_code` (outer or inner `#![...]`, and any produced by
  `cfg_attr`) must be an outer `allow` within a location in the "Current exceptions" table,
  test code included. In manifests, every `unsafe_code` setting, and every member crate that
  does not inherit the workspace setting, must match a row of "Baseline manifest entries"
  exactly, and every row of that table must be present: a missing baseline entry fails the check
  just as a changed one does. The source and manifests as they stand must pass, including the statement-level
  `allow`s in `isolated.rs`. It has negative controls, each of which must make the check fail:
  an `allow` on an unlisted function in a file that has listed ones (for example a new
  function in `src/isolated.rs`), an `allow` on an unlisted module, an `expect(unsafe_code)` on
  an unlisted function, the `allow` on `mod ffi` in `crates/au-host/src/lib.rs` replaced by
  `warn(unsafe_code)` and, separately, by `expect(unsafe_code)`, an inner
  `#![allow(unsafe_code)]` in a listed module, a `cfg_attr` that produces an unlisted
  override, a member crate that overrides the setting without a baseline row, a baseline
  entry changed to `allow` or `warn`, and a baseline entry deleted (for example
  `unsafe_code = "forbid"` removed from the root `Cargo.toml` while its other lints stay).
- **`// SAFETY:` comments.** `clippy::undocumented_unsafe_blocks = "deny"` in the four excepted
  crates.
- **Layouts.** Compile-time size, alignment and field-offset assertions for the Audio Unit
  structs, replacing or extending the macOS test.
- **Interface contracts.** Review checks that each `// SAFETY:` comment names an invariant
  from its crate's interface contract.

## Consequences

- Reviewers know where to look hardest: the listed locations, read against each crate's
  interface contract.
- A new native integration costs a crate, a contract and a record amendment, which is
  deliberate.
- This record can be accepted before the code meets it; the gaps are tracked below.

## Compliance

Known gaps against this record. Each has an issue, linked here:

- Six test functions on `main` allow `unsafe` and are not in the "Current exceptions" table:
  `hand_out_messages` in `crates/clap-host/tests/editor_main_thread.rs`, and in `crates/vst3-host`
  `set_fixture_gain_hidden`, `set_fixture_one_copy`, `set_fixture_messages` and
  `take_fixture_messages` (`tests/common/mod.rs`) and
  `a_plugin_that_goes_leaves_no_message_behind` (`tests/editor_main_thread.rs`). They were merged
  while this record was in review. Listing them here does not permit them: an amendment adds them
  to the table, or their `unsafe` goes
  ([#3941](https://github.com/storytold/soundcraft/issues/3941)).
- No crate documents its interface contract in the crate itself yet, as decision 4 asks. The one for
  `soundcraft-winmm-midi` is written above and still has to go into its `ffi` module's
  documentation; the three plugin hosts have none
  ([#2564](https://github.com/storytold/soundcraft/issues/2564)).
- At a listed location, `cargo xtask unsafe-locations` accepts any form of override, where
  decision 3 permits only an outer `allow`. An `expect` or a `warn` (written directly or through
  `cfg_attr`) on a listed item or statement passes, and so does an inner
  `#![allow(unsafe_code)]` in a listed `ffi` file. The
  negative controls above that cover these cases would not fail
  ([#3054](https://github.com/storytold/soundcraft/issues/3054)).
- `crates/winmm-midi` does not set `clippy::undocumented_unsafe_blocks`, so nothing there enforces
  the comments its blocks have
  ([#4558](https://github.com/storytold/soundcraft/issues/4558)).
- `AudioUnitParameter` in `crates/au-host/src/ffi.rs` has no compile-time layout assertion, and
  nothing checks its alignment or field offsets
  ([#3055](https://github.com/storytold/soundcraft/issues/3055)).

## Amendments

None.
