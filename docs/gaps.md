# Where SoundCraft falls short of Pro Tools

> **Last reviewed:** 2026-11-14 · **Last updated:** 2026-12-13 · **Change:** minor (G-03: `.ptx` single-track attribution fix — the placement-block reader wins whenever it places any clip, the skeleton scan is fallback only, and empty audio tracks survive an import; previously minor: G-03: `.ptx` placement-block import via the vendored clean-room MIT reader — clips land at their stored positions, every other entry lands in a counted bucket, the skeleton scan remains as fallback, rate-mismatch refusal names both rates; previously minor: G-03: `.ptx` clip positions reconstructed from verified record fields — regions at their X offset, comp alternatives counted per region, tracks joined by trailer GUID/name/base region — and the newer `44`-era flag shapes verified on two sessions; previously minor: G-03: `.ptx` version read by whole-file majority scan; import report categorises every skip; marker/automation/routing/MIDI sections proven absent from the decoded structure; previously minor: G-03: `.ptx` sessions import fully — merged tracks, clips, sources and constant tempo with media kept as references; `.ptf` investigated and refused; previously minor: G-03: `.ptx` sessions import as a shell — name, sample rate and a probed media inventory; previously minor: G-02: `setup.midi_input_devices` switches the devices in the app; previously minor: G-19: the shared craft-libs UI layer is listed, with its phases; previously minor: G-09: the zh-Hans catalog now covers the fixed UI strings, with a Han fallback and a web subset; previously minor: G-05: the signed macOS app and CLI carry the plugin-loading entitlements; previously minor: G-01: the Playback Engine shows the current device choice after a command changes it, and a buffer size the driver does not take is reported; previously trivial: G-04: Number of Loops accepts up to 1,000; crossfade remains open; previously minor: G-06: recording to disk is done (#84, long takes #888); streaming sources remain; previously minor: G-02 shrunk: MIDI input devices work; G-03: strict external-WAV AAF import; previously minor: G-05: plugin editors on Linux/X11; previously trivial: G-09: the pt-BR catalog now covers helper-passed tooltips, the status bar, the remove-session prompt and engine error text; G-08: Frequency Shifter, 28 processors; G-04: volume automation read at every sample, #1354; G-01: `setup.playback_engine` applies the device buffer in the desktop app; G-04: Clip Looping crossfade and loop count) · **Target:** Avid Pro Tools Ultimate 2026.4.1

Every known shortfall, one entry each, ranked by how much it stops a Pro Tools user from doing
real work in SoundCraft. This is the work list: pick from the top. Rows marked **alpha blocker**
fail the core-workflow gate in [`roadmap.md`](roadmap.md#alpha-gate) and keep SoundCraft pre-alpha. Numbers and weights live in
[`target-app-parity.md`](target-app-parity.md); the plan that orders these into milestones is
[`roadmap.md`](roadmap.md). Hours are Opus 5.5 agent-hours (calibration in target-app-parity.md).
Estimates marked "≈" are judgements; issue numbers are `storytold/soundcraft` GitHub issues.

When you close a gap, delete its entry (or shrink it) in the same PR, and bump the timestamp.

## Ranked gaps

| # | Gap | Dimension | Doc | Est. (h) |
|---|---|---|---|---:|
| G-01 | **Alpha blocker.** No channel routing or duplex low-latency path (device, rate and buffer choice done; ASIO opt-in) | Hardware | [hardware-parity.md](hardware-parity.md) | 15–25 |
| G-02 | **Alpha blocker.** MIDI devices: input works (checked on Linux only); no output, clock or loop/merge recording | Hardware / MIDI | [hardware-parity.md](hardware-parity.md) | 12–22 |
| G-03 | **Alpha blocker.** Session exchange remains incomplete (strict external-WAV AAF import; `.ptx` imports tracks, clips at verified positions, sources and constant tempo, but not take selection, automation or routing; no AAF/OMF export, OMF import or `.ptx` layout) | File formats | [file-format-parity.md](file-format-parity.md) | 50–90 |
| G-04 | Open correctness bugs in features counted as done (~25 issues) | Stability | this file | 25–40 |
| G-05 | (Entitlement part: alpha blocker for the mix row) Third-party VST3s blocked in the signed macOS build; AU editors missing | Ecosystem | [plugin-parity.md](plugin-parity.md) | 10–15 |
| G-06 | Sources decoded whole into RAM (recording to disk is done: #84, #888) | Performance | [hardware-parity.md](hardware-parity.md) | 15–25 |
| G-07 | Nothing is compared against Pro Tools' output (no fidelity harness) | Features | this file | 20–30 |
| G-08 | Built-in plugin catalogue thin and unverified | Features | [plugin-parity.md](plugin-parity.md) | 80–120 |
| G-09 | English-first UI with pt-BR and zh-Hans catalogs (neither native-reviewed); all fixed UI strings covered, CJK fallback ships, no other Pro Tools languages and no RTL/complex-script shaping | Localization | [localization-parity.md](localization-parity.md) | 55–90 |
| G-10 | No control surfaces (HUI/MCU, EUCON) | Hardware | [hardware-parity.md](hardware-parity.md) | 40–70 |
| G-11 | No external sync (MTC, LTC, MIDI clock, video reference) | Hardware | [hardware-parity.md](hardware-parity.md) | 15–25 |
| G-12 | Immersive delivery: no Dolby Atmos/ADM BWF, MPEG-H, binaural | Features | [file-format-parity.md](file-format-parity.md) | 50–80 |
| G-13 | Sidechain inputs, ARA, out-of-process plugin sandboxing | Ecosystem | [plugin-parity.md](plugin-parity.md) | 30–50 |
| G-14 | Windows/Linux/Web exercised only lightly at runtime; no PR CI running the tests | Platforms / Stability | this file | 20–40 |
| G-15 | Elastic Audio depth: one algorithm, no Elastic Pitch | Features | [target-app-parity.md](target-app-parity.md) | 30–45 |
| G-16 | Session templates, track presets, workspace browser, batch rename | Features | [target-app-parity.md](target-app-parity.md) | 25–40 |
| G-17 | Video: HEVC/DNx decode, video export, external timecode | Features / Formats | [file-format-parity.md](file-format-parity.md) | 30–50 |
| G-18 | Speech-to-text transcription | AI | this file | 30–50 |
| G-19 | UI feel: shared craft-libs UI layer, generic plugin windows, shortcut collisions, pro-grade meters and scaling | UI/UX | [ui-parity.md](ui-parity.md) | 60–100 |
| G-20 | MIDI/instrument depth: MIDI learn, notation editing | Features | [target-app-parity.md](target-app-parity.md) | 40–60 |
| G-21 | Compressed export (MP3, AAC/M4A, Ogg/Opus) | File formats | [file-format-parity.md](file-format-parity.md) | 10–20 |
| G-22 | Avid cloud services (collaboration, Sketch, Splice, sign-in) | Ecosystem | — | not estimated (owner decision) |

## Details

### G-01. Audio interface support

- **Done (2026-10-12):** Setup › Playback Engine chooses the audio system, output and input
  device, sample rate and device buffer size (kept with the preferences, per machine; `ui.audio_device`
  for agents); f32 and 16/32-bit integer devices; ASIO behind the opt-in `asio` build feature
  (verified on Windows with an SSL 2+ at 128 samples).
- **Done (2026-10-25):** `setup.playback_engine` and `setup.hardware` apply `device` (the output
  name) and `buffer_size` in the desktop app on the same path as the Playback Engine window
  (`ui.audio_device`) and return the open device. `buffer_size` is any integer 16..=8192 and is
  not rounded onto the window's power-of-two list. Headless (CLI, no app) still stores the request
  and returns `applied: false`, with `buffer_size` null when unset; playback does not read those
  session values.
- **Done (2026-11-25):** the Playback Engine shows the current choice when `ui.audio_device` or
  `setup.playback_engine` changed it while the window was closed or open, and Apply no longer puts
  an earlier choice back. Closing the window from the menu discards unapplied edits, as its close
  button does. A change made elsewhere that replaces unapplied edits is said in the window and the
  status line (Pro Tools' dialog is modal, so it never meets this case). Checked on macOS (Core
  Audio, RME UFX and a second input device).
- **Done (2026-11-25):** a buffer size the driver does not take is reported: `ui.audio_device`,
  `setup.playback_engine` and `setup.hardware` return a `buffer_note`, `ui.audio_device` also
  returns the driver's range as `device.buffer_range`, and the Playback Engine shows the note under
  Output (#1757). On macOS an RME UFX's driver allows 15–3072 frames; 4096 opens at its default
  buffer. The note says the size the device runs at (`device.buffer_running`, from the open
  stream), and a device that reports one size (shared-mode WASAPI reports its period, 480 frames at
  48 kHz) is said to run only at that size. A size the driver takes while the stream runs at
  another (a host may round it) is said too.
- **Missing:** routing to physical channels (I/O Setup), one duplex stream on one clock (input and
  output are still separate cpal streams), latency reporting and record-offset compensation, ASIO
  in official builds (owner decision: Steinberg's SDK is proprietary or GPLv3), JACK, and
  verification on Linux. The mix still runs in fixed 512-sample blocks.
- **Evidence:** code above; Playback Engine window says "Mix block size: 512 samples"; issue #42
  (no input device selection, forced monitoring feedback with virtual routing).
- **Impact:** blocks tracking with any multichannel interface; latency makes overdubs hard.
- **Estimate:** ≈ 25–40 h (device enumeration and selection, buffer size, duplex stream with one
  clock, ASIO feature build, per-channel I/O mapping into I/O Setup, latency reporting and
  record-offset compensation). Needs hands-on hardware testing.

### G-02. MIDI devices

- **Done (2026-10-12):** MIDI input devices (`crates/playback/src/midi.rs`, `midir`): keyboards
  play record-enabled and input-monitored MIDI and instrument tracks live and are recorded into
  MIDI clips, with a device and channel choice per track. Controllers, pitch bend, aftertouch
  and program changes reach the instrument live. Notes are kept per device and channel, and a
  full input queue releases the notes of its device and marks the take incomplete. The device
  switches (Setup › Playback Engine, also opened by Setup › MIDI › MIDI Input Devices) are app
  preferences. User guide: [midi-input.md](midi-input.md). On Linux, live play was checked with
  a hardware keyboard (Akai MPK mini 3) and recording with a virtual one;
  **not yet on macOS or Windows** (type-checked only).
- **Done (2026-11-25):** in the app, `setup.midi_input_devices` switches the devices themselves, as
  the Playback Engine's switches do, and replies with each device's state (#1753). Headless, it
  still only stores the names in the session and replies `applied: false`.
- **Missing:** MIDI output (external synths, MIDI tracks without an instrument), MIDI clock/MTC
  out, loop and merge recording (a MIDI take replaces what it covers; a loop pass piles every
  pass into one clip), audition from the MIDI editor (`midi_editor.rs:288`), MIDI
  input on FreeBSD and the web. `setup.midi_studio` still only stores names
  in the session.
- **Impact:** you can play and record a keyboard, not drive hardware synths or sync other gear.
- **Estimate:** ≈ 12–22 h (output tracks and thru, clock out, merge/loop takes, controller path).

### G-03. Session interchange with Pro Tools

- **Done (2026-11-14):** strict AAF import for CompositionMob SourceClip/Filler edits with external
  mono/stereo PCM WAV media. It creates editable clips with source handles, relink and absolute or
  relative timecode mapping. The reader bounds cached property data to 128 MiB and rejects duplicate
  local references before expanding objects.
- Embedded packed PCM turnovers can be previewed from disk and imported by track. The session
  copies each referenced source with all available handles, preserves static clip gain, and maps transition lengths to equal-power fades.
- **Done (2026-12-13):** `.ptx` session import, full pass. `file.preview_ptx` and `file.import_ptx`
  decode the session container (per-page XOR decode with a mode-key check) and report the session
  name, the application version (a whole-file majority scan of the length-prefixed `[u32 len]`
  version records every era writes, falling back to the first version-shaped token inside the
  header window), the dominant sample rate, the constant session tempo when
  a tempo block matches that rate, and a media inventory probed from the WAV headers (channels,
  frames, rate) next to the session folder and its `Audio Files` subfolder. The import merges the
  decoded track table (audio, aux and master tracks), the clip records and the referenced sources
  into the destination session through the same merge path the strict AAF import uses: media stay
  as external references and stream from disk when they can, otherwise they decode under a 512 MiB
  cap; the constant tempo lands at tick 0 of an empty session, and the report says when it could
  not be applied. Clip positions are reconstructed from verified record fields: a region starts at
  its X sample offset with its length, and a comp alternative of a placed region is counted, never
  stacked, because the selected take is not stored in a decodable field; the flag shapes carrying
  those fields were verified on 100% of media-resolved records of the sessions where the shape
  appears (a `33` era and a newer `44` era, the latter on two independent sessions), and shapes
  whose fields fail the verified formulas are reported, never placed. Every clip is attributed to
  a track by its trailer GUID (matched byte-exactly against the track table), then by unique name,
  then by its base region's track. Every skipped clip is accounted for in a named bucket that sums
  to the clip total, and the report categorises media that is missing, invalid or off-rate. The
  container reader refuses anything without the session magic; media names from the file are treated
  as hostile input (plain names only, resolved inside the search folders). Checked on four real
  reference sessions of four eras (9–112 tracks), including a 112-track session importing 229 media
  files without copying any of them; the version, tempo, media and skip counts of each import were
  verified against the files, and the placed clips of the two largest sessions were checked span by
  span against the media frame counts.
- **Done (2026-12-13):** `.ptx` placement-block import. For the newer session generations the
  structure no longer rests on the black-box skeleton scan alone: a vendored clean-room `.ptx`
  reader (MIT; `crates/ptx-format`, from the knobmob `ptx-session-kit` project, credited in
  `ATTRIBUTION.md`) decodes the session's own placement blocks — per-track playlists with sample
  positions and per-region media offsets and lengths — and builds the plan from them: a clip starts
  at its sample position minus its region's sync offset (or at the placement's absolute start when
  that field is present) and reads its media from the region's offset. Muted clips (the source DAW
  does not play them), fades, tick-only positions (a tick-to-sample conversion needs a tempo map the
  plan does not carry yet), stereo-pair twins (`.L`/`.R` halves over one window), alternate
  playlists and orphan playlists (no track row references them — an anomalous track table leaves
  clips with no track to land on) are each counted in a named bucket that sums with the placed
  clips to the placement total. The placement-block reader reads the session's own layout, so once
  it decodes the file and places any clip its structure wins outright; the skeleton scan remains
  the fallback for the generations the vendored reader cannot decode and for files whose placement
  blocks placed nothing. (An earlier rule let the reader placing *more* clips win, which a session
  whose clip records all misread the same trailer GUID could force onto a single track: the record
  scan counts take records and every playlist generation of the file, so its raw count is not a
  fidelity measure. Every audio track of the placement-block path also survives an import even when
  its playlist is empty, taking its channel layout from the track row, so the track count matches
  the session's.) Re-validated on the four reference sessions with no regression (the largest went
  from 237 to 1,054 placed clips); the session that exposed the single-track symptom now imports
  its 88 active-playlist clips across the 6 tracks that hold them, with its 261 alternate-playlist
  placements and 1 muted clip counted in named buckets, plus a fifth session with an anomalous
  track table whose 61 orphan placements are now reported by name instead of failing silently; a
  non-empty destination whose rate differs is refused naming both rates. Markers, tempo change
  maps, automation, routing and MIDI remain unimported.
- **Investigated (2026-12-13): `.ptf` sessions.** Files from the older era carry the same 17-byte
  container header, but their body is obfuscated per file in a way we could not reverse: no
  repeating XOR key, no zero filler to derive a key from, and repeated saves of one session differ
  byte-for-byte at equal length. The reader refuses them at the magic check with a clean error;
  they remain unsupported.
- **Missing:** for AAFs with external WAV media, clip gain, fades, transitions and split channels
  (one channel of a stereo file); for embedded media, compressed essence, nested compositions with
  more than one edit or with gaps, and varying gain (bypassed; only static gain is kept); original
  transition curves, plugin and pan automation, mixed-rate AAF import, AAF export; OMF import and export; the `.ptx`
  comp-take selection (a placed region and its alternatives share a slot; no field marks the
  selected take, so one clip per region is placed and the alternatives are counted), tempo change maps (only the constant block exists),
  markers, time signatures, automation, routing, playlists, takes and MIDI (the strings that look
  like these are track names or embedded plugin state — no records of them were found in the
  decoded structure of any session checked), clip fades and gains (the per-clip trailer varies only
  in its id blob; its remaining pattern is constant across every record of the largest session
  checked), and any `.ptx` write; `.ptf` (sessions from
  versions 7–9); Media
  Composer–compatible sessions (#40). Our session format is `.scraft` JSON.
- **Impact:** a main-format requirement for beta. AAF support depends on media and edit types. Exporting a session back to editorial remains open.
- **Estimate:** AAF/OMF import + export ≈ 50–90 h (FilmCraft already writes AAF/OMF; we can learn
  from it but not share code). The `.ptx` black-box study was approved by the owner; decoding the
  layout landed on top of the estimate.

### G-04. Correctness bugs in "done" features

**Fixed (2026-10-19, #791):** Float32 WAV and AIFF-C encoding retain finite samples above full scale. Whole-file and streaming tests cover both formats, integer clipping, and the existing NaN/infinity behavior. A bounce regression checks preserved headroom and file/report agreement with normalization off, then checks normalized output.

**Fixed (2026-10-18):** Mono device playback averages the stereo channels before output clipping,
**Fixed (2026-10-16):** Master fader volume automation uses the first and last samples of each
**Fixed (2026-10-16):** Aux, folder and master latency calculations now skip inserts already
render block, matching track faders. A breakpoint at the next block no longer ramps the preceding
block, and ramps reach their last-sample value. Regression tests cover nonzero render starts,
one-sample callbacks and several block sizes. Since #1354, track and master volume automation is read at
every sample, so its interior breakpoints no longer depend on the block; send levels and plugin parameters
are still read once per block.

disabled for producing NaN or infinity. Subsequent blocks compensate only for healthy inserts;
regression tests verify rendered impulse timing, retained healthy latency and reset/retry at
64- and 512-sample blocks, with audio tracks as the control.

instead of discarding the right side. Surround mixes average both sides of the ITU stereo
fold-down. Regression tests cover right-only and left-only audio, equal and opposite-polarity
channels, clipping order, centered mono tracks, each 5.1 channel and 1-, 37- and 512-frame callbacks.
**Fixed (2026-10-16):** Split into Mono now gives each output track its own source channel,
including surround channels, instead of repeating channel zero. Clip edits, source timestamps,
Undo/Redo and save/reopen are covered by regression tests; missing or empty media fails atomically.

**Open (2026-10-25):** the Clip Looping dialog (#1030) has no option to crossfade the loops into
each other.

Open on 2026-10-10 (several have PRs open):
editing #3, #5, #140, #144; clip/session #86 (PR #123), #88 (PR #130), #91 (PR #124), #92 (PR #132);
automation #104 (PR #134); mix/bounce #59 (PR #131), #103 (PR #133), #152; playback #101 (PR #129);
MIDI #87, #98 (PR #125); import #89 (PR #128); CLI #95, #96 (PR #126, #127); MCP #145 (PR #146);
web #63, #64, #136; Clip List #4 (PR #75); plugin view #6; shortcuts #7, #41;
launch #142; Linux #45, #107.
- **Impact:** each one is small, but together they say "presence is not parity": an outside
  contributor found seven in one sitting (#116–#122).
- **Estimate:** ≈ 25–40 h at 0.5–1.5 h each, plus review of the open PRs.

### G-05. Plugin hosting on macOS

- **Fixed (pending release):** the `com.apple.security.cs.disable-library-validation` and
  `com.apple.security.cs.allow-unsigned-executable-memory` entitlements are now in
  `entitlements.plist` and applied to the app and the CLI (#153, #149); verify on a signed build
  with `codesign -d --entitlements - SoundCraft.app` and a third-party VST3.
- **Missing:** AU editor views
  (`crates/au-host/src/lib.rs` header: "Not hosted yet: Audio Unit editor views"). Embedded CLAP
  GUIs on macOS (#485). VST3 and embedded CLAP editors are hosted on Windows and Linux/X11.
- **Estimate:** ≈ 9–14 h (AU Cocoa views and embedded CLAP on macOS).

### G-06. Memory-bound media

- **Done:** recording to disk: takes are written to disk as they record (#84), and a take that
  reaches the readable file size goes on in a new file and is placed whole, crash recovery included
  (#888).
- **Missing:** streaming sources from disk. Every source is decoded whole into the `SourcePool`.
- **Impact:** hour-long multitrack sessions exhaust memory.
- **Estimate:** ≈ 15–25 h.

### G-07. Fidelity harness against Pro Tools

- **Missing:** any measured comparison: null tests of bounces of the same material, fade curve
  and pan-law checks, plugin frequency/dynamics responses, elastic-audio quality, automation
  timing. Pro Tools is installed; it can be driven black-box with synthetic sessions (outputs kept
  under `plan/`, never committed).
- **Estimate:** ≈ 20–30 h for the harness and the first 20 scored cases; turns many "≈" in
  target-app-parity.md into measurements.

### G-08. Built-in plugins

See [`plugin-parity.md`](plugin-parity.md): 28 processors + 3 instruments against Pro Tools'
roughly 80 bundled processors and instruments; no fidelity checks; generic parameter UIs; EQ
parametric request #139. ≈ 80–120 h.

### G-09. Localization

See [`localization-parity.md`](localization-parity.md): pt-BR and zh-Hans catalogs cover the menu
labels and every fixed UI string passed to `text` / `localized_format!` or localized inside a button,
toggle or close button (test-checked), including the Edit-window status bar, the remove-session
question and the send help text; pt-BR also matches engine errors against catalog templates through
`error_text`, while zh-Hans keeps diagnostics English. Chinese has a Han font fallback on the desktop
(a system face, never redistributed) and an OFL subset in the web build, ordered ahead of the Hangul
fallback except under a Korean interface. What remains is independent native-speaker review of both
catalogs, the other Pro Tools languages (Spanish, French, German, Japanese, Korean, Traditional
Chinese, Hindi/Arabic for the non-target languages), and egui's lack of complex-script shaping and
RTL; values built at run time (file, track and device names) and engine command parameter
documentation stay untranslated. ≈ 55–90 h plus native-speaker review.

### G-10. Control surfaces

None: no HUI or Mackie Control, no EUCON (Avid-proprietary, needs Avid's SDK: owner decision),
no generic MIDI controller mapping. Pro Tools users on S1/S3/S4/S6/Dock or HUI devices can't
switch. ≈ 40–70 h for HUI/MCU plus a mapping layer; hardware needed to verify.

### G-11. Sync

No MTC/LTC chase or generation, no MIDI Beat Clock (`setup.midi_beat_clock` stores a flag only),
no video reference or word clock awareness, no Satellite-style linking. ≈ 15–25 h after G-01/G-02.

### G-12. Immersive delivery

No Dolby Atmos renderer integration, ADM BWF import/export, re-renders, binaural monitoring,
MPEG-H (new in Pro Tools 2026.4), surround/object automation. ≈ 50–80 h; Dolby's renderer and
SDKs are licensed, so we'd write our own ADM and object renderer.

### G-13. Plugin ecosystem depth

No sidechain (key input) buses for any host; no ARA (Melodyne-style editing is a menu in Pro
Tools); plugins run in-process, so a crashing plugin can take the session down. ≈ 30–50 h. AAX
cannot be hosted (#109): Avid's AAX SDK licence and PACE signing; owner decision, likely never.

### G-14. Platforms and CI

Only `freebsd.yml` and `windows-arm64.yml` run on pull requests, and only for manifest paths;
nothing runs `cargo xtask ci` on PRs. Windows and Linux have startup and rendering reports
(#41, #45, #107, #142). ≈ 20–40 h (a PR CI matrix plus runtime smoke tests on three OSes).

### G-15. Elastic Audio depth

One warp algorithm; Pro Tools offers several per track (polyphonic, rhythmic, monophonic,
varispeed, high-quality offline) plus Elastic Pitch and warp-marker editing depth. ≈ 30–45 h.

### G-16. Session management

Session templates, track-preset recall UI and browser, workspace/sound browser with previews,
batch rename (new in 2026.4), disk-usage and relink depth remain. Track-preset saves capture the
current hosted-plugin state before writing (#661); recall UI, partial recall and preset browsing remain
tracked in #639. ≈ 25–40 h.

### G-17. Video and post

No HEVC, DNxHD/HR or AV1 decode; no bounce with video; no external timecode/9-pin; no iXML
field-recorder conform. ≈ 30–50 h.

### G-18. Speech-to-text

Pro Tools transcribes dialogue to a searchable transcript (upgraded in 2026.4). We have a
settings command only. Needs an openly licensed local speech model. ≈ 30–50 h.

### G-19. UI feel

See [`ui-parity.md`](ui-parity.md). ≈ 60–100 h.

- **Shared craft-libs UI layer.** Part of it is shared already: the craft-ui runtime and shell
  (`framework.rs`: commands, focus, keys, overlays, window embedding), panel docking through
  `DockArea` (`docking.rs`), the framework dialog host, font loading, the Preferences draft, and
  from `craft-keymap` and `craft-theme` the chord types, shortcut overrides and the light or dark
  mode. Still SoundCraft's own: the menu bar (`menus.rs`; `craft-menu` is not a dependency yet),
  the shortcut table (`shortcuts.rs`), the app's dialog windows, the `Tokens` colours
  (`theme.rs`), the toolbar and the generic widgets (`widgets.rs`). Moving those onto
  `craft-menu`, `craft-keymap`, `craft-ui-panels`/`-patterns` and `craft-theme` takes six
  phases, each one PR or a short series that keeps behaviour: repin craft-libs, egui and winit
  (≈ 2 h, measured); shell and window (3–6 h); menus and keymap (18–28 h); dialogs (20–30 h);
  theme tokens (10–16 h); generic widgets (20–35 h); ≈ 70–115 h in all. These are our own
  estimates, from the size of each file and the open PRs that touch it (#2162 lists the steps).
  None blocks the alpha: the repin may land any time, the other phases follow the G-01, G-02,
  G-03 and G-06 PRs.
  - **How this relates to the ≈ 60–100 h above:** Phases 0–2 (≈ 25–35 h) are the first part of
    the UI feel pass and also answer its shortcut part, so they are inside G-19's estimate.
    Phases 3–5 (≈ 50–80 h) move existing dialogs, colours and widgets without new parity, so
    they come on top of it and are not counted in the 60–100 h.

### G-20. MIDI and instrument depth

MIDI learn, drum machine depth, notation editing (tuplets, lyrics,
articulations, parts). ≈ 40–60 h.

### G-21. Compressed export

Bounce writes WAV/BWF/RF64, AIFF and FLAC; Pro Tools also writes MP3 and AAC/M4A in Bounce Mix.
≈ 10–20 h (pure-Rust encoders).

### G-22. Avid cloud services

Collaboration, cloud projects, Sketch, Splice, Learn, sign-in: 11 of the 30 menu leaves still
missing. Out of scope unless the owner decides otherwise.

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-13 | minor | G-03: single-track attribution fix — the placement-block reader wins whenever it decodes and places any clip (the skeleton scan's raw record count is not a fidelity measure and a misread trailer GUID can pile every record onto one track); the skeleton scan is fallback only; the placement-block path keeps every audio track even when its playlist is empty; the session that exposed the symptom imports its 88 active-playlist clips across the 6 tracks that hold them; four reference sessions re-validated; estimates unchanged |
| 2026-12-13 | minor | G-03: `.ptx` placement-block import via the vendored clean-room MIT reader (`crates/ptx-format`) — clips land at the positions the session's own placement blocks store; muted, fade, tick-only, stereo-pair, alternate and orphan placements are counted in named buckets that sum to the placement total; the skeleton scan remains the fallback and the better-placing reader wins; four reference sessions re-validated with no regression (largest: 237 → 1,054 placed) and a fifth session with an anomalous track table now reports its orphans; the rate-mismatch refusal names both rates; estimates unchanged |
| 2026-12-13 | minor | G-03: `.ptx` clip positions reconstructed — region records give the timeline start and length, comp-alternative records the source offset and shared slot, verified on 100% of media-resolved records of the sessions where each flag shape appears (including the newer `44` era on two independent sessions); tracks joined by trailer GUID, unique name or base region; placed spans cross-checked against media frame counts on the two largest reference sessions; estimates unchanged |
| 2026-12-13 | minor | G-03: `.ptx` version read by whole-file majority scan of the length-prefixed records; the report categorises every skip (media missing/invalid/off-rate, clip records per reason); marker, time-signature, automation, routing, playlist, take and MIDI sections proven absent from the decoded structure; four reference sessions re-validated; estimates unchanged |
| 2026-12-13 | minor | G-03: `.ptx` full import — track table, clip records and sources merged through the AAF merge path, media kept as external references, constant tempo onto empty sessions; `.ptf` investigated and refused at the magic check; estimates unchanged |
| 2026-12-11 | minor | G-02: `setup.midi_input_devices` switches the devices in the app (#1753); estimates unchanged |
| 2026-12-09 | minor | G-19: add the shared craft-libs UI layer (menus, keymap, dialogs, theme tokens, generic widgets) in six phases, ≈ 70–115 h, none an alpha blocker; what is shared already is listed; Phases 0–2 (≈ 25–35 h) are inside G-19's estimate, Phases 3–5 (≈ 50–80 h) come on top. G-19 estimate unchanged |
| 2026-11-28 | minor | G-05: library-validation and unsigned-executable-memory entitlements for the macOS app and CLI, so signed builds load third-party plugins (#153, #149); G-05 estimate ≈ 9–14 h |
| 2026-11-25 | minor | G-01: the Playback Engine shows the current device choice after a command changes it, and Apply keeps it; a buffer size the driver does not take is reported, with the driver's range (#1757); estimates unchanged |
| 2026-11-23 | trivial | G-04: Clip Looping Number of Loops accepts up to 1,000; crossfade remains open; estimates unchanged |
| 2026-11-14 | minor | G-03: strict external-WAV AAF import with bounded property caching; AAF/OMF export, OMF import and `.ptx` remain; estimates unchanged |
| 2026-11-13 | trivial | G-09: the pt-BR catalog now covers tooltips localized inside buttons and toggles, the Edit-window status bar, the remove-session question, the send help text and engine errors shown in the status line; estimates unchanged |
| 2026-11-09 | trivial | G-08: 28 processors + 3 instruments with the Frequency Shifter |
| 2026-11-04 | trivial | G-04: track and master volume automation read at every sample, so breakpoints act on their own sample in any block size (#1354); estimates unchanged |
| 2026-10-30 | minor | G-06: recording to disk is done (takes written as they record, #84; long takes continue in a new file, #888); only streaming sources from disk remain |
| 2026-10-30 | minor | G-05: VST3 and embedded CLAP editors on Linux/X11 (#527) |
| 2026-10-25 | trivial | G-04: Clip Looping (#1030) lacks the loop crossfade option, and Number of Loops stops at 512 while length and fill make up to 1000 loops |
| 2026-10-25 | trivial | G-01: `setup.playback_engine` and `setup.hardware` apply the device and buffer in the desktop app; headless returns `applied: false` |
| 2026-10-24 | trivial | G-08: 27 processors + 3 instruments, as the plugin registry holds; G-20: the sampler shipped (#108), so it is no longer listed as missing |
| 2026-10-19 | trivial | G-04: Float32 encoding retains finite headroom (#791); integer clipping and non-finite handling retained |
| 2026-10-18 | trivial | G-04: mono device stereo/surround fold-down fixed and regression-tested; estimates unchanged |
| 2026-10-16 | trivial | G-04: master volume automation block boundaries fixed and regression-tested; estimates unchanged |
| 2026-10-16 | trivial | G-04: failed aux/folder/master inserts excluded from latency compensation after containment; estimates unchanged |
| 2026-10-16 | trivial | G-04: Split into Mono channel preservation fixed and regression-tested; estimates unchanged |
| 2026-10-16 | minor | G-16: capture current hosted-plugin state before saving a track preset (#661); broader preset work remains (#639) |
| 2026-10-12 | minor | G-01 shrunk: audio device, rate and buffer choice; opt-in ASIO |
| 2026-10-12 | minor | G-02 shrunk: MIDI input devices, live play-through and MIDI recording landed; output, clock and loop/merge recording remain |
| 2026-10-10 | minor | Marked the alpha blockers (G-01, G-02, G-03; parts of G-05 and G-06) from the core-workflow gate |
| 2026-10-10 | major | Created from the full re-measure against Pro Tools Ultimate 2026.4.1: 22 ranked gaps with evidence and estimates |
