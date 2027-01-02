# SoundCraft roadmap: milestones and what's next

> **Last reviewed:** 2026-11-14 · **Last updated:** 2026-12-28 · **Change:** minor (G-02: MIDI Thru to external gear landed; previously minor: macOS signed-build plugin check recorded, the mix row passes, #153; previously trivial: current focus: device, rate and buffer choice is in; previously trivial: mix blocks follow the device callback, up to 512 samples; previously minor: G-02: MIDI output to external gear landed; previously trivial: IR Reverb: 29 built-in processors; previously trivial: AU editors hosted, #501; previously trivial: M14: phase-1 mix-engine verification harness; previously trivial: the UI feel pass names Phases 0–2 of the shared craft-libs UI layer as its first part; previously trivial: M15: Spanish catalog complete; previously trivial: M15: French and Spanish catalogs, partial; plug-in parameter MIDI Learn and assignment ranges; previously minor: Mix MIDI Learn for track and send controls; previously minor: M6: long takes continue in a new file (#888); previously minor: MIDI input landed, the gate row needs checking on macOS and Windows; strict external-WAV AAF import; previously trivial: 28 built-in processors with the Frequency Shifter; G-05 estimate after Linux/X11 plugin editors; M15: partial pt-BR catalog; readiness estimates unchanged) · **Target:** Avid Pro Tools Ultimate 2026.4.1

Forward-looking plan. Status and numbers: [`../ROADMAP.md`](../ROADMAP.md) and
[`target-app-parity.md`](target-app-parity.md); the ranked work list: [`gaps.md`](gaps.md).
Hours are Opus 5.5 agent-hours.

## Current focus

1. **Merge or close the open bug-fix PRs** (#123–#134, #146, #148, #75) and fix the rest of the
   correctness backlog (G-04). ≈ 15–25 h.
2. **Audio interface basics** (G-01): duplex stream on one clock, hardware input mapping, ASIO in official builds; device, rate and buffer choice is in. ≈ 25–40 h.
3. **MIDI devices** (G-02): input to armed tracks and instruments is in, and tracks play to external MIDI ports (checked on macOS with a hardware synth, and on Windows with virtual ports and a TASCAM Model 12 over USB), and MIDI Thru plays a keyboard through to them (checked on macOS); current physical input checks on macOS and Windows, clock and loop/merge recording remain. ≈ 6–12 h.
4. **macOS plugin hosting** (G-05): the signed build loads third-party plugins (#153); AU editors are hosted (#501) and so are embedded CLAP editors on macOS; the rest is not yet re-estimated.
5. **A PR CI that runs `cargo xtask ci`** on Linux, macOS and Windows (G-14). ≈ 5–10 h.

## Alpha gate

The core workflows a Pro Tools professional does every day, checked end to end on macOS (the
main platform). Any **no** keeps SoundCraft **pre-alpha**, and those rows are the alpha checklist.

| Workflow | Works end to end? | Evidence | Hours to pass |
|---|---|---|---:|
| Record audio from a chosen interface at a chosen buffer size, monitor, punch, keep the takes | **no** | Device, rate and buffer are chosen in the Playback Engine window and, in the desktop app, by `setup.playback_engine` (headless returns `applied: false`). Mix blocks follow the device callback, up to 512 samples. Separate input and output streams. Takes are written to disk as they record (#84; long takes continue in a new file, #888). | 35–55 |
| Record MIDI from a controller and play it back through an instrument | **unverified** | Linux live hardware play and virtual recording checked. macOS virtual record, save, reopen and playback checked on main; earlier Windows virtual recording checked. Current physical checks and a Windows record-and-playback check are still needed (G-02). See [MIDI input verification](midi-input.md#midi-input-verification). | 2–4 |
| Edit: select, trim, fade, comp playlists, Slip/Shuffle/Grid | yes (rough) | Every Edit menu command; property-tested with undo; open bugs #3, #5, #140 don't block the workflow | — |
| Mix with built-in and third-party plugins, sends, busses, automation | yes (rough) | 29 built-in processors; third-party VST3, AU and CLAP plugins load and render in the signed macOS 0.21.0 app and CLI ([check](gaps.md#g-05-plugin-hosting-on-macos), #153). AU editors (Cocoa views) on macOS; VST3 windows on macOS, Windows and Linux/X11 | — |
| Bounce mix and stems; save and reopen the session | yes (rough) | WAV/BWF/AIFF/FLAC bounce, stems, `.scraft` save/reopen with plugin state; bugs #59, #103 in bus bounce and aux latency (PRs open) | — |
| Exchange a session with Pro Tools or a picture editor | **no** | AAF imports linked PCM WAV and AIFF files. AAF export awaits testing in another program. OMF export and `.ptx` remain open (#40, G-03) | 50–90 |

**Result: pre-alpha.** Three workflows fail. Passing them is ~110–180 h, about 70 % of it
parallelizable (interfaces, MIDI and AAF are independent crates).

## Milestones

Status: ✅ done · 🟡 in progress · ⬜ not started.

| # | Milestone | Status | Remaining (h) |
|---|---|---|---:|
| M0–M4 | Workspace, gates, model, I/O, DSP, mix engine, command engine, Edit/Mix UI, playback, metering, plugins, bounce | ✅ | — |
| M5 | Editing depth (tools, modes, playlists, fades, comping, clip groups) | ✅ (bugs open, G-04) | in G-04 |
| M6 | Recording, punch, loop record, monitoring | 🟡 first cut; record to disk done (#84; long takes #888); device choice not yet verified on every platform | 40–60 |
| M7 | MIDI and notation editing | 🟡 | 50–80 |
| M8 | CLI, control channel, MCP, agent acceptance test | ✅ | 3 |
| M9 | AudioSuite breadth ✅, Elastic Audio 🟡, Beat Detective 🟡 | 🟡 | 40–60 |
| M10 | Public releases on all platforms | ✅ v0.3.0 (2026-10-08) and v0.4.0 (2026-10-10) released for every platform | — |
| M11 | Third-party plugin hosting (CLAP, VST3, AU), video, surround | 🟡 mostly done | 40–60 |
| M12 | **Hardware**: audio interfaces, MIDI devices, sync, control surfaces | 🟡 partial: MIDI input, mixer and plug-in parameter MIDI Learn | 110–180 |
| M13 | **Interchange**: AAF/OMF import/export, disk streaming | 🟡 AAF imports linked PCM WAV and AIFF files, mono OP-Atom MXF and embedded packed PCM on the same track. AAF exports audio edits. OMF imports embedded PCM. Long PCM WAV and AIFF files at the session rate stream from disk | 65–115 |
| M14 | **Fidelity harness** against Pro Tools (null tests, plugin responses) | 🟡 phase-1 verification harness in; Pro Tools comparison and wider cases remain | 15–25 |
| M15 | **Localization**: catalog, fonts/RTL, the 8 Pro Tools languages first | 🟡 partial (pt-BR and zh-Hans catalogs, zh-Hans with system CJK fallbacks and a web Han subset; Spanish complete; French partial; pt-BR and zh-Hans need native review; Devanagari/Arabic fallback and RTL shaping open, #141) | 45–80 |
| M16 | Built-in plugin depth, sidechain, ARA | ⬜ | 110–170 |
| M17 | Immersive delivery (ADM BWF, object renderer, binaural) and video depth | ⬜ | 80–130 |

M8 follow-up (2026-10-14): MCP batches above 1000 calls are rejected before execution (#460).
The limit is advertised in the tool schema and description; stage and readiness estimates are unchanged.

## To beta (~350–570 h, about 60–70 % parallelizable)

Beta needs ~75 % ready for real work and no blocking gap in session interchange.

| Step | Gaps | Est. (h) |
|---|---|---:|
| Correctness backlog and a PR CI | G-04, G-14 | 40–65 |
| Audio interfaces, MIDI devices, sync | G-01, G-02, G-11 | 60–100 |
| AAF/OMF interchange, disk streaming | G-03, G-06 | 65–115 |
| Plugin hosting completeness on every OS, sidechain | G-05, G-13 | 35–60 |
| Fidelity harness and the fixes it finds | G-07 | 40–60 |
| Built-in plugin essentials (EQ/dynamics/reverb/delay depth) | G-08 (half) | 40–60 |
| UI feel pass: shortcuts, plugin windows, meters; first part: Phases 0–2 of the shared craft-libs UI layer (repin, shell and window, menus and keymap) | G-19 (half) | 30–50 |
| Localization of the 8 Pro Tools languages (catalog, CJK fonts) | G-09 (part) | 40–60 |

Needs a human: hardware for G-01/G-02/G-10/G-11, native-speaker review, and owner decisions on
AAX, `.ptx` and Avid cloud features.

## After beta (to full parity, a further ~600–900 h)

Control surfaces (G-10), immersive delivery (G-12), the rest of the built-in plugin catalogue
(G-08), Elastic Audio depth (G-15), a template browser (G-16), video depth (G-17),
speech-to-text (G-18), notation and instrument depth (G-20), compressed export (G-21), and the
remaining languages.

There is no `cargo xtask scorecard` in this repo; the measured number is `cargo xtask parity`
([`parity-checklist.md`](parity-checklist.md)).

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-28 | minor | Mix row passes: third-party VST3, AU and CLAP plugins checked in the signed macOS 0.21.0 build (#153); no entitlement work left in G-05 |
| 2026-12-24 | minor | MIDI output to external gear landed (G-02 shrunk, 8–15 h left) |
| 2026-12-19 | minor | MIDI Thru to external gear landed (G-02 shrunk, 6–12 h left) |
| 2026-12-15 | trivial | 29 built-in processors with the IR Reverb (#1118) |
| 2026-12-12 | trivial | M14: phase-1 mix-engine verification harness (summing/pan/fader/block-size; f64 oracle, known-bad case); Pro Tools comparison and wider cases remain. Estimate 20–30 → 15–25 h remaining |
| 2026-12-10 | trivial | AU editors hosted (#501): current focus item 4 and the mix row |
| 2026-12-08 | trivial | UI feel pass (G-19 half): Phases 0–2 of the shared craft-libs UI layer are its first part. Estimates unchanged |
| 2026-11-27 | trivial | M15: Spanish catalog complete (UI strings and engine errors, native-speaker review). Estimates unchanged |
| 2026-11-24 | trivial | M15: French and Spanish catalogs (partial, ≈ 62 %) on the `localization` layer (#143). Estimates unchanged |
| 2026-11-22 | trivial | M15: the zh-Hans catalog covers the fixed UI strings, with a Han font fallback on the desktop and an OFL web subset; native review still pending |
| 2026-11-20 | minor | Plug-in parameter MIDI Learn, manual CC assignments and session-stored ranges |
| 2026-11-19 | minor | Project-scoped MIDI Learn for track Volume, Pan, Mute, Solo and bus Send Level/Pan |
| 2026-11-18 | minor | MIDI input devices landed (G-02 shrunk); the MIDI gate row is unverified until checked on macOS and Windows |
| 2026-11-14 | minor | M13 is in progress with strict external-WAV AAF import; the exchange gate still fails without AAF export, OMF or `.ptx`; estimates unchanged |
| 2026-11-09 | trivial | 28 built-in processors with the Frequency Shifter |
| 2026-11-05 | trivial | M15: a pt-BR catalog covers menus and `text`/`localized_format!` strings; remains native review, CJK/RTL and the other languages. Estimates unchanged |
| 2026-10-30 | trivial | G-05 down to 10–15 h and the mix row's VST3 windows updated: VST3 and embedded CLAP editors are hosted on Linux/X11 (#527) |
| 2026-10-30 | minor | M6: record to disk is done (#84), long takes continue in a new file (#888); dropped from the tracking row and M13. Estimates unchanged: G-06's 15–25 h was always the streaming-sources work |
| 2026-10-25 | trivial | Record-workflow evidence: `setup.playback_engine` applies the device and buffer in the desktop app; headless returns `applied: false` |
| 2026-10-22 | trivial | M15: the interface falls back to the system's Japanese, Chinese and Korean fonts, ordered by the interface language (#141) |
| 2026-10-24 | trivial | 27 built-in processors, as the plugin registry holds; the sampler (#108) is no longer listed under plugin essentials |
| 2026-10-14 | trivial | M8: reject oversized MCP batches before execution (#460) |
| 2026-10-10 | minor | Added the alpha gate (3 of 6 core workflows fail → pre-alpha) |
| 2026-10-10 | major | Created from ROADMAP.md's milestones and alpha list; added M12–M17 and the beta plan with estimates |
