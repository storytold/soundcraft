# Technical guide

For building, scripting and changing Orion-Studio. The [README](../README.md) presents the app (in French).

## Getting started

Build from source with Rust 1.95 or later:

```sh
git clone https://github.com/declic29/ORION-STUDIO
cd ORION-STUDIO
cargo run --release -p soundcraft -- --demo     # opens the demo song
```

Linux needs the ALSA headers (`libasound2-dev` on Debian/Ubuntu, `alsa-lib-devel` on Fedora).

The web build:

```sh
cd apps/soundcraft-web && trunk serve --release   # then open http://127.0.0.1:8080
```

Useful shortcuts: <kbd>Space</kbd> play/stop, <kbd>⌘</kbd><kbd>=</kbd> Mix/Edit,
<kbd>F1</kbd>–<kbd>F4</kbd> edit modes, <kbd>F5</kbd>–<kbd>F9</kbd> tools, <kbd>⌘</kbd><kbd>6</kbd> Pencil, <kbd>⌘</kbd><kbd>E</kbd>
separate, <kbd>⌘</kbd><kbd>D</kbd> duplicate, <kbd>Enter</kbd> new marker, <kbd>⌘</kbd><kbd>⇧</kbd><kbd>N</kbd>
new tracks. **Setup › Keyboard Shortcuts** lists every command and changes its keys: choose a
command's keys, then press the new ones.

In **New Tracks**, each row has its own count, format, type, Samples/Ticks timebase and name.
Use **+** to add a row below or **−** to remove it; **Create** makes all rows in order, with one
Undo step (up to 128 tracks per creation). The last row stays available. The dropdown widths
fit their longest option and remain fixed when the selection changes.

On macOS, **⌘←/→** changes the active row's format, **⌘↑/↓** its type (also with **⌃**),
and **⌥⌘↑/↓** its timebase. **⇧⌃⌘↓/↑** adds/removes the active row, also with **⌥**;
**⇧⌘↓/↑** works too. Windows/Linux use **Ctrl** for **⌘**. The active row follows the
field you click. A new row starts with its count focused and selected; Enter creates and Escape cancels.

### Render a MIDI file to WAV

1. Start with an empty session. Choose **File › Import › MIDI…** and open your `.mid` file.
   Orion-Studio creates instrument tracks with built-in synths. Play the session to check the sound.
2. To capture a synth's release or an effect tail, use the **Selector** tool in the Edit window to
   drag a time selection from the start to a point past the last note, leaving enough time for the
   sound to decay. Without a time selection, the bounce ends with the session content.
3. Choose **File › Bounce Mix…**, choose the output file with **Browse…**, then check that the format
   is **WAV** and click **Bounce**.

For use without the app window, see the [command-line example](cli.md#render-a-midi-file-to-wav).

### MIDI keyboards

Plug a keyboard in, record-enable an instrument track (its **R** button) and play: the keyboard
is heard through the track's instrument, and a record pass turns what you play into a MIDI clip.
**Setup › Playback Engine…** lists the MIDI devices with a switch each (**Setup › MIDI › MIDI
Input Devices…** opens the same window), and a track's input selector chooses a device and a
channel. Tried on Linux so far; on macOS and Windows it builds but has not been tried with a
device, and there is no MIDI input on FreeBSD or the web. The guide is
[docs/midi-input.md](midi-input.md).

### Logs

The desktop app writes its `log` records to standard error and to `logs/soundcraft.log` in the
settings directory, beside `ui.json`, `Autosave/` and `Presets/` (Linux `~/.config/orion-studio/logs/`,
or `$XDG_CONFIG_HOME/orion-studio/logs/`; macOS `~/Library/Application Support/Orion-Studio/logs/`;
Windows `%APPDATA%\Orion-Studio\logs\`). A start from a desktop menu or the Dock has no terminal, so
this file is what to attach to a bug report: the engine's panic report, audio devices that failed to
open or broke, plugins that refused their stored state, CLAP plugins' own messages and files that
failed to open land there. Each launch moves the previous log to `soundcraft.1.log` (and that one to
`soundcraft.2.log`), so the log of a run that crashed survives the next start. The file stops
growing at 16 MiB. `--version` writes no file, and runs with `SOUNDCRAFT_NO_PREFS` log to standard
error only.

| Variable | Effect |
|---|---|
| `RUST_LOG` | Log levels for standard error and the log file. Default: `info` for Orion-Studio's own crates, `warn` for everything else. env_logger-style directives replace that, e.g. `RUST_LOG=debug`, `RUST_LOG=warn,soundcraft_mix=trace` or `RUST_LOG=info,wgpu_core=warn`; a directive ending in `*` covers every target starting with it (`soundcraft*=debug`). |
| `SOUNDCRAFT_NO_PREFS` | `1`: no preferences read or written and no log file (agents' test runs). |

The realtime audio thread never writes a record itself: the logger keeps the first one it logs
(without waiting or allocating), counts the rest, and the UI thread writes them. The logger is
`apps/soundcraft/src/logging.rs`. The web app logs to the browser console instead.

## For scripts

Everything you can click is also a command with an id and JSON parameters, and the same commands
are reachable from the menus, the keyboard, the command line and a JSON control channel. Programmatic calls never open dialogs, and
`session.inspect` returns the session's current state (tracks, clips, mixer, markers) and the
last undo and redo step labels, so a script can check its own work by comparing inspections from
before and after.

```sh
# Headless: load the demo, turn the kick down, add an EQ, bounce.
soundcraft-cli run --demo \
  --cmd 'mix.volume={"track":"Kick","db":-6}' \
  --cmd 'mix.insert={"track":"Bass","plugin":"eq_7band"}' \
  --bounce mix.wav

# Drive the running app.
soundcraft --demo --control 7801 &
soundcraft-cli app --port 7801 transport.play
soundcraft-cli app --port 7801 ui.screenshot '{"path":"shot.png"}'
```

See [`docs/cli.md`](cli.md) for the command-line tool (subcommands, exit codes, environment
variables, man pages and completions), [`docs/control-protocol.md`](control-protocol.md). `soundcraft-cli commands` lists every command (`--json` for each
one's parameters and details, as JSON).

Open **Orion-Studio › Session Audio Health** to check loaded audio availability, sample-rate
mismatches, clip source bounds and clips whose track plays only some of their channels, across all
playlists, including alternate takes. The report offers a refresh button and suggests how to
resolve each issue. Scripts can obtain the same JSON report with
`soundcraft-cli run --demo --cmd 'session.audio_health={}'`. This checks loaded media, not files on
disk, signal levels, plugins or routing.

## How it's built

Orion-Studio is a Cargo workspace of small crates with strict layering: nothing below the UI knows
about egui, so the interface could be swapped for another one.

| Crate | What it does |
|---|---|
| `soundcraft-time` | Compatibility re-export of `craft-time`'s Orion-Studio sample-index API |
| `soundcraft-midi` | Standard MIDI Files and MIDI operations |
| `soundcraft-dsp` | Plugins, offline processing, meters, loudness, FFT |
| `soundcraft-model` | Compatibility re-export of `craft-scraft-format`'s schema, validation and JSON API |
| `soundcraft-mix` | The mix engine (realtime and offline share it) |
| `soundcraft-engine` | Commands, undo, editing, import/export, bounce |
| `soundcraft-playback` | Audio devices (CoreAudio, WASAPI, ALSA, WebAudio), MIDI input devices and recording |
| `soundcraft-automation` | control-channel client |
| `soundcraft-ui-egui` | The user interface |

The code never panics on bad input: errors are values, and a malformed file or a bad agent call
produces a message, never a crash. `cargo xtask ci` runs formatting, clippy, the tests, the asset
and layering checks and the WebAssembly build.

## Linux: realtime priority

Orion-Studio asks Linux for realtime priority for its audio threads, so other programs interrupt the
sound less. Many systems don't give it to ordinary users; the log says so then, and playback works as
usual. To allow it, put `@audio - rtprio 95` in `/etc/security/limits.d/audio.conf`, add yourself to
the `audio` group and sign in again. If the log names `RLIMIT_RTTIME` instead, your desktop limits how
long its programs may work without a pause; starting Orion-Studio from a terminal can help.

## Panels

Tracks and Groups, Clips, MIDI Editor, Memory Locations, and Undo History use movable panels. Edit and Mix retain separate arrangements; Clips and MIDI Editor belong to Edit. Transport, plug-in, and specialist utility windows retain their existing hosts. Drag a panel header to a target edge or another header. Its context menu offers Float Panel, Move Panel to Group, and Close Panel; the tab group's menu adds Float Tab Group and Close Tab Group. Existing panel toggles reopen panels at their saved location; Reset Panel Layout restores the app layout. Floating panels remain inside the current app window.
