//! Keyboard Focus for the Clip List and the Groups list (#1986): while a list has it, letters and digits
//! typed alone act on that list. The session holds one focus, so taking it here takes it from the
//! Edit window's single-key editing and the other list.
use super::{Rect, SoundApp, Tokens, Ui, json, vec2};
use egui::{Key, Modifiers};

/// A list that can have the Keyboard Focus.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum List {
    Clips,
    Groups,
}

impl List {
    /// Its `options.keyboard_focus` value.
    fn id(self) -> &'static str {
        match self {
            List::Clips => "clips",
            List::Groups => "groups",
        }
    }

    /// Where a window keeps when it last drew this list: each has its own pass count and focus.
    fn shown_key(self, ctx: &egui::Context) -> egui::Id {
        egui::Id::unique(("list_focus.shown", self.id(), ctx.viewport_id()))
    }
}

/// Seconds after which a letter starts a new clip name instead of adding to the last one.
const TYPING_GAP: f64 = 1.0;

/// The header button that gives `list` the Keyboard Focus and takes it back, drawn in `r`.
pub(super) fn button(app: &mut SoundApp, ui: &mut Ui, r: Rect, list: List) {
    let on = app.engine.session().edit.keyboard_focus == list.id();
    let tip = crate::localization::text(match list {
        List::Clips => "Clip List Keyboard Focus (type a name to select its clip)",
        List::Groups => "Groups Keyboard Focus (type a group's letter to turn it on or off)",
    });
    let t = Tokens::current();
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(r));
    let resp = crate::widgets::text_toggle(ui, r.size(), "a-z", on, t.accent, tip);
    // `focused_list` only answers for a list on screen, and needs to know this button.
    let pass = ui.ctx().cumulative_pass_nr();
    let key = list.shown_key(ui.ctx());
    ui.data_mut(|d| d.insert_temp(key, (pass, resp.id, app.ui.window)));
    if on {
        // A bar as well as the colour.
        let bar = Rect::from_center_size(r.center_bottom() - vec2(0.0, 2.5), vec2(r.width() - 8.0, 2.0));
        ui.painter().rect_filled(bar, 0.0, t.text_dark);
    }
    if resp.has_focus() {
        ui.painter().rect_stroke(r, 2.0, egui::Stroke::new(1.0, t.text), egui::StrokeKind::Outside);
    }
    if resp.clicked() {
        // A name typed before does not run on into the next one.
        ui.data_mut(|d| d.remove::<(String, f64)>(typed_key()));
        let _ = app.run("options.keyboard_focus", json!({"focus": if on { "none" } else { list.id() }}));
    }
}

/// Where the clip name being typed is kept, with the time of its last letter.
fn typed_key() -> egui::Id {
    egui::Id::unique("list_focus.typed")
}

/// The list that has the Keyboard Focus, if it is on screen and no control but its own button has the keyboard:
/// a row of another panel may have single keys of its own.
pub(crate) fn focused_list(app: &SoundApp, ctx: &egui::Context) -> Option<List> {
    let list = [List::Clips, List::Groups].into_iter().find(|l| app.engine.session().edit.keyboard_focus == l.id())?;
    let key = list.shown_key(ctx);
    let (shown, button, window) = ctx.data(|d| d.get_temp::<(u64, egui::Id, crate::MainWindow)>(key))?;
    let free = !crate::framework::widget_has_keyboard(ctx) || ctx.memory(|m| m.focused()) == Some(button);
    // A key or command just before this one may have changed the window or hidden the panel, and the layout has not
    // been drawn since. Both windows show the Tracks and Groups panel; the Clip List is only in the Edit window.
    let here = match list {
        List::Clips => window == app.ui.window && crate::docking::in_front(app, crate::docking::Panel::Clips),
        List::Groups => crate::docking::in_front(app, crate::docking::Panel::Tracks),
    };
    (free && here && shown.saturating_add(1) >= ctx.cumulative_pass_nr()).then_some(list)
}

/// The character `key` types into a list, if it is a letter or a digit pressed alone, or the hyphen (with Shift, the
/// underscore). Shift with a letter or digit is left to the shortcuts (Shift+M is Mute): neither list tells capitals
/// apart.
pub(crate) fn typed(key: Key, mods: Modifiers) -> Option<char> {
    if mods.command || mods.ctrl || mods.alt {
        return None;
    }
    if key == Key::Minus {
        return Some('-');
    }
    if mods.shift {
        return None;
    }
    let mut name = key.symbol_or_name().chars();
    let c = name.next().filter(char::is_ascii_alphanumeric)?;
    name.next().is_none().then_some(c.to_ascii_lowercase())
}

/// Runs what typing `c` does in `list`.
pub(crate) fn type_into(app: &mut SoundApp, ctx: &egui::Context, list: List, c: char) {
    match list {
        List::Groups => {
            let group = app.engine.session().groups.iter().find(|g| g.letter == c).map(|g| (g.id.0, g.name.clone()));
            let Some((id, name)) = group else { return };
            if let Ok(v) = app.run("track.group_toggle", json!({"group": id})) {
                app.ui.status = if v["active"] == true {
                    crate::localized_format!("Group {name} is on", name = name)
                } else {
                    crate::localized_format!("Group {name} is off", name = name)
                };
                app.ui.announce_status();
            }
        }
        List::Clips => {
            let key = typed_key();
            let now = ctx.input(|i| i.time);
            let mut text =
                ctx.data(|d| d.get_temp::<(String, f64)>(key)).filter(|(_, at)| now - at <= TYPING_GAP).map(|(s, _)| s).unwrap_or_default();
            // A separator in a name only says that the typing goes on: names are compared without theirs.
            if c != '-' {
                text.push(c);
            }
            if c != '-'
                && let Some(name) = super::clips::select_by_name(app, ctx, &text)
            {
                app.ui.status = crate::localized_format!("Selected {name}", name = name);
                app.ui.announce_status();
            }
            ctx.data_mut(|d| d.insert_temp(key, (text, now)));
        }
    }
}
