#![allow(clippy::unwrap_used, clippy::indexing_slicing)]
//! The project files here are made by the tests, written from the format's schema; none was exported by another program.
use super::*;
use craft_audio::{AudioBuffer, BitDepth, EncodeFormat, EncodeOptions};
use std::{fs::File, io::Write};

/// A WAV of `seconds` that is `level` throughout.
fn wav(rate: u32, channels: usize, seconds: f64, level: f32) -> Vec<u8> {
    let frames = (f64::from(rate) * seconds) as usize;
    let options = EncodeOptions::new(EncodeFormat::Wav).with_bit_depth(BitDepth::Float32);
    craft_audio::encode(&AudioBuffer { sample_rate: rate, channels: vec![vec![level; frames]; channels] }, &options).unwrap()
}

struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    /// `Song.dawproject` with this `project.xml` and these files.
    fn new(xml: &str, files: &[(&str, &[u8])]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut zip = zip::ZipWriter::new(File::create(dir.path().join("Song.dawproject")).unwrap());
        let stored = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, bytes) in [("project.xml", xml.as_bytes())].iter().chain(files) {
            zip.start_file(*name, stored).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        Self { dir }
    }

    fn params(&self) -> Value {
        json!({"path": self.dir.path().join("Song.dawproject")})
    }

    fn import(&self, e: &mut Engine) -> Value {
        e.execute("file.import_dawproject", &self.params()).unwrap()
    }
}

fn xml(tracks: &str, lanes: &str, rest: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><Project version="1.0"><Application name="Test" version="1"/>
        <Transport><Tempo unit="bpm" value="120"/><TimeSignature numerator="3" denominator="4"/></Transport>
        <Structure>{tracks}</Structure><Arrangement><Lanes timeUnit="beats">{lanes}</Lanes>{rest}</Arrangement></Project>"#
    )
}

fn clip(time: f64, beats: f64, file: &str, more: &str) -> String {
    format!(
        r#"<Clip time="{time}" duration="{beats}" contentTimeUnit="seconds" {more}><Audio channels="1" duration="10" sampleRate="48000"><File path="{file}"/></Audio></Clip>"#
    )
}

fn lane(track: &str, clips: &str) -> String {
    format!(r#"<Lanes track="{track}"><Clips>{clips}</Clips></Lanes>"#)
}

fn empty() -> Engine {
    Engine::new(Session::new("Untitled", SampleRate::HZ_48000))
}

fn existing() -> Engine {
    let mut s = Session::new("Mine", SampleRate::HZ_48000);
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Vox"));
    Engine::new(s)
}

fn warnings(report: &Value) -> Vec<String> {
    report["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_owned()).collect()
}

const TRACKS: &str = r##"<Track contentType="tracks" id="f" name="Band" color="#102030"><Channel role="submix"><Volume unit="linear" value="0.5"/></Channel>
    <Track contentType="audio" id="v" name="Vox" color="#ff0000" comment="Take 3"><Channel audioChannels="1" solo="true"><Pan unit="normalized" value="0.25"/></Channel></Track>
    <Track contentType="audio" id="g" name="Gtr"><Channel audioChannels="2"><Mute value="true"/><Pan unit="normalized" value="0.75"/></Channel></Track></Track>
    <Track contentType="audio" id="m" name="Main"><Channel role="master"><Volume unit="linear" value="0.5"/></Channel></Track>"##;

fn band() -> Fixture {
    let lanes = lane("v", &clip(2.0, 4.0, "audio/v.wav", r#"name="Verse" playStart="1""#)) + &lane("g", &clip(0.0, 2.0, "audio/g.wav", ""));
    let markers = r##"<Markers><Marker time="6" name="Chorus" color="#00ff00"/></Markers>"##;
    Fixture::new(&xml(TRACKS, &lanes, markers), &[("audio/v.wav", &wav(44_100, 1, 10.0, 0.5)), ("audio/g.wav", &wav(44_100, 2, 10.0, 0.25))])
}

#[test]
fn a_new_session_takes_the_whole_song_in_one_undo_step() {
    let (f, mut e) = (band(), empty());
    let before = e.session().to_json().unwrap();
    let report = f.import(&mut e);
    let s = e.session();
    assert_eq!((s.name.as_str(), s.sample_rate.hz(), report["clips"].as_u64()), ("Song", 44_100, Some(2)));
    assert_eq!(warnings(&report), Vec::<String>::new());
    assert_eq!((s.tempo.tempos()[0].bpm, s.tempo.meters()[0].numerator), (120.0, 3));
    let kinds: Vec<_> = s.tracks.iter().map(|t| (t.name.as_str(), t.kind)).collect();
    assert_eq!(kinds, [("Band", TrackKind::Folder), ("Vox", TrackKind::Audio), ("Gtr", TrackKind::Audio), ("Main", TrackKind::Master)]);
    let (band, vox, gtr, main) = (&s.tracks[0], &s.tracks[1], &s.tracks[2], &s.tracks[3]);
    // The folder sums its tracks, at its own level.
    assert!(matches!(band.mixer.input, Route::Bus(_)) && vox.mixer.output == band.mixer.input && gtr.mixer.output == band.mixer.input);
    assert_eq!((vox.folder, gtr.folder, main.folder), (Some(band.id), Some(band.id), None));
    assert!((band.mixer.volume_db + 6.02).abs() < 0.01 && (main.mixer.volume_db + 6.02).abs() < 0.01);
    assert_eq!((vox.format, vox.mixer.pan.as_slice(), vox.mixer.solo, vox.mixer.mute), (ChannelFormat::Mono, &[-0.5][..], true, false));
    assert_eq!((gtr.format, gtr.mixer.pan.as_slice(), gtr.mixer.mute), (ChannelFormat::Stereo, &[0.0, 1.0][..], true));
    assert_eq!((vox.color, vox.comments.as_str(), band.color), ([255, 0, 0], "Take 3", [16, 32, 48]));
    let c = &vox.clips()[0];
    assert_eq!((c.name.as_str(), c.start, c.length, c.source_offset()), ("Verse", 44_100, 88_200, 44_100));
    assert_eq!((s.markers[0].name.as_str(), s.markers[0].start, s.markers[0].color), ("Chorus", 132_300, Some([0, 255, 0])));
    assert!(s.sources.iter().all(|x| x.unsaved && x.frames == 441_000));
    e.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(e.session().to_json().unwrap(), before);
}

#[test]
fn a_session_with_tracks_keeps_its_tempo_mix_and_names() {
    let (f, mut e) = (band(), existing());
    let tempo = e.session().tempo.clone();
    let report = f.import(&mut e);
    let s = e.session();
    assert_eq!((s.name.as_str(), s.sample_rate.hz(), s.tempo == tempo), ("Mine", 48_000, true));
    let names: Vec<_> = s.tracks.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(names, ["Vox", "Band", "Vox 1", "Gtr"]);
    assert!(s.tracks.iter().all(|t| !t.mixer.solo));
    // At the same place in time, from the same place in the file.
    let c = &s.tracks[2].clips()[0];
    assert_eq!((c.start, c.length, c.source_offset()), (48_000, 96_000, 48_000));
    let told = warnings(&report).join("\n");
    for what in ["main fader", "keeps its own tempo", "Solo is not taken over", "Converted to the session's sample rate: audio/v.wav from 44100 Hz"] {
        assert!(told.contains(what), "{what} in {told}");
    }
}

#[test]
fn the_preview_lists_the_song_and_changes_nothing() {
    let (f, mut e) = (band(), empty());
    let before = e.session().to_json().unwrap();
    let p = e.execute("file.preview_dawproject", &f.params()).unwrap();
    assert_eq!((p["name"].as_str(), p["application"].as_str(), p["sample_rate"].as_u64()), (Some("Song"), Some("Test 1"), Some(44_100)));
    assert_eq!((p["tempo"].as_f64(), p["markers"].as_u64(), p["files"].as_u64()), (Some(120.0), Some(1), Some(2)));
    assert_eq!(p["tracks"][1], json!({"index": 1, "name": "Vox", "kind": "audio", "folder": 0, "clips": 1}));
    assert_eq!(e.session().to_json().unwrap(), before);
}

#[test]
fn chosen_tracks_come_without_the_folder_that_was_not_chosen() {
    let (f, mut e) = (band(), empty());
    let mut params = f.params();
    (params["selected"], params["markers"]) = (json!([2]), json!(false));
    e.execute("file.import_dawproject", &params).unwrap();
    let s = e.session();
    assert_eq!((s.tracks.len(), s.sources.len(), s.markers.len()), (1, 1, 0));
    assert_eq!((s.tracks[0].name.as_str(), s.tracks[0].folder, &s.tracks[0].mixer.output), ("Gtr", None, &Route::Main));
    for wrong in [json!([9]), json!([]), json!("all")] {
        params["selected"] = wrong;
        assert!(e.execute("file.import_dawproject", &params).is_err());
    }
}

/// What it plays: two clips that cross fade, and one with a gain line.
#[test]
fn the_import_plays_at_the_levels_the_file_gives() {
    let track = r#"<Track contentType="audio" id="v" name="Vox"><Channel audioChannels="1"/></Track>"#;
    let gain = r#"<Points unit="linear"><Target expression="gain"/><RealPoint time="0" value="1"/><RealPoint time="1" value="0.5"/></Points>"#;
    let last = format!(
        r#"<Clip time="8" duration="4" contentTimeUnit="seconds"><Lanes>{gain}<Audio channels="1" duration="10" sampleRate="48000"><File path="a.wav"/></Audio></Lanes></Clip>"#
    );
    let clips = clip(0.0, 4.0, "a.wav", r#"fadeTimeUnit="beats" fadeOutTime="1""#)
        + &clip(4.0, 2.0, "a.wav", r#"fadeTimeUnit="beats" fadeInTime="-1" playStart="1""#)
        + &last;
    let f = Fixture::new(&xml(track, &lane("v", &clips), ""), &[("a.wav", &wav(48_000, 1, 10.0, 0.5))]);
    let mut e = empty();
    f.import(&mut e);
    let s = e.session();
    let t = &s.tracks[0];
    let places: Vec<_> = t.clips().iter().map(|c| (c.start, c.length, c.source_offset(), c.fade_in.len, c.fade_out.len)).collect();
    assert_eq!(places, [(0, 96_000, 0, 0, 24_000), (72_000, 72_000, 24_000, 24_000, 0), (192_000, 96_000, 0, 0, 0)]);
    let out = soundcraft_mix::render_clips(s, t.id, soundcraft_time::Range { start: 0, end: 300_000 });
    let at = |i: usize| out[0][i];
    assert!((at(1000) - 0.5).abs() < 1e-3 && (at(130_000) - 0.5).abs() < 1e-3, "{} {}", at(1000), at(130_000));
    // Halfway the crossfade both play at equal power.
    assert!((at(84_000) - 0.5 * 2f32.sqrt()).abs() < 0.01, "{}", at(84_000));
    assert!(at(160_000) == 0.0 && at(295_000) == 0.0);
    assert!((at(200_000) - 0.5).abs() < 1e-3 && (at(280_000) - 0.25).abs() < 1e-3, "{} {}", at(200_000), at(280_000));
}

#[test]
fn missing_and_damaged_audio_is_named_and_the_rest_comes_in() {
    let track = r#"<Track contentType="audio" id="v" name="Vox"/>"#;
    let clips = clip(0.0, 2.0, "good.wav", "") + &clip(2.0, 2.0, "gone.wav", "") + &clip(4.0, 2.0, "bad.wav", "");
    let f = Fixture::new(&xml(track, &lane("v", &clips), ""), &[("good.wav", &wav(48_000, 1, 10.0, 0.5)), ("bad.wav", b"RIFF and no more")]);
    let mut e = empty();
    let report = f.import(&mut e);
    assert_eq!(e.session().tracks[0].clips().len(), 1);
    let told = warnings(&report).join("\n");
    assert!(told.contains("gone.wav (not in the project file)") && told.contains("bad.wav"), "{told}");
}

#[test]
fn a_clip_past_the_time_limit_is_named_and_the_rest_comes_in() {
    let clips = clip(0.0, 2.0, "a.wav", r#"name="Here""#) + &clip(5e7, 2.0, "a.wav", r#"name="Far""#);
    let f = Fixture::new(&xml(r#"<Track contentType="audio" id="v" name="Vox"/>"#, &lane("v", &clips), ""), &[("a.wav", &wav(48_000, 1, 10.0, 0.5))]);
    let mut e = empty();
    let report = f.import(&mut e);
    assert_eq!(e.session().tracks[0].clips().len(), 1);
    assert_eq!(warnings(&report), ["Left out: Clips that end past the session's time limit: Far"]);
}

/// Opened by its name alone, a project is in the current folder, and what it names there is beside it.
#[test]
fn a_project_opened_by_its_name_alone_knows_what_is_beside_it() {
    let f = band();
    let mut p = Project::open(&f.dir.path().join("Song.dawproject").to_string_lossy()).unwrap();
    // The tests run in the folder of this crate.
    p.folder = PathBuf::new();
    let file = |path: &str| SongFile { path: path.into(), external: true };
    assert!(!p.is_outside(&file("Cargo.toml")) && p.is_outside(&file("../dsp/Cargo.toml")));
}

/// Audio that a project keeps beside it is found there, and only inside the folders an agent was given.
#[test]
fn audio_beside_the_project_is_read_within_the_allowed_folders() {
    let external = |path: &str| {
        let audio = format!(r#"<Audio channels="1" duration="10" sampleRate="48000"><File path="{path}" external="true"/></Audio>"#);
        let clips = format!(r#"<Clip time="0" duration="2" contentTimeUnit="seconds">{audio}</Clip>"#);
        Fixture::new(&xml(r#"<Track contentType="audio" id="v" name="Vox"/>"#, &lane("v", &clips), ""), &[])
    };
    let f = external("Audio/a.wav");
    std::fs::create_dir(f.dir.path().join("Audio")).unwrap();
    std::fs::write(f.dir.path().join("Audio/a.wav"), wav(48_000, 1, 10.0, 0.5)).unwrap();
    let mut e = empty();
    assert!(warnings(&f.import(&mut e)).is_empty());
    assert_eq!(e.session().tracks[0].clips().len(), 1);

    let outside = tempfile::tempdir().unwrap();
    let secret = outside.path().join("a.wav");
    std::fs::write(&secret, wav(48_000, 1, 10.0, 0.5)).unwrap();
    let f = external(&secret.to_string_lossy().replace('\\', "/"));
    let roots = crate::file_access::AutomationRoots::new(&[f.dir.path()], &[]).unwrap();
    let mut e = empty();
    let report = crate::file_access::confine(roots.as_ref(), || f.import(&mut e));
    assert!(e.session().sources.is_empty() && warnings(&report).join("\n").contains("a.wav ("), "{report}");
    // Without such folders it comes in, and is named: whoever made the project may not know what is on this computer.
    let told = warnings(&f.import(&mut empty())).join("\n");
    assert!(told.contains(&format!("{OUTSIDE}: ")) && told.contains("a.wav"), "{told}");
    // Nor does it tell whether the file is there.
    std::fs::remove_file(&secret).unwrap();
    assert_eq!(crate::file_access::confine(roots.as_ref(), || f.import(&mut empty()))["warnings"], report["warnings"]);
}

#[test]
fn other_files_are_refused_and_change_nothing() {
    let f = band();
    let mut e = existing();
    let before = e.session().to_json().unwrap();
    let path = f.dir.path().join("Song.dawproject");
    let whole = std::fs::read(&path).unwrap();
    for bytes in [&b"not a zip"[..], &[], &whole[..whole.len() / 2]] {
        std::fs::write(&path, bytes).unwrap();
        assert!(e.execute("file.import_dawproject", &f.params()).is_err());
        assert!(e.execute("file.preview_dawproject", &f.params()).is_err());
    }
    std::fs::write(&path, &whole).unwrap();
    e.transport.playing = true;
    assert!(e.execute("file.import_dawproject", &f.params()).is_err(), "not while playing");
    e.transport.playing = false;
    assert_eq!(e.session().to_json().unwrap(), before);
}

#[test]
fn clips_that_overlap_without_a_fade_are_cut_at_the_next_one() {
    let clips = clip(0.0, 4.0, "a.wav", "") + &clip(2.0, 4.0, "a.wav", "");
    let f = Fixture::new(&xml(r#"<Track contentType="audio" id="v" name="Vox"/>"#, &lane("v", &clips), ""), &[("a.wav", &wav(48_000, 1, 10.0, 0.5))]);
    let mut e = empty();
    let report = f.import(&mut e);
    let places: Vec<_> = e.session().tracks[0].clips().iter().map(|c| (c.start, c.length)).collect();
    assert_eq!(places, [(0, 48_000), (48_000, 96_000)]);
    assert!(warnings(&report)[0].starts_with("Clips that lie under another one"), "{report}");
}

/// What goes on of a clip after the one over it stays where it is under a shorter third clip.
#[test]
fn the_rest_of_a_cut_clip_stays_until_a_clip_reaches_it() {
    let places = |third: &str| {
        let clips = clip(0.0, 20.0, "a.wav", "") + &clip(4.0, 12.0, "a.wav", "") + third;
        let f = Fixture::new(&xml(VOX, &lane("v", &clips), ""), &[("a.wav", &wav(48_000, 1, 10.0, 0.5))]);
        let mut e = empty();
        f.import(&mut e);
        e.session().tracks[0].clips().iter().map(|c| (c.start / 48_000, c.end() / 48_000, c.source_offset() / 48_000)).collect::<Vec<_>>()
    };
    assert_eq!(places(&clip(6.0, 2.0, "a.wav", "")), [(0, 2, 0), (2, 3, 0), (3, 4, 0), (4, 8, 2), (8, 10, 8)]);
    assert_eq!(places(&clip(6.0, 12.0, "a.wav", "")), [(0, 2, 0), (2, 3, 0), (3, 9, 0), (9, 10, 9)]);
}

/// The room a session has left counts at its own sample rate.
#[test]
fn a_file_at_a_higher_rate_needs_the_room_it_takes_here() {
    let f = Fixture::new(&xml(VOX, &lane("v", &clip(0.0, 2.0, "a.wav", "")), ""), &[("a.wav", &wav(96_000, 1, 1.0, 0.5))]);
    let read = |room: u64| DawprojectRead::new(Target { room, ..Target::of(&existing()) }, &f.params(), &|| false);
    let whole = read(60_000).unwrap();
    assert_eq!((whole.audio.len(), whole.audio[0].2.buffer.frames()), (1, 48_000));
    assert!(read(40_000).is_err());
}

#[test]
fn a_gain_line_starts_and_ends_with_its_clip() {
    assert_eq!(gain_line(&[(-1.0, -10.0), (1.0, 0.0), (1.0, 6.0)], 10), [(0, -5.0), (10, 0.0), (11, 6.0)]);
    let cut = |mut line: Vec<(i64, f32)>, length| {
        cut_line(&mut line, length);
        line
    };
    assert_eq!(cut(vec![(0, 0.0), (10, -10.0)], 5), [(0, 0.0), (5, -5.0)]);
    assert_eq!(cut(vec![(0, 0.0), (5, -5.0), (10, -10.0)], 5), [(0, 0.0), (5, -5.0)]);
    assert_eq!(cut(vec![(20, -3.0)], 5), [(0, -3.0)]);
}

/// An app reads the song on a thread of its own, and the import then places it without opening the file again.
#[test]
fn a_song_read_ahead_is_placed_without_its_file() {
    let (f, mut e) = (band(), existing());
    let read = |e: &Engine, stop: bool| {
        let (target, params) = (Target::of(e), f.params());
        std::thread::spawn(move || DawprojectRead::new(target, &params, &|| stop)).join().unwrap()
    };
    assert!(read(&e, true).is_err());
    let (first, second) = (read(&e, false).unwrap(), read(&e, false).unwrap());
    std::fs::remove_file(f.dir.path().join("Song.dawproject")).unwrap();
    assert!(!first.fits(&empty()) && first.fits(&e));
    e.offer_dawproject(first);
    f.import(&mut e);
    assert_eq!(e.session().tracks.len(), 4);
    e.offer_dawproject(second);
    e.drop_offered_imports();
    assert!(e.execute("file.import_dawproject", &f.params()).is_err(), "it reads the file, which is gone");
}

/// A crossfade between two clips doesn't save them from a third that starts without one. It goes on after the third.
#[test]
fn a_clip_without_a_fade_cuts_every_clip_under_it() {
    let pair =
        clip(0.0, 10.0, "a.wav", r#"fadeTimeUnit="beats" fadeOutTime="5""#) + &clip(5.0, 10.0, "a.wav", r#"fadeTimeUnit="beats" fadeInTime="5""#);
    let render = |clips: &str| {
        let f = Fixture::new(&xml(VOX, &lane("v", clips), ""), &[("a.wav", &wav(48_000, 1, 10.0, 0.5))]);
        let mut e = empty();
        f.import(&mut e);
        let s = e.session();
        let places: Vec<_> = s.tracks[0].clips().iter().map(|c| (c.start, c.end())).collect();
        (places, soundcraft_mix::render_clips(s, s.tracks[0].id, soundcraft_time::Range { start: 0, end: 384_000 }).swap_remove(0))
    };
    let (places, cut) = render(&(pair.clone() + &clip(6.0, 2.0, "a.wav", "")));
    assert_eq!(places, [(0, 144_000), (120_000, 144_000), (144_000, 192_000), (192_000, 240_000), (192_000, 360_000)]);
    let (_, whole) = render(&pair);
    let outside = |i: &usize| !(144_000..192_000).contains(i);
    let most = (0..384_000).filter(outside).map(|i| (whole[i] - cut[i]).abs()).fold(0.0, f32::max);
    assert!(most < 0.006, "{most}");
    assert!((cut[170_000] - 0.5).abs() < 1e-3);
}

/// A file whose header is good and whose audio isn't costs its own clips, not the song.
#[test]
fn audio_that_turns_out_damaged_is_named_and_the_rest_comes_in() {
    let noise: Vec<f32> = (0..96_000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 16) as f32 / 65_536.0 - 0.5).collect();
    let options = EncodeOptions::new(EncodeFormat::Flac).with_bit_depth(BitDepth::Int16);
    let mut flac = craft_audio::encode(&AudioBuffer { sample_rate: 48_000, channels: vec![noise] }, &options).unwrap();
    let (half, whole) = (flac.len() / 2, flac.len());
    let mut worn = flac.clone();
    worn[half..whole - whole / 4].fill(0);
    flac.truncate(200);
    assert!(craft_audio::probe(&flac, Some("flac")).is_ok_and(|i| i.frames == 96_000), "its header is still good");
    let lanes = lane("v", &(clip(0.0, 2.0, "bad.flac", "") + &clip(4.0, 2.0, "worn.flac", "")));
    let f = Fixture::new(&xml(r#"<Track contentType="audio" id="v" name="Vox"/>"#, &lanes, ""), &[("bad.flac", &flac), ("worn.flac", &worn)]);
    let mut e = empty();
    let report = f.import(&mut e);
    assert_eq!(e.session().tracks[0].clips().len(), 1);
    assert!(warnings(&report)[0].starts_with("Audio files that can't be read, with their clips: bad.flac"), "{report}");
    assert_eq!(warnings(&report)[1], "Damaged audio files, silent where the audio is lost: worn.flac");
}

#[test]
fn endless_clips_over_each_other_are_refused() {
    let clips = clip(0.0, 4.0, "a.wav", r#"fadeTimeUnit="beats" fadeInTime="4""#).repeat(5_000);
    let f = Fixture::new(&xml(r#"<Track contentType="audio" id="v" name="Vox"/>"#, &lane("v", &clips), ""), &[("a.wav", &wav(48_000, 1, 2.0, 0.5))]);
    let mut e = empty();
    let why = e.execute("file.import_dawproject", &f.params()).unwrap_err().to_string();
    assert!(why.contains("over each other") && e.session().tracks.is_empty(), "{why}");
}

const VOX: &str = r#"<Track contentType="audio" id="v" name="Vox"/>"#;

/// Start, length and place in the file of the clips that `clips` become, and whether each is muted.
fn placed(clips: &str) -> Vec<(i64, i64, i64, bool)> {
    let f = Fixture::new(&xml(VOX, &lane("v", clips), ""), &[("a.wav", &wav(48_000, 1, 10.0, 0.5))]);
    let mut e = empty();
    f.import(&mut e);
    e.session().tracks[0].clips().iter().map(|c| (c.start, c.length, c.source_offset(), c.muted)).collect()
}

#[test]
fn a_clip_plays_on_where_the_one_over_it_ends() {
    let long = clip(0.0, 16.0, "a.wav", "");
    // Two over it, which also lie over each other.
    let over = clip(4.0, 4.0, "a.wav", "") + &clip(6.0, 4.0, "a.wav", "");
    assert_eq!(
        placed(&(long.clone() + &over)),
        [(0, 96_000, 0, false), (96_000, 48_000, 0, false), (144_000, 96_000, 0, false), (240_000, 144_000, 240_000, false)]
    );
    // A muted one is silent: the one under it is heard.
    assert_eq!(placed(&(long + &clip(4.0, 4.0, "a.wav", r#"enable="false""#))), [(0, 384_000, 0, false), (96_000, 96_000, 0, true)]);
}

#[test]
fn a_track_that_is_not_loaded_comes_in_inactive() {
    let tracks = r#"<Track contentType="audio" id="v" name="Old" loaded="false"/><Track contentType="audio" id="w" name="Vox" loaded="true"/>"#;
    let f = Fixture::new(&xml(tracks, "", ""), &[]);
    let mut e = empty();
    f.import(&mut e);
    assert_eq!(e.session().tracks.iter().map(|t| t.inactive).collect::<Vec<_>>(), [true, false]);
}

/// A loop under long fades sounds as one clip with the same fades does.
#[test]
fn a_fade_over_a_loop_sounds_as_it_does_over_one_clip() {
    let render = |clips: &str| {
        let f = Fixture::new(&xml(VOX, &lane("v", clips), ""), &[("a.wav", &wav(48_000, 1, 10.0, 0.5))]);
        let mut e = empty();
        f.import(&mut e);
        let s = e.session();
        soundcraft_mix::render_clips(s, s.tracks[0].id, soundcraft_time::Range { start: 0, end: 384_000 })
    };
    let fades = r#"fadeTimeUnit="beats" fadeInTime="5" fadeOutTime="7""#;
    let whole = render(&clip(0.0, 16.0, "a.wav", fades));
    let looped =
        render(&format!(r#"<Clip time="0" duration="16" loopStart="0" loopEnd="2" {fades}><Clips>{}</Clips></Clip>"#, clip(0.0, 2.0, "a.wav", "")));
    let most = whole[0].iter().zip(&looped[0]).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
    assert!(most < 0.005 && whole[0][200_000] > 0.49, "{most}");
}

/// The passes of a loop lie over another clip, under it, and fade into it as one clip does.
#[test]
fn a_loop_and_other_clips_lie_over_each_other_as_plain_clips_do() {
    let files = [("a.wav", wav(48_000, 1, 10.0, 0.5)), ("b.wav", wav(48_000, 1, 10.0, 0.25))];
    let files: Vec<_> = files.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    let render = |clips: &str| {
        let f = Fixture::new(&xml(VOX, &lane("v", clips), ""), &files);
        let mut e = empty();
        f.import(&mut e);
        let s = e.session();
        soundcraft_mix::render_clips(s, s.tracks[0].id, soundcraft_time::Range { start: 0, end: 480_000 }).swap_remove(0)
    };
    // Passes of half a second.
    let looped = |time: f64, beats: f64, file: &str, more: &str| {
        let inner = clip(0.0, 1.0, file, "");
        format!(r#"<Clip time="{time}" duration="{beats}" loopStart="0" loopEnd="1" fadeTimeUnit="beats" {more}><Clips>{inner}</Clips></Clip>"#)
    };
    let plain = |time: f64, beats: f64, file: &str, more: &str| clip(time, beats, file, &format!(r#"fadeTimeUnit="beats" {more}"#));
    let (fade_in, fade_out) = (r#"fadeInTime="3""#, r#"fadeOutTime="3""#);
    for (what, got, wanted) in [
        (
            "a clip over a loop",
            looped(0.0, 16.0, "a.wav", "") + &plain(5.0, 7.0, "b.wav", ""),
            plain(0.0, 16.0, "a.wav", "") + &plain(5.0, 7.0, "b.wav", ""),
        ),
        (
            "a loop over a clip",
            plain(0.0, 16.0, "a.wav", "") + &looped(5.0, 7.0, "b.wav", ""),
            plain(0.0, 16.0, "a.wav", "") + &plain(5.0, 7.0, "b.wav", ""),
        ),
        (
            "a loop fading into a clip",
            looped(0.0, 8.0, "a.wav", fade_out) + &plain(5.0, 11.0, "b.wav", fade_in),
            plain(0.0, 8.0, "a.wav", fade_out) + &plain(5.0, 11.0, "b.wav", fade_in),
        ),
        (
            "a clip fading into a loop",
            plain(0.0, 8.0, "a.wav", fade_out) + &looped(5.0, 11.0, "b.wav", fade_in),
            plain(0.0, 8.0, "a.wav", fade_out) + &plain(5.0, 11.0, "b.wav", fade_in),
        ),
    ] {
        let (got, wanted) = (render(&got), render(&wanted));
        let (at, off) =
            got.iter().zip(&wanted).map(|(a, b)| (a - b).abs()).enumerate().fold((0, 0.0), |most, (i, d)| if d > most.1 { (i, d) } else { most });
        assert!(off < 0.006, "{what}: {} at sample {at}, not {}", got[at], wanted[at]);
    }
}

#[test]
fn a_track_comes_out_where_its_channel_goes() {
    let tracks = r#"<Track contentType="tracks" id="f" name="Group"><Channel role="submix" id="cf" destination="cm"/>
        <Track contentType="audio" id="b" name="In"><Channel id="cb" destination="cm"/></Track></Track>
        <Track contentType="audio" id="c" name="Out"><Channel id="cc" destination="cf"/></Track>
        <Track contentType="audio" id="m" name="Main"><Channel role="master" id="cm"/></Track>"#;
    let f = Fixture::new(&xml(tracks, "", ""), &[]);
    let mut e = empty();
    f.import(&mut e);
    let t = &e.session().tracks;
    assert_eq!((&t[1].mixer.output, t[1].folder), (&Route::Main, Some(t[0].id)));
    assert_eq!((&t[2].mixer.output, t[2].folder), (&t[0].mixer.input, None));
    // Without the folder, the track goes where the folder would have.
    let (mut e, mut params) = (empty(), f.params());
    params["selected"] = json!([2]);
    e.execute("file.import_dawproject", &params).unwrap();
    assert_eq!(e.session().tracks[0].mixer.output, Route::Main);
}

#[test]
fn a_channel_reaches_its_folder_past_any_number_of_folders_left_out() {
    const N: usize = 1_500;
    let past: String = (0..N)
        .map(|i| {
            let to = if i + 1 < N { format!("c{}", i + 1) } else { "cg".into() };
            format!(r#"<Track contentType="tracks" id="f{i}" name="F{i}"><Channel role="submix" id="c{i}" destination="{to}"/></Track>"#)
        })
        .collect();
    let tracks = format!(
        r#"{past}<Track contentType="tracks" id="g" name="Group"><Channel role="submix" id="cg" destination="cm"/></Track>
        <Track contentType="audio" id="a" name="Vox"><Channel id="ca" destination="c0"/></Track>
        <Track contentType="audio" id="m" name="Main"><Channel role="master" id="cm"/></Track>"#
    );
    let f = Fixture::new(&xml(&tracks, "", ""), &[]);
    let (mut e, mut params) = (empty(), f.params());
    params["selected"] = json!([N, N + 1]);
    e.execute("file.import_dawproject", &params).unwrap();
    let t = &e.session().tracks;
    assert_eq!((t[1].name.as_str(), &t[1].mixer.output), ("Vox", &t[0].mixer.input));
}

#[test]
fn a_song_larger_than_the_session_has_room_for_is_refused() {
    let f = band();
    let _limit = crate::io::SessionAudioLimit::set(1_000_000);
    let mut e = empty();
    let why = e.execute("file.import_dawproject", &f.params()).unwrap_err().to_string();
    assert!(why.contains("too large to hold in memory") && e.session().tracks.is_empty(), "{why}");
}
