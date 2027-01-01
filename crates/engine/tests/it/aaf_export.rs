//! `file.export_aaf` and `file.export_omf`, read back with craft-aaf's readers. This shows the file
//! says what the session says; it does not show that another workstation opens it.

use craft_aaf::model::{CClip, CItem, Document, Gain, ticks_to_units};
use craft_aaf::time::Tick;
use serde_json::{Value, json};
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Clip, ClipId, FadeShape, FileFormat, Source, SourceAudio, SourceId, TrackKind};
use std::path::PathBuf;
use std::sync::Arc;

const RATE: i64 = 48_000;
const FRAMES: usize = 20_000;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("soundcraft-aaf-export-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A ramp, so a sample says where in the file it came from.
fn ramp(channel: usize) -> Vec<f32> {
    (0..FRAMES).map(|i| (i as f32 + channel as f32 * 7.0) / (FRAMES as f32 * 2.0)).collect()
}

/// An engine with one track of `format` playing `clips` (start, length, source offset) of a ramp.
fn engine(format: ChannelFormat, clips: &[(i64, i64, i64)]) -> Engine {
    let mut e = Engine::default();
    let s = e.session_mut();
    let source = SourceId(s.alloc());
    let channels: Vec<Vec<f32>> = (0..format.channels()).map(ramp).collect();
    s.sources.push(Source {
        id: source,
        name: "ramp".into(),
        path: "ramp.wav".into(),
        channels: channels.len() as u16,
        frames: FRAMES as u64,
        sample_rate: RATE as u32,
        format: FileFormat::Wav,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: true,
    });
    s.pool.insert(source, Arc::new(SourceAudio::new(craft_audio::AudioBuffer { sample_rate: RATE as u32, channels })));
    let track = s.add_track(TrackKind::Audio, format, Some("Voice"));
    let clips: Vec<Clip> = clips
        .iter()
        .enumerate()
        .map(|(i, &(start, length, offset))| Clip::audio(ClipId(s.alloc()), format!("take {i}"), source, offset, start, length))
        .collect();
    let track = s.tracks.iter_mut().find(|t| t.id == track).unwrap();
    track.playlists[track.active_playlist].clips = clips;
    e
}

fn clips_of(e: &mut Engine) -> &mut Vec<Clip> {
    let track = &mut e.session_mut().tracks[0];
    &mut track.playlists[track.active_playlist].clips
}

fn params(path: &std::path::Path, extra: Value) -> Value {
    let mut params = json!({"path": path});
    params.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    params
}

fn export(e: &mut Engine, path: &std::path::Path, extra: Value) -> (Value, Document) {
    let reply = e.execute("file.export_aaf", &params(path, extra)).unwrap();
    let mut report = craft_aaf::Report::default();
    let document = craft_aaf::aaf::read(&std::fs::read(path).unwrap(), &mut report).unwrap();
    (reply, document)
}

fn export_omf(e: &mut Engine, path: &std::path::Path, extra: Value) -> (Value, Document) {
    let reply = e.execute("file.export_omf", &params(path, extra)).unwrap();
    let mut report = craft_aaf::Report::default();
    let document = craft_aaf::omf::read(&std::fs::read(path).unwrap(), &mut report).unwrap();
    (reply, document)
}

fn samples(t: Tick) -> i64 {
    ticks_to_units(t, RATE, 1).0
}

/// The clips of one track as (timeline start, length, source offset), placed as a reader places
/// them: a transition overlaps its neighbours.
fn placed(document: &Document, track: usize) -> Vec<(i64, i64, i64, CClip)> {
    let mut cursor = 0;
    let mut out = Vec::new();
    for item in &document.compositions[0].tracks[track].items {
        match item {
            CItem::Filler(len) => cursor += samples(*len),
            CItem::Transition(t) => cursor -= samples(t.len),
            CItem::Clip(c) => {
                out.push((cursor, samples(c.len), samples(c.start), c.clone()));
                cursor += samples(c.len);
            }
        }
    }
    out
}

fn positions(document: &Document, track: usize) -> Vec<(i64, i64, i64)> {
    placed(document, track).iter().map(|p| (p.0, p.1, p.2)).collect()
}

fn notes(reply: &Value) -> String {
    reply["notes"].to_string()
}

#[test]
fn clips_keep_their_places_through_fades_crossfades_and_gaps() {
    let dir = scratch("places");
    // Adjacent, then a crossfade, then a gap.
    let layout = [(100, 4_000, 0), (4_100, 4_000, 5_000), (7_100, 3_000, 9_000), (15_000, 2_000, 200)];
    let mut e = engine(ChannelFormat::Mono, &layout);
    let clips = clips_of(&mut e);
    clips[0].fade_in.len = 300;
    clips[0].fade_out.len = 200;
    clips[1].fade_in.len = 500;
    clips[1].fade_out.len = 1_000;
    clips[2].fade_in.len = 1_000;
    clips[2].fade_out.len = 400;
    clips[3].gain_db = -6.0;
    let (reply, document) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    assert_eq!(positions(&document, 0), layout.to_vec(), "{reply}");
    let items = &document.compositions[0].tracks[0].items;
    // The overlap is one transition between the two clips, not a fade into silence and back.
    assert!(items.windows(3).any(|w| matches!(w, [CItem::Clip(_), CItem::Transition(t), CItem::Clip(_)] if samples(t.len) == 1_000)), "{items:?}");
    let gains: Vec<bool> = placed(&document, 0).iter().map(|p| matches!(p.3.gain, Some(Gain::Constant(g)) if g < 0.9)).collect();
    assert_eq!(gains, [false, false, false, true]);
    assert!(!notes(&reply).contains("extra tracks"), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn stereo_becomes_two_mono_tracks_each_with_its_own_audio() {
    let dir = scratch("stereo");
    let mut e = engine(ChannelFormat::Stereo, &[(0, 1_000, 10)]);
    let (reply, document) = export(&mut e, &dir.join("s.aaf"), json!({"audio": "embedded"}));
    let tracks = &document.compositions[0].tracks;
    assert_eq!(tracks.len(), 2);
    // The reply counts what the person exported, not the mono tracks it became.
    assert!(reply["tracks"].as_u64().unwrap() < tracks.len() as u64, "{reply}");
    assert!(reply["clips"].as_u64().unwrap() < tracks.len() as u64, "{reply}");
    let audio: Vec<&Vec<u8>> = (0..2).map(|t| document.sources[placed(&document, t)[0].3.source].embedded.as_ref().unwrap()).collect();
    // 24-bit mono, the whole file so the clip keeps its handles.
    assert_eq!(audio[0].len(), FRAMES * 3);
    assert_ne!(audio[0], audio[1]);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn what_one_track_cannot_hold_is_spread_or_named() {
    let dir = scratch("notes");
    let mut e = engine(ChannelFormat::Mono, &[(0, 4_000, 0), (1_000, 1_000, 100), (6_000, 1_000, 0), (8_000, 1_000, 0)]);
    let clips = clips_of(&mut e);
    clips[2].muted = true;
    clips[3].stretch = 2.0;
    let (reply, document) = export(&mut e, &dir.join("n.aaf"), json!({}));
    assert_eq!(positions(&document, 0), [(0, 4_000, 0), (8_000, 1_000, 0)], "{reply}");
    assert_eq!(positions(&document, 1), [(1_000, 1_000, 100)], "{reply}");
    let notes = notes(&reply);
    for expected in ["extra tracks", "Muted clips were left out: take 2", "Time-stretched clips were rendered"] {
        assert!(notes.contains(expected), "{expected}: {notes}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn audio_files_travel_with_the_aaf_and_are_never_overwritten() {
    let dir = scratch("files");
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    let path = dir.join("My Mix.aaf");
    let (first, document) = export(&mut e, &path, json!({}));
    let relative = document.sources[placed(&document, 0)[0].3.source].path.clone().unwrap();
    assert!(dir.join(&relative).is_file(), "{relative}: {first}");
    // SoundCraft's own (strict) importer finds the audio and puts the clip back.
    let preview = Engine::default().execute("file.preview_aaf", &json!({"path": path, "media_dir": dir.join("My Mix Audio Files")})).unwrap();
    assert_eq!(preview["tracks"][0]["clips"], 1, "{preview}");
    let refused = e.execute("file.export_aaf", &json!({"path": path}));
    assert!(refused.is_err(), "an existing AAF is not replaced unasked: {refused:?}");
    // Windows replaces no AAF: export again beside the first export's audio instead.
    if cfg!(windows) {
        std::fs::remove_file(&path).unwrap();
    }
    let (second, _) = export(&mut e, &path, json!({"replace": true}));
    assert_ne!(first["audio_files"], second["audio_files"]);
    // The earlier export's audio is kept, and the reply says so.
    assert!(!notes(&first).contains("already held files"), "{first}");
    assert!(notes(&second).contains("already held files"), "{second}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The master and file package IDs of an AAF's media, as its reader names them.
fn media_ids(document: &Document) -> std::collections::BTreeSet<String> {
    document.sources.iter().map(|s| s.key.clone()).collect()
}

/// A program that finds media by its ID would otherwise play an earlier export's audio.
#[test]
fn no_two_exports_share_media_ids() {
    let dir = scratch("ids");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    for audio in ["embedded", "files"] {
        let (_, first) = export(&mut e, &dir.join(format!("{audio} 1.aaf")), json!({"audio": audio}));
        clips_of(&mut e)[0].start += 500;
        let (_, second) = export(&mut e, &dir.join(format!("{audio} 2.aaf")), json!({"audio": audio}));
        assert!(!media_ids(&first).is_empty());
        assert!(media_ids(&first).is_disjoint(&media_ids(&second)), "{audio}");
        assert_ne!(first.compositions[0].aaf_mob_id, second.compositions[0].aaf_mob_id, "{audio}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn linked_audio_names_the_clips_an_importer_may_rename() {
    let dir = scratch("renamed");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0), (2_000, 1_000, 0)]);
    clips_of(&mut e)[0].name = "Door slam".into();
    clips_of(&mut e)[1].name = "ramp".into();
    let (linked, _) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "files"}));
    let named: Vec<&str> = linked["notes"].as_array().unwrap().iter().filter_map(Value::as_str).filter(|n| n.contains("Door slam")).collect();
    assert!(matches!(named[..], [note] if !note.contains("ramp")), "{linked}");
    let (embedded, _) = export(&mut e, &dir.join("b.aaf"), json!({"audio": "embedded"}));
    assert!(!notes(&embedded).contains("Door slam"), "{embedded}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nothing_to_export_says_why_the_clips_were_left_out() {
    let dir = scratch("nothing");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    clips_of(&mut e)[0].muted = true;
    let err = e.execute("file.export_aaf", &json!({"path": dir.join("n.aaf")})).unwrap_err().to_string();
    assert!(err.contains("nothing to export") && err.contains("Muted clips were left out"), "{err}");
    // A marker can be the only thing there is, and be left out as well.
    e.session_mut().tracks[0].playlists[0].clips.clear();
    e.execute("markers.add", &json!({"name": "Zoomed in", "at": 0})).unwrap();
    e.session_mut().markers[0].kind = soundcraft_model::MarkerKind::None;
    let err = e.execute("file.export_aaf", &json!({"path": dir.join("n.aaf")})).unwrap_err().to_string();
    assert!(err.contains("Zoomed in"), "{err}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn markers_and_a_chosen_track_are_exported() {
    let dir = scratch("markers");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let other = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Other"));
    // A track marker goes out only with its track.
    e.execute("markers.add", &json!({"name": "Other's cue", "at": 3_200})).unwrap();
    e.session_mut().markers.last_mut().unwrap().track = Some(other);
    // 3200 samples is two frames of the session's 30 fps timecode; 2400 falls between frames.
    e.execute("markers.add", &json!({"name": "Verse", "at": 3_200})).unwrap();
    e.execute("markers.add", &json!({"name": "Drop", "at": 2_400})).unwrap();
    let (reply, document) = export(&mut e, &dir.join("m.aaf"), json!({"tracks": ["Voice"]}));
    let composition = &document.compositions[0];
    assert_eq!(composition.tracks.len(), 1, "{reply}");
    let at: Vec<(&str, i64)> = composition.markers.iter().map(|m| (m.name.as_str(), samples(m.start))).collect();
    assert!(at.contains(&("Verse", 3_200)), "{at:?}");
    assert!(!at.iter().any(|(name, _)| *name == "Other's cue"), "{at:?}");
    assert!(notes(&reply).contains("rounded to the nearest timecode frame: Drop"), "{reply}");
    e.session_mut().tracks.iter_mut().find(|t| t.id == other).unwrap().inactive = true;
    let (_, doc) = export(&mut e, &dir.join("inactive.aaf"), json!({}));
    assert!(!doc.compositions[0].markers.iter().any(|m| m.name == "Other's cue"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn omf_keeps_clip_places_gain_and_crossfades() {
    let dir = scratch("omf-places");
    let layout = [(100, 4_000, 0), (4_100, 4_000, 5_000), (7_100, 3_000, 9_000), (15_000, 2_000, 200)];
    let mut e = engine(ChannelFormat::Mono, &layout);
    let clips = clips_of(&mut e);
    clips[0].fade_in.len = 300;
    clips[1].fade_out.len = 1_000;
    clips[2].fade_in.len = 1_000;
    clips[3].gain_db = -6.0;
    let (reply, document) = export_omf(&mut e, &dir.join("a.omf"), json!({"audio": "embedded"}));
    assert_eq!(positions(&document, 0), layout.to_vec(), "{reply}");
    let items = &document.compositions[0].tracks[0].items;
    assert!(items.windows(3).any(|w| matches!(w, [CItem::Clip(_), CItem::Transition(t), CItem::Clip(_)] if samples(t.len) == 1_000)), "{items:?}");
    let gains: Vec<bool> = placed(&document, 0).iter().map(|p| matches!(p.3.gain, Some(Gain::Constant(g)) if g < 0.9)).collect();
    assert_eq!(gains, [false, false, false, true]);
    // The embedded audio is the whole file, so the clips keep their handles.
    assert_eq!(document.sources[placed(&document, 0)[0].3.source].embedded.as_ref().map(Vec::len), Some(FRAMES * 3));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn omf_names_the_markers_it_cannot_hold_and_finds_its_audio_files() {
    let dir = scratch("omf-files");
    let mut e = engine(ChannelFormat::Stereo, &[(500, 1_000, 20)]);
    e.execute("markers.add", &json!({"name": "Verse", "at": 3_200})).unwrap();
    let path = dir.join("Mix.omf");
    let (reply, document) = export_omf(&mut e, &path, json!({}));
    assert_eq!(document.compositions[0].tracks.len(), 2, "{reply}");
    for track in 0..2 {
        let relative = document.sources[placed(&document, track)[0].3.source].path.clone().unwrap();
        assert!(dir.join(&relative).is_file(), "{relative}: {reply}");
    }
    assert!(notes(&reply).contains("no markers, so these were left out: Verse"), "{reply}");
    assert_eq!(reply["markers"], 0, "{reply}");
    assert!(e.execute("file.export_omf", &json!({"path": path})).is_err(), "an existing OMF is not replaced unasked");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn omf_refuses_a_session_its_32_bit_positions_cannot_reach() {
    let dir = scratch("omf-long");
    // Past 2^31 samples: OMF would clamp the clip to the wrong place.
    let mut e = engine(ChannelFormat::Mono, &[(3_000_000_000, 1_000, 0)]);
    let path = dir.join("long.omf");
    let refused = e.execute("file.export_omf", &params(&path, json!({"audio": "embedded"})));
    assert!(refused.is_err(), "{refused:?}");
    assert!(!path.exists());
    // A clip that starts inside the range and ends past it is refused too.
    clips_of(&mut e)[0].start = i64::from(i32::MAX) - 500;
    assert!(e.execute("file.export_omf", &params(&path, json!({"audio": "files"}))).is_err());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "no file and no audio folder is left");
    clips_of(&mut e)[0].start = 3_000_000_000;
    // AAF has 64-bit positions and takes it.
    let (reply, document) = export(&mut e, &dir.join("long.aaf"), json!({"audio": "embedded"}));
    assert_eq!(positions(&document, 0), [(3_000_000_000, 1_000, 0)], "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// OMF counts the entries of a list in 16 bits: more would be lost without a word.
#[test]
fn omf_refuses_lists_it_cannot_count() {
    let dir = scratch("omf-lists");
    // Each clip and the gap before it are one entry each.
    let clips: Vec<(i64, i64, i64)> = (0..33_000).map(|i| (i * 20 + 10, 10, 0)).collect();
    let mut e = engine(ChannelFormat::Mono, &clips);
    let refused = e.execute("file.export_omf", &params(&dir.join("a.omf"), json!({}))).unwrap_err().to_string();
    assert!(refused.contains("Voice") && refused.contains("AAF"), "{refused}");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "refused before any audio was written");
    // Recordings are counted over all tracks, and one with a time stamp takes an entry more.
    let (_, mut document) = export(&mut engine(ChannelFormat::Mono, &[(0, 1_000, 0)]), &dir.join("b.aaf"), json!({"audio": "embedded"}));
    let mut recording = document.sources[0].clone();
    recording.embedded = None;
    recording.start_tc = None;
    document.sources = vec![recording.clone(); 21_900];
    assert_eq!(soundcraft_interchange::aaf_export::check_omf_lists(&document), Ok(()));
    recording.start_tc = Some(1);
    document.sources = vec![recording; 21_900];
    assert!(soundcraft_interchange::aaf_export::check_omf_lists(&document).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_clip_cut_at_the_timeline_start_keeps_its_audio_and_fade_in_place() {
    let dir = scratch("head");
    // Both start 100 samples before zero; the second plays its file at half speed.
    let mut e = engine(ChannelFormat::Mono, &[(-100, 2_000, 500), (5_000, 2_000, 200)]);
    let clips = clips_of(&mut e);
    clips[0].fade_in.len = 300;
    clips[1].start = -100;
    clips[1].stretch = 2.0;
    let (reply, document) = export(&mut e, &dir.join("h.aaf"), json!({"audio": "embedded"}));
    // The fade still ends where it ended, 200 samples into the timeline.
    let fade = document.compositions[0].tracks[0].items.iter().find_map(|i| if let CItem::Transition(t) = i { Some(samples(t.len)) } else { None });
    assert_eq!(fade, Some(200), "{reply}");
    // Timeline zero is 100 samples into the stretched clip: 50 source samples, not 100.
    let stretched = placed(&document, 1)[0].3.source;
    let first = document.sources[stretched].embedded.as_ref().unwrap();
    let value = (i32::from_le_bytes([0, first[0], first[1], first[2]]) >> 8) as f32 / 8_388_608.0;
    let (wanted, wrong) = (ramp(0)[250], ramp(0)[300]);
    assert!((value - wanted).abs() < (value - wrong).abs(), "{value} vs {wanted}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn overlapping_fades_share_the_clip_instead_of_cutting_the_fade_out() {
    let dir = scratch("overlap");
    let mut e = engine(ChannelFormat::Mono, &[(1_000, 1_000, 0)]);
    let clips = clips_of(&mut e);
    clips[0].fade_in.len = 800;
    clips[0].fade_out.len = 600;
    let (reply, document) = export(&mut e, &dir.join("o.aaf"), json!({"audio": "embedded"}));
    let fades: Vec<i64> = document.compositions[0].tracks[0]
        .items
        .iter()
        .filter_map(|i| if let CItem::Transition(t) = i { Some(samples(t.len)) } else { None })
        .collect();
    let [fade_in, fade_out] = fades[..] else { panic!("one fade-in and one fade-out: {fades:?} {reply}") };
    assert!(fade_in + fade_out <= 1_000, "the fades fit the clip: {fades:?}");
    assert!(fade_out > 1_000 - 800, "the fade-out keeps more than what the whole fade-in leaves: {fades:?}");
    assert!(fade_in > fade_out, "the longer fade stays the longer: {fades:?}");
    assert!(reply.to_string().contains("Fades longer than their clip were shortened"), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn crossfades_of_two_shapes_keep_both_fades() {
    let dir = scratch("shapes");
    let mut e = engine(ChannelFormat::Mono, &[(0, 4_000, 0), (3_000, 4_000, 5_000)]);
    let clips = clips_of(&mut e);
    clips[0].fade_out.len = 1_000;
    clips[1].fade_in.len = 1_000;
    clips[0].fade_out.shape = FadeShape::Linear;
    clips[1].fade_in.shape = FadeShape::EqualPower;
    let (reply, document) = export(&mut e, &dir.join("x.aaf"), json!({"audio": "embedded"}));
    // One transition has one curve, so the two fades go on two tracks, each from or to silence.
    assert_eq!(document.compositions[0].tracks.len(), 2, "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn what_aaf_cannot_place_or_name_is_refused() {
    let dir = scratch("refused");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let bad_filter = e.execute("file.export_aaf", &json!({"path": dir.join("t.aaf"), "tracks": "Voice"}));
    assert!(bad_filter.is_err(), "{bad_filter:?}");
    // Four days in: past what an AAF time can hold.
    clips_of(&mut e)[0].start = 4 * 24 * 3_600 * RATE;
    let too_far = e.execute("file.export_aaf", &json!({"path": dir.join("f.aaf")}));
    assert!(too_far.is_err(), "{too_far:?}");
    assert!(!dir.join("f.aaf").exists());
    let clip = &mut clips_of(&mut e)[0];
    clip.start = 0;
    clip.stretch = 10_000.0;
    clip.length = 200_000_000;
    let too_long = e.execute("file.export_aaf", &json!({"path":dir.join("long.aaf")})).unwrap_err();
    assert!(too_long.to_string().contains("too long to encode"), "{too_long}");
    assert!(!dir.join("long Audio Files").exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn the_aaf_time_limit_applies_to_where_clips_and_markers_end() {
    let dir = scratch("reach");
    let day = 24 * 3_600 * RATE;
    let mut e = engine(ChannelFormat::Mono, &[(2 * day, 1_000, 0)]);
    // Two days in is within reach by itself.
    export(&mut e, &dir.join("near.aaf"), json!({}));
    // Each gap is about two days, but the second clip ends four days in.
    let late = Clip::audio(ClipId(e.session_mut().alloc()), "late", e.session().sources[0].id, 0, 4 * day, 1_000);
    clips_of(&mut e).push(late);
    let far = e.execute("file.export_aaf", &json!({"path": dir.join("far.aaf")}));
    assert!(far.is_err(), "{far:?}");
    clips_of(&mut e).pop();
    // A selection whose start and length each fit, but whose end does not.
    e.execute("markers.add", &json!({"name": "Long", "kind": "selection", "start": 2 * day, "end": 4 * day})).unwrap();
    let long = e.execute("file.export_aaf", &json!({"path": dir.join("long.aaf")}));
    assert!(long.is_err(), "{long:?}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn inactive_tracks_are_left_out_and_muted_tracks_named() {
    let dir = scratch("inactive");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let (reply, document) = export(&mut e, &dir.join("a.aaf"), json!({}));
    let active = document.compositions[0].tracks.len();
    e.session_mut().tracks[0].mixer.mute = true;
    let (muted, _) = export(&mut e, &dir.join("m.aaf"), json!({}));
    assert!(!notes(&reply).contains("Muted tracks"), "{reply}");
    assert!(notes(&muted).contains("Muted tracks were exported unmuted: Voice"), "{muted}");
    e.session_mut().tracks[0].inactive = true;
    e.execute("markers.add", &json!({"name": "Cue", "at": 0})).unwrap();
    let (reply, document) = export(&mut e, &dir.join("i.aaf"), json!({}));
    // Not heard in SoundCraft, so not handed on as a live track.
    assert!(document.compositions[0].tracks.len() < active, "{reply}");
    assert!(notes(&reply).contains("Inactive tracks were left out: Voice"), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Some programs find no audio by a path relative to the AAF. Moved together, SoundCraft still finds it by name.
#[test]
fn audio_files_are_named_by_full_path_and_found_after_a_move() {
    let dir = tempfile::tempdir().unwrap();
    let (old, new) = (dir.path().join("Old place"), dir.path().join("Nové místo"));
    std::fs::create_dir(&old).unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    let (_, document) = export(&mut e, &old.join("mix.aaf"), json!({"audio": "files"}));
    let written = std::path::PathBuf::from(document.sources[0].path.as_ref().unwrap());
    assert!(written.is_absolute() && written.is_file(), "{written:?}");
    std::fs::rename(&old, &new).unwrap();
    let preview = json!({"path": new.join("mix.aaf"), "media_dir": new.join("mix Audio Files")});
    let preview = Engine::default().execute("file.preview_aaf", &preview).unwrap();
    assert_eq!(preview["tracks"][0]["clips"], 1, "{preview}");
}

/// The AAF names the drive or the server it was exported to. Here neither is there: its audio is found beside it.
#[test]
fn an_aaf_from_a_windows_drive_or_a_network_folder_finds_its_audio() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("Größe #1 50%.aaf");
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    let (_, mut document) = export(&mut e, &path, json!({"audio": "files"}));
    for folder in [r"C:\Musik", r"\\?\C:\Musik", r"\\server\folder", r"\\?\UNC\server\folder"] {
        document.sources[0].path = Some(format!(r"{folder}\Größe #1 50% Audio Files\ramp.wav"));
        let identity = craft_aaf::Identity { company: "", product: "", version: "", platform: "", product_id: [0; 16] };
        let options = craft_aaf::aaf::WriteOptions { identity, small_sectors: false };
        std::fs::write(&path, craft_aaf::aaf::write(&document, &options, &mut craft_aaf::Report::default()).unwrap()).unwrap();
        let preview = Engine::default().execute("file.preview_aaf", &json!({"path": path, "media_dir": dir.path()})).unwrap();
        assert_eq!(preview["tracks"][0]["clips"], 1, "{folder}: {preview}");
    }
}

#[test]
fn an_aaf_exported_through_a_parent_folder_opens_again() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("Session")).unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    export(&mut e, &dir.path().join("Session/../mix.aaf"), json!({"audio": "files"}));
    let preview = json!({"path": dir.path().join("mix.aaf"), "media_dir": dir.path().join("mix Audio Files")});
    let preview = Engine::default().execute("file.preview_aaf", &preview).unwrap();
    assert_eq!(preview["tracks"][0]["clips"], 1, "{preview}");
}

#[test]
fn audio_files_keep_the_recording_time_stamp() {
    let dir = scratch("bwf");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    // One hour after midnight, 7 samples past a frame.
    let reference = 3_600 * RATE as u64 + 7;
    e.session_mut().sources[0].time_reference = reference;
    let (reply, document) = export(&mut e, &dir.join("t.aaf"), json!({}));
    let relative = document.sources[placed(&document, 0)[0].3.source].path.clone().unwrap();
    let info = craft_audio::probe(&std::fs::read(dir.join(relative)).unwrap(), Some("wav")).unwrap();
    assert_eq!(info.bwf.map(|b| b.time_reference), Some(reference), "{reply}");
    assert!(notes(&reply).contains("time stamps were rounded"), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn off_frame_starts_are_named() {
    let dir = scratch("offframe");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    e.execute("markers.add", &json!({"name": "Early", "at": 0})).unwrap();
    let (on_frame, _) = export(&mut e, &dir.join("a.aaf"), json!({}));
    // A sample past the frame, and a marker before the timeline start.
    e.session_mut().timecode_start = 1;
    e.session_mut().markers[0].start = -100;
    let (off_frame, _) = export(&mut e, &dir.join("b.aaf"), json!({}));
    for expected in ["session start was rounded", "Markers before the timeline start were moved to the start: Early"] {
        assert!(!notes(&on_frame).contains(expected), "{expected}: {on_frame}");
        assert!(notes(&off_frame).contains(expected), "{expected}: {off_frame}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_stretched_mono_clip_on_a_stereo_track_is_rendered_once() {
    let dir = scratch("stretch-stereo");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    clips_of(&mut e)[0].stretch = 2.0;
    e.session_mut().tracks[0].format = ChannelFormat::Stereo;
    let (reply, document) = export(&mut e, &dir.join("s.aaf"), json!({}));
    assert_eq!(document.compositions[0].tracks.len(), 2, "{reply}");
    let sources: Vec<usize> = (0..2).map(|t| placed(&document, t)[0].3.source).collect();
    // Both sides play the one mono source: one render, one file.
    assert_eq!(sources[0], sources[1], "{reply}");
    assert_eq!(reply["audio_files"].as_array().unwrap().len(), 1, "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Adds a second clip whose disk recording fails to read once `folder` holds more than `after`
/// entries, so an export fails partway through writing its audio files.
fn fail_second_source(e: &mut Engine, dir: &std::path::Path, folder: PathBuf, after: usize) {
    let s = e.session_mut();
    let id = SourceId(s.alloc());
    let mut second = s.sources[0].clone();
    second.id = id;
    second.name = "missing".into();
    second.path = "missing.wav".into();
    s.sources.push(second);
    let clip = Clip::audio(ClipId(s.alloc()), "missing", id, 0, 2000, 1000);
    clips_of(e).push(clip);
    let stream = soundcraft_mix::open_streamed_mono(
        &dir.join("missing.wav"),
        RATE as u32,
        FRAMES as u64,
        move |_, len| {
            if std::fs::read_dir(&folder).is_ok_and(|d| d.count() > after) { Err("recording unavailable".into()) } else { Ok(vec![0.5; len]) }
        },
        None,
    )
    .unwrap();
    e.session_mut().pool.insert(id, stream);
}

#[test]
fn a_failed_export_takes_its_new_audio_folder_away() {
    let dir = scratch("failed");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    // Fail only after the export has created its folder and written the first WAV into it.
    let folder = dir.join("x Audio Files");
    fail_second_source(&mut e, &dir, folder.clone(), 0);
    let path = dir.join("x.aaf");
    let err = e.execute("file.export_aaf", &json!({"path": path, "audio": "files"})).unwrap_err();
    assert!(err.to_string().contains("recording unavailable"), "{err}");
    assert!(!folder.exists());
    assert!(!path.exists());
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn streamed_stereo_matches_resident_audio_in_linked_and_embedded_exports() {
    use craft_audio::{BitDepth, EncodeFormat, EncodeOptions};
    let dir = scratch("stream");
    let path = dir.join("source.wav");
    let mut e = engine(ChannelFormat::Stereo, &[(0, 4000, 300), (5000, 3000, 16000)]);
    clips_of(&mut e)[1].stretch = 2.0;
    let project = dir.join("edit.scraft");
    e.execute("session.save", &json!({"path":project})).unwrap();
    let mut e = Engine::default();
    e.execute("session.open", &json!({"path":project})).unwrap();
    let id = e.session().sources[0].id;
    let options = EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    std::fs::write(&path, craft_audio::encode(&e.session().pool.get(id).unwrap().buffer, &options).unwrap()).unwrap();
    let (_, expected) = export(&mut e, &dir.join("expected.aaf"), json!({"audio":"embedded","bit_depth":24}));
    let stream = soundcraft_mix::open_streamed(&path, RATE as u32, 0).unwrap().unwrap();
    assert!(soundcraft_mix::streamed(&stream).is_some());
    e.session_mut().pool.insert(id, stream);
    for mode in ["files", "embedded"] {
        let (_, doc) = export(&mut e, &dir.join(format!("{mode}.aaf")), json!({"audio":mode,"bit_depth":24}));
        assert_eq!(doc.sources.len(), 4);
        for channel in 0..2 {
            assert_eq!(positions(&doc, channel), positions(&expected, channel));
        }
        for (source, reference) in doc.sources.iter().zip(&expected.sources) {
            let pcm = reference.embedded.as_ref().unwrap();
            if mode == "embedded" {
                assert_eq!(source.embedded.as_ref().unwrap(), pcm);
            } else {
                let bytes = std::fs::read(dir.join(source.path.as_ref().unwrap())).unwrap();
                let (_, wav) = craft_audio::decode(&bytes, Some("wav")).unwrap();
                assert_eq!(wav.channels[0].len() * 3, pcm.len());
                for (sample, b) in wav.channels[0].iter().zip(pcm.as_chunks::<3>().0) {
                    let want = (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0;
                    assert!((sample - want).abs() < 1e-6);
                }
            }
        }
    }
    drop(e);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_failed_stream_read_rolls_back_the_export() {
    let dir = scratch("stream-error");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1000, 0)]);
    // Fail the second source only after the first WAV has reached an existing folder.
    let folder = dir.join("old Audio Files");
    std::fs::create_dir(&folder).unwrap();
    let sentinel = folder.join("keep.wav");
    std::fs::write(&sentinel, b"existing audio").unwrap();
    fail_second_source(&mut e, &dir, folder.clone(), 1);
    let target = dir.join("old.aaf");
    // Windows replaces no AAF, so there the export writes a new one.
    let replace = cfg!(unix);
    if replace {
        std::fs::write(&target, b"keep").unwrap();
    }
    let err = e.execute("file.export_aaf", &json!({"path":target,"audio":"files","replace":replace})).unwrap_err();
    assert!(err.to_string().contains("recording unavailable"), "{err}");
    if replace {
        assert_eq!(std::fs::read(&target).unwrap(), b"keep");
    } else {
        assert!(!target.exists());
    }
    assert_eq!(std::fs::read(sentinel).unwrap(), b"existing audio");
    assert_eq!(std::fs::read_dir(folder).unwrap().count(), 1);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1 + usize::from(replace));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn long_stereo_names_survive_repeated_linked_exports() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Stereo, &[(0, 1_000, 10)]);
    e.session_mut().sources[0].name = format!("{}A", "音".repeat(83));
    let path = dir.path().join("edit.aaf");
    let mut files = std::collections::HashSet::new();
    for replace in [false, true] {
        // Windows replaces no AAF: export again beside the first export's audio instead.
        if replace && cfg!(windows) {
            std::fs::remove_file(&path).unwrap();
        }
        let (_, doc) = export(&mut e, &path, json!({"replace": replace}));
        assert_eq!(doc.sources.len(), 2);
        for source in doc.sources {
            let file = dir.path().join(source.path.unwrap());
            assert!(file.file_name().unwrap().to_str().unwrap().len() <= 255);
            assert!(file.is_file() && files.insert(file));
        }
    }
}

#[test]
fn aaf_replace_refuses_hard_links_and_removes_new_audio() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 10)]);
    let original = dir.path().join("old.aaf");
    let target = dir.path().join("edit.aaf");
    std::fs::write(&original, b"original").unwrap();
    std::fs::hard_link(&original, &target).unwrap();
    let error = e.execute("file.export_aaf", &json!({"path":target,"replace":true})).unwrap_err();
    let why = if cfg!(windows) { "not available on Windows" } else { "hard-linked" };
    assert!(error.to_string().contains(why), "{error}");
    assert_eq!(std::fs::read(&original).unwrap(), b"original");
    assert_eq!(std::fs::read(&target).unwrap(), b"original");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
}

#[test]
fn long_aaf_stem_keeps_linked_media_reachable() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    let path = dir.path().join(format!("{}.aaf", "映".repeat(83)));
    let (_, document) = export(&mut e, &path, json!({}));
    let relative = document.sources[0].path.as_ref().unwrap();
    let audio = dir.path().join(relative);
    assert!(audio.is_file());
    let preview = Engine::default().execute("file.preview_aaf", &json!({"path":path,"media_dir":audio.parent().unwrap()})).unwrap();
    assert_eq!(preview["tracks"][0]["clips"], 1);
}

#[cfg(unix)]
#[test]
fn colon_in_aaf_name_keeps_linked_media_reachable() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    let path = dir.path().join("mix:one.aaf");
    let (_, document) = export(&mut e, &path, json!({}));
    let audio = dir.path().join(document.sources[0].path.as_ref().unwrap());
    let preview = Engine::default().execute("file.preview_aaf", &json!({"path":path,"media_dir":audio.parent().unwrap()})).unwrap();
    assert_eq!(preview["tracks"][0]["clips"], 1);
}

#[cfg(windows)]
#[test]
fn export_aaf_beyond_the_legacy_windows_path_limit() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().join("a".repeat(140)).join("b".repeat(140));
    std::fs::create_dir_all(&parent).unwrap();
    let path = parent.join("mix.aaf");
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    export(&mut e, &path, json!({"audio":"embedded"}));
}

/// Without a lock that keeps another export out until the swap, Windows could let one export
/// replace another's AAF. It refuses before writing any audio; a new file is still written.
#[cfg(windows)]
#[test]
fn windows_refuses_to_replace_an_aaf_and_writes_no_audio() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 20)]);
    let path = dir.path().join("mix.aaf");
    std::fs::write(&path, b"another export").unwrap();
    let error = e.execute("file.export_aaf", &json!({"path":path,"audio":"files","replace":true})).unwrap_err();
    assert!(error.to_string().contains("not available on Windows"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), b"another export");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "no audio folder or files");
    let (reply, _) = export(&mut e, &dir.path().join("new.aaf"), json!({"audio":"files","replace":true}));
    assert!(dir.path().join(reply["audio_files"][0].as_str().unwrap()).is_file(), "{reply}");
}

/// Another export publishes the same new AAF after this one's checks, once its first WAV is
/// written: this one fails, leaves that file as it is and takes back the audio it wrote. Asked
/// to replace, so the check that refuses an existing AAF has already passed when it appears.
#[test]
fn an_aaf_published_during_export_is_kept_and_this_exports_audio_removed() {
    let dir = scratch("published-meanwhile");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let path = dir.join("mix.aaf");
    let s = e.session_mut();
    let id = SourceId(s.alloc());
    let mut second = s.sources[0].clone();
    second.id = id;
    second.name = "second".into();
    second.path = "second.wav".into();
    s.sources.push(second);
    let clip = Clip::audio(ClipId(s.alloc()), "second", id, 0, 2000, 1000);
    clips_of(&mut e).push(clip);
    use std::sync::atomic::{AtomicBool, Ordering};
    // Opening a stream reads it for the overview: only arm the callback after that.
    let armed = Arc::new(AtomicBool::new(false));
    let appeared = Arc::new(AtomicBool::new(false));
    let (other, folder) = (path.clone(), dir.join("mix Audio Files"));
    let (arm, seen) = (armed.clone(), appeared.clone());
    let stream = soundcraft_mix::open_streamed_mono(
        &dir.join("second.wav"),
        RATE as u32,
        FRAMES as u64,
        move |_, len| {
            let first_wav_written = std::fs::read_dir(&folder).is_ok_and(|d| d.count() > 0);
            if arm.load(Ordering::SeqCst) && first_wav_written && !other.exists() {
                std::fs::write(&other, b"another export").map_err(|e| e.to_string())?;
                seen.store(true, Ordering::SeqCst);
            }
            Ok(vec![0.5; len])
        },
        None,
    )
    .unwrap();
    e.session_mut().pool.insert(id, stream);
    assert!(!path.exists());
    armed.store(true, Ordering::SeqCst);
    let error = e.execute("file.export_aaf", &json!({"path":path,"audio":"files","replace":true})).unwrap_err();
    assert!(appeared.load(Ordering::SeqCst), "the other file appeared after this export wrote audio");
    // The system's own wording is localized: check that the AAF's write failed, not its text.
    assert!(error.to_string().contains("mix.aaf"), "{error}");
    assert_eq!(std::fs::read(&path).unwrap(), b"another export");
    assert!(!dir.join("mix Audio Files").exists(), "the audio this export wrote is gone");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn both_modes_require_an_existing_parent() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let missing = dir.path().join("missing");
    for mode in ["files", "embedded"] {
        let result = e.execute("file.export_aaf", &json!({"path": missing.join("mix.aaf"), "audio": mode}));
        assert!(result.is_err(), "{result:?}");
        assert!(!missing.exists());
    }
}

#[test]
fn trimmed_gain_and_drop_frame_timecodes_survive_aaf_readback() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Mono, &[(-100, 1_000, 0)]);
    let s = e.session_mut();
    s.frame_rate = soundcraft_time::FrameRate::Fps29_97Drop;
    // At 30000/1001, 1.001 seconds is exactly 30 frames.
    s.timecode_start = 48_048;
    s.sources[0].time_reference = 96_096;
    let clip = &mut clips_of(&mut e)[0];
    clip.gain_db = -6.0;
    clip.gain_env = vec![(0, -20.0), (100, -4.0), (500, 0.0), (1_000, -10.0)];
    let (_, doc) = export(&mut e, &dir.path().join("gain.aaf"), json!({"audio":"embedded"}));
    let comp = &doc.compositions[0];
    assert_eq!(comp.start_tc, 30);
    assert!(comp.drop);
    let c = &placed(&doc, 0)[0].3;
    assert_eq!(doc.sources[c.source].start_tc, Some(60));
    let Some(Gain::Varying { points, .. }) = &c.gain else { panic!("lost gain envelope") };
    assert_eq!(points.last().map(|(at, _)| samples(*at)), Some(900));
    for (offset, db) in [(0, -10.0), (400, -6.0), (900, -16.0)] {
        let (_, gain) = points.iter().find(|(at, _)| samples(*at) == offset).unwrap();
        assert!((gain - 10f64.powf(db / 20.0)).abs() < 1e-5, "{points:?}");
    }
}

#[test]
fn stereo_source_uses_first_channel_on_mono_and_wraps_on_surround() {
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Stereo, &[(0, 1_000, 0)]);
    for format in [ChannelFormat::Mono, ChannelFormat::Surround51] {
        e.session_mut().tracks[0].format = format;
        let (_, doc) = export(&mut e, &dir.path().join(format!("{}.aaf", format.channels())), json!({"audio":"embedded"}));
        assert_eq!(doc.compositions[0].tracks.len(), format.channels());
        assert_eq!(doc.sources.len(), format.channels().min(2));
        for ch in 0..format.channels() {
            let source = &doc.sources[placed(&doc, ch)[0].3.source];
            let pcm = source.embedded.as_ref().unwrap();
            let first = (i32::from_le_bytes([0, pcm[0], pcm[1], pcm[2]]) >> 8) as f32 / 8_388_608.0;
            assert!((first - ramp(ch % 2)[0]).abs() < 1e-5);
        }
    }
}

/// The AAF and every file of the export (the linked audio and the audio folder it made), with
/// each one's permission bits.
#[cfg(unix)]
fn bundle_modes(aaf: &std::path::Path, doc: &Document) -> (u32, Vec<(PathBuf, u32)>) {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let base = aaf.parent().unwrap();
    let files: Vec<PathBuf> = doc.sources.iter().map(|s| base.join(s.path.as_ref().unwrap())).collect();
    assert!(!files.is_empty());
    (mode(aaf), files.into_iter().map(|f| (f.clone(), mode(&f))).collect())
}

#[cfg(unix)]
#[test]
fn a_new_linked_export_is_as_private_as_its_aaf() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Stereo, &[(0, 1_000, 10)]);
    let path = dir.path().join("private.aaf");
    let (_, doc) = export(&mut e, &path, json!({"audio": "files"}));
    let (aaf, files) = bundle_modes(&path, &doc);
    assert_eq!(aaf & 0o077, 0, "a new AAF is readable by its owner only");
    for (file, mode) in &files {
        assert_eq!(*mode, aaf, "{} has other access than its AAF", file.display());
    }
    // The folder the export made lets in no one the AAF keeps out.
    let folder = files[0].0.parent().unwrap();
    assert_eq!(std::fs::metadata(folder).unwrap().permissions().mode() & 0o077, 0);
}

#[cfg(unix)]
#[test]
fn replacing_a_shared_export_shares_its_new_audio_too() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let mut e = engine(ChannelFormat::Stereo, &[(0, 1_000, 10)]);
    let path = dir.path().join("shared.aaf");
    let (_, first) = export(&mut e, &path, json!({"audio": "files"}));
    // Shared on purpose: the AAF, its audio and their folder readable by everyone.
    let shared = std::fs::Permissions::from_mode(0o644);
    std::fs::set_permissions(&path, shared.clone()).unwrap();
    let (_, old_files) = bundle_modes(&path, &first);
    for (file, _) in &old_files {
        std::fs::set_permissions(file, shared.clone()).unwrap();
    }
    // An audio folder that keeps people out is the user's to open up: it is kept, and the export says so. With 0701
    // it keeps out the AAF's own group, whose members get the group bits only.
    let folder = old_files[0].0.parent().unwrap();
    for mode in [0o700, 0o701] {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
        let (reply, _) = export(&mut e, &path, json!({"audio": "files", "replace": true}));
        assert!(reply["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("fewer people")), "{mode:o}: {reply}");
    }
    std::fs::set_permissions(folder, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (reply, doc) = export(&mut e, &path, json!({"audio": "files", "replace": true}));
    assert!(!reply["notes"].as_array().unwrap().iter().any(|n| n.as_str().unwrap().contains("fewer people")), "{reply}");
    let (aaf, files) = bundle_modes(&path, &doc);
    assert_eq!(aaf, 0o644, "the replacement keeps the shared AAF's access");
    for (file, mode) in &files {
        assert!(!old_files.iter().any(|(old, _)| old == file), "the replacement writes new audio files");
        assert_eq!(*mode, aaf, "{} has other access than its AAF", file.display());
    }
}

#[test]
fn a_track_without_clips_still_holds_a_segment() {
    let dir = scratch("empty-track");
    let mut e = engine(ChannelFormat::Mono, &[(500, 1_000, 0)]);
    e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Spare"));
    let (reply, document) = export(&mut e, &dir.join("e.aaf"), json!({}));
    let tracks = &document.compositions[0].tracks;
    assert_eq!(tracks.len(), 2, "{reply}");
    let length = |n: usize| tracks[n].items.iter().fold(Tick::ZERO, |at, i| at + i.len());
    assert!(matches!(tracks[1].items[..], [CItem::Filler(_)]), "`{}`: {:?}", tracks[1].name, tracks[1].items);
    assert_eq!((samples(length(0)), samples(length(1))), (1_500, 1_500), "silence as long as the other track");
    std::fs::remove_dir_all(dir).unwrap();
}

/// A song with trimmed clips, a gap and overlapping clips. `edited` adds clip gain, fades and a crossfade.
fn song(format: ChannelFormat, edited: bool) -> Engine {
    let mut e = engine(format, &[(100, 4_000, 0), (4_100, 4_000, 5_000), (7_100, 3_000, 9_000), (15_000, 4_000, 200)]);
    if edited {
        let clips = clips_of(&mut e);
        (clips[0].fade_in.len, clips[0].fade_in.shape) = (300, FadeShape::Linear);
        (clips[1].fade_out.len, clips[1].fade_out.shape) = (1_000, FadeShape::EqualPower);
        (clips[2].fade_in.len, clips[2].fade_in.shape) = (1_000, FadeShape::EqualPower);
        (clips[2].fade_out.len, clips[2].fade_out.shape) = (700, FadeShape::Linear);
        clips[1].gain_db = -6.0;
        clips[3].gain_db = 4.5;
    }
    e
}

/// Import every track of the AAF at `path` into a new session, looking for its audio in `media_dir`.
fn import(path: &std::path::Path, media_dir: &std::path::Path) -> Engine {
    let mut e = Engine::default();
    let preview = e.execute("file.preview_aaf", &json!({"path": path, "media_dir": media_dir})).unwrap();
    let all: Vec<usize> = (0..preview["tracks"].as_array().unwrap().len()).collect();
    e.execute("file.import_aaf", &json!({"plan": preview["plan"], "media_dir": media_dir, "selected": all})).unwrap();
    e
}

/// The mix of `a` minus the mix of `b` is below -100 dBFS, where the rounding of 24-bit audio and of the mix ends up.
fn assert_cancels(a: &Engine, b: &Engine, what: &str) {
    let left = left_of(a, b, what);
    assert!(left < 1e-5, "{what}: {left} is left");
}

/// The loudest sample left when the mix of `b` is taken from that of `a`.
fn left_of(a: &Engine, b: &Engine, what: &str) -> f32 {
    let range = soundcraft_time::Range::new(0, 24_000);
    let [a, b] = [a, b].map(|e| soundcraft_mix::render_range(e.session(), range, 512));
    assert_eq!(a.len(), b.len(), "{what}");
    assert!(a.iter().flatten().any(|x| x.abs() > 0.1), "{what}: there is something to hear");
    a.iter().zip(&b).flat_map(|(a, b)| a.iter().zip(b)).fold(0f32, |most, (x, y)| most.max((x - y).abs()))
}

#[test]
fn an_exported_song_comes_back_the_same() {
    let dir = scratch("round-trip");
    let path = dir.join("Song.aaf");
    let mut e = song(ChannelFormat::Mono, true);
    export(&mut e, &path, json!({"audio": "embedded"}));
    assert_cancels(&e, &import(&path, &dir), "embedded audio");

    // Fades and clip gain with separate audio files are not imported yet, so this one has none.
    let mut e = song(ChannelFormat::Mono, false);
    let path = dir.join("Files.aaf");
    export(&mut e, &path, json!({"audio": "files"}));
    assert_cancels(&e, &import(&path, &dir.join("Files Audio Files")), "audio files");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Lines in decibels, over a long and a short stretch, up and down, and cut by the clip's edge.
#[test]
fn gain_lines_come_back_as_loud_as_they_were() {
    let dir = scratch("gain-lines");
    for (n, line) in
        [vec![(0, -30.0), (16_000, 0.0)], vec![(0, 0.0), (8_000, -60.0), (16_000, 6.0)], vec![(-4_000, -20.0), (20_000, 6.0)]].into_iter().enumerate()
    {
        let path = dir.join(format!("Line {n}.aaf"));
        let mut e = engine(ChannelFormat::Mono, &[(0, 16_000, 2_000)]);
        clips_of(&mut e)[0].gain_env = line;
        export(&mut e, &path, json!({"audio": "embedded"}));
        let what = format!("gain line {n}");
        // The import leaves out points that the line passes within a tenth of a decibel.
        let left = left_of(&e, &import(&path, &dir), &what);
        assert!(left < 1e-3, "{what}: {left} is left");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The two sides of a stereo track come back as two mono tracks, which cancel once panned apart.
#[test]
fn an_exported_stereo_track_comes_back_as_its_two_sides() {
    let dir = scratch("round-trip-stereo");
    let path = dir.join("Song.aaf");
    let mut e = song(ChannelFormat::Stereo, true);
    export(&mut e, &path, json!({"audio": "embedded"}));
    let mut back = import(&path, &dir);
    for (track, side) in back.session_mut().tracks.iter_mut().zip([-1.0, 1.0]) {
        track.mixer.pan = vec![side];
    }
    assert_cancels(&e, &back, "stereo");
    std::fs::remove_dir_all(dir).unwrap();
}

/// The notes that give `name` after their reason.
fn naming<'a>(reply: &'a Value, name: &str) -> Vec<&'a str> {
    let lists = |n: &&str| n.rsplit_once(": ").is_some_and(|(_, names)| names.split(", ").any(|x| x == name));
    reply["notes"].as_array().unwrap().iter().filter_map(Value::as_str).filter(lists).collect()
}

/// One track per setting, each set on its own, so a setting nobody names cannot hide behind another.
#[test]
fn every_track_setting_that_stays_behind_is_named() {
    use soundcraft_model::{AutoParam, AutomationLane, AutomationPoint, BusId, Insert, Route, SendSlot, SurroundPan, Track};
    let set: [(&str, fn(&mut Track)); 13] = [
        ("volume", |t| t.mixer.volume_db = -6.0),
        ("trim", |t| t.mixer.trim_db = 3.0),
        ("pan", |t| t.mixer.pan = vec![0.5]),
        ("surround", |t| t.mixer.surround = Some(SurroundPan { x: 0.5, ..Default::default() })),
        ("phase", |t| t.mixer.phase_invert = true),
        ("vca", |t| t.mixer.vca = Some(9_999)),
        ("mute", |t| t.mixer.mute = true),
        ("output", |t| t.mixer.output = Route::Bus(BusId(9_998))),
        ("plugin", |t| t.mixer.inserts[0] = Some(Insert::new("eq_7band"))),
        ("send", |t| t.mixer.sends[0] = Some(SendSlot::new(Route::Bus(BusId(9_998))))),
        ("automation", |t| {
            let mut lane = AutomationLane::new(AutoParam::Volume);
            lane.points.push(AutomationPoint { at: 0, value: -3.0 });
            t.automation.push(lane);
        }),
        ("comments", |t| t.comments = "Take the second verse".into()),
        ("untouched", |_| {}),
    ];
    let dir = scratch("settings");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let clip = clips_of(&mut e)[0].clone();
    for (name, change) in set {
        let s = e.session_mut();
        let id = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some(name));
        let mut clip = clip.clone();
        clip.id = ClipId(s.alloc());
        let track = s.tracks.iter_mut().find(|t| t.id == id).unwrap();
        track.playlists[0].clips.push(clip);
        change(track);
    }
    let (reply, _) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    for (name, _) in set {
        assert_eq!(naming(&reply, name).is_empty(), name == "untouched", "{name}: {reply}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn clip_and_session_details_that_stay_behind_are_named() {
    use soundcraft_model::{Group, GroupId};
    let dir = scratch("details");
    let mut e = engine(
        ChannelFormat::Mono,
        &[(0, 1_000, 0), (2_000, 1_000, 0), (4_000, 1_000, 0), (6_000, 1_000, 0), (8_000, 1_000, 0), (10_000, 1_000, 0), (12_000, 1_000, 0)],
    );
    let clips = clips_of(&mut e);
    clips[0].group = Some(1);
    clips[1].sync_point = 500;
    clips[2].time_locked = true;
    clips[3].color = Some([200, 10, 10]);
    clips[4].rating = 4;
    clips[5].loop_id = Some(2);
    let off = clips[0].id;
    let voice = e.session().tracks[0].id;
    let s = e.session_mut();
    let mut spare = s.sources[0].clone();
    spare.id = SourceId(s.alloc());
    spare.name = "spare take".into();
    s.sources.push(spare.clone());
    // Played by a plugin, so it is no spare.
    spare.id = SourceId(s.alloc());
    spare.name = "drum hit".into();
    let mut sampler = soundcraft_model::Insert::new("sampler");
    sampler.sample = Some(spare.id);
    s.sources.push(spare);
    s.tracks[0].mixer.inserts[0] = Some(sampler);
    s.edit.values.insert(format!("clip_fx.{}.gain", off.0), 3.0);
    s.edit.set_flag(&format!("clip_fx.bypass.{}", off.0), true);
    s.groups.push(Group {
        id: GroupId(s.next_id),
        name: "Singers".into(),
        letter: 'a',
        members: vec![voice],
        edit: true,
        mix: true,
        active: true,
        color: [0; 3],
        attributes: Vec::new(),
        use_defaults: false,
    });
    s.key_signatures.push((0, "D minor".into()));
    s.comments = "Mixed at night".into();
    let (reply, _) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    for name in ["take 0", "take 1", "take 2", "take 3", "take 4", "take 5", "Singers", "spare take"] {
        assert!(!naming(&reply, name).is_empty(), "{name}: {reply}");
    }
    for name in ["take 6", "drum hit"] {
        assert!(naming(&reply, name).is_empty(), "{name}: {reply}");
    }
    // Effects that were off were not heard here either.
    assert!(!notes(&reply).contains("not applied") && notes(&reply).contains("switched off"), "{reply}");
    assert!(notes(&reply).contains("key signatures") && notes(&reply).contains("session comments"), "{reply}");
    // Choosing tracks says which recordings are wanted: the others were not dropped.
    let (chosen, _) = export(&mut e, &dir.join("b.aaf"), json!({"audio": "embedded", "tracks": ["Voice"]}));
    assert!(naming(&chosen, "spare take").is_empty(), "{chosen}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn every_track_comes_back_or_is_named() {
    let dir = scratch("kinds");
    let mut e = engine(ChannelFormat::Stereo, &[(0, 1_000, 0)]);
    let kinds = [TrackKind::Aux, TrackKind::Master, TrackKind::Vca, TrackKind::Folder, TrackKind::Midi, TrackKind::Instrument, TrackKind::Video];
    for kind in kinds {
        e.session_mut().add_track(kind, ChannelFormat::Stereo, Some(&format!("{kind:?} one")));
    }
    let names: Vec<String> = e.session().tracks.iter().map(|t| t.name.clone()).collect();
    let (reply, document) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    for name in names {
        let whole = document.compositions[0].tracks.iter().any(|t| t.name == name);
        assert!(whole || !naming(&reply, &name).is_empty(), "{name}: {reply}");
    }
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_plain_song_has_nothing_to_report() {
    let dir = scratch("plain");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0), (2_000, 1_000, 500)]);
    let (reply, _) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    assert_eq!(reply["notes"], json!([]), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Nothing of an empty track, or of one with only muted clips, is heard in the AAF.
#[test]
fn a_track_without_audio_in_the_file_is_not_called_heard_or_unmuted() {
    let dir = scratch("not-heard");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let mut silent = clips_of(&mut e)[0].clone();
    let s = e.session_mut();
    let soloed = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Synth"));
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Empty"));
    let all_muted = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("All muted"));
    silent.id = ClipId(s.alloc());
    silent.muted = true;
    for track in &mut s.tracks {
        track.mixer.solo = track.id == soloed;
        track.mixer.mute = track.kind == TrackKind::Audio;
        if track.id == all_muted {
            track.playlists[0].clips.push(silent.clone());
        }
    }
    let (reply, _) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    let told = |name: &str, reason: &str| naming(&reply, name).iter().any(|n| n.contains(reason));
    for reason in ["heard in the exported file", "exported unmuted"] {
        assert!(told("Voice", reason), "{reply}");
        for name in ["Empty", "All muted"] {
            assert!(!told(name, reason), "{name}: {reply}");
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The room tone's recording is not in the file; what Elastic Audio stretched is, as its stretched copy.
#[test]
fn a_recording_is_missing_only_when_none_of_it_is_in_the_file() {
    let dir = scratch("used-behind");
    let mut e = engine(ChannelFormat::Mono, &[(0, 4_800, 0)]);
    let clip = clips_of(&mut e)[0].id;
    let s = e.session_mut();
    let mut room = s.sources[0].clone();
    room.id = SourceId(s.alloc());
    room.name = "quiet room".into();
    s.room_tone = Some(soundcraft_model::RoomTone { source: room.id, offset: 0, length: 1_000, gain_db: 0.0 });
    s.sources.push(room);
    let sung = s.sources[0].name.clone();
    e.execute("track.elastic", &json!({"track": "Voice", "algorithm": "polyphonic"})).unwrap();
    e.execute("clip.elastic_properties", &json!({"clips": [clip.0], "ratio": 1.5})).unwrap();
    let (reply, _) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    assert!(!naming(&reply, "quiet room").is_empty(), "{reply}");
    assert!(naming(&reply, &sung).is_empty(), "{sung}: {reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// What a solo or a VCA silences here is heard in the AAF, whoever carries the button.
#[test]
fn tracks_silenced_from_elsewhere_are_named() {
    let dir = scratch("silenced");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let s = e.session_mut();
    let synth = s.add_track(TrackKind::Instrument, ChannelFormat::Stereo, Some("Synth"));
    let vca = s.add_track(TrackKind::Vca, ChannelFormat::Mono, Some("Band"));
    let set = |e: &mut Engine, id, change: fn(&mut soundcraft_model::Track)| change(e.session_mut().tracks.iter_mut().find(|t| t.id == id).unwrap());
    let voice = |e: &mut Engine, file: &str| {
        let (reply, _) = export(e, &dir.join(file), json!({"audio": "embedded"}));
        naming(&reply, "Voice").join("; ")
    };
    assert_eq!(voice(&mut e, "none.aaf"), "");
    set(&mut e, synth, |t| t.mixer.solo = true);
    assert!(voice(&mut e, "solo.aaf").contains("Solo"));
    set(&mut e, synth, |t| t.mixer.solo = false);
    // Soloing the only track that is exported leaves nothing to say.
    e.session_mut().tracks[0].mixer.solo = true;
    assert_eq!(voice(&mut e, "own.aaf"), "");
    let s = e.session_mut();
    s.tracks[0].mixer.solo = false;
    s.tracks[0].mixer.vca = Some(vca.0);
    assert!(!voice(&mut e, "vca.aaf").contains("unmuted"));
    set(&mut e, vca, |t| t.mixer.mute = true);
    assert!(voice(&mut e, "muted.aaf").contains("unmuted"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_tempo_change_is_named() {
    let dir = scratch("tempo");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    e.session_mut().tempo = soundcraft_model::soundcraft_time::TempoMap::new(97.0, 4, 4).unwrap();
    let (reply, _) = export(&mut e, &dir.join("a.aaf"), json!({"audio": "embedded"}));
    assert!(notes(&reply).contains("tempo map"), "{reply}");
    std::fs::remove_dir_all(dir).unwrap();
}

/// Audio that is only on another playlist or in the Clip List is why nothing came out, so the refusal says so.
#[test]
fn a_song_whose_audio_is_out_of_reach_says_where_it_is() {
    let dir = scratch("out-of-reach");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    let refusal = |e: &mut Engine| e.execute("file.export_aaf", &json!({"path": dir.join("a.aaf"), "audio": "embedded"})).unwrap_err().to_string();
    e.execute("track.playlist_new", &json!({"track": "Voice"})).unwrap();
    let hidden = refusal(&mut e);
    assert!(hidden.contains("active playlist") && hidden.contains("Voice"), "{hidden}");
    e.session_mut().tracks[0].playlists.iter_mut().for_each(|p| p.clips.clear());
    let unused = refusal(&mut e);
    assert!(unused.contains("on no track"), "{unused}");
    std::fs::remove_dir_all(dir).unwrap();
}
