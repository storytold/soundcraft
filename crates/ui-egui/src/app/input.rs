use super::{Gesture, SoundApp, json, sampler_window};

#[derive(Default)]
pub(crate) struct HeldPress {
    /// The press that egui holds, or that a pinch took back while its finger rests: where it went down, and that finger.
    pub(crate) press: Option<(egui::Pos2, Option<egui::TouchId>)>,
    /// What egui held after the window's last pass.
    held: Option<Held>,
    /// The input since that finger was taken back, by the system or to zoom. It waits until egui holds nothing.
    pub(crate) waiting: Option<Vec<egui::Event>>,
}

struct Held {
    press_origin: Option<egui::Pos2>,
    /// A press on nothing leaves egui free for the next one, such as a pen's after a palm's.
    free: bool,
}

impl SoundApp {
    /// Feed queued synthetic input (from the control channel) into egui: one pointer event per
    /// frame (so drags span frames like real ones), keys as press+release pairs, text at once.
    pub fn raw_input_hook(&mut self, ctx: &egui::Context, raw: &mut egui::RawInput) {
        self.editor_poll_due = true;
        // Here rather than in the player: the one that let go of them may be gone itself. Not with the editor polls, which
        // a command can ask for in the middle of a frame: this counts the frames.
        soundcraft_engine::release_dropped_plugins();
        self.note_host_geometry(ctx, raw);
        // Expire before injecting: a gesture that can no longer reach a UI pass must not put one
        // last copy of its events into this pass after its request was already canceled.
        crate::control::expire_gestures(self, ctx);
        // A host that could not run a UI pass retains the input this hook mutated (eframe's
        // `pending_raw_input`, the web runner's `input.raw`) and hands it back next tick. Strip the
        // copy appended last time before appending the still-pending batch again: otherwise a
        // single queued key press would arrive once per hidden tick and run N times on restore.
        self.remove_injected(raw);
        // An Escape pressed in a native plugin window under a dialog of the main window, which sees only its own keys.
        if raw.viewport_id == egui::ViewportId::ROOT && std::mem::take(&mut self.escape_for_main) {
            let key = |pressed| egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: Some(egui::Key::Escape),
                pressed,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            };
            raw.events.extend([key(true), key(false)]);
        }
        if !self.synthetic_pointer_active {
            crate::framework::hold_scripted_button(ctx, None);
        }
        self.release_scripted_modifiers(ctx, &mut raw.events);
        self.host_keys_down = None;
        // An expired key/scroll batch was already stripped from the retained input above. A UI
        // pass that received it before the deadline crossed has consumed these flags; a hidden
        // tick cannot.
        self.cancel_synthetic_keys = false;
        self.cancel_synthetic_scroll = false;
        self.input_before_scroll = None;
        self.held_press.held = Held::by(ctx).filter(|_| !self.synthetic_pointer_active);
        let taken_back = self.held_press.taken_back(ctx, &mut raw.events);
        if std::mem::take(&mut self.cancel_synthetic_pointer) || taken_back {
            // Do this before egui begins its next input/interaction pass. stop_dragging marks a
            // drag_stopped in the current snapshot; the next pass replaces it without a release.
            // Calling it from the UI instead could turn cancellation into a track reorder/drop.
            ctx.input_mut(|i| i.pointer = Default::default());
            ctx.stop_dragging();
            crate::panels::escape::drag_cancelled(ctx);
            egui::DragAndDrop::clear_payload(ctx);
            self.gesture = None;
            self.ops.forget_offset_drag();
            self.pointer_down = false;
            self.mac_ctrl_primary_down = false;
        }
        // Track physical macOS Control+Primary presses before craft-ui's ControlClick remaps them
        // to Secondary, so Control+drag scrubbing is not aborted by craft-ui's lost-release check.
        if ctx.os().is_mac() {
            for e in &raw.events {
                match e {
                    egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: true, modifiers, .. } => {
                        self.mac_ctrl_primary_down = modifiers.ctrl && !modifiers.alt && !modifiers.command;
                    }
                    egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, .. } | egui::Event::WindowFocused(false) => {
                        self.mac_ctrl_primary_down = false;
                    }
                    _ => {}
                }
            }
        }
        // While a synthetic gesture plays (and briefly after), the real pointer is ignored so it
        // cannot interleave with the scripted one. A batch still waiting for a UI pass counts as
        // "playing": the grace must not run out while that gesture is pending.
        if !self.synthetic.is_empty() || self.synthetic_batch.is_some() {
            self.synthetic_grace = 6;
        }
        if self.synthetic_grace > 0 {
            self.synthetic_grace -= 1;
            raw.events.retain(|e| {
                !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerButton { .. } | egui::Event::PointerGone | egui::Event::MouseMoved(_))
            });
        }
        // Exactly one batch is in flight. It is only taken from the queue when no earlier batch is
        // still waiting for a settled UI pass, so hidden logic ticks neither apply nor discard it.
        if self.synthetic_batch.is_none()
            && let Some(first) = self.synthetic.first().cloned()
        {
            let take = match first {
                egui::Event::Key { pressed: true, .. } => {
                    // Press and the matching release together.
                    if matches!(self.synthetic.get(1), Some(egui::Event::Key { pressed: false, .. })) { 2 } else { 1 }
                }
                _ => 1,
            };
            let n = take.min(self.synthetic.len());
            self.synthetic_batch = Some(self.synthetic.drain(..n).collect());
        }
        let Some(batch) = self.synthetic_batch.clone() else { return };
        if batch.iter().any(|e| matches!(e, egui::Event::Key { .. })) {
            // egui derives a press's `repeat` flag and the final `keys_down` from every event in the
            // batch. A scripted press+release while the host physically holds the same key would
            // therefore be marked as a repeat and would leave `keys_down` reporting the key as up.
            // Remember the host-only state; `ui` puts it back after egui processed the batch. The
            // hook itself never mutates egui's input, so a hidden logic-only tick cannot corrupt it.
            let previous = ctx.input(|i| i.keys_down.clone());
            self.host_keys_down = Some(Self::host_keys_after(previous, &raw.events));
        }
        if batch.iter().any(|e| matches!(e, egui::Event::MouseWheel { .. } | egui::Event::Zoom(_))) {
            // Remember the pass input and the host's own raw input from before egui folds this
            // batch into its scroll/zoom aggregates, so an expiry in `logic` can replay the host
            // input without it.
            self.input_before_scroll = Some((ctx.input(|i| i.clone()), raw.clone()));
        }
        let mut injected = Vec::with_capacity(batch.len() * 2);
        for e in &batch {
            if let egui::Event::PointerButton { pressed: true, modifiers, button, .. } = e {
                self.synthetic_pointer_active = true;
                crate::framework::hold_scripted_button(ctx, Some(*button));
                self.synthetic_modifiers = Some(*modifiers).filter(egui::Modifiers::any);
            }
            if let egui::Event::PointerButton { pos, .. } | egui::Event::PointerMoved(pos) = e {
                // Keep the hover position current for widgets that check it.
                injected.push(egui::Event::PointerMoved(*pos));
            }
        }
        if let Some(modifiers) = self.synthetic_modifiers {
            // Widgets read the input state's modifiers, which a pointer event's own never reach.
            injected.push(egui::Event::ModifiersChanged(modifiers));
        }
        injected.extend(batch);
        self.injected_at = raw.events.len();
        raw.events.extend(injected.iter().cloned());
        self.injected_events = injected;
    }

    /// `raw_input_hook` doesn't run for the separate Mix window; [`mix_raw_input`] does that part before its pass. This
    /// comes after the last widget of the pass: a finger that the hook found taken back ends its drag here, where egui is in
    /// this window's pass. What came after the cancel waits in the hook until egui holds nothing.
    pub(crate) fn end_mix_pass(&mut self, ctx: &egui::Context) {
        let press = mix_press(ctx);
        let taken_back = lock(&press).taken_back.take();
        if let Some(on_a_control) = taken_back {
            // Only a fader that this window's press holds: the mouse can hold one in Edit.
            if on_a_control && self.fader_gesture_in_mix && matches!(self.gesture, Some(Gesture::Fader { .. } | Gesture::SendFader { .. })) {
                self.gesture = None;
            }
            ctx.input_mut(|i| i.pointer = Default::default());
            ctx.stop_dragging();
            // The mouse can drag something in the main window meanwhile.
            self.pointer_down = ctx.input_for(egui::ViewportId::ROOT, |i| i.pointer.any_down());
            if !self.pointer_down {
                egui::DragAndDrop::clear_payload(ctx);
            }
            // The next pass can bring a press. One without input comes before it, in which craft-ui lets go of a panel.
            ctx.request_discard("the system took a finger back");
        }
        lock(&press).held.held = Held::by(ctx);
    }
}

/// What the separate Mix window's input hook and its last widget share: the press that egui holds there, and whether the
/// system took its finger back since the last [`SoundApp::end_mix_pass`], with whether that press was on a control.
#[derive(Default)]
pub(crate) struct MixPress {
    held: HeldPress,
    taken_back: Option<bool>,
}

type SharedMixPress = std::sync::Arc<std::sync::Mutex<MixPress>>;

fn lock(press: &SharedMixPress) -> std::sync::MutexGuard<'_, MixPress> {
    press.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The Mix window's press, kept in the context: eframe's viewport hook has no way to the app.
fn mix_press(ctx: &egui::Context) -> SharedMixPress {
    let id = egui::Id::unique("soundcraft-mix-press");
    ctx.data_mut(|data| data.get_temp_mut_or_insert_with::<SharedMixPress>(id, Default::default).clone())
}

/// The Mix window forgets the finger that held something in it, as it closes.
pub(crate) fn forget_mix_press(ctx: &egui::Context) {
    *lock(&mix_press(ctx)) = MixPress::default();
}

/// The Mix window's input before its pass, which has no `raw_input_hook`. A finger that the system takes back ends there
/// at once, and the input after the cancel waits until egui holds nothing, so that the next finger's press isn't lost.
pub(crate) fn mix_raw_input(ctx: &egui::Context, raw: &mut egui::RawInput) {
    let press = mix_press(ctx);
    let mut press = lock(&press);
    let on_a_control = press.held.held.as_ref().is_some_and(|held| !held.free);
    if press.held.taken_back(ctx, &mut raw.events) {
        press.taken_back = Some(on_a_control || press.taken_back.unwrap_or(false));
    }
}

impl Held {
    fn by(ctx: &egui::Context) -> Option<Self> {
        let press_origin = ctx.input(|i| i.pointer.primary_down().then(|| i.pointer.press_origin()))?;
        Some(Self { press_origin, free: !ctx.egui_is_using_pointer() })
    }
}

impl HeldPress {
    /// Follows the press that egui holds. Returns whether the system took its finger back, for a gesture of its own: no
    /// release comes then. What comes after the cancel waits until egui holds nothing.
    fn taken_back(&mut self, ctx: &egui::Context, events: &mut Vec<egui::Event>) -> bool {
        use egui::{Event, PointerButton::Primary, TouchPhase};
        let held = self.held.take();
        if let Some(mut waiting) = self.waiting.take() {
            waiting.append(events);
            // A press from before the cancel: craft-ui gives egui one a pass.
            if held.is_some() {
                self.waiting = Some(waiting);
                ctx.request_repaint();
                return true;
            }
            *events = waiting;
        }
        // Where in `events` that press is, if it came in this input.
        let mut came = None;
        let mut coming = std::mem::take(events).into_iter().peekable();
        while let Some(event) = coming.next() {
            let (at, finger) = self.press.unzip();
            let finger = finger.flatten();
            match event {
                // A browser reports a finger's press first, then its touch. A palm lands elsewhere while a pen or the mouse drags.
                Event::Touch { id, phase: TouchPhase::Start, pos, .. } if finger.is_none() && at.is_none_or(|at| at.distance(pos) < 2.0) => {
                    came = came.or(at.is_none().then_some(events.len()));
                    self.press = Some((pos, Some(id)));
                }
                Event::Touch { id, phase: TouchPhase::End, .. } if finger == Some(id) => self.press = None,
                Event::Touch { id, phase: TouchPhase::Cancel, .. } if finger == Some(id) => {
                    self.press = None;
                    // Its press no longer counts. With nothing held, a move would put a dragged panel down.
                    let mut since = events.split_off(came.unwrap_or(0));
                    since.retain(|event| !matches!(event, Event::PointerMoved(_) | Event::PointerButton { button: Primary, pressed: true, .. }));
                    events.append(&mut since);
                    if came.take().is_none() {
                        events.push(event);
                        self.waiting = Some(coming.collect());
                        ctx.request_repaint();
                        // Until craft-ui passes the finger's press on, egui holds the one before.
                        return held.and_then(|held| held.press_origin).zip(at).is_some_and(|(origin, at)| origin.distance(at) < 2.0);
                    }
                }
                // With the next finger's touch a browser repeats the first one's press.
                Event::PointerButton { button: Primary, pressed: true, pos, .. }
                    if at.is_none_or(|at| {
                        held.as_ref().is_none_or(|held| held.free)
                            && at.distance(pos) >= 2.0
                            && !matches!(coming.peek(), Some(Event::Touch { phase: TouchPhase::Start, .. }))
                    }) =>
                {
                    (self.press, came) = (Some((pos, None)), Some(events.len()));
                }
                Event::PointerButton { button: Primary, pressed: false, .. } => (self.press, came) = (None, None),
                _ => {}
            }
            events.push(event);
        }
        false
    }
}

impl SoundApp {
    fn release_scripted_modifiers(&mut self, ctx: &egui::Context, events: &mut Vec<egui::Event>) {
        if !self.synthetic_pointer_active && self.synthetic_modifiers.take().is_some() {
            let host = self.host_modifiers;
            // The framework follows the events; a hidden tick, whose events no pass reads, needs the state.
            ctx.input_mut(|i| i.modifiers = host);
            events.insert(0, egui::Event::ModifiersChanged(host));
        }
        for event in events {
            match event {
                egui::Event::ModifiersChanged(modifiers) => self.host_modifiers = *modifiers,
                egui::Event::WindowFocused(false) => self.host_modifiers = egui::Modifiers::NONE,
                _ => {}
            }
        }
    }

    /// The physical key state after the host's own events, ignoring any synthetic batch appended
    /// later. egui starts from the previous pass's `keys_down`, then applies key events in order.
    fn host_keys_after(mut down: std::collections::HashSet<egui::Key>, events: &[egui::Event]) -> std::collections::HashSet<egui::Key> {
        for event in events {
            match event {
                egui::Event::Key { key, pressed: true, .. } => {
                    down.insert(*key);
                }
                egui::Event::Key { key, pressed: false, .. } => {
                    down.remove(key);
                }
                // egui clears all held keys when the window loses focus.
                egui::Event::WindowFocused(false) => down.clear(),
                _ => {}
            }
        }
        down
    }

    /// Rebuild this pass's input without the expired scroll/zoom batch. egui has already folded
    /// the batch into `InputState.smooth_scroll_delta`, `zoom_delta` and the persistent wheel
    /// smoothing state, none of which can be undone by draining `events`. Replaying the host's own
    /// raw input from the pre-injection state removes that contribution while keeping simultaneous
    /// host events, held keys and pointer/touch state.
    pub(super) fn rebuild_input_without_expired_scroll(&mut self, ctx: &egui::Context) {
        let Some((before, mut host_raw)) = self.input_before_scroll.take() else { return };
        // `begin_pass` derives `stable_dt` from its own `requested_immediate_repaint_prev_frame`
        // argument. Keep the real pass's value; layout reads it in this pass.
        let stable_dt = ctx.input(|i| i.stable_dt);
        // `ui` already moved any dropped files from this pass's raw input into `pending_drops`.
        // Do not replay them into the raw as well, or the next pass would route them twice.
        host_raw.dropped_files.clear();
        let options = ctx.options(|o| o.input_options);
        let mut fresh = before.begin_pass(host_raw, false, ctx.pixels_per_point(), options);
        fresh.stable_dt = stable_dt;
        ctx.input_mut(|i| *i = fresh);
        // This real pass consumed the hook-mutated raw, so there is no retained copy left to strip.
        // Keeping the old run would let the next hook's last-identical-run fallback eat a genuine
        // host event that happens to match it, such as the next identical physical wheel notch.
        self.injected_events.clear();
    }

    /// Load dropped audio into the Convolution Reverb window or the sampler track under the drop point, place
    /// audio dropped on the Edit window's tracks where it was released, and leave everything else
    /// for the native/browser shell to open or import.
    pub(super) fn route_dropped_files(&mut self, ctx: &egui::Context, flip_snap: bool) {
        if self.pending_drops.is_empty() {
            return;
        }
        let mut claimed = false;
        // The files of the response this drop loads: a true-stereo set is four, usually dropped
        // together. Taken or refused, none of them is left to the shell, which would import it.
        let mut response: Vec<std::path::PathBuf> = Vec::new();
        let mut drops = std::mem::take(&mut self.pending_drops).into_iter();
        while let Some((file, pos)) = drops.next() {
            let in_response = |file: &std::path::Path| response.iter().any(|part| part == file);
            // (false again with the last one)
            self.imports.more_dropped =
                drops.as_slice().iter().any(|(next, _)| crate::edit_window::file_drop::placeable(next.path()) && !in_response(next.path()));
            if in_response(file.path()) {
                continue;
            }
            // As before, one dropped audio file goes to the window or track under the pointer;
            // the rest are left to the shell.
            // While a session is being opened, all of them are: they wait for it.
            let claim = !claimed && !self.opening.pending() && sampler_window::is_audio_name(file.path());
            let sampler = self.drop_track_in_front(pos).filter(|_| claim);
            // A response is read from its path, so a browser's drop (bytes, no path) is the shell's.
            // Where a Convolution Reverb window and a sampler target are both under the pointer, the one
            // drawn in front takes the drop.
            let reverb = self
                .drop_reverb_in_front(pos)
                .filter(|(.., front)| claim && file.path().is_absolute() && sampler.is_none_or(|(_, sampler_front)| *front > sampler_front));
            let sampler = sampler.map(|(track, _)| track);
            if let Some((track, slot, _)) = reverb {
                claimed = true;
                response = soundcraft_engine::cmd::impulse_files(file.path());
                self.drop_response(track, slot, file.path());
                continue;
            }
            let Some(track) = sampler else {
                // Not `pos`: egui's last pointer position may be from before the drag.
                let released = self.file_drops.release_point();
                if !crate::edit_window::file_drop::take(self, ctx, file.path(), released, flip_snap) {
                    self.host_drops.push(file);
                }
                continue;
            };
            claimed = true;
            if file.path().is_absolute() {
                match crate::dialogs::unicode(file.path()) {
                    Ok(path) => {
                        let r = self.run("mix.sampler_load", json!({"track": track.0, "path": path}));
                        self.sample_loaded(track, path, r);
                    }
                    Err(e) => self.ui.say(crate::localization::error_text(&e.to_string())),
                }
            } else {
                self.sample_reads.push(sampler_window::SampleRead { track, file });
            }
        }
        // The files placed at once were the whole batch, unless some wait in the queue or for the shell.
        crate::import::end_batch(self);
    }

    /// Makes the dropped file at `path` the response of the Convolution Reverb in `slot` of `track`, as one
    /// undo step; a refusal goes to the status line.
    fn drop_response(&mut self, track: soundcraft_model::TrackId, slot: usize, path: &std::path::Path) {
        match crate::dialogs::unicode(path) {
            Ok(path) => {
                let _ = self.run("mix.impulse_load", json!({"track": track.0, "slot": slot, "path": path}));
            }
            Err(e) => self.ui.say(crate::localization::error_text(&e.to_string())),
        }
    }
}
