# MIDI Editor

Double-click a MIDI clip, or use Window › MIDI Editor Window, to open the editor in a window of its own
(`window.midi_editor_window`). It takes the docked editor's place while it is open: there is one clip, one selection and one
zoom. "Dock Below the Tracks" puts it back.

- **Ruler:** the session's bars. A click locates, a drag selects a range, which Loop Playback repeats.
- **Tools:** select, draw, erase, split, join and velocity (`midi.editor_tool`).
- **Values:** the line over the bars shows the selected notes' values; drag or type them.
- **Settings:** the left column works on the selected notes, or on all of them. `event.quantize` takes `indices`.
- **Controller lanes:** "+ CC" adds one. A drag draws with the pencil, a line or a curve; the Erase tool clears. Each drawing
  is one `midi.ctrl_set`.

Not there yet: muting single notes (the note format has no place for it), scales and chords, editing several clips at once,
and a drum grid with names.
