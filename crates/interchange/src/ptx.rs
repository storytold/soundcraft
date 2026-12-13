//! Read-only reader for proprietary DAW session files (`.ptx`) that emits an interchange [`Plan`].
//!
//! Two structure paths run on every file and the better one wins: the vendored `ptx-format`
//! placement-block reader (`ptx_kit`, MIT) for the generations it decodes, and the skeleton scan
//! below for the rest. The skeleton scan's findings:
//!
//! The format is proprietary and undocumented. What was verified by black-box study of real
//! sessions is deliberately small and the reader only claims what it can check:
//!
//! - each 4096-byte page is XOR-obfuscated with a single byte (the filler dominating the page);
//!   decoding picks the page key by clean-byte score over the three most common raw bytes;
//! - decoded bytes 1..=16 hold the ASCII magic `0010111100101011` in every observed version;
//! - the media inventory appears as `[u32 len][name]['EVAW']` records whose names end in `.wav`;
//! - the track table repeats `2a 00 00 00` + 8-byte GUID + packed id (`u32` LE; high byte is the
//!   track kind, low 16 bits the table position) + `00` + `[u32 len][name]` rows;
//! - clip records use the skeleton `5a 02 00 ?? ?? ?? ?? 29 26 5a 01 00 ?? ?? ?? ?? 28 26`
//!   (the four `??` bytes are free); the generations observed open with `5a 02`/`5a 01`,
//!   `5a 05`/`5a 02` or `5a 0b`/`5a 05` and nothing else about the layout changes (verified by
//!   comparing the same session across its saved generations). Then `[u32 len][name]`, a 5-byte
//!   era flag and three `u24` fields. Their meaning depends on the flag shape, all verified over
//!   the real sessions studied: `00 00 30 33 00` is a region (X = Y = timeline start in samples,
//!   window starts at source offset 0, length in the first `u24`); `?? 30 30 33 08` is a comp
//!   alternative of its base region (X = source-file offset, Y = timeline end = base start +
//!   length); `00 00 30 00 00` with X = 0xfffe and Y = 0 is a media-inventory entry, not a
//!   timeline clip. Newer sessions carry a `44` era in the same field: `?? 30 30 44 08` passes the
//!   same take formulas (verified on 100% of media-resolved records of two independent sessions)
//!   and `00 00 30 44 00` is that era's media-inventory entry (its length equals the media's
//!   frame count in every record where the media is present). Every placed field is cross-checked
//!   against the resolved media (`offset + length <= frames` of the source the clip name points
//!   at; comp clips point at their base source by stripping a `-NN` suffix, keeping the tail's
//!   extension so the newer `-02.L` naming resolves too). Flag shapes outside these (e.g.
//!   `00 20 30 33 08`, `01 30 20 44 08`) occur but their fields do not follow the verified
//!   formulas and are reported, never guessed;
//! - a clip is attributed to a track by the `2a 00 00 00` + GUID trailer inside its record when
//!   that GUID equals a track-table row (verified to match exactly on two independent sessions),
//!   then by a unique name match (the clip's stem, or the base source its comp suffix points at,
//!   matching exactly one track name, case-insensitively), then by its base region's assignment;
//! - a constant-tempo block is anchored by `5a 03 00 5f 00 00 00 28 20 "Tempo"` and holds,
//!   relative to the anchor start, an `f64` base tempo at +68, an `f64` session sample rate at
//!   +94 and an optional `f64` tempo override at +102; the override wins when it is in range,
//!   the rate must equal the dominant session rate, and the block may appear twice (the second
//!   copy carries no override). Generations without the block report no tempo;
//!
//! Plugin state is detected and reported as metadata only: `<PluginName>` preset records (and
//! their XML) plus `MdChun` binary state chunks are counted and named in `warnings`, but preset
//! parameters are not imported — another product's plugin instances cannot be recreated here.
//!
//! What could **not** be decoded from the samples studied: which comp alternative of a region is
//! the selected take (no field marks it, so only one clip per region is placed and the
//! alternatives are counted), marker positions, tempo *change* maps (only the constant tempo is
//! stored in the blocks seen), automation curves, routing internals, playlists and MIDI. Older
//! session generations carry no clip records at all; `warnings` state exactly what was and was
//! not decoded (see the honesty rule for partial imports).
//!
//! No filesystem access happens here: the caller passes the raw file bytes and a [`PtxMediaResolver`]
//! that turns a media name into checked properties (typically a WAV header read).
//!
//! # Provenance
//! Written for SoundCraft from an independent black-box study of session files the operator owns.
//! No proprietary code, data or wording was copied; the observations above are behavioural facts
//! about bytes in files, recorded here as a behaviour specification.
//!
//! # Untrusted input
//! The session file is hostile input. Every scan is bounded:
//! - decoding processes at most the bytes the caller supplied (the engine caps the read);
//! - the media-name scan stops at [`MAX_MEDIA_NAMES`], walks at most [`MAX_NAME_WALK`] bytes back
//!   from each `EVAW` marker and only accepts printable ASCII;
//! - the version scan only looks at the first 4 KiB and only accepts `\d{1,2}\.\d{1,2}\.\d{1,2}`
//!   with boundaries that are not alphanumeric, dot or underscore;
//! - every source that reaches the plan is re-checked against the same limits the plan builder
//!   enforces (mono/stereo, frame range, sample-rate range, name length).
use crate::{ImportClip, ImportError, ImportTrack, Media, Plan, Rational};
use soundcraft_time::{MAX_POSITION, SampleRate};
use std::collections::{HashMap, HashSet};

type Result<T> = std::result::Result<T, ImportError>;
fn fail(s: impl Into<String>) -> ImportError {
    ImportError(s.into())
}

/// Page size of the XOR-obfuscated layout.
const PAGE: usize = 4096;
/// ASCII magic held by decoded bytes 1..=16 in every observed version.
const MAGIC: &[u8; 16] = b"0010111100101011";
/// Cap on distinct media names collected from one session.
const MAX_MEDIA_NAMES: usize = 10_000;
/// Bytes walked back from an `EVAW` marker looking for the start of the name.
const MAX_NAME_WALK: usize = 200;
/// Bytes of the decoded header searched for a version string.
const VERSION_WINDOW: usize = 4096;
/// Per-category cap on warnings so a session with hundreds of missing files stays readable.
const WARN_CAP: usize = 20;
/// Cap on track-table rows collected from one session.
const MAX_TRACKS: usize = 2_048;
/// Cap on clip records collected from one session.
const MAX_CLIP_RECORDS: usize = 20_000;
/// Longest track or clip name accepted (the on-disk length prefix is a `u32`).
const MAX_ROW_NAME: usize = 63;
/// Cap on plugin preset records counted from one session.
const MAX_PLUGIN_PRESETS: usize = 1_000;
/// Cap on distinct plugin names carried in the report.
const MAX_PLUGIN_NAMES: usize = 32;
/// Marker of the binary plugin-state chunk used by the generations that store no preset XML.
const PLUGIN_CHUNK: &[u8; 6] = b"MdChun";
/// Marker of a plugin preset record: `<PluginName>` inside the preset XML tree.
const PLUGIN_XML: &[u8] = b"<PluginName>";
/// Anchor of the constant-tempo block, relative to which the tempo fields sit at fixed offsets.
const TEMPO_ANCHOR: &[u8] = &[0x5a, 0x03, 0x00, 0x5f, 0x00, 0x00, 0x00, 0x28, 0x20, b'T', b'e', b'm', b'p', b'o'];
/// Byte offsets of the `f64` fields inside the tempo block, relative to the anchor start.
const TEMPO_BASE: usize = 68;
const TEMPO_RATE: usize = 94;
const TEMPO_OVERRIDE: usize = 102;

/// Undo the per-page XOR obfuscation.
///
/// For each page the key is chosen among the three most common raw bytes: the one whose decoding
/// leaves the most clean bytes (`0x00` or printable ASCII). Ties keep the most common byte, which
/// the dominating filler always wins. A trailing partial page is decoded like a full one.
pub fn decode(data: &[u8]) -> Vec<u8> {
    const CLEAN: [bool; 256] = {
        let mut t = [false; 256];
        t[0] = true;
        let mut i = 0x20;
        while i <= 0x7e {
            t[i] = true;
            i += 1;
        }
        t
    };
    let mut out = vec![0u8; data.len()];
    for (page, win) in data.chunks(PAGE).enumerate() {
        let p0 = page * PAGE;
        let mut freq = [0u32; 256];
        for &b in win {
            freq[b as usize] += 1;
        }
        // Three most common bytes, most common first, smaller byte on ties.
        let mut cand: Vec<(u32, u8)> = (0..256u16).map(|v| (freq[v as usize], v as u8)).collect();
        cand.sort_unstable_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
        cand.truncate(3);
        // Best clean score; a strict comparison keeps frequency order on ties. Padding zeros are
        // counted twice: a wrong key turns the zero filler into printable bytes and would outscore
        // the true key on clean bytes alone, but only the true key keeps the filler as zeros.
        let mut key = 0u8;
        let mut best = 0u64;
        for &(_, k) in &cand {
            let (mut clean, mut zeros) = (0u64, 0u64);
            for (v, &c) in freq.iter().enumerate() {
                let d = v ^ k as usize;
                if CLEAN[d] {
                    clean += u64::from(c);
                    if d == 0 {
                        zeros += u64::from(c);
                    }
                }
            }
            let score = clean + zeros;
            if score > best {
                best = score;
                key = k;
            }
        }
        for (i, &b) in win.iter().enumerate() {
            out[p0 + i] = b ^ key;
        }
    }
    out
}

/// First `\d{1,2}\.\d{1,2}\.\d{1,2}` token in the header window, with neutral boundaries.
fn find_version(decoded: &[u8]) -> Option<String> {
    let head = &decoded[..decoded.len().min(VERSION_WINDOW)];
    let digit = |j: usize| head.get(j).is_some_and(u8::is_ascii_digit);
    let dot = |j: usize| head.get(j) == Some(&b'.');
    let group = |j: usize| -> Option<usize> {
        if !digit(j) {
            return None;
        }
        if digit(j + 1) && digit(j + 2) {
            return None;
        }
        Some(1 + usize::from(digit(j + 1)))
    };
    let version_end = |i: usize| -> Option<usize> {
        let a = group(i)?;
        if !dot(i + a) {
            return None;
        }
        let b = group(i + a + 1)?;
        if !dot(i + a + 1 + b) {
            return None;
        }
        let c = group(i + a + 2 + b)?;
        Some(i + a + 2 + b + c)
    };
    let edge = |j: usize| head.get(j).is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'.' || *c == b'_');
    for i in 0..head.len() {
        if !digit(i) || (i > 0 && edge(i - 1)) {
            continue;
        }
        if let Some(end) = version_end(i) {
            if edge(end) {
                continue;
            }
            return head.get(i..end).map(|s| String::from_utf8_lossy(s).into_owned());
        }
    }
    None
}

fn version_token_ok(token: &[u8]) -> bool {
    let mut groups = 0usize;
    for g in token.split(|b| *b == b'.') {
        if g.is_empty() || g.len() > 2 || !g.iter().all(u8::is_ascii_digit) {
            return false;
        }
        groups += 1;
    }
    groups == 3
}

/// Whole-file scan for `[u32 len][version]` string records. New generations store one record in
/// the header; older ones repeat it per track row. A candidate needs the `u32` length to equal the
/// token length (3..=7), the token to be three 1..=2-digit dot-separated groups and no digit right
/// after it. The majority token wins; a tie reports `None` rather than guess.
fn version_consensus(decoded: &[u8]) -> Option<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for n in 3u32..=7 {
        let pref = n.to_le_bytes();
        let mut at = 0usize;
        while let Some(rel) = decoded[at..].windows(4).position(|w| *w == pref) {
            let i = at + rel;
            at = i + 1;
            let end = i + 4 + n as usize;
            if end > decoded.len() {
                continue;
            }
            let token = &decoded[i + 4..end];
            if !version_token_ok(token) {
                continue;
            }
            if decoded.get(end).is_some_and(u8::is_ascii_digit) {
                continue;
            }
            // Digits and dots only, so lossy is exact here.
            let text = String::from_utf8_lossy(token).into_owned();
            match counts.iter_mut().find(|(t, _)| *t == text) {
                Some(e) => e.1 += 1,
                None => counts.push((text, 1)),
            }
        }
    }
    let mut best_text: Option<String> = None;
    let mut best_count = 0usize;
    let mut tied = false;
    for (text, count) in counts {
        if count > best_count {
            best_text = Some(text);
            best_count = count;
            tied = false;
        } else if count == best_count {
            tied = true;
        }
    }
    if tied { None } else { best_text }
}

/// Distinct `.wav` media names listed in the session, in first-occurrence order.
///
/// Each `EVAW` marker is preceded by `[u32 len][name]`; the length prefix carries `0x00` bytes
/// that stop the backward walk. Only printable ASCII runs ending in `.wav` are accepted, and
/// duplicates (case-insensitive) collapse to the first occurrence.
fn media_names(decoded: &[u8]) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let mut seen: HashMap<String, ()> = HashMap::new();
    let mut at = 0usize;
    while names.len() < MAX_MEDIA_NAMES {
        let Some(off) = decoded[at..].windows(4).position(|w| w == b"EVAW").map(|o| at + o) else { break };
        at = off + 4;
        let mut start = off;
        let limit = off.saturating_sub(MAX_NAME_WALK);
        while start > limit && (0x20..=0x7e).contains(&decoded[start - 1]) {
            start -= 1;
        }
        // The backward walk only collected printable ASCII, so lossy is exact here.
        let text = String::from_utf8_lossy(&decoded[start..off]).into_owned();
        let lower = text.to_ascii_lowercase();
        if !lower.ends_with(".wav") || seen.contains_key(&lower) {
            continue;
        }
        seen.insert(lower, ());
        names.push(text);
    }
    names
}

/// Little-endian helpers that cannot panic: every caller bounds the slice first.
/// Plugin state present in the file: the number of `<PluginName>` preset records (their XML also
/// carries preset names and parameters, which are not imported), the distinct plugin names among
/// them (deduplicated, capped) and the number of binary `MdChun` state chunks for generations
/// that store no preset XML. Both scans are bounded.
fn plugin_metadata(decoded: &[u8]) -> (usize, Vec<String>, usize) {
    let mut count = 0usize;
    let mut names: Vec<String> = Vec::new();
    let mut pos = 0usize;
    while count < MAX_PLUGIN_PRESETS {
        let Some(rel) = decoded[pos..].iter().position(|&b| b == b'<').map(|o| pos + o) else { break };
        pos = rel + 1;
        if rel + PLUGIN_XML.len() > decoded.len() || &decoded[rel..rel + PLUGIN_XML.len()] != PLUGIN_XML {
            continue;
        }
        count += 1;
        let start = rel + PLUGIN_XML.len();
        let end = decoded[start..].iter().position(|&b| b == b'<' || b == 0).map_or(decoded.len(), |o| start + o);
        let token = &decoded[start..end.min(start + MAX_ROW_NAME)];
        if token.is_empty() || !printable(token) {
            continue;
        }
        let name = String::from_utf8_lossy(token).into_owned();
        if names.len() < MAX_PLUGIN_NAMES && !names.contains(&name) {
            names.push(name);
        }
    }
    let mut chunks = 0usize;
    let mut pos = 0usize;
    while chunks < MAX_PLUGIN_PRESETS {
        let Some(rel) = decoded[pos..].windows(PLUGIN_CHUNK.len()).position(|w| w == PLUGIN_CHUNK).map(|o| pos + o) else { break };
        chunks += 1;
        pos = rel + PLUGIN_CHUNK.len();
    }
    (count, names, chunks)
}

fn le_u32(d: &[u8], o: usize) -> u32 {
    u32::from(d[o]) | (u32::from(d[o + 1]) << 8) | (u32::from(d[o + 2]) << 16) | (u32::from(d[o + 3]) << 24)
}
fn le_u24(d: &[u8], o: usize) -> u32 {
    u32::from(d[o]) | (u32::from(d[o + 1]) << 8) | (u32::from(d[o + 2]) << 16)
}
fn printable(d: &[u8]) -> bool {
    d.iter().all(|c| (0x20..=0x7e).contains(c))
}

fn le_f64(d: &[u8], o: usize) -> f64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&d[o..o + 8]);
    f64::from_le_bytes(a)
}

/// Plausible session-tempo range; anything outside is treated as "no tempo stored here".
fn plausible_tempo(v: f64) -> bool {
    v.is_finite() && (20.0..=999.0).contains(&v)
}

/// The constant session tempo, when the file stores one.
///
/// Every tempo block is anchored by [`TEMPO_ANCHOR`]; the first block whose +94 rate matches
/// the dominant session rate is accepted and its +102 override wins over the +68 base when the
/// override is a plausible tempo. Sessions may repeat the block (the copy carries no override);
/// the first accepted block wins, which is the one carrying it.
fn session_tempo(decoded: &[u8], hz: u32) -> Option<f64> {
    let mut at = 0usize;
    while let Some(rel) = decoded[at..].windows(TEMPO_ANCHOR.len()).position(|w| w == TEMPO_ANCHOR) {
        let block = at + rel;
        at = block + 1;
        if block + TEMPO_OVERRIDE + 8 > decoded.len() {
            break;
        }
        if le_f64(decoded, block + TEMPO_RATE) != f64::from(hz) {
            continue;
        }
        let override_t = le_f64(decoded, block + TEMPO_OVERRIDE);
        if plausible_tempo(override_t) {
            return Some(override_t);
        }
        let base = le_f64(decoded, block + TEMPO_BASE);
        if plausible_tempo(base) {
            return Some(base);
        }
    }
    None
}

/// One validated row of the session track table.
struct TrackRec {
    /// The row's 8-byte GUID; clip trailers repeat track GUIDs to attribute clips.
    guid: [u8; 8],
    /// High byte of the packed id: 0 audio, 2 auxiliary/fx return, 5 master output.
    kind: u8,
    name: String,
}

/// Track-table rows in first-occurrence order. A row is `2a 00 00 00` + GUID + packed id +
/// `00` + `[u32 len][printable name]`; the table may repeat inside one file and rows sharing a
/// GUID collapse to the first occurrence. Everything else carrying the same tag (path records,
/// counters) fails the `00` byte, the name-length bound or the printable check.
fn track_records(decoded: &[u8]) -> Vec<TrackRec> {
    let mut out: Vec<TrackRec> = Vec::new();
    let mut seen: HashSet<[u8; 8]> = HashSet::new();
    let mut at = 0usize;
    while out.len() < MAX_TRACKS {
        let Some(off) = decoded[at..].windows(4).position(|w| w == b"\x2a\x00\x00\x00").map(|o| at + o) else { break };
        at = off + 4;
        if off + 21 >= decoded.len() {
            continue;
        }
        let nlen = le_u32(decoded, off + 17) as usize;
        if decoded[off + 16] != 0 || nlen == 0 || nlen > MAX_ROW_NAME || off + 21 + nlen > decoded.len() {
            continue;
        }
        let name = &decoded[off + 21..off + 21 + nlen];
        if !printable(name) {
            continue;
        }
        let mut guid = [0u8; 8];
        guid.copy_from_slice(&decoded[off + 4..off + 12]);
        if !seen.insert(guid) {
            continue;
        }
        let packed = le_u32(decoded, off + 12);
        out.push(TrackRec { guid, kind: (packed >> 24) as u8, name: String::from_utf8_lossy(name).into_owned() });
    }
    out
}

/// One clip record: the name, the 5-byte era flag and the three `u24` fields that follow it
/// (length, X, Y). Every generation observed stores the same three fields at the same offsets;
/// their meaning depends on the flag (see [`ClipKind`]). `guid` is the 8-byte GUID of the first
/// `2a 00 00 00` row inside the record's extent (up to the next record), the track trailer.
struct ClipRec {
    name: String,
    flag: [u8; 5],
    len: u32,
    x: u32,
    y: u32,
    guid: Option<[u8; 8]>,
}

/// How far past a record's name the trailer scan and the position fields reach.
const CLIP_TAIL: usize = 14;
/// Cap on the bytes scanned for a record's trailer when no following record bounds it.
const MAX_TRAILER_SCAN: usize = 512;

/// True when the 18 bytes at `o` match the clip skeleton with the four counter slots free.
/// Three generations exist: `5a 02 ... 5a 01`, `5a 05 ... 5a 02` and `5a 0b ... 5a 05`; the
/// remaining fixed bytes and everything after the name are shared between them.
fn skeleton_at(d: &[u8], o: usize) -> bool {
    const FIXED: [(usize, u8); 8] = [(0, 0x5a), (2, 0x00), (7, 0x29), (8, 0x26), (9, 0x5a), (11, 0x00), (16, 0x28), (17, 0x26)];
    if o + 18 > d.len() || !FIXED.iter().all(|&(i, b)| d[o + i] == b) {
        return false;
    }
    matches!((d[o + 1], d[o + 10]), (0x02, 0x01) | (0x05, 0x02) | (0x0b, 0x05))
}

/// Clip records in file order: skeleton, `[u32 len][printable name]`, 5-byte flag, then three
/// `u24` fields (length, X, Y). Each record's trailer GUID is the first `2a 00 00 00` row within
/// its extent (the next record's start, or a bounded scan past the name).
fn clip_records(decoded: &[u8]) -> Vec<ClipRec> {
    let mut hits: Vec<(usize, usize)> = Vec::new(); // (record start, name end)
    let mut at = 0usize;
    while hits.len() < MAX_CLIP_RECORDS {
        let Some(rel) = decoded[at..].iter().position(|&b| b == 0x5a).map(|o| at + o) else { break };
        at = rel + 1;
        if rel + 22 > decoded.len() || !skeleton_at(decoded, rel) {
            continue;
        }
        let nlen = le_u32(decoded, rel + 18) as usize;
        if nlen == 0 || nlen > MAX_ROW_NAME {
            continue;
        }
        let nstart = rel + 22;
        if nstart + nlen + CLIP_TAIL > decoded.len() {
            continue;
        }
        let name = &decoded[nstart..nstart + nlen];
        if !printable(name) {
            continue;
        }
        hits.push((rel, nstart + nlen));
        at = nstart + nlen + CLIP_TAIL;
    }
    let mut out: Vec<ClipRec> = Vec::with_capacity(hits.len());
    for (i, &(rel, name_end)) in hits.iter().enumerate() {
        let extent_end = hits.get(i + 1).map_or((name_end + MAX_TRAILER_SCAN).min(decoded.len()), |&(next, _)| next);
        let mut guid = None;
        let scan_end = extent_end.min(name_end + MAX_TRAILER_SCAN);
        let probe = name_end + CLIP_TAIL;
        if let Some(off) =
            decoded[probe..scan_end].windows(4).position(|w| w == b"\x2a\x00\x00\x00").map(|o| probe + o).filter(|&off| off + 12 <= decoded.len())
        {
            let mut arr = [0u8; 8];
            arr.copy_from_slice(&decoded[off + 4..off + 12]);
            guid = Some(arr);
        }
        let ne = name_end;
        out.push(ClipRec {
            name: String::from_utf8_lossy(&decoded[rel + 22..name_end]).into_owned(),
            flag: [decoded[ne], decoded[ne + 1], decoded[ne + 2], decoded[ne + 3], decoded[ne + 4]],
            len: le_u24(decoded, ne + 5),
            x: le_u24(decoded, ne + 8),
            y: le_u24(decoded, ne + 11),
            guid,
        });
    }
    out
}

/// What a clip record's fields mean, decided by the 5-byte era flag and the X/Y sentinels.
enum ClipKind {
    /// A media-inventory entry (`X` = 0xfffe sentinel, `Y` = 0): a source listing, not a timeline clip.
    Pool,
    /// A region on the timeline: `X` = `Y` = timeline start in samples, length in `len`, source window starts at 0.
    Base,
    /// A comp alternative of its base region: `X` = source-file offset, `Y` = timeline end,
    /// length in `len`; it shares the base's timeline slot.
    Take,
    /// Any other flag or sentinel shape: not understood, reported, never guessed.
    Unrecognized,
}

/// Classify a clip record. The flag shapes are the ones verified across the real sessions:
/// `00 00 30 33 00` base, `?? 30 30 (33|44) 08` take (the first byte varies within a family),
/// `00 00 30 00 00` media-pool entry, and `00 00 30 44 00` the media-pool entry of the newer
/// `44` era (its `len` equals the media's frame count in every record of two sessions where
/// the era appears, and its take records pass the same offset/length guards as the `33` era).
/// Variants such as `00 20 30 33 08`, `01 30 10 33 08` or `01 30 20 44 08` occur but their
/// fields do not follow the verified formulas; they stay unrecognized.
fn clip_kind(c: &ClipRec) -> ClipKind {
    if c.flag == [0x00, 0x00, 0x30, 0x00, 0x00] && c.x == 0xff_fe && c.y == 0 {
        return ClipKind::Pool;
    }
    if c.flag == [0x00, 0x00, 0x30, 0x44, 0x00] {
        return ClipKind::Pool;
    }
    if c.flag == [0x00, 0x00, 0x30, 0x33, 0x00] && c.x == c.y && c.x != 0xff_ffff {
        return ClipKind::Base;
    }
    if c.flag[1] == 0x30 && c.flag[2] == 0x30 && matches!(c.flag[3], 0x33 | 0x44) && c.flag[4] == 0x08 {
        return ClipKind::Take;
    }
    ClipKind::Unrecognized
}

/// The family a clip belongs to: its stem, or for a `-NN` suffix the base stem it points at.
fn family_stem(name: &str) -> String {
    let stem = row_stem(name);
    base_of(&stem).unwrap_or(stem)
}

/// File stem of a media or clip name: lowercased, without any directory part or `.wav` suffix.
pub(crate) fn row_stem(name: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let file = lower.rsplit(['/', '\\']).next().unwrap_or(&lower);
    match file.strip_suffix(".wav") {
        Some(stem) => stem.to_string(),
        None => file.to_string(),
    }
}

/// The base source a comp clip names: when the stem ends in `-` followed by digits (optionally
/// with an extension such as the newer generations' `-02.L`), the digits and extension are
/// dropped and the extension of the tail is kept, so `-02.L` of `base.l` resolves to `base.l`.
fn base_of(stem: &str) -> Option<String> {
    let (head, tail) = stem.rsplit_once('-')?;
    if head.is_empty() {
        return None;
    }
    let (digits, ext) = match tail.split_once('.') {
        Some((d, e)) => (d, Some(e)),
        None => (tail, None),
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some(match ext {
        Some(e) => format!("{head}.{e}"),
        None => head.to_string(),
    })
}

/// Lowercased name candidates a clip can share with its track: the stem, the stem without its
/// final extension, the comp base (tail extension kept) and that base without the extension.
pub(crate) fn name_candidates(stem: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::with_capacity(4);
    let mut push = |c: &str| {
        if !c.is_empty() && !out.iter().any(|s| s == c) {
            out.push(c.to_string());
        }
    };
    push(stem);
    if let Some((head, _)) = stem.rsplit_once('.') {
        push(head);
    }
    if let Some(base) = base_of(stem) {
        push(&base);
        if let Some((head, _)) = base.rsplit_once('.') {
            push(head);
        }
    }
    out
}

/// For every clip record, the index of its track. Three keys, in order of trust:
/// 1. the record's trailer GUID, when it equals a track-table row GUID (verified to match
///    exactly on two independent sessions);
/// 2. a unique name match: the one track whose name matches one of the clip's stem candidates;
/// 3. the base region's assignment: a `-NN` take whose own name matches nothing inherits the
///    track of the clip record whose stem is its base.
///
/// A clip that matches nothing comes back as `None` and is reported unattributed.
fn clip_track_assignment(tracks: &[TrackRec], clips: &[ClipRec]) -> Vec<Option<usize>> {
    let mut by_guid: HashMap<[u8; 8], usize> = HashMap::new();
    for (i, t) in tracks.iter().enumerate() {
        by_guid.entry(t.guid).or_insert(i);
    }
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, t) in tracks.iter().enumerate() {
        by_name.entry(t.name.to_ascii_lowercase()).or_default().push(i);
    }
    let mut by_clip_stem: HashMap<String, usize> = HashMap::new();
    for (ci, c) in clips.iter().enumerate() {
        by_clip_stem.entry(row_stem(&c.name)).or_insert(ci);
    }
    let named: Vec<Option<usize>> = clips
        .iter()
        .map(|c| {
            if let Some(&ti) = c.guid.and_then(|g| by_guid.get(&g)) {
                return Some(ti);
            }
            let mut found: Option<usize> = None;
            for cand in name_candidates(&row_stem(&c.name)) {
                for &ti in by_name.get(&cand).into_iter().flatten() {
                    match found {
                        None => found = Some(ti),
                        Some(f) if f != ti => return None,
                        Some(_) => {}
                    }
                }
            }
            found
        })
        .collect();
    named
        .iter()
        .enumerate()
        .map(|(ci, slot)| {
            if slot.is_some() {
                return *slot;
            }
            let stem = row_stem(&clips[ci].name);
            base_of(&stem).and_then(|base| by_clip_stem.get(&base).copied()).and_then(|bi| named[bi])
        })
        .collect()
}

/// Checked properties of one media file named in the session.
#[derive(Debug, Clone)]
pub struct PtxMediaInfo {
    /// Absolute, resolved path of the file that will be imported.
    pub path: String,
    pub channels: u16,
    pub frames: u64,
    pub sample_rate: u32,
}

#[derive(Debug, Clone)]
pub enum PtxMediaError {
    /// The media file named by the session does not exist (or was not found).
    Missing(String),
    /// The file exists but its properties are unusable (message says why).
    Invalid(String),
}

/// Supplies checked properties for a media name listed in the session.
pub trait PtxMediaResolver {
    fn resolve(&mut self, name: &str) -> std::result::Result<PtxMediaInfo, PtxMediaError>;
}

pub struct PtxOptions<'a> {
    /// Session name when the file holds none (usually the file stem).
    pub default_name: &'a str,
}

/// What the reader could verify about a session.
#[derive(Debug)]
pub struct PtxReport {
    /// Session plan: name, dominant sample rate, media inventory and whatever track and clip
    /// structure the file generation exposes (older generations carry none).
    pub plan: Plan,
    /// Application version string: the majority `[u32 len][version]` record over the whole file,
    /// falling back to the first version-shaped token inside the header window.
    pub version: Option<String>,
    /// Distinct media files the session names.
    pub media_total: usize,
    /// Media files that resolved, passed the checks and matched the session rate.
    pub media_kept: usize,
    /// Validated track-table rows found in the file.
    pub track_total: usize,
    /// Clip records found in the file.
    pub clip_total: usize,
    /// Clips that reached the plan with a verified length and a track.
    pub clip_imported: usize,
    /// Constant session tempo when the file's tempo block stores one and its rate matches
    /// the dominant session rate; `None` for generations without the block.
    pub tempo: Option<f64>,
    /// `<PluginName>` preset records detected in the file (instances, not distinct names).
    pub plugin_presets: usize,
    /// Distinct plugin names among the detected presets (deduplicated, capped); metadata only —
    /// preset parameters are not imported because another product's plugin state cannot be
    /// recreated here.
    pub plugin_names: Vec<String>,
    /// Binary plugin-state chunks (`MdChun`) for generations that store presets without XML.
    pub plugin_state_chunks: usize,
    /// Media named by the session but never found on disk.
    pub media_missing: usize,
    /// Media found but structurally unusable (bad channel count, zero or absurd length, bad rate).
    pub media_invalid: usize,
    /// Media that resolved and validated but runs at a rate other than the dominant session rate.
    pub media_rate_skipped: usize,
    /// Clip records that did not reach the plan, per reason.
    pub clips_skipped: SkipCounts,
}

fn structurally_valid(info: &PtxMediaInfo) -> bool {
    !info.path.is_empty()
        && (1..=2).contains(&info.channels)
        && info.frames >= 1
        && info.frames <= MAX_POSITION.unsigned_abs()
        && SampleRate::new(info.sample_rate).is_ok()
}

/// Read a session: verify the magic, inventory the media, resolve each name through `resolver`
/// and build a session-shell [`Plan`] from everything that checks out.
///
/// Fails when the bytes are not a session, when the name is unusable, when no media resolves or
/// when the dominant rate is out of range. Everything else lands in `plan.warnings`.
pub fn read_ptx(data: &[u8], opts: &PtxOptions, resolver: &mut dyn PtxMediaResolver) -> Result<PtxReport> {
    let decoded = decode(data);
    if decoded.len() <= 16 || &decoded[1..17] != MAGIC {
        return Err(fail("not a session file of this format (magic check failed)"));
    }
    let name = opts.default_name;
    if name.is_empty() || name.chars().count() > soundcraft_model::MAX_NAME_CHARS {
        return Err(fail("session name empty or too long"));
    }
    let version = version_consensus(&decoded).or_else(|| find_version(&decoded));
    let names = media_names(&decoded);
    if names.is_empty() {
        return Err(fail("session lists no media files"));
    }

    let mut kept: Vec<(&String, PtxMediaInfo)> = Vec::new();
    let mut invalid = 0usize;
    let mut invalid_warns: Vec<String> = Vec::new();
    let mut missing = 0usize;
    let mut missing_warns: Vec<String> = Vec::new();
    let mut rate_counts: HashMap<u32, (usize, usize)> = HashMap::new();
    for (idx, name) in names.iter().enumerate() {
        match resolver.resolve(name) {
            Ok(info) => {
                if !structurally_valid(&info) {
                    invalid += 1;
                    if invalid_warns.len() < WARN_CAP {
                        invalid_warns.push(format!("media unusable: {name}"));
                    }
                    continue;
                }
                let entry = rate_counts.entry(info.sample_rate).or_insert((0, idx));
                entry.0 += 1;
                kept.push((name, info));
            }
            Err(PtxMediaError::Missing(_)) => {
                missing += 1;
                if missing_warns.len() < WARN_CAP {
                    missing_warns.push(format!("media not found: {name}"));
                }
            }
            Err(PtxMediaError::Invalid(m)) => {
                invalid += 1;
                if invalid_warns.len() < WARN_CAP {
                    invalid_warns.push(format!("media invalid: {name}: {m}"));
                }
            }
        }
    }
    if missing > WARN_CAP {
        missing_warns.push(format!("... and {} more missing media files", missing - WARN_CAP));
    }
    if invalid > WARN_CAP {
        invalid_warns.push(format!("... and {} more unusable media files", invalid - WARN_CAP));
    }

    // Dominant rate among structurally valid media; ties keep the first-seen rate.
    let dominant = rate_counts.into_iter().max_by_key(|(_, (count, first))| (*count, std::cmp::Reverse(*first))).map(|(rate, _)| rate);
    let Some(dominant) = dominant else {
        return Err(fail("no media files could be resolved; a session rate could not be determined"));
    };
    if SampleRate::new(dominant).is_err() {
        return Err(fail("session sample rate out of range"));
    }

    let kept_len = kept.len();
    let mut sources: Vec<Media> = Vec::new();
    let mut mixed_warns: Vec<String> = Vec::new();
    for (i, (name, info)) in kept.into_iter().enumerate() {
        if info.sample_rate != dominant {
            if mixed_warns.len() < WARN_CAP {
                mixed_warns.push(format!("media skipped: {name} is {} Hz, session rate is {dominant} Hz", info.sample_rate));
            }
            continue;
        }
        sources.push(Media {
            key: format!("ptx-{i}"),
            name: name.clone(),
            path: info.path.clone(),
            channels: info.channels,
            frames: info.frames,
            sample_rate: info.sample_rate,
        });
    }

    // The placement-block reader reads the session's own layout, so when it decodes the file and
    // places any clip its structure wins outright. The skeleton scan's raw record count is not a
    // fidelity measure: it counts take records and every playlist generation of the file, and a
    // misread trailer GUID can pile them all onto one track. The skeleton remains the fallback
    // for the generations the vendored reader cannot decode, and for files whose placement
    // blocks placed nothing.
    let skeleton = assemble_structure(&decoded, &sources, dominant);
    let (import_tracks, struct_warns, clip_total, clip_imported, clips_skipped, track_total) =
        match crate::ptx_kit::map_structure(data, &sources, dominant) {
            Some(kit) if kit.clip_imported > 0 => (kit.import_tracks, kit.warnings, kit.clip_total, kit.clip_imported, kit.counts, kit.tracks_total),
            _ => (skeleton.1, skeleton.2, skeleton.3, skeleton.4, skeleton.5, skeleton.0.len()),
        };
    let (plugin_presets, plugin_names, plugin_state_chunks) = plugin_metadata(&decoded);

    let mut warnings = struct_warns;
    warnings.extend(invalid_warns);
    warnings.extend(missing_warns);
    warnings.extend(mixed_warns);
    if plugin_presets > 0 || plugin_state_chunks > 0 {
        let names = if plugin_names.is_empty() { String::from("names not recoverable") } else { plugin_names.join(", ") };
        warnings.push(format!(
            "Plugin state detected: {} preset record(s) and {} binary state chunk(s); plugin name(s): {names}. Preset parameters were not imported: another product's plugin instances cannot be recreated here, so only this metadata is preserved and reported.",
            plugin_presets, plugin_state_chunks
        ));
    }

    let media_kept = sources.len();
    Ok(PtxReport {
        plugin_presets,
        plugin_names,
        plugin_state_chunks,
        plan: Plan {
            schema_version: 1,
            name: name.to_string(),
            sample_rate: dominant,
            timecode_start: Rational(0, 1),
            frame_rate: None,
            sources,
            tracks: import_tracks,
            warnings,
            // The source DAW stacks clips on a track and sums the overlap in playback; the
            // decoder keeps that stacking instead of flattening it away.
            allow_overlapping_clips: true,
        },
        version,
        media_total: names.len(),
        media_kept,
        media_missing: missing,
        media_invalid: invalid,
        media_rate_skipped: kept_len - media_kept,
        clips_skipped,
        track_total,
        clip_total,
        clip_imported,
        tempo: session_tempo(&decoded, dominant),
    })
}

/// Why a clip record did not reach the plan. Every bucket is reported, never silently dropped.
#[derive(Debug, Default)]
pub struct SkipCounts {
    pub unassigned: usize,
    pub on_excluded_track: usize,
    pub no_media: usize,
    pub unverified: usize,
    pub channel_mismatch: usize,
    pub overflow: usize,
    /// Records that list a media file (the `X` = 0xfffe source-pool entries), not timeline clips.
    pub source_pool: usize,
    /// Comp alternatives of a region whose slot is already filled by its base or an earlier take;
    /// the selected take is not stored in a decodable field, so stacking them would double audio.
    pub comp_alternative: usize,
    /// Records whose flag or position shape matches none of the verified layouts.
    pub unrecognized: usize,
    /// Muted clips on a track playlist: the source DAW does not play them, so they are not imported.
    pub muted: usize,
    /// Fade shapes attached to playlist entries: shape records, not audio.
    pub fade: usize,
    /// Placements that carry only a tick position; converting ticks to samples needs a tempo map
    /// the plan does not carry yet.
    pub tick_position: usize,
    /// Group references that name a clip group instead of a single region.
    pub group: usize,
    /// Clips of a track's alternate playlists; only the active playlist is placed.
    pub alternate_playlist: usize,
    /// Placements in playlists no track row references (orphan playlists): no track exists to
    /// host them.
    pub orphan_playlist: usize,
    /// The second placement of a stereo pair stored as `.L` and `.R` regions over the same window
    /// (one stereo file or a pair of mono files): the pair places as one clip, the twin is
    /// counted, never stacked.
    pub pair_duplicate: usize,
}

/// Parse the track table and clip records, assign clips to tracks and place the accepted ones
/// end to end per track. Returns the parsed rows, the plan tracks, the warnings that describe
/// the structural layer and the clip counters.
fn assemble_structure(decoded: &[u8], sources: &[Media], hz: u32) -> (Vec<TrackRec>, Vec<ImportTrack>, Vec<String>, usize, usize, SkipCounts) {
    let tracks = track_records(decoded);
    let clips = clip_records(decoded);
    let clip_total = clips.len();
    let assignment = clip_track_assignment(&tracks, &clips);

    let mut by_stem: HashMap<String, usize> = HashMap::new();
    for (i, s) in sources.iter().enumerate() {
        by_stem.entry(row_stem(&s.name)).or_insert(i);
    }

    let mut buckets: Vec<Vec<usize>> = vec![Vec::new(); tracks.len()];
    let mut counts = SkipCounts::default();
    for (ci, slot) in assignment.iter().enumerate() {
        match clip_kind(&clips[ci]) {
            ClipKind::Pool => counts.source_pool += 1,
            ClipKind::Unrecognized => counts.unrecognized += 1,
            _ => match slot {
                Some(ti) => buckets[*ti].push(ci),
                None => counts.unassigned += 1,
            },
        }
    }

    let mut import_tracks: Vec<ImportTrack> = Vec::new();
    let mut empty_audio = 0usize;
    let mut excluded_aux = 0usize;
    let mut excluded_other = 0usize;
    let mut clips_imported = 0usize;

    for (ti, tr) in tracks.iter().enumerate() {
        if tr.kind != 0 && tr.kind != 2 {
            // Master output (5) and any other kind have no plan representation; clips
            // attributed to them are counted, never silently dropped.
            excluded_other += 1;
            counts.on_excluded_track += buckets[ti].len();
            continue;
        }
        let mut channels: Option<u16> = None;
        let mut placed: Vec<ImportClip> = Vec::new();
        // One clip per region family per track: a base and its comp takes share a timeline
        // slot, and overlapping clips sum in playback, so alternatives are counted, not stacked.
        let mut families: HashSet<String> = HashSet::new();
        for &ci in &buckets[ti] {
            let c = &clips[ci];
            let family = family_stem(&c.name);
            if families.contains(&family) {
                counts.comp_alternative += 1;
                continue;
            }
            let stem = row_stem(&c.name);
            let Some(&si) = by_stem.get(&stem).or_else(|| base_of(&stem).and_then(|b| by_stem.get(b.as_str()))) else {
                counts.no_media += 1;
                continue;
            };
            // Rational is seconds: frames at the session rate, not raw frame counts.
            let (start, end, off) = match clip_kind(c) {
                ClipKind::Base => {
                    if c.len == 0 || u64::from(c.len) > sources[si].frames {
                        counts.unverified += 1;
                        continue;
                    }
                    let end = i64::from(c.x) + i64::from(c.len);
                    (i64::from(c.x), end, 0i64)
                }
                ClipKind::Take => {
                    if c.len == 0 || c.y < c.len || u64::from(c.x) + u64::from(c.len) > sources[si].frames {
                        counts.unverified += 1;
                        continue;
                    }
                    (i64::from(c.y) - i64::from(c.len), i64::from(c.y), i64::from(c.x))
                }
                ClipKind::Pool | ClipKind::Unrecognized => continue,
            };
            if end > MAX_POSITION {
                counts.overflow += 1;
                continue;
            }
            match channels {
                None => channels = Some(sources[si].channels),
                Some(ch) if ch != sources[si].channels => {
                    counts.channel_mismatch += 1;
                    continue;
                }
                Some(_) => {}
            }
            families.insert(family);
            placed.push(ImportClip {
                name: c.name.clone(),
                source: sources[si].key.clone(),
                start: Rational(start, i64::from(hz)),
                end: Rational(end, i64::from(hz)),
                offset: Rational(off, i64::from(hz)),
            });
        }
        match channels {
            Some(ch) => {
                clips_imported += placed.len();
                import_tracks.push(ImportTrack { name: tr.name.clone(), channels: ch, clips: placed });
            }
            None if tr.kind == 0 => {
                // The name survives even with no importable media; the layout is an assumption.
                empty_audio += 1;
                import_tracks.push(ImportTrack { name: tr.name.clone(), channels: 2, clips: Vec::new() });
            }
            None => excluded_aux += 1,
        }
    }

    let mut warnings: Vec<String> = Vec::new();
    if tracks.is_empty() && clip_total == 0 {
        warnings.push(
            "No track or clip structure was found in this session generation; the plan is a shell: name, sample rate and media inventory only."
                .into(),
        );
    } else {
        warnings.push(format!(
            "The plan carries {} track(s) and {} placed clip(s). Clip positions come from the record fields verified on real sessions: a region starts at its X sample offset; a comp alternative of an already-placed region is counted, never stacked, because the selected take is not stored in a decodable field. Clips are attributed to a track by trailer GUID first, then by unique name match, then by their base region's track. Marker, tempo change map, automation, routing, playlist and MIDI records were not found in the decoded structure of this generation, so nothing of the kind was imported.",
            import_tracks.len(),
            clips_imported
        ));
    }
    let skipped = counts.unassigned
        + counts.on_excluded_track
        + counts.no_media
        + counts.unverified
        + counts.channel_mismatch
        + counts.overflow
        + counts.source_pool
        + counts.comp_alternative
        + counts.unrecognized;
    if skipped > 0 {
        let mut parts: Vec<String> = Vec::new();
        if counts.unassigned > 0 {
            parts.push(format!("{} whose name and trailer match no track uniquely", counts.unassigned));
        }
        if counts.on_excluded_track > 0 {
            parts.push(format!("{} attributed to a master or unknown-kind row", counts.on_excluded_track));
        }
        if counts.no_media > 0 {
            parts.push(format!("{} whose media is missing or was skipped", counts.no_media));
        }
        if counts.unverified > 0 {
            parts.push(format!("{} whose length or window could not be verified against the media", counts.unverified));
        }
        if counts.channel_mismatch > 0 {
            parts.push(format!("{} with a channel layout unlike the track", counts.channel_mismatch));
        }
        if counts.overflow > 0 {
            parts.push(format!("{} beyond the session time limit", counts.overflow));
        }
        if counts.source_pool > 0 {
            parts.push(format!("{} media-inventory entries (not timeline clips)", counts.source_pool));
        }
        if counts.comp_alternative > 0 {
            parts.push(format!("{} comp alternatives of an already-placed region", counts.comp_alternative));
        }
        if counts.unrecognized > 0 {
            parts.push(format!("{} with a flag or position shape this reader does not understand", counts.unrecognized));
        }
        warnings.push(format!("Skipped clip records: {}.", parts.join(", ")));
    }
    if empty_audio > 0 {
        warnings
            .push(format!("{} audio track(s) carry no importable media and were kept empty; their channel layout is assumed stereo.", empty_audio));
    }
    if excluded_aux > 0 || excluded_other > 0 {
        warnings.push(format!(
            "Excluded from the track list: {} empty auxiliary row(s) and {} master or unknown-kind row(s).",
            excluded_aux, excluded_other
        ));
    }
    (tracks, import_tracks, warnings, clip_total, clips_imported, counts)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Own-work fixture: wrap a decoded body in the per-page XOR layout. The filler is 0x00, so
    /// the raw pages are dominated by the key byte and `decode` must recover the body exactly.
    fn encode_ptx(body: &[u8]) -> Vec<u8> {
        let key = 0xa5u8;
        body.chunks(PAGE).flat_map(|chunk| chunk.iter().map(move |b| b ^ key)).collect()
    }

    /// Separator prefix: keeps version-like payload away from the all-digit magic, as in real files.
    fn sep(payload: &[u8]) -> Vec<u8> {
        let mut out = b"Info".to_vec();
        out.push(0);
        out.extend_from_slice(payload);
        out
    }

    /// Build a decoded body: padding byte, magic, then payload, zero-padded to a page boundary.
    fn body(magic: bool, payload: &[u8]) -> Vec<u8> {
        let mut out = vec![0x00];
        if magic {
            out.extend_from_slice(MAGIC);
        }
        out.extend_from_slice(payload);
        while out.len() % PAGE != 0 {
            out.push(0x00);
        }
        out
    }

    /// An `EVAW` media record: `[u32 len][name]['EVAW']`.
    fn evaw(name: &str) -> Vec<u8> {
        let mut out = (name.len() as u32).to_be_bytes().to_vec();
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b"EVAW");
        out
    }

    struct Stub {
        files: HashMap<String, std::result::Result<PtxMediaInfo, PtxMediaError>>,
        calls: usize,
    }
    impl Stub {
        fn new(entries: &[(&str, std::result::Result<PtxMediaInfo, PtxMediaError>)]) -> Stub {
            Stub { files: entries.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect(), calls: 0 }
        }
        fn ok(name: &str, channels: u16, rate: u32) -> PtxMediaInfo {
            PtxMediaInfo { path: format!("/media/{name}"), channels, frames: 480_000, sample_rate: rate }
        }
    }
    impl PtxMediaResolver for Stub {
        fn resolve(&mut self, name: &str) -> std::result::Result<PtxMediaInfo, PtxMediaError> {
            self.calls += 1;
            match self.files.get(&name.to_ascii_lowercase()).cloned() {
                Some(Ok(info)) => Ok(info),
                Some(Err(e)) => Err(e),
                None => Err(PtxMediaError::Missing(name.to_string())),
            }
        }
    }

    const OPTS: PtxOptions<'static> = PtxOptions { default_name: "Shell" };

    #[test]
    fn decode_recovers_the_body_exactly() {
        let plain = body(true, b"payload bytes here");
        assert_eq!(decode(&encode_ptx(&plain)), plain);
    }

    #[test]
    fn a_printable_page_keeps_its_zero_filler() {
        // The zero filler dominates, as in real files. A wrong key that turns the filler and the
        // small bytes into printable letters outscores the true key on clean bytes alone (4096 vs
        // 3300); counting the decoded zeros twice keeps the key that keeps the padding as zeros.
        let mut page = vec![0x00u8; 2100];
        page.extend(std::iter::repeat_n(b'A', 1200));
        page.extend(std::iter::repeat_n(0x02u8, 400));
        page.extend(std::iter::repeat_n(0x03u8, 396));
        assert_eq!(page.len(), PAGE);
        assert_eq!(decode(&page), page);
    }

    #[test]
    fn handles_a_trailing_partial_page() {
        // Filler must dominate every page, as in real files; trim leaves a full page plus a partial one.
        let plain = body(true, &vec![0u8; 5000]);
        let plain = &plain[..plain.len() - 100];
        assert_eq!(decode(&encode_ptx(plain)), plain);
    }

    #[test]
    fn rejects_bytes_without_the_magic() {
        let raw = encode_ptx(&body(false, b"not a session"));
        let mut stub = Stub::new(&[]);
        let err = read_ptx(&raw, &OPTS, &mut stub).unwrap_err();
        assert!(err.0.contains("magic"), "unexpected error: {}", err.0);
    }

    #[test]
    fn rejects_empty_input() {
        let mut stub = Stub::new(&[]);
        assert!(read_ptx(&[], &OPTS, &mut stub).is_err());
    }

    #[test]
    fn shell_plan_carries_media_and_scope_warning() {
        let mut payload = sep(b"10.3.10 ");
        payload.extend(evaw("Kick.wav"));
        payload.extend(evaw("Bus.wav"));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("Kick.wav", Ok(Stub::ok("Kick.wav", 1, 48_000))), ("Bus.wav", Ok(Stub::ok("Bus.wav", 2, 48_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.version.as_deref(), Some("10.3.10"));
        assert_eq!(report.plan.sample_rate, 48_000);
        assert_eq!(report.plan.name, "Shell");
        assert_eq!(report.plan.sources.len(), 2);
        assert!(report.plan.sources[0].key != report.plan.sources[1].key);
        assert_eq!(report.plan.tracks.len(), 0);
        assert_eq!(report.media_total, 2);
        assert_eq!(report.media_kept, 2);
        assert!(report.plan.warnings[0].contains("shell"), "scope warning missing: {:?}", report.plan.warnings);
        // A generation without the tempo block reports no tempo.
        assert_eq!(report.tempo, None);
        // The plan must survive the real builder untouched.
        let built = crate::build_session(report.plan).unwrap();
        assert_eq!(built.report.handles.len(), 0);
    }

    /// Own-work fixture: a constant-tempo block with the anchor and the three `f64` fields
    /// at the offsets verified on real sessions; a `None` override pads the slot with zeros.
    fn tempo_block(base: f64, rate: f64, override_: Option<f64>) -> Vec<u8> {
        let mut out = TEMPO_ANCHOR.to_vec();
        out.resize(TEMPO_BASE, 0);
        out.extend_from_slice(&base.to_le_bytes());
        out.resize(TEMPO_RATE, 0);
        out.extend_from_slice(&rate.to_le_bytes());
        out.resize(TEMPO_OVERRIDE, 0);
        out.extend_from_slice(&override_.unwrap_or(0.0).to_le_bytes());
        out
    }

    fn tempo_session(base: f64, rate: f64, override_: Option<f64>, media_rate: u32) -> Option<f64> {
        let mut payload = sep(b"10.3.10 ");
        payload.extend(evaw("A.wav"));
        payload.extend(tempo_block(base, rate, override_));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("A.wav", Ok(Stub::ok("A.wav", 2, media_rate)))]);
        read_ptx(&raw, &OPTS, &mut stub).unwrap().tempo
    }

    #[test]
    fn the_tempo_override_wins_and_the_rate_must_match() {
        // Override present: it is the stored session tempo (verified against real sessions).
        assert_eq!(tempo_session(120.0, 48_000.0, Some(148.0), 48_000), Some(148.0));
        // No override (the duplicate-block and single-block shapes): the base is the tempo.
        assert_eq!(tempo_session(118.5, 44_100.0, None, 44_100), Some(118.5));
        // A block whose rate disagrees with the dominant session rate is not trusted.
        assert_eq!(tempo_session(120.0, 44_100.0, Some(148.0), 48_000), None);
    }

    #[test]
    fn implausible_tempo_values_fall_back_to_the_base_or_nothing() {
        // An out-of-range override is treated as absent; the base still stands.
        assert_eq!(tempo_session(120.0, 48_000.0, Some(5.0), 48_000), Some(120.0));
        // Neither override nor base plausible: no tempo is claimed.
        assert_eq!(tempo_session(0.0, 48_000.0, None, 48_000), None);
    }

    #[test]
    fn missing_and_invalid_media_are_reported_not_fatal() {
        let mut payload = evaw("A.wav");
        payload.extend(evaw("B.wav"));
        payload.extend(evaw("C.wav"));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[
            ("A.wav", Ok(Stub::ok("A.wav", 1, 44_100))),
            ("B.wav", Err(PtxMediaError::Missing("B.wav".into()))),
            ("C.wav", Err(PtxMediaError::Invalid("bad wav".into()))),
        ]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.media_total, 3);
        assert_eq!(report.media_kept, 1);
        assert_eq!(report.plan.sources[0].name, "A.wav");
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("not found"), "missing not reported: {joined}");
        assert!(joined.contains("bad wav"), "invalid not reported: {joined}");
    }

    #[test]
    fn skipped_counters_categorize_every_media_outcome() {
        let mut payload = evaw("A.wav");
        payload.extend(evaw("B.wav"));
        payload.extend(evaw("C.wav"));
        payload.extend(evaw("D.wav"));
        payload.extend(evaw("E.wav"));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[
            ("A.wav", Ok(Stub::ok("A.wav", 2, 48_000))),
            ("B.wav", Ok(Stub::ok("B.wav", 2, 48_000))),
            ("C.wav", Err(PtxMediaError::Missing("C.wav".into()))),
            ("D.wav", Ok(Stub::ok("D.wav", 2, 44_100))),
            ("E.wav", Ok(PtxMediaInfo { path: "/media/E.wav".into(), channels: 4, frames: 0, sample_rate: 48_000 })),
        ]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.media_total, 5);
        assert_eq!(report.media_kept, 2);
        assert_eq!(report.media_missing, 1);
        assert_eq!(report.media_invalid, 1);
        assert_eq!(report.media_rate_skipped, 1);
        assert_eq!(report.media_total, report.media_kept + report.media_missing + report.media_invalid + report.media_rate_skipped);
    }

    #[test]
    fn all_media_unresolvable_is_an_error() {
        let raw = encode_ptx(&body(true, &evaw("gone.wav")));
        let mut stub = Stub::new(&[]);
        let err = read_ptx(&raw, &OPTS, &mut stub).unwrap_err();
        assert!(err.0.contains("no media"), "unexpected error: {}", err.0);
    }

    #[test]
    fn duplicate_names_collapse_and_mixed_rates_keep_the_dominant() {
        let mut payload = evaw("dup.wav");
        payload.extend(evaw("DUP.WAV"));
        payload.extend(evaw("slow.wav"));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("dup.wav", Ok(Stub::ok("dup.wav", 1, 48_000))), ("slow.wav", Ok(Stub::ok("slow.wav", 1, 44_100)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.media_total, 2);
        assert_eq!(report.plan.sources.len(), 1);
        assert_eq!(report.plan.sample_rate, 48_000);
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("44100"), "mixed rate not reported: {joined}");
    }

    #[test]
    fn media_without_wav_suffix_is_ignored() {
        let mut payload = b"Info #1".to_vec();
        payload.extend(evaw("notes.txt"));
        payload.extend(evaw("real.wav"));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("real.wav", Ok(Stub::ok("real.wav", 2, 96_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.media_total, 1);
        assert_eq!(report.plan.sources[0].name, "real.wav");
    }

    #[test]
    fn version_scan_needs_boundaries() {
        let plain = body(true, &sep(b"10.3.10"));
        assert_eq!(find_version(&plain).as_deref(), Some("10.3.10"));
        let glued = body(true, &sep(b"x10.3.10y"));
        assert_eq!(find_version(&glued), None);
        let long = body(true, &sep(b"123.4.5"));
        assert_eq!(find_version(&long), None);
        let none = body(true, b"Info #1 Info #2");
        assert_eq!(find_version(&none), None);
    }

    /// Own-work fixture: `[u32 pre][u32 len][token]` string record.
    fn version_rec(pre: u32, token: &str) -> Vec<u8> {
        let mut v = pre.to_le_bytes().to_vec();
        v.extend_from_slice(&(token.len() as u32).to_le_bytes());
        v.extend_from_slice(token.as_bytes());
        v
    }

    #[test]
    fn version_consensus_takes_the_majority_length_prefixed_record() {
        let mut many_old = b"noise".to_vec();
        for _ in 0..3 {
            many_old.extend(version_rec(9, "7.1.2"));
        }
        many_old.extend(version_rec(2, "12.5.2"));
        assert_eq!(version_consensus(&many_old).as_deref(), Some("7.1.2"));
        assert_eq!(version_consensus(&version_rec(2, "12.5.2")).as_deref(), Some("12.5.2"));
        let tie = [version_rec(9, "7.1.2"), version_rec(2, "12.5.2")].concat();
        assert_eq!(version_consensus(&tie), None);
        assert_eq!(version_consensus(b"nothing version-shaped"), None);
    }

    #[test]
    fn version_consensus_rejects_tokens_that_continue_with_digits() {
        let mut ext = (5u32).to_le_bytes().to_vec();
        ext.extend_from_slice(b"7.1.21");
        assert_eq!(version_consensus(&ext), None);
    }

    #[test]
    fn unusable_media_leaves_no_session() {
        let raw = encode_ptx(&body(true, &evaw("weird.wav")));
        let mut stub = Stub::new(&[("weird.wav", Ok(PtxMediaInfo { path: "/media/weird.wav".into(), channels: 4, frames: 0, sample_rate: 48_000 }))]);
        let err = read_ptx(&raw, &OPTS, &mut stub).unwrap_err();
        assert!(err.0.contains("no media"), "unexpected error: {}", err.0);
    }

    /// Own-work fixture: one track-table row, exactly the on-disk layout.
    fn track_rec(guid: [u8; 8], kind: u8, seq: u16, name: &str) -> Vec<u8> {
        let packed = (u32::from(kind) << 24) | u32::from(seq);
        let mut out = vec![0x2a, 0x00, 0x00, 0x00];
        out.extend_from_slice(&guid);
        out.extend_from_slice(&packed.to_le_bytes());
        out.push(0x00);
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out
    }

    /// Little-endian `u24`.
    fn u24(v: u32) -> [u8; 3] {
        [(v & 0xff) as u8, ((v >> 8) & 0xff) as u8, ((v >> 16) & 0xff) as u8]
    }

    /// Own-work fixture: one clip record in the on-disk shape — the skeleton of the given
    /// generation pair, `[u32 len][name]`, the 5-byte flag and the three `u24` fields (length,
    /// X, Y). The optional trailer is a track-table row inside the record's extent.
    fn clip_rec_gen(skel: (u8, u8), name: &str, flag: [u8; 5], len: u32, x: u32, y: u32, trailer: Option<&[u8]>) -> Vec<u8> {
        let mut out = vec![0x5a, skel.0, 0x00, 0x60, 0x00, 0x00, 0x00, 0x29, 0x26, 0x5a, skel.1, 0x00, 0x40, 0x00, 0x00, 0x00, 0x28, 0x26];
        out.extend_from_slice(&(name.len() as u32).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&flag);
        out.extend_from_slice(&u24(len));
        out.extend_from_slice(&u24(x));
        out.extend_from_slice(&u24(y));
        if let Some(row) = trailer {
            out.extend_from_slice(row);
        }
        out
    }

    /// The fixture generation pair, the one most real sessions store.
    fn clip_rec(name: &str, flag: [u8; 5], len: u32, x: u32, y: u32, trailer: Option<&[u8]>) -> Vec<u8> {
        clip_rec_gen((0x02, 0x01), name, flag, len, x, y, trailer)
    }

    const G1: [u8; 8] = [0x11; 8];
    const G2: [u8; 8] = [0x22; 8];
    /// The verified flag shapes: a base region, a comp take, a media-pool entry, and a shape
    /// this reader does not understand.
    const FLAG_BASE: [u8; 5] = [0x00, 0x00, 0x30, 0x33, 0x00];
    const FLAG_TAKE: [u8; 5] = [0x00, 0x30, 0x30, 0x33, 0x08];
    const FLAG_POOL: [u8; 5] = [0x00, 0x00, 0x30, 0x00, 0x00];
    const FLAG_WEIRD: [u8; 5] = [0x00, 0x20, 0x30, 0x33, 0x08];
    /// The newer `44` era: same take formulas, and a pool entry without the 0xfffe sentinel.
    const FLAG_TAKE44: [u8; 5] = [0x01, 0x30, 0x30, 0x44, 0x08];
    const FLAG_TAKE44_B: [u8; 5] = [0x00, 0x30, 0x30, 0x44, 0x08];
    const FLAG_POOL44: [u8; 5] = [0x00, 0x00, 0x30, 0x44, 0x00];
    /// A `44`-era shape whose fields fail the verified formulas in real sessions.
    const FLAG_WEIRD44: [u8; 5] = [0x01, 0x30, 0x20, 0x44, 0x08];

    #[test]
    fn track_rows_become_plan_tracks_and_other_kinds_are_excluded() {
        let mut payload = evaw("A.wav");
        payload.extend(track_rec(G1, 0, 1, "Alpha"));
        payload.extend(track_rec(G2, 2, 2, "Beta"));
        payload.extend(track_rec(G1, 0, 9, "Alpha again")); // duplicate GUID collapses
        payload.extend(track_rec([0x33; 8], 5, 3, "Master"));
        payload.extend(track_rec([0x44; 8], 7, 4, "Odd kind"));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("A.wav", Ok(Stub::ok("A.wav", 2, 48_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.track_total, 4); // the duplicate row is not a second track
        let names: Vec<&str> = report.plan.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["Alpha"], "empty aux/master/unknown rows must not reach the plan: {names:?}");
        assert_eq!(report.plan.tracks[0].channels, 2, "empty audio track layout is the documented stereo assumption");
        assert!(report.plan.tracks[0].clips.is_empty());
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("carries 1 track"), "scope warning missing: {joined}");
        assert!(joined.contains("1 empty auxiliary"), "aux exclusion missing: {joined}");
        assert!(joined.contains("master or unknown-kind"), "kind exclusion missing: {joined}");
        assert!(joined.contains("assumed stereo"), "empty-track assumption missing: {joined}");
        crate::build_session(report.plan).unwrap();
    }

    #[test]
    fn clip_positions_come_from_the_verified_record_fields() {
        let mut payload = evaw("A.wav");
        payload.extend(evaw("B.wav"));
        payload.extend(evaw("C.wav"));
        payload.extend(track_rec(G1, 0, 1, "A"));
        payload.extend(track_rec(G2, 0, 2, "B"));
        payload.extend(track_rec([0x33; 8], 0, 3, "C"));
        // A comp take: X = 50_000 source-file offset, Y = 200_000 timeline end, len = 100_000.
        payload.extend(clip_rec("A-01", FLAG_TAKE, 100_000, 50_000, 200_000, None));
        // A base region: X = Y = timeline start 300_000, len = 60_000, source window at 0.
        payload.extend(clip_rec("B", FLAG_BASE, 60_000, 300_000, 300_000, None));
        // A second take of the "B" family: the base already filled the family's timeline slot.
        payload.extend(clip_rec("B-02", FLAG_TAKE, 10_000, 5_000, 20_000, None));
        // A media-inventory entry (X = 0xfffe sentinel), not a timeline clip.
        payload.extend(clip_rec("A", FLAG_POOL, 480_000, 0xff_fe, 0, None));
        // A base longer than its media: not verifiable, skipped.
        payload.extend(clip_rec("C-99", FLAG_BASE, 999_999, 0, 0, None));
        // A flag shape this reader does not understand.
        payload.extend(clip_rec("Weird", FLAG_WEIRD, 1_000, 0, 0, None));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[
            ("A.wav", Ok(Stub::ok("A.wav", 2, 48_000))),
            ("B.wav", Ok(Stub::ok("B.wav", 2, 48_000))),
            ("C.wav", Ok(Stub::ok("C.wav", 2, 48_000))),
        ]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.clip_total, 6);
        assert_eq!(report.clip_imported, 2);
        assert_eq!(report.clips_skipped.comp_alternative, 1);
        assert_eq!(report.clips_skipped.source_pool, 1);
        assert_eq!(report.clips_skipped.unverified, 1);
        assert_eq!(report.clips_skipped.unrecognized, 1);
        let spans = |t: &ImportTrack| -> Vec<(i64, i64, i64)> {
            t.clips
                .iter()
                .map(|c| {
                    let Rational(s, hz) = c.start;
                    let Rational(e, _) = c.end;
                    let Rational(o, _) = c.offset;
                    assert_eq!(hz, 48_000);
                    (s, e - s, o)
                })
                .collect()
        };
        let track_a = report.plan.tracks.iter().find(|t| t.name == "A").unwrap();
        let track_b = report.plan.tracks.iter().find(|t| t.name == "B").unwrap();
        assert_eq!(spans(track_a), [(100_000, 100_000, 50_000)], "take placement wrong");
        assert_eq!(spans(track_b), [(300_000, 60_000, 0)], "base placement wrong");
        assert!(track_a.clips[0].source == report.plan.sources[0].key, "clip must reference the A source");
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("1 comp alternatives of an already-placed region"), "comp bucket missing: {joined}");
        assert!(joined.contains("1 media-inventory entries (not timeline clips)"), "pool bucket missing: {joined}");
        assert!(joined.contains("1 whose length or window could not be verified"), "unverified bucket missing: {joined}");
        assert!(joined.contains("1 with a flag or position shape this reader does not understand"), "unrecognized bucket missing: {joined}");
        crate::build_session(report.plan).unwrap();
    }

    #[test]
    fn the_newer_44_era_takes_and_pool_entries_are_recognized() {
        let mut payload = evaw("A.wav");
        payload.extend(evaw("B.wav"));
        payload.extend(track_rec(G1, 0, 1, "A"));
        payload.extend(track_rec(G2, 0, 2, "B"));
        // A 44-era take: start = Y - len = 150_000, end = Y = 250_000, source offset X = 70_000.
        payload.extend(clip_rec("A-01", FLAG_TAKE44, 100_000, 70_000, 250_000, None));
        // A second 44-era shape of the same formula (flag[0] varies within a family).
        payload.extend(clip_rec("B-01", FLAG_TAKE44_B, 40_000, 5_000, 60_000, None));
        // A 44-era pool entry (no 0xfffe sentinel in this era).
        payload.extend(clip_rec("A", FLAG_POOL44, 480_000, 0, 0, None));
        // A 44-era shape whose fields fail the verified formulas: must stay unrecognized.
        payload.extend(clip_rec("A", FLAG_WEIRD44, 100_000, 10_000, 200_000, None));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("A.wav", Ok(Stub::ok("A.wav", 2, 480_000))), ("B.wav", Ok(Stub::ok("B.wav", 2, 480_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.clip_imported, 2, "warnings: {:?}", report.plan.warnings);
        assert_eq!(report.clips_skipped.source_pool, 1);
        assert_eq!(report.clips_skipped.unrecognized, 1);
        let track_a = report.plan.tracks.iter().find(|t| t.name == "A").unwrap();
        let Rational(s, _) = track_a.clips[0].start;
        let Rational(e, _) = track_a.clips[0].end;
        let Rational(o, _) = track_a.clips[0].offset;
        assert_eq!((s, e - s, o), (150_000, 100_000, 70_000), "44-era take placement wrong");
        let track_b = report.plan.tracks.iter().find(|t| t.name == "B").unwrap();
        let Rational(s, _) = track_b.clips[0].start;
        let Rational(e, _) = track_b.clips[0].end;
        assert_eq!((s, e - s), (20_000, 40_000), "second 44-era take placement wrong");
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("1 media-inventory entries (not timeline clips)"), "pool bucket missing: {joined}");
        assert!(joined.contains("1 with a flag or position shape this reader does not understand"), "unrecognized bucket missing: {joined}");
        crate::build_session(report.plan).unwrap();
    }

    #[test]
    fn the_newer_generation_skeletons_and_channel_suffix_names_resolve() {
        // Both newer generation pairs are accepted; everything after the name is shared. The
        // comp name keeps the channel extension, which must resolve back to the `A.L` source.
        for skel in [(0x05u8, 0x02u8), (0x0b, 0x05)] {
            let mut payload = evaw("A.L.wav");
            payload.extend(track_rec(G1, 0, 1, "A.L"));
            payload.extend(clip_rec_gen(skel, "A-01.L", FLAG_TAKE, 100_000, 20_000, 150_000, None));
            let raw = encode_ptx(&body(true, &payload));
            let mut stub = Stub::new(&[("A.L.wav", Ok(Stub::ok("A.L.wav", 1, 480_000)))]);
            let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
            assert_eq!(report.clip_imported, 1, "skel {skel:?}: {:?}", report.plan.warnings);
            let track = &report.plan.tracks[0];
            assert_eq!(track.channels, 1);
            let Rational(s, _) = track.clips[0].start;
            let Rational(e, _) = track.clips[0].end;
            let Rational(o, _) = track.clips[0].offset;
            assert_eq!((s, e - s, o), (50_000, 100_000, 20_000), "placement wrong, skel {skel:?}");
            crate::build_session(report.plan).unwrap();
        }
    }

    #[test]
    fn clips_are_attributed_by_trailer_guid_then_name_then_base_region() {
        let mut payload = evaw("Echo.wav");
        payload.extend(track_rec(G1, 0, 1, "A"));
        // "Echo": its name matches no track; only its trailer GUID attributes it.
        payload.extend(clip_rec("Echo", FLAG_BASE, 500, 1_000, 1_000, Some(&track_rec(G1, 0, 1, "A"))));
        // "Echo-3": no name match and no trailer, so it inherits the track of the "Echo" base
        // record. That family's slot is already filled, so it is counted, never stacked.
        payload.extend(clip_rec("Echo-3", FLAG_TAKE, 400, 10, 600, None));
        // A media-inventory entry, not a timeline clip.
        payload.extend(clip_rec("Pool1", FLAG_POOL, 480_000, 0xff_fe, 0, None));
        // "Nowhere": matches no track by any key.
        payload.extend(clip_rec("Nowhere", FLAG_BASE, 500, 1_000, 1_000, None));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("Echo.wav", Ok(Stub::ok("Echo.wav", 2, 48_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.clip_total, 4);
        assert_eq!(report.clip_imported, 1);
        assert_eq!(report.clips_skipped.unassigned, 1);
        assert_eq!(report.clips_skipped.comp_alternative, 1);
        assert_eq!(report.clips_skipped.source_pool, 1);
        let track = &report.plan.tracks[0];
        assert_eq!(track.clips.len(), 1);
        assert_eq!(track.clips[0].name, "Echo");
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("1 whose name and trailer match no track uniquely"), "unattributed skip missing: {joined}");
        crate::build_session(report.plan).unwrap();
    }

    #[test]
    fn a_trailer_guid_overrides_a_different_name_match() {
        let mut payload = evaw("A.wav");
        payload.extend(track_rec(G1, 0, 1, "A"));
        payload.extend(track_rec(G2, 0, 2, "B"));
        // The name says "A", the trailer says GUID G2 (track "B"): the trailer wins.
        payload.extend(clip_rec("A", FLAG_BASE, 500, 1_000, 1_000, Some(&track_rec(G2, 0, 2, "B"))));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("A.wav", Ok(Stub::ok("A.wav", 2, 48_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.clip_imported, 1, "warnings: {:?}", report.plan.warnings);
        let on_b = report.plan.tracks.iter().find(|t| t.name == "B").unwrap();
        assert_eq!(on_b.clips.len(), 1, "the GUID join must beat the name match: {:?}", report.plan.warnings);
        let on_a = report.plan.tracks.iter().find(|t| t.name == "A").unwrap();
        assert!(on_a.clips.is_empty(), "the clip must not follow its name: {:?}", report.plan.warnings);
        crate::build_session(report.plan).unwrap();
    }

    #[test]
    fn clips_of_a_different_channel_layout_are_skipped_not_merged() {
        // One track "A" takes both clips by name: the `-01.L` clip resolves to the mono `A.L`
        // source, the plain clip to the stereo `A` source. The mismatching layout is skipped,
        // never merged.
        let mut payload = evaw("A.L.wav");
        payload.extend(evaw("A.wav"));
        payload.extend(track_rec(G1, 0, 1, "A"));
        payload.extend(clip_rec("A-01.L", FLAG_BASE, 1_000, 100_000, 100_000, None));
        payload.extend(clip_rec("A-02", FLAG_BASE, 2_000, 200_000, 200_000, None));
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[
            ("A.L.wav", Ok(PtxMediaInfo { path: "/media/A.L.wav".into(), channels: 1, frames: 480_000, sample_rate: 48_000 })),
            ("A.wav", Ok(PtxMediaInfo { path: "/media/A.wav".into(), channels: 2, frames: 480_000, sample_rate: 48_000 })),
        ]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        let track = &report.plan.tracks[0];
        assert_eq!(track.channels, 1, "the first verified clip fixes the track layout");
        assert_eq!(track.clips.len(), 1);
        assert_eq!(track.clips[0].name, "A-01.L");
        assert_eq!(report.clips_skipped.channel_mismatch, 1);
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("1 with a channel layout unlike the track"), "mismatch skip missing: {joined}");
        crate::build_session(report.plan).unwrap();
    }

    #[test]
    fn plugin_state_is_detected_and_reported_not_imported() {
        let mut payload = evaw("A.wav");
        payload.extend(
            br#"<PresetChunkXMLTree version="2"><PluginName>Compressor Nine Thousand</PluginName><Preset Name="Loud"/></PresetChunkXMLTree>"#,
        );
        payload.extend(b"MdChun");
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[("A.wav", Ok(Stub::ok("A.wav", 2, 48_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub).unwrap();
        assert_eq!(report.plugin_presets, 1);
        assert_eq!(report.plugin_names, vec!["Compressor Nine Thousand".to_string()]);
        assert_eq!(report.plugin_state_chunks, 1);
        let joined = report.plan.warnings.join("\n");
        assert!(joined.contains("Plugin state detected"), "plugin warning missing: {joined}");
        assert!(joined.contains("Compressor Nine Thousand"), "plugin name missing: {joined}");
        assert!(joined.contains("were not imported"), "honesty missing: {joined}");
    }

    #[test]
    fn many_missing_files_do_not_blow_up_the_warnings() {
        let mut payload = Vec::new();
        for i in 0..60 {
            payload.extend(evaw(&format!("m{i:02}.wav")));
        }
        let raw = encode_ptx(&body(true, &payload));
        let mut stub = Stub::new(&[]);
        let err = read_ptx(&raw, &OPTS, &mut stub).unwrap_err();
        assert!(err.0.contains("no media"), "unexpected error: {}", err.0);

        // One good file keeps the session, and the missing-file warnings stay capped.
        let mut stub2 = Stub::new(&[("m00.wav", Ok(Stub::ok("m00.wav", 1, 48_000)))]);
        let report = read_ptx(&raw, &OPTS, &mut stub2).unwrap();
        assert_eq!(report.plan.sources.len(), 1);
        let missing_lines = report.plan.warnings.iter().filter(|w| w.contains("not found")).count();
        assert!(missing_lines <= WARN_CAP, "missing warnings uncapped: {missing_lines}");
        assert!(report.plan.warnings.iter().any(|w| w.contains("more missing")), "overflow summary missing");
    }
}
