# Target-app parity: SoundCraft vs Avid Pro Tools

> **Last reviewed:** 2026-11-14 · **Last updated:** 2027-01-02 · **Change:** minor (an insert or send slot recalls only a track preset's inserts or sends (#639); previously trivial: Recording row: Wait for Note, and Record from stop arms the transport (Record Ready) and Play starts the pass; scores unchanged; previously trivial: the macOS plugin entitlement is no longer missing, #153; scores unchanged; previously trivial: Hardware row: mix blocks follow the device callback, and device and MIDI input choice are in; scores unchanged; previously trivial: Recording row: loop record keeps the track's playlist, with the last take on it, numbered takes in the Clip List, and new playlists per take only with the Operation preference on; scores unchanged; previously trivial: Recording row: Cmd+. / Ctrl+. cancels the take while recording; scores unchanged; previously minor: disk streaming and the track count benchmark updated; previously trivial: IR Reverb among the built-in processors; previously trivial: record-enable no longer forces input monitoring; an Options toggle turns it back on, #42; track presets saved to and recalled from the Track Presets folder (#639); previously minor: archived the 27 October–15 November progress recap; Performance row: recording is to disk (#84, #888); scores unchanged; previously minor: strict external-WAV AAF import; previously trivial: Frequency Shifter: 28 built-in processors; G-09/localization: pt-BR catalog; readiness estimates unchanged) · **Target:** Avid Pro Tools Ultimate 2026.4.1 (bundle 26.4.1.179, macOS)

The authoritative assessment of how close SoundCraft is to Pro Tools. [`ROADMAP.md`](../ROADMAP.md)
summarizes it, [`gaps.md`](gaps.md) itemizes every shortfall, and the per-dimension docs go deeper:
[`ui-parity.md`](ui-parity.md), [`file-format-parity.md`](file-format-parity.md),
[`hardware-parity.md`](hardware-parity.md), [`plugin-parity.md`](plugin-parity.md),
[`localization-parity.md`](localization-parity.md). The generated menu checklist is
[`parity-checklist.md`](parity-checklist.md).

## Headline

| Number | Value | Kind |
|---|---|---|
| Menu breadth (engine + UI layer) | **481 / 512 menu leaves (93.9 %)** | **measured**: the 512-leaf catalog `crates/engine/catalog/menus.txt` against the command registry; engine alone 397 / 512 (77.5 %) from `cargo xtask parity` ([`parity-checklist.md`](parity-checklist.md)); the 84 UI-layer matches (85 re-counted on 2026-10-10, less the Object view, now disabled) from `crates/ui-egui/src/menus.rs` (`UI_COMMANDS`, `AUDIOSUITE`, `MENU_WINDOWS`, Mix Window Views) by script |
| Feature breadth (menus plus everything not in a menu: plugins, hardware, formats, immersive, cloud) | **~70 %** | estimated (area table below, presence only) |
| **Ready for real work** (whole of Pro Tools) | **~40 %** | estimated: written dimension weights × values = 40.6 % ([By dimension](#by-dimension)) |
| **Mainstream practitioner** (a working tracking/mixing engineer) | **~36 %** | estimated: written area weights and discounts ([below](#mainstream-practitioner-and-essentials-user)) |
| **Essentials user** (making a song or podcast with the core features) | **~57 %** | estimated: written feature weights and discounts ([below](#mainstream-practitioner-and-essentials-user)) |
| Stage | **pre-alpha** (core-workflow gate fails) | see [Stage](#stage) |
| Remaining effort to alpha | **~110–180 Opus 5.5 agent-hours** | estimated: the failing gate rows |
| Remaining effort to beta | **~350–570 Opus 5.5 agent-hours** | estimated, calibrated (below) |
| Remaining effort to full parity | **~950–1,450 Opus 5.5 agent-hours** | estimated, calibrated (below) |

### Readiness by audience

| Audience | Ready % | Opus 5.5 agent wall-clock hours to ~95 % | Work that dominates |
|---|---:|---:|---|
| Full target (ready for real work) | ~40 % | ~950–1,450 h (~60–70 % parallelizable) | Hardware (interfaces, MIDI, surfaces, sync), the built-in plugin catalogue, AAF/OMF and immersive delivery, localization, fidelity against Pro Tools |
| Mainstream practitioner | ~36 % | ~380–600 h (~60 % parallelizable) | Interface recording and MIDI devices, AAF/OMF exchange, stock-plugin depth, the core-path bug backlog, interaction feel |
| Essentials user | ~57 % | ~110–200 h (~70 % parallelizable) | Launch and platform fixes, an onboarding and user guide, stock-effect panels and presets, MP3/AAC export, editing and transport bugs |

Each audience's hours are for its own areas only, so essentials ⊂ mainstream ⊂ full. Calibration
is the same as for the full estimate ([Effort and calibration](#effort-and-calibration)): bug fixes
at 0.5–1.5 h each, features at about 200–300 tested lines per agent-hour, from the public-week PRs.
- **Mainstream sum:** recording 40–60, MIDI 50–80, editing 40–60, mixing 35–50, automation 20–30,
  stock plugins 80–120, AAF/OMF 50–90, compressed export 10–20, bug backlog 25–40, interaction
  feel 30–50.
- **Essentials sum:** default-device recording 10–15, transport 5–10, editing polish 15–25, effect
  panels and presets 20–30, MP3/AAC export 10–20, built-in instrument 10–20, launch and platform
  15–25, onboarding and user guide 15–25, save fixes 5–10.

The previous figure in ROADMAP.md (2026-10-07: "~65 % overall feature parity", "110–150 h to 100 %")
measured feature *presence*. This pass measures readiness, and finds new evidence that pulls the
numbers down: 37 open GitHub issues from the first public week (about 25 of them correctness bugs
in features counted as done), no MIDI hardware input or output at all, no audio device or buffer
size selection, no localization, and a macOS release that cannot load signed third-party VST3s
(#153). The estimates did not drift up; the scope of what is measured widened.

## How this was measured

- **The target.** `/Applications/Pro Tools.app` on the owner's Mac: Info.plist reports version
  26.4.1.179 (Pro Tools Ultimate 2026.4.1). Only bundle metadata was read (version,
  `CFBundleDocumentTypes` for the file types it opens, the `.lproj` folder names for its UI
  languages: en, de, es, fr, ja, ko, zh-Hans, zh-Hant). Nothing inside the bundle's resources,
  plug-ins or code was read or copied (clean-room rule, AGENTS.md).
- **The menu tree.** `plan/protools/menus-clean.txt` (observed black-box, local only) became the
  committed 512-leaf catalog; `cargo xtask parity` and the UI layer's `engine.parity` score it.
- **Avid's own documentation.** *What's New in Pro Tools 2026.4* (Track Pin, MPEG-H renderer,
  Dolby headphone personalization, speech-to-text upgrades, batch file rename) and earlier
  release notes for features outside menus (Dolby Atmos renderer integration, ADM BWF, Sketch,
  cloud collaboration, Splice, ARA, HEAT, control surfaces, I/O setup).
- **The code on origin/main (3bc2d92, 2026-10-10).** Read and counted with grep: ~70,900 lines of
  Rust; 524 `#[test]` functions plus proptest suites; ~350 macro-registered engine command ids;
  24 built-in processors and 2 instruments in `crates/dsp/src/plugins`; audio I/O in
  `crates/audio-io`; device I/O in `crates/playback` (cpal default output and default input only);
  no MIDI device crate (no `midir`/CoreMIDI anywhere); no string catalog.
- **Users.** The 37 open and 21 closed GitHub issues, and the 42 merged and 29 open pull
  requests up to 2026-10-10, are the only field evidence. Nothing has been benchmarked against
  Pro Tools.
- **Not done:** running Pro Tools side by side on the same material (null tests of mixes, plugin
  responses, fades, elastic audio). That is gap G-01 in [`gaps.md`](gaps.md).

## By dimension

Weights are how much each dimension decides whether a Pro Tools user (music production,
post-production, tracking) can switch. "Ready" is depth, correctness and fidelity, not presence.

| Dimension | Weight | Ready | Kind | Remaining (h) | Doc | Evidence |
|---|---:|---:|---|---:|---|---|
| Features | 45 % | **~45 %** | estimated | 520–810 | [area table](#feature-areas) | Menu breadth 94 % measured, but depth is thin: see the area table |
| UI/UX fidelity | 10 % | **~55 %** | estimated | 60–100 | [ui-parity.md](ui-parity.md) | Edit/Mix windows, every menu, floating windows; open UX bugs #3 #5 #6 #7 #140 #144; shortcuts only recently right on Windows/Linux (#15, #41); generic plugin UIs |
| File formats | 10 % | **~40 %** | estimated | 70–120 | [file-format-parity.md](file-format-parity.md) | WAV/BWF/RF64/AIFF/FLAC read+write, compressed formats read. AAF imports linked PCM WAV/AIFF, mono OP-Atom MXF and embedded packed PCM on the same track. AAF export awaits testing in another program. OMF imports embedded PCM. No `.ptx`, OMF export, ADM BWF, MP3/AAC export or video export |
| Hardware | 10 % | **~12 %** | estimated | 110–180 | [hardware-parity.md](hardware-parity.md) | Device, rate and buffer choice, mix blocks that follow the device callback up to 512 samples, MIDI input devices, MIDI track output to external ports, ASIO as an opt-in build feature; separate input and output streams, no control surfaces, no sync |
| Stability | 10 % | **~45 %** | estimated | 50–80 | [gaps.md](gaps.md) | Never-crash rules and proptests (random edits, mutated sessions, hostile params); but ~25 open correctness bugs, a launch failure (#142), an X11 llvmpipe failure (#107) |
| Performance | 5 % | **~35 %** | estimated (unmeasured) | 40–70 | [hardware-parity.md](hardware-parity.md) | Parallel strip rendering and PDC exist; long PCM recordings at the session's rate play from disk (conditions in the linked page), other files are decoded into RAM; recording to disk (#84; long takes #888); `cargo xtask bench` measures track count and memory (#3107), no latency benchmark |
| Ecosystem / plugins | 4 % | **~30 %** | estimated | in Features + Hardware | [plugin-parity.md](plugin-parity.md) | CLAP/VST3/AU hosting; no AAX (Pro Tools' only format), no ARA, no sidechain, no control-surface ecosystem, no content library |
| Platforms | 3 % | **~65 %** | estimated | 20–40 | [ROADMAP.md](../ROADMAP.md) | Builds for macOS, Windows x64/x86/arm64, Linux, FreeBSD, Web (Pro Tools: macOS, Windows), but only macOS is exercised at runtime; Web lacks file pickers (#63, #64) |
| Localization | 2 % | **~19 %** | measured (catalog count) | 55–90 | [localization-parity.md](localization-parity.md) | English, pt-BR, es, fr (partial) and zh-Hans catalogs (es native-reviewed); system Japanese, Chinese and Korean fallbacks on the desktop, ordered by the interface language, and an OFL subset on the web; Pro Tools ships 8 UI languages |
| AI features | 1 % | **~5 %** | estimated | 30–50 | [gaps.md](gaps.md) | Pro Tools has speech-to-text transcription (upgraded in 2026.4); we have only an audio-to-MIDI pitch tracker |
| **Weighted** | 100 % | **~40 %** | | **~950–1,450** (overlaps removed) | | |

Agent control is not weighted (Pro Tools has only its scripting SDK); SoundCraft is ahead there:
every command is reachable from the CLI, the JSON control channel and MCP.

## Mainstream practitioner and essentials user

Both use one method. Each multiplies a weighted depth
average by written-down discounts. Depths come from the [Feature areas](#feature-areas) table and
the evidence there; issue numbers are `storytold/soundcraft` GitHub issues.

### Mainstream practitioner: ~36 %

The typical Pro Tools professional is a music or post engineer who tracks through an audio
interface, overdubs MIDI, edits, mixes with the stock plugins and bounces every week. This number
leaves out third-party plugin hosting, Avid cloud services and AI, control surfaces and sync,
immersive delivery, video, notation, and languages other than English.

| Area (weekly use) | Weight | Depth |
|---|---:|---:|
| Recording and monitoring through an interface | 20 % | 40 % |
| Editing (trim, fades, comping, Slip/Grid, nudge) | 22 % | 65 % |
| Mixing and routing (faders, sends, busses, inserts, PDC) | 18 % | 60 % |
| Automation | 10 % | 55 % |
| Built-in plugins and AudioSuite | 12 % | 35 % |
| MIDI recording, editing, instruments | 10 % | 30 % |
| Bounce, save and reopen | 8 % | 60 % |
| **Weighted depth** | 100 % | **50.6 %** |

| Discount | Factor | Evidence |
|---|---:|---|
| Interaction fidelity | ×0.90 | Shortcut collisions and dead shortcuts (#140 Heal, #144 Mix/Edit vs zoom, #7 Export); Multitool handles don't adjust audio (#5); generic plugin parameter panels (#138, #139); clip deletion inconsistencies (#3, #4) |
| Stability on real machines | ×0.92 | 26 open core-path bugs, e.g. bounce and latency (#59, #103), playback speed (#101), session saves (#86, #91), plus a launch failure (#142). Never-crash rules and property tests hold up: no crash reports on macOS since #16 |
| File exchange with Pro Tools users | ×0.85 | Engineers trade sessions, not stems. AAF imports linked PCM WAV/AIFF, mono OP-Atom MXF and embedded packed PCM on the same track. AAF export of audio edits awaits testing in another program. `.ptx` and OMF export are unavailable (#40). WAV/BWF stems and MIDI files work, so the factor isn't lower |
| **Result** | 50.6 × 0.90 × 0.92 × 0.85 = **35.6 % ≈ 36 %** | |

This comes out *below* the full number (~40 %), which is unusual. The
mainstream engineer's weekly core is interface recording and MIDI overdubs, exactly the
alpha-gate failures. The full number gets partial credit from areas this user doesn't weight:
editing breadth, five platforms built, agent control.

**User evidence** (GitHub, 2026-10-10; all 69 issues are from 28 outside reporters, none from
maintainers):
- **Praise:** 0 threads, and no "switched from Pro Tools" reports.
- **Open issues:** of 48 open, 26 are core-path bugs (editing, bounce, playback, sessions,
  shortcuts, plugin loading, recording monitoring), 7 are niche-path bugs (web build, CLI/MCP,
  Linux fonts and llvmpipe), and 15 are requests.
- **Requests:** several ask for other DAWs' feel: Ableton shortcuts and layout (#71, #72), an
  FL/Ableton port (#38), Audition-style file editing (#81, #82). AAX (#109), VST2/LV2 (#30),
  Ukrainian (#67).
- **Closed:** 21.
- **Contributions:** 12 outside contributors have merged PRs in the first week. That's
  engagement, not yet use on real projects.

### Essentials user: ~57 %

A user who needs only the essentials: makes a song, demo or podcast, records through the computer's default
microphone or interface, uses default settings, and exports a file to share.

| Core feature | Weight | Depth | Notes |
|---|---:|---:|---|
| New session, open a session, demo | 10 % | 80 % | |
| Import audio (drag and drop, WAV/MP3/AAC/FLAC) | 10 % | 80 % | Reads every common format |
| Record from the default device | 12 % | 65 % | Works on the default input; arming monitors the input only with Options > Monitor Input on Record-Enabled Tracks (#42) |
| Play, stop, loop, scroll, zoom | 10 % | 75 % | Half-speed after Stop (#101) |
| Basic editing: select, cut/copy/paste, split, trim, move, fades | 18 % | 70 % | #3, #5 |
| Undo/redo | 5 % | 90 % | Every command undoable |
| Volume, pan, mute, solo | 10 % | 85 % | |
| Add a stock effect (EQ, compressor, reverb) and pick a preset | 10 % | 60 % | Generic panels, few presets |
| Draw MIDI notes for a built-in synth | 5 % | 50 % | Two built-in instruments |
| Save and reopen | 5 % | 80 % | Web build can drop unsaved edits (#136) |
| Export / bounce a file to share | 5 % | 60 % | WAV/AIFF/FLAC only, no MP3/AAC |
| **Weighted depth** | 100 % | **72.4 %** | |

| Discount | Factor | Evidence |
|---|---:|---|
| Launch and stability | ×0.90 | Doesn't launch for one user (#142), X11 llvmpipe failure (#107), Linux symbols as boxes (#45), Windows shortcuts (#41); macOS is solid |
| Discoverability and UI clarity | ×0.90 | Pro Tools' dense layout with no onboarding or user guide; shortcut collisions; plugin windows are bare sliders |
| Opening files people send them | ×0.97 | These users get WAV/MP3, which work; only Pro Tools sessions fail |
| **Result** | 72.4 × 0.90 × 0.90 × 0.97 = **56.9 % ≈ 57 %** | |

## Feature areas

Weights by what Pro Tools users actually spend time on. **Breadth** = the feature exists;
**Ready** = it works deeply and correctly enough for paid work.

| Area | Weight | Breadth | Ready | Remaining (h) | What's there / what's missing |
|---|---:|---:|---:|---:|---|
| Recording and monitoring | 12 % | 75 % | **40 %** | 40–60 | Record Ready (Record arms, Play starts; F12 / Cmd+Space record at once), Wait for Note (the first qualifying MIDI event starts the pass at the start point: not a key release or a filtered event; see `midi-input.md`), punch in/out, punch on the fly with Options › Punch Recording (one Record mode at a time), pre/post-roll, loop record into numbered takes (the last on the track's playlist among its other material, the others in the Clip List, each also on a new playlist with Create New Playlists when Loop Recording on; pre-roll plays once; a final pass is kept past halfway, and a take stopped before the middle of the first pass is discarded, as in the target; a pass ended by a lost device, a disk failure, closing the session or a crash keeps every partial pass), canceling a take with Cmd+. / Ctrl+. (no clip, file or undo step; in loop record every pass), input monitoring through the strip, autosave/recovery, device, rate and buffer choice, recording straight to disk (#84, #888). Missing: duplex low-latency path, per-channel hardware input routing, TrackPunch/destructive punch beyond flags |
| Editing | 15 % | 92 % | **65 %** | 40–60 | Slip/Shuffle/Spot/Grid, every Edit menu command, fades/crossfades, playlists and comping, clip groups, nudge, Tab to transient, separate/heal/consolidate/strip silence. Open bugs: #3, #5 (Multitool handles), #140 (Heal shortcut), #86, #91, #92; no batch fade presets, no field-recorder workflows |
| Mixing and routing | 12 % | 85 % | **60 %** | 35–50 | Faders, pan, sends, busses, aux, masters, VCAs, folders, 10 inserts, PDC, solo modes, I/O Setup. Missing: sidechain inputs, hardware input mapping, outputs past the main mix's width outside Core Audio and directly chosen ALSA `hw:` interfaces, bus/AFL/PFL paths verified, HEAT; bugs #59, #103 |
| Automation | 7 % | 80 % | **55 %** | 20–30 | Lanes for volume/pan/mute/sends/plugin params, trim, Write/Touch/Latch, glide/thin/coalesce. Missing: surround-pan and object automation, Touch/Latch prime and preview modes, automation on control surfaces; bug #104 |
| Built-in plugins and AudioSuite | 8 % | 40 % | **35 %** | 80–120 | 29 processors + 3 instruments covering every AudioSuite category; Pro Tools bundles roughly three times as many plugins plus virtual instruments. No fidelity comparison, generic parameter UIs (#139). See [plugin-parity.md](plugin-parity.md) |
| Third-party plugin hosting | 8 % | 70 % | **45 %** | 40–60 | CLAP, VST3, AU: audio, params, latency, notes, state, presets, off-thread lifecycle, CLAP floating GUIs, VST3 editors on macOS, Windows and Linux/X11, embedded CLAP editors on Windows and Linux/X11, AU editors with a Cocoa view. Missing: embedded CLAP editors on macOS, sidechain buses, ARA, out-of-process sandboxing. AAX cannot be hosted (Avid SDK licence, PACE signing) |
| MIDI and instruments | 8 % | 70 % | **30 %** | 50–80 | Piano roll, event list, step input, quantize/transpose, real-time properties, SMF import/export, playing and recording from MIDI input devices, track output to external MIDI ports. Missing: MIDI Thru to external gear, MIDI clock/MTC out, merge recording, separate takes in loop recording (every pass goes into one clip), plug-in MIDI Learn (track and bus send mapping is available), instrument depth (no piano, organ or wavetable instrument), bug #98 |
| Score and notation | 2 % | 60 % | **35 %** | 20–30 | Grand-staff Score Editor, MusicXML export, printable SVG. Missing: notation editing depth (tuplets, articulations, lyrics, parts layout) |
| Elastic Audio, TCE, Beat Detective, pitch | 5 % | 70 % | **35 %** | 40–60 | Pitch-preserving warp on Elastic tracks, TCE, conform to tempo, Beat Detective and Identify Beat, audio-to-MIDI. Missing: per-algorithm choice (polyphonic/rhythmic/monophonic/varispeed/X-Form), warp markers UI depth, Elastic Pitch, quality vs Pro Tools unmeasured |
| Surround and immersive | 5 % | 55 % | **35 %** | 50–80 | Formats stereo → 9.1.6 and Ambisonics, surround panner, fold-down, multichannel bounce. Missing: object/bed routing (the Object view is disabled until it exists), Dolby Atmos renderer integration and ADM BWF, MPEG-H (new in 2026.4), binaural/headphone monitoring, surround automation; bug #89 |
| Video and post | 5 % | 60 % | **40 %** | 40–60 | Video track, H.264/ProRes/MJPEG decoders, sync offset, relinking, timecode rulers. Missing: HEVC/DNx/AV1, video bounce/export, timecode sync to external machines, speech-to-text transcript, field-recorder/iXML conform |
| Session, file management, interchange | 10 % | 55 % | **35 %** | 60–100 | `.scraft` + Audio Files, Save Copy In, Import Session Data, clip groups, track presets, session text export, audio-health report, limited AAF import (linked PCM WAV/AIFF, mono OP-Atom MXF and embedded packed PCM on the same track), first AAF export of audio edits. Outstanding work includes `.ptx` read/write, OMF export (#40), a session template browser, workspace/Soundbase browser, disk streaming of every long source (PCM at the session's rate streams), batch rename and bugs #86, #91, #136 |
| Collaboration, cloud, Sketch, Splice | 2 % | 0 % | **0 %** | not estimated | Avid services; out of scope unless the owner decides otherwise |
| Agent control (CLI, control channel, MCP) | 1 % | 100 % | **100 %** | 3 | Ahead of Pro Tools' scripting SDK; one open bug (#145) |
| **Weighted** | 100 % | **~70 %** | **~45 %** | **~520–810** | |

## Stage

**Pre-alpha.** Readiness (~40 %) is at the alpha bar, but the core-workflow gate
([`roadmap.md`](roadmap.md#alpha-gate)) fails three of six Pro Tools workflows on macOS, the main
platform:

- Tracking from a chosen interface at a chosen buffer size: **no**. Devices, rate and buffer size are chosen
  in the Playback Engine, and mix blocks follow the device callback up to 512 samples, but input and
  output are separate streams.
- MIDI recording: **unverified**. MIDI input devices play and record; the checks still needed are in
  the [alpha gate](roadmap.md#alpha-gate).
- Session interchange with Pro Tools or picture editors: **no**. [Limited AAF import](file-format-parity.md) handles linked PCM WAV/AIFF, mono OP-Atom MXF and embedded packed PCM, including combinations on the same track. AAF export writes audio edits and awaits testing in another program. OMF export and `.ptx` remain unavailable.

Editing, mixing with plugins, bouncing, and saving and reopening pass (with known bugs).

**Distance to alpha: ~5 points of readiness and ~110–180 agent-hours** (G-01, G-02, G-03 and part
of G-06). **Distance to beta: ~35 points and ~350–570 agent-hours**
(beta also needs ~75 % ready). The beta plan is in [`roadmap.md`](roadmap.md).

## Effort and calibration

Hours are **Opus 5.5 agent wall-clock hours**: one agent session working sequentially, including
tests and verification.

**Calibrated against this repo's history** (`git log`, `gh pr list`):

- The 10-05 bulk commits (`first commit` through `Video track, Audio Unit hosting…`, ~70k lines)
  carry batch-commit times, not authoring times, so they don't calibrate.
- The public week (2026-10-07 → 10-10, 42 merged PRs) does. Focused bug fixes with a regression
  test, +20 to +120 lines (#116–#122, #25, #28, #37, #61), took **~0.5–1.5 h** each. Small
  features of +200 to +1,000 lines (#32 light theme +516, #11 log file +981, #8 credits +666, #23
  plugin menus +259, #76 clip-gain fader +198) took **~2–5 h**: about **200–300 tested lines per
  agent-hour**.
- Areas were sized by the code they need at that rate (for example, MIDI device I/O plus MIDI
  recording ≈ 3–5k lines ≈ 12–25 h), plus a 1.3–1.5× tail factor for verification against Pro
  Tools behaviour, as FilmCraft observed for its long tail.

**Parallelism.** About 60–70 % of the work parallelizes across 4–5 agents by crate (dsp plugins,
hardware/playback, file interchange, UI, localization). The audio-thread and hardware work
serializes more, because it needs hands-on testing.

**Needs a human:**
- Owner decisions: AAX (requires Avid's SDK licence and PACE signing; probably never), `.ptx`
  reverse engineering (clean-room implications), Avid cloud features (out of scope by default).
- Hardware we don't have in CI: multichannel interfaces, ASIO drivers, control surfaces (HUI/MCU,
  EUCON is Avid-proprietary), MIDI keyboards, sync generators.
- Native-speaker review for every language beyond English.
- Ears: a mix engineer's A/B of plugins, fades and elastic audio.

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-30 | trivial | Recording row: Record from stop arms the transport (Record Ready, the button flashes) and Play or Space starts the pass; F12 and Cmd+Space (Ctrl+Space) still record at once, as in the target; percentages unchanged |
| 2026-12-28 | trivial | Third-party plugin hosting: the macOS entitlement is released (#153). Percentages and hours unchanged |
| 2026-12-24 | trivial | Recording row: only a Stop discards a loop take before the middle of its first pass; a lost device, a disk failure, closing the session or a crash keeps every partial pass; percentages unchanged |
| 2026-12-21 | trivial | Built-in plugin counts: 29 processors + 3 instruments with the IR Reverb (#1118). Percentages unchanged |
| 2026-12-18 | trivial | Recording row: Wait for Note in the Transport and toolbar MIDI controls: the first qualifying MIDI event (a note-on, controller, pitch bend, aftertouch or program change the MIDI Input Filter records, from an input a record-enabled track listens to; not a key release) starts the pass and is recorded at the start point; no pre-roll; exclusive with Count Off; F11 preference; percentages unchanged |
| 2026-12-18 | trivial | Recording row: Record from stop arms the transport (Record Ready, the button flashes) and Play or Space starts the pass; F12 and Cmd+Space (Ctrl+Space) still record at once; percentages unchanged |
| 2026-12-18 | trivial | Recording row: loop record puts the last take on the track's playlist among its other material and keeps every take, numbered, in the Clip List; Create New Playlists when Loop Recording (off by default) also copies each take but the last to a new playlist, as in the target; percentages unchanged |
| 2026-12-18 | trivial | Recording row: loop record plays pre-roll once before the first pass, keeps a final pass only past halfway, and discards a take stopped before the middle of the first pass, as in the target; percentages unchanged |
| 2026-12-15 | trivial | Recording and monitoring: dropped "monitoring opt-out (#42)" from Missing; record-enable no longer turns on input monitoring, only I does, or Options > Monitor Input on Record-Enabled Tracks. Percentages unchanged |
| 2026-11-28 | trivial | Recording row: Cmd+. (Ctrl+. on Windows) while recording stops and discards the take, every pass of it in loop record, with no clip, file or undo step; percentages unchanged |
| 2026-11-20 | minor | Recall Inserts / Recall Sends from an insert or send slot (#639); the Session row's "track presets" covers it. Percentages unchanged |
| 2026-11-19 | minor | Session row: track presets saved to a Track Presets folder and recalled from the Track menu or a track name's menu (#639). Percentages unchanged |
| 2026-11-15 | minor | Historical ROADMAP sync over 27 October–15 November: releases v0.14.0–v0.20.1, clip drawing and edit-mode colours, Edit-window I/O volume and pan, Grid/Nudge time scales, a new-tracks workflow, device/buffer application (#1077), sample-accurate volume automation (#1355), session and format hardening (#892, #890, #995, #993), VST3 multi-out and offline-render support, BWF timecode, about a 20 % faster mix bounce in the #1144 demo benchmark and craft-libs cutovers; no new measurement of menu breadth, readiness or effort |
| 2026-11-14 | minor | Strict external-WAV AAF import added to format, interchange and alpha-gate evidence; readiness estimates unchanged |
| 2026-11-09 | trivial | Built-in plugin counts: 28 processors + 3 instruments with the Frequency Shifter. Percentages unchanged |
| 2026-11-05 | trivial | Localization row: English plus a near-complete pt-BR catalog for fixed UI strings (PR #1346), not native-reviewed. Percentages and hours unchanged |
| 2026-10-30 | minor | Performance row and tracking list: recording goes to disk (#84; long takes continue in a new file, #888); scores unchanged |
| 2026-10-24 | trivial | Built-in plugin counts: 27 processors + 3 instruments on `main`, and 24 + 2 in the 3bc2d92 code snapshot; the sampler (#108) is no longer listed as missing. Percentages unchanged |
| 2026-10-22 | trivial | Localization: the interface falls back to the system's Japanese, Chinese and Korean fonts, ordered by the interface language (#141); readiness estimates unchanged |
| 2026-10-10 | minor | Readiness-by-audience table: hours to ~95 % for full (950–1,450 h), mainstream (380–600 h) and essentials (110–200 h). The full number is already the additive weighted sum over the written dimension table (40.6 %); method unchanged |
| 2026-10-10 | minor | Added the mainstream-practitioner (~36 %) and essentials-user (~57 %) numbers with written weights, discounts and user evidence. Checked the full ~40 %: it is the written dimension weights × values (40.6 %), so it doesn't move |
| 2026-10-10 | minor | Stage alpha → pre-alpha under the core-workflow gate; alpha distance ~110–180 h |
| 2026-10-10 | major | Full re-measure against Pro Tools Ultimate 2026.4.1: two numbers (breadth ~70 %, ready ~40 %), dimension and area tables with hours, stage alpha; hours re-calibrated from PR history (110–150 h → 950–1,450 h to full parity: the old figure counted presence only) |
| 2026-10-07 | major | Area table and "~65 % overall, 110–150 h" estimate (then in ROADMAP.md) |
