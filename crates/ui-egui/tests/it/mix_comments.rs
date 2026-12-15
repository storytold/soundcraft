//! With Comments shown, a Mix strip's comments box sits at the foot of the strip, under the name plate
//! and over the track colour band, and only the fader gives up room for it.

use egui::accesskit::Role;
use egui::{Key, Modifiers, Rangef, Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::mix_window::strip_width;
use soundcraft_ui_egui::{Services, SoundApp};

/// The sections the Mix shows besides its defaults.
#[derive(Clone, Copy)]
enum Views {
    Default,
    Comments,
    /// Every section, comments included.
    All,
}

fn mix(views: Views) -> Harness<'static, SoundApp> {
    mix_sized(views, 900.0)
}

fn mix_sized(views: Views, height: f32) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("window.mix", json!({})).unwrap();
    match views {
        Views::Default => {}
        Views::Comments => {
            app.run("view.mix_section", json!({"section": "comments"})).unwrap();
        }
        Views::All => {
            app.run("view.mix_section", json!({"section": "all"})).unwrap();
        }
    }
    assert!(app.ui.mix_views.iter().any(|v| v == "color"), "the colour band is on");
    let mut h =
        Harness::builder().with_context_setup(soundcraft_ui_egui::framework::install_headless).with_size(vec2(1400.0, height)).build_ui_state(
            |ui, app: &mut SoundApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
    // The strips' height is measured as they are drawn and used from the next frame on.
    h.run_steps(6);
    h
}

fn rect_of(h: &Harness<'_, SoundApp>, label: &str) -> Rect {
    h.get_by_label(label).rect()
}

/// The strip's column, from its fader across one strip width.
fn column_x(h: &Harness<'_, SoundApp>, track: &str) -> egui::Rangef {
    let fader = rect_of(h, &format!("{track} level"));
    egui::Rangef::new(fader.min.x - 8.0, fader.min.x - 8.0 + strip_width(false))
}

/// The lowest painted rectangle in the track's strip whose size passes `size`.
fn painted_rect(h: &Harness<'_, SoundApp>, track: &str, what: &str, size: impl Fn(Rect) -> bool) -> Rect {
    let x = column_x(h, track);
    h.output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Rect(r) if size(r.rect) && x.contains(r.rect.center().x) => Some(r.rect),
            _ => None,
        })
        .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .unwrap_or_else(|| panic!("the {track} strip paints no {what}"))
}

/// The footer, top to bottom: the volume readout's box, the name plate and the track colour band.
struct Footer {
    readout: Rect,
    plate: Rect,
    band: Rect,
}

fn footer(h: &Harness<'_, SoundApp>, track: &str) -> Footer {
    let w = strip_width(false);
    let near = |a: f32, b: f32| (a - b).abs() < 1.0;
    Footer {
        readout: painted_rect(h, track, "volume readout", |r| near(r.height(), 15.0) && near(r.width(), w - 16.0)),
        plate: painted_rect(h, track, "name plate", |r| near(r.height(), 18.0) && near(r.width(), w - 8.0)),
        band: painted_rect(h, track, "colour band", |r| r.height() < 8.0 && near(r.width(), w)),
    }
}

/// Asserts that `rects` run down the strip in order with no two overlapping.
fn stacked(rects: &[(&str, Rect)]) {
    for pair in rects.windows(2) {
        let ((upper, a), (lower, b)) = (pair[0], pair[1]);
        assert!(a.max.y <= b.min.y, "{upper} {a:?} overlaps {lower} {b:?} below it");
    }
}

/// The fader, then the footer, and the comments box between name plate and colour band when shown.
fn assert_strip_stacks(h: &Harness<'_, SoundApp>, track: &str, comments: bool) {
    let f = footer(h, track);
    let mut parts = vec![("fader", rect_of(h, &format!("{track} level"))), ("volume readout", f.readout), ("name plate", f.plate)];
    if comments {
        parts.push(("comments", rect_of(h, &format!("Comments for {track}"))));
    }
    parts.push(("colour band", f.band));
    stacked(&parts);
}

#[test]
fn the_comments_box_sits_under_the_name_and_over_the_colour_band() {
    let h = mix(Views::Comments);
    for track in ["Kick", "Keys"] {
        assert_strip_stacks(&h, track, true);
    }
    assert_eq!(rect_of(&h, "Comments for Kick").min.y, rect_of(&h, "Comments for Keys").min.y, "strips line up");
}

#[test]
fn comments_take_their_room_from_the_fader_only() {
    let off = mix(Views::Default);
    let on = mix(Views::Comments);
    assert_strip_stacks(&off, "Keys", false);
    for label in ["Output for Keys", "Automation mode for Keys"] {
        assert_eq!(rect_of(&on, label), rect_of(&off, label), "{label} keeps its place");
    }
    let (fader_on, fader_off) = (rect_of(&on, "Keys level"), rect_of(&off, "Keys level"));
    assert_eq!(fader_on.min.y, fader_off.min.y, "the fader starts where it did");
    let (foot_on, foot_off) = (footer(&on, "Keys"), footer(&off, "Keys"));
    let footer_gain = foot_off.readout.min.y - foot_on.readout.min.y;
    assert!(footer_gain > 0.0, "the footer grows upward to make room");
    assert_eq!(foot_off.plate.min.y - foot_on.plate.min.y, footer_gain, "readout and name plate move together");
    assert_eq!(fader_off.height() - fader_on.height(), footer_gain, "the fader gives up exactly what the footer gains");
    assert_eq!(foot_on.band, foot_off.band, "the colour band stays at the very bottom");
}

/// In a window too short for the strips, the fader keeps its least height and the strips grow tall enough for
/// their whole footer, comments included, so the window scrolls instead of cutting the footer into the fader.
#[test]
fn a_short_window_keeps_the_least_fader_and_the_whole_footer() {
    for views in [Views::Default, Views::Comments, Views::All] {
        let short = mix_sized(views, 360.0);
        let shorter = mix_sized(views, 300.0);
        let fader = rect_of(&short, "Keys level");
        assert_eq!(fader.height(), rect_of(&shorter, "Keys level").height(), "the fader is at its least height");
        let comments = !matches!(views, Views::Default);
        assert_strip_stacks(&short, "Keys", comments);
        assert_strip_stacks(&shorter, "Keys", comments);
    }
    let (on, off) = (mix_sized(Views::Comments, 300.0), mix_sized(Views::Default, 300.0));
    assert_eq!(rect_of(&on, "Keys level").height(), rect_of(&off, "Keys level").height(), "comments don't shrink the least fader");
}

#[test]
fn typing_in_the_comments_box_saves_the_track_comments() {
    let mut h = mix(Views::Comments);
    h.get_by_label("Comments for Keys").focus();
    h.run_steps(2);
    h.event(egui::Event::Text("lead vocal double".into()));
    h.run_steps(2);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.comments.clone());
    assert_eq!(keys.as_deref(), Some("lead vocal double"));
    assert!(h.get_by_label("Comments for Keys").is_focused(), "focus stays in the box");
}

/// The rect of the focused node, if any.
fn focused(h: &Harness<'_, SoundApp>) -> Option<Rect> {
    h.query_by(|n| n.is_focused()).map(|n| n.rect())
}

fn press(h: &mut Harness<'_, SoundApp>, modifiers: Modifiers, key: Key) {
    h.key_press_modifiers(modifiers, key);
    h.run_steps(3);
}

/// Focus follows the strip top to bottom: the comments box comes after the strip's fader, volume readout and
/// name plate and before the next strip, and Tab and Shift+Tab move into and out of it.
#[test]
fn the_comments_box_follows_the_volume_readout_in_focus_order() {
    let mut h = mix(Views::Comments);
    let Footer { readout, plate, .. } = footer(&h, "Kick");
    let order: Vec<(Option<String>, Rect)> = h.get_all_by(|n| n.bounding_box().is_some()).map(|n| (n.accesskit_node().label(), n.rect())).collect();
    let at = |label: &str| order.iter().position(|(l, _)| l.as_deref() == Some(label)).unwrap_or_else(|| panic!("no {label} in {order:?}"));
    let at_readout = order.iter().position(|(_, r)| *r == readout).expect("the volume readout has a node");
    let comments = at("Comments for Kick");
    assert!(at("Output for Kick") < at("Kick level") && at("Kick level") < at_readout && at_readout < comments, "{order:?}");
    assert!(comments < at("Insert A for Keys"), "the next strip comes after: {order:?}");

    let comments_rect = rect_of(&h, "Comments for Kick");
    h.get_by_label("Comments for Kick").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(focused(&h), Some(plate), "Shift+Tab leaves the box for the name plate above it");
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(focused(&h), Some(readout), "then the volume readout over the name");
    press(&mut h, Modifiers::NONE, Key::Tab);
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focused(&h), Some(comments_rect), "Tab comes back through the name plate into the box");
    press(&mut h, Modifiers::NONE, Key::Tab);
    assert_eq!(focused(&h), Some(rect_of(&h, "Insert A for Keys")), "Tab leaves the box for the next strip");
    let kick = h.state().engine.session().tracks.iter().find(|t| t.name == "Kick").map(|t| t.comments.clone());
    assert_eq!(kick.as_deref(), Some(""), "Tab moves focus rather than typing into the box");
}

#[test]
fn tab_reveals_the_box_for_a_long_mix_comment_without_horizontal_scroll() {
    let size = vec2(1000.0, 600.0);
    let mut h = super::mix_scrolling::mix(size, 14);
    let track = "Channel 8";
    let anchor = "Insert A for Channel 8";
    let comments = "Comments for Channel 8";
    let id = h.state().engine.session().tracks.iter().find(|t| t.name == track).unwrap().id.0;
    let text: String = (1..=20).map(|n| format!("line {n}\n")).collect();
    h.state_mut().run("track.comments", json!({"track": id, "comments": text})).unwrap();
    h.run_steps(4);

    let first = rect_of(&h, "Insert A for Channel 1").center();
    let unscrolled_x = rect_of(&h, anchor).center().x;
    super::mix_scrolling::wheel(&mut h, first, vec2(-350.0, 0.0));
    let scrolled = rect_of(&h, anchor);
    let scrolled_x = scrolled.center().x;
    assert!(scrolled_x < unscrolled_x - 20.0 && scrolled.left() > 0.0 && scrolled.right() < size.x);
    let viewport = |h: &Harness<'_, SoundApp>| h.get_by_role_and_label(Role::ScrollBar, "Mix").rect().y_range();
    // The fixed box runs from 4 pt below the name plate to 8 pt above the end of the colour band.
    let box_y = |f: &Footer| Rangef::new(f.plate.bottom() + 4.0, f.band.bottom() - 8.0);

    let plate = footer(&h, track).plate;
    h.get_all_by(|node| node.bounding_box().is_some()).find(|node| node.rect() == plate).expect("the name plate has a focus node").focus();
    h.run_steps(20);
    let before = footer(&h, track);
    assert_eq!(focused(&h), Some(before.plate));
    let visible = viewport(&h);
    assert!(before.plate.top() >= visible.min - 0.5 && before.plate.bottom() <= visible.max + 0.5, "the name plate must already be revealed");
    assert!(box_y(&before).min > visible.max, "the whole comments box must start offscreen");
    assert!((rect_of(&h, anchor).center().x - scrolled_x).abs() < 2.0);

    h.key_press(Key::Tab);
    h.step();
    assert!(h.get_by_label(comments).is_focused(), "Tab from the name plate must focus Comments");
    let field = h.ctx.memory(|m| m.focused()).and_then(|id| h.ctx.read_response(id)).unwrap();
    assert!(field.rect.bottom() > footer(&h, track).band.bottom(), "the full TextEdit response must extend past the strip");

    h.run_steps(20);
    assert!(h.get_by_label(comments).is_focused());
    let bounds = box_y(&footer(&h, track));
    let visible = viewport(&h);
    assert!(bounds.min >= visible.min - 0.5 && bounds.max <= visible.max + 0.5, "the bounded box {bounds:?} is clipped by {visible:?}");
    assert!((rect_of(&h, anchor).center().x - scrolled_x).abs() < 2.0, "Tab changed horizontal scroll");
    let saved = &h.state().engine.session().tracks.iter().find(|t| t.name == track).unwrap().comments;
    assert_eq!(saved, &text);
}

/// A long comment stays in its box: the editor scrolls inside it rather than growing over the colour band and
/// past the strip, and it stays editable.
#[test]
fn a_long_comment_scrolls_inside_its_box() {
    let mut h = mix(Views::Comments);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
    let text: String = (1..=10).map(|n| format!("line {n}\n")).collect();
    h.state_mut().run("track.comments", json!({"track": keys, "comments": text})).unwrap();
    h.run_steps(4);
    let Footer { plate, band, .. } = footer(&h, "Keys");
    let painted: Vec<Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == text => Some(t.visual_bounding_rect().intersect(s.clip_rect)),
            _ => None,
        })
        .collect();
    assert!(!painted.is_empty(), "the comment is painted");
    for visible in painted {
        assert!(visible.min.y >= plate.max.y && visible.max.y <= band.min.y, "the comment shows at {visible:?}, outside {plate:?}..{band:?}");
    }
    h.get_by_label("Comments for Keys").focus();
    h.run_steps(2);
    h.key_press_modifiers(Modifiers::COMMAND, Key::End);
    h.event(egui::Event::Text("last".into()));
    h.run_steps(3);
    let saved = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.comments.clone()).unwrap();
    assert_eq!(saved, format!("{text}last"), "the long comment stays editable at its end");

    // With the cursor at the end, the box scrolls so the last line shows whole, inside the box.
    h.run_steps(4);
    let Footer { plate, band, .. } = footer(&h, "Keys");
    let last = h
        .output()
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == saved => t.galley.rows.last().map(|row| (row.rect().translate(t.pos.to_vec2()), s.clip_rect)),
            _ => None,
        })
        .expect("the edited comment is painted");
    let (row, clip) = last;
    assert!(clip.contains_rect(row), "the last line {row:?} is cut off by {clip:?}");
    assert!(row.min.y >= plate.max.y && row.max.y <= band.min.y, "the last line {row:?} shows outside {plate:?}..{band:?}");
}
