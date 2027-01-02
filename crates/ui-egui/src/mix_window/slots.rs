use super::modifiers::{self, BypassClick, BypassDrag, OPEN_EXTRA_WINDOW};
use super::plugin_menu::{
    held_name, held_text, hosts_instrument, instrument_menu, plugin_info, plugin_menu, plugin_menu_with_search, quick_menu_many_tracks_hint,
};
use super::slot_copy::{SlotKind, keyboard};
use super::{Align2, Color32, Rect, Sense, SoundApp, Stroke, StrokeKind, Tokens, Track, Ui, bold, groove, json, pos2, raised_key, shade, vec2};
use crate::controls::EditorUi as _;
use crate::widgets::show_focus;
use egui::Pos2;
use soundcraft_model::{INSERT_SLOTS, TrackId};

/// An instrument or MIDI track's INSTRUMENT row: a click on a set instrument opens its plugin window as an
/// insert's click does (see `insert_slot`); right-click (or click, when none is set) picks another
/// instrument. Dropping an audio file on it loads the sampler.
pub(crate) fn instrument_slot(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let t = Tokens::current();
    let (id, slot) = (track.id, soundcraft_mix::INSTRUMENT_SLOT);
    let ins = track.instrument.as_ref();
    let held = ins.filter(|i| plugin_info(&i.plugin).is_none()).and_then(|i| held_name(&i.plugin));
    let enabled = ui.is_enabled() && !track.inactive;
    let sense = if enabled { super::insert_drag::sense(ins.is_some()) } else { Sense::hover() };
    let resp = ui.interact(r, ui.scope_id().with(("instrument", id.0)), sense);
    let shown = ins.map(shown_name);
    // A filled slot's name starts with the plugin name it shows.
    let whose = crate::localized_format!("Instrument for {}", track.name);
    let name = held.as_deref().or(shown).map_or_else(|| whose.clone(), |name| format!("{name}, {whose}"));
    resp.widget_info(|| {
        let mut w = egui::WidgetInfo::labeled(egui::Role::Button, enabled, &name);
        w.current_text_value = held.as_ref().map(|name| crate::localized_format!("{}, switched off after a crash", name));
        w
    });
    let faces = if held.is_some() { t.slot_bypassed } else { t.slot_face }.map(|f| dimmed(f, t.slot_empty, enabled));
    let color = if enabled { t.text } else { t.text_dim };
    match held.as_deref().or(shown) {
        Some(name) => used_slot(ui.painter(), r, faces, Mark::Dot, name, color, None),
        None => empty_slot(ui, r, enabled && resp.hovered(), Mark::Dot, app.surface_brightness().empty_slots),
    }
    if !enabled {
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&resp));
        return;
    }
    show_focus(ui.painter(), r, &resp);
    let used = ins.is_some();
    if used {
        crate::plugin_windows::slot_drawn(app, (id, slot), &resp);
    }
    if resp.clicked() && used {
        let keep = OPEN_EXTRA_WINDOW.held(ui.input(|i| i.modifiers));
        crate::plugin_windows::slot_click(app, (id, slot), keep, resp.id);
    }
    super::instrument_drag::drag_and_drop(app, ui, &resp, r, crate::InstrumentDrag { track: id }, used);
    let menu_resp = if let Some(name) = &held {
        resp.clone().on_hover_text(held_text(name))
    } else if let Some(plugin) = ins {
        let alt = if ui.ctx().os().is_mac() { "⌥" } else { "Alt+" };
        let help = crate::localized_format!(
            "Click: open instrument · right-click: change · drag to another instrument or MIDI track to move it · {alt}drag to copy it",
            alt = alt
        );
        // The slot has the short name, and cuts a long id off.
        resp.clone().on_hover_text(format!("{}\n{help}", full_name(plugin)))
    } else {
        resp.clone()
    };
    // A used slot's click opens its instrument's window, so its menu is a right-click away; from the keyboard,
    // Shift+F10 or the Menu key opens that menu under the slot instead of at the pointer.
    let by_key_id = resp.id.with("menu-by-key");
    let key_open = used
        && resp.has_focus()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10) || i.consume_key(egui::Modifiers::NONE, egui::Key::Menu));
    if key_open {
        ui.ctx().data_mut(|d| d.insert_temp(by_key_id, true));
    }
    let by_key = ui.ctx().data(|d| d.get_temp::<bool>(by_key_id)).unwrap_or(false);
    let popup = if by_key {
        egui::Popup::menu(&menu_resp).open_memory(key_open.then_some(egui::SetOpenCommand::Bool(true)))
    } else if used {
        egui::Popup::context_menu(&menu_resp)
    } else {
        egui::Popup::menu(&menu_resp)
    };
    let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    // Read before the menu runs, which may take the key.
    let escape = by_key && ui.input(|i| i.key_pressed(egui::Key::Escape));
    let escape_id = resp.id.with("menu-by-key-escape");
    if escape {
        ui.ctx().data_mut(|d| d.insert_temp(escape_id, true));
    }
    let shown = popup.show(|ui| instrument_menu(app, ui, id));
    if shown.is_some() {
        app.ui.plugin_window_focus.menu_slot = Some(((id, slot), resp.id));
    }
    if by_key && shown.is_none() {
        // Escape gives the keyboard back to the slot, so its keys work again; a click elsewhere keeps
        // the focus where it went.
        let escaped = ui.ctx().data_mut(|d| d.remove_temp::<bool>(escape_id)).unwrap_or(false);
        if escaped {
            resp.request_focus();
        }
        ui.ctx().data_mut(|d| d.remove_temp::<bool>(by_key_id));
    } else if !escape {
        // An Escape the menu kept open (it cleared the search) counts no longer.
        ui.ctx().data_mut(|d| d.remove_temp::<bool>(escape_id));
    }
    crate::sampler_window::drop_target(app, ui.ctx(), ui.layer_id(), r, id);
    crate::plugin_browser::drop_target(app, ui, &resp, crate::plugin_browser::DropTarget::Instrument(id));
}

/// What the slot of `plugin` shows: its short name, or its id when it isn't installed here.
pub(crate) fn shown_name(plugin: &soundcraft_model::Insert) -> &str {
    plugin_info(&plugin.plugin).map_or(plugin.plugin.as_str(), |info| info.short_name)
}

/// The whole name of `plugin`, for a hover text: its id when it isn't installed here.
pub(crate) fn full_name(plugin: &soundcraft_model::Insert) -> &str {
    plugin_info(&plugin.plugin).map_or(plugin.plugin.as_str(), |info| info.name)
}

/// What a plugin slot shows at its left: a dot for inserts, the send's letter, or an arrow for
/// a send on a short track.
#[derive(Clone, Copy)]
pub(super) enum Mark {
    Dot,
    Send { letter: Option<char>, pre_fader: bool, muted: bool, enabled: bool },
}

/// Slots narrower than this are a short track's squares: a mark, no name.
pub(super) const COMPACT_SLOT: f32 = 30.0;

const NAME_SIZE: f32 = 9.5;

/// A used slot's colour: a slot that cannot be used keeps its look, dimmed toward `to`.
pub(crate) fn dimmed(c: Color32, to: Color32, enabled: bool) -> Color32 {
    if enabled { c } else { c.lerp_to_gamma(to, 0.55) }
}

/// Adjust the drawn face of an active slot and keep its label readable against the new gradient.
pub(super) fn brighten_active_slot(faces: [Color32; 2], ink: Color32, brightness: i8) -> ([Color32; 2], Color32) {
    if brightness == 0 {
        return (faces, ink);
    }
    let faces = faces.map(|fill| crate::look::shade_surface(fill, brightness));
    let background = faces[0].lerp_to_gamma(faces[1], 0.5);
    let ink = crate::look::tcp_control_ink(ink, background);
    (faces, ink)
}

/// The width of a slot's mark, left of its groove: an insert's dot is a button of its own there.
const DOT_WIDTH: f32 = 10.5;

fn draw_mark(p: &egui::Painter, r: Rect, mark: Mark, color: Color32) {
    let at = r.min + vec2(4.75, 4.75);
    match mark {
        Mark::Dot => {
            p.circle_filled(at, 2.0, color);
        }
        Mark::Send { letter, pre_fader, muted, enabled } => {
            let t = Tokens::current();
            if pre_fader {
                // The compact arrow keeps its mute colour above a separate pre-fader stripe.
                let field = if letter.is_some() {
                    r.with_max_x(r.min.x + 10.0)
                } else {
                    Rect::from_min_max(r.left_bottom() + vec2(1.0, -5.0), r.right_bottom() + vec2(-1.0, -1.5))
                };
                // Keep the blue cue as an outline when the mute ink needs a dark field.
                let (fill, border) = if muted && letter.is_some() { (Color32::BLACK, t.slot_pre_fader) } else { (t.slot_pre_fader, t.accent_dark) };
                p.rect(field, 1.0, fill, Stroke::new(1.0, border), StrokeKind::Inside);
            }
            if let Some(letter) = letter {
                // A muted pre-fader letter stands on black, whatever the slot under it.
                let ink = match (pre_fader, muted) {
                    (true, false) => t.text_dark,
                    (true, true) => crate::theme::mute_on_black(&t, enabled),
                    _ => color,
                };
                p.text(pos2(r.min.x + 2.5, r.center().y), Align2::LEFT_CENTER, letter, bold(NAME_SIZE), ink);
            } else {
                let at = at + vec2(0.0, 0.5);
                p.rect_filled(Rect::from_min_max(at + vec2(-2.5, -1.5), at + vec2(0.0, 1.5)), 0.0, color);
                p.add(egui::Shape::convex_polygon(vec![at + vec2(-0.5, -3.5), at + vec2(2.75, 0.0), at + vec2(-0.5, 3.5)], color, Stroke::NONE));
            }
        }
    }
}

/// Marks a Ui whose slots sit on the Edit window's track columns, which have a ground of their own.
const EDIT_COLUMN: &str = "soundcraft_edit_column";
const MIX_SLOT_BACKGROUND: &str = "soundcraft_mix_slot_background";

/// The stack info of an Edit window track column; see [`empty_slot`].
pub(crate) fn edit_column_info(tint: Option<(Color32, f32)>) -> egui::UiStackInfo {
    egui::UiStackInfo::default().with_tag_value(EDIT_COLUMN, tint)
}

pub(super) fn mix_slot_info(background: Option<Color32>) -> egui::UiStackInfo {
    egui::UiStackInfo::default().with_tag_value(MIX_SLOT_BACKGROUND, background)
}

fn slot_tint(ui: &Ui, edit_column: bool) -> Option<(Color32, f32)> {
    if !edit_column {
        return ui
            .stack()
            .iter()
            .find_map(|s| s.info.tags.get_downcast::<Option<Color32>>(MIX_SLOT_BACKGROUND))
            .and_then(|background| background.map(|fill| (fill, 1.0)));
    }
    ui.stack().iter().find_map(|s| s.info.tags.get_downcast::<Option<(Color32, f32)>>(EDIT_COLUMN)).and_then(|tint| *tint)
}

/// Whether `ui` is in an Edit window track column.
pub(super) fn in_edit_column(ui: &Ui) -> bool {
    ui.stack().iter().any(|s| s.tags().contains(EDIT_COLUMN))
}

pub(super) fn empty_slot(ui: &Ui, r: Rect, hovered: bool, mark: Mark, brightness: i8) {
    let t = Tokens::current();
    let edit_column = in_edit_column(ui);
    let (fill, plain, letter) = if edit_column {
        (t.column_slot, t.column_mark, t.column_text)
    } else {
        (t.slot_empty, t.slot_mark, t.slot_mark.lerp_to_gamma(t.text, 0.55))
    };
    let tint = slot_tint(ui, edit_column);
    let fill = crate::look::insert_send_surface(fill, tint, brightness);
    let fill = if hovered { shade(fill, 0.06) } else { fill };
    let ink = if matches!(mark, Mark::Send { letter: Some(_), .. }) { letter } else { plain };
    let ink = if brightness != 0 || tint.is_some() { crate::look::tcp_control_ink(ink, fill) } else { ink };
    ui.painter().rect_filled(r, 2.0, fill);
    draw_mark(ui.painter(), r, mark, ink);
}

/// A used slot, a button a point bigger than the empty cell: the mark, a groove, the name
/// centred, and for sends a level box at the right. It doesn't brighten on hover, which would
/// cost its name contrast.
pub(super) fn used_slot(p: &egui::Painter, r: Rect, faces: [Color32; 2], mark: Mark, name: &str, color: Color32, level: Option<f32>) {
    slot_face(p, r, faces, mark, (name, false), color, level);
}

/// [`used_slot`], with whether its plugin is inactive: the name is then slanted.
fn slot_face(p: &egui::Painter, r: Rect, faces: [Color32; 2], mark: Mark, (name, inactive): (&str, bool), color: Color32, level: Option<f32>) {
    let t = Tokens::current();
    let outer = r.expand(1.0);
    let top = raised_key(p, outer, faces, false);
    draw_mark(p, r, mark, if matches!(mark, Mark::Dot) { t.slot_mark.lerp_to_gamma(color, 0.35) } else { color });
    if r.width() < COMPACT_SLOT {
        return;
    }
    let groove_x = r.min.x + DOT_WIDTH;
    groove(p, groove_x, r.y_range(), top);
    let mut text = r.with_min_x(groove_x + 1.5);
    if let Some(k) = level {
        let well = level_icon(r);
        p.rect_filled(well, 1.0, Color32::BLACK);
        let inner = well.shrink(1.0);
        p.rect_filled(inner, 0.0, t.readouts.level);
        p.rect_filled(inner.with_min_y(inner.max.y - inner.height() * k.clamp(0.0, 1.0)), 0.0, t.readouts.level_fill);
        text.max.x = well.min.x - 1.0;
    }
    let format = egui::TextFormat { italics: inactive, ..egui::TextFormat::simple(bold(NAME_SIZE), color) };
    let g = p.layout_job(egui::text::LayoutJob::single_section(name.to_string(), format));
    let x = if g.size().x <= text.width() { text.center().x - g.size().x / 2.0 } else { text.min.x + 1.0 };
    p.with_clip_rect(text).galley(pos2(x, text.center().y - g.size().y / 2.0), g, color);
}

/// A used send's level icon: the small fader at the right of its slot.
pub(super) fn level_icon(r: Rect) -> Rect {
    let outer = r.expand(1.0);
    Rect::from_min_max(pos2(outer.max.x - 9.0, outer.min.y + 2.0), pos2(outer.max.x - 4.0, outer.max.y - 2.0))
}

/// Draw one insert slot. Clicking a filled slot shows its plugin in the reusable window, or closes
/// that window when it shows this slot; Shift-click keeps an extra window. With the keys in
/// [modifiers::BYPASS] a click, a drag or Enter bypasses plugins instead. A plain click on its dot or
/// a right-click opens the plugin list.
pub(crate) fn insert_slot(app: &mut SoundApp, ui: &mut Ui, track: &Track, slot: usize, r: Rect) {
    let t = Tokens::current();
    let id = track.id;
    let ins = track.mixer.inserts.get(slot).cloned().flatten();
    let enabled = ui.is_enabled() && !track.inactive;
    let sense = if enabled { super::insert_drag::sense(ins.is_some()) } else { Sense::hover() };
    let resp = ui.interact(r, ui.scope_id().with(("ins", id.0, slot)), sense);
    // A short track's square is all mark: it stays one button, with the list on right-click.
    let dot = (ins.is_some() && r.width() >= COMPACT_SLOT).then(|| insert_dot(ui, track, slot, r, enabled));
    let held = ins.as_ref().filter(|i| plugin_info(&i.plugin).is_none()).and_then(|i| held_name(&i.plugin));
    let name = held.as_deref().or(ins.as_ref().map(shown_name)).unwrap_or_default();
    resp.widget_info(|| {
        let mut w =
            egui::WidgetInfo::labeled(egui::Role::Button, enabled, crate::localized_format!("Insert {} for {}", slot_letter(slot), track.name));
        w.current_text_value = ins.as_ref().map(|i| match &held {
            Some(_) => crate::localized_format!("{}, switched off after a crash", name),
            None => name_and_state(i),
        });
        w
    });
    let mut dot_face = t.slot_face;
    match &ins {
        None => empty_slot(ui, r, enabled && resp.hovered(), Mark::Dot, app.surface_brightness().empty_slots),
        Some(i) => {
            let faces = if i.bypass || held.is_some() { t.slot_bypassed } else { t.slot_face }.map(|f| dimmed(f, t.slot_empty, enabled));
            let color = if enabled { t.text } else { t.text_dim };
            let (faces, color) = if enabled && i.active && !i.bypass && held.is_none() {
                brighten_active_slot(faces, color, app.surface_brightness().active_slots)
            } else {
                (faces, color)
            };
            dot_face = faces;
            slot_face(ui.painter(), r, faces, Mark::Dot, (name, !i.active), color, None);
        }
    }
    if !enabled {
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&resp));
        if let Some(dot) = &dot {
            egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(dot));
        }
        return;
    }
    show_focus(ui.painter(), r, &resp);
    let used = ins.is_some();
    keyboard(app, ui, &resp, SlotKind::Insert, id, slot, used.then_some(name));
    if let Some(dot) = &dot {
        keyboard(app, ui, dot, SlotKind::Insert, id, slot, Some(name));
    }
    if used {
        crate::plugin_windows::slot_drawn(app, (id, slot), &resp);
    }
    note_slot(ui, id, slot, r, used);
    super::insert_drag::drag_and_drop(app, ui, &resp, r, crate::InsertDrag { track: id, slot }, used.then_some(name));
    super::instrument_drag::refuse_on_insert_slot(app, ui, &resp, r, id, slot);
    let command = ui.input(|i| i.modifiers.command);
    // Only a plain click is the dot's own: with Cmd/Ctrl, or a right-click, it acts as the rest of the slot.
    let dot_clicked = dot.as_ref().is_some_and(egui::Response::clicked);
    let dot_secondary = dot.as_ref().is_some_and(egui::Response::secondary_clicked);
    // The keys that count are those of the press, as for a bypass gesture.
    let inactive_press = egui::Id::unique(("insert_inactive_press", ui.viewport_id()));
    if let Some((at, mods)) = ui.input(primary_press) {
        if used
            && modifiers::inactive_gesture(mods)
            && (resp.contains_pointer() || dot.as_ref().is_some_and(egui::Response::contains_pointer))
            && (r.contains(at) || dot.as_ref().is_some_and(|d| d.rect.contains(at)))
        {
            ui.data_mut(|d| d.insert_temp(inactive_press, (id, slot)));
        } else if r.contains(at) || dot.as_ref().is_some_and(|d| d.rect.contains(at)) {
            // The dot reaches a little past the slot.
            ui.data_mut(|d| d.remove::<(TrackId, usize)>(inactive_press));
        }
    }
    let by_press = ui.data(|d| d.get_temp::<(TrackId, usize)>(inactive_press)) == Some((id, slot));
    // The click this slot handles, and whether a pointer made it (else Enter on the focused slot or dot).
    let click = if resp.clicked() {
        Some(resp.clicked_by(egui::PointerButton::Primary))
    } else if let Some(d) = dot.as_ref().filter(|_| dot_clicked) {
        // The keys of a press say nothing about Enter: that press may have been let go of elsewhere.
        let mouse = d.clicked_by(egui::PointerButton::Primary);
        (command || (mouse && by_press)).then_some(mouse)
    } else {
        None
    };
    // Whether a bypass or inactive gesture takes this click, so it opens neither the plugin nor a menu.
    let mut bypass_owns_click = false;
    match click {
        Some(mouse) if used && if mouse { by_press } else { ui.input(|i| modifiers::inactive_gesture(i.modifiers)) } => {
            ui.data_mut(|d| d.remove::<(TrackId, usize)>(inactive_press));
            bypass_owns_click = true;
            if app.run("mix.insert_active", json!({"track": id.0, "slot": slot})).is_ok() {
                say_insert_active(app, ui.ctx(), (id, slot));
            }
        }
        Some(false) => {
            // Enter: the keys held now pick the gesture. The scope gestures reach other slots too,
            // so they may start on an empty one.
            match modifiers::bypass_gesture(ui.input(|i| i.modifiers)) {
                Some(g) if used || g.click != BypassClick::Slot => {
                    bypass_owns_click = true;
                    run_bypass_click(app, ui.ctx(), id, slot, g.click);
                }
                _ if used => crate::plugin_windows::slot_click(app, (id, slot), OPEN_EXTRA_WINDOW.held(ui.input(|i| i.modifiers)), resp.id),
                // An empty slot opens the plugin browser for it.
                _ => crate::plugin_slot::SlotPanel::open_for_here(app, ui.ctx(), id, slot),
            }
        }
        Some(true) if mouse_gesture_owns_press(ui.ctx()) => bypass_owns_click = true,
        // A non-bypass press follows the standard plugin window click behavior.
        Some(true) if used => crate::plugin_windows::slot_click(app, (id, slot), OPEN_EXTRA_WINDOW.held(ui.input(|i| i.modifiers)), resp.id),
        Some(true) => crate::plugin_slot::SlotPanel::open_for_here(app, ui.ctx(), id, slot),
        None => {}
    }
    // Built only when asked for: the description while an accessibility client listens, the tooltip
    // on hover. Every strip draws ten of these slots each pass.
    let mac = ui.ctx().os().is_mac();
    let instruments = hosts_instrument(app, id);
    let _ = ui.ctx().accesskit_node_builder(resp.id, |node| node.set_description(quick_menu_many_tracks_hint(mac, instruments)));
    let menu_resp = resp.clone().on_hover_ui(|ui| {
        let many = quick_menu_many_tracks_hint(mac, instruments);
        let tip = match &ins {
            None => crate::localized_format!("Click to choose a plugin. Right-click for the quick menu. {many}", many = many),
            Some(_) if held.is_some() => held_text(name),
            Some(_) => slot_tip(name, mac, &many),
        };
        ui.caption(tip);
    });
    // A slot's menu is a right-click away (a click on an empty slot opens the plugin browser); the Menu key or
    // Shift+F10 on the focused slot opens it from the keyboard, under the slot, as the platforms' context-menu
    // shortcuts do.
    let popup_id = egui::Popup::default_response_id(&menu_resp);
    let keyed = popup_id.with("keyboard");
    let by_keyboard = resp.has_focus()
        && ui.input_mut(|i| i.consume_key(egui::Modifiers::SHIFT, egui::Key::F10) || i.consume_key(egui::Modifiers::NONE, egui::Key::Menu));
    if by_keyboard || resp.secondary_clicked() || dot_secondary {
        ui.data_mut(|d| d.insert_temp(keyed, by_keyboard));
    }
    let keyboard_menu = by_keyboard || (egui::Popup::is_id_open(ui.ctx(), popup_id) && ui.data(|d| d.get_temp(keyed).unwrap_or(false)));
    let mut popup = if keyboard_menu {
        egui::Popup::menu(&menu_resp).open_memory(by_keyboard.then_some(egui::SetOpenCommand::Bool(true)))
    } else {
        let popup = egui::Popup::context_menu(&menu_resp);
        if dot_secondary { popup.open_memory(egui::SetOpenCommand::Bool(true)) } else { popup }
    };
    if bypass_owns_click {
        popup = popup.open_memory(None);
    }
    let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    if popup.show(|ui| plugin_menu(app, ui, id, slot, ins.is_some())).is_some() {
        app.ui.plugin_window_focus.menu_slot = Some(((id, slot), resp.id));
    }
    crate::plugin_browser::drop_target(app, ui, &resp, crate::plugin_browser::DropTarget::Insert(id, slot));
    if let Some(dot) = dot {
        // Keys let go of before the button still make a press a bypass gesture's, not the dot's.
        if dot.has_focus() {
            let ink = dot_focus_colour(t.text, dot_face);
            ui.painter().rect_stroke(dot.rect.shrink(0.5), 1.0, Stroke::new(1.5, ink), egui::StrokeKind::Inside);
        }
        dot_list(app, id, slot, &dot, dot_clicked && !command && !bypass_owns_click && !mouse_gesture_owns_press(ui.ctx()));
    }
}

/// A plugin's name, and whether it is active, bypassed, inactive or both of the last two.
fn name_and_state(i: &soundcraft_model::Insert) -> String {
    let name = shown_name(i);
    match i {
        // Made of the two that are translated.
        i if !i.active && i.bypass => crate::localized_format!("{}, inactive", crate::localized_format!("{}, bypassed", name)),
        i if !i.active => crate::localized_format!("{}, inactive", name),
        i if i.bypass => crate::localized_format!("{}, bypassed", name),
        _ => crate::localized_format!("{}, active", name),
    }
}

/// Shows and speaks the state `mix.insert_active` left a slot's plugin in, as the slot itself says it.
pub(super) fn say_insert_active(app: &mut SoundApp, ctx: &egui::Context, (track, slot): (TrackId, usize)) {
    let insert = app.engine.session().track(track).and_then(|t| t.mixer.inserts.get(slot)).and_then(Option::as_ref);
    let Some(said) = insert.map(name_and_state) else { return };
    announce(ctx, &said);
    app.ui.status = said;
}

/// The dot at the left of a used insert slot's name: a button of its own, above the slot. A plain
/// click on it, or Enter or Space once Tab reaches it after its slot, opens the plugin list. A plugin
/// picked there replaces the slot's plugin in one undo step, and the new one starts from its own
/// defaults.
fn insert_dot(ui: &mut Ui, track: &Track, slot: usize, r: Rect, enabled: bool) -> egui::Response {
    let letter = (b'A' + slot as u8) as char;
    let dot = r.expand(1.0).with_max_x(r.min.x + DOT_WIDTH);
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(dot, ui.scope_id().with(("ins-dot", track.id.0, slot)), sense);
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, enabled, crate::localized_format!("Replace Insert {} for {}", letter, track.name))
    });
    resp
}

/// The dot's focus ring, its hover text and its plugin list, which `open` toggles.
fn dot_list(app: &mut SoundApp, id: soundcraft_model::TrackId, slot: usize, dot: &egui::Response, open: bool) {
    crate::plugin_windows::slot_drawn(app, (id, slot), dot);
    let dot = dot.clone().on_hover_text(crate::localization::text("Click to replace the plugin"));
    let popup = egui::Popup::menu(&dot).open_memory(open.then_some(egui::SetOpenCommand::Toggle));
    let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    // Its own search, so text typed here never shows up in the slot's right-click menu.
    if popup.show(|ui| plugin_menu_with_search(app, ui, id, slot, true, "dot-plugin-search")).is_some() {
        app.ui.plugin_window_focus.menu_slot = Some(((id, slot), dot.id));
    }
}

/// The dot's focus ring: the slot name's colour, which stands out from a used slot's face, active
/// or bypassed, in either theme (the accent doesn't on the dark theme's grey and blue faces).
fn dot_focus_colour(ink: Color32, faces: [Color32; 2]) -> Color32 {
    let contrast = |ink| faces.map(|face| crate::theme::contrast_ratio(ink, face)).into_iter().fold(f32::INFINITY, f32::min);
    if contrast(ink) >= 3.0 {
        ink
    } else if contrast(Color32::BLACK) >= contrast(Color32::WHITE) {
        Color32::BLACK
    } else {
        Color32::WHITE
    }
}

/// The tooltip of a used insert slot: every way to open it, change it and bypass it, and inserting
/// on several tracks (`many`).
fn slot_tip(name: &str, mac: bool, many: &str) -> String {
    let mut tip = crate::localized_format!("{}: click to open or close · Shift-click to keep an extra window · right-click to change", name);
    // A plain drag moves the plugin and an Alt drag copies it; with the bypass keys held, a drag is
    // the bypass gesture's (see `insert_drag`).
    tip.push('\n');
    tip.push_str(&crate::localized_format!("drag to move · {alt}drag to copy", alt = if mac { "⌥" } else { "Alt+" }));
    tip.push('\n');
    tip.push_str(crate::localization::text("Alt+C copies · Alt+V pastes"));
    for g in &modifiers::BYPASS {
        tip.push('\n');
        tip.push_str(&crate::localization::text(g.help).replace("{keys}", &g.keys.label(mac)));
    }
    if mac {
        tip.push('\n');
        tip.push_str(crate::localization::text("⌃⌘-click: make inactive or active"));
    }
    tip.push('\n');
    tip.push_str(crate::localization::text("Enter on a focused slot, with the same keys, acts as a click"));
    tip.push('\n');
    tip.push_str(many);
    tip
}

pub(super) fn slot_letter(slot: usize) -> char {
    (b'A' + slot.min(25) as u8) as char
}

/// A press on a used slot with bypass keys held, noted while the slots are drawn. Its place and
/// keys come from the press event itself, not from where the pointer or the keys are by the end
/// of the pass.
#[derive(Clone, Copy)]
struct BypassPress {
    track: TrackId,
    slot: usize,
    click: BypassClick,
    drag: Option<BypassDrag>,
    at: Pos2,
}

/// What this pass drew of the insert slots while a bypass gesture was on or being pressed: each
/// slot's visible place, and the press if it landed on a used slot.
#[derive(Clone, Default)]
struct SlotsSeen {
    pass: u64,
    slots: Vec<(TrackId, usize, Rect, bool)>,
    press: Option<BypassPress>,
}

/// A mouse bypass gesture, from the press that captured it to its release. Its keys, track and
/// kind are fixed at the press; keys let go of before the button change nothing.
#[derive(Clone)]
struct BypassGestureState {
    track: TrackId,
    start: usize,
    click: BypassClick,
    drag: Option<BypassDrag>,
    press: Pos2,
    last: Pos2,
    /// Moved further than a click may: the release is not a click.
    dragging: bool,
    /// The state a set-alike drag gives every slot: the pressed slot's new state.
    value: Option<bool>,
    /// Slots already set or flipped (a bit per slot), so passing one again does nothing.
    done: u32,
    /// Where the track's slots were last seen, clipped to what is visible, and which hold a plugin.
    /// A slot can show twice (an instrument insert also shows in the Instrument row): a drag
    /// across either copy reaches it.
    rects: [Vec<Rect>; INSERT_SLOTS],
    used: u32,
    /// The undo key every step of the gesture shares, so it is one undo step.
    key: String,
    bypassed: usize,
    active: usize,
}

// A gesture keeps a bit per insert slot in `done` and `used`.
const _: () = assert!(INSERT_SLOTS <= u32::BITS as usize, "widen the gesture's slot masks");

/// The start of the undo key of a mouse bypass gesture.
const GESTURE_KEY: &str = "insert_bypass:";

/// Whether a mouse bypass gesture or a surround panner holds the engine's undo merge. Each ends it itself; the main window's idle pointer must not, since a gesture in the separate Mix window
/// has a pointer of its own.
pub(crate) fn gesture_holds_merge(engine: &soundcraft_engine::Engine) -> bool {
    engine.merge_key().is_some_and(|k| k.starts_with(GESTURE_KEY) || k.starts_with(super::PANNER_KEY))
}

/// Whether such a gesture is being made in the separate Mix window right now. The arrow keys leave a surround panner's
/// undo step open for as long as it has the focus: with no key or button down, nothing is under way.
pub(crate) fn gesture_under_way(ctx: &egui::Context, engine: &soundcraft_engine::Engine) -> bool {
    let panner = engine.merge_key().is_some_and(|k| k.starts_with(super::PANNER_KEY));
    gesture_holds_merge(engine) && (!panner || ctx.input_for(super::separate_viewport(), |i| i.pointer.any_down() || !i.keys_down.is_empty()))
}

/// Each viewport (the main window, the separate Mix window) runs its own gesture.
fn seen_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("insert_bypass_seen", ctx.viewport_id()))
}

fn gesture_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("insert_bypass_gesture", ctx.viewport_id()))
}

/// Whether a gesture is on in this viewport: a flag, so slots don't clone the state to ask.
fn active_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("insert_bypass_active", ctx.viewport_id()))
}

/// This pass's primary press: where it was and the keys its event carried.
fn primary_press(i: &egui::InputState) -> Option<(Pos2, egui::Modifiers)> {
    i.events.iter().find_map(|e| match e {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, modifiers } => Some((*pos, *modifiers)),
        _ => None,
    })
}

/// Note this slot's visible place, and a bypass press on it, for [`finish_bypass_gesture`]. Does
/// nothing unless a bypass gesture is on or this pass has a press with bypass keys.
fn note_slot(ui: &Ui, track: TrackId, slot: usize, r: Rect, used: bool) {
    let ctx = ui.ctx();
    let press = ctx.input(primary_press).and_then(|(at, mods)| modifiers::bypass_gesture(mods).map(|g| (at, g)));
    // Ids first: they read the context, which its data closures hold.
    let (active, seen_key) = (active_id(ctx), seen_id(ctx));
    if press.is_none() && !ctx.data(|d| d.get_temp::<bool>(active).unwrap_or(false)) {
        return;
    }
    // A slot scrolled out of view can't be reached: only its visible part counts, and one with
    // none is still noted, so a gesture forgets where it was.
    let visible = r.intersect(ui.clip_rect());
    let press = press
        .filter(|(_, g)| used || g.click != BypassClick::Slot)
        .filter(|(at, _)| visible.is_positive() && visible.contains(*at) && ctx.layer_id_at(*at).is_none_or(|layer| layer == ui.layer_id()))
        .map(|(at, g)| BypassPress { track, slot, click: g.click, drag: g.drag, at });
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        let seen = d.get_temp_mut_or_default::<SlotsSeen>(seen_key);
        if seen.pass != pass {
            *seen = SlotsSeen { pass, ..SlotsSeen::default() };
        }
        seen.slots.push((track, slot, visible, used));
        if press.is_some() {
            seen.press = press;
        }
    });
}

/// Whether the mouse press behind this pass's click belongs to a bypass gesture, so the click
/// must not open the plugin window too.
fn mouse_gesture_owns_press(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    let (active, seen_key) = (active_id(ctx), seen_id(ctx));
    ctx.data(|d| {
        d.get_temp::<bool>(active).unwrap_or(false) || d.get_temp::<SlotsSeen>(seen_key).is_some_and(|s| s.pass == pass && s.press.is_some())
    })
}

/// Run the mouse bypass gesture of this viewport once per pass, after its slots are drawn. It
/// follows the pass's pointer events in order: a press starts it, every used slot the path
/// crosses is bypassed as it is reached (so the sound changes during a drag), and the release
/// finishes it in the same pass. The whole gesture is one undo step.
pub(crate) fn finish_bypass_gesture(app: &mut SoundApp, ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    // Ids first: they read the context, which its data closures hold.
    let (active, seen_key, gesture) = (active_id(ctx), seen_id(ctx), gesture_id(ctx));
    let seen = ctx.data_mut(|d| d.remove_temp::<SlotsSeen>(seen_key)).filter(|s| s.pass == pass);
    // Taken out and put back below, not cloned: the state carries the slots' places. Kept as an
    // `Option`, which egui can take out of its storage without a copy.
    let mut state = ctx.data_mut(|d| d.remove_temp::<Option<BypassGestureState>>(gesture)).flatten();
    if state.is_none() && seen.as_ref().is_none_or(|s| s.press.is_none()) {
        return;
    }
    let learn = |s: &mut BypassGestureState| {
        // The slots seen this pass replace what was known of them: every copy drawn, in turn.
        let mut fresh = 0u32;
        for &(track, slot, r, used) in seen.iter().flat_map(|seen| &seen.slots) {
            if track == s.track && slot < INSERT_SLOTS {
                if fresh & (1 << slot) == 0 {
                    fresh |= 1 << slot;
                    s.rects[slot].clear();
                }
                if r.is_positive() {
                    s.rects[slot].push(r);
                }
                s.used = if used { s.used | 1 << slot } else { s.used & !(1 << slot) };
            }
        }
    };
    if let Some(s) = &mut state {
        learn(s);
    }
    let click_dist = ctx.options(|o| o.input_options.max_click_dist);
    let events: Vec<egui::Event> = ctx.input(|i| {
        i.events
            .iter()
            .filter(|e| matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerButton { button: egui::PointerButton::Primary, .. }))
            .cloned()
            .collect()
    });
    for e in events {
        match e {
            egui::Event::PointerMoved(p) => {
                if let Some(s) = &mut state {
                    follow(app, s, p, click_dist);
                }
            }
            egui::Event::PointerButton { pos, pressed: true, .. } => {
                // A new press always starts afresh.
                if let Some(old) = state.take() {
                    end_gesture(app, ctx, &old);
                }
                if let Some(press) = seen.as_ref().and_then(|s| s.press).filter(|p| p.at == pos) {
                    let mut s = start_gesture(app, press, pass);
                    learn(&mut s);
                    state = Some(s);
                }
            }
            egui::Event::PointerButton { pos, pressed: false, .. } => {
                if let Some(mut s) = state.take() {
                    follow(app, &mut s, pos, click_dist);
                    release_gesture(app, ctx, &s);
                }
            }
            _ => {}
        }
    }
    match state {
        // The button went up unseen: the window lost the pointer, or the control channel cancelled
        // its press. A press with no release is no click, so only what a drag did stays.
        Some(s) if !ctx.input(|i| i.pointer.primary_down()) => {
            end_gesture(app, ctx, &s);
            ctx.data_mut(|d| d.remove::<bool>(active));
        }
        Some(s) => ctx.data_mut(|d| {
            d.insert_temp(gesture, Some(s));
            d.insert_temp(active, true);
        }),
        None => ctx.data_mut(|d| d.remove::<bool>(active)),
    }
}

/// Move the gesture's pointer to `to`: past the click distance it becomes a drag, and a drag
/// bypasses every slot on the way.
fn follow(app: &mut SoundApp, s: &mut BypassGestureState, to: Pos2, click_dist: f32) {
    if !s.dragging && to.distance(s.press) > click_dist {
        s.dragging = true;
        if s.drag == Some(BypassDrag::FlipEach) {
            let start = s.start;
            gesture_step(app, s, start, None);
        }
    }
    if s.dragging && s.drag.is_some() {
        let from = s.last;
        walk(app, s, from, to);
    }
    s.last = to;
}

fn start_gesture(app: &mut SoundApp, p: BypassPress, pass: u64) -> BypassGestureState {
    let mut s = BypassGestureState {
        track: p.track,
        start: p.slot,
        click: p.click,
        drag: p.drag,
        press: p.at,
        last: p.at,
        dragging: false,
        value: None,
        done: 1 << p.slot,
        rects: Default::default(),
        used: 1 << p.slot,
        key: format!("{GESTURE_KEY}{pass}"),
        bypassed: 0,
        active: 0,
    };
    if p.click == BypassClick::Slot {
        // Click and drag both flip the pressed slot first: do it now, so it sounds at once.
        s.value = gesture_step(app, &mut s, p.slot, None);
    }
    s
}

/// The release: a press that never moved further than a click is a click.
fn release_gesture(app: &mut SoundApp, ctx: &egui::Context, s: &BypassGestureState) {
    if !s.dragging && s.click != BypassClick::Slot {
        run_bypass_click(app, ctx, s.track, s.start, s.click);
    }
    end_gesture(app, ctx, s);
}

fn end_gesture(app: &mut SoundApp, ctx: &egui::Context, s: &BypassGestureState) {
    if app.engine.merge_key() == Some(s.key.as_str()) {
        app.engine.end_merge();
    }
    if s.bypassed + s.active > 0 {
        announce(ctx, &app.ui.status);
    }
}

/// Say a bypass result to screen readers: the slots it changed may be away from the focus.
fn announce(ctx: &egui::Context, text: &str) {
    craft_ui::runtime::access::announce(ctx, text, craft_ui::runtime::access::Politeness::Polite);
}

/// Bypass every used slot of the gesture's track that the segment `from`–`to` crosses, in the
/// order the pointer reaches them, skipping slots the gesture already did.
fn walk(app: &mut SoundApp, s: &mut BypassGestureState, from: Pos2, to: Pos2) {
    let mut hits: Vec<(f32, usize)> = (0..INSERT_SLOTS)
        .filter(|&slot| s.used & (1 << slot) != 0 && s.done & (1 << slot) == 0)
        .filter_map(|slot| s.rects[slot].iter().filter_map(|&r| segment_entry(r, from, to)).min_by(f32::total_cmp).map(|t| (t, slot)))
        .collect();
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, slot) in hits {
        s.done |= 1 << slot;
        let value = if s.drag == Some(BypassDrag::SetAlike) { s.value } else { None };
        if s.drag == Some(BypassDrag::SetAlike) && value.is_none() {
            continue;
        }
        gesture_step(app, s, slot, value);
    }
}

/// Where along the segment `a`–`b` (0 at `a`, 1 at `b`) it first enters `r`, if it does.
fn segment_entry(r: Rect, a: Pos2, b: Pos2) -> Option<f32> {
    let d = b - a;
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, dp, lo, hi) in [(a.x, d.x, r.min.x, r.max.x), (a.y, d.y, r.min.y, r.max.y)] {
        if dp.abs() <= f32::EPSILON {
            if p < lo || p > hi {
                return None;
            }
        } else {
            let (u, v) = ((lo - p) / dp, (hi - p) / dp);
            t0 = t0.max(u.min(v));
            t1 = t1.min(u.max(v));
            if t0 > t1 {
                return None;
            }
        }
    }
    Some(t0)
}

/// One slot of a gesture: set to `value`, or flipped. Returns the slot's new state.
fn gesture_step(app: &mut SoundApp, s: &mut BypassGestureState, slot: usize, value: Option<bool>) -> Option<bool> {
    let mut p = json!({"track": s.track.0, "slot": slot});
    if let Some(v) = value {
        p["value"] = json!(v);
    }
    let bypass = app.engine.execute_merged("mix.insert_bypass", &p, &s.key).ok()?["bypass"].as_bool()?;
    if bypass {
        s.bypassed += 1;
    } else {
        s.active += 1;
    }
    app.ui.status = crate::localized_format!("Insert bypass: {} bypassed, {} active", s.bypassed, s.active);
    Some(bypass)
}

/// A bypass click: by mouse (decided at its press) or by Enter on the focused slot.
fn run_bypass_click(app: &mut SoundApp, ctx: &egui::Context, track: TrackId, slot: usize, click: BypassClick) {
    let params = match click {
        BypassClick::Slot => json!({"track": track.0, "slot": slot}),
        BypassClick::SlotAndBelow => json!({"track": track.0, "slots": (slot..INSERT_SLOTS).collect::<Vec<_>>()}),
        BypassClick::AllTracks => json!({"tracks": "all", "slot": slot}),
        BypassClick::SelectedTracks => json!({"tracks": "selected", "slot": slot}),
    };
    if let Ok(r) = app.run("mix.insert_bypass", params) {
        app.ui.status = crate::localized_format!("Insert bypass: {} bypassed, {} active", r["bypassed"], r["active"]);
        announce(ctx, &app.ui.status);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// A focus indicator needs 3:1 against what it is drawn on: every face of a used slot,
    /// active or bypassed, in both themes.
    #[test]
    fn the_dots_focus_ring_stands_out_on_every_used_slot_face() {
        for (name, t) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
            for faces in [t.slot_face, t.slot_bypassed] {
                for brightness in [-100, 0, 100] {
                    let (faces, _) = super::brighten_active_slot(faces, t.text, brightness);
                    let ring = dot_focus_colour(t.text, faces);
                    for face in faces {
                        let ratio = contrast(ring, face);
                        assert!(ratio >= 3.0, "{name}: focus ring {ring:?} on {face:?} is only {ratio:.2}:1");
                    }
                }
            }
        }
    }
}
