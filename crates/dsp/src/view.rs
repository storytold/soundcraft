//! What a built-in plugin's window can draw beyond its parameter list.
//!
//! The description is plain data beside each plugin's parameter table: which parameters make up an
//! equalizer band, and how to compute the curve the window draws. The plugin window and the Mix
//! window's EQ curve read the same description, and nothing here depends on a UI toolkit.

use crate::PluginInfo;

/// What a plugin's window shows above its parameters.
#[derive(Debug, Clone, Copy)]
#[non_exhaustive]
pub enum PluginView {
    /// A frequency response with a node per band.
    Eq(&'static EqView),
    /// CleanQ's own editor: up to 24 bands, each with a type, a place in the stereo field and
    /// dynamics, drawn by the UI from CleanQ's parameters.
    CleanQ,
}

/// An equalizer's response and its bands.
#[derive(Debug)]
pub struct EqView {
    /// The bands, in the order the window lists them (low to high).
    pub bands: &'static [EqBand],
    /// The magnitude response in dB at each frequency, for the given parameter values at a sample
    /// rate. Unknown ids are ignored and missing ones take their defaults.
    pub response: fn(&[(&str, f32)], &[f32], f32) -> Vec<f32>,
}

/// One band of an equalizer: the parameters a node on its curve edits.
#[derive(Debug)]
pub struct EqBand {
    /// The band's short name ("LMF"), shown on its node; it starts the node's spoken name.
    pub label: &'static str,
    /// The frequency parameter: the node's position across.
    pub freq: &'static str,
    /// The gain parameter: the node's height. `None` for a band that moves only across (a pass filter).
    pub gain: Option<&'static str>,
    /// The width parameter, which the wheel over the node turns.
    pub q: Option<&'static str>,
    /// The switch that turns the band on, which a double click on its node flips.
    pub on: Option<&'static str>,
    /// The gain applies only while a choice parameter holds one of these values (an equalizer whose
    /// filter type can be a pass filter).
    pub gain_when: Option<ChoiceIs>,
}

/// A choice parameter holding one of some values.
#[derive(Debug)]
pub struct ChoiceIs {
    /// The choice parameter.
    pub param: &'static str,
    /// The choice indices for which the condition holds.
    pub any_of: &'static [u8],
}

impl EqBand {
    /// The value of `id` in `params`, else its default in `info`.
    fn value(info: &PluginInfo, params: &[(&str, f32)], id: &str) -> Option<f32> {
        params.iter().find(|(k, _)| *k == id).map(|(_, v)| *v).or_else(|| info.param(id).map(|p| p.default))
    }

    /// Whether the band's gain means something with these values: it has a gain, and any condition on it holds.
    pub fn has_gain(&self, info: &PluginInfo, params: &[(&str, f32)]) -> bool {
        self.gain.is_some()
            && self.gain_when.as_ref().is_none_or(|when| {
                Self::value(info, params, when.param).is_some_and(|v| when.any_of.iter().any(|&choice| (v.round() - f32::from(choice)).abs() < 0.5))
            })
    }

    /// Whether the band is on: its switch is on, or it has none.
    pub fn is_on(&self, info: &PluginInfo, params: &[(&str, f32)]) -> bool {
        self.on.is_none_or(|on| Self::value(info, params, on).is_some_and(|v| v >= 0.5))
    }
}

impl PluginInfo {
    /// What this plugin's window draws above its parameters; `None` for the parameter list alone.
    pub fn view(&self) -> Option<PluginView> {
        crate::plugins::view(self.id)
    }
}
