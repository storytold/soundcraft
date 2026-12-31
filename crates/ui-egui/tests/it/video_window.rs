//! A Video window message reads without a pointer: one too long for the picture in its own row above
//! it, one over the picture as a label for assistive technology, and each of them once.

use egui::accesskit::Role;
use egui::{Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use soundcraft_model::{ChannelFormat, Clip, Session, SourceId, TrackKind, VideoSource};
use soundcraft_ui_egui::{Services, SoundApp, video_track, video_window};

const SCREEN: egui::Vec2 = vec2(400.0, 200.0);

/// The Video window, burn-in on, over a session set up by `setup`.
fn harness(setup: impl FnOnce(&mut Session)) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    setup(engine.session_mut());
    let mut app = SoundApp::new(engine, None, Services::default());
    app.ui.show_video = true;
    app.ui.video_burn_in = true;
    let mut h = Harness::builder().with_size(SCREEN).build_ui_state(|ui, app: &mut SoundApp| video_window::show(app, &ui.ctx().clone()), app);
    h.run_steps(5);
    h
}

/// Where the picture is: its "Video" image node.
fn picture(h: &Harness<'static, SoundApp>) -> Rect {
    let mut images = h.query_all_by_label("Video").filter(|n| n.accesskit_node().role() == Role::Image);
    let rect = images.next().expect("the picture").rect();
    assert!(images.next().is_none(), "one picture");
    rect
}

/// A movie offline for `why`, the playhead on its clip.
fn offline_movie(s: &mut Session, why: &str) {
    let track = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
    let movie = SourceId(s.alloc());
    s.videos.push(VideoSource {
        id: movie,
        name: "m.mov".into(),
        path: "/nonexistent/m.mov".into(),
        width: 64,
        height: 36,
        frame_rate: 24.0,
        duration: 2.0,
        codec: "hevc".into(),
        offline: Some(why.into()),
    });
    let clip = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip::video(clip, "m", movie, 0, 0, 96_000));
}

#[test]
fn a_message_too_long_for_the_picture_is_read_once_in_its_own_row() {
    let why = "pictures of this kind are not supported yet; ".repeat(12);
    let h = harness(|s| offline_movie(s, &why));
    let shown: Vec<Rect> = h.query_all_by_label(&why).map(|n| n.rect()).collect();
    assert_eq!(shown.len(), 1, "the reason once, whole, with no hover or focus: {shown:?}");
    let screen = Rect::from_min_size(egui::Pos2::ZERO, SCREEN);
    assert!(screen.contains_rect(shown[0]), "{:?} inside the screen", shown[0]);
    let picture = picture(&h);
    assert!(shown[0].max.y <= picture.min.y, "{:?} above the picture {picture:?}", shown[0]);
    let header = h.get_by_label("Timecode burn-in").rect();
    assert!(shown[0].min.y >= header.max.y, "{:?} in its own row, below the header {header:?}", shown[0]);
}

#[test]
fn a_short_reason_over_the_picture_is_read_once() {
    // The status row reads it too, so the picture doesn't add it again.
    let h = harness(|s| offline_movie(s, "file not found"));
    let shown: Vec<Rect> = h.query_all_by_label("file not found").map(|n| n.rect()).collect();
    assert_eq!(shown.len(), 1, "the reason once: {shown:?}");
    let header = h.get_by_label("Timecode burn-in").rect();
    assert!(shown[0].min.y < header.max.y, "{:?} is the status text in the header {header:?}", shown[0]);
}

#[test]
fn a_message_over_the_picture_is_given_to_assistive_technology() {
    // Offline with no clip at the playhead: the status row is empty and the message is painted only.
    let h = harness(|s| s.edit.set_flag(video_track::OFFLINE_FLAG, true));
    let shown: Vec<Rect> = h.query_all_by_label("Video Track Offline").map(|n| n.rect()).collect();
    assert_eq!(shown.len(), 1, "the painted message once: {shown:?}");
    let picture = picture(&h);
    assert!(picture.contains_rect(shown[0]), "{:?} over the picture {picture:?}", shown[0]);
}
