//! Video (picture) commands: Video track online/offline, picture offset, the movie list.
//!
//! Movies are imported with `file.import_video`; the session only references them
//! (`Session::videos`). Decoding happens in the UI (`soundcraft-video`), never in the engine.
use super::{CommandSpec, always, bad, position_param, track_param};
use soundcraft_time::MAX_POSITION;

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{ClipContent, TrackKind};

/// `edit.flags` key set while the Video track is offline (online is the default).
pub const OFFLINE_FLAG: &str = "video.offline";

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(noundo "video.online", "Video Track Online", ["Options"], None, "{value?: bool} (toggles when omitted) — when offline the Video window and the Video track stop decoding pictures", always, |e, p| {
            let s = e.session_mut();
            let online = p.get("value").and_then(Value::as_bool).unwrap_or(s.edit.flag(OFFLINE_FLAG));
            s.edit.set_flag(OFFLINE_FLAG, !online);
            Ok(json!({"value": online}))
        }),
        cmd!(
            "video.offset",
            "Set Video Start",
            [],
            None,
            "{track?: video track (default: the first), at: position} — moves the track's video clips so the picture starts at `at` (e.g. '01:00:00:00')",
            always,
            offset
        ),
        cmd!(query "video.list", "Movies", [], None, "{} — lists session movies with media details, clip counts, `file_found`, and any recorded `offline` reason. \
             The top-level `online` flag reports the Video Track Online setting.", always, |e, _| {
            let s = e.session();
            let rows: Vec<Value> = s
                .videos
                .iter()
                .map(|v| {
                    let clips = s.tracks.iter().flat_map(|t| t.clips()).filter(|c| c.video_source() == Some(v.id)).count();
                    json!({"id": v.id, "name": v.name, "path": v.path, "width": v.width, "height": v.height, "frame_rate": v.frame_rate,
                        "duration": v.duration, "codec": v.codec, "clips": clips,
                        "file_found": v.offline.is_none() && crate::io::file_found(&v.path), "offline": v.offline})
                })
                .collect();
            Ok(json!({"videos": rows, "online": !s.edit.flag(OFFLINE_FLAG)}))
        }),
    ]
}

fn offset(e: &mut Engine, p: &Value) -> Result<Value> {
    let at = position_param(e, "video.offset", p, "at")?.ok_or_else(|| bad("video.offset", "`at` required"))?.max(0);
    let track = match track_param(e, "video.offset", p, "track")? {
        Some(t) => t,
        None => e
            .session()
            .tracks
            .iter()
            .find(|t| t.kind == TrackKind::Video)
            .map(|t| t.id)
            .ok_or_else(|| bad("video.offset", "the session has no Video track"))?,
    };
    let s = e.session_mut();
    let tr = s.track_mut(track).ok_or_else(|| bad("video.offset", "no such track"))?;
    if tr.kind != TrackKind::Video {
        return Err(bad("video.offset", format!("`{}` is not a Video track", tr.name)));
    }
    let Some(pl) = tr.playlist_mut() else { return Err(bad("video.offset", "the track has no playlist")) };
    let first = pl.clips.iter().filter(|c| matches!(c.content, ClipContent::Video { .. })).map(|c| c.start).min();
    let Some(first) = first else { return Err(bad("video.offset", "the Video track has no clips")) };
    let delta = at.saturating_sub(first);
    for c in &mut pl.clips {
        c.start = c.start.saturating_add(delta).clamp(0, MAX_POSITION);
    }
    pl.sort();
    Ok(json!({"track": track, "start": at, "moved_by": delta}))
}

#[cfg(test)]
mod tests {
    use crate::Engine;
    use serde_json::json;
    use soundcraft_model::{ChannelFormat, Clip, ClipContent, SourceId, TrackKind, VideoSource};

    fn video_engine() -> (Engine, soundcraft_model::TrackId) {
        let mut e = Engine::default();
        let s = e.session_mut();
        let t = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
        let vid = SourceId(s.alloc());
        s.videos.push(VideoSource {
            id: vid,
            name: "m.mov".into(),
            path: "/nonexistent/m.mov".into(),
            width: 64,
            height: 48,
            frame_rate: 24.0,
            duration: 2.0,
            codec: "h264".into(),
            offline: None,
        });
        let c = s.new_clip_id();
        crate::edit::place_clip(s, t, Clip::video(c, "m", vid, 0, 1000, 96_000));
        (e, t)
    }

    #[test]
    fn offset_moves_the_picture_and_undoes() {
        let (mut e, t) = video_engine();
        e.execute("video.offset", &json!({"at": 48_000})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips()[0].start, 48_000);
        e.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(e.session().track(t).unwrap().clips()[0].start, 1000);
        assert!(e.execute("video.offset", &json!({})).is_err());
        let a = e.session_mut().add_track(TrackKind::Audio, ChannelFormat::Mono, Some("A"));
        assert!(e.execute("video.offset", &json!({"track": a.0, "at": 0})).is_err());
        assert!(e.execute("video.offset", &json!({"at": i64::MAX})).is_ok());
    }

    #[test]
    fn online_toggles_and_list_reports_missing_files() {
        let (mut e, _) = video_engine();
        assert_eq!(e.execute("video.online", &json!({})).unwrap()["value"], false);
        assert_eq!(e.execute("video.online", &json!({})).unwrap()["value"], true);
        assert_eq!(e.execute("video.online", &json!({"value": false})).unwrap()["value"], false);
        let l = e.execute("video.list", &json!({})).unwrap();
        assert_eq!(l["online"], false);
        assert_eq!(l["videos"][0]["file_found"], false);
        assert_eq!(l["videos"][0]["clips"], 1);
    }

    #[test]
    fn video_clips_are_silent_in_the_mix() {
        let (mut e, t) = video_engine();
        assert!(matches!(e.session().track(t).unwrap().clips()[0].content, ClipContent::Video { .. }));
        e.session_mut().add_track(TrackKind::Master, ChannelFormat::Stereo, None);
        let dir = std::env::temp_dir().join(format!("sc-video-bounce-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("mix.wav");
        e.execute("file.bounce_mix", &json!({"path": out.to_string_lossy(), "start": 0, "end": 96_000, "dither": false})).unwrap();
        let (_, buf) = craft_audio::decode(&std::fs::read(&out).unwrap(), Some("wav")).unwrap();
        assert!(buf.channels.iter().flatten().all(|x| *x == 0.0));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn matroska_video_import_preserves_audio_and_reopens_picture() {
        let dir = std::env::temp_dir().join(format!("sc-matroska-video-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("picture.mkv");
        std::fs::write(&path, soundcraft_video::synth::h264_mkv(20_000_000, Some(20_000_000)).unwrap()).unwrap();

        let mut engine = Engine::default();
        let at = 4800;
        let result = engine.execute("file.import_video", &json!({"path": path.to_string_lossy(), "at": at})).unwrap();
        assert!(result["video"].is_object() && result["audio"].is_object(), "{result}");
        assert_eq!(engine.session().tracks.len(), 2);
        for track in &engine.session().tracks {
            let clip = &track.clips()[0];
            assert_eq!((clip.start, clip.length), (at, 5760));
        }

        let session = dir.join("picture.scraft");
        engine.execute("session.save_as", &json!({"path": session.to_string_lossy()})).unwrap();
        let mut reopened = Engine::default();
        assert!(crate::io::open_session(&mut reopened, &session).unwrap().is_empty());
        let videos = &reopened.session().videos;
        assert_eq!(videos, &engine.session().videos);
        let source = std::sync::Arc::new(std::fs::File::open(&videos[0].path).unwrap());
        let mut movie = soundcraft_video::Movie::open_source(source).unwrap();
        assert_eq!(movie.frame_at(0.081).unwrap().index, 2);

        let staggered = soundcraft_video::synth::h264_mkv(0, Some(20_000_000)).unwrap();
        let mut audio_only = Engine::default();
        let result = crate::io::import_video_bytes(&mut audio_only, &path.to_string_lossy(), staggered, at).unwrap();
        assert!(result["audio"].is_object() && result["video"].is_null(), "{result}");
        assert!(result["video_error"].as_str().is_some_and(|error| error.contains("start together")), "{result}");
        assert!(audio_only.session().videos.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn import_video_adds_a_video_track_and_survives_save_and_open() {
        let dir = std::env::temp_dir().join(format!("sc-video-import-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let movie = dir.join("picture.mp4");
        std::fs::write(&movie, soundcraft_video::synth::h264_mp4(30, 10).unwrap()).unwrap();
        let mut e = Engine::default();
        let r = e.execute("file.import_video", &json!({"path": movie.to_string_lossy(), "at": 4800})).unwrap();
        assert!(r["audio"].is_null() && r["audio_error"].is_string(), "{r}");
        let s = e.session();
        assert_eq!(s.tracks[0].kind, TrackKind::Video);
        let clip = s.tracks[0].clips()[0].clone();
        assert_eq!((clip.start, clip.length), (4800, 60_000));
        let v = s.video(clip.video_source().unwrap()).unwrap().clone();
        assert_eq!((v.width, v.height, v.codec.as_str()), (64, 48, "h264"));
        assert!((v.frame_rate - 24.0).abs() < 1e-9);
        // A second import does not overlap: it goes onto the same Video track after the first.
        e.execute("file.import_video", &json!({"path": movie.to_string_lossy(), "at": 96_000})).unwrap();
        assert_eq!(e.session().tracks.iter().filter(|t| t.kind == TrackKind::Video).count(), 1);
        e.execute("edit.undo", &json!({})).unwrap();
        // Save, reopen: the clip and the movie reference round-trip; nothing is missing.
        let sess = dir.join("s.scraft");
        e.execute("session.save_as", &json!({"path": sess.to_string_lossy()})).unwrap();
        let mut e2 = Engine::default();
        let missing = crate::io::open_session(&mut e2, &sess).unwrap();
        assert!(missing.is_empty(), "{missing:?}");
        assert_eq!(e2.session().tracks[0].clips()[0], clip);
        assert_eq!(e2.session().videos, e.session().videos);
        // Movie moved next to the session's "Video Files" folder: relinked on open.
        std::fs::create_dir_all(dir.join("Video Files")).unwrap();
        std::fs::rename(&movie, dir.join("Video Files").join("picture.mp4")).unwrap();
        let mut e3 = Engine::default();
        assert!(crate::io::open_session(&mut e3, &sess).unwrap().is_empty());
        assert!(e3.session().videos[0].path.contains("Video Files"));
        // Movie gone: the session still opens and reports it.
        std::fs::remove_file(dir.join("Video Files").join("picture.mp4")).unwrap();
        let mut e4 = Engine::default();
        let missing = crate::io::open_session(&mut e4, &sess).unwrap();
        assert!(missing.iter().any(|m| m.contains("picture.mp4")), "{missing:?}");
        assert!(e4.messages.iter().any(|m| m.contains("missing media")));
        assert_eq!(e4.session().tracks[0].clips().len(), 1);
        // Neither picture nor audio: an error, and nothing changes.
        let junk = dir.join("junk.mov");
        std::fs::write(&junk, b"not a movie at all").unwrap();
        let before = e4.session().tracks.len();
        assert!(e4.execute("file.import_video", &json!({"path": junk.to_string_lossy()})).is_err());
        assert_eq!(e4.session().tracks.len(), before);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A new folder `name`, with the session file `Song.scraft` in it: a Video track that shows `movie`, and `Vox`.
    fn song_with_a_movie(name: &str, movie: &str) -> (std::path::PathBuf, Engine) {
        let dir = std::env::temp_dir().join(format!("sc-video-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(movie), soundcraft_video::synth::h264_mp4(30, 10).unwrap()).unwrap();
        let mut e = Engine::default();
        e.execute("file.import_video", &json!({"path": dir.join(movie).to_string_lossy()})).unwrap();
        e.execute("track.new", &json!({"name": "Vox"})).unwrap();
        e.execute("session.save_as", &json!({"path": dir.join("Song.scraft").to_string_lossy()})).unwrap();
        (dir, e)
    }

    /// In the session it is from, each of the two movies has the same number.
    #[test]
    fn an_imported_video_track_shows_its_own_movie() {
        let (dir, mut e) = song_with_a_movie("import-here", "here.mp4");
        let (donor, _) = song_with_a_movie("import-there", "there.mp4");
        e.execute("file.import_session_data", &json!({"path": donor.join("Song.scraft").to_string_lossy()})).unwrap();
        let s = e.session();
        let shown = s.tracks.iter().filter_map(|t| t.clips().first()?.video_source()).map(|id| s.video(id).map(|v| v.name.as_str()));
        assert_eq!(shown.collect::<Vec<_>>(), [Some("here.mp4"), Some("there.mp4")]);
        for dir in [dir, donor] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// Only a session that another program wrote has such numbers.
    #[test]
    fn an_import_tells_a_movie_from_a_sound_with_the_same_number() {
        let (donor, mut e) = song_with_a_movie("import-same", "there.mp4");
        let s = e.session_mut();
        let beep = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.5; 480]] };
        let sound = crate::io::add_source(s, "beep.wav", beep, None, soundcraft_model::FileFormat::Wav);
        let clip = soundcraft_model::Clip::audio(s.new_clip_id(), "beep", sound, 0, 0, 480);
        s.tracks[1].playlist_mut().unwrap().clips.push(clip);
        s.videos[0].id = sound;
        if let ClipContent::Video { source, .. } = &mut s.tracks[0].playlist_mut().unwrap().clips[0].content {
            *source = sound;
        }
        let song = json!({"path": donor.join("Song.scraft").to_string_lossy()});
        e.execute("session.save_as", &song).unwrap();
        let mut e = Engine::default();
        let sources = e.execute("file.import_session_data", &song).unwrap()["sources"].clone();
        let s = e.session();
        let movie = s.video(s.tracks[0].clips()[0].video_source().unwrap()).map(|v| v.name.as_str());
        let sound = s.source(s.tracks[1].clips()[0].source().unwrap()).map(|a| a.name.as_str());
        assert_eq!((sources, movie, sound), (json!(2), Some("there.mp4"), Some("beep")));
        let _ = std::fs::remove_dir_all(donor);
    }

    /// An earlier import can have left the movie behind.
    #[test]
    fn an_imported_clip_without_a_movie_shows_none_of_this_session() {
        let (dir, mut e) = song_with_a_movie("import-kept", "here.mp4");
        let (donor, mut other) = song_with_a_movie("import-lost", "lost.mp4");
        other.session_mut().videos.clear();
        let song = json!({"path": donor.join("Song.scraft").to_string_lossy()});
        other.execute("session.save_as", &song).unwrap();
        e.execute("file.import_session_data", &song).unwrap();
        let s = e.session();
        let shown = s.tracks.iter().filter_map(|t| t.clips().first()?.video_source()).map(|id| s.video(id).map(|v| v.name.as_str()));
        assert_eq!(shown.collect::<Vec<_>>(), [Some("here.mp4"), None]);
        for dir in [dir, donor] {
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    /// The donor's folder has moved, and is given from the working folder on.
    #[test]
    fn an_imported_movie_found_beside_its_session_is_shown_from_there() {
        let (old, _) = song_with_a_movie("import-moved", "there.mp4");
        let donor = std::path::PathBuf::from(format!("sc-video-import-moved-{}", std::process::id()));
        std::fs::create_dir_all(&donor).unwrap();
        for file in ["there.mp4", "Song.scraft"] {
            std::fs::copy(old.join(file), donor.join(file)).unwrap();
        }
        std::fs::remove_dir_all(old).unwrap();
        let mut e = Engine::default();
        let r = e.execute("file.import_session_data", &json!({"path": donor.join("Song.scraft").to_string_lossy()}));
        let movie = e.session().videos.first().map(|v| std::path::PathBuf::from(&v.path));
        let shown = movie.as_ref().is_some_and(|movie| movie.is_absolute() && movie.is_file());
        let _ = std::fs::remove_dir_all(donor);
        assert!(shown, "{movie:?}: {r:?}");
    }

    #[test]
    fn an_import_names_a_movie_that_is_gone() {
        let (donor, _) = song_with_a_movie("import-gone", "gone.mp4");
        std::fs::remove_file(donor.join("gone.mp4")).unwrap();
        let mut e = Engine::default();
        let r = e.execute("file.import_session_data", &json!({"path": donor.join("Song.scraft").to_string_lossy()})).unwrap();
        assert!(r["missing"][0].as_str().is_some_and(|m| m.contains("gone.mp4")), "{r}");
        let _ = std::fs::remove_dir_all(donor);
    }

    /// A session can store the place of a movie from its own folder on.
    #[test]
    fn an_imported_movie_that_is_gone_is_looked_for_in_the_folder_it_is_from() {
        let (donor, mut e) = song_with_a_movie("import-place", "gone.mp4");
        std::fs::remove_file(donor.join("gone.mp4")).unwrap();
        e.session_mut().videos[0].path = "gone.mp4".into();
        let song = donor.join("Song.scraft");
        e.execute("session.save_as", &json!({"path": song.to_string_lossy()})).unwrap();
        let mut e = Engine::default();
        e.execute("file.import_session_data", &json!({"path": song.to_string_lossy()})).unwrap();
        assert_eq!(e.session().videos[0].path, crate::io::stored_path("gone.mp4", &song).unwrap().to_string_lossy());
        let _ = std::fs::remove_dir_all(donor);
    }

    #[test]
    fn an_import_leaves_the_movie_of_a_track_that_stays_behind() {
        let (donor, _) = song_with_a_movie("import-some", "there.mp4");
        let mut e = Engine::default();
        e.execute("file.import_session_data", &json!({"path": donor.join("Song.scraft").to_string_lossy(), "tracks": ["Vox"]})).unwrap();
        assert_eq!(e.session().videos, []);
        let _ = std::fs::remove_dir_all(donor);
    }
}
