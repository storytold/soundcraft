//! A guitar rig as a session keeps it: JSON, in the state of its insert.

use super::catalog::{self, Effect};
use std::collections::BTreeMap;

/// How many effects one rig holds.
pub const MOST: usize = 32;

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Node {
    /// Its own in the rig, and kept as it is moved.
    pub id: u32,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default = "yes")]
    pub on: bool,
    /// Those that were moved from where they start.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub params: BTreeMap<String, f64>,
    /// The captures or responses it plays, by their paths.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
}

fn yes() -> bool {
    true
}

impl Node {
    pub fn effect(&self) -> Option<&'static Effect> {
        catalog::effect(&self.kind)
    }

    pub fn value(&self, id: &str) -> f64 {
        self.params.get(id).copied().or_else(|| self.effect()?.knob(id).map(|k| k.default)).unwrap_or(0.0)
    }

    /// `false` when it has no such knob.
    pub fn set(&mut self, id: &str, value: f64) -> bool {
        let Some(knob) = self.effect().and_then(|e| e.knob(id)) else { return false };
        self.params.insert(id.into(), knob.clamp(value));
        true
    }
}

#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Rig {
    pub nodes: Vec<Node>,
}

impl Rig {
    /// `None` for what is no rig. An effect this build doesn't know is kept: it does nothing.
    pub fn parse(data: &[u8]) -> Option<Self> {
        let mut rig: Self = serde_json::from_slice(data).ok()?;
        rig.nodes.truncate(MOST);
        let mut seen = std::collections::HashSet::new();
        rig.nodes.retain(|n| seen.insert(n.id));
        Some(rig)
    }

    /// The rig of an insert whose state this is: the first of the ready ones when it has none.
    pub fn of_state(state: Option<&[u8]>) -> Self {
        state.and_then(Self::parse).unwrap_or_else(super::rigs::first)
    }

    pub fn text(&self) -> String {
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn node(&self, id: u32) -> Option<&Node> {
        self.nodes.iter().find(|n| n.id == id)
    }

    pub fn node_mut(&mut self, id: u32) -> Option<&mut Node> {
        self.nodes.iter_mut().find(|n| n.id == id)
    }

    /// Puts an effect at place `at`, set as it starts. Its id, or `None` when the rig is full or there is no such effect.
    pub fn add(&mut self, kind: &str, at: usize) -> Option<u32> {
        let effect = catalog::effect(kind)?;
        if self.nodes.len() >= MOST {
            return None;
        }
        let id = self.nodes.iter().map(|n| n.id).max().unwrap_or(0).checked_add(1)?;
        self.nodes.insert(at.min(self.nodes.len()), Node { id, kind: effect.kind.clone(), on: true, params: BTreeMap::new(), files: Vec::new() });
        Some(id)
    }
}
