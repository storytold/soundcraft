# Where SoundCraft falls short of Pro Tools

> **Last reviewed:** 2026-11-14 · **Last updated:** 2026-12-31 · **Change:** minor (Mix MIDI Learn for track and send controls; previously trivial: G-05: embedded CLAP editors on macOS; previously minor: G-02 shrunk: MIDI Thru plays a keyboard through to external MIDI outputs; previously minor: G-01: on one Core Audio or ASIO device the input opens before the output, so monitoring waits one device buffer less; previously minor: G-01: per-input offsets for inputs whose delay differs from the one the driver reports, #1782; previously minor: G-01: a take from a second device keeps time with the output, steady over one ten-minute take on Windows; previously minor: G-01: headless MCP records audio too; previously minor: G-01: `soundcraft-cli` records audio without the window; previously trivial: G-05: third-party plugins checked in the signed macOS 0.21.0 build, #153; previously minor: G-03: export selected audio tracks as AAF with linked or embedded audio; previously minor: G-03: AAF songs whose WAVs have several sample rates come in; previously minor: G-01: a directly chosen ALSA `hw:` interface opens every output; previously minor: G-01, opt-in `asio` build: takes on one ASIO device are placed by the shared callback cycle and driver latency; previously minor: G-01: the output opens at the chosen rate on interfaces that offer only their full width; previously minor: G-02: the MIDI Keyboard window plays and records through the live MIDI path, from the mouse (primary button), the computer keyboard and `midi.keyboard_send`; previously trivial: G-02: Setup › MIDI › MIDI Studio opens Audio MIDI Setup on macOS; previously trivial: mix blocks follow the device callback, up to 512 samples; previously minor: G-02 shrunk: MIDI and instrument tracks play to external MIDI ports; previously trivial: G-04: built-in and CLAP plugin parameters follow their lanes in steps of at most 64 samples; previously minor: G-01: with delay compensation on, takes line up with what was heard whatever latent plug-ins the session has; previously minor: G-01: monitored inputs are kept out of delay compensation, as in Pro Tools; previously minor: G-01: Setup › I/O routes named output paths to hardware channels, sends go to output paths as well as busses, and I/O Setup's Default restores the default output paths; previously trivial: G-14: the tests run on Windows and macOS in CI; previously minor: G-06: long imports play from disk at once; previously trivial: G-03: embedded AAF import now keeps gain lines, linear fades and markers; previously trivial: G-01: the open input says when it does not run at the chosen buffer; previously trivial: G-01: Window › System Usage also shows the dropouts the audio device reported (xruns); previously trivial: G-19: what of the shared craft-libs UI layer is done, and the hours left per phase; previously trivial: G-01: record-enable no longer forces input monitoring; Options > Monitor Input on Record-Enabled Tracks turns it back on, #42; previously minor: G-07: phase-1 mix-engine verification harness; previously minor: G-05: AU editors (#501); previously minor: G-02: `setup.midi_input_devices` switches the devices in the app; previously minor: G-19: the shared craft-libs UI layer is listed, with its phases; previously minor: G-01: latency reporting; previously minor: G-09: the zh-Hans catalog now covers the fixed UI strings, with a Han fallback and a web subset; previously minor: G-05: the signed macOS app and CLI carry the plugin-loading entitlements; previously minor: G-01: the Playback Engine shows the current device choice after a command changes it, and a buffer size the driver does not take is reported; previously trivial: G-04: Number of Loops accepts up to 1,000; crossfade remains open; track presets saved to and recalled from the Track Presets folder (#639); previously minor: G-06: recording to disk is done (#84, long takes #888); streaming sources remain; previously minor: G-02 shrunk: MIDI input devices work; G-03: strict external-WAV AAF import; previously minor: G-05: plugin editors on Linux/X11; previously trivial: G-09: the pt-BR catalog now covers helper-passed tooltips, the status bar, the remove-session prompt and engine error text; G-08: Frequency Shifter, 28 processors; G-04: volume automation read at every sample, #1354; G-01: `setup.playback_engine` applies the device buffer in the desktop app; G-04: Clip Looping crossfade and loop count) · **Target:** Avid Pro Tools Ultimate 2026.4.1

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
| G-01 | **Alpha blocker.** Output routing to named paths within the main mix's width on every system, and to every interface output on Core Audio, on a directly chosen ALSA interface, and on WASAPI through further output devices; no input mapping or duplex low-latency path (device, rate and buffer choice done; ASIO opt-in) | Hardware | [hardware-parity.md](hardware-parity.md) | 15–25 |
| G-02 | **Alpha blocker.** MIDI devices: virtual input tested; physical record/playback checks on current macOS and Windows builds remain; tracks play to external MIDI ports (checked on macOS with a hardware synth, and on Windows with virtual ports and a TASCAM Model 12 over USB), and MIDI Thru plays a keyboard through to them (checked on macOS). No clock or loop/merge recording | Hardware / MIDI | [hardware-parity.md](hardware-parity.md) | 6–12 |
| G-03 | **Alpha blocker.** AAF import supports linked PCM WAV and AIFF files, mono OP-Atom MXF and embedded packed PCM on one track. AAF export awaits testing in another DAW. OMF import supports embedded PCM. OMF export and `.ptx` remain open. | File formats | [file-format-parity.md](file-format-parity.md) | 50–90 |
| G-04 | Open correctness bugs in features counted as done (~25 issues) | Stability | this file | 25–40 |
| G-05 | Plugin hosting on macOS: no AUv3 view controllers; Intel Macs and plugin windows not checked | Ecosystem | [plugin-parity.md](plugin-parity.md) | not yet re-estimated |
| G-06 | Short sources, and long ones that can't play as they are when linked, copied into a Media Folder, part of a movie, or imported by command into a session never saved, decoded whole into RAM (recording to disk is done: #84, #888; long files play from disk) | Performance | [hardware-parity.md](hardware-parity.md) | 15–25 |
| G-07 | Pro Tools comparison and wider fidelity cases (phase-1 harness in) | Features | this file | 15–25 |
| G-08 | Built-in plugin catalogue thin and unverified | Features | [plugin-parity.md](plugin-parity.md) | 80–120 |
| G-09 | English-first UI with pt-BR and zh-Hans catalogs (neither native-reviewed); newer UI strings (the MIDI Learn texts) show in English until translated, CJK fallback ships, no other Pro Tools languages and no RTL/complex-script shaping | Localization | [localization-parity.md](localization-parity.md) | 55–90 |
| G-10 | No control surfaces (HUI/MCU, EUCON) | Hardware | [hardware-parity.md](hardware-parity.md) | 40–70 |
| G-11 | No external sync (MTC, LTC, MIDI clock, video reference) | Hardware | [hardware-parity.md](hardware-parity.md) | 15–25 |
| G-12 | Immersive delivery: no Dolby Atmos/ADM BWF, MPEG-H, binaural | Features | [file-format-parity.md](file-format-parity.md) | 50–80 |
| G-13 | Sidechain inputs, ARA, out-of-process plugin sandboxing | Ecosystem | [plugin-parity.md](plugin-parity.md) | 30–50 |
| G-14 | Windows/Linux/Web exercised only lightly at runtime; tests on Windows and macOS run only for some PRs | Platforms / Stability | this file | 20–40 |
| G-15 | Elastic Audio depth: one algorithm, no Elastic Pitch | Features | [target-app-parity.md](target-app-parity.md) | 30–45 |
| G-16 | Template browser, track preset recall from a slot, workspace browser, batch rename | Features | [target-app-parity.md](target-app-parity.md) | 22–36 |
| G-17 | Video: HEVC/DNx decode, video export, external timecode | Features / Formats | [file-format-parity.md](file-format-parity.md) | 30–50 |
| G-18 | Speech-to-text transcription | AI | this file | 30–50 |
| G-19 | UI feel: shared craft-libs UI layer, generic plugin windows, shortcut collisions, pro-grade meters and scaling | UI/UX | [ui-parity.md](ui-parity.md) | 60–100 |
| G-20 | MIDI/instrument depth: more mapping targets, notation editing | Features | [target-app-parity.md](target-app-parity.md) | 40–60 |
| G-21 | Compressed export (MP3, AAC/M4A, Ogg/Opus) | File formats | [file-format-parity.md](file-format-parity.md) | 10–20 |
| G-22 | Avid cloud services (collaboration, Sketch, Splice, sign-in) | Ecosystem | — | not estimated (owner decision) |

## Details

### G-01. Audio interface support

- **Done (2026-10-12):** Setup › Playback Engine chooses the audio system, output and input
  device, sample rate and device buffer size (kept with the preferences, per machine; `ui.audio_device`
  for agents); f32 and 16/24/32-bit integer devices; ASIO behind the opt-in `asio` build feature
  (verified on Windows with an SSL 2+ at 128 samples).
- **Done (2026-10-25):** `setup.playback_engine` and `setup.hardware` apply `device` (the output
  name) and `buffer_size` in the desktop app on the same path as the Playback Engine window
  (`ui.audio_device`) and return the open device. `buffer_size` is any integer 16..=8192 and is
  not rounded onto the window's power-of-two list. Headless (CLI, no app) still stores the request
  and returns `applied: false`, with `buffer_size` null when unset; playback does not read those
  session values.
- **Done (2026-11-25):** Setup › I/O maps named output paths to physical channels, and track
  output selectors assign them; I/O Setup edits reroute the open stream. Core Audio opens all of
  an interface's outputs, so paths reach outputs past the main mix; an interface that offers only
  its full width opens all of them at the chosen rate. On an RME Fireface UFX with a
  cable from outputs 3–4 to inputs 5–6, a track on a stereo path at channel 3 is heard on outputs
  3–4; moving the path to channel 7 while it plays silences them, and moving it back restores
  them. Paths on ADAT outputs 17–18 and 21–22 (past the 16-channel main) play at the track's level.
  The assignment survives save and reopen. With a 2-channel output device, I/O Setup marks the
  path Unavailable and playback goes on. A directly chosen ALSA `hw:` interface (other than the
  loopback card) also opens every output, though not yet verified on hardware. Other hosts and
  ALSA devices behind a sound server (or the loopback card) open only the main mix's width, so a
  path there must fit within it.
  A bounce of the main mix (File › Bounce Mix, `soundcraft-cli run --bounce`) renders what reaches
  the main path and nothing else: tracks and sends assigned to other paths are left out, even a
  path that shares the main path's channels, so such a bounce can differ from what playback
  plays. **Missing:** choosing a named output path or a hardware output as the bounce source.
- **Done (2026-12-25):** on WASAPI, further output devices can be added below the output device in
  the Playback Engine (`extra_outputs` of `ui.audio_device`), for an interface that Windows shows as
  one device per pair of outputs: each device plays the outputs it was given, follows the main
  device's clock without gaps, and fails alone. The main mix stays on the main output device. These
  outputs play some milliseconds after the main ones (one or two device buffers and a reserve). Tried on simulated devices; not yet on an interface.
- **Done (2026-11-25):** Track input selectors use the selected device's usable recording width.
  Track output selectors list the output paths in I/O Setup and no others; an
  interface pair's default name (`Out 9-10`) with no path is an unknown name in `track.output`.
  Track input and output lists scroll in the existing Edit and Mix selectors.
- **Done (2026-11-27):** Sends go to output paths as well as busses: the send
  selector lists the output paths in I/O Setup as the track output selector does, then the
  busses, and `mix.send` takes `output` (a path's name; no path is made). A send to a path plays on that path's
  hardware channels in the path's width (a mono path's send has no panner). It waits for delay
  compensation as a track output to that path does. I/O Setup's Default
  deletes unused output paths, restores default names and the main path on channels 1-2, and makes
  a path for every pair of the device's outputs.
- **Done (2026-11-25):** a track that monitors its input is kept out of delay compensation
  automatically, as Pro Tools suspends it on record-enabled and TrackInput tracks (Reference Guide
  p.1504), so a latent plugin on another track no longer delays what the performer hears (#1754).
  On macOS with an RME UFX at 256 frames and a 71-sample plugin elsewhere: 950 → 879 samples.
  On a path that shares the main mix's channels (directly, or through other paths the track
  plays on), the input waits as long as its copy on the main mix does: at once when it goes there
  directly, else through a subgroup's alignment, by the earliest way; then the master inserts. So it
  is heard once there. Known limits: the return of an aux the monitored input feeds is not waited for, so it
  comes later than the dry input by the slowest aux return's latency in the session. For a reverb
  that is extra pre-delay; for a track sent both to the main mix and to a subgroup that returns it
  there, it is a comb: while monitoring, route the track only through the subgroup. Delay
  compensation counts one aux level, so through two auxes in a row playback is late as well, and
  a cue on the main mix's channels lines up only one aux level deep.
  Switching monitoring or arming, or changing a heard track's way to the main mix, during playback
  never plays anything twice on such a path: its delay lines are written ahead, so a change only
  moves where new frames go. A longer wait leaves that much silence; a shorter one drops that much
  of what was waiting (input heard just before the change, or the clip at a punch-in, as before).
  Where a track may hear its input (its monitor switch on, or record-armed with Monitor Input on
  Record-Enabled Tracks) and a named output path other than the main mix's own shares the main
  mix's channels, the whole session lines up with these strip delay lines; otherwise the
  independent-path plan does. Arming or monitoring such a track during playback therefore switches
  the whole session between the two.
  Options › Low Latency Monitoring (p.785, hardware-mixer monitoring) mutes SoundCraft's own copy of a
  monitored input when one interface both records and plays, its effect sends included. SoundCraft can't
  switch on an interface's own monitor mix, and with two devices the option does nothing.
- **Done (2026-10-25):** Window › System Usage shows the audio callback's load (render time over
  buffer duration, average and peak) and counts late callbacks (dropouts) and the
  dropouts the device reported (xruns), or says that the audio system does not report them (WASAPI
  playback); `ui.audio_load` for agents.
- **Done (2026-11-25):** the output opens at the chosen rate also on a device that offers it only
  with more channels than the mix, instead of the rate the device happens to run at. On macOS an
  RME Fireface UFX lists one 30-channel configuration: asked for 48 kHz while running at 44.1 kHz,
  it opened the output at 44.1 kHz, the input then switched it to 48 kHz and the output stream
  ended (silent takes, or recording stopped). It now opens at 48 kHz and records. On macOS a
  device that runs at another rate (UFX, BlackHole, the built-in speakers) is switched by a
  throwaway stream first, so the stream that plays is not ended by the device's late report of the
  switch; other systems send no such report and open without that step. When a stream at the
  chosen rate will not build or start, the device's default configuration is tried before the
  silent clock, and the mix plays resampled.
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
  another (a host may round it) is said too. The open input has the same note, under Input and as
  `input_buffer_note`.
- **Done (2026-12-08):** latency reporting: the Playback Engine, `ui.audio_device` and
  `setup.playback_engine` show the input and output latency cpal reports per stream. ASIO reports
  the driver's figures; WASAPI shared under-reports (an RME UFX reported 49 ms for a measured 79 ms
  round trip), and its output figure counts the stream latency twice, so the output reads "not
  reported" on WASAPI (as for recorded MIDI, see [midi-input.md](midi-input.md)); Core Audio reports the buffer plus the device latency and safety offset each way (an RME
  UFX through a cable: 622 samples measured, 623 reported at 256 frames); ALSA through PipeWire
  reports figures (48 kHz, 256 frames: 767 samples out, 257 in), not yet compared with a measured
  round trip. WASAPI's input report varies from one callback to the next (a TASCAM Model 12 input in
  shared mode, 480-frame period: runs at 482–498 samples, runs at 0–116, now and then 48 or 96
  more), so the figure shown is the typical full-period report of the last half to one second:
  the median of the reports at least half a period long (the median of all when there are none). A zero report (a Windows virtual input) reads "not reported", no
  input stream yet reads "not open", and a stream that failed stops showing its figures.
- **Done (2026-11-24):** record-offset compensation: a take is placed from when its first sample
  was captured and when the record start was heard, as the devices report them, plus a per-machine
  record offset (Setup › Playback Engine, `record_offset`) for drivers that misreport. With delay
  compensation on, "heard" includes the compensation the mix delays the main output by, so a take
  lines up with what was heard whatever latent plug-ins the session has. On ASIO
  and Core Audio both moments come from the stream clock, so a heavy mix delaying the input
  callback does not move the take, as long as the clock and the callbacks agree within half the
  reported round trip (the most such a delay can be); past that the callbacks place the take and a
  warning is logged (ALSA times each stream from its own start, so the callbacks place takes
  there). When a stamp or a latency is missing, the take is placed by the record
  offset and the delay compensation alone; this is logged, not shown in the status line. On an RME UFX through its internal
  loopback, ASIO takes moved from 557 samples late to the digital loopback's own 50-sample lead,
  also with a 3 ms render load (2026-11-24); on ASIO4ALL (2026-11-29) placement failed because the
  input did not open once the output held the driver; with the input-first open (2026-12-29,
  before the merge with `main` of 2026-12-31) takes landed 0 samples off there, and after that merge
  the input opened first and recorded at 10 of 10 launches. WASAPI reports no output latency (above), so there takes are placed
  by the record offset less the delay compensation: with compensation on a take lands where the
  session without latent plug-ins puts it. On Core Audio (macOS 26.1, the same UFX, a cable through the converters) takes land 1
  sample early at 64, 256 and 1024 frames.
  cpal 0.18's Core Audio capture and playback times count the buffer and safety offset twice, so
  there the stream clock is the callback's host time moved by the device latency alone.
- **Done (2026-12-31):** where the audio system calls a device's callbacks in the order its streams
  opened (ASIO, Core Audio) and the input and output are one device (by the audio system's device
  id, so a Bluetooth headset's two devices of one name are two), the input opens before the output,
  at launch, on Apply, on Reconnect and on the automatic reopen after a device reset, at the rate
  the output opens at. The output callback then mixes the input of the same device cycle. On an RME
  UFX under Core Audio the monitor round trip fell by one buffer against `main`: 1154 against 1410
  samples at 256 frames and 386 against 450 at 64 (the reported input plus output is 623 and 239;
  the rest is the monitor ring's reserve), at launch and after Apply; takes land where they did on
  `main`. The callback order is the driver's (measured, not guaranteed). WASAPI and two devices are
  unchanged: their input opens on the first record or monitor. An input opened this way that goes
  away or asks to be reopened while unused is closed without a word, without reopening the devices,
  and opens again on the next record or monitor, after the output; on ASIO a later input opens on
  the driver that plays. An input opened first is dropped when the output falls back to another
  rate. On Core Audio a device at another rate is switched to the output's rate on a throwaway
  stream, and the device's late report of it is waited for, before the input opens; the output then
  finds the device at that rate and waits no second time. An input left at Default under ASIO is
  the output's driver, as for a later input, not the host's default input. The tuner listens to
  that input and leaves it open when it closes (UFX: the same 1154 after the tuner opened and
  closed); the check of an input opened first against the system default input, due at the first
  record or monitor, is not used up by the tuner, and New, Open and Close Session, which keep that
  input, make the check due again. An input opened first that nothing uses (no record, monitor or
  tuner) does not put "delivers only silence" on the status line. In the opt-in `asio` build that
  input shares the output's callback clock, and stamps the first block of a take with the cycle the
  output is about to start (it runs first in each cycle), so a take on one ASIO device is placed by
  the shared cycle as with a later input; not yet measured with the input opened first. The
  automatic reopen after a device reset asks for the rate the
  device runs at now, for the input too. On the UFX, with another copy of the app changing the rate
  to 44.1 kHz and back, each automatic reopen opened the input first at the new rate, and the round
  trip was 1154 again afterwards.
- **Done (2026-11-25):** in the opt-in `asio` build, a take started from stop with input and output
  on one ASIO device, at the session rate and normal speed, is placed by the callback cycle the two
  share and the driver-reported latency, in place of the stream clock's moments: −42 samples on
  10 of 10 TASCAM Model 12 loopback takes at 48 kHz (42–47 early over 76 takes at 44.1/48 kHz and
  256–1024 frames on the earlier #1637 draft). The record offset and the delay compensation still
  apply; a punch waits for the input that covers its range as for any take.
- **Done (2026-12-31):** when the input is not known to be the output's device, a take is written at the
  output's pace (`crates/playback/src/drift.rs`), so a long one does not slide away from the song as
  the two devices' clocks run apart. Steady within about 2 ms over one ten-minute take on Windows,
  otherwise only simulated. Not followed yet: takes recorded without the window (`soundcraft-cli` and
  its headless MCP). An output latency that changes during a take without a report, as on WASAPI, looks
  like a gap and moves the take by as much.
- **Done (2026-12-19):** input offsets: a driver reports one input latency for all of its inputs,
  the one through the AD converters, so a take from a digital input (ADAT, AES, S/PDIF, MADI)
  landed early by the converter time (#1782). Setup › I/O (`input_offsets` on `ui.audio_device`,
  `setup.hardware` and `setup.playback_engine`) sets an offset in samples for a range of hardware
  inputs, kept per machine; a take from an input in a range is placed that much later (earlier
  when negative), on top of the device timing and the record offset. A take follows the offset of
  its first input channel. On an RME UFX (Core Audio, 48 kHz, 256 and 1024 frames) an ADAT
  take recorded in one pass with an analog one sat 42 samples ahead of it on every pulse; with
  inputs 15–22 at +42 both land on the same sample.
- **Done (2026-11-30, #1942):** WASAPI mode in Setup › Playback Engine, Shared (the default, as
  before) or Exclusive, for the whole device (input and output); also
  `ui.audio_device {wasapi_mode}`. Exclusive opens the input and the output endpoints with
  `IAudioClient` in exclusive mode, the input with the most channels the driver takes (32, 24, 20, 18, 16, 14, 12, 10,
  8, 6, 4 or 2, or the device format's when it has more; Windows' default format does not limit it)
  and the output with the fewest that hold the main output (stereo: 2), as the shared output, the
  session's rate where the device takes it, event-driven at the Playback Engine's buffer size as
  the period (raised to the device's minimum period, or to the next period the driver takes; the
  buffer it runs at is reported, and the input asks for the output's), so the buffer size sets
  the latency in this mode too (`soundcraft-wasapi-host`); an output whose driver signals
  only at its own larger buffer (it then does not play) is reopened at a period that covers it,
  and the status says so (#1963); Apply and Reconnect open an exclusive output on a thread of its
  own, so the window keeps running while it opens (the status says so; Record waits for it, and
  `ui.audio_device` returns `opening: true` until it is there); a refused open says why and never
  falls back to shared mode, and a chosen device that is missing is not replaced by the default
  (the status names it). A WASAPI pass that delivers no frames, or in Shared mode exact digital
  silence while the endpoint's device format and Windows' mix format differ, is reported as such
  instead of plain success; a track whose input lies beyond the open input's channels is refused
  instead of recording another channel. The control method `audio.health` reports the input.
  Hardware runs: see the PR.
- **Missing:** full hardware input mapping in I/O Setup, outputs past the main mix's width on ASIO,
  ALSA devices behind a sound server and the web, one duplex stream on one clock (input and output are still separate cpal streams),
  ASIO in official builds (owner decision: Steinberg's SDK is proprietary or GPLv3), JACK, and
  verification on Linux. Mix blocks follow the device callback, up to 512 samples.
- **Evidence:** code above; issue #42
  (feedback with virtual routing; record-enable no longer forces input monitoring unless Options > Monitor Input on
  Record-Enabled Tracks is on).
- **Impact:** blocks tracking with any multichannel interface; latency makes overdubs hard.
- **Estimate:** ≈ 25–40 h (device enumeration and selection, buffer size, duplex stream with one
  clock, ASIO feature build, per-channel input mapping into I/O Setup, latency reporting and
  record-offset compensation). Needs hands-on hardware testing.

### G-02. MIDI devices

- **Done (2026-10-12):** MIDI input devices (`crates/playback/src/midi.rs`, `midir`): keyboards
  play record-enabled and input-monitored MIDI and instrument tracks live and are recorded into
  MIDI clips, with a device and channel choice per track. Controllers, pitch bend, aftertouch
  and program changes reach the instrument live. Notes are kept per device and channel, and a
  full input queue releases the notes of its device and marks the take incomplete. The device
  switches (Setup › Playback Engine, also opened by Setup › MIDI › MIDI Input Devices) are app
  preferences. User guide: [midi-input.md](midi-input.md). On Linux, live play was checked with
  a hardware keyboard (Akai MPK mini 3) and recording with a virtual one. macOS virtual
  recording and saved-clip playback passed on main; earlier Windows virtual recording was
  measured. See [MIDI input verification](midi-input.md#midi-input-verification). Current hardware checks and
  Windows record-and-playback verification are still needed.
- **Done (2026-11-25):** in the app, `setup.midi_input_devices` switches the devices themselves, as
  the Playback Engine's switches do, and replies with each device's state (#1753).
- **Done (2026-12-25):** without the window, `soundcraft-cli` and headless MCP list and switch the
  devices with the same command, and play and record MIDI for a given time (`transport.play` and
  `transport.record` with `seconds`, `crates/playback/src/headless.rs`).
- **Done (2026-12-31):** `soundcraft-cli` records the default audio input the same way (#4357,
  `crates/playback/src/headless/audio.rs`). So does headless MCP, inside the agent's folders.
- **Done (2026-11-25):** the MIDI Keyboard window plays what is clicked through the live MIDI path,
  as an input listed as "MIDI Keyboard" (id `soundcraft:midi-keyboard`, which no device takes):
  record-enabled and monitored instruments play it and a MIDI pass records it, also with no MIDI
  device connected (#1752). Its keys play from the computer keyboard too (focus a key, hold Space
  or Enter), and `midi.keyboard_send` plays it without the GUI.
- **Done (2026-11-26):** MIDI output to external gear: MIDI and instrument tracks play their clips
  to one port and channel each (`track.midi_output`, session flags `midi.out.<track id>`), through
  the clip walk the instrument path uses, on the shared MIDI output worker
  (`crates/playback/src/sync_output.rs`, `track_midi.rs`). MIDI Track Offsets and delay
  compensation apply; start and locate chase controllers and programs; Stop sends Note-Offs,
  pedal up and All Notes Off; mute, solo and mute automation, also of a VCA Master, silence the output;
  All MIDI Notes Off reaches the ports; routing changes while playing lift a pedal left behind
  and chase the arriving track; a missing port reads "unavailable" on the selector and in the
  status line, with its tracks named, and an unplugged port is noticed and reopened. User guide:
  [midi-output.md](midi-output.md). Played on macOS to a Kurzweil PC1X through a Roland UM-ONE and
  to the IAC bus, on Windows to a virtual port, a TASCAM Model 12 over USB and the system's
  software synth, and on Linux to an ALSA sequencer client (`aseqdump`); no hardware synth on
  Linux yet.
- **Done (2026-11-26):** MIDI Thru to external gear: record-enabled and input-monitored MIDI and
  instrument tracks send what their MIDI input takes to their MIDI output port, on the output
  channel, as soon as it arrives (the input threads wake the output worker; no offsets, no delay
  compensation). Options › MIDI Thru (on by default) switches live input on and
  off for instruments and external outputs alike. Thru notes and pedals end on disarm, routing,
  input or mute changes, MIDI Thru off, a lost input port, Stop and All MIDI Notes Off; one
  message reaches a port and channel once; an echo from a MIDI loop (the same bytes back on an
  input of the device they were sent to) is dropped before it is played or recorded, and the
  clips' own echo is neither thru'd nor recorded on the track that played it (a release in it
  still lets go of a key or pedal the same input holds); a reopened port
  is quieted on every channel played on since it was opened (`crates/playback/src/thru.rs`). User guide:
  [midi-output.md](midi-output.md) section 5. Measured on macOS from the IAC bus to a virtual
  CoreMIDI port, and tried on Windows 11 between two virtual ports (the fixes that test called
  for are not yet re-run there); **not yet with hardware or on Linux**.
- **Missing:** system exclusive and Real-Time Properties through MIDI Thru, MIDI Input
  Monitoring Follows Selected Track, MIDI activity on a MIDI track's meter, note chasing, a default program and bank per track,
  several destinations per track, a separate MIDI mute and solo on instrument tracks, the Global MIDI
  Playback Offset, MIDI clock/MTC out, loop and merge recording (a MIDI take replaces what it covers; a loop pass piles every
  pass into one clip), audition from the MIDI editor (`midi_editor.rs:288`), MIDI
  input on FreeBSD and the web. `setup.midi_input_devices` switches the devices in the app (and
  without the window for that run). Setup › MIDI › MIDI Studio opens Audio MIDI Setup
  on macOS, whose device names SoundCraft lists, as in Pro Tools (Reference Guide p.196); Windows
  and Linux have no MIDI Studio Setup window (custom names for MIDI ports and instruments, p.201–203)
  and the item says so; `setup.midi_studio`'s `devices` list is still only names in the session.
- **Impact:** you can play and record a keyboard, play hardware synths from tracks and play them
  live through SoundCraft, but not sync other gear.
- **Estimate:** ≈ 6–12 h (note chasing and default programs, clock out, merge/loop takes,
  controller path).

### G-03. Session interchange with Pro Tools

- **Done (2026-11-14):** strict AAF import for CompositionMob SourceClip/Filler edits with external
  mono/stereo PCM WAV media. It creates editable clips with source handles, relink and absolute or
  relative timecode mapping. The reader bounds cached property data to 128 MiB and rejects duplicate
  local references before expanding objects.
- Linked mono or stereo PCM AIFF files retain clip positions, source offsets and handles (#2470).
  SoundCraft checks the file header even when the extension is missing or misleading.
- **Done (2026-12-08):** AAF export (`file.export_aaf`) of audio tracks, clips, clip gain, fades,
  crossfades and markers, with mono audio as WAV files beside the AAF or embedded in it. It names
  what did not carry over, by track, clip, group and marker (up to 50 names for each reason). Left
  out without a note: track colours, heights, timebase, Elastic Audio setting, inputs, solo safe and
  automation mode, and marker numbers and rulers. Disk-backed audio is read in spans. Encoding needs one complete
  mono channel at a time. Both modes preserve whole unstretched sources, including handles.
  Even a short edit can reach the 134,217,728-frame limit (about 46.6 minutes at 48 kHz,
  23.3 at 96 kHz or 11.7 at 192 kHz). Time-stretched clips are rendered from only the part they
  play, so the limit applies to that part. Splitting a clip does not shorten its source: both
  pieces still use the whole recording. Use shorter recordings, or consolidate the clip first;
  that renders the selected audio to a new file, so it loses its handles and its link to the
  original recording.
  Embedded PCM is limited to 512 MiB on desktop and 64 MiB in the browser to allow for writer
  copies. This is not a limit on total memory. Choose an existing destination folder in either mode.
  On Windows, export writes only new AAF files: replacing one is refused until another export can
  be kept out while the file is swapped.
  File access: on macOS, Linux and FreeBSD the AAF and its linked WAV files get the same
  permissions. A new export is private to its owner, and replacing an AAF keeps that AAF's mode and
  group for the new WAV files too. An audio folder that already exists keeps its own permissions; a
  note says so when it lets fewer people in than the AAF. On Windows, export sets no permissions: the
  AAF and a new audio folder inherit those of the destination folder, and the WAV files inherit
  the audio folder's. With ordinary inherited permissions they agree; an audio folder that already
  exists with permissions of its own passes those to the new WAV files, without a note.
  Checked by reading the files back with craft-aaf. Third-party DAW verification remains open.
- A track can combine embedded packed PCM with linked WAV, AIFF and mono OP-Atom MXF recordings (#2599).
  You can preview the AAF from disk and import selected tracks. The session
  copies each referenced source with all available handles, and brings in static clip gain, gain lines,
  transitions as fades (linear when the file names that curve, otherwise equal-power) and markers.
- OMF 2.0 files with embedded PCM (up to 1 GiB, 16 MiB of audio per source) go through the same import (#1503).
- Edits of mono OP-Atom MXF recordings are linked by file package (#1946). The recording is found in
  the chosen media folder or the Media Folders. One that isn't there keeps its edits and comes online later.
- SoundCraft converts linked WAV and AIFF files and embedded audio to the song's sample rate.
  The notes list conversions and name any files skipped along with their edits. SoundCraft skips
  linked WAV and AIFF files at unsupported rates or too long to convert in memory (about 93 minutes
  in a 48 kHz song). It also skips MXF recordings at a different rate.
- A linked WAV may be an RF64 or BW64 file, and larger than 4 GiB. A long one at the song's rate plays from disk.
- **Missing:** for AAFs with only external media, clip gain, fades, transitions, markers and split channels
  (one channel of a stereo file); for embedded media, compressed essence, nested compositions with
  more than one edit or with gaps, and marker colors; transition curves other than linear and
  equal-power, plugin and pan automation, mixer settings and automation in AAF export; OMF import of external media files and OMF export; opening or saving `.ptx`/`.ptf`; Media
  Composer–compatible sessions (#40). Our session format is `.scraft` JSON.
- **Impact:** a main-format requirement for beta. AAF support depends on media and edit types. Still open: OMF export, and checking AAF export in third-party DAWs.
- **Estimate:** AAF/OMF import + export ≈ 50–90 h (FilmCraft already writes AAF/OMF; we can learn
  from it but not share code). `.ptx` is proprietary and undocumented: owner decision on whether
  black-box format study is in the clean-room rules; not included in the estimate.

### G-04. Correctness bugs in "done" features

**Fixed (2026-10-19, #791):** Float32 WAV and AIFF-C encoding retain finite samples above full scale. Whole-file and streaming tests cover both formats, integer clipping, and the existing NaN/infinity behavior. A bounce regression checks preserved headroom and file/report agreement with normalization off, then checks normalized output.

**Fixed (2026-10-18):** Mono device playback averages the stereo channels before output clipping,
**Fixed (2026-10-16):** Master fader volume automation uses the first and last samples of each
**Fixed (2026-10-16):** Aux, folder and master latency calculations now skip inserts already
render block, matching track faders. A breakpoint at the next block no longer ramps the preceding
block, and ramps reach their last-sample value. Regression tests cover nonzero render starts,
one-sample callbacks and several block sizes. Since #1354, track and master volume automation is read at
every sample, so its interior breakpoints no longer depend on the block. So is the automation of send levels.
Built-in and CLAP plugins follow their parameter lanes in steps of at most 64 samples of the timeline (reverb
size, some EQ gains and the de-esser also smooth themselves call by call, so they still differ a little with
the block). A built-in parameter that moves the plugin's delay, such as the compressor's lookahead, is still
read once per block, and so are the parameters of VST3 plugins and Audio Units.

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

- **Done:** signed builds load third-party plugins. The
  `com.apple.security.cs.disable-library-validation` and
  `com.apple.security.cs.allow-unsigned-executable-memory` entitlements are in the app and the CLI
  since 0.21.0 (#153, #149).
- **Checked (2026-12-27, macOS 27.2.1, Apple silicon):** the released 0.21.0 app and CLI are signed
  with the hardened runtime and carry both entitlements; the app is notarized. A third-party
  instrument and two third-party effects, from three developers, loaded and rendered as VST3 and as
  AU (all in the CLI; in the app too, except the second effect's AU). The instrument played MIDI
  notes, and each effect changed the audio. A copy of the CLI re-signed without the
  entitlements refused the instrument and one of the effects in both formats.
- **Checked, CLAP (same computer, signed 0.21.0 CLI only):** a free third-party instrument and
  effect, signed by their developer, loaded and rendered; the re-signed copy refused both. The
  instrument plays when `track.new` names it, but is silent when `mix.instrument` chooses it: that
  is #2681, not signing, and it plays on `main`.
- **Second tester (2026-12-28, macOS 27.2.1, Apple silicon, #4206):** an older version of the free
  instrument plays as CLAP, VST3 and AU in the released 0.21.0 app and CLI, and its effect loads in
  the app. The nightly of 2026-12-28 has the same signature and entitlements, and loads both in all
  three formats; nothing was played in it.
- **Not checked:** macOS on Intel, and plugin windows.
- **Missing:** AUv3 view controllers, which wait for AUv3 loading. VST3 and embedded CLAP editors are
  hosted on macOS, Windows and Linux/X11, and AU Cocoa views since #501.
- **Estimate:** not yet re-estimated (AU Cocoa views and embedded CLAP on macOS are done).

### G-06. Memory-bound media

- **Done:** recording to disk: takes are written to disk as they record (#84), and a take that
  reaches the readable file size goes on in a new file and is placed whole, crash recovery included
  (#888).
- **Done:** long PCM WAV and AIFF files at the session's rate play from disk, when a session opens
  and as soon as they are imported. An import into a saved session is copied into it at once; one
  into a session never saved (or whose folder can't be written) plays the original until a save
  copies it. If the original can't be read by then, the session is saved with a link to it.
  Long compressed files, and files at another sample rate, are converted to a WAV file on disk as
  they are imported, and play from it.
- **Missing:** a session never saved has a folder to convert into only when the import is made in
  the app; by command (command line, automation) those are held in memory. The converted file of a
  session never saved stays in the autosave folder after the session is saved or discarded, and in a
  saved session it stays in `Audio Files` after an undo or closing without saving. A movie's
  soundtrack is still decoded whole. A copy
  into a Media Folder is still decoded whole, and so is a link to a compressed file or one at
  another rate, each time it is opened.
- **Impact:** a session of many long compressed or converted links can exhaust memory.
- **Estimate:** ≈ 15–25 h.

### G-07. Fidelity harness against Pro Tools

- **Phase 1 (2026-12-12, #2444):** `crates/mix/tests/it/fidelity.rs` checks the mix engine against an
  independent f64 oracle: 1/10/50/100-track sums, the four pan laws, the fader law and block-size
  invariance, with a known-bad case. It needs no Pro Tools or hardware.
- **Missing:** the Pro Tools reference bounces and comparison, fades/PDC/automation timing,
  plugin frequency/dynamics responses, elastic-audio quality, surround and hardware loopback.
  Pro Tools is installed; it can be driven black-box with synthetic sessions (outputs kept under
  `plan/`, never committed).
- **Estimate:** ≈ 15–25 h remaining for the Pro Tools reference and the wider cases; the phase-1
  harness turns the engine's internal math into measurements.

### G-08. Built-in plugins

See [`plugin-parity.md`](plugin-parity.md): 28 processors + 3 instruments against Pro Tools'
roughly 80 bundled processors and instruments; no fidelity checks; generic parameter UIs; EQ
parametric request #139. ≈ 80–120 h.

### G-09. Localization

See [`localization-parity.md`](localization-parity.md): pt-BR and zh-Hans catalogs cover the menu
labels (test-checked) and the fixed UI strings passed to `text` / `localized_format!` or localized inside a button,
toggle or close button (newer ones, such as the MIDI Learn texts, show in English until translated), including the Edit-window status bar, the remove-session
question and the send help text; pt-BR also matches engine errors against catalog templates through
`error_text`, while zh-Hans keeps diagnostics English. Chinese has a Han font fallback on the desktop
(a system face, never redistributed) and an OFL subset in the web build, ordered ahead of the Hangul
fallback except under a Korean interface. What remains is independent native-speaker review of both
catalogs, the other Pro Tools languages (Spanish, French, German, Japanese, Korean, Traditional
Chinese, Hindi/Arabic for the non-target languages), and egui's lack of complex-script shaping and
RTL; values built at run time (file, track and device names) and engine command parameter
documentation stay untranslated. ≈ 55–90 h plus native-speaker review.

### G-10. Control surfaces

Generic MIDI Learn covers track Volume, Pan, Mute, Solo and bus Send Level/Pan. HUI, Mackie Control and EUCON remain open on this base. EUCON requires Avid's SDK and an owner decision. Pro Tools users on S1/S3/S4/S6/Dock or HUI devices can't
switch. The original 40–70 h estimate included the mixer mapping delivered here. HUI/MCU support still needs separate hardware verification.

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

`ci.yml` runs `cargo xtask ci` on Linux for every pull request. `platform-tests.yml` runs the tests
on Windows and macOS on `main`, and on pull requests that change the plugin hosts, playback, the
app's start-up code or the build setup. On pull requests, `freebsd.yml` and `windows-arm64.yml` run only for
packaging and workflow files. Windows and Linux have startup and rendering reports (#41, #45, #107,
#142). `smoke.yml` starts a release build on Linux, Windows and macOS every night, and checks that it
draws and bounces the demo song. ≈ 20–40 h (mostly the Windows and macOS tests on every pull request).

### G-15. Elastic Audio depth

One warp algorithm; Pro Tools offers several per track (polyphonic, rhythmic, monophonic,
varispeed, high-quality offline) plus Elastic Pitch and warp-marker editing depth. ≈ 30–45 h.

### G-16. Session management

A session template browser (Save As Template and New from a saved template are in), tags and a
search across folders in the workspace browser (it sorts, searches and plays the files of one folder),
batch rename (new in 2026.4), disk-usage and relink depth remain. Track presets are saved by name to
a Track Presets folder and recalled from the Track menu or a track name's menu, capturing the current
hosted-plugin state before writing (#661); recalling only a preset's inserts or sends from a slot
remains (#639). ≈ 22–36 h.

### G-17. Video and post

No HEVC, DNxHD/HR or AV1 decode; no bounce with video; no external timecode/9-pin; no iXML
field-recorder conform. ≈ 30–50 h.

### G-18. Speech-to-text

Pro Tools transcribes dialogue to a searchable transcript (upgraded in 2026.4). We have a
settings command only. Needs an openly licensed local speech model. ≈ 30–50 h.

### G-19. UI feel

See [`ui-parity.md`](ui-parity.md). ≈ 60–100 h.

- **Shared craft-libs UI layer.** Shared already: the craft-ui runtime and shell
  (`framework.rs`: commands, focus, keys, overlays, window embedding), panel docking through
  `DockArea` (`docking.rs`), the framework dialog host, font loading, the Preferences draft, the
  command palette (#2160), the chord types and shortcut overrides from `craft-keymap`, sixteen
  of the `Tokens` colours resolved from a `craft-theme` definition and SoundCraft's theme given to
  craft-ui's runtime (#2349, #2425), the close buttons (#2404), the Undo History list (#2428), and four groups of
  dialogs on the shared parameter dialog (#2364, #2408, #2431, #2592). Still SoundCraft's own: the
  menu bar (`menus.rs`; #2860 moves it onto `craft-menu`), the shortcut table (`shortcuts.rs`),
  the other dialogs (new tracks, Strip Silence, Spot, recent sessions, recovery, files, the
  operation windows, AudioSuite; #2798 is the next group), the other `Tokens` colours
  (`theme.rs`), the toolbar, most of the generic widgets (`widgets.rs`) and the clips, memory, tracks and windows panels. The six phases
  (#2162 lists them): repin (done); shell and window (3–6 h, waits on storytold/craft-libs#350);
  menus and keymap (16–24 h left); dialogs (about half done, 12–18 h left); theme tokens (about
  half done, 6–10 h left); generic widgets, toolbar and list panels (26–44 h left); ≈ 65–100 h
  left of ≈ 70–115 h. These are our own estimates, from the size of each file and the open PRs
  that touch it. None blocks the alpha. The sequence in #2162 still puts Phases 1–5 after
  the G-01, G-02, G-03 and G-06 PRs; Phase 3–5 PRs have merged since 2026-12-14.
  - **How this relates to the ≈ 60–100 h above:** Phases 0–2 (≈ 25–35 h in all, ≈ 19–30 h left) are the first part of
    the UI feel pass and also answer its shortcut part, so they are inside G-19's estimate.
    Phases 3–5 move existing dialogs, colours and widgets without new parity, so
    they come on top of it and are not counted in the 60–100 h.

### G-20. MIDI and instrument depth

More MIDI Learn targets (plug-ins and faders outside Mix), drum machine depth, notation editing (tuplets, lyrics,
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
| 2026-12-31 | minor | G-01: on one Core Audio or ASIO device the input opens before the output (by device id), so the monitor round trip is one buffer shorter (RME UFX, Core Audio); on ASIO4ALL the input opened first and recorded at 10 of 10 launches; estimates unchanged |
| 2026-12-31 | minor | G-01: a take from a second device keeps time with the output's clock (simulated, and steady over one ten-minute take on Windows); estimates unchanged |
| 2026-12-30 | minor | G-01: a directly chosen ALSA `hw:` interface (not the loopback card) opens every output, unverified on hardware; outputs past the main mix's width remain on ASIO, ALSA devices behind a sound server and the web; estimates unchanged |
| 2026-12-30 | minor | G-01, opt-in `asio` build: a take started from stop on one ASIO device is placed by the shared callback cycle and the driver-reported latency; estimates unchanged |
| 2026-12-28 | trivial | G-05: third-party VST3, AU and CLAP plugins checked in the signed macOS 0.21.0 build (#153); embedded CLAP editors remain; the table's estimate now matches the entry's ≈ 4–9 h |
| 2026-12-25 | minor | G-01: further output devices on WASAPI, for interfaces that Windows shows as one device per pair of outputs; outputs past the main mix's width remain on ASIO, ALSA and the web; estimates unchanged |
| 2026-12-24 | minor | G-02 shrunk: MIDI and instrument tracks play to external MIDI ports (macOS and Windows checked, Linux to an ALSA sequencer client); thru, note chasing, default programs, clock and loop/merge recording remain; estimate 8–15 h |
| 2026-12-23 | minor | G-01: per-input offsets place takes from digital inputs, whose delay differs from the reported one (#1782); estimates unchanged |
| 2026-12-23 | minor | G-01: with delay compensation on, takes line up with what was heard whatever latent plug-ins the session has; estimates unchanged |
| 2026-12-23 | minor | G-06: long imports play from disk at once, compressed and other-rate files from a WAV they are converted into; links to such files remain. Estimate not remeasured |
| 2026-12-23 | minor | G-06: long WAV and AIFF imports play from disk at once; compressed and converted files remain. Estimate not remeasured |
| 2026-12-23 | trivial | G-05: embedded CLAP editors are hosted on macOS (#485) |
| 2026-12-23 | trivial | G-03 shrunk: embedded AAF import keeps clip gain lines, linear fades and markers; marker colours, other transition curves and everything for AAFs with external media remain; estimates unchanged |
| 2026-12-23 | trivial | G-01: Window › System Usage also shows the dropouts the audio device reported (xruns), or says the audio system does not report them (WASAPI playback); `ui.audio_load` returns them as `xruns`; estimates unchanged |
| 2026-12-21 | minor | G-02 shrunk: MIDI Thru plays a keyboard through to the tracks' external MIDI outputs (macOS, IAC bus); Options › MIDI Thru works; estimate 6–12 h |
| 2026-12-21 | trivial | G-19: the shared UI layer's state: palette, sixteen theme colours, close buttons, Undo History and four dialog groups are shared; menu bar (#2860), shortcuts, toolbar, the other dialogs and most widgets are still own; ≈ 65–100 h left; G-19 estimate unchanged |
| 2026-12-18 | minor | G-01: Setup › I/O routes named output paths to hardware channels (verified on Core Audio with an RME UFX); Core Audio opens every output of an interface; output selectors list the output paths in I/O Setup; input selectors follow the device's recording width; sends go to output paths as well as busses and wait for delay compensation as track outputs to them do; I/O Setup's Default restores the default output paths |
| 2026-12-15 | trivial | G-01: record-enable no longer turns on input monitoring (only I does, or Options > Monitor Input on Record-Enabled Tracks), so the #42 evidence no longer cites forced monitoring; estimates unchanged |
| 2026-12-17 | minor | G-03: OMF import of embedded PCM through the embedded AAF import (#1503); OMF external media, sources over 16 MiB (craft-libs#7189) and export remain; estimates unchanged |
| 2026-12-12 | minor | G-07: phase-1 mix-engine verification harness (summing, pan, fader, block-size; f64 oracle, known-bad case); Pro Tools comparison and wider cases remain. Estimate 20–30 → 15–25 h remaining |
| 2026-12-11 | minor | G-02: `setup.midi_input_devices` switches the devices in the app (#1753); estimates unchanged |
| 2026-12-10 | minor | G-05 shrunk: AU editors (Cocoa views) hosted (#501); estimate ≈ 4–9 h |
| 2026-12-09 | minor | G-19: add the shared craft-libs UI layer (menus, keymap, dialogs, theme tokens, generic widgets) in six phases, ≈ 70–115 h, none an alpha blocker; what is shared already is listed; Phases 0–2 (≈ 25–35 h) are inside G-19's estimate, Phases 3–5 (≈ 50–80 h) come on top. G-19 estimate unchanged |
| 2026-12-08 | minor | G-01: latency reporting (Playback Engine, `ui.audio_device`, `setup.playback_engine`); record-offset compensation remains; estimates unchanged |
| 2026-11-30 | minor | G-01: WASAPI mode (Shared, Exclusive) in the Playback Engine and `ui.audio_device`; Exclusive opens the input with the most channels the driver takes and the output as wide as the main output, at the Playback Engine's buffer size as the period; silent WASAPI passes and inputs beyond the open input are reported, not recorded as success (#1942); estimates unchanged |
| 2026-11-29 | trivial | G-02: Setup › MIDI › MIDI Studio opens Audio MIDI Setup on macOS and says it is not available elsewhere; estimates unchanged |
| 2026-11-28 | minor | G-05: library-validation and unsigned-executable-memory entitlements for the macOS app and CLI, so signed builds load third-party plugins (#153, #149); G-05 estimate ≈ 9–14 h |
| 2026-11-25 | minor | G-02: the MIDI Keyboard window plays and records like a MIDI device (#1752); estimates unchanged |
| 2026-11-25 | minor | G-01: Core Audio places takes by the host time and the device latency (cpal 0.18 counts the buffer and safety offset twice); 1 sample early on an RME UFX at 64–1024 frames; estimates unchanged |
| 2026-11-25 | minor | G-01: the output opens at the chosen rate on a device that offers it only wider than the mix (macOS, RME UFX); estimates unchanged |
| 2026-11-25 | minor | G-01: the Playback Engine shows the current device choice after a command changes it, and Apply keeps it; a buffer size the driver does not take is reported, with the driver's range (#1757); estimates unchanged |
| 2026-11-24 | minor | G-01: record-offset compensation from device timing, with a per-machine record offset; estimates unchanged |
| 2026-11-23 | trivial | G-04: Clip Looping Number of Loops accepts up to 1,000; crossfade remains open; estimates unchanged |
| 2026-11-25 | minor | G-01: monitored inputs are kept out of delay compensation automatically, as in Pro Tools (#1754); estimates unchanged |
| 2026-11-19 | minor | G-16 shrunk: track presets saved to and recalled from a Track Presets folder (#639); recall from a slot remains; estimate 25–40 → 22–36 h |
| 2026-11-19 | minor | Project-scoped MIDI Learn for track Volume, Pan, Mute, Solo and bus Send Level/Pan |
| 2026-11-14 | minor | G-03: strict external-WAV AAF import with bounded property caching; AAF/OMF export, OMF import and `.ptx` remain; estimates unchanged |
| 2026-11-13 | trivial | G-09: the pt-BR catalog now covers tooltips localized inside buttons and toggles, the Edit-window status bar, the remove-session question, the send help text and engine errors shown in the status line; estimates unchanged |
| 2026-11-09 | trivial | G-08: 28 processors + 3 instruments with the Frequency Shifter |
| 2026-11-04 | trivial | G-04: track and master volume automation read at every sample, so breakpoints act on their own sample in any block size (#1354); estimates unchanged |
| 2026-10-30 | minor | G-06: recording to disk is done (takes written as they record, #84; long takes continue in a new file, #888); only streaming sources from disk remain |
| 2026-10-30 | minor | G-05: VST3 and embedded CLAP editors on Linux/X11 (#527) |
| 2026-10-25 | trivial | G-04: Clip Looping (#1030) lacks the loop crossfade option, and Number of Loops stops at 512 while length and fill make up to 1000 loops |
| 2026-10-25 | trivial | G-01: `setup.playback_engine` and `setup.hardware` apply the device and buffer in the desktop app; headless returns `applied: false` |
| 2026-10-25 | trivial | G-01: Window › System Usage shows the audio callback load and late callbacks (dropouts); `ui.audio_load` |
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
