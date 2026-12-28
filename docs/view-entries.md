# View and Options entries

What entries that were only stored before now do (`crates/ui-egui/src/edit_window/track_columns.rs`, `clips.rs`, `rulers.rs`,
`crates/ui-egui/src/mix_window/sends.rs`).

- *View > Expanded Sends > Send A to J, All, None*: under the slot, in the Mix window: pan, P (pre-fader), M (mute), the level as a
  number to type and as a bar to drag. Every strip makes room, so that the faders stay level.
- *View > Edit Window Views*: *Mic Preamps* (input trim), *Real-Time Properties* (velocity, transpose, duration and delay of a MIDI
  track's notes as they play; Alt-click takes one off), *Marker Controls* (the track's marker before and after, and a new one),
  *Track Color* (opens the wheel).
- *View > Rulers > Key Signature > Key Signature Staff*: a treble staff under the key ruler.
- *View > Clip*: *Processing State* (stretched, warped, looped, clip gain), *Channel Name*, *Display on All Channels*, *Overwrite
  Indicator* (hatches what a dragged clip will cover), *Copy/Move Indicators*.
- *Options > Auto-Spot Clips*: in Spot mode, a click with the Grabber puts the clip at the playhead, without the dialog.
- *Options > Marker Target Follows First Selected Track*: Enter and `markers.add` put a new marker on that track; a double-click on a
  ruler still puts it there.
- *View > Track Transcription Lane*: the words of the clips ([transcription.md](transcription.md)).
- *View > Clip > Scene And Take*: what a field recorder wrote in the file (iXML, or the Broadcast description), read at the import and
  kept with the session.
- *View > Other Displays > MIDI Input Display*: the last message that came in, in the status bar. *Lower Dock > MIDI Editor > Clip
  Effects*: the track's Real-Time Properties over the notes.
- *View > Dropped Video Frame Indicator*: over the movie, how many of its frames playback went past without showing.
- *Options > Dynamic Transport*: Play begins at the blue marker of the rulers, whatever is selected; drag it
  (`transport.play_marker`). With Loop Playback it goes round the selection.
- *Options > Calibration Mode*: under each fader of the Mix window, how far the track's peak is from the reference level (-18 dBFS; a
  click chooses another): play a test tone and turn the trim until it says 0.

Those that remain in `NOT_IMPLEMENTED` (`crates/ui-egui/src/menus.rs`) are greyed out.
