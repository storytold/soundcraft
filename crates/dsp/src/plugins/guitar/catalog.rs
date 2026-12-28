//! The effects a guitar rig is made of, as the engine describes them.

use std::collections::BTreeMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Knob {
    pub id: String,
    pub name: String,
    pub default: f64,
    pub min: f64,
    pub max: f64,
    pub unit: String,
    pub group: String,
    /// Not one a player needs at first.
    pub advanced: bool,
    pub step: f64,
    /// The names of its values, from `min` up; empty for a plain one.
    pub labels: Vec<String>,
    pub label_groups: Vec<String>,
    pub log: bool,
    /// It only matters while the knob of this id has one of `when_values`; empty for one that always does.
    pub when: String,
    pub when_values: Vec<f64>,
}

impl Knob {
    pub fn is_switch(&self) -> bool {
        self.labels.is_empty() && self.unit == "toggle"
    }

    /// Its values are shares of a whole, shown as percents.
    pub fn is_share(&self) -> bool {
        matches!(self.unit.as_str(), "amount" | "blend") && self.max <= 1.5
    }

    pub fn clamp(&self, value: f64) -> f64 {
        if !value.is_finite() {
            return self.default;
        }
        let v = value.clamp(self.min, self.max);
        if self.is_switch() || !self.labels.is_empty() { v.round() } else { v }
    }

    pub fn to_travel(&self, value: f64) -> f64 {
        let v = self.clamp(value);
        let span = if self.log && self.min > 0.0 { (v / self.min).ln() / (self.max / self.min).ln() } else { (v - self.min) / (self.max - self.min) };
        if span.is_finite() { span.clamp(0.0, 1.0) } else { 0.0 }
    }

    pub fn of_travel(&self, t: f64) -> f64 {
        let t = t.clamp(0.0, 1.0);
        let v = if self.log && self.min > 0.0 { self.min * (self.max / self.min).powf(t) } else { self.min + (self.max - self.min) * t };
        let v = if self.step > 0.0 { ((v - self.min) / self.step).round() * self.step + self.min } else { v };
        self.clamp(v)
    }

    /// The value as text; a label is given as it is.
    pub fn text(&self, value: f64) -> String {
        let v = self.clamp(value);
        if let Some(label) = self.labels.get((v - self.min).round().max(0.0) as usize) {
            return label.clone();
        }
        match self.unit.as_str() {
            "toggle" => if v >= 0.5 { "On" } else { "Off" }.into(),
            _ if self.is_share() => format!("{:.0} %", v * 100.0),
            "Hz" if v >= 1000.0 => format!("{:.2} kHz", v / 1000.0),
            "Hz" if v >= 100.0 => format!("{v:.0} Hz"),
            "ms" if v >= 100.0 => format!("{v:.0} ms"),
            ":1" => format!("{v:.1}:1"),
            "amount" | "blend" | "" if self.step >= 1.0 => format!("{v:.0}"),
            "amount" | "blend" | "" => format!("{v:.2}"),
            unit => format!("{v:.1} {unit}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Start {
    pub name: String,
    pub default: bool,
    pub values: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, PartialEq, serde::Deserialize)]
pub struct Effect {
    /// Its id in the engine, which sessions keep.
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub category: String,
    pub about: String,
    /// What file it needs: "nam", "ir" or none.
    pub file: String,
    pub params: Vec<Knob>,
    pub presets: Vec<Start>,
}

impl Effect {
    pub fn knob(&self, id: &str) -> Option<&Knob> {
        self.params.iter().find(|k| k.id == id)
    }

    /// How many files it takes.
    pub fn files(&self) -> usize {
        match (self.file.is_empty(), self.kind.as_str()) {
            (true, _) => 0,
            // Two captures, or two microphones, it blends.
            (false, super::rigs::NAM_BLEND | super::rigs::IR_CABINET) => 2,
            _ => 1,
        }
    }
}

/// Every effect there is; none in the web build.
pub fn effects() -> &'static [Effect] {
    static ALL: OnceLock<Vec<Effect>> = OnceLock::new();
    ALL.get_or_init(|| {
        #[cfg(not(target_arch = "wasm32"))]
        let text = soundcraft_guitar::catalog();
        #[cfg(target_arch = "wasm32")]
        let text = "[]";
        let mut all: Vec<Effect> = serde_json::from_str(text).unwrap_or_else(|e| {
            log::error!("the guitar rig's effects can't be read: {e}");
            Vec::new()
        });
        all.sort_by(|a, b| a.category.cmp(&b.category).then_with(|| a.name.cmp(&b.name)));
        all
    })
}

pub fn effect(kind: &str) -> Option<&'static Effect> {
    effects().iter().find(|e| e.kind == kind)
}
