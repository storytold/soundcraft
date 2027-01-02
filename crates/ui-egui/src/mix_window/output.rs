//! The Output window, as in Pro Tools: one track's volume fader and readout, pan, Solo and Mute,
//! floating over the Edit window. The fader button beside a track's Output selector opens it.

use super::routing::output_name;
use super::sends::{Readout, editable_readout, parse_db, parse_pan};
use super::{
    SoundApp, Tokens, TrackId, TrackKind, db_text, json, mixer_display_volume_db, pan_knob, pan_text, pos2, surround_panned, text_toggle, vec2,
};
use crate::controls::EditorUi as _;
use crate::widgets::track_fader;

/// Open the Output window on `track`, or close it when it already shows that track.
pub(crate) fn toggle_output_window(app: &mut SoundApp, track: TrackId) {
    app.ui.output_window = (app.ui.output_window != Some(track)).then_some(track);
}

/// Draw the Output window; Escape closes it when it is the topmost floating window ([`crate::panels::floating`]).
pub(crate) fn output_window(app: &mut SoundApp, ctx: &egui::Context) {
    output_window_contents(app, ctx);
}

/// The window for the remembered track; closes it when that track no longer exists.
fn output_window_contents(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(id) = app.ui.output_window else { return };
    let Some(track) = app.engine.session().track(id).cloned() else {
        app.ui.output_window = None;
        return;
    };
    let t = Tokens::current();
    let name = track.name.clone();
    // The readouts' ids name the document too: a value typed for a track of the old session
    // never reaches a track of the new one with the same id.
    let doc = app.doc_epoch;
    let mut open = true;
    let shown = egui::Window::new(format!("{name} · Output"))
        .id(egui::Id::unique("output_window"))
        .open(&mut open)
        .auto_sized()
        .collapsible(false)
        .default_pos(ctx.pointer_interact_pos().map_or(pos2(200.0, 200.0), |p| p + vec2(24.0, -160.0)))
        .show(ctx, |ui| {
            ui.set_width(150.0);
            ui.vertical_centered(|ui| {
                ui.caption(egui::RichText::new(output_name(app, &track.mixer.output)).color(t.counter_text));
                if track.kind != TrackKind::Master {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.add_space(((ui.available_width() - 48.0) / 2.0).max(0.0));
                        let solo = text_toggle(ui, vec2(22.0, 18.0), "S", track.mixer.solo, t.solo, &format!("{name} output solo"));
                        if crate::solo_mute::shows_solo_safe(app.engine.session(), &track) {
                            crate::solo_mute::mark_solo_safe(ui, &solo, track.mixer.solo);
                        }
                        crate::solo_mute::solo_press(app, &solo);
                        if solo.clicked() {
                            crate::solo_mute::solo_click(app, id, ui.input(|i| i.modifiers));
                        }
                        if text_toggle(ui, vec2(22.0, 18.0), "M", track.mixer.mute, t.mute, &format!("{name} output mute")).clicked() {
                            crate::solo_mute::mute_click(app, id, ui.input(|i| i.modifiers));
                        }
                    });
                }
                // The stereo knobs, as on the track's strip; a surround panner stays in the Mix window.
                if !track.mixer.pan.is_empty() && soundcraft_mix::has_pan_and_sends(track.kind) && !surround_panned(app, &track) {
                    ui.horizontal(|ui| {
                        let n = track.mixer.pan.len().min(2);
                        ui.add_space(((ui.available_width() - 36.0 * n as f32) / 2.0).max(0.0));
                        for i in 0..n {
                            ui.vertical(|ui| {
                                let mut v = track.mixer.pan.get(i).copied().unwrap_or(0.0);
                                let before = v;
                                let resp = pan_knob(ui, 32.0, &mut v, &format!("{name} output pan {} (drag; double-click centres)", i + 1));
                                if resp.dragged() {
                                    app.gesture = Some(crate::Gesture::Pan { track: id, index: i });
                                }
                                if (v - before).abs() > f32::EPSILON {
                                    let _ = app.engine.execute_merged(
                                        "mix.pan",
                                        &json!({"track": id.0, "pan": v, "index": i}),
                                        &format!("pan:{}:{i}", id.0),
                                    );
                                }
                                let (pr, _) = ui.allocate_exact_size(vec2(32.0, 13.0), egui::Sense::hover());
                                ui.painter().rect_filled(pr, 1.0, t.counter_bg);
                                let (_, typed) = editable_readout(
                                    ui,
                                    pr,
                                    ui.scope_id().with(("output_pan_value", doc, id.0, i)),
                                    Readout {
                                        name: &crate::localized_format!("{} output pan {} value", name, i + 1),
                                        display: &pan_text(v),
                                        edit_initial: &format!("{:.0}", v * 100.0),
                                        parse: parse_pan,
                                        reset: 0.0,
                                        centred_pan: n == 1,
                                    },
                                );
                                // The strip's merge key, so a typed value joins a running automation pass.
                                if let Some(v) = typed {
                                    let _ = app.engine.execute_merged(
                                        "mix.pan",
                                        &json!({"track": id.0, "pan": v, "index": i}),
                                        &format!("pan:{}:{i}", id.0),
                                    );
                                }
                            });
                        }
                    });
                }
                let (fr, _) = ui.allocate_exact_size(vec2(56.0, 220.0), egui::Sense::hover());
                let display_db = mixer_display_volume_db(app, &track, id);
                let record = app.engine.on_record_level(&track);
                // Distinct from the strip's "<track> level", so a label query while the Mix window
                // is open still picks one node.
                if let Some(db) = track_fader(ui, fr, display_db, ui.scope_id().with("output_fader"), &format!("{name} output level"), record) {
                    super::move_track_fader(app, id, display_db, db);
                }
                let (rr, _) = ui.allocate_exact_size(vec2(64.0, 15.0), egui::Sense::hover());
                ui.painter().rect_filled(rr, 1.0, t.counter_bg);
                let (_, typed) = editable_readout(
                    ui,
                    rr,
                    // The level is part of the id: arming or disarming the track while a value is
                    // typed ends the draft, so it never lands on a level it was not typed against.
                    ui.scope_id().with(("output_volume_value", doc, id.0, record)),
                    Readout {
                        name: &crate::localized_format!("{name} output volume", name = name),
                        display: &db_text(display_db),
                        edit_initial: &format!("{display_db:.1}"),
                        parse: parse_db,
                        reset: 0.0,
                        centred_pan: false,
                    },
                );
                if let Some(db) = typed {
                    super::commit_volume(app, id, db);
                }
            });
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    if !open {
        app.ui.output_window = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MainWindow, Services};
    use egui_kittest::{Harness, kittest::Queryable};

    /// The demo session in the Edit window with the I/O column shown and Kick tall enough for its
    /// Output row; returns the harness and Kick's id.
    fn edit_window_with_io() -> (Harness<'static, SoundApp>, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("view.edit_io", json!({})).unwrap();
        app.run("track.height", json!({"tracks": ["Kick"], "height": "medium"})).unwrap();
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(1600.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        (h, kick)
    }

    fn kick_mixer(h: &Harness<'_, SoundApp>, kick: TrackId) -> soundcraft_model::Mixer {
        h.state().engine.session().track(kick).unwrap().mixer.clone()
    }

    /// Drags the pointer from `from` by `dy` points with the primary button held.
    fn drag(h: &mut Harness<'_, SoundApp>, from: egui::Pos2, dy: f32) {
        use egui::{Event, Modifiers, PointerButton};
        h.input_mut().events.push(Event::PointerMoved(from));
        h.step();
        h.input_mut().events.push(Event::PointerButton { pos: from, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
        h.step();
        for i in 1..=10 {
            h.input_mut().events.push(Event::PointerMoved(from + egui::vec2(0.0, dy * i as f32 / 10.0)));
            h.step();
        }
        let to = from + egui::vec2(0.0, dy);
        h.input_mut().events.push(Event::PointerButton { pos: to, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
        h.step();
    }

    /// Opens Kick's Output window, clicks its volume readout and replaces the text with `text`,
    /// leaving the draft open (not committed).
    fn open_kick_and_type_volume(h: &mut Harness<'_, SoundApp>, text: &str) {
        h.get_by_label("Output window for Kick").click();
        h.run_steps(2);
        let fader = h.get_by_label("Kick output level").rect();
        // The volume readout sits just below the fader.
        let readout = egui::pos2(fader.center().x, fader.bottom() + 10.0);
        h.input_mut().events.push(egui::Event::PointerMoved(readout));
        h.step();
        for pressed in [true, false] {
            h.input_mut().events.push(egui::Event::PointerButton {
                pos: readout,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            });
            h.step();
        }
        h.run_steps(1);
        assert!(h.query_by_label("Kick output volume").is_some(), "clicking the readout starts editing");
        // Replace the initial text, as a user typing a new value does.
        h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND });
        h.event(egui::Event::Text(text.into()));
        h.run_steps(2);
    }

    /// #1392: the fader button beside Kick's Output selector opens Kick's Output window, whose
    /// controls edit Kick; it stays in the Edit window, and a second click closes the window.
    #[test]
    fn the_output_fader_button_opens_the_tracks_output_window() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        assert!(h.query_by_label("Kick output level").is_none(), "no Output window before the click");
        h.get_by_label("Output window for Kick").click();
        h.run_steps(2);
        assert_eq!(h.state().ui.output_window, Some(kick));
        assert_eq!(h.state().ui.window, MainWindow::Edit, "the Mix window did not take over");

        let before = kick_mixer(&h, kick);
        let fader = h.get_by_label("Kick output level").rect();
        drag(&mut h, fader.center(), -40.0);
        let after = kick_mixer(&h, kick);
        assert!(after.volume_db > before.volume_db + 0.5, "dragging the fader up raised Kick: {} -> {}", before.volume_db, after.volume_db);

        h.get_by_label("Kick output mute").click();
        h.run_steps(2);
        assert_eq!(kick_mixer(&h, kick).mute, !before.mute, "Mute toggles Kick");
        h.get_by_label("Kick output solo").click();
        h.run_steps(2);
        assert_eq!(kick_mixer(&h, kick).solo, !before.solo, "Solo toggles Kick");

        h.get_by_label("Output window for Kick").click();
        h.run_steps(2);
        assert_eq!(h.state().ui.output_window, None, "a second click closes it");
        assert!(h.query_by_label("Kick output level").is_none());
    }

    /// Escape closes the Output window, and so does deleting its track.
    #[test]
    fn escape_or_deleting_the_track_closes_the_output_window() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        h.get_by_label("Output window for Kick").click();
        h.run_steps(2);
        assert_eq!(h.state().ui.output_window, Some(kick));
        h.key_press(egui::Key::Escape);
        h.run_steps(2);
        assert_eq!(h.state().ui.output_window, None, "Escape closes it");

        h.get_by_label("Output window for Kick").click();
        h.run_steps(2);
        h.state_mut().run("track.delete", json!({"tracks": [kick.0]})).unwrap();
        h.run_steps(2);
        assert_eq!(h.state().ui.output_window, None, "the window closes with its track");
    }

    /// A value being typed into Kick's volume readout stays with Kick: switching the window to
    /// Snare does not carry the draft over, and Enter there does not set Snare's volume.
    #[test]
    fn a_typed_readout_value_does_not_follow_the_window_to_another_track() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, _) = edit_window_with_io();
        h.state_mut().run("track.height", json!({"tracks": ["Snare"], "height": "medium"})).unwrap();
        h.run_steps(2);
        let snare = h.state().engine.session().track_by_name("Snare").unwrap().id;
        let snare_db = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(snare).unwrap().mixer.volume_db;
        let snare_before = snare_db(&h);

        open_kick_and_type_volume(&mut h, "-20");

        // The window now shows Snare (as when Snare's Output button is clicked), with Kick's draft open.
        h.state_mut().ui.output_window = Some(snare);
        h.run_steps(3);
        assert!(h.query_by_label("Snare output volume").is_none(), "Snare's readout is not being edited");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(snare_db(&h), snare_before, "Kick's draft did not reach Snare");
    }

    /// Opening another session retires the Output window and its draft, also when the new
    /// session has a track with the same id: here a fresh demo session, whose Kick has the old
    /// Kick's id. Enter does not commit the old draft to the new Kick, and reopening the window
    /// on the new Kick does not bring the draft back.
    #[test]
    fn opening_another_session_retires_the_output_window_and_its_draft() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        open_kick_and_type_volume(&mut h, "-20");

        h.state_mut().run("session.new", json!({"template": "demo", "replace": true})).unwrap();
        assert_eq!(h.state().engine.session().track_by_name("Kick").unwrap().id, kick, "the new Kick reuses the id");
        let new_kick_db = kick_mixer(&h, kick).volume_db;
        h.run_steps(2);
        assert_eq!(h.state().ui.output_window, None, "the window closes with its session");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(kick_mixer(&h, kick).volume_db, new_kick_db, "the old draft did not reach the new Kick");

        h.state_mut().ui.output_window = Some(kick);
        h.step();
        assert!(h.query_by_label("Kick output level").is_some(), "the window is open on the new Kick");
        assert!(h.query_by_label("Kick output volume").is_none(), "the new Kick's readout is not being edited");
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(kick_mixer(&h, kick).volume_db, new_kick_db);
    }

    /// Window > Close Window and Hide All Floating Windows close the Output window, as they close
    /// the other floating windows.
    #[test]
    fn close_window_and_hide_all_floating_windows_close_the_output_window() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        for command in ["window.close", "window.hide_floating"] {
            h.get_by_label("Output window for Kick").click();
            h.run_steps(2);
            assert_eq!(h.state().ui.output_window, Some(kick), "{command}");
            h.state_mut().run(command, json!({})).unwrap();
            h.run_steps(2);
            assert_eq!(h.state().ui.output_window, None, "{command} closes it");
            assert!(h.query_by_label("Kick output level").is_none(), "{command}: the window is gone");
        }
    }

    /// Whether a record-red cap face is painted inside `rect`.
    fn red_cap_in(h: &Harness<'_, SoundApp>, rect: egui::Rect) -> bool {
        let rec = Tokens::current().rec;
        h.output().shapes.iter().any(|c| matches!(&c.shape, egui::Shape::Rect(r) if r.fill == rec && rect.expand(1.0).contains_rect(r.rect)))
    }

    fn slider_db(h: &Harness<'_, SoundApp>, label: &str) -> f64 {
        use egui_kittest::kittest::NodeT;
        h.get_by_label(label).accesskit_node().numeric_value().unwrap()
    }

    /// A record-enabled audio track's fader shows and sets its record level
    /// and is red, in the Mix window and in the Edit window's Output window; disarmed, it is back
    /// on the play level. With Link Record and Play Faders on, arming changes nothing.
    #[test]
    fn an_armed_tracks_faders_show_the_record_level_in_red() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        h.state_mut().run("mix.volume", json!({"track": kick.0, "db": -6.0})).unwrap();
        h.get_by_label("Output window for Kick").click();
        h.run_steps(2);
        let fader = h.get_by_label("Kick output level").rect();
        assert!(!red_cap_in(&h, fader), "a disarmed fader is not red");

        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
        h.run_steps(2);
        assert!(red_cap_in(&h, fader), "the armed fader is red");
        drag(&mut h, fader.center(), -40.0);
        let record = slider_db(&h, "Kick output level");
        assert!(record > -6.0 + 0.5, "the drag raised the record level: {record}");
        assert_eq!(kick_mixer(&h, kick).volume_db, -6.0, "the play level stayed");

        h.state_mut().run("window.mix", json!({})).unwrap();
        h.run_steps(3);
        let strip = h.get_by_label("Kick level").rect();
        assert!(red_cap_in(&h, strip), "the Mix window's fader is red too");
        assert!((slider_db(&h, "Kick level") - record).abs() < 0.01, "and on the record level");

        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": false})).unwrap();
        h.run_steps(2);
        assert!(!red_cap_in(&h, strip), "disarmed, the fader is no longer red");
        assert_eq!(slider_db(&h, "Kick level"), -6.0, "and is back on the play level");

        h.state_mut().run("ui.link_record_play_faders", json!({"value": true})).unwrap();
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
        h.run_steps(2);
        assert!(!red_cap_in(&h, strip), "linked faders do not switch to a record level");
        assert_eq!(slider_db(&h, "Kick level"), -6.0);
    }

    /// A value typed against the play level does not land on the record level: arming the track
    /// while the volume readout is being edited ends the draft, in the Output window and in the
    /// Mix window, and Enter then changes neither level.
    #[test]
    fn arming_a_track_ends_a_volume_draft_typed_against_its_play_level() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        h.state_mut().run("mix.volume", json!({"track": kick.0, "db": -6.0})).unwrap();
        let record_db = |h: &Harness<'_, SoundApp>| {
            let s = h.state().engine.session();
            soundcraft_engine::record_level::record_volume_db(s, s.track(kick).unwrap())
        };
        let before = record_db(&h);

        open_kick_and_type_volume(&mut h, "-20");
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
        h.run_steps(3);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(record_db(&h), before, "Output window: the record level did not take the draft");
        assert_eq!(kick_mixer(&h, kick).volume_db, -6.0, "Output window: nor did the play level");

        // The Mix window, in a fresh window set.
        let (mut h, kick) = edit_window_with_io();
        h.state_mut().run("mix.volume", json!({"track": kick.0, "db": -6.0})).unwrap();
        h.state_mut().run("window.mix", json!({})).unwrap();
        h.run_steps(3);
        // Opened from the keyboard, as the Mix window's readout is reached without the mouse.
        h.get_by_label("Type Kick volume").focus();
        h.run_steps(1);
        h.key_press(egui::Key::Enter);
        h.run_steps(3);
        assert!(h.query_by_label("Type Kick volume").is_none(), "the Mix window's readout is being edited");
        h.event(egui::Event::Key { key: egui::Key::A, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::COMMAND });
        h.event(egui::Event::Text("-20".into()));
        h.run_steps(2);
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
        h.run_steps(3);
        h.key_press(egui::Key::Enter);
        h.run_steps(2);
        assert_eq!(record_db(&h), before, "Mix window: the record level did not take the draft");
        assert_eq!(kick_mixer(&h, kick).volume_db, -6.0, "Mix window: nor did the play level");
    }

    fn slider_description(h: &Harness<'_, SoundApp>, label: &str) -> Option<String> {
        use egui_kittest::kittest::NodeT;
        h.get_by_label(label).accesskit_node().description()
    }

    /// The red cap is not the only sign of the record level: while a fader is on it, its
    /// accessible description says so, also when the record and play levels are equal.
    #[test]
    fn a_fader_on_the_record_level_says_so_to_assistive_technology() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        h.get_by_label("Output window for Kick").click();
        h.run_steps(2);
        assert_eq!(slider_description(&h, "Kick output level"), None, "disarmed: the play level, no description");
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
        h.run_steps(2);
        assert!((slider_db(&h, "Kick output level") - f64::from(kick_mixer(&h, kick).volume_db)).abs() < 0.01, "both levels are equal");
        assert_eq!(slider_description(&h, "Kick output level").as_deref(), Some("Record level"));
        h.state_mut().run("window.mix", json!({})).unwrap();
        h.run_steps(3);
        assert_eq!(slider_description(&h, "Kick level").as_deref(), Some("Record level"), "the Mix window's fader too");
        h.state_mut().run("ui.link_record_play_faders", json!({"value": true})).unwrap();
        h.run_steps(2);
        assert_eq!(slider_description(&h, "Kick level"), None, "linked faders have one level");
    }

    /// Touch automation is written from the play level only: a fader on its record level sets the
    /// monitor level, so a pass on an armed track writes no volume points.
    #[test]
    fn an_armed_fader_writes_no_volume_automation() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        h.state_mut().run("mix.automation_mode", json!({"track": kick.0, "mode": "write"})).unwrap();
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
        h.state_mut().engine.session_mut().track_mut(kick).unwrap().automation.clear();
        h.state_mut().engine.transport.playing = true;
        h.run_steps(4);
        let points = |h: &Harness<'_, SoundApp>| {
            h.state().engine.session().track(kick).unwrap().lane(&soundcraft_model::AutoParam::Volume).map_or(0, |l| l.points.len())
        };
        assert_eq!(points(&h), 0, "armed: nothing written");
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": false})).unwrap();
        h.state_mut().engine.transport.position += 48_000;
        h.run_steps(4);
        assert!(points(&h) > 0, "disarmed, Write mode writes the play level");
    }

    /// A track back on its play level starts writing where it is: the saved volume points of the stretch
    /// it spent on its record level, which the pass wrote nothing over, stay.
    #[test]
    fn disarming_during_a_write_pass_keeps_the_points_of_the_stretch_it_was_armed() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = edit_window_with_io();
        h.state_mut().run("mix.automation_mode", json!({"track": kick.0, "mode": "write"})).unwrap();
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
        h.state_mut().engine.session_mut().track_mut(kick).unwrap().automation.clear();
        h.state_mut().engine.transport.playing = true;
        h.run_steps(4);
        h.state_mut().engine.transport.position += 48_000;
        h.run_steps(4);
        let saved = 60_000;
        h.state_mut().engine.session_mut().track_mut(kick).unwrap().lane_mut(&soundcraft_model::AutoParam::Volume).set_point(saved, -9.0);
        h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": false})).unwrap();
        h.state_mut().engine.transport.position += 48_000;
        h.run_steps(4);
        let lane = h.state().engine.session().track(kick).unwrap().lane(&soundcraft_model::AutoParam::Volume).cloned().unwrap();
        assert!(lane.points.iter().any(|p| p.at == saved && p.value == -9.0), "the saved point survived: {:?}", lane.points);
        assert!(lane.points.iter().any(|p| p.at > saved), "disarmed, the pass writes the play level");
    }

    /// Armed in the middle of a pass that is writing its play level (Write, or a touched Latch), a track writes no
    /// volume while it is on its record level, and the first point after it leaves that level clears nothing before it:
    /// a point saved in the armed stretch stays.
    #[test]
    fn arming_and_disarming_during_a_write_pass_keeps_the_armed_stretch() {
        use soundcraft_model::AutoParam;
        let _palette = crate::theme::lock_test_palette();
        for mode in ["write", "latch"] {
            let (mut h, kick) = edit_window_with_io();
            h.state_mut().run("mix.automation_mode", json!({"track": kick.0, "mode": mode})).unwrap();
            h.state_mut().engine.session_mut().track_mut(kick).unwrap().automation.clear();
            h.state_mut().engine.transport.playing = true;
            if mode == "latch" {
                h.state_mut().touched.insert(kick);
            }
            let lane = |h: &Harness<'_, SoundApp>| {
                h.state()
                    .engine
                    .session()
                    .track(kick)
                    .unwrap()
                    .lane(&AutoParam::Volume)
                    .cloned()
                    .unwrap_or_else(|| soundcraft_model::AutomationLane::new(AutoParam::Volume))
            };
            let advance = |h: &mut Harness<'_, SoundApp>| {
                h.state_mut().engine.transport.position += 4_800;
                h.run_steps(2);
            };
            for _ in 0..4 {
                advance(&mut h);
            }
            assert!(!lane(&h).points.is_empty(), "{mode}: the play level is written before the arm");
            let armed_at = h.state().engine.transport.position;
            h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": true})).unwrap();
            advance(&mut h);
            let released = lane(&h).points.clone();
            for _ in 0..10 {
                advance(&mut h);
            }
            assert_eq!(lane(&h).points, released, "{mode}: nothing is written while on the record level");
            let saved = h.state().engine.transport.position - 9_600;
            assert!(saved > armed_at + 24_000, "{mode}: the saved point is in the armed stretch, past the glide back");
            h.state_mut().engine.session_mut().track_mut(kick).unwrap().lane_mut(&AutoParam::Volume).set_point(saved, -9.0);
            h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": false})).unwrap();
            for _ in 0..4 {
                advance(&mut h);
            }
            let after = lane(&h);
            assert!(after.points.iter().any(|p| p.at == saved && p.value == -9.0), "{mode}: the saved point survived: {:?}", after.points);
            assert!(after.points.iter().any(|p| p.at > saved), "{mode}: disarmed, the pass writes the play level again");
        }
    }

    /// A fader drag stays with the level it began on: disarming, arming or linking the levels
    /// before the button is released moves neither level and, during playback, is not a touch
    /// of the play level.
    #[test]
    fn a_held_fader_drag_does_not_carry_over_to_the_other_level() {
        use egui::{Event, Modifiers, PointerButton};
        let _palette = crate::theme::lock_test_palette();
        for (armed, command, params) in [
            (true, "mix.record_arm", json!({"value": false})),
            (true, "ui.link_record_play_faders", json!({"value": true})),
            (false, "mix.record_arm", json!({"value": true})),
        ] {
            let (mut h, kick) = edit_window_with_io();
            h.state_mut().run("mix.automation_mode", json!({"track": kick.0, "mode": "touch"})).unwrap();
            h.state_mut().run("mix.volume", json!({"track": kick.0, "db": -20.0})).unwrap();
            h.state_mut().run("mix.record_arm", json!({"track": kick.0, "value": armed})).unwrap();
            h.state_mut().engine.session_mut().track_mut(kick).unwrap().automation.clear();
            h.get_by_label("Output window for Kick").click();
            h.run_steps(2);
            let from = h.get_by_label("Kick output level").rect().center();
            let button = |pos, pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            let move_by = |h: &mut Harness<'_, SoundApp>, dy: f32| {
                h.input_mut().events.push(Event::PointerMoved(from + egui::vec2(0.0, dy)));
                h.state_mut().engine.transport.position += 4_800;
                h.run_steps(2);
            };
            let levels = |h: &Harness<'_, SoundApp>| {
                let s = h.state().engine.session();
                let tr = s.track(kick).unwrap();
                (tr.mixer.volume_db, soundcraft_engine::record_level::record_volume_db(s, tr))
            };
            let points = |h: &Harness<'_, SoundApp>| {
                let tr = h.state().engine.session().track(kick).unwrap();
                tr.lane(&soundcraft_model::AutoParam::Volume).map_or(0, |l| l.points.len())
            };

            h.input_mut().events.push(Event::PointerMoved(from));
            h.step();
            h.input_mut().events.push(button(from, true));
            h.step();
            h.state_mut().engine.transport.playing = true;
            move_by(&mut h, -20.0);
            move_by(&mut h, -30.0);
            let before = levels(&h);
            assert!(before.0 != -20.0 || before.1 != -20.0, "{command}: the drag moved a level: {before:?}");

            let mut params = params;
            if command == "mix.record_arm" {
                params["track"] = json!(kick.0);
            }
            h.state_mut().run(command, params).unwrap();
            h.state_mut().engine.transport.position += 4_800;
            h.run_steps(2);
            // A play-level lane armed away is let go of there, as a Touch release: it returns to its curve.
            let written = points(&h);
            move_by(&mut h, -50.0);
            move_by(&mut h, -60.0);
            assert_eq!(levels(&h), before, "{command}, armed {armed}: the held drag moved a level");
            // A play-level drag armed away writes nothing more; a record-level one never wrote.
            assert_eq!(points(&h), written, "{command}, armed {armed}: the held drag wrote automation");

            // Let go: the next press starts on the level the fader is on now, and moves only that one.
            h.input_mut().events.push(button(from + egui::vec2(0.0, -60.0), false));
            h.run_steps(2);
            let to = h.get_by_label("Kick output level").rect().center();
            h.input_mut().events.push(Event::PointerMoved(to));
            h.step();
            h.input_mut().events.push(button(to, true));
            h.step();
            h.input_mut().events.push(Event::PointerMoved(to + egui::vec2(0.0, 30.0)));
            h.run_steps(2);
            h.input_mut().events.push(button(to + egui::vec2(0.0, 30.0), false));
            h.run_steps(2);
            let after = levels(&h);
            let on_record = {
                let s = h.state().engine.session();
                h.state().engine.on_record_level(s.track(kick).unwrap())
            };
            if on_record {
                assert_eq!(after.0, before.0, "{command}, armed {armed}: a new press on the record level left the play level");
                assert!(after.1 < before.1, "{command}, armed {armed}: a new press moved the record level: {after:?}");
            } else {
                assert!(after.0 < before.0, "{command}, armed {armed}: a new press moved the play level: {after:?}");
            }
        }
    }
}
