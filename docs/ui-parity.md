# UI parity

> **Last reviewed:** 2026-10-25 · **Last updated:** 2027-01-02 · **Change:** minor (the MIDI Keyboard window plays from the computer keyboard; previously minor: I/O Setup: LFE low-pass for surround panner sends; previously minor: Loudness window: live LUFS and true peak of the main mix; previously minor: drag an insert, a send or an instrument to move it, Option/Alt-drag to copy it, #2000; previously minor: Send › new track...) · **Target:** Avid Pro Tools Ultimate 2026.4.1

How SoundCraft feels in the hands of a Pro Tools user: tools, modes, modifiers, shortcuts,
windows, meters. Measured from `crates/model/src/session.rs` (tools, modes), the command
registry (shortcuts), `crates/ui-egui/src` (windows, gestures) and user issues; compared with
reference screenshots kept locally under `plan/protools/screenshots/` (16, never committed).

**UI/UX fidelity: ~55 % ready** (estimated). Remaining ≈ 60–100 h.

Legend: ✅ matches · 🟡 partial · ❌ missing.

## Tools and modes

| Feature | Status | Notes |
|---|---|---|
| Tools: Zoom, Trim, Selector, Grabber, Scrubber, Pencil, Smart (7) | ✅ present | Trim variants (TCE, loop, scrub trim) and Grabber variants (separation, object) partial; Multitool fade/trim handles don't adjust audio (#5) |
| Smart-tool Fade In / Fade Out drag bounds and preview | ✅ | One thin curve replaces the dragged side's previous curve and matches its appearance after release; bounded to the clip, including full-clip fades. Hovering the curve's upper endpoint shows the fade cursor and lets the existing fade be dragged |
| Fade midpoint curvature | ✅ | Visible fades retain a small midpoint handle in Smart mode, including after release and extreme bends. Hover shows the vertical resize cursor; repeated drags change curvature without changing length. Curves sample at physical-pixel resolution; preview, playback and bounce share the envelope. Length drags retain curvature |
| Live waveform fade preview | ✅ | Waveform amplitude updates during fade-length and midpoint-curvature drags, sharing the curve's temporary envelope. Mono/stereo, waveform styles, zoom and clip gain remain effective; release preserves the displayed waveform with one undo step and cached peaks |
| Edit modes: Shuffle, Slip, Spot, Grid (absolute/relative) | ✅ | Spot dialog present |
| Grid and nudge values, all timebases | ✅ | Bars/Beats, Min:Secs, Timecode, Feet+Frames, Samples |
| Zoom Toggle | 🟡 | E (Commands focus) and the button zoom to the edit selection with Fit To Window heights and back; Alt+Shift+E and Alt-click cancel it and keep the view. The Zoom Toggle preferences (Vertical Zoom, Horizontal Zoom, Track Height, Track View, Separate Grid Settings When Zoomed In, Zoom Toggle Follows Edit Selection, Remove Range Selection After Zooming In) are not present |
| Keyboard focus modes (Commands, Clip List, Groups) | 🟡 | Commands focus single-key editing ✅; list focus partial |
| Link timeline/edit, link track/edit, Tab to transient, insertion follows playback | ✅ | |
| Mirrored MIDI, MIDI merge, layered editing | 🟡 | Stored and partly honoured |

## Keyboard and mouse

| Feature | Status | Notes |
|---|---|---|
| Default shortcuts | 🟡 146 bound (measured: distinct `Some("…")` shortcuts in the registry) Delete and Backspace clear the edit selection in the Edit window like Edit › Clear (#404). | Pro Tools' default set is several hundred incl. numeric keypad and focus keys. Collisions: Mix/Edit toggle vs zoom (#144), Heal (#140), Export (#7) |
| Ctrl as Cmd on Windows/Linux | ✅ since #15, #41 still open in some builds | #62 shows Ctrl in labels |
| Numeric keypad transport and memory-location recall | 🟡 | Classic / Transport / Shuttle modes not all present |
| Modifier gestures (Alt for all tracks, Shift-Alt for selected, Cmd-click fine faders, Ctrl-click defaults) | 🟡 | Main ones on faders and pan; not across every control |
| Scroll/zoom: wheel, trackpad pinch | 🟡 | Anchored trackpad zoom in open PRs #112, #137 |
| Drag and drop: Clip List → tracks, files → tracks | ✅ macOS/Windows; 🟡 Wayland (PR #150) | An audio file dragged in from outside lands where it is released: on the audio track under the pointer, or on new tracks below the last one (#2234). While it hovers, a ghost clip of its length shows where; the pointer is followed during the drag on macOS, and the file lands where the ghost was last shown. Where the system reports no pointer during a file drag there is no ghost and the file imports at the edit selection, as before; so does a file dropped in the browser. Released on an alternate playlist lane, the file goes onto the track's active playlist, and the ghost is shown there |
| Context menus (clip, track name, ruler, Clip List) | 🟡 | Clip and track menus exist; depth lower than Pro Tools'; Clip List delete (#4); track name ▸ Scroll Into View (Edit top, Mix left) |
| Drag across checkboxes to check or uncheck several | ✅ | #399; every checkbox, as in the other Craft apps |
| MIDI Keyboard window plays from the computer keyboard | ✅ | #1209; A–K one octave, Z/X octave, C/V velocity (Reference Guide p.827); a Computer Keyboard switch in the window; while on, those keys do not run single-key shortcuts |

## Windows and panels

| Window | Status | Notes |
|---|---|---|
| Edit window: rulers, track headers, view columns, Clip List, Groups, Tracks list | ✅ | Track Pin (new in 2026.4) ✅ (`track.pin`); the Clip List can show only whole files or only clips; Tracks and Groups and the Clip List sit in full-height dock columns at the window's sides |
| Mix window: strips, views (inserts, sends, I/O, comments, EQ curve, preamps, instruments) | ✅ | Narrow Mix ✅; Mix and Edit on screen at once (Window › Mix in Separate Window, its own native window) ✅, with the shortcuts working in both, except the keys that change what only Edit shows (Delete, nudge, the single keys), and the Mix/Edit key bringing the other one forward (#635) ✅; drag an insert to another slot or track to move it, Option/Alt-drag to copy it, or the insert menu's Move to / Copy to (#2000) ✅; the same for sends, dragged by their letter, refusing a drop that would loop (#2000) ✅; and for an instrument or MIDI track's instrument, onto another instrument or MIDI track (#2000, #2886) ✅; a send's "new track..." makes an Aux Input fed by a new bus of its name (`mix.send_new_track`) ✅, but not Pro Tools' Audio or Instrument track there, which don't play a bus input here; Delay Compensation view, HEAT and the Object view (no object routing yet) missing |
| MIDI Editor, Score Editor, Event List | 🟡 | Dock height bug fixed (#113); notation editing shallow |
| Transport, Big Counter, Memory Locations, Automation, Video, Universe, Renderer, UI Customization | ✅ present | Video in an OS window of its own (Window › Video in Separate Window), full screen by double-click or the picture's own menu (secondary click), Esc to leave ✅; not offered where the backend has no OS windows (the web build), where the commands answer "not supported" |
| Loudness (opened from Search) | 🟡 | Momentary, short-term and integrated LUFS, highest momentary loudness and true peak of the main mix during playback, as numbers and bars, measured after the master fader and without the click, as a bounce reports them; Reset starts them again (#1633). Commands `window.loudness`, `meters.loudness`, `meters.loudness_reset`. Not in the Window menu (it follows the Pro Tools catalog); no loudness range (LRA), targets or history graph |
| Workspace / sound browser with previews | 🟡 | The Workspace window lists a folder with each file's waveform, length, format, rate, channels and date, sorts and searches it, and plays an audio file from any spot of its waveform before it is imported (`file.preview_audio`) or dragged onto a track, with Loop, Auto Play and a level of its own, next to favorite folders, the standard folders and the drives; no tags, and no search across folders (G-16) |
| I/O Setup | 🟡 | Busses and output paths with format and first hardware channel; Default restores the device's default output paths; no input mapping (G-01); LFE low-pass (Off, 80 Hz, 120 Hz) for what surround panners send to the LFE (#1311) |
| Preferences | 🟡 | Many settings stored, fewer honoured |
| Window configurations, Tile/Cascade | 🟡 | Configurations ✅; Tile/Cascade in PR #151 |
| Plugin windows | 🟡 | Generic parameter sliders; Pro Tools plugins have bespoke GUIs (#138 asks for skeuomorphic design); multi-page plugin views (#6); Alt/Option-click returns a parameter to its default; native windows of their own, also on another monitor (Window › Plugins in Separate Windows) ✅ |
| A plugin opens when it's inserted | ✅ | #486; a hosted plugin's own editor, else its plugin window |
| One header on every plugin window | 🟡 | Menus for the track, the insert and the plugin, the track's automation mode, Bypass, the presets with a list, arrows and Save, A/B, Copy and Paste for settings, and a menu with Skin, the preset files, Make Inactive and Remove; `window.plugin_preset`, `window.plugin_presets`, `window.plugin_compare`, `window.plugin_copy_settings`, `window.plugin_paste_settings`. A hosted plugin's presets, A/B and Copy hold its own state too. Not yet: the side-chain key and a safe switch for the plugin's automation |
| One reusable plugin window, kept extras | ✅ | #2242; a click on an insert shows it in the reusable window, a second click closes it, Shift-click keeps an extra window, Keep this window switches; `window.plugin`, `window.plugin_close`, `window.plugin_keep`. `window.plugin_ask_again` asks a plugin for its settings again that SoundCraft once stopped responding on (its window says so and has the button). Instrument slots too. A hosted plugin's own editor opens with its slot's window, on every click as on inserting (#2683), closes with it and comes forward with it. On Windows and X11 the editor stands inside that window, under its header; on macOS and Wayland it still has a window of its own beside it (#1043, #2689) |
| Command palette (Search) | ✅ | Over every command |

## Look and meters

| Feature | Status | Notes |
|---|---|---|
| Dark theme close to Pro Tools' | ✅ | Light theme (#32) and live system appearance (#85) beyond Pro Tools |
| Interface scaling | 🟡 | Slider in PR #147 |
| Meter types and ballistics (peak, RMS, VU, K-scales, gain reduction) | 🟡 | Peak/RMS; meter type choice and GR meters partial |
| Clip indicators, track colours, waveform views (peak/power/rectified/outlines) | ✅ | |
| Fader resolution, fine adjust, numeric entry | 🟡 | Ctrl/Cmd-drag moves the faders, the Strip Silence sliders and their value boxes, plugin parameter sliders, the Clip Effects sliders and the AudioSuite sliders a tenth as far |
| macOS system menu bar | ✅ | #10; items show their Command and Control shortcuts (#706) |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-27 | minor | Plugin windows: Plugins in Separate Windows, so they can stand on another monitor. Readiness estimate unchanged |
| 2026-11-27 | minor | The MIDI Keyboard window plays from the computer keyboard (#1209). Readiness estimate unchanged |
| 2026-12-23 | minor | Mix in Separate Window: the shortcuts work in the Mix window too, except the keys that change what only Edit shows, and the Mix/Edit key brings the other window forward (#635). Readiness estimate unchanged |
| 2026-12-21 | minor | I/O Setup: LFE low-pass, a session setting that low-passes (24 dB/octave) what surround panners send to the LFE (`mix.lfe_lowpass`, #1311). Readiness estimate unchanged |
| 2026-12-21 | minor | Loudness window (opened from Search): momentary, short-term and integrated LUFS, highest momentary loudness and true peak of the main mix during playback, with Reset (#1633). Readiness estimate unchanged |
| 2026-12-14 | minor | Drag an instrument track's instrument onto another instrument track to move it, Option/Alt-drag to copy it, with its settings and plugin state; an instrument dropped on an insert slot, or an insert on the instrument slot, is refused with the reason under the slot (#2000). Readiness estimate unchanged |
| 2026-12-14 | minor | Drag a send by its letter to move it, Option/Alt-drag to copy it, across slots and tracks, with its bus, level, pan, pre/post, mute and automation; a drop that would feed a track back into itself is refused, with the reason in a notice under the slot (#2000). Readiness estimate unchanged |
| 2026-12-14 | minor | Drag an insert to move it, Option/Alt-drag to copy it, across slots and tracks, with its settings, plugin state and automation (#2000, carrying #659). Readiness estimate unchanged |
| 2026-12-09 | minor | Import Video reads the movie and decodes its soundtrack in the background, in the same queue as Import Audio. Readiness estimate unchanged |
| 2026-12-09 | minor | Audio files dragged in from outside land on the track and at the time they are released, and a ghost clip shows where while they hover (#2234). Readiness estimate unchanged |
| 2026-12-09 | minor | Video window: Video in Separate Window, with full screen; its place is remembered. Readiness estimate unchanged |
| 2026-11-13 | minor | Mix window row: a send's destination menu has "new track...", which makes the track and a bus of the same name, as in Pro Tools. Readiness estimate unchanged |
| 2026-10-30 | minor | macOS menu bar: items show their keyboard shortcuts (Command and Control chords). Readiness estimate unchanged |
| 2026-10-27 | minor | Clip Effects gain supports Alt/Option-click reset to 0 dB and Ctrl/Cmd fine adjustment. Readiness estimate unchanged |
| 2026-10-25 | minor | Zoom Toggle row: Alt+Shift+E and Alt-click cancel Zoom Toggle and keep the view. Readiness estimate unchanged |
| 2026-10-25 | minor | Edit and Mix windows: Tracks and Groups and Clips in full-height dock columns. Readiness estimate unchanged |
| 2026-10-24 | minor | Plugin parameters: Alt/Option-click returns one to its default. Readiness estimate unchanged |
| 2026-10-24 | minor | Plugin parameter sliders: Ctrl/Cmd-drag moves them a tenth as far. Readiness estimate unchanged |
| 2026-10-24 | minor | Strip Silence sliders: Ctrl/Cmd-drag moves them a tenth as far. Readiness estimate unchanged |
| 2026-10-20 | minor | Preferences uses one fixed non-scrolling size with compact stacked choices, removes the duplicate meter-type list, and command-backs visual-effects reduction and undo depth alongside the UI theme |
| 2026-10-19 | minor | Preferences opens from Setup with nine searchable pages, compact grouped controls, staged apply/cancel, platform tab shortcuts and disabled placeholders for unavailable settings |
| 2026-10-16 | minor | Track name menu: Scroll Into View brings the track to the top of the Edit window and the left of the Mix. Readiness estimate unchanged |
| 2026-10-13 | minor | A plugin opens when it's inserted (#486) |
| 2026-10-13 | trivial | Delete / Backspace clear the edit selection (#404) |
| 2026-10-13 | minor | Drag across checkboxes (#399) |
| 2026-10-13 | minor | Waveforms and fade curves share temporary envelopes during drag, without rebuilding media or editing the document before release. Readiness estimate unchanged |
| 2026-10-13 | minor | Fade curves use bounded physical-pixel sampling; midpoint handles stay visible and inside the clip, with repeat-drag coverage after extreme bends. Readiness estimate unchanged |
| 2026-10-13 | minor | Continuous fade curvature from a midpoint drag, shared UI/audio envelope, one-step undo and saved session data. Readiness estimate unchanged |
| 2026-10-13 | minor | Existing fades have draggable upper endpoints with matching hover/drag cursors, including at adjacent clip boundaries. Readiness estimate unchanged |
| 2026-10-13 | minor | Fade drags use the same thin S-curve renderer as committed fades, replacing the dragged side's old curve. Readiness estimate unchanged |
| 2026-10-13 | minor | Bounded Smart-tool fade previews and commits; full-clip fades target only the dragged clip and side. Readiness estimate unchanged |
| 2026-10-12 | minor | Mix window: Mix in Separate Window (Edit and Mix on screen at once) |
| 2026-10-10 | major | Created: tools, modes, shortcuts, windows and meters checklist against Pro Tools 2026.4.1 |
