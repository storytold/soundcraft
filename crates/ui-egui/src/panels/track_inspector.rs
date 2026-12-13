use crate::SoundApp;
use crate::mix_window::{has_input_selector, input_name, insert_slot, instrument_slot, route_name, route_popup, send_slot, surround_panned};
use crate::theme::{Tokens, rgb};
use egui::{Sense, vec2};
use serde_json::json;
use soundcraft_model::{AutomationMode, INSERT_SLOTS, SEND_SLOTS, Track, TrackId, TrackKind};

pub(crate) fn track_inspector(app: &mut SoundApp, ctx: &egui::Context) {
    let mut open = app.ui.show_track_inspector;
    if open {
        egui::Window::new(crate::localization::text("Track Inspector"))
            .id(egui::Id::unique("Track Inspector"))
            .open(&mut open)
            .default_size(vec2(360.0, 520.0))
            .show(ctx, |ui| contents(app, ui));
    }
    app.ui.show_track_inspector = open;
}

fn contents(app: &mut SoundApp, ui: &mut egui::Ui) {
    let selection = app.engine.session().edit.selected_tracks.clone();
    let Some(id) = selection.first().copied() else {
        ui.label(crate::localization::text("Select a track to inspect."));
        return;
    };
    let Some(track) = app.engine.session().track(id).cloned() else {
        ui.label(crate::localization::text("The selected track no longer exists."));
        return;
    };
    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
        if selection.len() > 1 {
            ui.label(crate::localized_format!("Showing {track}; {count} tracks are selected.", track = track.name, count = selection.len()));
            ui.separator();
        }
        header(ui, &track);
        if track.kind != TrackKind::Video {
            ui.separator();
            io_section(app, ui, id, &track);
            ui.separator();
            mix_section(app, ui, id, &track);
            ui.separator();
            slot_sections(app, ui, &track);
        }
        ui.separator();
        comments_section(app, ui, id, &track);
    });
}

fn kind_label(kind: TrackKind) -> &'static str {
    match kind {
        TrackKind::Audio => "audio",
        TrackKind::Aux => "aux",
        TrackKind::Master => "master",
        TrackKind::Midi => "midi",
        TrackKind::Instrument => "instrument",
        TrackKind::Vca => "vca",
        TrackKind::Folder => "folder",
        TrackKind::Video => "video",
    }
}

fn header(ui: &mut egui::Ui, track: &Track) {
    let t = Tokens::current();
    ui.horizontal(|ui| {
        let (r, resp) = ui.allocate_exact_size(vec2(18.0, 18.0), Sense::hover());
        ui.painter().rect_filled(r.shrink(2.0), 3.0, rgb(track.color));
        ui.painter().rect_stroke(r.shrink(2.0), 3.0, egui::Stroke::new(1.0, t.border), egui::StrokeKind::Inside);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, false, crate::localized_format!("{name} track color", name = track.name)));
        ui.vertical(|ui| {
            ui.strong(&track.name);
            ui.label(format!("{} · {}", crate::localization::text(kind_label(track.kind)), crate::localization::text(track.format.label())));
        });
    });
    if track.hidden || track.inactive {
        ui.horizontal_wrapped(|ui| {
            if track.hidden {
                ui.label(crate::localization::text("Hidden"));
            }
            if track.inactive {
                ui.label(crate::localization::text("Inactive"));
            }
        });
    }
}

fn route_button(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, track: &Track, input: bool) {
    let value = if input { input_name(app, track) } else { route_name(app, &track.mixer.output) };
    let resp = ui.add(egui::Button::new(&value).min_size(vec2(210.0, 24.0)));
    let what = if input { crate::localization::text("Input") } else { crate::localization::text("Output") };
    let name = crate::localized_format!("{value}, {what} for {track}", value = value, what = what, track = track.name);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), name.clone()));
    route_popup(app, &resp, id, input);
}

fn io_section(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, track: &Track) {
    ui.strong(crate::localization::text("I / O"));
    egui::Grid::new(("track-inspector-io", id.0)).num_columns(2).striped(false).show(ui, |ui| {
        if has_input_selector(track.kind) {
            ui.label(crate::localization::text("Input"));
            route_button(app, ui, id, track, true);
            ui.end_row();
        }
        ui.label(crate::localization::text("Output"));
        route_button(app, ui, id, track, false);
        ui.end_row();
        ui.label(crate::localization::text("Automation"));
        let mode = track.mixer.automation_mode;
        let selected = crate::localization::text(mode.label());
        let combo = egui::ComboBox::from_id_salt(("track-inspector-automation", id.0)).selected_text(selected).show_ui(ui, |ui| {
            for m in AutomationMode::ALL {
                if ui.selectable_label(m == mode, crate::localization::text(m.label())).clicked() {
                    let _ = app.run("mix.automation_mode", json!({"track": id.0, "mode": m.label()}));
                }
            }
        });
        combo.response.accessible_name(crate::localized_format!("{mode}, automation mode for {track}", mode = selected, track = track.name));
        ui.end_row();
    });
}

fn toggle(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, track: &Track, label: &'static str, value: bool, command: &'static str) {
    let mut on = value;
    let text = crate::localization::text(label);
    let resp = crate::widgets::checkbox(ui, &mut on, text);
    resp.clone().accessible_name(crate::localized_format!("{label} for {track}", label = text, track = track.name));
    if resp.changed() {
        let _ = app.run(command, json!({"track": id.0, "value": on}));
    }
}

fn mix_section(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, track: &Track) {
    ui.strong(crate::localization::text("Mix"));
    let mut db = f64::from(track.mixer.volume_db);
    let volume =
        crate::widgets::FineSlider::new(&mut db, -144.0..=12.0).suffix(" dB").default_value(0.0).text(crate::localization::text("Volume")).show(ui);
    volume.clone().accessible_name(crate::localized_format!("Volume for {track}", track = track.name));
    if volume.changed() {
        app.gesture = Some(crate::Gesture::Fader { track: id, start_db: track.mixer.volume_db });
        let _ = app.engine.execute_merged("mix.volume", &json!({"track": id.0, "db": db as f32}), &format!("fader:{}", id.0));
    }

    if surround_panned(app, track) {
        surround_pan_section(app, ui, id, track);
    } else {
        stereo_pan_section(app, ui, id, track);
    }

    if matches!(track.kind, TrackKind::Audio | TrackKind::Aux) {
        let mut trim = f64::from(track.mixer.trim_db);
        let response = crate::widgets::FineSlider::new(&mut trim, -144.0..=24.0)
            .suffix(" dB")
            .default_value(0.0)
            .text(crate::localization::text("Input trim"))
            .show(ui);
        response.clone().accessible_name(crate::localized_format!("Input trim for {track}", track = track.name));
        if response.changed() {
            let _ = app.engine.execute_merged("mix.trim", &json!({"track": id.0, "db": trim as f32}), &format!("trim:{}", id.0));
        }
    }

    ui.horizontal_wrapped(|ui| {
        if track.kind != TrackKind::Master {
            toggle(app, ui, id, track, "Mute", track.mixer.mute, "mix.mute");
            toggle(app, ui, id, track, "Solo", track.mixer.solo, "mix.solo");
        }
        if track.kind.has_playlist() {
            toggle(app, ui, id, track, "Record enable", track.mixer.record_arm, "mix.record_arm");
            toggle(app, ui, id, track, "Input monitor", track.mixer.input_monitor, "mix.input_monitor");
        }
        if matches!(track.kind, TrackKind::Audio | TrackKind::Aux | TrackKind::Instrument | TrackKind::Master) {
            toggle(app, ui, id, track, "Phase invert", track.mixer.phase_invert, "mix.phase_invert");
        }
    });
}

fn stereo_pan_section(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, track: &Track) {
    if track.kind == TrackKind::Vca || track.mixer.pan.is_empty() {
        return;
    }
    for index in 0..track.mixer.pan.len().min(2) {
        let mut pan = f64::from(track.mixer.pan.get(index).copied().unwrap_or(0.0));
        let label = if track.mixer.pan.len() > 1 {
            crate::localized_format!("Pan {index}", index = index + 1)
        } else {
            crate::localization::text("Pan").to_owned()
        };
        let response = crate::widgets::FineSlider::new(&mut pan, -1.0..=1.0).default_value(0.0).text(&label).show(ui);
        response.clone().accessible_name(crate::localized_format!("Pan {index} for {track}", index = index + 1, track = track.name));
        if response.changed() {
            let _ =
                app.engine.execute_merged("mix.pan", &json!({"track": id.0, "pan": pan as f32, "index": index}), &format!("pan:{}:{index}", id.0));
        }
    }
}

fn surround_pan_section(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, track: &Track) {
    let pan = track.mixer.surround.unwrap_or_else(|| soundcraft_model::SurroundPan::from_stereo(track.mixer.pan.first().copied().unwrap_or(0.0)));
    for (label, value, key, range) in [
        ("Surround pan X", pan.x, "x", -1.0..=1.0),
        ("Surround pan Y", pan.y, "y", -1.0..=1.0),
        ("Surround divergence", pan.divergence, "divergence", 0.0..=1.0),
    ] {
        let mut value = f64::from(value);
        let label_text = crate::localization::text(label);
        let slider = crate::widgets::FineSlider::new(&mut value, range).text(label_text);
        let slider = if key == "divergence" { slider } else { slider.default_value(0.0) };
        let response = slider.show(ui);
        response.clone().accessible_name(crate::localized_format!("{label} for {track}", label = label_text, track = track.name));
        if response.changed() {
            let mut params = json!({"track": id.0});
            params[key] = json!(value as f32);
            let _ = app.engine.execute_merged("mix.surround_pan", &params, &format!("span:{}", id.0));
        }
    }
}

fn slot_sections(app: &mut SoundApp, ui: &mut egui::Ui, track: &Track) {
    if track.kind == TrackKind::Instrument {
        ui.strong(crate::localization::text("INSTRUMENT"));
        let width = ui.available_width();
        let (rect, _) = ui.allocate_exact_size(vec2(width, 15.0), Sense::hover());
        instrument_slot(app, ui, track, rect);
        ui.add_space(6.0);
    }
    slot_pair(app, ui, track, false);
    ui.add_space(6.0);
    slot_pair(app, ui, track, true);
}

fn slot_pair(app: &mut SoundApp, ui: &mut egui::Ui, track: &Track, sends: bool) {
    let slots = if sends { SEND_SLOTS } else { INSERT_SLOTS };
    let half = slots / 2;
    let width = ((ui.available_width() - 8.0) / 2.0).max(30.0);
    let titles = if sends { ("SENDS A-E", "SENDS F-J") } else { ("INSERTS A-E", "INSERTS F-J") };
    ui.horizontal(|ui| {
        slot_column(app, ui, track, sends, 0..half, width, titles.0);
        ui.add_space(8.0);
        slot_column(app, ui, track, sends, half..slots, width, titles.1);
    });
}

fn slot_column(app: &mut SoundApp, ui: &mut egui::Ui, track: &Track, sends: bool, slots: std::ops::Range<usize>, width: f32, title: &'static str) {
    ui.vertical(|ui| {
        ui.label(crate::localization::text(title));
        for slot in slots {
            let (rect, _) = ui.allocate_exact_size(vec2(width, 15.0), Sense::hover());
            if sends {
                send_slot(app, ui, track, slot, rect);
            } else {
                insert_slot(app, ui, track, slot, rect);
            }
        }
    });
}

fn comments_section(app: &mut SoundApp, ui: &mut egui::Ui, id: TrackId, track: &Track) {
    ui.strong(crate::localization::text("Comments"));
    let mut comments = track.comments.clone();
    let response = crate::widgets::named_text_field(
        ui.add(egui::TextEdit::multiline(&mut comments).desired_width(ui.available_width()).desired_rows(3)),
        &crate::localized_format!("Comments for {track}", track = track.name),
    );
    if response.changed() {
        let _ = app.engine.execute_merged("track.comments", &json!({"track": id.0, "comments": comments}), &format!("comments:{}", id.0));
    }
}
