# Console Color

Each audio strip of the Mix window has a switch and a Dry/Wet knob (*Analog character* when pointed at), 0 to 100 %, for the light saturation
of a large analogue console.

- Drag the knob (Ctrl for fine), type the amount under it, or use the arrow keys. A double-click sets 50 %.
- Alt reaches all the tracks, Alt+Shift the selected ones. The right-click menu does the same, opens the effect's window (Drive, and
  the balance of 2nd and 3rd harmonic) and removes it.
- *Options > Activate Analog Saturation* turns it on or off on all the tracks that have it, to compare. *View > Mix Window Views >
  Analog Saturation* hides the section.

It is an insert, `console_color`, put in the last free slot (J first), after the other effects and before the fader, so that it is
saved, copied, automated and bounced as they are. It answers to level: a louder sound is colored more.

## What it does

The curves (Spiral and Density) and the 17 Hz high-pass, whose capacitor changes with the sound, are those of Channel9 by Airwindows
(Chris Johnson, MIT), rewritten. Its settings for such consoles are, in its author's words, calibrated amounts of simple processes and
not an emulation; nor is this. What differs:

- a second harmonic: Channel's curves are symmetrical and have none, while a published analysis of a 4000 E strip finds it the
  strongest, near -60 dB for a full-scale tone. Here that is 10 %.
- soft sounds keep their level (Channel makes them 2 dB louder at full).
- the curves are worked out at twice the rate below 120 kHz, so harmonics don't fold back; the ultrasonic filter isn't needed. It
  takes 3 samples (2 at 88.2 and 96 kHz, none above), made up for by delay compensation.
- the slew clipper is left out: at that console's setting its author has it almost never act.

Measured at 48 kHz on a 1 kHz tone at -12 dBFS and 100 %: 2nd harmonic -54 dB, 3rd -48 dB, below that everything folded back is under
-75 dB. Level stays within 0.4 dB when soft; a stereo track takes about 0.5 % of a core.

`crates/dsp/src/plugins/console.rs`, `crates/engine/src/cmd/console_color.rs`, `crates/ui-egui/src/mix_window/console.rs`.
