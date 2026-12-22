# Control protocol

SoundCraft can be driven completely by other programs: scripts, test harnesses and AI agents.
Every menu item, button, mouse gesture and keystroke maps to a **command** (or to synthetic
input), and every command is reachable from:

| Surface | How |
|---|---|
| Desktop app control channel | `soundcraft --control <port>` (`0` = pick a free port; printed as `SOUNDCRAFT_CONTROL_PORT=…`, then the run's token file as `SOUNDCRAFT_CONTROL_TOKEN_FILE=…`; see [Signing in](#signing-in)) |
| CLI against a running app | `soundcraft-cli app --port <port> <method or command id> [JSON]` (see [cli.md](cli.md)) |
| Headless CLI | `soundcraft-cli run --demo --cmd 'mix.volume={"track":"Kick","db":-6}' --bounce out.wav` |
| MCP (open window) | Let agents in (without the suite's `AI-MCP` flag, *Let AI agents use this window* and *Allow Agent Control* on *Preferences › AI Agents*; with it, the ArtCraft Launcher's *Settings › AI agents* switch), then your MCP client starts plain `soundcraft-cli mcp` by absolute path: the open window, files kept to the agent folders. With agents not let in, plain `mcp` works headless without file confinement ([mcp.md](mcp.md)) |
| MCP (headless, confined) | Your MCP client starts `soundcraft-cli mcp --automation-read-root DIR --automation-write-root DIR` (installed with `cargo install --path apps/soundcraft-cli --locked`, or the built binary's absolute path): headless, files confined to those folders ([mcp.md](mcp.md)) |
| MCP (headless) | `soundcraft-cli mcp --headless [--demo]` |
| MCP (bridged to `--control`, deprecated) | `soundcraft-cli mcp --connect <port>` |

## Pasting from streamed recordings

The desktop can verify a local paste in the background. When a recording needs a
private copy, allow temporary space for the full recording at four bytes per
sample per channel, plus the file header. Keeping the full take lets you extend
the clip beyond the pasted region. Switching projects cancels pending verification.
Paste commands from the control channel return their own result synchronously,
even while a local paste is pending.

## The agents channel

While SoundCraft lets agents in (*Let AI agents use this window* on *Preferences › AI Agents*; with the suite's
`AI-MCP` flag, the ArtCraft Launcher's switch instead), the open window serves a second control channel for agents
(loopback only, `agent-connection.json` in the settings folder, a challenge handshake with the
token there; requests are limited to 1 MiB). It takes the methods below, every request inside the
agent folders; `agent.folders` returns them, and `ui.agent_settings` and `ui.set` are refused.
`ui.set` can change paths that later UI frames read outside the agent folders. `soundcraft-cli mcp`
is its only client; it is not a setup route, see [mcp.md](mcp.md) for that.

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

### Signing in

Each run of `soundcraft --control <port>` makes a new random token and keeps it in a file only
your user account can read: `control-<port>.token` in the settings folder (see
`SOUNDCRAFT_CONFIG_DIR` above), or `soundcraft-control-<port>.token` in the temp folder when the
run has no settings folder. The app prints the file's path as `SOUNDCRAFT_CONTROL_TOKEN_FILE=…`;
the token itself is never printed or logged. If the token can't be made, no control server starts.
The file is removed when the app quits; one a crash left behind is replaced by the next run on that
port.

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
connection idle between requests for 10 minutes is closed, without a reply line.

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
| `engine.commands` | `{filter?}` | Every command: id, label, menu path, shortcut, params doc, enabled + reason. Includes UI-layer commands (`window.*`). |
| `engine.parity` | `{}` | Parity report against the incumbent's menu catalog. |
| `session.inspect` | `{detail?: "summary"|"full"}` | The document: tracks, clips (with times), inserts (+params when full), sends, routing, automation, markers, groups, busses, sources (`loaded` true when decoded audio is in the pool), selection, zoom (`samples_per_px`, `scroll`), transport, undo and redo labels (each null when there is no step). |
| `ui.inspect` | `{}` | UI state (`window`, panels, dialogs), window size, playing/position, audio device, MIDI inputs (`midi_inputs`: name, enabled, open; `midi_events`: messages received so far; `midi_events_dropped`: messages a full input queue dropped), and `edit_layout` (timeline rect and every track row's rect, for clicking). |
| `audio.health` | `{reset?: bool}` | How the realtime audio path keeps up since the output opened (or the last reset): `health` holds `callbacks`, `xruns` (underruns the device reported), `late_callbacks` (callbacks that overran their buffer period; not every one is audible, and the device may report the same overrun as an xrun) and `worst_load` (slowest callback as a share of its buffer period, to 0.001; 1.0 = it overran). Also `device`, `silent`, `sample_rate`, `buffer_frames` (the buffer in use: the chosen size, or on the device default the size the stream runs at; `null` when the device reports none) and `buffer_default` (true when a non-silent output is open in Device default mode, that is with no fixed size chosen; on Core Audio the size it runs at can still be an earlier fixed size, #1779). The first blocks create plugins and may read late, so a stress run resets once playback is under way. `reset: true` returns the reading and counts afresh from it; no event falls between the two. |
| `ui.set` | any `UiState` fields | e.g. `{"window": "Mix", "narrow_mix": true}`. Available to the person's control channel; refused for agents because UI paths can affect later reads outside their folders. |
| `ui.menu.list` | `{}` | Every catalog menu path and the command that implements it (or null). |
| `ui.menu.invoke` | `{path}` or `{id}` | Like clicking the menu item: may open its dialog (e.g. `"Track > New..."`). |
| `ui.click` | `{x, y, button?, count?, cmd?, shift?, alt?, ctrl?}` | Synthetic click (window points). The reply is sent only after a UI pass has applied the press/release. |
| `ui.drag` | `{x, y, to_x, to_y, steps?}` | Synthetic drag with the primary button. |
| `ui.scroll` | `{x, y, dx?, dy?, unit?: "point"\|"line", steps?, cmd?, shift?, alt?, ctrl?}` | A two-finger trackpad swipe over `(x, y)`: `dx`/`dy` points spread over `steps` frames (default 8). Positive values move the content right/down (natural scrolling). `unit: "line"` sends mouse-wheel notches instead. With `cmd` it zooms; with `shift` it scrolls sideways. Point scrolling is trackpad-like: egui 0.37 scroll areas may rubber-band at an edge and spring back after the gesture, so a script that needs an exact final offset should use `unit: "line"` or drive the target with a command. |
| `ui.zoom` | `{x, y, factor, steps?}` | A trackpad pinch around `(x, y)`: `factor` > 1 spreads the fingers (zooms in). |
| `ui.move` | `{x, y}` | Move the pointer. |
| `ui.key` | `{key, cmd?, shift?, alt?, ctrl?}` | Key press (`Space`, `Enter`, `A`, `F7`, `=`…). |
| `ui.text` | `{text}` | Type text into the focused field. At most 64 KiB of UTF-8 text per request. |
| `ui.screenshot` | `{path?}` | PNG of the window (base64 in `png_base64` when no path). The file is written as exports are: checked against the agent folders on the agents channel, and never through a link that leads nowhere, into something that isn't a regular file, or into a hard-linked file. Exactly one reply per request. A request is bound to the window geometry, focus state and open session it was admitted for. A geometry or DPI change is retried within its 8 s deadline, then fails `screenshot stale`; a change of focused window or of the open document cancels it (`screenshot canceled: focus changed` / `... the session changed`) because those pixels must not be reported as a capture of the new state. It can also fail `screenshot queue full` (8 pending, 4 in flight), `screenshot too large` (64 MiB per image, 192 MiB aggregate **encoding peak**), `screenshot path longer than 4096 bytes`, or `screenshot unavailable: the window has no capturable size yet` (a first request before any window geometry is known, e.g. minimised before the first paint). Each request reserves its own worst-case encode peak — the captured RGBA image plus the raw copy, PNG buffer and base64 text built during encoding — so several small captures cannot retain or encode full-size images past the aggregate. The callback never writes a file: encoding and writing happen after collection, and a result arriving after the deadline returns `screenshot timed out` without creating the file. A native hidden/minimised window is asked for an explicit paint; browser hidden tabs cannot paint on request and time out. |
| `app.quit` | `{}` | Quit. |
| `agent.folders` | `{}` | The folders an agent request may open (`read_folder`) and save (`write_folder`) files in; on `--control`, `unrestricted: true`. |
| `engine.execute {command: "ui.agent_settings"}` | `{controlPort?, readRoot?, writeRoot?, whenAppClosed?}` | The agent settings of Preferences › AI Agents and where the agents channel stands; with params, saves them. Refused for agents. |

Scripted input (`ui.click`, `ui.drag`, `ui.scroll`, `ui.zoom`, `ui.key`, `ui.text`, `ui.move`) queues at most 4096 waiting events; a request that would exceed that bound fails with `synthetic input queue full` instead of growing the queue. A gesture's reply is delivered only after a UI pass has applied all of its events. Requests that follow it on the same connection (inspect, engine commands, screenshots) are therefore ordered after the gesture; requests already queued behind an undelivered gesture wait as well. If no UI pass can deliver the gesture within 15 s, it is canceled with `synthetic input was not delivered` and the request chain continues. Scripted input is automation, not a clipboard action: copy/selection commands it triggers are not published to the OS clipboard or PRIMARY selection.

## Positions and references

- Tracks: id (number) or name (`"Kick"`).
- Clips: id (from `session.inspect`).
- Positions: samples (`96000`), seconds (`{"seconds": 2.5}`), or a time string in any timebase,
  optionally prefixed: `"bars_beats:5|1|000"`, `"min_secs:0:12.500"`, `"timecode:00:00:10:00"`,
  `"samples:48000"`.
- Ranges: `start` + `end` (or `start` + `length`); omitted = the current edit selection.

## Waveform Editor

Double-click an audio clip with the Grabber or choose **Clip > Waveform Editor**.
Drag on the waveform to select time or draw a rectangle on the spectrogram to
select time and frequency. The sample and frequency fields also accept typed
values. Use **Full band** to return to time edits. **Play in mix** uses the
session transport, including its loop and roll settings.

- `window.waveform_editor` opens a clip by numeric `clip` id, or the selected
  audio clip. Pass `{"value":false}` to close it. Open-window agents should use
  `clip.waveform_edit` instead. Their close and hide commands leave the waveform
  editor open, hide other floating windows and report the restriction.
- `clip.waveform_edit` works without a window. Supply `clip`, `operation` and
  two integer frame offsets from the **page start**. Optional page defaults to 0. The first sample is
  included and the end is excluded. Use `gain` with `db`, `reverse`, `silence`,
  `fade_in`, `fade_out` or `trim`. Trim keeps the selected interval in its
  original timeline position. Use `band` with `db`, `low_hz` and `high_hz` to
  change only a frequency band. The 2048-point transform softens the mask by
  one bin and blends the change over up to 2 ms at the time edges.
- The display reads pre-fader source samples before clip gain or fades, with
  the louder channel in each frequency bin. It accepts unstretched mono and
  stereo clips in [pages](waveform-workflows.md) of 8,388,608 frames each. Consolidate stretched audio first. Sample edits create new session media
  and keep other clips and the original file intact. Each edit is undoable.

For example, attenuate a tone near 1 kHz by 12 dB between 1 s and 2 s of
clip 3 at 48 kHz.

```json
{"id":1,"method":"engine.execute","params":{"command":"clip.waveform_edit","params":{"clip":3,"operation":"band","start":48000,"end":96000,"low_hz":900,"high_hz":1100,"db":-12}}}
```

### Freehand selection and repair

Choose **Freehand selection** to trace an area on the spectrogram. The last
point connects back to the first. Apply band gain or repair the marked area.
With **Repair brush**, adjust the time and frequency radii of the rectangular
tip, then dab or drag. Each new stroke replaces the preview. To draw without a
pointer, enter a sample and frequency and choose **Add point** repeatedly.
Choose **Repair selection** to commit one undoable edit.

For `clip.waveform_edit`, supply `points` as up to 1024 pairs of page-relative
sample and Hz within the edit range instead of frequency limits. A polygon
needs at least three points. Edges follow the square-root frequency axis.
For a brush, include both radii (`brush_ms` from 1 to 500 and `brush_hz` from
1 to Nyquist). One point makes a dab. The interval must include the intended
tip extent, as processing stops at the interval boundaries.

Operation `repair` accepts a rectangle, polygon or brush. Optional `strength`
is a linear mix from 0 to 1 (default 1). The reference comes from the 2048
samples immediately before and after the entire interval, or one side if only
one is available. Leave clean audio on at least one side. The editor estimates
spectral levels between these references and retains local phase where
available. It works best on short disturbances against a steady background.
Details below the FFT resolution can smear or be missed.

```json
{"id":2,"method":"engine.execute","params":{"command":"clip.waveform_edit","params":{"clip":3,"operation":"repair","start":46080,"end":97920,"points":[[48000,1000],[96000,1100]],"brush_ms":40,"brush_hz":200,"strength":0.9}}}
```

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

`view.scroll_into_view {"track":"Bass"}` (a track id or name; without it, the first selected
track) brings the track to the top of the Edit window and the left of the Mix window, the same as
Scroll Into View in the track name menu. A window not on screen catches up when it is next shown. With `"reveal":true`, a hidden track, or one in a closed folder, is
shown first (`track.reveal`), as the Groups list's Tracks submenu does.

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

Plugin windows (#2242): `window.plugin {"track":"Vox","slot":"a"}` does what a click on a used
insert does. It shows the plugin in the one reusable window, replacing the plugin it showed (the
reply's `replaced`), and opens that window if none is open. With `"keep": true` (Shift-click) it
opens a kept window instead, which stays open while the reusable one changes. A slot whose window
is already open brings that window to the front. `slot` is the insert number from 0, its letter,
or `"instrument"`. `window.plugin_close {"track","slot"}` closes a window. `window.plugin_keep
{"track","slot","kept"}` switches an open window between kept and reusable, as the Keep this
window toggle does; making one reusable makes the old reusable window kept. Each reply gives the
slot's `window` (`"reusable"`, `"kept"` or null) and every open window in `windows`. These are
the window's own commands: `soundcraft-cli run` and a headless MCP session answer that they need
the open SoundCraft window. A slot whose plugin isn't installed has no window: `window.plugin`
refuses it. A plugin's own editor belongs to its slot's window: picking a hosted plugin for an
insert opens both, and the editor closes when the slot leaves the window (Hide All Floating
Windows included) and comes forward with it.

## Panel docking

Tracks and Groups, Clips, MIDI Editor, Memory Locations, and Undo History use movable panels. Commands target the active Edit or Mix view; floating panels stay inside the current viewport. Edit and Mix retain separate arrangements; Clips and MIDI Editor belong to Edit. Transport, plug-in, and specialist utility windows retain their existing hosts. The document/session view is protected.

The Edit window starts with Tracks and Groups in a 168-point column in a dock at the left edge, Clips in a 230-point column in a dock at the right edge, and the MIDI Editor under the session view between them. Both docks run the window's full height. Mix starts with Tracks and Groups docked at its left edge. Memory Locations and Undo History float. A dock column stacks tab groups top to bottom: a panel dropped on a group's middle joins it as a tab, on its upper or lower third stacks a new group above or below it, and at a column's edge makes a new column. A panel dropped at an empty window edge makes a dock there. Layouts, active tabs, panel visibility, and floating rectangles are saved with the app's existing UI preferences. These operations do not edit document contents.

Panel IDs: `tracks`, `clips`, `midi`, `memory`, `history`. The protected center is `canvas`.

`ui.dock` accepts `operation` and `panel`. Operations are `open`, `close`, `activate`, `float` (with finite positive `rect: [x, y, width, height]`), or `move` (with `target` and `zone: tab|center|left|right|top|bottom|above|below`; PascalCase names such as `Left` also parse). `open` and `activate` show a hidden panel at its saved location and bring a visible panel to the front. A panel with no saved location, or whose saved anchor cannot be restored, opens at its default place: Tracks and Groups and Clips join their dock's first group, or make that dock again at its default width when it is gone; the MIDI Editor opens under the session view; Memory Locations and Undo History float at their default rectangles. Center and `tab` group with the target; side zones split beside it; `above` and `below` stack the panel in a new group above or below a floating target's group. `ui.dock.reset` restores the default arrangement. Invalid moves return an error without changing the layout.

Invoke these UI commands through `engine.execute`, for example `{"command":"ui.dock","params":{"operation":"float","panel":"tracks","rect":[100,100,320,440]}}`.

Advanced `ui.dock` operations use the same validated transaction as pointer gestures:
`moveFloating` updates `rect`, `resizeSplit` accepts a boolean child `path` and
`size` (`{"Ratio":0.5}`, `{"FixedFirst":280}`, or `{"FixedSecond":280}`),
`setStackOpen` takes `open`, and `resizeStack` takes a point `height` or null.
A center `move` can include `before` (panel ID or null to append) for tab order.
The equivalent `{"action": ...}` form accepts a serialized shared docking action;
this is also the form emitted by the renderer. Protected-canvas and app-specific panel
rules apply equally to both forms.

The saved UI preferences and window configurations carry `docking_version`. Settings with no
version, or an older one, hold the split-frame layouts of earlier releases: they load with the
default Edit and Mix layouts and keep every other setting.

### Waveform coordinates

Use an optional zero-based page (8,388,608 frames each). Start and exclusive end are page-relative frame offsets. The limit applies per page. For example, clip frames 9,000,000 to 9,001,000 use page 1 and offsets 611392 to 612392. Edits are refused when a page boundary would cut through a fade. Preview repair uses the current brush or polygon and needs 2,048 unselected frames on one side. The editor can read adjacent pages for this context.

### Offline audio processors on the personal desktop channel

Use the local editor for external audio processing by default. To allow trusted
clients on the personal desktop control channel to start these workers, set
`SOUNDCRAFT_CONTROL_AUDIO_WORKERS=1` before starting SoundCraft. Leave the
variable unset when other users or untrusted applications can access the listener.
This setting does not grant worker access to folder-confined agents.
The built-in DSP stem separator runs without a worker.

## Waveform commands and document revisions

The browser Page API and open-window agents require the numeric
`waveform_revision` from `session.inspect` in the command's inner `params`
for `clip.wave*` and `file.wave*`. Inspect again after a change. The Page API
also requires it for `window.waveform_editor` through `engine.execute` or
`command`. Open-window agents cannot open or close the waveform editor
or start local audio processors. Use the local editor for selection gestures.

Personal desktop control binds queued waveform commands to the current revision
at submission. Include the inspected revision to guard against changes since
inspection. Only personal desktop control can opt into scripted processor launches.

Use a private output directory for WAV exports. The application refuses
existing destinations and checks file identity around publication. The
portable publication step uses filenames and assumes that no other process
can substitute entries in the directory. Inspect any unverified output
before retrying. An uncertain destination is never deleted automatically.

On the personal desktop channel, `engine.execute` and `command` accept either
`command` or `id`. The server withdraws a waveform command still in the queue
after 90 seconds. A change to the document revision before admission also
invalidates the request.

Once admitted, `clip.wave_stems`, `clip.wave_analyze` and `clip.wave_process`
keep their reply channel until the operation returns or the channel closes.
Every 90 seconds without a result the server sends a space before the JSON
object. Read the entire line including the final newline. These spaces keep
socket reads active and are part of the one reply. The desktop CLI still
limits a silent connection to 3,610 seconds for these commands to support
older servers.

Other admitted waveform commands get one extra 90-second interval. For
non-waveform commands the server stops waiting after 90 seconds and the
command can still run. If a result is unconfirmed or the connection closes,
check the session and destination before retrying a write.

For synchronous stem separation through desktop control, select at most 30 seconds and supply both endpoints. Use the editor queue for longer recordings.
