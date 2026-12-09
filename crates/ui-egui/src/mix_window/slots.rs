use super::modifiers::{self, BypassClick, BypassDrag};
use super::plugin_menu::{instrument_menu, plugin_info, plugin_menu};
use super::{Align2, Color32, Rect, Sense, SoundApp, Stroke, Tokens, Track, Ui, bold, groove, json, pos2, raised_key, shade, vec2};
use soundcraft_model::{INSERT_SLOTS, TrackId};

/// An instrument track's INSTRUMENT row: click opens a hosted instrument's plugin window,
/// right-click (or click, when none is set) picks another instrument. A built-in's parameters
/// open from that menu. Dropping an audio file on it loads the sampler.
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
    let hosted = ins.is_some_and(|i| soundcraft_mix::is_third_party(&i.plugin));
    if resp.clicked() && hosted && !app.ui.plugin_windows.contains(&(id, slot)) {
        app.ui.plugin_windows.push((id, slot));
    }
    let menu_resp =
        if hosted { resp.clone().on_hover_text(crate::localization::text("Click: open instrument · right-click: change")) } else { resp.clone() };
    let popup = if hosted { egui::Popup::context_menu(&menu_resp) } else { egui::Popup::menu(&menu_resp) };
    let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    popup.show(|ui| instrument_menu(app, ui, id));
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

/// Draw one insert slot. A click on a used slot opens its plugin window; with the keys in
/// [`modifiers::BYPASS`] a click, a drag or Enter bypasses plugins instead.
pub(crate) fn insert_slot(app: &mut SoundApp, ui: &mut Ui, track: &Track, slot: usize, r: Rect) {
    let t = Tokens::current();
    let id = track.id;
    let ins = track.mixer.inserts.get(slot).cloned().flatten();
    let resp = ui.interact(r, ui.scope_id().with(("ins", id.0, slot)), Sense::click());
    let info = ins.as_ref().and_then(|i| plugin_info(&i.plugin));
    let name = ins.as_ref().map(|i| info.map_or(i.plugin.as_str(), |p| p.short_name)).unwrap_or_default();
    resp.widget_info(|| {
        let mut w = egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localized_format!("Insert {} for {}", slot_letter(slot), track.name));
        w.current_text_value = ins
            .as_ref()
            .map(|i| if i.bypass { crate::localized_format!("{}, bypassed", name) } else { crate::localized_format!("{}, active", name) });
        w
    });
    match &ins {
        None => empty_slot(ui.painter(), r, resp.hovered(), Mark::Dot),
        Some(i) => {
            let faces = if i.bypass { t.slot_bypassed } else { t.slot_face };
            let color = if info.is_some() { t.text } else { t.text_dim };
            used_slot(ui.painter(), r, faces, Mark::Dot, name, color, None);
        }
    }
    let mods = ui.input(|i| i.modifiers);
    bypass_drag(app, ui, id, slot, r, ins.is_some(), &resp);
    let by_mouse = resp.clicked_by(egui::PointerButton::Primary);
    if resp.clicked() && ins.is_some() {
        match modifiers::bypass_gesture(mods) {
            None => {
                if !app.ui.plugin_windows.contains(&(id, slot)) {
                    app.ui.plugin_windows.push((id, slot));
                }
            }
            Some(g) => bypass_click(app, ui.ctx(), id, slot, g.click, by_mouse),
        }
    }
    let mac = ui.ctx().os().is_mac();
    let menu_resp = if ins.is_none() {
        resp.clone()
    } else {
        resp.clone().on_hover_ui(|ui| {
            ui.label(slot_tip(name, mac));
        })
    };
    let popup = if ins.is_none() { egui::Popup::menu(&menu_resp) } else { egui::Popup::context_menu(&menu_resp) };
    let popup = popup.close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
    popup.show(|ui| plugin_menu(app, ui, id, slot, ins.is_some()));
}

/// The tooltip of a used insert slot: every way to open it, change it and bypass it.
fn slot_tip(name: &str, mac: bool) -> String {
    let mut tip = crate::localized_format!("{}: click to open · right-click to change", name);
    for g in &modifiers::BYPASS {
        tip.push('\n');
        tip.push_str(&crate::localization::text(g.help).replace("{keys}", &g.keys.label(mac)));
    }
    tip.push('\n');
    tip.push_str(crate::localization::text("Enter on a focused slot, with the same keys, acts as a click"));
    tip
}

fn slot_letter(slot: usize) -> char {
    (b'A' + slot.min(25) as u8) as char
}

/// A bypass drag over one track's insert slots, from press to release.
#[derive(Clone)]
struct BypassDragState {
    track: TrackId,
    drag: BypassDrag,
    /// The state a set-alike drag gives every slot: the pressed slot's new state.
    value: Option<bool>,
    /// A flip-drag's pressed slot, flipped once the drag reaches another slot. A release before
    /// then is a click, which reaches the slots below instead.
    pending: Option<usize>,
    /// Slots already set or flipped (a bit per slot), so passing one again does nothing.
    done: u16,
    /// The undo key every step of this drag shares, so the drag is one undo step.
    key: String,
    bypassed: usize,
    active: usize,
}

fn drag_id() -> egui::Id {
    egui::Id::unique("insert_bypass_drag")
}

/// Start, continue or end a bypass drag for this slot. Each slot the pointer enters is bypassed
/// as it is reached, so the sound changes during the drag, and the whole drag is one undo step.
fn bypass_drag(app: &mut SoundApp, ui: &Ui, track: TrackId, slot: usize, r: Rect, used: bool, resp: &egui::Response) {
    let ctx = ui.ctx();
    let (pressed, down, released, pos, mods, time) = ctx
        .input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.any_released(), i.pointer.interact_pos(), i.modifiers, i.time));
    let state: Option<BypassDragState> = ctx.data(|d| d.get_temp(drag_id()));
    if let Some(s) = &state
        && !down
        && !released
    {
        // The frame after the release: the release frame still needs the state for its click.
        if app.engine.merge_key() == Some(s.key.as_str()) {
            app.engine.end_merge();
        }
        ctx.data_mut(|d| d.remove::<BypassDragState>(drag_id()));
        return;
    }
    if pressed && used && resp.contains_pointer() {
        let Some(drag) = modifiers::bypass_gesture(mods).and_then(|g| g.drag) else { return };
        let key = format!("insert_bypass:{}:{time}", track.0);
        let mut s = BypassDragState { track, drag, value: None, pending: None, done: 1 << slot, key, bypassed: 0, active: 0 };
        match drag {
            BypassDrag::SetAlike => s.value = drag_step(app, &mut s, slot, None),
            BypassDrag::FlipEach => s.pending = Some(slot),
        }
        ctx.data_mut(|d| d.insert_temp(drag_id(), s));
        return;
    }
    let Some(mut s) = state else { return };
    let reached = down && used && s.track == track && s.done & (1 << slot) == 0 && pos.is_some_and(|p| r.contains(p));
    if !reached {
        return;
    }
    s.done |= 1 << slot;
    if let Some(first) = s.pending.take() {
        drag_step(app, &mut s, first, None);
    }
    let value = if s.drag == BypassDrag::SetAlike { s.value } else { None };
    drag_step(app, &mut s, slot, value);
    app.ui.status = crate::localized_format!("Insert bypass: {} bypassed, {} active", s.bypassed, s.active);
    ctx.data_mut(|d| d.insert_temp(drag_id(), s));
}

/// One slot of a drag: set to `value`, or flipped. Returns the slot's new state.
fn drag_step(app: &mut SoundApp, s: &mut BypassDragState, slot: usize, value: Option<bool>) -> Option<bool> {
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
    Some(bypass)
}

/// A bypass click on a used slot, by mouse or by Enter on the focused slot. A mouse click on the
/// slot alone already acted when it was pressed (see [`bypass_drag`]).
fn bypass_click(app: &mut SoundApp, ctx: &egui::Context, track: TrackId, slot: usize, click: BypassClick, by_mouse: bool) {
    let params = match click {
        BypassClick::Slot if by_mouse => return,
        BypassClick::Slot => json!({"track": track.0, "slot": slot}),
        BypassClick::SlotAndBelow => {
            // A mouse press that went on to drag over another slot was a flip-drag, not a click.
            let drag: Option<BypassDragState> = ctx.data(|d| d.get_temp(drag_id()));
            if by_mouse && drag.is_none_or(|d| d.pending.is_none()) {
                return;
            }
            ctx.data_mut(|d| d.remove::<BypassDragState>(drag_id()));
            json!({"track": track.0, "slots": (slot..INSERT_SLOTS).collect::<Vec<_>>()})
        }
        BypassClick::AllTracks => json!({"tracks": "all", "slot": slot}),
        BypassClick::SelectedTracks => json!({"tracks": "selected", "slot": slot}),
    };
    if let Ok(r) = app.run("mix.insert_bypass", params) {
        app.ui.status = crate::localized_format!("Insert bypass: {} bypassed, {} active", r["bypassed"], r["active"]);
    }
}
