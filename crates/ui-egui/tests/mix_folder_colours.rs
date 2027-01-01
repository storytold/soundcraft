//! The colours a folder's Mix strip paints, read from real frames in both themes, wide and narrow: its comments,
//! name, name plate when selected, folder button and the button's focus ring. Only routing folders exist so far.
//!
//! Its own test binary, as `mix_strip_layout.rs` and `mix_instrument_contrast.rs` are: the palette is process-wide,
//! so switching themes here would race the shared `it` binary's tests. The tests in this file take turns.

use egui::accesskit::Role;
use egui::epaint::Shape;
use egui::{Color32, Key, Rect, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::mix_window::strip_width;
use soundcraft_ui_egui::theme::Tokens;
use soundcraft_ui_egui::{Services, SoundApp};

static PALETTE: std::sync::Mutex<()> = std::sync::Mutex::new(());

const RHYTHM: [u8; 3] = [60, 120, 220];
const DRUMS: [u8; 3] = [230, 170, 40];

/// Keys and Bass at the top level; Drums (Kick, Snare) inside Rhythm with Bass.
fn mix() -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Snare", "Bass", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("track.move_to_new_folder", json!({"tracks": ["Kick", "Snare"], "name": "Drums"})).unwrap();
    app.run("track.move_to_new_folder", json!({"tracks": ["Drums", "Bass"], "name": "Rhythm"})).unwrap();
    app.run("track.color", json!({"tracks": ["Rhythm"], "color": RHYTHM})).unwrap();
    app.run("track.color", json!({"tracks": ["Drums"], "color": DRUMS})).unwrap();
    app.run("window.mix", json!({})).unwrap();
    app.engine.session_mut().edit.selected_tracks.clear();
    let mut h = Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, 900.0)).build_ui_state(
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

/// A strip's column, full height: its fader starts 4 pt in from the column's left edge.
fn column(h: &Harness<'_, SoundApp>, track: &str) -> Rect {
    let x = h.get_by_role_and_label(Role::Slider, &format!("{track} level")).rect().min.x - 4.0;
    Rect::from_min_max(egui::pos2(x, f32::NEG_INFINITY), egui::pos2(x + strip_width(h.state().ui.narrow_mix), f32::INFINITY))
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

/// The folder button's accessible name: the folder's name and whether it is open.
fn button(open: bool) -> String {
    format!("Drums folder, {}", if open { "open" } else { "closed" })
}

fn focused_label(h: &Harness<'_, SoundApp>) -> Option<String> {
    h.root().children_recursive().find(|n| n.is_focused()).and_then(|n| n.accesskit_node().label().map(|l| l.to_string()))
}

/// The folder strip's fader comes just before the button in the strip's order, so Tab reaches the button from it and
/// Shift+Tab comes back to it from the control after. Focused, the button has a ring that stands out 3:1 from the
/// strip in both themes, wide and narrow.
#[test]
fn tab_and_shift_tab_reach_the_folder_button_and_its_focus_ring_shows() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    for (theme, tokens) in [("dark", Tokens::DARK), ("light", Tokens::LIGHT)] {
        h.state_mut().run("ui.theme", json!({"mode": theme})).unwrap();
        for narrow in [false, true] {
            set_narrow(&mut h, narrow);
            let what = format!("{theme} {}", if narrow { "narrow" } else { "wide" });
            h.get_by_role_and_label(Role::Slider, "Drums level").focus();
            h.run_steps(2);
            h.key_press(Key::Tab);
            h.run_steps(2);
            assert_eq!(focused_label(&h).as_deref(), Some(button(true).as_str()), "{what}: Tab from the fader");
            h.key_press(Key::Tab);
            h.run_steps(2);
            assert_ne!(focused_label(&h).as_deref(), Some(button(true).as_str()), "{what}: Tab moves on past the button");
            h.key_press_modifiers(egui::Modifiers::SHIFT, Key::Tab);
            h.run_steps(2);
            assert_eq!(focused_label(&h).as_deref(), Some(button(true).as_str()), "{what}: Shift+Tab comes back to it");

            let b = h.get_by_role_and_label(Role::Button, &button(true)).rect();
            let ring = shapes(&h)
                .into_iter()
                .find_map(|s| match s {
                    // The ring runs just outside the button.
                    Shape::Rect(r)
                        if r.fill.a() == 0 && (r.rect.min - b.expand(1.0).min).length() < 0.6 && (r.rect.max - b.expand(1.0).max).length() < 0.6 =>
                    {
                        Some(r)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{what}: no focus ring round the button"));
            let ratio = contrast(ring.stroke.color, tokens.rack().body);
            assert!(ratio >= 3.0, "{what}: the focus ring {:?} has {ratio:.2}:1 on the strip", ring.stroke.color);
        }
    }
}

/// WCAG contrast ratio.
fn contrast(a: Color32, b: Color32) -> f32 {
    let lum = |c: Color32| {
        let lin = |v: u8| {
            let v = f32::from(v) / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        };
        0.2126 * lin(c.r()) + 0.7152 * lin(c.g()) + 0.0722 * lin(c.b())
    };
    let (a, b) = (lum(a), lum(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// A painted text inside `within`, and the smallest opaque rectangle or gradient under its centre: what it is read
/// against. Of a gradient's colours, the one the text reads worst on.
fn text_on(h: &Harness<'_, SoundApp>, text: &str, within: Rect) -> (Color32, Color32, Rect) {
    text_where(h, text, within, |t| t == text)
}

/// A strip's painted name, what it is read on and its name control's place, whatever the fonts of the machine let fit: the name itself, or its shortened form, which
/// starts with the name's first letter. Read against what is under it like [`text_on`].
fn name_on(h: &Harness<'_, SoundApp>, name: &str, within: Rect) -> (Color32, Color32, Rect) {
    let plate = h
        .get_all_by_role_and_label(Role::Button, &format!("{name} track name"))
        .map(|n| n.rect())
        .find(|r| within.x_range().contains(r.center().x))
        .unwrap_or_else(|| panic!("no name plate for {name:?}"));
    let first = name.chars().next().unwrap().to_string();
    let (ink, under, _) = text_where(h, name, plate, |t| t.starts_with(&first));
    (ink, under, plate)
}

fn text_where(h: &Harness<'_, SoundApp>, text: &str, within: Rect, matches: impl Fn(&str) -> bool) -> (Color32, Color32, Rect) {
    let all = shapes(h);
    let t = all
        .iter()
        .find_map(|s| match s {
            Shape::Text(t) if matches(&t.galley.job.text) && within.contains(t.visual_bounding_rect().center()) => Some(t.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no painted {text:?}"));
    let at = t.visual_bounding_rect().center();
    let ink = t.override_text_color.unwrap_or(t.galley.job.sections[0].format.color);
    let under = all
        .iter()
        .filter_map(|s| match s {
            Shape::Rect(r) if r.fill.a() == 255 && r.rect.contains(at) => Some((r.fill, r.rect)),
            Shape::Mesh(m) if m.calc_bounds().contains(at) && m.vertices.iter().all(|v| v.color.a() == 255) => {
                let worst = m.vertices.iter().map(|v| v.color).min_by(|a, b| contrast(ink, *a).total_cmp(&contrast(ink, *b)))?;
                Some((worst, m.calc_bounds()))
            }
            _ => None,
        })
        .min_by(|a, b| a.1.area().total_cmp(&b.1.area()))
        .unwrap_or_else(|| panic!("nothing painted under {text:?}"));
    (ink, under.0, under.1)
}

/// The colours actually painted on a folder's strip: its comments on the folder's colour and its name on
/// a plate of the strip's grey at 4.5:1, its button's mark at 3:1 on the button, and, selected, its name on a plate of its own.
/// In both themes, wide and narrow, for a light and a dark folder colour.
#[test]
fn a_folder_strips_painted_colours_read_in_both_themes_and_widths() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    h.state_mut().run("view.mix_section", json!({"section": "comments"})).unwrap();
    h.state_mut().run("track.comments", json!({"track": "Drums", "comments": "kit bus"})).unwrap();
    h.state_mut().run("track.comments", json!({"track": "Rhythm", "comments": "groove"})).unwrap();
    for theme in ["dark", "light"] {
        h.state_mut().run("ui.theme", json!({"mode": theme})).unwrap();
        for narrow in [false, true] {
            set_narrow(&mut h, narrow);
            for (folder, colour, comment) in [("Drums", DRUMS, "kit bus"), ("Rhythm", RHYTHM, "groove")] {
                let fill = Color32::from_rgb(colour[0], colour[1], colour[2]);
                let what = format!("{theme} {} {folder}", if narrow { "narrow" } else { "wide" });
                for selected in [false, true] {
                    let id = h.state().engine.session().tracks.iter().find(|t| t.name == folder).unwrap().id;
                    h.state_mut().engine.session_mut().edit.selected_tracks = if selected { vec![id] } else { vec![] };
                    h.run_steps(3);
                    let col = column(&h, folder);
                    let (ink, under, _) = text_on(&h, comment, col);
                    // A shade darker than the folder's colour round it.
                    assert!(
                        under != Tokens::current().rack().body && contrast(under, fill) < 1.5,
                        "{what}: the comments box is {under:?} on {fill:?}"
                    );
                    assert!(contrast(ink, under) >= 4.5, "{what}: comments {:.2}:1", contrast(ink, under));
                    let (ink, under, _) = name_on(&h, folder, col);
                    assert!(contrast(ink, under) >= 4.5, "{what} selected={selected}: name {:.2}:1", contrast(ink, under));
                    if selected {
                        assert_eq!(under, Tokens::current().name_field_sel, "{what}: a selected folder's name has the selection plate");
                    } else {
                        assert_eq!(under, Tokens::current().rack().ground, "{what}: an unselected name stands on the grey of the strip's sections");
                    }
                }
                // The button's face and the open/closed mark on it.
                let name = format!("{folder} folder, open");
                let b = h.get_by_role_and_label(Role::Button, &name).rect();
                let all = shapes(&h);
                let face = all
                    .iter()
                    .filter_map(|s| match s {
                        Shape::Rect(r) if r.fill.a() == 255 && b.expand(0.5).contains_rect(r.rect) => Some(r.clone()),
                        _ => None,
                    })
                    .max_by(|a, b| a.rect.area().total_cmp(&b.rect.area()))
                    .unwrap_or_else(|| panic!("{what}: no button face"));
                let mark = all
                    .iter()
                    .find_map(|s| match s {
                        Shape::Path(p) if p.closed && p.points.iter().all(|q| b.contains(*q)) => Some(p.fill),
                        _ => None,
                    })
                    .unwrap_or_else(|| panic!("{what}: no open/closed mark on the button"));
                assert!(contrast(mark, face.fill) >= 3.0, "{what}: the button's mark {:.2}:1", contrast(mark, face.fill));
            }
        }
    }
}

/// A focused name plate shows a ring, inside the plate where the folder frames' lines can't cross it, that stands out
/// 3:1 from the plate: on a track's plate and a folder's, in both themes, wide and narrow. Unfocused, it has none.
#[test]
fn a_focused_name_plate_shows_a_focus_ring() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    for theme in ["dark", "light"] {
        h.state_mut().run("ui.theme", json!({"mode": theme})).unwrap();
        for narrow in [false, true] {
            set_narrow(&mut h, narrow);
            for track in ["Keys", "Drums"] {
                let what = format!("{theme} {} {track}", if narrow { "narrow" } else { "wide" });
                let col = column(&h, track);
                let ring = |h: &Harness<'_, SoundApp>, plate: Rect| {
                    shapes(h).into_iter().find_map(|s| match s {
                        Shape::Rect(r)
                            if r.fill.a() == 0
                                && r.stroke.width > 1.0
                                && (r.rect.min - plate.min).length() < 0.6
                                && (r.rect.max - plate.max).length() < 0.6 =>
                        {
                            Some(r)
                        }
                        _ => None,
                    })
                };
                h.get_by_role_and_label(Role::Slider, &format!("{track} level")).focus();
                h.run_steps(2);
                let (_, fill, plate) = name_on(&h, track, col);
                assert!(ring(&h, plate).is_none(), "{what}: an unfocused plate has a focus ring");
                h.get_all_by_role_and_label(Role::Button, &format!("{track} track name"))
                    .find(|n| col.x_range().contains(n.rect().center().x))
                    .expect("the name plate")
                    .focus();
                h.run_steps(2);
                let r = ring(&h, plate).unwrap_or_else(|| panic!("{what}: no focus ring on the focused plate"));
                let ratio = contrast(r.stroke.color, fill);
                assert!(ratio >= 3.0, "{what}: the focus ring {:?} has {ratio:.2}:1 on the plate", r.stroke.color);
            }
        }
    }
}

/// The caret in a folder's comments box is drawn in the box's text colour, so it shows on any folder colour, in both
/// themes: the theme's own caret colour can vanish against a fill near it.
#[test]
fn the_caret_in_a_folders_comments_reads_on_its_colour() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    h.state_mut().run("view.mix_section", json!({"section": "comments"})).unwrap();
    for theme in ["dark", "light"] {
        h.state_mut().run("ui.theme", json!({"mode": theme})).unwrap();
        h.run_steps(3);
        for (folder, colour) in [("Drums", DRUMS), ("Rhythm", RHYTHM)] {
            let fill = Color32::from_rgb(colour[0], colour[1], colour[2]);
            let what = format!("{theme} {folder}");
            let label = format!("Comments for {folder}");
            let field = h.get_by_role_and_label(Role::MultilineTextInput, &label);
            let rect = field.rect();
            field.focus();
            h.input_mut().focused = true;
            // The caret blinks: step until a frame shows it.
            let caret = (0..40)
                .find_map(|_| {
                    h.step();
                    shapes(&h).into_iter().find_map(|s| match s {
                        Shape::LineSegment { points: [a, b], stroke } if (a.x - b.x).abs() < 0.01 && rect.contains(a) && rect.contains(b) => {
                            Some(stroke.color)
                        }
                        _ => None,
                    })
                })
                .unwrap_or_else(|| panic!("{what}: no caret painted in the comments box"));
            let ratio = contrast(caret, fill);
            assert!(ratio >= 3.0, "{what}: the caret {caret:?} has {ratio:.2}:1 on the folder's colour");
        }
    }
}

/// Every vertex colour of a strip's body: the gradient mesh across its whole column.
fn body(h: &Harness<'_, SoundApp>, track: &str) -> Vec<Color32> {
    let col = column(h, track);
    shapes(h)
        .into_iter()
        .filter_map(|s| match s {
            Shape::Mesh(m) => {
                let b = m.calc_bounds();
                (b.width() > col.width() - 2.0 && col.contains(b.center()))
                    .then(|| (b.area(), m.vertices.iter().map(|v| v.color).collect::<Vec<_>>()))
            }
            _ => None,
        })
        .max_by(|a, b| a.0.total_cmp(&b.0))
        .unwrap_or_else(|| panic!("no body painted for {track}"))
        .1
}

/// A folder's strip has the plain grey body of every other strip, with the folder's colour down both its sides and, from
/// its name to its foot, all round. In both themes, wide and narrow, selected or not.
#[test]
fn a_folder_strip_is_plain_with_its_colour_round_it() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    for theme in ["dark", "light"] {
        h.state_mut().run("ui.theme", json!({"mode": theme})).unwrap();
        for narrow in [false, true] {
            set_narrow(&mut h, narrow);
            for selected in [false, true] {
                let what = format!("{theme} narrow={narrow} selected={selected}");
                let ids: Vec<_> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
                h.state_mut().engine.session_mut().edit.selected_tracks = if selected { ids } else { vec![] };
                h.run_steps(3);
                for (folder, colour) in [("Drums", DRUMS), ("Rhythm", RHYTHM)] {
                    let fill = Color32::from_rgb(colour[0], colour[1], colour[2]);
                    assert_eq!(body(&h, folder), body(&h, "Keys"), "{what}: {folder}'s body is a plain one");
                    let fader = h.get_by_role_and_label(Role::Slider, &format!("{folder} level")).rect();
                    let meter = h.get_by_label(&format!("{folder} clip light")).rect();
                    let col = column(&h, folder).x_range();
                    let sides: Vec<f32> = shapes(&h)
                        .into_iter()
                        .filter_map(|s| match s {
                            Shape::Rect(r)
                                if r.fill == fill
                                    && r.rect.width() < 2.0
                                    && col.contains(r.rect.center().x)
                                    && r.rect.min.y <= fader.min.y
                                    && r.rect.max.y >= fader.max.y =>
                            {
                                Some(r.rect.center().x)
                            }
                            _ => None,
                        })
                        .collect();
                    assert!(sides.iter().any(|x| *x < fader.min.x) && sides.iter().any(|x| *x > meter.max.x), "{what}: {folder}'s sides {sides:?}");
                    let name = h.get_by_role_and_label(Role::Button, &format!("{folder} track name")).rect();
                    let round = |s: &Shape| matches!(s, Shape::Rect(r) if r.fill == fill && r.rect.contains_rect(name.expand(1.0)));
                    assert!(shapes(&h).iter().any(round), "{what}: {folder}'s colour isn't round its name");
                }
            }
        }
    }
    h.state_mut().run("ui.theme", json!({"mode": "dark"})).unwrap();
}

/// The filled shapes painted on a name plate other than the plate itself, the name and a selection ring.
fn marks_on(h: &Harness<'_, SoundApp>, plate: Rect) -> Vec<(Rect, Color32)> {
    shapes(h)
        .into_iter()
        .filter_map(|s| match s {
            Shape::Path(p) if p.fill.a() > 0 && p.points.iter().all(|q| plate.contains(*q)) => Some((Rect::from_points(&p.points), p.fill)),
            Shape::Rect(r) if r.fill.a() > 0 && plate.contains_rect(r.rect) && r.rect.width() < plate.width() - 4.0 => Some((r.rect, r.fill)),
            _ => None,
        })
        .collect()
}

/// A folder strip shows a folder mark by its name, left of the name, at 3:1 or better on its plate; other strips'
/// name plates have none. In both themes, wide and narrow.
#[test]
fn a_folder_strip_has_a_folder_mark_by_its_name() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    for theme in ["dark", "light"] {
        h.state_mut().run("ui.theme", json!({"mode": theme})).unwrap();
        for narrow in [false, true] {
            set_narrow(&mut h, narrow);
            let what = format!("{theme} narrow={narrow}");
            for track in ["Drums", "Rhythm", "Keys", "Bass"] {
                let col = column(&h, track);
                // The name as painted, shortened if the plate is too narrow for it beside the mark.
                let (_, plate_fill, plate) = name_on(&h, track, col);
                let name = shapes(&h)
                    .into_iter()
                    .find_map(|s| match s {
                        Shape::Text(t) if t.galley.job.text.starts_with(&track[..1]) && plate.contains(t.visual_bounding_rect().center()) => {
                            Some(t.visual_bounding_rect())
                        }
                        _ => None,
                    })
                    .unwrap();
                let marks = marks_on(&h, plate);
                if track == "Drums" || track == "Rhythm" {
                    assert!(!marks.is_empty(), "{what}: {track}'s plate has no folder mark");
                    for (r, c) in marks {
                        assert!(r.max.x <= name.min.x, "{what}: {track}'s mark {r:?} runs into its name {name:?}");
                        assert!(contrast(c, plate_fill) >= 3.0, "{what}: {track}'s mark {:.2}:1", contrast(c, plate_fill));
                    }
                } else {
                    assert!(marks.is_empty(), "{what}: {track} isn't a folder but its plate has {marks:?}");
                }
            }
        }
    }
    h.state_mut().run("ui.theme", json!({"mode": "dark"})).unwrap();
}

/// The folder button's focus ring stands out 3:1 from the whole of the selected strip's body it is painted on, from
/// the gradient's top to its foot.
#[test]
fn the_focus_ring_reads_on_a_selected_body_from_top_to_foot() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    h.state_mut().run("ui.theme", json!({"mode": "dark"})).unwrap();
    h.state_mut().run("track.color", json!({"tracks": ["Drums"], "color": [0, 17, 170]})).unwrap();
    let ids: Vec<_> = h.state().engine.session().tracks.iter().map(|t| t.id).collect();
    h.state_mut().engine.session_mut().edit.selected_tracks = ids;
    h.run_steps(3);
    h.get_by_role_and_label(Role::Slider, "Drums level").focus();
    h.run_steps(2);
    h.key_press(Key::Tab);
    h.run_steps(2);
    assert_eq!(focused_label(&h).as_deref(), Some(button(true).as_str()), "Tab from the fader reaches the button");
    let b = h.get_by_role_and_label(Role::Button, &button(true)).rect();
    let ring = shapes(&h)
        .into_iter()
        .find_map(|s| match s {
            Shape::Rect(r)
                if r.fill.a() == 0 && (r.rect.min - b.expand(1.0).min).length() < 0.6 && (r.rect.max - b.expand(1.0).max).length() < 0.6 =>
            {
                Some(r)
            }
            _ => None,
        })
        .expect("a focus ring round the button");
    for bg in body(&h, "Drums") {
        let ratio = contrast(ring.stroke.color, bg);
        assert!(ratio >= 3.0, "the focus ring {:?} has {ratio:.3}:1 on the body's {bg:?}", ring.stroke.color);
    }
}

/// A folder's comments box being typed in has a ring round it that stands out 3:1 from the folder's colour, whichever
/// that is, in both themes.
#[test]
fn a_focused_folder_comments_box_has_a_ring_that_reads_on_its_colour() {
    let _palette = PALETTE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut h = mix();
    h.state_mut().run("view.mix_section", json!({"section": "comments"})).unwrap();
    for theme in ["dark", "light"] {
        h.state_mut().run("ui.theme", json!({"mode": theme})).unwrap();
        h.run_steps(3);
        for (folder, colour) in [("Drums", DRUMS), ("Rhythm", RHYTHM)] {
            let fill = Color32::from_rgb(colour[0], colour[1], colour[2]);
            let label = format!("Comments for {folder}");
            let field = h.get_by_role_and_label(Role::MultilineTextInput, &label);
            let rect = field.rect();
            field.focus();
            h.run_steps(3);
            let ring = shapes(&h).into_iter().rev().find_map(|s| match s {
                Shape::Rect(r) if r.fill.a() == 0 && r.stroke.width > 1.0 && (r.rect.center() - rect.center()).length() < 1.0 => Some(r.stroke.color),
                _ => None,
            });
            let ring = ring.unwrap_or_else(|| panic!("{theme} {folder}: no ring"));
            assert!(contrast(ring, fill) >= 3.0, "{theme} {folder}: {:.2}:1", contrast(ring, fill));
        }
    }
    h.state_mut().run("ui.theme", json!({"mode": "dark"})).unwrap();
}
