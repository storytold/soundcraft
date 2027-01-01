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

    /// A movie's number only means something in the session it came from: pasted into a session whose
    /// same number is another movie, the clip must bring its own along (issue #3412).
    #[test]
    fn a_paste_into_another_session_shows_the_copied_movie() {
        let shown = |e: &Engine, t, at| {
            let s = e.session();
            let clip = s.track(t).unwrap().clips().iter().find(|c| c.start == at).unwrap();
            let ClipContent::Video { source, .. } = clip.content else { panic!("a video clip") };
            s.video(source).map(|v| v.path.clone())
        };
        let (mut e, from) = video_engine();
        let clip = e.session().track(from).unwrap().clips()[0].clone();
        let copied = shown(&e, from, clip.start);
        e.execute("edit.copy", &json!({"tracks": [from], "start": clip.start, "end": clip.end()})).unwrap();
        // The same session holds the movie already.
        e.execute("edit.paste", &json!({"tracks": [from], "at": 200_000})).unwrap();
        assert_eq!((shown(&e, from, 200_000), e.session().videos.len()), (copied.clone(), 1));

        let (mut other, t) = video_engine();
        other.session_mut().videos[0].path = "/nonexistent/other.mov".into();
        assert_eq!(other.session().videos[0].id, e.session().videos[0].id, "both sessions gave their movie the same number");
        let own = shown(&other, t, clip.start);
        other.clipboard = e.clipboard.clone();
        other.execute("edit.paste", &json!({"tracks": [t], "at": 200_000})).unwrap();
        assert_eq!(shown(&other, t, 200_000), copied, "the pasted clip shows its own movie");
        assert_eq!(shown(&other, t, clip.start), own, "the session's own clip keeps its movie");
        // Pasting again finds the movie already there; after Undo took it out, a paste brings it along again.
        let n = other.session().videos.len();
        other.execute("edit.paste", &json!({"tracks": [t], "at": 400_000})).unwrap();
        assert_eq!((shown(&other, t, 400_000), other.session().videos.len()), (copied.clone(), n));
        for _ in 0..2 {
            other.execute("edit.undo", &json!({})).unwrap();
        }
        assert!(other.session().videos.len() < n);
        other.execute("edit.paste", &json!({"tracks": [t], "at": 400_000})).unwrap();
        assert_eq!(shown(&other, t, 400_000), copied);
    }

    /// A pasted movie that the session would refuse to open again (a network share it isn't on) is
    /// offline at once, as reopening would make it; one it can open stays as copied.
    #[test]
    fn a_pasted_movie_the_session_would_not_open_again_is_offline() {
        let (mut from, t) = video_engine();
        from.session_mut().videos[0].path = r"\\server\share\m.mov".into();
        let clip = from.session().track(t).unwrap().clips()[0].clone();
        from.execute("edit.copy", &json!({"tracks": [t], "start": clip.start, "end": clip.end()})).unwrap();
        let (mut other, to) = video_engine();
        other.session_mut().videos.clear();
        other.clipboard = from.clipboard.clone();
        other.execute("edit.paste", &json!({"tracks": [to], "at": 200_000})).unwrap();
        let offline = |e: &Engine| e.session().videos.iter().map(|v| v.offline.is_some()).collect::<Vec<_>>();
        assert_eq!(offline(&other), [true]);
        // The clipboard keeps the movie as copied, for a session that can open it.
        assert_eq!(other.clipboard.videos[0].offline, None);
        other.execute("edit.paste", &json!({"tracks": [to], "at": 400_000})).unwrap();
        assert_eq!(offline(&other), [true], "the second paste finds the entry");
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
        std::fs::write(&path, staggered).unwrap();
        let result = audio_only.execute("file.import_video", &json!({"path": path.to_string_lossy(), "at": at})).unwrap();
        assert!(result["audio"].is_object() && result["video"].is_null(), "{result}");
        assert!(result["video_error"].as_str().is_some_and(|error| error.contains("start together")), "{result}");
        assert!(audio_only.session().videos.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Issue #550: the damage in a soundtrack is a message, as a missing picture is, and not only in the result.
    #[test]
    fn import_video_tells_of_a_damaged_soundtrack() {
        let mut buf = craft_audio::AudioBuffer::new(48_000, 1, 48_000);
        for (i, s) in buf.channels[0].iter_mut().enumerate() {
            *s = (i as f32 * 0.05).sin() * 0.25;
        }
        let intact = craft_audio::encode(&buf, &craft_audio::EncodeOptions::new(craft_audio::EncodeFormat::Flac)).unwrap();
        let mut damaged = intact.clone();
        damaged[intact.len() / 2] ^= 0xFF;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.flac");
        for (bytes, warns) in [(intact, false), (damaged, true)] {
            std::fs::write(&path, bytes).unwrap();
            let mut e = Engine::default();
            let r = e.execute("file.import_video", &json!({"path": path.to_string_lossy()})).unwrap();
            assert_eq!(r["audio"]["warning"].is_string(), warns, "{r}");
            assert_eq!(e.messages.iter().any(|m| m.contains("take audio.flac") && m.contains("damaged")), warns, "{:?}", e.messages);
        }
    }

    /// A missing movie is found again beside the session by its name, but never replaced by another movie of that name.
    #[test]
    fn another_movie_of_the_same_name_never_takes_a_missing_ones_place() {
        let dir = tempfile::tempdir().unwrap();
        let (movie, session) = (dir.path().join("Shoot/picture.mp4"), dir.path().join("Song/s.scraft"));
        let filed = dir.path().join("Song/Video Files");
        std::fs::create_dir_all(movie.parent().unwrap()).unwrap();
        std::fs::create_dir_all(&filed).unwrap();
        let original = soundcraft_video::synth::h264_mp4(30, 10).unwrap();
        std::fs::write(&movie, &original).unwrap();
        let mut e = Engine::default();
        e.execute("file.import_video", &json!({"path": movie.to_string_lossy()})).unwrap();
        e.execute("session.save_as", &json!({"path": session.to_string_lossy()})).unwrap();
        let stored = e.session().videos[0].path.clone();
        std::fs::remove_file(&movie).unwrap();

        let color = |i: usize, _: usize, _: usize| soundcraft_video::synth::frame_color(i);
        let with = |n, w, h, fps| soundcraft_video::synth::h264_mp4_with(n, 10, w, h, fps, &color).unwrap();
        let near = session.with_file_name("picture.mp4");
        for (what, other) in [
            ("one frame longer", with(31, 4, 3, 24)),
            ("wider", with(30, 5, 3, 24)),
            ("another frame rate", with(30, 4, 3, 25)),
            ("no movie", b"not a movie at all".to_vec()),
        ] {
            std::fs::write(&near, other).unwrap();
            let mut e = Engine::default();
            let missing = crate::io::open_session(&mut e, &session).unwrap();
            let v = &e.session().videos[0];
            assert!(missing.iter().any(|m| m.contains("doesn't match this movie")), "{what}: {missing:?}");
            assert!(v.offline.as_deref().is_some_and(|why| why.contains("doesn't match")), "{what}: {:?}", v.offline);
            // Saved, the session still names the movie it was made with, and finds it once it is back.
            e.execute("session.save", &json!({})).unwrap();
            std::fs::write(&movie, &original).unwrap();
            let mut e = Engine::default();
            assert!(crate::io::open_session(&mut e, &session).unwrap().is_empty(), "{what}");
            assert_eq!((&e.session().videos[0].path, &e.session().videos[0].offline), (&stored, &None), "{what}");
            std::fs::remove_file(&movie).unwrap();
        }

        // A stored path that is refused says so, and names the file beside the session too.
        let mut refused = e.session().clone();
        refused.videos[0].path = "file://192.0.2.1/s/picture.mp4".into();
        let missing = crate::io::relink_videos(&mut refused, &session);
        assert!(missing[0].contains("not opened:") && missing[0].contains("doesn't match this movie"), "{missing:?}");
        assert_eq!(refused.videos[0].path, "file://192.0.2.1/s/picture.mp4");

        // The movie itself is found in Video Files, though another one of its name lies beside the session.
        std::fs::write(filed.join("picture.mp4"), &original).unwrap();
        let mut e = Engine::default();
        assert!(crate::io::open_session(&mut e, &session).unwrap().is_empty());
        assert!(e.session().videos[0].path.contains("Video Files") && e.session().videos[0].offline.is_none());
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

    /// Issue #2252: a movie prepared off the UI thread and offered is placed without being read again, once,
    /// only at the session rate it was prepared for, and only while the file is as it was read.
    #[test]
    fn import_video_places_an_offered_movie_without_reading_the_file_again() {
        let dir = std::env::temp_dir().join(format!("sc-video-offer-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let movie = dir.join("offered.mp4");
        std::fs::write(&movie, soundcraft_video::synth::h264_mp4(30, 10).unwrap()).unwrap();
        let path = movie.to_string_lossy().into_owned();
        let mut e = Engine::default();
        let rate = e.session().sample_rate.hz();
        let prepared = crate::io::prepare_movie(&path, rate, crate::SrcQuality::Better, u64::MAX, None).unwrap();
        assert!(!prepared.is_empty());
        // What is on disk now is no movie, at the length and time of the one that was read: only the offer can
        // import a picture.
        let (written, length) = prepared.stamp.unwrap();
        std::fs::write(&movie, vec![b'x'; usize::try_from(length).unwrap()]).unwrap();
        std::fs::File::options().write(true).open(&movie).unwrap().set_modified(written).unwrap();
        e.offer_movie(prepared.clone());
        let r = e.execute("file.import_video", &json!({"path": path, "at": 4800})).unwrap();
        assert_eq!(r["video"]["length"], 60_000);
        assert_eq!(e.session().tracks[0].clips()[0].start, 4800);
        // The offer is used up: the next import reads the file, which is junk now.
        assert!(e.execute("file.import_video", &json!({"path": path})).is_err());
        // An offer made for another rate is not used.
        let mut other = Engine::default();
        let mut for_44k = prepared.clone();
        for_44k.rate = 44_100;
        assert_ne!(rate, 44_100);
        other.offer_movie(for_44k);
        assert!(other.execute("file.import_video", &json!({"path": path})).is_err());
        // Nor is an offer read from the file before it was written again: the picture would play from the new
        // file beside the old one's sound.
        // The command does not read the new file in its place either: that is the import queue's to do, off the
        // UI thread. What is on disk now is a movie that would import.
        std::fs::write(&movie, soundcraft_video::synth::h264_mp4(60, 10).unwrap()).unwrap();
        let videos = e.session().videos.len();
        e.offer_movie(prepared);
        assert!(!e.offered_movie_was_refused());
        // Refused until the queue drops the offer: running the command again reads nothing either.
        for _ in 0..2 {
            let err = e.execute("file.import_video", &json!({"path": path})).unwrap_err().to_string();
            assert!(err.contains("changed while it was being imported"), "{err}");
            assert_eq!(e.session().videos.len(), videos, "the file was read in the command");
            assert!(e.offered_movie_was_refused());
        }
        e.drop_offered_imports();
        assert!(!e.offered_movie_was_refused());
        // With nothing offered, the command reads the file itself, as a script's call does.
        e.execute("file.import_video", &json!({"path": path})).unwrap();
        assert_eq!(e.session().videos.len(), videos + 1);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A movie's sound counts toward what a session holds in memory, also when the session filled up after the
    /// movie was read for it: the picture comes in, and the result says why the sound didn't.
    #[test]
    fn a_movies_sound_is_left_out_of_a_session_with_no_room_for_it() {
        let dir = std::env::temp_dir().join(format!("sc-video-no-room-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let movie = dir.join("sound.mp4");
        std::fs::write(&movie, soundcraft_video::synth::h264_mp4_with_sound(30, 10, &[[8_000, -8_000]; 48_000]).unwrap()).unwrap();
        let path = movie.to_string_lossy().into_owned();
        let read = crate::io::prepare_movie(&path, 48_000, crate::SrcQuality::Better, u64::MAX, None).unwrap();
        assert!(read.audio.is_ok());
        assert!(crate::io::prepare_movie(&path, 48_000, crate::SrcQuality::Better, 100, None).unwrap().audio.is_err());
        let _room = crate::io::SessionAudioLimit::set(100);
        for offered in [None, Some(read)] {
            let mut e = Engine::default();
            if let Some(read) = offered {
                e.offer_movie(read);
            }
            let r = e.execute("file.import_video", &json!({"path": path})).unwrap();
            assert!(r["audio_error"].as_str().is_some_and(|why| why.contains("already in the session")), "{r}");
            assert_eq!((e.session().videos.len(), e.session().sources.len()), (1, 0));
        }
        // With no folder to convert into, the refusal says why, whether it comes from reading or from placing.
        let why = "the disk is full";
        let prepare = |room| crate::io::prepare_movie(&path, 48_000, crate::SrcQuality::Better, room, None).unwrap().without_a_folder(why);
        let refused = prepare(100).audio.unwrap_err().to_string();
        assert!(refused.contains("already in the session") && refused.contains(why), "{refused}");
        let mut e = Engine::default();
        e.offer_movie(prepare(u64::MAX));
        let r = e.execute("file.import_video", &json!({"path": path})).unwrap();
        assert!(r["audio_error"].as_str().is_some_and(|said| said.contains(why)), "{r}");
        // So does audio read for an import of its own that no longer fits when it is placed.
        let read = crate::io::decode_import(&path, 48_000, crate::SrcQuality::Better, u64::MAX).unwrap();
        let mut e = Engine::default();
        e.offer_import(read.without_a_folder(why));
        let refused = e.execute("file.import_audio", &json!({"path": path})).unwrap_err().to_string();
        assert!(refused.contains(why), "{refused}");
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A soundtrack that a nearly full session has no room for is converted to a file, as an audio import is. One
    /// read into memory before the session filled up says that it no longer fits, for the app to read it again: also
    /// when it would still fit in the memory kept for what can't play from disk.
    #[test]
    fn a_nearly_full_session_converts_a_movies_sound() {
        let dir = tempfile::tempdir().unwrap();
        let (movie, _) = movie_and_talk(dir.path());
        let mut e = Engine::default();
        e.execute("session.save_as", &json!({"path": dir.path().join("song.scraft").to_string_lossy()})).unwrap();
        let read = crate::io::prepare_movie(&movie, 48_000, crate::SrcQuality::Better, u64::MAX, None).unwrap();
        {
            // (the second of stereo sound fits this limit, but not the three quarters of it beside what is kept)
            let _room = crate::io::SessionAudioLimit::set(120_000);
            assert!(!read.fits_beside_disk(e.session()));
        }
        let _room = crate::io::SessionAudioLimit::set(100);
        assert!(!read.fits_beside_disk(e.session()));
        let r = e.execute("file.import_video", &json!({"path": movie})).unwrap();
        assert!(r["audio"].is_object() && r["audio_error"].is_null(), "{r}");
        let src = e.session().sources.last().unwrap();
        assert_eq!(std::path::Path::new(&src.path).parent(), Some(dir.path().join("Audio Files").as_path()));
    }

    /// A movie with a second of stereo sound, and the same file with its picture track marked as something else, so
    /// that only the sound is left.
    fn movie_and_talk(dir: &std::path::Path) -> (String, String) {
        let sound: Vec<[i16; 2]> = (0..48_000).map(|i| [(i % 1_000) as i16; 2]).collect();
        let movie = soundcraft_video::synth::h264_mp4_with_sound(3, 3, &sound).unwrap();
        let mut talk = movie.clone();
        let picture = talk.windows(4).position(|w| w == b"vide").unwrap();
        talk[picture..picture + 4].copy_from_slice(b"meta");
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        };
        (file("movie.mp4", &movie), file("talk.mp4", &talk))
    }

    /// A soundtrack too long to hold in memory comes in with its movie, converted to a file of the session that it
    /// plays from; so does such sound in a file without a picture. What it plays is what a short soundtrack gives.
    #[test]
    fn a_long_soundtrack_is_converted_to_a_file_of_the_session() {
        let dir = tempfile::tempdir().unwrap();
        let (movie, talk) = movie_and_talk(dir.path());
        let mut e = Engine::default();
        let saved = dir.path().join("song.scraft");
        e.execute("session.save_as", &json!({"path": saved.to_string_lossy()})).unwrap();
        let short = e.execute("file.import_video", &json!({"path": movie})).unwrap();
        let held = e.session().pool.get(e.session().sources[0].id).unwrap().buffer.channels.clone();
        assert_eq!(held[0].len(), 48_000);

        let _limit = crate::io::ImportLimit::set(10_000);
        for (path, picture) in [(&movie, true), (&talk, false)] {
            let r = e.execute("file.import_video", &json!({"path": path, "at": 4_800})).unwrap();
            assert_eq!(r["video"].is_object(), picture, "{r}");
            assert_eq!((&r["audio"]["frames"], &r["audio"]["channels"]), (&short["audio"]["frames"], &short["audio"]["channels"]), "{r}");
            let src = e.session().sources.last().unwrap();
            let file = std::path::PathBuf::from(&src.path);
            assert_eq!(file.parent(), Some(dir.path().join("Audio Files").as_path()), "{}", src.path);
            assert!(!src.unsaved, "it is the session's file already");
            let (_, converted) = craft_audio::decode(&std::fs::read(&file).unwrap(), Some("wav")).unwrap();
            assert_eq!(converted.channels, held);
        }
        let videos = e.session().videos.len();
        assert_eq!(videos, 2, "the sound of the last one has no picture");
    }

    /// Without a folder to convert into, only a soundtrack that is too long is left out, with the reason.
    #[test]
    fn a_long_soundtrack_without_a_folder_leaves_the_picture() {
        let dir = tempfile::tempdir().unwrap();
        let (movie, talk) = movie_and_talk(dir.path());
        let _limit = crate::io::ImportLimit::set(10_000);
        let mut e = Engine::default();
        let r = e.execute("file.import_video", &json!({"path": movie})).unwrap();
        assert!(r["video"].is_object() && r["audio"].is_null(), "{r}");
        assert!(r["audio_error"].as_str().is_some_and(|why| why.contains("too large")), "{r}");
        assert!(e.execute("file.import_video", &json!({"path": talk})).is_err());
        let why = |path: &str| {
            crate::io::prepare_movie(path, 48_000, crate::SrcQuality::Better, u64::MAX, None)
                .unwrap()
                .without_a_folder("the disk is full")
                .audio
                .unwrap_err()
                .to_string()
        };
        assert!(why(&movie).contains("the disk is full"));
        let silent = dir.path().join("silent.mp4");
        std::fs::write(&silent, soundcraft_video::synth::h264_mp4(3, 3).unwrap()).unwrap();
        assert!(!why(&silent.to_string_lossy()).contains("the disk is full"), "it has no soundtrack to convert");
    }

    /// Linux counts the bytes that each thread reads.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_silent_movie_is_not_read_whole() {
        const EXTRA: u32 = 4 << 20;
        let read_so_far = || -> u64 {
            let io = std::fs::read_to_string("/proc/thread-self/io").unwrap();
            io.lines().find_map(|line| line.strip_prefix("rchar: ")).unwrap().parse().unwrap()
        };
        // The same silent movie, followed by data that belongs to neither picture nor sound.
        let mut bytes = soundcraft_video::synth::h264_mp4(3, 3).unwrap();
        bytes.extend((EXTRA + 8).to_be_bytes());
        bytes.extend(b"free");
        bytes.resize(bytes.len() + EXTRA as usize, 0);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("silent.mp4");
        std::fs::write(&path, bytes).unwrap();

        let before = read_so_far();
        let movie = crate::io::prepare_movie(&path.to_string_lossy(), 48_000, crate::SrcQuality::Better, u64::MAX, None).unwrap();
        let read = read_so_far() - before;
        assert!(movie.picture.is_ok() && movie.audio.is_err());
        assert!(read < u64::from(EXTRA), "{read} bytes were read to find no soundtrack");
    }

    /// A movie that is not placed, or whose import is cancelled, leaves no converted file behind.
    #[test]
    fn a_movie_that_is_not_placed_leaves_no_converted_soundtrack() {
        let dir = tempfile::tempdir().unwrap();
        let (movie, _) = movie_and_talk(dir.path());
        let _limit = crate::io::ImportLimit::set(10_000);
        let audio = dir.path().join("Audio Files");
        let large = crate::io::LargeImport { dir: audio.clone(), owner_only: false, cancel: Default::default(), named: Default::default() };
        let files = || std::fs::read_dir(&audio).map_or(0, |d| d.flatten().count());
        let prepared = crate::io::prepare_movie(&movie, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).unwrap();
        assert_eq!(files(), 1);
        let mut e = Engine::default();
        std::fs::write(&movie, b"another file by now").unwrap();
        e.offer_movie(prepared);
        assert!(e.execute("file.import_video", &json!({"path": movie})).is_err());
        e.drop_offered_imports();
        assert_eq!(files(), 0);

        let (movie, _) = movie_and_talk(dir.path());
        large.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        assert!(crate::io::prepare_movie(&movie, 48_000, crate::SrcQuality::Better, u64::MAX, Some(&large)).is_err());
        assert_eq!(files(), 0);
    }

    /// The path the import queue asks with may name another file by the time the command runs (a link pointed
    /// elsewhere, a folder renamed): nothing was prepared for that file. The command does not take this for a
    /// direct call, which would read and decode it on the UI thread.
    #[test]
    fn import_video_reads_no_other_file_in_place_of_the_movie_handed_over() {
        let dir = std::env::temp_dir().join(format!("sc-video-other-file-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let movie = |name: &str, frames: usize| {
            let path = dir.join(name);
            std::fs::write(&path, soundcraft_video::synth::h264_mp4(frames, 10).unwrap()).unwrap();
            path.to_string_lossy().into_owned()
        };
        let (read, named_now) = (movie("read.mp4", 30), movie("named-now.mp4", 60));
        let mut e = Engine::default();
        let rate = e.session().sample_rate.hz();
        e.offer_movie(crate::io::prepare_movie(&read, rate, crate::SrcQuality::Better, u64::MAX, None).unwrap());
        let err = e.execute("file.import_video", &json!({"path": named_now})).unwrap_err().to_string();
        assert!(err.contains("changed while it was being imported"), "{err}");
        assert!(e.session().videos.is_empty() && e.session().tracks.is_empty(), "the other movie was read in the command");
        assert!(e.offered_movie_was_refused());
        // A direct call, with nothing handed over, imports it.
        e.drop_offered_imports();
        let r = e.execute("file.import_video", &json!({"path": named_now})).unwrap();
        assert_eq!(r["video"]["length"], 120_000);
        let _ = std::fs::remove_dir_all(&dir);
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
