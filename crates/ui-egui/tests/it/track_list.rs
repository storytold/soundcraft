//! Dragging rows in the Tracks list reorders the tracks (#170); a click still selects.

use egui::{DragAndDrop, Event, PointerButton, Pos2, RawInput, Rect, Shape, ViewportId, ViewportInfo, epaint::ClippedShape, pos2, vec2};
use serde_json::json;
use soundcraft_model::TrackId;
use soundcraft_ui_egui::{MainWindow, Services, SoundApp};

struct Rig {
    ctx: egui::Context,
    app: SoundApp,
    shapes: Vec<ClippedShape>,
    modifiers: egui::Modifiers,
}

impl Rig {
    fn new() -> Rig {
        Self::with_tracks(6)
    }

    fn with_tracks(count: usize) -> Self {
        let mut engine = soundcraft_engine::Engine::default();
        engine.execute("track.new", &json!({"count": count})).unwrap();
        let mut r = Rig {
            ctx: egui::Context::default(),
            app: SoundApp::new(engine, None, Services::default()),
            shapes: Vec::new(),
            modifiers: Default::default(),
        };
        soundcraft_ui_egui::framework::install_headless(&r.ctx);
        for _ in 0..4 {
            r.frame(vec![]);
        }
        r
    }

    fn frame(&mut self, events: Vec<Event>) {
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0))), events, ..Default::default() };
        let mut out = self.ctx.run_ui(raw, |ui| {
            self.app.logic(ui.ctx());
            self.app.ui(ui);
        });
        out.textures_delta.clear();
        self.shapes = out.shapes;
    }

    fn tracks_frame(&mut self, viewport_id: ViewportId, focused: bool, events: Vec<Event>) {
        let mix = ViewportId::from_hash_of("soundcraft.mix");
        let viewports = [(ViewportId::ROOT, ViewportInfo::default()), (mix, ViewportInfo { parent: Some(ViewportId::ROOT), ..Default::default() })]
            .into_iter()
            .collect();
        let raw = RawInput {
            viewport_id,
            viewports,
            focused,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(320.0, 450.0))),
            events,
            ..Default::default()
        };
        let mut out = self.ctx.run_ui(raw, |ui| soundcraft_ui_egui::panels::tracks_and_groups(&mut self.app, ui, MainWindow::Edit));
        out.textures_delta.clear();
        self.shapes = out.shapes;
    }

    fn embedded_tracks_frame(&mut self, events: Vec<Event>) {
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 1000.0)));
        let raw = RawInput { screen_rect, events, ..Default::default() };
        let mut out = self.ctx.run_ui(raw, |ui| {
            let edit_rect = Rect::from_min_size(ui.min_rect().min, vec2(620.0, 400.0));
            let mut edit_ui = ui.new_child(egui::UiBuilder::new().id_salt("edit").max_rect(edit_rect));
            soundcraft_ui_egui::docking::show(&mut self.app, &mut edit_ui, MainWindow::Edit);
            let mix = egui::ViewportBuilder::default().with_title("Mix");
            // Use egui's embedded viewport window, with fixed geometry to separate the two sets of rows.
            egui::Window::from_viewport(ViewportId::from_hash_of("soundcraft.mix"), mix)
                .fixed_pos(pos2(720.0, 80.0))
                .fixed_size(vec2(620.0, 420.0))
                .show(ui.ctx(), |ui| {
                    assert_eq!(ui.ctx().viewport_id(), ViewportId::ROOT);
                    soundcraft_ui_egui::docking::show(&mut self.app, ui, MainWindow::Mix);
                });
        });
        out.textures_delta.clear();
        self.shapes = out.shapes;
    }

    fn order(&self) -> Vec<TrackId> {
        self.app.engine.session().tracks.iter().map(|t| t.id).collect()
    }

    /// Centre of the Tracks list row naming the track at session index `i`.
    fn row(&self, i: usize) -> Pos2 {
        let name = &self.app.engine.session().tracks[i].name;
        self.shapes
            .iter()
            .find_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text() == name && t.pos.x < 150.0 => {
                    Some(pos2(t.pos.x + 20.0, t.galley.rect.translate(t.pos.to_vec2()).center().y))
                }
                _ => None,
            })
            .expect("row not in the Tracks list")
    }

    fn text_x(&self, name: &str) -> f32 {
        self.shapes
            .iter()
            .find_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text() == name && t.pos.x < 150.0 => Some(t.pos.x),
                _ => None,
            })
            .expect("text not in the Tracks list")
    }

    /// The visibility dot on `name`'s row of the Tracks list.
    fn dot(&self, name: &str) -> Pos2 {
        let y = self
            .shapes
            .iter()
            .find_map(|c| match &c.shape {
                Shape::Text(t) if t.galley.text() == name && t.pos.x < 150.0 => Some(t.galley.rect.translate(t.pos.to_vec2()).center().y),
                _ => None,
            })
            .expect("text not in the Tracks list");
        self.shapes
            .iter()
            .find_map(|c| match &c.shape {
                Shape::Circle(dot) if dot.center.x < 150.0 && (dot.center.y - y).abs() < 2.0 => Some(dot.center),
                _ => None,
            })
            .expect("no visibility dot on the row")
    }

    fn press(&mut self, at: Pos2, pressed: bool) {
        self.frame(vec![
            Event::ModifiersChanged(self.modifiers),
            Event::PointerMoved(at),
            Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers: self.modifiers },
        ]);
    }

    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.press(from, true);
        for k in 1..=6 {
            self.frame(vec![Event::PointerMoved(from.lerp(to, k as f32 / 6.0))]);
        }
        self.press(to, false);
        self.frame(vec![]);
    }
}

#[test]
fn dragging_a_track_list_row_moves_the_track_to_the_gap_it_is_dropped_in() {
    let mut r = Rig::new();
    let ids = r.order();
    let (from, lower_half_of_fifth) = (r.row(0), r.row(4) + vec2(0.0, 5.0));
    r.drag(from, lower_half_of_fifth);
    assert_eq!(r.order(), vec![ids[1], ids[2], ids[3], ids[4], ids[0], ids[5]]);
    let (from, upper_half_of_second) = (r.row(5), r.row(1) - vec2(0.0, 5.0));
    r.drag(from, upper_half_of_second);
    assert_eq!(r.order(), vec![ids[1], ids[5], ids[2], ids[3], ids[4], ids[0]]);
    let (from, own_lower_half) = (r.row(2), r.row(2) + vec2(0.0, 8.0));
    r.drag(from, own_lower_half);
    assert_eq!(r.order(), vec![ids[1], ids[5], ids[2], ids[3], ids[4], ids[0]]);
}

#[test]
fn the_other_tracks_viewport_leaves_the_source_drag_alone() {
    let edit = ViewportId::ROOT;
    let mix = ViewportId::from_hash_of("soundcraft.mix");
    for (origin_loses_focus, releases_in_mix) in [(false, false), (true, false), (false, true)] {
        let mut r = Rig::new();
        r.tracks_frame(mix, false, vec![]);
        for _ in 0..3 {
            r.tracks_frame(edit, true, vec![]);
        }
        let order = r.order();
        let undo_before = r.app.engine.undo_history().len();
        let grab = r.row(0);
        let drop = r.row(4) + vec2(0.0, 5.0);
        let button = |pos, pressed| {
            vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]
        };
        r.tracks_frame(edit, true, button(grab, true));
        r.tracks_frame(edit, true, vec![Event::PointerMoved(drop)]);
        assert!(DragAndDrop::has_any_payload(&r.ctx), "the source Tracks panel started a drag");

        r.tracks_frame(mix, false, vec![Event::PointerMoved(drop)]);
        assert!(DragAndDrop::has_any_payload(&r.ctx), "drawing the unfocused Mix Tracks panel must leave the drag active");
        assert_eq!(r.order(), order);
        assert_eq!(r.app.engine.undo_history().len(), undo_before);

        if origin_loses_focus {
            r.tracks_frame(edit, false, vec![]);
            assert!(!DragAndDrop::has_any_payload(&r.ctx), "focus loss in the source cancels the drag");
        } else if releases_in_mix {
            r.tracks_frame(mix, true, button(drop, false));
            assert_eq!(r.order(), order, "the other window cannot commit the source drag");
        }
        r.tracks_frame(edit, true, button(drop, false));
        assert!(!DragAndDrop::has_any_payload(&r.ctx));
        if origin_loses_focus || releases_in_mix {
            assert_eq!(r.order(), order);
            assert_eq!(r.app.engine.undo_history().len(), undo_before);
        } else {
            assert_eq!(r.order(), vec![order[1], order[2], order[3], order[4], order[0], order[5]]);
            assert_eq!(r.app.engine.undo_history().len(), undo_before + 1);
            assert!(r.app.engine.undo());
            assert_eq!(r.order(), order);
        }
    }
}

#[test]
fn embedded_mix_track_reordering_keeps_the_edit_list_still() {
    let mut r = Rig::with_tracks(54);
    for _ in 0..4 {
        r.embedded_tracks_frame(vec![]);
    }
    let (edit_view, edit_before) = r.list_rows(0.0);
    let (mix_view, mix_before) = r.list_rows(720.0);
    assert!(edit_before.len() >= 5 && mix_before.len() >= 5);
    assert!(edit_view.max.x < mix_view.min.x, "the panes share a viewport but have disjoint horizontal bounds");
    let order = r.order();
    let (source, grab) = mix_before[0];
    let held = pos2(grab.x, mix_view.max.y + 8.0);
    assert!(held.y > edit_view.max.y && edit_before.len() < order.len(), "both lists can scroll down at this pointer position");
    let undo_before = r.app.engine.undo_history().len();
    let button = |pos, pressed| {
        vec![Event::PointerMoved(pos), Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE }]
    };

    r.embedded_tracks_frame(button(grab, true));
    r.embedded_tracks_frame(vec![Event::PointerMoved(held)]);
    assert!(DragAndDrop::has_any_payload(&r.ctx), "the Mix Tracks pane started a drag");
    for _ in 0..36 {
        r.embedded_tracks_frame(vec![]);
    }
    assert_eq!(r.list_rows(0.0).1, edit_before, "the Edit Tracks pane must not scroll");
    let (mix_view, mix_after) = r.list_rows(720.0);
    assert_ne!(mix_after[0].0, mix_before[0].0, "the Mix Tracks pane must scroll");
    assert_eq!(r.order(), order);
    assert_eq!(r.app.engine.undo_history().len(), undo_before);
    r.assert_drop_marker_inside(mix_view);

    // Let the last queued edge scroll settle before measuring the release gap.
    r.embedded_tracks_frame(vec![Event::PointerMoved(pos2(grab.x, mix_view.center().y))]);
    r.embedded_tracks_frame(vec![]);
    let (mix_view, mix_rows) = r.list_rows(720.0);
    assert_eq!(r.list_rows(0.0).1, edit_before, "settling the Mix scroll leaves the Edit list alone");

    // Edit is still at the start of the same uniformly spaced, unfiltered track list.
    // Project its clamped pointer onto that row pitch, including the first offscreen row.
    assert!(edit_before.iter().zip(&order).all(|((id, _), expected)| id == expected));
    let edit_first = edit_before[0].1.y;
    let edit_pitch = edit_before[1].1.y - edit_first;
    assert!(edit_pitch > 0.0);
    let (drop, mix_gap) = mix_rows
        .windows(2)
        .find_map(|pair| {
            let (_, above) = pair[0];
            let (below, next) = pair[1];
            let y = (above.y + next.y) * 0.5;
            let edit_y = y.clamp(edit_view.min.y, edit_view.max.y);
            let edit_gap = (((edit_y - edit_first) / edit_pitch).floor() as isize + 1).clamp(0, order.len() as isize) as usize;
            let mix_gap = order.iter().position(|id| *id == below).unwrap();
            (y > mix_view.min.y + 24.0 && y < mix_view.max.y - 24.0 && mix_gap.abs_diff(edit_gap) >= 2).then_some((pos2(next.x, y), mix_gap))
        })
        .expect("Mix must have an interior release gap that differs from the Edit pane's clamped gap");

    let source_index = order.iter().position(|id| *id == source).unwrap();
    let mut expected = order.clone();
    expected.remove(source_index);
    expected.insert(mix_gap - usize::from(mix_gap > source_index), source);
    r.embedded_tracks_frame(button(drop, false));
    assert_eq!(r.order(), expected, "only the Mix pane's gap determines the drop");
    assert_eq!(r.app.engine.undo_history().len(), undo_before + 1);
    assert!(r.app.engine.undo());
    assert_eq!(r.order(), order);
}

#[derive(Clone, Copy, Debug)]
enum Surface {
    List,
    Nameplate,
}

impl Rig {
    fn visible_rows(&self, surface: Surface) -> (Rect, Vec<(TrackId, Pos2)>) {
        match surface {
            Surface::List => self.list_rows(0.0),
            Surface::Nameplate => {
                let [_, top, right, bottom] = self.app.edit_layout.timeline;
                let rows = &self.app.edit_layout.rows;
                let view = Rect::from_min_max(pos2(rows[0].1[0], top), pos2(right, bottom));
                let visible =
                    rows.iter().map(|(id, r)| (TrackId(*id), pos2(r[0] + 40.0, r[1] + 8.0))).filter(|(_, point)| view.contains(*point)).collect();
                (view, visible)
            }
        }
    }

    fn list_rows(&self, left: f32) -> (Rect, Vec<(TrackId, Pos2)>) {
        let mut view = Rect::NOTHING;
        let mut rows = Vec::new();
        let tracks = &self.app.engine.session().tracks;
        for c in &self.shapes {
            let Shape::Text(t) = &c.shape else { continue };
            if !(left..left + 150.0).contains(&t.pos.x) || !c.clip_rect.is_positive() {
                continue;
            }
            let Some(track) = tracks.iter().find(|track| t.galley.text() == track.name) else { continue };
            let p = pos2(t.pos.x + 20.0, t.galley.rect.translate(t.pos.to_vec2()).center().y);
            view = view.union(c.clip_rect);
            if c.clip_rect.contains(p) {
                rows.push((track.id, p));
            }
        }
        rows.sort_unstable_by(|a, b| a.1.y.total_cmp(&b.1.y));
        (view, rows)
    }

    fn assert_drop_marker_inside(&self, view: Rect) {
        let accent = soundcraft_ui_egui::theme::Tokens::current().accent;
        assert!(
            self.shapes.iter().any(|c| match &c.shape {
                Shape::LineSegment { points: [a, b], stroke } => {
                    stroke.color == accent
                        && stroke.width == 2.0
                        && b.x - a.x > 100.0
                        && (a.x - view.min.x).abs() < 2.0
                        && view.y_range().contains(a.y)
                        && c.clip_rect.y_range().contains(a.y)
                }
                _ => false,
            }),
            "no reorder marker inside {view:?}"
        );
    }
}

#[test]
fn holding_past_each_track_view_edge_scrolls_and_drops_once() {
    for surface in [Surface::List, Surface::Nameplate] {
        let mut r = Rig::with_tracks(54);
        let order = r.order();
        for down in [true, false] {
            let (view, before) = r.visible_rows(surface);
            assert!(before.len() >= 5, "{surface:?}: {before:?}");
            let (track, grab) = before[if down { 0 } else { before.len() - 1 }];
            let selection = [track, before[before.len() / 2].0];
            r.app.run("edit.select", json!({"tracks": selection})).unwrap();
            r.frame(vec![]);
            let selected = r.app.engine.session().edit.selected_tracks.clone();
            assert_eq!(selected.len(), selection.len());
            assert!(selection.iter().all(|id| selected.contains(id)));
            let undo_before = r.app.engine.undo_history().len();
            let y = if down { view.max.y + 8.0 } else { view.min.y - 8.0 };
            let drop = pos2(grab.x, y);
            r.press(grab, true);
            r.frame(vec![Event::PointerMoved(drop)]);
            for _ in 0..70 {
                r.frame(vec![]);
            }

            let (view, after_scroll) = r.visible_rows(surface);
            assert_ne!(after_scroll.first().map(|row| row.0), before.first().map(|row| row.0), "{surface:?}, down={down}");
            assert!(!after_scroll.iter().any(|row| row.0 == track), "{surface:?}, down={down}: source still in view");
            assert_eq!(r.order(), order, "holding does not reorder tracks");
            assert_eq!(r.app.engine.session().edit.selected_tracks, selected);
            assert_eq!(r.app.engine.undo_history().len(), undo_before);
            r.assert_drop_marker_inside(view);

            r.press(drop, false);
            r.frame(vec![]);
            let reordered = r.order();
            let moved = reordered.iter().position(|id| *id == track).unwrap();
            let old_edge = if down { before.last().unwrap().0 } else { before[0].0 };
            let edge = reordered.iter().position(|id| *id == old_edge).unwrap();
            assert!(if down { moved > edge } else { moved < edge }, "{surface:?}, down={down}: drop did not reach newly exposed tracks");
            assert_eq!(r.app.engine.session().edit.selected_tracks, selected);
            assert_eq!(r.app.engine.undo_history().len(), undo_before + 1);
            assert!(r.app.engine.undo());
            assert_eq!(r.order(), order);
            r.frame(vec![]);
        }
    }
}

#[test]
fn dragging_down_at_the_edit_wheel_limit_does_not_scroll_back_up() {
    let mut r = Rig::with_tracks(54);
    let order = r.order();
    let (view, _) = r.visible_rows(Surface::Nameplate);
    let wheel_down = || {
        vec![
            Event::PointerMoved(view.center()),
            Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: vec2(0.0, -2000.0),
                modifiers: egui::Modifiers::NONE,
                phase: egui::TouchPhase::Move,
                source: egui::MouseWheelSource::Unknown,
            },
        ]
    };
    for _ in 0..8 {
        r.frame(wheel_down());
    }
    let bottom = r.app.edit_layout.scroll_y;
    r.frame(wheel_down());
    assert_eq!(r.app.edit_layout.scroll_y, bottom, "the wheel has reached the bottom");
    assert!(bottom > 0.0 && r.app.edit_layout.rows.last().unwrap().1[3] < view.max.y, "the wheel reached the padding below the last track");

    let (view, rows) = r.visible_rows(Surface::Nameplate);
    let (track, grab) = rows[rows.len() - 2];
    let undo_before = r.app.engine.undo_history().len();
    let drop = pos2(grab.x, view.max.y + 8.0);
    r.press(grab, true);
    r.frame(vec![Event::PointerMoved(drop)]);
    for _ in 0..4 {
        assert_eq!(r.app.edit_layout.scroll_y, bottom, "downward edge dragging must stay at the wheel's bottom");
        r.frame(vec![]);
    }
    r.assert_drop_marker_inside(view);
    assert_eq!(r.order(), order);

    r.press(drop, false);
    r.frame(vec![]);
    assert_eq!(r.order().last(), Some(&track));
    assert_eq!(r.app.engine.undo_history().len(), undo_before + 1);
    assert!(r.app.engine.undo());
    assert_eq!(r.order(), order);
}

#[test]
fn clicking_a_track_list_row_still_selects_the_track() {
    let mut r = Rig::new();
    let at = r.row(2);
    r.press(at, true);
    r.press(at, false);
    assert_eq!(r.app.engine.session().edit.selected_tracks, vec![r.order()[2]]);
}

#[test]
fn a_track_inside_a_folder_is_indented_in_the_track_list() {
    let mut r = Rig::new();
    let child = r.order()[1];
    let child_name = r.app.engine.session().track(child).unwrap().name.clone();
    r.app.run("track.move_to_new_folder", json!({"tracks": [child.0], "name": "Folder"})).unwrap();
    r.frame(vec![]);
    let folder = r.app.engine.session().tracks.iter().find(|track| track.is_folder()).unwrap();

    assert!(r.text_x(&child_name) > r.text_x(&folder.name), "child is not indented under the folder");
}

/// #2020: a nested row shifts as a whole, its visibility dot with its name, and a click on the dot
/// where it is drawn still hides the track.
#[test]
fn a_nested_rows_visibility_dot_moves_with_it_and_still_hides_the_track() {
    let mut r = Rig::new();
    let child = r.order()[1];
    let child_name = r.app.engine.session().track(child).unwrap().name.clone();
    r.app.run("track.move_to_new_folder", json!({"tracks": [child.0], "name": "Folder"})).unwrap();
    r.frame(vec![]);
    let folder = r.app.engine.session().tracks.iter().find(|track| track.is_folder()).unwrap().name.clone();

    let at = r.dot(&child_name);
    assert!(at.x > r.dot(&folder).x, "the nested row's dot is not indented under the folder's");
    r.press(at, true);
    r.press(at, false);
    assert!(r.app.engine.session().track(child).unwrap().hidden, "clicking the drawn dot did not hide the track");
}

impl Rig {
    /// Whether the Tracks list has a row naming `name`.
    fn listed(&self, name: &str) -> bool {
        self.shapes.iter().any(|c| matches!(&c.shape, Shape::Text(t) if t.galley.text() == name && t.pos.x < 150.0))
    }

    /// Track names in session order.
    fn names(&self) -> Vec<String> {
        self.app.engine.session().tracks.iter().map(|t| t.name.clone()).collect()
    }

    fn click(&mut self, at: Pos2) {
        self.press(at, true);
        self.press(at, false);
        self.frame(vec![]);
    }
}

/// Puts the tracks at session indices 1 and 2 in "Inner", and "Inner" in "Outer", returning the
/// two member names.
fn nested_folders(r: &mut Rig) -> [String; 2] {
    let names = r.names();
    let members = [names[1].clone(), names[2].clone()];
    r.app.run("track.move_to_new_folder", json!({"tracks": [members[0], members[1]], "name": "Inner"})).unwrap();
    r.app.run("track.move_to_new_folder", json!({"tracks": ["Inner"], "name": "Outer"})).unwrap();
    r.frame(vec![]);
    members
}

/// The Tracks list follows the folder state the Edit window sets, and its own arrow sets it:
/// a closed folder's members, at any depth, have no row, and the folder's row stays.
#[test]
fn the_tracks_list_leaves_out_closed_folder_members_and_its_arrow_opens_and_closes_folders() {
    let mut r = Rig::new();
    let [a, b] = nested_folders(&mut r);
    assert!(r.listed(&a) && r.listed(&b) && r.listed("Inner"), "open folders list their members");

    // Closed from elsewhere (the Edit window header runs this same command): the list follows.
    r.app.run("track.folder_toggle", json!({"track": "Inner", "open": false})).unwrap();
    r.frame(vec![]);
    assert!(!r.listed(&a) && !r.listed(&b), "a closed folder's members left the list");
    assert!(r.listed("Inner") && r.listed("Outer"));

    // The outer folder's arrow, just right of its visibility dot, closes it: its open subfolder
    // goes too.
    r.app.run("track.folder_toggle", json!({"track": "Inner", "open": true})).unwrap();
    r.frame(vec![]);
    let arrow = r.dot("Outer") + vec2(11.0, 0.0);
    r.click(arrow);
    let outer_open = |r: &Rig| r.app.engine.session().track_by_name("Outer").unwrap().folder_open;
    assert!(!outer_open(&r), "the arrow closed the folder for every view");
    assert!(!r.listed("Inner") && !r.listed(&a), "members of an open folder inside a closed one left the list");
    r.click(arrow);
    assert!(outer_open(&r) && r.listed("Inner") && r.listed(&a), "the arrow opened it again");
}

/// With a closed folder's members left out, a row dropped just below the folder lands after
/// those members, not among them.
#[test]
fn dropping_a_row_below_a_closed_folder_lands_after_its_members() {
    let mut r = Rig::new();
    let [a, b] = nested_folders(&mut r);
    r.app.run("track.folder_toggle", json!({"track": "Outer", "open": false})).unwrap();
    r.frame(vec![]);
    let first = r.names()[0].clone();
    let below_outer = r.dot("Outer") + vec2(30.0, 5.0);
    r.drag(r.dot(&first) + vec2(30.0, 0.0), below_outer);
    let names = r.names();
    let at = |n: &str| names.iter().position(|x| x == n).unwrap();
    assert!(at(&first) > at(&a) && at(&first) > at(&b), "the moved track landed among the hidden members: {names:?}");
    assert!(at(&first) > at("Outer") && at(&first) > at("Inner"));
}

/// Dropping a closed folder's row in the gap just below itself leaves the session as it was, rather
/// than moving the folder after its own hidden members.
#[test]
fn dropping_a_closed_folder_just_below_itself_moves_nothing() {
    let mut r = Rig::new();
    nested_folders(&mut r);
    r.app.run("track.folder_toggle", json!({"track": "Outer", "open": false})).unwrap();
    r.frame(vec![]);
    let before = r.order();
    let undo_before = r.app.engine.undo_history().len();
    let outer = r.row(r.names().iter().position(|n| n == "Outer").unwrap());
    r.drag(outer, outer + vec2(0.0, 8.0));
    assert_eq!(r.order(), before, "the drop moved a track");
    assert_eq!(r.app.engine.undo_history().len(), undo_before);
}

/// A Shift-click range in the list covers only the rows it lists: the hidden members of a closed
/// folder between the two rows are not selected.
#[test]
fn a_shift_click_range_in_the_tracks_list_skips_closed_folder_members() {
    let mut r = Rig::new();
    let [a, b] = nested_folders(&mut r);
    r.app.run("track.folder_toggle", json!({"track": "Inner", "open": false})).unwrap();
    r.frame(vec![]);
    let names = r.names();
    let (first, last) = (names[0].clone(), names.last().unwrap().clone());
    r.click(r.dot(&first) + vec2(30.0, 0.0));
    r.modifiers = egui::Modifiers::SHIFT;
    r.click(r.dot(&last) + vec2(30.0, 0.0));
    r.modifiers = egui::Modifiers::NONE;
    let s = r.app.engine.session();
    let selected: Vec<&str> = s.edit.selected_tracks.iter().filter_map(|t| s.track(*t)).map(|t| t.name.as_str()).collect();
    assert!(selected.contains(&first.as_str()) && selected.contains(&last.as_str()) && selected.contains(&"Inner"), "{selected:?}");
    assert!(!selected.contains(&a.as_str()) && !selected.contains(&b.as_str()), "hidden members were selected: {selected:?}");
}

#[test]
fn deeply_nested_tracks_keep_indenting_past_six_folders() {
    let mut r = Rig::new();
    let child = r.order()[1];
    let child_name = r.app.engine.session().track(child).unwrap().name.clone();
    r.app.run("track.move_to_new_folder", json!({"tracks": [child.0], "name": "Folder 1"})).unwrap();

    let mut parent = r.app.engine.session().tracks.iter().find(|track| track.name == "Folder 1").unwrap().id;
    for depth in 2..=7 {
        r.app.run("track.move_to_new_folder", json!({"tracks": [parent.0], "name": format!("Folder {depth}")})).unwrap();
        parent = r.app.engine.session().tracks.iter().find(|track| track.name == format!("Folder {depth}")).unwrap().id;
    }
    r.frame(vec![]);

    // "Folder 1" is the child's own folder and the seventh level; "Folder 7" is the outermost.
    assert_eq!(r.app.engine.session().track(parent).unwrap().name, "Folder 7");
    assert!(r.text_x(&child_name) > r.text_x("Folder 1"), "deeply nested child is not indented under its own folder");
    assert!(r.text_x("Folder 1") > r.text_x("Folder 2"), "each level indents further");
}
