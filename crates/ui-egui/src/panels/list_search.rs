//! The search boxes over the Tracks and Groups lists (#3016). Each filters only its own list: the Edit and Mix
//! windows keep every track. What matches is decided by `soundcraft_engine::cmd::name_holds`, as for `session.find`.
use super::{Ui, regular, vec2};
use egui::{Event, Key};

/// A list with a search box.
#[derive(Clone, Copy)]
pub(super) enum List {
    Tracks,
    Groups,
}

/// What the box asks of its list in this pass.
pub(super) struct Search {
    list: List,
    /// What a name must hold, in lower case. Empty shows every row.
    pub(super) needle: String,
    /// Enter: select the first row.
    pub(super) pick: bool,
    /// Down: the first row takes the keyboard.
    pub(super) enter: bool,
    changed: bool,
}

impl Search {
    pub(super) fn on(&self) -> bool {
        !self.needle.is_empty()
    }

    pub(super) fn holds(&self, name: &str) -> bool {
        soundcraft_engine::cmd::name_holds(name, &self.needle)
    }

    /// Tells a screen reader how many rows are left when the text changes, and says in the list when there are none.
    pub(super) fn report(&self, ui: &mut Ui, rows: usize) {
        let none = match self.list {
            List::Tracks => crate::localization::text("No tracks match"),
            List::Groups => crate::localization::text("No groups match"),
        };
        if rows == 0 && self.on() {
            ui.label(egui::RichText::new(none).font(regular(11.5)).color(super::Tokens::current().text_dim));
        }
        if self.changed {
            let line = match (rows, self.list) {
                (0, _) if self.on() => none.to_owned(),
                (_, List::Tracks) => crate::localized_format!("Matching tracks: {n}", n = rows),
                (_, List::Groups) => crate::localized_format!("Matching groups: {n}", n = rows),
            };
            craft_ui::runtime::access::announce(ui.ctx(), &line, craft_ui::runtime::access::Politeness::Polite);
        }
    }
}

/// Draws the box over `list` and reads its keys: Down goes into the results, Enter selects the first and Escape
/// clears the box.
pub(super) fn field(ui: &mut Ui, list: List) -> Search {
    let (key, hint) = match list {
        List::Tracks => ("tracks_filter", crate::localization::text("Find tracks")),
        List::Groups => ("groups_filter", crate::localization::text("Find groups")),
    };
    let key = egui::Id::unique(key);
    let mut filter: String = ui.data(|d| d.get_temp(key)).unwrap_or_default();
    // The Edit and Mix windows can both show the list, each with its own box on the one text.
    let id = ui.scope_id().with(key);
    let edit = egui::TextEdit::singleline(&mut filter).id(id).hint_text(format!("🔍 {hint}")).font(regular(11.5));
    // The box gives the keyboard up on Enter, so whether the key was its own shows only before it is drawn.
    let had = ui.memory(|m| m.has_focus(id));
    let field = ui.add_sized(vec2(ui.available_width(), 18.0), edit);
    let field = crate::widgets::named_text_field(field, hint);
    // Escape takes the keyboard from the box before it is drawn, so whether that key was its own shows in the last pass.
    // `lost_focus` won't do: it stays true for one pass more.
    let kept = id.with("had_keyboard");
    let was_held = ui.data(|d| d.get_temp::<bool>(kept)).unwrap_or(false);
    // A key counts for the box only ahead of a mouse button in the same pass, which may move the keyboard elsewhere.
    let pressed = |k: Key| {
        ui.input(|i| {
            let press = |e: &Event| match e {
                // Down with Shift or another key held is the text field's own.
                Event::Key { key, pressed: true, modifiers, .. } if *key == k => Some(k == Key::Escape || modifiers.is_none()),
                Event::PointerButton { .. } => Some(false),
                _ => None,
            };
            i.events.iter().find_map(press) == Some(true)
        })
    };
    let (left, held) = (field.lost_focus(), field.has_focus());
    let mut changed = field.changed();
    ui.data_mut(|d| d.insert_temp(kept, held));
    if (was_held || held) && pressed(Key::Escape) && !filter.is_empty() {
        filter.clear();
        changed = true;
    }
    ui.data_mut(|d| d.insert_temp(key, filter.clone()));
    let needle = filter.trim().to_lowercase();
    let on = !needle.is_empty();
    Search { list, needle, pick: on && had && left && pressed(Key::Enter), enter: held && pressed(Key::ArrowDown), changed }
}
