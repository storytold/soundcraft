use super::{SoundApp, Tokens, Ui, json, mono};
use soundcraft_model::TrackId;
use std::io::Write as _;

#[derive(Clone, Default)]
struct Scrub {
    values: Vec<f32>,
    siblings: Vec<TrackId>,
}

/// The setting of a track's MIDI channel (see [`soundcraft_mix::midi_channel_key`]).
fn channel_of(app: &SoundApp, tid: TrackId) -> u8 {
    app.engine.session().edit.value(&soundcraft_mix::midi_channel_key(tid), 0.0).clamp(0.0, f64::from(soundcraft_mix::MPE_CHANNEL)) as u8
}

fn channel_label(set: u8, button: bool) -> String {
    let what = match set {
        0 => crate::localization::text("As recorded").to_string(),
        soundcraft_mix::MPE_CHANNEL => "MPE".to_string(),
        n => n.to_string(),
    };
    if button { crate::localized_format!("MIDI channel: {channel} v", channel = what) } else { what }
}

fn channel_menu(app: &mut SoundApp, ui: &mut egui::Ui, tid: TrackId) {
    let now = channel_of(app, tid);
    let mut picked = None;
    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        for set in [0, soundcraft_mix::MPE_CHANNEL].into_iter().chain(1..=16) {
            if ui.selectable_label(now == set, channel_label(set, false)).clicked() {
                picked = Some(set);
            }
        }
    });
    if let Some(set) = picked {
        ui.close();
        let channel = match set {
            0 => json!("each"),
            soundcraft_mix::MPE_CHANNEL => json!("mpe"),
            n => json!(n),
        };
        let _ = app.run("event.midi_channel", json!({"track": tid.0, "channel": channel}));
    }
}

/// The value of parameter `p` that selects program `i` of `count`.
fn program_value(p: &soundcraft_dsp::ParamInfo, i: usize, count: usize) -> f32 {
    p.min + (p.max - p.min) * i as f32 / count.saturating_sub(1).max(1) as f32
}

/// The plugin's own programs: a list for each part that has some.
fn program_menu(
    app: &mut SoundApp,
    ui: &mut egui::Ui,
    tid: TrackId,
    slot: usize,
    info: &soundcraft_dsp::PluginInfo,
    ins: &soundcraft_model::Insert,
    lists: &[soundcraft_dsp::ProgramList],
) {
    let mut picked = None;
    let mut show = |ui: &mut egui::Ui, list: &soundcraft_dsp::ProgramList| {
        let Some(p) = info.param(&list.param) else { return };
        let count = list.programs.len();
        let now = ins.params.get(p.id).copied().unwrap_or(p.default);
        let half = 0.5 * program_value(p, 1, count) - 0.5 * p.min;
        let row = ui.spacing().interact_size.y;
        egui::ScrollArea::vertical().max_height(420.0).show_rows(ui, row, count, |ui, rows| {
            for i in rows {
                let value = program_value(p, i, count);
                let name = list.programs.get(i).map_or("", String::as_str);
                if ui.selectable_label((value - now).abs() < half, format!("{}  {name}", i + 1)).clicked() {
                    picked = Some((p.id, value));
                }
            }
        });
    };
    match lists {
        [one] => show(ui, one),
        many => {
            for (i, list) in many.iter().enumerate() {
                ui.push_id(i, |ui| ui.menu_button(&list.name, |ui| show(ui, list)));
            }
        }
    }
    if let Some((id, value)) = picked {
        ui.close();
        // The plugin's own controls are told as well: there it sets the values the program brings, which it then reports.
        if slot == soundcraft_mix::INSTRUMENT_SLOT {
            let set = json!({"track": tid.0, "slot": "instrument", "param": id, "value": value});
            if app.run("mix.insert_param", set).is_ok() {
                app.correct_editor(tid, slot, id, value);
            }
        } else {
            app.engine.end_merge();
            let _ = app.edit_insert_param(tid, slot, id, value, "program", true);
            app.engine.end_merge();
        }
    }
}

/// The name of the track or bus the insert's sidechain listens to, if it has one that is there.
fn key_name(app: &SoundApp, tid: TrackId, ins: &soundcraft_model::Insert) -> Option<String> {
    use soundcraft_mix::KeySource;
    let s = app.engine.session();
    let source = soundcraft_mix::key_source(ins).filter(|k| s.track(tid).is_some_and(|t| soundcraft_mix::can_listen(s, t, *k)))?;
    match source {
        KeySource::Track(id) => s.track(id).map(|t| t.name.clone()),
        KeySource::Bus(id) => s.bus(id).map(|b| b.name.clone()),
    }
}

/// The tracks and busses an insert's sidechain can listen to.
fn key_menu(app: &mut SoundApp, ui: &mut egui::Ui, tid: TrackId, slot: usize, ins: &soundcraft_model::Insert) {
    use soundcraft_mix::KeySource;
    let s = app.engine.session();
    let Some(track) = s.track(tid) else { return };
    let now = soundcraft_mix::key_source(ins).filter(|k| soundcraft_mix::can_listen(s, track, *k));
    let offered = |source: KeySource| soundcraft_mix::can_listen(s, track, source) && !soundcraft_mix::makes_a_loop(s, track, source);
    let tracks: Vec<_> = s.tracks.iter().map(|t| (KeySource::Track(t.id), t.name.clone())).filter(|(k, _)| offered(*k)).collect();
    let busses: Vec<_> = s.busses.iter().map(|b| (KeySource::Bus(b.id), b.name.clone())).filter(|(k, _)| offered(*k)).collect();
    let mut picked = None;
    egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
        if ui.selectable_label(now.is_none(), crate::localization::text("None")).clicked() {
            picked = Some(None);
        }
        for (title, list) in [("Tracks", tracks), ("Busses", busses)] {
            if list.is_empty() {
                continue;
            }
            ui.separator();
            ui.label(egui::RichText::new(crate::localization::text(title)).color(Tokens::current().text_dim));
            for (source, name) in list {
                if ui.selectable_label(now == Some(source), name).clicked() {
                    picked = Some(Some(source));
                }
            }
        }
    });
    let Some(source) = picked else { return };
    ui.close();
    let mut params = json!({"track": tid.0, "slot": slot});
    match source {
        Some(KeySource::Track(id)) => params["source_track"] = json!(id.0),
        Some(KeySource::Bus(id)) => params["source_bus"] = json!(id.0),
        None => {}
    }
    let Ok(done) = app.run("mix.insert_key", params) else { return };
    let unheard: Vec<&str> = done["unheard"].as_array().into_iter().flatten().filter_map(serde_json::Value::as_str).collect();
    if !unheard.is_empty() {
        app.ui.status = crate::localized_format!("The sidechain doesn't hear what comes from {auxes}", auxes = unheard.join(", "));
    }
}

/// The settings of an insert a preset keeps: not the sidechain, which names a track or bus of this session.
pub(crate) fn preset_params(params: &std::collections::BTreeMap<String, f32>) -> std::collections::BTreeMap<&str, f32> {
    params.iter().filter(|(k, _)| !soundcraft_mix::is_key_param(k)).map(|(k, v)| (k.as_str(), *v)).collect()
}

/// What a plugin window shows of its insert: everything but the hosted plugin's saved state, which
/// can be large and which the window never reads, so drawing doesn't copy it every frame.
fn window_view(ins: &soundcraft_model::Insert) -> soundcraft_model::Insert {
    soundcraft_model::Insert {
        plugin: ins.plugin.clone(),
        params: ins.params.clone(),
        bypass: ins.bypass,
        active: ins.active,
        preset: ins.preset.clone(),
        state: None,
        sample: ins.sample,
    }
}

/// Draw plugin windows for instrument and insert slots that still exist, removing closed ones from
/// the list. Each window's title says its track, slot and whether it is the reusable or a kept
/// window (#2242), and its first control switches that.
pub(super) fn plugin_windows(app: &mut SoundApp, ctx: &egui::Context) {
    use crate::plugin_windows::{Role, slot_value, window_id};
    if app.ui.plugin_windows.is_empty() {
        return;
    }
    let reusable = app.reusable_plugin_window();
    let mut gone = Vec::new();
    let mut closed = Vec::new();
    // Each window's open Presets menu: its popup layer, which isn't the window's.
    let mut popups: Vec<(egui::LayerId, (soundcraft_model::TrackId, usize))> = Vec::new();
    // By index: a window's controls may open another window, which joins the end of the list.
    let mut i = 0;
    while let Some(&at) = app.ui.plugin_windows.get(i) {
        i += 1;
        let (tid, slot) = at;
        // The instrument slot (an instrument track's instrument) or an insert slot.
        let instrument = slot == soundcraft_mix::INSTRUMENT_SLOT;
        let Some(ins) = app.engine.session().track(tid).and_then(|t| {
            let ins = if instrument { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() };
            ins.map(window_view)
        }) else {
            gone.push(at);
            continue;
        };
        let Some(info) = crate::mix_window::plugin_info(&ins.plugin) else {
            gone.push(at);
            continue;
        };
        let place = app.slot_place(at);
        let role = if reusable == Some(at) { Role::Reusable } else { Role::Kept };
        let role_name = crate::localization::text(if role == Role::Reusable { "reusable window" } else { "kept window" });
        let focus_into = app.ui.plugin_window_focus.into == Some(at);
        let mut open = true;
        let mut window = egui::Window::new(format!("{place} · {} · {role_name}", crate::mix_window::built_in_text(info, info.name)))
            .id(window_id(at))
            .open(&mut open)
            .default_width(match info.view() {
                Some(soundcraft_dsp::PluginView::CleanQ) => super::cleanq_editor::SIZE.x + 20.0,
                Some(_) => 560.0,
                None => 340.0,
            })
            .default_pos(egui::pos2(ctx.content_rect().width() - 380.0, 120.0));
        // The reusable window now showing another plugin stays where it stood.
        if let Some((new, old)) = app.ui.plugin_window_focus.replaced
            && new == at
        {
            if let Some(r) = ctx.memory(|m| m.area_rect(window_id(old))) {
                window = window.current_pos(r.min);
            }
            app.ui.plugin_window_focus.replaced = None;
        }
        if focus_into {
            ctx.move_to_top(egui::LayerId::new(egui::Order::Middle, window_id(at)));
            // A collapsed window opens out, so focus has a control to move to.
            let id = window_id(at).with("collapsing");
            let mut collapsing = egui::collapsing_header::CollapsingState::load_with_default_open(ctx, id, true);
            if !collapsing.is_open() {
                collapsing.set_open(true);
                collapsing.store(ctx);
            }
        }
        let shown = window.show(ctx, |ui| {
            ui.horizontal(|ui| {
                let mut kept = role == Role::Kept;
                let toggle = ui.checkbox(&mut kept, crate::localization::text("Keep this window"));
                // Every plugin window has this toggle: its name also says which window it is.
                let name = format!("{}, {place}", crate::localization::text("Keep this window"));
                toggle.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, kept, &name));
                if toggle.changed() {
                    let _ = app.run("window.plugin_keep", json!({"track": tid.0, "slot": slot_value(slot), "kept": kept}));
                }
                if focus_into {
                    toggle.request_focus();
                }
                // A role another window took from this toggle, said where focus is.
                // It is said once and then goes: the words describe a change, not a state.
                // As the toggle's tooltip it takes no room in the window, so nothing moves when it comes or goes.
                let now = app.last_frame.unwrap_or_default();
                let note = app.ui.plugin_window_focus.announce.as_ref().filter(|(s, ..)| *s == at).and_then(|(_, words, made)| {
                    let left = crate::plugin_windows::ANNOUNCEMENT_SECS - (now - made);
                    (left > 0.0).then_some((words, left))
                });
                if let Some((words, left)) = note {
                    // In place of the toggle's hover text, and a click on what it covers still lands there.
                    egui::Popup::from_response(&toggle).kind(egui::PopupKind::Tooltip).interactable(false).show(|ui| {
                        let said = ui.label(words.as_str());
                        ui.ctx().accesskit_node_builder(said.id, |node| node.set_live(egui::accesskit::Live::Polite));
                    });
                    ui.ctx().request_repaint_after_secs(left as f32);
                } else {
                    toggle.on_hover_text(crate::localization::text("A kept window stays open; the reusable one shows the next insert you click"));
                }
                // Bypass and presets act on insert slots.
                if !instrument {
                    let shown = if ins.preset == "<factory default>" { crate::localization::text(&ins.preset) } else { ins.preset.as_str() };
                    ui.label(egui::RichText::new(shown).color(Tokens::current().text_dim));
                    let label = crate::localization::text(if ins.bypass { "BYPASSED" } else { "Bypass" });
                    if ui.button(label).clicked() {
                        let _ = app.run("mix.insert_bypass", json!({"track": tid.0, "slot": slot}));
                    }
                    let presets = ui.menu_button(crate::localization::text("Presets v"), |ui| {
                        popups.push((ui.layer_id(), at));
                        preset_menu(app, ui, tid, slot, info, &ins);
                        ui.will_parent_close()
                    });
                    // An item that closed the menu had the focus: it goes back to the menu's button.
                    if presets.inner == Some(true) {
                        presets.response.request_focus();
                    }
                    if soundcraft_mix::takes_key(&ins.plugin) {
                        let source = key_name(app, tid, &ins);
                        let label = match &source {
                            Some(name) => crate::localized_format!("Sidechain: {name} v", name = name),
                            None => crate::localization::text("Sidechain v").to_string(),
                        };
                        let menu = ui.menu_button(label, |ui| {
                            popups.push((ui.layer_id(), at));
                            key_menu(app, ui, tid, slot, &ins);
                            ui.will_parent_close()
                        });
                        menu.response.clone().on_hover_text(crate::localization::text(
                            "What the plugin listens to instead of its own track, such as a kick that makes a bass duck",
                        ));
                        if menu.inner == Some(true) {
                            menu.response.request_focus();
                        }
                    }
                }
                let lists = app.player().map(|p| p.program_lists(tid, slot)).unwrap_or_default();
                if !lists.is_empty() {
                    let menu = ui.menu_button(crate::localization::text("Programs v"), |ui| {
                        popups.push((ui.layer_id(), at));
                        program_menu(app, ui, tid, slot, info, &ins, &lists);
                        ui.will_parent_close()
                    });
                    if menu.inner == Some(true) {
                        menu.response.request_focus();
                    }
                }
                if instrument && soundcraft_mix::is_third_party(&ins.plugin) {
                    let menu = ui.menu_button(channel_label(channel_of(app, tid), true), |ui| {
                        popups.push((ui.layer_id(), at));
                        channel_menu(app, ui, tid);
                        ui.will_parent_close()
                    });
                    menu.response.clone().on_hover_text(crate::localization::text(
                        "The MIDI channel the notes are sent on; with MPE, each note bends and swells by itself",
                    ));
                    if menu.inner == Some(true) {
                        menu.response.request_focus();
                    }
                }
                if soundcraft_mix::is_third_party(&ins.plugin) {
                    let open = app.player().is_some_and(|p| p.editor_open(tid, slot));
                    let available = app.player().is_some_and(|p| p.has_editor(tid, slot));
                    let label = crate::localization::text(if open { "Close Plugin Editor" } else { "Open Plugin Editor" });
                    let resp = ui.add_enabled(available, egui::Button::new(label));
                    let resp = if available {
                        resp
                    } else {
                        resp.on_disabled_hover_text(crate::localization::text("This plugin has no editor of its own, or it is not loaded"))
                    };
                    if resp.clicked()
                        && let Some(p) = app.player()
                    {
                        if open {
                            p.close_editor(tid, slot);
                        } else if let Err(e) = p.open_editor(tid, slot) {
                            app.ui.status = format!("{}: {}", info.name, crate::localization::error_text(&e.to_string()));
                        }
                    }
                }
            });
            if instrument && soundcraft_mix::is_third_party(&ins.plugin) {
                // A hosted instrument keeps its sounds and settings in its own editor.
                ui.label(
                    egui::RichText::new(crate::localization::text("Load and edit sounds in the plugin's own editor."))
                        .color(Tokens::current().text_dim),
                );
                return;
            }
            if instrument && ins.plugin == crate::sampler_window::SAMPLER {
                crate::sampler_window::sample_strip(app, ui, tid, &ins);
                ui.add_space(4.0);
            }
            if !instrument && ins.plugin == super::impulse_window::REVERB {
                super::impulse_window::impulse_strip(app, ui, tid, slot, &ins);
                ui.add_space(4.0);
            }
            match info.view() {
                // CleanQ's own editor, alone: its top bar, graph and band cards reach every
                // parameter (and `mix.insert_params` does headlessly), so no generic list.
                Some(soundcraft_dsp::PluginView::CleanQ) if !instrument => {
                    super::cleanq_editor::editor(app, ui, tid, slot, &ins);
                    return;
                }
                // The response with a node per band; the parameter list stays below it.
                Some(soundcraft_dsp::PluginView::Eq(view)) if !instrument && !soundcraft_mix::is_third_party(&ins.plugin) => {
                    super::plugin_view::eq_view(app, ui, tid, slot, info, view, &ins);
                    ui.add_space(4.0);
                }
                _ => {}
            }
            // The window's last refused entry, above the list so it shows wherever the list is
            // scrolled to, until a value applies (typed, stepped or dragged). It belongs to this window
            // while it stays open on this plugin: one left from a closed window, or from the plugin
            // that was in the slot before, is dropped.
            let refusal_id = egui::Id::unique(("plugin_refused", tid.0, slot));
            let pass = ui.ctx().cumulative_pass_nr();
            let refusal = ui.data_mut(|d| match d.get_temp::<Refusal>(refusal_id) {
                Some((seen, plugin, said)) if seen + 1 >= pass && plugin == ins.plugin => {
                    d.insert_temp(refusal_id, (pass, plugin, said.clone()));
                    Some(said)
                }
                Some(_) => {
                    d.remove::<Refusal>(refusal_id);
                    None
                }
                None => None,
            });
            if let Some(said) = refusal {
                // In the theme's text colour, which reads in every theme; the words say it is a refusal.
                ui.label(egui::RichText::new(said).color(Tokens::current().text).strong());
            }
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new(("pg", tid.0, slot)).num_columns(3).show(ui, |ui| {
                    // Built-in parameters are translated; a third-party plugin supplies its own names.
                    let localize_params = !soundcraft_mix::is_third_party(&ins.plugin);
                    for p in info.params {
                        let v = ins.params.get(p.id).copied().unwrap_or(p.default);
                        let label_text = if localize_params { crate::localization::text(p.name) } else { p.name };
                        let label = ui.label(label_text);
                        let mut x = v;
                        let resp = if !p.choices.is_empty() {
                            let mut idx = x.round().max(0.0) as usize;
                            let selected = p.choices.get(idx).copied().unwrap_or("?");
                            let selected_text = if localize_params { crate::localization::text(selected) } else { selected };
                            let r = egui::ComboBox::from_id_salt(("pc", tid.0, slot, p.id)).selected_text(selected_text).show_ui(ui, |ui| {
                                for (i, c) in p.choices.iter().enumerate() {
                                    let choice_text = if localize_params { crate::localization::text(c) } else { c };
                                    ui.selectable_value(&mut idx, i, choice_text);
                                }
                            });
                            x = idx as f32;
                            // An Alt-click (Option-click on a Mac) returns the choice to its
                            // default, as on the sliders, instead of opening the list.
                            if r.response.clicked() && ui.input(|i| i.modifiers.alt) {
                                x = p.default;
                                egui::Popup::close_all(ui.ctx());
                            }
                            r.response
                        } else {
                            let mut wide = f64::from(x);
                            let mut sl = crate::widgets::FineSlider::new(&mut wide, f64::from(p.min)..=f64::from(p.max))
                                .id_salt(p.id)
                                .show_value(false)
                                .default_value(f64::from(p.default));
                            if instrument && crate::sampler_window::whole_number(&ins.plugin, p.id) {
                                sl = sl.integer();
                            }
                            if p.taper == soundcraft_dsp::Taper::Log && p.min > 0.0 {
                                sl = sl.logarithmic(true);
                            }
                            if matches!(p.taper, soundcraft_dsp::Taper::Curve(_)) {
                                sl = sl.curve(p);
                            }
                            let r = sl.show(ui);
                            x = wide as f32;
                            r
                        };
                        // The grid cell's painted label is not an accesskit name; tie the
                        // combo box or slider to it so screen readers and label queries find it.
                        let resp = resp.labelled_by(label.id);
                        // A built-in continuous parameter's value takes typed text. A third-party
                        // plugin's keeps the plugin's own readout, and so does a whole-number one
                        // (the sampler's notes, read by name, and velocities), which takes no fraction.
                        let whole = instrument && crate::sampler_window::whole_number(&ins.plugin, p.id);
                        let typed = p.choices.is_empty() && p.unit != soundcraft_dsp::Unit::Toggle && localize_params && !whole;
                        // A typed value is an undo step of its own, apart from a drag before or after it;
                        // a drag stays one step, as its frames merge.
                        let mut fence = false;
                        let mut cancelled = None;
                        let mut committed = false;
                        let mut scrubbing = false;
                        // The values this field's drag has written, so a cancel that stops partway can tell the
                        // drag's own first half from an edit made by something else.
                        let wrote_id = egui::Id::unique(("plugin_drag_wrote", tid.0, slot, p.id));
                        // The drag's merge key, built only when it is needed.
                        let merge =
                            || if instrument { format!("instrument_param:{}:{}", tid.0, p.id) } else { format!("param:{}:{slot}:{}", tid.0, p.id) };
                        if typed {
                            let (entry, edges) = value_field(ui, label_text, p, x);
                            // Each of the field's gestures is a gesture of its own: one that begins does not join
                            // an earlier drag still merging (the app ends a merge only once no widget holds
                            // the keyboard and the pointer is up), and so Escape can only take back the drag
                            // it ends. A drag cancelled in the same pass as a new one begins is still taken back
                            // below, so its merge is left to the cancel.
                            if edges.began && !matches!(entry, Entry::Cancelled(_)) {
                                ui.data_mut(|d| d.remove::<Scrub>(wrote_id));
                                if app.engine.merge_key() == Some(merge().as_str()) {
                                    app.engine.end_merge();
                                }
                            }
                            committed = edges.committed;
                            match entry {
                                Entry::Value(entered) => {
                                    ui.data_mut(|d| d.remove::<Refusal>(refusal_id));
                                    // Any different value typed applies, however close: a typed value is exact.
                                    if entered != v {
                                        x = entered;
                                        fence = true;
                                        app.engine.end_merge();
                                    }
                                }
                                // A scrub of the field's body is a drag: its frames merge into one undo step.
                                Entry::Scrubbed(scrubbed) => {
                                    ui.data_mut(|d| d.remove::<Refusal>(refusal_id));
                                    x = scrubbed;
                                    scrubbing = true;
                                }
                                Entry::Cancelled(before) => {
                                    ui.data_mut(|d| d.remove::<Refusal>(refusal_id));
                                    cancelled = Some(before);
                                }
                                Entry::Refused(said) => {
                                    ui.data_mut(|d| d.insert_temp::<Refusal>(refusal_id, (pass, ins.plugin.clone(), said)));
                                }
                                Entry::None => {}
                            }
                        }
                        // A cancelled drag takes back its step, so the history is as it was before it. When
                        // it has no step to take back (it ended this pass), the value from before it is
                        // applied instead. A step taken back holds the value from where that step began:
                        // a change elsewhere during the drag (a command, the end of an automation pass)
                        // begins a new step. If the value left is one the drag wrote itself, the rest of the
                        // way back is a step of its own; one it never wrote is another edit's, which stays (the
                        // field lets go of a drag whose value changes under it, so this is a guard).
                        if let Some(before) = cancelled {
                            let wrote = ui.data_mut(|d| d.remove_temp::<Scrub>(wrote_id)).unwrap_or_default();
                            if app.engine.cancel_merge(&merge()) {
                                let now = app
                                    .engine
                                    .session()
                                    .track(tid)
                                    .and_then(|t| if instrument { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() })
                                    .map_or(p.default, |i| i.params.get(p.id).copied().unwrap_or(p.default));
                                let ours = wrote.values.iter().any(|w| (w - now).abs() <= f32::EPSILON);
                                if (now - before).abs() > f32::EPSILON && ours {
                                    x = before;
                                    fence = true;
                                } else if !instrument {
                                    app.correct_editor(tid, slot, p.id, now);
                                    app.restore_linked_editors(wrote.siblings, slot, p);
                                }
                            } else {
                                x = before;
                            }
                        }
                        // A drag's frames move by more than a rounding error; a typed value moves however it was typed.
                        // Near the foot of a hosted plugin's curve a step may be smaller than that, and is still a step.
                        let curve = matches!(p.taper, soundcraft_dsp::Taper::Curve(_));
                        let moved = fence || (x - v).abs() > f32::EPSILON || (curve && x != v);
                        if moved {
                            let applied = if instrument {
                                app.engine
                                    .execute_merged("mix.instrument_param", &json!({"track": tid.0, "param": p.id, "value": x}), &merge())
                                    .ok()
                                    .map(|_| (x, Vec::new()))
                            } else {
                                app.edit_insert_param(tid, slot, p.id, x, &merge(), true)
                            };
                            if scrubbing && let Some((value, siblings)) = applied {
                                ui.data_mut(|d| {
                                    let wrote = d.get_temp_mut_or_default::<Scrub>(wrote_id);
                                    wrote.values.push(value);
                                    wrote.siblings = siblings;
                                });
                            }
                        }
                        let _ = resp;
                        if fence {
                            app.engine.end_merge();
                        }
                        // A drag that was let go is done: its step is no longer one a cancel can take back.
                        if committed {
                            ui.data_mut(|d| d.remove::<Scrub>(wrote_id));
                            if app.engine.merge_key() == Some(merge().as_str()) {
                                app.engine.end_merge();
                            }
                        }
                        if !typed {
                            let shown = if instrument {
                                crate::sampler_window::format_param(&ins.plugin, p, x)
                            } else {
                                app.player().and_then(|pl| pl.editor_value_text(tid, slot, p.id, x)).unwrap_or_else(|| p.format(x))
                            };
                            let shown = if localize_params { crate::localization::text(&shown) } else { &shown };
                            ui.label(egui::RichText::new(shown).font(mono(11.0)));
                        }
                        ui.end_row();
                    }
                });
            });
        });
        super::escape::window(ctx, &shown, &mut open);
        // Focus moved only if the window's body was drawn; otherwise the next frame tries again.
        let body_drawn = shown.as_ref().is_some_and(|w| w.inner.is_some());
        if let Some(w) = shown {
            if instrument && ins.plugin == crate::sampler_window::SAMPLER {
                crate::sampler_window::drop_target(app, ctx, w.response.layer_id, w.response.rect, tid);
            } else if !instrument && ins.plugin == super::impulse_window::REVERB {
                super::impulse_window::drop_target(app, ctx, w.response.layer_id, w.response.rect, tid, slot);
            }
        }
        if focus_into && body_drawn {
            app.ui.plugin_window_focus.into = None;
        }
        if !open {
            closed.push(at);
        }
    }
    if !gone.is_empty() {
        app.ui.plugin_windows.retain(|w| !gone.contains(w));
        let open = &app.ui.plugin_windows;
        app.ui.plugin_window_focus.openers.retain(|(s, _)| open.contains(s));
        // The reusable window now, which a toggle drawn this frame may have changed.
        if app.ui.reusable_plugin_window.is_some_and(|r| !open.contains(&r)) {
            app.ui.reusable_plugin_window = None;
        }
    }
    for at in closed {
        app.close_plugin_window(at);
    }
    // The window keyboard focus is in, for Hide All to return focus from. Focus in a window's
    // Presets menu is in that window.
    let layer = ctx.memory(|m| m.focused()).and_then(|f| ctx.read_response(f)).map(|r| r.layer_id);
    let holder = layer.and_then(|l| {
        let in_popup = popups.iter().find(|(p, _)| *p == l).map(|(_, at)| *at);
        in_popup.or_else(|| app.ui.plugin_windows.iter().copied().find(|at| window_id(*at) == l.id))
    });
    app.ui.plugin_window_focus.holder = holder.filter(|at| app.ui.plugin_windows.contains(at));
}

/// Whether a control in an open plugin window has the keyboard, it is not one that takes typing and no popup is open.
/// The transport keys still reach the shortcuts then, as with the session view focused (#2007).
pub(crate) fn plugin_window_has_keyboard(app: &SoundApp, ctx: &egui::Context) -> bool {
    // A text field types the space; an open menu or choice list keeps its keys.
    if ctx.text_edit_focused() || egui::Popup::is_any_open(ctx) {
        return false;
    }
    let Some(layer) = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|r| r.layer_id) else {
        return false;
    };
    app.ui.plugin_windows.iter().any(|&at| layer.id == crate::plugin_windows::window_id(at))
}

/// A plugin window's last refused entry: the pass it was last shown in, the plugin it was refused
/// by, and the words.
type Refusal = (u64, String, String);

/// What a [`value_field`] did this pass.
enum Entry {
    /// Nothing was entered.
    None,
    /// A value was entered (typed, or stepped by an arrow or the wheel), held to the parameter's range.
    Value(f32),
    /// A frame of a drag on the field's body, which merges with the drag's other frames.
    Scrubbed(f32),
    /// A drag on the field's body was cancelled: the value from before it.
    Cancelled(f32),
    /// The entry was refused (blank, or text that is no value); the text says so.
    Refused(String),
}

/// Where a [`value_field`]'s gesture is this pass.
#[derive(Clone, Copy)]
struct Edges {
    /// A gesture (a drag, or a typing run) began.
    began: bool,
    /// A gesture ended with its value kept.
    committed: bool,
}

/// A parameter's value as a field that takes typed text, with or without its unit ("-6 dB", "2.5k"):
/// Enter applies it and Escape leaves the value as it was. Text that is no value, blank text
/// included, is refused and said so through the live region.
fn value_field(ui: &mut Ui, name: &str, p: &soundcraft_dsp::ParamInfo, x: f32) -> (Entry, Edges) {
    use craft_ui::contract::{Bind, Show as _};
    use soundcraft_dsp::Unit;
    let (unit, most, least) = match p.unit {
        Unit::Db => (Some("dB"), 1, 1),
        Unit::Hz => (Some("Hz"), 1, 0),
        Unit::Ms => (Some("ms"), 1, 1),
        Unit::Percent => (Some("%"), 0, 0),
        Unit::Ratio => (Some(":1"), 1, 1),
        Unit::Semitones => (Some("st"), 0, 0),
        Unit::Cents => (Some("ct"), 0, 0),
        Unit::Seconds => (Some("s"), 2, 2),
        _ => (None, 2, 2),
    };
    let reader = craft_ui::runtime::env::Env::of(ui).units().reader(None);
    // The field writes the region's decimal mark ("-6,5 dB"), so it reads that mark back too.
    let decimal = reader.decimal_separator();
    let parse = p.clone();
    let codec =
        craft_behavior::NumberCodec::new(reader, most).at_least(least).parse_with(move |text| parse.parse_with_decimal(text, decimal).map(f64::from));
    // An arrow press moves the value by a round step near a hundredth of the range, and never by
    // less than the last place the field shows, so every press shows.
    let step = 10f64.powf((f64::from(p.max - p.min) / 100.0).log10().floor()).max(10f64.powi(-(most as i32)));
    let mut field = craft_ui::text::NumberField::named(name.to_string(), Bind::given(f64::from(x)))
        .codec(codec)
        .range(f64::from(p.min)..=f64::from(p.max))
        .step(step)
        .commit_typed(true)
        .submits()
        .cancel_rejected_submit()
        .select_on_focus();
    if let Some(unit) = unit {
        field = field.unit(unit);
    }
    let out = field.show(ui);
    let edges =
        Edges { began: out.edit.events.began(), committed: matches!(out.edit.events.ended(), Some(craft_behavior::EditEvent::Commit { .. })) };
    if out.edit.escaped {
        // Escape over typed text leaves the value as it was. Escape during a scrub cancels it: the value
        // from before it comes back, and the scrub leaves no undo step.
        let entry = match out.edit.events.ended() {
            Some(craft_behavior::EditEvent::Cancel { before: Some(craft_behavior::Mixed::Same(before)), .. }) => {
                Entry::Cancelled(p.clamp(*before as f32))
            }
            _ => Entry::None,
        };
        return (entry, edges);
    }
    // The value is a plain number, which blank text is not, so the field refuses blank text too.
    if out.edit.rejected {
        return (refused(ui, name), edges);
    }
    let events = &out.edit.events;
    let Some(v) = events.landed() else { return (Entry::None, edges) };
    let v = p.clamp(*v as f32);
    // A typed value or a step arrives as one `Set`, or as a gesture that begins and ends in one pass. A scrub runs
    // over several passes: its updates, and the commit or cancel that ends it, are frames of one drag.
    let updated = events.iter().any(|e| matches!(e, craft_behavior::EditEvent::Update { .. }));
    let entered = match events.ended() {
        Some(craft_behavior::EditEvent::Set { .. }) => true,
        Some(_) => events.began() && !updated,
        None => false,
    };
    (if entered { Entry::Value(v) } else { Entry::Scrubbed(v) }, edges)
}

/// Says that the entry in `name`'s field was refused, through the live region.
fn refused(ui: &Ui, name: &str) -> Entry {
    let said = format!("{name}: {}", crate::localization::text("Not a value for this parameter"));
    craft_ui::runtime::access::announce(ui.ctx(), said.clone(), craft_ui::runtime::access::Politeness::Polite);
    Entry::Refused(said)
}

/// Folder for a plugin's user presets.
/// The settings of a built-in plugin's preset that recall applies: the ones the plugin still has, with a number for a
/// value. Old presets can carry others; the rest still apply without them.
pub(crate) fn recallable(
    info: &soundcraft_dsp::PluginInfo,
    params: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    params
        .iter()
        .filter(|(k, val)| info.params.iter().any(|pi| pi.id == k.as_str()) && val.as_f64().is_some_and(f64::is_finite))
        .map(|(k, val)| (k.clone(), val.clone()))
        .collect()
}

pub(crate) fn preset_dir(app: &SoundApp, plugin: &str) -> Option<std::path::PathBuf> {
    app.preset_dir.as_ref().map(|d| d.join(crate::preset_folder_name(plugin)))
}

/// Write a preset without following a link, so a Nightly profile cannot write outside itself: the
/// plugin's folder must be a real directory and the preset file a real file (or absent). The body is
/// staged in the same folder and renamed over the name, which replaces a link there instead of
/// writing through it.
/// Checks a preset folder before presets in it are listed, read, written, renamed or deleted: a real folder (not a
/// link to somewhere else) that the automation roots in force let this caller read, or with `write` change.
pub(crate) fn preset_folder_ok(dir: &std::path::Path, write: bool) -> std::io::Result<()> {
    let meta = std::fs::symlink_metadata(dir)?;
    if !meta.file_type().is_dir() {
        return Err(std::io::Error::other("the preset folder is not a directory"));
    }
    let allowed = if write { soundcraft_engine::file_access::check_write(dir) } else { soundcraft_engine::file_access::check_read(dir) };
    allowed.map_err(std::io::Error::other)
}

/// An existing preset's file, checked as [`preset_folder_ok`] does and to be a regular file, not a link.
/// The presets in a plugin's folder: its regular `.json` files (not a folder or link of that name, which no pick
/// could load), by name, unsorted. None from a folder [`preset_folder_ok`] refuses.
pub(crate) fn preset_names(dir: &std::path::Path) -> Vec<String> {
    if preset_folder_ok(dir, false).is_err() {
        return Vec::new();
    }
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    rd.flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .filter_map(|p| p.file_stem().and_then(std::ffi::OsStr::to_str).map(str::to_string))
        .filter(|n| !n.starts_with('.'))
        .collect()
}

pub(crate) fn preset_file(dir: &std::path::Path, name: &str, write: bool) -> std::io::Result<std::path::PathBuf> {
    preset_folder_ok(dir, write)?;
    let file = dir.join(format!("{name}.json"));
    if !std::fs::symlink_metadata(&file)?.file_type().is_file() {
        return Err(std::io::Error::other("the preset is not a regular file"));
    }
    Ok(file)
}

pub(crate) fn save_preset(dir: &std::path::Path, name: &str, body: &serde_json::Value) -> std::io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            soundcraft_engine::file_access::check_write(dir).map_err(std::io::Error::other)?;
            std::fs::create_dir_all(dir)?;
        }
        Err(error) => return Err(error),
    }
    preset_folder_ok(dir, true)?;
    let target = dir.join(format!("{name}.json"));
    if std::fs::symlink_metadata(&target).is_ok_and(|meta| !meta.file_type().is_file()) {
        return Err(std::io::Error::other("the preset is not a regular file"));
    }
    let staged = dir.join(format!(".{name}.json.{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&staged)?;
    if let Err(error) = file.write_all(body.to_string().as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(&staged);
        return Err(error);
    }
    drop(file);
    // A failed move leaves no staged copy behind, so the next save can stage again.
    std::fs::rename(&staged, &target).inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}

/// Saves a preset under the name that was typed, or as near as a file can have it (`AUX` as `_AUX`), and returns that
/// name. Saving again under the same name updates the preset; one that got a `_` in front never replaces another's.
pub(crate) fn save_preset_as(dir: &std::path::Path, typed: &str, body: &serde_json::Value) -> Result<String, String> {
    let name = soundcraft_engine::io::sanitize_name(typed);
    if name != soundcraft_engine::io::name_part(typed) && std::fs::symlink_metadata(dir.join(format!("{name}.json"))).is_ok() {
        return Err(crate::localized_format!("{preset} already exists", preset = name));
    }
    save_preset(dir, &name, body).map_err(|e| e.to_string())?;
    Ok(name)
}

/// Renames a preset file without ever replacing one at `to`, even one that appears meanwhile: linked under the new
/// name (which fails when it exists), then unlinked from the old. Where the file system has no links, it is copied
/// to a file made new under that name (which fails the same way), then the old one is removed.
pub(crate) fn rename_preset(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    match std::fs::hard_link(from, to) {
        Ok(()) => std::fs::remove_file(from).inspect_err(|_| {
            let _ = std::fs::remove_file(to);
        }),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Err(error),
        Err(_) => copy_to_new(from, to, || {}),
    }
}

/// Moves a file's bytes to `to`, which is made new (refused if anything is there, however it got there), then
/// removes `from`. A failure on the way leaves `from` as it was and no half-written `to`. When `from` changed after
/// the copy (another window saved it), it isn't removed: both files are kept and the error says so.
/// `before_remove` runs between the copy and the check (a test changes `from` there).
fn copy_to_new(from: &std::path::Path, to: &std::path::Path, before_remove: impl FnOnce()) -> std::io::Result<()> {
    use std::io::Write;
    let bytes = std::fs::read(from)?;
    let mut out = std::fs::File::create_new(to)?;
    if let Err(error) = out.write_all(&bytes).and_then(|()| out.sync_all()) {
        drop(out);
        let _ = std::fs::remove_file(to);
        return Err(error);
    }
    drop(out);
    before_remove();
    if std::fs::read(from)? != bytes {
        return Err(std::io::Error::other("the preset was saved again while it was being renamed; both copies are kept"));
    }
    std::fs::remove_file(from).inspect_err(|_| {
        let _ = std::fs::remove_file(to);
    })
}

/// Loads a preset file of a VST3 or Audio Unit plugin (`.vstpreset`, `.aupreset`).
fn preset_file_button(app: &mut SoundApp, ui: &mut Ui, tid: soundcraft_model::TrackId, slot: usize, plugin: &str) {
    let extension = if plugin.starts_with(soundcraft_vst3_host::ID_PREFIX) {
        "vstpreset"
    } else if plugin.starts_with(soundcraft_au_host::ID_PREFIX) {
        "aupreset"
    } else {
        return;
    };
    let can_pick = app.services.pick_open.is_some();
    let load = ui.add_enabled(can_pick, egui::Button::new(crate::localization::text("Load Preset File…")));
    let load = if can_pick {
        load
    } else {
        load.on_disabled_hover_text(crate::localization::text("No file chooser here: load a preset with the mix.load_plugin_preset command"))
    };
    if !load.clicked() {
        return;
    }
    if let Some(pick) = &app.services.pick_open
        && let Some(path) = pick("mix.load_plugin_preset", &[extension])
    {
        match crate::dialogs::unicode(&path) {
            Ok(path) => {
                if let Ok(loaded) = app.run("mix.load_plugin_preset", json!({"track": tid.0, "slot": slot, "path": path})) {
                    let name = loaded["preset"].as_str().unwrap_or_default();
                    app.ui.status = match loaded["linked"].as_array().map_or(0, Vec::len) {
                        0 => crate::localized_format!("Loaded preset {name}", name = name),
                        n => crate::localized_format!("Loaded preset {name}, also on linked tracks: {n}", name = name, n = n),
                    };
                }
            }
            Err(e) => app.ui.status = crate::localization::error_text(&e.to_string()),
        }
        app.ui.announce_status();
    }
    ui.close();
}

/// Factory default plus user presets for a plugin insert; user presets need a desktop preset directory.
fn preset_menu(
    app: &mut SoundApp,
    ui: &mut Ui,
    tid: soundcraft_model::TrackId,
    slot: usize,
    info: &soundcraft_dsp::PluginInfo,
    ins: &soundcraft_model::Insert,
) {
    if ui.button(crate::localization::text("<factory default>")).clicked() {
        let defaults: serde_json::Map<String, serde_json::Value> = info.params.iter().map(|p| (p.id.to_string(), json!(p.default))).collect();
        let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": defaults, "preset": "<factory default>"}));
        ui.close();
    }
    preset_file_button(app, ui, tid, slot, info.id);
    let Some(dir) = preset_dir(app, info.id) else {
        ui.label(crate::localization::text("User presets need the desktop app."));
        return;
    };
    // Listed only from a real folder the automation roots in force allow.
    let mut names = preset_names(&dir);
    names.sort();
    for n in &names {
        if ui.button(n).clicked() {
            if let Ok(file) = preset_file(&dir, n, false)
                && let Ok(text) = std::fs::read_to_string(file)
                && let Ok(v) = serde_json::from_str::<serde_json::Value>(&text)
            {
                // Old presets may carry parameters the plugin no longer exposes; drop them so recall succeeds.
                let params = v.get("params").and_then(serde_json::Value::as_object).map(|p| recallable(info, p)).unwrap_or_default();
                let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": params, "preset": n}));
            }
            ui.close();
        }
    }
    ui.separator();
    let key = egui::Id::unique(("preset_name", tid.0, slot));
    let mut name: String = ui.ctx().memory(|m| m.data.get_temp(key)).unwrap_or_else(|| format!("{} preset", info.name));
    ui.horizontal(|ui| {
        crate::widgets::named_text_field(
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0)),
            crate::localization::text("Preset name"),
        );
        if ui.button(crate::localization::text("Save")).clicked() {
            let body = json!({"format": "soundcraft-plugin-preset", "plugin": info.id, "params": preset_params(&ins.params)});
            let saved = save_preset_as(&dir, &name, &body);
            app.ui.status = match &saved {
                Ok(clean) => crate::localized_format!("Saved preset {clean}", clean = clean),
                Err(e) => crate::localized_format!("Could not save the preset: {e}", e = e),
            };
            if let Ok(clean) = saved {
                let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": {}, "preset": clean}));
                // Saving again updates this preset, also when the name typed had to be changed.
                name = clean;
                // The open pickers (Browser, Slot panel) list the new preset too.
                app.plugin_browser.stale = true;
            }
        }
    });
    ui.ctx().memory_mut(|m| m.data.insert_temp(key, name));
}

#[cfg(test)]
mod tests {
    /// The value a program menu sets: the step itself for a parameter of steps, or its share of another range.
    #[test]
    fn a_program_is_a_step_of_its_parameter() {
        let p = soundcraft_dsp::plugin_info("compressor").unwrap().param("threshold").unwrap();
        assert_eq!([0, 3, 60].map(|i| super::program_value(p, i, 61)), [-60.0, -57.0, 0.0]);
        assert_eq!(super::program_value(p, 0, 1), -60.0);
        let steps = soundcraft_dsp::ParamInfo { min: 0.0, max: 4.0, ..p.clone() };
        assert_eq!([0, 1, 4].map(|i| super::program_value(&steps, i, 5)), [0.0, 1.0, 4.0]);
    }

    /// `AUX` can't be a file's name, so it is saved as `_AUX`: not over the preset someone named that.
    #[test]
    fn a_preset_whose_name_had_to_be_changed_never_replaces_another() {
        let dir = std::env::temp_dir().join(format!("sc-preset-device-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let level = |n: &str| {
            let text = std::fs::read_to_string(dir.join(format!("{n}.json"))).unwrap();
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["level"].clone()
        };
        let save = |n: &str, level: i32| super::save_preset_as(&dir, n, &serde_json::json!({"level": level}));
        assert_eq!(save("_AUX", 1), Ok("_AUX".into()));
        assert!(save("AUX", 2).is_err());
        assert_eq!(level("_AUX"), 1);
        assert_eq!(save(" _AUX ", 3), Ok("_AUX".into()), "saved again under its own name");
        assert_eq!(level("_AUX"), 3);
        for level in [5, 6] {
            assert_eq!(save("Vox (bright)/lead", level), Ok("Vox _bright__lead".into()), "only characters replaced");
        }
        assert_eq!(level("Vox _bright__lead"), 6);
        assert_eq!(save("NUL", 4), Ok("_NUL".into()), "nothing is in the way");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The no-links way of renaming a preset moves it, and never writes over a file already at the new name.
    #[test]
    fn a_preset_copied_to_its_new_name_never_replaces_one_there() {
        let dir = std::env::temp_dir().join(format!("sc-preset-copy-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("A.json"), dir.join("B.json"), dir.join("C.json"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        assert!(super::copy_to_new(&a, &b, || {}).is_err(), "B is there");
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()), "both as they were");
        super::copy_to_new(&a, &c, || {}).unwrap();
        assert!(!a.exists(), "moved away");
        assert_eq!(std::fs::read(&c).unwrap(), b"a".to_vec(), "with its bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A preset saved again between the copy and the removal isn't removed: the newer save and the copy both stay.
    #[test]
    fn a_preset_saved_during_the_copy_is_kept() {
        let dir = std::env::temp_dir().join(format!("sc-preset-copy-saved-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (dir.join("A.json"), dir.join("B.json"));
        std::fs::write(&a, b"old").unwrap();
        let err = super::copy_to_new(&a, &b, || std::fs::write(&a, b"newer save").unwrap()).unwrap_err();
        assert!(err.to_string().contains("both copies are kept"), "{err}");
        assert_eq!(std::fs::read(&a).unwrap(), b"newer save".to_vec(), "the newer save stays");
        assert_eq!(std::fs::read(&b).unwrap(), b"old".to_vec(), "beside the copy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
