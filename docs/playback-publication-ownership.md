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
Plugin, sample-rate, and speaker-layout changes, and transport commands, preserve ordered
publication boundaries. Unread PCM is retired when the layout changes even at equal channel counts. The callback retries a contended slot before taking
another command and leaves new note auditions queued until their publication arrives. The final document is synchronized once per drain, after confirming an ended MIDI pass; solo-band auditions travel with their document. Ordered boundaries still use the existing command queue;
this is not a universal bound on outstanding commands or a guarantee that
all structural edits are allocation-free. The control thread retains the
shadow and editor identity when admission fails. An absent output keeps
the existing removed-editor cleanup. The returned whole audio state on
shutdown remains the existing implementation from #1344.

Deferred record-start / revision-aware recording admission is a separate
change; this patch preserves the existing recording command interface.
