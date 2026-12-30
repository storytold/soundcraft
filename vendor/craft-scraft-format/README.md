# craft-scraft-format

The native Orion-Studio session document, `.scraft` JSON schema and typed reader/writer. `Session`
and its nested types are the wire representation; the library checks `format_version` before
parsing, deserializes the document directly (without building a `serde_json::Value` tree), then
sanitizes and validates the resulting session. `Session::to_json` writes the same pretty JSON
representation.

The crate retains Orion-Studio's serialized enum names, defaults, compatibility behavior for older
fields, 256 MiB session byte limit, character limits, and duplicate/exhausted ID checks. Its time
fields use `craft_time::soundcraft`, the exact sample-index time API retained by `craft-time`.
MIDI sequence values use `craft-midi`'s serde representation.

## Format versions

A session file declares the lowest `format_version` able to read it back, not the writer's own
version: `Session::to_json` writes 1 unless the document holds a `Route::Instrument` (an
instrument's auxiliary output bus, used as a track input), which serializes an enum tag v1 cannot
parse — those files declare 2. A reader refuses anything above `Session::FORMAT_VERSION` with
`SessionError::Version`, so an older build fails such files with the newer-version message rather
than a generic parse error. A source whose `format` is `Mxf` (audio read from an MXF file) is
likewise unknown to v1 and v2 readers, so those files declare 3. A source linked in place
(`reference.external`) also declares 3: a v1 or v2 reader would open it but drop the link on save,
and the file would come back as managed media. Identities and digests alone keep the lower version,
since losing them on an older build's save is harmless.

The application still maps sessions to UI state, engine state, media paths and audio pools. The
session schema and its format-specific parsing, writing, sanitization and validation live here.

## Range-backed source audio

`SourcePool` holds each source either resident (`PoolAudio::Resident`) or as `PoolAudio::Paged`.
A paged source is a verified, mono, session-rate recording read through a host `MonoReader` in
pages of `AUDIO_PAGE_FRAMES`, so playback and waveforms do not keep the whole recording in memory.
`media` inspects a source without reading it. `get` returns the full PCM and materializes a paged
source once. Realtime callers use `PagedAudio::with_ready`, which only borrows pages a control
thread has already prefetched. The first failed read is kept, and the source then stops counting
as available: its full PCM, even a copy built before the failure, is no longer
served, and saving a bundle that needs it fails. Nothing about paging is serialized.

## Recording identity

A source can carry an optional `media_identity`. Native managed WAV uses a basic SMPTE ST 330 UMID with a fresh material UUID in network byte order. Its Broadcast Wave version 1 or later `bext` chunk stores the 32-byte identifier at offset 348 within the chunk payload, followed by 32 zero bytes. The audio library also retains the source pack of an incoming extended UMID. See [EBU Tech 3285](https://tech.ebu.ch/docs/tech/tech3285.pdf).

For MXF, the session stores the file-package UMID, the AAF source slot and the independently observed MXF track ID, plus the material-package UMID when available. A derivative can keep the input identity in `original_media_identity`. This records provenance independently of the identity used for lookup. Both fields default to absent in existing path-only sessions.

A source's `reference` records how the host holds the file: `external` marks media linked in
place, which the host must not rewrite or move, and `digest` is a 32-byte content digest the host
computed when it last verified the file. Its `location` (the path the host resolved on open, or
why it could not) is never saved. Older readers ignore all three identity fields, so their
sessions still open through the saved paths; saving such a session from an older build drops them.
