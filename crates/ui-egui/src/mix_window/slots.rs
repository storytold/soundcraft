use super::modifiers::{self, BypassClick, BypassDrag};
use super::plugin_menu::{instrument_menu, plugin_info, plugin_menu};
use super::{Align2, Color32, Rect, Sense, SoundApp, Stroke, Tokens, Track, Ui, bold, groove, json, pos2, raised_key, shade, vec2};
use egui::Pos2;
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
    note_slot(ui.ctx(), id, slot, r, ins.is_some(), &resp);
    if resp.clicked() && ins.is_some() {
        if !resp.clicked_by(egui::PointerButton::Primary) {
            // Enter on the focused slot: the keys held now pick the gesture.
            match modifiers::bypass_gesture(ui.input(|i| i.modifiers)) {
                Some(g) => run_bypass_click(app, id, slot, g.click),
                None => open_plugin_window(app, id, slot),
            }
        } else if !mouse_gesture_owns_press(ui.ctx()) {
            // A press without bypass keys is a plain click, whatever is held at the release.
            open_plugin_window(app, id, slot);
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

fn open_plugin_window(app: &mut SoundApp, track: TrackId, slot: usize) {
    if !app.ui.plugin_windows.contains(&(track, slot)) {
        app.ui.plugin_windows.push((track, slot));
    }
}

/// A press on a used slot with bypass keys held, noted while the slots are drawn.
#[derive(Clone, Copy)]
struct BypassPress {
    track: TrackId,
    slot: usize,
    click: BypassClick,
    drag: Option<BypassDrag>,
    at: Pos2,
}

/// What this pass drew while the pointer was down or released: each insert slot's place, and a
/// bypass press if there was one. Nothing is noted while the pointer is up.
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
    done: u16,
    /// Where the track's slots were last drawn, and which hold a plugin.
    rects: [Option<Rect>; INSERT_SLOTS],
    used: u16,
    /// The undo key every step of the gesture shares, so it is one undo step.
    key: String,
    bypassed: usize,
    active: usize,
}

fn seen_id() -> egui::Id {
    egui::Id::unique("insert_bypass_seen")
}

fn gesture_id() -> egui::Id {
    egui::Id::unique("insert_bypass_gesture")
}

/// Note this slot's place, and a bypass press on it, for [`finish_bypass_gesture`]. Costs nothing
/// while the pointer is up.
fn note_slot(ctx: &egui::Context, track: TrackId, slot: usize, r: Rect, used: bool, resp: &egui::Response) {
    let (down, released, pressed, mods, at) =
        ctx.input(|i| (i.pointer.any_down(), i.pointer.any_released(), i.pointer.primary_pressed(), i.modifiers, i.pointer.press_origin()));
    if !down && !released {
        return;
    }
    let press = (pressed && used && resp.contains_pointer()).then(|| modifiers::bypass_gesture(mods)).flatten().map(|g| BypassPress {
        track,
        slot,
        click: g.click,
        drag: g.drag,
        at: at.unwrap_or(r.center()),
    });
    let pass = ctx.cumulative_pass_nr();
    ctx.data_mut(|d| {
        let seen = d.get_temp_mut_or_default::<SlotsSeen>(seen_id());
        if seen.pass != pass {
            *seen = SlotsSeen { pass, ..SlotsSeen::default() };
        }
        seen.slots.push((track, slot, r, used));
        if press.is_some() {
            seen.press = press;
        }
    });
}

/// Whether the mouse press behind this pass's click belongs to a bypass gesture, so the click
/// must not open the plugin window too.
fn mouse_gesture_owns_press(ctx: &egui::Context) -> bool {
    let pass = ctx.cumulative_pass_nr();
    ctx.data(|d| {
        d.get_temp::<BypassGestureState>(gesture_id()).is_some()
            || d.get_temp::<SlotsSeen>(seen_id()).is_some_and(|s| s.pass == pass && s.press.is_some())
    })
}

/// Run the mouse bypass gesture once per pass, after every slot is drawn: start it at a press,
/// bypass every used slot the pointer's path crossed since the last pass, in order, and finish
/// it at the release in the same pass. Each slot is bypassed as it is reached, so the sound
/// changes during a drag, and the whole gesture is one undo step.
pub(crate) fn finish_bypass_gesture(app: &mut SoundApp, ctx: &egui::Context) {
    let pass = ctx.cumulative_pass_nr();
    let seen = ctx.data_mut(|d| d.remove_temp::<SlotsSeen>(seen_id())).filter(|s| s.pass == pass);
    let mut state = ctx.data_mut(|d| {
        let s = d.get_temp::<BypassGestureState>(gesture_id());
        d.remove::<BypassGestureState>(gesture_id());
        s
    });
    if let Some(press) = seen.as_ref().and_then(|s| s.press) {
        // A new press always starts afresh.
        if let Some(old) = state.take() {
            end_gesture(app, &old);
        }
        state = Some(start_gesture(app, press, pass));
    }
    let Some(mut s) = state else { return };
    for &(track, slot, r, used) in seen.iter().flat_map(|seen| &seen.slots) {
        if track == s.track && slot < INSERT_SLOTS {
            s.rects[slot] = Some(r);
            s.used = if used { s.used | 1 << slot } else { s.used & !(1 << slot) };
        }
    }
    let (pos, down, click_dist) =
        (ctx.input(|i| i.pointer.latest_pos()), ctx.input(|i| i.pointer.primary_down()), ctx.options(|o| o.input_options.max_click_dist));
    if let Some(pos) = pos {
        if !s.dragging && pos.distance(s.press) > click_dist {
            s.dragging = true;
            if s.drag == Some(BypassDrag::FlipEach) {
                let start = s.start;
                gesture_step(app, &mut s, start, None);
            }
        }
        if s.dragging && s.drag.is_some() {
            let from = s.last;
            walk(app, &mut s, from, pos);
        }
        s.last = pos;
    }
    if down {
        ctx.data_mut(|d| d.insert_temp(gesture_id(), s));
        return;
    }
    // Released: a press that never moved further than a click is a click.
    if !s.dragging && s.click != BypassClick::Slot {
        run_bypass_click(app, s.track, s.start, s.click);
    }
    end_gesture(app, &s);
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
        rects: [None; INSERT_SLOTS],
        used: 1 << p.slot,
        key: format!("insert_bypass:{pass}"),
        bypassed: 0,
        active: 0,
    };
    if p.click == BypassClick::Slot {
        // Click and drag both flip the pressed slot first: do it now, so it sounds at once.
        s.value = gesture_step(app, &mut s, p.slot, None);
    }
    s
}

fn end_gesture(app: &mut SoundApp, s: &BypassGestureState) {
    if app.engine.merge_key() == Some(s.key.as_str()) {
        app.engine.end_merge();
    }
}

/// Bypass every used slot of the gesture's track that the segment `from`–`to` crosses, in the
/// order the pointer reaches them, skipping slots the gesture already did.
fn walk(app: &mut SoundApp, s: &mut BypassGestureState, from: Pos2, to: Pos2) {
    let mut hits: Vec<(f32, usize)> = (0..INSERT_SLOTS)
        .filter(|&slot| s.used & (1 << slot) != 0 && s.done & (1 << slot) == 0)
        .filter_map(|slot| s.rects[slot].and_then(|r| segment_entry(r, from, to)).map(|t| (t, slot)))
        .collect();
    if hits.is_empty() {
        return;
    }
    hits.sort_by(|a, b| a.0.total_cmp(&b.0));
    for (_, slot) in hits {
        s.done |= 1 << slot;
        let value = if s.drag == Some(BypassDrag::SetAlike) { s.value } else { None };
        if s.drag == Some(BypassDrag::SetAlike) && value.is_none() {
            continue;
        }
        gesture_step(app, s, slot, value);
    }
    app.ui.status = crate::localized_format!("Insert bypass: {} bypassed, {} active", s.bypassed, s.active);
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
fn run_bypass_click(app: &mut SoundApp, track: TrackId, slot: usize, click: BypassClick) {
    let params = match click {
        BypassClick::Slot => json!({"track": track.0, "slot": slot}),
        BypassClick::SlotAndBelow => json!({"track": track.0, "slots": (slot..INSERT_SLOTS).collect::<Vec<_>>()}),
        BypassClick::AllTracks => json!({"tracks": "all", "slot": slot}),
        BypassClick::SelectedTracks => json!({"tracks": "selected", "slot": slot}),
    };
    if let Ok(r) = app.run("mix.insert_bypass", params) {
        app.ui.status = crate::localized_format!("Insert bypass: {} bypassed, {} active", r["bypassed"], r["active"]);
    }
}
