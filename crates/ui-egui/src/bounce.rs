//! Bounce Mix renders a slice per frame behind a progress window, so the app keeps drawing and the
//! bounce can be cancelled.

use crate::SoundApp;
use crate::theme::{Tokens, bold};
use serde_json::Value;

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
    app.take_editor_edits_for_export();
    match soundcraft_engine::cmd::bounce_job(&app.export_engine(), params) {
        Ok(job) => app.bounce = Some(job.with_background_publication()),
        Err(e) => app.ui.say(crate::localization::error_text(&e.to_string())),
    }
    true
}

/// Whether a bounce renders, or waits for a plugin picked before it that is still being tried.
pub(crate) fn under_way(app: &SoundApp) -> bool {
    app.bounce.is_some() || app.waiting_bounce().is_some()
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
        app.bounce = None;
        app.ui.say(crate::localization::text("Bounce cancelled").to_owned());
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
        app.bounce = None;
        app.ui.say(crate::localization::text("Finish or cancel the bounce before recording").to_owned());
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
            if !publishing && job.is_publishing() {
                let name = job.path().file_name().unwrap_or_default().to_string_lossy();
                app.ui.say(crate::localized_format!("Publishing {name}", name = name));
            }
            ctx.request_repaint();
            return;
        }
        Ok(Some(done)) => {
            succeeded = true;
            let bounced = crate::localized_format!(
                "Bounced {} (peak {:.1} dBFS, {:.1} LUFS)",
                job.path().file_name().unwrap_or_default().to_string_lossy(),
                done.peak_db,
                done.lufs
            );
            let audio: Vec<(&str, &str)> = done.missing_audio.iter().map(|m| (m.audio.as_str(), m.track.as_str())).collect();
            let missing: Vec<(&str, &str)> = done.missing_plugins.iter().map(|m| (m.plugin.as_str(), m.track.as_str())).collect();
            let failed: Vec<(&str, &str)> = done.failed_plugins.iter().map(|f| (f.plugin.as_str(), f.track.as_str())).collect();
            // First, so a narrow window doesn't cut it off.
            let said = [missing_audio(&audio), missing_plugins(&missing), failed_plugins(&failed), Some(bounced)];
            said.into_iter().flatten().collect::<Vec<_>>().join(" ")
        }
        Err(e) => crate::localization::error_text(&e.to_string()),
    };
    app.ui.say(status);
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

pub(crate) fn defer_close(app: &mut SoundApp) -> bool {
    if !refuse_during_publication(app) {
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
    let stops_playback = matches!(id.strip_prefix("transport."), Some("stop" | "pause"));
    if !stops_playback && refuse_during_publication(app) {
        return Some(Err(app.ui.status.clone()));
    }
    // Refuse a new recording request while rendering, before it can enter the transport queue.
    // A request already in the queue is still protected by the check in `step`.
    if id == "transport.record" && under_way(app) {
        app.ui.say(crate::localization::text("Finish or cancel the bounce before recording").to_owned());
        return Some(Err(app.ui.status.clone()));
    }
    None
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
    let audio = missing_audio(&listed("missing_audio", "audio"));
    let missing = missing_plugins(&listed("missing_plugins", "plugin"));
    let failed = failed_plugins(&listed("failed_plugins", "plugin"));
    let status: Vec<String> = [audio, missing, failed].into_iter().flatten().collect();
    if !status.is_empty() {
        app.ui.say(status.join(" "));
    }
}

/// Refuses to replace the session while a bounce holds its own copy, or another session is being
/// opened: two large sessions could run out of memory. A control request is also refused while one
/// that is read waits for an answer. True when refused; the status line says why.
pub fn refuses_session_switch(app: &mut SoundApp) -> bool {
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
fn slice() -> impl FnMut() -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_millis(30);
    move || std::time::Instant::now() < until
}

/// The browser has no `Instant` (it panics there), so a call renders 32 blocks.
#[cfg(target_arch = "wasm32")]
fn slice() -> impl FnMut() -> bool {
    let mut blocks = 32;
    move || {
        blocks -= 1;
        blocks > 0
    }
}

/// Shows how far the bounce under way got, with Cancel (or Esc).
pub fn show(app: &mut SoundApp, ctx: &egui::Context) {
    let trying = |id: &str| crate::localized_format!("Trying {name} before its first use", name = soundcraft_engine::cmd::hosted_plugin_name(id));
    let (publishing, progress, name, state) = if let Some(job) = &app.bounce {
        let name = job.path().file_name().unwrap_or_default().to_string_lossy().into_owned();
        let state = waiting_for(job).map_or_else(|| format!("{:.0}%", job.progress() * 100.0), |id| trying(&id));
        (job.is_publishing(), job.progress(), name, state)
    } else if let Some((plugin, file)) = app.waiting_bounce() {
        (false, 0.0, file.file_name().unwrap_or_default().to_string_lossy().into_owned(), trying(plugin))
    } else {
        return;
    };
    let mut cancel = !publishing && crate::framework::escape_pressed(ctx);
    egui::Modal::new(egui::Id::unique("bounce_progress")).show(ctx, |ui| {
        ui.spacing_mut().item_spacing = egui::vec2(8.0, 8.0);
        ui.set_width(320.0);
        let heading = if publishing {
            crate::localized_format!("Publishing {name}", name = name)
        } else {
            crate::localized_format!("Bouncing {name}", name = name)
        };
        ui.label(egui::RichText::new(heading).font(bold(13.0)));
        if publishing {
            ui.spinner();
            ui.label(crate::localization::text("Writing the finished file"));
        } else {
            ui.add(egui::ProgressBar::new(progress));
            ui.horizontal(|ui| {
                cancel |= ui.button(crate::localization::text("Cancel")).clicked();
                ui.label(egui::RichText::new(state).color(Tokens::current().text_dim));
            });
        }
    });
    if cancel {
        app.bounce = None;
        app.cancel_waiting_bounce();
        app.ui.status = crate::localization::text("Bounce cancelled").into();
    }
}
