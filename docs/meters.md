# Meters

Two tabs beside Clips, on the right of the Edit window (*Window > Track Meter* and *Main Meter* show and hide them):

- **Track Meter**: the level of the selected track, top to bottom, with its scale, its highest peak and RESET.
- **Main Meter**: the level of the main mix after the master fader, and its loudness. The same loudness block is beside the first
  Master track's fader in the Mix window.

The loudness block shows one measure at a time, from a drop-down:

| | | |
|---|---|---|
| M | Momentary | the last 0.4 s, and its highest |
| S | Short-term | the last 3 s, and its highest |
| I | Integrated | the whole since RESET, gated |
| LRA | Loudness range | how far apart the soft and loud passages are, from 3 s on |

**True Peak** is always under it, in red above -1 dBTP, the most EBU R 128 allows. **RESET** starts a new analysis: highest values,
Integrated, LRA and True Peak. Press it, play the song from start to end, and read I. The metronome is never measured.

ITU-R BS.1770-4, EBU Tech 3341 and 3342; `crates/dsp/src/meter.rs`, `crates/ui-egui/src/level_panels.rs`. Against ffmpeg's `ebur128`
on 20 s of noise at ten levels: Integrated -16.7 LUFS and True Peak -4.6 dBTP in both, LRA 9.2 LU for 9.3.

The button with three faders in a track's header (*Show in the Mix window*) opens the Mix window with that track's strip in view and
its fader outlined, until something is pressed there.
