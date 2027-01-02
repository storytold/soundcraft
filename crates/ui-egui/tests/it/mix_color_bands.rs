//! With Track Color shown, every Mix strip has a band in its track's colour across its top and its foot, so
//! strips can be told apart by colour from across the room. A member's band starts at its outer
//! edge with the colours of the folders round it, outermost first. Without Track Color, only a folder's strip keeps
//! a bar at its top.

use egui::epaint::Shape;
use egui::{Color32, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use serde_json::json;
use soundcraft_ui_egui::mix_window::strip_width;
use soundcraft_ui_egui::{Services, SoundApp};

/// Kick and Keys at the top level, Snare inside the Drums folder, each in its own colour, with comments shown.
const COLOURS: [(&str, [u8; 3]); 4] = [("Kick", [220, 60, 50]), ("Keys", [40, 170, 120]), ("Drums", [230, 170, 40]), ("Snare", [90, 110, 230])];

fn mix() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Snare", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Snare"], "name": "Drums"})).unwrap();
    for (name, colour) in COLOURS {
        app.run("track.color", json!({"tracks": [name], "color": colour})).unwrap();
    }
    harness(app)
}

/// `app` in the Mix window with comments shown.
fn harness(app: SoundApp) -> Harness<'static, SoundApp> {
    harness_wide(app, 1400.0)
}

/// `app` in the Mix window with comments shown, `width` points wide.
fn harness_wide(mut app: SoundApp, width: f32) -> Harness<'static, SoundApp> {
    app.run("window.mix", json!({})).unwrap();
    app.run("view.mix_section", json!({"section": "comments"})).unwrap();
    assert!(app.ui.mix_views.iter().any(|v| v == "color"), "Track Color is shown by default");
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(width, 1000.0)).build_ui_state(
        |ui, app: &mut SoundApp| {
            app.logic(ui.ctx());
            app.ui(ui);
        },
        app,
    );
    h.run_steps(6);
    h
}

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

fn rect_of(h: &Harness<'_, SoundApp>, label: &str) -> Rect {
    h.get_by_label(label).rect()
}

/// The thin bands painted in `colour` across nearly the whole width of the strip whose fader is `track`'s, top first.
fn bands(h: &Harness<'_, SoundApp>, track: &str, colour: [u8; 3], narrow: bool) -> Vec<Rect> {
    let fill = Color32::from_rgb(colour[0], colour[1], colour[2]);
    let fader = rect_of(h, &format!("{track} level"));
    let mut found: Vec<Rect> = shapes(h)
        .into_iter()
        .filter_map(|s| match s {
            Shape::Rect(r)
                if r.fill == fill
                    && r.rect.height() < 8.0
                    && r.rect.width() > strip_width(narrow) - 4.0
                    && r.rect.x_range().contains(fader.center().x) =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| a.min.y.total_cmp(&b.min.y));
    found
}

/// Every strip, plain, folder or folder member, has a band in its own colour above all its controls and one below
/// its comments box, in wide and narrow strips.
#[test]
fn every_strip_has_its_colour_across_its_top_and_its_foot() {
    let mut h = mix();
    for narrow in [false, true] {
        h.state_mut().ui.narrow_mix = narrow;
        h.run_steps(6);
        for (track, colour) in COLOURS {
            let found = bands(&h, track, colour, narrow);
            let fader = rect_of(&h, &format!("{track} level"));
            let top_control = rect_of(&h, &format!("Output for {track}"));
            let comments = rect_of(&h, &format!("Comments for {track}"));
            let what = format!("{track}, narrow {narrow}");
            let top = found.iter().find(|b| b.max.y <= top_control.min.y && b.max.y <= fader.min.y);
            let foot = found.iter().find(|b| b.min.y >= comments.max.y);
            assert!(top.is_some(), "{what}: no band in its colour above its controls: {found:?}");
            assert!(foot.is_some(), "{what}: no band in its colour below its comments: {found:?}");
        }
    }
}

/// Hiding Track Color takes the bands away, except a folder strip's top bar, which marks it as a folder.
#[test]
fn hiding_track_color_leaves_only_the_folders_top_bar() {
    let mut h = mix();
    h.state_mut().run("view.mix_section", json!({"section": "color"})).unwrap();
    h.run_steps(4);
    for (track, colour) in COLOURS {
        let found = bands(&h, track, colour, false);
        let top_control = rect_of(&h, &format!("Output for {track}"));
        if track == "Drums" {
            assert!(found.len() == 1 && found[0].max.y <= top_control.min.y, "the folder keeps only its top bar: {found:?}");
        } else {
            assert!(found.is_empty(), "{track} shows a colour band with Track Color hidden: {found:?}");
        }
    }
}

fn colour(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

/// The rows of the band across the top (`top`) or the foot of `track`'s strip, outer edge first: the thin rects
/// painted across the strip's whole width above its controls or below its comments, gutters included.
fn band_rows(h: &Harness<'_, SoundApp>, track: &str, top: bool) -> Vec<(Rect, Color32)> {
    let fader = rect_of(h, &format!("{track} level"));
    let top_control = rect_of(h, &format!("Output for {track}"));
    let comments = rect_of(h, &format!("Comments for {track}"));
    let mut rows: Vec<(Rect, Color32)> = shapes(h)
        .into_iter()
        .filter_map(|s| match s {
            Shape::Rect(r)
                if r.rect.height() < 8.0
                    && r.rect.width() > strip_width(false) - 4.0
                    && r.rect.x_range().contains(fader.center().x)
                    && if top { r.rect.max.y <= top_control.min.y } else { r.rect.min.y >= comments.max.y - 0.5 } =>
            {
                Some((r.rect, r.fill))
            }
            _ => None,
        })
        .collect();
    rows.sort_by(|a, b| if top { a.0.min.y.total_cmp(&b.0.min.y) } else { b.0.max.y.total_cmp(&a.0.max.y) });
    rows
}

/// The colours a band shows from its outer edge in, each run of rows in one colour counted once.
fn runs(rows: &[(Rect, Color32)]) -> Vec<Color32> {
    let mut out: Vec<Color32> = Vec::new();
    for (_, c) in rows {
        if out.last() != Some(c) {
            out.push(*c);
        }
    }
    out
}

/// A plain strip's and a folder's own band are all their own colour; a
/// member's starts at its outer edge with its folder's colour, then its own, a gutter in neither colour between them so
/// alike colours still read apart.
#[test]
fn a_members_band_starts_with_its_folders_colour_at_the_outer_edge() {
    let h = mix();
    for top in [true, false] {
        for (track, own) in COLOURS {
            let rows = band_rows(&h, track, top);
            let what = format!("{track}, {} band", if top { "top" } else { "foot" });
            let shown = runs(&rows);
            if track == "Snare" {
                let (folder, gutter) = (colour(COLOURS[2].1), shown.get(1).copied());
                assert_eq!(shown.first(), Some(&folder), "{what} doesn't start with its folder's colour: {shown:?}");
                assert_eq!(shown.last(), Some(&colour(own)), "{what} doesn't end in its own colour: {shown:?}");
                assert!(gutter.is_some_and(|g| g != folder && g != colour(own)), "{what} has no gutter between its rows: {shown:?}");
            } else {
                assert_eq!(shown, vec![colour(own)], "{what} shows more than its own colour");
            }
        }
    }
}

/// Nested deeper than a band has rows for, a strip's band shows the outermost folders, outermost first, then its own
/// colour, so each folder keeps the same row on every strip it holds: Lead, four folders deep, shows the first,
/// second and third, as F4's strip does.
#[test]
fn a_deeply_nested_band_shows_the_outermost_folders() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Lead"})).unwrap();
    let mut inner = "Lead".to_string();
    for name in ["F4", "F3", "F2", "F1"] {
        app.run("track.move_to_new_folder", json!({"tracks": [inner], "name": name})).unwrap();
        inner = name.to_string();
    }
    let palette = [("F1", [200, 40, 40]), ("F2", [40, 160, 60]), ("F3", [50, 90, 220]), ("F4", [220, 180, 30]), ("Lead", [170, 60, 200])];
    for (name, c) in palette {
        app.run("track.color", json!({"tracks": [name], "color": c})).unwrap();
    }
    let h = harness(app);
    let known = |c: &Color32| palette.iter().any(|(_, p)| colour(*p) == *c);
    let shown: Vec<Color32> = runs(&band_rows(&h, "Lead", true)).into_iter().filter(known).collect();
    let expected: Vec<Color32> = [0, 1, 2, 4].iter().map(|k| colour(palette[*k].1)).collect();
    assert_eq!(shown, expected, "Lead's band doesn't show F1, F2 and F3, then its own colour");
    let f4: Vec<Color32> = runs(&band_rows(&h, "F4", true)).into_iter().filter(known).collect();
    assert_eq!(f4[..3], expected[..3], "F4's strip shows its folders in other rows than its member's");
}

/// However deep a track is nested, the comments box that runs down to its foot band stays clear of the bottom lines
/// of the frames round it: Leaf, seventeen folders deep.
#[test]
fn the_comments_box_stays_clear_of_deep_frames() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Leaf"})).unwrap();
    let mut inner = "Leaf".to_string();
    for k in (1..=17).rev() {
        let name = format!("F{k}");
        app.run("track.move_to_new_folder", json!({"tracks": [inner], "name": name})).unwrap();
        inner = name;
    }
    let h = harness_wide(app, 3600.0);
    let comments = rect_of(&h, "Comments for Leaf");
    for shape in shapes(&h) {
        if let Shape::Rect(r) = shape
            && r.fill.a() == 0
            && r.stroke.width > 0.0
            && r.rect.height() > 300.0
            && r.rect.x_range().intersects(comments.x_range())
        {
            let line = egui::Rangef::new(r.rect.max.y - r.stroke.width / 2.0, r.rect.max.y + r.stroke.width / 2.0);
            assert!(!line.intersects(comments.y_range()), "a frame's bottom line at {line:?} crosses the comments box {comments:?}");
        }
    }
}

/// The colour painted last at `p` by the rects and rect outlines the Mix draws, if any covers it.
fn painted_at(h: &Harness<'_, SoundApp>, p: egui::Pos2) -> Option<Color32> {
    let mut top = None;
    for shape in shapes(h) {
        let Shape::Rect(r) = shape else { continue };
        if r.fill.a() > 0 && r.rect.contains(p) {
            top = Some(r.fill);
        }
        let w = r.stroke.width;
        if w > 0.0 {
            let (outer, inner) = match r.stroke_kind {
                egui::StrokeKind::Inside => (r.rect, r.rect.shrink(w)),
                egui::StrokeKind::Middle => (r.rect.expand(w / 2.0), r.rect.shrink(w / 2.0)),
                egui::StrokeKind::Outside => (r.rect.expand(w), r.rect),
            };
            if outer.contains(p) && !inner.contains(p) {
                top = Some(r.stroke.color);
            }
        }
    }
    top
}

/// Each folder's row of a member's bands shows that folder's colour all the way down, frames painted: a nested
/// folder's frame runs along its own row, not across its parent's. F1 > F2 > Lead, each in its own colour.
#[test]
fn each_folders_row_shows_its_colour_with_the_frames_painted() {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Lead"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["Lead"], "name": "F2"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["F2"], "name": "F1"})).unwrap();
    let palette = [("F1", [200, 40, 40]), ("F2", [40, 160, 60]), ("Lead", [170, 60, 200])];
    for (name, c) in palette {
        app.run("track.color", json!({"tracks": [name], "color": c})).unwrap();
    }
    let h = harness(app);
    assert_folder_rows(&h, "Lead", &palette[..2]);
}

/// The rows of `track`'s top and foot bands for each of `folders` (name and colour) show that folder's colour all the
/// way down, at the strip's middle, with every frame painted.
fn assert_folder_rows(h: &Harness<'_, SoundApp>, track: &str, folders: &[(&str, [u8; 3])]) {
    let x = rect_of(h, &format!("{track} level")).center().x;
    for top in [true, false] {
        let rows = band_rows(h, track, top);
        for (name, c) in folders {
            let want = colour(*c);
            let row = rows.iter().find(|(_, fill)| *fill == want).unwrap_or_else(|| panic!("{track}'s band has no {name} row")).0;
            // Clear of the half-point gutters that part the rows.
            let mut y = row.min.y + 0.55;
            while y < row.max.y - 0.5 {
                let got = painted_at(h, egui::pos2(x, y));
                let band = if top { "top" } else { "foot" };
                assert_eq!(got, Some(want), "{track}'s {band} band: {name}'s row shows another colour at y {y} (row {row:?})");
                y += 0.25;
            }
        }
    }
}

/// The folders' rows line up with their frames however the frames fall: round a folder's strip and its members,
/// round a closed folder's strip alone, split by a track between a folder's members, and six folders deep.
#[test]
fn the_folders_rows_line_up_with_closed_split_and_deep_frames() {
    const RHYTHM: (&str, [u8; 3]) = ("Rhythm", [60, 120, 220]);
    const DRUMS: (&str, [u8; 3]) = ("Drums", [230, 170, 40]);
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for (name, c) in [("Kick", [200, 60, 60]), ("Snare", [90, 200, 90]), ("Bass", [150, 80, 200]), ("Keys", [40, 170, 170])] {
        app.run("track.new", json!({"name": name})).unwrap();
        app.run("track.color", json!({"tracks": [name], "color": c})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["Drums", "Bass"], "name": "Rhythm"})).unwrap();
    for (name, c) in [RHYTHM, DRUMS] {
        app.run("track.color", json!({"tracks": [name], "color": c})).unwrap();
    }
    let mut h = harness(app);
    for track in ["Kick", "Snare"] {
        assert_folder_rows(&h, track, &[RHYTHM, DRUMS]);
    }
    for track in ["Drums", "Bass"] {
        assert_folder_rows(&h, track, &[RHYTHM]);
    }

    // Drums closed: its frame holds only its own strip, inside Rhythm's.
    h.state_mut().run("track.folder_toggle", json!({"track": "Drums", "open": false})).unwrap();
    h.run_steps(4);
    for track in ["Drums", "Bass"] {
        assert_folder_rows(&h, track, &[RHYTHM]);
    }

    // Open again, with Keys moved between Kick and Snare: Drums' and Rhythm's frames each split in two.
    h.state_mut().run("track.folder_toggle", json!({"track": "Drums", "open": true})).unwrap();
    let at = |h: &Harness<'_, SoundApp>, name: &str| h.state().engine.session().tracks.iter().position(|t| t.name == name).unwrap();
    let (from, to) = (at(&h, "Keys"), at(&h, "Snare"));
    h.state_mut().run("track.move", json!({"track": "Keys", "to": if from < to { to - 1 } else { to }})).unwrap();
    h.run_steps(4);
    for track in ["Kick", "Snare"] {
        assert_folder_rows(&h, track, &[RHYTHM, DRUMS]);
    }

    // Six folders deep: the bands show the three outermost, each row along its frame.
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    app.run("track.new", json!({"name": "Leaf"})).unwrap();
    let deep: Vec<(String, [u8; 3])> = (1..=6u8).map(|k| (format!("F{k}"), [20 + 35 * k, 210 - 30 * k, 60 + 20 * k])).collect();
    let mut inner = "Leaf".to_owned();
    for (name, c) in deep.iter().rev() {
        app.run("track.move_to_new_folder", json!({"tracks": [inner], "name": name})).unwrap();
        app.run("track.color", json!({"tracks": [name], "color": c})).unwrap();
        inner.clone_from(name);
    }
    let h = harness(app);
    let outer: Vec<(&str, [u8; 3])> = deep.iter().take(3).map(|(n, c)| (n.as_str(), *c)).collect();
    assert_folder_rows(&h, "Leaf", &outer);
}

/// Selecting a track changes its name plate alone: the rest of its strip is painted as before.
#[test]
fn selecting_a_track_changes_only_its_name_plate() {
    let mut h = mix();
    let plate = rect_of(&h, "Keys track name");
    let fader = rect_of(&h, "Keys level");
    let body = egui::pos2(fader.center().x, plate.min.y - 3.0);
    let body_mesh = |h: &Harness<'_, SoundApp>| {
        let meshes = shapes(h).into_iter().filter_map(|s| match s {
            Shape::Mesh(m) if m.calc_bounds().contains(body) => Some(m.vertices.iter().map(|v| v.color).collect::<Vec<_>>()),
            _ => None,
        });
        meshes.collect::<Vec<_>>()
    };
    let corner = plate.min + vec2(3.0, 3.0);
    let (before, plain) = (body_mesh(&h), painted_at(&h, corner));
    h.get_by_label("Keys track name").click();
    h.run_steps(4);
    assert_eq!(h.state().engine.session().edit.selected_tracks.len(), 1);
    assert!(!before.is_empty() && body_mesh(&h) == before, "the strip's body changed");
    assert_ne!(painted_at(&h, corner), plain, "the name plate shows the selection");
}

/// A click on a strip's colour, at its top or its foot, selects its track as a click on its name does, Shift and all.
/// The top band still does when the strips are scrolled down under it.
#[test]
fn clicking_a_colour_band_selects_its_track() {
    let mut h = mix();
    let selected = |h: &Harness<'_, SoundApp>| -> Vec<String> {
        let s = h.state().engine.session();
        s.tracks.iter().filter(|t| s.edit.selected_tracks.contains(&t.id)).map(|t| t.name.clone()).collect()
    };
    let click = |h: &mut Harness<'_, SoundApp>, at: egui::Pos2, modifiers: egui::Modifiers| {
        h.event(egui::Event::ModifiersChanged(modifiers));
        h.event(egui::Event::PointerMoved(at));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        }
        h.run_steps(3);
        h.event(egui::Event::ModifiersChanged(egui::Modifiers::NONE));
    };
    for k in [0, 1] {
        for (name, colour) in [COLOURS[0], COLOURS[1]] {
            let band = bands(&h, name, colour, false)[k];
            click(&mut h, band.center(), egui::Modifiers::NONE);
            assert_eq!(selected(&h), [name], "band {k}");
        }
    }
    let kick = bands(&h, "Kick", COLOURS[0].1, false)[0].center();
    click(&mut h, kick, egui::Modifiers::SHIFT);
    assert!(selected(&h).len() > 1 && selected(&h).contains(&"Kick".to_owned()), "{:?}", selected(&h));

    h.set_size(vec2(1400.0, 500.0));
    h.run_steps(6);
    h.event(egui::Event::PointerMoved(rect_of(&h, "Kick level").center_top() - vec2(0.0, 100.0)));
    let before = rect_of(&h, "Kick level").min.y;
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: vec2(0.0, -200.0),
        modifiers: egui::Modifiers::NONE,
        phase: egui::TouchPhase::Move,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    assert!(rect_of(&h, "Kick level").min.y < before - 10.0, "the strips scrolled");
    click(&mut h, kick, egui::Modifiers::NONE);
    assert_eq!(selected(&h), ["Kick"], "under it the strips are scrolled");
}
