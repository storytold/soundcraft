# Session backups and recovery

SoundCraft keeps the last ten replaced session files in the project's `Backups`
folder. For unsaved work the desktop autosaver also keeps up to ten distinct
checkpoints per open recovery folder. Changes are coalesced in the background,
normally about once a second during editing. A checkpoint takes longer when
new audio has to be written. The most recent edits may still be in memory
when power fails.

## After an unexpected exit

1. Restart SoundCraft with the same profile. **Recover Unsaved Work** offers the
   newest usable checkpoint for each abandoned session. **Later** keeps it
   for another launch.
2. Choose **Recover** or expand **Earlier versions** to open a previous edit
   as a copy. If the project on disk has an equal or newer timestamp, recovery
   also opens a copy. Check missing media and unfinished recordings.
3. Use **Save As** to keep a separate project. A history with several
   checkpoints stays available on subsequent launches. Once you have verified
   your saved project, **Discard** followed by **Delete all recovery versions**
   removes that recovery folder.

A normal save or intentional close can clear the active autosave folder.
Recovery history is local to the profile. Keep separate backups of your
project, recordings and externally linked media on another device.

## What survives an interrupted write

The writer syncs new audio before publishing a numbered directory containing
the session, its original path and any recording plan. A BLAKE3 checksum
covers those three fields. Recovery skips incomplete staging directories and
checkpoints that fail verification. An earlier checkpoint can still reference
a previous take after undo. The writer retires shared audio only when the last
retained checkpoint referencing it expires.

Audio already stored on disk and externally linked files remain references.
The checkpoint checksum does not cover those files or the audio samples.
Damaged media, drive failure, and storage devices that ignore flush requests
can still prevent complete recovery.

Older builds ignore the new checkpoint lock. Recover and save work before
downgrading. When no numbered checkpoint validates, the current build can
offer the compatibility session as a copy, without repairing an unverified take.
