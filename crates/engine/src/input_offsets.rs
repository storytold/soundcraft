//! Offsets for ranges of hardware inputs (Setup › I/O, `input_offsets`): a take recorded from an input in a range
//! is placed that many samples later than the device timing and the record offset put it. A
//! driver reports one input latency for all of its inputs, usually the one through the AD
//! converters, so a digital input (ADAT, AES, S/PDIF, MADI), which has no converter delay, records
//! early by the converter time; an external converter adds its own. Kept per machine with the
//! preferences: it describes the hardware, not the session.

use crate::RECORD_OFFSET_LIMIT;
use serde_json::Value;

/// The highest input number a range may name.
pub const MAX_INPUT: u32 = 1_024;

/// The most ranges kept.
pub const MAX_RANGES: usize = 64;

/// Inputs `first..=last` (numbered from 1, as `In 1`) place their takes `samples` later
/// (earlier when negative), in session samples.
///
/// Read as the command parameter is ([`parse`]): `last` defaults to `first`, and a key other than
/// `first`, `last` and `samples` is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(from = "InputOffsetRow")]
pub struct InputOffset {
    pub first: u32,
    pub last: u32,
    pub samples: i64,
}

/// What [`InputOffset`] is read from: the same, with `last` optional.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct InputOffsetRow {
    first: u32,
    last: Option<u32>,
    samples: i64,
}

impl From<InputOffsetRow> for InputOffset {
    fn from(row: InputOffsetRow) -> Self {
        Self { first: row.first, last: row.last.unwrap_or(row.first), samples: row.samples }
    }
}

impl InputOffset {
    pub fn covers(&self, input: u32) -> bool {
        (self.first..=self.last).contains(&input)
    }

    pub fn check(&self) -> Result<(), String> {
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
pub fn validate(offsets: &[InputOffset]) -> Result<(), String> {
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

/// The `input_offsets` command parameter: an array of `{first, last?, samples}` (`last` defaults
/// to `first`), which replaces every range; `[]` clears them.
pub fn parse(v: &Value) -> Result<Vec<InputOffset>, String> {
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

    /// `ui.set` and saved preferences read a range through serde: it takes what the commands take.
    #[test]
    fn a_range_read_by_serde_defaults_last_and_refuses_unknown_keys() {
        let read = |v: Value| serde_json::from_value::<InputOffset>(v);
        assert_eq!(read(json!({"first": 3, "samples": -7})).unwrap(), InputOffset { first: 3, last: 3, samples: -7 });
        assert_eq!(read(json!({"first": 15, "last": 22, "samples": 42})).unwrap(), ADAT);
        assert!(read(json!({"first": 3, "samples": 1, "inputs": "1-2"})).is_err());
        assert!(read(json!({"samples": 1})).is_err());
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
}
