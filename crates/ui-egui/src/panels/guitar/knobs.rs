//! What the chosen effect has: its file, its own presets and its knobs, by groups.

use super::{
    Align2, BAD, Color32, Cx, DIM, Effect, GLOW, INK, Node, PANEL, Rect, Sense, SoundApp, Stroke, StrokeKind, Ui, View, bold, choose, colour, face,
    json, mono, pos2, regular, run, show_focus, tr, vec2, white, within, word,
};
use soundcraft_dsp::plugins::guitar::catalog::Knob;

const CELL: egui::Vec2 = vec2(82.0, 92.0);

pub(super) fn show(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, view: &mut View, r: Rect) {
    ui.painter().rect(r, 5.0, PANEL, Stroke::new(1.0, white(0.07)), StrokeKind::Inside);
    let Some((node, effect)) = cx.rig.node(view.chosen).and_then(|n| Some((n, n.effect()?))) else {
        let hint =
            if cx.rig.nodes.is_empty() { "Add a pedal or an amplifier with the + above" } else { "This effect isn't in this version of the app" };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, tr(hint), regular(13.0), DIM);
        return;
    };
    let r = r.shrink2(vec2(12.0, 8.0));
    let c = colour(Some(effect));
    ui.painter().text(r.min + vec2(0.0, 13.0), Align2::LEFT_CENTER, word(&effect.name), bold(16.0), if node.on { c } else { DIM });
    let mut top = within(ui, Rect::from_min_max(pos2(r.left() + 260.0, r.top()), pos2(r.right(), r.top() + 26.0)));
    top.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
        if effect.params.iter().any(|k| k.advanced) {
            ui.toggle_value(&mut view.all, tr("All Settings")).on_hover_text(tr("Shows the finer settings too"));
        }
        if !effect.presets.is_empty() {
            ui.menu_button(tr("Presets"), |ui| {
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for start in &effect.presets {
                        if ui.button(word(&start.name)).clicked() {
                            run(app, cx, "mix.guitar_set", json!({"id": node.id, "preset": start.name}), None);
                            ui.close();
                        }
                    }
                });
            });
        }
        for k in (0..effect.files()).rev() {
            file(app, ui, cx, node, effect, k);
        }
    });
    let mut body = within(ui, r.with_min_y(r.top() + 32.0));
    egui::ScrollArea::vertical().id_salt(("guitar_knobs", node.id)).auto_shrink(false).show(&mut body, |ui| {
        let shown = |k: &&Knob| (view.all || !k.advanced) && (k.when.is_empty() || k.when_values.contains(&node.value(&k.when)));
        let mut groups: Vec<(&str, Vec<&Knob>)> = Vec::new();
        for k in effect.params.iter().filter(shown) {
            match groups.iter_mut().find(|g| g.0 == k.group) {
                Some(g) => g.1.push(k),
                None => groups.push((&k.group, vec![k])),
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for (name, knobs) in groups {
                group(app, ui, cx, node, name, &knobs, c);
            }
        });
    });
}

/// The knobs that go together, in as many rows as the window's width asks for.
fn group(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, node: &Node, name: &str, knobs: &[&Knob], c: Color32) {
    let long = |k: &Knob| k.labels.iter().any(|l| word(l).chars().count() > 16);
    let wide = |k: &Knob| {
        CELL.x
            * if k.labels.is_empty() {
                1.0
            } else if long(k) {
                2.8
            } else {
                1.7
            }
    };
    let most = ui.max_rect().width() - 12.0;
    let mut places = Vec::new();
    let (mut x, mut y, mut right) = (0.0f32, 0.0f32, 0.0f32);
    for k in knobs {
        if x > 0.0 && x + wide(k) > most {
            (x, y) = (0.0, y + CELL.y);
        }
        places.push(vec2(x, y));
        x += wide(k);
        right = right.max(x);
    }
    let (r, _) = ui.allocate_exact_size(vec2(right + 10.0, y + CELL.y + 22.0), Sense::hover());
    ui.painter().rect(r, 5.0, Color32::from_rgb(30, 29, 32), Stroke::new(1.0, white(0.06)), StrokeKind::Inside);
    let title = word(if name.is_empty() { "Common" } else { name });
    let title: String = title.chars().take(1).flat_map(char::to_uppercase).chain(title.chars().skip(1)).collect();
    ui.painter().text(r.min + vec2(8.0, 11.0), Align2::LEFT_CENTER, title, bold(10.5), DIM);
    for (k, at) in knobs.iter().zip(places) {
        let at = Rect::from_min_size(r.min + vec2(5.0, 20.0) + at, vec2(wide(k), CELL.y));
        if !k.labels.is_empty() {
            list(app, ui, cx, node, k, at);
        } else if k.is_switch() {
            switch(app, ui, cx, node, k, at, c);
        } else {
            knob(app, ui, cx, node, k, at, c);
        }
    }
}

fn set(app: &mut SoundApp, cx: &Cx, node: &Node, k: &Knob, v: f64) {
    let gesture = format!("{}:{}", node.id, k.id);
    run(app, cx, "mix.guitar_set", json!({"id": node.id, "params": {&k.id: v}}), Some(&gesture));
}

fn title(ui: &Ui, k: &Knob, r: Rect) {
    let text = ui.painter().layout_no_wrap(word(&k.name).to_owned(), regular(10.5), DIM);
    let size = if text.size().x > r.width() - 4.0 { (10.5 * (r.width() - 4.0) / text.size().x).max(7.5) } else { 10.5 };
    let p = ui.painter().with_clip_rect(r.expand2(vec2(2.0, 0.0)));
    p.text(pos2(r.center().x, r.top() + 7.0), Align2::CENTER_CENTER, word(&k.name), regular(size), DIM);
}

fn list(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, node: &Node, k: &Knob, r: Rect) {
    title(ui, k, r);
    let now = (node.value(&k.id) - k.min).round().max(0.0) as usize;
    let shown = word(k.labels.get(now).map_or("", String::as_str));
    let mut picked = None;
    let mut c = within(ui, Rect::from_min_size(r.min + vec2(5.0, 28.0), vec2(r.width() - 10.0, 24.0)));
    let menu = egui::ComboBox::from_id_salt(("guitar_list", node.id, &k.id)).width(r.width() - 12.0).selected_text(shown).truncate();
    let menu = menu.height(340.0).show_ui(&mut c, |ui| {
        let mut group = "";
        for (i, label) in k.labels.iter().enumerate() {
            if let Some(g) = k.label_groups.get(i).filter(|g| *g != group) {
                group = g;
                ui.label(egui::RichText::new(word(g)).color(DIM));
            }
            if ui.selectable_label(i == now, word(label)).clicked() {
                picked = Some(i);
            }
        }
    });
    menu.response.accessible_name(word(&k.name));
    if let Some(i) = picked.filter(|i| *i != now) {
        set(app, cx, node, k, k.min + i as f64);
        app.engine.end_merge();
    }
}

fn switch(app: &mut SoundApp, ui: &Ui, cx: &Cx, node: &Node, k: &Knob, r: Rect, c: Color32) {
    title(ui, k, r);
    let on = node.value(&k.id) >= 0.5;
    let at = Rect::from_center_size(r.center() - vec2(0.0, 4.0), vec2(24.0, 40.0));
    let resp = ui.interact(at, ui.scope_id().with(("guitar_toggle", node.id, &k.id)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, word(&k.name)));
    let p = ui.painter();
    p.rect(at, 6.0, Color32::from_rgb(14, 14, 16), Stroke::new(1.0, white(0.2)), StrokeKind::Inside);
    let y = if on { at.top() + 11.0 } else { at.bottom() - 11.0 };
    let lever = Rect::from_center_size(pos2(at.center().x, y), vec2(18.0, 16.0));
    p.rect_filled(lever, 4.0, if on { c } else { Color32::from_rgb(90, 86, 84) });
    show_focus(p, at, &resp);
    p.text(pos2(r.center().x, r.bottom() - 11.0), Align2::CENTER_CENTER, word(if on { "On" } else { "Off" }), mono(10.0), INK);
    if resp.clicked() {
        set(app, cx, node, k, if on { 0.0 } else { 1.0 });
        app.engine.end_merge();
    }
}

fn knob(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, node: &Node, k: &Knob, r: Rect, c: Color32) {
    title(ui, k, r);
    let round = Rect::from_center_size(pos2(r.center().x, r.top() + 42.0), egui::Vec2::splat(50.0));
    let resp = ui.interact(round, ui.scope_id().with(("guitar_knob", node.id, &k.id)), Sense::click_and_drag());
    let v = node.value(&k.id);
    let shown = |v: f64| crate::localization::current_language().localize_decimal(&k.text(v));
    resp.widget_info(|| egui::WidgetInfo::slider(true, v, word(&k.name)));
    crate::widgets::say_value(&resp, || shown(v));
    let at = k.to_travel(v) as f32;
    // A knob with steps follows the mouse between them.
    let held = resp.id.with("held");
    let from = if resp.dragged() { ui.data(|d| d.get_temp::<f32>(held)).unwrap_or(at) } else { at };
    let to = turned(ui, &resp, from);
    if resp.dragged() {
        ui.data_mut(|d| d.insert_temp(held, to));
    } else {
        ui.data_mut(|d| d.remove::<f32>(held));
    }
    let mut now = if to == from { v } else { k.of_travel(f64::from(to)) };
    if resp.double_clicked() {
        now = k.default;
    }
    let field = Rect::from_center_size(pos2(r.center().x, r.bottom() - 11.0), vec2(r.width() - 10.0, 16.0));
    if let Some(typed) = value(ui, k, now, field) {
        now = typed;
    }
    if now != v {
        set(app, cx, node, k, now);
    }
    rest(app, &resp);
    face(ui.painter(), round, k.to_travel(now) as f32, c);
    show_focus(ui.painter(), round, &resp);
}

/// The value under a knob, which is typed too.
fn value(ui: &mut Ui, k: &Knob, now: f64, r: Rect) -> Option<f64> {
    let share = k.is_share();
    let by = if share { 100.0 } else { 1.0 };
    let suffix = match k.unit.as_str() {
        _ if share => " %".to_owned(),
        "amount" | "blend" | "" | "ratio" | "x" | "pan" | "harmonics" => String::new(),
        ":1" => ":1".to_owned(),
        unit => format!(" {unit}"),
    };
    let span = k.max - k.min;
    let digits = if share || span >= 300.0 || k.step >= 1.0 {
        0
    } else if span >= 3.0 {
        1
    } else {
        2
    };
    let mut typed = now * by;
    let drag = egui::DragValue::new(&mut typed).range(k.min * by..=k.max * by).speed(span * by * 0.003).suffix(suffix);
    let mut c = within(ui, r);
    c.style_mut().override_font_id = Some(mono(10.0));
    let name = crate::localized_format!("{name}, value", name = word(&k.name));
    let resp = c.add_sized(r.size(), drag.max_decimals(digits).min_decimals(digits)).accessible_name(name);
    resp.changed().then(|| k.clamp(typed / by))
}

/// Where a knob is, 0 to 1, after what the mouse and the keys did to it.
pub(super) fn turned(ui: &Ui, resp: &egui::Response, was: f32) -> f32 {
    let mut at = was;
    if resp.dragged() {
        let d = resp.drag_delta();
        let fine = ui.input(|i| i.modifiers.command || i.modifiers.ctrl);
        at += (d.x - d.y) * if fine { 0.0007 } else { 0.006 };
    }
    if resp.has_focus() {
        let arrows = egui::EventFilter { horizontal_arrows: true, vertical_arrows: true, ..Default::default() };
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, arrows));
        for (key, by) in [(egui::Key::ArrowUp, 0.01), (egui::Key::ArrowRight, 0.01), (egui::Key::ArrowDown, -0.01), (egui::Key::ArrowLeft, -0.01)] {
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, key)) {
                at += by;
            }
        }
    }
    at.clamp(0.0, 1.0)
}

/// Once it is let go, what comes next is another step to undo.
pub(super) fn rest(app: &mut SoundApp, resp: &egui::Response) {
    if resp.drag_stopped() || resp.double_clicked() || resp.lost_focus() {
        app.engine.end_merge();
    }
}

/// The button of the capture or response in place `k`.
fn file(app: &mut SoundApp, ui: &mut Ui, cx: &Cx, node: &Node, effect: &Effect, k: usize) {
    let now = node.files.get(k).filter(|f| !f.is_empty());
    let nam = effect.file == "nam";
    let label = match now {
        Some(path) => std::path::Path::new(path).file_stem().map_or_else(|| path.clone(), |s| s.to_string_lossy().into_owned()),
        None => tr(if nam { "Load a Capture (.nam)..." } else { "Load an Impulse Response..." }).to_owned(),
    };
    let short: String = if label.chars().count() > 34 { label.chars().take(33).chain(['…']).collect() } else { label };
    let gone = now.is_some_and(|p| !std::path::Path::new(p).is_file());
    let ink = if gone {
        BAD
    } else if now.is_some() {
        INK
    } else {
        GLOW
    };
    let resp = ui.button(egui::RichText::new(short).color(ink));
    let resp = match now {
        Some(path) if gone => resp.on_hover_text(crate::localized_format!("File not found: {path}", path = path)),
        Some(path) => resp.on_hover_text(path),
        None => resp,
    };
    let put = |path: String| {
        let mut files: Vec<String> = (0..effect.files()).map(|i| node.files.get(i).cloned().unwrap_or_default()).collect();
        if let Some(f) = files.get_mut(k) {
            *f = path;
        }
        // One that is gone would be refused, and with it the new one.
        files.iter_mut().filter(|f| !f.is_empty() && !std::path::Path::new(f.as_str()).is_file()).for_each(String::clear);
        json!({"id": node.id, "files": files})
    };
    if resp.clicked()
        && let Some(path) = choose(app, "mix.guitar_set", if nam { &["nam"] } else { &["wav"] })
    {
        run(app, cx, "mix.guitar_set", put(path), None);
    }
    resp.context_menu(|ui| {
        if ui.add_enabled(now.is_some(), egui::Button::new(tr("Remove the File"))).clicked() {
            run(app, cx, "mix.guitar_set", put(String::new()), None);
            ui.close();
        }
    });
}
