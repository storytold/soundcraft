//! The questions: Clip List › Clear (`Dialog::ClearClips`), Track › Delete (`Dialog::DeleteTracks`) and Clip › Unloop
//! (`Dialog::Unloop`), as craft-ui's standard prompt on the app's dialog host ([`SoundApp::framework_dialogs`]). The
//! question stays in [`Dialog`] while it is open, so automation, the tests and the rest of `dialogs` read it as before;
//! the answer the host gives runs the command its button names.

use super::Dialog;
use super::value_forms::Outcome;
use crate::SoundApp;
use craft_ui::dialog::{DialogId, DialogResult, PromptChoice, StandardPrompt};
use serde_json::{Value, json};

/// The question open on the dialog host: its host id, which question it asks ([`question`]) and its command.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Asked(DialogId, u64, &'static str);

/// Whether `d` is asked here rather than in `dialogs::show`'s own window.
pub(super) fn handles(d: &Dialog) -> bool {
    matches!(d, Dialog::ClearClips { .. } | Dialog::DeleteTracks { .. } | Dialog::Unloop { .. })
}

/// The command the question answers for: its prompt's automation key.
fn command(d: &Dialog) -> &'static str {
    match d {
        Dialog::ClearClips { .. } => "clip.clear",
        Dialog::DeleteTracks { .. } => "track.delete",
        _ => "clip.unloop",
    }
}

/// Which question `d` asks: its command, what it names (clips, files, tracks) and its words, as they were when it
/// opened (`ids_epoch`, which counts the session's replacements and Undo/Redo steps: either can reuse the ids). The same
/// question set again while it is open keeps its prompt; any other opens one of its own.
fn question(d: &Dialog, ids_epoch: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    (command(d), ids_epoch).hash(&mut h);
    match d {
        Dialog::ClearClips { clips, sources, message, .. } => {
            (clips.iter().map(|c| c.0).collect::<Vec<_>>(), sources.iter().map(|s| s.0).collect::<Vec<_>>(), message).hash(&mut h);
        }
        Dialog::DeleteTracks { tracks, names, message } => (tracks.iter().map(|t| t.0).collect::<Vec<_>>(), names, message).hash(&mut h),
        Dialog::Unloop { clips } => clips.iter().map(|c| c.0).collect::<Vec<_>>().hash(&mut h),
        _ => {}
    }
    h.finish()
}

/// The prompt for `d`, titled `title`. `serial` makes each prompt its own instance on the host, so a question opened in
/// the place of one whose close has not landed yet is not cancelled by that close.
fn prompt(d: &Dialog, title: &str, serial: u64) -> StandardPrompt {
    let text = |s: &str| crate::localization::text(s).to_owned();
    let (message, proceed) = match d {
        Dialog::ClearClips { message, .. } => (message.clone(), "Remove"),
        Dialog::DeleteTracks { message, .. } => (message.clone(), "Delete"),
        _ => (text("Remove deletes the loop iterations and keeps the source clip. Flatten keeps each loop iteration as its own clip."), "Remove"),
    };
    // SoundCraft's own words, so the prompt follows its interface language rather than craft-ui's catalog. The default
    // answer, Remove or Delete, takes the focus as the prompt opens: Enter gives it, Tab reaches the others, Escape
    // cancels.
    let prompt =
        StandardPrompt::custom(message).title(text(title)).automation_key(command(d)).instance(serial).button(PromptChoice::Proceed, text(proceed));
    let prompt = if matches!(d, Dialog::Unloop { .. }) {
        prompt.button(PromptChoice::Alternate, text("Flatten")).answer_key(PromptChoice::Alternate, "flatten")
    } else {
        prompt
    };
    prompt.button(PromptChoice::Cancel, text("Cancel"))
}

/// One pass of the question `d`, titled `title`: asks it on the host when it is not asked there yet. The host's answer
/// is applied by [`finish`], in the same pass, once the host has run.
pub(super) fn show(app: &mut SoundApp, d: &Dialog, title: &str) -> Outcome {
    let asked = question(d, app.dialogs.ids_epoch);
    let open = app.dialogs.asked.filter(|a| app.framework_dialogs.get_by_id::<StandardPrompt>(a.0).is_some());
    if !matches!(open, Some(Asked(_, n, _)) if n == asked) {
        if let Some(Asked(old, _, was)) = app.dialogs.asked.take() {
            close(app, old);
            // A Remove given in this pass went to the prompt that closes here, so it removes nothing.
            if was == "clip.clear" && matches!(d, Dialog::ClearClips { .. }) {
                app.ui.status = clear_refusal().to_owned();
            }
        }
        app.dialogs.asked_serial = app.dialogs.asked_serial.wrapping_add(1);
        let id = app.framework_dialogs.open(prompt(d, title, app.dialogs.asked_serial));
        app.dialogs.asked = Some(Asked(id, asked, command(d)));
    }
    Outcome::Open
}

/// Why a Remove on Clear removed nothing: the question it answered is not the one that stands now.
fn clear_refusal() -> &'static str {
    crate::localization::text("The question changed since Clear was chosen; read it again. Nothing was removed.")
}

/// The command the answer `choice` to `d` runs; None for Cancel. Delete runs only while every track the question named
/// is still in the session under the name it showed, and says why it deleted nothing otherwise. Remove on Clear runs
/// only while the session still words the question as asked and brings down the plugins it was asked about; otherwise it
/// removes nothing and the question is asked again as it stands now, or closes when nothing is left to clear.
fn action(app: &mut SoundApp, d: &Dialog, choice: PromptChoice) -> Option<(String, Value)> {
    match (d, choice) {
        (Dialog::ClearClips { clips, sources, message, plugins }, PromptChoice::Proceed) => {
            let s = app.engine.session();
            let (live_clips, live_sources) = super::clear_targets(s, clips, sources);
            let current = super::clear_message(s, &live_clips, &live_sources);
            let live_plugins = super::clear_plugins(s, &live_sources);
            if *clips == live_clips && *sources == live_sources && *plugins == live_plugins && current.as_ref() == Some(message) {
                // The refusal of an earlier Remove is answered now; any other status stays.
                if app.ui.status == clear_refusal() {
                    app.ui.status.clear();
                }
                return Some(("clip.clear".into(), json!({"clips": clips, "sources": sources, "with_clips": true})));
            }
            app.dialogs.open = current.map(|message| Dialog::ClearClips { clips: live_clips, sources: live_sources, message, plugins: live_plugins });
            app.ui.status = clear_refusal().to_owned();
            None
        }
        (Dialog::DeleteTracks { tracks, names, .. }, PromptChoice::Proceed) => {
            if super::delete_tracks_unchanged(app.engine.session(), tracks, names) {
                Some(("track.delete".into(), json!({"tracks": tracks.iter().map(|t| t.0).collect::<Vec<_>>()})))
            } else {
                // Something replaced the named tracks while the question was open: delete nothing.
                app.ui.say(crate::localization::text("The tracks changed since Delete was chosen; nothing was deleted.").to_owned());
                None
            }
        }
        (Dialog::Unloop { clips }, PromptChoice::Proceed) => Some(super::unloop_action(clips, true)),
        (Dialog::Unloop { clips }, PromptChoice::Alternate) => Some(super::unloop_action(clips, false)),
        _ => None,
    }
}

/// A click in the same pass as Enter wins while a question is open: Enter presses the button with the focus, Remove or
/// Delete as the question opens, and the click may be on another one.
pub(crate) fn click_before_enter(app: &SoundApp, ctx: &egui::Context) {
    use craft_ui::runtime::keys::{Intent, intents_of, settle, take_submit};
    if app.dialogs.asked.is_none() || !ctx.input(|i| i.pointer.primary_clicked()) {
        return;
    }
    // The runtime took Enter from egui's events as the pass began: it is an activation of the focused button, or a
    // submit with none focused.
    let focused = ctx.memory(|m| m.focused());
    let mut intents = intents_of(ctx, focused, false);
    while intents.take(Intent::Activate) {}
    settle(ctx, focused, &intents);
    while take_submit(ctx) {}
}

/// Applies the answer the host has for the open question: right after the host ran, so the command runs in the pass
/// that answered it, and again before the dialogs are drawn, so an answer a host client gave between passes closes the
/// question rather than letting it ask again.
pub(crate) fn finish(app: &mut SoundApp) {
    take_closed(app);
    let Some(Asked(id, n, _)) = app.dialogs.asked else { return };
    let answer = match app.framework_dialogs.take_by_id::<StandardPrompt>(id) {
        Some(answer) => Some(answer),
        // A host client closed it without an answer.
        None if app.framework_dialogs.get_by_id::<StandardPrompt>(id).is_none() => None,
        None => return,
    };
    app.dialogs.asked = None;
    // The answer is for the question that was asked: another set in its place since keeps its `Dialog` and is asked in
    // this pass.
    let ids_epoch = app.dialogs.ids_epoch;
    let Some(d) = app.dialogs.open.take_if(|d| handles(d) && question(d, ids_epoch) == n) else {
        // A command worded Clear again since it was asked: a Remove answered the old words, so it removes nothing.
        if matches!(app.dialogs.open, Some(Dialog::ClearClips { .. }))
            && matches!(&answer, Some(DialogResult::Ok(a)) if a.choice == PromptChoice::Proceed)
        {
            app.ui.status = clear_refusal().to_owned();
        }
        return;
    };
    let Some(DialogResult::Ok(answer)) = answer else { return };
    let Some((cmd, params)) = action(app, &d, answer.choice) else { return };
    if super::ask_to_save(app, &cmd, &params) {
        return;
    }
    if let Err(e) = super::run_then(app, &cmd, params) {
        app.ui.status = e;
    }
}

/// Closes the asked question once the open dialog is no longer a question: it closed, or another dialog took its place.
pub(super) fn close_stale(app: &mut SoundApp) {
    if app.dialogs.open.as_ref().is_some_and(handles) {
        return;
    }
    if let Some(Asked(id, ..)) = app.dialogs.asked.take() {
        close(app, id);
    }
}

/// Closes the prompt `id` on the host, as a cancel at the host's next run, and has [`take_closed`] take the answer that
/// close leaves.
fn close(app: &mut SoundApp, id: DialogId) {
    app.framework_dialogs.close_by_id(id);
    app.dialogs.asked_closing.push(id);
}

/// Takes the answer each prompt closed by [`close`] left on the host once its close has landed: each prompt is its own
/// instance there, so an answer no one takes would stay for the rest of the session.
fn take_closed(app: &mut SoundApp) {
    let host = &mut app.framework_dialogs;
    app.dialogs.asked_closing.retain(|&id| host.take_by_id::<StandardPrompt>(id).is_none() && host.get_by_id::<StandardPrompt>(id).is_some());
}
