//! The MIDI Editor's toolbar in a header too narrow for its buttons: it scrolls sideways, as the
//! Edit window's toolbar does (#264), instead of sliding under the editor's title, and the help
//! text before it ends in "…" where it is cut.
use egui::accesskit::Role;
use egui::{Key, Rect, Shape, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use soundcraft_ui_egui::SoundApp;

/// Where `text` is painted on the row at height `y`, and the clip rect it is painted in.
fn painted(h: &Harness<'_, SoundApp>, text: &str, y: f32) -> Option<(Rect, Rect)> {
    h.output().shapes.iter().find_map(|c| match &c.shape {
        Shape::Text(t) if t.galley.text() == text => {
            Some((t.galley.rect.translate(t.pos.to_vec2()), c.clip_rect)).filter(|(r, _)| r.y_range().contains(y))
        }
        _ => None,
    })
}

#[test]
fn in_a_narrow_editor_the_toolbar_clears_the_title_and_tab_scrolls_to_the_last_button() {
    let (mut h, _) = crate::midi_note_ops::editor(&[(60, 0, 480)]);
    h.set_size(vec2(1000.0, 700.0));
    h.run_steps(6);
    let first = h.get_by_role_and_label(Role::Button, "Reverse Notes").rect();
    let row = first.center().y;
    // The header's title, not the bottom bar's tab of the same name.
    let (title, _) = painted(&h, "MIDI EDITOR", row).expect("the editor's title is drawn on the toolbar's row");
    assert!(first.min.x >= title.max.x, "the first button {first:?} covers the title {title:?}");
    let visible = |h: &Harness<'_, SoundApp>| painted(h, "Legato", row).is_some_and(|(r, clip)| clip.contains_rect(r));
    assert!(!visible(&h), "the window is narrow enough that the last button starts out of view");

    h.get_by_role_and_label(Role::Button, "Reverse Notes").focus();
    h.run_steps(2);
    for _ in 0..20 {
        if h.query_by_role_and_label(Role::Button, "Legato").is_some_and(|n| n.is_focused()) {
            break;
        }
        h.key_press(Key::Tab);
        h.run_steps(2);
    }
    h.run_steps(4);
    assert!(h.get_by_role_and_label(Role::Button, "Legato").is_focused(), "Tab reaches the last button");
    assert!(visible(&h), "the focused button scrolls into view");
}

#[test]
fn in_a_narrow_editor_the_hint_ends_in_an_ellipsis_before_the_toolbar_and_reads_whole() {
    let (mut h, _) = crate::midi_note_ops::editor(&[(60, 0, 480)]);
    h.set_size(vec2(1300.0, 700.0));
    h.run_steps(6);
    let first = h.get_by_role_and_label(Role::Button, "Reverse Notes").rect();
    let row = first.center().y;
    let (shown, elided) = h
        .output()
        .shapes
        .iter()
        .find_map(|c| match &c.shape {
            Shape::Text(t) if t.galley.text().starts_with("Melody ·") => {
                Some((t.galley.rect.translate(t.pos.to_vec2()), t.galley.elided)).filter(|(r, _)| r.y_range().contains(row))
            }
            _ => None,
        })
        .expect("the hint is drawn on the toolbar's row");
    assert!(elided, "the hint is cut at the toolbar without an ellipsis");
    assert!(shown.max.x <= first.min.x, "the hint {shown:?} runs under the first button {first:?}");
    let whole = |l: &str| l.starts_with("Melody ·") && l.ends_with("Delete: remove");
    // A label's text is its accessible value, as for `ui.label`.
    assert!(h.query_by(|n| n.role() == Role::Label && n.value().is_some_and(|v| whole(&v))).is_some(), "the whole hint isn't readable");
}
