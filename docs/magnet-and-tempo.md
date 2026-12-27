# Magnet and song tempo

## Magnet (J)

The magnet button is beside the grid value. With it on, clips, their edges and fades, the Edit cursor and selections that are
dragged within ten points of a grid line go to it; further away they move freely. Hold Ctrl to let go for a moment. It works in
Shuffle, Slip and Spot. Grid mode always goes to the lines, so the button is lit there, and switching it off chooses Slip.

The MIDI Editor and the Audio Editor have a magnet of their own, on the same key. In the MIDI Editor it is on at first and notes
always go to the grid; off, they move by single ticks.

## Song tempo

Right-click an audio clip › Detect Tempo…, or Event › Detect Tempo…. The clip is listened to off the UI thread, and the window shows:

- the tempo, and whether it is steady or what it varies between. A very slow or fast song may be counted at twice or half its
  tempo: *× 2* and *÷ 2* change that.
- where the first bar begins, a guess from the bass and the chords: the arrows move it by a beat. Bars are taken to have four beats
  until *Beats per Bar* says otherwise.
- one tempo for the whole song, or one for each bar, so that the grid follows players without a click.
- whether the clip moves, so that its first bar begins on a bar line, or nothing moves and the bars before the first are as long as
  it takes.

*Put the Session on This Tempo* replaces the session's tempos and meters, in one undo step.

The beats are found in `crates/dsp/src/tempo.rs`: what gets louder in 28 bands, the time after which that repeats, and the path of
beats that fits both best, each then put on the attack beside it. `clip.detect_tempo` and `event.tempo_from_beats`
(`crates/engine/src/cmd/tempo_find.rs`) do the same without the window.
