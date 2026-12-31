# Session backups and recovery

SoundCraft keeps the last ten replaced session files in the project's `Backups`
folder. For unsaved work the desktop autosaver also keeps up to ten distinct
checkpoints per open recovery folder. At least four slots follow the newest
edits. During continuous editing, the others keep restore points around one,
five and thirty minutes back. The exact ages depend on when edits were made.
The writer combines changes, normally saving about once a second. It takes longer when
new audio has to be written. The most recent edits may still be in memory
when power fails.

## After an unexpected exit

1. Restart SoundCraft with the same profile. **Recover Unsaved Work** offers the
   newest usable checkpoint for each abandoned session. **Later** keeps it
   for another launch. Once another open copy of SoundCraft has recovered or
   discarded a session, this one stops offering it. A history that stays on
   disk after its recovery is offered again at a later start, until a save
   or **Discard** retires it.
2. Choose **Recover** or expand **Earlier versions** to open a previous edit
   as a copy. Recovery keeps the original path only if the project is
   accessible, strictly older than its checkpoint and still the same length.
   Check missing media and unfinished recordings before saving.
3. Save the newest recovered edit or use **Save As** to keep a separate
   project. Once that save is independent of the old recovery folder, a
   complete recovery retires its history. A saved history with a recording
   plan can stay on disk marked as handled so it stops prompting on startup.
   An older, unnumbered backup also stays on disk marked as handled.
   A fresh autosave can replace a single fully recovered checkpoint.
4. When a recovered project has missing audio, **Save As** keeps the
   recovery files and shows the folder path. Once you save the newest
   version successfully, that recovery stops appearing at startup. Keep
   the folder until you have checked your saved project. A failed save
   or saving an earlier version leaves the newest version available.
5. If a take was skipped or is still pending, the startup prompt stays
   available. Save your partial recovery, reconnect any offline Media
   Folder and restart SoundCraft. Reopen the same checkpoint you used the
   first time. Choose **Recover** for the newest version, or expand
   **Earlier versions** and select the same version number for an older edit.
   Later edits stay in your saved copy. Save this second recovery separately
   and reapply any later edits you want to keep.
6. **Discard** followed by **Delete all recovery versions** removes the whole
   history. Use it only when you no longer need any version or take. If the
   folder contains a separate project or files SoundCraft cannot identify,
   it leaves the folder in place. Save recovered projects outside this folder.
   SoundCraft refuses to save a project inside an active recovery folder.

The ten-checkpoint limit applies to each folder separately. Multiple abandoned
sessions and their audio can still use substantial disk space.

A normal save or intentional close can clear the active autosave folder.
Recovery history is local to the profile. Keep separate backups of your
project, recordings and externally linked media on another device.

## What survives an interrupted write

If another program locks an old version, SoundCraft tries a different
older version so it can keep saving new edits. If every older version is
locked, or a crash interrupts rotation, there can be an eleventh version.
Recovery offers it if it is complete. SoundCraft retries cleanup before
writing more versions or audio. Recovery skips partly removed versions,
and Discard refuses to delete unrecognized files.

When Save As needs to create folders for a recovered project, SoundCraft
records which parent directories still need confirmation. If the save is
interrupted, reopening the same checkpoint and saving again checks them
even if the folders now exist. If the recovery folder is unavailable,
you can still save to a working drive. SoundCraft places a small
`.soundcraft-confirm-…` file beside each new folder on that drive.
Leave these files in place if the save is interrupted. When you recover
and save again, SoundCraft checks the folders before removing its markers.
An incomplete marker from an interrupted save stays in place and does
not block another attempt. If SoundCraft can write the project but cannot
confirm a new folder, it reports the error and keeps the recovery copy.
Try saving again when the folder is available.
If a streamed copy cannot be opened or is shorter
than the recovered audio, SoundCraft keeps playing the original stream.

The writer syncs new audio before publishing a numbered directory containing
the session, its original path, the project file length, the base for relative
media paths and any recording plan. A BLAKE3 checksum covers these fields.
Each new recording plan keeps the folders for that take, so a later
recording in another project folder does not change where recovery looks.
When a recording is in progress, a second checksum also covers the session
and its references separately. If only the plan is unreadable, SoundCraft
opens the verified session as a copy, explains where to look for the take
and keeps the recovery folder for another attempt. Recovery skips incomplete
staging directories and sessions that fail verification.
An earlier checkpoint can still reference a previous take after undo. The
writer retires shared audio only when the last retained checkpoint referencing
it expires.

Audio already stored on disk and externally linked files remain references.
The checkpoint checksum does not cover those files or the audio samples.
Damaged media, drive failure, and storage devices that ignore flush requests
can still prevent complete recovery.

Older builds ignore the new checkpoint lock. Recover and save work before
downgrading. When no numbered checkpoint validates, the current build can
offer the compatibility session as a copy, without repairing an unverified take.
