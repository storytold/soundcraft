use super::{Align2, Rect, Sense, SoundApp, Tokens, json, mono, pos2, vec2};

pub(super) fn transport_window(app: &mut SoundApp, ctx: &egui::Context) {
    // craft-ui's tool bar holds each row of buttons: the toolbar role and a name for assistive technology. It lies flat
    // on the window, and wraps so that a longer language hides no button.
    use craft_ui::bars::{Bar, BarKind};
    use craft_ui::contract::{PadEdges, ShowContainer as _};
    use craft_ui::style::SurfaceKind;
    let bar =
        |name: &'static str| Bar::new(crate::localization::text(name), BarKind::Tool).surface(SurfaceKind::Panel).pad_edges(PadEdges::Block).wrap();
    let mut open = app.ui.show_transport;
    if !open {
        return;
    }
    let t = Tokens::current();
    let shown = egui::Window::new(crate::localization::text("Transport"))
        .id(egui::Id::unique("Transport"))
        .open(&mut open)
        .resizable(false)
        .default_pos(pos2(400.0, 500.0))
        // The bars fill the window's width: room for the options on one line in English.
        .default_width(364.0)
        .show(ctx, |ui| {
            let flags = app.engine.session().edit.flags.clone();
            let expanded = flags.contains("view.transport.expanded");
            bar("Transport controls").show(ui, |ui, _| {
                for (icon, cmd) in [
                    ("rtz", "transport.rtz"),
                    ("rewind", "transport.rewind"),
                    ("stop", "transport.stop"),
                    ("play", "transport.play"),
                    ("ffwd", "transport.fast_forward"),
                    ("end", "transport.go_to_end"),
                    ("record", "transport.record"),
                ] {
                    let size = vec2(34.0, 26.0);
                    if cmd == "transport.play" {
                        let face = crate::toolbar::KeyFace { paint: crate::widgets::key_unfocused, off: crate::widgets::key_fill };
                        crate::toolbar::play_button(app, ui, size, face);
                        continue;
                    }
                    let mode = if cmd == "transport.record" { app.record_mode() } else { None };
                    // Loop Record shows a loop symbol on the Record button.
                    let icon = if mode.is_some() { "record_loop" } else { icon };
                    let resp = crate::widgets::icon_button(ui, size, icon, cmd == "transport.record" && app.engine.transport.recording, cmd);
                    let resp = crate::widgets::record_mode_hint(resp, mode);
                    if cmd == "transport.record"
                        && let Some(why) = app.record_hint()
                    {
                        egui::Tooltip::for_widget(&resp).show(|ui| ui.label(why));
                    }
                    // Rewind and Fast Forward act once when let go, even after a long hold.
                    let acts = if matches!(cmd, "transport.rewind" | "transport.fast_forward") {
                        crate::widgets::acts_on_release(&resp)
                    } else {
                        resp.clicked()
                    };
                    if acts {
                        let _ = app.run(cmd, json!({}));
                    }
                }
                if flags.contains("view.transport.output_meters") {
                    let (r, _) = ui.allocate_exact_size(vec2(22.0, 26.0), Sense::hover());
                    let m = app.main_meter;
                    crate::widgets::meter(ui, Rect::from_min_size(r.min, vec2(10.0, 26.0)), m.level[0], m.hold[0], m.clip);
                    crate::widgets::meter(ui, Rect::from_min_size(pos2(r.min.x + 12.0, r.min.y), vec2(10.0, 26.0)), m.level[1], m.hold[1], m.clip);
                    let name = crate::localization::text("Main output");
                    if crate::widgets::clip_light(ui, r, ui.scope_id().with("transport_clip_light"), m.clip, name) {
                        let _ = app.run("track.clear_clip_indicators", json!({}));
                    }
                }
            });
            let s = app.engine.session();
            let fmt = |x: i64| s.format_position(x, s.edit.main_counter);
            if flags.contains("view.transport.counters") || expanded || flags.is_empty() {
                ui.label(egui::RichText::new(fmt(app.engine.counter_position())).font(mono(20.0)).color(t.counter_text));
            }
            if expanded {
                let e = s.edit.clone();
                let range = soundcraft_engine::playback_range(s);
                egui::Grid::new("tx_exp").num_columns(4).show(ui, |ui| {
                    ui.label(crate::localization::text("Start"));
                    ui.label(egui::RichText::new(fmt(range.start)).font(mono(11.0)));
                    ui.label(crate::localization::text("Pre-roll"));
                    ui.label(
                        egui::RichText::new(crate::localized_format!("{seconds:.2} s", seconds = s.sample_rate.seconds(e.pre_roll))).font(mono(11.0)),
                    );
                    ui.end_row();
                    ui.label(crate::localization::text("End"));
                    ui.label(egui::RichText::new(fmt(range.end)).font(mono(11.0)));
                    ui.label(crate::localization::text("Post-roll"));
                    ui.label(
                        egui::RichText::new(crate::localized_format!("{seconds:.2} s", seconds = s.sample_rate.seconds(e.post_roll)))
                            .font(mono(11.0)),
                    );
                    ui.end_row();
                    ui.label(crate::localization::text("Length"));
                    let length = soundcraft_time::format_length(range.start, range.len(), e.main_counter, s.sample_rate, &s.tempo, s.frame_rate);
                    ui.label(egui::RichText::new(length).font(mono(11.0)));
                    ui.end_row();
                });
            }
            if flags.contains("view.transport.midi_controls") || expanded {
                let loop_pass = app.record_mode().is_some();
                let (click, countoff, merge, loop_rec, prepost) = {
                    let e = &app.engine.session().edit;
                    (e.click, e.countoff, e.midi_merge, e.loop_record, e.pre_post_roll)
                };
                bar("Transport options").show(ui, |ui, _| {
                    for (label, on, cmd) in [
                        ("Click", click, "options.click"),
                        ("Count Off", countoff, "options.countoff"),
                        ("MIDI Merge", merge, "options.midi_merge"),
                        ("Loop Rec", loop_rec, "options.loop_record"),
                        ("Pre/Post", prepost, "options.pre_post_roll"),
                    ] {
                        // In Loop Record mode MIDI Merge has no effect, and the button is dimmed:
                        // for a Loop Record pass, and when stopped for
                        // the pass Record would start. A punch-in while playing records as a
                        // normal pass, where MIDI Merge counts (`SoundApp::record_mode`).
                        let dimmed = cmd == "options.midi_merge" && loop_pass;
                        let r = ui.add_enabled(!dimmed, egui::Button::selectable(on, crate::localization::text(label)));
                        let r = if cmd != "options.midi_merge" {
                            r
                        } else if dimmed {
                            r.on_disabled_hover_text(merge_tip("No effect while Loop Record is on"))
                        } else {
                            r.on_hover_text(merge_tip(MERGE_OR_REPLACE))
                        };
                        if r.clicked() {
                            let _ = app.run(cmd, json!({}));
                        }
                        if cmd == "options.midi_merge" {
                            // Right-click: MIDI Merge Release mode. Dimmed too, as the mode
                            // is a preference for later passes: a container menu opens on a
                            // right-click over a disabled widget, which a plain one does not see.
                            r.container_context_menu(|ui| release_mode_menu(app, ui, false));
                            // The same menu from a button beside it, which the keyboard reaches
                            // (AGENTS.md rule 21) and which stays enabled while MIDI Merge is dimmed.
                            let name = crate::localization::text("MIDI Merge Release Mode");
                            let mode = crate::localization::text(app.ui.midi_merge_release.label());
                            let b = ui.button("⏷").on_hover_text(name);
                            b.widget_info(|| egui::WidgetInfo {
                                current_text_value: Some(mode.to_owned()),
                                ..egui::WidgetInfo::labeled(egui::Role::Button, true, name)
                            });
                            let opened = b.clicked();
                            egui::Popup::menu(&b).show(|ui| release_mode_menu(app, ui, opened));
                        }
                    }
                });
                let tick = app.engine.session().tempo.samples_to_ticks(app.position(), app.engine.session().sample_rate);
                let bpm = app.engine.session().tempo.tempo_at_tick(tick);
                let m = app.engine.session().tempo.meter_at_tick(tick);
                ui.label(
                    egui::RichText::new(crate::localized_format!("♩ = {bpm:.2}   {n}/{d}", bpm = bpm, n = m.numerator, d = m.denominator))
                        .font(mono(12.0))
                        .color(t.counter_text),
                );
            }
        });
    super::escape::window(ctx, &shown, &mut open);
    app.ui.show_transport = open;
}

pub(super) fn big_counter(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_big_counter;
    if !open {
        return;
    }
    let shown = egui::Window::new(crate::localization::text("Big Counter"))
        .id(egui::Id::unique("Big Counter"))
        .open(&mut open)
        .default_size(vec2(520.0, 110.0))
        .show(ctx, |ui| {
            let s = app.engine.session();
            let txt = s.format_position(app.engine.counter_position(), s.edit.main_counter);
            let r = ui.available_rect_before_wrap();
            let t = Tokens::current();
            ui.painter().rect_filled(r, 4.0, t.big_counter_bg);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, txt, mono((r.height() * 0.6).clamp(20.0, 120.0)), t.counter_text);
        });
    super::escape::window(ctx, &shown, &mut open);
    app.ui.show_big_counter = open;
}

/// The MIDI Merge Release Mode choices: the right-click menu on MIDI Merge
/// and the menu of the button beside it. `opened`: the button opened it this frame, so the keyboard
/// focus moves to the current mode.
fn release_mode_menu(app: &mut SoundApp, ui: &mut egui::Ui, opened: bool) {
    let current = app.ui.midi_merge_release;
    ui.label(crate::localization::text("MIDI Merge Release Mode"));
    for mode in soundcraft_engine::io::MergeRelease::ALL {
        let r = ui.radio(current == mode, crate::localization::text(mode.label()));
        if opened && current == mode {
            r.request_focus();
        }
        if r.clicked() {
            let _ = app.run("ui.midi_merge_release", json!({"mode": mode.id()}));
            ui.close();
        }
    }
}

/// What the MIDI Merge button switches.
const MERGE_OR_REPLACE: &str =
    "On (Merge): recorded MIDI is merged with the MIDI already on the track.\nOff (Replace): recorded MIDI replaces the MIDI in the recorded range.";

/// The MIDI Merge button's tooltip: `first`, then where the release mode is chosen.
fn merge_tip(first: &str) -> String {
    format!("{}\n{}", crate::localization::text(first), crate::localization::text("Right-click to choose the MIDI Merge Release Mode."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use egui::accesskit::{Role, Toggled};
    use egui::os::OperatingSystem;
    use egui::{Event, Modifiers, PointerButton};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use soundcraft_engine::TransportRequest;
    use soundcraft_model::Session;
    use soundcraft_time::{Range, SampleRate, TICKS_PER_QUARTER, TimeFormat};

    // Draw the real controls without draining their requests into an audio device.
    fn play_controls(floating: bool) -> Harness<'static, SoundApp> {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.show_transport = floating;
        app.engine.session_mut().edit.loop_playback = false;
        let mut h = Harness::builder()
            .with_context_setup(|ctx| {
                crate::framework::install_headless(ctx);
                crate::fonts::install(ctx, false);
            })
            .with_size(vec2(1800.0, 800.0))
            .build_ui_state(
                move |ui, app: &mut SoundApp| {
                    if floating {
                        transport_window(app, ui.ctx());
                    } else {
                        crate::toolbar::show(app, ui);
                    }
                },
                app,
            );
        h.run_steps(3);
        h
    }

    fn play_click(h: &mut Harness<'_, SoundApp>, button: PointerButton, modifiers: Modifiers) {
        let label = if h.state().engine.session().edit.loop_playback { "Play (Loop Playback)" } else { "Play" };
        let pos = h.get_by_role_and_label(Role::Button, label).rect().center();
        h.event(Event::PointerMoved(pos));
        h.step();
        for pressed in [true, false] {
            h.event(Event::PointerButton { pos, button, pressed, modifiers });
            h.step();
        }
        h.run_steps(2);
    }

    #[test]
    fn play_clicks_choose_one_mode_without_restarting_a_live_pass() {
        for floating in [false, true] {
            let mut h = play_controls(floating);
            h.ctx.set_os(OperatingSystem::Mac);
            for (button, looped) in [(PointerButton::Primary, true), (PointerButton::Secondary, false)] {
                play_click(&mut h, button, Modifiers::CTRL);
                assert_eq!(h.state().engine.session().edit.loop_playback, looped);
                assert!(h.state().engine.transport_requests.is_empty());
                assert!(h.query_by_label("Half-Speed Playback").is_none());
            }
            play_click(&mut h, PointerButton::Primary, Modifiers::SHIFT);
            assert_eq!(h.state().engine.transport_requests, [TransportRequest::HalfSpeed]);
            h.state_mut().engine.transport_requests.clear();
            h.state_mut().engine.transport.playing = true;
            play_click(&mut h, PointerButton::Primary, Modifiers::SHIFT);
            play_click(&mut h, PointerButton::Secondary, Modifiers::CTRL);
            assert!(!h.state().engine.session().edit.loop_playback);
            assert!(h.state().engine.transport_requests.is_empty());
            h.state_mut().engine.transport.playing = false;
            h.state_mut().engine.transport.recording = true;
            play_click(&mut h, PointerButton::Primary, Modifiers::SHIFT);
            play_click(&mut h, PointerButton::Primary, Modifiers::CTRL);
            assert!(!h.state().engine.session().edit.loop_playback);
            assert!(h.state().engine.transport_requests.is_empty());
            h.state_mut().engine.transport.recording = false;
            h.ctx.set_os(OperatingSystem::Windows);
            for mods in [Modifiers::NONE, Modifiers { ctrl: true, command: true, ..Modifiers::NONE }] {
                play_click(&mut h, PointerButton::Primary, mods);
                assert_eq!(h.state().engine.transport_requests, [TransportRequest::Play]);
                assert!(!h.state().engine.session().edit.loop_playback);
                h.state_mut().engine.transport_requests.clear();
            }
        }
    }

    #[test]
    fn play_menu_shows_loop_state_and_starts_half_speed_only_when_chosen() {
        for floating in [false, true] {
            let mut h = play_controls(floating);
            play_click(&mut h, PointerButton::Secondary, Modifiers::NONE);
            let item = h.get_by_role_and_label(Role::CheckBox, "Loop Playback");
            assert_eq!(item.accesskit_node().toggled(), Some(Toggled::False));
            item.click();
            h.run_steps(3);
            assert!(h.state().engine.session().edit.loop_playback);
            play_click(&mut h, PointerButton::Secondary, Modifiers::NONE);
            assert_eq!(h.get_by_role_and_label(Role::CheckBox, "Loop Playback").accesskit_node().toggled(), Some(Toggled::True));
            assert!(h.state().engine.transport_requests.is_empty());
            h.get_by_label("Half-Speed Playback").click();
            h.run_steps(3);
            assert_eq!(h.state().engine.transport_requests, [TransportRequest::HalfSpeed]);
            h.state_mut().engine.transport_requests.clear();
            h.state_mut().engine.transport.recording = true;
            play_click(&mut h, PointerButton::Secondary, Modifiers::NONE);
            assert!(h.get_by_label("Half-Speed Playback").accesskit_node().is_disabled());
            assert!(h.get_by_role_and_label(Role::CheckBox, "Loop Playback").accesskit_node().is_disabled());
        }
    }

    #[test]
    fn a_new_sessions_transport_window_has_the_counter_until_it_is_turned_off() {
        let mut h = play_controls(true);
        let counter = |h: &Harness<'_, SoundApp>| {
            let (app, s) = (h.state(), h.state().engine.session());
            h.query_by_label(&s.format_position(app.engine.counter_position(), s.edit.main_counter)).is_some()
        };
        assert!(counter(&h));
        h.state_mut().run("view.transport_counters", json!({})).unwrap();
        h.run_steps(2);
        assert!(!counter(&h));
    }

    fn assert_readout(h: &Harness<'_, SoundApp>, name: &str, value: &str) {
        let label = h.get_by_label(name).rect();
        assert!(
            h.query_all_by_label(value).any(|node| {
                let value = node.rect();
                value.min.x >= label.max.x && (value.center().y - label.center().y).abs() < 4.0
            }),
            "{name} should be followed by {value}"
        );
    }

    #[test]
    fn expanded_transport_shows_the_range_that_is_played_and_preserves_rolls() {
        let mut session = Session::new("Transport readouts", SampleRate::HZ_48000);
        session.tempo.set_tempo(0, 120.0).unwrap();
        session.tempo.set_tempo(4 * TICKS_PER_QUARTER, 60.0).unwrap();
        let played = Range::new(72_000, 192_000); // One beat at 120 BPM, then two at 60 BPM.
        session.edit.selection = Range::new(30_000, 240_000);
        session.edit.timeline_selection = played;
        session.edit.link_timeline_edit = false;
        session.edit.main_counter = TimeFormat::Samples;
        session.edit.pre_roll = 24_000;
        session.edit.post_roll = 72_000;
        session.edit.pre_post_roll = false;
        session.edit.flags.insert("view.transport.expanded".into());

        let mut app = SoundApp::new(soundcraft_engine::Engine::new(session), None, Services::default());
        app.ui.show_transport = true;
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1200.0, 850.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);

        // Two one-second steps from where Play starts stay inside the Timeline range. Only the counter moves.
        for _ in 0..2 {
            h.state_mut().run("transport.fast_forward", json!({})).unwrap();
        }
        h.run_steps(3);
        assert!(h.query_by_label("168000").is_some());
        assert_eq!(h.state().position(), 72_000);
        assert_readout(&h, "Start", "72000");
        assert_readout(&h, "End", "192000");
        assert_readout(&h, "Length", "120000");
        assert_readout(&h, "Pre-roll", "0.50 s");
        assert_readout(&h, "Post-roll", "1.50 s");
        h.get_by_label("Pre/Post").click();
        h.run_steps(3);
        assert!(h.state().engine.session().edit.pre_post_roll);

        h.state_mut().engine.session_mut().edit.timeline_selection = Range::point(played.start);
        h.run_steps(3);
        assert_readout(&h, "Length", "0");

        let edit = &mut h.state_mut().engine.session_mut().edit;
        edit.timeline_selection = played;
        edit.main_counter = TimeFormat::BarsBeats;
        h.run_steps(3);
        assert_readout(&h, "Length", "0| 3| 000");
        assert_readout(&h, "Pre-roll", "0.50 s");
        assert_readout(&h, "Post-roll", "1.50 s");

        h.state_mut().run("view.transport_expanded", json!({})).unwrap();
        h.run_steps(3);
        assert!(h.query_by_label("Length").is_none());
        assert!(h.query_by_label("0| 3| 000").is_none());
    }

    /// Each row of the window is craft-ui's tool bar with its own name, and its buttons keep their role, name, state
    /// and keyboard: Enter on a focused option runs its command, as a click does.
    #[test]
    fn transport_rows_are_named_toolbars_whose_buttons_work_from_the_keyboard() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.ui.show_transport = true;
        app.engine.session_mut().edit.flags.insert("view.transport.expanded".into());
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1200.0, 850.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let controls = h.get_by_role_and_label(Role::Toolbar, "Transport controls");
        for name in ["transport.rtz", "transport.stop", "transport.record"] {
            let name = crate::localization::text(name);
            assert!(controls.query_by_role_and_label(Role::Button, name).is_some(), "{name} is a button of the bar");
        }
        // The last option is inside its bar, not cut off at the window's edge.
        let options = h.get_by_role_and_label(Role::Toolbar, "Transport options");
        assert!(options.rect().contains_rect(options.get_by_label("Pre/Post").rect()), "Pre/Post is cut off");
        let click_on = |h: &Harness<'_, SoundApp>| h.state().engine.session().edit.click;
        let toggled = |h: &Harness<'_, SoundApp>| {
            h.get_by_role_and_label(Role::Toolbar, "Transport options").get_by_label("Click").accesskit_node().toggled() == Some(Toggled::True)
        };
        let before = click_on(&h);
        assert_eq!(toggled(&h), before);
        h.get_by_role_and_label(Role::Toolbar, "Transport options").get_by_label("Click").focus();
        h.run_steps(2);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert_eq!(click_on(&h), !before, "Enter on the focused option runs it");
        assert_eq!(toggled(&h), !before, "its state follows");
    }
}
