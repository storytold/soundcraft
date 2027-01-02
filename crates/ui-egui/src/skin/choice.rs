//! Which look the plugin windows have: one the person picks for each kind of plugin, and the one for all other kinds
//! (`ui.plugin_skin`, the Skin menu in a plugin's window, Preferences). Kept with the person's settings, never in a session.

use std::collections::BTreeMap;

use egui::{LayerId, Ui};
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
            if crate::widgets::radio(ui, pick == now, text(pick.label())).clicked() {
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

/// The entries of the Skin menu of a window of `plugin`.
pub(crate) fn entries(app: &mut SoundApp, ui: &mut Ui, plugin: &str) {
    let Some(info) = crate::mix_window::plugin_info(plugin) else { return };
    let skins = &app.ui.plugin_skins;
    let (picked, preferred) = (skins.picked(plugin), skins.preferred());
    ui.weak(crate::localized_format!("For every {plugin}", plugin = text(info.name)));
    let same = crate::localized_format!("Same as Preferences ({skin})", skin = text(preferred.label()));
    let all = std::iter::once((None, same.as_str())).chain(Look::ALL.map(|look| (Some(look), text(look.label()))));
    for (pick, name) in all {
        if crate::widgets::radio(ui, pick == picked, name).clicked() {
            let _ = app.run("ui.plugin_skin", json!({"plugin": plugin, "skin": pick.map_or(PREFERENCES, Look::id)}));
            ui.close();
        }
    }
}
