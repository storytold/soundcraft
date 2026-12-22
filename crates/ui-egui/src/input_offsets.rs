//! Offsets for ranges of hardware inputs (Setup › I/O): a take recorded from an input in a range
//! is placed that many samples later than the device timing and the record offset put it. A
//! driver reports one input latency for all of its inputs, usually the one through the AD
//! converters, so a digital input (ADAT, AES, S/PDIF, MADI), which has no converter delay, records
//! early by the converter time; an external converter adds its own. Kept per machine with the
//! preferences: it describes the hardware, not the session.

pub use soundcraft_engine::input_offsets::{InputOffset, MAX_INPUT, MAX_RANGES, parse, validate};

/// Saved preferences read as they are: the valid ranges, without one that overlaps a range
/// before it, up to [`MAX_RANGES`].
pub(crate) fn sanitized(offsets: &[InputOffset]) -> Vec<InputOffset> {
    let mut kept: Vec<InputOffset> = Vec::new();
    for o in offsets {
        if kept.len() < MAX_RANGES && o.check().is_ok() && !kept.iter().any(|p| p.first <= o.last && o.first <= p.last) {
            kept.push(*o);
        }
    }
    kept
}

/// The input a new range starts on: the one after the highest range, else the lowest input no
/// range holds; `None` when every input is in a range.
pub(crate) fn next_free_input(offsets: &[InputOffset]) -> Option<u32> {
    let after = offsets.iter().map(|o| o.last).max().unwrap_or(0).saturating_add(1);
    if after <= MAX_INPUT {
        return Some(after);
    }
    (1..=MAX_INPUT).find(|n| !offsets.iter().any(|o| o.covers(*n)))
}

/// The offset for the input channel `channel` (counted from 0, as the recorder counts them): the
/// range holding it, or 0.
pub(crate) fn offset_for(offsets: &[InputOffset], channel: usize) -> i64 {
    let Ok(input) = u32::try_from(channel.saturating_add(1)) else { return 0 };
    offsets.iter().find(|o| o.covers(input)).map_or(0, |o| o.samples)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ADAT: InputOffset = InputOffset { first: 15, last: 22, samples: 42 };

    #[test]
    fn an_input_takes_the_offset_of_the_range_holding_it() {
        let offsets = [ADAT, InputOffset { first: 23, last: 24, samples: -7 }];
        // `In 15` is channel 14.
        assert_eq!(offset_for(&offsets, 14), 42);
        assert_eq!(offset_for(&offsets, 21), 42);
        assert_eq!(offset_for(&offsets, 22), -7);
        assert_eq!(offset_for(&offsets, 13), 0, "In 14 is in no range");
        assert_eq!(offset_for(&offsets, 5), 0);
        assert_eq!(offset_for(&[], 14), 0);
        assert_eq!(offset_for(&offsets, usize::MAX), 0);
    }

    #[test]
    fn a_new_range_takes_a_free_input() {
        assert_eq!(next_free_input(&[]), Some(1));
        assert_eq!(next_free_input(&[ADAT]), Some(23));
        // The highest range ends on the last input: the lowest one no range holds.
        let top = InputOffset { first: MAX_INPUT, last: MAX_INPUT, samples: 0 };
        assert_eq!(next_free_input(&[top]), Some(1));
        assert_eq!(next_free_input(&[InputOffset { first: 1, last: 14, samples: 0 }, ADAT, top]), Some(23));
        let all = InputOffset { first: 1, last: MAX_INPUT, samples: 0 };
        assert_eq!(next_free_input(&[all]), None);
    }

    #[test]
    fn saved_ranges_keep_only_what_is_valid() {
        let saved = [
            ADAT,
            InputOffset { first: 20, last: 30, samples: 5 },
            InputOffset { first: 3, last: 2, samples: 5 },
            InputOffset { first: 1, last: 1, samples: 200_000 },
            InputOffset { first: 1, last: 2, samples: -9 },
        ];
        assert_eq!(sanitized(&saved), [ADAT, InputOffset { first: 1, last: 2, samples: -9 }]);
    }
}
