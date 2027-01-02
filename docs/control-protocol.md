# Control protocol

SoundCraft can be driven completely by other programs: scripts, test harnesses and AI agents.
Every menu item, button, mouse gesture and keystroke maps to a **command** (or to synthetic
input), and every command is reachable from:

| Surface | How |
|---|---|
| Desktop app control channel | `soundcraft --control <port>` (`0` = pick a free port; printed as `SOUNDCRAFT_CONTROL_PORT=…`, then the run's token file as `SOUNDCRAFT_CONTROL_TOKEN_FILE=…`; see [Signing in](#signing-in)) |
| CLI against a running app | `soundcraft-cli app --port <port> <method or command id> [JSON]` (see [cli.md](cli.md)) |
| Headless CLI | `soundcraft-cli run --demo --cmd 'mix.volume={"track":"Kick","db":-6}' --bounce out.wav` |
| MCP (open window) | Let agents in (without the suite's `AI-MCP` flag, *Let AI agents use this window* and *Allow Agent Control* on *Settings › AI Agents*; with it, the ArtCraft Launcher's *Settings › AI agents* switch), then your MCP client starts plain `soundcraft-cli mcp` by absolute path: the open window, files kept to the agent folders. With agents not let in, plain `mcp` works headless without file confinement ([mcp.md](mcp.md)) |
| MCP (headless, confined) | Your MCP client starts `soundcraft-cli mcp --automation-read-root DIR --automation-write-root DIR` (installed with `cargo install --path apps/soundcraft-cli --locked`, or the built binary's absolute path): headless, files confined to those folders ([mcp.md](mcp.md)) |
| MCP (headless) | `soundcraft-cli mcp --headless [--demo]` |
| MCP (bridged to `--control`, deprecated) | `soundcraft-cli mcp --connect <port>` |

## The agents channel

While SoundCraft lets agents in (*Let AI agents use this window* on *Settings › AI Agents*; with the suite's
`AI-MCP` flag, the ArtCraft Launcher's switch instead), the open window serves a second control channel for agents
(loopback only, `agent-connection.json` in the settings folder, a challenge handshake with the
token there; requests are limited to 1 MiB). It takes the methods below, every request inside the
agent folders; `agent.folders` returns them, and `ui.agent_settings`, `ui.set`, `ui.shortcut` and
`ui.shortcut_set` are refused. `ui.set` can change paths that later UI frames read outside the agent
folders, and the last two what the person's next key press runs. `window.shortcuts` is refused while it would
close the Keyboard Shortcuts window after the person changed something there, which would undo it.
`soundcraft-cli mcp` is its only client; it is not a setup route, see [mcp.md](mcp.md) for that.

## Isolated automation profiles

Set `SOUNDCRAFT_CONFIG_DIR` to a fresh directory to isolate UI preferences, `Autosave`, `Presets`, and `logs`.
The nonempty value is used as the complete settings directory, even in portable mode (`portable.txt` beside the executable, which otherwise uses `SoundCraftData` next to it). Unset retains the normal platform paths;
an explicit empty value disables the settings directory instead of falling back to a personal profile. Save synthetic sessions to explicit scratch paths. Do not use `SOUNDCRAFT_NO_PREFS`
when testing preference persistence across restarts.

Run UI acceptance with `--no-audio`. This disables the output player; it does not disable recording
input opened by arm/monitor commands. An automated UI smoke run must never arm a track, enable input
monitoring, or start recording. Control input injects egui events; it does not establish operating-system
input delivery or screen-reader acceptance. Native screenshots use the presented viewport frame.

## Wire format

Newline-delimited JSON over TCP on `127.0.0.1`. One request per line, one reply per line:

```json
{"id": 1, "method": "engine.execute", "params": {"command": "track.new", "params": {"count": 2, "format": "Stereo"}}}
{"id": 1, "ok": true, "result": {"tracks": [12, 13]}}
```

Errors: `{"id": 1, "ok": false, "error": "bad parameters for `mix.volume`: no track named `Nope`"}`. A line that is not a JSON object with a string `method` gets one error reply, and the connection is closed.

A request that gets no reply in time (90 s with `--control`, 60 s on the agents channel) is answered with an error that starts with
`timeout`. `timeout: not run` means the request was still waiting for the app: it was dropped, will not run later, and is safe to
send again. Any other `timeout` means it had started and may still apply, so inspect the session before sending it again.

`file.bounce_stems` renders over many frames behind the bounce progress window and is answered when its last file is written.
Requests behind it wait. If it is cancelled or fails, the stems already written stay.

### Signing in

Each run of `soundcraft --control <port>` makes a new random token and keeps it in a file only
your user account can read: `control-<port>.token` in the settings folder (see
`SOUNDCRAFT_CONFIG_DIR` above), or `soundcraft-control-<port>.token` in the temp folder when the
run has no settings folder. The app prints the file's path as `SOUNDCRAFT_CONTROL_TOKEN_FILE=…`;
the token itself is never printed or logged. The token is made on the control thread of the app, so
the window doesn't wait for it: the app tries up to four times, waiting 1 s, 2 s and 4 s between
tries (the owner-only helper of a loaded Windows machine can take up to 10 s a try), so
`SOUNDCRAFT_CONTROL_PORT=…` can come about 47 s after launch. A failure that trying again can't
fix (the settings folder can't be made, or the old token file can't be replaced) ends the tries at
once. If the token can't be made, no control
server starts: the app logs the reason and prints it on one line as `SOUNDCRAFT_CONTROL_ERROR=<why>`
instead of the port. The file is removed when the app quits; one a crash left behind is replaced by
the next run on that port.

A connection must sign in before its first request. Either send the token in one line:

```json
{"id": 0, "method": "auth", "params": {"token": "<the file's content>"}}
{"id": 0, "ok": true, "result": {"authenticated": true}}
```

or use the challenge handshake, which never sends the token and lets the client check that the
app holds it before revealing anything: `auth.challenge {clientNonce}` is answered with
`{serverNonce, serverProof}`, then `auth {proof}` signs in (the same handshake as the agents
channel; `soundcraft-cli app` and `mcp --connect` use it, reading the token file themselves).
Anything else before signing in is answered `authentication required` and the connection closes,
except a line over 1 MiB, which is answered with a line-length error and the same close.
A connection has 10 seconds to sign in, with lines of at most 1 MiB until it has; after that, a
connection that sends nothing for 10 minutes is closed, without a reply line.

`soundcraft-cli app` reads the file `--token-file` names, else `SOUNDCRAFT_CONTROL_TOKEN_FILE`'s.
Without either it looks in its own settings folder and the temp folder, newest file first, and
tries the other file if the app can't prove it holds the newest one's token (a file's time can be
off after a clock change). Known limit: the CLI doesn't find the token of an app that keeps its
settings elsewhere, such as a portable app (`portable.txt` beside it, settings in
`SoundCraftData`) or one started with another `SOUNDCRAFT_CONFIG_DIR`. Pass the path the app
printed, with `--token-file` or `SOUNDCRAFT_CONTROL_TOKEN_FILE`; the CLI's error says so.

#### What the token does, and what it doesn't

The token authenticates the local operator channel: only a program that can read your account's
files can sign in and drive the app. It doesn't confine that channel or keep its files on this
computer's own disks:

- **No agent folders.** Unlike the agents channel, a signed-in `--control` client may open and save
  files anywhere your account can (`agent.folders` says `unrestricted: true`). For confined file
  access, use the agents channel or `soundcraft-cli mcp` with automation roots ([mcp.md](mcp.md)).
- **A check of how a path is written, not of where it lives.** On Windows, a path written as a path
  on another computer (`\\server\share\...`, `\\?\UNC\...`), a device path, or a path through a
  link whose own text leads to one, is refused before anything opens it (opening a network path
  connects to that computer). Redirection that Windows does without a link showing it isn't
  caught: a drive letter Windows points at a network folder (a mapped drive, or a substituted
  letter for one) is allowed, so requests can still read and write on that network folder. A link
  on the drive whose text names another computer or another share is still refused.

  Where a link can't be judged from its text, the check refuses rather than follows it: a link
  whose target can't be read, more than 40 links in a row, a link to a name Windows trims (one
  ending in a dot or a space, which a `\\?\` spelling can hold), and a folder the app isn't
  allowed to look into. A request naming such a path fails. A link whose text reads fine but whose
  target doesn't exist isn't refused by the check; reading through it then fails as file not
  found. Media an imported document names through a refused link isn't read through that link,
  though the import may still find a file of the same name in the media folder you chose.

  On macOS, Linux and FreeBSD paths aren't checked at all: a network mount is an ordinary folder
  there.

## Methods

| Method | Params | What it does |
|---|---|---|
| `engine.execute` (alias `command`) | `{command, params}` | Run a command programmatically. **Never opens a dialog**; empty params use defaults or the current selection. |
| `engine.execute` of `setup.playback_engine` / `setup.hardware` | `{device?, buffer_size?, delay_compensation?}` | In the desktop app, applies the output device and buffer size and replies with the open device (`device`, `buffer_size`, `buffer_note`, `sample_rate`, `bit_depth`, `delay_compensation`) and `applied`, true only when an audio device is open. `opening` is true while an output is still opening (a WASAPI Exclusive Apply opens on a thread of its own): the change was accepted, `applied` is not final, and the caller should ask again (`ui.audio_device` also has `opening`). |
| `engine.commands` | `{filter?}` | Every command: id, label, menu path, shortcut, params doc, enabled + reason. Includes UI-layer commands (`window.*`). |
| `engine.parity` | `{}` | Parity report against the incumbent's menu catalog. |
| `session.inspect` | `{detail?: "summary"|"full"}` | The document: tracks, clips (with times), inserts (+params when full), sends, routing, automation, markers, groups, busses, sources (`loaded` true when the audio is in the pool; `streamed` true when it plays from disk, then with `cache_bytes` and `overview_bytes` held in memory, `underrun_samples` played as silence because they were not read in time (counted per channel), `read_failures` (times an offline render asked for audio that could not be read; one unreadable block can count several times) and `playback_error`; for audio held in memory, `in_memory` holds a `code` and a `message` saying why: `short`, `plugin_sample`, `format`, `sample_rate`, `not_reopened` or `browser`), selection, zoom (`samples_per_px`, `scroll`), transport, undo and redo labels (each null when there is no step), and `autosave_error` (why a headless session's newest changes aren't autosaved; null when they are, and in the window, whose status line says it). Unsaved work a crash left behind: `session.recovery.list`, `.open` and `.discard` ([mcp.md](mcp.md#unsaved-work)). |
| `ui.inspect` | `{}` | UI state (`window`, panels, dialogs), window size, playing/position, `recording`, `record_ready`, `wait_for_note` (the option), `waiting_for_note` (Record Ready with Wait for Note on, waiting for the first MIDI event) and `record_button` (`lit` while recording, `flashing` in Record Ready, `off`), audio device, MIDI inputs (`midi_inputs`: name, enabled, open; `midi_events`: messages received so far; `midi_events_dropped`: messages a full input queue dropped), MIDI outputs (see [MIDI output](#midi-output)), `opening` (null, or the session the window is reading before it opens it: `path`, `phase` `session` then `audio`, then `save_question` while the read session waits for the person to answer about changes to the open one, `files_done` of `files` (both null outside `audio`), `progress` 0–1; `session.open.cancel` stops it. Until `opening` is null again, edits and Record (also `transport.record_ready`, and Play in Record Ready) are refused for control requests and for the input they queue, and a control request can't open another session; while the session is being read, Save and opening another session are refused too; `ui.menu.invoke` can answer while the session is still being read, `engine.execute` with `session.open` or `session.revert` answers once it is open), and `edit_layout` (timeline rect and every track row's rect, for clicking). |
| `audio.health` | `{reset?: bool}` | How the realtime audio path keeps up since the output opened (or the last reset): `health` holds `callbacks`, `xruns` (underruns the device reported; in WASAPI Exclusive mode also render passes skipped because the device had no buffer for them, `AUDCLNT_E_BUFFER_ERROR`), `late_callbacks` (callbacks that overran their buffer period; not every one is audible, and the device may report the same overrun as an xrun) and `worst_load` (slowest callback as a share of its buffer period, to 0.001; 1.0 = it overran). Also `device`, `silent`, `lost` (true once the output cannot play until it is reopened: its stream was lost, the device stopped asking for audio, or the audio engine hit an internal error; `device`, `sample_rate` and `buffer_frames` then still name what was open, and `ui.audio_device` returns the same `lost` in `device`, `setup.playback_engine` beside `applied`, which is then false), `pending` (true while the output device's answer is outstanding or not yet taken up: it has not answered within the time limit, or it has not been asked yet because four earlier opens that ran past the limit are still running (it is asked when one of them ends), or it has and a take in progress is finished first. The silent clock runs meanwhile. Only a device that opened is taken up; when the answer is that it cannot be opened, `pending` goes false and the silent clock stays), `sample_rate`, `buffer_frames` (the buffer the output runs at, as the stream reports it: in WASAPI Exclusive mode the device's minimum period when the chosen size is below it; else the chosen size, `null` for the device default), `buffer_chosen` (the Playback Engine's buffer size, `null`: the device default), `buffer_default` (true when a non-silent output is open in Device default mode, that is with no fixed size chosen; on Core Audio the size it runs at can still be an earlier fixed size, #1779), `wasapi_mode` (on WASAPI: `shared` or `exclusive`; else `null`) and `exclusive_pace` (`null`, or, when a WASAPI Exclusive output did not keep up at the buffer it first opened at because the driver signalled only at its own larger buffer, and was reopened at a larger one: `slow_frames`, `event_interval_ms`, `ratio` (how fast the frames went out, a share of the rate), `running` and `keeps_up`; the same object is in `ui.audio_device`'s `device`). `input` (`null` until the input opens on the first record or monitor) has the input `device`, `sample_rate` and `channels`; `format` (`host`, `wasapi_mode`, sample `format`, `buffer`, and on WASAPI the endpoint's `device_format`, Windows' shared `mix_format` and `formats_differ`); `signal` (`"waiting"`, `"heard"` or `"silent"`: whether any of its channels delivered a sample that is not exactly zero since it opened; `"silent"` after 1 s of exact zeros on every channel); the `callbacks`, `frames`, `silent_packets` (marked silent by WASAPI; counted in exclusive mode), `discontinuities` (packets that followed lost input, the capture thread having missed a period, so the take is shorter than the time it covers; counted in exclusive mode, not the first packet after the stream starts) and `skipped_passes` (WASAPI Exclusive capture passes skipped because `GetBuffer` had no packet, `AUDCLNT_E_BUFFER_ERROR`; the packets come with the next pass; 0 elsewhere) since it opened; `recorded` (while a take records, each input it records, as `{input: "In 5", silent_ms}`) and `silent_inputs` (the recorded inputs at 1000 ms or more; the status line names them only once `signal` is `"heard"`); and `last_pass`: the last armed pass's counts (with its own `discontinuities`) and `silent_takes` (takes of exact zeros), with its `warning` (`NoFrames`, or `DigitalSilence` with the inputs) when it is not plain success. `input_error` is `null`, or why the input did not open or was lost (it stays closed until the devices are reopened), so a failed input is told from one not yet opened. The first blocks create plugins and may read late, so a stress run resets once playback is under way. `reset: true` returns the reading and counts afresh from it; no event falls between the two. |
| `ui.system_usage` | — | What Window › System Usage shows for memory and disk: `process_bytes` (the process's resident memory, `null` where the system does not say, before the first reading, and when the last one is more than 10 s old because the system's tool did not answer in time; a tool that has not answered after 5 s is stopped and asked again. After the sampler has paused for want of requests, the first request still gets the last reading, however old, and it counts as 10 s old only from that request, so a non-null value can be older than 10 s while the sampler takes a new one), `audio_bytes` (decoded audio of the session's sources held in memory; audio only the undo history still holds counts in `process_bytes`), `disk_cache_bytes` (what the files played from disk hold in memory: read-ahead caches and overviews), `streamed_files`, `late_samples` (samples the audio thread wanted from disk before they were read, each played as silence) and `failed_reads` (failed reads of files played from disk, both read-ahead for playback, where a block that stays unreadable is counted once and not on each retry, and reads for exports). Both count from when the session was opened or started, and removing a file from the session, for example with `clip.clear`, takes nothing off them. A file that several sources share counts once in every figure. |
| `ui.set` | any `UiState` fields | e.g. `{"window": "Mix", "narrow_mix": true}`. `{"show_unavailable_preferences": true}` reveals disabled Preferences controls. Available to the person's control channel; refused for agents because UI paths can affect later reads outside their folders. |
| `engine.execute {command: "ui.shortcut"}` | `{command?, shortcut?, reset?: bool}` | A command's keyboard shortcut. Available to the person's control channel; refused for agents. `command` in the params is the one the shortcut runs, e.g. `{"command": "ui.shortcut", "params": {"command": "edit.undo", "shortcut": "Cmd+Shift+X"}}`. `{command}` alone reads it. With `shortcut` it is set: a chord written as the registry writes them (`"Cmd+Shift+X"`; `Cmd` is Ctrl off macOS, and `Ctrl`, the Mac's Control key, is refused there unless it is the command's own default or with `Up` or `Down`, where it is the Ctrl key too), or `null` for none. Keys another command has go to this one, and that command has none until it is reset. A command given other keys, or none, no longer runs by the second keys it has beside its default either (F12 records, for one); Delete and the single keys of Commands Keyboard Focus have a meaning of their own and stay. While the Clip List or the Groups list has the Keyboard Focus, a letter or digit alone goes to that list, also one that was given to a command. A command that needs a choice one shortcut cannot make is refused and keeps its keys: one whose default is a family of keys (`edit.tool`, `clip.rating`, `view.zoom_preset`) or whose menu items each run it with their own choice (`view.ruler`, `options.scrolling`). So is one that needs a value and has no menu item or dialog (`view.zoom_by`), the twin of a window command whose menu item opens the window (`setup.hardware`, `event.time_ops_window`, `event.beat_detective`; give the keys to the `window.*` command), and one whose feature is not available yet (`options.midi_live_mode`, listed in `menus::NOT_IMPLEMENTED`). One key of a family (`F8`) can still be given to another command; the family's command is then read without it, and has it back once the other command lets it go or it is reset itself. `{command, reset: true}` gives one command its default back, also from a command that was given those keys, `{reset: true}` every command. Returns `{command, shortcut, default, changed, replaced}`: `replaced` is the command that had the keys. The changes are the `shortcuts` field of the UI state (command id → chords), saved with the preferences; `ui.set` takes them in the same form and refuses the ones refused here, and the same keys given to two commands. |
| `engine.execute {command: "ui.shortcut_set"}` | `{set?, store?: bool, rename?, delete?: bool, export?, import?, replace?: bool}` | The named sets of keyboard shortcuts. Available to the person's control channel; refused for agents. `{}` only reads. `{set}` puts the shortcuts of that set in force. `{set, store: true}` keeps the shortcuts in force as that set, over the one of that name if there is one, and uses it. `rename` (the new name), `delete: true` and `export` (the path of the file to write) are about `set`, or about the set in use without it; the file has the set as it was stored, and one that is there is replaced only with `replace: true`. `{import}` (the path of a set's file) adds the set under the name in the file, with a number after it when that name is taken, and uses it. One of these per call. Returns `{set, modified, sets}`: the set in use, whether the shortcuts in force are other than the ones it holds, and the names of all sets. The first, `SoundCraft`, has every command's default; it cannot be stored over, renamed or deleted, and it is in use after the set in use is deleted. Shortcuts in force that no set holds are gone once another set is used: read `modified` first. While the Keyboard Shortcuts dialog is open, a call that uses or changes a set that only its changes have (one the person just made or renamed there) is refused until they press OK, and so is an `import` whose set would get another name after Cancel; `export` writes such a set as it is in the dialog. What `ui.shortcut` refuses is refused in a set too. From a file, a shortcut that cannot be pressed here is left out and named in `left_out`, the keys of a command that keeps its own are not read, and a command this build does not know stays in the set. The file is JSON: `{"format": "craft-keymap", "version": 1, "name", "overrides": {command id: chord}}`, with `overrides` as a list of `{command, keys}` when a command in it has several. The sets are the `shortcut_sets` field of the UI state (`{active, sets: {name: {command id: chords}}}`, `active` empty for `SoundCraft`), saved with the preferences; `ui.set` takes them with the same rules. With only `active` it puts that set in force, as `{set}` does here, and every set stays. `sets` takes the place of them all; when another set is in use after that, its shortcuts are in force. `shortcuts` in the same call win over those of the set. |
| `ui.menu.list` | `{}` | Every catalog menu path and the command that implements it (or null). |
| `ui.menu.invoke` | `{path}` or `{id}` | Like clicking the menu item: may open its dialog (e.g. `"Track > New..."`). A command that waits for Stop while a take records (New Session, Open Session, the Track commands that add or delete tracks, Play Edit, Play Timeline, choosing another playlist, Toggle Recent Playlist and Show Target Playlist, and an Undo or Redo that would take a track away or change a track's playlist) fails with `stop recording first`. A request sent after one that ends the take, such as `transport.stop`, runs once the take has ended, so it need not be sent again. That does not promise the take is on the timeline: one whose file can't be read then (its Media Folder went away) is kept for recovery, as after any Stop. |
| `ui.click` | `{x, y, button?, count?, cmd?, shift?, alt?, ctrl?}` | Synthetic click (window points). The modifiers are held from the press until the release is applied. On macOS `ctrl` without `alt` or `cmd` makes it a right-click, as with a mouse. The reply is sent only after a UI pass has applied the press/release. |
| `ui.drag` | `{x, y, to_x, to_y, steps?, cmd?, shift?, alt?, ctrl?}` | Synthetic drag with the primary button, holding the modifiers as `ui.click` does; on macOS `ctrl` makes it a right-button drag in the same way. |
| `ui.scroll` | `{x, y, dx?, dy?, unit?: "point"\|"line", steps?, cmd?, shift?, alt?, ctrl?}` | A two-finger trackpad swipe over `(x, y)`: `dx`/`dy` points spread over `steps` frames (default 8). Positive values move the content right/down (natural scrolling). `unit: "line"` sends mouse-wheel notches instead: without `steps`, one notch event per line (`ceil(max(|dx|, |dy|))` events, at most 200), with `steps` the movement is spread over that many events. With `cmd` it zooms; with `shift` it scrolls sideways. Point scrolling is trackpad-like: egui 0.37 scroll areas may rubber-band at an edge and spring back after the gesture, so a script that needs an exact final offset should use `unit: "line"` or drive the target with a command. |
| `ui.zoom` | `{x, y, factor, steps?}` | A trackpad pinch around `(x, y)`: `factor` > 1 spreads the fingers (zooms in). |
| `ui.move` | `{x, y}` | Move the pointer. |
| `ui.key` | `{key, cmd?, shift?, alt?, ctrl?}` | Key press (`Space`, `Enter`, `A`, `F7`, `=`…). |
| `ui.text` | `{text}` | Type text into the focused field. At most 64 KiB of UTF-8 text per request. |
| `ui.screenshot` | `{path?}` | PNG of the window (base64 in `png_base64` when no path). The file is written as exports are: checked against the agent folders on the agents channel, and never through a link that leads nowhere, into something that isn't a regular file, or into a hard-linked file. Exactly one reply per request. A request is bound to the window geometry, focus state and open session it was admitted for. A geometry or DPI change is retried within its 8 s deadline, then fails `screenshot stale`; a change of focused window or of the open document cancels it (`screenshot canceled: focus changed` / `... the session changed`) because those pixels must not be reported as a capture of the new state. It can also fail `screenshot queue full` (8 pending, 4 in flight), `screenshot too large` (64 MiB per image, 192 MiB aggregate **encoding peak**), `screenshot path longer than 4096 bytes`, or `screenshot unavailable: the window has no capturable size yet` (a first request before any window geometry is known, e.g. minimised before the first paint). Each request reserves its own worst-case encode peak — the captured RGBA image plus the raw copy, PNG buffer and base64 text built during encoding — so several small captures cannot retain or encode full-size images past the aggregate. The callback never writes a file: encoding and writing happen after collection, and a result arriving after the deadline returns `screenshot timed out` without creating the file. A native hidden/minimised window is asked for an explicit paint; browser hidden tabs cannot paint on request and time out. |
| `app.quit` | `{discard?}` | Quit without asking to save. Unsaved work stays in the autosave, and the next launch offers to recover it; `unsaved_work_kept` in the reply says whether there is any and it could be written. With `discard: true` it is dropped, except a take still recording or not placed yet, and recovered work not saved since, which always stay. The command of the same name does the same through `engine.execute`, except that it is refused while a take is recording. An accepted quit during cancellable bounce rendering cancels the render without changing the destination. Refused while a bounce is publishing; inspect status and explicitly retry after publication finishes. |
| `agent.folders` | `{}` | The folders an agent request may open (`read_folder`) and save (`write_folder`) files in; on `--control`, `unrestricted: true`. |
| `engine.execute {command: "ui.agent_settings"}` | `{controlPort?, readRoot?, writeRoot?, whenAppClosed?}` | The agent settings of Settings › AI Agents and where the agents channel stands; with params, saves them. Refused for agents. |

Beat Analysis clients should discover `event.beat_detective_apply` with `engine.commands` (MCP:
`list_commands`) before sending edited `separation_points` or relying on the 2,000-cut limit.
Use that command for preview-limited separation. A host without it rejects the command by ID.
To get a `preview_context`, analyze with `event.beat_detective_apply` without `separate` or
`set_tempo`, then echo the returned `preview_context` unchanged when applying
`separation_points`. When the Apply will also set the tempo with a `subdivision`, add
`preview_set_tempo: true` to the analysis: the subdivision's lines then follow the detected tempo,
as they do when Apply cuts, and the session is not changed (it is refused with `separate` or
`set_tempo`). Apply must resolve to the same tracks and sample bounds and use the same
sensitivity and subdivision, and its `set_tempo` must match the analysis's `preview_set_tempo`
when there is a subdivision. Track names or IDs and equivalent track orderings are accepted. Analyze again after
changing any of those settings, editing or replacing the session, or restarting the host.
The legacy `event.beat_detective` still analyzes and can apply its detected cuts without that limit.

Scripted input (`ui.click`, `ui.drag`, `ui.scroll`, `ui.zoom`, `ui.key`, `ui.text`, `ui.move`) queues at most 4096 waiting events; a request that would exceed that bound fails with `synthetic input queue full` instead of growing the queue. A gesture's reply is delivered only after a UI pass has applied all of its events. Requests that follow it on the same connection (inspect, engine commands, screenshots) are therefore ordered after the gesture; requests already queued behind an undelivered gesture wait as well. If no UI pass can deliver the gesture within 15 s, it is canceled with `synthetic input was not delivered` and the request chain continues. Scripted input is automation, not a clipboard action: copy/selection commands it triggers are not published to the OS clipboard or PRIMARY selection. A command that renders a lot of audio (Consolidate, AudioSuite) goes on in the background when scripted input starts it, as it does for a person, and edits are refused until it is done; `engine.execute` and `ui.menu.invoke` answer when it is done.

A save (`session.save`, `session.save_as`, `session.save_copy`, `session.save_template`) asks every hosted plugin for its current settings first. When one can't give them, the file is written with the settings the session last had for it, and the reply names it in `unread_plugins` (`[{plugin, track}]`) with a sentence in `warning`; the status line says the same.

`transport.cancel_take` (Cmd+.) is only for the person: the agents channel is refused it. On `--control`, when no other transport request is waiting, the cancel runs at once and the `engine.execute` reply says what it did, in English whatever the interface's language: `{"result": "cancelled", status, problems}` when the take was thrown away, or `refused`, `stopped` (only playing: it was Stop) or `nothing` (stopped), each with a `reason`. `problems` is null when no deletion and no autosave update reported a failure, and otherwise names the files that couldn't be deleted and an autosave that couldn't be updated. A take file named by the session (such as a finished part of a long take linked into it) or by a state Undo or Redo can bring back stays on disk, as after Stop, and is not listed in `problems`: a null `problems` doesn't mean every take file was deleted. The deletion keeps this channel's path check ([above](#what-the-token-does-and-what-it-doesnt)): a take on a path the check refuses, such as a network share written as `\\server\share\...` on Windows, is left on disk and named in `problems`, while Cmd+. (Ctrl+.) pressed in the app deletes it.

When other transport requests are waiting (a `transport.play` sent just before, say), the reply is `{"result": "queued", reason}`: the cancel runs after them, its outcome is not reported, and its deletion does not make that path check, just as when the key is pressed in the app.

A track preset (`track.save_preset`) holds no audio. For the sampler's sample (`sample`) and the impulse response of the Convolution Reverb in each insert slot (`insert_samples`, one entry per slot, `null` where there is none) it keeps the name, the length, the channel count and a fingerprint of the samples; `file` has the same for the audio file at its own rate (for a true-stereo set, for its four files put together), where that is known, so that a session at another rate finds it too. `track.load_preset` looks for that audio among the sources of the open session, whatever their names or ids. What it doesn't find is left out: the plugin loads with its settings, `missing_samples` has the names, and `warning` says what to load again. An older preset without these entries has only the source ids of the session that saved it, which are never used by themselves: the plugin loads without that audio, with `unverified_sample: true`. Where the open session has audio under such an id, `session_sources` lists it (`[{source, name}]`); if it is the right audio, load the preset again with those ids in `use_sources`. In the window, Load Track Preset asks that question.

In the window, `options.low_latency_monitoring` also answers with `direct_monitoring`: whether the audio interface, and not SoundCraft, plays the monitored inputs now. It is `false` when no input is open, and when the input and the output aren't known to be one interface.

The `setup.click_countoff` command accepts a `note_value` denominator of 1, 2, 4, 8, 16, 32 or 64, including whole-number JSON values such as `4.0`. The command rejects unsupported denominators and non-boolean `dotted` values before changing any setting. For example, `{"note_value":4,"dotted":true}` selects a dotted-quarter click, giving two clicks per 6/8 bar. Omit `note_value` to keep the stored denominator or pass `null` to restore the meter-denominator click. The separate `dotted` flag remains stored and is used when an explicit note value is selected again. When a session contains an unsupported stored denominator, readback reports `null` to match the meter-based playback fallback.

`mix.impulse_list {folder}` names the impulse responses in a folder and the folders in it, and `mix.impulse_step {track?, slot, folder, by?}` has the Convolution Reverb in that insert slot play the next one in the same order (`by: 1`, the default), the previous one (`by: -1`) or one further on. The order is by name, folder by folder. A folder that holds a single response, however deep, is one entry under the folder's name (two that would get the same name, such as `Hall.wav` beside a folder `Hall`, go by their file names); hidden files, links and files that aren't audio are left out; the four mono files of a true-stereo set (names ending in `.L.L`, `.L.R`, `.R.L` and `.R.R`) are one entry, and a step loads all four; a set named another way (`_LL`, `_LR` and so on) is one entry with an `error`, as it can't be loaded, and so is each mono file of a set that lacks a file or has one that isn't mono. A step passes over files that can't be loaded and gives the reasons in `skipped`; `place` and `of` say where it is in the list (12 of 300); at the end of the folder it changes nothing and `source` is `null`. Steps in a row in one reverb are one undo step, which brings back the response from before them. The response the last step brought in leaves the session when the next step or `mix.impulse_load` replaces it, unless a clip, the clipboard, another plugin, the room tone or a track preset saved meanwhile uses it. The response from before the steps stays, and so does a file already saved with the session.

The `setup.current_timecode` command refuses a `timecode` the session's timecode rate doesn't have, and leaves the session start as it was: minutes or seconds past 59, a frame number past the rate's last, such as `01:00:00:30` at 30 fps, or a label drop-frame skips, such as `01:01:00;00` at 29.97 Drop. The fields are separated by `:`, `;` or `.`; bare digits, such as `100`, are refused too.

## Positions and references

- Tracks: id (number) or name (`"Kick"`).
- Clips: id (from `session.inspect`).
- `tracks` and `clips` take a list, also for a single one (`["Kick"]`); `track` and `clip` take one. A value of another
  type is refused, except `"selected"` and `"all"` as the `tracks` of `mix.insert` and `mix.insert_bypass`.
- Timeline positions: samples (`96000`), seconds (`{"seconds": 2.5}`), or a time string in any timebase,
  optionally prefixed: `"bars_beats:5|1|000"`, `"min_secs:0:12.500"`, `"timecode:00:00:10:00"`,
  `"samples:48000"`. Timeline commands using the shared position parser also accept
  `{"beats": 8}` (quarter notes from session start) and `{"bars": "5:1"}` (displayed bar and
  one-based beat in that bar's meter). The session tempo map resolves both. Use one unit per object.
- MIDI ticks (`start_ticks`, `length_ticks`, and wherever a command's parameters say ticks): 960 per
  quarter note, so a 4/4 bar is 3840.
- Ranges: supply `start` and `end`, or `start` and `length`. For a shared range length,
  `{"beats": 2}` counts quarter notes from `start`, or from the edit selection start if omitted.
  The tempo map measures this length from the nearest tick to that start, with the amount
  rounded to whole ticks. The resulting sample length is added to the original sample start.
  For a range boundary at a displayed bar and beat, use `end: {"bars": "5:1"}`. Standalone clip
  lengths and gaps, fixed offsets, and pre/post-roll still use their existing sample or time
  inputs. Omit range fields to use the current edit selection.

## Route names and bus creation

`track.input` and `track.output` accept only routing choices the session or the built-in input
picker exposes: the `none` and `main` aliases, an existing bus, a numbered input or contiguous input
range (`In 1`, `In 9`, `In 1-12`, … — the picker lists the first eight, but any channel the open
device provides can be named), an output path configured in I/O Setup, or a MIDI input in the
`MIDI:<channel 1-16 or *>:<device or *>` form. The MIDI device part is not connection-checked, so a
session can keep a device that is temporarily unplugged. `inst:<track>:<output>` is an output of
an instrument with several (a drum sampler's snare, say): `<track>` is the instrument's track by id or
name, and output 0 is its main one, which its own track plays. Aux, folder and audio tracks take it. Unless bus creation is explicitly
requested, an unknown or malformed name is an error and leaves the track unchanged. With
`"hardware": true` the name is taken as an input even when a bus has it; it must still be a
numbered input or MIDI selector, and it never becomes a bus. A name that reads as a hardware input,
an instrument's output or a MIDI selector (`in 9x`, `inst:Kit:one`, `MIDI:99:*`) never becomes a bus either, even with `create_bus`.

Automation compatibility: before the #1859 fix, an unknown name silently created a bus because
`create_bus` defaulted to true. That made a typo take a track off the main mix without an error,
so the default is deliberately false now. Scripts that intend the old creation behavior must pass
`"create_bus": true`; the unknown name then becomes a bus and the reply includes `created_bus`.
There is no compatibility alias: callers that omit the parameter fail loudly instead of being routed
through an unintended bus.

## Examples

```sh
P=$(soundcraft --demo --control 0 | sed -n 's/SOUNDCRAFT_CONTROL_PORT=//p')   # or read stderr
# soundcraft-cli app finds the run's token file itself; for a portable app, add
# --token-file <the SOUNDCRAFT_CONTROL_TOKEN_FILE path it printed>.
soundcraft-cli app --port $P mix.solo '{"track":"Bass"}'
soundcraft-cli app --port $P transport.play
soundcraft-cli app --port $P ui.screenshot '{"path":"/tmp/shot.png"}'
soundcraft-cli app --port $P ui.menu.invoke '{"path":"Track > New..."}'
```

Offscreen (no window): `cargo run -p soundcraft-ui-egui --example ui_shot -- out.png script.jsonl`,
where each script line is a request (`{"method": …, "params": …}`), `{"shot": "path.png"}` or
`{"steps": n}`. Use `--system-theme light|dark|none` to supply the initial OS appearance, and
script events such as `{"system_theme": "dark"}` to change it on subsequent frames.

Appearance defaults to Dark. `ui.theme {"mode":"system"}` follows the appearance supplied by
the native or web integration at launch and on later frames, while the saved choice stays System.
When the integration cannot report an appearance, as on Linux, System reads the desktop's
settings portal (`org.freedesktop.appearance` `color-scheme`) and follows its changes; without
a portal answer it uses Dark. Manual Light and Dark stay fixed when the OS appearance changes.
An offscreen render without `--system-theme` supplies no OS appearance and therefore resolves
System to Dark, or on Linux to the desktop's portal setting when one is available.
When `ui.theme` or `ui.theme.color` requests arrive over the control channel, the look in force
after a frame's drain paints SoundCraft's own painting and egui's widgets in that frame, and
craft-ui's widgets from the next frame.

`ui.plugin_skin {"plugin":"eq_7band","skin":"metal"}` sets how every window of that built-in plugin looks: `flat`,
`stock`, `metal` or `hardware`, or `preferences` to take the plugin's own skin away. EQ 7-Band (`eq_7band`), the
Compressor (`compressor`), the Expander/Gate (`expander_gate`), the De-Esser (`de_esser`), Mod Delay (`mod_delay`),
Reverb (`reverb`) and the Convolution Reverb (`ir_reverb`) have skins. Without `plugin` it sets the skin of the plugins without one of their own, and without `skin` it only reads.
It returns `{"plugin","skin","same_as_preferences"}`, or `{"skin"}` without `plugin`. The choice is saved with the
settings, not in the session.

`ui.plugin_display {"plugin":"compressor","display":"graph"}` sets what the display in every window of the Compressor
(or the `expander_gate`) shows, in every skin: a `meter` of its gain reduction or a `graph` of level in against level out. `skin` goes back to what
each skin shows by itself: the graph in Flat and Stock, the meter in Metal and Hardware. Without `display` it only reads.
It returns `{"plugin","display","same_as_skin"}`. A right-click on the display, or Shift+F10 or Enter on it, offers the same. The
choice is saved with the settings, not in the session, and never changes the sound.

`ui.reverb_advanced {"value":true}` turns on Advanced in the Convolution Reverb's windows: the graph of how long each
band rings, in place of the response's picture. Without `value` it only reads. It returns `{"value"}`. The picture is the
image (`.jpg`, `.jpeg` or `.png`) with the response's name beside its file, or the only image in that folder; without one
the window draws the response's sound. The graph's circles set the parameters `lf_decay`, `lmf_decay`, `mf_decay`,
`hmf_decay` and `hf_decay`, which `mix.insert_param` sets too, as it does each band's `_level` and `_on`.

`view.scroll_into_view {"track":"Bass"}` (a track id or name; without it, the first selected
track) brings the track to the top of the Edit window and the left of the Mix window, the same as
Scroll Into View in the track name menu. A window not on screen catches up when it is next shown, unless the session is replaced or Undo or Redo takes the track away first; a window that has no row for the track (a video track in the Mix, a hidden track, one in a closed folder) keeps the request it already had. With `"reveal":true`, a hidden track, or one in a closed folder, is
shown first (`track.reveal`), as the Groups list's Tracks submenu does. `track.scroll_to {"track":"Bass"}`
selects the track and then does the same with `"reveal":true`, so showing a hidden track adds an undo step.
A track nested in 64 or more folders can't be shown: `track.scroll_to` refuses it and leaves the selection as it was.

`view.clip_list_files` and `view.clip_list_clips` turn the Clip List's Files and Clips switches on or off (`{"value":false}` sets
one, without `value` it flips; a `value` that is not `true` or `false` is refused) and return `{"value"}`. They change only which rows the list shows, together with its search. The
switches are saved with the window's state, as `clip_list_files` and `clip_list_clips` in `ui.set` and `ui.inspect`.

`view.mix_find {"text":"pad, keys"}` keeps only the Mix window strips whose names contain one of the
words between the commas; `null` or an empty text ends it, and without `text` the Find strips field in
the Mix window's TRACKS heading takes the keyboard. `view.mix_spill {"track":"Drums"}` keeps a folder, VCA or aux strip with the tracks that go
into it and the master (without `track`, the first selected track); `{"track":null}` ends it. Both
reach into closed folders but not hidden tracks, work together, and change only what the Mix window shows: they
are not saved, and opening another session ends them. Both bring up the Tracks panel, whose heading says what is
kept; closing it shows every strip again.

`meters.loudness` reads the loudness of the main mix as it has played since the last reset (after the
master fader, without the metronome): `momentary_lufs`, `short_term_lufs`, `integrated_lufs` and
`max_momentary_lufs` in LUFS, `true_peak_db` in dBTP, and `measured_secs`, the seconds of programme the
readings cover. A value is `null` until it has been measured; `momentary_lufs` and `short_term_lufs` are
also `null` while the transport is stopped. `available` is `false` when the app has no audio output to
measure with, and then every value is `null`. `meters.loudness_reset` starts the measurement again and
answers the cleared reading, so "reset, play the range, read" measures that range.
`window.loudness {"value"?: bool}` shows or hides the Loudness window, which shows the same readings.
Hide All Floating Windows (`window.hide_floating`) hides it too.
Without the app there is no playing mix to measure: `file.bounce` reports the `lufs` of the range it
renders. The two can differ a little: a bounce of a range also renders the tail that plugin latency
leaves after the range's end, which playback of the range stops before; and for a main of 7.1 or wider
the bounce does not yet weight the speakers as this meter does (#2257), so there the readings agree
exactly only for stereo and 5.1.

Mix in a window of its own (#635): `window.mix_separate {"value"?: bool}` opens or closes it. While it
is open, `window.edit` brings the main window, which shows Edit, to the front, `window.mix` the Mix
window, and `window.toggle_mix_edit` whichever of the two isn't in front or on its way there; with one
window they change what it shows. `window.toggle_mix_edit` answers which one it chose, `{"window": "Edit"}`
or `{"window": "Mix"}`. The answer doesn't say that the window has come forward: the system may leave it
where it is, as Wayland does.

Plugin windows as native windows: `window.plugins_separate {"value"?: bool}` turns it on or off, off to begin
with. While it is on, each plugin window is a native window, which can stand on another monitor; the commands
below work the same. It is refused where only one native window is possible, as in the web build.

Plugin windows (#2242): `window.plugin {"track":"Vox","slot":"a"}` does what a click on a used
insert does. It shows the plugin in the one reusable window, replacing the plugin it showed (the
reply's `replaced`), and opens that window if none is open. With `"keep": true` (Shift-click) it
opens a kept window instead, which stays open while the reusable one changes. A slot whose window
is already open brings that window to the front. `slot` is the insert number from 0, its letter,
or `"instrument"`. `window.plugin_close {"track","slot"}` closes a window. `window.plugin_keep
{"track","slot","kept"}` switches an open window between kept and reusable, as the Keep this
window toggle does; making one reusable makes the old reusable window kept.
`window.plugin` with `"instead_of": {"track","slot"}` shows the plugin in that slot's open window, as the
track, insert and plugin menus on top of each plugin window do. The rest of that header has commands too:
`window.plugin_preset {"track","slot","preset"}` loads a preset by name, or with `"step": "next"` or `"previous"`
the one beside it; `window.plugin_presets {"track","slot","show"}` shows the list of presets in the window;
`window.plugin_compare {"track","slot","side"}` switches between two sets of settings, `"a"` and `"b"`; and
`window.plugin_copy_settings` and `window.plugin_paste_settings` carry settings to another plugin of the same kind.
For a hosted plugin they take its own state too, and so does a preset saved in its window; `mix.set_plugin_settings
{"track","slot","plugin","state","params","held","preset"}` gives it such settings directly, as one undo step;
`held` lists the parameters whose value the state already holds, which aren't sent on top of it.
`window.plugin_ask_again {"track","slot"}` asks a plugin for its settings again after SoundCraft
once stopped responding on it; until then a command that saves, renders or moves it uses the last
ones known and names it in the reply's `unread_plugin_settings`. Once its window was opened, a move or
a new track width is refused instead, as its newest settings would be lost. Each reply gives the
slot's `window` (`"reusable"`, `"kept"` or null) and every open window in `windows`. These are
the window's own commands: `soundcraft-cli run` and a headless MCP session answer that they need
the open SoundCraft window. (`transport.play` and `transport.record` work there with `seconds`; see
[midi-input.md](midi-input.md#5-without-the-window).) A slot whose plugin isn't installed has no window: `window.plugin`
refuses it. A plugin's own editor belongs to its slot's window: picking a hosted plugin for an
insert opens both, and so does every click or `window.plugin` that puts its slot into a window; the
editor closes when the slot leaves the window (Hide All Floating
Windows included) and comes forward with it. On Windows and X11 it stands inside that window, under the header. `window.plugin` says what became of that editor in
`editor`, with the reason in `editor_reason` (null when there is nothing to explain): `"open"`,
`"none"` (the plugin has no editor of its own), `"failed"` (it has one that couldn't open),
`"closed"` (the slot's window was already open and its editor isn't: the user closed it, or the
plugin was loaded again since, as after a change of audio device or track width; close the window
and open it again to get it back), `"pending"` (the editor opens in a moment, as its window
does, or after the change the session just had: send the command again to see), `"held"` (the plugin refused its saved settings, and its
editor waits for the user to ask) or `"unavailable"` (no audio engine, or the plugin isn't loaded).
The slot's SoundCraft window opens in every case.

File preview: `file.preview_audio {"path":"/samples/kick.wav"}` plays an audio file that is not in
the session, as the Workspace window's Preview button does. `at`, in seconds, starts it further in, as
a click on the waveform there does; past the file's end it starts from the beginning. It goes straight to the output, past
the session's mix, at the Workspace window's Volume, and changes nothing in the session, its undo history or the
transport. `file.preview_stop {}` ends it, and so do playback, Stop and another preview; it is
refused while the transport runs. The reply is `{path, sent}`. Without an audio device, as in
`soundcraft-cli run` and a headless MCP session, `sent` is false and `reason` is
`no_audio_output`; so it is once the device has stopped, until it is reconnected, and while it has
stopped asking for audio. The file is read after the reply, so a long one holds nothing up (where
reading is confined to folders, or without a device, it is opened before the reply, and one that can't be
opened is refused): when it
turns out not to be audio, or damaged, the preview ends and the status line says why. A file kept
online (OneDrive, iCloud) is downloaded by playing it; with `"download": false` (true or false, nothing else) it is left alone instead,
as Auto Play does.

## Measure a line loopback

**Setup › Playback Engine › Measure loopback latency** measures the interval between
delivering a test signal to the output callback and receiving it back at the input
callback. The result includes device queues and driver timing. It is a diagnostic.
SoundCraft already places takes using stream timing and Record offset. Applying the
whole round trip again would count some delays twice.

1. Stop playback and recording. Disarm tracks and turn off input monitoring, including
   direct monitoring on the interface. Disconnect speakers and headphones. Turn off
   phantom power. Connect one line output to a line input with a suitable cable.
2. Select and open the intended devices. **Window › Tuner** keeps the input open
   without arming a track. Keep it open while measuring. Use matching sample rates
   from 44.1 to 192 kHz and stable buffers of 16 to 8,192 frames. Choose
   individual devices with stable IDs. A fallback or aggregate device cannot
   establish which physical channels a saved profile describes.
3. Select the physical input and output channels, numbered from one. Check the
   devices and levels. Confirm the cable and channels, then choose **Send three
   test pulses at −30 dBFS**. The pulses go to the selected channel of the main
   device, outside the session mix. No recording or file is made. Finish or
   cancel the measurement before starting a take.
4. Inspect the median in samples and milliseconds, the spread of the three
   readings and the weakest signal match. The percentage measures similarity to
   the sent signal. A fixed delay in delivering audio can shift all three readings
   equally, even with a 100% match and zero spread.
   Save the profile to replace this computer's last reading, or discard it.

The input is kept in memory for about two seconds. A missing return, clipping,
a second distinct match, inconsistent polarity or more than 1 ms of spread
prevents saving. A quieter echo can still match the shape of the signal.
Only readings from 0 to 400 ms are accepted. That covers an 8,192-frame
buffer in each direction at 44.1 kHz.
Peaks within two samples of the strongest match count as one return.
A stream error, buffer change or a three-second timeout also stops the
measurement. Recheck after changing clocks, cables or monitoring. A profile only
matches the same systems, device IDs, rates, channel counts, selected channels
and buffer configuration. It lives in the local settings, outside the song.
It never changes recorded audio, Record offset, track timing or compensation.

### Query or measure from an open window

The open-window CLI and MCP can call `ui.audio_device`. The following query
does not open a device or send sound.

```sh
soundcraft-cli app --port "$PORT" ui.audio_device '{"loopback":{"action":"status","input":1,"output":2}}'
```

A ready pair has a `route` and a null `unavailable`. Check the route with the
operator. Only after physical setup and permission, pass that exact object as
`route` in a `loopback` request with `action` set to `start` and `confirm` set to
`true`. Poll `status` until `measuring` is false, then inspect `measurement` or
`error`. The three `readings`, their median `samples` and their `spread` are in
sample frames. `correlation` is the weakest absolute match from 0 to 1.
`inverted` indicates a consistent polarity reversal. `profile_matches` compares
the saved profile with the chosen device settings and channels.

Send `{"loopback":{"action":"save"}}` to save the reading or
`{"loopback":{"action":"cancel"}}` to stop or discard. A failed attempt leaves
the saved profile intact. Each request is separate from device and offset edits.
A headless engine has no open device pair.

## MIDI output

MIDI and instrument tracks play their clips to one MIDI output port and channel each
([midi-output.md](midi-output.md)). The choice is saved in the session and is undoable:

```json
{"id": 7, "method": "engine.execute", "params": {"command": "track.midi_output", "params": {"tracks": ["Synth"], "output": "MIDI:1:UM-ONE"}}}
{"id": 7, "ok": true, "result": {"outputs": [{"track": 3, "output": "MIDI:1:UM-ONE"}]}}
```

`output` is `MIDI:<channel 1-16>:<port>` or `none`. A missing `output`, channel 0 or 17, `*`, an
empty port name, or a track that is not a MIDI or instrument track is an error that names the
value, and nothing changes. A port that is unavailable (not listed) is accepted: the track keeps it and
the selector reads "(unavailable)". Port names are the labels `ui.inspect` lists in
`midi_output_ports`; two ports with one name are "DIN" and "DIN (2)".

- `ui.midi_output_compensation {value?: bool}` reads or sets the app preference that delays the
  output by the audio output latency and the mixer's plug-in delay (on by default).
- `event.all_notes_off` also releases every sounding note on the MIDI output ports, then sends
  sustain pedal up, All Notes Off and All Sound Off on all 16 channels.
- `event.midi_track_offsets` moves the external output as it moves the instrument.
- `ui.inspect` adds `midi_output_ports` (`{"Ok": [labels]}`, `{"Err": why}` where there is no
  MIDI output, or null while the port list is not known yet), `midi_outputs` (each routed track: `track`, `name`, `output`, `connected`, null
  while the port list is unknown), `midi_output_error` (every failing port, joined with "; ") and
  `midi_output_status` (the output worker's diagnostics: messages `sent`, lateness percentiles in
  microseconds, the output lead and, per port, `connected`, `notes_enabled` and
  `notes_total_us`, the delay applied).

Note audition: `midi.audition {"track":"Keys","note":60,"on":true}` plays one note on a MIDI or
instrument track's instrument, as pressing a piano key, a fret or a note in the MIDI Editor does; the
track needs no record-enable or input monitor. `note` is 0-127 and `velocity` 1-127 (default
100). `{"track","note","on":false}` releases that note, and `{"track","on":false}` releases every
note auditioned on the track. A note sounds until its release, or until playback starts or stops, or a locate moves the playhead while playing (a
locate while stopped only moves the insertion point and leaves a note you sounded sounding, though the
MIDI Editor ends a note a pointer holds there); nothing is
written to the session and nothing is undoable. The reply is `{track, note, on, sent}`: `sent:
true` when the note went to the audio engine. When nothing can play it, `sent` is false and
`reason` says why (`no_audio_output`: no audio device, as in `soundcraft-cli run` and a headless
MCP session; `no_instrument`: the track has none; `inactive`: the track is inactive;
`queue_full`: too many notes were waiting to reach the audio engine, so this one was dropped and
every auditioned note released; `pending`, with `pending: true`: a command asked for before it
(a Stop, a session change) has to reach the audio engine first, so the note goes out after it,
at the end of the frame), with a
`message` to show. A release with `on: false` is still sent whenever there is an audio output, so
a note is never left sounding. An audio track, an unknown track or a note out of range is refused
with an error.

## Panel docking

Tracks and Groups, Clips, MIDI Editor, Memory Locations, and Undo History use movable panels. Commands target the active Edit or Mix view; floating panels stay inside the current viewport. Edit and Mix retain separate arrangements; Clips and MIDI Editor belong to Edit. Transport, plug-in, and specialist utility windows retain their existing hosts. The document/session view is protected.

The Edit window starts with Tracks and Groups in a 168-point column in a dock at the left edge, Clips in a 230-point column in a dock at the right edge, and the MIDI Editor under the session view between them. Both docks run the window's full height. Mix starts with Tracks and Groups docked at its left edge. Memory Locations and Undo History float. A dock column stacks tab groups top to bottom: a panel dropped on a group's middle joins it as a tab, on its upper or lower third stacks a new group above or below it, and at a column's edge makes a new column. A panel dropped at an empty window edge makes a dock there. Layouts, active tabs, panel visibility, and floating rectangles are saved with the app's existing UI preferences. These operations do not edit document contents.

Panel IDs: `tracks`, `clips`, `midi`, `memory`, `history`. The protected center is `canvas`.

`ui.dock` accepts `operation` and `panel`. Operations are `open`, `close`, `activate`, `float` (with finite positive `rect: [x, y, width, height]`), or `move` (with `target` and `zone: tab|center|left|right|top|bottom|above|below`; PascalCase names such as `Left` also parse). `open` and `activate` show a hidden panel at its saved location and bring a visible panel to the front. A panel with no saved location, or whose saved anchor cannot be restored, opens at its default place: Tracks and Groups and Clips join their dock's first group, or make that dock again at its default width when it is gone; the MIDI Editor opens under the session view; Memory Locations and Undo History float at their default rectangles. Center and `tab` group with the target; side zones split beside it; `above` and `below` stack the panel in a new group above or below a floating target's group. `ui.dock.reset` restores the default arrangement. Invalid moves return an error without changing the layout. In a browser, where a separate Mix window floats over the main one, the Plugin Browser (`pluginBrowser`) and the Plugin Manager (`plugins`) are only in the main window: a command for one of them goes to that window, also while Mix is active.

Invoke these UI commands through `engine.execute`, for example `{"command":"ui.dock","params":{"operation":"float","panel":"tracks","rect":[100,100,320,440]}}`.

Advanced `ui.dock` operations use the same validated transaction as pointer gestures:
`moveFloating` updates `rect`, `resizeSplit` accepts a boolean child `path` and
`size` (`{"Ratio":0.5}`, `{"FixedFirst":280}`, or `{"FixedSecond":280}`),
`setStackOpen` takes `open`, and `resizeStack` takes a point `height` or null.
A center `move` can include `before` (panel ID or null to append) for tab order.
The equivalent `{"action": ...}` form accepts a serialized shared docking action;
this is also the form emitted by the renderer. Protected-canvas and app-specific panel
rules apply equally to both forms.

### MIDI Editor view

The MIDI Editor's zoom and scroll are UI state of the window, not of the session. These UI commands act on the clip the editor shows (the first selected MIDI clip, else a MIDI clip on a selected MIDI track) and fail when there is none. Each returns the view: `x_zoom` (1 shows the whole clip, 2 half of it), `max_x_zoom` (a quarter note 2048 points wide), `row_height` in points (4–40), `left_tick` (the first tick on screen, from the clip's start), `scroll` (points down from pitch 127's row) and `top_pitch`. Numbers must be finite, and factors and sizes positive; otherwise the command fails and the view is unchanged. Values out of range are clamped.

| Command | Params |
|---|---|
| `ui.midi_view` | `{x_zoom?, row_height?, left_tick?, scroll?, top_pitch?}`; a new zoom keeps the middle of the view in place; with no params it only reports the view |
| `ui.midi_zoom` | `{x?: factor, y?: factor, anchor_px?, anchor_y_px?}`; a factor above 1 zooms in (taller rows for `y`), around the point that many points from the roll's left and top edges (the middle by default) |
| `ui.midi_fit` | `{}`: show the whole clip, with the rows centred on its notes |
| `ui.midi_zoom_in`, `ui.midi_zoom_out` | `{}`: zoom time in or out by 2 |
| `ui.midi_zoom_in_vertical`, `ui.midi_zoom_out_vertical` | `{}`: make the rows taller or shorter by a quarter |

With the pointer over the MIDI Editor in its piano roll view, and no other window in front of it there, the keys of the Edit window's zoom commands run these instead, whatever keys those commands have (Keyboard Shortcuts, `ui.shortcut`). By default Cmd+] / Cmd+[ and T / R zoom time, Cmd+Alt+] / Cmd+Alt+[ change the row height, and Alt+A fits the clip (Ctrl for Cmd off macOS). Over the roll, Cmd/Ctrl+wheel and pinch zoom time and Alt+wheel zooms pitch, both around the pointer; Shift+wheel or a sideways swipe moves along a zoomed clip. The editor also has a Fit button in its toolbar, a vertical zoom slider right of the roll, and a time scroll bar and horizontal zoom slider under the velocity lane.

The saved UI preferences and window configurations carry `docking_version`. Settings with no
version, or an older one, hold the split-frame layouts of earlier releases: they load with the
default Edit and Mix layouts and keep every other setting.
