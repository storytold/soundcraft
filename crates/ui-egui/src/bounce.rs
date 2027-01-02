//! Bounce Mix renders a slice per frame behind a progress window, so the app keeps drawing and the
//! bounce can be cancelled.

use crate::SoundApp;
use crate::controls::EditorUi as _;
use crate::theme::{Tokens, bold};
use serde_json::Value;
use soundcraft_engine::file_access;
use soundcraft_engine::io::{BOUNCE_STEMS_ID, Bounce, Bounced, StemBounce};

/// Starts the bounce `file.bounce_mix` runs for `params`; [`step`] renders it. False when something
/// else has to finish first, so the Bounce dialog can stay open with its settings.
pub fn start(app: &mut SoundApp, params: &Value) -> bool {
    if under_way(app) {
        app.ui.say(crate::localization::text("A bounce is already running").into());
        return false;
    }
    // The session being read couldn't take over while the bounce runs. The menu bar of macOS still gets here.
    if app.opening.busy() {
        app.ui.say(crate::opening::wait_for_it().into());
        return false;
    }
    // Once the mix is being published no command runs, and a freeze that finished then could not
    // be stored.
    if app.freeze.is_some() {
        app.ui.say(crate::localization::text("Finish or cancel the freeze first").to_owned());
        return false;
    }
    // Publication refuses to run during a take.
    if app.engine.transport.recording {
        app.ui.say(crate::localization::text("Finish recording before bouncing").to_owned());
        return false;
    }
    // Imports and Media Folder searches can run beside a bounce, which holds their results back until
    // it ends. A file an import is still to read, or may be writing, can't be bounced over.
    if params.get("path").and_then(Value::as_str).is_some_and(|path| app.imports.uses(std::path::Path::new(path))) {
        app.ui.say(crate::localization::text("An import is using that file: wait for it to finish, or cancel it").to_owned());
        return false;
    }
    let later = params.clone();
    let file = params.get("path").and_then(Value::as_str).unwrap_or_default().into();
    if app.bounce_after_picks(file, move |app| {
        start(app, &later);
    }) {
        return true;
    }
    // A punch still in its tail is placed first, so the bounce holds it (the dialog comes here
    // without `run`, which does the same for the command).
    app.settle_take_tail();
    app.finish_waiting_pass();
    app.take_editor_edits_for_export();
    let (engine, unread) = app.export_engine_checked();
    app.bounce_unasked = app.unasked_settings_status();
    match soundcraft_engine::cmd::bounce_job(&engine, params) {
        Ok(job) => {
            app.bounce_settings_warning = app.bounce_settings_warning(&unread);
            app.bounce = Some(job.with_background_publication());
        }
        Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
    }
    true
}

/// Whether a bounce renders, or waits for a plugin picked before it that is still being tried.
pub(crate) fn under_way(app: &SoundApp) -> bool {
    app.bounce.is_some() || app.waiting_bounce().is_some()
}

/// A stems bounce asked for over a control channel: [`step`] renders its stems one after another as [`SoundApp::bounce`].
/// Each stem has plugins of its own to make and let go of, so the frames in between keep them from piling up.
pub(crate) struct StemsExport {
    stems: StemBounce,
    /// Share the render's snapshot so Undo cannot change the names in the reply.
    session: std::sync::Arc<soundcraft_model::Session>,
    unread: Vec<(soundcraft_model::TrackId, usize)>,
    /// What to say about the plugins that weren't asked for their settings, taken when the stems began.
    unasked: Option<String>,
    /// The status line when they began: what it says then is not the stems'.
    status_before: String,
    /// Answered once every stem is written, or the bounce stopped.
    reply: std::sync::mpsc::Sender<Value>,
    /// The folders the request may use, in force again for every stem.
    roots: Option<std::sync::Arc<file_access::AutomationRoots>>,
}

/// Starts the stems bounce `file.bounce_stems` runs for `params`. `reply` gets its answer when it ends; an error means it
/// didn't start.
pub(crate) fn start_stems(app: &mut SoundApp, params: &Value, reply: std::sync::mpsc::Sender<Value>) -> Result<(), String> {
    if under_way(app) {
        app.ui.say(crate::localization::text("A bounce is already running").to_owned());
        return Err(app.ui.status.clone());
    }
    // As in [`start`]: the session being read couldn't take over while the stems render. Nor could one that is read and
    // waits for the answer about unsaved changes, and only a control request gets past that question.
    if app.opening.pending() {
        app.ui.say(crate::opening::wait_for_it().into());
        return Err(app.ui.status.clone());
    }
    if app.engine.transport.recording {
        app.ui.say(crate::localization::text("Finish recording before bouncing").to_owned());
        return Err(app.ui.status.clone());
    }
    // As in [`start`]: a control request comes here without `run`, too.
    app.settle_take_tail();
    app.finish_waiting_pass();
    app.take_editor_edits_for_export();
    let status_before = app.ui.status.clone();
    let (engine, unread) = app.export_engine_checked();
    let unasked = app.unasked_settings_status();
    let first = soundcraft_engine::cmd::stems_job(&engine, params).and_then(|mut stems| Ok((stems.next_stem()?, stems)));
    match first {
        Ok((Some(job), stems)) => {
            app.bounce = Some(job.with_background_publication());
            let session = engine.session_arc();
            app.stems = Some(StemsExport { stems, session, unread, unasked, status_before, reply, roots: file_access::current() });
        }
        // Every track is inactive, or muted and sends nothing the mix still plays.
        Ok((None, stems)) => {
            let mut done = stems.reply();
            explain_what_is_missing(app, BOUNCE_STEMS_ID, &done);
            app.report_settings_not_saved(BOUNCE_STEMS_ID, &unread, &mut done);
            tell_stems_unasked(app, unasked, &status_before, &mut done);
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

/// Adds to the status line and to the `reply` of stems the plugins that weren't asked for their settings: they were
/// rendered with the last ones known. Said last, after what the stems themselves said: the status line was `before` it.
fn tell_stems_unasked(app: &mut SoundApp, old: Option<String>, before: &str, reply: &mut Value) {
    let Some(old) = old else { return };
    let said = if app.ui.status == before || app.ui.status.is_empty() { old.clone() } else { format!("{} {old}", app.ui.status) };
    app.ui.say(said);
    // The next stems clear it again while it is still on the line.
    app.stems_note = Some((app.ui.announcements, app.ui.status.clone()));
    if let Some(reply) = reply.as_object_mut() {
        reply.insert("unread_plugin_settings".into(), Value::from(old));
    }
}

/// Stops the running bounce and says why. Stems already written stay.
fn stop(app: &mut SoundApp, why: &str) {
    app.bounce_settings_warning = None;
    app.bounce = None;
    app.cancel_waiting_bounce();
    // A close held back while a stem was published asks again only after a finished bounce, not after a later one.
    app.bounce_close_pending = false;
    app.bounce_close_decided = false;
    app.ui.say(crate::localization::text(why).to_owned());
    if let Some(export) = app.stems.take() {
        let _ = export.reply.send(crate::control::err(why));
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
            let mut reply = export.stems.reply();
            explain_what_is_missing(app, BOUNCE_STEMS_ID, &reply);
            app.report_settings_from(BOUNCE_STEMS_ID, &export.session, &export.unread, &mut reply);
            tell_stems_unasked(app, export.unasked.take(), &export.status_before, &mut reply);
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
            .any(|r| matches!(r, soundcraft_engine::TransportRequest::Record(_) | soundcraft_engine::TransportRequest::RecordInto(..)))
    {
        stop(app, "Finish or cancel the bounce before recording");
        return;
    }
    // The window goes on while a helper process tries a plugin of the session, and then the bounce has it.
    if waiting_for(job).is_some() {
        ctx.request_repaint_after_secs(0.1);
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
            let bounced = crate::localized_format!(
                "Bounced {} (peak {:.1} dBFS, {:.1} LUFS, true peak {:.1} dBTP)",
                job.path().file_name().unwrap_or_default().to_string_lossy(),
                done.peak_db,
                done.lufs,
                done.true_peak_db
            );
            let audio: Vec<(&str, &str)> = done.missing_audio.iter().map(|m| (m.audio.as_str(), m.track.as_str())).collect();
            let missing: Vec<(&str, &str)> = done.missing_plugins.iter().map(|m| (m.plugin.as_str(), m.track.as_str())).collect();
            let failed: Vec<(&str, &str)> = done.failed_plugins.iter().map(|f| (f.plugin.as_str(), f.track.as_str())).collect();
            let off: Vec<&str> = done.left_out.iter().map(String::as_str).collect();
            let late: Vec<&str> = done.late_tracks.iter().map(|l| l.track.as_str()).collect();
            // What is missing comes first, so a narrow window doesn't cut it off.
            let said = [
                missing_audio(&audio),
                missing_plugins(&missing),
                failed_plugins(&failed),
                late_tracks(&late),
                switched_off(&off),
                app.bounce_settings_warning.take(),
                Some(bounced),
            ];
            Some(said.into_iter().flatten().collect::<Vec<_>>().join(" "))
        }
        Err(e) => {
            if let Some(export) = app.stems.take() {
                ctx.request_repaint();
                let _ = export.reply.send(crate::control::err(&e));
            }
            Some(crate::localization::error_text(&e.to_string()))
        }
    };
    let old = app.bounce_unasked.take().filter(|_| succeeded);
    // (stems say theirs themselves, before this)
    let status = match (status, old) {
        (Some(status), Some(old)) => Some(format!("{status} {old}")),
        (None, Some(old)) if !app.ui.status.is_empty() => Some(format!("{} {old}", app.ui.status)),
        (status, old) => status.or(old),
    };
    if let Some(status) = status {
        app.ui.say(status);
    }
    app.bounce = None;
    app.bounce_settings_warning = None;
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

/// Holds a close back while a bounce is published, and for all of a stems bounce: whoever asked for it over a control
/// channel waits for its files. Its window can cancel it.
pub(crate) fn defer_close(app: &mut SoundApp) -> bool {
    if app.stems.is_some() {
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
    if id == "transport.record" && under_way(app) {
        app.ui.say(before_recording().to_owned());
        return Some(Err(app.ui.status.clone()));
    }
    None
}

/// Why nothing records while a bounce is under way.
pub(crate) fn before_recording() -> &'static str {
    crate::localization::text("Finish or cancel the bounce before recording")
}

/// The name of the plugin a bounce that hasn't begun to render waits for.
fn waiting_for(job: &soundcraft_engine::io::Bounce) -> Option<String> {
    if job.progress() > 0.0 { None } else { crate::app::trying_in(job.session()) }
}

/// Says that a render went out without the plugins (name, track) that could not be loaded.
fn missing_plugins(missing: &[(&str, &str)]) -> Option<String> {
    match missing {
        [] => None,
        [(name, track)] => {
            Some(crate::localized_format!("{name} on {track} could not be loaded, so the result is without it.", name = name, track = track))
        }
        many => {
            let names: Vec<String> =
                many.iter().map(|(name, track)| crate::localized_format!("{name} on {track}", name = name, track = track)).collect();
            Some(crate::localized_format!(
                "{count} plugins could not be loaded, so the result is without them: {names}.",
                count = many.len(),
                names = names.join(", ")
            ))
        }
    }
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

/// The status line about tracks that are late in a bounce or a Commit.
fn late_tracks(late: &[&str]) -> Option<String> {
    match late {
        [] => None,
        [track] => Some(crate::localized_format!("The plugins on {track} delay it by more than can be corrected, so it is late.", track = track)),
        many => Some(crate::localized_format!(
            "The plugins on {count} tracks delay them by more than can be corrected, so they are late: {names}.",
            count = many.len(),
            names = many.join(", ")
        )),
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

/// The status line about plugins a render went without because they are switched off after a crash.
fn switched_off(names: &[&str]) -> Option<String> {
    (!names.is_empty()).then(|| crate::localized_format!("Rendered without {plugins}, switched off after a crash.", plugins = names.join(", ")))
}

/// The status line about the switched-off plugins that command `id` says it went without, or left alone.
fn left_out(id: &str, reply: &Value) -> Option<String> {
    let off: Vec<&str> = reply["left_out"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    match (id, off.as_slice()) {
        (
            "automation.write_to_all"
            | "edit.automation_trim_to_all"
            | "edit.automation_glide_to_all"
            | "edit.automation_trim_to_current"
            | "edit.automation_glide_to_current",
            [_, ..],
        ) => Some(crate::localized_format!("The automation of {plugins} stays as it is: switched off after a crash.", plugins = off.join(", "))),
        (_, off) => switched_off(off),
    }
}

/// Puts what `reply` says command `id` went without, left alone or has late in it, on the status line.
pub(crate) fn explain_what_is_missing(app: &mut SoundApp, id: &str, reply: &Value) {
    if let Some(status) = render_warning(id, reply) {
        app.ui.say(status);
    }
}

/// What `reply` says command `id` went without, or left alone, as one status line.
pub(crate) fn render_warning(id: &str, reply: &Value) -> Option<String> {
    let listed = |list: &str, name: &str| -> Vec<(&str, &str)> {
        let all = reply[list].as_array().into_iter().flatten();
        all.filter_map(|x| Some((x[name].as_str()?, x["track"].as_str()?))).collect()
    };
    let audio = missing_audio(&listed("missing_audio", "audio"));
    let missing = missing_plugins(&listed("missing_plugins", "plugin"));
    let failed = failed_plugins(&listed("failed_plugins", "plugin"));
    let late: Vec<&str> = reply["late_tracks"].as_array().into_iter().flatten().filter_map(|x| x["track"].as_str()).collect();
    let silent: Vec<&str> = reply["silent_inputs"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let silent = (!silent.is_empty()).then(|| {
        crate::localized_format!(
            "The instrument no longer plays into {tracks}. To keep that sound, undo and record it first.",
            tracks = silent.join(", ")
        )
    });
    let status: Vec<String> = [audio, missing, failed, late_tracks(&late), left_out(id, reply), silent].into_iter().flatten().collect();
    (!status.is_empty()).then(|| status.join(" "))
}

/// Refuses to replace the session while a bounce, a freeze, or a command running in the background holds its own copy,
/// or another session is being opened: two large sessions could run out of memory. A control request is also refused
/// while one that is read waits for an answer. True when refused; the status line says why.
pub fn refuses_session_switch(app: &mut SoundApp) -> bool {
    if crate::work::refuses(app, "session.open") {
        return true;
    }
    if app.freeze.is_some() {
        app.ui.say(crate::localization::text("Finish or cancel the freeze first").into());
        return true;
    }
    let opening = app.opening.busy() || (app.remote_request && app.opening.pending());
    let bouncing = under_way(app);
    if bouncing {
        let message = if publishing(app) { "Wait for the bounce to finish publishing" } else { "Finish or cancel the bounce first" };
        app.ui.say(crate::localization::text(message).into());
    } else if opening {
        app.ui.say(crate::opening::wait_for_it().into());
    }
    bouncing || opening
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

/// Shows how far the bounce under way got, with Cancel (or Esc).
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let trying = |id: &str| crate::localized_format!("Trying {name} before its first use", name = soundcraft_engine::cmd::hosted_plugin_name(id));
    let (publishing, one_file, progress, name, state) = if let Some(job) = &app.bounce {
        let name = job.path().file_name().unwrap_or_default().to_string_lossy().into_owned();
        let progress = progress(app);
        let state = waiting_for(job).map_or_else(|| format!("{:.0}%", progress * 100.0), |id| trying(&id));
        // Publishing each stem would make the window change back and forth.
        (job.is_publishing(), app.stems.is_none(), progress, name, state)
    } else if let Some((plugin, file)) = app.waiting_bounce() {
        (false, true, 0.0, file.file_name().unwrap_or_default().to_string_lossy().into_owned(), trying(plugin))
    } else {
        return;
    };
    let mut cancel = !publishing && crate::framework::escape_pressed(ctx);
    egui::Modal::new(egui::Id::unique("bounce_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        let heading = if publishing && one_file {
            crate::localized_format!("Publishing {name}", name = name)
        } else {
            crate::localized_format!("Bouncing {name}", name = name)
        };
        ui.caption(egui::RichText::new(heading).font(bold(13.0)));
        if publishing && one_file {
            ui.busy();
            ui.caption(crate::localization::text("Writing the finished file"));
        } else {
            ui.progress(progress);
            ui.horizontal(|ui| {
                cancel |= ui.add_enabled_control(!publishing, crate::controls::Action::new(crate::localization::text("Cancel"))).clicked();
                ui.caption(egui::RichText::new(state).color(Tokens::current().text_dim));
            });
        }
    });
    if cancel {
        stop(app, "Bounce cancelled");
    }
}
