//! Media availability checks without decoding files or changing the session.
use super::{CommandSpec, always};

use crate::{Engine, Result, cmd};
use serde_json::{Value, json};
use soundcraft_model::{ClipContent, TrackKind};
use std::collections::BTreeMap;

pub fn specs() -> Vec<CommandSpec> {
    vec![
        cmd!(query "session.audio_health", "Session Audio Health", [], None, "{}; checks all audio clips, including inactive playlists, and reports how sources playing from disk keep up; no filesystem or signal analysis", always, report),
    ]
}

struct ClipContext<'a> {
    track: &'a soundcraft_model::Track,
    playlist: &'a soundcraft_model::Playlist,
    active: bool,
    session_sample_rate: u32,
    catalog_enabled: bool,
}

fn unavailable_audio_advice(metadata: Option<&soundcraft_model::Source>, session_rate: u32, desktop: bool, catalog_enabled: bool) -> &'static str {
    match metadata {
        None => "Audio is not loaded; this clip will be silent. Reimport the audio and replace this clip.",
        // Managed loading checks the channel count even after resampling, and
        // checks the saved frame count at the same rate. A scan cannot repair
        // these invalid dimensions, but a different rate can be converted.
        Some(src) if desktop && src.media_identity.is_some() && (src.channels == 0 || (src.frames == 0 && src.sample_rate == session_rate)) => {
            "Audio is not loaded; this clip will be silent. Reimport the audio and replace this clip."
        }
        Some(src) if desktop && src.media_identity.is_some() && !catalog_enabled => {
            "Audio is not loaded; this clip will be silent. Reconnect its drive if needed. In Preferences, turn on Enable Media Catalog, add the recording folder to Media Folders and apply, then use Scan Media Folders in the Clips panel."
        }
        Some(src) if desktop && src.media_identity.is_some() => {
            "Audio is not loaded; this clip will be silent. Reconnect its drive if needed. Check that the recording folder is listed under Media Folders in Preferences and apply any changes, then use Scan Media Folders in the Clips panel."
        }
        Some(src) if desktop && session_rate > 0 && src.sample_rate == session_rate && src.frames > 0 && src.channels > 0 => {
            "Audio is not loaded; this clip will be silent. Use Relink Audio in Session Audio Health, or restore the original file and reopen the session."
        }
        Some(_) if desktop => {
            "Audio is not loaded; this clip will be silent. Restore the original file and reopen the session, or reimport the audio and replace this clip."
        }
        Some(_) => "Audio is not loaded; this clip will be silent. Reimport the audio and replace this clip.",
    }
}

fn check_audio_clip(
    ctx: &ClipContext<'_>,
    clip: &soundcraft_model::Clip,
    source: soundcraft_model::SourceId,
    offset: i64,
    metadata: Option<&soundcraft_model::Source>,
    audio: Option<&soundcraft_model::SourceAudio>,
    issues: &mut Vec<Value>,
) {
    let mut add = |code: &str, message: &str| {
        issues.push(json!({"code": code, "message": message, "track": ctx.track.name, "track_id": ctx.track.id.0,
            "playlist": ctx.playlist.name, "active": ctx.active, "clip": clip.name, "clip_id": clip.id.0,
            "source_id": source.0, "path": metadata.map(|m| m.path.as_str())}));
    };
    if metadata.is_none() {
        add("missing_source", "Source metadata is missing. Reimport the audio and replace this clip.");
    }
    let Some(audio) = audio else {
        let message = unavailable_audio_advice(metadata, ctx.session_sample_rate, cfg!(any(unix, windows)), ctx.catalog_enabled);
        add("unavailable_audio", message);
        return;
    };
    if audio.buffer.sample_rate != ctx.session_sample_rate {
        add("sample_rate_mismatch", "Loaded audio differs from the session sample rate. Reimport it to convert to the session rate.");
    }
    if soundcraft_mix::streamed(audio).is_some_and(|st| st.playback_error() || st.read_failures() > 0) {
        add(
            "unreadable_audio",
            "Reading this audio from disk has failed; part of the clip may be silent. Check the drive and the file, then open the session again.",
        );
    }
    let frames = soundcraft_mix::source_frames(audio);
    if audio.buffer.channels.is_empty() || frames == 0 {
        add("empty_audio", "Loaded audio has no playable frames. Reimport a valid audio file.");
        return;
    }
    if soundcraft_mix::streamed(audio).is_none() && audio.buffer.channels.iter().any(|channel| channel.len() != frames) {
        add("uneven_channels", "Loaded audio channels have different lengths. Reimport a valid audio file; bounds below use the shortest channel.");
    }
    let (channels, width) = (audio.buffer.channels.len(), ctx.track.channels());
    if ctx.track.kind == TrackKind::Audio && width < channels {
        let message =
            format!("The file has {channels} channels, but the track plays {width}. Move the clip to a wider track or change the track's width.");
        add("channels_not_played", &message);
    }
    if !clip.stretch.is_finite() || clip.stretch <= 0.0 || clip.length <= 0 {
        add("invalid_clip", "Clip length or stretch is invalid. Replace this clip.");
    }
    let stretch = if clip.stretch.is_finite() && clip.stretch > 0.0 { clip.stretch } else { 1.0 };
    // Match the mixer's last requested source sample, including elastic playback.
    let last = offset as f64 + clip.length.saturating_sub(1).max(0) as f64 / stretch;
    if offset < 0 || last >= frames as f64 {
        add("source_bounds", "Clip extends outside the loaded audio; part will be silent. Trim the clip or replace its source.");
    }
}

fn report(e: &mut Engine, _: &Value) -> Result<Value> {
    #[cfg(any(unix, windows))]
    let catalog_enabled = e.media_catalog.enabled;
    #[cfg(not(any(unix, windows)))]
    let catalog_enabled = false;
    let s = e.session();
    let sources: BTreeMap<_, _> = s.sources.iter().map(|source| (source.id, source)).collect();
    let mut issues = Vec::new();
    if s.sample_rate.hz() == 0 {
        issues.push(json!({"code": "invalid_sample_rate", "track": "Session", "message": "Session sample rate is zero. Set a valid rate in Session Setup before playback.", "active": true}));
    }
    let mut clips = 0usize;
    let mut active_end = 0i64;
    for track in &s.tracks {
        for (index, playlist) in track.playlists.iter().enumerate() {
            let active = index == track.active_playlist;
            let ctx = ClipContext { track, playlist, active, session_sample_rate: s.sample_rate.hz(), catalog_enabled };
            for clip in &playlist.clips {
                let ClipContent::Audio { source, offset } = clip.content else { continue };
                clips += 1;
                if active {
                    active_end = active_end.max(clip.end());
                }
                let metadata = sources.get(&source).copied();
                let audio = s.pool.get(source).map(|a| a.as_ref());
                check_audio_clip(&ctx, clip, source, offset, metadata, audio, &mut issues);
            }
        }
    }
    let mut streams: Vec<_> = s.sources.iter().filter_map(|x| soundcraft_mix::streamed(s.pool.get(x.id)?)).collect();
    let streamed_sources = streams.len();
    // Sources of one file share a stream: count what it holds and missed once.
    streams.sort_by_key(std::sync::Arc::as_ptr);
    streams.dedup_by(|a, b| std::sync::Arc::ptr_eq(a, b));
    let block_bytes = soundcraft_mix::STREAM_BLOCK * size_of::<f32>();
    let streaming = json!({
        "streamed_sources": streamed_sources,
        "underrun_samples": streams.iter().map(|st| st.misses()).sum::<u64>(),
        // Missed while files were being opened or closed, in any session since the app started.
        "app_underrun_samples": soundcraft_mix::registry_misses(),
        "read_failures": streams.iter().map(|st| st.read_failures()).sum::<u64>(),
        "playback_errors": streams.iter().filter(|st| st.playback_error()).count(),
        "cache_bytes": streams.iter().map(|st| st.cached_bytes()).sum::<usize>(),
        "cache_limit_bytes": streams.iter().map(|st| soundcraft_mix::STREAM_CACHE_BLOCKS * block_bytes * st.channels()).sum::<usize>(),
        "overview_bytes": streams.iter().map(|st| st.overview_bytes()).sum::<usize>(),
    });
    Ok(json!({"audio_clips": clips, "streaming": streaming, "active_audio_end_samples": active_end,
        "active_audio_end_seconds": (s.sample_rate.hz() != 0).then(|| active_end as f64 / f64::from(s.sample_rate.hz())),
        "issue_count": issues.len(), "healthy": issues.is_empty(), "issues": issues,
        "scope": "All playlists; loaded audio availability, clip bounds and track widths only. Does not check files on disk, signal levels, plugins or routing."}))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use craft_audio::AudioBuffer;
    use soundcraft_model::{Clip, ClipId, SourceAudio, SourceId};
    use std::sync::Arc;

    fn check(e: &mut Engine) -> Value {
        e.execute("session.audio_health", &json!({})).unwrap()
    }

    #[test]
    fn empty_and_demo_are_healthy_and_query_is_read_only() {
        for mut e in [Engine::default(), crate::demo::demo_engine()] {
            let before = e.session_arc();
            let revision = e.revision;
            let dirty = e.is_dirty();
            assert_eq!(check(&mut e)["healthy"], true);
            assert_eq!(*before, *e.session());
            assert_eq!(e.revision, revision);
            assert_eq!(e.is_dirty(), dirty);
            assert!(e.journal.is_empty());
            assert!(!e.can_undo());
        }
    }

    #[test]
    fn reports_missing_media_in_inactive_takes() {
        let mut e = crate::demo::demo_engine();
        let t = e.session_mut().tracks.first_mut().unwrap();
        let mut p = soundcraft_model::Playlist::new("Alternate take");
        p.clips.push(Clip::audio(ClipId(999), "Lost take", SourceId(999), 0, 0, 10));
        t.playlists.push(p);
        let r = check(&mut e);
        assert_eq!(r["issue_count"], 2);
        assert_eq!(r["issues"][0]["code"], "missing_source");
        assert_eq!(r["issues"][1]["code"], "unavailable_audio");
        assert_eq!(r["issues"][0]["active"], false);
        let message = r["issues"][1]["message"].as_str().unwrap();
        assert!(message.contains("Reimport") && !message.contains("Relink"), "{message}");
    }

    #[test]
    fn missing_audio_advice_matches_the_recovery_path() {
        let mut e = crate::demo::demo_engine();
        let id = e.session().sources.first().unwrap().id;
        e.session_mut().pool.remove(id);
        let advice = |e: &mut Engine| {
            check(e)["issues"].as_array().unwrap().iter().find(|i| i["code"] == "unavailable_audio").unwrap()["message"].as_str().unwrap().to_owned()
        };
        let ordinary = advice(&mut e);
        assert_eq!(ordinary.contains("Relink Audio"), cfg!(any(unix, windows)), "{ordinary}");
        assert_eq!(ordinary.contains("reopen the session"), cfg!(any(unix, windows)), "{ordinary}");
        let web_advice =
            |e: &Engine, catalog_enabled| unavailable_audio_advice(e.session().sources.first(), e.session().sample_rate.hz(), false, catalog_enabled);
        let web = web_advice(&e, false);
        assert!(!web.contains("Relink Audio") && !web.contains("reopen the session") && web.contains("Reimport"), "{web}");

        e.session_mut().sources[0].media_identity =
            Some(soundcraft_model::MediaIdentity::BroadcastWave(craft_audio::BwfUmid::from_material_uuid([4; 16])));
        let managed = advice(&mut e);
        assert!(!managed.contains("Relink Audio"), "{managed}");
        #[cfg(any(unix, windows))]
        {
            assert!(!e.media_catalog.enabled);
            assert!(managed.contains("Enable Media Catalog") && managed.contains("add the recording folder"), "{managed}");
            assert!(managed.contains("Scan Media Folders") && !managed.contains("reopen the session"), "{managed}");
            assert!(managed.find("Reconnect").unwrap() < managed.find("add the recording folder").unwrap(), "{managed}");
            e.execute("media.configure", &json!({"enabled": true, "folders": []})).unwrap();
            let enabled = advice(&mut e);
            assert!(enabled.contains("recording folder is listed") && enabled.contains("Scan Media Folders"), "{enabled}");
            assert!(!enabled.contains("Enable Media Catalog") && !enabled.contains("Relink Audio"), "{enabled}");
        }
        #[cfg(not(any(unix, windows)))]
        assert!(managed.contains("Reimport") && !managed.contains("Scan Media Folders"), "{managed}");
        // Even a managed source with a catalog-capable host setting must not
        // advertise the native commands when the desktop capability is absent.
        for catalog_enabled in [false, true] {
            let web = web_advice(&e, catalog_enabled);
            assert!(!web.contains("Relink Audio") && !web.contains("Scan Media Folders") && !web.contains("Enable Media Catalog"), "{web}");
            assert!(!web.contains("reopen the session") && web.contains("Reimport"), "{web}");
        }

        e.session_mut().sources[0].media_identity = None;
        e.session_mut().sources[0].frames = 0;
        let invalid = advice(&mut e);
        assert!(!invalid.contains("Relink Audio"), "{invalid}");
        assert_eq!(invalid.contains("reopen the session"), cfg!(any(unix, windows)), "{invalid}");
    }

    #[test]
    fn managed_audio_advice_checks_unrecoverable_dimensions_without_blocking_resampling() {
        let mut e = crate::demo::demo_engine();
        let session_rate = e.session().sample_rate.hz();
        let src = &mut e.session_mut().sources[0];
        src.media_identity = Some(soundcraft_model::MediaIdentity::BroadcastWave(craft_audio::BwfUmid::from_material_uuid([4; 16])));
        src.sample_rate = session_rate;
        src.frames = 0;
        for enabled in [false, true] {
            let advice = unavailable_audio_advice(Some(src), session_rate, true, enabled);
            assert!(advice.contains("Reimport") && !advice.contains("Scan Media Folders"), "{advice}");
        }
        src.sample_rate = session_rate / 2;
        for enabled in [false, true] {
            let advice = unavailable_audio_advice(Some(src), session_rate, true, enabled);
            assert!(advice.contains("Scan Media Folders"), "{advice}");
        }
        src.channels = 0;
        for enabled in [false, true] {
            let advice = unavailable_audio_advice(Some(src), session_rate, true, enabled);
            assert!(advice.contains("Reimport") && !advice.contains("Scan Media Folders"), "{advice}");
        }
    }

    #[test]
    fn checks_loaded_bounds_and_stretch_not_stale_metadata() {
        let mut e = crate::demo::demo_engine();
        let id = e.session().sources.first().unwrap().id;
        let sr = e.session().sample_rate.hz();
        e.session_mut().pool.insert(id, Arc::new(SourceAudio::new(AudioBuffer::new(sr, 1, 10))));
        let t = e.session_mut().tracks.first_mut().unwrap();
        t.playlists.clear();
        let mut p = soundcraft_model::Playlist::new("Bounds");
        let mut c = Clip::audio(ClipId(999), "Stretch", id, 0, 0, 20);
        c.stretch = 2.0;
        p.clips.push(c);
        t.playlists.push(p);
        t.active_playlist = 0;
        assert_eq!(check(&mut e)["healthy"], true);
        e.session_mut().tracks.first_mut().unwrap().playlists[0].clips[0].length = 21;
        assert_eq!(check(&mut e)["issues"][0]["code"], "source_bounds");
        let clip = &mut e.session_mut().tracks.first_mut().unwrap().playlists[0].clips[0];
        clip.length = i64::MAX;
        clip.stretch = f64::NAN;
        clip.content = ClipContent::Audio { source: id, offset: i64::MAX };
        let r = check(&mut e);
        assert_eq!(r["issues"][0]["code"], "invalid_clip");
        assert_eq!(r["issues"][1]["code"], "source_bounds");
    }

    #[test]
    fn malformed_and_empty_audio_are_reported_without_panicking() {
        let mut e = crate::demo::demo_engine();
        let id = e.session().sources.first().unwrap().id;
        e.session_mut().pool.insert(id, Arc::new(SourceAudio::new(AudioBuffer::new(1, 0, 0))));
        let r = check(&mut e);
        assert!(r["issues"].as_array().unwrap().iter().any(|i| i["code"] == "empty_audio"));
        assert!(r["issues"].as_array().unwrap().iter().any(|i| i["code"] == "sample_rate_mismatch"));
    }

    #[test]
    fn zero_rate_has_unknown_duration_and_uneven_channels_use_shortest() {
        let mut e = crate::demo::demo_engine();
        let id = e.session().sources.first().unwrap().id;
        let sr = e.session().sample_rate.hz();
        let audio = AudioBuffer { sample_rate: sr, channels: vec![vec![0.0; 10], vec![0.0; 5]] };
        e.session_mut().pool.insert(id, Arc::new(SourceAudio::new(audio)));
        let r = check(&mut e);
        assert!(r["issues"].as_array().unwrap().iter().any(|i| i["code"] == "uneven_channels"));
        assert!(r["issues"].as_array().unwrap().iter().any(|i| i["code"] == "source_bounds"));
        e.session_mut().sample_rate = serde_json::from_value(json!(0)).unwrap();
        let r = check(&mut e);
        assert!(r["active_audio_end_seconds"].is_null());
        assert_eq!(r["issues"][0]["code"], "invalid_sample_rate");
    }

    /// #3302: such clips stay as they are (a session from before the check opens and plays the same), so the report
    /// has to name them, on every playlist.
    #[test]
    fn names_clips_whose_track_plays_fewer_channels() {
        use soundcraft_model::{ChannelFormat, FileFormat, Session, TrackKind};
        let mut s = Session::default();
        let t = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("FX"));
        for (name, channels) in [("Wide", 2), ("Narrow", 1)] {
            let buf = AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 100]; channels] };
            let src = crate::io::add_source(&mut s, name, buf, None, FileFormat::Wav);
            let mut take = soundcraft_model::Playlist::new(name);
            take.clips.push(Clip::audio(s.new_clip_id(), name, src, 0, 0, 100));
            s.track_mut(t).unwrap().playlists.push(take);
        }
        let mut e = Engine::new(s);
        assert_eq!(check(&mut e)["healthy"], true, "a mono clip on a stereo track loses nothing");
        e.execute("track.change_width", &json!({"tracks": [t.0], "format": "mono"})).unwrap();
        let r = check(&mut e);
        assert_eq!(r["issue_count"], 1, "{r}");
        let issue = &r["issues"][0];
        assert_eq!((&issue["code"], &issue["clip"], &issue["active"]), (&json!("channels_not_played"), &json!("Wide"), &json!(false)));
        let message = issue["message"].as_str().unwrap();
        assert!(message.contains("2 channels") && message.contains("plays 1"), "both widths are named: {message}");
    }
}
