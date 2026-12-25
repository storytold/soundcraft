# Safe Heal Separation

Last reviewed: 2026-12-17. Last updated: 2026-12-23.

`edit.heal` joins compatible audio clips across selected separations or cut gaps. It plans the
operation without changing the document, then applies accepted joins as one undoable command.
The result retains `healed` and adds `skipped` entries with track, left/right clip IDs and a reason.

## Compatible pairs

The clips must be neighbours in time on the active playlist (Heal walks them in time order even
if the playlist is stored out of order), without overlap, and continue the same
source across the intervening timeline span. Their gain must be finite and equal within 1e-6 dB (the f32 rounding left by nudging a
clip's gain up and back down), mute states
must agree, and positive finite stretch factors must match within the existing 1e-9 tolerance.
Their Clip Effects must be the same, as those of the pieces of one clip are; the joined clip keeps them.
The selected range must span the left end and right start; a point selection checks the seam
around that position using saturating arithmetic.

Cut gaps, matching stretch and gain envelopes are healed as before.
A cut-gap join restores the intervening source material. A stretched join gives back the clip as it
was before the split: it reads the source from the left clip's offset, so a split whose right
offset was rounded to a whole source sample is undone exactly. Each split rounds the right piece's
offset from the piece it cut, and that piece keeps its start and offset. Walking left to right, the
piece a split cut is always the previous piece or one that piece was itself cut from, so Heal keeps
that line of pieces and checks each new piece, exactly, against the offset a split would give it
from one of them; the pieces above the match drop out of the line. A chain is joined only when one
order of splits explains every offset in it, so a chain of splits, made in any order, heals back to
the original clip. A piece that was moved or trimmed after its split, so that its offset
only fits a piece another split order would need, is refused (`not_contiguous`) and left as it is,
with any other seams still healed in the same undo step. The line of pieces starts at the
selection: a stretched piece whose parent piece lies outside the selected range is refused
(`not_contiguous`), and healing a wider range joins it. Unstretched pieces must meet their left
neighbour exactly. Envelopes retain their existing join algorithm, including pins at both audible seam
edges. Their points must be ordered and finite, and shifted offsets must not overflow.

The left clip keeps its identity and presentation metadata. Selection of a removed right clip
moves to the surviving left clip, with duplicate selections removed. A chain of accepted joins
is one Undo/Redo step. Source audio remains shared and unchanged; Heal performs no file I/O,
encoding, resampling or audio rendering.

## Refusals and unchanged operations

Heal leaves incompatible material in place. It refuses non-audio content, nonpositive lengths,
negative positions or offsets, duplicate clip IDs, arithmetic overflow, noncontiguous source
positions, different sources, gain/mute mismatches, invalid or mismatched stretch, a fade at the
seam, malformed envelopes, locks,
groups, loop identities, different Clip Effects and other recognized per-clip processing or
performance references.

A fade-out on the left clip or a fade-in on the right clip sits at the seam; joining would drop
it and change the sound, so that pair is refused. The outer fades (the left clip's fade-in and
the right clip's fade-out) stay on the joined clip. A split inside a fade clamps that fade to the
piece, and the original length is not stored, so a fade that fills its whole piece is refused too. Loop identities are refused so a later Unloop operation keeps its
original meaning. These conditions are reported rather than silently flattened or discarded.

When no pair is accepted, the command does not obtain mutable document access, reorder the
playlist, replace its Arc, change its revision/dirty state, add an Undo step or consume pending
Redo. Normal command-journal handling continues; Heal does not introduce a separate journal policy.
In a mixed selection, accepted joins apply while refused pairs remain represented in the report.

## Command

```json
{"command":"edit.heal","params":{"tracks":[1],"start":120,"end":240}}
```

`tracks`, `start` and `end` use the existing edit-command selection defaults. The Edit menu,
keyboard shortcut and programmatic calls dispatch the same command.

Common refusal reasons include `not_contiguous`, `different_source`, `gain_mismatch`,
`mute_mismatch`, `unsupported_content`, `unsupported_stretch`, `unsupported_fade`,
`unsupported_envelope`, `locked`, `grouped`, `looped` and `clip_metadata`. Malformed data may
report `invalid_clip`, `duplicate_id` or `arithmetic_overflow`.

## Verification and scope

Synthetic regression cases cover mono/stereo sample equality, source offsets, gain/mute,
selection remapping, one Undo/Redo step, refusals that preserve pending Redo, malformed IDs,
checked arithmetic, fades at the seam, outer fades kept, playlists stored out of time order,
stretched splits given back exactly in every split order, pieces moved or trimmed after a split refused while the other seams heal, and unchanged no-op playlists. Existing cut-gap, stretched-clip and envelope cases are retained; a command-level combined case also
checks selection remapping, shared source identity and one Undo/Redo step. Independent in-memory
headroom checks compare rendered samples, original PCM bits and shared source identity.
Current loop-identity checks cover either or both sides of a seam.

Exact rendered-sample equality is established for adjacent unprocessed audio joins. Cut-gap
joins deliberately restore removed material. Enveloped joins keep each sample's gain; the
renderer steps gain every 32 samples, so an envelope or fade may render with slightly different
gain steps once the seam is gone.
This contribution changes audio Heal planning and command application; it does not alter the
renderer, MIDI editing, file delivery or session formats.

## Revision history

- 2026-12-23: Join pieces with the same Clip Effects: a split gives them to both pieces now.
- 2026-12-17: Accept gain differences below 1e-6 dB, as before this change; note that a narrow selection can refuse a stretched seam a wider one joins.
- 2026-12-14: Join a stretched chain only when one order of splits explains every piece in it; refuse a piece whose offset fits only a different split order.
- 2026-12-11 (third round): Check stretched pieces exactly against the split rounding from any piece joined on the left, so splits that subdivide the left side of an earlier split heal too.
- 2026-12-11 (second round): Join chains of stretched splits; refuse a fade that fills its piece.
- 2026-12-11: Keep the outer fades of joined clips and refuse only a fade at the seam; walk clips in time order; a stretched join gives back the clip before the split.
- 2026-10-24: Retain current upstream cut-gap, matching-stretch and envelope joins with immutable preflight and checked arithmetic.
- 2026-10-14: Document safe ordinary-audio Heal, explicit refusal reasons and unchanged-operation limits.
