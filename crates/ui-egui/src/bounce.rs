//! Bounce Mix renders a slice per frame behind a progress window, so the app keeps drawing and the
//! bounce can be cancelled.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use serde_json::Value;
use soundcraft_engine::file_access;
use soundcraft_engine::io::{BOUNCE_STEMS_ID, Bounce, Bounced, StemBounce};

const ALREADY_RUNNING: &str = "A bounce is already running";
const FINISH_RECORDING: &str = "Finish recording before bouncing";

/// Starts the bounce `file.bounce_mix` runs for `params`; [`step`] renders it. False when something
/// else has to finish first, so the Bounce dialog can stay open with its settings.
pub fn start(app: &mut SoundApp, params: &Value) -> bool {
    !matches!(make(app, params), Err(Refused::Busy(_)))
}

/// Why a bounce did not start, in English whatever the interface's language, as the answer to a control request is.
enum Refused {
    /// Something else has to finish first.
    Busy(&'static str),
    /// The engine's own words for what is wrong with the parameters.
    Params(String),
}

impl From<Refused> for String {
    fn from(refused: Refused) -> Self {
        match refused {
            Refused::Busy(why) => why.to_owned(),
            Refused::Params(why) => why,
        }
    }
}

/// Shows in the interface's language that `why` has to finish first.
fn busy(app: &mut SoundApp, why: &'static str) -> Refused {
    app.ui.say(crate::localization::text(why).to_owned());
    Refused::Busy(why)
}

/// [`start`], with why it didn't.
fn make(app: &mut SoundApp, params: &Value) -> Result<(), Refused> {
    if app.bounce.is_some() {
        return Err(busy(app, ALREADY_RUNNING));
    }
    // The session being read couldn't take over while the bounce runs. The menu bar of macOS still gets here.
    if app.opening.busy() {
        return Err(busy(app, crate::opening::WAIT_FOR_IT));
    }
    // Once the mix is being published no command runs, and a freeze that finished then could not
    // be stored.
    if app.freeze.is_some() {
        return Err(busy(app, "Finish or cancel the freeze first"));
    }
    // Publication refuses to run during a take.
    if app.engine.transport.recording {
        return Err(busy(app, FINISH_RECORDING));
    }
    // Imports and Media Folder searches can run beside a bounce, which holds their results back until
    // it ends. A file an import is still to read, or may be writing, can't be bounced over.
    if params.get("path").and_then(Value::as_str).is_some_and(|path| app.imports.uses(std::path::Path::new(path))) {
        return Err(busy(app, "An import is using that file: wait for it to finish, or cancel it"));
    }
    // A punch still in its tail is placed first, so the bounce holds it (the dialog comes here
    // without `run`, which does the same for the command).
    app.settle_take_tail();
    app.take_editor_edits_for_export();
    match soundcraft_engine::cmd::bounce_job(&app.export_engine(), params) {
        Ok(job) => {
            app.bounce = Some(job.with_background_publication());
            Ok(())
        }
        Err(e) => {
            let error = e.to_string();
            app.ui.say(crate::localization::error_text(&error));
            Err(Refused::Params(error))
        }
    }
}

/// Who asked for the running mix bounce over a control channel, and gets its answer when it ends.
pub(crate) struct MixExport {
    answer: soundcraft_engine::cmd::BounceReply,
    reply: std::sync::mpsc::Sender<Value>,
}

/// Starts a bounce of the mix as [`start`] does, with the answer of `file.bounce_mix` sent to `reply` when it ends. An
/// error means it didn't start.
pub(crate) fn start_mix(app: &mut SoundApp, params: &Value, reply: std::sync::mpsc::Sender<Value>) -> Result<(), String> {
    // As in [`start_stems`]: a control request gets past the question about unsaved changes.
    if app.opening.pending() {
        return Err(busy(app, crate::opening::WAIT_FOR_IT).into());
    }
    make(app, params)?;
    let Some(job) = &app.bounce else { return Err(app.ui.status.clone()) };
    match soundcraft_engine::cmd::BounceReply::new(job, params) {
        Ok(answer) => app.mix_export = Some(MixExport { answer, reply }),
        Err(error) => {
            app.bounce = None;
            return Err(error.to_string());
        }
    }
    Ok(())
}

/// A stems bounce asked for over a control channel: [`step`] renders its stems one after another as [`SoundApp::bounce`].
/// Each stem has plugins of its own to make and let go of, so the frames in between keep them from piling up.
pub(crate) struct StemsExport {
    stems: StemBounce,
    /// Answered once every stem is written, or the bounce stopped.
    reply: std::sync::mpsc::Sender<Value>,
    /// The folders the request may use, in force again for every stem.
    roots: Option<std::sync::Arc<file_access::AutomationRoots>>,
}

/// Starts the stems bounce `file.bounce_stems` runs for `params`. `reply` gets its answer when it ends; an error means it
/// didn't start.
pub(crate) fn start_stems(app: &mut SoundApp, params: &Value, reply: std::sync::mpsc::Sender<Value>) -> Result<(), String> {
    if app.bounce.is_some() {
        return Err(busy(app, ALREADY_RUNNING).into());
    }
    // As in [`start`]: the session being read couldn't take over while the stems render. Nor could one that is read and
    // waits for the answer about unsaved changes, and only a control request gets past that question.
    if app.opening.pending() {
        return Err(busy(app, crate::opening::WAIT_FOR_IT).into());
    }
    if app.engine.transport.recording {
        return Err(busy(app, FINISH_RECORDING).into());
    }
    // As in [`start`]: a control request comes here without `run`, too.
    app.settle_take_tail();
    app.take_editor_edits_for_export();
    let first = soundcraft_engine::cmd::stems_job(&app.export_engine(), params).and_then(|mut stems| Ok((stems.next_stem()?, stems)));
    match first {
        Ok((Some(job), stems)) => {
            app.bounce = Some(job.with_background_publication());
            app.stems = Some(StemsExport { stems, reply, roots: file_access::current() });
        }
        // Every track is inactive, or muted and sends nothing the mix still plays.
        Ok((None, stems)) => {
            let done = stems.reply();
            explain_what_is_missing(app, &done);
            let _ = reply.send(crate::control::ok(done));
        }
        Err(error) => {
            app.ui.say(crate::localization::error_text(&error.to_string()));
            log::warn!("{BOUNCE_STEMS_ID}: {error}");
            return Err(error.to_string());
        }
    }
    Ok(())
}

/// Stops the running bounce and says why. Stems already written stay.
fn stop(app: &mut SoundApp, why: &str) {
    app.bounce = None;
    // A close held back while a stem was published asks again only after a finished bounce, not after a later one.
    app.bounce_close_pending = false;
    app.bounce_close_decided = false;
    app.ui.say(crate::localization::text(why).to_owned());
    let replies = [app.stems.take().map(|export| export.reply), app.mix_export.take().map(|export| export.reply)];
    for reply in replies.into_iter().flatten() {
        let _ = reply.send(crate::control::err(why));
    }
}

/// The stem at `path` is written: starts the next one, or answers the request after the last. True when they are all done.
fn stem_done(app: &mut SoundApp, mut export: StemsExport, path: std::path::PathBuf, done: Bounced) -> Result<bool, String> {
    // The finished stem's plugins go before the next one's are made.
    app.bounce = None;
    export.stems.finish_stem(path, done);
    match file_access::confine(export.roots.as_ref(), || export.stems.next_stem()) {
        Ok(Some(job)) => {
            app.bounce = Some(job.with_background_publication());
            app.stems = Some(export);
            Ok(false)
        }
        Ok(None) => {
            let reply = export.stems.reply();
            explain_what_is_missing(app, &reply);
            let _ = export.reply.send(crate::control::ok(reply));
            Ok(true)
        }
        Err(error) => {
            let _ = export.reply.send(crate::control::err(&error));
            Err(error.to_string())
        }
    }
}

/// How far along the running bounce is, from 0 to 1, over all its stems.
pub(crate) fn progress(app: &SoundApp) -> f32 {
    let job = app.bounce.as_ref().map_or(0.0, Bounce::progress);
    app.stems.as_ref().map_or(job, |export| export.stems.progress(job))
}

/// Renders the running bounce for a moment. Called from `logic`, which eframe keeps calling while
/// the window is hidden as long as a repaint is requested, so a bounce doesn't pause then.
pub fn step(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(job) = &mut app.bounce else { return };
    let publishing = job.is_publishing();
    // A quit already accepted before this slice must not acquire a new publication
    // reservation. Dropping the cancellable render preserves the previous destination
    // and lets the host honor the accepted quit without changing its save disposition. The browser
    // page stays open after Quit and never clears the flag, so there it must not cancel bounces.
    if !cfg!(target_arch = "wasm32") && app.quit_requested && !publishing {
        stop(app, "Bounce cancelled");
        return;
    }
    // Control commands run before this slice, but their transport requests are applied later
    // in the frame. Do not start a publication while a new take is about to be recorded, whether the
    // request is a plain Record or a RecordInto that Return to Zero made of it.
    if !publishing
        && app
            .engine
            .transport_requests
            .iter()
            .any(|r| matches!(r, soundcraft_engine::TransportRequest::Record | soundcraft_engine::TransportRequest::RecordInto(_)))
    {
        stop(app, "Finish or cancel the bounce before recording");
        return;
    }
    let mut succeeded = false;
    let status = match job.step_for_live_session(slice(), &app.engine) {
        Ok(None) => {
            if !publishing && job.is_publishing() && app.stems.is_none() {
                let name = job.path().file_name().unwrap_or_default().to_string_lossy();
                app.ui.say(crate::localized_format!("Publishing {name}", name = name));
            }
            ctx.request_repaint();
            return;
        }
        Ok(Some(done)) if let Some(export) = app.stems.take() => {
            ctx.request_repaint();
            let path = job.path().to_path_buf();
            match stem_done(app, export, path, done) {
                Ok(false) => return,
                Ok(true) => {
                    succeeded = true;
                    None
                }
                Err(error) => Some(crate::localization::error_text(&error)),
            }
        }
        Ok(Some(done)) => {
            succeeded = true;
            if let Some(export) = app.mix_export.take() {
                ctx.request_repaint();
                let _ = export.reply.send(crate::control::ok(export.answer.of(&done)));
            }
            let bounced = crate::localized_format!(
                "Bounced {} (peak {:.1} dBFS, {:.1} LUFS, true peak {:.1} dBTP)",
                job.path().file_name().unwrap_or_default().to_string_lossy(),
                done.peak_db,
                done.lufs,
                done.true_peak_db
            );
            let missing: Vec<(&str, &str)> = done.missing_audio.iter().map(|m| (m.audio.as_str(), m.track.as_str())).collect();
            let failed: Vec<(&str, &str)> = done.failed_plugins.iter().map(|f| (f.plugin.as_str(), f.track.as_str())).collect();
            // First, so a narrow window doesn't cut it off.
            Some([missing_audio(&missing), failed_plugins(&failed), Some(bounced)].into_iter().flatten().collect::<Vec<_>>().join(" "))
        }
        Err(e) => {
            let replies = [app.stems.take().map(|export| export.reply), app.mix_export.take().map(|export| export.reply)];
            for reply in replies.into_iter().flatten() {
                ctx.request_repaint();
                let _ = reply.send(crate::control::err(&e));
            }
            Some(crate::localization::error_text(&e.to_string()))
        }
    };
    if let Some(status) = status {
        app.ui.say(status);
    }
    app.bounce = None;
    // A held native close was canceled by the window host. Request it again only on success,
    // through the normal unsaved-changes path, unless Save Changes was answered already: that
    // answer quits. On failure keep the window open to show the error.
    let decided = std::mem::take(&mut app.bounce_close_decided);
    if std::mem::take(&mut app.bounce_close_pending) && succeeded {
        app.quit_requested |= decided;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
}

/// Is a desktop publication holding the destination? The progress modal itself cannot admit
/// another edit, but control requests and menu invocations bypass that modal.
pub(crate) fn publishing(app: &SoundApp) -> bool {
    app.bounce.as_ref().is_some_and(|job| job.is_publishing())
}

pub(crate) fn refuse_during_publication(app: &mut SoundApp) -> bool {
    if !publishing(app) {
        return false;
    }
    app.ui.say(crate::localization::text("Wait for the bounce to finish publishing").to_owned());
    true
}

/// Holds a close back while a bounce is published, and for all of one that somebody waits for: whoever asked for it over a control
/// channel waits for its files. Its window can cancel it.
pub(crate) fn defer_close(app: &mut SoundApp) -> bool {
    if app.stems.is_some() || app.mix_export.is_some() {
        app.ui.say(crate::localization::text("Finish or cancel the bounce first").to_owned());
    } else if !refuse_during_publication(app) {
        return false;
    }
    app.bounce_close_pending = true;
    app.quit_requested = false;
    app.quit_keeps_work = false;
    true
}

/// Is a desktop publication writing `path`? Another writer onto any other file doesn't meet it.
pub(crate) fn publishing_to(app: &SoundApp, path: &std::path::Path) -> bool {
    app.bounce.as_ref().is_some_and(|job| job.is_publishing() && soundcraft_engine::io::same_bounce_file(job.path(), path))
}

/// Apply the same publication hold to programmatic commands and menu invocations. Stopping
/// playback writes nothing the publication could meet, so it isn't held.
pub(crate) fn publication_command(app: &mut SoundApp, id: &str) -> Option<Result<Value, String>> {
    // A Toggle while playing is a Stop: asked as a Toggle, it would start playback again when a Stop
    // already waiting in the transport queue is applied first.
    if id == "transport.toggle" && publishing(app) && app.is_playing() {
        app.engine.transport_requests.push(soundcraft_engine::TransportRequest::Stop);
        return Some(Ok(serde_json::json!({})));
    }
    let stops_playback = matches!(id.strip_prefix("transport."), Some("stop" | "pause" | "cancel_take"));
    if !stops_playback && refuse_during_publication(app) {
        return Some(Err(app.ui.status.clone()));
    }
    // Refuse a new recording request while rendering, before it can enter the transport queue.
    // A request already in the queue is still protected by the check in `step`.
    if id == "transport.record" && app.bounce.is_some() {
        app.ui.say(crate::localization::text("Finish or cancel the bounce before recording").to_owned());
        return Some(Err(app.ui.status.clone()));
    }
    None
}

/// The status line about plugins (each with its track) that dropped out of a bounce or a Commit.
fn failed_plugins(failed: &[(&str, &str)]) -> Option<String> {
    match failed {
        [] => None,
        [(name, track)] => Some(crate::localized_format!(
            "{name} on {track} put out invalid audio, so the rest was rendered without it.",
            name = name,
            track = track
        )),
        many => {
            let names: Vec<String> =
                many.iter().map(|(name, track)| crate::localized_format!("{name} on {track}", name = name, track = track)).collect();
            Some(crate::localized_format!(
                "{count} plugins put out invalid audio, so the rest was rendered without them: {names}.",
                count = many.len(),
                names = names.join(", ")
            ))
        }
    }
}

/// The status line about audio (each with its track) that a bounce was rendered without.
fn missing_audio(missing: &[(&str, &str)]) -> Option<String> {
    match missing {
        [] => None,
        [(name, track)] => Some(crate::localized_format!(
            "The audio file of {name} on {track} is missing, so this was rendered without it.",
            name = name,
            track = track
        )),
        many => {
            let named = many.iter().take(soundcraft_engine::io::NAMED_MISSING_AUDIO);
            let names: Vec<String> = named.map(|(name, track)| crate::localized_format!("{name} on {track}", name = name, track = track)).collect();
            let more = many.len().saturating_sub(names.len());
            let mut names = names.join(", ");
            if more > 0 {
                names = crate::localized_format!("{names} and {count} more", names = names, count = more);
            }
            Some(crate::localized_format!(
                "{count} audio files are missing, so this was rendered without them: {names}.",
                count = many.len(),
                names = names
            ))
        }
    }
}

/// Puts what a command's `reply` says is missing from what it rendered on the status line.
pub(crate) fn explain_what_is_missing(app: &mut SoundApp, reply: &Value) {
    let listed = |list: &str, name: &str| -> Vec<(&str, &str)> {
        let all = reply[list].as_array().into_iter().flatten();
        all.filter_map(|x| Some((x[name].as_str()?, x["track"].as_str()?))).collect()
    };
    let missing = missing_audio(&listed("missing_audio", "audio"));
    let failed = failed_plugins(&listed("failed_plugins", "plugin"));
    let status: Vec<String> = [missing, failed].into_iter().flatten().collect();
    if !status.is_empty() {
        app.ui.say(status.join(" "));
    }
}

/// Refuses to replace the session while a bounce or a freeze holds its own copy, or another session is being
/// opened: two large sessions could run out of memory. A control request is also refused while one
/// that is read waits for an answer. True when refused; the status line says why.
pub fn refuses_session_switch(app: &mut SoundApp) -> bool {
    if app.freeze.is_some() {
        app.ui.say(crate::localization::text("Finish or cancel the freeze first").into());
        return true;
    }
    let opening = app.opening.busy() || (app.remote_request && app.opening.pending());
    if let Some(job) = &app.bounce {
        let message = if job.is_publishing() { "Wait for the bounce to finish publishing" } else { "Finish or cancel the bounce first" };
        app.ui.say(crate::localization::text(message).into());
    } else if opening {
        app.ui.say(crate::opening::wait_for_it().into());
    }
    app.bounce.is_some() || opening
}

/// Whether to render another block in this call: for 30 ms.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn slice() -> impl FnMut() -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(30);
    move || std::time::Instant::now() < until
}

/// The browser has no `Instant` (it panics there), so a call renders 32 blocks.
#[cfg(target_arch = "wasm32")]
pub(crate) fn slice() -> impl FnMut() -> bool {
    let mut blocks = 32;
    move || {
        blocks -= 1;
        blocks > 0
    }
}

/// Shows how far the running bounce got, with Cancel (or Esc).
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let Some(job) = &app.bounce else { return };
    let publishing = job.is_publishing();
    // Publishing each stem would make the window change back and forth.
    let one_file = app.stems.is_none();
    let progress = progress(app);
    let mut cancel = !publishing && crate::framework::escape_pressed(ctx);
    egui::Modal::new(egui::Id::unique("bounce_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        let name = job.path().file_name().unwrap_or_default().to_string_lossy();
        let heading = if publishing && one_file {
            crate::localized_format!("Publishing {name}", name = name)
        } else {
            crate::localized_format!("Bouncing {name}", name = name)
        };
        ui.label(egui::RichText::new(heading).font(bold(13.0)));
        if publishing && one_file {
            ui.spinner();
            ui.label(crate::localization::text("Writing the finished file"));
        } else {
            ui.add(egui::ProgressBar::new(progress));
            ui.horizontal(|ui| {
                cancel |= ui.add_enabled(!publishing, egui::Button::new(crate::localization::text("Cancel"))).clicked();
                ui.label(egui::RichText::new(format!("{:.0}%", progress * 100.0)).color(Tokens::current().text_dim));
            });
        }
    });
    if cancel {
        stop(app, "Bounce cancelled");
    }
}
