//! Which look the plugin windows have: one the person picks for each kind of plugin, and the one for all other kinds
//! (`ui.plugin_skin`, the Skin menu in a plugin's window, Preferences). Kept with the person's settings, never in a session.

use std::collections::BTreeMap;

use egui::{LayerId, Stroke, Ui, pos2};
use serde_json::{Value, json};

use crate::SoundApp;
use crate::localization::text;

/// How a plugin's window looks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Look {
    /// Plain shapes and thin lines.
    Flat,
    /// Drawn in the theme's colours.
    Stock,
    /// Metal knobs on painted panels, behind dark glass.
    #[default]
    Metal,
    /// One worn faceplate with switches and lamps.
    Hardware,
}

impl Look {
    pub const ALL: [Self; 4] = [Self::Flat, Self::Stock, Self::Metal, Self::Hardware];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Flat => "Flat",
            Self::Stock => "Stock",
            Self::Metal => "Metal",
            Self::Hardware => "Hardware",
        }
    }

    /// How wide the frame round a dark display is. It is there from the start: a graph that gave way to it once the
    /// pictures are ready would move under a drag.
    pub const fn frame(self) -> f32 {
        match self {
            Self::Flat | Self::Stock => 0.0,
            Self::Metal | Self::Hardware => super::GLASS_FRAME,
        }
    }

    /// What it shows in a display where nothing was picked.
    pub const fn display(self) -> Display {
        match self {
            Self::Flat | Self::Stock => Display::Graph,
            Self::Metal | Self::Hardware => Display::Meter,
        }
    }

    /// The name it has in commands and in the settings.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Flat => "flat",
            Self::Stock => "stock",
            Self::Metal => "metal",
            Self::Hardware => "hardware",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|look| look.id() == id)
    }
}

/// What stands in the display of a plugin that turns the level down.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Display {
    /// A needle that says how much is taken off now.
    Meter,
    /// What goes in against what comes out.
    Graph,
}

impl Display {
    pub const ALL: [Self; 2] = [Self::Meter, Self::Graph];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Meter => "Meter",
            Self::Graph => "Graph",
        }
    }

    /// The label in the interface language. "Meter" alone is the time signature on the rulers, so the
    /// display's has a key of its own for the languages that tell the two apart.
    pub fn shown(self) -> &'static str {
        const METER: &str = "Meter display";
        match self {
            Self::Meter if text(METER) != METER => text(METER),
            _ => text(self.label()),
        }
    }

    /// The name it has in commands and in the settings.
    pub const fn id(self) -> &'static str {
        match self {
            Self::Meter => "meter",
            Self::Graph => "graph",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|display| display.id() == id)
    }
}

/// The looks the person chose, by name: what this version doesn't know stays in the settings and shows as the look for all
/// kinds, or as Metal.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct PluginSkins {
    /// The look of every kind without one of its own.
    all: Option<Value>,
    /// The look of a kind, by plugin id.
    kinds: BTreeMap<String, Value>,
    /// What the display of a kind shows in every look, by plugin id.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    displays: BTreeMap<String, Value>,
}

/// Never fails: the settings are read as one, and a look that can't be read must not take the others with it.
impl<'de> serde::Deserialize<'de> for PluginSkins {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let saved = Value::deserialize(from)?;
        let by_kind = |key: &str| {
            let all = saved.get(key).and_then(Value::as_object).into_iter().flatten();
            all.map(|(kind, pick)| (kind.clone(), pick.clone())).collect()
        };
        Ok(Self { all: saved.get("all").filter(|look| !look.is_null()).cloned(), kinds: by_kind("kinds"), displays: by_kind("displays") })
    }
}

impl PluginSkins {
    /// The look of every kind that has none of its own.
    pub fn preferred(&self) -> Look {
        self.all.as_ref().and_then(Value::as_str).and_then(Look::parse).unwrap_or_default()
    }

    /// The look picked for `plugin` alone.
    pub fn picked(&self, plugin: &str) -> Option<Look> {
        self.kinds.get(plugin).and_then(Value::as_str).and_then(Look::parse)
    }

    /// The look of every window of `plugin`.
    pub fn of(&self, plugin: &str) -> Look {
        self.picked(plugin).unwrap_or_else(|| self.preferred())
    }

    /// What was picked for the display of `plugin`.
    fn picked_display(&self, plugin: &str) -> Option<Display> {
        self.displays.get(plugin).and_then(Value::as_str).and_then(Display::parse)
    }

    /// What the display of every window of `plugin` shows: what was picked for it, or what its look shows.
    pub fn display(&self, plugin: &str) -> Display {
        self.picked_display(plugin).unwrap_or_else(|| self.of(plugin).display())
    }

    /// Gives every window of `plugin` the look `pick`, or the one for all kinds.
    fn pick(&mut self, plugin: &str, pick: Option<Look>) {
        match pick {
            Some(look) => self.kinds.insert(plugin.to_owned(), look.id().into()),
            None => self.kinds.remove(plugin),
        };
    }
}

/// The value of `skin` that takes a kind's own look away.
const PREFERENCES: &str = "preferences";

/// The string `key` of a command's parameters, if it has one.
fn word<'a>(p: &'a Value, key: &str) -> Result<Option<&'a str>, String> {
    match p.get(key) {
        None => Ok(None),
        Some(Value::String(word)) => Ok(Some(word)),
        Some(other) => Err(format!("`{key}` must be a string, not {other}")),
    }
}

/// `ui.plugin_skin`: sets the look of `plugin`'s windows, or without a `plugin` that of every kind without its own. With
/// no `skin` it only tells them.
pub(crate) fn command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let (plugin, skin) = (word(p, "plugin")?, word(p, "skin")?);
    if let Some(plugin) = plugin.filter(|plugin| !crate::panels::has_skins(plugin)) {
        return Err(format!("`{plugin}` has no skins"));
    }
    let known = |id: &str| Look::parse(id).ok_or_else(|| format!("unknown skin `{id}` (flat, stock, metal or hardware)"));
    let skins = &mut app.ui.plugin_skins;
    match (plugin, skin) {
        (Some(plugin), Some(PREFERENCES)) => skins.pick(plugin, None),
        (Some(plugin), Some(id)) => skins.pick(plugin, Some(known(id)?)),
        (None, Some(id)) => skins.all = Some(known(id)?.id().into()),
        (_, None) => {}
    }
    Ok(match plugin {
        Some(plugin) => json!({"plugin": plugin, "skin": skins.of(plugin).id(), "same_as_preferences": skins.picked(plugin).is_none()}),
        None => json!({"skin": skins.preferred().id()}),
    })
}

/// The value of `display` that takes a kind's pick away.
const SKINS_OWN: &str = "skin";

/// `ui.plugin_display`: sets what the display in `plugin`'s windows shows. With no `display` it only tells it.
pub(crate) fn display_command(app: &mut SoundApp, p: &Value) -> Result<Value, String> {
    let plugin = word(p, "plugin")?.ok_or("`plugin` is missing")?;
    if !crate::panels::has_displays(plugin) {
        return Err(format!("`{plugin}` has no meter and graph to choose from"));
    }
    let skins = &mut app.ui.plugin_skins;
    match word(p, "display")? {
        None => {}
        Some(SKINS_OWN) => {
            skins.displays.remove(plugin);
        }
        Some(id) => {
            let display = Display::parse(id).ok_or_else(|| format!("unknown display `{id}` (meter, graph or skin)"))?;
            skins.displays.insert(plugin.to_owned(), display.id().into());
        }
    }
    Ok(json!({"plugin": plugin, "display": skins.display(plugin).id(), "same_as_skin": skins.picked_display(plugin).is_none()}))
}

/// The menu a right-click, Shift+F10 or Enter opens on `display`, the display of a window of `plugin`: a meter or a graph.
/// While it is open, gives the layer it is on.
pub(crate) fn display_menu(app: &mut SoundApp, display: &egui::Response, plugin: &str) -> Option<LayerId> {
    let now = app.ui.plugin_skins.display(plugin);
    let (mut chosen, mut layer) = (None, None);
    // Enter and a screen reader's press, which have nothing else to do here.
    if display.clicked() && !display.clicked_by(egui::PointerButton::Primary) {
        let popup = egui::Popup::default_response_id(display);
        egui::Popup::open_id(&display.ctx, popup);
        display.ctx.data_mut(|d| d.insert_temp(popup.with("focus_first"), true));
    }
    crate::widgets::context_menu(display, app.dialogs.open.is_none(), |ui| {
        layer = Some(ui.layer_id());
        for pick in Display::ALL {
            if crate::widgets::radio(ui, pick == now, pick.shown()).clicked() {
                chosen = Some(pick);
                ui.close();
            }
        }
    });
    let open = egui::Popup::is_id_open(&display.ctx, egui::Popup::default_response_id(display));
    display.ctx.accesskit_node_builder(display.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
    if let Some(pick) = chosen {
        let _ = app.run("ui.plugin_display", json!({"plugin": plugin, "display": pick.id()}));
    }
    layer
}

/// The arrow's room after the words of the Skin menu's button. It also holds the gap egui leaves there.
const ARROW: f32 = 18.0;

/// The Skin menu of a window of `plugin`: a button that says its look and lists the others. Draws nothing for a plugin
/// without looks. The button is as wide as the longest look's words need, at most `room`. While the menu is open, gives
/// the layer it is on.
pub(crate) fn menu(app: &mut SoundApp, ui: &mut Ui, plugin: &str, room: Option<f32>) -> Option<LayerId> {
    let info = crate::mix_window::plugin_info(plugin).filter(|_| crate::panels::has_skins(plugin))?;
    let skins = &app.ui.plugin_skins;
    let (now, picked) = (skins.of(plugin), skins.picked(plugin));
    let same = crate::localized_format!("Same as Preferences ({skin})", skin = text(skins.preferred().label()));
    let says = |look: Look| crate::localized_format!("Skin: {skin}", skin = text(look.label()));
    // The longest look's words make the button as wide in every look: bold as in the Flat look, or as in the others.
    let size = egui::TextStyle::Button.resolve(ui.style()).size;
    let fonts = [crate::theme::bold(size), crate::theme::regular(size)];
    let long = |look: Look| {
        let width = |font: &egui::FontId| ui.painter().layout_no_wrap(says(look), font.clone(), egui::Color32::PLACEHOLDER).size().x;
        fonts.iter().map(width).fold(0.0, f32::max)
    };
    let wide = Look::ALL.map(long).into_iter().fold(0.0, f32::max);
    let wide = (wide + 2.0 * ui.spacing().button_padding.x + ARROW).ceil().max(120.0).min(room.unwrap_or(f32::INFINITY));
    let says = says(now);
    let mut chosen = None;
    let words = egui::AtomExt::atom_align(egui::RichText::new(&says), egui::Align2::LEFT_CENTER);
    let mut button = egui::Button::new((words, egui::Atom::grow())).min_size(egui::vec2(wide, 0.0));
    if room.is_some() {
        button = button.truncate();
    }
    let (response, shown) = egui::containers::menu::MenuButton::from_button(button).ui(ui, |ui| {
        ui.weak(crate::localized_format!("For every {plugin}", plugin = text(info.name)));
        let entries = std::iter::once((None, same.as_str())).chain(Look::ALL.map(|look| (Some(look), text(look.label()))));
        for (pick, name) in entries {
            if crate::widgets::radio(ui, pick == picked, name).clicked() {
                chosen = Some(pick);
                ui.close();
            }
        }
        (ui.layer_id(), ui.will_parent_close())
    });
    let button = &response;
    button.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &says));
    // Read after the menu was shown: a pick that closed it this frame has already said so.
    let open = egui::Popup::is_id_open(ui.ctx(), egui::Popup::default_response_id(button));
    ui.ctx().accesskit_node_builder(button.id, |node| {
        node.set_has_popup(egui::accesskit::HasPopup::Menu);
        node.set_expanded(open);
    });
    let tip = pos2(button.rect.right() - 12.0, button.rect.center().y + 2.0);
    let ink = ui.style().interact(button).fg_stroke.color;
    ui.painter().line(vec![tip + egui::vec2(-4.0, -4.0), tip, tip + egui::vec2(4.0, -4.0)], Stroke::new(1.4, ink));
    if let Some(pick) = chosen {
        let _ = app.run("ui.plugin_skin", json!({"plugin": plugin, "skin": pick.map_or(PREFERENCES, Look::id)}));
    }
    let shown = shown?;
    let (layer, picked) = shown.inner;
    // The menu takes Escape only after its entries are drawn.
    let escaped = shown.response.should_close() && ui.input(|i| i.key_pressed(egui::Key::Escape));
    if picked || escaped {
        // The entry had the focus: it goes back to the menu's button. A click elsewhere keeps what it focused.
        response.request_focus();
    }
    Some(layer)
}
