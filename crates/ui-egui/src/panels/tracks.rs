use super::list_search;
use super::{
    Align2, Color32, Rect, Sense, SoundApp, Stroke, Tokens, Ui, bold, gutter_scroll, json, panel_header, panel_header_before, pos2, regular, rgb,
    vec2, with_pending_offset,
};
use crate::controls::EditorUi as _;
use crate::widgets::show_focus;

use crate::track_reorder::{self, View};
use soundcraft_model::TrackId;

/// Whether a folder above `track`, at any level, is closed: the Tracks list then leaves the track
/// out, as the Edit and Mix windows do. Unlike `Session::track_shown` this ignores the track's own
/// Hide, because the list keeps hidden tracks (dimmed) so they can be shown again.
fn in_closed_folder(s: &soundcraft_model::Session, track: &soundcraft_model::Track) -> bool {
    let mut folder = track.folder;
    for _ in 0..64 {
        let Some(parent) = folder.and_then(|id| s.track(id)) else { return false };
        if !parent.folder_open {
            return true;
        }
        folder = parent.folder;
    }
    // Past 64 levels `Session::track_shown` hides the track, so the list leaves it out too.
    true
}

/// The toggle at the right of a MIDI track's row that shows its notes, read-only, behind the clip
/// in the MIDI Editor. A small note drawn filled when on and as an outline when off, so the state
/// does not rest on colour alone. Returns the area it takes.
fn reference_toggle(app: &mut SoundApp, ui: &Ui, row: Rect, id: u64, name: &str, on: bool, selected: bool) -> Rect {
    let t = Tokens::current();
    let area = Rect::from_center_size(pos2(row.max.x - 10.0, row.center().y), vec2(16.0, row.height()));
    let label = crate::localized_format!("Show Notes in MIDI Editor: {name}", name = name);
    let resp = ui.interact(area, ui.scope_id().with(("midi_reference", id)), Sense::click());
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, &label));
    let note = Rect::from_center_size(area.center(), vec2(10.0, 5.0));
    let ink = if on || resp.hovered() || resp.has_focus() { t.text } else { t.text_dim };
    let ink = if selected { t.on_row(ink, 4.5) } else { ink };
    ui.painter().rect(note, 1.5, if on { ink } else { Color32::TRANSPARENT }, Stroke::new(1.0, ink), egui::StrokeKind::Inside);
    show_focus(ui.painter(), area, &resp);
    if resp.on_hover_text(&label).clicked() {
        let _ = app.run("midi.reference_tracks", json!({"tracks": [id]}));
    }
    area
}

/// The strip down the Tracks panel's right edge: the lists' scroll bars, and a clear line between
/// the panel and the window beside it.
const GUTTER_W: f32 = 10.0;

/// Tracks and Groups panels: headers, track and group lists, and their scrollbars in the panel gutter.
pub fn tracks_and_groups(app: &mut SoundApp, ui: &mut Ui, window: crate::MainWindow) {
    let view = View::Tracks(window);
    let t = Tokens::current();
    let full = ui.max_rect();
    let gutter = full.with_min_x(full.max.x - GUTTER_W);
    ui.painter().rect_filled(gutter, 0.0, t.list_gutter());
    ui.painter().vline(gutter.min.x + 0.5, full.y_range(), Stroke::new(1.0, t.border));
    ui.painter().vline(gutter.max.x - 0.5, full.y_range(), Stroke::new(1.0, t.border));
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(full.with_max_x(gutter.min.x)));
    let total = ui.available_height();
    let header = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 22.0));
    let plus = Rect::from_center_size(pos2(header.max.x - 13.0, header.center().y), vec2(18.0, 18.0));
    // The Mix window's search is up here so that it takes no height from the strips.
    let finds = window == crate::MainWindow::Mix;
    panel_header(ui, if finds && app.mix_find.in_use() { "" } else { "TRACKS" });
    if finds {
        crate::mix_window::find_heading(app, ui, Rect::from_min_max(header.min + vec2(4.0, 1.0), pos2(plus.min.x - 3.0, header.max.y - 1.0)));
    }
    let keys = crate::keymap::shown("track.new", ui.ctx().os().is_mac());
    let tip =
        if keys.is_empty() { crate::localization::text("New Tracks…").to_owned() } else { crate::localized_format!("New Tracks… ({})", keys) };
    if crate::widgets::icon_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(plus)), plus.size(), "plus", false, &tip).clicked() {
        let _ = crate::dialogs::open_or_refuse(app, "track.new");
    }
    let search = list_search::field(ui, list_search::List::Tracks);
    // One row per track in session order, less the members of a closed folder at any level: the
    // same folder state the Edit and Mix windows follow, so the three views stay in step. A
    // folder's row carries `Some(open)`, and its arrow opens or closes it everywhere. A MIDI
    // track's row carries whether the MIDI Editor shows its notes behind the edited clip.
    // A search looks inside closed folders too.
    let tracks: Vec<(u64, String, bool, [u8; 3], bool, usize, Option<bool>, Option<bool>)> = {
        let s = app.engine.session();
        let reference = soundcraft_engine::cmd::midi_reference_tracks(s);
        s.tracks
            .iter()
            .filter(|x| if search.on() { search.holds(&x.name) } else { !in_closed_folder(s, x) })
            .map(|x| {
                let mut current = x.folder;
                let mut depth = 0;
                let mut seen = Vec::new();
                while let Some(folder_id) = current {
                    if seen.contains(&folder_id) {
                        break;
                    }
                    seen.push(folder_id);
                    let Some(folder) = s.track(folder_id) else {
                        break;
                    };
                    depth += 1;
                    current = folder.folder;
                }
                let folder = x.is_folder().then_some(x.folder_open);
                let reference = x.kind.is_midi().then(|| reference.contains(&x.id));
                (x.id.0, x.name.clone(), !x.hidden, x.color, s.edit.selected_tracks.contains(&x.id), depth, folder, reference)
            })
            .collect()
    };
    let hidden = egui::scroll_area::ScrollBarVisibility::AlwaysHidden;
    let lists = with_pending_offset(egui::ScrollArea::vertical().id_salt("tracks_scroll"), ui, "tracks_scroll")
        .max_height(total * 0.62)
        .auto_shrink([false, false])
        .scroll_bar_visibility(hidden);
    let out = lists.show(ui, |ui| {
        let mut rows = Vec::with_capacity(tracks.len());
        search.report(ui, tracks.len());
        let mut first = true;
        for (id, name, shown, color, sel, depth, folder, reference) in tracks {
            // (by the track's id, not by its place: the keyboard and a tour stay with the track when rows above it go)
            let (_, r) = ui.allocate_space(vec2(ui.available_width(), 17.0));
            let resp = ui.interact(r, ui.scope_id().with(("row", id)), Sense::click_and_drag());
            rows.push((TrackId(id), r.min.y, r.max.y));
            if std::mem::take(&mut first) {
                if search.enter {
                    resp.request_focus();
                }
                if search.enter || search.pick {
                    resp.scroll_to_me(None);
                }
                if search.pick {
                    crate::edit_window::click_track(app, TrackId(id), egui::Modifiers::NONE, |_, t| t.id.0 == id);
                }
            }
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, sel, &name));
            if sel {
                ui.painter().rect_filled(r, 0.0, t.row_selected);
            }
            let on_row = |ink, least| if sel { t.on_row(ink, least) } else { ink };
            // The dot, colour bar and name shift together, one step per folder level, so a nested
            // row reads as nested. The indent stops growing at eight levels so a deep name keeps
            // room in the column.
            let x = r.min.x + depth.min(8) as f32 * 10.0;
            let dot = Rect::from_center_size(pos2(x + 10.0, r.center().y), vec2(8.0, 8.0));
            let dresp = ui.interact(dot.expand(3.0), ui.scope_id().with(("vis", id)), Sense::click());
            let fill = if shown { on_row(t.visible_dot, 3.0) } else { Color32::TRANSPARENT };
            ui.painter().circle(dot.center(), 3.5, fill, Stroke::new(1.0, on_row(t.text_dim, 4.5)));
            dresp.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::CheckBox, ui.is_enabled(), shown, crate::localized_format!("Show {name}", name = name))
            });
            if dresp.has_focus() {
                crate::widgets::focus_ring(ui.painter(), dot.expand(1.0));
            }
            if dresp.clicked() {
                let _ = app.run("track.hide", json!({"tracks": [id], "hidden": shown}));
            }
            // A folder's row gets the Edit window header's arrow before its colour bar: down while
            // open, right while closed. It is a button named for the action and the folder.
            let bar_x = match folder {
                Some(open) => {
                    // It starts where the dot's click area ends (x + 17), so a click beside the dot never toggles the folder.
                    let arrow = Rect::from_center_size(pos2(x + 22.0, r.center().y), vec2(10.0, 15.0));
                    let aresp = ui.interact(arrow, ui.scope_id().with(("folder_arrow", id)), Sense::click());
                    let what = crate::localization::text(if open { "Close folder" } else { "Open folder" });
                    aresp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, open, what));
                    aresp.ctx.accesskit_node_builder(aresp.id, |node| node.set_description(name.clone()));
                    let ink = if aresp.hovered() || aresp.has_focus() { t.text } else { t.text_dim };
                    crate::edit_window::arrow(ui.painter(), arrow.center(), open, on_row(ink, 4.5));
                    show_focus(ui.painter(), arrow, &aresp);
                    if aresp.on_hover_text(what).clicked() {
                        let _ = app.run("track.folder_toggle", json!({"track": id}));
                    }
                    x + 29.0
                }
                None => x + 20.0,
            };
            ui.painter().rect_filled(Rect::from_min_size(pos2(bar_x, r.min.y + 3.0), vec2(4.0, 11.0)), 0.0, rgb(color));
            let name_clip = match reference {
                Some(on) => {
                    let toggle = reference_toggle(app, ui, r, id, &name, on, sel);
                    r.with_max_x(toggle.min.x - 2.0)
                }
                None => r,
            };
            ui.painter().with_clip_rect(name_clip).text(
                pos2(bar_x + 10.0, r.center().y),
                Align2::LEFT_CENTER,
                &name,
                regular(11.5),
                on_row(if shown { t.text } else { t.text_dim }, 4.5),
            );
            show_focus(ui.painter(), r, &resp);
            if resp.clicked() && !crate::widgets::context_menu_by_key(&resp) {
                crate::edit_window::click_track(app, soundcraft_model::TrackId(id), ui.input(|i| i.modifiers), |s, t| {
                    if search.on() { search.holds(&t.name) } else { !in_closed_folder(s, t) }
                });
            }
            crate::widgets::context_menu(&resp, app.dialogs.open.is_none(), |ui| {
                let selected = app.engine.session().edit.selected_tracks.clone();
                crate::batch_rename::context_menu(app, ui, TrackId(id), resp.id, &selected);
            });
            // Between the rows of a search there may be tracks it leaves out, so a drop has no one place.
            if !search.on() {
                track_reorder::begin(app, &resp, TrackId(id), view);
            }
        }
        rows
    });
    gutter_scroll(ui, gutter, &out);
    let viewport = out.inner_rect;
    let scroll = (out.state.clamped_offset().y, (out.content_size.y - viewport.height()).max(0.0));
    if let Some(offset) = track_reorder::update(app, ui.ctx(), view, viewport, out.inner.into_iter(), scroll) {
        ui.ctx().memory_mut(|m| m.data.insert_temp(out.id.with("gutter_target"), offset));
    }
    ui.add_space(4.0);
    let header = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 22.0));
    let display = {
        let e = &app.engine.session().edit;
        if e.flag("groups_display_edit") {
            "edit"
        } else if e.flag("groups_display_mix") {
            "mix"
        } else {
            "all"
        }
    };
    // 2 px left of the Groups Menu button, as that one is of the New Group button.
    let focus = Rect::from_center_size(pos2(header.max.x - 58.0, header.center().y), vec2(28.0, 18.0));
    // A list that leaves groups out says so in its title, which stops short of the buttons in a narrow column.
    panel_header_before(
        ui,
        match display {
            "edit" => "EDIT GROUPS",
            "mix" => "MIX GROUPS",
            _ => "GROUPS",
        },
        focus.min.x,
    );
    super::list_focus::button(app, ui, focus, super::list_focus::List::Groups);
    let plus = Rect::from_center_size(pos2(header.max.x - 13.0, header.center().y), vec2(18.0, 18.0));
    // Drawn before the New Group button, which it sits left of, so Tab follows the same order.
    let menu = Rect::from_center_size(plus.center() - vec2(20.0, 0.0), plus.size());
    let menu = crate::widgets::icon_button(
        &mut ui.new_child(egui::UiBuilder::new().max_rect(menu)),
        menu.size(),
        "triangle_down",
        false,
        crate::localization::text("Groups Menu"),
    );
    menu.ctx.accesskit_node_builder(menu.id, |node| node.set_has_popup(egui::accesskit::HasPopup::Menu));
    crate::widgets::button_menu(&menu, app.dialogs.open.is_none(), egui::PopupCloseBehavior::CloseOnClick, |ui| {
        groups_menu(app, ui, display, menu.id)
    });
    let keys = crate::keymap::shown("track.group", ui.ctx().os().is_mac());
    let tip =
        if keys.is_empty() { crate::localization::text("New Group…").to_owned() } else { crate::localized_format!("New Group… ({})", keys) };
    let new_group = crate::widgets::icon_button(&mut ui.new_child(egui::UiBuilder::new().max_rect(plus)), plus.size(), "plus", false, &tip);
    if new_group.clicked() {
        let selected = app.engine.session().edit.selected_tracks.clone();
        app.dialogs.open_group(&app.engine, &selected);
        app.dialogs.return_focus_to(new_group.id);
    }
    let search = list_search::field(ui, list_search::List::Groups);
    let groups: Vec<(u64, char, String, bool, [u8; 3])> = app
        .engine
        .session()
        .groups
        .iter()
        .filter(|g| shown_in(display, g) && search.holds(&g.name))
        .map(|g| (g.id.0, g.letter, g.name.clone(), g.active, g.color))
        .collect();
    let groups_area = with_pending_offset(egui::ScrollArea::vertical().id_salt("groups_scroll"), ui, "groups_scroll");
    let out = groups_area.auto_shrink([false, false]).scroll_bar_visibility(hidden).show(ui, |ui| {
        // <ALL> is no group a search could find.
        if !search.on() {
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::hover());
            ui.painter().text(
                pos2(r.min.x + 30.0, r.center().y),
                Align2::LEFT_CENTER,
                crate::localization::text("<ALL>"),
                regular(11.5).clone(),
                t.text,
            );
            let all = ui.interact(r, ui.scope_id().with("group_all"), Sense::click());
            all.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, crate::localization::text("<ALL>")));
            if search.enter {
                all.request_focus();
                all.scroll_to_me(None);
            }
            show_focus(ui.painter(), r, &all);
            if all.double_clicked() {
                let _ = app.run("edit.select_all", json!({}));
            }
            crate::widgets::context_menu(&all, app.dialogs.open.is_none(), |ui| {
                if ui.action(crate::localization::text("New Group…")).clicked() {
                    let _ = app.dialogs.open_for_command(&app.engine, "track.group");
                    app.dialogs.return_focus_to(all.id);
                    ui.close();
                }
            });
        }
        search.report(ui, groups.len());
        let mut first = true;
        for (id, letter, name, active, color) in groups {
            let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 17.0), Sense::click());
            let first = std::mem::take(&mut first);
            if first && search.on() && (search.enter || search.pick) {
                resp.scroll_to_me(None);
                if search.enter {
                    resp.request_focus();
                }
            }
            // An active group's row is highlighted the way a selected track's row is; a click
            // (or Space or Enter on the focused row) suspends the group and clears it, and the
            // next one turns it back on. The row's check box state says the same to screen readers.
            if active {
                ui.painter().rect_filled(r, 0.0, t.row_selected);
            }
            let text = if active { t.on_row(t.text, 4.5) } else { t.text };
            // The focus ring is drawn in the text colour: the accent is too close to the highlight.
            if resp.has_focus() {
                ui.painter().rect_stroke(r, 2.0, Stroke::new(1.0, text), egui::StrokeKind::Inside);
            }
            resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, active, &name));
            // The letter and the colour square are two marks side by side. The square is filled
            // while the group is active and only outlined while it is not, so the state shows by
            // shape as well as by the letter's brightness.
            let swatch = Rect::from_center_size(pos2(r.min.x + 20.0, r.center().y), vec2(8.0, 8.0));
            if active {
                ui.painter().rect_filled(swatch, 1.0, rgb(color));
            } else {
                ui.painter().rect_stroke(swatch, 1.0, Stroke::new(1.0, rgb(color)), egui::StrokeKind::Inside);
            }
            ui.painter().text(
                pos2(r.min.x + 9.0, r.center().y),
                Align2::CENTER_CENTER,
                letter.to_string(),
                bold(10.0),
                if active { text } else { t.text_dim },
            );
            ui.painter().with_clip_rect(r).text(pos2(r.min.x + 30.0, r.center().y), Align2::LEFT_CENTER, &name, regular(11.5), text);
            // An Enter typed right behind Shift+F10 is for the menu, not the row. With the Color
            // Palette open on Groups a click picks the group to colour, and leaves it enabled.
            if resp.clicked()
                && !crate::widgets::context_menu_by_key(&resp)
                && !crate::panels::palette_retarget(app, crate::panels::PaletteTarget::Groups, id)
            {
                // A double click selects the group's tracks: its second click also takes back what the first did to a
                // suspended group.
                let resumes = resp.id.with("resumes");
                let resume = if resp.double_clicked() {
                    ui.data_mut(|d| d.remove_temp::<bool>(resumes)).unwrap_or(false)
                } else {
                    let now = app.engine.group_resumes(soundcraft_model::GroupId(id));
                    ui.data_mut(|d| d.insert_temp(resumes, now));
                    false
                };
                let _ = app.run("track.group_toggle", json!({"group": id, "resume": resume}));
            }
            let members: Vec<u64> =
                app.engine.session().groups.iter().find(|g| g.id.0 == id).map(|g| g.members.iter().map(|m| m.0).collect()).unwrap_or_default();
            if resp.double_clicked() || (first && search.pick) {
                let _ = app.run("edit.select", json!({"tracks": members, "exact": true}));
            }
            crate::widgets::context_menu(&resp, app.dialogs.open.is_none(), |ui| {
                if ui.action(crate::localization::text("Select Tracks in Group")).clicked() {
                    let _ = app.run("edit.select", json!({"tracks": members, "exact": true}));
                    ui.close();
                }
                if ui.action(crate::localization::text(if active { "Disable" } else { "Enable" })).clicked() {
                    let _ = app.run("track.group_toggle", json!({"group": id}));
                    ui.close();
                }
                if ui.action(crate::localization::text("Modify Group…")).clicked() {
                    if app.dialogs.open_modify_group(&app.engine, soundcraft_model::GroupId(id)) {
                        app.dialogs.return_focus_to(resp.id);
                    }
                    ui.close();
                }
                group_menu_actions(app, ui, id, &members, resp.id);
                if ui.action(crate::localization::text("Delete Group")).clicked() {
                    let _ = app.run("track.ungroup", json!({"group": id}));
                    ui.close();
                }
            });
        }
    });
    gutter_scroll(ui, gutter, &out);
}

/// Whether the Groups list shows `g` under the Display choice `display` (all, edit or mix).
fn shown_in(display: &str, g: &soundcraft_model::Group) -> bool {
    display == "all" || if display == "edit" { g.edit } else { g.mix }
}

/// The Groups list's own menu, for actions on no one group. An action that would change nothing is disabled.
fn groups_menu(app: &mut SoundApp, ui: &mut Ui, display: &str, button: egui::Id) {
    use crate::localization::text;
    let run_item = |app: &mut SoundApp, ui: &mut Ui, label: &'static str, id: &str| {
        let on = soundcraft_engine::cmd::find_command(id).is_some_and(|c| (c.enabled)(&app.engine).is_ok());
        if ui.add_enabled(on, crate::controls::Action::new(text(label))).clicked() {
            let _ = app.run(id, json!({}));
            ui.close();
        }
    };
    let has_tracks = !app.engine.session().tracks.is_empty();
    if ui.add_enabled(has_tracks, crate::controls::Action::new(text("New Group…"))).clicked() {
        let selected = app.engine.session().edit.selected_tracks.clone();
        app.dialogs.open_group(&app.engine, &selected);
        app.dialogs.return_focus_to(button);
        ui.close();
    }
    let groups: Vec<(soundcraft_model::GroupId, String)> =
        app.engine.session().groups.iter().map(|g| (g.id, format!("{} {}", g.letter, g.name))).collect();
    ui.add_enabled_ui(!groups.is_empty(), |ui| {
        ui.menu_button(text("Modify Group"), |ui| {
            for (id, name) in groups {
                if ui.action(name).clicked() {
                    if app.dialogs.open_modify_group(&app.engine, id) {
                        app.dialogs.return_focus_to(button);
                    }
                    ui.close();
                }
            }
        });
    });
    let id = "track.groups_delete_active";
    let on = soundcraft_engine::cmd::find_command(id).is_some_and(|c| (c.enabled)(&app.engine).is_ok());
    if ui.add_enabled(on, crate::controls::Action::new(text("Delete Active Groups"))).clicked() {
        // The command deletes every active group, so say how many went and how many of them the list was not showing.
        let unseen = app.engine.session().groups.iter().filter(|g| g.active && !shown_in(display, g)).count();
        if let Ok(done) = app.run(id, json!({})) {
            let n = done["deleted"].as_u64().unwrap_or(0);
            let message = match (n, unseen) {
                (0, _) => None,
                (1, 0) => Some(crate::localized_format!("Deleted 1 active group")),
                (_, 0) => Some(crate::localized_format!("Deleted {n} active groups", n = n)),
                (1, _) => Some(crate::localized_format!("Deleted 1 active group, which this list was not showing")),
                (_, _) => {
                    Some(crate::localized_format!("Deleted {n} active groups, {unseen} of them not shown in this list", n = n, unseen = unseen))
                }
            };
            if let Some(message) = message {
                app.ui.say(message);
            }
        }
        ui.close();
    }
    ui.rule();
    ui.menu_button(text("Display"), |ui| {
        for (show, label) in [("all", "All Groups"), ("edit", "Edit Groups"), ("mix", "Mix Groups")] {
            if crate::widgets::radio(ui, display == show, text(label)).clicked() {
                let _ = app.run("view.groups_display", json!({"show": show}));
                ui.close();
            }
        }
    });
    run_item(app, ui, "Restore Previously Shown Tracks", "track.restore_shown");
}

/// A group's right-click actions beyond select, enable, modify and delete: each runs an engine
/// command, and is disabled when it would change nothing (Show Only also when it would show none
/// of the group's tracks).
fn group_menu_actions(app: &mut SoundApp, ui: &mut Ui, id: u64, members: &[u64], row: egui::Id) {
    let s = app.engine.session();
    let free_letter = (b'a'..=b'z').any(|c| !s.groups.iter().any(|g| g.letter == char::from(c)));
    let member_tracks: Vec<(u64, String)> = s.tracks.iter().filter(|t| members.contains(&t.id.0)).map(|t| (t.id.0, t.name.clone())).collect();
    let all_hidden = s.tracks.iter().filter(|t| members.contains(&t.id.0)).all(|t| t.hidden);
    let show_only = soundcraft_engine::cmd::group_show_only_available(s, soundcraft_model::GroupId(id));
    // With every track shown, it can still have an earlier view to forget.
    let any_hidden =
        s.tracks.iter().any(|t| t.hidden) || soundcraft_engine::find_command("track.restore_shown").is_some_and(|c| (c.enabled)(&app.engine).is_ok());
    if ui.add_enabled(free_letter, crate::controls::Action::new(crate::localization::text("Duplicate…"))).clicked() {
        // The dialog comes up filled in from this group; the copy is made only on its OK.
        if app.dialogs.open_duplicate_group(&app.engine, soundcraft_model::GroupId(id)) {
            app.dialogs.return_focus_to(row);
        }
        ui.close();
    }
    ui.rule();
    if ui.add_enabled(!all_hidden, crate::controls::Action::new(crate::localization::text("Hide Tracks in Group"))).clicked() {
        let _ = app.run("track.group_hide", json!({"group": id}));
        ui.close();
    }
    if ui.add_enabled(show_only, crate::controls::Action::new(crate::localization::text("Show Only Tracks in Group"))).clicked() {
        let _ = app.run("track.group_show_only", json!({"group": id}));
        ui.close();
    }
    if ui.add_enabled(any_hidden, crate::controls::Action::new(crate::localization::text("Show All Tracks"))).clicked() {
        let _ = app.run("track.show_all", json!({}));
        ui.close();
    }
    ui.add_enabled_ui(!member_tracks.is_empty(), |ui| {
        ui.menu_button(crate::localization::text("Tracks"), |ui| {
            for (track, name) in &member_tracks {
                // A hidden track, or one in a closed folder, is shown first, so there is a row to scroll to.
                if ui.action(name.as_str()).clicked() {
                    let _ = app.run("view.scroll_into_view", json!({"track": track, "reveal": true}));
                    ui.close();
                }
            }
        });
    });
    ui.rule();
}
