//! Interaction and optional offscreen evidence for the application's painted controls.

use egui::{Event, Key, Modifiers, PointerButton, Response, pos2, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use soundcraft_ui_egui::{Services, SoundApp, theme, widgets};

#[derive(Default)]
struct ButtonState {
    record: bool,
    selected: bool,
    disabled: bool,
    clicks: usize,
    response: Option<Response>,
}

impl ButtonState {
    fn label(&self) -> &'static str {
        if self.record { "Record enable" } else { "Loop playback" }
    }
}

fn button_frame(ctx: &egui::Context, state: &mut ButtonState, events: Vec<Event>) -> egui::FullOutput {
    let mut output = ctx.run_ui(egui::RawInput { events, ..Default::default() }, |ui| {
        let response = ui
            .add_enabled_ui(!state.disabled, |ui| {
                if state.record {
                    widgets::rec_toggle(ui, vec2(38.0, 28.0), state.selected, state.label())
                } else {
                    widgets::icon_button(ui, vec2(38.0, 28.0), "loop", state.selected, state.label())
                }
            })
            .inner;
        state.clicks += usize::from(response.clicked());
        state.response = Some(response);
    });
    output.textures_delta.clear();
    output
}

fn key(key: Key, pressed: bool) -> Event {
    Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }
}

fn pointer(pos: egui::Pos2, pressed: bool) -> Event {
    Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE }
}

#[test]
fn tool_and_record_buttons_preserve_distinct_selected_colors_and_caller_state() {
    for record in [false, true] {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut state = ButtonState { record, selected: true, ..Default::default() };
        button_frame(&ctx, &mut state, vec![]);
        let center = state.response.as_ref().unwrap().rect.center();
        let out = button_frame(&ctx, &mut state, vec![Event::PointerMoved(center), pointer(center, true)]);
        let expected = if record { theme::Tokens::current().rec } else { theme::Tokens::current().accent };
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r) if r.fill == expected)));
        if record {
            assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Circle(c) if c.fill == egui::Color32::WHITE)));
        }
        let update = out.platform_output.accesskit_update.unwrap();
        let node = &update.nodes.iter().find(|(_, n)| n.label() == Some(state.label())).unwrap().1;
        assert_eq!(node.role(), egui::accesskit::Role::Button);
        assert_eq!(node.toggled(), Some(egui::accesskit::Toggled::True));
        button_frame(&ctx, &mut state, vec![pointer(center, false)]);
        assert_eq!(state.clicks, 1);
        assert!(state.selected, "selection and record arming remain caller-owned");
    }
}

#[test]
fn tool_and_record_buttons_handle_keyboard_disabled_state_and_cancelled_clicks() {
    for record in [false, true] {
        for key_code in [Key::Enter, Key::Space] {
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let mut state = ButtonState { record, ..Default::default() };
            button_frame(&ctx, &mut state, vec![]);
            button_frame(&ctx, &mut state, vec![]);
            let response = state.response.clone().unwrap();
            ctx.memory_mut(|m| m.request_focus(response.id));
            // The frame is in the text's colour: a lit button is filled with the accent.
            for selected in [true, false] {
                state.selected = selected;
                let out = button_frame(&ctx, &mut state, vec![]);
                assert!(out.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(r)
                    if response.rect.contains_rect(r.rect) && r.stroke.width > 0.0 && r.stroke.color == theme::Tokens::current().text)));
            }
            button_frame(&ctx, &mut state, vec![key(key_code, true)]);
            button_frame(&ctx, &mut state, vec![key(key_code, false)]);
            assert_eq!(state.clicks, 1);
            let center = response.rect.center();
            button_frame(&ctx, &mut state, vec![Event::PointerMoved(center), pointer(center, true)]);
            button_frame(&ctx, &mut state, vec![Event::PointerMoved(pos2(300.0, 150.0))]);
            button_frame(&ctx, &mut state, vec![pointer(pos2(300.0, 150.0), false)]);
            assert_eq!(state.clicks, 1);
            state.disabled = true;
            button_frame(&ctx, &mut state, vec![Event::PointerMoved(center), pointer(center, true), key(key_code, true)]);
            let out = button_frame(&ctx, &mut state, vec![pointer(center, false), key(key_code, false)]);
            assert_eq!(state.clicks, 1);
            assert!(!state.response.as_ref().unwrap().enabled());
            assert!(out.platform_output.accesskit_update.unwrap().nodes.iter().any(|(_, n)| n.label() == Some(state.label()) && n.is_disabled()));
        }
    }
}

#[test]
fn toolbar_keyboard_activation_changes_tools_without_transport_or_marker_actions() {
    let app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h.get_by_label("Trim (F6)").click();
    h.run_steps(3);
    assert_eq!(h.state().engine.session().edit.tool, soundcraft_model::Tool::Trim);
    let markers = h.state().engine.session().markers.len();
    // The key is named for the OS the context reports, as the toolbar names it: under the test harness that is
    // not the OS the test was built for.
    let pencil = format!("Pencil ({})", soundcraft_ui_egui::shortcuts::display_shortcut("Cmd+6", h.ctx.os().is_mac()));
    // By role: the hint of a focused tool has the tool's name too.
    fn button<'t>(h: &'t Harness<'_, SoundApp>, label: &'t str) -> egui_kittest::Node<'t> {
        h.get_by_role_and_label(egui::accesskit::Role::Button, label)
    }
    for (label, tool, key) in
        [(pencil.as_str(), soundcraft_model::Tool::Pencil, Key::Enter), ("Grabber (F8)", soundcraft_model::Tool::Grabber, Key::Space)]
    {
        button(&h, label).focus();
        h.run_steps(2);
        assert!(button(&h, label).is_focused());
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(h.state().engine.session().edit.tool, tool);
        assert!(!h.state().engine.transport.playing);
        assert!(!h.state().engine.transport.recording);
        assert_eq!(h.state().engine.session().markers.len(), markers);
    }
}

/// Clicking record-enable arms the track; Enter and Space on the focused button toggle arming without starting
/// transport or recording.
#[test]
fn track_record_button_arms_the_track_without_starting_transport() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", serde_json::json!({"name": "Voice"})).unwrap();
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(5);
    h.get_by_label_contains("Record enable").click();
    h.run_steps(3);
    assert!(h.state().engine.session().tracks[0].mixer.record_arm);
    for (key, armed) in [(Key::Enter, false), (Key::Space, true)] {
        h.get_by_label_contains("Record enable").focus();
        h.run_steps(2);
        h.key_press(key);
        h.run_steps(3);
        assert_eq!(h.state().engine.session().tracks[0].mixer.record_arm, armed);
        assert!(!h.state().engine.transport.playing);
        assert!(!h.state().engine.transport.recording);
        assert!(h.state().engine.session().markers.is_empty());
    }
}

#[test]
fn shared_controls_visuals() {
    let Some(directory) = std::env::var_os("CRAFT_UI_SUITE_SHOTS").map(std::path::PathBuf::from) else { return };
    std::fs::create_dir_all(&directory).unwrap();
    for scale in [1.0, 2.0] {
        let app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        let mut h = Harness::builder()
            .with_context_setup(soundcraft_ui_egui::framework::install_headless)
            .with_size(vec2(1600.0, 1000.0))
            .with_pixels_per_point(scale)
            .wgpu()
            .build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(&ui.ctx().clone());
                    app.ui(ui);
                },
                app,
            );
        h.input_mut().max_texture_side = Some(8192);
        for (name, size) in [("normal", vec2(1600.0, 1000.0)), ("narrow", vec2(1000.0, 700.0))] {
            h.set_size(size);
            h.run_steps(6);
            h.render().unwrap().save(directory.join(format!("soundcraft-{name}-dark-{scale}x.png"))).unwrap();
        }
        let mut controls = Harness::builder().with_size(vec2(340.0, 150.0)).with_pixels_per_point(scale).wgpu().build_ui_state(
            |ui, rects: &mut Vec<egui::Rect>| {
                theme::apply(ui.ctx(), false);
                rects.clear();
                for enabled in [true, false] {
                    ui.add_enabled_ui(enabled, |ui| {
                        ui.horizontal(|ui| {
                            for selected in [false, true] {
                                rects.push(widgets::icon_button(ui, vec2(38.0, 28.0), "loop", selected, "Loop Playback").rect);
                                rects.push(widgets::icon_button(ui, vec2(36.0, 26.0), "trim", selected, "Trim").rect);
                                rects.push(widgets::rec_toggle(ui, vec2(30.0, 18.0), selected, "Record enable").rect);
                            }
                        });
                    });
                }
            },
            Vec::new(),
        );
        controls.run_steps(4);
        controls.render().unwrap().save(directory.join(format!("soundcraft-controls-dark-{scale}x.png"))).unwrap();
        for (name, index, pressed) in [("hover", 0, false), ("selected-hover", 3, false), ("disabled-hover", 6, false), ("pressed", 0, true)] {
            let center = controls.state()[index].center();
            controls.event(Event::PointerMoved(center));
            if pressed {
                controls.event(pointer(center, true));
            }
            controls.run_steps(2);
            controls.render().unwrap().save(directory.join(format!("soundcraft-controls-{name}-dark-{scale}x.png"))).unwrap();
        }
        controls.event(pointer(controls.state()[0].center(), false));
        controls.event(Event::PointerGone);
        controls.run_steps(2);
        controls.key_press(Key::Tab);
        controls.run_steps(2);
        controls.render().unwrap().save(directory.join(format!("soundcraft-controls-focus-dark-{scale}x.png"))).unwrap();
    }
}

/// Drags across `rect` and triggers Copy, returning the copied clipboard text if any.
fn drag_copy(h: &mut Harness<'_, SoundApp>, rect: egui::Rect) -> Option<String> {
    let start = pos2(rect.left() + 1.0, rect.center().y);
    let end = pos2(rect.right() - 1.0, rect.center().y);
    h.event(Event::PointerMoved(start));
    h.event(pointer(start, true));
    h.step();
    h.event(Event::PointerMoved(end));
    h.step();
    h.event(pointer(end, false));
    h.step();
    h.event(Event::Copy);
    h.step();
    h.output().platform_output.commands.iter().find_map(|c| match c {
        egui::OutputCommand::CopyText(text) => Some(text.clone()),
        _ => None,
    })
}

fn app_harness(app: SoundApp) -> Harness<'static, SoundApp> {
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(&ui.ctx().clone());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

#[test]
fn report_text_values_can_be_selected_and_copied() {
    use egui::accesskit::Role;
    use serde_json::json;
    use soundcraft_ui_egui::{dialogs::Dialog, menus};

    // Memory Locations: location, length and track.
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "VocalTrack"})).unwrap();
    let tid = app.engine.session().tracks[0].id.0;
    app.run("view.main_counter", json!({"format": "samples"})).unwrap();
    app.run("markers.add", json!({"name": "Chorus", "kind": "selection", "start": 48_000, "end": 144_000, "track": tid})).unwrap();
    app.run("ui.dock", json!({"operation": "open", "panel": "memory"})).unwrap();
    let mut h = app_harness(app);
    for expected in ["48000", "96000", "VocalTrack"] {
        let rect = h.get_all_by_role_and_label(Role::Label, expected).last().unwrap().rect();
        let copied = drag_copy(&mut h, rect);
        assert!(
            copied.as_deref().is_some_and(|t| !t.is_empty() && expected.contains(t)),
            "Memory Locations {expected:?} should copy, got {copied:?}"
        );
    }

    // Transport: counter, start, end, length and tempo/meter.
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({})).unwrap();
    app.run("view.main_counter", json!({"format": "samples"})).unwrap();
    app.run("view.transport_expanded", json!({"value": true})).unwrap();
    app.run("edit.select", json!({"start": 12_345, "end": 67_890})).unwrap();
    app.ui.show_transport = true;
    let mut h = app_harness(app);
    for expected in ["12345", "67890", "55545", "♩ = 120.00   4/4"] {
        let rect = h.get_all_by_role_and_label(Role::Label, expected).last().unwrap().rect();
        let copied = drag_copy(&mut h, rect);
        assert!(copied.as_deref().is_some_and(|t| !t.is_empty() && expected.contains(t)), "Transport {expected:?} should copy, got {copied:?}");
    }

    // Spot: read-only duration and original time stamp (move focus off the auto-selected Start text field first).
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    app.run("view.main_counter", json!({"format": "samples"})).unwrap();
    let clip = app.engine.session().track_by_name("Kick").unwrap().clips()[0].clone();
    let stamp_samples = app.engine.session().sample_rate.samples(3.0);
    let timecode_start = app.engine.session().timecode_start;
    if let soundcraft_model::ClipContent::Audio { source, .. } = &clip.content
        && let Some(src) = app.engine.session_mut().sources.iter_mut().find(|s| s.id == *source)
    {
        src.time_reference = (timecode_start + stamp_samples).max(0) as u64;
    }
    let expected_stamp = app.engine.session().format_position(stamp_samples + clip.source_offset(), soundcraft_time::TimeFormat::Timecode);
    let spot = soundcraft_ui_egui::dialogs::spot::Spot::clips(app.engine.session(), vec![clip.id], None, 0).unwrap();
    let expected_dur = clip.length.to_string();
    app.dialogs.open = Some(Dialog::Spot(spot));
    let mut h = app_harness(app);
    h.get_by_role_and_label(Role::Button, "Cancel").focus();
    h.run_steps(2);
    for expected in [expected_dur.as_str(), expected_stamp.as_str()] {
        let rect = h.get_all_by_role_and_label(Role::Label, expected).last().unwrap().rect();
        let copied = drag_copy(&mut h, rect);
        assert!(copied.as_deref().is_some_and(|t| !t.is_empty() && expected.contains(t)), "Spot {expected:?} should copy, got {copied:?}");
    }

    // Clip Gain: clip name.
    let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
    let (clip_id, clip_name) = {
        let c = &app.engine.session().track_by_name("Kick").unwrap().clips()[0];
        (c.id, c.name.clone())
    };
    app.dialogs.open = Some(Dialog::ClipGain { id: clip_id, pending_db: None, last_live_db: None, focus_slider: true });
    let mut h = app_harness(app);
    let rect = h.get_by_role_and_label(Role::Label, &clip_name).rect();
    let copied = drag_copy(&mut h, rect);
    assert!(copied.as_deref().is_some_and(|t| !t.is_empty() && clip_name.contains(t)), "Clip Gain {clip_name:?} should copy, got {copied:?}");

    // New Session template preview: track and bus names.
    let tmp = tempfile::tempdir().unwrap();
    let tpl = tmp.path().join("Band.scraft");
    let mut maker = soundcraft_engine::Engine::default();
    maker.execute("track.new", &json!({"name": "LeadSynth", "kind": "instrument"})).unwrap();
    maker.execute("setup.io", &json!({"action": "create_bus", "name": "ReverbBus"})).unwrap();
    maker.execute("session.save_template", &json!({"path": tpl.to_string_lossy()})).unwrap();
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.dialogs.template_dir = Some(tmp.path().to_path_buf());
    menus::invoke_menu(&mut app, "session.new", "File > New...");
    let mut h = app_harness(app);
    for _ in 0..80 {
        if h.query_by_label_contains("Band").is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.run_steps(2);
    }
    h.get_by_label_contains("Band").click();
    h.run_steps(4);
    for expected in ["LeadSynth", "Busses:"] {
        let rect = h.get_by_label_contains(expected).rect();
        let copied = drag_copy(&mut h, rect);
        assert!(copied.as_deref().is_some_and(|t| !t.is_empty()), "New Session preview {expected:?} should copy, got {copied:?}");
    }
}
