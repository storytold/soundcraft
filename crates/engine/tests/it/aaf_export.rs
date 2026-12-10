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
    for expected in ["extra tracks", "Muted clips were left out: take 2", "Time-stretched clips were rendered", "Mixer settings"] {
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
    let (second, _) = export(&mut e, &path, json!({"replace": true}));
    assert_ne!(first["audio_files"], second["audio_files"]);
    // The earlier export's audio is kept, and the reply says so.
    assert!(!notes(&first).contains("already held files"), "{first}");
    assert!(notes(&second).contains("already held files"), "{second}");
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn nothing_to_export_says_why_the_clips_were_left_out() {
    let dir = scratch("nothing");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    clips_of(&mut e)[0].muted = true;
    let err = e.execute("file.export_aaf", &json!({"path": dir.join("n.aaf")})).unwrap_err().to_string();
    assert!(err.contains("nothing to export") && err.contains("Muted clips were left out"), "{err}");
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
    // AAF has 64-bit positions and takes it.
    let (reply, document) = export(&mut e, &dir.join("long.aaf"), json!({"audio": "embedded"}));
    assert_eq!(positions(&document, 0), [(3_000_000_000, 1_000, 0)], "{reply}");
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

#[test]
fn a_failed_export_takes_its_new_audio_folder_away() {
    let dir = scratch("failed");
    let mut e = engine(ChannelFormat::Mono, &[(0, 1_000, 0)]);
    // A folder where the AAF should go: the audio is written, then writing the AAF fails.
    let path = dir.join("x.aaf");
    std::fs::create_dir(&path).unwrap();
    let failed = e.execute("file.export_aaf", &json!({"path": path, "replace": true}));
    assert!(failed.is_err(), "{failed:?}");
    assert!(!dir.join("x Audio Files").exists());
    std::fs::remove_dir_all(dir).unwrap();
}
