//! The setup forms: Session Setup (`Dialog::Session`), Score Setup and New Session, as craft-ui's shared parameter
//! dialog on the app's dialog host ([`SoundApp::framework_dialogs`]), so the host's clients see and set their fields
//! (`json_fields`, `set_json_field`). The dialog's values stay in [`Dialog`]: each pass copies the host's fields back
//! into it, so automation, the tests and the rest of `dialogs` read them as before.

use super::Dialog;
use super::value_forms::Outcome;
use crate::SoundApp;
use craft_ui::contract::Bind;
use craft_ui::dialog::{DialogId, DialogResult};
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use serde_json::{Value, json};

/// The setup form open on the dialog host, by its host id.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hosted(DialogId);

/// Whether `d` is shown here rather than in `dialogs::show`'s own window.
pub(super) fn handles(d: &Dialog) -> bool {
    matches!(d, Dialog::Session { .. } | Dialog::ScoreSetup { .. } | Dialog::NewSession { .. })
}

/// The command a form answers for: the key of its shared dialog.
fn command(d: &Dialog) -> &'static str {
    match d {
        Dialog::Session { .. } => "setup.session",
        Dialog::ScoreSetup { .. } => "file.score_setup",
        _ => "session.new",
    }
}

/// The OK button's word: New Session makes something, the others apply.
fn ok_word(d: &Dialog) -> &'static str {
    if matches!(d, Dialog::NewSession { .. }) { "Create" } else { "OK" }
}

/// The form's rows. Labels and option names are English keys, shown in the interface language.
fn params(d: &Dialog) -> Vec<Param> {
    let text = |s: &str| crate::localization::text(s).to_owned();
    match d {
        Dialog::Session { frame_rate, bit_depth } => {
            let rates = soundcraft_time::FrameRate::ALL.iter().map(|r| (r.label().to_owned(), text(r.label()).into())).collect();
            let depths = ["16", "24", "32f"].iter().map(|b| ((*b).to_owned(), text(b).into())).collect();
            vec![
                Param::new("frame_rate", text("Timecode Rate"), ParamKind::choice(rates, Some(frame_rate.clone()))),
                Param::new("bit_depth", text("Bit Depth"), ParamKind::choice(depths, Some(bit_depth.clone()))),
            ]
        }
        Dialog::ScoreSetup { title, composer, bars_per_system, show_track_names } => vec![
            Param::new("title", text("Title"), ParamKind::text(title.clone())),
            Param::new("composer", text("Composer"), ParamKind::text(composer.clone())),
            Param::new("bars_per_system", text("Bars per system"), ParamKind::int(Some(1), Some(16), i64::from(*bars_per_system))),
            Param::new("show_track_names", text("Show track names"), ParamKind::bool(*show_track_names)),
        ],
        Dialog::NewSession { name, sample_rate, demo } => {
            let rates = soundcraft_time::SampleRate::COMMON.iter().map(|r| (r.to_string(), format!("{r} Hz").into())).collect();
            vec![
                Param::new("name", text("Name"), ParamKind::text(name.clone())),
                Param::new("sample_rate", text("Sample Rate"), ParamKind::choice(rates, Some(sample_rate.to_string()))),
                Param::new("demo", text("Start from the demo session"), ParamKind::bool(*demo)),
            ]
        }
        _ => Vec::new(),
    }
}

/// The dialog's values as the form's fields.
fn fields(d: &Dialog) -> DialogFields {
    match d {
        Dialog::Session { frame_rate, bit_depth } => {
            DialogFields::from_pairs([("frame_rate", FieldValue::Text(frame_rate.clone())), ("bit_depth", FieldValue::Text(bit_depth.clone()))])
        }
        Dialog::ScoreSetup { title, composer, bars_per_system, show_track_names } => DialogFields::from_pairs([
            ("title", FieldValue::Text(title.clone())),
            ("composer", FieldValue::Text(composer.clone())),
            ("bars_per_system", FieldValue::Int(i64::from(*bars_per_system))),
            ("show_track_names", FieldValue::Bool(*show_track_names)),
        ]),
        Dialog::NewSession { name, sample_rate, demo } => DialogFields::from_pairs([
            ("name", FieldValue::Text(name.clone())),
            ("sample_rate", FieldValue::Text(sample_rate.to_string())),
            ("demo", FieldValue::Bool(*demo)),
        ]),
        _ => DialogFields::new(),
    }
}

/// Copies the text field `key` of `fields` into `into`, when the form has it.
fn store_text(into: &mut String, fields: &DialogFields, key: &str) {
    if let Some(s) = fields.text(key) {
        s.clone_into(into);
    }
}

/// Writes the form's edited `fields` back into `d`.
fn store(d: &mut Dialog, fields: &DialogFields) {
    match d {
        Dialog::Session { frame_rate, bit_depth } => {
            store_text(frame_rate, fields, "frame_rate");
            store_text(bit_depth, fields, "bit_depth");
        }
        Dialog::ScoreSetup { title, composer, bars_per_system, show_track_names } => {
            store_text(title, fields, "title");
            store_text(composer, fields, "composer");
            // The row keeps the count in 1..=16; anything else leaves the old count.
            if let Some(n) = fields.int("bars_per_system").and_then(|n| u32::try_from(n).ok()) {
                *bars_per_system = n;
            }
            *show_track_names = fields.bool("show_track_names").unwrap_or(*show_track_names);
        }
        Dialog::NewSession { name, sample_rate, demo } => {
            store_text(name, fields, "name");
            if let Some(r) = fields.text("sample_rate").and_then(|r| r.parse().ok()) {
                *sample_rate = r;
            }
            *demo = fields.bool("demo").unwrap_or(*demo);
        }
        _ => {}
    }
}

/// The command OK runs with the values `d` holds, as the dialog ran it before it was a shared form.
fn action(d: &Dialog) -> Option<(String, Value)> {
    match d {
        Dialog::Session { frame_rate, bit_depth } => Some(("setup.session".into(), json!({"frame_rate": frame_rate, "bit_depth": bit_depth}))),
        Dialog::ScoreSetup { title, composer, bars_per_system, show_track_names } => Some((
            "file.score_setup".into(),
            json!({"title": title, "composer": composer, "bars_per_system": bars_per_system, "show_track_names": show_track_names}),
        )),
        Dialog::NewSession { name, sample_rate, demo } => {
            Some(("session.new".into(), json!({"name": name, "sample_rate": sample_rate, "template": if *demo { "demo" } else { "blank" }})))
        }
        _ => None,
    }
}

/// The hosted form for `d`, titled `title`.
fn hosted(ctx: &egui::Context, d: &Dialog, title: &str) -> HostedParamDialog {
    let key = command(d);
    let title = crate::localization::text(title).to_owned();
    let params = params(d);
    // SoundCraft's own words, so the footer follows its interface language rather than craft-ui's catalog.
    let ok = crate::localization::text(ok_word(d)).to_owned();
    let cancel = crate::localization::text("Cancel").to_owned();
    HostedParamDialog::command(ctx, key, fields(d), move |values| {
        ParamDialog::command(key.to_owned(), title.clone(), params.clone())
            .values(Bind::bound(values))
            .ok_label(ok.clone().into())
            .cancel_label(cancel.clone().into())
            // Alt does not turn Cancel into Reset: SoundCraft's dialogs never had it, and Alt-click must still cancel.
            .alt_resets(false)
            // Tab and the pane keys may leave the form, as they left SoundCraft's own window: no focus trap.
            .shaped(|dialog| {
                dialog.overlay(|overlay| {
                    let focus = overlay.focus.trap(false);
                    overlay.focus(focus)
                })
            })
    })
    // No modal layer: as before, the session behind stays live while a setup form is open, so a click on the timeline
    // still acts (and may open another dialog in this one's place). The host holds the form's values until OK, so one
    // Escape cancels it even from a text field.
    .modeless()
}

/// One pass of the setup form `d`, titled `title`: opens it on the host on its `first_frame`, copies the host's fields
/// into `d`, and reports OK or Cancel once the host has them.
pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context, d: &mut Dialog, title: &str, first_frame: bool) -> Outcome {
    let Some(Hosted(id)) = app.dialogs.hosted.filter(|_| !first_frame) else {
        // A form set in place of another (or of itself) opens afresh with the values `d` holds.
        if let Some(Hosted(old)) = app.dialogs.hosted.take() {
            app.framework_dialogs.close_by_id(old);
        }
        app.dialogs.hosted = Some(Hosted(app.framework_dialogs.open(hosted(ctx, d, title))));
        return Outcome::Open;
    };
    // The host keeps a finished form's answer, off its stack, until it is taken.
    match app.framework_dialogs.take_by_id::<HostedParamDialog>(id) {
        Some(DialogResult::Ok(result)) => {
            app.dialogs.hosted = None;
            store(d, &result.fields);
            action(d).map_or(Outcome::Cancelled, |(cmd, params)| Outcome::Accepted(cmd, params))
        }
        Some(_) => {
            app.dialogs.hosted = None;
            Outcome::Cancelled
        }
        None => match app.framework_dialogs.get_by_id::<HostedParamDialog>(id) {
            Some(form) => {
                store(d, form.fields());
                Outcome::Open
            }
            // A host client closed it without an answer.
            None => {
                app.dialogs.hosted = None;
                Outcome::Cancelled
            }
        },
    }
}

/// Closes the hosted setup form once the open dialog is no longer a setup form: it closed, or another took its place.
pub(super) fn close_stale(app: &mut SoundApp) {
    if app.dialogs.open.as_ref().is_some_and(handles) {
        return;
    }
    if let Some(Hosted(id)) = app.dialogs.hosted.take() {
        app.framework_dialogs.close_by_id(id);
    }
}
