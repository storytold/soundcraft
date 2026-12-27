# Relink missing audio

On desktop, open **Window → Session Audio Health** and choose **Relink Audio…**
beside a missing file. Browse to the original, confirm it is the right take and
select **Relink Audio**. The session will depend on that file at its new location.
Save the session to retain the link. Undo restores the previous missing references.

SoundCraft checks the number of channels and the length at the session rate,
using the session reader. A saved file digest must match. Without one, another
take of the same duration and format can pass these checks. Confirm carefully.
Matching missing sources with the same stored path, format dimensions and digest
share the new link. Clips and their source offsets are unchanged. For recordings
with an embedded Media Folder identity, use the Media Catalog instead. Reconnect
the recording drive if needed, then open Preferences. Turn on **Enable Media
Catalog** if it is off, and make sure the folder containing the recording is
listed under **Media Folders**. Apply the
settings, then use **Scan Media Folders** in the Clips panel's Linked Media
section. If the recording has no saved channels or a zero saved length at the
session rate, reimport it and replace the clip rather than scanning. Restoring
and reopening alone cannot resolve an unverified MXF recording while the Media
Catalog is off. For automation,
use `media.configure` with `enabled: true` and the intended Media Folders
(full paths, retaining any other settings you need), then `media.refresh`.

Manual relinking and Media Folder scanning are not available in the web build.
In the browser, reimport the recording and replace the clip; restoring a file
at its former disk location does not resolve missing audio in the web bundle.
On desktop, restoring the original file and reopening the session may recover
a missing external source; otherwise reimport it and replace the clip.
If a clip has lost its source metadata, reimport the recording and replace the
clip; neither relinking nor restoring the original file alone will repair that
missing metadata.

The native command is `media.relink`. Supply `source` (numeric ID) and `path`.
A source without a saved digest requires `allow_unverified: true`. This cannot
override a mismatched saved digest. Verification runs synchronously and can take
time on large files.

Relink refuses a file in the directory left behind by a disconnected Media
Folder drive.

**Save As** and **Save Session Copy In** may refuse a save to a different
folder if the new session cannot reopen an existing loaded external audio link
that has a saved digest and no Media Folder identity. This also applies to a
first save into a new location, and to links that existed before you used
Relink Audio. For example, a link on one network share may not be valid from a
session saved to another share. The check rejects the save rather than writing
a link that cannot be resolved from the new location. It checks the stored
path, not whether the recording drive is online. Choose a destination where
the link can be reopened, or replace the link with a local copy of the audio
before saving.
