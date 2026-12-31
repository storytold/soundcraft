use super::{Action, EditorUi};
use egui::{Align, Context, Layout, RawInput, Rect, Shape, vec2};

#[test]
fn a_caption_paints_the_last_letter_without_widening_its_row() {
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    crate::theme::apply(&ctx, false);
    let mut row = Rect::NOTHING;
    let mut out = ctx.run_ui(RawInput::default(), |ui| row = ui.caption("Singer").rect);
    out.textures_delta.clear();
    let (text, clip) = out
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == "Singer" => Some((t, s.clip_rect)),
            _ => None,
        })
        .unwrap();
    assert!((text.galley.rect.width() - row.width()).abs() < 0.5);
    let ink = text.galley.mesh_bounds.translate(text.pos.to_vec2());
    assert!(clip.right() >= ink.right(), "glyphs {ink:?} extend beyond {clip:?}");
}

#[test]
fn a_wide_button_follows_the_columns_alignment_and_keeps_a_visible_focus_ring() {
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    for light in [false, true] {
        crate::theme::apply(&ctx, light);
        for align in [Align::Min, Align::Center, Align::Max] {
            let mut rect = Rect::NOTHING;
            let mut start = 0.;
            let mut stroke = egui::Stroke::NONE;
            for pass in 0..3 {
                let mut out = ctx.run_ui(RawInput::default(), |ui| {
                    ui.with_layout(Layout::top_down_justified(align), |ui| {
                        ui.set_width(250.);
                        let response = ui.add(Action::new("Reset Logging").min_size(vec2(200., 0.)));
                        response.request_focus();
                        rect = response.rect;
                        let pad = ui.spacing().button_padding.x;
                        start = egui::Align2([align, Align::Center]).pos_in_rect(&rect.shrink(pad)).x;
                        stroke = ui.visuals().widgets.active.bg_stroke;
                    });
                });
                out.textures_delta.clear();
                if pass == 2 {
                    let text = out
                        .shapes
                        .iter()
                        .find_map(|s| match &s.shape {
                            Shape::Text(t) if t.galley.text() == "Reset Logging" => Some(t.galley.rect.translate(t.pos.to_vec2())),
                            _ => None,
                        })
                        .unwrap();
                    assert!((egui::Align2([align, Align::Center]).pos_in_rect(&text).x - start).abs() < 0.5, "{align:?} {text:?} inside {rect:?}");
                    assert!(out.shapes.iter().any(|s| matches!(&s.shape,Shape::Rect(r) if r.rect.contains(rect.center()) && r.stroke.color==stroke.color && r.stroke.width==stroke.width)));
                }
            }
        }
    }
    crate::theme::apply(&ctx, false);
}

#[test]
fn a_selected_choice_uses_the_application_selection_colours() {
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    for light in [false, true] {
        crate::theme::apply(&ctx, light);
        let mut out = ctx.run_ui(RawInput::default(), |ui| {
            ui.choice(true, "General");
        });
        out.textures_delta.clear();
        let selection = ctx.global_style().visuals.selection;
        let text = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "General" => Some(t),
                _ => None,
            })
            .unwrap();
        let section = text.galley.job.sections[0].format.color;
        let ink = text.override_text_color.unwrap_or(if section == egui::Color32::PLACEHOLDER { text.fallback_color } else { section });
        assert_eq!(ink, selection.stroke.color);
        assert!(
            out.shapes
                .iter()
                .any(|s| matches!(&s.shape,Shape::Rect(r) if r.fill==selection.bg_fill && r.rect.contains(text.visual_bounding_rect().center())))
        );
    }
    crate::theme::apply(&ctx, false);
}

#[test]
fn offscreen_captions_pickers_and_links_skip_painting_while_keeping_accessibility() {
    use super::Picker;
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    crate::theme::apply(&ctx, false);
    ctx.enable_accesskit();

    const ROWS: usize = 100;
    let mut out = egui::FullOutput::default();
    for _ in 0..3 {
        out = ctx.run_ui(RawInput::default(), |ui| {
            egui::ScrollArea::vertical().max_height(100.0).show(ui, |ui| {
                for i in 0..ROWS {
                    ui.horizontal(|ui| {
                        ui.caption(format!("Caption row {i}"));
                        Picker::new(("pick_row", i)).selected_text(format!("Option {i}")).show_ui(ui, |_| {});
                        ui.web_link(format!("Link {i}"), "https://example.com");
                    });
                }
            });
        });
        out.textures_delta.clear();
    }

    let drawn_captions = out.shapes.iter().filter(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().starts_with("Caption row "))).count();
    let drawn_pickers = out.shapes.iter().filter(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().starts_with("Option "))).count();
    let drawn_links = out.shapes.iter().filter(|s| matches!(&s.shape, Shape::Text(t) if t.galley.text().starts_with("Link "))).count();
    assert!(drawn_captions > 0 && drawn_captions < ROWS / 4, "only visible captions paint, drew {drawn_captions} of {ROWS}");
    assert!(drawn_pickers > 0 && drawn_pickers < ROWS / 4, "only visible pickers paint, drew {drawn_pickers} of {ROWS}");
    assert!(drawn_links > 0 && drawn_links < ROWS / 4, "only visible links paint, drew {drawn_links} of {ROWS}");

    let update = out.platform_output.accesskit_update.expect("accesskit update");
    let last = ROWS - 1;
    assert!(
        update.nodes.iter().any(|(_, n)| n.role() == egui::accesskit::Role::Label && n.value() == Some(&format!("Caption row {last}"))),
        "offscreen caption keeps its Label role and value"
    );
    assert!(
        update.nodes.iter().any(|(_, n)| n.role() == egui::accesskit::Role::ComboBox && n.value() == Some(&format!("Option {last}"))),
        "offscreen closed picker keeps its ComboBox role and value"
    );
    assert!(
        update.nodes.iter().any(|(_, n)| n.role() == egui::accesskit::Role::Link && n.label() == Some(&format!("Link {last}"))),
        "offscreen web link keeps its Link role and label"
    );
}

#[test]
fn long_actions_and_choices_stay_inside_their_column() {
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    let long = "A recording session name with far too many words for a single line in this column";
    for _ in 0..3 {
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            ui.set_max_width(220.);
            let width = ui.available_width();
            let short = ui.action("Singer").rect;
            for row in [ui.action(long), ui.choice(false, long), ui.choice(true, long)] {
                assert!(row.rect.width() <= width + 0.5, "{row:?}");
                assert!(row.rect.height() > short.height());
            }
        });
        output.textures_delta.clear();
        let wraps = output
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text()==long && t.galley.rows.len()>1 && !t.galley.elided))
            .count();
        assert_eq!(wraps, 3, "each button paints its entire name");
    }
}

#[test]
fn the_picker_and_its_wrapping_caption_share_the_column() {
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    let name = "A long translated caption for choosing a sound or a file";
    for value in ["Singer", "A value that cannot fit into the remaining width of the panel on one line"] {
        for _ in 0..3 {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                ui.set_max_width(230.);
                let width = ui.available_width();
                let row = ui.scope(|ui| super::Picker::from_label(name).selected_text(value).show_ui(ui, |_| {}).response.rect);
                assert!(row.response.rect.width() <= width + 0.5, "{:?}", row.response.rect);
                assert!(row.response.rect.height() > row.inner.height());
            });
            output.textures_delta.clear();
            assert!(
                output.shapes.iter().any(|s| matches!(&s.shape,Shape::Text(t) if t.galley.text()==name && t.galley.rows.len()>1 && !t.galley.elided))
            );
        }
    }
}

#[test]
fn a_radio_group_uses_the_same_compact_height_as_other_fields() {
    use craft_ui::contract::{Bind, Props as _, Show as _};
    use egui_kittest::{Harness, kittest::Queryable};
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).build_ui(|ui| {
        super::options(ui, "Mode", &mut 1u8, [(1u8, "Choice"), (2u8, "Loop")]);
        craft_ui::text::TextField::new("Compact", Bind::given(String::new())).size(craft_theme::ControlSize::Sm).show(ui);
        craft_ui::choice::Radio::new(3u8).label("Regular").show(ui);
    });
    h.run();
    let compact = h.get_by_role_and_label(egui::accesskit::Role::TextInput, "Compact").rect().height();
    let regular = h.get_by_role_and_label(egui::accesskit::Role::RadioButton, "Regular").rect().height();
    assert!(compact < regular, "compact height ({compact}) should be shorter than regular ({regular})");
    for name in ["Choice", "Loop"] {
        let height = h.get_by_role_and_label(egui::accesskit::Role::RadioButton, name).rect().height();
        assert!((height - compact).abs() < 0.5, "{name} height {height} should match compact field height {compact}");
    }
}

#[test]
fn the_bit_depth_field_keeps_its_width_when_the_caption_fits() {
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    for _ in 0..3 {
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            ui.set_max_width(170.);
            let width = ui.spacing().combo_width;
            let row = ui.scope(|ui| super::Picker::from_label("Bit Depth").selected_text("24-bit").show_ui(ui, |_| {}).response.rect);
            assert_eq!(row.inner.width(), width);
            assert!(row.response.rect.width() <= 170.5);
        });
        output.textures_delta.clear();
    }
}

#[test]
fn short_preset_names_keep_the_same_left_edge_when_selected() {
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    for selected in [false, true] {
        let mut left = 0.;
        for _ in 0..3 {
            let mut output = ctx.run_ui(RawInput::default(), |ui| {
                ui.with_layout(Layout::top_down(Align::Min), |ui| {
                    let name = egui::RichText::new("Warm").size(12.);
                    let row = ui.add(Action::choice(selected, name).min_size(vec2(260., 24.)));
                    left = row.rect.left() + ui.spacing().button_padding.x;
                });
            });
            output.textures_delta.clear();
            let text = output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == "Warm" => Some(t.pos.x),
                    _ => None,
                })
                .unwrap();
            assert!((text - left).abs() < 0.5, "{selected:?} {text} instead of {left}");
        }
    }
}

#[test]
fn an_offscreen_selected_choice_keeps_its_selected_state() {
    use egui::accesskit::{Role, Toggled};
    use egui_kittest::{
        Harness,
        kittest::{NodeT as _, Queryable as _},
    };
    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(160.0, 100.0)).build_ui(|ui| {
        egui::ScrollArea::horizontal().horizontal_scroll_offset(400.0).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.choice(true, "Sorted");
                ui.choice(false, "Other");
                ui.add_space(500.0);
                ui.caption("Tail");
            });
        });
    });
    h.run_steps(3);
    assert!(
        !h.output().shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t) if matches!(t.galley.text(), "Sorted" | "Other"))),
        "choices scrolled past the viewport skip painting"
    );
    assert_eq!(h.get_by_role_and_label(Role::Button, "Sorted").accesskit_node().toggled(), Some(Toggled::True));
    assert_eq!(h.get_by_role_and_label(Role::Button, "Other").accesskit_node().toggled(), Some(Toggled::False));
}

#[test]
fn popup_buttons_keep_their_frame_outside_real_menus() {
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    crate::theme::apply(&ctx, false);

    let mut plain_rect = Rect::NOTHING;
    let mut custom_kind_rect = Rect::NOTHING;
    let mut menu_rect = Rect::NOTHING;
    let mut out = egui::FullOutput::default();
    for _ in 0..3 {
        out = ctx.run_ui(RawInput::default(), |ui| {
            let a = ui.action("Open Popup");
            egui::Popup::from_response(&a).open(true).show(|ui| {
                plain_rect = ui.action("Popup Action").rect;
            });
            let b = ui.action("Open Custom Popup");
            egui::Popup::new(
                egui::Id::unique("custom_menu_kind_popup"),
                ui.ctx().clone(),
                egui::PopupAnchor::Position(b.rect.left_bottom()),
                ui.layer_id(),
            )
            .kind(egui::PopupKind::Menu)
            .open(true)
            .show(|ui| {
                custom_kind_rect = ui.action("Custom Popup Action").rect;
            });
            let c = ui.action("Open Menu");
            egui::Popup::menu(&c).open(true).show(|ui| {
                menu_rect = ui.action("Menu Action").rect;
            });
        });
        out.textures_delta.clear();
    }
    let has_frame = |rect: Rect| {
        out.shapes.iter().any(|s| match &s.shape {
            Shape::Rect(r) => {
                r.rect.contains(rect.center())
                    && r.rect.width() <= rect.width() + 4.0
                    && r.rect.height() <= rect.height() + 4.0
                    && (r.fill.a() > 0 || (r.stroke.width > 0.0 && r.stroke.color.a() > 0))
            }
            _ => false,
        })
    };
    assert!(has_frame(plain_rect), "non-menu popup button must paint a button frame");
    assert!(has_frame(custom_kind_rect), "custom PopupKind::Menu popup without menu_style must paint a button frame");
    assert!(!has_frame(menu_rect), "idle menu row must stay frameless");
    crate::theme::apply(&ctx, false);
}

#[test]
fn a_disabled_compact_or_wide_action_dims_its_label() {
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    let contrast = |ink: egui::Color32, bg: egui::Color32| {
        let luma = |c: egui::Color32| 0.2126 * f32::from(c.r()) + 0.7152 * f32::from(c.g()) + 0.0722 * f32::from(c.b());
        (luma(ink) - luma(bg)).abs() * (f32::from(ink.a()) / 255.0)
    };
    for light in [false, true] {
        crate::theme::apply(&ctx, light);
        let mode = if light { craft_theme::Mode::Light } else { craft_theme::Mode::Dark };
        let mut rects = [Rect::NOTHING; 4];
        let mut out = egui::FullOutput::default();
        for _ in 0..3 {
            let root = craft_ui::runtime::env::RootEnv::new().library_theme(crate::theme::shared_theme()).mode(mode);
            craft_ui::shell::embed::before_input(&ctx, |_| craft_ui::runtime::frame::FrameInput::new(root.clone()));
            out = ctx.run_ui(RawInput::default(), |ui| {
                rects[0] = ui.add_enabled_control(true, Action::new("Wide On").min_size(vec2(120., 24.))).rect;
                rects[1] = ui.add_enabled_control(false, Action::new("Wide Off").min_size(vec2(120., 24.))).rect;
                rects[2] = ui.add_enabled_control(true, Action::new("Small On").small()).rect;
                rects[3] = ui.add_enabled_control(false, Action::new("Small Off").small()).rect;
            });
            out.textures_delta.clear();
        }
        let inspect = |label: &str, rect: Rect| {
            let fill = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Rect(r) if r.rect.contains(rect.center()) && r.fill.a() > 0 => Some(r.fill),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing frame for {label}"));
            let ink = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label => {
                        let section = t.galley.job.sections[0].format.color;
                        Some(t.override_text_color.unwrap_or(if section == egui::Color32::PLACEHOLDER { t.fallback_color } else { section }))
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"));
            contrast(ink, fill)
        };
        assert!(inspect("Wide Off", rects[1]) < inspect("Wide On", rects[0]), "light={light}: disabled wide action should dim its label");
        assert!(inspect("Small Off", rects[3]) < inspect("Small On", rects[2]), "light={light}: disabled compact action should dim its label");
    }
    crate::theme::apply(&ctx, false);
}

#[test]
fn formatted_choice_and_action_truncate_with_ellipsis_in_a_narrow_cell() {
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    crate::theme::apply(&ctx, false);

    let cell_width = 36.0;
    for (label, selected, frameless, right_aligned) in [
        ("Commits", Some(false), false, true),
        ("Commits", Some(true), false, true),
        ("Name", Some(false), false, false),
        ("MAKER ▲", None, true, false),
    ] {
        let mut cell = Rect::NOTHING;
        let mut button = Rect::NOTHING;
        let mut out = egui::FullOutput::default();
        for _ in 0..3 {
            out = ctx.run_ui(RawInput::default(), |ui| {
                let layout = if right_aligned { Layout::right_to_left(Align::Center) } else { Layout::left_to_right(Align::Center) };
                cell = ui
                    .allocate_ui_with_layout(vec2(cell_width, 24.0), layout, |ui| {
                        ui.set_max_width(cell_width);
                        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                        if frameless {
                            ui.spacing_mut().button_padding.x = 0.0;
                        }
                        let rich = egui::RichText::new(label).strong();
                        button = match selected {
                            Some(on) => ui.choice(on, rich).rect,
                            None => ui.add(Action::new(rich).frame(!frameless)).rect,
                        };
                    })
                    .response
                    .rect;
            });
            out.textures_delta.clear();
        }
        assert!(button.width() <= cell_width + 0.5, "{label}: button {button:?} exceeds cell {cell_width}");
        let (galley, bounds, clip) = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == label => Some((&t.galley, t.visual_bounding_rect(), s.clip_rect)),
                _ => None,
            })
            .unwrap_or_else(|| panic!("missing painted text for {label}"));
        assert!(galley.elided, "{label} (selected={selected:?}, frameless={frameless}) should elide in a {cell_width}pt cell");
        let shown = galley.rows[0].row.text();
        let first = label.chars().next().unwrap();
        assert!(
            shown.starts_with(first) && shown.ends_with('…') && shown.chars().count() < label.chars().count(),
            "{label}: expected leading char {first:?} and trailing ellipsis, got {shown:?}"
        );
        assert!(
            bounds.left() >= cell.left() - 0.5 && bounds.right() <= cell.right() + 0.5,
            "{label}: painted bounds {bounds:?} should stay inside cell {cell:?}"
        );
        assert!(
            bounds.left() >= clip.left() - 0.5 && bounds.right() <= clip.right() + 0.5,
            "{label}: painted bounds {bounds:?} should not be clipped by {clip:?}"
        );
    }
    crate::theme::apply(&ctx, false);
}

#[test]
fn popup_actions_and_choices_answer_tab_and_fresh_enter_only_when_enabled() {
    use egui::accesskit::Role;
    use egui::{Event, Key, Modifiers};
    use egui_kittest::{Harness, kittest::Queryable as _};

    #[derive(Default)]
    struct State {
        toggled: u32,
        clicked: u32,
        disabled_clicked: u32,
        chosen: bool,
        blocked_id: Option<egui::Id>,
    }

    let mut h = Harness::builder().with_context_setup(crate::framework::install_headless).with_size(vec2(320.0, 200.0)).build_ui_state(
        |ui, state: &mut State| {
            let trigger = ui.action("Open");
            let popup_id = egui::Popup::default_response_id(&trigger);
            egui::Popup::open_id(ui.ctx(), popup_id);
            egui::Popup::from_response(&trigger).open_memory(None).show(|ui| {
                if ui.choice(state.chosen, "Choice").clicked() {
                    state.chosen = !state.chosen;
                    state.toggled += 1;
                }
                if ui.action("Confirm").clicked() {
                    state.clicked += 1;
                }
                let blocked = ui.add_enabled_control(false, Action::new("Blocked"));
                state.blocked_id = Some(blocked.id);
                if blocked.clicked() {
                    state.disabled_clicked += 1;
                }
            });
        },
        State::default(),
    );
    h.run_steps(3);

    h.get_by_role_and_label(Role::Button, "Choice").focus();
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Choice").is_focused());

    // Enter activates ToggleButton once; held repeat does not.
    h.key_down(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().toggled, 1);
    assert!(h.state().chosen);
    h.event(Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: true, modifiers: Modifiers::NONE });
    h.run_steps(2);
    assert_eq!(h.state().toggled, 1);
    h.key_up(Key::Enter);
    h.run_steps(2);

    // Tab moves from ToggleButton to Button, Enter activates Button once, Shift+Tab returns.
    h.key_press(Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Confirm").is_focused());
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().clicked, 1);
    h.key_press_modifiers(Modifiers::SHIFT, Key::Tab);
    h.run_steps(2);
    assert!(h.get_by_role_and_label(Role::Button, "Choice").is_focused());

    // A disabled action inside a popup must not activate on Enter even if focus targets its id.
    let blocked_id = h.state().blocked_id.unwrap();
    h.ctx.memory_mut(|m| m.request_focus(blocked_id));
    h.key_press(Key::Enter);
    h.run_steps(2);
    assert_eq!(h.state().disabled_clicked, 0);
}
