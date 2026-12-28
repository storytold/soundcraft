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

- *View > Edit Window Views > Pinned Tracks*: a column with a pin for each track. Pinned tracks stay at the top while the others
  scroll under them, as many as leave the others half of the window.
- *View > Automation > Trim Playlist*: on a track that shows its volume, the line to edit is the trim (±24 dB, yellow), added to the
  volume, which stays behind it in grey. *Composite Playlist* draws what the two come to, as it is played (blue). Moving a fader
  writes the volume, not the trim.
- *View > Clip > ARA Note Overlay*: the notes an ARA plug-in finds in the clips of its track, over their waveform; sounds without a
  pitch are ticks at the bottom.
- *Options > MIDI Live Mode*: the selected MIDI and instrument tracks play the MIDI input without being armed. Only the player's copy
  of the session is changed (`live_midi` in `app/playback.rs`).
- *View > Transport > Synchronization*: in the Transport window, *Online* and *MIDI Beat Clock* ([below](#synchronization)).
- *Setup > Disk Allocation...*: the folder new takes go into, for all tracks or one ([below](#folders-of-new-takes)).
- *View > Edit Window Views > Object*, *View > Mix Window Views > Object*, *File > Export > ADM Broadcast Wave...*
  ([below](#objects)).

`NOT_IMPLEMENTED` (`crates/ui-egui/src/menus.rs`), the list of commands greyed out until their feature exists, is empty.

## Synchronization

`crates/playback/src/sync.rs`, `crates/ui-egui/src/app/sync.rs`. With *Options > Transport Online* on, playback starts when MIDI
timecode (quarter-frame messages) comes in, at its place, and stops when it stops. The start is corrected after half a second; after
that playback runs on the clock of the audio device and jumps back only when it is more than 30 ms off: its speed is not varied. A
take is never cut for it. Stopped by hand, it waits for the timecode to stop and start again. The timecode's place counts from the
session start and *Setup > External Timecode Offset...*. The Transport window says when its frame rate isn't the session's. LTC, MMC and
full-frame messages are not followed.

The beat clock (24 to the quarter, song position, start, continue and stop) is sent by a thread of its own, 1 ms apart at the
finest, along the tempo map.

## Folders of new takes

A take goes into `<folder>/<session>/Audio Files`. It is a linked file: saving copies nothing, and the session opens it from there.
When the folder isn't there (a drive that is away), the takes go beside the session and the status bar says so. Recovery after a
crash looks there too. A take recorded at another rate than the session's is converted, and that copy is saved with the session. A
Media Folder that recordings go into comes first.

## Objects

A track marked Object sounds the same in the session and in Bounce Mix. *Export ADM* (`crates/engine/src/io/adm.rs`) writes a 24-bit
Broadcast Wave with ITU-R BS.2076 metadata (BW64 past 4 GB): the main mix without the object tracks as a bed, in the main output's
format, then each object behind its fader and before its pan, with its position: the surround panner's, or the stereo pan along the
front, automation included. Sends of an object stay in the bed; its LFE send is left out. A track wider than stereo stays in the bed.
The master's inserts and fader act on the bed alone.

Checked with the EBU's renderer (`ear-render`, ITU-R BS.2127) on 7.1.4 and 5.1. Not checked with Dolby's tools, whose master files ask
for more (a 7.1.2 bed, their own profile).
