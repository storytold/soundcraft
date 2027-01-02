use super::plugin_menu::{MenuSearch, menu_row};
use super::routing::{free_bus_name, output_name, output_path_choices, route_name};
use super::slot_copy::{SlotKind, keyboard};
use super::slots::{COMPACT_SLOT, Mark, dimmed, empty_slot, level_icon, used_slot};
use super::{
    Align2, Rect, Route, Sense, SoundApp, Stroke, StrokeKind, Tokens, Track, TrackId, Ui, db_text, fader_response, json, pan_knob, pan_text, pos2,
    regular, text_toggle, vec2,
};
use crate::controls::EditorUi as _;
use crate::widgets::show_focus;
use craft_ui::contract::{Politeness, announce};
use soundcraft_engine::midi_learn::{Parameter, Target};

fn pre_fader_focus_key(ctx: &egui::Context) -> egui::Id {
    egui::Id::unique(("send-pre-fader-focus", ctx.viewport_id()))
}

fn remember_pre_fader_focus(response: &egui::Response, track: TrackId, slot: usize) {
    if response.has_focus() {
        let key = pre_fader_focus_key(&response.ctx);
        response.ctx.data_mut(|data| data.insert_temp(key, (response.id, track, slot)));
    }
}

/// The focused PRE control already exposes its state. Announce changes made elsewhere once,
/// in the active viewport's tree, even when both Edit and Mix show the same send.
pub(crate) fn announce_send_pre_fader_changes(app: &mut SoundApp, ctx: &egui::Context) {
    let key = pre_fader_focus_key(ctx);
    let focus = ctx.data_mut(|data| {
        let focus = data.get_temp::<(egui::Id, TrackId, usize)>(key);
        data.remove::<(egui::Id, TrackId, usize)>(key);
        focus
    });
    if !ctx.input(|input| input.focused) {
        return;
    }
    let focused_send = focus.filter(|(id, ..)| ctx.memory(|memory| memory.has_focus(*id))).map(|(_, track, slot)| (track, slot));
    let session = app.engine.session();
    for ((id, slot), before) in app.pending_send_pre_fader.drain() {
        if focused_send == Some((id, slot)) {
            continue;
        }
        let Some(track) = session.track(id) else { continue };
        let Some(send) = track.mixer.sends.get(slot).and_then(Option::as_ref) else { continue };
        if send.pre_fader != before {
            let label = crate::localized_format!("Send {} for {}", (b'A' + slot as u8) as char, track.name);
            let state = if send.pre_fader { crate::localization::text("Pre-fader") } else { crate::localization::text("Post-fader") };
            announce(ctx, format!("{label}: {state}"), Politeness::Polite);
        }
    }
}

/// The width of a used send's letter, left of its slot's groove (see `used_slot`).
const LETTER_WIDTH: f32 = 10.5;

/// Draw one send slot: the letter picks a destination or removes the send, while the name and
/// level icon open or edit the send level. Cmd-click (Mac) or Ctrl-click (Windows) anywhere on a
/// used slot toggles that send's mute.
pub(crate) fn send_slot(app: &mut SoundApp, ui: &mut Ui, track: &Track, slot: usize, r: Rect) {
    let t = Tokens::current();
    let id = track.id;
    let enabled = ui.is_enabled() && !track.inactive;
    let snd = track.mixer.sends.get(slot).cloned().flatten();
    let compact = r.width() < COMPACT_SLOT;
    let pre_fader = snd.as_ref().is_some_and(|send| send.pre_fader);
    let muted = snd.as_ref().is_some_and(|send| send.mute);
    let pre_fader_description = pre_fader.then(|| crate::localization::text("Pre-fader"));
    let mac = ui.ctx().os().is_mac();
    let mute_mod = ui.input(|i| i.modifiers.command);
    let mute_click = |resp: &egui::Response| mute_mod && resp.clicked();
    // On a used send the letter opens the destination menu, and the name and the fader icon at
    // the right open the send's fader. A short track's square has no name or icon, so all of it
    // is the level.
    let icon_r = level_icon(r).expand2(vec2(3.0, 0.0)).with_min_y(r.min.y).with_max_y(r.max.y);
    let level_r = if compact { r } else { icon_r.with_min_x(r.min.x + LETTER_WIDTH) };
    let route_r = Rect::from_min_max(r.min, pos2((level_r.min.x - 1.0).max(r.min.x), r.max.y));
    // A used send's letter is also its drag handle (see `send_drag`).
    let route_sense = match (enabled, snd.is_some()) {
        (false, _) => Sense::hover(),
        (true, true) => Sense::click_and_drag(),
        (true, false) => Sense::click(),
    };
    let route_resp = ui.interact(if snd.is_some() { route_r } else { r }, ui.scope_id().with(("snd-route", id.0, slot)), route_sense);
    let (letter, which) = ((b'a' + slot as u8) as char, (b'A' + slot as u8) as char);
    route_resp.widget_info(|| {
        let name = if compact {
            crate::localized_format!("Send {} for {}", which, track.name)
        } else {
            crate::localized_format!("{letter}, Send {which} for {track}", letter = letter, which = which, track = track.name)
        };
        egui::WidgetInfo::selected(egui::Role::Button, enabled, muted, name)
    });
    if !enabled {
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&route_resp));
    }
    // An empty slot of a Mix strip has the arrow alone: the section's caption says which sends it holds.
    let lettered = !compact && (snd.is_some() || super::slots::in_edit_column(ui));
    let mark = Mark::Send { letter: lettered.then_some(letter), pre_fader, muted, enabled };
    match &snd {
        Some(s) => {
            let name = output_name(app, &s.target);
            let shown_db = displayed_send_db(app, track, slot, s.level_db);
            let level = soundcraft_model::fader_db_to_pos(shown_db);
            // A send that cannot be used keeps its mute colour, dimmed.
            let faces = t.insert_face.map(|f| dimmed(f, t.slot_empty, enabled));
            let color = dimmed(if muted { t.muted_send } else { t.text }, t.text_dim, enabled);
            used_slot(ui.painter(), r, faces, mark, &name, color, Some(level));
            let shown = app.ui.send_window == Some((id, slot));
            let level_sense = if enabled { Sense::click_and_drag() } else { Sense::hover() };
            let level_resp = ui.interact(level_r, ui.scope_id().with(("send-value", id.0, slot)), level_sense);
            level_resp.widget_info(|| {
                let label = if compact {
                    crate::localized_format!("Send {which} level for {track}", which = which, track = track.name)
                } else {
                    crate::localized_format!("{dest}, Send {which} level for {track}", dest = name, which = which, track = track.name)
                };
                egui::WidgetInfo::selected(egui::Role::Button, enabled, muted, label)
            });
            if !enabled {
                egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&level_resp));
                return;
            }
            if shown {
                let mark_r = if compact { r } else { icon_r };
                ui.painter().rect_stroke(mark_r.shrink(0.5), 1.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
            }
            show_focus(ui.painter(), level_r, &level_resp);
            if compact {
                keyboard(app, ui, &level_resp, SlotKind::Send, id, slot, Some(&name));
            }
            let level_mute = mute_click(&level_resp);
            if level_mute {
                let _ = app.run("track.mute_send", json!({"track": id.0, "slot": slot}));
            } else if level_resp.clicked() {
                if ui.input(|i| i.modifiers.alt) {
                    set_send_level(app, id, slot, 0.0);
                } else {
                    app.ui.send_window = (!shown).then_some((id, slot));
                }
            }
            if level_resp.dragged() {
                // Use this frame's pointer movement. `Response::drag_delta()` is cumulative, so
                // applying it to the already-updated value made trackpad adjustment accelerate.
                // Ctrl (Command on a Mac) gives fine control, as on a fader, and so does Shift.
                let (dy, fine) = ui.input(|i| (i.pointer.delta().y, i.modifiers.shift || i.modifiers.command || i.modifiers.ctrl));
                let db = dragged_send_db(shown_db, dy, fine);
                move_send_fader(app, id, slot, db);
            }
            let fine_drag = if mac { "⌘-drag" } else { "Ctrl-drag" };
            let mute_key = if mac { "Cmd" } else { "Ctrl" };
            let tip = crate::localized_format!(
                "Send {which} to {name}: {db} dB\nClick for the send fader · drag vertically to adjust · {fine_drag} or Shift-drag for fine control · Alt-click for 0 dB · {mute_key}-click to mute · right-click for options",
                which = which,
                name = name,
                db = db_text(shown_db),
                fine_drag = fine_drag,
                mute_key = mute_key
            );
            let tip = match &pre_fader_description {
                Some(description) => format!("{description}\n{tip}"),
                None => tip,
            };
            let _ = level_resp.clone().on_hover_text(tip);
            if !level_mute {
                crate::app::context_menu(&level_resp, |ui| {
                    send_options_menu(app, ui, id, slot, s, shown_db);
                    if !cfg!(target_arch = "wasm32")
                        && let Route::Bus(bus) = s.target
                    {
                        for (label, parameter) in [("Send level", Parameter::SendLevel { slot, bus }), ("Send pan", Parameter::SendPan { slot, bus })]
                        {
                            ui.menu_button(crate::localization::text(label), |ui| app.midi_learn_options(ui, Target { track: id, parameter }));
                        }
                    }
                });
            }
        }
        None => empty_slot(ui, r, enabled && ui.rect_contains_pointer(r), mark),
    }
    if !enabled {
        return;
    }
    show_focus(ui.painter(), route_resp.rect, &route_resp);
    let name = snd.as_ref().map(|send| output_name(app, &send.target));
    keyboard(app, ui, &route_resp, SlotKind::Send, id, slot, name.as_deref());
    super::send_drag::drag_and_drop(app, ui, &route_resp, r, crate::SendDrag { track: id, slot }, name.as_deref().filter(|_| !compact));
    let route_resp = if snd.is_some() && !compact {
        let alt = if ui.ctx().os().is_mac() { "⌥" } else { "Alt+" };
        let tip = crate::localized_format!("Click to change or remove the send · drag to move it · {alt}drag to copy it", alt = alt);
        let tip = format!("{tip}\n{}", crate::localization::text("Alt+C copies · Alt+V pastes"));
        match pre_fader_description {
            Some(description) => route_resp.on_hover_text(format!("{description}\n{tip}")),
            None => route_resp.on_hover_text(tip),
        }
    } else {
        route_resp
    };
    let current = snd.as_ref().map(|send| (send.target.clone(), route_name(app, &send.target)));
    if snd.is_some() && mute_click(&route_resp) {
        let _ = app.run("track.mute_send", json!({"track": id.0, "slot": slot}));
    } else {
        send_route_menu(app, ui, &route_resp, id, slot, current);
    }
}

/// The Send window, as in Pro Tools: one send's fader, level, pan, Mute and Pre-fader. Clicking a
/// send's level opens it, moves it to that send, or closes it; Escape closes it when it is on top
/// ([`crate::panels::floating`]).
pub(crate) fn send_window(app: &mut SoundApp, ctx: &egui::Context) {
    send_window_contents(app, ctx);
}

/// Drops the Send window's unfinished bus rename once the document or send target it was typed for changes, and returns
/// the rename editor's id for the current target. The window calls this on each pass and the control channel around each
/// request, so a send retargeted and restored between two passes drops its draft too.
pub(crate) fn sync_rename_draft(app: &SoundApp, ctx: &egui::Context) -> Option<egui::Id> {
    // A draft belongs to the document and exact send target shown when it opened.
    let popup_id = app.ui.send_window.and_then(|(track, slot)| {
        let send = app.engine.session().track(track)?.mixer.sends.get(slot)?.as_ref()?;
        let Route::Bus(bus) = send.target else { return None };
        app.engine.session().bus(bus)?;
        Some(egui::Id::unique(("rename-send-bus", ctx.viewport_id(), app.doc_epoch, track.0, slot, bus.0)))
    });
    let previous_key = egui::Id::unique(("rename-send-bus-previous", ctx.viewport_id()));
    let previous: Option<egui::Id> = ctx.data(|d| d.get_temp(previous_key));
    if let Some(old) = previous
        && Some(old) != popup_id
    {
        egui::Popup::close_id(ctx, old);
        ctx.data_mut(|d| {
            d.remove::<String>(old.with("text"));
            d.remove::<String>(old.with("initial"));
        });
    }
    ctx.data_mut(|d| {
        if let Some(id) = popup_id {
            d.insert_temp(previous_key, id);
        } else {
            d.remove::<egui::Id>(previous_key);
        }
    });
    popup_id
}

/// Draw the floating send window while the track is active and the send still exists.
fn send_window_contents(app: &mut SoundApp, ctx: &egui::Context) {
    let popup_id = sync_rename_draft(app, ctx);
    let Some((id, slot)) = app.ui.send_window else { return };
    let Some((name, send)) =
        app.engine.session().track(id).filter(|t| !t.inactive).and_then(|t| Some((t.name.clone(), t.mixer.sends.get(slot).cloned().flatten()?)))
    else {
        app.ui.send_window = None;
        return;
    };
    let t = Tokens::current();
    let mut open = true;
    let shown = egui::Window::new(crate::localized_format!("{name} · Send {letter}", name = name, letter = (b'A' + slot as u8) as char))
        .id(egui::Id::unique("send_window"))
        .open(&mut open)
        .auto_sized()
        .collapsible(false)
        .default_pos(ctx.pointer_interact_pos().map_or(pos2(200.0, 200.0), |p| p + vec2(24.0, -160.0)))
        .show(ctx, |ui| {
            ui.set_width(150.0);
            ui.vertical_centered(|ui| {
                ui.caption(egui::RichText::new(output_name(app, &send.target)).color(t.counter_text));
                if let Route::Bus(bus) = send.target
                    && let Some(name) = app.engine.session().bus(bus).map(|b| b.name.clone())
                    && let Some(popup_id) = popup_id
                {
                    let button = ui.action(crate::localization::text("Rename bus…"));
                    let edit_id = popup_id.with("text");
                    let initial_id = popup_id.with("initial");
                    let popup = egui::Popup::new(popup_id, ui.ctx().clone(), egui::PopupAnchor::Position(button.rect.left_bottom()), ui.layer_id())
                        .kind(egui::PopupKind::Menu)
                        .open_memory(button.clicked().then_some(egui::SetOpenCommand::Toggle))
                        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside);
                    let document = app.doc_epoch;
                    let shown = popup.show(|ui| {
                        let saved: Option<String> = ui.data(|d| d.get_temp(edit_id));
                        let fresh = saved.is_none();
                        let mut edit = saved.unwrap_or_else(|| name.clone());
                        // The name the editor opened with: text still equal to it is untouched, even if the bus was renamed since.
                        let initial: String = if fresh { name.clone() } else { ui.data(|d| d.get_temp(initial_id)).unwrap_or_else(|| name.clone()) };
                        if fresh {
                            ui.data_mut(|d| d.insert_temp(initial_id, initial.clone()));
                        }
                        let field = crate::widgets::named_text_field(
                            ui.add(egui::TextEdit::singleline(&mut edit).id(edit_id)),
                            crate::localization::text("Bus name"),
                        );
                        if fresh {
                            field.request_focus();
                            let mut state = egui::TextEdit::load_state(ui.ctx(), edit_id).unwrap_or_default();
                            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                egui::text::CCursor::default(),
                                egui::text::CCursor::new(edit.chars().count()),
                            )));
                            state.store(ui.ctx(), edit_id);
                        }
                        let enter = (field.has_focus() || field.lost_focus()) && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        let cancel = ui.action(crate::localization::text("Cancel")).clicked();
                        let commit = ui.action(crate::localization::text("Rename")).clicked() || enter;
                        if cancel {
                            ui.close();
                        } else if commit {
                            // The slot or bus may have changed while the editor was open.
                            let session = app.engine.session();
                            let still_targeted = app.doc_epoch == document
                                && app.ui.send_window == Some((id, slot))
                                && session
                                    .track(id)
                                    .and_then(|t| t.mixer.sends.get(slot))
                                    .and_then(Option::as_ref)
                                    .is_some_and(|s| s.target == Route::Bus(bus));
                            if still_targeted
                                && let Some(current) = session.bus(bus).map(|b| b.name.clone())
                                && !edit.trim().is_empty()
                                && edit != initial
                                && edit != current
                                && edit.trim() != current
                                && app.run("setup.io", json!({"action": "rename_bus", "name": current, "new_name": edit})).is_err()
                            {
                                ui.data_mut(|d| d.insert_temp(edit_id, edit));
                                return;
                            }
                            ui.close();
                        }
                        ui.data_mut(|d| d.insert_temp(edit_id, edit));
                    });
                    if shown.is_none() {
                        ui.data_mut(|d| {
                            d.remove::<String>(edit_id);
                            d.remove::<String>(initial_id);
                        });
                    }
                }
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    ui.add_space(((ui.available_width() - 62.0) / 2.0).max(0.0));
                    let pre = text_toggle(ui, vec2(36.0, 18.0), "PRE", send.pre_fader, t.accent, "Pre-fader");
                    remember_pre_fader_focus(&pre, id, slot);
                    if pre.clicked() {
                        let _ = app.run("mix.send_level", json!({"track": id.0, "slot": slot, "pre_fader": !send.pre_fader}));
                    }
                    if text_toggle(ui, vec2(22.0, 18.0), "M", send.mute, t.mute, "Mute send").clicked() {
                        let _ = app.run("mix.send_level", json!({"track": id.0, "slot": slot, "mute": !send.mute}));
                    }
                });
                // A send is as wide as its destination: a mono send has no panner; send pan is
                // for stereo and multichannel sends.
                if destination_channels(app, &send.target) > 1 {
                    let mut pan = send.pan;
                    ui.add_enabled_ui(is_panned(app, id), |ui| {
                        let response = pan_knob(ui, 32.0, &mut pan, "Send pan (drag; double-click centres)");
                        if let Route::Bus(bus) = send.target {
                            app.midi_learn_menu(&response, Target { track: id, parameter: Parameter::SendPan { slot, bus } });
                        }
                        say_why_off(response);
                    });
                    if (pan - send.pan).abs() > f32::EPSILON {
                        let _ = app.engine.execute_merged(
                            "mix.send_level",
                            &json!({"track": id.0, "slot": slot, "pan": pan}),
                            &format!("send-pan:{}:{slot}", id.0),
                        );
                    }
                    let (pr, presp) = ui.allocate_exact_size(vec2(32.0, 13.0), Sense::hover());
                    let panned = pan_text(send.pan);
                    presp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &panned));
                    let painted = crate::widgets::centred_pan_text(&panned);
                    crate::widgets::paint_pan_text(ui.painter(), pr.center(), Align2::CENTER_CENTER, painted, regular(9.0), t.counter_text);
                }
                let (fr, fresp) = ui.allocate_exact_size(vec2(56.0, 220.0), Sense::hover());
                fresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Slider, true, crate::localization::text("Send level")));
                // Distinct from the strip's "Send A level for <track>" icon and from the slot's "Send level", so a
                // label query while the window is open still picks one node.
                let shown_db = app.engine.session().track(id).map_or(send.level_db, |t| displayed_send_db(app, t, slot, send.level_db));
                let (response, moved) = fader_response(ui, fr, shown_db, ui.scope_id().with("send_fader"), "Send level fader");
                if let Route::Bus(bus) = send.target {
                    app.midi_learn_menu(&response, Target { track: id, parameter: Parameter::SendLevel { slot, bus } });
                }
                if let Some(db) = moved {
                    move_send_fader(app, id, slot, db);
                }
                let (rr, _) = ui.allocate_exact_size(vec2(64.0, 15.0), Sense::hover());
                ui.painter().rect_filled(rr, 1.0, t.counter_bg);
                let shown = db_text(shown_db);
                let (_, typed) = editable_readout(
                    ui,
                    rr,
                    ui.scope_id().with("send_level_value"),
                    Readout {
                        name: &crate::localized_format!("{name} send level", name = name),
                        display: &shown,
                        edit_initial: &format!("{shown_db:.1}"),
                        parse: parse_db,
                        reset: 0.0,
                        centred_pan: false,
                    },
                );
                if let Some(db) = typed {
                    set_send_level(app, id, slot, db);
                }
            });
        });
    crate::panels::escape_window(ctx, &shown, &mut open);
    if !open {
        app.ui.send_window = None;
    }
}

/// The level a send's slot and its Send window show, as [`super::mixer_display_volume_db`] does for a fader: what its
/// automation plays, or `stored`, its own level, while it is held or set by hand.
fn displayed_send_db(app: &SoundApp, track: &Track, slot: usize, stored: f32) -> f32 {
    let Ok(param) = u8::try_from(slot).map(soundcraft_model::AutoParam::SendLevel) else { return stored };
    let id = track.id;
    let grabbed = matches!(app.gesture, Some(crate::Gesture::SendFader { track: lead, slot: held })
        if held == slot && (lead == id || super::carried_members(app, lead, Some(slot)).any(|t| t.id == id)));
    let overrides = super::fader_overrides_automation(grabbed, track.mixer.automation_mode, app.touched_sends.contains_key(&(id, slot)))
        || !app.is_playing() && app.stopped_send_overrides.contains(&(id, slot, super::control_instance(app, id, Some(slot))));
    super::displayed_db(track, &param, stored, app.position(), overrides).clamp(-144.0, 12.0)
}

/// The level the linked sends follow a move to `db` from: the one on screen, except when the stored one already is `db`,
/// as with a fader (see [`super::commit_volume`]).
fn moved_from(app: &SoundApp, id: TrackId, slot: usize, db: f32) -> Option<f32> {
    let track = app.engine.session().track(id)?;
    let stored = track.mixer.sends.get(slot)?.as_ref()?.level_db;
    Some(if stored == db { stored } else { displayed_send_db(app, track, slot, stored) })
}

/// Parameters for `mix.send_level` with `group_from_db` only when the slot holds a send, so an empty slot reports that.
fn send_level_params(app: &SoundApp, id: TrackId, slot: usize, db: f32, group_levels: Vec<serde_json::Value>) -> serde_json::Value {
    let mut params = json!({"track": id.0, "slot": slot, "db": db, "group_levels": group_levels});
    if let Some(from) = moved_from(app, id, slot, db) {
        params["group_from_db"] = json!(from);
    }
    params
}

/// Moves a send held with the mouse. When it is grabbed, the linked sends whose automation is written along move from
/// the level they play, as grouped faders do: their stored level can be far from their curve. So does one that joins them
/// while the send is held, at the next move. Also before Play, as the send may still be held then: a second move goes on
/// from the level the first one left them at.
pub(crate) fn move_send_fader(app: &mut SoundApp, id: TrackId, slot: usize, db: f32) {
    if !matches!(app.gesture, Some(crate::Gesture::SendFader { track, slot: s }) if track == id && s == slot) {
        app.carried.clear();
    }
    let members: Vec<_> = super::ridden_members(app, id, Some(slot))
        // One whose send was removed during the ride stays listed with that send: Undo can bring it back.
        .filter_map(|t| match t.mixer.sends.get(slot) {
            Some(Some(_)) => Some((t.id, super::control_instance(app, t.id, Some(slot)))),
            _ => app.carried.get(&t.id).map(|send| (t.id, *send)),
        })
        // The held send itself is listed too: the ride the others join is the one of this send, not of what takes its slot.
        .chain([(id, super::control_instance(app, id, Some(slot)))])
        .collect();
    let params = send_level_params(app, id, slot, db, linked_levels(app, id, slot, true));
    let before = app.engine.session_arc();
    let moved = app.engine.execute_merged("mix.send_level", &params, &format!("send:{}:{slot}", id.0)).is_ok();
    if moved {
        app.carried = members.into_iter().collect();
        keep_stopped_send_levels(app, id, slot, &before);
    }
    app.gesture = Some(crate::Gesture::SendFader { track: id, slot });
    app.fader_gesture_in_mix = super::pass_is_separate(app);
}

/// The levels the curves of the linked sends play, for those that a move takes on from there: not one that was set while
/// stopped, nor one that the held send (`held`) already carries along.
fn linked_levels(app: &SoundApp, id: TrackId, slot: usize, held: bool) -> Vec<serde_json::Value> {
    let position = app.position();
    let stopped = !app.is_playing();
    super::ridden_members(app, id, Some(slot))
        .filter(|t| !held || !super::carried_members(app, id, Some(slot)).any(|m| m.id == t.id))
        .filter(|t| t.mixer.automation_mode == soundcraft_model::AutomationMode::Touch || !app.touched_sends.contains_key(&(t.id, slot)))
        .filter(|t| !stopped || !app.stopped_send_overrides.contains(&(t.id, slot, super::control_instance(app, t.id, Some(slot)))))
        .filter_map(|t| {
            let stored = t.mixer.sends.get(slot)?.as_ref()?.level_db;
            let lane = t.lane(&soundcraft_model::AutoParam::SendLevel(slot.try_into().ok()?)).filter(|l| !l.points.is_empty())?;
            Some(json!({"track": t.id.0, "db": lane.value_at(position, stored).clamp(-144.0, 12.0)}))
        })
        .collect()
}

/// A send level that was typed or picked, not dragged. While stopped the linked sends move from the level their curves
/// play, as in a drag; during playback nothing is written along, so they keep moving from their stored one.
fn picked_send_level(app: &SoundApp, id: TrackId, slot: usize, db: f32) -> serde_json::Value {
    let linked = if app.is_playing() { Vec::new() } else { linked_levels(app, id, slot, false) };
    send_level_params(app, id, slot, db, linked)
}

/// Sets a send to a level that was typed or picked, not dragged.
fn set_send_level(app: &mut SoundApp, id: TrackId, slot: usize, db: f32) {
    let before = app.engine.session_arc();
    if app.run("mix.send_level", picked_send_level(app, id, slot, db)).is_ok() {
        keep_stopped_send_levels(app, id, slot, &before);
    }
}

/// After a send was moved by hand while stopped: it and the sends linked to it go on from where they are now. `before`
/// is the session the move was made on.
fn keep_stopped_send_levels(app: &mut SoundApp, id: TrackId, slot: usize, before: &std::sync::Arc<soundcraft_model::Session>) {
    if app.is_playing() {
        return;
    }
    let step = super::step_since(app, before);
    let s = app.engine.session();
    let sends = |t: &TrackId| s.track(*t).and_then(|t| t.mixer.sends.get(slot)).is_some_and(Option::is_some);
    let linked: Vec<_> = soundcraft_engine::cmd::group_members(s, id, Some(slot)).into_iter().chain([id]).filter(sends).collect();
    for t in linked {
        let send = super::control_instance(app, t, Some(slot));
        app.stopped_send_overrides.hold((t, slot, send), step);
    }
}

/// Says why a wider track's send has its pan off: on hover, and to a screen reader as the control's description.
fn say_why_off(pan: egui::Response) {
    if !pan.enabled() {
        let why = crate::localization::text("Only a mono track's send has a left/right pan: a wider track's channels keep their places.");
        pan.ctx.accesskit_node_builder(pan.id, |node| node.set_description(why));
        pan.on_disabled_hover_text(why);
    }
}

/// Whether the mixer pans this track's sends: it does for a mono signal, and sends a wider one channel by channel.
fn is_panned(app: &SoundApp, id: TrackId) -> bool {
    let s = app.engine.session();
    s.track(id).is_some_and(|t| soundcraft_mix::strip_processing_format(t, soundcraft_mix::main_channels(s)).channels() == 1)
}

/// Channels of a send's destination: the main mix, a bus or an output path (0 when it is missing).
fn destination_channels(app: &SoundApp, target: &Route) -> usize {
    let session = app.engine.session();
    match target {
        Route::Main => session.main_format().channels(),
        Route::Bus(bus) => session.bus(*bus).map_or(0, |bus| bus.format.channels()),
        Route::Hardware(name) => match session.outputs.iter().position(|path| path.name.eq_ignore_ascii_case(name)) {
            Some(0) => session.main_format().channels(),
            Some(index) => session.outputs[index].format.channels(),
            None => 0,
        },
        _ => 0,
    }
}

/// Secondary controls live behind the amount readout, separate from the bus selector like Logic.
fn send_options_menu(app: &mut SoundApp, ui: &mut Ui, id: TrackId, slot: usize, send: &soundcraft_model::SendSlot, shown_db: f32) {
    ui.set_min_width(230.0);
    ui.caption(egui::RichText::new(crate::localized_format!("Send {} · {}", (b'A' + slot as u8) as char, output_name(app, &send.target))).strong());
    let before = shown_db.max(-60.0);
    let mut db = f64::from(before);
    let resp = crate::widgets::FineSlider::new(&mut db, -60.0..=12.0).text(crate::localization::text("Level")).suffix(" dB").show(ui);
    let db = db as f32;
    if (db - before).abs() > f32::EPSILON {
        if resp.dragged() {
            move_send_fader(app, id, slot, db);
        } else {
            let params = picked_send_level(app, id, slot, db);
            let before = app.engine.session_arc();
            if app.engine.execute_merged("mix.send_level", &params, &format!("send:{}:{slot}", id.0)).is_ok() {
                keep_stopped_send_levels(app, id, slot, &before);
            }
        }
    }
    send_level_scale(ui, shown_db);
    ui.horizontal(|ui| {
        for (label, delta) in [("−3", -3.0), ("−1", -1.0), ("+1", 1.0), ("+3", 3.0)] {
            if ui.compact_action(label).clicked() {
                let db = (shown_db.max(-60.0) + delta).clamp(-60.0, 12.0);
                set_send_level(app, id, slot, db);
            }
        }
        if ui.compact_action(crate::localization::text("0 dB")).clicked() {
            set_send_level(app, id, slot, 0.0);
        }
        if ui.compact_action(crate::localization::text("−∞")).clicked() {
            set_send_level(app, id, slot, -144.0);
        }
    });
    // A send to a mono destination has no pan.
    let pan_shown = destination_channels(app, &send.target) > 1;
    let mut pan = f64::from(send.pan);
    let panned = is_panned(app, id);
    if pan_shown {
        ui.add_enabled_ui(panned, |ui| {
            // The number box is a control of its own, which would be off without saying why.
            say_why_off(crate::widgets::FineSlider::new(&mut pan, -1.0..=1.0).text(crate::localization::text("Pan")).show_value(panned).show(ui));
        });
    }
    let pan = pan as f32;
    // A fine drag moves the value once more in the frame that turns the slider off.
    if pan_shown && panned && (pan - send.pan).abs() > f32::EPSILON {
        let _ = app.engine.execute_merged("mix.send_level", &json!({"track": id.0, "slot": slot, "pan": pan}), &format!("send-pan:{}:{slot}", id.0));
    }
    ui.horizontal(|ui| {
        let mut mute = send.mute;
        if crate::widgets::checkbox(ui, &mut mute, crate::localization::text("Mute")).changed() {
            let _ = app.run("mix.send_level", json!({"track": id.0, "slot": slot, "mute": mute}));
        }
        let mut pre = send.pre_fader;
        let response = crate::widgets::checkbox(ui, &mut pre, crate::localization::text("Pre-fader"));
        remember_pre_fader_focus(&response, id, slot);
        if response.changed() {
            let _ = app.run("mix.send_level", json!({"track": id.0, "slot": slot, "pre_fader": pre}));
        }
    });
    if let Route::Bus(bus) = send.target
        && let Some(bus_name) = app.engine.session().bus(bus).map(|b| b.name.clone())
        && ui.action(crate::localization::text("Rename bus…")).clicked()
    {
        app.dialogs.open_rename_bus(bus, &bus_name, egui::Id::unique(("send-rename-bus", id.0, slot)));
        ui.close();
    }
    ui.rule();
    super::send_drag::move_or_copy_menus(app, ui, id, slot);
}

/// A send level after a vertical drag of `dy` points: along the fader's taper, like the level bar,
/// so it runs smoothly down to −∞ and back. About 0.15 dB a point near 0 dB (0.02 when fine).
pub(super) fn dragged_send_db(db: f32, dy: f32, fine: bool) -> f32 {
    let per_point = if fine { 0.0004 } else { 0.003 };
    soundcraft_model::fader_pos_to_db(soundcraft_model::fader_db_to_pos(db) - dy * per_point)
}

/// What an [`editable_readout`] shows and how a typed value is parsed.
pub(crate) struct Readout<'a> {
    /// Accessible name of the text field shown while editing, and what the button that opens it is named for.
    pub(crate) name: &'a str,
    /// The value painted while not editing.
    pub(crate) display: &'a str,
    /// The editor's initial text.
    pub(crate) edit_initial: &'a str,
    pub(crate) parse: fn(&str) -> Option<f32>,
    /// The value an Alt-click sets.
    pub(crate) reset: f32,
    /// A pan that stands in the middle at 0, see [`crate::widgets::centred_pan_text`].
    pub(crate) centred_pan: bool,
}

/// Paint a value until clicked, then replace it with a focused text field. Enter or clicking away
/// commits a valid value that was typed; Escape cancels, and so does the field losing focus while hidden.
/// Alt-click returns `reset`. The interaction response remains available for dragging.
pub(crate) fn editable_readout(ui: &mut Ui, r: Rect, id: egui::Id, readout: Readout<'_>) -> (Option<egui::Response>, Option<f32>) {
    let Readout { name, display, edit_initial, parse, reset, centred_pan } = readout;
    let t = Tokens::current();
    let active_id = id.with("active");
    let text_id = id.with("text");
    let typed_id = id.with("typed");
    let by_key_id = id.with("by_key");
    let mut active: bool = ui.data(|d| d.get_temp(active_id)).unwrap_or(false);
    // A held Enter counts once: its repeats neither close the field it opened nor open the one it closed.
    if active || ui.memory(|m| m.has_focus(id)) {
        ui.input_mut(|i| i.events.retain(|e| !matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, repeat: true, .. })));
    }
    let mut started = false;
    let mut response = None;
    let mut value = None;
    if !active {
        let resp = ui.interact(r, id, Sense::click_and_drag());
        // A button that opens the text field, so its name can be told from the field's and the fader's.
        resp.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), crate::localized_format!("Type {name}", name = name));
            info.current_text_value = Some(display.to_owned());
            info
        });
        if resp.has_focus() {
            crate::widgets::focus_ring(ui.painter(), r);
        }
        let alt = ui.input(|i| i.modifiers.alt);
        if resp.clicked() && alt {
            value = Some(reset);
        }
        if resp.clicked() && !alt && !resp.double_clicked() {
            active = true;
            started = true;
            let by_key = !resp.clicked_by(egui::PointerButton::Primary);
            ui.data_mut(|d| {
                d.insert_temp(text_id, edit_initial.to_string());
                d.insert_temp(typed_id, false);
                d.insert_temp(by_key_id, by_key);
            });
        } else {
            let painted = if centred_pan { crate::widgets::centred_pan_text(display) } else { display };
            // Smaller where it would be cut.
            let wide = ui.painter().layout_no_wrap(painted.to_owned(), regular(9.0), t.counter_text).size().x > r.width();
            let font = regular(if wide { 7.5 } else { 9.0 });
            crate::widgets::paint_pan_text(&ui.painter().with_clip_rect(r), r.center(), Align2::CENTER_CENTER, painted, font, t.counter_text);
        }
        response = Some(resp);
    }
    if active {
        let mut text: String = ui.data(|d| d.get_temp(text_id)).unwrap_or_else(|| edit_initial.to_string());
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(r));
        child.visuals_mut().override_text_color = Some(t.counter_text);
        let edit = egui::TextEdit::singleline(&mut text)
            .id(id.with("editor"))
            .frame(egui::Frame::NONE)
            .align(egui::Align2::CENTER_TOP)
            .font(regular(9.0))
            .desired_width(r.width());
        let edit_resp = crate::widgets::named_text_field(child.add_sized(r.size(), edit), name);
        if started {
            edit_resp.request_focus();
        }
        let typed = edit_resp.changed() || ui.data(|d| d.get_temp(typed_id)).unwrap_or(false);
        // The Enter that opened the field doesn't also close it.
        let (enter, escape) = ui.input(|i| (!started && i.key_pressed(egui::Key::Enter), i.key_pressed(egui::Key::Escape)));
        if escape {
            active = false;
        } else if (enter && edit_resp.has_focus()) || edit_resp.lost_focus() {
            if let Some(parsed) = parse(&text) {
                // The text that the field opens with is rounded: left as it is, it is no value to set.
                value = typed.then_some(parsed);
                active = false;
            } else if edit_resp.lost_focus() {
                active = false;
            }
        } else if !started && !edit_resp.has_focus() {
            active = false;
        }
        // Opened from the keyboard, Enter and Escape go back to the button. After a click the keys are the session's again.
        if !active && (enter || escape) && ui.data(|d| d.get_temp(by_key_id)).unwrap_or(false) {
            // A popup around the button stays open.
            ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
            ui.memory_mut(|m| m.request_focus(id));
        }
        ui.data_mut(|d| {
            d.insert_temp(text_id, text);
            d.insert_temp(typed_id, typed);
        });
    }
    ui.data_mut(|d| d.insert_temp(active_id, active));
    (response, value)
}

pub(crate) fn parse_db(text: &str) -> Option<f32> {
    let cleaned = text.trim().to_ascii_lowercase().replace("db", "").replace(',', ".");
    if matches!(cleaned.trim(), "-inf" | "-infinity" | "off") {
        return Some(-144.0);
    }
    cleaned.trim().parse::<f32>().ok().filter(|v| v.is_finite()).map(|v| v.clamp(-144.0, 12.0))
}

pub(crate) fn parse_pan(text: &str) -> Option<f32> {
    let cleaned = text.trim().to_ascii_lowercase().replace(',', ".");
    let (sign, number) = if let Some(v) = cleaned.strip_prefix('<').or_else(|| cleaned.strip_prefix('l')) {
        (-1.0, v)
    } else if let Some(v) = cleaned.strip_suffix('>').or_else(|| cleaned.strip_prefix('r')) {
        (1.0, v)
    } else {
        (1.0, cleaned.as_str())
    };
    let raw = number.trim().parse::<f32>().ok()? * sign;
    let value = if number.contains('.') && raw.abs() <= 1.0 { raw } else { raw / 100.0 };
    value.is_finite().then_some(value.clamp(-1.0, 1.0))
}

/// A compact calibrated scale for a send. The marks use the same taper as the strip's level bar.
fn send_level_scale(ui: &mut Ui, db: f32) {
    let t = Tokens::current();
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 25.0), Sense::hover());
    let line_y = r.min.y + 4.0;
    ui.painter().line_segment([pos2(r.min.x, line_y), pos2(r.max.x, line_y)], Stroke::new(1.0, t.border));
    for (i, mark) in [-60.0f32, -24.0, -10.0, 0.0, 6.0, 12.0].into_iter().enumerate() {
        let x = r.min.x + r.width() * soundcraft_model::fader_db_to_pos(mark);
        ui.painter().line_segment([pos2(x, line_y - 3.0), pos2(x, line_y + 3.0)], Stroke::new(1.0, t.text_dim));
        let align = if i == 0 {
            Align2::LEFT_TOP
        } else if i == 5 {
            Align2::RIGHT_TOP
        } else {
            Align2::CENTER_TOP
        };
        let label = if mark > 0.0 { format!("+{mark:.0}") } else { format!("{mark:.0}") };
        ui.painter().text(pos2(x, line_y + 5.0), align, label, regular(8.0), t.text_dim);
    }
    let x = r.min.x + r.width() * soundcraft_model::fader_db_to_pos(db);
    ui.painter().line_segment([pos2(x, r.min.y), pos2(x, line_y + 3.0)], Stroke::new(2.0, t.counter_text));
}

/// The most height of the send menu's contents, with room for the footer's "new track..." row, so the list keeps its own.
const SEND_MENU_HEIGHT: f32 = 290.0;

/// A menu under `field` that opens and closes on its clicks and closes on a click outside it: `header` stays at the
/// top, `total_rows` rows of `row_height` scroll under it (only the rows in view are laid out) and `footer` stays under
/// the list. The menu is up to [`SEND_MENU_HEIGHT`] tall and the room on its side of the field, at least as wide as
/// the field, and opens below the field or above it, never beside it. Returns what `rows` and `footer` returned, or
/// `None` while the menu is closed.
fn header_footer_menu<H, R, F>(
    ui: &Ui,
    field: &egui::Response,
    header: impl FnOnce(&mut Ui) -> H,
    row_height: f32,
    total_rows: impl FnOnce(&H) -> usize,
    rows: impl FnOnce(&mut Ui, std::ops::Range<usize>, H) -> R,
    footer: impl FnOnce(&mut Ui) -> F,
) -> Option<(R, F)> {
    let screen = ui.ctx().content_rect();
    let room = (screen.bottom() - field.rect.bottom()).max(field.rect.top() - screen.top());
    let frame = egui::Frame::popup(ui.style()).total_margin().sum().y;
    let height = SEND_MENU_HEIGHT.min(room - frame).max(0.0);
    let flipped: &'static [egui::RectAlign] =
        if ui.ctx().global_style().right_to_left { &[egui::RectAlign::TOP_END] } else { &[egui::RectAlign::TOP_START] };
    let popup = egui::Popup::menu(field);
    let id = popup.get_id();
    let footer_id = id.with("footer-height");
    let shown = popup
        .align_alternatives(flipped)
        .max_height_from_constrain(true)
        .width(field.rect.width())
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_min_width(ui.available_width());
            // egui offers the popup last pass's height; offer the full height so a list that shrank (a search with
            // no matches) grows back.
            ui.set_max_height(height.min(ui.available_height()));
            let header = header(ui);
            // The footer comes after the list; keep the room it took last pass.
            let footer_room = ui.data(|d| d.get_temp::<f32>(footer_id)).unwrap_or(0.0) + ui.spacing().item_spacing.y;
            // Labels widen a narrow menu rather than wrap early, as in egui's combo box.
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let total = total_rows(&header);
            let list = egui::ScrollArea::vertical()
                .max_height((ui.available_height() - footer_room).max(0.0))
                .show_rows(ui, row_height, total, |ui, range| rows(ui, range, header))
                .inner;
            let top = ui.cursor().top();
            let footer = footer(ui);
            let footer_height = ui.min_rect().bottom() - top;
            ui.data_mut(|d| d.insert_temp(footer_id, footer_height));
            (list, footer)
        })
        .map(|shown| shown.inner);
    if shown.is_some() {
        ui.ctx().accesskit_node_builder(id, |node| node.set_role(egui::accesskit::Role::ListBox));
    }
    shown
}

/// What the send menu's footer was used for.
enum SendFooter {
    /// A new bus in this format (`mono` or `stereo`), with the send going to it.
    NewBus(&'static str),
    /// The send goes to this track's input bus (`track.route_to_track`).
    Track(TrackId),
    /// Opens the New Track dialog for a track the send feeds through a new bus.
    NewTrack,
    RemoveSend,
}

/// A row of the send's destination menu.
enum SendRow {
    /// A section title, shown while not searching.
    Title(&'static str),
    /// An output path: its label and the name `mix.send` is given as `output`.
    Output(String, String),
    /// A bus, by name.
    Bus(soundcraft_model::BusId, String),
}

/// The send's destination menu: a title and the search on top, then the output paths in I/O
/// Setup (as the track output selector lists them) and the buses in a list that scrolls,
/// "new mono bus" / "new stereo bus", "new track..." (and "Remove send" for an existing send) fixed under it.
/// `current` is the send's destination and its name, if the slot has a send.
fn send_route_menu(app: &mut SoundApp, ui: &Ui, field: &egui::Response, id: TrackId, slot: usize, current: Option<(Route, String)>) {
    let which = (b'A' + slot as u8) as char;
    let has_send = current.is_some();
    // The mixer never plays a Master Fader's or a VCA track's sends, so a track made for one would never hear it: the
    // command refuses them, and the menu leaves "new track..." out.
    let can_make_track =
        app.engine.session().track(id).is_some_and(|t| !matches!(t.kind, soundcraft_model::TrackKind::Master | soundcraft_model::TrackKind::Vca));
    let header = |ui: &mut Ui| {
        ui.set_min_width(250.0);
        match &current {
            Some((_, name)) => {
                ui.horizontal(|ui| {
                    ui.caption(egui::RichText::new(crate::localized_format!("Send {which}", which = which)).strong());
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.caption(egui::RichText::new(name).color(Tokens::current().counter_text));
                    });
                });
                ui.caption(egui::RichText::new(crate::localization::text("DESTINATION")).size(8.0).color(Tokens::current().text_dim));
            }
            None => {
                ui.caption(egui::RichText::new(crate::localized_format!("Send {which} · Choose destination", which = which)).strong());
            }
        }
        let search = MenuSearch::show(ui, egui::Id::unique(("send-bus-search", id.0, slot)), crate::localization::text("Search outputs and buses…"));
        let outputs = output_path_choices(app).into_iter().filter(|(label, _)| search.matches(label)).map(|(l, v)| SendRow::Output(l, v));
        let busses = app.engine.session().busses.iter().filter(|bus| search.matches(&bus.name)).map(|bus| SendRow::Bus(bus.id, bus.name.clone()));
        let mut visible = Vec::new();
        if search.typing() {
            visible.extend(outputs.chain(busses));
        } else {
            visible.push(SendRow::Title("Output"));
            visible.extend(outputs);
            visible.push(SendRow::Title("Bus"));
            visible.extend(busses);
        }
        (search, visible)
    };
    let target = current.as_ref().map(|(route, _)| route);
    let row_h = ui.spacing().interact_size.y;
    let shown = header_footer_menu(
        ui,
        field,
        header,
        row_h,
        |(_, visible)| visible.len(),
        |ui, range, (search, visible)| {
            let n = visible.len();
            let picked = search.list_rows(ui, range, n, |ui, i, highlighted| match &visible[i] {
                SendRow::Title(title) => {
                    ui.add_sized(
                        [ui.available_width(), ui.spacing().interact_size.y],
                        egui::Label::new(egui::RichText::new(crate::localization::text(title)).strong()),
                    );
                    false
                }
                SendRow::Output(label, value) => {
                    let is_current = match target {
                        Some(Route::Main) => value == "main",
                        Some(Route::Hardware(name)) => name.eq_ignore_ascii_case(value),
                        _ => false,
                    };
                    menu_row(ui, highlighted || (is_current && !search.typing()), label)
                }
                SendRow::Bus(bus_id, name) => {
                    let is_current = matches!(target, Some(Route::Bus(current)) if current == bus_id);
                    menu_row(ui, highlighted || (is_current && !search.typing()), name)
                }
            });
            picked.and_then(|i| {
                let pick = match visible.get(i)? {
                    SendRow::Title(_) => return None,
                    SendRow::Output(_, value) => ("output", value.clone()),
                    SendRow::Bus(_, name) => ("bus", name.clone()),
                };
                ui.close();
                Some(pick)
            })
        },
        |ui| {
            for (label, format) in [(crate::localization::text("new mono bus"), "mono"), (crate::localization::text("new stereo bus"), "stereo")] {
                if ui.action(label).clicked() {
                    ui.close();
                    return Some(SendFooter::NewBus(format));
                }
            }
            if let Some(destination) = super::routing::track_submenu(app, ui, id) {
                ui.close();
                return Some(SendFooter::Track(destination));
            }
            if can_make_track && ui.action(crate::localization::text("new track...")).clicked() {
                ui.close();
                return Some(SendFooter::NewTrack);
            }
            if has_send && ui.action(crate::localization::text("Remove send")).clicked() {
                ui.close();
                return Some(SendFooter::RemoveSend);
            }
            None
        },
    );
    let Some((picked, footer)) = shown else { return };
    // As in Pro Tools, a new send opens its Send window (moving it from any other send), so its
    // fader is on screen right away. A send that only changes destination leaves the window alone.
    let show_new_send = |app: &mut SoundApp| {
        if !has_send {
            app.ui.send_window = Some((id, slot));
        }
    };
    // A new send starts at the Sends Default to preference; re-targeting keeps the send's level.
    let send_params = |app: &SoundApp, key: &str, name: &str| {
        let mut p = json!({"track": id.0, "slot": slot, key: name});
        if !has_send {
            p["level_db"] = json!(app.ui.sends_default.level_db());
        }
        p
    };
    if let Some((key, name)) = picked
        && app.run("mix.send", send_params(app, key, &name)).is_ok()
    {
        show_new_send(app);
    }
    match footer {
        Some(SendFooter::NewBus(format)) => {
            let name = free_bus_name(app.engine.session());
            if app.run("mix.new_bus", json!({"name": name, "format": format})).is_ok() && app.run("mix.send", send_params(app, "bus", &name)).is_ok()
            {
                show_new_send(app);
            }
        }
        Some(SendFooter::Track(destination)) => {
            let mut p = json!({"track": id.0, "slot": slot, "destination": destination.0});
            if !has_send {
                p["level_db"] = json!(app.ui.sends_default.level_db());
            }
            if app.run("track.route_to_track", p).is_ok() {
                show_new_send(app);
            }
        }
        Some(SendFooter::NewTrack) => {
            app.dialogs.set(crate::dialogs::Dialog::SendToNewTrack(crate::dialogs::send_new_track::SendToNewTrack::new(id, slot, !has_send)));
        }
        Some(SendFooter::RemoveSend) => {
            let _ = app.run("mix.send_remove", json!({"track": id.0, "slot": slot}));
        }
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Services;
    use crate::preferences::SendsDefault;
    use egui::accesskit::{Live, Role, Toggled};
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use soundcraft_model::ChannelFormat;

    fn app_with_send() -> (SoundApp, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
        app.run("track.new", json!({"name": "Vox"})).unwrap();
        let track = app.engine.session().tracks[0].id;
        app.run("edit.select", json!({"tracks": [track.0]})).unwrap();
        app.run("mix.new_bus", json!({"name": "Verb"})).unwrap();
        app.run("mix.send", json!({"track": track.0, "slot": 0, "bus": "Verb"})).unwrap();
        (app, track)
    }

    fn send_harness(app: SoundApp) -> Harness<'static, SoundApp> {
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h
    }

    fn assert_send_status(h: &mut Harness<'_, SoundApp>, expected: Option<&str>) {
        h.step();
        let messages = craft_ui::runtime::frame::take_output(&h.ctx).announcements;
        if let Some(label) = expected {
            assert_eq!(messages, [label]);
            let status = h.get_by_role_and_label(Role::Status, label);
            assert_eq!(status.accesskit_node().data().live(), Some(Live::Polite));
        } else {
            assert!(messages.is_empty(), "unexpected announcements: {messages:?}");
        }
    }

    #[test]
    fn send_configuration_announces_pre_fader_only_for_an_existing_slot() {
        let (mut app, track) = app_with_send();
        app.run("mix.new_bus", json!({"name": "Delay"})).unwrap();
        let mut h = send_harness(app);
        let pre = "Send A for Vox: Pre-fader";
        let post = "Send A for Vox: Post-fader";

        for (params, expected_slot, status) in [
            (json!({"track": "Vox", "slot": "a", "bus": "Verb", "pre_fader": true}), 0, Some(pre)),
            (json!({"slot": 0, "bus": "Delay", "pre_fader": true}), 0, None),
            (json!({"track": track.0, "slot": "A", "bus": "Verb", "pre_fader": false}), 0, Some(post)),
            (json!({"slot": 2, "bus": "Verb", "pre_fader": true}), 2, None),
            (json!({"bus": "Verb", "pre_fader": true}), 1, None),
            (json!({"slot": null, "bus": "Verb", "pre_fader": true}), 3, None),
        ] {
            assert_eq!(h.state_mut().run("mix.send", params).unwrap()["slot"], expected_slot);
            assert_send_status(&mut h, status);
        }
        for params in [json!({"slot": "a", "bus": "Missing", "pre_fader": true}), json!({"slot": "invalid", "bus": "Verb", "pre_fader": true})] {
            assert!(h.state_mut().run("mix.send", params).is_err());
            assert_send_status(&mut h, None);
        }
        let sends = &h.state().engine.session().track(track).unwrap().mixer.sends;
        assert!(!sends[0].as_ref().unwrap().pre_fader);
        assert!(sends[1..=3].iter().all(|send| send.as_ref().is_some_and(|send| send.pre_fader)));
    }

    #[test]
    fn undo_and_redo_announce_only_restored_pre_fader_changes() {
        let (mut app, track) = app_with_send();
        app.engine = soundcraft_engine::Engine::new(app.engine.session().clone());
        let mut h = send_harness(app);
        let pre = "Send A for Vox: Pre-fader";
        let post = "Send A for Vox: Post-fader";

        h.state_mut().run("mix.send_level", json!({"track": track.0, "slot": 0, "pre_fader": true})).unwrap();
        assert_send_status(&mut h, Some(pre));
        h.state_mut().run("mix.volume", json!({"track": track.0, "db": -5.0})).unwrap();
        assert_send_status(&mut h, None);

        for (command, result, restored, status) in [
            ("edit.undo", "undone", true, None),
            ("edit.undo", "undone", true, Some(post)),
            ("edit.undo", "undone", false, None),
            ("edit.redo", "redone", true, Some(pre)),
            ("edit.redo", "redone", true, None),
            ("edit.redo", "redone", false, None),
        ] {
            let outcome = h.state_mut().run(command, json!({}));
            if restored {
                assert_eq!(outcome.unwrap()[result], true);
            } else {
                assert!(outcome.is_err(), "empty history disables {command}");
            }
            assert_send_status(&mut h, status);
        }

        h.state_mut().run("mix.send", json!({"track": track.0, "slot": "b", "bus": "Verb", "pre_fader": true})).unwrap();
        assert_send_status(&mut h, None);
        let occupied = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(track).unwrap().mixer.sends[1].is_some();
        assert!(occupied(&h));
        assert_eq!(h.state_mut().run("edit.undo", json!({})).unwrap()["undone"], true);
        assert_send_status(&mut h, None);
        assert!(!occupied(&h));
        assert_eq!(h.state_mut().run("edit.redo", json!({})).unwrap()["redone"], true);
        assert_send_status(&mut h, None);
        assert!(occupied(&h));
    }

    #[test]
    fn moving_or_copying_a_send_onto_a_used_slot_announces_its_changed_pre_fader() {
        let (mut app, track) = app_with_send();
        app.run("mix.send", json!({"track": track.0, "slot": "b", "bus": "Verb", "pre_fader": true})).unwrap();
        app.run("mix.send", json!({"track": track.0, "slot": "c", "bus": "Verb"})).unwrap();
        let mut h = send_harness(app);
        assert_send_status(&mut h, None);
        let pre = "Send A for Vox: Pre-fader";
        let post = "Send A for Vox: Post-fader";
        let transfer = |slot: &str, to_slot: &str, copy: bool| json!({"track": track.0, "slot": slot, "to_slot": to_slot, "copy": copy});

        // The pre-fader B copied onto the post-fader A.
        h.state_mut().run("mix.send_transfer", transfer("b", "a", true)).unwrap();
        assert_send_status(&mut h, Some(pre));
        // The same copy again changes nothing about A's pre/post.
        h.state_mut().run("mix.send_transfer", transfer("b", "a", true)).unwrap();
        assert_send_status(&mut h, None);
        // The post-fader C moved onto A; C itself goes, and says nothing.
        h.state_mut().run("mix.send_transfer", transfer("c", "a", false)).unwrap();
        assert_send_status(&mut h, Some(post));
        // Onto an empty slot there is no earlier pre/post to change.
        h.state_mut().run("mix.send_transfer", transfer("b", "d", false)).unwrap();
        assert_send_status(&mut h, None);
        assert_eq!(h.state_mut().run("edit.undo", json!({})).unwrap()["undone"], true);
        assert_send_status(&mut h, None);
        assert_eq!(h.state_mut().run("edit.undo", json!({})).unwrap()["undone"], true);
        assert_send_status(&mut h, Some(pre));
    }

    #[test]
    fn send_pre_fader_changes_announce_once_away_from_the_focused_toggle() {
        let (mut app, track) = app_with_send();
        app.ui.send_window = Some((track, 0));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut h = send_harness(app.with_control(rx));
        h.get_by_role_and_label(Role::Button, "Mute send").focus();
        h.step();
        let mute_has_focus = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Mute send").accesskit_node().is_focused();
        assert!(mute_has_focus(&h));
        let messages = |h: &Harness<'_, SoundApp>| craft_ui::runtime::frame::take_output(&h.ctx).announcements;
        assert!(messages(&h).is_empty());
        let request = |slot, pre_fader| {
            let (request, reply) =
                crate::ControlRequest::new("engine.execute", json!({"command": "mix.send_level", "params": {"slot": slot, "pre_fader": pre_fader}}));
            tx.send(request).unwrap();
            reply
        };
        let pre = "Send A for Vox: Pre-fader";
        let post = "Send A for Vox: Post-fader";
        for (value, label) in [(true, pre), (false, post)] {
            let reply = request("a", value);
            h.step();
            assert_eq!(reply.try_recv().unwrap()["ok"], true);
            let status = h.get_by_role_and_label(Role::Status, label);
            assert_eq!(status.accesskit_node().data().live(), Some(Live::Polite));
            assert_eq!(messages(&h), [label]);
            assert!(mute_has_focus(&h), "the status must not move focus");
        }
        let no_op = request("a", false);
        let empty_send = request("b", true);
        h.step();
        assert_eq!(no_op.try_recv().unwrap()["ok"], true);
        assert_eq!(empty_send.try_recv().unwrap()["ok"], false);
        assert!(messages(&h).is_empty(), "neither a no-op nor a failed command announces");
        h.step();
        assert!(messages(&h).is_empty(), "an idle repaint does not announce");

        const TOGGLE: &str = "Pre-fader";
        h.get_by_role_and_label(Role::Button, TOGGLE).focus();
        h.step();
        assert!(h.get_by_role_and_label(Role::Button, TOGGLE).accesskit_node().is_focused());
        for pressed in [true, false] {
            h.event(egui::Event::Key { key: egui::Key::Space, physical_key: None, pressed, repeat: false, modifiers: egui::Modifiers::NONE });
        }
        h.step();
        assert!(messages(&h).is_empty(), "the focused PRE button exposes its own state");
        h.step();
        let button = h.get_by_role_and_label(Role::Button, TOGGLE);
        assert!(button.accesskit_node().is_focused());
        assert_eq!(button.accesskit_node().toggled(), Some(Toggled::True));
        assert!(h.state().engine.session().track(track).unwrap().mixer.sends[0].as_ref().unwrap().pre_fader);
        assert!(messages(&h).is_empty());
    }

    fn send_test_viewports(mix_focused: bool) -> egui::ViewportIdMap<egui::ViewportInfo> {
        let root = egui::ViewportInfo { focused: Some(!mix_focused), ..Default::default() };
        let mix = egui::ViewportInfo { parent: Some(egui::ViewportId::ROOT), focused: Some(mix_focused), ..Default::default() };
        [(egui::ViewportId::ROOT, root), (egui::ViewportId::from_hash_of("soundcraft.mix"), mix)].into_iter().collect()
    }

    #[derive(Default)]
    struct SendFrameOutput {
        announcements: Vec<String>,
        statuses: Vec<(egui::accesskit::NodeId, String)>,
    }

    impl SendFrameOutput {
        fn collect_announcements(&mut self, ctx: &egui::Context) {
            self.announcements.extend(craft_ui::runtime::frame::take_output(ctx).announcements);
        }

        fn collect_statuses(&mut self, output: &egui::FullOutput) {
            for (id, node) in output.platform_output.accesskit_update.iter().flat_map(|update| &update.nodes) {
                if node.role() == Role::Status
                    && node.live() == Some(Live::Polite)
                    && let Some(label) = node.label().filter(|label| label.starts_with("Send A for Vox: "))
                    && !self.statuses.iter().any(|(old_id, old_label)| old_id == id && old_label == label)
                {
                    self.statuses.push((*id, label.to_owned()));
                }
            }
        }

        fn assert_announced(&self, expected: &str) -> (egui::accesskit::NodeId, String) {
            assert_eq!(self.announcements, [expected]);
            let [(id, label)] = self.statuses.as_slice() else { panic!("expected one polite status, got {:?}", self.statuses) };
            assert_eq!(label, expected);
            (*id, label.clone())
        }

        fn assert_no_announcement(&self, previous: Option<&(egui::accesskit::NodeId, String)>) {
            assert!(self.announcements.is_empty(), "unexpected new announcements: {:?}", self.announcements);
            // A provider can keep the previous status briefly for a throttled accessibility host.
            // A retained status must have the same node and text, with no new announcement.
            if !self.statuses.is_empty() {
                assert_eq!(self.statuses.len(), 1);
                assert_eq!(self.statuses.first(), previous);
            }
        }
    }

    #[test]
    fn a_shared_send_announces_only_in_the_focused_edit_or_mix_tree() {
        use std::cell::{Cell, RefCell};
        thread_local! {
            static MIX_INPUT: Cell<(bool, f64)> = const { Cell::new((false, 0.0)) };
            static MIX_OUTPUT: RefCell<SendFrameOutput> = const { RefCell::new(SendFrameOutput { announcements: Vec::new(), statuses: Vec::new() }) };
        }
        fn render_mix(ctx: &egui::Context, viewport: egui::ImmediateViewport<'_>) {
            let (focused, time) = MIX_INPUT.get();
            let raw = egui::RawInput {
                viewport_id: viewport.ids.this,
                viewports: send_test_viewports(focused),
                focused,
                time: Some(time),
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1100.0, 720.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(raw, viewport.viewport_ui_cb);
            output.textures_delta.clear();
            // The shared frame queue must be read here, before the root can announce.
            MIX_OUTPUT.with_borrow_mut(|seen| {
                seen.collect_announcements(ctx);
                seen.collect_statuses(&output);
            });
        }

        let ctx = egui::Context::default();
        crate::framework::install_headless(&ctx);
        ctx.enable_accesskit();
        ctx.set_embed_viewports(false);
        egui::Context::set_immediate_viewport_renderer(render_mix);
        let (mut app, track) = app_with_send();
        app.run("view.edit_sends_ae", json!({})).unwrap();
        app.run("window.mix_separate", json!({"value": true})).unwrap();
        let draw = |app: &mut SoundApp, mix_focused, time| {
            MIX_INPUT.set((mix_focused, time));
            let mut edit = SendFrameOutput::default();
            let mut output = ctx.run_ui(
                egui::RawInput {
                    viewports: send_test_viewports(mix_focused),
                    focused: !mix_focused,
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, vec2(1600.0, 1000.0))),
                    ..Default::default()
                },
                |ui| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                    // Read each root pass before another Mix render in a discarded frame.
                    edit.collect_announcements(ui.ctx());
                },
            );
            output.textures_delta.clear();
            edit.collect_statuses(&output);
            (edit, MIX_OUTPUT.take())
        };
        for time in [0.0, 0.01, 0.02, 0.03] {
            let (edit, mix) = draw(&mut app, true, time);
            edit.assert_no_announcement(None);
            mix.assert_no_announcement(None);
        }
        app.run("mix.send_level", json!({"track": track.0, "slot": 0, "pre_fader": true})).unwrap();
        let (edit, mix) = draw(&mut app, true, 0.04);
        edit.assert_no_announcement(None);
        let mix_status = mix.assert_announced("Send A for Vox: Pre-fader");

        app.run("mix.send_level", json!({"track": track.0, "slot": 0, "pre_fader": false})).unwrap();
        let (edit, mix) = draw(&mut app, false, 0.05);
        mix.assert_no_announcement(Some(&mix_status));
        let edit_status = edit.assert_announced("Send A for Vox: Post-fader");
        assert_ne!(edit_status.0, mix_status.0);

        let (edit, mix) = draw(&mut app, false, 0.06);
        edit.assert_no_announcement(Some(&edit_status));
        mix.assert_no_announcement(Some(&mix_status));
        let (edit, mix) = draw(&mut app, false, 0.40);
        edit.assert_no_announcement(None);
        mix.assert_no_announcement(None);
    }

    #[test]
    fn pre_fader_send_marker_preserves_mute_and_targets_in_mix_and_edit() {
        use crate::{MainWindow, theme::ThemeMode};
        use egui::{Color32, Event, PointerButton, Shape};

        let _palette = crate::theme::lock_test_palette();
        for theme in [ThemeMode::Dark, ThemeMode::Light] {
            for (window, height, compact) in
                [(MainWindow::Mix, "medium", false), (MainWindow::Edit, "medium", false), (MainWindow::Edit, "small", true)]
            {
                let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
                app.ui.theme = theme;
                app.ui.window = window;
                app.run("track.new", json!({"name": "Vox"})).unwrap();
                let track = app.engine.session().tracks[0].id;
                app.run("track.height", json!({"tracks": [track.0], "height": height})).unwrap();
                app.run("view.edit_sends_ae", json!({})).unwrap();
                app.run("mix.new_bus", json!({"name": "Verb"})).unwrap();
                app.run("mix.send", json!({"track": track.0, "slot": 0, "bus": "Verb", "level_db": -12.0})).unwrap();

                let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
                    |ui, app: &mut SoundApp| {
                        app.logic(ui.ctx());
                        app.ui(ui);
                    },
                    app,
                );
                h.run_steps(4);
                let t = Tokens::current();
                let route_label = "a, Send A for Vox";
                let level_label = if compact { "Send A level for Vox" } else { "Verb, Send A level for Vox" };
                let level = h.get_by_label(level_label).rect();
                let route = (!compact).then(|| h.get_by_label(route_label).rect());
                // The painted letter field extends into the gap between the two hit targets.
                let mark_area = route.map_or(level, |route| route.union(level));
                let mark = |h: &Harness<'_, SoundApp>, muted: bool| {
                    let (fill, border) = if muted && !compact { (Color32::BLACK, t.slot_pre_fader) } else { (t.slot_pre_fader, t.accent_dark) };
                    h.output().shapes.iter().find_map(|shape| match &shape.shape {
                        Shape::Rect(rect) if rect.fill == fill && rect.stroke.color == border && mark_area.contains_rect(rect.rect) => {
                            Some(rect.rect)
                        }
                        _ => None,
                    })
                };
                assert!(mark(&h, false).is_none());
                let post_description = h.get_by_label(level_label).accesskit_node().description().unwrap().to_owned();
                assert!(post_description.contains("Click for the send fader"));
                assert!(!post_description.starts_with("Pre-fader"));
                let post_route = route.map(|_| h.get_by_label(route_label).accesskit_node().description().unwrap().to_owned());
                if let Some(post_route) = &post_route {
                    assert!(post_route.starts_with("Click to change or remove the send"));
                    assert!(post_route.contains("drag to move it"), "the route says it can be dragged: {post_route}");
                    assert!(post_route.contains("drag to copy it"), "the route says how to copy it: {post_route}");
                }

                h.state_mut().run("mix.send_level", json!({"track": track.0, "slot": 0, "pre_fader": true})).unwrap();
                h.run_steps(3);
                let pre_mark = mark(&h, false).expect("the used pre-fader send has a visible mark inside its existing control");
                assert_eq!(pre_mark.height() < 5.0, compact);
                let letter_ink = |h: &Harness<'_, SoundApp>| {
                    h.output().shapes.iter().find_map(|shape| match &shape.shape {
                        Shape::Text(text) if text.galley.text() == "a" && pre_mark.contains(text.visual_bounding_rect().center()) => {
                            Some(text.override_text_color.unwrap_or(text.galley.job.sections[0].format.color))
                        }
                        _ => None,
                    })
                };
                if !compact {
                    assert_eq!(letter_ink(&h), Some(t.text_dark), "the unmuted letter contrasts with the pre-fader field");
                }
                assert_eq!(h.get_by_label(level_label).rect(), level);
                let expected = format!("Pre-fader\n{post_description}");
                assert_eq!(h.get_by_label(level_label).accesskit_node().description().as_deref(), Some(expected.as_str()));
                if let (Some(route), Some(post_route)) = (route, &post_route) {
                    assert_eq!(h.get_by_label(route_label).rect(), route);
                    assert!(pre_mark.max.x <= level.min.x);
                    let expected = format!("Pre-fader\n{post_route}");
                    assert_eq!(h.get_by_label(route_label).accesskit_node().description().as_deref(), Some(expected.as_str()));
                }

                h.state_mut().run("mix.send_level", json!({"track": track.0, "slot": 0, "mute": true})).unwrap();
                h.run_steps(3);
                assert_eq!(mark(&h, true), Some(pre_mark), "mute keeps the pre-fader mark in place");
                if !compact {
                    let ink = letter_ink(&h).expect("the regular pre-fader letter is visible");
                    assert_eq!(ink, t.mute, "the regular pre-fader letter shows mute");
                    let [r, g, b, _] = egui::Rgba::from(ink).to_array();
                    let luminance = 0.2126 * r + 0.7152 * g + 0.0722 * b;
                    let contrast = (luminance + 0.05) / 0.05; // The black field has zero luminance.
                    assert!(contrast >= 4.5, "the muted letter contrast is {contrast:.2} in {theme:?}");
                }
                assert!(
                    h.output().shapes.iter().any(|shape| match &shape.shape {
                        Shape::Path(path) if compact && path.fill == t.mute => level.contains_rect(Rect::from_points(&path.points)),
                        Shape::Text(text) if !compact && text.galley.text() == "Verb" => {
                            level.contains(text.visual_bounding_rect().center())
                                && text.override_text_color.unwrap_or(text.galley.job.sections[0].format.color) == t.mute
                        }
                        _ => false,
                    }),
                    "the compact arrow or the destination still shows mute"
                );

                h.hover_at(level.center());
                for pressed in [true, false] {
                    h.event(Event::PointerButton { pos: level.center(), button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
                    h.step();
                }
                h.run_steps(3);
                assert_eq!(h.state().ui.send_window, Some((track, 0)));
                let send = h.state().engine.session().tracks[0].mixer.sends[0].as_ref().unwrap();
                assert!(send.pre_fader && send.mute);
                assert_eq!(send.level_db, -12.0);
            }
        }
    }

    /// Filtering the destination list to nothing shrinks the menu; clearing the filter grows it
    /// back, with the search field in the same place and the footer under the list.
    #[test]
    fn the_send_destination_menu_grows_back_when_the_search_is_cleared() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        for n in 0..30 {
            app.run("mix.new_bus", json!({"name": format!("Aux {n}")})).unwrap();
        }
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        app.run("mix.send", json!({"track": kick.0, "slot": 0, "bus": "Aux 0"})).unwrap();
        let _palette = crate::theme::lock_test_palette();
        let mut ready = false;
        let mut h = Harness::builder().with_size(vec2(600.0, 800.0)).build_ui_state(
            move |ui, (app, kick): &mut (SoundApp, TrackId)| {
                if !ready {
                    crate::fonts::install(ui.ctx(), true);
                    crate::theme::apply(ui.ctx(), false);
                    ready = true;
                    return;
                }
                let track = app.engine.session().track(*kick).cloned().unwrap();
                let r = Rect::from_min_size(ui.max_rect().min + vec2(20.0, 20.0), vec2(120.0, 24.0));
                send_slot(app, ui, &track, 0, r);
            },
            (app, kick),
        );
        h.run();
        h.get_by_label("a, Send A for Kick").click();
        h.run();
        let field = |h: &Harness<'_, (SoundApp, TrackId)>| h.get_by_role(egui::accesskit::Role::TextInput).rect();
        let footer = |h: &Harness<'_, (SoundApp, TrackId)>| h.get_by_label("Remove send").rect();
        let (search, full) = (field(&h), footer(&h));
        assert!(h.query_by_label("new stereo bus").is_some(), "the footer offers a new stereo bus");
        assert!(full.top() > search.bottom() + 150.0, "the list sits between the search and the footer: {search:?} {full:?}");

        h.get_by_role(egui::accesskit::Role::TextInput).type_text("zzzz");
        h.run();
        let none = footer(&h);
        assert!(none.top() < full.top() - 100.0, "no matches shrink the menu: {none:?} vs {full:?}");
        assert_eq!(field(&h), search, "the search field stays put");

        for _ in 0..4 {
            h.key_press(egui::Key::Backspace);
            h.run();
        }
        assert_eq!(field(&h), search, "the search field stays put");
        assert!((footer(&h).top() - full.top()).abs() < 1.0, "cleared, the footer is back under the full list: {:?} vs {full:?}", footer(&h));
    }

    /// Kick's send A slot in a test harness, with buses "Aux" and "Other"; with `existing_send`, the
    /// slot already sends to "Other".
    fn kick_send_harness(existing_send: bool) -> (Harness<'static, (SoundApp, TrackId)>, TrackId) {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("mix.new_bus", json!({"name": "Aux"})).unwrap();
        app.run("mix.new_bus", json!({"name": "Other"})).unwrap();
        let kick = app.engine.session().track_by_name("Kick").unwrap().id;
        if existing_send {
            app.run("mix.send", json!({"track": kick.0, "slot": 0, "bus": "Other"})).unwrap();
        }
        let mut ready = false;
        let h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(600.0, 800.0)).build_ui_state(
            move |ui, (app, kick): &mut (SoundApp, TrackId)| {
                if !ready {
                    crate::fonts::install(ui.ctx(), true);
                    crate::theme::apply(ui.ctx(), false);
                    ready = true;
                    return;
                }
                let track = app.engine.session().track(*kick).cloned().unwrap();
                let r = Rect::from_min_size(ui.max_rect().min + vec2(20.0, 20.0), vec2(120.0, 24.0));
                send_slot(app, ui, &track, 0, r);
            },
            (app, kick),
        );
        (h, kick)
    }

    /// A level typed while stopped moves the linked sends from the level their curves play, as a drag does, so a ride that
    /// starts there keeps the balance.
    #[test]
    fn a_level_typed_while_stopped_moves_the_linked_sends_from_their_curves() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("mix.new_bus", json!({"name": "Aux"})).unwrap();
        let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
        let (kick, snare) = (id(&app, "Kick"), id(&app, "Snare"));
        for t in [kick, snare] {
            app.run("mix.send", json!({"track": t.0, "slot": 0, "bus": "Aux", "level_db": 0.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
        }
        app.run("automation.set_point", json!({"track": snare.0, "param": "send_a_level", "at": 0, "value": -30.0})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_a_level"]})).unwrap();
        let level = |app: &SoundApp| app.engine.session().track(snare).unwrap().mixer.sends[0].as_ref().unwrap().level_db;
        set_send_level(&mut app, kick, 0, -5.0);
        assert!((level(&app) - -35.0).abs() < 0.01, "typed: {}", level(&app));
        move_send_fader(&mut app, kick, 0, -7.0);
        assert!((level(&app) - -37.0).abs() < 0.01, "then dragged: {}", level(&app));
    }

    /// The Send window's fader follows the send's automation, and a Touch ride starts from there and stays under the hand.
    #[test]
    fn a_touch_ride_on_a_send_starts_from_the_curve_on_screen() {
        let _palette = crate::theme::lock_test_palette();
        let (mut app, track) = app_with_send();
        app.run("mix.send_level", json!({"track": track.0, "slot": 0, "db": 0.0})).unwrap();
        app.run("mix.automation_mode", json!({"tracks": [track.0], "mode": "touch"})).unwrap();
        app.run("automation.set_point", json!({"track": track.0, "param": "send_a_level", "at": 0, "value": -30.0})).unwrap();
        app.ui.send_window = Some((track, 0));
        let mut h = send_harness(app);
        h.state_mut().run("transport.play", json!({})).unwrap();
        h.run_steps(3);
        assert!(h.state().is_playing());
        let stored = |h: &Harness<'_, SoundApp>| h.state().engine.session().track(track).unwrap().mixer.sends[0].as_ref().unwrap().level_db;
        let fader = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Slider, "Send level fader").accesskit_node().numeric_value().unwrap();
        let readout = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Button, "Type Vox send level").accesskit_node().value();
        assert_eq!((stored(&h), fader(&h)), (0.0, -30.0), "the fader shows the curve, not the send's own level");
        assert_eq!(readout(&h).as_deref(), Some("-30.0"), "the readout shows the curve too");

        let mut at = h.get_by_role_and_label(Role::Slider, "Send level fader").rect().center();
        // The cap sits lower than the middle, but a drag anywhere on the fader moves it by as much.
        h.hover_at(at);
        h.step();
        let button =
            |pos, pressed| egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE };
        h.event(button(at, true));
        h.step();
        let mut ride = Vec::new();
        for _ in 0..8 {
            at.y -= 6.0;
            h.hover_at(at);
            h.step();
            ride.push(stored(&h));
        }
        assert!(ride[1] < -15.0, "the ride starts at the curve: {ride:?}");
        assert!(ride.windows(2).skip(1).all(|w| w[1] > w[0]), "and goes on from move to move: {ride:?}");
        h.step();
        assert!((fader(&h) - f64::from(stored(&h))).abs() < 0.01, "the held fader shows the hand");
        h.event(button(at, false));
        // The ride ends with the playback position, which a busy machine moves later than three frames.
        for _ in 0..200 {
            h.step();
            if fader(&h) < f64::from(stored(&h)) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(fader(&h) < f64::from(stored(&h)), "let go, it goes back to the curve");
    }

    /// A send dragged off its curve moves the linked ones by the move on screen, not by how far its own level was from
    /// the curve.
    #[test]
    fn linked_sends_follow_a_send_from_the_curve_on_screen() {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.run("mix.new_bus", json!({"name": "Aux"})).unwrap();
        let id = |app: &SoundApp, name: &str| app.engine.session().track_by_name(name).unwrap().id;
        let (kick, snare) = (id(&app, "Kick"), id(&app, "Snare"));
        for (t, db) in [(kick, 0.0), (snare, -9.0)] {
            app.run("mix.send", json!({"track": t.0, "slot": 0, "bus": "Aux", "level_db": db})).unwrap();
        }
        app.run("automation.set_point", json!({"track": kick.0, "param": "send_a_level", "at": 0, "value": -30.0})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_a_level"]})).unwrap();
        let level = |app: &SoundApp| app.engine.session().track(snare).unwrap().mixer.sends[0].as_ref().unwrap().level_db;
        for (db, linked) in [(-28.0, -7.0), (-25.0, -4.0)] {
            move_send_fader(&mut app, kick, 0, db);
            assert!((level(&app) - linked).abs() < 0.01, "at {db} the linked send is at {}", level(&app));
        }
    }

    /// The send slot's right-click menu starts from the curve on screen, so a +1 dB step nudges the send and its linked
    /// sends by 1 dB rather than jumping from the stored level.
    #[test]
    fn send_menu_step_starts_from_the_curve_on_screen() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = kick_send_harness(true);
        let app = &mut h.state_mut().0;
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.send", json!({"track": snare.0, "slot": 0, "bus": "Other"})).unwrap();
        for (t, db) in [(kick, 0.0), (snare, -9.0)] {
            app.run("mix.send_level", json!({"track": t.0, "slot": 0, "db": db})).unwrap();
        }
        app.run("automation.set_point", json!({"track": kick.0, "param": "send_a_level", "at": 0, "value": -30.0})).unwrap();
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_a_level"]})).unwrap();
        h.run();
        h.get_by_label("Other, Send A level for Kick").click_secondary();
        h.run();
        h.get_by_label("+1").click();
        h.run();
        let (app, _) = h.state();
        let levels = [kick, snare].map(|t| app.engine.session().track(t).unwrap().mixer.sends[0].as_ref().unwrap().level_db);
        assert!((levels[0] - -29.0).abs() < 0.01 && (levels[1] - -8.0).abs() < 0.01, "got {levels:?}");
    }

    /// A send set with an Alt-click while stopped goes on from there when a linked one is moved next, not from its curve.
    #[test]
    fn a_linked_send_reset_while_stopped_keeps_its_level() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = kick_send_harness(true);
        let app = &mut h.state_mut().0;
        let snare = app.engine.session().track_by_name("Snare").unwrap().id;
        app.run("mix.send", json!({"track": snare.0, "slot": 0, "bus": "Other"})).unwrap();
        for t in [kick, snare] {
            app.run("mix.send_level", json!({"track": t.0, "slot": 0, "db": -9.0})).unwrap();
            app.run("mix.automation_mode", json!({"tracks": [t.0], "mode": "touch"})).unwrap();
            app.run("automation.set_point", json!({"track": t.0, "param": "send_a_level", "at": 0, "value": -30.0})).unwrap();
        }
        app.run("track.group", json!({"tracks": [kick.0, snare.0], "attributes": ["send_a_level"]})).unwrap();
        h.run();
        h.get_by_label("Other, Send A level for Kick").click_modifiers(egui::Modifiers::ALT);
        h.run();
        let app = &mut h.state_mut().0;
        let levels = |app: &SoundApp| [kick, snare].map(|t| app.engine.session().track(t).unwrap().mixer.sends[0].as_ref().unwrap().level_db);
        let before = levels(app);
        assert_eq!(before[0], 0.0, "the click set the send");
        move_send_fader(app, snare, 0, before[1] - 5.0);
        let after = levels(app);
        assert!((after[0] - before[0] - (after[1] - before[1])).abs() < 0.01, "{before:?} went to {after:?}");
    }

    /// Creating a send opens its Send window, so the new send's fader is on screen right away (#1269).
    #[test]
    fn creating_a_send_opens_its_send_window() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = kick_send_harness(false);
        h.run();
        h.get_by_label("a, Send A for Kick").click();
        h.run();
        h.get_by_label("Aux").click();
        h.run();
        let (app, _) = h.state();
        let send = app.engine.session().track(kick).and_then(|t| t.mixer.sends.first().cloned().flatten());
        assert!(send.is_some(), "the send was created");
        assert_eq!(app.ui.send_window, Some((kick, 0)), "the new send's window is open");
    }

    /// So does a send made with "new stereo bus".
    #[test]
    fn a_send_to_a_new_bus_opens_its_send_window() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = kick_send_harness(false);
        h.run();
        h.get_by_label("a, Send A for Kick").click();
        h.run();
        h.get_by_label("new stereo bus").click();
        h.run();
        let (app, _) = h.state();
        assert!(app.engine.session().track(kick).and_then(|t| t.mixer.sends.first().cloned().flatten()).is_some(), "the send was created");
        assert_eq!(app.ui.send_window, Some((kick, 0)), "the new send's window is open");
    }

    /// "new track..." opens the New Track dialog for this send, and only the dialog's Create makes
    /// anything. Whether the slot had a send decides if Create opens the Send window.
    #[test]
    fn new_track_opens_the_new_track_dialog_for_the_send() {
        let _palette = crate::theme::lock_test_palette();
        for existing_send in [false, true] {
            let (mut h, kick) = kick_send_harness(existing_send);
            h.run();
            let tracks = h.state().0.engine.session().tracks.len();
            h.get_by_label("a, Send A for Kick").click();
            h.run();
            h.get_by_label("new track...").click();
            h.run();
            let (app, _) = h.state();
            let Some(crate::dialogs::Dialog::SendToNewTrack(d)) = &app.dialogs.open else { panic!("no New Track dialog") };
            assert_eq!((d.track, d.slot, d.new_send), (kick, 0, !existing_send));
            assert_eq!(app.engine.session().tracks.len(), tracks, "nothing is made before Create");
        }
    }

    /// The command refuses a Master Fader or a VCA track as the source, so the menu doesn't offer "new track..." there,
    /// while it still offers it on an ordinary track.
    #[test]
    fn new_track_is_not_offered_where_the_command_refuses_the_source() {
        let _palette = crate::theme::lock_test_palette();
        for (kind, name, offered) in [("audio", "Plain", true), ("master", "Main Out", false), ("vca", "Fader", false)] {
            let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
            app.run("track.new", json!({"name": name, "kind": kind})).unwrap();
            let id = app.engine.session().track_by_name(name).unwrap().id;
            let mut ready = false;
            let mut h = Harness::builder().with_size(vec2(600.0, 800.0)).build_ui_state(
                move |ui, (app, id): &mut (SoundApp, TrackId)| {
                    if !ready {
                        crate::fonts::install(ui.ctx(), true);
                        crate::theme::apply(ui.ctx(), false);
                        ready = true;
                        return;
                    }
                    let track = app.engine.session().track(*id).cloned().unwrap();
                    let r = Rect::from_min_size(ui.max_rect().min + vec2(20.0, 20.0), vec2(120.0, 24.0));
                    send_slot(app, ui, &track, 0, r);
                },
                (app, id),
            );
            h.run();
            h.get_by_label(&format!("a, Send A for {name}")).click();
            h.run();
            assert!(h.query_by_label("new mono bus").is_some(), "the menu is open for {kind}");
            assert_eq!(h.query_by_label("new track...").is_some(), offered, "{kind}");
        }
    }

    /// #1388: the send menu asks for mono or stereo, and the new bus has the format picked.
    #[test]
    fn a_new_bus_from_the_send_menu_is_mono_or_stereo_as_picked() {
        let _palette = crate::theme::lock_test_palette();
        for (label, format) in [("new mono bus", ChannelFormat::Mono), ("new stereo bus", ChannelFormat::Stereo)] {
            let (mut h, kick) = kick_send_harness(false);
            h.run();
            h.get_by_label("a, Send A for Kick").click();
            h.run();
            h.get_by_label(label).click();
            h.run();
            let (app, _) = h.state();
            let s = app.engine.session();
            let send = s.track(kick).and_then(|t| t.mixer.sends.first().cloned().flatten()).unwrap();
            let bus = s.busses.iter().find(|b| Route::Bus(b.id) == send.target).unwrap();
            assert_eq!(bus.format, format, "{label} makes a bus in that format");
        }
    }

    /// Moving an existing send to another bus keeps the Send window as it was.
    #[test]
    fn changing_a_sends_destination_leaves_the_send_window_alone() {
        let _palette = crate::theme::lock_test_palette();
        let (mut h, kick) = kick_send_harness(true);
        h.run();
        h.get_by_label("a, Send A for Kick").click();
        h.run();
        // The output paths come first in the list, so the bus is found with the search, not by scrolling to it.
        h.event(egui::Event::Text("Aux".into()));
        h.run();
        h.get_by_label("Aux").click();
        h.run();
        let (app, _) = h.state();
        let target = app.engine.session().track(kick).and_then(|t| t.mixer.sends.first().cloned().flatten()).map(|s| route_name(app, &s.target));
        assert_eq!(target.as_deref(), Some("Aux"), "the send moved");
        assert_eq!(app.ui.send_window, None, "no window opened");
    }

    /// The send selector
    /// lists the output paths I/O Setup holds, as the track output selector does, and then the
    /// buses: an interface pair with no path is not offered until I/O Setup has its path. A mono
    /// destination's send has no panner.
    #[test]
    fn the_send_selector_lists_the_output_paths_in_io_setup_and_the_buses() {
        let _palette = crate::theme::lock_test_palette();
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"name": "Vox", "format": "mono"})).unwrap();
        engine.execute("setup.io", &json!({"action": "create_output", "name": "Cue", "format": "mono", "first_channel": 4})).unwrap();
        engine.execute("mix.new_bus", &json!({"name": "Verb"})).unwrap();
        let vox = engine.session().track_by_name("Vox").unwrap().id;
        let app = SoundApp::new(engine, None, Services::default());
        let mut ready = false;
        let mut h = Harness::builder().with_size(vec2(600.0, 900.0)).with_max_steps(32).build_ui_state(
            move |ui, (app, vox): &mut (SoundApp, TrackId)| {
                if !ready {
                    crate::fonts::install(ui.ctx(), true);
                    crate::theme::apply(ui.ctx(), false);
                    ready = true;
                    return;
                }
                let button = ui.button("Send A for Vox");
                let current =
                    app.engine.session().track(*vox).and_then(|t| t.mixer.sends[0].clone()).map(|s| (s.target.clone(), route_name(app, &s.target)));
                send_route_menu(app, ui, &button, *vox, 0, current);
                send_window_contents(app, ui.ctx());
            },
            (app, vox),
        );
        h.run();
        h.get_by_label("Send A for Vox").click();
        h.run();
        for listed in ["Output", "Out 1-2", "Cue"] {
            assert!(h.query_by_label(listed).is_some(), "{listed} is listed");
        }
        for missing in ["Out 3-4", "Out 9-10"] {
            assert!(h.query_by_label(missing).is_none(), "{missing} has no path and is not listed");
        }
        for (name, first) in [("Out 3-4", 2), ("Out 9-10", 8)] {
            h.state_mut().0.run("setup.io", json!({"action": "create_output", "name": name, "first_channel": first})).unwrap();
        }
        h.run();
        assert!(h.query_by_label("Out 3-4").is_some(), "listed once I/O Setup has its path");
        // The list scrolls; a search finds the buses after the outputs.
        h.get_by_role(egui::accesskit::Role::TextInput).type_text("verb");
        h.run();
        assert!(h.query_by_label("Verb").is_some() && h.query_by_label("Out 1-2").is_none());
        for _ in 0..4 {
            h.key_press(egui::Key::Backspace);
            h.run();
        }
        h.get_by_role(egui::accesskit::Role::TextInput).type_text("9-10");
        h.run();
        h.key_press(egui::Key::Enter);
        h.run();
        let (app, _) = h.state();
        let send = app.engine.session().track(vox).and_then(|t| t.mixer.sends[0].clone()).expect("the send is made");
        assert_eq!(send.target, Route::Hardware("Out 9-10".into()));
        assert!(app.engine.session().busses.iter().all(|bus| bus.name == "Verb"), "no bus is made");
        assert_eq!(app.ui.send_window, Some((vox, 0)), "the new send's window opens");
        assert!(h.query_by_label("Send pan (drag; double-click centres)").is_some(), "a stereo send has a panner");

        // To the mono path "Cue", the send is mono: no panner.
        h.state_mut().0.run("mix.send", json!({"track": vox.0, "slot": 0, "output": "Cue"})).unwrap();
        h.run();
        assert!(h.query_by_label("Send pan (drag; double-click centres)").is_none(), "a mono send has no panner");
    }

    /// Picks `item` from Kick's send A menu with the Sends Default to preference set to `default`,
    /// and returns the send's level.
    fn level_after_picking(existing_send: bool, default: SendsDefault, item: &str) -> Option<f32> {
        let (mut h, kick) = kick_send_harness(existing_send);
        h.state_mut().0.ui.sends_default = default;
        if existing_send {
            h.state_mut().0.run("mix.send_level", json!({"track": kick.0, "slot": 0, "db": -9.0})).unwrap();
        }
        h.run();
        h.get_by_label("a, Send A for Kick").click();
        h.run();
        h.get_by_label(item).click();
        h.run();
        let (app, _) = h.state();
        app.engine.session().track(kick).and_then(|t| t.mixer.sends.first().cloned().flatten()).map(|s| s.level_db)
    }

    /// A new send starts at the level set in Preferences › Mixing › Sends Default to (#1423).
    #[test]
    fn a_new_send_starts_at_the_sends_default_preference() {
        let _palette = crate::theme::lock_test_palette();
        assert_eq!(level_after_picking(false, SendsDefault::NegativeInfinity, "Aux"), Some(-144.0));
        assert_eq!(level_after_picking(false, SendsDefault::Unity, "Aux"), Some(0.0));
        assert_eq!(level_after_picking(false, SendsDefault::Unity, "new stereo bus"), Some(0.0));
    }

    /// Moving an existing send to another bus keeps its level, whatever the preference says.
    #[test]
    fn changing_a_sends_destination_keeps_its_level() {
        let _palette = crate::theme::lock_test_palette();
        assert_eq!(level_after_picking(true, SendsDefault::Unity, "Aux"), Some(-9.0));
        assert_eq!(level_after_picking(true, SendsDefault::NegativeInfinity, "Aux"), Some(-9.0));
    }

    /// A muted pre-fader send's letter stands on a black field, also where a light panel makes the slot light.
    #[test]
    fn a_muted_pre_fader_letter_reads_beside_a_light_panel() {
        use egui::{Color32, Shape};
        let _palette = crate::theme::lock_test_palette();
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
        app.ui.theme = crate::theme::ThemeMode::Dark;
        app.ui.window = crate::MainWindow::Mix;
        for (token, color) in [("surface.panel", "#f3e3c3"), ("text.normal", "#33220f"), ("text.muted", "#33220f")] {
            app.run("ui.theme.color", json!({"token": token, "color": color, "mode": "dark"})).unwrap();
        }
        let kick = app.engine.session().track_by_name("Kick").unwrap().id.0;
        app.run("mix.new_bus", json!({"name": "Verb"})).unwrap();
        app.run("mix.send", json!({"track": kick, "slot": 0, "bus": "Verb"})).unwrap();
        app.run("mix.send_level", json!({"track": kick, "slot": 0, "pre_fader": true, "mute": true})).unwrap();
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        let slot = h.get_by_label("a, Send A for Kick").rect();
        let ink = h.output().shapes.iter().find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "a" && slot.contains(t.visual_bounding_rect().center()) => {
                Some(t.override_text_color.unwrap_or(t.galley.job.sections[0].format.color))
            }
            _ => None,
        });
        crate::theme::set_custom_look(&crate::look::CustomLook::default());
        let ratio = crate::theme::contrast_ratio(ink.expect("the letter"), Color32::BLACK);
        assert!(ratio >= 4.5, "the letter is {ratio:.2} to 1 on its black field");
    }

    /// Making a track inactive dims the letter of its muted pre-fader send with the rest of the slot; it still reads.
    #[test]
    fn a_muted_pre_fader_letter_is_dimmed_on_an_inactive_track() {
        use egui::{Color32, Shape};
        let _palette = crate::theme::lock_test_palette();
        for theme in [crate::theme::ThemeMode::Dark, crate::theme::ThemeMode::Light] {
            let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, Services::default());
            app.ui.theme = theme;
            app.ui.window = crate::MainWindow::Mix;
            let kick = app.engine.session().track_by_name("Kick").unwrap().id.0;
            app.run("mix.new_bus", json!({"name": "Verb"})).unwrap();
            app.run("mix.send", json!({"track": kick, "slot": 0, "bus": "Verb"})).unwrap();
            app.run("mix.send_level", json!({"track": kick, "slot": 0, "pre_fader": true, "mute": true})).unwrap();
            let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(1400.0, 1000.0)).build_ui_state(
                |ui, app: &mut SoundApp| {
                    app.logic(ui.ctx());
                    app.ui(ui);
                },
                app,
            );
            h.run_steps(4);
            let letter = |h: &Harness<'_, SoundApp>| {
                let slot = h.get_by_label("a, Send A for Kick").rect();
                let ink = h.output().shapes.iter().find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == "a" && slot.contains(t.visual_bounding_rect().center()) => {
                        Some(t.override_text_color.unwrap_or(t.galley.job.sections[0].format.color))
                    }
                    _ => None,
                });
                ink.expect("the letter")
            };
            let active = letter(&h);
            h.state_mut().run("track.make_inactive", json!({"tracks": [kick], "inactive": true})).unwrap();
            h.run_steps(4);
            let inactive = letter(&h);
            assert_ne!(active, inactive, "{theme:?}");
            let ratio = crate::theme::contrast_ratio(inactive, Color32::BLACK);
            assert!(ratio >= 4.5, "{theme:?}: the dimmed letter is {ratio:.2} to 1 on its black field");
        }
    }
}
