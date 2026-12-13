//! Placement-block mapping for the session generations whose structure the vendored
//! `ptx-format` reader decodes (MIT; see `crates/ptx-format/LICENSE.txt` and `ATTRIBUTION.md`).
//!
//! Where the skeleton scan in [`crate::ptx`] has to infer track assignment and positions from
//! record shapes, this module reads the session's own placement blocks: every audio track's
//! playlist names its regions, and every placement carries a sample position, a muted flag and a
//! link to a region whose media offset and length are stored in the file. The plan is built from
//! those facts instead of name matching. Every audio track of the session survives the import:
//! a track whose playlist holds no importable clip stays on the plan as an empty track. The
//! position formulas are the ones the vendored reader's
//! upstream project verified against real sessions: a clip starts at `clip_start_samples` when the
//! placement carries one, else at its sample position (values of 10^12 and above carry a bias that
//! is subtracted) minus the region's sync offset.
//!
//! What is counted and reported but never imported: muted clips (the source DAW does not play
//! them), fade shapes, group references, placements whose position exists only in ticks (a
//! tick-to-sample conversion needs a tempo map the plan does not carry yet), clips of a
//! track's alternate playlists (only the active playlist is placed), and the whole of any
//! playlist no track row references (an orphan playlist has no track to host it).
//!
//! # Untrusted input
//! The reader bounds everything itself; every counter here only tallies entries the reader
//! returned, and every placement is cross-checked against the resolved media (`offset + length`
//! must fit the source frames) before it reaches the plan.
use std::collections::{HashMap, HashSet};

use ptx_format::decode::PtxDocument;
use ptx_format::decode::clips::{AudioPlacement, Region};
use ptx_format::decode::tracks::{Track, TrackPlaylists};

use crate::ptx::{SkipCounts, name_candidates, row_stem};
use crate::{ImportClip, ImportTrack, Media, Rational};
use soundcraft_time::MAX_POSITION;

/// Sample positions at or above this value carry the bias the placement blocks store.
const SAMPLE_BIAS: i64 = 1_000_000_000_000;

/// The structure the placement blocks yielded, in the shape `read_ptx` needs.
pub(crate) struct KitStructure {
    pub tracks_total: usize,
    pub import_tracks: Vec<ImportTrack>,
    pub warnings: Vec<String>,
    pub clip_total: usize,
    pub clip_imported: usize,
    pub counts: SkipCounts,
}

/// Decode the raw session bytes with the vendored reader and map the result. `None` when the
/// reader cannot decode the file at all (an older generation, or hostile bytes); the caller then
/// falls back to the skeleton scan.
pub(crate) fn map_structure(data: &[u8], sources: &[Media], hz: u32) -> Option<KitStructure> {
    let doc = ptx_format::decode::decode_bytes("session.ptx", data).ok()?;
    Some(map_document(&doc, sources, hz))
}

fn map_document(doc: &PtxDocument, sources: &[Media], hz: u32) -> KitStructure {
    let mut by_stem: HashMap<String, usize> = HashMap::new();
    for (i, s) in sources.iter().enumerate() {
        by_stem.entry(row_stem(&s.name)).or_insert(i);
    }
    let playlists = playlist_lookup(doc);
    let (active_of, active_names) = active_playlists(doc, &playlists);

    let mut counts = SkipCounts::default();
    let mut import_tracks: Vec<ImportTrack> = Vec::new();
    let mut taken_names: HashSet<String> = HashSet::new();
    let mut clip_imported = 0usize;
    let mut orphan_names: Vec<String> = Vec::new();

    for track in doc.tracks.iter().filter(|t| t.kind == 0) {
        // Every audio track row survives, even one whose playlist is missing or empty: the
        // imported layout mirrors the session's own track list. An empty track takes its channel
        // layout from the track row.
        let (placed_channels, placed) = match active_of.get(&track.name) {
            Some(entries) => place_playlist(entries, doc, sources, hz, &by_stem, &mut counts),
            None => (None, Vec::new()),
        };
        clip_imported += placed.len();
        let channels = placed_channels.unwrap_or(if track.stereo { 2 } else { 1 });
        import_tracks.push(ImportTrack { name: unique_name(&track.name, &mut taken_names), channels, clips: placed });
    }

    // Every playlist entry is classified exactly once: the active playlists placed above, the
    // alternate playlists of a track, and the playlists no track row references.
    let mut clip_total = 0usize;
    for (name, entries) in &playlists {
        clip_total += entries.len();
        if active_names.contains(name) {
            continue;
        }
        if doc.tracks.iter().any(|t| playlist_is_alternate(doc, t, name)) {
            counts.alternate_playlist += entries.len();
        } else {
            counts.orphan_playlist += entries.len();
            if orphan_names.len() < 8 {
                orphan_names.push(name.clone());
            }
        }
    }

    let mut warnings = vec![format!(
        "The plan carries {} track(s) and {} placed clip(s), read from the session's own placement blocks: a clip starts at its sample position minus its region sync offset and reads its media from its region offset. Muted clips, fades, group references, tick-only positions, stereo-pair twins, alternate playlists and orphan playlists are counted and reported, not imported. Markers, the tempo change map, automation, routing and MIDI records were not imported.",
        import_tracks.len(),
        clip_imported
    )];
    if counts.muted > 0 {
        warnings.push(format!("{} muted clip(s) were not imported: the source DAW does not play them.", counts.muted));
    }
    if counts.tick_position > 0 {
        warnings.push(format!(
            "{} placement(s) carry only a tick position; converting ticks to samples needs a tempo map the session plan does not carry yet, so they are reported, not placed.",
            counts.tick_position
        ));
    }
    if counts.orphan_playlist > 0 {
        let listed = if orphan_names.len() == 8 { format!("{}, ...", orphan_names.join(", ")) } else { orphan_names.join(", ") };
        warnings.push(format!(
            "{} placement(s) sit in playlist(s) no track row references ({listed}) and have no track to land on.",
            counts.orphan_playlist
        ));
    }
    if counts.alternate_playlist > 0 {
        warnings
            .push(format!("{} placement(s) sit on alternate playlists of a track; only the active playlist is placed.", counts.alternate_playlist));
    }

    KitStructure { tracks_total: doc.tracks.len(), import_tracks, warnings, clip_total, clip_imported, counts }
}

/// The playlist entries per playlist name, in the trust order the vendored reader's upstream
/// project established: per-channel blocks first (channel 0 plus the fades of the other
/// channels), then typed playlists, then the raw placement map.
fn playlist_lookup(doc: &PtxDocument) -> HashMap<String, Vec<AudioPlacement>> {
    let mut out: HashMap<String, Vec<AudioPlacement>> = HashMap::new();
    for (name, channels) in &doc.audio_channels {
        let mut parsed = channels.iter().filter_map(|v| serde_json::from_value::<Vec<AudioPlacement>>(v.clone()).ok());
        let Some(mut primary) = parsed.next() else { continue };
        for extra in parsed {
            for entry in extra {
                let dup = entry.kind.as_str() == Some("fade")
                    && primary.iter().any(|p| p.kind.as_str() == Some("fade") && p.samples == entry.samples && p.ticks == entry.ticks);
                if !dup {
                    primary.push(entry);
                }
            }
        }
        if !primary.is_empty() {
            out.insert(name.clone(), primary);
        }
    }
    for (name, entries) in &doc.audio_playlists {
        out.entry(name.clone()).or_insert_with(|| entries.clone());
    }
    for (name, raw) in &doc.audio_placements {
        let parsed: Vec<AudioPlacement> = raw.iter().filter_map(|v| serde_json::from_value::<AudioPlacement>(v.clone()).ok()).collect();
        if !parsed.is_empty() {
            out.entry(name.clone()).or_insert(parsed);
        }
    }
    out
}

/// For every audio track, the playlist entries its active playlist holds, and the set of playlist
/// names those lookups consumed. The active name comes from the track's playlist row; when that
/// row is missing or anomalous the track's own name is the last candidate (a session may name its
/// playlist like its track).
fn active_playlists(doc: &PtxDocument, playlists: &HashMap<String, Vec<AudioPlacement>>) -> (HashMap<String, Vec<AudioPlacement>>, HashSet<String>) {
    let mut out: HashMap<String, Vec<AudioPlacement>> = HashMap::new();
    let mut used: HashSet<String> = HashSet::new();
    for track in doc.tracks.iter().filter(|t| t.kind == 0) {
        let names: Vec<String> = match doc.track_playlists.get(&track.name) {
            Some(TrackPlaylists::Audio { active, .. }) if !active.is_empty() => vec![active.clone()],
            _ => Vec::new(),
        };
        let candidates = names.into_iter().chain(std::iter::once(track.name.clone()));
        if let Some((name, entries)) = candidates.filter_map(|n| playlists.get_key_value(n.as_str())).next() {
            out.insert(track.name.clone(), entries.clone());
            used.insert(name.clone());
        }
    }
    (out, used)
}

fn playlist_is_alternate(doc: &PtxDocument, track: &Track, name: &str) -> bool {
    match doc.track_playlists.get(&track.name) {
        Some(TrackPlaylists::Audio { alternates, .. }) => alternates.iter().any(|a| a.name == name),
        _ => false,
    }
}

/// Place one playlist's entries on one track, returning the track's channel layout (when at
/// least one clip placed) and the clips. Every entry is tallied into exactly one bucket; a
/// placement whose region window does not fit the media is reported, never guessed.
fn place_playlist(
    entries: &[AudioPlacement],
    doc: &PtxDocument,
    sources: &[Media],
    hz: u32,
    by_stem: &HashMap<String, usize>,
    counts: &mut SkipCounts,
) -> (Option<u16>, Vec<ImportClip>) {
    let audio_regions: Vec<&Region> = doc.regions.iter().filter(|r| r.list.is_none()).collect();
    let mut placed: Vec<ImportClip> = Vec::new();
    let mut placed_windows: HashSet<(i64, String)> = HashSet::new();
    let mut track_channels: Option<u16> = None;
    for entry in entries {
        match entry.kind.as_str() {
            Some("fade") => {
                counts.fade += 1;
                continue;
            }
            Some("group") => {
                counts.group += 1;
                continue;
            }
            Some("clip") => {}
            _ => {
                counts.unrecognized += 1;
                continue;
            }
        }
        if entry.muted {
            counts.muted += 1;
            continue;
        }
        let Some(region) = audio_regions.get(usize::from(entry.index)) else {
            counts.no_media += 1;
            continue;
        };
        let start = match placement_start(entry, Some(region)) {
            Ok(start) => start,
            Err(()) => {
                counts.tick_position += 1;
                continue;
            }
        };
        let Some(si) = region_source(region, &doc.audio_file_stems, by_stem) else {
            counts.no_media += 1;
            continue;
        };
        // The window check above keeps `region.start` inside the source frames, so the frame
        // count cast below cannot overflow.
        if region.length == 0 || region.start.saturating_add(region.length) > sources[si].frames || start < 0 {
            counts.unverified += 1;
            continue;
        }
        // A stereo pair stored as .L and .R halves reads the same window twice, over one stereo
        // file or over two mono files; the pair is one clip here, and the twin is counted, not
        // stacked. The key is the position plus the region stem without its channel letter.
        let mut pair_stem = row_stem(&region.name);
        for letter in [".l", ".r"] {
            if let Some(head) = pair_stem.strip_suffix(letter) {
                pair_stem = head.to_string();
                break;
            }
        }
        if !placed_windows.insert((start, pair_stem)) {
            counts.pair_duplicate += 1;
            continue;
        }
        let end = start + region.length as i64;
        if end > MAX_POSITION {
            counts.overflow += 1;
            continue;
        }
        match track_channels {
            None => track_channels = Some(sources[si].channels),
            Some(ch) if ch != sources[si].channels => {
                counts.channel_mismatch += 1;
                continue;
            }
            Some(_) => {}
        }
        let name = if region.name.is_empty() { entry.clip_name.clone().unwrap_or_default() } else { region.name.clone() };
        placed.push(ImportClip {
            name: if name.is_empty() { format!("clip-{}", placed.len() + 1) } else { name },
            source: sources[si].key.clone(),
            start: Rational(start, i64::from(hz)),
            end: Rational(end, i64::from(hz)),
            offset: Rational(region.start as i64, i64::from(hz)),
        });
    }
    (track_channels, placed)
}

/// Where a clip placement starts, in samples: `clip_start_samples` verbatim when present (the
/// upstream reader verified that field carries an absolute start), else the sample position with
/// the bias subtracted, minus the region sync offset. `Err(())` means only a tick position exists.
fn placement_start(entry: &AudioPlacement, region: Option<&Region>) -> Result<i64, ()> {
    if let Some(start) = entry.clip_start_samples {
        return Ok(start);
    }
    let Some(samples) = entry.samples else { return Err(()) };
    let sync = region.and_then(|r| r.sync_offset).and_then(|s| i64::try_from(s).ok()).unwrap_or(0);
    let plain = if samples >= SAMPLE_BIAS { samples - SAMPLE_BIAS } else { samples };
    Ok(plain - sync)
}

/// The source a region reads: the stem the session lists the region under (by index), else the
/// region name resolved through the same candidate stems the skeleton scan uses.
fn region_source(region: &Region, stems: &[String], by_stem: &HashMap<String, usize>) -> Option<usize> {
    if let Some(stem) = region.file_index.and_then(|fi| stems.get(fi))
        && let Some(&si) = by_stem.get(&row_stem(stem))
    {
        return Some(si);
    }
    let name = row_stem(&region.name);
    name_candidates(&name).into_iter().find_map(|c| by_stem.get(&c).copied())
}

fn unique_name(name: &str, taken: &mut HashSet<String>) -> String {
    if taken.insert(name.to_string()) {
        return name.to_string();
    }
    let mut n = 2;
    loop {
        let candidate = format!("{name}-{n}");
        if taken.insert(candidate.clone()) {
            return candidate;
        }
        n += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ptx_format::decode::timeline::{SessionFormat, SessionSettings, TimelineInfo};
    use std::collections::BTreeMap;

    fn audio_track(name: &str, kind: u16, stereo: bool) -> Track {
        Track {
            name: name.to_string(),
            list_name: String::new(),
            kind,
            track_type: String::new(),
            stereo,
            id: String::new(),
            number: 0,
            format: None,
            folder: None,
            output: None,
            stem_index: None,
            active: None,
            record_enable: None,
            automation_mode: None,
            user_delay: None,
            comment: None,
            height_code: None,
            solo: None,
            hidden: None,
            elastic_mode: None,
            elastic_params: None,
            timebase: None,
            mpe: None,
            inserts: None,
            input_path: None,
            input: None,
            input_type: None,
            colour: None,
        }
    }

    /// A document with one audio region ("kick", 4800 frames) listed under stem "kick.wav".
    fn doc_with(
        tracks: Vec<Track>,
        track_playlists: BTreeMap<String, TrackPlaylists>,
        audio_playlists: Vec<(String, Vec<AudioPlacement>)>,
    ) -> PtxDocument {
        PtxDocument {
            file: "session.ptx".to_string(),
            tracks,
            markers: Vec::new(),
            tempo: Vec::new(),
            tempo_copies: 0,
            tempo_second: Vec::new(),
            tempo_used: Vec::new(),
            meter: Vec::new(),
            meter_second: Vec::new(),
            meter_used: Vec::new(),
            regions: vec![Region {
                name: "kick".to_string(),
                flag: 0,
                extra: 0,
                w: [0; 4],
                sync_offset: None,
                start: 0,
                length: 4800,
                time_stamp: 0,
                clip_gain_index: None,
                clip_gain: None,
                list: None,
                file_index: Some(0),
            }],
            placements: Vec::new(),
            strips: Vec::new(),
            umids: BTreeMap::new(),
            audio_file_stems: vec!["kick.wav".to_string()],
            audio_file_exts: BTreeMap::new(),
            version: None,
            format: SessionFormat::default(),
            timeline: TimelineInfo::default(),
            session_settings: SessionSettings::default(),
            plugins: None,
            settings_files: None,
            write_enables: None,
            playlists: Vec::new(),
            clip_gains: Vec::new(),
            clip_gain_lanes: Vec::new(),
            audio_placements: BTreeMap::new(),
            fades: Vec::new(),
            audio_playlists,
            audio_channels: BTreeMap::new(),
            clip_groups: BTreeMap::new(),
            clip_group_playlists: Vec::new(),
            clip_group_regions: Vec::new(),
            midi_lists: Vec::new(),
            groups: Vec::new(),
            group_details: Vec::new(),
            track_playlists,
            key_signatures: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn kick_source() -> Media {
        Media {
            key: "ptx-0".to_string(),
            name: "kick.wav".to_string(),
            path: "kick.wav".to_string(),
            channels: 1,
            frames: 48_000,
            sample_rate: 48_000,
        }
    }

    #[test]
    fn each_clip_lands_on_its_own_track_and_empty_audio_tracks_survive() {
        // The Kick track's active playlist places one clip; the stereo Bus track has no playlist
        // row at all and must still reach the plan; the aux row (kind 2) has no audio playlist.
        let tracks = vec![audio_track("Kick", 0, false), audio_track("Bus", 0, true), audio_track("Verb", 2, true)];
        let mut track_playlists = BTreeMap::new();
        track_playlists
            .insert("Kick".to_string(), TrackPlaylists::Audio { active: "Kick".to_string(), channel_playlists: vec![0], alternates: Vec::new() });
        let doc = doc_with(tracks, track_playlists, vec![("Kick".to_string(), vec![entry(Some(96_000), None)])]);
        let kit = map_document(&doc, &[kick_source()], 48_000);

        assert_eq!(kit.import_tracks.len(), 2, "only audio rows reach the plan: {:?}", kit.import_tracks);
        let kick = kit.import_tracks.iter().find(|t| t.name == "Kick").expect("Kick track");
        assert_eq!(kick.clips.len(), 1, "the clip lands on the track its playlist names");
        assert_eq!(kick.channels, 1);
        let Rational(start, hz) = kick.clips[0].start;
        assert_eq!(start / hz, 2, "the clip keeps its stored position");
        let bus = kit.import_tracks.iter().find(|t| t.name == "Bus").expect("Bus track");
        assert!(bus.clips.is_empty());
        assert_eq!(bus.channels, 2, "an empty stereo track keeps its channel layout");
    }

    fn region(name: &str, sync_offset: Option<u64>, file_index: Option<usize>) -> Region {
        Region {
            name: name.to_string(),
            flag: 0,
            extra: 0,
            w: [0; 4],
            sync_offset,
            start: 0,
            length: 0,
            time_stamp: 0,
            clip_gain_index: None,
            clip_gain: None,
            list: None,
            file_index,
        }
    }

    fn entry(samples: Option<i64>, clip_start: Option<i64>) -> AudioPlacement {
        AudioPlacement {
            kind: serde_json::json!("clip"),
            sub: 0,
            index: 0,
            muted: false,
            link: 0,
            loop_info: None,
            ticks: None,
            samples,
            clip_name: None,
            clip_length: None,
            sync_offset: None,
            clip_start_samples: clip_start,
            group_id: None,
            member_playlist_index: None,
        }
    }

    #[test]
    fn a_biased_sample_position_loses_the_bias_and_the_sync_offset() {
        // 10^12 + 44100 encodes position 44100 behind the bias; the region's sync offset shifts
        // the audible start.
        let e = entry(Some(SAMPLE_BIAS + 44100), None);
        let reg = region("x", Some(2205), None);
        assert_eq!(placement_start(&e, Some(&reg)), Ok(44100 - 2205));
    }

    #[test]
    fn an_absolute_clip_start_wins_and_a_tick_only_placement_is_a_gap() {
        assert_eq!(placement_start(&entry(Some(999), Some(123)), None), Ok(123));
        let mut tick_only = entry(None, None);
        tick_only.ticks = Some(5);
        assert_eq!(placement_start(&tick_only, None), Err(()));
    }

    #[test]
    fn a_region_resolves_through_its_stem_list_and_falls_back_to_name_candidates() {
        let mut by_stem = HashMap::new();
        by_stem.insert("kick".to_string(), 3usize);
        // No stem list: the region name "Kick.L" resolves through the ".L"-stripping candidates.
        assert_eq!(region_source(&region("Kick.L", None, None), &[], &by_stem), Some(3));
        // A stem list wins over the name: index 0 is "kick.wav".
        let reg = region("other", None, Some(0));
        assert_eq!(region_source(&reg, &["kick.wav".to_string()], &by_stem), Some(3));
    }
}
