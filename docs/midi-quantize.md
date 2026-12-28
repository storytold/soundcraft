# MIDI Quantize

Open the Quantize dialog with Alt+0 (Event > MIDI Operations > Quantize...), or
open the MIDI Operations window and choose Quantize, to configure the grid,
strength and swing. A dot selects a dotted division and `t` a triplet.
The target selects note starts, ends or both. Start-only quantization keeps
note lengths; end-only leaves starts in place.

Include within and Exclude within are percentages of half the grid spacing.
Notes farther away than the include threshold or closer than the exclude
threshold are left alone. When quantizing ends only, distance is measured
from the end. When quantizing both, the start determines eligibility.
Grid offset shifts the grid origin by signed ticks. Randomize adds a
repeatable displacement up to the chosen percentage of half a grid step.

With End or Both, a note whose end would land on or before its start ends on
the first grid line after the start, so a short hit keeps one grid step.

The dialog and MIDI Operations act on the notes selected in the piano roll
when the roll is in front, shows the clip, and that clip is the only clip the
selection resolves to; the dialog and the window name the target. In every
other case they act on the selected clips, and the dialog refuses to run when
none is selected. The piano roll selection stays on its notes when Quantize
re-sorts a clip, and when a command such as Step Input or Merge MIDI adds notes
to it.

The `event.quantize` command accepts the same options as percentages,
except `offset_ticks`, which is a signed tick count. Omitted options retain
the original start-only, full-strength behavior. The command operates on
the supplied clips or the current clip selection, in the app as well as
headless, and is undoable. To quantize only some notes, pass `clip` and
`indices` (note positions in the clip).
