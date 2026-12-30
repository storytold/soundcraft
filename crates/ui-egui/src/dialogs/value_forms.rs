//! The one-value dialogs: Repeat, Shift, Transpose and Quantize strength (`Dialog::Number`), Tempo Change, Fades and
//! Elastic Properties, drawn by craft-ui's shared parameter dialog (`ParamDialog`). The dialog's values stay in
//! [`Dialog`]; each pass shows them as the form's fields and writes the edits back, so automation, the tests and the
//! rest of `dialogs` read them as before.

use super::Dialog;
use craft_ui::contract::Bind;
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue, Param, ParamDialog, ParamKind, RadioLayout};
use serde_json::{Value, json};

/// Whether `d` is drawn here rather than in `dialogs::show`'s own window.
pub(super) fn handles(d: &Dialog) -> bool {
    matches!(
        d,
        Dialog::Number { .. }
            | Dialog::TempoChange { .. }
            | Dialog::KeyChange { .. }
            | Dialog::RenumberBars { .. }
            | Dialog::Fades { .. }
            | Dialog::Elastic { .. }
    )
}

/// What one pass of a form came to.
pub(super) enum Outcome {
    /// Still open.
    Open,
    /// Closed by Cancel, Escape or the close box.
    Cancelled,
    /// Closed by OK, with the command to run.
    Accepted(String, Value),
}

/// The command a form answers for: the key of its shared dialog.
fn command(d: &Dialog) -> &str {
    match d {
        Dialog::Number { cmd, .. } => cmd,
        Dialog::TempoChange { .. } => "event.tempo",
        Dialog::KeyChange { .. } => "event.add_key_change",
        Dialog::RenumberBars { .. } => "event.renumber_bars",
        Dialog::Elastic { .. } => "clip.elastic_properties",
        _ => "edit.fades_create",
    }
}

/// "B♭ minor" for `Bb` and minor, in the interface language.
pub(crate) fn key_name(tonic: &str, minor: bool) -> String {
    use crate::localization::text;
    let sign = tonic.get(1..).unwrap_or_default().replace('#', "♯").replace('b', "♭");
    format!("{}{sign} {}", text(tonic.get(..1).unwrap_or("C")), text(if minor { "minor" } else { "major" }))
}

/// The form's rows. Labels and units are English keys, shown in the interface language.
fn params(d: &Dialog, reader: &craft_behavior::Reader) -> Vec<Param> {
    let text = |s: &str| crate::localization::text(s).to_owned();
    // A typed `+3` is the number 3, as in SoundCraft's own fields, not 3 added to the shown value.
    let absolute = |decimals: usize| craft_behavior::NumberCodec::new(reader.clone().leading_plus_absolute(true), decimals);
    match d {
        Dialog::Number { cmd, key, value, suffix, .. } => {
            // A command that takes only whole numbers (Repeat's count) gets a whole field in its range. It commits
            // a typed fraction rounded, so the count it shows is the count OK runs.
            if let Some((low, high)) = super::whole_count(cmd) {
                let kind = ParamKind::number(Some(low), Some(high), *value, 1.0, 0);
                return vec![Param::new("value", text("Value"), kind).codec(absolute(0)).unit_label(text(suffix)).whole_only()];
            }
            // Whole counts step by one; a shift in seconds by a tenth.
            let step = if key == "by_seconds" { 0.1 } else { 1.0 };
            vec![Param::new("value", text("Value"), ParamKind::number(None, None, *value, step, 3)).codec(absolute(3)).unit_label(text(suffix))]
        }
        // The engine's tempo limits (time crate `valid_bpm`).
        Dialog::TempoChange { bpm, .. } => {
            vec![
                Param::new("bpm", text("Tempo (BPM)"), ParamKind::number(Some(5.0), Some(1000.0), *bpm, 0.1, 2))
                    .codec(absolute(2))
                    .unit_label(text("bpm")),
            ]
        }
        Dialog::KeyChange { key, .. } => {
            let names = |minor: bool| soundcraft_engine::score::KEY_NAMES.iter().map(move |(a, b)| (if minor { *b } else { *a }, minor));
            let options = names(false).chain(names(true));
            let options = options.map(|(tonic, minor)| (format!("{tonic} {}", if minor { "minor" } else { "major" }), key_name(tonic, minor).into()));
            vec![Param::new("key", text("Key"), ParamKind::choice(options.collect(), Some(key.clone())))]
        }
        Dialog::RenumberBars { bar, to } => {
            let (low, high) = soundcraft_engine::cmd::BAR_NUMBERS.into_inner();
            // The bar's number now can be any the session gave it.
            let row = |id: &'static str, name: &str, value: i64, (low, high): (i64, i64)| {
                Param::new(id, text(name), ParamKind::number(Some(low as f64), Some(high as f64), value as f64, 1.0, 0))
                    .codec(absolute(0))
                    .whole_only()
            };
            vec![
                row("bar", "Bar number now", *bar, (low.min(*bar), (high * 100).max(*bar))),
                row("to", "New number", *to, (low, high)),
                Param::content_line("follow", text("The other bars follow. Nothing moves in the session: only the numbers change.")),
            ]
        }
        Dialog::Fades { shape } => {
            let options = soundcraft_model::FadeShape::ALL.iter().map(|s| (s.label().to_lowercase(), text(s.label()).into())).collect();
            vec![Param::new("shape", text("Shape"), ParamKind::radio(options, Some(shape.clone())))]
        }
        // The range `clip.elastic_properties` keeps its ratio in, with the decimals a frame rate change needs (25/24).
        Dialog::Elastic { ratio, opened, .. } => {
            let kind = ParamKind::number(Some(0.05), Some(20.0), ratio.unwrap_or(1.0), 0.01, 6);
            let mut rows = vec![
                Param::new("ratio", text("Stretch ratio"), kind).codec(absolute(6)),
                Param::content_line("direction", text("A larger ratio is longer and slower: 2 takes twice as long, 0.5 half as long.")),
            ];
            if opened.is_none() {
                rows.push(Param::content_line("differ", text("The selected clips have different ratios. They keep them unless you enter one.")));
            }
            rows
        }
        _ => Vec::new(),
    }
}

/// The dialog's values as the form's fields.
fn fields(d: &Dialog) -> DialogFields {
    match d {
        Dialog::Number { value, .. } => DialogFields::from_pairs([("value", FieldValue::Number(*value))]),
        Dialog::TempoChange { bpm, .. } => DialogFields::from_pairs([("bpm", FieldValue::Number(*bpm))]),
        Dialog::KeyChange { key, .. } => DialogFields::from_pairs([("key", FieldValue::Text(key.clone()))]),
        Dialog::RenumberBars { bar, to } => {
            DialogFields::from_pairs([("bar", FieldValue::Number(*bar as f64)), ("to", FieldValue::Number(*to as f64))])
        }
        Dialog::Fades { shape } => DialogFields::from_pairs([("shape", FieldValue::Text(shape.clone()))]),
        Dialog::Elastic { ratio: Some(ratio), .. } => DialogFields::from_pairs([("ratio", FieldValue::Number(*ratio))]),
        // Clips that differ: the field is blank until a ratio is typed.
        Dialog::Elastic { ratio: None, .. } => {
            let mut fields = DialogFields::new();
            fields.set_mixed("ratio");
            fields
        }
        _ => DialogFields::new(),
    }
}

/// Writes the form's edited `fields` back into `d`.
fn store(d: &mut Dialog, fields: &DialogFields) {
    match d {
        Dialog::Number { value, .. } => *value = fields.number("value").unwrap_or(*value),
        Dialog::TempoChange { bpm, .. } => *bpm = fields.number("bpm").unwrap_or(*bpm),
        Dialog::KeyChange { key, .. } => {
            if let Some(k) = fields.text("key") {
                *key = k.to_owned();
            }
        }
        Dialog::RenumberBars { bar, to } => {
            *bar = fields.number("bar").map_or(*bar, |n| n.round() as i64);
            *to = fields.number("to").map_or(*to, |n| n.round() as i64);
        }
        Dialog::Fades { shape } => {
            if let Some(s) = fields.text("shape") {
                *shape = s.to_owned();
            }
        }
        Dialog::Elastic { ratio, .. } => *ratio = fields.number("ratio"),
        _ => {}
    }
}

/// Why the command turned down the value `d` shows, by the key of its row. OK waits until that value is edited.
fn refusals(d: &Dialog) -> Vec<(String, craft_ui::runtime::env::Label)> {
    match d {
        Dialog::Elastic { ratio: Some(ratio), refused: Some((at, why)), .. } if ratio == at => vec![("ratio".into(), why.clone().into())],
        _ => Vec::new(),
    }
}

/// The command OK runs with the values `d` holds, as the dialog ran it before it was a shared form. None when there is
/// nothing to run.
fn action(d: &Dialog) -> Option<(String, Value)> {
    match d {
        Dialog::Number { cmd, key, value, .. } => Some((cmd.clone(), super::number_params(cmd, key, *value))),
        Dialog::TempoChange { at, bpm } => Some(super::tempo_change_action(*at, *bpm)),
        Dialog::KeyChange { at, key } => Some(("event.add_key_change".into(), json!({"at": at, "key": key}))),
        Dialog::RenumberBars { bar, to } => Some(("event.renumber_bars".into(), json!({"bar": bar, "to": to}))),
        Dialog::Fades { shape } => Some(("edit.fades_create".into(), json!({"shape": shape}))),
        // The ratio it opened with, also typed again as the field shows it (six decimals), runs nothing: a warped clip
        // isn't rendered again, and clips that differ stay so.
        Dialog::Elastic { clips, ratio: Some(ratio), opened, .. } if opened.is_none_or(|was| (was - ratio).abs() >= 5e-7) => {
            Some(("clip.elastic_properties".into(), json!({"clips": clips, "ratio": ratio})))
        }
        _ => None,
    }
}

/// Shows `d`, titled `title`, for one pass.
pub(super) fn show(ui: &mut egui::Ui, d: &mut Dialog, title: &str) -> Outcome {
    let reader = craft_ui::runtime::env::Env::of(ui).units().reader(None);
    let params = params(d, &reader);
    let mut values = fields(d);
    let mut open = true;
    let out = ParamDialog::command(command(d).to_owned(), crate::localization::text(title).to_owned(), params)
        .values(Bind::bound(&mut values))
        .opened(Bind::bound(&mut open))
        .radios(RadioLayout::Column)
        .field_refusals(refusals(d))
        // SoundCraft's own words, so the footer follows its interface language rather than craft-ui's catalog.
        .ok_label(crate::localization::text("OK").to_owned().into())
        .cancel_label(crate::localization::text("Cancel").to_owned().into())
        // Alt does not turn Cancel into Reset: SoundCraft's dialogs never had it, and Alt-click must still cancel.
        .alt_resets(false)
        .show(ui);
    store(d, &values);
    if let Some(result) = out.result {
        store(d, &result.fields);
        return action(d).map_or(Outcome::Cancelled, |(cmd, params)| Outcome::Accepted(cmd, params));
    }
    if !open || out.closed.is_some() { Outcome::Cancelled } else { Outcome::Open }
}

/// Hides `dialogs::show`'s own window while a shared form stands in for it.
pub(super) trait HiddenWhen<'a> {
    /// The window, or none at all while `hide`: `hidden` is the closed state egui reads, false.
    fn hidden_when(self, hide: bool, hidden: &'a mut bool) -> Self;
}

impl<'a> HiddenWhen<'a> for egui::Window<'a> {
    fn hidden_when(self, hide: bool, hidden: &'a mut bool) -> Self {
        if hide {
            *hidden = false;
            self.open(hidden)
        } else {
            self
        }
    }
}
