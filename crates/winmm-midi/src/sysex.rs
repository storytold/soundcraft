//! What becomes of a SysEx buffer the driver gives back (`MIM_LONGDATA` or `MIM_LONGERROR`).
//!
//! A SysEx message is passed on in pieces, one per buffer, as the driver fills them: the first
//! piece begins with `F0`, the last ends with `F7`, and a message that fits in one buffer is one
//! piece. The pieces are not joined here: what they go to joins them, with its own size limit,
//! and stamps the message when its first piece arrived.

/// How the driver gave a buffer back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Back {
    /// `MIM_LONGDATA`: the buffer holds (part of) a SysEx message.
    Data,
    /// `MIM_LONGERROR`: the driver got an invalid or incomplete SysEx message.
    Error,
}

/// What to do with a buffer that came back.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Returned<'a> {
    /// The piece to pass on, if any.
    pub(crate) piece: Option<&'a [u8]>,
    /// Whether to queue the buffer again.
    pub(crate) queue: bool,
}

/// A buffer came back as `back`, the driver having written `recorded` bytes of `data` (the
/// buffer). A buffer that comes back empty is the driver giving it back (a reset): it is neither
/// passed on nor queued again (midir notes that queueing it then can bring the machine down). On
/// an error nothing is passed on; what the pieces go to drops the message it was joining when the
/// next one begins.
pub(crate) fn returned(back: Back, recorded: usize, data: &[u8]) -> Returned<'_> {
    if recorded == 0 {
        return Returned { piece: None, queue: false };
    }
    let piece = match back {
        Back::Data => data.get(..recorded.min(data.len())),
        Back::Error => None,
    };
    Returned { piece, queue: true }
}

#[cfg(test)]
mod tests {
    use super::{Back, Returned, returned};

    /// A 1 KiB buffer, as the driver fills them, with `bytes` at its start.
    fn buffer(bytes: &[u8]) -> Vec<u8> {
        let mut b = vec![0u8; 1024];
        b[..bytes.len()].copy_from_slice(bytes);
        b
    }

    #[test]
    fn a_full_buffer_is_passed_on_as_it_is_and_queued_again() {
        let mut first = vec![0xF0];
        first.extend(std::iter::repeat_n(0x11, 1023));
        let data = buffer(&first);
        assert_eq!(returned(Back::Data, 1024, &data), Returned { piece: Some(&first[..]), queue: true });
    }

    #[test]
    fn the_last_piece_ends_with_f7_and_a_short_message_is_one_piece() {
        let data = buffer(&[0x22, 0x22, 0xF7]);
        assert_eq!(returned(Back::Data, 3, &data), Returned { piece: Some(&[0x22, 0x22, 0xF7][..]), queue: true });
        let data = buffer(&[0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7]);
        assert_eq!(returned(Back::Data, 6, &data).piece, Some(&[0xF0, 0x7E, 0x7F, 0x06, 0x01, 0xF7][..]));
        // A lone F7: the message filled the buffers before it exactly.
        assert_eq!(returned(Back::Data, 1, &buffer(&[0xF7])).piece, Some(&[0xF7][..]));
    }

    #[test]
    fn a_dump_of_three_buffers_comes_in_three_pieces_in_order() {
        // 2049 bytes: F0, 2047 data bytes, F7. The pieces joined are the dump.
        let mut dump = vec![0xF0];
        dump.extend((0..2047u32).map(|i| (i % 0x80) as u8));
        dump.push(0xF7);
        let pieces: Vec<Vec<u8>> =
            dump.chunks(1024).map(|c| returned(Back::Data, c.len(), &buffer(c)).piece.map(<[u8]>::to_vec).unwrap_or_default()).collect();
        assert_eq!(pieces.iter().map(Vec::len).collect::<Vec<_>>(), [1024, 1024, 1]);
        assert_eq!(pieces.concat(), dump);
    }

    #[test]
    fn an_empty_buffer_is_not_passed_on_nor_queued_again() {
        let data = buffer(&[]);
        assert_eq!(returned(Back::Data, 0, &data), Returned { piece: None, queue: false });
        assert_eq!(returned(Back::Error, 0, &data), Returned { piece: None, queue: false });
    }

    #[test]
    fn an_error_passes_nothing_on_and_queues_the_buffer_again() {
        let data = buffer(&[0xF0, 0x01, 0x02]);
        assert_eq!(returned(Back::Error, 3, &data), Returned { piece: None, queue: true });
    }

    #[test]
    fn a_count_beyond_the_buffer_is_cut_to_it() {
        let data = buffer(&[0xF0]);
        assert_eq!(returned(Back::Data, 4096, &data).piece.map(<[u8]>::len), Some(1024));
    }
}
