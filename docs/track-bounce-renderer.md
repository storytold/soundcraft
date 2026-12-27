# Bounce selected tracks to files

Choose **Track > Bounce** to preview the filenames, range and any unsupported
tracks before exporting. Use a new filename for one track or a **new folder**
inside an existing writable directory for a batch. Existing destinations,
including symlinks, are refused. Commit still creates a derived track.
The command equivalents are `track.bounce_preview` and `track.bounce`.
Supply `path` for a single file or `dir` for a native batch.

## What you hear

Each file contains one audio or supported instrument track from its active
playlist. Clip gain, fades, clip effects, trim, polarity and applicable mute
settings are retained. Rendering volume includes fader and VCA automation.
Rendering pan uses the destination layout and playback pan grid. Sends,
returns, downstream processing and live inputs are excluded.

A range includes its start and excludes its end. An instrument can process
earlier notes to establish its state before the range starts. An optional
release tail adds no later source clips. The desktop job uses the session and
file access rules captured when you start it. You can continue editing.

## Limits and delivery

- WAV and AIFF support 16-bit, 24-bit and 32-bit float. FLAC supports 16-bit
  and 24-bit. Float output skips dither. The encoder can clamp over-range
  samples, so check levels before exporting.
- Use supported built-in processors without latency. Load sampler sounds and
  impulse responses into memory. Instrument bounce rejects stretched MIDI,
  controller events, more than 100,000 notes or more than 256 note events
  per 1,024-frame processing block to leave room for releases.
- Tracks render one at a time. Each must fit the offline sample limit including
  preroll and tail. Processor workspaces have a separate 512 MiB budget.
- Desktop exports stage the files before publication. Linux and macOS use an
  exclusive rename where available. Windows uses a same-volume move without
  replacement. On volumes without exclusive rename support, Linux and macOS
  can copy into newly created files. During that copy, files become visible
  before completion. If the copy fails, inspect the destination for partial
  files before retrying. The browser downloads one file at a time.
- Cancellation is checked between render blocks and before publication.
  Once publication starts, cancellation cannot undo it.
