# Spectral Editor

Clip › Spectral Editor…, or a right-click on an audio clip, opens the clip's sound as a picture: time from left to right,
frequencies from low to high, loud sounds bright. What is selected in the picture is edited in the sound.

- **Select** with a rectangle (1), a time (2), a band of frequencies (3), a lasso (4), a brush (5) or the magic wand (6), which
  finds all of the sound clicked. Shift adds. *Overtones* selects the overtones of the sound with it.
- **Erase** (Delete), **Repair**, **Change the Gain**, **Keep Only the Selection**. Repair fills what is short from before and
  after it, and what is longer than 0.6 s from the frequencies beside it.
- **Move to a Layer** takes the selection out of the clip. *Put Back* undoes that at any time; Apply makes each layer a track.
- **Listen** (Space) to the selected time or from the cursor on, to the *Selection Alone*, or to the clip *Before* the edits.
- The wheel moves in time, Ctrl+wheel zooms in time, Alt+wheel in frequencies, a right or middle drag moves the picture.

It edits a copy with its own undo. **Apply to the Clip** puts it in the session as one undo step; the clip keeps its gain, fades
and effects, and the layers get copies of them. Closing the window asks about edits that were not applied; saving the session
or leaving it applies them.

An edit adds a difference to the sound (`crates/dsp/src/spectral.rs`), so what is further than one analysis window from the
selected time stays the same to the bit, and a layer and the rest add up to the clip. Clips may be up to 20 minutes long.

Automation: `ui.spectral` opens, selects, edits, listens and applies; `clip.spectral_place` is the step in the session.
