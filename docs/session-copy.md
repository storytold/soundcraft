# Save Session Copy In

File → Save Session Copy In checks for missing audio, inconsistent source lengths and references to undeclared sources before writing. Restore missing material first. Ordinary Save remains available for sessions with offline sources.

On desktop, linked audio stays where it is. The dialog reports the number of links. Keep the linked files available when moving a copy. Long recordings are copied in blocks. If a streamed import becomes unreadable and SoundCraft can preserve a link to the original, the copy reports a warning and counts those sources as linked. Reconnect the drive and save again before moving the copy. The open session keeps its original path, edits and undo history.

Use `session.save_copy_preview` for a read-only check of loaded audio. Its `ready` field does not guarantee a later disk read or write will succeed. The desktop `session.save_copy` result reports `linked_audio` and sets `audio_complete` to false if any audio remains linked. Neither command verifies video files or external plug-in assets.

For a copy beside the original, a saved in-memory take is reused only if its
decoded samples match. If the file changed, the copy uses another name and
leaves that file alone. Browser copies report the suggested bundle filename,
the count of bundled sources and `delivery: download_requested`. The browser
decides where to store the download and whether it completes.
