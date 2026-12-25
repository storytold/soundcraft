use super::{SoundApp, Ui, json, mono};
use crate::controls::EditorUi as _;

/// Id, number, name, location, length, kind and track of one memory location.
type Row = (soundcraft_model::MarkerId, u32, String, String, String, String, String);

/// A control the keyboard moves to is scrolled into view: the list may be wider than its window.
fn into_view(resp: &egui::Response) {
    if resp.gained_focus() {
        resp.scroll_to_me(None);
    }
}

/// One recallable memory-location row: number button, editable name, time, length, kind, the
/// track a track marker belongs to, then Edit (the full memory-location dialog) and delete.
/// Returns how wide the row is without its name field, which is `width` wide.
fn memory_location_row(app: &mut SoundApp, ui: &mut Ui, row: &Row, width: f32) -> f32 {
    let (id, n, name, loc, len, kind, track) = (row.0, row.1, row.2.as_str(), row.3.as_str(), row.4.as_str(), row.5.as_str(), row.6.as_str());
    // The recall button's name says which memory location it is, and the track a track marker is on.
    let recall = ui.action(n.to_string());
    let a11y = if track.is_empty() { format!("{n} {name}") } else { format!("{n} {name}, {track}") };
    let row_left = recall.rect.left();
    recall.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
    into_view(&recall);
    if recall.on_hover_text(crate::localization::text("Recall")).clicked() {
        let _ = app.run("markers.recall", json!({"number": n}));
    }
    let key = egui::Id::unique(("mem_name", n));
    let mut edit: String = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_else(|| name.to_string());
    let r = crate::widgets::named_text_field(
        // The grid offers a cell only what the column was, so the width has to be a minimum.
        ui.add(egui::TextEdit::singleline(&mut edit).desired_width(width).min_size(egui::vec2(width, 0.0))),
        crate::localization::text("Name"),
    );
    into_view(&r);
    if r.changed() {
        ui.ctx().memory_mut(|m| m.data.insert_temp(key, edit.clone()));
    }
    if r.lost_focus() {
        if edit != name {
            let _ = app.run("markers.edit", json!({"number": n, "rename": edit}));
        }
        // Drop the typed text even when it ended as it was, so a later rename shows here.
        ui.ctx().memory_mut(|m| m.data.remove::<String>(key));
    }
    let after = ui.caption(egui::RichText::new(loc).font(mono(11.0))).rect.left();
    let before = r.rect.left() - row_left + ui.spacing().item_spacing.x;
    ui.caption(egui::RichText::new(len).font(mono(11.0)));
    ui.caption(crate::localization::text(kind));
    ui.caption(track);
    let buttons = ui.horizontal(|ui| {
        // Every field of the location, track markers included, from the keyboard.
        let label = crate::localization::text("Edit");
        let edit = ui.action(label);
        let a11y = format!("{label} #{n} {name}");
        edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        into_view(&edit);
        if edit.clicked() {
            let _ = app.dialogs.open_edit_marker(&app.engine, id);
        }
        let delete = crate::widgets::close_button(ui, "Delete marker");
        let a11y = format!("{} #{n} {name}", crate::localization::text("Delete marker"));
        delete.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        into_view(&delete);
        if delete.clicked() {
            let _ = app.run("markers.delete", json!({"number": n}));
        }
    });
    ui.end_row();
    before + buttons.response.rect.right() - after
}

pub(crate) fn memory_locations(app: &mut SoundApp, ui: &mut Ui) {
    ui.horizontal(|ui| {
        // Both open the memory-location dialog; the location is added on its OK.
        if ui.action(crate::localization::text("+ Marker")).clicked() {
            app.dialogs.open_new_marker(&app.engine, soundcraft_model::MarkerKind::Marker, None, 1);
        }
        if ui.action(crate::localization::text("+ Selection")).clicked() {
            app.dialogs.open_new_marker(&app.engine, soundcraft_model::MarkerKind::Selection, None, 1);
        }
    });
    let rows: Vec<Row> = {
        let s = app.engine.session();
        let f = |x: i64| s.format_position(x, s.edit.main_counter);
        s.markers
            .iter()
            .map(|m| {
                let kind = match m.kind {
                    soundcraft_model::MarkerKind::Marker => "marker",
                    soundcraft_model::MarkerKind::Selection => "selection",
                    soundcraft_model::MarkerKind::None => "none",
                };
                let len = if m.kind == soundcraft_model::MarkerKind::Selection {
                    soundcraft_time::format_length(m.start, m.end - m.start, s.edit.main_counter, s.sample_rate, &s.tempo, s.frame_rate)
                } else {
                    String::new()
                };
                let track = m.track.and_then(|t| s.track(t)).map_or_else(String::new, |t| t.name.clone());
                (m.id, m.number, m.name.clone(), f(m.start), len, kind.to_string(), track)
            })
            .collect()
    };
    // The name field gives way when the row wouldn't fit the window, but keeps room for a short name,
    // also where the system's font is a wide one.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let least = (ui.fonts_mut(|f| f.glyph_width(&font, 'n')) * 7.0 + 12.0).clamp(64.0, 140.0);
    let key = ui.scope_id().with("mem_name_room");
    let room: f32 = ui.data(|d| d.get_temp(key)).unwrap_or(least);
    let width = room.clamp(least, 140.0);
    let list = egui::ScrollArea::both().show(ui, |ui| {
        let mut rest = 0.0_f32;
        egui::Grid::new("mem_grid").striped(true).num_columns(7).show(ui, |ui| {
            for h in ["#", "Name", "Location", "Length", "Type", "Track", ""] {
                ui.caption(egui::RichText::new(crate::localization::text(h)).strong());
            }
            ui.end_row();
            for row in &rows {
                rest = rest.max(memory_location_row(app, ui, row, width));
            }
        });
        rest
    });
    // What the rest of the row leaves for the name, for the next frame.
    let left = (list.inner_rect.width() - list.inner).floor();
    if left != room {
        ui.data_mut(|d| d.insert_temp(key, left));
        ui.ctx().request_repaint();
    }
}
