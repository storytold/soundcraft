//! A streamed original can take many disk reads to validate. Menu invocations and the
//! legacy length dialog share this path, while scoped requests retain synchronous results.

use super::{Engine, SoundApp, Value, json};
use crate::localization::{error_text, text};
use soundcraft_engine::{cmd::PendingRemoveWarp, file_access};
use soundcraft_model::Session;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak, mpsc};

pub(crate) struct WarpCheck {
    source: Weak<Session>,
    cancel: Arc<AtomicBool>,
    result: mpsc::Receiver<soundcraft_engine::Result<PendingRemoveWarp>>,
    shown: bool,
}

impl Drop for WarpCheck {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

impl WarpCheck {
    fn start(engine: &Engine, params: Value) -> Result<Self, String> {
        let serial = engine.session_serial();
        let session = engine.session_arc();
        let source = Arc::downgrade(&session);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let (tx, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("remove-warp".into())
            .spawn(move || {
                let _ = tx.send(PendingRemoveWarp::prepare(serial, session, params, &stop));
            })
            .map_err(|_| text("Could not start checking the original audio.").to_owned())?;
        Ok(Self { source, cancel, result, shown: false })
    }

    fn show_cancel(&mut self, ctx: &egui::Context) -> bool {
        let mut cancel = false;
        egui::Window::new(text("Remove Warp")).id(egui::Id::unique("remove_warp_progress")).collapsible(false).resizable(false).show(ctx, |ui| {
            ui.label(text("Checking original audio for Remove Warp…"));
            let button = ui.button(text("Cancel"));
            if !std::mem::replace(&mut self.shown, true) {
                // Enter may have chosen the length that started this check.
                button.request_focus();
            } else {
                cancel = button.clicked() || (button.has_focus() && crate::framework::escape_pressed(ctx));
            }
        });
        cancel
    }
}

impl SoundApp {
    pub(super) fn start_remove_warp(&mut self, params: &Value) -> Option<Result<Value, String>> {
        if file_access::current().is_some() || !PendingRemoveWarp::required(&self.engine, params) {
            return None;
        }
        let start = if self.pending_warp.is_some() {
            Err(text("Remove Warp is already in progress.").to_owned())
        } else if self.engine.transport.recording {
            Err(text("Stop recording before removing the warp.").to_owned())
        } else {
            WarpCheck::start(&self.engine, params.clone())
        };
        let result = start.map(|check| {
            self.pending_warp = Some(check);
            json!({"pending":true})
        });
        self.ui.status = match &result {
            Ok(_) => text("Checking original audio for Remove Warp…").to_owned(),
            Err(message) => message.clone(),
        };
        self.ui.announce_status();
        Some(result)
    }

    pub(super) fn poll_remove_warp(&mut self, ctx: &egui::Context) {
        let Some(check) = &mut self.pending_warp else { return };
        if file_access::current().is_some() {
            ctx.request_repaint();
            return;
        }
        // Cancel before consuming a ready result. Selection changes detach the same
        // snapshot that the legacy length question was based on.
        let message = if !check.source.ptr_eq(&Arc::downgrade(&self.engine.session_arc())) {
            text("The session changed. Choose Remove Warp again.").to_owned()
        } else if self.engine.transport.recording {
            text("Remove Warp canceled because recording started.").to_owned()
        } else if check.show_cancel(ctx) {
            text("Remove Warp canceled.").to_owned()
        } else {
            match check.result.try_recv() {
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(50));
                    return;
                }
                Err(mpsc::TryRecvError::Disconnected) => text("Remove Warp interrupted.").to_owned(),
                Ok(prepared) => match prepared.and_then(|job| job.install(&mut self.engine)) {
                    Ok(_) => {
                        self.dialogs.session_changed(self.engine.session());
                        text("Remove Warp complete.").to_owned()
                    }
                    Err(err) => error_text(&err.to_string()),
                },
            }
        };
        self.pending_warp = None;
        self.ui.status = message;
        self.ui.announce_status();
        ctx.request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use soundcraft_model::ClipId;

    fn streamed_warp(ambiguous: bool) -> (SoundApp, ClipId, Arc<AtomicBool>) {
        let mut app = SoundApp::new(soundcraft_engine::demo::demo_engine(), None, crate::Services::default());
        let id = app.engine.session().track_by_name("Hats").unwrap().clips()[0].id;
        app.engine.execute("edit.select", &json!({"clips":[id.0]})).unwrap();
        let s = app.engine.session_mut();
        let original = s.track_by_name("Kick").unwrap().clips()[0].source().unwrap();
        let caller = std::thread::current().id();
        let read_on_ui = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&read_on_ui);
        let audio = soundcraft_mix::open_streamed_mono(std::path::Path::new(""), s.sample_rate.hz(), 24000, move |_, n| {
            if std::thread::current().id() == caller {
                seen.store(true, Ordering::Relaxed);
            }
            Ok(vec![0.; n])
        })
        .unwrap();
        soundcraft_mix::streamed(&audio).unwrap().bind_file(Arc::new(tempfile::tempfile().unwrap()));
        s.pool.insert(original, audio);
        read_on_ui.store(false, Ordering::Relaxed); // Ignore peak building at open.
        s.find_clip_mut(id).unwrap().length = 24000;
        for (field, value) in [("src", original.0 as f64), ("len", 12000.), ("off", 0.), ("ratio", 2.)] {
            s.edit.values.insert(format!("elastic.{}.{field}", id.0), value);
        }
        if ambiguous {
            s.edit.values.insert(format!("clip.bpm.{}", id.0), 120.);
            s.edit.values.insert(format!("clip.len0.{}", id.0), 24000.);
        }
        (app, id, read_on_ui)
    }

    // Let the test deliver the actual worker result on a particular frame.
    fn completed(app: &mut SoundApp) -> (mpsc::Sender<soundcraft_engine::Result<PendingRemoveWarp>>, PendingRemoveWarp) {
        let check = app.pending_warp.as_mut().expect("expected background validation");
        let job = check.result.recv_timeout(std::time::Duration::from_secs(10)).unwrap().unwrap();
        let (tx, rx) = mpsc::channel();
        check.result = rx;
        (tx, job)
    }

    fn frame(ctx: &egui::Context, app: &mut SoundApp, enter: bool) {
        let mut raw = egui::RawInput::default();
        if enter {
            raw.events.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
        ctx.run_ui(raw, |ui| app.poll_remove_warp(ui.ctx())).textures_delta.clear();
    }

    #[test]
    fn waveform_remove_warp_checks_menu_and_confirmed_lengths_off_the_ui_thread() {
        for ambiguous in [false, true] {
            let (mut app, id, read_on_ui) = streamed_warp(ambiguous);
            let rendered = app.engine.session().find_clip(id).unwrap().1.clone();
            let original = app.engine.session().track_by_name("Kick").unwrap().clips()[0].source();
            let frames = if ambiguous {
                let [_, n] = app.engine.warp_recovery_choices(id).unwrap();
                let result = app.run("clip.remove_warp", json!({"clip":id.0,"original_frames":n})).unwrap();
                assert_eq!(result["pending"], true);
                n
            } else {
                crate::menus::invoke_menu(&mut app, "clip.remove_warp", "");
                12000
            };
            let (tx, job) = completed(&mut app);
            assert!(app.run("clip.remove_warp", json!({})).is_err());
            assert!(tx.send(Ok(job)).is_ok());
            let ctx = egui::Context::default();
            file_access::confine(Some(&file_access::AutomationRoots::local()), || {
                frame(&ctx, &mut app, false);
                assert!(app.run("clip.remove_warp", json!({"clip":id.0,"original_frames":0})).is_err());
            });
            assert_eq!(app.engine.session().find_clip(id).unwrap().1, &rendered);
            frame(&ctx, &mut app, false);
            let restored = app.engine.session().find_clip(id).unwrap().1;
            assert_eq!((restored.source(), restored.length), (original, frames));
            assert!(!read_on_ui.load(Ordering::Relaxed));
            app.run("edit.undo", json!({})).unwrap();
            assert_eq!(app.engine.session().find_clip(id).unwrap().1, &rendered);
        }
    }

    #[test]
    fn waveform_remove_warp_cancel_and_changed_selection_discard_even_a_ready_result() {
        for change_selection in [false, true] {
            let (mut app, id, _) = streamed_warp(false);
            let rendered = app.engine.session().find_clip(id).unwrap().1.clone();
            app.run("clip.remove_warp", json!({})).unwrap();
            let (tx, job) = completed(&mut app);
            let ctx = egui::Context::default();
            frame(&ctx, &mut app, false);
            if change_selection {
                app.run("edit.select_none", json!({})).unwrap();
            }
            assert!(tx.send(Ok(job)).is_ok());
            frame(&ctx, &mut app, !change_selection);
            assert!(app.pending_warp.is_none());
            assert_eq!(app.engine.session().find_clip(id).unwrap().1, &rendered);
        }
    }

    #[test]
    fn waveform_session_switch_stops_remove_warp_and_frees_the_worker_slot() {
        let (mut app, _, _) = streamed_warp(false);
        app.run("clip.remove_warp", json!({})).unwrap();
        let stop = Arc::clone(&app.pending_warp.as_ref().unwrap().cancel);
        app.run("session.new", json!({})).unwrap();
        assert!(stop.load(Ordering::Relaxed));
        assert!(app.pending_warp.is_none());
    }
}
