# Freezing tracks

Freeze renders a track once and plays the render, so its plugins stop using the processor. Use the
snowflake key in the track's header (shown from the Medium track height up), *Track › Freeze*, or
the command:

```
track.freeze {"tracks": ["Keys"], "value": true}
```

Without `value` it switches between frozen and not.

- The render holds the clips, the instrument and the inserts with their automation, and what still
  rings after the last clip. The volume, pan, mute and sends stay live, with their automation.
- An aux or a folder is frozen with everything that reaches it at that moment. While a track is
  soloed or a track that feeds it hears its input, it plays live. The tracks that feed it keep using
  their plugins, so freeze those as well to free the processor.
- A track that is record-enabled or hears its input plays live. So does everything while playback is
  stopped, so a stopped session uses its plugins as before.
- Changing something that was rendered (a clip, a note, a plugin's setting, the tempo) unfreezes the
  track in the same undo step, and the status line says so. Undo brings the freeze back. Settings that
  have no Undo of their own (MIDI Track Offsets, MIDI Real-Time Properties, Delay Compensation, a
  preset picked in a plugin's own window) unfreeze it too, and then you freeze it again. After a
  knob turn in a plugin's own window, Undo brings the freeze back only until the plugin's changed
  settings are stored, which closing that window or saving does.
- A third-party plugin that only writes its settings differently, as some do after a session or their
  own window is opened, stays frozen. A change made while its window was open, or while the track
  played a MIDI input, counts, and is taken when the window is closed or the input is off again.
  Automation that moved the plugin's settings meanwhile counts too.
- A preset picked in a plugin's window can change its sound without the plugin saying so. So once its
  window was open, settings it writes differently later than that unfreeze the track, even if it sounds
  the same, and the status line names the plugin.
- Freezing while playing can't be heard. Unfreezing a track with a plugin that looks ahead, such as a
  limiter or a pitch shifter, leaves a gap of about 25 ms in that track. Turning the bypass of such a
  plugin off while playing does the same.
- When the render's file is missing the track plays live, and its snowflake is not lit. Freeze it
  again to make a new render.
- A sound that never ends, like a test tone, is rendered until 30 seconds after the end of the
  session.
- The render is an audio file of the session, named after the track with `_frozen` at its end. It is
  saved with the session and goes when the track is unfrozen, unless you used it somewhere else.

A track isn't frozen when the render would miss some of its sound: a plugin that isn't installed or
stops working, an audio file that can't be read, or a track too long for one render (about 93
minutes in stereo at 48 kHz). The message names what is in the way.
