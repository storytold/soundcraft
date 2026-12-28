//! Per-session assignments from MIDI CC to mixer controls and plug-in parameters.

use serde::{Deserialize, Serialize};
use soundcraft_model::{Session, TrackId, TrackKind};

// Like the engine's other app-defined settings, these entries travel in edit.flags.
// Store one binding per entry so tracks, MIDI ports and values need no schema change.
pub(crate) const PREFIX: &str = "midi.learn.v1=";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Parameter {
    Plugin { slot: Option<usize>, plugin: String, id: String },
    Volume,
    Pan(usize),
    Mute,
    Solo,
    SendLevel { slot: usize, bus: soundcraft_model::BusId },
    SendPan { slot: usize, bus: soundcraft_model::BusId },
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Target {
    pub track: TrackId,
    pub parameter: Parameter,
}

impl Target {
    pub fn available(&self, session: &Session) -> bool {
        self.present(session)
            && match &self.parameter {
                Parameter::Plugin { plugin, id, .. } => crate::cmd::clap::plugin_info(plugin).and_then(|info| info.param(id)).is_some(),
                _ => true,
            }
    }

    /// The session still has this control, though it may not be usable right now (a plug-in
    /// that is not installed, or no longer has the parameter).
    fn present(&self, session: &Session) -> bool {
        session.track(self.track).is_some_and(|track| match self.parameter {
            Parameter::Plugin { slot, ref plugin, .. } => {
                let insert = match slot {
                    Some(i) => track.mixer.inserts.get(i).and_then(Option::as_ref),
                    None => track.instrument.as_ref(),
                };
                insert.is_some_and(|ins| ins.plugin == *plugin)
            }
            Parameter::Volume => true,
            Parameter::Mute | Parameter::Solo => track.kind != TrackKind::Master,
            Parameter::SendLevel { slot, bus } | Parameter::SendPan { slot, bus } => {
                track.mixer.sends.get(slot).and_then(Option::as_ref).is_some_and(|send| send.target == soundcraft_model::Route::Bus(bus))
            }
            Parameter::Pan(index) => index < 2 && track.kind != TrackKind::Vca && index < track.mixer.pan.len(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Source {
    pub device: String,
    pub channel: u8,
    pub cc: u8,
}

impl Source {
    pub(crate) fn valid(&self) -> bool {
        !self.device.trim().is_empty()
            && self.device.len() <= 256
            && !self.device.chars().any(char::is_control)
            && (1..=16).contains(&self.channel)
            && soundcraft_model::is_mixer_cc(self.cc)
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ControlMode {
    #[default]
    Absolute,
    #[serde(rename = "relative_64")]
    Relative64,
    Toggle,
}
impl ControlMode {
    pub fn supports(self, parameter: &Parameter) -> bool {
        let switch = matches!(parameter, Parameter::Mute | Parameter::Solo);
        match self {
            Self::Absolute => true,
            Self::Relative64 => !switch,
            Self::Toggle => switch,
        }
    }
    fn is_absolute(&self) -> bool {
        *self == Self::Absolute
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Binding {
    /// Normalized parameter endpoints. Descending endpoints invert the controller.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "ControlMode::is_absolute")]
    pub mode: ControlMode,
    pub source: Source,
    pub target: Target,
}

pub fn valid_range(binding: &Binding) -> bool {
    binding.range.is_none_or(|ends| matches!(binding.target.parameter, Parameter::Plugin { .. }) && ends.iter().all(|v| (0.0..=1.0).contains(v)))
}

pub(crate) fn stored(session: &Session) -> impl Iterator<Item = (&String, Binding)> {
    session
        .edit
        .flags
        .range(PREFIX.to_owned()..)
        .map_while(|flag| Some((flag, flag.strip_prefix(PREFIX)?)))
        .filter_map(|(flag, json)| Some((flag, serde_json::from_str(json).ok()?)))
}

pub fn configured(session: &Session) -> bool {
    bindings(session).next().is_some()
}

fn well_formed(binding: &Binding) -> bool {
    valid_range(binding) && binding.source.valid() && binding.mode.supports(&binding.target.parameter)
}

pub fn bindings(session: &Session) -> impl Iterator<Item = Binding> {
    stored(session).map(|(_, binding)| binding).filter(|binding| well_formed(binding) && binding.target.available(session))
}

/// Whether another control owns `source`, so it cannot be assigned to `target`. An assignment
/// kept for a control the session still has (a plug-in that is not installed) owns it; one whose
/// control is gone (a deleted track, a retargeted send) or that is invalid does not.
pub fn owned_by_another(session: &Session, source: &Source, target: &Target) -> bool {
    stored(session).any(|(_, old)| old.source == *source && old.target != *target && well_formed(&old) && old.target.present(session))
}
