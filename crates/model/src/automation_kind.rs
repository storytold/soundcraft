//! The "Enabled parameters" switches of the Automation window: which lanes writing may change.

use crate::{AutoParam, EditState};

/// The kinds of parameter the Automation window switches on and off for writing. A switch that is
/// off is saved as a flag in the session's edit state, so without flags every kind is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomationKind {
    Volume,
    Pan,
    Mute,
    SendLevel,
    SendPan,
    SendMute,
    Plugin,
}

impl AutomationKind {
    pub const ALL: [AutomationKind; 7] = [
        AutomationKind::Volume,
        AutomationKind::Pan,
        AutomationKind::Mute,
        AutomationKind::SendLevel,
        AutomationKind::SendPan,
        AutomationKind::SendMute,
        AutomationKind::Plugin,
    ];

    /// The kind `param` belongs to. A track's trim lane moves its volume, though it is stored as a
    /// parameter of a slot no plugin can take.
    pub fn of(param: &AutoParam) -> AutomationKind {
        match param {
            AutoParam::Volume => AutomationKind::Volume,
            AutoParam::Plugin { slot: u8::MAX, param } if param == "trim" => AutomationKind::Volume,
            AutoParam::Pan(_) => AutomationKind::Pan,
            AutoParam::Mute => AutomationKind::Mute,
            AutoParam::SendLevel(_) => AutomationKind::SendLevel,
            AutoParam::SendPan(_) => AutomationKind::SendPan,
            AutoParam::SendMute(_) => AutomationKind::SendMute,
            AutoParam::Plugin { .. } => AutomationKind::Plugin,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            AutomationKind::Volume => "volume",
            AutomationKind::Pan => "pan",
            AutomationKind::Mute => "mute",
            AutomationKind::SendLevel => "send level",
            AutomationKind::SendPan => "send pan",
            AutomationKind::SendMute => "send mute",
            AutomationKind::Plugin => "plugin",
        }
    }

    /// The edit state flag that is set while the switch is off.
    pub const fn off_flag(self) -> &'static str {
        match self {
            AutomationKind::Volume => "automation.enable.volume.off",
            AutomationKind::Pan => "automation.enable.pan.off",
            AutomationKind::Mute => "automation.enable.mute.off",
            AutomationKind::SendLevel => "automation.enable.send_level.off",
            AutomationKind::SendPan => "automation.enable.send_pan.off",
            AutomationKind::SendMute => "automation.enable.send_mute.off",
            AutomationKind::Plugin => "automation.enable.plugin.off",
        }
    }

    /// Whether the switch is on. Does not allocate (the audio thread calls it).
    pub fn enabled(self, edit: &EditState) -> bool {
        !edit.flag(self.off_flag())
    }
}
