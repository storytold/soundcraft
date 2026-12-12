use super::{SoundApp, Tokens, Ui, json};
use craft_behavior::{DisplayOrder, ItemSource, Selection};
use craft_ui::contract::{ActivateOn, Bind, CollectionEvent, Props as _, SelectMode, ShowCollection as _, Sizing};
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
/// redo would bring back under it. Picking a step, by click or by Enter on the keyboard lead, undoes every step after
/// it.
pub(crate) fn undo_history(app: &mut SoundApp, ui: &mut Ui) {
    let steps: Vec<String> =
        app.engine.undo_history().iter().enumerate().map(|(i, h)| format!("{}  {}", i + 1, crate::localization::text(h))).collect();
    let n = steps.len();
    let redo = app.engine.redo_label().map(|r| crate::localized_format!("(redo) {r}", r = crate::localization::text(r)));
    // The latest step is the selection every frame: the list shows where the session is, not a choice.
    let mut selection = n.checked_sub(1).map_or_else(Selection::default, Selection::single);
    let source = Steps(&steps);
    let mut picked = None;
    egui::ScrollArea::vertical().show(ui, |ui| {
        let out = List::<usize>::new(crate::localization::text("Undo History"))
            .sizing(Sizing::FillWidth)
            .select(SelectMode::Single)
            .activate(ActivateOn::Click)
            .selection(Bind::bound(&mut selection))
            .show_items(ui, &source, &mut |key, _| ListRow::new(steps[*key].clone()));
        picked = out.events.into_iter().find_map(|event| match event {
            CollectionEvent::Activate(i) => Some(i),
            _ => None,
        });
        if let Some(redo) = redo {
            ui.label(egui::RichText::new(redo).italics().color(Tokens::current().text_dim));
        }
    });
    if let Some(i) = picked {
        for _ in 0..n.saturating_sub(i + 1) {
            let _ = app.run("edit.undo", json!({}));
        }
    }
}
