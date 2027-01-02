# Track Commit channel-format integrity

**Last reviewed:** 2026-12-30 · **Last updated:** 2026-12-30

Track Commit retains the source track's exact `ChannelFormat`, including surround, height and
ambisonic layouts. Only a mono Instrument track gets a stereo one instead (see below). Channel
count alone cannot identify a layout: 5.1 and 6.0 both have six channels, while Quad, LCRS and
first-order ambisonics all have four.

The shared pre-fader renderer returns audio in the format of the track's strip, which is the
track's own layout but for that one kind of track. Commit gives the new audio track that format
and checks the returned channel count and frame count before adding the source or hiding the
original track. The renderer carries every declared format, up to 7th-order Ambisonics with 64
channels. The render goes on for two seconds after the last clip, or after its last note if that ends later, and then until the track has rung out (30 s at most), so the tail
of a reverb or delay is whole. A steady sound that is still there then, such as the noise of a tape or dither plugin, is not a tail: the render ends
where the tail has sunk into it, after those two seconds at the earliest. Its length uses checked arithmetic; overflowing ranges or requests beyond the renderer’s sample limit return
an error. A command committing several tracks rolls back all of them if any selected track
fails.

One kind of track gets another format. An instrument plays in stereo on a mono Instrument track,
too, so the new track is stereo. The one panner of the old track becomes the two of the new one,
which put the channels where the mixer put them before: left and right with the panner in the
middle, and both on a side with the panner there. Its curve becomes two, each with a corner where
the old one crosses the middle. A mono MIDI track with an instrument sounds in mono and stays mono.

The new track takes the old one's place in the mix. The clip holds the sound behind the inserts,
so the input trim, the polarity and the inserts with their automation are used up. Everything
from the fader on goes to the new track with its automation: volume, trim lane, pan, mute, solo,
Solo Safe, VCA Master, automation mode, output and sends. None of it is rendered into the clip.
The new track also joins the groups of the old one.
A track that is inactive, such as the original after a Commit, is skipped, so it cannot hand its solo or
VCA membership to a silent copy.

The points of the curves stay where they were drawn. Behind an instrument or inserts that make the
sound late, the mixer reads a curve where the sound comes from on the timeline (`send-automation.md`),
and that is where the sound is in the new clip. In two cases the clip itself is late, and the points
move with the sound:

- With Delay Compensation off, the clip keeps the delay of the inserts.
- When insert delay changes during a track, Commit uses the wait available from parallel paths at
  the start. For example, with a 10 ms wait and a 5 ms return, the track can add 5 ms of lookahead
  before the path through that return changes the mix's delay. A return still counts when it
  reaches Main through a track monitoring its bus. If the track plays only on named outputs,
  Commit uses their timing, including channels they share with Main. It assumes all configured
  outputs fit on the device.

  Commit measures the other paths once. If their delay changes, or this track takes longer than
  they do, the mix can still move. When the same clip feeds Main and a separate cue with different
  waits, Commit follows Main. A dry signal and a delayed send can also differ briefly at a change
  because they share one committed clip.
  If a track monitors a bus and a cue shares device channels with Main, playback can delay Main
  longer than Commit expects. The committed track can then shift briefly when lookahead changes.

The mixer reads pan in steps of 64 samples, so a moved pan curve matches the mix before the Commit to
within such a step. A moved curve is cut at the start and the end of the timeline and keeps its value
there. The curves of a VCA Master belong to all of its members and are not moved.

The regression fixtures use distinct bipolar signals on each channel across all
declared formats, with an insert applied before committing. Additional cases check
bus/send routing, undo/redo, session save/reopen and float WAV export, including its output
speaker mask.

Mono uses a two-channel frame limit because the existing renderer temporarily targets stereo
before folding back to mono. This frame limit does not bound total process memory. The shared
mono renderer’s -3 dB center-pan gain followed by `SQRT_2` compensation produces approximately
+0.0103 dB gain; the signal fixture accounts for that existing processing behavior.

Session track metadata retains the exact layout. Generic source WAV saving still infers its
channel mask from channel count. This change preserves the shared renderer
and the existing commit options.

Implementation: `crates/engine/src/io/render.rs::commit_track` and
`crates/mix/src/offline.rs::render_track_pre_fader`. Regression fixtures:
`crates/engine/tests/it/commit_multichannel.rs` and `crates/engine/tests/it/commit_mix.rs`.

## Revision history

| Date | Change |
|---|---|
| 2026-12-30 | Explain delay changes on monitored buses and separate cue outputs. |
| 2026-12-24 | A mono Instrument track gets a stereo track, with both channels of its instrument. |
| 2026-12-24 | The new track takes over all settings from the fader on, with their automation, and joins the groups of the old one; a VCA Master and the trim lane are no longer rendered into the clip. Points move only where the clip itself is late. |
| 2026-10-13 | Refresh against current main; document source-supported format checks, existing renderer limits and regression fixtures. |
| 2026-10-12 | Preserve exact committed formats and reject incomplete or unsupported-width renders; add channel-signal, routing, persistence/export and rollback coverage. |
