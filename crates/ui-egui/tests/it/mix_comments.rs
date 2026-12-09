//! With Comments shown, a Mix strip's comments box sits at the foot of the strip, under the name plate
//! and over the track colour band, and only the fader gives up room for it.

use egui::accesskit::Role;
use egui::{Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use serde_json::json;
use soundcraft_ui_egui::mix_window::strip_width;
use soundcraft_ui_egui::{Services, SoundApp};

fn mix(comments: bool) -> Harness<'static, SoundApp> {
    let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, Services::default());
    for name in ["Kick", "Keys"] {
        app.run("track.new", json!({"name": name})).unwrap();
    }
    app.run("window.mix", json!({})).unwrap();
    if comments {
        app.run("view.mix_section", json!({"section": "comments"})).unwrap();
    }
    assert!(app.ui.mix_views.iter().any(|v| v == "color"), "the colour band is on by default");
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

fn rect_of(h: &Harness<'_, SoundApp>, label: &str) -> Rect {
    h.get_by_label(label).rect()
}

/// The strip's column, from its fader across one strip width.
fn column_x(h: &Harness<'_, SoundApp>, track: &str) -> egui::Rangef {
    let fader = rect_of(h, &format!("{track} level"));
    egui::Rangef::new(fader.min.x - 8.0, fader.min.x - 8.0 + strip_width(false))
}

/// The lowest painted text reading `track` inside its strip: the name plate.
fn name_plate(h: &Harness<'_, SoundApp>, track: &str) -> Rect {
    let x = column_x(h, track);
    h.output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.job.text == track => Some(t.visual_bounding_rect()),
            _ => None,
        })
        .filter(|r| x.contains(r.center().x))
        .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("the strip paints its name")
}

/// The track colour band: a strip-wide rectangle a few points tall in the strip's column.
fn colour_band(h: &Harness<'_, SoundApp>, track: &str) -> Rect {
    let x = column_x(h, track);
    h.output()
        .shapes
        .iter()
        .filter_map(|s| match &s.shape {
            Shape::Rect(r) if r.rect.height() < 8.0 && (r.rect.width() - strip_width(false)).abs() < 1.0 => Some(r.rect),
            _ => None,
        })
        .filter(|r| x.contains(r.center().x))
        .max_by(|a, b| a.min.y.total_cmp(&b.min.y))
        .expect("the strip paints its colour band")
}

#[test]
fn the_comments_box_sits_under_the_name_and_over_the_colour_band() {
    let h = mix(true);
    let comments = rect_of(&h, "Comments for Keys");
    let name = name_plate(&h, "Keys");
    let band = colour_band(&h, "Keys");
    let fader = rect_of(&h, "Keys level");
    assert!(comments.min.y >= name.max.y, "comments {comments:?} start under the name {name:?}");
    assert!(comments.max.y <= band.min.y, "comments {comments:?} end over the colour band {band:?}");
    assert!(fader.max.y < name.min.y, "the fader {fader:?} stays above the name {name:?}");
    assert_eq!(rect_of(&h, "Comments for Kick").min.y, comments.min.y, "strips line up");
}

#[test]
fn comments_take_their_room_from_the_fader_only() {
    let off = mix(false);
    let on = mix(true);
    for label in ["Output for Keys", "Automation mode for Keys"] {
        assert_eq!(rect_of(&on, label), rect_of(&off, label), "{label} keeps its place");
    }
    let (fader_on, fader_off) = (rect_of(&on, "Keys level"), rect_of(&off, "Keys level"));
    assert_eq!(fader_on.min.y, fader_off.min.y, "the fader starts where it did");
    assert!(fader_on.height() < fader_off.height(), "the fader is shorter with comments: {fader_on:?} vs {fader_off:?}");
    assert!(colour_band(&on, "Keys").min.y == colour_band(&off, "Keys").min.y, "the colour band stays at the very bottom");
}

#[test]
fn typing_in_the_comments_box_saves_the_track_comments() {
    let mut h = mix(true);
    h.get_by_label("Comments for Keys").focus();
    h.run_steps(2);
    h.event(egui::Event::Text("lead vocal double".into()));
    h.run_steps(2);
    let keys = h.state().engine.session().tracks.iter().find(|t| t.name == "Keys").map(|t| t.comments.clone());
    assert_eq!(keys.as_deref(), Some("lead vocal double"));
    assert!(h.get_by_label("Comments for Keys").is_focused(), "focus stays in the box");
}

/// Focus follows the strip top to bottom: egui moves focus in the order controls are made, which the
/// accessibility tree keeps, so the comments box comes after the strip's fader and before the next strip.
#[test]
fn the_comments_box_follows_the_fader_and_volume_in_focus_order() {
    let h = mix(true);
    let order: Vec<String> = h.get_all_by(|n| n.role() != Role::Label).filter_map(|n| n.accesskit_node().label()).collect();
    let at = |prefix: &str| order.iter().position(|l| l.starts_with(prefix)).unwrap_or_else(|| panic!("no {prefix} in {order:?}"));
    let comments = at("Comments for Kick");
    assert!(at("Output for Kick") < comments && at("Kick level") < comments, "{order:?}");
    assert!(comments < at("Insert A for Keys"), "the next strip comes after: {order:?}");
}
