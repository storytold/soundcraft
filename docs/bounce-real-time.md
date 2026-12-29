# Bounce at playback speed

A bounce normally renders as fast as the computer can. Some sample players stream their
sounds from disk and don't keep up with that: notes are missing, and other ones each time.

**Render at playback speed** in the Bounce Mix dialog renders no faster than playback, and
tells the plugins that they play instead of that they render offline. A bounce then takes as
long as the audio plays, and twice that with Normalize, which renders the mix twice. It is off
unless you turn it on.

`file.bounce_mix` and `file.bounce_stems` take it as `realtime: true`, also headless. Stems
are rendered one after another, so eight stems of a song take eight times its length. A muted
track with an active pre-fader send gets a stem even if it turns out to be silent.

What it does not do:

- An instrument that still loads its sounds when the render starts can miss the first notes.
  The wait before a render is the same as for a normal bounce.
- Freeze, Commit and Consolidate always render as fast as they can.
- It is not available in the browser, which has no hosted plugins.
