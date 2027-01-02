# Plugin parity: built-in processors and plugin hosting

> **Last reviewed:** 2026-10-10 · **Last updated:** 2027-01-02 · **Change:** minor (Dynamics: the Compressor's side-chain filters and Listen; previously minor: Automation from plugin controls; previously minor: Editors: embedded CLAP editors on macOS; previously minor: Convolution Reverb: true-stereo responses; previously trivial: the IR Reverb is called Convolution Reverb; previously trivial: IR Reverb: Low Cut and High Cut; previously minor: Mod Delay's own window; previously minor: Dynamics: the De-Esser's own window and HF Only; previously minor: Dynamics: the Expander/Gate's own window, look-ahead and side-chain filters; previously minor: Dynamics: the Compressor's own window; previously minor: Instruments: Drum Kit (`drum_kit`); previously trivial: macOS entitlement row: signed builds load third-party plugins, #153; previously minor: Harmonic: Captured Amp (`captured_amp`); previously minor: Mod Delay: left and right sides, notes and Sync; previously trivial: AudioSuite gives built-in plugins the song's tempo and meter; previously trivial: IR Reverb: stepping through a folder of responses; previously trivial: Audio Unit editors stay open while the app is deactivated; previously trivial: VST3 editors stay open while the app is deactivated (macOS) or minimized (Windows), and embedded CLAP editors while it is minimized (Windows); previously minor: Preset files of hosted plugins; previously minor: CleanQ's own window; previously minor: IR Reverb; previously minor: Editors: AU Cocoa views on macOS (#501); previously minor: resizable plugin editor windows; previously minor: CleanQ, a 24-band dynamic EQ; previously trivial: Frequency Shifter; previously minor: editors: VST3 and embedded CLAP editors on Linux/X11; previously trivial: the desktop app no longer loads a temporary plugin to read parameter text; text values are read in the units `display` shows, also for built-ins; a parameter key may be an id, a number, or a name; in the app, parameter text and `mix.plugin_params` probe read the live plugin instance instead of creating a temporary one; plugin parameters accept text; `mix.plugin_params` parameter discovery; hosted instruments' parameters and automation by command (#1065); previously trivial: Auto Pan stereo balance) · **Target:** Avid Pro Tools Ultimate 2026.4.1

Pro Tools users live in plugins: the bundled set covers everyday mixing, and third-party plugins
cover the rest. This doc tracks both. Our plugins have our own names and are written from
scratch (clean-room rule): Avid plugin names are not used here, only categories.

**Built-in plugins and AudioSuite: breadth ~40 %, ready ~35 %** (80–120 h).
**Third-party hosting: breadth ~70 %, ready ~45 %** (40–60 h). Both estimated. How installed plugins
are tried by hand: [plugin-matrix.md](plugin-matrix.md).

## Built-in processors (measured from `crates/dsp/src/plugins`)

| Category | Pro Tools bundles (approx., by category) | SoundCraft (ids) | Gap |
|---|---|---|---|
| EQ | 1-band and 7-band EQ, channel strip, vintage EQ models | `eq_1band` (its own window laid out as a small `eq_7band`, with input and output gain and phase invert; cuts at 6 to 24 dB/oct, and filters that keep their analog shape up to 20 kHz, in EQs added from now on: one from an older song keeps its sound), `eq_7band` (the same filters, in every song; Clip Effects keep plainer ones), `channel_strip` (its own gentle shelves and a bell that narrows as its gain grows, then a gate and a compressor that both go by the average level after the EQ), `cleanq` (24 bands: bell, shelves, cuts at 6 to 96 dB/oct, notch, band pass; stereo, left, right, mid or side; dynamic bells and shelves; solo, auto gain; zero latency; its own window with a graph of draggable bands and a band card) | Vintage models, linear phase; parametric UI (#139); CleanQ's presets (#2341) |
| Dynamics | compressor/limiter, expander/gate, de-esser, maximizer, vintage compressors, multiband | `compressor` (attack and release follow the level; high and low side-chain filters, each a cut or a band, with Listen; its own window with levels in and out, gain reduction, and a needle meter or the curve of what comes out as its menu picks, in four skins), `expander_gate` (the same kind of window; look-ahead, and high and low filters with Listen on its side-chain), `de_esser` (the same kind of window; HF Only turns down the highs alone or the whole sound), `maximizer` (sample or true-peak ceiling) | Vintage/opto models, multiband, sidechain input (no key input anywhere) |
| Reverb | algorithmic room/plate/hall; convolution (paid tier) | `reverb` (hall, church, plate, two rooms, ambient and non-linear, each small, medium or large, and each with its own starting knobs; input gain, pre-delay, decay, diffusion, HF damping, low-pass, low cut, width; mono to 16 different channels; no latency), `room_reverb`, `plate_reverb`, `ir_reverb` (plays an impulse response loaded from an audio file with `mix.impulse_load` or the window's Load Impulse Response…, or steps through a folder of them with `mix.impulse_step` or Previous and Next Response; mono, stereo and true-stereo responses, their first 30 s; true stereo is a file of four channels in the order LL, LR, RL, RR, or four mono files whose names end in `.L.L`, `.L.R`, `.R.L` and `.R.R`, and plays in full on a stereo track; Low Cut and High Cut at 12 dB per octave for the reverb alone; no latency) | Early-reflection editor; convolution: surround responses, a list of the folder's responses to pick from, an AudioSuite process |
| Delay | modulated delay, tape/analog delays | `mod_delay` (left and right side on their own or linked; a time in ms, or a note from whole to sixteenth, straight, triplet or dotted, with groove, at the song's tempo with Sync or at its own; input polarity and output gain per side; its own window with levels in and out for each side, note buttons and four skins) | Tape, ping-pong, multi-tap |
| Modulation | chorus, flanger, phaser, tremolo, ring/frequency shift | `auto_pan`, `chorus`, `flanger`, `phaser`, `ring_mod` (ring, frequency modulation, positive and negative resonators; LFO, envelope or sample-and-hold modulation), `freq_shifter` (single-sideband shift by 0.01 Hz to 5 kHz: up, down, both ways, or down on the left and up on the right of a stereo insert; feedback and mix). Auto Pan moves the balance of a stereo track at constant power, keeping each channel on its own side and the track unchanged at the center, with an LFO (free, single, beat clock, envelope or manual trigger; rate in BPM or linked to the session tempo) or an envelope follower. | Tremolo; Auto Pan on a mono track (inserts on a mono track have one channel), LCR, quad and 5.0 outputs with Angle, Place and Spread, circular surround paths, output meters, side-chain input |
| Harmonic | lo-fi, rectifier, amp simulation, saturation, tape, subharmonic synthesis | `lofi`, `rectifier`, `saturator`, `subharmonic` (octave-down bass from a lower and an upper band, direct bass, drive characters, HP and LP filters), `captured_amp` (plays a recorded amp or pedal from a `.nam` file, loaded in its window or with `mix.load_plugin_preset`; the session keeps the file; converts to the file's sample rate and back; Bass, Mid and Treble after the amp) | Amp and cabinet models, tape; subharmonic MIDI tuning and surround (LFE) version |
| Pitch and time | pitch shift, varispeed effects, time shift | `pitch_shifter`, `time_shift`; the AudioSuite speed ramp (`speed_ramp`) slows a clip down to a stop or speeds it up from one, fitted to the clip's length or extended to 150 %, with or without a fade. | Formant control, pitch correction |
| Utility | trim, gain, invert, DC offset, signal generator, dither, time adjuster | `trim`, `gain`, `invert`, `dc_offset_removal`, `signal_generator`, `dither` | Time adjuster, meter/analyzer plugins, noise shaping options |
| Instruments | several virtual instruments (multi-sampler, piano, drum machine, organ, synths, sample player; Massive X Player added in 2026.4) | `subtractive_synth`, `drum_synth`, `drum_kit` (16 pads with synthesized drum voices, each with envelopes, filter, choke group, level and pan), `sampler`; `mix.instrument` takes the instrument's parameters in `params` and refuses unknown fields (#265). The sampler's ping-pong loop keeps its phase when a step is wider than the loop (#463). | Piano, organ, wavetable, content library |
| **Total** | **≈ 80 processors and instruments** (estimate from Avid's bundle documentation) | **32 processors + 4 instruments** | |

AudioSuite: every catalog AudioSuite leaf maps to one of our processes (`AUDIOSUITE` in
`crates/ui-egui/src/menus.rs`), so the AudioSuite menu is 100 % present. Depth: no preview,
handles, "clip by clip / entire selection" and multi-input modes beyond the basics; hosted
plugins can't be used offline as AudioSuite yet.

Fidelity: **unmeasured.** Nothing compares a SoundCraft processor's frequency response, gain
reduction curve or reverb tail with the Pro Tools equivalent (G-07 in [`gaps.md`](gaps.md)).
User report #152: a saved instrument level does not reach the bounce.

## Third-party plugin hosting

| Feature | Pro Tools | SoundCraft | Notes |
|---|---|---|---|
| Plugin format | AAX only (Native and DSP) | CLAP, VST3, Audio Units (macOS) | Users' libraries mostly ship VST3/AU too. AAX (#109) needs Avid's SDK licence and PACE signing: owner decision, likely never |
| VST2, LV2, LADSPA | — | ❌ (#30) | Beyond Pro Tools; VST2 SDK is no longer licensable |
| Scan, vendor menus, instrument picker | ✅ | ✅ | #23 |
| Audio, parameters, automation, latency (PDC) | ✅ | ✅ | `mix.plugin_params` lists built-in and hosted plugins' parameter ids and metadata. A parameter key may be an id, a number, or a name (case-insensitive; ids win), at most 200 characters; the session stores the id. An automation slot that is empty, or holds a plugin whose parameters aren't known here, keeps the key as given; `automation.clear` also removes a replaced plugin's lane by its exact stored id. Parameter values may also be text, read in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text, or a built-in's display (`-3 dB`, `1.2 kHz`); a number is the stored value. In the app, text and a probe read the live instance in that slot when it holds the same plugin; otherwise text for a hosted plugin is refused and a probe answers with the session's values and a warning, while the CLI and MCP without the app create a temporary one. `track.view` takes a parameter by name too and stores its id. Hosted instruments too: `mix.insert_param` with `slot: "instrument"`, `plugin:instrument:<id or name>` lanes (#1065). In Touch, Latch and Write, a control turned by hand while playing records its lane, for inserts and instruments: in the plugin window (in CleanQ's editor a node, the wheel on a node, a value field, a key, a toggle and the Out slider; adding or removing a band, A/B, the sweep and the solo are not recorded), and in a VST3 or CLAP plugin's own editor when it reports the start and end of the move. Values the plugin changes itself are not recorded, except on a control that is being held, and nothing a CLAP plugin marks as not to be recorded is; a grab it reports while its window opens is not a hand, however late the app reads it; a switch or a list of choices is written as steps (it changes at once, and in Touch goes back at once on release) and never passes through the choices between; holding a CLAP control without moving it counts when the mouse button is still down as the app next looks (Windows only); Audio Unit editors are not covered yet |
| Notes / MIDI to instruments | ✅ | ✅ | But no live MIDI input (G-02) |
| State saved in sessions, presets | ✅ | ✅ | |
| Preset files | ✅ | 🟡 `.vstpreset` and `.aupreset` listed and loaded by command (`mix.plugin_presets`, `mix.load_plugin_preset`); an insert's plugin window loads one with Presets ▸ Load Preset File…; the presets an Audio Unit carries itself by command (`factory`) | CLAP presets and VST3 program lists; an instrument's window has no Presets menu (#2688) |
| Create/destroy off the audio thread | ✅ | ✅ | |
| Editors: CLAP | — | 🟡 floating windows; embedded editors on macOS (Cocoa parent view in a SoundCraft window; fixture-tested with a real window, not yet run with a third-party plugin), Windows and Linux/X11 (verified with Graillon and Surge XT Effects); on macOS and Windows the window is resizable when the plugin `can_resize` (`adjust_size`/`set_size`; fixture- and unit-tested, not yet resized by hand) | — |
| Editors: VST3 | — | ✅ macOS (verified with a commercial pitch editor), Windows (verified with a free JUCE compressor) and Linux/X11 through XWayland on Wayland (verified with Graillon and Surge XT Effects); on macOS and Windows, resizable views (`canResize`) get a resizable window, user resizes negotiated through `checkSizeConstraint`/`onSize` (fixture-tested; not yet resized by hand with a commercial plugin) | Resizing on Linux/X11; content scaling (`IPlugViewContentScaleSupport`) |
| Editors: AU | — | 🟡 Cocoa views (AUv2) in a host window, verified with the Apple units that have one | AUv3 view controllers not hosted (AUv3 extensions load without an editor) |
| Multiple editor pages | ✅ | 🟡 | #6 |
| macOS hardened-runtime entitlement for third-party code | ✅ | ✅ since 0.21.0 (third-party VST3, AU and CLAP checked in the signed build) | [Check](gaps.md#g-05-plugin-hosting-on-macos) (#153, #149) |
| Sidechain / key input | ✅ | ❌ | All three hosts |
| ARA 2 (pitch/time editors in the timeline) | ✅ | ❌ | Menu leaves Track/Clip/Window ▸ ARA still missing |
| Crash isolation | in-process (DSP on HDX) | in-process | Out-of-process hosting would beat Pro Tools |
| Plugin delay reporting changes on the fly | ✅ | 🟡 | Aux insert latency bug #103 (PR #133). Offline renders follow a latency a hosted plugin finds once it runs (CLAP restart, VST3 and Audio Units asked between blocks, #1287). Realtime playback follows built-ins, VST3 plugins and Audio Units (asked on the main thread every UI frame, or ten times a second behind another window, so also a VST3 plugin that announces it late or never), and CLAP plugins, which get the restart they ask for while they play (silent for that moment) |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2027-01-02 | minor | Dynamics: the Compressor has a high and a low side-chain filter, each a cut or a band, with Listen; older sessions keep their low cut |
| 2027-01-01 | minor | Channel Strip: its own EQ, gate and compressor sound, with the EQ in front, in older sessions too |
| 2027-01-01 | minor | Dynamics: the Compressor, the Channel Strip and clip effects time attack and release by the level, in older sessions too; wider knee and release and other starting settings in the Compressor |
| 2027-01-01 | minor | Reverb: one Reverb (`reverb`) with seven types in three sizes and a window of its own; Room and Plate Reverb stay as they are; 32 processors + 4 instruments |
| 2026-12-31 | minor | Reverb: the Convolution Reverb plays true-stereo impulse responses, from a four-channel file or a set of four mono files (#2648) |
| 2026-12-31 | trivial | The IR Reverb is called Convolution Reverb; its id stays `ir_reverb`, so sessions and presets open as before |
| 2026-12-31 | trivial | IR Reverb: Low Cut and High Cut filter the reverb and leave the dry track as it is; both are off at the ends of their ranges, so sessions sound as before |
| 2026-12-30 | minor | Mod Delay has its own window: both sides next to each other, note buttons, Link and Sync, levels in and out, four skins |
| 2026-12-30 | minor | Dynamics: the De-Esser has its own window in four skins, and HF Only to turn down the highs alone or the whole sound |
| 2026-12-30 | minor | Dynamics: the Expander/Gate has its own window in four skins, look-ahead, and high and low filters with Listen on its side-chain |
| 2026-12-30 | minor | Dynamics: the Compressor has its own window, with levels in and out, gain reduction and four skins |
| 2026-12-29 | minor | macOS: offline renders wait for hosted instruments until there was no sign of loading for 1 s (20 s at most per render). A sign is data read from a disk, or 16 MB more memory in use |
| 2026-12-28 | trivial | macOS hardened-runtime entitlement: ✅, checked in the signed 0.21.0 build (#153) |
| 2026-12-27 | minor | Windows: offline renders hand VST3 plugins the messages they post to their own windows, so EZdrummer 3 is no longer silent in a bounce. They wait 250 ms for hosted instruments, or once a file was read, until none was for 1 s (20 s at most per render). That is a guess at when an instrument has loaded: on a very busy machine a bounce can still lack sounds |
| 2026-12-29 | minor | Instruments: Drum Kit (`drum_kit`), 16 pads with synthesized drum voices (#3761) |
| 2026-12-27 | minor | Harmonic: Captured Amp (`captured_amp`) plays `.nam` files (#2506) |
| 2026-12-23 | minor | Automation: controls turned in the plugin window and in VST3 and CLAP editors are recorded in Touch, Latch and Write |
| 2026-12-23 | trivial | Playback and offline renders follow an Audio Unit's latency when a setting changes it (#3301) |
| 2026-12-25 | minor | Mod Delay: left and right side on their own or linked, note values with triplet, dotted and groove, Sync to the song's tempo, polarity and gain per side |
| 2026-12-25 | trivial | AudioSuite gives built-in plugins the song's tempo and meter at the clip's start, so Auto Pan renders there what it plays as an insert |
| 2026-12-23 | trivial | IR Reverb: Previous and Next Response go through a folder of impulse responses (`mix.impulse_list`, `mix.impulse_step`); one that was only tried leaves the session. Another response while the track plays no longer lets the dry track through at a high Mix (#2647) |
| 2026-12-23 | trivial | Playback follows a VST3 plugin's latency change it never announces, and the audio thread no longer asks the plugin for it |
| 2026-12-23 | trivial | Editors: Audio Unit editors no longer close when SoundCraft is deactivated: a window macOS hides no longer counts as closed |
| 2026-12-23 | minor | Editors: embedded-only CLAP editors open in a SoundCraft window on macOS (#485), resizable like the Windows ones |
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
