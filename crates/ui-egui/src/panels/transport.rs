use super::{Align2, Rect, Sense, SoundApp, Tokens, json, mono, pos2, vec2};
use soundcraft_engine::cmd::TransportSection;

pub(super) fn transport_window(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_transport;
    if !open {
        return;
    }
    let t = Tokens::current();
    egui::Window::new(crate::localization::text("Transport"))
        .id(egui::Id::unique("Transport"))
        .open(&mut open)
        .resizable(false)
        .default_pos(pos2(400.0, 500.0))
        .show(ctx, |ui| {
            // The section menu belongs to a background under the controls: a right-click on one of
            // them stays with that control.
            let background = ui.scope_builder(egui::UiBuilder::new().sense(Sense::CLICK), |ui| {
                // Keep the Show row from consuming the height of the Transport window.
                let show_row = vec2(ui.available_width(), ui.spacing().interact_size.y);
                ui.allocate_ui_with_layout(show_row, egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let show = crate::localization::text("Show");
                    let response = ui.menu_button(show, |ui| crate::menus::transport_view_menu(app, ui)).response;
                    let _ = ctx.accesskit_node_builder(response.id, |node| {
                        let sections = crate::localization::text("Transport sections");
                        node.set_label(format!("{show}: {sections}"));
                    });
                });
                let edit = &app.engine.session().edit;
                let counters = TransportSection::Counters.visible(edit);
                let midi_controls = TransportSection::MidiControls.visible(edit);
                let output_meters = TransportSection::OutputMeters.visible(edit);
                let expanded = TransportSection::Expanded.visible(edit);
                ui.horizontal(|ui| {
                    for (icon, cmd) in [
                        ("rtz", "transport.rtz"),
                        ("rewind", "transport.rewind"),
                        ("stop", "transport.stop"),
                        ("play", "transport.play"),
                        ("ffwd", "transport.fast_forward"),
                        ("end", "transport.go_to_end"),
                        ("record", "transport.record"),
                    ] {
                        let resp = crate::widgets::icon_button(
                            ui,
                            vec2(34.0, 26.0),
                            icon,
                            (cmd == "transport.play" && app.is_playing()) || (cmd == "transport.record" && app.engine.transport.recording),
                            cmd,
                        );
                        if cmd == "transport.record"
                            && let Some(why) = app.record_hint()
                        {
                            egui::Tooltip::for_widget(&resp).show(|ui| ui.label(why));
                        }
                        if resp.clicked() {
                            let _ = app.run(cmd, json!({}));
                        }
                    }
                    if output_meters {
                        let (r, _) = ui.allocate_exact_size(vec2(22.0, 26.0), Sense::hover());
                        let m = app.main_meter;
                        crate::widgets::meter(ui, Rect::from_min_size(r.min, vec2(10.0, 26.0)), m.level[0], m.hold[0], m.clip);
                        crate::widgets::meter(
                            ui,
                            Rect::from_min_size(pos2(r.min.x + 12.0, r.min.y), vec2(10.0, 26.0)),
                            m.level[1],
                            m.hold[1],
                            m.clip,
                        );
                    }
                });
                let s = app.engine.session();
                let fmt = |x: i64| s.format_position(x, s.edit.main_counter);
                if counters {
                    ui.label(egui::RichText::new(fmt(app.position())).font(mono(20.0)).color(t.counter_text));
                }
                if expanded {
                    let e = s.edit.clone();
                    egui::Grid::new("tx_exp").num_columns(4).show(ui, |ui| {
                        ui.label(crate::localization::text("Start"));
                        ui.label(egui::RichText::new(fmt(e.selection.start)).font(mono(11.0)));
                        ui.label(crate::localization::text("Pre-roll"));
                        ui.label(
                            egui::RichText::new(crate::localized_format!("{seconds:.2} s", seconds = s.sample_rate.seconds(e.pre_roll)))
                                .font(mono(11.0)),
                        );
                        ui.end_row();
                        ui.label(crate::localization::text("End"));
                        ui.label(egui::RichText::new(fmt(e.selection.end)).font(mono(11.0)));
                        ui.label(crate::localization::text("Post-roll"));
                        ui.label(
                            egui::RichText::new(crate::localized_format!("{seconds:.2} s", seconds = s.sample_rate.seconds(e.post_roll)))
                                .font(mono(11.0)),
                        );
                        ui.end_row();
                    });
                }
                if midi_controls {
                    let (click, countoff, merge, loop_rec, prepost) = {
                        let e = &app.engine.session().edit;
                        (e.click, e.countoff, e.midi_merge, e.loop_record, e.pre_post_roll)
                    };
                    ui.horizontal(|ui| {
                        for (label, on, cmd) in [
                            ("Click", click, "options.click"),
                            ("Count Off", countoff, "options.countoff"),
                            ("MIDI Merge", merge, "options.midi_merge"),
                            ("Loop Rec", loop_rec, "options.loop_record"),
                            ("Pre/Post", prepost, "options.pre_post_roll"),
                        ] {
                            if ui.selectable_label(on, crate::localization::text(label)).clicked() {
                                let _ = app.run(cmd, json!({}));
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
            background.response.context_menu(|ui| crate::menus::transport_view_menu(app, ui));
        });
    app.ui.show_transport = open;
}

pub(super) fn big_counter(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_big_counter;
    if !open {
        return;
    }
    egui::Window::new(crate::localization::text("Big Counter"))
        .id(egui::Id::unique("Big Counter"))
        .open(&mut open)
        .default_size(vec2(520.0, 110.0))
        .show(ctx, |ui| {
            let s = app.engine.session();
            let txt = s.format_position(app.position(), s.edit.main_counter);
            let r = ui.available_rect_before_wrap();
            let t = Tokens::current();
            ui.painter().rect_filled(r, 4.0, t.big_counter_bg);
            ui.painter().text(r.center(), Align2::CENTER_CENTER, txt, mono((r.height() * 0.6).clamp(20.0, 120.0)), t.counter_text);
        });
    app.ui.show_big_counter = open;
}
