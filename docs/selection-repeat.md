# Selection Duplicate and Repeat

Last reviewed: 2026-12-18. Last updated: 2026-12-23.

`edit.duplicate`, `edit.repeat` and `edit.duplicate_extend` capture an arrangement selection
once and prepare a bounded immutable plan before changing the document. Each repetition uses
the original material and automation; it never reads a copy placed by an earlier iteration.
The clipboard is not used as temporary repeat state.

## Placement and selection

Targets are audio, MIDI or instrument tracks shown in any clip view (waveform, blocks, notes,
regions, clip gain or playlists), using their active playlists; a track shown in an automation
view is refused. Track targets are deduplicated; selected tracks of a kind that
cannot hold clips, such as folders, auxes and VCAs, are skipped, and the edit is refused when no
selected track is of a kind that holds clips. An audio, MIDI or instrument track with no clips is
still a target. Repeat accepts an integer count from 1 through 999; integral JSON floats are accepted,
and the Repeat dialog only offers whole counts in that range. Invalid types,
fractions and out-of-range counts are rejected before document mutation.

In Slip, the entire destination time range is replaced, including copied silence. Existing
destination material cannot remain inside the selection's leading, interior or trailing gaps.
Outside material is retained when it can be represented safely. A clip the destination trims
keeps its identity and per-clip settings, as when Clear trims it; only a clip the destination cuts
in two gets a new identity for its later part, so that part is refused when the clip has such
settings. Every piece of a MIDI clip gets its part of the clip's saved performance.

In Shuffle, the original selection end is one insertion point. Later material on selected tracks
moves once by the aggregate inserted duration, up to the first locked barrier. That barrier and
all later material stay fixed. The complete insertion must fit before the barrier, and an insertion
point inside a crossfade is refused. A crossing clip, audio or MIDI, is split when safe. Unselected
tracks and alternate playlists are preserved.

Duplicate selects the copied range and its new clip IDs. Duplicate and Extend includes the
original range and the copy, retaining surviving selected IDs and adding copied IDs. Repeat
preserves the previous edit selection and surviving selected IDs. A selected ID whose clip an
earlier edit removed is dropped from the selection rather than refusing the operation. Linked timeline selection
follows the resulting edit selection. A successful operation is one Undo/Redo step.

## Automation and clip identity

With Automation Follows Edit enabled, each nonempty automation lane is captured from its original
curve. Copies include the start and final included sample values and interior breakpoints.
Boundary anchors preserve surrounding curves; Mute and SendMute retain stepped interpolation.
Shuffle also moves later automation points before the locked barrier. Original points at or after
the barrier stay fixed, with an anchor preserving the original curve from that boundary onward.
A preceding point that would move to or beyond the barrier is dropped. The moved
curve is pinned just before the barrier at the value it had there before it moved, so moved material
hears the same automation it heard before, instead of a ramp squeezed toward the barrier. Empty lanes
stay empty (and cost nothing toward the event limit), and lane enabled states are retained. With the option disabled, automation lane objects
remain unchanged in either edit mode.

Whole valid clips preserve their stored audio/MIDI content, gain, fades, envelopes, stretch and
presentation metadata. Copies receive fresh IDs and recognized per-clip effect, elastic,
pitch/tempo/length metadata and original MIDI performances. Metadata matches complete IDs so a
similarly named ID or another playlist is not mistaken for the copied clip. This preserves stored
settings rather than a running effect's internal state. New IDs are reserved above known document
identities within the plan, without changing the live session during preflight. A cursor overlapping
existing clip, per-clip processing or live loop identities is refused.

When a selection or destination edge cuts through a clip, the source offset, stretch and gain line
follow the trim. A fade on a kept clip edge stays, and a fade at the cut is dropped. When the
selection cuts a crossfade, the copy keeps the rest of its curve on its gain line instead. Each MIDI
note, controller and SysEx event belongs to the piece containing the sample where the event
starts in the source. The start of a piece is included and its end is excluded, so Shuffle can't
leave the same event on both sides of a split. The events are re-anchored after this decision;
rounding to ticks or moving the copy does not change which events it holds. A whole MIDI clip
keeps all its events, including any a trim left hidden past its end; where the copy's start
rounds to another tick, such an event is moved just past the copy's end so it stays hidden. A
piece leaves hidden events behind. A piece takes its part of the clip's saved performance: each
played note goes with the note it was quantized to. A piece of a clip that carries per-clip effect,
elastic or pitch/tempo settings is refused, because those settings describe the whole clip. Locked or grouped material that would be copied, split or moved, and touched loop identities are
refused atomically. Loop identities are not copied or split because that would change the meaning
of a later Unloop operation. Invalid timing, processing values, identities and unsupported
destination fragments are also rejected.

A refused operation preserves the document Arc, revision, dirty state, Undo/Redo, journal and
clipboard. General Cut, Paste, Clear, note-only editing and global song-time insertion use their
existing paths.

## Musical placement

`timebase: "samples"` selects exact sample spacing; `timebase: "ticks"` requests musical
placement. With no timebase the placement is in samples, as it was before this command took a
timebase, whatever the main counter shows.

Musical copies are placed from absolute original tick boundaries. The supported case has one
constant tempo, exactly round-tripping selection boundaries and equal sample widths at every
iteration. Fractional-width or variable-tempo mappings are rejected before mutation. MIDI notes
and controllers can't start before their clip; one past its end stays hidden, as in the original. Note-index
selection and MIDI Grabber merging require a separate policy.

## Bounds and verification

Planning limits include 4,096 tracks/targets, 100,000 clips/playlists, 1,000,000 aggregate
automation/MIDI/envelope events, 65,536 metadata entries added by the copies, 128 MiB of estimated
document payload (MIDI SysEx payloads included).
Each clip's metadata is looked up by its clip ID prefix, so the work grows with the clip's own entries and not with the
session's. Metadata entries the session already holds count toward neither the metadata nor the payload
limit. Repeated deep data and destination fragments count toward the limits. Timeline placement, IDs and
reservations use checked arithmetic.
These limits bound the proposed document plan; they do not bound total process memory, the
original session or the engine's copy-on-write snapshot.

Synthetic regressions exercise copied silence, Slip/Shuffle placement, automation curves and
follows-edit settings, selection/history, whole MIDI performances, processing metadata, invalid
inputs and musical boundaries. Audio oracles compare source samples and independent expected
mixer output. Mixer control timing remains the existing engine policy.

This contribution changes arrangement duplication and the Repeat dialog's count field, which takes
whole counts from 1 through 999. It adds no mix/playback runtime, originals store, file-delivery
path or repository-wide contributor rule.

## Revision history

- 2026-12-24: A copy of a crossfade that the selection cuts keeps its level.
- 2026-12-23: A piece of a MIDI clip with a saved performance can be copied, and takes its part of the performance; it was refused.
- 2026-12-18: Shuffle drops automation points that would cross the locked barrier instead of refusing; Slip no longer refuses a destination that only trims a clip with per-clip settings or a saved performance.
- 2026-12-17: Every clip view is a target (Clip Gain and Playlists were refused); a clip with gain-line points past its end, as Separate leaves them, copies again; a hidden MIDI event stays hidden in a whole copy whose start rounds to another tick.

- 2026-12-11 (fifth round): Sample-based event ownership is described for both edges of a piece: the start is included and the end excluded.
- 2026-12-11 (fourth round): A piece picks MIDI events by the sample they play at in the source, and a piece that ends at the clip end leaves hidden events behind; skipped tracks are described by kind.
- 2026-12-11 (third round): Hidden MIDI events no longer block a copy and pieces pick events at the source; folders in the selection are skipped; MIDI Regions view allowed; empty lanes cost no events; the Repeat dialog takes whole counts.
- 2026-12-11 (second round): A MIDI piece drops events after its end; Shuffle keeps the automation moved material hears; SysEx counts toward the plan limits.
- 2026-12-11: Samples by default; pieces of faded, stretched, gain-lined and MIDI clips copy like Copy; removed selected clips no longer block Repeat.
- 2026-10-14: Document immutable arrangement duplication, supported material and bounded refusal policies.
