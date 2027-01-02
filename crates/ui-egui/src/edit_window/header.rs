use crate::controls::EditorUi as _;
use egui::emath::GuiRounding as _;

use super::layout::{HEADER_W, METER_W, meter_channels, meter_width};
use super::tracks::{
    FOLDER_TAB_LIGHTEN, click_track, height_menu, height_targets, in_edit_window, legacy_name_inset, own_head, strip_rect, track_context_menu,
    view_label, view_menu,
};
use super::{
    Align2, Color32, Pos2, Rect, Sense, Shape, SoundApp, Stroke, StrokeKind, Tokens, Track, TrackHeight, TrackId, TrackKind, Ui, bold, groove, json,
    level_pos, meter_pos, pos2, raised_key, regular, rgb, shade, vec2,
};
use crate::mix_window::{ListPlace, insert_list};
use crate::widgets::{key_segment, segments_rim, show_focus};

/// Draw one track header: resize edge, selection and context menu, options control, automation-lane toggle,
/// a folder's open/close button, name and the remaining track controls.
pub(super) fn track_header(app: &mut SoundApp, ui: &mut Ui, track: &Track, head: Rect, selected: bool, head_bg: Color32, omitted_rows: usize) {
    let id = track.id;
    // Click on header background selects the track. Tab passes it: the name plate does the same from the keyboard.
    let bg = ui.interact(head, ui.scope_id().with(("hdr", id.0)), Sense::CLICK);
    if bg.clicked() {
        click_track(app, id, ui.input(|i| i.modifiers), in_edit_window);
    }
    // What its menu opens gives the focus back to the name plate, because the background can't take it.
    let name = ui.scope_id().with(("name", id.0));
    bg.context_menu(|ui| track_context_menu(app, ui, id, name));
    // A nested track's strip and controls sit right of its folder lines; the background above and the resize edge span both.
    let row_head = head;
    let folder_spacing = app.ui.theme_adjustments.folder_indentation_and_spacing;
    let head = own_head(app.engine.session(), track, head, folder_spacing);
    let strip = strip_rect(app.engine.session(), track, row_head, folder_spacing);
    color_strip(app, ui, id, strip);
    resize_edge(app, ui, track, row_head);
    strip_buttons(app, ui, track, strip);
    let cells = header_cells(track, head, omitted_rows, strip.min.x - head.min.x);
    name_plate(app, ui, track, head, &cells, selected, head_bg);
    // A folder holds no clips, so it has no playlists to pick; leaving the menu off also keeps the
    // cut corner right of its tab in view.
    if !track.is_folder() && cells.playlists {
        playlist_menu(app, ui, track, head, head_bg);
    }
    toggle_keys(app, ui, track, &cells);
    // Tab goes through the controls in the order they are drawn here: as they sit, row by row.
    if cells.rows == HeaderRows::Three {
        timebase_key(app, ui, track, &cells);
        freeze_key(app, ui, track, &cells);
        view_selector(app, ui, track, &cells);
        voice_row(app, ui, track, &cells);
    } else {
        view_selector(app, ui, track, &cells);
        freeze_key(app, ui, track, &cells);
        voice_row(app, ui, track, &cells);
        timebase_key(app, ui, track, &cells);
    }
    field(app, ui, track, &cells);
    // A basic folder has no audio path yet, so no level to meter.
    if track.kind == TrackKind::BasicFolder {
        return;
    }
    let md = app.meters.get(&id).copied().unwrap_or_default();
    let channels = meter_channels(app.engine.session(), track);
    // Every track's meter starts where a stereo meter would; wider ones run on into the space the
    // header widened by (`track_header_width`).
    let x = head.min.x + HEADER_W - METER_W;
    let meter = Rect::from_min_max(pos2(x, head.min.y + 1.0), pos2(x + meter_width(channels), head.max.y - 1.5));
    header_meter(ui, meter, &md, channels);
    if crate::widgets::clip_light(ui, meter, ui.scope_id().with(("clip_light", id.0)), md.clip, &track.name) {
        let _ = app.run("track.clear_clip_indicators", json!({}));
    }
    // Last, so a slot inside the header takes a drop on it first.
    crate::plugin_browser::drop_target(app, ui, &bg, crate::plugin_browser::DropTarget::Track(id));
}

/// How many rows a header has room for. Short tracks keep the most used controls and fold them together.
#[derive(Clone, Copy, PartialEq)]
enum HeaderRows {
    /// The name with the record, input, solo and mute keys beside it.
    One,
    /// The name, then the keys joined in a strip with the view and automation mode beside them.
    Two,
    /// The name, the keys, then one row of small controls.
    Three,
    /// Every control at its full size.
    Full,
}

impl HeaderRows {
    fn of(height: f32) -> Self {
        // Screen coordinates can measure slightly short during fractional scrolling.
        match height + 0.5 {
            h if h < 37.0 => Self::One,
            h if h < 58.0 => Self::Two,
            h if h < 88.0 => Self::Three,
            _ => Self::Full,
        }
    }
}

/// Where a header's controls sit at its height; `None` for one the track doesn't have or has no room for.
struct HeaderCells {
    rows: HeaderRows,
    name_y: f32,
    /// Where the name ends, from the header's left edge.
    name_end: f32,
    /// Folder preview rows that did not fit, counted beside the name.
    omitted_rows: usize,
    playlists: bool,
    /// Record, input, solo and mute.
    keys: [Option<Rect>; 4],
    view: Option<Rect>,
    freeze: Option<Rect>,
    voice: Option<Rect>,
    automation: Option<Rect>,
    timebase: Option<Rect>,
    field: Option<Rect>,
}

impl HeaderCells {
    /// Whether the view and automation mode share a row, too narrow for a menu arrow.
    fn small_selectors(&self, track: &Track) -> bool {
        match self.rows {
            HeaderRows::Two => true,
            HeaderRows::Three => track.kind != TrackKind::Master,
            HeaderRows::One | HeaderRows::Full => false,
        }
    }
}

/// A view or automation mode key narrower than this shows a short form of the longer names.
const SHORT_LABEL_W: f32 = 36.0;

/// The width of one segment where the four keys are joined into one button, inside its 1-point rim.
const JOINED_KEY_W: f32 = 11.0;

fn header_cells(track: &Track, head: Rect, omitted_rows: usize, strip_inset: f32) -> HeaderCells {
    let h = head.height();
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(head.min.x + x, head.min.y + y), vec2(w, h));
    let rows = HeaderRows::of(h);
    let (left, right) = (17.0 + strip_inset, 122.0);
    let is_master = track.kind == TrackKind::Master;
    // A basic folder has no audio path yet, so it has nothing to solo or mute and no view or mode to pick.
    let mixes = track.kind != TrackKind::BasicFolder;
    let records = track.kind.has_playlist();
    let has_key = [records, records, mixes, mixes].map(|has| has && !is_master);
    let keys = |cell: &dyn Fn(f32) -> Rect| std::array::from_fn(|i| has_key[i].then(|| cell(i as f32)));
    let big_keys = |i: f32| at(23.0 + i * 26.0, 20.0, 16.0, 16.0);
    let freezes = mixes && !is_master && soundcraft_mix::can_freeze(track);
    let has_field = matches!(track.kind, TrackKind::Audio | TrackKind::Instrument);
    let mut cells = HeaderCells {
        rows,
        name_y: 1.5,
        name_end: 113.0,
        omitted_rows,
        playlists: true,
        keys: [None; 4],
        view: None,
        freeze: None,
        voice: None,
        automation: None,
        timebase: None,
        field: None,
    };
    // Shares `x`..`right` between the view and the automation mode.
    let view_and_mode = |x: f32, right: f32, y: f32| {
        let split = x + ((right - x - 1.0) * 0.54).round();
        (at(x, y, split - x, 17.0), at(split + 1.0, y, right - split - 1.0, 17.0))
    };
    match rows {
        HeaderRows::One => {
            let start = right - 1.0 - 4.0 * JOINED_KEY_W;
            cells.name_y = ((h - 15.0) * 0.5).round();
            cells.keys = keys(&|i| at(start + i * JOINED_KEY_W, ((h - 13.0) * 0.5).round(), JOINED_KEY_W, 13.0));
            if let Some(first) = has_key.iter().position(|has| *has) {
                // The keys take the playlist button's place.
                cells.playlists = false;
                cells.name_end = start + first as f32 * JOINED_KEY_W - 3.0;
            }
        }
        HeaderRows::Two => {
            cells.keys = keys(&|i| at(left + 1.0 + i * JOINED_KEY_W, 22.0, JOINED_KEY_W, 13.0));
            if mixes {
                let x = if is_master { left } else { left + 4.0 * JOINED_KEY_W + 3.0 };
                let (view, automation) = view_and_mode(x, right, 20.0);
                (cells.view, cells.automation) = (Some(view), Some(automation));
            }
        }
        HeaderRows::Three if is_master => {
            cells.view = Some(at(left, 20.0, right - left, 17.0));
            cells.automation = Some(at(left, 39.0, right - left, 17.0));
        }
        HeaderRows::Three => {
            cells.keys = keys(&big_keys);
            let (mut x, mut end) = (left, right);
            for (has, cell) in [(records, &mut cells.timebase), (freezes, &mut cells.freeze)] {
                if has {
                    *cell = Some(at(x, 39.0, 13.0, 17.0));
                    x += 14.0;
                }
            }
            if has_field {
                end -= 18.0;
                cells.field = Some(at(end + 1.0, 39.0, 17.0, 17.0));
            }
            if mixes {
                let (view, automation) = view_and_mode(x, end, 39.0);
                (cells.view, cells.automation) = (Some(view), Some(automation));
            }
        }
        HeaderRows::Full => {
            cells.keys = keys(&big_keys);
            if is_master {
                cells.view = Some(at(left, 20.0, right - left, 17.0));
                cells.automation = Some(at(left, 39.0, right - left, 17.0));
            } else if mixes {
                cells.view = Some(at(left, 39.0, right - left, 17.0));
                cells.freeze = freezes.then(|| at(left, 57.0, 13.0, 17.0));
                cells.voice =
                    (!matches!(track.kind, TrackKind::Vca | TrackKind::Folder)).then(|| at(31.0 + strip_inset, 57.0, 31.0 - strip_inset, 17.0));
                cells.automation = Some(at(63.0, 57.0, 59.0, 17.0));
            }
            if h >= 94.0 {
                cells.timebase = records.then(|| at(left, 75.0, 13.0, 17.0));
                cells.field = has_field.then(|| at(30.0 + strip_inset, 75.0, 92.0 - strip_inset, 17.0));
            }
        }
    }
    cells
}

/// The colour strip: a click selects the track as the header does, a double click opens the Color
/// Palette for the selected tracks. A plain click on a track that is already selected keeps the
/// selection, so double-clicking one of several selected tracks colours them all. Registered after
/// the header background, so it sits on top of it, and before the strip's own buttons and the
/// resize edge, which stay on top of it.
fn color_strip(app: &mut SoundApp, ui: &mut Ui, id: TrackId, strip: Rect) {
    let resp = ui.interact(strip, ui.scope_id().with(("color_strip", id.0)), Sense::CLICK);
    let mods = ui.input(|i| i.modifiers);
    let selected = app.engine.session().edit.selected_tracks.contains(&id);
    if resp.double_clicked() {
        // A Cmd click toggles, so a Cmd double click's first click deselected the track: add it back.
        if !selected {
            click_track(app, id, mods, in_edit_window);
        }
        app.ui.show_color_palette = true;
    } else if resp.clicked() && !(selected && mods.is_none()) {
        click_track(app, id, mods, in_edit_window);
    }
    // As with the background, the focus goes back to the name plate.
    let name = ui.scope_id().with(("name", id.0));
    resp.context_menu(|ui| track_context_menu(app, ui, id, name));
}

/// Drag the bottom edge of the header to resize the track (snaps to the height presets).
fn resize_edge(app: &mut SoundApp, ui: &mut Ui, track: &Track, head: Rect) {
    let id = track.id;
    let edge = Rect::from_min_max(pos2(head.min.x, head.max.y - 4.0), pos2(head.max.x, head.max.y + 2.0));
    let eresp = ui.interact(edge, ui.scope_id().with(("hedge", id.0)), Sense::DRAG);
    if eresp.hovered() || eresp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if eresp.drag_started() {
        ui.data_mut(|d| d.insert_temp(eresp.id, app.engine.shown_height(track)));
    }
    if eresp.dragged()
        && let Some(p) = ui.ctx().pointer_latest_pos()
        && let Some(origin) = ui.input(|i| i.pointer.press_origin()).filter(|o| o.y != p.y)
    {
        let start = ui.data(|d| d.get_temp::<TrackHeight>(eresp.id)).unwrap_or_else(|| app.engine.shown_height(track));
        let want = start.points() + p.y - origin.y;
        let m = ui.input(|i| i.modifiers);
        let best = if m.command {
            TrackHeight::from_points(want)
        } else {
            TrackHeight::ALL.into_iter().min_by_key(|h| ((h.points() - want).abs() * 10.0) as i64).unwrap_or(start)
        };
        let s = app.engine.session();
        let tracks = height_targets(s, m, &[id]);
        if tracks.iter().any(|t| s.track(TrackId(*t)).is_some_and(|tr| app.engine.shown_height(tr) != best)) {
            let _ = app.engine.execute_merged("track.height", &json!({"tracks": tracks, "height": best.points()}), &format!("track_height:{}", id.0));
            ui.ctx().request_repaint();
        }
    }
}

/// The strip's round options button, the track height button and the automation-lane toggle.
fn strip_buttons(app: &mut SoundApp, ui: &mut Ui, track: &Track, strip_r: Rect) {
    let id = track.id;
    let h = strip_r.height();
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(strip_r.min.x + x, strip_r.min.y + y), vec2(w, h));
    let strip = rgb(track.color);
    let ink = shade(strip, -0.8);
    let round = at(2.0, 2.0, 10.0, 10.0);
    let rresp = ui.interact(round, ui.scope_id().with(("options", id.0)), Sense::click());
    ui.painter().circle_filled(round.center(), 5.0, shade(strip, if rresp.hovered() { 0.6 } else { 0.45 }));
    // Every track's round button, a folder's too, opens the track options; a folder opens and
    // closes with the folder button beside its name.
    arrow(ui.painter(), round.center(), true, ink);
    let options = crate::localization::text("Track options");
    let name = crate::localized_format!("{} for {}", options, track.name);
    rresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &name));
    if rresp.has_focus() {
        ui.painter().circle_stroke(round.center(), 6.0, Stroke::new(1.5, focus_ring_on(&[strip], &Tokens::current())));
    }
    // It opens a menu, and reports whether the menu is open: the popup closes itself on Escape,
    // an outside click or a choice, and the next frame reads it shut.
    let rresp = rresp.on_hover_text(options);
    let opener = rresp.id;
    let open = egui::Popup::menu(&rresp).show(|ui| track_context_menu(app, ui, id, opener)).is_some();
    rresp.ctx.accesskit_node_builder(rresp.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
    if h >= 40.0 {
        let hr = at(3.0, 15.0, 9.0, 9.0);
        let hresp = ui.interact(hr, ui.scope_id().with(("height", id.0)), Sense::click());
        let name = crate::localized_format!("Track height for {name}", name = track.name);
        hresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &name));
        ui.painter().rect_filled(hr, 1.5, shade(strip, if hresp.hovered() { 0.6 } else { 0.45 }));
        let (c, stroke) = (hr.center(), Stroke::new(1.0, ink));
        let (top, bottom) = (hr.min.y + 1.5, hr.max.y - 1.5);
        ui.painter().line_segment([pos2(c.x, top), pos2(c.x, bottom)], stroke);
        for (tip, back) in [(top, top + 2.0), (bottom, bottom - 2.0)] {
            ui.painter().line_segment([pos2(c.x - 2.0, back), pos2(c.x, tip)], stroke);
            ui.painter().line_segment([pos2(c.x + 2.0, back), pos2(c.x, tip)], stroke);
        }
        if hresp.has_focus() {
            ui.painter().rect_stroke(hr.expand(1.0), 2.0, Stroke::new(1.5, focus_ring_on(&[strip], &Tokens::current())), StrokeKind::Inside);
        }
        let hresp = hresp.on_hover_text(crate::localization::text("Track height"));
        let open = egui::Popup::menu(&hresp)
            .show(|ui| {
                let selected = app.engine.session().edit.selected_tracks.clone();
                height_menu(app, ui, id, &selected);
            })
            .is_some();
        hresp.ctx.accesskit_node_builder(hresp.id, |node| {
            node.set_has_popup(egui::accesskit::HasPopup::Menu);
            node.set_expanded(open);
        });
    }
    if h >= 40.0 && track.kind.has_playlist() {
        let ar = at(3.0, h - 12.0, 9.0, 9.0);
        let aresp = ui.interact(ar, ui.scope_id().with(("auto_lane", id.0)), Sense::click());
        let showing = super::automation::lane_automation(track).is_some();
        ui.painter().rect_filled(ar, 1.5, shade(strip, if aresp.hovered() || showing { 0.6 } else { 0.45 }));
        let (a, b) = (ar.min + vec2(2.5, 2.5), ar.max - vec2(2.5, 2.5));
        ui.painter().line_segment([a, b], Stroke::new(1.0, ink));
        ui.painter().circle_filled(a, 1.3, ink);
        ui.painter().circle_filled(b, 1.3, ink);
        if aresp.has_focus() {
            crate::widgets::focus_ring(ui.painter(), ar);
        }
        if aresp.on_hover_text(crate::localization::text(if showing { "Hide automation" } else { "Show volume automation" })).clicked() {
            let view = if !showing {
                "volume"
            } else if track.kind.is_midi() {
                "notes"
            } else {
                "waveform"
            };
            let _ = app.run("track.view", json!({"track": id.0, "view": view}));
        }
    }
}

/// Reserve passive overflow paint inside the name plate, without taking time-mapped space.
/// `reserved` is the text width the plate spends beside the name: its padding and the track number.
fn paint_folder_overflow(ui: &Ui, name: Rect, head: Rect, omitted_rows: usize, reserved: f32) -> Rect {
    if omitted_rows == 0 {
        return name;
    }
    let t = Tokens::current();
    let painter = ui.painter().with_clip_rect(head);
    let count = painter.layout_no_wrap(format!("+{omitted_rows}"), regular(9.0), t.counter_text);
    let Some(badge) = folder_overflow_badge(name, painter.clip_rect(), count.size() + vec2(4.0, 0.0), reserved) else {
        return name;
    };
    painter.rect_filled(badge, 2.0, t.counter_bg);
    painter.galley(badge.center() - count.size() * 0.5, count, t.counter_text);
    Rect::from_min_max(name.min, pos2(badge.left() - 2.0, name.bottom()))
}

fn folder_overflow_badge(name: Rect, visible: Rect, size: egui::Vec2, reserved: f32) -> Option<Rect> {
    let center = name.right_center() - vec2(size.x * 0.5 + 2.0, 0.0);
    let badge = Rect::from_center_size(center, size);
    // Keep the name's space if the badge cannot fit. The passive preview
    // still describes the omitted rows.
    (badge.left() - 2.0 - name.left() - reserved >= 12.0 && name.intersect(visible).contains_rect(badge)).then_some(badge)
}

#[cfg(test)]
#[test]
fn folder_overflow_badge_needs_visible_room_beside_the_name() {
    let visible = Rect::from_min_size(Pos2::ZERO, vec2(113.0, 16.0));
    let name = Rect::from_min_size(pos2(16.0, 1.5), vec2(97.0, 15.0));
    let size = vec2(20.0, 12.0);
    let badge = folder_overflow_badge(name, visible, size, 3.0).unwrap();
    assert!(name.intersect(visible).contains_rect(badge));

    let narrow = Rect::from_min_size(name.min, vec2(30.0, name.height()));
    assert!(folder_overflow_badge(narrow, visible, size, 3.0).is_none());
    // The padding and track number come out of the text left of the badge before the name does.
    let spare = badge.left() - 2.0 - name.left() - 12.0;
    assert!(folder_overflow_badge(name, visible, size, spare).is_some());
    assert!(folder_overflow_badge(name, visible, size, spare + 1.0).is_none());
    let clipped = Rect::from_min_max(visible.min, pos2(badge.center().x, visible.bottom()));
    assert!(folder_overflow_badge(name, clipped, size, 3.0).is_none());
}

/// The track name, highlighted when selected, with click, rename and drag-to-reorder.
fn name_plate(app: &mut SoundApp, ui: &mut Ui, track: &Track, head: Rect, cells: &HeaderCells, selected: bool, head_bg: Color32) {
    let t = Tokens::current();
    let id = track.id;
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(head.min.x + x, head.min.y + y), vec2(w, h));
    // A folder's name starts after its folder button.
    let button = if track.is_folder() { FOLDER_BUTTON_W } else { 0.0 };
    let indent = if app.ui.theme_adjustments.folder_indentation_and_spacing {
        0.0
    } else {
        // The short header shares this row with #4455's keys; leave a usable name plate beside them.
        legacy_name_inset(app.engine.session(), track).min(cells.name_end - 16.0 - button - 14.0)
    };
    let left = 16.0 + indent;
    if track.is_folder() {
        folder_button(app, ui, track, at(left, cells.name_y, FOLDER_BUTTON_W - 1.0, 15.0), head_bg);
    }
    let name_r = at(left + button, cells.name_y, cells.name_end - left - button, 15.0);
    // A folder's name sits on its tab instead of a bar.
    let bar = !track.is_folder() && t.name_bar != head_bg;
    if bar {
        ui.painter().rect_filled(name_r, 0.0, t.name_bar);
    }
    if selected {
        ui.painter().rect(name_r, 0.0, t.name_field_sel, Stroke::new(1.0, t.border), StrokeKind::Inside);
    }
    let number = if app.engine.session().edit.flag("edit_view.track_number") {
        let n = app.engine.session().track_index(id).map_or(0, |i| i + 1);
        format!("{n}  ")
    } else {
        String::new()
    };
    // A folder's name sits on its lighter tab, so it takes the full text ink to keep its contrast.
    let name_color = if selected {
        t.name_sel_text
    } else if bar {
        t.name_bar_text
    } else if track.is_folder() {
        t.text
    } else {
        t.text.lerp_to_gamma(t.text_dim, 0.2)
    };
    // An inactive track's name is dimmed.
    let name_color = match (selected, track.inactive) {
        (true, true) => t.name_sel_inactive(),
        (false, true) if bar => t.name_bar_text.lerp_to_gamma(t.name_bar, 0.35),
        (false, true) => t.text_dim,
        _ => name_color,
    };
    let name_color = if !selected && !bar && app.surface_brightness().tcp != 0 {
        let background = if track.is_folder() { shade(head_bg, FOLDER_TAB_LIGHTEN) } else { head_bg };
        crate::waveform_appearance::ensure_contrast(name_color, background)
    } else {
        name_color
    };
    // Measures the number and fits the name to the plate; the italic galley below is laid out at this size.
    let font = bold(12.5);
    let number_w = if number.is_empty() { 0.0 } else { ui.painter().layout_no_wrap(number.clone(), font.clone(), name_color).size().x };
    let reserved = 3.0 + number_w;
    let text_r = paint_folder_overflow(ui, name_r, head, cells.omitted_rows, reserved);
    let fitted = crate::name_fit::fit_to(ui.painter(), &track.name, &font, text_r.width() - reserved);
    let shown_name = format!("{number}{fitted}");
    let galley = crate::widgets::track_name_galley(ui.painter(), &shown_name, 12.5, name_color, track.inactive);
    ui.painter().with_clip_rect(text_r).galley(Align2::CENTER_CENTER.anchor_size(text_r.center(), galley.size()).min, galley, name_color);
    let mut nresp = ui.interact(name_r, ui.scope_id().with(("name", id.0)), Sense::click_and_drag());
    nresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), crate::localized_format!("{} track name", track.name)));
    show_focus(ui.painter(), name_r, &nresp);
    if fitted != track.name {
        nresp = nresp.on_hover_text(&track.name);
    }
    // A folder's name plate says what its tab shape shows, so a screen reader hears it is a folder.
    if track.is_folder() {
        let label = crate::localized_format!("{name}, folder track", name = format!("{number}{}", track.name));
        nresp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), &label));
    }
    if nresp.double_clicked() {
        app.dialogs.open_rename_track(id, &track.name);
    } else if nresp.clicked() {
        click_track(app, id, ui.input(|i| i.modifiers), in_edit_window);
    }
    nresp.context_menu(|ui| track_context_menu(app, ui, id, nresp.id));
    crate::track_reorder::begin(app, &nresp, id, crate::track_reorder::View::Edit);
}

/// The playlist menu button beside the name.
fn playlist_menu(app: &mut SoundApp, ui: &mut Ui, track: &Track, head: Rect, head_bg: Color32) {
    let t = Tokens::current();
    let id = track.id;
    let at = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(pos2(head.min.x + x, head.min.y + y), vec2(w, h));
    let pl_r = at(114.0, 1.0, 11.0, 14.5);
    let presp = ui.interact(pl_r, ui.scope_id().with(("pl", id.0)), Sense::click());
    // Lighter than the header where the arrow on it is dark.
    let [rest, hovered] = if crate::theme::is_light() { [0.3, 0.45] } else { [-0.35, -0.2] };
    ui.painter().rect_filled(pl_r, 1.5, shade(head_bg, if presp.hovered() { hovered } else { rest }));
    arrow(ui.painter(), pos2(pl_r.center().x, pl_r.min.y + 5.75), true, t.text);
    show_focus(ui.painter(), pl_r, &presp);
    egui::Popup::menu(&presp.on_hover_text(crate::localization::text("Playlists"))).show(|ui| playlist_items(app, ui, track));
}

/// The items of the Playlists menu, also in the track options, where the shortest tracks have them.
pub(super) fn playlist_items(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    let id = track.id;
    // Greyed out while a pass makes them wait for the take, as in the Track menu.
    let free = |app: &SoundApp, cmd: &str| !app.engine.blocked_while_recording(cmd);
    if ui.add_enabled(free(app, "track.playlist_new"), crate::controls::Action::new(crate::localization::text("New..."))).clicked() {
        let _ = app.run("track.playlist_new", json!({"track": id.0}));
    }
    if ui.add_enabled(free(app, "track.playlist_duplicate"), crate::controls::Action::new(crate::localization::text("Duplicate..."))).clicked() {
        let _ = app.run("track.playlist_duplicate", json!({"track": id.0}));
    }
    if ui.action(crate::localization::text("Delete Unused...")).clicked() && !app.dialogs.open_delete_playlists(&app.engine, &[id]) {
        crate::dialogs::delete_playlists::say_none(app);
    }
    ui.rule();
    let select = free(app, "track.playlist_select");
    for (i, p) in track.playlists.iter().enumerate() {
        if ui.add_enabled(select, crate::controls::Action::choice(i == track.active_playlist, &p.name)).clicked() {
            let _ = app.run("track.playlist_select", json!({"track": id.0, "index": i}));
        }
    }
}

/// Record, input, solo and mute keys.
fn toggle_keys(app: &mut SoundApp, ui: &mut Ui, track: &Track, cells: &HeaderCells) {
    let id = track.id;
    let m = &track.mixer;
    let implied = soundcraft_mix::solo_shades(app.engine.session(), track);
    let record_safe = soundcraft_engine::record_safe::is_on(app.engine.session(), id);
    let keys = [
        (HeaderKey::Rec, m.record_arm, false, "mix.record_arm"),
        (HeaderKey::Input, m.input_monitor, false, "mix.input_monitor"),
        (HeaderKey::Solo, m.solo, false, "mix.solo"),
        (HeaderKey::Mute, m.mute, implied, "mix.mute"),
    ];
    // Without room for four keys they are segments of one button.
    let joined = matches!(cells.rows, HeaderRows::One | HeaderRows::Two).then(|| cells.keys.iter().flatten().copied().reduce(Rect::union)).flatten();
    if let Some(all) = joined {
        segments_rim(ui.painter(), all);
    }
    for ((key, lit, implied, cmd), cell) in keys.into_iter().zip(cells.keys) {
        let Some(cell) = cell else { continue };
        let ends = joined.map(|all| [cell.min.x <= all.min.x, cell.max.x >= all.max.x]);
        let safe = key == HeaderKey::Rec && record_safe;
        let look = match (lit, safe, implied) {
            (true, ..) => KeyLook::Lit,
            (_, true, _) => KeyLook::Safe,
            (.., true) => KeyLook::Implied,
            _ => KeyLook::Off,
        };
        let resp = header_toggle(ui, cell, track, key, look, ends, app.tcp_control_brightness());
        let video = track.kind == TrackKind::Video;
        let resp = match key {
            HeaderKey::Rec => resp.on_hover_text(crate::solo_mute::record_hint(video, safe)),
            HeaderKey::Input => resp.on_hover_text(crate::solo_mute::record_input_hint(video)),
            HeaderKey::Solo | HeaderKey::Mute => resp,
        };
        if key == HeaderKey::Solo && crate::solo_mute::shows_solo_safe(app.engine.session(), track) {
            crate::solo_mute::mark_solo_safe(ui, &resp, lit);
        }
        if key == HeaderKey::Solo {
            crate::solo_mute::solo_press(app, &resp);
        }
        if resp.clicked() {
            let mods = ui.input(|i| i.modifiers);
            match key {
                HeaderKey::Solo => crate::solo_mute::solo_click(app, id, mods),
                HeaderKey::Mute => crate::solo_mute::mute_click(app, id, mods),
                HeaderKey::Rec | HeaderKey::Input => crate::solo_mute::record_input_click(app, id, mods, cmd, lit),
            }
        }
    }
}

/// The track view selector.
fn view_selector(app: &mut SoundApp, ui: &mut Ui, track: &Track, cells: &HeaderCells) {
    let Some(r) = cells.view else { return };
    let ink = Tokens::current().text;
    let id = ui.scope_id().with(("view", track.id.0));
    let label = view_label(track, &track.view);
    let shown = crate::localization::text(&label);
    let name = crate::localized_format!("Track view for {}", track.name);
    let resp = if cells.small_selectors(track) {
        let short = match track.view.as_str() {
            "waveform" => crate::localization::text("wave"),
            "volume" if r.width() < SHORT_LABEL_W => crate::localization::text("vol"),
            _ => shown,
        };
        let (resp, fill) = header_selector_frame(ui, r, id, shown, false, &name, app.tcp_control_brightness());
        small_label(ui.painter(), r, short, tcp_ink(ink, fill, app.tcp_control_brightness()));
        resp.on_hover_text(shown)
    } else {
        header_selector(ui, r, id, shown, ink, true, &name, app.tcp_control_brightness())
    };
    egui::Popup::menu(&resp).show(|ui| view_menu(app, ui, track));
}

/// The freeze key.
fn freeze_key(app: &mut SoundApp, ui: &mut Ui, track: &Track, cells: &HeaderCells) {
    let Some(r) = cells.freeze else { return };
    let t = Tokens::current();
    let id = track.id;
    let resp = ui.interact(r, ui.scope_id().with(("freeze", id.0)), Sense::click());
    let name = crate::localized_format!("{} for {}", crate::localization::text("Freeze"), track.name);
    let frozen = soundcraft_mix::has_render(app.engine.session(), track);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), frozen, &name));
    // Lit like the selected tools in the toolbar.
    let brightness = if frozen { 0 } else { app.tcp_control_brightness() };
    let (faces, ink) = if frozen { ([shade(t.accent, 0.10), shade(t.accent, -0.12)], Color32::WHITE) } else { (t.slot_face, t.text) };
    let fill = tcp_face(ui, r, faces, resp.hovered(), brightness);
    let ink = tcp_ink(ink, fill, brightness);
    show_focus(ui.painter(), r, &resp);
    for a in [0.0f32, 60.0, 120.0] {
        let d = vec2(a.to_radians().sin(), a.to_radians().cos()) * 3.5;
        ui.painter().line_segment([r.center() - d, r.center() + d], Stroke::new(1.5, ink));
    }
    if resp.on_hover_text(crate::localization::text(if frozen { "Unfreeze" } else { "Freeze" })).clicked() {
        crate::freeze::start(app, json!({"tracks": [id.0]}));
    }
}

/// Voice and automation mode.
fn voice_row(app: &mut SoundApp, ui: &mut Ui, track: &Track, cells: &HeaderCells) {
    let t = Tokens::current();
    let id = track.id;
    if let Some(r) = cells.voice {
        let (voice, color) = if track.inactive { ("off", t.text_dim) } else { ("dyn", t.text) };
        let voice_name = crate::localized_format!("Voice for {}", track.name);
        let resp = header_selector(
            ui,
            r,
            ui.scope_id().with(("voice", id.0)),
            crate::localization::text(voice),
            color,
            false,
            &voice_name,
            app.tcp_control_brightness(),
        );
        egui::Popup::menu(&resp.on_hover_text(crate::localization::text("Voice: dyn plays the track, off makes it inactive"))).show(|ui| {
            for (label, inactive) in [("dyn", false), ("off", true)] {
                if ui.choice(track.inactive == inactive, crate::localization::text(label)).clicked() {
                    let _ = app.run("track.make_inactive", json!({"tracks": [id.0], "inactive": inactive}));
                }
            }
        });
    }
    if let Some(r) = cells.automation {
        let mode = track.mixer.automation_mode;
        let mode_name = crate::localized_format!("Automation mode for {}", track.name);
        let shown = crate::localization::text(mode.label());
        let small = cells.small_selectors(track);
        let brightness = app.tcp_control_brightness();
        let (mut resp, fill) = header_selector_frame(ui, r, ui.scope_id().with(("auto_mode", id.0)), shown, !small, &mode_name, brightness);
        let ink = tcp_ink(automation_ink(&t, mode, resp.hovered()), fill, brightness);
        // Too long for the key: a short form, with the whole name on hover and for screen readers.
        let short = match mode {
            soundcraft_model::AutomationMode::TouchLatch if track.kind != TrackKind::Master => Some(crate::localization::text("t/l")),
            soundcraft_model::AutomationMode::Touch if r.width() < SHORT_LABEL_W => Some(crate::localization::text("tch")),
            _ => None,
        };
        let label = short.unwrap_or(shown);
        if small {
            small_label(ui.painter(), r, label, ink);
        } else {
            header_selector_text(ui, r, label, ink, true);
        }
        if small || short.is_some() {
            resp = resp.on_hover_text(shown);
        }
        egui::Popup::menu(&resp).show(|ui| {
            for m in soundcraft_model::AutomationMode::ALL {
                if ui.choice(m == mode, crate::localization::text(m.label())).clicked() {
                    let _ = app.run("mix.automation_mode", json!({"track": id.0, "mode": m.label()}));
                }
            }
        });
    }
}

/// The timebase key.
fn timebase_key(app: &mut SoundApp, ui: &mut Ui, track: &Track, cells: &HeaderCells) {
    let Some(r) = cells.timebase else { return };
    let t = Tokens::current();
    let id = track.id;
    let resp = ui.interact(r, ui.scope_id().with(("timebase", id.0)), Sense::click());
    let brightness = app.tcp_control_brightness();
    let fill = tcp_face(ui, r, t.slot_face, resp.hovered(), brightness);
    let ink = tcp_ink(t.text, fill, brightness);
    show_focus(ui.painter(), r, &resp);
    let c = r.center();
    if track.ticks_timebase {
        let green = t.readouts.ticks;
        ui.painter().add(Shape::convex_polygon(
            vec![c + vec2(-3.0, 3.25), c + vec2(3.0, 3.25), c + vec2(1.0, -3.25), c + vec2(-1.0, -3.25)],
            green,
            Stroke::NONE,
        ));
        ui.painter().line_segment([c + vec2(0.0, 2.0), c + vec2(2.0, -3.0)], Stroke::new(1.0, ink));
    } else {
        ui.painter().circle_filled(c, 3.25, t.readouts.samples);
        ui.painter().line_segment([c, c + vec2(0.0, -3.25)], Stroke::new(1.0, t.slot_face[1]));
        ui.painter().line_segment([c, c + vec2(3.25, 0.0)], Stroke::new(1.0, t.slot_face[1]));
    }
    let tip = if track.ticks_timebase { "Timebase: ticks" } else { "Timebase: samples" };
    egui::Popup::menu(&resp.on_hover_text(tip)).show(|ui| timebase_items(app, ui, track));
}

/// The items of the Timebase menu, also in the track options, where the shorter tracks have them.
pub(super) fn timebase_items(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    for (label, ticks) in [("Samples", false), ("Ticks", true)] {
        if ui.choice(track.ticks_timebase == ticks, crate::localization::text(label)).clicked() {
            let _ = app.run("track.timebase", json!({"tracks": [track.id.0], "ticks": ticks}));
        }
    }
}

/// The instrument or elastic field.
fn field(app: &mut SoundApp, ui: &mut Ui, track: &Track, cells: &HeaderCells) {
    let t = Tokens::current();
    let id = track.id;
    if let Some(field) = cells.field {
        let small = cells.rows == HeaderRows::Three;
        let disabled = track.kind == TrackKind::Instrument && (track.inactive || !ui.is_enabled());
        let sense = if disabled { Sense::hover() } else { Sense::click() };
        let resp = ui.interact(field, ui.scope_id().with(("field", id.0)), sense);
        let brightness = if disabled { 0 } else { app.tcp_control_brightness() };
        let fill = tcp_face(ui, field, t.slot_face, !disabled && resp.hovered(), brightness);
        let ink = tcp_ink(t.text, fill, brightness);
        show_focus(ui.painter(), field, &resp);
        // The field takes the pointer from the header beneath it, so it takes a dropped plugin too: on an instrument
        // track's Instrument field as its instrument, elsewhere as a drop on the track. An inactive track takes none.
        let target = if track.kind == TrackKind::Instrument {
            crate::plugin_browser::DropTarget::Instrument(id)
        } else {
            crate::plugin_browser::DropTarget::Track(id)
        };
        if !track.inactive {
            crate::plugin_browser::drop_target(app, ui, &resp, target);
        }
        if track.kind == TrackKind::Instrument {
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, !disabled, crate::localized_format!("Instrument for {}", track.name)));
            let instrument = track.instrument.as_ref();
            let held = instrument.and_then(|i| crate::mix_window::held_name(&i.plugin));
            let shown = held.as_deref().or_else(|| instrument.map(crate::mix_window::shown_name));
            let name = shown.unwrap_or_else(|| crate::localization::text("no instrument"));
            let color = if disabled { t.text_dim } else { ink };
            if small {
                small_label(ui.painter(), field, name, color);
            } else {
                ui.painter().with_clip_rect(field).text(pos2(field.min.x + 5.0, field.center().y), Align2::LEFT_CENTER, name, bold(10.0), color);
            }
            if disabled {
                egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(&resp));
                return;
            }
            let tip = crate::localization::text("Instrument");
            let full = held.as_deref().or_else(|| instrument.map(crate::mix_window::full_name));
            let tip = full.map_or_else(|| tip.into(), |name| format!("{tip}: {name}"));
            egui::Popup::menu(&resp.on_hover_text(tip))
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| crate::mix_window::instrument_menu(app, ui, id));
        } else {
            let c = pos2(if small { field.center().x } else { field.min.x + 7.0 }, field.center().y);
            ui.painter().line_segment([c + vec2(0.0, -3.5), c + vec2(0.0, 1.0)], Stroke::new(1.0, ink));
            ui.painter().add(Shape::convex_polygon(vec![c + vec2(0.0, 0.5), c + vec2(3.0, 3.5), c + vec2(-3.0, 3.5)], ink, Stroke::NONE));
            let mut tip = crate::localization::text("Elastic Audio").to_owned();
            if small {
                if let Some(alg) = &track.elastic {
                    tip = format!("{tip}: {}", soundcraft_engine::feature_names::display_label(alg));
                }
            } else if let Some(alg) = &track.elastic {
                ui.painter().with_clip_rect(field).text(
                    pos2(field.min.x + 14.0, field.center().y),
                    Align2::LEFT_CENTER,
                    soundcraft_engine::feature_names::display_label(alg),
                    bold(10.0),
                    ink,
                );
            }
            egui::Popup::menu(&resp.on_hover_text(tip)).show(|ui| {
                for alg in ["none", "polyphonic", "rhythmic", "monophonic", "varispeed", "x-form"] {
                    let current = track.elastic.as_deref().unwrap_or("none") == alg;
                    if ui.choice(current, soundcraft_engine::feature_names::display_label(alg)).clicked() {
                        let _ = app.run("track.elastic", json!({"tracks": [id.0], "algorithm": alg}));
                    }
                }
            });
        }
    }
}

/// How far a folder's name moves right for its open/close button: the button, one less wide, and a
/// point of space after it.
const FOLDER_BUTTON_W: f32 = 17.0;

/// A folder's open/close button: a folder icon in the folder's colour, drawn open while the
/// folder shows its members and shut while it hides them. Like the Tracks list's folder arrow it
/// is named for what it does, with the folder's name as its description, and reports whether
/// the folder is expanded.
fn folder_button(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect, head_bg: Color32) {
    let t = Tokens::current();
    let open = track.folder_open;
    let resp = ui.interact(r, ui.scope_id().with(("folder_button", track.id.0)), Sense::click());
    let what = crate::localization::text(if open { "Close folder" } else { "Open folder" });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), what));
    resp.ctx.accesskit_node_builder(resp.id, |node| {
        node.set_description(track.name.clone());
        node.set_expanded(open);
    });
    // The button sits on the folder's tab, a shade lighter than the header, and may reach the body,
    // so the outline is whichever of the text and panel tokens stands out more on both, and the icon
    // reads on any track colour and tint; hover and focus lift the fill.
    let tab = shade(head_bg, FOLDER_TAB_LIGHTEN);
    let fill = if resp.hovered() || resp.has_focus() { shade(rgb(track.color), 0.25) } else { rgb(track.color) };
    // Edges inside an open folder sit between its own fills, so they take the ink that stands
    // out on the folder colour rather than on the header.
    folder_icon(ui.painter(), r.center(), open, fill, outline_on(&[head_bg, tab], &t), outline_on(&[fill], &t));
    if resp.has_focus() {
        ui.painter().rect_stroke(r, 2.0, Stroke::new(1.5, focus_ring_on(&[head_bg, tab], &t)), StrokeKind::Inside);
    }
    if resp.on_hover_text(what).clicked() {
        let _ = app.run("track.folder_toggle", json!({"track": track.id.0, "open": !open}));
    }
}

/// Of the text tokens and the light panel token, the one whose least contrast against `bgs` is the
/// most. Each theme has a near-black and a near-white among them (the light theme's text tokens are
/// both dark, its panels light), and one of those always reaches 3:1 on one opaque background, and
/// on a header and the folder tab a shade lighter than it.
pub(super) fn outline_on(bgs: &[Color32], t: &Tokens) -> Color32 {
    let least = |c: Color32| bgs.iter().map(|bg| contrast(c, *bg)).fold(f64::INFINITY, f64::min);
    [t.text, t.text_dark, t.panel_bg2].into_iter().max_by(|a, b| least(*a).total_cmp(&least(*b))).unwrap_or(t.text)
}

/// The focus ring's colour where it crosses each of `bgs`: the accent where it reaches 3:1 on all of
/// them, otherwise the outline colour that stands out most on the least contrasting one, so a track
/// coloured like the accent doesn't hide the ring.
pub(super) fn focus_ring_on(bgs: &[Color32], t: &Tokens) -> Color32 {
    if bgs.iter().all(|bg| contrast(t.accent, *bg) >= 3.0) {
        return t.accent;
    }
    outline_on(bgs, t)
}

/// The colour of the marks that show where a dragged track, file or clip lands, on the headers and the lanes.
pub(crate) fn drop_mark(t: &Tokens) -> Color32 {
    focus_ring_on(&[t.track_head, t.playlist_bg], t)
}

/// WCAG contrast ratio between two opaque colours (1 = identical, 21 = black on white), as craft-theme measures it.
pub(super) fn contrast(a: Color32, b: Color32) -> f64 {
    craft_theme::contrast_ratio(a.into(), b.into())
}

/// The back of an open folder: its colour shaded away from the `inner` ink, darker under a light
/// ink and lighter under a dark one, so the ink stands out on the back as well as on the front.
pub(super) fn open_folder_back(fill: Color32, inner: Color32) -> Color32 {
    let luminance = |c: Color32| craft_theme::relative_luminance(c.into());
    shade(fill, if luminance(inner) > luminance(fill) { -0.45 } else { 0.45 })
}

/// A folder icon centred on `c`, filled with `fill` and outlined with `ink`: a shut folder, or an
/// open one with its front leaf dropped forward, the edges between its parts drawn with `inner`.
fn folder_icon(p: &egui::Painter, c: Pos2, open: bool, fill: Color32, ink: Color32, inner: Color32) {
    let edge = Stroke::new(1.0, ink);
    let (x0, x1, y0, y1) = (c.x - 6.5, c.x + 6.5, c.y - 5.0, c.y + 5.0);
    let tab = vec![pos2(x0, y0 + 2.0), pos2(x0 + 1.0, y0), pos2(x0 + 5.0, y0), pos2(x0 + 6.0, y0 + 2.0)];
    p.add(Shape::convex_polygon(tab, fill, edge));
    let back = Rect::from_min_max(pos2(x0, y0 + 2.0), pos2(x1, y1));
    if open {
        p.rect(back, 0.5, open_folder_back(fill, inner), edge, StrokeKind::Middle);
        let leaf = vec![pos2(x0 + 2.5, y0 + 4.5), pos2(x1 + 1.5, y0 + 4.5), pos2(x1 - 1.0, y1), pos2(x0, y1)];
        p.add(Shape::convex_polygon(leaf, fill, edge));
        // Where the tab meets the back, and where the leaf lies over it.
        let inside = Stroke::new(1.0, inner);
        p.line_segment([pos2(x0 + 0.5, y0 + 2.0), pos2(x0 + 6.0, y0 + 2.0)], inside);
        p.add(Shape::line(vec![pos2(x0, y1), pos2(x0 + 2.5, y0 + 4.5), pos2(x1, y0 + 4.5)], inside));
        p.line_segment([pos2(x1, y0 + 7.8), pos2(x1 - 1.0, y1)], inside);
    } else {
        p.rect(back, 0.5, fill, edge, StrokeKind::Middle);
    }
}

/// A small menu arrow, pointing down, or right for a closed folder.
pub(crate) fn arrow(p: &egui::Painter, c: Pos2, down: bool, color: Color32) {
    let pts = if down {
        vec![c + vec2(-2.5, -1.75), c + vec2(2.5, -1.75), c + vec2(0.0, 1.75)]
    } else {
        vec![c + vec2(-1.75, -2.5), c + vec2(1.75, 0.0), c + vec2(-1.75, 2.5)]
    };
    p.add(Shape::convex_polygon(pts, color, Stroke::NONE));
}

/// A header selector (track view, automation mode…): the value centred, and for menus an arrow
/// in the top-right corner. `name` is the accessible meaning of the value (for example
/// "Automation mode"), not the short text painted inside the slot.
pub(super) fn header_selector(ui: &Ui, r: Rect, id: egui::Id, text: &str, color: Color32, menu: bool, name: &str, brightness: i8) -> egui::Response {
    let (resp, fill) = header_selector_frame(ui, r, id, text, menu, name, brightness);
    header_selector_text(ui, r, text, tcp_ink(color, fill, brightness), menu);
    resp
}

/// The colour of an automation mode's name, `hovered` while the pointer is on its selector.
fn automation_ink(t: &Tokens, mode: soundcraft_model::AutomationMode, hovered: bool) -> Color32 {
    use soundcraft_model::AutomationMode as Mode;
    match (mode, hovered) {
        (Mode::Read, _) => t.auto_read,
        (Mode::Write, false) => t.auto_write,
        (Mode::Write, true) => t.auto_write_hover,
        (Mode::Touch | Mode::TouchLatch, false) => t.auto_touch,
        (Mode::Touch | Mode::TouchLatch, true) => t.auto_touch_hover,
        (Mode::Latch, false) => t.auto_latch,
        (Mode::Latch, true) => t.auto_latch_hover,
        _ => t.text_dim,
    }
}

/// The value of a header selector, centred beside its arrow.
fn header_selector_text(ui: &Ui, r: Rect, text: &str, color: Color32, menu: bool) {
    let tr = if menu { r.with_max_x(r.max.x - 7.0) } else { r };
    // Text wider than the key ends in an ellipsis, as in the Mix window's selectors, instead of
    // being cut off at both edges.
    let galley = crate::widgets::one_line(ui.painter(), text, bold(10.0), color, tr.width() - 4.0);
    ui.painter().with_clip_rect(tr.shrink(1.0)).galley(tr.center() - galley.size() * 0.5, galley, color);
}

/// Register and draw the selector itself, so compact I/O can fit its own label.
fn header_selector_frame(ui: &Ui, r: Rect, id: egui::Id, text: &str, menu: bool, name: &str, brightness: i8) -> (egui::Response, Color32) {
    let resp = ui.interact(r, id, Sense::click());
    resp.widget_info(|| {
        let mut info = egui::WidgetInfo::labeled(egui::accesskit::Role::ComboBox, ui.is_enabled(), name);
        // `text` can be a user-defined route name (a bus called "File"), so show it unchanged.
        info.current_text_value = Some(text.to_string());
        info
    });
    let t = Tokens::current();
    let fill = tcp_face(ui, r, t.slot_face, resp.hovered(), brightness);
    show_focus(ui.painter(), r, &resp);
    if menu {
        arrow(ui.painter(), pos2(r.max.x - 5.5, r.min.y + 5.75), true, tcp_ink(t.text, fill, brightness));
    }
    (resp, fill)
}

fn tcp_face(ui: &Ui, r: Rect, faces: [Color32; 2], hovered: bool, brightness: i8) -> Color32 {
    let faces = faces.map(|fill| crate::look::shade_surface(fill, brightness));
    let fill = faces[0].lerp_to_gamma(faces[1], 0.5);
    let fill = if hovered { shade(fill, 0.06) } else { fill };
    let mut rim = shade(Tokens::current().slot_well, -0.3);
    if crate::theme::is_light() {
        let weight = (f32::from(brightness).min(0.0) / -45.0).min(1.0);
        rim = rim.lerp_to_gamma(shade(fill, -0.18), weight);
    }
    crate::widgets::raised_key_with_rim(ui.painter(), r, faces, hovered, rim);
    fill
}

fn tcp_ink(ink: Color32, fill: Color32, brightness: i8) -> Color32 {
    if brightness == 0 { ink } else { crate::look::tcp_control_ink(ink, fill) }
}

#[derive(Clone, Copy, PartialEq)]
enum HeaderKey {
    Rec,
    Input,
    Solo,
    Mute,
}

/// How a header key is drawn: in its colour, in a dark shade of it (a mute that another track's solo
/// implies), or greyed out (the record key of a track in Record Safe).
#[derive(Clone, Copy, PartialEq)]
enum KeyLook {
    Off,
    Lit,
    Implied,
    Safe,
}

/// Record, input, solo or mute. Record keys stay dark red when off, as in Pro Tools. A key of an inactive track
/// cannot be used: it keeps its lit or implied state, dimmed. `segment` says whether the key is the first and the last
/// of one joined button; `None` draws it on its own.
fn header_toggle(ui: &Ui, r: Rect, track: &Track, key: HeaderKey, look: KeyLook, segment: Option<[bool; 2]>, brightness: i8) -> egui::Response {
    let t = Tokens::current();
    let (source_label, color) = match key {
        HeaderKey::Rec => ("Record enable", t.rec),
        HeaderKey::Input => ("Input monitoring", t.input),
        HeaderKey::Solo => ("Solo", t.solo),
        HeaderKey::Mute => ("Mute", t.mute),
    };
    let label = crate::localization::text(source_label);
    // Fixed badges, independent of the translated label: in some languages the translated
    // labels for two different buttons would otherwise start with the same letter.
    let badge = match key {
        HeaderKey::Rec => "",
        HeaderKey::Input => "I",
        HeaderKey::Solo => "S",
        HeaderKey::Mute => "M",
    };
    let name = crate::localized_format!("{} for {}", label, track.name);
    let enabled = ui.is_enabled() && !track.inactive;
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let resp = ui.interact(r, ui.scope_id().with((source_label, track.id.0)), sense);
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, enabled, look == KeyLook::Lit, &name));
    let rec = key == HeaderKey::Rec;
    let (tint, k) = match look {
        KeyLook::Lit => (color, 0.85),
        KeyLook::Implied => (shade(color, -0.35), 0.55),
        KeyLook::Off if rec => (shade(color, -0.5), 0.35),
        KeyLook::Off | KeyLook::Safe => (color, 0.0),
    };
    // A key that cannot be used keeps its lit or implied state, dimmed toward the flat empty face.
    let dim = |c: Color32, to: Color32| if enabled { c } else { c.lerp_to_gamma(to, 0.55) };
    let [top, bottom] = t.slot_face.map(|f| f.lerp_to_gamma(tint, k));
    let brightness = if enabled && look == KeyLook::Off && !rec { brightness } else { 0 };
    let faces = [shade(top, 0.08), shade(bottom, -0.12)].map(|f| crate::look::shade_surface(dim(f, t.slot_empty), brightness));
    let hovered = enabled && resp.hovered();
    match segment {
        Some(ends) => key_segment(ui.painter(), r, faces, hovered, ends),
        None => {
            raised_key(ui.painter(), r, faces, hovered);
        }
    }
    show_focus(ui.painter(), r, &resp);
    let ink = match look {
        KeyLook::Lit => t.text_on(top.lerp_to_gamma(bottom, 0.5)),
        KeyLook::Implied => t.text.lerp_to_gamma(color, 0.3),
        KeyLook::Off | KeyLook::Safe => t.text,
    };
    let fill = faces[0].lerp_to_gamma(faces[1], 0.5);
    let fill = if hovered { shade(fill, 0.06) } else { fill };
    let ink = tcp_ink(ink, fill, brightness);
    if look == KeyLook::Safe {
        crate::solo_mute::paint_record_safe(ui.painter(), r.center(), 4.5);
        crate::solo_mute::describe_record_safe(&resp);
    } else if rec {
        let dot = if look == KeyLook::Lit { Color32::WHITE } else { t.text.lerp_to_gamma(color, 0.3) };
        ui.painter().circle_filled(r.center(), 4.0, dim(dot, t.text_dim));
    } else {
        ui.painter().text(r.center(), Align2::CENTER_CENTER, badge, bold(if r.width() < 16.0 { 10.0 } else { 11.0 }), dim(ink, t.text_dim));
    }
    resp.on_hover_text(label).on_disabled_hover_text(label)
}

/// The header's level meter: one black-rimmed bar per channel (a mono meter fills the width with
/// one), dim where unlit, with a clip light on top.
fn header_meter(ui: &Ui, r: Rect, md: &crate::MeterDisplay, channels: usize) {
    let t = Tokens::current();
    let p = ui.painter();
    p.rect_filled(r, 0.0, Color32::BLACK);
    let inner = r.shrink(1.0);
    let clip = inner.with_max_y(inner.min.y + 4.0);
    p.rect_filled(clip, 0.0, if md.clip { t.meter_red } else { t.meter_red.gamma_multiply(0.18) });
    let body = inner.with_min_y(clip.max.y + 1.0);
    let n = channels.clamp(1, md.level.len());
    let w = ((body.width() - (n - 1) as f32) / n as f32).max(1.0);
    let (amber, red) = (meter_pos(-12.0), meter_pos(-3.0));
    for ch in 0..n {
        let bar = Rect::from_min_size(pos2(body.min.x + ch as f32 * (w + 1.0), body.min.y), vec2(w, body.height()));
        let y = |f: f32| bar.max.y - bar.height() * f;
        let lv = level_pos(md.level.get(ch).copied().unwrap_or(0.0));
        for (lo, hi, col) in [(0.0, amber, t.meter_green), (amber, red, t.meter_yellow), (red, 1.0, t.meter_red)] {
            p.rect_filled(Rect::from_x_y_ranges(bar.x_range(), y(hi)..=y(lo)), 0.0, col.gamma_multiply(0.18));
            if lv > lo {
                p.rect_filled(Rect::from_x_y_ranges(bar.x_range(), y(lv.min(hi))..=y(lo)), 0.0, col);
            }
        }
        let hv = level_pos(md.hold.get(ch).copied().unwrap_or(0.0));
        if hv > 0.01 {
            p.hline(bar.x_range(), y(hv), Stroke::new(1.0, if hv > red { t.meter_red } else { t.meter_yellow }));
        }
    }
}

/// A header column's own Ui, so its slots' ids can't collide with the track header's.
fn column_ui(ui: &mut Ui, col: &str, r: Rect, tint: Option<(Color32, f32)>) -> Ui {
    ui.new_child(egui::UiBuilder::new().id_salt(("edit_column", col)).max_rect(r).ui_stack_info(crate::mix_window::edit_column_info(tint)))
}

/// One optional Edit-window column for a track (I/O, inserts, sends, comments).
pub(super) fn header_column(app: &mut SoundApp, ui: &mut Ui, track: &Track, col: &str, r: Rect) {
    match col {
        // A basic folder has no audio path yet: no I/O, instrument, inserts or sends to show.
        "io" | "instruments" | "inserts_ae" | "inserts_fj" | "sends_ae" | "sends_fj" if track.kind == TrackKind::BasicFolder => {
            ui.painter().rect_filled(r, 0.0, Tokens::current().column_bg);
        }
        "io" => io_column(app, ui, track, r),
        "comments" => comments_column(app, ui, track, r),
        _ => plugin_column(app, ui, track, col, r),
    }
}

/// The track's comments, on the plain column until the field has the keyboard focus: only then does it show its box.
/// The field fills the column, so a click anywhere in it starts typing.
fn comments_column(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let t = Tokens::current();
    ui.painter().rect_filled(r, 0.0, t.column_bg);
    // Right of the column's line and above the row's.
    let area = Rect::from_min_max(r.min + vec2(2.0, 1.0), r.max - vec2(1.0, 1.0));
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(area));
    child.shrink_clip_rect(r);
    let id = ui.scope_id().with(("comments", track.id.0));
    if t.comment_bg != t.column_bg {
        ui.painter().rect_filled(area, 0.0, t.comment_bg);
    }
    // The box's stroke takes a point of the margin, so the text stays put when the box appears.
    let frame = if ui.memory(|m| m.has_focus(id)) {
        egui::Frame::new().inner_margin(2).fill(ui.visuals().text_edit_bg_color()).stroke(Stroke::new(1.0, t.border))
    } else {
        egui::Frame::new().inner_margin(3)
    };
    let mut c = track.comments.clone();
    let edit = egui::TextEdit::multiline(&mut c)
        .id(id)
        .char_limit(soundcraft_model::MAX_COMMENT_CHARS)
        .frame(frame)
        .desired_rows(1)
        .desired_width(area.width())
        .min_size(area.size())
        .font(regular(10.0))
        .text_color(t.text);
    let field = crate::widgets::named_text_field(child.add(edit), &crate::localized_format!("Comments for {}", track.name));
    // Reached from the keyboard, the box shows the focus ring as well: its own outline is too dark to find.
    let by_keyboard = id.with("by_keyboard");
    if field.gained_focus() {
        let clicked = ui.input(|i| i.pointer.any_down() || i.pointer.any_released());
        ui.data_mut(|d| d.insert_temp(by_keyboard, !clicked));
    }
    if ui.data(|d| d.get_temp(by_keyboard)).unwrap_or(false) {
        show_focus(child.painter(), area, &field);
    }
    if field.changed() {
        app.store_track_comments(track.id, &c);
    }
}

/// The I/O column as Pro Tools draws it: input and output selectors (and the MIDI output of MIDI
/// and instrument tracks), then volume and pan.
fn io_column(app: &mut SoundApp, ui: &mut Ui, track: &Track, r: Rect) {
    let t = Tokens::current();
    let id = track.id;
    let fill = crate::look::shade_surface(t.column_bg, app.surface_brightness().tcp);
    ui.painter().rect_filled(r, 0.0, fill);
    let ui = column_ui(ui, "io", r, None);
    let brightness = app.tcp_control_brightness();
    // Screen coordinates can measure slightly short during fractional scrolling.
    let height = super::layout::track_height(&app.engine, track);
    let row = |y: f32, h: f32| (height >= y + h + 1.0).then_some(Rect::from_min_size(r.min + vec2(7.0, y), vec2(r.width() - 14.0, h)));
    let has_input = crate::mix_window::has_input_selector(track.kind);
    let stacked_readouts = row(45.0, 30.0);
    let compact_readouts = row(15.0, 27.0);
    // Small tracks fit both routes above the readouts if the selectors share one row.
    let compact = stacked_readouts.is_none() && compact_readouts.is_some();
    let split_routes = compact && has_input;
    let (input, output) = match row(1.0, 13.0) {
        Some(routes) if compact => {
            if has_input {
                let routes = routes.expand2(vec2(6.0, 0.0));
                // Give the Output selector a little more room for its separate fader button.
                let split = routes.center().x - 1.5;
                (Some(routes.with_max_x(split - 0.5)), Some(routes.with_min_x(split + 0.5)))
            } else {
                (None, Some(routes))
            }
        }
        _ => (row(4.0, 15.0).filter(|_| has_input), row(21.0, 17.0)),
    };
    if let Some(input) = input {
        let input_name = crate::mix_window::input_name(app, track);
        let name = crate::localized_format!("Input for {}", track.name);
        let input_id = ui.scope_id().with(("in", id.0));
        let resp = if split_routes {
            let (resp, fill) = header_selector_frame(&ui, input, input_id, &input_name, true, &name, brightness);
            compact_route_label(ui.painter(), input.with_max_x(input.max.x - 7.0), &input_name, tcp_ink(t.text, fill, brightness));
            let tooltip = crate::mix_window::selector_tooltip(app, &ui, input, track, true, &input_name);
            resp.on_hover_text(tooltip)
        } else {
            let tooltip = crate::mix_window::selector_tooltip(app, &ui, input, track, true, crate::localization::text("Input"));
            header_selector(&ui, input, input_id, &input_name, t.text, true, &name, brightness).on_hover_text(tooltip)
        };
        crate::mix_window::route_popup(app, &resp, id, true);
        crate::mix_window::path_context_menu(app, &resp, id, true);
    }
    if let Some(out) = output {
        let (sel, fader) = (out.with_max_x(out.max.x - 11.0), out.with_min_x(out.max.x - 11.0));
        let resp = ui.interact(sel, ui.scope_id().with(("out", id.0)), Sense::click());
        let output_name = crate::mix_window::output_name(app, &track.mixer.output);
        resp.widget_info(|| {
            let mut info = egui::WidgetInfo::labeled(egui::accesskit::Role::ComboBox, ui.is_enabled(), format!("Output for {}", track.name));
            info.current_text_value = Some(output_name.clone());
            info
        });
        let fresp = ui.interact(fader, ui.scope_id().with(("out_fader", id.0)), Sense::click());
        let shown = app.ui.output_window == Some(id);
        fresp.widget_info(|| {
            egui::WidgetInfo::selected(egui::accesskit::Role::Button, ui.is_enabled(), shown, format!("Output window for {}", track.name))
        });
        let fill = tcp_face(&ui, out, t.slot_face, resp.hovered() || fresp.hovered(), brightness);
        let ink = tcp_ink(t.text, fill, brightness);
        groove(ui.painter(), fader.min.x - 0.5, out.min.y + 1.0..=out.max.y - 1.0, crate::look::shade_surface(t.slot_face[0], brightness));
        show_focus(ui.painter(), sel, &resp);
        if split_routes {
            compact_route_label(ui.painter(), sel, &output_name, ink);
        } else {
            ui.painter().with_clip_rect(sel.shrink(1.0)).text(sel.center(), Align2::CENTER_CENTER, &output_name, bold(10.0), ink);
        }
        let c = fader.center() + vec2(0.5, 0.0);
        ui.painter().vline(c.x, c.y - 5.0..=c.y + 5.0, Stroke::new(1.0, ink));
        ui.painter().rect_filled(Rect::from_center_size(c + vec2(0.0, -1.5), vec2(5.0, 2.5)), 0.5, ink);
        if shown {
            ui.painter().rect_stroke(fader.shrink(0.5), 1.0, Stroke::new(1.5, t.accent), StrokeKind::Inside);
        }
        // Over the outline of an open Output window.
        show_focus(ui.painter(), fader, &fresp);
        let fallback = if split_routes { output_name.as_str() } else { crate::localization::text("Output") };
        let tooltip = crate::mix_window::selector_tooltip(app, &ui, sel, track, false, fallback);
        let resp = resp.on_hover_text(tooltip);
        crate::mix_window::route_popup(app, &resp, id, false);
        crate::mix_window::path_context_menu(app, &resp, id, false);
        // As in Pro Tools, the fader button opens the track's Output window, not the Mix window (#1392).
        if fresp.on_hover_text(crate::localization::text("Output window")).clicked() {
            crate::mix_window::toggle_output_window(app, id);
        }
    }
    // MIDI and instrument tracks show their MIDI output below the audio output: under the
    // stacked routes, with the readouts moved down, or under the compact readouts.
    let midi = track.kind.is_midi();
    let midi_row = if !midi {
        None
    } else if compact {
        row(47.0, 15.0)
    } else {
        row(40.0, 15.0)
    };
    if let Some(mo) = midi_row {
        let output = crate::mix_window::midi_output_selector(app, track);
        let name = crate::localized_format!("MIDI output for {}", track.name);
        let color = if output.missing { ui.visuals().warn_fg_color } else { t.text };
        let resp = header_selector(&ui, mo, ui.scope_id().with(("midi_out", id.0)), &output.text, color, true, &name, brightness);
        crate::mix_window::midi_output_popup(app, &resp.on_hover_text(&output.tooltip), id);
    }
    let readouts = if midi && !compact { row(57.0, 30.0) } else { stacked_readouts.or(compact_readouts) };
    if let Some(vr) = readouts.map(|vr| vr.shrink2(vec2(1.0, 0.0))) {
        ui.painter().rect_filled(vr, 2.0, t.readouts.edge);
        let palette = app.ui.theme_adjustments.track_palette();
        let (ink, fill) = palette.pair(t.readouts.text, t.readouts.ground);
        ui.painter().rect_filled(vr.shrink(1.5), 1.5, fill);
        let m = &track.mixer;
        let has_pan = !m.pan.is_empty() && soundcraft_mix::has_pan_and_sends(track.kind);
        let pans: Vec<String> = m.pan.iter().filter(|_| has_pan).take(2).map(|p| crate::widgets::pan_text(*p)).collect();
        let pan = if pans.is_empty() { "-".into() } else { pans.join(" ") };
        // Hold volume for a fader, drag to adjust, or double-click for the editable popup. Click pan for sliders. Alt-click resets either.
        // The Mix window's strip has no stereo pan for a master, a VCA or a track on a multichannel output (it shows a surround panner), so the pan stays text.
        // ponytail: surround-panned tracks are placed in the Mix window. Upgrade: `widgets::surround_panner` in the pan popup.
        let pannable = has_pan && !crate::mix_window::surround_panned(app, track);
        let vol_row = Rect::from_x_y_ranges(vr.x_range(), vr.min.y + 1.5..=vr.min.y + 14.0).shrink2(vec2(1.5, 0.0));
        let pan_row = Rect::from_x_y_ranges(vr.x_range(), vr.min.y + 15.0..=vr.max.y - 1.5).shrink2(vec2(1.5, 0.0));
        let display_db = crate::mix_window::mixer_display_volume_db(app, track, id);
        let vol_text = crate::widgets::db_text(display_db);
        let vol = readout_button(
            &ui,
            vol_row,
            ui.scope_id().with(("vol", id.0)),
            &format!("{} volume", track.name),
            &vol_text,
            crate::localization::text("Volume: hold for a fader, drag to adjust, double-click for the value popup, Alt-click for 0 dB"),
            palette.color(t.readouts.hover),
        );
        let pan_resp = pannable.then(|| {
            readout_button(
                &ui,
                pan_row,
                ui.scope_id().with(("pan", id.0)),
                &format!("{} pan", track.name),
                &pan,
                "Pan: click for sliders, Alt-click to reset",
                palette.color(t.readouts.hover),
            )
        });
        let alt = ui.input(|i| i.modifiers.alt);
        if vol.0.clicked() && alt && (display_db.abs() > f32::EPSILON || m.volume_db.abs() > f32::EPSILON) {
            crate::mix_window::commit_volume(app, id, 0.0);
        }
        if let Some((resp, _)) = &pan_resp
            && resp.clicked()
            && alt
        {
            reset_pan(app, track);
        }
        // A stereo track shows its left and right pan side by side, in place of the label.
        let pan_texts = if let [left, right] = pans.as_slice() {
            ui.painter().vline(vr.center().x, vr.min.y + 16.0..=vr.max.y - 3.0, Stroke::new(1.0, t.readouts.rule));
            (left.as_str(), right.as_str())
        } else {
            ("pan", pan.as_str())
        };
        let readout_ink = |highlighted| {
            if highlighted && palette != crate::look::DisplayPalette::default() {
                palette.ink_on(t.readouts.text, palette.color(t.readouts.hover))
            } else {
                ink
            }
        };
        for (y, (left, right), highlighted) in [
            (7.5, ("vol", vol_text.as_str()), vol.1),
            (22.0_f32.min(vr.height() - 6.0), pan_texts, pan_resp.as_ref().is_some_and(|(_, highlighted)| *highlighted)),
        ] {
            let ink = readout_ink(highlighted);
            ui.painter().text(pos2(vr.min.x + 7.0, vr.min.y + y), Align2::LEFT_CENTER, left, bold(10.0), ink);
            ui.painter().text(pos2(vr.max.x - 6.5, vr.min.y + y), Align2::RIGHT_CENTER, right, bold(10.0), ink);
        }
        ui.painter().hline(vr.min.x + 7.0..=vr.max.x - 6.0, vr.min.y + 14.5, Stroke::new(1.0, t.readouts.rule));
        volume_readout_fader(app, &ui, &vol.0, track, alt);
        if let Some((resp, _)) = &pan_resp {
            readout_popup(resp, !alt).show(|ui| pan_sliders(app, ui, track));
        }
    }
}

/// Fit the compact route's text beside the selector arrow or Output window button.
fn compact_route_label(p: &egui::Painter, rect: Rect, text: &str, color: Color32) {
    fitted_label(p, rect, text, color, regular, [9.0, 8.0]);
}

/// The value of a selector in a short track's header, as large as its key has room for.
fn small_label(p: &egui::Painter, rect: Rect, text: &str, color: Color32) {
    fitted_label(p, rect, text, color, bold, [10.0, 9.0]);
}

/// One line of text centred in `rect`: at the second size when it only fits whole at that one.
fn fitted_label(p: &egui::Painter, rect: Rect, text: &str, color: Color32, font: fn(f32) -> egui::FontId, [size, small]: [f32; 2]) {
    let scale = p.pixels_per_point();
    let inner = rect.shrink(1.0).round_to_pixels(scale);
    let layout = |size| {
        let mut job = egui::text::LayoutJob::simple(text.to_owned(), font(size), color, inner.width() - 1.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        job.wrap.overflow_character = Some('…');
        p.layout_job(job)
    };
    let normal = layout(size);
    let galley = if normal.elided {
        // Retain the full name on wider system fonts when it fits at the smaller size.
        let smaller = layout(small);
        if smaller.elided { normal } else { smaller }
    } else {
        normal
    };
    // Text is painted from a whole pixel, which can take a name that just fits over the edge: move it back inside.
    let mut pos = (inner.center() - galley.size() * 0.5).round_to_pixels(scale);
    let ink = galley.mesh_bounds.translate(pos.to_vec2());
    if ink.width() <= inner.width() {
        pos.x += (inner.left() - ink.left()).max(0.0) - (ink.right() - inner.right()).max(0.0);
    }
    p.with_clip_rect(inner).galley(pos, galley, color);
}

#[cfg(test)]
#[test]
fn a_route_name_that_fits_its_box_is_painted_whole() {
    for (system_fonts, scale) in [(false, 1.0), (false, 1.5), (true, 1.0), (true, 1.5)] {
        let ctx = egui::Context::default();
        ctx.set_pixels_per_point(scale);
        crate::fonts::install(&ctx, system_fonts);
        let draw = || {
            ctx.run_ui(egui::RawInput::default(), |ui| {
                for name in ["In 1-2", "no input", "no output", "All MIDI", "Drum Bus"] {
                    for w in 24..60 {
                        compact_route_label(ui.painter(), Rect::from_min_size(pos2(10.0, 10.0), vec2(w as f32, 15.0)), name, Color32::WHITE);
                    }
                }
            })
        };
        // The fonts and the scale apply from the second frame.
        draw().textures_delta.clear();
        let mut out = draw();
        out.textures_delta.clear();
        let mut whole = 0;
        for shape in &out.shapes {
            let egui::Shape::Text(text) = &shape.shape else { continue };
            let (ink, clip) = (text.galley.mesh_bounds.translate(text.pos.round_to_pixels(scale).to_vec2()), shape.clip_rect.expand(0.01));
            if text.galley.elided || ink.width() > clip.width() {
                continue;
            }
            whole += 1;
            assert!(clip.contains_rect(ink), "{} is cut at {scale}x: {ink:?} in {clip:?}", text.galley.text());
        }
        assert!(whole > 0, "a name fits somewhere");
    }
}

/// A readout row of the I/O column as a button, named `name` (the track's, so two tracks showing the same value differ) and its value. It lights up under the pointer, with the keyboard focus or while its popup is open,
/// and paints nothing otherwise, so an untouched column looks the same as before.
fn readout_button(ui: &Ui, r: Rect, id: egui::Id, name: &str, value: &str, tip: &str, hover: Color32) -> (egui::Response, bool) {
    let resp = ui.interact(r, id, Sense::click()).on_hover_text(tip).on_hover_cursor(egui::CursorIcon::PointingHand);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, format!("{name} {value}")));
    let highlighted = resp.hovered()
        || resp.has_focus()
        || resp.is_pointer_button_down_on()
        || egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(&resp));
    if highlighted {
        ui.painter().rect_filled(r, 1.5, hover);
    }
    show_focus(ui.painter(), r, &resp);
    (resp, highlighted)
}

/// The popup of a readout button, to its right so it doesn't hide the tracks below. An Alt-click
/// resets instead of opening (`toggle` false). Clicks inside it keep it open; Escape or a click outside closes it.
fn readout_popup(resp: &egui::Response, toggle: bool) -> egui::Popup<'static> {
    egui::Popup::from_response(resp)
        .open_memory((toggle && resp.clicked()).then_some(egui::SetOpenCommand::Toggle))
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::RIGHT_START)
        .gap(2.0)
}

/// What a panner returns to: centre on a mono track, hard left or right on a stereo one, as on a new track.
fn default_pan(track: &Track, index: usize) -> f32 {
    soundcraft_model::Mixer::new(track.format).pan.get(index).copied().unwrap_or(0.0)
}

/// Put every panner of the track (L and R on a stereo one) back to its default, as one undo step. The merge ends by itself on the next frame.
fn reset_pan(app: &mut SoundApp, track: &Track) {
    let key = format!("pan-reset:{}", track.id.0);
    for (i, now) in track.mixer.pan.iter().enumerate().take(2) {
        let to = default_pan(track, i);
        // Only a real change may start the merged step: a no-op first call would leave the next one folded into an older edit.
        if (now - to).abs() > f32::EPSILON {
            let _ = app.engine.execute_merged("mix.pan", &json!({"track": track.id.0, "pan": to, "index": i}), &key);
        }
    }
}

/// A press owns the readout until release. It becomes a drag once it leaves click tolerance.
/// Document and frame checks prevent an old pointer from editing a replacement document or a control that disappeared.
#[derive(Clone, Copy)]
struct VolumePress {
    click_origin: Option<Pos2>,
    y: f32,
    document: u64,
    frame: u64,
    /// The frame of the press. A pass repeated within it sees the same input again, so it neither ends this press with a
    /// release that came before it nor takes it as a new one.
    started: u64,
    start_db: f32,
}

/// Moves the track's volume by the press's vertical travel to `pos`. `events` are the input events of this pass that belong to the press:
/// a move outside click tolerance among them turns it into a drag, even if the pointer came back. Returns whether the level changed.
fn drag_volume_press(app: &mut SoundApp, ui: &Ui, track: &Track, p: &mut VolumePress, pos: Pos2, events: std::ops::Range<usize>, fine: bool) -> bool {
    let mut moved = false;
    if let Some(origin) = p.click_origin {
        let click_dist = ui.ctx().options(|o| o.input_options.max_click_dist);
        let outside = |pos| origin.distance(pos) > click_dist;
        if outside(pos) || ui.input(|i| i.events[events].iter().any(|e| matches!(e, egui::Event::PointerMoved(pos) if outside(*pos)))) {
            p.click_origin = None;
        }
    }
    let dy = pos.y - p.y;
    if p.click_origin.is_none() && dy != 0.0 {
        let height = crate::widgets::fader_slot(Rect::from_min_size(pos2(0.0, 0.0), vec2(56.0, 170.0))).height();
        let current = crate::mix_window::mixer_display_volume_db(app, track, track.id);
        let value = soundcraft_model::fader_pos_to_db(
            (soundcraft_model::fader_db_to_pos(current) - dy / height * if fine { 0.1 } else { 1.0 }).clamp(0.0, 1.0),
        )
        .clamp(-144.0, 12.0);
        if (value - current).abs() > f32::EPSILON {
            crate::mix_window::move_track_fader(app, track.id, p.start_db, value);
            moved = true;
        }
        p.y = pos.y;
    }
    p.frame = ui.ctx().cumulative_frame_nr();
    moved
}

fn volume_readout_fader(app: &mut SoundApp, ui: &Ui, resp: &egui::Response, track: &Track, alt: bool) {
    let key = resp.id.with("volume-press");
    let frame = ui.ctx().cumulative_frame_nr();
    let (focused, down, pressed, pos, fine, lost_before_release, lost_after_press, released, press_after_release) = ui.input(|i| {
        let is_lost = |event: &egui::Event| matches!(event, egui::Event::PointerGone | egui::Event::WindowFocused(false));
        let primary = |event: &egui::Event, down: bool| matches!(event, egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed, .. } if *pressed == down);
        // The release position belongs to the press it ends. Later moves in the same
        // input batch do not, even if egui's final pointer position includes them.
        let released = i.events.iter().enumerate().find_map(|(index, event)| match event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } => Some((index, *pos)),
            _ => None,
        });
        // A press that comes after a release in the same batch is a new gesture. One before it is a tap, which shows no fader.
        let pressed = i.events.iter().enumerate().rev().find_map(|(index, event)| match event {
            egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: true, .. }
                if released.is_none_or(|(release, _)| index > release) =>
            {
                Some((index, *pos))
            }
            _ => None,
        });
        // Loss before the release cancels the press it would end; one after the release (a finger lifted ends with it) does not.
        let lost_before_release = i.events[..released.map_or(i.events.len(), |(index, _)| index)].iter().any(is_lost);
        let lost_after_press = pressed.is_some_and(|(index, _)| i.events[index + 1..].iter().any(is_lost));
        let press_after_release = released.is_some_and(|(index, _)| i.events[index + 1..].iter().any(|event| primary(event, true)));
        (
            i.focused,
            i.pointer.primary_down(),
            pressed,
            i.pointer.latest_pos(),
            i.modifiers.command || i.modifiers.ctrl,
            lost_before_release,
            lost_after_press,
            released,
            press_after_release,
        )
    });
    let mut press: Option<VolumePress> = ui.data(|d| d.get_temp(key)).flatten();
    let held = press.is_some();
    let fresh = press.is_some_and(|p| p.started == frame);
    if (lost_before_release && !fresh)
        || !focused
        || (!down && released.is_none())
        || (pos.is_none() && released.is_none())
        || press.is_some_and(|p| p.document != app.doc_epoch || frame.saturating_sub(p.frame) > 1)
    {
        if press.is_some() && matches!(app.gesture, Some(crate::Gesture::Fader { track: id, .. }) if id == track.id) {
            app.gesture = None;
        }
        press = None;
    }
    // The press that ends in this pass finishes first, with the release position, so a press after it starts a gesture of its own.
    let mut dragged = false;
    if let (Some((index, release)), Some(mut p)) = (released, press.filter(|_| !fresh)) {
        let moved = drag_volume_press(app, ui, track, &mut p, release, 0..index, fine);
        dragged = p.click_origin.is_none();
        if matches!(app.gesture, Some(crate::Gesture::Fader { track: id, .. }) if id == track.id) {
            if moved && app.is_playing() {
                // The automation writer runs before the widgets and has not seen this drag held if it began with the release: keep it
                // for the next pass, which writes the level, and lets it go the pass after.
                app.pointer_down = true;
                ui.ctx().request_repaint();
            } else {
                app.gesture = None;
            }
        }
        press = None;
    }
    // The next gesture's undo step starts after this one's last move, not before it: the pass ended the step late for this.
    if held && !fresh && released.is_some() && press_after_release {
        app.end_idle_merge();
    }
    let mut first_move = 0;
    if !fresh
        && !lost_after_press
        && focused
        && down
        && !alt
        && let Some((index, origin)) = pressed
        // egui clears the button-down state of a widget that saw a release in the pass, also when a press follows it.
        && (resp.is_pointer_button_down_on()
            || press_after_release && resp.rect.contains(origin) && ui.clip_rect().contains(origin) && ui.ctx().layer_id_at(origin) == Some(resp.layer_id))
    {
        egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(resp));
        press = Some(VolumePress {
            click_origin: Some(origin),
            y: origin.y,
            document: app.doc_epoch,
            frame,
            started: frame,
            start_db: crate::mix_window::mixer_display_volume_db(app, track, track.id),
        });
        first_move = index + 1;
    }
    if let (Some(mut p), Some(pos)) = (press.filter(|_| !fresh), pos) {
        let events = ui.input(|i| i.events.len());
        drag_volume_press(app, ui, track, &mut p, pos, first_move..events, fine);
        press = Some(p);
    }
    let dragged = dragged || press.is_some_and(|p| p.click_origin.is_none());
    if press.is_some() {
        app.edit_volume_press = true;
    }
    ui.data_mut(|d| d.insert_temp(key, press));
    // Keyboard, accessibility and double-click activation retain the editable popup.
    let double = resp.double_clicked() && !alt && !dragged;
    let activate = resp.clicked() && !resp.clicked_by(egui::PointerButton::Primary) && !alt;
    if press.is_some() {
        egui::Popup::from_response(resp)
            .open(true)
            .close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
            .align(egui::RectAlign::RIGHT_START)
            .gap(2.0)
            .show(|ui| {
                // Finish measuring in this frame so the fader is visible on the press.
                if ui.is_sizing_pass() {
                    ui.ctx().request_discard("measure the held volume fader");
                }
                volume_fader(app, ui, track, false);
            });
    } else {
        let popup = if double {
            readout_popup(resp, false).open_memory(Some(egui::SetOpenCommand::Bool(true))).close_behavior(egui::PopupCloseBehavior::IgnoreClicks)
        } else {
            readout_popup(resp, activate)
        };
        popup.show(|ui| volume_fader(app, ui, track, true));
    }
}

/// The volume popup: a fader like the Mix window's, over a readout that takes a typed value.
/// A drag is one undo step and goes through [`crate::Gesture::Fader`], so Touch and Latch automation write it.
fn volume_fader(app: &mut SoundApp, ui: &mut Ui, track: &Track, interactive: bool) {
    let t = Tokens::current();
    let id = track.id;
    let db = crate::mix_window::mixer_display_volume_db(app, track, id);
    let record = app.engine.on_record_level(track);
    let (well, _) = ui.allocate_exact_size(vec2(56.0, 16.0), Sense::hover());
    crate::widgets::inset(ui.painter(), well, t.counter_bg);
    // The level is part of the id: arming or disarming the track while a value is typed ends the
    // draft, so it never lands on a level it was not typed against.
    let readout_id = ui.scope_id().with(("io-vol", id.0, record));
    let typed = if interactive {
        crate::mix_window::editable_readout(
            ui,
            well,
            readout_id,
            crate::mix_window::Readout {
                name: &crate::localized_format!("{} volume", track.name),
                display: &crate::widgets::db_text(db),
                edit_initial: &format!("{db:.1}"),
                parse: crate::mix_window::parse_db,
                reset: 0.0,
            },
        )
        .1
    } else {
        ui.painter().text(well.center(), Align2::CENTER_CENTER, crate::widgets::db_text(db), regular(9.0), t.counter_text);
        None
    };
    if let Some(db) = typed {
        crate::mix_window::commit_volume(app, id, db);
    }
    ui.add_space(4.0);
    // ponytail: the fader is drawn, not focusable, so the keyboard sets the volume in the readout above it. Upgrade: arrow keys in `widgets::fader`.
    let (slot, _) = ui.allocate_exact_size(vec2(56.0, 170.0), Sense::hover());
    let moved = crate::widgets::track_fader(ui, slot, db, ui.scope_id().with(("io-fader", id.0)), &format!("{} level", track.name), record);
    if let Some(moved) = moved.filter(|_| interactive) {
        crate::mix_window::move_track_fader(app, id, db, moved);
    }
}

/// The pan popup: one slider, or L and R on a stereo track. A drag is one undo step per panner.
fn pan_sliders(app: &mut SoundApp, ui: &mut Ui, track: &Track) {
    ui.spacing_mut().slider_width = 120.0;
    let stereo = track.mixer.pan.len() > 1;
    for (i, side) in ["L", "R"].into_iter().enumerate().take(track.mixer.pan.len()) {
        let before = track.mixer.pan.get(i).copied().unwrap_or(0.0);
        let mut pan = before;
        // ponytail: no double-click reset on the sliders; the readout's Alt-click resets every panner at once.
        // No step either: a slider rounds to it when drawn, which would rewrite a pan off the grid just by opening the popup.
        let slider = egui::Slider::new(&mut pan, -1.0..=1.0)
            .text(if stereo { side } else { "Pan" })
            .custom_formatter(|v, _| crate::widgets::pan_text(v as f32))
            .custom_parser(|s| crate::mix_window::parse_pan(s).map(f64::from));
        let resp = crate::widgets::add_slider(ui, slider);
        if resp.dragged() {
            app.gesture = Some(crate::Gesture::Pan { track: track.id, index: i });
        }
        if (pan - before).abs() > f32::EPSILON {
            let _ = app.engine.execute_merged("mix.pan", &json!({"track": track.id.0, "pan": pan, "index": i}), &format!("pan:{}:{i}", track.id.0));
        }
    }
}

/// How many rows of slots fit in a column `height` tall.
fn slot_rows(height: f32) -> usize {
    if height < 16.0 { 0 } else { ((height - 16.0) / 18.0) as usize + 1 }
}

/// A track's inserts as one scrolling list over its `cols` insert columns, `r`: as many rows as the track is tall, but
/// no more than the columns need together to show every slot, or on tracks too short for three rows, rows of five
/// squares, again no more than the columns need.
pub(super) fn insert_list_columns(app: &mut SoundApp, ui: &mut Ui, track: &Track, cols: usize, r: Rect) {
    let t = Tokens::current();
    let tint = app.insert_send_tint(rgb(track.color));
    let fill = crate::look::insert_send_surface(t.column_bg, tint, app.surface_brightness().inserts);
    let background = (fill != t.column_bg).then_some(fill);
    ui.painter().rect_filled(r, 0.0, fill);
    // What the height allows decides between cells and squares; the cap on the rows comes after.
    let fit = slot_rows(r.height());
    let short = fit < 3;
    let per_row = if short { 5 } else { 1 };
    let rows = fit.min(soundcraft_model::INSERT_SLOTS.div_ceil(cols.max(1) * per_row).max(1));
    if rows == 0 {
        return;
    }
    let w = r.width() / cols as f32;
    let at = |col: isize, row: isize| r.min + vec2(4.0 + col as f32 * w, 1.0 + row as f32 * 18.0);
    let squares = |col: isize, slot: isize| {
        let min = at(col, slot.div_euclid(5)) + vec2(slot.rem_euclid(5) as f32 * 14.0, 0.0);
        Rect::from_min_size(min, vec2(10.0, 15.0))
    };
    let cells = |col: isize, row: isize| Rect::from_min_size(at(col, row), vec2(w - 8.0, 15.0));
    let area = r.with_max_y((r.min.y + rows as f32 * 18.0).min(r.max.y));
    let bar = Rect::from_min_max(pos2(r.max.x - 2.5, area.min.y), pos2(r.max.x - 0.5, area.max.y));
    let place = ListPlace { area, cols, per: if short { rows * 5 } else { rows }, cell: if short { &squares } else { &cells }, bar, background };
    insert_list(app, &mut column_ui(ui, "insert_list", r, tint), track, &place);
}

/// Inserts, sends or the instrument, laid out as Pro Tools does: 15-point cells every 18 points
/// on a neutral well, or on tracks too short for three of them, a row of squares.
fn plugin_column(app: &mut SoundApp, ui: &mut Ui, track: &Track, col: &str, r: Rect) {
    let t = Tokens::current();
    let (tint, brightness) = if col == "instruments" {
        (None, app.surface_brightness().tcp)
    } else {
        (app.insert_send_tint(rgb(track.color)), app.surface_brightness().inserts)
    };
    let fill = crate::look::insert_send_surface(t.column_bg, tint, brightness);
    ui.painter().rect_filled(r, 0.0, fill);
    let rows = slot_rows(r.height());
    let cell = |row: usize| Rect::from_min_size(pos2(r.min.x + 4.0, r.min.y + 1.0 + row as f32 * 18.0), vec2(r.width() - 8.0, 15.0));
    let square = |i: usize, row: usize| Rect::from_min_size(cell(row).min + vec2(i as f32 * 14.0, 0.0), vec2(10.0, 15.0));
    let mut ui = column_ui(ui, col, r, tint);
    if col == "instruments" {
        if rows > 0 {
            crate::mix_window::instrument_row(app, &mut ui, track, cell(0));
        }
        // Under it, the MIDI device and channel the track plays and records: the I/O column's Input selector, narrower.
        if rows > 1 && track.kind.is_midi() {
            let (r, input) = (cell(1), crate::mix_window::input_name(app, track));
            let name = crate::localized_format!("MIDI input for {}", track.name);
            let brightness = app.tcp_control_brightness();
            let (resp, fill) = header_selector_frame(&ui, r, ui.scope_id().with(("instrument_midi_in", track.id.0)), &input, true, &name, brightness);
            compact_route_label(ui.painter(), r.with_max_x(r.max.x - 7.0), &input, tcp_ink(t.text, fill, brightness));
            crate::mix_window::route_popup(app, &resp.on_hover_text(input), track.id, true);
        }
        // And under that, an instrument track's MIDI output; the I/O column keeps its own.
        if rows > 2 && track.kind == TrackKind::Instrument {
            let output = crate::mix_window::midi_output_selector(app, track);
            let name = crate::localized_format!("MIDI output for {}", track.name);
            let color = if output.missing { ui.visuals().warn_fg_color } else { t.text };
            let resp = header_selector(
                &ui,
                cell(2),
                ui.scope_id().with(("inst_midi_out", track.id.0)),
                &output.text,
                color,
                true,
                &name,
                app.tcp_control_brightness(),
            );
            crate::mix_window::midi_output_popup(app, &resp.on_hover_text(&output.tooltip), track.id);
        }
        return;
    }
    if col.starts_with("sends") && !soundcraft_mix::has_pan_and_sends(track.kind) {
        return;
    }
    let inserts = soundcraft_engine::cmd::INSERT_SECTIONS.iter().find(|s| s.id == col);
    let off = inserts.map_or(if col == "sends_ae" { 0 } else { 5 }, |s| s.first);
    let slot = if inserts.is_some() { crate::mix_window::insert_slot } else { crate::mix_window::send_slot };
    let n = match rows {
        0 => 0,
        1 | 2 => 5,
        _ => rows.min(5),
    };
    for i in 0..n {
        slot(app, &mut ui, track, off + i, if rows < 3 { square(i, 0) } else { cell(i) });
    }
    if rows == 2 {
        for i in 0..5 {
            ui.painter().rect_filled(square(i, 1), 1.5, crate::look::insert_send_surface(t.column_slot, tint, app.surface_brightness().empty_slots));
        }
    }
}
