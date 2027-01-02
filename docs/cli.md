# Command-line tool

`soundcraft-cli` runs SoundCraft without a window: it converts and inspects audio, runs engine
commands on a session, serves MCP, and calls a running app. Follows
[RFC-0012](https://github.com/storytold/craft-contrib/pull/18) (command-line conventions for the
Craft apps).

`soundcraft-cli --help` and `soundcraft-cli <subcommand> --help` are the source of truth for
flags, values and defaults. This page does not repeat them.

| Subcommand | What it does |
|---|---|
| `info` | Prints an audio file's format as JSON, or a `.scraft` session's summary |
| `convert` | Converts an audio file: resample, change the bit depth, normalize |
| `run` | Runs engine commands on a new, demo or saved session; can bounce, save and inspect |
| `script` | Runs a file of engine commands, one `ID JSON` per line |
| `commands` | Lists the engine commands; with `--json`, each one's details as `describe` prints them |
| `describe` | Prints one engine command's details as JSON |
| `app` | Calls a running app's control channel (see [the control protocol](control-protocol.md)) |
| `mcp` | Serves MCP on stdin and stdout (see [the MCP guide](mcp.md)) |
| `parity` | Prints the parity report as markdown |
| `plugins` | Lists the built-in plugins |

```sh
soundcraft-cli --version                 # also -V; there is no `version` subcommand
soundcraft-cli help convert              # the same as `convert --help`
soundcraft-cli info session.scraft
soundcraft-cli convert in.wav out.flac --bit-depth 16 --rate 44100
soundcraft-cli run --demo --cmd 'mix.volume={"track":"Kick","db":-6}' --bounce mix.wav
soundcraft-cli script steps.txt --demo --keep-going --save out.scraft
soundcraft-cli commands bounce
soundcraft-cli commands --json --compact
soundcraft-cli describe file.bounce_mix
```

## Render a MIDI file to WAV

Next to `song.mid`, save this line in a UTF-8 file named `render-midi.txt`.

```text
file.import_midi {"path":"song.mid"}
```

Run this command from that folder.

```sh
soundcraft-cli script render-midi.txt --bounce song.wav
```

This imports the MIDI file into a new session and uses its tempo map when present. SoundCraft
assigns its built-in Drum Synth to percussion-only tracks on MIDI channel 10 and its Subtractive
Synth to other tracks. The WAV contains the resulting session mix. With neither `--start` nor `--end`,
`--bounce` renders from the start through the end of the last clip or, if it is later, the last note. To leave time for synth
release or effects to decay, add `--start 0 --end 12.5`, replacing `12.5` with an end time in seconds
that extends far enough past the last note.

## Play and record without the window

`setup.midi_input_devices` lists the MIDI devices of this computer. `transport.record` records them
onto the record-enabled MIDI and instrument tracks, and `transport.play` plays the session through the
default audio output. Nobody can press Stop here, so both need `seconds`: how long to run.

```sh
soundcraft-cli run --cmd setup.midi_input_devices
soundcraft-cli run --cmd 'track.new={"name":"Keys","kind":"instrument","format":"stereo"}' \
  --cmd 'mix.record_arm={"value":true}' --cmd 'transport.record={"seconds":30}' --save take.scraft
soundcraft-cli run --in take.scraft --cmd 'transport.play={"seconds":30}'
```

A record-enabled audio track records the default audio input the same way, from the insertion point
or into the timeline selection. Its take goes in the `Audio Files` folder beside the session, so the
session has to be saved first, and again after the take:

```sh
soundcraft-cli run --cmd 'track.new={"name":"Voice","kind":"audio","format":"mono"}' \
  --cmd 'mix.record_arm={"value":true}' --cmd 'session.save={"path":"song.scraft"}' \
  --cmd 'transport.record={"seconds":30}' --save song.scraft
```

The take is placed by the latencies the devices report, without the app's record offset. The input
isn't heard while it records. The reply names the input (`audio_input`), and `problems` says when it
delivered only silence, which on macOS can mean that the terminal may not use the microphone. Loop
Record, pre- and post-roll, recording a bus, and audio together with MIDI need the open window.

The [MIDI input guide](midi-input.md#5-without-the-window) has the details. On Linux this uses the ALSA library; a `soundcraft-cli` built with
`--no-default-features` does without it, and without these commands.

## Commands that need the open window

The other commands that start playback or recording (`edit.play_timeline`, `transport.toggle` and so
on) fail and say they need the open window, as `window.plugin` does, and so do `transport.play` and
`transport.record` without `seconds`. `soundcraft-cli app` sends them to a running app. To render a
session without the window, use `--bounce`.

## Output and exit codes

Results go to standard output, as JSON where a program is meant to read them. `info` (on an audio
file), `describe`, `commands --json`, `app` and the `--inspect` output of `run` and `script`
pretty-print it; `--compact` prints the same JSON on one line. The result lines of `run` and
`script` (`ID: JSON`) and the `--bounce` and `--save` results are always one line each. `commands`
(without `--json`), `plugins`, `parity` and the `.scraft` summary of `info` are text. The
`enabled` and `disabled_reason` fields of `describe` and `commands --json` are worked out against
an empty session, not a session you have open. Errors go to standard error as `error: <message>`, and so do the warnings and errors SoundCraft and the plugin hosts log (`warning: <message>`, `error: <message>`), such as a plugin that fails to load.
The CLI escapes control characters and line separators in log records and in engine warnings from
`run` and `script`, so each diagnostic occupies one line. `mcp` writes only the protocol to standard
output.

| Exit code | Meaning |
|---|---|
| 0 | Success |
| 1 | The command failed (a missing file, an unknown engine command, an app that is not running) |
| 2 | Usage error |

Arguments are checked before any work starts. These are usage errors (exit 2): a flag the
subcommand does not take (`--fromat`), a flag given twice (only `--cmd` and the two automation
root flags repeat), a value of the wrong type or out of range, flags that conflict
(`--dither` with `--no-dither`, `--connect` with a root flag or `--demo`) and a missing value. A value flag
never takes the next flag as its value: write a value that starts with `-` as `--bounce=-x.wav`, or
give a file as `./-x.wav`. File names that are not valid Unicode reach the command unchanged.
The engine writes bounces and saved sessions through commands whose parameters are JSON text, so
those paths must be valid Unicode (`--bounce`, `--save`, and the `--in` session with
`--in-place`: exit 1).

An output that is one of the inputs is a usage error too, however the path is spelt (`a.wav`,
`./a.wav`, a symbolic or hard link, or `--save a`, which writes `a.scraft` unless there is a file `a`):

| Subcommand | Inputs | Outputs | `--in-place` lets an output replace |
|---|---|---|---|
| `convert` | `IN` | `OUT` | `IN` |
| `run` | `--in` | `--bounce`, `--save` | the `--in` session, by `--save` only |
| `script` | `FILE`, `--in` | `--bounce`, `--save` | the `--in` session, by `--save` only; never `FILE` |

`run` and `script` refuse to replace an existing bounce output unless you pass `--replace`
with `--bounce`. This does not allow replacing an input session, script, or session media.
On Unix filesystems that lack atomic no-replace publication (such as some FAT volumes), a completed
render is copied to an exclusively created new file. That file can be visible during the copy;
if the transfer fails, the command reports the error and the new file may be incomplete. Existing
files are never overwritten by this fallback.

`run` and `script` take `--in-place` only with `--in`. A `--bounce` naming the `--in` session, and
`--bounce` and `--save` naming one file, are refused with or without `--in-place`. With
`--in-place`, an output that is a symbolic link to the input replaces the file it links to; the
link stays. An output that is another hard link to the input is refused (exit 2), since writing it
would replace that name only and leave the input as it was: name the input itself. An existing file
that is not an input is replaced without asking.

`--save a.scraft` first writes `a.scraft.tmp` beside it, removing a leftover of that name. A script,
`--in` session or `--bounce` output with that name is refused, with or without `--in-place`.

## Environment variables

| Variable | Flag | Notes |
|---|---|---|
| `SOUNDCRAFT_CONTROL_PORT` | `app --port` (CLI), `--control` (desktop app) | A port or `host:port`, an IPv6 host in brackets (`[::1]:7979`). The desktop app takes the port of a loopback `host:port` (`127.0.0.1`, `localhost`). Its control server listens on `127.0.0.1` only, so it ignores another host from the variable, with a log warning, and starts no control server; given to `--control`, another host is a usage error |
| `SOUNDCRAFT_AUDIO_HOST` | `--audio-host` (desktop app) | An audio system id (`alsa`, `pipewire`, `jack`, `coreaudio`, `wasapi`, `asio`, `pulseaudio` on FreeBSD) or `auto`. One that this build or machine does not have (or a misspelt one) does not stop the app: it logs a warning, and the audio system chosen in Setup › Playback Engine applies, or the automatic order when none is chosen |
| `SOUNDCRAFT_CONTROL_TOKEN_FILE` | `app --token-file` | `app` and `mcp --connect` only: the token file the desktop app printed for its `--control` channel (`app --token-file` wins over it). Without either they try `control-<port>.token` in the settings folder (which `SOUNDCRAFT_CONFIG_DIR` sets) and `soundcraft-control-<port>.token` in the temp folder, newest first. A portable app keeps its file beside it, so name that file ([the control protocol](control-protocol.md#signing-in)) |

- A flag wins over its variable.
- An empty variable counts as unset.
- A bad value is a usage error that names the variable. The exception is an audio system id
  the build or machine does not have (`SOUNDCRAFT_AUDIO_HOST`, `--audio-host`): the app starts
  and falls back as the table says.
- `<subcommand> --help` lists the variable.
- The automation roots (`--automation-read-root`, `--automation-write-root`) are flags only. No
  variable grants file access.

`run` and `script` use the same settings folder for plugin preferences and the CLI's own
`cli-plugin-scan` cache. When a command requests VST3 or CLAP discovery, the CLI reuses
scan results when the bundle path and the binary's size and modification time match.
The desktop app keeps separate scan results. Neither `mcp` nor `app` uses the CLI cache.

With persistence enabled, listing plugins can use the cache. Before creating the first
instance of a plugin ID, the CLI runs one extra helper on the selected bundle to confirm
that it provides that ID and can make an instance of it without crashing, even after a
fresh scan. This includes creating an instance
to read its parameters. Later instances of the same ID in that process reuse the check.
Without persistence (including `mcp`), a plugin that crashes or hangs that helper is
refused in the same way.

A plugin that crashes the scanner or times out stays skipped across runs until one of
those values changes or you force a rescan. If the helper reports a load error or
cannot start, the next run that requests discovery retries the plugin. If you fixed a
dependency or replaced a binary without changing its size or modification time,
refresh that format's results with
`soundcraft-cli run --cmd 'engine.vst3_plugins={"rescan":true}'` or
`soundcraft-cli run --cmd 'engine.clap_plugins={"rescan":true}'`.
The rescan returns the fresh results for that call. If another scan finishes writing
later or the cache cannot be saved, the next call may still see older results.
Wait for other scans to finish, check that the settings folder is writable and
repeat the rescan. A separate limitation affects plugin paths that are not valid
Unicode. One such path can prevent saving the entire cache for that format,
even after a successful rescan.

`SOUNDCRAFT_CONFIG_DIR` selects the settings folder. An empty value or `SOUNDCRAFT_NO_PREFS=1`
disables persistence. Without an override, Stable uses the user profile or a writable
`SoundCraftData` beside the executable in portable mode. Nightly needs an explicit
`SOUNDCRAFT_CONFIG_DIR` to persist these settings.

The desktop app also reads `SOUNDCRAFT_NO_SYSTEM_FONTS`, `SOUNDCRAFT_WAYLAND` (Linux) and
`RUST_LOG` (see the [README](../README.md#logs) and [the control protocol](control-protocol.md)).
`soundcraft --help` lists them.

`SOUNDCRAFT_NO_PREFS`, `SOUNDCRAFT_NO_SYSTEM_FONTS` and `SOUNDCRAFT_WAYLAND` are on/off switches with
one rule: `1/on/true/yes` is on, `0/off/false/no` is off (any case, spaces ignored), and unset or
blank is the default (off). A value that isn't one of these spellings is ignored (the default applies).
The desktop app logs a warning that names the variable.

## Desktop app launch flags

`soundcraft [OPTIONS] [FILES]...` takes the same strict parsing and exit codes.
`soundcraft --help` lists the flags:

| Flag | Meaning |
|---|---|
| `FILES` | Sessions, audio and MIDI files to open; put `--` before a name that starts with `-` |
| `--demo` (alias `--sample`) | Start with the demo session |
| `--no-audio` | Don't open an audio device |
| `--audio-host <ID>` | The audio system for this run: the built-in one (`alsa`, `coreaudio`, `wasapi`, `pulseaudio` on FreeBSD) or one the build adds (`jack`, `pipewire`, `asio`); `auto` lifts this choice, so the one chosen in Setup › Playback Engine applies, or the automatic order when none is chosen. A named system wins over that choice; falls back to `SOUNDCRAFT_AUDIO_HOST` |
| `--no-update-check` | Don't look for an update at the start, nor say what the last one came to |
| `--control <PORT>` | Start the control server on this port (`0` picks a free port and prints it); falls back to `SOUNDCRAFT_CONTROL_PORT` |
| `--version`, `-V` | Print the version |
| `--help`, `-h` | Print the flags and the environment variables |

## Linux AppImage

For stable Linux AppImages built with this launcher, pass `--cli` as the first
argument to run the bundled command-line program. For example:

```sh
./SoundCraft.AppImage --cli --version
./SoundCraft.AppImage --cli commands bounce
```

The second command lists bounce commands without opening a window. Relative paths remain relative
to the directory from which you launched the AppImage.

## Phase 1 checks for testers

Two of the Phase 1 finish lines can't run in CI: they need the desktop app, a screen and, for the
second, an audio device. `phase1-runner` starts the app itself on a scratch settings folder (your
own settings, presets and autosaves stay untouched), drives it over the control channel
([control-protocol.md](control-protocol.md)) and prints `PASS` or `FAIL` with the readings. Its exit
status is 0 only for `PASS`. Build the app, then run a step:

```sh
cargo build --release -p soundcraft
cargo run --release -p soundcraft-cli --example phase1-runner -- --app target/release/soundcraft crash
cargo run --release -p soundcraft-cli --example phase1-runner -- --app target/release/soundcraft dropouts
```

| Step | What it does | PASS when |
|---|---|---|
| `crash` | Edits a session (two tracks, volumes, a marker), waits for the autosave, kills the app it started, starts it again on the same settings folder and asks you to click Recover | the recovered `session.inspect` (`detail: "full"`, ignoring `path`, `dirty`, `undo`, `redo` and each source's `path`, which moves into the autosave folder; the notes of MIDI clips come from `clip.inspect`) equals the one taken before the kill. What that view leaves out is not compared, for example which folder a track is in, the clips on playlists not shown, fade shapes and an instrument's settings |
| `dropouts` | Opens the output at 48 kHz and 256 samples, plays the session, calls `audio.health {reset: true}` five seconds into playback and reads it a second before the end (or after `--seconds`) | `xruns` and `late_callbacks` are both 0 and the output ran callbacks; `worst_load` and the device are printed. A run counts as `FAIL` when the output did not open at 256 frames and 48 kHz (or fell back to the silent clock), or when at the end of the reading the transport stands still, the playhead moved over 1 s less than the clock (as after a longer stop or a loop) or the output asked for less than 98% of that time's audio (as after it was opened again). A shorter stop or jump back, or a jump forward, can go unnoticed, so leave the app alone while it reads |

Both steps run on the typical test project (#2880), which the runner builds itself: 2 minutes, 10
tracks and a Master fader. `--tracks 100` builds the big one (the Master is not counted), and
`--session FILE` takes a session of your own. With more than 10 tracks, each audio track plays its own
file through three plugins (CleanQ with four bands, compressor, saturator) and sends to a reverb and a
delay, so the load is that of a real mix. The runner stops if the temp folder's disk has no room for
it: 100 tracks take about 4 GB while it runs.
The first line names the computer (processor, cores, memory, system): post it with your result.
The built project plays quietly (a Master fader at -40 dB); a session of your own plays as loud as it is.
For the packaged macOS app, `--app` is `SoundCraft.app/Contents/MacOS/SoundCraft`. Ctrl-C leaves the
scratch folder (`soundcraft-phase1…`, a few hundred MB, or about 4 GB with 100 tracks) in the temp folder, and ending only the runner
leaves the app open.
On Windows, ASIO4ALL and WASAPI can report 0 `xruns` while
callbacks run late: read `late_callbacks`, not only `xruns`. Close other audio programs first and
say which device ran in your report (`audio.health` names it). Some devices run at one buffer size
only, such as 480 samples: the run then does not count, so make another output the system's default.
Without a graphics card, drawing can take all the CPU and cause dropouts of its own: set
`LP_NUM_THREADS=1`. The runner kills only the app it started.

## Man pages and completions

The Linux `.deb` and `.rpm` packages install `man soundcraft-cli` (plus a page per subcommand, such
as `man soundcraft-cli-convert`) and completions for bash, zsh and fish. The Linux and FreeBSD
tarballs carry the same files. The pages list each flag's environment variable, as `--help` does.
The desktop app has neither.

Without a package, generate them from a source checkout:

```sh
cargo run -p soundcraft-cli --example man-and-completions -- out/
```

`out/` then holds `soundcraft-cli.bash`, `_soundcraft-cli` (zsh), `soundcraft-cli.fish`,
`soundcraft-cli.elv` (elvish), `_soundcraft-cli.ps1` (PowerShell) and the `.1` man pages. Copy
`soundcraft-cli.bash` to `~/.local/share/bash-completion/completions/soundcraft-cli`,
`soundcraft-cli.fish` into `~/.config/fish/completions/`, `_soundcraft-cli` into a directory on
zsh's `$fpath`, and read a page with `man -l out/soundcraft-cli.1`.

## RFC-0012

soundcraft-cli follows [RFC-0012](https://github.com/storytold/craft-contrib/pull/18): clap derive
types, thiserror errors, `run(args, out, err)` behind `main`, environment variables declared on
their flags, generated completions and man pages, tests that pin help and every usage error, no
output replacing an input without `--in-place`, and the ast-grep rules in `lint/ast-grep`. The shared automation flags are declared once in
`crates/automation/src/args.rs`.

Rules not followed yet:

- **JSON flag (rule 1.3).** `plugins`, `parity` and the `info` summary of a `.scraft` session
  print text and have no `--json` flag (`commands` has one). Whether such listings need one is an open question
  in the RFC itself.
- **`string-error` rule (section 3).** Its ast-grep rule is on for the CLI code and the shared flags,
  not yet for the rest of the workspace.
