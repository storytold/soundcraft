//! Which parameters of a hosted plugin MIDI can have moved since the host last set them.

const SUSTAIN: u8 = 64;
const ALL_SOUND_OFF: u8 = 120;
const RESET_CONTROLLERS: u8 = 121;
const ALL_NOTES_OFF: u8 = 123;

/// Behind [`Plugin::moved_by_midi`](crate::Plugin::moved_by_midi). Never allocates after `new`.
pub struct MidiMoved {
    moved: Vec<bool>,
    /// A message that can move a parameter was played on this instance.
    played: bool,
}

impl MidiMoved {
    pub fn new(params: usize) -> MidiMoved {
        MidiMoved { moved: vec![false; params], played: false }
    }

    /// The plugin gets `msg` itself. Which parameters a controller or program change moves only
    /// the plugin knows, so it can be any of them. Every start and stop resets the controllers and
    /// lifts the pedal: that moves nothing when no controller has played.
    pub fn message(&mut self, [status, data1, data2]: [u8; 3]) {
        let resets = match (status & 0xF0, data1) {
            (0xB0, ALL_SOUND_OFF | ALL_NOTES_OFF) => return,
            (0xB0, RESET_CONTROLLERS) => true,
            (0xB0, SUSTAIN) => data2 == 0,
            (0xB0..=0xE0, _) => false,
            _ => return,
        };
        self.played |= !resets;
        if self.played {
            self.moved.fill(true);
        }
    }

    /// The plugin gets a SysEx message. One can hold a whole patch, so it can move any parameter.
    pub fn sysex(&mut self) {
        self.played = true;
        self.moved.fill(true);
    }

    /// A controller drives the parameter at `index`, and no other.
    pub fn drive(&mut self, index: usize) {
        self.played = true;
        self.set(index, true);
    }

    /// The host gave the parameter at `index` a value.
    pub fn host_set(&mut self, index: usize) {
        self.set(index, false);
    }

    /// A state gave every parameter its value.
    pub fn state_loaded(&mut self) {
        self.moved.fill(false);
    }

    pub fn get(&self, index: usize) -> bool {
        self.moved.get(index).copied().unwrap_or(false)
    }

    fn set(&mut self, index: usize, moved: bool) {
        if let Some(m) = self.moved.get_mut(index) {
            *m = moved;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reset_moves_parameters_only_after_a_controller_played() {
        let mut m = MidiMoved::new(2);
        for quiet in [[0xB0, 121, 0], [0xBF, 64, 0], [0xB0, 123, 0], [0x90, 60, 100]] {
            m.message(quiet);
            assert!(!m.get(0) && !m.get(1), "{quiet:?}");
        }
        m.message([0xB0, 1, 90]);
        assert!(m.get(0) && m.get(1));
        m.state_loaded();
        assert!(!m.get(0));
        m.message([0xB0, 121, 0]);
        assert!(m.get(0), "the reset takes the mod wheel back");
    }
}
