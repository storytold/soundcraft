use super::{SoundApp, Tokens, Ui, json};
use craft_behavior::{DisplayOrder, ItemSource, Selection};
use craft_ui::contract::{ActivateOn, Bind, CollectionEvent, Props as _, SelectMode, ShowCollection as _, Sizing, SpaceAction};
use craft_ui::list::{List, ListRow};
use std::borrow::Cow;

/// The undo steps, oldest first, keyed by position.
struct Steps<'a>(&'a [String]);

impl DisplayOrder<usize> for Steps<'_> {
    fn len(&self) -> usize {
        self.0.len()
    }

    fn key(&self, at: usize) -> usize {
        at
    }

    fn index_of(&self, key: &usize) -> Option<usize> {
        (*key < self.0.len()).then_some(*key)
    }

    fn text(&self, at: usize) -> Option<Cow<'_, str>> {
        self.0.get(at).map(|step| Cow::Borrowed(step.as_str()))
    }
}

impl ItemSource<usize> for Steps<'_> {}

/// The Undo History window: craft-ui's list of the undo steps, oldest first, with the latest selected, and the step a
/// redo would bring back under it. Picking a step, by click or by Enter or Space on the keyboard lead, undoes every
/// step after it.
pub(crate) fn undo_history(app: &mut SoundApp, ui: &mut Ui) {
    let steps: Vec<String> =
        app.engine.undo_history().iter().enumerate().map(|(i, h)| format!("{}  {}", i + 1, crate::localization::text(h))).collect();
    let n = steps.len();
    let redo = app.engine.redo_label().map(|r| crate::localized_format!("(redo) {r}", r = crate::localization::text(r)));
    // The latest step is the selection every frame: the list shows where the session is, not a choice.
    let mut selection = n.checked_sub(1).map_or_else(Selection::default, Selection::single);
    let source = Steps(&steps);
    // The redo step's line, laid out before the list so the list leaves exactly its height: one line, cut with an
    // ellipsis when the panel is narrow, the whole name showing on hover and staying the label's accessible name.
    // Without a redo step the line is measured all the same and left empty, so the list does not jump when one
    // appears.
    let line = egui::WidgetText::from(egui::RichText::new(redo.as_deref().unwrap_or(" ")).italics().color(Tokens::current().text_dim)).into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        ui.available_width(),
        egui::TextStyle::Body,
    );
    // The list scrolls by itself in the panel's height less that line.
    let reserve = line.size().y + ui.spacing().item_spacing.y;
    let list = egui::vec2(ui.available_width(), (ui.available_height() - reserve).max(0.0));
    let out = ui
        .allocate_ui(list, |ui| {
            List::<usize>::new(crate::localization::text("Undo History"))
                .sizing(Sizing::Fill)
                .select(SelectMode::Single)
                .activate(ActivateOn::Click)
                // The arrows move only the keyboard lead, so the selection never shows a step nothing has undone back to.
                .arrows_select(false)
                // Space undoes back to the lead like Enter, instead of only selecting it.
                .space(SpaceAction::ActivateLead)
                .selection(Bind::bound(&mut selection))
                .show_items(ui, &source, &mut |key, _| ListRow::new(steps[*key].clone()))
        })
        .inner;
    let picked = out.events.into_iter().find_map(|event| match event {
        CollectionEvent::Activate(i) => Some(i),
        _ => None,
    });
    if redo.is_some() {
        ui.add(crate::controls::Caption::new(line).truncate());
    }
    if let Some(i) = picked {
        // An edit in a plugin's window that was still waiting is a step of its own, above the ones shown. A full history
        // must not drop its oldest step for it, or `i` would be another step. The next frame trims it.
        let limit = std::mem::replace(&mut app.engine.history_limit, usize::MAX);
        app.take_waiting_edits();
        let undos = app.engine.undo_history().len().saturating_sub(i + 1);
        // Going back to a step leaves out what waits to come after it.
        if undos > 0 {
            app.drop_waiting_picks();
        }
        for _ in 0..undos {
            let _ = app.run("edit.undo", json!({}));
        }
        app.engine.history_limit = limit;
    }
}
