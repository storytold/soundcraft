# Architecture

> **Last reviewed:** 2026-10-10 · **Last updated:** 2026-12-26 · **Change:** trivial (mix blocks follow the device callback, up to 512 samples; previously minor: winmm-midi joins L1: MIDI input on Windows; previously trivial: recordings are written to disk as they record (#84, #888); previously minor: audio file formats come from craft-audio; previously trivial: delay compensation includes the master faders' inserts (#351)) · **Target:** Avid Pro Tools Ultimate 2026.4.1

SoundCraft is a Cargo workspace of small crates with enforced layering (`cargo xtask layers`).
Nothing below the UI knows about egui, so the interface can be replaced.

The UI package pins `craft-ui` for common icon-button and track record-enable interactions, and draws the
Undo History window's steps with its List.
SoundCraft supplies each state's colors, border, radius and icon painter; selection and command
dispatch remain in the toolbar and track controls. The single-shape frame option preserves the
existing fill/border blending when controls are disabled. Specialized transport Play/Stop/Record styling,
nonlinear meters, faders, pan gestures, fonts and the live theme resolver remain local. Shared adapters read the current palette. The UI
requires Rust 1.95 or later, as does the workspace: the craft-libs crates the model and engine use declare it.

```
L0  time        midi        video               (standalone: no workspace deps)
L1  dsp         clap-host   vst3-host   au-host     (plugins; the three hosts, winmm-midi and
    winmm-midi  wasapi-host                          wasapi-host are the only crates allowed `unsafe`;
                                                     where: docs/decisions/0002; winmm-midi: Windows
                                                     MIDI input; wasapi-host: WASAPI exclusive mode)
L2  model                                       (the session document)
L3  mix                                         (the mix engine)
L4  engine      playback                        (commands, undo, I/O · audio devices)
L5  automation                                  (MCP server, control-channel client)
L6  ui-egui                                     (the user interface)
    apps: soundcraft (desktop) · soundcraft-cli · soundcraft-web (wasm)
```

Audio file formats, codecs and waveform peaks come from `craft-audio` in
[craft-libs](https://github.com/storytold/craft-libs), shared with the other Craft apps. SoundCraft
keeps only `soundcraft_model::FileFormat`, the kind of file a session records for each source.

## The document

`soundcraft_model::Session` is plain data (serde): tracks with playlists of clips, mixer state
(inserts, sends, routing, automation lanes), tempo and meter maps, memory locations, groups,
busses, and `EditState` (selection, tools, modes, view flags). Decoded audio lives in a
`SourcePool` of `Arc`s that is not serialised; cloning a session is cheap. Sessions save as
`.scraft` JSON plus an `Audio Files/` folder.

## Commands and undo

Every user action is a `CommandSpec` (id, label, menu path, shortcut, params doc, enabled, run)
registered in `crates/engine/src/cmd/`. `Engine::execute(id, params)` runs it, catches any escaped
panic, and pushes an undo snapshot (the previous `Arc<Session>`) when the document changed.
Continuous gestures use `execute_merged` so a fader drag is one undo step. Menus are built from
the incumbent's menu catalog (`crates/engine/catalog/menus.txt`); a menu item lights up when a
command has the same menu path and label (or an alias maps it), which also drives the parity
report.

## Audio

`soundcraft_mix::MixEngine::render(session, pos, frames, out)` renders one block: clips (gain,
fades, clip effects) → trim → inserts → pre-fader sends → fader/mute (automation, VCA, trim
automation) → post-fader sends → pan → busses → aux inputs → master faders. Independent strips
process in parallel (in a bounce, a strip whose hosted plugin gets knob changes stays on the calling thread, as some plugins take them only there); plugin delay compensation aligns every path, the master faders' inserts included, except a monitored input,
which is heard without waiting for the slowest track (as Pro Tools suspends compensation on it), though heard once on a
path that shares the main mix's channels; the return of an aux it feeds comes later by the slowest aux return's latency. The same engine renders
bounces offline (`RangeRender`, streamed to the file block by block) and realtime playback
(`soundcraft_playback::Player`, which owns it on the audio thread and receives new session
snapshots through a channel).

Device I/O is the input and output device chosen in the Playback Engine (the system's defaults until
then), opened as two separate cpal streams. A mix block is as long as the device callback needs, 512
samples at most (a longer callback takes several), and the mix resamples to the device rate when they
differ. ASIO is an opt-in build feature (see [`hardware-parity.md`](hardware-parity.md)).
Long PCM WAV and AIFF sources at the session's
rate play from disk, a few blocks at a time in memory, and other long files are converted to one
as they are imported; other sources (short ones, movie soundtracks, links to files that can't
play as they are) are decoded whole into the `SourcePool`. Recordings are
written to disk as they record, a long take going on in a new file.

Files played from disk (`crates/mix/src/stream.rs`) share one memory limit for the whole app:
about an eighth of the computer's memory (2 GB with 16 GB) unless `setup.disk_cache` or
*Setup › Playback Engine* says otherwise. That starting size is one the menu offers, from 256 MB
to 32 GB, goes by what a Linux cgroup (a container, a systemd scope or slice) lets the app use,
and is 1 GB when the system doesn't say how much memory there is. When the limit is full, blocks
nothing plays go first, then the read-ahead furthest from playing. The block a clip plays and the
next one are always read, even over the limit, for up to eight clips of one file playing at once
(a ninth at another place in the file is not followed, so its block may not be there). A bounce
reads the block it renders from in the same way, so the memory in use can pass the limit by the
blocks being played or bounced at that moment. The waveform overviews are not counted.

`soundcraft-video` holds our own H.264, ProRes and Motion JPEG decoders and the ISO-BMFF demuxer
for the video track. Hosted plugins (`clap-host`, `vst3-host`, `au-host`) are scanned, created and
destroyed off the audio thread; only `process` runs on it.

The cpal callbacks mark their thread (`soundcraft_playback::mark_audio_thread`). Code that may run
there can ask `on_audio_thread()` before doing anything that blocks; the desktop app's logger does,
so a `log::` record from the audio thread (a stream error, a full synth event queue, a hosted
plugin's failed `process`, a CLAP plugin's own log call) is kept without waiting and written later
by the UI thread (see README › Logs).

## Agent control

The desktop app's control channel (JSON lines over TCP) exposes engine commands, inspection,
synthetic input and screenshots; `soundcraft-cli mcp` wraps either a headless engine or a running
app as an MCP server. See `control-protocol.md` and `mcp.md`.

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-03 | minor | `winmm-midi` joins L1: MIDI input on Windows, with WinMM calls of its own (#1890) |
| 2026-11-30 | minor | Added wasapi-host (WASAPI exclusive mode, #1942) to the layer diagram |
| 2026-11-11 | minor | `audio-io` left the layer diagram: audio file formats come from `craft-audio` in craft-libs |
| 2026-10-30 | trivial | Device I/O: recordings are written to disk as they record (#84), long takes in several files (#888) |
| 2026-10-13 | trivial | delay compensation includes the master faders' inserts (#351) |
| 2026-10-10 | minor | Added video, vst3-host and au-host to the layer diagram; documented device I/O limits and in-memory media |
| 2026-10-05 | major | First architecture overview |
