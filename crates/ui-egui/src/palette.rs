//! Search: the shared command palette (craft-ui's `CommandPalette`) over every engine and UI command
//! (Window › Search, Cmd+Ctrl+S).

use crate::SoundApp;
use crate::localization::Language;
use craft_keymap::scope::Scope;
use craft_keymap::{Binding, CommandDef, CommandRef, Dispatch};
use craft_ui::contract::Bind;
use craft_ui::menu::search::{HelpEntry, SearchIndex, SearchWords, Synonyms};
use craft_ui::patterns::panels::CommandPalette;
use craft_ui::runtime::commands::AppCatalog;
use craft_ui::runtime::env::Env;
use std::sync::OnceLock;

/// What the palette keeps between passes: the entries and their index in the language they were built in, and the
/// commands run from it, newest first.
#[derive(Default)]
pub struct PaletteState {
    built: Option<(Language, Vec<HelpEntry>, SearchIndex)>,
    recents: Vec<CommandRef>,
}

/// One command the palette lists, in English as the registry has it.
struct Command {
    id: &'static str,
    label: &'static str,
    path: Vec<&'static str>,
    /// A UI command (`menus::UI_COMMANDS`), not an engine one.
    ui: bool,
}

impl Command {
    /// The path of its menu item. A UI command's path is the item's own, empty when it has no menu item; an engine
    /// command's ends in the menu that holds it.
    fn menu_item(&self) -> String {
        if self.ui {
            return self.path.iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" > ");
        }
        let label = (self.path.last() != Some(&self.label)).then_some(&self.label);
        self.path.iter().chain(label).copied().collect::<Vec<_>>().join(" > ")
    }
}

/// Commands that need a plugin or its slot, which the palette has no way to ask for. `ui.plugin_slot` isn't one: without
/// a slot it opens Insert Plugin for the selected track.
const NEEDS_SLOT: [&str; 2] = ["mix.insert", "ui.plugin_thumbnail"];

/// The engine commands, then the UI commands; an id listed twice keeps its first row. Commands whose
/// feature isn't implemented yet (`menus::NOT_IMPLEMENTED`, or a menu item not available yet) and those in
/// [`NEEDS_SLOT`] are left out.
fn commands() -> Vec<Command> {
    let mut seen: std::collections::HashSet<&str> = crate::menus::NOT_IMPLEMENTED.iter().map(|(id, _)| *id).chain(NEEDS_SLOT).collect();
    let engine = soundcraft_engine::command_specs().iter().map(|c| Command { id: c.id, label: c.label, path: c.menu.to_vec(), ui: false });
    let ui = crate::menus::UI_COMMANDS.iter().map(|&(id, label, path, _)| Command { id, label, path: path.split(" > ").collect(), ui: true });
    let later = |c: &Command| crate::menus::is_not_available_yet(&format!("{} > {}", c.path.join(" > "), c.label));
    engine.chain(ui).filter(|c| !later(c) && seen.insert(c.id)).collect()
}

/// Every command as the runtime's app catalog, so the palette shows each one's chord and runs it when picked. The
/// keys stay SoundCraft's own (`Dispatch::App`): the runtime's key stage runs none of them. A chord SoundCraft shows
/// nothing for on this system (a Mac-only Control chord) is left out. `None` if the runtime refuses the catalog (an id
/// listed twice); the palette then lists the commands but cannot run them. `mac` is the platform egui reports at run
/// time (`ctx.os()`), so a Mac browser gets the Mac chords like `shortcuts.rs` does; one catalog is kept per platform.
pub(crate) fn catalog(mac: bool) -> Option<AppCatalog> {
    static CATALOGS: [OnceLock<Option<AppCatalog>>; 2] = [OnceLock::new(), OnceLock::new()];
    CATALOGS[usize::from(mac)]
        .get_or_init(|| {
            let defs = commands()
                .into_iter()
                .map(|c| {
                    let def = CommandDef::new(c.id, c.label, Scope::app())
                        .with_dispatch(Dispatch::App)
                        .with_path(c.path.iter().map(|p| p.to_string()).collect());
                    let chord = crate::keymap::default_for(c.id, mac).map(|s| crate::shortcuts::shortcut_label(s, mac)).filter(|s| !s.is_empty());
                    match chord.and_then(|s| Binding::parse(&s).ok()) {
                        Some(binding) => def.with_default(binding),
                        None => def,
                    }
                })
                .collect();
            AppCatalog::new(defs, 1).ok()
        })
        .clone()
}

/// The palette's rows in the interface language: the translated label and menu path, found by the English label, the
/// English menu path and the command id too.
fn entries() -> Vec<HelpEntry> {
    let text = crate::localization::text;
    commands()
        .into_iter()
        .map(|c| {
            HelpEntry::new(CommandRef::new(c.id), text(c.label).to_owned())
                .with_english(c.label)
                .with_path(c.path.iter().map(|p| text(soundcraft_engine::feature_names::display_label(p)).to_owned()))
                .with_words(c.path.join(" "))
                .with_ids([c.id])
        })
        .collect()
}

pub fn show(app: &mut SoundApp, ui: &mut egui::Ui) {
    if !app.ui.show_search {
        return;
    }
    let language = crate::localization::current_language();
    if app.palette.built.as_ref().is_none_or(|(built, _, _)| *built != language) {
        let entries = entries();
        let env = Env::of(ui);
        let view = env.view();
        let index = SearchIndex::new(&view, &entries, &Synonyms::of(&view.words::<SearchWords>()));
        app.palette.built = Some((language, entries, index));
    }
    let PaletteState { built: Some((_, entries, index)), recents } = &mut app.palette else {
        return;
    };
    let mut open = true;
    let out = CommandPalette::new(crate::localization::text("Search"), entries, index, Bind::bound(&mut open))
        .recents(Bind::bound(recents))
        .placeholder(crate::localization::text("Search commands…"))
        .show(ui);
    if !open {
        app.ui.show_search = false;
    }
    if let Some(command) = out.picked {
        let path = commands().into_iter().find(|c| c.id == command.id).map(|c| c.menu_item()).unwrap_or_default();
        crate::menus::invoke_menu(app, &command.id, &path);
        // After the command: picking Window › Search toggles the flag, and the palette must still close.
        app.ui.show_search = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Search lists no command whose feature isn't implemented, so none runs as though it worked.
    #[test]
    fn search_leaves_out_unimplemented_commands() {
        let listed: Vec<&str> = commands().iter().map(|c| c.id).collect();
        assert!(!listed.is_empty());
        // Named here, not only read from the list, so emptying the list fails the test.
        assert!(soundcraft_engine::find_command("track.object").is_some(), "track.object is still a command");
        assert!(!listed.contains(&"track.object"), "Search offers the Object command, which changes nothing you hear");
        for id in ["options.markers_follow_edit", "view.marker_folder_lines", "view.marker_ruler_lane_color"] {
            assert!(!listed.contains(&id), "Search offers {id}");
        }
        for (id, _) in crate::menus::NOT_IMPLEMENTED {
            assert!(!listed.contains(id), "Search offers {id}");
        }
        assert!(!listed.contains(&"setup.disk_allocation"), "Search offers Disk Allocation, which has no window");
    }

    /// A retired menu name stays searchable, but the row's visible path uses our display name.
    #[test]
    fn retired_menu_names_are_search_aliases_not_displayed_paths() {
        let entries = entries();
        let search = entries.iter().find(|entry| entry.command().id == "window.search").unwrap();
        let path: Vec<&str> = search.path().iter().map(|label| label.as_str()).collect();
        assert!(!path.iter().any(|part| part.to_lowercase().contains("pro tools")), "{path:?}");
        assert!(search.words().is_some_and(|words| words.contains("Pro Tools Search")), "{:?}", search.words());
        for entry in entries {
            let path: Vec<&str> = entry.path().iter().map(|label| label.as_str()).collect();
            assert!(!path.iter().any(|part| part.to_lowercase().contains("pro tools")), "{}: {path:?}", entry.command().id);
        }
    }
}
