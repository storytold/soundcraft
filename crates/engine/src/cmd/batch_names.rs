//! The naming stages batch renames share: Replace, Trim, Add, then Numbering, all bounded.

use serde::Deserialize;
use serde_json::Value;

const MAX_TEXT_BYTES: usize = 256;
pub(super) const MAX_WORK_BYTES: usize = 1024;

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Replace {
    clear: bool,
    find: String,
    with: String,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Trim {
    beginning: u64,
    end: u64,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Add {
    prefix: String,
    suffix: String,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Position {
    #[default]
    Beginning,
    End,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Numbering {
    position: Position,
    start: u64,
    increment: u64,
    places: usize,
    separator: String,
}

impl Default for Numbering {
    fn default() -> Self {
        Self { position: Position::Beginning, start: 1, increment: 1, places: 1, separator: String::new() }
    }
}

/// The stages a batch asks for, checked.
pub(super) struct Stages {
    replace: Option<Replace>,
    trim: Option<Trim>,
    add: Option<Add>,
    numbering: Option<Numbering>,
}

impl Stages {
    pub(super) fn new(
        replace: Option<Replace>,
        trim: Option<Trim>,
        add: Option<Add>,
        numbering: Option<Numbering>,
    ) -> std::result::Result<Self, String> {
        let stages = Self { replace, trim, add, numbering };
        validate(&stages)?;
        Ok(stages)
    }

    /// The name `old` gets as number `index` of the batch, and what is wrong with it, if anything.
    pub(super) fn name(&self, old: &str, index: usize, max_chars: usize) -> std::result::Result<(String, Option<String>), String> {
        let name = transform(old, index, self)?;
        let error = if name.is_empty() {
            Some("name must not be empty".into())
        } else if name.chars().count() > max_chars {
            Some(format!("name exceeds {max_chars} Unicode scalars; shorten it before applying"))
        } else {
            None
        };
        Ok((name, error))
    }
}

/// The parameters are an object, or null for none. Derived deserializers also take a positional array, whose items would
/// pass by the size checks made on the named fields.
pub(super) fn check_object(p: &Value) -> std::result::Result<(), String> {
    if p.is_object() || p.is_null() { Ok(()) } else { Err("parameters must be an object".into()) }
}

/// Bounds the stage texts in raw parameters, before they are deserialized.
pub(super) fn check_text_sizes(p: &Value) -> std::result::Result<(), String> {
    for (stage, keys) in [("replace", &["find", "with"][..]), ("add", &["prefix", "suffix"][..]), ("numbering", &["separator"][..])] {
        for key in keys {
            if let Some(text) = p.get(stage).and_then(|v| v.get(*key)).and_then(Value::as_str) {
                text_bound(text)?;
            }
        }
    }
    Ok(())
}

fn validate(p: &Stages) -> std::result::Result<(), String> {
    if let Some(r) = &p.replace {
        text_bound(&r.find)?;
        text_bound(&r.with)?;
        if !r.clear && r.find.is_empty() {
            return Err("Replace needs nonempty Find text or Clear Existing Name".into());
        }
    }
    if let Some(t) = &p.trim
        && (t.beginning > MAX_WORK_BYTES as u64 || t.end > MAX_WORK_BYTES as u64)
    {
        return Err("trim counts must be integers from 0 to 1024".into());
    }
    if let Some(a) = &p.add {
        text_bound(&a.prefix)?;
        text_bound(&a.suffix)?;
    }
    if let Some(n) = &p.numbering {
        if !(1..=20).contains(&n.places) {
            return Err("numbering places must be an integer from 1 to 20".into());
        }
        if n.separator.len() > 4 || n.separator.chars().count() > 1 {
            return Err("numbering separator must be empty or one Unicode scalar".into());
        }
    }
    Ok(())
}

fn text_bound(text: &str) -> std::result::Result<(), String> {
    if text.len() > MAX_TEXT_BYTES { Err("Find, replacement, prefix and suffix text are limited to 256 UTF-8 bytes each".into()) } else { Ok(()) }
}

fn append(out: &mut String, text: &str) -> std::result::Result<(), String> {
    if out.len().saturating_add(text.len()) > MAX_WORK_BYTES {
        return Err("intermediate names are limited to 1024 UTF-8 bytes".into());
    }
    out.push_str(text);
    Ok(())
}

fn transform(old: &str, index: usize, p: &Stages) -> std::result::Result<String, String> {
    if old.len() > MAX_WORK_BYTES {
        return Err("existing name exceeds the 1024-byte working limit".into());
    }
    let mut name = old.to_string();
    if let Some(r) = &p.replace {
        if r.clear {
            name.clear();
        } else {
            let mut out = String::new();
            let mut rest = name.as_str();
            while let Some(at) = rest.find(&r.find) {
                append(&mut out, rest.get(..at).unwrap_or_default())?;
                append(&mut out, &r.with)?;
                rest = rest.get(at.saturating_add(r.find.len())..).unwrap_or_default();
            }
            append(&mut out, rest)?;
            name = out;
        }
    }
    if let Some(t) = &p.trim {
        let chars = name.chars().count();
        let begin = usize::try_from(t.beginning).map_err(|_| "trim count is too large")?.min(chars);
        let end = usize::try_from(t.end).map_err(|_| "trim count is too large")?;
        name = name.chars().skip(begin).take(chars.saturating_sub(begin).saturating_sub(end)).collect();
    }
    if let Some(a) = &p.add {
        let mut out = String::new();
        append(&mut out, &a.prefix)?;
        append(&mut out, &name)?;
        append(&mut out, &a.suffix)?;
        name = out;
    }
    if let Some(n) = &p.numbering {
        let index = u64::try_from(index).map_err(|_| "too many numbering steps")?;
        let value = n.increment.checked_mul(index).and_then(|v| n.start.checked_add(v)).ok_or("numbering exceeds u64")?;
        let digits = format!("{value:0width$}", width = n.places);
        let mut out = String::new();
        let separator = if name.is_empty() { "" } else { &n.separator };
        match n.position {
            Position::Beginning => {
                append(&mut out, &digits)?;
                append(&mut out, separator)?;
                append(&mut out, &name)?;
            }
            Position::End => {
                append(&mut out, &name)?;
                append(&mut out, separator)?;
                append(&mut out, &digits)?;
            }
        }
        name = out;
    }
    Ok(name.trim().to_string())
}
