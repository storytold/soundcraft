# Recording disk allocation

Last updated: 2026-12-31.

`setup.disk_allocation` chooses where new audio takes are written. A per-track setting
overrides the session setting. Without either setting, takes use `Audio Files` under the
session folder (or the recovery folder for an unsaved session). A session can keep a
folder setting on any track. Only audio tracks use it to record take files.

```json
{"command":"setup.disk_allocation","params":{"path":"Recorded Audio"}}
{"command":"setup.disk_allocation","params":{"track":2,"path":"/Volumes/Recording/Takes"}}
{"command":"setup.disk_allocation","params":{"track":2,"path":null}}
```

Relative paths resolve against the session folder. Absolute paths name an existing
directory, such as a folder selected on another recording volume. SoundCraft refuses the
recording plan if an armed track's absolute destination is unavailable. It does not silently
redirect that track to the session folder. File creation and disk-write failures are reported
by the take writer. Resetting a track's allocation with `null` restores the session setting;
resetting the session setting restores `Audio Files`.

Before arming the recorder, SoundCraft checks each destination for earlier
takes, including later parts of split recordings. If it cannot list the folder
completely, it names the track and folder and refuses the pass. Restore access
and try again. SoundCraft can create a missing session-relative folder.

The recording command without a window uses the same destinations and
checks them again when the audio devices are ready. Save the session
before recording from the command line or through MCP. An agent needs
read and write access to each recording folder.

A missing file used by the session, its last save, Undo or Redo keeps its name
in its own folder. A session that has never been saved needs no temporary
take folder when every armed audio track uses an absolute destination.

Whitespace at either end is trimmed. An empty setting resets the destination.
Paths with a parent traversal, NUL or more than 32,768 bytes are refused.
A configured recording Media Folder takes precedence over these settings.
Allocation edits affect the next recording. A first Save gathers relative
takes out of temporary storage. Other allocated recordings stay linked.
Automation confined to write roots binds a relative destination to its full path
when set, using the session folder or, before first Save, the working directory.
That directory must exist when recording starts. On Unix, choosing an absolute
folder on a mounted drive records its mount point. If the drive goes away
and leaves a writable folder behind, recording is refused. If the drive goes
away during recording, Stop and Cancel leave files at the old mount point
alone. Choose the folder again to accept a new location. Older settings without a remembered mount
only check the folder. The mount point alone cannot distinguish another
drive with the same name. Keep the original drive available when reopening
a session or recovering a recording. A relative setting
selects the folder for future recordings. Recordings within the saved session
folder move with the session folder and are gathered by Save Session Copy In.
External recording folders retain their links when a session moves. Undo and
Redo preserve the selected session folder and current surviving track overrides.
Recovery holds the plan when a remembered recording drive is unavailable, even
if the mount directory is left behind. Once an autosave has identified a take,
later autosaves keep that identity until the recording is finished or cancelled.
On macOS, when the drive provides a volume ID, recovery checks it before
repairing a take in an absolute folder. If the ID is different or cannot
be read again, the take waits for the original drive. Older checkpoints
can lack this ID. Reconnect the original drive before recovering a take.

This connects the existing command to capture planning. It does not add automatic
round-robin volume selection, volume roles, free-space reservation, or a dedicated allocation
editor. Automated tests exercise path precedence, persistence, synthetic take import, reset,
and refusal of an unavailable folder. Physical recording across two volumes and full-volume
behavior require hardware and filesystem runtime checks.

When Stop or Cancel would delete an unused recording in a shared folder,
SoundCraft first checks that the autosave no longer needs its name. If the
update fails or a take is still pending recovery, files may remain in the
recording folder. Check recovery before removing them manually. SoundCraft
does not queue a later deletion by name because the file could have changed.

An earlier recovery checkpoint can still list a cancelled recording. SoundCraft
checks the original file identity before repairing an allocated take. If it
cannot verify the file in an earlier checkpoint, it skips that take and reports
it. Check the recording folder before importing the audio manually.

On Linux, FAT and exFAT drives can assign a different file number when
reconnected. For these drives, a checkpoint can also keep a checksum of up
to 4 KiB of audio already recorded. If the number changes, recovery requires
both the original creation time and matching audio before it can repair the
file. A checkpoint taken before there is any sound, or on a drive without
creation times, may have too little information. Keep the original recording
files until you have verified the recovered session.

## Before switching to an older build

Recover pending takes recorded to custom folders in the newer build. Check
their positions on the timeline and save the session before switching back.
An older build may skip those takes even when the audio files are still on
disk. If you cannot recover them first, back up the entire recovery folder
and the recording files before opening the session in the older build.

## Revision history

| Date | Change |
|---|---|
| 2026-12-31 | Document folder checks before recording, missing take names and disconnects during a pass. |
| 2026-12-29 | Explain recovery after a drive disconnects and how Linux FAT and exFAT recordings are verified. |
| 2026-10-13 | Document destination precedence, path validation and remaining runtime checks. |
| 2026-10-12 | Connect persisted session/track allocations to take planning, reject unavailable absolute folders, and document remaining volume-management work. |
