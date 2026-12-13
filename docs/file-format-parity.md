# File-format parity

> **Last reviewed:** 2026-11-14 · **Last updated:** 2026-12-13 · **Change:** minor (`.ptx` single-track attribution fix — the placement-block reader wins whenever it places any clip, empty audio tracks survive an import, the skeleton scan is fallback only; previously minor: `.ptx` placement-block import via the vendored clean-room MIT reader — clips at their stored positions, counted buckets, skeleton-scan fallback; previously minor: `.ptx` clip positions reconstructed from verified record fields; previously minor: `.ptx` version by whole-file majority scan; import report categorises every skip; previously minor: `.ptx` sessions import fully — tracks, clips, sources, constant tempo, media kept as references; `.ptf` investigated and refused; previously minor: `.ptx` session shells read; previously minor: audio linked in place, and found again in Media Folders) · **Target:** Avid Pro Tools Ultimate 2026.4.1

Every format Pro Tools reads or writes, and ours. The Pro Tools list comes from the document types
its bundle declares (`CFBundleDocumentTypes` in Info.plist: names only, nothing else read) and its
documented import/bounce options. Ours comes from `craft-audio` in craft-libs (`DECODE_EXTENSIONS`,
`ENCODE_EXTENSIONS`, `detect_container`, `decode`), `crates/engine/src/cmd/file.rs`,
`crates/engine/src/score.rs`, `crates/engine/src/clip_group_file.rs` and `crates/video`.

**File formats: ~40 % ready** (estimated: weighted by how often a Pro Tools user hits each row;
session interchange carries a third of the weight and has a strict AAF import subset and a `.ptx` reader). Remaining ≈ 70–120 h.

Legend: ✅ supported and tested · 🟡 partial · ❌ missing · — not applicable.

## Sessions and interchange

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| Pro Tools session `.ptx` (and `.ptf` from 7–9) | native | 🟡 | ❌ | `file.preview_ptx` / `file.import_ptx` decode the container (per-page XOR, magic check): name, application version (whole-file majority scan of the length-prefixed version records, header window as fallback), dominant sample rate, constant tempo when its block matches the rate, and a media inventory probed from WAV headers (PCM and IEEE float). The import merges tracks, clips and sources into the destination session, keeps media as external references that stream from disk, lands the constant tempo on an empty session, and categorises every skip in the report (media missing/invalid/off-rate, clip records by reason). Two structure readers run on every file: the placement-block reader (the vendored clean-room MIT crate `crates/ptx-format`) maps each playlist entry to a clip at its stored position — sample offsets resolved from clip-start samples or entry samples minus the region sync offset, with muted, fade, group, tick-only, alternate-playlist, orphan-playlist and stereo-pair entries counted in named buckets — and keeps every audio track even when its playlist is empty; once it decodes the file and places any clip its structure wins outright (its own track attribution comes from the session's playlist blocks), while a skeleton scan places regions at their X offset with their length (a comp alternative of a placed region is counted, never stacked) attributed to a track by trailer GUID, unique name or base region and serves as the fallback for generations the placement-block reader cannot decode; tempo change maps are not part of the decoded structure, and markers, automation, routing, playlists and MIDI have no records in this generation (the lookalike strings are track names or plugin state). `.ptf` (7–9) shares the header but its body is obfuscated per file in a way we could not reverse, so it is refused (G-03) |
| Session templates `.ptxt` | read/write | ❌ | ❌ | We have no templates at all (G-16) |
| AAF (Advanced Authoring Format) | import/export | 🟡 | ❌ | #40, #1952. External mono/stereo PCM WAV edits retain full source handles and relink. Embedded packed PCM imports copy complete sources for the selected tracks, with static gain and equal-power transition fades. Both support timecode mapping. Plugin processing, mixed sample rates and export remain open (G-03). |
| OMF | import/export | ❌ | ❌ | Legacy, still delivered by some editors |
| Media Composer–compatible session | export | ❌ | ❌ | AAF variant |
| ADM BWF (Dolby Atmos master) | import/export | ❌ | ❌ | G-12 |
| SoundCraft session `.scraft` + `Audio Files/` | — | ✅ | ✅ | JSON (serde); mutated-file property test loads or fails cleanly; plugin state embedded. Fades save optional `curvature` (-1..1); missing values default to 0 and preserve legacy envelopes |
| Import Session Data (from another session) | Pro Tools sessions | 🟡 | — | From `.scraft` only |
| Audio played from outside the session | read/write | 🟡 | 🟡 | `file.import_audio` with `link: true` (#1946). The file is never copied, moved or changed. New links verify the file bytes when reopened. A replacement stays offline. Only files linked from Media Folders with a Broadcast Wave or MXF identity can be found again after a move. Older links without an identity or digest still open by path. Off by default: Setup › Preferences › Operation › Media Catalog. A session with linked audio is saved as format version 3, which older builds refuse to open |
| Session info as text | export | — | ✅ | `file.export_session_text` |
| Clip groups `.rgrp` / ours `.scgrp` | read/write | 🟡 | 🟡 | Our own `.scgrp` format; Pro Tools' clip-group files not read |
| Track presets, fade presets, I/O settings, workspace, sync settings | read/write | ❌ | ❌ | Their equivalents don't exist yet (G-16) |

## Audio

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| WAV / BWF (PCM 16/24/32, float 32), `bext` | native | ✅ | ✅ | Native reader/writer, TPDF dither option; Float32 retains finite headroom (#791); also 8-bit and float 64 read. An empty data chunk followed by metadata reads as no audio; an unfinalised recording's audio is still read (#466). WAV bounces (mix and stems) carry a `bext` TimeReference: the session's timecode start plus the bounce start (#1296). |
| RF64 / BW64 (> 4 GiB) | read/write | ✅ | ✅ | Written above 4 GiB (`EncodeOptions::with_force_rf64` below it) |
| WAV `WAVE_FORMAT_EXTENSIBLE` multichannel with channel mask | read/write | ✅ | ✅ | `EncodeOptions::with_layout`; default 5.1 import creates a stereo track (#89, PR #128) |
| AIFF / AIFF-C | native | ✅ | ✅ (`fl32`) | Native; `fl32` retains finite headroom (#791) |
| FLAC | import | ✅ (symphonia) | ✅ | craft-audio's encoder |
| MP3 | import, bounce | ✅ (symphonia) | ❌ | G-21 |
| AAC / M4A / MP4 audio | import, bounce | ✅ | ❌ | craft-audio's AAC-LC decoder; HE-AAC decodes its AAC-LC core only. MP4 and Matroska tracks import at their presentation length (edit list applied). G-21 |
| ALAC | import | ✅ | ❌ | |
| Ogg Vorbis | — | ✅ (symphonia) | ❌ | Beyond Pro Tools |
| Opus (Ogg, WebM, MP4), AC-3 / E-AC-3, MP1 / MP2 | — | ✅ | ❌ | craft-audio's decoders; E-AC-3 7.1 imports as its 5.1 downmix |
| CAF | — | ✅ (symphonia) | ❌ | |
| Sound Designer / SD II | import (legacy) | ❌ | — | Rare today |
| ReCycle / REX | import | ❌ | — | Loops |
| MXF audio (OP-Atom, OP1a) | import | 🟡 | ❌ | PCM OP-Atom files in a Media Folder can be linked (#1946), not copied into a session |
| iXML / polyphonic field-recorder metadata | read | ❌ | ❌ | G-17 |
| Peak overviews | `.wfm` cache | ✅ (own, in memory) | — | `craft_audio::peaks`; not cached on disk |

## MIDI and notation

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| Standard MIDI File (type 0/1) | import/export | ✅ | 🟡 | Exported MIDI omits imported controllers and ignores the tracks filter (#87, #98; PR #125) |
| MusicXML (to Sibelius) | export | — | ✅ | `file.export_sibelius`, `score.rs` |
| Printable score | print | — | ✅ (SVG) | |

SMF `F0` and `F7` SysEx packets retain their payload, packet type and tick when imported,
saved/reopened in a session and exported to MIDI, including setup tracks containing only
SysEx. Split, trim, merge and consolidate preserve their clip-relative timing. Payload is
limited to 16 MiB across one MIDI file; an oversized import is refused before changing the
session. SysEx is retained for interchange, **not yet forwarded to instruments on playback**;
the import command reports that limitation when such packets are present. This does not
complete MIDI or XG playback parity.

## Video

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| QuickTime / MP4, H.264 | import, bounce | ✅ | ❌ | Own pure-Rust decoder (Baseline/Main/High); mutated-movie fuzzing |
| ProRes (all flavours) | import | ✅ | ❌ | Own decoder |
| Motion JPEG | import | ✅ | ❌ | |
| HEVC, AV1 | import | ❌ | ❌ | G-17 |
| DNxHD / DNxHR, MXF video | import | ❌ | ❌ | G-17 |
| Bounce with video | export | — | ❌ | G-17 |

## Plugin and preset files

| Format | Pro Tools | Ours |
|---|---|---|
| AAX plug-ins | the only format it hosts | ❌ (cannot: Avid SDK licence, PACE signing) |
| VST3 / Audio Units / CLAP | — (AAX only) | ✅ hosted (ahead of Pro Tools) |
| Plug-in settings `.tfx` | read/write | ❌ (our own JSON presets per plugin) |

## Revision history

| Date | Change | Summary |
|---|---|---|
| 2026-12-10 | minor | Audio linked in place, and identified recordings found again in the Media Folders (#1946); readiness estimate unchanged |
| 2026-11-18 | minor | Retain SMF SysEx packets through MIDI import/export and session saves, including SysEx-only tracks; playback forwarding remains unsupported |
| 2026-11-14 | minor | Strict external-WAV AAF import with editable clips, relink and timecode mapping; export and the wider AAF/OMF feature set remain unsupported; readiness estimate unchanged |
| 2026-11-11 | minor | Audio formats come from `craft-audio` (craft-libs); `crates/audio-io` is gone. New on import: Opus, AC-3/E-AC-3, `.mov`/`.mka` audio; AAC, ALAC and MP2 no longer go through symphonia; `.aifc` is a writable name |
| 2026-11-02 | trivial | WAV bounces (mix and stems) write a `bext` TimeReference: session timecode start plus bounce start (#1296) |
| 2026-10-19 | trivial | WAV and AIFF-C Float32 encoders retain finite headroom (#791); whole-file, streaming and bounce regression tests |
| 2026-10-13 | trivial | WAV: empty data chunk with trailing metadata (#466) |
| 2026-10-13 | minor | Fade curvature round-trips in sessions with a zero default for older files. Format version and readiness estimate unchanged |
| 2026-10-10 | major | Created: format inventory against Pro Tools 2026.4.1's declared document types and import/bounce options |
