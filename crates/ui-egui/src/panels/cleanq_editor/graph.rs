//! The graph: its ground, grid, a curve per band and their sum, the nodes, and every gesture on
//! them, the gain range button and the four corner shortcuts.

use egui::{CursorIcon, EventFilter, Key, Mesh, Painter, Response, Role, Shape, WidgetInfo};

use super::{
    Align2, BAND_FREQ_MAX, BandCurve, BandV, Begun, Btn, Color32, CornerRadius, Cx, Editor, FREQ_MAX, FREQ_MIN, NodeDrag, Pos2, RANGES, Rect,
    SCALE_H, Sense, SoundApp, Stroke, StrokeKind, Ui, Vec2, WHEEL_PAUSE, add_band, al, audition, band_name, bp, button, choice, cq, db_step,
    end_gesture, format_freq, format_gain, format_q, glyphs, norm_freq, params, params_merged, pos2, pv, q, regular, remove_band, select,
    step_ending_sweep, toggle_dyn, toggle_sweep, tr, vec2, wheel_key, widgets,
};

/// The hit square around a node, and the node's radius.
const NODE_HIT: f32 = 26.0;
const NODE_R: f32 = 8.0;
/// One wheel notch or Page key turns a band's Q by this ratio.
const Q_STEP: f64 = 1.08;
/// The points of trackpad scrolling that make one wheel notch.
const WHEEL_POINTS: f32 = 50.0;

/// Fills between `line` and the height `base`.
fn fill_to(p: &Painter, line: &[Pos2], base: f32, col: Color32) {
    let mut mesh = Mesh::default();
    for w in line.windows(2) {
        let i = mesh.vertices.len() as u32;
        mesh.colored_vertex(w[0], col);
        mesh.colored_vertex(w[1], col);
        mesh.colored_vertex(pos2(w[1].x, base), col);
        mesh.colored_vertex(pos2(w[0].x, base), col);
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i, i + 2, i + 3);
    }
    p.add(Shape::mesh(mesh));
}

/// The per-band curves and the sum of the bands heard (a Side band is silent on a mono track, as
/// in playback and Auto Gain). A band's curve is recomputed only when one of its own
/// settings, the width or the rate changes; the sum is re-added from the kept curves.
fn curves(cx: &Cx, st: &mut Editor) {
    use std::hash::{Hash, Hasher};
    let steps = (cx.geo.plot.width().max(2.0) as usize).min(600);
    let freqs: Vec<f32> = (0..=steps).map(|i| norm_freq(i as f64 / steps as f64).min(cx.sr * 0.499) as f32).collect();
    let all: Vec<(&str, f32)> = cx.ins.params.iter().map(|(k, v)| (k.as_str(), *v)).collect();
    st.curves.resize_with(cq::NUM_BANDS, BandCurve::default);
    for (b, bc) in cx.bands.iter().zip(st.curves.iter_mut()) {
        if !b.used() {
            continue;
        }
        let mut h = std::hash::DefaultHasher::new();
        (b.kind, b.slope, steps).hash(&mut h);
        for v in [b.freq, b.gain, b.q, cx.sr] {
            v.to_bits().hash(&mut h);
        }
        let key = h.finish();
        if bc.key == key && bc.db.len() == steps + 1 {
            continue;
        }
        bc.key = key;
        bc.db = soundcraft_dsp::cleanq_band_response(&all, b.slot, &freqs, cx.sr as f32);
    }
    st.total.clear();
    st.total.resize(steps + 1, 0.0);
    for (b, bc) in cx.bands.iter().zip(st.curves.iter()) {
        if b.used() && cx.heard(b) {
            for (t, v) in st.total.iter_mut().zip(&bc.db) {
                *t += if v.is_finite() { *v } else { 0.0 };
            }
        }
    }
}

pub(super) fn paint(ui: &Ui, cx: &Cx, st: &mut Editor) {
    let c = cx.c;
    let g = cx.graph;
    let geo = cx.geo;
    let pl = geo.plot;
    let p = ui.painter_at(g);
    // The ground: lighter at the bottom.
    let mid = g.top() + g.height() * 0.55;
    crate::widgets::vgradient(&p, Rect::from_min_max(g.min, pos2(g.max.x, mid)), c.graph[2], c.graph[1]);
    crate::widgets::vgradient(&p, Rect::from_min_max(pos2(g.min.x, mid), g.max), c.graph[1], c.graph[0]);

    // The grid: 1-2-5 per decade across, labelled at the decades and the 2s and 5s.
    for decade in 1..=4 {
        let base = 10f64.powi(decade);
        for mult in 1..=9 {
            let f = base * f64::from(mult);
            if !(FREQ_MIN..=FREQ_MAX).contains(&f) {
                continue;
            }
            let x = geo.fx(f).round();
            let major = mult == 1;
            p.line_segment([pos2(x + 0.5, pl.top()), pos2(x + 0.5, pl.bottom())], Stroke::new(1.0, al(c.grid, if major { 0.10 } else { 0.04 })));
            let room = x > pl.left() + 16.0 && x < pl.right() - 16.0;
            if room && (major || mult == 2 || mult == 5) {
                let label = if f >= 10_000.0 {
                    format!("{:.0}k", f / 1000.0)
                } else if f >= 1000.0 {
                    format!("{:.1}k", f / 1000.0)
                } else {
                    format!("{}", f.round() as i64)
                };
                p.text(
                    pos2(x, pl.bottom() + 1.0 + (SCALE_H - 2.0) * 0.5),
                    Align2::CENTER_CENTER,
                    label,
                    regular(9.0),
                    // Every label at full strength, for 4.5:1; only the grid lines fade.
                    c.text_faint,
                );
            }
        }
    }
    let step = db_step(st.range);
    let mut db = -st.range;
    while db <= st.range {
        let y = geo.gy(f64::from(db)).round();
        let zero = db == 0;
        p.line_segment([pos2(pl.left(), y + 0.5), pos2(pl.right(), y + 0.5)], Stroke::new(1.0, al(c.grid, if zero { 0.18 } else { 0.06 })));
        // No label at the edges: the top one is cut off and the bottom one meets the frequencies.
        if !zero && db.abs() != st.range {
            p.text(pos2(pl.left() + 3.0, y), Align2::LEFT_CENTER, format!("{}{db}", if db > 0 { "+" } else { "" }), regular(9.0), c.text_faint);
        }
        db += step;
    }

    // A thin curve per band, then the sum.
    curves(cx, st);
    let steps = st.total.len().saturating_sub(1).max(1);
    let xs = |i: usize| pl.left() + i as f32 / steps as f32 * pl.width();
    for (slot, bc) in st.curves.iter().enumerate() {
        let Some(b) = cx.band(slot) else { continue };
        let sel = st.selected == Some(slot);
        let col = if cx.heard(&b) { cx.band_colour(slot) } else { al(cx.band_colour(slot), 0.25) };
        let pts: Vec<Pos2> = bc.db.iter().enumerate().map(|(i, db)| pos2(xs(i), geo.gy(f64::from(*db)))).collect();
        p.add(Shape::line(pts, Stroke::new(if sel { 1.6 } else { 1.1 }, al(col, if sel { 0.95 } else { 0.5 }))));
    }
    let sum: Vec<Pos2> = st.total.iter().enumerate().map(|(i, db)| pos2(xs(i), geo.gy(f64::from(*db)))).collect();
    fill_to(&p, &sum, geo.gy(0.0), al(c.sum, 0.07));
    p.add(Shape::line(sum, Stroke::new(2.0, c.sum)));

    // The nodes: a circle (a square for Mid or Side), a dashed ring when dynamic, the place's dot.
    let solo = choice(pv(cx.ins, "solo"));
    for b in cx.bands.iter().filter(|b| b.used()) {
        let at = geo.node(b);
        let col = cx.band_colour(b.slot);
        let sel = st.selected == Some(b.slot);
        let alpha = if b.active() { 1.0 } else { 0.4 };
        // A gain beyond the range shown: the node sits on the edge, with an arrow on its inner
        // side pointing out the way the gain lies.
        if b.has_gain() && b.gain.abs() > f64::from(st.range) {
            let s = if b.gain > 0.0 { 1.0 } else { -1.0 };
            let tip = at + vec2(0.0, s * (NODE_R + 3.0));
            let base = at + vec2(0.0, s * (NODE_R + 9.0));
            p.add(Shape::convex_polygon(vec![tip, base + vec2(-5.0, 0.0), base + vec2(5.0, 0.0)], al(col, alpha), Stroke::NONE));
        }
        if b.dyn_ && b.has_gain() {
            let ring: Vec<Pos2> = (0..=48).map(|i| i as f32 / 48.0 * std::f32::consts::TAU).map(|a| at + vec2(a.cos(), a.sin()) * 13.0).collect();
            p.extend(Shape::dashed_line(&ring, Stroke::new(1.0, al(col, 0.8 * alpha)), 3.0, 3.0));
        }
        if sel {
            p.circle_filled(at, NODE_R + 4.0, al(c.grid, 0.18));
        }
        for i in (1..=3).rev() {
            p.circle_filled(at, NODE_R + i as f32 * 2.0, al(col, 0.10 * alpha / i as f32));
        }
        let soloed = solo == b.slot as i32 + 1 || st.soloing == Some(b.slot);
        let ring_col = if soloed { c.warn } else { al(c.text_bright, 0.85) };
        if b.place == q::PLACE_MID || b.place == q::PLACE_SIDE {
            let bx = Rect::from_center_size(at, vec2(NODE_R * 2.0, NODE_R * 2.0));
            p.rect_filled(bx, CornerRadius::same(4), al(col, alpha));
            p.rect_stroke(bx.shrink(1.0), CornerRadius::same(4), Stroke::new(2.0, al(ring_col, alpha)), StrokeKind::Middle);
        } else {
            p.circle_filled(at, NODE_R, al(col, alpha));
            p.circle_stroke(at, NODE_R - 1.0, Stroke::new(2.0, al(ring_col, alpha)));
        }
        if b.place != q::PLACE_STEREO {
            p.circle_filled(at, 2.5, al(cx.place_colour(b.place), alpha));
        }
    }
}

/// The type's name, as the type buttons and the corner shortcuts are called.
pub(super) fn type_name(kind: i32) -> &'static str {
    let p = cq::CLEANQ_INFO.param(bp(0, cq::F_TYPE));
    p.and_then(|p| p.choices.get(kind.max(0) as usize)).map_or("", |s| tr(s))
}

pub(super) fn interact(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor) {
    let geo = cx.geo;
    // The graph itself: a click on the ground clears the selection, a double click adds a bell there.
    let bg = ui.interact(cx.graph, ui.scope_id().with("cleanq-graph"), Sense::click());
    bg.widget_info(|| WidgetInfo::labeled(Role::Canvas, true, tr("Frequency response")));
    crate::widgets::show_focus(ui.painter(), cx.graph, &bg);
    if std::mem::take(&mut st.focus_graph) {
        bg.request_focus();
    }
    if bg.double_clicked()
        && let Some(at) = bg.interact_pointer_pos()
        && geo.plot.contains(at)
    {
        add_band(app, cx, st, q::TYPE_BELL, geo.xf(at.x), geo.yg(at.y).clamp(-30.0, 30.0));
    } else if bg.clicked() {
        select(st, None);
    }
    edges(app, ui, cx, st);
    for slot in 0..cq::NUM_BANDS {
        if let Some(b) = cx.band(slot) {
            node(app, ui, cx, st, b);
        }
    }
    // A run of the wheel that no node took scrolls the view, and may carry a node under the pointer.
    let now = ui.input(|i| i.time);
    let unclear = st.begun.is_some_and(|b| b.at == now && b.way.length() < CLEAR_WAY);
    // So does one that goes on beside the node whose Q it turned.
    if st.wheel.is_none_or(|(_, at)| at < now) && !unclear && wheel_moved(ui) != Vec2::ZERO {
        st.scrolled = Some(now);
        // A run still unclear on a band has gone on as a scroll: what it held back goes to the view.
        if let Some(b) = st.begun.take().filter(|b| now - b.at <= WHEEL_PAUSE)
            && ui.rect_contains_pointer(ui.clip_rect())
        {
            ui.ctx().input_mut(|i| i.smooth_scroll_delta += b.held);
        }
    }
    // Alt held on a node solos its band until the button comes up: whenever no button is down,
    // so a release the window missed does not leave it held.
    if !ui.input(|i| i.pointer.any_down()) {
        if st.soloing.take().is_some() {
            audition(app, cx, None);
        }
        (st.drag, st.shortcut) = (None, None);
    }
}

/// A swipe's movement, in notches, before it counts as up and down or sideways: its first points lean any way.
const CLEAR_WAY: f32 = 0.1;

/// The wheel's movement this frame, in notches: whole ones, however many came; a trackpad's points add up to notches.
fn wheel_moved(ui: &Ui) -> Vec2 {
    ui.input(|i| {
        i.raw
            .events
            .iter()
            .map(|e| match e {
                egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, .. } => *delta / WHEEL_POINTS,
                egui::Event::MouseWheel { delta, .. } => *delta,
                _ => Vec2::ZERO,
            })
            .fold(Vec2::ZERO, |sum, moved| sum + moved)
    })
}

/// The range button at the left edge and the four corner shortcuts.
fn edges(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor) {
    let c = cx.c;
    let g = cx.graph;
    let h = 18.0;
    let rr = Rect::from_min_size(pos2(g.left() + 4.0, g.center().y - h * 0.5), vec2(42.0, h));
    let label = format!("\u{00B1}{}", st.range);
    let name = format!("{label}, {}", tr("gain range"));
    let resp = button(ui, rr, &c, Btn::new(&label).name(&name).key("range"));
    egui::Popup::menu(&resp).show(|ui| {
        for r in RANGES {
            if ui.add(egui::Button::selectable(st.range == r, format!("\u{00B1}{r} dB"))).clicked() {
                st.range = r;
                ui.close();
            }
        }
    });

    // Click one for a band at its usual place; drag it to put the band where it is let go.
    let (cw, chh, inset) = (34.0, 26.0, 10.0);
    let corners = [
        (q::TYPE_LOW_CUT, pos2(g.left() + inset, g.top() + inset)),
        (q::TYPE_HIGH_CUT, pos2(g.right() - inset - cw, g.top() + inset)),
        (q::TYPE_LOW_SHELF, pos2(g.left() + inset, g.bottom() - inset - chh - SCALE_H)),
        (q::TYPE_HIGH_SHELF, pos2(g.right() - inset - cw, g.bottom() - inset - chh - SCALE_H)),
    ];
    for (kind, at) in corners {
        let r = Rect::from_min_size(at, vec2(cw, chh));
        let name = format!("{} {}", tr("Add a"), type_name(kind));
        let resp = ui.interact(r, ui.scope_id().with(("cleanq-corner", kind)), Sense::click_and_drag());
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
        let p = ui.painter();
        p.rect_filled(r, CornerRadius::same(5), al(c.field, 0.85));
        p.rect_stroke(r, CornerRadius::same(5), Stroke::new(1.0, if resp.hovered() { c.border_hover } else { c.border }), StrokeKind::Inside);
        glyphs::draw_type(p, kind, r.shrink2(vec2(r.width() * 0.14, r.height() * 0.22)), widgets::ink(&c, &resp, false));
        widgets::focus_ring(ui, r, &c, &resp);
        let low = kind == q::TYPE_LOW_CUT || kind == q::TYPE_LOW_SHELF;
        if resp.dragged()
            && resp.total_drag_delta().is_some_and(|d| d.length() >= 4.0)
            && let Some(pp) = resp.interact_pointer_pos()
        {
            st.shortcut = Some((kind, pp));
        }
        if resp.drag_stopped() {
            if let Some((k, at)) = st.shortcut.take()
                && g.contains(at)
            {
                add_band(app, cx, st, k, cx.geo.xf(at.x), cx.geo.yg(at.y).clamp(-30.0, 30.0));
            }
        } else if resp.clicked() {
            add_band(app, cx, st, kind, if low { 80.0 } else { 8000.0 }, if low { -3.0 } else { 3.0 });
        }
    }
}

/// What a band's node reads out: its type, frequency, gain (when it has one), Q and state.
fn node_text(b: &BandV) -> String {
    let mut s = format!("{}, {}", type_name(b.kind), format_freq(b.freq));
    if b.has_gain() {
        s += &format!(", {}", format_gain(b.gain));
    }
    s += &format!(", Q {}", format_q(b.q));
    if b.dyn_ && b.has_gain() {
        s += &format!(", {}", tr("Dynamic"));
    }
    if !b.active() {
        s += &format!(", {}", tr("Off"));
    }
    s
}

/// A run of the wheel begins on the node in `slot` with `wheel`: it adds to the movement already made there, not on
/// another band. Returns the movement so far, the scrolling held back before this frame's, and what another band's run
/// held back, which goes to the view whatever this one comes to.
fn begin_run(ui: &Ui, st: &mut Editor, slot: usize, now: f64, wheel: Vec2) -> (Vec2, Vec2, Vec2) {
    let before = st.begun.take().filter(|b| now - b.at <= WHEEL_PAUSE);
    let (way, held, released) = match before {
        Some(b) if b.slot == slot => (b.way, b.held, Vec2::ZERO),
        other => (Vec2::ZERO, Vec2::ZERO, other.map_or(Vec2::ZERO, |b| b.held)),
    };
    let wheel = wheel + way;
    let smooth = ui.input(|i| i.smooth_scroll_delta);
    st.begun = Some(Begun { slot, way: wheel, held: held + smooth, at: now });
    (wheel, held, released)
}

/// What a run that began this frame comes to: the Q takes it, or the view does (with the scrolling held back), or its
/// way is not clear yet and the view waits.
fn settle_run(ui: &Ui, st: &mut Editor, turns: bool, wheel: Vec2, held: Vec2) {
    if turns {
        st.begun = None;
    } else if wheel.length() >= CLEAR_WAY {
        st.begun = None;
        ui.ctx().input_mut(|i| i.smooth_scroll_delta += held);
    } else {
        ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
    }
}

/// A band's node: press and drag it (Shift for fine, Ctrl or Cmd to keep to one axis, Alt to
/// solo it while held), turn its Q with the wheel, double-click it to make it dynamic,
/// right-click it to remove it. With the focus it is the selected band and the keys edit it.
fn node(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor, b: BandV) {
    let geo = cx.geo;
    let slot = b.slot;
    let at = geo.node(&b);
    let r = Rect::from_center_size(at, vec2(NODE_HIT, NODE_HIT));
    let id = ui.scope_id().with(("cleanq-node", slot));
    let resp = ui.interact(r, id, Sense::click_and_drag());
    let sel = st.selected == Some(slot);
    resp.widget_info(|| {
        let mut info = WidgetInfo::slider(true, b.freq, band_name(slot));
        info.current_text_value = Some(node_text(&b));
        info.selected = Some(sel);
        info
    });
    if st.focus_node == Some(slot) {
        st.focus_node = None;
        resp.request_focus();
        resp.scroll_to_me(None);
    }
    if resp.gained_focus() {
        select(st, Some(slot));
    }
    let (pressed, mods) = ui.input(|i| (i.pointer.primary_pressed(), i.modifiers));
    if pressed && resp.is_pointer_button_down_on() {
        select(st, Some(slot));
        resp.request_focus();
        if mods.alt {
            // An audition beside the session: playback hears it, history and saves never see it.
            st.soloing = Some(slot);
            audition(app, cx, Some(slot));
        }
    }
    if resp.drag_started() && st.soloing.is_none() {
        end_gesture(app);
        // A drag ends any wheel run, so the run's pause cannot end the drag's undo step.
        if st.wheel.take().is_some() {
            st.wheel_run += 1;
            st.wheel_rest = 0.0;
        }
        let start = ui.input(|i| i.pointer.press_origin()).unwrap_or(at);
        st.drag = Some(NodeDrag { slot, start, freq: b.freq, gain: b.gain, axis: 0 });
    }
    if resp.dragged()
        && let Some(mut d) = st.drag.filter(|d| d.slot == slot)
        && let Some(p) = resp.interact_pointer_pos()
    {
        let fine = if mods.shift { 0.25 } else { 1.0 };
        let mut delta = (p - d.start) * fine;
        if mods.ctrl || mods.command {
            if d.axis == 0 && delta.length() > 4.0 {
                d.axis = if delta.x.abs() > delta.y.abs() { 1 } else { 2 };
            }
            match d.axis {
                1 => delta.y = 0.0,
                2 => delta.x = 0.0,
                _ => {}
            }
        }
        st.drag = Some(d);
        let f = geo.xf(geo.fx(d.freq) + delta.x).clamp(FREQ_MIN, BAND_FREQ_MAX);
        let mut list = vec![(bp(slot, cq::F_FREQ), f as f32)];
        if b.has_gain() {
            // Relative to where the gain was, so a node pinned to the edge moves from its own value.
            let g = d.gain - f64::from(delta.y) * geo.db_per_point();
            list.push((bp(slot, cq::F_GAIN), g.clamp(-30.0, 30.0) as f32));
        }
        params_merged(app, cx, &list, "node");
    }
    if resp.drag_stopped() && st.drag.take().is_some() {
        end_gesture(app);
    }
    if st.drag.is_some_and(|d| d.slot == slot) {
        ui.ctx().set_cursor_icon(CursorIcon::Grabbing);
    }
    if resp.secondary_clicked() {
        remove_band(app, cx, st, slot);
        return;
    }
    if resp.double_clicked() {
        toggle_dyn(app, cx, slot);
    }
    // The wheel over the node turns its Q; a run of turns over one node is one undo step.
    // A run that began beside the node scrolls until it rests (a trackpad's momentum included), and so does one that
    // begins sideways, or one that went on beside the node the Q was last turned on.
    let now = ui.input(|i| i.time);
    let mut wheel = wheel_moved(ui);
    let turned = wheel != Vec2::ZERO;
    let scrolls = st.scrolled.is_some_and(|at| now - at <= WHEEL_PAUSE && st.wheel.is_none_or(|(_, turned_at)| at > turned_at));
    let mut released = Vec2::ZERO;
    if resp.hovered() && !scrolls {
        let begins = st.wheel.is_none() && turned;
        let mut held = Vec2::ZERO;
        if begins {
            (wheel, held, released) = begin_run(ui, st, slot, now, wheel);
        }
        let turns = st.wheel.is_some() || wheel.length() >= CLEAR_WAY && wheel.y.abs() >= wheel.x.abs();
        if begins {
            settle_run(ui, st, turns, wheel, held);
        }
        let moved = if turns { wheel.y } else { 0.0 };
        if moved != 0.0 {
            // Movement short of a notch over another node does not count toward this one.
            if st.wheel.is_some_and(|(s, _)| s != slot) {
                st.wheel_rest = 0.0;
            }
            st.wheel_rest += moved;
        } else if turned && st.wheel.is_some_and(|(s, _)| s == slot) {
            // A frame of this node's turning run that only moves sideways doesn't end it.
            st.wheel = Some((slot, now));
        }
        let notches = st.wheel_rest.trunc();
        st.wheel_rest -= notches;
        if moved != 0.0 {
            if st.wheel.is_some_and(|(s, _)| s != slot) {
                st.wheel_run += 1;
                end_gesture(app);
            }
            let qv = (b.q * Q_STEP.powf(f64::from(notches))).clamp(0.025, 40.0);
            params_merged(app, cx, &[(bp(slot, cq::F_Q), qv as f32)], &wheel_key(st, slot));
            st.wheel = Some((slot, now));
        }
    }
    // The wheel is the node's: the window under it does not scroll, nor in the passes that smooth a notch out, also when
    // the pointer has left the node by then.
    let beside = |at: f64| st.scrolled.is_some_and(|scrolled| scrolled > at);
    if st.wheel.is_some_and(|(s, at)| s == slot && (resp.hovered() || !turned && !beside(at))) {
        ui.ctx().input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
    }
    // Added after the node has had its say: another band's scrolling is not this node's.
    ui.ctx().input_mut(|i| i.smooth_scroll_delta += released);
    if resp.has_focus() {
        node_keys(app, ui, cx, st, &b, &resp);
    }
}

/// The keys on a focused node: the arrows move it (Shift for fine steps), Page Up and Page Down
/// turn its Q, Delete or Backspace removes it, D makes it dynamic, S sweeps it, Escape clears the
/// selection. Each press is an undo step of its own.
fn node_keys(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, st: &mut Editor, b: &BandV, resp: &Response) {
    // The arrows stay with the node instead of moving the focus, and so does Escape until it has
    // cleared the selection below.
    ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, EventFilter { horizontal_arrows: true, vertical_arrows: true, tab: false, escape: true }));
    let slot = b.slot;
    // Each press steps from where the one before left the band, not from the frame's start.
    let (mut freq, mut gain, mut q) = (b.freq, b.gain, b.q);
    let events = ui.input(|i| i.events.clone());
    for e in events {
        let egui::Event::Key { key, pressed: true, modifiers: m, .. } = e else { continue };
        if m.alt || m.command || m.ctrl {
            continue;
        }
        let octaves = if m.shift { 1.0 / 48.0 } else { 1.0 / 12.0 };
        let db = if m.shift { 0.1 } else { 0.5 };
        match key {
            Key::ArrowLeft | Key::ArrowRight => {
                let k = if key == Key::ArrowRight { octaves } else { -octaves };
                freq = (freq * 2f64.powf(k)).clamp(FREQ_MIN, BAND_FREQ_MAX);
                params(app, cx, &[(bp(slot, cq::F_FREQ), freq as f32)]);
                st.focus_node = Some(slot);
            }
            Key::ArrowUp | Key::ArrowDown if b.has_gain() => {
                gain = (gain + if key == Key::ArrowUp { db } else { -db }).clamp(-30.0, 30.0);
                step_ending_sweep(app, cx, st, slot, (bp(slot, cq::F_GAIN), gain as f32));
                // The view follows the node.
                st.focus_node = Some(slot);
            }
            Key::PageUp | Key::PageDown => {
                q = (q * Q_STEP.powf(if key == Key::PageUp { 1.0 } else { -1.0 })).clamp(0.025, 40.0);
                step_ending_sweep(app, cx, st, slot, (bp(slot, cq::F_Q), q as f32));
            }
            Key::Delete | Key::Backspace => {
                remove_band(app, cx, st, slot);
                resp.surrender_focus();
            }
            Key::D => toggle_dyn(app, cx, slot),
            Key::S => toggle_sweep(app, cx, st, slot),
            Key::Escape => {
                select(st, None);
                resp.surrender_focus();
            }
            _ => {}
        }
    }
}
