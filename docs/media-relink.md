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
with an embedded Media Folder identity, use the existing Media Folder scan.

The native command is `media.relink`. Supply `source` (numeric ID) and `path`.
A source without a saved digest requires `allow_unverified: true`. This cannot
override a mismatched saved digest. Verification runs synchronously and can take
time on large files.

Relink refuses a file in the directory left behind by a disconnected Media
Folder drive. Save As and Save Session Copy In also check that the new
session can refer to a loaded external link without a catalog identity.
A session on a different network share may need a local replacement first.
