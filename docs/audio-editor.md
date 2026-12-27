# Audio Editor

Double-click an audio clip, or use Clip › Audio Editor…, to edit the sound inside it in a window of its own.

- **Select** by dragging; Shift changes the selection, a double-click selects all. *Grid* and *Zero* take selections to the grid
  and to where the sound crosses zero. The selection is the Edit window's: Space plays it, and Loop repeats it.
- **Cut, Copy, Paste, Delete, Silence, Insert Silence.** Cut and Delete close the gap; Paste goes in at the cursor or in place of
  the selection, *Paste Over* adds to what is there. Joins are crossfaded for 2 ms. A clip that gets longer stops at the next
  one and keeps the rest in its file.
- **Level**: gain, normalize, reverse, polarity and DC removal, on the selection or on the whole clip.
- **Fades**: drag the handles at the top; right-click a fade for its shape. The Volume tool (2) draws the clip's gain line.
- **Zoom**: Ctrl+wheel in time, Alt+wheel for the waveform's height, + and − as well, down to single samples.
- **Alignment**: the attacks found are marked, and Tab goes from one to the next. *Align to the Grid* divides the clip at them,
  puts each on the nearest grid line and fills the gaps with crossfades made before each attack.

Every edit is one undo step of the session (`clip.audio_…`, `crates/engine/src/cmd/audio_edit.rs`) and gives the clip a new file,
so the clip keeps its gain, fades and effects. Alignment is `clip.align_beats` (`crates/engine/src/cmd/beats.rs`).

Not there yet: moving attacks inside the clip by stretching it (warp).
