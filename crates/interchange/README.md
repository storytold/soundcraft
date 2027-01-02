# Interchange core

Pure Rust Plan → Session constructor, originally developed in vhhr7/soundcraft_helper.
Rational endpoints are converted to samples independently; sources retain complete media
bounds and clips retain source offsets. No processes, UI or filesystem access.

`aaf::read_aaf` reads a strict subset of AAF (structured storage, via the `cfb` crate) into a Plan:
timeline slots of SourceClip/Filler, resolved through MasterMobs to SourceMobs with a
WAVE or PCM descriptor and one external file locator. Gain, fades, transitions, selectors, nested
sequences, embedded essence and split channels fail explicitly. The caller supplies the
opened AAF and a `MediaResolver` that confines, relinks and probes each PCM file. The engine's
resolver accepts only files named exactly in the media folder the user chose.

The reader's plans were checked byte-for-byte against the earlier pyaaf2 prototype on the
synthetic fixture, twelve edited variants of it and a 22-track/124-edit real-world AAF.

`read_turnover_from` reads linked WAV, AIFF and mono OP-Atom MXF edits from an open, seekable AAF,
through craft-libs' `craft_aaf::aaf::turnover`, without buffering the whole file. Its Plan names
each MXF recording by file package and source slot, so the edits of one that can't be found are
kept. It is more permissive than `read_aaf`: it bypasses clip gain, pan and inserts, turns
dissolves into hard cuts at their cut points and keeps selected silence, with a per-track
warning for each. The engine tries it first and, if it refuses the file, rewinds and tries
`read_aaf`, whose explicit failures above then apply.

For a PCM descriptor, SoundCraft recognizes mono and stereo WAV or uncompressed AIFF
from the file header, even if the filename has an unexpected extension or none.
Import checks the container, sample rate, channels and length against the preview.
Save writes the complete decoded source to Audio Files. A missing file is reported
by name. When the turnover identifies its channel layout, its clips stay on the
timeline without sound. Restore the exact filename in the same folder and reopen
the session to hear them. A WAV with the same stem and another extension stays
separate. AIFF-C and dedicated AIFCDescriptor support are outside this path.

A composition with embedded audio can use those linked files on the same track.
The preview counts identified AIFF clips in `storage.aiff` when present. A missing PCM
file has no header to identify, so it contributes only to the offline count. Import
rechecks the selected files against the containers identified in the preview.

## Untrusted input and provenance

AAF files are treated as hostile input; the bounds (sector chains, directory size, stream
size, collection counts, source-chain depth) and the locator rules (local paths only, no
`..`, relative locators stay under the AAF's folder, missing media reported per file rather
than aborting) of both readers are listed in the `aaf` module documentation and covered by tests in
`crates/engine/tests/it/aaf_import.rs`.

The storage layout, class and property identifiers and MobID text form were learned by
reading pyaaf2 (MIT, Mark Reid); no pyaaf2 code was copied, and pyaaf2 also wrote the
synthetic test fixture. No code from the AAF SDK or from any GPL/LGPL/MPL project was read or
used.
