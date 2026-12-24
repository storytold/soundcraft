# Playback publication ownership

The control thread prepares the session and external plugin instances together.
Each ordered publication has a control-owned return slot before it is sent.
The callback installs it with a non-blocking lock attempt and keeps displaced
session snapshots, retired plugin instances and replaced engine or output
storage in that slot. Control-side collection releases the slot only after
the callback has relinquished its reference. This avoids overflow of the old
fixed-size return queue during a burst and keeps sample-rate replacement
storage off the callback's destruction path.

Adjacent plain document edits may replace the latest still-pending snapshot.
Plugin, sample-rate, and speaker-layout changes, and transport commands,
preserve ordered publication boundaries. Unread PCM is retired when the
layout changes even at equal channel counts. The callback retries a
contended slot before taking another command and leaves new note auditions
queued until their publication arrives. The final document is synchronized
once per drain, after confirming an ended MIDI pass; solo-band auditions
travel with their document. Sealing a publication for a transport command
only ends coalescing; reclamation is left to the existing control-thread
idle or session-update collection path.

The existing ordered command queue remains the admission path. There is
**no global one-prepared-publication limit**: distinct plugin replacements
or edits separated by transport barriers can each hold a prepared instance
until the callback consumes them. Adjacent plain edits are coalesced, and
retirement storage is reserved for each admitted publication. This does
not imply that every structural edit is allocation-free.

A hard preparation bound requires a separate control-side admission and
transport-fencing protocol: later commands must not overtake an unprepared
document, and a Stop or record-end must not disappear or wait indefinitely
on an unavailable output. Dropping the snapshots that precede these
commands, blocking the audio callback, or deferring plugin creation to it
would change semantics or violate realtime constraints. This patch does
not introduce that protocol, deferred record-start, or revision-aware
audition and recording admission.

The control thread retains the shadow and editor identity when admission
fails. An absent output keeps the existing removed-editor cleanup. The
returned whole audio state on shutdown remains the existing implementation
from #1344.
