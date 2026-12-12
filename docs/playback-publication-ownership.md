# Playback publication ownership

The control caller admits one prepared session publication at a time and keeps at most one
unprepared, latest waiting snapshot. The control caller collects completed publications and
can publish the waiting snapshot during `Player::idle` or a state read. `try_update_session`
reports admitted, coalesced, or closed. Call it on the control owner, just like editor maintenance.

Hosted preparation stages new handles, the expected rate and the slot changes. It commits that
view only if the ordered installation marker can be sent. Deferred state or editor gestures
only apply when the installed slot's plugin identity, channel count and rate match the waiting
snapshot. Matching borrows the ID without loading opaque saved state. Old windows continue to
receive GUI maintenance and can still be closed. While a slot is deferred, the latest gesture
per parameter is held with that editor handle. It is returned only if the handle survives and
the current document has not changed that parameter. A native-editor request waits for
preparation, falls back on an unavailable audio owner, and is discarded on document change.

The callback returns displaced sessions, plugin instances, buffers and an old-rate engine in a
bounded envelope. It keeps a return that cannot be sent, postpones the next installation, and
still accepts transport commands. Play is tagged with the session revision from the control
thread: the callback stays stopped until that revision or a newer coalesced revision is installed.
Stop cancels a pending start; Locate can move it. A take started from rest prepares its files
first but admits audio and cuts in MIDI only when the output accepts the backing start, without
adding the publication wait to the take. Punching in on running playback still starts immediately. Compatible updates retain pending audio and fractional read
position; rate or channel-layout changes replace the old buffer. This does not make structural
mix synchronisation or all other callback paths allocation-free.

The device stream or silent clock borrows audio state and scratch through a non-waiting lock.
The control owner stops the stream or joins the clock before it extracts and drops that state. A failed device attempt reclaims its slot before trying another.
The no-device browser path does not offer an owner for updates.
