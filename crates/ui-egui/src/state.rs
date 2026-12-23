/// Which main window is in front (Window › Mix / Edit).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum MainWindow {
    Edit,
    Mix,
}

/// Drag-and-drop payload: an audio file (source id) dragged from the Clip List.
#[derive(Debug, Clone, Copy)]
pub struct DragSource(pub u64);

/// Drag-and-drop payload: an insert dragged from its slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InsertDrag {
    pub track: soundcraft_model::TrackId,
    pub slot: usize,
}

/// Drag-and-drop payload: an instrument or MIDI track's instrument dragged from its slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InstrumentDrag {
    pub track: soundcraft_model::TrackId,
}

/// Drag-and-drop payload: a send dragged from its slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SendDrag {
    pub track: soundcraft_model::TrackId,
    pub slot: usize,
}
