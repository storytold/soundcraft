use super::modifiers::OPEN_EXTRA_WINDOW;
use super::plugin_menu::{instrument_menu, many_tracks_hint, plugin_info, plugin_menu};
use super::{Align2, Color32, Rect, Sense, SoundApp, Stroke, Tokens, Track, Ui, bold, groove, json, pos2, raised_key, shade, vec2};

/// An instrument track's INSTRUMENT row: a click on a set instrument opens its plugin window as an
/// insert's click does (see `insert_slot`); right-click (or click, when none is set) picks another
/// instrument. Dropping an audio file on it loads the sampler.
pub(crate) fn instrument_slot(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let t = Tokens::current();
    let (id, slot) = (track.id, soundcraft_mix::INSTRUMENT_SLOT);
    let ins = track.instrument.as_ref();
    let info = ins.and_then(|i| plugin_info(&i.plugin));
    let resp = ui.interact(r, ui.scope_id().with(("instrument", id.0)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localized_format!("Instrument for {}", track.name)));
    match info {
        Some(info) => used_slot(ui.painter(), r, t.slot_face, Mark::Dot, info.short_name, t.text, None),
        None => empty_slot(ui.painter(), r, resp.hovered(), Mark::Dot),
    }
    let used = ins.is_some();
    if used {
        crate::plugin_windows::slot_drawn(app, &resp);
    }
    if resp.clicked() && used {
        let keep = OPEN_EXTRA_WINDOW.held(ui.input(|i| i.modifiers));
        crate::plugin_windows::slot_click(app, (id, slot), keep, resp.id);
    }
    let menu_resp =
        if used { resp.clone().on_hover_text(crate::localization::text("Click: open instrument · right-click: change")) } else { resp.clone() };
    let popup = if used { egui::Popup::context_menu(&menu_resp) } else { egui::Popup::menu(&menu_resp) };
    let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    if popup.show(|ui| instrument_menu(app, ui, id)).is_some() {
        app.ui.plugin_window_focus.menu_slot = Some(((id, slot), resp.id));
    }
    crate::sampler_window::drop_target(app, ui.ctx(), r, id);
}

/// What a plugin slot shows at its left: a dot for inserts, the send's letter, or an arrow for
/// a send on a short track.
#[derive(Clone, Copy)]
pub(super) enum Mark {
    Dot,
    Letter(char),
    Arrow,
}

/// Slots narrower than this are a short track's squares: a mark, no name.
pub(super) const COMPACT_SLOT: f32 = 30.0;

const NAME_SIZE: f32 = 9.5;

fn draw_mark(p: &egui::Painter, r: Rect, mark: Mark, color: Color32) {
    let at = r.min + vec2(4.75, 4.75);
    match mark {
        Mark::Dot => {
            p.circle_filled(at, 2.0, color);
        }
        Mark::Letter(l) => {
            p.text(pos2(r.min.x + 2.5, r.center().y), Align2::LEFT_CENTER, l, bold(NAME_SIZE), color);
        }
        Mark::Arrow => {
            let at = at + vec2(0.0, 0.5);
            p.rect_filled(Rect::from_min_max(at + vec2(-2.5, -1.5), at + vec2(0.0, 1.5)), 0.0, color);
            p.add(egui::Shape::convex_polygon(vec![at + vec2(-0.5, -3.5), at + vec2(2.75, 0.0), at + vec2(-0.5, 3.5)], color, Stroke::NONE));
        }
    }
}

pub(super) fn empty_slot(p: &egui::Painter, r: Rect, hovered: bool, mark: Mark) {
    let t = Tokens::current();
    p.rect_filled(r, 2.0, if hovered { shade(t.slot_empty, 0.06) } else { t.slot_empty });
    let color = if matches!(mark, Mark::Letter(_)) { t.slot_mark.lerp_to_gamma(t.text, 0.55) } else { t.slot_mark };
    draw_mark(p, r, mark, color);
}

/// A used slot, a button a point bigger than the empty cell: the mark, a groove, the name
/// centred, and for sends a level box at the right. It doesn't brighten on hover, which would
/// cost its name contrast.
pub(super) fn used_slot(p: &egui::Painter, r: Rect, faces: [Color32; 2], mark: Mark, name: &str, color: Color32, level: Option<f32>) {
    let t = Tokens::current();
    let outer = r.expand(1.0);
    let top = raised_key(p, outer, faces, false);
    draw_mark(p, r, mark, if matches!(mark, Mark::Dot) { t.slot_mark.lerp_to_gamma(color, 0.35) } else { color });
    if r.width() < COMPACT_SLOT {
        return;
    }
    let groove_x = r.min.x + 10.5;
    groove(p, groove_x, r.y_range(), top);
    let mut text = r.with_min_x(groove_x + 1.5);
    if let Some(k) = level {
        let well = level_icon(r);
        p.rect_filled(well, 1.0, Color32::BLACK);
        let inner = well.shrink(1.0);
        p.rect_filled(inner, 0.0, Color32::from_rgb(36, 38, 8));
        p.rect_filled(inner.with_min_y(inner.max.y - inner.height() * k.clamp(0.0, 1.0)), 0.0, Color32::from_rgb(51, 49, 11));
        text.max.x = well.min.x - 1.0;
    }
    let g = p.layout_no_wrap(name.to_string(), bold(NAME_SIZE), color);
    let x = if g.size().x <= text.width() { text.center().x - g.size().x / 2.0 } else { text.min.x + 1.0 };
    p.with_clip_rect(text).galley(pos2(x, text.center().y - g.size().y / 2.0), g, color);
}

/// A used send's level icon: the small fader at the right of its slot.
pub(super) fn level_icon(r: Rect) -> Rect {
    let outer = r.expand(1.0);
    Rect::from_min_max(pos2(outer.max.x - 9.0, outer.min.y + 2.0), pos2(outer.max.x - 4.0, outer.max.y - 2.0))
}

/// Draw one insert slot. Clicking a filled slot shows its plugin in the reusable window, or closes
/// that window when it shows this slot; Shift-click keeps an extra window; Cmd/Ctrl-click toggles bypass.
pub(crate) fn insert_slot(app: &mut SoundApp, ui: &mut Ui, track: &Track, slot: usize, r: Rect) {
    let t = Tokens::current();
    let id = track.id;
    let ins = track.mixer.inserts.get(slot).cloned().flatten();
    let resp = ui.interact(r, ui.scope_id().with(("ins", id.0, slot)), Sense::click());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localized_format!("Insert {} for {}", (b'A' + slot as u8) as char, track.name))
    });
    let info = ins.as_ref().and_then(|i| plugin_info(&i.plugin));
    let name = ins.as_ref().map(|i| info.map_or(i.plugin.as_str(), |p| p.short_name)).unwrap_or_default();
    match &ins {
        None => empty_slot(ui.painter(), r, resp.hovered(), Mark::Dot),
        Some(i) => {
            let faces = if i.bypass { t.slot_bypassed } else { t.slot_face };
            let color = if info.is_some() { t.text } else { t.text_dim };
            used_slot(ui.painter(), r, faces, Mark::Dot, name, color, None);
        }
    }
    if ins.is_some() {
        crate::plugin_windows::slot_drawn(app, &resp);
    }
    if resp.clicked() && ins.is_some() {
        if ui.input(|i| i.modifiers.command) {
            let _ = app.run("mix.insert_bypass", json!({"track": id.0, "slot": slot}));
        } else {
            let keep = OPEN_EXTRA_WINDOW.held(ui.input(|i| i.modifiers));
            crate::plugin_windows::slot_click(app, (id, slot), keep, resp.id);
        }
    }
    // Built only when asked for: the description while an accessibility client listens, the tooltip
    // on hover. Every strip draws ten of these slots each pass.
    let mac = ui.ctx().os().is_mac();
    let _ = ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(many_tracks_hint(mac)));
    let menu_resp = resp.clone().on_hover_ui(|ui| {
        let many = many_tracks_hint(mac);
        let tip = match &ins {
            None => crate::localized_format!("Click to choose a plugin. {many}", many = many),
            Some(_) => crate::localized_format!(
                "{name}: click to open or close · Shift-click to keep an extra window · {cmd}click to bypass · right-click to change. {many}",
                name = name,
                cmd = if mac { "⌘" } else { "Ctrl+" },
                many = many
            ),
        };
        ui.label(tip);
    });
    // A used slot's menu is a right-click away; Shift+F10 on the focused slot opens it from the keyboard,
    // under the slot, as the platforms' context-menu shortcut does.
    let popup_id = egui::Popup::default_response_id(&menu_resp);
    let keyed = popup_id.with("keyboard");
    let by_keyboard = ins.is_some() && resp.has_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10));
    if by_keyboard || resp.secondary_clicked() {
        ui.data_mut(|d| d.insert_temp(keyed, by_keyboard));
    }
    let keyboard_menu = by_keyboard || (egui::Popup::is_id_open(ui.ctx(), popup_id) && ui.data(|d| d.get_temp(keyed).unwrap_or(false)));
    let popup = if ins.is_none() {
        egui::Popup::menu(&menu_resp)
    } else if keyboard_menu {
        egui::Popup::menu(&menu_resp).open_memory(by_keyboard.then_some(egui::SetOpenCommand::Bool(true)))
    } else {
        egui::Popup::context_menu(&menu_resp)
    };
    let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    if popup.show(|ui| plugin_menu(app, ui, id, slot, ins.is_some())).is_some() {
        app.ui.plugin_window_focus.menu_slot = Some(((id, slot), resp.id));
    }
}
