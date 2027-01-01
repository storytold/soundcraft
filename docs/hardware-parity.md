# Hardware parity

> **Last reviewed:** 2026-10-10 · **Last updated:** 2026-12-31 · **Change:** minor (MIDI Thru to external gear: a keyboard plays through to the tracks' MIDI outputs; previously minor: Core Audio and ASIO: on one device the input opens before the output; previously minor: a take from a second device keeps time with the output, steady over one ten-minute take on Windows; previously minor: macOS: notes are heard after a SysEx message without an end; previously minor: Low Latency Monitoring on Windows ASIO: an input on the open ASIO device counts as the interface that plays, verified on ASIO4ALL with a Model 12; previously minor: opt-in `asio` build: takes on one ASIO device placed by the shared callback cycle and driver latency; previously trivial: SysEx input on Windows is off again, and MIDI input on Windows: a port removed and added again faster than a scan is heard again, and the MIDI outputs are closed while the inputs open again, #1890; previously minor: the output opens at the chosen rate on interfaces that offer only their full width; previously minor: the MIDI Keyboard window plays and records; previously minor: Setup › MIDI › MIDI Studio opens Audio MIDI Setup on macOS; previously minor: input monitoring follows the clocks of the input and output devices; previously trivial: mix blocks follow the device callback, up to 512 samples; previously minor: MIDI input on Windows goes through `soundcraft-winmm-midi`, so a port that is removed and added again is heard once a scan has seen it gone, #1890; previously minor: MIDI output to external gear: MIDI and instrument tracks play to a port and channel; previously minor: record offset compensation: takes are placed from device timing, plus a per-machine record offset; previously minor: monitored inputs are kept out of delay compensation, as in Pro Tools; previously minor: named output paths to hardware channels, verified on Core Audio with an RME UFX; previously minor: long WAV and AIFF files play from disk, imports included; previously minor: `cargo xtask bench` measures track count and memory; disk streaming updated; previously minor: MIDI input devices can be switched off by command; previously minor: latency reporting: Playback Engine shows the reported input and output latency; previously minor: the Playback Engine shows the current device choice after a command changes it; buffer sizes verified on Core Audio; one the driver does not take is reported; previously minor: record to disk: done, #84 and #888, previously trivial: bounces of a bus fed by an aux compensate its latency, #246; previously minor: MIDI input devices, live play-through with controllers, and MIDI recording) · **Target:** Avid Pro Tools Ultimate 2026.4.1

A DAW is judged by how it drives audio interfaces, MIDI gear, control surfaces and sync. This is
SoundCraft's weakest dimension. Ours is measured from `crates/playback` (cpal) and the absence of
any MIDI-device or control-surface code; Pro Tools' from its documentation and Setup menus.

**Hardware: ~12 % ready** (estimated). **Performance: ~35 %** (estimated; nothing benchmarked
against Pro Tools). Remaining ≈ 110–180 h for hardware, 40–70 h for performance.

Legend: ✅ works · 🟡 partial · ❌ missing.

## Audio interfaces

| Feature | Pro Tools (macOS / Windows) | SoundCraft macOS | Windows | Linux | FreeBSD | Web |
|---|---|---|---|---|---|---|
| Driver API | Core Audio / ASIO | 🟡 Core Audio via cpal | 🟡 WASAPI shared via cpal; ASIO with the opt-in `asio` build feature (verified with an SSL 2+) | 🟡 ALSA/Pulse via cpal; no JACK | 🟡 cpal (ALSA layer) | 🟡 Web Audio |
| Choose playback device | ✅ Playback Engine | ✅ Setup › Playback Engine and `ui.audio_device` (verified with an RME UFX and the built-in speakers; the window shows a choice made by command) | ✅ Setup › Playback Engine (WASAPI, ASIO) | 🟡 (not yet verified) | 🟡 (not yet verified) | ❌ |
| Choose input device | ✅ | ✅ Setup › Playback Engine and `ui.audio_device` (verified with an RME UFX and a second input device) | ✅ (WASAPI, ASIO) | 🟡 (not yet verified) | ❌ no recording | ❌ |
| Buffer size (32–2048) | ✅ | 🟡 device buffer when the driver allows it (16–2048 verified on an RME UFX, whose driver allows 15–3072); outside the driver's range the default buffer, and the Playback Engine says so; mix blocks follow the callback, up to 512 samples | 🟡 device buffer 16–8192 (verified 128 on ASIO, 256 on WASAPI); mix blocks follow the callback, up to 512 samples | 🟡 (not yet verified) | 🟡 | ❌ |
| Duplex stream on one clock | ✅ | ❌ separate input/output streams; on one device the input opens first, and on an RME UFX the output mixed the same cycle's input (one buffer less monitor delay; measured, not guaranteed) | ❌ separate input/output streams; on one ASIO device the input opens first (ASIO4ALL with a TASCAM Model 12: before the merge with `main` of 2026-12-31, takes placed 0 samples off; after it, the input opened first and recorded at 10 of 10 launches with no driver reset; the monitor-delay gain not measured there, since on `main` the input did not open) | ❌ | ❌ | ❌ |
| Hardware I/O mapping (I/O Setup to physical channels) | ✅ | 🟡 named output paths; Core Audio opens every output (a path on outputs 3–4, ADAT outputs 17–22 and a live channel change verified on an RME UFX; Unavailable on a 2-channel device) | 🟡 named outputs reach the opened main-mix width (WASAPI checked on a TASCAM Model 12) and, for an interface that Windows shows as one device per pair, the further output devices chosen in Playback Engine (WASAPI only; tested on simulated devices; no hardware yet) | 🟡 an interface chosen directly (ALSA `hw:`) opens every output; through a sound server, named outputs stay within the main mix's width; unverified on hardware | 🟡 named outputs limited to the opened main-mix width; unverified | ❌ |
| Audio load and dropout meter (System Usage) | ✅ | 🟡 (not yet verified) | 🟡 (not yet verified) | 🟡 (not yet verified) | 🟡 (not yet verified) | ❌ not measured |
| Low-latency monitoring | ✅ | 🟡 with input and output on one interface, SoundCraft's late software copy of a monitored input and its effect sends are muted, so the interface's own monitor mix is heard; one without a monitor mix plays that input nowhere, and with two devices the option does nothing: the status line and `options.low_latency_monitoring` (`direct_monitoring`) say so (not yet verified on an interface) | 🟡 as on macOS, by the interface's name (not yet verified); under ASIO an input that opens on the open ASIO device (the default input, or the output's device chosen by name) is that interface: on ASIO4ALL v2 with a TASCAM Model 12 the software echo of a monitored input goes with the option on and comes back with it off | 🟡 as on macOS, for an ALSA card chosen by name for both; not through the default device or a sound server | ❌ not checked | ❌ |
| Latency reporting and record offset compensation | ✅ | 🟡 latency shown (an RME UFX through a cable: 623 samples reported, 622 measured at 256 frames); takes placed from the Core Audio host time and device latency, plus a record offset: 1 sample early through a cable on an RME UFX at 64–1024 frames (not yet under a heavy mix) | 🟡 latency shown; takes placed from device timing plus a record offset: ASIO: takes landed on the digital loopback's own 50-sample lead on an RME UFX, also with a 3 ms render load (measured at `581df438`, 2026-11-24); on ASIO4ALL with a TASCAM Model 12 (2026-11-29, `main`) placement failed because the input did not open once the output held the driver; with the input opened first (2026-12-29, before the merge with `main` of 2026-12-31) takes landed 0 samples off; WASAPI reports no output latency (cpal counts its stream latency twice), and its input figure varies per callback, so the typical full-period report of the last second is shown; takes are placed by the record offset less the delay compensation; opt-in ASIO build: a take started from stop with input and output on one ASIO device at the session rate is placed by the callback cycle and driver latency instead (loopback −42 samples on 10 of 10 takes on a TASCAM Model 12; 42–47 early on the earlier #1637 draft); an input opened first shares that clock and stamps one cycle later, as it runs before the output in each cycle (not yet measured) | 🟡 ALSA latency shown (through PipeWire at 48 kHz and 256 frames: 767 samples out, 257 in reported; not compared with a measured round trip); takes placed by the callback timing plus a record offset, as ALSA times each stream from its own start (not yet verified) | 🟡 output latency shown (not yet verified) | ❌ |
| Sample rate follows the session; resample when it can't | ✅ (switches device) | 🟡 opens at the chosen rate, also on an interface that offers only its full width (RME UFX at 44.1 kHz asked for 48 kHz); resamples when no rate fits or the device refuses it (input pitch bug fixed, #28) | 🟡 | 🟡 | 🟡 | 🟡 |
| Avid HDX / HD Native DSP, Hybrid Engine DSP mode | ✅ | ❌ (out of reach: Avid hardware) | ❌ | ❌ | ❌ | ❌ |
| Disk allocation / record to disk | ✅ | ✅ takes written to disk as they record (#84); a long take goes on in a new file (#888) | 🟡 same recorder (not yet verified on Windows) | 🟡 same recorder (input not yet verified) | ❌ no recording | ❌ |

## MIDI

| Feature | Pro Tools | SoundCraft (all platforms) |
|---|---|---|
| MIDI input devices (keyboards, pads) | ✅ | 🟡 Linux (ALSA sequencer) through `midir`, macOS (CoreMIDI) through `coremidi`, Windows (WinMM) through `soundcraft-winmm-midi`: every input port is opened, hot-plugged devices are picked up, ports can be switched off in Setup › Playback Engine or with `setup.midi_input_devices`; each MIDI/instrument track chooses a device and channel at its input selector. Devices are listed by the names the system gives them; on macOS those are set in Audio MIDI Setup, which Setup › MIDI › MIDI Studio opens (no MIDI Studio Setup window for custom names on Windows or Linux). Notes are recorded into MIDI clips with controllers, pitch bend and aftertouch. Linux hardware live play and virtual recording checked; macOS virtual recording and saved-clip playback checked; earlier Windows virtual recording checked. See [MIDI input verification](midi-input.md#midi-input-verification). No MIDI input on FreeBSD or the web |
| MIDI output to external gear | ✅ | 🟡 MIDI and instrument tracks play their clips to one port and channel each ([midi-output.md](midi-output.md)): track offsets, delay compensation, controller and program chase on start and locate, Note-Offs then All Notes Off on Stop, mute, solo and mute automation (also of a VCA Master), All MIDI Notes Off. Played on macOS (USB MIDI interface to a hardware synth, IAC bus), Windows (virtual port, TASCAM Model 12 over USB) and Linux (to `aseqdump`, an ALSA sequencer client; no hardware synth yet). No note chasing, default program per track, multiple destinations, or separate MIDI mute on instrument tracks |
| MIDI Thru, input filter | ✅ | 🟡 record-enabled and input-monitored MIDI/instrument tracks play the keyboard through their instrument and to their MIDI output port and channel, at once and without offsets ([midi-output.md](midi-output.md) section 5; notes, the sustain pedal, controllers, pitch bend, aftertouch and program changes); Options › MIDI Thru switches it, on by default; held notes end on disarm, routing changes, Stop and All MIDI Notes Off; echoes from a MIDI loop are dropped. Measured on macOS (IAC bus to a virtual port), not with hardware, Linux or Windows. No system exclusive or Real-Time Properties through thru; the input filter keeps the filtered kinds out of recordings |
| MIDI Beat Clock out, MTC generate/chase | ✅ | ❌ |
| MIDI learn / controller mapping | ✅ (via surfaces and plug-in maps) | ❌ |
| Virtual MIDI keyboard | ✅ (MIDI Keyboard window) | 🟡 Window › MIDI Keyboard (Shift+K): plays and records through the live MIDI path from the mouse, computer keyboard and `midi.keyboard_send`. MIDI Thru sends its notes to the MIDI outputs of record-enabled and input-monitored tracks that take this input. While stopped, a key also step-enters the note into the selected MIDI clip; no octave or velocity keys |

## Control surfaces

| Feature | Pro Tools | SoundCraft |
|---|---|---|
| EUCON (S1/S3/S4/S6, Dock, Control app) | ✅ | ❌ Avid-proprietary SDK; owner decision |
| HUI | ✅ | ❌ |
| Mackie Control Universal | ✅ (via HUI emulation and personalities) | ❌ |
| Generic MIDI controller personalities | ✅ | ❌ |

## Sync and video hardware

| Feature | Pro Tools | SoundCraft |
|---|---|---|
| LTC / MTC chase, 9-pin machine control | ✅ (Ultimate) | ❌ |
| Word clock / video reference awareness | ✅ via interface | ❌ |
| Video output to a second display or video card | ✅ | ❌ (video window only) |
| Satellite linking of systems | ✅ | ❌ |

## Performance

| Feature | Pro Tools | SoundCraft | Evidence |
|---|---|---|---|
| Parallel mixing across cores | ✅ | ✅ | `soundcraft-mix` renders independent strips in parallel (rayon) |
| Plugin delay compensation | ✅ | ✅ | Bounces of a bus that an aux returns onto are compensated like the main mix (#246). A track that monitors its input (input monitoring on, or record-enabled while stopped or recording) takes no compensation delay, as Pro Tools suspends it automatically (Reference Guide p.1504): an RME UFX at 256 frames, 950 → 879 samples with a 71-sample plugin on another track. |
| Disk streaming of long sources | ✅ | 🟡 | Recorded, linked and reopened PCM WAV and AIFF files (up to 64 channels), and linked mono PCM MXF, play from disk when they are at the session's rate and hold 2²³ samples or more, all channels together. A test keeps opening and mixing long recordings from loading them whole. Imported files do so from the import on. Compressed files and files at another rate are converted to a WAV file as they are imported, which does the same. Links to such files, copies into a Media Folder, movie soundtracks, and imports by command into a session never saved are decoded whole. Not on the web |
| Track count (Ultimate: 2,048 voices) | ✅ | 🟡 | `cargo xtask bench` measures it: 105 to 145 tracks of the demo song, plugins included, mix in time at best: each buffer of 256 samples at 48 kHz counts with its fastest time of three passes (four runs on Windows, Core i7-8700K, with other builds running, 2026-12-23). 16 mono recordings of 10 minutes open and mix in 94 MiB |
| Real-time audio thread discipline | ✅ | ✅ | No blocking/allocation in steady state, audio-thread-aware logger. On Windows (WASAPI) and Linux the audio threads ask for real-time priority; on Linux the user must be allowed to have it (`rtprio`) |
| Freeze / commit to save CPU | ✅ | ✅ | `track.freeze` plays a track from a render of its clips, instrument and inserts, whose plugins then rest; `track.commit` renders to a new track |
| GPU-accelerated UI | — | ✅ (wgpu/glow via eframe) | llvmpipe X11 issue #107 |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-31 | minor | Core Audio and ASIO: on one device (by device id) the input opens before the output; on an RME UFX the monitor round trip is one buffer shorter (Duplex stays ❌) |
| 2026-12-31 | minor | In the window, a take from an input that is not known to be the output's device is written at the output's pace, so a long one does not slide away (simulated; steady within about 2 ms over one ten-minute take on Windows, Realtek output and Scarlett 2i2 input). An output latency that changes during the take without a report, as on WASAPI, still moves it |
| 2026-12-31 | minor | MIDI input on macOS goes through `coremidi` instead of `midir`: a SysEx message whose end never comes no longer silences the port, and one that arrives in parts is placed where it began |
| 2026-12-30 | minor | Low Latency Monitoring on Windows ASIO: an input on the open ASIO device (the shared capture) counts as the interface that plays; on ASIO4ALL v2 with a TASCAM Model 12 the software echo goes with the option on and comes back with it off |
| 2026-12-30 | minor | Opt-in `asio` build: a take started from stop on one ASIO device is placed by the shared callback cycle and the driver-reported latency (TASCAM Model 12) |
| 2026-12-28 | trivial | SysEx input on Windows is off again: with its buffers queued, a MIDI input whose device went away (or whose virtual driver dropped its handles) could not be closed, and every port of that driver stayed silent until a restart (#1890) |
| 2026-12-28 | trivial | MIDI input on Windows: a port removed and added again faster than the two-second scan is heard again (a removal notice from Windows, or the driver closing the connection, marks the old connection), and every MIDI output connection is closed while the inputs open again, which an open output kept silent (#1890) |
| 2026-12-25 | minor | Low Latency Monitoring mutes the software copy of a monitored input when one interface both records and plays |
| 2026-12-25 | minor | Linux: the audio threads ask for real-time priority too, where the user may have it |
| 2026-12-24 | minor | MIDI output to external gear: MIDI and instrument tracks play their clips to one port and channel each, with offsets, delay compensation, chase, Stop releases, MIDI-track mute and solo, and All MIDI Notes Off; played on macOS, Windows and Linux; guide in `midi-output.md` |
| 2026-12-23 | minor | Input monitoring reads the input through a buffer that hands samples from the input callback to the output callback without a lock (the reader keeps its own state behind a lock it only tries, and plays silence for a read that does not get it), keeps about one callback of each side in reserve and follows the drift between the input and output clocks, instead of a locked queue that held up to half a second and dropped the oldest frames |
| 2026-12-23 | minor | Freeze: a frozen track plays from a render and its plugins rest (#1272) |
| 2026-12-23 | minor | Disk streaming of long sources: long files play from disk, imports included; links to compressed and other-rate files remain |
| 2026-12-23 | minor | `cargo xtask bench` measures track count and memory (#3107); disk streaming of long recordings updated to what is there |
| 2026-12-23 | minor | Windows (WASAPI): the audio threads ask for real-time priority, so a busy computer causes fewer dropouts (#3144) |
| 2026-12-18 | minor | Named output paths route to hardware channels; Core Audio opens every output of an interface (verified on an RME UFX) |
| 2026-12-11 | minor | MIDI input devices can be switched off with `setup.midi_input_devices` as in Setup › Playback Engine (#1753) |
| 2026-12-08 | minor | Latency reporting: the Playback Engine, `ui.audio_device` and `setup.playback_engine` show the input and output latency cpal reports; record offset compensation remains |
| 2026-12-04 | trivial | MIDI input on Windows goes through `soundcraft-winmm-midi` instead of `midir`: a port that is removed and added again is heard once a scan (every two seconds) has seen it gone; one plugged back in faster than that is heard after it is unplugged again for longer, and one whose earlier connection could not be closed after a restart, which the log asks for. Closing a connection whose device went away no longer frees what its callback uses (#1890, #2068) |
| 2026-11-25 | minor | The MIDI Keyboard window plays record-enabled and monitored instruments and records, as a MIDI device would (#1752) |
| 2026-11-25 | minor | Core Audio: takes placed from the host time and device latency, 1 sample early through a cable on an RME UFX at 64–1024 frames |
| 2026-11-25 | minor | The output opens at the chosen rate on a device that offers it only wider than the mix (macOS, RME UFX) |
| 2026-11-27 | trivial | Setup › MIDI › MIDI Studio opens Audio MIDI Setup on macOS and says it is not available elsewhere |
| 2026-11-25 | minor | Choosing the playback and input device verified on macOS; the Playback Engine shows a choice made by command; buffer sizes 16–2048 verified on Core Audio; a size the driver does not take is reported with its range (#1757) |
| 2026-11-24 | minor | Record offset compensation: takes placed from device timing, plus a per-machine record offset |
| 2026-11-25 | minor | Monitored inputs are kept out of delay compensation automatically, as in Pro Tools (#1754) |
| 2026-11-18 | minor | MIDI input devices (`midir`): live play-through to record-enabled MIDI and instrument tracks (notes, pedal, controllers, pitch bend, aftertouch), MIDI recording into clips, per-track device and channel, device switches in Playback Engine; guide in `midi-input.md` |
| 2026-10-30 | minor | Record to disk: takes are written to disk as they record (#84) and long takes continue in a new file (#888) |
| 2026-10-25 | trivial | Audio callback load (average, peak, worst) and late callbacks (dropouts) in System Usage; `ui.audio_load` |
| 2026-10-13 | trivial | bounces of a bus fed by an aux compensate its latency (#246) |
| 2026-10-12 | minor | Audio device settings: system, output, input, sample rate and buffer size; opt-in ASIO |
| 2026-10-10 | major | Created: audit of audio interface, MIDI, control-surface, sync and performance support against Pro Tools 2026.4.1 |
