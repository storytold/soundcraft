use super::*;
use egui::{Key, PointerButton, accesskit::Role};
use egui_kittest::{
    Harness,
    kittest::{NodeT as _, Queryable as _},
};

fn clickable_controls(offscreen: bool) -> Harness<'static, ()> {
    Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(320., 150.)).build_ui(move |ui| {
        egui::ScrollArea::vertical().show(ui, |ui| {
            if offscreen {
                ui.add_space(330.);
            }
            ui.web_link("Sources", "https://example.org/");
            Picker::from_label("Options").selected_text("One").show_ui(ui, |ui| {
                ui.choice(true, "Current option");
                ui.choice(false, "Other option");
            });
        });
    })
}
#[test]
fn selected_picker_row_has_an_outline_only_while_focused() {
    let mut h = clickable_controls(false);
    h.run_steps(3);
    h.get_by_role(Role::ComboBox).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    for focused in [true, false] {
        let row = h.get_by_role_and_label(Role::ListBoxOption, "Current option");
        assert_eq!(row.is_focused(), focused);
        assert_eq!(row.accesskit_node().is_selected(), Some(true));
        let rect = row.rect();
        let outlined = h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(face) if face.rect == rect && face.stroke.width > 0.0));
        assert_eq!(outlined, focused);
        if focused {
            h.key_press(Key::ArrowDown);
            h.run_steps(3);
        }
    }
}

/// The focus starts on the current choice however the list opens, but is drawn there only once a key is pressed.
#[test]
fn a_list_opened_with_the_pointer_marks_the_focused_row_from_the_first_key() {
    let mut h = clickable_controls(false);
    h.run_steps(3);
    h.get_by_role(Role::ComboBox).click();
    h.run_steps(4);
    let marked = |h: &Harness<'_, ()>, name: &str| {
        let row = h.get_by_role_and_label(Role::ListBoxOption, name);
        assert!(row.is_focused(), "{name} has the focus");
        let rect = row.rect();
        h.output().shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Rect(face) if face.rect == rect && face.stroke.width > 0.0))
    };
    assert!(!marked(&h, "Current option"));
    h.key_press(Key::ArrowDown);
    h.run_steps(3);
    assert!(marked(&h, "Other option"));
}

/// The list opens with its current choice over the field, scrolled to it if need be, and inside the window.
#[test]
fn a_list_opens_with_the_current_choice_over_the_field() {
    for (rows, chosen, space) in [(3, 0, 200.), (3, 2, 200.), (64, 0, 300.), (64, 30, 300.), (64, 63, 300.), (3, 2, 0.), (3, 0, 570.)] {
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(360., 600.)).build_ui(move |ui| {
            ui.add_space(space);
            Picker::from_label("Marker").selected_text("Chosen").show_ui(ui, |ui| {
                for row in 0..rows {
                    ui.choice(row == chosen, format!("Option {row}"));
                }
            });
        });
        h.run_steps(3);
        let field = h.get_by_role(Role::ComboBox).rect();
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(3);
        let case = format!("{chosen} of {rows}, {space} down");
        let row = h.get_by_role_and_label(Role::ListBoxOption, &format!("Option {chosen}")).rect();
        if space > 0. && space < 500. {
            assert!((row.center().y - field.center().y).abs() <= 1., "{case}: {row:?} over {field:?}");
        }
        let last = h.get_by_role_and_label(Role::ListBoxOption, &format!("Option {}", if rows == 3 { 2 } else { chosen })).rect();
        assert!(row.top() >= 0. && last.bottom() <= 600., "{case}: in the window");
        h.run_steps(20);
        let later = h.get_by_role_and_label(Role::ListBoxOption, &format!("Option {chosen}")).rect();
        assert_eq!(later, row, "{case}: it stays put");
    }
}

/// Near a window edge the list opens with another choice under the pointer. The second click of a double click on the
/// field must not choose it.
#[test]
fn a_double_click_on_a_field_keeps_its_choice() {
    for (first, space) in [(0, 0.), (1, 0.), (2, 0.), (0, 76.), (1, 76.), (2, 76.)] {
        let mut h = Harness::builder()
            .with_context_setup(crate::framework::install_headless)
            .with_size(egui::vec2(360., 110.))
            .with_step_dt(1. / 60.)
            .build_ui_state(
                move |ui, chosen: &mut usize| {
                    ui.add_space(space);
                    Picker::from_label("Format").selected_text(format!("Option {chosen}")).show_ui(ui, |ui| {
                        for row in 0..3 {
                            ui.choose(chosen, row, format!("Option {row}"));
                        }
                    });
                },
                first,
            );
        h.run_steps(3);
        let pos = h.get_by_role(Role::ComboBox).rect().center();
        h.event(egui::Event::PointerMoved(pos));
        for pressed in [true, false, true, false] {
            h.event(egui::Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run_steps(2);
        }
        h.run_steps(3);
        assert_eq!(*h.state(), first, "{space} below the top");
        // A later click on another choice still takes it.
        h.run_steps(30);
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(30);
        let other = (first + 1) % 3;
        h.get_by_role_and_label(Role::ListBoxOption, &format!("Option {other}")).click();
        h.run_steps(3);
        assert_eq!(*h.state(), other);
    }
}

#[test]
fn assistive_click_opens_a_list_below_the_viewport() {
    let mut h = clickable_controls(true);
    h.run_steps(3);
    h.get_by_role(Role::ComboBox).click_accesskit();
    h.run_steps(4);
    assert!(h.query_by_label("Current option").is_some());
}
#[test]
fn a_middle_click_or_assistive_click_below_the_viewport_opens_the_link() {
    for (offscreen, middle) in [(true, false), (false, true), (false, false)] {
        let mut h = clickable_controls(offscreen);
        h.run_steps(3);
        let link = h.get_by_role(Role::Link);
        assert_eq!(link.accesskit_node().data().url(), Some("https://example.org/"));
        if offscreen {
            link.click_accesskit();
        } else if middle {
            link.click_button(PointerButton::Middle);
        } else {
            link.click();
        }
        let mut opened = Vec::new();
        for _ in 0..5 {
            h.step();
            opened.extend(craft_ui::runtime::frame::take_output(&h.ctx).opened);
        }
        assert_eq!(opened, [craft_ui::runtime::open::OpenRequest::url("https://example.org/", true)]);
    }
}

#[test]
fn multi_word_link_wraps_across_lines_and_opens_in_a_new_tab() {
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(180., 160.)).build_ui(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.caption("Contributors:");
            ui.web_link("Ada Byron Lovelace", "https://example.org/ada");
        });
    });
    h.run_steps(3);
    let caption = h.get_by_role_and_label(Role::Label, "Contributors:").rect();
    let link = h.get_by_role_and_label(Role::Link, "Ada Byron Lovelace");
    assert_eq!(link.accesskit_node().data().url(), Some("https://example.org/ada"));
    let rect = link.rect();
    // The link starts on the caption's line and wraps to the next rather than moving whole.
    assert!(rect.top() <= caption.bottom(), "first word stays on the first line: caption={caption:?} link={rect:?}");
    assert!(rect.height() > caption.height() * 1.5, "multi-word link spans multiple rows: caption={caption:?} link={rect:?}");
    // Clicking the wrapped continuation on the second row opens the URL in a new tab.
    let second_row = egui::pos2(rect.left() + 8.0, rect.bottom() - 4.0);
    h.event(egui::Event::PointerMoved(second_row));
    h.step();
    for pressed in [true, false] {
        h.event(egui::Event::PointerButton { pos: second_row, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.step();
    }
    let mut opened = Vec::new();
    for _ in 0..5 {
        h.step();
        opened.extend(craft_ui::runtime::frame::take_output(&h.ctx).opened);
    }
    assert_eq!(opened, [craft_ui::runtime::open::OpenRequest::url("https://example.org/ada", true)]);
}

#[test]
fn wrapped_and_unwrapped_links_share_the_same_font_size() {
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(170., 160.)).build_ui(|ui| {
        ui.horizontal_wrapped(|ui| {
            ui.web_link("Ada", "https://example.org/ada");
            ui.caption("and");
            ui.web_link("Ada Byron Lovelace", "https://example.org/lovelace");
        });
    });
    h.run_steps(3);
    let shape_of = |label: &str| {
        h.output()
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some((text.galley.rows.len(), text.galley.job.sections[0].format.font_id.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing painted link {label}"))
    };
    let (single_rows, single_font) = shape_of("Ada");
    let (wrapped_rows, wrapped_font) = shape_of("Ada Byron Lovelace");
    assert_eq!(single_rows, 1, "short link stays on one line");
    assert!(wrapped_rows >= 2, "long link wraps across multiple lines");
    assert_eq!(wrapped_font, single_font, "wrapped link uses the same font as the single-line Craft link");
}
// Render enough rows that the initial selection and the assistive
// focus target cannot both be in the viewport.
#[test]
fn long_picker_follows_an_offscreen_selection_and_tab_focus() {
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(360., 190.)).build_ui_state(
        |ui, chosen: &mut usize| {
            Picker::from_label("Marker").selected_text(format!("Marker {chosen}")).show_ui(ui, |ui| {
                for row in 0..64 {
                    ui.choose(chosen, row, format!("Option {row}"));
                }
            });
        },
        44,
    );
    h.run_steps(3);
    h.get_by_role(Role::ComboBox).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(4);
    assert!(h.get_by_label("Option 44").is_focused());
    h.key_press(Key::Tab);
    h.run_steps(3);
    assert!(h.get_by_label("Option 45").is_focused());
    h.key_press(Key::ArrowUp);
    h.run_steps(3);
    assert!(h.get_by_label("Option 44").is_focused());
    h.get_by_label("Option 10").focus();
    h.run_steps(3);
    h.key_press(Key::ArrowDown);
    h.run_steps(3);
    assert!(h.get_by_label("Option 11").is_focused());
    h.key_press(Key::Enter);
    h.run_steps(3);
    assert_eq!(*h.state(), 11);
}
#[test]
fn outside_click_clears_the_closed_pickers_focus_policy() {
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(460., 300.)).build_ui_state(
        |ui, trigger: &mut egui::Id| {
            let result = Picker::from_label("Marker").selected_text("One").show_ui(ui, |ui| {
                ui.choice(true, "First");
            });
            *trigger = result.response.id;
            ui.add_space(180.);
            ui.action("Outside");
        },
        egui::Id::NULL,
    );
    h.run_steps(3);
    h.get_by_role(Role::ComboBox).focus();
    h.run_steps(2);
    h.key_press(Key::Enter);
    h.run_steps(1);
    let pending = h.state().with("popup").with("focus_pending");
    h.get_by_label("Outside").click();
    h.run_steps(3);
    assert!(h.query_by_label("First").is_none());
    assert_eq!(h.ctx.data(|d| d.get_temp::<bool>(pending)), None);
}

#[test]
fn replacing_a_picker_clears_its_pending_focus_note() {
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(460., 300.)).build_ui_state(
        |ui, first_id: &mut egui::Id| {
            ui.horizontal(|ui| {
                let first = Picker::new("kind").selected_text("Audio").show_ui(ui, |_| {});
                *first_id = first.response.id;
                Picker::new("format").selected_text("Stereo").show_ui(ui, |ui| {
                    ui.choice(true, "Stereo");
                    ui.choice(false, "Mono");
                });
            });
        },
        egui::Id::NULL,
    );
    h.run_steps(3);
    // Open the first picker (with no enabled rows, focus_pending stays set while open),
    // then immediately replace it by clicking the second picker.
    h.get_by_value("Audio").click();
    h.run_steps(2);
    let pending = h.state().with("popup").with("focus_pending");
    assert_eq!(h.ctx.data(|d| d.get_temp::<bool>(pending)), Some(true));
    h.get_by_value("Stereo").click();
    h.run_steps(3);
    assert!(h.query_by_role_and_label(Role::ListBoxOption, "Mono").is_some());
    assert_eq!(h.ctx.data(|d| d.get_temp::<bool>(pending)), None, "replaced picker must clear focus_pending");
}

#[test]
fn picker_returns_focus_after_keyboard_close_even_when_opened_by_mouse_and_exposes_list_options() {
    for close in [Key::Enter, Key::Space, Key::Escape] {
        let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(360., 220.)).build_ui_state(
            |ui, chosen: &mut usize| {
                Picker::from_label("Subdivision").selected_text(format!("Option {chosen}")).show_ui(ui, |ui| {
                    for row in 0..3 {
                        ui.choose(chosen, row, format!("Option {row}"));
                    }
                });
            },
            0,
        );
        h.run_steps(3);
        h.get_by_role(Role::ComboBox).click();
        h.run_steps(3);
        let opt0 = h.get_by_role_and_label(Role::ListBoxOption, "Option 0");
        let opt1 = h.get_by_role_and_label(Role::ListBoxOption, "Option 1");
        assert_eq!(opt0.accesskit_node().is_selected(), Some(true));
        assert_eq!(opt0.accesskit_node().toggled(), None);
        assert_eq!(opt1.accesskit_node().is_selected(), Some(false));
        assert_eq!(opt1.accesskit_node().toggled(), None);
        h.key_press(Key::ArrowDown);
        h.run_steps(2);
        h.key_press(close);
        h.run_steps(3);
        assert!(h.query_by_role(Role::ListBoxOption).is_none(), "{close:?} closes the list");
        assert!(h.get_by_role(Role::ComboBox).is_focused(), "{close:?} returns focus to the picker");
        assert_eq!(*h.state(), if close == Key::Escape { 0 } else { 1 });
    }

    // Choosing a row by pointer click leaves focus alone so Space stays free for playback.
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(360., 220.)).build_ui_state(
        |ui, chosen: &mut usize| {
            Picker::from_label("Subdivision").selected_text(format!("Option {chosen}")).show_ui(ui, |ui| {
                for row in 0..3 {
                    ui.choose(chosen, row, format!("Option {row}"));
                }
            });
        },
        0,
    );
    h.run_steps(3);
    h.get_by_role(Role::ComboBox).click();
    h.run_steps(3);
    h.get_by_role_and_label(Role::ListBoxOption, "Option 2").click();
    h.run_steps(3);
    assert_eq!(*h.state(), 2);
    assert!(!h.get_by_role(Role::ComboBox).is_focused(), "pointer click leaves focus alone");
    assert!(h.ctx.memory(|m| m.focused()).is_none(), "no stale focus remains after pointer pick");
}

#[test]
fn truncated_web_link_fits_its_column_and_ends_with_an_ellipsis() {
    let full = "Ada Byron Lovelace Countess of Lovelace";
    let column_width = 90.0;
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(egui::vec2(240., 120.)).build_ui(move |ui| {
        ui.allocate_ui(egui::vec2(column_width, 40.0), |ui| {
            ui.set_max_width(column_width);
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
            ui.web_link(full, "https://example.org/ada");
        });
    });
    h.run_steps(3);
    let link = h.get_by_role_and_label(Role::Link, full);
    assert_eq!(link.accesskit_node().data().url(), Some("https://example.org/ada"));
    assert!(link.rect().width() <= column_width + 0.5, "link rect {:?} exceeds column width {column_width}", link.rect());
    let (shown, bounds) = h
        .output()
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            egui::Shape::Text(t) if t.galley.text().starts_with("Ada") => Some((t.galley.text().to_owned(), t.visual_bounding_rect())),
            _ => None,
        })
        .expect("truncated link paints its text");
    assert!(shown.ends_with('…') && shown.len() < full.len(), "expected ellipsis truncation, got {shown:?}");
    assert!(bounds.width() <= column_width + 0.5, "painted link {bounds:?} exceeds column width {column_width}");
}
