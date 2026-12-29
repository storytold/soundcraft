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
