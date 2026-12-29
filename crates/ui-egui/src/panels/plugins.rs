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
    params.iter().filter(|(k, _)| !soundcraft_mix::is_kept_param(k)).map(|(k, v)| (k.as_str(), *v)).collect()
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
        state: ins.state.clone().filter(|_| soundcraft_mix::pads::has_pads(ins) || ins.plugin == soundcraft_dsp::plugins::guitar::ID),
        sample: ins.sample,
    }
}

/// Where a plugin window that would stand at `window` goes instead if it covers the Insert Plugin panel there: beside the
/// panel, so the search and the list stay in reach for the next plugin. Without room on either side, where it covers
/// the least of it.
fn clear_of_slot_panel(ctx: &egui::Context, window: egui::Rect) -> egui::Pos2 {
    const GAP: f32 = 24.0;
    let Some(panel) = crate::plugin_slot::shown_at(ctx).filter(|panel| panel.intersects(window)) else { return window.min };
    let screen = ctx.content_rect();
    let covered = |x: f32| ((x + window.width()).min(panel.right()) - x.max(panel.left())).max(0.0);
    let left = (panel.left() - GAP - window.width()).max(screen.left());
    let right = (panel.right() + GAP).min(screen.right() - window.width()).max(screen.left());
    let x = [left, right].into_iter().fold(window.min.x, |best, x| if covered(x) < covered(best) { x } else { best });
    egui::pos2(x, window.min.y)
}

/// What a hosted plugin's own window doesn't have, for the menu of its slot: the session's presets, what its sidechain
/// listens to, its programs and its MIDI channel.
pub(crate) fn hosted_menus(app: &mut SoundApp, ui: &mut egui::Ui, tid: TrackId, slot: usize) {
    let instrument = slot == soundcraft_mix::INSTRUMENT_SLOT;
    let Some(ins) = app.engine.session().track(tid).and_then(|t| {
        let ins = if instrument { t.instrument.as_ref() } else { t.mixer.inserts.get(slot)?.as_ref() };
        ins.filter(|i| soundcraft_mix::is_third_party(&i.plugin)).map(window_view)
    }) else {
        return;
    };
    let Some(info) = crate::mix_window::plugin_info(&ins.plugin) else { return };
    if !instrument {
        ui.menu_button(crate::localization::text("Presets"), |ui| preset_menu(app, ui, tid, slot, info, &ins));
        if soundcraft_mix::takes_key(&ins.plugin) {
            let label = match key_name(app, tid, &ins) {
                Some(name) => crate::localized_format!("Sidechain: {name}", name = name),
                None => crate::localization::text("Sidechain").to_string(),
            };
            ui.menu_button(label, |ui| key_menu(app, ui, tid, slot, &ins));
        }
    }
    let lists = app.player().map(|p| p.program_lists(tid, slot)).unwrap_or_default();
    if !lists.is_empty() {
        ui.menu_button(crate::localization::text("Programs"), |ui| program_menu(app, ui, tid, slot, info, &ins, &lists));
    }
    if instrument {
        let set = channel_label(channel_of(app, tid), false);
        ui.menu_button(crate::localized_format!("MIDI channel: {channel}", channel = set), |ui| channel_menu(app, ui, tid));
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
        // A plugin with a window of its own has its settings there: this one only stands in for it while it can't show.
        if soundcraft_mix::is_third_party(&ins.plugin) {
            use crate::plugin_windows::Own;
            let own = app.own_window(at);
            if own == Own::Closed {
                closed.push(at);
            }
            if own != Own::None {
                app.ui.plugin_window_focus.into.take_if(|into| *into == at);
                app.ui.plugin_window_focus.replaced.take_if(|(new, _)| *new == at);
                continue;
            }
        }
        let place = app.slot_place(at);
        let role = if reusable == Some(at) { Role::Reusable } else { Role::Kept };
        let role_name = crate::localization::text(if role == Role::Reusable { "reusable window" } else { "kept window" });
        let focus_into = app.ui.plugin_window_focus.into == Some(at);
        let mut open = true;
        let width = match info.view() {
            Some(soundcraft_dsp::PluginView::CleanQ) => super::cleanq_editor::SIZE.x + 20.0,
            Some(soundcraft_dsp::PluginView::Relay) => super::relay_window::WIDTH,
            Some(soundcraft_dsp::PluginView::DaftMug) => super::daft_mug::SIZE.x + 20.0,
            Some(soundcraft_dsp::PluginView::Valvra) => super::valvra::SIZE.x + 20.0,
            Some(soundcraft_dsp::PluginView::Guitar) => super::guitar::SIZE.x + 20.0,
            Some(_) => 560.0,
            None => 340.0,
        };
        let eq = !instrument && ins.plugin == super::eq_panel::PLUGIN;
        let size = if eq { super::eq_panel::WINDOW } else { egui::vec2(width, 300.0) };
        let first = egui::Rect::from_min_size(egui::pos2(ctx.content_rect().width() - 380.0, 120.0), size);
        let mut window = crate::window_style::window(format!("{place} · {} · {role_name}", crate::mix_window::built_in_text(info, info.name)))
            .id(window_id(at))
            .open(&mut open)
            .default_width(width)
            .default_pos(clear_of_slot_panel(ctx, first));
        if info.id == soundcraft_dsp::plugins::relay::ID {
            // Tall enough for the notes and the photo's buttons.
            window = window.default_height(480.0_f32.min(ctx.content_rect().height() - 60.0));
        }
        if ins.plugin == soundcraft_dsp::plugins::daft_mug::INFO.id {
            // Every pad on show; a smaller screen scrolls them.
            window = window.default_height((super::daft_mug::SIZE.y + 76.0).min(ctx.content_rect().height() - 60.0));
        }
        if info.id == soundcraft_dsp::plugins::guitar::ID {
            window = window.default_height((super::guitar::SIZE.y + 76.0).min(ctx.content_rect().height() - 60.0));
        }
        if info.id == soundcraft_dsp::plugins::valvra::ID {
            window = window.default_height((super::valvra::SIZE.y + 76.0).min(ctx.content_rect().height() - 60.0));
        }
        // EQ 7-Band has every control on show, so its window opens wide enough for them, and stays so when it takes the
        // place of a smaller one; a screen with less room scrolls them.
        if eq {
            let room = ctx.content_rect().size() - egui::vec2(24.0, 60.0);
            window = window.min_width(super::eq_panel::WINDOW.x.min(room.x)).default_height(super::eq_panel::WINDOW.y.min(room.y));
        }
        // A window that just opened keeps clear of the Insert Plugin panel for its first passes, in which it grows to its
        // contents. Later it stays where the user puts it. The reusable window now showing another plugin starts out
        // where it stood.
        const SETTLING_PASSES: u8 = 4;
        let settling = window_id(at).with("settling");
        let pass = ctx.cumulative_pass_nr();
        let left = match ctx.data(|d| d.get_temp::<(u64, u8)>(settling)) {
            Some((last, left)) if last + 1 >= pass => left,
            _ => SETTLING_PASSES,
        };
        ctx.data_mut(|d| d.insert_temp(settling, (pass, left.saturating_sub(1))));
        let replaced = app.ui.plugin_window_focus.replaced.take_if(|(new, _)| *new == at).map(|(_, old)| old);
        let (own, stood) = ctx.memory(|m| (m.area_rect(window_id(at)), replaced.and_then(|old| m.area_rect(window_id(old)))));
        let place_now = match stood {
            Some(old) => Some(egui::Rect::from_min_size(old.min, own.map_or(size, |r| r.size()))),
            None => own.filter(|_| left > 0),
        };
        if let Some(r) = place_now {
            // A window that only its title bar drags keeps to where it stood, whatever `current_pos` says.
            window = window.drag_area(egui::WindowDrag::Anywhere).current_pos(clear_of_slot_panel(ctx, r));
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
                if crate::plugin_pictures::button(ui).clicked() {
                    crate::plugin_pictures::take(app, at);
                }
                // Bypass and presets act on insert slots.
                if !instrument {
                    let shown = if ins.preset == "<factory default>" { crate::localization::text(&ins.preset) } else { ins.preset.as_str() };
                    ui.label(egui::RichText::new(shown).color(Tokens::current().text_dim));
                    let label = crate::localization::text(if ins.bypass { "BYPASSED" } else { "Bypass" });
                    let bypass = ui.button(label);
                    bypass.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), ins.bypass, label));
                    if bypass.clicked() {
                        let _ = app.run("mix.insert_bypass", json!({"track": tid.0, "slot": slot}));
                    }
                    // RELAY has its configurations in the window itself.
                    if ins.plugin != soundcraft_dsp::plugins::relay::ID {
                        popups.extend(presets_button(app, ui, at, info, &ins).map(|layer| (layer, at)));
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
                            app.ui.say(format!("{}: {}", info.name, crate::localization::error_text(&e.to_string())));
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
                    super::cleanq_editor::show(app, ui, tid, slot, &ins);
                    return;
                }
                Some(soundcraft_dsp::PluginView::Relay) if !instrument => {
                    egui::ScrollArea::vertical().show(ui, |ui| super::relay_window::show(app, ui, tid, slot, info, &ins));
                    return;
                }
                Some(soundcraft_dsp::PluginView::DaftMug) if instrument => {
                    super::daft_mug::show(app, ui, tid, &ins);
                    return;
                }
                Some(soundcraft_dsp::PluginView::Guitar) if !instrument => {
                    super::guitar::show(app, ui, tid, slot, &ins);
                    return;
                }
                Some(soundcraft_dsp::PluginView::Valvra) if !instrument => {
                    super::valvra::show(app, ui, tid, slot, &ins);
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
            let at_param = ParamAt { tid, slot, instrument, plugin: &ins.plugin };
            let refusal_id = at_param.refusal_id();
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
            if super::eq_panel::shows(&at_param) {
                super::eq_panel::eq_panel(app, ui, &at_param, info, &ins.params);
                return;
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
                        let x = edit_param(app, ui, &at_param, p, label_text, [v, x], typed.then_some(None));
                        if typed {
                            // The field beside the slider writes the region's decimal mark, so the slider says it too.
                            let decimal = craft_ui::runtime::env::Env::of(ui).units().reader(None).decimal_separator();
                            crate::widgets::say_value(&resp, || p.format(x).replace('.', decimal.encode_utf8(&mut [0; 4])));
                        } else {
                            let shown = if instrument {
                                crate::sampler_window::format_param(&ins.plugin, p, x)
                            } else {
                                app.player().and_then(|pl| pl.editor_value_text(tid, slot, p.id, x)).unwrap_or_else(|| p.format(x))
                            };
                            if p.choices.is_empty() {
                                crate::widgets::say_value(&resp, || shown.clone());
                            }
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

/// The insert (or instrument) a plugin window's controls edit.
pub(super) struct ParamAt<'a> {
    pub tid: TrackId,
    pub slot: usize,
    pub instrument: bool,
    pub plugin: &'a str,
}

impl ParamAt<'_> {
    /// Where the window keeps its last refused entry.
    fn refusal_id(&self) -> egui::Id {
        egui::Id::unique(("plugin_refused", self.tid.0, self.slot))
    }
}

/// Applies what a parameter's control did this pass, `x` against the value `v` it holds. With `field` the parameter's
/// value also shows as a field that takes typed text, drawn here: in that rect, or where the `Ui` stands. Returns the
/// value the control shows now.
pub(super) fn edit_param(
    app: &mut SoundApp,
    ui: &mut Ui,
    at: &ParamAt<'_>,
    p: &soundcraft_dsp::ParamInfo,
    name: &str,
    [v, mut x]: [f32; 2],
    field: Option<Option<egui::Rect>>,
) -> f32 {
    let ParamAt { tid, slot, instrument, plugin } = *at;
    let refusal_id = at.refusal_id();
    let pass = ui.ctx().cumulative_pass_nr();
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
    let merge = || if instrument { format!("instrument_param:{}:{}", tid.0, p.id) } else { format!("param:{}:{slot}:{}", tid.0, p.id) };
    if let Some(rect) = field {
        let (entry, edges) = value_field(ui, name, p, x, rect);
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
                ui.data_mut(|d| d.insert_temp::<Refusal>(refusal_id, (pass, plugin.to_owned(), said)));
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
            } else {
                app.instrument_value_set(tid);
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
            let done = app
                .engine
                .execute_merged("mix.instrument_param", &json!({"track": tid.0, "param": p.id, "value": x}), &merge())
                .ok()
                .map(|_| (x, Vec::new()));
            // Others the instrument moves along with this one are edits, not its own reports.
            done.inspect(|_| app.instrument_value_set(tid))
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
    x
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
fn value_field(ui: &mut Ui, name: &str, p: &soundcraft_dsp::ParamInfo, x: f32, rect: Option<egui::Rect>) -> (Entry, Edges) {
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
    let out = match rect {
        Some(rect) => field.show_at(ui, rect),
        None => field.show(ui),
    };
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

/// The settings of a plugin's preset that recall applies. An old preset can carry settings the plugin no longer has,
/// which are left out. A setting it lacks goes to its default in a built-in plugin: left as it is, the insert's own would
/// change how the preset sounds. A CLAP, VST3 or Audio Unit plugin keeps what it has for one, as it may hold it itself.
pub(crate) fn recallable(
    info: &soundcraft_dsp::PluginInfo,
    params: &serde_json::Map<String, serde_json::Value>,
) -> serde_json::Map<String, serde_json::Value> {
    let hosted = soundcraft_mix::is_third_party(info.id);
    info.params
        .iter()
        .filter_map(|p| {
            let saved = params.get(p.id).filter(|value| value.as_f64().is_some_and(f64::is_finite)).cloned();
            let value = saved.or_else(|| (!hosted).then(|| json!(p.default)))?;
            Some((p.id.to_string(), value))
        })
        .collect()
}

/// Folder for a plugin's user presets.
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

/// Writes the preset `name`. Without `replace`, one of that name stays as it is, also one that another window saves at
/// the same moment, and the error is [`std::io::ErrorKind::AlreadyExists`].
fn save_preset(dir: &std::path::Path, name: &str, body: &serde_json::Value, replace: bool) -> std::io::Result<()> {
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
    let ending = format!(".json.{}.tmp", std::process::id());
    let staged = dir.join(format!("{}{ending}", soundcraft_engine::io::fit_name(&format!(".{name}"), &ending)));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&staged)?;
    // On the disk before it takes the old preset's place, so a power cut can't leave an empty one.
    if let Err(error) = file.write_all(body.to_string().as_bytes()).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&staged);
        return Err(error);
    }
    drop(file);
    let moved = if replace { std::fs::rename(&staged, &target) } else { rename_preset(&staged, &target) };
    // A failed move leaves no staged copy behind, so the next save can stage again.
    moved.inspect_err(|_| {
        let _ = std::fs::remove_file(&staged);
    })
}

/// `typed` as the name of a preset's file, without its `.json`. A name that was cut doesn't end in the space that was in
/// its middle: typed again, it would lose it and be another preset's.
pub(crate) fn preset_name(typed: &str) -> String {
    soundcraft_engine::io::fit_name(&soundcraft_engine::io::sanitize_name(typed), ".json").trim_end().to_owned()
}

/// The [`preset_name`] a plugin's preset typed as `typed` gets. Nothing typed is refused: every such preset would be
/// called `untitled`, and the second would take the first one's place.
pub(crate) fn typed_preset_name(typed: &str) -> Result<String, String> {
    if typed.trim().trim_start_matches('.').trim().is_empty() {
        return Err(crate::localization::text("type a name for it first").to_string());
    }
    Ok(preset_name(typed))
}

/// Saves a preset under the name that was typed, or as near as a file can have it (`AUX` as `_AUX`), and returns that
/// name. Saving again under the same name updates the preset; one that got a `_` in front or was cut never replaces
/// another's.
pub(crate) fn save_preset_as(dir: &std::path::Path, typed: &str, body: &serde_json::Value) -> Result<String, String> {
    let name = typed_preset_name(typed)?;
    // Each character is kept or replaced by one, so a name with fewer was cut.
    let cut = name.chars().count() < typed.trim().trim_start_matches('.').chars().count();
    let own = !cut && name == soundcraft_engine::io::name_part(typed);
    match save_preset(dir, &name, body, own) {
        Ok(()) => Ok(name),
        Err(e) if !own && e.kind() == std::io::ErrorKind::AlreadyExists => Err(crate::localized_format!("{preset} already exists", preset = name)),
        Err(e) => Err(e.to_string()),
    }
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
        Err(_) => copy_to_new(from, to, std::io::Write::write_all, || {}),
    }
}

/// Moves a file's bytes to `to`, which is made new (refused if anything is there, however it got there), then
/// removes `from`. A failure on the way leaves `from` as it was and no half-written `to`, but never takes a preset
/// that another window saved at `to` in the meantime. When `from` changed after the copy (another window saved it), it isn't
/// removed: both files are kept and the error says so.
/// `write` puts the bytes in the new file and `before_remove` runs between the copy and the check (tests change the
/// files there).
fn copy_to_new(
    from: &std::path::Path,
    to: &std::path::Path,
    write: impl FnOnce(&mut std::fs::File, &[u8]) -> std::io::Result<()>,
    before_remove: impl FnOnce(),
) -> std::io::Result<()> {
    let bytes = std::fs::read(from)?;
    // The copy, whole or cut off, has only bytes of `from`, from the start. Another preset has others.
    let undo = || {
        if std::fs::read(to).is_ok_and(|there| bytes.starts_with(&there)) {
            let _ = std::fs::remove_file(to);
        }
    };
    let mut out = std::fs::File::create_new(to)?;
    if let Err(error) = write(&mut out, &bytes).and_then(|()| out.sync_all()) {
        drop(out);
        undo();
        return Err(error);
    }
    drop(out);
    before_remove();
    if std::fs::read(from)? != bytes {
        return Err(std::io::Error::other("the preset was saved again while it was being renamed; both copies are kept"));
    }
    std::fs::remove_file(from).inspect_err(|_| undo())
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

/// The name field of an insert's Presets menu, for the plugin it was typed for.
#[derive(Clone)]
struct NameDraft {
    plugin: &'static str,
    /// What the menu opens with: the plugin's own suggestion, then the name last saved.
    offered: String,
    /// What the field holds while the menu stays open.
    typed: String,
    /// The last pass that drew the menu.
    drawn: (egui::ViewportId, u64),
}

/// Factory default plus user presets for a plugin insert; user presets need a desktop preset directory.
/// The Presets menu of a plugin window; its popup's layer while it is open.
fn presets_button(
    app: &mut SoundApp,
    ui: &mut Ui,
    (tid, slot): (soundcraft_model::TrackId, usize),
    info: &soundcraft_dsp::PluginInfo,
    ins: &soundcraft_model::Insert,
) -> Option<egui::LayerId> {
    let mut layer = None;
    let presets = crate::widgets::menu_with_a_field(ui, crate::localization::text("Presets v"), |ui| {
        layer = Some(ui.layer_id());
        preset_menu(app, ui, tid, slot, info, ins);
        ui.will_parent_close()
    });
    // Read after the menu was shown: a click that closed it this frame has already said so.
    let menu_open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&presets.response));
    ui.ctx().accesskit_node_builder(presets.response.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(menu_open);
    });
    // An item that closed the menu had the focus: it goes back to the menu's button.
    if presets.inner == Some(true) {
        presets.response.request_focus();
    }
    layer
}

/// The presets of a plugin, to choose and to save.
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
                // An old preset may name other parameters than the plugin has now.
                let params = v.get("params").and_then(serde_json::Value::as_object).map(|p| recallable(info, p)).unwrap_or_default();
                let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": params, "preset": n}));
            }
            ui.close();
        }
    }
    ui.separator();
    let key = egui::Id::unique(("preset_name", tid.0, slot));
    let draft = ui.ctx().memory(|m| m.data.get_temp::<NameDraft>(key)).filter(|d| d.plugin == info.id);
    let mut offered = draft.as_ref().map_or_else(|| format!("{} preset", info.name), |d| d.offered.clone());
    let typed = draft.filter(|d| crate::widgets::drawn_last_pass(ui.ctx(), d.drawn));
    let mut name = typed.map_or_else(|| offered.clone(), |d| d.typed);
    ui.horizontal(|ui| {
        let field = crate::widgets::named_text_field(
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(140.0)),
            crate::localization::text("Preset name"),
        );
        let enter = crate::widgets::entered(&field);
        crate::widgets::menu_field_has_keys(&field);
        if ui.button(crate::localization::text("Save")).clicked() || enter {
            let body = json!({"format": "soundcraft-plugin-preset", "plugin": info.id, "params": preset_params(&ins.params)});
            let saved = save_preset_as(&dir, &name, &body);
            app.ui.say(match &saved {
                Ok(clean) => crate::localized_format!("Saved preset {clean}", clean = clean),
                Err(e) => crate::localized_format!("Could not save the preset: {e}", e = e),
            });
            if let Ok(clean) = saved {
                let _ = app.run("mix.insert_params", json!({"track": tid.0, "slot": slot, "params": {}, "preset": clean}));
                // Saving again updates this preset, also when the name typed had to be changed.
                offered = clean;
                // The open pickers (Browser, Slot panel) list the new preset too.
                app.plugin_browser.stale = true;
                ui.close();
            } else {
                // The menu stays open for another name, and the keys stay with it.
                field.request_focus();
            }
        }
    });
    let draft = NameDraft { plugin: info.id, offered, typed: name, drawn: crate::widgets::menu_pass(ui.ctx()) };
    ui.ctx().memory_mut(|m| m.data.insert_temp(key, draft));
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

    /// A preset saved before its plugin gained a setting loads the same whatever the insert was set to.
    #[test]
    fn an_older_preset_puts_the_settings_it_lacks_at_their_defaults() {
        let info = soundcraft_dsp::plugin_info("eq_7band").unwrap();
        let saved = serde_json::json!({"mid_gain": 6.0, "gone": 1.0, "mid_freq": "loud"});
        let applied = super::recallable(info, saved.as_object().unwrap());
        assert_eq!(applied["mid_gain"], 6.0);
        assert!(!applied.contains_key("gone"));
        for p in info.params.iter().filter(|p| p.id != "mid_gain") {
            assert_eq!(applied[p.id].as_f64(), Some(f64::from(p.default)), "{}", p.id);
        }
        // A hosted plugin gets only what its preset has.
        let hosted = soundcraft_dsp::PluginInfo { id: "clap:test", ..*info };
        let applied = super::recallable(&hosted, saved.as_object().unwrap());
        assert_eq!(applied.keys().collect::<Vec<_>>(), ["mid_gain"]);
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
        // More bytes than a file name holds on Linux: cut, and what was cut never makes one preset of two.
        let cut = save(&"か".repeat(100), 7).unwrap();
        assert!(cut.len() + ".json".len() <= 255 && save(&"か".repeat(99), 8).is_err());
        assert_eq!(save(&cut, 9), Ok(cut.clone()), "saved again under its own name");
        assert_eq!(level(&cut), 9);
        // Cut right after a space: the name it got is one it keeps.
        let cut = save(&format!("{} き", "き".repeat(83)), 10).unwrap();
        assert_eq!(cut, "き".repeat(83));
        assert_eq!(save(&cut, 11), Ok(cut.clone()), "saved again under its own name");
        assert_eq!(level(&cut), 11);
        // More characters than a preset's name has: the 100 it keeps may be another preset's.
        let full = "x".repeat(100);
        assert_eq!(save(&full, 13), Ok(full.clone()));
        assert!(save(&format!("{full}y"), 14).is_err());
        assert_eq!(level(&full), 13);
        let taken = save(&"か".repeat(99), 12).unwrap_err();
        assert!(taken.ends_with("already exists"), "{taken}");
        assert_eq!(std::fs::read_dir(&dir).unwrap().filter(|f| f.as_ref().unwrap().file_name().to_string_lossy().ends_with(".tmp")).count(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The no-links way of renaming a preset moves it, and never writes over a file already at the new name.
    #[test]
    fn a_preset_copied_to_its_new_name_never_replaces_one_there() {
        let copy = |from: &std::path::Path, to: &std::path::Path| super::copy_to_new(from, to, std::io::Write::write_all, || {});
        let dir = std::env::temp_dir().join(format!("sc-preset-copy-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, c) = (dir.join("A.json"), dir.join("B.json"), dir.join("C.json"));
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        assert!(copy(&a, &b).is_err(), "B is there");
        assert_eq!((std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap()), (b"a".to_vec(), b"b".to_vec()), "both as they were");
        copy(&a, &c).unwrap();
        assert!(!a.exists(), "moved away");
        assert_eq!(std::fs::read(&c).unwrap(), b"a".to_vec(), "with its bytes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A copy that fails, as on a full drive, leaves no preset under the new name, and one that another window saved
    /// under that name in the meantime stays.
    #[test]
    fn a_failed_copy_removes_only_its_own_half_written_preset() {
        use std::io::Write;
        let dir = std::env::temp_dir().join(format!("sc-preset-copy-failed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b, other) = (dir.join("A.json"), dir.join("B.json"), dir.join("other.tmp"));
        std::fs::write(&a, br#"{"level": 1}"#).unwrap();
        let fail_after = |written: usize, meanwhile: &dyn Fn()| {
            let write = |out: &mut std::fs::File, bytes: &[u8]| {
                out.write_all(&bytes[..written])?;
                meanwhile();
                Err(std::io::Error::from(std::io::ErrorKind::StorageFull))
            };
            assert!(super::copy_to_new(&a, &b, write, || {}).is_err());
        };
        // (some drives say only after the last byte that it isn't written)
        for written in [5, 12] {
            fail_after(written, &|| {});
            assert!(a.exists() && !b.exists(), "only the original is left after {written} bytes");
        }
        fail_after(5, &|| {
            std::fs::write(&other, br#"{"level": 2}"#).unwrap();
            std::fs::rename(&other, &b).unwrap();
        });
        assert_eq!(std::fs::read(&b).unwrap(), br#"{"level": 2}"#.to_vec(), "the other window's preset");
        assert!(a.exists());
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
        let err = super::copy_to_new(&a, &b, std::io::Write::write_all, || std::fs::write(&a, b"newer save").unwrap()).unwrap_err();
        assert!(err.to_string().contains("both copies are kept"), "{err}");
        assert_eq!(std::fs::read(&a).unwrap(), b"newer save".to_vec(), "the newer save stays");
        assert_eq!(std::fs::read(&b).unwrap(), b"old".to_vec(), "beside the copy");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
