# SoundCraft .muz score profile

Write a self-contained score. Bind patterns with `let`, then return a final
`song({title: "...", tempo: 120, tracks: [...]})`. Each
`track("voice", pattern, synth("preset"))` becomes an instrument track with a
MIDI clip. Voice names must be distinct. Bell, pad, pulse-bass and glass-lead
use SoundCraft's own synth voicings, not the original patches; an unmapped
preset uses the default instrument. Revising a clip keeps its current instrument.

`phrase("C4:q [E4 G4]:h r:q")` is one measure of 4/4: a quarter note,
a two-note chord held for two beats, then a one-beat rest. Pitch names include
the octave. Use `e`, `q`, `h` and `w` for eighth, quarter, half and whole
notes. A beat is a quarter note; the native piano roll uses 960 ticks per beat.
For instance, `motif.repeat(2)` plays a pattern twice; `motif.transpose(7)`
moves its pitches up seven semitones.

Build a pattern with `note("G3", 1b)`, `rest(0.5b)`,
`seq([first, second])` (consecutive) or `stack([first, second])`
(simultaneous). Patterns are immutable: bind a variation or chain methods such
as `.velocity(0.6)`, `.reverse()`, `.stretch(2)`, `.fit(4b)` and `.at(1b)`.
An optional song `meter: [3, 4]` declares a time signature. A `bars` literal
is four quarter notes regardless of meter.

Expressions support beat arithmetic and numeric comparisons. Check an authored
phrase with `assert(motif.span == 4b);`. An expression function such as
`fn rise(p) = p.transpose(7);` can be called with positional arguments.
Use `.slice(start, end)` to select a passage and `.gain(factor)` to scale
velocities while retaining their relative accents.

Use `muz_check` before `muz_apply`. Check reports each voice's expanded note
count and span; a rest contributes to span but not note count. One source may
contain up to 64 KiB of UTF-8, 64 tracks and 16,384 expanded notes.
External imports, plugins, sample assets, DSP/FX and general-purpose scripting
are outside this score profile. The tool does not run a shell or download code.

Create with `{source, at_tick?}`: the position is absolute, in ticks, not
samples. A score at tick zero in a new session can set tempo and meter. In an
existing session, omit those fields to follow the conductor, or match them
throughout the passage. Use the returned
clip ID with `muz_read` before editing. Revise with `{source, clip, revision}`;
specify `voice` if choosing a different named voice from the revised score.
Only that clip changes. If the revision is stale, read again. If
`notes_match_source` is false, inspect `read_piano_roll` before replacing
manual note edits. Apply is a single Undo step and is blocked while recording.
The authored text lives on the MIDI clip, independently of track comments,
and travels with the session. Saving through an older editor may drop that
source; the notes remain editable in the piano roll.
