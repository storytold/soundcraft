//! The Output window, as in Pro Tools: one track's volume fader and readout, pan, Solo and Mute,
//! floating over the Edit window. The fader button beside a track's Output selector opens it.

use super::routing::output_name;
use super::sends::{Readout, editable_readout, parse_db, parse_pan};
use super::{
    SoundApp, Tokens, TrackId, TrackKind, db_text, json, mixer_display_volume_db, pan_knob, pan_text, pos2, surround_panned, text_toggle, vec2,
};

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
    let title = if app.volume_trim_active(&track) { crate::localized_format!("{} · Output · Trim", name) } else { format!("{name} · Output") };
    let shown = egui::Window::new(title)
        .id(egui::Id::unique("output_window"))
        .open(&mut open)
        .auto_sized()
        .collapsible(false)
        .default_pos(ctx.pointer_interact_pos().map_or(pos2(200.0, 200.0), |p| p + vec2(24.0, -160.0)))
        .show(ctx, |ui| {
            ui.set_width(150.0);
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(output_name(app, &track.mixer.output)).color(t.counter_text));
                let mode = track.mixer.automation_mode;
                let label = crate::localized_format!("auto {}", crate::localization::text(mode.label()));
                let mut button = egui::Button::new(label.as_str());
                if app.trim_lit(&track) {
                    button = if app.trim_writing(id) { button.fill(t.auto_write) } else { button.fill(Tokens::DARK.meter_yellow) };
                }
                let selector = ui.add_sized(vec2(112.0, 19.0), button);
                super::trim_outline(app, ui, selector.rect, &track);
                egui::Popup::menu(&selector).show(|ui| super::automation_menu(app, ui, &track));
                if track.kind != TrackKind::Master {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        ui.add_space(((ui.available_width() - 48.0) / 2.0).max(0.0));
                        let solo = text_toggle(ui, vec2(22.0, 18.0), "S", track.mixer.solo, t.solo, &format!("{name} output solo"));
                        if track.mixer.solo_safe {
                            crate::solo_mute::mark_solo_safe(ui, &solo, track.mixer.solo);
                        }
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
                                pan_knob(ui, 32.0, &mut v, &format!("{name} output pan {} (drag; double-click centres)", i + 1));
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
                // Distinct from the strip's "<track> level", so a label query while the Mix window
                // is open still picks one node.
                let trimming = app.volume_trim_active(&track);
                let label = if trimming { crate::localized_format!("{} output trim level", name) } else { format!("{name} output level") };
                if let Some(db) = crate::widgets::volume_fader(ui, fr, display_db, ui.scope_id().with("output_fader"), &label, app.trim_lit(&track))
                    && (!trimming || ui.input(|i| i.pointer.primary_down()))
                {
                    super::move_track_fader(app, id, display_db, db);
                }
                let (rr, _) = ui.allocate_exact_size(vec2(64.0, 15.0), egui::Sense::hover());
                ui.painter().rect_filled(rr, 1.0, t.counter_bg);
                if trimming {
                    super::trim_readout(app, &track, ui, rr, display_db);
                } else {
                    let (_, typed) = editable_readout(
                        ui,
                        rr,
                        ui.scope_id().with(("output_volume_value", doc, id.0)),
                        Readout {
                            name: &crate::localized_format!("{name} output volume", name = name),
                            display: &db_text(display_db),
                            edit_initial: &format!("{display_db:.1}"),
                            parse: parse_db,
                            reset: 0.0,
                        },
                    );
                    if let Some(db) = typed {
                        super::commit_volume(app, id, db);
                    }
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
}
