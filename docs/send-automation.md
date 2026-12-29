# Send pan and mute automation

Last reviewed: 2026-10-14. Last updated: 2026-12-25.

Bus sends read supported `SendPan` and `SendMute` automation during mixing. Pan automation
covers mono sources sent to ordinary stereo buses. Mute automation gates ordinary bus routes
using the existing channel-routing matrix.

## Reading and fallback

A valid nonempty lane in an automation mode that reads overrides the corresponding static send
control. A pan lane interpolates between knots and clamps finite values to -1 through 1. A mute
lane holds each knot's value, clamps to 0 through 1 and gates the send at values of at least 0.5.
Before the first knot, the reader holds its first value; at duplicate timestamps it uses the last
knot at that position.

Off mode, an absent or empty lane, nonfinite point values or decreasing timestamps use the
static control for the entire callback. This reader follows the existing mixer convention:
`lane.enabled` does not independently gate reading. Global lane-enable and suspension semantics
remain the existing mixer policy.

Each callback builds local forward cursors at the source-sample time represented by its send
buffer. Seeking, looping or rendering irregular chunks does not reuse a cursor from an earlier
callback. Reader initialization and per-frame lookup share that clock. Position, frame offset
and sample age are combined in widened arithmetic before clamping once to the supported bounds.

## Delay accounting

Audio send clocks account for processor-declared active insert latency and alignment already
applied to the selected buffer. Insert ages accumulate separately from the bounded delay-
compensation field; its safety cap does not shorten a send's clock. This assumes processors
report their delay accurately. Aux and folder sends also carry the upstream input bus's sample age, including
known ages propagated through nested Aux paths. Post-fader Aux buffers include their applied
alignment; the existing pre-fader Aux copy does not receive that alignment and uses its own age.
Pre-fader audio-track buffers do receive their existing pre-fader alignment.

Direct bus outputs contribute the age after any additional output delay. A send tap excludes
that later output delay, receiving processors and Master processing. Audio processing, routing,
delay-line placement and offline latency removal retain their existing behavior.

Bus age metadata is rebuilt with each block and introduces no new dynamic collection. Equal
known contribution ages retain a shared source clock. A sum of differently delayed contributors
has no single source age; mixed or overflowing age metadata retains the earlier render-position
clock for these send readers. This preserves the existing mixed-routing policy and does not
claim complete graph delay compensation. A send that is muted, or whose level is at the bottom,
puts nothing into its bus. One that its mute lane holds shut still counts with its age, so that
the curves stay where they are when it opens and shuts, but the Aux doesn't keep that age. The same
goes for a post-fader send or a direct output of a track whose own mute lane silences the track for a
whole block. While
nothing goes into the bus of an Aux, or while the Aux has no input, it keeps the upstream age of
what went in last, which it may still be playing. Where such an Aux plays into a
bus that gets other sound, too, only the age of the other sound counts. Sound that a processor
on it makes by itself is read with that age, too. The age is zero until something goes in, and
again after a stop or a locate and while the Aux is inactive: what a processor still holds then
takes the values at the new position. When delay compensation is off, a known path still
accounts for its actual processor delay.

No reader goes back past the position the transport was last moved to. Sound from before a seek
or a loop's jump that a processor still holds takes the values at the new position. While the
transport is stopped, the sound is the live input, and the lanes are read at the playhead for
the whole block.

Fader and send levels written during playback are stored by the same clock (`StripMeter::late`),
so a move comes back with the sound it was applied to.

## Moving the fader

A send's fader that is moved during playback gets to its new level over the next block, linearly
in dB, as the track's fader does. It starts at its own level in the first block after the transport
was moved, and when it wasn't in its slot, went to another bus or was on an inactive track in the
block before. A move made while the send is muted isn't heard later. With automation of its level,
the send follows the curve alone. Past the curve's last point its level holds, as a fader's does: when that
level changes, as it does while a ride is written, the send gets to the new one in the same way. So it does
from the curve to the first level of a ride that is made over it.

## Routing compatibility

Without a qualifying pan lane, routing uses the current static matrix. Mono sends retain their
static send pan; stereo sends retain their left/right routing even when a stored static send pan
is nonzero. Automated stereo-send pan is outside this contribution.

A supported mute lane can override the static send mute, including unmuting it. For post-fader
sends, track mute and the existing solo/VCA suppression still take precedence. Pre-fader sends
tap the signal before the track's mute, so those do not silence them: only the send's own mute
and its lane do. Pre-fader sends use the existing
pre-fader buffer, and post-fader sends use the existing processed buffer. The automation of the
send level is read at every sample too, like the automation of the track's volume, and shares the
clock of the send's pan and mute.

Mute gating preserves the ordinary matrix for mono folds, stereo and supported surround widths.
Ambisonic routes and non-bus sends keep their existing handling. Main outputs, master processing,
audio delay compensation, hosted-plugin parameter delivery and routing-error policies are unchanged.

## Callback work and verification

Pan gains are computed per sample only for supported automated mono-to-stereo sends. Mute uses
a stepped gate at each sample. Static routing matrices and gated-path sparse taps are prepared outside the
sample loop; automated mono-pan routing needs no matrix. The new helpers use local cursors and fixed
stack storage without introducing heap allocation.

Lane validity is scanned once per callback over its stored points. Worst-case callback CPU and
the allocation behavior of the complete mixer remain unmeasured.

Synthetic regressions exercise independent PCM expectations, all pan laws, mute knots, static
fallback, pre/post-fader routing, send level, irregular chunks, seek/loop behavior, hostile
timestamps and short buffers. Engine cases cover command history and native save/reopen.
Static stereo compatibility checks use nonzero stored send-pan values and unchanged routing
references.

Latency regressions cover the unrelated silent Maximizer case, pan and mute source clocks,
Aux pre/post taps, nested upstream paths, subsequent output/processor delay, mixed-age fallback,
negative positions and reset/seek behavior with synthetic audio.
Unit regressions also check insert-age accounting beyond the delay-compensation cap and age overflow.

This contribution is limited to these send readers and bus-routing branches.

## Revision history

- 2026-12-22: The automation of the send level is read at every sample.
- 2026-10-14: Document supported bus-send automation, fallback, stereo compatibility and callback-work limits.
- 2026-10-14: Account for the actual delayed send tap and known upstream bus ages; retain mixed-age timing limits.
- 2026-12-23: Send level reads at the time of the sound it is applied to, as the send's pan and mute do. Readers stop at the last jump.
- 2026-12-24: While stopped, every lane keeps its value at the playhead for the whole block.
