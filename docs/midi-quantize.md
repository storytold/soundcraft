# MIDI Quantize

Open Event > MIDI Operations and choose Quantize to configure the grid,
strength and swing. A dot selects a dotted division and `t` a triplet.
The target selects note starts, ends or both. Start-only quantization keeps
note lengths; end-only leaves starts in place.

Include within and Exclude within are percentages of half the grid spacing.
Notes farther away than the include threshold or closer than the exclude
threshold are left alone. When quantizing ends only, distance is measured
from the end. When quantizing both, the start determines eligibility.
Grid offset shifts the grid origin by signed ticks. Randomize adds a
repeatable displacement up to the chosen percentage of half a grid step.

The `event.quantize` command accepts the same options as percentages,
except `offset_ticks`, which is a signed tick count. Omitted options retain
the original start-only, full-strength behavior. The command operates on
the supplied clips or the current clip selection and is undoable.
