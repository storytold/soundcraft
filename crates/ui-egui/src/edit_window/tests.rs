use super::*;
use crate::MainWindow;
use egui::accesskit::Role;
use egui_kittest::{
    Harness,
    kittest::{NodeT, Queryable},
};

fn expected_timeline_clip_label(s: &Session, clip: &Clip, kind: &str) -> String {
    let format = s.edit.main_counter;
    let start = s.format_position(clip.start, format);
    let length = soundcraft_time::format_length(clip.start, clip.length, format, s.sample_rate, &s.tempo, s.frame_rate);
    format!("{}, {kind}, Start: {start}, Length: {length}", clip.name)
}

/// The number of list items whose label contains `part`. Other panels may name the same clip.
fn timeline_items(h: &Harness<'_, SoundApp>, part: &str) -> usize {
    use egui_kittest::kittest::NodeT;
    h.query_all_by_label_contains(part).filter(|n| n.accesskit_node().role() == Role::ListItem).count()
}

#[test]
fn the_demo_timeline_exposes_only_visible_settled_clips_with_their_selection() {
    use egui_kittest::kittest::NodeT;

    let mut h = harness_with(soundcraft_engine::demo::demo_engine());
    let (audio_id, audio, midi_id, midi) = {
        let s = h.state().engine.session();
        let audio = s.track_by_name("Kick").unwrap();
        let midi = s.track_by_name("Keys").unwrap();
        (audio.id, audio.clips()[0].clone(), midi.id, midi.clips()[0].clone())
    };
    {
        let s = h.state_mut().engine.session_mut();
        let mut offscreen = audio.clone();
        offscreen.id = s.new_clip_id();
        offscreen.start = 100_000_000;
        offscreen.name = "Offscreen demo clip".into();
        s.track_mut(audio_id).unwrap().playlist_mut().unwrap().clips.push(offscreen);
        s.edit.selected_clips.clear();
        s.edit.selected_tracks = vec![midi_id];
        s.edit.selection = midi.range();
        s.edit.main_counter = TimeFormat::Samples;
    }
    h.state_mut().run("edit.tool", json!({"tool": "grabber"})).unwrap();
    h.run_steps(2);

    let tl = timeline(&h);
    let s = h.state().engine.session();
    let row_for = |id| row(&h, row_ids(&h).iter().position(|row_id| *row_id == id).unwrap());
    let audio_lane = lane_rect(s, s.track(audio_id).unwrap(), row_for(audio_id), tl);
    let midi_lane = lane_rect(s, s.track(midi_id).unwrap(), row_for(midi_id), tl);
    let audio_bounds = super::clips::clip_rect(s, tl, audio_lane, &audio).intersect(tl);
    let midi_painted = super::clips::clip_rect(s, tl, midi_lane, &midi);
    assert!(midi_painted.right() > tl.right(), "the MIDI fixture must cross the viewport edge");
    let (audio_label, midi_label) = (expected_timeline_clip_label(s, &audio, "Audio"), expected_timeline_clip_label(s, &midi, "MIDI"));
    let a = h.query_by_role_and_label(Role::ListItem, &audio_label).unwrap();
    let m = h.query_by_role_and_label(Role::ListItem, &midi_label).unwrap();
    let (audio_node, midi_node) = (a.accesskit_node(), m.accesskit_node());
    assert_eq!(a.rect(), audio_bounds);
    assert_eq!(m.rect(), midi_painted.intersect(tl));
    assert_eq!((audio_node.is_selected(), midi_node.is_selected()), (Some(false), Some(true)));
    assert!(audio_node.is_read_only() && midi_node.is_read_only());
    assert!(!audio_node.is_focused() && !midi_node.is_focused());
    assert_eq!(timeline_items(&h, "Offscreen demo clip"), 0);
    let (audio_node_id, midi_node_id) = (audio_node.id(), midi_node.id());
    assert_ne!(audio_node_id, midi_node_id);

    // The clip list is passive: an ordinary Grabber click still hits the underlying timeline.
    click(&mut h, audio_bounds.center());
    h.run_steps(2);
    assert!(h.state().engine.session().edit.selected_clips.contains(&audio.id));
    let a = h.query_by_role_and_label(Role::ListItem, &audio_label).unwrap().accesskit_node();
    let m = h.query_by_role_and_label(Role::ListItem, &midi_label).unwrap().accesskit_node();
    assert_eq!((a.id(), m.id()), (audio_node_id, midi_node_id));
    assert_eq!((a.is_selected(), m.is_selected()), (Some(true), Some(false)));
}

#[test]
fn a_settled_timeline_clip_describes_mute_and_both_lock_states() {
    use egui::accesskit::Action;
    use egui_kittest::kittest::NodeT;

    let mut h = harness_with(soundcraft_engine::demo::demo_engine());
    let session = h.state().engine.session();
    let clip = &session.track_by_name("Kick").unwrap().clips()[0];
    let id = clip.id;
    let label = expected_timeline_clip_label(session, clip, "Audio");
    let original = h.get_by_role_and_label(Role::ListItem, &label).accesskit_node().id();
    for (muted, edit_locked, time_locked, expected) in [
        (false, false, false, None),
        (true, false, false, Some("Mute")),
        (false, true, false, Some("Edit locked")),
        (false, false, true, Some("Time locked")),
        (false, true, true, Some("Edit locked, Time locked")),
        (true, true, true, Some("Mute, Edit locked, Time locked")),
        (false, false, false, None),
    ] {
        let clip = h.state_mut().engine.session_mut().find_clip_mut(id).unwrap();
        clip.muted = muted;
        clip.edit_locked = edit_locked;
        clip.time_locked = time_locked;
        h.run_steps(2);
        let item = h.get_by_role_and_label(Role::ListItem, &label);
        let node = item.accesskit_node();
        assert_eq!(node.id(), original);
        assert_eq!(node.description().as_deref(), expected);
        assert!(node.is_read_only());
        assert!(!node.is_focused() && !node.data().supports_action(Action::Focus));
        assert!(!node.data().supports_action(Action::Click));
    }

    crate::fonts::add_bundled_han_for_test(&h.ctx);
    for (language, translated_mute) in
        [(crate::localization::Language::PortugueseBrazil, "Silenciar"), (crate::localization::Language::SimplifiedChinese, "\u{9759}\u{97f3}")]
    {
        let localized_label = {
            let session = h.state().engine.session();
            let clip = &session.track_by_name("Kick").unwrap().clips()[0];
            let format = session.edit.main_counter;
            let start = session.format_position(clip.start, format);
            let length = soundcraft_time::format_length(clip.start, clip.length, format, session.sample_rate, &session.tempo, session.frame_rate);
            format!("{}, {}, {}: {}, {}: {}", clip.name, language.text("Audio"), language.text("Start"), start, language.text("Length"), length)
        };
        h.state_mut().ui.language = language;
        let clip = h.state_mut().engine.session_mut().find_clip_mut(id).unwrap();
        clip.muted = true;
        clip.edit_locked = true;
        clip.time_locked = true;
        h.run_steps(2);
        let items = h.query_all_by_role_and_label(Role::ListItem, &localized_label).collect::<Vec<_>>();
        assert_eq!(items.len(), 1, "the localized Kick clip label is unique");
        let item = items.into_iter().next().unwrap();
        let node = item.accesskit_node();
        let expected = format!("{}, {}, {}", language.text("Mute"), language.text("Edit locked"), language.text("Time locked"));
        assert_eq!(node.description().as_deref(), Some(expected.as_str()));
        assert_eq!(node.id(), original);
        assert_eq!(language.text("Mute"), translated_mute);
        assert_ne!(translated_mute, "Mute");
        assert!(node.is_read_only());
        assert!(!node.is_focused() && !node.data().supports_action(Action::Focus));
        assert!(!node.data().supports_action(Action::Click));
    }
}

#[test]
fn the_timeline_exposes_one_clipped_node_for_a_settled_video_clip() {
    use egui_kittest::kittest::NodeT;
    use soundcraft_model::{ChannelFormat, SourceId, VideoSource};

    let mut engine = soundcraft_engine::demo::demo_engine();
    let (track, video, audio_track, audio) = {
        let s = engine.session_mut();
        s.edit.main_counter = TimeFormat::Samples;
        // Hats starts at bar zero and is visible at the tight zoom used for the video clip.
        let hats = s.track_by_name("Hats").unwrap();
        let (audio_track, audio) = (hats.id, hats.clips()[0].clone());
        let track = s.add_track(TrackKind::Video, ChannelFormat::Mono, Some("Picture"));
        let index = s.tracks.iter().position(|row| row.id == track).unwrap();
        s.tracks[..=index].rotate_right(1);
        let source = SourceId(s.alloc());
        // Synthetic clip metadata only. The offline track does not request thumbnails.
        s.videos.push(VideoSource {
            id: source,
            name: "synthetic.mov".into(),
            path: "synthetic.mov".into(),
            width: 64,
            height: 48,
            frame_rate: 24.0,
            duration: 60.0,
            codec: "h264".into(),
            offline: None,
        });
        let video = Clip::video(s.new_clip_id(), "Visible picture clip", source, 0, 24_000, 960_000);
        let offscreen = Clip::video(s.new_clip_id(), "Offscreen picture clip", source, 0, 100_000_000, 24_000);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.extend([video.clone(), offscreen]);
        s.edit.selected_clips.clear();
        s.edit.selected_tracks.clear();
        s.edit.selection = Range::new(0, 0);
        (track, video, audio_track, audio)
    };
    engine.execute("video.online", &json!({"value": false})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "trim"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    engine.execute("view.zoom_set", &json!({"samples_per_px": 400})).unwrap();
    engine.execute("view.scroll", &json!({"to": 0})).unwrap();
    let mut h = harness_with(engine);

    let tl = timeline(&h);
    let s = h.state().engine.session();
    let row_for = |id| row(&h, row_ids(&h).iter().position(|row_id| *row_id == id).unwrap());
    let lane = lane_rect(s, s.track(track).unwrap(), row_for(track), tl);
    let audio_lane = lane_rect(s, s.track(audio_track).unwrap(), row_for(audio_track), tl);
    let painted = super::clips::clip_rect(s, tl, lane, &video);
    assert!(painted.right() > tl.right(), "the video fixture must cross the viewport edge");
    let label = expected_timeline_clip_label(s, &video, "Video");
    let audio_bounds = super::clips::clip_rect(s, tl, audio_lane, &audio).intersect(tl);
    assert!(audio_bounds.is_positive(), "the audio control must overlap the viewport");
    let audio_label = expected_timeline_clip_label(s, &audio, "Audio");
    let node = h.query_by_role_and_label(Role::ListItem, &label).unwrap();
    let list = node.parent().unwrap().accesskit_node();
    let neighbor = h.query_by_role_and_label(Role::ListItem, &audio_label).unwrap();
    assert_eq!(list.role(), Role::List);
    assert_ne!(list.id(), neighbor.parent().unwrap().accesskit_node().id());
    assert_eq!(neighbor.rect(), audio_bounds);
    assert_eq!(node.rect(), painted.intersect(tl));
    assert_eq!(timeline_items(&h, "Visible picture clip"), 1);
    assert_eq!(timeline_items(&h, "Offscreen picture clip"), 0);
    let node = node.accesskit_node();
    assert!(node.is_read_only() && !node.is_focused());
    assert_eq!(node.is_selected(), Some(false));
    let node_id = node.id();

    h.state_mut().run("edit.select", json!({"clips": [video.id.0]})).unwrap();
    h.run_steps(2);
    let selected = h.query_by_role_and_label(Role::ListItem, &label).unwrap().accesskit_node();
    assert_eq!((selected.id(), selected.is_selected()), (node_id, Some(true)));

    // The trim preview has the same clip ID but must not announce unsettled bounds or length.
    let from = pos2(painted.left() + 2.0, painted.center().y);
    let to = from + vec2(60.0, 0.0);
    hold_drag(&mut h, from, to);
    let s = h.state().engine.session();
    let preview = super::clips::trim_drag_preview(s, &video, h.state().gesture.as_ref()).expect("video trim must produce a preview");
    assert!(preview.start > video.start);
    assert_eq!(s.find_clip(video.id).unwrap().1, &video);
    assert_eq!(timeline_items(&h, "Visible picture clip"), 0);

    h.drop_at(to);
    h.run_steps(2);
    let s = h.state().engine.session();
    let settled = s.find_clip(video.id).unwrap().1;
    assert_eq!(settled, &preview);
    let new_label = expected_timeline_clip_label(s, settled, "Video");
    let node = h.query_by_role_and_label(Role::ListItem, &new_label).unwrap();
    assert_eq!(node.accesskit_node().id(), node_id);
    assert_eq!(node.rect(), super::clips::clip_rect(s, tl, lane, settled).intersect(tl));
    assert_eq!(timeline_items(&h, "Visible picture clip"), 1);
}

#[test]
fn alternate_playlist_clips_stay_in_their_own_accessible_lane() {
    use egui_kittest::kittest::NodeT;

    let mut engine = soundcraft_engine::demo::demo_engine();
    let track = engine.session().track_by_name("Kick").unwrap().id;
    engine.execute("track.playlist_duplicate", &json!({"track": track.0, "name": "Duplicate Kick take"})).unwrap();
    engine.session_mut().track_mut(track).unwrap().playlists[0].clips[0].muted = true;
    let (main_name, alt_name, clip_label) = {
        let s = engine.session();
        let t = s.track(track).unwrap();
        let active = t.playlist().unwrap();
        let alternate = &t.playlists[0];
        let label = expected_timeline_clip_label(s, &active.clips[0], "Audio");
        assert_eq!(label, expected_timeline_clip_label(s, &alternate.clips[0], "Audio"));
        assert_ne!(active.name, alternate.name);
        (active.name.clone(), alternate.name.clone(), label)
    };
    let mut h = harness_with(engine);
    let waveform_ids = |h: &Harness<'_, SoundApp>| {
        let main = h.query_by_role_and_label(Role::ListItem, &clip_label).unwrap();
        let lane = main.parent().unwrap().accesskit_node();
        assert_eq!(lane.role(), Role::List);
        assert!(lane.label().is_none(), "the waveform lane keeps its passive unnamed list");
        assert!(h.query_by_role_and_label(Role::List, &main_name).is_none());
        assert!(h.query_by_role_and_label(Role::List, &alt_name).is_none());
        (lane.id(), main.accesskit_node().id())
    };
    let before = waveform_ids(&h);
    h.state_mut().run("track.view", json!({"track": track.0, "view": "playlists"})).unwrap();
    h.run_steps(2);

    let playlist_ids = |h: &Harness<'_, SoundApp>| {
        let main_lane = h.query_by_role_and_label(Role::List, &main_name).unwrap();
        let alt_lane = h.query_by_role_and_label(Role::List, &alt_name).unwrap();
        let main = main_lane.query_by_role_and_label(Role::ListItem, &clip_label).unwrap();
        let alternate = alt_lane.query_by_role_and_label(Role::ListItem, &clip_label).unwrap();
        let main_ids = (main_lane.accesskit_node().id(), main.accesskit_node().id());
        let alt_ids = (alt_lane.accesskit_node().id(), alternate.accesskit_node().id());
        assert_ne!(main_ids.0, alt_ids.0);
        assert_ne!(main_ids.1, alt_ids.1);
        assert!(main_lane.rect().bottom() <= alt_lane.rect().top());
        assert!(alt_lane.rect().contains_rect(alternate.rect()));
        assert_eq!(alternate.accesskit_node().description().as_deref(), Some("Mute"));
        (main_ids, alt_ids)
    };
    let named_ids = playlist_ids(&h);
    assert_eq!(named_ids.0, before);
    h.run_steps(2);
    assert_eq!(playlist_ids(&h), named_ids);

    h.state_mut().run("track.view", json!({"track": track.0, "view": "waveform"})).unwrap();
    h.run_steps(2);
    assert_eq!(waveform_ids(&h), before);
}

/// A trim cannot snap to the clip's own old boundary in Clips/Markers mode.
#[test]
fn clips_markers_trim_ignores_the_trimmed_clip() {
    let mut s = Session::default();
    let track = s.add_track(TrackKind::Midi, soundcraft_model::ChannelFormat::Mono, None);
    let clip = Clip::midi(s.new_clip_id(), "Notes", 1_000, 1_000, soundcraft_midi::Sequence::default());
    let clip_id = clip.id;
    s.track_mut(track).and_then(Track::playlist_mut).unwrap().clips.push(clip);
    s.add_marker("Inside", soundcraft_model::MarkerKind::Marker, 1_500, 1_500);
    s.add_marker("Target", soundcraft_model::MarkerKind::Marker, 2_500, 2_500);
    s.edit.edit_mode = soundcraft_model::EditMode::Grid;
    s.edit.grid_clips_markers = true;

    assert_eq!(super::drag::drag_snap(&s, 2_100, false), 2_000);
    assert_eq!(super::drag::drag_snap_excluding(&s, 2_100, false, &[clip_id]), 2_500);
    assert_eq!(super::drag::trim_drag_snap(&s, clip_id, 1_000, true, false), 1_000);
    assert_eq!(super::drag::trim_drag_snap(&s, clip_id, 2_000, false, false), 2_000);
}

/// The height at which the line of a lane whose value never changes is drawn.
fn lane_line(s: &Session, track: soundcraft_model::TrackId, param: &AutoParam) -> f32 {
    let lane = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 100.0));
    let h = Harness::builder()
        .with_context_setup(|ctx| crate::fonts::install(ctx, true))
        .build_ui(|ui| super::draw_automation(ui.painter(), s, s.track(track).unwrap(), param, lane, lane, None));
    let lines = h.output().shapes.iter().filter_map(|x| if let egui::Shape::Path(line) = &x.shape { Some(&line.points) } else { None });
    let heights: Vec<f32> = lines.flatten().map(|p| p.y).collect();
    assert!(heights.iter().all(|y| *y == heights[0]), "{param:?}: {heights:?}");
    heights[0]
}

#[test]
fn a_lane_without_automation_runs_at_the_value_of_its_control() {
    let mut s = Session::default();
    let bus = s.add_bus("Verb", soundcraft_model::ChannelFormat::Stereo);
    let id = s.add_track(TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, None);
    let mixer = &mut s.track_mut(id).unwrap().mixer;
    (mixer.volume_db, mixer.pan[0], mixer.mute) = (-6.0, 0.5, true);
    let send = soundcraft_model::SendSlot::new(soundcraft_model::Route::Bus(bus));
    mixer.sends[1] = Some(soundcraft_model::SendSlot { level_db: -24.0, pan: -0.5, mute: true, ..send });
    let mut insert = soundcraft_model::Insert::new("compressor");
    insert.params.insert("threshold".into(), -30.0);
    mixer.inserts[2] = Some(insert);
    let plugin = |param: &str| AutoParam::Plugin { slot: 2, param: param.into() };
    let release = soundcraft_dsp::plugin_info("compressor").unwrap().param("release").unwrap().default;
    for (param, value) in [
        (AutoParam::Volume, -6.0),
        (AutoParam::Pan(0), 0.5),
        (AutoParam::Mute, 1.0),
        (AutoParam::SendLevel(1), -24.0),
        (AutoParam::SendPan(1), -0.5),
        (AutoParam::SendMute(1), 1.0),
        (plugin("threshold"), -30.0),
        // Not stored with the insert, so the plugin runs at its default.
        (plugin("release"), release),
    ] {
        let mut written = s.clone();
        written.track_mut(id).unwrap().lane_mut(&param).set_point(0, value);
        assert_eq!(lane_line(&s, id, &param), lane_line(&written, id, &param), "{param:?}");
    }
}

/// The painted header selectors are interactive controls; their accessible name is the field
/// they edit, not the short value text ("Read", "Waveform") painted inside them.
#[test]
fn track_header_selectors_have_accessible_names() {
    let mut h = Harness::builder().with_context_setup(|ctx| crate::fonts::install(ctx, true)).build_ui(|ui| {
        let view = Rect::from_min_size(Pos2::ZERO, vec2(60.0, 17.0));
        super::header_selector(ui, view, egui::Id::unique("test-view"), "Waveform", Color32::WHITE, true, "Track view", 0);
        let mode = Rect::from_min_size(pos2(0.0, 20.0), vec2(60.0, 17.0));
        super::header_selector(ui, mode, egui::Id::unique("test-mode"), "Read", Color32::WHITE, true, "Automation mode", 0);
    });
    h.run();
    assert!(h.query_by_role_and_label(Role::ComboBox, "Track view").is_some());
    assert!(h.query_by_role_and_label(Role::ComboBox, "Automation mode").is_some());
}

/// The last Edit status message can be read again without becoming a second live announcement or Tab stop.
#[test]
fn edit_status_message_is_a_stable_non_live_label() {
    let mut h = harness_with(soundcraft_engine::demo::demo_engine());
    let first = "Cannot record: no MIDI input device is connected";
    h.state_mut().ui.status = first.into();
    h.state_mut().ui.announcement = first.into();
    h.state_mut().ui.announcements = 1;
    h.run_steps(2);

    let first_label = h.get_by_role_and_label(Role::Label, first);
    let first_node = first_label.accesskit_node();
    let id = first_node.id();
    assert_eq!(first_node.value().as_deref(), Some(first), "a Label exposes its text as its AccessKit value");
    assert_eq!(first_node.data().live(), None, "the readable label is not another live region");
    assert!(!first_node.data().supports_action(egui::accesskit::Action::Focus), "the label does not add a Tab stop");
    assert_eq!(
        h.query_all_by_label(first)
            .filter(|node| {
                let node = node.accesskit_node();
                node.role() == Role::Status && node.data().live() == Some(egui::accesskit::Live::Polite)
            })
            .count(),
        1,
        "the explicit polite announcement remains a single live region"
    );

    h.run_steps(2);
    assert_eq!(h.get_by_role_and_label(Role::Label, first).accesskit_node().id(), id, "unchanged frames keep the same node identity");

    let second = "Imported 3 audio files";
    h.state_mut().ui.status = second.into();
    h.state_mut().ui.announcement = second.into();
    h.state_mut().ui.announcements = 2;
    h.run_steps(2);
    let second_label = h.get_by_role_and_label(Role::Label, second);
    assert_eq!(second_label.accesskit_node().id(), id, "a changed message updates the stable label");
    assert_eq!(
        h.query_all_by_label(second)
            .filter(|node| {
                let node = node.accesskit_node();
                node.role() == Role::Status && node.data().live() == Some(egui::accesskit::Live::Polite)
            })
            .count(),
        1,
        "the changed message still has one polite announcement"
    );

    h.state_mut().ui.status.clear();
    h.state_mut().ui.announcement.clear();
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Label, second).is_none(), "clearing the status removes its readable label");
    assert!(h.query_by_role_and_label(Role::Status, second).is_none(), "clearing the status removes the old announcement node");
}

/// Repeated per-track selectors and toggles must name their track and publish their current
/// value; a screen reader otherwise sees several identical "Solo" or "Track view" controls.
#[test]
fn repeated_track_controls_are_named_and_valued_per_track() {
    let mut h = harness_with(soundcraft_engine::demo::demo_engine());
    for name in ["Kick", "Snare"] {
        let view_label = format!("Track view for {name}");
        let view = h.query_by_role_and_label(Role::ComboBox, &view_label).unwrap_or_else(|| panic!("missing track view for {name}"));
        assert_eq!(view.value().as_deref(), Some("waveform"), "track view value for {name}");
        let voice_label = format!("Voice for {name}");
        let voice = h.query_by_role_and_label(Role::ComboBox, &voice_label).unwrap_or_else(|| panic!("missing voice for {name}"));
        assert_eq!(voice.value().as_deref(), Some("dyn"), "voice value for {name}");
        let mode_label = format!("Automation mode for {name}");
        let mode = h.query_by_role_and_label(Role::ComboBox, &mode_label).unwrap_or_else(|| panic!("missing automation mode for {name}"));
        assert_eq!(mode.value().as_deref(), Some("read"), "automation value for {name}");
        for label in ["Record enable", "Input monitoring", "Solo", "Mute"] {
            assert!(h.query_by_label(&format!("{label} for {name}")).is_some(), "missing {label} for {name}");
        }
    }
    assert!(h.query_all_by_label_contains("Track view for").count() >= 2, "both visible tracks expose their own control");

    // The Mix window repeats the same controls per strip; those names must be track-qualified
    // too, and the automation selector must publish its value rather than only a tooltip.
    h.state_mut().ui.window = crate::MainWindow::Mix;
    h.run_steps(5);
    for name in ["Kick", "Snare"] {
        let mode_label = format!("Automation mode for {name}");
        let mode = h.query_by_role_and_label(Role::ComboBox, &mode_label).unwrap_or_else(|| panic!("missing mix automation mode for {name}"));
        assert_eq!(mode.value().as_deref(), Some("auto read"), "mix automation value for {name}");
        for label in ["Input", "Output", "Group", "Record enable", "Input monitoring", "Solo", "Mute", "Insert A", "a, Send A"] {
            assert!(h.query_by_label(&format!("{label} for {name}")).is_some(), "missing mix {label} for {name}");
        }
    }
    // A used send's level is another per-track control; it must name its track too.
    assert!(h.query_by_label_contains(", Send A level for Snare").is_some(), "missing mix send A level for Snare");
}

/// Every track's comments editor carries its own name, so label queries and screen readers can
/// tell two tracks apart instead of seeing several identical "Comments" fields.
#[test]
fn every_track_comments_field_is_named_for_its_track() {
    let engine = soundcraft_engine::demo::demo_engine();
    let tracks: Vec<Track> = engine.session().tracks.iter().take(2).cloned().collect();
    assert_eq!(tracks.len(), 2);
    let names: Vec<String> = tracks.iter().map(|t| format!("Comments for {}", t.name)).collect();
    let app = SoundApp::new(engine, None, crate::Services::default());
    let mut h = Harness::new_ui_state(
        move |ui, app: &mut SoundApp| {
            for (i, track) in tracks.iter().enumerate() {
                let r = Rect::from_min_size(pos2(i as f32 * 200.0, 0.0), vec2(180.0, 80.0));
                header_column(app, ui, track, "comments", r);
            }
        },
        app,
    );
    h.run();
    for name in &names {
        assert!(h.query_by_label(name).is_some(), "missing comments field {name}");
    }
}

/// The comments column shows a box only while its field has the focus, and a click low in the column gives it that.
#[test]
fn the_comments_box_shows_only_while_it_is_edited() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(180.0, 80.0));
    let mut h = Harness::new_ui_state(
        move |ui, app: &mut SoundApp| {
            let track = app.engine.session().tracks[0].clone();
            header_column(app, ui, &track, "comments", r);
        },
        app,
    );
    let boxed = |h: &Harness<SoundApp>| h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(b) if b.stroke.width > 0.0));
    h.run();
    assert!(!boxed(&h), "an untouched comment shows no box");
    let low = pos2(r.center().x, r.max.y - 8.0);
    h.hover_at(low);
    h.drag_at(low);
    h.drop_at(low);
    h.run_steps(3);
    assert!(boxed(&h), "clicking the column shows the box");
}

#[test]
fn a_text_pasted_into_the_comments_column_ends_where_a_comment_does() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let name = format!("Comments for {}", app.engine.session().tracks[0].name);
    let mut h = Harness::new_ui_state(
        |ui, app: &mut SoundApp| {
            let track = app.engine.session().tracks[0].clone();
            header_column(app, ui, &track, "comments", Rect::from_min_size(pos2(0.0, 0.0), vec2(180.0, 80.0)));
        },
        app,
    );
    h.run();
    h.get_by_label(&name).focus();
    h.run();
    h.event(egui::Event::Paste("é\n".repeat(3_000)));
    h.run();
    assert_eq!(h.state().engine.session().tracks[0].comments.chars().count(), soundcraft_model::MAX_COMMENT_CHARS);
}

#[test]
fn automation_id_round_trips_for_high_slots() {
    for slot in [0u8, 25, 26, 155, 156, 255] {
        for p in [AutoParam::SendLevel(slot), AutoParam::SendPan(slot), AutoParam::SendMute(slot), AutoParam::Plugin { slot, param: "trim".into() }] {
            assert_eq!(soundcraft_model::parse_auto_param(&automation_id(&p)), Some(p));
        }
    }
}

#[test]
fn follow_jumps_to_offscreen_playhead_while_playing() {
    // Steady view, follow mode, playhead left the screen: jump to it.
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: true,
            playhead_visible: false,
            cur: 1_000,
            last_scroll: 1_000,
            last_follow_to: None,
            hold: false,
            pos: 96_000
        }),
        (false, Some(96_000))
    );
}

#[test]
fn follow_leaves_onscreen_playhead_alone() {
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: true,
            playhead_visible: true,
            cur: 1_000,
            last_scroll: 1_000,
            last_follow_to: None,
            hold: false,
            pos: 96_000
        }),
        (false, None)
    );
}

#[test]
fn follow_never_scrolls_when_stopped_nor_in_free_modes() {
    assert_eq!(
        follow_update(FollowFrame {
            playing: false,
            mode_follow: true,
            playhead_visible: false,
            cur: 1_000,
            last_scroll: 1_000,
            last_follow_to: None,
            hold: false,
            pos: 96_000
        }),
        (false, None)
    );
    // `none`/`after_playback` never follow, even with a steady view.
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: false,
            playhead_visible: false,
            cur: 1_000,
            last_scroll: 1_000,
            last_follow_to: None,
            hold: false,
            pos: 96_000
        }),
        (false, None)
    );
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: false,
            playhead_visible: false,
            cur: 9_000,
            last_scroll: 1_000,
            last_follow_to: None,
            hold: false,
            pos: 96_000
        }),
        (false, None)
    );
}

#[test]
fn outside_view_move_pauses_the_follow() {
    // The view moved and it was not our own jump: pause, no jump.
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: true,
            playhead_visible: false,
            cur: 9_000,
            last_scroll: 1_000,
            last_follow_to: None,
            hold: false,
            pos: 96_000
        }),
        (true, None)
    );
    // A held view stays held while it sits still elsewhere.
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: true,
            playhead_visible: false,
            cur: 9_000,
            last_scroll: 9_000,
            last_follow_to: None,
            hold: true,
            pos: 96_000
        }),
        (true, None)
    );
}

#[test]
fn own_follow_jump_is_not_mistaken_for_a_takeover() {
    // The scroll equals the target we issued last frame: keep following.
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: true,
            playhead_visible: false,
            cur: 96_000,
            last_scroll: 1_000,
            last_follow_to: Some(96_000),
            hold: false,
            pos: 97_000
        }),
        (false, Some(97_000))
    );
}

#[test]
fn hold_clears_when_playhead_returns_or_transport_stops() {
    assert_eq!(
        follow_update(FollowFrame {
            playing: true,
            mode_follow: true,
            playhead_visible: true,
            cur: 9_000,
            last_scroll: 9_000,
            last_follow_to: None,
            hold: true,
            pos: 96_000
        }),
        (false, None)
    );
    assert_eq!(
        follow_update(FollowFrame {
            playing: false,
            mode_follow: true,
            playhead_visible: false,
            cur: 9_000,
            last_scroll: 9_000,
            last_follow_to: None,
            hold: true,
            pos: 96_000
        }),
        (false, None)
    );
}

#[test]
fn continuous_scroll_tracks_centered_playhead_and_pauses_on_manual_pan() {
    // 1000 px wide at 100 samples/px -> half-window is 50_000 samples.
    assert_eq!(centered_scroll(10_000, 1000.0, 100.0), 0);
    assert_eq!(centered_scroll(200_000, 1000.0, 100.0), 150_000);

    // Stopped: Continuous does not auto-scroll.
    let base = FollowFrame {
        playing: false,
        mode_follow: true,
        playhead_visible: true,
        cur: 0,
        last_scroll: 0,
        last_follow_to: None,
        hold: false,
        pos: 200_000,
    };
    assert_eq!(follow_mode_update(ScrollFollowMode::Continuous, base, 1000.0, 100.0), (false, None));

    // Playing: continuously centres the playhead.
    let playing = FollowFrame { playing: true, ..base };
    assert_eq!(follow_mode_update(ScrollFollowMode::Continuous, playing, 1000.0, 100.0), (false, Some(150_000)));

    // Manual pan away during playback pauses Continuous follow.
    let panned = FollowFrame { cur: 300_000, last_scroll: 150_000, last_follow_to: Some(150_000), pos: 201_000, ..playing };
    assert_eq!(follow_mode_update(ScrollFollowMode::Continuous, panned, 1000.0, 100.0), (true, None));

    // A pan of a pixel or two is a pan too, however slowly the playhead moves: it is not overwritten.
    let nudged = FollowFrame { cur: 150_100, last_scroll: 150_000, last_follow_to: Some(150_000), pos: 200_000, ..playing };
    assert_eq!(follow_mode_update(ScrollFollowMode::Continuous, nudged, 1000.0, 100.0), (true, None));

    // A zoom moved the view off the centre: the caller reports it as seen (`last_scroll == cur`),
    // so it is not a pan and the playhead is centred again.
    let zoomed = FollowFrame { cur: 160_000, last_scroll: 160_000, last_follow_to: Some(150_000), pos: 200_000, ..playing };
    assert_eq!(follow_mode_update(ScrollFollowMode::Continuous, zoomed, 1000.0, 50.0), (false, Some(175_000)));

    // ... but a hold from an earlier pan stays.
    assert_eq!(follow_mode_update(ScrollFollowMode::Continuous, FollowFrame { hold: true, ..zoomed }, 1000.0, 50.0), (true, None));
}

/// A pinch or Cmd+scroll during playback moves the view off the playhead: Continuous scrolling centres it
/// again, and a pan after it still pauses the follow.
#[test]
fn a_pointer_zoom_while_playing_leaves_continuous_scrolling_on() {
    let mut h = harness(2);
    h.state_mut().run("view.zoom_set", json!({"samples_per_px": 100.0})).unwrap();
    h.state_mut().run("options.scrolling", json!({"mode": "continuous"})).unwrap();
    h.state_mut().run("transport.play", json!({"from": 480_000})).unwrap();
    h.run_steps(4);
    let tl = timeline(&h);
    let centred = |h: &Harness<SoundApp>| {
        let x = x_of(h.state().engine.session(), tl, h.state().position());
        (x - tl.center().x).abs() < 2.0
    };
    assert!(centred(&h), "centred before the zoom");
    let scroll = h.state().engine.session().edit.zoom.scroll;
    let away = pos2(tl.min.x + 100.0, row(&h, 0).center().y);
    h.hover_at(away);
    h.event(egui::Event::Zoom(2.0));
    h.run_steps(3);
    let zoom = h.state().engine.session().edit.zoom;
    assert!(zoom.samples_per_px < 100.0, "zoomed in");
    assert!(!h.state().edit_layout.follow_hold, "a zoom is no pan");
    assert!(centred(&h), "the playhead is centred again after the zoom (scroll was {scroll})");
    h.run_steps(3);
    assert!(centred(&h), "and it keeps following");
    scroll_by(&mut h, -30.0);
    h.run_steps(2);
    assert!(h.state().edit_layout.follow_hold, "a pan pauses the follow");
}

/// A pan pauses Continuous scrolling; it takes over again, without a jump, once the playhead has caught up with
/// the middle of the window from its left. After a pan back in time it stays paused.
#[test]
fn continuous_scrolling_resumes_when_the_playhead_catches_up_with_the_middle() {
    let mut h = harness(2);
    h.state_mut().run("view.zoom_set", json!({"samples_per_px": 100.0})).unwrap();
    h.state_mut().run("options.scrolling", json!({"mode": "continuous"})).unwrap();
    // Freeze before playback so rendering the setup frames cannot move the playhead during the pan.
    h.state_mut().advance_test_clock(std::time::Duration::ZERO);
    h.state_mut().run("transport.play", json!({"from": 480_000})).unwrap();
    h.run_steps(4);
    let tl = timeline(&h);
    let x_of_playhead = |h: &Harness<SoundApp>| x_of(h.state().engine.session(), tl, h.state().position());
    let scroll = |h: &Harness<SoundApp>| h.state().engine.session().edit.zoom.scroll;
    let held = |h: &Harness<SoundApp>| h.state().edit_layout.follow_hold;
    let tick = |h: &mut Harness<SoundApp>| {
        h.state_mut().advance_test_clock(std::time::Duration::from_micros(16_667));
        h.step();
    };

    // Panned ahead of the playhead: paused, the playhead left of the middle and in view.
    scroll_by(&mut h, 50.0);
    assert!(held(&h), "a pan pauses the follow");
    assert!(
        x_of_playhead(&h) < tl.center().x - 10.0 && x_of_playhead(&h) > tl.min.x,
        "the playhead is left of the middle: {} in {tl:?}",
        x_of_playhead(&h)
    );
    let panned = scroll(&h);

    // It catches up with the middle: the follow takes over, and the view does not jump.
    let mut steps = 0;
    while held(&h) && steps < 40 {
        assert_eq!(scroll(&h), panned, "paused, the view stays");
        tick(&mut h);
        steps += 1;
    }
    assert!(steps > 1 && !held(&h), "resumed once the playhead reached the middle ({steps} steps)");
    assert!((x_of_playhead(&h) - tl.center().x).abs() < 2.0, "centred again");
    assert!(scroll(&h) - panned < 2_000, "no jump: {panned} -> {}", scroll(&h));
    (0..4).for_each(|_| tick(&mut h));
    assert!((x_of_playhead(&h) - tl.center().x).abs() < 2.0, "and it keeps following");

    // Panned back in time: the playhead is right of the middle, and the follow stays paused.
    scroll_by(&mut h, -50.0);
    assert!(held(&h), "a pan back pauses the follow");
    let panned = scroll(&h);
    (0..10).for_each(|_| tick(&mut h));
    assert!(held(&h) && scroll(&h) == panned, "it stays paused until the view passes the playhead again");
}

#[test]
fn continuous_scrolling_moves_timeline_continuously_during_playback() {
    let mut h = harness(2);
    h.state_mut().run("view.zoom_set", json!({"samples_per_px": 100.0})).unwrap();
    h.state_mut().run("options.scrolling", json!({"mode": "continuous"})).unwrap();
    h.state_mut().run("transport.play", json!({"from": 480_000})).unwrap();
    h.run_steps(4);
    let scroll_1 = h.state().engine.session().edit.zoom.scroll;
    let pos_1 = h.state().position();
    let tl = timeline(&h);
    let x_1 = x_of(h.state().engine.session(), tl, pos_1);
    assert!((x_1 - tl.center().x).abs() < 2.0, "continuous mode should hold playhead centred: x={x_1}, center={}", tl.center().x);

    h.run_steps(6);
    let scroll_2 = h.state().engine.session().edit.zoom.scroll;
    let pos_2 = h.state().position();
    let x_2 = x_of(h.state().engine.session(), tl, pos_2);
    assert!(pos_2 > pos_1 && scroll_2 > scroll_1, "timeline should scroll continuously right-to-left: scroll {scroll_1} -> {scroll_2}");
    assert!((x_2 - tl.center().x).abs() < 2.0, "playhead stays centred as timeline scrolls: x={x_2}, center={}", tl.center().x);
}

/// Cancel Zoom Toggle with Zoom Toggle already off keeps the scroll position a pending toggle-off restores.
#[test]
fn a_cancel_with_zoom_toggle_off_keeps_the_scroll_to_restore() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
    app.edit_layout.zoom_back = Some(120.0);
    let v = app.run("view.zoom_toggle_cancel", json!({})).unwrap();
    assert_eq!(v["canceled"], json!(false));
    assert_eq!(app.edit_layout.zoom_back, Some(120.0));
}

/// #1250: each track header has a track height button that lists the presets and sets the height.
#[test]
fn the_track_height_button_sets_the_tracks_height() {
    let mut h = harness(2);
    h.state_mut().engine.session_mut().edit.selected_tracks.clear();
    let before = h.state().engine.session().tracks[1].height;
    assert_ne!(before, TrackHeight::Large);
    let id = h.state().engine.session().tracks[0].id;
    let name = h.state().engine.session().tracks[0].name.clone();
    h.get_by_label(&format!("Track height for {name}")).click();
    h.run_steps(8);
    assert!(h.query_by_label("extreme").is_some(), "the presets are listed");
    assert!(h.query_by_label("Fit to Window").is_some(), "Fit to Window is listed");
    h.get_by_label("large").click();
    h.run_steps(8);
    let s = h.state().engine.session();
    assert_eq!(s.track(id).map(|t| t.height), Some(TrackHeight::Large));
    assert_eq!(s.tracks[1].height, before, "only the clicked track changes");
}

/// The height button's menu takes the selection and the modifiers held over it: a selected track
/// brings the selection, Alt every shown track, Alt+Shift every selected one.
#[test]
fn the_track_height_menu_reaches_the_selection_and_modifier_targets() {
    let alt_shift = egui::Modifiers::ALT | egui::Modifiers::SHIFT;
    // (modifiers, selected tracks, tracks that change), clicking track 0's button; track 3 is hidden.
    let cases: [(egui::Modifiers, &[usize], &[usize]); 3] =
        [(egui::Modifiers::NONE, &[0, 1], &[0, 1]), (egui::Modifiers::ALT, &[], &[0, 1, 2]), (alt_shift, &[1, 3], &[0, 1, 3])];
    for (mods, selected, changed) in cases {
        let mut h = harness(4);
        let s = h.state_mut().engine.session_mut();
        s.tracks[3].hidden = true;
        s.edit.selected_tracks = selected.iter().map(|&i| s.tracks[i].id).collect();
        let name = s.tracks[0].name.clone();
        h.run_steps(4);
        h.get_by_label(&format!("Track height for {name}")).click();
        h.run_steps(8);
        h.get_by_label("large").click_modifiers(mods);
        h.run_steps(8);
        let large: Vec<usize> = (0..4).filter(|&i| h.state().engine.session().tracks[i].height == TrackHeight::Large).collect();
        assert_eq!(large, changed, "{mods:?} with {selected:?} selected");
    }
}

/// #1250: Fit to Window sizes the targeted track(s) to the Edit window's track area, and the menu
/// marks Fit to Window when Zoom Toggle is showing the track at a fitted height.
#[test]
fn the_track_height_button_fits_tracks_to_the_window() {
    let cases: [(egui::Modifiers, &[usize], &[usize]); 3] =
        [(egui::Modifiers::NONE, &[], &[0]), (egui::Modifiers::NONE, &[0, 1], &[0, 1]), (egui::Modifiers::ALT, &[], &[0, 1, 2])];
    for (mods, selected, changed) in cases {
        let mut h = harness(4);
        let s = h.state_mut().engine.session_mut();
        s.tracks[3].hidden = true;
        let before: Vec<TrackHeight> = s.tracks.iter().map(|t| t.height).collect();
        s.edit.selected_tracks = selected.iter().map(|&i| s.tracks[i].id).collect();
        let name = s.tracks[0].name.clone();
        h.run_steps(4);
        let view_h = super::track_area(h.state(), super::layout::rect(h.state().edit_layout.body)).height();
        let want = ((view_h - changed.len() as f32 * super::layout::GUTTER) / changed.len() as f32).floor();
        h.get_by_label(&format!("Track height for {name}")).click();
        h.run_steps(8);
        h.get_by_label("Fit to Window").click_modifiers(mods);
        h.run_steps(8);
        let s = h.state().engine.session();
        for (i, &prev) in before.iter().enumerate() {
            if changed.contains(&i) {
                assert_eq!(s.tracks[i].height, TrackHeight::Fit(want as u16), "track {i} fits with {mods:?} and {selected:?} selected");
            } else {
                assert_eq!(s.tracks[i].height, prev, "track {i} unchanged with {mods:?} and {selected:?} selected");
            }
        }
        if mods.is_none() && selected.is_empty() {
            h.get_by_label(&format!("Track height for {name}")).click();
            h.run_steps(8);
            assert_eq!(h.get_by_label("Fit to Window").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
        }
    }

    let mut h = harness(2);
    let id = h.state().engine.session().tracks[0].id;
    let name = h.state().engine.session().tracks[0].name.clone();
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![id];
    h.run_steps(4);
    h.state_mut().run("view.zoom_toggle", json!({"width_px": 1000.0, "height_px": 500.0})).unwrap();
    h.run_steps(4);
    assert!(matches!(h.state().engine.shown_height(&h.state().engine.session().tracks[0]), TrackHeight::Fit(_)));
    h.get_by_label(&format!("Track height for {name}")).click();
    h.run_steps(8);
    assert_eq!(h.get_by_label("Fit to Window").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
    assert_ne!(h.get_by_label("medium").accesskit_node().toggled(), Some(egui::accesskit::Toggled::True));
}

/// Fit to Window with a row left out between two targets leaves room for that row, and the view
/// scrolls to the first fitted track, so both targets fit the track area together.
#[test]
fn fit_to_window_with_a_row_between_the_targets_fits_them_in_the_view() {
    let mut h = harness(4);
    let s = h.state_mut().engine.session_mut();
    s.edit.selected_tracks = vec![s.tracks[1].id, s.tracks[3].id];
    let (ids, name) = ([s.tracks[0].id, s.tracks[1].id, s.tracks[2].id, s.tracks[3].id], s.tracks[1].name.clone());
    h.run_steps(4);
    let view_h = super::track_area(h.state(), super::layout::rect(h.state().edit_layout.body)).height();
    h.get_by_label(&format!("Track height for {name}")).click();
    h.run_steps(8);
    h.get_by_label("Fit to Window").click();
    h.run_steps(8);
    let e = &h.state().engine;
    let s = e.session();
    for id in [ids[1], ids[3]] {
        assert!(matches!(s.track(id).map(|t| t.height), Some(TrackHeight::Fit(_))), "{id:?} is fitted");
    }
    let row = |i: usize| super::layout::track_height(e, s.track(ids[i]).unwrap());
    let span = row(1) + row(2) + row(3) + 2.0 * super::layout::GUTTER;
    assert!(span <= view_h, "both targets and the row between take {span} of the {view_h} the track area has");
    assert!(span > view_h - 3.0 * super::layout::GUTTER, "and fill it: {span} of {view_h}");
    assert_eq!(h.state().edit_layout.scroll_y, row(0) + super::layout::GUTTER, "the first fitted track is at the top of the view");
}

fn harness(n: usize) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": n})).unwrap();
    harness_with(engine)
}

fn harness_with(engine: soundcraft_engine::Engine) -> Harness<'static, SoundApp> {
    let app = SoundApp::new(engine, None, crate::Services::default());
    let builder = Harness::builder().with_size(vec2(1400.0, 900.0)).with_step_dt(1.0 / 60.0).with_context_setup(crate::framework::install_headless);
    let builder = if std::env::var_os("SOUNDCRAFT_FADE_SHOTS").is_some() { builder.wgpu() } else { builder };
    let mut h = builder.build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.input_mut().max_texture_side = Some(8192);
    h.run_steps(4);
    h
}

#[test]
fn a_file_time_stamp_at_the_end_of_the_range_draws() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    let s = engine.session_mut();
    s.edit.flags.insert("view.clip.time.original".into());
    s.sources.iter_mut().for_each(|src| src.time_reference = i64::MAX as u64);
    harness_with(engine).run_steps(2);
}

/// The time stamp on a clip is the timecode in its file, wherever the session starts.
#[test]
fn a_clips_time_stamp_reads_the_timecode_in_its_file() {
    use soundcraft_time::{FrameRate, Timecode};
    let (mut h, ..) = trim_harness("slip", 48_000);
    // Clip B plays its file from the start, clip A from one second in.
    for (rate, start, b, a) in [
        (FrameRate::Fps24, "01:00:00:00", "01:00:05:00", "01:00:06:00"),
        // Recorded before the session's start.
        (FrameRate::Fps24, "01:00:00:00", "00:59:50:00", "00:59:51:00"),
        (FrameRate::Fps29_97Drop, "01:00:00;00", "01:01:00;02", "01:01:01;01"),
    ] {
        let s = h.state_mut().engine.session_mut();
        let samples = |tc: &str| Timecode::parse(tc).unwrap().to_samples(rate, s.sample_rate);
        (s.timecode_start, s.sources[0].time_reference) = (samples(start), samples(b) as u64);
        s.frame_rate = rate;
        for view in ["view.clip_time_original", "view.clip_time_user"] {
            h.state_mut().engine.execute(view, &json!({})).unwrap();
            h.run_steps(2);
            let lane = row(&h, 0).with_min_x(timeline(&h).min.x);
            let times = h.output().shapes.iter().filter_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text().contains(':') && lane.contains(t.pos) => Some(t.galley.text()),
                _ => None,
            });
            assert_eq!(times.collect::<Vec<_>>(), [a, b], "{view}, session from {start}");
        }
    }
}

fn smart_demo() -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    harness_with(engine)
}

fn zoom_demo(mode: &str) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
    engine.execute("edit.zoom_mode", &json!({"mode": mode})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "zoom"})).unwrap();
    harness_with(engine)
}

fn row(h: &Harness<SoundApp>, i: usize) -> Rect {
    rect(h.state().edit_layout.rows[i].1)
}

fn row_ids(h: &Harness<SoundApp>) -> Vec<TrackId> {
    h.state().edit_layout.rows.iter().map(|(i, _)| TrackId(*i)).collect()
}

fn timeline(h: &Harness<SoundApp>) -> Rect {
    rect(h.state().edit_layout.timeline)
}

fn lane_point(h: &Harness<SoundApp>, i: usize) -> Pos2 {
    pos2(timeline(h).min.x + 100.0, row(h, i).min.y + 10.0)
}

fn clip_on_screen(h: &Harness<SoundApp>, ok: impl Fn(f32, f32) -> bool) -> (Clip, Rect) {
    let (s, tl) = (h.state().engine.session(), timeline(h));
    h.state()
        .edit_layout
        .rows
        .iter()
        .filter_map(|(id, r)| s.track(TrackId(*id)).map(|t| (t, r)))
        .find_map(|(t, r)| {
            let c = t.clips().iter().find(|c| ok(x_of(s, tl, c.start), x_of(s, tl, c.end())))?;
            Some((c.clone(), lane_rect(s, t, rect(*r), tl)))
        })
        .expect("no such clip on screen")
}

fn start_drag(h: &mut Harness<SoundApp>, at: Pos2) {
    h.hover_at(at);
    h.drag_at(at);
    h.hover_at(at + vec2(20.0, 0.0));
    h.step();
}

fn drag(h: &mut Harness<SoundApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.drag_at(from);
    for k in 1..=8 {
        h.hover_at(from + (to - from) * (k as f32 / 8.0));
    }
    h.drop_at(to);
    h.step();
}

fn quick_drag(h: &mut Harness<SoundApp>, at: Pos2, to: Pos2) {
    h.hover_at(at);
    h.drag_at(at);
    h.hover_at(at + (to - at) * 0.75);
    h.hover_at(to);
    h.drop_at(to);
    h.step();
}

fn click(h: &mut Harness<SoundApp>, at: Pos2) {
    h.hover_at(at);
    h.drag_at(at);
    h.drop_at(at);
    h.step();
}

fn click_with(h: &mut Harness<SoundApp>, at: Pos2, mods: egui::Modifiers) {
    h.event(egui::Event::ModifiersChanged(mods));
    click(h, at);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
}

#[test]
fn zoom_cursor_follows_alt_and_shift_alt_without_pointer_movement() {
    let mut h = zoom_demo("normal");
    let at = lane_point(&h, 0);
    h.hover_at(at);
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ZoomIn);

    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ZoomOut);

    let shift_alt = egui::Modifiers { alt: true, shift: true, ..egui::Modifiers::NONE };
    h.event(egui::Event::ModifiersChanged(shift_alt));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ZoomOut);

    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ZoomIn);
}

#[test]
fn alt_click_and_alt_drag_zoom_out_without_drawing_a_box() {
    let alt = egui::Modifiers::ALT;
    let shift_alt = egui::Modifiers { alt: true, shift: true, ..egui::Modifiers::NONE };

    let mut clicked = zoom_demo("normal");
    let at = lane_point(&clicked, 0);
    let before = clicked.state().engine.session().edit.zoom.samples_per_px;
    click_with(&mut clicked, at, alt);
    assert!(clicked.state().engine.session().edit.zoom.samples_per_px > before);

    for mods in [alt, shift_alt] {
        let mut dragged = zoom_demo("normal");
        let from = lane_point(&dragged, 0);
        let to = from + vec2(180.0, 30.0);
        let before = dragged.state().engine.session().edit.zoom;
        dragged.event(egui::Event::ModifiersChanged(mods));
        dragged.hover_at(from);
        dragged.drag_at(from);
        dragged.hover_at(to);
        dragged.step();
        assert!(matches!(dragged.state().gesture, Some(Gesture::ZoomBox { .. })) && dragged.state().zoom_drag.out);
        dragged.drop_at(to);
        dragged.step();
        dragged.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        assert!(dragged.state().gesture.is_none());
        assert!(dragged.state().engine.session().edit.zoom.samples_per_px > before.samples_per_px);
    }
}

/// With the insertion point far off screen, an Alt-drag keeps the audio under the press where it was, as an Alt-click does.
#[test]
fn alt_drag_keeps_the_pressed_audio_under_the_pointer_with_the_insertion_point_off_screen() {
    let alt = egui::Modifiers::ALT;
    let mut h = zoom_demo("normal");
    let tl = timeline(&h);
    let spp = h.state().engine.session().edit.zoom.samples_per_px;
    h.state_mut().engine.execute("edit.select", &json!({"start": 0, "end": 0})).unwrap();
    h.state_mut().engine.execute("view.scroll", &json!({"to": (f64::from(tl.width()) * spp * 20.0) as i64})).unwrap();
    h.run_steps(2);
    assert!(x_of(h.state().engine.session(), tl, 0) < tl.min.x, "the insertion point is off screen");

    let from = lane_point(&h, 0);
    let to = from + vec2(180.0, 30.0);
    let under = sample_at(h.state().engine.session(), tl, from.x);
    let before = h.state().engine.session().edit.zoom;
    h.event(egui::Event::ModifiersChanged(alt));
    h.hover_at(from);
    h.drag_at(from);
    h.hover_at(to);
    h.step();
    h.drop_at(to);
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));

    let after = h.state().engine.session().edit.zoom;
    assert!(after.samples_per_px > before.samples_per_px, "zoomed out");
    let now = sample_at(h.state().engine.session(), tl, from.x);
    assert!((now - under).abs() as f64 <= after.samples_per_px, "the audio under the press moved from {under} to {now}");
}

#[test]
fn zoom_drag_draws_its_box_and_single_zoom_returns_to_the_previous_tool() {
    let mut h = zoom_demo("single");
    let from = lane_point(&h, 0);
    let to = from + vec2(180.0, 45.0);
    let before = h.state().engine.session().edit.zoom.samples_per_px;

    h.hover_at(from);
    h.drag_at(from);
    h.hover_at(to);
    h.step();
    h.step();
    assert!(matches!(h.state().gesture, Some(Gesture::ZoomBox { .. })));
    let zoom_rects: Vec<Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Rect(rect) if rect.stroke.color == Color32::WHITE && rect.stroke.width == 1.0 => Some(rect.rect),
            _ => None,
        })
        .collect();
    assert!(
        zoom_rects.iter().any(|rect| {
            (rect.min.x - from.x).abs() < 0.1
                && (rect.max.x - to.x).abs() < 0.1
                && (rect.min.y - row(&h, 0).min.y).abs() < 0.1
                && (rect.max.y - row(&h, 0).max.y).abs() < 0.1
        }),
        "zoom rectangles: {zoom_rects:?}, expected {from:?} to {to:?}"
    );

    h.drop_at(to);
    h.step();
    assert!(h.state().gesture.is_none());
    assert!(h.state().engine.session().edit.zoom.samples_per_px < before);
    assert_eq!(h.state().engine.session().edit.tool, Tool::Smart);
}

/// Releasing beyond an edge commits the same edge-clamped range shown by the preview.
#[test]
fn zoom_drag_release_outside_timeline_matches_the_preview() {
    let mut h = zoom_demo("normal");
    let tl = timeline(&h);
    let from = lane_point(&h, 0);
    let outside = pos2(tl.max.x + 240.0, from.y);
    let session = h.state().engine.session_arc();
    let (want_start, want_end) = super::drag::zoom_drag_samples(&session, tl, from.x, tl.max.x);
    let want_spp = ((want_end - want_start) as f64 / f64::from(tl.width())).max(0.25);

    h.hover_at(from);
    h.drag_at(from);
    h.hover_at(outside);
    h.step();
    h.step();
    assert!(matches!(h.state().gesture, Some(Gesture::ZoomBox { .. })), "zoom box was not active");
    assert_eq!(h.state().zoom_drag.current, tl.max.x);
    h.drop_at(outside);
    h.step();

    let zoom = h.state().engine.session().edit.zoom;
    assert_eq!(zoom.scroll, want_start);
    assert!((zoom.samples_per_px - want_spp).abs() < f64::EPSILON, "{} vs {want_spp}", zoom.samples_per_px);
}

#[test]
fn escape_cancels_a_zoom_drag_without_consuming_single_zoom() {
    let mut h = zoom_demo("single");
    let from = lane_point(&h, 0);
    let before = h.state().engine.session().edit.zoom;
    start_drag(&mut h, from);
    assert!(matches!(h.state().gesture, Some(Gesture::ZoomBox { .. })));

    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.step();
    assert!(h.state().gesture.is_none());
    assert_eq!(h.state().engine.session().edit.zoom, before);
    assert_eq!(h.state().engine.session().edit.tool, Tool::Zoom);
}

/// With a framework control such as a panel tab focused, Escape is the window's cancel, not an egui key.
#[test]
fn escape_cancels_a_zoom_drag_with_a_framework_tab_focused() {
    let mut h = zoom_demo("single");
    let from = lane_point(&h, 0);
    let before = h.state().engine.session().edit.zoom;
    start_drag(&mut h, from);
    assert!(matches!(h.state().gesture, Some(Gesture::ZoomBox { .. })));

    h.get_by_role_and_label(egui::accesskit::Role::Tab, "Clips").focus();
    h.step();
    assert_ne!(h.ctx.memory(|m| m.focused()), Some(crate::framework::session_view_id(true)), "the tab took the focus");
    h.event(egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE });
    h.step();
    assert!(h.state().gesture.is_none());
    h.drop_at(from + vec2(180.0, 0.0));
    h.step();
    assert_eq!(h.state().engine.session().edit.zoom, before);
    assert_eq!(h.state().engine.session().edit.tool, Tool::Zoom);
}

#[test]
fn zoom_cursor_stays_with_the_gesture_chosen_when_the_drag_started() {
    let from_zoom_in = |alt_at_start: bool| {
        let mut h = zoom_demo("normal");
        let from = lane_point(&h, 0);
        if alt_at_start {
            h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
        }
        start_drag(&mut h, from);
        let box_drag = matches!(h.state().gesture, Some(Gesture::ZoomBox { .. })) && !h.state().zoom_drag.out;
        assert_eq!(box_drag, !alt_at_start);
        h.event(egui::Event::ModifiersChanged(if alt_at_start { egui::Modifiers::NONE } else { egui::Modifiers::ALT }));
        h.hover_at(from + vec2(40.0, 0.0));
        h.step();
        h.output().platform_output.cursor_icon
    };
    assert_eq!(from_zoom_in(false), egui::CursorIcon::ZoomIn);
    assert_eq!(from_zoom_in(true), egui::CursorIcon::ZoomOut);
}

#[test]
fn an_empty_zoom_box_still_completes_single_zoom() {
    let mut h = zoom_demo("single");
    let from = lane_point(&h, 0);
    let before = h.state().engine.session().edit.zoom;
    h.hover_at(from);
    h.drag_at(from);
    h.hover_at(from + vec2(0.0, 12.0));
    h.step();
    assert!(matches!(h.state().gesture, Some(Gesture::ZoomBox { .. })));
    h.drop_at(from + vec2(0.0, 12.0));
    h.step();
    assert!(h.state().gesture.is_none());
    assert_eq!(h.state().engine.session().edit.zoom, before);
    assert_eq!(h.state().engine.session().edit.tool, Tool::Smart);
}

#[test]
fn zoom_drag_start_is_clamped_like_the_preview() {
    let h = zoom_demo("normal");
    let tl = timeline(&h);
    let session = h.state().engine.session_arc();
    assert_eq!(
        super::drag::zoom_drag_samples(&session, tl, tl.min.x - 50.0, tl.max.x),
        super::drag::zoom_drag_samples(&session, tl, tl.min.x, tl.max.x)
    );
}

fn painted_rows(h: &Harness<SoundApp>, y_of: impl Fn(&Shape) -> Option<f32>) -> Vec<usize> {
    let rows = &h.state().edit_layout.rows;
    let mut out: Vec<usize> =
        h.output().shapes.iter().filter_map(|c| y_of(&c.shape)).filter_map(|y| rows.iter().position(|(_, r)| (r[1]..=r[3]).contains(&y))).collect();
    out.sort_unstable();
    out.dedup();
    out
}

fn highlighted_rows(h: &Harness<SoundApp>) -> Vec<usize> {
    painted_rows(h, |shape| match shape {
        Shape::Rect(r) if r.fill == Tokens::current().selection_veil => Some(r.rect.center().y),
        _ => None,
    })
}

fn insertion_rows(h: &Harness<SoundApp>) -> Vec<usize> {
    painted_rows(h, |shape| match shape {
        Shape::LineSegment { points, stroke } if stroke.color == Tokens::current().insertion => Some((points[0].y + points[1].y) / 2.0),
        _ => None,
    })
}

#[test]
fn drag_selection_spans_the_rows_from_anchor_to_pointer() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    for (from, to) in [(3, 2), (0, 1), (2, 0), (1, 3)] {
        let (a, b) = (lane_point(&h, from), lane_point(&h, to) + vec2(80.0, 0.0));
        drag(&mut h, a, b);
        let want = ids.get(from.min(to)..=from.max(to)).unwrap();
        assert_eq!(h.state().engine.session().edit.selected_tracks, want, "drag from row {from} to row {to}");
    }
}

#[test]
fn the_frame_a_drag_reaches_a_row_paints_it_selected() {
    let mut h = harness(4);
    let (a, b) = (lane_point(&h, 3), lane_point(&h, 2) + vec2(60.0, 0.0));
    start_drag(&mut h, a);
    h.hover_at(b);
    h.step();
    assert_eq!(highlighted_rows(&h), [2, 3]);
    h.drop_at(b);
    h.step();
}

#[test]
fn a_drag_paints_each_frame_once() {
    let mut h = harness(4);
    let (a, b) = (lane_point(&h, 3), lane_point(&h, 0) + vec2(300.0, 0.0));
    start_drag(&mut h, a);
    for k in 1..=10 {
        h.hover_at(a + (b - a) * (k as f32 / 10.0));
        h.step();
        assert_eq!(h.output().platform_output.num_completed_passes, 1, "move {k}");
    }
    h.drop_at(b);
    h.step();
}

#[test]
fn a_drag_frame_changes_the_document_once() {
    let mut h = harness(4);
    let (a, b) = (lane_point(&h, 3), lane_point(&h, 2) + vec2(60.0, 0.0));
    start_drag(&mut h, a);
    let rev = h.state().engine.revision;
    h.hover_at(b);
    h.step();
    assert_eq!(h.state().engine.revision, rev + 1);
    h.drop_at(b);
    h.step();
}

#[test]
fn a_drag_selection_starts_where_the_button_went_down() {
    let mut h = harness(4);
    let a = lane_point(&h, 1);
    drag(&mut h, a, a + vec2(200.0, 0.0));
    let s = h.state().engine.session();
    assert_eq!(s.edit.selection.start, sample_at(s, timeline(&h), a.x));
}

#[test]
fn pressing_in_a_lane_places_the_insertion_point_before_release() {
    let mut h = harness(4);
    let a = lane_point(&h, 2);
    h.hover_at(a);
    h.drag_at(a);
    h.step();
    let s = h.state().engine.session();
    assert_eq!(s.edit.selection, Range::point(sample_at(s, timeline(&h), a.x)));
    assert_eq!(s.edit.selected_tracks, row_ids(&h)[2..3]);
    h.drop_at(a);
    h.step();
}

#[test]
fn a_moved_insertion_point_shows_at_once_even_mid_blink() {
    let mut h = harness(4);
    let (a, b) = (lane_point(&h, 0), lane_point(&h, 2) + vec2(150.0, 0.0));
    click(&mut h, a);
    for _ in 0..90 {
        if insertion_rows(&h).is_empty() {
            break;
        }
        h.step();
    }
    assert!(insertion_rows(&h).is_empty(), "the insertion point never blinked off");
    click(&mut h, b);
    assert!(!insertion_rows(&h).is_empty());
}

#[test]
fn the_insertion_point_shows_only_on_selected_tracks() {
    let mut h = harness(4);
    let a = lane_point(&h, 2);
    click(&mut h, a);
    assert_eq!(insertion_rows(&h), [2]);
}

#[test]
fn shift_click_adds_another_track_to_the_selection() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    let (a, b, c) = (lane_point(&h, 0), lane_point(&h, 2) + vec2(100.0, 0.0), lane_point(&h, 3) + vec2(300.0, 0.0));
    drag(&mut h, a, a + vec2(200.0, 0.0));
    let sel = h.state().engine.session().edit.selection;
    click_with(&mut h, b, egui::Modifiers::SHIFT);
    assert_eq!(h.state().engine.session().edit.selected_tracks, [ids[0], ids[2]]);
    assert_eq!(h.state().engine.session().edit.selection, sel);
    click_with(&mut h, c, egui::Modifiers::SHIFT);
    let s = h.state().engine.session();
    assert_eq!(s.edit.selected_tracks, [ids[0], ids[2], ids[3]]);
    assert_eq!(s.edit.selection, Range::new(sel.start, sample_at(s, timeline(&h), c.x)));
    assert_eq!(highlighted_rows(&h), [0, 2, 3]);
}

fn drag_with(h: &mut Harness<SoundApp>, from: Pos2, to: Pos2, mods: egui::Modifiers) {
    h.event(egui::Event::ModifiersChanged(mods));
    drag(h, from, to);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
}

/// #2041: a drag that goes on from a Shift-press keeps extending the selection from the insertion point, either way.
#[test]
fn a_shift_press_drag_extends_the_selection_from_the_insertion_point() {
    let mut h = harness(4);
    let a = lane_point(&h, 1) + vec2(200.0, 0.0);
    for (to, after) in [(a + vec2(300.0, 0.0), true), (a - vec2(150.0, 0.0), false)] {
        click(&mut h, a);
        let cursor = h.state().engine.session().edit.selection.start;
        let press = a + if after { vec2(100.0, 0.0) } else { vec2(-50.0, 0.0) };
        drag_with(&mut h, press, to, egui::Modifiers::SHIFT);
        let s = h.state().engine.session();
        let pressed = sample_at(s, timeline(&h), press.x);
        if after {
            assert_eq!(s.edit.selection.start, cursor, "the selection lost its anchor");
            assert!(s.edit.selection.end > pressed, "the drag did not extend past the Shift-press");
        } else {
            assert_eq!(s.edit.selection.end, cursor, "the selection lost its anchor");
            assert!(s.edit.selection.start < pressed, "the drag did not extend past the Shift-press");
        }
        assert_eq!(s.edit.selected_tracks, row_ids(&h)[1..2]);
    }
}

/// #2041: a Shift-press drag on another track keeps the tracks already selected.
#[test]
fn a_shift_press_drag_keeps_the_selected_tracks() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    let (a, b) = (lane_point(&h, 0), lane_point(&h, 2) + vec2(100.0, 0.0));
    click(&mut h, a);
    drag_with(&mut h, b, b + vec2(200.0, 0.0), egui::Modifiers::SHIFT);
    let s = h.state().engine.session();
    assert_eq!(s.edit.selected_tracks, [ids[0], ids[2]]);
    assert_eq!(s.edit.selection.start, sample_at(s, timeline(&h), a.x));
    assert!(s.edit.selection.end > sample_at(s, timeline(&h), b.x));
}

/// #2638: a Shift-press drag keeps a selected track that has no row in the Edit window (a hidden one), and adds no hidden track that was
/// not selected, also when the hidden tracks sit before visible rows.
#[test]
fn a_shift_press_drag_keeps_a_selected_hidden_track() {
    let mut h = harness(5);
    let ids = row_ids(&h);
    let (hidden, other) = (ids[1], ids[2]);
    let e = &mut h.state_mut().engine;
    e.execute("track.hide", &json!({"tracks": [hidden.0, other.0], "hidden": true})).unwrap();
    e.execute("edit.select", &json!({"tracks": [ids[0].0, hidden.0], "start": 0, "end": 48_000})).unwrap();
    h.run_steps(2);
    assert_eq!(row_ids(&h), [ids[0], ids[3], ids[4]], "the hidden tracks have no row");
    // Up from the last row to the first: the rows span the unselected hidden track, which must stay out.
    let (from, to) = (lane_point(&h, 2) + vec2(100.0, 0.0), lane_point(&h, 0) + vec2(300.0, 0.0));
    drag_with(&mut h, from, to, egui::Modifiers::SHIFT);
    let selected = &h.state().engine.session().edit.selected_tracks;
    assert_eq!(*selected, [ids[0], hidden, ids[3], ids[4]], "the drag dropped the hidden track, or added one that was not selected");
}

/// #2638: a kept hidden track does not pull in the unselected members of its edit group; a dragged row still does.
#[test]
fn a_shift_drag_adds_group_members_only_for_the_dragged_rows() {
    let mut h = harness(6);
    let ids = row_ids(&h);
    let e = &mut h.state_mut().engine;
    e.execute("track.hide", &json!({"tracks": [ids[1].0, ids[2].0], "hidden": true})).unwrap();
    e.execute("track.group", &json!({"tracks": [ids[1].0, ids[2].0], "name": "Hidden pair"})).unwrap();
    e.execute("track.group", &json!({"tracks": [ids[4].0, ids[5].0], "name": "Visible pair"})).unwrap();
    e.execute("edit.select", &json!({"tracks": [ids[0].0, ids[1].0], "start": 0, "end": 48_000, "exact": true})).unwrap();
    h.run_steps(2);
    assert_eq!(row_ids(&h), [ids[0], ids[3], ids[4], ids[5]]);
    let (from, to) = (lane_point(&h, 1) + vec2(100.0, 0.0), lane_point(&h, 2) + vec2(300.0, 0.0));
    drag_with(&mut h, from, to, egui::Modifiers::SHIFT);
    let selected = &h.state().engine.session().edit.selected_tracks;
    assert_eq!(*selected, [ids[0], ids[1], ids[3], ids[4], ids[5]], "the hidden group member came in, or the dragged row's member stayed out");
}

/// #2638: a Shift-click (no drag) on a track of an active edit group still brings in its group partner.
#[test]
fn a_shift_click_adds_the_group_members_of_the_clicked_track() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    h.state_mut().engine.execute("track.group", &json!({"tracks": [ids[2].0, ids[3].0], "name": "Pair"})).unwrap();
    h.run_steps(2);
    let (first, grouped) = (lane_point(&h, 0), lane_point(&h, 2) + vec2(200.0, 0.0));
    click(&mut h, first);
    click_with(&mut h, grouped, egui::Modifiers::SHIFT);
    let selected = &h.state().engine.session().edit.selected_tracks;
    assert_eq!(*selected, [ids[0], ids[2], ids[3]], "the clicked track's group partner stayed out");
}

/// #2041: a Shift-press inside the selection on another track keeps the whole range; the drag only grows it.
#[test]
fn a_shift_press_drag_inside_the_selection_keeps_both_ends() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    let (a, press) = (lane_point(&h, 0), lane_point(&h, 2) + vec2(200.0, 0.0));
    for (to, grows) in [(press + vec2(12.0, 0.0), false), (press - vec2(30.0, 0.0), false), (press + vec2(300.0, 0.0), true)] {
        drag(&mut h, a, a + vec2(400.0, 0.0));
        let sel = h.state().engine.session().edit.selection;
        drag_with(&mut h, press, to, egui::Modifiers::SHIFT);
        let s = h.state().engine.session();
        assert_eq!(s.edit.selected_tracks, [ids[0], ids[2]]);
        assert_eq!(s.edit.selection.start, sel.start, "the drag to {to:?} dropped the start");
        if grows {
            assert!(s.edit.selection.end > sel.end, "the drag past the end did not grow the selection");
        } else {
            assert_eq!(s.edit.selection.end, sel.end, "the small drag to {to:?} dropped the end");
        }
    }
}

/// #2041: a Shift-press inside the selection on its own track shortens it there. With the press and the first move
/// in one frame, the drag still goes on from the shorter range instead of bringing the old end back. Today the
/// runtime holds every event after a press for the next frame, so the drag starts a frame later; this keeps the
/// selection right if the drag ever starts in the press's own pass.
#[test]
fn a_shift_press_and_drag_in_one_frame_goes_on_from_the_shortened_selection() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    let a = lane_point(&h, 1);
    drag(&mut h, a, a + vec2(400.0, 0.0));
    let sel = h.state().engine.session().edit.selection;
    let press = a + vec2(150.0, 0.0);
    let (next, to) = (pos2(press.x + 20.0, lane_point(&h, 2).y), pos2(a.x + 250.0, lane_point(&h, 2).y));
    let shift = egui::Modifiers::SHIFT;
    h.event(egui::Event::ModifiersChanged(shift));
    h.step();
    h.input_mut().events.extend([
        egui::Event::PointerMoved(press),
        egui::Event::PointerButton { pos: press, button: egui::PointerButton::Primary, pressed: true, modifiers: shift },
        egui::Event::PointerMoved(next),
    ]);
    h.step();
    h.hover_at(to);
    h.hover_at(to);
    h.drop_at(to);
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    let s = h.state().engine.session();
    assert_eq!(s.edit.selection.start, sel.start, "the selection lost its anchor");
    assert!(s.edit.selection.end < sel.end, "the drag brought back the end the Shift-press cut");
    assert!(s.edit.selection.end > sample_at(s, timeline(&h), press.x), "the drag did not extend past the Shift-press");
    assert_eq!(s.edit.selected_tracks, ids[1..3]);
}

#[test]
fn shift_and_cmd_click_on_track_names_extend_the_selection() {
    let mut h = harness(5);
    let ids = row_ids(&h);
    let (none, shift, cmd) = (egui::Modifiers::NONE, egui::Modifiers::SHIFT, egui::Modifiers::COMMAND);
    for (i, mods, want) in [(1, none, vec![1]), (3, shift, vec![1, 2, 3]), (2, cmd, vec![1, 3]), (0, cmd, vec![0, 1, 3]), (4, none, vec![4])] {
        let at = row(&h, i).min + vec2(60.0, 10.0);
        click_with(&mut h, at, mods);
        let want: Vec<TrackId> = want.into_iter().map(|k| ids[k]).collect();
        assert_eq!(h.state().engine.session().edit.selected_tracks, want, "row {i} clicked with {mods:?}");
    }
}

/// #1493: Alt-click on a track name selects every track, and on a selected track's name none, as in Pro Tools.
#[test]
fn alt_click_on_a_track_name_selects_or_deselects_every_track() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    let alt = egui::Modifiers::ALT;
    let name = |h: &Harness<SoundApp>, i: usize| row(h, i).min + vec2(60.0, 10.0);
    let at = name(&h, 1);
    click_with(&mut h, at, egui::Modifiers::NONE);
    let at = name(&h, 2);
    click_with(&mut h, at, alt);
    assert_eq!(h.state().engine.session().edit.selected_tracks, ids, "Alt-click on an unselected name selects every track");
    let at = name(&h, 0);
    click_with(&mut h, at, alt);
    assert!(h.state().engine.session().edit.selected_tracks.is_empty(), "Alt-click on a selected name deselects every track");
}

/// Alt-click selects the tracks the window shows only: a hidden member of an active edit group stays unselected,
/// while a plain click still selects the whole group.
#[test]
fn alt_click_on_a_track_name_leaves_hidden_edit_group_members_unselected() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 3})).unwrap();
    let all: Vec<u64> = engine.session().tracks.iter().map(|t| t.id.0).collect();
    engine.execute("track.group", &json!({"tracks": [all[0], all[2]], "name": "Pair", "edit": true})).unwrap();
    engine.execute("track.hide", &json!({"tracks": [all[2]], "hidden": true})).unwrap();
    let mut h = harness_with(engine);
    let shown = row_ids(&h);
    assert_eq!(shown, [TrackId(all[0]), TrackId(all[1])], "the grouped third track is hidden");
    let first = row(&h, 0).min + vec2(60.0, 10.0);
    let second = row(&h, 1).min + vec2(60.0, 10.0);
    click_with(&mut h, first, egui::Modifiers::NONE);
    assert_eq!(h.state().engine.session().edit.selected_tracks, [TrackId(all[0]), TrackId(all[2])], "a plain click still selects the edit group");
    click_with(&mut h, second, egui::Modifiers::ALT);
    assert_eq!(h.state().engine.session().edit.selected_tracks, shown, "Alt-click selects the shown tracks only");
    click_with(&mut h, first, egui::Modifiers::ALT);
    assert!(h.state().engine.session().edit.selected_tracks.is_empty(), "Alt-click on a selected name deselects every track");
}

/// #1254: double-clicking a track's colour strip selects the track and opens the Color Palette;
/// a single click only selects it.
#[test]
fn double_clicking_the_color_strip_opens_the_color_palette() {
    let mut h = harness(3);
    let ids = row_ids(&h);
    let strip = |h: &Harness<SoundApp>, i: usize| pos2(row(h, i).min.x + layout::STRIP_W / 2.0, row(h, i).center().y);
    h.state_mut().engine.execute("edit.select", &json!({"tracks": [ids[0].0]})).unwrap();
    h.run_steps(2);
    let at = strip(&h, 1);
    click(&mut h, at);
    assert_eq!(h.state().engine.session().edit.selected_tracks, [ids[1]]);
    assert!(!h.state().ui.show_color_palette, "a single click on the strip doesn't open the palette");
    h.run_steps(30);
    let at = strip(&h, 2);
    click(&mut h, at);
    click(&mut h, at);
    assert_eq!(h.state().engine.session().edit.selected_tracks, [ids[2]]);
    assert!(h.state().ui.show_color_palette, "a double click on the strip opens the palette");
}

/// #1254: a double click on the strip of one of several selected tracks keeps them all selected,
/// so the palette colours every one; with Cmd held the double-clicked track ends selected too.
#[test]
fn double_clicking_a_selected_tracks_strip_keeps_the_selection() {
    let mut h = harness(3);
    let ids = row_ids(&h);
    let strip = |h: &Harness<SoundApp>, i: usize| pos2(row(h, i).min.x + layout::STRIP_W / 2.0, row(h, i).center().y);
    h.state_mut().engine.execute("edit.select", &json!({"tracks": [ids[0].0, ids[2].0]})).unwrap();
    h.run_steps(2);
    let at = strip(&h, 2);
    click(&mut h, at);
    assert_eq!(h.state().engine.session().edit.selected_tracks, [ids[0], ids[2]], "a plain click on a selected strip keeps the selection");
    assert!(!h.state().ui.show_color_palette);
    click(&mut h, at);
    assert_eq!(h.state().engine.session().edit.selected_tracks, [ids[0], ids[2]], "both tracks stay selected");
    assert!(h.state().ui.show_color_palette, "a double click on the strip opens the palette");

    h.state_mut().ui.show_color_palette = false;
    h.run_steps(30);
    let at = strip(&h, 0);
    click_with(&mut h, at, egui::Modifiers::COMMAND);
    click_with(&mut h, at, egui::Modifiers::COMMAND);
    assert!(h.state().engine.session().edit.selected_tracks.contains(&ids[0]), "a Cmd double click leaves its track selected");
    assert!(h.state().ui.show_color_palette, "a Cmd double click on the strip opens the palette");
}

/// #2020: a nested track's colour strip shifts right past its folder's band, and it still opens
/// the Color Palette where it is drawn, past where an unnested strip ends.
#[test]
fn a_nested_tracks_color_strip_shifts_right_and_still_opens_the_palette() {
    let mut h = harness(2);
    let (other, child) = (row_ids(&h)[0], row_ids(&h)[1]);
    h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [child.0]})).unwrap();
    h.state_mut().engine.execute("edit.select", &json!({"tracks": [other.0]})).unwrap();
    h.run_steps(2);
    let i = row_ids(&h).iter().position(|id| *id == child).unwrap();
    let (s, head) = (h.state().engine.session(), row(&h, i));
    let strip = tracks::strip_rect(s, s.track(child).unwrap(), head, true);
    let outer = s.track(s.track(child).unwrap().folder.unwrap()).unwrap();
    assert!(strip.min.x >= tracks::strip_rect(s, outer, head, true).max.x, "the nested track's strip is not clear of its folder's");
    let at = pos2(head.min.x + layout::STRIP_W + 1.0, head.center().y);
    assert!(strip.contains(at), "the shifted strip should reach past an unnested strip's edge");
    click(&mut h, at);
    click(&mut h, at);
    assert_eq!(h.state().engine.session().edit.selected_tracks, [child]);
    assert!(h.state().ui.show_color_palette, "a double click where the shifted strip is drawn opens the palette");
}

#[test]
fn legacy_folder_layout_keeps_historical_bands_and_gutters() {
    let mut h = harness(3);
    let ids = row_ids(&h);
    let e = &mut h.state_mut().engine;
    let inner = e.execute("track.move_to_new_folder", &json!({"tracks": [ids[0].0]})).unwrap()["folder"].as_u64().unwrap();
    e.execute("track.move_to_new_folder", &json!({"tracks": [inner]})).unwrap();
    e.execute("track.move_to_new_folder", &json!({"tracks": [ids[2].0]})).unwrap();
    h.run_steps(2);
    let order = row_ids(&h);
    let before: Vec<_> = (0..order.len()).map(|i| row(&h, i)).collect();
    let before_tl = timeline(&h);
    assert!(before[0].min.y > before_tl.min.y, "the first folder starts a group");
    assert!(before.windows(2).any(|rows| rows[1].min.y - rows[0].max.y > layout::GUTTER));

    let setting = "folder_indentation_and_spacing";
    h.state_mut().run("ui.theme.adjust", json!({"setting": setting, "value": false})).unwrap();
    h.run_steps(2);
    let compact: Vec<_> = (0..order.len()).map(|i| row(&h, i)).collect();
    let tl = timeline(&h);
    assert_eq!(row_ids(&h), order);
    assert!(tl.min.x < before_tl.min.x, "nested headers reserve no extra width in compact mode");
    assert!((compact[0].min.y - tl.min.y - layout::FOLDER_GUTTER).abs() < 0.1);
    let nested = order.iter().position(|id| id.0 == inner).unwrap();
    assert!(nested > 0);
    let before_gap = before[nested].min.y - before[nested - 1].max.y;
    let legacy_gap = compact[nested].min.y - compact[nested - 1].max.y;
    assert!(legacy_gap > before_gap, "the inner folder starts its own historical block");
    for (id, (r, old)) in order.iter().zip(compact.iter().zip(before.iter())) {
        assert!((r.height() - old.height()).abs() < 0.1);
        let app = h.state();
        let s = app.engine.session();
        let strip = tracks::strip_rect(s, s.track(*id).unwrap(), *r, app.ui.theme_adjustments.folder_indentation_and_spacing);
        let expected_inset = if *id == ids[0] {
            6.0
        } else if s.track(*id).unwrap().folder.is_some() {
            3.0
        } else {
            0.0
        };
        assert_eq!(strip.min.x - r.min.x, expected_inset);
    }
    let last = compact.last().unwrap();
    assert!((h.state().edit_layout.content_h - (last.max.y - tl.min.y + layout::FOLDER_GUTTER)).abs() < 0.1);

    h.state_mut().run("ui.theme.adjust", json!({"setting": setting, "value": null})).unwrap();
    h.run_steps(2);
    assert_eq!(timeline(&h).min.x, before_tl.min.x);
    assert_eq!(row(&h, 0).min.y, before[0].min.y);
}

/// #2020: three folders deep, a tall audio track's shifted strip and automation-lane toggle stay
/// clear of the controls beside them: clicks where they are drawn reach them, not Freeze, the
/// track view selector or (on a track tall enough to show it) the timebase key.
#[test]
fn a_deeply_nested_tracks_strip_and_lane_toggle_are_not_covered_by_the_controls_beside_them() {
    // 80 shows Freeze; 100 also shows the row with the timebase key.
    for height in [80, 100] {
        let mut h = harness(2);
        let (other, child) = (row_ids(&h)[0], row_ids(&h)[1]);
        let e = &mut h.state_mut().engine;
        e.execute("track.height", &json!({"tracks": [child.0], "height": height})).unwrap();
        let mut inner = child;
        for _ in 0..3 {
            let folder = e.execute("track.move_to_new_folder", &json!({"tracks": [inner.0]})).unwrap()["folder"].as_u64().unwrap();
            inner = TrackId(folder);
        }
        e.execute("edit.select", &json!({"tracks": [other.0]})).unwrap();
        h.run_steps(2);
        let i = row_ids(&h).iter().position(|id| *id == child).unwrap();
        let (s, head) = (h.state().engine.session(), row(&h, i));
        let strip = tracks::strip_rect(s, s.track(child).unwrap(), head, true);
        assert!(head.height() >= 76.0, "the track is too short to show Freeze");

        // The automation-lane toggle in the strip's bottom corner, near its right edge, where it came
        // under Freeze before the controls beside it moved over.
        let toggle = pos2(strip.min.x + 10.0, head.max.y - 10.0);
        click(&mut h, toggle);
        let track = h.state().engine.session().track(child).unwrap();
        assert!(!track.frozen, "a click on the lane toggle froze the track (height {height})");
        assert_eq!(track.view, "volume", "a click on the lane toggle did not show automation (height {height})");

        // The strip's right edge, at the height of the view selector, of Freeze and of the timebase key.
        let rows: &[f32] = if head.height() >= 94.0 { &[47.0, 65.0, 83.0] } else { &[47.0, 65.0] };
        for &y in rows {
            h.state_mut().ui.show_color_palette = false;
            h.run_steps(30);
            let at = pos2(strip.max.x - 1.5, head.min.y + y);
            click(&mut h, at);
            click(&mut h, at);
            assert!(!h.state().engine.session().track(child).unwrap().frozen, "a double click on the strip at y {y} froze the track");
            assert!(h.state().ui.show_color_palette, "a double click on the strip at y {y} did not open the palette (height {height})");
        }
    }
}

#[test]
fn a_quick_drag_from_a_clip_edge_trims_it() {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xe > tl.min.x + 100.0 && xe < tl.max.x - 20.0 && xe - xs > 100.0);
    let press = pos2(x_of(h.state().engine.session(), tl, clip.end()) - 2.0, lane.min.y + lane.height() * 0.75);
    quick_drag(&mut h, press, press - vec2(40.0, 0.0));
    let after = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
    assert_eq!(after.start, clip.start, "the clip moved instead of being trimmed");
    assert!(after.end() < clip.end(), "the clip end did not move");
}

#[test]
fn trim_tool_keeps_the_selected_clip_and_range_together() {
    for left in [true, false] {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 20.0 && xe < tl.max.x - 20.0 && xe - xs > 100.0);
        let app = h.state_mut();
        app.run("options.link_timeline_edit", json!({"value": true})).unwrap();
        app.run("edit.select", json!({"clips": [clip.id]})).unwrap();
        app.run("edit.tool", json!({"tool": "trim"})).unwrap();
        let s = app.engine.session();
        let edge = if left { clip.start } else { clip.end() };
        let direction = if left { 1.0 } else { -1.0 };
        let press = pos2(x_of(s, tl, edge) + 2.0 * direction, lane.min.y + lane.height() * 0.75);
        assert_eq!(s.edit.selection, clip.range());
        assert_eq!(s.edit.timeline_selection, clip.range());
        quick_drag(&mut h, press, press + vec2(40.0 * direction, 0.0));

        let s = h.state().engine.session();
        let after = s.find_clip(clip.id).unwrap().1;
        if left {
            assert!(after.start > clip.start);
            assert_eq!(after.end(), clip.end());
        } else {
            assert_eq!(after.start, clip.start);
            assert!(after.end() < clip.end());
        }
        assert_eq!(s.edit.selection, after.range());
        assert_eq!(s.edit.timeline_selection, after.range());
        assert_eq!(s.edit.selected_clips, [clip.id]);

        assert!(h.state_mut().engine.undo());
        let restored = h.state().engine.session();
        assert_eq!(restored.find_clip(clip.id).unwrap().1.range(), clip.range());
        assert_eq!(restored.edit.selection, clip.range());
        assert_eq!(restored.edit.timeline_selection, clip.range());
        assert_eq!(restored.edit.selected_clips, [clip.id]);
    }
}

#[test]
fn trim_cursor_distinguishes_full_source_edges_from_trimmed_edges() {
    use craft_audio::AudioBuffer;
    use egui::CursorIcon;
    use soundcraft_model::{ChannelFormat, FileFormat, TrackKind};

    let mut engine = soundcraft_engine::Engine::default();
    let s = engine.session_mut();
    let track = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let audio = AudioBuffer { sample_rate: s.sample_rate.hz(), channels: vec![vec![0.0; 96_000]] };
    let source = soundcraft_engine::io::add_source(s, "Source", audio, None, FileFormat::Wav);
    let id = s.new_clip_id();
    soundcraft_engine::edit::place_clip(s, track, Clip::audio(id, "Source", source, 0, 48_000, 96_000));
    s.edit.zoom.samples_per_px = 480.0;
    engine.execute("edit.tool", &json!({"tool": "trim"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    let mut h = harness_with(engine);

    // Check the overlay before egui drains the layer at the end of the frame.
    h.ctx.on_end_pass(
        "trim direction",
        std::sync::Arc::new(|ui| {
            let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("trim_direction"));
            let drawn = ui.ctx().graphics(|g| g.get(layer).is_some_and(|shapes| !shapes.is_empty()));
            let one_way = ui.ctx().output(|o| matches!(o.cursor_icon, CursorIcon::ResizeEast | CursorIcon::ResizeWest));
            assert_eq!(drawn, cfg!(target_os = "windows") && one_way);
        }),
    );

    let cursors = |h: &mut Harness<SoundApp>| {
        let s = h.state().engine.session();
        let tl = timeline(h);
        let (track, clip) = s.find_clip(id).unwrap();
        let lane = lane_rect(s, s.track(track).unwrap(), row(h, 0), tl);
        let y = lane.min.y + lane.height() * 0.75;
        let edges = [pos2(x_of(s, tl, clip.start) + 2.0, y), pos2(x_of(s, tl, clip.end()) - 2.0, y)];
        edges.map(|edge| {
            h.hover_at(edge);
            h.step();
            h.output().platform_output.cursor_icon
        })
    };
    assert_eq!(cursors(&mut h), [CursorIcon::ResizeEast, CursorIcon::ResizeWest]);

    // The explicit Trim tool uses the nearer edge even outside the six-point hit areas.
    let lane = row(&h, 0);
    let y = lane.min.y + lane.height() * 0.75;
    for (x, cursor, label) in [
        (clip_x(&h, 48000) + 20.0, CursorIcon::ResizeEast, "Trim the start to the right only"),
        (clip_x(&h, 144000) - 20.0, CursorIcon::ResizeWest, "Trim the end to the left only"),
    ] {
        h.hover_at(pos2(x, y));
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, cursor);
        assert!(h.query_by_label(label).is_some());
    }

    // On a six-point-wide clip the two edge hit areas overlap.
    h.state_mut().engine.session_mut().edit.zoom.samples_per_px = 16_000.0;
    h.run_steps(2);
    assert_eq!(cursors(&mut h), [CursorIcon::ResizeEast, CursorIcon::ResizeWest]);

    h.state_mut().engine.session_mut().edit.zoom.samples_per_px = 480.0;
    h.state_mut().engine.execute("edit.trim_clip", &json!({"clip": id.0, "start": 72000, "end": 120000})).unwrap();
    h.run_steps(2);
    assert_eq!(cursors(&mut h), [CursorIcon::ResizeHorizontal; 2]);
}

#[test]
fn shuffle_trim_feedback_respects_the_pointer_limit_at_sample_zero() {
    use egui::CursorIcon;

    let (mut h, a, _) = trim_harness("shuffle", 96_000);
    let y = row(&h, 0).center().y;
    h.hover_at(pos2(clip_x(&h, 48_000) + 2.0, y));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, CursorIcon::ResizeHorizontal);
    assert!(h.query_by_label("Trim the start in either direction").is_some());

    // There is still a second of audio before the clip, but the pointer cannot reach it.
    h.state_mut().engine.session_mut().find_clip_mut(a).unwrap().start = 0;
    h.run_steps(2);
    let from = pos2(clip_x(&h, 0) + 2.0, y);
    h.hover_at(from);
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, CursorIcon::ResizeEast);
    assert!(h.query_by_label("Trim the start to the right only").is_some());
    hold_drag(&mut h, from, from - vec2(20.0, 0.0));
    assert!(matches!(h.state().gesture, Some(Gesture::TrimStart { clip, to: 0, .. }) if clip == a));
}

#[test]
fn trim_feedback_does_not_offer_to_shorten_a_one_sample_clip() {
    use egui::CursorIcon;

    let (mut h, a, _) = trim_harness("slip", 1);
    let s = h.state_mut().engine.session_mut();
    s.edit.zoom.samples_per_px = 0.25;
    s.edit.zoom.scroll = 48_000 - 32;
    for (offset, length, cursor, label) in [
        (0, 1, CursorIcon::NotAllowed, "Cannot trim the start"),
        (1, 1, CursorIcon::ResizeWest, "Trim the start to the left only"),
        (0, 2, CursorIcon::ResizeEast, "Trim the start to the right only"),
        (1, 2, CursorIcon::ResizeHorizontal, "Trim the start in either direction"),
    ] {
        *h.state_mut().engine.session_mut().find_clip_mut(a).unwrap() = Clip::audio(a, "A", soundcraft_model::SourceId(900), offset, 48_000, length);
        h.run_steps(2);
        h.hover_at(pos2(clip_x(&h, 48_000) + 1.0, row(&h, 0).center().y));
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, cursor, "{label}");
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
}

#[test]
fn trim_feedback_at_the_minimum_length_respects_the_next_clip() {
    use egui::CursorIcon;

    let (mut h, a, b) = trim_harness("slip", 1);
    let s = h.state_mut().engine.session_mut();
    let end = s.find_clip(a).unwrap().1.end();
    let feedback = |s: &Session| super::input::trim_feedback(s, s.find_clip(a).unwrap().1, false);
    assert_eq!(ops::trimmed_clip(s, a, None, Some(end - 1), false).unwrap().end(), end);
    assert_eq!(feedback(s), Some((CursorIcon::ResizeEast, "Trim the end to the right only")));

    s.find_clip_mut(b).unwrap().start = end;
    assert_eq!(ops::trimmed_clip(s, a, None, Some(end + 1), false).unwrap().end(), end);
    assert_eq!(feedback(s), Some((CursorIcon::NotAllowed, "Cannot trim the end")));
}

#[test]
fn trim_feedback_says_an_edit_locked_clip_cannot_be_trimmed() {
    use egui::CursorIcon;

    let (mut h, a, _) = trim_harness("slip", 48_000);
    h.state_mut().engine.session_mut().find_clip_mut(a).unwrap().edit_locked = true;
    h.run_steps(2);
    let y = row(&h, 0).center().y;
    for (x, label) in [(clip_x(&h, 48_000) + 2.0, "Cannot trim the start"), (clip_x(&h, 96_000) - 2.0, "Cannot trim the end")] {
        h.hover_at(pos2(x, y));
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, CursorIcon::NotAllowed, "{label}");
        assert!(h.query_by_label(label).is_some(), "{label}");
    }
}

#[test]
fn trim_feedback_follows_neighbour_limits_and_the_active_drag() {
    use egui::CursorIcon;
    use egui_kittest::kittest::NodeT;

    for (mode, cursor, label) in [
        ("slip", CursorIcon::ResizeWest, "Trim the end to the left only"),
        ("shuffle", CursorIcon::ResizeHorizontal, "Trim the end in either direction"),
    ] {
        let (mut h, a, _) = trim_harness(mode, 96_000);
        let clip = h.state().engine.session().find_clip(a).unwrap().1.clone();
        let y = row(&h, 0).center().y;
        let from = pos2(clip_x(&h, clip.end()) - 2.0, y);
        let to = pos2(clip_x(&h, clip.start) + 2.0, y);
        h.hover_at(from);
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, cursor, "{mode}");
        {
            let hint = h.get_by_label(label);
            assert_eq!(hint.accesskit_node().role(), Role::Status);
            assert_eq!(hint.accesskit_node().live(), egui::accesskit::Live::Polite);
        }
        hold_drag(&mut h, from, to);
        assert!(matches!(h.state().gesture, Some(Gesture::TrimEnd { clip, .. }) if clip == a));
        assert_eq!(h.output().platform_output.cursor_icon, CursorIcon::ResizeHorizontal);
        assert!(h.query_by_label(label).is_none());
        assert!(h.query_by_label_contains("Trim the start").is_none());
    }
}

#[test]
fn a_quick_clip_drag_keeps_the_clip_under_the_pointer() {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xe - xs > 120.0 && (xs + xe) / 2.0 > tl.min.x + 60.0 && (xs + xe) / 2.0 < tl.max.x - 60.0);
    let s = h.state().engine.session();
    let grab = pos2((x_of(s, tl, clip.start) + x_of(s, tl, clip.end())) / 2.0, lane.min.y + lane.height() * 0.75);
    let by = sample_at(s, tl, grab.x + 40.0) - sample_at(s, tl, grab.x);
    quick_drag(&mut h, grab, grab + vec2(40.0, 0.0));
    let after = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
    assert_eq!(after.start - clip.start, by, "the clip trails the pointer");
}

/// The Edit window, and from where to where to drag in it for `what`.
fn drag_for(what: &str) -> (Harness<'static, SoundApp>, Pos2, Pos2) {
    // (each kind in a function of its own: a test build keeps the window of every arm on the stack)
    match what {
        "a selection" | "a take" | "a zoom" | "a new MIDI clip" | "a breakpoint" | "a pencil stroke" => drag_in_a_lane(what),
        "a range on a ruler" | "a marker" | "a tempo change" | "a marker by its name at the view's edge" => drag_on_a_ruler(what),
        "a folder's block" | "a selection over a folder's block" => drag_on_a_folder(what),
        _ => drag_on_a_clip(what),
    }
}

fn drag_in_a_lane(what: &str) -> (Harness<'static, SoundApp>, Pos2, Pos2) {
    let with = |tool: &str, kind: &str| {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 3, "kind": kind})).unwrap();
        engine.execute("edit.tool", &json!({"tool": tool})).unwrap();
        harness_with(engine)
    };
    let from_lane = |h: Harness<'static, SoundApp>, by: egui::Vec2| {
        let from = lane_point(&h, 0);
        (h, from, from + by)
    };
    match what {
        "a selection" => from_lane(with("selector", "audio"), vec2(180.0, 200.0)),
        "a take" => {
            let (h, lane) = a_take("slip", "smart");
            (h, lane.left_center() + vec2(110.0, 0.0), lane.left_center() + vec2(290.0, 0.0))
        }
        "a zoom" => from_lane(with("zoom", "audio"), vec2(180.0, 0.0)),
        "a new MIDI clip" => from_lane(with("pencil", "midi"), vec2(180.0, 0.0)),
        "a breakpoint" => {
            let (h, _, [_, b], _) = breakpoints_over_a_clip("grabber");
            (h, b, b + vec2(-40.0, -15.0))
        }
        "a pencil stroke" => {
            let (h, _, [a, b], _) = breakpoints_over_a_clip("pencil");
            (h, a + vec2(20.0, 0.0), b + vec2(20.0, -15.0))
        }
        _ => panic!("no such drag: {what}"),
    }
}

fn drag_on_a_ruler(what: &str) -> (Harness<'static, SoundApp>, Pos2, Pos2) {
    match what {
        "a range on a ruler" => {
            let h = harness_with_ruler("min_secs", &[("edit.mode", json!({"mode": "grid"}))]);
            let from = ruler_point(&h, 110.0);
            (h, from, from + vec2(180.0, 0.0))
        }
        "a marker" | "a tempo change" => {
            let marker = what == "a marker";
            let add = if marker { ("markers.add", json!({"at": 96_000})) } else { ("event.tempo", json!({"at": 96_000, "bpm": 90.0})) };
            let h = harness_with_ruler(if marker { "markers" } else { "tempo" }, &[("edit.mode", json!({"mode": "grid"})), add]);
            let from = pos2(clip_x(&h, 96_000) + if marker { 1.0 } else { 20.0 }, ruler_point(&h, 0.0).y);
            (h, from, from + vec2(120.0, 0.0))
        }
        "a marker by its name at the view's edge" => {
            let add = ("markers.add", json!({"at": 96_000, "name": "Second verse"}));
            let mut h = harness_with_ruler("markers", &[("edit.mode", json!({"mode": "grid"})), add]);
            let to_edge = clip_x(&h, 96_000) - timeline(&h).min.x - 2.0;
            scroll_by(&mut h, to_edge);
            let from = ruler_point(&h, 50.0);
            (h, from, from + vec2(120.0, 0.0))
        }
        _ => panic!("no such drag: {what}"),
    }
}

fn drag_on_a_folder(what: &str) -> (Harness<'static, SoundApp>, Pos2, Pos2) {
    let mut engine = soundcraft_engine::demo::demo_engine();
    let folder = engine.execute("track.move_to_new_folder", &json!({"tracks": ["Kick", "Snare", "Hats"]})).unwrap()["folder"].clone();
    engine.execute("track.folder_toggle", &json!({"track": folder, "open": false})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    let h = harness_with(engine);
    let row = row(&h, row_ids(&h).iter().position(|id| folder == json!(id.0)).unwrap());
    let half = if what == "a folder's block" { 8.0 } else { -8.0 };
    let from = pos2(timeline(&h).min.x + 100.0, row.center().y + half);
    (h, from, from + vec2(60.0, 0.0))
}

fn drag_on_a_clip(what: &str) -> (Harness<'static, SoundApp>, Pos2, Pos2) {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 200.0);
    let s = h.state().engine.session();
    let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
    let low = lane.min.y + lane.height() * 0.75;
    let (mut from, by) = match what {
        "a clip's start" => (pos2(xs + 2.0, low), vec2(60.0, 0.0)),
        "a clip's end" => (pos2(xe - 2.0, low), vec2(-60.0, 0.0)),
        "a clip" => (pos2((xs + xe) / 2.0, low), vec2(60.0, 0.0)),
        "a fade" => (pos2(xs + 6.0, lane.min.y + 4.0), vec2(60.0, 0.0)),
        "a clip's gain" | "the gain of a clip cut off at the view's edge" => (clip_gain_icon(s, tl, lane, &clip).unwrap().center(), vec2(0.0, 40.0)),
        _ => panic!("no such drag: {what}"),
    };
    if what.ends_with("at the view's edge") {
        scroll_by(&mut h, from.x - tl.min.x + 60.0);
        from.x = tl.min.x + 8.0;
    }
    (h, from, from + by)
}

/// A button pressed or let go, for the input of a frame that gets more than that.
fn button(pos: Pos2, button: egui::PointerButton, pressed: bool) -> egui::Event {
    egui::Event::PointerButton { pos, button, pressed, modifiers: egui::Modifiers::NONE }
}

fn release(pos: Pos2) -> egui::Event {
    button(pos, egui::PointerButton::Primary, false)
}

/// What a drag for `what` makes of the session. Halfway, `rest` makes the rest of its input from where the pointer is and
/// where the drag goes. A frame gets one event of it or, in a `slow` window, all of it.
fn dragged(what: &str, rest: impl Fn(Pos2, Pos2) -> Vec<egui::Event>, slow: bool) -> std::sync::Arc<Session> {
    let (mut h, from, to) = drag_for(what);
    let (before, halfway) = (h.state().engine.session_arc(), from.lerp(to, 0.5));
    h.hover_at(from);
    h.drag_at(from);
    h.hover_at(halfway);
    h.step();
    let events = rest(halfway, to);
    // What follows a press in the input of one frame gets to the window in the next one.
    let frames = events.len();
    if slow {
        h.input_mut().events.extend(events);
    } else {
        events.into_iter().for_each(|event| h.event(event));
    }
    h.run_steps(frames);
    let after = h.state().engine.session_arc();
    assert!(slow || after != before, "{what} does something");
    after
}

/// The end of a drag that nothing comes between.
fn straight(_: Pos2, to: Pos2) -> Vec<egui::Event> {
    vec![egui::Event::PointerMoved(to), release(to)]
}

#[test]
fn a_drag_ends_where_the_button_is_let_go_in_a_slow_frame_too() {
    let and_on = |at, to| [straight(at, to), vec![egui::Event::PointerMoved(to + vec2(30.0, 30.0))]].concat();
    let mut drags = vec!["a selection", "a take", "a zoom", "a new MIDI clip", "a breakpoint", "a pencil stroke"];
    drags.extend(["a clip's start", "a clip's end", "a clip", "a fade", "a clip's gain"]);
    drags.retain(|what| dragged(what, and_on, true) != dragged(what, straight, false));
    assert_eq!(drags, [""; 0], "these end elsewhere");
}

#[test]
fn a_drag_goes_on_while_any_button_is_down_in_a_slow_frame_too() {
    let middle = |at, pressed| button(at, egui::PointerButton::Middle, pressed);
    let clicked = |at, to| vec![middle(at, true), middle(at, false), egui::Event::PointerMoved(to), release(to)];
    let let_go_last = |at, to| vec![middle(at, true), release(at), egui::Event::PointerMoved(to), middle(to, false)];
    let expected = dragged("a clip", straight, false).tracks.clone();
    for slow in [false, true] {
        assert_eq!(dragged("a clip", clicked, slow).tracks, expected, "another button is clicked, in a slow frame: {slow}");
        assert_eq!(dragged("a clip", let_go_last, slow).tracks, expected, "another button is let go last, in a slow frame: {slow}");
    }
}

type Inputs = Vec<Vec<egui::Event>>;

/// A finger, in a browser or on Wayland. A browser first reports the button alone, in a pass of its own, then again with the touch.
fn finger(browser: bool, id: u64, phase: egui::TouchPhase, pos: Pos2) -> Inputs {
    use egui::{Event, TouchPhase};
    let touch = Event::Touch { device_id: egui::TouchDeviceId(0), id: egui::TouchId(id), phase, pos, force: None };
    let press = button(pos, egui::PointerButton::Primary, true);
    match (phase, browser) {
        (TouchPhase::Start, true) => vec![vec![press.clone()], vec![press, touch]],
        (TouchPhase::Start, false) => vec![vec![touch, Event::PointerMoved(pos), press]],
        (TouchPhase::Move, _) => vec![vec![Event::PointerMoved(pos), touch]],
        (TouchPhase::End, true) => vec![vec![release(pos)], vec![release(pos), Event::PointerGone, touch]],
        (TouchPhase::End, false) => vec![vec![touch, release(pos), Event::PointerGone]],
        (TouchPhase::Cancel, true) => vec![vec![touch]],
        (TouchPhase::Cancel, false) => vec![vec![touch, Event::PointerGone]],
    }
}

fn finger_drag(browser: bool, from: Pos2, to: Pos2, end: Inputs) -> Inputs {
    use egui::TouchPhase::{Move, Start};
    [finger(browser, 1, Start, from), finger(browser, 1, Move, from.lerp(to, 0.5)), finger(browser, 1, Move, to), end].concat()
}

/// Two fingers that land together in a browser, which repeats the first one's press with the second one's touch. The system takes both back.
fn two_fingers(at: Pos2, next: Pos2) -> Inputs {
    use egui::TouchPhase::{Cancel, Start};
    let mut inputs = [finger(true, 1, Start, at), finger(true, 2, Start, next), finger(true, 1, Cancel, at), finger(true, 2, Cancel, next)].concat();
    inputs[3][0] = button(at, egui::PointerButton::Primary, true);
    vec![inputs[0].clone(), inputs[1..3].concat(), inputs[3..].concat()]
}

/// `next` starts in the last one of `inputs`.
fn at_once(mut inputs: Inputs, mut next: Inputs) -> Inputs {
    inputs.last_mut().unwrap().append(&mut next.remove(0));
    [inputs, next].concat()
}

fn feed(h: &mut Harness<SoundApp>, inputs: Inputs) {
    for events in [inputs, vec![vec![]; 3]].concat() {
        let (ctx, mut raw) = (h.ctx.clone(), std::mem::take(h.input_mut()));
        raw.events.extend(events);
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    }
}

fn status_bar(h: &Harness<SoundApp>) -> Pos2 {
    h.ctx.content_rect().center_bottom() - vec2(0.0, 8.0)
}

fn tracks_and_panels(h: &Harness<SoundApp>) -> serde_json::Value {
    json!([h.state().engine.session().tracks, h.state().ui.docking])
}

/// The system takes a finger back for a gesture of its own, and no release comes.
#[test]
fn a_drag_whose_finger_the_system_takes_back_drops_nothing_then_or_at_the_next_tap() {
    use egui::TouchPhase::{Cancel, End, Start};
    for what in ["a clip", "a file", "a tab"] {
        let (mut h, mut from, mut to) = drag_for("a clip");
        if what == "a file" {
            (from, to) = (h.get_by_label("Hats (1ch)").rect().center(), timeline(&h).min + vec2(40.0, 20.0));
        } else if what == "a tab" {
            (from, to) = (h.get_by_role_and_label(Role::Tab, "Clips").rect().center(), timeline(&h).center());
        }
        let (before, at) = (tracks_and_panels(&h), lane_point(&h, 3));
        let tap = [finger(false, 9, Start, at), finger(false, 9, End, at)].concat();
        let on_wayland = finger_drag(false, from, to, finger(false, 1, Cancel, to));
        // No release comes for a finger that is lifted outside the window there.
        let after_one_outside = [finger(false, 2, Start, to), vec![finger(false, 2, End, to)[0][..1].to_vec()], on_wayland.clone()].concat();
        // In a slow frame a whole tap comes in one input, and craft-ui holds its release back.
        let tap_on_nothing = [finger(false, 2, Start, status_bar(&h)), finger(false, 2, End, status_bar(&h))].concat().concat();
        let after_a_tap = [vec![tap_on_nothing], on_wayland].concat();
        let on_nothing = two_fingers(status_bar(&h), status_bar(&h) - vec2(300.0, 0.0));
        let mut taken_back = vec![after_one_outside, after_a_tap, on_nothing, two_fingers(from, from)];
        for browser in [true, false] {
            let inputs = finger_drag(browser, from, to, finger(browser, 1, Cancel, to));
            for apart in usize::from(browser)..inputs.len() {
                taken_back.push([inputs[..apart].to_vec(), vec![inputs[apart..].concat()]].concat());
            }
        }
        for inputs in taken_back {
            feed(&mut h, inputs.clone());
            let held = h.ctx.input(|i| i.pointer.any_down() || i.pointer.has_pointer()) || egui::DragAndDrop::has_any_payload(&h.ctx);
            feed(&mut h, tap.clone());
            assert!(!held && tracks_and_panels(&h) == before, "{what}, held: {held}, {inputs:?}");
            feed(&mut h, at_once(inputs.clone(), tap.clone()));
            assert!(tracks_and_panels(&h) == before, "{what}, with the tap in the input of the cancel, {inputs:?}");
        }
    }
}

#[test]
fn a_finger_the_system_takes_back_takes_no_other_press_with_it() {
    use egui::TouchPhase::{Cancel, End, Move, Start};
    let after = |inputs: &dyn Fn(Pos2, Pos2) -> Inputs| {
        let (mut h, from, to) = drag_for("a clip");
        feed(&mut h, inputs(from, to));
        tracks_and_panels(&h)
    };
    let drag = |from, to| finger_drag(true, from, to, finger(true, 1, End, to));
    let dropped = after(&drag);
    assert!(dropped != after(&|_, _| vec![]), "a finger drops the clip");
    let moved = |to| vec![vec![egui::Event::PointerMoved(to)]];
    let palm = |at| [finger(true, 2, Start, at + vec2(0.0, 60.0)), finger(true, 2, Cancel, at), moved(at)].concat();
    let press = |at| vec![vec![button(at, egui::PointerButton::Primary, true)]];
    let below = |at| two_fingers(at + vec2(0.0, 60.0), at + vec2(0.0, 60.0));
    let slowly =
        |from, to| [finger(true, 1, Start, from), vec![vec![]; 3], finger(true, 1, Move, to), finger(true, 1, Move, to), finger(true, 1, End, to)];
    let next = |end: Inputs, at| vec![[end, finger(false, 2, Start, at), finger(false, 2, Cancel, at)].concat().concat()];
    let cases: [(&str, &dyn Fn(Pos2, Pos2) -> Inputs); 6] = [
        ("a palm, while a finger drags", &|from, to| finger_drag(true, from, to, [palm(to), finger(true, 1, End, to)].concat())),
        ("a palm, while the mouse drags", &|from, to| [press(from), moved(to), palm(to), vec![vec![release(to)]]].concat()),
        ("the next finger, in the input of the drop", &|from, to| finger_drag(false, from, to, next(finger(false, 1, End, to), to))),
        ("a finger, in the input of the mouse's drop", &|from, to| [press(from), moved(to), next(vec![vec![release(to)]], to)].concat()),
        ("two fingers, right before", &|from, to| [below(to), slowly(from, to).concat()].concat()),
        ("two fingers, in the input of the press", &|from, to| at_once(below(to), slowly(from, to).concat())),
    ];
    for (taken_back, inputs) in cases {
        assert!(after(inputs) == dropped, "{taken_back}");
    }
    for moves in 0..3 {
        let (mut h, from, to) = drag_for("a clip");
        let lands = finger(true, 2, Start, status_bar(&h));
        feed(&mut h, lands);
        assert!(!h.ctx.egui_is_using_pointer(), "the status bar takes no press");
        let dragged = vec![vec![egui::Event::PointerMoved(to)]; moves];
        feed(&mut h, [press(from), dragged, finger(true, 2, Cancel, to), moved(to), moved(to), vec![vec![release(to)]]].concat());
        assert!(tracks_and_panels(&h) == dropped, "a palm that lay on the status bar, {moves} moves into a drag of the mouse");
    }
    let (mut h, from, to) = drag_for("a clip");
    h.state_mut().synthetic = [press(from), moved(to), moved(to), moved(to), vec![vec![release(to)]]].concat().concat();
    feed(&mut h, palm(to));
    assert!(tracks_and_panels(&h) == dropped, "a palm, while a script drags");
    let [kick, snare] = ["Kick", "Snare"].map(|track| h.get_by_label(&format!("Mute for {track}")).rect().center());
    for browser in [true, false] {
        let tap = [finger(browser, 2, Start, snare), finger(browser, 2, End, snare)].concat();
        let [start, cancel] = [Start, Cancel].map(|phase| finger(browser, 1, phase, kick));
        let tapped = after(&|_, _| tap.clone());
        let after_kick = at_once([start.clone(), cancel.clone()].concat(), tap.clone());
        assert!(after(&|_, _| after_kick.clone()) == tapped, "a tap on Snare's Mute, after a finger on Kick's, {browser}");
        let [tap, start, cancel] = [tap, start, cancel].map(|inputs| inputs.concat());
        let mut in_slow_frames = vec![vec![[&tap[..], &start, &cancel].concat()], vec![tap.clone(), [&start[..], &cancel].concat()]];
        // A browser runs a pass for every press, so its presses share an input only while the hook waits after an earlier cancel.
        if !browser {
            in_slow_frames.push(vec![[tap, start].concat(), cancel]);
        }
        for inputs in in_slow_frames {
            assert!(after(&|_, _| inputs.clone()) == tapped, "a tap on Snare's Mute, before a finger on Kick's, {inputs:?}");
        }
    }
}

/// A finger next to the first one, which is at `first`. A browser reports its press too, and then the first one's with each touch.
fn next_finger(browser: bool, id: u64, first: Pos2, phase: egui::TouchPhase, pos: Pos2) -> Inputs {
    use egui::Event::{PointerButton, PointerMoved, Touch};
    let mut inputs = finger(browser, id, phase, pos);
    let last = inputs.last_mut().unwrap();
    last.retain(|event| browser || matches!(event, Touch { .. }));
    for event in last {
        if let PointerMoved(at) | PointerButton { pos: at, .. } = event {
            *at = first;
        }
    }
    inputs
}

fn samples_per_px(h: &Harness<SoundApp>) -> f64 {
    h.state().engine.session().edit.zoom.samples_per_px
}

fn track_list(h: &Harness<SoundApp>) -> Pos2 {
    timeline(h).left_center() - vec2(60.0, 0.0)
}

/// Each pinch moved the clip or selected something as well. With a thumb on the edge of the screen there was no zoom.
#[test]
fn two_fingers_on_the_timeline_zoom_it_and_edit_nothing() {
    use egui::TouchPhase::{End, Move, Start};
    let made = |h: &Harness<SoundApp>| {
        let (s, transport) = (h.state().engine.session(), &h.state().engine.transport);
        let edit = soundcraft_model::EditState { zoom: Default::default(), ..s.edit.clone() };
        (s.tracks.clone(), edit, transport.position)
    };
    let thumbs: [fn(&Harness<SoundApp>) -> Pos2; 2] = [status_bar, track_list];
    // How long the first finger is alone, and how far it gets. In a browser the next one's press ends the gain's undo step (#3820).
    let kinds = [("a clip", 20, vec2(3.0, 0.0)), ("a ruler", 0, vec2(8.0, 0.0)), ("a clip's gain", 0, vec2(0.0, 12.0))];
    for ((what, alone, by), browser) in kinds.into_iter().flat_map(|kind| [(kind, false), (kind, true)]).take(5) {
        let zooms = |thumb: Option<fn(&Harness<SoundApp>) -> Pos2>| {
            let (mut h, mut at, _) = drag_for(if what == "a ruler" { "a clip" } else { what });
            if what == "a ruler" {
                at.y = h.state().edit_layout.body[1] + 10.0;
                h.state_mut().engine.session_mut().edit.link_timeline_edit = false;
            }
            let thumb = thumb.map(|at| at(&h));
            let other = h.state().engine.session().tracks.iter().flat_map(|t| t.clips()).next().unwrap().id.0;
            for select in [json!({"clips": [other]}), json!({"tracks": ["Hats"], "exact": true})] {
                h.state_mut().engine.execute("edit.select", &select).unwrap();
            }
            let between = |h: &Harness<SoundApp>| sample_at(h.state().engine.session(), timeline(h), at.x + 30.0);
            let (before, wide, middle) = (made(&h), samples_per_px(&h), between(&h));
            let first = |phase, by| match thumb {
                Some(thumb) => next_finger(browser, 1, thumb, phase, at + by),
                None => finger(browser, 1, phase, at + by),
            };
            let second = |from: f32, phase, x: f32| next_finger(browser, 2, thumb.unwrap_or(at + vec2(from, 0.0)), phase, at + vec2(x, 90.0));
            let below = status_bar(&h) - vec2(300.0, 0.0);
            let another = |id, from: f32| next_finger(browser, id, thumb.unwrap_or(at + vec2(from, 0.0)), Start, below);
            let spread = |from: f32, next: Inputs| {
                let moved = |by: f32| [first(Move, vec2(from - by, 0.0)), second(from - by, Move, from + 60.0 + by)].concat();
                [second(from, Start, from + 60.0), next, moved(10.0), moved(20.0)].concat()
            };
            feed(&mut h, thumb.map_or_else(Vec::new, |thumb| finger(browser, 3, Start, thumb)));
            feed(&mut h, first(Start, egui::Vec2::ZERO));
            h.run_steps(alone);
            feed(&mut h, [first(Move, by), spread(0.0, vec![])].concat());
            let (once, moved) = (samples_per_px(&h), between(&h) - middle);
            assert!((moved as f64).abs() < 2.0 * wide, "{what}, in a browser: {browser}, thumb: {thumb:?}: {moved} samples off");
            feed(&mut h, [second(-20.0, End, 80.0), first(Move, vec2(30.0, 0.0)), spread(30.0, another(4, 30.0))].concat());
            let twice = samples_per_px(&h);
            feed(&mut h, [another(5, 10.0), first(Move, vec2(-10.0, 0.0)), second(-10.0, End, 110.0), first(End, vec2(-10.0, 0.0))].concat());
            feed(&mut h, thumb.map_or_else(Vec::new, |thumb| finger(browser, 3, End, thumb)));
            assert!(made(&h) == before, "{what}, in a browser: {browser}, thumb: {thumb:?}");
            [wide, once, twice]
        };
        let alone = zooms(None);
        assert!(alone.is_sorted_by(|a, b| a > b), "{what}, in a browser: {browser}: {alone:?}");
        for thumb in thumbs.into_iter().filter(|_| what == "a clip") {
            let beside = zooms(Some(thumb));
            assert!(beside.iter().zip(alone).all(|(a, b)| (a / b - 1.0).abs() < 1e-6), "{what}, in a browser: {browser}: {beside:?}, not {alone:?}");
        }
    }
}

/// A slow frame brings the last move, the end of the pinch and the next tap together.
#[test]
fn a_pinch_that_ends_in_one_input_zooms_as_far_and_leaves_the_next_tap_alone() {
    use egui::TouchPhase::{End, Move, Start};
    // How many of these inputs come in frames of their own, before the others come together. The tap can come a frame later.
    let after = |what: &str, apart: usize, tap: Option<usize>| {
        let (mut h, at, _) = drag_for(what);
        let made = |h: &Harness<SoundApp>| (samples_per_px(h), selection(h));
        let before = made(&h);
        let first = |phase, x: f32| finger(false, 1, phase, at + vec2(x, 0.0));
        let second = |phase, x: f32| next_finger(false, 2, at, phase, at + vec2(x, 90.0));
        let pinch = [first(Start, 0.0), second(Start, 60.0), second(Move, 140.0), second(End, 140.0), first(End, 0.0)].concat();
        let mut inputs = pinch.clone();
        let mut together = vec![inputs.split_off(apart.min(inputs.len())).concat()];
        if let Some(later) = tap {
            together.resize(1 + later, Vec::new());
            together[later].append(&mut finger(false, 3, Start, at).concat());
        }
        feed(&mut h, inputs);
        feed(&mut h, together);
        if tap.is_some() {
            feed(&mut h, [finger(false, 3, End, at), pinch].concat());
        }
        let now = made(&h);
        assert!(now.0 < before.0, "{what}, {apart}: it zooms in");
        assert_eq!(now.1 != before.1, tap.is_some(), "{what}, {apart}: only a tap selects: {now:?}");
        let edit = &h.state().engine.session().edit;
        json!([edit.zoom, edit.selected_clips])
    };
    for (what, tap) in [("a clip", Some(0)), ("a clip", Some(1)), ("a clip", None), ("a selection", Some(1)), ("a selection", None)] {
        let slowly = after(what, usize::MAX, tap);
        for apart in 0..3 {
            assert_eq!(after(what, apart, tap), slowly, "{what}, {apart}, then a tap: {tap:?}");
        }
    }
}

fn selection(h: &Harness<SoundApp>) -> serde_json::Value {
    let edit = &h.state().engine.session().edit;
    json!([edit.selected_clips, edit.selection.start, edit.selection.end])
}

#[test]
fn a_finger_that_lands_as_a_long_drag_ends_does_not_zoom() {
    use egui::TouchPhase::{End, Move, Start};
    let after = |together: bool| {
        let (mut h, from, to) = drag_for("a selection");
        feed(&mut h, [finger(false, 1, Start, from), finger(false, 1, Move, to)].concat());
        h.run_steps(60);
        let further = to + vec2(30.0, 0.0);
        let last = [next_finger(false, 2, from, Start, from + vec2(60.0, 90.0)), finger(false, 1, Move, further), finger(false, 1, End, further)];
        feed(&mut h, if together { vec![last.concat().concat()] } else { last.concat() });
        (selection(&h), samples_per_px(&h))
    };
    assert_eq!(after(true), after(false));
}

/// The Mix window, with a selection of an agent, or another session can come up before egui lets go of the press.
#[test]
fn a_pinch_takes_its_press_back_in_the_mix_window_too_but_not_in_another_session() {
    use egui::TouchPhase::{End, Move, Start};
    let tracks = |h: &Harness<SoundApp>| json!(h.state().engine.session().tracks);
    let select = json!({"start": 100, "end": 200});
    for another_session in [false, true] {
        let (mut h, at, _) = drag_for("a clip's gain");
        let before = tracks(&h);
        feed(&mut h, [finger(false, 1, Start, at), finger(false, 1, Move, at + vec2(0.0, 12.0))].concat());
        h.input_mut().events.append(&mut next_finger(false, 2, at, Start, at + vec2(60.0, 90.0)).concat());
        h.step();
        if another_session {
            h.state_mut().run("edit.select", select.clone()).unwrap();
            h.state_mut().document_replaced();
        } else {
            h.state_mut().ui.window = MainWindow::Mix;
            send(&mut h, &select);
        }
        let now = tracks(&h);
        assert_ne!(now, before);
        feed(&mut h, vec![]);
        let wide = samples_per_px(&h);
        let second = |phase, x: f32| next_finger(false, 2, at, phase, at + vec2(x, 90.0));
        let lift = [second(End, 140.0), finger(false, 1, End, at + vec2(0.0, 12.0))].concat();
        for inputs in [vec![], second(Move, 140.0), lift, vec![]] {
            feed(&mut h, inputs);
            assert!(!another_session || samples_per_px(&h) == wide, "the fingers of the old session zoom the new one");
            assert_eq!(tracks(&h), if another_session { now.clone() } else { before.clone() }, "another session: {another_session}");
            let selection = &h.state().engine.session().edit.selection;
            assert_eq!((selection.start, selection.end), (100, 200), "another session: {another_session}");
            h.state_mut().ui.window = MainWindow::Edit;
        }
    }
}

#[test]
fn a_pinch_keeps_what_an_agent_selects_while_it_goes_on() {
    use egui::TouchPhase::{End, Move, Start};
    let select = json!({"start": 100, "end": 200});
    // How many inputs of the pinch come before the frame of the command, which brings the others.
    for (what, apart) in [("a clip", 1), ("a selection", 1), ("a selection", 2), ("a selection", 3)] {
        let (mut h, at, _) = drag_for(what);
        let tracks = |h: &Harness<SoundApp>| h.state().engine.session().edit.selected_tracks.clone();
        let last = h.state().engine.session().tracks.last().unwrap().id.0;
        h.state_mut().engine.execute("edit.select", &json!({"tracks": [last], "exact": true})).unwrap();
        let before = tracks(&h);
        let wide = samples_per_px(&h);
        let second = |phase, x: f32| next_finger(false, 2, at, phase, at + vec2(x, 90.0));
        let mut pinch =
            [finger(false, 1, Start, at), second(Start, 60.0), second(Move, 140.0), second(End, 140.0), finger(false, 1, End, at)].concat();
        let together = pinch.split_off(apart).concat();
        feed(&mut h, pinch);
        assert_eq!(tracks(&h) != before, (what, apart) == ("a selection", 1), "{what}, {apart}: the press selects its track");
        send(&mut h, &select);
        feed(&mut h, vec![together]);
        assert!(samples_per_px(&h) < wide, "{what}, {apart}: it zooms in");
        assert_eq!(tracks(&h), before, "{what}, {apart}");
        let selection = &h.state().engine.session().edit.selection;
        assert_eq!((selection.start, selection.end), (100, 200), "{what}, {apart}");
    }
}

/// An agent's `edit.select`, which runs in the next frame.
fn send(h: &mut Harness<SoundApp>, select: &serde_json::Value) {
    let (to_app, requests) = std::sync::mpsc::channel();
    to_app.send(crate::control::ControlRequest::new("engine.execute", json!({"id": "edit.select", "params": select})).0).unwrap();
    h.state_mut().control_rx = Some(requests);
}

#[test]
fn a_finger_on_a_menu_over_the_timeline_does_not_zoom_it() {
    use egui::TouchPhase::{Move, Start};
    let (mut h, at, _) = drag_for("a clip");
    feed(&mut h, finger(false, 1, Start, at));
    h.run_steps(60);
    let (menu, wide) = (h.get_by_label("Rename...").rect().center(), samples_per_px(&h));
    let second = |phase, x: f32| next_finger(false, 2, at, phase, menu + vec2(x, 0.0));
    feed(&mut h, [second(Start, 0.0), second(Move, 30.0)].concat());
    assert_eq!(samples_per_px(&h), wide);
}

#[test]
fn a_finger_that_left_while_the_mix_window_was_shown_does_not_zoom() {
    use egui::TouchPhase::{End, Move, Start};
    let (mut h, at, to) = drag_for("a clip");
    let (thumb, wide) = (status_bar(&h), samples_per_px(&h));
    feed(&mut h, [finger(false, 1, Start, thumb), next_finger(false, 2, thumb, Start, at)].concat());
    h.state_mut().ui.window = crate::MainWindow::Mix;
    feed(&mut h, next_finger(false, 2, thumb, End, at));
    h.state_mut().ui.window = crate::MainWindow::Edit;
    feed(&mut h, [next_finger(false, 3, thumb, Start, at), next_finger(false, 3, thumb, Move, to)].concat());
    assert_eq!(samples_per_px(&h), wide);
}

#[test]
fn two_fingers_zoom_while_another_one_holds_something_else() {
    use egui::TouchPhase::{Move, Start};
    for (what, browser) in ["a track's height", "a level over the timeline"].into_iter().flat_map(|what| [(what, false), (what, true)]) {
        let after = |pinch: bool| {
            let (mut h, at, _) = drag_for("a clip");
            let (from, by) = if what == "a track's height" {
                let bottom = clip_on_screen(&h, |xs, xe| (xs..xe).contains(&at.x)).1.max.y;
                (pos2(track_list(&h).x, bottom), vec2(0.0, 40.0))
            } else {
                h.state_mut().run("view.edit_io", json!({})).unwrap();
                h.run_steps(3);
                h.get_by_role_and_label(Role::Button, "Kick volume -3.0").click_accesskit();
                h.run_steps(3);
                (h.get_by_label("Kick level").rect().center(), vec2(0.0, -12.0))
            };
            let held = |phase, times: f32| finger(browser, 3, phase, from + times * by);
            let zoom = |id, phase, x: f32| next_finger(browser, id, from + by, phase, at + vec2(x, 0.0));
            feed(&mut h, [held(Start, 0.0), held(Move, 1.0)].concat());
            if pinch {
                feed(&mut h, zoom(1, Start, 0.0));
                h.run_steps(20);
                feed(&mut h, [zoom(1, Move, 8.0), zoom(2, Start, 60.0), zoom(2, Move, 90.0)].concat());
            }
            let paused = h.state().engine.session().tracks.clone();
            feed(&mut h, held(Move, 4.0));
            let tracks = h.state().engine.session().tracks.clone();
            (tracks != paused, tracks, samples_per_px(&h))
        };
        let ((_, tracks, wide), (follows, pinched, narrow)) = (after(false), after(true));
        // In a browser the next finger's press moves what the first one holds (#3820).
        assert!(follows && (browser || pinched == tracks) && narrow < wide, "{what}, in a browser: {browser}: {narrow} of {wide}");
    }
}

#[test]
fn fingers_on_the_timeline_leave_the_mouse_alone() {
    use egui::TouchPhase::{Cancel, End, Start};
    let moved = |to| vec![vec![egui::Event::PointerMoved(to)]];
    for (what, browser) in ["a clip", "a selection"].into_iter().flat_map(|what| [(what, false), (what, true)]) {
        let after = |before: &dyn Fn(Pos2) -> Inputs, during: &dyn Fn(Pos2) -> Inputs| {
            let (mut h, from, to) = drag_for(what);
            let press = vec![vec![egui::Event::PointerMoved(from), button(from, egui::PointerButton::Primary, true)]];
            let drop = [moved(to), moved(to), vec![vec![release(to)]]].concat();
            feed(&mut h, before(from));
            feed(&mut h, [press, moved(from.lerp(to, 0.5)), during(from), drop].concat());
            let s = h.state().engine.session();
            if what == "a clip" { json!(s.tracks) } else { json!(s.edit.selection) }
        };
        let second = |phase, from: Pos2| next_finger(browser, 2, from + vec2(100.0, 150.0), phase, from + vec2(200.0, 150.0));
        let two = |from: Pos2| [finger(browser, 1, Start, from + vec2(100.0, 150.0)), second(Start, from)].concat();
        let again = |from: Pos2| [two(from), second(End, from), second(Start, from)].concat();
        let none = |_: Pos2| Vec::new();
        let taken_back = |from: Pos2| finger(browser, 1, Cancel, from + vec2(100.0, 150.0));
        let alone = after(&none, &none);
        assert!(after(&none, &two) == alone, "{what}, in a browser: {browser}, two fingers come");
        assert!(after(&two, &none) == alone, "{what}, in a browser: {browser}, two fingers rest");
        assert!(after(&two, &taken_back) == alone, "{what}, in a browser: {browser}, the system takes one back");
        assert!(after(&again, &|from| second(Cancel, from)) == alone, "{what}, in a browser: {browser}, one that came back is taken back");
    }
}

#[test]
fn a_finger_that_moves_while_the_mouse_drags_zooms_only_after_that() {
    use egui::TouchPhase::{End, Move, Start};
    let (mut h, from, to) = drag_for("a clip");
    let first = |phase| finger(false, 1, phase, from + vec2(100.0, 150.0));
    let second = |phase, x| next_finger(false, 2, from + vec2(100.0, 150.0), phase, from + vec2(x, 150.0));
    let mouse = |to| vec![vec![egui::Event::PointerMoved(to)]];
    let wide = samples_per_px(&h);
    let press = vec![vec![egui::Event::PointerMoved(from), button(from, egui::PointerButton::Primary, true)]];
    feed(&mut h, [first(Start), second(Start, 200.0), press, mouse(to), second(Move, 260.0)].concat());
    h.run_steps(20);
    assert_eq!(samples_per_px(&h), wide, "the mouse drags");
    feed(&mut h, [vec![vec![release(to)]], first(End), first(Start), second(Move, 320.0)].concat());
    assert!(samples_per_px(&h) < wide, "the mouse has let go");
}

/// A thumb that rests on the edge of the screen made a pinch of every drag.
#[test]
fn a_finger_that_comes_during_a_drag_does_not_zoom() {
    use egui::TouchPhase::{End, Move, Start};
    let thumbs: [fn(&Harness<SoundApp>) -> Pos2; 3] = [status_bar, track_list, |h| timeline(h).center()];
    for browser in [false, true] {
        let after = |thumb: Option<fn(&Harness<SoundApp>) -> Pos2>| {
            let (mut h, from, to) = drag_for("a clip");
            let half = from.lerp(to, 0.5);
            let thumb = thumb.map_or_else(Vec::new, |at| next_finger(browser, 2, half, Start, at(&h)));
            feed(&mut h, [finger(browser, 1, Start, from), finger(browser, 1, Move, half)].concat());
            h.run_steps(20);
            feed(&mut h, [thumb, finger(browser, 1, Move, to), finger(browser, 1, End, to)].concat());
            (h.state().engine.session().tracks.clone(), samples_per_px(&h))
        };
        let alone = after(None);
        for (i, thumb) in thumbs.into_iter().enumerate() {
            assert!(after(Some(thumb)) == alone, "thumb {i}, in a browser: {browser}");
        }
    }
}

#[test]
fn a_click_after_a_drag_does_not_move_its_end_in_a_slow_frame() {
    let press = |at| button(at, egui::PointerButton::Primary, true);
    let and_click = |at, to| [straight(at, to), vec![egui::Event::PointerMoved(at), press(at), release(at)]].concat();
    assert_eq!(dragged("a clip", and_click, true).tracks, dragged("a clip", straight, false).tracks);
}

/// A lifted finger is reported as a release and, in the same input, a pointer that is gone.
#[test]
fn a_file_dragged_from_the_clip_list_with_a_finger_lands_where_a_mouse_would_drop_it() {
    let dropped = |lifted: &[egui::Event]| {
        let mut h = smart_demo();
        let (before, from) = (h.state().engine.session().tracks.clone(), h.get_by_label("Hats (1ch)").rect().center());
        let to = timeline(&h).min + vec2(40.0, 20.0);
        h.hover_at(from);
        h.drag_at(from);
        h.hover_at(from.lerp(to, 0.5));
        h.hover_at(to);
        h.step();
        h.input_mut().events.extend([&[release(to)], lifted].concat());
        h.run_steps(2);
        let after = h.state().engine.session().tracks.clone();
        assert_ne!(after, before, "it lands");
        after
    };
    assert_eq!(dropped(&[egui::Event::PointerGone]), dropped(&[]));
}

#[test]
fn the_output_and_send_windows_open_beside_a_finger_as_beside_a_mouse() {
    let opened = |window: &str, control: &str, lifted: &[egui::Event]| {
        let mut h = smart_demo();
        for (command, params) in [
            ("view.edit_io", json!({"value": true})),
            ("view.edit_sends_ae", json!({"value": true})),
            ("track.height", json!({"tracks": ["Snare"], "height": "medium"})),
        ] {
            h.state_mut().run(command, params).unwrap();
        }
        h.run_steps(3);
        let at = h.get_by_label_contains(control).rect().center();
        h.hover_at(at);
        h.drag_at(at);
        h.step();
        h.input_mut().events.extend([&[release(at)], lifted].concat());
        h.run_steps(2);
        h.ctx.memory(|m| m.area_rect(egui::Id::unique(window))).expect(window).min - at
    };
    for (window, control) in [("output_window", "Output window for Snare"), ("send_window", "Send A level for Snare")] {
        assert_eq!(opened(window, control, &[egui::Event::PointerGone]), opened(window, control, &[]), "{window}");
    }
}

#[test]
fn a_drag_from_a_press_in_the_frame_that_ends_another_is_an_undo_step_of_its_own() {
    let (mut h, from, to) = drag_for("a clip's gain");
    start_drag(&mut h, from);
    h.input_mut().events.extend([release(to), button(from, egui::PointerButton::Primary, true)]);
    h.step();
    let first = h.state().engine.session().tracks.clone();
    h.hover_at(to);
    h.drop_at(to);
    h.step();
    assert_ne!(h.state().engine.session().tracks, first, "the second drag does something");
    assert!(h.state_mut().engine.undo());
    assert_eq!(h.state().engine.session().tracks, first);
}

fn wheel(right: f32) -> egui::Event {
    let (unit, delta, phase) = (egui::MouseWheelUnit::Point, vec2(-right, 0.0), egui::TouchPhase::Move);
    egui::Event::MouseWheel { unit, delta, phase, source: egui::MouseWheelSource::Wheel, modifiers: egui::Modifiers::NONE }
}

#[test]
fn stepped_horizontal_scroll_uses_the_end_delta_and_drops_momentum() {
    let mut h = harness_with(soundcraft_engine::demo::demo_engine());
    h.state_mut().run("ui.theme.adjust", json!({"setting": "scroll_granularity", "value": "stepped"})).unwrap();
    let pointer = timeline(&h).center();
    h.hover_at(pointer);
    h.step();
    let position = |h: &Harness<SoundApp>| h.state().engine.session().edit.zoom.scroll;
    let emit = |h: &mut Harness<SoundApp>, phase, source, x| {
        h.input_mut().events.push(egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(x, 0.0),
            modifiers: egui::Modifiers::NONE,
            phase,
            source,
        });
        h.step();
    };
    let real = egui::MouseWheelSource::Wheel;
    let start = position(&h);
    emit(&mut h, egui::TouchPhase::Start, real, -18.0);
    assert_eq!(position(&h), start);
    emit(&mut h, egui::TouchPhase::End, real, -11.0);
    let end = position(&h);
    assert!(end > start, "the real delta on End completed the step");
    emit(&mut h, egui::TouchPhase::Move, egui::MouseWheelSource::Momentum, -100.0);
    h.run_steps(3);
    assert_eq!(position(&h), end);
    emit(&mut h, egui::TouchPhase::Start, real, -20.0);
    assert_eq!(position(&h), end, "the remainder of the last gesture was dropped");
}

/// The view may change with the press or before the pointer has gone far enough for a drag.
#[test]
fn a_drag_is_of_what_was_pressed_when_the_view_changes_before_it_begins() {
    let lanes = ["a selection", "a take", "a zoom", "a breakpoint", "a clip's start", "a clip's end", "a clip", "a clip's gain", "a folder's block"];
    let rulers = ["a range on a ruler", "a marker", "a tempo change"];
    let at_the_edge = ["the gain of a clip cut off at the view's edge", "a marker by its name at the view's edge"];
    let changed = |what: &str, view: &str| {
        let (mut h, from, to) = drag_for(what);
        let made = |h: &Harness<SoundApp>| {
            let s = h.state().engine.session();
            let zoomed = (what == "a zoom").then_some(s.edit.zoom.samples_per_px);
            (s.tracks.clone(), s.markers.clone(), s.tempo.clone(), s.edit.selection, zoomed)
        };
        let before = made(&h);
        let end = sample_at(h.state().engine.session(), timeline(&h), to.x);
        h.hover_at(from);
        h.step();
        h.input_mut().events.extend((view == "scrolled with the press").then(|| wheel(60.0)));
        h.input_mut().events.push(button(from, egui::PointerButton::Primary, true));
        h.step();
        match view {
            "scrolled" => scroll_by(&mut h, 40.0),
            "scrolled down" => h.state_mut().edit_layout.scroll_y += 24.0,
            "zoomed in" => h.state_mut().engine.session_mut().edit.zoom.samples_per_px /= 2.0,
            _ => {}
        }
        h.step();
        assert_eq!(h.state().edit_layout.scroll_y > 0.0, view == "scrolled down");
        let to = pos2(clip_x(&h, end), to.y);
        h.hover_at(from.lerp(to, 0.5));
        h.hover_at(to);
        h.drop_at(to);
        h.run_steps(2);
        let after = made(&h);
        assert!(view != "as it was" || after != before, "{what} does nothing");
        after
    };
    let views = [
        ("scrolled", [&lanes[..], &rulers, &at_the_edge].concat()),
        ("scrolled down", vec!["a fade", "a clip's gain", "a selection over a folder's block"]),
        ("scrolled with the press", vec!["a marker by its name at the view's edge"]),
        ("zoomed in", vec!["a clip's gain", "a tempo change"]),
    ];
    let mut wrong = Vec::new();
    for (view, drags) in views {
        wrong.extend(drags.into_iter().filter(|what| changed(what, view) != changed(what, "as it was")).map(|what| (what, view)));
    }
    assert!(wrong.is_empty(), "these took something else: {wrong:?}");
}

/// What a held button drags would land a page further on.
#[test]
fn playback_scrolls_the_view_only_once_no_button_is_held_on_the_timeline() {
    let expected = dragged("a clip", straight, false).tracks.clone();
    let (mut h, from, to) = drag_for("a clip");
    let scroll = |h: &Harness<SoundApp>| h.state().engine.session().edit.zoom.scroll;
    let play_out_of_view = |h: &mut Harness<SoundApp>| {
        let beyond = sample_at(h.state().engine.session(), timeline(h), timeline(h).max.x + 5.0);
        let transport = &mut h.state_mut().engine.transport;
        (transport.playing, transport.position) = (true, beyond);
        h.run_steps(3);
    };
    h.hover_at(from);
    h.drag_at(from);
    h.step();
    play_out_of_view(&mut h);
    assert_eq!(scroll(&h), 0, "pressed");
    h.hover_at(from.lerp(to, 0.5));
    h.run_steps(3);
    assert_eq!(scroll(&h), 0, "dragged");
    let beside = timeline(&h).min + vec2(-20.0, 10.0);
    let other = |h: &mut Harness<SoundApp>, pos, pressed| {
        h.event(button(pos, egui::PointerButton::Secondary, pressed));
        h.run_steps(2);
    };
    other(&mut h, beside, true);
    assert_eq!(scroll(&h), 0, "another button pressed beside the timeline");
    h.hover_at(to);
    h.drop_at(to);
    other(&mut h, to, false);
    assert_eq!(h.state().engine.session().tracks, expected);
    let page = scroll(&h);
    assert!(page > 0, "let go, it follows the playhead");
    h.hover_at(beside);
    h.drag_at(beside);
    h.step();
    play_out_of_view(&mut h);
    assert!(scroll(&h) > page, "held beside the timeline");
    h.drop_at(beside);
    start_drag(&mut h, from);
    let page = scroll(&h);
    h.input_mut().events.extend([release(from), button(beside, egui::PointerButton::Primary, true)]);
    h.step();
    play_out_of_view(&mut h);
    assert!(scroll(&h) > page, "let go and pressed beside the timeline at once");
    let (mut h, ruler, _) = drag_for("a range on a ruler");
    h.hover_at(ruler);
    h.drag_at(ruler);
    h.step();
    play_out_of_view(&mut h);
    h.drop_at(ruler);
    h.run_steps(3);
    assert_eq!(scroll(&h), 0, "a click on a ruler takes the playhead to a place in view");
}

/// Cmd+Tab in the middle of a drag: the button is still down and the clip lands where it is let go.
#[test]
fn a_clip_held_while_the_window_loses_its_focus_lands_where_it_is_let_go() {
    let expected = dragged("a clip", straight, false).tracks.clone();
    let (mut h, from, to) = drag_for("a clip");
    hold_drag(&mut h, from, from.lerp(to, 0.5));
    h.input_mut().focused = false;
    h.input_mut().events.push(egui::Event::WindowFocused(false));
    let beyond = sample_at(h.state().engine.session(), timeline(&h), timeline(&h).max.x + 5.0);
    let transport = &mut h.state_mut().engine.transport;
    (transport.playing, transport.position) = (true, beyond);
    h.run_steps(3);
    h.hover_at(to);
    h.drop_at(to);
    h.step();
    assert_eq!(h.state().engine.session().tracks, expected);
}

/// After Playback scrolls once, after playback stops, which may be in the very frame of a press.
#[test]
fn after_playback_shows_where_it_stopped_once_no_button_is_held_on_the_timeline() {
    let scroll = |h: &Harness<SoundApp>| h.state().engine.session().edit.zoom.scroll;
    let stopped = |pressed: bool, window: MainWindow| {
        let (mut h, from, _) = drag_for("a clip");
        let app = h.state_mut();
        app.engine.session_mut().edit.scrolling = "after_playback".into();
        (app.engine.transport.playing, app.engine.transport.position) = (true, 48_000 * 600);
        h.hover_at(from);
        h.run_steps(2);
        assert_eq!(scroll(&h), 0, "playing");
        if pressed {
            h.drag_at(from);
        }
        h.state_mut().ui.window = window;
        h.state_mut().stop_play();
        if !pressed {
            h.event(wheel(40.0));
        }
        h.step();
        (h, from)
    };
    let shown = |h: &Harness<SoundApp>| scroll(h) > 48_000 * 500;
    assert!(shown(&stopped(false, MainWindow::Edit).0), "no button held, the wheel still turning");
    assert!(shown(&stopped(false, MainWindow::Mix).0), "over the Mix window, before the Edit window is back");
    let shown_after = |meanwhile: &&str| {
        let (mut h, from) = stopped(true, MainWindow::Edit);
        assert_eq!(scroll(&h), 0, "held");
        match *meanwhile {
            "a scroll" => scroll_by(&mut h, 40.0),
            "a scroll there and back" => [40.0, -40.0].into_iter().for_each(|px| scroll_by(&mut h, px)),
            "a scroll of the tracks" => h.state_mut().edit_layout.scroll_y += 24.0,
            "another place for the playhead" => h.state_mut().engine.transport.position = 48_000 * 900,
            "another mode" => h.state_mut().engine.session_mut().edit.scrolling = "none".into(),
            _ => {}
        }
        h.event(release(from));
        if *meanwhile == "the wheel right after" {
            h.event(wheel(40.0));
        }
        h.run_steps(3);
        shown(&h)
    };
    let kept = ["nothing", "a scroll of the tracks"];
    let dropped = ["a scroll", "a scroll there and back", "another place for the playhead", "another mode", "the wheel right after"];
    assert_eq!(kept.into_iter().chain(dropped).filter(shown_after).collect::<Vec<_>>(), kept);
}

/// Playback stops during the click, and the click ends in the very frame of the next press.
#[test]
fn a_ruler_click_counts_in_its_own_view_when_the_next_press_comes_with_its_release() {
    let (mut h, ruler, _) = drag_for("a range on a ruler");
    let app = h.state_mut();
    app.engine.session_mut().edit.scrolling = "after_playback".into();
    (app.engine.transport.playing, app.engine.transport.position) = (true, 48_000 * 600);
    h.hover_at(ruler);
    h.step();
    let under = sample_at(h.state().engine.session(), timeline(&h), ruler.x);
    h.drag_at(ruler);
    h.step();
    h.state_mut().stop_play();
    h.run_steps(2);
    let beside = timeline(&h).min + vec2(-20.0, 10.0);
    h.input_mut().events.extend([release(ruler), button(beside, egui::PointerButton::Primary, true)]);
    h.run_steps(3);
    assert!(h.state().engine.transport.position.abs_diff(under) < 200);
}

/// Where a clip drag or trim gesture would put the edge it moves, and whether that lands on the grid.
fn gesture_edge(h: &Harness<SoundApp>, clip: &Clip) -> (Samples, bool) {
    let s = h.state().engine.session();
    let at = match &h.state().gesture {
        Some(Gesture::MoveClips(drag)) => clip.start + drag.delta,
        Some(Gesture::TrimStart { to, .. } | Gesture::TrimEnd { to, .. }) => *to,
        g => panic!("unexpected gesture {g:?}"),
    };
    (at, s.snap_to_grid_excluding(at, &[clip.id]) == at)
}

/// #2036, #2037: holding Command during a clip move or trim swaps free placement and grid snapping until it is released.
#[test]
fn holding_command_mid_drag_swaps_grid_and_slip_until_released() {
    for (mode, trim) in [("slip", false), ("grid", false), ("slip", true), ("grid", true)] {
        let mut h = smart_demo();
        h.state_mut().engine.execute("edit.mode", &json!({"mode": mode})).unwrap();
        h.state_mut().engine.execute("edit.tool", &json!({"tool": if trim { "trim" } else { "grabber" }})).unwrap();
        h.step();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xe - xs > 160.0 && xs > tl.min.x + 60.0 && xe < tl.max.x - 200.0);
        let s = h.state().engine.session();
        let grab =
            pos2(if trim { x_of(s, tl, clip.end()) - 4.0 } else { (x_of(s, tl, clip.start) + x_of(s, tl, clip.end())) / 2.0 }, lane.center().y);
        let grid = mode == "grid";
        // A trim shortens the clip, so its file never stops the edge.
        let dir = if trim { -1.0 } else { 1.0 };
        start_drag(&mut h, grab);
        // Try a few offsets so a free position that happens to sit on a grid line can't pass for snapping.
        let mut off_grid = false;
        for dx in [37.0, 53.0, 71.0, 89.0] {
            h.hover_at(grab + vec2(dir * dx, 0.0));
            h.step();
            let (_, on) = gesture_edge(&h, &clip);
            assert!(!grid || on, "{mode} trim={trim}: no snap without Command");
            h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
            h.step();
            let (_, held) = gesture_edge(&h, &clip);
            assert!(grid || held, "{mode} trim={trim}: holding Command did not snap to the grid");
            h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
            h.step();
            let (_, released) = gesture_edge(&h, &clip);
            assert_eq!(released, on, "{mode} trim={trim}: releasing Command did not return to the edit mode");
            if grid && !held || !grid && !on {
                off_grid = true;
            }
        }
        assert!(off_grid, "{mode} trim={trim}: free placement never left the grid");
        // The edit lands where the gesture showed it while Command is held at release.
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
        h.step();
        let (want, _) = gesture_edge(&h, &clip);
        h.drop_at(grab + vec2(dir * 89.0, 0.0));
        h.step();
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.step();
        let after = h.state().engine.session().find_clip(clip.id).unwrap().1.clone();
        assert_eq!(if trim { after.end() } else { after.start }, want, "{mode} trim={trim}: the edit did not land where it was shown");
    }
}

fn grouped_grabber() -> (Harness<'static, SoundApp>, [ClipId; 6], u64) {
    use soundcraft_model::ChannelFormat;
    let mut session = Session::default();
    let target = session.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Target"));
    let member = session.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Member"));
    let other = session.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Other"));
    let locked = session.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Locked"));
    let hidden = session.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("Hidden"));
    let mut add_clip = |track, at, len| {
        let id = session.new_clip_id();
        let clip = Clip::midi(id, "Notes", at, len, soundcraft_midi::Sequence::default());
        session.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
        id
    };
    let a = add_clip(target, 40_000, 32_000);
    let b = add_clip(member, 42_000, 28_000);
    let later = add_clip(member, 110_000, 12_000);
    let c = add_clip(other, 40_000, 32_000);
    let d = add_clip(locked, 40_000, 32_000);
    let e = add_clip(hidden, 40_000, 32_000);
    session.find_clip_mut(d).unwrap().edit_locked = true;
    session.track_mut(hidden).unwrap().hidden = true;
    let mut engine = soundcraft_engine::Engine::new(session);
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    engine.execute("view.zoom_set", &json!({"samples_per_px": 200})).unwrap();
    let group = engine
        .execute("track.group", &json!({"tracks": [target.0, member.0, locked.0, hidden.0], "name": "Pair", "edit": true, "mix": false}))
        .unwrap()["group"]
        .as_u64()
        .unwrap();
    (harness_with(engine), [a, b, later, c, d, e], group)
}

fn clip_starts<const N: usize>(h: &Harness<SoundApp>, clips: [ClipId; N]) -> [Samples; N] {
    clips.map(|id| h.state().engine.session().find_clip(id).unwrap().1.start)
}

fn grouped_grab_point(h: &Harness<SoundApp>) -> Pos2 {
    pos2(x_of(h.state().engine.session(), timeline(h), 56_000), row(h, 0).center().y)
}

fn group_is_active(h: &Harness<SoundApp>, group: u64) -> bool {
    h.state().engine.session().groups.iter().find(|g| g.id.0 == group).unwrap().active
}

#[test]
fn grabber_moves_the_in_range_edit_group_companion_and_undoes_the_pair() {
    let (mut h, clips, group) = grouped_grabber();
    let [a, _, _, c, _, _] = clips;
    let target = row_ids(&h)[0];
    let baseline = clip_starts(&h, clips);
    for (active, selection, moves) in [
        (true, vec![], [true, true, false, false, false, false]),
        (false, vec![], [true, false, false, false, false, false]),
        (true, vec![a.0], [true, true, false, false, false, false]),
        (true, vec![a.0, c.0], [true, false, false, true, false, false]),
    ] {
        if group_is_active(&h, group) != active {
            h.state_mut().run("track.group_toggle", json!({"group": group})).unwrap();
        }
        h.state_mut().run("edit.select", json!({"tracks": [target.0], "clips": selection, "exact": true})).unwrap();
        assert_eq!(h.state().engine.session().edit.selected_clips.iter().map(|c| c.0).collect::<Vec<_>>(), selection);
        h.run_steps(2);
        let tl = timeline(&h);
        let s = h.state().engine.session();
        let grab = grouped_grab_point(&h);
        let by = sample_at(s, tl, grab.x + 60.0) - sample_at(s, tl, grab.x);
        quick_drag(&mut h, grab, grab + vec2(60.0, 0.0));
        assert_eq!(clip_starts(&h, clips), std::array::from_fn(|i| baseline[i] + if moves[i] { by } else { 0 }));
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(clip_starts(&h, clips), baseline);
    }
}

/// Four MIDI tracks A–D, each with one clip at 40_000..72_000, in Edit groups A–B and B–C, with
/// the Grabber. Returns the harness, the tracks and their clips.
fn overlapping_grabber() -> (Harness<'static, SoundApp>, [TrackId; 4], [ClipId; 4]) {
    use soundcraft_model::ChannelFormat;
    let mut session = Session::default();
    let tracks = ["A", "B", "C", "D"].map(|name| session.add_track(TrackKind::Midi, ChannelFormat::Mono, Some(name)));
    let clips = tracks.map(|t| {
        let id = session.new_clip_id();
        session.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(Clip::midi(
            id,
            "Notes",
            40_000,
            32_000,
            soundcraft_midi::Sequence::default(),
        ));
        id
    });
    let mut engine = soundcraft_engine::Engine::new(session);
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
    engine.execute("view.zoom_set", &json!({"samples_per_px": 200})).unwrap();
    for pair in [[tracks[0], tracks[1]], [tracks[1], tracks[2]]] {
        engine.execute("track.group", &json!({"tracks": pair.map(|t| t.0), "edit": true, "mix": false})).unwrap();
    }
    (harness_with(engine), tracks, clips)
}

/// Groups A–B and B–C: a click on A's clip selects A and B; a Shift-click on D's clip keeps that
/// selection as it is and adds D, without B's other group bringing in C, so a Cut leaves C alone.
/// A Shift-click on C's clip is a click on C: it adds C and its partner B.
#[test]
fn shift_click_with_overlapping_edit_groups_adds_only_the_clicked_clips_group() {
    let at = |h: &Harness<SoundApp>, i: usize| pos2(x_of(h.state().engine.session(), timeline(h), 56_000), row(h, i).center().y);
    let picked = |h: &Harness<SoundApp>| {
        let ed = &h.state().engine.session().edit;
        let mut clips = ed.selected_clips.clone();
        clips.sort();
        (clips, ed.selected_tracks.clone())
    };
    let (mut h, t, c) = overlapping_grabber();
    let p = at(&h, 0);
    click(&mut h, p);
    assert_eq!(picked(&h), (vec![c[0], c[1]], vec![t[0], t[1]]), "a click on A");
    let p = at(&h, 3);
    click_with(&mut h, p, egui::Modifiers::SHIFT);
    assert_eq!(picked(&h), (vec![c[0], c[1], c[3]], vec![t[0], t[1], t[3]]), "B, added by A's group, does not bring in C");
    h.state_mut().run("edit.cut", json!({})).unwrap();
    let s = h.state().engine.session();
    assert_eq!(c.map(|id| s.find_clip(id).is_some()), [false, false, true, false], "the Cut leaves C alone");
    h.state_mut().run("edit.undo", json!({})).unwrap();

    let (mut h, t, c) = overlapping_grabber();
    let p = at(&h, 0);
    click(&mut h, p);
    let p = at(&h, 2);
    click_with(&mut h, p, egui::Modifiers::SHIFT);
    assert_eq!(picked(&h), (vec![c[0], c[1], c[2]], vec![t[0], t[1], t[2]]), "a Shift-click on C adds C and B");
}

/// #1989: a drag after a click left the group behind. The click selects the clip under it, and with
/// the group active the members' clips in its span too; the drag then moves them together.
#[test]
fn a_grabber_drag_after_a_click_moves_the_edit_group_companion_too() {
    for active in [true, false] {
        let (mut h, clips, group) = grouped_grabber();
        if !active {
            h.state_mut().run("track.group_toggle", json!({"group": group})).unwrap();
            h.run_steps(2);
        }
        let baseline = clip_starts(&h, clips);
        let grab = grouped_grab_point(&h);
        h.hover_at(grab);
        h.drag_at(grab);
        h.drop_at(grab);
        h.run_steps(30);
        let picked = if active { vec![clips[0], clips[1], clips[4]] } else { vec![clips[0]] };
        assert_eq!(h.state().engine.session().edit.selected_clips, picked, "the click selects what is under it, and the group's clips in its span");
        quick_drag(&mut h, grab, grab + vec2(60.0, 0.0));
        let after = clip_starts(&h, clips);
        let by = after[0] - baseline[0];
        assert!(by > 0, "the clip moved");
        assert_eq!(after, std::array::from_fn(|i| baseline[i] + if i == 0 || i == 1 && active { by } else { 0 }));
    }
}

fn held_grouped_drag(h: &mut Harness<SoundApp>) -> (Pos2, Samples) {
    let grab = grouped_grab_point(h);
    let to = grab + vec2(60.0, 0.0);
    h.hover_at(grab);
    h.drag_at(grab);
    h.hover_at(grab + vec2(25.0, 0.0));
    h.hover_at(to);
    h.step();
    let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("expected a held clip drag") };
    assert!(drag.delta > 0, "the preview must show a move");
    (to, drag.delta)
}

fn has_move_ghost(h: &Harness<SoundApp>, clip: ClipId, delta: Samples) -> bool {
    let s = h.state().engine.session();
    let (track, clip) = s.find_clip(clip).unwrap();
    let row = rect(h.state().edit_layout.rows.iter().find(|(id, _)| *id == track.0).unwrap().1);
    let tl = timeline(h);
    let expected = Rect::from_min_max(pos2(x_of(s, tl, clip.start + delta), row.min.y + 1.0), pos2(x_of(s, tl, clip.end() + delta), row.max.y - 1.0));
    h.output().shapes.iter().any(|shape| matches!(&shape.shape, Shape::Rect(r) if r.stroke == Stroke::new(2.0, Color32::WHITE) && r.rect == expected))
}

#[test]
fn grouped_grabber_commits_the_painted_preview_when_the_group_toggles_before_release() {
    for (mode, active) in [("slip", true), ("slip", false), ("grid", true)] {
        let (mut h, clips, group) = grouped_grabber();
        h.state_mut().run("edit.mode", json!({"mode": mode})).unwrap();
        h.run_steps(2);
        let [a, b, ..] = clips;
        let baseline = clip_starts(&h, clips);
        if !active {
            h.state_mut().run("track.group_toggle", json!({"group": group})).unwrap();
        }
        let (to, delta) = held_grouped_drag(&mut h);
        assert!(has_move_ghost(&h, a, delta));
        assert_eq!(has_move_ghost(&h, b, delta), active);
        h.state_mut().run("track.group_toggle", json!({"group": group})).unwrap();
        let history = h.state().engine.undo_history().len();
        // No held frame lands between the group command and this release.
        h.drop_at(to);
        h.step();
        assert_eq!(clip_starts(&h, clips), std::array::from_fn(|i| baseline[i] + if i == 0 || i == 1 && active { delta } else { 0 }));
        assert_eq!(h.state().engine.undo_history().len(), history + 1, "one Move Clips step");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(clip_starts(&h, clips), baseline);
        assert_eq!(group_is_active(&h, group), !active, "Undo only reverses the move");
    }
}

#[test]
fn grouped_grabber_cancels_the_whole_preview_if_a_companion_locks_before_release() {
    let (mut h, clips, _) = grouped_grabber();
    let [a, b, ..] = clips;
    let baseline = clip_starts(&h, clips);
    let (to, delta) = held_grouped_drag(&mut h);
    assert!(has_move_ghost(&h, a, delta));
    assert!(has_move_ghost(&h, b, delta));
    h.state_mut().run("clip.edit_lock", json!({"clips": [b.0]})).unwrap();
    assert!(h.state().engine.session().find_clip(b).unwrap().1.edit_locked);
    let history = h.state().engine.undo_history().len();
    h.drop_at(to);
    h.step();
    assert!(h.state().gesture.is_none());
    assert_eq!(clip_starts(&h, clips), baseline);
    assert_eq!(h.state().engine.undo_history().len(), history, "no partial Move Clips step");
    let status = h.state().ui.status.clone();
    assert!(status.contains("cancelled"), "the status says the drop was cancelled ({status})");
    assert!(announced(&h, &status), "and the live region speaks it");
}

/// Record a take of `frames` at `start` on `track` into the Media Folder `media`, and Stop.
fn stop_a_take(app: &mut SoundApp, media: &std::path::Path, track: TrackId, name: &str, start: Samples, frames: u64) {
    use soundcraft_engine::io::{Recording, Take};
    let path = soundcraft_engine::io::take_into(media, std::path::Path::new(name));
    let header = soundcraft_engine::io::take_header(&path, 48_000, 1, frames).unwrap();
    let len = header.len() as u64 + frames * 4;
    std::fs::write(&path, header).unwrap();
    std::fs::OpenOptions::new().write(true).open(&path).unwrap().set_len(len).unwrap();
    app.take_plan = Some(Recording {
        start,
        pass: None,
        punch: None,
        placement_offset: 0,
        record_offset: 0,
        rate: 48_000,
        takes: vec![Take { track, path, channels: 1, bus: false, input_offset: 0 }],
        new_playlists: false,
        placed: Vec::new(),
    });
    app.engine.transport.recording = true;
    app.stop_play();
}

/// A saved Slip-mode session in `media`, its Media Folder, with one mono track holding a clip of
/// 32,000 samples at 40,000, zoomed to show what lies after it.
fn take_harness(media: &std::path::Path) -> (Harness<'static, SoundApp>, TrackId) {
    std::fs::create_dir_all(media).unwrap();
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 1, "format": "mono"})).unwrap();
    let mut h = harness_with(engine);
    let track = row_ids(&h)[0];
    let app = h.state_mut();
    app.autosave_dir = Some(media.join("Autosave"));
    app.run("session.save_as", json!({"path": media.join("Song.scraft")})).unwrap();
    app.run("edit.mode", json!({"mode": "slip"})).unwrap();
    app.run("view.zoom_set", json!({"samples_per_px": 200})).unwrap();
    app.run("media.configure", json!({"enabled": true, "folders": [media], "record_to": media})).unwrap();
    stop_a_take(app, media, track, "Vox_01.wav", 40_000, 32_000);
    h.run_steps(3);
    assert_eq!(clips_of(&h, track), [(40_000, 32_000)]);
    (h, track)
}

fn clips_of(h: &Harness<SoundApp>, track: TrackId) -> Vec<(Samples, Samples)> {
    h.state().engine.session().track(track).unwrap().clips().iter().map(|c| (c.start, c.length)).collect()
}

/// A long take that is still being finished isn't drawn yet, so a clip dropped where it goes would
/// cover it unseen: that drop is cancelled, also when Save placed the take in the input the clip is
/// let go in, and so is a file dragged there from the Clip List, before Spot mode asks where. A drop beside it goes ahead;
/// in Spot mode the take is there by the time the dialog asks.
#[test]
fn a_clip_drop_never_covers_a_take_that_is_still_being_finished() {
    #[derive(Debug, PartialEq)]
    enum Case {
        On,
        Beside,
        SavedAtRelease,
        FromClipList,
        SpotFromClipList,
        SpotBeside,
    }
    let dir = std::env::temp_dir().join(format!("soundcraft-drop-on-finishing-take-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for case in [Case::On, Case::Beside, Case::SavedAtRelease, Case::FromClipList, Case::SpotFromClipList, Case::SpotBeside] {
        let media = dir.join(format!("Stage {case:?}"));
        let (mut h, track) = take_harness(&media);
        h.state_mut().run("edit.tool", json!({"tool": "grabber"})).unwrap();
        let spot = matches!(case, Case::SpotFromClipList | Case::SpotBeside);
        let listed = spot || case == Case::FromClipList;
        if spot {
            h.state_mut().run("edit.mode", json!({"mode": "spot"})).unwrap();
        }
        h.step();
        let lane = row(&h, 0);
        let at = |h: &Harness<SoundApp>, sample| pos2(x_of(h.state().engine.session(), timeline(h), sample), lane.min.y + lane.height() * 0.75);
        // A press on a clip drags it; the Clip List's file is dragged in from outside the lane.
        let grab = at(
            &h,
            match case {
                Case::SpotBeside => 5_000,
                _ if listed => 90_000,
                _ => 56_000,
            },
        );
        let to = match case {
            Case::Beside => grab + vec2(30.0, 0.0),
            Case::FromClipList | Case::SpotFromClipList | Case::SpotBeside => grab,
            Case::On | Case::SavedAtRelease => grab + vec2(160.0, 0.0),
        };
        let press = if listed { pos2(grab.x, lane.max.y + 40.0) } else { grab };
        h.hover_at(press);
        h.drag_at(press);
        h.step();
        let mut delta = 0;
        if listed {
            let source = h.state().engine.session().sources[0].id;
            egui::DragAndDrop::set_payload(&h.ctx, crate::DragSource(source.0));
            h.hover_at(grab);
            h.step();
        } else {
            h.hover_at(grab + vec2(25.0, 0.0));
            h.hover_at(to);
            h.step();
            let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("expected a held clip drag") };
            delta = drag.delta;
        }
        let frames = crate::app::playback::FINISH_IN_BACKGROUND / 4;
        stop_a_take(h.state_mut(), &media, track, "Vox_02.wav", 80_000, frames);
        assert!(h.state().finishing.is_some(), "the take is still being finished as the clip drops");
        if case == Case::SavedAtRelease {
            // One frame with both: Save runs before the Edit window sees the release.
            let save = egui::Event::Key { key: egui::Key::S, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND };
            let release =
                egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE };
            h.input_mut().events.extend([save, release]);
        } else {
            h.drop_at(to);
        }
        h.step();
        let moves = case == Case::Beside;
        let clip = 40_000 + if moves { delta } else { 0 };
        assert_eq!(clips_of(&h, track), [(clip, 32_000), (80_000, frames as i64)], "{case:?}: the take is whole");
        let goes_ahead = moves || case == Case::SpotBeside;
        assert_eq!(h.state().ui.status.contains("cancelled"), !goes_ahead, "{case:?}: {}", h.state().ui.status);
        assert_eq!(matches!(h.state().dialogs.open, Some(Dialog::Spot(_))), case == Case::SpotBeside, "{case:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Edit window isn't drawn while the Mix window is shown, so a drag let go there is over: it
/// doesn't hold back the take.
#[test]
fn a_drag_released_in_the_mix_window_does_not_hold_back_a_take() {
    let dir = std::env::temp_dir().join(format!("soundcraft-mix-release-finishing-take-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (mut h, track) = take_harness(&dir);
    h.state_mut().run("edit.tool", json!({"tool": "selector"})).unwrap();
    h.step();
    let a = lane_point(&h, 0);
    let frames = crate::app::playback::FINISH_IN_BACKGROUND / 4;
    stop_a_take(h.state_mut(), &dir, track, "Vox_02.wav", 80_000, frames);
    start_drag(&mut h, a);
    assert!(h.state().gesture.is_some(), "a selection drag");
    h.state_mut().run("window.mix", json!({})).unwrap();
    h.step();
    h.drop_at(a);
    for _ in 0..6_000 {
        h.step();
        if h.state().finishing.is_none() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(h.state().ui.window, crate::MainWindow::Mix);
    assert_eq!(clips_of(&h, track), [(40_000, 32_000), (80_000, frames as i64)]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn grouped_grabber_cross_track_move_still_leaves_the_companion() {
    let (mut h, clips, _) = grouped_grabber();
    let [a, _, ..] = clips;
    let baseline = clip_starts(&h, clips);
    let target = row_ids(&h)[2];
    let grab = grouped_grab_point(&h);
    let to = pos2(grab.x + 200.0, row(&h, 2).center().y);
    let history = h.state().engine.undo_history().len();
    quick_drag(&mut h, grab, to);
    assert_eq!(h.state().engine.undo_history().len(), history + 1);
    let (landed_track, clip) = h.state().engine.session().find_clip(a).unwrap();
    assert_eq!(landed_track, target);
    assert!(clip.start > baseline[0]);
    assert_eq!(clip_starts(&h, clips)[1..], baseline[1..]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(clip_starts(&h, clips), baseline);
}

#[test]
fn grabber_reports_an_incompatible_or_out_of_range_drop_without_editing() {
    use crate::localization::Language;
    use soundcraft_model::{ChannelFormat, FileFormat, Source, SourceId};

    for (selected_pair, language, expected) in [
        (false, Language::English, "the clips can't land there: past the last track, or on a track that can't hold them"),
        (true, Language::Spanish, concat!("los clips no pueden ir ahí: ", "más allá de la última pista o en una pista que no puede contenerlos",)),
    ] {
        let mut s = Session::default();
        let first = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("First"));
        let midi = s.add_track(TrackKind::Midi, ChannelFormat::Mono, Some("MIDI"));
        let second = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Second"));
        let last = s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Last"));
        let source = SourceId(s.alloc());
        s.sources.push(Source {
            id: source,
            name: "Synthetic".into(),
            path: "synthetic.wav".into(),
            channels: 1,
            frames: 144_000,
            sample_rate: 48_000,
            format: FileFormat::Wav,
            media_identity: None,
            original_media_identity: None,
            reference: Default::default(),
            time_reference: 0,
            unsaved: false,
        });
        let clips = [first, second].map(|track| {
            let id = s.new_clip_id();
            s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(Clip::audio(id, "Clip", source, 0, 40_000, 32_000));
            id
        });
        let mut engine = soundcraft_engine::Engine::new(s);
        engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
        engine.execute("edit.mode", &json!({"mode": "slip"})).unwrap();
        engine.execute("view.zoom_set", &json!({"samples_per_px": 200})).unwrap();
        if selected_pair {
            engine.execute("edit.select", &json!({"clips": [clips[0].0, clips[1].0]})).unwrap();
        }
        let mut h = harness_with(engine);
        h.state_mut().ui.language = language;

        // Moving First to Last with both clips selected would put Second past the end.
        let target = if selected_pair { last } else { midi };
        let row_for = |id| row(&h, row_ids(&h).iter().position(|track| *track == id).unwrap());
        let from = pos2(clip_x(&h, 56_000), row_for(first).center().y);
        let to = pos2(from.x + 80.0, row_for(target).center().y);
        hold_drag(&mut h, from, to);
        assert!(matches!(&h.state().gesture, Some(Gesture::MoveClips(drag)) if drag.plan.dest.is_none()));
        assert!(h.state().ui.status.is_empty(), "hover alone does not report an error");
        let before = h.state().engine.session_arc();
        let history = h.state().engine.undo_history().len();
        h.drop_at(to);
        h.step();
        assert!(h.state().gesture.is_none());
        assert_eq!(h.state().ui.status, expected);
        assert!(Arc::ptr_eq(&before, &h.state().engine.session_arc()), "an invalid release makes no document edit");
        assert_eq!(h.state().engine.undo_history().len(), history);
    }
}

#[test]
fn grabber_returned_to_its_start_releases_without_status_or_undo() {
    let (mut h, clips, _) = grouped_grabber();
    let start = grouped_grab_point(&h);
    let baseline = clip_starts(&h, clips);
    let history = h.state().engine.undo_history().len();
    hold_drag(&mut h, start, start + vec2(80.0, 0.0));
    h.hover_at(start);
    h.step();
    assert!(matches!(&h.state().gesture, Some(Gesture::MoveClips(drag)) if drag.delta == 0 && drag.plan.dest.is_some()));
    h.drop_at(start);
    h.step();
    assert!(h.state().gesture.is_none());
    assert!(h.state().ui.status.is_empty());
    assert_eq!(clip_starts(&h, clips), baseline);
    assert_eq!(h.state().engine.undo_history().len(), history);
}

#[test]
fn fade_drag_ranges_handle_empty_short_and_saturated_clips() {
    let mut c = Clip::audio(ClipId(1), "test", soundcraft_model::SourceId(1), 0, 100, 1);
    for side in [true, false] {
        for to in [i64::MIN, 100, 101, i64::MAX] {
            assert_eq!(fade_drag_range(&c, side, to), Some(Range::new(100, 101)));
        }
        c.length = 0;
        assert_eq!(fade_drag_range(&c, side, 100), None);
        c.length = -1;
        assert_eq!(fade_drag_range(&c, side, 100), None);
        c.length = 1;
    }
    c.start = i64::MAX - 1;
    c.length = 10;
    for side in [true, false] {
        assert_eq!(fade_drag_range(&c, side, i64::MAX), Some(Range::new(i64::MAX - 1, i64::MAX)));
        c.start = i64::MAX;
        assert_eq!(fade_drag_range(&c, side, i64::MAX), None);
        c.start = i64::MAX - 1;
    }
}

fn fade_shot(h: &mut Harness<SoundApp>, name: &str) {
    if let Some(dir) = std::env::var_os("SOUNDCRAFT_FADE_SHOTS") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        h.render().unwrap().save(dir.join(format!("{name}.png"))).unwrap();
    }
}

fn fade_curves(h: &Harness<SoundApp>, clip_rect: Rect) -> Vec<(egui::epaint::PathShape, Rect)> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Path(path)
                if path.stroke == egui::epaint::PathStroke::new(1.2, Color32::from_rgba_unmultiplied(255, 255, 255, 90))
                    && path.points.iter().all(|point| clip_rect.contains(*point)) =>
            {
                Some((path.clone(), shape.clip_rect))
            }
            _ => None,
        })
        .collect()
}

fn waveform_geometry(h: &Harness<SoundApp>, clip_rect: Rect) -> Vec<Vec<Pos2>> {
    h.output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            // The waveform's columns snap to physical pixels and fade out over half of one.
            Shape::Mesh(mesh) if !mesh.vertices.is_empty() && mesh.vertices.iter().all(|vertex| clip_rect.expand(1.0).contains(vertex.pos)) => {
                Some(mesh.vertices.iter().map(|vertex| vertex.pos).collect())
            }
            _ => None,
        })
        .collect()
}

/// Replace the clip's mono source with a stereo one whose right channel is half the left, and make the track stereo.
fn make_stereo(h: &mut Harness<'static, SoundApp>, tid: soundcraft_model::TrackId, source: soundcraft_model::SourceId) {
    let audio = h.state().engine.session().pool.get(source).unwrap().clone();
    let left = audio.buffer.channels[0].clone();
    let right = left.iter().map(|sample| sample * 0.5).collect();
    let audio = soundcraft_model::SourceAudio::new(craft_audio::AudioBuffer { sample_rate: audio.buffer.sample_rate, channels: vec![left, right] });
    let s = h.state_mut().engine.session_mut();
    s.pool.insert(source, std::sync::Arc::new(audio));
    s.track_mut(tid).unwrap().format = soundcraft_model::ChannelFormat::Stereo;
}

/// Where a fade drag presses and where it releases: the curve midpoint (bend) or the fade's end (length).
fn fade_drag_points(
    session: &soundcraft_model::Session,
    tl: Rect,
    lane: Rect,
    clip: soundcraft_model::ClipId,
    fade_in: bool,
    bend: bool,
) -> (Pos2, Pos2) {
    let c = session.find_clip(clip).unwrap().1;
    let (xs, xe) = (x_of(session, tl, c.start), x_of(session, tl, c.end()));
    if bend {
        let midpoint = fade_midpoint(session, tl, lane, c, fade_in).unwrap();
        (midpoint, midpoint - vec2(0.0, 16.0))
    } else {
        (pos2(if fade_in { xs + 6.0 } else { xe - 6.0 }, lane.min.y + 4.0), pos2(xs + (xe - xs) * if fade_in { 0.7 } else { 0.3 }, lane.min.y + 4.0))
    }
}

fn fade_waveform_case(channels: usize, fade_in: bool, bend: bool, mode: &str) {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
    let (tid, _) = h.state().engine.session().find_clip(clip.id).unwrap();
    let neighbour = h.state().engine.session().track(tid).unwrap().clips().iter().find(|c| c.id != clip.id && c.start >= clip.end()).unwrap().clone();
    let source = clip.source().unwrap();
    if channels == 2 {
        make_stereo(&mut h, tid, source);
    }
    if mode == "power" {
        h.state_mut().engine.execute("view.waveform_power", &json!({})).unwrap();
    }
    h.state_mut().engine.execute("view.waveform_rectified", &json!({"value": mode == "rectified"})).unwrap();
    h.state_mut().engine.execute("view.waveform_outlines", &json!({"value": mode == "outlines"})).unwrap();
    h.state_mut().engine.execute("view.waveform_zoom", &json!({"value": 1.4})).unwrap();
    let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
    c.gain_db = -3.0;
    c.gain_env = vec![(0, -3.0), (c.length, 3.0)];
    let target = soundcraft_model::Fade {
        len: if bend { c.length * 2 / 3 } else { c.length / 4 },
        shape: soundcraft_model::FadeShape::SCurve,
        curvature: 0.0,
    };
    let other = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::Linear, curvature: 0.2 };
    (c.fade_in, c.fade_out) = if fade_in { (target, other) } else { (other, target) };
    h.step();
    let before = h.state().engine.session().clone();
    let undo_len = h.state().engine.undo_history().len();
    let audio = before.pool.get(source).unwrap().clone();
    let (xs, xe) = (x_of(&before, tl, clip.start), x_of(&before, tl, clip.end()));
    let clip_rect = Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y)).intersect(tl);
    let neighbour_rect =
        Rect::from_min_max(pos2(x_of(&before, tl, neighbour.start), lane.min.y), pos2(x_of(&before, tl, neighbour.end()), lane.max.y)).intersect(tl);
    let original = waveform_geometry(&h, clip_rect);
    let neighbour_wave = waveform_geometry(&h, neighbour_rect);
    assert_eq!(original.len(), channels);
    let side = if fade_in { "in" } else { "out" };
    let operation = if bend { "bend" } else { "length" };
    let screenshot = channels == 1 && mode == "peak";
    if screenshot {
        fade_shot(&mut h, &format!("waveform-{side}-{operation}-before"));
    }
    let (press, to) = fade_drag_points(&before, tl, lane, clip.id, fade_in, bend);
    h.hover_at(press);
    h.drag_at(press);
    h.hover_at(to);
    h.step();
    h.step();
    assert!(if bend {
        matches!(h.state().gesture, Some(Gesture::FadeCurve { .. }))
    } else {
        matches!(h.state().gesture, Some(Gesture::Fade { .. }))
    });
    let preview = waveform_geometry(&h, clip_rect);
    assert_eq!(preview.len(), channels);
    for channel in 0..channels {
        assert_ne!(
            preview[channel], original[channel],
            "the waveform must respond while the button is held: {side}, {operation}, {mode}, channel={channel}"
        );
    }
    assert_eq!(waveform_geometry(&h, neighbour_rect), neighbour_wave);
    assert_eq!(h.state().engine.session(), &before);
    assert_eq!(h.state().engine.undo_history().len(), undo_len);
    assert!(std::sync::Arc::ptr_eq(h.state().engine.session().pool.get(source).unwrap(), &audio), "preview must retain cached media and peaks");
    if screenshot {
        fade_shot(&mut h, &format!("waveform-{side}-{operation}-preview"));
    }
    h.drop_at(to);
    h.step();
    assert!(h.state().gesture.is_none());
    assert_eq!(waveform_geometry(&h, clip_rect), preview, "release must not cause a waveform jump");
    assert_eq!(waveform_geometry(&h, neighbour_rect), neighbour_wave);
    assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
    assert!(std::sync::Arc::ptr_eq(h.state().engine.session().pool.get(source).unwrap(), &audio));
    if screenshot {
        fade_shot(&mut h, &format!("waveform-{side}-{operation}-released"));
    }
    assert!(h.state_mut().engine.undo());
    assert_eq!(h.state().engine.session(), &before);
    h.step();
    assert_eq!(waveform_geometry(&h, clip_rect), original);
}

#[test]
fn waveforms_follow_fade_drags_before_release_and_match_the_committed_waveform() {
    for channels in [1, 2] {
        for fade_in in [true, false] {
            for bend in [false, true] {
                for mode in ["peak", "power", "rectified", "outlines"] {
                    fade_waveform_case(channels, fade_in, bend, mode);
                }
            }
        }
    }
}

#[test]
fn resetting_a_fade_to_the_edge_hides_only_the_collapsed_minimum_curve() {
    for fade_in in [true, false] {
        let (mut h, id, _) = trim_harness("slip", 64_000);
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
        h.step();
        let s = h.state().engine.session();
        let tl = timeline(&h);
        let (track, clip) = s.find_clip(id).unwrap();
        let lane = lane_rect(s, track, row(&h, 0), tl);
        let rect = super::clips::clip_rect(s, tl, lane, clip);
        let edge = if fade_in { rect.min.x } else { rect.max.x };
        let corner = pos2(edge + if fade_in { 6.0 } else { -6.0 }, rect.min.y + 3.0);
        assert!(fade_curves(&h, rect).is_empty());

        drag(&mut h, corner, pos2(rect.center().x, corner.y));
        let curves = fade_curves(&h, rect);
        let (curve, _) = curves.first().expect("the pulled fade is drawn");
        let head = *if fade_in { curve.points.last() } else { curve.points.first() }.unwrap();
        let beyond = edge + if fade_in { -2.0 } else { 2.0 };
        drag(&mut h, head + vec2(0.0, 2.0), pos2(beyond, head.y + 2.0));
        h.hover_at(pos2(rect.center().x, rect.max.y + 12.0));
        h.step();
        let clip = h.state().engine.session().find_clip(id).unwrap().1;
        assert_eq!(if fade_in { clip.fade_in.len } else { clip.fade_out.len }, 1);
        assert!(fade_curves(&h, rect).is_empty(), "the committed minimum fade does not mask the outline");

        h.state_mut().engine.execute("edit.fades_create", &json!({"clip": id.0, "side": if fade_in { "in" } else { "out" }, "length": 2})).unwrap();
        h.step();
        assert_eq!(fade_curves(&h, rect).len(), 1, "other short fades remain visible");
    }
}

#[test]
fn fade_drag_previews_and_commits_stay_inside_the_clip() {
    for fade_in in [true, false] {
        for release_outside in [false, true] {
            let mut h = smart_demo();
            let tl = timeline(&h);
            let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
            let s = h.state().engine.session();
            let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
            let corner = pos2(if fade_in { xs + 6.0 } else { xe - 6.0 }, lane.min.y + 4.0);
            let before = s.clone();
            let undo_len = h.state().engine.undo_history().len();
            start_drag(&mut h, corner);
            assert!(matches!(h.state().gesture, Some(Gesture::Fade { fade_in: side, .. }) if side == fade_in));
            let name = if fade_in { "fade-in" } else { "fade-out" };
            for (label, x) in [("left", xs - 60.0), ("right", xe + 60.0), ("inside", (xs + xe) / 2.0)] {
                h.hover_at(pos2(x, corner.y));
                h.step();
                let s = h.state().engine.session();
                let range = fade_drag_range(&clip, fade_in, sample_at(s, tl, x)).unwrap();
                let curves = fade_curves(&h, Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y)));
                assert_eq!(curves.len(), 1, "only one fade curve should be painted");
                let (curve, clip_rect) = &curves[0];
                let points = &curve.points;
                assert_eq!(points.first().unwrap().x, x_of(s, tl, range.start));
                assert_eq!(points.last().unwrap().x, x_of(s, tl, range.end));
                assert!(points.iter().all(|p| p.x >= xs && p.x <= xe && lane.contains(*p)));
                assert!(clip_rect.min.x >= xs && clip_rect.max.x <= xe);
                assert_eq!(h.state().engine.session(), &before, "drag must only preview");
                if !release_outside {
                    fade_shot(&mut h, &format!("{name}-{label}"));
                }
            }
            // Releasing at a new point without an intervening move must use that point.
            let release = pos2(if release_outside { if fade_in { xe + 60.0 } else { xs - 60.0 } } else { xs + (xe - xs) * 0.3 }, corner.y);
            h.drop_at(release);
            h.step();
            assert!(h.state().gesture.is_none());
            let range = fade_drag_range(&clip, fade_in, sample_at(&before, tl, release.x)).unwrap();
            let mut expected = before.clone();
            let c = expected.find_clip_mut(clip.id).unwrap();
            let fade = soundcraft_model::Fade { len: range.end - range.start, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.0 };
            if fade_in {
                c.fade_in = fade;
            } else {
                c.fade_out = fade;
            }
            assert_eq!(h.state().engine.session(), &expected);
            assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
            if release_outside {
                assert_eq!(fade.len, clip.length);
                fade_shot(&mut h, &format!("{name}-committed"));
            }
            assert!(h.state_mut().engine.undo());
            assert_eq!(h.state().engine.session(), &before);
            assert!(h.state_mut().engine.redo());
            assert_eq!(h.state().engine.session(), &expected);
        }
    }
}

#[test]
fn a_fade_drag_replaces_the_old_curve_and_matches_the_released_curve() {
    for fade_in in [true, false] {
        for show_name in [true, false] {
            let mut h = smart_demo();
            h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
            h.step();
            let tl = timeline(&h);
            let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
            let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
            c.fade_in = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
            c.fade_out = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::EqualPower, curvature: 0.0 };
            h.step();
            let s = h.state().engine.session();
            let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
            let clip_rect = Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y));
            let original = fade_curves(&h, clip_rect);
            assert_eq!(original.len(), 2);
            let (edited, opposite) = if fade_in { (0, 1) } else { (1, 0) };
            let before = s.clone();
            let corner = pos2(if fade_in { xs + 6.0 } else { xe - 6.0 }, lane.min.y + 4.0);
            start_drag(&mut h, corner);
            let to = pos2(if fade_in { xs + (xe - xs) * 0.65 } else { xs + (xe - xs) * 0.35 }, corner.y);
            h.hover_at(to);
            h.step();
            let preview = fade_curves(&h, clip_rect);
            assert_eq!(preview.len(), 2, "one curve per side, without the old curve underneath");
            assert_ne!(preview[edited], original[edited]);
            assert_eq!(preview[opposite], original[opposite]);
            assert_eq!(h.state().engine.session(), &before);
            assert!(!h.output().shapes.iter().any(|shape| {
                matches!(&shape.shape, Shape::LineSegment { points, stroke } if stroke.width == 2.0 && stroke.color == Color32::WHITE && points.iter().all(|p| clip_rect.contains(*p)))
            }), "the straight preview must be gone");
            let side = if fade_in { "in" } else { "out" };
            if show_name {
                fade_shot(&mut h, &format!("fade-{side}-curve-dragging"));
            }
            h.drop_at(to);
            h.step();
            assert_eq!(fade_curves(&h, clip_rect), preview, "curve geometry, thickness and colour must be identical after release");
            if show_name {
                fade_shot(&mut h, &format!("fade-{side}-curve-released"));
            }
        }
    }
}

#[test]
fn fade_curve_sampling_keeps_steep_bends_below_a_quarter_pixel_error() {
    for (width, height) in [(420.0, 180.0), (75.0, 320.0), (10_000.0, 80.0)] {
        let body = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
        for scale in [1.0, 2.0, 4.0] {
            for shape in soundcraft_model::FadeShape::ALL {
                for curvature in [-1.0, 1.0] {
                    for fade_in in [true, false] {
                        let fade = soundcraft_model::Fade { len: 1000, shape, curvature };
                        let points = fade_curve_points(fade, fade_in, 0.0, width, body, scale);
                        assert!(points.len() > 17 && points.len() <= 4097);
                        assert_eq!((points.len() - 1) % 2, 0);
                        let segments = (points.len() - 1) as f32;
                        for (i, pair) in points.windows(2).enumerate() {
                            let line = pair[1] - pair[0];
                            for fraction in [0.25, 0.5, 0.75] {
                                let t = (i as f32 + fraction) / segments;
                                let actual = pos2(width * t, height - height * fade.gain(if fade_in { t } else { 1.0 - t }));
                                let along = ((actual - pair[0]).dot(line) / line.length_sq()).clamp(0.0, 1.0);
                                let distance = actual.distance(pair[0] + line * along) * scale;
                                assert!(
                                    distance < 0.25,
                                    "{width}x{height}, scale={scale}, {shape:?}, curve={curvature}, side={fade_in}, error={distance}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    let body = Rect::from_min_size(Pos2::ZERO, vec2(1e20, 1e20));
    for scale in [f32::NAN, f32::INFINITY, 1.0] {
        let points = fade_curve_points(soundcraft_model::Fade::default(), true, 0.0, 1e20, body, scale);
        assert!(points.len() <= 4097);
    }
}

#[test]
fn narrow_fades_take_few_points_and_stay_within_a_quarter_pixel() {
    for width in [0.2f32, 1.0, 3.0, 12.0] {
        for height in [40.0f32, 320.0] {
            let body = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
            for scale in [1.0, 2.0] {
                for shape in soundcraft_model::FadeShape::ALL {
                    for curvature in [-1.0, 0.0, 1.0] {
                        let fade = soundcraft_model::Fade { len: 1000, shape, curvature };
                        let points = fade_curve_points(fade, true, 0.0, width, body, scale);
                        assert!(points.len() <= ((width * scale * 4.0).ceil() as usize + 4), "{width} wide: {} points", points.len());
                        assert_eq!((points.len() - 1) % 2, 0, "an exact midpoint");
                        let segments = (points.len() - 1) as f32;
                        for (i, pair) in points.windows(2).enumerate() {
                            let line = pair[1] - pair[0];
                            for fraction in [0.1, 0.25, 0.5, 0.75, 0.9] {
                                let t = (i as f32 + fraction) / segments;
                                let actual = pos2(width * t, height - height * fade.gain(t));
                                let along =
                                    if line.length_sq() > 0.0 { ((actual - pair[0]).dot(line) / line.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
                                let distance = actual.distance(pair[0] + line * along) * scale;
                                assert!(distance < 0.25, "{width}x{height}, scale={scale}, {shape:?}, curve={curvature}, error={distance}");
                            }
                        }
                    }
                }
            }
        }
    }
}

fn painted_fade_control(h: &Harness<SoundApp>, clip_rect: Rect) -> Pos2 {
    let controls: Vec<_> = h
        .output()
        .shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            Shape::Circle(circle) if circle.radius == 3.5 && clip_rect.contains(circle.center) => {
                let radius = circle.radius + circle.stroke.width * 0.5;
                for offset in [vec2(radius, 0.0), vec2(-radius, 0.0), vec2(0.0, radius), vec2(0.0, -radius)] {
                    assert!(shape.clip_rect.contains(circle.center + offset), "the complete control must remain visible");
                }
                Some(circle.center)
            }
            _ => None,
        })
        .collect();
    assert_eq!(controls.len(), 1, "the midpoint must stay visible without hover or a held mouse button");
    controls[0]
}

#[test]
fn fade_midpoint_handles_remain_visible_and_can_be_grabbed_again() {
    for fade_in in [true, false] {
        for show_name in [true, false] {
            for shape in [soundcraft_model::FadeShape::SCurve, soundcraft_model::FadeShape::Exponential] {
                for height in ["micro", "jumbo"] {
                    let mut h = smart_demo();
                    let tl = timeline(&h);
                    let (clip, _) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                    let (tid, _) = h.state().engine.session().find_clip(clip.id).unwrap();
                    let spp = h.state().engine.session().edit.zoom.samples_per_px * 0.5;
                    h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
                    h.state_mut().engine.execute("track.height", &json!({"tracks": [tid.0], "height": height})).unwrap();
                    h.state_mut().engine.execute("view.zoom_set", &json!({"samples_per_px": spp})).unwrap();
                    h.state_mut().engine.execute("view.scroll", &json!({"to": clip.start - clip.length / 5})).unwrap();
                    let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
                    let fade = soundcraft_model::Fade { len: c.length * 2 / 3, shape, curvature: 0.0 };
                    if fade_in {
                        c.fade_in = fade;
                    } else {
                        c.fade_out = fade;
                    }
                    h.step();
                    let row = h.state().edit_layout.rows.iter().find(|(id, _)| *id == tid.0).unwrap().1;
                    let lane = lane_rect(h.state().engine.session(), h.state().engine.session().track(tid).unwrap(), rect(row), tl);
                    let s = h.state().engine.session();
                    let clip_rect = Rect::from_min_max(pos2(x_of(s, tl, clip.start), lane.min.y), pos2(x_of(s, tl, clip.end()), lane.max.y));
                    let control = painted_fade_control(&h, clip_rect);
                    let undo_len = h.state().engine.undo_history().len();
                    start_drag(&mut h, control);
                    let outside = control + vec2(0.0, 500.0);
                    h.hover_at(outside);
                    h.step();
                    h.drop_at(outside);
                    h.step();
                    let c = h.state().engine.session().find_clip(clip.id).unwrap().1;
                    assert_eq!(if fade_in { c.fade_in.curvature } else { c.fade_out.curvature }, -1.0);
                    assert!(h.state().gesture.is_none());
                    painted_fade_control(&h, clip_rect);
                    let side = if fade_in { "in" } else { "out" };
                    let screenshot = show_name && height == "jumbo" && shape == soundcraft_model::FadeShape::SCurve;
                    if screenshot {
                        fade_shot(&mut h, &format!("fade-{side}-smooth-released"));
                    }
                    for iteration in 0..2 {
                        let before = h.state().engine.session().clone();
                        let control = painted_fade_control(&h, clip_rect);
                        h.hover_at(control);
                        h.step();
                        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeVertical);
                        start_drag(&mut h, control);
                        let to = control - vec2(0.0, (lane.height() - 2.0) * 0.1);
                        h.hover_at(to);
                        h.step();
                        assert!(
                            matches!(h.state().gesture, Some(Gesture::FadeCurve { clip: id, fade_in: side, .. }) if id == clip.id && side == fade_in)
                        );
                        h.drop_at(to);
                        h.step();
                        let c = h.state().engine.session().find_clip(clip.id).unwrap().1;
                        let current = if fade_in { c.fade_in } else { c.fade_out };
                        let previous = before.find_clip(clip.id).unwrap().1;
                        let previous = if fade_in { previous.fade_in } else { previous.fade_out };
                        assert!(current.curvature > previous.curvature);
                        assert_eq!((current.len, current.shape), (previous.len, previous.shape));
                        painted_fade_control(&h, clip_rect);
                        assert_eq!(h.state().engine.undo_history().len(), undo_len + iteration + 2);
                        if screenshot && iteration == 1 {
                            fade_shot(&mut h, &format!("fade-{side}-smooth-regrabbed"));
                        }
                        let after = h.state().engine.session().clone();
                        assert!(h.state_mut().engine.undo());
                        assert_eq!(h.state().engine.session(), &before);
                        assert!(h.state_mut().engine.redo());
                        assert_eq!(h.state().engine.session(), &after);
                    }
                }
            }
        }
    }
}

/// `session` with the clip's fade-in (or fade-out) curvature set.
fn with_curvature(session: &soundcraft_model::Session, clip: soundcraft_model::ClipId, fade_in: bool, curvature: f32) -> soundcraft_model::Session {
    let mut expected = session.clone();
    let c = expected.find_clip_mut(clip).unwrap();
    if fade_in {
        c.fade_in.curvature = curvature;
    } else {
        c.fade_out.curvature = curvature;
    }
    expected
}

/// The screenshot name for a fade bend drag.
fn bend_shot_name(fade_in: bool, dy: f32, stage: &str) -> String {
    let side = if fade_in { "in" } else { "out" };
    let direction = if dy < 0.0 { "up" } else { "down" };
    format!("fade-{side}-bend-{direction}-{stage}")
}

fn fade_midpoint_bend_case(fade_in: bool, show_name: bool, dy: f32) {
    let mut h = smart_demo();
    h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
    h.step();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
    let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
    let target = soundcraft_model::Fade { len: c.length * 2 / 3, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.0 };
    let other = soundcraft_model::Fade { len: c.length / 8, shape: soundcraft_model::FadeShape::Linear, curvature: -0.2 };
    (c.fade_in, c.fade_out) = if fade_in { (target, other) } else { (other, target) };
    h.step();
    let before = h.state().engine.session().clone();
    let clip_rect = Rect::from_min_max(pos2(x_of(&before, tl, clip.start), lane.min.y), pos2(x_of(&before, tl, clip.end()), lane.max.y));
    let original = fade_curves(&h, clip_rect);
    let (edited, opposite) = if fade_in { (0, 1) } else { (1, 0) };
    let middle = original[edited].0.points.len() / 2;
    let midpoint = original[edited].0.points[middle];
    let undo_len = h.state().engine.undo_history().len();
    h.hover_at(midpoint);
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeVertical);
    click(&mut h, midpoint);
    assert_eq!(h.state().engine.session(), &before, "clicking the curve control should not change the selection");
    h.drag_at(midpoint);
    let to = midpoint + vec2(0.0, dy);
    h.hover_at(to);
    h.step();
    h.step(); // Paint the frame requested when the drag gesture starts.
    let curvature = match h.state().gesture {
        Some(Gesture::FadeCurve { clip: id, fade_in: side, curvature, .. }) if id == clip.id && side == fade_in => curvature,
        _ => panic!("the midpoint must start a curve gesture"),
    };
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeVertical);
    assert!(if dy < 0.0 { curvature > 0.0 } else { curvature < 0.0 });
    let preview = fade_curves(&h, clip_rect);
    assert_eq!(preview.len(), 2);
    assert_eq!(preview[opposite], original[opposite]);
    assert_eq!(preview[edited].0.points.first(), original[edited].0.points.first());
    assert_eq!(preview[edited].0.points.last(), original[edited].0.points.last());
    assert_eq!(preview[edited].0.points[middle].x, midpoint.x);
    assert!(
        (preview[edited].0.points[middle].y - (midpoint.y + dy)).abs() < 0.001,
        "side={fade_in}, names={show_name}, dy={dy}, midpoint={midpoint:?}, drawn={:?}, gesture={:?}",
        preview[edited].0.points[middle],
        h.state().gesture
    );
    assert_eq!(h.state().engine.session(), &before);
    if show_name {
        fade_shot(&mut h, &bend_shot_name(fade_in, dy, "preview"));
    }
    h.drop_at(to);
    h.step();
    let expected = with_curvature(&before, clip.id, fade_in, curvature);
    assert_eq!(h.state().engine.session(), &expected);
    assert_eq!(fade_curves(&h, clip_rect), preview, "the released envelope must match the preview");
    let rel = if fade_in { target.len / 2 } else { clip.length - target.len / 2 };
    let previous_gain = before.find_clip(clip.id).unwrap().1.gain_at(rel);
    let new_gain = expected.find_clip(clip.id).unwrap().1.gain_at(rel);
    assert!(if dy < 0.0 { new_gain > previous_gain } else { new_gain < previous_gain });
    assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
    if show_name {
        fade_shot(&mut h, &bend_shot_name(fade_in, dy, "released"));
    }
    assert!(h.state_mut().engine.undo());
    assert_eq!(h.state().engine.session(), &before);
    assert!(h.state_mut().engine.redo());
    assert_eq!(h.state().engine.session(), &expected);
}

#[test]
fn fade_midpoints_drag_vertically_without_moving_the_endpoints() {
    for fade_in in [true, false] {
        for show_name in [true, false] {
            for dy in [-16.0, 16.0] {
                fade_midpoint_bend_case(fade_in, show_name, dy);
            }
        }
    }
}

#[test]
fn fade_curve_drags_cancel_safely_or_return_to_the_original_curve() {
    for invalidate in [0, 1, 2] {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
        let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
        c.fade_out = soundcraft_model::Fade { len: c.length * 2 / 3, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.0 };
        h.step();
        let midpoint = fade_midpoint(h.state().engine.session(), tl, lane, h.state().engine.session().find_clip(clip.id).unwrap().1, false).unwrap();
        let before = h.state().engine.session().clone();
        let undo_len = h.state().engine.undo_history().len();
        start_drag(&mut h, midpoint);
        h.hover_at(midpoint - vec2(0.0, 16.0));
        h.step();
        assert!(matches!(h.state().gesture, Some(Gesture::FadeCurve { .. })));
        if invalidate == 1 {
            h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap().length = 0;
        } else if invalidate == 2 {
            let (tid, _) = before.find_clip(clip.id).unwrap();
            h.state_mut().engine.session_mut().track_mut(tid).unwrap().playlist_mut().unwrap().clips.retain(|c| c.id != clip.id);
        }
        h.hover_at(midpoint);
        h.step();
        h.drop_at(midpoint);
        h.step();
        assert!(h.state().gesture.is_none());
        assert_eq!(h.state().engine.undo_history().len(), undo_len);
        if invalidate == 0 {
            assert_eq!(h.state().engine.session(), &before);
        }
    }
}

#[test]
fn existing_fades_drag_from_their_upper_curve_endpoints() {
    for fade_in in [true, false] {
        for show_name in [true, false] {
            for full_length in [false, true] {
                let mut h = smart_demo();
                h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
                h.step();
                let tl = timeline(&h);
                let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
                let len = if full_length { clip.length } else { clip.length * 2 / 3 };
                let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
                let fade = soundcraft_model::Fade { len, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.35 };
                if fade_in {
                    c.fade_in = fade;
                } else {
                    c.fade_out = fade;
                }
                h.step();
                let s = h.state().engine.session();
                let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
                let curves = fade_curves(&h, Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y)));
                assert_eq!(curves.len(), 1);
                let curve = &curves[0].0;
                // Take the handle from the painted curve, rather than duplicating hit geometry.
                let head = *if fade_in { curve.points.last() } else { curve.points.first() }.unwrap();
                let press = head + vec2(3.0, 2.0);
                if fade_in && full_length {
                    let (tid, _) = s.find_clip(clip.id).unwrap();
                    assert_ne!(
                        clip_at(s.track(tid).unwrap(), sample_at(s, tl, press.x)).unwrap().id,
                        clip.id,
                        "the pointer should be over the adjacent clip"
                    );
                }
                let before = s.clone();
                let undo_len = h.state().engine.undo_history().len();
                h.hover_at(press);
                h.step();
                assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeNwSe);
                let side = if fade_in { "in" } else { "out" };
                if show_name && !full_length {
                    fade_shot(&mut h, &format!("fade-{side}-endpoint-hover"));
                }
                h.drag_at(press);
                let to = head + vec2(if fade_in { -35.0 } else { 35.0 }, 0.0);
                h.hover_at(to);
                h.step();
                assert!(matches!(h.state().gesture, Some(Gesture::Fade { clip: id, fade_in: side, .. }) if id == clip.id && side == fade_in));
                assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeNwSe);
                assert_eq!(h.state().engine.session(), &before, "pressing the handle must not move the edit selection");
                if show_name && !full_length {
                    fade_shot(&mut h, &format!("fade-{side}-endpoint-dragging"));
                }
                h.drop_at(to);
                h.step();
                let range = fade_drag_range(&clip, fade_in, sample_at(&before, tl, to.x)).unwrap();
                let mut expected = before.clone();
                let c = expected.find_clip_mut(clip.id).unwrap();
                let fade = soundcraft_model::Fade { len: range.end - range.start, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.35 };
                assert!(fade.len < len);
                if fade_in {
                    c.fade_in = fade;
                } else {
                    c.fade_out = fade;
                }
                assert_eq!(h.state().engine.session(), &expected);
                assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
                assert!(h.state_mut().engine.undo());
                assert_eq!(h.state().engine.session(), &before);
            }
        }
    }
}

#[test]
fn existing_fade_handles_preserve_selector_and_other_smart_tool_zones() {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
    let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
    c.fade_out = soundcraft_model::Fade { len: c.length / 2, shape: soundcraft_model::FadeShape::SCurve, curvature: 0.0 };
    h.step();
    let s = h.state().engine.session();
    let rect = Rect::from_min_max(pos2(x_of(s, tl, clip.start), lane.min.y), pos2(x_of(s, tl, clip.end()), lane.max.y));
    let curves = fade_curves(&h, rect);
    let head = *curves[0].0.points.first().unwrap();
    h.hover_at(head + vec2(0.0, 16.0));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Text);
    h.state_mut().engine.execute("edit.tool", &json!({"tool": "selector"})).unwrap();
    h.step();
    h.hover_at(head);
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Text);
    start_drag(&mut h, head);
    assert!(matches!(h.state().gesture, Some(Gesture::Select { .. })));
    h.drop_at(head + vec2(20.0, 0.0));
    h.step();
}

#[test]
fn a_fade_drag_handles_its_clip_shrinking_to_one_sample() {
    for fade_in in [true, false] {
        let mut h = smart_demo();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 20.0 && xe < tl.max.x - 20.0 && xe - xs > 100.0);
        let s = h.state().engine.session();
        let corner = pos2(x_of(s, tl, if fade_in { clip.start } else { clip.end() }) + if fade_in { 6.0 } else { -6.0 }, lane.min.y + 4.0);
        start_drag(&mut h, corner);
        assert!(matches!(h.state().gesture, Some(Gesture::Fade { .. })));
        let c = h.state_mut().engine.session_mut().find_clip_mut(clip.id).unwrap();
        c.length = 1;
        c.clamp_fades();
        let undo_len = h.state().engine.undo_history().len();
        h.drop_at(corner + vec2(40.0, 0.0));
        h.step();
        let c = h.state().engine.session().find_clip(clip.id).unwrap().1;
        assert_eq!(if fade_in { c.fade_in.len } else { c.fade_out.len }, 1);
        assert_eq!(h.state().engine.undo_history().len(), undo_len + 1);
        assert!(h.state().gesture.is_none());
    }
}

#[test]
fn a_fade_drag_cancels_if_its_clip_disappears() {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 20.0 && xe - xs > 100.0);
    let corner = pos2(x_of(h.state().engine.session(), tl, clip.start) + 6.0, lane.min.y + 4.0);
    start_drag(&mut h, corner);
    assert!(matches!(h.state().gesture, Some(Gesture::Fade { .. })));
    let (tid, _) = h.state().engine.session().find_clip(clip.id).unwrap();
    h.state_mut().engine.session_mut().track_mut(tid).unwrap().playlist_mut().unwrap().clips.retain(|c| c.id != clip.id);
    let undo_len = h.state().engine.undo_history().len();
    h.hover_at(corner + vec2(40.0, 0.0));
    h.step();
    h.drop_at(corner + vec2(40.0, 0.0));
    h.step();
    assert!(h.state().gesture.is_none());
    assert_eq!(h.state().engine.undo_history().len(), undo_len);
}

#[test]
fn a_fade_drag_survives_its_clip_shrinking_to_nothing() {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 20.0 && xe - xs > 100.0);
    let corner = pos2(x_of(h.state().engine.session(), tl, clip.start) + 6.0, lane.min.y + 4.0);
    start_drag(&mut h, corner);
    assert!(matches!(h.state().gesture, Some(Gesture::Fade { .. })));
    if let Some(c) = h.state_mut().engine.session_mut().find_clip_mut(clip.id) {
        c.length = 0;
    }
    let undo_len = h.state().engine.undo_history().len();
    h.hover_at(corner + vec2(20.0, 0.0));
    h.step();
    assert!(h.state().gesture.is_none());
    h.drop_at(corner + vec2(20.0, 0.0));
    h.step();
    assert!(h.state().gesture.is_none());
    assert_eq!(h.state().engine.undo_history().len(), undo_len);
}

#[test]
fn a_drag_keeps_going_when_its_row_scrolls_away() {
    let mut h = harness(20);
    let (ids, a) = (row_ids(&h), lane_point(&h, 0));
    start_drag(&mut h, a);
    h.state_mut().edit_layout.scroll_y = 500.0;
    h.step();
    assert!(row(&h, 0).max.y < timeline(&h).min.y, "the first row is still on screen");
    let b = lane_point(&h, 8);
    h.hover_at(b);
    h.drop_at(b);
    h.step();
    assert_eq!(h.state().engine.session().edit.selected_tracks, ids[..=8]);
    assert!(h.state().gesture.is_none(), "the drag outlived the release");
}

#[test]
fn a_gesture_left_over_after_the_release_is_dropped() {
    let mut h = harness(1);
    h.state_mut().gesture = Some(Gesture::Scrub { last: 0 });
    h.step();
    assert!(h.state().gesture.is_none());
}

#[test]
fn a_flick_past_the_last_track_selects_down_to_it() {
    let mut h = harness(4);
    let ids = row_ids(&h);
    let a = lane_point(&h, 1);
    let below = pos2(a.x + 60.0, row(&h, 3).max.y + 100.0);
    start_drag(&mut h, a);
    h.hover_at(below);
    h.drop_at(below);
    h.step();
    assert_eq!(h.state().engine.session().edit.selected_tracks, ids[1..]);
}

#[test]
fn dragging_past_the_bottom_scrolls_and_keeps_selecting() {
    let mut h = harness(20);
    let first = row_ids(&h)[0];
    let a = lane_point(&h, 0);
    let below = pos2(a.x + 60.0, timeline(&h).max.y + 40.0);
    start_drag(&mut h, a);
    h.hover_at(below);
    h.step();
    h.run_steps(60);
    assert!(h.state().edit_layout.scroll_y > 300.0, "scrolled {} px", h.state().edit_layout.scroll_y);
    h.drop_at(below);
    h.step();
    let tl = timeline(&h);
    let last_seen = h.state().edit_layout.rows.iter().filter(|(_, r)| r[1] < tl.max.y).count();
    let sel = &h.state().engine.session().edit.selected_tracks;
    assert_eq!((sel.first(), sel.len()), (Some(&first), last_seen));
}

#[test]
fn dragging_past_the_right_edge_scrolls_the_timeline() {
    let mut h = harness(2);
    let a = lane_point(&h, 0);
    let right = pos2(timeline(&h).max.x + 40.0, a.y);
    let s = h.state().engine.session();
    let (before, pointed) = (s.edit.zoom.scroll, sample_at(s, timeline(&h), right.x));
    start_drag(&mut h, a);
    h.hover_at(right);
    h.step();
    h.run_steps(30);
    h.drop_at(right);
    h.step();
    let s = h.state().engine.session();
    assert!(s.edit.zoom.scroll > before, "the timeline did not scroll");
    assert!(s.edit.selection.end > pointed, "the selection did not follow the scroll");
}

#[test]
fn letting_go_past_the_edge_scrolls_the_timeline_no_further() {
    let scroll = |h: &Harness<SoundApp>| (h.state().engine.session().edit.zoom.scroll, h.state().edit_layout.scroll_y);
    for pressed_again in [false, true] {
        let mut h = harness(20);
        let (a, out) = (lane_point(&h, 0), timeline(&h).max + vec2(40.0, 40.0));
        start_drag(&mut h, a);
        h.hover_at(out);
        h.step();
        let before = scroll(&h);
        assert!(before.0 > 0 && before.1 > 0.0, "it scrolls while the button is held: {before:?}");
        let press = pressed_again.then(|| button(a, egui::PointerButton::Primary, true));
        h.input_mut().events.extend([release(out)].into_iter().chain(press));
        h.step();
        assert_eq!(scroll(&h), before, "pressed again: {pressed_again}");
    }
}

/// The press of a finger, or a slow frame, brings the way from where the mouse was left.
#[test]
fn a_press_on_a_scroll_bar_scrolls_nothing_wherever_the_mouse_was_left() {
    use egui::TouchPhase::{Move, Start};
    let mut h = harness(20);
    h.state_mut().run("view.scroll", json!({"to": 480_000})).unwrap();
    h.state_mut().edit_layout.scroll_y = 300.0;
    h.run_steps(2);
    let scroll = |h: &Harness<SoundApp>| (h.state().engine.session().edit.zoom.scroll, h.state().edit_layout.scroll_y);
    for bar in ["Scroll the timeline", "Scroll the tracks"] {
        let at = h.get_by_label(bar).rect().center();
        feed(&mut h, vec![vec![egui::Event::PointerMoved(at - vec2(90.0, 90.0))]]);
        let before = scroll(&h);
        feed(&mut h, finger(false, 1, Start, at));
        assert_eq!(scroll(&h), before, "{bar}: the press");
        feed(&mut h, finger(false, 1, Move, at + vec2(9.0, 9.0)));
        let dragged = scroll(&h);
        assert!(dragged > before, "{bar}: the drag");
        let further = at + vec2(18.0, 18.0);
        let middle =
            |pressed| egui::Event::PointerButton { pos: further, button: egui::PointerButton::Middle, pressed, modifiers: Default::default() };
        feed(&mut h, vec![vec![egui::Event::PointerMoved(further), middle(true)], vec![middle(false)]]);
        assert!(scroll(&h) > dragged, "{bar}: another button pressed meanwhile");
        feed(&mut h, finger(false, 1, egui::TouchPhase::End, further));
    }
}

/// A pass redrawn by egui must still contribute one frame-time sample, measured from the host clock rather than
/// UI input time.
#[test]
fn a_redrawn_frame_counts_once_in_the_frame_time() {
    let mut h = harness(4);
    // The monotonic host clock, not the UI input time, drives frame statistics.
    let frame = |h: &mut Harness<SoundApp>| {
        h.state_mut().advance_test_clock(std::time::Duration::from_secs_f64(1.0 / 60.0));
        h.step();
    };
    for _ in 0..120 {
        frame(&mut h);
    }
    let button = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for k in 0..30 {
        let at = lane_point(&h, k % 4) + vec2(k as f32 * 7.0, 0.0);
        h.hover_at(at);
        frame(&mut h);
        h.event(button(at, true));
        frame(&mut h);
        h.event(button(at, false));
        frame(&mut h);
    }
    let ms = h.state().frame_ms;
    assert!((ms - 1000.0 / 60.0).abs() < 0.5, "{ms} ms/frame");
}

#[test]
fn dragging_a_name_plate_down_drops_it_where_released() {
    let mut h = harness(4);
    let order = |h: &Harness<SoundApp>| -> Vec<TrackId> { h.state().engine.session().tracks.iter().map(|t| t.id).collect() };
    let before = order(&h);
    // `track.new` selects the tracks it makes, and a selected plate brings the whole selection.
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![before[0]];
    let grab = row(&h, 0).min + vec2(40.0, 12.0);
    let release = pos2(grab.x, row(&h, 2).min.y);
    drag(&mut h, grab, release);
    let want: Vec<TrackId> = [1, 0, 2, 3].iter().map(|&i| before[i]).collect();
    assert_eq!(order(&h), want);
}

#[test]
fn dragging_a_selected_name_plate_brings_the_selection_in_order() {
    let mut h = harness(4);
    let order = |h: &Harness<SoundApp>| -> Vec<TrackId> { h.state().engine.session().tracks.iter().map(|t| t.id).collect() };
    let before = order(&h);
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![before[0], before[1]];
    let grab = row(&h, 0).min + vec2(40.0, 12.0);
    let release = pos2(grab.x, row(&h, 3).min.y);
    drag(&mut h, grab, release);
    let want: Vec<TrackId> = [2, 0, 1, 3].iter().map(|&i| before[i]).collect();
    assert_eq!(order(&h), want);
}

#[test]
fn a_pencil_click_on_a_plugin_lane_uses_the_plugin_range() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.execute("track.view", &json!({"track": "Kick", "view": "plugin:a:input_gain"})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "pencil"})).unwrap();
    let mut h = harness_with(engine);
    let s = h.state().engine.session_arc();
    let kick = s.track_by_name("Kick").unwrap();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.id.0).unwrap();
    let lane = lane_rect(&s, kick, row(&h, i), timeline(&h));
    // A quarter up the lane: -12 dB in the Input range of -24..24 dB.
    let at = pos2(lane.min.x + 100.0, lane.max.y - 4.0 - (lane.height() - 8.0) * 0.25);
    click(&mut h, at);
    let s = h.state().engine.session_arc();
    let param = AutoParam::Plugin { slot: 0, param: "input_gain".into() };
    let points = s.track_by_name("Kick").and_then(|t| t.lane(&param)).map(|l| l.points.clone()).unwrap_or_default();
    assert_eq!(points.len(), 1, "status: {}", h.state().ui.status);
    assert!((points[0].value + 12.0).abs() < 0.01, "{}", points[0].value);
}

/// The Pencil over the volume lane of a track with a breakpoint at -40 dB every ten points, and the height of the lane's
/// centre.
fn pencil_over_breakpoints() -> (Harness<'static, SoundApp>, TrackId, f32) {
    let mut engine = soundcraft_engine::demo::demo_engine();
    let kick = engine.session().track_by_name("Kick").unwrap().id;
    engine.execute("track.view", &json!({"track": kick.0, "view": "volume"})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "pencil"})).unwrap();
    let mut h = harness_with(engine);
    let tl = timeline(&h);
    for x in 1..=40 {
        let at = sample_at(h.state().engine.session(), tl, tl.min.x + 10.0 * x as f32);
        h.state_mut().engine.execute("automation.set_point", &json!({"track": kick.0, "param": "volume", "at": at, "value": -40.0})).unwrap();
    }
    h.run_steps(2);
    let s = h.state().engine.session_arc();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
    let y = lane_rect(&s, s.track(kick).unwrap(), row(&h, i), tl).center().y;
    (h, kick, y)
}

#[test]
fn a_pencil_stroke_replaces_the_breakpoints_under_it_in_one_undo_step() {
    let (mut h, kick, y) = pencil_over_breakpoints();
    let tl = timeline(&h);
    let before = volume_points(&h, kick);
    // Two strokes, so that the first one's undo step also shows not to take in the second.
    drag(&mut h, pos2(tl.min.x + 100.0, y), pos2(tl.min.x + 200.0, y));
    let first = volume_points(&h, kick);
    drag(&mut h, pos2(tl.min.x + 250.0, y), pos2(tl.min.x + 350.0, y));
    for (old, new) in [(&before, &first), (&first, &volume_points(&h, kick))] {
        let drawn: Vec<_> = new.iter().filter(|p| !old.contains(p)).copied().collect();
        let (start, end) = (drawn[0].0, drawn[drawn.len() - 1].0);
        assert!(drawn.len() > 2 && drawn.iter().all(|(_, db)| *db > -30.0), "{drawn:?}");
        let kept: Vec<_> = old.iter().filter(|(at, _)| *at < start || *at > end).copied().collect();
        assert_eq!(new.iter().filter(|p| old.contains(p)).copied().collect::<Vec<_>>(), kept, "only what is under the stroke goes");
    }
    for want in [first, before] {
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(volume_points(&h, kick), want, "one undo step for each stroke");
    }
}

#[test]
fn pencil_cursor_follows_the_pointer_and_leaves_the_lane() {
    let (mut h, _, y) = pencil_over_breakpoints();
    let tl = timeline(&h);
    let start = pos2(tl.min.x + 100.0, y);
    let end = start + vec2(55.0, -7.0);
    let check = |h: &Harness<SoundApp>, at: Pos2| {
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
        // The pencil's point is drawn rounded, so its outline stops just short of the corner at the pointer.
        assert!(h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Path(path)
            if path.fill == egui::Color32::WHITE && Rect::from_points(&path.points).left_bottom().distance(at) < 0.5)));
    };
    h.hover_at(start);
    h.step();
    check(&h, start);
    h.drag_at(start);
    h.hover_at(end);
    h.run_steps(2);
    check(&h, end);
    h.drop_at(end);
    h.hover_at(pos2(4.0, 4.0));
    h.run_steps(2);
    assert_ne!(h.output().platform_output.cursor_icon, egui::CursorIcon::None);
}

#[test]
fn pencil_stroke_previews_before_release_and_matches_the_committed_curve() {
    let (mut h, kick, y) = pencil_over_breakpoints();
    let tl = timeline(&h);
    let before = volume_points(&h, kick);
    let start = pos2(tl.min.x + 100.0, y);
    let end = pos2(tl.min.x + 200.0, y);
    let retrace = pos2(tl.min.x + 140.0, y - 8.0);
    h.hover_at(start);
    h.drag_at(start);
    h.step();
    h.hover_at(end);
    h.step();
    h.step(); // the first movement can start the drag before its first follow pass
    h.hover_at(retrace);
    h.step();

    let points = match &h.state().gesture {
        Some(crate::Gesture::Pencil { points, .. }) => points.clone(),
        _ => panic!("expected held Pencil"),
    };
    assert!(points.len() >= 3);
    assert_eq!(volume_points(&h, kick), before, "held Pencil must not modify the session");
    let s = h.state().engine.session_arc();
    let track = s.track(kick).unwrap();
    let preview = super::automation::preview_stroke(track, &AutoParam::Volume, &points);
    let expected = preview.points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>();
    let at = sample_at(&s, tl, retrace.x);
    assert!(expected.iter().any(|(a, db)| *a == at && *db > -30.0));
    // The curve is an open path. The closed Pencil tip also touches the pointer.
    assert!(
        h.output().shapes.iter().any(|shape| matches!(
            &shape.shape, Shape::Path(path) if !path.closed && path.points.iter().any(|p| (*p - retrace).length() < 1.0)
        )),
        "the held Pencil should already be visible"
    );
    h.drop_at(retrace);
    h.step();
    assert_eq!(volume_points(&h, kick), expected, "release commits the same curve as the preview");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(volume_points(&h, kick), before);
}

/// An instrument-parameter lane uses its real plugin range and the exact same preview and commit path.
#[test]
fn pencil_stroke_previews_instrument_parameter_lane() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"kind": "instrument", "name": "Synth"})).unwrap();
    let id = engine.session().tracks[0].id;
    let param_name = "plugin:instrument:cutoff";
    let param = soundcraft_model::parse_auto_param(param_name).unwrap();
    engine.execute("track.view", &json!({"track": id.0, "view": param_name})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "pencil"})).unwrap();
    let mut h = harness_with(engine);
    let s = h.state().engine.session_arc();
    let track = s.track(id).unwrap();
    let tl = timeline(&h);
    let lane = lane_rect(&s, track, row(&h, 0), tl);
    let (lo, hi) = super::automation::lane_range(track, &param);
    let history = h.state().engine.undo_history().len();
    assert!(hi > 1.0, "cutoff is a frequency, not a normalized parameter");
    let at = |dx, k| pos2(lane.min.x + dx, lane.max.y - 4.0 - (lane.height() - 8.0) * k);
    let start = at(100.0, 0.25);
    let end = at(200.0, 0.75);
    h.hover_at(start);
    h.drag_at(start);
    h.step();
    h.hover_at(end);
    h.run_steps(2);
    let preview = match &h.state().gesture {
        Some(crate::Gesture::Pencil { track, points }) if *track == id => super::automation::preview_stroke(s.track(id).unwrap(), &param, points),
        _ => panic!("expected held instrument Pencil stroke"),
    };
    assert!(preview.points.iter().any(|pt| (pt.value - (lo + (hi - lo) * 0.75)).abs() < 0.1));
    assert!(h.state().engine.session().track(id).unwrap().lane(&param).is_none(), "no lane persisted yet");
    assert_eq!(h.state().engine.undo_history().len(), history, "no undo step before release");
    assert!(
        h.output().shapes.iter().any(|shape| matches!(
            &shape.shape, Shape::Path(path) if !path.closed && path.points.iter().any(|p| (*p - end).length() < 1.0)
        )),
        "held instrument lane is already visible"
    );
    h.drop_at(end);
    h.step();
    let committed = h.state().engine.session_arc();
    let persisted = committed.track(id).unwrap().lane(&param).unwrap();
    assert_eq!(
        persisted.points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>(),
        preview.points.iter().map(|p| (p.at, p.value)).collect::<Vec<_>>()
    );
    assert_eq!(h.state().engine.undo_history().len(), history + 1);
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert!(h.state().engine.session().track(id).unwrap().lane(&param).is_none());
}

/// Escape removes the visual preview without persisting a breakpoint or consuming an undo step.
#[test]
fn pencil_stroke_escape_discards_preview_even_with_release_in_the_same_frame() {
    for same_frame in [false, true] {
        let (mut h, kick, y) = pencil_over_breakpoints();
        let before = volume_points(&h, kick);
        let history = h.state().engine.undo_history().len();
        let tl = timeline(&h);
        let start = pos2(tl.min.x + 100.0, y);
        let end = pos2(tl.min.x + 200.0, y - 8.0);
        h.hover_at(start);
        h.drag_at(start);
        h.step();
        h.hover_at(end);
        h.run_steps(2);
        assert!(matches!(h.state().gesture, Some(crate::Gesture::Pencil { .. })));
        assert!(
            h.output().shapes.iter().any(|shape| matches!(
                &shape.shape, Shape::Path(path) if !path.closed && path.points.iter().any(|p| (*p - end).length() < 1.0)
            )),
            "the preview is visible before cancellation"
        );
        h.input_mut().events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        if !same_frame {
            h.step();
        }
        h.input_mut().events.push(egui::Event::PointerButton {
            pos: end,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run_steps(2);
        assert!(h.state().gesture.is_none());
        assert_eq!(volume_points(&h, kick), before, "same-frame release: {same_frame}");
        assert_eq!(h.state().engine.undo_history().len(), history);
        assert!(
            !h.output().shapes.iter().any(|shape| matches!(
                &shape.shape, Shape::Path(path) if !path.closed && path.points.iter().any(|p| (*p - end).length() < 1.0)
            )),
            "the preview disappears after cancellation"
        );
    }
}

/// Dense vertical strokes and retracing must leave the same curve as the original replay algorithm.
#[test]
fn pencil_stroke_normalization_preserves_vertical_and_retraced_points() {
    let samples = [(0, 1.0), (10, 2.0), (30, 3.0), (20, 4.0), (20, 5.0), (5, 6.0), (25, 7.0), (25, 8.0)];
    let mut expected = std::collections::BTreeMap::new();
    let mut last = None;
    for (at, value) in samples {
        let previous = last.replace(at).unwrap_or(at);
        expected.retain(|t, _| *t <= previous.min(at) || *t >= previous.max(at));
        expected.insert(at, value);
    }
    assert_eq!(super::drag::stroke_curve(&samples), expected);
}

#[test]
fn a_pencil_stroke_that_goes_back_leaves_its_later_part() {
    let there_and_back = [(0, 1.0), (10, 1.0), (20, 1.0), (30, 1.0), (15, 2.0), (5, 2.0)];
    assert_eq!(super::drag::stroke_curve(&there_and_back).into_iter().collect::<Vec<_>>(), [(0, 1.0), (5, 2.0), (15, 2.0), (30, 1.0)]);
}

/// Drawn to the right and then, higher, back over its last part: there only the way back is left, no old breakpoint
/// stays under the stroke, and one undo brings them all back.
#[test]
fn a_pencil_stroke_that_goes_back_is_written_over_its_earlier_part_in_one_undo_step() {
    let (mut h, kick, y) = pencil_over_breakpoints();
    let tl = timeline(&h);
    let before = volume_points(&h, kick);
    let there = (0..=8).map(|k| pos2(tl.min.x + 100.0 + 12.5 * k as f32, y));
    let back = (0..=3).map(|k| pos2(tl.min.x + 192.5 - 12.5 * k as f32, y - 8.0));
    let stroke: Vec<Pos2> = there.chain(back).collect();
    h.hover_at(stroke[0]);
    h.drag_at(stroke[0]);
    for at in &stroke[1..] {
        h.hover_at(*at);
    }
    h.drop_at(stroke[12]);
    h.step();

    let after = volume_points(&h, kick);
    let (kept, drawn): (Vec<_>, Vec<_>) = after.into_iter().partition(|p| before.contains(p));
    let [left, right] = [stroke[12], stroke[8]].map(|p| sample_at(h.state().engine.session(), tl, p.x));
    let (start, there) = drawn[0];
    assert!(start < left && there > -30.0, "{drawn:?}");
    assert!(drawn.iter().any(|(at, _)| *at == left), "the way back goes to its end, {left}: {drawn:?}");
    assert!(drawn.iter().all(|(at, db)| (*db > there) == (left..right).contains(at)), "{left}..{right}: {drawn:?}");
    let around: Vec<_> = before.iter().filter(|(at, _)| *at < start || *at > right).copied().collect();
    assert_eq!(kept, around, "only what is under the stroke goes");
    h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    assert_eq!(volume_points(&h, kick), before, "one undo step");
}

/// A lane left behind by a replaced plug-in, as older versions saved it, is still drawn. A drag the engine
/// refuses must not delete the point it started from.
#[test]
fn a_refused_breakpoint_drag_keeps_the_point_and_says_why() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    let kick = engine.session().track_by_name("Kick").unwrap().id;
    let param = AutoParam::Plugin { slot: 0, param: "input_gain".into() };
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    engine.execute("mix.insert", &json!({"track": kick.0, "slot": 0, "plugin": "gain"})).unwrap();
    let mut h = harness_with(engine);
    let tl = timeline(&h);
    let at = sample_at(h.state().engine.session(), tl, tl.min.x + 200.0);
    h.state_mut().engine.session_mut().track_mut(kick).unwrap().lane_mut(&param).set_point(at, 0.5);
    h.state_mut().engine.execute("track.view", &json!({"track": kick.0, "view": "plugin:a:input_gain"})).unwrap();
    h.run_steps(2);
    let points =
        |h: &Harness<SoundApp>| h.state().engine.session().track(kick).and_then(|t| t.lane(&param)).map(|l| l.points.clone()).unwrap_or_default();
    let before = points(&h);
    assert_eq!(before.len(), 1);
    let s = h.state().engine.session_arc();
    let t = s.track(kick).unwrap();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
    let lane = lane_rect(&s, t, row(&h, i), tl);
    let (lo, hi) = super::automation::lane_range(t, &param);
    let k = (before[0].value.clamp(lo, hi) - lo) / (hi - lo);
    let grab = pos2(x_of(&s, tl, before[0].at), lane.max.y - 4.0 - k * (lane.height() - 8.0));
    drag(&mut h, grab, grab + vec2(60.0, 0.0));
    assert_eq!(points(&h), before, "the point stays where it was");
    assert!(h.state().ui.status.contains("input_gain"), "status: {}", h.state().ui.status);
}

/// A point at the last position the timeline allows can't be cleared on its own (the range
/// would be empty, which clears the whole lane), so dragging it must not wipe the lane.
#[test]
fn dragging_the_last_possible_breakpoint_keeps_the_lane() {
    use soundcraft_time::MAX_POSITION;
    let mut engine = soundcraft_engine::demo::demo_engine();
    let kick = engine.session().track_by_name("Kick").unwrap().id;
    engine.execute("track.view", &json!({"track": kick.0, "view": "volume"})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    let spp = engine.session().edit.zoom.samples_per_px;
    engine.execute("view.scroll", &json!({"to": MAX_POSITION - (400.0 * spp) as i64})).unwrap();
    let earlier = MAX_POSITION - (200.0 * spp) as i64;
    for at in [earlier, MAX_POSITION] {
        engine.execute("automation.set_point", &json!({"track": kick.0, "param": "volume", "at": at, "value": -40.0})).unwrap();
    }
    let mut h = harness_with(engine);
    h.run_steps(2);
    let points = |h: &Harness<SoundApp>| {
        h.state()
            .engine
            .session()
            .track(kick)
            .and_then(|t| t.lane(&AutoParam::Volume))
            .map(|l| l.points.iter().map(|p| p.at).collect::<Vec<_>>())
            .unwrap_or_default()
    };
    assert_eq!(points(&h), [earlier, MAX_POSITION]);
    let s = h.state().engine.session_arc();
    let tl = timeline(&h);
    let t = s.track(kick).unwrap();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
    let lane = lane_rect(&s, t, row(&h, i), tl);
    let (lo, hi) = super::automation::lane_range(t, &AutoParam::Volume);
    let grab = pos2(x_of(&s, tl, MAX_POSITION), lane.max.y - 4.0 - (-40.0 - lo) / (hi - lo) * (lane.height() - 8.0));
    assert!(tl.contains(grab), "the last point is on screen");
    drag(&mut h, grab, grab + vec2(-60.0, -10.0));
    let after = points(&h);
    assert!(after.contains(&earlier), "the other point stays: {after:?}");
    assert_eq!(after.len(), 2, "the dragged point is still there: {after:?}");
    let (at, value) = volume_points(&h, kick)[1];
    assert_eq!(at, MAX_POSITION, "it keeps its position");
    assert!(value > -40.0, "dragged up, its value rises: {value}");
}

/// Dragging the last breakpoint past the end of the timeline stops it at the end, and the rest of
/// the drag still moves it: up and down, and back to the left.
#[test]
fn a_breakpoint_dragged_past_the_end_keeps_following_the_drag() {
    use soundcraft_time::MAX_POSITION;
    let mut engine = soundcraft_engine::demo::demo_engine();
    let kick = engine.session().track_by_name("Kick").unwrap().id;
    engine.execute("track.view", &json!({"track": kick.0, "view": "volume"})).unwrap();
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    let spp = engine.session().edit.zoom.samples_per_px;
    engine.execute("view.scroll", &json!({"to": MAX_POSITION - (400.0 * spp) as i64})).unwrap();
    let (earlier, last) = (MAX_POSITION - (300.0 * spp) as i64, MAX_POSITION - (100.0 * spp) as i64);
    for at in [earlier, last] {
        engine.execute("automation.set_point", &json!({"track": kick.0, "param": "volume", "at": at, "value": -40.0})).unwrap();
    }
    let mut h = harness_with(engine);
    h.run_steps(2);
    let s = h.state().engine.session_arc();
    let tl = timeline(&h);
    let t = s.track(kick).unwrap();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
    let lane = lane_rect(&s, t, row(&h, i), tl);
    let (lo, hi) = super::automation::lane_range(t, &AutoParam::Volume);
    let grab = pos2(x_of(&s, tl, last), lane.max.y - 4.0 - (-40.0 - lo) / (hi - lo) * (lane.height() - 8.0));
    let past_end = pos2(x_of(&s, tl, MAX_POSITION) + 60.0, grab.y);
    assert!(tl.contains(grab) && tl.contains(past_end), "the last point and the space past the end are on screen");
    h.hover_at(grab);
    h.drag_at(grab);
    h.hover_at(grab + vec2(10.0, 0.0));
    h.step();
    h.hover_at(past_end);
    h.step();
    let (at, crossed) = volume_points(&h, kick)[1];
    assert!(at <= MAX_POSITION && at > last, "it stops at the end: {at}");
    h.hover_at(past_end + vec2(0.0, -10.0));
    h.step();
    let (_, raised) = volume_points(&h, kick)[1];
    assert!(raised > crossed, "past the end, its value still follows: {crossed} -> {raised}");
    let back = pos2(x_of(&s, tl, last), past_end.y - 10.0);
    h.hover_at(back);
    h.step();
    h.drop_at(back);
    h.step();
    let points = volume_points(&h, kick);
    assert_eq!(points.len(), 2, "no point lost or added: {points:?}");
    assert!(points[1].0 < MAX_POSITION - (50.0 * spp) as i64, "it comes back to the left: {points:?}");
}

/// A volume lane over a clip, with two breakpoints low enough that the Smart tool would grab
/// the clip there: the screen position of each, and the clips as they were.
fn breakpoints_over_a_clip(tool: &str) -> (Harness<'static, SoundApp>, TrackId, [Pos2; 2], Vec<Clip>) {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.execute("edit.tool", &json!({"tool": tool})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    let mut h = harness_with(engine);
    let tl = timeline(&h);
    let (clip, _) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 200.0);
    let track = h.state().engine.session().find_clip(clip.id).unwrap().0;
    let (xs, xe) = (x_of(h.state().engine.session(), tl, clip.start), x_of(h.state().engine.session(), tl, clip.end()));
    let xs_at = [xs + (xe - xs) * 0.3, xs + (xe - xs) * 0.6];
    for x in xs_at {
        let at = sample_at(h.state().engine.session(), tl, x);
        h.state_mut().engine.execute("automation.set_point", &json!({"track": track.0, "param": "volume", "at": at, "value": -40.0})).unwrap();
    }
    h.state_mut().engine.execute("track.view", &json!({"track": track.0, "view": "volume"})).unwrap();
    h.run_steps(2);
    let s = h.state().engine.session_arc();
    let t = s.track(track).unwrap();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
    let lane = lane_rect(&s, t, row(&h, i), tl);
    let y = lane.max.y - 4.0 - (lane.height() - 8.0) * (20.0 / 72.0);
    assert!(y > lane.center().y, "the breakpoints sit where the Smart tool grabs");
    let at = t.lane(&AutoParam::Volume).unwrap().points.iter().map(|p| pos2(x_of(&s, tl, p.at), y)).collect::<Vec<_>>();
    (h, track, [at[0], at[1]], t.clips().to_vec())
}

fn volume_points(h: &Harness<SoundApp>, track: TrackId) -> Vec<(Samples, f32)> {
    let s = h.state().engine.session();
    s.track(track).and_then(|t| t.lane(&AutoParam::Volume)).map(|l| l.points.iter().map(|p| (p.at, p.value)).collect()).unwrap_or_default()
}

#[test]
fn dragging_a_breakpoint_moves_it_not_the_clip_under_it() {
    for tool in ["smart", "grabber"] {
        let (mut h, track, [a, b], clips) = breakpoints_over_a_clip(tool);
        let before = volume_points(&h, track);
        let to = b + vec2(-40.0, -15.0);
        drag(&mut h, b, to);
        let s = h.state().engine.session_arc();
        assert_eq!(s.track(track).unwrap().clips(), clips.as_slice(), "{tool}: the clip stays");
        let points = volume_points(&h, track);
        assert_eq!(points.len(), 2, "{tool}: {points:?}");
        assert_eq!(points[0], before[0], "{tool}: the other breakpoint stays");
        let want = sample_at(&s, timeline(&h), to.x);
        assert!((points[1].0 - want).abs() as f64 <= s.edit.zoom.samples_per_px, "{tool}: {} vs {want}", points[1].0);
        assert!(points[1].1 > -40.0 + 1.0, "{tool}: dragged up, {}", points[1].1);
        assert!(x_of(&s, timeline(&h), points[1].0) > a.x, "{tool}");
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(volume_points(&h, track), before, "{tool}: one undo step");
    }
}

#[test]
fn dragging_a_breakpoint_straight_up_in_grid_mode_keeps_its_time() {
    let (mut h, track, [_, b], _) = breakpoints_over_a_clip("grabber");
    h.state_mut().engine.execute("edit.mode", &json!({"mode": "grid"})).unwrap();
    let before = volume_points(&h, track)[1];
    assert_ne!(h.state().engine.session().snap_to_grid(before.0), before.0, "the point is off the grid");
    // A hand is not quite steady.
    drag(&mut h, b, b + vec2(2.0, -15.0));
    let up = volume_points(&h, track)[1];
    assert_eq!(up.0, before.0);
    assert!(up.1 > before.1 + 1.0, "{up:?}");
    // Dragged sideways, it goes on to the grid as before.
    let b = pos2(b.x, b.y - 15.0);
    drag(&mut h, b, b + vec2(-40.0, 0.0));
    let aside = volume_points(&h, track)[1].0;
    assert!(aside < before.0 && h.state().engine.session().snap_to_grid(aside) == aside, "{aside}");
}

#[test]
fn dragging_a_breakpoint_sideways_keeps_its_value() {
    let (mut h, track, [_, b], _) = breakpoints_over_a_clip("grabber");
    let lane = |h: &Harness<SoundApp>| {
        let (s, i) = (h.state().engine.session_arc(), h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap());
        lane_rect(&s, s.track(track).unwrap(), row(h, i), timeline(h))
    };
    let at = volume_points(&h, track)[1].0;
    // One is drawn where it is, and one lies below what the lane shows and is drawn at its bottom.
    for (db, y) in [(-40.0, b.y), (-100.0, lane(&h).max.y - 4.0)] {
        h.state_mut().engine.execute("automation.set_point", &json!({"track": track.0, "param": "volume", "at": at, "value": db})).unwrap();
        h.run_steps(2);
        // Not grabbed quite in its middle.
        let grab = pos2(b.x, y - 3.0);
        drag(&mut h, grab, grab + vec2(-40.0, 0.0));
        let (moved, value) = volume_points(&h, track)[1];
        assert!(moved < at, "{db} dB: it follows the pointer");
        assert_eq!(value, db);
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
    }
}

#[test]
fn a_breakpoint_below_what_the_lane_shows_follows_the_pointer_up_into_it() {
    let (mut h, track, [_, b], _) = breakpoints_over_a_clip("grabber");
    let (at, _) = volume_points(&h, track)[1];
    // A fader that is all the way down.
    h.state_mut().engine.execute("automation.set_point", &json!({"track": track.0, "param": "volume", "at": at, "value": -144.0})).unwrap();
    h.run_steps(2);
    let (s, i) = (h.state().engine.session_arc(), h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap());
    let t = s.track(track).unwrap();
    let lane = lane_rect(&s, t, row(&h, i), timeline(&h));
    let bottom = pos2(b.x, lane.max.y - 4.0);
    drag(&mut h, bottom, bottom + vec2(0.0, 20.0));
    assert_eq!(volume_points(&h, track)[1], (at, -144.0), "dragged further down, it stays as it is");
    drag(&mut h, bottom, pos2(b.x, lane.center().y));
    let (lo, hi) = super::automation::lane_range(t, &AutoParam::Volume);
    let (time, value) = volume_points(&h, track)[1];
    assert_eq!(time, at);
    assert!((value - (lo + hi) / 2.0).abs() < 1.0, "let go in the middle of the lane: {value} dB of {lo} to {hi}");
}

#[test]
fn alt_click_on_a_breakpoint_deletes_it() {
    for tool in ["smart", "grabber", "pencil"] {
        let (mut h, track, [_, b], clips) = breakpoints_over_a_clip(tool);
        let before = volume_points(&h, track);
        click_with(&mut h, b, egui::Modifiers::ALT);
        assert_eq!(volume_points(&h, track), before[..1], "{tool}");
        assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}");
    }
}

#[test]
fn alt_click_removes_a_negative_breakpoint_at_its_stored_position() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    let track = engine.session().track_by_name("Kick").unwrap().id;
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    engine.execute("track.view", &json!({"track": track.0, "view": "volume"})).unwrap();
    engine.session_mut().edit.zoom.samples_per_px = 100.0;
    engine.session_mut().edit.zoom.scroll = 0;
    engine
        .execute(concat!("automation.", "write_range"), &json!({"track": track.0, "param": "volume", "start": -1, "end": 10_000, "value": -40.0}))
        .unwrap();
    engine.execute("automation.set_point", &json!({"track": track.0, "param": "volume", "at": 0, "value": 0.0})).unwrap();

    let mut h = harness_with(engine);
    h.run_steps(2);
    let tl = timeline(&h);
    let session = h.state().engine.session_arc();
    let track_ref = session.track(track).unwrap();
    let row_index = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
    let lane = lane_rect(&session, track_ref, row(&h, row_index), tl);
    let param = AutoParam::Volume;
    let (lo, hi) = super::automation::lane_range(track_ref, &param);
    let value_fraction = (-40.0 - lo) / (hi - lo);
    let at = pos2(x_of(&session, tl, 0), lane.max.y - 4.0 - value_fraction * (lane.height() - 8.0));

    assert_eq!(super::automation::breakpoint_at(&session, tl, lane, track_ref, &param, at), Some(-1));
    click_with(&mut h, at, egui::Modifiers::ALT);

    let remaining = volume_points(&h, track);
    assert!(remaining.iter().all(|(at, _)| *at != -1), "the hit breakpoint at -1 is removed");
    assert!(remaining.iter().any(|(at, _)| *at == 0), "the distinct point at zero remains");
}

#[test]
fn alt_click_removes_a_recovery_anchor_beyond_max_position() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    let track = engine.session().track_by_name("Kick").unwrap().id;
    engine.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": "shuffle"})).unwrap();
    engine.execute("track.view", &json!({"track": track.0, "view": "volume"})).unwrap();
    engine.session_mut().edit.zoom.samples_per_px = 100.0;
    let max = soundcraft_time::MAX_POSITION;
    engine
        .execute(
            concat!("automation.", "write_range"),
            &json!({"track": track.0, "param": "volume", "start": max - 10_000, "end": max, "value": -40.0}),
        )
        .unwrap();
    engine.execute("automation.set_point", &json!({"track": track.0, "param": "volume", "at": max, "value": 10.0})).unwrap();

    let mut h = harness_with(engine);
    h.run_steps(2);
    let before = volume_points(&h, track);
    let anchor_at = max + 1;
    let anchor_value =
        before.iter().find(|(at, _)| *at == anchor_at).map(|(_, value)| *value).expect("write_range creates a recovery anchor beyond MAX_POSITION");
    assert!(before.iter().any(|(at, _)| *at == max), "a neighboring breakpoint exists at MAX_POSITION");

    let tl = timeline(&h);
    let samples_per_px = h.state().engine.session().edit.zoom.samples_per_px;
    let scroll = max - ((tl.width() - 80.0) as f64 * samples_per_px) as i64;
    h.state_mut().engine.execute("view.scroll", &json!({"to": scroll})).unwrap();
    h.run_steps(2);

    let session = h.state().engine.session_arc();
    let track_ref = session.track(track).unwrap();
    let row_index = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
    let lane = lane_rect(&session, track_ref, row(&h, row_index), timeline(&h));
    let param = AutoParam::Volume;
    let (lo, hi) = super::automation::lane_range(track_ref, &param);
    let value_fraction = (anchor_value - lo) / (hi - lo);
    let at = pos2(x_of(&session, timeline(&h), anchor_at), lane.max.y - 4.0 - value_fraction * (lane.height() - 8.0));

    assert_eq!(super::automation::breakpoint_at(&session, timeline(&h), lane, track_ref, &param, at), Some(anchor_at));
    click_with(&mut h, at, egui::Modifiers::ALT);

    let remaining = before.iter().copied().filter(|(at, _)| *at != anchor_at).collect::<Vec<_>>();
    assert_eq!(volume_points(&h, track), remaining, "only the clicked recovery anchor is removed");
}

#[test]
fn alt_click_on_the_last_possible_breakpoint_keeps_the_rest_of_the_lane() {
    let (mut h, track, [_, b], _) = breakpoints_over_a_clip("grabber");
    h.state_mut()
        .engine
        .execute("automation.set_point", &json!({"track": track.0, "param": "volume", "at": soundcraft_time::MAX_POSITION, "value": -40.0}))
        .unwrap();
    let before = volume_points(&h, track);
    let tl = timeline(&h);
    let samples_per_px = h.state().engine.session().edit.zoom.samples_per_px;
    let scroll = soundcraft_time::MAX_POSITION - ((tl.width() - 80.0) as f64 * samples_per_px) as i64;
    h.state_mut().engine.execute("view.scroll", &json!({"to": scroll})).unwrap();
    h.run_steps(2);
    let session = h.state().engine.session_arc();
    let at = pos2(x_of(&session, timeline(&h), soundcraft_time::MAX_POSITION), b.y);

    click_with(&mut h, at, egui::Modifiers::ALT);

    let remaining = before.iter().copied().filter(|(at, _)| *at != soundcraft_time::MAX_POSITION).collect::<Vec<_>>();
    assert_eq!(volume_points(&h, track), remaining);
}

/// Modifier clicks insert an undoable point with the existing tools; plain clicks leave the curve alone.
#[test]
fn command_click_adds_an_automation_point_without_changing_clips_and_undoes() {
    for tool in ["smart", "grabber", "selector"] {
        let (mut h, track, [a, b], clips) = breakpoints_over_a_clip(tool);
        let before = volume_points(&h, track);
        let s = h.state().engine.session_arc();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
        let lane = lane_rect(&s, s.track(track).unwrap(), row(&h, i), timeline(&h));
        let at = pos2((a.x + b.x) * 0.5, lane.center().y);
        let sample = sample_at(h.state().engine.session(), timeline(&h), at.x);

        click(&mut h, at);
        assert_eq!(volume_points(&h, track), before, "{tool}: a plain click adds no point");
        h.run_steps(30);
        fade_shot(&mut h, &format!("automation-command-{tool}-before"));
        click_with(&mut h, at, egui::Modifiers::COMMAND);
        let points = volume_points(&h, track);
        assert_eq!(points.len(), before.len() + 1, "{tool}: {points:?}");
        let point = points.iter().find(|(at, _)| *at == sample).expect("a point at the clicked sample");
        assert!((point.1 + 24.0).abs() < 0.01, "{tool}: the lane midpoint is -24 dB, above the -40 dB curve: {}", point.1);
        assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}: clips stay");
        h.run_steps(2);
        fade_shot(&mut h, &format!("automation-command-{tool}-after"));

        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(volume_points(&h, track), before, "{tool}: one undo removes only the new point");
        assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}: undo leaves clips alone");
    }
}

/// A modifier click adds a point while retaining an existing clip and range selection, including after undo.
#[test]
fn command_click_preserves_an_existing_edit_selection() {
    for tool in ["smart", "selector"] {
        let (mut h, track, [a, b], clips) = breakpoints_over_a_clip(tool);
        let s = h.state().engine.session_arc();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
        let lane = lane_rect(&s, s.track(track).unwrap(), row(&h, i), timeline(&h));
        let at = pos2((a.x + b.x) * 0.5, lane.min.y + lane.height() * 0.35);
        h.state_mut().engine.execute("edit.select", &json!({"clips": [clips[0].id.0]})).unwrap();
        h.run_steps(2);
        let before = h.state().engine.session().edit.clone();
        let points_before = volume_points(&h, track);
        assert!(!before.selection.is_empty());
        assert!(!before.selected_clips.is_empty());
        fade_shot(&mut h, &format!("automation-command-selection-{tool}-before"));

        click_with(&mut h, at, egui::Modifiers::COMMAND);
        assert_eq!(volume_points(&h, track).len(), points_before.len() + 1, "{tool}");
        let after = &h.state().engine.session().edit;
        assert_eq!(after.selection, before.selection, "{tool}: the range stays");
        assert_eq!(after.selected_clips, before.selected_clips, "{tool}: selected clips stay");
        assert_eq!(after.selected_tracks, before.selected_tracks, "{tool}: selected tracks stay");
        h.run_steps(2);
        fade_shot(&mut h, &format!("automation-command-selection-{tool}-after"));
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(volume_points(&h, track), points_before, "{tool}: one undo removes the point");
        assert_eq!(h.state().engine.session().edit.selection, before.selection, "{tool}: undo retains the range");
        assert_eq!(h.state().engine.session().edit.selected_clips, before.selected_clips, "{tool}: undo retains selected clips");

        h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
        drag(&mut h, at, at + vec2(50.0, 0.0));
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        let after_drag = &h.state().engine.session().edit;
        assert!(!after_drag.selection.is_empty(), "{tool}: a Command-drag still selects a range");
        assert_ne!(after_drag.selection, before.selection, "{tool}: drag selection changes once the gesture starts");
        assert_eq!(volume_points(&h, track), points_before, "{tool}: dragging adds no point");
        assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}: clips stay");
    }
}

/// Tracks that always paint volume automation also accept modifier clicks when their stored view is not automation.
#[test]
fn command_click_adds_to_fallback_volume_views() {
    for kind in [TrackKind::Master, TrackKind::Aux, TrackKind::Vca] {
        let mut engine = soundcraft_engine::Engine::default();
        let track = engine.session_mut().add_track(kind, soundcraft_model::ChannelFormat::Stereo, None);
        engine.execute("track.view", &json!({"track": track.0, "view": "waveform"})).unwrap();
        engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
        let mut h = harness_with(engine);
        let s = h.state().engine.session_arc();
        let lane = lane_rect(&s, s.track(track).unwrap(), row(&h, 0), timeline(&h));
        let at = pos2(lane.min.x + 100.0, lane.center().y);
        let sample = sample_at(&s, timeline(&h), at.x);
        fade_shot(&mut h, &format!("automation-command-fallback-{kind:?}-before"));
        click_with(&mut h, at, egui::Modifiers::COMMAND);
        let points = volume_points(&h, track);
        assert_eq!(points.len(), 1, "{kind:?}: status {}", h.state().ui.status);
        assert_eq!(points[0].0, sample, "{kind:?}");
        assert!((points[0].1 + 24.0).abs() < 0.01, "{kind:?}: {}", points[0].1);
        h.run_steps(2);
        fade_shot(&mut h, &format!("automation-command-fallback-{kind:?}-after"));
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert!(volume_points(&h, track).is_empty(), "{kind:?}: one undo removes the point");
    }
}

/// Command-click keeps an existing visible breakpoint as the hit target with every active tool.
#[test]
fn command_click_near_an_existing_breakpoint_does_not_insert_another_point() {
    for tool in ["smart", "grabber", "pencil", "selector", "trim", "scrubber", "zoom"] {
        let (mut h, track, [_, point], clips) = breakpoints_over_a_clip(tool);
        h.state_mut().engine.execute("edit.select", &json!({"clips": [clips[0].id.0]})).unwrap();
        h.run_steps(2);
        let before = volume_points(&h, track);
        let edit = h.state().engine.session().edit.clone();
        assert!(!edit.selection.is_empty());
        assert!(!edit.selected_clips.is_empty());
        // Inside the six-point hit target, but a different sample from the stored point.
        let near = point + vec2(3.0, 0.0);
        let sample = sample_at(h.state().engine.session(), timeline(&h), near.x);
        assert_ne!(sample, before[1].0);
        click_with(&mut h, near, egui::Modifiers::COMMAND);
        assert_eq!(volume_points(&h, track), before, "{tool}: the existing point wins over insertion");
        let after = &h.state().engine.session().edit;
        assert_eq!(after.tool, edit.tool, "{tool}: active tool stays");
        assert_eq!(after.selection, edit.selection, "{tool}: range selection stays");
        assert_eq!(after.selected_clips, edit.selected_clips, "{tool}: clip selection stays");
        assert_eq!(after.selected_tracks, edit.selected_tracks, "{tool}: track selection stays");
        assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "{tool}: clips stay");

        click_with(&mut h, near, egui::Modifiers::COMMAND | egui::Modifiers::ALT);
        assert_eq!(volume_points(&h, track), before[..1], "{tool}: Alt still deletes the existing point");
        h.state_mut().engine.execute("edit.undo", &json!({})).unwrap();
        assert_eq!(volume_points(&h, track), before, "{tool}: deletion remains undoable");
    }
}

/// Command advertises insertion over empty automation space, while a breakpoint keeps its grab cursor.
#[test]
fn command_hover_shows_insertion_only_away_from_existing_breakpoints() {
    let (mut h, track, [a, b], _) = breakpoints_over_a_clip("selector");
    let s = h.state().engine.session_arc();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == track.0).unwrap();
    let lane = lane_rect(&s, s.track(track).unwrap(), row(&h, i), timeline(&h));
    let at = pos2((a.x + b.x) * 0.5, lane.center().y);
    let points = volume_points(&h, track);

    h.hover_at(at);
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Text, "plain Selector hover stays unchanged");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
    h.hover_at(at);
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Crosshair, "Command shows the insertion gesture");
    h.run_steps(40);
    fade_shot(&mut h, "automation-command-hover-insertion");
    h.hover_at(b + vec2(3.0, 0.0));
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Grab, "the existing point stays the target");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.hover_at(at);
    h.step();
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::Text, "releasing Command restores the active tool cursor");
    assert_eq!(volume_points(&h, track), points, "hover adds no points");
}

/// The Command click shortcut does not turn a Selector drag beginning beside a point into a point move.
#[test]
fn command_drag_near_an_existing_breakpoint_retains_the_selector_gesture() {
    let (mut h, track, [_, point], clips) = breakpoints_over_a_clip("selector");
    let points = volume_points(&h, track);
    let before = h.state().engine.session().edit.clone();
    let near = point + vec2(3.0, 0.0);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::COMMAND));
    drag(&mut h, near, near + vec2(50.0, 0.0));
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    let after = &h.state().engine.session().edit;
    assert!(!after.selection.is_empty(), "a Command-drag still selects a range");
    assert_ne!(after.selection, before.selection, "the Selector gesture changes the range");
    assert_eq!(after.tool, before.tool, "the active tool stays selected");
    assert_eq!(volume_points(&h, track), points, "dragging the selection does not move or insert a point");
    assert_eq!(h.state().engine.session().track(track).unwrap().clips(), clips.as_slice(), "the clips stay");
}

const ALONE: ClipCut = ClipCut { left: false, right: false };

#[test]
fn butted_pair_shares_one_seam() {
    // 0..100 then 100..200: the first drops its right edge, the second draws the seam on its left.
    assert_eq!(clip_cut(0, 100, [(100, 200)]), ClipCut { left: false, right: true });
    assert_eq!(clip_cut(100, 200, [(0, 100)]), ClipCut { left: true, right: false });
}

#[test]
fn middle_clip_of_a_run_is_butted_on_both_sides() {
    let cut = clip_cut(100, 200, [(0, 100), (200, 300)]);
    assert_eq!(cut, ClipCut { left: true, right: true });
    let c = cut.corners();
    assert_eq!((c.nw, c.sw, c.ne, c.se), (0, 0, 0, 0));
}

#[test]
fn gap_overlap_and_lone_clips_keep_their_own_outline() {
    // First and last clips: nothing on the open side.
    assert_eq!(clip_cut(0, 100, []), ALONE);
    // A gap of one sample is not a cut.
    assert_eq!(clip_cut(101, 200, [(0, 100), (201, 300)]), ALONE);
    // Overlaps (crossfades, layers) keep both outlines.
    assert_eq!(clip_cut(90, 200, [(0, 100), (150, 300)]), ALONE);
    assert_eq!(clip_cut(0, 100, [(60, 160)]), ALONE);
    // A third clip lying across the cut hides it: no shared seam.
    assert_eq!(clip_cut(100, 200, [(0, 100), (50, 150)]), ALONE);
    // Empty clips share nothing, and are not neighbours either.
    assert_eq!(clip_cut(100, 100, [(0, 100), (100, 200)]), ALONE);
    assert_eq!(clip_cut(100, 200, [(100, 100)]), ALONE);
}

#[test]
fn sorted_playlists_find_the_same_cuts_without_a_scan() {
    let layouts: [&[(Samples, Samples)]; 8] = [
        &[(0, 100), (100, 100)],
        &[(0, 100), (100, 100), (200, 100)],
        &[(0, 100), (101, 99), (201, 99)],
        &[(0, 100), (90, 110), (150, 150)],
        &[(0, 100), (50, 100), (100, 100)],
        &[(0, 100), (100, 0), (100, 100)],
        &[(0, 1000), (100, 100), (200, 100)],
        &[(0, 100), (100, 50), (100, 100), (200, 100)],
    ];
    for spans in layouts {
        let clips: Vec<Clip> = spans.iter().zip(1..).map(|(&(start, len), id)| test_clip(id, start, len)).collect();
        let cut_of = clip_cuts(&clips);
        for c in &clips {
            assert_eq!(cut_of(c), clip_cut_in(&clips, c), "{spans:?}, clip at {}", c.start);
        }
    }
    // Not vacuous: the middle clip of a run is butted on both sides.
    let run: Vec<Clip> = (0..3).map(|i| test_clip(i + 1, i as Samples * 100, 100)).collect();
    assert_eq!(clip_cuts(&run)(&run[1]), ClipCut { left: true, right: true });
}

#[test]
fn only_butted_sides_lose_their_round_corners() {
    let round = ALONE.corners();
    assert_eq!((round.nw, round.sw, round.ne, round.se), (2, 2, 2, 2));
    let first = ClipCut { left: false, right: true }.corners();
    assert_eq!((first.nw, first.sw, first.ne, first.se), (2, 2, 0, 0));
    let second = ClipCut { left: true, right: false }.corners();
    assert_eq!((second.nw, second.sw, second.ne, second.se), (0, 0, 2, 2));
}

#[test]
fn name_pill_is_as_wide_as_its_text_and_cut_cleanly_on_short_clips() {
    // Room to spare: the text plus its padding on both sides.
    assert_eq!(name_pill_width(200.0, 50.0), Some(50.0 + 2.0 * PILL_PAD));
    // A short clip caps the pill at the room it leaves; the text is then cut at the pill's edge.
    assert_eq!(name_pill_width(30.0, 80.0), Some(30.0));
    assert_eq!(name_pill_width(PILL_MIN_WIDTH, 80.0), Some(PILL_MIN_WIDTH));
    // Too narrow to show anything useful, or nonsense numbers: no pill.
    assert_eq!(name_pill_width(PILL_MIN_WIDTH - 0.1, 80.0), None);
    assert_eq!(name_pill_width(-5.0, 80.0), None);
    assert_eq!(name_pill_width(f32::NAN, 80.0), None);
    // A bogus text width never makes a negative or NaN pill.
    assert_eq!(name_pill_width(100.0, f32::NAN), Some(2.0 * PILL_PAD));
    assert_eq!(name_pill_width(100.0, -40.0), Some(2.0 * PILL_PAD));
}

/// The gain pill, the time label and the FX pill share a clip's bottom row: on a clip with room
/// for the gain and FX pills but not the whole time label too, the label is cut short before the
/// FX pill instead of running under it.
#[test]
fn the_time_label_is_cut_before_the_fx_pill_beside_the_gain_pill() {
    use super::clips::bottom_row;
    let lane = Rect::from_min_max(pos2(0.0, 0.0), pos2(1000.0, 80.0));
    let clip = |w: f32| Rect::from_min_max(pos2(100.0, 1.0), pos2(100.0 + w, 79.0));
    let gain = Rect::from_min_max(pos2(102.0, 66.0), pos2(152.0, 78.0));
    let fx = vec2(18.0, 13.0);
    // About as wide as a timecode label in 9 pt.
    let time_w = 60.0;

    let row = bottom_row(clip(110.0), lane, Some(gain), Some(fx));
    let f = row.fx.expect("room for the gain and FX pills");
    let (x, right) = row.time.expect("room for some of the time label");
    assert!(x + time_w > f.min.x, "set-up: the whole label would reach the FX pill");
    assert!(gain.max.x <= f.min.x, "the FX pill keeps off the gain pill");
    assert!(gain.max.x < x, "the label starts past the gain pill");
    assert!(right <= f.min.x, "the label is cut before the FX pill ({right} vs {})", f.min.x);

    // With no room left between the two pills, the label is left out.
    let row = bottom_row(clip(80.0), lane, Some(gain), Some(fx));
    let f = row.fx.expect("the FX pill still fits");
    assert!(row.time.is_none_or(|(x, right)| x < right && right <= f.min.x));
    // Too narrow for the FX pill beside the gain pill: the FX pill goes and the label runs to the clip's end.
    let row = bottom_row(clip(60.0), lane, Some(gain), Some(fx));
    assert!(row.fx.is_none());
    assert!(row.time.is_some_and(|(_, right)| right >= clip(60.0).max.x - 1.0));
    // No FX on the clip: the label is not cut for one.
    let wide = bottom_row(clip(110.0), lane, Some(gain), None);
    assert!(wide.time.is_some_and(|(_, right)| right >= clip(110.0).max.x - 1.0));
}

#[test]
fn marks_list_the_rating_and_the_lock() {
    let mut clip = test_clip(1, 0, 100);
    assert_eq!(clip_marks(&clip, true), "");
    clip.rating = 3;
    assert_eq!(clip_marks(&clip, true), "★★★");
    assert_eq!(clip_marks(&clip, false), "");
    clip.edit_locked = true;
    assert_eq!(clip_marks(&clip, true), "★★★ 🔒");
    assert_eq!(clip_marks(&clip, false), "🔒");
    clip.rating = 200;
    assert_eq!(clip_marks(&clip, true), "★★★★★ 🔒");
}

#[test]
fn the_clip_name_is_a_pill_over_the_waveform_not_a_bar() {
    for show_name in [true, false] {
        let mut h = smart_demo();
        h.state_mut().engine.execute("view.clip_name", &json!({"value": show_name})).unwrap();
        h.step();
        let tl = timeline(&h);
        let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
        let s = h.state().engine.session();
        let (xs, xe) = (x_of(s, tl, clip.start), x_of(s, tl, clip.end()));
        let clip_rect = Rect::from_min_max(pos2(xs, lane.min.y), pos2(xe, lane.max.y));
        let shapes = &h.output().shapes;
        let pills: Vec<Rect> = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                // The pills along the clip's top: the gain value and FX mark sit on pills at its bottom.
                Shape::Rect(r) if r.fill == PILL_BG && clip_rect.contains_rect(r.rect) && r.rect.min.y < clip_rect.center().y => Some(r.rect),
                _ => None,
            })
            .collect();
        if !show_name {
            assert!(pills.is_empty(), "names are off");
            continue;
        }
        assert_eq!(pills.len(), 1, "one pill per clip");
        let pill = pills[0];
        // At the top-left, 1 pt inside the outline, as wide as its text plus padding: far from a full-width bar.
        assert_eq!(pill.min, pos2(xs + PILL_INSET, lane.min.y + 1.0 + PILL_INSET));
        assert_eq!(pill.height(), PILL_HEIGHT);
        let text_w = shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                Shape::Text(t) if t.galley.text() == clip.name && pill.contains(t.pos) => Some(t.galley.size().x),
                _ => None,
            })
            .expect("the name is drawn on the pill");
        assert_eq!(pill.width(), text_w + 2.0 * PILL_PAD);
        assert!(pill.width() < clip_rect.width() * 0.5);
    }
}

#[test]
fn the_rating_stars_follow_the_rating_switch_whatever_the_name_switch_says() {
    for (show_name, show_rating) in [(false, true), (true, true), (true, false), (false, false)] {
        let mut h = smart_demo();
        for (cmd, on) in [("view.clip_name", show_name), ("view.clip_rating", show_rating)] {
            h.state_mut().engine.execute(cmd, &json!({"value": on})).unwrap();
        }
        h.state_mut().engine.session_mut().tracks.iter_mut().flat_map(|t| &mut t.playlists).flat_map(|p| &mut p.clips).for_each(|c| c.rating = 3);
        h.step();
        let stars = h.output().shapes.iter().filter(|c| matches!(&c.shape, Shape::Text(t) if t.galley.text() == "★★★")).count();
        assert_eq!(stars > 0, show_rating, "names {show_name}, rating {show_rating}: {stars} rated clips drew their stars");
    }
}

#[test]
fn collapsed_folder_previews_keep_separate_tracks_visible_and_accessible() {
    use egui::accesskit::Action;
    use egui_kittest::kittest::NodeT;
    use soundcraft_model::{ChannelFormat, Playlist};

    let mut session = Session::default();
    let channel = ChannelFormat::Mono;
    let parent = session.add_track(TrackKind::Folder, channel, Some("Parent"));
    let nested = session.add_track(TrackKind::Folder, channel, Some("Nested"));
    let empty = session.add_track(TrackKind::Folder, channel, Some("Empty"));
    let offscreen = session.add_track(TrackKind::Folder, channel, Some("Offscreen"));
    for folder in [parent, nested, empty] {
        session.track_mut(folder).unwrap().folder_open = true;
    }
    session.track_mut(offscreen).unwrap().folder_open = false;
    let first = session.add_track(TrackKind::Audio, channel, Some("Direct"));
    let deep = session.add_track(TrackKind::Audio, channel, Some("Nested audio"));
    let last = session.add_track(TrackKind::Audio, channel, Some("Other direct"));
    let extra = session.add_track(TrackKind::Audio, channel, Some("Fourth member"));
    let beyond = session.add_track(TrackKind::Audio, channel, Some("Beyond view"));
    let outside = session.add_track(TrackKind::Audio, channel, Some("Outside"));
    for (child, folder) in [(nested, parent), (first, parent), (deep, nested), (last, parent), (extra, parent), (beyond, offscreen)] {
        session.track_mut(child).unwrap().folder = Some(folder);
    }
    // The header is as wide as the deepest nested track shown needs, so these keep the timeline in place while the others fold.
    let mut inner = None;
    for name in ["Open", "Open inside", "Open innermost"] {
        let folder = session.add_track(TrackKind::Folder, channel, Some(name));
        let track = session.track_mut(folder).unwrap();
        (track.folder, track.folder_open) = (inner, true);
        inner = Some(folder);
    }
    let colors = [[177, 23, 111], [22, 137, 191], [184, 141, 31], [125, 51, 187]];
    for (track, color) in [first, deep, last, extra].into_iter().zip(colors) {
        session.track_mut(track).unwrap().color = color;
    }
    session.edit.main_counter = TimeFormat::Samples;
    session.edit.zoom.scroll = 10_000;
    session.edit.zoom.samples_per_px = 100.0;
    let mut h = harness_with(soundcraft_engine::Engine::new(session));
    let tl = timeline(&h);
    let right = sample_at(h.state().engine.session(), tl, tl.max.x);
    assert!(right > 85_000);

    let s = h.state_mut().engine.session_mut();
    for (track, start, len) in [
        (first, 5_000, 20_000),
        (first, 20_000, 13_000),
        (deep, 18_000, 8_000),
        (extra, 65_000, 6_000),
        (last, right - 8_000, 16_000),
        (outside, 65_000, 7_000),
        (last, right + 30_000, 4_000),
        (beyond, right + 30_000, 4_000),
    ] {
        let clip = test_clip(s.new_clip_id().0, start, len);
        s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(clip);
    }
    let mut alt = Playlist::new("Alternate");
    alt.clips.push(test_clip(s.new_clip_id().0, 28_000, 6_000));
    s.track_mut(deep).unwrap().playlists.push(alt);
    h.state_mut().run("edit.tool", json!({"tool": "grabber"})).unwrap();
    h.run_steps(2);

    let folder_row = |h: &Harness<SoundApp>, id: TrackId| rect(h.state().edit_layout.rows.iter().find(|(track, _)| *track == id.0).unwrap().1);
    let toggle = |h: &mut Harness<SoundApp>, id| {
        let name = h.state().engine.session().track(id).unwrap().name.clone();
        let point = folder_button(h, &name).rect().center();
        click(h, point);
        h.run_steps(2);
    };
    let blocks = |h: &Harness<SoundApp>, id| -> Vec<(Color32, Rect)> {
        let row = folder_row(h, id);
        let lane = lane_rect(h.state().engine.session(), h.state().engine.session().track(id).unwrap(), row, tl);
        let fills = colors.map(crate::theme::rgb);
        let mut spans: Vec<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Rect(r) if fills.contains(&r.fill) && lane.contains(r.rect.center()) => Some((r.fill, r.rect)),
                _ => None,
            })
            .collect();
        spans.sort_by(|(_, a), (_, b)| a.min.y.total_cmp(&b.min.y));
        spans
    };
    let x = |h: &Harness<SoundApp>, at| x_of(h.state().engine.session(), tl, at);

    let assert_preview = |h: &Harness<SoundApp>, name: &str, expected: &str| {
        let label = format!("{name} clip preview");
        let preview = h.get_by_role_and_label(Role::Image, &label);
        let node = preview.accesskit_node();
        assert_eq!(node.description().as_deref(), Some(expected), "{label}");
        assert!(!node.data().supports_action(Action::Focus), "{label} cannot take focus");
        assert!(!node.data().supports_action(Action::Click), "{label} cannot be clicked through accessibility");
        assert_eq!(preview.children().count(), 0, "{label} is one graphic for the lane");
    };
    let times = |h: &Harness<SoundApp>, rows: &[(&str, Samples, Samples)]| {
        let s = h.state().engine.session();
        let names = rows
            .iter()
            .map(|&(name, start, end)| {
                let start = s.format_position(start, TimeFormat::Samples);
                let end = s.format_position(end, TimeFormat::Samples);
                format!("{name}: From {start} to {end}.")
            })
            .collect::<Vec<_>>()
            .join("\n");
        format!("Collapsed folder. Clips play at these times. {names}")
    };

    let assert_marker = |h: &Harness<SoundApp>, id, expected| {
        let row = folder_row(h, id);
        let lane = lane_rect(h.state().engine.session(), h.state().engine.session().track(id).unwrap(), row, tl);
        let markers: Vec<_> = h
            .output()
            .shapes
            .iter()
            .filter_map(|shape| {
                let Shape::Text(text) = &shape.shape else { return None };
                let digits = text.galley.text().strip_prefix('+')?;
                if digits.is_empty() || !digits.bytes().all(|digit| digit.is_ascii_digit()) {
                    return None;
                }
                let glyphs = text.visual_bounding_rect();
                row.contains(glyphs.center()).then_some((text.galley.text(), glyphs, shape.clip_rect))
            })
            .collect();
        if let Some(expected) = expected {
            let [(label, glyphs, clip)] = markers.as_slice() else { panic!("expected one folder overflow marker: {markers:?}") };
            assert_eq!(*label, expected);
            assert!(row.intersect(*clip).contains_rect(*glyphs));
            assert!(glyphs.right() < row.left() + 114.0, "the count must fit in the track header");
            let badge = h
                .output()
                .shapes
                .iter()
                .find_map(|shape| {
                    let Shape::Rect(rect) = &shape.shape else { return None };
                    (rect.fill == Tokens::current().counter_bg && rect.rect.contains_rect(*glyphs)).then_some(rect.rect.intersect(shape.clip_rect))
                })
                .expect("the count has a painted background");
            assert!(badge.right() < lane.left(), "badge {badge:?} must be disjoint from lane {lane:?}");
        } else {
            assert!(markers.is_empty(), "{markers:?}");
        }
    };

    let assert_blocks = |h: &Harness<SoundApp>, id, expected: &[(usize, Samples, Samples)]| {
        let painted = blocks(h, id);
        assert_eq!(painted.len(), expected.len());
        for ((fill, rect), &(color, start, end)) in painted.iter().zip(expected) {
            assert_eq!(*fill, crate::theme::rgb(colors[color]));
            let end_x = if end == right { tl.max.x } else { x(h, end) };
            assert_eq!((rect.min.x, rect.max.x), (x(h, start), end_x));
        }
        assert!(
            painted
                .windows(2)
                .all(|rows| rows[0].1.max.y < rows[1].1.min.y || (rows[0].1.top() == rows[1].1.top() && rows[0].1.right() < rows[1].1.left()))
        );
    };

    assert!(blocks(&h, parent).is_empty());
    assert_preview(&h, "Parent", "Expanded folder. Clips are shown on their tracks.");
    // Engine::new normalizes folder blocks. The collapsed preview follows the open lane order.
    let member_order: Vec<_> = row_ids(&h).into_iter().filter(|id| [deep, first, last, extra].contains(id)).collect();
    assert_eq!(member_order, [deep, first, last, extra]);
    toggle(&mut h, nested);
    let nested_preview = [(1, 18_000, 26_000)];
    assert_blocks(&h, nested, &nested_preview);
    assert!(!row_ids(&h).contains(&deep));
    assert_preview(&h, "Nested", &times(&h, &[("Nested audio", 18_000, 26_000)]));
    toggle(&mut h, parent);
    let parent_preview = [(1, 18_000, 26_000), (0, 10_000, 33_000), (2, right - 8_000, right), (3, 65_000, 71_000)];
    let parent_names =
        [("Nested audio", 18_000, 26_000), ("Direct", 10_000, 33_000), ("Other direct", right - 8_000, right), ("Fourth member", 65_000, 71_000)];
    assert_blocks(&h, parent, &parent_preview);
    assert_preview(&h, "Parent", &times(&h, &parent_names));
    assert_marker(&h, parent, None);
    assert!(h.query_by_role_and_label(Role::Image, "Nested clip preview").is_none());
    assert!(h.query_by_role_and_label(Role::Image, "Outside clip preview").is_none());
    assert!(row_ids(&h).contains(&outside));
    assert!(!row_ids(&h).contains(&nested));
    toggle(&mut h, empty);
    assert!(blocks(&h, empty).is_empty());
    assert_preview(&h, "Empty", "Collapsed folder. No clips on the active playlists.");
    assert_preview(&h, "Offscreen", "Collapsed folder. No clips in view. Beyond view: None");

    h.state_mut().run("track.height", json!({"tracks": [parent.0], "height": 16.0})).unwrap();
    h.run_steps(2);
    // A short folder fits only the first three rows. The fourth is named and counted separately.
    assert_blocks(&h, parent, &parent_preview[..3]);
    assert_preview(&h, "Parent", &format!("{}\nPreview rows not shown (1): Fourth member.", times(&h, &parent_names[..3])));
    assert_marker(&h, parent, Some("+1"));

    // The compact middle row reaches across the location where the old lane badge painted.
    let s = h.state_mut().engine.session_mut();
    let middle_start = right - 900;
    let middle_end = right - 400;
    let middle = test_clip(s.new_clip_id().0, middle_start, middle_end - middle_start);
    let middle_id = middle.id;
    s.track_mut(first).unwrap().playlist_mut().unwrap().clips.push(middle);
    h.run_steps(2);
    assert_blocks(&h, parent, &[parent_preview[0], parent_preview[1], (0, middle_start, middle_end), parent_preview[2]]);
    assert_marker(&h, parent, Some("+1"));

    let row = folder_row(&h, parent);
    click(&mut h, pos2(row.left() + 64.0, row.top() + 8.0));
    assert!(h.state().engine.session().edit.selected_tracks.contains(&parent));
    click(&mut h, pos2(row.left() + 119.5, row.top() + 8.0));
    assert!(h.query_by_label("Duplicate...").is_none(), "a folder has no Playlists button");
    let ordinary = folder_row(&h, outside);
    click(&mut h, pos2(ordinary.left() + 119.5, ordinary.top() + 8.0));
    assert!(h.query_by_label("Duplicate...").is_some(), "an ordinary track keeps its Playlists button");
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.state_mut().engine.session_mut().track_mut(first).unwrap().playlist_mut().unwrap().clips.retain(|clip| clip.id != middle_id);
    h.run_steps(2);

    let point = blocks(&h, parent)[1].1.center();
    click(&mut h, point);
    assert!(h.state().engine.session().edit.selected_clips.is_empty(), "a preview is not a selectable clip");

    // The narrow view intersects only the fourth member, whose row does not fit.
    let zoom = &mut h.state_mut().engine.session_mut().edit.zoom;
    let original_zoom = (zoom.scroll, zoom.samples_per_px);
    (zoom.scroll, zoom.samples_per_px) = (60_000, 8.0);
    h.run_steps(2);
    assert!(blocks(&h, parent).is_empty());
    assert_preview(
        &h,
        "Parent",
        "Collapsed folder. Clips in view are on hidden preview rows. Nested audio: None\nDirect: None\nOther direct: None\nPreview rows not shown (1): Fourth member.",
    );
    assert_marker(&h, parent, Some("+1"));

    // Both omitted rows count even when neither has a clip in the horizontal view.
    let session = h.state_mut().engine.session_mut();
    let fifth = session.add_track(TrackKind::Audio, channel, Some("Fifth member"));
    let far_clip = test_clip(session.new_clip_id().0, right + 40_000, 4_000);
    let track = session.track_mut(fifth).unwrap();
    track.folder = Some(parent);
    track.playlist_mut().unwrap().clips.push(far_clip);
    session.edit.zoom.scroll = 40_000;
    h.run_steps(2);
    assert!(blocks(&h, parent).is_empty());
    assert_preview(
        &h,
        "Parent",
        "Collapsed folder. No clips in view. Nested audio: None\nDirect: None\nOther direct: None\nPreview rows not shown (2): Fourth member, Fifth member.",
    );
    assert_marker(&h, parent, Some("+2"));

    let zoom = &mut h.state_mut().engine.session_mut().edit.zoom;
    (zoom.scroll, zoom.samples_per_px) = original_zoom;

    toggle(&mut h, parent);
    assert!(blocks(&h, parent).is_empty());
    assert_marker(&h, parent, None);
    assert_blocks(&h, nested, &nested_preview);
    toggle(&mut h, nested);
    assert!(row_ids(&h).contains(&deep));
    assert_preview(&h, "Nested", "Expanded folder. Clips are shown on their tracks.");
    assert_eq!(h.state().engine.session().track(deep).unwrap().clips()[0].range(), Range::new(18_000, 26_000));
}

#[test]
fn alternate_playlist_lanes_draw_only_the_clips_on_screen() {
    let mut h = harness(1);
    let tl = timeline(&h);
    let s = h.state().engine.session();
    let (view, color) = (Range::new(sample_at(s, tl, tl.min.x), sample_at(s, tl, tl.max.x)), s.tracks[0].color);
    let len = (view.end - view.start) / 20;
    // One clip well inside the view, one running past its right edge, two far beyond it.
    let starts = [view.start + 4 * len, view.end - len / 2, view.end + 20 * len, view.end + 2_000 * len];
    let s = h.state_mut().engine.session_mut();
    let mut alt = soundcraft_model::Playlist::new("alt");
    alt.clips = starts.iter().map(|&at| test_clip(s.new_clip_id().0, at, len)).collect();
    let track = s.tracks.first_mut().unwrap();
    (track.view, track.active_playlist) = ("playlists".into(), 0);
    track.playlists.push(alt);
    h.run_steps(3);
    // The main playlist is empty: every clip body in the track's rows belongs to the alternate lane.
    let bodies: Vec<Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Rect(r) if r.fill == clip_colors(color, false).0 => Some(r.rect),
            _ => None,
        })
        .collect();
    assert_eq!(bodies.len(), 2, "only the two clips that show are drawn: {bodies:?}");
    assert!(bodies.iter().all(|r| r.max.x > tl.min.x && r.min.x < tl.max.x), "{bodies:?} are not all on screen");
}

fn test_clip(id: u64, start: Samples, len: Samples) -> Clip {
    Clip::audio(ClipId(id), "c", soundcraft_model::SourceId(0), 0, start, len)
}

#[test]
fn cut_is_found_among_the_playlist_neighbours() {
    // Selection never enters: it recolours the body, so a selected clip gets the same edges as any other.
    let clips = [test_clip(1, 0, 100), test_clip(2, 100, 100), test_clip(3, 200, 100), test_clip(4, 400, 50)];
    let cuts: Vec<ClipCut> = clips.iter().map(|c| clip_cut_in(&clips, c)).collect();
    assert_eq!(cuts, [ClipCut { left: false, right: true }, ClipCut { left: true, right: true }, ClipCut { left: true, right: false }, ALONE]);
}

#[test]
fn cut_does_not_depend_on_the_playlist_order() {
    // Bring to Front / Send to Back reorder a playlist (its order is the stacking order): the seam stays.
    let (a, b) = (test_clip(1, 0, 100), test_clip(2, 100, 100));
    let reordered = [b.clone(), a.clone()];
    assert_eq!(clip_cut_in(&reordered, &a), ClipCut { left: false, right: true });
    assert_eq!(clip_cut_in(&reordered, &b), ClipCut { left: true, right: false });
    let run = [test_clip(3, 200, 100), test_clip(1, 0, 100), test_clip(2, 100, 100)];
    let cuts: Vec<ClipCut> = run.iter().map(|c| clip_cut_in(&run, c)).collect();
    assert_eq!(cuts, [ClipCut { left: true, right: false }, ClipCut { left: false, right: true }, ClipCut { left: true, right: true }]);
}

#[test]
fn layered_clips_share_a_seam_only_where_they_really_meet() {
    // A short clip inside a long one does not hide the seam between the long clip and the next.
    let clips = [test_clip(1, 0, 100), test_clip(2, 10, 10), test_clip(3, 100, 100)];
    assert_eq!(clip_cut_in(&clips, &clips[2]), ClipCut { left: true, right: false });
    assert_eq!(clip_cut_in(&clips, &clips[0]), ClipCut { left: false, right: true });
    assert_eq!(clip_cut_in(&clips, &clips[1]), ALONE);
    // Two clips on one start, and a lone clip.
    let same = [test_clip(1, 0, 100), test_clip(2, 0, 100), test_clip(3, 300, 100)];
    assert_eq!(clip_cut_in(&same, &same[1]), ALONE);
    assert_eq!(clip_cut_in(&same, &same[2]), ALONE);
    assert_eq!(clip_cut_in::<Clip>(&[], &test_clip(9, 0, 100)), ALONE);
}

#[test]
fn marks_pill_is_hidden_when_the_clip_is_too_narrow_for_it() {
    // A 60 pt clip from x=100 (pills start at 102) holds a 30 pt pill at its right end.
    assert_eq!(marks_pill_left(102.0, 160.0, 30.0), Some(128.0));
    // Exactly full: the pill's left edge meets the leftmost x.
    assert_eq!(marks_pill_left(102.0, 134.0, 30.0), Some(102.0));
    // Any narrower and it would veil the clip: hidden.
    assert_eq!(marks_pill_left(102.0, 133.0, 30.0), None);
    assert_eq!(marks_pill_left(102.0, f32::NAN, 30.0), None);
}

#[test]
fn an_overlapping_clip_covers_the_pill_of_the_clip_below() {
    let mut h = smart_demo();
    h.step();
    let tl = timeline(&h);
    let (below, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 100.0);
    // A copy on top (last in the playlist), starting at the same place.
    let s = h.state_mut().engine.session_mut();
    let (track, _) = s.find_clip(below.id).unwrap();
    let id = s.new_clip_id();
    let top = Clip { id, name: "Top".into(), ..below.clone() };
    s.track_mut(track).unwrap().playlist_mut().unwrap().clips.push(top);
    h.step();
    h.step();
    let s = h.state().engine.session();
    let at = pos2(x_of(s, tl, below.start) + PILL_INSET, lane.min.y + 1.0 + PILL_INSET);
    let shapes = &h.output().shapes;
    let pills: Vec<(usize, Rect)> = shapes
        .iter()
        .enumerate()
        .filter_map(|(i, shape)| match &shape.shape {
            Shape::Rect(r) if r.fill == PILL_BG && r.rect.min == at => Some((i, r.rect)),
            _ => None,
        })
        .collect();
    assert_eq!(pills.len(), 2, "both clips draw a pill at the same spot");
    let ((lower, pill), (upper, _)) = (pills[0], pills[1]);
    assert!(
        shapes[lower + 1..upper].iter().any(|shape| matches!(&shape.shape, Shape::Rect(r) if r.fill != PILL_BG && r.rect.contains_rect(pill))),
        "the top clip's body is painted between the two pills, so it hides the lower pill"
    );
}

#[test]
fn selection_markers_are_blue_or_red_when_a_track_is_armed() {
    for t in [Tokens::DARK, Tokens::LIGHT] {
        let (blue, red) = (selection_marker_colour(&t, false), selection_marker_colour(&t, true));
        assert!(blue.b() > blue.r() && blue.b() > blue.g(), "{blue:?} is not blue");
        assert!(red.r() > red.g() && red.r() > red.b(), "{red:?} is not red");
    }
}

type Piece = (Color32, Vec<egui::Pos2>);

/// The filled pieces of `shapes`, as (fill, points).
fn fills(shapes: &[Shape]) -> Vec<Piece> {
    let filled = |s: &Shape| match s {
        Shape::Path(p) if p.fill != Color32::TRANSPARENT => Some((p.fill, p.points.clone())),
        _ => None,
    };
    shapes.iter().filter_map(filled).collect()
}

/// The outlines of `shapes`: closed, unfilled paths, as (stroke colour, width, points).
fn outlines(shapes: &[Shape]) -> Vec<(egui::epaint::ColorMode, f32, Vec<egui::Pos2>)> {
    let outline = |s: &Shape| match s {
        Shape::Path(p) if p.closed && p.fill == Color32::TRANSPARENT => Some((p.stroke.color.clone(), p.stroke.width, p.points.clone())),
        _ => None,
    };
    shapes.iter().filter_map(outline).collect()
}

/// Leftmost and rightmost x, and topmost and bottommost y, of some pieces.
fn extent(pieces: &[Piece]) -> (f32, f32, f32, f32) {
    let pts = || pieces.iter().flat_map(|(_, p)| p.iter());
    let fold = |f: fn(f32, f32) -> f32, init: f32, get: fn(&egui::Pos2) -> f32| pts().map(get).fold(init, f);
    (fold(f32::min, f32::MAX, |p| p.x), fold(f32::max, f32::MIN, |p| p.x), fold(f32::min, f32::MAX, |p| p.y), fold(f32::max, f32::MIN, |p| p.y))
}

#[test]
fn a_range_gets_the_left_half_of_the_arrow_at_its_start_and_the_right_half_at_its_end() {
    let row = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 17.0));
    let range = selection_markers(100.0, 200.0, row, Color32::BLUE, Color32::BLACK);
    let pieces = fills(&range);
    assert_eq!(pieces.len(), 4, "a bar and a wing for each end");
    // Left half: cut edge on the start, ten pixels of bar and wing out to its left, row-high.
    assert_eq!(extent(&pieces[..2]), (90.0, 100.0, 0.5, 16.5));
    // Right half: cut edge on the end, wing out to its right.
    assert_eq!(extent(&pieces[2..]), (200.0, 210.0, 0.5, 16.5));
    // The wing starts at mid-height and its slope ends at the foot of the cut edge: nothing below it.
    assert_eq!(pieces[1].1, vec![pos2(90.0, 8.5), pos2(100.0, 8.5), pos2(100.0, 16.5)]);
    // Each half is outlined on its own, thin and dark, cut edge included.
    let lines = outlines(&range);
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().all(|(c, w, pts)| *c == egui::epaint::ColorMode::Solid(Color32::BLACK) && *w == 1.0 && pts.len() == 5));
}

#[test]
fn an_empty_selection_joins_the_halves_into_the_whole_arrow() {
    let row = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 17.0));
    let point = selection_markers(150.0, 150.0, row, Color32::BLUE, Color32::BLACK);
    let pieces = fills(&point);
    assert_eq!(pieces.len(), 2, "a shaft and a head, with no seam");
    assert_eq!(extent(&pieces), (140.0, 160.0, 0.5, 16.5), "centred on 150");
    assert_eq!(pieces[0].1, vec![pos2(146.0, 0.5), pos2(154.0, 0.5), pos2(154.0, 8.5), pos2(146.0, 8.5)]);
    assert_eq!(pieces[1].1, vec![pos2(140.0, 8.5), pos2(160.0, 8.5), pos2(150.0, 16.5)], "tip on the position");
    // One outline, built only from the corners of the two halves, nothing along the cut axis.
    let lines = outlines(&point);
    assert_eq!(lines.len(), 1);
    let (left, right) = (arrow_half(150.0, row, -1.0), arrow_half(150.0, row, 1.0));
    assert_eq!(lines[0].2.len(), 7);
    assert!(lines[0].2.iter().all(|p| left.contains(p) || right.contains(p)));
    assert!(lines[0].2.windows(2).all(|w| !(w[0].x == 150.0 && w[1].x == 150.0)));
    // The halves are mirror images across the cut axis, so they always fit together.
    for (l, r) in left.iter().zip(&right) {
        assert_eq!((300.0 - l.x, l.y), (r.x, r.y));
    }
}

/// Everything `draw_rulers` paints for a selection, with the clip rectangle of each shape. The
/// timeline starts at x 100 and the view at sample `scroll`. Rulers are Bars|Beats (row y 3..20)
/// over Min:Secs (row y 20..37); `main` picks which carries the markers.
fn ruler_shapes(selection: Range, scroll: Samples, armed: bool, main: TimeFormat) -> Vec<egui::epaint::ClippedShape> {
    let _palette = crate::theme::lock_test_palette();
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 1})).unwrap();
    let session = engine.session_mut();
    session.edit.selection = selection;
    session.edit.zoom.scroll = scroll;
    session.edit.zoom.samples_per_px = 1_000.0;
    session.edit.main_counter = main;
    session.tracks[0].mixer.record_arm = armed;
    let mut app = SoundApp::new(engine, None, crate::Services::default());
    let tl = Rect::from_min_max(pos2(100.0, 100.0), pos2(900.0, 500.0));
    let rulers_rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(900.0, 100.0));
    let rulers = ["bars_beats".to_string(), "min_secs".to_string()];
    let ctx = egui::Context::default();
    crate::fonts::install(&ctx, true);
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| draw_rulers(&mut app, ui, rulers_rect, tl, &rulers));
    output.textures_delta.clear();
    output.shapes
}

/// The marker pieces (accent or record fill) and the number of dark outlines `draw_rulers`
/// paints for a selection, with the view at the start of the session.
fn ruler_markers(selection: Range, armed: bool, main: TimeFormat) -> (Vec<Piece>, usize) {
    let t = Tokens::current();
    let shapes: Vec<Shape> = ruler_shapes(selection, 0, armed, main).into_iter().map(|s| s.shape).collect();
    let dark = outlines(&shapes).iter().filter(|(c, w, _)| *c == egui::epaint::ColorMode::Solid(t.text_dark) && *w == 1.0).count();
    (fills(&shapes).into_iter().filter(|(c, _)| *c == t.accent || *c == t.rec).collect(), dark)
}

#[test]
fn rulers_mark_a_range_and_a_point_in_the_main_ruler_and_red_when_armed() {
    let _palette = crate::theme::lock_test_palette();
    let t = Tokens::current();
    for armed in [false, true] {
        let colour = if armed { t.rec } else { t.accent };
        // 30_000..60_000 samples at 1_000 samples/px: x 130 and 160, in the Min:Secs row (y 20..37).
        let (range, dark) = ruler_markers(Range::new(30_000, 60_000), armed, TimeFormat::MinSecs);
        assert_eq!(range.len(), 4, "a bar and a wing for each end");
        assert!(range.iter().all(|(c, _)| *c == colour), "{range:?}");
        assert_eq!(extent(&range[..2]), (120.0, 130.0, 20.5, 36.5), "the start, cut edge on 130");
        assert_eq!(extent(&range[2..]), (160.0, 170.0, 20.5, 36.5), "the end, cut edge on 160");
        assert_eq!(dark, 2);
        // A point: the whole arrow centred on the insertion point, one outline.
        let (point, dark) = ruler_markers(Range::point(30_000), armed, TimeFormat::MinSecs);
        assert_eq!(extent(&point), (120.0, 140.0, 20.5, 36.5));
        assert!(point.iter().all(|(c, _)| *c == colour) && dark == 1);
    }
    // The markers follow the main counter: with Bars|Beats main they move to the first row (y 3..20).
    let (bars, _) = ruler_markers(Range::point(30_000), false, TimeFormat::BarsBeats);
    assert_eq!(extent(&bars), (120.0, 140.0, 3.5, 19.5));
}

/// Clip rectangles of the marker pieces (accent fill) `draw_rulers` paints, with their extent.
fn marker_clips(selection: Range, scroll: Samples) -> Vec<(Rect, Rect)> {
    let accent = Tokens::current().accent;
    ruler_shapes(selection, scroll, false, TimeFormat::MinSecs)
        .into_iter()
        .filter_map(|c| match c.shape {
            Shape::Path(p) if p.fill == accent => Some((c.clip_rect, Rect::from_points(&p.points))),
            _ => None,
        })
        .collect()
}

#[test]
fn the_arrow_at_position_zero_is_not_cut_at_the_edge_of_the_timeline() {
    let _palette = crate::theme::lock_test_palette();
    // Insertion at 0 with scroll 0, as in a new session: x 100, the timeline's left edge, so the
    // left wing sits in the 10 px next to it (x 90..100). The Min:Secs row is y 20..37.
    for selection in [Range::point(0), Range::new(0, 30_000)] {
        let clips = marker_clips(selection, 0);
        assert!(clips.len() >= 2, "{clips:?}");
        let (clip, drawn) = clips.iter().fold((Rect::NOTHING, Rect::NOTHING), |(c, d), (clip, piece)| (c.union(*clip), d.union(*piece)));
        assert_eq!(drawn.min.x, 90.0, "the left wing starts 10 px before the edge");
        assert!(clip.contains_rect(drawn), "the clip {clip:?} cuts the arrow {drawn:?}");
        // ...and only the ruler row's strip is opened: the same band of rows, nothing wider.
        assert_eq!((clip.min.x, clip.min.y, clip.max.y), (90.0, 20.0, 37.0), "{clip:?}");
    }
}

#[test]
fn a_start_scrolled_out_of_view_does_not_bleed_into_the_strip_beside_the_timeline() {
    let _palette = crate::theme::lock_test_palette();
    // Scrolled 5 px: the insertion at 0 is at x 95, off the timeline (which starts at x 100).
    let clips = marker_clips(Range::point(0), 5_000);
    assert!(!clips.is_empty());
    assert!(clips.iter().all(|(clip, _)| clip.min.x == 100.0), "{clips:?}");
}

/// x of every insertion-point stroke painted in the last frame.
fn insertion_xs(h: &Harness<SoundApp>) -> Vec<f32> {
    lines(h, Tokens::current().insertion).iter().map(|l| l[0].x).collect()
}

/// Every line segment of `colour` painted in the last frame.
fn lines(h: &Harness<SoundApp>, colour: Color32) -> Vec<[Pos2; 2]> {
    let line = |shape: &Shape| match shape {
        Shape::LineSegment { points, stroke } if stroke.color == colour => Some(*points),
        _ => None,
    };
    h.output().shapes.iter().filter_map(|c| line(&c.shape)).collect()
}

/// Centre x of the ruler arrow's head (a 20 px wide filled triangle in the marker colour) in the last frame.
fn arrow_xs(h: &Harness<SoundApp>) -> Vec<f32> {
    let shapes: Vec<Shape> = h.output().shapes.iter().map(|c| c.shape.clone()).collect();
    let heads = fills(&shapes).into_iter().filter(|(c, pts)| *c == Tokens::current().accent && pts.len() == 3);
    heads.map(|piece| extent(&[piece])).filter(|(x0, x1, _, _)| (x1 - x0 - 20.0).abs() < 0.01).map(|(x0, x1, _, _)| (x0 + x1) / 2.0).collect()
}

/// Steps until the blinking insertion point is on (at most one second and a half).
fn step_to_insertion_on(h: &mut Harness<SoundApp>) {
    for _ in 0..90 {
        if !insertion_rows(h).is_empty() {
            return;
        }
        h.step();
    }
}

/// An insertion point on row 2, then playback from it with the view held still.
fn playing_from_an_insertion_point() -> (Harness<'static, SoundApp>, Samples) {
    let mut h = harness(4);
    h.state_mut().run("options.scrolling", json!({"mode": "none"})).unwrap();
    let a = lane_point(&h, 2);
    click(&mut h, a);
    let at = h.state().engine.session().edit.selection.start;
    h.state_mut().run("transport.play", json!({})).unwrap();
    h.run_steps(5);
    assert!(h.state().is_playing());
    (h, at)
}

#[test]
fn the_insertion_point_stays_drawn_while_playing_beside_the_playhead() {
    let (mut h, at) = playing_from_an_insertion_point();
    step_to_insertion_on(&mut h);
    assert!(h.state().is_playing());
    assert!(h.state().position() > at, "the playhead did not move on");
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    assert_eq!(insertion_rows(&h), [2], "only on the selected track");
    let x = x_of(s, tl, at);
    assert!(matches!(insertion_xs(&h)[..], [i] if (i - x).abs() < 0.01), "{:?} is not on {x}", insertion_xs(&h));
    // The playback line has its own colour and is already further along.
    assert_ne!(Tokens::current().insertion, Tokens::current().playback);
    // (The overview paints a small playhead of its own: keep the line that crosses all four tracks.)
    let span = row(&h, 3).max.y - row(&h, 0).min.y;
    let playhead: Vec<f32> = lines(&h, Tokens::current().playback).iter().filter(|l| l[1].y - l[0].y >= span).map(|l| l[0].x).collect();
    assert!(matches!(playhead[..], [p] if p > x), "{playhead:?} is not past the insertion point {x}");
}

#[test]
fn a_click_in_a_track_while_playing_moves_the_insertion_point_and_the_arrow_not_the_playback() {
    let (mut h, at) = playing_from_an_insertion_point();
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    assert!(matches!(arrow_xs(&h)[..], [a] if (a - x_of(s, tl, at)).abs() < 0.01), "{:?} is not on the insertion point", arrow_xs(&h));
    // With the app's clock held, from the next frame on nothing but the click can move playback.
    h.state_mut().advance_test_clock(std::time::Duration::ZERO);
    h.step();
    let before = h.state().position();
    let b = lane_point(&h, 0) + vec2(300.0, 0.0);
    click(&mut h, b);
    let s = h.state().engine.session();
    let want = sample_at(s, timeline(&h), b.x);
    assert_eq!(s.edit.selection, Range::point(want));
    assert_eq!(s.edit.selected_tracks, row_ids(&h)[..1]);
    let x = x_of(s, timeline(&h), want);
    assert!(matches!(arrow_xs(&h)[..], [a] if (a - x).abs() < 0.01), "{:?} is not on {x}", arrow_xs(&h));
    // Playback goes on from where it was: it neither stopped nor jumped to the click.
    assert!(h.state().is_playing());
    assert_eq!(h.state().position(), before, "the click is at {want}");
    step_to_insertion_on(&mut h);
    assert!(matches!(insertion_xs(&h)[..], [i] if (i - x).abs() < 0.01), "{:?} is not on {x}", insertion_xs(&h));
    assert_eq!(insertion_rows(&h), [0]);
}

#[test]
fn playhead_is_red_only_while_recording() {
    for t in [Tokens::DARK, Tokens::LIGHT] {
        assert_eq!(playhead_colour(&t, true), t.playhead);
        assert_eq!(playhead_colour(&t, false), t.playback);
        assert_ne!(t.playback, t.playhead, "plain playback must not read as the record line");
    }
}

#[test]
fn a_selection_made_while_recording_leaves_the_live_take_where_it_records() {
    for pass in [None, Some(1_000)] {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        app.record_start = 2_000;
        app.take_plan = Some(soundcraft_engine::io::Recording {
            start: 2_000,
            pass,
            punch: None,
            placement_offset: 0,
            record_offset: 0,
            rate: 48_000,
            takes: Vec::new(),
            new_playlists: false,
            placed: Vec::new(),
        });
        let before = super::clips::live_take_span(&app, 1_500, false);
        assert!(before.is_some_and(|(_, shown)| shown.start == 2_000), "pass: {pass:?}");
        let edit = &mut app.engine.session_mut().edit;
        edit.loop_record = true;
        edit.selection = Range::new(9_000, 9_700);
        assert_eq!(super::clips::live_take_span(&app, 1_500, false), before, "pass: {pass:?}");
    }
}

/// An aligned loop take with pre-roll is captured from before the loop: its live take shows what
/// placement keeps. The take of a bus is not moved by the input's measured delay.
#[test]
fn an_aligned_live_loop_take_skips_the_pre_roll_and_leaves_busses_unshifted() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
    let punch = Some(Range::new(2_000, 2_400));
    app.record_start = 1_000;
    app.punch = punch;
    app.record_alignment_pending = true;
    app.take_plan = Some(soundcraft_engine::io::Recording {
        start: 1_000,
        pass: Some(400),
        punch,
        placement_offset: 128,
        record_offset: 0,
        rate: 48_000,
        takes: Vec::new(),
        new_playlists: false,
        placed: Vec::new(),
    });
    let shown = |len, bus| super::clips::live_take_span(&app, len, bus).map(|(_, span)| span);
    assert_eq!(shown(500, false), None, "still in the pre-roll");
    assert_eq!(shown(1_500, false), Some(Range::new(2_000, 2_372)));
    assert_eq!(shown(1_500, true), Some(Range::new(2_000, 2_100)));
}

/// WCAG contrast ratio between two colours (1 = identical, 21 = black on white).
fn contrast(a: Color32, b: Color32) -> f32 {
    let lum = |c: Color32| {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    };
    let (hi, lo) = (lum(a).max(lum(b)), lum(a).min(lum(b)));
    (hi + 0.05) / (lo + 0.05)
}

/// A selected clip shows its own colour with a dark waveform that reads on it, even for a track
/// colour too dark for that waveform as it is.
#[test]
fn a_selected_clips_waveform_reads_on_its_body_for_every_colour() {
    let dark = [[0, 0, 0], [20, 20, 60], [60, 10, 10], [40, 40, 44]];
    for c in soundcraft_model::TRACK_COLORS.iter().chain(&dark) {
        let (body, _, wave) = clip_colors(*c, true);
        let ratio = contrast(body, wave);
        assert!(ratio >= 4.5, "{c:?}: selected waveform {wave:?} on {body:?} is only {ratio:.2}:1");
    }
}

/// The selection's edge reads against the lane and against every selected clip body: one of its
/// two lines does wherever the other cannot.
#[test]
fn the_selection_edge_reads_on_the_lane_and_on_every_clip_colour() {
    for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
        for lane in [t.playlist_bg, t.playlist_alt] {
            let ratio = contrast(t.selection_edge, lane);
            assert!(ratio >= 3.0, "{name}: edge on lane {lane:?} is only {ratio:.2}:1");
        }
        for c in soundcraft_model::TRACK_COLORS {
            let (body, _, _) = clip_colors(c, true);
            let best = contrast(t.selection_edge, body).max(contrast(t.selection_edge_inner, body));
            assert!(best >= 3.0, "{name}: neither edge line reads on {body:?} ({best:.2}:1)");
        }
    }
}

/// A selection that runs part-way into a clip: no veil or wash lies over the clip, each point of
/// it is painted by one body fill (the covered part in other colours, inside the range only), and
/// the edge marks the range. With transparency on, a translucent fill painted twice would read
/// differently from a clip the selection covers whole.
fn partly_selected_clip_case(transparent: bool, inverted_muted: bool) {
    let mut engine = soundcraft_engine::demo::demo_engine();
    if transparent {
        engine.session_mut().edit.flags.insert("view.clip.transparency".into());
    }
    engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
    let mut h = harness_with(engine);
    let (clip, lane) = clip_on_screen(&h, |a, b| b - a > 200.0);
    let tid = h.state().engine.session().find_clip(clip.id).unwrap().0;
    if inverted_muted {
        let app = h.state_mut();
        let track = app.engine.session_mut().track_mut(tid).unwrap();
        track.playlists.iter_mut().flat_map(|playlist| &mut playlist.clips).find(|c| c.id == clip.id).unwrap().muted = true;
        app.run("ui.theme", json!({"mode": "light"})).unwrap();
        app.run("ui.theme.adjust", json!({"setting": "custom_appearance", "value": true})).unwrap();
        app.run("ui.theme.adjust", json!({"setting": "light_clip_inversion", "value": true})).unwrap();
    }
    let (start, end) = (clip.start.saturating_sub(1_000), clip.start + clip.length / 2);
    h.state_mut().engine.execute("edit.select", &json!({"tracks": [tid.0], "start": start, "end": end})).unwrap();
    h.run_steps(2);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let r = Rect::from_x_y_ranges(x_of(s, tl, clip.start)..=x_of(s, tl, clip.end()), lane.y_range());
    let (sx0, sx1) = (x_of(s, tl, start), x_of(s, tl, end));
    let shapes = &h.output().shapes;
    let near = |a: Rect, b: Rect| (a.min - b.min).length() < 1.5 && (a.max - b.max).length() < 1.5;
    // The clip's body fills, with the area each one may paint.
    let bodies: Vec<(usize, Color32, Rect)> = shapes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match &c.shape {
            Shape::Rect(b) if b.fill.a() > 0 && near(b.rect, r) => Some((i, b.fill, c.clip_rect)),
            _ => None,
        })
        .collect();
    let fills_at = |x: f32| -> Vec<Color32> {
        let p = pos2(x, r.center().y);
        bodies.iter().filter(|(_, _, clip)| clip.contains(p)).map(|(_, fill, _)| *fill).collect()
    };
    let (inside, outside) = (fills_at((r.min.x + sx1) / 2.0), fills_at((sx1 + r.max.x) / 2.0));
    assert_eq!(inside.len(), 1, "the covered part is painted by one body fill: {inside:?}");
    assert_eq!(outside.len(), 1, "the part past the range is painted by one body fill: {outside:?}");
    assert_ne!(inside, outside, "the covered part is drawn in its selected colours");
    if inverted_muted {
        assert!(
            crate::theme::relative_luminance(inside[0]) < crate::theme::relative_luminance(outside[0]),
            "in Light, the selected part of a muted clip has a darker body"
        );
    }
    let covered = bodies.iter().find(|(_, fill, _)| *fill == inside[0]).map(|b| b.2).unwrap_or(Rect::NOTHING);
    assert!(covered.min.x >= sx0.max(r.min.x) - 1.0 && covered.max.x <= sx1 + 1.0, "the selected colours stay inside the range: {covered:?}");
    // The veil keeps to the empty lane: under a translucent clip it would show through.
    let veil = Tokens::current().selection_veil;
    for c in shapes {
        if let Shape::Rect(b) = &c.shape
            && b.fill == veil
        {
            assert!(b.rect.intersect(r).width() <= 1.0, "the veil {:?} lies under the clip {r:?}", b.rect);
        }
    }
    // Nothing translucent the height of the lane lies over the clip once its body is down.
    let first = bodies.first().map_or(shapes.len(), |b| b.0);
    for c in &shapes[first..] {
        if let Shape::Rect(b) = &c.shape
            && b.fill.a() > 0
            && b.fill.a() < 255
            && !near(b.rect, r)
            && b.rect.height() >= r.height() - 1.0
            && b.rect.intersect(r).width() > 1.0
        {
            panic!("a wash {:?} is painted over the clip {r:?}", b.fill);
        }
    }
    // The range's edge: a vertical line where it starts and ends, in the edge colour.
    assert!(edge_lines(&h).iter().any(|p| (p.x - sx0).abs() < 1.5 && lane.contains(*p)), "the selection's edge is drawn where it starts");
    assert!(edge_lines(&h).iter().any(|p| (p.x - sx1).abs() < 1.5 && lane.contains(*p)), "the selection's edge is drawn where it ends");
}

/// The top end of every vertical line drawn in the selection's edge colour.
fn edge_lines(h: &Harness<SoundApp>) -> Vec<Pos2> {
    edge_lines_in(h, Tokens::current().selection_edge)
}

/// The top end of every vertical line drawn in `edge`.
fn edge_lines_in(h: &Harness<SoundApp>, edge: Color32) -> Vec<Pos2> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::LineSegment { points, stroke } if stroke.color == edge && (points[0].x - points[1].x).abs() < 0.1 => Some(points[0]),
            _ => None,
        })
        .collect()
}

#[test]
fn a_time_selection_paints_covered_clip_parts_and_an_edge_instead_of_a_wash() {
    partly_selected_clip_case(false, false);
}

#[test]
fn with_transparency_a_partly_selected_clip_is_painted_once_per_point() {
    partly_selected_clip_case(true, false);
}

#[test]
fn light_inversion_darkens_the_selected_span_of_a_muted_clip() {
    partly_selected_clip_case(false, true);
}

/// A narrow selection still gets an edge on its track, in the middle of the view and where it
/// straddles either edge of the view, with a line in each tone so it reads on a bright clip as
/// well as on the lane: narrower than a point, and too narrow for an inner line on each side.
#[test]
fn a_narrow_selection_still_shows_its_edge_in_both_tones() {
    let mut h = harness(1);
    h.state_mut().engine.session_mut().edit.zoom.scroll = 480_000;
    h.run_steps(2);
    let tl = timeline(&h);
    for width in [0.5, 2.0, 2.5, 3.0] {
        for (place, x) in [("middle", tl.center().x), ("left edge", tl.min.x), ("right edge", tl.max.x)] {
            let s = h.state().engine.session();
            let spp = s.edit.zoom.samples_per_px;
            assert!(spp > 4.0, "the test needs more than four samples per point");
            let at = sample_at(s, tl, x);
            let half = (spp * width / 2.0) as Samples;
            let id = s.tracks[0].id.0;
            h.state_mut().engine.execute("edit.select", &json!({"tracks": [id], "start": at - half, "end": at + half})).unwrap();
            h.run_steps(2);
            let lane = row(&h, 0);
            let shown = |p: &Pos2| lane.contains(*p) && (tl.min.x..=tl.max.x).contains(&p.x);
            let outer: Vec<Pos2> = edge_lines(&h).into_iter().filter(shown).collect();
            assert!(!outer.is_empty(), "{place}, {width} pt: a narrow selection draws an edge on its track");
            let inner = edge_lines_in(&h, Tokens::current().selection_edge_inner);
            assert!(
                inner.iter().any(|p| shown(p) && outer.iter().any(|o| (o.x - p.x).abs() <= 1.5)),
                "{place}, {width} pt: the narrow edge has a line in the other tone beside it"
            );
        }
    }
}

/// A wide selection scrolled almost out of view, with only a sliver of it showing, keeps its edge
/// where its end really is: the outer tone outermost, on the side that shows, as when more of it
/// shows.
#[test]
fn a_selection_scrolled_almost_out_keeps_its_edge_at_its_end() {
    let mut h = harness(1);
    h.state_mut().engine.session_mut().edit.zoom.scroll = 480_000;
    h.run_steps(2);
    let tl = timeline(&h);
    let lane = row(&h, 0);
    for shown in [1.5_f32, 2.5, 3.0] {
        for left_open in [true, false] {
            let s = h.state().engine.session();
            let spp = s.edit.zoom.samples_per_px;
            let far = (spp * 200.0) as Samples;
            // The selection's one end in view, `shown` points inside the timeline's edge.
            let (start, end) = if left_open {
                let end = sample_at(s, tl, tl.min.x + shown);
                ((end - far).max(0), end)
            } else {
                let start = sample_at(s, tl, tl.max.x - shown);
                (start, start + far)
            };
            let id = s.tracks[0].id.0;
            h.state_mut().engine.execute("edit.select", &json!({"tracks": [id], "start": start, "end": end})).unwrap();
            h.run_steps(2);
            let s = h.state().engine.session();
            let at = if left_open { x_of(s, tl, end) } else { x_of(s, tl, start) };
            let in_lane = |p: &Pos2| lane.contains(*p) && (tl.min.x..=tl.max.x).contains(&p.x);
            let outer: Vec<f32> = edge_lines(&h).iter().filter(|p| in_lane(p)).map(|p| p.x).collect();
            let inner: Vec<f32> = edge_lines_in(&h, Tokens::current().selection_edge_inner).iter().filter(|p| in_lane(p)).map(|p| p.x).collect();
            let place = if left_open { "start scrolled out" } else { "end scrolled out" };
            assert!(!inner.is_empty(), "{place}, {shown} pt: the inner line is drawn");
            assert!(outer.iter().any(|x| (x - at).abs() <= 1.0), "{place}, {shown} pt: the edge stands at the selection's end {at}: {outer:?}");
            let outermost = |o: &f32| inner.iter().all(|i| if left_open { o > i } else { o < i });
            assert!(outer.iter().any(outermost), "{place}, {shown} pt: the outer tone is outside the inner line ({outer:?}, {inner:?})");
        }
    }
}

/// With Clip Transparency on, a selected clip's see-through body over its lane is what shows:
/// the waveform keeps 4.5:1 on that, even for a black clip on the dark theme's dark lane.
#[test]
fn with_transparency_a_selected_clips_waveform_reads_on_what_shows() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.flags.insert("view.clip.transparency".into());
    let mut h = harness_with(engine);
    let (clip, lane) = clip_on_screen(&h, |a, b| b - a > 50.0);
    let s = h.state_mut().engine.session_mut();
    let tid = s.find_clip(clip.id).unwrap().0;
    for c in s.track_mut(tid).and_then(Track::playlist_mut).unwrap().clips.iter_mut() {
        if c.id == clip.id {
            c.color = Some([0, 0, 0]);
        }
    }
    h.state_mut().engine.execute("edit.select", &json!({"tracks": [tid.0], "start": clip.start, "end": clip.end()})).unwrap();
    h.run_steps(2);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let r = Rect::from_x_y_ranges(x_of(s, tl, clip.start)..=x_of(s, tl, clip.end()), lane.y_range());
    let lane_bg = Tokens::current().playlist_bg;
    let wave = clip_colors([0, 0, 0], true).2;
    let near = |a: Rect, b: Rect| (a.min - b.min).length() < 1.5 && (a.max - b.max).length() < 1.5;
    let body = h.output().shapes.iter().find_map(|c| match &c.shape {
        Shape::Rect(b) if b.fill.a() > 0 && near(b.rect, r) => Some(b.fill),
        _ => None,
    });
    let body = body.expect("the selected clip's body is drawn");
    assert!(body.a() < 255, "the body is see-through with Clip Transparency on: {body:?}");
    let shows = crate::theme::composite(body, lane_bg);
    let ratio = contrast(shows, wave);
    assert!(ratio >= 4.5, "waveform {wave:?} on {shows:?} ({body:?} over {lane_bg:?}) is only {ratio:.2}:1");
}

/// A note too short to see is drawn 2 points wide; when that carries it across the selection's
/// start, the selected part draws it too.
#[test]
fn a_short_note_reaching_into_the_selection_is_drawn_there() {
    let mut h = harness(1);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let clip_start = sample_at(s, tl, tl.min.x + 50.0);
    let base = s.tempo.samples_to_ticks(clip_start, s.sample_rate);
    // A one-tick note 100 points into the clip.
    let at = sample_at(s, tl, tl.min.x + 150.0);
    let tick = s.tempo.samples_to_ticks(at, s.sample_rate) - base;
    let note_x = x_of(s, tl, s.tempo.tick_to_samples(base + tick, s.sample_rate));
    let sel_start = sample_at(s, tl, note_x + 1.0);
    let s = h.state_mut().engine.session_mut();
    let mut seq = soundcraft_midi::Sequence::default();
    seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start: tick, length: 1 });
    let clip = Clip::midi(s.new_clip_id(), "Notes", clip_start, 480_000, seq);
    let track = s.tracks[0].id;
    s.track_mut(track).and_then(Track::playlist_mut).unwrap().clips.push(clip);
    h.state_mut().engine.execute("edit.select", &json!({"tracks": [track.0], "start": sel_start, "end": sel_start + 96_000})).unwrap();
    h.run_steps(2);
    let sel_x = x_of(h.state().engine.session(), tl, sel_start);
    let in_selected_part = h.output().shapes.iter().any(|c| match &c.shape {
        Shape::Rect(r) => {
            (r.rect.min.x - note_x).abs() < 0.6 && r.rect.width() < 3.0 && c.clip_rect.min.x >= sel_x - 1.0 && r.rect.max.x > c.clip_rect.min.x
        }
        _ => false,
    });
    assert!(in_selected_part, "the note's 2-point mark reaches into the selected part and is drawn there");
}

/// A clip's name and marks are white text on a dark pill over the clip body. The selected bodies
/// are lifted bright for their dark waveform, so the pill must keep its text readable on any body
/// the clip palette gives, selected or not.
#[test]
fn clip_name_pills_read_on_every_clip_body() {
    let steps = [0u8, 85, 170, 255];
    for rgb in steps.into_iter().flat_map(|r| steps.into_iter().flat_map(move |g| steps.into_iter().map(move |b| [r, g, b]))) {
        for selected in [false, true] {
            let body = clip_colors(rgb, selected).0;
            let pill = crate::theme::composite(PILL_BG, body);
            // White for the name, the marks, the gain value and the offline notice; the FX mark's yellow.
            for ink in [Color32::WHITE, super::clips::FX_MARK] {
                let ratio = contrast(ink, pill);
                assert!(ratio >= 4.5, "{ink:?} on the pill over {body:?} (selected: {selected}) is only {ratio:.2}:1");
            }
        }
    }
}

/// The gain line and the fade curves are drawn straight on the clip body: over every selected
/// body, solid or see-through over its lane, their dark core keeps 3:1, and where they cross the
/// selected clip's near-black waveform, their light halo keeps 3:1 against it.
#[test]
fn the_gain_line_reads_on_every_selected_body() {
    let steps = [0u8, 85, 170, 255];
    for rgb in steps.into_iter().flat_map(|r| steps.into_iter().flat_map(move |g| steps.into_iter().map(move |b| [r, g, b]))) {
        let solid = clip_colors(rgb, true).0;
        let see_through = [0u8, 40, 128, 230].map(|v| {
            let lane = Color32::from_rgb(v, v, v);
            crate::theme::composite(crate::theme::selected_body_over(rgb, lane, super::clips::CLIP_TRANSPARENCY), lane)
        });
        for body in std::iter::once(solid).chain(see_through) {
            let ink = crate::theme::composite(super::clips::MARK_CORE, body);
            let ratio = contrast(ink, body);
            assert!(ratio >= 3.0, "the gain line over {body:?} is only {ratio:.2}:1");
        }
        let wave = clip_colors(rgb, true).2;
        let ratio = contrast(crate::theme::composite(super::clips::MARK_HALO, wave), wave);
        assert!(ratio >= 3.0, "the gain line's halo over the waveform {wave:?} is only {ratio:.2}:1");
    }
}

/// A selected clip's gain line is painted as a light halo stroke under a dark core stroke, so it
/// reads on the bright body and across the dark waveform (see the contrast test above).
#[test]
fn a_selected_clips_gain_line_is_drawn_with_a_halo_under_its_core() {
    let mut h = smart_demo();
    let (clip, lane) = clip_on_screen(&h, |a, b| b - a > 100.0);
    {
        let s = h.state_mut().engine.session_mut();
        s.edit.set_flag("view.clip.gain_line", true);
        s.find_clip_mut(clip.id).unwrap().gain_env = vec![(clip.length / 2, -6.0)];
    }
    h.state_mut().engine.execute("edit.select", &json!({"clips": [clip.id.0]})).unwrap();
    h.run_steps(2);
    let strokes: Vec<(usize, f32, Color32)> = h
        .output()
        .shapes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match &c.shape {
            Shape::Path(p) if p.points.iter().any(|q| lane.contains(*q)) => match p.stroke.color {
                egui::epaint::ColorMode::Solid(col) if col == super::clips::MARK_HALO || col == super::clips::MARK_CORE => {
                    Some((i, p.stroke.width, col))
                }
                _ => None,
            },
            _ => None,
        })
        .collect();
    let halo = strokes.iter().find(|s| s.2 == super::clips::MARK_HALO).expect("a halo stroke");
    let core = strokes.iter().find(|s| s.2 == super::clips::MARK_CORE).expect("a core stroke");
    assert!(halo.1 > core.1, "the halo is wider than the core ({} vs {})", halo.1, core.1);
    assert!(halo.0 < core.0, "the halo is painted under the core");
}

/// Where a crossfade's overlap lies on a selected clip, the neighbour's waveform is drawn over the
/// selected body: on every selected body, solid or see-through over its lane, it keeps 3:1 and
/// stays fainter than the clip's own waveform.
#[test]
fn a_crossfade_tail_reads_on_every_selected_body() {
    let steps = [0u8, 85, 170, 255];
    for rgb in steps.into_iter().flat_map(|r| steps.into_iter().flat_map(move |g| steps.into_iter().map(move |b| [r, g, b]))) {
        let solid = clip_colors(rgb, true).0;
        let see_through = [0u8, 40, 128, 230].map(|v| {
            let lane = Color32::from_rgb(v, v, v);
            crate::theme::composite(crate::theme::selected_body_over(rgb, lane, super::clips::CLIP_TRANSPARENCY), lane)
        });
        for body in std::iter::once(solid).chain(see_through) {
            let tail = contrast(crate::theme::composite(crate::theme::crossfade_tail(rgb, true), body), body);
            let own = contrast(clip_colors(rgb, true).2, body);
            assert!(tail >= 3.0, "the crossfade tail over {body:?} is only {tail:.2}:1");
            assert!(tail < own, "the crossfade tail over {body:?} ({tail:.2}:1) is no fainter than the clip's own waveform ({own:.2}:1)");
        }
    }
}

/// Where a tick is shorter than a sample and the view is zoomed in past one sample a point, a
/// note's start can round onto a sample the tick cull reads back as the tick before. A note that
/// starts inside the view, just short of its right edge, is still drawn.
#[test]
fn a_note_starting_just_inside_the_views_right_edge_is_drawn() {
    let mut h = harness(1);
    {
        let s = h.state_mut().engine.session_mut();
        s.sample_rate = soundcraft_time::SampleRate::new(8_000).unwrap();
        s.tempo = soundcraft_time::TempoMap::new(900.0, 4, 4).unwrap();
    }
    let track = h.state().engine.session().tracks[0].id;
    let mut missing = Vec::new();
    // Zooms and scrolls that put the right edge at many places between two samples.
    for (spp, scroll) in [0.25, 0.3, 0.37, 0.45].into_iter().flat_map(|spp| (0..8).map(move |scroll| (spp, scroll))) {
        h.state_mut().engine.execute("view.zoom_set", &json!({"samples_per_px": spp})).unwrap();
        h.state_mut().engine.session_mut().edit.zoom.scroll = scroll;
        h.run_steps(2);
        let tl = timeline(&h);
        let s = h.state().engine.session();
        let clip_start = sample_at(s, tl, tl.min.x + 20.0);
        let base = s.tempo.samples_to_ticks(clip_start, s.sample_rate);
        let at = |t: i64| x_of(s, tl, s.tempo.tick_to_samples(base + t, s.sample_rate));
        // Every one-tick note starting within 40 points of the view's right edge.
        let first = s.tempo.samples_to_ticks(sample_at(s, tl, tl.max.x - 40.0), s.sample_rate) - base;
        let ticks: Vec<_> = (first..first + 60).filter(|&t| at(t) < tl.max.x - 0.05).collect();
        let xs: Vec<f32> = ticks.iter().map(|&t| at(t)).collect();
        let s = h.state_mut().engine.session_mut();
        let mut seq = soundcraft_midi::Sequence::default();
        for &start in &ticks {
            seq.notes.push(soundcraft_midi::Note { pitch: 60, velocity: 100, release_velocity: 64, channel: 0, start, length: 1 });
        }
        let clip = Clip::midi(s.new_clip_id(), "Notes", clip_start, 4_000, seq);
        s.track_mut(track).and_then(Track::playlist_mut).unwrap().clips = vec![clip];
        h.run_steps(2);
        // Two ticks can start on the same sample, so the notes are counted, not looked up by x.
        let near_edge =
            |r: &egui::epaint::RectShape| r.rect.height() <= 6.01 && r.rect.width() < 6.0 && xs.iter().any(|&x| (r.rect.min.x - x).abs() < 0.01);
        let drawn = h.output().shapes.iter().filter(|c| matches!(&c.shape, Shape::Rect(r) if near_edge(r))).count();
        if drawn < xs.len() {
            missing.push((spp, scroll, xs.len() - drawn, tl.max.x));
        }
        assert!(!xs.is_empty(), "{spp}: some notes start near the right edge");
    }
    assert!(missing.is_empty(), "notes not drawn (zoom, scroll, how many, view's right edge): {missing:?}");
}

/// On a track in Playlists view, the selection shows on the alternate lanes too.
#[test]
fn the_selection_edge_shows_on_alternate_playlist_lanes() {
    let mut h = harness(1);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let (a, b) = (sample_at(s, tl, tl.min.x + 100.0), sample_at(s, tl, tl.min.x + 300.0));
    let s = h.state_mut().engine.session_mut();
    let mut alt = soundcraft_model::Playlist::new("alt");
    alt.clips = vec![test_clip(s.new_clip_id().0, a + (b - a) / 2, b - a)];
    let track = s.tracks.first_mut().unwrap();
    (track.view, track.active_playlist) = ("playlists".into(), 0);
    track.playlists.push(alt);
    let id = track.id.0;
    h.state_mut().engine.execute("edit.select", &json!({"tracks": [id], "start": a, "end": b})).unwrap();
    h.run_steps(3);
    let main = lane_rect(h.state().engine.session(), h.state().engine.session().track(TrackId(id)).unwrap(), row(&h, 0), tl);
    let lines = edge_lines(&h);
    assert!(lines.iter().any(|p| main.contains(*p)), "the edge shows on the main lane");
    assert!(lines.iter().any(|p| p.y > main.max.y), "the edge shows on the alternate lane under it: {lines:?}");
}

/// A track in Playlists view with one take under its main playlist, each of them one clip; and the take's lane.
fn a_take(mode: &str, tool: &str) -> (Harness<'static, SoundApp>, Rect) {
    let mut h = harness(1);
    let tl = timeline(&h);
    let s = h.state_mut().engine.session_mut();
    let len = sample_at(s, tl, tl.max.x);
    let clip = |s: &mut Session, name: &str| Clip { name: name.into(), ..test_clip(s.new_clip_id().0, 0, len) };
    let (main, take) = (clip(s, "main"), clip(s, "take"));
    let track = s.tracks.first_mut().unwrap();
    (track.view, track.active_playlist, track.name) = ("playlists".into(), 0, "Vocal".into());
    track.playlists[0].clips.push(main);
    track.playlists.push(soundcraft_model::Playlist { name: "Take 2".into(), clips: vec![take] });
    h.state_mut().run("edit.mode", json!({"mode": mode})).unwrap();
    h.state_mut().run("edit.tool", json!({"tool": tool})).unwrap();
    h.run_steps(3);
    let lane = Rect::from_x_y_ranges(tl.x_range(), row(&h, 0).max.y - super::layout::LANE_H..=row(&h, 0).max.y);
    (h, lane)
}

/// What the main playlist of `a_take` plays: the clips by where they start.
fn main_playlist(h: &Harness<SoundApp>) -> Vec<(String, Samples, Samples)> {
    let mut clips: Vec<_> = h.state().engine.session().tracks[0].clips().iter().map(|c| (c.name.clone(), c.start, c.end())).collect();
    clips.sort_by_key(|c| c.1);
    clips
}

/// `a_take`'s main playlist once it plays the take in `r`.
fn with_the_take_in(r: Range, end: Samples) -> Vec<(String, Samples, Samples)> {
    vec![("main".into(), 0, r.start), ("take".into(), r.start, r.end), ("main".into(), r.end, end)]
}

#[test]
fn a_drag_across_a_take_puts_that_part_in_the_main_playlist() {
    for (from, to) in [(110.0, 430.0), (430.0, 110.0)] {
        let (mut h, lane) = a_take("grid", "smart");
        let (s, tl, before) = (h.state().engine.session_arc(), timeline(&h), main_playlist(&h));
        // The pointer may leave the lane on the way.
        let (from, to) = (pos2(tl.min.x + from, lane.center().y), pos2(tl.min.x + to, lane.min.y - 60.0));
        let on_grid = |p: Pos2| super::input::snap(&s, sample_at(&s, tl, p.x));
        let part = Range::new(on_grid(from).min(on_grid(to)), on_grid(from).max(on_grid(to)));
        drag(&mut h, from, to);
        assert_eq!(main_playlist(&h), with_the_take_in(part, before[0].2));
        assert_eq!(h.state().engine.session().edit.selection, part, "the part stays selected");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_eq!(main_playlist(&h), before, "one Undo takes it back");
    }
}

#[test]
fn a_cancelled_drag_a_slow_press_another_button_and_another_tool_leave_everything_alone() {
    let (mut h, lane) = a_take("grid", "selector");
    let main = h.state().engine.session().tracks[0].clips()[0].id.0;
    h.state_mut().run("edit.select", json!({"clips": [main]})).unwrap();
    // The selected range stays where the clip was.
    h.state_mut().run("edit.move_clips", json!({"clips": [main], "by": 1000})).unwrap();
    let now = |h: &Harness<SoundApp>| {
        let ed = &h.state().engine.session().edit;
        (main_playlist(h), ed.selected_tracks.clone(), ed.selection, ed.selected_clips.clone())
    };
    let on_grid = |h: &Harness<SoundApp>, x: f32| {
        let (s, tl) = (h.state().engine.session_arc(), timeline(h));
        super::layout::x_of(&s, tl, super::input::snap(&s, sample_at(&s, tl, x)))
    };
    let (before, from, to) = (now(&h), lane.center(), lane.center() + vec2(200.0, 0.0));
    start_drag(&mut h, from);
    h.hover_at(to);
    h.run_steps(2);
    let edges: Vec<f32> = edge_lines(&h).iter().filter(|p| lane.contains(**p)).map(|p| p.x).collect();
    for end in [from.x, to.x] {
        assert!(edges.iter().any(|x| (x - on_grid(&h, end)).abs() < 1.5), "the dragged range shows on the take: {edges:?}");
    }
    h.key_press(egui::Key::Escape);
    h.run_steps(2);
    h.hover_at(to + vec2(50.0, 0.0));
    h.drop_at(to);
    h.run_steps(2);
    assert_eq!(now(&h), before, "Escape during the drag");
    h.state_mut().run("view.zoom_set", json!({"samples_per_px": 64.0})).unwrap();
    h.run_steps(1);
    let line = on_grid(&h, from.x);
    drag(&mut h, pos2(line + 1.0, from.y), pos2(line + 11.0, from.y));
    assert_eq!(now(&h), before, "a drag that ends on the grid line it began on");
    h.hover_at(from);
    h.drag_at(from);
    h.run_steps(60);
    h.state_mut().run("view.scroll", json!({"by_px": 100.0})).unwrap();
    h.hover_at(from + vec2(4.0, 0.0));
    h.drop_at(from + vec2(4.0, 0.0));
    h.run_steps(2);
    assert_eq!(now(&h), before, "a press held too long for a click, while the view scrolls");
    for right in
        [button(from, egui::PointerButton::Secondary, true), egui::Event::PointerMoved(to), button(to, egui::PointerButton::Secondary, false)]
    {
        h.event(right);
        h.run_steps(1);
    }
    assert_eq!(now(&h), before, "the right button");
    h.state_mut().run("edit.tool", json!({"tool": "zoom"})).unwrap();
    drag(&mut h, from, to);
    assert_eq!(now(&h), before, "the Zoomer");
}

#[test]
fn a_drag_on_a_take_that_comes_back_to_its_press_copies_nothing() {
    for (mode, beside, scroll) in [("slip", 1.0, 0.0), ("slip", -4.0, 150.0), ("grid", 4.0, 0.0)] {
        let (mut h, lane) = a_take(mode, "smart");
        let (s, tl, before) = (h.state().engine.session_arc(), timeline(&h), main_playlist(&h));
        let snapped = |x: f32| super::input::snap(&s, sample_at(&s, tl, x));
        // In Grid mode the two places belong to different grid lines.
        let x = (0..400).map(|i| lane.center().x - i as f32).find(|x| snapped(*x) != snapped(x + beside)).expect("such a place");
        let from = pos2(x, lane.center().y);
        start_drag(&mut h, from);
        h.hover_at(from + vec2(200.0, 0.0));
        h.run_steps(2);
        h.state_mut().run("view.scroll", json!({"by_px": scroll})).unwrap();
        h.run_steps(1);
        let back = from + vec2(beside - scroll, 0.0);
        h.hover_at(back);
        h.drop_at(back);
        h.run_steps(2);
        assert_eq!(main_playlist(&h), before, "{mode}, {beside} points beside the press");
    }
}

#[test]
fn a_drag_on_a_take_held_past_the_edge_scrolls_on_where_its_press_comes_by() {
    let (mut h, lane) = a_take("slip", "smart");
    let (from, held) = (lane.center(), pos2(lane.max.x + 15.0, lane.center().y));
    h.state_mut().run("view.scroll", json!({"by_px": 2000.0})).unwrap();
    h.run_steps(1);
    start_drag(&mut h, from);
    h.hover_at(from - vec2(200.0, 0.0));
    h.run_steps(2);
    h.state_mut().run("view.scroll", json!({"by_px": from.x - held.x})).unwrap();
    let scroll = |h: &Harness<SoundApp>| h.state().engine.session().edit.zoom.scroll;
    let before = scroll(&h);
    h.hover_at(held);
    h.run_steps(5);
    assert!(scroll(&h) > before);
}

#[test]
fn a_drag_on_a_take_ends_when_the_take_or_the_main_playlist_is_replaced() {
    for (command, params) in [
        ("track.playlist_delete_unused", json!({"playlists": [{"track": "Vocal", "index": 1}]})),
        ("track.playlist_select", json!({"track": "Vocal", "index": 1})),
        ("track.playlist_select", json!({"track": "Vocal", "index": 2})),
    ] {
        let (mut h, lane) = a_take("grid", "smart");
        let s = h.state_mut().engine.session_mut();
        let mut next = Clip { id: s.new_clip_id(), ..s.tracks[0].playlists[1].clips[0].clone() };
        next.name = "next".into();
        s.tracks[0].playlists.push(soundcraft_model::Playlist { name: "Take 2".into(), clips: vec![next] });
        h.run_steps(2);
        let to = lane.center() + vec2(200.0, 0.0);
        start_drag(&mut h, lane.center());
        h.hover_at(to);
        h.run_steps(2);
        h.state_mut().run(command, params).unwrap();
        let main_and_selection = |h: &Harness<SoundApp>| (main_playlist(h), h.state().engine.session().edit.selection);
        let before = main_and_selection(&h);
        h.drop_at(to);
        h.run_steps(2);
        assert_eq!(main_and_selection(&h), before, "{command}");
    }
}

#[test]
fn a_click_or_enter_on_a_take_uses_the_selection_there_or_else_the_clip() {
    for way in ["a click", "a click that slips off the lane", "Enter"] {
        let (mut h, lane) = a_take("slip", "smart");
        let press = |h: &mut Harness<SoundApp>| match way {
            "a click" => click(h, lane.center()),
            "Enter" => {
                h.get_by_role_and_label(Role::Button, "Take 2, alternate playlist of Vocal").focus();
                h.run_steps(1);
                h.key_press(egui::Key::Enter);
                h.run_steps(2);
            }
            _ => {
                let at = pos2(lane.center().x, lane.min.y + 1.0);
                drag(h, at, at + vec2(2.0, -3.0));
            }
        };
        let (end, mid) = (main_playlist(&h)[0].2, sample_at(h.state().engine.session(), timeline(&h), lane.center().x));
        let part = Range::new(mid - end / 8, mid + end / 8);
        let track = h.state().engine.session().tracks[0].id.0;
        h.state_mut().run("edit.select", json!({"tracks": [track], "start": part.start, "end": part.end})).unwrap();
        press(&mut h);
        assert_eq!(main_playlist(&h), with_the_take_in(part, end), "the selection, with {way}");
        h.state_mut().run("edit.select", json!({"start": part.start})).unwrap();
        press(&mut h);
        assert_eq!(main_playlist(&h), [("take".to_owned(), 0, end)], "the whole clip, with {way}");
        assert!(announced(&h, "Copied 1 clip to the main playlist"), "{way}");
        if way == "Enter" {
            h.state_mut().run("edit.select", json!({"start": end})).unwrap();
            press(&mut h);
            assert!(announced(&h, "No clip there: the main playlist stays as it is"));
        }
    }
}

/// A stereo audio lane has a line across its middle, where the waveforms of its two channels meet; a mono lane has none,
/// and neither does a stereo one that shows automation instead.
#[test]
fn a_stereo_lane_is_divided_between_its_channels_while_it_shows_waveforms() {
    // Empty tracks: a clip draws over the lane.
    let mut engine = soundcraft_engine::Engine::default();
    let [stereo, mono] = ["stereo", "mono"].map(|format| {
        let made = engine.execute("track.new", &json!({"kind": "audio", "format": format, "count": 1})).unwrap();
        TrackId(made["tracks"][0].as_u64().unwrap())
    });
    let mut h = harness_with(engine);
    let divided = |h: &Harness<SoundApp>, id: TrackId| {
        let s = h.state().engine.session_arc();
        let i = row_ids(h).iter().position(|row| *row == id).unwrap();
        let tl = timeline(h);
        let middle = lane_rect(&s, s.track(id).unwrap(), row(h, i), tl).center().y;
        h.output().shapes.iter().any(|c| match &c.shape {
            Shape::LineSegment { points: [a, b], .. } => a.y == b.y && (a.y - middle).abs() < 1.0 && a.x <= tl.min.x && b.x >= tl.max.x,
            _ => false,
        })
    };
    assert!(divided(&h, stereo), "a stereo lane is divided");
    assert!(!divided(&h, mono), "a mono lane is not");
    h.state_mut().run("track.view", json!({"track": stereo.0, "view": "volume"})).unwrap();
    h.run_steps(2);
    assert!(!divided(&h, stereo), "nor is an automation lane");
}

/// The lane's channel lines stop at a clip, which may have fewer channels than its track and be see-through.
#[test]
fn a_lanes_channel_lines_stay_beside_its_clips() {
    let mut engine = soundcraft_engine::Engine::default();
    let session = engine.session_mut();
    let id = session.add_track(TrackKind::Audio, soundcraft_model::ChannelFormat::Stereo, None);
    let clip = test_clip(session.new_clip_id().0, 48_000, 48_000);
    session.track_mut(id).unwrap().playlist_mut().unwrap().clips.push(clip);
    let h = harness_with(engine);
    let s = h.state().engine.session_arc();
    let track = s.track(id).unwrap();
    let (tl, r) = (timeline(&h), row(&h, 0));
    let lane = lane_rect(&s, track, r, tl);
    let clip = clips::clip_rect(&s, tl, lane, &track.clips()[0]);
    let line = crate::widgets::shade(Tokens::current().playlist_bg, -0.4);
    let lines: Vec<(f32, f32)> = (h.output().shapes.iter())
        .filter_map(|c| match &c.shape {
            Shape::LineSegment { points: [a, b], stroke } if a.y == b.y && lane.contains(pos2(lane.center().x, a.y)) && stroke.color == line => {
                Some((a.x, b.x))
            }
            _ => None,
        })
        .collect();
    assert!(!lines.is_empty(), "the empty part of the lane is divided");
    assert!(lines.iter().all(|&(a, b)| b <= clip.min.x || a >= clip.max.x), "{lines:?} run under the clip {clip:?}");
}

/// An alternate playlist's name starts right of its track's colour strip, however deep the track is nested.
#[test]
fn a_nested_tracks_alternate_playlist_names_stay_clear_of_its_strip() {
    let mut h = harness(1);
    let id = row_ids(&h)[0];
    h.state_mut().run("track.playlist_new", json!({"track": id.0})).unwrap();
    h.state_mut().run("track.view", json!({"track": id.0, "view": "playlists"})).unwrap();
    let mut inner = id;
    for _ in 0..2 {
        let made = h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [inner.0]})).unwrap();
        inner = TrackId(made["folder"].as_u64().unwrap());
    }
    h.run_steps(2);
    let s = h.state().engine.session_arc();
    let track = s.track(id).unwrap();
    let alternate = track.playlists.iter().enumerate().find(|(i, _)| *i != track.active_playlist).unwrap().1;
    let r = row(&h, row_ids(&h).iter().position(|t| *t == id).unwrap());
    let main_bottom = lane_rect(&s, track, r, timeline(&h)).max.y;
    let x = (h.output().shapes.iter())
        .find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == alternate.name && t.pos.y >= main_bottom && t.pos.x < timeline(&h).min.x => Some(t.pos.x),
            _ => None,
        })
        .expect("the alternate playlist's name");
    assert!(x >= tracks::strip_rect(&s, track, r, true).max.x, "the name at {x} is on the strip or the folder lines");
}

/// The edit cursor stands still beside the moving playback line while playing: in both themes
/// they must be two clearly different greys, and the line must still read on the lanes.
#[test]
fn the_playback_line_is_set_apart_from_the_insertion_point_in_both_themes() {
    for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
        let apart = contrast(t.playback, t.insertion);
        assert!(apart >= 2.5, "{name}: playback {:?} and insertion {:?} are only {apart:.2}:1 apart", t.playback, t.insertion);
        let reads = contrast(t.playback, t.playlist_bg);
        assert!(reads >= 3.0, "{name}: the playback line is only {reads:.2}:1 on the lanes");
    }
}

/// The colour `overlay` gives the full-height playback line (width 1.5) in this transport state.
fn playback_line_colour(recording: bool) -> Option<Color32> {
    line_colours(recording).into_iter().find(|(width, _)| *width == 1.5).map(|(_, colour)| colour)
}

/// The width and colour of each line `overlay` draws where playback is, in this transport state.
fn line_colours(recording: bool) -> Vec<(f32, Color32)> {
    use egui::{Rect, pos2};
    let _palette = crate::theme::lock_test_palette();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
    app.engine.session_mut().edit.zoom.samples_per_px = 1_000.0;
    app.engine.transport.playing = true;
    app.engine.transport.recording = recording;
    app.engine.transport.position = 80_000;
    let tl = Rect::from_min_max(pos2(100.0, 100.0), pos2(900.0, 500.0));
    let area = Rect::from_min_max(pos2(100.0, 50.0), tl.max);
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| overlay(&mut app, ui, tl, area));
    output.textures_delta.clear();
    let lines = output.shapes.iter().filter_map(|s| match &s.shape {
        Shape::LineSegment { points, stroke } if points[0].x == 180.0 => Some((stroke.width, stroke.color)),
        _ => None,
    });
    lines.collect()
}

#[test]
fn overlay_draws_the_playback_line_neutral_and_the_record_line_red() {
    let _palette = crate::theme::lock_test_palette();
    let t = Tokens::current();
    assert_eq!(playback_line_colour(false), Some(t.playback));
    assert_eq!(playback_line_colour(true), Some(t.playhead));
}

/// The red record line has an edge that reads on the lanes in both themes, and the red reads on that edge.
#[test]
fn the_record_line_reads_on_the_lanes_in_both_themes() {
    let _palette = crate::theme::lock_test_palette();
    for (name, light) in [("dark", false), ("light", true)] {
        crate::theme::apply(&egui::Context::default(), light);
        let lane = Tokens::current().playlist_bg;
        let mut lines = line_colours(true);
        lines.sort_by(|a, b| b.0.total_cmp(&a.0));
        let [(_, edge), (_, red)] = lines[..] else { panic!("{name}: the line and its edge, not {lines:?}") };
        let reads = contrast(edge, lane);
        assert!(reads >= 3.0, "{name}: the record line's edge is only {reads:.2}:1 on the lanes");
        assert!(contrast(red, edge) >= 3.0, "{name}: the red doesn't show on its edge");
    }
    crate::theme::apply(&egui::Context::default(), false);
}

/// The outline of the lane a file from the Clip List lands on, and the line where a dragged track lands.
#[test]
fn drop_marks_read_on_the_headers_and_the_lanes() {
    let _palette = crate::theme::lock_test_palette();
    for theme in [crate::theme::ThemeMode::Dark, crate::theme::ThemeMode::Light] {
        let mut h = harness_with(soundcraft_engine::demo::demo_engine());
        h.state_mut().ui.theme = theme;
        h.run_steps(2);
        let marks = |h: &Harness<SoundApp>| -> Vec<Color32> {
            let wide = |s: &Shape| match s {
                Shape::Rect(r) if r.stroke.width == 2.0 && r.rect.width() > 300.0 => Some(r.stroke.color),
                Shape::LineSegment { points: [a, b], stroke } if stroke.width == 2.0 && b.x - a.x > 300.0 => Some(stroke.color),
                _ => None,
            };
            h.output().shapes.iter().filter_map(|c| wide(&c.shape)).collect()
        };
        assert!(marks(&h).is_empty(), "{theme:?}: nothing is dragged yet");
        let t = Tokens::current();

        let over = lane_point(&h, 0);
        let name = pos2(row(&h, 0).min.x + 40.0, row(&h, 0).min.y + 8.0);
        h.hover_at(over);
        h.drag_at(over);
        h.step();
        let track = row_ids(&h)[0];
        let s = h.state().engine.session();
        let source = s.sources.iter().find(|f| ops::source_refusal(s, f.id, track).is_none()).unwrap().id;
        egui::DragAndDrop::set_payload(&h.ctx, crate::DragSource(source.0));
        h.step();
        let lane = marks(&h);
        assert_eq!(lane.len(), 1, "{theme:?}: the lane is outlined");
        egui::DragAndDrop::clear_payload(&h.ctx);
        h.drop_at(over);
        h.run_steps(2);

        h.hover_at(name);
        h.drag_at(name);
        h.hover_at(name + vec2(0.0, 30.0));
        h.hover_at(name + vec2(0.0, 90.0));
        h.step();
        let gap = marks(&h);
        assert_eq!(gap.len(), 1, "{theme:?}: a line marks the gap");
        for (what, mark, bg) in
            [("lane outline", lane[0], t.playlist_bg), ("track line", gap[0], t.playlist_bg), ("track line", gap[0], t.track_head)]
        {
            let reads = contrast(mark, bg);
            assert!(reads >= 3.0, "{theme:?}: the {what} is only {reads:.2}:1 on {bg:?}");
        }
    }
}

/// The demo session with `ruler` as its only ruler.
fn harness_with_ruler(ruler: &str, commands: &[(&str, serde_json::Value)]) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec![ruler.into()];
    for (id, params) in commands {
        engine.execute(id, params).unwrap();
    }
    harness_with(engine)
}

/// How far the middle of the bottom ruler is above the timeline: past the strip under the rulers.
const RULER_ROW: f32 = 11.5 + super::COLUMN_TITLES_H;

/// The point of the ruler row `dx` px into the timeline.
fn ruler_point(h: &Harness<SoundApp>, dx: f32) -> Pos2 {
    timeline(h).min + vec2(dx, -RULER_ROW)
}

/// A drag along a timebase ruler selects the range it covers, on the grid in Grid mode (#1925).
#[test]
fn a_drag_along_a_timebase_ruler_selects_the_range_it_covers() {
    for (mode, ruler) in [("slip", "min_secs"), ("slip", "timecode2"), ("grid", "bars_beats")] {
        let mut h = harness_with_ruler(ruler, &[("edit.mode", json!({"mode": mode}))]);
        let s = h.state().engine.session_arc();
        let at = |h: &Harness<SoundApp>, dx: f32| super::input::snap(&s, sample_at(&s, timeline(h), ruler_point(h, dx).x));
        let covered = Range::new(at(&h, 110.0), at(&h, 430.0));
        for (from, to) in [(110.0, 430.0), (430.0, 110.0)] {
            h.state_mut().run("edit.select", json!({"start": 0})).unwrap();
            let (from, to) = (ruler_point(&h, from), ruler_point(&h, to));
            drag(&mut h, from, to);
            let edit = &h.state().engine.session().edit;
            assert_eq!((edit.selection, edit.timeline_selection), (covered, covered), "{ruler} in {mode} mode, {from} to {to}");
            assert_eq!(edit.selected_tracks, s.edit.selected_tracks, "the selected tracks stay");
        }
    }
}

/// egui takes a press held for most of a second as a drag; on a timebase ruler it still locates.
#[test]
fn a_press_on_a_timebase_ruler_locates_however_long_it_is_held() {
    let mut h = harness_with_ruler("min_secs", &[]);
    for (held, dx) in [(0, 110.0), (90, 430.0)] {
        let p = ruler_point(&h, dx);
        let at = sample_at(h.state().engine.session(), timeline(&h), p.x);
        h.hover_at(p);
        h.drag_at(p);
        h.run_steps(held);
        h.drop_at(p);
        h.step();
        let edit = &h.state().engine.session().edit;
        assert_eq!((edit.playhead, edit.selection), (at, Range::point(at)), "held for {held} frames");
    }
}

/// Escape stops a drag along a timebase ruler where it is: a release after it, or in the same frame, changes nothing.
#[test]
fn escape_during_a_drag_along_a_timebase_ruler_keeps_the_range_last_shown() {
    for same_frame in [false, true] {
        let mut h = harness_with_ruler("min_secs", &[]);
        let [from, to, beyond] = [110.0, 430.0, 520.0].map(|dx| ruler_point(&h, dx));
        h.hover_at(from);
        h.drag_at(from);
        h.hover_at(to);
        h.step();
        let shown = h.state().engine.session().edit.clone();
        assert!(shown.selection.start < shown.selection.end, "the drag selects a range");
        let escape = egui::Event::Key { key: egui::Key::Escape, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        let release =
            egui::Event::PointerButton { pos: beyond, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE };
        h.input_mut().events.push(escape);
        if !same_frame {
            h.step();
        }
        h.input_mut().events.extend([egui::Event::PointerMoved(beyond), release]);
        h.run_steps(2);
        let edit = &h.state().engine.session().edit;
        assert_eq!((edit.selection, edit.playhead), (shown.selection, shown.playhead), "in the frame of the release: {same_frame}");
    }
}

/// A move in the same input as the release does not move where the drag ends, and a drag over the range already selected
/// still selects it: the clips selected before it are let go.
#[test]
fn a_drag_along_a_timebase_ruler_ends_where_the_button_came_up() {
    let clip = soundcraft_engine::demo::demo_engine().session().track_by_name("Kick").unwrap().clips()[0].id;
    let mut h = harness_with_ruler("min_secs", &[]);
    let [from, to, beyond] = [110.0, 430.0, 520.0].map(|dx| ruler_point(&h, dx));
    let s = h.state().engine.session_arc();
    let covered = Range::new(sample_at(&s, timeline(&h), from.x), sample_at(&s, timeline(&h), to.x));
    h.hover_at(from);
    h.drag_at(from);
    h.hover_at(to);
    h.step();
    assert_eq!(h.state().engine.session().edit.selection, covered, "the drag shows the range");
    h.state_mut().engine.execute("edit.select", &json!({"clips": [clip.0]})).unwrap();
    let release = egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.extend([release, egui::Event::PointerMoved(beyond)]);
    h.run_steps(2);
    let edit = &h.state().engine.session().edit;
    assert_eq!(edit.selection, covered, "the range ends where the button came up");
    assert!(edit.selected_clips.is_empty(), "the range selection lets the clips go: {:?}", edit.selected_clips);
}

/// A click locates where the button came up, not where the pointer moved to in the same input after it.
#[test]
fn a_click_on_a_timebase_ruler_locates_where_the_button_came_up() {
    let mut h = harness_with_ruler("min_secs", &[]);
    let [at, beyond] = [110.0, 520.0].map(|dx| ruler_point(&h, dx));
    let expected = sample_at(h.state().engine.session(), timeline(&h), at.x);
    h.hover_at(at);
    h.drag_at(at);
    h.step();
    let release = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.extend([release, egui::Event::PointerMoved(beyond)]);
    h.run_steps(2);
    assert_eq!(h.state().engine.session().edit.playhead, expected);
}

/// A session that replaces the one a drag began in ends the drag: its anchor is not a place in the new session.
#[test]
fn a_session_replaced_during_a_drag_along_a_timebase_ruler_ends_the_drag() {
    let mut h = harness_with_ruler("min_secs", &[]);
    let [from, to, beyond] = [110.0, 430.0, 520.0].map(|dx| ruler_point(&h, dx));
    h.hover_at(from);
    h.drag_at(from);
    h.hover_at(to);
    h.step();
    assert!(!h.state().engine.session().edit.selection.is_empty(), "the drag selects a range");
    h.state_mut().doc_epoch += 1;
    h.state_mut().engine.execute("edit.select", &json!({"start": 0})).unwrap();
    h.hover_at(beyond);
    h.step();
    h.drop_at(beyond);
    h.run_steps(2);
    assert_eq!(h.state().engine.session().edit.selection, Range::point(0), "the old anchor writes nothing in the new session");
}

/// Unlinked, a click on a timebase ruler moves where Play starts, and leaves what is selected for editing alone (#1925).
#[test]
fn an_unlinked_click_on_a_timebase_ruler_moves_only_the_timeline_selection() {
    let clip = soundcraft_engine::demo::demo_engine().session().track_by_name("Kick").unwrap().clips()[0].id;
    let commands =
        [("edit.select", json!({"start": 0})), ("options.link_timeline_edit", json!({"value": false})), ("edit.select", json!({"clips": [clip.0]}))];
    let mut h = harness_with_ruler("min_secs", &commands);
    let before = h.state().engine.session().edit.clone();
    let p = ruler_point(&h, 110.0);
    let at = sample_at(h.state().engine.session(), timeline(&h), p.x);
    click_with(&mut h, p, egui::Modifiers::NONE);
    let edit = &h.state().engine.session().edit;
    assert_eq!((edit.timeline_selection, h.state().position()), (Range::point(at), at));
    assert_eq!((edit.selection, &edit.selected_clips), (before.selection, &before.selected_clips), "the edit selection stays");
}

/// Unlinked, a drag along a ruler leaves what is selected for editing alone, and the ruler marks the range it set (#1925).
#[test]
fn an_unlinked_drag_along_a_timebase_ruler_sets_only_the_timeline_selection() {
    let _palette = crate::theme::lock_test_palette();
    let clip = soundcraft_engine::demo::demo_engine().session().track_by_name("Kick").unwrap().clips()[0].id;
    let commands = [("edit.select", json!({"clips": [clip.0]})), ("options.link_timeline_edit", json!({"value": false}))];
    let mut h = harness_with_ruler("min_secs", &commands);
    let before = h.state().engine.session().edit.clone();
    let (from, to) = (ruler_point(&h, 110.0), ruler_point(&h, 430.0));
    drag(&mut h, from, to);
    h.run_steps(2);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    assert_eq!(s.edit.timeline_selection, Range::new(sample_at(s, tl, from.x), sample_at(s, tl, to.x)));
    assert_eq!((s.edit.selection, &s.edit.selected_clips), (before.selection, &before.selected_clips), "the edit selection stays");
    let shapes: Vec<Shape> = h.output().shapes.iter().map(|c| c.shape.clone()).collect();
    let marked: Vec<_> = fills(&shapes)
        .into_iter()
        .filter(|(c, _)| *c == Tokens::current().accent)
        .map(|piece| extent(&[piece]))
        .filter(|(_, _, top, bottom)| (*top..=*bottom).contains(&from.y))
        .collect();
    let (start, end) = (x_of(s, tl, s.edit.timeline_selection.start), x_of(s, tl, s.edit.timeline_selection.end));
    assert!(marked.iter().any(|(_, right, ..)| (right - start).abs() < 0.01), "no marker at the start, {start}: {marked:?}");
    assert!(marked.iter().any(|(left, ..)| (left - end).abs() < 0.01), "no marker at the end, {end}: {marked:?}");
}

#[test]
fn alt_click_on_a_marker_deletes_it() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec!["markers".into()];
    engine.execute("markers.add", &json!({"at": 48_000, "name": "Alt-delete me"})).unwrap();
    let mut h = harness_with(engine);
    let s = h.state().engine.session_arc();
    let marker = s.markers.iter().find(|m| m.name == "Alt-delete me").unwrap();
    let at = pos2(x_of(&s, timeline(&h), marker.start), timeline(&h).min.y - RULER_ROW);
    let before = s.markers.len();

    click_with(&mut h, at, egui::Modifiers::ALT);

    assert_eq!(h.state().engine.session().markers.len(), before - 1);
    assert!(!h.state().engine.session().markers.iter().any(|m| m.name == "Alt-delete me"));
}

/// #1685: dragging a marker on its ruler moves it, as one undo step; a drag from empty ruler moves none.
#[test]
fn dragging_a_marker_on_its_ruler_moves_it() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec!["markers".into()];
    engine.execute("markers.add", &json!({"at": 48_000, "name": "Drag me"})).unwrap();
    let mut h = harness_with(engine);
    let start_of = |h: &Harness<SoundApp>| h.state().engine.session().markers.iter().find(|m| m.name == "Drag me").map(|m| m.start);
    let s = h.state().engine.session_arc();
    let x = x_of(&s, timeline(&h), 48_000);
    let y = timeline(&h).min.y - RULER_ROW;
    let before: Vec<_> = s.markers.iter().map(|m| m.start).collect();

    // From empty ruler, well clear of every marker and its name: nothing moves.
    let on_a_name = |px: f32| s.markers.iter().any(|m| name_extent(&h, &m.name).is_some_and(|(text, _)| text.expand(8.0).x_range().contains(px)));
    let clear = (0..)
        .map(|k| x + 40.0 + 30.0 * k as f32)
        .find(|cx| {
            !on_a_name(*cx)
                && s.markers
                    .iter()
                    .all(|m| (x_of(&s, timeline(&h), m.start) - cx).abs() > 20.0 && (x_of(&s, timeline(&h), m.start) - cx - 120.0).abs() > 20.0)
        })
        .unwrap();
    drag(&mut h, pos2(clear, y), pos2(clear + 120.0, y));
    let after: Vec<_> = h.state().engine.session().markers.iter().map(|m| m.start).collect();
    assert_eq!(after, before, "a drag that grabs no marker moves none");

    // Escape cancels the drag: the release that follows does not drop the marker.
    start_drag(&mut h, pos2(x, y));
    h.hover_at(pos2(x + 120.0, y));
    h.step();
    h.key_press(egui::Key::Escape);
    h.drop_at(pos2(x + 120.0, y));
    h.step();
    assert_eq!(start_of(&h), Some(48_000), "a drag cancelled with Escape leaves the marker where it was");

    // Only the primary button drags a marker: a right-button drag leaves it where it was.
    let button = |h: &mut Harness<SoundApp>, pos: Pos2, pressed: bool| {
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    };
    h.hover_at(pos2(x, y));
    button(&mut h, pos2(x, y), true);
    for k in 1..=8 {
        h.hover_at(pos2(x + 15.0 * k as f32, y));
    }
    button(&mut h, pos2(x + 120.0, y), false);
    assert_eq!(start_of(&h), Some(48_000), "a right-button drag leaves the marker where it was");

    drag(&mut h, pos2(x, y), pos2(x + 120.0, y));
    let moved = start_of(&h).unwrap();
    assert!(moved > 48_000, "the marker follows the drag to the right: {moved}");

    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(start_of(&h), Some(48_000), "one undo puts the marker back");
}

/// #3076: a name held at the view's left edge does not drag its marker while the flag is out of view.
#[test]
fn dragging_a_held_name_moves_its_marker_only_with_the_flag_in_view() {
    let at = 480_000;
    for flag_in_view in [false, true] {
        let mut engine = soundcraft_engine::Engine::default();
        engine.session_mut().edit.rulers = vec!["markers".into()];
        let spp = 400.0;
        engine.session_mut().edit.zoom.samples_per_px = spp;
        let scroll = if flag_in_view { at - (100.0 * spp) as i64 } else { at + (200.0 * spp) as i64 };
        engine.session_mut().edit.zoom.scroll = scroll;
        engine.execute("markers.add", &json!({"at": at, "name": "Held"})).unwrap();
        // A later marker keeps the first one's band running into the view.
        engine.execute("markers.add", &json!({"at": scroll + (600.0 * spp) as i64, "name": "Next"})).unwrap();
        let mut h = harness_with(engine);
        let start_of = |h: &Harness<SoundApp>| h.state().engine.session().markers.iter().find(|m| m.name == "Held").map(|m| m.start);
        let (text, _) = name_extent(&h, "Held").expect("the name shows");
        let from = pos2(text.center().x, timeline(&h).min.y - RULER_ROW);

        drag(&mut h, from, from + vec2(120.0, 0.0));
        let start = start_of(&h).unwrap();
        if flag_in_view {
            assert!(start > at, "dragging the name of a marker in view moves it: {start}");
        } else {
            assert_eq!(start, at, "a marker out of view stays put");
        }
    }
}

/// #1685: dragging a tempo change on its ruler moves it as one undo step, Escape cancels the drag,
/// the first tempo stays put, and Alt-click removes a change.
#[test]
fn dragging_a_tempo_change_on_its_ruler_moves_it() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec!["tempo".into()];
    engine.execute("event.tempo", &json!({"at": 96_000, "bpm": 90.0})).unwrap();
    let mut h = harness_with(engine);
    let starts = |h: &Harness<SoundApp>| {
        let s = h.state().engine.session_arc();
        s.tempo.tempos().iter().map(|e| s.tempo.tick_to_samples(e.tick, s.sample_rate)).collect::<Vec<_>>()
    };
    let s = h.state().engine.session_arc();
    let y = timeline(&h).min.y - RULER_ROW;
    let x = x_of(&s, timeline(&h), 96_000) + 3.0;
    let before = starts(&h);

    // The first tempo, and empty ruler: nothing moves.
    let first = x_of(&s, timeline(&h), 0) + 3.0;
    drag(&mut h, pos2(first, y), pos2(first + 60.0, y));
    drag(&mut h, pos2(x + 100.0, y), pos2(x + 200.0, y));
    assert_eq!(starts(&h), before, "a drag that grabs no movable change moves none");

    start_drag(&mut h, pos2(x, y));
    h.hover_at(pos2(x + 120.0, y));
    h.step();
    h.key_press(egui::Key::Escape);
    h.drop_at(pos2(x + 120.0, y));
    h.step();
    assert_eq!(starts(&h), before, "Escape leaves the change where it was");

    // A script puts another tempo there while it is held: that one stays.
    start_drag(&mut h, pos2(x, y));
    h.hover_at(pos2(x + 120.0, y));
    h.step();
    h.state_mut().run("event.tempo", json!({"at": 96_000, "bpm": 70.0})).unwrap();
    h.step();
    h.drop_at(pos2(x + 120.0, y));
    h.step();
    assert_eq!(starts(&h), before, "a tempo set meanwhile is not the one held");

    drag(&mut h, pos2(x, y), pos2(x + 120.0, y));
    let moved = starts(&h);
    assert_eq!(moved.len(), before.len());
    assert!(moved[1] > before[1], "the change follows the drag to the right: {moved:?}");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(starts(&h), before, "one undo puts it back");

    h.step();
    click_with(&mut h, pos2(x, y), egui::Modifiers::ALT);
    assert_eq!(starts(&h), before[..1], "Alt-click removes the change");
}

/// A press between two close markers drags the one nearest the pointer, not the first one in reach.
#[test]
fn dragging_between_close_markers_moves_the_nearest() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec!["markers".into()];
    let spp = engine.session().edit.zoom.samples_per_px;
    let near_at = 48_000 + (4.0 * spp) as i64;
    engine.execute("markers.add", &json!({"at": 48_000, "name": "Earlier"})).unwrap();
    engine.execute("markers.add", &json!({"at": near_at, "name": "Later"})).unwrap();
    let mut h = harness_with(engine);
    let start_of = |h: &Harness<SoundApp>, name: &str| h.state().engine.session().markers.iter().find(|m| m.name == name).map(|m| m.start);
    let s = h.state().engine.session_arc();
    let x = x_of(&s, timeline(&h), near_at);
    assert!((x - x_of(&s, timeline(&h), 48_000)).abs() < 8.0, "both markers are in reach of the press");
    let y = timeline(&h).min.y - RULER_ROW;

    drag(&mut h, pos2(x, y), pos2(x + 120.0, y));
    assert!(start_of(&h, "Later").unwrap() > near_at, "the marker under the pointer moves");
    assert_eq!(start_of(&h, "Earlier"), Some(48_000), "the other marker in reach stays put");
}

/// In Grid mode a drag that slides only a pixel or two sideways leaves an off-grid marker where it was.
#[test]
fn a_nearly_straight_down_marker_drag_keeps_an_off_grid_marker_in_place() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec!["markers".into()];
    engine.session_mut().edit.edit_mode = soundcraft_model::EditMode::Grid;
    let at = 48_123;
    assert_ne!(engine.session().snap_to_grid(at), at, "the marker starts off the grid");
    engine.execute("markers.add", &json!({"at": at, "name": "Off grid"})).unwrap();
    let mut h = harness_with(engine);
    let s = h.state().engine.session_arc();
    let x = x_of(&s, timeline(&h), at);
    let y = timeline(&h).min.y - RULER_ROW;

    drag(&mut h, pos2(x, y), pos2(x + 2.0, y + 40.0));
    let start = h.state().engine.session().markers.iter().find(|m| m.name == "Off grid").map(|m| m.start);
    assert_eq!(start, Some(at), "a drag that wobbles a little on its way down does not snap the marker");
}

/// An Alt-click deletes the marker; it doesn't pick it for the Color Palette, so the one picked before stays picked.
/// A plain click, which recalls the marker, does pick it.
#[test]
fn alt_click_delete_leaves_the_palette_pick_alone() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec!["markers".into()];
    engine.execute("markers.add", &json!({"at": 1_200_000, "name": "Alt-delete me"})).unwrap();
    engine.execute("markers.add", &json!({"at": 1_300_000, "name": "Pick me"})).unwrap();
    let mut h = harness_with(engine);
    // Both are well right of the palette window, which opens over the left of the timeline.
    let id_of = |h: &Harness<'_, SoundApp>, name: &str| h.state().engine.session().markers.iter().find(|m| m.name == name).map(|m| m.id.0);
    // Where the marker's flag is, measured with the palette open, since it can move the timeline.
    let at_of = |h: &Harness<'_, SoundApp>, name: &str| {
        let s = h.state().engine.session_arc();
        let m = s.markers.iter().find(|m| m.name == name).unwrap();
        pos2(x_of(&s, timeline(h), m.start), timeline(h).min.y - RULER_ROW)
    };
    let picked = id_of(&h, "Pick me");
    let app = h.state_mut();
    app.ui.show_color_palette = true;
    app.ui.color_palette_target = crate::panels::PaletteTarget::Markers;
    app.ui.color_palette_item = picked;
    h.run_steps(2);

    let at = at_of(&h, "Alt-delete me");
    click_with(&mut h, at, egui::Modifiers::ALT);
    assert_eq!(id_of(&h, "Alt-delete me"), None, "the Alt-click deleted the marker");
    assert_eq!(h.state().ui.color_palette_item, picked, "and left the palette's pick alone");

    h.state_mut().ui.color_palette_item = None;
    let at = at_of(&h, "Pick me");
    click_with(&mut h, at, egui::Modifiers::NONE);
    assert_eq!(h.state().ui.color_palette_item, picked, "a plain click picks the marker");
}

#[test]
fn short_track_name_is_centered_and_long_name_is_shortened_and_centered() {
    let mut h = harness(2);
    let s = h.state().engine.session_arc();
    let first = s.tracks[0].id.0;
    let second = s.tracks[1].id.0;
    let long = "A Very Long Track Name That Exceeds Header Width";
    h.state_mut().run("track.rename", json!({"track": first, "name": "Vocal"})).unwrap();
    h.state_mut().run("track.rename", json!({"track": second, "name": long})).unwrap();
    h.step();

    let r0 = row(&h, 0);
    let r1 = row(&h, 1);

    let first_text = h.output().shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text() == "Vocal" && s.clip_rect.intersects(r0) => Some((t.pos, t.galley.size())),
        _ => None,
    });
    // The long name's plate is its clip rect: the one text in the second header clipped to less than it.
    let long_text = h.output().shapes.iter().find_map(|s| match &s.shape {
        Shape::Text(t) if t.galley.text().starts_with("AV") && s.clip_rect.intersects(r1) => Some((t, s.clip_rect)),
        _ => None,
    });

    let (first_pos, first_size) = first_text.expect("short track name should be rendered in edit header");
    let (long_text, plate) = long_text.expect("long track name should be rendered shortened in edit header");

    assert!(long_text.galley.text().len() < long.len(), "{:?} is shortened", long_text.galley.text());
    assert!(plate.contains_rect(long_text.visual_bounding_rect()), "{:?} fits its plate", long_text.galley.text());
    let long_center_x = long_text.visual_bounding_rect().center().x;
    assert!((long_center_x - plate.center().x).abs() <= 1.0, "shortened name should be centered (center was at {long_center_x})");
    let first_center_x = first_pos.x + first_size.x * 0.5;
    assert!((first_center_x - (r0.min.x + 64.5)).abs() <= 0.1, "short name should be centered (center was at {first_center_x})");
}

/// #1969: the L and R boxes stay inside the ruler row and apart, beside their own lines, also at the
/// row's edges and with inverted locators (L after R). A locator outside the row has none.
#[test]
fn locator_boxes_stay_in_the_ruler_and_apart() {
    let row = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 17.0));
    for (l, r) in [(100.0, 200.0), (150.0, 150.0), (200.0, 190.0), (0.0, 3.0), (400.0, 397.0), (0.0, 0.0), (400.0, 400.0)] {
        let [Some(lb), Some(rb)] = locator_boxes(l, r, row) else { panic!("two boxes for L {l}, R {r}") };
        assert!(row.contains_rect(lb) && row.contains_rect(rb), "boxes inside the row for L {l}, R {r}");
        assert!(!lb.intersects(rb), "boxes apart for L {l}, R {r}");
    }
    let [Some(lb), Some(rb)] = locator_boxes(100.0, 200.0, row) else { panic!("two boxes in order") };
    assert!(lb.max.x <= 100.0 && rb.min.x >= 200.0, "in order, L's box is left of L and R's right of R");
    let [Some(lb), Some(rb)] = locator_boxes(200.0, 190.0, row) else { panic!("two boxes inverted") };
    assert!(lb.min.x >= 200.0 && rb.max.x <= 190.0, "inverted, each box goes on its outer side");
    for x in [-3.0, 403.0] {
        let [lb, rb] = locator_boxes(x, 100.0, row);
        assert!(lb.is_none() && rb.is_some(), "no L box for L out of view at {x}");
        let [lb, rb] = locator_boxes(100.0, x, row);
        assert!(lb.is_some() && rb.is_none(), "no R box for R out of view at {x}");
    }
    assert_eq!(locator_boxes(-3.0, 0.0, row)[1], locator_boxes(-100.0, 0.0, row)[1], "a hidden L takes no room from R");
}

/// On macOS a drag on the status bar moves the window, as the title bar does; a drag that starts on
/// the dock tabs just above it does not.
#[cfg(target_os = "macos")]
#[test]
fn dragging_the_status_bar_moves_the_window() {
    use egui::PointerButton;
    let drag_sends_start_drag = |at: Pos2, button| {
        let mut h = harness_with(soundcraft_engine::demo::demo_engine());
        let mut sent = false;
        // kittest runs one frame per queued event and keeps only the last frame's output.
        for step in 0..4 {
            if step == 0 {
                h.event(egui::Event::PointerButton { pos: at, button, pressed: true, modifiers: egui::Modifiers::NONE });
            } else {
                h.hover_at(at + vec2(10.0 * step as f32, 0.0));
            }
            h.step();
            sent |= h.output().viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::StartDrag));
        }
        sent
    };
    // The harness window is 900 high; the status bar is the bottom 22 points, the dock tabs the 22 above it.
    let midi_tab = pos2(40.0, 900.0 - 22.0 - 11.0);
    let below_tabs = pos2(400.0, 900.0 - 11.0);
    assert!(drag_sends_start_drag(below_tabs, PointerButton::Primary), "the status bar should move the window");
    assert!(!drag_sends_start_drag(midi_tab, PointerButton::Primary), "a dock tab keeps its own press");
    for button in [PointerButton::Secondary, PointerButton::Middle] {
        assert!(!drag_sends_start_drag(below_tabs, button), "{button:?} should leave the window in place");
    }
}

/// The clip menu offers split and join only where they would act on the edit selection (storytold/soundcraft#1678).
#[test]
fn clip_menu_offers_split_and_join_by_selection() {
    use soundcraft_model::{ChannelFormat, SourceId, TrackKind};
    // One track: two clips from different files side by side, then two split pieces of one file.
    let mut s = Session::default();
    let t = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let mut ids = Vec::new();
    for (src, offset, start) in [(1, 0, 0), (2, 0, 1_000), (3, 0, 5_000), (3, 1_000, 6_000)] {
        let id = s.new_clip_id();
        s.track_mut(t).and_then(Track::playlist_mut).unwrap().clips.push(Clip::audio(id, "c", SourceId(src), offset, start, 1_000));
        ids.push(id);
    }
    let [a, b, c, d] = [ids[0], ids[1], ids[2], ids[3]];
    let items = |s: &Session, clicked| super::input::clip_edit_items(s, clicked).into_iter().map(|(_, id)| id).collect::<Vec<_>>();
    let select = |s: &mut Session, start, end| {
        s.edit.selected_tracks = vec![t];
        s.edit.selected_clips.clear();
        s.edit.selection = Range::new(start, end);
    };

    // An insertion point inside a clip: split it, nothing to join.
    select(&mut s, 500, 500);
    assert_eq!(items(&s, a), vec!["edit.separate"]);
    // A clip outside the selection gets none of them.
    assert!(items(&s, b).is_empty());
    // Separate leaves a locked clip whole, so the menu does not offer it there.
    for lock in [(|c: &mut Clip| c.time_locked = true) as fn(&mut Clip), |c: &mut Clip| c.edit_locked = true] {
        let mut locked = s.clone();
        lock(&mut locked.track_mut(t).and_then(Track::playlist_mut).unwrap().clips[0]);
        assert!(!items(&locked, a).contains(&"edit.separate"));
    }
    // A range over two clips from different files: Consolidate joins them; Heal cannot and Separate is hidden.
    select(&mut s, 0, 2_000);
    assert_eq!(items(&s, b), vec!["edit.consolidate"]);
    // Consolidate refuses a range that holds a locked clip, so the menu does not offer it then.
    for lock in [(|c: &mut Clip| c.time_locked = true) as fn(&mut Clip), |c: &mut Clip| c.edit_locked = true] {
        let mut locked = s.clone();
        lock(&mut locked.track_mut(t).and_then(Track::playlist_mut).unwrap().clips[0]);
        assert!(!items(&locked, b).contains(&"edit.consolidate"));
    }
    // An insertion point on the seam of two pieces of one file: Heal joins them.
    select(&mut s, 6_000, 6_000);
    assert!(items(&s, d).contains(&"edit.heal"));
    assert!(!items(&s, c).contains(&"edit.consolidate"));
    // Heal refuses a seam with a fade on it, so the menu does not offer it there.
    let mut faded = s.clone();
    faded.find_clip_mut(c).unwrap().fade_out.len = 100;
    assert!(!items(&faded, d).contains(&"edit.heal"));
    // Consolidate skips a selected video track, so neither its clips nor their locks count: beside an audio track
    // with clips to join the menu offers it, beside one with a single clip or on its own it does not.
    let v = s.add_track(TrackKind::Video, ChannelFormat::Mono, None);
    for (src, start) in [(4, 0), (5, 1_000)] {
        let id = s.new_clip_id();
        s.track_mut(v).and_then(Track::playlist_mut).unwrap().clips.push(Clip::video(id, "v", SourceId(src), 0, start, 1_000));
    }
    s.track_mut(v).and_then(Track::playlist_mut).unwrap().clips[0].time_locked = true;
    let picture = s.track(v).unwrap().clips()[1].id;
    select(&mut s, 0, 2_000);
    s.edit.selected_tracks.push(v);
    assert!(items(&s, b).contains(&"edit.consolidate"));
    s.edit.selection = Range::new(1_000, 2_000);
    assert!(!items(&s, b).contains(&"edit.consolidate"));
    s.edit.selection = Range::new(0, 2_000);
    s.edit.selected_tracks = vec![v];
    assert!(!items(&s, picture).contains(&"edit.consolidate"));
    // A selected clip the selection no longer reaches: clicking another track's name keeps the clip selected, and
    // Separate would cut that track's clip instead.
    let t2 = s.add_track(TrackKind::Audio, ChannelFormat::Mono, None);
    let long = s.new_clip_id();
    s.track_mut(t2).and_then(Track::playlist_mut).unwrap().clips.push(Clip::audio(long, "e", SourceId(6), 0, 0, 2_000));
    select(&mut s, 0, 1_000);
    s.edit.selected_clips = vec![a];
    s.edit.selected_tracks = vec![t2];
    assert!(items(&s, a).is_empty());
}

/// One audio track with clips A (from 48_000, `a_len` long) and B (144_000..240_000), both from a
/// 10 s file, in view at 400 samples a pixel, with the Trim tool in `mode`. A 96_000 long butts B.
fn trim_harness(mode: &str, a_len: Samples) -> (Harness<'static, SoundApp>, ClipId, ClipId) {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 1})).unwrap();
    let s = engine.session_mut();
    s.sources.push(soundcraft_model::Source {
        id: soundcraft_model::SourceId(900),
        name: "src".into(),
        path: "src.wav".into(),
        channels: 1,
        frames: 480_000,
        sample_rate: 48_000,
        format: soundcraft_model::FileFormat::Wav,
        media_identity: None,
        original_media_identity: None,
        reference: Default::default(),
        time_reference: 0,
        unsaved: false,
    });
    let (a, b) = (s.new_clip_id(), s.new_clip_id());
    let src = soundcraft_model::SourceId(900);
    let pl = s.tracks[0].playlist_mut().unwrap();
    pl.clips.push(Clip::audio(a, "A", src, 48_000, 48_000, a_len));
    pl.clips.push(Clip::audio(b, "B", src, 0, 144_000, 96_000));
    engine.execute("edit.tool", &json!({"tool": "trim"})).unwrap();
    engine.execute("edit.mode", &json!({"mode": mode})).unwrap();
    engine.execute("view.zoom_set", &json!({"samples_per_px": 400})).unwrap();
    engine.execute("view.scroll", &json!({"to": 0})).unwrap();
    (harness_with(engine), a, b)
}

/// Press at `from` and move to `to` without releasing.
fn hold_drag(h: &mut Harness<SoundApp>, from: Pos2, to: Pos2) {
    h.hover_at(from);
    h.drag_at(from);
    for k in 1..=6 {
        h.hover_at(from + (to - from) * (k as f32 / 6.0));
    }
    h.step();
}

fn clip_x(h: &Harness<SoundApp>, at: Samples) -> f32 {
    x_of(h.state().engine.session(), timeline(h), at)
}

/// Indices and rects of the clip bodies painted in row 0 that start at `x0`.
fn clip_bodies(h: &Harness<SoundApp>, x0: f32) -> Vec<(usize, Rect)> {
    let r = row(h, 0);
    h.output()
        .shapes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match &c.shape {
            Shape::Rect(b)
                if b.fill.a() > 0
                    && (b.rect.min.x - x0).abs() < 1.0
                    && b.rect.height() > 20.0
                    && r.contains(b.rect.center())
                    && b.rect.width() > 4.0 =>
            {
                Some((i, b.rect))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn the_clip_outline_covers_aligned_bar_and_subdivision_lines() {
    let (mut h, _, _) = trim_harness("slip", 96_000);
    let s = h.state_mut().engine.session_mut();
    let quarter = soundcraft_time::TICKS_PER_QUARTER;
    let end_of_bar = s.tempo.tick_to_samples(4 * quarter, s.sample_rate);
    let next_beat = s.tempo.tick_to_samples(5 * quarter, s.sample_rate);
    s.edit.grid = GridValue::Note { value: NoteValue::Quarter, dotted: false, triplet: false };
    s.edit.grid_lines = true;
    let clips = &mut s.tracks[0].playlist_mut().unwrap().clips;
    clips.truncate(1);
    clips[0].start = end_of_bar;
    clips[0].length = next_beat - end_of_bar;

    for opacity in [0, 100] {
        h.state_mut().run("ui.theme.adjust", json!({"setting": "grid_opacity_on_clips", "value": opacity})).unwrap();
        h.run_steps(2);
        let s = h.state().engine.session();
        let track = &s.tracks[0];
        let tl = timeline(&h);
        let lane = lane_rect(s, track, row(&h, 0), tl);
        let r = super::clips::clip_rect(s, tl, lane, &track.clips()[0]);
        let shapes = &h.output().shapes;
        let outlines: Vec<_> = shapes
            .iter()
            .enumerate()
            .filter_map(|(i, shape)| {
                matches!(&shape.shape, Shape::Rect(edge) if edge.rect == r && edge.stroke.color == super::clips::CLIP_OUTLINE).then_some(i)
            })
            .collect();
        assert_eq!(outlines.len(), 1, "one outline at {opacity}%");
        for x in [r.min.x, r.max.x] {
            let line = shapes
                .iter()
                .rposition(|shape| {
                    shape.clip_rect.y_range().contains(lane.center().y)
                        && matches!(&shape.shape, Shape::LineSegment { points: [a, b], .. }
                        if a.x == x && b.x == x && a.y == lane.min.y && b.y == lane.max.y)
                })
                .expect("a grid stroke is aligned with the clip edge");
            assert!(line < outlines[0], "the outline covers the grid at {x}, {opacity}%");
        }
    }
}

#[test]
fn a_trim_drag_paints_the_clip_it_will_leave_without_changing_the_session() {
    let (mut h, a, b) = trim_harness("slip", 96_000);
    let s = h.state().engine.session_arc();
    let (old_a, old_b) = (s.find_clip(a).unwrap().1.clone(), s.find_clip(b).unwrap().1.clone());
    let xb = clip_x(&h, old_b.start);
    let seam = |h: &Harness<SoundApp>| {
        h.output().shapes.iter().any(|c| {
            matches!(&c.shape, Shape::Rect(r) if r.stroke.color == super::clips::CLIP_OUTLINE
                && (r.rect.min.x - xb).abs() < 0.5 && r.corner_radius.nw == 0 && r.corner_radius.sw == 0)
        })
    };
    assert!(seam(&h), "butted clips share a seam");
    let from = pos2(clip_x(&h, old_a.end()) - 2.0, row(&h, 0).center().y);
    hold_drag(&mut h, from, from - vec2(60.0, 0.0));
    let s = h.state().engine.session_arc();
    assert_eq!(s.find_clip(a).unwrap().1, &old_a, "the session changes only on release");
    let preview = super::clips::trim_drag_preview(&s, &old_a, h.state().gesture.as_ref()).expect("a trim drag previews its clip");
    assert!(preview.end() < old_a.end() && preview.start == old_a.start);
    let body_end = clip_bodies(&h, clip_x(&h, old_a.start)).iter().map(|(_, r)| r.max.x).fold(f32::MIN, f32::max);
    assert!((body_end - clip_x(&h, preview.end())).abs() < 1.5, "A is painted ending at the dragged edge: {body_end}");
    // B no longer butts A, so no seam is drawn at its start.
    assert!(!seam(&h), "the seam follows the previewed edge");
    h.drop_at(from - vec2(60.0, 0.0));
    h.step();
    assert_eq!(h.state().engine.session().find_clip(a).unwrap().1, &preview, "no jump on release");
}

#[test]
fn a_trim_drag_draws_no_gain_line_past_the_previewed_edge() {
    let (mut h, a, _) = trim_harness("slip", 96_000);
    {
        let s = h.state_mut().engine.session_mut();
        s.edit.set_flag("view.clip.gain_line", true);
        let c = s.tracks[0].playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == a).unwrap();
        // A breakpoint at 80 000 of 96 000, which the trim below cuts away.
        c.gain_env = vec![(80_000, -6.0)];
    }
    h.step();
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.end()) - 2.0, row(&h, 0).center().y);
    hold_drag(&mut h, from, from - vec2(120.0, 0.0));
    let s = h.state().engine.session_arc();
    let preview = super::clips::trim_drag_preview(&s, &old_a, h.state().gesture.as_ref()).unwrap();
    assert!(preview.end() < old_a.start + 80_000, "the breakpoint is past the previewed end");
    let end = clip_x(&h, preview.end());
    // The gain line's ink on an unselected and on a selected body.
    let inks = [super::clips::mark_ink(super::clips::GAIN_LINE_ALPHA), super::clips::MARK_CORE, super::clips::MARK_HALO];
    let gain = |c: Color32| inks.contains(&c);
    let r = row(&h, 0);
    let mut drawn = 0;
    for c in &h.output().shapes {
        let ours = match &c.shape {
            Shape::Circle(k) => gain(k.fill) && r.contains(k.center),
            Shape::Path(p) => matches!(p.stroke.color, egui::epaint::ColorMode::Solid(c) if gain(c)) && p.points.iter().any(|q| r.contains(*q)),
            _ => false,
        };
        if ours {
            drawn += 1;
            assert!(c.clip_rect.max.x <= end + 1.0, "gain line shape may show past the previewed end at {end}: {:?}", c.clip_rect);
        }
    }
    assert!(drawn > 0, "the gain line is drawn");
}

#[test]
fn a_shuffle_extension_draws_the_trimmed_clip_over_its_neighbour() {
    let (mut h, a, b) = trim_harness("shuffle", 96_000);
    let s = h.state().engine.session_arc();
    let (old_a, old_b) = (s.find_clip(a).unwrap().1.clone(), s.find_clip(b).unwrap().1.clone());
    let from = pos2(clip_x(&h, old_a.end()) - 2.0, row(&h, 0).center().y);
    hold_drag(&mut h, from, from + vec2(60.0, 0.0));
    let preview = super::clips::trim_drag_preview(&s, &old_a, h.state().gesture.as_ref()).unwrap();
    assert!(preview.end() > old_a.end(), "Shuffle lets the end grow");
    // Each clip's body is the first shape painted at its start; A's own overlays follow it.
    let body = |x: f32| clip_bodies(&h, x).first().map(|(i, _)| *i).unwrap();
    assert!(body(clip_x(&h, old_a.start)) > body(clip_x(&h, old_b.start)), "A is painted after B, over it");
    let a_body = clip_bodies(&h, clip_x(&h, old_a.start))[0].1;
    assert!((a_body.max.x - clip_x(&h, preview.end())).abs() < 1.5, "A is painted to its new end");
    h.drop_at(from + vec2(60.0, 0.0));
    h.step();
    let s = h.state().engine.session();
    assert_eq!(s.find_clip(a).unwrap().1, &preview, "A keeps the previewed edges");
    assert_eq!(s.find_clip(b).unwrap().1.start, old_b.start + (preview.end() - old_a.end()), "B is pushed along by the extension");
}

#[test]
fn outside_shuffle_a_trim_keeps_the_lanes_stacking() {
    // A overlaps B's start; trimming A's start in Slip leaves B drawn over A, as after release.
    let (mut h, a, b) = trim_harness("slip", 112_000);
    let s = h.state().engine.session_arc();
    let (old_a, old_b) = (s.find_clip(a).unwrap().1.clone(), s.find_clip(b).unwrap().1.clone());
    let from = pos2(clip_x(&h, old_a.start) + 2.0, row(&h, 0).center().y);
    hold_drag(&mut h, from, from + vec2(20.0, 0.0));
    let preview = super::clips::trim_drag_preview(&s, &old_a, h.state().gesture.as_ref()).unwrap();
    assert!(preview.start > old_a.start, "the start moved in");
    let body = |x: f32| clip_bodies(&h, x).first().map(|(i, _)| *i).unwrap();
    assert!(body(clip_x(&h, old_b.start)) > body(clip_x(&h, preview.start)), "B stays over A");
}

#[test]
fn a_trim_dragged_back_to_where_it_started_changes_nothing() {
    let (mut h, a, _) = trim_harness("slip", 96_000);
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    // The edge follows the pointer, so grab just inside it and come back to the edge itself.
    let edge = pos2(clip_x(&h, old_a.end()), row(&h, 0).center().y);
    let away = edge - vec2(60.0, 0.0);
    hold_drag(&mut h, edge - vec2(2.0, 0.0), away);
    for k in 1..=6 {
        h.hover_at(away + (edge - away) * (k as f32 / 6.0));
    }
    h.step();
    let s = h.state().engine.session_arc();
    let preview = super::clips::trim_drag_preview(&s, &old_a, h.state().gesture.as_ref()).unwrap();
    assert_eq!(preview, old_a, "back at the edge, the preview is the clip as it was");
    h.drop_at(edge);
    h.step();
    assert_eq!(h.state().engine.session().find_clip(a).unwrap().1, &old_a);
}

/// Whether a drag's white line stands at `x` in the first track's lane. The toolbar has white lines too, in its icons.
fn marked_at(h: &Harness<SoundApp>, x: f32) -> bool {
    let y = row(h, 0).center().y;
    let is_mark = |[a, b]: &[Pos2; 2], stroke: &Stroke| {
        stroke.color == Color32::WHITE && (a.x - x).abs() < 0.5 && (b.x - x).abs() < 0.5 && a.y.min(b.y) <= y && a.y.max(b.y) >= y
    };
    h.output().shapes.iter().any(|c| matches!(&c.shape, Shape::LineSegment { points, stroke } if is_mark(points, stroke)))
}

#[test]
fn a_spot_mode_trim_drag_also_marks_the_dragged_position() {
    let (mut h, a, _) = trim_harness("spot", 96_000);
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.end()) - 2.0, row(&h, 0).center().y);
    // Past B, which stops the edge where it is.
    hold_drag(&mut h, from, from + vec2(80.0, 0.0));
    let Some(Gesture::TrimEnd { to, .. }) = h.state().gesture.clone() else { panic!("not trimming") };
    assert!(to > old_a.end());
    assert!(marked_at(&h, clip_x(&h, to)), "the line marks where the Spot dialog will open");
}

#[test]
fn a_spot_mode_trim_past_the_other_edge_marks_one_sample_in() {
    let (mut h, a, _) = trim_harness("spot", 96_000);
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.end()) - 2.0, row(&h, 0).center().y);
    let to = pos2(clip_x(&h, old_a.start) - 40.0, from.y);
    hold_drag(&mut h, from, to);
    assert!(marked_at(&h, clip_x(&h, old_a.start + 1)), "the line stops a sample after the clip's start, where the dialog opens");
    assert!(!marked_at(&h, to.x), "not at the pointer");
    h.drop_at(to);
    h.step();
    assert_eq!(h.state().engine.session().find_clip(a).unwrap().1, &old_a, "Spot mode waits for the dialog");
    let Some(crate::dialogs::Dialog::Spot(spot)) = &h.state().dialogs.open else { panic!("the Spot dialog opens") };
    assert_eq!((spot.start, spot.start + spot.len), (old_a.start, old_a.start + 1), "it shows the end the line marked");
}

#[test]
fn a_trim_onto_a_neighbours_start_keeps_the_stacking_release_gives() {
    // A, starting first and overlapping B, has the higher id; its start is trimmed onto B's.
    let (mut h, a, b) = trim_harness("slip", 112_000);
    let a2 = h.state_mut().engine.session_mut().new_clip_id();
    assert!(a2.0 > b.0);
    h.state_mut().engine.session_mut().tracks[0].playlist_mut().unwrap().clips.iter_mut().find(|c| c.id == a).unwrap().id = a2;
    h.step();
    let a_start = h.state().engine.session().find_clip(a2).unwrap().1.start;
    let from = pos2(clip_x(&h, a_start) + 2.0, row(&h, 0).center().y);
    let to = pos2(clip_x(&h, 144_000) + 2.0, from.y);
    hold_drag(&mut h, from, to);
    // Put B's start where the dragged edge is, so the two share a start.
    let Some(Gesture::TrimStart { to: edge, .. }) = h.state().gesture.clone() else { panic!("not trimming") };
    let pl = h.state_mut().engine.session_mut().tracks[0].playlist_mut().unwrap();
    pl.clips.iter_mut().find(|c| c.id == b).unwrap().start = edge;
    pl.sort();
    h.hover_at(to);
    h.step();
    // Which of the two bodies starting there is painted last: true for A, the shorter.
    let a_on_top = |h: &Harness<SoundApp>| {
        let bodies = clip_bodies(h, clip_x(h, edge));
        let a_at = bodies.iter().position(|(_, r)| r.width() < 60.0).expect("A is painted at B's start");
        let b_at = bodies.iter().position(|(_, r)| r.width() > 200.0).expect("B is painted");
        bodies[a_at].0 > bodies[b_at].0
    };
    assert_eq!(h.state().engine.session().find_clip(a2).unwrap().1.start, a_start, "not yet trimmed");
    let during = a_on_top(&h);
    h.drop_at(to);
    h.step();
    assert_eq!(h.state().engine.session().find_clip(a2).unwrap().1.start, edge);
    assert_eq!(a_on_top(&h), during, "the stacking does not flip on release");
}

/// The live regions announcing `message`: polite status nodes, as screen readers hear them.
fn said(h: &Harness<SoundApp>, message: &str) -> Vec<String> {
    use egui_kittest::kittest::{NodeT, Queryable};
    h.query_all_by_role(egui::accesskit::Role::Status)
        .filter(|n| n.accesskit_node().label().is_some_and(|l| l == message) && n.accesskit_node().live() == egui::accesskit::Live::Polite)
        .map(|n| format!("{:?}", n.accesskit_node().id()))
        .collect()
}

#[test]
fn a_status_said_away_from_focus_is_announced() {
    let mut h = harness(1);
    let message = "The sampler's sample isn't in this session: load kick.wav again";
    h.state_mut().ui.say(message.into());
    h.run_steps(2);
    assert_eq!(said(&h, message).len(), 1, "a message said away from focus is read out, once");
}

/// The same message said again is read out again, in the Edit and the Mix window, even when a
/// frame is laid out twice (a pass discarded and run again): it arrives as a new live region.
#[test]
fn the_same_status_again_is_announced_again() {
    for window in ["window.edit", "window.mix"] {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 1})).unwrap();
        let mut app = SoundApp::new(engine, None, crate::Services::default());
        app.run(window, json!({})).unwrap();
        let discard = std::rc::Rc::new(std::cell::Cell::new(false));
        let again = discard.clone();
        let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_context_setup(crate::framework::install_headless).build_ui_state(
            move |ui, app: &mut SoundApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
                if again.take() {
                    ctx.request_discard("a second layout pass in this frame");
                }
            },
            app,
        );
        let message = "The sampler's sample isn't in this session: load kick.wav again";
        h.state_mut().ui.say(message.into());
        h.run_steps(3);
        let first = said(&h, message);
        assert_eq!(first.len(), 1, "{window}: the message is read out");
        h.state_mut().ui.say(message.into());
        discard.set(true);
        h.run_steps(2);
        let second = said(&h, message);
        assert_eq!(second.len(), 1, "{window}: said again, it is read out once");
        assert_ne!(first, second, "{window}: as a new live region, so screen readers say it again");
    }
}

/// In a narrow Edit window a long status stays left of the Undo text on the right of the status
/// bar, instead of running into it.
#[test]
fn a_long_status_stops_before_the_undo_text_in_a_narrow_edit_window() {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 1})).unwrap();
    let mut app = SoundApp::new(engine, None, crate::Services::default());
    let names = (1..=6).map(|i| format!("a long sample file name {i}.wav")).collect::<Vec<_>>().join(", ");
    app.ui.say(format!("The sampler's sample isn't in this session: load {names} again"));
    let width = 700.0;
    let mut h = Harness::builder().with_size(vec2(width, 600.0)).with_context_setup(crate::framework::install_headless).build_ui_state(
        |ui, app: &mut SoundApp| {
            let ctx = ui.ctx().clone();
            app.logic(&ctx);
            app.ui(ui);
        },
        app,
    );
    h.run_steps(3);
    let text = |needle: &str| {
        h.output().shapes.iter().find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.job.text.contains(needle) => Some(t.visual_bounding_rect()),
            _ => None,
        })
    };
    let status = text("isn't in this session").expect("the status bar shows the status");
    let undo = text("Undo").expect("the status bar shows the Undo text");
    assert!(status.max.x < undo.min.x, "the status stops before the Undo text: {status:?} {undo:?}");
    assert!(status.max.x <= width, "and inside the window: {status:?}");
}

/// The Edit window's open/close button for `folder`: named for what it does, described by the
/// folder's name, and the one of those that reports whether the folder is expanded.
fn folder_button<'h>(h: &'h Harness<'_, SoundApp>, folder: &str) -> egui_kittest::Node<'h> {
    use egui_kittest::kittest::NodeT;
    ["Open folder", "Close folder"]
        .into_iter()
        .flat_map(|label| h.query_all_by_label(label))
        .find(|n| n.accesskit_node().description().as_deref() == Some(folder) && n.accesskit_node().data().is_expanded().is_some())
        .unwrap_or_else(|| panic!("no folder button for {folder}"))
}

#[test]
fn a_folder_opens_and_closes_from_its_own_button_by_keyboard_and_its_round_button_offers_track_options() {
    use egui_kittest::kittest::NodeT;
    let mut h = harness(3);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    let folder =
        h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [ids[0].0, ids[1].0], "name": "Drums"})).unwrap()["folder"]
            .as_u64()
            .map(TrackId)
            .unwrap();
    h.run_steps(2);
    let open = |h: &Harness<SoundApp>| h.state().engine.session().track(folder).unwrap().folder_open;
    let expanded = |h: &Harness<SoundApp>| folder_button(h, "Drums").accesskit_node().data().is_expanded();
    assert!(open(&h));
    assert_eq!(expanded(&h), Some(true), "the open folder's button reads as expanded");
    assert_eq!(folder_button(&h, "Drums").accesskit_node().role(), Role::Button);

    folder_button(&h, "Drums").focus();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(!open(&h), "Enter on the focused button closed the folder");
    assert_eq!(expanded(&h), Some(false), "and it now reads as collapsed");
    assert_eq!(row_ids(&h), vec![folder, ids[2]], "the members left the Edit window");
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(open(&h), "Space opened it again");

    // The round button at the top of the folder's colour strip opens the track options, as on any
    // track, and is a named button that takes focus.
    let options = |h: &Harness<SoundApp>| {
        let node = h.get_by_role_and_label(Role::Button, "Track options for Drums").accesskit_node();
        (node.data().has_popup(), node.data().is_expanded())
    };
    assert_eq!(options(&h), (Some(egui::accesskit::HasPopup::Menu), Some(false)), "it says it opens a menu, shut for now");
    h.get_by_role_and_label(Role::Button, "Track options for Drums").focus();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(open(&h), "the round button leaves the folder open");
    assert!(h.query_by_label("Move to New Folder...").is_some(), "Enter on it opened the track options");
    assert_eq!(options(&h).1, Some(true), "and it reads as expanded");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_label("Move to New Folder...").is_none(), "Escape closed the menu");
    assert_eq!(options(&h).1, Some(false), "and it reads as collapsed again");
    h.get_by_role_and_label(Role::Button, "Track options for Drums").focus();
    h.run_steps(1);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(options(&h).1, Some(true));
    let below = timeline(&h).max - vec2(20.0, 20.0);
    click(&mut h, below);
    h.run_steps(3);
    assert!(h.query_by_label("Move to New Folder...").is_none(), "a click outside closed the menu");
    assert_eq!(options(&h).1, Some(false), "and it reads as collapsed again");
}

#[test]
fn an_open_folders_inner_edges_read_on_its_own_fills_for_any_track_colour_in_both_themes() {
    for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
        let greys = (0..=255u8).map(|v| Color32::from_rgb(v, v, v));
        let colours =
            [[255, 255, 255], [255, 255, 0], [0, 0, 255], [255, 0, 0], [0, 255, 0], [64, 132, 196]].map(|[r, g, b]| Color32::from_rgb(r, g, b));
        // Each colour as drawn, and lifted as it is under the pointer or focus.
        for fill in greys.chain(colours).flat_map(|c| [c, crate::widgets::shade(c, 0.25)]) {
            let inner = super::header::outline_on(&[fill], &t);
            let back = super::header::open_folder_back(fill, inner);
            for (part, under) in [("front", fill), ("back", back)] {
                let ratio = super::header::contrast(inner, under);
                assert!(ratio >= 3.0, "{name}: the inner edge {inner:?} is only {ratio:.2}:1 on the {part} {under:?} of a {fill:?} folder");
            }
        }
    }
}

#[test]
fn folders_get_wider_gutters_above_and_below_that_do_not_double_up() {
    let mut h = harness(5);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    let e = &mut h.state_mut().engine;
    let a = TrackId(e.execute("track.move_to_new_folder", &json!({"tracks": [ids[1].0, ids[2].0]})).unwrap()["folder"].as_u64().unwrap());
    let b = TrackId(e.execute("track.move_to_new_folder", &json!({"tracks": [ids[3].0]})).unwrap()["folder"].as_u64().unwrap());
    h.run_steps(2);
    let order = row_ids(&h);
    assert_eq!(order, vec![ids[0], a, ids[1], ids[2], b, ids[3], ids[4]], "the folders sit where their members were");
    // The gutter below the row holding `id`.
    let below = |id: TrackId| {
        let i = order.iter().position(|o| *o == id).unwrap();
        row(&h, i + 1).min.y - row(&h, i).max.y
    };
    let plain = below(ids[1]);
    assert!(below(ids[0]) > plain, "above a folder: {} vs {plain}", below(ids[0]));
    assert!(below(ids[3]) > plain, "below a folder's last member: {} vs {plain}", below(ids[3]));
    assert_eq!(below(ids[2]), below(ids[0]), "one folder ending where the next starts keeps a single wide gutter");
    assert_eq!(below(a), plain, "inside a folder the gutters stay plain");
    assert_eq!(row(&h, 0).min.y, timeline(&h).min.y, "a first track outside folders starts flush at the top");
}

#[test]
fn the_members_of_a_hidden_folder_get_wide_gutters_on_both_sides() {
    let mut h = harness(4);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    let e = &mut h.state_mut().engine;
    let folder = e.execute("track.move_to_new_folder", &json!({"tracks": [ids[1].0]})).unwrap()["folder"].clone();
    e.execute("track.hide", &json!({"tracks": [folder], "hidden": true})).unwrap();
    h.run_steps(2);
    assert_eq!(row_ids(&h), ids, "the folder's own row is hidden, its member still shows");
    let below = |i: usize| row(&h, i + 1).min.y - row(&h, i).max.y;
    let plain = below(2);
    assert!(below(0) > plain, "above the hidden folder's member: {} vs {plain}", below(0));
    assert_eq!(below(0), below(1), "the gutter above the member matches the one below it");
}

#[test]
fn only_an_outermost_folder_is_set_apart_from_the_rows_around_it() {
    let mut h = harness(3);
    let (before, child, after) = (row_ids(&h)[0], row_ids(&h)[1], row_ids(&h)[2]);
    let e = &mut h.state_mut().engine;
    let mut inner = child;
    for _ in 0..2 {
        inner = TrackId(e.execute("track.move_to_new_folder", &json!({"tracks": [inner.0]})).unwrap()["folder"].as_u64().unwrap());
    }
    h.run_steps(2);
    let ids = row_ids(&h);
    assert_eq!((ids.len(), ids[0], ids[3], ids[4]), (5, before, child, after));
    let gap = |i: usize| row(&h, i + 1).min.y - row(&h, i).max.y;
    assert_eq!(gap(1), gap(2), "a folder in a folder sits as close as any track in it");
    assert!(gap(0) > gap(1) && gap(3) > gap(1), "the outer folder is set apart");
}

#[test]
fn a_folder_at_the_top_or_bottom_still_gets_its_wide_gutters() {
    let mut h = harness(3);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    let e = &mut h.state_mut().engine;
    let top = TrackId(e.execute("track.move_to_new_folder", &json!({"tracks": [ids[0].0]})).unwrap()["folder"].as_u64().unwrap());
    let bottom = TrackId(e.execute("track.move_to_new_folder", &json!({"tracks": [ids[2].0]})).unwrap()["folder"].as_u64().unwrap());
    h.run_steps(2);
    assert_eq!(row_ids(&h), vec![top, ids[0], ids[1], bottom, ids[2]]);
    let plain = row(&h, 1).min.y - row(&h, 0).max.y;
    let wide = row(&h, 2).min.y - row(&h, 1).max.y;
    assert!(wide > plain, "below the first folder's member: {wide} vs {plain}");
    let above = row(&h, 0).min.y - timeline(&h).min.y;
    assert_eq!(above, wide, "a folder in the first row gets the wide gutter above it");
    let end = timeline(&h).min.y + h.state().edit_layout.content_h;
    assert_eq!(end - row(&h, 4).max.y, wide, "a folder's member in the last row gets the wide gutter below it");
    // Zoom Toggle on the first-row folder brings that folder to the top of the track area, past its gutter.
    h.state_mut().engine.session_mut().edit.selected_tracks = [top].into_iter().collect();
    let tl = timeline(&h);
    h.state_mut().run("view.zoom_toggle", json!({"width_px": tl.width(), "height_px": tl.height()})).unwrap();
    h.run_steps(3);
    assert_eq!(row_ids(&h)[0], top);
    assert_eq!(row(&h, 0).min.y, timeline(&h).min.y, "the fitted folder starts at the top of the track area");
}

#[test]
fn zoom_toggle_fits_selected_folders_with_their_wide_gutters_inside_the_track_area() {
    let mut h = harness(4);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    for id in &ids {
        h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [id.0]})).unwrap();
    }
    h.run_steps(2);
    let rows = row_ids(&h);
    assert_eq!(rows.len(), 8, "four folders, each with its member");
    h.state_mut().engine.session_mut().edit.selected_tracks = rows.to_vec();
    super::zoom_toggle(h.state_mut());
    h.run_steps(3);
    let tl = timeline(&h);
    assert_eq!(row(&h, 0).min.y, tl.min.y, "the first fitted row starts at the top of the track area");
    let last = row(&h, rows.len() - 1);
    assert!(last.max.y <= tl.max.y + 0.5, "the last fitted row ends inside the track area: {} vs {}", last.max.y, tl.max.y);
    // Fitted heights are whole points, so each row may give up to a point.
    let slack = rows.len() as f32 + 1.0;
    assert!(last.max.y >= tl.max.y - slack, "and the fitted rows fill it: {} vs {}", last.max.y, tl.max.y);
}

#[test]
fn zoom_toggle_through_the_control_channel_also_leaves_room_for_folder_gutters() {
    let mut h = harness(4);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    for id in &ids {
        h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [id.0]})).unwrap();
    }
    h.run_steps(2);
    let rows = row_ids(&h);
    h.state_mut().engine.session_mut().edit.selected_tracks = rows.to_vec();
    let tl = timeline(&h);
    let (req, reply) = crate::control::ControlRequest::new(
        "engine.execute",
        json!({"command": "view.zoom_toggle", "params": {"width_px": tl.width(), "height_px": tl.height()}}),
    );
    let ctx = h.ctx.clone();
    crate::control::run_request(h.state_mut(), &ctx, &req);
    assert_eq!(reply.try_recv().unwrap()["ok"], true);
    h.run_steps(3);
    let last = row(&h, rows.len() - 1);
    assert!(last.max.y <= tl.max.y + 0.5, "the last fitted row ends inside the height asked for: {} vs {}", last.max.y, tl.max.y);
}

#[test]
fn zoom_toggle_leaves_room_for_an_unselected_folder_between_the_selected_tracks() {
    let mut h = harness(3);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    let made = h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [ids[1].0]})).unwrap();
    h.state_mut().engine.execute("track.folder_toggle", &json!({"track": made["folder"], "open": false})).unwrap();
    h.run_steps(2);
    let rows = row_ids(&h);
    assert_eq!(rows.len(), 3, "a track, the closed folder, a track");
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![ids[0], ids[2]];
    let tl = timeline(&h);
    let height = 300.0;
    h.state_mut().run("view.zoom_toggle", json!({"width_px": tl.width(), "height_px": height})).unwrap();
    h.run_steps(3);
    assert_eq!(row(&h, 0).min.y, tl.min.y, "the first fitted track starts at the top of the track area");
    let last = row(&h, 2);
    assert!(
        last.max.y <= tl.min.y + height + 0.5,
        "the second fitted track ends inside the height asked for: {} vs {}",
        last.max.y,
        tl.min.y + height
    );
}

#[test]
fn zoom_toggle_from_the_menu_fits_folders_inside_the_track_area() {
    let mut h = harness(4);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    for id in &ids {
        h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [id.0]})).unwrap();
    }
    h.run_steps(2);
    let rows = row_ids(&h);
    h.state_mut().engine.session_mut().edit.selected_tracks = rows.to_vec();
    crate::menus::invoke_menu(h.state_mut(), "view.zoom_toggle", "View > Zoom Toggle");
    h.run_steps(3);
    let tl = timeline(&h);
    assert!(h.state().engine.session().edit.zoom_toggle.is_some(), "the menu turned Zoom Toggle on");
    let last = row(&h, rows.len() - 1);
    assert!(last.max.y <= tl.max.y + 0.5, "the last fitted row ends inside the track area: {} vs {}", last.max.y, tl.max.y);
    // Sized to the track area, not a default height: fitted heights are whole points, so each row may give up to a point.
    let slack = rows.len() as f32 + 1.0;
    assert!(last.max.y >= tl.max.y - slack, "and the fitted rows fill it: {} vs {}", last.max.y, tl.max.y);
}

#[test]
fn zoom_toggle_from_the_menu_before_the_edit_window_is_laid_out_uses_the_engines_default_size() {
    // Starting on another window, the Edit window has no track area yet: the menu item must not fit to a zero size.
    let selected = || {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": 3})).unwrap();
        let s = engine.session_mut();
        s.edit.selected_tracks = s.tracks.iter().map(|t| t.id).collect();
        // A time selection too, so the fit also sets the zoom and a wrong width would show.
        s.edit.selection = Range::new(0, 48_000);
        engine
    };
    // The fitted heights and the zoom the fit set.
    let fit = |e: &soundcraft_engine::Engine| {
        let s = e.session();
        (s.tracks.iter().map(|t| e.shown_height(t).points()).collect::<Vec<_>>(), s.edit.zoom.samples_per_px)
    };
    let mut direct = selected();
    direct.execute("view.zoom_toggle", &json!({})).unwrap();
    let mut app = SoundApp::new(selected(), None, crate::Services::default());
    crate::menus::invoke_menu(&mut app, "view.zoom_toggle", "View > Zoom Toggle");
    assert!(app.engine.session().edit.zoom_toggle.is_some(), "the menu turned Zoom Toggle on");
    assert_eq!(fit(&app.engine), fit(&direct), "the menu fits the tracks as the engine does with no size given");
}

#[test]
fn zoom_toggle_from_the_menu_fits_rulers_added_in_the_same_frame() {
    let mut h = harness(4);
    h.run_steps(2);
    let rows = row_ids(&h);
    h.state_mut().engine.session_mut().edit.selected_tracks = rows.to_vec();
    let before = timeline(&h);
    let ctx = h.ctx.clone();
    // Both requests land before the next layout: the menu item must size to the track area under the new rulers.
    for (method, params) in [
        ("engine.execute", json!({"command": "view.ruler_all", "params": {}})),
        ("ui.menu.invoke", json!({"id": "view.zoom_toggle", "path": "View > Zoom Toggle"})),
    ] {
        let (req, reply) = crate::control::ControlRequest::new(method, params);
        crate::control::run_request(h.state_mut(), &ctx, &req);
        assert_eq!(reply.try_recv().unwrap()["ok"], true, "{method}");
    }
    h.run_steps(3);
    let tl = timeline(&h);
    assert!(tl.min.y > before.min.y, "the rulers took room from the track area");
    let last = row(&h, rows.len() - 1);
    assert!(last.max.y <= tl.max.y + 0.5, "the last fitted row ends inside the smaller track area: {} vs {}", last.max.y, tl.max.y);
}

#[test]
fn zoom_toggle_leaves_room_for_the_alternate_lanes_of_a_selected_track() {
    let mut h = harness(2);
    let s = h.state_mut().engine.session_mut();
    let track = s.tracks.first_mut().unwrap();
    (track.view, track.active_playlist) = ("playlists".into(), 0);
    track.playlists.push(soundcraft_model::Playlist::new("alt"));
    s.edit.selected_tracks = s.tracks.iter().map(|t| t.id).collect();
    h.run_steps(2);
    let tl = timeline(&h);
    let height = 300.0;
    h.state_mut().run("view.zoom_toggle", json!({"width_px": tl.width(), "height_px": height})).unwrap();
    h.run_steps(3);
    assert_eq!(row(&h, 0).min.y, tl.min.y, "the first fitted track starts at the top of the track area");
    let last = row(&h, 1);
    assert!(
        last.max.y <= tl.min.y + height + 0.5,
        "the second fitted track ends inside the height asked for: {} vs {}",
        last.max.y,
        tl.min.y + height
    );
}

#[test]
fn zoom_toggle_from_the_menu_turns_off_even_with_alt_held() {
    let mut h = harness(2);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![ids[0]];
    let before = h.state().engine.session().tracks[0].height;
    crate::menus::invoke_menu(h.state_mut(), "view.zoom_toggle", "View > Zoom Toggle");
    h.run_steps(3);
    assert!(h.state().engine.session().edit.zoom_toggle.is_some(), "the menu turned Zoom Toggle on");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.run_steps(1);
    crate::menus::invoke_menu(h.state_mut(), "view.zoom_toggle", "View > Zoom Toggle");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.run_steps(3);
    let s = h.state().engine.session();
    assert!(s.edit.zoom_toggle.is_none(), "the menu turned Zoom Toggle off");
    assert_eq!(s.tracks[0].height, before, "and put the track's height back, rather than keeping the zoomed view");
}

#[test]
fn zoom_toggle_lands_its_track_at_the_top_when_a_ruler_arrives_in_the_same_frame() {
    let mut h = harness(3);
    let ids: Vec<TrackId> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    h.state_mut().engine.session_mut().edit.selected_tracks = vec![ids[1]];
    let tl = timeline(&h);
    // Both before the next layout: a new ruler moves the track area down, then Zoom Toggle.
    h.state_mut().run("view.ruler", json!({"ruler": "timecode", "visible": true})).unwrap();
    h.state_mut().run("view.zoom_toggle", json!({"width_px": tl.width(), "height_px": tl.height()})).unwrap();
    h.run_steps(3);
    assert!(timeline(&h).min.y > tl.min.y, "the ruler moved the track area down");
    let i = row_ids(&h).iter().position(|id| *id == ids[1]).unwrap();
    assert_eq!(row(&h, i).min.y, timeline(&h).min.y, "the fitted track starts at the top of the track area");
}

#[test]
fn only_ruler_markers_draw_full_height_marker_lines() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (ruler_at, track_at) = (at(200.0), at(400.0));
    let (ruler_colour, track_colour) = ([200, 40, 40], [40, 80, 220]);
    let e = &mut h.state_mut().engine;
    let track = e.session().tracks[0].id;
    let s = e.session_mut();
    s.edit.set_flag("view.marker.ruler_lines", true);
    point_marker(s, "On the ruler", ruler_at, 1, ruler_colour);
    let id = s.add_marker("On a track", soundcraft_model::MarkerKind::Marker, track_at, track_at);
    let m = s.markers.iter_mut().find(|m| m.id == id).unwrap();
    m.track = Some(track);
    m.color = Some(track_colour);
    h.run_steps(3);
    let s = h.state().engine.session();
    let rows = &h.state().edit_layout.rows;
    let tallest_row = rows.iter().map(|(_, r)| r[3] - r[1]).fold(0.0, f32::max);
    // The tallest line painted at `x` in the colour marker lines use for `colour`.
    let line = |x: f32, colour: [u8; 3]| {
        h.output()
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                Shape::LineSegment { points: [p, q], stroke } if stroke.color == rgb(colour).gamma_multiply(0.4) && (p.x - x).abs() < 0.5 => {
                    Some((p.y - q.y).abs())
                }
                _ => None,
            })
            .fold(0.0, f32::max)
    };
    assert!(line(x_of(s, tl, ruler_at), ruler_colour) > tallest_row, "a ruler marker's line runs down past a track");
    assert!(line(x_of(s, tl, track_at), track_colour) <= tallest_row, "a track's marker draws no line across the other tracks");
}

#[test]
fn marker_lines_show_over_folder_lanes_and_gutters_but_go_under_clips() {
    let (mut h, a, _) = trim_harness("slip", 96_000);
    let e = &mut h.state_mut().engine;
    e.execute("track.new", &json!({"count": 1})).unwrap();
    let second = e.session().tracks[1].id;
    let folder = TrackId(e.execute("track.move_to_new_folder", &json!({"tracks": [second.0]})).unwrap()["folder"].as_u64().unwrap());
    let s = e.session_mut();
    s.edit.set_flag("view.marker.ruler_lines", true);
    // Inside clip A, which runs from 48 000 to 144 000.
    s.add_marker("Mid", soundcraft_model::MarkerKind::Marker, 96_000, 96_000);
    h.run_steps(3);
    assert_eq!(row_ids(&h)[1], folder, "the folder sits below the clip's track");
    let x = clip_x(&h, 96_000);
    let colour = Color32::from_rgba_unmultiplied(232, 200, 64, 70);
    // Index and top and bottom of every marker line painted at the marker.
    let lines: Vec<(usize, f32, f32)> = h
        .output()
        .shapes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match &c.shape {
            Shape::LineSegment { points: [p, q], stroke } if stroke.color == colour && (p.x - x).abs() < 0.5 => Some((i, p.y.min(q.y), p.y.max(q.y))),
            _ => None,
        })
        .collect();
    let (top, folder_row) = (row(&h, 0), row(&h, 1));
    let a_start = clip_x(&h, h.state().engine.session().find_clip(a).unwrap().1.start);
    let (body_i, body) = *clip_bodies(&h, a_start).first().expect("clip A's body is painted");
    assert!(body.min.x < x && x < body.max.x, "the marker falls inside clip A");
    let across_body: Vec<_> = lines.iter().filter(|(_, y0, y1)| *y0 < body.max.y && *y1 > body.min.y).collect();
    // The window-wide line runs past the row, so only a line inside the row is the lane's own.
    assert!(
        across_body.iter().any(|(_, y0, y1)| *y0 >= top.min.y - 0.5 && *y1 <= top.max.y + 0.5),
        "the clip's lane gets its own marker line: {lines:?}"
    );
    assert!(across_body.iter().all(|(i, _, _)| *i < body_i), "clip A covers every marker line behind it: {lines:?}, body at {body_i}");
    assert!(lines.iter().any(|(_, y0, y1)| *y0 >= folder_row.min.y && *y1 <= folder_row.max.y + 0.5), "the folder lane shows the line: {lines:?}");
    assert!(lines.iter().any(|(_, y0, y1)| *y0 <= top.max.y && *y1 >= folder_row.min.y), "the line runs through the gutter between them: {lines:?}");
    // The top row's border, painted across the gutter below it.
    let gutter_y = top.max.y + 0.5;
    let border = Tokens::current().border;
    let border_i = h
        .output()
        .shapes
        .iter()
        .rposition(|c| match &c.shape {
            Shape::LineSegment { points: [p, q], stroke } => {
                stroke.color == border && (p.y - gutter_y).abs() < 0.1 && (q.y - gutter_y).abs() < 0.1 && p.x.min(q.x) < x && p.x.max(q.x) > x
            }
            _ => false,
        })
        .expect("the top row's border crosses the gutter");
    assert!(
        lines.iter().any(|(i, y0, y1)| *i > border_i && *y0 <= gutter_y && *y1 >= gutter_y),
        "the line is painted over the row border in the gutter: {lines:?}, border at {border_i}"
    );
}

#[test]
fn marker_lines_show_through_empty_alternate_playlist_lanes() {
    let (mut h, _, _) = trim_harness("slip", 96_000);
    let s = h.state_mut().engine.session_mut();
    s.edit.set_flag("view.marker.ruler_lines", true);
    s.add_marker("Mid", soundcraft_model::MarkerKind::Marker, 96_000, 96_000);
    s.tracks[0].playlists.push(soundcraft_model::Playlist::new("Alt"));
    s.tracks[0].view = "playlists".into();
    h.run_steps(3);
    let x = clip_x(&h, 96_000);
    let colour = Color32::from_rgba_unmultiplied(232, 200, 64, 70);
    let t = Tokens::current();
    let shapes = &h.output().shapes;
    let r0 = row(&h, 0);
    let main_bottom = r0.min.y + h.state().engine.session().tracks[0].height.points();
    // The alternate lane's background: the lane-coloured rect in row 0 below the main lane.
    let (bg_i, lane) = shapes
        .iter()
        .enumerate()
        .find_map(|(i, c)| match &c.shape {
            Shape::Rect(r)
                if r.fill == t.playlist_lane
                    && r.rect.min.y >= main_bottom - 0.5
                    && r.rect.max.y <= r0.max.y + 0.5
                    && r.rect.x_range().contains(x) =>
            {
                Some((i, r.rect))
            }
            _ => None,
        })
        .expect("the alternate playlist lane is painted in the track's row");
    let over = shapes.iter().enumerate().any(|(i, c)| {
        i > bg_i
            && matches!(&c.shape, Shape::LineSegment { points: [p, q], stroke }
                if stroke.color == colour && (p.x - x).abs() < 0.5 && p.y.min(q.y) <= lane.min.y + 0.5 && p.y.max(q.y) >= lane.max.y - 0.5)
    });
    assert!(over, "a marker line is painted over the empty alternate lane's background");
}

#[test]
fn marker_lines_cross_track_marker_lanes() {
    let colour = [200, 40, 40];
    let mut h = track_lane_harness(|e, _| {
        e.session_mut().edit.set_flag("view.marker.ruler_lines", true);
    });
    let at = sample_at(h.state().engine.session(), timeline(&h), timeline(&h).min.x + 300.0);
    point_marker(h.state_mut().engine.session_mut(), "On the ruler", at, 1, colour);
    h.run_steps(3);
    let x = x_of(h.state().engine.session(), timeline(&h), at);
    let lane = marker_lane_rect(&h, 0);
    let shapes = &h.output().shapes;
    // The marker lane's background, which covers whatever was painted under it.
    let bg_i = shapes
        .iter()
        .rposition(|c| matches!(&c.shape, Shape::Rect(r) if r.fill.a() == 255 && (r.rect.min - lane.min).length() < 0.5 && (r.rect.max - lane.max).length() < 0.5))
        .expect("track 1's marker lane is painted");
    let over = shapes.iter().enumerate().any(|(i, c)| {
        i > bg_i
            && matches!(&c.shape, Shape::LineSegment { points: [p, q], stroke }
                if stroke.color == rgb(colour).gamma_multiply(0.4) && (p.x - x).abs() < 0.5 && p.y.min(q.y) <= lane.min.y + 0.5 && p.y.max(q.y) >= lane.max.y - 0.5)
    });
    assert!(over, "the ruler marker's line is painted over the track's marker lane");
}

/// Zoomed far out a Grid stays drawn, stepping to a coarser spacing rather than disappearing. No two
/// lines are closer than the spacing at which a Grid is drawn at all (including the uneven gaps of
/// dotted and triplet values, which restart at each bar), and every line is a line of the Grid's
/// kind, counted from the same origin as the ruler's labels (not necessarily on its ticks): once
/// lines are a foot, a second or a bar apart, they fall on whole feet, timecode seconds or bars.
#[test]
fn grid_stays_visible_at_every_zoom_without_drawing_denser_lines() {
    use soundcraft_time::{FeetFramesValue, FrameRate, TimecodeValue};
    let width = 1600.0;
    let note = |value, dotted, triplet| GridValue::Note { value, dotted, triplet };
    // Plain values of each kind, finest first; the lines of the coarsest one no longer than the widest
    // gap must include the drawn lines (drop-frame seconds have a short gap at each minute).
    let kind_values = |g: GridValue| match g {
        GridValue::Note { .. } => NoteValue::ALL.iter().rev().map(|&value| note(value, false, false)).collect(),
        GridValue::FeetFrames(_) => FeetFramesValue::ALL.iter().rev().map(|&v| GridValue::FeetFrames(v)).collect(),
        GridValue::Timecode(_) => TimecodeValue::ALL.iter().rev().map(|&v| GridValue::Timecode(v)).collect(),
        g => vec![g],
    };
    let grids = [
        note(NoteValue::Sixteenth, false, false),
        note(NoteValue::Eighth, true, false),
        note(NoteValue::Sixteenth, false, true),
        GridValue::Seconds(0.001),
        GridValue::Samples(1),
        GridValue::Timecode(TimecodeValue::SubFrame),
        GridValue::FeetFrames(FeetFramesValue::Frame),
    ];
    // Timecode also at fractional rates, where real seconds drift off the timecode seconds.
    let fractional = [FrameRate::Fps23_976, FrameRate::Fps29_97Drop].map(|rate| (GridValue::Timecode(TimecodeValue::SubFrame), rate));
    for (grid, rate) in grids.map(|g| (g, Session::default().frame_rate)).into_iter().chain(fractional) {
        // Includes 4,600-9,100 samples/pt, where a dotted or triplet Bar-sized value is nominally wide enough.
        for spp in [10.0, 1_000.0, 4_800.0, 6_000.0, 9_000.0, 100_000.0, 1_000_000.0] {
            let mut s = Session::default();
            (s.edit.grid, s.edit.grid_lines, s.edit.zoom.samples_per_px, s.frame_rate) = (grid, true, spp, rate);
            s.timecode_start = 12_345;
            s.edit.values.insert(soundcraft_model::FEET_FRAMES_START.into(), 7.0);
            let view = Range::new(0, soundcraft_time::to_samples(width * spp));
            let lines = super::clips::visible_grid(&s, view, width as usize);
            let step = |g: GridValue| g.step_samples(0, s.sample_rate, &s.tempo, s.frame_rate);
            if step(grid) as f64 / spp > super::clips::GRID_MIN_PX {
                // Wide enough to draw as it is: the Grid itself, as before.
                assert_eq!(lines, s.grid_lines(view.start, view.end, width as usize), "{grid:?} at {spp}");
                continue;
            }
            assert!(lines.len() >= 2, "{grid:?} at {spp} samples/pt: {} lines", lines.len());
            let gaps: Vec<Samples> = lines.windows(2).map(|pair| pair[1] - pair[0]).collect();
            for gap in &gaps {
                let pt = *gap as f64 / spp;
                assert!(pt > super::clips::GRID_MIN_PX, "{grid:?} at {spp} samples/pt: lines {pt} pt apart");
            }
            let widest = gaps.iter().copied().max().unwrap_or(0);
            let mut kind = s.clone();
            kind.edit.grid = kind_values(grid).into_iter().rev().find(|g| step(*g) <= widest).unwrap_or(grid);
            for &at in &lines {
                assert_eq!(kind.grid_lines(at, at + 1, 1), [at], "{grid:?} at {rate:?}, {spp} samples/pt: {at} is not a {:?} line", kind.edit.grid);
            }
        }
    }
}

#[test]
fn the_folder_icon_outline_and_focus_rings_read_on_any_track_colour_in_both_themes() {
    for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
        let greys = (0..=255u8).map(|v| Color32::from_rgb(v, v, v));
        let colours =
            [[255, 255, 255], [255, 255, 0], [0, 0, 255], [255, 0, 0], [0, 255, 0], [64, 132, 196]].map(|[r, g, b]| Color32::from_rgb(r, g, b));
        for bg in greys.chain(colours).chain([t.panel_bg2, t.track_head, t.accent]) {
            // A folder button's icon and ring cross the header and the lighter tab painted on it.
            let tab = crate::widgets::shade(bg, super::tracks::FOLDER_TAB_LIGHTEN);
            let outline = super::header::outline_on(&[bg, tab], &t);
            for under in [bg, tab] {
                let ratio = super::header::contrast(outline, under);
                assert!(ratio >= 3.0, "{name}: the outline {outline:?} is only {ratio:.2}:1 on {under:?} (header {bg:?})");
            }
            let ring = super::header::focus_ring_on(&[bg, tab], &t);
            for under in [bg, tab] {
                let ratio = super::header::contrast(ring, under);
                assert!(ratio >= 3.0, "{name}: the focus ring {ring:?} is only {ratio:.2}:1 on {under:?} (header {bg:?})");
            }
        }
    }
}

/// Scrolled far into a long session, a Grid coarsened to every 2nd, 4th… timecode second still draws
/// the line at the left edge of the view: the lines are counted by their timecode labels, not by
/// dividing a late position by a rounded second, which drifts by whole seconds at fractional rates.
#[test]
fn coarse_timecode_grid_keeps_the_line_at_a_late_left_edge() {
    use soundcraft_time::{FrameRate, SampleRate, TimecodeValue};
    let second = GridValue::Timecode(TimecodeValue::Second);
    let width = 1600.0;
    for rate in [FrameRate::Fps23_976, FrameRate::Fps29_97Drop, FrameRate::Fps59_94Drop] {
        for origin in [0, 12_345] {
            let mut s = Session::default();
            (s.sample_rate, s.frame_rate, s.timecode_start) = (SampleRate::HZ_44100, rate, origin);
            // Too dense at one second a line (about 4.4 pt), so lines are every 2nd second or wider.
            (s.edit.grid, s.edit.grid_lines, s.edit.zoom.samples_per_px) = (GridValue::Timecode(TimecodeValue::SubFrame), true, 10_000.0);
            // Late positions: near timecode second 1,200,000, and 4 s before minute 60,001, which drops frames.
            for late in [52_972_920_000_i64, 158_762_469_600] {
                let mut line = second.line_at_or_before(late, s.sample_rate, &s.tempo, rate);
                // Start the view on several consecutive one-second lines, so some fall on a drawn line.
                for _ in 0..8 {
                    let start = line - origin;
                    let view = Range::new(start, start + soundcraft_time::to_samples(width * 10_000.0));
                    let lines = super::clips::visible_grid(&s, view, width as usize);
                    assert!(lines.len() >= 2, "{rate:?} from {start}: {} lines", lines.len());
                    let gap = lines[1] - lines[0];
                    assert!(
                        lines[0] - start < gap,
                        "{rate:?} from {start}: the first line is {} samples in, a full gap ({gap}) late",
                        lines[0] - start
                    );
                    let mut seconds = s.clone();
                    seconds.edit.grid = second;
                    for &at in &lines {
                        assert_eq!(seconds.grid_lines(at, at + 1, 1), [at], "{rate:?} from {start}: {at} is not a timecode second");
                    }
                    line = second.next_line(line, s.sample_rate, &s.tempo, rate);
                }
            }
        }
    }
}

/// After a tempo change the bars a coarsened Grid steps over are not all as long as the one at the
/// view's start. The Grid takes the smallest stride whose real gaps are wide enough, so a fast first
/// bar followed by slow ones still shows every 2nd bar rather than skipping to every 4th.
#[test]
fn coarse_bar_grid_measures_real_gaps_across_a_tempo_change() {
    let mut s = Session::default();
    let sr = s.sample_rate;
    s.tempo.set_tempo(0, 240.0).unwrap();
    let bar2 = s.tempo.bar_start_tick(s.tempo.first_bar() + 1);
    s.tempo.set_tempo(bar2, 60.0).unwrap();
    // One 240 BPM bar is under the drawing spacing (and two of them nominally too), while a bar and
    // a 60 BPM bar together are well over it.
    let spp = sr.as_f64() / 2.4;
    (s.edit.grid, s.edit.grid_lines, s.edit.zoom.samples_per_px) =
        (GridValue::Note { value: NoteValue::Sixteenth, dotted: false, triplet: false }, true, spp);
    let width = 1600.0;
    let view = Range::new(0, soundcraft_time::to_samples(width * spp));
    let lines = super::clips::visible_grid(&s, view, width as usize);
    let bar = |n: i64| s.tempo.tick_to_samples(s.tempo.bar_start_tick(s.tempo.first_bar() + n), sr);
    assert!(lines.windows(2).all(|p| (p[1] - p[0]) as f64 / spp > super::clips::GRID_MIN_PX), "{lines:?}");
    assert_eq!(&lines[..2], [bar(0), bar(2)], "every 2nd bar is wide enough here, so it is the spacing drawn");
}

/// The same tempo map with the view starting halfway through the short first bar: the bar's length
/// at the view's start is under the drawing spacing, but the bar lines actually visible are wide
/// enough apart, so every bar is drawn from the next one on rather than every 2nd.
#[test]
fn coarse_bar_grid_measures_visible_lines_when_scrolled_into_a_short_bar() {
    let mut s = Session::default();
    let sr = s.sample_rate;
    s.tempo.set_tempo(0, 240.0).unwrap();
    let bar2 = s.tempo.bar_start_tick(s.tempo.first_bar() + 1);
    s.tempo.set_tempo(bar2, 60.0).unwrap();
    let spp = sr.as_f64() / 2.4;
    (s.edit.grid, s.edit.grid_lines, s.edit.zoom.samples_per_px) =
        (GridValue::Note { value: NoteValue::Sixteenth, dotted: false, triplet: false }, true, spp);
    let bar = |n: i64| s.tempo.tick_to_samples(s.tempo.bar_start_tick(s.tempo.first_bar() + n), sr);
    let width = 1600.0;
    let start = bar(1) / 2;
    let view = Range::new(start, start + soundcraft_time::to_samples(width * spp));
    let lines = super::clips::visible_grid(&s, view, width as usize);
    assert!(lines.windows(2).all(|p| (p[1] - p[0]) as f64 / spp > super::clips::GRID_MIN_PX), "{lines:?}");
    assert_eq!(&lines[..2], [bar(1), bar(2)], "each visible bar is wide enough apart, so none is skipped");
    // Starting at zero still rejects the short first bar.
    let view = Range::new(0, soundcraft_time::to_samples(width * spp));
    assert_eq!(&super::clips::visible_grid(&s, view, width as usize)[..2], [bar(0), bar(2)]);
}

/// A session file can number its first bar anything; the ruler and the bar lines must still draw.
#[test]
fn first_bar_numbers_at_the_ends_of_the_range_draw() {
    for first_bar in [i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX] {
        let mut engine = soundcraft_engine::demo::demo_engine();
        let mut v = serde_json::to_value(engine.session()).unwrap();
        *v.pointer_mut("/tempo/first_bar").unwrap() = json!(first_bar);
        let mut s = Session::from_json(&v.to_string()).unwrap();
        s.pool = engine.session().pool.clone();
        // Zoomed out, so the ruler labels every nth bar.
        s.edit.zoom.samples_per_px = 20_000.0;
        assert_eq!(s.tempo.first_bar(), first_bar);
        engine = soundcraft_engine::Engine::new(s);
        let mut h = harness_with(engine);
        h.run();
    }
}

/// The ruler's bars stay on one grid wherever the view starts, also at the lowest bar number.
#[test]
fn ruler_bars_stay_on_the_grid_at_the_lowest_bar_number() {
    for every in [1i64, 2, 4, 16, 256] {
        for first in [i64::MIN, i64::MIN + 1, i64::MIN + 2, -3, 0, 1, 5, i64::MAX - 1, i64::MAX] {
            let bar = super::rulers::first_ruler_bar(first, every);
            assert_eq!((i128::from(bar) - 1).rem_euclid(i128::from(every)), 0, "first {first}, every {every}: {bar}");
            assert!((i128::from(first) - i128::from(bar)).abs() < i128::from(every), "first {first}, every {every}: {bar}");
        }
    }
}

fn point_marker(s: &mut Session, name: &str, at: Samples, ruler: u8, color: [u8; 3]) {
    let id = s.add_marker(name, soundcraft_model::MarkerKind::Marker, at, at);
    let m = s.markers.iter_mut().find(|m| m.id == id).unwrap();
    m.ruler = ruler;
    m.color = Some(color);
}

/// The band of the stop that holds `name`, if that stop has one.
fn band_of(stops: &[rulers::MarkerStop], name: &str) -> Option<Range> {
    stops.iter().find(|stop| stop.markers.iter().any(|m| m.name == name)).and_then(|stop| stop.band)
}

fn lane_one_session() -> Session {
    let mut s = Session::default();
    point_marker(&mut s, "Verse", 1_000, 1, [200, 40, 40]);
    point_marker(&mut s, "Other lane", 3_000, 2, [40, 200, 40]);
    s.add_marker("Stored", soundcraft_model::MarkerKind::Selection, 2_000, 2_500);
    point_marker(&mut s, "On a track", 3_500, 1, [40, 200, 200]);
    s.markers.last_mut().unwrap().track = Some(soundcraft_model::TrackId(7));
    point_marker(&mut s, "Chorus", 5_000, 1, [40, 40, 200]);
    point_marker(&mut s, "Coda", 12_000, 1, [90, 90, 90]);
    s
}

#[test]
fn marker_bands_reach_the_next_marker_on_their_own_lane_only() {
    let s = lane_one_session();
    let stops = rulers::marker_stops(&s.markers, 1, 10_000);
    let (verse, chorus, coda) = (band_of(&stops, "Verse").unwrap(), band_of(&stops, "Chorus").unwrap(), band_of(&stops, "Coda").unwrap());
    assert_eq!(verse.end, chorus.start, "a band reaches the next marker on its lane, past other lanes, stored selections and track markers");
    assert_eq!(chorus.end, coda.start);
    assert_eq!(coda.end, coda.start, "a marker past the session's end does not reach into the view");
    assert!(band_of(&stops, "Stored").is_none(), "a stored selection draws no band");
    assert!(
        !stops.iter().flat_map(|stop| &stop.markers).any(|m| m.name == "Other lane" || m.name == "On a track"),
        "only the lane's own session markers"
    );
    let lane2 = rulers::marker_stops(&s.markers, 2, 10_000);
    assert_eq!(lane2.len(), 1);
    assert!(lane2[0].band.unwrap().end > chorus.start, "a band on another lane is not cut by lane 1's markers");
}

#[test]
fn marker_stops_do_not_depend_on_the_order_markers_are_stored_in() {
    let s = lane_one_session();
    let mut reversed = s.clone();
    reversed.markers.reverse();
    let names = |s: &Session| -> Vec<(Vec<String>, Option<Range>)> {
        rulers::marker_stops(&s.markers, 1, 10_000).iter().map(|stop| (stop.markers.iter().map(|m| m.name.clone()).collect(), stop.band)).collect()
    };
    assert_eq!(names(&s), names(&reversed));
}

#[test]
fn the_last_band_ends_at_the_session_end() {
    let mut s = Session::default();
    point_marker(&mut s, "Verse", 1_000, 1, [200, 40, 40]);
    point_marker(&mut s, "Chorus", 4_000, 1, [40, 40, 200]);
    let stops = rulers::marker_stops(&s.markers, 1, 9_000);
    assert_eq!(stops.last().unwrap().band.unwrap().end, 9_000);
}

#[test]
fn markers_at_one_sample_share_a_stop_in_number_order() {
    let mut s = Session::default();
    point_marker(&mut s, "Intro", 2_000, 1, [220, 120, 20]);
    s.add_marker("Take", soundcraft_model::MarkerKind::Selection, 2_000, 2_400);
    point_marker(&mut s, "Hook", 2_000, 1, [120, 20, 220]);
    point_marker(&mut s, "Verse", 6_000, 1, [200, 40, 40]);
    let stops = rulers::marker_stops(&s.markers, 1, 9_000);
    assert_eq!(stops.len(), 2, "everything at one sample shares one stop");
    let names: Vec<&str> = stops[0].markers.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Intro", "Take", "Hook"]);
    assert_eq!(stops[0].band.unwrap().end, 6_000);
    s.markers.reverse();
    let reversed = rulers::marker_stops(&s.markers, 1, 9_000);
    let names: Vec<&str> = reversed[0].markers.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["Intro", "Take", "Hook"], "number order, whatever order they are stored in");
}

#[test]
fn marker_names_keep_their_contrast_on_any_band_colour() {
    for r in (0..=255).step_by(15) {
        for g in (0..=255).step_by(15) {
            for b in (0..=255).step_by(15) {
                let fill = Color32::from_rgb(r as u8, g as u8, b as u8);
                assert!(contrast(rulers::ink_on(fill), fill) >= 4.5, "{fill:?}");
            }
        }
    }
    let fill = rulers::DEFAULT_MARKER_COLOUR;
    assert!(contrast(rulers::ink_on(fill), fill) >= 4.5);
}

/// Three tracks with Verse and Chorus on marker ruler 1, a marker on lane 2 between them and one
/// on lane 1 out of view to the right.
fn marker_harness() -> (Harness<'static, SoundApp>, [Samples; 3]) {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |h: &Harness<SoundApp>, x: f32| sample_at(h.state().engine.session(), tl, x);
    let (verse, lane2, chorus, beyond) = (at(&h, tl.min.x + 150.0), at(&h, tl.min.x + 250.0), at(&h, tl.min.x + 450.0), at(&h, tl.max.x + 400.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Verse", verse, 1, [200, 40, 40]);
    point_marker(s, "Bridge", lane2, 2, [40, 200, 40]);
    point_marker(s, "Chorus", chorus, 1, [40, 40, 200]);
    point_marker(s, "Beyond", beyond, 1, [90, 90, 90]);
    h.run_steps(2);
    (h, [verse, chorus, beyond])
}

fn marker_ruler(h: &Harness<SoundApp>) -> Rect {
    use egui_kittest::kittest::NodeT;
    let b = h.get_by_role_and_label(Role::Group, "Markers").accesskit_node().data().bounds().expect("the marker ruler has bounds");
    Rect::from_min_max(pos2(b.x0 as f32, b.y0 as f32), pos2(b.x1 as f32, b.y1 as f32))
}

#[test]
fn marker_ruler_draws_each_marker_as_a_band_to_the_next() {
    let (h, [verse, chorus, _]) = marker_harness();
    let (s, tl, row) = (h.state().engine.session(), timeline(&h), marker_ruler(&h));
    let verse_band: Vec<Rect> = rects_in(&h, rgb([200, 40, 40]), row).into_iter().map(|(_, r)| r).collect();
    assert_eq!(verse_band.len(), 1, "one band for Verse");
    let (x0, x1) = (x_of(s, tl, verse), x_of(s, tl, chorus));
    assert!((verse_band[0].min.x - x0).abs() <= 1.0, "the band starts at its marker");
    assert!((verse_band[0].max.x - x1).abs() <= 1.0, "the band ends at the next marker on its lane, not at the other lane's");
}

#[test]
fn marker_ruler_describes_the_markers_in_view() {
    use egui_kittest::kittest::NodeT;
    let (h, _) = marker_harness();
    let node = h.get_by_role_and_label(Role::Group, "Markers");
    let description = node.accesskit_node().description().unwrap_or_default().to_owned();
    let (verse, chorus) = (description.find("Verse starts at"), description.find("Chorus starts at"));
    assert!(verse.is_some() && chorus.is_some() && verse < chorus, "{description}");
    assert!(!description.contains("Beyond"), "a marker out of view is not listed: {description}");
    assert!(!description.contains("Bridge"), "a marker on another lane is not listed: {description}");
    let s = h.state().engine.session();
    let verse_at = s.markers.iter().find(|m| m.name == "Verse").map(|m| s.format_position(m.start, s.edit.main_counter)).unwrap();
    assert!(description.contains(&format!("Verse starts at {verse_at}.")), "the start reads in the main counter: {description}");
}

#[test]
fn clicking_a_marker_on_its_band_still_recalls_it() {
    let (mut h, [_, chorus, _]) = marker_harness();
    let (tl, row) = (timeline(&h), marker_ruler(&h));
    let x = x_of(h.state().engine.session(), tl, chorus);
    click(&mut h, pos2(x, row.center().y));
    assert_eq!(h.state().engine.session().edit.selection, Range::point(chorus));
}

#[test]
fn each_ruler_marker_leaves_a_notch_between_track_rows() {
    let (h, [verse, ..]) = marker_harness();
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let x = x_of(s, tl, verse);
    let rows = &h.state().edit_layout.rows;
    let notched: Vec<usize> = (1..rows.len())
        .filter(|&i| {
            let gap = (rows[i - 1].1[3] + rows[i].1[1]) / 2.0;
            h.output().shapes.iter().any(|c| match &c.shape {
                Shape::Path(p) if p.fill == rgb([200, 40, 40]) => {
                    let r = Rect::from_points(&p.points);
                    r.contains(pos2(x, gap)) && r.height() < rows[i].1[3] - rows[i].1[1]
                }
                _ => false,
            })
        })
        .collect();
    assert_eq!(notched, (1..rows.len()).collect::<Vec<_>>(), "a notch in every gap between rows");
}

/// The rectangles painted in `fill` inside `row`, leaving out name chips (clipped to their name).
fn rects_in(h: &Harness<SoundApp>, fill: Color32, row: Rect) -> Vec<(usize, Rect)> {
    h.output()
        .shapes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match &c.shape {
            Shape::Rect(r) if r.fill == fill && row.contains(r.rect.center()) && c.clip_rect.min.x <= row.min.x + 0.5 => Some((i, r.rect)),
            _ => None,
        })
        .collect()
}

/// Each painted text that reads `text`: where it starts, its colour, the rectangle it is clipped
/// to, and its index among the painted shapes.
fn texts(h: &Harness<SoundApp>, text: &str) -> Vec<(Pos2, Color32, Rect, usize)> {
    h.output()
        .shapes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match &c.shape {
            Shape::Text(t) if t.galley.text() == text => Some((t.pos, t.fallback_color, c.clip_rect, i)),
            _ => None,
        })
        .collect()
}

fn renaming(h: &Harness<SoundApp>) -> Option<soundcraft_model::MarkerId> {
    match &h.state().dialogs.open {
        Some(crate::dialogs::Dialog::MemoryLocation(d)) => d.id,
        _ => None,
    }
}

fn double_click(h: &mut Harness<SoundApp>, at: Pos2) {
    click(h, at);
    click(h, at);
}

#[test]
fn markers_at_one_sample_both_show_and_each_answers_a_double_click() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = sample_at(h.state().engine.session(), tl, tl.min.x + 300.0);
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Intro", at, 1, [220, 120, 20]);
    point_marker(s, "Hook", at, 1, [120, 20, 220]);
    let ids: Vec<_> = s.markers.iter().map(|m| m.id).collect();
    h.run_steps(2);
    let row = marker_ruler(&h);
    assert!(!rects_in(&h, rgb([220, 120, 20]), row).is_empty() && !rects_in(&h, rgb([120, 20, 220]), row).is_empty(), "both colours show");
    assert_eq!(texts(&h, "Intro / Hook").len(), 1, "both names show");
    let x = x_of(h.state().engine.session(), tl, at);
    let colours = [rgb([220, 120, 20]), rgb([120, 20, 220])];
    let (bands, pins) = stripes(&h, &colours, row, x);
    for (what, stripes) in [("band", bands), ("pin", pins)] {
        assert_eq!(stripes.len(), 2, "{what}: one stripe per marker: {stripes:?}");
        assert_eq!(stripes.iter().map(|(_, c)| *c).collect::<Vec<_>>(), colours, "{what}: number order, top to bottom");
        let (top, bottom) = (row.min.y + rulers::BAND_INSET, row.max.y - rulers::BAND_INSET);
        assert!((stripes[0].0.min.y - top).abs() < 0.01 && (stripes[1].0.max.y - bottom).abs() < 0.01, "{what}: the stripes fill the band's height");
        assert!((stripes[0].0.max.y - stripes[1].0.min.y).abs() < 0.01, "{what}: they meet without overlapping");
        assert!((stripes[0].0.height() - stripes[1].0.height()).abs() < 0.01, "{what}: equal shares");
    }
    double_click(&mut h, pos2(x, row.min.y + 4.0));
    assert_eq!(renaming(&h), Some(ids[0]), "the upper stripe is the first marker");
    h.state_mut().dialogs.open = None;
    h.run_steps(30);
    double_click(&mut h, pos2(x, row.max.y - 4.0));
    assert_eq!(renaming(&h), Some(ids[1]), "the lower stripe is the second marker");
}

#[test]
fn a_stored_selection_shows_over_a_band_in_either_order() {
    for selection_first in [false, true] {
        let mut h = harness(3);
        let tl = timeline(&h);
        let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
        let (band_at, from, to) = (at(100.0), at(200.0), at(300.0));
        let s = h.state_mut().engine.session_mut();
        let add_selection = |s: &mut Session| {
            let id = s.add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
            s.markers.iter_mut().find(|m| m.id == id).unwrap().color = Some([20, 180, 180]);
        };
        if selection_first {
            add_selection(s);
        }
        point_marker(s, "Verse", band_at, 1, [200, 40, 40]);
        if !selection_first {
            add_selection(s);
        }
        h.run_steps(2);
        let row = marker_ruler(&h);
        let band = rects_in(&h, rgb([200, 40, 40]), row);
        let selection = rects_in(&h, rgb([20, 180, 180]).gamma_multiply(0.5), row);
        assert!(!band.is_empty() && !selection.is_empty());
        assert!(selection[0].0 > band[0].0, "the selection paints after the band (selection first: {selection_first})");
    }
}

/// Where `name` is painted: the extent of its glyphs, and what its clip leaves of it.
fn name_extent(h: &Harness<SoundApp>, name: &str) -> Option<(Rect, Rect)> {
    h.output().shapes.iter().find_map(|c| match &c.shape {
        Shape::Text(t) if t.galley.text() == name => {
            let r = Rect::from_min_size(t.pos, t.galley.size());
            Some((r, r.intersect(c.clip_rect)))
        }
        _ => None,
    })
}

/// Asserts that everything from a marker's start to the end of its name shows `colour` over the
/// full height of its band: one shape, with no gap and no box of another height.
fn assert_one_shape(h: &Harness<SoundApp>, name: &str, at: Samples, colour: Color32) {
    let row = marker_ruler(h);
    let x = x_of(h.state().engine.session(), timeline(h), at);
    let (text, _) = name_extent(h, name).unwrap_or_else(|| panic!("{name} is painted"));
    let (top, bottom) = (row.min.y + rulers::BAND_INSET, row.max.y - rulers::BAND_INSET);
    let all = h.output().shapes.len();
    let mut px = x + 0.5;
    while px < text.max.x {
        for y in [top + 0.5, row.center().y, bottom - 0.5] {
            assert_eq!(opaque_under(h, pos2(px, y), all).map(|(_, c)| c), Some(colour), "{name}: at {} px from its start, y {y}", px - x);
        }
        for y in [row.min.y + 0.2, row.max.y - 0.2] {
            assert_ne!(opaque_under(h, pos2(px, y), all).map(|(_, c)| c), Some(colour), "{name}: nothing sticks out of the band at y {y}");
        }
        px += 1.0;
    }
}

#[test]
fn a_marker_is_one_shape_with_its_name_whether_or_not_a_band_follows() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (first, last) = (at(100.0), at(300.0));
    assert!(last >= h.state().engine.session().content_end(), "the last marker is past the session end");
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Verse", first, 1, [200, 40, 40]);
    point_marker(s, "Chorus", last, 1, [40, 40, 200]);
    h.run_steps(2);
    assert_one_shape(&h, "Verse", first, rgb([200, 40, 40]));
    assert_one_shape(&h, "Chorus", last, rgb([40, 40, 200]));
}

#[test]
fn a_last_marker_at_or_near_the_session_end_holds_its_whole_name_at_any_zoom() {
    let name = "A long last marker name";
    let mut h = harness_with(soundcraft_engine::demo::demo_engine());
    h.state_mut().engine.session_mut().markers.clear();
    let end = h.state().engine.session().content_end();
    for before in [0, 4_000] {
        let s = h.state_mut().engine.session_mut();
        s.markers.clear();
        point_marker(s, name, end - before, 1, [200, 40, 40]);
        for spp in [200.0, 800.0] {
            let zoom = &mut h.state_mut().engine.session_mut().edit.zoom;
            zoom.samples_per_px = spp;
            zoom.scroll = (end - (200.0 * spp) as Samples).max(0);
            h.run_steps(2);
            let tl = timeline(&h);
            let band = rects_in(&h, rgb([200, 40, 40]), marker_ruler(&h));
            assert_eq!(band.len(), 1);
            let (text, shown) = name_extent(&h, name).expect("the name is painted");
            assert_eq!(text, shown, "{before} before the end at {spp}: none of the name is cut off");
            assert!(band[0].1.min.x < text.min.x && text.max.x < band[0].1.max.x, "the band holds the whole name");
            assert!(band[0].1.max.x < tl.max.x - 100.0, "the band does not run on to the end of the view");
        }
    }
}

#[test]
fn a_band_scrolled_past_its_start_still_shows_its_name() {
    let (mut h, [verse, chorus, _]) = marker_harness();
    let tl = timeline(&h);
    h.state_mut().engine.session_mut().edit.zoom.scroll = verse + (chorus - verse) / 3;
    h.run_steps(2);
    let shown = texts(&h, "Verse");
    let chorus_x = x_of(h.state().engine.session(), tl, chorus);
    assert!(shown.iter().any(|(at, _, clip, _)| at.x >= tl.min.x && at.x < chorus_x && clip.max.x <= chorus_x + 0.5), "{shown:?}");
}

#[test]
fn a_press_between_two_close_markers_reaches_the_nearer() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let (a, b) = {
        let s = h.state().engine.session();
        (sample_at(s, tl, tl.min.x + 300.0), sample_at(s, tl, tl.min.x + 305.0))
    };
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "A", a, 1, [200, 40, 40]);
    point_marker(s, "B", b, 1, [40, 40, 200]);
    h.run_steps(2);
    let row = marker_ruler(&h);
    let (xa, xb) = (x_of(h.state().engine.session(), tl, a), x_of(h.state().engine.session(), tl, b));
    click(&mut h, pos2(xb - 1.0, row.center().y));
    assert_eq!(h.state().engine.session().edit.selection, Range::point(b), "the nearer marker, not the first within reach");
    h.run_steps(30);
    click(&mut h, pos2(xa + 1.0, row.center().y));
    assert_eq!(h.state().engine.session().edit.selection, Range::point(a));
}

#[test]
fn a_marker_name_reads_in_the_contrast_ink_and_an_uncoloured_band_in_the_default() {
    let (mut h, [verse, chorus, _]) = marker_harness();
    let plain = (verse + chorus) / 2;
    let s = h.state_mut().engine.session_mut();
    s.add_marker("Plain", soundcraft_model::MarkerKind::Marker, plain, plain);
    h.run_steps(2);
    let verse_ink = texts(&h, "Verse");
    assert!(!verse_ink.is_empty() && verse_ink.iter().all(|(_, ink, _, _)| *ink == rulers::ink_on(rgb([200, 40, 40]))), "{verse_ink:?}");
    assert!(!rects_in(&h, rulers::DEFAULT_MARKER_COLOUR, marker_ruler(&h)).is_empty(), "an uncoloured marker uses the default colour");
}

/// The colour of the topmost opaque rectangle painted under `p`, and its index.
fn opaque_under(h: &Harness<SoundApp>, p: Pos2, before: usize) -> Option<(usize, Color32)> {
    h.output().shapes[..before].iter().enumerate().rev().find_map(|(i, c)| match &c.shape {
        Shape::Rect(r) if r.fill.a() == 255 && r.rect.contains(p) && c.clip_rect.contains(p) => Some((i, r.fill)),
        Shape::Path(path) if path.fill.a() == 255 && Rect::from_points(&path.points).contains(p) && c.clip_rect.contains(p) => Some((i, path.fill)),
        _ => None,
    })
}

#[test]
fn every_location_at_one_sample_is_reached_by_the_colour_under_the_press() {
    for (kind, colour) in [(soundcraft_model::MarkerKind::Selection, [20, 180, 180]), (soundcraft_model::MarkerKind::None, [180, 180, 20])] {
        let mut h = harness(3);
        let tl = timeline(&h);
        let at = sample_at(h.state().engine.session(), tl, tl.min.x + 300.0);
        let s = h.state_mut().engine.session_mut();
        point_marker(s, "Verse", at, 1, [200, 40, 40]);
        let other = s.add_marker("Other", kind, at, at + 2_000);
        s.markers.iter_mut().find(|m| m.id == other).unwrap().color = Some(colour);
        h.run_steps(2);
        let row = marker_ruler(&h);
        let x = x_of(h.state().engine.session(), tl, at);
        let (band, pin) = stripes(&h, &[rgb([200, 40, 40]), rgb(colour)], row, x);
        assert_eq!(band.iter().map(|(_, c)| *c).collect::<Vec<_>>(), [rgb([200, 40, 40])], "{kind:?}: only the point marker stripes the band");
        assert_eq!(pin.len(), 2, "{kind:?}: both stripe the pin");
        for (i, y) in [row.min.y + 4.0, row.max.y - 4.0].into_iter().enumerate() {
            let p = pos2(x, y);
            let painted = opaque_under(&h, p, h.output().shapes.len()).map(|(_, c)| c);
            h.state_mut().dialogs.open = None;
            h.run_steps(30);
            double_click(&mut h, p);
            let s = h.state().engine.session();
            let reached = renaming(&h).and_then(|id| s.markers.iter().find(|m| m.id == id)).expect("a press on the stop reaches a location");
            assert_eq!(painted, Some(rulers::marker_colour(reached)), "{kind:?}, stripe {i}: the colour under the press is the one reached");
            assert_eq!(reached.name, ["Verse", "Other"][i], "{kind:?}: each location at the sample is reachable");
        }
    }
}

#[test]
fn a_press_on_the_band_beside_a_shared_pin_reaches_the_colour_painted_there() {
    for (kind, colour) in [(soundcraft_model::MarkerKind::Selection, [20, 180, 180]), (soundcraft_model::MarkerKind::None, [180, 180, 20])] {
        let mut h = harness(3);
        let tl = timeline(&h);
        let at = sample_at(h.state().engine.session(), tl, tl.min.x + 300.0);
        let next = sample_at(h.state().engine.session(), tl, tl.min.x + 600.0);
        let s = h.state_mut().engine.session_mut();
        point_marker(s, "Verse", at, 1, [200, 40, 40]);
        let other = s.add_marker("Other", kind, at, at + 2_000);
        s.markers.iter_mut().find(|m| m.id == other).unwrap().color = Some(colour);
        point_marker(s, "Chorus", next, 1, [40, 40, 200]);
        h.run_steps(2);
        let row = marker_ruler(&h);
        let x = x_of(h.state().engine.session(), tl, at);
        // Past the pin's edge but within a press's reach of its start, the stop's name shows, in the
        // colour of its band; it holds a stripe for each location of the stop, as the pin does.
        for (i, y) in [row.min.y + 4.0, row.max.y - 4.0].into_iter().enumerate() {
            let p = pos2(x + 6.5, y);
            let painted = opaque_under(&h, p, h.output().shapes.len()).map(|(_, c)| c);
            assert_eq!(painted, Some(rgb([200, 40, 40])), "{kind:?}: the name shows beside the pin");
            h.state_mut().dialogs.open = None;
            h.run_steps(30);
            double_click(&mut h, p);
            let s = h.state().engine.session();
            let reached = renaming(&h).and_then(|id| s.markers.iter().find(|m| m.id == id)).expect("a press beside the pin reaches its stop");
            assert_eq!(reached.name, ["Verse", "Other"][i], "{kind:?} at y {y}: the press reaches the stripe of the name it is on");
        }
    }
}

#[test]
fn a_name_under_a_stored_selection_keeps_its_contrast() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (verse, from, to, chorus) = (at(100.0), at(90.0), at(400.0), at(500.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Verse", verse, 1, [60, 60, 60]);
    let take = s.add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
    s.markers.iter_mut().find(|m| m.id == take).unwrap().color = Some([255, 255, 255]);
    point_marker(s, "Chorus", chorus, 1, [40, 40, 200]);
    h.run_steps(2);
    let shown = texts(&h, "Verse");
    assert!(!shown.is_empty());
    let row = marker_ruler(&h);
    let (selection, _) = rects_in(&h, rgb([255, 255, 255]).gamma_multiply(0.5), row)[0];
    for (pos, ink, clip, index) in shown {
        let p = pos2(pos.x + 2.0, row.center().y);
        assert!(clip.contains(p));
        let (chip, behind) = opaque_under(&h, p, index).expect("an opaque chip sits behind the name");
        assert!(chip > selection, "what is behind the name is painted over the translucent selection, so it is all that shows");
        assert!(contrast(ink, behind) >= 4.5, "{ink:?} on {behind:?}");
    }
}

#[test]
fn a_notch_fits_the_shorter_of_unequal_rows_and_skips_hidden_tracks() {
    let (mut h, [verse, ..]) = marker_harness();
    let s = h.state_mut().engine.session_mut();
    s.tracks[0].height = TrackHeight::Micro;
    s.tracks[1].hidden = true;
    h.run_steps(2);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let x = x_of(s, tl, verse);
    let rows = h.state().edit_layout.rows.clone();
    assert_eq!(rows.len(), 2, "the hidden track has no row");
    let shorter = (rows[0].1[3] - rows[0].1[1]).min(rows[1].1[3] - rows[1].1[1]);
    let gap = (rows[0].1[3] + rows[1].1[1]) / 2.0;
    let notches: Vec<Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Path(p) if p.fill == rgb([200, 40, 40]) => Some(Rect::from_points(&p.points)),
            _ => None,
        })
        .filter(|r| r.contains(pos2(x, gap)))
        .collect();
    assert_eq!(notches.len(), 1, "one gap between the two shown rows");
    assert!(notches[0].height() <= shorter / 2.0 + 0.01, "the notch reaches at most a quarter of the shorter row each way");
}

/// The rectangles painted in `colours` inside `row`, top to bottom: the band's (starting at `x`)
/// and the pin's (centred on `x`), each with its colour.
fn stripes(h: &Harness<SoundApp>, colours: &[Color32], row: Rect, x: f32) -> (Vec<(Rect, Color32)>, Vec<(Rect, Color32)>) {
    let mut found: Vec<(Rect, Color32)> = h
        .output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Rect(r) if colours.contains(&r.fill) && row.contains(r.rect.center()) => Some((r.rect, r.fill)),
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| a.0.min.y.total_cmp(&b.0.min.y));
    let band = found.iter().copied().filter(|(r, _)| (r.min.x - x).abs() < 0.01).collect();
    let pin = found.into_iter().filter(|(r, _)| (r.center().x - x).abs() < 0.01 && (r.width() - 10.0).abs() < 0.01).collect();
    (band, pin)
}

#[test]
fn a_last_band_scrolled_past_leaves_no_name_and_no_description() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = sample_at(h.state().engine.session(), tl, tl.min.x + 100.0);
    let end = h.state().engine.session().content_end().max(at);
    point_marker(h.state_mut().engine.session_mut(), "Last", at, 1, [200, 40, 40]);
    let zoom = &mut h.state_mut().engine.session_mut().edit.zoom;
    zoom.scroll = end + (300.0 * zoom.samples_per_px) as Samples;
    h.run_steps(2);
    assert!(texts(&h, "Last").is_empty(), "the name does not follow the view past the band");
    use egui_kittest::kittest::NodeT;
    let node = h.get_by_role_and_label(Role::Group, "Markers");
    let description = node.accesskit_node().description().unwrap_or_default().to_owned();
    assert!(!description.contains("Last"), "a marker wholly left of the view is not described: {description}");
}

#[test]
fn a_last_marker_past_the_session_end_leaves_the_view_with_its_name() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = sample_at(h.state().engine.session(), tl, tl.min.x + 100.0);
    let name = "A last marker with a long name";
    point_marker(h.state_mut().engine.session_mut(), name, at, 1, [200, 40, 40]);
    h.run_steps(2);
    let width = rects_in(&h, rgb([200, 40, 40]), marker_ruler(&h))[0].1.width();
    scroll_by(&mut h, 110.0);
    assert!(name_extent(&h, name).is_some_and(|(_, shown)| shown.is_positive()), "its name stays while its band shows");
    assert!(description(&h).contains(name));
    scroll_by(&mut h, width);
    assert!(texts(&h, name).iter().all(|(_, _, clip, _)| !clip.is_positive()), "no tail of the name is left behind");
    assert!(!description(&h).contains(name), "nor is it described: {}", description(&h));
}

#[test]
fn a_name_that_fits_its_band_is_shown_whole() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |h: &Harness<SoundApp>, x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (verse, far) = (at(&h, 200.0), at(&h, 500.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Verse", verse, 1, [200, 40, 40]);
    point_marker(s, "Next", far, 1, [40, 40, 200]);
    h.run_steps(2);
    let width = name_extent(&h, "Verse").unwrap().0.width();
    // Next's flag reaches 5 px left of its start, so this leaves Verse's name 4 px in all to spare.
    let near = at(&h, 200.0 + width + 9.0);
    h.state_mut().engine.session_mut().markers.iter_mut().find(|m| m.name == "Next").unwrap().start = near;
    h.run_steps(2);
    let (text, clipped) = name_extent(&h, "Verse").expect("the name is painted");
    assert!((text.width() - width).abs() < 0.01, "no letter is dropped for space around the name: {} of {width}", text.width());
    assert_eq!(text, clipped, "and none is cut off");
    assert!(text.max.x < x_of(h.state().engine.session(), tl, near) - 5.0, "it ends before the next marker's flag");
    assert_one_shape(&h, "Verse", verse, rgb([200, 40, 40]));
}

/// 60 px is room for part of a long name, 24 px for a couple of letters, 12 px for none.
#[test]
fn a_name_is_shortened_to_its_band_and_left_out_of_one_too_short() {
    for (gap, shown) in [(60.0, true), (24.0, true), (12.0, false)] {
        let mut h = harness(3);
        let tl = timeline(&h);
        let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
        let (verse, next) = (at(200.0), at(200.0 + gap));
        let s = h.state_mut().engine.session_mut();
        point_marker(s, "Verse with a long name", verse, 1, [200, 40, 40]);
        point_marker(s, "Next", next, 1, [40, 40, 200]);
        h.run_steps(2);
        let next_x = x_of(h.state().engine.session(), tl, next);
        match name_extent(&h, "Verse with a long name") {
            Some((text, clipped)) => {
                assert!(shown, "{gap} px is too short for a name");
                assert!(text.max.x < next_x, "the name ends before the next marker: {text:?} {next_x}");
                assert_eq!(text, clipped, "it is shortened, not cut through a letter");
            }
            None => assert!(!shown, "{gap} px has room for part of the name"),
        }
        assert!(description(&h).contains("Verse with a long name"), "the full name is still described");
        // Hovering the marker tells the whole name.
        h.hover_at(pos2(x_of(h.state().engine.session(), tl, verse) + 2.0, marker_ruler(&h).center().y));
        h.run_steps(60);
        assert!(h.query_all_by_label_contains("Verse with a long name at").count() > 1, "the hover text shows beside the marker's own node");
    }
}

fn right_click(h: &mut Harness<SoundApp>, at: Pos2) {
    h.hover_at(at);
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
}

/// The marker control of `name` on the ruler.
fn marker_control<'a>(h: &'a Harness<'static, SoundApp>, name: &'a str) -> egui_kittest::Node<'a> {
    h.get_by(move |n| n.role() == Role::Button && n.label().is_some_and(|l| l.starts_with(&format!("{name} at "))))
}

#[test]
fn a_press_on_a_markers_name_reaches_it_and_the_band_past_the_name_still_adds() {
    let (mut h, [verse, ..]) = marker_harness();
    let id = h.state().engine.session().markers.iter().find(|m| m.name == "Verse").unwrap().id;
    let (text, _) = name_extent(&h, "Verse").unwrap();
    double_click(&mut h, text.right_center() - vec2(1.0, 0.0));
    assert_eq!(renaming(&h), Some(id), "a double-click on the name edits that marker");
    h.state_mut().dialogs.open = None;
    h.run_steps(30);
    click(&mut h, text.center());
    assert_eq!(h.state().engine.session().edit.selection, Range::point(verse), "a click on the name recalls it");
    h.run_steps(30);
    double_click(&mut h, text.right_center() + vec2(60.0, 0.0));
    assert_eq!(renaming(&h), None);
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "further along the band a double-click adds a marker");
}

#[test]
fn right_clicking_anywhere_on_a_marker_offers_to_delete_it_in_one_undo_step() {
    let (mut h, [verse, chorus, _]) = marker_harness();
    let has_verse = |h: &Harness<SoundApp>| h.state().engine.session().markers.iter().any(|m| m.name == "Verse");
    let (tl, y) = (timeline(&h), marker_ruler(&h).center().y);
    let (a, b) = (x_of(h.state().engine.session(), tl, verse), x_of(h.state().engine.session(), tl, chorus));
    let name = name_extent(&h, "Verse").unwrap().0.center().x;
    for x in [a, name, b - 20.0] {
        right_click(&mut h, pos2(x, y));
        assert!(has_verse(&h), "the right-click itself changes nothing");
        h.get_by_role_and_label(Role::Button, "Delete").click();
        h.run_steps(3);
        assert!(!has_verse(&h), "Delete at {x} deletes the marker under the right-click");
        assert_eq!(h.state().engine.session().markers.len(), 3, "and only that one");
        assert!(!crate::framework::widget_has_keyboard(&h.ctx), "a mouse user keeps the keyboard for the transport");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
        assert!(has_verse(&h), "one undo brings it back");
    }
}

#[test]
fn a_name_shared_by_markers_at_one_position_acts_on_the_one_under_the_pointer() {
    let (mut h, [verse, ..]) = marker_harness();
    point_marker(h.state_mut().engine.session_mut(), "Solo", verse, 1, [40, 200, 200]);
    h.run_steps(2);
    let row = marker_ruler(&h);
    let (top, bottom) = (row.min.y + rulers::BAND_INSET, row.max.y - rulers::BAND_INSET);
    let x = name_extent(&h, "Verse / Solo").expect("the stop's names read as one label").0.center().x;
    for (y, name) in [(top + (bottom - top) * 0.25, "Verse"), (top + (bottom - top) * 0.75, "Solo")] {
        right_click(&mut h, pos2(x, y));
        h.get_by_role_and_label(Role::Button, "Delete").click();
        h.run_steps(3);
        assert!(!h.state().engine.session().markers.iter().any(|m| m.name == name), "at {y}: {name}'s stripe of the name is under the pointer");
        assert_eq!(h.state().engine.session().markers.len(), 4, "only {name} went");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
    }
}

#[test]
fn going_to_a_marker_by_keyboard_says_where_it_was_recalled_to_not_where_it_was_painted() {
    let (mut h, [verse, ..]) = marker_harness();
    let painted = h.state().engine.session().markers.iter().find(|m| m.name == "Verse").unwrap().clone();
    // The marker is dropped elsewhere after the ruler read it, in the same pass.
    let moved = verse + 48_000;
    h.state_mut().run("markers.edit", json!({"id": painted.id.0, "at": moved})).unwrap();
    let session = h.state().engine.session_arc();
    rulers::go_to_and_say(h.state_mut(), &session, &painted);
    let app = h.state();
    assert_eq!(app.engine.session().edit.selection, Range::point(moved), "the marker is recalled where it now is");
    let at = session.format_position(moved, session.edit.main_counter);
    assert_eq!(app.ui.announcement, format!("Verse at {at}."), "and that is the position said");
}

#[test]
fn a_name_shared_with_view_only_locations_reaches_each_by_its_stripe() {
    let (mut h, [verse, ..]) = marker_harness();
    let s = h.state_mut().engine.session_mut();
    s.add_marker("Look", soundcraft_model::MarkerKind::None, verse, verse);
    s.add_marker("Glance", soundcraft_model::MarkerKind::None, verse, verse);
    h.run_steps(2);
    let row = marker_ruler(&h);
    let (top, bottom) = (row.min.y + rulers::BAND_INSET, row.max.y - rulers::BAND_INSET);
    let x = name_extent(&h, "Verse / Look / Glance").expect("the stop's names read as one label").0.center().x;
    for (k, name) in ["Verse", "Look", "Glance"].into_iter().enumerate() {
        let y = top + (bottom - top) * (k as f32 + 0.5) / 3.0;
        right_click(&mut h, pos2(x, y));
        assert!(h.query_by_role_and_label(Role::Button, "Delete").is_some(), "the menu opens at {y}");
        assert!(h.query_by_label(name).is_some(), "the menu of {name} opens at {y}");
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
    }
}

#[test]
fn a_marker_drags_by_its_name_and_a_right_click_that_slips_opens_its_menu_in_place() {
    let (mut h, [verse, ..]) = marker_harness();
    let start = |h: &Harness<SoundApp>| h.state().engine.session().markers.iter().find(|m| m.name == "Verse").unwrap().start;
    let at = name_extent(&h, "Verse").unwrap().0.center();
    h.hover_at(at);
    h.step();
    for (pos, pressed) in [(at, true), (at + vec2(4.0, 0.0), false)] {
        h.hover_at(pos);
        h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Delete").is_some(), "the menu opens");
    assert_eq!(start(&h), verse, "and the marker stays where it was");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    drag(&mut h, at, at + vec2(80.0, 0.0));
    let moved = x_of(h.state().engine.session(), timeline(&h), start(&h)) - x_of(h.state().engine.session(), timeline(&h), verse);
    assert!((moved - 80.0).abs() <= 1.0, "the marker follows the pointer from where its name was grabbed: {moved}");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(start(&h), verse, "one undo puts it back");
}

#[test]
fn right_clicking_the_empty_marker_ruler_opens_no_menu() {
    let (mut h, [verse, ..]) = marker_harness();
    let at = pos2(x_of(h.state().engine.session(), timeline(&h), verse) - 60.0, marker_ruler(&h).center().y);
    right_click(&mut h, at);
    assert!(h.query_by_role_and_label(Role::Button, "Go To").is_none());
}

#[test]
fn a_right_click_on_the_band_above_a_stored_selection_reaches_the_band() {
    let (mut h, [verse, chorus, _]) = marker_harness();
    let (from, to) = (verse + (chorus - verse) / 2, verse + (chorus - verse) * 3 / 4);
    h.state_mut().engine.session_mut().add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
    h.run_steps(2);
    let row = marker_ruler(&h);
    // Near the selection's end, clear of its name, which covers the band's full height.
    let x = x_of(h.state().engine.session(), timeline(&h), to) - 8.0;
    for (y, name) in [(row.min.y + rulers::BAND_INSET + 0.5, "Verse"), (row.center().y, "Take")] {
        right_click(&mut h, pos2(x, y));
        h.get_by_role_and_label(Role::Button, "Delete").click();
        h.run_steps(3);
        assert!(!h.state().engine.session().markers.iter().any(|m| m.name == name), "at {y}: {name}'s colour is under the pointer");
        assert_eq!(h.state().engine.session().markers.len(), 4, "only {name} went");
        h.state_mut().run("edit.undo", json!({})).unwrap();
        h.run_steps(3);
    }
}

#[test]
fn view_only_markers_at_one_sample_each_stay_reachable_while_only_their_name_shows() {
    let mut h = harness(3);
    scroll_by(&mut h, 2_000.0);
    let tl = timeline(&h);
    let at = sample_at(h.state().engine.session(), tl, tl.min.x - 12.0);
    let s = h.state_mut().engine.session_mut();
    s.add_marker("First look", soundcraft_model::MarkerKind::None, at, at);
    s.add_marker("Second look", soundcraft_model::MarkerKind::None, at, at);
    h.run_steps(2);
    for name in ["First look", "Second look"] {
        assert!(description(&h).contains(name));
        marker_control(&h, name).focus();
        h.run_steps(2);
        assert!(marker_control(&h, name).is_focused(), "{name} takes the keyboard focus");
    }
}

#[test]
fn the_keyboard_reaches_each_marker_and_its_menu() {
    let (mut h, [verse, chorus, _]) = marker_harness();
    let selection = |h: &Harness<SoundApp>| h.state().engine.session().edit.selection;
    let menu_key = |h: &mut Harness<SoundApp>| {
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
        h.run_steps(4);
    };
    marker_control(&h, "Verse").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Tab);
    h.run_steps(2);
    assert!(marker_control(&h, "Chorus").is_focused(), "Tab goes on to the next marker in time order");
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    assert_eq!(selection(&h), Range::point(chorus), "Enter goes to the focused marker");
    assert_eq!(h.state().dialogs.open_name(), None, "and does not also run the add-marker shortcut");

    marker_control(&h, "Verse").focus();
    h.run_steps(2);
    menu_key(&mut h);
    assert!(h.get_by_role_and_label(Role::Button, "Go To").is_focused(), "the menu takes the focus at its first item");
    assert_eq!(selection(&h), Range::point(chorus), "opening it recalls nothing");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::Button, "Go To").is_none() && marker_control(&h, "Verse").is_focused(), "Escape goes back to the marker");
    menu_key(&mut h);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(selection(&h), Range::point(verse), "Go To goes there");
    assert!(h.state().ui.announcement.starts_with("Verse at "), "and says so: {}", h.state().ui.announcement);

    menu_key(&mut h);
    h.get_by_role_and_label(Role::Button, "Edit…").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert_eq!(h.state().dialogs.open_name(), Some("edit_memory_location"));
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(marker_control(&h, "Verse").is_focused(), "the dialog gives the focus back to the marker");

    // Moved out of view in its dialog, it hands the focus to the nearest marker still there.
    menu_key(&mut h);
    h.get_by_role_and_label(Role::Button, "Edit…").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    h.state_mut().run("markers.edit", json!({"name": "Verse", "at": verse * 1_000})).unwrap();
    h.key_press(egui::Key::Escape);
    h.run_steps(4);
    assert!(marker_control(&h, "Chorus").is_focused(), "the focus is not lost with the marker");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.run_steps(2);
    marker_control(&h, "Verse").focus();
    h.run_steps(2);

    menu_key(&mut h);
    h.get_by_role_and_label(Role::Button, "Delete").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(4);
    assert!(!h.state().engine.session().markers.iter().any(|m| m.name == "Verse"));
    assert!(marker_control(&h, "Chorus").is_focused(), "the focus moves on to the marker beside the deleted one");
    assert_eq!(h.state().ui.announcement, "Deleted Verse.", "a screen reader hears what went");
    assert_eq!(selection(&h), Range::point(verse), "the Enter that deleted it does not also go to the next marker");
}

/// Plus and minus nudge the focused marker instead of the selection, one undo step a press, and it
/// keeps the focus even past the edge of the view.
#[test]
fn the_nudge_keys_move_the_focused_marker() {
    let (mut h, [verse, chorus, _]) = marker_harness();
    let start = |h: &Harness<SoundApp>| h.state().engine.session().markers.iter().find(|m| m.name == "Verse").unwrap().start;
    let press = |h: &mut Harness<SoundApp>, key| {
        h.key_press(key);
        h.run_steps(4);
    };
    let selection = h.state().engine.session().edit.selection;
    marker_control(&h, "Verse").focus();
    h.run_steps(2);
    press(&mut h, egui::Key::Equals);
    let later = start(&h);
    let s = h.state().engine.session();
    assert_eq!(later, verse + s.edit.nudge.step_samples(verse, s.sample_rate, &s.tempo, s.frame_rate), "plus moves it later by the Nudge value");
    let at = s.format_position(later, s.edit.main_counter);
    assert_eq!(h.state().ui.announcement, format!("Verse at {at}."), "a screen reader hears its new place");
    press(&mut h, egui::Key::Minus);
    assert_eq!(start(&h), verse, "minus moves it back");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(start(&h), later, "each press is one undo step, and the marker lets Undo through");
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(start(&h), verse, "and Redo");
    assert!(marker_control(&h, "Verse").is_focused());
    // Undo in the same pass as a nudge takes back that nudge, not the edit before it.
    let undo = h.state().engine.undo_history().len();
    for (key, modifiers) in [(egui::Key::Equals, egui::Modifiers::NONE), (egui::Key::Z, egui::Modifiers::COMMAND)] {
        for pressed in [true, false] {
            h.event(egui::Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        }
    }
    h.step();
    assert_eq!((start(&h), h.state().engine.undo_history().len()), (verse, undo));
    h.state_mut().run("edit.redo", json!({})).unwrap();
    assert_eq!(start(&h), later, "the nudge was made first, then undone");
    h.state_mut().run("edit.undo", json!({})).unwrap();

    h.state_mut().run("view.nudge", json!({"value": {"seconds": 1000.0}})).unwrap();
    h.run_steps(2);
    press(&mut h, egui::Key::Plus);
    assert!(start(&h) > chorus);
    assert!(marker_control(&h, "Verse").is_focused(), "the view follows it, so it keeps the focus");
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(start(&h), verse);
    assert!(marker_control(&h, "Verse").is_focused(), "also when Undo takes it back out of view");
    press(&mut h, egui::Key::Plus);
    assert!(start(&h) > chorus);
    press(&mut h, egui::Key::Minus);
    press(&mut h, egui::Key::Minus);
    assert_eq!(start(&h), 0, "it stops at the session's start");
    let said = h.state().ui.announcements;
    press(&mut h, egui::Key::Minus);
    assert!(h.state().ui.announcements > said, "and says so");
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert!(start(&h) > 0, "a press that moves nothing leaves no undo step");
    h.run_steps(4);
    assert!(marker_control(&h, "Verse").is_focused());
    assert_eq!(h.state().engine.session().edit.selection, selection, "the selection stays");
}

/// A held key nudges the focused marker once, however often it repeats, and a scripted press of the
/// same key meanwhile still counts.
#[test]
fn a_scripted_press_nudges_the_focused_marker_while_the_key_is_held() {
    let (mut h, _) = marker_harness();
    marker_control(&h, "Verse").focus();
    h.run_steps(2);
    let undo = h.state().engine.undo_history().len();
    let held = egui::Event::Key { key: egui::Key::Equals, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
    for _ in 0..3 {
        h.event(held.clone());
        h.step();
    }
    assert_eq!(h.state().engine.undo_history().len(), undo + 1, "the key's repeats don't count");
    // What the control channel's presses go through, which this harness has no frame hook for.
    let app = h.state_mut();
    app.synthetic.push(held.clone());
    let mut input = egui::RawInput::default();
    app.raw_input_hook(&egui::Context::default(), &mut input);
    for event in input.events {
        h.event(event);
    }
    h.step();
    assert_eq!(h.state().engine.undo_history().len(), undo + 2);
}

/// Undo with other keys works from a focused marker by those keys, and no longer by the old ones.
#[test]
fn undo_moved_to_other_keys_works_from_a_focused_marker() {
    let (mut h, [verse, ..]) = marker_harness();
    let start = |h: &Harness<SoundApp>| h.state().engine.session().markers.iter().find(|m| m.name == "Verse").unwrap().start;
    h.state_mut().run("ui.shortcut", json!({"command": "edit.undo", "shortcut": "Cmd+Alt+K"})).unwrap();
    marker_control(&h, "Verse").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Equals);
    h.run_steps(4);
    let later = start(&h);
    assert!(later > verse);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert_eq!(start(&h), later);
    h.key_press_modifiers(egui::Modifiers::COMMAND | egui::Modifiers::ALT, egui::Key::K);
    h.run_steps(4);
    assert_eq!(start(&h), verse);
    assert!(marker_control(&h, "Verse").is_focused());
}

#[test]
fn undo_on_a_focused_marker_with_nothing_to_take_back_changes_nothing() {
    let mut h = harness(1);
    while h.state_mut().engine.undo() {}
    let verse = sample_at(h.state().engine.session(), timeline(&h), timeline(&h).min.x + 150.0);
    point_marker(h.state_mut().engine.session_mut(), "Verse", verse, 1, [200, 40, 40]);
    h.run_steps(2);
    assert!(!h.state().engine.can_undo());
    marker_control(&h, "Verse").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Z);
    h.run_steps(4);
    assert!(h.state().engine.session().markers.iter().any(|m| m.name == "Verse" && m.start == verse));
    assert!(marker_control(&h, "Verse").is_focused());
}

#[test]
fn a_band_that_ends_at_the_view_edge_is_not_described() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (intro, verse) = (at(50.0), at(200.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Intro", intro, 1, [200, 40, 40]);
    point_marker(s, "Verse", verse, 1, [40, 80, 220]);
    h.state_mut().engine.session_mut().edit.zoom.scroll = verse;
    h.run_steps(2);
    let x = x_of(h.state().engine.session(), tl, verse);
    assert!((x - tl.min.x).abs() < 0.01, "Verse starts at the view's left edge, where Intro's band ends");
    let d = description(&h);
    assert!(d.contains("Verse") && !d.contains("Intro"), "only the band that shows is described: {d}");
}

#[test]
fn a_long_name_leaves_the_next_pin_showing_where_a_press_reaches_it() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let (a, b) = {
        let s = h.state().engine.session();
        (sample_at(s, tl, tl.min.x + 200.0), sample_at(s, tl, tl.min.x + 230.0))
    };
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "A very long marker name that runs on", a, 1, [200, 40, 40]);
    point_marker(s, "B", b, 1, [40, 40, 200]);
    h.run_steps(2);
    let row = marker_ruler(&h);
    let p = pos2(x_of(h.state().engine.session(), tl, b) - 3.0, row.center().y);
    let painted = opaque_under(&h, p, h.output().shapes.len()).map(|(_, c)| c);
    assert_eq!(painted, Some(rgb([40, 40, 200])), "B's pin shows at the press point");
    click(&mut h, p);
    assert_eq!(h.state().engine.session().edit.selection, Range::point(b));
}

#[test]
fn close_pins_split_where_a_press_switches_between_them() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let (a, b) = {
        let s = h.state().engine.session();
        (sample_at(s, tl, tl.min.x + 300.0), sample_at(s, tl, tl.min.x + 306.0))
    };
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "A", a, 1, [200, 40, 40]);
    point_marker(s, "B", b, 1, [40, 40, 200]);
    h.run_steps(2);
    let row = marker_ruler(&h);
    let (xa, xb) = (x_of(h.state().engine.session(), tl, a), x_of(h.state().engine.session(), tl, b));
    for (p, want, colour) in [(pos2(xa + 2.0, row.center().y), a, [200, 40, 40]), (pos2(xb - 2.0, row.center().y), b, [40, 40, 200])] {
        let painted = opaque_under(&h, p, h.output().shapes.len()).map(|(_, c)| c);
        assert_eq!(painted, Some(rgb(colour)), "the pin shown at {p:?} is the nearer one");
        h.run_steps(30);
        click(&mut h, p);
        assert_eq!(h.state().engine.session().edit.selection, Range::point(want), "and a press there reaches it");
    }
}

fn description(h: &Harness<SoundApp>) -> String {
    use egui_kittest::kittest::NodeT;
    h.get_by_role_and_label(Role::Group, "Markers").accesskit_node().description().unwrap_or_default().to_owned()
}

/// Scroll the Edit window right by `px` at the current zoom.
fn scroll_by(h: &mut Harness<SoundApp>, px: f32) {
    let zoom = &mut h.state_mut().engine.session_mut().edit.zoom;
    zoom.scroll += (px * zoom.samples_per_px as f32) as Samples;
    h.run_steps(2);
}

#[test]
fn a_band_keeps_its_name_after_a_selection_inside_it_scrolls_away() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (verse, from, to, chorus) = (at(50.0), at(100.0), at(160.0), at(600.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Verse", verse, 1, [200, 40, 40]);
    let take = s.add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
    s.markers.iter_mut().find(|m| m.id == take).unwrap().color = Some([20, 180, 180]);
    point_marker(s, "Chorus", chorus, 1, [40, 40, 200]);
    scroll_by(&mut h, 130.0);
    let shown = texts(&h, "Verse");
    assert!(shown.iter().any(|(at, _, clip, _)| clip.is_positive() && at.x >= tl.min.x), "the band's name is still painted: {shown:?}");
    assert!(texts(&h, "Take").is_empty(), "a name from a stop scrolled away is not drawn over it");
}

#[test]
fn a_band_name_held_at_the_edge_moves_past_a_selection_pin_just_inside_it() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (verse, from, to, chorus) = (at(50.0), at(100.0), at(160.0), at(600.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Verse", verse, 1, [200, 40, 40]);
    let take = s.add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
    s.markers.iter_mut().find(|m| m.id == take).unwrap().color = Some([20, 180, 180]);
    point_marker(s, "Chorus", chorus, 1, [40, 40, 200]);
    // Verse's start is off to the left; Take's pin sits just inside the view's left edge, where
    // Verse's name is held.
    scroll_by(&mut h, 97.0);
    let x = x_of(h.state().engine.session(), tl, from);
    assert!(x > tl.min.x && x < tl.min.x + 8.0, "Take's pin is just inside the edge: {x}");
    let pin = h.output().shapes.iter().any(|c| match &c.shape {
        Shape::Path(p) if p.fill == rgb([20, 180, 180]) => {
            let r = Rect::from_points(&p.points).intersect(c.clip_rect);
            r.is_positive() && r.x_range().contains(x)
        }
        _ => false,
    });
    assert!(pin, "Take's pin still shows");
    let shown = texts(&h, "Verse");
    assert!(
        shown.iter().any(|(at, _, clip, _)| clip.is_positive() && at.x > x + 5.0 && clip.min.x >= x + 5.0 - 0.01),
        "the band's name shows, after the pin and clear of it: {shown:?}"
    );
    assert!(description(&h).contains("Verse"));
}

/// Whether a stored selection's end at `x` shows: it is a two-tone tick, a wider stroke painted
/// first with a narrower one on top along the same line, crossing the ruler; nothing painted after
/// it covers its middle; and one of its two strokes reads (4.5:1) on each of `under`.
fn tick_shows(h: &Harness<SoundApp>, x: f32, row: Rect, under: &[Color32]) -> Result<(), String> {
    let shapes = &h.output().shapes;
    let ticks: Vec<(usize, [Pos2; 2], Stroke, Rect)> = shapes
        .iter()
        .enumerate()
        .filter_map(|(i, c)| match &c.shape {
            Shape::LineSegment { points, stroke } if (points[0].x - x).abs() < 0.01 && (points[1].x - x).abs() < 0.01 && row.contains(points[0]) => {
                Some((i, *points, *stroke, c.clip_rect))
            }
            _ => None,
        })
        .collect();
    let [(outer_at, outer_line, outer, outer_clip), (inner_at, inner_line, inner, inner_clip)] = ticks[..] else {
        return Err(format!("the end at {x} is not one two-tone tick: {ticks:?}"));
    };
    if outer_at >= inner_at || outer.width <= inner.width {
        return Err(format!("the wider stroke goes first, under the narrower one: {ticks:?}"));
    }
    if outer_line != inner_line {
        return Err(format!("both strokes run between the same ends: {ticks:?}"));
    }
    let (top, bottom) = (outer_line[0].y.min(outer_line[1].y), outer_line[0].y.max(outer_line[1].y));
    if !(top < row.max.y && bottom > row.min.y && bottom - top > row.height() / 2.0) {
        return Err(format!("the tick crosses the ruler: {outer_line:?} in {row:?}"));
    }
    let middle = pos2(x, row.center().y);
    // Each stroke's own clip lets most of it through, across the ruler.
    for clip in [outer_clip, inner_clip] {
        let shown = clip.intersect(Rect::from_two_pos(outer_line[0], outer_line[1]).expand2(vec2(0.5, 0.0)));
        if !(clip.contains(middle) && shown.height() > row.height() / 2.0) {
            return Err(format!("the tick at {x} is clipped away by {clip:?}"));
        }
    }
    if let Some((i, c)) = shapes.iter().enumerate().skip(inner_at + 1).find(|(_, c)| {
        !matches!(c.shape, Shape::LineSegment { .. }) && c.clip_rect.contains(middle) && c.shape.visual_bounding_rect().contains(middle)
    }) {
        return Err(format!("the tick at {x} is covered by shape {i}: {:?}", c.shape));
    }
    for &colour in under {
        if contrast(outer.color, colour) < 4.5 && contrast(inner.color, colour) < 4.5 {
            return Err(format!("the tick at {x} does not read on {colour:?}: {ticks:?}"));
        }
    }
    Ok(())
}

#[test]
fn a_selection_on_a_band_of_its_own_colour_shows_both_ends() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (verse, from, to, chorus) = (at(50.0), at(100.0), at(200.0), at(400.0));
    let s = h.state_mut().engine.session_mut();
    s.add_marker("Verse", soundcraft_model::MarkerKind::Marker, verse, verse);
    s.add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
    s.add_marker("Chorus", soundcraft_model::MarkerKind::Marker, chorus, chorus);
    h.run_steps(2);
    let (row, s) = (marker_ruler(&h), h.state().engine.session());
    for end in [from, to] {
        tick_shows(&h, x_of(s, tl, end), row, &[rulers::DEFAULT_MARKER_COLOUR]).unwrap();
    }
}

#[test]
fn overlapping_selections_each_show_both_ends() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (verse, ends, chorus) = (at(50.0), [at(100.0), at(300.0), at(200.0), at(400.0)], at(600.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Verse", verse, 1, [200, 40, 40]);
    for (name, colour, range) in [("S1", [20, 180, 180], &ends[..2]), ("S2", [180, 20, 180], &ends[2..])] {
        let id = s.add_marker(name, soundcraft_model::MarkerKind::Selection, range[0], range[1]);
        s.markers.iter_mut().find(|m| m.id == id).unwrap().color = Some(colour);
    }
    point_marker(s, "Chorus", chorus, 1, [40, 40, 200]);
    h.run_steps(2);
    let (row, s) = (marker_ruler(&h), h.state().engine.session());
    for end in ends {
        tick_shows(&h, x_of(s, tl, end), row, &[rgb([200, 40, 40])]).unwrap();
    }
}

#[test]
fn a_selection_end_shows_on_every_stripe_of_coincident_markers() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (stop, from, to, chorus) = (at(50.0), at(100.0), at(200.0), at(600.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Light", stop, 1, [255, 255, 255]);
    point_marker(s, "Dark", stop, 1, [0, 0, 0]);
    let take = s.add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
    s.markers.iter_mut().find(|m| m.id == take).unwrap().color = Some([128, 128, 128]);
    point_marker(s, "Chorus", chorus, 1, [40, 40, 200]);
    h.run_steps(2);
    let (row, s) = (marker_ruler(&h), h.state().engine.session());
    for end in [from, to] {
        tick_shows(&h, x_of(s, tl, end), row, &[Color32::WHITE, Color32::BLACK]).unwrap();
    }
}

#[test]
fn a_selection_end_shows_over_a_name_that_runs_across_it() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (from, verse, to, chorus) = (at(200.0), at(300.0), at(380.0), at(700.0));
    let s = h.state_mut().engine.session_mut();
    let take = s.add_marker("Take", soundcraft_model::MarkerKind::Selection, from, to);
    s.markers.iter_mut().find(|m| m.id == take).unwrap().color = Some([20, 180, 180]);
    point_marker(s, "Verse, with a name long enough to run past the take's end", verse, 1, [200, 40, 40]);
    point_marker(s, "Chorus", chorus, 1, [40, 40, 200]);
    h.run_steps(2);
    let (row, s) = (marker_ruler(&h), h.state().engine.session());
    let end = x_of(s, tl, to);
    let name = texts(&h, "Verse, with a name long enough to run past the take's end");
    assert!(name.iter().any(|(at, _, clip, _)| at.x < end && clip.max.x > end), "the name runs across the take's end: {name:?}");
    tick_shows(&h, end, row, &[rgb([200, 40, 40])]).unwrap();
}

#[test]
fn the_name_of_the_band_at_the_view_edge_wins_over_an_earlier_long_name() {
    // (view-only location, Verse), in pixels from the view's left edge: with Verse's name moved
    // to the edge, and with Verse close enough that its name needs no moving.
    for (a, verse) in [(-50.0, -48.0), (-5.0, -3.0), (-10.0, -6.0), (-3.0, -1.0), (-1.0, 0.0)] {
        let mut h = harness(3);
        scroll_by(&mut h, 2_000.0);
        let tl = timeline(&h);
        let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
        let (a_at, verse_at, c) = (at(a), at(verse), at(200.0));
        let s = h.state_mut().engine.session_mut();
        let view = s.add_marker("A view-only location with a long name that runs on", soundcraft_model::MarkerKind::None, a_at, a_at);
        s.markers.iter_mut().find(|m| m.id == view).unwrap().color = Some([20, 180, 180]);
        point_marker(s, "Verse", verse_at, 1, [200, 40, 40]);
        point_marker(s, "C", c, 1, [40, 40, 200]);
        h.run_steps(2);
        let shown = texts(&h, "Verse");
        assert!(
            shown.iter().any(|(at, _, clip, _)| clip.is_positive() && at.x >= tl.min.x),
            "A at {a}, Verse at {verse}: Verse's name is painted: {shown:?}"
        );
    }
}

#[test]
fn a_pin_clipped_away_by_a_close_neighbour_is_not_described() {
    let mut h = harness(3);
    scroll_by(&mut h, 2_000.0);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, x);
    let (a, b) = (at(tl.min.x - 4.0), at(tl.min.x + 2.0));
    let s = h.state_mut().engine.session_mut();
    let hidden = s.add_marker("Hidden", soundcraft_model::MarkerKind::None, a, a);
    s.markers.iter_mut().find(|m| m.id == hidden).unwrap().color = Some([20, 180, 180]);
    point_marker(s, "B", b, 1, [40, 40, 200]);
    h.run_steps(2);
    let description = description(&h);
    assert!(description.contains("B starts at"), "{description}");
    assert!(!description.contains("Hidden"), "its pin is clipped away at the midpoint, so nothing of it shows: {description}");
}

#[test]
fn only_the_part_of_a_stop_in_view_is_described() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (stop, next, end) = (at(50.0), at(90.0), at(600.0));
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Point", stop, 1, [200, 40, 40]);
    s.add_marker("Look", soundcraft_model::MarkerKind::None, stop, stop);
    s.add_marker("Take", soundcraft_model::MarkerKind::Selection, stop, end);
    point_marker(s, "Next", next, 1, [40, 40, 200]);
    scroll_by(&mut h, 200.0);
    let description = description(&h);
    assert!(description.contains("Take starts at"), "the selection reaches into view: {description}");
    assert!(!description.contains("Point") && !description.contains("Look"), "the stop's other locations are out of view: {description}");
}

#[test]
fn markers_at_one_sample_each_show_their_colour_in_the_notch() {
    let mut h = harness(3);
    let tl = timeline(&h);
    let at = sample_at(h.state().engine.session(), tl, tl.min.x + 300.0);
    let (red, blue) = ([200, 40, 40], [40, 80, 220]);
    let s = h.state_mut().engine.session_mut();
    point_marker(s, "Intro", at, 1, red);
    point_marker(s, "Count-in", at, 1, blue);
    h.run_steps(2);
    let x = x_of(h.state().engine.session(), tl, at);
    let rows = h.state().edit_layout.rows.clone();
    let gap = (rows[0].1[3] + rows[1].1[1]) / 2.0;
    // The part of the notch each colour leaves showing: its diamond, cut to where it is clipped.
    let shown = |colour: [u8; 3]| -> Vec<Rect> {
        h.output()
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                Shape::Path(p) if p.fill == rgb(colour) => Some(Rect::from_points(&p.points).intersect(c.clip_rect)),
                _ => None,
            })
            .filter(|r| r.is_positive() && r.x_range().contains(x) && (r.min.y - 4.0..=r.max.y + 4.0).contains(&gap))
            .collect()
    };
    let (reds, blues) = (shown(red), shown(blue));
    assert_eq!((reds.len(), blues.len()), (1, 1), "each colour has its part of the notch in the first gap");
    let (r, b) = (reds[0], blues[0]);
    assert!(!r.intersect(b).is_positive(), "neither colour covers the other: {r:?} {b:?}");
    let whole = r.union(b);
    assert!(whole.height() <= rows[0].1[3] - rows[0].1[1], "the parts stay within one notch: {whole:?}");
}

#[test]
fn only_point_markers_on_shown_rulers_leave_notches() {
    let (mut h, _) = marker_harness();
    let tl = timeline(&h);
    let at = |x: f32| sample_at(h.state().engine.session(), tl, tl.min.x + x);
    let (a, b, c) = (at(320.0), at(340.0), at(360.0));
    let s = h.state_mut().engine.session_mut();
    let coloured = |s: &mut Session, id, colour| s.markers.iter_mut().find(|m| m.id == id).unwrap().color = Some(colour);
    let view = s.add_marker("View", soundcraft_model::MarkerKind::None, a, a);
    coloured(s, view, [10, 200, 90]);
    let take = s.add_marker("Take", soundcraft_model::MarkerKind::Selection, b, b + 100);
    coloured(s, take, [200, 10, 90]);
    point_marker(s, "Hidden ruler", c, 5, [90, 10, 200]);
    h.run_steps(2);
    for colour in [[10, 200, 90], [200, 10, 90], [90, 10, 200]] {
        let notches = h
            .output()
            .shapes
            .iter()
            .filter(|c| matches!(&c.shape, Shape::Path(p) if p.fill == rgb(colour) && Rect::from_points(&p.points).center().y > tl.min.y))
            .count();
        assert_eq!(notches, 0, "{colour:?} leaves no notch between the tracks");
    }
}

/// Two audio tracks; on the first, clips A (48_000..144_000) and B (192_000..240_000) from a 10 s
/// file, in view at 400 samples a pixel, with the Grabber in `mode`.
fn move_harness(mode: &str) -> (Harness<'static, SoundApp>, ClipId, ClipId) {
    let (mut h, a, b) = trim_harness(mode, 96_000);
    {
        let s = h.state_mut().engine.session_mut();
        let pl = s.tracks[0].playlist_mut().unwrap();
        let c = pl.clips.iter_mut().find(|c| c.id == b).unwrap();
        c.start = 192_000;
        c.length = 48_000;
    }
    h.state_mut().run("track.new", json!({"count": 1})).unwrap();
    h.state_mut().run("edit.tool", json!({"tool": "grabber"})).unwrap();
    h.run_steps(2);
    (h, a, b)
}

/// The filled clip bodies painted in row `i` that start at `x0`, with their fill (the drop
/// outline, which is only stroked, is not one).
fn bodies_in_row(h: &Harness<SoundApp>, i: usize, x0: f32) -> Vec<(Rect, Color32)> {
    let r = row(h, i);
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Rect(b)
                if b.fill.a() > 0
                    && (b.rect.min.x - x0).abs() < 1.0
                    && b.rect.height() > 20.0
                    && r.contains(b.rect.center())
                    && b.rect.width() > 4.0 =>
            {
                Some((b.rect, b.fill))
            }
            _ => None,
        })
        .collect()
}

/// Where the current clip drag will leave `clip`: its track and start.
fn move_landing(h: &Harness<SoundApp>, clip: ClipId) -> (TrackId, Samples) {
    let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("not moving") };
    let (_, t, there) = super::drag::move_landings(&drag.plan, drag.delta, drag.copy).into_iter().find(|l| l.0 == clip).expect("the clip moves");
    (t, there.start)
}

#[test]
fn a_midi_clip_dragged_with_another_one_lands_on_the_bar_it_was_dropped_on() {
    // Two bars at 120 bpm on a track that counts in bars and beats. From 8 s on the tempo is 60.
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    e.execute("track.timebase", &json!({"tracks": ["Keys"], "ticks": true})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 60, "at": 384_000})).unwrap();
    let [a, b] = [0, 96_000].map(|at| {
        let r = e.execute("midi.new_clip", &json!({"track": "Keys", "start": at, "length": 96_000})).unwrap();
        ClipId(r["clip"].as_u64().unwrap())
    });
    e.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    e.execute("edit.mode", &json!({"mode": "grid"})).unwrap();
    e.execute("view.zoom_set", &json!({"samples_per_px": 1000})).unwrap();
    e.execute("view.scroll", &json!({"to": 0})).unwrap();
    e.execute("edit.select", &json!({"clips": [a.0, b.0]})).unwrap();
    let mut h = harness_with(e);
    h.run_steps(2);
    // The second clip is grabbed and dropped on bar 6, at 12 s.
    let from = pos2(clip_x(&h, 96_000) + 40.0, row(&h, 0).center().y);
    let to = pos2(clip_x(&h, 576_000) + 40.0, from.y);
    hold_drag(&mut h, from, to);
    let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("not moving") };
    let mut shown = super::drag::move_landings(&drag.plan, drag.delta, drag.copy);
    shown.sort_by_key(|l| l.0.0);
    assert_eq!(shown[1].2.start, 576_000, "shown on the bar line");
    h.drop_at(to);
    h.step();
    let s = h.state().engine.session();
    let landed = [a, b].map(|c| s.find_clip(c).unwrap().1.range());
    assert_eq!([shown[0].2, shown[1].2], landed, "both land where the drag showed them, as long as it showed them");
}

#[test]
fn a_clip_drag_paints_the_clip_where_the_drop_will_leave_it() {
    for mode in ["slip", "grid"] {
        let (mut h, a, _) = move_harness(mode);
        let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
        let original = bodies_in_row(&h, 0, clip_x(&h, old_a.start))[0];
        let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
        let to = from + vec2(57.0, 0.0);
        hold_drag(&mut h, from, to);
        assert_eq!(h.state().engine.session().find_clip(a).unwrap().1, &old_a, "{mode}: the session changes only on release");
        let (t, start) = move_landing(&h, a);
        assert!(start > old_a.start, "{mode}: the clip moves right");
        let ghost = bodies_in_row(&h, 0, clip_x(&h, start));
        let &(r, fill) = ghost.first().unwrap_or_else(|| panic!("{mode}: the moving clip is painted where it lands"));
        assert!((r.max.x - clip_x(&h, start + old_a.length)).abs() < 1.5, "{mode}: at its full length");
        assert!(fill.a() < original.1.a(), "{mode}: see-through, over the lane");
        // The original stays where it is until the drop.
        assert!(!bodies_in_row(&h, 0, clip_x(&h, old_a.start)).is_empty(), "{mode}");
        h.drop_at(to);
        h.step();
        let s = h.state().engine.session();
        let (t2, c) = s.find_clip(a).unwrap();
        assert_eq!((t2, c.start), (t, start), "{mode}: the drop lands where the preview was drawn");
    }
}

#[test]
fn a_clip_dragged_to_another_track_is_painted_on_that_track() {
    let (mut h, a, b) = move_harness("slip");
    h.state_mut().run("edit.select", json!({"clips": [a.0, b.0]})).unwrap();
    h.step();
    let s = h.state().engine.session_arc();
    let old_a = s.find_clip(a).unwrap().1.clone();
    let second = s.tracks[1].id;
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let to = pos2(from.x + 30.0, row(&h, 1).center().y);
    hold_drag(&mut h, from, to);
    for clip in [a, b] {
        let (t, start) = move_landing(&h, clip);
        assert_eq!(t, second, "both selected clips go to the track below");
        assert!(!bodies_in_row(&h, 1, clip_x(&h, start)).is_empty(), "{clip:?} is painted on the track below");
    }
    let landings = [move_landing(&h, a), move_landing(&h, b)];
    h.drop_at(to);
    h.step();
    let s = h.state().engine.session();
    for (clip, want) in [a, b].into_iter().zip(landings) {
        let (t, c) = s.find_clip(clip).unwrap();
        assert_eq!((t, c.start), want, "{clip:?} lands where it was drawn");
    }
}

/// #1623: Shift keeps a clip drag vertical, off the grid or not, and letting go of it frees the drag.
#[test]
fn shift_keeps_a_clip_drag_at_its_time() {
    for mode in ["slip", "grid"] {
        let (mut h, a, _) = move_harness(mode);
        // Off the grid, so a snap would show as a move.
        h.state_mut().engine.session_mut().find_clip_mut(a).unwrap().start = 48_321;
        h.run_steps(2);
        let second = h.state().engine.session().tracks[1].id;
        let from = pos2(clip_x(&h, 48_321) + 40.0, row(&h, 0).center().y);
        let to = pos2(from.x + 57.0, row(&h, 1).center().y);
        hold_drag(&mut h, from, to);
        assert_ne!(move_landing(&h, a).1, 48_321, "{mode}: free without Shift");
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::SHIFT));
        h.step();
        assert_eq!(move_landing(&h, a), (second, 48_321), "{mode}: the ghost shows the clip straight below");
        h.drop_at(to);
        h.step();
        let (t, c) = h.state().engine.session().find_clip(a).unwrap();
        assert_eq!((t, c.start), (second, 48_321), "{mode}: the drop keeps the time");
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
        h.state_mut().run("edit.undo", json!({})).unwrap();
        assert_ne!(h.state().engine.session().find_clip(a).unwrap().0, second, "{mode}: one undo step");
    }
}

#[test]
fn a_clip_dragged_past_the_session_start_is_painted_where_the_drop_stops_it() {
    let (mut h, a, b) = move_harness("slip");
    h.state_mut().run("edit.select", json!({"clips": [a.0, b.0]})).unwrap();
    h.step();
    let s = h.state().engine.session_arc();
    let (old_a, old_b) = (s.find_clip(a).unwrap().1.clone(), s.find_clip(b).unwrap().1.clone());
    // Grabbed 40 px into A and taken to the left edge: the pointer asks for more than A's start.
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let to = pos2(timeline(&h).min.x + 1.0, from.y);
    hold_drag(&mut h, from, to);
    let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("not moving") };
    assert!(drag.delta < -old_a.start, "the drag goes past the session start");
    let (_, start) = move_landing(&h, a);
    assert_eq!(start, 0, "A stops at the session start");
    assert!(!bodies_in_row(&h, 0, clip_x(&h, 0)).is_empty(), "A is painted from the session start");
    let b_at = move_landing(&h, b).1;
    assert_eq!(b_at - old_b.start, -old_a.start, "B moves as far as A");
    h.drop_at(to);
    h.step();
    let s = h.state().engine.session();
    assert_eq!(s.find_clip(a).unwrap().1.start, start, "A lands where it was drawn");
    assert_eq!(s.find_clip(b).unwrap().1.start, b_at, "B lands where it was drawn");
}

#[test]
fn a_shuffle_drag_is_painted_on_the_slot_the_drop_takes() {
    // Along the track, and onto the empty track below.
    let mut slots = Vec::new();
    for (dx, down) in [(70.0, false), (-90.0, false), (-330.0, false), (35.0, true)] {
        let (mut h, a, _) = move_harness("shuffle");
        let old_b = {
            let s = h.state().engine.session();
            s.tracks[0].clips().iter().find(|c| c.id != a).unwrap().clone()
        };
        let from = pos2(clip_x(&h, old_b.start) + 20.0, row(&h, 0).center().y);
        let to = pos2(from.x + dx, row(&h, usize::from(down)).center().y);
        hold_drag(&mut h, from, to);
        let (t, start) = move_landing(&h, old_b.id);
        assert!(!bodies_in_row(&h, usize::from(down), clip_x(&h, start)).is_empty(), "{dx} {down}: B is painted on its slot");
        slots.push((t, start));
        h.drop_at(to);
        h.step();
        let s = h.state().engine.session();
        let (t2, c) = s.find_clip(old_b.id).unwrap();
        assert_eq!((t2, c.start), (t, start), "{dx} {down}: the drop lands where the preview was drawn");
    }
    slots.dedup();
    assert!(slots.len() > 2, "the drags reach different slots: {slots:?}");
}

#[test]
fn a_shuffle_drag_that_has_not_moved_is_painted_where_the_clip_is() {
    // Clips at 0..48_000, 96_000..192_000 and 384_000..480_000: the middle one sits off the slot
    // at 48_000, which a vertical drag inside its own row must not draw it on.
    let (mut h, a, b) = move_harness("shuffle");
    let c = h.state_mut().engine.session_mut().new_clip_id();
    {
        let pl = h.state_mut().engine.session_mut().tracks[0].playlist_mut().unwrap();
        for (id, start, len) in [(a, 0, 48_000), (b, 96_000, 96_000)] {
            let k = pl.clips.iter_mut().find(|k| k.id == id).unwrap();
            k.start = start;
            k.length = len;
        }
        pl.clips.push(Clip::audio(c, "C", soundcraft_model::SourceId(900), 0, 384_000, 96_000));
        pl.sort();
    }
    h.step();
    let from = pos2(clip_x(&h, 96_000) + 40.0, row(&h, 0).min.y + 8.0);
    let to = pos2(from.x, row(&h, 0).max.y - 8.0);
    hold_drag(&mut h, from, to);
    let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("not moving") };
    assert_eq!(drag.delta, 0, "the drag stays where it started");
    let (track, start) = move_landing(&h, b);
    assert_eq!(track, h.state().engine.session().tracks[0].id, "the preview stays on the original track");
    assert_eq!(start, 96_000, "the clip is previewed where it is");
    h.drop_at(to);
    h.step();
    assert_eq!(h.state().engine.session().find_clip(b).unwrap().1.start, start, "and the drop leaves it there");
}

#[test]
fn a_moving_video_clips_preview_is_painted_over_its_original_thumbnails() {
    let (mut h, a, _) = move_harness("slip");
    {
        let pl = h.state_mut().engine.session_mut().tracks[0].playlist_mut().unwrap();
        // A movie the session does not hold: the lane writes a notice where the thumbnails go.
        pl.clips.iter_mut().find(|k| k.id == a).unwrap().content = ClipContent::Video { source: soundcraft_model::SourceId(777), offset: 0 };
    }
    h.step();
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    hold_drag(&mut h, from, from + vec2(30.0, 0.0));
    let (_, start) = move_landing(&h, a);
    let r = row(&h, 0);
    let x0 = clip_x(&h, start);
    let shapes = &h.output().shapes;
    let notice = shapes
        .iter()
        .position(|c| matches!(&c.shape, Shape::Text(t) if t.galley.text().contains("movie missing") && r.contains(t.pos)))
        .expect("the original's thumbnail area is painted");
    let preview = shapes
        .iter()
        .position(|c| matches!(&c.shape, Shape::Rect(b) if b.fill.a() > 0 && (b.rect.min.x - x0).abs() < 1.0 && b.rect.height() > 20.0 && r.contains(b.rect.center())))
        .expect("the preview is painted");
    assert!(preview > notice, "the preview is painted after the original's thumbnails, over them");
}

/// The notice that a clip's movie is missing is written on a label of its own, so it reads on any clip colour.
#[test]
fn a_missing_movies_notice_stands_on_its_own_label() {
    let (mut h, a, _) = move_harness("slip");
    let pl = h.state_mut().engine.session_mut().tracks[0].playlist_mut().unwrap();
    pl.clips.iter_mut().find(|k| k.id == a).unwrap().content = ClipContent::Video { source: soundcraft_model::SourceId(777), offset: 0 };
    h.step();
    let shapes = &h.output().shapes;
    let (at, notice) = shapes
        .iter()
        .enumerate()
        .find_map(|(i, c)| match &c.shape {
            Shape::Text(t) if t.galley.text().contains("movie missing") => Some((i, t)),
            _ => None,
        })
        .expect("the notice is painted");
    let text = notice.galley.rect.translate(notice.pos.to_vec2());
    // The last thing painted under the whole text, before it.
    let under = shapes[..at].iter().rev().find_map(|c| match &c.shape {
        Shape::Rect(r) if r.fill.a() > 0 && r.rect.contains_rect(text) => Some((r.rect, r.fill)),
        _ => None,
    });
    let label = under.expect("something is painted under the notice");
    assert!(label.0.height() < 2.0 * text.height(), "the notice has a label of its own, not just the clip under it");
    assert!(label.1.is_opaque(), "the label hides the clip's colour behind the text");
    let ratio = contrast(notice.galley.job.sections[0].format.color, label.1);
    assert!(ratio >= 4.5, "the notice on its label is only {ratio:.2}:1");
}

/// #2018: a folder track's header takes the folder-tab outline and is named as a folder track;
/// the track inside it keeps a plain header and its own name.
#[test]
fn folder_headers_take_the_tab_shape_and_say_they_are_folders() {
    let mut h = harness(1);
    let child = row_ids(&h)[0];
    let folder =
        TrackId(h.state_mut().engine.execute("track.move_to_new_folder", &json!({"tracks": [child.0]})).unwrap()["folder"].as_u64().unwrap());
    h.run_steps(2);
    let ids = row_ids(&h);
    let folder_row = ids.iter().position(|id| *id == folder).unwrap();
    // A folder-tab outline: closed, with upright sides, a flat tab top and a lower, flat body top.
    let is_tab = |shape: &Shape| match shape {
        Shape::Path(p) if p.closed && p.points.len() == 6 => {
            let q = &p.points;
            q[0].x == q[1].x && q[1].y == q[2].y && q[3].y == q[4].y && q[4].x == q[5].x && q[4].y > q[2].y && q[4].x > q[2].x
        }
        _ => false,
    };
    let tabbed = painted_rows(&h, |shape| is_tab(shape).then(|| shape.visual_bounding_rect().center().y));
    assert_eq!(tabbed, [folder_row], "only the folder's header is drawn with the tab outline");
    // The cut corner right of the tab is what makes the shape: nothing painted after the outline
    // may cover it, short of the meter that starts at the header's right end.
    let shapes = &h.output().shapes;
    let (at, path) = shapes
        .iter()
        .enumerate()
        .find_map(|(i, c)| match &c.shape {
            Shape::Path(p) if is_tab(&c.shape) => Some((i, p)),
            _ => None,
        })
        .unwrap();
    let meter_x = path.points[1].x - 0.5 + layout::HEADER_W - layout::METER_W;
    let corner = Rect::from_min_max(pos2(path.points[3].x, path.points[2].y + 1.0), pos2(meter_x - 1.0, path.points[4].y - 1.0));
    assert!(corner.width() > 5.0 && corner.height() > 5.0, "the cut corner is big enough to see");
    let covering: Vec<_> =
        shapes[at + 1..].iter().filter(|c| c.shape.visual_bounding_rect().intersect(c.clip_rect).intersects(corner)).map(|c| &c.shape).collect();
    assert!(covering.is_empty(), "the folder's cut corner is covered by {covering:?}");
    let head = row(&h, folder_row);
    let outline = tracks::folder_outline(head);
    assert!(outline.iter().all(|p| head.contains(*p)), "the outline stays inside the header");
    let s = h.state().engine.session();
    let (folder_name, child_name) = (s.track(folder).unwrap().name.clone(), s.track(child).unwrap().name.clone());
    let folder_label = format!("{folder_name}, folder track");
    let node = h.get_by_label(&folder_label);
    assert_eq!(egui_kittest::kittest::NodeT::accesskit_node(&node).role(), Role::Button);
    assert!(h.query_by_label(&format!("{child_name}, folder track")).is_none(), "a normal track is not named as a folder");
    assert!(head.contains(node.rect().center()), "the folder-track name belongs to the folder's header");
}

/// Delete in a track's context menu (the name, header, Track options and Mix strip menus) asks first: it opens the
/// Delete Track dialog for that track and deletes nothing until the answer.
#[test]
fn context_menu_delete_opens_the_delete_track_dialog() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let tracks = app.engine.session().tracks.len();
    let mut h = Harness::builder()
        .with_context_setup(|ctx| {
            crate::framework::install_headless(ctx);
            crate::fonts::install(ctx, true);
        })
        .build_ui_state(|ui, app: &mut SoundApp| tracks::track_context_menu(app, ui, kick, egui::Id::unique("context-menu-delete")), app);
    h.run();
    h.get_by_role_and_label(Role::Button, "Delete").click();
    h.run();
    assert_eq!(h.state().dialogs.open_name(), Some("delete_tracks"));
    assert!(h.state().engine.session().track(kick).is_some(), "the menu must not delete before the answer");
    assert_eq!(h.state().engine.session().tracks.len(), tracks);
}

/// Delete in a clip's right-click menu removes that clip, whether it was selected before or not. Another Edit group
/// member's longer clip under it, which isn't selected, stays whole.
#[test]
fn deleting_a_grouped_clip_from_its_menu_leaves_the_other_members_clip_whole() {
    for selected in [true, false] {
        let mut s = Session::default();
        let tracks = ["Boom", "Room"].map(|n| s.add_track(TrackKind::Midi, soundcraft_model::ChannelFormat::Mono, Some(n)));
        for (t, start, len) in [(tracks[0], 40_000, 32_000), (tracks[1], 0, 200_000)] {
            let clip = Clip::midi(s.new_clip_id(), "Notes", start, len, soundcraft_midi::Sequence::default());
            s.track_mut(t).and_then(Track::playlist_mut).unwrap().clips.push(clip);
        }
        let boom = s.track(tracks[0]).unwrap().clips()[0].id;
        let mut engine = soundcraft_engine::Engine::new(s);
        engine.execute("track.group", &json!({"tracks": [tracks[0].0, tracks[1].0], "edit": true, "mix": false})).unwrap();
        engine.execute("view.zoom_set", &json!({"samples_per_px": 200})).unwrap();
        if selected {
            engine.execute("edit.select", &json!({"clips": [boom.0]})).unwrap();
            assert_eq!(engine.session().edit.selected_clips, [boom], "Room's clip is not selected with it");
        }
        let mut h = harness_with(engine);
        let at = pos2(x_of(h.state().engine.session(), timeline(&h), 56_000), row(&h, 0).center().y);
        h.hover_at(at);
        h.step();
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE });
            h.step();
        }
        h.run_steps(3);
        h.get_by_role_and_label(Role::Button, "Delete").click();
        h.run_steps(3);
        let left = tracks.map(|t| h.state().engine.session().track(t).unwrap().clips().iter().map(|c| (c.start, c.end())).collect::<Vec<_>>());
        assert_eq!(left, [vec![], vec![(0, 200_000)]], "selected before: {selected}");
    }
}

/// The held clip drag's copy flag.
fn drag_copies(h: &Harness<SoundApp>) -> bool {
    let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("not moving") };
    drag.copy
}

/// Whether the drop outline of the held clip drag carries the copy plus.
fn has_copy_badge(h: &Harness<SoundApp>) -> bool {
    let badge = Tokens::current().accent_dark;
    let shapes = &h.output().shapes;
    let outlines: Vec<Rect> = shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Rect(r) if r.stroke == Stroke::new(2.0, Color32::WHITE) => Some(r.rect),
            _ => None,
        })
        .collect();
    // A mark filled with the badge colour, inside a drop outline and smaller than it.
    shapes.iter().any(|c| {
        matches!(&c.shape, Shape::Rect(r) if r.fill == badge
            && outlines.iter().any(|o| o.contains_rect(r.rect) && r.rect.area() < o.area()))
    })
}

/// The status bar's live region says `text`.
fn announced(h: &Harness<SoundApp>, text: &str) -> bool {
    h.query_by_role_and_label(Role::Status, text).is_some()
}

#[test]
fn an_alt_drag_drops_copies_and_a_plain_drag_moves() {
    for mode in ["slip", "grid", "shuffle"] {
        for alt in [true, false] {
            let (mut h, a, b) = move_harness(mode);
            let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
            let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
            let to = pos2(from.x + 230.0, row(&h, 1).center().y);
            if alt {
                h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
            }
            hold_drag(&mut h, from, to);
            assert_eq!(drag_copies(&h), alt, "{mode}");
            assert_eq!(has_copy_badge(&h), alt, "{mode}: the ghost shows a copy, by more than colour");
            assert_eq!(h.output().platform_output.cursor_icon == egui::CursorIcon::Copy, alt, "{mode}: the copy pointer");
            let (t, start) = move_landing(&h, a);
            assert_ne!(t, TrackId(h.state().edit_layout.rows[0].0), "{mode}: dropped on the other track");
            let steps = h.state().engine.undo_history().len();
            h.drop_at(to);
            h.step();
            h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
            h.step();
            let s = h.state().engine.session();
            assert_eq!(h.state().engine.undo_history().len(), steps + 1, "{mode}: one undo step");
            let landed: Vec<&Clip> = s.track(t).unwrap().clips().iter().filter(|c| c.start == start).collect();
            assert_eq!(landed.len(), 1, "{mode}: a clip lands where the ghost was drawn");
            assert_eq!((landed[0].source_offset(), landed[0].length), (old_a.source_offset(), old_a.length), "{mode}: the same audio");
            if alt {
                assert_eq!(s.find_clip(a).map(|(_, c)| c), Some(&old_a), "{mode}: the original stays");
                assert_ne!(landed[0].id, a, "{mode}: the copy is a new clip");
                assert_eq!(s.edit.selected_clips, vec![landed[0].id], "{mode}: the copy is selected");
                assert!(announced(&h, "Copied 1 clip"), "{mode}");
            } else {
                assert_eq!(landed[0].id, a, "{mode}: the clip itself moved");
                assert!(announced(&h, "Moved 1 clip"), "{mode}");
            }
            assert!(s.find_clip(b).is_some(), "{mode}");
        }
    }
}

/// An Alt-drag brought back onto the clip it started from would copy nothing: the ghost draws no
/// outline, plus or see-through clip there, so it doesn't promise a copy the drop won't make.
#[test]
fn an_alt_drag_back_onto_its_own_clip_draws_no_copy() {
    let (mut h, a, _) = move_harness("slip");
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    hold_drag(&mut h, from, from + vec2(150.0, 0.0));
    assert!(has_copy_badge(&h), "away from its clip, the copy is drawn");
    h.hover_at(from);
    h.step();
    h.hover_at(from);
    h.step();
    assert!(drag_copies(&h), "still a copy");
    assert_eq!(move_landing(&h, a), (TrackId(h.state().edit_layout.rows[0].0), old_a.start), "it lands on its own clip");
    let outlines = h.output().shapes.iter().filter(|c| matches!(&c.shape, Shape::Rect(r) if r.stroke == Stroke::new(2.0, Color32::WHITE))).count();
    assert_eq!(outlines, 0, "no landing outline");
    assert!(!has_copy_badge(&h), "no copy plus");
    let s = h.state().engine.session_arc();
    let ghosts = super::drag::move_lane_preview(h.state(), &s, s.tracks[0].id, Range::new(0, Samples::MAX));
    assert!(ghosts.is_empty(), "no see-through copy: {ghosts:?}");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
}

#[test]
fn alt_pressed_or_released_mid_drag_switches_between_copy_and_move() {
    let (mut h, a, _) = move_harness("slip");
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let to = from + vec2(150.0, 0.0);
    hold_drag(&mut h, from, to);
    assert!(!drag_copies(&h) && !has_copy_badge(&h));
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    h.hover_at(to);
    h.step();
    assert!(drag_copies(&h) && has_copy_badge(&h), "pressing Alt turns the drag into a copy");
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.hover_at(to);
    h.step();
    assert!(!drag_copies(&h) && !has_copy_badge(&h), "releasing it turns it back into a move");
    let (_, start) = move_landing(&h, a);
    let clips = h.state().engine.session().tracks[0].clips().len();
    h.drop_at(to);
    h.step();
    let s = h.state().engine.session();
    assert_eq!((s.tracks[0].clips().len(), s.find_clip(a).unwrap().1.start), (clips, start), "what Alt is at the release decides: a move");
}

#[test]
fn alt_changed_in_the_same_input_as_the_release_decides_the_drop() {
    for (held, at_release) in [(false, true), (true, false)] {
        let (mut h, a, _) = move_harness("slip");
        let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
        let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
        let to = pos2(from.x + 230.0, row(&h, 1).center().y);
        if held {
            h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
        }
        hold_drag(&mut h, from, to);
        assert_eq!(drag_copies(&h), held);
        // The harness feeds queued events one frame at a time, so play the release frame by hand:
        // the button already up and Alt already changed, in one input.
        let modifiers = if at_release { egui::Modifiers::ALT } else { egui::Modifiers::NONE };
        let release = egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers };
        let raw = egui::RawInput { events: vec![egui::Event::ModifiersChanged(modifiers), release], ..Default::default() };
        let ctx = h.ctx.clone();
        let app = h.state_mut();
        let _ = ctx.run_ui(raw, |ui| drive_drag(app, ui.ctx()));
        assert!(h.state().gesture.is_none(), "the release ends the drag");
        let s = h.state().engine.session();
        let original = s.find_clip(a).map(|(_, c)| c.start);
        if at_release {
            assert_eq!(original, Some(old_a.start), "Alt pressed with the release copies: the original stays");
            assert_eq!(h.state().ui.announcement, "Copied 1 clip");
        } else {
            assert_ne!(original, Some(old_a.start), "Alt let go with the release moves the clip");
            assert_eq!(h.state().ui.announcement, "Moved 1 clip");
        }
    }
}

#[test]
fn a_move_alt_and_release_in_one_input_land_the_copy_on_the_track_released_over() {
    let (mut h, a, _) = move_harness("slip");
    h.state_mut().run("track.new", json!({"count": 1})).unwrap();
    h.run_steps(2);
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let held = pos2(from.x + 230.0, row(&h, 1).center().y);
    let released = pos2(held.x + 60.0, row(&h, 2).center().y);
    let (held_track, released_track) = {
        let rows = &h.state().edit_layout.rows;
        (TrackId(rows[1].0), TrackId(rows[2].0))
    };
    hold_drag(&mut h, from, held);
    let (ghost_track, held_start) = move_landing(&h, a);
    assert_eq!(ghost_track, held_track, "the ghost is over the held track");
    let before_held = h.state().engine.session().track(held_track).unwrap().clips().len();
    // The harness feeds queued events one frame at a time, so play the release frame by hand.
    let release = egui::Event::PointerButton { pos: released, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::ALT };
    let events = vec![egui::Event::PointerMoved(released), egui::Event::ModifiersChanged(egui::Modifiers::ALT), release];
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let _ = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| drive_drag(app, ui.ctx()));
    let s = h.state().engine.session();
    assert_eq!(s.find_clip(a).map(|(_, c)| c), Some(&old_a), "a copy: the original stays");
    assert_eq!(s.track(held_track).unwrap().clips().len(), before_held, "nothing lands on the track the drag was held over");
    let copies: Vec<&Clip> =
        s.track(released_track).unwrap().clips().iter().filter(|c| c.source_offset() == old_a.source_offset() && c.length == old_a.length).collect();
    assert_eq!(copies.len(), 1, "the copy lands on the track it was released over");
    assert!(copies[0].start > held_start, "at the release time, past where the drag was held");
}

#[test]
fn a_shuffle_copy_whose_slot_moved_before_the_release_is_cancelled_not_misplaced() {
    let (mut h, a, b) = move_harness("shuffle");
    let s = h.state().engine.session();
    let (old_a, old_b) = (s.find_clip(a).unwrap().1.clone(), s.find_clip(b).unwrap().1.clone());
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let to = pos2(clip_x(&h, old_b.end()) + 40.0, from.y);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    hold_drag(&mut h, from, to);
    assert_eq!(move_landing(&h, a).1, old_b.end(), "the ghost sits after B");
    // B gets shorter between the last held frame and the release, so its end slot moves.
    let shorter = old_b.end() - old_b.length / 2;
    h.state_mut().run("edit.trim_clip", json!({"clip": b.0, "end": shorter})).unwrap();
    let (clips, steps) = (h.state().engine.session().tracks[0].clips().len(), h.state().engine.undo_history().len());
    h.drop_at(to);
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    let s = h.state().engine.session();
    assert_eq!((s.tracks[0].clips().len(), h.state().engine.undo_history().len()), (clips, steps), "no copy lands away from where it was drawn");
    let status = h.state().ui.status.clone();
    assert!(status.contains("cancelled"), "the status says why ({status})");
    assert!(announced(&h, &status), "and the live region speaks it");
}

#[test]
fn an_alt_let_go_with_the_release_after_the_session_changed_cancels_rather_than_landing_off_the_ghost() {
    let (mut h, a, b) = move_harness("shuffle");
    let s = h.state().engine.session();
    let (old_a, old_b) = (s.find_clip(a).unwrap().1.clone(), s.find_clip(b).unwrap().1.clone());
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let to = pos2(clip_x(&h, old_b.end()) + 40.0, from.y);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    hold_drag(&mut h, from, to);
    assert!(drag_copies(&h));
    assert_eq!(move_landing(&h, a).1, old_b.end(), "the ghost shows the copy after B");
    // The session changes without touching any clip, so the drawn plan goes stale but stays valid.
    let track = h.state().edit_layout.rows[0].0;
    h.state_mut().run("track.rename", json!({"track": track, "name": "Renamed"})).unwrap();
    let (clips, steps) = (h.state().engine.session().tracks[0].clips().to_vec(), h.state().engine.undo_history().len());
    // Alt let go in the release frame itself: a move would land A where no ghost was drawn.
    let release = egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE };
    let raw = egui::RawInput { events: vec![egui::Event::ModifiersChanged(egui::Modifiers::NONE), release], ..Default::default() };
    let ctx = h.ctx.clone();
    let app = h.state_mut();
    let _ = ctx.run_ui(raw, |ui| drive_drag(app, ui.ctx()));
    assert!(h.state().gesture.is_none(), "the release ends the drag");
    let s = h.state().engine.session();
    assert_eq!((s.tracks[0].clips().to_vec(), h.state().engine.undo_history().len()), (clips, steps), "nothing moves or copies");
    let status = h.state().ui.status.clone();
    assert!(status.contains("cancelled"), "the status says why ({status})");
    assert_eq!(h.state().ui.announcement, status, "and screen readers hear it");
}

#[test]
fn an_alt_drop_on_a_track_that_cannot_hold_the_clip_says_why() {
    let (mut h, a, _) = move_harness("slip");
    h.state_mut().run("track.new", json!({"kind": "instrument", "name": "Synth"})).unwrap();
    h.run_steps(2);
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let midi = h.state().edit_layout.rows.len() - 1;
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let to = pos2(from.x + 230.0, row(&h, midi).center().y);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    hold_drag(&mut h, from, to);
    let steps = h.state().engine.undo_history().len();
    h.drop_at(to);
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    h.step();
    assert_eq!(h.state().engine.undo_history().len(), steps, "nothing is copied");
    assert_eq!(h.state().engine.session().find_clip(a).map(|(_, c)| c), Some(&old_a));
    let status = h.state().ui.status.clone();
    assert!(status.contains("can't land there"), "the status says why ({status})");
    assert!(announced(&h, &status), "and the live region speaks it");
}

/// A stereo track with a clip of a stereo file, above an empty mono track.
fn width_harness(mode: &str) -> (Harness<'static, SoundApp>, ClipId) {
    use soundcraft_model::ChannelFormat;
    let mut s = Session::default();
    let wide = s.add_track(TrackKind::Audio, ChannelFormat::Stereo, Some("Wide"));
    s.add_track(TrackKind::Audio, ChannelFormat::Mono, Some("Narrow"));
    let buf = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; 480_000]; 2] };
    let src = soundcraft_engine::io::add_source(&mut s, "Door", buf, None, soundcraft_model::FileFormat::Wav);
    let clip = s.new_clip_id();
    ops::place_clip(&mut s, wide, Clip::audio(clip, "Door", src, 0, 0, 480_000));
    let mut e = soundcraft_engine::Engine::new(s);
    e.execute("edit.tool", &json!({"tool": "grabber"})).unwrap();
    e.execute("edit.mode", &json!({"mode": mode})).unwrap();
    (harness_with(e), clip)
}

/// #3302: the drag shows no landing and the drop says which widths don't match, also in Spot mode, before it asks where.
#[test]
fn a_stereo_clip_dragged_over_a_mono_track_does_not_land() {
    for mode in ["slip", "spot"] {
        let (mut h, clip) = width_harness(mode);
        let from = pos2(timeline(&h).min.x + 60.0, row(&h, 0).center().y);
        let to = pos2(from.x + 80.0, row(&h, 1).center().y);
        let (before, steps) = (h.state().engine.session().tracks.clone(), h.state().engine.undo_history().len());
        hold_drag(&mut h, from, to);
        let Some(Gesture::MoveClips(drag)) = &h.state().gesture else { panic!("not moving") };
        assert_eq!(super::drag::ghost_landings(drag).count(), 0, "{mode}: no ghost of {clip:?}");
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::NotAllowed, "{mode}");
        h.drop_at(to);
        h.step();
        assert!(h.state().dialogs.open.is_none(), "{mode}: nothing is asked");
        assert_eq!(h.state().engine.session().tracks, before, "{mode}");
        assert_eq!(h.state().engine.undo_history().len(), steps, "{mode}");
        let status = h.state().ui.status.clone();
        assert!(status.contains("2 channels on the 1-channel track Narrow"), "{mode}: {status}");
        assert!(announced(&h, &status), "{mode}: and the live region speaks it");
    }
}

/// #3302: the same for a file from the Clip List. The lane is outlined only where the file can land.
#[test]
fn a_stereo_file_dragged_from_the_clip_list_lands_only_where_it_fits() {
    for mode in ["slip", "spot"] {
        let (mut h, _) = width_harness(mode);
        let is_file = |n: &egui_kittest::Node<'_>| n.accesskit_node().label().is_some_and(|l| l == "Door (2ch)");
        let from = h.get_all_by_role(Role::ListBoxOption).find(is_file).expect("the file's row").rect().center();
        let outlined = |h: &Harness<SoundApp>, i: usize| {
            let lane = Stroke::new(2.0, drop_mark(&Tokens::current()));
            h.output().shapes.iter().any(|c| matches!(&c.shape, Shape::Rect(r) if r.stroke == lane && row(h, i).contains(r.rect.center())))
        };
        let over = |h: &Harness<SoundApp>, i: usize| pos2(timeline(h).min.x + 60.0, row(h, i).center().y);
        let (wide, narrow) = (over(&h, 0), over(&h, 1));
        hold_drag(&mut h, from, wide);
        assert!(outlined(&h, 0), "{mode}: the stereo track takes it");
        h.hover_at(narrow);
        h.step();
        assert!(!outlined(&h, 1), "{mode}: the mono track doesn't");
        let steps = h.state().engine.undo_history().len();
        h.drop_at(narrow);
        h.step();
        assert!(h.state().dialogs.open.is_none(), "{mode}: nothing is asked");
        assert!(h.state().engine.session().tracks[1].clips().is_empty(), "{mode}");
        assert_eq!(h.state().engine.undo_history().len(), steps, "{mode}");
        let status = h.state().ui.status.clone();
        assert!(status.contains("2 channels on the 1-channel track Narrow"), "{mode}: {status}");
        assert!(announced(&h, &status), "{mode}: and the live region speaks it");
    }
}

#[test]
fn an_alt_drag_in_spot_mode_asks_where_and_then_copies() {
    let (mut h, a, _) = move_harness("spot");
    let old_a = h.state().engine.session().find_clip(a).unwrap().1.clone();
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    // Past the clip's end, so the copy does not overwrite part of it.
    let to = from + vec2(260.0, 0.0);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    hold_drag(&mut h, from, to);
    h.drop_at(to);
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    let Some(crate::dialogs::Dialog::Spot(spot)) = &h.state().dialogs.open else { panic!("the Spot dialog opens") };
    let (id, p) = spot.command(h.state().engine.session()).expect("the dropped position differs");
    assert_eq!((id.as_str(), &p["copy"]), ("edit.move_clips", &json!(true)), "OK copies");
    h.step();
    assert!(h.query_by_label("Spot Copy").is_some(), "the dialog says it copies");
    h.state_mut().run(&id, p).unwrap();
    let s = h.state().engine.session();
    assert_eq!(s.find_clip(a).map(|(_, c)| c), Some(&old_a), "the original stays");
    let copies = s.tracks[0].clips().iter().filter(|c| c.id != a && c.source_offset() == old_a.source_offset() && c.length == old_a.length).count();
    assert_eq!(copies, 1, "and a copy of it lands where the dialog says");
}

/// A MIDI clip fits the tempo where it lands, so the End typed into the Spot dialog is where it ends there, not the Start less
/// its length now.
#[test]
fn a_typed_spot_end_is_where_a_midi_clip_ends_at_a_slower_tempo() {
    let slow = 8 * 48_000;
    let mut e = soundcraft_engine::Engine::default();
    e.execute("track.new", &json!({"kind": "instrument", "name": "Keys"})).unwrap();
    e.execute("event.tempo", &json!({"bpm": 60, "at": slow})).unwrap();
    let clip = e.execute("midi.new_clip", &json!({"track": "Keys", "start": 0, "length": 96_000})).unwrap()["clip"].as_u64().unwrap();
    let clip = soundcraft_model::ClipId(clip);
    for end in [slow + 4 * 48_000, slow + 5 * 48_000 + 3] {
        let mut spot = crate::spot::Spot::clips(e.session(), vec![clip], None, 0).unwrap();
        spot.set(e.session(), 2, end);
        let (command, params) = spot.command(e.session()).unwrap();
        e.execute(&command, &params).unwrap();
        let landed = e.session().find_clip(clip).unwrap().1.end();
        assert!(landed <= end && end - landed <= 1, "it ends at {landed}, not at {end}");
    }
}

/// The same for a block on a closed folder's lane, whose clips on bars and beats and on samples fit the tempo differently,
/// next to one that keeps its length: the last of them ends at the End typed in, whichever that is there.
#[test]
fn a_typed_spot_end_is_where_a_folder_block_ends_at_another_tempo() {
    let sec = 48_000;
    let (there, slow) = (8 * sec, 60);
    let take = soundcraft_engine::demo::demo_engine().session().track_by_name("Kick").unwrap().clips()[0].clone();
    for (bpm, ticks) in [(slow, [true, true]), (slow, [true, false]), (slow, [false, false]), (240, [true, false])] {
        for audio in [None, Some(3 * sec)] {
            for end in [there + 6 * sec, there + 7 * sec + 3] {
                for copy in [false, true] {
                    let mut e = soundcraft_engine::Engine::default();
                    let folder = e.execute("track.new", &json!({"kind": "folder", "name": "Band"})).unwrap()["tracks"][0].clone();
                    for (name, ticks, start, length) in [("Keys", ticks[0], 0, 2 * sec), ("Bass", ticks[1], sec, 3 * sec / 2)] {
                        e.execute("track.new", &json!({"kind": "instrument", "name": name})).unwrap();
                        e.execute("track.timebase", &json!({"tracks": [name], "ticks": ticks})).unwrap();
                        e.execute("midi.new_clip", &json!({"track": name, "start": start, "length": length})).unwrap();
                    }
                    e.execute("event.tempo", &json!({"bpm": bpm, "at": there})).unwrap();
                    let s = e.session_mut();
                    if let Some(length) = audio {
                        let mut c = take.clone();
                        (c.id, c.start, c.length) = (s.new_clip_id(), 0, length);
                        let t = s.add_track(soundcraft_model::TrackKind::Audio, soundcraft_model::ChannelFormat::Mono, Some("Take"));
                        s.track_mut(t).unwrap().playlist_mut().unwrap().clips.push(c);
                    }
                    let folder = serde_json::from_value::<TrackId>(folder).unwrap();
                    for t in s.tracks.iter_mut().filter(|t| t.id != folder) {
                        t.folder = Some(folder);
                    }
                    let blocks = soundcraft_engine::cmd::folder_block::blocks;
                    let block = blocks(s, folder).remove(0);
                    let mut spot = crate::spot::Spot::move_block(folder, block, 0, copy, s);
                    spot.set(s, 2, end);
                    let (command, params) = spot.command(s).unwrap();
                    let start = spot.start;
                    e.execute(&command, &params).unwrap();
                    // At a faster tempo the clips on samples can land apart, as more than one block.
                    let there = blocks(e.session(), folder).into_iter().map(|b| b.range).filter(|r| r.start >= there);
                    let landed = there.reduce(|a, b| Range::new(a.start.min(b.start), a.end.max(b.end))).unwrap();
                    let case = format!("{bpm} bpm, ticks {ticks:?}, audio {audio:?}, copy {copy}");
                    assert!(landed.end <= end && end - landed.end <= 1, "{case}: it ends at {}, not at {end}", landed.end);
                    assert_eq!(landed.start, start, "{case}: it starts where the dialog says");
                }
            }
        }
    }
}

#[test]
fn a_second_identical_drop_is_announced_again() {
    let (mut h, a, _) = move_harness("slip");
    for k in 1..=2 {
        let start = h.state().engine.session().find_clip(a).unwrap().1.start;
        let from = pos2(clip_x(&h, start) + 40.0, row(&h, 0).center().y);
        let to = from + vec2(30.0, 0.0);
        hold_drag(&mut h, from, to);
        let made = h.state().ui.announcements;
        h.drop_at(to);
        h.step();
        // Each announcement is a live-region node of its own, so the same words are heard again.
        assert!(h.state().ui.announcements > made, "drag {k}: a new announcement");
        assert!(announced(&h, "Moved 1 clip"), "drag {k}: the drop is announced");
    }
}

#[test]
fn a_same_track_shuffle_alt_drag_lands_the_copy_on_a_boundary_of_the_track_as_it_is() {
    let (mut h, a, b) = move_harness("shuffle");
    let s = h.state().engine.session();
    let old_a = s.find_clip(a).unwrap().1.clone();
    let old_b = s.find_clip(b).unwrap().1.clone();
    let edges: Vec<Samples> = s.tracks[0].clips().iter().flat_map(|c| [c.start, c.end()]).collect();
    let from = pos2(clip_x(&h, old_a.start) + 40.0, row(&h, 0).center().y);
    let to = pos2(clip_x(&h, old_b.end()) + 40.0, from.y);
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::ALT));
    hold_drag(&mut h, from, to);
    let (t, start) = move_landing(&h, a);
    assert_eq!(t, TrackId(h.state().edit_layout.rows[0].0));
    assert!(edges.contains(&start), "the ghost sits on an edge the track has now ({start}, {edges:?})");
    h.drop_at(to);
    h.step();
    h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    let s = h.state().engine.session();
    assert_eq!(s.find_clip(a).map(|(_, c)| c), Some(&old_a), "the original stays");
    let copy = s.tracks[0].clips().iter().find(|c| c.id != a && c.id != b).expect("a copy");
    assert_eq!(copy.start, start, "the copy lands where the ghost was");
    assert_eq!(s.find_clip(b).unwrap().1.start, old_b.start, "a copy after B leaves it in place");
}

/// A harness with two new tracks, a marker ruler, Track Lane on and sample counters.
fn track_lane_harness(setup: impl FnOnce(&mut soundcraft_engine::Engine, &[TrackId])) -> Harness<'static, SoundApp> {
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 2})).unwrap();
    engine.session_mut().edit.rulers = vec!["markers".into()];
    engine.session_mut().edit.main_counter = TimeFormat::Samples;
    engine.execute("view.marker_track_lane", &json!({"value": true})).unwrap();
    let ids: Vec<_> = engine.session().tracks.iter().map(|t| t.id).collect();
    setup(&mut engine, &ids);
    let mut h = harness_with(engine);
    h.run_steps(2);
    h
}

/// Track `i`'s marker lane in the last frame.
fn marker_lane_rect(h: &Harness<SoundApp>, i: usize) -> Rect {
    let r = row(h, i);
    let main_h = h.state().engine.session().track(row_ids(h)[i]).unwrap().height.points();
    Rect::from_min_max(pos2(timeline(h).min.x, r.min.y + main_h), pos2(timeline(h).max.x, r.min.y + main_h + track_markers::MARKER_LANE_H))
}

/// Where text `name` was drawn in the last frame, with its width.
fn drawn_text(h: &Harness<SoundApp>, name: &str) -> Vec<(Pos2, f32)> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == name => Some((t.pos, t.galley.size().x)),
            _ => None,
        })
        .collect()
}

fn marker_named(h: &Harness<SoundApp>, name: &str) -> Option<soundcraft_model::MemoryLocation> {
    h.state().engine.session().markers.iter().find(|m| m.name == name).cloned()
}

/// The main lane stops where the marker lane begins, so turning Track Lane on leaves the clips and
/// automation of the main lane as they were.
#[test]
fn the_main_lane_ends_above_the_marker_lane() {
    let h = track_lane_harness(|_, _| {});
    let s = h.state().engine.session_arc();
    let t = s.track(row_ids(&h)[0]).unwrap();
    let main = lane_rect(&s, t, row(&h, 0), timeline(&h));
    let markers = marker_lane_rect(&h, 0);
    assert_eq!(main.max.y, markers.min.y, "the main lane ends where the marker lane starts");
    assert_eq!(main.height(), t.height.points(), "the main lane keeps the track's own height");
}

/// #2200: with Track Lane on, a track gets a marker lane under its main playlist; a double-click
/// there adds a marker on that track, which draws in the lane and not on the marker ruler and is
/// described by the lane's graphic.
#[test]
fn track_lane_adds_and_shows_track_markers() {
    use egui_kittest::kittest::NodeT;
    let mut engine = soundcraft_engine::Engine::default();
    engine.execute("track.new", &json!({"count": 2})).unwrap();
    engine.session_mut().edit.rulers = vec!["markers".into()];
    engine.session_mut().edit.main_counter = TimeFormat::Samples;
    let mut h = harness_with(engine);
    let tl = timeline(&h);
    let ids = row_ids(&h);
    let name = h.state().engine.session().track(ids[0]).unwrap().name.clone();
    let label = format!("{name} markers");
    let off_h = row(&h, 0).height();
    assert!(h.query_by_role_and_label(Role::Image, &label).is_none(), "no lane while Track Lane is off");

    h.state_mut().run("view.marker_track_lane", json!({"value": true})).unwrap();
    h.run_steps(2);
    assert!(row(&h, 0).height() > off_h, "the row grows by its marker lane");
    let lane = marker_lane_rect(&h, 0);
    let a11y = h.get_by_role_and_label(Role::Image, &label);
    assert_eq!(a11y.accesskit_node().description().as_deref(), Some("No markers on this track."));

    let at = pos2(tl.min.x + 200.0, lane.center().y);
    click(&mut h, at);
    click(&mut h, at);
    h.run_steps(2);
    let s = h.state().engine.session_arc();
    let added: Vec<_> = s.markers.iter().filter(|m| m.track == Some(ids[0])).collect();
    assert_eq!(added.len(), 1, "a double-click in the lane adds one marker on that track");
    let m = added[0].clone();
    assert!((x_of(&s, tl, m.start) - at.x).abs() < 1.0, "at the clicked time");

    let drawn = drawn_text(&h, &m.name);
    assert!(
        !drawn.is_empty() && drawn.iter().all(|(p, _)| lane.contains(*p + vec2(0.0, 1.0))),
        "drawn in the lane only, not on the ruler: {drawn:?}"
    );
    let at_text = s.format_position(m.start, TimeFormat::Samples);
    let a11y = h.get_by_role_and_label(Role::Image, &label);
    assert_eq!(a11y.accesskit_node().description().as_deref(), Some(format!("{} at {at_text}.", m.name).as_str()));
}

/// #2894: a marker added in a track's marker lane starts on the grid in Grid mode, and where it was clicked in Slip.
#[test]
fn a_track_marker_follows_the_edit_mode() {
    let start = |mode: &str| {
        let mut h = track_lane_harness(|e, _| {
            e.execute("edit.mode", &json!({"mode": mode})).unwrap();
        });
        let at = pos2(timeline(&h).min.x + 203.0, marker_lane_rect(&h, 0).center().y);
        click(&mut h, at);
        click(&mut h, at);
        h.run_steps(2);
        let s = h.state().engine.session();
        assert_eq!(s.markers.len(), 1, "{mode}");
        (s.markers[0].start, s.snap_to_grid(s.markers[0].start))
    };
    let (slip, nearest) = start("slip");
    assert_ne!(slip, nearest, "this spot is between two grid lines");
    assert_eq!(start("grid").0, nearest);
}

/// A click on a band whose marker starts left of the view recalls it without scrolling, so a
/// double-click there edits that marker rather than whatever a scroll brought under the pointer.
#[test]
fn double_clicking_a_marker_that_starts_out_of_view_edits_it() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "Verse"})).unwrap();
        e.session_mut().edit.zoom.samples_per_px = 100.0;
        e.session_mut().edit.zoom.scroll = 60_000;
    });
    let at = pos2(timeline(&h).min.x + 60.0, marker_lane_rect(&h, 0).center().y);
    click(&mut h, at);
    assert_eq!(h.state().engine.session().edit.selection.start, 48_000, "the first press recalls it");
    assert_eq!(h.state().engine.session().edit.zoom.scroll, 60_000, "and the view stays");
    click(&mut h, at);
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("edit_memory_location"));
    assert_eq!(h.state().engine.session().markers.len(), 1, "nothing is added");
}

/// The whole band up to the next marker belongs to its marker: it lies inside its own track's lane,
/// ends where the next marker starts, and a click anywhere in it recalls the marker and a
/// double-click edits it; a double-click before the first marker adds one. Names stay inside their
/// band, and a band scrolled in from the left still shows its name.
#[test]
fn a_track_marker_band_is_drawn_and_picked_up_to_the_next_marker() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "Verse with a name far too long for its band"})).unwrap();
        e.execute("markers.add", &json!({"at": 96_000, "track": ids[0].0, "name": "Chorus"})).unwrap();
        e.session_mut().edit.zoom.samples_per_px = 400.0;
    });
    let tl = timeline(&h);
    let lane = marker_lane_rect(&h, 0);
    let s = h.state().engine.session_arc();
    let verse = marker_named(&h, "Verse with a name far too long for its band").unwrap();
    let (x0, x1) = (x_of(&s, tl, verse.start), x_of(&s, tl, marker_named(&h, "Chorus").unwrap().start));

    let band = h.output().shapes.iter().find_map(|c| match &c.shape {
        Shape::Rect(r) if (r.rect.min.x - x0).abs() < 1.0 && r.rect.height() < track_markers::MARKER_LANE_H && r.rect.min.y > lane.min.y - 1.0 => {
            Some(r.rect)
        }
        _ => None,
    });
    let band = band.expect("Verse's band is drawn");
    assert!(band.min.y >= lane.min.y && band.max.y <= lane.max.y, "inside its own lane: {band:?} in {lane:?}");
    assert!((band.max.x - x1).abs() < 1.0, "and ends where the next marker starts: {band:?}, next at {x1}");
    let label = h
        .output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text().starts_with("Verse") && lane.contains(t.pos + vec2(0.0, 1.0)) => {
                Some((t.pos.x, t.galley.size().x, t.galley.elided))
            }
            _ => None,
        })
        .expect("Verse's name is drawn in the lane");
    assert!(label.0 + label.1 <= x1, "the name stays inside its band: {label:?}, band ends at {x1}");
    assert!(label.2, "and is cut short with an ellipsis: {label:?}");

    h.state_mut().engine.session_mut().edit.selection = Range::point(0);
    h.run_steps(30);
    // Well past Chorus's short name, in the band that runs on to the lane's end.
    let chorus = marker_named(&h, "Chorus").unwrap();
    let mid = pos2(x1 + 200.0, lane.center().y);
    click(&mut h, mid);
    assert_eq!(h.state().engine.session().edit.selection.start, chorus.start, "a click mid-band recalls the band's marker");

    let before = h.state().engine.session().markers.len();
    h.run_steps(30);
    click(&mut h, pos2(tl.min.x + 20.0, lane.center().y));
    click(&mut h, pos2(tl.min.x + 20.0, lane.center().y));
    h.run_steps(2);
    assert_eq!(h.state().engine.session().markers.len(), before + 1, "a double-click before the first marker adds one");

    h.run_steps(30);
    h.state_mut().run("view.ruler_markers2", json!({"visible": true})).unwrap();
    h.run_steps(2);
    let mid = pos2(mid.x, marker_lane_rect(&h, 0).center().y);
    let count = h.state().engine.session().markers.len();
    click(&mut h, mid);
    click(&mut h, mid);
    h.run_steps(2);
    assert_eq!(h.state().engine.session().markers.len(), count, "a double-click mid-band adds nothing");
    let editing = match &h.state().dialogs.open {
        Some(crate::dialogs::Dialog::MemoryLocation(location)) => location.id,
        _ => None,
    };
    assert_eq!(editing, Some(chorus.id), "it edits the band's marker, Chorus");
    assert!(h.query_by_label("Ruler").is_none(), "a track-owned location cannot choose a global ruler");
}

/// Each band ends exactly where the next marker starts: an Alt-click just left of the next marker
/// deletes the band's own marker, and a Shift double-click inside a band adds a marker there
/// without recalling the band's marker.
#[test]
fn a_track_marker_band_ends_exactly_at_the_next_marker() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 40_000, "track": ids[0].0, "name": "Verse"})).unwrap();
        e.execute("markers.add", &json!({"at": 80_000, "track": ids[0].0, "name": "Chorus"})).unwrap();
        e.session_mut().edit.zoom.samples_per_px = 400.0;
    });
    let lane = marker_lane_rect(&h, 0);
    let s = h.state().engine.session_arc();
    let tl = timeline(&h);
    let chorus_x = x_of(&s, tl, 80_000);

    h.state_mut().engine.session_mut().edit.selection = Range::point(0);
    let inside = pos2(chorus_x - 40.0, lane.center().y);
    let before = h.state().engine.session().markers.len();
    click_with(&mut h, inside, egui::Modifiers::SHIFT);
    click_with(&mut h, inside, egui::Modifiers::SHIFT);
    h.run_steps(2);
    assert_eq!(h.state().engine.session().markers.len(), before + 1, "a Shift double-click inside a band adds a marker");
    assert_eq!(h.state().engine.session().edit.selection.start, 0, "and recalls nothing");
    let added = h.state().engine.session().markers.iter().find(|m| m.name != "Verse" && m.name != "Chorus").unwrap().number;
    h.state_mut().run("markers.delete", json!({"number": added})).unwrap();

    h.run_steps(30);
    click_with(&mut h, pos2(chorus_x - 2.0, lane.center().y), egui::Modifiers::ALT);
    h.run_steps(2);
    assert!(marker_named(&h, "Verse").is_none(), "an Alt-click 2 px left of Chorus deletes Verse");
    assert!(marker_named(&h, "Chorus").is_some(), "and not Chorus");
}

/// A band whose marker starts left of the view still shows the marker's name at the lane's edge.
#[test]
fn a_track_marker_band_scrolled_in_from_the_left_keeps_its_name() {
    let h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "Bridge"})).unwrap();
        e.execute("markers.add", &json!({"at": 480_000, "track": ids[0].0, "name": "Outro"})).unwrap();
        e.session_mut().edit.zoom.samples_per_px = 400.0;
        e.session_mut().edit.zoom.scroll = 96_000;
    });
    let lane = marker_lane_rect(&h, 0);
    let drawn = drawn_text(&h, "Bridge");
    assert!(
        drawn.iter().any(|(p, _)| lane.contains(*p + vec2(0.0, 1.0)) && p.x < lane.min.x + 10.0),
        "Bridge's name sits at the lane's left edge: {drawn:?}"
    );
}

/// Two markers at one spot share a band, which shows both, and a click there offers each of them.
#[test]
fn track_markers_at_one_spot_can_each_be_reached() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "One with a name far longer than its band"})).unwrap();
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "Two"})).unwrap();
        e.execute("markers.add", &json!({"at": 72_000, "track": ids[0].0, "name": "Next"})).unwrap();
        e.session_mut().edit.zoom.samples_per_px = 400.0;
    });
    let lane = marker_lane_rect(&h, 0);
    let s = h.state().engine.session_arc();
    let (x, next) = (x_of(&s, timeline(&h), 48_000), x_of(&s, timeline(&h), 72_000));
    let count = drawn_text(&h, "+1");
    assert!(
        count.iter().any(|(p, w)| lane.contains(*p + vec2(0.0, 1.0)) && p.x > x && p.x + w <= next),
        "the band counts the second marker, inside the band however long the name: {count:?}"
    );

    let two = marker_named(&h, "Two").unwrap();
    let one = marker_named(&h, "One with a name far longer than its band").unwrap().number;
    let label = format!("Delete #{} Two", two.number);
    assert!(h.query_by_label(&label).is_none());
    click(&mut h, pos2(x + 10.0, lane.center().y));
    h.run_steps(2);
    assert!(h.query_by_label(&format!("Delete #{one} One with a name far longer than its band")).is_some(), "a click offers both markers");
    h.get_by_label(&label).click();
    h.run_steps(2);
    assert!(
        marker_named(&h, "One with a name far longer than its band").is_some() && marker_named(&h, "Two").is_none(),
        "the second one is reachable"
    );
    h.run_steps(2);
    assert!(h.query_by_label(&format!("Delete #{one} One with a name far longer than its band")).is_none(), "the menu closes after a pick");
}

/// A hidden track's markers show in no other lane and not on the marker ruler, and a click on the
/// marker ruler over a track marker is the ruler's own.
#[test]
fn track_markers_stay_off_other_lanes_and_the_ruler() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "Mine"})).unwrap();
        e.execute("markers.add", &json!({"at": 96_000, "track": ids[1].0, "name": "Hidden"})).unwrap();
        e.execute("track.hide", &json!({"tracks": [ids[1].0], "hidden": true})).unwrap();
    });
    assert!(drawn_text(&h, "Hidden").is_empty(), "a hidden track's marker is drawn nowhere");

    let s = h.state().engine.session_arc();
    let tl = timeline(&h);
    let on_ruler = pos2(x_of(&s, tl, 48_000) + 1.0, tl.min.y - RULER_ROW);
    let before = s.markers.len();
    click(&mut h, on_ruler);
    click(&mut h, on_ruler);
    h.run_steps(2);
    assert_eq!(h.state().dialogs.open_name(), Some("new_memory_location"), "the track marker is not edited from the ruler");
    assert_eq!(h.state().engine.session().markers.len(), before, "opening the dialog does not add a marker");
    h.get_by_label("OK").click();
    h.run_steps(2);
    let s = h.state().engine.session_arc();
    assert_eq!(s.markers.len(), before + 1, "accepting adds the ruler's own marker");
    assert!(s.markers.iter().filter(|m| m.track.is_none()).count() == 1, "on the ruler, not a track");
}

/// The lane follows every change to a track marker made through the engine, including undo and redo.
#[test]
fn the_marker_lane_follows_edits_undo_and_redo() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "Cue"})).unwrap();
        e.session_mut().edit.zoom.samples_per_px = 400.0;
    });
    let ids = row_ids(&h);
    let in_lane = |h: &Harness<SoundApp>, i: usize, name: &str| {
        let lane = marker_lane_rect(h, i);
        drawn_text(h, name).into_iter().filter(|(p, _)| lane.contains(*p + vec2(0.0, 1.0))).map(|(p, _)| p.x).next()
    };
    let x0 = in_lane(&h, 0, "Cue").expect("Cue is drawn in its lane");
    let step = |h: &mut Harness<SoundApp>, id: &str, params: serde_json::Value| {
        h.state_mut().run(id, params).unwrap();
        h.run_steps(2);
    };
    let n = marker_named(&h, "Cue").unwrap().number;
    step(&mut h, "markers.edit", json!({"number": n, "name": "Renamed"}));
    assert!(in_lane(&h, 0, "Cue").is_none() && in_lane(&h, 0, "Renamed").is_some(), "a rename shows");
    step(&mut h, "markers.edit", json!({"number": n, "at": 96_000}));
    assert!(in_lane(&h, 0, "Renamed").unwrap() > x0 + 50.0, "a move in time shows");
    let fills = |h: &Harness<SoundApp>| {
        let lane = marker_lane_rect(h, 0);
        h.output()
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                Shape::Rect(r) if r.rect.height() < track_markers::MARKER_LANE_H && lane.contains(r.rect.center()) => Some(r.fill),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let before = fills(&h);
    step(&mut h, "markers.edit", json!({"number": n, "color": [10, 200, 30]}));
    assert_ne!(fills(&h), before, "a new colour shows");
    step(&mut h, "markers.edit", json!({"number": n, "track": ids[1].0}));
    assert!(in_lane(&h, 0, "Renamed").is_none() && in_lane(&h, 1, "Renamed").is_some(), "a move to another track shows");
    step(&mut h, "markers.delete", json!({"number": n}));
    assert!(in_lane(&h, 1, "Renamed").is_none(), "a delete shows");
    step(&mut h, "edit.undo", json!({}));
    assert!(in_lane(&h, 1, "Renamed").is_some(), "undo shows");
    step(&mut h, "edit.redo", json!({}));
    assert!(in_lane(&h, 1, "Renamed").is_none(), "redo shows");
}

/// Memory Locations, the keyboard route to track markers, names each track marker's track.
#[test]
fn memory_locations_name_a_track_markers_track() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "Cue"})).unwrap();
        e.execute("markers.add", &json!({"at": 96_000, "name": "Song"})).unwrap();
    });
    let track = h.state().engine.session().tracks[0].name.clone();
    let (cue, song) = (marker_named(&h, "Cue").unwrap().number, marker_named(&h, "Song").unwrap().number);
    let headers = h.query_all_by_label("Track").count();
    h.state_mut().ui.show_memory_locations = true;
    h.run_steps(3);
    assert!(h.query_all_by_label("Track").count() > headers, "Memory Locations has a Track column");
    assert!(h.query_by_label(&format!("{cue} Cue, {track}")).is_some(), "a track marker's row names its track");
    assert!(h.query_by_label(&format!("{song} Song")).is_some(), "a ruler marker's row names no track");
    assert!(h.query_by_label(&format!("Delete marker #{cue} Cue")).is_some(), "each Delete button names its marker");
}

/// Memory Locations is the keyboard route to the full memory-location dialog: Tab reaches the
/// second track marker's Edit, and Enter opens the dialog for that marker, not the first.
#[test]
fn the_memory_location_dialog_opens_for_a_track_marker_from_the_keyboard() {
    use egui_kittest::kittest::NodeT;
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 48_000, "track": ids[0].0, "name": "One"})).unwrap();
        e.execute("markers.add", &json!({"at": 96_000, "track": ids[1].0, "name": "Two"})).unwrap();
    });
    let two = marker_named(&h, "Two").unwrap();
    let label = format!("Edit #{} Two", two.number);
    h.state_mut().ui.show_memory_locations = true;
    h.run_steps(3);
    let focused = |h: &Harness<SoundApp>| h.get_by_label(&label).accesskit_node().is_focused();
    for _ in 0..300 {
        if focused(&h) {
            break;
        }
        h.key_press(egui::Key::Tab);
        h.run_steps(2);
    }
    assert!(focused(&h), "Tab reaches the second row's Edit");
    assert!(h.state().dialogs.open.is_none());
    h.key_press(egui::Key::Enter);
    h.run_steps(2);
    let editing = match &h.state().dialogs.open {
        Some(crate::dialogs::Dialog::MemoryLocation(d)) => d.id,
        _ => None,
    };
    assert_eq!(editing, Some(two.id), "Enter opens the memory-location dialog for Two");
}

/// Open the menu for the band of markers at `at` on track 0.
fn open_marker_picker(h: &mut Harness<SoundApp>, at: i64) {
    let lane = marker_lane_rect(h, 0);
    let x = x_of(&h.state().engine.session_arc(), timeline(h), at);
    click(h, pos2(x + 10.0, lane.center().y));
    h.run_steps(2);
}

fn marker_number(h: &Harness<SoundApp>, id: u64) -> u32 {
    h.state().engine.session().markers.iter().find(|m| m.id.0 == id).unwrap().number
}

/// The menu closes when one of its markers moves away from its band, rather than offering what is
/// left at a spot that no longer holds them.
#[test]
fn the_marker_picker_closes_when_a_marker_moves_away() {
    let mut h = track_lane_harness(|e, ids| {
        e.execute("markers.add", &json!({"at": 96_000, "track": ids[0].0, "name": "A"})).unwrap();
        e.execute("markers.add", &json!({"at": 96_000, "track": ids[0].0, "name": "B"})).unwrap();
        e.session_mut().edit.zoom.samples_per_px = 400.0;
    });
    open_marker_picker(&mut h, 96_000);
    let (a, b) = (marker_named(&h, "A").unwrap().number, marker_named(&h, "B").unwrap().number);
    assert!(h.query_by_label(&format!("Delete #{b} B")).is_some(), "the menu is open");
    h.state_mut().run("markers.edit", json!({"number": a, "at": 48_000})).unwrap();
    h.run_steps(3);
    assert!(h.query_by_label(&format!("Delete #{b} B")).is_none(), "it closes once A moves away");
    assert!(h.query_by_label(&format!("Delete #{a} A")).is_none());
}

/// More markers at one spot than the menu's height holds: the menu scrolls, and the last one can
/// be scrolled to and deleted.
#[test]
fn the_marker_picker_scrolls_to_its_last_marker() {
    let mut ids_added = Vec::new();
    let mut h = track_lane_harness(|e, ids| {
        for i in 0..30 {
            ids_added.push(
                e.execute("markers.add", &json!({"at": 96_000, "track": ids[0].0, "name": format!("Take {i}")})).unwrap()["id"].as_u64().unwrap(),
            );
        }
    });
    open_marker_picker(&mut h, 96_000);
    let last = marker_number(&h, *ids_added.last().unwrap());
    let label = format!("Delete #{last} Take 29");
    let first = h.get_by_label(&format!("Delete #{} Take 0", marker_number(&h, ids_added[0]))).rect();
    assert!(h.get_by_label(&label).rect().min.y - first.min.y > 240.0, "the last row starts past the menu's height");
    h.get_by_label(&label).scroll_to_me();
    h.run_steps(3);
    h.get_by_label(&label).click();
    h.run_steps(2);
    assert!(marker_named(&h, "Take 29").is_none() && marker_named(&h, "Take 28").is_some(), "the last one is deleted, and only it");
}

/// The marker lane takes clicks but is no Tab stop: from the keyboard it could do nothing,
/// and its named Image node already describes it.
#[test]
fn the_marker_lane_is_clickable_but_not_a_tab_stop() {
    let h = track_lane_harness(|_, _| {});
    let lane = marker_lane_rect(&h, 0);
    let covering: Vec<egui::Sense> = h.ctx.viewport(|vp| {
        vp.prev_pass
            .widgets
            .layers()
            .flat_map(|(_, ws)| ws.iter())
            .filter(|w| w.rect.contains_rect(lane.shrink(1.0)) && lane.contains_rect(w.rect.shrink(1.0)))
            .map(|w| w.sense)
            .collect()
    });
    assert!(covering.iter().any(|s| s.senses_click()), "the lane still takes clicks");
    assert!(!covering.iter().any(|s| s.is_focusable()), "the lane is not in the Tab order");
}

/// Two markers at one spot with the same name: each Delete in the menu deletes its own.
#[test]
fn the_marker_picker_tells_same_named_markers_apart() {
    let mut added = Vec::new();
    let mut h = track_lane_harness(|e, ids| {
        for _ in 0..2 {
            added.push(e.execute("markers.add", &json!({"at": 96_000, "track": ids[0].0, "name": "Verse"})).unwrap()["id"].as_u64().unwrap());
        }
    });
    open_marker_picker(&mut h, 96_000);
    let second = marker_number(&h, added[1]);
    h.get_by_label(&format!("Delete #{second} Verse")).click();
    h.run_steps(2);
    let left: Vec<u64> = h.state().engine.session().markers.iter().map(|m| m.id.0).collect();
    assert!(left.contains(&added[0]) && !left.contains(&added[1]), "#{second} is the one deleted");
}

/// The frame-time option shows the readout at any frame time, slow frames included, and nothing while it is off.
#[test]
fn the_frame_time_readout_shows_slow_frames_when_asked() {
    let undo = || "Undo Move".to_string();
    for ms in [4.2, 49.9, 50.0, 120.0, 250.0] {
        let shown = status_right(undo(), true, ms);
        assert!(shown.starts_with("Undo Move") && shown.contains("ms/frame"), "{ms} ms is shown: {shown}");
        assert_eq!(status_right(undo(), false, ms), "Undo Move", "off shows only the undo label");
    }
}

/// Middle dragging over a clip pans both axes without taking its edit gesture.
#[test]
fn middle_drag_pans_both_axes_without_editing_the_clip_or_selection() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.execute("track.new", &json!({"count": 20})).unwrap();
    let mut h = harness_with(engine);
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 60.0 && xe < tl.max.x - 20.0 && xe - xs > 100.0);
    h.state_mut().run("edit.select", json!({"clips": [clip.id]})).unwrap();
    h.state_mut().run("edit.tool", json!({"tool": "selector"})).unwrap();
    let s = h.state().engine.session();
    let press = pos2((x_of(s, tl, clip.start) + x_of(s, tl, clip.end())) * 0.5, lane.center().y);
    let selection = s.edit.selection;
    let timeline_selection = s.edit.timeline_selection;
    let clips = s.edit.selected_clips.clone();
    let tracks = s.edit.selected_tracks.clone();
    let cursor = h.state().position();
    let undo = h.state().engine.undo_history().len();
    let scroll = s.edit.zoom.scroll;
    let y = h.state().edit_layout.scroll_y;
    h.hover_at(press);
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: egui::Modifiers::NONE };
    h.input_mut().events.push(button(press, true));
    h.step();
    let end = press - vec2(40.0, 24.0);
    h.input_mut().events.push(egui::Event::PointerMoved(end));
    h.step();
    assert!(h.state().engine.session().edit.zoom.scroll > scroll);
    assert!(h.state().edit_layout.scroll_y > y);
    h.input_mut().events.push(button(end, false));
    h.step();
    let s = h.state().engine.session();
    assert_eq!(s.edit.selection, selection);
    assert_eq!(s.edit.timeline_selection, timeline_selection);
    assert_eq!(s.edit.selected_clips, clips);
    assert_eq!(s.edit.selected_tracks, tracks);
    assert_eq!(h.state().position(), cursor);
    assert_eq!(h.state().engine.undo_history().len(), undo);
    let after = s.find_clip(clip.id).unwrap().1;
    assert_eq!((after.start, after.end()), (clip.start, clip.end()));
    assert!(h.state().edit_layout.middle_pan.is_none());

    // The next primary click still places an insertion point.
    let s = h.state().engine.session();
    let x = tl.max.x - 60.0;
    let at = h
        .state()
        .edit_layout
        .rows
        .iter()
        .find_map(|(id, r)| {
            let track = s.track(TrackId(*id))?;
            let lane = lane_rect(s, track, rect(*r), tl).intersect(tl);
            let p = pos2(x, lane.center().y);
            (lane.height() > 12.0 && clip_at(track, sample_at(s, tl, x)).is_none()).then_some(p)
        })
        .expect("a visible empty lane");
    let expected = super::input::snap(s, sample_at(s, tl, at.x));
    click(&mut h, at);
    assert_eq!(h.state().engine.session().edit.selection, Range::point(expected));
}

#[test]
fn middle_pan_cancels_on_pointer_gone_and_cannot_start_outside_the_timeline() {
    let mut h = harness(20);
    let tl = timeline(&h);
    let button = |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Middle, pressed, modifiers: egui::Modifiers::NONE };
    let outside = pos2(tl.min.x - 20.0, tl.min.y + 20.0);
    h.hover_at(outside);
    h.input_mut().events.push(button(outside, true));
    h.step();
    h.input_mut().events.push(egui::Event::PointerMoved(tl.center()));
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_none());
    h.input_mut().events.push(button(tl.center(), false));
    h.step();
    h.hover_at(tl.center());
    h.input_mut().events.push(button(tl.center(), true));
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_some());
    h.input_mut().events.push(egui::Event::PointerGone);
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_none());
}

#[test]
fn middle_pan_uses_the_press_position_for_queued_motion_and_stops_on_focus_loss() {
    let mut h = harness(20);
    let tl = timeline(&h);
    let press = tl.center();
    let end = press - vec2(32.0, 20.0);
    let scroll = h.state().engine.session().edit.zoom.scroll;
    let y = h.state().edit_layout.scroll_y;
    h.input_mut().events.extend([
        egui::Event::PointerMoved(press),
        egui::Event::PointerButton { pos: press, button: egui::PointerButton::Middle, pressed: true, modifiers: egui::Modifiers::NONE },
        egui::Event::PointerMoved(end),
    ]);
    h.step();
    // Craft UI admits the press first and defers subsequent pointer events to the next frame.
    h.step();
    assert_eq!(h.state().edit_layout.middle_pan, Some(end), "captured position after queued motion");
    let actual = h.state().engine.session().edit.zoom.scroll;
    assert!(actual > scroll, "horizontal scroll after {press:?} -> {end:?}: {scroll} -> {actual}");
    assert!(h.state().edit_layout.scroll_y > y);
    h.input_mut().focused = false;
    h.input_mut().events.push(egui::Event::WindowFocused(false));
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_none());
}

#[test]
fn queued_motion_into_the_timeline_does_not_move_the_press_origin() {
    let mut h = harness(20);
    let tl = timeline(&h);
    let outside = pos2(tl.min.x - 20.0, tl.min.y + 20.0);
    let scroll = h.state().engine.session().edit.zoom.scroll;
    let y = h.state().edit_layout.scroll_y;
    h.input_mut().events.extend([
        egui::Event::PointerMoved(outside),
        egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Middle, pressed: true, modifiers: egui::Modifiers::NONE },
        egui::Event::PointerMoved(tl.center()),
    ]);
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_none());
    assert_eq!(h.state().engine.session().edit.zoom.scroll, scroll);
    assert_eq!(h.state().edit_layout.scroll_y, y);
}

/// A middle pan leaves sampler drop targets registered for the current UI pass.
#[test]
fn middle_pan_keeps_instrument_lane_and_shell_drop_routing() {
    #[derive(Debug)]
    struct Dropped(std::path::PathBuf);
    impl egui::DroppedFile for Dropped {
        fn path(&self) -> &std::path::Path {
            &self.0
        }

        #[cfg(not(target_arch = "wasm32"))]
        fn bytes(&self) -> Result<Vec<u8>, String> {
            Ok(Vec::new())
        }

        #[cfg(target_arch = "wasm32")]
        fn bytes_async(&self) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<u8>, String>> + '_>> {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    fn step_with_hook(h: &mut Harness<SoundApp>) {
        let mut raw = std::mem::take(h.input_mut());
        let ctx = h.ctx.clone();
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
    }

    let engine = soundcraft_engine::demo::demo_engine();
    let keys = engine.session().tracks.iter().find(|t| t.name == "Keys").unwrap().id;
    let mut h = harness_with(engine);
    let tl = timeline(&h);
    let s = h.state().engine.session();
    let row = h.state().edit_layout.rows.iter().find(|(id, _)| *id == keys.0).unwrap().1;
    let lane = lane_rect(s, s.track(keys).unwrap(), rect(row), tl).intersect(tl);
    assert!(lane.is_positive());
    let press = lane.center();
    let end = press - vec2(32.0, 0.0);
    let selection = s.edit.selection;
    let clips = s.edit.selected_clips.clone();
    let tracks = s.edit.selected_tracks.clone();
    let scroll = s.edit.zoom.scroll;
    let undo = h.state().engine.undo_history().len();
    h.input_mut().events.extend([
        egui::Event::PointerMoved(press),
        egui::Event::PointerButton { pos: press, button: egui::PointerButton::Middle, pressed: true, modifiers: egui::Modifiers::NONE },
        egui::Event::PointerMoved(end),
    ]);
    step_with_hook(&mut h);
    // Craft UI admits the press first and defers subsequent pointer events to the next frame.
    step_with_hook(&mut h);
    assert_eq!(h.state().edit_layout.middle_pan, Some(end), "captured position after queued motion");
    let actual = h.state().engine.session().edit.zoom.scroll;
    assert!(actual > scroll, "horizontal scroll after {press:?} -> {end:?}: {scroll} -> {actual}");
    h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped("sample.wav".into())));
    step_with_hook(&mut h);
    let reads = h.state_mut().take_sample_reads();
    assert_eq!(reads.len(), 1);
    assert_eq!(reads[0].track, keys);
    assert!(h.state_mut().take_dropped_files().is_empty());

    // A drop outside the timeline's sampler lane still goes to the shell.
    let outside = pos2(tl.min.x - 20.0, tl.min.y - 10.0);
    h.input_mut().events.extend([
        egui::Event::PointerButton { pos: end, button: egui::PointerButton::Middle, pressed: false, modifiers: egui::Modifiers::NONE },
        egui::Event::PointerMoved(outside),
    ]);
    step_with_hook(&mut h);
    h.input_mut().dropped_files.push(std::sync::Arc::new(Dropped("outside.wav".into())));
    step_with_hook(&mut h);
    assert!(h.state_mut().take_sample_reads().is_empty());
    assert_eq!(h.state_mut().take_dropped_files().len(), 1);
    let s = h.state().engine.session();
    assert_eq!(s.edit.selection, selection);
    assert_eq!(s.edit.selected_clips, clips);
    assert_eq!(s.edit.selected_tracks, tracks);
    assert_eq!(h.state().engine.undo_history().len(), undo);
}

#[test]
fn hidden_edit_cancels_middle_pan_before_reentry() {
    let mut h = harness(20);
    let p = timeline(&h).center();
    h.input_mut().events.extend([
        egui::Event::PointerMoved(p),
        egui::Event::PointerButton { pos: p, button: egui::PointerButton::Middle, pressed: true, modifiers: egui::Modifiers::NONE },
    ]);
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_some());
    let scroll = h.state().engine.session().edit.zoom.scroll;
    h.state_mut().ui.window = crate::MainWindow::Mix;
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_none());
    h.input_mut().events.extend([
        egui::Event::PointerButton {
            pos: p - vec2(10.0, 0.0),
            button: egui::PointerButton::Middle,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerMoved(p - vec2(100.0, 0.0)),
    ]);
    h.step();
    h.state_mut().ui.window = crate::MainWindow::Edit;
    h.step();
    assert_eq!(h.state().engine.session().edit.zoom.scroll, scroll);
}

/// The Edit window ends its drags itself: it would land this one on the way back, wherever the pointer is by then.
#[test]
fn a_drag_let_go_over_the_mix_window_does_not_land_in_the_edit_window() {
    let mut drags = vec!["a selection", "a zoom", "a new MIDI clip", "a breakpoint", "a pencil stroke"];
    drags.extend(["a clip's start", "a clip's end", "a clip", "a fade", "a clip's gain"]);
    let to_mix_and_back = |what: &str, over_mix: &[egui::Event]| {
        let (mut h, from, to) = drag_for(what);
        hold_drag(&mut h, from, from.lerp(to, 0.5));
        assert!(h.state().gesture.is_some(), "{what} is held");
        h.state_mut().ui.window = crate::MainWindow::Mix;
        h.step();
        let held = h.state().engine.session_arc();
        h.input_mut().events.extend_from_slice(over_mix);
        h.step();
        h.hover_at(to);
        h.step();
        h.state_mut().ui.window = crate::MainWindow::Edit;
        h.run_steps(2);
        h.drop_at(to);
        h.run_steps(2);
        (held, h.state().engine.session_arc())
    };
    drags.retain(|what| {
        let (held, after) = to_mix_and_back(what, &[release(Pos2::ZERO)]);
        after != held
    });
    assert_eq!(drags, [""; 0], "these landed");
    let (held, after) = to_mix_and_back("a clip", &[release(Pos2::ZERO), button(Pos2::ZERO, egui::PointerButton::Primary, true)]);
    assert!(after == held, "let go and pressed again at once");
    let (_, after) = to_mix_and_back("a clip", &[]);
    assert_eq!(after.tracks, dragged("a clip", straight, false).tracks, "still held, it goes on");
}

#[test]
fn middle_pan_stops_at_release_before_later_motion() {
    let mut h = harness(20);
    let p = timeline(&h).center();
    let scroll = h.state().engine.session().edit.zoom.scroll;
    let spp = h.state().engine.session().edit.zoom.samples_per_px;
    h.input_mut().events.extend([
        egui::Event::PointerMoved(p),
        egui::Event::PointerButton { pos: p, button: egui::PointerButton::Middle, pressed: true, modifiers: egui::Modifiers::NONE },
        egui::Event::PointerButton {
            pos: p - vec2(10.0, 0.0),
            button: egui::PointerButton::Middle,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        },
        egui::Event::PointerMoved(p - vec2(100.0, 0.0)),
    ]);
    h.step();
    // Craft UI admits the press first and defers subsequent pointer events to the next frame.
    h.step();
    assert_eq!(h.state().engine.session().edit.zoom.scroll, scroll + soundcraft_time::to_samples(10.0 * spp));
    assert!(h.state().edit_layout.middle_pan.is_none());
}

#[test]
fn middle_pan_focus_round_trip_cancels_before_later_motion() {
    let mut h = harness(20);
    let p = timeline(&h).center();
    h.input_mut().events.extend([
        egui::Event::PointerMoved(p),
        egui::Event::PointerButton { pos: p, button: egui::PointerButton::Middle, pressed: true, modifiers: egui::Modifiers::NONE },
    ]);
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_some());
    let scroll = h.state().engine.session().edit.zoom.scroll;
    h.input_mut().events.extend([
        egui::Event::WindowFocused(false),
        egui::Event::WindowFocused(true),
        egui::Event::PointerMoved(p - vec2(100.0, 0.0)),
    ]);
    h.step();
    assert!(h.state().edit_layout.middle_pan.is_none());
    assert_eq!(h.state().engine.session().edit.zoom.scroll, scroll);
}

/// Undo while a tempo change is held ends the drag: letting go moves neither it nor one Undo brought back to its place.
#[test]
fn undo_while_a_tempo_change_is_held_ends_the_drag() {
    let mut engine = soundcraft_engine::demo::demo_engine();
    engine.session_mut().edit.rulers = vec!["tempo".into()];
    engine.execute("event.tempo", &json!({"at": 96_000, "bpm": 150.0})).unwrap();
    engine.execute("event.tempo", &json!({"at": 288_000, "bpm": 90.0})).unwrap();
    let tempos = |e: &soundcraft_engine::Engine| e.session().tempo.tempos().to_vec();
    let at = |e: &soundcraft_engine::Engine, i: usize| e.session().tempo.tick_to_samples(tempos(e)[i].tick, e.session().sample_rate);
    let near = at(&engine, 1);
    let before = tempos(&engine);
    engine.execute("event.tempo_remove", &json!({"at": near})).unwrap();
    let far = at(&engine, 1);
    engine.execute("event.tempo_move", &json!({"from": far, "to": near})).unwrap();
    let mut h = harness_with(engine);
    let s = h.state().engine.session_arc();
    let (x, y) = (x_of(&s, timeline(&h), near) + 3.0, timeline(&h).min.y - RULER_ROW);
    start_drag(&mut h, pos2(x, y));
    h.hover_at(pos2(x + 60.0, y));
    h.step();
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.state_mut().run("edit.undo", json!({})).unwrap();
    h.step();
    assert_eq!(tempos(&h.state().engine), before);
    h.drop_at(pos2(x + 80.0, y));
    h.step();
    assert_eq!(tempos(&h.state().engine), before, "the drag is over");
    assert!(!h.state().ui.status.contains("tempo_move"), "{}", h.state().ui.status);
}

/// #1261: near the top of a lane that shows automation, a Smart Tool drag moves the line up and down: all of it, or
/// what is selected when the press is inside the selection.
#[test]
fn the_smart_tool_trims_automation_from_the_top_of_its_lane() {
    for part in [false, true] {
        let (mut h, kick, _) = pencil_over_breakpoints();
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
        let tl = timeline(&h);
        let s = h.state().engine.session_arc();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
        let lane = lane_rect(&s, s.track(kick).unwrap(), row(&h, i), tl);
        let (a, b) = (sample_at(&s, tl, tl.min.x + 105.0), sample_at(&s, tl, tl.min.x + 205.0));
        // Selected on the track: a press outside it still takes the whole line.
        h.state_mut().engine.execute("edit.select", &json!({"tracks": [kick.0], "start": a, "end": b})).unwrap();
        h.step();
        let selection = h.state().engine.session().edit.selection;
        let before = volume_points(&h, kick);
        let undo = h.state().engine.undo_history().len();
        let from = pos2(tl.min.x + if part { 152.0 } else { 302.0 }, lane.min.y + 6.0);
        h.hover_at(from);
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeVertical);
        h.drag_at(from);
        h.hover_at(from - vec2(0.0, 10.0));
        h.run_steps(2);
        assert!(matches!(h.state().gesture, Some(crate::Gesture::TrimAutomation { .. })), "{:?}", h.state().gesture);
        assert_eq!(volume_points(&h, kick), before, "nothing is written before the release");
        assert_eq!(h.state().engine.session().edit.selection, selection, "the press keeps the selection");
        fade_shot(&mut h, if part { "trim-part" } else { "trim-all" });
        h.drop_at(from - vec2(0.0, 10.0));
        h.step();
        let after = h.state().engine.session().track(kick).unwrap().lane(&AutoParam::Volume).unwrap().clone();
        let up = 10.0 * 72.0 / (lane.height() - 8.0);
        for (at, value) in &before {
            let moves = !part || (selection.start..=selection.end).contains(at);
            let want = value + if moves { up } else { 0.0 };
            assert!((after.value_at(*at, 0.0) - want).abs() < 0.01, "part {part}, at {at}: {} not {want}", after.value_at(*at, 0.0));
        }
        if part {
            // Between the breakpoints too: the rest of the line stays, right up to the edges.
            let old = s.track(kick).unwrap().lane(&AutoParam::Volume).unwrap();
            let end = before.last().unwrap().0;
            for at in (0..selection.start).chain(selection.end + 1..end).step_by(997).chain([selection.start - 1, selection.end + 1]) {
                assert!((after.value_at(at, 0.0) - old.value_at(at, 0.0)).abs() < 0.01, "at {at}, outside the selection");
            }
            for at in [selection.start - 1, selection.start, selection.end, selection.end + 1] {
                assert!(after.points.iter().any(|p| p.at == at), "a breakpoint at {at}");
            }
        }
        assert_eq!(after.points.len(), before.len() + if part { 4 } else { 0 });
        assert_eq!(h.state().engine.undo_history().len(), undo + 1);
        assert!(h.state_mut().engine.undo());
        assert_eq!(volume_points(&h, kick), before);
    }
}

/// A clip's fade handle at the top of the lane keeps its drag, and the pointer says so.
#[test]
fn a_fade_handle_over_an_automation_lane_goes_before_the_trim() {
    let (mut h, kick, _) = pencil_over_breakpoints();
    h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
    let tl = timeline(&h);
    let s = h.state().engine.session_arc();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
    let lane = lane_rect(&s, s.track(kick).unwrap(), row(&h, i), tl);
    let (mut fades, mut trims) = (0, 0);
    let steps = h.state().engine.undo_history().len();
    for x in (0..tl.width() as i32).step_by(5) {
        let at = pos2(tl.min.x + x as f32, lane.min.y + 6.0);
        h.hover_at(at);
        h.step();
        let trim = h.output().platform_output.cursor_icon == egui::CursorIcon::ResizeVertical;
        h.drag_at(at);
        h.hover_at(at + vec2(12.0, 3.0));
        h.run_steps(2);
        let trimming = matches!(h.state().gesture, Some(crate::Gesture::TrimAutomation { .. }));
        assert_eq!(trim, trimming, "at {x}: {:?}", h.state().gesture);
        fades += i32::from(matches!(h.state().gesture, Some(crate::Gesture::Fade { .. })));
        trims += i32::from(trimming);
        h.key_press(egui::Key::Escape);
        h.drop_at(at);
        h.run_steps(2);
        h.state_mut().gesture = None;
        while h.state().engine.undo_history().len() > steps {
            assert!(h.state_mut().engine.undo());
        }
    }
    assert!(fades > 0 && trims > 0, "{fades} fades, {trims} trims");
}

/// A clip's edge is trimmed and Shift extends the selection there too, as in the rest of the lane.
#[test]
fn a_clip_edge_and_shift_go_before_the_automation_trim() {
    for shift in [false, true] {
        let (mut h, kick, _) = pencil_over_breakpoints();
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
        let tl = timeline(&h);
        let first = h.state().engine.session().track(kick).unwrap().clips()[0].clone();
        let middle = (first.start + first.end()) / 2;
        // The clip begins where the lane has room to its left.
        h.state_mut().engine.execute("edit.select", &json!({"tracks": [kick.0], "start": first.start, "end": middle})).unwrap();
        h.state_mut().engine.execute("edit.clear", &json!({})).unwrap();
        h.run_steps(2);
        let s = h.state().engine.session_arc();
        let start = |h: &Harness<'static, SoundApp>| h.state().engine.session().track(kick).unwrap().clips()[0].start;
        let was = start(&h);
        assert_eq!(was, middle);
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
        let top = lane_rect(&s, s.track(kick).unwrap(), row(&h, i), tl).min.y + 6.0;
        let from = pos2(x_of(&s, tl, was) + if shift { 60.0 } else { 0.0 }, top);
        let before = volume_points(&h, kick);
        let selection = h.state().engine.session().edit.selection;
        let modifiers = if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE };
        drag_with(&mut h, from, from + vec2(30.0, 12.0), modifiers);
        assert_eq!(volume_points(&h, kick), before, "Shift {shift}: the line stays");
        assert_eq!(start(&h) != was, !shift, "Shift {shift}: the clip's edge");
        assert_eq!(h.state().engine.session().edit.selection != selection, shift, "Shift {shift}: the selection");
    }
}

/// What is under a held trim may be gone after an undo or in another document: the trim is dropped, not written on what
/// is there now. A change elsewhere, as when another track writes automation, leaves it alone.
#[test]
fn an_automation_trim_ends_when_its_lane_changes_and_only_then() {
    type Change = fn(&mut SoundApp);
    let changes: [(&str, bool, Change); 5] = [
        ("another view", true, |app| {
            let kick = app.engine.session().track_by_name("Kick").unwrap().id;
            app.engine.execute("track.view", &json!({"track": kick.0, "view": "pan"})).unwrap();
        }),
        ("the track hidden", true, |app| {
            let kick = app.engine.session().track_by_name("Kick").unwrap().id;
            app.engine.execute("track.hide", &json!({"tracks": [kick.0]})).unwrap();
        }),
        ("undo", true, |app| assert!(app.engine.undo())),
        ("another document", true, |app| app.document_replaced()),
        ("automation written on another track", false, |app| {
            let snare = app.engine.session().track_by_name("Snare").unwrap().id;
            app.engine.execute("automation.set_point", &json!({"track": snare.0, "param": "volume", "at": 1_000, "value": -9.0})).unwrap();
        }),
    ];
    for (what, drops, change) in changes {
        let (mut h, kick, _) = pencil_over_breakpoints();
        h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
        let tl = timeline(&h);
        let s = h.state().engine.session_arc();
        let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
        let at = pos2(tl.min.x + 302.0, lane_rect(&s, s.track(kick).unwrap(), row(&h, i), tl).min.y + 6.0);
        h.hover_at(at);
        h.drag_at(at);
        h.hover_at(at + vec2(0.0, 12.0));
        h.run_steps(2);
        assert!(matches!(h.state().gesture, Some(crate::Gesture::TrimAutomation { .. })), "{what}");
        let revision = h.state().engine.revision;
        change(h.state_mut());
        assert!(h.state().engine.revision != revision || what == "another document", "{what}");
        let changed = volume_points(&h, kick);
        h.hover_at(at + vec2(0.0, 14.0));
        h.run_steps(2);
        assert_eq!(h.state().gesture.is_none(), drops, "{what}: {:?}", h.state().gesture);
        h.drop_at(at + vec2(0.0, 14.0));
        h.run_steps(2);
        assert_eq!(volume_points(&h, kick) == changed, drops, "{what}");
    }
}

/// A send or a plugin without automation has no lane to compare: where the send plays and which plugin it is count too.
#[test]
fn another_send_or_plugin_in_the_slot_is_another_thing_to_trim() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    app.engine.execute("mix.new_bus", &json!({"name": "Other"})).unwrap();
    let busses: Vec<String> = app.engine.session().busses.iter().take(2).map(|b| b.name.clone()).collect();
    let mut seen = Vec::new();
    for (bus, plugin) in busses.iter().zip(["gain", "compressor"]) {
        app.engine.execute("mix.send", &json!({"track": kick.0, "slot": 5, "bus": bus})).unwrap();
        app.engine.execute("mix.insert", &json!({"track": kick.0, "slot": 5, "plugin": plugin})).unwrap();
        let of = |param| super::drag::trim_source(&app, kick, &param).unwrap();
        seen.push((of(AutoParam::SendLevel(5)), of(AutoParam::Plugin { slot: 5, param: "0".into() }), of(AutoParam::Volume)));
    }
    assert_ne!(seen[0].0, seen[1].0);
    assert_ne!(seen[0].1, seen[1].1);
    assert_eq!(seen[0].2, seen[1].2);
}

/// Undo can take a track away, and the next new one gets its number with a lane that reads the same: a held trim is
/// dropped, even when no pass sees the track gone.
#[test]
fn an_automation_trim_does_not_pass_to_a_track_that_takes_its_number() {
    let mut h = harness_with(soundcraft_engine::demo::demo_engine());
    h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
    let aux = |app: &mut SoundApp| {
        app.run("track.new", json!({"kind": "aux", "name": "Held"})).unwrap();
        app.engine.session().track_by_name("Held").unwrap().id
    };
    let first = aux(h.state_mut());
    h.run_steps(2);
    let tl = timeline(&h);
    let s = h.state().engine.session_arc();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == first.0).unwrap();
    let at = pos2(tl.min.x + 302.0, lane_rect(&s, s.track(first).unwrap(), row(&h, i), tl).min.y + 6.0);
    h.hover_at(at);
    h.drag_at(at);
    h.hover_at(at + vec2(0.0, 12.0));
    h.run_steps(2);
    assert!(matches!(h.state().gesture, Some(crate::Gesture::TrimAutomation { .. })), "{:?}", h.state().gesture);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(aux(h.state_mut()), first);
    h.run_steps(2);
    h.drop_at(at + vec2(0.0, 12.0));
    h.run_steps(2);
    assert!(h.state().engine.session().track(first).unwrap().lane(&AutoParam::Volume).is_none_or(|l| l.points.is_empty()));
}

/// A send or a plugin set just like the one pressed, put in its slot, is another one.
#[test]
fn a_send_or_plugin_set_alike_is_another_thing_to_trim() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let bus = app.engine.session().busses[0].name.clone();
    for slot in [5, 6] {
        app.engine.execute("mix.send", &json!({"track": kick.0, "slot": slot, "bus": bus})).unwrap();
        app.engine.execute("mix.insert", &json!({"track": kick.0, "slot": slot, "plugin": "gain"})).unwrap();
    }
    let params = [AutoParam::SendLevel(5), AutoParam::Plugin { slot: 5, param: "0".into() }];
    let seen = |app: &SoundApp| params.clone().map(|p| super::drag::trim_source(app, kick, &p).unwrap());
    let before = seen(&app);
    app.engine.execute("mix.send_transfer", &json!({"track": kick.0, "slot": 6, "to_slot": 5})).unwrap();
    app.engine.execute("mix.insert_transfer", &json!({"track": kick.0, "slot": 6, "to_slot": 5})).unwrap();
    for ((was, now), param) in before.iter().zip(seen(&app)).zip(&params) {
        assert_ne!(*was, now, "{param:?}");
    }
}

/// A lane without breakpoints is drawn at what its control is set to, so another setting is another line; once it has
/// breakpoints the setting no longer counts.
#[test]
fn a_control_set_anew_moves_the_line_of_a_lane_without_breakpoints() {
    use soundcraft_model::AutoParam;
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let kick = app.engine.session().track_by_name("Kick").unwrap().id;
    let bus = app.engine.session().busses[0].name.clone();
    app.engine.execute("mix.send", &json!({"track": kick.0, "slot": 5, "bus": bus})).unwrap();
    app.engine.execute("mix.insert", &json!({"track": kick.0, "slot": 5, "plugin": "gain"})).unwrap();
    let gain = soundcraft_dsp::plugin_info("gain").unwrap().params[0].id.to_string();
    let params =
        [AutoParam::Volume, AutoParam::Pan(0), AutoParam::SendLevel(5), AutoParam::SendPan(5), AutoParam::Plugin { slot: 5, param: gain.clone() }];
    for param in &params {
        app.engine.session_mut().track_mut(kick).unwrap().automation.retain(|l| l.param != *param);
    }
    let seen = |app: &SoundApp| params.clone().map(|p| super::drag::trim_source(app, kick, &p).unwrap());
    let set = |app: &mut SoundApp, to: f32| {
        let t = app.engine.session_mut().track_mut(kick).unwrap();
        t.mixer.volume_db = to;
        t.mixer.pan[0] = to / 100.0;
        let send = t.mixer.sends[5].as_mut().unwrap();
        (send.level_db, send.pan) = (to, to / 100.0);
        t.mixer.inserts[5].as_mut().unwrap().params.insert(gain.clone(), to);
    };
    set(&mut app, -20.0);
    let before = seen(&app);
    assert_eq!(seen(&app), before);
    set(&mut app, -10.0);
    for ((was, now), param) in before.iter().zip(seen(&app)).zip(&params) {
        assert_ne!(*was, now, "{param:?}");
    }
    app.engine.execute("automation.set_point", &json!({"track": kick.0, "param": "volume", "at": 0, "value": -3.0})).unwrap();
    let written = super::drag::trim_source(&app, kick, &AutoParam::Volume);
    set(&mut app, -5.0);
    assert_eq!(super::drag::trim_source(&app, kick, &AutoParam::Volume), written);
}

/// A click there still places the insertion point, and Escape drops a trim.
#[test]
fn a_click_at_the_top_of_an_automation_lane_places_the_insertion_and_escape_drops_a_trim() {
    let (mut h, kick, y) = pencil_over_breakpoints();
    h.state_mut().engine.execute("edit.tool", &json!({"tool": "smart"})).unwrap();
    let tl = timeline(&h);
    let s = h.state().engine.session_arc();
    let i = h.state().edit_layout.rows.iter().position(|(id, _)| *id == kick.0).unwrap();
    let lane = lane_rect(&s, s.track(kick).unwrap(), row(&h, i), tl);
    let at = pos2(tl.min.x + 252.0, lane.min.y + 6.0);
    let before = volume_points(&h, kick);
    h.hover_at(at);
    h.drag_at(at);
    h.step();
    h.drop_at(at);
    h.step();
    let start = h.state().engine.session().edit.selection.start;
    assert_eq!(start, super::input::snap(&s, sample_at(&s, tl, at.x)));
    h.hover_at(at);
    h.drag_at(at);
    h.hover_at(at + vec2(0.0, 12.0));
    h.run_steps(2);
    assert!(matches!(h.state().gesture, Some(crate::Gesture::TrimAutomation { .. })));
    h.key_press(egui::Key::Escape);
    h.step();
    h.drop_at(at + vec2(0.0, 12.0));
    h.step();
    assert_eq!(volume_points(&h, kick), before);
    // Lower down the Smart Tool selects as before.
    drag(&mut h, pos2(tl.min.x + 255.0, y - 8.0), pos2(tl.min.x + 305.0, y - 8.0));
    assert!(h.state().engine.session().edit.selection.end > h.state().engine.session().edit.selection.start);
}

/// A picked grid line color keeps its hue and covers at most half of a clip, the built-in ones look as they are set, and
/// a more translucent pick is fainter.
#[test]
fn grid_lines_show_the_color_that_was_picked() {
    use super::clips::grid_veil;
    use crate::theme::Tokens;
    for t in [Tokens::DARK, Tokens::LIGHT] {
        let bg = t.playlist_bg;
        let shown = |line: Color32| bg.blend(grid_veil(line, bg));
        let shift = |line: Color32| {
            let c = shown(line);
            [(c.r(), bg.r()), (c.g(), bg.g()), (c.b(), bg.b())].map(|(c, b)| i32::from(c) - i32::from(b))
        };
        for line in [t.grid_line, t.bar_line] {
            let (c, w) = (shown(line), line);
            assert!([(c.r(), w.r()), (c.g(), w.g()), (c.b(), w.b())].iter().all(|(a, b)| a.abs_diff(*b) <= 2), "{line:?} is drawn as {c:?}");
        }
        let [r, g, b] = shift(Color32::from_rgb(255, 0, 0));
        assert!(r > g && r > b, "red stays red: {r} {g} {b}");
        let [r, g, b] = shift(Color32::from_rgb(0, 60, 255));
        assert!(b > r && b > g, "blue stays blue: {r} {g} {b}");
        for line in [Color32::from_rgb(255, 0, 0), Color32::from_rgb(0, 60, 255), Color32::WHITE, Color32::BLACK] {
            let (full, faint) = (grid_veil(line, bg), grid_veil(line.gamma_multiply(0.4), bg));
            assert!(full.a() <= 128, "clips show through {line:?}");
            assert!(faint.a() < full.a(), "the opacity of the pick counts for {line:?}");
        }
    }
}

/// AppKit may keep the mouse-up of a press that became a window move. The framework, installed as the app installs it,
/// asks the system which buttons are down and ends the press in the next frame. `install_headless` asks nobody.
#[cfg(target_os = "macos")]
#[test]
fn a_press_on_the_status_bar_ends_without_a_mouse_up() {
    let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
    let setup = |ctx: &egui::Context| crate::framework::install(ctx, false).unwrap();
    let mut h = Harness::builder().with_size(vec2(1400.0, 900.0)).with_context_setup(setup).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(&ui.ctx().clone());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(4);
    let bar = pos2(400.0, 900.0 - 11.0);
    let press = egui::Event::PointerButton { pos: bar, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE };
    let mut held = Vec::new();
    // The pointer comes, presses and moves on: no release is ever sent.
    for event in [egui::Event::PointerMoved(bar), press, egui::Event::PointerMoved(bar + vec2(1.0, 0.0))] {
        let (ctx, mut raw) = (h.ctx.clone(), std::mem::take(h.input_mut()));
        raw.events.push(event);
        h.state_mut().raw_input_hook(&ctx, &mut raw);
        h.state_mut().before_input(&ctx, &raw);
        *h.input_mut() = raw;
        h.step();
        held.push(ctx.input(|i| i.pointer.primary_down()));
    }
    assert_eq!(held, [false, true, false], "the button is down for the frame of the press only");
}

/// A demo clip cut in two where both halves have audio past the cut, and the foot of the boundary between them.
fn cut_clip() -> (Harness<'static, SoundApp>, TrackId, Clip, Clip, Pos2) {
    let mut h = smart_demo();
    let tl = timeline(&h);
    let (clip, lane) = clip_on_screen(&h, |xs, xe| xs > tl.min.x + 30.0 && xe < tl.max.x - 100.0 && xe - xs > 160.0);
    let track = h.state().engine.session().find_clip(clip.id).unwrap().0;
    let cut = clip.start + clip.length / 2;
    h.state_mut().engine.execute("edit.separate", &json!({"tracks": [track.0], "at": cut})).unwrap();
    h.step();
    let s = h.state().engine.session();
    let clips = s.track(track).unwrap().clips();
    let a = clips.iter().find(|c| c.end() == cut).unwrap().clone();
    let b = clips.iter().find(|c| c.start == cut).unwrap().clone();
    let foot = pos2(x_of(s, tl, cut), lane.max.y - 3.0);
    (h, track, a, b, foot)
}

fn crossfade_pointer(h: &Harness<SoundApp>) -> bool {
    let crossing = |at: Pos2, points: &[Pos2; 2]| points[0].lerp(points[1], 0.5).distance(at) < 0.01;
    let at = h.input().events.iter().rev().find_map(|e| if let egui::Event::PointerMoved(p) = e { Some(*p) } else { None });
    let at = at.or_else(|| h.ctx.input(|i| i.pointer.hover_pos())).unwrap();
    h.output().platform_output.cursor_icon == egui::CursorIcon::None
        && h.output().shapes.iter().any(|s| matches!(&s.shape, Shape::LineSegment { points, .. } if crossing(at, points)))
}

#[test]
fn the_smart_tool_pulls_a_crossfade_out_of_the_foot_of_a_boundary() {
    // From either side of the boundary, and pulled either way.
    for (press, pull) in [(0.0, 30.0), (-3.0, -30.0), (3.0, 30.0)] {
        let (mut h, track, a, b, foot) = cut_clip();
        let before = h.state().engine.session().clone();
        let undo = h.state().engine.undo_history().len();
        let from = foot + vec2(press, 0.0);
        h.hover_at(from);
        h.step();
        assert!(crossfade_pointer(&h), "the pointer shows the crossfade");
        let to = foot + vec2(pull, 0.0);
        h.drag_at(from);
        h.hover_at(to);
        h.run_steps(2);
        assert!(matches!(h.state().gesture, Some(Gesture::Crossfade { .. })), "{:?}", h.state().gesture);
        assert_eq!(h.state().engine.session(), &before, "nothing changes before the release");
        let at = sample_at(&before, timeline(&h), to.x);
        let shown = super::drag::crossfade_drag_span(&before, track, (a.id, b.id), at).unwrap();
        fade_shot(&mut h, &format!("crossfade{pull}-preview"));
        h.drop_at(to);
        h.step();
        fade_shot(&mut h, &format!("crossfade{pull}-released"));
        let s = h.state().engine.session();
        let (a2, b2) = (s.find_clip(a.id).unwrap().1, s.find_clip(b.id).unwrap().1);
        assert_eq!(Range::new(b2.start, a2.end()), shown, "the release makes what the drag showed");
        assert_eq!((shown.start, shown.end), (2 * a.end() - shown.end, shown.end), "as far on both sides");
        let len = shown.end - shown.start;
        assert!(len > 0);
        assert_eq!((a2.fade_out.len, b2.fade_in.len), (len, len));
        assert_eq!((a2.start, b2.end(), a2.fade_in, b2.fade_out), (a.start, b.end(), a.fade_in, b.fade_out));
        assert_eq!(h.state().engine.undo_history().len(), undo + 1);
        assert!(h.state_mut().engine.undo());
        assert_eq!(h.state().engine.session().track(track), before.track(track));
    }
}

#[test]
fn only_the_foot_of_a_boundary_crossfades() {
    let (mut h, track, a, b, foot) = cut_clip();
    let lane = h.state().engine.session().track(track).unwrap().clone();
    let row = h.state().edit_layout.rows.iter().find(|(i, _)| *i == track.0).map(|(_, r)| rect(*r)).unwrap();
    let lane = lane_rect(h.state().engine.session(), &lane, row, timeline(&h));
    // Higher up the edge still trims, and so does the foot of an edge with no clip beside it.
    let outer = x_of(h.state().engine.session(), timeline(&h), b.end()) - 2.0;
    let mut places = vec![pos2(foot.x + 2.0, lane.center().y), pos2(foot.x + 2.0, lane.min.y + lane.height() * 0.75)];
    if !h.state().engine.session().track(track).unwrap().clips().iter().any(|c| c.start == b.end()) {
        places.push(pos2(outer, foot.y));
    }
    for at in places {
        h.hover_at(at);
        h.step();
        assert!(!crossfade_pointer(&h));
        h.drag_at(at);
        h.hover_at(at - vec2(20.0, 0.0));
        h.step();
        assert!(matches!(h.state().gesture, Some(Gesture::TrimStart { .. } | Gesture::TrimEnd { .. })), "{:?}", h.state().gesture);
        h.key_press(egui::Key::Escape);
        h.drop_at(at);
        h.step();
    }
    assert_eq!(h.state().engine.session().find_clip(a.id).unwrap().1.length, a.length);
    // The Trim tool trims there too.
    h.state_mut().engine.execute("edit.tool", &json!({"tool": "trim"})).unwrap();
    h.hover_at(foot);
    h.step();
    assert!(!crossfade_pointer(&h));
}

/// As the trim edges there: an edit-locked clip stays as it is, a time-locked one can be trimmed, so crossfaded too.
#[test]
fn an_edit_locked_clip_is_not_crossfaded() {
    for (first, edit, offered) in [(true, true, false), (false, true, false), (true, false, true), (false, false, true)] {
        // Locked before the press, or while the drag is held.
        for held in [false, true] {
            let (mut h, _, a, b, foot) = cut_clip();
            let id = if first { a.id } else { b.id };
            let lock = |h: &mut Harness<'static, SoundApp>| {
                let c = h.state_mut().engine.session_mut().find_clip_mut(id).unwrap();
                if edit { c.edit_locked = true } else { c.time_locked = true }
            };
            if !held {
                lock(&mut h);
            }
            h.hover_at(foot);
            h.step();
            assert_eq!(crossfade_pointer(&h), offered || held);
            h.drag_at(foot);
            h.hover_at(foot + vec2(30.0, 0.0));
            h.run_steps(2);
            if held {
                lock(&mut h);
                h.step();
            }
            let locked = h.state().engine.session().find_clip(id).unwrap().1.clone();
            h.drop_at(foot + vec2(30.0, 0.0));
            h.step();
            // The clip beside a locked one still trims from there: it is the locked one that stays, and no fades come.
            let s = h.state().engine.session();
            let fades = s.find_clip(a.id).unwrap().1.fade_out.len + s.find_clip(b.id).unwrap().1.fade_in.len;
            assert_eq!(fades > 0, offered, "first {first}, edit lock {edit}, held {held}");
            assert_eq!(*s.find_clip(id).unwrap().1 != locked, offered, "first {first}, edit lock {edit}, held {held}");
        }
    }
}

/// Spot mode asks for the exact place of an edge first, also at the foot of a boundary.
#[test]
fn spot_mode_keeps_its_dialog_at_the_foot_of_a_boundary() {
    let (mut h, track, _, _, foot) = cut_clip();
    h.state_mut().engine.execute("edit.mode", &json!({"mode": "spot"})).unwrap();
    let before = h.state().engine.session().track(track).cloned();
    h.hover_at(foot);
    h.step();
    assert!(!crossfade_pointer(&h));
    h.drag_at(foot);
    h.hover_at(foot + vec2(30.0, 0.0));
    h.run_steps(2);
    assert!(matches!(h.state().gesture, Some(Gesture::TrimStart { .. } | Gesture::TrimEnd { .. })), "{:?}", h.state().gesture);
    h.drop_at(foot + vec2(30.0, 0.0));
    h.step();
    assert!(matches!(h.state().dialogs.open, Some(Dialog::Spot(_))));
    assert_eq!(h.state().engine.session().track(track).cloned(), before);
}

/// Where neither file goes on past the boundary, the pointer says so already before the drag.
#[test]
fn a_boundary_without_audio_past_it_says_it_cannot_be_crossfaded() {
    let (mut h, track, a, b, foot) = cut_clip();
    let source = soundcraft_model::SourceId(9_999);
    let rate = a.length as usize;
    let audio = craft_audio::AudioBuffer { sample_rate: 48_000, channels: vec![vec![0.1; rate]] };
    let s = h.state_mut().engine.session_mut();
    s.pool.insert(source, std::sync::Arc::new(soundcraft_model::SourceAudio::new(audio)));
    let mut whole = s.sources.iter().find(|x| Some(x.id) == a.source()).unwrap().clone();
    (whole.id, whole.frames) = (source, rate as _);
    s.sources.push(whole);
    for (id, start) in [(a.id, a.start), (b.id, b.start)] {
        let length = if id == a.id { a.length } else { b.length.min(a.length) };
        *s.find_clip_mut(id).unwrap() = Clip::audio(id, "Whole", source, 0, start, length);
    }
    h.hover_at(foot);
    h.step();
    assert!(!crossfade_pointer(&h));
    assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::NotAllowed);
    let before = h.state().engine.session().track(track).cloned();
    drag(&mut h, foot, foot + vec2(30.0, 0.0));
    assert_eq!(h.state().engine.session().track(track).cloned(), before);
}

#[test]
fn a_pulled_crossfade_keeps_clear_of_other_fades_and_clips() {
    let (h, track, a, b, _) = cut_clip();
    let mut t = h.state().engine.session().track(track).unwrap().clone();
    let cut = a.end();
    let far = cut + a.length + b.length;
    let fade = |len| soundcraft_model::Fade { len, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
    let clips = &mut t.playlist_mut().unwrap().clips;
    clips.retain(|c| c.id == a.id || c.id == b.id);
    clips.iter_mut().find(|c| c.id == a.id).unwrap().fade_in = fade(1000);
    clips.iter_mut().find(|c| c.id == b.id).unwrap().fade_out = fade(2000);
    let ids = (a.id, b.id);
    assert_eq!(super::drag::crossfade_drag_range(&t, ids, far), Some(Range::new(a.start + 1000, b.end() - 2000)));
    assert_eq!(super::drag::crossfade_drag_range(&t, ids, cut), None, "not pulled");
    // A clip crossfaded into the first one reaches further in than its fade.
    let mut z = a.clone();
    z.id = ClipId(9_999_999);
    z.start = a.start - a.length + 3000;
    t.playlist_mut().unwrap().clips.insert(0, z);
    assert_eq!(super::drag::crossfade_drag_range(&t, ids, far), Some(Range::new(a.start + 3000, b.end() - 2000)));
    // One inside the first comes between the two, and Create Fades would not see them as neighbours.
    let mut inside = a.clone();
    (inside.id, inside.start, inside.length) = (ClipId(9_999_998), a.start + 10, a.length / 2);
    t.playlist_mut().unwrap().clips.insert(1, inside);
    assert_eq!(super::drag::crossfade_drag_range(&t, ids, far), None);
}

/// A fade over a whole clip leaves a crossfade no room: the edge trims there, and the pointer says so.
#[test]
fn a_boundary_with_no_room_for_a_crossfade_trims() {
    for first in [true, false] {
        let (mut h, _, a, b, foot) = cut_clip();
        let c = h.state_mut().engine.session_mut().find_clip_mut(if first { a.id } else { b.id }).unwrap();
        let whole = soundcraft_model::Fade { len: c.length, shape: soundcraft_model::FadeShape::Linear, curvature: 0.0 };
        if first {
            c.fade_in = whole
        } else {
            c.fade_out = whole
        }
        h.hover_at(foot);
        h.step();
        assert_eq!(h.output().platform_output.cursor_icon, egui::CursorIcon::ResizeEast);
        h.drag_at(foot);
        h.hover_at(foot + vec2(30.0, 0.0));
        h.run_steps(2);
        assert!(matches!(h.state().gesture, Some(Gesture::TrimStart { .. } | Gesture::TrimEnd { .. })), "{:?}", h.state().gesture);
        h.drop_at(foot);
        h.step();
    }
}

/// A key ruler with an F# minor change 200 px and a D major change 400 px into the view.
fn harness_with_keys() -> (Harness<'static, SoundApp>, [i64; 2]) {
    let mut h = harness_with_ruler("key", &[("edit.mode", json!({"mode": "slip"}))]);
    let at = [200.0, 400.0].map(|dx| sample_at(h.state().engine.session(), timeline(&h), ruler_point(&h, dx).x));
    for (at, key) in at.iter().zip(["F# minor", "D major"]) {
        h.state_mut().run("event.add_key_change", json!({"at": at, "key": key})).unwrap();
    }
    h.run_steps(30);
    (h, at)
}

fn keys(h: &Harness<SoundApp>) -> Vec<(i64, String)> {
    h.state().engine.session().key_signatures.clone()
}

/// The control of the key named `key` on the key ruler.
fn key_control<'a>(h: &'a Harness<'static, SoundApp>, key: &'a str) -> egui_kittest::Node<'a> {
    h.get_by(move |n| n.role() == egui::accesskit::Role::Button && n.label().is_some_and(|l| l.starts_with(&format!("{key} starts at"))))
}

#[test]
fn dragging_a_key_change_moves_it_and_escape_or_undo_ends_the_drag() {
    let (mut h, [first, second]) = harness_with_keys();
    let before = keys(&h);
    let (from, to) = (ruler_point(&h, 210.0), ruler_point(&h, 310.0));
    let moved = first + sample_at(h.state().engine.session(), timeline(&h), to.x) - sample_at(h.state().engine.session(), timeline(&h), from.x);

    for end in ["edit.undo", "escape"] {
        h.hover_at(from);
        h.drag_at(from);
        h.hover_at(to);
        h.step();
        if end == "escape" {
            h.key_press(egui::Key::Escape);
        } else {
            // The step taken back is one of its own, so the keys stay as they were.
            h.state_mut().run("markers.add", json!({"name": "Undone", "at": 5})).unwrap();
            h.state_mut().run(end, json!({})).unwrap();
        }
        h.step();
        h.drop_at(to);
        h.run_steps(30);
        assert_eq!(keys(&h), before, "{end} ends the drag");
    }

    drag(&mut h, from, to);
    assert_eq!(keys(&h), [(moved, "F# minor".to_owned()), (second, "D major".to_owned())]);
    h.state_mut().run("edit.undo", json!({})).unwrap();
    assert_eq!(keys(&h), before, "a drag is one undo step");
}

#[test]
fn a_double_click_edits_the_key_under_it_or_adds_one_on_the_grid() {
    let (mut h, [first, _]) = harness_with_keys();
    h.state_mut().run("edit.mode", json!({"mode": "grid"})).unwrap();
    let empty = ruler_point(&h, 310.0);
    let snapped = super::input::snap(h.state().engine.session(), sample_at(h.state().engine.session(), timeline(&h), empty.x));
    // The key a session starts in is on the ruler too, and stays there once there are changes.
    let start = ruler_point(&h, 10.0);
    for (p, at, key) in [(ruler_point(&h, 210.0), first, "F# minor"), (empty, snapped, "F# minor"), (start, 0, "C major")] {
        h.run_steps(60);
        click(&mut h, p);
        assert!(h.state().dialogs.open.is_none(), "one click opens nothing");
        click(&mut h, p);
        let Some(Dialog::KeyChange { at: opened, key: filled, .. }) = &h.state().dialogs.open else { panic!("no Key Change dialog for {key}") };
        assert_eq!((*opened, filled.to_string().as_str()), (at, key));
        h.state_mut().dialogs.open = None;
    }
}

/// The menu is for the key the button came up on, also when the pointer is over another one by the end of the frame.
#[test]
fn a_right_click_opens_the_menu_of_the_key_it_was_released_on() {
    let (mut h, [first, second]) = harness_with_keys();
    let (on, past) = (ruler_point(&h, 210.0), ruler_point(&h, 410.0));
    let button = |pressed| egui::Event::PointerButton { pos: on, button: egui::PointerButton::Secondary, pressed, modifiers: egui::Modifiers::NONE };
    h.hover_at(on);
    h.run_steps(2);
    h.event(button(true));
    h.run_steps(1);
    h.input_mut().events.extend([button(false), egui::Event::PointerMoved(past)]);
    h.run_steps(3);
    h.get_by_label("Delete").click();
    h.run_steps(3);
    assert_eq!(keys(&h), [(second, "D major".to_owned())], "the key at {first} goes");
}

/// The dialog's key and position belong to the session it was opened in.
#[test]
fn another_session_closes_the_key_change_dialog() {
    let (mut h, [first, _]) = harness_with_keys();
    let app = h.state_mut();
    app.dialogs.open_key_change(&app.engine, first);
    h.run_steps(2);
    h.state_mut().run("session.new", json!({"replace": true})).unwrap();
    h.run_steps(3);
    assert!(!matches!(h.state().dialogs.open, Some(Dialog::KeyChange { .. })));
}

#[test]
fn alt_click_deletes_a_key_change_but_not_the_key_the_session_starts_in() {
    let (mut h, [_, second]) = harness_with_keys();
    let (change, start) = (ruler_point(&h, 210.0), ruler_point(&h, 10.0));
    click_with(&mut h, change, egui::Modifiers::ALT);
    assert_eq!(keys(&h), [(second, "D major".to_owned())]);
    h.run_steps(60);
    let undo = h.state().engine.can_undo();
    click_with(&mut h, start, egui::Modifiers::ALT);
    assert_eq!((keys(&h).len(), h.state().engine.can_undo()), (1, undo));
    key_control(&h, "C major");
}

#[test]
fn the_keyboard_edits_moves_and_deletes_a_key_change() {
    let (mut h, [first, second]) = harness_with_keys();
    key_control(&h, "F# minor").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert!(matches!(h.state().dialogs.open, Some(Dialog::KeyChange { at, .. }) if at == first), "Enter edits the key");
    h.key_press(egui::Key::Escape);
    h.run_steps(3);
    assert!(key_control(&h, "F# minor").is_focused(), "closing the dialog gives the focus back");

    let to = (first + second) / 2;
    h.state_mut().run("edit.select", json!({"start": to})).unwrap();
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(3);
    h.get_by_label("Move to Insertion Point").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(keys(&h)[0], (to, "F# minor".to_owned()));
    assert!(key_control(&h, "F# minor").is_focused(), "the focus goes with the moved change");

    let clips = h.state().engine.session().all_clips().count();
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert_eq!(keys(&h), [(second, "D major".to_owned())]);
    assert_eq!(h.state().engine.session().all_clips().count(), clips, "Delete on a key leaves the clips alone");
    assert!(key_control(&h, "D major").is_focused(), "the focus goes to the neighbour");
}

/// The key in force is on the ruler wherever the view is.
#[test]
fn the_key_in_force_shows_with_the_start_scrolled_away() {
    let mut h = harness_with_ruler("key", &[]);
    let far = sample_at(h.state().engine.session(), timeline(&h), ruler_point(&h, 300.0).x);
    h.state_mut().run("view.scroll", json!({"to": far})).unwrap();
    h.run_steps(5);
    key_control(&h, "C major");
    h.state_mut().run("event.add_key_change", json!({"at": 1000, "key": "F# minor"})).unwrap();
    h.run_steps(5);
    key_control(&h, "F# minor");
    // Its name stands for a change out of sight, so dragging the name moves nothing.
    let before = keys(&h);
    let (from, to) = (ruler_point(&h, 10.0), ruler_point(&h, 200.0));
    drag(&mut h, from, to);
    assert_eq!(keys(&h), before);
}

/// Shift+Tab from the first key goes to the + and the ruler selector beside the ruler's name, then back to the session view,
/// never to the bare ruler: Space plays there.
#[test]
fn tab_stops_only_at_the_keys_of_the_key_ruler() {
    let (mut h, _) = harness_with_keys();
    key_control(&h, "C major").focus();
    h.run_steps(2);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
    h.run_steps(3);
    for key in ["Add Key Change", "Rulers"] {
        assert!(h.get_by_label(key).is_focused(), "{key}");
        h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::Tab);
        h.run_steps(3);
    }
    h.key_press(egui::Key::Space);
    h.run_steps(3);
    assert!(h.state().engine.transport.playing);
}

/// A key change lands where the button came up, also when the pointer moved on in the same input. One that another
/// change replaced while it was held stays.
#[test]
fn a_dragged_key_change_lands_at_the_release_and_only_if_it_is_still_there() {
    for replaced in [false, true] {
        let (mut h, [first, _]) = harness_with_keys();
        let (from, to, past) = (ruler_point(&h, 210.0), ruler_point(&h, 310.0), ruler_point(&h, 380.0));
        let at = |h: &Harness<SoundApp>, x: f32| sample_at(h.state().engine.session(), timeline(h), x);
        let landed = first + at(&h, to.x) - at(&h, from.x);
        h.hover_at(from);
        h.drag_at(from);
        h.hover_at(to);
        h.step();
        if replaced {
            h.state_mut().run("event.key_change_edit", json!({"at": first, "key": "E major"})).unwrap();
            h.step();
        }
        for event in [
            egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE },
            egui::Event::PointerMoved(past),
        ] {
            h.event(event);
        }
        h.run_steps(5);
        let expected = if replaced { (first, "E major".to_owned()) } else { (landed, "F# minor".to_owned()) };
        assert_eq!(keys(&h)[0], expected);
    }
}

/// Moving a change out of view by keyboard leaves the focus on a key that is still shown.
#[test]
fn moving_a_key_change_out_of_view_keeps_the_focus_on_the_ruler() {
    let (mut h, _) = harness_with_keys();
    key_control(&h, "F# minor").focus();
    h.run_steps(2);
    let far = sample_at(h.state().engine.session(), timeline(&h), timeline(&h).max.x) * 2;
    h.state_mut().engine.session_mut().edit.selection = soundcraft_time::Range::new(far, far);
    h.key_press_modifiers(egui::Modifiers::SHIFT, egui::Key::F10);
    h.run_steps(3);
    h.get_by_label("Move to Insertion Point").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Enter);
    h.run_steps(3);
    assert_eq!(keys(&h)[1], (far, "F# minor".to_owned()));
    assert!(key_control(&h, "D major").is_focused());
}

/// A session file may list its key changes in any order.
#[test]
fn key_changes_out_of_order_are_shown_and_read_in_time_order() {
    let (mut h, [first, second]) = harness_with_keys();
    h.state_mut().engine.session_mut().key_signatures.reverse();
    h.run_steps(5);
    assert_eq!(super::key_at(h.state().engine.session(), second).to_string(), "D major");
    assert_eq!(super::key_at(h.state().engine.session(), first).to_string(), "F# minor");
    key_control(&h, "F# minor");
    assert!(h.query_by(|n| n.label().is_some_and(|l| l.starts_with("C major starts at"))).is_some());
}

/// The dialog of a change that was moved away meanwhile does not add another.
#[test]
fn the_dialog_of_a_key_change_that_is_gone_adds_none() {
    let (mut h, [first, second]) = harness_with_keys();
    let app = h.state_mut();
    app.dialogs.open_key_change(&app.engine, first);
    h.run_steps(3);
    let to = (first + second) / 2;
    h.state_mut().run("event.key_change_edit", json!({"at": first, "to": to})).unwrap();
    let before = keys(&h);
    h.get_by_role_and_label(egui::accesskit::Role::Button, "OK").click();
    h.run_steps(3);
    assert_eq!(keys(&h), before);
}

/// Far from the start only the key in force shows. Deleting it by keyboard goes on with the key that takes its place, so
/// a second Delete takes that one and not the selected clips.
#[test]
fn a_second_delete_far_from_the_start_takes_the_next_key_and_no_clips() {
    let (mut h, [first, _]) = harness_with_keys();
    let far = sample_at(h.state().engine.session(), timeline(&h), ruler_point(&h, 600.0).x);
    h.state_mut().run("view.scroll", json!({"to": far})).unwrap();
    h.state_mut().run("edit.select_all", json!({})).unwrap();
    h.run_steps(5);
    let clips = h.state().engine.session().all_clips().count();
    key_control(&h, "D major").focus();
    h.run_steps(2);
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert_eq!(keys(&h), [(first, "F# minor".to_owned())]);
    let focused = key_control(&h, "F# minor").is_focused();
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    let left = h.state().engine.session().all_clips().count();
    assert!(focused && left == clips && keys(&h).is_empty(), "focus on F# minor: {focused}; clips {clips} -> {left}; keys {:?}", keys(&h));
}

/// A session file can hold two changes at one place. Far from the start, deleting the one shown leaves the other there,
/// with the focus, so a second Delete takes that one and not the selected clips.
#[test]
fn a_second_delete_where_a_file_holds_two_keys_takes_the_other_and_no_clips() {
    let (mut h, [first, _]) = harness_with_keys();
    h.state_mut().engine.session_mut().key_signatures = vec![(first, "F# minor".to_owned()), (first, "D major".to_owned())];
    let far = sample_at(h.state().engine.session(), timeline(&h), ruler_point(&h, 600.0).x);
    h.state_mut().run("view.scroll", json!({"to": far})).unwrap();
    h.state_mut().run("edit.select_all", json!({})).unwrap();
    h.run_steps(5);
    let clips = h.state().engine.session().all_clips().count();
    key_control(&h, "D major").focus();
    h.run_steps(2);
    for left in [1, 0] {
        h.key_press(egui::Key::Delete);
        h.run_steps(3);
        assert_eq!((keys(&h).len(), h.state().engine.session().all_clips().count()), (left, clips));
    }
}

/// A focused key that goes away (here removed by a script) hands its focus to the nearest key in view, so the next
/// Delete takes that key and not the selected clips.
#[test]
fn a_focused_key_that_goes_away_hands_its_focus_on() {
    let (mut h, [first, second]) = harness_with_keys();
    h.state_mut().run("edit.select_all", json!({})).unwrap();
    h.run_steps(3);
    let clips = h.state().engine.session().all_clips().count();
    key_control(&h, "D major").focus();
    h.run_steps(3);
    h.state_mut().run("event.key_change_remove", json!({"at": second})).unwrap();
    h.run_steps(5);
    assert!(key_control(&h, "F# minor").is_focused(), "the focus goes to the nearest key");
    h.key_press(egui::Key::Delete);
    h.run_steps(3);
    assert_eq!(h.state().engine.session().all_clips().count(), clips, "Delete leaves the clips alone");
    assert!(keys(&h).iter().all(|(at, _)| *at != first), "it took the key that had the focus");
}

/// The empty session's hint is announced when it comes up, once, and again when the session is empty again.
#[test]
fn the_empty_session_hint_is_announced_once_each_time_it_comes_up() {
    const TITLE: &str = "This session is empty";
    let mut h = harness_with(soundcraft_engine::Engine::default());
    // How often the title was announced over `frames` frames: every announcement a frame makes, repeats included. The
    // status node is not looked at: it carries an announcement for several frames.
    let heard = |h: &mut Harness<SoundApp>, frames: usize| {
        let mut said = 0;
        for _ in 0..frames {
            h.run_steps(1);
            said += craft_ui::runtime::frame::take_output(&h.ctx).announcements.iter().filter(|text| *text == TITLE).count();
        }
        said
    };
    // The first frames can have passed while the harness was built, so the hint is brought up here.
    h.state_mut().run("track.new", serde_json::json!({})).unwrap();
    heard(&mut h, 60);
    for _ in 0..2 {
        h.state_mut().run("edit.undo", serde_json::json!({})).unwrap();
        assert_eq!(heard(&mut h, 60), 1, "said once when it comes up, not again while it stays");
        h.state_mut().run("edit.redo", serde_json::json!({})).unwrap();
        assert_eq!(heard(&mut h, 60), 0, "nothing to say with a track there");
    }
    h.state_mut().run("edit.undo", serde_json::json!({})).unwrap();
    assert_eq!(heard(&mut h, 60), 1, "empty again");
    h.state_mut().ui.window = crate::MainWindow::Mix;
    assert_eq!(heard(&mut h, 60), 0, "the Mix window has no hint");
    h.state_mut().ui.window = crate::MainWindow::Edit;
    assert_eq!(heard(&mut h, 60), 1, "back in the Edit window, it comes up again");
}

/// Vertical MIDI zoom in the Edit window spreads notes vertically around the clip's pitch midpoint
/// and resets cleanly back to the default layout.
#[test]
fn midi_zoom_scales_notes_vertically_in_the_edit_window() {
    let mut h = harness(1);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let clip_start = sample_at(s, tl, tl.min.x + 50.0);
    let base = s.tempo.samples_to_ticks(clip_start, s.sample_rate);
    let at0 = sample_at(s, tl, tl.min.x + 120.0);
    let at1 = sample_at(s, tl, tl.min.x + 220.0);
    let t0 = s.tempo.samples_to_ticks(at0, s.sample_rate) - base;
    let t1 = s.tempo.samples_to_ticks(at1, s.sample_rate) - base;
    let x0 = x_of(s, tl, s.tempo.tick_to_samples(base + t0, s.sample_rate));
    let x1 = x_of(s, tl, s.tempo.tick_to_samples(base + t1, s.sample_rate));
    let s = h.state_mut().engine.session_mut();
    let mut seq = soundcraft_midi::Sequence::default();
    seq.notes.push(soundcraft_midi::Note { pitch: 59, velocity: 100, release_velocity: 64, channel: 0, start: t0, length: 40 });
    seq.notes.push(soundcraft_midi::Note { pitch: 61, velocity: 100, release_velocity: 64, channel: 0, start: t1, length: 40 });
    let clip = Clip::midi(s.new_clip_id(), "Notes", clip_start, 480_000, seq);
    let track = s.tracks[0].id;
    s.track_mut(track).and_then(Track::playlist_mut).unwrap().clips.push(clip);
    h.run_steps(3);

    let note_rect = |h: &Harness<SoundApp>, x: f32| {
        h.output()
            .shapes
            .iter()
            .rev()
            .find_map(|c| match &c.shape {
                Shape::Rect(r)
                    if r.fill.a() > 0
                        && r.rect.height() <= 13.0
                        && r.rect.width() < 60.0
                        && r.rect.min.x <= x + 1.0
                        && r.rect.max.x >= x + 1.0
                        && r.rect.min.y >= tl.min.y =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("MIDI note rect drawn")
    };

    let (r0_base, r1_base) = (note_rect(&h, x0), note_rect(&h, x1));
    let span_base = (r0_base.center().y - r1_base.center().y).abs();

    h.state_mut().engine.execute("view.midi_zoom", &json!({"factor": 2.0})).unwrap();
    h.run_steps(3);
    let (r0_zoom, r1_zoom) = (note_rect(&h, x0), note_rect(&h, x1));
    let span_zoom = (r0_zoom.center().y - r1_zoom.center().y).abs();
    assert!(span_zoom > span_base + 1.0, "zoomed span {span_zoom} should exceed base span {span_base}");
    assert!(r0_zoom.height() >= r0_base.height(), "note height should not shrink when zooming in");

    h.state_mut().engine.execute("view.midi_zoom", &json!({"value": 1.0})).unwrap();
    h.run_steps(3);
    let (r0_reset, r1_reset) = (note_rect(&h, x0), note_rect(&h, x1));
    assert!((r0_reset.center().y - r0_base.center().y).abs() < 0.1);
    assert!((r1_reset.center().y - r1_base.center().y).abs() < 0.1);
}

/// A note at pitch 0 keeps symmetric lower padding so zooming in leaves it centered and visible.
#[test]
fn midi_zoom_keeps_pitch_zero_centered_when_zoomed_in() {
    let mut h = harness(1);
    let (s, tl) = (h.state().engine.session(), timeline(&h));
    let clip_start = sample_at(s, tl, tl.min.x + 50.0);
    let base = s.tempo.samples_to_ticks(clip_start, s.sample_rate);
    let at = sample_at(s, tl, tl.min.x + 120.0);
    let t0 = s.tempo.samples_to_ticks(at, s.sample_rate) - base;
    let x0 = x_of(s, tl, s.tempo.tick_to_samples(base + t0, s.sample_rate));
    let s = h.state_mut().engine.session_mut();
    let mut seq = soundcraft_midi::Sequence::default();
    seq.notes.push(soundcraft_midi::Note { pitch: 0, velocity: 100, release_velocity: 64, channel: 0, start: t0, length: 40 });
    let clip = Clip::midi(s.new_clip_id(), "Low", clip_start, 480_000, seq);
    let track = s.tracks[0].id;
    s.track_mut(track).and_then(Track::playlist_mut).unwrap().clips.push(clip);
    h.run_steps(3);

    let note_rect = |h: &Harness<SoundApp>, x: f32| {
        h.output()
            .shapes
            .iter()
            .rev()
            .find_map(|c| match &c.shape {
                Shape::Rect(r)
                    if r.fill.a() > 0
                        && r.rect.height() <= 13.0
                        && r.rect.width() < 60.0
                        && r.rect.min.x <= x + 1.0
                        && r.rect.max.x >= x + 1.0
                        && r.rect.min.y >= tl.min.y =>
                {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("pitch-0 MIDI note rect drawn")
    };

    let base_rect = note_rect(&h, x0);
    h.state_mut().engine.execute("view.midi_zoom", &json!({"factor": 2.0})).unwrap();
    h.run_steps(3);
    let zoom_rect = note_rect(&h, x0);
    assert!(
        (zoom_rect.center().y - base_rect.center().y).abs() < 0.1,
        "pitch 0 should stay centered: {} -> {}",
        base_rect.center().y,
        zoom_rect.center().y
    );
}
