//! SysEx messages on their way to a hosted plugin.

/// Most bytes of SysEx that wait for one plugin between two blocks.
const CAPACITY: usize = 1 << 16;

/// Where a message is in its [`SysExQueue`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SysExSpan {
    start: usize,
    len: usize,
}

/// The bytes of the SysEx messages a hosted plugin gets with its next block. The host keeps a [`SysExSpan`] with its other
/// events and hands the plugin the bytes from here, so they stay where they are until [`SysExQueue::clear`]. Allocates
/// only when it is made.
#[derive(Debug)]
pub struct SysExQueue {
    bytes: Vec<u8>,
    /// Messages left out for want of room.
    dropped: usize,
}

impl Default for SysExQueue {
    fn default() -> Self {
        Self { bytes: Vec::with_capacity(CAPACITY), dropped: 0 }
    }
}

impl SysExQueue {
    /// Takes in a message made of `parts`. `None`, and nothing kept, when there is no room for it or it is not one
    /// complete message: F0, data bytes, F7.
    pub fn push(&mut self, parts: &mut dyn Iterator<Item = &[u8]>) -> Option<SysExSpan> {
        let start = self.bytes.len();
        let mut fits = true;
        for part in parts {
            fits = part.len() <= CAPACITY.saturating_sub(self.bytes.len());
            if !fits {
                break;
            }
            self.bytes.extend_from_slice(part);
        }
        let whole = matches!(self.bytes.get(start..), Some([0xF0, data @ .., 0xF7]) if data.iter().all(|b| *b < 0x80));
        if !fits {
            self.dropped = self.dropped.saturating_add(1);
        }
        if !fits || !whole {
            self.bytes.truncate(start);
            return None;
        }
        Some(SysExSpan { start, len: self.bytes.len() - start })
    }

    /// The bytes of a message, from F0 to F7.
    pub fn get(&self, span: SysExSpan) -> &[u8] {
        self.bytes.get(span.start..span.start.saturating_add(span.len)).unwrap_or(&[])
    }

    /// How many messages there was no room for so far. One that is no complete message doesn't count.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// Forgets every message: none of their spans is in use any more.
    pub fn clear(&mut self) {
        self.bytes.clear();
    }
}

/// A plugin is let go of outside the audio thread, where its queue can tell what it left out.
impl Drop for SysExQueue {
    fn drop(&mut self) {
        if self.dropped > 0 {
            log::warn!("{} SysEx messages did not fit in the {CAPACITY} bytes a plugin gets with one block", self.dropped);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{CAPACITY, SysExQueue};

    #[test]
    fn only_a_complete_message_that_fits_is_taken_and_the_queue_never_grows() {
        let mut queue = SysExQueue::default();
        let room = queue.bytes.capacity();
        let first = queue.push(&mut [&[0xF0][..], &[0x43, 0x10], &[0x4C, 0xF7]].into_iter()).unwrap();
        for bad in [&[][..], &[0xF0], &[0xF7], &[0xF0, 1], &[1, 0xF7], &[0xF0, 0x90, 0xF7], &[0xF0, 0xF7, 0xF0, 0xF7]] {
            assert_eq!(queue.push(&mut [bad].into_iter()), None, "{bad:?}");
        }
        assert_eq!(queue.dropped(), 0);
        assert_eq!(queue.push(&mut [&[0xF0][..], &vec![0; CAPACITY], &[0xF7]].into_iter()), None);
        assert_eq!(queue.dropped(), 1);
        let second = queue.push(&mut [&[0xF0, 0xF7][..]].into_iter()).unwrap();
        assert_eq!(queue.get(first), [0xF0, 0x43, 0x10, 0x4C, 0xF7]);
        assert_eq!(queue.get(second), [0xF0, 0xF7]);
        assert_eq!(queue.bytes.capacity(), room);
    }
}
