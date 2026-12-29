# Control surfaces

Setup › Control Surfaces… connects units that speak Mackie Control (MCU): faders, knobs, keys, displays and meters work
the mixer and the transport, and follow them. The protocol is in `crates/playback/src/mcu.rs`, what the controls do in
`crates/ui-egui/src/surface.rs`.

## Connecting

1. Put the unit in its Mackie Control mode (on most: MC or MCU, over USB).
2. Open Setup › Control Surfaces… and press **Detect**. A unit it doesn't know is added by hand with its two MIDI ports.
3. Several units stand side by side in the order of the list. Tick **Extender** for one that has only eight strips.

The ports of a surface are its own: what it sends is not recorded as MIDI. Units plugged in or out later are followed.

| Unit | Setting |
| --- | --- |
| Behringer X-Touch, X-Touch Extender | Mode MC, interface USB. The displays take the tracks' colours. |
| SSL UF8 | In SSL 360°, a DAW layer in MCU mode. Layer 1 is on `SSL V-MIDI Port 1`; a second UF8 is on port 2, as an extender. |
| SSL UC1 | Works the maker's own plug-ins through SSL 360°, not a mixer over MCU. |
| Stream Deck | A MIDI plug-in for it and a virtual MIDI port, or its own keyboard shortcuts. Any key can be learned. |

## What the controls do

- **Faders**: volume, the master fader the Master track. While a finger is on one, Touch and Latch write automation, and
  the ride is one undo step. Flip swaps faders and knobs.
- **Knobs**: Pan (Shift: the right side of a stereo track), Send (again: the next send), Plugin (again: the next plug-in of
  the selected track, Channel left and right for its pages), EQ, Instrument. Pressing a knob resets it.
- **Rec, Solo, Mute, Select** of each strip. With Shift, Select adds a track to the selection.
- **Bank, Channel**: eight tracks a unit, or one.
- **Transport**, Cycle, Click, Marker, Solo (clears all solos), Save, Undo (Shift: Redo), Read, Write, Touch, Latch, Trim.
- **Arrows**: the track before or after, the marker before or after; with Zoom on, track height and zoom.
- **Wheel**: moves the playhead, finely with Scrub on.

**Learn a Key** gives any key a command of the menus instead.

`ui.control_surfaces` reads and sets all this over the control protocol.

## Tested

With the protocol's messages in memory, both ways. No unit was at hand.
