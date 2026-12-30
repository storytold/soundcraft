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
            });
        });
    })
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
    for offscreen in [true, false] {
        let mut h = clickable_controls(offscreen);
        h.run_steps(3);
        let link = h.get_by_role(Role::Link);
        assert_eq!(link.accesskit_node().data().url(), Some("https://example.org/"));
        if offscreen {
            link.click_accesskit();
        } else {
            link.click_button(PointerButton::Middle);
        }
        let mut opened = Vec::new();
        for _ in 0..5 {
            h.step();
            opened.extend(craft_ui::runtime::frame::take_output(&h.ctx).opened);
        }
        assert_eq!(opened, [craft_ui::runtime::open::OpenRequest::url("https://example.org/", !offscreen)]);
    }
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
    h.run_steps(3);
    let policy = h.state().with("popup").with("return_focus");
    assert_eq!(h.ctx.data(|d| d.get_temp::<bool>(policy)), Some(true));
    h.get_by_label("Outside").click();
    h.run_steps(3);
    assert!(h.query_by_label("First").is_none());
    assert_eq!(h.ctx.data(|d| d.get_temp::<bool>(policy)), None);
}
