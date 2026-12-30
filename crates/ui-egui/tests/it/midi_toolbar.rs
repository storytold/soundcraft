//! The MIDI Editor's toolbar and help text in a header too narrow for them: the toolbar moves to a
//! row of its own instead of sliding under the editor's title and every button stays reachable by
//! Tab, and the help text ends in "…" instead of running past the header or under the buttons,
//! while it still reads whole to a screen reader.
use egui::accesskit::Role;
use egui::{Key, Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use soundcraft_ui_egui::SoundApp;

/// Where `text` is painted, as the rect of its galley.
fn painted(h: &Harness<'_, SoundApp>, text: &str) -> Vec<Rect> {
    h.output()
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2())),
            _ => None,
        })
        .collect()
}

#[test]
fn in_a_narrow_editor_the_toolbar_clears_the_title_and_tab_scrolls_to_the_last_button() {
    let (mut h, _) = crate::midi_note_ops::editor(&[(60, 0, 480)]);
    let window = vec2(1000.0, 700.0);
    h.set_size(window);
    h.run_steps(6);
    let first = h.get_by_role_and_label(Role::Button, "Reverse Notes").rect();
    // The header's title: where the toolbar shares its row, it clears the title.
    for title in painted(&h, "MIDI EDITOR") {
        assert!(!title.y_range().intersects(first.y_range()) || first.min.x >= title.max.x, "the first button {first:?} covers the title {title:?}");
    }

    h.get_by_role_and_label(Role::Button, "Reverse Notes").focus();
    h.run_steps(2);
    for _ in 0..20 {
        if h.query_by_role_and_label(Role::Button, "Quantize options").is_some_and(|n| n.is_focused()) {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    h.run_steps(4);
    let last = h.get_by_role_and_label(Role::Button, "Quantize options");
    assert!(last.is_focused(), "Tab reaches the last button");
    let seen = Rect::from_min_size(egui::Pos2::ZERO, window);
    assert!(seen.contains_rect(last.rect()), "the last button {:?} is out of view in {seen:?}", last.rect());
}

#[test]
fn in_a_narrow_editor_the_hint_ends_in_an_ellipsis_before_the_toolbar_and_reads_whole() {
    let (mut h, _) = crate::midi_note_ops::editor(&[(60, 0, 480)]);
    h.set_size(vec2(700.0, 700.0));
    h.run_steps(6);
    let first = h.get_by_role_and_label(Role::Button, "Reverse Notes").rect();
    let (shown, elided) = h
        .output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text().starts_with("Melody ·") => Some((t.galley.rect.translate(t.pos.to_vec2()), t.galley.elided)),
            _ => None,
        })
        .expect("the hint is drawn");
    assert!(elided, "the hint is cut without an ellipsis");
    assert!(shown.max.x <= 700.0, "the hint {shown:?} runs past the editor");
    // Where the toolbar shares the hint's row, the hint stops short of it.
    assert!(!shown.y_range().intersects(first.y_range()) || shown.max.x <= first.min.x, "the hint {shown:?} runs under the first button {first:?}");
    let whole = |l: &str| l.starts_with("Melody ·") && l.contains("Delete: remove") && l.ends_with("Alt+wheel: row height");
    // A label's text is its accessible value, as for `ui.label`.
    assert!(h.query_by(|n| n.role() == Role::Label && n.value().is_some_and(|v| whole(&v))).is_some(), "the whole hint isn't readable");
}
