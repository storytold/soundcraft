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
- **Scale:** with a key chosen (`midi.editor_scale`) its pitches are the light rows. "Stay in the Scale" keeps the notes drawn
  or moved in it, and `midi.notes_to_scale` corrects notes.
- **Chords:** the row under the bars names the chords in the clip, struck together or as arpeggios; a click selects one. The
  Chord tool adds the key's own chord or a type chosen (`midi.chord_add`).
- **Humanize and groove:** `midi.notes_humanize` makes small random changes; `midi.notes_groove` applies a ready-made groove,
  or the one `midi.groove_take` took from notes. Grooves describe a bar of 4/4 in sixteenths.

Not there yet: muting single notes (the note format has no place for it), editing several clips at once, and a drum grid with
names.
