//! The setup forms: Session Setup (`Dialog::Session`), Score Setup and New Session, as craft-ui's shared parameter
//! dialog on the app's dialog host ([`SoundApp::framework_dialogs`]), so the host's clients see and set their fields
//! (`json_fields`, `set_json_field`). The dialog's values stay in [`Dialog`]: each pass copies the host's fields back
//! into it, so automation, the tests and the rest of `dialogs` read them as before.

use super::Dialog;
use super::value_forms::Outcome;
use crate::SoundApp;
use crate::theme::Tokens;
use craft_ui::contract::Bind;
use craft_ui::dialog::{DialogId, DialogResult};
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft_ui::runtime::requests::PathKind;
use serde_json::{Value, json};
use soundcraft_model::SESSION_EXTENSION;

/// The setup form open on the dialog host: its host id and its command, the key it was opened with.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hosted(DialogId, &'static str);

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

/// The form's rows. Labels and option names are English keys, shown in the interface language. `can_pick`: the app
/// has a file picker for Browse.
fn params(d: &Dialog, can_pick: bool) -> Vec<Param> {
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
        Dialog::NewSession { name, sample_rate, demo, template } => {
            let rates = soundcraft_time::SampleRate::COMMON.iter().map(|r| (r.to_string(), format!("{r} Hz").into())).collect();
            // A template keeps its own rate and content: the rate and the demo apply to a blank or demo session.
            vec![
                Param::new("name", text("Name"), ParamKind::text(name.clone())),
                Param::new("template", text("Template"), ParamKind::text(template.clone()))
                    .browse(PathKind::open_file(&[SESSION_EXTENSION]))
                    .browse_enabled(can_pick)
                    .hint(text("None (blank session)")),
                Param::new("sample_rate", text("Sample Rate"), ParamKind::choice(rates, Some(sample_rate.to_string()))).enabled_when(TEMPLATE, ""),
                Param::new("demo", text("Start from the demo session"), ParamKind::bool(*demo)).enabled_when(TEMPLATE, ""),
                new_session_status_row(),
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
        Dialog::NewSession { name, sample_rate, demo, template } => DialogFields::from_pairs([
            ("name", FieldValue::Text(name.clone())),
            (TEMPLATE, FieldValue::Text(template.clone())),
            ("sample_rate", FieldValue::Text(sample_rate.to_string())),
            ("demo", FieldValue::Bool(*demo)),
            (ERROR, FieldValue::Text(String::new())),
            (ERROR_FOR, FieldValue::Text(String::new())),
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
        Dialog::NewSession { name, sample_rate, demo, template } => {
            store_text(name, fields, "name");
            store_text(template, fields, TEMPLATE);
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
        Dialog::NewSession { name, template, .. } if !template.trim().is_empty() => {
            Some(("session.new".into(), json!({"name": name, "template": template.trim()})))
        }
        Dialog::NewSession { name, sample_rate, demo, .. } => {
            Some(("session.new".into(), json!({"name": name, "sample_rate": sample_rate, "template": if *demo { "demo" } else { "blank" }})))
        }
        _ => None,
    }
}

/// The hosted form for `d`, titled `title`. New Session holds its Create (`held_ok`) until `session.new` has run, so a
/// template that can't be used leaves the form open with what was typed ([`held_create`]).
fn hosted(ctx: &egui::Context, d: &Dialog, title: &str, can_pick: bool) -> HostedParamDialog {
    let key = command(d);
    let title = crate::localization::text(title).to_owned();
    let params = params(d, can_pick);
    // SoundCraft's own words, so the footer follows its interface language rather than craft-ui's catalog.
    let ok = crate::localization::text(ok_word(d)).to_owned();
    let cancel = crate::localization::text("Cancel").to_owned();
    // Modal on purpose: craft-ui holds a key over (its repeats answer nothing) only when a modal layer opens, so a
    // modeless form would let the repeats of a held Enter that opened it press its OK. The host holds the form's values
    // until OK, so one Escape cancels it even from a text field.
    let form = HostedParamDialog::command(ctx, key, fields(d), move |values| {
        ParamDialog::command(key.to_owned(), title.clone(), params.clone())
            .values(Bind::bound(values))
            .ok_label(ok.clone().into())
            .cancel_label(cancel.clone().into())
            // Alt does not turn Cancel into Reset: SoundCraft's dialogs never had it, and Alt-click must still cancel.
            .alt_resets(false)
    });
    if matches!(d, Dialog::NewSession { .. }) { form.held_ok() } else { form }
}

/// New Session's template field.
const TEMPLATE: &str = "template";
/// Why New Session's last Create failed, and the template it failed with: the status row shows the error while the
/// template is still that one, so changing it is a new attempt.
const ERROR: &str = "error";
const ERROR_FOR: &str = "error_for";

/// The line under New Session's choices: why the last Create failed, or what Create makes. Always present, so filling
/// in or clearing the template, checking the demo, or a failed Create changes its words and a screen reader says them
/// (a polite live region).
fn new_session_status_row() -> Param {
    Param::custom(ERROR, "", |ui, fields, _| {
        let template = fields.text(TEMPLATE).map_or("", |t| t.trim());
        let error = fields.text(ERROR).filter(|e| !e.is_empty() && fields.text(ERROR_FOR).map(|t| t.trim()) == Some(template));
        let what = new_session_status(error, !template.is_empty(), fields.bool("demo").unwrap_or(false));
        let colour = if error.is_some() { Tokens::current().text } else { Tokens::current().text_dim };
        let said = ui.label(egui::RichText::new(&what).color(colour));
        ui.ctx().accesskit_node_builder(said.id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_label(what.as_str());
            node.set_live(egui::accesskit::Live::Polite);
        });
        said
    })
    .companions([ERROR_FOR])
}

/// The words of New Session's status line.
fn new_session_status(error: Option<&str>, from_template: bool, demo: bool) -> String {
    if let Some(error) = error {
        error.to_owned()
    } else if from_template {
        crate::localization::text("The template's tracks, routing and settings, with no clips, at the template's sample rate.").to_owned()
    } else if demo {
        crate::localized_format!("The demo session, at its own sample rate of {hz} Hz.", hz = soundcraft_engine::demo::SAMPLE_RATE.hz())
    } else {
        crate::localization::text("No template: a blank session at the sample rate chosen.").to_owned()
    }
}

/// One pass of the setup form `d`, titled `title`: opens it on the host when it is not open there yet, and copies the
/// host's fields into `d`. The host's OK or Cancel is applied by [`finish`], in the same pass, once the host has run.
pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context, d: &mut Dialog, title: &str) -> Outcome {
    let key = command(d);
    let open = app.dialogs.hosted.filter(|h| app.framework_dialogs.get_by_id::<HostedParamDialog>(h.0).is_some());
    match open {
        // Already open, opened again from a menu or set in its own place: it stays as it is, with its edits. Opening it
        // anew would replace it under the same host id, which a close of the old one would then cancel.
        Some(Hosted(id, open_key)) if open_key == key => {
            if let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) {
                // Browse on the template row: the app's file picker answers it.
                if let Some(request) = form.pick_path()
                    && let Some(pick) = &app.services.pick_open
                    && let Some(path) = pick(key, &[SESSION_EXTENSION])
                {
                    // A name that is not valid Unicode would reach the field as a lossy rendering, naming another
                    // file: keep the field as it was and say why in the status line.
                    match super::unicode(&path) {
                        Ok(_) => form.answer_path(request.key, path),
                        Err(e) => {
                            let said = crate::localization::error_text(&e.to_string());
                            let template = form.fields().text(TEMPLATE).unwrap_or("").trim().to_owned();
                            form.set_field(ERROR, FieldValue::Text(said.clone()));
                            form.set_field(ERROR_FOR, FieldValue::Text(template));
                            app.ui.status = said;
                        }
                    }
                }
                // A template of spaces is no template, as Create reads it: clear it, so the rate and demo rows it
                // disables come back.
                if form.fields().text(TEMPLATE).is_some_and(|t| !t.is_empty() && t.trim().is_empty()) {
                    form.set_field(TEMPLATE, FieldValue::Text(String::new()));
                }
                store(d, form.fields());
            }
        }
        // Another setup form took its place: close that one (its own host id), and open this one.
        _ => {
            if let Some(Hosted(old, _)) = app.dialogs.hosted.take() {
                app.framework_dialogs.close_by_id(old);
            }
            let can_pick = app.services.pick_open.is_some();
            app.dialogs.hosted = Some(Hosted(app.framework_dialogs.open(hosted(ctx, d, title, can_pick)), key));
        }
    }
    Outcome::Open
}

/// Makes Create available again on a form whose command turned it down in an earlier pass, once the host has drawn it
/// held and Enter is up. Runs right after the host. While Enter stays down, Create stays held: egui sends the
/// auto-repeats of a held Enter as presses, and the form takes one as its OK wherever the focus is (Create, or a text
/// field), so only a fresh Enter, a click or a client's press can try again.
pub(crate) fn release_turned_down(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(id) = app.dialogs.turned_down.take() else { return };
    let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) else { return };
    if ctx.input(|i| i.key_down(egui::Key::Enter)) {
        app.dialogs.turned_down = Some(id);
    } else {
        form.withdraw_ok();
    }
}

/// Applies the answer the host has for the open setup form: right after the host ran, so OK's command runs in the pass
/// that pressed it (a control client that sent Enter reads the applied values in its next query), and again before the
/// dialogs are drawn, so an answer a host client gave between passes (`cancel_by_id`) closes the form rather than
/// letting it reopen. A New Session that would drop unsaved changes asks to save them first, as before.
pub(crate) fn finish(app: &mut SoundApp) {
    let Some(Hosted(id, key)) = app.dialogs.hosted else { return };
    if held_create(app, id) {
        return;
    }
    let answer = match app.framework_dialogs.take_by_id::<HostedParamDialog>(id) {
        Some(answer) => Some(answer),
        // A host client closed it without an answer.
        None if app.framework_dialogs.get_by_id::<HostedParamDialog>(id).is_none() => None,
        None => return,
    };
    app.dialogs.hosted = None;
    // The answer is for the form that was shown: a setup form set in its place since (another one, or the same one
    // opened again) is not drawn yet, keeps its `Dialog`, and opens its own form in this pass.
    let answered = |d: &Dialog| handles(d) && command(d) == key;
    if !app.dialogs.shown {
        return;
    }
    let Some(mut d) = app.dialogs.open.take_if(|d| answered(d)) else { return };
    let Some(DialogResult::Ok(result)) = answer else { return };
    store(&mut d, &result.fields);
    let Some((cmd, params)) = action(&d) else { return };
    if super::ask_to_save(app, &cmd, &params) {
        return;
    }
    if let Err(e) = super::run_then(app, &cmd, params) {
        app.ui.status = e;
    }
}

/// New Session's held Create, once pressed: runs `session.new` while the form waits. It closes the form when the
/// session is made (or a save prompt comes first, as before); a template that can't be used leaves the form open with
/// what was typed and why, and Create ready for the corrected path. False when no Create is waiting.
fn held_create(app: &mut SoundApp, id: DialogId) -> bool {
    let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) else { return false };
    let Some(result) = form.take_ok() else { return false };
    let Some(mut d) = app.dialogs.open.take_if(|d| matches!(d, Dialog::NewSession { .. })) else {
        // The form outlived its dialog: let its Create be pressed again rather than wait for an answer.
        if let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) {
            form.withdraw_ok();
        }
        return true;
    };
    store(&mut d, &result.fields);
    let Some((cmd, params)) = action(&d) else { return false };
    let close = |app: &mut SoundApp| {
        app.dialogs.hosted = None;
        app.framework_dialogs.close_by_id(id);
    };
    if super::ask_to_save(app, &cmd, &params) {
        close(app);
        return true;
    }
    match super::run_then(app, &cmd, params) {
        Ok(_) => close(app),
        Err(e) => {
            // In the interface language, as `run` put it on the status line.
            let said = crate::localization::error_text(&e);
            if let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) {
                let template = match &d {
                    Dialog::NewSession { template, .. } => template.clone(),
                    _ => String::new(),
                };
                form.set_field(ERROR, FieldValue::Text(said.clone()));
                form.set_field(ERROR_FOR, FieldValue::Text(template));
            }
            // Create stays held, and so unavailable, until the host has drawn the form again with Enter up
            // (`release_turned_down`): the auto-repeats of the Enter that pressed it would otherwise press it again.
            app.dialogs.turned_down = Some(id);
            app.dialogs.open = Some(d);
            app.ui.status = said;
        }
    }
    true
}

/// Closes the hosted setup form once the open dialog is no longer a setup form: it closed, or another took its place.
pub(super) fn close_stale(app: &mut SoundApp) {
    if app.dialogs.open.as_ref().is_some_and(handles) {
        return;
    }
    if let Some(Hosted(id, _)) = app.dialogs.hosted.take() {
        app.framework_dialogs.close_by_id(id);
    }
}
