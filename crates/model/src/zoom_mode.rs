//! Live Zoom tool behavior, outside the shared session document.

/// Whether the Zoom tool stays active or returns to the previous edit tool after one use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ZoomMode {
    #[default]
    Normal,
    Single,
}

impl ZoomMode {
    /// Return the stable identifier used by commands.
    pub fn id(self) -> &'static str {
        match self {
            ZoomMode::Normal => "normal",
            ZoomMode::Single => "single",
        }
    }

    /// Return the label shown in the Zoom tool mode menu.
    pub fn label(self) -> &'static str {
        match self {
            ZoomMode::Normal => "Normal Zoom",
            ZoomMode::Single => "Single Zoom",
        }
    }

    /// Parse a case-insensitive Zoom mode identifier.
    pub fn from_id(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "normal" => Some(ZoomMode::Normal),
            "single" => Some(ZoomMode::Single),
            _ => None,
        }
    }
}
