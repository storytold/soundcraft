//! What a built-in plugin's window can draw beyond its parameter list.
//!
//! The description is plain data beside each plugin's parameter table: which parameters make up an
//! equalizer band, and how to compute the curve the window draws. The plugin window reads it, and
//! nothing here depends on a UI toolkit.

use crate::{ParamInfo, PluginInfo};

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
    /// The width applies only while a choice parameter holds one of these values (a cut that can be a notch).
    pub q_when: Option<ChoiceIs>,
    /// The most the width counts for while a choice parameter holds one of these values (a bell that can be a shelf).
    pub q_most: Option<(ChoiceIs, f32)>,
    /// The switch that turns the band on, which a double click on its node flips.
    pub on: Option<&'static str>,
    /// The gain applies only while a choice parameter holds one of these values (an equalizer whose
    /// filter type can be a pass filter).
    pub gain_when: Option<ChoiceIs>,
    /// The choice of what the band is (a shelf or a bell, a cut or a notch).
    pub kind: Option<&'static str>,
    /// The choice of how steep a cut is.
    pub slope: Option<&'static str>,
    /// The band has its slope, and no width, while all of these hold (none of them: a band whose kinds say so themselves).
    pub slope_for_q: &'static [ChoiceIs],
}

/// A choice parameter holding one of some values.
#[derive(Debug)]
pub struct ChoiceIs {
    /// The choice parameter.
    pub param: &'static str,
    /// The choice indices for which the condition holds.
    pub any_of: &'static [u8],
}

impl ChoiceIs {
    /// Whether the condition holds with these values.
    fn holds(&self, info: &PluginInfo, params: &[(&str, f32)]) -> bool {
        EqBand::value(info, params, self.param).is_some_and(|v| self.any_of.iter().any(|&choice| (v.round() - f32::from(choice)).abs() < 0.5))
    }
}

impl EqBand {
    /// A band with nothing but a place for its frequency, for the tables to fill in.
    pub(crate) const NONE: Self = Self {
        label: "",
        freq: "",
        gain: None,
        q: None,
        q_when: None,
        q_most: None,
        on: None,
        gain_when: None,
        kind: None,
        slope: None,
        slope_for_q: &[],
    };

    /// The value of `id` in `params`, else its default in `info`.
    fn value(info: &PluginInfo, params: &[(&str, f32)], id: &str) -> Option<f32> {
        params.iter().find(|(k, _)| *k == id).map(|(_, v)| *v).or_else(|| info.param(id).map(|p| p.default))
    }

    /// Whether the band's gain means something with these values: it has a gain, and any condition on it holds.
    pub fn has_gain(&self, info: &PluginInfo, params: &[(&str, f32)]) -> bool {
        self.gain.is_some() && self.gain_when.as_ref().is_none_or(|when| when.holds(info, params))
    }

    /// The band's width parameter as it applies with these values: `None` while the band has no width, and with a lower
    /// maximum while a higher width counts as that.
    pub fn width(&self, info: &PluginInfo, params: &[(&str, f32)]) -> Option<ParamInfo> {
        if self.has_slope_for_q(info, params) || self.q_when.as_ref().is_some_and(|when| !when.holds(info, params)) {
            return None;
        }
        let mut p = self.q.and_then(|q| info.param(q)).cloned()?;
        if let Some((when, most)) = &self.q_most
            && when.holds(info, params)
        {
            p.max = p.max.min(*most);
        }
        Some(p)
    }

    /// Whether the band has a slope in place of its width with these values.
    pub fn has_slope_for_q(&self, info: &PluginInfo, params: &[(&str, f32)]) -> bool {
        !self.slope_for_q.is_empty() && self.slope_for_q.iter().all(|when| when.holds(info, params))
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
