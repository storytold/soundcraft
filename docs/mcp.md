# MCP server

SoundCraft speaks the [Model Context Protocol](https://modelcontextprotocol.io) over stdio, so
agents can make music with it. The server is the `mcp` subcommand of
`soundcraft-cli`, which [docs/cli.md](cli.md) describes.

## Setting it up

Install the CLI, so `soundcraft-cli` is on your `PATH` (Cargo puts it in `~/.cargo/bin`):

```sh
cargo install --path apps/soundcraft-cli --locked
```

Or build it with `cargo build --release -p soundcraft-cli` and use the absolute path of
`target/release/soundcraft-cli` as the command below; a client can't find a bare name that isn't
on its `PATH`.

You don't run the server in a terminal: your agent tool's MCP client starts it and talks to it
over stdio. There are two setups.

### In the open SoundCraft window

The agent works in the SoundCraft window you have open: it sees and changes the session you are
working on, and the window's tools (`screenshot`, `click`, `key`, ...) work.

1. Let agents in: in SoundCraft, open *Settings › AI Agents*, turn on *Let AI agents use this window* (off by
   default) and leave *Allow Agent Control* on. The window starts serving agents at once, on a
   loopback port only (the *Control Port*; 0, the default, picks a free one), with a token readable
   only by your user account (on Linux and macOS a file of mode `0600`; on Windows a file whose
   access list names only your account and SYSTEM, and a token file other accounts may read is
   refused), and writes where in its settings folder (`agent-connection.json`).
   Turning *Let AI agents use this window* or *Allow Agent Control* off stops serving at once,
   also when the choice can't be saved; the message then says that it doesn't last across a restart. The
   choice is saved as `connectAgents` in `agents.json`; a file without it (also one saved before
   the setting existed, whatever Control Port it names) leaves it off. Where the suite's `AI-MCP`
   flag is on, the ArtCraft Launcher's *Settings › AI agents* switch lets agents in instead, and
   *Let AI agents use this window* isn't shown: a Control Port alone lets nothing in.
2. Register plain `soundcraft-cli mcp`, by absolute path, with no other arguments:

   ```json
   {"mcpServers": {"soundcraft": {"command": "/absolute/path/to/soundcraft-cli", "args": ["mcp"]}}}
   ```

   For Claude Code: `claude mcp add soundcraft -- /absolute/path/to/soundcraft-cli mcp`.

The server looks for the window before every tool call: it reads `agent-connection.json` and signs
in with the token, so the client configuration holds no port and no token, and SoundCraft may be
restarted while the client stays connected. A session that started headless (its first call came
while agents weren't let in, or SoundCraft was set to work headless while closed) stays headless,
so the documents don't move under the agent: restart the MCP session in your client to reach the
window after letting agents in.

In the window an agent's files stay inside the agent folders: the folders saved in `agents.json`
(`readRoot`, `writeRoot`; shown on *Settings › AI Agents* where the suite's `AI-MCP` flag is
on), or `Documents/ArtCraft/Agents/SoundCraft` for one left empty. Every file a command reads or
writes, what its queued input runs and a screenshot path go through the same checks as the
automation roots [below](#confining-file-access), and nothing is written in SoundCraft's settings
folder. An agent can't change the agent settings, the person's keyboard shortcuts or their sets of
them (nor by input it sends to their dialogs; it can't close the shortcuts dialog over changes the person made there either), or patch UI state with `ui.set`, since UI paths can affect later file reads outside the agent folders. Unlike the separate read and write roots, the
write folder is readable too: an agent may open files already in it even when they lie outside the
read folder.

An agent can stop a take but not throw it away: `transport.cancel_take` is only for the person, and
`transport.stop` keeps the take.

While SoundCraft is closed and agents are let in, a call follows the saved *When SoundCraft is
closed* choice (`whenAppClosed`, start SoundCraft by default) unless `--when-closed` overrides it:
`launch` starts SoundCraft and waits for it, `headless` works without a window in the agent
folders, and `error` answers that SoundCraft isn't running. A call can start SoundCraft only when
the `soundcraft` app sits beside `soundcraft-cli`; the CLI install above doesn't put it there, so
install both (`cargo install --path apps/soundcraft --locked` as well, or build both with
`cargo build --release -p soundcraft -p soundcraft-cli`), or open SoundCraft yourself, or the call
answers that SoundCraft isn't running and this install can't start it.

With agents not let in (the setting or *Allow Agent Control* off, or turned off while a session
runs), the window stops serving and plain `mcp` works headless with no file confinement, as it
always did: a running MCP session keeps going there. To stop agents entirely, remove or disable
the `soundcraft` server in your MCP client.

### Headless, confined to folders

The server runs the SoundCraft engine in its own process (no window, no audio device). Add it to
the client's config with a folder it may read and a folder it may write:

```json
{"mcpServers": {"soundcraft": {"command": "soundcraft-cli",
  "args": ["mcp", "--automation-read-root", "/work/project", "--automation-write-root", "/work/project/out"]}}}
```

The client then starts
`soundcraft-cli mcp --automation-read-root /work/project --automation-write-root /work/project/out`,
which keeps the agent's files to those folders: every file a command opens or imports must lie
inside a read root, every file it saves or bounces inside a write root
([below](#confining-file-access)). The root flags always mean headless, even while a SoundCraft
window lets agents in. Add `--demo` to start from the demo session.

Other forms the client can start:

```sh
soundcraft-cli mcp --headless         # the headless engine, files not confined
soundcraft-cli mcp --demo             # headless, starting from the demo session, files not confined
```

`mcp --connect PORT` still works for one release and prints that it is deprecated: it talks to a
`soundcraft --control` channel, which signs in with that run's token but isn't confined: no agent folders, and no
promise that files stay on this computer's disks ([the control protocol](control-protocol.md#what-the-token-does-and-what-it-doesnt)). Use the open-window setup
above instead.

## Confining file access

For example, with several roots (the arguments the client starts the server with):

```sh
soundcraft-cli mcp --automation-read-root /work/project --automation-read-root /work/shared-samples \
  --automation-write-root /work/project/out --automation-write-root /tmp/scratch
```

The two flags (VectorCraft and the other Craft apps take the same ones, so one client config
works across the suite) keep the agent to the folders you give it:

- Every file a command reads must lie inside a **read root**: `open_session`, `session.open`,
  `new_session` and `session.new` with a saved template's path, `import_audio` and
  `file.import_audio`, `file.import_midi`, `file.import_video`, `file.import_clip_groups`,
  `file.import_session_data`, `track.load_preset`, `mix.sampler_load`,
  `mix.impulse_load`, `mix.impulse_step` and `mix.load_plugin_preset`. The media a session
  file names is read too, so an opened session whose audio paths lead outside the read roots loads
  without that audio and lists it under `missing`.
  `media.configure` takes only Media Folders inside a read root, and its `record_to` inside a write
  root. `session.templates` and `mix.impulse_list` list only a folder inside a read root. `track.save_preset` writes, and
  may also read the file of a sampler's sample or a Convolution Reverb's impulse response to record its
  identity at the file's own rate. An identity SoundCraft already has for that audio is recorded
  without reading the file again, wherever the file is. Where it would have to read a file outside
  the read roots, the preset is saved without the identity, and finds that audio only in a session
  at the rate it was saved at.
- Every file a command writes must lie inside a **write root**: `save_session`, `session.save`,
  `session.save_as`, `session.save_copy`, `session.save_template`, `bounce_mix` and
  `file.bounce_mix`, `file.bounce_stems`, `file.export_clips`, `file.export_midi`,
  `file.export_session_text`, `file.export_selected_tracks_as_session`, `file.export_sibelius`,
  `file.send_to_sibelius`, `file.print_score`, `file.export_clip_groups`, `track.save_preset`
  the record folder `setup.disk_allocation` sets and the Media Folder `file.import_audio` copies to, together with what a session save writes beside the session file
  (`Audio Files/`, `Backups/`) and its temporary file. A score command given no `path` writes to
  the temp folder, which is outside the write roots unless you made it one, so it is refused.
- `file.export_midi`, `file.export_session_text`, `file.export_sibelius`, `file.send_to_sibelius`,
  `file.print_score`, `file.export_clip_groups` and `track.save_preset` won't write over an existing
  file unless `replace` is true, just as the commands that save a session don't. A clip group's audio
  never replaces other audio: it gets a new name. In a write root that is no read root, the audio
  already there isn't compared, so each export of the same group adds another numbered WAV.
  A score command given no `path` writes over its last file.
- Each flag may be given more than once (#874): a path inside any of the read roots may be read,
  one inside any of the write roots written, so one session can read a project folder and a shared
  samples folder, or write to an output folder and a scratch folder, without widening a root to
  their common parent. A folder given twice counts once.
- Read and write access are separate. Give the same folder to both flags for both; a kind left out grants
  none of its access (with only `--automation-read-root`, nothing can be written to disk). Without
  either flag nothing changes.
- A path is made absolute against the server's working directory, then its links are followed: a
  file (or folder) link that leads out of a root is outside it. For a file that doesn't exist yet,
  its nearest existing folder's links are followed and the rest must be plain names, so `..` below a
  folder that doesn't exist is refused, as is a link that leads nowhere (writing through it would
  create its target). The result is compared with the root by whole folder names: `/work2/x` is not
  inside `/work`. Links are resolved first, so on Windows a differently cased spelling of a folder
  that is the same folder lands inside its root, while on a case-sensitive directory two folders
  that differ only in case stay apart. On Windows device names (`CON`, `NUL`, `COM1`...) are refused.
  A network path (`\\server\share\...`, `\\?\UNC\...`, WebDAV's `\\host@SSL\share\...`), a device path (`\\.\...`) or a
  verbatim path that isn't a disk (a volume by its `\\?\Volume{…}` name is local) is refused by its name before anything looks it up, since looking it up would
  contact that host, unless a root is on the same server and share (or the same verbatim prefix). A link whose
  target is one of those is refused from the link's text, before it is followed. On Windows a name that ends in a period or a space, in a path or as a link's target, is refused too, since Windows trims it where it looks a name up. The check and the open are two steps on a name, so a link put in place between them is not seen: this is a known residual risk of path-based confinement, and closing it means opening every folder by a handle and working relative to it. Until then, keep a host from being contacted at all: block outbound SMB (TCP 445) and WebDAV from the machine or account that runs the server, and set the Windows policy "Restrict NTLM: Outgoing NTLM traffic to remote servers" to deny, so no credentials leave even if a link is swapped in time.
- A refused path is an ordinary tool error the agent can read and correct, for example
  `automation path rejected: outside the write root /work/project/out: /etc/x.wav` (with several,
  `outside the write roots /work/project/out, /tmp/scratch: ...`) or
  `automation filesystem access is not granted: write authority is absent: /work/project/out/x.wav`.
  A refused save path is reported as refused, never as "already exists".
- The roots must be existing folders; a missing one stops the server with an error. Each flag takes
  one folder per use (`--flag <dir>` or `--flag=<dir>`) and may be used again for more, and a
  misspelled `--automation-...` flag is an error rather than an unconfined server.

The flags confine the in-process server (and make plain `mcp` headless), so
`--connect` together with them is an error: the server would otherwise talk to an app that isn't
confined. A running app started with `soundcraft --control` is not confined. `--demo` is the
operator's own choice and is built before the roots apply.

Playback and bounce need no check of their own. A file is checked when its audio enters the session
(import, open, sampler load). Short audio is decoded then, and a long file that plays from disk is
kept open, so rendering opens no other file afterwards. Movies are
the exception: a session only references them by path and the desktop app decodes pictures from
that file, but the headless server never does, and the movie's path is checked when it is imported
and when a session naming it is opened.

What the roots do not cover: commands that take no path still read and change the open session,
and `inspect_session` returns it. Plug-in discovery scans the standard plug-in folders and loads
plug-in binaries, which are fixed locations and native code, not agent paths. The standard folders
include every folder listed in the `CLAP_PATH` and `VST3_PATH` environment variables of the process
that runs the server: those are scanned, and their plug-ins loaded, wherever they are, roots or
not, so check what the server's environment sets them to before handing it to an agent. Folders
added with `plugins.add_folder` are the desktop user's choice: an agent can't add one, because
scanning it would load its plug-in files as native code that the roots don't bind (a standard
folder can't be added either, being searched already). An agent's scan walks a saved folder, and
loads each plug-in file in it, only where its read roots allow (links followed), so a link inside
an allowed folder can't reach a binary outside them.
A take is written on
a thread of its own, so where it goes is checked before the recording starts. Anything that reads or writes a path goes through one place in the
engine (`io::read_file`, `io::write_file` and the helpers beside them in `crates/engine/src/io.rs`);
a test keeps the rest of the engine from touching the file system on its own.

The checks hold for every thread of the server process. A path is checked, then opened: another
program that swaps a link in between can still win that race, so the roots keep an agent to the
files it was given rather than guarding against other software on the computer.

## Unsaved work

A headless session is autosaved after every change, on a thread of its own. Saving it,
or replacing it with `session.new`, `session.open`, `session.close` or `session.revert`, drops the
autosave (recovered work keeps it until it is saved). When the server is killed, crashes, or its
client disconnects with changes unsaved, the autosave stays, and the next session can recover it:

- `session.recovery.list` finds the unsaved work and deletes nothing. `session_file_newer` marks work
  whose session file was saved after it; the window deletes such work when it starts. Work a running
  SoundCraft holds isn't listed. `searched` names the folders looked in, `not_searched` why one
  couldn't be.
- `session.recovery.open {dir}` opens it, unsaved. It is refused while the open session has unsaved
  changes, unless `replace: true`. `path` is null when the session file may have changed since: save
  it as a new session. The recovery folder goes once everything in it was found and is autosaved
  again; otherwise it stays (`removed: false`), and so does one opened by `soundcraft-cli run`. Files
  that couldn't be deleted then go when a later session ends. Until the recovered work is saved,
  replacing it with another session keeps its autosave, so it can be recovered again. When the
  recovered work couldn't be autosaved, the answer's `autosave_error` says why.
- `session.recovery.discard {dir}` deletes it for good.

Without automation roots the autosaves are in the app's own `Autosave` folder, so the window offers a
headless session's unsaved work when it starts, and the commands find the window's. There is no such
folder, and no autosave, with `SOUNDCRAFT_NO_PREFS`, or for a Nightly `soundcraft-cli` without
`SOUNDCRAFT_CONFIG_DIR`. With roots the autosaves are in a `SoundCraft Autosave` folder in a write
root, one that is also inside a read root when there is one; otherwise the work is kept, but the
session can't read it back. That folder goes when nothing is in it.

When an autosave fails, it is tried again by itself (after five seconds, then less and less often, up to
every two minutes), with later calls (every two seconds at most) and when the session ends, and
`autosave_error` says why until a later call sees it written, in `session.recovery.list` and in `inspect_session`. `autosaving` is false
when there is nowhere to write. `soundcraft-cli run` and `script` don't autosave.

In the open window the commands do what its recovery question does, and the status line reports
failures. An agent in the window is kept to the agent folders there too: it can recover work agents
left in them, but the window's own unsaved work is for the person at the window.

## Tools

| Tool | Purpose |
|---|---|
| `list_commands` | Discover every command (id, label, menu path, shortcut, params doc, enabled). |
| `execute` | Run one command with JSON params. |
| `batch` | Run up to 1000 commands in order (`keep_going` optional). Larger batches return `isError: true` before executing any command. Any failed call makes the tool result `isError: true`; with `keep_going` the remaining calls still run and every result is listed. |
| `inspect_session` | Verify work: tracks, clips, mixer, plugins, sends, automation, markers, selection; each `sources[]` entry includes `loaded` (audio in the pool) and `streamed` (plays from disk), with its memory use and missed samples, or why it is held in memory (`in_memory`). `session.audio_health` adds them up under `streaming`. |
| `new_session`, `open_session`, `save_session` | Session files (`.scraft`, audio in `Audio Files/`). `new_session` starts blank, from the demo, or from a saved template's path (its tracks, routing and settings, no clips, at its own sample rate), and refuses to replace a dirty open session unless `replace` is true. `open_session` returns `missing`: the media files that could not be loaded, or that hold less audio than the session saved for them (empty when nothing is missing), and refuses to replace a dirty open session unless `replace` is true. `save_session` won't save over another existing file, or over the session's own file when that was changed outside this session, unless `replace` is true. |
| `import_audio` | WAV, AIFF, FLAC, MP3, OGG, AAC/M4A, ALAC, CAF onto a new or existing track. Takes either `path` or `paths` (a list), not both; `at`; `track`; `new_tracks`; `link` (play the files from where they are instead of copying them); and `media_folder` (copy them into that Media Folder instead of the session). By default each file goes onto a new track of its own; `new_tracks: false` uses the selected audio track unless `track` is given. An existing track accepts one file, so several files with `track` or `new_tracks: false` are refused. |
| `bounce_mix` | Render to WAV/AIFF/FLAC; returns peak dBFS and integrated LUFS. `normalize` peaks at -0.1 dBFS; `target_lufs` (with `true_peak_ceiling_db`, default -1) normalizes the loudness instead, and the true peak never ends over that ceiling (audio too short, quiet or silent to measure is not normalized, only lowered to the ceiling when it is over it), and gives a `warning` when the ceiling kept it short of the target, when the written file still measures off target, or when the audio is silent, too short or too quiet to measure. A plugin that puts out invalid audio is left out from there on: the `warning` says so and `failed_plugins` lists each with its `plugin` and `track`. Audio whose file is missing is left out too: the `warning` says so and `missing_audio` lists each file with its `audio` name and `track`. `missing_plugins` does so for plugins that could not be loaded, with the `reason`. |
| `parity` | Feature-parity report. |
| `agent_folders` | The folders this session may open and save files in (`read_folder`, `write_folder`), or that it isn't confined. |
| `tour_targets`, `tour_show`, `tour_state` | The open window only. Show the person around: point at one element at a time, explain it on a card beside it, and read whether they went on, went back, stopped or asked something. |
| `screenshot`, `ui_inspect`, `ui_set`, `menu_invoke`, `click`, `drag`, `key` | The open window only (plain `mcp` while SoundCraft lets agents in); the headless server has none. A screenshot without `path` comes back in the reply. |

Resources: `soundcraft://session` (full session JSON), `soundcraft://commands`.

`file.import_midi` (through `execute`) applies the file's tempo and meter changes to the session by
default; pass `tempo_map: false` to keep the session's. Its result's `tempo_map_changed` says whether
the session's tempo or meter map was replaced. The tempo and meter changes land at the file's own
positions, counted from the start of the session, whatever `at` is; only the clips move to `at`.

Use `execute` with `{"command":"event.add_key_change","params":{"key":"A minor","at":48000}}`
to set or replace a key signature at a position. Both detail levels of `inspect_session` return
`key_signatures`, with each entry's `at` position in samples and its `key` name.

## Conventions

- Programmatic calls never open dialogs; empty params act on the current selection.
- Headless, `transport.play` plays and `transport.record` records MIDI for the `seconds` given, and
  the call returns when they are over ([midi-input.md](midi-input.md#5-without-the-window)). On a
  record-enabled audio track `transport.record` records the default audio input, once the session was
  saved ([cli.md](cli.md#play-and-record-without-the-window)). With automation roots the take's folder
  must lie inside a write root and a read root, as the take is read back to be placed. Without
  `seconds` they fail and say they need the open window, as the other commands that start playback or
  recording do. `bounce_mix` renders without it.
- Positions: samples, `{"seconds": x}`, or `"bars_beats:5|1|000"`-style strings.
- Tracks by name or id; clips by id. `tracks` and `clips` take a list, also for a single one; `track` and `clip` take one. A value of another type is refused: it never means the selection. `null` for `tracks`, `clips` or `clip` is the same as leaving it out. The command then acts on the selection, unless it has a default of its own: `mix.insert` takes the first selected track, `track.group_modify` keeps the group's members and `file.export_midi` writes all MIDI and instrument tracks, for example. For `mix.insert` and `mix.insert_bypass`, `tracks` can also be `"selected"` or `"all"`.
- Use `mix.plugin_params` through `execute` to discover parameter ids and metadata for an insert or instrument, including hosted plugins without an editor.
- Use `mix.plugin_presets` to find the preset files of the VST3 or Audio Unit plugin in a slot, and `mix.load_plugin_preset` to load one. Both read only inside the read roots: to use the presets installed on the computer, give each of their folders as one more `--automation-read-root` (on macOS `~/Library/Audio/Presets` for your own and `/Library/Audio/Presets` for shared ones); the list says which folders it skipped. With `factory: true` the list gives the presets an Audio Unit carries itself, and `mix.load_plugin_preset` loads one by its `factory` number; these need no folders. CLAP presets aren't supported yet. For the built-in Captured Amp (`captured_amp`) the same two commands list and load `.nam` files.
- `mix.insert`, `mix.insert_param`, `mix.insert_params`, `mix.instrument` and `mix.instrument_param` accept a parameter value as a number or as text. A number is the stored value (`value` in `mix.plugin_params`). Text is read in the units `display` shows: a Toggle/Choice label, a hosted plugin's own text (e.g. `"29"` for 29 ms on a plugin that stores 0.028), or a built-in's display (e.g. `"-3 dB"`, `"1.2 kHz"`). Text that needs the plugin's own parsing uses the live instance when the app has that plugin loaded in the slot, and otherwise (CLI, MCP without the app) instantiates it temporarily; the desktop app, and an MCP connection to it (`soundcraft-cli mcp --connect`), never loads a plugin just to read text and refuses it until the plugin runs in the slot (right after an insert it does not yet; a number always works).
- A parameter key on those commands, and on `automation.set_point`, `automation.write_range`, `automation.clear`, `automation.write_to_current` and `edit.paste_to_current_automation`, may be an id, a number, or a name (case-insensitive; ids win), at most 200 characters. In a `params` object a numeric id is a string key, e.g. `"1575"`; JSON keys are strings. The session stores the id. An automation slot that is empty, or holds a plugin whose parameters aren't known here (not installed), keeps the key as given (case and inner spacing kept). `automation.clear` also removes a lane left behind by a replaced plugin when the key is its exact stored id.
- Every command is undoable through `edit.undo` unless it is a query or a view setting.

The acceptance test `crates/automation/tests/it/agent_tasks.rs` drives a realistic session end to end
through MCP only (mixing, plugins, routing, editing with undo, markers, tempo, automation, bounce,
save and reopen).

### MIDI note timing

The CLI and MCP use the same `midi.note_add` command. Its explicit
`start_ticks` and `length_ticks` values are musical ticks, with 960 ticks
per quarter note. At 120 BPM, one second spans 1920 ticks. At 60 BPM, it
spans 960 ticks. Convert seconds using the session tempo, accounting for
tempo changes when scheduling across them. For example, at a constant
120 BPM, `start_ticks: 11520` places a note six seconds into a clip.
