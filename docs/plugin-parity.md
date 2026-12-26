# Plugin parity: built-in processors and plugin hosting

> **Last reviewed:** 2026-10-10 · **Last updated:** 2026-12-25 · **Change:** minor (IR Reverb: stepping through a folder of responses; previously minor: VST3: starting values, values a plugin changes itself, Linux windows; previously minor: ARA 2 for VST3 plugins; previously trivial: VST3 editors stay open while the app is deactivated (macOS) or minimized (Windows), and embedded CLAP editors while it is minimized (Windows); previously minor: Preset files of hosted plugins; previously minor: CleanQ's own window; previously minor: IR Reverb; previously minor: Editors: AU Cocoa views on macOS (#501); previously minor: resizable plugin editor windows; previously minor: CleanQ, a 24-band dynamic EQ; previously trivial: Frequency Shifter; previously minor: editors: VST3 and embedded CLAP editors on Linux/X11; previously trivial: the desktop app no longer loads a temporary plugin to read parameter text; text values are read in the units `display` shows, also for built-ins; a parameter key may be an id, a number, or a name; in the app, parameter text and `mix.plugin_params` probe read the live plugin instance instead of creating a temporary one; plugin parameters accept text; `mix.plugin_params` parameter discovery; hosted instruments' parameters and automation by command (#1065); previously trivial: Auto Pan stereo balance) · **Target:** Avid Pro Tools Ultimate 2026.4.1

Pro Tools users live in plugins: the bundled set covers everyday mixing, and third-party plugins
cover the rest. This doc tracks both. Our plugins have our own names and are written from
scratch (clean-room rule): Avid plugin names are not used here, only categories.

**Built-in plugins and AudioSuite: breadth ~40 %, ready ~35 %** (80–120 h).
**Third-party hosting: breadth ~70 %, ready ~45 %** (40–60 h). Both estimated. How installed plugins
are tried by hand: [plugin-matrix.md](plugin-matrix.md).

## Built-in processors (measured from `crates/dsp/src/plugins`)

| Category | Pro Tools bundles (approx., by category) | SoundCraft (ids) | Gap |
|---|---|---|---|
| EQ | 1-band and 7-band EQ, channel strip, vintage EQ models | `eq_1band`, `eq_7band`, `channel_strip`, `cleanq` (24 bands: bell, shelves, cuts at 6 to 96 dB/oct, notch, band pass; stereo, left, right, mid or side; dynamic bells and shelves; solo, auto gain; zero latency; its own window with a graph of draggable bands and a band card) | Vintage models, linear phase; parametric UI (#139); CleanQ's presets (#2341) |
| Dynamics | compressor/limiter, expander/gate, de-esser, maximizer, vintage compressors, multiband | `compressor`, `expander_gate`, `de_esser`, `maximizer` | Vintage/opto models, multiband; sidechain input on the compressor and the gate only |
| Reverb | algorithmic room/plate/hall; convolution (paid tier) | `room_reverb`, `plate_reverb`, `ir_reverb` (plays an impulse response loaded from an audio file with `mix.impulse_load` or the window's Load Impulse Response…, or steps through a folder of them with `mix.impulse_step` or Previous and Next Response; mono and stereo responses, their first 30 s; no latency) | Hall/chamber, early-reflection editor; convolution: true-stereo and surround responses, a list of the folder's responses to pick from, an AudioSuite process |
| Delay | modulated delay, tape/analog delays | `mod_delay` | Tape, ping-pong, multi-tap, tempo-sync depth |
| Modulation | chorus, flanger, phaser, tremolo, ring/frequency shift | `auto_pan`, `chorus`, `flanger`, `phaser`, `ring_mod` (ring, frequency modulation, positive and negative resonators; LFO, envelope or sample-and-hold modulation), `freq_shifter` (single-sideband shift by 0.01 Hz to 5 kHz: up, down, both ways, or down on the left and up on the right of a stereo insert; feedback and mix). Auto Pan moves the balance of a stereo track at constant power, keeping each channel on its own side and the track unchanged at the center, with an LFO (free, single, beat clock, envelope or manual trigger; rate in BPM or linked to the session tempo) or an envelope follower. | Tremolo; Auto Pan on a mono track (inserts on a mono track have one channel), LCR, quad and 5.0 outputs with Angle, Place and Spread, circular surround paths, output meters, side-chain input |
| Harmonic | lo-fi, rectifier, amp simulation, saturation, tape, subharmonic synthesis | `lofi`, `rectifier`, `saturator`, `subharmonic` (octave-down bass from a lower and an upper band, direct bass, drive characters, HP and LP filters) | Amp and cabinet models, tape; subharmonic MIDI tuning and surround (LFE) version |
| Pitch and time | pitch shift, varispeed effects, time shift | `pitch_shifter`, `time_shift`; the AudioSuite speed ramp (`speed_ramp`) slows a clip down to a stop or speeds it up from one, fitted to the clip's length or extended to 150 %, with or without a fade. | Formant control, pitch correction |
| Utility | trim, gain, invert, DC offset, signal generator, dither, time adjuster | `trim`, `gain`, `invert`, `dc_offset_removal`, `signal_generator`, `dither` | Time adjuster, meter/analyzer plugins, noise shaping options |
| Instruments | several virtual instruments (multi-sampler, piano, drum machine, organ, synths, sample player; Massive X Player added in 2026.4) | `subtractive_synth`, `drum_synth`, `sampler`; `mix.instrument` takes the instrument's parameters in `params` and refuses unknown fields (#265). The sampler's ping-pong loop keeps its phase when a step is wider than the loop (#463). | Piano, organ, wavetable, content library |
| **Total** | **≈ 80 processors and instruments** (estimate from Avid's bundle documentation) | **28 processors + 3 instruments** | |

AudioSuite: every catalog AudioSuite leaf maps to one of our processes (`AUDIOSUITE` in
`crates/ui-egui/src/menus.rs`), so the AudioSuite menu is 100 % present. Hosted
plugins lead that menu: one goes into a free insert of the clip's track, is set and heard there, and
`audiosuite.insert` puts its sound into the selected clips (`crates/ui-egui/src/suite.rs`). The
built-in effects are in a submenu of their own; the macOS system menu bar still lists only those.
Depth: no handles, "clip by clip / entire selection" or multi-input modes beyond the basics.

Fidelity: **unmeasured.** Nothing compares a SoundCraft processor's frequency response, gain
reduction curve or reverb tail with the Pro Tools equivalent (G-07 in [`gaps.md`](gaps.md)).
User report #152: a saved instrument level does not reach the bounce.

## Third-party plugin hosting

| Feature | Pro Tools | SoundCraft | Notes |
|---|---|---|---|
| Plugin format | AAX only (Native and DSP) | CLAP, VST3, Audio Units (macOS) | Users' libraries mostly ship VST3/AU too. AAX (#109) needs Avid's SDK licence and PACE signing: owner decision, likely never |
| VST2, LV2, LADSPA | — | ❌ (#30) | Beyond Pro Tools; VST2 SDK is no longer licensable |
| Scan, vendor menus, instrument picker | ✅ | ✅ | #23 |
| Audio, parameters, automation, latency (PDC) | ✅ | ✅ | `mix.plugin_params` lists built-in and hosted plugins' parameter ids and metadata. A parameter key may be an id, a number, or a name (case-insensitive; ids win), at most 200 characters; the session stores the id. An automation slot that is empty, or holds a plugin whose parameters aren't known here, keeps the key as given; `automation.clear` also removes a replaced plugin's lane by its exact stored id. Parameter values may also be text, read in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text, or a built-in's display (`-3 dB`, `1.2 kHz`); a number is the stored value. In the app, text and a probe read the live instance in that slot when it holds the same plugin; otherwise text for a hosted plugin is refused and a probe answers with the session's values and a warning, while the CLI and MCP without the app create a temporary one. `track.view` takes a parameter by name too and stores its id. Hosted instruments too: `mix.insert_param` with `slot: "instrument"`, `plugin:instrument:<id or name>` lanes (#1065) |
| Notes / MIDI to instruments | ✅ | ✅ | But no live MIDI input (G-02) |
| MIDI channels, note expression, loop position | ✅ | 🟡 hosted instruments get notes and controllers on their own channels, or all on one (`event.midi_channel`, MIDI channel in the instrument's window); with MPE, VST3 and CLAP instruments shape each note. Plugins are told the loop | No editor for the expression of single notes: it is recorded or imported as MPE; AU instruments get MPE as MIDI |
| Factory programs | ✅ | 🟡 VST3 program lists (Programs in the plugin window), and MIDI program changes select them | CLAP preset discovery, AU factory presets |
| State saved in sessions, presets | ✅ | ✅ | |
| Preset files | ✅ | 🟡 `.vstpreset` and `.aupreset` listed and loaded by command (`mix.plugin_presets`, `mix.load_plugin_preset`); an insert's plugin window loads one with Presets ▸ Load Preset File… | CLAP presets; an instrument's window has no Presets menu (#2688) |
| Create/destroy off the audio thread | ✅ | ✅ | |
| Editors: CLAP | — | 🟡 floating windows; embedded editors on Windows and Linux/X11 (verified with Graillon and Surge XT Effects); on Windows the window is resizable when the plugin `can_resize` (`adjust_size`/`set_size`; unit-tested, not yet resized by hand) | Embedded on macOS missing (#485) |
| Editors: VST3 | — | ✅ macOS (verified with a commercial pitch editor), Windows (verified with a free JUCE compressor) and Linux/X11 through XWayland on Wayland (verified with Graillon and Surge XT Effects); on macOS and Windows, resizable views (`canResize`) get a resizable window, user resizes negotiated through `checkSizeConstraint`/`onSize` (fixture-tested; not yet resized by hand with a commercial plugin) | Resizing on Linux/X11; content scaling (`IPlugViewContentScaleSupport`) |
| Editors: AU | — | 🟡 Cocoa views (AUv2) in a host window, verified with the Apple units that have one | AUv3 view controllers not hosted (AUv3 extensions are not loaded yet) |
| Multiple editor pages | ✅ | 🟡 | #6 |
| macOS hardened-runtime entitlement for third-party code | ✅ | ❌ | #153, #149 — signed builds refuse third-party VST3 |
| Sidechain / key input | ✅ | 🟡 a track (before its fader) or a bus drives the built-in compressor and gate, and VST3, CLAP and AU plugins with a second input (`mix.insert_key`, Sidechain in the plugin window); delays are lined up | AU checked against a simulated unit only, not on a Mac; a track that plays into an aux on the key's bus does not hear that aux; under a solo, an aux shared with a soloed track gives the key only what is heard |
| ARA 2 (pitch/time editors in the timeline) | ✅ | 🟡 VST3 plugins, on insert A of an audio track: Track or Clip ▸ ARA Plugins (`ui.ara_edit`) puts one there and opens its window. It reads the clips, tempo and meters; its edits follow a clip through cuts, copies, moves to another track with the same plugin, playlists and Undo, and are in the session, live playback and bounces (verified on Linux with Celemony's ARA test plugin, strict protocol checks on) | Not tried yet with a commercial editor, nor on Windows or macOS; each track has its own document, so a window shows its track's clips only; CLAP and AU ARA; notes drawn over clips (View ▸ Clip ▸ ARA Note Overlay); Window ▸ ARA Plugins |
| Crash isolation | in-process (DSP on HDX) | in-process | Out-of-process hosting would beat Pro Tools |
| Plugin delay reporting changes on the fly | ✅ | 🟡 | Aux insert latency bug #103 (PR #133). Offline renders follow a latency a hosted plugin finds once it runs (CLAP restart, VST3 and Audio Units asked between blocks, #1287). Realtime playback follows built-ins, VST3 plugins that announce it, CLAP plugins, which get the restart they ask for while they play (silent for that moment), and Audio Units, asked on the main thread every UI frame. Not yet: VST3 plugins that announce it late or never |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-25 | minor | VST3, checked with the SDK 3.8.1 Host Checker and samples: a new insert keeps the values the plugin starts with; values a plugin changes itself (a program, `kParamValuesChanged`, `setDirty`) reach the session; stepped values follow the SDK; X11 editors made with VSTGUI open and show (`setHostContext`, XEMBED) |
| 2026-12-25 | minor | ARA 2 for VST3 plugins on insert A of audio tracks (G-13, part) |
| 2026-12-23 | trivial | Playback and offline renders follow an Audio Unit's latency when a setting changes it (#3301) |
| 2026-12-23 | trivial | IR Reverb: Previous and Next Response go through a folder of impulse responses (`mix.impulse_list`, `mix.impulse_step`); one that was only tried leaves the session. Another response while the track plays no longer lets the dry track through at a high Mix (#2647) |
| 2026-12-23 | trivial | Editors: VST3 (macOS, Windows) and embedded CLAP (Windows) editors no longer close when SoundCraft is deactivated (macOS) or minimized (Windows): a window the system hides no longer counts as closed |
| 2026-12-23 | trivial | Playback follows a CLAP plugin's latency change, and the other tracks stay lined up through a latency change, without a gap up to 4,095 samples (a jump past that starts with a short silence, and makes a longer line on the audio thread) |
| 2026-12-23 | minor | Preset files of hosted VST3 and Audio Unit plugins are listed and loaded by command, or loaded from an insert's plugin window (#2688, part 1) |
| 2026-12-22 | minor | Offline renders run hosted instruments on silence for a quarter of a second first, then wait as long in real time, so a note at the very start keeps its attack and is not cut off (#2958) |
| 2026-12-22 | trivial | Audio Units are told when they render offline, as VST3 and CLAP plugins are |
| 2026-12-22 | trivial | In the app, `mix.plugin_params` with `probe` no longer loads a hosted plugin that isn't running in its slot; `track.view` stores a plugin parameter given by name under its id, so the lane on show is the one edits write to |
| 2026-12-21 | minor | Reverb: IR Reverb (`ir_reverb`) plays an impulse response from an audio file (#1118); 29 processors + 3 instruments |
| 2026-12-10 | trivial | The desktop app no longer loads a temporary plugin to read parameter text; text for a plugin not yet running in its slot (as right after an insert) is refused with a reason, also over an MCP connection to the app; the CLI and MCP without the app still load one |
| 2026-12-10 | minor | Editors: AU Cocoa views open in a host window on macOS (#501) |
| 2026-12-10 | minor | Editors: resizable VST3 editor windows (macOS, Windows) and embedded CLAP editor windows (Windows) follow the plugin's size constraints (fixture- and unit-tested) |
| 2026-11-09 | trivial | Modulation: Frequency Shifter (`freq_shifter`); 28 processors + 3 instruments |
| 2026-11-02 | minor | Offline renders give hosted plugins main-thread time between blocks: CLAP callbacks and restarts, VST3 latency read again; a latency found on the first block restarts the render (#1287) |
| 2026-10-27 | minor | Editors: VST3 and embedded CLAP editors on Linux/X11, with the host run loop (VST3 `IRunLoop`, CLAP timer and fd support) (#527) |
| 2026-11-12 | trivial | Text and a probe use the live instance only when the slot holds the same plugin; otherwise a temporary one |
| 2026-11-12 | trivial | Text parameter values are read in the units `display` shows: built-ins now accept their own display (`-3 dB`, `1.2 kHz`), as hosted plugins accept theirs |
| 2026-10-25 | trivial | `automation.clear` removes a replaced plugin's lane by its exact stored id. A plugin key is at most 200 characters, including on an empty slot |
| 2026-10-25 | trivial | Parameter keys accept an id, a number, or a name (case-insensitive; ids win). The session stores the id. An empty automation slot keeps the parsed key |
| 2026-10-25 | trivial | In the app, parameter text and mix.plugin_params probe read the live plugin instance instead of creating a temporary one |
| 2026-10-25 | trivial | Plugin parameters accept text: a Toggle/Choice label or the plugin's own text (`mix.insert`, `mix.insert_param`, `mix.insert_params`, `mix.instrument`, `mix.instrument_param`) |
| 2026-10-25 | trivial | `mix.plugin_params` lists parameter ids, metadata and stored/default values for built-in and hosted inserts and instruments (#1065) |
| 2026-10-25 | trivial | Hosted instruments' parameters: `mix.insert_param`/`mix.insert_params` take `slot: "instrument"`, `mix.instrument_param` sets hosted instruments, `plugin:instrument:<id>` automation, numeric parameter ids (#1065) |
| 2026-10-25 | trivial | Auto Pan: constant-power balance of the left and right channels; stereo passes unchanged at the center |
| 2026-10-24 | minor | AudioSuite speed ramps (`speed_ramp`): down to a stop and up from one, Fit To or Extend, fades on or off |
| 2026-10-24 | minor | Auto Pan: LFO and envelope panning of stereo tracks; built-in count 27 processors + 3 instruments |
| 2026-10-24 | trivial | Harmonic: Subharmonic (`subharmonic`); built-in count 26 processors + 3 instruments |
| 2026-10-23 | trivial | Modulation: Ring Modulator (`ring_mod`), also used by the AudioSuite Modulation menu |
| 2026-10-13 | minor | VST3 host: IMessage and IAttributeList for plugins whose halves talk through messages (Line 6 Helix Stadium Native verified) |
| 2026-10-13 | trivial | Sampler ping-pong loop phase (#463) |
| 2026-10-13 | trivial | mix.instrument sets built-in instrument parameters in params (#265) |
| 2026-10-12 | minor | Editors: VST3 and embedded CLAP editors on Windows |
| 2026-10-10 | major | Created: built-in processor inventory by category and third-party hosting checklist |
