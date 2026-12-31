//! Reading a typed parameter value back from text (`ParamInfo::parse`).

use soundcraft_dsp::{ParamInfo, Unit, plugins};

fn param(unit: Unit) -> &'static ParamInfo {
    plugins().iter().flat_map(|p| p.params).find(|p| p.unit == unit && p.min < p.max).unwrap_or_else(|| panic!("no built-in {unit:?} parameter"))
}

/// Half of the last decimal place `format` writes for `unit` at `v`.
fn half_last_place(unit: Unit, v: f32) -> f32 {
    match unit {
        Unit::Percent | Unit::Semitones | Unit::Cents => 0.5,
        Unit::Hz if v >= 1000.0 => 5.0,
        Unit::Db | Unit::Hz | Unit::Ms | Unit::Ratio => 0.05,
        _ => 0.005,
    }
}

/// The text a value reads as goes back to that value, for every continuous built-in parameter, at
/// the precision the text shows.
#[test]
fn every_formatted_value_reads_back_near_itself() {
    for info in plugins() {
        for p in info.params.iter().filter(|p| !matches!(p.unit, Unit::Toggle | Unit::Choice)) {
            for t in [0.0, 0.13, 0.5, 0.77, 1.0] {
                let v = p.from_normalized(t);
                let text = p.format(v);
                let read = p.parse(&text).unwrap_or_else(|| panic!("{}.{}: {text:?} did not read", info.id, p.id));
                // Half the last place the text shows, and float slack.
                let tolerance = half_last_place(p.unit, v) + v.abs().max(1.0) * 1e-5;
                assert!(
                    (p.clamp(read) - v).abs() <= tolerance || text.starts_with("-inf"),
                    "{}.{}: {v} wrote {text:?}, which read {read}",
                    info.id,
                    p.id
                );
            }
        }
    }
}

/// In a decimal-comma region the value field writes "-6,5 dB"; that text, and every value the
/// field writes there, reads back the same as with a point.
#[test]
fn a_decimal_comma_reads_back_like_a_point() {
    let db = param(Unit::Db);
    assert_eq!(db.parse_with_decimal("-6,5", ','), Some(-6.5));
    assert_eq!(db.parse_with_decimal("-6,5 dB", ','), Some(-6.5));
    assert_eq!(param(Unit::Hz).parse_with_decimal("2,5 kHz", ','), Some(2500.0));
    for info in plugins() {
        for p in info.params.iter().filter(|p| !matches!(p.unit, Unit::Toggle | Unit::Choice)) {
            for t in [0.0, 0.13, 0.5, 0.77, 1.0] {
                let text = p.format(p.from_normalized(t));
                let comma = text.replace('.', ",");
                assert_eq!(p.parse_with_decimal(&comma, ','), p.parse(&text), "{}.{}: {comma:?}", info.id, p.id);
            }
        }
    }
}

#[test]
fn a_k_after_a_frequency_is_thousands() {
    let hz = param(Unit::Hz);
    for text in ["2.5k", "2.5 kHz", "2.5KHZ", "2500 Hz", "2500"] {
        assert_eq!(hz.parse(text), Some(2500.0), "{text:?}");
    }
}

#[test]
fn a_unit_that_does_not_fit_is_refused() {
    assert_eq!(param(Unit::Hz).parse("5 ms"), None);
    assert_eq!(param(Unit::Db).parse("3 Hz"), None);
    assert_eq!(param(Unit::Ms).parse("2 dB"), None);
    // A unit is read whole, once: nothing may follow it.
    assert_eq!(param(Unit::Ratio).parse("4:1:1"), None);
    assert_eq!(["4:1", "4 :1", "4.0 : 1"].map(|text| param(Unit::Ratio).parse(text)), [Some(4.0); 3]);
    assert_eq!(param(Unit::Db).parse("-6 dB dB"), None);
    assert_eq!(param(Unit::Hz).parse("2.5kk"), None);
}

#[test]
fn seconds_and_milliseconds_read_each_other() {
    assert_eq!(param(Unit::Ms).parse("0.12 s"), Some(120.0));
    let s = param(Unit::Seconds);
    assert!((s.parse("250 ms").unwrap_or(f32::NAN) - 0.25).abs() < 1e-6);
}

#[test]
fn minus_infinity_is_the_bottom_of_a_decibel_range() {
    let db = param(Unit::Db);
    let read = db.parse("-inf").unwrap_or(f32::NAN);
    assert!(db.clamp(read) <= db.min, "-inf read {read}");
    assert_eq!(db.parse("-6 dB"), Some(-6.0));
    assert_eq!(db.parse(" -6 "), Some(-6.0));
}

#[test]
fn text_that_is_no_number_is_refused() {
    for unit in [Unit::Db, Unit::Hz, Unit::Ms, Unit::Percent, Unit::Ratio] {
        let p = param(unit);
        for text in ["", " ", "loud", "dB", "--6", "1e999", "NaN", "inf", "k"] {
            assert_eq!(p.parse(text), None, "{unit:?} read {text:?}");
        }
    }
}
