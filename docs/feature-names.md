# Feature names

The name checks behind SoundCraft's user-visible feature names, as [standards/naming.md](https://github.com/storytold/craft-contrib/blob/main/standards/naming.md) asks: the date, the sources, what they showed and the decision. Display labels that replace another company's names are in `crates/engine/src/feature_names.rs`.

## Reverse Notes and Invert Pitches

Event > MIDI Operations and the MIDI Editor's toolbar (`event.reverse_notes`, `event.invert_pitches`).

- **Checked:** 2026-12-07, by web search.
- **Descriptive use for the same operation in unrelated products:**
  - Ableton Live's MIDI clip editor has a "Reverse" and an "Invert" button (read on the [Ableton manual](https://www.ableton.com/en/manual/editing-midi/), sections 10.5.9.8 and 10.5.9.3).
  - Help topics and pages titled "Reversing the Playback Order of MIDI Events" (Cubase and Nuendo, [Steinberg help](https://steinberg.help/nuendo/v8/en/cubase_nuendo/topics/midi_processing/midi_processing_reversing_the_playback_order_of_midi_events_t.html)), "Inverting pitches" (Dorico, [Steinberg help](https://steinberg.help/dorico_pro/v4/en/dorico/topics/write_mode/write_mode_transformations/write_mode_inverting_pitches_t.html)), "Invert the pitches of MIDI notes" (the Max cookbook at UC Irvine, [music.arts.uci.edu](https://music.arts.uci.edu/dobrian/maxcookbook/invert-pitches-midi-notes)) and "Invert pitches over an axis in midi units" (`midiPitchInvert` in the R package synthesizer, [rdrr.io](https://rdrr.io/github/shill1729/synthesizer/man/midiPitchInvert.html)). These are titles from search results; the pages themselves weren't read, and the Dorico one now redirects to the whole manual.
- **Trademark registers (USPTO, EUIPO/TMview, WIPO):** not searched yet.
- **Decision:** both names describe what the command does in ordinary words, which naming.md rule 1 allows. They differ from the audio "Reverse" and "Invert" processes, which share their translations in some languages. Pending the register search, a Craft owner confirms the names on the pull request (rule 5).

## Double Length and Halve Length

Event > MIDI Operations and the MIDI Editor's Actions menu (`event.double_length`, `event.halve_length`).

- **Checked:** 2026-12-08, by web search.
- **Descriptive use for the same operation in unrelated products:**
  - Logic Pro's MIDI Transform presets "Double Speed" and "Half Speed" halve or double event positions and lengths ([Apple help](https://help.apple.com/logicpro/mac/10.2.1/en.lproj/lgcp215831be.html)).
  - MuseScore forum topics "Halve/double time values", "Note values: doubling, and halving" and "MIDI Remote Control - Duration Halve/Double", about halving and doubling note durations ([musescore.org](https://musescore.org/en/node/54036), [musescore.org](https://musescore.org/en/node/269317), [musescore.org](https://musescore.org/en/node/333326)).
  - Lumix's MIDI clip view: "÷2 Halve note durations (double speed)" and "×2 Double note durations (half speed)" ([Lumix docs](https://www.mintlify.com/ImAxel0/Lumix/midi/midi-clips)).
  - These are titles and summaries from search results; the pages themselves weren't read. No product was found with a command named exactly "Double Length" or "Halve Length".
- **In SoundCraft:** "Double Edit" and "Halve Edit" (`edit.double_selection`, `edit.halve_selection`) already use the same words for the edit selection.
- **Trademark registers (USPTO, EUIPO/TMview, WIPO):** not searched yet.
- **Decision:** "Double Length" and "Halve Length" say what the commands do in ordinary words, which naming.md rule 1 allows, and avoid "Double Speed" and "Half Speed", which name a product's presets and SoundCraft's own Half-Speed Playback. Pending the register search, a Craft owner confirms the names on the pull request (rule 5).
