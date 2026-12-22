//! The Mix window follows track folders: closing a folder takes its members' strips away, as in the
//! Edit window, a frame painted in the folder's colour encloses each folder's strip and its members, and the
//! button on a folder's strip opens and closes it from the keyboard. Only routing folders exist so
//! far; basic folders (#2202) will use the same membership these tests drive.

use egui::accesskit::{Role, Toggled};
use egui::epaint::{RectShape, Shape};
use egui::{Color32, Key, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::{Services, SoundApp};

const RHYTHM: [u8; 3] = [60, 120, 220];
const DRUMS: [u8; 3] = [230, 170, 40];

/// Keys and Bass at the top level; Drums (Kick, Snare) inside Rhythm with Bass.
fn mix() -> Harness<'static, SoundApp> {
    mix_sized(900.0)
}

fn mix_sized(height: f32) -> Harness<'static, SoundApp> {
    mix_at(height, 1.0)
}

/// The mix above at `ppp` pixels to the point.
fn mix_at(height: f32, ppp: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Snare", "Bass", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["Drums", "Bass"], "name": "Rhythm"})).unwrap();
    app.run("track.color", json!({"tracks": ["Rhythm"], "color": RHYTHM})).unwrap();
    app.run("track.color", json!({"tracks": ["Drums"], "color": DRUMS})).unwrap();
    harness_at(app, height, ppp)
}

fn harness(app: SoundApp, height: f32) -> Harness<'static, SoundApp> {
    harness_at(app, height, 1.0)
}

fn harness_at(mut app: SoundApp, height: f32, ppp: f32) -> Harness<'static, SoundApp> {
    app.run("window.mix", json!({})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder()
        .with_context_setup(soundcraft_ui_egui::framework::install_headless)
        .with_size(vec2(1400.0, height))
        .with_pixels_per_point(ppp)
        .build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    h.run_steps(4);
    h
}

fn set_narrow(h: &mut Harness<'_, SoundApp>, narrow: bool) {
    h.state_mut().ui.narrow_mix = narrow;
    h.run_steps(4);
}

/// The tracks with a strip in the Mix, read from their faders' names in the accessibility tree.
fn strips(h: &Harness<'_, SoundApp>) -> Vec<String> {
    h.get_all_by_role(Role::Slider).filter_map(|n| n.accesskit_node().label().and_then(|l| l.strip_suffix(" level").map(str::to_owned))).collect()
}

fn toggle(h: &mut Harness<'_, SoundApp>, folder: &str, open: bool) {
    h.state_mut().run("track.folder_toggle", json!({"track": folder, "open": open})).unwrap();
    h.run_steps(3);
}

/// A strip's column, full height, read from the lines painted down its edges: the light line just inside its left
/// edge and the border on its right, the nearest lines either side of its fader that run past the fader's ends.
/// The width isn't assumed, so the tests can compare it.
fn column(h: &Harness<'_, SoundApp>, track: &str) -> Rect {
    let fader = h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect();
    let reach = fader.y_range().expand(20.0);
    let edges: Vec<f32> = shapes(h)
        .into_iter()
        .filter_map(|s| match s {
            Shape::LineSegment { points: [a, b], .. } if (a.x - b.x).abs() < 0.01 && a.y.min(b.y) < reach.min && a.y.max(b.y) > reach.max => {
                Some(a.x)
            }
            _ => None,
        })
        .collect();
    let left = edges.iter().copied().filter(|x| *x < fader.min.x).fold(f32::NEG_INFINITY, f32::max) - 0.5;
    let right = edges.iter().copied().filter(|x| *x > fader.max.x).fold(f32::INFINITY, f32::min);
    assert!(left.is_finite() && right.is_finite(), "no painted edges round {track}'s strip");
    Rect::from_min_max(egui::pos2(left, f32::NEG_INFINITY), egui::pos2(right, f32::INFINITY))
}

/// The centre of a strip's fader, which sits inside that strip's column.
fn fader_x(h: &Harness<'_, SoundApp>, track: &str) -> f32 {
    h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect().center().x
}

/// Every painted shape, flattened out of shape lists.
fn shapes(h: &Harness<'_, SoundApp>) -> Vec<Shape> {
    fn flat(shape: &Shape, out: &mut Vec<Shape>) {
        match shape {
            Shape::Vec(list) => list.iter().for_each(|s| flat(s, out)),
            other => out.push(other.clone()),
        }
    }
    let mut out = Vec::new();
    h.output().shapes.iter().for_each(|c| flat(&c.shape, &mut out));
    out
}

/// The horizontal reach of the strips shown.
fn strips_reach(h: &Harness<'_, SoundApp>) -> egui::Rangef {
    let shown = strips(h);
    let (first, last) = (column(h, shown.first().unwrap()), column(h, shown.last().unwrap()));
    egui::Rangef::new(first.min.x, last.max.x)
}

/// The outline-only rectangles painted over the strips in a folder's colour and taller than 300 pt: only folder
/// frames are (the gutter round a nested frame is in the theme's border colour).
fn frame_outlines(h: &Harness<'_, SoundApp>) -> Vec<RectShape> {
    let reach = strips_reach(h);
    let session = h.state().engine.session();
    let folder_colours: Vec<Color32> =
        session.tracks.iter().filter(|t| t.is_folder()).map(|t| Color32::from_rgb(t.color[0], t.color[1], t.color[2])).collect();
    shapes(h)
        .into_iter()
        .filter_map(|s| match s {
            Shape::Rect(r)
                if r.fill.a() == 0
                    && r.stroke.width > 0.0
                    && folder_colours.contains(&r.stroke.color)
                    && r.rect.height() > 300.0
                    && reach.contains(r.rect.min.x)
                    && reach.contains(r.rect.max.x) =>
            {
                Some(r)
            }
            _ => None,
        })
        .collect()
}

/// The one painted frame whose horizontal reach covers exactly the strips `enclosed`, of all the strips shown.
fn frame_round(h: &Harness<'_, SoundApp>, enclosed: &[&str]) -> RectShape {
    let shown = strips(h);
    let found: Vec<RectShape> = frame_outlines(h)
        .into_iter()
        .filter(|f| shown.iter().all(|s| f.rect.x_range().contains(fader_x(h, s)) == enclosed.contains(&s.as_str())))
        .collect();
    assert_eq!(found.len(), 1, "want one painted frame round exactly {enclosed:?}, found {found:?}");
    found.into_iter().next().unwrap()
}

/// Rectangles of the strips' controls: every node in the Mix no wider than a strip, groups aside. The name plate,
/// the widest control, spans all but the strip's margins, so it is counted.
fn controls(h: &Harness<'_, SoundApp>) -> Vec<Rect> {
    let mix_left = h.get_all_by_role(Role::Slider).map(|n| n.rect().min.x).fold(f32::INFINITY, f32::min) - 4.0;
    let strip_w = soundcraft_ui_egui::mix_window::strip_width(h.state().ui.narrow_mix);
    h.root()
        .children_recursive()
        // The menu bar's titles sit above the Mix and are not a strip's controls.
        .filter(|n| !matches!(n.accesskit_node().role(), Role::Group | Role::MenuBar | Role::Menu | Role::MenuItem | Role::MenuItemCheckBox))
        .filter_map(|n| n.accesskit_node().bounding_box())
        .map(|b| Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32)))
        .filter(|r| r.min.x >= mix_left && r.width() > 0.0 && r.height() > 0.0 && r.width() <= strip_w + 0.5 && r.height() < 300.0)
        .collect()
}

/// Frame lines, as painted, never run across a control: each control is wholly inside or wholly outside the line.
fn assert_frames_clear_controls(h: &Harness<'_, SoundApp>, what: &str) {
    let controls = controls(h);
    assert!(controls.len() > 20, "{what}: too few controls found ({})", controls.len());
    for frame in frame_outlines(h) {
        let half = frame.stroke.width / 2.0;
        for c in &controls {
            let crosses = c.intersects(frame.rect.expand(half)) && !frame.rect.shrink(half).contains_rect(*c);
            assert!(!crosses, "{what}: the frame line {:?} crosses the control at {c:?}", frame.rect);
        }
    }
}

#[test]
fn members_of_a_closed_folder_have_no_strip_even_through_a_nested_folder() {
    let mut h = mix();
    assert_eq!(strips(&h), ["Rhythm", "Drums", "Kick", "Snare", "Bass", "Keys"]);

    toggle(&mut h, "Drums", false);
    assert_eq!(strips(&h), ["Rhythm", "Drums", "Bass", "Keys"], "a closed folder keeps its own strip, its bus fader");

    toggle(&mut h, "Drums", true);
    toggle(&mut h, "Rhythm", false);
    assert_eq!(strips(&h), ["Rhythm", "Keys"], "closing the outer folder takes the inner folder and its members too");
}

/// Puts `track` just before `before` in the track order and leaves membership as it is: a folder
/// split from its members, which `track.move` no longer makes but a document edited outside the
/// engine can hold.
fn move_before(h: &mut Harness<'_, SoundApp>, track: &str, before: &str) {
    let tracks = &mut h.state_mut().engine.session_mut().tracks;
    let moved = tracks.remove(tracks.iter().position(|t| t.name == track).unwrap());
    tracks.insert(tracks.iter().position(|t| t.name == before).unwrap(), moved);
    h.run_steps(3);
}

/// The frames as painted: each in its folder's colour, round exactly its folder's strip and its members, the inner one
/// strictly inside the outer on all four sides even where both end on the same strip, and clear of every control,
/// wide and narrow.
#[test]
fn painted_frames_enclose_exactly_their_members_and_nest_strictly() {
    let mut h = mix();
    // Bass first, so both frames end on Snare's strip: the inner one must still sit inside on the right.
    move_before(&mut h, "Bass", "Drums");
    assert_eq!(strips(&h), ["Rhythm", "Bass", "Drums", "Kick", "Snare", "Keys"]);
    for narrow in [false, true] {
        set_narrow(&mut h, narrow);
        let what = if narrow { "narrow" } else { "wide" };
        let rhythm = frame_round(&h, &["Rhythm", "Bass", "Drums", "Kick", "Snare"]);
        let drums = frame_round(&h, &["Drums", "Kick", "Snare"]);
        assert_eq!(rhythm.stroke.color, Color32::from_rgb(RHYTHM[0], RHYTHM[1], RHYTHM[2]), "{what}: Rhythm's frame colour");
        assert_eq!(drums.stroke.color, Color32::from_rgb(DRUMS[0], DRUMS[1], DRUMS[2]), "{what}: Drums' frame colour");
        let (o, i) = (rhythm.rect, drums.rect);
        let gap = (rhythm.stroke.width + drums.stroke.width) / 2.0;
        for (side, inside) in [("left", i.min.x - o.min.x), ("top", i.min.y - o.min.y), ("right", o.max.x - i.max.x), ("bottom", o.max.y - i.max.y)] {
            assert!(inside >= gap, "{what}: the nested frame's {side} line is {inside} pt in from its parent's, under the {gap} pt the lines need");
        }
        assert_frames_clear_controls(&h, what);
    }
}

/// A closed folder's frame holds only its own strip, inside its parent's frame. The strip's name plate says it is a
/// closed folder, so the frame adds no node of its own.
#[test]
fn a_closed_folders_frame_holds_only_its_strip_inside_its_parents() {
    let mut h = mix();
    toggle(&mut h, "Drums", false);
    assert_eq!(frame_outlines(&h).len(), 2, "Rhythm's frame and the closed Drums' own");
    let (rhythm, drums) = (frame_round(&h, &["Rhythm", "Drums", "Bass"]), frame_round(&h, &["Drums"]));
    assert!(rhythm.rect.contains_rect(drums.rect), "the closed folder's frame {:?} is outside its parent's {:?}", drums.rect, rhythm.rect);
    assert!(h.get_all_by_role(Role::Group).all(|n| !n.accesskit_node().label().unwrap_or_default().starts_with("Drums folder")));
}

/// A folder's strip moved after its members, or between them, keeps its button, and one frame still holds it with
/// its members, named for the members alone.
#[test]
fn a_folder_moved_among_its_members_keeps_its_button_and_one_frame_round_them() {
    let mut h = mix();
    move_before(&mut h, "Drums", "Bass");
    assert_eq!(strips(&h), ["Rhythm", "Kick", "Snare", "Drums", "Bass", "Keys"], "Drums now follows its members");
    let button = h.get_by_role_and_label(Role::Button, &button(true)).rect();
    assert!(column(&h, "Drums").x_range().contains(button.center().x), "the button is on the folder's strip");
    frame_round(&h, &["Kick", "Snare", "Drums"]);

    move_before(&mut h, "Drums", "Snare");
    assert_eq!(strips(&h), ["Rhythm", "Kick", "Drums", "Snare", "Bass", "Keys"], "Drums now sits between its members");
    frame_round(&h, &["Kick", "Drums", "Snare"]);
    assert!(h.query_by_role_and_label(Role::Group, "Drums folder: Kick, Snare").is_some(), "the frame names both members");
}

#[test]
fn a_track_between_a_folders_members_splits_its_frame_into_two_frames() {
    let mut h = mix();
    move_before(&mut h, "Keys", "Snare");
    assert_eq!(strips(&h), ["Rhythm", "Drums", "Kick", "Keys", "Snare", "Bass"]);

    for name in ["Drums folder: Kick", "Drums folder: Snare", "Rhythm folder: Drums, Kick", "Rhythm folder: Snare, Bass"] {
        assert!(h.query_by_role_and_label(Role::Group, name).is_some(), "no frame named {name:?}");
    }
    for enclosed in [&["Drums", "Kick"][..], &["Snare"], &["Rhythm", "Drums", "Kick"], &["Snare", "Bass"]] {
        frame_round(&h, enclosed);
    }
}

/// Six folders nested in one another, and a track outside them all: every folder gets an outline in its colour round
/// its strip and its members, inside its parent's and clear of every control, past the colour bands' rows and the
/// comments box over them too. None is left out or drawn another way. Its top, bottom and left lines are strictly
/// inside its parent's; all six end on the last strip, whose margin holds two lines side by side, so past the second
/// the right lines share the inner one. The track outside the folders keeps a plain strip's width.
#[test]
fn every_level_of_deep_nesting_gets_its_own_outline_inside_its_parents() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Solo"})).unwrap();
    app.run("track.new", json!({"name": "Leaf"})).unwrap();
    let names = ["F1", "F2", "F3", "F4", "F5", "F6"];
    let colours: Vec<[u8; 3]> = (0..6u8).map(|k| [20 + 40 * k, 200 - 30 * k, 90]).collect();
    let mut inner = "Leaf".to_owned();
    for (k, name) in names.iter().enumerate().rev() {
        app.run("track.move_to_new_folder", json!({"tracks": [inner], "name": name})).unwrap();
        app.run("track.color", json!({"tracks": [name], "color": colours[k]})).unwrap();
        inner = (*name).to_owned();
    }
    let mut h = harness(app, 900.0);
    // With comments shown, whose box runs down to the colour band, under the deepest frames' bottom lines.
    h.state_mut().run("view.mix_section", json!({"section": "comments"})).unwrap();
    assert_eq!(strips(&h), ["Solo", "F1", "F2", "F3", "F4", "F5", "F6", "Leaf"]);
    for narrow in [false, true] {
        set_narrow(&mut h, narrow);
        let what = if narrow { "narrow" } else { "wide" };
        let frames: Vec<RectShape> = (0..names.len())
            .map(|k| {
                let members: Vec<&str> = names[k..].iter().copied().chain(["Leaf"]).collect();
                let frame = frame_round(&h, &members);
                let c = colours[k];
                assert_eq!(frame.stroke.color, Color32::from_rgb(c[0], c[1], c[2]), "{what}: {}'s outline colour", names[k]);
                frame
            })
            .collect();
        for (k, pair) in frames.windows(2).enumerate() {
            let (o, i) = (pair[0].rect, pair[1].rect);
            let gap = (pair[0].stroke.width + pair[1].stroke.width) / 2.0;
            // The first two right lines sit side by side; the deeper ones share the second's place.
            let right_gap = if k == 0 { gap } else { 0.0 };
            for (side, inside, want) in [
                ("left", i.min.x - o.min.x, gap),
                ("top", i.min.y - o.min.y, gap),
                ("right", o.max.x - i.max.x, right_gap),
                ("bottom", o.max.y - i.max.y, gap),
            ] {
                assert!(inside >= want, "{what}: a nested outline's {side} line is {inside} pt in from its parent's, under {want} pt");
            }
        }
        let plain = soundcraft_ui_egui::mix_window::strip_width(narrow);
        assert!((column(&h, "Solo").width() - plain).abs() < 0.5, "{what}: a strip outside the folders is {} pt wide", column(&h, "Solo").width());
        assert_frames_clear_controls(&h, what);
    }
}

/// A session of `Solo`, `depth` folders nested in one another round `Leaf`, and `Tail` after them, or with `depth` 0
/// the same strips as plain tracks of the same names, so the two Mixes have the same strips in the same order.
fn nested(depth: usize, folders: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    let names: Vec<String> = (1..=depth).map(|k| format!("F{k}")).collect();
    if folders {
        for name in ["Solo", "Leaf", "Tail"] {
            app.run("track.new", json!({"name": name})).unwrap();
        }
        let mut inner = "Leaf".to_owned();
        for name in names.iter().rev() {
            app.run("track.move_to_new_folder", json!({"tracks": [inner], "name": name})).unwrap();
            inner = name.clone();
        }
    } else {
        for name in std::iter::once("Solo").chain(names.iter().map(String::as_str)).chain(["Leaf", "Tail"]) {
            app.run("track.new", json!({"name": name})).unwrap();
        }
    }
    let mut h = harness(app, 900.0);
    h.state_mut().run("view.mix_section", json!({"section": "comments"})).unwrap();
    h.run_steps(4);
    h
}

/// Framing folders never moves a strip or widens the Mix, however deep they nest: with one, three and six folders
/// nested in one another, every strip's column, and so the strips' whole reach, is where it is when the same strips
/// sit in no folder, with Track Color shown and hidden, wide and narrow; and every frame's top and bottom lines
/// still keep a row of their own inside its parent's.
#[test]
fn nested_folders_never_move_the_strips_or_widen_the_mix() {
    for depth in [1, 3, 6] {
        let (mut framed, mut plain) = (nested(depth, true), nested(depth, false));
        assert_eq!(strips(&framed), strips(&plain), "depth {depth}: the same strips in the same order");
        for color in [true, false] {
            for narrow in [false, true] {
                for h in [&mut framed, &mut plain] {
                    set_narrow(h, narrow);
                    let shown = h.state().ui.mix_views.iter().any(|v| v == "color");
                    if shown != color {
                        h.state_mut().run("view.mix_section", json!({"section": "color"})).unwrap();
                        h.run_steps(4);
                    }
                }
                let what = format!("depth {depth}, colour {color}, narrow {narrow}");
                // Each frame round the next, outermost (widest) first: every top and bottom line keeps a row of its own.
                let mut frames = frame_outlines(&framed);
                assert_eq!(frames.len(), depth, "{what}: one frame a folder");
                frames.sort_by(|a, b| b.rect.width().total_cmp(&a.rect.width()));
                for pair in frames.windows(2) {
                    let (o, i) = (pair[0].rect, pair[1].rect);
                    let gap = (pair[0].stroke.width + pair[1].stroke.width) / 2.0;
                    assert!(o.contains_rect(i), "{what}: the frame {i:?} isn't inside its parent's {o:?}");
                    for (side, inside) in [("top", i.min.y - o.min.y), ("bottom", o.max.y - i.max.y)] {
                        assert!(inside >= gap, "{what}: a nested frame's {side} line is {inside} pt in from its parent's, under {gap} pt");
                    }
                }
                for track in strips(&plain) {
                    let (f, p) = (column(&framed, &track), column(&plain, &track));
                    assert!(
                        (f.min.x - p.min.x).abs() < 0.5 && (f.max.x - p.max.x).abs() < 0.5,
                        "{what}: {track}'s strip runs {:?} in folders, {:?} outside them",
                        f.x_range(),
                        p.x_range()
                    );
                }
                let (f, p) = (strips_reach(&framed), strips_reach(&plain));
                assert!((f.span() - p.span()).abs() < 0.5, "{what}: the strips reach {f:?} in folders, {p:?} outside them");
                assert_frames_clear_controls(&framed, &what);
            }
        }
    }
}

/// The folder button's accessible name: the folder's name and whether it is open.
fn button(open: bool) -> String {
    format!("Drums folder, {}", if open { "open" } else { "closed" })
}

#[test]
fn the_folder_button_opens_and_closes_its_folder_from_the_keyboard() {
    let mut h = mix();
    assert_eq!(h.get_by_role_and_label(Role::Button, &button(true)).accesskit_node().toggled(), Some(Toggled::True));
    assert!(column(&h, "Drums").x_range().contains(h.get_by_role_and_label(Role::Button, &button(true)).rect().center().x));
    let folder_buttons = h.get_all_by_role(Role::Button).filter(|n| n.accesskit_node().label().unwrap_or_default().contains(" folder, ")).count();
    assert_eq!(folder_buttons, 2, "Rhythm and Drums have one; tracks don't");

    assert!(mark_points_down(&h, &button(true)), "an open folder's button shows the open mark");
    h.get_by_role_and_label(Role::Button, &button(true)).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert!(!h.state().engine.session().tracks.iter().any(|t| t.name == "Drums" && t.folder_open), "Enter closed the folder");
    let closed_name = button(false);
    let closed = h.get_by_role_and_label(Role::Button, &closed_name);
    assert_eq!(closed.accesskit_node().toggled(), Some(Toggled::False));
    assert!(closed.is_focused(), "focus stays on the button");
    assert!(!mark_points_down(&h, &closed_name), "a closed folder's button shows the closed mark");
    assert!(!strips(&h).contains(&"Kick".to_owned()));

    h.key_press(Key::Space);
    h.run_steps(3);
    assert_eq!(h.get_by_role_and_label(Role::Button, &button(true)).accesskit_node().toggled(), Some(Toggled::True), "Space opened it again");
    assert!(strips(&h).contains(&"Kick".to_owned()));
    assert!(mark_points_down(&h, &button(true)), "opened again, the button shows the open mark");
}

/// A focused folder button's ring shows whole: nothing painted after it fills any of the band it reaches out
/// round the button, the volume readout beside it included.
#[test]
fn a_focused_folder_buttons_ring_shows_whole() {
    let mut h = mix();
    h.get_by_role_and_label(Role::Button, &button(true)).focus();
    h.run_steps(2);
    let b = h.get_by_role_and_label(Role::Button, &button(true)).rect();
    let painted = shapes(&h);
    let is_ring = |s: &Shape| matches!(s, Shape::Rect(r) if r.fill == Color32::TRANSPARENT && r.rect == b.expand(1.0) && r.stroke.width > 0.0);
    let ring_at = painted.iter().position(is_ring).expect("the focused button's ring");
    let Shape::Rect(ring) = &painted[ring_at] else { unreachable!() };
    let outer = ring.rect.expand(ring.stroke.width);
    for later in &painted[ring_at + 1..] {
        if let Shape::Rect(r) = later {
            let over = r.rect.intersect(outer);
            let covers = r.fill.a() > 0 && over.is_positive() && !b.contains_rect(over);
            assert!(!covers, "{:?} filled over the ring round {b:?}, painted after it", r.rect);
        }
    }
}

/// Whether the mark painted on the named folder button points down, wider than it is tall (open), rather than right,
/// taller than it is wide (closed).
fn mark_points_down(h: &Harness<'_, SoundApp>, name: &str) -> bool {
    let b = h.get_by_role_and_label(Role::Button, name).rect();
    let marks: Vec<Rect> = shapes(h)
        .into_iter()
        .filter_map(|s| match s {
            Shape::Path(p) if p.closed && p.points.iter().all(|q| b.contains(*q)) => Some(Rect::from_points(&p.points)),
            _ => None,
        })
        .collect();
    assert_eq!(marks.len(), 1, "want one mark on {name:?}, found {marks:?}");
    marks[0].width() > marks[0].height()
}

/// Each strip's own name node says which folder it sits in, the nearest first, and a folder's strip says it is a
/// folder and whether it is open, so membership doesn't rest on the frame's colour.
#[test]
fn each_strip_names_its_folder_and_a_folder_strip_says_whether_it_is_open() {
    let mut h = mix();
    let description = |h: &Harness<'_, SoundApp>, track: &str| {
        let x = fader_x(h, track);
        h.get_all_by_role_and_label(Role::Button, &format!("{track} track name"))
            .find(|n| n.rect().x_range().contains(x))
            .unwrap_or_else(|| panic!("no name node on {track}'s strip"))
            .accesskit_node()
            .description()
            .map(|d| d.to_string())
    };
    assert_eq!(description(&h, "Kick").as_deref(), Some("In folder Drums, inside Rhythm"));
    assert_eq!(description(&h, "Bass").as_deref(), Some("In folder Rhythm"));
    assert_eq!(description(&h, "Keys"), None);
    assert_eq!(description(&h, "Rhythm").as_deref(), Some("Folder, open"));
    assert_eq!(description(&h, "Drums").as_deref(), Some("Folder, open. In folder Rhythm"));
    toggle(&mut h, "Drums", false);
    assert_eq!(description(&h, "Drums").as_deref(), Some("Folder, closed. In folder Rhythm"));
}

/// In a window too short for the strips' controls, the Mix scrolls down to their bottom rows instead
/// of cutting them off.
#[test]
fn a_mix_window_shorter_than_its_strips_scrolls_down_to_them() {
    let mut h = mix_sized(520.0);
    let fader = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::Slider, "Keys level").rect();
    let before = fader(&h);
    h.event(egui::Event::PointerMoved(egui::pos2(before.center().x, 250.0)));
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -400.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    assert!(fader(&h).center().y < before.center().y - 10.0, "the strips did not scroll up: {before:?} then {:?}", fader(&h));
}

/// At any window height every fader still ends above its volume readout, the folder strip's narrowed one
/// included, whatever the sections above it need, scrolling if the window is short.
#[test]
fn a_fader_never_runs_into_its_volume_readout() {
    for height in [560.0, 620.0, 700.0, 900.0] {
        let mut h = mix_sized(height);
        h.run_steps(4);
        for track in ["Rhythm", "Drums", "Kick", "Snare", "Bass", "Keys"] {
            let fader = h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect();
            // The readout's click area: the unnamed 15 pt row below the fader, in the same strip.
            let readout = h
                .root()
                .children_recursive()
                .filter(|n| n.accesskit_node().label().is_none())
                .filter_map(|n| n.accesskit_node().bounding_box())
                .find(|r| (r.x0..r.x1).contains(&f64::from(fader.center().x)) && (r.y1 - r.y0 - 15.0).abs() < 0.5 && r.y0 > f64::from(fader.min.y))
                .expect("the volume readout");
            assert!(f64::from(fader.max.y) <= readout.y0, "at {height} pt, {track}'s fader {fader:?} runs into its readout at {}", readout.y0);
        }
    }
}

/// Turning Track Color on in a short Mix makes room for its bands in the very frame it shows them: no fader runs into
/// its volume readout while the strips wait to be measured again.
#[test]
fn showing_track_color_never_runs_a_fader_into_its_readout() {
    let mut h = mix_sized(560.0);
    h.state_mut().run("view.mix_section", json!({"section": "color"})).unwrap();
    h.run_steps(6);
    assert!(!h.state().ui.mix_views.iter().any(|v| v == "color"), "Track Color is hidden");
    h.state_mut().run("view.mix_section", json!({"section": "color"})).unwrap();
    h.step();
    assert!(h.state().ui.mix_views.iter().any(|v| v == "color"), "Track Color is shown");
    for track in ["Rhythm", "Drums", "Kick", "Snare", "Bass", "Keys"] {
        let fader = h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect();
        let readout = h
            .root()
            .children_recursive()
            .filter(|n| n.accesskit_node().label().is_none())
            .filter_map(|n| n.accesskit_node().bounding_box())
            .find(|r| (r.x0..r.x1).contains(&f64::from(fader.center().x)) && (r.y1 - r.y0 - 15.0).abs() < 0.5 && r.y0 > f64::from(fader.min.y))
            .expect("the volume readout");
        assert!(f64::from(fader.max.y) <= readout.y0, "{track}'s fader {fader:?} runs into its readout at {}", readout.y0);
    }
}

/// The comments box sits in the middle of what is painted down its strip's sides, as far from the line on its left
/// (the strip's edge, or a frame's line) as from the one on its right: on a strip outside any folder, on a folder's
/// first strip and on members ending frames one and two folders deep, wide and narrow. At two pixels to the point,
/// where every edge falls on a pixel, so rounding can't hide half a point either way.
#[test]
fn the_comments_box_is_centred_between_the_lines_down_its_strip() {
    let mut h = mix_at(900.0, 2.0);
    h.state_mut().run("view.mix_section", json!({"section": "comments"})).unwrap();
    h.run_steps(4);
    for narrow in [false, true] {
        set_narrow(&mut h, narrow);
        for track in ["Keys", "Rhythm", "Drums", "Snare", "Bass"] {
            let strip = column(&h, track);
            let field = h.get_by_label(&format!("Comments for {track}")).rect();
            // The inner edges of every vertical line painted down the strip beside the box: a line segment or a
            // frame's side.
            let mut sides: Vec<(f32, f32)> = Vec::new();
            for shape in shapes(&h) {
                match shape {
                    Shape::LineSegment { points: [a, b], stroke }
                        if (a.x - b.x).abs() < 0.01 && a.y.min(b.y) <= field.min.y && a.y.max(b.y) >= field.max.y =>
                    {
                        sides.push((a.x - stroke.width / 2.0, a.x + stroke.width / 2.0));
                    }
                    Shape::Rect(r)
                        if r.fill.a() == 0
                            && r.stroke.width > 0.0
                            && r.rect.y_range().contains(field.min.y)
                            && r.rect.y_range().contains(field.max.y) =>
                    {
                        let w = r.stroke.width / 2.0;
                        sides.push((r.rect.min.x - w, r.rect.min.x + w));
                        sides.push((r.rect.max.x - w, r.rect.max.x + w));
                    }
                    _ => {}
                }
            }
            let inside = |x: f32| x >= strip.min.x - 0.01 && x <= strip.max.x + 0.01;
            let left = sides.iter().filter(|(_, b)| inside(*b) && *b <= field.min.x).map(|s| s.1).fold(strip.min.x, f32::max);
            let right = sides.iter().filter(|(a, _)| inside(*a) && *a >= field.max.x).map(|s| s.0).fold(strip.max.x, f32::min);
            let (l, r) = (field.min.x - left, right - field.max.x);
            assert!(l > 0.0 && r > 0.0, "narrow {narrow}, {track}: the box {field:?} touches a line ({left}, {right})");
            assert!(
                (l - r).abs() < 0.25,
                "narrow {narrow}, {track}: the box is {l} pt from the line on its left and {r} pt from the one on its right"
            );
        }
    }
}
