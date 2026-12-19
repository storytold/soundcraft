//! Offsets for ranges of hardware inputs (Setup › I/O): a take recorded from an input in a range
//! is placed that many samples later than the device timing and the record offset put it. A
//! driver reports one input latency for all of its inputs, usually the one through the AD
//! converters, so a digital input (ADAT, AES, S/PDIF, MADI), which has no converter delay, records
//! early by the converter time; an external converter adds its own. Kept per machine with the
//! preferences: it describes the hardware, not the session.

use crate::RECORD_OFFSET_LIMIT;
use serde_json::Value;

/// The highest input number a range may name.
pub(crate) const MAX_INPUT: u32 = 1_024;

/// The most ranges kept.
pub(crate) const MAX_RANGES: usize = 64;

/// Inputs `first..=last` (numbered from 1, as `In 1`) place their takes `samples` later
/// (earlier when negative), in session samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct InputOffset {
    pub first: u32,
    pub last: u32,
    pub samples: i64,
}

impl InputOffset {
    fn covers(&self, input: u32) -> bool {
        (self.first..=self.last).contains(&input)
    }

    fn check(&self) -> Result<(), String> {
        if !(1..=MAX_INPUT).contains(&self.first) || !(self.first..=MAX_INPUT).contains(&self.last) {
            return Err(format!("input offsets name inputs 1..={MAX_INPUT}, with `last` not before `first`"));
        }
        if !(-RECORD_OFFSET_LIMIT..=RECORD_OFFSET_LIMIT).contains(&self.samples) {
            return Err(format!("an input offset must be a whole number of samples within ±{RECORD_OFFSET_LIMIT}"));
        }
        Ok(())
    }
}

/// Whether `offsets` may be kept: each range valid, none overlapping another, at most
/// [`MAX_RANGES`] of them.
pub(crate) fn validate(offsets: &[InputOffset]) -> Result<(), String> {
    if offsets.len() > MAX_RANGES {
        return Err(format!("at most {MAX_RANGES} input offset ranges"));
    }
    for (i, o) in offsets.iter().enumerate() {
        o.check()?;
        if let Some(other) = offsets[..i].iter().find(|p| p.first <= o.last && o.first <= p.last) {
            return Err(format!("the input ranges {}-{} and {}-{} overlap", other.first, other.last, o.first, o.last));
        }
    }
    Ok(())
}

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

/// The `input_offsets` command parameter: an array of `{first, last?, samples}` (`last` defaults
/// to `first`), which replaces every range; `[]` clears them.
pub(crate) fn parse(v: &Value) -> Result<Vec<InputOffset>, String> {
    const SHAPE: &str = "`input_offsets` must be an array of {first, last?, samples} with whole numbers";
    let rows = v.as_array().ok_or(SHAPE)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let row = row.as_object().ok_or(SHAPE)?;
        if row.keys().any(|k| !matches!(k.as_str(), "first" | "last" | "samples")) {
            return Err(SHAPE.into());
        }
        let number = |key: &str| row.get(key).map(|n| n.as_i64().ok_or(SHAPE));
        let first = number("first").ok_or(SHAPE)??;
        let last = number("last").transpose()?.unwrap_or(first);
        let samples = number("samples").ok_or(SHAPE)??;
        let input = |n: i64| u32::try_from(n).map_err(|_| format!("input offsets name inputs 1..={MAX_INPUT}"));
        out.push(InputOffset { first: input(first)?, last: input(last)?, samples });
    }
    validate(&out)?;
    Ok(out)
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
    fn the_command_parameter_replaces_the_ranges_and_refuses_bad_ones() {
        assert_eq!(parse(&json!([{"first": 15, "last": 22, "samples": 42}])).unwrap(), [ADAT]);
        assert_eq!(parse(&json!([{"first": 6, "samples": -3}])).unwrap(), [InputOffset { first: 6, last: 6, samples: -3 }]);
        assert_eq!(parse(&json!([])).unwrap(), []);
        for bad in [
            json!({"first": 15, "samples": 42}),
            json!([{"first": 0, "samples": 1}]),
            json!([{"first": 5, "last": 4, "samples": 1}]),
            json!([{"first": 1_025, "samples": 1}]),
            json!([{"first": -1, "samples": 1}]),
            json!([{"first": 1, "samples": 96_001}]),
            json!([{"first": 1, "samples": 1.5}]),
            json!([{"first": 1, "samples": "42"}]),
            json!([{"first": 1}]),
            json!([{"first": 1, "samples": 1, "inputs": "1-2"}]),
            json!([{"first": 1, "last": 8, "samples": 1}, {"first": 8, "last": 9, "samples": 2}]),
        ] {
            assert!(parse(&bad).is_err(), "{bad}");
        }
        let many: Vec<Value> = (1..=65).map(|n| json!({"first": n, "samples": 1})).collect();
        assert!(parse(&Value::Array(many)).is_err());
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
