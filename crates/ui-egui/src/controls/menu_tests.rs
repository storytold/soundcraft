use super::{Action, EditorUi};
use egui::{Align, Context, Event, Layout, RawInput, Rect, Response, Shape, Ui, UiBuilder, UiKind, UiStackInfo, vec2};

fn menu(ui: &mut Ui, rows: impl FnOnce(&mut Ui)) {
    let layout = Layout::top_down_justified(Align::Min);
    let area = Rect::from_min_size(egui::pos2(40., 40.), vec2(260., 400.));
    let menu = UiBuilder::new().ui_stack_info(UiStackInfo::new(UiKind::Menu)).layout(layout).max_rect(area);
    ui.scope_builder(menu, |ui| {
        egui::containers::menu::menu_style(ui.style_mut());
        rows(ui);
    });
}

#[test]
fn shortcut_rows_show_pointer_and_keyboard_feedback_inside_their_own_bounds() {
    let _palette = crate::theme::lock_test_palette();
    for light in [false, true] {
        let ctx = Context::default();
        ctx.enable_accesskit();
        crate::theme::apply(&ctx, light);
        let mut rows: Vec<Response> = Vec::new();
        for step in 0..7 {
            let mut input = RawInput::default();
            if step == 3 || step == 4 {
                input.events.push(Event::PointerMoved(rows[step - 3].rect.center()));
            } else if step == 5 {
                input.events.push(Event::PointerGone);
                ctx.memory_mut(|m| m.request_focus(rows[0].id));
            }
            rows.clear();
            let mut result = ctx.run_ui(input, |ui| {
                menu(ui, |ui| {
                    rows.push(ui.add(Action::new("Copy").shortcut_text("Ctrl+C")));
                    rows.push(ui.add_enabled(false, Action::new("Paste Here").shortcut_text("Ctrl+V")));
                    rows.push(ui.action("Split on Grid"));
                    if step >= 2 {
                        for row in &rows[..2] {
                            let hit = ui.ctx().read_response(row.id).unwrap().interact_rect;
                            assert_eq!(hit, row.rect);
                            let bounds = ui.ctx().accesskit_node_builder(row.id, |node| node.bounds()).flatten().unwrap();
                            assert_eq!((bounds.x0, bounds.x1), (f64::from(row.rect.min.x), f64::from(row.rect.max.x)));
                        }
                    }
                })
            });
            result.textures_delta.clear();
            if step < 2 || step == 5 {
                continue;
            }
            let column = |label: &str| {
                result
                    .shapes
                    .iter()
                    .find_map(|s| match &s.shape {
                        Shape::Text(t) if t.galley.text() == label => Some(t.pos.x + t.galley.rect.min.x),
                        _ => None,
                    })
                    .unwrap()
            };
            let left = column("Split on Grid");
            for label in ["Copy", "Paste Here"] {
                assert!((column(label) - left).abs() < 0.5, "misaligned {label}");
            }
            for (i, row) in rows.iter().enumerate() {
                let lit =
                    result.shapes.iter().any(|s| matches!(&s.shape, Shape::Rect(face) if face.fill.a() > 0 && face.rect.contains(row.rect.center())));
                assert_eq!(lit, i == 0 && (step == 3 || step == 6), "row {i}, pass {step}, light {light}");
            }
        }
    }
    crate::theme::apply(&Context::default(), false);
}

#[test]
fn an_unbound_menu_label_wraps_without_clipping_its_final_glyph() {
    let _palette = crate::theme::lock_test_palette();
    let ctx = Context::default();
    crate::theme::apply(&ctx, false);
    for _ in 0..3 {
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            menu(ui, |ui| {
                let width = ui.available_width();
                let short = ui.action("Singer");
                let long = ui.action("A recording session name with far too many words for a single line in this menu");
                assert!(long.rect.width() <= width + 0.5);
                assert!(long.rect.height() > short.rect.height());
            })
        });
        output.textures_delta.clear();
        let (ink, clip) = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                Shape::Text(t) if t.galley.text() == "Singer" => Some((t.galley.mesh_bounds.translate(t.pos.to_vec2()), s.clip_rect)),
                _ => None,
            })
            .unwrap();
        assert!(ink.right() <= clip.right(), "cut off the last letter at {clip:?}, ink {ink:?}");
    }
}

#[test]
fn a_long_menu_command_wraps_beside_its_shortcut() {
    let ctx = Context::default();
    crate::framework::install_headless(&ctx);
    let long = "A recording session name with far too many words for a single line in this menu";
    for _ in 0..3 {
        let mut row = Rect::NOTHING;
        let mut output = ctx.run_ui(RawInput::default(), |ui| {
            menu(ui, |ui| {
                let width = ui.available_width();
                let short = ui.action("Singer");
                row = ui.add(Action::new(long).shortcut_text("Ctrl+Shift+R")).rect;
                assert!(row.width() <= width + 0.5);
                assert!(row.height() > short.rect.height());
            });
        });
        output.textures_delta.clear();
        let ink = |label: &str| {
            output
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    Shape::Text(t) if t.galley.text() == label && !t.galley.elided => Some(t.galley.mesh_bounds.translate(t.pos.to_vec2())),
                    _ => None,
                })
                .unwrap()
        };
        let (name, shortcut) = (ink(long), ink("Ctrl+Shift+R"));
        assert!(row.expand(1.).contains_rect(name) && row.expand(1.).contains_rect(shortcut));
        assert!(name.right() < shortcut.left());
    }
}
