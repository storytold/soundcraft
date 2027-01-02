//! With Comments shown, a Mix strip's comments box sits at the foot of the strip, under the name plate,
//! as tall in every window; the fader gives up the room for it.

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
    mix_sized(views, 880.0)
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
        plate: rect_of(h, &format!("{track} track name")),
        band: colour_band(h, track),
    }
}

/// The band of colour across the foot of the track's strip: its rows (and the gutters between them), from the
/// lowest up while each meets the one below.
fn colour_band(h: &Harness<'_, SoundApp>, track: &str) -> Rect {
    let x = column_x(h, track);
    let w = strip_width(false);
    let mut rows: Vec<Rect> = h
        .output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.height() < 8.0 && (r.rect.width() - w).abs() < 1.0 && x.contains(r.rect.center().x) => Some(r.rect),
            _ => None,
        })
        .collect();
    rows.sort_by(|a, b| b.max.y.total_cmp(&a.max.y));
    let mut band = *rows.first().unwrap_or_else(|| panic!("the {track} strip paints no colour band"));
    for row in &rows[1..] {
        if row.max.y >= band.min.y - 0.01 {
            band = band.union(*row);
        }
    }
    band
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

/// A taller window leaves the comments box its size.
#[test]
fn the_comments_box_is_as_tall_in_every_window() {
    let (low, tall) = (mix_sized(Views::Comments, 880.0), mix_sized(Views::Comments, 1300.0));
    for track in ["Kick", "Keys"] {
        let label = format!("Comments for {track}");
        assert_eq!(rect_of(&low, &label).size(), rect_of(&tall, &label).size());
    }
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
    // Tall enough that neither Mix scrolls.
    let off = mix_sized(Views::Default, 1000.0);
    let on = mix_sized(Views::Comments, 1000.0);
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

/// The strips reach the foot of the Mix in any window that has room for them: a taller one makes the fader taller, and
/// made lower again it takes that back, down to the fader's least height.
#[test]
fn the_fader_takes_the_windows_spare_height_and_gives_it_back() {
    for views in [Views::Default, Views::Comments] {
        let mut h = mix_sized(views, 1100.0);
        let mut resized = |height: f32| {
            h.set_size(vec2(1400.0, height));
            h.run_steps(6);
            assert_strip_stacks(&h, "Keys", matches!(views, Views::Comments));
            (rect_of(&h, "Keys level"), footer(&h, "Keys").band.max.y, rect_of(&h, "Show or hide strip sections").min.y)
        };
        let (fader, foot, bar) = resized(1100.0);
        assert!((foot - bar).abs() < 1.5, "the strip ends at {foot}, the Mix at {bar}");
        let (taller, foot, bar) = resized(1300.0);
        assert!((foot - bar).abs() < 1.5, "the strip ends at {foot}, the Mix at {bar}");
        assert_eq!(taller.min, fader.min, "what is over the fader stays");
        assert!((taller.height() - fader.height() - 200.0).abs() < 1.5, "the fader takes all the window grew by");
        assert_eq!(resized(1100.0).0, fader);
        assert!(resized(360.0).0.height() < fader.height());
    }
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

#[test]
fn a_text_pasted_into_the_comments_box_ends_where_a_comment_does_and_the_status_line_says_so() {
    let mut h = mix(Views::Comments);
    h.get_by_label("Comments for Keys").focus();
    h.run_steps(2);
    let text = "Verse, softly é\n".repeat(400);
    h.event(egui::Event::Paste(text.clone()));
    h.run_steps(2);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.comments.clone()).unwrap();
    assert_eq!(keys.chars().count(), soundcraft_model::MAX_COMMENT_CHARS);
    assert!(text.starts_with(&keys));
    assert!(h.query_by_role_and_label(Role::Status, "Comments can hold 4096 characters").is_some());
}

/// The box counts the key as a change, but there is nothing to undo, and what was undone can still be redone.
#[test]
fn a_key_typed_into_a_full_comments_box_is_not_an_edit() {
    let mut h = mix(Views::Comments);
    h.get_by_label("Comments for Keys").focus();
    h.run_steps(2);
    h.event(egui::Event::Paste("é".repeat(soundcraft_model::MAX_COMMENT_CHARS)));
    h.run_steps(2);
    let app = h.state_mut();
    app.run("track.rename", json!({"track": "Kick", "name": "Kick In"})).unwrap();
    app.run("edit.undo", json!({})).unwrap();
    let steps = app.engine.undo_history();
    app.ui.status.clear();
    h.event(egui::Event::Text("x".into()));
    h.run_steps(2);
    assert!(h.query_by_role_and_label(Role::Status, "Comments can hold 4096 characters").is_some(), "the key reached the box");
    let engine = &h.state().engine;
    assert_eq!((engine.undo_history(), engine.can_redo()), (steps, true));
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
    let volume = h.get_by_label_contains("Kick volume").rect();
    let at_readout = order.iter().position(|(_, r)| *r == volume).expect("the volume has a node");
    let peak = rect_of(&h, "Clear peak level of Kick");
    assert!(readout.contains_rect(peak) && readout.contains_rect(volume), "the two share the box under the fader");
    let comments = at("Comments for Kick");
    assert!(at("Output for Kick") < at("Kick level") && at("Kick level") < at_readout && at_readout < comments, "{order:?}");
    assert!(comments < at("Insert A for Keys"), "the next strip comes after: {order:?}");

    let comments_rect = rect_of(&h, "Comments for Kick");
    h.get_by_label("Comments for Kick").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(focused(&h), Some(plate), "Shift+Tab leaves the box for the name plate above it");
    press(&mut h, Modifiers::SHIFT, Key::Tab);
    assert_eq!(focused(&h), Some(peak), "then the peak level over the name");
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
    // The fixed box runs from 4 pt below the name plate to just above the colour band.
    let box_y = |f: &Footer| Rangef::new(f.plate.bottom() + 4.0, f.band.top() - 3.0);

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

/// A comment that fits leaves nothing to scroll, so pointing at its box shows no scroll bar.
#[test]
fn pointing_at_a_comment_that_fits_paints_no_scroll_bar() {
    let mut h = mix(Views::Comments);
    let field = rect_of(&h, "Comments for Kick");
    // Slim rectangles inside the box: a scroll bar's track and thumb.
    let bars = |h: &Harness<'_, SoundApp>| {
        h.output()
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, Shape::Rect(r) if field.expand(1.0).contains_rect(r.rect) && r.rect.width() < 15.0 && r.fill.a() > 0))
            .count()
    };
    h.hover_at(field.center());
    h.run_steps(20);
    assert_eq!(bars(&h), 0, "a bar over an empty comment");
    h.state_mut().run("track.comments", json!({"track": "Kick", "comments": "one\ntwo\nthree\nfour\nfive\nsix"})).unwrap();
    h.run_steps(20);
    assert_eq!(bars(&h), 0, "a bar over six lines, which fit");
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

/// The painted rows of the Keys strip's comment `text`, placed on screen, and the rect they are clipped to.
fn painted_rows(h: &Harness<'_, SoundApp>, text: &str) -> (Vec<(String, Rect)>, Rect, bool) {
    h.output()
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == text => {
                Some((t.galley.rows.iter().map(|row| (row.text(), row.rect().translate(t.pos.to_vec2()))).collect(), s.clip_rect, t.galley.elided))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("the comment {text:?} is not painted"))
}

/// At every interface scale, where each painted line is rounded to whole pixels, the box still shows six whole
/// lines of a longer comment.
#[test]
fn six_whole_lines_show_at_every_interface_scale() {
    for scale in [0.75_f32, 0.8, 0.9, 1.1, 1.25, 1.5] {
        // Tall enough that the strip's foot stays on screen when the interface is scaled up.
        let mut h = mix_sized(Views::Comments, 900.0 * scale.max(1.0));
        h.state_mut().extra.ui_scale = scale;
        h.run_steps(8);
        let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
        let long: String = (1..=7).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        h.state_mut().run("track.comments", json!({"track": keys, "comments": long})).unwrap();
        h.run_steps(4);
        let field = rect_of(&h, "Comments for Keys");
        let (rows, clip, _) = painted_rows(&h, &long);
        assert_eq!(rows.len(), 6, "scale {scale}: six lines show: {rows:?}");
        for (line, row) in &rows {
            assert!(field.contains_rect(*row) && clip.contains_rect(*row), "scale {scale}: {line:?} at {row:?} is cut by {field:?} / {clip:?}");
        }
    }
}

/// The box shows six whole lines of a comment, in wide and narrow strips; a longer comment ends in an ellipsis on
/// the sixth line, and the strip still stacks with the fader above the footer.
#[test]
fn the_comments_box_shows_six_lines_and_an_ellipsis_past_them() {
    for narrow in [false, true] {
        let mut h = mix(Views::Comments);
        if narrow {
            h.state_mut().ui.narrow_mix = true;
            h.run_steps(6);
        }
        let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
        let six: String = (1..=6).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
        let long: String = (1..=10).map(|n| format!("line {n}\n")).collect();
        for (text, cut) in [(six, false), (long, true)] {
            h.state_mut().run("track.comments", json!({"track": keys, "comments": text})).unwrap();
            h.run_steps(4);
            let field = rect_of(&h, "Comments for Keys");
            let (rows, clip, elided) = painted_rows(&h, &text);
            assert_eq!(rows.len(), 6, "narrow {narrow}: six lines show of {text:?}: {rows:?}");
            for (line, row) in &rows {
                assert!(field.contains_rect(*row) && clip.contains_rect(*row), "narrow {narrow}: {line:?} at {row:?} is cut by {field:?} / {clip:?}");
            }
            let last = &rows[5].0;
            assert_eq!(elided, cut, "narrow {narrow}: only a comment past six lines is shortened");
            assert_eq!(last.ends_with('…'), cut, "narrow {narrow}: the sixth line {last:?}");
            assert!(rows[0].0.starts_with("line 1"), "the comment shows from its first line");
        }
        if !narrow {
            assert_strip_stacks(&h, "Keys", true);
        }
    }
}

/// Clicking a shortened comment's sixth line, just past its ellipsis, puts the caret at the end of that line, as
/// the whole text is laid out once the box is being edited: what is typed goes there, not into the hidden seventh.
#[test]
fn a_click_past_the_ellipsis_types_at_the_end_of_the_sixth_line() {
    let mut h = mix(Views::Comments);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
    let long: String = (1..=7).map(|n| format!("line {n}")).collect::<Vec<_>>().join("\n");
    h.state_mut().run("track.comments", json!({"track": keys, "comments": long})).unwrap();
    h.run_steps(4);
    let (rows, _, elided) = painted_rows(&h, &long);
    assert!(elided, "the comment is shortened to six lines");
    let at = egui::pos2(rows[5].1.max.x + 3.0, rows[5].1.center().y);
    assert!(rect_of(&h, "Comments for Keys").contains(at), "the click lands in the box");
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.run_steps(1);
    }
    h.run_steps(2);
    h.event(egui::Event::Text("X".into()));
    h.run_steps(2);
    let saved = h.state().engine.session().tracks.iter().find(|t| t.id.0 == keys).map(|t| t.comments.clone()).unwrap();
    let lines: Vec<&str> = saved.lines().collect();
    assert_eq!(lines.get(5).copied(), Some("line 6X"), "typed after the sixth line: {saved:?}");
    assert_eq!(lines.get(6).copied(), Some("line 7"), "the seventh line is untouched: {saved:?}");
}

/// A Shift-click into a comments box that is not being edited selects from the caret it had to the point clicked,
/// so typing replaces the selection.
#[test]
fn a_shift_click_into_the_box_selects_from_the_caret() {
    let mut h = mix(Views::Comments);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
    h.state_mut().run("track.comments", json!({"track": keys, "comments": "alpha beta"})).unwrap();
    h.run_steps(4);
    let (rows, _, _) = painted_rows(&h, "alpha beta");
    // The caret goes before the first letter, then the box lets go of focus.
    click(&mut h, egui::pos2(rows[0].1.min.x + 0.5, rows[0].1.center().y), Modifiers::NONE);
    h.key_press(Key::Escape);
    h.run_steps(2);
    click(&mut h, egui::pos2(rows[0].1.max.x + 3.0, rows[0].1.center().y), Modifiers::SHIFT);
    h.event(egui::Event::Text("Z".into()));
    h.run_steps(2);
    let saved = h.state().engine.session().tracks.iter().find(|t| t.id.0 == keys).map(|t| t.comments.clone()).unwrap();
    assert_eq!(saved, "Z", "the typing replaced the Shift-click selection");
}

#[test]
fn a_shift_click_into_the_box_moves_the_clicked_end() {
    let mut h = mix(Views::Comments);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
    h.state_mut().run("track.comments", json!({"track": keys, "comments": "alpha beta"})).unwrap();
    h.run_steps(4);
    let (rows, _, _) = painted_rows(&h, "alpha beta");
    // The caret goes after the last letter, the box lets go of focus, and a Shift-click selects back to the start.
    click(&mut h, egui::pos2(rows[0].1.max.x + 3.0, rows[0].1.center().y), Modifiers::NONE);
    h.key_press(Key::Escape);
    h.run_steps(2);
    click(&mut h, egui::pos2(rows[0].1.min.x + 0.5, rows[0].1.center().y), Modifiers::SHIFT);
    // Shift+Right moves the end that was clicked, leaving the old caret where it was.
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowRight);
    h.run_steps(1);
    h.event(egui::Event::Text("Z".into()));
    h.run_steps(2);
    let saved = h.state().engine.session().tracks.iter().find(|t| t.id.0 == keys).map(|t| t.comments.clone()).unwrap();
    assert_eq!(saved, "aZ", "Shift+Right moved the clicked end and kept the old caret as the anchor");
}

/// A caret left in the lines the shortened box hides stays where it was when a Shift-click selects back to it.
#[test]
fn a_shift_click_keeps_a_caret_below_the_sixth_line() {
    let mut h = mix(Views::Comments);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
    let text = (1..=10).map(|n| format!("line{n:02}")).collect::<Vec<_>>().join("\n");
    h.state_mut().run("track.comments", json!({"track": keys, "comments": text})).unwrap();
    h.run_steps(4);
    // The caret goes to the end of the eighth line, then the box lets go of focus and shortens to six lines.
    h.get_by_label("Comments for Keys").focus();
    h.run_steps(2);
    press(&mut h, Modifiers::COMMAND, Key::End);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    press(&mut h, Modifiers::NONE, Key::ArrowUp);
    h.key_press(Key::Escape);
    h.run_steps(2);
    let (rows, _, elided) = painted_rows(&h, &text);
    assert!(elided, "the box shows the comment shortened: {rows:?}");
    click(&mut h, egui::pos2(rows[0].1.min.x + 0.5, rows[0].1.center().y), Modifiers::SHIFT);
    h.event(egui::Event::Text("Z".into()));
    h.run_steps(2);
    let saved = h.state().engine.session().tracks.iter().find(|t| t.id.0 == keys).map(|t| t.comments.clone()).unwrap();
    assert_eq!(saved, "Z\nline09\nline10", "the typing replaced the first eight lines");
}

/// A double-click that reaches a comments box not being edited, both clicks before the next frame, selects the
/// clicked word as it does while editing, so typing replaces it.
#[test]
fn a_quick_double_click_into_the_box_selects_the_word() {
    let mut h = mix(Views::Comments);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
    let text = "alpha beta\ngamma";
    h.state_mut().run("track.comments", json!({"track": keys, "comments": text})).unwrap();
    h.run_steps(4);
    let (rows, _, _) = painted_rows(&h, text);
    // Inside "beta", the first row's last word.
    let at = egui::pos2(rows[0].1.max.x - 2.0, rows[0].1.center().y);
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    // Queued events each get a frame of their own, so the clicks go straight into the next frame's input.
    for _ in 0..2 {
        for pressed in [true, false] {
            let click = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            h.input_mut().events.push(click);
        }
    }
    h.run_steps(3);
    h.event(egui::Event::Text("Z".into()));
    h.run_steps(2);
    let saved = h.state().engine.session().tracks.iter().find(|t| t.id.0 == keys).map(|t| t.comments.clone()).unwrap();
    assert_eq!(saved, "alpha Z\ngamma", "the typing replaced the double-clicked word");
}

/// A quick double-click past the ellipsis of a shortened comment's sixth line selects no hidden word: the caret
/// goes to the end of that line, as for a single click there.
#[test]
fn a_quick_double_click_past_the_ellipsis_selects_no_hidden_word() {
    let mut h = mix(Views::Comments);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.id.0).unwrap();
    let text = (1..=10).map(|n| format!("line{n:02}")).collect::<Vec<_>>().join("\n");
    h.state_mut().run("track.comments", json!({"track": keys, "comments": text})).unwrap();
    h.run_steps(4);
    let (rows, _, elided) = painted_rows(&h, &text);
    assert!(elided, "the comment is shortened to six lines");
    let at = egui::pos2(rows[5].1.max.x + 3.0, rows[5].1.center().y);
    assert!(rect_of(&h, "Comments for Keys").contains(at), "the click lands in the box");
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for _ in 0..2 {
        for pressed in [true, false] {
            let click = egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
            h.input_mut().events.push(click);
        }
    }
    h.run_steps(3);
    h.event(egui::Event::Text("X".into()));
    h.run_steps(2);
    let saved = h.state().engine.session().tracks.iter().find(|t| t.id.0 == keys).map(|t| t.comments.clone()).unwrap();
    let lines: Vec<&str> = saved.lines().collect();
    assert_eq!(lines.get(5).copied(), Some("line06X"), "typed after the sixth line: {saved:?}");
    assert_eq!(lines.get(6).copied(), Some("line07"), "the hidden seventh line is untouched: {saved:?}");
}

/// Clicks at `at` with `modifiers` held, letting the box settle after.
fn click(h: &mut Harness<'_, SoundApp>, at: egui::Pos2, modifiers: Modifiers) {
    h.event(egui::Event::ModifiersChanged(modifiers));
    h.event(egui::Event::PointerMoved(at));
    h.run_steps(1);
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers });
        h.run_steps(1);
    }
    h.run_steps(2);
    h.event(egui::Event::ModifiersChanged(Modifiers::NONE));
}
