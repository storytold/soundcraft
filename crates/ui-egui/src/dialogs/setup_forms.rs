//! The setup forms: Session Setup (`Dialog::Session`), Score Setup and New Session, the position forms
//! ([`position_forms`](super::position_forms)), the memory-location dialog and the rename forms
//! ([`rename_forms`](super::rename_forms)), as craft-ui's shared parameter dialog on the app's dialog host
//! ([`SoundApp::framework_dialogs`]), so the host's clients see and set their fields (`json_fields`, `set_json_field`).
//! The dialog's values stay in [`Dialog`]: each pass copies the host's fields back into it, so automation, the tests and
//! the rest of `dialogs` read them as before.

use super::new_session::{self, Start};
use super::value_forms::Outcome;
use super::{Dialog, rename_forms};
use crate::SoundApp;
use crate::theme::Tokens;
use craft_ui::contract::Bind;
use craft_ui::dialog::{DialogId, DialogResult};
use craft_ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind};
use craft_ui::runtime::requests::PathKind;
use serde_json::{Value, json};
use soundcraft_model::SESSION_EXTENSION;
use std::sync::{Arc, OnceLock};

/// New Session's choice of starting point: `blank`, `demo` or a template's path. Picking one sets the Template and demo
/// fields ([`start_picked`]); editing the template sets it back ([`start_follows`]).
const START: &str = "start";
/// Whether New Session starts from the demo.
const DEMO: &str = "demo";

/// The starting point the Template and demo fields name.
fn start_of(template: &str, demo: bool) -> String {
    match template.trim() {
        "" if demo => "demo".to_owned(),
        "" => "blank".to_owned(),
        path => path.to_owned(),
    }
}

/// The Template and demo fields follow the starting point picked.
fn start_picked(fields: &mut DialogFields) {
    let (template, demo) = match fields.text(START) {
        Some("blank") => (String::new(), false),
        Some("demo") => (String::new(), true),
        Some(path) => (path.to_owned(), false),
        None => return,
    };
    fields.set(TEMPLATE, FieldValue::Text(template));
    fields.set(DEMO, FieldValue::Bool(demo));
}

/// The starting point follows a template typed or browsed, or the demo checked; a file not in the list picks none.
fn start_follows(fields: &mut DialogFields) {
    let start = start_of(fields.text(TEMPLATE).unwrap_or(""), fields.bool(DEMO).unwrap_or(false));
    fields.set(START, FieldValue::Text(start));
}

/// New Session's starting points: Blank, Demo and the templates `listed`, tempo first so a set reads at a glance, each
/// with its tracks and meter, or why it can't be read. A radio group: the arrows move, Enter, Space or a click picks.
/// `hint` stands under them while there are none.
fn start_row(listed: &[Value], hint: Option<String>) -> Param {
    let text = |s: &str| crate::localization::text(s).to_owned();
    let mut starts = vec![
        Start { id: "blank".to_owned(), name: text("Blank session"), detail: text("Without any track") },
        Start { id: "demo".to_owned(), name: text("Demo session"), detail: text("A song to try things on") },
    ];
    starts.extend(listed.iter().filter_map(|t| {
        let path = t["path"].as_str()?.to_owned();
        let name = t["name"].as_str().unwrap_or_default();
        let label = t["bpm"].as_f64().map_or_else(|| name.to_owned(), |bpm| format!("{:>3}  {name}", bpm.round()));
        let detail = match t["error"].as_str() {
            Some(error) => crate::localization::error_text(error),
            None => crate::localized_format!(
                "{n} tracks · {meter}",
                n = t["tracks"].as_array().map_or(0, Vec::len),
                meter = t["meter"].as_str().unwrap_or_default()
            ),
        };
        Some(Start { id: path, name: label, detail })
    }));
    Param::custom(START, "", move |ui, fields, _| {
        let (resp, picked) = new_session::starts(ui, fields, START, &starts, hint.as_deref());
        if picked {
            start_picked(fields);
        }
        resp
    })
    .companions([DEMO])
    .full_width()
}

/// The tracks and busses of the template New Session has chosen, under the starting points.
fn template_preview_row(listed: std::sync::Arc<Vec<Value>>) -> Param {
    Param::custom("template_preview", "", move |ui, fields, _| {
        let chosen = fields.text(TEMPLATE).map_or("", str::trim).to_owned();
        ui.vertical(|ui| template_preview(ui, &chosen, &listed)).response
    })
    .full_width()
}

/// The form open on the dialog host: its host id, its command (the key it was opened with) and which of that command's
/// dialogs it is ([`instance`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Hosted(DialogId, &'static str, u64);

/// Whether the hosted form has closed on the host, set by the form itself the moment a client answers it.
pub(crate) type Closed = std::sync::Arc<std::sync::atomic::AtomicBool>;

/// Whether `d`, set as the open dialog, is the form `hosted` while that form is still open on the host: it then stays
/// as it is ([`show`]), and an answer given to it before the next pass is for it.
pub(super) fn stays_open(hosted: Option<Hosted>, closed: &Closed, d: &Dialog, ids_epoch: u64) -> bool {
    hosted.is_some_and(|Hosted(_, key, n)| handles(d) && command(d) == key && instance(d, ids_epoch) == n)
        && !closed.load(std::sync::atomic::Ordering::Relaxed)
}

/// Which of its command's dialogs `d` is: each memory-location dialog is its own (a new location, or an edit of one), a
/// rename form is the one for its track or clips as they were when it opened (`ids_epoch`, which counts the session's
/// replacements and Undo/Redo steps: either can reuse the ids). Reopening MIDI Input Filter after a policy change
/// must not pair the old host's draft with the new selection. Unrelated Undo/Redo keeps the same form.
fn instance(d: &Dialog, ids_epoch: u64) -> u64 {
    fn identity(value: impl std::hash::Hash) -> u64 {
        use std::hash::Hasher;
        let mut h = std::hash::DefaultHasher::new();
        value.hash(&mut h);
        h.finish()
    }
    match d {
        Dialog::MemoryLocation(l) => l.serial(),
        Dialog::MidiInputFilter { document_epoch, opened, .. } => identity((document_epoch, opened)),
        Dialog::Position(p) => identity(p.instance()),
        d if rename_forms::handles(d) => identity((rename_forms::instance(d), ids_epoch)),
        _ => 0,
    }
}

/// Whether `d` is shown here rather than in `dialogs::show`'s own window.
pub(super) fn handles(d: &Dialog) -> bool {
    matches!(
        d,
        Dialog::Session { .. }
            | Dialog::MidiInputFilter { .. }
            | Dialog::Position(_)
            | Dialog::ScoreSetup { .. }
            | Dialog::NewSession { .. }
            | Dialog::MemoryLocation(_)
    ) || rename_forms::handles(d)
}

/// The command a form answers for: the key of its shared dialog.
fn command(d: &Dialog) -> &'static str {
    match d {
        Dialog::Session { .. } => "setup.session",
        Dialog::MidiInputFilter { .. } => "setup.midi_input_filter",
        Dialog::Position(p) => p.command(),
        Dialog::ScoreSetup { .. } => "file.score_setup",
        Dialog::MemoryLocation(l) => l.key(),
        d if rename_forms::handles(d) => rename_forms::command(d),
        _ => "session.new",
    }
}

/// The OK button's word: New Session makes something, the others apply.
fn ok_word(d: &Dialog) -> &'static str {
    if matches!(d, Dialog::NewSession { .. }) { "Create" } else { "OK" }
}

/// The form's rows. Labels and option names are English keys, shown in the interface language. `can_pick`: the app
/// has a file picker for Browse. `templates`: New Session's list ([`template_list`]).
fn params(d: &Dialog, can_pick: bool, templates: &Templates) -> Vec<Param> {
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
        Dialog::MidiInputFilter { mode, kinds, .. } => {
            let modes = [("all", "All"), ("only", "Only"), ("all_except", "All Except")]
                .iter()
                .map(|(id, label)| ((*id).to_owned(), text(label).into()))
                .collect();
            let mut rows = vec![Param::new("mode", text("Mode"), ParamKind::radio(modes, Some(mode.clone())))];
            for (i, (key, label)) in super::MIDI_FILTER_CHOICES.iter().enumerate() {
                rows.push(Param::new(*key, text(label), ParamKind::bool(kinds[i])));
            }
            rows
        }
        Dialog::ScoreSetup { title, composer, bars_per_system, show_track_names } => vec![
            Param::new("title", text("Title"), ParamKind::text(title.clone())),
            Param::new("composer", text("Composer"), ParamKind::text(composer.clone())),
            Param::new(
                "bars_per_system",
                text("Bars per system (0: as many as fit)"),
                ParamKind::int(Some(0), Some(16), i64::from(*bars_per_system)),
            ),
            Param::new("show_track_names", text("Show track names"), ParamKind::bool(*show_track_names)),
        ],
        Dialog::NewSession { name, sample_rate, template, .. } => {
            let rates = soundcraft_time::SampleRate::COMMON.iter().map(|r| (r.to_string(), format!("{r} Hz").into())).collect();
            // A template and the demo keep their own rate: the one chosen is a blank session's.
            let title = text("New Session");
            let mut rows = vec![Param::custom("band", "", move |ui, _, _| new_session::band(ui, &title)).full_width()];
            // The user's templates folder: its templates as starting points beside Blank and Demo, and what the chosen one
            // starts. The Template row below stays for any other file.
            let reading = Listed::default();
            let (listed, failed) = templates.as_ref().and_then(|slot| slot.get()).unwrap_or(&reading);
            // Still reading the folder: Blank and Demo are there at once, the templates follow. A folder that could not be
            // read says why, not that it is empty.
            let hint = templates.as_ref().and_then(|slot| match (slot.get(), failed) {
                (None, _) => Some(text("Reading the templates folder…")),
                (_, Some(why)) => Some(crate::localization::error_text(why)),
                _ => listed.is_empty().then(|| text("Templates you save with File › Save As Template are listed here.")),
            });
            rows.push(start_row(listed, hint));
            if templates.as_ref().is_some_and(|slot| slot.get().is_some()) {
                rows.push(template_preview_row(listed.clone()));
            }
            rows.extend([
                Param::new("name", text("Name"), ParamKind::text(name.clone())),
                Param::new("template", text("Template"), ParamKind::text(template.clone()))
                    .browse(PathKind::open_file(&[SESSION_EXTENSION]))
                    .browse_enabled(can_pick)
                    .hint(text("None (blank session)"))
                    .on_change(start_follows),
                Param::new("sample_rate", text("Sample Rate"), ParamKind::choice(rates, Some(sample_rate.to_string())))
                    .enabled_when(TEMPLATE, "")
                    .and_enabled_when_in(DEMO, [false]),
                new_session_status_row(),
            ]);
            rows
        }
        Dialog::Position(p) => p.params(),
        Dialog::MemoryLocation(l) => l.params(),
        d => rename_forms::params(d),
    }
}

/// The dialog's values as the form's fields.
fn fields(d: &Dialog) -> DialogFields {
    match d {
        Dialog::Session { frame_rate, bit_depth } => {
            DialogFields::from_pairs([("frame_rate", FieldValue::Text(frame_rate.clone())), ("bit_depth", FieldValue::Text(bit_depth.clone()))])
        }
        Dialog::MidiInputFilter { mode, kinds, .. } => {
            let mut pairs = vec![("mode", FieldValue::Text(mode.clone()))];
            for (i, (key, _)) in super::MIDI_FILTER_CHOICES.iter().enumerate() {
                pairs.push((*key, FieldValue::Bool(kinds[i])));
            }
            DialogFields::from_pairs(pairs)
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
            (DEMO, FieldValue::Bool(*demo)),
            (START, FieldValue::Text(start_of(template, *demo))),
            (ERROR, FieldValue::Text(String::new())),
            (ERROR_FOR, FieldValue::Text(String::new())),
        ]),
        Dialog::Position(p) => p.fields(),
        Dialog::MemoryLocation(l) => l.fields(),
        d => rename_forms::fields(d),
    }
}

/// Copies the text field `key` of `fields` into `into`, when the form has it.
fn store_text(into: &mut String, fields: &DialogFields, key: &str) {
    if let Some(s) = fields.text(key) {
        s.clone_into(into);
    }
}

/// Writes the form's edited `fields` back into `d`. The memory-location dialog takes them in [`show`], where it also
/// follows a change of Type, which needs the session.
fn store(d: &mut Dialog, fields: &DialogFields) {
    match d {
        Dialog::Session { frame_rate, bit_depth } => {
            store_text(frame_rate, fields, "frame_rate");
            store_text(bit_depth, fields, "bit_depth");
        }
        Dialog::MidiInputFilter { mode, kinds, .. } => {
            store_text(mode, fields, "mode");
            for (i, (key, _)) in super::MIDI_FILTER_CHOICES.iter().enumerate() {
                kinds[i] = fields.bool(key).unwrap_or(kinds[i]);
            }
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
            *demo = fields.bool(DEMO).unwrap_or(*demo);
        }
        Dialog::Position(p) => p.store(fields),
        d => rename_forms::store(d, fields),
    }
}

/// The command OK runs with the values `d` holds, as the dialog ran it before it was a shared form. The memory-location
/// dialog's OK is held and answered in [`finish`], since the values it filed may be refused.
fn action(d: &Dialog) -> Option<(String, Value)> {
    match d {
        Dialog::Session { frame_rate, bit_depth } => Some(("setup.session".into(), json!({"frame_rate": frame_rate, "bit_depth": bit_depth}))),
        Dialog::MidiInputFilter { mode, kinds, .. } => Some(("setup.midi_input_filter".into(), {
            let selected: Vec<&str> =
                super::MIDI_FILTER_CHOICES.iter().zip(kinds).filter_map(|((name, _), enabled)| enabled.then_some(*name)).collect();
            json!({"mode": mode, "kinds": selected})
        })),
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
        Dialog::Position(p) => p.action(),
        d => rename_forms::action(d),
    }
}

/// The hosted form for `d`, titled `title`. New Session holds its Create (`held_ok`) until `session.new` has run, so a
/// template that can't be used leaves the form open with what was typed ([`held_create`]).
fn hosted(ctx: &egui::Context, d: &Dialog, title: &str, can_pick: bool, templates: &Templates, closed: Closed, ids_epoch: u64) -> HostedParamDialog {
    let key = command(d);
    let title = crate::localization::text(title).to_owned();
    let params = params(d, can_pick, templates);
    // New Session's rows again once its templates are read, with the list in them; built once.
    let (templates, listed_rows, opened) = (templates.clone(), OnceLock::new(), d.clone());
    // SoundCraft's own words, so the footer follows its interface language rather than craft-ui's catalog.
    let ok = crate::localization::text(ok_word(d)).to_owned();
    let cancel = crate::localization::text("Cancel").to_owned();
    let n = instance(d, ids_epoch);
    // Auto Rename shows the first clip's name under its rows, as the values give it.
    let example = matches!(d, Dialog::AutoRename { .. });
    let verdict = if let Dialog::MemoryLocation(l) = d { Some(l.verdict()) } else { None };
    // Modal on purpose: craft-ui holds a key over (its repeats answer nothing) only when a modal layer opens, so a
    // modeless form would let the repeats of a held Enter that opened it press its OK. The host holds the form's values
    // until OK, so one Escape cancels it even from a text field.
    let dashboard_look = matches!(d, Dialog::NewSession { .. });
    let form = HostedParamDialog::command(ctx, key, fields(d), move |values| {
        // The memory-location dialog's OK is off, with the reason, while the values are those its last pass found a
        // problem with. Values a host client changed since leave OK on, for `finish` to check exactly what OK filed; a
        // cached readiness would drop that client's OK.
        let refused = verdict.as_ref().and_then(|v| {
            let v = v.lock().ok()?;
            v.1.clone().filter(|_| v.0 == super::memory_location::snapshot(values))
        });
        let mut rows = match templates.as_ref().and_then(|slot| slot.get()) {
            Some(_) => listed_rows.get_or_init(|| self::params(&opened, can_pick, &templates)).clone(),
            None => params.clone(),
        };
        if example {
            rows.push(rename_forms::example(values));
        }
        let form = ParamDialog::command(key.to_owned(), title.clone(), rows);
        let form = match refused {
            Some(reason) => form.ok_enabled(false).ok_reason(reason.into()),
            None => form,
        };
        let form = if dashboard_look { form.shaped(|dialog| dialog.title_rule(false).theme(new_session::theme_scope())) } else { form };
        form.values(Bind::bound(values))
            .ok_label(ok.clone().into())
            .cancel_label(cancel.clone().into())
            // Alt does not turn Cancel into Reset: SoundCraft's dialogs never had it, and Alt-click must still cancel.
            .alt_resets(false)
    });
    // The memory-location dialog's OK files its values for `finish` to check, so a refused number or position keeps it
    // open with the reason, whichever pass or client pressed OK.
    // Location and rename forms use distinct instances. MIDI Input Filter uses the current document's instance so a
    // close or confirmation addressed to the outgoing document cannot reach the replacement form.
    let form = form.on_close_values(move |_, _, _| closed.store(true, std::sync::atomic::Ordering::Relaxed));
    // New Session holds its Create too, so a template that can't be used keeps the form open ([`held_create`]), and a
    // position form its OK, so a position its command refuses does ([`answer_position`]).
    match d {
        Dialog::MemoryLocation(_) | Dialog::Position(_) => form.held_ok().instance(n),
        Dialog::NewSession { .. } => form.held_ok(),
        Dialog::MidiInputFilter { .. } => form.instance(n),
        d if rename_forms::handles(d) => form.instance(n),
        _ => form,
    }
}

/// New Session's template field.
const TEMPLATE: &str = "template";
/// Why New Session's last Create failed, and the template it failed with: the status row shows the error while the
/// template is still that one, so changing it is a new attempt.
const ERROR: &str = "error";
const ERROR_FOR: &str = "error_for";

/// The line under New Session's choices: why the last Create failed, or what Create makes. Always present, so filling
/// in or clearing the template, picking the demo, or a failed Create changes its words and a screen reader says them
/// (a polite live region).
fn new_session_status_row() -> Param {
    Param::custom(ERROR, "", |ui, fields, _| {
        let template = fields.text(TEMPLATE).map_or("", |t| t.trim());
        let error = fields.text(ERROR).filter(|e| !e.is_empty() && fields.text(ERROR_FOR).map(|t| t.trim()) == Some(template));
        let what = new_session_status(error, !template.is_empty(), fields.bool(DEMO).unwrap_or(false));
        let colour = if error.is_some() { Tokens::current().text } else { Tokens::current().text_dim };
        let said = ui.label(egui::RichText::new(&what).color(colour));
        ui.ctx().accesskit_node_builder(said.id, |node| {
            node.set_role(egui::accesskit::Role::Status);
            node.set_label(what.as_str());
            node.set_live(egui::accesskit::Live::Polite);
        });
        // Clear of the foot, which is painted from here.
        ui.add_space(12.0);
        new_session::foot(ui, said.rect);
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

/// New Session's templates: `None` without a folder (the web build); else a slot that a background read of the folder
/// fills once, so the form opens at once. Each form has its own slot: a late read reaches only the form it was for.
type Templates = Option<Arc<OnceLock<Listed>>>;
/// The templates `session.templates` lists and, when the folder could not be read, why.
type Listed = (Arc<Vec<Value>>, Option<String>);

/// Starts reading the templates in [`Dialogs::template_dir`](super::Dialogs::template_dir) for New Session's list, off
/// the UI thread ([`Services::list_templates`](crate::Services::list_templates) stands in for the engine in tests). The
/// read stays inside the folders New Session was opened in: an agent's `ui.menu.invoke` opens it under the agent's
/// folders, but the form is drawn in a later, unconfined pass.
fn template_list(app: &SoundApp, ctx: &egui::Context) -> Templates {
    let folder = app.dialogs.template_dir.as_deref()?.to_str()?.to_owned();
    let slot = Arc::new(OnceLock::new());
    // Opened unconfined stays unconfined, even when an agent's queued input confines the pass that draws it.
    let roots = app.dialogs.template_roots.clone().unwrap_or_else(soundcraft_engine::file_access::current);
    let (filled, ctx, list) = (slot.clone(), ctx.clone(), app.services.list_templates.clone());
    let read = move || {
        // By reference: `list` lives until this closure ends, after the result is published.
        let listed = soundcraft_engine::file_access::confine(roots.as_ref(), || match &list {
            Some(list) => list(&folder),
            None => {
                let r = soundcraft_engine::Engine::default().execute("session.templates", &json!({"folder": folder}));
                r.map(|r| r["templates"].as_array().cloned().unwrap_or_default()).map_err(|err| err.to_string())
            }
        });
        let _ = filled.set(listed.map_or_else(|err| (Arc::default(), Some(err)), |t| (Arc::new(t), None)));
        ctx.request_repaint();
    };
    #[cfg(not(target_arch = "wasm32"))]
    std::thread::spawn(read);
    #[cfg(target_arch = "wasm32")]
    read();
    Some(slot)
}

/// What the template New Session has chosen starts: its tempo and rate, tracks and busses. Nothing for Blank, Demo or a
/// file not in the list, which the status line describes. The summary is a live region, so picking says it.
fn template_preview(ui: &mut egui::Ui, chosen: &str, listed: &[Value]) {
    let dim = |s: String| egui::RichText::new(s).color(Tokens::current().text_dim);
    let Some(t) = listed.iter().find(|t| t["path"].as_str() == Some(chosen) && t["error"].is_null()) else { return };
    let summary = crate::localized_format!(
        "{name}: {bpm} BPM, {meter}, {hz} Hz",
        name = t["name"].as_str().unwrap_or_default(),
        bpm = t["bpm"].as_f64().unwrap_or_default().round(),
        meter = t["meter"].as_str().unwrap_or_default(),
        hz = t["sample_rate"].as_u64().unwrap_or_default()
    );
    let said = ui.label(egui::RichText::new(&summary).strong());
    ui.ctx().accesskit_node_builder(said.id, |node| {
        node.set_role(egui::accesskit::Role::Status);
        node.set_label(summary.as_str());
        node.set_live(egui::accesskit::Live::Polite);
    });
    egui::Grid::new("new_session_template_tracks").num_columns(2).spacing([12.0, 2.0]).show(ui, |ui| {
        for track in t["tracks"].as_array().map_or(&[][..], Vec::as_slice) {
            ui.label(track["name"].as_str().unwrap_or_default());
            let what = track["instrument"].as_str().or_else(|| track["kind"].as_str()).unwrap_or_default();
            ui.label(dim(what.to_owned()));
            ui.end_row();
        }
    });
    let busses: Vec<&str> = t["busses"].as_array().map_or(&[][..], Vec::as_slice).iter().filter_map(Value::as_str).collect();
    if !busses.is_empty() {
        ui.label(dim(crate::localized_format!("Busses: {names}", names = busses.join(" · "))));
    }
}

/// One pass of the setup form `d`, titled `title`: opens it on the host when it is not open there yet, and copies the
/// host's fields into `d`. The host's OK or Cancel is applied by [`finish`], in the same pass, once the host has run.
pub(super) fn show(app: &mut SoundApp, ctx: &egui::Context, d: &mut Dialog, title: &str) -> Outcome {
    let (key, ids_epoch) = (command(d), app.dialogs.ids_epoch);
    let open = app.dialogs.hosted.filter(|h| app.framework_dialogs.get_by_id::<HostedParamDialog>(h.0).is_some());
    match open {
        // Already open, opened again from a menu or set in its own place: it stays as it is, with its edits. Opening it
        // anew would replace it under the same host id, which a close of the old one would then cancel.
        Some(Hosted(id, open_key, n)) if open_key == key && n == instance(d, ids_epoch) => {
            if let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id)
                && !matches!(d, Dialog::MemoryLocation(_))
            {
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
            if let Some(Hosted(old, ..)) = app.dialogs.hosted.take() {
                close(app, old);
            }
            app.dialogs.hosted_closed = Closed::default();
            let can_pick = app.services.pick_open.is_some();
            let templates = if matches!(d, Dialog::NewSession { .. }) { template_list(app, ctx) } else { Templates::default() };
            let form = hosted(ctx, d, title, can_pick, &templates, app.dialogs.hosted_closed.clone(), ids_epoch);
            app.dialogs.hosted = Some(Hosted(app.framework_dialogs.open(form), key, instance(d, ids_epoch)));
        }
    }
    if let (Dialog::MemoryLocation(l), Some(Hosted(id, ..))) = (d, app.dialogs.hosted)
        && let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id)
        && let Some(full) = l.sync(app.engine.session(), form)
    {
        app.ui.say(full);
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
    apply_answer(app);
    forget_refusal(app);
}

fn apply_answer(app: &mut SoundApp) {
    take_closed(app);
    let Some(Hosted(id, key, n)) = app.dialogs.hosted else { return };
    // The answer is for the form that was shown: a form set in its place since (another one, or the same one opened
    // again) is not drawn yet, keeps its `Dialog`, and opens its own form in this pass.
    let ids_epoch = app.dialogs.ids_epoch;
    let answered = |d: &Dialog| handles(d) && command(d) == key && instance(d, ids_epoch) == n;
    if let Some(ok) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id).and_then(HostedParamDialog::take_ok) {
        // New Session's Create runs `session.new` while the form waits ([`held_create`]); the memory-location
        // dialog's OK is checked against its values ([`answer_held`]), a position form's by its command
        // ([`answer_position`]).
        if key == "session.new" {
            held_create(app, id, &ok.fields);
        } else if app.dialogs.open.as_ref().is_some_and(answered) {
            answer_held(app, id, &ok.fields);
            answer_position(app, id, &ok.fields);
        }
        return;
    }
    let answer = match app.framework_dialogs.take_by_id::<HostedParamDialog>(id) {
        Some(answer) => Some(answer),
        // A host client closed it without an answer.
        None if app.framework_dialogs.get_by_id::<HostedParamDialog>(id).is_none() => None,
        None => return,
    };
    app.dialogs.hosted = None;
    // A form set in its own place before the answer was given is not drawn yet and opens anew; one set there while it
    // was open stayed as it was, so the answer is for it.
    if !app.dialogs.shown && !app.dialogs.in_place {
        return;
    }
    let Some(mut d) = app.dialogs.open.take_if(|d| answered(d)) else { return };
    let Some(DialogResult::Ok(result)) = answer else { return };
    if let Dialog::MidiInputFilter { opened, .. } = &d
        && *opened != super::midi_filter_selection(app.engine.session())
    {
        app.ui.status = crate::localization::text("MIDI Input Filter changed. Reopen it to edit the current settings.").to_owned();
        app.ui.announce_status();
        return;
    }
    store(&mut d, &result.fields);
    let Some((cmd, params)) = action(&d) else { return };
    if super::ask_to_save(app, &cmd, &params) {
        return;
    }
    if let Err(e) = super::run_then(app, &cmd, params, false) {
        app.ui.status = crate::localization::error_text(&e);
    }
}

/// New Session's held Create, once pressed: runs `session.new` while the form waits. It closes the form when the
/// session is made (or a save prompt comes first, as before); a template that can't be used leaves the form open with
/// what was typed and why, and Create ready for the corrected path.
fn held_create(app: &mut SoundApp, id: DialogId, fields: &DialogFields) {
    let Some(mut d) = app.dialogs.open.take_if(|d| matches!(d, Dialog::NewSession { .. })) else {
        // The form outlived its dialog: let its Create be pressed again rather than wait for an answer.
        if let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) {
            form.withdraw_ok();
        }
        return;
    };
    store(&mut d, fields);
    let Some((cmd, params)) = action(&d) else { return };
    if super::ask_to_save(app, &cmd, &params) {
        app.dialogs.hosted = None;
        close(app, id);
        return;
    }
    let result = super::run_then(app, &cmd, params, false);
    // The form's status row says why.
    if result.is_err() {
        app.ui.announcement.clear();
    }
    match result {
        Ok(_) => {
            app.dialogs.hosted = None;
            close(app, id);
        }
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
}

/// Answers the OK the memory-location dialog's form filed with `fields`: a refusal keeps it open with the reason under
/// its rows; otherwise it closes and its command runs, as one undo step.
fn answer_held(app: &mut SoundApp, id: DialogId, fields: &DialogFields) {
    let Some(Dialog::MemoryLocation(l)) = app.dialogs.open.as_mut() else { return };
    let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) else { return };
    let command = match l.answer(app.engine.session(), fields, form) {
        Err(reason) => {
            form.answer_ok(Err(crate::localization::text(reason).to_owned().into()));
            return;
        }
        Ok(command) => command,
    };
    app.dialogs.open = None;
    app.dialogs.hosted = None;
    close(app, id);
    if let Some((cmd, params)) = command
        && let Err(e) = super::run_then(app, &cmd, params, false)
    {
        app.ui.status = crate::localization::error_text(&e);
    }
}

/// Answers the OK a position form filed with `fields`: its command runs while the form waits, so a position the command
/// refuses leaves the form open with what was typed and the reason under it.
fn answer_position(app: &mut SoundApp, id: DialogId, fields: &DialogFields) {
    let Some(Dialog::Position(p)) = app.dialogs.open.as_mut() else { return };
    p.store(fields);
    if let Some((cmd, params)) = p.action()
        && let Err(e) = super::run_then(app, &cmd, params, false)
    {
        if let Some(form) = app.framework_dialogs.get_mut_by_id::<HostedParamDialog>(id) {
            form.answer_ok(Err(crate::mix_window::drop_notice::reason(&e).into()));
        }
        // The line under the row is not a live region; the status line is, and not every refusal is on it yet.
        app.ui.say(crate::localization::error_text(&e));
        app.dialogs.refused = app.dialogs.hosted.map(|form| (form, app.ui.status.clone()));
        return;
    }
    app.dialogs.open = None;
    app.dialogs.hosted = None;
    close(app, id);
}

/// Closes the hosted setup form once the open dialog is no longer a setup form: it closed, or another took its place.
pub(super) fn close_stale(app: &mut SoundApp) {
    if !app.dialogs.open.as_ref().is_some_and(handles)
        && let Some(Hosted(id, ..)) = app.dialogs.hosted.take()
    {
        close(app, id);
    }
    forget_refusal(app);
}

/// Takes the reason a position form's value was refused off the status line once that form is gone: it closed, or another
/// dialog took its place. Something else on the status line by then stays.
fn forget_refusal(app: &mut SoundApp) {
    let hosted = app.dialogs.hosted;
    if let Some((_, reason)) = app.dialogs.refused.take_if(|(form, _)| hosted != Some(*form))
        && app.ui.status == reason
    {
        app.ui.status.clear();
    }
}

/// Closes the form `id` on the host, as a cancel at the host's next run, and has [`take_closed`] take the result that
/// close leaves.
fn close(app: &mut SoundApp, id: DialogId) {
    app.framework_dialogs.close_by_id(id);
    app.dialogs.closing.push(id);
}

/// Takes the result each form closed by [`close`] left on the host once its close has landed. Each memory-location
/// dialog is its own instance there, so a result no one takes would stay for the rest of the session. A form open
/// under the same id as the hosted one owns its result, which [`finish`] reads.
fn take_closed(app: &mut SoundApp) {
    let current = app.dialogs.hosted.map(|h| h.0);
    let host = &mut app.framework_dialogs;
    app.dialogs
        .closing
        .retain(|&id| Some(id) != current && host.take_by_id::<HostedParamDialog>(id).is_none() && host.get_by_id::<HostedParamDialog>(id).is_some());
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_engine::file_access;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// Opens New Session, inside an agent's folders or not, draws it in a pass that is or isn't confined, and tells
    /// whether its template list was read inside folders.
    fn read_confined(opened_by_agent: bool, drawn_confined: bool) -> bool {
        let confined = Arc::new(AtomicBool::new(false));
        let seen = confined.clone();
        let list: crate::services::ListTemplatesFn = Arc::new(move |_| {
            seen.store(file_access::current().is_some(), Ordering::SeqCst);
            Ok(Vec::new())
        });
        let services = crate::Services { list_templates: Some(list), ..crate::Services::default() };
        let mut app = SoundApp::new(soundcraft_engine::Engine::default(), None, services);
        app.dialogs.template_dir = Some("Templates".into());
        let agent = file_access::AutomationRoots::none();
        let at = |on: bool| on.then_some(&agent);
        file_access::confine(at(opened_by_agent), || assert!(app.dialogs.open_for_command(&app.engine, "session.new")));
        let Some(slot) = file_access::confine(at(drawn_confined), || template_list(&app, &egui::Context::default())) else {
            panic!("no templates folder")
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while slot.get().is_none() {
            assert!(std::time::Instant::now() < deadline, "the templates folder was not read in time");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        confined.load(Ordering::SeqCst)
    }

    /// An agent's `ui.menu.invoke` opens New Session inside the agent's folders, and a later, unconfined pass draws the
    /// form: its template list still keeps to those folders.
    #[test]
    fn new_session_reads_its_templates_inside_the_folders_it_was_opened_in() {
        assert!(read_confined(true, false), "the template list was read outside the agent's folders");
    }

    /// The person's New Session reads the person's templates, even when an agent's queued input confines the pass that
    /// draws it.
    #[test]
    fn new_session_the_person_opened_reads_its_templates_unconfined() {
        assert!(!read_confined(false, true), "the person's template list was kept to an agent's folders");
    }
}
