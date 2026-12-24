//! Setup's one-value forms: Current Timecode Position, Current Feet+Frames Position and Video Sync Offset, as craft-ui's
//! shared parameter dialog on the app's dialog host, opened and answered by [`setup_forms`](super::setup_forms). This
//! module holds their row, value and command.

use super::Dialog;
use craft_behavior::{NumberCodec, Reader};
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue, Param, ParamKind};
use serde_json::{Value, json};
use soundcraft_model::Session;
use soundcraft_time::{TimeFormat, Timecode};

/// What tells the forms apart: the command OK runs, the dialog's title, and its row's key (the command's parameter) and
/// label.
#[derive(Debug)]
struct Form {
    command: &'static str,
    title: &'static str,
    key: &'static str,
    label: &'static str,
}

static FORMS: [Form; 3] = [
    Form { command: "setup.current_timecode", title: "Current Timecode Position", key: "timecode", label: "Timecode" },
    Form { command: "setup.current_feet_frames", title: "Current Feet+Frames Position", key: "feet_frames", label: "Feet+Frames" },
    // The label says which way the offset goes: a positive one shows the picture later.
    Form { command: "setup.video_sync_offset", title: "Video Sync Offset", key: "frames", label: "Delay picture by" },
];

/// The most frames `setup.video_sync_offset` moves the picture, either way.
const MAX_OFFSET: f64 = 10_000.0;

/// The decimals the offset's field shows.
const OFFSET_DECIMALS: u8 = 3;

/// An open form and its value.
#[derive(Debug, Clone)]
pub struct PositionForm {
    form: &'static Form,
    value: FieldValue,
    /// The value it opened with.
    opened: FieldValue,
    /// The document it opened for.
    document_epoch: u64,
    /// What the status line says about a value the command refused.
    refusal: Option<String>,
}

/// The form for command `id`, filled in from `s`, the document of `document_epoch`: the reading at the insertion point, or
/// the stored offset in frames. None when `id` has no form here.
pub(super) fn open(s: &Session, id: &str, document_epoch: u64) -> Option<Dialog> {
    let form = FORMS.iter().find(|f| f.command == id)?;
    // The insertion point as the commands take it.
    let at = s.edit.selection.start.max(0);
    let value = match form.key {
        "timecode" => FieldValue::Text(s.format_position(at, TimeFormat::Timecode)),
        "feet_frames" => FieldValue::Text(s.format_position(at, TimeFormat::FeetFrames)),
        _ => {
            // As the field shows it, so typing the shown number again is no change.
            let shown = 10_f64.powi(OFFSET_DECIMALS.into());
            let frames = s.edit.value("video.sync_offset", 0.0) / s.frame_rate.samples_per_frame(s.sample_rate);
            FieldValue::Number((frames * shown).round() / shown)
        }
    };
    Some(Dialog::Position(PositionForm { form, opened: value.clone(), value, document_epoch, refusal: None }))
}

/// The timecode `text` names, None when it names none. Zero with a minus is zero.
fn timecode(text: &str) -> Option<Timecode> {
    let t = Timecode::parse(text).ok()?;
    Some(Timecode { negative: t.negative && [t.hours, t.minutes, t.seconds, t.frames] != [0; 4], ..t })
}

impl PositionForm {
    /// The command OK runs: the key of its shared dialog.
    pub(super) fn command(&self) -> &'static str {
        self.form.command
    }

    /// The dialog's name for automation: the command's, without its menu.
    pub(super) fn name(&self) -> &'static str {
        self.form.command.trim_start_matches("setup.")
    }

    pub(super) fn title(&self) -> &'static str {
        self.form.title
    }

    /// The document it opened for and the value it opened with, so the form opened again for another session or reading is
    /// a new one, without the old one's text.
    pub(super) fn instance(&self) -> (u64, String) {
        (self.document_epoch, format!("{:?}", self.opened))
    }

    /// The form's row. A reading takes the focus with its text selected, so typing replaces it.
    pub(super) fn params(&self) -> Vec<Param> {
        let text = |s: &str| crate::localization::text(s).to_owned();
        let (key, label) = (self.form.key, text(self.form.label));
        vec![match &self.value {
            FieldValue::Text(reading) => Param::new(key, label, ParamKind::text(reading.clone())).mono().select_on_focus(),
            value => {
                let frames = if let FieldValue::Number(n) = value { *n } else { 0.0 };
                // A typed `+2` is the offset 2, not 2 added to the shown one.
                let codec = NumberCodec::new(Reader::new(), OFFSET_DECIMALS.into()).leading_plus_absolute(true);
                let kind = ParamKind::number(Some(-MAX_OFFSET), Some(MAX_OFFSET), frames, 1.0, OFFSET_DECIMALS.into());
                Param::new(key, label, kind).codec(codec).unit_label(text("frames"))
            }
        }]
    }

    /// The value as the form's field.
    pub(super) fn fields(&self) -> DialogFields {
        DialogFields::from_pairs([(self.form.key, self.value.clone())])
    }

    /// Takes the form's edited `fields`. A number set by a client of the dialog host may arrive as a whole one.
    pub(super) fn store(&mut self, fields: &DialogFields) {
        let key = self.form.key;
        match &mut self.value {
            FieldValue::Number(frames) => *frames = fields.number(key).unwrap_or(*frames),
            value => {
                if let Some(edited) = fields.get(key) {
                    value.clone_from(edited);
                }
            }
        }
    }

    /// Keeps what the status line says about the value the command just refused.
    pub(super) fn refused(&mut self, status: &str) {
        self.refusal = Some(status.to_owned());
    }

    /// Takes over the refusal of `open`, the same form, which stays as it is when opened again.
    pub(super) fn keep_refusal(&mut self, open: &Self) {
        self.refusal.clone_from(&open.refusal);
    }

    /// Clears the refusal off the status line as the form closes, unless something else is there by now.
    pub(super) fn clear_refusal(&self, status: &mut String) {
        if self.refusal.as_ref() == Some(status) {
            status.clear();
        }
    }

    /// Whether the value is still the one the form opened with. A timecode is, in any spelling its command takes
    /// (`1.00.00.00` for 01:00:00:00); digits alone are for the command to refuse.
    fn unchanged(&self) -> bool {
        match (&self.value, &self.opened) {
            (FieldValue::Text(typed), FieldValue::Text(shown)) if self.form.key == "timecode" && typed.contains([':', ';', '.']) => {
                timecode(typed) == timecode(shown)
            }
            (value, opened) => value == opened,
        }
    }

    /// The command OK runs, or None when the value is unchanged. A reading names a whole frame, so sending it back would
    /// move a session start that lies between two.
    pub(super) fn action(&self) -> Option<(String, Value)> {
        let key = self.form.key;
        (!self.unchanged()).then(|| (self.form.command.into(), json!({key: self.value})))
    }
}
