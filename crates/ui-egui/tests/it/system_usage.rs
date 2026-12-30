//! The disk figures of Window › System Usage.

use serde_json::json;
use soundcraft_engine::Engine;
use soundcraft_model::{ChannelFormat, Clip, FileFormat, Source, SourceId, TrackKind};
use soundcraft_time::Range;
use soundcraft_ui_egui::system_usage::usage;
use std::path::Path;
use std::sync::Arc;

/// Late samples and failed reads are the session's history: clearing the file they happened on
/// takes none of them away.
#[test]
fn clearing_a_file_keeps_its_late_samples_and_failed_reads() {
    let mut e = Engine::default();
    let at_open = e.disk_trouble_at_open();
    // Every read after the overview's fails, so nothing is ever cached.
    let opened = std::sync::atomic::AtomicBool::new(false);
    let audio = soundcraft_mix::open_streamed_mono(
        Path::new("take.mxf"),
        48_000,
        4_800,
        move |_, n| {
            if opened.swap(true, std::sync::atomic::Ordering::Relaxed) { Err("unreadable".into()) } else { Ok(vec![0.25; n]) }
        },
        None,
    )
    .unwrap();
    let s = e.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let source = SourceId(s.alloc());
    s.sources.push(Source {
        id: source,
        name: "take".into(),
        path: "take.mxf".into(),
        channels: 1,
        frames: 4_800,
        sample_rate: 48_000,
        format: FileFormat::Wav,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: false,
    });
    s.pool.insert(source, Arc::clone(&audio));
    let clip = Clip::audio(s.new_clip_id(), "take", source, 0, 0, 4_800);
    s.track_mut(track).and_then(|t| t.playlist_mut()).unwrap().clips = vec![clip];
    let played = e.session_arc();
    let range = Range::new(0, 512);
    // As an export reads it, then as playback does.
    soundcraft_mix::render_clips(&played, track, range);
    std::thread::spawn(move || {
        soundcraft_mix::mark_audio_thread();
        soundcraft_mix::render_clips(&played, track, range);
    })
    .join()
    .unwrap();
    let before = usage(e.session(), at_open);
    assert!(before.late_samples > 0 && before.failed_reads > 0, "{before:?}");

    e.execute("clip.clear", &json!({"sources": [source], "with_clips": true})).unwrap();
    let after = usage(e.session(), at_open);
    assert_eq!(after.streamed_files, 0);
    assert!(after.late_samples >= before.late_samples && after.failed_reads >= before.failed_reads, "{before:?} then {after:?}");
}
