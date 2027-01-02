use super::{SoundApp, Ui, json, mono};
use crate::controls::EditorUi as _;
use crate::widgets::follow_focus;

/// Deferred engine action triggered from a visible memory-location row.
enum MemoryAction {
    Recall(u32),
    Rename(u32, String),
    Edit(soundcraft_model::MarkerId),
    Delete(u32),
}

/// Fixed column widths for the virtualized Memory Locations list.
struct Columns {
    num: f32,
    name: f32,
    loc: f32,
    len: f32,
    kind: f32,
    track: f32,
    actions: f32,
}

/// Fixed-width cell for virtualized memory-location rows.
fn cell<R>(ui: &mut Ui, width: f32, height: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.allocate_ui_with_layout(egui::vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_width(width);
        ui.set_max_width(width);
        add(ui)
    })
    .inner
}

/// Fixed column widths derived from font metrics, the active time counter, and distinct track names
/// referenced by track markers — without formatting every memory location.
fn column_widths(ui: &mut Ui, s: &soundcraft_model::Session, avail: f32) -> Columns {
    let measure_body = |text: egui::WidgetText| text.into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x;
    let measure_btn = |text: &str| {
        egui::WidgetText::from(text).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Button).size().x
            + 2.0 * ui.spacing().button_padding.x
    };
    let header_w = |label: &str| measure_body(egui::RichText::new(crate::localization::text(label)).strong().into());

    let counter = s.edit.main_counter;
    let bars_beats_len = |start: soundcraft_time::Samples, span: soundcraft_time::Samples| {
        let t0 = s.tempo.samples_to_ticks(start, s.sample_rate);
        let t1 = s.tempo.samples_to_ticks(start.saturating_add(span), s.sample_rate);
        let m = s.tempo.meter_at_tick(t0);
        let d = t1.saturating_sub(t0).max(0);
        let tpb = m.ticks_per_bar().max(1);
        let beat = m.ticks_per_beat().max(1);
        let rem = d % tpb;
        (d / tpb, rem / beat, rem % beat)
    };

    let mut max_num = 1u32;
    let baseline_pos = s.sample_rate.samples(3600.0);
    let mut max_pos = baseline_pos;
    let baseline_bb = s.tempo.bar_beat_at(baseline_pos, s.sample_rate);
    let mut loc_neg = baseline_bb.bar < 0;
    let mut loc_bars = baseline_bb.bar.unsigned_abs();
    let mut loc_beats = baseline_bb.beat;
    let mut loc_ticks = baseline_bb.tick;
    let (mut len_bars, mut len_beats, mut len_ticks) = bars_beats_len(0, s.sample_rate.samples(60.0));
    let mut longest_selection: Option<(soundcraft_time::Samples, soundcraft_time::Samples)> = None;
    let mut has_selection = false;
    let mut has_none = false;
    let mut tracks = Vec::new();
    for m in &s.markers {
        max_num = max_num.max(m.number);
        max_pos = max_pos.max(m.start);
        if counter == soundcraft_time::TimeFormat::BarsBeats {
            let bb = s.tempo.bar_beat_at(m.start, s.sample_rate);
            loc_neg |= bb.bar < 0;
            loc_bars = loc_bars.max(bb.bar.unsigned_abs());
            loc_beats = loc_beats.max(bb.beat);
            loc_ticks = loc_ticks.max(bb.tick);
        }
        if m.kind == soundcraft_model::MarkerKind::Selection {
            has_selection = true;
            let span = m.end.saturating_sub(m.start).max(0);
            if counter == soundcraft_time::TimeFormat::BarsBeats {
                let (b, bt, tk) = bars_beats_len(m.start, span);
                len_bars = len_bars.max(b);
                len_beats = len_beats.max(bt);
                len_ticks = len_ticks.max(tk);
            } else if longest_selection.is_none_or(|(_, best)| span >= best) {
                longest_selection = Some((m.start, span));
            }
        }
        has_none |= m.kind == soundcraft_model::MarkerKind::None;
        if let Some(tid) = m.track
            && !tracks.contains(&tid)
        {
            tracks.push(tid);
        }
    }

    let digits = (max_num.checked_ilog10().unwrap_or(0) as usize + 1).max(2);
    let btn_font = egui::TextStyle::Button.resolve(ui.style());
    let widest_digit =
        ('0'..='9').max_by(|a, b| ui.fonts_mut(|f| f.glyph_width(&btn_font, *a).total_cmp(&f.glyph_width(&btn_font, *b)))).unwrap_or('9');
    let num_sample: String = std::iter::repeat_n(widest_digit, digits).collect();
    let num = header_w("#").max(measure_btn(&num_sample));

    // Representative width for the active counter format, widened for any longer position or selection in the session.
    // For Bars|Beats, measure a synthetic sample combining the independent maxima of bars, beats, and ticks so a row
    // with more beat digits (e.g. `22| 11| 000` in 12/8) never overflows a column sized for `25| 1| 000`.
    let sample_pos = if counter == soundcraft_time::TimeFormat::BarsBeats {
        format!("{}{loc_bars}| {loc_beats}| {loc_ticks:03}", if loc_neg { "-" } else { "" })
    } else {
        s.format_position(max_pos, counter)
    };
    let loc = header_w("Location").max(measure_body(egui::RichText::new(sample_pos).font(mono(11.0)).into()));

    let len = if has_selection {
        let measure_len = |text| measure_body(egui::RichText::new(text).font(mono(11.0)).into());
        if counter == soundcraft_time::TimeFormat::BarsBeats {
            let sample_len = format!("{len_bars}| {len_beats}| {len_ticks:03}");
            header_w("Length").max(measure_len(sample_len))
        } else if let Some((start, span)) = longest_selection {
            let baseline = soundcraft_time::format_length(0, s.sample_rate.samples(60.0), counter, s.sample_rate, &s.tempo, s.frame_rate);
            let longest = soundcraft_time::format_length(start, span, counter, s.sample_rate, &s.tempo, s.frame_rate);
            header_w("Length").max(measure_len(baseline)).max(measure_len(longest))
        } else {
            header_w("Length")
        }
    } else {
        header_w("Length")
    };

    let mut kind = header_w("Type").max(measure_body(crate::localization::text("marker").into()));
    if has_selection {
        kind = kind.max(measure_body(crate::localization::text("selection").into()));
    }
    if has_none {
        kind = kind.max(measure_body(crate::localization::text("none").into()));
    }

    let mut track = header_w("Track");
    for tid in tracks {
        if let Some(t) = s.track(tid) {
            track = track.max(measure_body(t.name.as_str().into()));
        }
    }

    let gap = ui.spacing().item_spacing.x;
    let close_w = crate::widgets::close_button_size(ui).x.max(ui.spacing().interact_size.y) + 4.0;
    let actions = measure_btn(crate::localization::text("Edit")) + gap + close_w;

    // The name field gives way when the row wouldn't fit the window, but keeps room for a short name,
    // also where the system's font is a wide one.
    let font = egui::TextStyle::Body.resolve(ui.style());
    let least = (ui.fonts_mut(|f| f.glyph_width(&font, 'n')) * 7.0 + 12.0).clamp(64.0, 140.0);
    let fixed_and_gaps = num + loc + len + kind + track + actions + 6.0 * gap;
    let name = (avail - fixed_and_gaps).floor().clamp(least, 140.0);

    Columns { num, name, loc, len, kind, track, actions }
}

/// One memory-location row: number button, editable name, time, length, kind, track, Edit and delete. Says whether the
/// keyboard focus is in it.
fn draw_row(
    ui: &mut Ui,
    s: &soundcraft_model::Session,
    m: &soundcraft_model::MemoryLocation,
    cols: &Columns,
    row_height: f32,
    actions: &mut Vec<MemoryAction>,
) -> bool {
    let mut focused = false;
    let n = m.number;
    let name = m.name.as_str();
    let track = m.track.and_then(|t| s.track(t)).map_or("", |t| t.name.as_str());
    let loc = s.format_position(m.start, s.edit.main_counter);
    let len = if m.kind == soundcraft_model::MarkerKind::Selection {
        soundcraft_time::format_length(m.start, m.end - m.start, s.edit.main_counter, s.sample_rate, &s.tempo, s.frame_rate)
    } else {
        String::new()
    };
    let kind = match m.kind {
        soundcraft_model::MarkerKind::Marker => "marker",
        soundcraft_model::MarkerKind::Selection => "selection",
        soundcraft_model::MarkerKind::None => "none",
    };

    cell(ui, cols.num, row_height, |ui| {
        // The recall button's name says which memory location it is, and the track a track marker is on.
        let recall = ui.action(n.to_string());
        let a11y = if track.is_empty() { format!("{n} {name}") } else { format!("{n} {name}, {track}") };
        recall.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        focused |= follow_focus(&recall);
        if recall.on_hover_text(crate::localization::text("Recall")).clicked() {
            actions.push(MemoryAction::Recall(n));
        }
    });
    cell(ui, cols.name, row_height, |ui| {
        let key = egui::Id::unique(("mem_name", n));
        let mut edit: String = ui.ctx().memory(|mem| mem.data.get_temp(key)).unwrap_or_else(|| name.to_string());
        let r = crate::widgets::named_text_field(
            ui.add(egui::TextEdit::singleline(&mut edit).desired_width(cols.name).min_size(egui::vec2(cols.name, 0.0))),
            crate::localization::text("Name"),
        );
        focused |= follow_focus(&r);
        if r.changed() {
            ui.ctx().memory_mut(|mem| mem.data.insert_temp(key, edit.clone()));
        }
        if r.lost_focus() {
            if edit != name {
                actions.push(MemoryAction::Rename(n, edit));
            }
            // Drop the typed text even when it ended as it was, so a later rename shows here.
            ui.ctx().memory_mut(|mem| mem.data.remove::<String>(key));
        }
    });
    cell(ui, cols.loc, row_height, |ui| {
        ui.add(crate::controls::report_text(egui::RichText::new(loc).font(mono(11.0))));
    });
    cell(ui, cols.len, row_height, |ui| {
        ui.add(crate::controls::report_text(egui::RichText::new(len).font(mono(11.0))));
    });
    cell(ui, cols.kind, row_height, |ui| {
        ui.caption(crate::localization::text(kind));
    });
    cell(ui, cols.track, row_height, |ui| {
        ui.add(crate::controls::report_text(track));
    });
    cell(ui, cols.actions, row_height, |ui| {
        // Every field of the location, track markers included, from the keyboard.
        let label = crate::localization::text("Edit");
        let edit = ui.action(label);
        let a11y = format!("{label} #{n} {name}");
        edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        focused |= follow_focus(&edit);
        if edit.clicked() {
            actions.push(MemoryAction::Edit(m.id));
        }
        let delete = crate::widgets::close_button(ui, "Delete marker");
        let a11y = format!("{} #{n} {name}", crate::localization::text("Delete marker"));
        delete.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &a11y));
        focused |= follow_focus(&delete);
        if delete.clicked() {
            actions.push(MemoryAction::Delete(n));
        }
    });
    focused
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
    let mut actions = Vec::new();
    {
        let s = app.engine.session();
        let avail = ui.available_width();
        let cols = column_widths(ui, s, avail);
        let button_h = ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y;
        let body_h = ui.text_style_height(&egui::TextStyle::Body) + 4.0;
        let row_height = crate::widgets::close_button_size(ui).y.max(ui.spacing().interact_size.y).max(button_h).max(body_h);
        let headers = [
            ("#", cols.num),
            ("Name", cols.name),
            ("Location", cols.loc),
            ("Length", cols.len),
            ("Type", cols.kind),
            ("Track", cols.track),
            ("", cols.actions),
        ];
        let total_width = cols.num + cols.name + cols.loc + cols.len + cols.kind + cols.track + cols.actions + 6.0 * ui.spacing().item_spacing.x;
        let area = egui::ScrollArea::both().id_salt("mem_scroll");
        crate::widgets::long_list(ui, area, row_height, s.markers.len() + 1, |ui, row_index| {
            ui.set_min_width(total_width);
            let Some(index) = row_index.checked_sub(1) else {
                ui.horizontal(|ui| {
                    for (h, w) in headers {
                        cell(ui, w, row_height, |ui| {
                            ui.caption(egui::RichText::new(crate::localization::text(h)).strong());
                        });
                    }
                });
                return false;
            };
            let m = &s.markers[index];
            ui.push_id(index, |ui| {
                let bg = (index % 2 == 1).then(|| ui.painter().add(egui::Shape::Noop));
                let row = ui.horizontal(|ui| draw_row(ui, s, m, &cols, row_height, &mut actions));
                if let Some(bg) = bg {
                    ui.painter().set(bg, egui::Shape::rect_filled(row.response.rect, 0.0, ui.visuals().faint_bg_color));
                }
                row.inner
            })
            .inner
        });
    }
    for action in actions {
        match action {
            MemoryAction::Recall(n) => {
                let _ = app.run("markers.recall", json!({"number": n}));
            }
            MemoryAction::Rename(n, edit) => {
                let _ = app.run("markers.edit", json!({"number": n, "rename": edit}));
            }
            MemoryAction::Edit(id) => {
                let _ = app.dialogs.open_edit_marker(&app.engine, id);
            }
            MemoryAction::Delete(n) => {
                let _ = app.run("markers.delete", json!({"number": n}));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable;

    #[test]
    fn a_large_memory_locations_list_builds_only_visible_rows() {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, crate::Services::default());
        for i in 1..=300u32 {
            app.run("markers.add", json!({"number": i, "name": format!("Loc {i}"), "at": i64::from(i) * 48_000})).unwrap();
        }
        let mut h = egui_kittest::Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(480.0, 280.0))
            .build_ui_state(|ui, app: &mut SoundApp| memory_locations(app, ui), app);
        h.run_steps(4);
        let shown = h.query_all_by_role_and_label(egui::accesskit::Role::TextInput, "Name").count();
        assert!(shown > 0 && shown < 40, "expected only visible memory rows to be built, built {shown} of 300");
    }
}
