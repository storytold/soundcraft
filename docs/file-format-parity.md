# File-format parity

> **Last reviewed:** 2026-11-14 · **Last updated:** 2026-12-31 · **Change:** minor (DAWproject import; previously minor: level envelopes of an AAF from Logic Pro become clip gain lines; previously minor: waveform overviews of long takes saved with the session; previously minor: track presets: a recalled send finds its bus by name, or makes it as Pro Tools does (#639); previously minor: track presets saved to and recalled from the Track Presets folder (#639)) · **Target:** Avid Pro Tools Ultimate 2026.4.1

Every format Pro Tools reads or writes, and ours. The Pro Tools list comes from the document types
its bundle declares (`CFBundleDocumentTypes` in Info.plist: names only, nothing else read) and its
documented import/bounce options. Ours comes from `craft-audio` in craft-libs (`DECODE_EXTENSIONS`,
`ENCODE_EXTENSIONS`, `detect_container`, `decode`), `crates/engine/src/cmd/file.rs`,
`crates/engine/src/score.rs`, `crates/engine/src/clip_group_file.rs` and `crates/video`.

**File formats: ~40 % ready** (estimated: weighted by how often a Pro Tools user hits each row;
session interchange carries a third of the weight and has only a strict AAF import subset). Remaining ≈ 70–120 h.

Legend: ✅ supported and tested · 🟡 partial · ❌ missing · — not applicable.

## Sessions and interchange

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| Pro Tools session `.ptx` (and `.ptf` from 7–9) | native | ❌ | ❌ | Proprietary, undocumented. Owner decision needed on black-box format study (G-03) |
| Session templates `.ptxt` | read/write | ❌ | ❌ | Not read or written. SoundCraft's own templates are `.scraft` files: Save As Template, and File > New (`session.new`) from a saved template (G-16) |
| AAF (Advanced Authoring Format) | import/export | 🟡 | 🟡 | #40, #1952. Linked mono/stereo WAV (integer or floating-point PCM) and uncompressed AIFF edits retain full source handles and relink. AIFF-C is unsupported. Embedded packed PCM imports copy complete sources for the selected tracks, with clip gain, gain lines, transition fades (linear when the file names that curve, otherwise equal-power) and markers. SoundCraft links mono OP-Atom MXF recordings (#1946) by file package, searches the selected media folder and configured Media Folders, and keeps edits offline until it finds the recordings. Long matching-rate mono MXF recordings stream from disk. Import budgets their caches and waveform data and still verifies the entire file. A track can combine audio inside the AAF with linked WAV, AIFF and MXF recordings (#2599). An unusable file holds back only the tracks that use it. All of it supports timecode mapping. Logic Pro exports import their tracks and edits (#2504): a stereo track arrives as its two mono tracks, and the level envelope Logic writes on each edit (its volume automation) becomes the clip's gain line (#2508), to within about 0.25 dB (1 dB for a very detailed one). Audio at another sample rate than the song is converted. Export writes tracks, clips, clip gain, fades, crossfades and markers with linked or embedded mono audio. Plugin processing remains open (G-03). |
| OMF | import/export | 🟡 | ❌ | Legacy, still delivered by some editors. #1503: OMF 2.0 with embedded PCM (WAVE/AIFF, 16/24/32-bit) imports through the embedded AAF path (positions, source handles, static gain, transitions as fades), up to 1 GiB. Refused with a message: external media files, 8-bit audio, and embedded audio over 16 MiB per source (a limit of the shared reader, craft-libs#7189). Export remains open (G-03) |
| DAWproject `.dawproject` | — | 🟡 | ❌ | #3673. Version 1.0 through `file.preview_dawproject` and `file.import_dawproject` (File > Import; choosing tracks only from the command line and MCP): tracks, folders, audio clips with gain and fades, basic mix, tempo, meter and markers. Embedded audio, and audio beside the project, is copied into the session. MIDI, plugins, sends, automation and time stretching are named and left out. Not yet tried with another DAW's export |
| Media Composer–compatible session | export | ❌ | ❌ | AAF variant |
| ADM BWF (Dolby Atmos master) | import/export | ❌ | ❌ | G-12 |
| SoundCraft session `.scraft` + `Audio Files/` | — | ✅ | ✅ | JSON (serde); mutated-file property test loads or fails cleanly; plugin state embedded. Fades save optional `curvature` (-1..1); missing values default to 0 and preserve legacy envelopes |
| Import Session Data (from another session) | Pro Tools sessions | 🟡 | — | From `.scraft` only |
| Audio played from outside the session | read/write | 🟡 | 🟡 | `file.import_audio` with `link: true` (#1946). The file is never moved or changed. It stays where it is, except that saving a session somewhere that can't open the link's path (another network share) copies its audio into that session's `Audio Files` folder. With `media_folder`, its audio is copied into one of the Media Folders as a 32-bit float Broadcast Wave with an identity of its own, at the session's rate, and linked there. Recordings can be made in a Media Folder the same way (Settings, or `media.configure` with `record_to`). New links verify the file bytes when reopened. A replacement stays offline. Only files linked from Media Folders with a Broadcast Wave or MXF identity can be found again after a move. Older links without an identity or digest still open by path. Off by default: Settings › Operation › Media Catalog (SoundCraft menu on macOS, Setup on Windows and Linux). A session with linked audio is saved as format version 3, which older builds refuse to open |
| Session info as text | export | — | ✅ | `file.export_session_text` |
| Clip groups `.rgrp` / ours `.scgrp` | read/write | 🟡 | 🟡 | Our own `.scgrp` format; Pro Tools' clip-group files not read |
| Track presets | read/write | 🟡 | 🟡 | Our own JSON presets, saved to a Track Presets folder and recalled from Track › Recall Track Preset or a track name's menu (#639). A send is recalled onto the session's bus of the same name; as in Pro Tools, a bus the session doesn't have is made with the preset's name and format (said in the status line), unless an output path or a built-in route has that name, when that send is left out and the track keeps its own; Pro Tools' track preset files not read. Recalling only a preset's inserts or sends from a slot is missing (G-16) |
| Fade presets, I/O settings, workspace, sync settings | read/write | ❌ | ❌ | Their equivalents don't exist yet (G-16) |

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
| Peak overviews | `.wfm` cache | ✅ (own) | ✅ (own) | Takes played from disk: `craft_audio::peak_file`, one `.peaks` file per audio file in `Waveform Cache` beside the session, rebuilt when missing, damaged or out of date (#2229); none are saved inside a Media Folder. Audio held in memory: `craft_audio::peaks`, computed on open, not saved |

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
session. On playback and in a bounce, a clip's SysEx goes to the track's CLAP, VST3 or Audio Unit
instrument. **Built-in instruments and external MIDI outputs do not get it**; the import command
says so when such packets are present. This does not complete MIDI or XG playback parity.

## Video

| Format | Pro Tools | Read | Write | Tests / notes |
|---|---|---|---|---|
| QuickTime / MP4, H.264 | import, bounce | ✅ | ❌ | Own pure-Rust decoder (Baseline/Main/High); mutated-movie fuzzing |
| Matroska (.mkv), H.264 | — | ✅ | ❌ | File → Import → Video and session reopen for supported 8-bit H.264. If audio is present, every populated audio track must start with the picture and use no codec delay. Unsupported picture configurations and staggered starts fall back to audio when readable. |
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
| 2026-12-31 | minor | DAWproject import of tracks, folders, audio clips, basic mix, tempo and markers (#3673); readiness estimate unchanged |
| 2026-12-22 | minor | Waveform overviews of takes played from disk are saved in the session's folder and reused (#2229); readiness estimate unchanged |
| 2026-12-17 | minor | OMF import of embedded PCM through the embedded AAF import (#1503); OMF with external media, sources over 16 MiB and OMF export remain; readiness estimate unchanged |
| 2026-12-14 | minor | The level envelopes of an AAF exported by Logic Pro become clip gain lines (#2508); readiness estimate unchanged |
| 2026-12-14 | minor | AAF exported by Logic Pro imports its tracks and edits; its level envelopes are reported and left out (#2504); readiness estimate unchanged |
| 2026-12-10 | minor | Audio imported and recorded into a Media Folder (#1946); readiness estimate unchanged |
| 2026-12-10 | minor | AAF edits of MXF recordings, found by file package and kept when offline (#1946); readiness estimate unchanged |
| 2026-12-10 | minor | Audio linked in place, and identified recordings found again in the Media Folders (#1946); readiness estimate unchanged |
| 2026-11-23 | minor | Track presets: a recalled send finds its bus by name; a missing bus is made with the preset's name and format, as in Pro Tools, and the status line says so |
| 2026-11-19 | minor | Track presets get their own row: saved to a Track Presets folder and recalled from the Track menu or a track name's menu (#639). Readiness estimate unchanged |
| 2026-11-18 | minor | Retain SMF SysEx packets through MIDI import/export and session saves, including SysEx-only tracks; playback forwarding remains unsupported |
| 2026-11-14 | minor | Strict external-WAV AAF import with editable clips, relink and timecode mapping; export and the wider AAF/OMF feature set remain unsupported; readiness estimate unchanged |
| 2026-11-11 | minor | Audio formats come from `craft-audio` (craft-libs); `crates/audio-io` is gone. New on import: Opus, AC-3/E-AC-3, `.mov`/`.mka` audio; AAC, ALAC and MP2 no longer go through symphonia; `.aifc` is a writable name |
| 2026-11-02 | trivial | WAV bounces (mix and stems) write a `bext` TimeReference: session timecode start plus bounce start (#1296) |
| 2026-10-19 | trivial | WAV and AIFF-C Float32 encoders retain finite headroom (#791); whole-file, streaming and bounce regression tests |
| 2026-10-13 | trivial | WAV: empty data chunk with trailing metadata (#466) |
| 2026-10-13 | minor | Fade curvature round-trips in sessions with a zero default for older files. Format version and readiness estimate unchanged |
| 2026-10-10 | major | Created: format inventory against Pro Tools 2026.4.1's declared document types and import/bounce options |
